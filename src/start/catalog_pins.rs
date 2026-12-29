//! Unified Start Menu App Catalog (`A–Z` & 7 Categories), Context Menu + OLE Jump List Bridge,
//! and Optional Zero-Hydration Recents Reader (Items 2.1, 2.2, 2.3, 2.4).
//!
//! Combines:
//! - Win32 + MSIX/Microsoft Store apps via `FOLDERID_AppsFolder` (`IShellItem2` AUMID + manifest exe)
//! - PWAs installed by Edge/Chrome (`--app-id=` shortcuts in Start Menu)
//! - Games merged from `Config::load().games` (`src/games.rs`) and `crate::sys::stores::games()`
//! - Direct reuse of `crate::bar::jumplist::{build_jump_list_model, JumpListCache, JumpListOverrides}`

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::UNIX_EPOCH;

use windows::core::{Interface, GUID, PWSTR};
use windows::Win32::Foundation::{PROPERTYKEY, S_OK};
use windows::Win32::System::Com::{
    CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, FOLDERID_AppsFolder, FOLDERID_CommonPrograms, FOLDERID_Programs,
    FOLDERID_Recent, IEnumShellItems, IShellItem, IShellItem2, SHGetKnownFolderItem,
    KF_FLAG_DEFAULT, SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING,
};

use crate::bar::jumplist::{
    build_jump_list_model, launch_app_shell_execute, parse_lnk_bytes_fallback, JumpListAction,
    JumpListCache, JumpListModel, JumpListOverrides, JumpListSection, JumpListSectionKind,
};
use crate::bar::state::{clean_text, normalize_app_id, BarState};
use crate::bar::windows::{TaskbarGroup, TaskbarItemVisualState};
use crate::start::known_folder_path;
use crate::start::state::{StartAppEntry, StartAppSource, StartState};

const MAX_RECENT_LNK_CANDIDATES: usize = 96;
const MAX_LNK_READ_BYTES: u64 = 256 * 1024;
const MAX_START_MENU_WALK_DEPTH: usize = 4;

const MODEL_GUID: GUID = GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3);
const LINK_GUID: GUID = GUID::from_u128(0xb9b4b3fc_2b51_4a42_b5d8_324146afcf25);
const PKEY_APPUSERMODEL_ID: PROPERTYKEY = PROPERTYKEY {
    fmtid: MODEL_GUID,
    pid: 5,
};
const PKEY_PACKAGE_INSTALL_PATH: PROPERTYKEY = PROPERTYKEY {
    fmtid: MODEL_GUID,
    pid: 15,
};
const PKEY_LINK_TARGET_PATH: PROPERTYKEY = PROPERTYKEY {
    fmtid: LINK_GUID,
    pid: 2,
};
const PKEY_LINK_ARGUMENTS: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x436f2667_14e2_4feb_b30a_146c53b5b674),
    pid: 100,
};

/// Automatic application category buckets for the Start Menu Category view (Item 2.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AppCategory {
    Productivity,
    Development,
    Games,
    MediaCreation,
    SystemUtilities,
    InternetCommunication,
    StoreWebApps,
}

impl AppCategory {
    pub const ALL: [Self; 7] = [
        Self::Productivity,
        Self::Development,
        Self::Games,
        Self::MediaCreation,
        Self::SystemUtilities,
        Self::InternetCommunication,
        Self::StoreWebApps,
    ];

    pub const fn label_pt_br(self) -> &'static str {
        match self {
            Self::Productivity => "Produtividade & Trabalho",
            Self::Development => "Desenvolvimento & Terminais",
            Self::Games => "Jogos",
            Self::MediaCreation => "Mídia & Criação",
            Self::SystemUtilities => "Sistema & Utilitários",
            Self::InternetCommunication => "Internet & Comunicação",
            Self::StoreWebApps => "Loja / Web Apps",
        }
    }
}

/// Enriched application entry inside [`AppCatalog`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogApp {
    pub entry: StartAppEntry,
    pub category: AppCategory,
    /// `'#'` or `'A'..='Z'` after folding Latin diacritics.
    pub letter_bucket: char,
    /// Uninstall hint (`"ms-settings:appsfeatures"` or explicit uninstall verb).
    pub uninstall_target: &'static str,
}

/// One bucket in the `A–Z` All Apps list.
#[derive(Clone, Debug)]
pub struct AlphabeticalBucket<'a> {
    pub letter: char,
    pub apps: Vec<&'a CatalogApp>,
}

/// One bucket in the Categories All Apps view.
#[derive(Clone, Debug)]
pub struct CategoryBucket<'a> {
    pub category: AppCategory,
    pub label: &'static str,
    pub apps: Vec<&'a CatalogApp>,
}

/// Immutable snapshot of all discovered applications, pre-sorted and pre-indexed for `< 1 ms`
/// lookup, `A–Z` 1-click letter jump, and automatic Category grouping.
#[derive(Clone, Debug, Default)]
pub struct AppCatalog {
    pub apps: Vec<CatalogApp>,
    /// Bit 0 = `'#'`, bits `1..=26` = `'A'..='Z'`.
    pub available_letters_mask: u32,
}

impl AppCatalog {
    /// Builds a deduplicated, classified, deterministically sorted `AppCatalog` from raw entries.
    pub fn from_entries(entries: Vec<StartAppEntry>) -> Self {
        let mut seen: HashSet<String> = HashSet::with_capacity(entries.len());
        let mut apps: Vec<CatalogApp> = Vec::with_capacity(entries.len());

        for raw in entries {
            let Some(clean) = raw.sanitized() else {
                continue;
            };
            if is_uninstaller_or_doc(&clean.display_name, &clean.target_path, &clean.args) {
                continue;
            }
            if !seen.insert(clean.app_id.clone()) {
                continue;
            }
            let category = classify_app(&clean);
            let letter_bucket = letter_bucket_for_name(&clean.display_name);
            apps.push(CatalogApp {
                entry: clean,
                category,
                letter_bucket,
                uninstall_target: "ms-settings:appsfeatures",
            });
        }

        apps.sort_by_cached_key(|a| {
            (
                letter_sort_key(a.letter_bucket),
                fold_diacritics_lower(&a.entry.display_name),
                a.entry.app_id.clone(),
            )
        });

        let mut mask = 0u32;
        for app in &apps {
            mask |= letter_mask_bit(app.letter_bucket);
        }

        Self {
            apps,
            available_letters_mask: mask,
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.apps.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.apps.is_empty()
    }

    /// O(1) check whether a letter (`'#'` or `'A'..='Z'`) has at least one app in the catalog.
    #[inline]
    pub fn has_letter(&self, letter: char) -> bool {
        (self.available_letters_mask & letter_mask_bit(letter)) != 0
    }

    /// Returns the first flat index in `self.apps` matching `letter` for 1-click `A–Z` jump.
    pub fn first_index_for_letter(&self, letter: char) -> Option<usize> {
        let bucket = normalize_letter_bucket(letter);
        if !self.has_letter(bucket) {
            return None;
        }
        self.apps.iter().position(|a| a.letter_bucket == bucket)
    }

    /// Groups all apps deterministically into `'#'`, `'A'..='Z'` buckets.
    pub fn alphabetical_groups(&self) -> Vec<AlphabeticalBucket<'_>> {
        let mut by_key: BTreeMap<u8, (char, Vec<&CatalogApp>)> = BTreeMap::new();
        for app in &self.apps {
            let k = letter_sort_key(app.letter_bucket);
            by_key
                .entry(k)
                .or_insert_with(|| (app.letter_bucket, Vec::new()))
                .1
                .push(app);
        }
        by_key
            .into_values()
            .map(|(letter, apps)| AlphabeticalBucket { letter, apps })
            .collect()
    }

    /// Groups all apps deterministically into the 7 Start Menu categories (omitting empty ones).
    pub fn category_groups(&self) -> Vec<CategoryBucket<'_>> {
        let mut out = Vec::with_capacity(AppCategory::ALL.len());
        for category in AppCategory::ALL {
            let apps: Vec<&CatalogApp> = self
                .apps
                .iter()
                .filter(|a| a.category == category)
                .collect();
            if !apps.is_empty() {
                out.push(CategoryBucket {
                    category,
                    label: category.label_pt_br(),
                    apps,
                });
            }
        }
        out
    }

    /// Finds an app by canonical `app_id` (case-insensitive).
    pub fn find_by_id(&self, app_id: &str) -> Option<&CatalogApp> {
        let key = normalize_app_id(app_id);
        if key.is_empty() {
            return None;
        }
        self.apps.iter().find(|a| a.entry.app_id == key)
    }
}

/// Non-blocking background-refreshable catalog store shared between Start UI and Global Search.
#[derive(Clone)]
pub struct AppCatalogStore {
    inner: Arc<RwLock<Arc<AppCatalog>>>,
    refreshing: Arc<AtomicBool>,
    generation: Arc<AtomicU64>,
}

impl Default for AppCatalogStore {
    fn default() -> Self {
        Self::new()
    }
}

impl AppCatalogStore {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(RwLock::new(Arc::new(AppCatalog::default()))),
            refreshing: Arc::new(AtomicBool::new(false)),
            generation: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Creates a store pre-populated with a deterministic catalog (for tests / offline QA).
    pub fn with_catalog(catalog: AppCatalog) -> Self {
        Self {
            inner: Arc::new(RwLock::new(Arc::new(catalog))),
            refreshing: Arc::new(AtomicBool::new(false)),
            generation: Arc::new(AtomicU64::new(1)),
        }
    }

    /// Returns the latest immutable catalog snapshot without blocking on disk/COM enumeration.
    pub fn snapshot(&self) -> Arc<AppCatalog> {
        self.inner
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    pub fn is_refreshing(&self) -> bool {
        self.refreshing.load(Ordering::Acquire)
    }

    /// Replaces the current catalog snapshot directly.
    pub fn replace(&self, catalog: AppCatalog) {
        {
            let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
            *guard = Arc::new(catalog);
        }
        self.generation.fetch_add(1, Ordering::Release);
    }

    /// Triggers a coalesced background catalog rebuild at `THREAD_PRIORITY_BELOW_NORMAL`.
    /// Returns `true` if a new refresh thread was spawned, `false` if one is already running.
    pub fn refresh_async(&self) -> bool {
        if self
            .refreshing
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        let inner = self.inner.clone();
        let refreshing = self.refreshing.clone();
        let generation = self.generation.clone();

        let spawned = std::thread::Builder::new()
            .name("prisma-start-catalog".into())
            .spawn(move || {
                // SAFETY: `GetCurrentThread()` returns a valid pseudo-handle for this worker thread.
                unsafe {
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                }
                let catalog = collect_live_app_catalog();
                {
                    let mut guard = inner.write().unwrap_or_else(|e| e.into_inner());
                    *guard = Arc::new(catalog);
                }
                generation.fetch_add(1, Ordering::Release);
                refreshing.store(false, Ordering::Release);
            });

        if spawned.is_err() {
            self.refreshing.store(false, Ordering::Release);
            return false;
        }
        true
    }
}

/// Synchronously enumerates Win32 + MSIX/Store + PWAs + Games into a unified [`AppCatalog`].
/// Safe to run on a dedicated background thread (initializes COM STA if needed).
pub fn collect_live_app_catalog() -> AppCatalog {
    let mut entries: Vec<StartAppEntry> = Vec::with_capacity(192);

    // 1. Built-in Prisma entries so Prisma Hub & Prisma Files are always present.
    if let Ok(exe) = std::env::current_exe() {
        let exe_str = exe.to_string_lossy().into_owned();
        entries.push(StartAppEntry {
            app_id: normalize_app_id(&exe_str),
            display_name: "Prisma".to_string(),
            target_path: exe_str.clone(),
            icon_path: exe_str.clone(),
            source: StartAppSource::System,
            ..Default::default()
        });
        entries.push(StartAppEntry {
            app_id: "prisma.files".to_string(),
            display_name: "Prisma Files".to_string(),
            target_path: exe_str.clone(),
            args: "--files".to_string(),
            icon_path: exe_str,
            source: StartAppSource::System,
            ..Default::default()
        });
    }

    // 2. Win32 + MSIX/Store + AppsFolder PWAs via `FOLDERID_AppsFolder` (`IShellItem2`).
    // SAFETY: STA COM initialization balanced by `CoUninitialize` below when `S_OK`/`S_FALSE`.
    let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let need_uninit = hr == S_OK || hr.0 == 1; // S_OK or S_FALSE
    collect_apps_folder_entries(&mut entries);
    if need_uninit {
        // SAFETY: Matches the successful `CoInitializeEx` call above on this thread.
        unsafe { CoUninitialize() };
    }

    // 3. Start Menu `.lnk` scan for Edge/Chrome PWAs (`--app-id=`) & missed Win32 shortcuts.
    for folder_id in [&FOLDERID_Programs, &FOLDERID_CommonPrograms] {
        if let Some(dir) = known_folder_path(folder_id) {
            collect_start_menu_lnk_entries(Path::new(&dir), 0, &mut entries);
        }
    }

    // 4. Games from `Config::load().games` (`src/games.rs`) and `crate::sys::stores::games()`.
    let cfg = crate::config::Config::load();
    for g in cfg.games {
        if g.path.trim().is_empty() {
            continue;
        }
        let name = if g.name.trim().is_empty() {
            crate::games::title(crate::games::exe_of(&g.path))
        } else {
            g.name
        };
        entries.push(StartAppEntry {
            app_id: normalize_app_id(&g.path),
            display_name: name,
            target_path: g.path.clone(),
            icon_path: g.path,
            source: StartAppSource::Game,
            store_tag: g.store,
            ..Default::default()
        });
    }
    for g in crate::sys::stores::games() {
        if g.path.trim().is_empty() {
            continue;
        }
        entries.push(StartAppEntry {
            app_id: normalize_app_id(&g.path),
            display_name: g.name,
            target_path: g.path.clone(),
            icon_path: g.path,
            source: StartAppSource::Game,
            store_tag: "Store".to_string(),
            ..Default::default()
        });
    }

    AppCatalog::from_entries(entries)
}

fn take_pwstr(p: PWSTR) -> String {
    // SAFETY: `p` is a COM-allocated NUL-terminated UTF-16 string returned by Shell APIs,
    // converted then immediately released via `CoTaskMemFree`.
    unsafe {
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

/// Resolves executable declared inside an MSIX/Appx `AppxManifest.xml` (mirroring `sys::catalog`).
fn resolve_package_manifest_exe(dir: &str, app_id: &str, name: &str) -> Option<String> {
    if dir.trim().is_empty() || app_id.trim().is_empty() {
        return None;
    }
    let manifest = std::fs::read_to_string(Path::new(dir).join("AppxManifest.xml")).ok()?;
    let id = app_id.split('!').nth(1)?;
    let at = manifest.find(&format!("Id=\"{id}\""))?;
    let start = manifest[..at].rfind('<')?;
    let end = manifest[start..].find('>')?;
    let tag = &manifest[start..start + end];
    let exe_off = tag.find("Executable=\"")? + 12;
    let exe_rest = &tag[exe_off..];
    let exe_rel = &exe_rest[..exe_rest.find('"')?];
    let path = Path::new(dir).join(exe_rel);
    let own = path.with_file_name(format!("{name}.exe"));
    Some(if own.is_file() { own } else { path }.display().to_string())
}

fn collect_apps_folder_entries(out: &mut Vec<StartAppEntry>) {
    // SAFETY: COM STA is initialized by caller; all returned COM interfaces & PWSTRs are
    // RAII-managed or freed via `take_pwstr`.
    unsafe {
        let Ok(folder) =
            SHGetKnownFolderItem::<IShellItem>(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)
        else {
            return;
        };
        let Ok(items) = folder.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems) else {
            return;
        };
        loop {
            let mut one = [None];
            let mut got = 0;
            if items.Next(&mut one, Some(&mut got)).is_err() || got == 0 {
                break;
            }
            let Some(item) = one[0].take() else { break };
            let Ok(item) = item.cast::<IShellItem2>() else {
                continue;
            };
            let Ok(name) = item.GetDisplayName(SIGDN_NORMALDISPLAY).map(take_pwstr) else {
                continue;
            };
            let Ok(parsing_id) = item
                .GetDisplayName(SIGDN_PARENTRELATIVEPARSING)
                .map(take_pwstr)
            else {
                continue;
            };
            if parsing_id.is_empty() {
                continue;
            }
            let link_target = item
                .GetString(&PKEY_LINK_TARGET_PATH)
                .map(take_pwstr)
                .unwrap_or_default();
            let link_args = item
                .GetString(&PKEY_LINK_ARGUMENTS)
                .map(take_pwstr)
                .unwrap_or_default();
            let pkg_dir = item
                .GetString(&PKEY_PACKAGE_INSTALL_PATH)
                .map(take_pwstr)
                .unwrap_or_default();
            let explicit_aumid = item
                .GetString(&PKEY_APPUSERMODEL_ID)
                .map(take_pwstr)
                .unwrap_or_default();

            let aumid = if !explicit_aumid.is_empty() {
                explicit_aumid
            } else {
                parsing_id.clone()
            };

            let mut target_path = link_target;
            let mut is_msix = false;
            if target_path.is_empty() {
                if let Some(pkg_exe) = resolve_package_manifest_exe(&pkg_dir, &aumid, &name) {
                    target_path = pkg_exe;
                    is_msix = true;
                } else {
                    target_path = format!("shell:AppsFolder\\{parsing_id}");
                    is_msix = !pkg_dir.is_empty() || aumid.contains('!');
                }
            } else if !pkg_dir.is_empty() {
                is_msix = true;
            }

            if is_uninstaller_or_doc(&name, &target_path, &link_args) {
                continue;
            }

            let is_pwa = is_pwa_shortcut(&target_path, &link_args);
            let source = if is_pwa {
                StartAppSource::Pwa
            } else if is_msix {
                StartAppSource::MsixStore
            } else {
                StartAppSource::Win32
            };

            let app_id = if is_pwa {
                pwa_canonical_id(&target_path, &link_args)
            } else if is_msix {
                normalize_app_id(&aumid)
            } else if !target_path.is_empty() && !target_path.starts_with("shell:") {
                normalize_app_id(&target_path)
            } else {
                normalize_app_id(&aumid)
            };

            out.push(StartAppEntry {
                app_id,
                display_name: name,
                target_path: target_path.clone(),
                args: link_args,
                working_dir: String::new(),
                icon_path: target_path,
                aumid,
                source,
                store_tag: if is_pwa {
                    "PWA".to_string()
                } else if is_msix {
                    "Store".to_string()
                } else {
                    String::new()
                },
            });
        }
    }
}

/// Scans a Start Menu programs folder (bounded depth, zero cloud hydration) for `.lnk` shortcuts,
/// capturing Edge/Chrome PWAs (`--app-id=`) and Win32 shortcuts.
pub fn collect_start_menu_lnk_entries(dir: &Path, depth: usize, out: &mut Vec<StartAppEntry>) {
    if depth > MAX_START_MENU_WALK_DEPTH {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for ent in rd.flatten() {
        let path = ent.path();
        let Ok(ft) = ent.file_type() else {
            continue;
        };
        if ft.is_dir() {
            collect_start_menu_lnk_entries(&path, depth + 1, out);
            continue;
        }
        let is_lnk = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("lnk"));
        if !is_lnk || crate::sys::mft::path_is_cloud_placeholder(&path) {
            continue;
        }
        let Ok(meta) = ent.metadata() else { continue };
        if meta.len() == 0 || meta.len() > MAX_LNK_READ_BYTES {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let Some(lnk) = parse_lnk_bytes_fallback(&bytes) else {
            continue;
        };
        let display_name = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        if display_name.is_empty()
            || is_uninstaller_or_doc(&display_name, &lnk.path, &lnk.args)
        {
            continue;
        }
        let is_pwa = is_pwa_shortcut(&lnk.path, &lnk.args);
        if is_pwa {
            out.push(StartAppEntry {
                app_id: pwa_canonical_id(&lnk.path, &lnk.args),
                display_name,
                target_path: lnk.path.clone(),
                args: lnk.args,
                working_dir: lnk.working_dir,
                icon_path: lnk.path,
                aumid: String::new(),
                source: StartAppSource::Pwa,
                store_tag: "PWA".to_string(),
            });
        } else if lnk.path.to_ascii_lowercase().ends_with(".exe") {
            out.push(StartAppEntry {
                app_id: normalize_app_id(&lnk.path),
                display_name,
                target_path: lnk.path.clone(),
                args: lnk.args,
                working_dir: lnk.working_dir,
                icon_path: lnk.path,
                aumid: String::new(),
                source: StartAppSource::Win32,
                store_tag: String::new(),
            });
        }
    }
}

/// Detects Chromium/Edge Progressive Web App shortcuts (`--app-id=` or `*_proxy.exe`).
pub fn is_pwa_shortcut(target_path: &str, args: &str) -> bool {
    let low_args = args.to_ascii_lowercase();
    if low_args.contains("--app-id=") {
        return true;
    }
    let low_target = target_path.to_ascii_lowercase();
    let file = low_target.rsplit(['\\', '/']).next().unwrap_or("");
    matches!(file, "chrome_proxy.exe" | "msedge_proxy.exe" | "brave_proxy.exe")
}

/// Extracts a stable `pwa:<id>` canonical key from `--app-id=<id>` arguments when present.
pub fn pwa_canonical_id(target_path: &str, args: &str) -> String {
    let low = args.to_ascii_lowercase();
    if let Some(pos) = low.find("--app-id=") {
        let rest = &args[pos + 9..];
        let trimmed = rest.trim_start_matches('"');
        let end = trimmed
            .find(|c: char| c.is_whitespace() || c == '"')
            .unwrap_or(trimmed.len());
        let id = trimmed[..end].trim();
        if !id.is_empty() {
            return format!("pwa:{}", id.to_ascii_lowercase());
        }
    }
    format!("pwa:{}", normalize_app_id(target_path))
}

/// Filters uninstallers, setup stubs, and non-application document shortcuts.
pub fn is_uninstaller_or_doc(name: &str, path: &str, args: &str) -> bool {
    let low_path = path.to_ascii_lowercase();
    let file = low_path.rsplit(['\\', '/']).next().unwrap_or("");
    let msi_remove = file == "msiexec.exe"
        && args.to_ascii_lowercase().split_whitespace().any(|a| {
            a.strip_prefix(['/', '-'])
                .is_some_and(|f| f == "uninstall" || f == "x" || f.starts_with("x{") || f.starts_with("x\""))
        });
    let low_name = name.to_lowercase();
    let uninst = msi_remove
        || file.starts_with("unins")
        || file.contains("uninstall")
        || low_name.contains("uninstall")
        || low_name.contains("desinstal");
    if uninst {
        return true;
    }
    const DOC_EXTS: [&str; 10] = [
        ".txt", ".pdf", ".chm", ".htm", ".html", ".url", ".rtf", ".md", ".ini", ".log",
    ];
    DOC_EXTS.iter().any(|ext| low_path.ends_with(ext))
}

/// Classifies an application entry into one of the 7 Start Menu categories (Item 2.2).
pub fn classify_app(entry: &StartAppEntry) -> AppCategory {
    if entry.source == StartAppSource::Game {
        return AppCategory::Games;
    }
    if entry.source == StartAppSource::Pwa {
        return AppCategory::StoreWebApps;
    }
    let hay = format!(
        "{} {} {} {} {}",
        entry.display_name.to_ascii_lowercase(),
        entry.target_path.to_ascii_lowercase(),
        entry.aumid.to_ascii_lowercase(),
        entry.store_tag.to_ascii_lowercase(),
        entry.args.to_ascii_lowercase(),
    );

    if matches_any(
        &hay,
        &[
            "steam",
            "epic games",
            "gog galaxy",
            "xbox",
            "playnite",
            "retroarch",
            "pcsx2",
            "rpcs3",
            "dolphin",
            "duckstation",
            "ppsspp",
            "battle.net",
            "ubisoft",
            "ea app",
            "riot client",
            "minecraft",
            "heroic",
            "lutris",
            "prisma launcher",
        ],
    ) {
        return AppCategory::Games;
    }

    if matches_any(
        &hay,
        &[
            "visual studio",
            "vscode",
            "code.exe",
            "cursor",
            "windsurf",
            "jetbrains",
            "rustrover",
            "intellij",
            "pycharm",
            "clion",
            "webstorm",
            "neovim",
            "nvim",
            "vim",
            "git",
            "github",
            "terminal",
            "wt.exe",
            "powershell",
            "pwsh",
            "cmd.exe",
            "wsl",
            "ubuntu",
            "docker",
            "podman",
            "postman",
            "insomnia",
            "dbeaver",
            "python",
            "node",
            "cmake",
            "renderdoc",
            "nsight",
            "wireshark",
            "fiddler",
            "x64dbg",
            "ghidra",
            "ida",
            "sublime",
            "notepad++",
        ],
    ) {
        return AppCategory::Development;
    }

    if matches_any(
        &hay,
        &[
            "photoshop",
            "illustrator",
            "premiere",
            "after effects",
            "lightroom",
            "davinci",
            "blender",
            "gimp",
            "krita",
            "inkscape",
            "aseprite",
            "figma",
            "obs64",
            "obs studio",
            "audacity",
            "fl studio",
            "ableton",
            "reaper",
            "spotify",
            "vlc",
            "mpv",
            "foobar",
            "musicbee",
            "handbrake",
            "ffmpeg",
            "paint",
            "fotos",
            "photos",
            "media player",
            "clipchamp",
            "kdenlive",
            "capcut",
        ],
    ) {
        return AppCategory::MediaCreation;
    }

    if matches_any(
        &hay,
        &[
            "chrome",
            "msedge",
            "edge",
            "firefox",
            "brave",
            "opera",
            "vivaldi",
            "zen browser",
            "arc",
            "discord",
            "telegram",
            "whatsapp",
            "slack",
            "teams",
            "zoom",
            "thunderbird",
            "outlook",
            "signal",
            "skype",
            "qbittorrent",
            "transmission",
            "filezilla",
        ],
    ) {
        return AppCategory::InternetCommunication;
    }

    if matches_any(
        &hay,
        &[
            "word",
            "excel",
            "powerpoint",
            "onenote",
            "libreoffice",
            "openoffice",
            "notion",
            "obsidian",
            "evernote",
            "todoist",
            "trello",
            "acrobat",
            "sumatrapdf",
            "foxit",
            "calibre",
            "calc",
            "calculadora",
            "calculator",
            "notepad.exe",
            "bloco de notas",
            "calend",
            "calendar",
            "sticky notes",
            "notas autoadesivas",
        ],
    ) {
        return AppCategory::Productivity;
    }

    if matches_any(
        &hay,
        &[
            "prisma",
            "7-zip",
            "7zfm",
            "winrar",
            "nanazip",
            "everything",
            "powertoys",
            "hwinfo",
            "cpu-z",
            "gpu-z",
            "msi afterburner",
            "rivatuner",
            "rtss",
            "process explorer",
            "process hacker",
            "system informer",
            "taskmgr",
            "gerenciador de tarefas",
            "control panel",
            "painel de controle",
            "configurações",
            "settings",
            "regedit",
            "mmc",
            "diskmgmt",
            "eventvwr",
            "services.msc",
            "explorer.exe",
            "snipping",
            "captura",
            "defender",
            "segurança do windows",
            "nvidia",
            "amd software",
            "intel graphics",
            "rufus",
            "crystaldisk",
            "treesize",
            "wiztree",
        ],
    ) {
        return AppCategory::SystemUtilities;
    }

    if matches!(
        entry.source,
        StartAppSource::MsixStore | StartAppSource::Pwa
    ) {
        return AppCategory::StoreWebApps;
    }

    AppCategory::SystemUtilities
}

fn matches_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|&needle| contains_token_bounded(haystack, needle))
}

/// Checks if `needle` occurs in `haystack` on non-alphanumeric token boundaries so short words
/// like `"git"`, `"ida"`, `"arc"`, or `"word"` never trigger false positives inside `"Logitech"`,
/// `"AIDA64"`, `"Search"`, or `"1Password"`.
fn contains_token_bounded(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() || needle.len() > haystack.len() {
        return false;
    }
    let hb = haystack.as_bytes();
    let nb = needle.as_bytes();
    let mut start = 0usize;
    while let Some(rel) = haystack[start..].find(needle) {
        let pos = start + rel;
        let before_ok = pos == 0 || !hb[pos - 1].is_ascii_alphanumeric();
        let end = pos + nb.len();
        let after_ok = end == hb.len() || !hb[end].is_ascii_alphanumeric();
        if before_ok && after_ok {
            return true;
        }
        start = pos + 1;
        while start < haystack.len() && !haystack.is_char_boundary(start) {
            start += 1;
        }
        if start >= haystack.len() {
            break;
        }
    }
    false
}

fn fold_diacritics_lower(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        let folded = match ch {
            'A'..='Z' => (ch as u8 - b'A' + b'a') as char,
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' => 'a',
            'ç' | 'Ç' => 'c',
            'è' | 'é' | 'ê' | 'ë' | 'È' | 'É' | 'Ê' | 'Ë' => 'e',
            'ì' | 'í' | 'î' | 'ï' | 'Ì' | 'Í' | 'Î' | 'Ï' => 'i',
            'ñ' | 'Ñ' => 'n',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ø' => 'o',
            'ù' | 'ú' | 'û' | 'ü' | 'Ù' | 'Ú' | 'Û' | 'Ü' => 'u',
            'ý' | 'ÿ' | 'Ý' | 'Ÿ' => 'y',
            other => other,
        };
        out.push(folded);
    }
    out
}

/// Folds the leading character of an application name to `'#'` or `'A'..='Z'`.
pub fn letter_bucket_for_name(name: &str) -> char {
    let Some(first) = name.trim().chars().next() else {
        return '#';
    };
    normalize_letter_bucket(first)
}

pub fn normalize_letter_bucket(c: char) -> char {
    let upper = match c {
        'a'..='z' => (c as u8 - b'a' + b'A') as char,
        'A'..='Z' => c,
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' => 'A',
        'ç' | 'Ç' => 'C',
        'è' | 'é' | 'ê' | 'ë' | 'È' | 'É' | 'Ê' | 'Ë' => 'E',
        'ì' | 'í' | 'î' | 'ï' | 'Ì' | 'Í' | 'Î' | 'Ï' => 'I',
        'ñ' | 'Ñ' => 'N',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ø' => 'O',
        'ù' | 'ú' | 'û' | 'ü' | 'Ù' | 'Ú' | 'Û' | 'Ü' => 'U',
        'ý' | 'ÿ' | 'Ý' | 'Ÿ' => 'Y',
        _ => '#',
    };
    if upper.is_ascii_uppercase() {
        upper
    } else {
        '#'
    }
}

#[inline]
fn letter_sort_key(bucket: char) -> u8 {
    if bucket.is_ascii_uppercase() {
        1 + (bucket as u8 - b'A')
    } else {
        0
    }
}

#[inline]
pub fn letter_mask_bit(letter: char) -> u32 {
    let bucket = normalize_letter_bucket(letter);
    if bucket.is_ascii_uppercase() {
        1u32 << (1 + (bucket as u32 - b'A' as u32))
    } else {
        1u32
    }
}

// ============================================================================
// Item 2.3 — Start Item Context Menu & OLE Jump List Bridge
// ============================================================================

/// Action selectable from a Start Menu item's right-click Context Menu / Jump List.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartContextAction {
    Open,
    RunAsAdmin,
    TogglePinStart,
    TogglePinTaskbar,
    OpenFileLocation(String),
    Uninstall(String),
    JumpList(JumpListAction),
}

/// One Start-specific built-in context menu row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartContextMenuItem {
    pub id: String,
    pub label: String,
    pub action: StartContextAction,
}

/// Complete context menu model for a Start Menu tile or All Apps entry, combining
/// Start-specific actions with the full OLE `.automaticDestinations-ms` / `.customDestinations-ms`
/// Jump List sections from `crate::bar::jumplist`.
#[derive(Clone, Debug)]
pub struct StartContextMenuModel {
    pub app: StartAppEntry,
    pub is_pinned_start: bool,
    pub is_pinned_taskbar: bool,
    /// Jump List sections (`Pinned`, `Recent`, `Tasks`) from `crate::bar::jumplist`.
    pub jump_list_sections: Vec<JumpListSection>,
    /// Start built-in actions (`Abrir`, `Executar como Administrador`, `Fixar/Desafixar Iniciar`,
    /// `Fixar/Desafixar Barra de Tarefas`, `Abrir local do arquivo`, `Desinstalar`).
    pub start_actions: Vec<StartContextMenuItem>,
    pub raw_jump_list: JumpListModel,
}

/// Builds the Start Menu context menu + Jump List model for `app`, reusing
/// `crate::bar::jumplist::{build_jump_list_model, JumpListCache, JumpListOverrides}`.
pub fn build_start_context_menu(
    app: &StartAppEntry,
    start_state: &StartState,
    bar_state: &BarState,
    jl_cache: &mut JumpListCache,
    jl_overrides: &JumpListOverrides,
) -> StartContextMenuModel {
    let jl_key = app.jump_list_key();
    let parsed_entries = jl_cache.load_for_app(jl_key);
    build_start_context_menu_with_entries(
        app,
        start_state,
        bar_state,
        &parsed_entries,
        jl_overrides,
    )
}

/// Deterministic variant accepting pre-parsed Jump List entries (for zero-I/O unit tests).
pub fn build_start_context_menu_with_entries(
    app: &StartAppEntry,
    start_state: &StartState,
    bar_state: &BarState,
    parsed_entries: &[crate::bar::jumplist::ParsedJumpEntry],
    jl_overrides: &JumpListOverrides,
) -> StartContextMenuModel {
    let canonical_id = app.canonical_id();
    let is_pinned_start = start_state.is_pinned(&canonical_id);
    let is_pinned_taskbar = bar_state.is_pinned(&canonical_id);

    let synthetic_group = TaskbarGroup {
        group_id: canonical_id.clone(),
        app_id: normalize_app_id(app.jump_list_key()),
        display_name: app.display_name.clone(),
        pinned: Some(app.to_bar_pinned_app()),
        windows: Vec::new(),
        is_active: false,
        is_flashing: false,
        visual_state: TaskbarItemVisualState::default(),
    };

    let raw_jump_list = build_jump_list_model(&synthetic_group, parsed_entries, jl_overrides, 1);

    // Keep Pinned, Recent, and Tasks Jump List sections; Start renders its own tailored app actions.
    let jump_list_sections: Vec<JumpListSection> = raw_jump_list
        .sections
        .iter()
        .filter(|s| {
            matches!(
                s.kind,
                JumpListSectionKind::Pinned
                    | JumpListSectionKind::Recent
                    | JumpListSectionKind::Tasks
            )
        })
        .cloned()
        .collect();

    let mut start_actions = Vec::with_capacity(6);
    start_actions.push(StartContextMenuItem {
        id: "start:open".into(),
        label: "Abrir".into(),
        action: StartContextAction::Open,
    });
    start_actions.push(StartContextMenuItem {
        id: "start:runas".into(),
        label: "Executar como Administrador".into(),
        action: StartContextAction::RunAsAdmin,
    });
    start_actions.push(StartContextMenuItem {
        id: "start:pin_start".into(),
        label: if is_pinned_start {
            "Desafixar do Iniciar".into()
        } else {
            "Fixar no Iniciar".into()
        },
        action: StartContextAction::TogglePinStart,
    });
    start_actions.push(StartContextMenuItem {
        id: "start:pin_taskbar".into(),
        label: if is_pinned_taskbar {
            "Desafixar da barra de tarefas".into()
        } else {
            "Fixar na barra de tarefas".into()
        },
        action: StartContextAction::TogglePinTaskbar,
    });

    if !app.target_path.is_empty() && !app.target_path.to_ascii_lowercase().starts_with("shell:") {
        start_actions.push(StartContextMenuItem {
            id: "start:open_location".into(),
            label: "Abrir local do arquivo".into(),
            action: StartContextAction::OpenFileLocation(app.target_path.clone()),
        });
    }

    start_actions.push(StartContextMenuItem {
        id: "start:uninstall".into(),
        label: "Desinstalar".into(),
        action: StartContextAction::Uninstall("ms-settings:appsfeatures".into()),
    });

    StartContextMenuModel {
        app: app.clone(),
        is_pinned_start,
        is_pinned_taskbar,
        jump_list_sections,
        start_actions,
        raw_jump_list,
    }
}

/// Atomically toggles Taskbar pinning in `BarState` on disk (protected with User-SID DACL).
/// Returns `Ok(true)` if the app is now pinned to the taskbar, `Ok(false)` if unpinned.
pub fn toggle_pin_taskbar_atomic(
    app: &StartAppEntry,
    bar_state_path: &Path,
) -> std::io::Result<bool> {
    let mut bar_state = BarState::load_from(bar_state_path);
    let now_pinned = bar_state.toggle_pin(app.to_bar_pinned_app());
    if let Some(parent) = bar_state_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    bar_state.save_to(bar_state_path)?;
    Ok(now_pinned)
}

/// Builds `(prisma_exe, args)` for "Abrir local do arquivo" (`prisma.exe --files /select,<target>`).
pub fn open_file_location_command(target_path: &str) -> Option<(PathBuf, Vec<String>)> {
    let clean = clean_text(target_path, 512);
    if clean.is_empty() || clean.to_ascii_lowercase().starts_with("shell:") {
        return None;
    }
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("prisma.exe"));
    Some((exe, vec!["--files".to_string(), format!("/select,{clean}")]))
}

/// Launches a Start application entry (normal or elevated via `runas`).
pub fn launch_start_app(app: &StartAppEntry, elevated: bool) -> bool {
    let target = if !app.target_path.trim().is_empty() {
        app.target_path.clone()
    } else if !app.aumid.trim().is_empty() {
        format!("shell:AppsFolder\\{}", app.aumid)
    } else {
        return false;
    };
    launch_app_shell_execute(&target, &app.args, &app.working_dir, elevated)
}

/// Executes a selected [`StartContextAction`], updating `StartState` / `BarState` atomically
/// or spawning the target / Jump List item.
pub fn execute_start_context_action(
    app: &StartAppEntry,
    action: &StartContextAction,
    start_state: &mut StartState,
    start_state_path: &Path,
    bar_state_path: &Path,
) -> Result<(), String> {
    match action {
        StartContextAction::Open => {
            if launch_start_app(app, false) {
                Ok(())
            } else {
                Err("Falha ao abrir aplicativo".into())
            }
        }
        StartContextAction::RunAsAdmin => {
            if launch_start_app(app, true) {
                Ok(())
            } else {
                Err("Falha ao executar aplicativo como administrador".into())
            }
        }
        StartContextAction::TogglePinStart => {
            let key = app.canonical_id();
            if start_state.is_pinned(&key) {
                start_state.unpin_app(&key, true);
            } else {
                start_state.pin_app(app.clone());
            }
            start_state
                .save_to(start_state_path)
                .map_err(|e| format!("Falha ao salvar start_state.json: {e}"))
        }
        StartContextAction::TogglePinTaskbar => {
            toggle_pin_taskbar_atomic(app, bar_state_path)
                .map(|_| ())
                .map_err(|e| format!("Falha ao atualizar bar_state.json: {e}"))
        }
        StartContextAction::OpenFileLocation(path) => {
            let Some((exe, args)) = open_file_location_command(path) else {
                return Err("Local do arquivo indisponível para este item".into());
            };
            std::process::Command::new(exe)
                .args(args)
                .spawn()
                .map(|_| ())
                .map_err(|e| format!("Falha ao abrir Prisma Files: {e}"))
        }
        StartContextAction::Uninstall(target) => {
            if launch_app_shell_execute(target, "", "", false) {
                Ok(())
            } else {
                Err("Falha ao abrir desinstalação".into())
            }
        }
        StartContextAction::JumpList(jl_action) => match jl_action {
            JumpListAction::OpenTarget {
                path,
                args,
                working_dir,
            } => {
                if launch_app_shell_execute(path, args, working_dir, false) {
                    Ok(())
                } else {
                    Err("Falha ao abrir item da Jump List".into())
                }
            }
            JumpListAction::LaunchNewWindow => {
                if launch_start_app(app, false) {
                    Ok(())
                } else {
                    Err("Falha ao abrir nova janela".into())
                }
            }
            JumpListAction::LaunchElevated => {
                if launch_start_app(app, true) {
                    Ok(())
                } else {
                    Err("Falha ao executar elevado".into())
                }
            }
            JumpListAction::TogglePinApp => {
                toggle_pin_taskbar_atomic(app, bar_state_path)
                    .map(|_| ())
                    .map_err(|e| format!("Falha ao atualizar bar_state.json: {e}"))
            }
            JumpListAction::SendToNextMonitor
            | JumpListAction::CloseWindow(_)
            | JumpListAction::CloseAllWindows => Ok(()),
        },
    }
}

// ============================================================================
// Item 2.4 — Optional Zero-Hydration Recents Reader
// ============================================================================

/// A single recently opened file/folder entry parsed from Windows Recent `.lnk` files
/// strictly without hydrating OneDrive/DriveFS cloud placeholders.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecentFileItem {
    pub display_name: String,
    pub lnk_path: PathBuf,
    pub target_path: String,
    pub modified_unix_secs: u64,
    pub is_dir: bool,
}

/// Loads up to `max_items` recent items from `%APPDATA%\Microsoft\Windows\Recent`.
/// Completely skipped (zero I/O) when `show_recents == false`.
pub fn load_recent_items(show_recents: bool, max_items: usize) -> Vec<RecentFileItem> {
    if !show_recents || max_items == 0 {
        return Vec::new();
    }
    let Some(dir) = known_folder_path(&FOLDERID_Recent) else {
        return Vec::new();
    };
    load_recent_items_from_dir(Path::new(&dir), show_recents, max_items)
}

/// Testable directory-scoped zero-hydration Recents reader.
pub fn load_recent_items_from_dir(
    dir: &Path,
    show_recents: bool,
    max_items: usize,
) -> Vec<RecentFileItem> {
    if !show_recents || max_items == 0 {
        return Vec::new();
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };

    let mut candidates: Vec<(u64, PathBuf)> = Vec::new();
    for ent in rd.flatten() {
        let path = ent.path();
        let is_lnk = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("lnk"));
        if !is_lnk {
            continue;
        }
        let Ok(meta) = ent.metadata() else {
            continue;
        };
        if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_LNK_READ_BYTES {
            continue;
        }
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        candidates.push((mtime, path));
    }

    candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    candidates.truncate(MAX_RECENT_LNK_CANDIDATES);

    let mut seen_targets: HashSet<String> = HashSet::with_capacity(max_items);
    let mut out: Vec<RecentFileItem> = Vec::with_capacity(max_items);

    for (mtime, lnk_path) in candidates {
        if out.len() >= max_items {
            break;
        }
        // Guard 1: never hydrate a cloud-placeholder `.lnk` itself.
        if crate::sys::mft::path_is_cloud_placeholder(&lnk_path) {
            continue;
        }
        let Ok(bytes) = std::fs::read(&lnk_path) else {
            continue;
        };
        let Some(parsed) = parse_lnk_bytes_fallback(&bytes) else {
            continue;
        };
        let target = clean_text(&parsed.path, 512);
        if target.is_empty() || is_unc_network_path(&target) {
            continue;
        }
        let target_path = Path::new(&target);
        // Guard 2: never touch/hydrate a cloud-placeholder target (also fails closed if missing).
        if crate::sys::mft::path_is_cloud_placeholder(target_path) {
            continue;
        }
        let dedup_key = target.to_ascii_lowercase();
        if !seen_targets.insert(dedup_key) {
            continue;
        }
        let is_dir = target_path.is_dir();
        let display_name = target_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                lnk_path
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| target.clone());

        out.push(RecentFileItem {
            display_name: clean_text(&display_name, 96),
            lnk_path,
            target_path: target,
            modified_unix_secs: mtime,
            is_dir,
        });
    }

    out
}

/// Instantly clears `.lnk` entries from `%APPDATA%\Microsoft\Windows\Recent`.
/// Returns the number of `.lnk` files removed.
pub fn clear_recent_items() -> usize {
    let Some(dir) = known_folder_path(&FOLDERID_Recent) else {
        return 0;
    };
    clear_recent_items_in(Path::new(&dir))
}

/// Testable directory-scoped clear-recents helper.
pub fn clear_recent_items_in(dir: &Path) -> usize {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut removed = 0usize;
    for ent in rd.flatten() {
        let path = ent.path();
        let is_lnk = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("lnk"));
        if is_lnk && std::fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// Returns `true` for UNC network paths (`\\server\share` or `\\?\UNC\...`) so synchronous
/// Recents loading never stalls for 15–30 s on an unreachable SMB host.
pub fn is_unc_network_path(path: &str) -> bool {
    let trimmed = path.trim();
    if trimmed.len() >= 8 && trimmed.as_bytes()[..8].eq_ignore_ascii_case(br"\\?\UNC\") {
        return true;
    }
    trimmed.starts_with(r"\\") && !trimmed.starts_with(r"\\?\")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bar::jumplist::ParsedJumpEntry;

    fn make_entry(name: &str, path: &str, source: StartAppSource) -> StartAppEntry {
        StartAppEntry {
            app_id: normalize_app_id(path),
            display_name: name.to_string(),
            target_path: path.to_string(),
            source,
            ..Default::default()
        }
    }

    #[test]
    fn catalog_alphabetical_jump_and_seven_categories() {
        let entries = vec![
            make_entry("7-Zip File Manager", r"C:\Program Files\7-Zip\7zFM.exe", StartAppSource::Win32),
            make_entry("Áudio Studio", r"C:\Apps\Audacity\audacity.exe", StartAppSource::Win32),
            make_entry("Visual Studio Code", r"C:\Apps\VSCode\Code.exe", StartAppSource::Win32),
            make_entry("Elden Ring", r"D:\Games\EldenRing\eldenring.exe", StartAppSource::Game),
            make_entry("Discord", r"C:\Apps\Discord\Discord.exe", StartAppSource::Win32),
            make_entry("LibreOffice Writer", r"C:\Apps\LibreOffice\swriter.exe", StartAppSource::Win32),
            StartAppEntry {
                app_id: "pwa:abcdef123".into(),
                display_name: "YouTube Music".into(),
                target_path: r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge_proxy.exe".into(),
                args: "--profile-directory=Default --app-id=abcdef123".into(),
                source: StartAppSource::Pwa,
                store_tag: "PWA".into(),
                ..Default::default()
            },
            // Uninstaller must be filtered out.
            make_entry("Uninstall Foo", r"C:\Apps\Foo\unins000.exe", StartAppSource::Win32),
        ];

        let cat = AppCatalog::from_entries(entries);
        assert_eq!(cat.len(), 7);
        assert!(cat.has_letter('#'));
        assert!(cat.has_letter('A')); // Áudio Studio folded to 'A'
        assert!(cat.has_letter('D'));
        assert!(cat.has_letter('E'));
        assert!(cat.has_letter('L'));
        assert!(cat.has_letter('V'));
        assert!(cat.has_letter('Y'));
        assert!(!cat.has_letter('Z'));

        assert_eq!(cat.first_index_for_letter('#'), Some(0));
        assert_eq!(cat.first_index_for_letter('A'), Some(1));
        assert_eq!(cat.first_index_for_letter('Z'), None);

        let cats = cat.category_groups();
        let labels: Vec<&str> = cats.iter().map(|c| c.label).collect();
        assert!(labels.contains(&"Sistema & Utilitários"));
        assert!(labels.contains(&"Mídia & Criação"));
        assert!(labels.contains(&"Desenvolvimento & Terminais"));
        assert!(labels.contains(&"Jogos"));
        assert!(labels.contains(&"Internet & Comunicação"));
        assert!(labels.contains(&"Produtividade & Trabalho"));
        assert!(labels.contains(&"Loja / Web Apps"));
    }

    #[test]
    fn pwa_detection_and_canonical_id() {
        assert!(is_pwa_shortcut(
            r"C:\Program Files\Google\Chrome\Application\chrome_proxy.exe",
            r"--profile-directory=Default --app-id=cinhimbnkkaeohfgghhklpknlkffjgod"
        ));
        assert_eq!(
            pwa_canonical_id(
                r"C:\chrome_proxy.exe",
                r"--profile-directory=Default --app-id=CinhimbnK"
            ),
            "pwa:cinhimbnk"
        );
    }

    #[test]
    fn start_context_menu_integrates_jumplist_and_atomic_bar_pin() {
        let dir = std::env::temp_dir().join(format!(
            "prisma_start_ctx_test_{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let bar_path = dir.join("bar_state.json");

        let app = make_entry("Visual Studio Code", r"C:\Apps\VSCode\Code.exe", StartAppSource::Win32);
        let mut start_state = StartState::default();
        start_state.pin_app(app.clone());
        let bar_state = BarState::default();

        let parsed_jl = vec![
            ParsedJumpEntry {
                id: "recent:1".into(),
                label: "Cargo.toml".into(),
                path: r"C:\src\Prisma\Prisma\Cargo.toml".into(),
                args: String::new(),
                working_dir: String::new(),
                is_pinned: false,
                is_task: false,
            },
            ParsedJumpEntry {
                id: "task:1".into(),
                label: "Nova Janela".into(),
                path: r"C:\Apps\VSCode\Code.exe".into(),
                args: "--new-window".into(),
                working_dir: String::new(),
                is_pinned: false,
                is_task: true,
            },
        ];

        let model = build_start_context_menu_with_entries(
            &app,
            &start_state,
            &bar_state,
            &parsed_jl,
            &JumpListOverrides::default(),
        );
        assert!(model.is_pinned_start);
        assert!(!model.is_pinned_taskbar);
        assert_eq!(model.jump_list_sections.len(), 2); // Recent + Tasks
        assert_eq!(model.start_actions.len(), 6);
        assert_eq!(model.start_actions[2].label, "Desafixar do Iniciar");
        assert_eq!(model.start_actions[3].label, "Fixar na barra de tarefas");

        // Atomic taskbar pin toggle writes valid BarState JSON with User-SID DACL.
        assert!(toggle_pin_taskbar_atomic(&app, &bar_path).unwrap());
        let reloaded_bar = BarState::load_from(&bar_path);
        assert!(reloaded_bar.is_pinned(&app.canonical_id()));
        assert!(!toggle_pin_taskbar_atomic(&app, &bar_path).unwrap());
        let reloaded_bar2 = BarState::load_from(&bar_path);
        assert!(!reloaded_bar2.is_pinned(&app.canonical_id()));

        let (_, args) = open_file_location_command(&app.target_path).unwrap();
        assert_eq!(args, vec!["--files", r"/select,C:\Apps\VSCode\Code.exe"]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recents_skipped_when_disabled_and_clearable() {
        let dir = std::env::temp_dir().join(format!(
            "prisma_start_recents_test_{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let lnk = dir.join("dummy.lnk");
        std::fs::write(&lnk, b"not-a-valid-lnk").unwrap();

        // Disabled -> zero items, zero work.
        assert!(load_recent_items_from_dir(&dir, false, 12).is_empty());
        // Clear removes `.lnk` files cleanly.
        assert_eq!(clear_recent_items_in(&dir), 1);
        assert!(!lnk.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn classify_app_avoids_substring_false_positives_and_diacritics_sort_cleanly() {
        let logi = make_entry("Logitech G HUB", r"C:\Program Files\LGHUB\lghub.exe", StartAppSource::Win32);
        let aida = make_entry("AIDA64 Extreme", r"C:\Apps\AIDA64\aida64.exe", StartAppSource::Win32);
        let onepass = make_entry("1Password", r"C:\Apps\1Password\1Password.exe", StartAppSource::Win32);
        assert_ne!(classify_app(&logi), AppCategory::Development);
        assert_ne!(classify_app(&aida), AppCategory::Development);
        assert_ne!(classify_app(&onepass), AppCategory::Productivity);

        // Diacritic sort order inside 'A' bucket: "Áudio" must sort before "Az".
        let cat = AppCatalog::from_entries(vec![
            make_entry("Az Utility", r"C:\Apps\az.exe", StartAppSource::Win32),
            make_entry("Áudio Studio", r"C:\Apps\audio.exe", StartAppSource::Win32),
        ]);
        assert_eq!(cat.apps[0].entry.display_name, "Áudio Studio");
        assert_eq!(cat.apps[1].entry.display_name, "Az Utility");

        // UNC network paths skipped cleanly in Recents.
        assert!(is_unc_network_path(r"\\nas01\share\report.docx"));
        assert!(is_unc_network_path(r"\\?\UNC\nas01\share\report.docx"));
        assert!(!is_unc_network_path(r"C:\Users\Jael\doc.txt"));
        assert!(!is_unc_network_path(r"\\?\C:\Users\Jael\doc.txt"));
    }
}

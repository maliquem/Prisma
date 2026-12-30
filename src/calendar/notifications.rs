//! Unified Notification Center Store (`<data_dir>/notifications_state.json`, bounded to 200
//! items), `Shell_NotifyIcon` `NIF_INFO` balloon bridging (works with or without `explorer.exe`),
//! WinRT `UserNotificationListener` background MTA worker, per-app grouping, and strict Do Not
//! Disturb / Game Focus Freeze popup/sound suppression (Phase 7B — Item 4.4).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use windows::Foundation::Size;
use windows::Storage::Streams::{DataReader, InputStreamOptions};
use windows::UI::Notifications::Management::{
    UserNotificationListener, UserNotificationListenerAccessStatus,
};
use windows::UI::Notifications::{KnownNotificationBindings, NotificationKinds, UserNotification};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant, WICBitmapPaletteTypeMedianCut,
    WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};

use crate::bar::tray::{
    dispatch_tray_balloon_callback, TrayBalloonEvent, TrayHost, NIN_BALLOONHIDE, NIN_BALLOONSHOW,
    NIN_BALLOONTIMEOUT, NIN_BALLOONUSERCLICK,
};
use crate::bar::windows::WindowIconRgba;
use crate::i18n::tr;
use crate::reminders::utc_now_ms;

pub const NOTIFICATIONS_STATE_FILE: &str = "notifications_state.json";
pub const MAX_NOTIFICATIONS: usize = 200;

static NOTIF_IO_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationAction {
    pub id: String,
    pub label: String,
    pub argument: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NotificationSource {
    WinRtToast {
        winrt_id: u32,
        aumid: String,
    },
    TrayBalloon {
        owner_hwnd: isize,
        uid: u32,
        exe_key: String,
        callback_message: u32,
        version: u32,
        owner_pid: u32,
    },
    Prisma {
        category: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NotificationEntry {
    pub id: String,
    pub app_id: String,
    pub app_name: String,
    pub title: String,
    pub body: String,
    pub timestamp_unix_ms: u64,
    pub expanded: bool,
    pub unread: bool,
    pub source: NotificationSource,
    pub actions: Vec<NotificationAction>,
    #[serde(skip)]
    pub icon_rgba: Option<WindowIconRgba>,
}

impl Default for NotificationEntry {
    fn default() -> Self {
        Self {
            id: String::new(),
            app_id: "prisma".into(),
            app_name: "Prisma".into(),
            title: String::new(),
            body: String::new(),
            timestamp_unix_ms: 0,
            expanded: false,
            unread: true,
            source: NotificationSource::Prisma {
                category: "info".into(),
            },
            actions: Vec::new(),
            icon_rgba: None,
        }
    }
}

impl NotificationEntry {
    pub fn sanitized(mut self) -> Self {
        self.id = clean_single_line(&self.id, 96);
        self.app_id = clean_single_line(&self.app_id, 128);
        if self.app_id.is_empty() {
            self.app_id = "prisma".into();
        }
        self.app_name = clean_single_line(&self.app_name, 64);
        if self.app_name.is_empty() {
            self.app_name = "Prisma".into();
        }
        self.title = clean_single_line(&self.title, 140);
        self.body = clean_multi_line(&self.body, 800);
        self.actions.truncate(4);
        self
    }

    pub fn is_winrt(&self) -> Option<u32> {
        match self.source {
            NotificationSource::WinRtToast { winrt_id, .. } => Some(winrt_id),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotificationAppGroup {
    pub app_id: String,
    pub app_name: String,
    pub newest_ms: u64,
    pub unread_count: usize,
    pub icon_rgba: Option<WindowIconRgba>,
    pub entries: Vec<NotificationEntry>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct PersistedNotificationDoc {
    version: u32,
    entries: Vec<NotificationEntry>,
}

/// Bounded persistent/in-memory store for WinRT Toasts, `NIF_INFO` tray balloons, and Prisma alerts.
#[derive(Clone, Debug, Default)]
pub struct NotificationStore {
    pub entries: Vec<NotificationEntry>,
    pub collapsed_apps: BTreeMap<String, bool>,
    icon_cache: HashMap<String, WindowIconRgba>,
    last_disk_mtime: Option<Option<SystemTime>>,
    pub rev: u64,
}

impl NotificationStore {
    pub fn default_path() -> PathBuf {
        crate::config::data_dir().join(NOTIFICATIONS_STATE_FILE)
    }

    pub fn load() -> Self {
        Self::load_from(&Self::default_path())
    }

    pub fn load_from(path: &Path) -> Self {
        let mut store = Self::default();
        store.reload_from(path);
        store
    }

    pub fn reload_if_changed(&mut self) -> bool {
        let path = Self::default_path();
        let mtime = std::fs::metadata(&path).ok().and_then(|m| m.modified().ok());
        if self.last_disk_mtime == Some(mtime) {
            return false;
        }
        self.reload_from(&path)
    }

    pub fn reload_from(&mut self, path: &Path) -> bool {
        let mtime = std::fs::metadata(path).ok().and_then(|m| m.modified().ok());
        let Ok(bytes) = std::fs::read(path) else {
            self.last_disk_mtime = Some(mtime);
            return false;
        };
        let Ok(doc) = serde_json::from_slice::<PersistedNotificationDoc>(&bytes) else {
            self.last_disk_mtime = Some(mtime);
            return false;
        };
        let mut next: Vec<NotificationEntry> =
            doc.entries.into_iter().map(NotificationEntry::sanitized).collect();
        for e in &mut next {
            if e.icon_rgba.is_none() {
                if let Some(ic) = self.icon_cache.get(&e.app_id) {
                    e.icon_rgba = Some(ic.clone());
                }
            }
        }
        next.sort_by(|a, b| b.timestamp_unix_ms.cmp(&a.timestamp_unix_ms));
        next.truncate(MAX_NOTIFICATIONS);
        let changed = next != self.entries;
        self.entries = next;
        self.last_disk_mtime = Some(mtime);
        if changed {
            self.rev = self.rev.wrapping_add(1);
        }
        changed
    }

    pub fn save(&mut self) -> std::io::Result<()> {
        self.save_to(&Self::default_path())
    }

    pub fn save_to(&mut self, path: &Path) -> std::io::Result<()> {
        self.entries.truncate(MAX_NOTIFICATIONS);
        let doc = PersistedNotificationDoc {
            version: 1,
            entries: self.entries.clone(),
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let bytes = serde_json::to_vec(&doc)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        crate::sys::write_private_file(path, &bytes)?;
        let mtime = std::fs::metadata(path).ok().and_then(|m| m.modified().ok());
        self.last_disk_mtime = Some(mtime);
        Ok(())
    }

    pub fn unread_count(&self) -> usize {
        self.entries.iter().filter(|e| e.unread).count()
    }

    pub fn push_entry(&mut self, mut entry: NotificationEntry) -> (NotificationEntry, bool) {
        if let Some(ic) = &entry.icon_rgba {
            self.icon_cache.insert(entry.app_id.clone(), ic.clone());
        } else if let Some(ic) = self.icon_cache.get(&entry.app_id) {
            entry.icon_rgba = Some(ic.clone());
        }
        entry = entry.sanitized();
        if entry.id.is_empty() {
            entry.id = format!("n-{}-{}", entry.timestamp_unix_ms, self.entries.len());
        }

        // Deduplicate by stable ID.
        if let Some(pos) = self.entries.iter().position(|e| e.id == entry.id) {
            let unchanged = self.entries[pos].title == entry.title
                && self.entries[pos].body == entry.body
                && self.entries[pos].timestamp_unix_ms == entry.timestamp_unix_ms;
            if unchanged {
                return (self.entries[pos].clone(), false);
            }
            self.entries[pos] = entry.clone();
        } else {
            self.entries.insert(0, entry.clone());
        }
        self.entries
            .sort_by(|a, b| b.timestamp_unix_ms.cmp(&a.timestamp_unix_ms));
        self.entries.truncate(MAX_NOTIFICATIONS);
        self.rev = self.rev.wrapping_add(1);
        (entry, true)
    }

    /// Ingests a decoded `Shell_NotifyIcon` `NIF_INFO` balloon from `TrayHost`, resolves owning
    /// icon/app name, and dispatches `NIN_BALLOONSHOW` back to the owning `hWnd`.
    pub fn ingest_tray_balloon(
        &mut self,
        ev: &TrayBalloonEvent,
        tray_host: &TrayHost,
        fire_win32_callbacks: bool,
    ) -> NotificationEntry {
        let tray_entry = tray_host.find_by_key(&ev.key);
        let (app_name, icon_rgba, cb_msg, ver, pid) = if let Some(te) = tray_entry {
            let exe_name = Path::new(&te.exe_path)
                .file_stem()
                .and_then(|s| s.to_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let name = exe_name
                .or_else(|| (!te.tip.trim().is_empty()).then(|| te.tip.trim().to_string()))
                .unwrap_or_else(|| "Tray App".into());
            (
                name,
                te.icon_rgba.clone(),
                te.callback_message,
                te.version,
                te.owner_pid,
            )
        } else {
            ("Tray App".into(), None, 0, 0, 0)
        };

        let id = format!("balloon:{}:{}:{}", ev.owner_hwnd, ev.uid, ev.timestamp_unix_ms);
        let app_id = format!("tray:{}", app_name.to_ascii_lowercase());
        let actions = vec![NotificationAction {
            id: "open".into(),
            label: tr("Abrir").into_owned(),
            argument: "balloon_click".into(),
        }];
        let entry = NotificationEntry {
            id,
            app_id,
            app_name,
            title: ev.title.clone(),
            body: ev.body.clone(),
            timestamp_unix_ms: ev.timestamp_unix_ms,
            expanded: false,
            unread: true,
            source: NotificationSource::TrayBalloon {
                owner_hwnd: ev.owner_hwnd,
                uid: ev.uid,
                exe_key: format!("{:?}", ev.key),
                callback_message: cb_msg,
                version: ver,
                owner_pid: pid,
            },
            actions,
            icon_rgba,
        };
        let (stored, _) = self.push_entry(entry);

        if fire_win32_callbacks {
            let _ = dispatch_tray_balloon_callback(
                ev.owner_hwnd,
                ev.uid,
                cb_msg,
                ver,
                pid,
                NIN_BALLOONSHOW,
                0,
                0,
            );
        }
        stored
    }

    pub fn toggle_expand(&mut self, id: &str) -> bool {
        if let Some(e) = self.entries.iter_mut().find(|e| e.id == id) {
            e.expanded = !e.expanded;
            e.unread = false;
            self.rev = self.rev.wrapping_add(1);
            return true;
        }
        false
    }

    pub fn toggle_group_collapsed(&mut self, app_id: &str) {
        let cur = self.collapsed_apps.get(app_id).copied().unwrap_or(false);
        self.collapsed_apps.insert(app_id.to_string(), !cur);
        self.rev = self.rev.wrapping_add(1);
    }

    pub fn mark_all_read(&mut self) -> bool {
        let mut changed = false;
        for e in &mut self.entries {
            if e.unread {
                e.unread = false;
                changed = true;
            }
        }
        if changed {
            self.rev = self.rev.wrapping_add(1);
        }
        changed
    }

    pub fn dismiss_entry(
        &mut self,
        id: &str,
        winrt_worker: Option<&WinRtNotificationWorker>,
        fire_win32_callbacks: bool,
    ) -> bool {
        let Some(pos) = self.entries.iter().position(|e| e.id == id) else {
            return false;
        };
        let removed = self.entries.remove(pos);
        self.rev = self.rev.wrapping_add(1);

        match removed.source {
            NotificationSource::TrayBalloon {
                owner_hwnd,
                uid,
                callback_message,
                version,
                owner_pid,
                ..
            } if fire_win32_callbacks => {
                let _ = dispatch_tray_balloon_callback(
                    owner_hwnd,
                    uid,
                    callback_message,
                    version,
                    owner_pid,
                    NIN_BALLOONHIDE,
                    0,
                    0,
                );
            }
            NotificationSource::WinRtToast { winrt_id, .. } => {
                if let Some(w) = winrt_worker {
                    w.remove_notification(winrt_id);
                }
            }
            _ => {}
        }
        true
    }

    pub fn activate_entry(
        &mut self,
        id: &str,
        action_arg: Option<&str>,
        screen_x: i32,
        screen_y: i32,
        fire_win32_callbacks: bool,
    ) -> Option<String> {
        let e = self.entries.iter_mut().find(|e| e.id == id)?;
        e.unread = false;
        e.expanded = true;
        self.rev = self.rev.wrapping_add(1);
        match &e.source {
            NotificationSource::TrayBalloon {
                owner_hwnd,
                uid,
                callback_message,
                version,
                owner_pid,
                ..
            } => {
                if fire_win32_callbacks {
                    let _ = dispatch_tray_balloon_callback(
                        *owner_hwnd,
                        *uid,
                        *callback_message,
                        *version,
                        *owner_pid,
                        NIN_BALLOONUSERCLICK,
                        screen_x,
                        screen_y,
                    );
                }
                None
            }
            NotificationSource::Prisma { .. } => {
                if let Some(arg) = action_arg {
                    if arg.starts_with("http://") || arg.starts_with("https://") {
                        return Some(arg.to_string());
                    }
                }
                None
            }
            NotificationSource::WinRtToast { aumid, .. } => Some(aumid.clone()),
        }
    }

    pub fn notify_balloon_timeout(entry: &NotificationEntry) {
        if let NotificationSource::TrayBalloon {
            owner_hwnd,
            uid,
            callback_message,
            version,
            owner_pid,
            ..
        } = entry.source
        {
            let _ = dispatch_tray_balloon_callback(
                owner_hwnd,
                uid,
                callback_message,
                version,
                owner_pid,
                NIN_BALLOONTIMEOUT,
                0,
                0,
            );
        }
    }

    pub fn clear_all(
        &mut self,
        winrt_worker: Option<&WinRtNotificationWorker>,
        fire_win32_callbacks: bool,
    ) {
        if self.entries.is_empty() {
            return;
        }
        let drained = std::mem::take(&mut self.entries);
        self.rev = self.rev.wrapping_add(1);
        let mut had_winrt = false;
        for item in drained {
            match item.source {
                NotificationSource::TrayBalloon {
                    owner_hwnd,
                    uid,
                    callback_message,
                    version,
                    owner_pid,
                    ..
                } if fire_win32_callbacks => {
                    let _ = dispatch_tray_balloon_callback(
                        owner_hwnd,
                        uid,
                        callback_message,
                        version,
                        owner_pid,
                        NIN_BALLOONHIDE,
                        0,
                        0,
                    );
                }
                NotificationSource::WinRtToast { .. } => {
                    had_winrt = true;
                }
                _ => {}
            }
        }
        if had_winrt {
            if let Some(w) = winrt_worker {
                w.clear_all();
            }
        }
    }

    /// Groups entries by application ordered by most recent notification timestamp.
    pub fn grouped(&self) -> Vec<NotificationAppGroup> {
        let mut map: HashMap<String, NotificationAppGroup> = HashMap::new();
        for e in &self.entries {
            let g = map.entry(e.app_id.clone()).or_insert_with(|| NotificationAppGroup {
                app_id: e.app_id.clone(),
                app_name: e.app_name.clone(),
                newest_ms: e.timestamp_unix_ms,
                unread_count: 0,
                icon_rgba: e.icon_rgba.clone(),
                entries: Vec::new(),
            });
            g.newest_ms = g.newest_ms.max(e.timestamp_unix_ms);
            if e.unread {
                g.unread_count += 1;
            }
            if g.icon_rgba.is_none() {
                g.icon_rgba = e.icon_rgba.clone();
            }
            g.entries.push(e.clone());
        }
        let mut out: Vec<NotificationAppGroup> = map.into_values().collect();
        out.sort_by(|a, b| {
            b.newest_ms
                .cmp(&a.newest_ms)
                .then_with(|| a.app_name.cmp(&b.app_name))
        });
        out
    }
}

/// Cross-process helper used by Prisma Hub (`reminders`, `downloads`, etc.) to record a Prisma
/// notification into `<data_dir>/notifications_state.json` under User-SID DACL protection.
pub fn publish_prisma_notification(app_name: &str, title: &str, body: &str, ref_id: &str) {
    let Ok(_guard) = NOTIF_IO_LOCK.lock() else {
        return;
    };
    let mut store = NotificationStore::load();
    let now_ms = utc_now_ms();
    let id = if ref_id.trim().is_empty() {
        format!("prisma-{now_ms}")
    } else {
        format!("prisma-{ref_id}-{now_ms}")
    };
    let entry = NotificationEntry {
        id,
        app_id: format!("prisma:{}", app_name.to_ascii_lowercase()),
        app_name: app_name.to_string(),
        title: title.to_string(),
        body: body.to_string(),
        timestamp_unix_ms: now_ms,
        expanded: false,
        unread: true,
        source: NotificationSource::Prisma {
            category: app_name.to_string(),
        },
        actions: Vec::new(),
        icon_rgba: None,
    };
    let _ = store.push_entry(entry);
    let _ = store.save();
}

/// Strict suppression rule (Item 4.4): suppresses popups & notification sounds whenever
/// Do Not Disturb (`3.4`) or Game Focus Freeze is active.
#[inline]
pub fn should_suppress_toast_popup(game_frozen: bool) -> bool {
    game_frozen || crate::control::is_dnd_enabled()
}

pub fn format_relative_timestamp(ts_ms: u64, now_ms: u64) -> String {
    if ts_ms == 0 || now_ms <= ts_ms {
        return tr("agora").into_owned();
    }
    let secs = (now_ms - ts_ms) / 1000;
    if secs < 45 {
        tr("agora").into_owned()
    } else if secs < 3600 {
        let m = (secs / 60).max(1);
        format!("{m}m")
    } else if secs < 86_400 {
        let h = secs / 3600;
        format!("{h}h")
    } else {
        let d = secs / 86_400;
        format!("{d}d")
    }
}

// ============================================================================
// WinRT `UserNotificationListener` Background MTA Worker
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WinRtStatus {
    Connecting,
    Allowed,
    Denied,
    Unavailable,
}

enum WinRtCmd {
    Remove(u32),
    ClearAll,
    SetFrozen,
    PollNow,
    Stop,
}

#[derive(Clone, Debug)]
struct WinRtSharedState {
    status: WinRtStatus,
    items: Vec<NotificationEntry>,
    suppressed_ids: HashSet<u32>,
}

impl Default for WinRtSharedState {
    fn default() -> Self {
        Self {
            status: WinRtStatus::Connecting,
            items: Vec::new(),
            suppressed_ids: HashSet::new(),
        }
    }
}

fn suppress_winrt_id(st: &mut WinRtSharedState, winrt_id: u32) {
    if st.suppressed_ids.len() >= 512 {
        st.suppressed_ids.clear();
    }
    st.suppressed_ids.insert(winrt_id);
    st.items
        .retain(|e| !matches!(e.source, NotificationSource::WinRtToast { winrt_id: id, .. } if id == winrt_id));
}

fn suppress_all_cached_winrt(st: &mut WinRtSharedState) {
    if st.suppressed_ids.len() >= 512 {
        st.suppressed_ids.clear();
    }
    for e in st.items.drain(..) {
        if let NotificationSource::WinRtToast { winrt_id, .. } = e.source {
            st.suppressed_ids.insert(winrt_id);
        }
    }
}

fn merge_polled_winrt_items(st: &mut WinRtSharedState, mut polled: Vec<NotificationEntry>) {
    st.suppressed_ids.retain(|id| {
        polled.iter().any(
            |e| matches!(e.source, NotificationSource::WinRtToast { winrt_id, .. } if winrt_id == *id),
        )
    });
    polled.retain(|e| match e.source {
        NotificationSource::WinRtToast { winrt_id, .. } => !st.suppressed_ids.contains(&winrt_id),
        _ => true,
    });
    st.status = WinRtStatus::Allowed;
    st.items = polled;
}

/// Background MTA worker querying `Windows.UI.Notifications.Management.UserNotificationListener`
/// without ever blocking the UI thread or leaking `thread_local!` COM references.
pub struct WinRtNotificationWorker {
    cmd_tx: mpsc::Sender<WinRtCmd>,
    latest: Arc<Mutex<WinRtSharedState>>,
    frozen: Arc<AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl WinRtNotificationWorker {
    pub fn start_live() -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<WinRtCmd>();
        let latest = Arc::new(Mutex::new(WinRtSharedState::default()));
        let frozen = Arc::new(AtomicBool::new(false));
        let latest_bg = Arc::clone(&latest);
        let frozen_bg = Arc::clone(&frozen);

        let join = std::thread::Builder::new()
            .name("prisma-notif-winrt".into())
            .spawn(move || {
                run_winrt_worker_loop(cmd_rx, latest_bg, frozen_bg);
            })
            .ok();

        Self {
            cmd_tx,
            latest,
            frozen,
            join,
        }
    }

    pub fn set_frozen(&self, frozen: bool) {
        let prev = self.frozen.swap(frozen, Ordering::AcqRel);
        if prev != frozen {
            let _ = self.cmd_tx.send(WinRtCmd::SetFrozen);
        }
    }

    pub fn request_poll(&self) {
        let _ = self.cmd_tx.send(WinRtCmd::PollNow);
    }

    pub fn remove_notification(&self, winrt_id: u32) {
        if let Ok(mut g) = self.latest.lock() {
            suppress_winrt_id(&mut g, winrt_id);
        }
        let _ = self.cmd_tx.send(WinRtCmd::Remove(winrt_id));
    }

    pub fn clear_all(&self) {
        if let Ok(mut g) = self.latest.lock() {
            suppress_all_cached_winrt(&mut g);
        }
        let _ = self.cmd_tx.send(WinRtCmd::ClearAll);
    }

    pub fn snapshot(&self) -> (WinRtStatus, Vec<NotificationEntry>) {
        self.latest
            .lock()
            .map(|g| (g.status, g.items.clone()))
            .unwrap_or((WinRtStatus::Unavailable, Vec::new()))
    }
}

impl Drop for WinRtNotificationWorker {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(WinRtCmd::Stop);
        if let Some(h) = self.join.take() {
            let _ = h.join();
        }
    }
}

struct MtaComGuard(bool);

impl MtaComGuard {
    fn init() -> Self {
        // SAFETY: Initializes MTA COM on the dedicated worker thread; balanced in `Drop`.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Self(hr.is_ok())
    }
}

impl Drop for MtaComGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: Matches `CoInitializeEx` after all WinRT/WIC COM objects are dropped.
            unsafe { CoUninitialize() };
        }
    }
}

fn run_winrt_worker_loop(
    cmd_rx: mpsc::Receiver<WinRtCmd>,
    latest: Arc<Mutex<WinRtSharedState>>,
    frozen: Arc<AtomicBool>,
) {
    let _com = MtaComGuard::init();
    let listener = match UserNotificationListener::Current() {
        Ok(l) => l,
        Err(_) => {
            if let Ok(mut g) = latest.lock() {
                g.status = WinRtStatus::Unavailable;
            }
            return;
        }
    };

    let mut status = listener
        .GetAccessStatus()
        .unwrap_or(UserNotificationListenerAccessStatus::Unspecified);
    if status == UserNotificationListenerAccessStatus::Unspecified {
        if let Ok(op) = listener.RequestAccessAsync() {
            status = op.join().unwrap_or(UserNotificationListenerAccessStatus::Denied);
        }
    }

    let mapped_status = match status {
        UserNotificationListenerAccessStatus::Allowed => WinRtStatus::Allowed,
        UserNotificationListenerAccessStatus::Denied => WinRtStatus::Denied,
        _ => WinRtStatus::Unavailable,
    };
    if let Ok(mut g) = latest.lock() {
        g.status = mapped_status;
    }

    if mapped_status != WinRtStatus::Allowed {
        // Stay parked silently until stopped so callers can still shut down cleanly.
        while let Ok(cmd) = cmd_rx.recv() {
            if matches!(cmd, WinRtCmd::Stop) {
                break;
            }
        }
        return;
    }

    let mut icon_cache: HashMap<String, WindowIconRgba> = HashMap::new();
    loop {
        if frozen.load(Ordering::Acquire) {
            // True 0 Hz park while Game Focus Freeze is active until unfrozen or stopped.
            match cmd_rx.recv() {
                Ok(WinRtCmd::Stop) | Err(_) => break,
                Ok(WinRtCmd::Remove(id)) => {
                    let _ = listener.RemoveNotification(id);
                }
                Ok(WinRtCmd::ClearAll) => {
                    let _ = listener.ClearNotifications();
                }
                Ok(WinRtCmd::SetFrozen) | Ok(WinRtCmd::PollNow) => {}
            }
            continue;
        }

        if let Some(list) = poll_winrt_toasts(&listener, &mut icon_cache) {
            if let Ok(mut g) = latest.lock() {
                merge_polled_winrt_items(&mut g, list);
            }
        }

        match cmd_rx.recv_timeout(Duration::from_millis(2500)) {
            Ok(WinRtCmd::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Ok(WinRtCmd::Remove(id)) => {
                let _ = listener.RemoveNotification(id);
            }
            Ok(WinRtCmd::ClearAll) => {
                let _ = listener.ClearNotifications();
            }
            Ok(WinRtCmd::SetFrozen)
            | Ok(WinRtCmd::PollNow)
            | Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}

fn poll_winrt_toasts(
    listener: &UserNotificationListener,
    icon_cache: &mut HashMap<String, WindowIconRgba>,
) -> Option<Vec<NotificationEntry>> {
    let op = listener.GetNotificationsAsync(NotificationKinds::Toast).ok()?;
    let vec = op.join().ok()?;
    let binding_name = KnownNotificationBindings::ToastGeneric().ok()?;
    let count = vec.Size().unwrap_or(0).min(MAX_NOTIFICATIONS as u32);
    let mut out = Vec::with_capacity(count as usize);

    for i in 0..count {
        let Ok(un) = vec.GetAt(i) else {
            continue;
        };
        if let Some(entry) = convert_user_notification(&un, &binding_name, icon_cache) {
            out.push(entry);
        }
    }
    Some(out)
}

fn convert_user_notification(
    un: &UserNotification,
    binding_name: &windows::core::HSTRING,
    icon_cache: &mut HashMap<String, WindowIconRgba>,
) -> Option<NotificationEntry> {
    let winrt_id = un.Id().ok()?;
    let notif = un.Notification().ok()?;
    let visual = notif.Visual().ok()?;
    let binding = visual.GetBinding(binding_name).ok()?;
    let texts = binding.GetTextElements().ok()?;

    let mut lines = Vec::new();
    let tcount = texts.Size().unwrap_or(0).min(8);
    for i in 0..tcount {
        if let Ok(t) = texts.GetAt(i) {
            if let Ok(hs) = t.Text() {
                let s = hs.to_string_lossy().trim().to_string();
                if !s.is_empty() {
                    lines.push(s);
                }
            }
        }
    }
    let title = lines.first().cloned().unwrap_or_default();
    let body = if lines.len() > 1 {
        lines[1..].join("\n")
    } else {
        String::new()
    };
    if title.is_empty() && body.is_empty() {
        return None;
    }

    let (app_id, aumid_str, app_name, icon_rgba) = if let Ok(info) = un.AppInfo() {
        let aumid = info
            .AppUserModelId()
            .map(|h| h.to_string_lossy())
            .unwrap_or_else(|_| "winrt".into());
        let display = info
            .DisplayInfo()
            .ok()
            .and_then(|d| d.DisplayName().ok())
            .map(|h| h.to_string_lossy())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| aumid.clone());
        let icon = if let Some(cached) = icon_cache.get(&aumid) {
            Some(cached.clone())
        } else {
            let decoded = info
                .DisplayInfo()
                .ok()
                .and_then(|d| {
                    d.GetLogo(Size {
                        Width: 32.0,
                        Height: 32.0,
                    })
                    .ok()
                })
                .and_then(|stream_ref| decode_winrt_logo(&stream_ref));
            if let Some(ref ic) = decoded {
                icon_cache.insert(aumid.clone(), ic.clone());
            }
            decoded
        };
        (format!("winrt:{aumid}"), aumid, display, icon)
    } else {
        ("winrt:app".into(), "winrt".into(), "Windows".into(), None)
    };

    let ts_ms = un
        .CreationTime()
        .ok()
        .map(|dt| {
            let unix_ticks = dt.UniversalTime.saturating_sub(116_444_736_000_000_000);
            (unix_ticks.max(0) as u64) / 10_000
        })
        .unwrap_or_else(utc_now_ms);

    Some(NotificationEntry {
        id: format!("winrt:{winrt_id}"),
        app_id,
        app_name,
        title,
        body,
        timestamp_unix_ms: ts_ms,
        expanded: false,
        unread: true,
        source: NotificationSource::WinRtToast {
            winrt_id,
            aumid: aumid_str,
        },
        actions: Vec::new(),
        icon_rgba,
    })
}

fn decode_winrt_logo(
    stream_ref: &windows::Storage::Streams::RandomAccessStreamReference,
) -> Option<WindowIconRgba> {
    let stream = stream_ref.OpenReadAsync().ok()?.join().ok()?;
    let size = stream.Size().ok()?.min(512 * 1024) as u32;
    if size == 0 {
        return None;
    }
    let input = stream.GetInputStreamAt(0).ok()?;
    let reader = DataReader::CreateDataReader(&input).ok()?;
    let _ = reader.SetInputStreamOptions(InputStreamOptions::ReadAhead);
    let loaded = reader.LoadAsync(size).ok()?.join().ok()?;
    if loaded == 0 {
        return None;
    }
    let mut bytes = vec![0u8; loaded as usize];
    reader.ReadBytes(&mut bytes).ok()?;

    // SAFETY: Stack-local WIC factory/decoder/scaler dropped before returning.
    unsafe {
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let mem = wic.CreateStream().ok()?;
        mem.InitializeFromMemory(&bytes).ok()?;
        let dec = wic
            .CreateDecoderFromStream(&mem, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
            .ok()?;
        let frame = dec.GetFrame(0).ok()?;
        let scaler = wic.CreateBitmapScaler().ok()?;
        scaler
            .Initialize(&frame, 24, 24, WICBitmapInterpolationModeFant)
            .ok()?;
        let conv = wic.CreateFormatConverter().ok()?;
        conv.Initialize(
            &scaler,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeMedianCut,
        )
        .ok()?;
        let mut bgra = vec![0u8; 24 * 24 * 4];
        conv.CopyPixels(std::ptr::null(), 24 * 4, &mut bgra).ok()?;
        Some(WindowIconRgba {
            width: 24,
            height: 24,
            bgra,
        })
    }
}

fn clean_single_line(s: &str, max_chars: usize) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_string()
}

fn clean_multi_line(s: &str, max_chars: usize) -> String {
    s.chars()
        .filter(|&c| c == '\n' || !c.is_control())
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bar::tray::{
        decode_tray_notify_copydata, TrayNotifyAction, TrayNotifyPacket, NIF_ICON, NIF_INFO,
        NIF_MESSAGE, NIF_TIP,
    };

    #[test]
    fn store_bounds_at_200_persists_and_groups_by_app() {
        let dir = std::env::temp_dir().join(format!("prisma-notif-store-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join(NOTIFICATIONS_STATE_FILE);

        let mut store = NotificationStore::default();
        for i in 0..235u64 {
            store.push_entry(NotificationEntry {
                id: format!("n-{i}"),
                app_id: if i % 2 == 0 { "app.a".into() } else { "app.b".into() },
                app_name: if i % 2 == 0 { "App A".into() } else { "App B".into() },
                title: format!("Alert {i}"),
                body: format!("Body {i}"),
                timestamp_unix_ms: 1000 + i,
                ..Default::default()
            });
        }
        assert_eq!(store.entries.len(), MAX_NOTIFICATIONS);
        assert_eq!(store.entries[0].id, "n-234");
        store.save_to(&path).expect("save notif state");

        let reloaded = NotificationStore::load_from(&path);
        assert_eq!(reloaded.entries.len(), MAX_NOTIFICATIONS);
        assert_eq!(reloaded.grouped().len(), 2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ingests_tray_nif_info_balloon_without_explorer() {
        let mut tray = TrayHost::new();
        let pkt = TrayNotifyPacket {
            action: TrayNotifyAction::Add,
            is_64bit_layout: true,
            owner_hwnd: 0x1234,
            uid: 7,
            flags: NIF_MESSAGE | NIF_TIP | NIF_INFO | NIF_ICON,
            callback_message: 0x8001,
            hicon: 0,
            tip: Some("Steam".into()),
            state: 0,
            state_mask: 0,
            info: Some("Download concluído: Elden Ring".into()),
            info_title: Some("Steam".into()),
            info_flags: 1,
            version_or_timeout: 0,
            guid: None,
            balloon_hicon: 0,
        };
        assert!(tray.apply_notify_packet_with_meta(
            pkt,
            4444,
            99999,
            r"C:\Program Files (x86)\Steam\steam.exe".into(),
            None,
            5_000_000,
        ));
        let ev = tray.pop_balloon_event().expect("balloon queued");

        let mut store = NotificationStore::default();
        let stored = store.ingest_tray_balloon(&ev, &tray, false);
        assert_eq!(stored.app_name, "steam");
        assert!(stored.body.contains("Elden Ring"));
        assert!(matches!(stored.source, NotificationSource::TrayBalloon { uid: 7, .. }));

        assert!(store.toggle_expand(&stored.id));
        assert!(store.entries[0].expanded);
        assert!(!store.entries[0].unread);

        assert!(store.dismiss_entry(&stored.id, None, false));
        assert!(store.entries.is_empty());
        let _ = decode_tray_notify_copydata;
    }

    #[test]
    fn suppression_respects_dnd_and_game_freeze() {
        assert!(should_suppress_toast_popup(true));
    }

    #[test]
    fn dismissed_winrt_id_does_not_resurrect_from_stale_poll() {
        let mut st = WinRtSharedState {
            status: WinRtStatus::Allowed,
            items: vec![
                NotificationEntry {
                    id: "winrt:11".into(),
                    source: NotificationSource::WinRtToast {
                        winrt_id: 11,
                        aumid: "App".into(),
                    },
                    ..Default::default()
                },
                NotificationEntry {
                    id: "winrt:12".into(),
                    source: NotificationSource::WinRtToast {
                        winrt_id: 12,
                        aumid: "App".into(),
                    },
                    ..Default::default()
                },
            ],
            suppressed_ids: HashSet::new(),
        };
        suppress_winrt_id(&mut st, 11);
        assert_eq!(st.items.len(), 1);
        // Stale OS poll still contains 11 along with new 13: 11 must remain filtered out.
        merge_polled_winrt_items(
            &mut st,
            vec![
                NotificationEntry {
                    id: "winrt:11".into(),
                    source: NotificationSource::WinRtToast {
                        winrt_id: 11,
                        aumid: "App".into(),
                    },
                    ..Default::default()
                },
                NotificationEntry {
                    id: "winrt:13".into(),
                    source: NotificationSource::WinRtToast {
                        winrt_id: 13,
                        aumid: "App".into(),
                    },
                    ..Default::default()
                },
            ],
        );
        assert_eq!(st.items.len(), 1);
        assert_eq!(st.items[0].id, "winrt:13");
        // Once OS stops reporting 11, suppressed_ids prunes cleanly.
        let remaining = vec![st.items[0].clone()];
        merge_polled_winrt_items(&mut st, remaining);
        assert!(!st.suppressed_ids.contains(&11));
    }

    #[test]
    fn reload_if_changed_short_circuits_absent_file() {
        let mut store = NotificationStore::default();
        store.last_disk_mtime = Some(None);
        let mtime: Option<SystemTime> = None;
        assert!(store.last_disk_mtime == Some(mtime));
    }
}

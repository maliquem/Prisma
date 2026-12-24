//! Otimizar: decide o que pode ser fechado. Nada fecha sem confirmação.
//! Blacklist protege. Whitelist sempre fecha ao otimizar.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::os::windows::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use windows::core::{w, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, HWND, LPARAM, S_FALSE, S_OK, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, K32EmptyWorkingSet, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Threading::{
    GetPriorityClass, GetProcessTimes, OpenProcess, ProcessPowerThrottling, QueryFullProcessImageNameW,
    SetPriorityClass, SetProcessInformation, TerminateProcess, IDLE_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS,
    PROCESS_NAME_WIN32, PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
    PROCESS_POWER_THROTTLING_STATE, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_INFORMATION, PROCESS_SET_QUOTA,
    PROCESS_TERMINATE, REALTIME_PRIORITY_CLASS,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, IsWindow, PostMessageW, SW_SHOWNORMAL, WM_CLOSE};

use crate::config::{data_dir, Config};
use crate::sys::monitor::Group;
use crate::sys::procs;

/// Lista estritamente ordenada (ASCII minúsculo) para busca binária O(log N) sem alocação no heap.
const SYSTEM: &[&str] = &[
    "applicationframehost.exe",
    "audiodg.exe",
    "conhost.exe",
    "csrss.exe",
    "ctfmon.exe",
    "dashost.exe",
    "dllhost.exe",
    "dwm.exe",
    "explorer.exe",
    "fontdrvhost.exe",
    "lsaiso.exe",
    "lsass.exe",
    "memory compression",
    "msmpeng.exe",
    "nissrv.exe",
    "nvcontainer.exe",
    "nvdisplay.container.exe",
    "nvsphelper64.exe",
    "phoneexperiencehost.exe",
    "prisma.exe",
    "registry",
    "runtimebroker.exe",
    "searchhost.exe",
    "searchindexer.exe",
    "secure system",
    "securityhealthservice.exe",
    "securityhealthsystray.exe",
    "services.exe",
    "sgrmbroker.exe",
    "shellexperiencehost.exe",
    "sihost.exe",
    "smartscreen.exe",
    "smss.exe",
    "spoolsv.exe",
    "startmenuexperiencehost.exe",
    "svchost.exe",
    "system",
    "taskhostw.exe",
    "textinputhost.exe",
    "unsecapp.exe",
    "userinit.exe",
    "widgets.exe",
    "widgetservice.exe",
    "wininit.exe",
    "winlogon.exe",
    "wlanext.exe",
    "wmiprvse.exe",
    "wudfhost.exe",
];

/// Ferramentas de desenvolvimento/trabalho (ordenadas em ASCII minúsculo).
const WORK_TOOLS: &[&str] = &[
    "cargo.exe",
    "claude.exe",
    "cmd.exe",
    "code.exe",
    "devenv.exe",
    "git.exe",
    "idea64.exe",
    "node.exe",
    "powershell.exe",
    "pwsh.exe",
    "python.exe",
    "rustc.exe",
    "windowsterminal.exe",
    "wt.exe",
];

/// Gravadores de tela, codificadores e streaming protegidos contra auto-seleção (ordenados em ASCII minúsculo).
const MEDIA_PROTECTED: &[&str] = &[
    "audacity.exe",
    "ffmpeg.exe",
    "nvcontainer.exe",
    "obs32.exe",
    "obs64.exe",
    "prismanvenc.exe",
    "streamlabs obs.exe",
];

/// Auxiliares de tarefas em segundo plano do Prisma (ordenados em ASCII minúsculo).
const PRISMA_TASK_TOOLS: &[&str] = &["aria2c.exe", "ffmpeg.exe", "prismanvenc.exe", "yt-dlp.exe"];

/// Executáveis de anti-cheat (ordenados em ASCII minúsculo): nunca tocar com EcoQoS nem auto-fechar.
const ANTICHEAT_PROTECTED: &[&str] = &[
    "beclient.exe",
    "beclient_x64.exe",
    "bedaisy.exe",
    "beservice.exe",
    "eaanticheat.gameservice.exe",
    "eaanticheat.gameservicelauncher.exe",
    "easyanticheat.exe",
    "easyanticheat_eos.exe",
    "equ8_helper.exe",
    "eseaclient.exe",
    "faceitclient.exe",
    "faceitservice.exe",
    "gameguard.des",
    "gamemon.des",
    "gamemon64.des",
    "pnkbstra.exe",
    "pnkbstrb.exe",
    "sguard64.exe",
    "sguardsvc64.exe",
    "start_protected_game.exe",
    "vgc.exe",
    "vgtray.exe",
    "xigncode.exe",
];

#[inline]
fn sorted_contains_ascii_ci(sorted_lower: &[&str], s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() || bytes.len() > 128 {
        return false;
    }
    let mut buf = [0u8; 128];
    for (dst, &src) in buf.iter_mut().zip(bytes) {
        *dst = src.to_ascii_lowercase();
    }
    // SAFETY: `s` é UTF-8 válido e `to_ascii_lowercase` só altera bytes ASCII `0x41..=0x5A`,
    // preservando validade UTF-8 para todos os caracteres ASCII e multibyte.
    let low = unsafe { std::str::from_utf8_unchecked(&buf[..bytes.len()]) };
    sorted_lower.binary_search(&low).is_ok()
}

#[inline]
fn starts_with_ascii_ci(haystack: &str, prefix_lower: &str) -> bool {
    let h = haystack.as_bytes();
    let p = prefix_lower.as_bytes();
    h.len() >= p.len() && h[..p.len()].iter().zip(p).all(|(a, b)| a.to_ascii_lowercase() == *b)
}

#[inline]
fn fnv1a_ascii_ci(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= b.to_ascii_lowercase() as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

pub fn is_system(exe: &str) -> bool {
    sorted_contains_ascii_ci(SYSTEM, exe)
}

fn is_work_tool(exe: &str) -> bool {
    sorted_contains_ascii_ci(WORK_TOOLS, exe)
}

fn is_media_protected(exe: &str) -> bool {
    sorted_contains_ascii_ci(MEDIA_PROTECTED, exe)
}

fn is_prisma_task_tool(exe: &str) -> bool {
    sorted_contains_ascii_ci(PRISMA_TASK_TOOLS, exe)
}

fn is_anticheat_exe(exe: &str) -> bool {
    sorted_contains_ascii_ci(ANTICHEAT_PROTECTED, exe)
}

fn contains(list: &[String], exe: &str) -> bool {
    list.iter().any(|v| v.eq_ignore_ascii_case(exe))
}

pub struct Candidate {
    pub exe: String,
    pub pids: Vec<u32>,
    pub why: String,
    pub ram: u64,
    pub cpu: f32,
    pub vram: u64,
    pub on: bool,
    pub white: bool,
    pub audio_active: bool,
    pub media_protected: bool,
}

// ---------------------------------------------------------------------------------------------
// Caches de hot-path: janelas (TTL 200 ms), pasta do Windows (limitado a 2048 entradas) e áudio

struct WindowCache {
    at: Instant,
    by_pid: HashMap<u32, Vec<isize>>,
}

static WIN_CACHE: Mutex<Option<WindowCache>> = Mutex::new(None);
const WIN_CACHE_TTL: Duration = Duration::from_millis(200);

fn windows_for_pids(pids: &[u32]) -> Vec<isize> {
    if pids.is_empty() {
        return Vec::new();
    }
    {
        let g = WIN_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cache) = g.as_ref() {
            if cache.at.elapsed() < WIN_CACHE_TTL {
                let mut out = Vec::new();
                for &pid in pids {
                    if let Some(list) = cache.by_pid.get(&pid) {
                        out.extend_from_slice(list);
                    }
                }
                return out;
            }
        }
    }

    // Enumera janelas de primeiro nível uma única vez fora da trava para toda a rajada de fechamento.
    let mut by_pid: HashMap<u32, Vec<isize>> = HashMap::new();
    for h in procs::all_windows() {
        let pid = procs::window_pid(h);
        if pid != 0 {
            by_pid.entry(pid).or_default().push(h.0 as isize);
        }
    }
    let mut out = Vec::new();
    for &pid in pids {
        if let Some(list) = by_pid.get(&pid) {
            out.extend_from_slice(list);
        }
    }
    let mut g = WIN_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    *g = Some(WindowCache { at: Instant::now(), by_pid });
    out
}

fn visible_pids() -> HashSet<u32> {
    procs::top_windows().into_iter().map(procs::window_pid).collect()
}

struct WinDirEntry {
    exe_hash: u64,
    at: Instant,
    in_win: bool,
    unknown_path: bool,
}

const WIN_DIR_CACHE_CAP: usize = 2048;
const WIN_DIR_TTL: Duration = Duration::from_secs(60);
const WIN_DIR_UNKNOWN_TTL: Duration = Duration::from_secs(10);

static WIN_DIR_CACHE: Mutex<Option<HashMap<u32, WinDirEntry>>> = Mutex::new(None);

fn windows_dir_prefix_lower() -> &'static str {
    static DIR: LazyLock<String> = LazyLock::new(|| format!("{}\\", crate::sys::windows_dir().display()).to_ascii_lowercase());
    DIR.as_str()
}

fn in_windows_dir_for(pid: u32, exe: &str) -> bool {
    if pid <= 4 {
        return true;
    }
    let exe_hash = fnv1a_ascii_ci(exe);
    {
        let g = WIN_DIR_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(map) = g.as_ref() {
            if let Some(e) = map.get(&pid) {
                let ttl = if e.unknown_path { WIN_DIR_UNKNOWN_TTL } else { WIN_DIR_TTL };
                if e.exe_hash == exe_hash && e.at.elapsed() < ttl {
                    return e.in_win;
                }
            }
        }
    }

    let path = procs::image_path(pid);
    let (in_win, unknown_path) = match path.as_deref() {
        Some(p) => (starts_with_ascii_ci(p, windows_dir_prefix_lower()), false),
        None => (true, true),
    };

    let mut g = WIN_DIR_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let map = g.get_or_insert_with(HashMap::new);
    if map.len() >= WIN_DIR_CACHE_CAP {
        map.clear();
    }
    map.insert(
        pid,
        WinDirEntry {
            exe_hash,
            at: Instant::now(),
            in_win,
            unknown_path,
        },
    );
    in_win
}

static HAS_ACTIVE_AUDIO: AtomicBool = AtomicBool::new(false);
static ACTIVE_AUDIO_PIDS: Mutex<Vec<u32>> = Mutex::new(Vec::new());
static LAST_AUDIO_SYNC: Mutex<Option<Instant>> = Mutex::new(None);
static PRISMA_TASKS_ACTIVE: AtomicBool = AtomicBool::new(false);
const AUDIO_STALE_TTL: Duration = Duration::from_secs(2);

/// Sincroniza a lista de PIDs com áudio ativo (tocando ou gravando) a partir das sessões de áudio.
/// Devolve `true` se o conjunto de PIDs mudou desde a última sincronização.
pub fn sync_active_audio_pids(pids: &[u32]) -> bool {
    {
        let mut ts = LAST_AUDIO_SYNC.lock().unwrap_or_else(|e| e.into_inner());
        *ts = Some(Instant::now());
    }
    if pids.is_empty() {
        if !HAS_ACTIVE_AUDIO.load(Ordering::Acquire) {
            return false;
        }
        let mut g = ACTIVE_AUDIO_PIDS.lock().unwrap_or_else(|e| e.into_inner());
        let changed = !g.is_empty();
        g.clear();
        HAS_ACTIVE_AUDIO.store(false, Ordering::Release);
        return changed;
    }

    let mut next: Vec<u32> = pids.iter().copied().filter(|&p| p > 4).collect();
    next.sort_unstable();
    next.dedup();
    let mut g = ACTIVE_AUDIO_PIDS.lock().unwrap_or_else(|e| e.into_inner());
    if *g == next {
        HAS_ACTIVE_AUDIO.store(!next.is_empty(), Ordering::Release);
        return false;
    }
    let has = !next.is_empty();
    *g = next;
    HAS_ACTIVE_AUDIO.store(has, Ordering::Release);
    true
}

/// Atualiza PIDs com áudio ativo quando a sincronização da UI não rodou nos últimos 2 s
/// (ex.: atalho global `Otimizar sem perguntar` ou detecção de jogo em segundo plano).
fn refresh_audio_pids_if_stale() {
    let stale = {
        let ts = LAST_AUDIO_SYNC.lock().unwrap_or_else(|e| e.into_inner());
        ts.is_none_or(|t| t.elapsed() >= AUDIO_STALE_TTL)
    };
    if !stale {
        return;
    }
    let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let need_uninit = hr == S_OK || hr == S_FALSE;
    let pids: Vec<u32> = crate::sys::audio::sessions()
        .into_iter()
        .filter(|s| s.active && s.pid > 4)
        .map(|s| s.pid)
        .collect();
    if need_uninit {
        unsafe { CoUninitialize() };
    }
    let _ = sync_active_audio_pids(&pids);
}

/// Sincroniza se o Prisma possui gravação ou downloads ativos para proteger seus auxiliares (`ffmpeg`, `yt-dlp`, etc.).
/// Devolve `true` se o estado mudou.
pub fn sync_prisma_tasks_active(recording: bool, downloads_active: bool) -> bool {
    let next = recording || downloads_active;
    PRISMA_TASKS_ACTIVE.swap(next, Ordering::AcqRel) != next
}

fn snapshot_active_audio_pids() -> HashSet<u32> {
    if !HAS_ACTIVE_AUDIO.load(Ordering::Acquire) {
        return HashSet::new();
    }
    let g = ACTIVE_AUDIO_PIDS.lock().unwrap_or_else(|e| e.into_inner());
    g.iter().copied().collect()
}

fn is_audio_active_pid(pid: u32) -> bool {
    if !HAS_ACTIVE_AUDIO.load(Ordering::Acquire) {
        return false;
    }
    let g = ACTIVE_AUDIO_PIDS.lock().unwrap_or_else(|e| e.into_inner());
    g.binary_search(&pid).is_ok()
}

fn build_candidates<F>(
    cfg: &Config,
    usage: &Usage,
    groups: &[Group],
    fg_pid: u32,
    game_pid: u32,
    vis: &HashSet<u32>,
    audio_pids: &HashSet<u32>,
    prisma_tasks_active: bool,
    mut pid_in_windows: F,
) -> Vec<Candidate>
where
    F: FnMut(u32, &str) -> bool,
{
    let mut out = Vec::new();
    for g in groups {
        if g.pids.is_empty() || is_system(&g.exe) || is_anticheat_exe(&g.exe) || contains(&cfg.black, &g.exe) {
            continue;
        }
        if g.pids.iter().any(|&p| p == fg_pid || (game_pid != 0 && p == game_pid)) {
            continue;
        }
        if is_work_tool(&g.exe) {
            continue;
        }
        // Segurança multi-PID: se QUALQUER PID do grupo estiver em C:\Windows, trata como protegido do sistema.
        if g.pids.iter().any(|&p| pid_in_windows(p, &g.exe)) {
            continue;
        }
        let white = contains(&cfg.white, &g.exe);
        let heavy = g.ram > 150 << 20 || g.cpu > 1.0 || g.vram > 100 << 20;
        if !white && !heavy {
            continue;
        }
        let audio_active = !audio_pids.is_empty() && g.pids.iter().any(|p| audio_pids.contains(p));
        let media_protected = is_media_protected(&g.exe) || (prisma_tasks_active && is_prisma_task_tool(&g.exe));
        let has_window = g.pids.iter().any(|p| vis.contains(p));
        let why = if audio_active {
            "Áudio ativo no momento".to_string()
        } else if media_protected {
            "Gravação ou mídia protegida".to_string()
        } else if white {
            "Sempre fechar (whitelist)".to_string()
        } else if has_window {
            "Aberto em segundo plano".to_string()
        } else {
            "Sem janela aberta".to_string()
        };
        let on = if audio_active || media_protected {
            false
        } else {
            white || (!has_window && !usage.used_today(&g.exe))
        };
        out.push(Candidate {
            exe: g.exe.clone(),
            pids: g.pids.clone(),
            why,
            ram: g.ram,
            cpu: g.cpu,
            vram: g.vram,
            on,
            white,
            audio_active,
            media_protected,
        });
    }
    out.sort_by(|a, b| b.white.cmp(&a.white).then(b.ram.cmp(&a.ram)));
    out
}

pub fn candidates(cfg: &Config, usage: &Usage, groups: &[Group], fg_pid: u32, game_pid: u32) -> Vec<Candidate> {
    refresh_audio_pids_if_stale();
    let vis = visible_pids();
    let audio_pids = snapshot_active_audio_pids();
    let prisma_tasks = PRISMA_TASKS_ACTIVE.load(Ordering::Acquire);
    build_candidates(cfg, usage, groups, fg_pid, game_pid, &vis, &audio_pids, prisma_tasks, in_windows_dir_for)
}

// ---------------------------------------------------------------------------------------------
// Restauração de sessão em 1 clique ("Reabrir últimos fechados") + contador de RAM liberada

const MAX_RESTORE_BATCH: usize = 32;
const BATCH_JOIN_SECS: u64 = 5;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClosedApp {
    pub exe: String,
    pub path: String,
    pub ram: u64,
    pub closed_at: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReclaimedStats {
    pub session_bytes: u64,
    pub session_apps: u64,
    pub lifetime_bytes: u64,
    pub lifetime_apps: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastClosedBatch {
    pub saved_at: u64,
    pub apps: Vec<ClosedApp>,
    #[serde(default)]
    pub lifetime_bytes: u64,
    #[serde(default)]
    pub lifetime_apps: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LastClosedSummary {
    pub total: usize,
    pub restorable: usize,
    pub ram: u64,
}

struct SessionStore {
    batch: LastClosedBatch,
    last_record_mono: Option<Instant>,
    session_bytes: u64,
    session_apps: u64,
}

static SESSION_STORE: LazyLock<Mutex<SessionStore>> = LazyLock::new(|| {
    let batch = load_session_batch();
    Mutex::new(SessionStore {
        batch,
        last_record_mono: None,
        session_bytes: 0,
        session_apps: 0,
    })
});

fn session_path() -> PathBuf {
    data_dir().join("optimize_last_session.json")
}

fn load_session_batch_from_str(raw: &str) -> LastClosedBatch {
    let clean = raw.strip_prefix('\u{feff}').unwrap_or(raw).trim();
    if clean.is_empty() {
        return LastClosedBatch::default();
    }
    let mut b: LastClosedBatch = serde_json::from_str(clean).unwrap_or_default();
    if b.apps.len() > MAX_RESTORE_BATCH {
        b.apps.truncate(MAX_RESTORE_BATCH);
    }
    b
}

fn load_session_batch() -> LastClosedBatch {
    std::fs::read_to_string(session_path())
        .map(|s| load_session_batch_from_str(&s))
        .unwrap_or_default()
}

fn persist_session_batch(batch: &LastClosedBatch) {
    let Ok(json) = serde_json::to_string_pretty(batch) else { return };
    let _ = std::fs::create_dir_all(data_dir());
    let _ = crate::config::write_safe(&session_path(), json.as_bytes());
}

fn self_exe_lower() -> &'static str {
    static SELF_EXE: LazyLock<String> = LazyLock::new(|| {
        std::env::current_exe()
            .ok()
            .map(|p| p.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default()
    });
    SELF_EXE.as_str()
}

fn data_dir_prefix_lower() -> &'static str {
    static DATA_PREFIX: LazyLock<String> = LazyLock::new(|| {
        let mut s = data_dir().to_string_lossy().to_ascii_lowercase();
        if !s.ends_with('\\') {
            s.push('\\');
        }
        s
    });
    DATA_PREFIX.as_str()
}

fn is_windows_abs_drive_path(path: &str) -> bool {
    let s = path.strip_prefix(r"\\?\").unwrap_or(path);
    let b = s.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\'
}

fn is_safe_restore_path_parts(path: &str, win_dir_lower: &str, data_dir_lower: &str, self_exe_low: &str) -> bool {
    if path.is_empty() || path.bytes().any(|b| b == 0 || b == b'\r' || b == b'\n' || b == b'/') {
        return false;
    }
    if !is_windows_abs_drive_path(path) {
        return false;
    }
    let normalized = path.strip_prefix(r"\\?\").unwrap_or(path);
    if Path::new(normalized).components().any(|c| matches!(c, Component::ParentDir)) {
        return false;
    }
    let nb = normalized.as_bytes();
    if nb.len() < 5 || !nb[nb.len() - 4..].eq_ignore_ascii_case(b".exe") {
        return false;
    }
    if !win_dir_lower.is_empty() && starts_with_ascii_ci(normalized, win_dir_lower) {
        return false;
    }
    if !data_dir_lower.is_empty() && starts_with_ascii_ci(normalized, data_dir_lower) {
        return false;
    }
    if !self_exe_low.is_empty() && normalized.eq_ignore_ascii_case(self_exe_low) {
        return false;
    }
    let exe = procs::exe_name(normalized);
    if exe.is_empty() || is_system(&exe) || is_anticheat_exe(&exe) {
        return false;
    }
    true
}

/// Valida caminho local `.exe`, rejeita reparse points/symlinks e canonicaliza para eliminar travessias.
fn validated_restore_path(path: &str) -> Option<String> {
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    let win = windows_dir_prefix_lower();
    let data = data_dir_prefix_lower();
    let me = self_exe_lower();
    if !is_safe_restore_path_parts(path, win, data, me) {
        return None;
    }
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
        return None;
    }
    let canon = std::fs::canonicalize(path).ok()?;
    let canon_str = canon.to_string_lossy();
    let clean = canon_str.strip_prefix(r"\\?\").unwrap_or(&canon_str);
    if !is_safe_restore_path_parts(clean, win, data, me) {
        return None;
    }
    Some(clean.to_string())
}

fn record_into_batch(store: &mut SessionStore, app: ClosedApp, join_existing: bool) {
    if !join_existing {
        store.batch.apps.clear();
    }
    if let Some(existing) = store.batch.apps.iter_mut().find(|a| a.exe.eq_ignore_ascii_case(&app.exe)) {
        existing.path = app.path;
        existing.closed_at = app.closed_at;
        if existing.ram == 0 && app.ram > 0 {
            existing.ram = app.ram;
            store.session_bytes = store.session_bytes.saturating_add(app.ram);
            store.batch.lifetime_bytes = store.batch.lifetime_bytes.saturating_add(app.ram);
        }
        store.batch.saved_at = app.closed_at;
        return;
    }
    if store.batch.apps.len() >= MAX_RESTORE_BATCH {
        store.batch.apps.remove(0);
    }
    store.session_bytes = store.session_bytes.saturating_add(app.ram);
    store.session_apps = store.session_apps.saturating_add(1);
    store.batch.lifetime_bytes = store.batch.lifetime_bytes.saturating_add(app.ram);
    store.batch.lifetime_apps = store.batch.lifetime_apps.saturating_add(1);
    store.batch.saved_at = app.closed_at;
    store.batch.apps.push(app);
}

pub(crate) fn record_confirmed_closed_batch(items: Vec<(String, String, u64)>, force_join: bool) {
    if items.is_empty() {
        return;
    }
    let ts = now();
    let snapshot = {
        let mut g = SESSION_STORE.lock().unwrap_or_else(|e| e.into_inner());
        let base_join = force_join
            || g.last_record_mono.is_some_and(|t| t.elapsed() <= Duration::from_secs(BATCH_JOIN_SECS));
        for (idx, (exe, path, ram)) in items.into_iter().enumerate() {
            let app = ClosedApp {
                exe,
                path,
                ram,
                closed_at: ts,
            };
            record_into_batch(&mut g, app, base_join || idx > 0);
        }
        g.last_record_mono = Some(Instant::now());
        g.batch.clone()
    };
    persist_session_batch(&snapshot);
}

unsafe fn process_working_set_handle(h: HANDLE) -> u64 {
    let mut pmc = PROCESS_MEMORY_COUNTERS {
        cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    if GetProcessMemoryInfo(h, &mut pmc, pmc.cb).is_ok() {
        pmc.WorkingSetSize as u64
    } else {
        0
    }
}

pub(crate) fn snapshot_close_path(pids: &[u32]) -> Option<String> {
    for &pid in pids {
        if let Some(p) = procs::image_path(pid) {
            if let Some(safe) = validated_restore_path(&p) {
                return Some(safe);
            }
        }
    }
    None
}

/// Filtra entradas restauráveis ignorando executáveis já abertos e duplicados no lote
/// (usa sempre o basename do caminho real quando presente, nunca confiando só no `exe` do JSON).
fn filter_restorable_apps<'a>(apps: &'a [ClosedApp], running_lower: &HashSet<String>) -> Vec<&'a ClosedApp> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for a in apps {
        let eff = procs::exe_name(&a.path);
        let low = if eff.is_empty() {
            a.exe.to_ascii_lowercase()
        } else {
            eff.to_ascii_lowercase()
        };
        if low.is_empty() || running_lower.contains(&low) || !seen.insert(low) {
            continue;
        }
        out.push(a);
    }
    out
}

pub fn reclaimed_stats() -> ReclaimedStats {
    let g = SESSION_STORE.lock().unwrap_or_else(|e| e.into_inner());
    ReclaimedStats {
        session_bytes: g.session_bytes,
        session_apps: g.session_apps,
        lifetime_bytes: g.batch.lifetime_bytes,
        lifetime_apps: g.batch.lifetime_apps,
    }
}

pub fn last_closed_summary(groups: &[Group]) -> LastClosedSummary {
    let g = SESSION_STORE.lock().unwrap_or_else(|e| e.into_inner());
    let total = g.batch.apps.len();
    if total == 0 {
        return LastClosedSummary::default();
    }
    let mut restorable = 0usize;
    let mut ram = 0u64;
    for app in &g.batch.apps {
        let eff = procs::exe_name(&app.path);
        let key = if eff.is_empty() { app.exe.as_str() } else { eff.as_str() };
        let running = groups.iter().any(|gr| gr.exe.eq_ignore_ascii_case(key));
        if !running {
            restorable += 1;
            ram = ram.saturating_add(app.ram);
        }
    }
    LastClosedSummary { total, restorable, ram }
}

fn launch_validated_desktop_app(safe_path: &str) -> bool {
    // Com o Prisma elevado, nunca propagar privilégios de administrador para apps restaurados de JSON gravável pelo usuário.
    if crate::startup::is_elevated() {
        return crate::sys::quick::open_as_user(safe_path);
    }
    let p = Path::new(safe_path);
    let mut cmd = std::process::Command::new(p);
    if let Some(dir) = p.parent().filter(|d| d.is_dir()) {
        cmd.current_dir(dir);
    }
    match cmd.spawn() {
        Ok(_) => true,
        Err(e) if e.raw_os_error() == Some(740) => {
            // Programa exige elevação (ERROR_ELEVATION_REQUIRED): abre pelo shell sem argumentos nem avaliação de string.
            let file = HSTRING::from(safe_path);
            let dir = p.parent().filter(|d| d.is_dir()).map(|d| HSTRING::from(d.as_os_str()));
            let dir_w = dir.as_ref().map_or(PCWSTR::null(), |d| PCWSTR(d.as_ptr()));
            let r = unsafe { ShellExecuteW(None, w!("open"), &file, None, dir_w, SW_SHOWNORMAL) };
            r.0 as isize > 32
        }
        Err(_) => false,
    }
}

/// Reabre os programas do último lote fechado que ainda não estão rodando. Devolve quantos foram reabertos.
pub fn restore_last_closed() -> usize {
    let apps = {
        let g = SESSION_STORE.lock().unwrap_or_else(|e| e.into_inner());
        g.batch.apps.clone()
    };
    if apps.is_empty() {
        return 0;
    }
    let safe_apps: Vec<ClosedApp> = apps
        .into_iter()
        .filter_map(|mut app| {
            let safe = validated_restore_path(&app.path)?;
            app.exe = procs::exe_name(&safe);
            app.path = safe;
            Some(app)
        })
        .collect();
    if safe_apps.is_empty() {
        return 0;
    }
    let mut running = procs::running_exes();
    let targets: Vec<ClosedApp> = filter_restorable_apps(&safe_apps, &running).into_iter().cloned().collect();
    let mut reopened = 0usize;
    for app in targets {
        if launch_validated_desktop_app(&app.path) {
            running.insert(app.exe.to_ascii_lowercase());
            reopened += 1;
        }
    }
    reopened
}

/// Limpa a lista de últimos programas fechados mantendo o acumulado histórico de RAM economizada.
pub fn clear_last_closed() {
    let snapshot = {
        let mut g = SESSION_STORE.lock().unwrap_or_else(|e| e.into_inner());
        if g.batch.apps.is_empty() {
            return;
        }
        g.batch.apps.clear();
        g.last_record_mono = None;
        g.batch.clone()
    };
    persist_session_batch(&snapshot);
}

/// Pede para fechar, inclusive janelas escondidas de programas na bandeja.
/// Devolve false quando não há janela: aí só fecha à força.
/// O crédito de RAM e o histórico de restauração são gravados quando a saída é confirmada.
pub fn close(c: &Candidate) -> bool {
    let hwnds = windows_for_pids(&c.pids);
    let mut any = false;
    for raw in hwnds {
        let h = HWND(raw as *mut c_void);
        unsafe {
            if IsWindow(Some(h)).as_bool() {
                let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
                any = true;
            }
        }
    }
    any
}

fn is_force_pid_allowed(pid: u32, self_pid: u32, exe: &str, in_windows: bool, path_has_anticheat: bool) -> bool {
    if pid <= 4 || pid == self_pid || exe.is_empty() {
        return false;
    }
    if in_windows || path_has_anticheat || is_system(exe) || is_anticheat_exe(exe) {
        return false;
    }
    true
}

pub fn force(pids: &[u32]) {
    let self_pid = std::process::id();
    let mut terminated_apps: HashMap<String, (String, String, u64)> = HashMap::new();
    for &p in pids {
        if p <= 4 || p == self_pid {
            continue;
        }
        let killed_info = unsafe {
            let Ok(h) = OpenProcess(PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION, false, p) else {
                continue;
            };
            let Some(path) = handle_image_path(h) else {
                let _ = CloseHandle(h);
                continue;
            };
            let exe = procs::exe_name(&path);
            let in_win = starts_with_ascii_ci(&path, windows_dir_prefix_lower());
            let ac_path = cached_path_has_anticheat(&path);
            if !is_force_pid_allowed(p, self_pid, &exe, in_win, ac_path) {
                let _ = CloseHandle(h);
                continue;
            }
            let ws = process_working_set_handle(h);
            let ok = TerminateProcess(h, 1).is_ok();
            let _ = CloseHandle(h);
            if ok {
                validated_restore_path(&path).map(|safe| (procs::exe_name(&safe), safe, ws))
            } else {
                None
            }
        };
        if let Some((exe, path, ws)) = killed_info {
            let key = exe.to_ascii_lowercase();
            terminated_apps
                .entry(key)
                .and_modify(|e| e.2 = e.2.saturating_add(ws))
                .or_insert((exe, path, ws));
        }
    }

    if !terminated_apps.is_empty() {
        record_confirmed_closed_batch(terminated_apps.into_values().collect(), true);
    }
}

// ---------------------------------------------------------------------------------------------
// Windows 11 EcoQoS (Modo Eficiência) + Trim seguro de Working Set sem fechar o programa

#[derive(Clone, Debug, PartialEq, Eq)]
struct EcoEntry {
    exe: String,
    creation_time: Option<u64>,
    orig_prio: Option<u32>,
}

static ECO_TRACKED: Mutex<Option<HashMap<u32, EcoEntry>>> = Mutex::new(None);
static ECO_LAST_PRUNE: Mutex<Option<Instant>> = Mutex::new(None);
static ECO_PATH_AC_CACHE: Mutex<Option<HashMap<String, bool>>> = Mutex::new(None);
const ECO_PATH_AC_CAP: usize = 256;

/// True quando o executável pode receber Modo Eficiência (exclui sistema, anti-cheat, mídia e críticos).
pub fn is_eco_eligible_exe(exe: &str) -> bool {
    !is_system(exe)
        && !is_anticheat_exe(exe)
        && !is_media_protected(exe)
        && !procs::is_probalance_protected_exe(exe)
}

fn cached_path_has_anticheat(path: &str) -> bool {
    {
        let g = ECO_PATH_AC_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(map) = g.as_ref() {
            if let Some(&v) = map.get(path) {
                return v;
            }
        }
    }
    let has = crate::meter::anti_cheat_name(path).is_some();
    let mut g = ECO_PATH_AC_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let map = g.get_or_insert_with(HashMap::new);
    if map.len() >= ECO_PATH_AC_CAP {
        map.clear();
    }
    map.insert(path.to_string(), has);
    has
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EcoOutcome {
    pub applied: usize,
    pub trimmed: usize,
    pub skipped: usize,
    pub blocked_by_anticheat: bool,
}

pub fn foreground_pid() -> u32 {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            0
        } else {
            procs::window_pid(hwnd)
        }
    }
}

unsafe fn handle_image_path(h: HANDLE) -> Option<String> {
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).ok()?;
    Some(String::from_utf16_lossy(&buf[..len as usize]))
}

fn handle_creation_time(h: HANDLE) -> Option<u64> {
    unsafe {
        let mut creation = FILETIME::default();
        let mut exit = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        if GetProcessTimes(h, &mut creation, &mut exit, &mut kernel, &mut user).is_ok() {
            Some(((creation.dwHighDateTime as u64) << 32) | (creation.dwLowDateTime as u64))
        } else {
            None
        }
    }
}

fn ecoqos_state_struct(enable: bool) -> PROCESS_POWER_THROTTLING_STATE {
    PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: if enable { PROCESS_POWER_THROTTLING_EXECUTION_SPEED } else { 0 },
    }
}

fn ecoqos_eligibility_check(
    exe: &str,
    pid: u32,
    self_pid: u32,
    fg_pid: u32,
    game_pid: u32,
    in_windows: bool,
    audio_active: bool,
    path_has_anticheat: bool,
    anticheat_active: bool,
) -> bool {
    if anticheat_active || path_has_anticheat {
        return false;
    }
    if pid <= 4 || pid == self_pid || (fg_pid != 0 && pid == fg_pid) || (game_pid != 0 && pid == game_pid) {
        return false;
    }
    if in_windows || audio_active {
        return false;
    }
    if !is_eco_eligible_exe(exe) {
        return false;
    }
    true
}

fn anticheat_guard_active() -> bool {
    crate::sys::macros::running_anticheat().is_some()
}

fn apply_ecoqos_pid(exe: &str, pid: u32, fg_pid: u32, game_pid: u32, trim_working_set: bool) -> (bool, bool) {
    let self_pid = std::process::id();
    let audio_active = is_audio_active_pid(pid);
    if !ecoqos_eligibility_check(exe, pid, self_pid, fg_pid, game_pid, false, audio_active, false, false) {
        return (false, false);
    }

    unsafe {
        let (h, has_quota) = match OpenProcess(
            PROCESS_SET_INFORMATION | PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION,
            false,
            pid,
        ) {
            Ok(h) => (h, true),
            Err(_) => match OpenProcess(PROCESS_SET_INFORMATION | PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                Ok(h) => (h, false),
                Err(_) => return (false, false),
            },
        };

        // Revalida identidade real no próprio handle aberto (elimina TOCTOU de reutilização de PID).
        let Some(real_path) = handle_image_path(h) else {
            let _ = CloseHandle(h);
            return (false, false);
        };
        let real_exe = procs::exe_name(&real_path);
        let in_win = starts_with_ascii_ci(&real_path, windows_dir_prefix_lower());
        let ac_path = cached_path_has_anticheat(&real_path);
        if !real_exe.eq_ignore_ascii_case(exe)
            || !ecoqos_eligibility_check(&real_exe, pid, self_pid, fg_pid, game_pid, in_win, audio_active, ac_path, false)
        {
            let _ = CloseHandle(h);
            return (false, false);
        }

        let cur_prio = GetPriorityClass(h);
        if cur_prio == REALTIME_PRIORITY_CLASS.0 {
            let _ = CloseHandle(h);
            return (false, false);
        }

        let ct = handle_creation_time(h);
        let state = ecoqos_state_struct(true);
        let ok = SetProcessInformation(
            h,
            ProcessPowerThrottling,
            &state as *const _ as *const c_void,
            std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
        .is_ok();

        let mut trimmed = false;
        let orig_prio = if cur_prio != 0 { Some(cur_prio) } else { None };
        if ok {
            if cur_prio != IDLE_PRIORITY_CLASS.0 {
                let _ = SetPriorityClass(h, IDLE_PRIORITY_CLASS);
            }
            if trim_working_set && has_quota {
                trimmed = K32EmptyWorkingSet(h).as_bool();
            }
        }
        let _ = CloseHandle(h);

        if ok {
            let over_cap_keys: Vec<u32> = {
                let g = ECO_TRACKED.lock().unwrap_or_else(|e| e.into_inner());
                g.as_ref()
                    .filter(|m| m.len() > 512)
                    .map(|m| m.keys().copied().collect())
                    .unwrap_or_default()
            };
            let dead: Vec<u32> = over_cap_keys.into_iter().filter(|&k| !procs::is_alive(k)).collect();
            let mut g = ECO_TRACKED.lock().unwrap_or_else(|e| e.into_inner());
            let map = g.get_or_insert_with(HashMap::new);
            for k in dead {
                map.remove(&k);
            }
            map.entry(pid)
                .and_modify(|e| {
                    if e.creation_time != ct {
                        e.exe = real_exe.clone();
                        e.creation_time = ct;
                        e.orig_prio = orig_prio;
                    }
                })
                .or_insert_with(|| EcoEntry {
                    exe: real_exe,
                    creation_time: ct,
                    orig_prio,
                });
        }
        (ok, trimmed)
    }
}

/// Ativa Modo Eficiência (Windows 11 EcoQoS) e, opcionalmente, enxuga páginas ociosas de RAM de um grupo.
pub fn apply_ecoqos_group(
    exe: &str,
    pids: &[u32],
    fg_pid: u32,
    game_pid: u32,
    trim_working_set: bool,
) -> EcoOutcome {
    if anticheat_guard_active() {
        return EcoOutcome {
            skipped: pids.len(),
            blocked_by_anticheat: true,
            ..Default::default()
        };
    }
    if (PRISMA_TASKS_ACTIVE.load(Ordering::Acquire) && is_prisma_task_tool(exe))
        || pids.iter().any(|&p| {
            (fg_pid != 0 && p == fg_pid)
                || (game_pid != 0 && p == game_pid)
                || is_audio_active_pid(p)
        })
    {
        return EcoOutcome {
            skipped: pids.len(),
            ..Default::default()
        };
    }
    let mut out = EcoOutcome::default();
    for &pid in pids {
        let (ok, trimmed) = apply_ecoqos_pid(exe, pid, fg_pid, game_pid, trim_working_set);
        if ok {
            out.applied += 1;
            if trimmed {
                out.trimmed += 1;
            }
        } else {
            out.skipped += 1;
        }
    }
    out
}

/// Aplica Modo Eficiência (EcoQoS) + trim de Working Set em lote nos candidatos selecionados
/// (ou nos elegíveis desmarcados caso nenhum esteja marcado).
pub fn apply_ecoqos_batch(cands: &[Candidate], fg_pid: u32, game_pid: u32, trim_working_set: bool) -> EcoOutcome {
    if anticheat_guard_active() {
        return EcoOutcome {
            skipped: cands.len(),
            blocked_by_anticheat: true,
            ..Default::default()
        };
    }
    let any_selected = cands
        .iter()
        .any(|c| c.on && !c.audio_active && !c.media_protected && is_eco_eligible_exe(&c.exe));
    let mut out = EcoOutcome::default();
    for c in cands {
        if c.audio_active || c.media_protected || !is_eco_eligible_exe(&c.exe) {
            out.skipped += 1;
            continue;
        }
        if any_selected && !c.on {
            continue;
        }
        let r = apply_ecoqos_group(&c.exe, &c.pids, fg_pid, game_pid, trim_working_set);
        if r.blocked_by_anticheat {
            out.blocked_by_anticheat = true;
            out.skipped += r.skipped;
            break;
        }
        out.applied += r.applied;
        out.trimmed += r.trimmed;
        out.skipped += r.skipped;
    }
    out
}

fn restore_ecoqos_entry(pid: u32, entry: &EcoEntry) -> bool {
    if pid <= 4 || pid == std::process::id() || is_system(&entry.exe) || is_anticheat_exe(&entry.exe) {
        return false;
    }
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_SET_INFORMATION | PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let ct = handle_creation_time(h);
        // Verifica identidade real do PID (creation_time obrigatório quando gravado; fallback exige mesmo exe).
        let same_proc = match (entry.creation_time, ct) {
            (Some(saved), Some(cur)) => saved == cur,
            (Some(_), None) => false,
            (None, _) => procs::image_path(pid).is_some_and(|p| procs::exe_name(&p).eq_ignore_ascii_case(&entry.exe)),
        };
        if !same_proc {
            let _ = CloseHandle(h);
            return false;
        }
        let state = ecoqos_state_struct(false);
        let ok = SetProcessInformation(
            h,
            ProcessPowerThrottling,
            &state as *const _ as *const c_void,
            std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
        .is_ok();
        if ok {
            let cur_prio = GetPriorityClass(h);
            if let Some(orig) = entry.orig_prio.and_then(procs::PrioClass::from_win32) {
                let _ = SetPriorityClass(h, orig.to_win32());
            } else if cur_prio == IDLE_PRIORITY_CLASS.0 {
                let _ = SetPriorityClass(h, NORMAL_PRIORITY_CLASS);
            }
        }
        let _ = CloseHandle(h);
        ok
    }
}

/// Restaura desempenho normal (EcoQoS desligado) para os PIDs informados.
pub fn restore_ecoqos_pids(pids: &[u32]) -> usize {
    let entries: Vec<(u32, EcoEntry)> = {
        let mut g = ECO_TRACKED.lock().unwrap_or_else(|e| e.into_inner());
        let Some(map) = g.as_mut() else { return 0 };
        pids.iter().filter_map(|&p| map.remove(&p).map(|e| (p, e))).collect()
    };
    entries.into_iter().filter(|(pid, e)| restore_ecoqos_entry(*pid, e)).count()
}

/// Restaura desempenho normal (`StateMask = 0`) de todos os processos colocados em Modo Eficiência.
pub fn restore_all_ecoqos() -> usize {
    let entries: Vec<(u32, EcoEntry)> = {
        let mut g = ECO_TRACKED.lock().unwrap_or_else(|e| e.into_inner());
        match g.as_mut() {
            Some(map) => map.drain().collect(),
            None => Vec::new(),
        }
    };
    entries.into_iter().filter(|(pid, e)| restore_ecoqos_entry(*pid, e)).count()
}

pub fn ecoqos_active_count() -> usize {
    let should_prune = {
        let mut lp = ECO_LAST_PRUNE.lock().unwrap_or_else(|e| e.into_inner());
        match *lp {
            Some(t) if t.elapsed() < Duration::from_secs(2) => false,
            _ => {
                *lp = Some(Instant::now());
                true
            }
        }
    };
    let pids_to_check: Vec<u32> = {
        let g = ECO_TRACKED.lock().unwrap_or_else(|e| e.into_inner());
        let Some(map) = g.as_ref() else { return 0 };
        if !should_prune || map.is_empty() {
            return map.len();
        }
        map.keys().copied().collect()
    };
    let dead: Vec<u32> = pids_to_check.into_iter().filter(|&p| !procs::is_alive(p)).collect();
    let mut g = ECO_TRACKED.lock().unwrap_or_else(|e| e.into_inner());
    let Some(map) = g.as_mut() else { return 0 };
    for p in dead {
        map.remove(&p);
    }
    map.len()
}

pub fn is_group_ecoqos(pids: &[u32]) -> bool {
    if pids.is_empty() {
        return false;
    }
    let g = ECO_TRACKED.lock().unwrap_or_else(|e| e.into_inner());
    g.as_ref().is_some_and(|map| pids.iter().any(|p| map.contains_key(p)))
}

// ---------------------------------------------------------------------------------------------
// Histórico de uso e detecção automática de Blacklist / Whitelist

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[derive(Clone, Copy, Default)]
struct Use {
    first_seen: u64,
    last_fg: u64,
    fg_secs: u64,
}

/// Histórico de uso por programa, base da detecção automática das listas.
#[derive(Default)]
pub struct Usage {
    map: HashMap<String, Use>,
    dirty: bool,
}

pub enum Suggestion {
    White(String, u64),
    Black(String),
}

const DAY: u64 = 86400;
const FORGET_DAYS: u64 = 90;

fn lookup_use<'a>(map: &'a HashMap<String, Use>, exe: &str) -> Option<&'a Use> {
    let bytes = exe.as_bytes();
    if bytes.len() <= 128 {
        let mut buf = [0u8; 128];
        for (dst, &src) in buf.iter_mut().zip(bytes) {
            *dst = src.to_ascii_lowercase();
        }
        // SAFETY: ASCII lowercase preserva validade UTF-8.
        let low = unsafe { std::str::from_utf8_unchecked(&buf[..bytes.len()]) };
        map.get(low)
    } else {
        map.get(&exe.to_ascii_lowercase())
    }
}

impl Usage {
    fn path() -> PathBuf {
        data_dir().join("usage.ini")
    }

    fn parse_str(raw: &str) -> Self {
        let mut u = Usage::default();
        let clean = raw.strip_prefix('\u{feff}').unwrap_or(raw);
        for line in clean.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let mut parts = line.split('|');
            if let (Some(exe), Some(fs), Some(lf), Some(fg), None) =
                (parts.next(), parts.next(), parts.next(), parts.next(), parts.next())
            {
                if exe.is_empty() {
                    continue;
                }
                u.map.insert(
                    exe.to_ascii_lowercase(),
                    Use {
                        first_seen: fs.parse().unwrap_or(0),
                        last_fg: lf.parse().unwrap_or(0),
                        fg_secs: fg.parse().unwrap_or(0),
                    },
                );
            }
        }
        u
    }

    pub fn load() -> Self {
        std::fs::read_to_string(Self::path())
            .map(|t| Self::parse_str(&t))
            .unwrap_or_default()
    }

    pub fn save(&mut self) {
        if !self.dirty {
            return;
        }
        self.prune(now());
        let mut s = String::with_capacity(self.map.len() * 40);
        for (k, v) in &self.map {
            use std::fmt::Write;
            let _ = writeln!(s, "{k}|{}|{}|{}", v.first_seen, v.last_fg, v.fg_secs);
        }
        let _ = std::fs::create_dir_all(data_dir());
        if crate::config::write_safe(&Self::path(), s.as_bytes()).is_ok() {
            self.dirty = false;
        }
    }

    /// Esquece o programa sem sinal há `FORGET_DAYS`: o mapa guarda todo exe já visto e crescia para sempre.
    /// Um que ainda roda volta no próximo `note`, com a contagem dos 7 dias recomeçando.
    fn prune(&mut self, t: u64) {
        self.map.retain(|_, u| t.saturating_sub(u.first_seen.max(u.last_fg)) < FORGET_DAYS * DAY);
    }

    pub fn note(&mut self, groups: &[Group], fg_exe: &str, secs: u64) {
        let t = now();
        for g in groups {
            if is_system(&g.exe) {
                continue;
            }
            if lookup_use(&self.map, &g.exe).is_none() {
                self.dirty = true;
                self.map.insert(g.exe.to_ascii_lowercase(), Use { first_seen: t, ..Default::default() });
            }
        }
        if !fg_exe.is_empty() {
            let e = self
                .map
                .entry(fg_exe.to_ascii_lowercase())
                .or_insert(Use { first_seen: t, ..Default::default() });
            e.last_fg = t;
            e.fg_secs += secs;
            self.dirty = true;
        }
    }

    pub fn used_today(&self, exe: &str) -> bool {
        lookup_use(&self.map, exe).is_some_and(|u| now().saturating_sub(u.last_fg) < DAY)
    }

    /// Uma sugestão por vez, para a tela não virar lista de pendências.
    pub fn suggest(&self, cfg: &Config, groups: &[Group]) -> Option<Suggestion> {
        let t = now();
        let known = |e: &str| contains(&cfg.black, e) || contains(&cfg.white, e) || contains(&cfg.ignored, e);
        for g in groups {
            if is_system(&g.exe) || known(&g.exe) {
                continue;
            }
            let Some(u) = lookup_use(&self.map, &g.exe) else { continue };
            if u.fg_secs > 3600 && t.saturating_sub(u.last_fg) < 3 * DAY {
                return Some(Suggestion::Black(g.exe.clone()));
            }
            let days = t.saturating_sub(u.first_seen.max(u.last_fg)) / DAY;
            if days >= 7 && g.ram > 100 << 20 {
                return Some(Suggestion::White(g.exe.clone(), days));
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_strictly_sorted_lower(list: &[&str], name: &str) {
        for (i, &item) in list.iter().enumerate() {
            assert!(!item.is_empty(), "{name}[{i}] vazio");
            assert!(item.len() <= 128, "{name}[{i}] excede 128 bytes");
            assert_eq!(item, item.to_ascii_lowercase(), "{name}[{i}] não está em minúsculas");
            if i > 0 {
                assert!(list[i - 1] < item, "{name} fora de ordem: {:?} >= {:?}", list[i - 1], item);
            }
        }
    }

    fn make_group(exe: &str, pids: &[u32], ram_mb: u64) -> Group {
        Group {
            exe: exe.to_string(),
            pids: pids.to_vec(),
            ram: ram_mb << 20,
            ..Default::default()
        }
    }

    #[test]
    fn static_tables_sorted_and_zero_alloc_lookup() {
        assert_strictly_sorted_lower(SYSTEM, "SYSTEM");
        assert_strictly_sorted_lower(WORK_TOOLS, "WORK_TOOLS");
        assert_strictly_sorted_lower(MEDIA_PROTECTED, "MEDIA_PROTECTED");
        assert_strictly_sorted_lower(PRISMA_TASK_TOOLS, "PRISMA_TASK_TOOLS");
        assert_strictly_sorted_lower(ANTICHEAT_PROTECTED, "ANTICHEAT_PROTECTED");

        assert!(is_system("SVCHOST.EXE"));
        assert!(is_system("Explorer.Exe"));
        assert!(is_system("Widgets.exe"));
        assert!(is_system("WidgetService.exe"));
        assert!(is_system("Memory Compression"));
        assert!(!is_system(""));
        assert!(!is_system("discord.exe"));
        let long_name = "a".repeat(200) + ".exe";
        assert!(!is_system(&long_name));
    }

    #[test]
    fn relogio_para_tras_nao_da_a_volta() {
        let mut u = Usage::default();
        // Carimbo no futuro (relógio voltou): nada de `u64` dando a volta.
        u.map.insert("a.exe".into(), Use { first_seen: now() + 10 * DAY, last_fg: now() + 10 * DAY, fg_secs: 5 });
        assert!(u.used_today("A.exe"), "foi usado 'daqui a pouco': conta como de hoje");
        assert!(!u.used_today("b.exe"));
    }

    #[test]
    fn esquece_quem_sumiu() {
        let t = 1_000 * DAY;
        let mut u = Usage::default();
        u.map.insert("velho.exe".into(), Use { first_seen: t - 200 * DAY, last_fg: t - 100 * DAY, fg_secs: 9 });
        u.map.insert("fundo.exe".into(), Use { first_seen: t - 100 * DAY, last_fg: 0, fg_secs: 0 });
        u.map.insert("recente.exe".into(), Use { first_seen: t - 200 * DAY, last_fg: t - DAY, fg_secs: 9 });
        u.map.insert("futuro.exe".into(), Use { first_seen: t + DAY, last_fg: 0, fg_secs: 0 });
        u.prune(t);
        let mut left: Vec<_> = u.map.keys().cloned().collect();
        left.sort();
        assert_eq!(left, ["futuro.exe", "recente.exe"]);
    }

    #[test]
    fn usage_parse_handles_utf8_bom_and_crlf() {
        let raw = "\u{feff}Discord.exe|100|200|3600\r\n\r\ninvalid_line\r\nspotify.exe|50|60|120\n";
        let u = Usage::parse_str(raw);
        let d = lookup_use(&u.map, "DISCORD.EXE").expect("discord parsed");
        assert_eq!((d.first_seen, d.last_fg, d.fg_secs), (100, 200, 3600));
        let s = lookup_use(&u.map, "Spotify.exe").expect("spotify parsed");
        assert_eq!((s.first_seen, s.last_fg, s.fg_secs), (50, 60, 120));
        assert_eq!(u.map.len(), 2);
    }

    #[test]
    fn multi_pid_windows_dir_protects_entire_group() {
        let mut cfg = Config::default();
        cfg.white.push("mixed.exe".into());
        let usage = Usage::default();
        let groups = vec![
            make_group("mixed.exe", &[1001, 1002], 400),
            make_group("safe.exe", &[2001, 2002], 400),
            make_group("nopids.exe", &[], 400),
        ];
        let vis = HashSet::new();
        let audio = HashSet::new();
        // PID 1002 está em C:\Windows -> grupo inteiro excluído mesmo na whitelist.
        let cands = build_candidates(&cfg, &usage, &groups, 0, 0, &vis, &audio, false, |pid, _| pid == 1002);
        assert_eq!(cands.len(), 1);
        assert_eq!(cands[0].exe, "safe.exe");
    }

    #[test]
    fn audio_and_media_recorders_default_unchecked() {
        let mut cfg = Config::default();
        cfg.white.push("spotify.exe".into());
        cfg.white.push("obs64.exe".into());
        let usage = Usage::default();
        let groups = vec![
            make_group("spotify.exe", &[3001], 300),
            make_group("obs64.exe", &[3002], 500),
            make_group("yt-dlp.exe", &[3003], 250),
            make_group("discord.exe", &[3004], 350),
            make_group("easyanticheat.exe", &[3005], 400),
        ];
        let vis = HashSet::new();
        let mut audio = HashSet::new();
        audio.insert(3001);

        let cands = build_candidates(&cfg, &usage, &groups, 0, 0, &vis, &audio, true, |_, _| false);
        assert!(cands.iter().all(|c| c.exe != "easyanticheat.exe"));

        let sp = cands.iter().find(|c| c.exe == "spotify.exe").unwrap();
        assert!(!sp.on);
        assert!(sp.audio_active);

        let obs = cands.iter().find(|c| c.exe == "obs64.exe").unwrap();
        assert!(!obs.on);
        assert!(obs.media_protected);

        let yt = cands.iter().find(|c| c.exe == "yt-dlp.exe").unwrap();
        assert!(!yt.on);
        assert!(yt.media_protected);

        let disc = cands.iter().find(|c| c.exe == "discord.exe").unwrap();
        assert!(disc.on);
        assert!(!disc.audio_active && !disc.media_protected);
    }

    #[test]
    fn session_restore_json_roundtrip_and_running_dedup() {
        let mut store = SessionStore {
            batch: LastClosedBatch::default(),
            last_record_mono: None,
            session_bytes: 0,
            session_apps: 0,
        };
        record_into_batch(
            &mut store,
            ClosedApp {
                exe: "Discord.exe".into(),
                path: r"C:\Users\Jael\AppData\Local\Discord\Discord.exe".into(),
                ram: 300 << 20,
                closed_at: 1000,
            },
            false,
        );
        record_into_batch(
            &mut store,
            ClosedApp {
                exe: "Spotify.exe".into(),
                path: r"C:\Users\Jael\AppData\Roaming\Spotify\Spotify.exe".into(),
                ram: 200 << 20,
                closed_at: 1001,
            },
            true,
        );
        // Mesma exe (case-insensitive) no mesmo lote não duplica nem soma RAM duas vezes.
        record_into_batch(
            &mut store,
            ClosedApp {
                exe: "discord.exe".into(),
                path: r"C:\Users\Jael\AppData\Local\Discord\Discord.exe".into(),
                ram: 300 << 20,
                closed_at: 1002,
            },
            true,
        );
        assert_eq!(store.batch.apps.len(), 2);
        assert_eq!(store.session_apps, 2);
        assert_eq!(store.session_bytes, 500 << 20);

        let json = format!("\u{feff}{}", serde_json::to_string(&store.batch).unwrap());
        let parsed = load_session_batch_from_str(&json);
        assert_eq!(parsed, store.batch);

        let mut running = HashSet::new();
        running.insert("discord.exe".to_string());
        let restorable = filter_restorable_apps(&parsed.apps, &running);
        assert_eq!(restorable.len(), 1);
        assert_eq!(restorable[0].exe, "Spotify.exe");
    }

    #[test]
    fn safe_restore_path_rejects_system_self_and_non_exe() {
        let win = r"c:\windows\";
        let data = r"c:\users\jael\appdata\roaming\prisma\";
        let me = r"c:\program files\prisma\prisma.exe";
        assert!(is_safe_restore_path_parts(r"C:\Program Files\App\app.exe", win, data, me));
        assert!(is_safe_restore_path_parts(r"C:\Program Files\Ação\ação.exe", win, data, me));
        // Caminho multibyte sem `.exe` nunca pode dar panic ao fatiar bytes UTF-8.
        assert!(!is_safe_restore_path_parts(r"C:\App\ação", win, data, me));
        assert!(!is_safe_restore_path_parts(r"C:\Windows\System32\notepad.exe", win, data, me));
        assert!(!is_safe_restore_path_parts(r"C:/Windows/System32/svchost.exe", win, data, me));
        assert!(!is_safe_restore_path_parts(r"C:\Temp\..\Windows\System32\svchost.exe", win, data, me));
        assert!(!is_safe_restore_path_parts(r"C:\Program Files\Prisma\prisma.exe", win, data, me));
        assert!(!is_safe_restore_path_parts(r"C:\Users\Jael\AppData\Roaming\Prisma\viiper\viiper.exe", win, data, me));
        assert!(!is_safe_restore_path_parts(r"C:\Temp\script.bat", win, data, me));
        assert!(!is_safe_restore_path_parts(r"\\server\share\app.exe", win, data, me));
        assert!(!is_safe_restore_path_parts(r"C:\Games\EAC\EasyAntiCheat.exe", win, data, me));
    }

    #[test]
    fn ecoqos_struct_layout_and_safety_guards() {
        assert_eq!(std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>(), 12);
        let on = ecoqos_state_struct(true);
        assert_eq!(on.Version, 1);
        assert_eq!(on.ControlMask, 1);
        assert_eq!(on.StateMask, 1);
        let off = ecoqos_state_struct(false);
        assert_eq!(off.Version, 1);
        assert_eq!(off.ControlMask, 1);
        assert_eq!(off.StateMask, 0);

        assert!(ecoqos_eligibility_check("chrome.exe", 5000, 100, 200, 300, false, false, false, false));
        assert!(!ecoqos_eligibility_check("chrome.exe", 4, 100, 200, 300, false, false, false, false));
        assert!(!ecoqos_eligibility_check("chrome.exe", 100, 100, 200, 300, false, false, false, false));
        assert!(!ecoqos_eligibility_check("chrome.exe", 200, 100, 200, 300, false, false, false, false));
        assert!(!ecoqos_eligibility_check("chrome.exe", 300, 100, 200, 300, false, false, false, false));
        assert!(!ecoqos_eligibility_check("chrome.exe", 5000, 100, 200, 300, true, false, false, false));
        assert!(!ecoqos_eligibility_check("chrome.exe", 5000, 100, 200, 300, false, true, false, false));
        assert!(!ecoqos_eligibility_check("chrome.exe", 5000, 100, 200, 300, false, false, true, false));
        assert!(!ecoqos_eligibility_check("chrome.exe", 5000, 100, 200, 300, false, false, false, true));
        assert!(!ecoqos_eligibility_check("svchost.exe", 5000, 100, 200, 300, false, false, false, false));
        assert!(!ecoqos_eligibility_check("obs64.exe", 5000, 100, 200, 300, false, false, false, false));
        assert!(!ecoqos_eligibility_check("vgc.exe", 5000, 100, 200, 300, false, false, false, false));
    }

    #[test]
    fn force_pid_guard_blocks_system_windows_anticheat_and_self() {
        assert!(is_force_pid_allowed(5000, 100, "discord.exe", false, false));
        assert!(is_force_pid_allowed(5000, 100, "viiper.exe", false, false));
        assert!(!is_force_pid_allowed(4, 100, "discord.exe", false, false));
        assert!(!is_force_pid_allowed(100, 100, "prisma.exe", false, false));
        assert!(!is_force_pid_allowed(5000, 100, "", false, false));
        assert!(!is_force_pid_allowed(5000, 100, "svchost.exe", false, false));
        assert!(!is_force_pid_allowed(5000, 100, "vgc.exe", false, false));
        assert!(!is_force_pid_allowed(5000, 100, "discord.exe", true, false));
        assert!(!is_force_pid_allowed(5000, 100, "discord.exe", false, true));
    }

    #[test]
    fn filter_restorable_keys_off_real_path_basename() {
        let apps = vec![
            ClosedApp {
                exe: "spoofed_name.exe".into(),
                path: r"C:\Program Files\Discord\Discord.exe".into(),
                ram: 100,
                closed_at: 1,
            },
            ClosedApp {
                exe: "another_alias.exe".into(),
                path: r"C:\Program Files\Spotify\Spotify.exe".into(),
                ram: 200,
                closed_at: 2,
            },
            ClosedApp {
                exe: "third_alias.exe".into(),
                path: r"C:\Program Files\Spotify\Spotify.exe".into(),
                ram: 200,
                closed_at: 3,
            },
        ];
        let mut running = HashSet::new();
        running.insert("discord.exe".to_string());
        let out = filter_restorable_apps(&apps, &running);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].path, r"C:\Program Files\Spotify\Spotify.exe");
    }
}

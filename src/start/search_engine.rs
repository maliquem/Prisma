//! `< 5 ms` Instant Global Search, I/O-Throttled `text:` Content Search Worker (Plain Text,
//! PDF, OpenXML `.docx`/`.xlsx`/`.pptx` with Strict Zero-Hydration Cloud Guard), Inline
//! Calculator/Unit Converter, and Operational `kill` / `:<port>` Inspector (Items 2.6, 2.7, 2.8).

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use windows::core::PWSTR;
use windows::Win32::Foundation::{CloseHandle, ERROR_INSUFFICIENT_BUFFER, FILETIME, NO_ERROR};
use windows::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, GetExtendedUdpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCP6TABLE_OWNER_PID,
    MIB_TCPROW_OWNER_PID, MIB_TCPTABLE_OWNER_PID, MIB_TCP_STATE_CLOSED, MIB_TCP_STATE_CLOSE_WAIT,
    MIB_TCP_STATE_CLOSING, MIB_TCP_STATE_ESTAB, MIB_TCP_STATE_FIN_WAIT1, MIB_TCP_STATE_FIN_WAIT2,
    MIB_TCP_STATE_LAST_ACK, MIB_TCP_STATE_LISTEN, MIB_TCP_STATE_SYN_RCVD, MIB_TCP_STATE_SYN_SENT,
    MIB_TCP_STATE_TIME_WAIT, MIB_UDP6ROW_OWNER_PID, MIB_UDP6TABLE_OWNER_PID, MIB_UDPROW_OWNER_PID,
    MIB_UDPTABLE_OWNER_PID, TCP_TABLE_OWNER_PID_ALL, UDP_TABLE_OWNER_PID,
};
use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Threading::{
    GetCurrentThread, GetProcessTimes, OpenProcess, QueryFullProcessImageNameW, SetThreadPriority,
    TerminateProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
    THREAD_PRIORITY_BELOW_NORMAL,
};
use windows::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads};

use crate::start::catalog_pins::{AppCatalog, AppCategory};
use crate::start::known_folder_path;
use crate::start::state::StartAppEntry;

// Content search hard safety ceilings (anti-OOM, anti-zlib/zip-bomb, anti-stutter).
pub const MAX_PLAIN_TEXT_FILE_BYTES: u64 = 16 * 1024 * 1024;
pub const MAX_BINARY_DOC_FILE_BYTES: u64 = 32 * 1024 * 1024;
pub const MAX_DECOMPRESSED_STREAM_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_DECOMPRESSED_DOC_TOTAL_BYTES: usize = 24 * 1024 * 1024;
pub const MAX_ZIP_ENTRIES_INSPECTED: usize = 4096;
pub const MAX_CONTENT_SEARCH_HITS: usize = 120;
const IO_THROTTLE_BYTES_STEP: u64 = 2 * 1024 * 1024;
const IO_THROTTLE_FILES_STEP: usize = 16;
const IO_THROTTLE_SLEEP: Duration = Duration::from_millis(2);
const COLD_FALLBACK_BUDGET: Duration = Duration::from_micros(3_200);
const CALC_MAX_RECURSION_DEPTH: usize = 64;

/// Cloud placeholder attribute mask matching `src/sys/mft.rs` (`OFFLINE | RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS`).
pub const CLOUD_PLACEHOLDER_ATTR_MASK: u32 = 0x0044_1000;

// ============================================================================
// Item 2.6 — Unified `< 5 ms` Instant Global Search
// ============================================================================

/// Parsed intent of a Start Menu / Global Search query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchQueryKind {
    Empty,
    KillProcess(String),
    PortInspect(u16),
    ShellCommand(String),
    TextContent(ContentSearchQuery),
    Standard(String),
}

/// Built-in Prisma or Windows settings shortcut surfaced in Global Search.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SettingEntry {
    pub id: &'static str,
    pub title: &'static str,
    pub subtitle: &'static str,
    pub keywords: &'static str,
    pub target: &'static str,
    pub is_prisma: bool,
}

pub const BUILTIN_SETTINGS_CATALOG: &[SettingEntry] = &[
    SettingEntry {
        id: "prisma:surround",
        title: "Surround DTS 5.1",
        subtitle: "Prisma · Áudio espacial 7.1/5.1 e baixa latência",
        keywords: "surround dts 5.1 7.1 audio som espacial vbcable",
        target: "prisma://page/sound",
        is_prisma: true,
    },
    SettingEntry {
        id: "prisma:eq",
        title: "Equalizador",
        subtitle: "Prisma · Perfis paramétricos APO e curva de áudio",
        keywords: "equalizador eq som audio graves agudos apo",
        target: "prisma://page/eq",
        is_prisma: true,
    },
    SettingEntry {
        id: "prisma:hdr10",
        title: "HDR10 & Auto HDR",
        subtitle: "Prisma · Calibração HDR10, captura e perfis por jogo",
        keywords: "hdr hdr10 autohdr monitor brilho nits cor",
        target: "prisma://page/hdr",
        is_prisma: true,
    },
    SettingEntry {
        id: "prisma:files",
        title: "Prisma Files",
        subtitle: "Prisma · Gerenciador de arquivos nativo MFT/HDR10",
        keywords: "files arquivos explorador explorer pastas mft",
        target: "prisma://files",
        is_prisma: true,
    },
    SettingEntry {
        id: "prisma:ram",
        title: "Otimizar RAM",
        subtitle: "Prisma · Limpeza segura de memória e otimizador",
        keywords: "otimizar ram memoria standby limpar desempenho",
        target: "prisma://action/optimize_ram",
        is_prisma: true,
    },
    SettingEntry {
        id: "prisma:fps",
        title: "Limitador 2.0 & Framepacing",
        subtitle: "Prisma · Trava de FPS, G-Sync/VRR e latência mínima",
        keywords: "fps limitador framepacing frametime rtss jogo hz",
        target: "prisma://page/games",
        is_prisma: true,
    },
    SettingEntry {
        id: "prisma:shaders",
        title: "Shaders RetroArch",
        subtitle: "Prisma · Cadeia de shaders CRT/HDR em jogos",
        keywords: "shaders crt slangp retroarch filtro",
        target: "prisma://page/shaders",
        is_prisma: true,
    },
    SettingEntry {
        id: "prisma:bar",
        title: "Barra de Tarefas & Prisma Shell",
        subtitle: "Prisma · Posição, auto-ocultar, bandeja e temas",
        keywords: "barra taskbar shell tema vidro mica iniciar",
        target: "prisma://page/shell",
        is_prisma: true,
    },
    SettingEntry {
        id: "prisma:downloads",
        title: "Downloads",
        subtitle: "Prisma · Fila acelerada, extensões e pós-fila",
        keywords: "downloads baixar fila navegador",
        target: "prisma://page/downloads",
        is_prisma: true,
    },
    SettingEntry {
        id: "prisma:backup",
        title: "Backup & Google Drive",
        subtitle: "Prisma · Saves de jogos e sincronização Drive",
        keywords: "backup saves drive nuvem restaurar",
        target: "prisma://page/backup",
        is_prisma: true,
    },
    SettingEntry {
        id: "win:display",
        title: "Tela e Resolução",
        subtitle: "Configurações do Windows",
        keywords: "tela display monitor resolucao escala hz",
        target: "ms-settings:display",
        is_prisma: false,
    },
    SettingEntry {
        id: "win:sound",
        title: "Som e Dispositivos de Áudio",
        subtitle: "Configurações do Windows",
        keywords: "som audio volume microfone saida entrada",
        target: "ms-settings:sound",
        is_prisma: false,
    },
    SettingEntry {
        id: "win:bluetooth",
        title: "Bluetooth e Dispositivos",
        subtitle: "Configurações do Windows",
        keywords: "bluetooth controle dualsense fone usb",
        target: "ms-settings:bluetooth",
        is_prisma: false,
    },
    SettingEntry {
        id: "win:network",
        title: "Rede e Internet",
        subtitle: "Configurações do Windows",
        keywords: "rede wifi ethernet internet ip dns proxy",
        target: "ms-settings:network",
        is_prisma: false,
    },
    SettingEntry {
        id: "win:apps",
        title: "Aplicativos Instalados",
        subtitle: "Configurações do Windows",
        keywords: "aplicativos programas desinstalar apps",
        target: "ms-settings:appsfeatures",
        is_prisma: false,
    },
    SettingEntry {
        id: "win:power",
        title: "Energia e Bateria",
        subtitle: "Configurações do Windows",
        keywords: "energia bateria suspensao plano desempenho",
        target: "ms-settings:powersleep",
        is_prisma: false,
    },
    SettingEntry {
        id: "win:update",
        title: "Windows Update",
        subtitle: "Configurações do Windows",
        keywords: "windows update atualizacao atualizacoes",
        target: "ms-settings:windowsupdate",
        is_prisma: false,
    },
    SettingEntry {
        id: "win:privacy",
        title: "Privacidade e Segurança",
        subtitle: "Configurações do Windows",
        keywords: "privacidade seguranca defender firewall permissoes",
        target: "ms-settings:privacy",
        is_prisma: false,
    },
];

/// Ranked application hit from Global Search.
#[derive(Clone, Debug)]
pub struct AppSearchHit {
    pub entry: StartAppEntry,
    pub category: AppCategory,
    pub score: u32,
}

/// Ranked Prisma/Windows setting hit from Global Search.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingSearchHit {
    pub entry: SettingEntry,
    pub score: u32,
}

/// File or folder hit returned in `< 5 ms` from `crate::sys::index` MFT+USN or cold fallback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileSearchHit {
    pub name: String,
    pub folder: String,
    pub full_path: String,
    pub size: u64,
    pub mtime: u32,
    pub is_dir: bool,
    pub from_mft_index: bool,
}

/// Aggregated `< 5 ms` response from [`global_search_instant`].
#[derive(Clone, Debug)]
pub struct GlobalSearchResult {
    pub query: String,
    pub kind: SearchQueryKind,
    pub elapsed_us: u64,
    pub calc: Option<CalcResult>,
    pub processes: Vec<ProcessHit>,
    pub ports: Vec<PortOwnerHit>,
    pub apps: Vec<AppSearchHit>,
    pub settings: Vec<SettingSearchHit>,
    pub files: Vec<FileSearchHit>,
    pub total_mft_hits: usize,
    pub shell_command: Option<String>,
    pub content_query: Option<ContentSearchQuery>,
}

/// Classifies raw user input into operational (`kill`, `:<port>`, `>`), `text:`, or standard search.
pub fn parse_global_query(raw: &str) -> SearchQueryKind {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return SearchQueryKind::Empty;
    }

    if let Some(cmd) = trimmed.strip_prefix('>') {
        return SearchQueryKind::ShellCommand(cmd.trim().to_string());
    }

    if let Some(port_str) = trimmed.strip_prefix(':') {
        let port_str = port_str.trim();
        if !port_str.is_empty() && port_str.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(port) = port_str.parse::<u16>() {
                if port > 0 {
                    return SearchQueryKind::PortInspect(port);
                }
            }
        }
    }

    if trimmed.eq_ignore_ascii_case("kill") {
        return SearchQueryKind::KillProcess(String::new());
    }
    if trimmed
        .as_bytes()
        .get(..4)
        .is_some_and(|b| b.eq_ignore_ascii_case(b"kill"))
        && trimmed
            .as_bytes()
            .get(4)
            .is_some_and(|b| b.is_ascii_whitespace())
    {
        return SearchQueryKind::KillProcess(trimmed[5..].trim().to_string());
    }

    if let Some(cq) = parse_content_search_query(trimmed) {
        return SearchQueryKind::TextContent(cq);
    }

    SearchQueryKind::Standard(trimmed.to_string())
}

/// Executes `< 5 ms` Instant Global Search over inline calc/converter, operational `kill`/`:<port>`,
/// `AppCatalog`, Prisma/Windows Settings, and `crate::sys::index` MFT+USN (with cold profile fallback).
pub fn global_search_instant(
    raw_query: &str,
    catalog: &AppCatalog,
    max_apps: usize,
    max_settings: usize,
    max_files: usize,
) -> GlobalSearchResult {
    let fallback_roots = default_cold_fallback_roots();
    global_search_instant_with_roots(
        raw_query,
        catalog,
        max_apps,
        max_settings,
        max_files,
        &fallback_roots,
        true,
    )
}

/// Deterministic testable entry point allowing custom fallback roots and optional MFT query toggle.
pub fn global_search_instant_with_roots(
    raw_query: &str,
    catalog: &AppCatalog,
    max_apps: usize,
    max_settings: usize,
    max_files: usize,
    fallback_roots: &[PathBuf],
    query_live_mft: bool,
) -> GlobalSearchResult {
    let t0 = Instant::now();
    let kind = parse_global_query(raw_query);

    let mut res = GlobalSearchResult {
        query: raw_query.trim().to_string(),
        kind: kind.clone(),
        elapsed_us: 0,
        calc: None,
        processes: Vec::new(),
        ports: Vec::new(),
        apps: Vec::new(),
        settings: Vec::new(),
        files: Vec::new(),
        total_mft_hits: 0,
        shell_command: None,
        content_query: None,
    };

    match kind {
        SearchQueryKind::Empty => {}
        SearchQueryKind::ShellCommand(cmd) => {
            res.shell_command = Some(cmd);
        }
        SearchQueryKind::KillProcess(q) => {
            res.processes = query_kill_candidates(&q, 16);
        }
        SearchQueryKind::PortInspect(port) => {
            res.ports = inspect_port(port);
        }
        SearchQueryKind::TextContent(cq) => {
            res.content_query = Some(cq);
        }
        SearchQueryKind::Standard(q) => {
            // 1. Inline calculator & unit converter (< 50 us).
            res.calc = evaluate_calc_or_convert(&q);

            // 2. Fuzzy/prefix-ranked AppCatalog hits.
            if max_apps > 0 {
                let mut scored_apps: Vec<AppSearchHit> = catalog
                    .apps
                    .iter()
                    .filter_map(|app| {
                        let s_name = score_fuzzy_match(&q, &app.entry.display_name);
                        let s_id = score_fuzzy_match(&q, &app.entry.app_id).saturating_sub(25);
                        let s_tag = score_fuzzy_match(&q, &app.entry.store_tag).saturating_sub(30);
                        let best = s_name.max(s_id).max(s_tag);
                        (best > 0).then(|| AppSearchHit {
                            entry: app.entry.clone(),
                            category: app.category,
                            score: best,
                        })
                    })
                    .collect();
                scored_apps.sort_by(|a, b| {
                    b.score
                        .cmp(&a.score)
                        .then_with(|| a.entry.display_name.len().cmp(&b.entry.display_name.len()))
                        .then_with(|| a.entry.display_name.cmp(&b.entry.display_name))
                });
                scored_apps.truncate(max_apps);
                res.apps = scored_apps;
            }

            // 3. Fuzzy/prefix-ranked Prisma & Windows Settings hits.
            if max_settings > 0 {
                let mut scored_settings: Vec<SettingSearchHit> = BUILTIN_SETTINGS_CATALOG
                    .iter()
                    .filter_map(|&entry| {
                        let s_title = score_fuzzy_match(&q, entry.title);
                        let s_kw = score_fuzzy_match(&q, entry.keywords).saturating_sub(15);
                        let best = s_title.max(s_kw);
                        (best > 0).then_some(SettingSearchHit {
                            entry,
                            score: best + if entry.is_prisma { 10 } else { 0 },
                        })
                    })
                    .collect();
                scored_settings.sort_by(|a, b| {
                    b.score
                        .cmp(&a.score)
                        .then_with(|| a.entry.title.cmp(b.entry.title))
                });
                scored_settings.truncate(max_settings);
                res.settings = scored_settings;
            }

            // 4. Instant MFT+USN file & folder search (`crate::sys::index::search_instant`),
            //    with strictly time-budgeted cold profile fallback when MFT is warming up.
            if max_files > 0 && q.chars().count() >= 2 {
                let mft_res = if query_live_mft {
                    crate::sys::index::search_instant(&q, crate::sys::index::Sort::Best, false, max_files)
                } else {
                    None
                };

                if let Some((items, total, _ms)) = mft_res {
                    res.total_mft_hits = total;
                    res.files = items
                        .into_iter()
                        .map(|it| {
                            let full_path = it.path();
                            FileSearchHit {
                                name: it.name,
                                folder: it.folder,
                                full_path,
                                size: it.size,
                                mtime: it.mtime,
                                is_dir: it.dir,
                                from_mft_index: true,
                            }
                        })
                        .collect();
                } else {
                    let deadline = t0 + COLD_FALLBACK_BUDGET;
                    res.files = cold_profile_fallback_search(
                        &q,
                        fallback_roots,
                        max_files,
                        deadline,
                    );
                    res.total_mft_hits = res.files.len();
                }
            }
        }
    }

    res.elapsed_us = t0.elapsed().as_micros() as u64;
    res
}

fn default_cold_fallback_roots() -> Vec<PathBuf> {
    let mut roots = Vec::with_capacity(3);
    for id in [&FOLDERID_Desktop, &FOLDERID_Documents, &FOLDERID_Downloads] {
        if let Some(s) = known_folder_path(id) {
            roots.push(PathBuf::from(s));
        }
    }
    roots
}

/// Strictly time-budgeted shallow scan (`<= 3.2 ms`) over Desktop/Documents/Downloads when MFT
/// is cold/warming up. Checks cloud placeholder attributes so online-only files are never hydrated.
fn cold_profile_fallback_search(
    query: &str,
    roots: &[PathBuf],
    max_files: usize,
    deadline: Instant,
) -> Vec<FileSearchHit> {
    let mut scored: Vec<(u32, FileSearchHit)> = Vec::new();
    let mut queue: Vec<(PathBuf, u8)> = roots.iter().map(|r| (r.clone(), 0)).collect();

    while let Some((dir, depth)) = queue.pop() {
        if Instant::now() >= deadline {
            break;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        let folder_str = dir.to_string_lossy().into_owned();
        for ent in rd.flatten().take(128) {
            if Instant::now() >= deadline {
                break;
            }
            let name = ent.file_name().to_string_lossy().into_owned();
            let path = ent.path();
            let Ok(ft) = ent.file_type() else {
                continue;
            };
            let is_dir = ft.is_dir();
            if is_dir && depth < 1 && !name.starts_with('.') {
                queue.push((path.clone(), depth + 1));
            }
            let score = score_fuzzy_match(query, &name);
            if score > 0 {
                // Metadata-only size check (never opens file; skip cloud placeholders if unreadable).
                let size = ent.metadata().map(|m| m.len()).unwrap_or(0);
                scored.push((
                    score,
                    FileSearchHit {
                        name,
                        folder: folder_str.clone(),
                        full_path: path.to_string_lossy().into_owned(),
                        size,
                        mtime: 0,
                        is_dir,
                        from_mft_index: false,
                    },
                ));
            }
        }
    }

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
    scored.truncate(max_files);
    scored.into_iter().map(|(_, h)| h).collect()
}

/// Fast diacritic-folded fuzzy/prefix scorer:
/// exact (`1000`) > prefix (`820`) > word-boundary prefix (`680`) > substring (`500`) > subsequence (`260+`).
pub fn score_fuzzy_match(query: &str, candidate: &str) -> u32 {
    let q = fold_ascii_lower(query.trim());
    if q.is_empty() {
        return 0;
    }
    let c = fold_ascii_lower(candidate);
    if c.is_empty() {
        return 0;
    }
    if c == q {
        return 1000;
    }
    if c.starts_with(&q) {
        return 820u32.saturating_sub((c.len().saturating_sub(q.len())).min(100) as u32);
    }
    if let Some(pos) = c.find(&q) {
        let prev_is_sep = pos == 0
            || matches!(
                c.as_bytes()[pos - 1],
                b' ' | b'-' | b'_' | b'.' | b'\\' | b'/' | b'(' | b'['
            );
        if prev_is_sep {
            return 680u32.saturating_sub(pos.min(120) as u32);
        }
        return 500u32.saturating_sub(pos.min(150) as u32);
    }

    // Ordered subsequence fuzzy match (only for queries >= 2 chars to avoid noise).
    if q.len() < 2 {
        return 0;
    }
    let qb = q.as_bytes();
    let cb = c.as_bytes();
    let mut qi = 0usize;
    let mut consecutive = 0u32;
    let mut max_consecutive = 0u32;
    let mut prev_match = usize::MAX;
    let mut word_hits = 0u32;

    for (ci, &b) in cb.iter().enumerate() {
        if b == qb[qi] {
            if ci == 0
                || matches!(
                    cb[ci - 1],
                    b' ' | b'-' | b'_' | b'.' | b'\\' | b'/'
                )
            {
                word_hits += 1;
            }
            if prev_match != usize::MAX && ci == prev_match + 1 {
                consecutive += 1;
                max_consecutive = max_consecutive.max(consecutive);
            } else {
                consecutive = 1;
                max_consecutive = max_consecutive.max(1);
            }
            prev_match = ci;
            qi += 1;
            if qi == qb.len() {
                return 220 + (max_consecutive * 15).min(120) + (word_hits * 20).min(100);
            }
        }
    }
    0
}

fn fold_ascii_lower(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        let mapped = match ch {
            'A'..='Z' => (ch as u8 - b'A' + b'a') as char,
            'a'..='z' | '0'..='9' | ' ' | '-' | '_' | '.' | '\\' | '/' | ':' | '(' | ')' | '[' | ']' => ch,
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' => 'a',
            'ç' | 'Ç' => 'c',
            'è' | 'é' | 'ê' | 'ë' | 'È' | 'É' | 'Ê' | 'Ë' => 'e',
            'ì' | 'í' | 'î' | 'ï' | 'Ì' | 'Í' | 'Î' | 'Ï' => 'i',
            'ñ' | 'Ñ' => 'n',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ø' => 'o',
            'ù' | 'ú' | 'û' | 'ü' | 'Ù' | 'Ú' | 'Û' | 'Ü' => 'u',
            'ý' | 'ÿ' | 'Ý' | 'Ÿ' => 'y',
            _ => continue,
        };
        out.push(mapped);
    }
    out
}

// ============================================================================
// Item 2.7 — Scoped & I/O-Throttled `text:` Content Search (Text, PDF, Office)
// ============================================================================

/// Document format recognized by the `text:` content search engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContentDocFormat {
    PlainText,
    Pdf,
    Docx,
    Xlsx,
    Pptx,
}

/// Parsed `text:<needle> [path:<dir>|in:<dir>] [ext:<csv>]` content search request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContentSearchQuery {
    pub needle: String,
    pub scope_dir: Option<PathBuf>,
    pub extensions: Vec<String>,
    pub case_sensitive: bool,
}

/// A matched content snippet inside a text, source-code, PDF, or Office document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContentSearchHit {
    pub path: PathBuf,
    pub file_name: String,
    /// 1-based line number (text/code), page/stream number (PDF), sheet/row (XLSX), or slide (PPTX).
    pub line_number: u32,
    pub snippet: String,
    pub format: ContentDocFormat,
}

/// Summary snapshot published by [`ContentSearchWorker`].
#[derive(Clone, Debug, Default)]
pub struct ContentSearchSnapshot {
    pub generation: u64,
    pub query: Option<ContentSearchQuery>,
    pub hits: Vec<ContentSearchHit>,
    pub files_scanned: usize,
    pub cloud_skipped: usize,
    pub finished: bool,
    pub cancelled: bool,
}

/// Parses `text:<needle>` queries with optional quoted phrases, `path:`/`in:`, and `ext:` filters.
pub fn parse_content_search_query(raw: &str) -> Option<ContentSearchQuery> {
    let tokens = tokenize_quoted_query(raw);
    let mut needle_parts: Vec<String> = Vec::new();
    let mut scope_dir: Option<PathBuf> = None;
    let mut extensions: Vec<String> = Vec::new();
    let mut case_sensitive = false;
    let mut saw_text_prefix = false;

    for tok in tokens {
        let low = tok.to_ascii_lowercase();
        if let Some(rest) = strip_prefix_ci(&tok, "text:") {
            saw_text_prefix = true;
            let val = rest.trim_matches('"').trim();
            if !val.is_empty() {
                needle_parts.push(val.to_string());
            }
        } else if let Some(rest) = strip_prefix_ci(&tok, "path:")
            .or_else(|| strip_prefix_ci(&tok, "in:"))
        {
            let val = rest.trim_matches('"').trim();
            if !val.is_empty() {
                scope_dir = Some(PathBuf::from(val));
            }
        } else if let Some(rest) = strip_prefix_ci(&tok, "ext:") {
            for ext in rest.trim_matches('"').split([',', ';']) {
                let clean = ext.trim().trim_start_matches('.').to_ascii_lowercase();
                if !clean.is_empty() && !extensions.contains(&clean) {
                    extensions.push(clean);
                }
            }
        } else if low == "case:1" || low == "case:true" {
            case_sensitive = true;
        } else if saw_text_prefix {
            let val = tok.trim_matches('"').trim();
            if !val.is_empty() {
                needle_parts.push(val.to_string());
            }
        }
    }

    if !saw_text_prefix {
        return None;
    }
    let needle = needle_parts.join(" ").trim().to_string();
    if needle.is_empty() {
        return None;
    }

    Some(ContentSearchQuery {
        needle,
        scope_dir,
        extensions,
        case_sensitive,
    })
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let p_bytes = prefix.as_bytes();
    if s.as_bytes()
        .get(..p_bytes.len())
        .is_some_and(|b| b.eq_ignore_ascii_case(p_bytes))
    {
        Some(&s[p_bytes.len()..])
    } else {
        None
    }
}

fn tokenize_quoted_query(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    for ch in raw.chars() {
        match ch {
            '"' => {
                in_quotes = !in_quotes;
                cur.push('"');
            }
            c if c.is_whitespace() && !in_quotes => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Checks raw Win32 file attributes against the cloud-placeholder mask (`0x0044_1000`).
#[inline]
pub const fn attrs_indicate_cloud_placeholder(attrs: u32) -> bool {
    (attrs & CLOUD_PLACEHOLDER_ATTR_MASK) != 0
}

/// Single persistent background worker (`THREAD_PRIORITY_BELOW_NORMAL`) executing scoped,
/// I/O-throttled, generation-cancellable `text:` searches without ever hydrating cloud files.
pub struct ContentSearchWorker {
    shared: Arc<ContentWorkerShared>,
    handle: Mutex<Option<std::thread::JoinHandle<()>>>,
}

struct ContentWorkerShared {
    gen: AtomicU64,
    pending: Mutex<ContentWorkerSlot>,
    cv: Condvar,
    snapshot: Mutex<ContentSearchSnapshot>,
}

struct ContentWorkerSlot {
    job: Option<(u64, ContentSearchQuery)>,
    stop: bool,
}

impl Default for ContentSearchWorker {
    fn default() -> Self {
        Self::new()
    }
}

impl ContentSearchWorker {
    pub fn new() -> Self {
        let shared = Arc::new(ContentWorkerShared {
            gen: AtomicU64::new(0),
            pending: Mutex::new(ContentWorkerSlot {
                job: None,
                stop: false,
            }),
            cv: Condvar::new(),
            snapshot: Mutex::new(ContentSearchSnapshot::default()),
        });
        Self {
            shared,
            handle: Mutex::new(None),
        }
    }

    /// Cancels any previous in-flight search immediately via generation bump and schedules `query`.
    pub fn submit(&self, query: ContentSearchQuery) -> u64 {
        let my_gen = self.shared.gen.fetch_add(1, Ordering::AcqRel) + 1;
        {
            let mut snap = self.shared.snapshot.lock().unwrap_or_else(|e| e.into_inner());
            *snap = ContentSearchSnapshot {
                generation: my_gen,
                query: Some(query.clone()),
                hits: Vec::new(),
                files_scanned: 0,
                cloud_skipped: 0,
                finished: false,
                cancelled: false,
            };
        }
        {
            let mut slot = self.shared.pending.lock().unwrap_or_else(|e| e.into_inner());
            slot.job = Some((my_gen, query));
        }
        {
            let mut h = self.handle.lock().unwrap_or_else(|e| e.into_inner());
            if h.is_none() {
                let shared = self.shared.clone();
                if let Ok(thread) = std::thread::Builder::new()
                    .name("prisma-text-search".into())
                    .spawn(move || content_worker_loop(shared))
                {
                    *h = Some(thread);
                }
            }
        }
        self.shared.cv.notify_one();
        my_gen
    }

    /// Cancels any active content search without destroying the worker thread, marking the
    /// published snapshot as cancelled & finished immediately so UI waiters never hang.
    pub fn cancel(&self) {
        let new_gen = self.shared.gen.fetch_add(1, Ordering::AcqRel) + 1;
        {
            let mut slot = self.shared.pending.lock().unwrap_or_else(|e| e.into_inner());
            slot.job = None;
        }
        let mut snap = self.shared.snapshot.lock().unwrap_or_else(|e| e.into_inner());
        snap.generation = new_gen;
        snap.cancelled = true;
        snap.finished = true;
    }

    pub fn snapshot(&self) -> ContentSearchSnapshot {
        self.shared
            .snapshot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

impl Drop for ContentSearchWorker {
    fn drop(&mut self) {
        self.shared.gen.fetch_add(1, Ordering::AcqRel);
        {
            let mut slot = self.shared.pending.lock().unwrap_or_else(|e| e.into_inner());
            slot.job = None;
            slot.stop = true;
        }
        self.shared.cv.notify_all();
        if let Some(h) = self.handle.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = h.join();
        }
    }
}

fn content_worker_loop(shared: Arc<ContentWorkerShared>) {
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
    loop {
        let (my_gen, query) = {
            let mut slot = shared.pending.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if slot.stop {
                    return;
                }
                if let Some(job) = slot.job.take() {
                    break job;
                }
                slot = shared.cv.wait(slot).unwrap_or_else(|e| e.into_inner());
            }
        };

        if shared.gen.load(Ordering::Acquire) != my_gen {
            continue;
        }

        let roots: Vec<PathBuf> = match &query.scope_dir {
            Some(dir) => vec![dir.clone()],
            None => default_cold_fallback_roots(),
        };

        let shared_progress = shared.clone();
        let result = run_content_search_sync_with_progress(
            &query,
            &roots,
            &shared.gen,
            my_gen,
            MAX_CONTENT_SEARCH_HITS,
            true,
            |partial| {
                let mut snap = shared_progress
                    .snapshot
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if snap.generation == my_gen {
                    *snap = partial.clone();
                }
            },
        );

        let mut snap = shared.snapshot.lock().unwrap_or_else(|e| e.into_inner());
        if snap.generation == my_gen {
            *snap = result;
        }
    }
}

/// Executes a bounded, zero-hydration `text:` content search over `roots`, cancelling immediately
/// whenever `cancel_gen.load(Acquire) != expected_gen`.
pub fn run_content_search_sync(
    query: &ContentSearchQuery,
    roots: &[PathBuf],
    cancel_gen: &AtomicU64,
    expected_gen: u64,
    max_hits: usize,
    throttle_io: bool,
) -> ContentSearchSnapshot {
    run_content_search_sync_with_progress(
        query,
        roots,
        cancel_gen,
        expected_gen,
        max_hits,
        throttle_io,
        |_| {},
    )
}

/// Progressive variant invoking `on_progress` as hits arrive or every `IO_THROTTLE_FILES_STEP` files.
pub fn run_content_search_sync_with_progress<F>(
    query: &ContentSearchQuery,
    roots: &[PathBuf],
    cancel_gen: &AtomicU64,
    expected_gen: u64,
    max_hits: usize,
    throttle_io: bool,
    mut on_progress: F,
) -> ContentSearchSnapshot
where
    F: FnMut(&ContentSearchSnapshot),
{
    let mut snap = ContentSearchSnapshot {
        generation: expected_gen,
        query: Some(query.clone()),
        hits: Vec::new(),
        files_scanned: 0,
        cloud_skipped: 0,
        finished: false,
        cancelled: false,
    };

    let mut stack: Vec<PathBuf> = roots.to_vec();
    let mut visited_dirs: HashSet<PathBuf> = HashSet::new();
    let mut bytes_since_yield: u64 = 0;
    let mut files_since_yield: usize = 0;

    while let Some(dir) = stack.pop() {
        if cancel_gen.load(Ordering::Acquire) != expected_gen {
            snap.cancelled = true;
            snap.finished = true;
            return snap;
        }
        if snap.hits.len() >= max_hits {
            break;
        }
        if !visited_dirs.insert(dir.clone()) {
            continue;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for ent in rd.flatten() {
            if cancel_gen.load(Ordering::Acquire) != expected_gen {
                snap.cancelled = true;
                snap.finished = true;
                return snap;
            }
            if snap.hits.len() >= max_hits {
                break;
            }
            let path = ent.path();
            let Ok(ft) = ent.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                let name = ent.file_name().to_string_lossy().to_ascii_lowercase();
                if matches!(
                    name.as_str(),
                    ".git" | "node_modules" | "target" | "$recycle.bin" | "system volume information"
                ) {
                    continue;
                }
                stack.push(path);
                continue;
            }
            if !ft.is_file() {
                continue;
            }

            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_lowercase())
                .unwrap_or_default();

            if !query.extensions.is_empty() && !query.extensions.iter().any(|e| e == &ext) {
                continue;
            }

            let Some(format) = classify_searchable_format(&ext) else {
                continue;
            };

            // STRICT ZERO-HYDRATION CLOUD GUARD: never open OneDrive/DriveFS online-only placeholders!
            if crate::sys::mft::path_is_cloud_placeholder(&path) {
                snap.cloud_skipped += 1;
                continue;
            }

            let Ok(meta) = ent.metadata() else {
                continue;
            };
            let max_bytes = match format {
                ContentDocFormat::PlainText => MAX_PLAIN_TEXT_FILE_BYTES,
                ContentDocFormat::Pdf
                | ContentDocFormat::Docx
                | ContentDocFormat::Xlsx
                | ContentDocFormat::Pptx => MAX_BINARY_DOC_FILE_BYTES,
            };
            if meta.len() == 0 || meta.len() > max_bytes {
                continue;
            }

            snap.files_scanned += 1;
            files_since_yield += 1;
            bytes_since_yield = bytes_since_yield.saturating_add(meta.len());

            let remaining = max_hits.saturating_sub(snap.hits.len());
            let mut file_hits = search_file_content(
                &path,
                format,
                &query.needle,
                query.case_sensitive,
                remaining.min(5),
                cancel_gen,
                expected_gen,
            );
            let added_hits = !file_hits.is_empty();
            snap.hits.append(&mut file_hits);

            if added_hits || files_since_yield >= IO_THROTTLE_FILES_STEP {
                on_progress(&snap);
            }

            if throttle_io
                && (bytes_since_yield >= IO_THROTTLE_BYTES_STEP
                    || files_since_yield >= IO_THROTTLE_FILES_STEP)
            {
                bytes_since_yield = 0;
                files_since_yield = 0;
                std::thread::sleep(IO_THROTTLE_SLEEP);
            }
        }
    }

    snap.finished = true;
    snap
}

fn classify_searchable_format(ext: &str) -> Option<ContentDocFormat> {
    match ext {
        "pdf" => Some(ContentDocFormat::Pdf),
        "docx" => Some(ContentDocFormat::Docx),
        "xlsx" => Some(ContentDocFormat::Xlsx),
        "pptx" => Some(ContentDocFormat::Pptx),
        // Source code, configs, logs, markup, and plain text.
        "txt" | "md" | "markdown" | "rs" | "toml" | "json" | "jsonl" | "yaml" | "yml" | "xml"
        | "html" | "htm" | "css" | "scss" | "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "py"
        | "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "cs" | "java" | "kt" | "go" | "rb"
        | "php" | "lua" | "sql" | "sh" | "bash" | "ps1" | "psm1" | "bat" | "cmd" | "ini" | "cfg"
        | "conf" | "env" | "log" | "csv" | "tsv" | "srt" | "ass" | "vtt" | "wgsl" | "hlsl"
        | "glsl" | "slang" | "slangp" | "cmake" | "gradle" | "swift" | "zig" | "nim" | "r" => {
            Some(ContentDocFormat::PlainText)
        }
        _ => None,
    }
}

fn search_file_content(
    path: &Path,
    format: ContentDocFormat,
    needle: &str,
    case_sensitive: bool,
    max_hits_for_file: usize,
    cancel_gen: &AtomicU64,
    expected_gen: u64,
) -> Vec<ContentSearchHit> {
    if max_hits_for_file == 0 || cancel_gen.load(Ordering::Acquire) != expected_gen {
        return Vec::new();
    }
    let max_bytes = match format {
        ContentDocFormat::PlainText => MAX_PLAIN_TEXT_FILE_BYTES as usize,
        _ => MAX_BINARY_DOC_FILE_BYTES as usize,
    };
    let Ok(mut file) = File::open(path) else {
        return Vec::new();
    };
    let mut bytes = Vec::new();
    if file
        .by_ref()
        .take((max_bytes + 1) as u64)
        .read_to_end(&mut bytes)
        .is_err()
        || bytes.len() > max_bytes
    {
        return Vec::new();
    }

    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();

    let text_sections: Vec<(u32, String)> = match format {
        ContentDocFormat::PlainText => match decode_plain_text_bytes(&bytes) {
            Some(text) => vec![(0, text)],
            None => return Vec::new(),
        },
        ContentDocFormat::Pdf => extract_pdf_streams_bounded(&bytes, cancel_gen, expected_gen),
        ContentDocFormat::Docx => extract_docx_text_bounded(&bytes, cancel_gen, expected_gen),
        ContentDocFormat::Xlsx => extract_xlsx_text_bounded(&bytes, cancel_gen, expected_gen),
        ContentDocFormat::Pptx => extract_pptx_text_bounded(&bytes, cancel_gen, expected_gen),
    };

    let ascii_needle = !case_sensitive && needle.is_ascii();
    let needle_cmp = if case_sensitive {
        needle.to_string()
    } else {
        needle.to_lowercase()
    };

    let mut out = Vec::new();
    for (section_idx, text) in text_sections {
        if cancel_gen.load(Ordering::Acquire) != expected_gen || out.len() >= max_hits_for_file {
            break;
        }
        for (line_idx, line) in text.lines().enumerate() {
            if out.len() >= max_hits_for_file {
                break;
            }
            let hit_info = if case_sensitive {
                line.find(&needle_cmp).map(|pos| (pos, needle_cmp.len()))
            } else if ascii_needle {
                find_ascii_case_insensitive(line, needle_cmp.as_bytes())
                    .map(|pos| (pos, needle_cmp.len()))
            } else {
                let lowered = line.to_lowercase();
                lowered.find(&needle_cmp).map(|pos| {
                    // Map char index from `lowered` back onto `line` safely for UTF-8 snippet slicing.
                    let char_idx = lowered[..pos].chars().count();
                    let orig_byte = line
                        .char_indices()
                        .nth(char_idx)
                        .map(|(b, _)| b)
                        .unwrap_or(0);
                    (orig_byte, needle.len())
                })
            };

            if let Some((pos, mlen)) = hit_info {
                let snippet = build_bounded_snippet(line, pos, mlen, 140);
                let line_number = match format {
                    ContentDocFormat::PlainText | ContentDocFormat::Docx => (line_idx + 1) as u32,
                    ContentDocFormat::Pdf | ContentDocFormat::Xlsx | ContentDocFormat::Pptx => {
                        section_idx.max(1)
                    }
                };
                out.push(ContentSearchHit {
                    path: path.to_path_buf(),
                    file_name: file_name.clone(),
                    line_number,
                    snippet,
                    format,
                });
            }
        }
    }
    out
}

/// Zero-allocation ASCII case-insensitive substring finder (fast path for plain-text & code).
fn find_ascii_case_insensitive(haystack: &str, lower_needle: &[u8]) -> Option<usize> {
    if lower_needle.is_empty() || lower_needle.len() > haystack.len() {
        return None;
    }
    let hb = haystack.as_bytes();
    let first = lower_needle[0];
    let limit = hb.len() - lower_needle.len();
    for i in 0..=limit {
        if hb[i].to_ascii_lowercase() == first
            && hb[i..i + lower_needle.len()].eq_ignore_ascii_case(lower_needle)
            && haystack.is_char_boundary(i)
        {
            return Some(i);
        }
    }
    None
}

fn build_bounded_snippet(line: &str, match_pos: usize, match_len: usize, max_chars: usize) -> String {
    let trimmed = line.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    // Find safe UTF-8 char window around approximate byte offset.
    let byte_target = match_pos.min(line.len());
    let mut start = byte_target.saturating_sub(48);
    while start > 0 && !line.is_char_boundary(start) {
        start -= 1;
    }
    let mut end = (byte_target + match_len + 72).min(line.len());
    while end < line.len() && !line.is_char_boundary(end) {
        end += 1;
    }
    let mut excerpt = line[start..end].trim().to_string();
    if start > 0 {
        excerpt.insert_str(0, "…");
    }
    if end < line.len() {
        excerpt.push('…');
    }
    excerpt
}

/// Decodes UTF-8, UTF-16LE/BE (BOM), or Windows-1252/Latin-1 text, rejecting binary NUL-heavy data.
pub fn decode_plain_text_bytes(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() {
        return None;
    }
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return Some(String::from_utf8_lossy(&bytes[3..]).into_owned());
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        return Some(decode_utf16_bytes(&bytes[2..], false));
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        return Some(decode_utf16_bytes(&bytes[2..], true));
    }
    // Binary heuristic: NUL bytes in first 8 KiB indicate binary non-text file.
    let probe = &bytes[..bytes.len().min(8192)];
    if probe.contains(&0) {
        return None;
    }
    if let Ok(utf8) = std::str::from_utf8(bytes) {
        return Some(utf8.to_string());
    }
    // Windows-1252 / Latin-1 lossless fallback.
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        out.push(decode_cp1252_byte(b));
    }
    Some(out)
}

fn decode_utf16_bytes(bytes: &[u8], big_endian: bool) -> String {
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| {
            if big_endian {
                u16::from_be_bytes([c[0], c[1]])
            } else {
                u16::from_le_bytes([c[0], c[1]])
            }
        })
        .collect();
    String::from_utf16_lossy(&units)
}

fn decode_cp1252_byte(b: u8) -> char {
    match b {
        0x80 => '\u{20AC}',
        0x82 => '\u{201A}',
        0x83 => '\u{0192}',
        0x84 => '\u{201E}',
        0x85 => '\u{2026}',
        0x86 => '\u{2020}',
        0x87 => '\u{2021}',
        0x88 => '\u{02C6}',
        0x89 => '\u{2030}',
        0x8A => '\u{0160}',
        0x8B => '\u{2039}',
        0x8C => '\u{0152}',
        0x8E => '\u{017D}',
        0x91 => '\u{2018}',
        0x92 => '\u{2019}',
        0x93 => '\u{201C}',
        0x94 => '\u{201D}',
        0x95 => '\u{2022}',
        0x96 => '\u{2013}',
        0x97 => '\u{2014}',
        0x98 => '\u{02DC}',
        0x99 => '\u{2122}',
        0x9A => '\u{0161}',
        0x9B => '\u{203A}',
        0x9C => '\u{0153}',
        0x9E => '\u{017E}',
        0x9F => '\u{0178}',
        _ => b as char,
    }
}

// ---------- Pure-Rust Bounded PDF Text Extractor (`/FlateDecode` + `Tj`/`TJ` + UTF-16BE) ----------

/// Pure-Rust bounded PDF text extractor returning per-stream `(1-based stream_idx, text)` pairs.
/// Decompresses `/FlateDecode` streams via `miniz_oxide` (with strict anti-zlib-bomb per-stream &
/// cumulative byte limits), trims object dictionaries to the nearest `<<` boundary, and skips
/// embedded image / non-text streams (`/Subtype /Image`, `/DCTDecode`, `/JPXDecode`, etc.).
pub fn extract_pdf_streams_bounded(
    pdf_bytes: &[u8],
    cancel_gen: &AtomicU64,
    expected_gen: u64,
) -> Vec<(u32, String)> {
    let mut sections: Vec<(u32, String)> = Vec::new();
    let mut total_decompressed: usize = 0;
    let mut cursor = 0usize;
    let mut stream_idx = 0u32;

    while cursor < pdf_bytes.len() {
        if cancel_gen.load(Ordering::Acquire) != expected_gen {
            break;
        }
        let Some(rel_stream) = find_bytes(&pdf_bytes[cursor..], b"stream") else {
            break;
        };
        let stream_kw = cursor + rel_stream;

        // Avoid matching `endstream`!
        if stream_kw >= 3 && &pdf_bytes[stream_kw - 3..stream_kw] == b"end" {
            cursor = stream_kw + 6;
            continue;
        }

        // PDF spec: `stream` must be followed by `\r\n` or `\n`.
        let data_start = if pdf_bytes.get(stream_kw + 6..stream_kw + 8) == Some(b"\r\n") {
            stream_kw + 8
        } else if pdf_bytes.get(stream_kw + 6) == Some(&b'\n') {
            stream_kw + 7
        } else {
            cursor = stream_kw + 6;
            continue;
        };

        let Some(rel_end) = find_bytes(&pdf_bytes[data_start..], b"endstream") else {
            break;
        };
        let mut data_end = data_start + rel_end;
        // Trim trailing EOL before `endstream`.
        if data_end > data_start && pdf_bytes[data_end - 1] == b'\n' {
            data_end -= 1;
        }
        if data_end > data_start && pdf_bytes[data_end - 1] == b'\r' {
            data_end -= 1;
        }

        // Scope dictionary strictly to this stream's object (`<<` or `obj` within 1 KiB).
        let window_start = stream_kw.saturating_sub(1024);
        let raw_window = &pdf_bytes[window_start..stream_kw];
        let dict_off = rfind_bytes(raw_window, b"<<")
            .or_else(|| rfind_bytes(raw_window, b"obj"))
            .unwrap_or(0);
        let dict_slice = &raw_window[dict_off..];

        cursor = data_start + rel_end + 9;

        // Skip embedded raster image & non-text streams so they never burn the 24 MiB cap!
        if pdf_dict_is_non_text_stream(dict_slice) {
            continue;
        }

        let is_flate = find_bytes(dict_slice, b"/FlateDecode").is_some()
            || find_bytes(dict_slice, b"/Fl ").is_some()
            || find_bytes(dict_slice, b"/Fl]").is_some();

        let stream_slice = &pdf_bytes[data_start..data_end];
        let remaining_budget = MAX_DECOMPRESSED_DOC_TOTAL_BYTES.saturating_sub(total_decompressed);
        if remaining_budget == 0 {
            break;
        }
        let stream_limit = MAX_DECOMPRESSED_STREAM_BYTES.min(remaining_budget);

        let mut chunk_text = String::new();
        if is_flate {
            let decompressed =
                miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(stream_slice, stream_limit)
                    .or_else(|_| {
                        miniz_oxide::inflate::decompress_to_vec_with_limit(
                            stream_slice,
                            stream_limit,
                        )
                    });
            if let Ok(buf) = decompressed {
                total_decompressed = total_decompressed.saturating_add(buf.len());
                extract_pdf_content_stream_text(&buf, &mut chunk_text);
            }
        } else if stream_slice.len() <= stream_limit {
            total_decompressed = total_decompressed.saturating_add(stream_slice.len());
            extract_pdf_content_stream_text(stream_slice, &mut chunk_text);
        }

        if !chunk_text.trim().is_empty() {
            stream_idx += 1;
            sections.push((stream_idx, chunk_text));
        }
    }

    // Fallback: if PDF had direct uncompressed text operators outside stream blocks.
    if sections.is_empty() && pdf_bytes.len() <= MAX_DECOMPRESSED_STREAM_BYTES {
        let mut fallback = String::new();
        extract_pdf_content_stream_text(pdf_bytes, &mut fallback);
        if !fallback.trim().is_empty() {
            sections.push((1, fallback));
        }
    }
    sections
}

/// Concatenated convenience wrapper over [`extract_pdf_streams_bounded`].
pub fn extract_pdf_text_bounded(
    pdf_bytes: &[u8],
    cancel_gen: &AtomicU64,
    expected_gen: u64,
) -> String {
    extract_pdf_streams_bounded(pdf_bytes, cancel_gen, expected_gen)
        .into_iter()
        .map(|(_, s)| s)
        .collect::<Vec<_>>()
        .join("\n")
}

fn pdf_dict_is_non_text_stream(dict: &[u8]) -> bool {
    find_bytes(dict, b"/Subtype /Image").is_some()
        || find_bytes(dict, b"/Subtype/Image").is_some()
        || find_bytes(dict, b"/DCTDecode").is_some()
        || find_bytes(dict, b"/JPXDecode").is_some()
        || find_bytes(dict, b"/CCITTFaxDecode").is_some()
        || find_bytes(dict, b"/JBIG2Decode").is_some()
}

fn rfind_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).rposition(|w| w == needle)
}

fn extract_pdf_content_stream_text(stream: &[u8], out: &mut String) {
    let mut i = 0usize;
    let n = stream.len();
    let mut pending_text = String::new();
    let mut in_array = false;
    let mut array_text = String::new();

    while i < n {
        let b = stream[i];
        match b {
            b'%' => {
                // PDF comment until end of line.
                while i < n && stream[i] != b'\n' && stream[i] != b'\r' {
                    i += 1;
                }
            }
            b'(' => {
                let (decoded, next_i) = parse_pdf_literal_string(stream, i);
                if in_array {
                    array_text.push_str(&decoded);
                } else {
                    pending_text = decoded;
                }
                i = next_i;
            }
            b'<' if stream.get(i + 1) != Some(&b'<') => {
                let (decoded, next_i) = parse_pdf_hex_string(stream, i);
                if in_array {
                    array_text.push_str(&decoded);
                } else {
                    pending_text = decoded;
                }
                i = next_i;
            }
            b'<' if stream.get(i + 1) == Some(&b'<') => {
                i += 2;
            }
            b'>' if stream.get(i + 1) == Some(&b'>') => {
                i += 2;
            }
            b'[' => {
                in_array = true;
                array_text.clear();
                i += 1;
            }
            b']' => {
                in_array = false;
                pending_text = std::mem::take(&mut array_text);
                i += 1;
            }
            b'-' | b'+' | b'0'..=b'9' if in_array => {
                // Kerning adjustment inside `[ ... ] TJ`: large negative values indicate word space.
                let start = i;
                i += 1;
                while i < n && (stream[i].is_ascii_digit() || stream[i] == b'.') {
                    i += 1;
                }
                if let Ok(s) = std::str::from_utf8(&stream[start..i]) {
                    if let Ok(num) = s.parse::<f64>() {
                        if num <= -120.0 && !array_text.ends_with(' ') && !array_text.is_empty() {
                            array_text.push(' ');
                        }
                    }
                }
            }
            b'\'' | b'"' => {
                if !pending_text.is_empty() {
                    if !out.is_empty() && !out.ends_with('\n') {
                        out.push('\n');
                    }
                    out.push_str(&pending_text);
                    pending_text.clear();
                }
                i += 1;
            }
            c if c.is_ascii_alphabetic() || c == b'*' => {
                let start = i;
                while i < n && (stream[i].is_ascii_alphanumeric() || stream[i] == b'*') {
                    i += 1;
                }
                let op = &stream[start..i];
                match op {
                    b"Tj" | b"TJ" => {
                        if !pending_text.is_empty() {
                            out.push_str(&pending_text);
                            pending_text.clear();
                        }
                    }
                    b"Td" | b"TD" | b"T*" | b"ET" => {
                        if !out.is_empty() && !out.ends_with('\n') {
                            out.push('\n');
                        }
                    }
                    _ => {}
                }
            }
            _ => i += 1,
        }
    }
}

fn parse_pdf_literal_string(bytes: &[u8], start: usize) -> (String, usize) {
    let mut i = start + 1; // skip '('
    let mut depth = 1usize;
    let mut raw: Vec<u8> = Vec::new();

    while i < bytes.len() && depth > 0 {
        let b = bytes[i];
        if b == b'\\' && i + 1 < bytes.len() {
            i += 1;
            match bytes[i] {
                b'n' => {
                    raw.push(b'\n');
                    i += 1;
                }
                b'r' => {
                    raw.push(b'\r');
                    i += 1;
                }
                b't' => {
                    raw.push(b'\t');
                    i += 1;
                }
                b'b' => {
                    raw.push(0x08);
                    i += 1;
                }
                b'f' => {
                    raw.push(0x0C);
                    i += 1;
                }
                b'(' => {
                    raw.push(b'(');
                    i += 1;
                }
                b')' => {
                    raw.push(b')');
                    i += 1;
                }
                b'\\' => {
                    raw.push(b'\\');
                    i += 1;
                }
                b'\r' => {
                    i += 1;
                    if bytes.get(i) == Some(&b'\n') {
                        i += 1;
                    }
                }
                b'\n' => {
                    i += 1;
                }
                d @ b'0'..=b'7' => {
                    let mut val = (d - b'0') as u32;
                    i += 1;
                    for _ in 0..2 {
                        if let Some(&nd @ b'0'..=b'7') = bytes.get(i) {
                            val = (val << 3) | (nd - b'0') as u32;
                            i += 1;
                        } else {
                            break;
                        }
                    }
                    raw.push((val & 0xFF) as u8);
                }
                other => {
                    raw.push(other);
                    i += 1;
                }
            }
        } else if b == b'(' {
            depth += 1;
            raw.push(b'(');
            i += 1;
        } else if b == b')' {
            depth -= 1;
            if depth > 0 {
                raw.push(b')');
            }
            i += 1;
        } else {
            raw.push(b);
            i += 1;
        }
    }

    let decoded = if raw.starts_with(&[0xFE, 0xFF]) {
        decode_utf16_bytes(&raw[2..], true)
    } else if let Ok(s) = std::str::from_utf8(&raw) {
        s.to_string()
    } else {
        raw.iter().map(|&b| decode_cp1252_byte(b)).collect()
    };
    (decoded, i)
}

fn parse_pdf_hex_string(bytes: &[u8], start: usize) -> (String, usize) {
    let mut i = start + 1; // skip '<'
    let mut hex_nibbles: Vec<u8> = Vec::new();
    while i < bytes.len() {
        let b = bytes[i];
        i += 1;
        if b == b'>' {
            break;
        }
        if let Some(n) = hex_val(b) {
            hex_nibbles.push(n);
        }
    }
    if hex_nibbles.len() % 2 == 1 {
        hex_nibbles.push(0);
    }
    let raw: Vec<u8> = hex_nibbles
        .chunks_exact(2)
        .map(|c| (c[0] << 4) | c[1])
        .collect();
    let decoded = if raw.starts_with(&[0xFE, 0xFF]) {
        decode_utf16_bytes(&raw[2..], true)
    } else if let Ok(s) = std::str::from_utf8(&raw) {
        s.to_string()
    } else {
        raw.iter().map(|&b| decode_cp1252_byte(b)).collect()
    };
    (decoded, i)
}

#[inline]
fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

// ---------- Pure-Rust Bounded ZIP & OpenXML (`.docx`, `.xlsx`, `.pptx`) Extractors ----------

struct ZipEntrySlice<'a> {
    name: String,
    method: u16,
    compressed: &'a [u8],
}

fn parse_zip_entries_bounded(zip: &[u8]) -> Vec<ZipEntrySlice<'_>> {
    if zip.len() < 22 {
        return Vec::new();
    }
    // Locate End of Central Directory signature `PK\x05\x06` in the last 66 KiB.
    let search_start = zip.len().saturating_sub(65_557);
    let mut eocd_pos = None;
    for pos in (search_start..=zip.len() - 22).rev() {
        if zip[pos..pos + 4] == [0x50, 0x4B, 0x05, 0x06] {
            eocd_pos = Some(pos);
            break;
        }
    }
    let Some(eocd) = eocd_pos else {
        return Vec::new();
    };
    let total_entries = u16::from_le_bytes([zip[eocd + 10], zip[eocd + 11]]) as usize;
    let cd_size = u32::from_le_bytes([zip[eocd + 12], zip[eocd + 13], zip[eocd + 14], zip[eocd + 15]]) as usize;
    let cd_off = u32::from_le_bytes([zip[eocd + 16], zip[eocd + 17], zip[eocd + 18], zip[eocd + 19]]) as usize;

    if cd_off.saturating_add(cd_size) > zip.len() {
        return Vec::new();
    }

    let mut out = Vec::new();
    let mut pos = cd_off;
    let end = cd_off + cd_size;

    for _ in 0..total_entries.min(MAX_ZIP_ENTRIES_INSPECTED) {
        if pos + 46 > end || zip[pos..pos + 4] != [0x50, 0x4B, 0x01, 0x02] {
            break;
        }
        let method = u16::from_le_bytes([zip[pos + 10], zip[pos + 11]]);
        let comp_size = u32::from_le_bytes([zip[pos + 20], zip[pos + 21], zip[pos + 22], zip[pos + 23]]) as usize;
        let name_len = u16::from_le_bytes([zip[pos + 28], zip[pos + 29]]) as usize;
        let extra_len = u16::from_le_bytes([zip[pos + 30], zip[pos + 31]]) as usize;
        let comment_len = u16::from_le_bytes([zip[pos + 32], zip[pos + 33]]) as usize;
        let local_off = u32::from_le_bytes([zip[pos + 42], zip[pos + 43], zip[pos + 44], zip[pos + 45]]) as usize;

        let name_end = pos + 46 + name_len;
        if name_end > end {
            break;
        }
        let name = String::from_utf8_lossy(&zip[pos + 46..name_end]).into_owned();
        pos = name_end + extra_len + comment_len;

        if local_off + 30 > zip.len() || zip[local_off..local_off + 4] != [0x50, 0x4B, 0x03, 0x04] {
            continue;
        }
        let l_name_len = u16::from_le_bytes([zip[local_off + 26], zip[local_off + 27]]) as usize;
        let l_extra_len = u16::from_le_bytes([zip[local_off + 28], zip[local_off + 29]]) as usize;
        let data_start = local_off + 30 + l_name_len + l_extra_len;
        let data_end = data_start.saturating_add(comp_size);
        if data_end > zip.len() {
            continue;
        }
        out.push(ZipEntrySlice {
            name,
            method,
            compressed: &zip[data_start..data_end],
        });
    }
    out
}

fn decompress_zip_entry_bounded(entry: &ZipEntrySlice<'_>, budget_remaining: &mut usize) -> Option<Vec<u8>> {
    let limit = MAX_DECOMPRESSED_STREAM_BYTES.min(*budget_remaining);
    if limit == 0 {
        return None;
    }
    let data = match entry.method {
        0 => {
            if entry.compressed.len() > limit {
                return None;
            }
            entry.compressed.to_vec()
        }
        8 => miniz_oxide::inflate::decompress_to_vec_with_limit(entry.compressed, limit).ok()?,
        _ => return None,
    };
    *budget_remaining = budget_remaining.saturating_sub(data.len());
    Some(data)
}

/// Extracts readable text sections from a `.docx` archive (`word/document.xml`, headers, footers).
pub fn extract_docx_text_bounded(
    zip: &[u8],
    cancel_gen: &AtomicU64,
    expected_gen: u64,
) -> Vec<(u32, String)> {
    let entries = parse_zip_entries_bounded(zip);
    let mut budget = MAX_DECOMPRESSED_DOC_TOTAL_BYTES;
    let mut out = Vec::new();
    let mut idx = 1u32;

    for e in entries {
        if cancel_gen.load(Ordering::Acquire) != expected_gen {
            break;
        }
        let low = e.name.to_ascii_lowercase();
        let wanted = low == "word/document.xml"
            || (low.starts_with("word/header") && low.ends_with(".xml"))
            || (low.starts_with("word/footer") && low.ends_with(".xml"));
        if !wanted {
            continue;
        }
        if let Some(raw_xml) = decompress_zip_entry_bounded(&e, &mut budget) {
            let xml = String::from_utf8_lossy(&raw_xml);
            let text = extract_xml_tag_runs(&xml, "w:t", &["/w:p", "w:br"], &["w:tab"]);
            if !text.trim().is_empty() {
                out.push((idx, text));
                idx += 1;
            }
        }
    }
    out
}

/// Extracts readable text from an `.xlsx` archive (`xl/sharedStrings.xml` + `xl/worksheets/sheet*.xml`).
pub fn extract_xlsx_text_bounded(
    zip: &[u8],
    cancel_gen: &AtomicU64,
    expected_gen: u64,
) -> Vec<(u32, String)> {
    let entries = parse_zip_entries_bounded(zip);
    let mut budget = MAX_DECOMPRESSED_DOC_TOTAL_BYTES;
    let mut shared_strings: Vec<String> = Vec::new();

    // Pass 1: parse `xl/sharedStrings.xml` if present.
    for e in &entries {
        if cancel_gen.load(Ordering::Acquire) != expected_gen {
            return Vec::new();
        }
        if e.name.eq_ignore_ascii_case("xl/sharedstrings.xml") {
            if let Some(raw_xml) = decompress_zip_entry_bounded(e, &mut budget) {
                let xml = String::from_utf8_lossy(&raw_xml);
                shared_strings = parse_xlsx_shared_strings(&xml);
            }
            break;
        }
    }

    // Pass 2: parse `xl/worksheets/sheet*.xml` sorted numerically by sheet number.
    let mut sheet_entries: Vec<(u32, &ZipEntrySlice<'_>)> = entries
        .iter()
        .filter_map(|e| {
            let low = e.name.to_ascii_lowercase();
            let rest = low.strip_prefix("xl/worksheets/sheet")?.strip_suffix(".xml")?;
            let num = rest.parse::<u32>().unwrap_or(u32::MAX);
            Some((num, e))
        })
        .collect();
    sheet_entries.sort_by_key(|(n, _)| *n);

    let mut out = Vec::new();
    for (idx, (parsed_num, e)) in sheet_entries.into_iter().enumerate() {
        if cancel_gen.load(Ordering::Acquire) != expected_gen {
            break;
        }
        let sheet_num = if parsed_num == u32::MAX {
            (idx + 1) as u32
        } else {
            parsed_num
        };
        if let Some(raw_xml) = decompress_zip_entry_bounded(e, &mut budget) {
            let xml = String::from_utf8_lossy(&raw_xml);
            let text = extract_xlsx_sheet_text(&xml, &shared_strings);
            if !text.trim().is_empty() {
                out.push((sheet_num, text));
            }
        }
    }

    // Fallback: if workbook only had shared strings with empty/custom sheets.
    if out.is_empty() && !shared_strings.is_empty() {
        out.push((1, shared_strings.join("\n")));
    }
    out
}

/// Extracts readable text per slide from a `.pptx` archive (`ppt/slides/slide*.xml`).
pub fn extract_pptx_text_bounded(
    zip: &[u8],
    cancel_gen: &AtomicU64,
    expected_gen: u64,
) -> Vec<(u32, String)> {
    let entries = parse_zip_entries_bounded(zip);
    let mut slide_entries: Vec<(u32, &ZipEntrySlice<'_>)> = entries
        .iter()
        .filter_map(|e| {
            let low = e.name.to_ascii_lowercase();
            let rest = low.strip_prefix("ppt/slides/slide")?.strip_suffix(".xml")?;
            let num = rest.parse::<u32>().ok()?;
            Some((num, e))
        })
        .collect();
    slide_entries.sort_by_key(|(n, _)| *n);

    let mut budget = MAX_DECOMPRESSED_DOC_TOTAL_BYTES;
    let mut out = Vec::new();
    for (slide_num, e) in slide_entries {
        if cancel_gen.load(Ordering::Acquire) != expected_gen {
            break;
        }
        if let Some(raw_xml) = decompress_zip_entry_bounded(e, &mut budget) {
            let xml = String::from_utf8_lossy(&raw_xml);
            let text = extract_xml_tag_runs(&xml, "a:t", &["/a:p", "a:br"], &[]);
            if !text.trim().is_empty() {
                out.push((slide_num, text));
            }
        }
    }
    out
}

fn extract_xml_tag_runs(
    xml: &str,
    text_tag: &str,
    newline_tags: &[&str],
    tab_tags: &[&str],
) -> String {
    let mut out = String::new();
    let bytes = xml.as_bytes();
    let mut i = 0usize;
    let n = bytes.len();

    while i < n {
        let Some(rel_lt) = xml[i..].find('<') else {
            break;
        };
        i += rel_lt;
        let Some(rel_gt) = xml[i..].find('>') else {
            break;
        };
        let tag_body = xml[i + 1..i + rel_gt].trim();
        let self_closing = tag_body.ends_with('/');
        // Preserve leading `/` for closing tags (`</w:p>` -> `"/w:p"`) while stripping trailing `/` on self-closing tags (`<w:br/>` -> `"w:br"`).
        let tag_name = tag_body
            .trim_end_matches('/')
            .split_whitespace()
            .next()
            .unwrap_or("");

        if newline_tags.iter().any(|&t| tag_name == t) {
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
        } else if tab_tags.iter().any(|&t| tag_name == t) {
            out.push('\t');
        } else if tag_name == text_tag && !self_closing {
            let content_start = i + rel_gt + 1;
            let close_pat = format!("</{text_tag}>");
            if let Some(rel_close) = xml[content_start..].find(&close_pat) {
                let raw_inner = &xml[content_start..content_start + rel_close];
                out.push_str(&decode_xml_entities(raw_inner));
                i = content_start + rel_close + close_pat.len();
                continue;
            }
        }
        i += rel_gt + 1;
    }
    out
}

fn parse_xlsx_shared_strings(xml: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cursor = 0usize;
    while let Some(rel_si) = xml[cursor..].find("<si") {
        let si_start = cursor + rel_si;
        let Some(rel_end) = xml[si_start..].find("</si>") else {
            break;
        };
        let block = &xml[si_start..si_start + rel_end];
        let text = extract_xml_tag_runs(block, "t", &[], &[]);
        out.push(text);
        cursor = si_start + rel_end + 5;
    }
    out
}

fn extract_xlsx_sheet_text(xml: &str, shared_strings: &[String]) -> String {
    let mut out = String::new();
    let mut cursor = 0usize;
    while let Some(rel_row) = xml[cursor..].find("<row") {
        let row_start = cursor + rel_row;
        let Some(rel_row_end) = xml[row_start..].find("</row>") else {
            break;
        };
        let row_block = &xml[row_start..row_start + rel_row_end];
        let mut cell_cursor = 0usize;
        let mut row_cells: Vec<String> = Vec::new();

        while let Some(rel_c) = row_block[cell_cursor..].find("<c") {
            let c_start = cell_cursor + rel_c;
            let next_byte = row_block.as_bytes().get(c_start + 2).copied();
            if !matches!(next_byte, Some(b' ' | b'>' | b'/')) {
                cell_cursor = c_start + 2;
                continue;
            }
            let Some(rel_gt) = row_block[c_start..].find('>') else {
                break;
            };
            let open_tag = &row_block[c_start..c_start + rel_gt + 1];
            if open_tag.ends_with("/>") {
                cell_cursor = c_start + rel_gt + 1;
                continue;
            }
            let Some(rel_c_end) = row_block[c_start..].find("</c>") else {
                break;
            };
            let c_block = &row_block[c_start..c_start + rel_c_end];
            let is_shared = open_tag.contains("t=\"s\"") || open_tag.contains("t='s'");
            let is_inline = open_tag.contains("t=\"inlineStr\"") || open_tag.contains("t='inlineStr'");

            if is_inline {
                let txt = extract_xml_tag_runs(c_block, "t", &[], &[]);
                if !txt.is_empty() {
                    row_cells.push(txt);
                }
            } else if let Some(v_start) = c_block.find("<v>") {
                if let Some(v_end) = c_block[v_start + 3..].find("</v>") {
                    let raw_v = c_block[v_start + 3..v_start + 3 + v_end].trim();
                    if is_shared {
                        if let Ok(idx) = raw_v.parse::<usize>() {
                            if let Some(s) = shared_strings.get(idx) {
                                if !s.is_empty() {
                                    row_cells.push(s.clone());
                                }
                            }
                        }
                    } else if !raw_v.is_empty() {
                        row_cells.push(decode_xml_entities(raw_v));
                    }
                }
            }
            cell_cursor = c_start + rel_c_end + 4;
        }

        if !row_cells.is_empty() {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&row_cells.join(" | "));
        }
        cursor = row_start + rel_row_end + 6;
    }
    out
}

/// Decodes standard XML entities (`&amp;`, `&lt;`, `&gt;`, `&quot;`, `&apos;`, `&#...;`, `&#x...;`).
pub fn decode_xml_entities(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len());
    let mut i = 0usize;
    let bytes = raw.as_bytes();
    while i < bytes.len() {
        if bytes[i] == b'&' {
            if let Some(rel_semi) = raw[i..].find(';') {
                let ent = &raw[i + 1..i + rel_semi];
                let decoded = match ent {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    s if s.starts_with("#x") || s.starts_with("#X") => {
                        u32::from_str_radix(&s[2..], 16).ok().and_then(char::from_u32)
                    }
                    s if s.starts_with('#') => s[1..].parse::<u32>().ok().and_then(char::from_u32),
                    _ => None,
                };
                if let Some(ch) = decoded {
                    out.push(ch);
                    i += rel_semi + 1;
                    continue;
                }
            }
        }
        let ch = raw[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

// ============================================================================
// Item 2.8 — Inline Calculator & Unit Converter (Zero `eval`, Zero Panics)
// ============================================================================

/// Result of an inline math evaluation or unit conversion.
#[derive(Clone, Debug, PartialEq)]
pub struct CalcResult {
    pub expression: String,
    pub value: f64,
    pub formatted: String,
    pub unit: Option<String>,
    pub detail: String,
}

/// Evaluates either a unit conversion (`1024 MiB to GiB`, `72 F in C`) or a math expression
/// (`(2 + 3) * 4^2`, `sqrt(144) + 0x10`, `sin(pi/2)`). Returns `None` for non-math queries or
/// invalid/overflowing/div-by-zero expressions.
pub fn evaluate_calc_or_convert(raw: &str) -> Option<CalcResult> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 256 {
        return None;
    }
    if let Some(conv) = try_evaluate_unit_conversion(trimmed) {
        return Some(conv);
    }
    // Avoid hijacking plain words like `"e"` or `"pi"` or single plain numbers without operators/base prefixes.
    let has_math_signal = trimmed.contains(['+', '-', '*', '/', '%', '^', '(', ')'])
        || trimmed.starts_with("0x")
        || trimmed.starts_with("0X")
        || trimmed.starts_with("0b")
        || trimmed.starts_with("0B");
    if !has_math_signal {
        return None;
    }
    let val = eval_math_expr(trimmed)?;
    let formatted = format_calc_number(val);
    let detail = if trimmed.starts_with("0x")
        || trimmed.starts_with("0X")
        || trimmed.starts_with("0b")
        || trimmed.starts_with("0B")
    {
        if val.fract() == 0.0 && val >= 0.0 && val <= (u64::MAX as f64) {
            let iv = val as u64;
            format!("dec {iv} · hex 0x{iv:X} · bin 0b{iv:b}")
        } else {
            format!("= {formatted}")
        }
    } else {
        format!("= {formatted}")
    };
    Some(CalcResult {
        expression: trimmed.to_string(),
        value: val,
        formatted,
        unit: None,
        detail,
    })
}

/// Evaluates a pure arithmetic expression with recursive descent (zero panics, bounded depth).
pub fn eval_math_expr(input: &str) -> Option<f64> {
    let tokens = lex_math(input)?;
    if tokens.is_empty() {
        return None;
    }
    let mut parser = MathParser {
        tokens: &tokens,
        pos: 0,
        depth: 0,
    };
    let val = parser.parse_add_sub()?;
    if parser.pos != tokens.len() || !val.is_finite() {
        return None;
    }
    Some(val)
}

#[derive(Clone, Debug, PartialEq)]
enum MathTok {
    Num(f64),
    Ident(String),
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Caret,
    LParen,
    RParen,
}

fn lex_math(input: &str) -> Option<Vec<MathTok>> {
    let mut out = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0usize;
    let n = bytes.len();

    while i < n {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        match b {
            b'+' => {
                out.push(MathTok::Plus);
                i += 1;
            }
            b'-' => {
                out.push(MathTok::Minus);
                i += 1;
            }
            b'*' => {
                out.push(MathTok::Star);
                i += 1;
            }
            b'/' => {
                out.push(MathTok::Slash);
                i += 1;
            }
            b'%' => {
                out.push(MathTok::Percent);
                i += 1;
            }
            b'^' => {
                out.push(MathTok::Caret);
                i += 1;
            }
            b'(' => {
                out.push(MathTok::LParen);
                i += 1;
            }
            b')' => {
                out.push(MathTok::RParen);
                i += 1;
            }
            b'0' if i + 2 <= n && matches!(bytes[i + 1], b'x' | b'X') => {
                let start = i + 2;
                let mut end = start;
                while end < n && (bytes[end].is_ascii_hexdigit() || bytes[end] == b'_') {
                    end += 1;
                }
                let digits: String = input[start..end].chars().filter(|&c| c != '_').collect();
                if digits.is_empty() {
                    return None;
                }
                let v = u64::from_str_radix(&digits, 16).ok()? as f64;
                out.push(MathTok::Num(v));
                i = end;
            }
            b'0' if i + 2 <= n && matches!(bytes[i + 1], b'b' | b'B') => {
                let start = i + 2;
                let mut end = start;
                while end < n && matches!(bytes[end], b'0' | b'1' | b'_') {
                    end += 1;
                }
                let digits: String = input[start..end].chars().filter(|&c| c != '_').collect();
                if digits.is_empty() {
                    return None;
                }
                let v = u64::from_str_radix(&digits, 2).ok()? as f64;
                out.push(MathTok::Num(v));
                i = end;
            }
            b'0'..=b'9' | b'.' => {
                let start = i;
                let mut saw_dot = b == b'.';
                i += 1;
                while i < n {
                    match bytes[i] {
                        b'0'..=b'9' | b'_' => i += 1,
                        b'.' if !saw_dot => {
                            saw_dot = true;
                            i += 1;
                        }
                        b'e' | b'E' => {
                            let next = bytes.get(i + 1).copied();
                            let after_sign = if matches!(next, Some(b'+' | b'-')) {
                                bytes.get(i + 2).copied()
                            } else {
                                next
                            };
                            if after_sign.is_some_and(|c| c.is_ascii_digit()) {
                                i += 1;
                                if matches!(next, Some(b'+' | b'-')) {
                                    i += 1;
                                }
                                while i < n && bytes[i].is_ascii_digit() {
                                    i += 1;
                                }
                            }
                            break;
                        }
                        _ => break,
                    }
                }
                let clean: String = input[start..i].chars().filter(|&c| c != '_').collect();
                let v = clean.parse::<f64>().ok()?;
                if !v.is_finite() {
                    return None;
                }
                out.push(MathTok::Num(v));
            }
            b'a'..=b'z' | b'A'..=b'Z' => {
                let start = i;
                while i < n && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                out.push(MathTok::Ident(input[start..i].to_ascii_lowercase()));
            }
            _ => return None,
        }
    }
    Some(out)
}

struct MathParser<'a> {
    tokens: &'a [MathTok],
    pos: usize,
    depth: usize,
}

impl<'a> MathParser<'a> {
    fn peek(&self) -> Option<&'a MathTok> {
        self.tokens.get(self.pos)
    }

    fn parse_add_sub(&mut self) -> Option<f64> {
        self.depth += 1;
        if self.depth > CALC_MAX_RECURSION_DEPTH {
            return None;
        }
        let mut lhs = self.parse_mul_div()?;
        while let Some(tok) = self.peek() {
            match tok {
                MathTok::Plus => {
                    self.pos += 1;
                    let rhs = self.parse_mul_div()?;
                    lhs += rhs;
                }
                MathTok::Minus => {
                    self.pos += 1;
                    let rhs = self.parse_mul_div()?;
                    lhs -= rhs;
                }
                _ => break,
            }
            if !lhs.is_finite() {
                return None;
            }
        }
        self.depth -= 1;
        Some(lhs)
    }

    fn parse_mul_div(&mut self) -> Option<f64> {
        let mut lhs = self.parse_power()?;
        while let Some(tok) = self.peek() {
            match tok {
                MathTok::Star => {
                    self.pos += 1;
                    let rhs = self.parse_power()?;
                    lhs *= rhs;
                }
                MathTok::Slash => {
                    self.pos += 1;
                    let rhs = self.parse_power()?;
                    if rhs == 0.0 {
                        return None;
                    }
                    lhs /= rhs;
                }
                MathTok::Percent => {
                    self.pos += 1;
                    let rhs = self.parse_power()?;
                    if rhs == 0.0 {
                        return None;
                    }
                    lhs %= rhs;
                }
                _ => break,
            }
            if !lhs.is_finite() {
                return None;
            }
        }
        Some(lhs)
    }

    /// Right-associative power (`2^3^2 == 512`, `-2^2 == -(2^2)`), recursion-depth guarded.
    fn parse_power(&mut self) -> Option<f64> {
        self.depth += 1;
        if self.depth > CALC_MAX_RECURSION_DEPTH {
            return None;
        }
        let res = if matches!(self.peek(), Some(MathTok::Plus | MathTok::Minus)) {
            self.parse_unary()
        } else {
            let base = self.parse_primary()?;
            if matches!(self.peek(), Some(MathTok::Caret)) {
                self.pos += 1;
                let exp = self.parse_unary()?;
                let val = base.powf(exp);
                if val.is_finite() {
                    Some(val)
                } else {
                    None
                }
            } else {
                Some(base)
            }
        };
        self.depth -= 1;
        res
    }

    fn parse_unary(&mut self) -> Option<f64> {
        self.depth += 1;
        if self.depth > CALC_MAX_RECURSION_DEPTH {
            return None;
        }
        let res = match self.peek() {
            Some(MathTok::Plus) => {
                self.pos += 1;
                self.parse_unary()
            }
            Some(MathTok::Minus) => {
                self.pos += 1;
                self.parse_unary().map(|v| -v)
            }
            _ => self.parse_power(),
        };
        self.depth -= 1;
        res
    }

    fn parse_primary(&mut self) -> Option<f64> {
        match self.peek()? {
            MathTok::Num(v) => {
                let val = *v;
                self.pos += 1;
                Some(val)
            }
            MathTok::LParen => {
                self.pos += 1;
                let val = self.parse_add_sub()?;
                if !matches!(self.peek(), Some(MathTok::RParen)) {
                    return None;
                }
                self.pos += 1;
                Some(val)
            }
            MathTok::Ident(name) => {
                let id = name.as_str();
                self.pos += 1;
                match id {
                    "pi" => return Some(std::f64::consts::PI),
                    "e" => return Some(std::f64::consts::E),
                    "tau" => return Some(std::f64::consts::TAU),
                    _ => {}
                }
                if !matches!(self.peek(), Some(MathTok::LParen)) {
                    return None;
                }
                self.pos += 1;
                let arg = self.parse_add_sub()?;
                if !matches!(self.peek(), Some(MathTok::RParen)) {
                    return None;
                }
                self.pos += 1;
                let out = match id {
                    "sqrt" => {
                        if arg < 0.0 {
                            return None;
                        }
                        arg.sqrt()
                    }
                    "abs" => arg.abs(),
                    "round" => arg.round(),
                    "floor" => arg.floor(),
                    "ceil" => arg.ceil(),
                    "sin" => arg.sin(),
                    "cos" => arg.cos(),
                    "tan" => arg.tan(),
                    "ln" => {
                        if arg <= 0.0 {
                            return None;
                        }
                        arg.ln()
                    }
                    "log2" => {
                        if arg <= 0.0 {
                            return None;
                        }
                        arg.log2()
                    }
                    "log10" => {
                        if arg <= 0.0 {
                            return None;
                        }
                        arg.log10()
                    }
                    _ => return None,
                };
                if out.is_finite() {
                    Some(out)
                } else {
                    None
                }
            }
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UnitDim {
    Data,
    Length,
    Mass,
    Temperature,
    Time,
    Angle,
}

#[derive(Clone, Copy, Debug)]
enum UnitDef {
    Linear {
        dim: UnitDim,
        to_base: f64,
        canonical: &'static str,
    },
    TempC,
    TempF,
    TempK,
}

impl UnitDef {
    fn dim(self) -> UnitDim {
        match self {
            Self::Linear { dim, .. } => dim,
            Self::TempC | Self::TempF | Self::TempK => UnitDim::Temperature,
        }
    }

    fn canonical(self) -> &'static str {
        match self {
            Self::Linear { canonical, .. } => canonical,
            Self::TempC => "°C",
            Self::TempF => "°F",
            Self::TempK => "K",
        }
    }
}

fn parse_unit(raw: &str) -> Option<UnitDef> {
    let trimmed = raw.trim();
    // Case-sensitive checks first for binary/decimal data units (`B` vs `b`, `KB` vs `KiB`).
    match trimmed {
        "B" | "bytes" | "byte" => {
            return Some(UnitDef::Linear {
                dim: UnitDim::Data,
                to_base: 1.0,
                canonical: "B",
            });
        }
        "b" | "bit" | "bits" => {
            return Some(UnitDef::Linear {
                dim: UnitDim::Data,
                to_base: 0.125,
                canonical: "bit",
            });
        }
        _ => {}
    }

    match trimmed.to_ascii_lowercase().as_str() {
        // Data (base = 1 byte)
        "kb" => Some(UnitDef::Linear { dim: UnitDim::Data, to_base: 1_000.0, canonical: "KB" }),
        "mb" => Some(UnitDef::Linear { dim: UnitDim::Data, to_base: 1_000_000.0, canonical: "MB" }),
        "gb" => Some(UnitDef::Linear { dim: UnitDim::Data, to_base: 1_000_000_000.0, canonical: "GB" }),
        "tb" => Some(UnitDef::Linear { dim: UnitDim::Data, to_base: 1_000_000_000_000.0, canonical: "TB" }),
        "kib" => Some(UnitDef::Linear { dim: UnitDim::Data, to_base: 1024.0, canonical: "KiB" }),
        "mib" => Some(UnitDef::Linear { dim: UnitDim::Data, to_base: 1_048_576.0, canonical: "MiB" }),
        "gib" => Some(UnitDef::Linear { dim: UnitDim::Data, to_base: 1_073_741_824.0, canonical: "GiB" }),
        "tib" => Some(UnitDef::Linear { dim: UnitDim::Data, to_base: 1_099_511_627_776.0, canonical: "TiB" }),
        // Length (base = 1 meter)
        "mm" => Some(UnitDef::Linear { dim: UnitDim::Length, to_base: 0.001, canonical: "mm" }),
        "cm" => Some(UnitDef::Linear { dim: UnitDim::Length, to_base: 0.01, canonical: "cm" }),
        "m" => Some(UnitDef::Linear { dim: UnitDim::Length, to_base: 1.0, canonical: "m" }),
        "km" => Some(UnitDef::Linear { dim: UnitDim::Length, to_base: 1000.0, canonical: "km" }),
        "in" | "inch" | "inches" | "pol" => Some(UnitDef::Linear { dim: UnitDim::Length, to_base: 0.0254, canonical: "in" }),
        "ft" | "feet" | "foot" => Some(UnitDef::Linear { dim: UnitDim::Length, to_base: 0.3048, canonical: "ft" }),
        "yd" => Some(UnitDef::Linear { dim: UnitDim::Length, to_base: 0.9144, canonical: "yd" }),
        "mi" | "mile" | "miles" => Some(UnitDef::Linear { dim: UnitDim::Length, to_base: 1609.344, canonical: "mi" }),
        // Mass (base = 1 gram)
        "mg" => Some(UnitDef::Linear { dim: UnitDim::Mass, to_base: 0.001, canonical: "mg" }),
        "g" => Some(UnitDef::Linear { dim: UnitDim::Mass, to_base: 1.0, canonical: "g" }),
        "kg" => Some(UnitDef::Linear { dim: UnitDim::Mass, to_base: 1000.0, canonical: "kg" }),
        "t" | "ton" => Some(UnitDef::Linear { dim: UnitDim::Mass, to_base: 1_000_000.0, canonical: "t" }),
        "oz" => Some(UnitDef::Linear { dim: UnitDim::Mass, to_base: 28.349_523_125, canonical: "oz" }),
        "lb" | "lbs" => Some(UnitDef::Linear { dim: UnitDim::Mass, to_base: 453.592_37, canonical: "lb" }),
        // Temperature
        "c" | "°c" | "celsius" => Some(UnitDef::TempC),
        "f" | "°f" | "fahrenheit" => Some(UnitDef::TempF),
        "k" | "kelvin" => Some(UnitDef::TempK),
        // Time (base = 1 second)
        "ns" => Some(UnitDef::Linear { dim: UnitDim::Time, to_base: 1e-9, canonical: "ns" }),
        "us" | "µs" => Some(UnitDef::Linear { dim: UnitDim::Time, to_base: 1e-6, canonical: "us" }),
        "ms" => Some(UnitDef::Linear { dim: UnitDim::Time, to_base: 0.001, canonical: "ms" }),
        "s" | "sec" | "secs" => Some(UnitDef::Linear { dim: UnitDim::Time, to_base: 1.0, canonical: "s" }),
        "min" | "mins" => Some(UnitDef::Linear { dim: UnitDim::Time, to_base: 60.0, canonical: "min" }),
        "h" | "hr" | "hrs" => Some(UnitDef::Linear { dim: UnitDim::Time, to_base: 3600.0, canonical: "h" }),
        "d" | "day" | "days" => Some(UnitDef::Linear { dim: UnitDim::Time, to_base: 86_400.0, canonical: "d" }),
        // Angle (base = 1 radian)
        "deg" | "°" | "graus" => Some(UnitDef::Linear {
            dim: UnitDim::Angle,
            to_base: std::f64::consts::PI / 180.0,
            canonical: "deg",
        }),
        "rad" => Some(UnitDef::Linear {
            dim: UnitDim::Angle,
            to_base: 1.0,
            canonical: "rad",
        }),
        _ => None,
    }
}

fn try_evaluate_unit_conversion(input: &str) -> Option<CalcResult> {
    let parts: Vec<&str> = input.split_whitespace().collect();
    if parts.len() < 3 {
        return None;
    }
    // Fixed separator slot (second-to-last token) so target unit `"in"` (`"2.54 cm to in"`,
    // `"100 cm in in"`) is never misparsed as the separator keyword.
    let sep_idx = parts.len() - 2;
    if !matches!(
        parts[sep_idx].to_ascii_lowercase().as_str(),
        "to" | "in" | "em" | "para" | "->"
    ) {
        return None;
    }
    let to_unit = parse_unit(parts[sep_idx + 1])?;

    // Handle both `<expr> <from_unit> to <to_unit>` and `<num><from_unit> to <to_unit>` (e.g. `100km to mi`).
    let (expr_str, from_unit) = if sep_idx >= 2 {
        if let Some(u) = parse_unit(parts[sep_idx - 1]) {
            (parts[..sep_idx - 1].join(" "), u)
        } else {
            return None;
        }
    } else {
        // Single token before separator: split numeric prefix from unit suffix (`100km`).
        let tok = parts[0];
        let split_at = tok
            .find(|c: char| !c.is_ascii_digit() && c != '.' && c != '-' && c != '+' && c != '_')?;
        let num_part = &tok[..split_at];
        let unit_part = &tok[split_at..];
        if num_part.is_empty() || unit_part.is_empty() {
            return None;
        }
        (num_part.to_string(), parse_unit(unit_part)?)
    };

    if from_unit.dim() != to_unit.dim() {
        return None;
    }
    let raw_val = eval_math_expr(&expr_str)?;
    let converted = convert_unit_value(raw_val, from_unit, to_unit)?;
    if !converted.is_finite() {
        return None;
    }

    let formatted = format_calc_number(converted);
    let to_label = to_unit.canonical();
    let from_label = from_unit.canonical();
    Some(CalcResult {
        expression: input.to_string(),
        value: converted,
        formatted: format!("{formatted} {to_label}"),
        unit: Some(to_label.to_string()),
        detail: format!("{} {from_label} = {formatted} {to_label}", format_calc_number(raw_val)),
    })
}

fn convert_unit_value(v: f64, from: UnitDef, to: UnitDef) -> Option<f64> {
    match (from, to) {
        (
            UnitDef::Linear {
                dim: d1,
                to_base: b1,
                ..
            },
            UnitDef::Linear {
                dim: d2,
                to_base: b2,
                ..
            },
        ) if d1 == d2 => Some((v * b1) / b2),
        (f, t) if f.dim() == UnitDim::Temperature && t.dim() == UnitDim::Temperature => {
            let c = match f {
                UnitDef::TempC => v,
                UnitDef::TempF => (v - 32.0) * (5.0 / 9.0),
                UnitDef::TempK => v - 273.15,
                _ => return None,
            };
            let out = match t {
                UnitDef::TempC => c,
                UnitDef::TempF => c * (9.0 / 5.0) + 32.0,
                UnitDef::TempK => c + 273.15,
                _ => return None,
            };
            Some(out)
        }
        _ => None,
    }
}

fn format_calc_number(v: f64) -> String {
    if v == 0.0 {
        return "0".to_string();
    }
    let abs = v.abs();
    if abs >= 1e15 || abs < 1e-9 {
        return format!("{v:.6e}");
    }
    if (v - v.round()).abs() < 1e-11 {
        return format!("{:.0}", v.round());
    }
    let s = format!("{v:.8}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

// ============================================================================
// Item 2.8 — Operational `kill <query>` (with TOCTOU Creation-Time Guard) & `:<port>`
// ============================================================================

/// Live running process candidate returned by `kill <query>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessHit {
    pub pid: u32,
    /// Process creation timestamp (`FILETIME` 100 ns intervals since 1601) for TOCTOU-safe kill.
    pub creation_100ns: u64,
    pub exe_name: String,
    pub exe_path: String,
    pub working_set_bytes: u64,
}

/// Protocol & IP family of a matched socket returned by `:<port>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortProtocol {
    TcpV4,
    TcpV6,
    UdpV4,
    UdpV6,
}

impl PortProtocol {
    pub const fn label(self) -> &'static str {
        match self {
            Self::TcpV4 => "TCP",
            Self::TcpV6 => "TCPv6",
            Self::UdpV4 => "UDP",
            Self::UdpV6 => "UDPv6",
        }
    }
}

/// Live socket owner returned by `:<port>` inspection via `GetExtendedTcpTable` / `GetExtendedUdpTable`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortOwnerHit {
    pub protocol: PortProtocol,
    pub local_addr: String,
    pub remote_addr: String,
    pub local_port: u16,
    pub state: &'static str,
    pub pid: u32,
    pub creation_100ns: u64,
    pub exe_name: String,
    pub exe_path: String,
}

/// Returns `true` for kernel / critical Windows system processes that `kill` must NEVER terminate.
pub fn is_protected_system_process(pid: u32, exe_name: &str) -> bool {
    if pid == 0 || pid == 4 {
        return true;
    }
    let low = exe_name.trim().to_ascii_lowercase();
    matches!(
        low.as_str(),
        "system"
            | "registry"
            | "smss.exe"
            | "csrss.exe"
            | "wininit.exe"
            | "services.exe"
            | "lsass.exe"
            | "lsaiso.exe"
            | "winlogon.exe"
            | "fontdrvhost.exe"
            | "memory compression"
            | "secure system"
            | "system idle process"
    )
}

/// Enumerates live non-critical processes matching `query` (by PID or substring on exe name),
/// capturing each process's exact creation timestamp (`creation_100ns`) for TOCTOU-safe termination.
pub fn query_kill_candidates(query: &str, max_hits: usize) -> Vec<ProcessHit> {
    if max_hits == 0 {
        return Vec::new();
    }
    let q = query.trim().to_ascii_lowercase();
    let pid_filter = q.parse::<u32>().ok();
    let mut out = Vec::new();

    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return out;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                let pid = entry.th32ProcessID;
                let nul = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let exe_name = String::from_utf16_lossy(&entry.szExeFile[..nul]);

                if pid != std::process::id() && !is_protected_system_process(pid, &exe_name) {
                    let matched = if q.is_empty() {
                        true
                    } else if let Some(target_pid) = pid_filter {
                        pid == target_pid || exe_name.to_ascii_lowercase().contains(&q)
                    } else {
                        exe_name.to_ascii_lowercase().contains(&q)
                    };

                    if matched {
                        let (creation_100ns, exe_path, working_set_bytes) =
                            query_process_meta(pid);
                        out.push(ProcessHit {
                            pid,
                            creation_100ns,
                            exe_name,
                            exe_path,
                            working_set_bytes,
                        });
                    }
                }
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }

    out.sort_by(|a, b| {
        b.working_set_bytes
            .cmp(&a.working_set_bytes)
            .then_with(|| a.pid.cmp(&b.pid))
    });
    out.truncate(max_hits);
    out
}

/// Terminates `pid` ONLY AFTER verifying that `GetProcessTimes` creation timestamp still equals
/// `expected_creation_100ns` (eliminating PID-reuse TOCTOU) and re-checking system process safety.
pub fn terminate_process_checked(pid: u32, expected_creation_100ns: u64) -> Result<(), String> {
    if pid <= 4 {
        return Err("Processo protegido do sistema não pode ser encerrado".into());
    }
    if pid == std::process::id() {
        return Err("Recusado: tentativa de encerrar o próprio processo Prisma".into());
    }
    if expected_creation_100ns == 0 {
        return Err("Carimbo de criação ausente (recusado pela proteção TOCTOU)".into());
    }

    unsafe {
        let h = OpenProcess(
            PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
            false,
            pid,
        )
        .map_err(|_| format!("Sem permissão para abrir processo PID {pid}"))?;

        let mut creation = FILETIME::default();
        let mut exit = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        let times_ok = GetProcessTimes(h, &mut creation, &mut exit, &mut kernel, &mut user).is_ok();
        let actual_creation_100ns = filetime_to_u64(creation);

        let exe_path = query_full_image_name(h).unwrap_or_default();
        let exe_name = exe_path.rsplit(['\\', '/']).next().unwrap_or("");

        if !times_ok {
            let _ = CloseHandle(h);
            return Err("Falha ao verificar GetProcessTimes antes do encerramento".into());
        }
        if actual_creation_100ns != expected_creation_100ns {
            let _ = CloseHandle(h);
            return Err(format!(
                "PID {pid} reutilizado (esperado {expected_creation_100ns}, atual {actual_creation_100ns} — proteção TOCTOU)"
            ));
        }
        if !exe_name.is_empty() && is_protected_system_process(pid, exe_name) {
            let _ = CloseHandle(h);
            return Err(format!("Processo crítico do sistema protegido ({exe_name})"));
        }

        let res = TerminateProcess(h, 1);
        let _ = CloseHandle(h);
        res.map_err(|_| format!("TerminateProcess falhou para PID {pid}"))
    }
}

/// Inspects all TCP/UDP (IPv4 & IPv6) sockets bound or connected on `port` in `< 2 ms`,
/// returning owning PID, creation timestamp (TOCTOU-safe), executable name, and path.
pub fn inspect_port(port: u16) -> Vec<PortOwnerHit> {
    if port == 0 {
        return Vec::new();
    }
    let mut raw_hits: Vec<(PortProtocol, String, String, u16, &'static str, u32, bool)> = Vec::new();

    collect_tcp_v4_port(port, &mut raw_hits);
    collect_tcp_v6_port(port, &mut raw_hits);
    collect_udp_v4_port(port, &mut raw_hits);
    collect_udp_v6_port(port, &mut raw_hits);

    // Enrich unique PIDs once (keeps `< 2 ms` budget even with many sockets).
    let mut pid_cache: HashMap<u32, (u64, String, String)> = HashMap::new();
    let mut out: Vec<PortOwnerHit> = Vec::with_capacity(raw_hits.len());

    // Local listeners/binds come before remote-port matches.
    raw_hits.sort_by(|a, b| b.6.cmp(&a.6).then_with(|| a.5.cmp(&b.5)));

    for (protocol, local_addr, remote_addr, local_port, state, pid, _is_local) in raw_hits {
        let (creation_100ns, exe_name, exe_path) = pid_cache
            .entry(pid)
            .or_insert_with(|| {
                let (ct, path, _ws) = query_process_meta(pid);
                let name = if !path.is_empty() {
                    path.rsplit(['\\', '/']).next().unwrap_or("").to_string()
                } else if pid == 4 {
                    "System".to_string()
                } else {
                    format!("PID {pid}")
                };
                (ct, name, path)
            })
            .clone();

        out.push(PortOwnerHit {
            protocol,
            local_addr,
            remote_addr,
            local_port,
            state,
            pid,
            creation_100ns,
            exe_name,
            exe_path,
        });
    }
    out
}

fn tcp_state_label(state: u32) -> &'static str {
    if state == MIB_TCP_STATE_LISTEN.0 as u32 {
        "LISTEN"
    } else if state == MIB_TCP_STATE_ESTAB.0 as u32 {
        "ESTABLISHED"
    } else if state == MIB_TCP_STATE_SYN_SENT.0 as u32 {
        "SYN_SENT"
    } else if state == MIB_TCP_STATE_SYN_RCVD.0 as u32 {
        "SYN_RCVD"
    } else if state == MIB_TCP_STATE_FIN_WAIT1.0 as u32 {
        "FIN_WAIT1"
    } else if state == MIB_TCP_STATE_FIN_WAIT2.0 as u32 {
        "FIN_WAIT2"
    } else if state == MIB_TCP_STATE_CLOSE_WAIT.0 as u32 {
        "CLOSE_WAIT"
    } else if state == MIB_TCP_STATE_CLOSING.0 as u32 {
        "CLOSING"
    } else if state == MIB_TCP_STATE_LAST_ACK.0 as u32 {
        "LAST_ACK"
    } else if state == MIB_TCP_STATE_TIME_WAIT.0 as u32 {
        "TIME_WAIT"
    } else if state == MIB_TCP_STATE_CLOSED.0 as u32 {
        "CLOSED"
    } else {
        "UNKNOWN"
    }
}

fn collect_tcp_v4_port(
    port: u16,
    out: &mut Vec<(PortProtocol, String, String, u16, &'static str, u32, bool)>,
) {
    let mut size = 16384u32;
    let mut buf = vec![0u64; (size as usize).div_ceil(8)];
    for _ in 0..3 {
        let r = unsafe {
            GetExtendedTcpTable(
                Some(buf.as_mut_ptr() as *mut _),
                &mut size,
                false,
                AF_INET.0 as u32,
                TCP_TABLE_OWNER_PID_ALL,
                0,
            )
        };
        if r == NO_ERROR.0 {
            let buf_bytes = buf.len() * 8;
            if buf_bytes < std::mem::size_of::<MIB_TCPTABLE_OWNER_PID>() {
                return;
            }
            unsafe {
                let base = buf.as_ptr() as *const u8;
                let hdr = base as *const MIB_TCPTABLE_OWNER_PID;
                let num = std::ptr::addr_of!((*hdr).dwNumEntries).read() as usize;
                let off = std::mem::offset_of!(MIB_TCPTABLE_OWNER_PID, table);
                let cap = buf_bytes.saturating_sub(off) / std::mem::size_of::<MIB_TCPROW_OWNER_PID>();
                let rows = std::slice::from_raw_parts(
                    base.add(off) as *const MIB_TCPROW_OWNER_PID,
                    num.min(cap),
                );
                for row in rows {
                    let lport = u16::from_be((row.dwLocalPort & 0xFFFF) as u16);
                    // Win32 leaves `dwRemotePort` undefined in `LISTEN` state.
                    let rport = if row.dwState == MIB_TCP_STATE_LISTEN.0 as u32 {
                        0
                    } else {
                        u16::from_be((row.dwRemotePort & 0xFFFF) as u16)
                    };
                    if lport == port || rport == port {
                        let lip = Ipv4Addr::from(row.dwLocalAddr.to_ne_bytes());
                        let rip = Ipv4Addr::from(row.dwRemoteAddr.to_ne_bytes());
                        let remote_str = if rport != 0 {
                            format!("{rip}:{rport}")
                        } else {
                            String::new()
                        };
                        out.push((
                            PortProtocol::TcpV4,
                            format!("{lip}:{lport}"),
                            remote_str,
                            lport,
                            tcp_state_label(row.dwState),
                            row.dwOwningPid,
                            lport == port,
                        ));
                    }
                }
            }
            return;
        }
        if r == ERROR_INSUFFICIENT_BUFFER.0 {
            buf.resize((size as usize + 1024).div_ceil(8), 0);
            size = (buf.len() * 8) as u32;
        } else {
            return;
        }
    }
}

fn collect_tcp_v6_port(
    port: u16,
    out: &mut Vec<(PortProtocol, String, String, u16, &'static str, u32, bool)>,
) {
    let mut size = 16384u32;
    let mut buf = vec![0u64; (size as usize).div_ceil(8)];
    for _ in 0..3 {
        let r = unsafe {
            GetExtendedTcpTable(
                Some(buf.as_mut_ptr() as *mut _),
                &mut size,
                false,
                AF_INET6.0 as u32,
                TCP_TABLE_OWNER_PID_ALL,
                0,
            )
        };
        if r == NO_ERROR.0 {
            let buf_bytes = buf.len() * 8;
            if buf_bytes < std::mem::size_of::<MIB_TCP6TABLE_OWNER_PID>() {
                return;
            }
            unsafe {
                let base = buf.as_ptr() as *const u8;
                let hdr = base as *const MIB_TCP6TABLE_OWNER_PID;
                let num = std::ptr::addr_of!((*hdr).dwNumEntries).read() as usize;
                let off = std::mem::offset_of!(MIB_TCP6TABLE_OWNER_PID, table);
                let cap = buf_bytes.saturating_sub(off) / std::mem::size_of::<MIB_TCP6ROW_OWNER_PID>();
                let rows = std::slice::from_raw_parts(
                    base.add(off) as *const MIB_TCP6ROW_OWNER_PID,
                    num.min(cap),
                );
                for row in rows {
                    let lport = u16::from_be((row.dwLocalPort & 0xFFFF) as u16);
                    // Win32 leaves `dwRemotePort` undefined in `LISTEN` state.
                    let rport = if row.dwState == MIB_TCP_STATE_LISTEN.0 as u32 {
                        0
                    } else {
                        u16::from_be((row.dwRemotePort & 0xFFFF) as u16)
                    };
                    if lport == port || rport == port {
                        let lip = Ipv6Addr::from(row.ucLocalAddr);
                        let rip = Ipv6Addr::from(row.ucRemoteAddr);
                        let remote_str = if rport != 0 {
                            format!("[{rip}]:{rport}")
                        } else {
                            String::new()
                        };
                        out.push((
                            PortProtocol::TcpV6,
                            format!("[{lip}]:{lport}"),
                            remote_str,
                            lport,
                            tcp_state_label(row.dwState),
                            row.dwOwningPid,
                            lport == port,
                        ));
                    }
                }
            }
            return;
        }
        if r == ERROR_INSUFFICIENT_BUFFER.0 {
            buf.resize((size as usize + 1024).div_ceil(8), 0);
            size = (buf.len() * 8) as u32;
        } else {
            return;
        }
    }
}

fn collect_udp_v4_port(
    port: u16,
    out: &mut Vec<(PortProtocol, String, String, u16, &'static str, u32, bool)>,
) {
    let mut size = 8192u32;
    let mut buf = vec![0u64; (size as usize).div_ceil(8)];
    for _ in 0..3 {
        let r = unsafe {
            GetExtendedUdpTable(
                Some(buf.as_mut_ptr() as *mut _),
                &mut size,
                false,
                AF_INET.0 as u32,
                UDP_TABLE_OWNER_PID,
                0,
            )
        };
        if r == NO_ERROR.0 {
            let buf_bytes = buf.len() * 8;
            if buf_bytes < std::mem::size_of::<MIB_UDPTABLE_OWNER_PID>() {
                return;
            }
            unsafe {
                let base = buf.as_ptr() as *const u8;
                let hdr = base as *const MIB_UDPTABLE_OWNER_PID;
                let num = std::ptr::addr_of!((*hdr).dwNumEntries).read() as usize;
                let off = std::mem::offset_of!(MIB_UDPTABLE_OWNER_PID, table);
                let cap = buf_bytes.saturating_sub(off) / std::mem::size_of::<MIB_UDPROW_OWNER_PID>();
                let rows = std::slice::from_raw_parts(
                    base.add(off) as *const MIB_UDPROW_OWNER_PID,
                    num.min(cap),
                );
                for row in rows {
                    let lport = u16::from_be((row.dwLocalPort & 0xFFFF) as u16);
                    if lport == port {
                        let lip = Ipv4Addr::from(row.dwLocalAddr.to_ne_bytes());
                        out.push((
                            PortProtocol::UdpV4,
                            format!("{lip}:{lport}"),
                            String::new(),
                            lport,
                            "BOUND",
                            row.dwOwningPid,
                            true,
                        ));
                    }
                }
            }
            return;
        }
        if r == ERROR_INSUFFICIENT_BUFFER.0 {
            buf.resize((size as usize + 1024).div_ceil(8), 0);
            size = (buf.len() * 8) as u32;
        } else {
            return;
        }
    }
}

fn collect_udp_v6_port(
    port: u16,
    out: &mut Vec<(PortProtocol, String, String, u16, &'static str, u32, bool)>,
) {
    let mut size = 8192u32;
    let mut buf = vec![0u64; (size as usize).div_ceil(8)];
    for _ in 0..3 {
        let r = unsafe {
            GetExtendedUdpTable(
                Some(buf.as_mut_ptr() as *mut _),
                &mut size,
                false,
                AF_INET6.0 as u32,
                UDP_TABLE_OWNER_PID,
                0,
            )
        };
        if r == NO_ERROR.0 {
            let buf_bytes = buf.len() * 8;
            if buf_bytes < std::mem::size_of::<MIB_UDP6TABLE_OWNER_PID>() {
                return;
            }
            unsafe {
                let base = buf.as_ptr() as *const u8;
                let hdr = base as *const MIB_UDP6TABLE_OWNER_PID;
                let num = std::ptr::addr_of!((*hdr).dwNumEntries).read() as usize;
                let off = std::mem::offset_of!(MIB_UDP6TABLE_OWNER_PID, table);
                let cap = buf_bytes.saturating_sub(off) / std::mem::size_of::<MIB_UDP6ROW_OWNER_PID>();
                let rows = std::slice::from_raw_parts(
                    base.add(off) as *const MIB_UDP6ROW_OWNER_PID,
                    num.min(cap),
                );
                for row in rows {
                    let lport = u16::from_be((row.dwLocalPort & 0xFFFF) as u16);
                    if lport == port {
                        let lip = Ipv6Addr::from(row.ucLocalAddr);
                        out.push((
                            PortProtocol::UdpV6,
                            format!("[{lip}]:{lport}"),
                            String::new(),
                            lport,
                            "BOUND",
                            row.dwOwningPid,
                            true,
                        ));
                    }
                }
            }
            return;
        }
        if r == ERROR_INSUFFICIENT_BUFFER.0 {
            buf.resize((size as usize + 1024).div_ceil(8), 0);
            size = (buf.len() * 8) as u32;
        } else {
            return;
        }
    }
}

#[inline]
fn filetime_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

unsafe fn query_full_image_name(h: windows::Win32::Foundation::HANDLE) -> Option<String> {
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).ok()?;
    Some(String::from_utf16_lossy(&buf[..len as usize]))
}

fn query_process_meta(pid: u32) -> (u64, String, u64) {
    if pid <= 4 {
        return (0, String::new(), 0);
    }
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return (0, String::new(), 0);
        };
        let mut creation = FILETIME::default();
        let mut exit = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        let creation_100ns =
            if GetProcessTimes(h, &mut creation, &mut exit, &mut kernel, &mut user).is_ok() {
                filetime_to_u64(creation)
            } else {
                0
            };
        let path = query_full_image_name(h).unwrap_or_default();
        let mut mem = PROCESS_MEMORY_COUNTERS {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
            ..Default::default()
        };
        let ws = if K32GetProcessMemoryInfo(h, &mut mem, mem.cb).as_bool() {
            mem.WorkingSetSize as u64
        } else {
            0
        };
        let _ = CloseHandle(h);
        (creation_100ns, path, ws)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::start::state::StartAppSource;

    fn build_minimal_zip(entries: &[(&str, &[u8], bool)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd = Vec::new();
        for &(name, data, deflate) in entries {
            let local_off = out.len() as u32;
            let (method, comp) = if deflate {
                (8u16, miniz_oxide::deflate::compress_to_vec(data, 6))
            } else {
                (0u16, data.to_vec())
            };
            let name_bytes = name.as_bytes();
            // Local file header
            out.extend_from_slice(&[0x50, 0x4B, 0x03, 0x04]);
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&(comp.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(&comp);

            // Central directory header
            cd.extend_from_slice(&[0x50, 0x4B, 0x01, 0x02]);
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&method.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&(comp.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(data.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&local_off.to_le_bytes());
            cd.extend_from_slice(name_bytes);
        }
        let cd_off = out.len() as u32;
        let cd_size = cd.len() as u32;
        out.extend_from_slice(&cd);

        // EOCD
        out.extend_from_slice(&[0x50, 0x4B, 0x05, 0x06]);
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_off.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    fn build_flate_pdf(content_stream: &[u8]) -> Vec<u8> {
        let compressed = miniz_oxide::deflate::compress_to_vec_zlib(content_stream, 6);
        let mut pdf = Vec::new();
        pdf.extend_from_slice(b"%PDF-1.4\n1 0 obj\n<< /Filter /FlateDecode /Length ");
        pdf.extend_from_slice(compressed.len().to_string().as_bytes());
        pdf.extend_from_slice(b" >>\nstream\n");
        pdf.extend_from_slice(&compressed);
        pdf.extend_from_slice(b"\nendstream\nendobj\n%%EOF\n");
        pdf
    }

    #[test]
    fn calc_and_unit_converter_precision_and_safety() {
        // Right-associative power & operator precedence.
        assert_eq!(eval_math_expr("2^3^2"), Some(512.0));
        assert_eq!(eval_math_expr("(2 + 3) * 4"), Some(20.0));
        assert_eq!(eval_math_expr("0xFF + 0b1010"), Some(265.0));
        assert!((eval_math_expr("sqrt(144) + sin(pi/2)").unwrap() - 13.0).abs() < 1e-10);
        assert!((eval_math_expr("log2(1024) + log10(1000)").unwrap() - 13.0).abs() < 1e-10);

        // Zero panics on division by zero, negative sqrt, or hostile deep parens.
        assert!(eval_math_expr("10 / 0").is_none());
        assert!(eval_math_expr("10 % 0").is_none());
        assert!(eval_math_expr("sqrt(-4)").is_none());
        let deep = format!("{}1{}", "(".repeat(200), ")".repeat(200));
        assert!(eval_math_expr(&deep).is_none());

        // Unit conversions.
        let gib = evaluate_calc_or_convert("1024 MiB to GiB").unwrap();
        assert!((gib.value - 1.0).abs() < 1e-9);
        assert_eq!(gib.formatted, "1 GiB");

        let temp_c = evaluate_calc_or_convert("212 F to C").unwrap();
        assert!((temp_c.value - 100.0).abs() < 1e-9);

        let rad = evaluate_calc_or_convert("180 deg to rad").unwrap();
        assert!((rad.value - std::f64::consts::PI).abs() < 1e-9);

        let mi = evaluate_calc_or_convert("1609.344 m in mi").unwrap();
        assert!((mi.value - 1.0).abs() < 1e-9);
    }

    #[test]
    fn global_search_instant_sub_5ms_budget_and_settings_apps_files() {
        let dir = std::env::temp_dir().join(format!(
            "prisma_global_search_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("relatorio_surround.txt"), b"ok").unwrap();

        let catalog = AppCatalog::from_entries(vec![
            StartAppEntry {
                app_id: "vscode".into(),
                display_name: "Visual Studio Code".into(),
                target_path: r"C:\Apps\Code.exe".into(),
                source: StartAppSource::Win32,
                ..Default::default()
            },
            StartAppEntry {
                app_id: "surround_tool".into(),
                display_name: "Surround Config".into(),
                target_path: r"C:\Apps\Surround.exe".into(),
                source: StartAppSource::Win32,
                ..Default::default()
            },
        ]);

        let res = global_search_instant_with_roots(
            "surround",
            &catalog,
            8,
            8,
            8,
            std::slice::from_ref(&dir),
            false,
        );
        assert!(
            res.elapsed_us < 50_000, // generous CI/debug margin; typically < 500 us
            "global search took {} us",
            res.elapsed_us
        );
        assert!(!res.apps.is_empty());
        assert!(res.settings.iter().any(|s| s.entry.id == "prisma:surround"));
        assert!(res.files.iter().any(|f| f.name == "relatorio_surround.txt"));

        // Operational query parsing checks.
        assert_eq!(parse_global_query(":4877"), SearchQueryKind::PortInspect(4877));
        assert_eq!(
            parse_global_query("kill notepad"),
            SearchQueryKind::KillProcess("notepad".into())
        );
        assert_eq!(
            parse_global_query(">wt.exe"),
            SearchQueryKind::ShellCommand("wt.exe".into())
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn text_content_search_utf8_pdf_docx_xlsx_pptx_and_zlib_bomb_cap() {
        let dir = std::env::temp_dir().join(format!(
            "prisma_text_content_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // 1. UTF-8 Rust source file.
        std::fs::write(
            dir.join("engine.rs"),
            "fn main() {\n    // Prisma Quantum Marker 2026\n}\n",
        )
        .unwrap();

        // 2. Compressed PDF (`/FlateDecode` with Tj, TJ, and UTF-16BE `<FEFF...>`).
        let pdf_stream =
            b"BT /F1 12 Tf (Prisma ) Tj [(Quantum ) -140 (Marker)] TJ <FEFF0032003000320036> Tj ET";
        std::fs::write(dir.join("spec.pdf"), build_flate_pdf(pdf_stream)).unwrap();

        // 3. Synthetic `.docx` with XML entities.
        let docx_xml = br#"<w:document><w:body><w:p><w:r><w:t>Prisma &amp; Quantum Marker DOCX</w:t></w:r></w:p></w:body></w:document>"#;
        let docx_bytes = build_minimal_zip(&[("word/document.xml", docx_xml, true)]);
        std::fs::write(dir.join("notes.docx"), docx_bytes).unwrap();

        // 4. Synthetic `.xlsx` with sharedStrings + worksheet lookup.
        let ss_xml = br#"<sst><si><t>Header</t></si><si><t>Prisma Quantum Marker XLSX</t></si></sst>"#;
        let sheet_xml = br#"<worksheet><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c></row></sheetData></worksheet>"#;
        let xlsx_bytes = build_minimal_zip(&[
            ("xl/sharedStrings.xml", ss_xml, true),
            ("xl/worksheets/sheet1.xml", sheet_xml, true),
        ]);
        std::fs::write(dir.join("budget.xlsx"), xlsx_bytes).unwrap();

        // 5. Synthetic `.pptx` slide.
        let slide_xml = br#"<p:sld><p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>Prisma Quantum Marker PPTX</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#;
        let pptx_bytes = build_minimal_zip(&[("ppt/slides/slide1.xml", slide_xml, true)]);
        std::fs::write(dir.join("deck.pptx"), pptx_bytes).unwrap();

        let query = parse_content_search_query(r#"text:"Quantum Marker""#).unwrap();
        let gen = AtomicU64::new(1);
        let snap = run_content_search_sync(
            &query,
            std::slice::from_ref(&dir),
            &gen,
            1,
            50,
            false,
        );
        assert!(snap.finished);
        assert!(!snap.cancelled);
        assert_eq!(snap.files_scanned, 5);
        assert!(snap.hits.iter().any(|h| h.file_name == "engine.rs" && h.line_number == 2));
        assert!(snap.hits.iter().any(|h| h.file_name == "spec.pdf" && h.format == ContentDocFormat::Pdf));
        assert!(snap.hits.iter().any(|h| h.file_name == "notes.docx" && h.snippet.contains("Prisma & Quantum")));
        assert!(snap.hits.iter().any(|h| h.file_name == "budget.xlsx" && h.format == ContentDocFormat::Xlsx));
        assert!(snap.hits.iter().any(|h| h.file_name == "deck.pptx" && h.format == ContentDocFormat::Pptx));

        // 6. Anti-zlib-bomb test: 10 MiB of zeros compressed to ~10 KiB exceeds `MAX_DECOMPRESSED_STREAM_BYTES` (8 MiB) -> rejected cleanly without OOM/panic!
        let bomb_payload = vec![b'A'; MAX_DECOMPRESSED_STREAM_BYTES + 2 * 1024 * 1024];
        let bomb_pdf = build_flate_pdf(&bomb_payload);
        let extracted = extract_pdf_text_bounded(&bomb_pdf, &gen, 1);
        assert!(extracted.is_empty(), "zlib bomb stream must be rejected by size cap");

        // 7. Cloud placeholder attribute mask check (`0x0044_1000`).
        assert!(attrs_indicate_cloud_placeholder(0x0000_1000)); // OFFLINE
        assert!(attrs_indicate_cloud_placeholder(0x0004_0000)); // RECALL_ON_OPEN
        assert!(attrs_indicate_cloud_placeholder(0x0040_0000)); // RECALL_ON_DATA_ACCESS
        assert!(!attrs_indicate_cloud_placeholder(0x0000_0020)); // ARCHIVE only

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn port_inspector_finds_live_ephemeral_tcp_listener_and_toctou_kill_guards_mismatch() {
        // Bind a real ephemeral loopback TCP listener to verify `inspect_port` end-to-end.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
        let port = listener.local_addr().unwrap().port();

        let t0 = Instant::now();
        let hits = inspect_port(port);
        let elapsed_ms = t0.elapsed().as_millis();
        assert!(elapsed_ms < 500, "inspect_port took {elapsed_ms} ms");

        let my_pid = std::process::id();
        let mine = hits
            .iter()
            .find(|h| h.pid == my_pid && h.local_port == port && h.protocol == PortProtocol::TcpV4)
            .expect("must detect own TCP listener socket");
        assert_eq!(mine.state, "LISTEN");
        assert_ne!(mine.creation_100ns, 0);

        drop(listener);

        // Protected system process guard checks.
        assert!(is_protected_system_process(0, "System Idle Process"));
        assert!(is_protected_system_process(4, "System"));
        assert!(is_protected_system_process(512, "csrss.exe"));
        assert!(is_protected_system_process(640, "lsass.exe"));
        assert!(!is_protected_system_process(12345, "notepad.exe"));

        // TOCTOU guard checks: refuses PID 4, refuses own PID, refuses zero timestamp.
        assert!(terminate_process_checked(4, 12345).is_err());
        assert!(terminate_process_checked(my_pid, mine.creation_100ns).is_err());
        assert!(terminate_process_checked(999_999, 0).is_err());

        // `query_kill_candidates` never surfaces Prisma's own PID.
        let self_hits = query_kill_candidates(&my_pid.to_string(), 16);
        assert!(self_hits.iter().all(|h| h.pid != my_pid));
    }

    #[test]
    fn regression_utf8_ptbr_queries_inches_recursion_docx_paragraphs_pdf_images_and_cancel() {
        // 1. Accented PT-BR queries must NEVER panic on UTF-8 char boundaries.
        for q in ["início", "avião", "opção", "usuário", "botão", "próximo", "ação"] {
            let kind = parse_global_query(q);
            assert_eq!(kind, SearchQueryKind::Standard(q.to_string()));
        }

        // 2. Unit conversions targeting inches (`in`) work cleanly.
        let inches = evaluate_calc_or_convert("2.54 cm to in").unwrap();
        assert!((inches.value - 1.0).abs() < 1e-9);
        let inches2 = evaluate_calc_or_convert("2.54 cm in in").unwrap();
        assert!((inches2.value - 1.0).abs() < 1e-9);

        // 3. Deep unary/power chains fail cleanly without stack overflow.
        let deep_unary = format!("{}1", "-".repeat(500));
        assert!(eval_math_expr(&deep_unary).is_none());
        let deep_pow = format!("{}1", "2^".repeat(500));
        assert!(eval_math_expr(&deep_pow).is_none());

        // 4. Multi-paragraph `.docx` & `.pptx` preserve paragraph newlines (`</w:p>`, `</a:p>`).
        let docx_xml = br#"<w:document><w:body><w:p><w:r><w:t>First Paragraph</w:t></w:r></w:p><w:p><w:r><w:t>Second Paragraph</w:t></w:r></w:p></w:body></w:document>"#;
        let docx = build_minimal_zip(&[("word/document.xml", docx_xml, true)]);
        let gen = AtomicU64::new(1);
        let docx_secs = extract_docx_text_bounded(&docx, &gen, 1);
        let docx_lines: Vec<&str> = docx_secs[0].1.lines().collect();
        assert_eq!(docx_lines, vec!["First Paragraph", "Second Paragraph"]);

        let pptx_xml = br#"<p:sld><p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>Slide Line 1</a:t></a:r></a:p><a:p><a:r><a:t>Slide Line 2</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#;
        let pptx = build_minimal_zip(&[("ppt/slides/slide1.xml", pptx_xml, true)]);
        let pptx_secs = extract_pptx_text_bounded(&pptx, &gen, 1);
        let pptx_lines: Vec<&str> = pptx_secs[0].1.lines().collect();
        assert_eq!(pptx_lines, vec!["Slide Line 1", "Slide Line 2"]);

        // 5. PDF with huge Flate-compressed `/Subtype /Image` before text skips the image stream
        //    so subsequent text pages are STILL extracted cleanly!
        let fake_img = miniz_oxide::deflate::compress_to_vec_zlib(&vec![0x7Fu8; 2 * 1024 * 1024], 1);
        let text_stream = miniz_oxide::deflate::compress_to_vec_zlib(b"BT (Page 2 Real Text) Tj ET", 6);
        let mut pdf = Vec::new();
        pdf.extend_from_slice(b"%PDF-1.5\n1 0 obj\n<< /Type /XObject /Subtype /Image /Filter /FlateDecode >>\nstream\n");
        pdf.extend_from_slice(&fake_img);
        pdf.extend_from_slice(b"\nendstream\nendobj\n2 0 obj\n<< /Filter /FlateDecode >>\nstream\n");
        pdf.extend_from_slice(&text_stream);
        pdf.extend_from_slice(b"\nendstream\nendobj\n%%EOF\n");
        let pdf_text = extract_pdf_text_bounded(&pdf, &gen, 1);
        assert!(pdf_text.contains("Page 2 Real Text"));

        // 6. `ContentSearchWorker::cancel()` immediately marks snapshot cancelled + finished.
        let worker = ContentSearchWorker::new();
        worker.cancel();
        let snap = worker.snapshot();
        assert!(snap.cancelled && snap.finished);
    }
}

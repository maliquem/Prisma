//! Saúde dos caches de shaders (NVIDIA DXCache/GLCache/NV_Cache, DirectX D3DSCache, Steam)
//! e leitura/validação de `vrrFrameSplitBehavior` na chave de classe do driver NVIDIA.
//! Zero injeção; nunca segue junções/reparse points.

use std::collections::HashMap;
use std::ffi::c_void;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use windows::core::HSTRING;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FileDispositionInfo, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW,
    FindNextFileW, GetFileInformationByHandle, RemoveDirectoryW, SetFileInformationByHandle,
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_DISPOSITION_INFO, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_MODE,
    FIND_FIRST_EX_LARGE_FETCH, OPEN_EXISTING, WIN32_FIND_DATAW,
};

use super::reg::{self, Hive};

pub const DISPLAY_CLASS_KEY: &str = "SYSTEM\\CurrentControlSet\\Control\\Class\\{4d36e968-e325-11ce-bfc1-08002be10318}";
pub const VRR_SPLIT_VALUE: &str = "vrrFrameSplitBehavior";
/// Padrão do driver NVIDIA (dispara dobra LFC mais cedo, perto de 58–65 FPS).
pub const VRR_SPLIT_DEFAULT: u32 = 0x8000_0055;
/// Bit 16 ligado: espera o limite inferior real de VRR antes de dobrar quadros (reduz cintilação OLED/VRR).
pub const VRR_SPLIT_LOWEST_LFC: u32 = 0x8001_0055;

const WINDOWS_TO_UNIX_SECS: u64 = 11_644_473_600;
const MAX_SCAN_DEPTH: u8 = 64;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DirStats {
    pub bytes: u64,
    pub files: u32,
    pub newest_epoch_s: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NvDisplayReg {
    pub subkey: String,
    pub desc: String,
    pub driver_version: String,
    pub driver_date: String,
    pub driver_date_epoch_s: Option<u64>,
    pub vrr_frame_split: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheKind {
    NvDx,
    NvGl,
    NvLegacy,
    D3ds,
    Steam,
}

pub const ALL_CACHES: [CacheKind; 5] = [
    CacheKind::NvDx,
    CacheKind::NvGl,
    CacheKind::NvLegacy,
    CacheKind::D3ds,
    CacheKind::Steam,
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CacheSummary {
    pub kind: CacheKind,
    pub label: &'static str,
    pub path_hint: String,
    pub stats: DirStats,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CleanOutcome {
    pub freed_bytes: u64,
    pub removed_files: u32,
    pub skipped_locked: u32,
}

impl CleanOutcome {
    fn add(&mut self, other: CleanOutcome) {
        self.freed_bytes = self.freed_bytes.saturating_add(other.freed_bytes);
        self.removed_files = self.removed_files.saturating_add(other.removed_files);
        self.skipped_locked = self.skipped_locked.saturating_add(other.skipped_locked);
    }
}

/// Caminho seguro dos caches de shader do usuário em `%LOCALAPPDATA%`.
pub fn local_app_data() -> PathBuf {
    super::known_folder(&windows::Win32::UI::Shell::FOLDERID_LocalAppData)
}

pub fn nv_dx_cache_dir() -> PathBuf {
    local_app_data().join("NVIDIA\\DXCache")
}

pub fn nv_gl_cache_dir() -> PathBuf {
    local_app_data().join("NVIDIA\\GLCache")
}

pub fn nv_legacy_cache_dir() -> PathBuf {
    local_app_data().join("NVIDIA Corporation\\NV_Cache")
}

pub fn d3ds_cache_dir() -> PathBuf {
    local_app_data().join("D3DSCache")
}

pub fn amd_dx_cache_dir() -> PathBuf {
    local_app_data().join("AMD\\DxCache")
}

pub fn amd_gl_cache_dir() -> PathBuf {
    local_app_data().join("AMD\\GLCache")
}

pub fn cache_label(kind: CacheKind) -> &'static str {
    match kind {
        CacheKind::NvDx => "NVIDIA DXCache",
        CacheKind::NvGl => "NVIDIA GLCache",
        CacheKind::NvLegacy => "NV_Cache",
        CacheKind::D3ds => "DirectX D3DSCache",
        CacheKind::Steam => "Steam Shader Cache",
    }
}

pub fn cache_dirs(kind: CacheKind) -> Vec<PathBuf> {
    match kind {
        CacheKind::NvDx => vec![nv_dx_cache_dir()],
        CacheKind::NvGl => vec![nv_gl_cache_dir()],
        CacheKind::NvLegacy => vec![nv_legacy_cache_dir()],
        CacheKind::D3ds => vec![d3ds_cache_dir()],
        CacheKind::Steam => super::stores::steam_libraries()
            .into_iter()
            .map(|lib| lib.join("steamapps\\shadercache"))
            .collect(),
    }
}

fn dir_search_pattern(d: &Path) -> HSTRING {
    let base = if d.is_absolute() {
        super::mft::long_path_str(d)
    } else {
        d.to_string_lossy().replace('/', "\\")
    };
    let trimmed = base.trim_end_matches('\\');
    HSTRING::from(format!("{trimmed}\\*"))
}

#[inline]
fn is_dot_entry(name: &[u16]) -> bool {
    name[0] == b'.' as u16 && (name[1] == 0 || (name[1] == b'.' as u16 && name[2] == 0))
}

#[inline]
fn filetime_to_epoch_s(ft_low: u32, ft_high: u32) -> u64 {
    let ft = ((ft_high as u64) << 32) | (ft_low as u64);
    (ft / 10_000_000).saturating_sub(WINDOWS_TO_UNIX_SECS)
}

/// Varre uma pasta de cache em passada única via `FindFirstFileExW(FindExInfoBasic, FIND_FIRST_EX_LARGE_FETCH)`
/// sem syscalls extras por arquivo e sem seguir reparse points/junções.
pub fn scan_dir_stats(root: &Path, max_entries: usize, deadline: Instant) -> DirStats {
    let mut out = DirStats::default();
    if !root.is_dir() || super::is_link(root) {
        return out;
    }
    let mut seen = 0usize;
    let mut stack = vec![(root.to_path_buf(), 0u8)];
    while let Some((dir, depth)) = stack.pop() {
        if seen >= max_entries || Instant::now() >= deadline {
            break;
        }
        let pat = dir_search_pattern(&dir);
        let mut data = WIN32_FIND_DATAW::default();
        let Ok(h) = (unsafe {
            FindFirstFileExW(
                &pat,
                FindExInfoBasic,
                &mut data as *mut _ as *mut c_void,
                FindExSearchNameMatch,
                None,
                FIND_FIRST_EX_LARGE_FETCH,
            )
        }) else {
            continue;
        };
        let _fh = super::mft::FindHandle(h);
        loop {
            if !is_dot_entry(&data.cFileName) {
                seen += 1;
                if seen > max_entries || Instant::now() >= deadline {
                    break;
                }
                let attr = data.dwFileAttributes;
                if (attr & FILE_ATTRIBUTE_REPARSE_POINT.0) == 0 {
                    if (attr & FILE_ATTRIBUTE_DIRECTORY.0) != 0 {
                        if depth < MAX_SCAN_DEPTH {
                            stack.push((dir.join(super::from_wide(&data.cFileName)), depth + 1));
                        }
                    } else {
                        let sz = ((data.nFileSizeHigh as u64) << 32) | (data.nFileSizeLow as u64);
                        out.bytes = out.bytes.saturating_add(sz);
                        out.files = out.files.saturating_add(1);
                        let epoch_s = filetime_to_epoch_s(
                            data.ftLastWriteTime.dwLowDateTime,
                            data.ftLastWriteTime.dwHighDateTime,
                        );
                        out.newest_epoch_s = out.newest_epoch_s.max(epoch_s);
                    }
                }
            }
            if unsafe { FindNextFileW(h, &mut data) }.is_err() {
                break;
            }
        }
    }
    out
}

fn scan_steam_dirs(libs: &[PathBuf], max_entries: usize, deadline: Instant) -> DirStats {
    let mut total = DirStats::default();
    if libs.is_empty() {
        return total;
    }
    let per_lib = (max_entries / libs.len()).max(500);
    for lib in libs {
        if Instant::now() >= deadline {
            break;
        }
        let st = scan_dir_stats(&lib.join("steamapps\\shadercache"), per_lib, deadline);
        total.bytes = total.bytes.saturating_add(st.bytes);
        total.files = total.files.saturating_add(st.files);
        total.newest_epoch_s = total.newest_epoch_s.max(st.newest_epoch_s);
    }
    total
}

/// Soma somente leitura de `<SteamLib>\steamapps\shadercache` em todas as bibliotecas Steam.
pub fn scan_steam_shadercache(max_entries: usize, deadline: Instant) -> DirStats {
    let libs = super::stores::steam_libraries();
    scan_steam_dirs(&libs, max_entries, deadline)
}

/// Lê estatísticas detalhadas dos 5 principais caches de shader (NVIDIA, DirectX e Steam).
pub fn scan_all_caches(max_entries_per_cache: usize, budget: Duration) -> Vec<CacheSummary> {
    let deadline = Instant::now() + budget;
    ALL_CACHES
        .iter()
        .map(|&kind| {
            let (path_hint, stats) = match kind {
                CacheKind::Steam => {
                    let libs = super::stores::steam_libraries();
                    let hint = if libs.is_empty() {
                        "Steam\\steamapps\\shadercache".to_string()
                    } else if libs.len() == 1 {
                        libs[0].join("steamapps\\shadercache").to_string_lossy().into_owned()
                    } else {
                        format!("{} bibliotecas Steam", libs.len())
                    };
                    (hint, scan_steam_dirs(&libs, max_entries_per_cache, deadline))
                }
                _ => {
                    let dir = cache_dirs(kind).into_iter().next().unwrap_or_default();
                    let hint = dir.to_string_lossy().into_owned();
                    let st = scan_dir_stats(&dir, max_entries_per_cache, deadline);
                    (hint, st)
                }
            };
            CacheSummary {
                kind,
                label: cache_label(kind),
                path_hint,
                stats,
            }
        })
        .collect()
}

/// Abre um arquivo regular de forma estritamente exclusiva (`share_mode = 0`), sem seguir reparse points.
/// Falha se qualquer processo (jogo, navegador, DWM) mantiver um handle aberto — inclusive com `FILE_SHARE_DELETE`.
fn open_exclusive_for_delete(path: &Path) -> Option<OwnedHandle> {
    const DELETE_ACCESS: u32 = 0x0001_0000;
    let lp = HSTRING::from(super::mft::long_path_str(path));
    let h = unsafe {
        CreateFileW(
            &lp,
            DELETE_ACCESS | FILE_READ_ATTRIBUTES.0,
            FILE_SHARE_MODE(0),
            None,
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
    }
    .ok()?;
    let owned = unsafe { OwnedHandle::from_raw_handle(h.0) };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(HANDLE(owned.as_raw_handle()), &mut info) }.is_err() {
        return None;
    }
    if (info.dwFileAttributes & (FILE_ATTRIBUTE_REPARSE_POINT.0 | FILE_ATTRIBUTE_DIRECTORY.0)) != 0 {
        return None;
    }
    Some(owned)
}

fn mark_handle_deleted(h: &OwnedHandle) -> bool {
    let disp = FILE_DISPOSITION_INFO { DeleteFile: true.into() };
    unsafe {
        SetFileInformationByHandle(
            HANDLE(h.as_raw_handle()),
            FileDispositionInfo,
            &disp as *const _ as *const c_void,
            std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    }
    .is_ok()
}

/// Remove o conteúdo de uma pasta de cache sem seguir reparse points e ignorando arquivos travados.
pub fn clean_dir_safe(root: &Path) -> CleanOutcome {
    let mut out = CleanOutcome::default();
    let normal_depth = root.components().filter(|c| matches!(c, Component::Normal(_))).count();
    if !root.is_dir()
        || !root.is_absolute()
        || normal_depth < 2
        || root.components().any(|c| matches!(c, Component::ParentDir | Component::CurDir))
        || root.ancestors().any(super::is_link)
    {
        return out;
    }
    clean_dir_inner(root, 0, &mut out);
    out
}

fn clean_dir_inner(dir: &Path, depth: u8, out: &mut CleanOutcome) {
    if depth >= MAX_SCAN_DEPTH || super::is_link(dir) {
        return;
    }
    let pat = dir_search_pattern(dir);
    let mut data = WIN32_FIND_DATAW::default();
    let Ok(h) = (unsafe {
        FindFirstFileExW(
            &pat,
            FindExInfoBasic,
            &mut data as *mut _ as *mut c_void,
            FindExSearchNameMatch,
            None,
            FIND_FIRST_EX_LARGE_FETCH,
        )
    }) else {
        return;
    };
    let mut subdirs = Vec::new();
    let mut files = Vec::new();
    {
        let _fh = super::mft::FindHandle(h);
        loop {
            if !is_dot_entry(&data.cFileName) {
                let attr = data.dwFileAttributes;
                if (attr & FILE_ATTRIBUTE_REPARSE_POINT.0) == 0 {
                    let name = super::from_wide(&data.cFileName);
                    let child = dir.join(name);
                    if (attr & FILE_ATTRIBUTE_DIRECTORY.0) != 0 {
                        subdirs.push(child);
                    } else {
                        let sz = ((data.nFileSizeHigh as u64) << 32) | (data.nFileSizeLow as u64);
                        files.push((child, sz));
                    }
                }
            }
            if unsafe { FindNextFileW(h, &mut data) }.is_err() {
                break;
            }
        }
    }
    // Em NVIDIA DXCache/GLCache, `.bin` e `.toc` com o mesmo stem formam um par indivisível:
    // só remove se ambos abrirem com acesso exclusivo, evitando corromper entradas de processos ativos.
    let mut paired: HashMap<String, Vec<usize>> = HashMap::new();
    for (idx, (file, _)) in files.iter().enumerate() {
        let is_pair_ext = file
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("bin") || e.eq_ignore_ascii_case("toc"));
        if is_pair_ext {
            if let Some(stem) = file.file_stem().and_then(|s| s.to_str()) {
                paired.entry(stem.to_ascii_lowercase()).or_default().push(idx);
            }
        }
    }
    let mut handled = vec![false; files.len()];
    for indices in paired.values() {
        if indices.len() < 2 {
            continue;
        }
        for &idx in indices {
            handled[idx] = true;
        }
        let mut opens = Vec::with_capacity(indices.len());
        let mut all_ok = true;
        for &idx in indices {
            if let Some(oh) = open_exclusive_for_delete(&files[idx].0) {
                opens.push((idx, oh));
            } else {
                all_ok = false;
                break;
            }
        }
        if all_ok {
            for (idx, oh) in opens {
                if mark_handle_deleted(&oh) {
                    out.freed_bytes = out.freed_bytes.saturating_add(files[idx].1);
                    out.removed_files = out.removed_files.saturating_add(1);
                } else {
                    out.skipped_locked = out.skipped_locked.saturating_add(1);
                }
            }
        } else {
            out.skipped_locked = out.skipped_locked.saturating_add(indices.len() as u32);
        }
    }
    for (idx, (file, sz)) in files.into_iter().enumerate() {
        if handled[idx] {
            continue;
        }
        if let Some(oh) = open_exclusive_for_delete(&file) {
            if mark_handle_deleted(&oh) {
                out.freed_bytes = out.freed_bytes.saturating_add(sz);
                out.removed_files = out.removed_files.saturating_add(1);
            } else {
                out.skipped_locked = out.skipped_locked.saturating_add(1);
            }
        } else {
            out.skipped_locked = out.skipped_locked.saturating_add(1);
        }
    }
    for sub in subdirs {
        clean_dir_inner(&sub, depth + 1, out);
        let lp = HSTRING::from(super::mft::long_path_str(&sub));
        let _ = unsafe { RemoveDirectoryW(&lp) };
    }
}

/// Limpa seletivamente um dos caches de shader conhecidos.
pub fn clean_cache(kind: CacheKind) -> CleanOutcome {
    let mut total = CleanOutcome::default();
    for dir in cache_dirs(kind) {
        total.add(clean_dir_safe(&dir));
    }
    total
}

/// Limpa todos os 5 caches de shader em uma passada segura.
pub fn clean_all_caches() -> CleanOutcome {
    let mut total = CleanOutcome::default();
    for kind in ALL_CACHES {
        total.add(clean_cache(kind));
    }
    total
}

/// Confere formato estrito de subchave de classe de vídeo (`0000`..`9999`).
pub fn is_valid_display_subkey(sub: &str) -> bool {
    sub.len() == 4 && sub.bytes().all(|b| b.is_ascii_digit())
}

/// Confere se a subchave pertence a um driver NVIDIA antes de qualquer escrita em HKLM.
pub fn is_nvidia_display_subkey(sub: &str) -> bool {
    if !is_valid_display_subkey(sub) {
        return false;
    }
    let full = format!("{DISPLAY_CLASS_KEY}\\{sub}");
    reg::text(Hive::Machine, &full, "ProviderName")
        .is_some_and(|p| p.to_ascii_lowercase().contains("nvidia"))
}

/// Localiza a subchave ativa do adaptador NVIDIA em `Control\Class\{4d36e968-...}`.
pub fn find_nvidia_display_reg() -> Option<NvDisplayReg> {
    for sub in reg::subkeys(Hive::Machine, DISPLAY_CLASS_KEY) {
        if !is_valid_display_subkey(&sub) {
            continue;
        }
        let full = format!("{DISPLAY_CLASS_KEY}\\{sub}");
        let Some(prov) = reg::text(Hive::Machine, &full, "ProviderName") else { continue };
        if !prov.to_ascii_lowercase().contains("nvidia") {
            continue;
        }
        let desc = reg::text(Hive::Machine, &full, "DriverDesc").unwrap_or_default();
        if desc.is_empty() {
            continue;
        }
        let driver_version = reg::text(Hive::Machine, &full, "DriverVersion").unwrap_or_default();
        let driver_date = reg::text(Hive::Machine, &full, "DriverDate").unwrap_or_default();
        let driver_date_epoch_s = parse_driver_date_epoch(&driver_date);
        let vrr_frame_split = reg::dword(Hive::Machine, &full, VRR_SPLIT_VALUE);
        return Some(NvDisplayReg {
            subkey: sub,
            desc,
            driver_version,
            driver_date,
            driver_date_epoch_s,
            vrr_frame_split,
        });
    }
    None
}

pub fn vrr_split_is_lowest(val: Option<u32>) -> bool {
    val == Some(VRR_SPLIT_LOWEST_LFC)
}

/// Converte `DriverDate` do registro (`MM-DD-YYYY` ou `M-D-YYYY`) em segundos Unix aproximados (UTC 00:00).
pub fn parse_driver_date_epoch(raw: &str) -> Option<u64> {
    let mut parts = raw.trim().split('-');
    let month: u32 = parts.next()?.parse().ok()?;
    let day: u32 = parts.next()?.parse().ok()?;
    let year: i32 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) || !(1990..=2100).contains(&year) {
        return None;
    }
    // Fórmula civil de Howard Hinnant (dias desde 1970-01-01).
    let y = year - i32::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u32;
    let m = month as i32 + if month > 2 { -3 } else { 9 };
    let doy = (153 * m as u32 + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era as i64 * 146_097 + doe as i64 - 719_468;
    (days >= 0).then_some(days as u64 * 86_400)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_display_subkey_strictly() {
        assert!(is_valid_display_subkey("0000"));
        assert!(is_valid_display_subkey("0012"));
        assert!(!is_valid_display_subkey("000"));
        assert!(!is_valid_display_subkey("00000"));
        assert!(!is_valid_display_subkey("000a"));
        assert!(!is_valid_display_subkey("..\\x"));
    }

    #[test]
    fn parses_windows_driver_date_to_epoch() {
        // 2026-01-01 00:00:00 UTC = 1767225600
        assert_eq!(parse_driver_date_epoch("1-1-2026"), Some(1_767_225_600));
        assert_eq!(parse_driver_date_epoch("01-01-2026"), Some(1_767_225_600));
        assert!(parse_driver_date_epoch("13-01-2026").is_none());
        assert!(parse_driver_date_epoch("bad").is_none());
    }

    #[test]
    fn scans_temp_cache_stats_without_following_links() {
        let base = std::env::temp_dir().join(format!("prisma_sc_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("sub")).unwrap();
        std::fs::write(base.join("a.bin"), vec![0u8; 1024]).unwrap();
        std::fs::write(base.join("sub\\b.bin"), vec![0u8; 2048]).unwrap();
        let st = scan_dir_stats(&base, 100, Instant::now() + Duration::from_secs(2));
        assert_eq!(st.bytes, 3072);
        assert_eq!(st.files, 2);
        assert!(st.newest_epoch_s > 1_600_000_000);

        // Limite `max_entries` respeitado sem travar.
        let capped = scan_dir_stats(&base, 1, Instant::now() + Duration::from_secs(2));
        assert!(capped.files <= 1);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn clean_dir_safe_skips_locked_files_and_preserves_root() {
        let base = std::env::temp_dir().join(format!("prisma_sc_clean_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("nested")).unwrap();
        let free_file = base.join("nested\\free.bin");
        let locked_file = base.join("locked.bin");
        std::fs::write(&free_file, vec![7u8; 1500]).unwrap();
        std::fs::write(&locked_file, vec![9u8; 900]).unwrap();

        // Trava o arquivo sem FILE_SHARE_DELETE (share_mode 1), impedindo remove_file enquanto aberto.
        use std::os::windows::fs::OpenOptionsExt;
        let held = std::fs::OpenOptions::new().read(true).share_mode(1).open(&locked_file).unwrap();
        let res = clean_dir_safe(&base);
        drop(held);

        assert_eq!(res.removed_files, 1);
        assert_eq!(res.freed_bytes, 1500);
        assert_eq!(res.skipped_locked, 1);
        assert!(base.is_dir(), "raiz do cache deve ser preservada");
        assert!(!free_file.exists());
        assert!(locked_file.exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn clean_dir_safe_preserves_share_delete_and_bin_toc_siblings() {
        let base = std::env::temp_dir().join(format!("prisma_sc_pair_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let active_bin = base.join("live.bin");
        let active_toc = base.join("live.toc");
        let stale_bin = base.join("stale.bin");
        let stale_toc = base.join("stale.toc");
        std::fs::write(&active_bin, vec![1u8; 512]).unwrap();
        std::fs::write(&active_toc, vec![2u8; 256]).unwrap();
        std::fs::write(&stale_bin, vec![3u8; 1024]).unwrap();
        std::fs::write(&stale_toc, vec![4u8; 128]).unwrap();

        // Mesmo com FILE_SHARE_READ|WRITE|DELETE (7), um arquivo aberto por jogo/DWM não pode ser removido,
        // nem seu companheiro `.toc`.
        use std::os::windows::fs::OpenOptionsExt;
        let held = std::fs::OpenOptions::new().read(true).share_mode(7).open(&active_bin).unwrap();
        let res = clean_dir_safe(&base);
        drop(held);

        assert_eq!(res.removed_files, 2);
        assert_eq!(res.freed_bytes, 1152);
        assert_eq!(res.skipped_locked, 2);
        assert!(active_bin.exists());
        assert!(active_toc.exists());
        assert!(!stale_bin.exists());
        assert!(!stale_toc.exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn all_caches_metadata_is_consistent() {
        assert_eq!(ALL_CACHES.len(), 5);
        for k in ALL_CACHES {
            assert!(!cache_label(k).is_empty());
        }
    }

    #[test]
    fn recognizes_vrr_split_lowest_flag() {
        assert!(!vrr_split_is_lowest(None));
        assert!(!vrr_split_is_lowest(Some(VRR_SPLIT_DEFAULT)));
        assert!(vrr_split_is_lowest(Some(VRR_SPLIT_LOWEST_LFC)));
    }
}

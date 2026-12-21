//! Limpeza segura categorizada de armazenamento e localizador de duplicados em 3 etapas.
//! Zero travessia de junções/symlinks, respeito estrito a `erase::protected()` e zero hidratação
//! de arquivos em nuvem (OneDrive / Google Drive / Prisma Drive).

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, HANDLE, INVALID_HANDLE_VALUE,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FindFirstFileExW, FindExInfoBasic, FindExSearchNameMatch, GetFileAttributesW,
    GetFileInformationByHandle, GetFinalPathNameByHandleW, SetFileAttributesW,
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAGS_AND_ATTRIBUTES, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_NO_RECALL,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_NAME_NORMALIZED, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FIND_FIRST_EX_FLAGS, INVALID_FILE_ATTRIBUTES, OPEN_EXISTING, WIN32_FIND_DATAW,
};
use windows::Win32::UI::Shell::{
    SHEmptyRecycleBinW, SHQueryRecycleBinW, FOLDERID_LocalAppData, FOLDERID_Profile,
    FOLDERID_ProgramData, SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI, SHERB_NOSOUND, SHQUERYRBINFO,
};

use super::{erase, mft, shadercache, Sha};

const DAY_SECS: u64 = 86_400;
const DEV_MAX_DEPTH: usize = 5;
const DEV_MAX_DIRS: usize = 12_000;
const DEV_TIME_BUDGET: Duration = Duration::from_secs(6);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CategoryId {
    TempOld,
    UpdatesAndCrash,
    ShaderCaches,
    RecycleBin,
    DevArtifacts,
}

#[derive(Clone, Debug)]
pub struct CleanEntry {
    pub path: PathBuf,
    pub bytes: u64,
    pub is_dir: bool,
    pub allow_win_cache: bool,
}

#[derive(Clone, Debug)]
pub struct CleanCategory {
    pub id: CategoryId,
    pub name: String,
    pub desc: String,
    pub bytes: u64,
    pub files: u64,
    pub checked: bool,
    pub needs_admin: bool,
    pub items: Vec<CleanEntry>,
}

#[derive(Clone, Debug, Default)]
pub struct CleanReport {
    pub freed_bytes: u64,
    pub removed_items: u64,
    pub skipped_locked: u64,
    pub errors: Vec<String>,
}

#[derive(Default)]
pub struct CleanProgress {
    pub done: AtomicU64,
    pub total: AtomicU64,
    pub running: AtomicBool,
    pub cancel: AtomicBool,
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn norm_path(p: &Path) -> String {
    let s = p.to_string_lossy().replace('/', "\\");
    let s = if let Some(r) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{r}")
    } else {
        s.strip_prefix(r"\\?\").map_or(s.clone(), str::to_string)
    };
    s.trim_end_matches('\\').to_lowercase()
}

fn is_prisma_active_temp(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    low.starts_with("prisma-") || low.starts_with("prisma_")
}

fn is_locked_err(e: &std::io::Error) -> bool {
    matches!(e.raw_os_error(), Some(5 | 32 | 33)) || e.kind() == std::io::ErrorKind::PermissionDenied
}

struct HandleGuard(HANDLE);

impl Drop for HandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0 .0.is_null() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

/// Verifica se um caminho existente é junção/symlink (reparse point substituto) usando `\\?\`.
/// Se não existir (`NotFound`), retorna `Ok(false)`; se houver erro inesperado, falha fechado (`Err`).
fn check_surrogate_reparse(path: &Path) -> Result<bool, ()> {
    let wide = HSTRING::from(mft::long_path_str(path));
    let attr = unsafe { GetFileAttributesW(&wide) };
    if attr == INVALID_FILE_ATTRIBUTES {
        let err = unsafe { GetLastError() };
        if err == ERROR_FILE_NOT_FOUND || err == ERROR_PATH_NOT_FOUND {
            return Ok(false);
        }
        return Err(());
    }
    if (attr & FILE_ATTRIBUTE_REPARSE_POINT.0) == 0 {
        return Ok(false);
    }
    let mut d = WIN32_FIND_DATAW::default();
    let Ok(h) = (unsafe {
        FindFirstFileExW(
            &wide,
            FindExInfoBasic,
            &mut d as *mut _ as *mut c_void,
            FindExSearchNameMatch,
            None,
            FIND_FIRST_EX_FLAGS(0),
        )
    }) else {
        return Err(());
    };
    let _fh = mft::FindHandle(h);
    Ok((d.dwReserved0 & mft::REPARSE_SURROGATE_BIT) != 0)
}

fn is_safe_clean_path(path: &Path, pr: &erase::Protected, allow_win_cache: bool) -> bool {
    if path.as_os_str().is_empty()
        || !path.is_absolute()
        || path.components().any(|c| matches!(c, Component::ParentDir | Component::CurDir))
    {
        return false;
    }
    if erase::refusal(path, pr).is_none() {
        return true;
    }
    if !allow_win_cache {
        return false;
    }
    let norm = norm_path(path);
    let data = norm_path(&crate::config::data_dir());
    if !data.is_empty() && (norm == data || norm.strip_prefix(&data).is_some_and(|r| r.starts_with('\\'))) {
        return false;
    }
    let win = super::windows_dir();
    let allowed_roots = [
        norm_path(&win.join("Temp")),
        norm_path(&win.join("SoftwareDistribution\\Download")),
    ];
    allowed_roots.iter().any(|root| {
        !root.is_empty()
            && norm
                .strip_prefix(root.as_str())
                .is_some_and(|rest| rest.starts_with('\\') && rest.len() > 1)
    })
}

/// Valida se `path` é um alvo seguro para limpeza:
/// - Exige caminho absoluto sem `.` nem `..` (traversal).
/// - Rejeita junção/symlink no alvo ou em qualquer ancestral existente (fail-closed).
/// - Exige `erase::refusal(path, pr).is_none()` para todo caminho geral.
/// - Para `allow_win_cache == true`, libera exclusivamente descendentes diretos dentro de
///   `<Windows>\Temp\*` ou `<Windows>\SoftwareDistribution\Download\*` (nunca as raízes).
pub fn is_safe_clean_target(path: &Path, pr: &erase::Protected, allow_win_cache: bool) -> bool {
    if !is_safe_clean_path(path, pr, allow_win_cache) {
        return false;
    }
    // Verifica o alvo e todos os ancestrais (até a raiz do volume) contra junções/symlinks.
    for anc in path.ancestors() {
        if anc.parent().is_none() {
            break;
        }
        match check_surrogate_reparse(anc) {
            Ok(false) => {}
            _ => return false,
        }
    }
    true
}

/// Validação ao vivo pré-exclusão com handle aberto (`FILE_FLAG_OPEN_REPARSE_POINT`) +
/// `GetFinalPathNameByHandleW`, eliminando TOCTOU de troca de ancestral por junção e evitando nuvem.
/// Retorna `Ok(true)` se seguro para apagar, `Ok(false)` se já sumiu (`NotFound`), `Err(())` se recusado.
fn verify_live_clean_target(path: &Path, pr: &erase::Protected, allow_win_cache: bool) -> Result<bool, ()> {
    if !is_safe_clean_target(path, pr, allow_win_cache) {
        return Err(());
    }
    let lp = mft::long_path_str(path);
    let wide = HSTRING::from(&lp);
    let h = match unsafe {
        CreateFileW(
            &wide,
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
    } {
        Ok(h) if h != INVALID_HANDLE_VALUE => HandleGuard(h),
        _ => {
            let err = unsafe { GetLastError() };
            if err == ERROR_FILE_NOT_FOUND || err == ERROR_PATH_NOT_FOUND {
                return Ok(false);
            }
            return Err(());
        }
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(h.0, &mut info) }.is_err() {
        return Err(());
    }
    if (info.dwFileAttributes & mft::CLOUD_ATTR_MASK) != 0 {
        return Err(());
    }
    if (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0 {
        if check_surrogate_reparse(path) != Ok(false) {
            return Err(());
        }
    }
    let mut buf = vec![0u16; 1024];
    let n = unsafe { GetFinalPathNameByHandleW(h.0, &mut buf, FILE_NAME_NORMALIZED) } as usize;
    if n == 0 {
        return Err(());
    }
    if n >= buf.len() {
        buf.resize(n + 1, 0);
        let n2 = unsafe { GetFinalPathNameByHandleW(h.0, &mut buf, FILE_NAME_NORMALIZED) } as usize;
        if n2 == 0 || n2 >= buf.len() {
            return Err(());
        }
        buf.truncate(n2);
    } else {
        buf.truncate(n);
    }
    let resolved_raw = String::from_utf16_lossy(&buf);
    let resolved_clean = if let Some(unc) = resolved_raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else {
        resolved_raw.strip_prefix(r"\\?\").unwrap_or(&resolved_raw).to_string()
    };
    if !is_safe_clean_path(Path::new(&resolved_clean), pr, allow_win_cache) {
        return Err(());
    }
    Ok(true)
}

fn remove_file_safe(path: &Path) -> std::io::Result<()> {
    let lp = mft::long_path_str(path);
    match std::fs::remove_file(&lp) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            // Tenta remover atributo READONLY antes de desistir como bloqueado.
            let wide = HSTRING::from(&lp);
            let attr = unsafe { GetFileAttributesW(&wide) };
            if attr != INVALID_FILE_ATTRIBUTES && (attr & FILE_ATTRIBUTE_READONLY.0) != 0 {
                let _ = unsafe { SetFileAttributesW(&wide, FILE_FLAGS_AND_ATTRIBUTES(attr & !FILE_ATTRIBUTE_READONLY.0)) };
                match std::fs::remove_file(&lp) {
                    Ok(()) => return Ok(()),
                    Err(e2) if e2.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                    Err(e2) => return Err(e2),
                }
            }
            Err(e)
        }
        Err(e) => Err(e),
    }
}

/// Consulta ao vivo o tamanho (bytes) e a quantidade de itens da Lixeira do Windows.
pub fn query_recycle_bin() -> (u64, u64) {
    let mut info = SHQUERYRBINFO {
        cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32,
        ..Default::default()
    };
    if unsafe { SHQueryRecycleBinW(PCWSTR::null(), &mut info) }.is_ok() {
        (info.i64Size.max(0) as u64, info.i64NumItems.max(0) as u64)
    } else {
        (0, 0)
    }
}

/// Esvazia a Lixeira do Windows silenciosamente (sem confirmação, progresso ou som).
pub fn empty_recycle_bin() -> Result<(), String> {
    let (bytes, items) = query_recycle_bin();
    if bytes == 0 && items == 0 {
        return Ok(());
    }
    unsafe {
        SHEmptyRecycleBinW(
            None,
            PCWSTR::null(),
            SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND,
        )
    }
    .map_err(|e| format!("Não foi possível esvaziar a Lixeira: {e}"))
}

/// Coleta arquivos dentro de `root` sem seguir junções/symlinks nem hidratar arquivos em nuvem.
fn collect_files_under(
    root: &Path,
    min_age_secs: u64,
    now: u64,
    ext_filter: Option<&str>,
    skip_prisma: bool,
    allow_win_cache: bool,
    pr: &erase::Protected,
    cancel: &AtomicBool,
    out: &mut Vec<CleanEntry>,
) {
    if !root.is_dir() || super::is_link(root) {
        return;
    }
    let mut stack = vec![root.to_path_buf()];
    let mut visited = 0usize;
    while let Some(dir) = stack.pop() {
        if cancel.load(Ordering::Relaxed) || visited >= 40_000 {
            break;
        }
        visited += 1;
        let Some((entries, names)) = mft::read_dir_win32(&dir, false) else { continue };
        for e in entries {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            if e.is_surrogate || e.is_cloud {
                continue;
            }
            let off = e.name_off as usize;
            let len = e.name_len as usize;
            let Ok(name) = std::str::from_utf8(&names[off..off + len]) else { continue };
            if skip_prisma && is_prisma_active_temp(name) {
                continue;
            }
            let child = dir.join(name);
            if e.is_dir {
                stack.push(child);
                continue;
            }
            if let Some(want_ext) = ext_filter {
                let has_ext = child
                    .extension()
                    .and_then(|s| s.to_str())
                    .is_some_and(|s| s.eq_ignore_ascii_case(want_ext));
                if !has_ext {
                    continue;
                }
            }
            if min_age_secs > 0 {
                let mtime = e.mtime as u64;
                if mtime == 0 || now.saturating_sub(mtime) < min_age_secs {
                    continue;
                }
            }
            if is_safe_clean_target(&child, pr, allow_win_cache) {
                out.push(CleanEntry {
                    path: child,
                    bytes: e.size,
                    is_dir: false,
                    allow_win_cache,
                });
            }
        }
    }
}

/// Soma tamanho, contagem de arquivos e `mtime` mais recente sob uma pasta de artefato sem seguir links.
/// Falha fechado (`None`) se cancelado, expirar o orçamento de tempo ou atingir o limite de pastas.
fn measure_artifact_dir(root: &Path, cancel: &AtomicBool, deadline: Instant) -> Option<(u64, u64, u64)> {
    let mut bytes = 0u64;
    let mut files = 0u64;
    let mut newest = 0u64;
    let mut stack = vec![root.to_path_buf()];
    let mut dirs_seen = 0usize;
    while let Some(dir) = stack.pop() {
        if cancel.load(Ordering::Relaxed) || Instant::now() >= deadline || dirs_seen >= 8_000 {
            return None;
        }
        dirs_seen += 1;
        let Some((entries, names)) = mft::read_dir_win32(&dir, false) else { return None };
        for e in entries {
            if e.is_surrogate {
                continue;
            }
            newest = newest.max(e.mtime as u64);
            if e.is_dir {
                let off = e.name_off as usize;
                let len = e.name_len as usize;
                if let Ok(name) = std::str::from_utf8(&names[off..off + len]) {
                    stack.push(dir.join(name));
                }
            } else if !e.is_cloud {
                bytes = bytes.saturating_add(e.size);
                files = files.saturating_add(1);
            }
        }
    }
    Some((bytes, files, newest))
}

/// Varre raízes de código do usuário buscando artefatos regeneráveis antigos (`> min_age_days`):
/// `target/` (somente ao lado de `Cargo.toml`), `node_modules/` (ao lado de `package.json`) e `__pycache__/`.
pub fn scan_dev_artifacts_in(
    roots: &[PathBuf],
    now: u64,
    min_age_days: u64,
    cancel: &AtomicBool,
) -> Vec<CleanEntry> {
    let pr = erase::protected();
    let min_age_secs = min_age_days.saturating_mul(DAY_SECS);
    let deadline = Instant::now() + DEV_TIME_BUDGET;
    let mut out = Vec::new();
    let mut seen_dirs = 0usize;
    let mut stack: Vec<(PathBuf, usize)> = roots
        .iter()
        .filter(|r| r.is_dir() && !super::is_link(r))
        .cloned()
        .map(|r| (r, 0usize))
        .collect();

    while let Some((dir, depth)) = stack.pop() {
        if cancel.load(Ordering::Relaxed) || Instant::now() >= deadline || seen_dirs >= DEV_MAX_DIRS {
            break;
        }
        seen_dirs += 1;
        let Some((entries, names)) = mft::read_dir_win32(&dir, false) else { continue };

        let mut cargo_mtime = 0u64;
        let mut pkg_mtime = 0u64;
        let mut has_cargo = false;
        let mut has_pkg = false;
        for e in &entries {
            if e.is_dir {
                continue;
            }
            let off = e.name_off as usize;
            let len = e.name_len as usize;
            let Ok(name) = std::str::from_utf8(&names[off..off + len]) else { continue };
            if name.eq_ignore_ascii_case("Cargo.toml") {
                has_cargo = true;
                cargo_mtime = cargo_mtime.max(e.mtime as u64);
            } else if name.eq_ignore_ascii_case("package.json") {
                has_pkg = true;
                pkg_mtime = pkg_mtime.max(e.mtime as u64);
            }
        }

        for e in &entries {
            if cancel.load(Ordering::Relaxed) || Instant::now() >= deadline {
                break;
            }
            if !e.is_dir || e.is_surrogate {
                continue;
            }
            let off = e.name_off as usize;
            let len = e.name_len as usize;
            let Ok(name) = std::str::from_utf8(&names[off..off + len]) else { continue };
            let low = name.to_ascii_lowercase();
            if matches!(low.as_str(), ".git" | ".hg" | ".svn" | "appdata" | "windows" | "$recycle.bin") {
                continue;
            }
            let child = dir.join(name);
            let matched_manifest = match low.as_str() {
                "target" if has_cargo => Some(cargo_mtime),
                "node_modules" if has_pkg => Some(pkg_mtime),
                "__pycache__" => Some(0u64),
                _ => None,
            };
            if let Some(manifest_mtime) = matched_manifest {
                if !is_safe_clean_target(&child, &pr, false) {
                    continue;
                }
                let Some((bytes, files, newest)) = measure_artifact_dir(&child, cancel, deadline) else {
                    continue;
                };
                let latest = newest.max(e.mtime as u64).max(manifest_mtime);
                if files > 0 && latest > 0 && now.saturating_sub(latest) >= min_age_secs {
                    out.push(CleanEntry {
                        path: child,
                        bytes,
                        is_dir: true,
                        allow_win_cache: false,
                    });
                }
            } else if depth < DEV_MAX_DEPTH {
                stack.push((child, depth + 1));
            }
        }
    }
    out.sort_unstable_by_key(|e| std::cmp::Reverse(e.bytes));
    out
}

fn default_dev_roots() -> Vec<PathBuf> {
    let profile = super::known_folder(&FOLDERID_Profile);
    let mut roots = Vec::new();
    for sub in ["Documents", "Desktop", "Downloads", "source", "Projects", "dev", "src", "code", "workspace"] {
        let p = profile.join(sub);
        if p.is_dir() && !super::is_link(&p) {
            roots.push(p);
        }
    }
    let c_src = PathBuf::from(r"C:\src");
    if c_src.is_dir() && !super::is_link(&c_src) {
        roots.push(c_src);
    }
    roots
}

/// Analisa as 5 categorias seguras de limpeza em segundo plano.
pub fn scan_cleanable(cancel: &AtomicBool, progress: Option<&CleanProgress>) -> Vec<CleanCategory> {
    let now = now_secs();
    let pr = erase::protected();
    let win = super::windows_dir();
    let local_app = super::known_folder(&FOLDERID_LocalAppData);
    let prog_data = super::known_folder(&FOLDERID_ProgramData);

    if let Some(p) = progress {
        p.done.store(0, Ordering::Relaxed);
        p.total.store(5, Ordering::Relaxed);
    }

    // 1. Temporários antigos (> 24 h)
    let mut temp_items = Vec::new();
    let user_temp = std::env::temp_dir();
    collect_files_under(&user_temp, DAY_SECS, now, None, true, false, &pr, cancel, &mut temp_items);
    let win_temp = win.join("Temp");
    collect_files_under(&win_temp, DAY_SECS, now, None, true, true, &pr, cancel, &mut temp_items);
    let temp_bytes: u64 = temp_items.iter().map(|i| i.bytes).sum();
    let temp_files = temp_items.len() as u64;
    if let Some(p) = progress {
        p.done.store(1, Ordering::Relaxed);
    }

    // 2. Caches de Atualização & Relatórios de Erro
    let mut upd_items = Vec::new();
    collect_files_under(&win.join("SoftwareDistribution\\Download"), 0, now, None, false, true, &pr, cancel, &mut upd_items);
    collect_files_under(&local_app.join("CrashDumps"), 30 * DAY_SECS, now, Some("dmp"), false, false, &pr, cancel, &mut upd_items);
    collect_files_under(&prog_data.join("Microsoft\\Windows\\WER\\ReportArchive"), 0, now, None, false, false, &pr, cancel, &mut upd_items);
    collect_files_under(&prog_data.join("Microsoft\\Windows\\WER\\ReportQueue"), 0, now, None, false, false, &pr, cancel, &mut upd_items);
    collect_files_under(&local_app.join("Microsoft\\Windows\\WER\\ReportArchive"), 0, now, None, false, false, &pr, cancel, &mut upd_items);
    collect_files_under(&local_app.join("Microsoft\\Windows\\WER\\ReportQueue"), 0, now, None, false, false, &pr, cancel, &mut upd_items);
    let upd_bytes: u64 = upd_items.iter().map(|i| i.bytes).sum();
    let upd_files = upd_items.len() as u64;
    if let Some(p) = progress {
        p.done.store(2, Ordering::Relaxed);
    }

    // 3. Caches de Shaders & GPU
    let mut shader_items = Vec::new();
    for dir in [
        shadercache::d3ds_cache_dir(),
        shadercache::nv_dx_cache_dir(),
        shadercache::nv_gl_cache_dir(),
        shadercache::nv_legacy_cache_dir(),
        shadercache::amd_dx_cache_dir(),
        shadercache::amd_gl_cache_dir(),
    ] {
        collect_files_under(&dir, 0, now, None, false, false, &pr, cancel, &mut shader_items);
    }
    let shader_bytes: u64 = shader_items.iter().map(|i| i.bytes).sum();
    let shader_files = shader_items.len() as u64;
    if let Some(p) = progress {
        p.done.store(3, Ordering::Relaxed);
    }

    // 4. Lixeira do Windows
    let (rb_bytes, rb_files) = query_recycle_bin();
    if let Some(p) = progress {
        p.done.store(4, Ordering::Relaxed);
    }

    // 5. Artefatos de Compilação/Dev (Opt-in, desmarcado por padrão!)
    let dev_items = scan_dev_artifacts_in(&default_dev_roots(), now, 14, cancel);
    let dev_bytes: u64 = dev_items.iter().map(|i| i.bytes).sum();
    let dev_files = dev_items.len() as u64;
    if let Some(p) = progress {
        p.done.store(5, Ordering::Relaxed);
    }

    vec![
        CleanCategory {
            id: CategoryId::TempOld,
            name: "Temporários antigos (> 24 h)".into(),
            desc: "%TEMP% e Windows\\Temp com mais de 24h (pula arquivos em uso e temporários ativos do Prisma).".into(),
            bytes: temp_bytes,
            files: temp_files,
            checked: true,
            needs_admin: false,
            items: temp_items,
        },
        CleanCategory {
            id: CategoryId::UpdatesAndCrash,
            name: "Caches de Atualização e Relatórios de Erro".into(),
            desc: "SoftwareDistribution\\Download, WER ReportArchive/Queue e arquivos .dmp com mais de 30 dias.".into(),
            bytes: upd_bytes,
            files: upd_files,
            checked: true,
            needs_admin: true,
            items: upd_items,
        },
        CleanCategory {
            id: CategoryId::ShaderCaches,
            name: "Caches de Shaders e GPU".into(),
            desc: "DirectX D3DSCache, NVIDIA DXCache/GLCache e AMD DxCache (recompilados automaticamente).".into(),
            bytes: shader_bytes,
            files: shader_files,
            checked: true,
            needs_admin: false,
            items: shader_items,
        },
        CleanCategory {
            id: CategoryId::RecycleBin,
            name: "Lixeira do Windows".into(),
            desc: "Esvazia permanentemente os itens acumulados na Lixeira de todos os discos.".into(),
            bytes: rb_bytes,
            files: rb_files,
            checked: true,
            needs_admin: false,
            items: Vec::new(),
        },
        CleanCategory {
            id: CategoryId::DevArtifacts,
            name: "Artefatos de Compilação/Dev (Opt-in)".into(),
            desc: "Pastas regeneráveis antigas (> 14 dias): target/ (Rust), node_modules/ (JS) e __pycache__/.".into(),
            bytes: dev_bytes,
            files: dev_files,
            checked: false,
            needs_admin: false,
            items: dev_items,
        },
    ]
}

fn remove_tree_no_links(
    root: &Path,
    pr: &erase::Protected,
    allow_win_cache: bool,
    cancel: &AtomicBool,
    report: &mut CleanReport,
) {
    if verify_live_clean_target(root, pr, allow_win_cache) != Ok(true) {
        return;
    }
    let mut to_scan = vec![root.to_path_buf()];
    let mut to_remove = vec![root.to_path_buf()];
    while let Some(dir) = to_scan.pop() {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let Some((entries, names)) = mft::read_dir_win32(&dir, false) else { continue };
        for e in entries {
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            if e.is_surrogate || e.is_cloud {
                continue;
            }
            let off = e.name_off as usize;
            let len = e.name_len as usize;
            let Ok(name) = std::str::from_utf8(&names[off..off + len]) else { continue };
            let child = dir.join(name);
            if verify_live_clean_target(&child, pr, allow_win_cache) != Ok(true) {
                continue;
            }
            if e.is_dir {
                to_scan.push(child.clone());
                to_remove.push(child);
            } else {
                match remove_file_safe(&child) {
                    Ok(()) => {
                        report.freed_bytes = report.freed_bytes.saturating_add(e.size);
                        report.removed_items = report.removed_items.saturating_add(1);
                    }
                    Err(err) if is_locked_err(&err) => {
                        report.skipped_locked = report.skipped_locked.saturating_add(1);
                    }
                    Err(err) => {
                        if report.errors.len() < 32 {
                            report.errors.push(format!("{}: {err}", child.display()));
                        }
                    }
                }
            }
        }
    }
    for d in to_remove.into_iter().rev() {
        let _ = std::fs::remove_dir(mft::long_path_str(&d));
    }
}

/// Executa a limpeza das categorias marcadas com proteção estrita contra links e caminhos protegidos.
pub fn execute_clean(
    categories: &[CleanCategory],
    cancel: &AtomicBool,
    progress: Option<&CleanProgress>,
) -> CleanReport {
    let pr = erase::protected();
    let mut report = CleanReport::default();
    let total_steps: u64 = categories
        .iter()
        .filter(|c| c.checked)
        .map(|c| if c.id == CategoryId::RecycleBin { 1 } else { c.items.len() as u64 })
        .sum();
    if let Some(p) = progress {
        p.done.store(0, Ordering::Relaxed);
        p.total.store(total_steps.max(1), Ordering::Relaxed);
    }

    let mut done = 0u64;
    for cat in categories.iter().filter(|c| c.checked) {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if cat.id == CategoryId::RecycleBin {
            if cat.bytes > 0 || cat.files > 0 {
                match empty_recycle_bin() {
                    Ok(()) => {
                        report.freed_bytes = report.freed_bytes.saturating_add(cat.bytes);
                        report.removed_items = report.removed_items.saturating_add(cat.files);
                    }
                    Err(e) => report.errors.push(e),
                }
            }
            done += 1;
            if let Some(p) = progress {
                p.done.store(done, Ordering::Relaxed);
            }
            continue;
        }
        for entry in &cat.items {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            if verify_live_clean_target(&entry.path, &pr, entry.allow_win_cache) == Ok(true) {
                if entry.is_dir {
                    remove_tree_no_links(&entry.path, &pr, entry.allow_win_cache, cancel, &mut report);
                } else {
                    match remove_file_safe(&entry.path) {
                        Ok(()) => {
                            report.freed_bytes = report.freed_bytes.saturating_add(entry.bytes);
                            report.removed_items = report.removed_items.saturating_add(1);
                        }
                        Err(err) if is_locked_err(&err) => {
                            report.skipped_locked = report.skipped_locked.saturating_add(1);
                        }
                        Err(err) => {
                            if report.errors.len() < 32 {
                                report.errors.push(format!("{}: {err}", entry.path.display()));
                            }
                        }
                    }
                }
            }
            done += 1;
            if let Some(p) = progress {
                p.done.store(done, Ordering::Relaxed);
            }
        }
    }
    report
}

// ---------- Localizador de Duplicados em 3 Etapas ----------

#[derive(Clone, Debug)]
pub struct DupFile {
    pub node_id: u32,
    pub path: String,
    pub mtime: u64,
}

#[derive(Clone, Debug)]
pub struct DuplicateGroup {
    pub size: u64,
    pub hash: [u8; 32],
    pub files: Vec<DupFile>,
}

impl DuplicateGroup {
    pub fn reclaimable(&self) -> u64 {
        self.size.saturating_mul(self.files.len().saturating_sub(1) as u64)
    }
}

#[derive(Default)]
pub struct DupProgress {
    /// 0: parado, 1: agrupando por tamanho, 2: hash parcial 2x4 KiB, 3: SHA-256 completo.
    pub stage: AtomicU8,
    pub done: AtomicU64,
    pub total: AtomicU64,
    pub running: AtomicBool,
    pub cancel: AtomicBool,
}

fn open_local_no_recall(path: &str) -> Option<(File, std::fs::Metadata, Option<(u32, u64)>)> {
    let lp = mft::long_path_str(Path::new(path));
    let f = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_NO_RECALL.0)
        .open(&lp)
        .ok()?;
    let meta = f.metadata().ok()?;
    if (meta.file_attributes() & mft::CLOUD_ATTR_MASK) != 0 {
        return None;
    }
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    let fid = if unsafe { GetFileInformationByHandle(HANDLE(f.as_raw_handle()), &mut info) }.is_ok() {
        let id = ((info.nFileIndexHigh as u64) << 32) | (info.nFileIndexLow as u64);
        Some((info.dwVolumeSerialNumber, id))
    } else {
        None
    };
    Some((f, meta, fid))
}

fn partial_hash_4k(path: &str, expected_size: u64) -> Option<([u8; 32], u64, Option<(u32, u64)>)> {
    let (mut f, meta, fid) = open_local_no_recall(path)?;
    if meta.len() != expected_size {
        return None;
    }
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    let sha = Sha::new().ok()?;
    sha.add(&expected_size.to_le_bytes()).ok()?;

    let mut buf = [0u8; 4096];
    let head_want = (expected_size as usize).min(buf.len());
    f.read_exact(&mut buf[..head_want]).ok()?;
    sha.add(&buf[..head_want]).ok()?;

    if expected_size > 4096 {
        let tail_start = expected_size - 4096;
        f.seek(SeekFrom::Start(tail_start)).ok()?;
        f.read_exact(&mut buf).ok()?;
        sha.add(&buf).ok()?;
    }
    Some((sha.finish().ok()?, mtime, fid))
}

fn full_sha256_file(path: &str, expected_size: u64, cancel: &AtomicBool) -> Option<[u8; 32]> {
    let (mut f, meta, _) = open_local_no_recall(path)?;
    if meta.len() != expected_size {
        return None;
    }
    let sha = Sha::new().ok()?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut total_read = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        total_read = total_read.saturating_add(n as u64);
        if total_read > expected_size {
            return None;
        }
        sha.add(&buf[..n]).ok()?;
    }
    if total_read != expected_size {
        return None;
    }
    sha.finish().ok()
}

fn stage1_candidates(
    scan: &mft::Scan,
    min_size: u64,
    cancel: &AtomicBool,
    progress: Option<&DupProgress>,
) -> Vec<(u32, u64, String)> {
    if let Some(p) = progress {
        p.stage.store(1, Ordering::Relaxed);
        p.done.store(0, Ordering::Relaxed);
        p.total.store(scan.nodes.len() as u64, Ordering::Relaxed);
    }
    let mut by_size: HashMap<u64, Vec<u32>> = HashMap::new();
    for (idx, nd) in scan.nodes.iter().enumerate() {
        if idx & 4095 == 0 && cancel.load(Ordering::Relaxed) {
            return Vec::new();
        }
        if !nd.used() || nd.is_dir() || nd.size < min_size || nd.alloc == 0 || nd.is_cloud() {
            continue;
        }
        by_size.entry(nd.size).or_default().push(idx as u32);
    }
    let pr = erase::protected();
    let mut stage2_work: Vec<(u32, u64, String)> = Vec::new();
    for (size, ids) in by_size {
        if ids.len() < 2 {
            continue;
        }
        if cancel.load(Ordering::Relaxed) {
            return Vec::new();
        }
        let mut eligible = Vec::new();
        for id in ids {
            let path = scan.path(id);
            let p = Path::new(&path);
            if mft::system_file(&path)
                || erase::refusal(p, &pr).is_some()
                || super::is_link(p)
                || mft::path_is_cloud_placeholder(p)
            {
                continue;
            }
            eligible.push((id, size, path));
        }
        if eligible.len() >= 2 {
            stage2_work.extend(eligible);
        }
    }
    stage2_work
}

fn run_stages_2_3(
    stage2_work: Vec<(u32, u64, String)>,
    cancel: &AtomicBool,
    progress: Option<&DupProgress>,
) -> Vec<DuplicateGroup> {
    if stage2_work.len() < 2 || cancel.load(Ordering::Relaxed) {
        return Vec::new();
    }

    // Etapa 2: hash parcial paralelo (4 workers) nos primeiros 4 KiB + últimos 4 KiB + tamanho.
    if let Some(p) = progress {
        p.stage.store(2, Ordering::Relaxed);
        p.done.store(0, Ordering::Relaxed);
        p.total.store(stage2_work.len() as u64, Ordering::Relaxed);
    }
    let next = AtomicUsize::new(0);
    let workers = 4usize.min(stage2_work.len());
    let stage2_parts: Vec<Vec<(u64, [u8; 32], Option<(u32, u64)>, DupFile)>> = std::thread::scope(|sc| {
        let hs: Vec<_> = (0..workers)
            .map(|_| {
                let work = &stage2_work;
                let next = &next;
                sc.spawn(move || {
                    let mut out = Vec::new();
                    loop {
                        if cancel.load(Ordering::Relaxed) {
                            break;
                        }
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        if i >= work.len() {
                            break;
                        }
                        let (id, size, ref path) = work[i];
                        if let Some((ph, mtime, fid)) = partial_hash_4k(path, size) {
                            out.push((size, ph, fid, DupFile { node_id: id, path: path.clone(), mtime }));
                        }
                        if let Some(p) = progress {
                            p.done.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    out
                })
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap_or_default()).collect()
    });
    if cancel.load(Ordering::Relaxed) {
        return Vec::new();
    }

    // Deduplica hardlinks (mesmo `(vol_serial, file_id)` NTFS) para nunca reportar o mesmo inode como duplicado.
    let mut seen_fids: HashSet<(u32, u64)> = HashSet::new();
    let mut by_partial: HashMap<(u64, [u8; 32]), Vec<DupFile>> = HashMap::new();
    for part in stage2_parts {
        for (size, ph, fid, file) in part {
            if let Some(id_pair) = fid {
                if !seen_fids.insert(id_pair) {
                    continue;
                }
            }
            by_partial.entry((size, ph)).or_default().push(file);
        }
    }
    let mut stage3_work: Vec<(u64, DupFile)> = Vec::new();
    for ((size, _), files) in by_partial {
        if files.len() >= 2 {
            for f in files {
                stage3_work.push((size, f));
            }
        }
    }
    if stage3_work.len() < 2 || cancel.load(Ordering::Relaxed) {
        return Vec::new();
    }

    // Etapa 3: SHA-256 completo em streaming apenas nas colisões da Etapa 2.
    if let Some(p) = progress {
        p.stage.store(3, Ordering::Relaxed);
        p.done.store(0, Ordering::Relaxed);
        p.total.store(stage3_work.len() as u64, Ordering::Relaxed);
    }
    let next3 = AtomicUsize::new(0);
    let workers3 = 4usize.min(stage3_work.len());
    let stage3_parts: Vec<Vec<(u64, [u8; 32], DupFile)>> = std::thread::scope(|sc| {
        let hs: Vec<_> = (0..workers3)
            .map(|_| {
                let work = &stage3_work;
                let next3 = &next3;
                sc.spawn(move || {
                    let mut out = Vec::new();
                    loop {
                        if cancel.load(Ordering::Relaxed) {
                            break;
                        }
                        let i = next3.fetch_add(1, Ordering::Relaxed);
                        if i >= work.len() {
                            break;
                        }
                        let (size, ref file) = work[i];
                        if let Some(h) = full_sha256_file(&file.path, size, cancel) {
                            out.push((size, h, file.clone()));
                        }
                        if let Some(p) = progress {
                            p.done.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    out
                })
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap_or_default()).collect()
    });
    if cancel.load(Ordering::Relaxed) {
        return Vec::new();
    }

    let mut by_full: HashMap<(u64, [u8; 32]), Vec<DupFile>> = HashMap::new();
    for part in stage3_parts {
        for (size, hash, file) in part {
            by_full.entry((size, hash)).or_default().push(file);
        }
    }
    let mut groups: Vec<DuplicateGroup> = by_full
        .into_iter()
        .filter_map(|((size, hash), mut files)| {
            if files.len() < 2 {
                return None;
            }
            files.sort_unstable_by(|a, b| b.mtime.cmp(&a.mtime).then_with(|| a.path.cmp(&b.path)));
            Some(DuplicateGroup { size, hash, files })
        })
        .collect();
    groups.sort_unstable_by_key(|g| std::cmp::Reverse(g.reclaimable()));
    groups
}

/// Localizador de duplicados em 3 etapas:
/// 1) Agrupa arquivos locais (`alloc > 0`, nunca nuvem) `>= min_size` por tamanho exato em O(N).
/// 2) 4 workers em paralelo calculam hash parcial (4 KiB início + 4 KiB fim + tamanho).
/// 3) SHA-256 completo em streaming (`crate::sys::Sha`) apenas nas colisões da Etapa 2.
#[allow(dead_code)]
pub fn find_duplicates(
    scan: &mft::Scan,
    min_size: u64,
    cancel: &AtomicBool,
) -> Vec<DuplicateGroup> {
    let stage2_work = stage1_candidates(scan, min_size, cancel, None);
    run_stages_2_3(stage2_work, cancel, None)
}

/// Executa o localizador de duplicados travando `slot` apenas durante a Etapa 1 (em RAM, ~ms)
/// e liberando o mutex antes de toda leitura de disco nas Etapas 2 e 3 (zero travamento de UI).
/// Devolve `(scan.version, grupos)` para invalidar resultados se o disco/árvore mudar no meio.
pub fn find_duplicates_from_slot(
    slot: &mft::Slot,
    min_size: u64,
    cancel: &AtomicBool,
    progress: Option<&DupProgress>,
) -> Option<(u32, Vec<DuplicateGroup>)> {
    let (scan_ver, stage2_work) = {
        let g = slot.lock().unwrap_or_else(|e| e.into_inner());
        let scan = g.as_ref()?;
        (scan.version, stage1_candidates(scan, min_size, cancel, progress))
    };
    Some((scan_ver, run_stages_2_3(stage2_work, cancel, progress)))
}

/// Seleciona todas as cópias exceto a mais recente de cada grupo (para envio à Lixeira).
pub fn select_keep_newest(groups: &[DuplicateGroup]) -> Vec<(u32, String, u64)> {
    let mut out = Vec::new();
    for g in groups {
        if g.files.len() < 2 {
            continue;
        }
        let newest_idx = g
            .files
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| a.mtime.cmp(&b.mtime).then_with(|| b.path.cmp(&a.path)))
            .map_or(0, |(i, _)| i);
        for (i, f) in g.files.iter().enumerate() {
            if i != newest_idx {
                out.push((f.node_id, f.path.clone(), g.size));
            }
        }
    }
    out
}

/// Seleciona todas as cópias exceto a mais antiga de cada grupo (para envio à Lixeira).
pub fn select_keep_oldest(groups: &[DuplicateGroup]) -> Vec<(u32, String, u64)> {
    let mut out = Vec::new();
    for g in groups {
        if g.files.len() < 2 {
            continue;
        }
        let oldest_idx = g
            .files
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| a.mtime.cmp(&b.mtime).then_with(|| a.path.cmp(&b.path)))
            .map_or(0, |(i, _)| i);
        for (i, f) in g.files.iter().enumerate() {
            if i != oldest_idx {
                out.push((f.node_id, f.path.clone(), g.size));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("prisma-cleaner-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn duplicate_finder_detects_identical_separates_middle_diff_and_skips_cloud() {
        let dir = temp_dir("dups");
        let mut a_bytes = vec![0x41u8; 16 * 1024];
        a_bytes[8192] = 0x11;
        let mut b1_bytes = vec![0x42u8; 16 * 1024];
        b1_bytes[8192] = 0x22;
        let mut b2_bytes = b1_bytes.clone();
        b2_bytes[8192] = 0x99; // mesmos primeiros 4 KiB e últimos 4 KiB, mas meio diferente!

        let fa1 = dir.join("dup_1.bin");
        let fa2 = dir.join("dup_2.bin");
        let fb1 = dir.join("same_ends_1.bin");
        let fb2 = dir.join("same_ends_2.bin");
        let fc1 = dir.join("cloud_dup_1.bin");
        let fc2 = dir.join("cloud_dup_2.bin");
        let fu = dir.join("unique.bin");

        fs::write(&fa1, &a_bytes).unwrap();
        fs::write(&fa2, &a_bytes).unwrap();
        fs::write(&fb1, &b1_bytes).unwrap();
        fs::write(&fb2, &b2_bytes).unwrap();
        fs::write(&fc1, &a_bytes).unwrap();
        fs::write(&fc2, &a_bytes).unwrap();
        fs::write(&fu, vec![0x55u8; 20 * 1024]).unwrap();

        let mut scan = mft::scan_dir_rooted_for_test(&dir);
        // Marca `cloud_dup_1.bin` e `cloud_dup_2.bin` como cloud placeholder (`alloc = 0` + CLOUD):
        // Stage 1 precisa pulá-los completamente sem hidratar.
        for i in 0..scan.nodes.len() as u32 {
            if scan.exists(i) && scan.name(i).starts_with("cloud_dup_") {
                scan.nodes[i as usize].alloc = 0;
                scan.nodes[i as usize].flags |= mft::CLOUD;
            }
        }

        // Confirma colisão na Etapa 2 para `same_ends_*` e separação na Etapa 3.
        let (ph_b1, _, _) = partial_hash_4k(&fb1.to_string_lossy(), 16 * 1024).unwrap();
        let (ph_b2, _, _) = partial_hash_4k(&fb2.to_string_lossy(), 16 * 1024).unwrap();
        assert_eq!(ph_b1, ph_b2);

        let cancel = AtomicBool::new(false);
        let groups = find_duplicates(&scan, 1024, &cancel);
        assert_eq!(groups.len(), 1, "apenas dup_1.bin e dup_2.bin devem formar grupo: {groups:?}");
        assert_eq!(groups[0].size, 16 * 1024);
        assert_eq!(groups[0].reclaimable(), 16 * 1024);
        let names: Vec<String> = groups[0]
            .files
            .iter()
            .map(|f| Path::new(&f.path).file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert!(names.contains(&"dup_1.bin".to_string()) && names.contains(&"dup_2.bin".to_string()));
        assert!(!names.iter().any(|n| n.starts_with("cloud_dup_") || n.starts_with("same_ends_")));

        let g_sel = DuplicateGroup {
            size: 16 * 1024,
            hash: groups[0].hash,
            files: vec![
                DupFile { node_id: 1, path: fa1.to_string_lossy().into_owned(), mtime: 200 },
                DupFile { node_id: 2, path: fa2.to_string_lossy().into_owned(), mtime: 100 },
            ],
        };
        assert_eq!(select_keep_newest(&[g_sel.clone()])[0].0, 2);
        assert_eq!(select_keep_oldest(&[g_sel])[0].0, 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn protected_paths_and_traversal_are_refused() {
        let pr = erase::protected();
        let win = crate::sys::windows_dir();
        assert!(!is_safe_clean_target(Path::new(r"C:\"), &pr, false));
        assert!(!is_safe_clean_target(Path::new(r"C:\"), &pr, true));
        assert!(!is_safe_clean_target(&win.join("System32\\cmd.exe"), &pr, true));
        assert!(!is_safe_clean_target(&win.join("Temp"), &pr, true));
        assert!(!is_safe_clean_target(&win.join("Temp\\..\\System32\\a.dll"), &pr, true));
        assert!(!is_safe_clean_target(Path::new("relative\\temp.tmp"), &pr, false));
        assert!(!is_safe_clean_target(&win.join("Temp\\."), &pr, true));
        assert!(!is_safe_clean_target(&crate::config::data_dir().join("config.txt"), &pr, true));
        // Descendente direto em Windows\Temp só passa com allow_win_cache = true.
        assert!(!is_safe_clean_target(&win.join("Temp\\old.tmp"), &pr, false));
        assert!(is_safe_clean_target(&win.join("Temp\\old.tmp"), &pr, true));
        assert!(is_safe_clean_target(&std::env::temp_dir().join("safe_file.tmp"), &pr, false));
    }

    #[test]
    fn dev_artifacts_require_project_markers_and_staleness() {
        let root = temp_dir("dev");
        // Rust válido (com Cargo.toml)
        fs::create_dir_all(root.join("rust_ok\\target\\debug")).unwrap();
        fs::write(root.join("rust_ok\\Cargo.toml"), b"[package]\nname=\"x\"\n").unwrap();
        fs::write(root.join("rust_ok\\target\\debug\\a.bin"), vec![1u8; 4096]).unwrap();
        // `target` sem Cargo.toml -> NÃO pode aparecer!
        fs::create_dir_all(root.join("not_rust\\target")).unwrap();
        fs::write(root.join("not_rust\\target\\keep.bin"), vec![2u8; 4096]).unwrap();
        // Node válido (com package.json)
        fs::create_dir_all(root.join("js_ok\\node_modules\\pkg")).unwrap();
        fs::write(root.join("js_ok\\package.json"), b"{}").unwrap();
        fs::write(root.join("js_ok\\node_modules\\pkg\\index.js"), vec![3u8; 2048]).unwrap();
        // `node_modules` sem package.json -> NÃO pode aparecer!
        fs::create_dir_all(root.join("not_js\\node_modules")).unwrap();
        fs::write(root.join("not_js\\node_modules\\keep.js"), vec![4u8; 2048]).unwrap();
        // Python __pycache__
        fs::create_dir_all(root.join("py_ok\\__pycache__")).unwrap();
        fs::write(root.join("py_ok\\__pycache__\\mod.pyc"), vec![5u8; 1024]).unwrap();

        let cancel = AtomicBool::new(false);
        let now = now_secs();
        // Agora mesmo (idade 0 dias) com corte de 14 dias -> nada está antigo ainda.
        let fresh = scan_dev_artifacts_in(std::slice::from_ref(&root), now, 14, &cancel);
        assert!(fresh.is_empty(), "artefatos recém-criados não devem entrar: {fresh:?}");

        // Simulando 20 dias no futuro -> somente os 3 válidos (rust_ok/target, js_ok/node_modules, py_ok/__pycache__).
        let stale = scan_dev_artifacts_in(std::slice::from_ref(&root), now + 20 * DAY_SECS, 14, &cancel);
        let names: Vec<String> = stale
            .iter()
            .map(|e| e.path.strip_prefix(&root).unwrap().to_string_lossy().replace('/', "\\"))
            .collect();
        assert_eq!(stale.len(), 3, "esperava 3 artefatos válidos, achou: {names:?}");
        assert!(names.contains(&r"rust_ok\target".to_string()));
        assert!(names.contains(&r"js_ok\node_modules".to_string()));
        assert!(names.contains(&r"py_ok\__pycache__".to_string()));
        assert!(!names.iter().any(|n| n.contains("not_rust") || n.contains("not_js")));

        let _ = fs::remove_dir_all(&root);
    }
}

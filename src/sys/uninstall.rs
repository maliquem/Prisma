//! Desinstalador em lote com detecção de motores silenciosos, Restart Manager,
//! caçador de sobras órfãs e limpeza segura de restos.
//! Regra de segurança: só vem marcado o que tem o nome exato do programa, saves nunca
//! vêm marcados, arquivos vão para a Lixeira e chaves do registro ganham backup .reg antes.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Read, Seek, SeekFrom};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Globalization::{MultiByteToWideChar, CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW,
    FindNextFileW, DELETE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FIND_FIRST_EX_LARGE_FETCH, OPEN_EXISTING, WIN32_FIND_DATAW,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::JobObjects::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};

use super::{from_wide, wide};

const UNINSTALL: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall";
const UNINSTALL32: &str = "Software\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall";
const CREATE_NO_WINDOW_FLAG: u32 = 0x0800_0000;

/// Motor de instalação/desinstalação detectado para escolher flags silenciosas corretas.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InstallerKind {
    #[default]
    Unknown,
    Msi,
    Inno,
    WixBurn,
    Squirrel,
    Nsis,
    InstallShield,
    Quiet,
}

impl InstallerKind {
    pub const fn tag(self) -> &'static str {
        match self {
            InstallerKind::Msi => "MSI",
            InstallerKind::Inno => "Inno",
            InstallerKind::WixBurn => "WiX",
            InstallerKind::Squirrel => "Electron",
            InstallerKind::Nsis => "NSIS",
            InstallerKind::InstallShield => "InstallShield",
            InstallerKind::Quiet => "Silencioso",
            InstallerKind::Unknown => "",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Program {
    pub hive: isize,
    pub key: String,
    pub name: String,
    pub publisher: String,
    pub version: String,
    pub size: u64,
    pub date: String,
    pub location: String,
    pub icon: String,
    pub uninstall: String,
    pub quiet: String,
    pub inno: bool,
    pub on: bool,
    pub kind: InstallerKind,
    pub engine: &'static str,
    pub broken: bool,
}

/// Guarda RAII para `HMODULE` carregado via `LoadLibraryExW`, liberando sempre com `FreeLibrary`.
struct DllGuard(HMODULE);

impl Drop for DllGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = FreeLibrary(self.0);
        }
    }
}

/// Guarda RAII para `HANDLE` Win32, fechando sempre com `CloseHandle`.
struct HandleGuard(HANDLE);

impl Drop for HandleGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn open_key(root: HKEY, sub: &str) -> Option<HKEY> {
    unsafe {
        let mut k = HKEY::default();
        let s = wide(sub);
        RegOpenKeyExW(root, PCWSTR(s.as_ptr()), None, KEY_READ | KEY_WOW64_64KEY, &mut k)
            .is_ok()
            .then_some(k)
    }
}

fn subkeys(k: HKEY) -> Vec<String> {
    let mut out = Vec::new();
    unsafe {
        let mut i = 0;
        loop {
            let mut name = [0u16; 512];
            let mut len = name.len() as u32;
            if RegEnumKeyExW(k, i, Some(PWSTR(name.as_mut_ptr())), &mut len, None, None, None, None).is_err() {
                break;
            }
            out.push(String::from_utf16_lossy(&name[..len as usize]));
            i += 1;
        }
    }
    out
}

fn text(k: HKEY, name: &str) -> String {
    unsafe {
        let n = wide(name);
        let mut buf = [0u16; 2048];
        let mut size = (buf.len() * 2) as u32;
        let r = RegGetValueW(
            k,
            None,
            PCWSTR(n.as_ptr()),
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut _),
            Some(&mut size),
        );
        if r.is_err() {
            return String::new();
        }
        from_wide(&buf)
    }
}

fn dword(k: HKEY, name: &str) -> u32 {
    unsafe {
        let n = wide(name);
        let mut v = 0u32;
        let mut size = 4u32;
        let r = RegGetValueW(
            k,
            None,
            PCWSTR(n.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut v as *mut _ as *mut _),
            Some(&mut size),
        );
        if r.is_err() {
            0
        } else {
            v
        }
    }
}

/// A data no registro não tem formato único. Deixa em AAAAMMDD; se for ambígua, fica sem data.
fn normal_date(s: &str) -> String {
    let s = s.trim();
    if s.len() == 8 && s.bytes().all(|b| b.is_ascii_digit()) {
        return s.to_string();
    }
    let t: Vec<&str> = s.split(|c: char| !c.is_ascii_alphanumeric()).filter(|p| !p.is_empty()).collect();
    let num = |p: &str| p.parse::<u32>().ok();
    if t.len() >= 3 && t[0].len() == 4 {
        if let (Some(y), Some(m), Some(d)) = (num(t[0]), num(t[1]), num(t[2])) {
            return format!("{y:04}{m:02}{d:02}");
        }
    }
    const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let month = t.iter().position(|p| MONTHS.iter().any(|m| p.eq_ignore_ascii_case(m)));
    if let Some(i) = month {
        let m = MONTHS.iter().position(|n| t[i].eq_ignore_ascii_case(n)).unwrap_or(0) + 1;
        let year = t.iter().find(|p| p.len() == 4).and_then(|p| num(p));
        if let (Some(y), Some(d)) = (year, t.get(i + 1).and_then(|p| num(p))) {
            return format!("{y:04}{m:02}{d:02}");
        }
    }
    String::new()
}

/// Expande variáveis de ambiente estilo `%ProgramFiles%` sem depender de shell.
fn expand_env_vars(s: &str) -> String {
    if !s.contains('%') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        if let Some(end) = after.find('%') {
            let var = &after[..end];
            if !var.is_empty() {
                if let Ok(val) = std::env::var(var) {
                    out.push_str(&val);
                    rest = &after[end + 1..];
                    continue;
                }
            }
            out.push('%');
            out.push_str(var);
            out.push('%');
            rest = &after[end + 1..];
        } else {
            out.push('%');
            rest = after;
            break;
        }
    }
    out.push_str(rest);
    out
}

/// Extrai o caminho do executável principal de uma linha de comando de desinstalação,
/// tratando corretamente caminhos com ou sem aspas e com espaços.
pub(crate) fn extract_exe_path(cmd: &str) -> Option<String> {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('"') {
        let end = rest.find('"')?;
        let raw = rest[..end].trim();
        return (!raw.is_empty()).then(|| expand_env_vars(raw));
    }
    // Sem aspas: localiza extensão conhecida (.exe/.msi/.bat/.cmd/.vbs/.ps1) em fronteira de argumento
    // para não quebrar caminhos como `C:\Program Files\App\uninst.exe /S`.
    let low = trimmed.to_ascii_lowercase();
    for ext in [".exe", ".msi", ".bat", ".cmd", ".vbs", ".ps1"] {
        let mut from = 0;
        while let Some(pos) = low[from..].find(ext) {
            let end = from + pos + ext.len();
            let boundary = end == trimmed.len()
                || matches!(trimmed.as_bytes()[end], b' ' | b'\t' | b'/' | b'-' | b',');
            if boundary {
                let raw = trimmed[..end].trim();
                if !raw.is_empty() {
                    return Some(expand_env_vars(raw));
                }
            }
            from = end;
        }
    }
    let first = trimmed.split_whitespace().next()?;
    (!first.is_empty()).then(|| expand_env_vars(first))
}

fn is_system_uninstaller_exe(exe_path: &str) -> bool {
    let fname = Path::new(exe_path)
        .file_name()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_else(|| exe_path.to_ascii_lowercase());
    matches!(
        fname.as_str(),
        "msiexec"
            | "msiexec.exe"
            | "cmd"
            | "cmd.exe"
            | "rundll32"
            | "rundll32.exe"
            | "powershell"
            | "powershell.exe"
            | "pwsh"
            | "pwsh.exe"
            | "wscript"
            | "wscript.exe"
            | "cscript"
            | "cscript.exe"
            | "explorer"
            | "explorer.exe"
            | "regsvr32"
            | "regsvr32.exe"
            | "control"
            | "control.exe"
            | "mshta"
            | "mshta.exe"
    )
}

fn is_local_drive_path(path: &str) -> bool {
    let b = path.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/')
}

/// Só considera ausente quando o SO confirma `NotFound` (`ERROR_FILE_NOT_FOUND` / `ERROR_PATH_NOT_FOUND`);
/// `PermissionDenied` (ex.: `WindowsApps`) nunca é tratado como arquivo inexistente.
fn is_definitely_missing(path: &Path) -> bool {
    matches!(std::fs::metadata(path), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
}

/// Verifica se o executável alvo do desinstalador não existe mais no disco (entrada fantasma).
/// Ferramentas nativas do Windows (`msiexec`, `rundll32`, `cmd`, `powershell`), caminhos UNC de rede,
/// unidades removíveis desconectadas ou pastas sem permissão de leitura nunca são marcadas como quebradas.
pub(crate) fn is_uninstaller_missing(cmd: &str) -> bool {
    let Some(exe) = extract_exe_path(cmd) else { return false };
    if exe.contains('%') || is_system_uninstaller_exe(&exe) || !is_local_drive_path(&exe) {
        return false;
    }
    // Se a raiz da unidade (ex.: E:\ de um HD externo desligado) não está montada, não marcar fantasma.
    let drive_root = format!("{}:\\", exe.as_bytes()[0] as char);
    if is_definitely_missing(Path::new(&drive_root)) {
        return false;
    }
    is_definitely_missing(Path::new(&exe))
}

fn is_inno_exe_name(exe_path: &str) -> bool {
    let fname = Path::new(exe_path)
        .file_name()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if let Some(stem) = fname.strip_suffix(".exe") {
        if let Some(digits) = stem.strip_prefix("unins") {
            return digits.len() == 3 && digits.bytes().all(|b| b.is_ascii_digit());
        }
    }
    false
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

/// Detecta binário NSIS lendo apenas 4 KB do cabeçalho PE (seção `.ndata\0`) e, se necessário,
/// saltando direto para o overlay PE (`max(PointerToRawData + SizeOfRawData)`) para conferir
/// `NullsoftInst` / `Nullsoft.NSIS` — funciona mesmo em stubs NSIS maiores que 64 KB.
fn is_nsis_binary(path: &Path) -> bool {
    let Ok(mut f) = std::fs::File::open(path) else { return false };
    let mut hdr = [0u8; 4096];
    let n = match f.read(&mut hdr) {
        Ok(n) if n >= 64 => n,
        _ => return false,
    };
    let hdr = &hdr[..n];
    if contains_bytes(hdr, b"NullsoftInst") || contains_bytes(hdr, b"Nullsoft.NSIS") {
        return true;
    }
    if !hdr.starts_with(b"MZ") {
        return false;
    }
    let Some(pe_off) = read_u32_le(hdr, 0x3C).map(|v| v as usize) else { return false };
    let Some(pe_end) = pe_off.checked_add(4) else { return false };
    if hdr.get(pe_off..pe_end) != Some(b"PE\0\0".as_slice()) {
        return false;
    }
    let (Some(num_sec), Some(opt_size)) = (
        read_u16_le(hdr, pe_off.saturating_add(6)),
        read_u16_le(hdr, pe_off.saturating_add(20)),
    ) else {
        return false;
    };
    let Some(sec_start) = pe_off.checked_add(24).and_then(|v| v.checked_add(opt_size as usize)) else {
        return false;
    };
    let mut max_end: u64 = 0;
    for i in 0..(num_sec as usize).min(64) {
        let Some(off) = sec_start.checked_add(i * 40) else { break };
        let Some(sec) = hdr.get(off..off.saturating_add(40)) else { break };
        if sec.starts_with(b".ndata\0") {
            return true;
        }
        if let (Some(size_raw), Some(ptr_raw)) = (read_u32_le(sec, 16), read_u32_le(sec, 20)) {
            if size_raw > 0 && ptr_raw > 0 {
                max_end = max_end.max(ptr_raw as u64 + size_raw as u64);
            }
        }
    }
    if max_end == 0 || f.seek(SeekFrom::Start(max_end)).is_err() {
        return false;
    }
    let mut overlay = [0u8; 64];
    let m = f.read(&mut overlay).unwrap_or(0);
    let tail = &overlay[..m];
    contains_bytes(tail, b"NullsoftInst") || contains_bytes(tail, b"Nullsoft.NSIS")
}

fn has_flag(low_cmd: &str, flag: &str) -> bool {
    low_cmd
        .split_whitespace()
        .any(|tok| tok.trim_matches('"') == flag)
}

fn is_squirrel_cmd(cmd: &str) -> bool {
    let low = cmd.to_ascii_lowercase();
    if !has_flag(&low, "--uninstall") {
        return false;
    }
    extract_exe_path(cmd)
        .and_then(|exe| Path::new(&exe).file_name().map(|f| f.to_string_lossy().eq_ignore_ascii_case("update.exe")))
        .unwrap_or(false)
}

fn norm_path_low(s: &str) -> String {
    s.trim()
        .trim_matches('"')
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

/// Detecta caminhos protegidos de saves (Documentos, My Games, Saved Games, Jogos Salvos, AppData\LocalLow).
pub(crate) fn is_save_protected_path(path: &str) -> bool {
    let low = norm_path_low(path);
    const NEEDLES: &[&str] = &[
        "\\my games\\",
        "\\saved games\\",
        "\\jogos salvos\\",
        "\\juegos guardados\\",
        "\\appdata\\locallow\\",
        "\\documents\\",
        "\\documentos\\",
    ];
    const TAILS: &[&str] = &[
        "\\my games",
        "\\saved games",
        "\\jogos salvos",
        "\\juegos guardados",
        "\\appdata\\locallow",
        "\\documents",
        "\\documentos",
    ];
    NEEDLES.iter().any(|n| low.contains(n)) || TAILS.iter().any(|t| low.ends_with(t))
}

fn detect_installer_kind(
    subkey: &str,
    uninstall: &str,
    quiet: &str,
    inno_reg: bool,
    wix_reg: bool,
) -> InstallerKind {
    let low = uninstall.to_ascii_lowercase();
    if low.contains("msiexec") && msi_guid(uninstall).is_some() {
        return InstallerKind::Msi;
    }
    let exe_opt = extract_exe_path(uninstall);
    if inno_reg || exe_opt.as_deref().is_some_and(is_inno_exe_name) {
        return InstallerKind::Inno;
    }
    if wix_reg {
        return InstallerKind::WixBurn;
    }
    if is_squirrel_cmd(uninstall) {
        return InstallerKind::Squirrel;
    }
    let sub_low = subkey.to_ascii_lowercase();
    let is_installshield =
        sub_low.starts_with("installshield_") || low.contains("installshield installation information");
    if is_installshield && !quiet.is_empty() {
        return InstallerKind::InstallShield;
    }
    if !quiet.is_empty() {
        return InstallerKind::Quiet;
    }
    InstallerKind::Unknown
}

pub fn list() -> Vec<Program> {
    let mut out: Vec<Program> = Vec::new();
    for (root, base) in [
        (HKEY_LOCAL_MACHINE, UNINSTALL),
        (HKEY_LOCAL_MACHINE, UNINSTALL32),
        (HKEY_CURRENT_USER, UNINSTALL),
    ] {
        let Some(k) = open_key(root, base) else { continue };
        for sub in subkeys(k) {
            let path = format!("{base}\\{sub}");
            let Some(e) = open_key(root, &path) else { continue };
            let name = text(e, "DisplayName");
            let uninstall = text(e, "UninstallString");
            let hidden = dword(e, "SystemComponent") == 1 || !text(e, "ParentKeyName").is_empty();
            if !name.is_empty() && !uninstall.is_empty() && !hidden {
                let quiet = text(e, "QuietUninstallString");
                let inno_reg = !text(e, "Inno Setup: Setup Version").is_empty();
                let wix_reg = !text(e, "BundleCachePath").is_empty()
                    || !text(e, "BundleVersion").is_empty()
                    || !text(e, "BundleProviderKey").is_empty();
                let broken = is_uninstaller_missing(&uninstall);
                let kind = detect_installer_kind(&sub, &uninstall, &quiet, inno_reg, wix_reg);
                let inno = inno_reg || kind == InstallerKind::Inno;
                let engine = kind.tag();

                let mut location = text(e, "InstallLocation")
                    .trim()
                    .trim_matches('"')
                    .replace('/', "\\")
                    .trim_end_matches('\\')
                    .to_string();
                let icon = text(e, "DisplayIcon").split(',').next().unwrap_or("").trim_matches('"').to_string();
                if location.is_empty() && icon.to_ascii_lowercase().ends_with(".exe") {
                    location = dir_of(&icon).map(|p| p.display().to_string()).unwrap_or_default();
                }
                out.push(Program {
                    hive: root.0 as isize,
                    key: path,
                    publisher: text(e, "Publisher"),
                    version: text(e, "DisplayVersion"),
                    size: dword(e, "EstimatedSize") as u64 * 1024,
                    date: normal_date(&text(e, "InstallDate")),
                    quiet,
                    location,
                    icon,
                    uninstall,
                    inno,
                    name,
                    on: false,
                    kind,
                    engine,
                    broken,
                });
            }
            unsafe {
                let _ = RegCloseKey(e);
            }
        }
        unsafe {
            let _ = RegCloseKey(k);
        }
    }
    out.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.broken.cmp(&b.broken))
    });
    out.dedup_by(|a, b| a.name == b.name && a.version == b.version);
    out
}

fn msi_guid(cmd: &str) -> Option<String> {
    let bytes = cmd.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b != b'{' {
            continue;
        }
        let Some(cand) = bytes.get(i..i + 38) else { break };
        if cand[37] != b'}' {
            continue;
        }
        let valid = cand.iter().enumerate().all(|(idx, &ch)| match idx {
            0 => ch == b'{',
            37 => ch == b'}',
            9 | 14 | 19 | 24 => ch == b'-',
            _ => ch.is_ascii_hexdigit(),
        });
        if valid {
            return Some(cmd[i..i + 38].to_string());
        }
    }
    None
}

fn normalize_command_line(raw: &str) -> String {
    let expanded = expand_env_vars(raw.trim());
    if expanded.is_empty() || expanded.starts_with('"') {
        return expanded;
    }
    if let Some(exe) = extract_exe_path(&expanded) {
        if exe.contains(' ') && expanded.len() >= exe.len() && expanded[..exe.len()].eq_ignore_ascii_case(&exe) {
            let tail = &expanded[exe.len()..];
            if tail.is_empty() || tail.starts_with(|c: char| c.is_whitespace()) {
                return format!("\"{}\"{tail}", &expanded[..exe.len()]);
            }
        }
    }
    expanded
}

fn infer_kind_from_program(p: &Program) -> InstallerKind {
    if p.kind != InstallerKind::Unknown {
        return p.kind;
    }
    let low = p.uninstall.to_ascii_lowercase();
    if low.contains("msiexec") && msi_guid(&p.uninstall).is_some() {
        return InstallerKind::Msi;
    }
    let exe_opt = extract_exe_path(&p.uninstall);
    if p.inno || p.engine == "Inno" || exe_opt.as_deref().is_some_and(is_inno_exe_name) {
        return InstallerKind::Inno;
    }
    if p.engine == "WiX" {
        return InstallerKind::WixBurn;
    }
    if is_squirrel_cmd(&p.uninstall) || p.engine == "Electron" {
        return InstallerKind::Squirrel;
    }
    if p.engine == "NSIS" {
        return InstallerKind::Nsis;
    }
    if p.engine == "InstallShield" {
        return InstallerKind::InstallShield;
    }
    if !p.broken {
        if let Some(exe) = exe_opt.as_deref() {
            if is_local_drive_path(exe)
                && !is_system_uninstaller_exe(exe)
                && exe.to_ascii_lowercase().ends_with(".exe")
                && is_nsis_binary(Path::new(exe))
            {
                return InstallerKind::Nsis;
            }
        }
    }
    if !p.quiet.is_empty() {
        return InstallerKind::Quiet;
    }
    InstallerKind::Unknown
}

fn msiexec_cmd(guid: &str, silent: bool) -> String {
    let exe = crate::sys::system_tool("msiexec");
    if silent {
        format!("\"{}\" /x {guid} /qn /norestart", exe.display())
    } else {
        format!("\"{}\" /x {guid}", exe.display())
    }
}

/// Comando final: sem janela sempre que o motor do instalador suportar.
pub fn command(p: &Program, silent: bool) -> String {
    let base = normalize_command_line(&p.uninstall);
    let low = base.to_ascii_lowercase();
    if low.contains("msiexec") {
        if let Some(g) = msi_guid(&base) {
            return msiexec_cmd(&g, silent);
        }
    }
    if !silent {
        return base;
    }
    if !p.quiet.is_empty() {
        return normalize_command_line(&p.quiet);
    }
    let kind = infer_kind_from_program(p);
    let trimmed = base.trim_end();
    match kind {
        InstallerKind::Msi => {
            if let Some(g) = msi_guid(&base) {
                msiexec_cmd(&g, true)
            } else {
                base
            }
        }
        InstallerKind::Inno => {
            if has_flag(&low, "/verysilent") || has_flag(&low, "/silent") {
                base
            } else {
                format!("{trimmed} /VERYSILENT /SUPPRESSMSGBOXES /NORESTART")
            }
        }
        InstallerKind::WixBurn => {
            if has_flag(&low, "/quiet") || has_flag(&low, "/silent") || has_flag(&low, "-q") {
                base
            } else {
                format!("{trimmed} /quiet /norestart")
            }
        }
        InstallerKind::Squirrel => {
            if has_flag(&low, "-s") || has_flag(&low, "--silent") {
                base
            } else {
                format!("{trimmed} -s")
            }
        }
        InstallerKind::Nsis => {
            // No NSIS o `/S` precisa ser maiúsculo, sem aspas e ANTES de `_?=` (que deve ficar por último).
            if trimmed.split_whitespace().any(|t| t == "/S") {
                base
            } else if let Some(idx) = low.find(" _?=") {
                format!("{} /S{}", &trimmed[..idx], &trimmed[idx..])
            } else {
                format!("{trimmed} /S")
            }
        }
        InstallerKind::InstallShield | InstallerKind::Quiet | InstallerKind::Unknown => base,
    }
}

/// Roda e espera também os processos filhos, porque muitos desinstaladores se copiam.
fn run_and_wait(cmd: &str) -> bool {
    unsafe {
        let Ok(job) = CreateJobObjectW(None, None) else { return false };
        let mut w = wide(cmd);
        let si = STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, ..Default::default() };
        let mut pi = PROCESS_INFORMATION::default();
        let ok = CreateProcessW(
            None,
            Some(PWSTR(w.as_mut_ptr())),
            None,
            None,
            false,
            CREATE_SUSPENDED,
            None,
            None,
            &si,
            &mut pi,
        );
        if ok.is_err() {
            let _ = CloseHandle(job);
            return false;
        }
        let in_job = AssignProcessToJobObject(job, pi.hProcess).is_ok();
        ResumeThread(pi.hThread);
        if in_job {
            let t0 = Instant::now();
            loop {
                std::thread::sleep(Duration::from_millis(300));
                let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
                let r = QueryInformationJobObject(
                    Some(job),
                    JobObjectBasicAccountingInformation,
                    &mut info as *mut _ as *mut _,
                    std::mem::size_of_val(&info) as u32,
                    None,
                );
                if r.is_err() || info.ActiveProcesses == 0 || t0.elapsed() > Duration::from_secs(1800) {
                    break;
                }
            }
        } else {
            let _ = WaitForSingleObject(pi.hProcess, 1_800_000);
        }
        let _ = CloseHandle(pi.hThread);
        let _ = CloseHandle(pi.hProcess);
        let _ = CloseHandle(job);
        true
    }
}

#[repr(C, packed)]
struct RestoreInfo {
    event: u32,
    kind: u32,
    seq: i64,
    desc: [u16; 256],
}

#[repr(C, packed)]
struct RestoreStatus {
    status: u32,
    seq: i64,
}

const _: () = assert!(std::mem::size_of::<RestoreInfo>() == 528 && std::mem::size_of::<RestoreStatus>() == 12);

static RESTORE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

type SrSet = unsafe extern "system" fn(*const RestoreInfo, *mut RestoreStatus) -> BOOL;

/// Pede o ponto de restauração nativamente via `SRSetRestorePointW`.
/// Valida `st.status == ERROR_SUCCESS.0` e libera `srclient.dll` automaticamente.
pub fn restore_begin(desc: &str) -> Option<i64> {
    unsafe {
        let lib = DllGuard(LoadLibraryExW(w!("srclient.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?);
        let f: SrSet = std::mem::transmute(GetProcAddress(lib.0, s!("SRSetRestorePointW"))?);
        let mut text = [0u16; 256];
        for (i, c) in desc.encode_utf16().take(255).enumerate() {
            text[i] = c;
        }
        let i = RestoreInfo { event: 100, kind: 1, seq: 0, desc: text };
        let mut st = RestoreStatus { status: u32::MAX, seq: 0 };
        let ok = f(&i, &mut st).as_bool() && {
            let status = st.status;
            status == ERROR_SUCCESS.0
        };
        if ok {
            let seq = st.seq;
            (seq > 0).then_some(seq)
        } else {
            None
        }
    }
}

/// Fecha o ponto de restauração aberto por `restore_begin`, validando `st.status == ERROR_SUCCESS.0`.
pub fn restore_end(seq: i64) -> bool {
    unsafe {
        let Ok(raw) = LoadLibraryExW(w!("srclient.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) else {
            return false;
        };
        let lib = DllGuard(raw);
        let Some(p) = GetProcAddress(lib.0, s!("SRSetRestorePointW")) else { return false };
        let f: SrSet = std::mem::transmute(p);
        let i = RestoreInfo { event: 101, kind: 1, seq, desc: [0; 256] };
        let mut st = RestoreStatus { status: u32::MAX, seq: 0 };
        f(&i, &mut st).as_bool() && {
            let status = st.status;
            status == ERROR_SUCCESS.0
        }
    }
}

/// Cria um ponto de restauração nativamente sem PowerShell: destrava temporariamente o limite
/// diário (`SystemRestorePointCreationFrequency = 0`), cria, confirma `STATEMGRSTATUS.nStatus == 0`
/// em begin+end e restaura o valor original do registro sob trava exclusiva.
pub fn restore_point(desc: &str) -> bool {
    use crate::sys::reg::{self, Hive};
    let _guard = RESTORE_LOCK.get_or_init(|| Mutex::new(())).lock().unwrap_or_else(|e| e.into_inner());
    let key = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\SystemRestore";
    let old = reg::dword(Hive::Machine, key, "SystemRestorePointCreationFrequency");
    let wrote = reg::write_dword(Hive::Machine, key, "SystemRestorePointCreationFrequency", 0);
    let ok = match restore_begin(desc) {
        Some(s) => restore_end(s),
        None => false,
    };
    if wrote {
        match old {
            Some(v) => {
                reg::write_dword(Hive::Machine, key, "SystemRestorePointCreationFrequency", v);
            }
            None => {
                reg::delete(Hive::Machine, key, "SystemRestorePointCreationFrequency");
            }
        }
    }
    ok
}

// ---------- Windows Restart Manager (rstrtmgr.dll dinâmico) ----------

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct RmUniqueProcess {
    pid: u32,
    start_time: FILETIME,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RmProcessInfo {
    process: RmUniqueProcess,
    app_name: [u16; 256],
    service_name: [u16; 64],
    app_type: u32,
    app_status: u32,
    session_id: u32,
    restartable: i32,
}

impl Default for RmProcessInfo {
    fn default() -> Self {
        Self {
            process: RmUniqueProcess::default(),
            app_name: [0; 256],
            service_name: [0; 64],
            app_type: 0,
            app_status: 0,
            session_id: 0,
            restartable: 0,
        }
    }
}

const _: () = assert!(std::mem::size_of::<RmProcessInfo>() == 668);

const RM_APP_CRITICAL: u32 = 1000;

type RmStartSessionFn = unsafe extern "system" fn(*mut u32, u32, *mut u16) -> u32;
type RmRegisterResourcesFn = unsafe extern "system" fn(
    u32,
    u32,
    *const PCWSTR,
    u32,
    *const std::ffi::c_void,
    u32,
    *const PCWSTR,
) -> u32;
type RmGetListFn = unsafe extern "system" fn(u32, *mut u32, *mut u32, *mut RmProcessInfo, *mut u32) -> u32;
type RmEndSessionFn = unsafe extern "system" fn(u32) -> u32;

struct RmSessionGuard {
    handle: u32,
    end: RmEndSessionFn,
}

impl Drop for RmSessionGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.end)(self.handle);
        }
    }
}

/// Coleta até `limit` arquivos `.exe`/`.dll` na raiz de `dir` e em suas subpastas de 1º nível,
/// sem atravessar junções ou links simbólicos.
fn collect_lock_targets(dir: &Path, limit: usize) -> Vec<PathBuf> {
    fn scan_one(
        folder: &Path,
        limit: usize,
        mut collect_dirs: Option<&mut Vec<PathBuf>>,
        out: &mut Vec<PathBuf>,
    ) {
        let pat = long_pattern(folder);
        let mut data = WIN32_FIND_DATAW::default();
        let Ok(h) = (unsafe {
            FindFirstFileExW(
                &pat,
                FindExInfoBasic,
                &mut data as *mut _ as *mut _,
                FindExSearchNameMatch,
                None,
                FIND_FIRST_EX_LARGE_FETCH,
            )
        }) else {
            return;
        };
        loop {
            if out.len() >= limit {
                break;
            }
            if !is_dot_entry(&data.cFileName) {
                let attr = data.dwFileAttributes;
                let is_dir = (attr & FILE_ATTRIBUTE_DIRECTORY.0) != 0;
                let is_reparse = (attr & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0;
                let name = from_wide(&data.cFileName);
                if is_dir {
                    if !is_reparse {
                        if let Some(dirs) = collect_dirs.as_deref_mut() {
                            if dirs.len() < 32 {
                                dirs.push(folder.join(name));
                            }
                        }
                    }
                } else {
                    let low = name.to_ascii_lowercase();
                    if low.ends_with(".exe") || low.ends_with(".dll") {
                        out.push(folder.join(name));
                    }
                }
            }
            if unsafe { FindNextFileW(h, &mut data) }.is_err() {
                break;
            }
        }
        unsafe {
            let _ = FindClose(h);
        }
    }

    let mut out = Vec::new();
    let mut subdirs = Vec::new();
    scan_one(dir, limit, Some(&mut subdirs), &mut out);
    for sub in subdirs {
        if out.len() >= limit {
            break;
        }
        scan_one(&sub, limit, None, &mut out);
    }
    out
}

/// Consulta o Windows Restart Manager (`rstrtmgr.dll`) dinamicamente para descobrir quais processos
/// estão travando `.exe`/`.dll` em `dir` (top-level + 1º nível), excluindo o próprio Prisma e PIDs <= 4.
pub fn locking_processes(dir: &Path) -> Vec<(u32, String)> {
    if !dir.is_dir() || super::is_link(dir) {
        return Vec::new();
    }
    let files = collect_lock_targets(dir, 64);
    if files.is_empty() {
        return Vec::new();
    }
    unsafe {
        let Ok(raw_lib) = LoadLibraryExW(w!("rstrtmgr.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) else {
            return Vec::new();
        };
        let lib = DllGuard(raw_lib);
        let (Some(p_start), Some(p_reg), Some(p_list), Some(p_end)) = (
            GetProcAddress(lib.0, s!("RmStartSession")),
            GetProcAddress(lib.0, s!("RmRegisterResources")),
            GetProcAddress(lib.0, s!("RmGetList")),
            GetProcAddress(lib.0, s!("RmEndSession")),
        ) else {
            return Vec::new();
        };
        let rm_start: RmStartSessionFn = std::mem::transmute(p_start);
        let rm_reg: RmRegisterResourcesFn = std::mem::transmute(p_reg);
        let rm_list: RmGetListFn = std::mem::transmute(p_list);
        let rm_end: RmEndSessionFn = std::mem::transmute(p_end);

        let mut handle = 0u32;
        let mut session_key = [0u16; 34];
        if rm_start(&mut handle, 0, session_key.as_mut_ptr()) != ERROR_SUCCESS.0 {
            return Vec::new();
        }
        let _guard = RmSessionGuard { handle, end: rm_end };

        let wides: Vec<Vec<u16>> = files.iter().map(|f| wide(&f.display().to_string())).collect();
        let ptrs: Vec<PCWSTR> = wides.iter().map(|w| PCWSTR(w.as_ptr())).collect();
        if rm_reg(handle, ptrs.len() as u32, ptrs.as_ptr(), 0, std::ptr::null(), 0, std::ptr::null())
            != ERROR_SUCCESS.0
        {
            return Vec::new();
        }

        let mut needed = 0u32;
        let mut count = 0u32;
        let mut reasons = 0u32;
        let mut buf: Vec<RmProcessInfo> = Vec::new();
        let mut res = rm_list(handle, &mut needed, &mut count, std::ptr::null_mut(), &mut reasons);
        for _ in 0..3 {
            if res != ERROR_MORE_DATA.0 || needed == 0 {
                break;
            }
            let cap = (needed as usize).min(1024) + 8;
            buf.resize(cap, RmProcessInfo::default());
            count = buf.len() as u32;
            res = rm_list(handle, &mut needed, &mut count, buf.as_mut_ptr(), &mut reasons);
        }
        if (res != ERROR_SUCCESS.0 && res != ERROR_MORE_DATA.0) || count == 0 {
            return Vec::new();
        }

        let me = std::process::id();
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for info in &buf[..(count as usize).min(buf.len())] {
            let pid = info.process.pid;
            if pid <= 4 || pid == me || info.app_type == RM_APP_CRITICAL || !seen.insert(pid) {
                continue;
            }
            let mut name = from_wide(&info.app_name);
            if name.is_empty() {
                name = crate::sys::procs::image_path(pid)
                    .map(|p| crate::sys::procs::exe_name(&p))
                    .unwrap_or_else(|| format!("PID {pid}"));
            }
            out.push((pid, name));
        }
        out
    }
}

fn image_path_from_handle(h: HANDLE) -> Option<String> {
    unsafe {
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).ok()?;
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

/// Fecha gentilmente (`WM_CLOSE` + espera curta + `TerminateProcess` apenas como fallback)
/// somente processos cujo executável resida estritamente dentro de `dir`.
/// Mantém o `HANDLE` aberto desde a verificação de imagem até o término para eliminar TOCTOU de reuso de PID.
fn close_in_dir_helpers(dir: &Path, pids: &[u32]) {
    if pids.is_empty() {
        return;
    }
    let dir_low = dir
        .display()
        .to_string()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase();
    let me = std::process::id();
    let mut pinned: Vec<(u32, HandleGuard)> = Vec::new();
    for &pid in pids {
        if pid <= 4 || pid == me {
            continue;
        }
        let Ok(raw) = (unsafe {
            OpenProcess(
                PROCESS_TERMINATE | PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
                false,
                pid,
            )
        }) else {
            continue;
        };
        let guard = HandleGuard(raw);
        if let Some(img) = image_path_from_handle(guard.0) {
            let img_low = img.replace('/', "\\").to_ascii_lowercase();
            if starts_with_dir_low(&img_low, &dir_low) {
                pinned.push((pid, guard));
            }
        }
    }
    if pinned.is_empty() {
        return;
    }
    let pid_set: HashSet<u32> = pinned.iter().map(|(pid, _)| *pid).collect();
    for h in crate::sys::procs::all_windows() {
        if pid_set.contains(&crate::sys::procs::window_pid(h)) {
            unsafe {
                let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }
    let deadline = Instant::now() + Duration::from_millis(1500);
    for (_, guard) in pinned {
        unsafe {
            let rem = deadline.saturating_duration_since(Instant::now()).as_millis().min(1500) as u32;
            if WaitForSingleObject(guard.0, rem) != WAIT_OBJECT_0 {
                let _ = TerminateProcess(guard.0, 1);
                let _ = WaitForSingleObject(guard.0, 800);
            }
        }
    }
}

// ---------- Leftovers, Scanner & Orphan Hunter ----------

#[derive(Clone, Debug, PartialEq)]
pub enum LeftKind {
    Folder,
    File,
    Registry(isize, String),
}

#[derive(Clone, Debug)]
pub struct Leftover {
    pub program: String,
    pub label: String,
    pub kind: LeftKind,
    pub size: u64,
    pub on: bool,
}

fn norm(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(|c| c.to_lowercase()).collect()
}

/// Nome sem versão e sem arquitetura: "Foo Bar 1.2 (x64)" vira "Foo Bar".
fn clean_name(n: &str) -> String {
    let base = n.split('(').next().unwrap_or(n);
    let mut parts: Vec<&str> = base.split_whitespace().collect();
    while let Some(l) = parts.last() {
        let low = l.to_ascii_lowercase();
        let ver = l.trim_start_matches(['v', 'V']).chars().next().is_some_and(|c| c.is_ascii_digit());
        if ver || matches!(low.as_str(), "x64" | "x86" | "64-bit" | "32-bit" | "edition") {
            parts.pop();
        } else {
            break;
        }
    }
    parts.join(" ")
}

fn clean_publisher(p: &str) -> String {
    let mut v: Vec<&str> = p.split([' ', ',']).filter(|s| !s.is_empty()).collect();
    while let Some(l) = v.last() {
        let low = l.trim_end_matches('.').to_ascii_lowercase();
        if matches!(
            low.as_str(),
            "inc" | "llc" | "ltd" | "limited" | "corporation" | "corp" | "gmbh" | "co" | "software"
        ) {
            v.pop();
        } else {
            break;
        }
    }
    v.join(" ")
}

const NEVER: &[&str] = &[
    "windows", "microsoft", "commonfiles", "system32", "programfiles", "programdata", "users", "nvidia",
    "nvidiacorporation", "intel", "amd", "google", "packages", "temp", "cache", "steam", "installer", "common",
    "games", "jogos", "downloads", "programas", "programs",
];

fn too_generic(n: &str) -> bool {
    n.len() < 4 || NEVER.contains(&n)
}

/// Quanto uma pasta `f` (nome já em `norm`) parece ser do programa `nn`: 0 não tem relação, 1
/// parece e 2 é o nome do programa. Só 2 vem marcado: a pasta onde ele foi instalado pode ser uma
/// pasta comum (um jogo direto em `D:\Games`), e com outro nome ela aparece desmarcada.
fn name_grade(f: &str, nn: &str, names: &[String], taken: impl Fn(&str) -> bool) -> u8 {
    if f == nn {
        2
    } else if too_generic(f) || f.len() < 5 || taken(f) {
        0
    } else if names.iter().any(|n| f == n || (n.len() >= 5 && (f.starts_with(n.as_str()) || n.starts_with(f)))) {
        1
    } else {
        0
    }
}

fn is_dot_entry(name: &[u16; 260]) -> bool {
    (name[0] == b'.' as u16 && name[1] == 0)
        || (name[0] == b'.' as u16 && name[1] == b'.' as u16 && name[2] == 0)
}

fn long_pattern(dir: &Path) -> HSTRING {
    // O prefixo Win32 `\\?\` desliga normalização de `/` -> `\`, então normalizamos antes.
    let raw = dir.display().to_string().replace('/', "\\");
    let trimmed = raw.trim_end_matches('\\');
    let pat = if !dir.is_absolute() {
        format!("{trimmed}\\*")
    } else if trimmed.starts_with(r"\\?\") {
        format!("{trimmed}\\*")
    } else if let Some(unc) = trimmed.strip_prefix(r"\\") {
        format!(r"\\?\UNC\{unc}\*")
    } else {
        format!(r"\\?\{trimmed}\*")
    };
    HSTRING::from(pat)
}

/// Calcula tamanho de pasta iterativamente via `FindFirstFileExW(FindExInfoBasic, FIND_FIRST_EX_LARGE_FETCH)`
/// sem syscalls extras de `stat`, pulando estritamente `.`, `..` e qualquer diretório reparse point
/// (junções NTFS, symlinks, OneDrive) para impedir loops infinitos ou tamanhos inflados.
fn folder_size(p: &Path) -> u64 {
    if super::is_link(p) {
        return 0;
    }
    let mut total = 0u64;
    let mut stack: Vec<(PathBuf, u8)> = vec![(p.to_path_buf(), 0)];
    while let Some((d, depth)) = stack.pop() {
        let pat = long_pattern(&d);
        let mut data = WIN32_FIND_DATAW::default();
        let Ok(h) = (unsafe {
            FindFirstFileExW(
                &pat,
                FindExInfoBasic,
                &mut data as *mut _ as *mut _,
                FindExSearchNameMatch,
                None,
                FIND_FIRST_EX_LARGE_FETCH,
            )
        }) else {
            continue;
        };
        loop {
            if !is_dot_entry(&data.cFileName) {
                let attr = data.dwFileAttributes;
                let is_dir = (attr & FILE_ATTRIBUTE_DIRECTORY.0) != 0;
                if is_dir {
                    if (attr & FILE_ATTRIBUTE_REPARSE_POINT.0) == 0 && depth < 64 {
                        stack.push((d.join(from_wide(&data.cFileName)), depth + 1));
                    }
                } else {
                    let sz = ((data.nFileSizeHigh as u64) << 32) | (data.nFileSizeLow as u64);
                    total = total.saturating_add(sz);
                }
            }
            if unsafe { FindNextFileW(h, &mut data) }.is_err() {
                break;
            }
        }
        unsafe {
            let _ = FindClose(h);
        }
    }
    total
}

// ---------- Background Lazy Size Hydration ----------

#[derive(Default)]
struct SizeCache {
    values: HashMap<String, u64>,
    pending: HashSet<String>,
    queue: VecDeque<String>,
    nsis_values: HashMap<String, bool>,
    nsis_pending: HashSet<String>,
    nsis_queue: VecDeque<String>,
    running: bool,
}

static SIZE_CACHE: OnceLock<Mutex<SizeCache>> = OnceLock::new();

fn size_cache() -> &'static Mutex<SizeCache> {
    SIZE_CACHE.get_or_init(|| Mutex::new(SizeCache::default()))
}

fn invalidate_size_cache_for(programs: &[&Program]) {
    let mut cache = size_cache().lock().unwrap_or_else(|e| e.into_inner());
    for p in programs {
        if !p.location.is_empty() {
            cache.values.remove(&norm_path_low(&p.location));
        }
        if let Some(exe) = extract_exe_path(&p.uninstall) {
            cache.nsis_values.remove(&norm_path_low(&exe));
        }
    }
}

/// Garante que a hidratação e o Restart Manager nunca operem na raiz de um disco, pastas do Windows,
/// perfil do usuário ou pastas compartilhadas (ex.: `InstallLocation = C:\Program Files` ou `C:\Windows\SysWOW64`).
fn is_safe_size_root(loc: &str) -> bool {
    let trimmed = loc.trim().trim_matches('"').replace('/', "\\");
    let trimmed = trimmed.trim_end_matches('\\');
    if !is_local_drive_path(trimmed) {
        return false;
    }
    let low = trimmed.to_ascii_lowercase();
    let p = Path::new(trimmed);
    if p.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return false;
    }
    let leaf = p.file_name().map(|s| norm(&s.to_string_lossy())).unwrap_or_default();
    if too_generic(&leaf) {
        return false;
    }
    // Em Windows, `C:\Program Files\App` tem 4 componentes: Prefix(`C:`), RootDir(`\`), Normal(`Program Files`), Normal(`App`).
    let depth = p.components().count();
    if depth < 4 {
        return false;
    }
    if low.contains("\\windows\\") || low.ends_with("\\windows") {
        return false;
    }
    if depth == 4 && low.contains("\\users\\") {
        return false;
    }
    const FORBIDDEN_TAILS: &[&str] = &[
        "\\program files",
        "\\program files (x86)",
        "\\programs",
        "\\desktop",
        "\\downloads",
        "\\documents",
        "\\documentos",
        "\\appdata\\local",
        "\\appdata\\roaming",
        "\\appdata\\locallow",
    ];
    !FORBIDDEN_TAILS.iter().any(|t| low.ends_with(t))
}

/// Hidrata sob demanda em background o tamanho real de programas com `size == 0 && !location.is_empty()`
/// e detecta binários NSIS sem bloquear a thread da UI.
/// Devolve `true` quando preencheu algum dado novo nesta chamada.
pub fn hydrate_missing_sizes(programs: &mut [Program]) -> bool {
    let cache_lock = size_cache();
    let mut updated = false;
    let mut should_spawn = false;
    {
        let mut cache = cache_lock.lock().unwrap_or_else(|e| e.into_inner());
        for p in programs.iter_mut() {
            if !p.broken && p.kind == InstallerKind::Unknown {
                if let Some(exe) = extract_exe_path(&p.uninstall) {
                    if is_local_drive_path(&exe)
                        && !is_system_uninstaller_exe(&exe)
                        && exe.to_ascii_lowercase().ends_with(".exe")
                    {
                        let nkey = norm_path_low(&exe);
                        if let Some(&is_nsis) = cache.nsis_values.get(&nkey) {
                            if is_nsis {
                                p.kind = InstallerKind::Nsis;
                                p.engine = InstallerKind::Nsis.tag();
                                updated = true;
                            }
                        } else if !cache.nsis_pending.contains(&nkey) {
                            cache.nsis_pending.insert(nkey);
                            cache.nsis_queue.push_back(exe);
                        }
                    }
                }
            }
            if p.size > 0 || p.location.is_empty() || p.broken {
                continue;
            }
            let key = norm_path_low(&p.location);
            if let Some(&sz) = cache.values.get(&key) {
                if sz > 0 {
                    p.size = sz;
                    updated = true;
                }
            } else if is_safe_size_root(&p.location) && !cache.pending.contains(&key) {
                cache.pending.insert(key);
                cache.queue.push_back(p.location.clone());
            }
        }
        if !cache.running && (!cache.queue.is_empty() || !cache.nsis_queue.is_empty()) {
            cache.running = true;
            should_spawn = true;
        }
    }
    if should_spawn {
        let spawned = std::thread::Builder::new().name("uninst-sizes".into()).spawn(|| {
            let cache_lock = size_cache();
            loop {
                let (next_loc, next_nsis) = {
                    let mut cache = cache_lock.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(loc) = cache.queue.pop_front() {
                        (Some(loc), None)
                    } else if let Some(exe) = cache.nsis_queue.pop_front() {
                        (None, Some(exe))
                    } else {
                        cache.running = false;
                        (None, None)
                    }
                };
                if let Some(loc) = next_loc {
                    let path = Path::new(&loc);
                    let sz = if path.is_dir() { folder_size(path) } else { 0 };
                    let key = norm_path_low(&loc);
                    let mut cache = cache_lock.lock().unwrap_or_else(|e| e.into_inner());
                    cache.values.insert(key.clone(), sz);
                    cache.pending.remove(&key);
                } else if let Some(exe) = next_nsis {
                    let is_nsis = is_nsis_binary(Path::new(&exe));
                    let key = norm_path_low(&exe);
                    let mut cache = cache_lock.lock().unwrap_or_else(|e| e.into_inner());
                    cache.nsis_values.insert(key.clone(), is_nsis);
                    cache.nsis_pending.remove(&key);
                } else {
                    break;
                }
            }
        });
        if spawned.is_err() {
            let mut cache = cache_lock.lock().unwrap_or_else(|e| e.into_inner());
            cache.running = false;
        }
    }
    updated
}

pub fn size_hydration_active() -> bool {
    size_cache().lock().unwrap_or_else(|e| e.into_inner()).running
}

fn roots() -> Vec<PathBuf> {
    let mut v = Vec::new();
    // Pelo Windows, e não pelas variáveis: o que aparece aqui pode ir para a Lixeira.
    for id in [
        FOLDERID_ProgramFiles,
        FOLDERID_ProgramFilesX86,
        FOLDERID_ProgramData,
        FOLDERID_RoamingAppData,
        FOLDERID_LocalAppData,
        FOLDERID_UserProgramFiles,
    ] {
        let p = super::known_folder(&id);
        if !p.as_os_str().is_empty() {
            v.push(p);
        }
    }
    v
}

/// Comparação zero-alloc de prefixo de diretório sobre caminhos já em minúsculas e sem `\` final.
fn starts_with_dir_low(a: &str, b: &str) -> bool {
    a == b || (a.len() > b.len() && a.starts_with(b) && a.as_bytes()[b.len()] == b'\\')
}

/// Pasta tirada do ícone ou do desinstalador, para quem não informa onde foi instalado.
fn dir_of(cmd: &str) -> Option<PathBuf> {
    let path = extract_exe_path(cmd)?;
    let p = Path::new(&path);
    if !p.is_absolute() {
        return None;
    }
    let dir = p.parent()?;
    let low = dir.to_string_lossy().to_ascii_lowercase();
    if low.contains("\\windows\\")
        || low.contains("\\installshield")
        || low.contains("package cache")
        || dir.parent().is_none()
    {
        return None;
    }
    Some(dir.to_path_buf())
}

fn stem_of(cmd: &str) -> Option<String> {
    let path = extract_exe_path(cmd)?;
    if !path.to_ascii_lowercase().ends_with(".exe") {
        return None;
    }
    let name = Path::new(&path).file_stem()?.to_string_lossy().to_string();
    let n = norm(&name);
    (!n.starts_with("unins") && !n.starts_with("setup") && !n.starts_with("update")).then_some(n)
}

// ---------- Parser seguro de atalhos .lnk (MS-SHLLINK) ----------

fn read_u16_le(b: &[u8], off: usize) -> Option<u16> {
    let end = off.checked_add(2)?;
    let s = b.get(off..end)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

fn read_u32_le(b: &[u8], off: usize) -> Option<u32> {
    let end = off.checked_add(4)?;
    let s = b.get(off..end)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_cstr_ansi(b: &[u8], off: usize) -> Option<String> {
    let slice = b.get(off..)?;
    let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    let raw = &slice[..end];
    if raw.is_ascii() {
        return Some(String::from_utf8_lossy(raw).into_owned());
    }
    unsafe {
        let n = MultiByteToWideChar(CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), raw, None);
        if n > 0 {
            let mut w = vec![0u16; n as usize];
            let written = MultiByteToWideChar(CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), raw, Some(&mut w));
            if written > 0 {
                return Some(String::from_utf16_lossy(&w[..written as usize]));
            }
        }
    }
    Some(String::from_utf8_lossy(raw).into_owned())
}

fn read_cstr_utf16(b: &[u8], off: usize) -> Option<String> {
    let slice = b.get(off..)?;
    let mut units = Vec::new();
    for chunk in slice.chunks_exact(2) {
        let u = u16::from_le_bytes([chunk[0], chunk[1]]);
        if u == 0 {
            break;
        }
        units.push(u);
    }
    Some(String::from_utf16_lossy(&units))
}

fn join_lnk_parts(base: &str, suffix: &str) -> String {
    if suffix.is_empty() {
        base.to_string()
    } else if base.ends_with('\\') || suffix.starts_with('\\') {
        format!("{base}{suffix}")
    } else {
        format!("{base}\\{suffix}")
    }
}

/// Extrai com segurança o caminho local alvo de um arquivo `.lnk` (LinkInfo Unicode/ANSI
/// e bloco ExtraData `EnvironmentVariableDataBlock`), sem COM e sem panics em arquivos corrompidos.
pub(crate) fn lnk_target(path: &Path) -> Option<String> {
    let f = std::fs::File::open(path).ok()?;
    let mut b = Vec::with_capacity(4096);
    f.take(65_536).read_to_end(&mut b).ok()?;
    lnk_target_bytes(&b)
}

fn lnk_target_bytes(b: &[u8]) -> Option<String> {
    const SHLLINK_CLSID: [u8; 16] = [
        0x01, 0x14, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
    ];
    if b.len() < 76 || read_u32_le(b, 0)? != 0x4C || b.get(4..20) != Some(SHLLINK_CLSID.as_slice()) {
        return None;
    }
    let flags = read_u32_le(b, 20)?;
    let mut pos = 76usize;
    if (flags & 0x01) != 0 {
        let id_len = read_u16_le(b, pos)? as usize;
        pos = pos.checked_add(2)?.checked_add(id_len)?;
    }
    if (flags & 0x02) != 0 && pos + 28 <= b.len() {
        let info_start = pos;
        let info_size = read_u32_le(b, info_start)? as usize;
        let info_end = info_start.checked_add(info_size)?.min(b.len());
        if let Some(info) = b.get(info_start..info_end) {
            if info.len() >= 28 {
                let info_hdr = read_u32_le(info, 4)? as usize;
                let info_flags = read_u32_le(info, 8)?;
                if (info_flags & 0x01) != 0 {
                    if info_hdr >= 0x24 && info.len() >= 36 {
                        let base_off = read_u32_le(info, 28)? as usize;
                        let suf_off = read_u32_le(info, 32)? as usize;
                        if let Some(base) = read_cstr_utf16(info, base_off) {
                            if !base.is_empty() {
                                let suf = read_cstr_utf16(info, suf_off).unwrap_or_default();
                                return Some(expand_env_vars(&join_lnk_parts(&base, &suf)));
                            }
                        }
                    }
                    let base_off = read_u32_le(info, 16)? as usize;
                    let suf_off = read_u32_le(info, 24)? as usize;
                    if let Some(base) = read_cstr_ansi(info, base_off) {
                        if !base.is_empty() {
                            let suf = read_cstr_ansi(info, suf_off).unwrap_or_default();
                            return Some(expand_env_vars(&join_lnk_parts(&base, &suf)));
                        }
                    }
                }
            }
        }
        pos = info_end;
    }
    // Pula StringData (HasName..HasIconLocation) para alcançar ExtraData (EnvironmentVariableDataBlock).
    let unicode = (flags & 0x80) != 0;
    for bit in [0x04u32, 0x08, 0x10, 0x20, 0x40] {
        if (flags & bit) != 0 {
            let count = read_u16_le(b, pos)? as usize;
            let bytes_len = count.checked_mul(if unicode { 2 } else { 1 })?;
            pos = pos.checked_add(2)?.checked_add(bytes_len)?;
        }
    }
    while b.len().saturating_sub(pos) >= 8 {
        let block_size = read_u32_le(b, pos)? as usize;
        if block_size < 4 {
            break;
        }
        let sig = read_u32_le(b, pos + 4)?;
        if sig == 0xA000_0001 && block_size >= 0x314 {
            if let (Some(w_start), Some(w_end)) = (pos.checked_add(268), pos.checked_add(0x314)) {
                if let Some(wide_slice) = b.get(w_start..w_end) {
                    if let Some(u) = read_cstr_utf16(wide_slice, 0) {
                        if !u.is_empty() {
                            return Some(expand_env_vars(&u));
                        }
                    }
                }
            }
            if let (Some(a_start), Some(a_end)) = (pos.checked_add(8), pos.checked_add(268)) {
                if let Some(ansi_slice) = b.get(a_start..a_end) {
                    if let Some(a) = read_cstr_ansi(ansi_slice, 0) {
                        if !a.is_empty() {
                            return Some(expand_env_vars(&a));
                        }
                    }
                }
            }
        }
        pos = pos.saturating_add(block_size);
    }
    None
}

/// Lugares onde programas costumam deixar pasta com o próprio nome. O `bool` diz se o achado pode
/// vir marcado: em Documentos, Jogos Salvos, LocalLow e na pasta do usuário ficam os saves dos
/// jogos, então ali nada vem marcado.
fn deep_roots() -> Vec<(PathBuf, bool)> {
    let mut v: Vec<(PathBuf, bool)> = roots().into_iter().map(|r| (r, true)).collect();
    let h = super::known_folder(&FOLDERID_Profile);
    if !h.as_os_str().is_empty() {
        for s in ["AppData\\LocalLow", "Saved Games", ""] {
            v.push((h.join(s), false));
        }
    }
    // Documentos pode estar fora da pasta do usuário (OneDrive, outro disco).
    let docs = super::known_folder(&FOLDERID_Documents);
    if !docs.as_os_str().is_empty() {
        v.push((docs.join("My Games"), false));
        v.push((docs, false));
    }
    v
}

/// Procura o que sobrou. `others` são os programas que seguem instalados.
/// Nome exato vem marcado. Nome parecido aparece desmarcado, para a pessoa decidir.
pub fn scan(p: &Program, others: &[Program]) -> Vec<Leftover> {
    scan_in(p, others, &deep_roots())
}

fn scan_shortcuts_in(
    roots: &[(PathBuf, bool)],
    dir_low_safe: Option<&str>,
    grade: &impl Fn(&str) -> u8,
    add: &mut impl FnMut(PathBuf, bool),
) {
    let check_lnk = |path: &Path| -> bool {
        let Some(dir_low) = dir_low_safe else { return false };
        let is_lnk = path
            .extension()
            .is_some_and(|ext| ext.to_string_lossy().eq_ignore_ascii_case("lnk"));
        if !is_lnk {
            return false;
        }
        lnk_target(path).is_some_and(|t| starts_with_dir_low(&norm_path_low(&t), dir_low))
    };

    for (root, recurse_one) in roots {
        if root.as_os_str().is_empty() {
            continue;
        }
        let Ok(rd) = std::fs::read_dir(root) else { continue };
        for e in rd.flatten() {
            let ep = e.path();
            let is_dir = ep.is_dir();
            let stem = if is_dir {
                norm(&e.file_name().to_string_lossy())
            } else {
                Path::new(&e.file_name())
                    .file_stem()
                    .map(|s| norm(&s.to_string_lossy()))
                    .unwrap_or_default()
            };
            match grade(&stem) {
                2 => add(ep, true),
                1 => add(ep, false),
                _ if is_dir && *recurse_one && !super::is_link(&ep) => {
                    // Subpasta de fabricante no Menu Iniciar (ex.: Start Menu\Programs\Vendor\App.lnk).
                    let Ok(sub_rd) = std::fs::read_dir(&ep) else { continue };
                    for sub in sub_rd.flatten() {
                        let sp = sub.path();
                        let sstem = Path::new(&sub.file_name())
                            .file_stem()
                            .map(|s| norm(&s.to_string_lossy()))
                            .unwrap_or_default();
                        match grade(&sstem) {
                            2 => add(sp, true),
                            1 => add(sp, false),
                            _ if !sp.is_dir() && check_lnk(&sp) => add(sp, true),
                            _ => {}
                        }
                    }
                }
                _ if !is_dir && check_lnk(&ep) => add(ep, true),
                _ => {}
            }
        }
    }
}

fn scan_in(p: &Program, others: &[Program], deep: &[(PathBuf, bool)]) -> Vec<Leftover> {
    let mut out: Vec<Leftover> = Vec::new();
    let name = clean_name(&p.name);
    let nn = norm(&name);
    let pub_clean = clean_publisher(&p.publisher);
    let np = norm(&pub_clean);
    if too_generic(&nn) {
        return out;
    }

    // Pré-indexação linear única dos outros programas instalados (evita alocações em loops internos).
    let other_locs: Vec<String> = others
        .iter()
        .filter(|o| !o.location.is_empty())
        .map(|o| norm_path_low(&o.location))
        .collect();
    let shared = |path_low: &str| {
        other_locs
            .iter()
            .any(|o| starts_with_dir_low(o, path_low) || starts_with_dir_low(path_low, o))
    };
    let mut other_names: Vec<String> = others
        .iter()
        .map(|o| norm(&clean_name(&o.name)))
        .filter(|n| n.len() >= 4)
        .collect();
    other_names.sort();
    other_names.dedup();
    let taken = |f: &str| other_names.iter().any(|o| f.starts_with(o.as_str()) || o.starts_with(f));
    let other_pubs: HashSet<String> = others
        .iter()
        .map(|o| norm(&clean_publisher(&o.publisher)))
        .filter(|s| !s.is_empty())
        .collect();
    let publisher_alone = np.is_empty() || !other_pubs.contains(&np);

    // Outros nomes que o mesmo programa usa: sem a empresa na frente, a pasta e o executável.
    let dir = if !p.location.is_empty() {
        Some(PathBuf::from(&p.location))
    } else {
        dir_of(&p.icon).or_else(|| dir_of(&p.uninstall))
    };
    let leaf = dir
        .as_ref()
        .and_then(|d| d.file_name())
        .map(|f| norm(&f.to_string_lossy()))
        .unwrap_or_default();
    let mut names = vec![nn.clone()];
    if !np.is_empty() && nn.len() > np.len() + 3 {
        if let Some(rest) = nn.strip_prefix(&np) {
            names.push(rest.to_string());
        }
    }
    names.push(leaf.clone());
    let stem = stem_of(&p.icon).or_else(|| stem_of(&p.uninstall)).unwrap_or_default();
    names.push(stem.clone());
    names.retain(|n| !too_generic(n) && !taken(n));
    names.dedup();

    let grade = |f: &str| name_grade(f, &nn, &names, &taken);
    let mut seen: HashSet<String> = HashSet::new();
    let mut add = |path: PathBuf, on: bool| {
        if super::is_link(&path) {
            return;
        }
        let s = path.display().to_string();
        let s_low = norm_path_low(&s);
        if seen.contains(&s_low) || shared(&s_low) {
            return;
        }
        let is_dir = path.is_dir();
        if !is_dir && !path.is_file() {
            return;
        }
        let size = if is_dir {
            folder_size(&path)
        } else {
            path.metadata().map(|m| m.len()).unwrap_or(0)
        };
        let safe_on = on && !is_save_protected_path(&s);
        seen.insert(s_low);
        out.push(Leftover {
            program: p.name.clone(),
            label: s,
            kind: if is_dir { LeftKind::Folder } else { LeftKind::File },
            size,
            on: safe_on,
        });
    };

    let dir_low_safe: Option<String> = dir.as_ref().and_then(|d| {
        let dl = norm_path_low(&d.display().to_string());
        (!too_generic(&leaf) && !shared(&dl)).then_some(dl)
    });

    if let Some(d) = &dir {
        if d.is_dir() && !super::is_link(d) && !too_generic(&leaf) {
            add(d.clone(), grade(&leaf) == 2);
        }
    }
    for (root, may_mark) in deep {
        let Ok(rd) = std::fs::read_dir(root) else { continue };
        for e in rd.flatten() {
            let ep = e.path();
            if !ep.is_dir() || super::is_link(&ep) {
                continue;
            }
            let f = norm(&e.file_name().to_string_lossy());
            match grade(&f) {
                2 => add(ep, *may_mark),
                1 => add(ep, false),
                _ if !np.is_empty() && f == np && !too_generic(&np) => {
                    let Ok(inner) = std::fs::read_dir(&ep) else { continue };
                    let mut kids = 0;
                    for i in inner.flatten() {
                        kids += 1;
                        let ip = i.path();
                        if super::is_link(&ip) {
                            continue;
                        }
                        match grade(&norm(&i.file_name().to_string_lossy())) {
                            2 => add(ip, *may_mark),
                            1 => add(ip, false),
                            _ => {}
                        }
                    }
                    if kids <= 1 && publisher_alone {
                        add(ep, false);
                    }
                }
                _ => {}
            }
        }
    }

    let shortcut_roots = [
        (super::known_folder(&FOLDERID_Programs), true),
        (super::known_folder(&FOLDERID_CommonPrograms), true),
        (super::known_folder(&FOLDERID_Desktop), false),
        (super::known_folder(&FOLDERID_PublicDesktop), false),
    ];
    scan_shortcuts_in(&shortcut_roots, dir_low_safe.as_deref(), &grade, &mut add);

    let mut regs: Vec<(HKEY, String, bool)> = Vec::new();
    if !p.key.is_empty() {
        regs.push((HKEY(p.hive as *mut _), p.key.clone(), true));
    }
    if !stem.is_empty() {
        for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
            let base = "Software\\Microsoft\\Windows\\CurrentVersion\\App Paths";
            let Some(k) = open_key(root, base) else { continue };
            for sub in subkeys(k) {
                if norm(sub.to_ascii_lowercase().trim_end_matches(".exe")) == stem {
                    regs.push((root, format!("{base}\\{sub}"), true));
                }
            }
            unsafe {
                let _ = RegCloseKey(k);
            }
        }
    }
    for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        for base in ["Software", "Software\\WOW6432Node"] {
            let Some(k) = open_key(root, base) else { continue };
            for sub in subkeys(k) {
                let n = norm(&sub);
                match grade(&n) {
                    2 => regs.push((root, format!("{base}\\{sub}"), true)),
                    1 => regs.push((root, format!("{base}\\{sub}"), false)),
                    _ if !np.is_empty() && n == np && !too_generic(&np) => {
                        let path = format!("{base}\\{sub}");
                        if let Some(pk) = open_key(root, &path) {
                            let inner = subkeys(pk);
                            for s2 in &inner {
                                match grade(&norm(s2)) {
                                    2 => regs.push((root, format!("{path}\\{s2}"), true)),
                                    1 => regs.push((root, format!("{path}\\{s2}"), false)),
                                    _ => {}
                                }
                            }
                            if inner.len() <= 1 && publisher_alone {
                                regs.push((root, path.clone(), false));
                            }
                            unsafe {
                                let _ = RegCloseKey(pk);
                            }
                        }
                    }
                    _ => {}
                }
            }
            unsafe {
                let _ = RegCloseKey(k);
            }
        }
    }
    for (root, path, on) in regs {
        let Some(k) = open_key(root, &path) else { continue };
        unsafe {
            let _ = RegCloseKey(k);
        }
        let hive = if root == HKEY_CURRENT_USER { "HKCU" } else { "HKLM" };
        let label = format!("{hive}\\{path}");
        let low = label.to_ascii_lowercase();
        if seen.insert(low) {
            out.push(Leftover {
                program: p.name.clone(),
                label,
                kind: LeftKind::Registry(root.0 as isize, path),
                size: 0,
                on,
            });
        }
    }
    out
}

// ---------- Standalone Orphan Leftover Hunter ----------

const ORPHAN_ALLOWLIST: &[&str] = &[
    // Sistema, Windows, Shell, caches nativos
    "windowsapps", "windowspowershell", "windowsdefender", "windowsnt", "windowsupdate",
    "connecteddevicesplatform", "comms", "d3dscache", "dxccache", "crashdumps", "elevateddiagnostics",
    "fontcache", "history", "inetcache", "inetcookies", "locallow", "roaming", "local", "caches",
    "assembly", "complus", "cryptneturlcache", "diagnostics", "drivers", "iconcache", "identitycrl",
    "isolatedstorage", "licensing", "migwiz", "network", "peerdistrepub", "publishers", "speech",
    "startmenu", "system", "systemcertificates", "themes", "usoshared", "usoprivate", "virtualstore",
    "winrt", "wpdshext", "default", "public", "allusers", "appdata", "applicationdata", "desktop",
    "documents", "favorites", "links", "music", "pictures", "savedgames", "searches", "videos",
    "onedrive", "edge", "msedge", "webview2", "ebwebview", "dotnet", "nuget", "msbuild",
    "visualstudio", "vscode", "code", "powershell", "terminal", "winget", "store", "xbox",
    "gamingservices", "directx", "opengl", "vulkan", "khronos", "chromium", "electron", "squirrel",
    "squirreltemp", "crashpad", "sentry", "telemetry", "logs", "backup", "backups", "packagecache",
    "temp", "tmp", "cache", "packages", "programs", "enus", "ptbr", "eses", "services", "security",
    "identities", "softwaredistribution", "templates", "placeholdertilelogofolder",
    "toastnotificationmanagercompat",
    // Drivers, GPU, periféricos e áudio
    "nvbackend", "nvtelemetry", "radeon", "realtek", "qualcomm", "broadcom", "marvell", "logitech",
    "logi", "razer", "corsair", "steelseries", "asus", "gigabyte", "dell", "hewlettpackard",
    "lenovo", "acer", "samsung", "sony", "nintendo", "wacom", "elgato", "focusrite", "dolby",
    "nahimic", "creative", "synaptics", "elan", "vigem", "nefarius", "vbaudio", "amd", "intel",
    // Navegadores e ecossistemas comuns
    "chrome", "mozilla", "firefox", "brave", "bravesoftware", "opera", "operasoftware", "vivaldi",
    "apple", "applecomputer", "icloud", "adobe", "adobesystems", "autodesk", "corel", "dropbox",
    "mega", "nextcloud", "proton", "1password", "bitwarden", "keepass", "keepassxc", "tailscale",
    "wireguard", "openvpn", "cloudflare", "discord", "slack", "telegram", "whatsapp", "zoom",
    "teams", "spotify", "videolan", "handbrake", "audacity", "gimp", "blender", "blenderfoundation",
    "inkscape", "krita", "godot", "unity", "unity3d", "unrealengine",
    // Launchers de jogos, emuladores, anti-cheat e utilitários gamer
    "valve", "steampowered", "epicgames", "epicgameslauncher", "gogcom", "ubisoft",
    "ubisoftgamelauncher", "electronicarts", "eadesktop", "origin",
    "battlenet", "blizzard", "blizzardentertainment", "riotgames", "riot", "rockstargames",
    "rockstar", "bethesda", "bethesdanet", "itch", "playnite", "heroic", "retroarch", "pcsx2",
    "dolphin", "rpcs3", "duckstation", "ppsspp", "yuzu", "ryujinx", "cemu", "easyanticheat",
    "battleye", "vanguard", "faceit", "punkbuster", "denuvo", "overwolf", "curseforge", "modrinth",
    "nexusmods", "vortex", "reshade", "specialk", "rtss", "rivatuner", "msiafterburner", "hwinfo",
    "cpuz", "gpuz", "presentmon", "capframex", "obsstudio",
    // Toolchains, SDKs, linguagens e agentes/IA
    "rustup", "cargo", "rust", "npmcache", "nodejs", "node", "pnpm", "yarn", "deno", "python",
    "pythonsoftwarefoundation", "pyenv", "conda", "anaconda", "miniconda", "poetry", "virtualenvs",
    "java", "oracle", "openjdk", "adoptium", "eclipse", "gradle", "maven", "android", "flutter",
    "dart", "golang", "mingw", "msys", "msys64", "cygwin", "docker", "podman", "kubernetes",
    "helm", "terraform", "azure", "gcloud", "github", "githubcli", "gitlab", "gnupg", "openssl",
    "cmake", "ninja", "llvm", "clang", "vcpkg", "conan", "jetbrains", "cursor", "windsurf",
    "antigravity", "claude", "anthropic", "gemini", "openai", "ollama", "huggingface", "lmstudio",
    "comfyui", "prisma", "prismalauncher",
];

/// Protege pastas de sistema, drivers, runtimes, toolchains e launchers contra falsos positivos órfãos.
pub(crate) fn is_orphan_protected(raw_name: &str) -> bool {
    let trimmed = raw_name.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('.')
        || trimmed.starts_with('{')
        || trimmed.starts_with('$')
    {
        return true;
    }
    let n = norm(trimmed);
    if too_generic(&n) || n.len() < 4 {
        return true;
    }
    if ORPHAN_ALLOWLIST.contains(&n.as_str()) {
        return true;
    }
    const PREFIXES: &[&str] = &[
        "microsoft",
        "windows",
        "nvidia",
        "intel",
        "amd",
        "python",
        "epicgames",
        "jetbrains",
        "adobe",
        "google",
        "mozilla",
        "dotnet",
        "visual",
        "prisma",
        "steam",
        "ubisoft",
        "blizzard",
        "electronicarts",
        "gogcom",
        "battlenet",
        "regid",
    ];
    PREFIXES.iter().any(|p| n.starts_with(p))
}

fn build_installed_tokens(installed: &[Program], prog_dirs: &[PathBuf]) -> Vec<String> {
    fn push(set: &mut HashSet<String>, s: &str) {
        let n = norm(s);
        if n.len() >= 4 {
            set.insert(n);
        }
    }
    let mut set = HashSet::new();
    for p in installed {
        push(&mut set, &p.name);
        push(&mut set, &clean_name(&p.name));
        let pub_c = clean_publisher(&p.publisher);
        if !pub_c.is_empty() {
            push(&mut set, &pub_c);
            push(&mut set, &p.publisher);
        }
        if !p.location.is_empty() {
            let lp = Path::new(&p.location);
            if let Some(leaf) = lp.file_name() {
                push(&mut set, &leaf.to_string_lossy());
            }
            if let Some(parent) = lp.parent().and_then(|d| d.file_name()) {
                let pn = norm(&parent.to_string_lossy());
                if !too_generic(&pn) {
                    set.insert(pn);
                }
            }
        }
        if let Some(st) = stem_of(&p.icon) {
            push(&mut set, &st);
        }
        if let Some(st) = stem_of(&p.uninstall) {
            push(&mut set, &st);
        }
    }
    // Também indexa pastas de 1º nível em Program Files / Program Files (x86) para nunca
    // acusar apps portáteis ou sem entrada Uninstall de serem órfãos.
    for dir in prog_dirs {
        let Ok(rd) = std::fs::read_dir(dir) else { continue };
        for e in rd.flatten() {
            if e.path().is_dir() {
                push(&mut set, &e.file_name().to_string_lossy());
            }
        }
    }
    let mut tokens: Vec<String> = set.into_iter().collect();
    tokens.sort();
    tokens
}

fn matches_installed(folder_norm: &str, tokens: &[String]) -> bool {
    tokens.iter().any(|t| {
        folder_norm == t
            || (folder_norm.len() >= 5 && t.len() >= 5 && (folder_norm.starts_with(t.as_str()) || t.starts_with(folder_norm)))
    })
}

fn is_program_files_target(target_low: &str) -> bool {
    target_low.ends_with(".exe")
        && !target_low.contains("\\windowsapps\\")
        && (target_low.contains("\\program files\\")
            || target_low.contains("\\program files (x86)\\")
            || target_low.contains("\\programs\\"))
}

/// Motor puro e testável do caçador de sobras órfãs (pastas órfãs + atalhos `.lnk` quebrados).
/// Todos os itens retornam com `on = false` para revisão segura da pessoa.
pub(crate) fn scan_orphans_in(
    installed: &[Program],
    orphan_roots: &[(PathBuf, &str)],
    shortcut_roots: &[(PathBuf, &str, bool)],
    prog_dirs: &[PathBuf],
) -> Vec<Leftover> {
    let tokens = build_installed_tokens(installed, prog_dirs);
    let prog_dir_lows: HashSet<String> = prog_dirs
        .iter()
        .map(|d| d.display().to_string().replace('/', "\\").trim_end_matches('\\').to_ascii_lowercase())
        .collect();
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    for (root, origin) in orphan_roots {
        if root.as_os_str().is_empty() {
            continue;
        }
        let Ok(rd) = std::fs::read_dir(root) else { continue };
        for e in rd.flatten() {
            let ep = e.path();
            if !ep.is_dir() || super::is_link(&ep) {
                continue;
            }
            let ep_low = ep
                .display()
                .to_string()
                .replace('/', "\\")
                .trim_end_matches('\\')
                .to_ascii_lowercase();
            if prog_dir_lows.contains(&ep_low) {
                continue;
            }
            let raw_name = e.file_name().to_string_lossy().to_string();
            if is_orphan_protected(&raw_name) {
                continue;
            }
            let fn_norm = norm(&raw_name);
            if matches_installed(&fn_norm, &tokens) {
                continue;
            }
            let label = ep.display().to_string();
            if !seen.insert(ep_low) {
                continue;
            }
            let size = folder_size(&ep);
            out.push(Leftover {
                program: format!("Órfã · {origin}"),
                label,
                kind: LeftKind::Folder,
                size,
                on: false,
            });
        }
    }

    let mut check_shortcut_file = |sp: PathBuf, origin: &str| {
        if sp.is_dir()
            || !sp
                .extension()
                .is_some_and(|ext| ext.to_string_lossy().eq_ignore_ascii_case("lnk"))
        {
            return;
        }
        let Some(target) = lnk_target(&sp) else { return };
        let t_low = target.replace('/', "\\").to_ascii_lowercase();
        if !is_local_drive_path(&target) || !is_program_files_target(&t_low) || target.contains('%') {
            return;
        }
        let drive_root = format!("{}:\\", target.as_bytes()[0] as char);
        if is_definitely_missing(Path::new(&drive_root)) {
            return;
        }
        if !is_definitely_missing(Path::new(&target)) {
            return;
        }
        let label = sp.display().to_string();
        if !seen.insert(label.to_ascii_lowercase()) {
            return;
        }
        let size = sp.metadata().map(|m| m.len()).unwrap_or(0);
        out.push(Leftover {
            program: format!("Atalho quebrado · {origin}"),
            label,
            kind: LeftKind::File,
            size,
            on: false,
        });
    };

    for (root, origin, recurse_one) in shortcut_roots {
        if root.as_os_str().is_empty() {
            continue;
        }
        let Ok(rd) = std::fs::read_dir(root) else { continue };
        for e in rd.flatten() {
            let ep = e.path();
            if ep.is_dir() {
                if *recurse_one && !super::is_link(&ep) {
                    if let Ok(sub_rd) = std::fs::read_dir(&ep) {
                        for sub in sub_rd.flatten() {
                            check_shortcut_file(sub.path(), origin);
                        }
                    }
                }
            } else {
                check_shortcut_file(ep, origin);
            }
        }
    }

    out.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.label.to_lowercase().cmp(&b.label.to_lowercase())));
    out
}

/// Lança em segundo plano o caçador autônomo de pastas órfãs (`AppData\Local`, `AppData\Roaming`,
/// `ProgramData`) e atalhos `.lnk` quebrados, entregando tudo desmarcado na tela de revisão.
pub fn start_orphan_scan(installed: Vec<Program>, shared: Shared) {
    {
        let mut j = shared.lock().unwrap_or_else(|e| e.into_inner());
        *j = Job {
            running: true,
            stage: Stage::Scanning,
            orphan_mode: true,
            notes: vec![("Analisando AppData, ProgramData e atalhos quebrados…".to_string(), 1)],
            ..Default::default()
        };
    }
    let shared_err = shared.clone();
    if std::thread::Builder::new().name("cacar-sobras".into()).spawn(move || {
        let orphan_roots = [
            (super::known_folder(&FOLDERID_LocalAppData), "AppData\\Local"),
            (super::known_folder(&FOLDERID_RoamingAppData), "AppData\\Roaming"),
            (super::known_folder(&FOLDERID_ProgramData), "ProgramData"),
        ];
        let shortcut_roots = [
            (super::known_folder(&FOLDERID_Programs), "Menu Iniciar", true),
            (super::known_folder(&FOLDERID_CommonPrograms), "Menu Iniciar", true),
            (super::known_folder(&FOLDERID_Desktop), "Área de Trabalho", false),
            (super::known_folder(&FOLDERID_PublicDesktop), "Área de Trabalho", false),
        ];
        let prog_dirs: Vec<PathBuf> = [
            FOLDERID_ProgramFiles,
            FOLDERID_ProgramFilesX86,
            FOLDERID_UserProgramFiles,
        ]
        .iter()
        .map(super::known_folder)
        .filter(|p| !p.as_os_str().is_empty())
        .collect();

        let found = scan_orphans_in(&installed, &orphan_roots, &shortcut_roots, &prog_dirs);
        let mut j = shared.lock().unwrap_or_else(|e| e.into_inner());
        j.notes.push((format!("Varredura concluída: {} itens encontrados", found.len()), 0));
        j.leftovers = found;
        j.running = false;
    }).is_err() {
        let mut j = shared_err.lock().unwrap_or_else(|e| e.into_inner());
        j.notes.push(("Falha ao iniciar a varredura em segundo plano.".to_string(), 2));
        j.running = false;
    }
}

/// Remove prefixo verbatim `\\?\` (ou `\\?\UNC\`) quando o caminho cabe em `MAX_PATH` e normaliza `/` para `\`,
/// preservando `\\?\` em caminhos longos (`>= 260` UTF-16) para `SHCreateItemFromParsingName` / `IFileOperation`.
fn normalize_path_for_shell(path: &str) -> String {
    let normalized = if path.contains('/') {
        path.replace('/', "\\")
    } else {
        path.to_string()
    };
    let stripped = if let Some(unc) = normalized.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(rest) = normalized.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        return normalized;
    };
    if stripped.encode_utf16().count() < 260 {
        stripped
    } else {
        normalized
    }
}

/// Pré-sondagem Win32 rápida (microssegundos): verifica existência via `symlink_metadata` e,
/// para arquivos não-diretório, tenta abrir com acesso `DELETE` + compartilhamento total e
/// `FILE_FLAG_OPEN_REPARSE_POINT`. Arquivos travados (`ERROR_SHARING_VIOLATION`, ex.: `share_mode(0)`)
/// ou sem permissão falham imediatamente sem nunca entrar em `IFileOperation`.
fn can_open_for_delete(path: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if meta.is_dir() || (meta.file_attributes() & FILE_ATTRIBUTE_DIRECTORY.0) != 0 {
        return true;
    }
    let wide_path = HSTRING::from(path.as_os_str());
    // SAFETY: `wide_path` é `HSTRING` NUL-terminado válido durante a chamada síncrona.
    match unsafe {
        CreateFileW(
            &wide_path,
            DELETE.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
    } {
        Ok(h) if !h.is_invalid() => {
            // SAFETY: `h` é um handle válido recém-aberto por `CreateFileW`.
            unsafe {
                let _ = CloseHandle(h);
            }
            true
        }
        _ => false,
    }
}

struct StaGuard(bool);

impl Drop for StaGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: pareia exatamente com `CoInitializeEx` bem-sucedido nesta thread.
            unsafe {
                CoUninitialize();
            }
        }
    }
}

/// Executa `IFileOperation` em apartamento STA estritamente não-modal com `FOFX_RECYCLEONDELETE`
/// (recusa exclusão permanente silenciosa em volumes sem Lixeira, retornando erro em vez de destruir dados).
fn recycle_chunk_ifileop(paths: &[String]) -> bool {
    if paths.is_empty() {
        return false;
    }
    // SAFETY: inicializa COM STA nesta thread; se já estiver em MTA (`RPC_E_CHANGED_MODE`), delega a thread STA dedicada.
    let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    if hr.is_err() {
        return std::thread::scope(|s| {
            s.spawn(|| recycle_chunk_ifileop_sta(paths))
                .join()
                .unwrap_or(false)
        });
    }
    let _sta = StaGuard(true);
    recycle_chunk_ifileop_sta(paths)
}

fn recycle_chunk_ifileop_sta(paths: &[String]) -> bool {
    // SAFETY: garante inicialização COM STA na thread atual (usado por workers recém-criados).
    let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let _sta = StaGuard(hr.is_ok());
    // SAFETY: chamadas COM válidas no apartamento STA inicializado acima.
    unsafe {
        let Ok(fop) = CoCreateInstance::<_, IFileOperation>(&FileOperation, None, CLSCTX_INPROC_SERVER)
        else {
            return false;
        };
        let flags = FILEOPERATION_FLAGS(
            FOF_ALLOWUNDO.0
                | FOF_NOCONFIRMATION.0
                | FOF_SILENT.0
                | FOF_NOERRORUI.0
                | FOF_NOCONFIRMMKDIR.0
                | FOFX_RECYCLEONDELETE.0
                | FOFX_NOCOPYHOOKS.0,
        );
        if fop.SetOperationFlags(flags).is_err() {
            return false;
        }
        for p in paths {
            let w = HSTRING::from(p.as_str());
            let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&w, None) else {
                return false;
            };
            if fop.DeleteItem(&item, None).is_err() {
                return false;
            }
        }
        if fop.PerformOperations().is_err() {
            return false;
        }
        !fop.GetAnyOperationsAborted().map(|b| b.as_bool()).unwrap_or(true)
    }
}

/// Versão silenciosa (sem diálogo modal e sem exclusão permanente silenciosa) de `to_recycle`, usada
/// como fallback unitário de `to_recycle_batch` e em testes/benchmarks headless.
fn to_recycle_silent(path: &str) -> bool {
    let clean = normalize_path_for_shell(path);
    if clean.is_empty() || clean.contains('\0') {
        return false;
    }
    if !can_open_for_delete(Path::new(path)) {
        return false;
    }
    recycle_chunk_ifileop(&[clean])
}

/// Manda para a Lixeira. Se o disco não tiver Lixeira, o Windows avisa antes.
pub fn to_recycle(path: &str) -> bool {
    let clean = normalize_path_for_shell(path);
    if clean.is_empty() || clean.contains('\0') {
        return false;
    }
    let mut from: Vec<u16> = clean.encode_utf16().collect();
    from.push(0);
    from.push(0);
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        fFlags: (FOF_ALLOWUNDO.0 | FOF_NOCONFIRMATION.0 | FOF_WANTNUKEWARNING.0 | FOF_SILENT.0 | FOF_NOERRORUI.0)
            as u16,
        ..Default::default()
    };
    unsafe { SHFileOperationW(&mut op) == 0 && !op.fAnyOperationsAborted.as_bool() }
}

/// Manda múltiplos caminhos para a Lixeira em lotes de até 512 caminhos via COM `IFileOperation`
/// (`FOFX_RECYCLEONDELETE` + modo estritamente não-modal), recusando exclusão permanente silenciosa
/// em volumes sem Lixeira e validando antes via `can_open_for_delete`. Quando há `>= 128` itens
/// vivos, divide em 2 workers STA paralelos; se ainda ocorrer falha parcial, cai para
/// `to_recycle_silent` individual nos itens restantes para preservar status exato por arquivo.
pub fn to_recycle_batch(paths: &[PathBuf]) -> Vec<bool> {
    const CHUNK: usize = 512;
    let mut results = vec![false; paths.len()];
    if paths.is_empty() {
        return results;
    }

    let can_delete: Vec<bool> = if paths.len() >= 64 {
        let next = std::sync::atomic::AtomicUsize::new(0);
        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .clamp(2, 8)
            .min(paths.len());
        let out = std::sync::Mutex::new(vec![false; paths.len()]);
        std::thread::scope(|s| {
            for _ in 0..workers {
                s.spawn(|| {
                    let mut hits = Vec::new();
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if i >= paths.len() {
                            break;
                        }
                        if can_open_for_delete(&paths[i]) {
                            hits.push(i);
                        }
                    }
                    let mut g = out.lock().unwrap_or_else(|e| e.into_inner());
                    for i in hits {
                        g[i] = true;
                    }
                });
            }
        });
        out.into_inner().unwrap_or_else(|e| e.into_inner())
    } else {
        paths.iter().map(|p| can_open_for_delete(p)).collect()
    };

    for (chunk_start, chunk) in paths.chunks(CHUNK).enumerate() {
        let base = chunk_start * CHUNK;
        let mut live_idxs: Vec<usize> = Vec::with_capacity(chunk.len());
        let mut live_paths: Vec<String> = Vec::with_capacity(chunk.len());
        for (off, p) in chunk.iter().enumerate() {
            let idx = base + off;
            if !can_delete[idx] {
                continue;
            }
            let clean = normalize_path_for_shell(&p.display().to_string());
            if clean.is_empty() || clean.contains('\0') {
                continue;
            }
            live_idxs.push(idx);
            live_paths.push(clean);
        }
        if live_paths.is_empty() {
            continue;
        }
        let apply_batch = |idxs: &[usize], clean_slice: &[String], ok: bool, results: &mut [bool]| {
            if ok {
                for &idx in idxs {
                    results[idx] = true;
                }
            } else {
                for (&idx, clean) in idxs.iter().zip(clean_slice.iter()) {
                    if std::fs::symlink_metadata(&paths[idx]).is_err() {
                        results[idx] = true;
                    } else {
                        results[idx] = to_recycle_silent(clean);
                    }
                }
            }
        };

        if live_paths.len() >= 128 {
            let mid = live_paths.len() / 2;
            let (left_ok, right_ok) = std::thread::scope(|s| {
                let left = s.spawn(|| recycle_chunk_ifileop_sta(&live_paths[..mid]));
                let right = s.spawn(|| recycle_chunk_ifileop_sta(&live_paths[mid..]));
                (left.join().unwrap_or(false), right.join().unwrap_or(false))
            });
            apply_batch(&live_idxs[..mid], &live_paths[..mid], left_ok, &mut results);
            apply_batch(&live_idxs[mid..], &live_paths[mid..], right_ok, &mut results);
        } else {
            let ok = recycle_chunk_ifileop(&live_paths);
            apply_batch(&live_idxs, &live_paths, ok, &mut results);
        }
    }
    results
}

fn backup_reg_key(hive: isize, path: &str, backups: &Path) -> bool {
    let hive_tag = if HKEY(hive as *mut _) == HKEY_CURRENT_USER { "HKCU" } else { "HKLM" };
    let label = format!("{hive_tag}\\{path}");
    let _ = std::fs::create_dir_all(backups);
    let safe: String = label.chars().map(|c| if c.is_alphanumeric() { c } else { '_' }).take(80).collect();
    // O nome cortado repete (as chaves Uninstall\{GUID} do Office): a soma (FNV-1a) do caminho inteiro separa.
    let sum = label
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3));
    let file = backups.join(format!("{safe}_{:08x}.reg", sum as u32));
    std::process::Command::new(crate::sys::system_tool("reg"))
        .args(["export", &label, &file.display().to_string(), "/y"])
        .creation_flags(CREATE_NO_WINDOW_FLAG)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Garante que nunca chamaremos `RegDeleteTreeW` na raiz da colmeia ou em chaves de topo/sistema (`Software`, `Software\Microsoft`, `Software\WOW6432Node`).
fn is_safe_delete_reg_path(path: &str) -> bool {
    let trimmed = path.trim();
    if trimmed.is_empty() || trimmed.starts_with('\\') || trimmed.ends_with('\\') {
        return false;
    }
    let parts: Vec<&str> = trimmed.split('\\').filter(|s| !s.is_empty()).collect();
    if parts.len() < 2 {
        return false;
    }
    if parts.len() == 2
        && (parts[1].eq_ignore_ascii_case("wow6432node") || parts[1].eq_ignore_ascii_case("microsoft"))
    {
        return false;
    }
    true
}

/// Valida que a chave fantasma pertence estritamente a uma subchave concreta de `Uninstall`.
fn is_safe_uninstall_key(path: &str) -> bool {
    let low = path.trim().to_ascii_lowercase();
    for base in [UNINSTALL.to_ascii_lowercase(), UNINSTALL32.to_ascii_lowercase()] {
        let prefix = format!("{base}\\");
        if let Some(sub) = low.strip_prefix(&prefix) {
            return !sub.is_empty() && !sub.starts_with('\\') && !sub.ends_with('\\');
        }
    }
    false
}

/// Remove um resto. Arquivos vão para a Lixeira; chaves ganham um .reg antes (sem piscar console).
pub fn remove(l: &Leftover, backups: &Path) -> bool {
    match &l.kind {
        LeftKind::Folder | LeftKind::File => to_recycle(&l.label),
        LeftKind::Registry(hive, path) => {
            if !is_safe_delete_reg_path(path) || !backup_reg_key(*hive, path, backups) {
                return false;
            }
            unsafe {
                let s = wide(path);
                RegDeleteTreeW(HKEY(*hive as *mut _), PCWSTR(s.as_ptr())) == ERROR_SUCCESS
            }
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub enum Stage {
    #[default]
    Restore,
    Removing,
    Scanning,
}

#[derive(Clone, Default)]
pub struct Job {
    pub running: bool,
    pub stage: Stage,
    pub queue: Vec<String>,
    pub current: String,
    pub done: Vec<(String, bool)>,
    pub restore: Option<bool>,
    pub want_restore: bool,
    pub leftovers: Vec<Leftover>,
    pub orphan_mode: bool,
    pub notes: Vec<(String, u8)>,
}

impl Job {
    /// Passo a passo da tela: texto, cor (0 normal, 1 destaque, 2 aviso, 3 apagada) e peso.
    pub fn lines(&self) -> Vec<(String, u8, bool)> {
        let mut v = Vec::new();
        if self.orphan_mode {
            for (text, color) in &self.notes {
                v.push((text.clone(), *color, false));
            }
            if self.running {
                v.push(("Caçando pastas órfãs e atalhos quebrados…".to_string(), 1, true));
            }
            return v;
        }
        match self.restore {
            Some(true) => v.push(("Ponto de restauração criado".to_string(), 0, false)),
            Some(false) => v.push(("O Windows recusou o ponto de restauração".to_string(), 2, false)),
            None if self.want_restore => v.push(("Criando ponto de restauração…".to_string(), 1, true)),
            None => {}
        }
        for n in &self.queue {
            if let Some(d) = self.done.iter().find(|d| &d.0 == n) {
                if d.1 {
                    v.push((format!("Desinstalado: {n}"), 0, false));
                } else {
                    v.push((format!("Não foi removido: {n}"), 2, false));
                }
            } else if *n == self.current {
                v.push((format!("Desinstalando {n}…"), 1, true));
            } else {
                v.push((format!("Na fila: {n}"), 3, false));
            }
        }
        for (text, color) in &self.notes {
            v.push((text.clone(), *color, false));
        }
        if self.stage == Stage::Scanning {
            v.push(("Procurando restos…".to_string(), 1, true));
        }
        v
    }
}

pub type Shared = Arc<Mutex<Job>>;

/// A entrada sumiu da lista do Windows? Alguns desinstaladores demoram um pouco a tirar.
fn removed(p: &Program) -> bool {
    for _ in 0..10 {
        match open_key(HKEY(p.hive as *mut _), &p.key) {
            Some(k) => unsafe {
                let _ = RegCloseKey(k);
            },
            None => return true,
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    false
}

pub fn start(list: Vec<Program>, silent: bool, restore: bool, shared: Shared) {
    let queue: Vec<String> = list.iter().map(|p| p.name.clone()).collect();
    *shared.lock().unwrap_or_else(|e| e.into_inner()) =
        Job { running: true, queue, want_restore: restore, ..Default::default() };
    let shared_err = shared.clone();
    if std::thread::Builder::new().name("desinstalar".into()).spawn(move || {
        if restore {
            let ok = restore_point("Prisma: antes de desinstalar");
            shared.lock().unwrap_or_else(|e| e.into_inner()).restore = Some(ok);
        }
        shared.lock().unwrap_or_else(|e| e.into_inner()).stage = Stage::Removing;

        let all_before = crate::sys::uninstall::list();
        let backups_dir = crate::config::data_dir().join("backups");
        let mut gone = Vec::new();
        for p in &list {
            shared.lock().unwrap_or_else(|e| e.into_inner()).current = p.name.clone();

            let ok = if p.broken {
                // Entrada fantasma (executável já sumiu do disco): valida subchave Uninstall, faz backup .reg e apaga chave morta.
                let reg_ok = if is_safe_uninstall_key(&p.key) && backup_reg_key(p.hive, &p.key, &backups_dir) {
                    unsafe {
                        let s = wide(&p.key);
                        RegDeleteTreeW(HKEY(p.hive as *mut _), PCWSTR(s.as_ptr())) == ERROR_SUCCESS
                    }
                } else {
                    false
                };
                let mut j = shared.lock().unwrap_or_else(|e| e.into_inner());
                if reg_ok {
                    j.notes.push((format!("Entrada órfã removida (com backup .reg): {}", p.name), 0));
                } else {
                    j.notes.push((format!("Falha ao limpar entrada órfã de {}", p.name), 2));
                }
                reg_ok
            } else {
                // Restart Manager: fecha auxiliares presos na pasta própria do programa antes de desinstalar.
                if !p.location.is_empty() && is_safe_size_root(&p.location) {
                    let loc_low = p.location.replace('/', "\\").trim_end_matches('\\').to_ascii_lowercase();
                    let loc_shared = all_before.iter().any(|o| {
                        o.name != p.name
                            && !o.location.is_empty()
                            && {
                                let ol = o.location.replace('/', "\\").trim_end_matches('\\').to_ascii_lowercase();
                                starts_with_dir_low(&ol, &loc_low) || starts_with_dir_low(&loc_low, &ol)
                            }
                    });
                    if !loc_shared {
                        let dir = Path::new(&p.location);
                        let lockers = locking_processes(dir);
                        if !lockers.is_empty() {
                            let mut own_pids = Vec::new();
                            let mut own_names = Vec::new();
                            let mut ext_names = Vec::new();
                            for (pid, pname) in &lockers {
                                let in_dir = crate::sys::procs::image_path(*pid)
                                    .is_some_and(|img| starts_with_dir_low(&img.replace('/', "\\").to_ascii_lowercase(), &loc_low));
                                if in_dir {
                                    own_pids.push(*pid);
                                    own_names.push(pname.clone());
                                } else {
                                    ext_names.push(pname.clone());
                                }
                            }
                            if !own_pids.is_empty() {
                                own_names.sort();
                                own_names.dedup();
                                shared.lock().unwrap_or_else(|e| e.into_inner()).notes.push((
                                    format!(
                                        "Fechando processos em segundo plano de {} ({})…",
                                        p.name,
                                        own_names.join(", ")
                                    ),
                                    1,
                                ));
                                close_in_dir_helpers(dir, &own_pids);
                            }
                            if !ext_names.is_empty() {
                                ext_names.sort();
                                ext_names.dedup();
                                shared.lock().unwrap_or_else(|e| e.into_inner()).notes.push((
                                    format!("Aviso: {} usa arquivos de {}", ext_names.join(", "), p.name),
                                    2,
                                ));
                            }
                        }
                    }
                }
                run_and_wait(&command(p, silent)) && removed(p)
            };

            shared.lock().unwrap_or_else(|e| e.into_inner()).done.push((p.name.clone(), ok));
            // Quem cancelou o desinstalador continua com o programa: nada dele é resto.
            if ok {
                gone.push(p);
            }
        }
        {
            let mut j = shared.lock().unwrap_or_else(|e| e.into_inner());
            j.current.clear();
            j.stage = Stage::Scanning;
        }
        let others = list_all_except(&gone);
        let mut found: Vec<Leftover> = Vec::new();
        let mut seen_idx: HashMap<String, usize> = HashMap::new();
        for p in &gone {
            for item in scan(p, &others) {
                let key = item.label.to_ascii_lowercase();
                if let Some(&idx) = seen_idx.get(&key) {
                    found[idx].on |= item.on;
                } else {
                    seen_idx.insert(key, found.len());
                    found.push(item);
                }
            }
        }
        invalidate_size_cache_for(&gone);
        let mut j = shared.lock().unwrap_or_else(|e| e.into_inner());
        j.leftovers = found;
        j.running = false;
    }).is_err() {
        let mut j = shared_err.lock().unwrap_or_else(|e| e.into_inner());
        j.notes.push(("Falha ao iniciar a desinstalação em segundo plano.".to_string(), 2));
        j.running = false;
    }
}

fn list_all_except(gone: &[&Program]) -> Vec<Program> {
    crate::sys::uninstall::list()
        .into_iter()
        .filter(|o| !gone.iter().any(|g| g.name == o.name))
        .collect()
}

/// Teste: o que seria mostrado se este programa tivesse saído. Só lê.
#[cfg(debug_assertions)]
pub fn scan_preview(name: &str) -> String {
    let all = list();
    let Some(p) = all.iter().find(|p| p.name.to_lowercase().contains(&name.to_lowercase())) else {
        return "nao achei".into();
    };
    let others: Vec<Program> = all.iter().filter(|o| o.name != p.name).cloned().collect();
    let mut s = format!("{} | {} | {}\n", p.name, p.location, p.icon);
    for l in scan(p, &others) {
        s += &format!("{} {} {}\n", if l.on { "[x]" } else { "[ ]" }, l.size >> 20, l.label);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_tmp(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "prisma-unin-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn make_synthetic_lnk(target: &str) -> Vec<u8> {
        // Constrói um arquivo .lnk válido conforme MS-SHLLINK com LinkInfo ANSI.
        let mut b = vec![0u8; 76];
        b[0..4].copy_from_slice(&0x4Cu32.to_le_bytes());
        b[4..20].copy_from_slice(&[
            0x01, 0x14, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
        ]);
        // HasLinkInfo = 0x02
        b[20..24].copy_from_slice(&0x02u32.to_le_bytes());

        let mut target_bytes = target.as_bytes().to_vec();
        target_bytes.push(0);
        let hdr_size = 28u32;
        let base_off = hdr_size;
        let suf_off = hdr_size + target_bytes.len() as u32;
        let info_size = suf_off + 1;

        let mut info = Vec::new();
        info.extend_from_slice(&info_size.to_le_bytes());
        info.extend_from_slice(&hdr_size.to_le_bytes());
        info.extend_from_slice(&0x01u32.to_le_bytes()); // VolumeIDAndLocalBasePath
        info.extend_from_slice(&0u32.to_le_bytes()); // VolumeIDOffset
        info.extend_from_slice(&base_off.to_le_bytes()); // LocalBasePathOffset
        info.extend_from_slice(&0u32.to_le_bytes()); // CommonNetworkRelativeLinkOffset
        info.extend_from_slice(&suf_off.to_le_bytes()); // CommonPathSuffixOffset
        info.extend_from_slice(&target_bytes);
        info.push(0); // empty suffix NUL
        b.extend_from_slice(&info);
        b
    }

    #[test]
    fn saves_folders_never_come_marked() {
        let tmp = unique_tmp("saves");
        let (docs, appd) = (tmp.join("Documents"), tmp.join("AppData"));
        for d in [&docs, &appd] {
            std::fs::create_dir_all(d.join("Zorblaxgame")).unwrap();
        }
        let p = Program { name: "Zorblaxgame".into(), ..Default::default() };
        let out = scan_in(&p, &[], &[(docs.clone(), false), (appd.clone(), true)]);
        let on = |root: &Path| out.iter().find(|l| l.label.starts_with(&root.display().to_string())).map(|l| l.on);
        assert_eq!(on(&docs), Some(false));
        assert_eq!(on(&appd), Some(true));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn only_the_program_name_comes_marked() {
        let names: Vec<String> = ["footool", "meusjogos"].map(String::from).to_vec();
        // A pasta onde foi instalado, com outro nome, aparece desmarcada.
        assert_eq!(name_grade("meusjogos", "footool", &names, |_| false), 1);
        assert_eq!(name_grade("footool", "footool", &names, |_| false), 2);
        assert_eq!(name_grade("outracoisa", "footool", &names, |_| false), 0);
        for n in ["games", "jogos", "downloads", "programas"] {
            assert!(too_generic(n));
        }
    }

    #[test]
    fn command_generates_silent_flags_for_all_six_engines() {
        // 1. MSI
        let msi = Program {
            uninstall: "MsiExec.exe /I{11111111-2222-3333-4444-555555555555}".into(),
            kind: InstallerKind::Msi,
            ..Default::default()
        };
        let msi_bin = crate::sys::system_tool("msiexec");
        assert_eq!(
            command(&msi, true),
            format!("\"{}\" /x {{11111111-2222-3333-4444-555555555555}} /qn /norestart", msi_bin.display())
        );
        assert_eq!(
            command(&msi, false),
            format!("\"{}\" /x {{11111111-2222-3333-4444-555555555555}}", msi_bin.display())
        );

        // 2. Inno Setup
        let inno = Program {
            uninstall: r#""C:\Program Files\MyApp\unins000.exe""#.into(),
            inno: true,
            kind: InstallerKind::Inno,
            ..Default::default()
        };
        assert_eq!(
            command(&inno, true),
            r#""C:\Program Files\MyApp\unins000.exe" /VERYSILENT /SUPPRESSMSGBOXES /NORESTART"#
        );

        // 3. WiX / Burn
        let wix = Program {
            uninstall: r#""C:\ProgramData\Package Cache\{abc}\Bundle.exe" /uninstall"#.into(),
            kind: InstallerKind::WixBurn,
            ..Default::default()
        };
        assert_eq!(
            command(&wix, true),
            r#""C:\ProgramData\Package Cache\{abc}\Bundle.exe" /uninstall /quiet /norestart"#
        );

        // 4. Squirrel / Electron (sem duplicar -s)
        let sq = Program {
            uninstall: r#""C:\Users\u\AppData\Local\Discord\Update.exe" --uninstall"#.into(),
            kind: InstallerKind::Squirrel,
            ..Default::default()
        };
        assert_eq!(
            command(&sq, true),
            r#""C:\Users\u\AppData\Local\Discord\Update.exe" --uninstall -s"#
        );
        let sq_already = Program {
            uninstall: r#""C:\Users\u\AppData\Local\Discord\Update.exe" --uninstall -s"#.into(),
            kind: InstallerKind::Squirrel,
            ..Default::default()
        };
        assert_eq!(command(&sq_already, true), sq_already.uninstall);

        // 5. NSIS (/S maiúsculo no final sem aspas)
        let nsis = Program {
            uninstall: r#""C:\Program Files\NsisTool\uninstall.exe""#.into(),
            kind: InstallerKind::Nsis,
            ..Default::default()
        };
        assert_eq!(command(&nsis, true), r#""C:\Program Files\NsisTool\uninstall.exe" /S"#);

        // 6. InstallShield / QuietUninstallString explícito
        let quiet = Program {
            uninstall: r#""C:\Program Files\OldApp\Setup.exe" -runfromtemp"#.into(),
            quiet: r#""C:\Program Files\OldApp\Setup.exe" /s /v"/qn""#.into(),
            kind: InstallerKind::InstallShield,
            ..Default::default()
        };
        assert_eq!(command(&quiet, true), quiet.quiet);
        assert_eq!(command(&quiet, false), quiet.uninstall);
    }

    #[test]
    fn folder_size_counts_nested_and_skips_ntfs_junctions() {
        let tmp = unique_tmp("fsize");
        let root = tmp.join("root");
        let sub = root.join("nested").join("deep");
        let outside = tmp.join("outside");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(root.join("a.bin"), vec![1u8; 400]).unwrap();
        std::fs::write(sub.join("b.bin"), vec![2u8; 850]).unwrap();
        std::fs::write(outside.join("big.bin"), vec![3u8; 50_000]).unwrap();

        let junc = root.join("junc_out");
        let loop_junc = sub.join("junc_loop");
        let _ = std::process::Command::new(crate::sys::system_tool("cmd"))
            .args(["/C", "mklink", "/J", &junc.display().to_string(), &outside.display().to_string()])
            .creation_flags(CREATE_NO_WINDOW_FLAG)
            .output();
        let _ = std::process::Command::new(crate::sys::system_tool("cmd"))
            .args(["/C", "mklink", "/J", &loop_junc.display().to_string(), &root.display().to_string()])
            .creation_flags(CREATE_NO_WINDOW_FLAG)
            .output();

        assert_eq!(folder_size(&root), 1250);

        let _ = std::fs::remove_dir(&junc);
        let _ = std::fs::remove_dir(&loop_junc);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn normal_date_parses_iso_compact_and_month_names() {
        assert_eq!(normal_date("20250419"), "20250419");
        assert_eq!(normal_date("2025-04-19"), "20250419");
        assert_eq!(normal_date("2025/4/9"), "20250409");
        assert_eq!(normal_date("Apr 9 2025"), "20250409");
        assert_eq!(normal_date("Dec 21, 2026"), "20261221");
        assert_eq!(normal_date("invalid"), "");
    }

    #[test]
    fn broken_uninstaller_detection_handles_missing_and_system_tools() {
        assert!(is_uninstaller_missing(
            r#""C:\DefinitelyMissingPrismaApp999\unins000.exe" /SILENT"#
        ));
        assert!(is_uninstaller_missing(
            r#"C:\Program Files\DefinitelyMissingPrismaApp999\uninstall.exe /S"#
        ));
        assert!(!is_uninstaller_missing(
            "msiexec.exe /I{11111111-2222-3333-4444-555555555555}"
        ));
        assert!(!is_uninstaller_missing(
            r#"C:\Windows\System32\rundll32.exe advpack.dll,LaunchINFSectionEx"#
        ));
        assert!(!is_uninstaller_missing("powershell.exe -File remove.ps1"));
        assert!(!is_uninstaller_missing(r#"\\fileserver\share\app\uninst.exe"#));

        let tmp = unique_tmp("exists");
        let exe = tmp.join("uninst.exe");
        std::fs::write(&exe, b"MZ").unwrap();
        let cmd = format!("\"{}\" /S", exe.display());
        assert!(!is_uninstaller_missing(&cmd));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn trust_boundaries_and_safe_size_roots_reject_system_paths() {
        assert!(!is_safe_size_root(r"C:\"));
        assert!(!is_safe_size_root(r"C:\Windows\SysWOW64"));
        assert!(!is_safe_size_root(r"D:\Program Files (x86)"));
        assert!(!is_safe_size_root(r"C:\Users\Jael"));
        assert!(!is_safe_size_root(r"C:\Users\Jael\Desktop"));
        assert!(!is_safe_size_root(r"C:\Users\Jael\AppData\Local\Programs"));
        assert!(!is_safe_size_root(r"\\server\share\App"));
        assert!(is_safe_size_root(r"C:\Program Files\MyUniqueTool"));
        assert!(is_safe_size_root(r"C:/Program Files/MyUniqueTool/"));

        assert!(!is_safe_delete_reg_path(""));
        assert!(!is_safe_delete_reg_path("Software"));
        assert!(!is_safe_delete_reg_path(r"\Software\Foo"));
        assert!(is_safe_delete_reg_path(r"Software\MyUniqueTool"));

        assert!(!is_safe_uninstall_key(""));
        assert!(!is_safe_uninstall_key(UNINSTALL));
        assert!(!is_safe_uninstall_key(r"Software\MyUniqueTool"));
        assert!(is_safe_uninstall_key(&format!("{UNINSTALL}\\MyUniqueTool")));
        assert!(is_safe_uninstall_key(&format!("{UNINSTALL32}\\MyUniqueTool")));
    }

    #[test]
    fn orphan_hunter_protects_system_toolchains_and_installed_programs() {
        for safe in [
            "Microsoft",
            "Cargo",
            "Rustup",
            "Steam",
            "NVIDIA Corporation",
            "Prisma",
            "JetBrains",
            "EpicGamesLauncher",
            "Python312",
            "D3DSCache",
            "Programs",
            "regid.1991-06.com.microsoft",
            "SoftwareDistribution",
            "ToastNotificationManagerCompat",
            ".vscode",
            "{12345678-1234-1234-1234-1234567890AB}",
        ] {
            assert!(is_orphan_protected(safe), "{safe} must be protected");
        }
        assert!(!is_orphan_protected("OldForgottenWidget"));

        let tmp = unique_tmp("orphan");
        let appdata = tmp.join("Local");
        let menu = tmp.join("StartMenu");
        let vendor_menu = menu.join("DeadVendor");
        std::fs::create_dir_all(appdata.join("Microsoft")).unwrap();
        std::fs::create_dir_all(appdata.join("Cargo")).unwrap();
        std::fs::create_dir_all(appdata.join("Prisma")).unwrap();
        std::fs::create_dir_all(appdata.join("ActiveApp")).unwrap();
        std::fs::create_dir_all(appdata.join("OldForgottenWidget")).unwrap();
        std::fs::write(appdata.join("OldForgottenWidget").join("data.bin"), vec![0u8; 512]).unwrap();
        std::fs::create_dir_all(&vendor_menu).unwrap();
        std::fs::write(
            vendor_menu.join("BrokenShortcut.lnk"),
            make_synthetic_lnk(r"C:\Program Files\DeadApp999\dead.exe"),
        )
        .unwrap();

        let installed = vec![Program {
            name: "ActiveApp 2.0".into(),
            location: r"C:\Program Files\ActiveApp".into(),
            ..Default::default()
        }];

        let found = scan_orphans_in(
            &installed,
            &[(appdata.clone(), "AppData\\Local")],
            &[(menu.clone(), "Menu Iniciar", true)],
            &[],
        );

        assert!(found.iter().all(|l| !l.on), "orphan items must default to unchecked");
        assert!(found.iter().any(|l| l.label.ends_with("OldForgottenWidget")));
        assert!(found.iter().any(|l| l.label.ends_with("BrokenShortcut.lnk")));
        assert!(!found.iter().any(|l| l.label.ends_with("Microsoft")));
        assert!(!found.iter().any(|l| l.label.ends_with("Cargo")));
        assert!(!found.iter().any(|l| l.label.ends_with("Prisma")));
        assert!(!found.iter().any(|l| l.label.ends_with("ActiveApp")));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn lnk_target_parses_synthetic_shortcut_and_second_level_menu() {
        let tmp = unique_tmp("lnk");
        let menu = tmp.join("Programs");
        let sub = menu.join("AcmeCorp");
        std::fs::create_dir_all(&sub).unwrap();
        let lnk = sub.join("CustomAlias.lnk");
        std::fs::write(&lnk, make_synthetic_lnk(r"C:\Program Files\ZorblaxTool\zorblax.exe")).unwrap();

        assert_eq!(
            lnk_target(&lnk).as_deref(),
            Some(r"C:\Program Files\ZorblaxTool\zorblax.exe")
        );

        let mut caught = Vec::new();
        let grade = |_: &str| 0u8;
        let mut add = |p: PathBuf, on: bool| caught.push((p, on));
        scan_shortcuts_in(
            &[(menu.clone(), true)],
            Some(r"c:\program files\zorblaxtool"),
            &grade,
            &mut add,
        );
        assert_eq!(caught.len(), 1);
        assert_eq!(caught[0].0, lnk);
        assert!(caught[0].1);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn command_hardens_msi_injection_unquoted_spaces_and_nsis_instdir() {
        let bad_msi = Program {
            uninstall: r"msiexec.exe /x {x /i \\attacker\evil.msi}".into(),
            ..Default::default()
        };
        assert!(msi_guid(&bad_msi.uninstall).is_none());

        let unquoted_nsis = Program {
            uninstall: r"C:\Program Files\My App\uninstall.exe".into(),
            kind: InstallerKind::Nsis,
            ..Default::default()
        };
        assert_eq!(command(&unquoted_nsis, true), r#""C:\Program Files\My App\uninstall.exe" /S"#);

        let nsis_instdir = Program {
            uninstall: r#""C:\Program Files\App\uninst.exe" _?=C:\Program Files\App"#.into(),
            kind: InstallerKind::Nsis,
            ..Default::default()
        };
        assert_eq!(
            command(&nsis_instdir, true),
            r#""C:\Program Files\App\uninst.exe" /S _?=C:\Program Files\App"#
        );

        let inno_log = Program {
            uninstall: r#""C:\App\unins000.exe" /silentlog=out.txt"#.into(),
            kind: InstallerKind::Inno,
            ..Default::default()
        };
        assert!(command(&inno_log, true).contains("/VERYSILENT"));
    }

    #[test]
    fn trust_boundaries_block_top_level_reg_and_parent_dir_traversal() {
        assert!(!is_safe_delete_reg_path("Software\\Microsoft"));
        assert!(!is_safe_delete_reg_path("Software\\WOW6432Node"));
        assert!(is_safe_delete_reg_path("Software\\WOW6432Node\\OldApp"));
        assert!(is_safe_delete_reg_path("Software\\MyVendor"));

        assert!(!is_safe_size_root(r"C:\Foo\Bar\..\..\Users\Jael"));
        assert!(is_safe_size_root(r"C:\Program Files\ZorblaxApp"));
    }

    #[test]
    fn scan_in_normalizes_slashes_for_shared_and_protects_save_install_dir() {
        let tmp = unique_tmp("slash-save");
        let shared_dir = tmp.join("OtherApp");
        let save_dir = tmp.join("Documents").join("ZorblaxSaveApp");
        std::fs::create_dir_all(&shared_dir).unwrap();
        std::fs::create_dir_all(&save_dir).unwrap();

        let other = Program {
            name: "OtherApp".into(),
            location: shared_dir.display().to_string().replace('\\', "/"),
            ..Default::default()
        };
        let p_shared = Program {
            name: "OtherApp".into(),
            location: shared_dir.display().to_string(),
            ..Default::default()
        };
        assert!(scan_in(&p_shared, &[other], &[]).is_empty());

        let p_save = Program {
            name: "ZorblaxSaveApp".into(),
            location: save_dir.display().to_string(),
            ..Default::default()
        };
        let found = scan_in(&p_save, &[], &[]);
        assert_eq!(found.len(), 1);
        assert!(!found[0].on, "save-protected InstallLocation must default to unchecked");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn is_nsis_binary_and_lnk_unicode_and_env_blocks() {
        let tmp = unique_tmp("nsis-lnk");
        let mut pe = vec![0u8; 512];
        pe[0..2].copy_from_slice(b"MZ");
        pe[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        pe[0x80..0x84].copy_from_slice(b"PE\0\0");
        pe[0x86..0x88].copy_from_slice(&1u16.to_le_bytes());
        pe[0x94..0x96].copy_from_slice(&0u16.to_le_bytes());
        pe[0x98..0x9F].copy_from_slice(b".ndata\0");
        let nsis_pe = tmp.join("uninst_nsis.exe");
        std::fs::write(&nsis_pe, &pe).unwrap();
        assert!(is_nsis_binary(&nsis_pe));

        let bad_pe = tmp.join("bad.exe");
        std::fs::write(&bad_pe, b"MZ\x00\x00short").unwrap();
        assert!(!is_nsis_binary(&bad_pe));

        assert!(lnk_target_bytes(&[0u8; 10]).is_none());

        let mut env_lnk = vec![0u8; 76];
        env_lnk[0..4].copy_from_slice(&0x4Cu32.to_le_bytes());
        env_lnk[4..20].copy_from_slice(&[
            0x01, 0x14, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
        ]);
        let mut block = vec![0u8; 0x314];
        block[0..4].copy_from_slice(&0x314u32.to_le_bytes());
        block[4..8].copy_from_slice(&0xA000_0001u32.to_le_bytes());
        let target_u16: Vec<u16> = r"C:\Tools\EnvApp.exe".encode_utf16().chain(Some(0)).collect();
        for (idx, u) in target_u16.iter().enumerate() {
            block[268 + idx * 2..268 + idx * 2 + 2].copy_from_slice(&u.to_le_bytes());
        }
        env_lnk.extend_from_slice(&block);
        assert_eq!(lnk_target_bytes(&env_lnk).as_deref(), Some(r"C:\Tools\EnvApp.exe"));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn to_recycle_batch_strips_verbatim_batches_and_falls_back_on_locked() {
        assert_eq!(normalize_path_for_shell(r"\\?\C:\Pasta\Sub/arq.txt"), r"C:\Pasta\Sub\arq.txt");
        assert_eq!(normalize_path_for_shell(r"\\?\UNC\srv\share\a.txt"), r"\\srv\share\a.txt");
        let long_verbatim = format!(r"\\?\C:\{}\arq.txt", "a".repeat(265));
        assert_eq!(normalize_path_for_shell(&long_verbatim), long_verbatim);
        assert!(to_recycle_batch(&[]).is_empty());

        let tmp = unique_tmp("recycle-batch");
        let a = tmp.join("a.txt");
        let b = tmp.join("b.txt");
        let missing = tmp.join("nao_existe.txt");
        let locked = tmp.join("travado.txt");
        let c = tmp.join("c.txt");
        for p in [&a, &b, &locked, &c] {
            std::fs::write(p, b"x").unwrap();
        }

        // Lote feliz: arquivos existentes + um ausente (o ausente retorna false sem envenenar o lote).
        let r1 = to_recycle_batch(&[a.clone(), missing.clone(), b.clone()]);
        assert_eq!(r1, vec![true, false, true]);
        assert!(!a.exists() && !b.exists());

        // Arquivo travado com share_mode(0) falha rápido na pré-sondagem sem travar IFileOperation,
        // e o irmão destravado no mesmo lote recicla normalmente.
        use std::os::windows::fs::OpenOptionsExt;
        let _guard = std::fs::OpenOptions::new().read(true).write(true).share_mode(0).open(&locked).unwrap();
        assert!(!can_open_for_delete(&locked));
        assert!(!to_recycle_silent(&locked.display().to_string()));
        assert!(!to_recycle_silent(&missing.display().to_string()));
        assert!(!recycle_chunk_ifileop(&[]));
        let r2 = to_recycle_batch(&[locked.clone(), c.clone()]);
        assert_eq!(r2, vec![false, true]);
        assert!(locked.exists() && !c.exists());
        drop(_guard);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn bench_to_recycle_batch_vs_sequential() {
        const COUNT: usize = 512;
        let tmp = unique_tmp("recycle-bench");
        let warm = tmp.join("warm.tmp");
        std::fs::write(&warm, b"w").unwrap();
        assert!(to_recycle_silent(&warm.display().to_string()));

        let seq_dir = tmp.join("seq");
        let batch_dir = tmp.join("batch");
        std::fs::create_dir_all(&seq_dir).unwrap();
        std::fs::create_dir_all(&batch_dir).unwrap();
        let mut seq_files = Vec::with_capacity(COUNT);
        let mut batch_files = Vec::with_capacity(COUNT);
        for i in 0..COUNT {
            let sf = seq_dir.join(format!("s_{i:04}.tmp"));
            let bf = batch_dir.join(format!("b_{i:04}.tmp"));
            std::fs::write(&sf, b"x").unwrap();
            std::fs::write(&bf, b"x").unwrap();
            seq_files.push(sf);
            batch_files.push(bf);
        }

        let t_seq = std::time::Instant::now();
        for p in &seq_files {
            assert!(
                to_recycle_silent(&p.display().to_string()),
                "to_recycle_silent failed for {}",
                p.display()
            );
        }
        let seq_ms = t_seq.elapsed().as_secs_f64() * 1000.0;

        let t_batch = std::time::Instant::now();
        let res = to_recycle_batch(&batch_files);
        let batch_ms = t_batch.elapsed().as_secs_f64() * 1000.0;

        assert_eq!(res.len(), COUNT);
        assert!(res.iter().all(|&ok| ok));
        assert!(seq_files.iter().all(|p| !p.exists()));
        assert!(batch_files.iter().all(|p| !p.exists()));

        let speedup = seq_ms / batch_ms.max(0.001);
        let throughput = (COUNT as f64) / (batch_ms / 1000.0).max(0.0001);
        eprintln!(
            "[BENCH-RECYCLE-BATCH {COUNT}] baseline={seq_ms:.2}ms optimized={batch_ms:.2}ms speedup={speedup:.2}x throughput={throughput:.0} files/s"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }
}

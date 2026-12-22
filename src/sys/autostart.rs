//! Aplicativos de inicialização, tarefas de logon e atraso inteligente.
//! Liga e desliga pelo mesmo registro do Gerenciador de Tarefas, então os dois sempre mostram o mesmo estado.

use std::collections::HashMap;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::EventLog::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime;

const RUN: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN32: &str = "Software\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_ONCE: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\RunOnce";
const APPROVED: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved";
const TASK_CACHE_TREE: &str = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Schedule\\TaskCache\\Tree";
const TASK_CACHE_TASKS: &str = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Schedule\\TaskCache\\Tasks";
const CREATE_NO_WINDOW_FLAG: u32 = 0x0800_0000;
const FILETIME_UNIX_EPOCH_SECS: u64 = 11_644_473_600;

/// CLSID padrão de atalho Shell Link: `00021401-0000-0000-C000-000000000046`.
const LNK_CLSID: [u8; 16] = [
    0x01, 0x14, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00,
    0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
];

#[link(name = "kernel32")]
extern "system" {
    fn ExpandEnvironmentStringsW(src: PCWSTR, dst: PWSTR, size: u32) -> u32;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Source {
    UserRun,
    MachineRun,
    Machine32Run,
    UserRunOnce,
    MachineRunOnce,
    UserFolder,
    CommonFolder,
    LogonTask,
}

impl Source {
    fn approved(self) -> Option<(HKEY, String, REG_SAM_FLAGS)> {
        match self {
            Source::UserRun => Some((HKEY_CURRENT_USER, format!("{APPROVED}\\Run"), REG_SAM_FLAGS(0))),
            Source::MachineRun => Some((HKEY_LOCAL_MACHINE, format!("{APPROVED}\\Run"), KEY_WOW64_64KEY)),
            Source::Machine32Run => Some((HKEY_LOCAL_MACHINE, format!("{APPROVED}\\Run32"), KEY_WOW64_64KEY)),
            Source::UserFolder => Some((HKEY_CURRENT_USER, format!("{APPROVED}\\StartupFolder"), REG_SAM_FLAGS(0))),
            Source::CommonFolder => Some((HKEY_LOCAL_MACHINE, format!("{APPROVED}\\StartupFolder"), KEY_WOW64_64KEY)),
            Source::UserRunOnce | Source::MachineRunOnce | Source::LogonTask => None,
        }
    }

    fn tag(self) -> &'static str {
        match self {
            Source::UserRun => "UserRun",
            Source::MachineRun => "MachineRun",
            Source::Machine32Run => "Machine32Run",
            Source::UserRunOnce => "UserRunOnce",
            Source::MachineRunOnce => "MachineRunOnce",
            Source::UserFolder => "UserFolder",
            Source::CommonFolder => "CommonFolder",
            Source::LogonTask => "LogonTask",
        }
    }

    fn run_reg(self) -> Option<(HKEY, &'static str, REG_SAM_FLAGS)> {
        match self {
            Source::UserRun => Some((HKEY_CURRENT_USER, RUN, REG_SAM_FLAGS(0))),
            Source::MachineRun => Some((HKEY_LOCAL_MACHINE, RUN, KEY_WOW64_64KEY)),
            Source::Machine32Run => Some((HKEY_LOCAL_MACHINE, RUN32, KEY_WOW64_64KEY)),
            Source::UserRunOnce => Some((HKEY_CURRENT_USER, RUN_ONCE, REG_SAM_FLAGS(0))),
            Source::MachineRunOnce => Some((HKEY_LOCAL_MACHINE, RUN_ONCE, KEY_WOW64_64KEY)),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Source::UserRun => "Registro, só este usuário",
            Source::MachineRun => "Registro, todos os usuários",
            Source::Machine32Run => "Registro, programas de 32 bits",
            Source::UserRunOnce => "Executar 1x (usuário)",
            Source::MachineRunOnce => "Executar 1x (sistema)",
            Source::UserFolder => "Pasta Inicializar",
            Source::CommonFolder => "Pasta Inicializar, todos os usuários",
            Source::LogonTask => "Tarefa agendada (logon)",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Impact {
    None,
    Low,
    Medium,
    High,
}

impl Impact {
    pub fn label(self) -> &'static str {
        match self {
            Impact::None => "Sem impacto",
            Impact::Low => "Baixo",
            Impact::Medium => "Médio",
            Impact::High => "Alto",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Item {
    pub name: String,
    pub command: String,
    pub path: String,
    pub link_path: String,
    pub task_path: String,
    pub source: Source,
    pub enabled: bool,
    pub disabled_unix_secs: Option<u64>,
    pub orphan: bool,
    pub delay_secs: u16,
    pub boot_ms: u32,
    pub bin_bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ApprovedEntry {
    enabled: bool,
    disabled_unix_secs: Option<u64>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct DelayEntry {
    source: String,
    name: String,
    original: String,
    delay_secs: u16,
}

pub fn supports_toggle(src: Source) -> bool {
    !matches!(src, Source::UserRunOnce | Source::MachineRunOnce)
}

pub fn supports_delay(src: Source) -> bool {
    matches!(src, Source::UserRun | Source::MachineRun | Source::Machine32Run)
}

pub fn impact_of(item: &Item, live_ram: u64, live_cpu: f32) -> Impact {
    if !item.enabled {
        return Impact::None;
    }
    if item.boot_ms >= 1500 || live_ram >= 250 * 1024 * 1024 || live_cpu >= 3.0 {
        Impact::High
    } else if item.boot_ms >= 500
        || live_ram >= 80 * 1024 * 1024
        || live_cpu >= 0.8
        || item.bin_bytes >= 30 * 1024 * 1024
    {
        Impact::Medium
    } else {
        Impact::Low
    }
}

/// Nome do arquivo executável em minúsculas para cruzamento com processos e telemetria.
pub fn exe_file_lower(path: &str) -> String {
    let name = Path::new(path)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    name.to_ascii_lowercase()
}

fn enum_values<F>(root: HKEY, sub: &str, access: REG_SAM_FLAGS, mut on_val: F)
where
    F: FnMut(&[u16], u32, &[u8]),
{
    unsafe {
        let mut key = HKEY::default();
        let s = super::wide(sub);
        if RegOpenKeyExW(root, PCWSTR(s.as_ptr()), None, KEY_READ | access, &mut key).is_err() {
            return;
        }
        let mut i = 0u32;
        // O nome de um valor vai até 16383 letras; o dado cresce quando não cabe.
        let mut name = vec![0u16; 16384];
        let mut data = vec![0u8; 8192];
        loop {
            let mut nlen = name.len() as u32;
            let mut dlen = data.len() as u32;
            let mut ty = 0u32;
            let r = RegEnumValueW(
                key,
                i,
                Some(PWSTR(name.as_mut_ptr())),
                &mut nlen,
                None,
                Some(&mut ty),
                Some(data.as_mut_ptr()),
                Some(&mut dlen),
            );
            if r == ERROR_MORE_DATA && dlen as usize > data.len() {
                data.resize(dlen as usize, 0);
                continue;
            }
            if r == ERROR_MORE_DATA {
                // Não devia acontecer: pula este valor em vez de parar a lista.
                i += 1;
                continue;
            }
            if r.is_err() {
                break;
            }
            on_val(&name[..nlen as usize], ty, &data[..dlen as usize]);
            i += 1;
        }
        let _ = RegCloseKey(key);
    }
}

fn decode_reg_sz(b: &[u8], wbuf: &mut Vec<u16>) -> String {
    wbuf.clear();
    let mut chunks = b.chunks_exact(2);
    let mut hit_nul = false;
    for c in &mut chunks {
        let u = u16::from_le_bytes([c[0], c[1]]);
        if u == 0 {
            hit_nul = true;
            break;
        }
        wbuf.push(u);
    }
    if !hit_nul {
        if let Some(&last) = chunks.remainder().first() {
            if last != 0 {
                wbuf.push(if last < 0x80 { last as u16 } else { 0xFFFD });
            }
        }
    }
    String::from_utf16_lossy(wbuf)
}

/// Lê somente valores `REG_SZ` e `REG_EXPAND_SZ`, reutilizando buffers entre iterações.
fn text_values(root: HKEY, sub: &str, access: REG_SAM_FLAGS) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut wbuf = Vec::with_capacity(256);
    enum_values(root, sub, access, |name_u16, ty, data| {
        if ty == REG_SZ.0 || ty == REG_EXPAND_SZ.0 {
            let name = String::from_utf16_lossy(name_u16);
            let text = decode_reg_sz(data, &mut wbuf);
            out.push((name, text));
        }
    });
    out
}

/// Lê somente valores `REG_BINARY` (usado para `StartupApproved`).
fn binary_values(root: HKEY, sub: &str, access: REG_SAM_FLAGS) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    enum_values(root, sub, access, |name_u16, ty, data| {
        if ty == REG_BINARY.0 {
            out.push((String::from_utf16_lossy(name_u16), data.to_vec()));
        }
    });
    out
}

fn decode_approved(data: &[u8]) -> ApprovedEntry {
    if data.is_empty() {
        return ApprovedEntry { enabled: true, disabled_unix_secs: None };
    }
    let enabled = data[0] & 1 == 0;
    let disabled_unix_secs = if !enabled && data.len() >= 12 {
        let lo = u32::from_le_bytes([data[4], data[5], data[6], data[7]]) as u64;
        let hi = u32::from_le_bytes([data[8], data[9], data[10], data[11]]) as u64;
        let ft = (hi << 32) | lo;
        if ft != 0 {
            (ft / 10_000_000).checked_sub(FILETIME_UNIX_EPOCH_SECS)
        } else {
            None
        }
    } else {
        None
    };
    ApprovedEntry { enabled, disabled_unix_secs }
}

fn approved_map(source: Source) -> HashMap<String, ApprovedEntry> {
    let Some((root, sub, access)) = source.approved() else {
        return HashMap::new();
    };
    let mut map = HashMap::new();
    for (name, data) in binary_values(root, &sub, access) {
        map.insert(name.to_lowercase(), decode_approved(&data));
    }
    map
}

fn expand(s: &str) -> String {
    if !s.contains('%') {
        return s.to_string();
    }
    let src = super::wide(s);
    let mut buf = [0u16; 512];
    let need = unsafe { ExpandEnvironmentStringsW(PCWSTR(src.as_ptr()), PWSTR(buf.as_mut_ptr()), buf.len() as u32) };
    if need == 0 {
        return s.to_string();
    }
    if (need as usize) <= buf.len() {
        let len = (need as usize).saturating_sub(1);
        let end = buf[..len].iter().position(|&c| c == 0).unwrap_or(len);
        return String::from_utf16_lossy(&buf[..end]);
    }
    let mut big = vec![0u16; need as usize];
    let need2 = unsafe { ExpandEnvironmentStringsW(PCWSTR(src.as_ptr()), PWSTR(big.as_mut_ptr()), big.len() as u32) };
    if need2 == 0 || (need2 as usize) > big.len() {
        return s.to_string();
    }
    let len = (need2 as usize).saturating_sub(1);
    let end = big[..len].iter().position(|&c| c == 0).unwrap_or(len);
    String::from_utf16_lossy(&big[..end])
}

/// Tira o executável de uma linha de comando, com ou sem aspas.
pub fn exe_of(cmd: &str) -> String {
    let c = expand(cmd.trim());
    if let Some(rest) = c.strip_prefix('"') {
        return rest.split('"').next().unwrap_or("").trim().to_string();
    }
    if let Some(end) = find_unquoted_exec_end(&c) {
        return c[..end].trim().to_string();
    }
    c.split_whitespace().next().unwrap_or("").to_string()
}

fn find_unquoted_exec_end(s: &str) -> Option<usize> {
    const EXTS: [&str; 6] = [".exe", ".cmd", ".bat", ".vbs", ".msc", ".ps1"];
    let low = s.to_ascii_lowercase();
    let mut best: Option<usize> = None;
    for ext in EXTS {
        let mut pos = 0usize;
        while let Some(rel) = low[pos..].find(ext) {
            let end = pos + rel + ext.len();
            let tail = &s[end..];
            if tail.is_empty() || tail.starts_with(|ch: char| ch.is_whitespace()) {
                best = Some(match best {
                    Some(cur) => cur.min(end),
                    None => end,
                });
                break;
            }
            pos = end;
        }
    }
    best
}

fn resolve_exe_on_disk(path: &str) -> Option<PathBuf> {
    if path.is_empty() {
        return None;
    }
    let p = Path::new(path);
    if path.contains('\\') || path.contains('/') {
        if p.is_file() {
            return Some(p.to_path_buf());
        }
        if p.extension().is_none() {
            let with_exe = PathBuf::from(format!("{path}.exe"));
            if with_exe.is_file() {
                return Some(with_exe);
            }
        }
        return None;
    }
    let candidates = if path.to_ascii_lowercase().ends_with(".exe") {
        vec![path.to_string()]
    } else {
        vec![path.to_string(), format!("{path}.exe")]
    };
    for name in &candidates {
        let sys = super::system_dir().join(name);
        if sys.is_file() {
            return Some(sys);
        }
        let win = super::windows_dir().join(name);
        if win.is_file() {
            return Some(win);
        }
    }
    if let Some(env_path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&env_path) {
            for name in &candidates {
                let full = dir.join(name);
                if full.is_file() {
                    return Some(full);
                }
            }
        }
    }
    None
}

fn probe_binary(path: &str) -> (bool, u64) {
    if path.is_empty() {
        return (false, 0);
    }
    match resolve_exe_on_disk(path) {
        Some(real) => {
            let size = std::fs::metadata(&real).map(|m| m.len()).unwrap_or(0);
            (false, size)
        }
        None => (true, 0),
    }
}

/// Pelo Windows, e não por `%APPDATA%`: remover apaga um arquivo desta pasta.
fn folder(source: Source) -> Option<PathBuf> {
    use windows::Win32::UI::Shell::*;
    let dir = match source {
        Source::UserFolder => super::known_folder(&FOLDERID_Startup),
        Source::CommonFolder => super::known_folder(&FOLDERID_CommonStartup),
        _ => return None,
    };
    (!dir.as_os_str().is_empty()).then_some(dir)
}

fn u16_le(b: &[u8], off: usize) -> Option<u16> {
    let s = b.get(off..off.checked_add(2)?)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

fn u32_le(b: &[u8], off: usize) -> Option<u32> {
    let s = b.get(off..off.checked_add(4)?)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_utf16_nul(b: &[u8]) -> String {
    let mut w = Vec::new();
    for c in b.chunks_exact(2) {
        let u = u16::from_le_bytes([c[0], c[1]]);
        if u == 0 {
            break;
        }
        w.push(u);
    }
    String::from_utf16_lossy(&w)
}

fn read_ansi_nul(b: &[u8]) -> String {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    let slice = &b[..end];
    if slice.is_empty() {
        return String::new();
    }
    if slice.is_ascii() {
        return String::from_utf8_lossy(slice).into_owned();
    }
    unsafe {
        use windows::Win32::Globalization::{MultiByteToWideChar, CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS};
        let need = MultiByteToWideChar(CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), slice, None);
        if need > 0 {
            let mut wide = vec![0u16; need as usize];
            let got = MultiByteToWideChar(CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), slice, Some(&mut wide));
            if got > 0 {
                return String::from_utf16_lossy(&wide[..got as usize]);
            }
        }
    }
    match std::str::from_utf8(slice) {
        Ok(s) => s.to_string(),
        Err(_) => slice.iter().map(|&c| c as char).collect(),
    }
}

fn join_base_suffix(base: String, suffix: String) -> String {
    if base.is_empty() {
        return suffix;
    }
    if suffix.is_empty() {
        return base;
    }
    if base.ends_with('\\') || suffix.starts_with('\\') {
        format!("{base}{suffix}")
    } else {
        format!("{base}\\{suffix}")
    }
}

/// Resolve um atalho MS-SHLLINK (`.lnk`) em Rust puro, retornando `(alvo, argumentos)`.
pub fn resolve_lnk(path: &Path) -> Option<(String, String)> {
    const MAX_LNK_BYTES: u64 = 512 * 1024;
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_LNK_BYTES {
        return None;
    }
    let data = std::fs::read(path).ok()?;
    resolve_lnk_bytes(&data, path.parent())
}

fn resolve_lnk_bytes(data: &[u8], base_dir: Option<&Path>) -> Option<(String, String)> {
    if data.len() < 76 {
        return None;
    }
    if u32_le(data, 0)? != 0x4C || data.get(4..20)? != LNK_CLSID {
        return None;
    }
    let flags = u32_le(data, 20)?;
    let mut pos = 76usize;

    // 1. LinkTargetIDList
    if flags & 0x01 != 0 {
        let id_sz = u16_le(data, pos)? as usize;
        pos = pos.checked_add(2)?.checked_add(id_sz)?;
        if pos > data.len() {
            return None;
        }
    }

    // 2. LinkInfo
    let mut target = String::new();
    if flags & 0x02 != 0 {
        let li_sz = u32_le(data, pos)? as usize;
        if li_sz < 28 {
            return None;
        }
        let li_end = pos.checked_add(li_sz)?;
        let info = data.get(pos..li_end)?;
        let hdr_sz = u32_le(info, 4)? as usize;
        let li_flags = u32_le(info, 8)?;
        if li_flags & 0x01 != 0 {
            if hdr_sz >= 36 && info.len() >= 36 {
                let base_u = u32_le(info, 28)? as usize;
                let sfx_u = u32_le(info, 32)? as usize;
                if base_u >= 28 && base_u < info.len() {
                    let b = read_utf16_nul(&info[base_u..]);
                    let s = if sfx_u >= 28 && sfx_u < info.len() {
                        read_utf16_nul(&info[sfx_u..])
                    } else {
                        String::new()
                    };
                    target = join_base_suffix(b, s);
                }
            }
            if target.is_empty() {
                let base_a = u32_le(info, 16)? as usize;
                let sfx_a = u32_le(info, 24)? as usize;
                if base_a >= 28 && base_a < info.len() {
                    let b = read_ansi_nul(&info[base_a..]);
                    let s = if sfx_a >= 28 && sfx_a < info.len() {
                        read_ansi_nul(&info[sfx_a..])
                    } else {
                        String::new()
                    };
                    target = join_base_suffix(b, s);
                }
            }
        }
        pos = li_end;
    }

    // 3. StringData: NAME_STRING (0x04), RELATIVE_PATH (0x08), WORKING_DIR (0x10), COMMAND_LINE_ARGS (0x20), ICON_LOCATION (0x40)
    let is_unicode = flags & 0x80 != 0;
    let mut rel_path: Option<String> = None;
    let mut args = String::new();
    for bit in [0x04u32, 0x08, 0x10, 0x20, 0x40] {
        if flags & bit == 0 {
            continue;
        }
        let count = match u16_le(data, pos) {
            Some(c) => c as usize,
            None if bit == 0x40 && !target.is_empty() => break,
            None => return None,
        };
        pos = pos.checked_add(2)?;
        let s = if is_unicode {
            let blen = count.checked_mul(2)?;
            let end = match pos.checked_add(blen) {
                Some(e) if e <= data.len() => e,
                _ if bit == 0x40 && !target.is_empty() => break,
                _ => return None,
            };
            let raw = data.get(pos..end)?;
            pos = end;
            let mut w = Vec::with_capacity(count);
            for c in raw.chunks_exact(2) {
                let u = u16::from_le_bytes([c[0], c[1]]);
                if u == 0 {
                    break;
                }
                w.push(u);
            }
            String::from_utf16_lossy(&w)
        } else {
            let end = match pos.checked_add(count) {
                Some(e) if e <= data.len() => e,
                _ if bit == 0x40 && !target.is_empty() => break,
                _ => return None,
            };
            let raw = data.get(pos..end)?;
            pos = end;
            read_ansi_nul(raw)
        };
        if bit == 0x08 && !s.is_empty() {
            rel_path = Some(s);
        } else if bit == 0x20 {
            args = s;
        }
    }

    // 4. ExtraData: EnvironmentVariableDataBlock (0xA0000001) se LinkInfo não trouxe o alvo.
    if target.is_empty() {
        while pos + 4 <= data.len() {
            let Some(bsize) = u32_le(data, pos).map(|v| v as usize) else { break };
            if bsize < 4 {
                break;
            }
            let Some(end) = pos.checked_add(bsize) else { break };
            if end > data.len() {
                break;
            }
            if bsize >= 788 {
                if let Some(0xA000_0001) = u32_le(data, pos + 4) {
                    let env_u = read_utf16_nul(&data[pos + 268..pos + 788]);
                    if !env_u.is_empty() {
                        target = env_u;
                        break;
                    }
                    let env_a = read_ansi_nul(&data[pos + 8..pos + 268]);
                    if !env_a.is_empty() {
                        target = env_a;
                        break;
                    }
                }
            }
            pos = end;
        }
    }

    if target.is_empty() {
        if let Some(rel) = rel_path {
            target = match base_dir {
                Some(dir) => dir.join(&rel).display().to_string(),
                None => rel,
            };
        }
    }

    let target = expand(target.trim());
    if target.is_empty() {
        return None;
    }
    Some((target, args.trim().to_string()))
}

fn format_lnk_command(target: &str, args: &str) -> String {
    let quoted = if target.starts_with('"') {
        target.to_string()
    } else {
        format!("\"{target}\"")
    };
    if args.is_empty() {
        quoted
    } else {
        format!("{quoted} {args}")
    }
}

fn decode_task_xml(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let mut w = Vec::with_capacity((bytes.len() - 2) / 2);
        for c in bytes[2..].chunks_exact(2) {
            w.push(u16::from_le_bytes([c[0], c[1]]));
        }
        String::from_utf16_lossy(&w)
    } else if bytes.starts_with(&[0xFE, 0xFF]) {
        let mut w = Vec::with_capacity((bytes.len() - 2) / 2);
        for c in bytes[2..].chunks_exact(2) {
            w.push(u16::from_be_bytes([c[0], c[1]]));
        }
        String::from_utf16_lossy(&w)
    } else if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        String::from_utf8_lossy(&bytes[3..]).into_owned()
    } else if bytes.len() >= 4 && bytes[1] == 0 && bytes[3] == 0 {
        let mut w = Vec::with_capacity(bytes.len() / 2);
        for c in bytes.chunks_exact(2) {
            w.push(u16::from_le_bytes([c[0], c[1]]));
        }
        String::from_utf16_lossy(&w)
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    }
}

fn unescape_xml(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    s.replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// Busca case-insensitive pelo conteúdo de `<tag ...>...</tag>`.
fn xml_tag_block<'a>(xml_lower: &str, xml_orig: &'a str, tag_lower: &str) -> Option<&'a str> {
    let open_pat = format!("<{tag_lower}");
    let close_pat = format!("</{tag_lower}>");
    let mut from = 0usize;
    while let Some(rel) = xml_lower[from..].find(&open_pat) {
        let start = from + rel;
        let after = start + open_pat.len();
        let next_b = xml_lower.as_bytes().get(after).copied();
        if !matches!(next_b, Some(b'>' | b'/' | b' ' | b'\t' | b'\r' | b'\n')) {
            from = after;
            continue;
        }
        let gt_rel = xml_lower[after..].find('>')?;
        let gt = after + gt_rel;
        if gt > 0 && xml_lower.as_bytes()[gt - 1] == b'/' {
            return Some("");
        }
        let body_start = gt + 1;
        let close_rel = xml_lower[body_start..].find(&close_pat)?;
        return Some(&xml_orig[body_start..body_start + close_rel]);
    }
    None
}

#[derive(Debug, PartialEq, Eq)]
struct ParsedTask {
    command: String,
    path: String,
    enabled: bool,
}

fn parse_task_xml(xml: &str) -> Option<ParsedTask> {
    let low = xml.to_ascii_lowercase();
    let triggers = xml_tag_block(&low, xml, "triggers")?;
    let trig_low = triggers.to_ascii_lowercase();

    let mut has_active_logon = false;
    let mut cur = 0usize;
    while let Some(rel) = trig_low[cur..].find("<logontrigger") {
        let start = cur + rel;
        let after = start + "<logontrigger".len();
        let next_b = trig_low.as_bytes().get(after).copied();
        if !matches!(next_b, Some(b'>' | b'/' | b' ' | b'\t' | b'\r' | b'\n')) {
            cur = after;
            continue;
        }
        let Some(gt_rel) = trig_low[after..].find('>') else { break };
        let gt = after + gt_rel;
        if gt > 0 && trig_low.as_bytes()[gt - 1] == b'/' {
            has_active_logon = true;
            break;
        }
        let body_start = gt + 1;
        let Some(end_rel) = trig_low[body_start..].find("</logontrigger>") else { break };
        let block_orig = &triggers[body_start..body_start + end_rel];
        let block_low = &trig_low[body_start..body_start + end_rel];
        let trig_enabled = xml_tag_block(block_low, block_orig, "enabled")
            .map(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "false" | "0"))
            .unwrap_or(true);
        if trig_enabled {
            has_active_logon = true;
            break;
        }
        cur = body_start + end_rel + "</logontrigger>".len();
    }
    if !has_active_logon {
        return None;
    }

    let exec_block = xml_tag_block(&low, xml, "exec")?;
    let exec_low = exec_block.to_ascii_lowercase();
    let cmd_raw = xml_tag_block(&exec_low, exec_block, "command")?.trim();
    if cmd_raw.is_empty() {
        return None;
    }
    let cmd_unescaped = unescape_xml(cmd_raw);
    let args_unescaped = xml_tag_block(&exec_low, exec_block, "arguments")
        .map(|a| unescape_xml(a.trim()))
        .unwrap_or_default();

    let path = expand(cmd_unescaped.trim().trim_matches('"'));
    let full_cmd = if args_unescaped.is_empty() {
        cmd_unescaped
    } else if cmd_unescaped.starts_with('"') || !cmd_unescaped.contains(' ') {
        format!("{cmd_unescaped} {args_unescaped}")
    } else {
        format!("\"{cmd_unescaped}\" {args_unescaped}")
    };

    let enabled = xml_tag_block(&low, xml, "settings")
        .and_then(|s| xml_tag_block(&s.to_ascii_lowercase(), s, "enabled"))
        .map(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "false" | "0"))
        .unwrap_or(true);

    Some(ParsedTask { command: full_cmd, path, enabled })
}

fn reg_read_sz_64(sub: &str, value: &str) -> Option<String> {
    unsafe {
        let mut key = HKEY::default();
        let sub_w = super::wide(sub);
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, PCWSTR(sub_w.as_ptr()), None, KEY_READ | KEY_WOW64_64KEY, &mut key).is_err() {
            return None;
        }
        let val_w = super::wide(value);
        let mut buf = [0u16; 256];
        let mut bytes = (buf.len() * 2) as u32;
        let ok = RegGetValueW(
            key,
            PCWSTR::null(),
            PCWSTR(val_w.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut _),
            Some(&mut bytes),
        )
        .is_ok();
        let _ = RegCloseKey(key);
        if !ok || bytes < 2 {
            return None;
        }
        let chars = (bytes as usize / 2).min(buf.len());
        let end = buf[..chars].iter().position(|&c| c == 0).unwrap_or(chars);
        Some(String::from_utf16_lossy(&buf[..end]))
    }
}

fn reg_read_bin_64(sub: &str, value: &str) -> Option<Vec<u8>> {
    unsafe {
        let mut key = HKEY::default();
        let sub_w = super::wide(sub);
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, PCWSTR(sub_w.as_ptr()), None, KEY_READ | KEY_WOW64_64KEY, &mut key).is_err() {
            return None;
        }
        let val_w = super::wide(value);
        let mut buf = [0u8; 128];
        let mut bytes = buf.len() as u32;
        let ok = RegGetValueW(
            key,
            PCWSTR::null(),
            PCWSTR(val_w.as_ptr()),
            RRF_RT_REG_BINARY,
            None,
            Some(buf.as_mut_ptr() as *mut _),
            Some(&mut bytes),
        )
        .is_ok();
        let _ = RegCloseKey(key);
        ok.then(|| buf[..(bytes as usize).min(buf.len())].to_vec())
    }
}

/// Sobrepõe o estado ao vivo do `TaskCache` (`TASK_STATE_DISABLED = 1`) quando legível; caso contrário usa o XML.
fn task_live_enabled(rel_task: &str, xml_enabled: bool) -> bool {
    let tree_sub = format!("{TASK_CACHE_TREE}\\{rel_task}");
    let Some(guid) = reg_read_sz_64(&tree_sub, "Id") else {
        return xml_enabled;
    };
    let task_sub = format!("{TASK_CACHE_TASKS}\\{guid}");
    let Some(dyn_info) = reg_read_bin_64(&task_sub, "DynamicInfo") else {
        return xml_enabled;
    };
    if dyn_info.len() >= 24 {
        let state = u32::from_le_bytes([dyn_info[20], dyn_info[21], dyn_info[22], dyn_info[23]]);
        match state {
            1 => return false,
            2..=4 => return true,
            _ => {}
        }
    }
    xml_enabled
}

fn scan_logon_tasks(boot_map: &HashMap<String, u32>, out: &mut Vec<Item>) {
    let root = super::system_dir().join("Tasks");
    if !root.is_dir() {
        return;
    }
    let mut stack: Vec<(PathBuf, usize)> = vec![(root.clone(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for entry in rd.flatten() {
            let p = entry.path();
            if super::is_link(&p) {
                continue;
            }
            let Ok(ft) = entry.file_type() else { continue };
            let fname = entry.file_name().to_string_lossy().into_owned();
            if ft.is_dir() {
                if depth == 0 && fname.eq_ignore_ascii_case("Microsoft") {
                    continue;
                }
                stack.push((p, depth + 1));
                continue;
            }
            if !ft.is_file() {
                continue;
            }
            if entry.metadata().is_ok_and(|m| m.len() > 512 * 1024) {
                continue;
            }
            let Ok(bytes) = std::fs::read(&p) else { continue };
            let xml = decode_task_xml(&bytes);
            let Some(parsed) = parse_task_xml(&xml) else { continue };
            let Ok(rel) = p.strip_prefix(&root) else { continue };
            let rel_str = rel.to_string_lossy().replace('/', "\\");
            let task_path = format!("\\{rel_str}");
            let enabled = task_live_enabled(&rel_str, parsed.enabled);
            let (orphan, bin_bytes) = probe_binary(&parsed.path);
            let boot_ms = boot_map.get(&exe_file_lower(&parsed.path)).copied().unwrap_or(0);
            out.push(Item {
                name: fname,
                command: parsed.command,
                path: parsed.path,
                link_path: String::new(),
                task_path,
                source: Source::LogonTask,
                enabled,
                disabled_unix_secs: None,
                orphan,
                delay_secs: 0,
                boot_ms,
                bin_bytes,
            });
        }
    }
}

fn xml_attr_or_data<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    for quote in ['\'', '"'] {
        let pat = format!("Name={quote}{name}{quote}");
        if let Some(i) = xml.find(&pat) {
            let after = &xml[i + pat.len()..];
            let gt = after.find('>')?;
            if after[..gt].ends_with('/') {
                continue;
            }
            let body = &after[gt + 1..];
            let end = body.find("</Data>")?;
            return Some(body[..end].trim());
        }
    }
    None
}

fn parse_boot_event_xml(xml: &str) -> Option<(String, u32)> {
    let ms: u32 = xml_attr_or_data(xml, "TotalTime")?.parse().ok()?;
    if ms == 0 {
        return None;
    }
    let raw_name = xml_attr_or_data(xml, "FileName")
        .filter(|s| !s.is_empty())
        .or_else(|| xml_attr_or_data(xml, "Name").filter(|s| !s.is_empty()))
        .or_else(|| xml_attr_or_data(xml, "FriendlyName").filter(|s| !s.is_empty()))?;
    let key = exe_file_lower(raw_name);
    let key = if key.is_empty() { raw_name.trim().to_ascii_lowercase() } else { key };
    (!key.is_empty()).then_some((key, ms))
}

/// Consulta `Diagnostics-Performance/Operational` (EventID=101) uma única vez e guarda em cache.
fn boot_impact_map() -> &'static HashMap<String, u32> {
    static BOOT_IMPACT: OnceLock<HashMap<String, u32>> = OnceLock::new();
    BOOT_IMPACT.get_or_init(|| {
        let mut out = HashMap::new();
        unsafe {
            let Ok(q) = EvtQuery(
                None,
                &HSTRING::from("Microsoft-Windows-Diagnostics-Performance/Operational"),
                &HSTRING::from("*[System[(EventID=101)]]"),
                EvtQueryChannelPath.0 | EvtQueryReverseDirection.0,
            ) else {
                return out;
            };
            let mut handles = [0isize; 32];
            let mut got = 0u32;
            if EvtNext(q, &mut handles, 200, 0, &mut got).is_ok() {
                let mut buf = vec![0u16; 2048];
                for h in &handles[..got as usize] {
                    let ev = EVT_HANDLE(*h);
                    let mut used = 0u32;
                    let mut props = 0u32;
                    let _ = EvtRender(None, ev, EvtRenderEventXml.0, 0, None, &mut used, &mut props);
                    if used > 0 {
                        let need = used as usize / 2 + 1;
                        if buf.len() < need {
                            buf.resize(need, 0);
                        }
                        if EvtRender(
                            None,
                            ev,
                            EvtRenderEventXml.0,
                            used,
                            Some(buf.as_mut_ptr() as *mut _),
                            &mut used,
                            &mut props,
                        )
                        .is_ok()
                        {
                            let len = (used as usize / 2).min(buf.len());
                            let end = buf[..len].iter().position(|&c| c == 0).unwrap_or(len);
                            let xml = String::from_utf16_lossy(&buf[..end]);
                            if let Some((exe, ms)) = parse_boot_event_xml(&xml) {
                                out.entry(exe).and_modify(|cur: &mut u32| *cur = (*cur).max(ms)).or_insert(ms);
                            }
                        }
                    }
                    let _ = EvtClose(ev);
                }
            }
            let _ = EvtClose(q);
        }
        out
    })
}

fn delays_file() -> PathBuf {
    crate::config::data_dir().join("startup_delays.json")
}

fn load_delays() -> Vec<DelayEntry> {
    let Ok(text) = std::fs::read_to_string(delays_file()) else {
        return Vec::new();
    };
    serde_json::from_str(&text).unwrap_or_default()
}

fn save_delays(entries: &[DelayEntry]) {
    let path = delays_file();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let Ok(json) = serde_json::to_string_pretty(entries) else {
        return;
    };
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, json).is_ok() {
        if std::fs::rename(&tmp, &path).is_err() {
            let _ = std::fs::copy(&tmp, &path);
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

fn format_for_cmd_start(original: &str) -> String {
    let trimmed = original.trim();
    let quoted = if trimmed.starts_with('"') {
        trimmed.to_string()
    } else {
        match find_unquoted_exec_end(trimmed) {
            Some(end) if trimmed[..end].contains([' ', '%']) => {
                format!("\"{}\"{}", &trimmed[..end], &trimmed[end..])
            }
            _ => trimmed.to_string(),
        }
    };
    let mut out = String::with_capacity(quoted.len());
    let mut in_quotes = false;
    for ch in quoted.chars() {
        if ch == '"' {
            in_quotes = !in_quotes;
            out.push(ch);
        } else if !in_quotes && matches!(ch, '^' | '&' | '|' | '<' | '>') {
            out.push('^');
            out.push(ch);
        } else {
            out.push(ch);
        }
    }
    out
}

fn unescape_cmd_unquoted(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_quotes = false;
    let mut chars = s.chars();
    while let Some(ch) = chars.next() {
        if ch == '"' {
            in_quotes = !in_quotes;
            out.push(ch);
        } else if !in_quotes && ch == '^' {
            if let Some(next) = chars.next() {
                if next == '"' {
                    in_quotes = !in_quotes;
                }
                out.push(next);
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn wrap_delay_command_with(conhost: &str, cmd: &str, original: &str, secs: u16) -> String {
    let q_con = if conhost.contains(' ') && !conhost.starts_with('"') {
        format!("\"{conhost}\"")
    } else {
        conhost.to_string()
    };
    let q_cmd = if cmd.contains(' ') && !cmd.starts_with('"') {
        format!("\"{cmd}\"")
    } else {
        cmd.to_string()
    };
    let safe_orig = format_for_cmd_start(original);
    format!("{q_con} --headless {q_cmd} /d /c \"timeout /t {secs} /nobreak >nul & start \"\" {safe_orig}\"")
}

fn wrap_delay_command(original: &str, secs: u16) -> String {
    let conhost = super::system_tool("conhost").display().to_string();
    let cmd = super::system_tool("cmd").display().to_string();
    wrap_delay_command_with(&conhost, &cmd, original, secs)
}

fn unwrap_delay_command(command: &str) -> Option<(u16, String)> {
    let low = command.to_ascii_lowercase();
    if !low.contains("conhost") || !low.contains("--headless") || !low.contains("/d /c") {
        return None;
    }
    let t_pos = low.find("timeout /t ")?;
    let after_t = command[t_pos + "timeout /t ".len()..].trim_start();
    let digits: String = after_t.chars().take_while(|c| c.is_ascii_digit()).collect();
    let secs: u16 = digits.parse().ok()?;
    if secs == 0 {
        return None;
    }
    let start_pat = "& start \"\" ";
    let rest_after_t = &low[t_pos..];
    let s_rel = rest_after_t.find(start_pat)?;
    let orig_slice = command[t_pos + s_rel + start_pat.len()..].trim();
    let orig = orig_slice.strip_suffix('"').unwrap_or(orig_slice).trim();
    if orig.is_empty() {
        return None;
    }
    Some((secs, unescape_cmd_unquoted(orig)))
}

pub fn list() -> Vec<Item> {
    let mut out = Vec::new();
    let boot_map = boot_impact_map();
    let delays = load_delays();

    for src in [
        Source::UserRun,
        Source::MachineRun,
        Source::Machine32Run,
        Source::UserRunOnce,
        Source::MachineRunOnce,
    ] {
        let Some((root, sub, access)) = src.run_reg() else { continue };
        let approved = approved_map(src);
        for (name, raw_cmd) in text_values(root, sub, access) {
            if raw_cmd.trim().is_empty() {
                continue;
            }
            let manifest_entry = delays
                .iter()
                .find(|d| d.source == src.tag() && d.name.eq_ignore_ascii_case(&name));
            let (command, delay_secs) = match unwrap_delay_command(&raw_cmd) {
                Some((secs, inner)) => {
                    let orig = manifest_entry.map(|d| d.original.clone()).unwrap_or(inner);
                    (orig, secs)
                }
                None => (raw_cmd, 0),
            };
            let path = exe_of(&command);
            let app_entry = approved.get(&name.to_lowercase()).copied().unwrap_or(ApprovedEntry {
                enabled: true,
                disabled_unix_secs: None,
            });
            let (orphan, bin_bytes) = probe_binary(&path);
            let boot_ms = boot_map.get(&exe_file_lower(&path)).copied().unwrap_or(0);
            out.push(Item {
                name,
                command,
                path,
                link_path: String::new(),
                task_path: String::new(),
                source: src,
                enabled: app_entry.enabled,
                disabled_unix_secs: app_entry.disabled_unix_secs,
                orphan,
                delay_secs,
                boot_ms,
                bin_bytes,
            });
        }
    }

    for src in [Source::UserFolder, Source::CommonFolder] {
        let Some(dir) = folder(src) else { continue };
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        let approved = approved_map(src);
        for e in rd.flatten() {
            let file_path = e.path();
            if e.file_type().is_ok_and(|ft| ft.is_dir()) || file_path.is_dir() {
                continue;
            }
            let name = e.file_name().to_string_lossy().to_string();
            if name.eq_ignore_ascii_case("desktop.ini") {
                continue;
            }
            let link_str = file_path.display().to_string();
            let is_lnk = file_path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"));
            let (path, command) = if is_lnk {
                match resolve_lnk(&file_path) {
                    Some((target, args)) => (target.clone(), format_lnk_command(&target, &args)),
                    None => (link_str.clone(), link_str.clone()),
                }
            } else {
                (link_str.clone(), link_str.clone())
            };
            let app_entry = approved.get(&name.to_lowercase()).copied().unwrap_or(ApprovedEntry {
                enabled: true,
                disabled_unix_secs: None,
            });
            let (orphan, bin_bytes) = probe_binary(&path);
            let boot_ms = boot_map.get(&exe_file_lower(&path)).copied().unwrap_or(0);
            out.push(Item {
                name,
                command,
                path,
                link_path: link_str,
                task_path: String::new(),
                source: src,
                enabled: app_entry.enabled,
                disabled_unix_secs: app_entry.disabled_unix_secs,
                orphan,
                delay_secs: 0,
                boot_ms,
                bin_bytes,
            });
        }
    }

    scan_logon_tasks(boot_map, &mut out);
    out.sort_by_key(|i| i.name.to_lowercase());
    out
}

fn set_binary(root: HKEY, sub: &str, access: REG_SAM_FLAGS, name: &str, data: &[u8]) -> bool {
    unsafe {
        let mut key = HKEY::default();
        let s = super::wide(sub);
        let opts = REG_OPTION_NON_VOLATILE;
        if RegCreateKeyExW(root, PCWSTR(s.as_ptr()), None, None, opts, KEY_SET_VALUE | access, None, &mut key, None).is_err() {
            return false;
        }
        let n = super::wide(name);
        let ok = RegSetValueExW(key, PCWSTR(n.as_ptr()), None, REG_BINARY, Some(data)).is_ok();
        let _ = RegCloseKey(key);
        ok
    }
}

fn write_reg_string(root: HKEY, sub: &str, access: REG_SAM_FLAGS, name: &str, value: &str, ty: REG_VALUE_TYPE) -> bool {
    let w = super::wide(value);
    let bytes = unsafe { std::slice::from_raw_parts(w.as_ptr() as *const u8, w.len() * 2) };
    unsafe {
        let mut key = HKEY::default();
        let s = super::wide(sub);
        if RegOpenKeyExW(root, PCWSTR(s.as_ptr()), None, KEY_SET_VALUE | access, &mut key).is_err() {
            return false;
        }
        let n = super::wide(name);
        let ok = RegSetValueExW(key, PCWSTR(n.as_ptr()), None, ty, Some(bytes)).is_ok();
        let _ = RegCloseKey(key);
        ok
    }
}

fn delete_reg_value(root: HKEY, sub: &str, access: REG_SAM_FLAGS, name: &str) -> bool {
    unsafe {
        let mut key = HKEY::default();
        let s = super::wide(sub);
        if RegOpenKeyExW(root, PCWSTR(s.as_ptr()), None, KEY_SET_VALUE | access, &mut key).is_err() {
            return false;
        }
        let n = super::wide(name);
        let ok = RegDeleteValueW(key, PCWSTR(n.as_ptr())) == ERROR_SUCCESS;
        let _ = RegCloseKey(key);
        ok
    }
}

fn run_schtasks(args: &[&str]) -> bool {
    use std::process::Stdio;
    use std::time::{Duration, Instant};
    let Ok(mut child) = Command::new(super::system_tool("schtasks"))
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW_FLAG)
        .spawn()
    else {
        return false;
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match child.try_wait() {
            Ok(Some(st)) => return st.success(),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(25)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

fn is_safe_startup_folder_target(expected_dir: &Path, target_lnk: &str) -> bool {
    if target_lnk.trim().is_empty() {
        return false;
    }
    let lnk_path = Path::new(target_lnk);
    if lnk_path.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return false;
    }
    let norm_dir = |p: &Path| {
        p.to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase()
    };
    let Some(parent) = lnk_path.parent() else {
        return false;
    };
    if norm_dir(parent) != norm_dir(expected_dir) {
        return false;
    }
    std::fs::symlink_metadata(lnk_path).is_ok_and(|m| !m.is_dir())
}

pub fn set_enabled(item: &Item, on: bool) -> bool {
    if item.source == Source::LogonTask {
        if item.task_path.is_empty() {
            return false;
        }
        let flag = if on { "/ENABLE" } else { "/DISABLE" };
        return run_schtasks(&["/Change", "/TN", &item.task_path, flag]);
    }
    let Some((root, sub, access)) = item.source.approved() else {
        return false;
    };
    let mut data = [0u8; 12];
    if on {
        data[0] = 2;
    } else {
        data[0] = 3;
        let ft = unsafe { GetSystemTimeAsFileTime() };
        data[4..8].copy_from_slice(&ft.dwLowDateTime.to_le_bytes());
        data[8..12].copy_from_slice(&ft.dwHighDateTime.to_le_bytes());
    }
    set_binary(root, &sub, access, &item.name, &data)
}

/// Configura atraso inteligente reversível (`0`, `15`, `30` ou `60` s) para entradas `Run`.
pub fn set_delay(item: &mut Item, secs: u16) -> bool {
    if !supports_delay(item.source) {
        return false;
    }
    let Some((root, sub, access)) = item.source.run_reg() else {
        return false;
    };

    let mut delays = load_delays();
    let is_currently_delayed = item.delay_secs > 0 || unwrap_delay_command(&item.command).is_some();
    let existing_orig = if is_currently_delayed {
        delays
            .iter()
            .find(|d| d.source == item.source.tag() && d.name.eq_ignore_ascii_case(&item.name))
            .map(|d| d.original.clone())
    } else {
        None
    };
    let original = existing_orig
        .or_else(|| unwrap_delay_command(&item.command).map(|(_, orig)| orig))
        .unwrap_or_else(|| item.command.clone());
    if original.contains(['\r', '\n']) {
        return false;
    }

    if secs == 0 {
        let ty = if original.contains('%') { REG_EXPAND_SZ } else { REG_SZ };
        if !write_reg_string(root, sub, access, &item.name, &original, ty) {
            return false;
        }
        delays.retain(|d| !(d.source == item.source.tag() && d.name.eq_ignore_ascii_case(&item.name)));
        save_delays(&delays);
        item.delay_secs = 0;
        item.command = original;
        item.path = exe_of(&item.command);
        let (orphan, bin_bytes) = probe_binary(&item.path);
        item.orphan = orphan;
        item.bin_bytes = bin_bytes;
        return true;
    }

    let wrapped = wrap_delay_command(&original, secs);
    if !write_reg_string(root, sub, access, &item.name, &wrapped, REG_SZ) {
        return false;
    }
    if let Some(entry) = delays
        .iter_mut()
        .find(|d| d.source == item.source.tag() && d.name.eq_ignore_ascii_case(&item.name))
    {
        entry.original = original.clone();
        entry.delay_secs = secs;
    } else {
        delays.push(DelayEntry {
            source: item.source.tag().to_string(),
            name: item.name.clone(),
            original: original.clone(),
            delay_secs: secs,
        });
    }
    save_delays(&delays);
    item.delay_secs = secs;
    item.command = original;
    item.path = exe_of(&item.command);
    let (orphan, bin_bytes) = probe_binary(&item.path);
    item.orphan = orphan;
    item.bin_bytes = bin_bytes;
    true
}

/// Adiciona um programa para abrir com este usuário.
pub fn add(path: &str) -> bool {
    let name = Path::new(path).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    if name.is_empty() {
        return false;
    }
    write_reg_string(HKEY_CURRENT_USER, RUN, REG_SAM_FLAGS(0), &name, &format!("\"{path}\""), REG_SZ)
}

/// Tira da inicialização. O programa em si continua instalado.
pub fn remove(item: &Item) -> bool {
    if item.source == Source::LogonTask {
        if item.task_path.is_empty() {
            return false;
        }
        return run_schtasks(&["/Delete", "/TN", &item.task_path, "/F"]);
    }

    if matches!(item.source, Source::UserFolder | Source::CommonFolder) {
        let Some(expected_dir) = folder(item.source) else {
            return false;
        };
        // INVARIANTE DE SEGURANÇA: apaga somente o atalho dentro da pasta Inicializar, nunca o .exe alvo.
        if !is_safe_startup_folder_target(&expected_dir, &item.link_path) {
            return false;
        }
        let ok = super::uninstall::to_recycle(&item.link_path);
        if ok {
            if let Some((root, sub, access)) = item.source.approved() {
                let _ = delete_reg_value(root, &sub, access, &item.name);
            }
        }
        return ok;
    }

    let Some((root, sub, access)) = item.source.run_reg() else {
        return false;
    };
    let ok = delete_reg_value(root, sub, access, &item.name);
    if ok {
        if let Some((aroot, asub, aaccess)) = item.source.approved() {
            let _ = delete_reg_value(aroot, &asub, aaccess, &item.name);
        }
        let mut delays = load_delays();
        let before = delays.len();
        delays.retain(|d| !(d.source == item.source.tag() && d.name.eq_ignore_ascii_case(&item.name)));
        if delays.len() != before {
            save_delays(&delays);
        }
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Um valor maior que o buffer do começo não para a lista, e REG_DWORD é ignorado.
    #[test]
    fn big_value_does_not_stop_the_list() {
        let sub = format!("Software\\PrismaTeste-{}", std::process::id());
        unsafe {
            let mut key = HKEY::default();
            let s = crate::sys::wide(&sub);
            assert!(RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(s.as_ptr()),
                None,
                None,
                REG_OPTION_VOLATILE,
                KEY_WRITE,
                None,
                &mut key,
                None
            )
            .is_ok());
            let big: Vec<u8> = crate::sys::wide(&"x".repeat(20_000)).iter().flat_map(|c| c.to_le_bytes()).collect();
            let small: Vec<u8> = crate::sys::wide("ok").iter().flat_map(|c| c.to_le_bytes()).collect();
            let dword: [u8; 4] = 42u32.to_le_bytes();
            let _ = RegSetValueExW(key, w!("a"), None, REG_SZ, Some(&big));
            let _ = RegSetValueExW(key, w!("num"), None, REG_DWORD, Some(&dword));
            let _ = RegSetValueExW(key, w!("b"), None, REG_EXPAND_SZ, Some(&small));
            let _ = RegCloseKey(key);
            let list = text_values(HKEY_CURRENT_USER, &sub, REG_SAM_FLAGS(0));
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(s.as_ptr()));
            assert_eq!(list.len(), 2);
            assert!(list.iter().any(|(n, v)| n == "a" && v.len() == 20_000));
            assert!(list.iter().any(|(n, v)| n == "b" && v == "ok"));
            assert!(!list.iter().any(|(n, _)| n == "num"));
        }
    }

    #[test]
    fn odd_byte_reg_sz_preserves_trailing_ascii() {
        let mut wbuf = Vec::new();
        assert_eq!(decode_reg_sz(&[b'o', 0, b'k'], &mut wbuf), "ok");
        assert_eq!(decode_reg_sz(&[b'a', 0, 0, 0, b'z'], &mut wbuf), "a");
    }

    #[test]
    fn decodes_startup_approved_filetime() {
        // 2023-11-14T22:13:20Z -> Unix 1_700_000_000 -> FILETIME (1_700_000_000 + 11_644_473_600) * 10_000_000
        let ft: u64 = (1_700_000_000 + FILETIME_UNIX_EPOCH_SECS) * 10_000_000;
        let mut off = [0u8; 12];
        off[0] = 3;
        off[4..8].copy_from_slice(&(ft as u32).to_le_bytes());
        off[8..12].copy_from_slice(&((ft >> 32) as u32).to_le_bytes());
        assert_eq!(decode_approved(&off), ApprovedEntry { enabled: false, disabled_unix_secs: Some(1_700_000_000) });

        let mut on = [0u8; 12];
        on[0] = 2;
        on[4..12].copy_from_slice(&off[4..12]);
        assert_eq!(decode_approved(&on), ApprovedEntry { enabled: true, disabled_unix_secs: None });
    }

    #[test]
    fn expand_handles_multiple_vars() {
        std::env::set_var("PRISMA_EXP_TEST", "Alpha");
        assert_eq!(expand("plain.exe"), "plain.exe");
        assert_eq!(expand("%PRISMA_EXP_TEST%\\bin\\%PRISMA_EXP_TEST%.exe"), "Alpha\\bin\\Alpha.exe");
    }

    #[test]
    fn resolve_lnk_parses_synthetic_shllink_and_rejects_malformed() {
        let mut buf = vec![0u8; 76];
        buf[0..4].copy_from_slice(&0x4Cu32.to_le_bytes());
        buf[4..20].copy_from_slice(&LNK_CLSID);
        // HasLinkTargetIDList (0x01) | HasLinkInfo (0x02) | HasArguments (0x20) | IsUnicode (0x80)
        let flags: u32 = 0x01 | 0x02 | 0x20 | 0x80;
        buf[20..24].copy_from_slice(&flags.to_le_bytes());

        // LinkTargetIDList: size 4 + 4 dummy bytes
        buf.extend_from_slice(&4u16.to_le_bytes());
        buf.extend_from_slice(&[0x12, 0x34, 0x00, 0x00]);

        // LinkInfo with LocalBasePath ANSI
        let target_ansi = b"C:\\Program Files\\Prisma\\prisma.exe\0";
        let mut li = vec![0u8; 28 + target_ansi.len() + 1];
        let li_sz = li.len() as u32;
        li[0..4].copy_from_slice(&li_sz.to_le_bytes());
        li[4..8].copy_from_slice(&28u32.to_le_bytes()); // LinkInfoHeaderSize
        li[8..12].copy_from_slice(&1u32.to_le_bytes()); // VolumeIDAndLocalBasePath
        li[16..20].copy_from_slice(&28u32.to_le_bytes()); // LocalBasePathOffset
        li[24..28].copy_from_slice(&((28 + target_ansi.len()) as u32).to_le_bytes()); // CommonPathSuffixOffset -> ""
        li[28..28 + target_ansi.len()].copy_from_slice(target_ansi);
        buf.extend_from_slice(&li);

        // StringData: COMMAND_LINE_ARGS in UTF-16LE
        let args_u16: Vec<u16> = "--minimized --tray".encode_utf16().collect();
        buf.extend_from_slice(&(args_u16.len() as u16).to_le_bytes());
        for u in args_u16 {
            buf.extend_from_slice(&u.to_le_bytes());
        }

        let resolved = resolve_lnk_bytes(&buf, None).unwrap();
        assert_eq!(resolved.0, "C:\\Program Files\\Prisma\\prisma.exe");
        assert_eq!(resolved.1, "--minimized --tray");

        // Truncated/malformed buffers must never panic
        for cut in [0, 10, 76, 80, buf.len() - 3] {
            let _ = resolve_lnk_bytes(&buf[..cut.min(buf.len())], None);
        }
        assert!(resolve_lnk_bytes(&[0u8; 76], None).is_none());
    }

    #[test]
    fn task_xml_extracts_logon_trigger_and_skips_disabled_or_other() {
        let utf8_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<Task>
  <Triggers>
    <LogonTrigger><Enabled>false</Enabled></LogonTrigger>
    <LogonTrigger><UserId>PC\User</UserId></LogonTrigger>
  </Triggers>
  <Settings><Enabled>true</Enabled></Settings>
  <Actions><Exec><Command>C:\Tools\My App.exe</Command><Arguments>--bg &amp; --quiet</Arguments></Exec></Actions>
</Task>"#;
        let p = parse_task_xml(utf8_xml).unwrap();
        assert_eq!(p.path, "C:\\Tools\\My App.exe");
        assert_eq!(p.command, "\"C:\\Tools\\My App.exe\" --bg & --quiet");
        assert!(p.enabled);

        // UTF-16LE BOM with disabled task and omitted <Enabled> inside <LogonTrigger/>
        let xml_disabled = "<Task><Triggers><LogonTrigger/></Triggers><Settings><Enabled>false</Enabled></Settings><Actions><Exec><Command>\"C:\\Windows\\notepad.exe\"</Command></Exec></Actions></Task>";
        let mut raw = vec![0xFFu8, 0xFE];
        for u in xml_disabled.encode_utf16() {
            raw.extend_from_slice(&u.to_le_bytes());
        }
        let dec = decode_task_xml(&raw);
        let p2 = parse_task_xml(&dec).unwrap();
        assert_eq!(p2.path, "C:\\Windows\\notepad.exe");
        assert!(!p2.enabled);

        // Only BootTrigger or disabled LogonTrigger -> None
        let boot_only = "<Task><Triggers><BootTrigger/><LogonTrigger><Enabled>false</Enabled></LogonTrigger></Triggers><Actions><Exec><Command>a.exe</Command></Exec></Actions></Task>";
        assert!(parse_task_xml(boot_only).is_none());

        // Non-.exe script path with spaces in <Command> must not be truncated
        let vbs_task = "<Task><Triggers><LogonTrigger/></Triggers><Actions><Exec><Command>C:\\Program Files\\My App\\run.vbs</Command><Arguments>//B</Arguments></Exec></Actions></Task>";
        let pv = parse_task_xml(vbs_task).unwrap();
        assert_eq!(pv.path, "C:\\Program Files\\My App\\run.vbs");
    }

    #[test]
    fn delay_command_wrap_unwrap_roundtrip() {
        for orig in [
            "\"C:\\Program Files\\Discord\\Update.exe\" --processStart Discord.exe",
            "\"C:\\Program Files\\App\\app.exe\"",
            "C:\\Tools\\simple.exe /tray",
            "C:\\Tools\\app.exe --a=1&calc",
        ] {
            let wrapped = wrap_delay_command_with("C:\\Windows\\System32\\conhost.exe", "C:\\Windows\\System32\\cmd.exe", orig, 30);
            let (secs, restored) = unwrap_delay_command(&wrapped).unwrap();
            assert_eq!(secs, 30);
            assert_eq!(restored, orig);
            assert_eq!(exe_of(&restored), exe_of(orig));
        }

        let unquoted_spaces = "C:\\Program Files\\My App\\app.exe -bg";
        let wrapped_sp = wrap_delay_command_with("C:\\Windows\\System32\\conhost.exe", "C:\\Windows\\System32\\cmd.exe", unquoted_spaces, 15);
        assert!(wrapped_sp.contains("start \"\" \"C:\\Program Files\\My App\\app.exe\" -bg"));
        let (secs, restored) = unwrap_delay_command(&wrapped_sp).unwrap();
        assert_eq!(secs, 15);
        assert_eq!(exe_of(&restored), "C:\\Program Files\\My App\\app.exe");

        let inj = wrap_delay_command_with("conhost.exe", "cmd.exe", "C:\\Tools\\app.exe --x=1&calc", 15);
        assert!(inj.contains("1^&calc"));

        // M1: unquoted %ENV% path & script with spaces + args must be quoted
        let env_cmd = "%ProgramFiles%\\MyApp\\app.exe --tray";
        let env_wrapped = wrap_delay_command_with("conhost.exe", "cmd.exe", env_cmd, 15);
        assert!(env_wrapped.contains("start \"\" \"%ProgramFiles%\\MyApp\\app.exe\" --tray"));

        let vbs_cmd = "C:\\Program Files\\My App\\run.vbs //B";
        let vbs_wrapped = wrap_delay_command_with("conhost.exe", "cmd.exe", vbs_cmd, 30);
        assert!(vbs_wrapped.contains("start \"\" \"C:\\Program Files\\My App\\run.vbs\" //B"));
    }

    #[test]
    fn exe_of_handles_unquoted_scripts_with_spaces() {
        assert_eq!(exe_of("C:\\Program Files\\My App\\run.vbs //B"), "C:\\Program Files\\My App\\run.vbs");
        assert_eq!(exe_of("C:\\My Tools\\start.bat /min"), "C:\\My Tools\\start.bat");
        assert_eq!(exe_of("C:\\My Tools\\helper.ps1 -NoProfile"), "C:\\My Tools\\helper.ps1");
    }

    #[test]
    fn startup_folder_remove_safety_rejects_outside_and_traversal() {
        let tmp = std::env::temp_dir().join(format!("prisma-boot-rm-{}", std::process::id()));
        let other = tmp.join("other");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&other).unwrap();
        let good = tmp.join("MyApp.lnk");
        let bad_outside = other.join("Victim.exe");
        std::fs::write(&good, b"lnk").unwrap();
        std::fs::write(&bad_outside, b"exe").unwrap();

        assert!(is_safe_startup_folder_target(&tmp, &good.display().to_string()));
        assert!(!is_safe_startup_folder_target(&tmp, ""));
        assert!(!is_safe_startup_folder_target(&tmp, &bad_outside.display().to_string()));
        assert!(!is_safe_startup_folder_target(&tmp, &other.display().to_string()));
        let traversal = format!("{}\\..\\other\\Victim.exe", tmp.display());
        assert!(!is_safe_startup_folder_target(&tmp, &traversal));

        let _ = std::fs::remove_dir_all(&tmp);
    }
}

//! Jogos instalados nas principais lojas (Steam, Epic, GOG, Ubisoft, EA e Xbox/Game Pass).
//! Os atalhos do menu Iniciar costumam abrir o lançador (`steam://rungameid/…`), então lemos os
//! manifestos locais diretamente (somente leitura) com cache TTL de 30 s.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::catalog::Entry;
use super::reg::{self, Hive};

const CACHE_TTL: Duration = Duration::from_secs(30);
static CACHE: Mutex<Option<(Instant, Vec<(Entry, &'static str)>)>> = Mutex::new(None);

/// Partes de nome que nunca são o jogo.
pub(crate) const NOT_GAME: [&str; 27] = [
    "crash", "report", "redist", "vcredist", "dxsetup", "setup", "unins", "install", "helper", "easyanticheat", "eac_", "battleye", "beservice", "be_service", "prereq", "dotnet", "directx", "cefprocess", "webhelper", "update", "patcher", "python", "7z", "notification", "editor", "packager", "toolkit",
];

/// Pastas que não têm o jogo.
pub(crate) const SKIP_DIRS: [&str; 10] = ["_commonredist", "redist", "redistributables", "directx", "vcredist", "easyanticheat", "battleye", "__installer", "support", "engine"];

/// Limpa o cache TTL das lojas para forçar nova varredura na próxima chamada.
pub fn invalidate_cache() {
    *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Todos os jogos descobertos nas 6 lojas (Steam, Epic, GOG, Ubisoft, EA, Xbox) com o rótulo da loja.
/// Resultado mantido em cache por 30 s para evitar varreduras repetidas entre abas.
pub fn games_with_store() -> Vec<(Entry, &'static str)> {
    {
        let g = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, list)) = g.as_ref() {
            if at.elapsed() < CACHE_TTL {
                return list.clone();
            }
        }
    }
    let mut raw: Vec<(Entry, &'static str)> = Vec::new();
    raw.extend(steam(&|_| true).into_iter().map(|e| (e, "Steam")));
    raw.extend(epic().into_iter().map(|e| (e, "Epic")));
    raw.extend(gog().into_iter().map(|e| (e, "GOG")));
    raw.extend(ubisoft().into_iter().map(|e| (e, "Ubisoft")));
    raw.extend(ea().into_iter().map(|e| (e, "EA")));
    raw.extend(xbox().into_iter().map(|e| (e, "Xbox")));
    let deduped = dedup_store_entries(raw);
    *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), deduped.clone()));
    deduped
}

pub fn games() -> Vec<Entry> {
    games_with_store().into_iter().map(|(e, _)| e).collect()
}

fn norm_exe_key(path: &str) -> String {
    path.trim().replace('/', "\\").to_lowercase()
}

/// Deduplica entradas de todas as lojas pelo caminho normalizado em minúsculas do `.exe` (primeira loja vence).
fn dedup_store_entries(entries: Vec<(Entry, &'static str)>) -> Vec<(Entry, &'static str)> {
    let mut seen: HashSet<String> = HashSet::with_capacity(entries.len());
    let mut out = Vec::with_capacity(entries.len());
    for (mut e, store) in entries {
        e.path = e.path.replace('/', "\\");
        let key = norm_exe_key(&e.path);
        if key.is_empty() || !seen.insert(key) {
            continue;
        }
        out.push((e, store));
    }
    out
}

/// Texto entre aspas do formato da Valve, com as barras desfeitas.
fn vdf_strings(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '"' {
            continue;
        }
        let mut s = String::new();
        while let Some(c) = chars.next() {
            match c {
                '\\' => {
                    if let Some(n) = chars.next() {
                        s.push(n);
                    }
                }
                '"' => break,
                c => s.push(c),
            }
        }
        out.push(s);
    }
    out
}

/// O valor depois da chave (as chaves e valores vêm em pares de texto).
fn vdf_value(strings: &[String], key: &str) -> Option<String> {
    strings.windows(2).find(|w| w[0].eq_ignore_ascii_case(key)).map(|w| w[1].clone())
}

/// O número do jogo na Steam, para um executável dentro de `steamapps\common\<pasta>`.
pub fn steam_app_id(exe: &Path) -> Option<String> {
    let common = exe.ancestors().find(|a| a.file_name().is_some_and(|n| n.eq_ignore_ascii_case("common")))?;
    let dir = exe.strip_prefix(common).ok()?.components().next()?.as_os_str().to_string_lossy().to_string();
    for e in std::fs::read_dir(common.parent()?).ok()?.flatten() {
        let name = e.file_name().to_string_lossy().to_lowercase();
        if !(name.starts_with("appmanifest_") && name.ends_with(".acf")) {
            continue;
        }
        let Ok(t) = std::fs::read_to_string(e.path()) else { continue };
        let s = vdf_strings(&t);
        if vdf_value(&s, "installdir").is_some_and(|d| d.eq_ignore_ascii_case(&dir)) {
            return vdf_value(&s, "appid");
        }
    }
    None
}

fn steam_root() -> Option<PathBuf> {
    let p = super::reg::text(super::reg::Hive::User, "Software\\Valve\\Steam", "SteamPath")?;
    let p = PathBuf::from(p.replace('/', "\\"));
    p.is_dir().then_some(p)
}

/// Todas as pastas raiz de bibliotecas da Steam encontradas via registro + `libraryfolders.vdf`.
pub fn steam_libraries() -> Vec<PathBuf> {
    let Some(root) = steam_root() else { return Vec::new() };
    let mut libs = vec![root.clone()];
    if let Ok(t) = std::fs::read_to_string(root.join("steamapps").join("libraryfolders.vdf")) {
        let s = vdf_strings(&t);
        for w in s.windows(2) {
            if w[0].eq_ignore_ascii_case("path") {
                let p = PathBuf::from(&w[1]);
                if !libs.iter().any(|l| same_dir(l, &p)) {
                    libs.push(p);
                }
            }
        }
    }
    libs
}

fn steam(keep: &dyn Fn(&Path) -> bool) -> Vec<Entry> {
    let libs = steam_libraries();
    if libs.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for lib in libs.into_iter().filter(|l| keep(l)) {
        let apps = lib.join("steamapps");
        let Ok(rd) = std::fs::read_dir(&apps) else { continue };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_lowercase();
            if !(name.starts_with("appmanifest_") && name.ends_with(".acf")) {
                continue;
            }
            let Ok(t) = std::fs::read_to_string(e.path()) else { continue };
            let s = vdf_strings(&t);
            let (Some(title), Some(dir)) = (vdf_value(&s, "name"), vdf_value(&s, "installdir")) else { continue };
            if tool(&title) {
                continue;
            }
            let Some(folder) = safe_join_rel(&apps.join("common"), &dir) else { continue };
            if let Some(exe) = main_exe(&folder, &dir) {
                out.push(Entry { name: title, path: exe.display().to_string() });
            }
        }
    }
    out
}

pub(crate) fn same_dir(a: &Path, b: &Path) -> bool {
    let n = |p: &Path| p.display().to_string().replace('/', "\\").trim_end_matches('\\').to_lowercase();
    n(a) == n(b)
}

/// Itens da Steam que não são jogos.
fn tool(title: &str) -> bool {
    let t = title.to_lowercase();
    t.contains("redistributable") || t.starts_with("proton") || t.starts_with("steam linux runtime") || t == "steamvr" || t.contains("steamworks") || t.contains("dedicated server") || t.ends_with(" sdk")
}

/// O executável principal de um jogo da Steam: o maior que sobra, até três pastas abaixo.
fn main_exe(folder: &Path, installdir: &str) -> Option<PathBuf> {
    let mut found: Vec<(PathBuf, u64, usize)> = Vec::new();
    let mut seen = 0usize;
    walk(folder, 0, &mut found, &mut seen);
    let key: String = installdir.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect();
    found
        .into_iter()
        .max_by_key(|(p, size, depth)| {
            let stem: String = p.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default().chars().filter(|c| c.is_alphanumeric()).collect();
            // O nome parecido com a pasta do jogo vale mais que o tamanho.
            let named = !key.is_empty() && (stem.starts_with(&key) || key.starts_with(&stem) && stem.len() >= 4);
            (named, *size / (1 << 20), std::cmp::Reverse(*depth))
        })
        .map(|(p, ..)| p)
}

pub(crate) fn walk(dir: &Path, depth: usize, found: &mut Vec<(PathBuf, u64, usize)>, seen: &mut usize) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        // Uma pasta enorme não trava a lista.
        *seen += 1;
        if *seen > 3000 {
            return;
        }
        let Ok(ft) = e.file_type() else { continue };
        let name = e.file_name().to_string_lossy().to_lowercase();
        if ft.is_dir() {
            if depth < 3 && !SKIP_DIRS.contains(&name.as_str()) {
                walk(&e.path(), depth + 1, found, seen);
            }
        } else if ft.is_file() && name.ends_with(".exe") && !NOT_GAME.iter().any(|n| name.contains(n)) {
            let size = e.metadata().map(|m| m.len()).unwrap_or(0);
            found.push((e.path(), size, depth));
        }
    }
}

/// Um campo de texto de um JSON simples, sem montar o JSON inteiro.
fn json_text(text: &str, key: &str) -> Option<String> {
    let at = text.find(&format!("\"{key}\""))? + key.len() + 2;
    let rest = text[at..].trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?;
    let mut s = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next()? {
                'n' => s.push('\n'),
                't' => s.push('\t'),
                'u' => {
                    let hex: String = chars.by_ref().take(4).collect();
                    s.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
                }
                c => s.push(c),
            },
            '"' => return Some(s),
            c => s.push(c),
        }
    }
    None
}

fn epic() -> Vec<Entry> {
    let dir = crate::sys::known_folder(&windows::Win32::UI::Shell::FOLDERID_ProgramData).join("Epic").join("EpicGamesLauncher").join("Data").join("Manifests");
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out = Vec::new();
    for e in rd.flatten() {
        if !e.file_name().to_string_lossy().to_lowercase().ends_with(".item") {
            continue;
        }
        let Ok(t) = std::fs::read_to_string(e.path()) else { continue };
        let (Some(name), Some(folder), Some(exe)) = (json_text(&t, "DisplayName"), json_text(&t, "InstallLocation"), json_text(&t, "LaunchExecutable")) else { continue };
        if exe.is_empty() {
            continue;
        }
        let path = PathBuf::from(folder.replace('/', "\\")).join(exe.replace('/', "\\"));
        if path.is_file() {
            out.push(Entry { name, path: path.display().to_string() });
        }
    }
    out
}

const MAX_MANIFEST_BYTES: u64 = 4 * 1024 * 1024;
const MAX_GAMING_ROOT_BYTES: u64 = 4096;

/// Junta `rel` a `base` rejeitando `..`, raiz ou prefixo de drive (`C:\...`) para impedir path traversal de manifestos.
fn safe_join_rel(base: &Path, rel: &str) -> Option<PathBuf> {
    use std::path::Component;
    let norm = rel.trim().replace('/', "\\");
    let mut out = base.to_path_buf();
    let mut any = false;
    for c in Path::new(&norm).components() {
        match c {
            Component::Normal(part) => {
                out.push(part);
                any = true;
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    any.then_some(out)
}

/// Lê arquivo de texto UTF-8 ou UTF-16LE/BE (comum em manifestos XML da EA e Xbox), com limite de tamanho e sem symlinks.
fn read_text_utf8_or_utf16(path: &Path) -> Option<String> {
    if crate::sys::is_link(path) {
        return None;
    }
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_MANIFEST_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        let u16s: Vec<u16> = bytes[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        return Some(String::from_utf16_lossy(&u16s));
    }
    if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
        let u16s: Vec<u16> = bytes[2..].chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        return Some(String::from_utf16_lossy(&u16s));
    }
    if bytes.len() >= 4 && bytes[0] == b'<' && bytes[1] == 0 && bytes[3] == 0 {
        let u16s: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        return Some(String::from_utf16_lossy(&u16s));
    }
    let slice = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
    Some(String::from_utf8_lossy(slice).into_owned())
}

fn xml_unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        if let Some(semi) = after.find(';') {
            let ent = &after[..semi];
            let rep = match ent {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ if ent.starts_with("#x") || ent.starts_with("#X") => u32::from_str_radix(&ent[2..], 16).ok().and_then(char::from_u32),
                _ if ent.starts_with('#') => ent[1..].parse::<u32>().ok().and_then(char::from_u32),
                _ => None,
            };
            if let Some(ch) = rep {
                out.push(ch);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

/// Extrai o valor de um atributo XML (`Name="..."` ou `Name='...'`, case-insensitive no nome do atributo).
fn xml_attr(tag: &str, attr: &str) -> Option<String> {
    let low = tag.to_ascii_lowercase();
    let needle = attr.to_ascii_lowercase();
    let mut pos = 0usize;
    while let Some(rel) = low[pos..].find(&needle) {
        let idx = pos + rel;
        let prev_ok = idx == 0 || matches!(tag.as_bytes()[idx - 1], b' ' | b'\t' | b'\r' | b'\n' | b'<');
        let after_idx = idx + needle.len();
        pos = after_idx;
        if !prev_ok {
            continue;
        }
        let rest = tag[after_idx..].trim_start();
        let Some(after_eq) = rest.strip_prefix('=') else { continue };
        let after_eq = after_eq.trim_start();
        let quote = after_eq.as_bytes().first().copied()?;
        if quote != b'"' && quote != b'\'' {
            continue;
        }
        let body = &after_eq[1..];
        let end = body.find(quote as char)?;
        return Some(xml_unescape(&body[..end]));
    }
    None
}

// ---------- GOG Galaxy ----------

fn gog_entry_from(name: Option<&str>, exe: Option<&str>, path: Option<&str>) -> Option<Entry> {
    let title = name?.trim();
    if title.is_empty() || tool(title) {
        return None;
    }
    let dir = path.map(|p| PathBuf::from(p.trim().replace('/', "\\")));
    if let Some(raw_exe) = exe.map(str::trim).filter(|s| !s.is_empty()) {
        let cleaned = raw_exe.replace('/', "\\");
        let cand = PathBuf::from(&cleaned);
        let full = if cand.is_absolute() {
            cand
        } else if let Some(d) = &dir {
            d.join(&cleaned)
        } else {
            cand
        };
        if full.is_file() && full.extension().is_some_and(|x| x.eq_ignore_ascii_case("exe")) {
            return Some(Entry { name: title.to_string(), path: full.display().to_string() });
        }
    }
    let folder = dir.filter(|d| d.is_dir())?;
    let exe = main_exe(&folder, title)?;
    Some(Entry { name: title.to_string(), path: exe.display().to_string() })
}

fn gog() -> Vec<Entry> {
    let mut out = Vec::new();
    for root in ["SOFTWARE\\WOW6432Node\\GOG.com\\Games", "SOFTWARE\\GOG.com\\Games"] {
        for sub in reg::subkeys(Hive::Machine, root) {
            let key = format!("{root}\\{sub}");
            let name = reg::text(Hive::Machine, &key, "gameName").or_else(|| reg::text(Hive::Machine, &key, "GAMENAME"));
            let exe = reg::text(Hive::Machine, &key, "exe")
                .or_else(|| reg::text(Hive::Machine, &key, "EXE"))
                .map(|s| s.trim().trim_matches('"').to_string());
            let path = reg::text(Hive::Machine, &key, "path")
                .or_else(|| reg::text(Hive::Machine, &key, "PATH"))
                .map(|s| s.trim().trim_matches('"').to_string());
            if let Some(e) = gog_entry_from(name.as_deref(), exe.as_deref(), path.as_deref()) {
                out.push(e);
            }
        }
    }
    out
}

// ---------- Ubisoft Connect ----------

fn ubisoft_entry_from(install_dir: &Path, display_name: Option<&str>) -> Option<Entry> {
    if !install_dir.is_dir() {
        return None;
    }
    let folder_name = install_dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let title = display_name.map(str::trim).filter(|s| !s.is_empty()).unwrap_or(folder_name.as_str());
    if title.is_empty() || tool(title) {
        return None;
    }
    let hint = if folder_name.is_empty() { title } else { folder_name.as_str() };
    let exe = main_exe(install_dir, hint)?;
    Some(Entry { name: title.to_string(), path: exe.display().to_string() })
}

fn ubisoft_uninstall_titles() -> HashMap<String, String> {
    let mut titles = HashMap::new();
    for root in [
        "SOFTWARE\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
        "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
    ] {
        for sub in reg::subkeys(Hive::Machine, root) {
            let low = sub.to_ascii_lowercase();
            let Some(id) = low.strip_prefix("uplay install ") else { continue };
            let key = format!("{root}\\{sub}");
            if let Some(name) = reg::text(Hive::Machine, &key, "DisplayName").map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
                titles.insert(id.trim().to_string(), name);
            }
        }
    }
    titles
}

fn ubisoft() -> Vec<Entry> {
    let mut out = Vec::new();
    let uninstall = ubisoft_uninstall_titles();
    for root in ["SOFTWARE\\WOW6432Node\\Ubisoft\\Launcher\\Installs", "SOFTWARE\\Ubisoft\\Launcher\\Installs"] {
        for sub in reg::subkeys(Hive::Machine, root) {
            let key = format!("{root}\\{sub}");
            let Some(dir) = reg::text(Hive::Machine, &key, "InstallDir") else { continue };
            let dir = PathBuf::from(dir.trim().trim_matches('"').replace('/', "\\"));
            let display = uninstall.get(&sub.to_ascii_lowercase()).map(String::as_str);
            if let Some(e) = ubisoft_entry_from(&dir, display) {
                out.push(e);
            }
        }
    }
    out
}

// ---------- EA App (`installerdata.xml`) ----------

/// Extrai o título e os caminhos relativos de executáveis em `<runtime>` de um `installerdata.xml` da EA.
fn parse_ea_installer_xml(xml: &str) -> Option<(String, Vec<String>)> {
    let low = xml.to_ascii_lowercase();
    let mut title_best: Option<(u8, String)> = None;
    for tag in ["gametitle", "title"] {
        let open = format!("<{tag}");
        let close = format!("</{tag}>");
        let mut pos = 0usize;
        while let Some(rel) = low[pos..].find(&open) {
            let start = pos + rel;
            let after_name = start + open.len();
            if !matches!(xml.as_bytes().get(after_name), Some(b'>' | b' ' | b'\t' | b'\r' | b'\n' | b'/')) {
                pos = after_name;
                continue;
            }
            let Some(gt_rel) = xml[after_name..].find('>') else { break };
            let tag_head = &xml[start..after_name + gt_rel + 1];
            let body_start = after_name + gt_rel + 1;
            if tag_head[..tag_head.len() - 1].trim_end().ends_with('/') {
                pos = body_start;
                continue;
            }
            let Some(end_rel) = low[body_start..].find(&close) else { break };
            let body = xml_unescape(xml[body_start..body_start + end_rel].trim());
            pos = body_start + end_rel + close.len();
            if body.is_empty() {
                continue;
            }
            let locale = xml_attr(tag_head, "locale").unwrap_or_default().to_ascii_lowercase();
            let prio = if tag == "gametitle" && (locale == "en_us" || locale == "pt_br") {
                3
            } else if tag == "gametitle" {
                2
            } else {
                1
            };
            if title_best.as_ref().is_none_or(|(p, _)| prio > *p) {
                title_best = Some((prio, body));
            }
        }
    }

    let search_slice = if let Some(rt_start) = low.find("<runtime") {
        let rt_end = low[rt_start..].find("</runtime>").map_or(xml.len(), |e| rt_start + e);
        &xml[rt_start..rt_end]
    } else {
        xml
    };
    let search_low = search_slice.to_ascii_lowercase();
    let mut paths = Vec::new();
    let mut pos = 0usize;
    while let Some(rel) = search_low[pos..].find("<filepath") {
        let start = pos + rel;
        let after_name = start + "<filepath".len();
        if !matches!(search_slice.as_bytes().get(after_name), Some(b'>' | b' ' | b'\t' | b'\r' | b'\n' | b'/')) {
            pos = after_name;
            continue;
        }
        let Some(gt_rel) = search_slice[after_name..].find('>') else { break };
        let tag_head = &search_slice[start..after_name + gt_rel + 1];
        let body_start = after_name + gt_rel + 1;
        if tag_head[..tag_head.len() - 1].trim_end().ends_with('/') {
            pos = body_start;
            continue;
        }
        let Some(end_rel) = search_low[body_start..].find("</filepath>") else { break };
        let raw = xml_unescape(search_slice[body_start..body_start + end_rel].trim());
        pos = body_start + end_rel + "</filepath>".len();
        let cleaned = if raw.starts_with('[') {
            raw.find(']').map_or(raw.as_str(), |i| &raw[i + 1..])
        } else {
            raw.as_str()
        };
        let cleaned = cleaned.trim().replace('/', "\\");
        let cleaned = cleaned.trim_start_matches('\\').to_string();
        if !cleaned.is_empty() && !paths.iter().any(|p: &String| p.eq_ignore_ascii_case(&cleaned)) {
            paths.push(cleaned);
        }
    }
    let title = title_best.map(|(_, t)| t).unwrap_or_default();
    if title.is_empty() && paths.is_empty() {
        return None;
    }
    Some((title, paths))
}

fn ea_entry_from(install_dir: &Path, xml: &str, fallback_title: Option<&str>) -> Option<Entry> {
    let (parsed_title, rel_exes) = parse_ea_installer_xml(xml)?;
    let folder_name = install_dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let title = if !parsed_title.is_empty() {
        parsed_title
    } else if let Some(fb) = fallback_title.map(str::trim).filter(|s| !s.is_empty()) {
        fb.to_string()
    } else {
        folder_name.clone()
    };
    if title.is_empty() || tool(&title) {
        return None;
    }
    for rel in &rel_exes {
        let Some(p) = safe_join_rel(install_dir, rel) else { continue };
        let low = p.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        if p.is_file() && low.ends_with(".exe") && !NOT_GAME.iter().any(|n| low.contains(n)) {
            return Some(Entry { name: title, path: p.display().to_string() });
        }
    }
    if let Some(exe) = main_exe(install_dir, if folder_name.is_empty() { &title } else { &folder_name }) {
        return Some(Entry { name: title, path: exe.display().to_string() });
    }
    for rel in &rel_exes {
        let Some(p) = safe_join_rel(install_dir, rel) else { continue };
        if p.is_file() && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("exe")) {
            return Some(Entry { name: title, path: p.display().to_string() });
        }
    }
    None
}

fn ea_xml_in(dir: &Path) -> Option<PathBuf> {
    for rel in ["__Installer\\installerdata.xml", "Installer\\installerdata.xml"] {
        let p = dir.join(rel);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn is_ea_publisher(pub_str: &str, loc: &str) -> bool {
    const EA_KEYS: [&str; 10] = [
        "electronic arts", "ea sports", "ea games", "bioware", "respawn", "dice", "maxis", "motive", "popcap", "criterion",
    ];
    let p = pub_str.to_ascii_lowercase();
    let l = loc.to_ascii_lowercase();
    EA_KEYS.iter().any(|k| p.contains(k)) || l.contains("\\ea games\\") || l.contains("\\electronic arts\\")
}

fn ea() -> Vec<Entry> {
    let mut dirs: Vec<(PathBuf, Option<String>)> = Vec::new();
    let mut seen_dirs: HashSet<String> = HashSet::new();
    let mut push_dir = |raw: String, title: Option<String>| {
        let d = PathBuf::from(raw.trim().trim_matches('"').replace('/', "\\"));
        let key = norm_exe_key(&d.to_string_lossy());
        if !key.is_empty() && d.is_dir() && seen_dirs.insert(key) {
            dirs.push((d, title));
        }
    };
    for root in [
        "SOFTWARE\\WOW6432Node\\Electronic Arts",
        "SOFTWARE\\Electronic Arts",
        "SOFTWARE\\WOW6432Node\\EA Games",
        "SOFTWARE\\EA Games",
    ] {
        for sub in reg::subkeys(Hive::Machine, root) {
            let key = format!("{root}\\{sub}");
            if let Some(d) = reg::text(Hive::Machine, &key, "Install Dir").or_else(|| reg::text(Hive::Machine, &key, "InstallDir")) {
                let name = reg::text(Hive::Machine, &key, "DisplayName").or(Some(sub));
                push_dir(d, name);
            }
        }
    }
    for root in [
        "SOFTWARE\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
        "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
    ] {
        for sub in reg::subkeys(Hive::Machine, root) {
            let key = format!("{root}\\{sub}");
            let pub_str = reg::text(Hive::Machine, &key, "Publisher").unwrap_or_default();
            let Some(loc) = reg::text(Hive::Machine, &key, "InstallLocation").filter(|s| !s.trim().is_empty()) else { continue };
            if is_ea_publisher(&pub_str, &loc) {
                let name = reg::text(Hive::Machine, &key, "DisplayName");
                push_dir(loc, name);
            }
        }
    }
    let mut out = Vec::new();
    for (dir, title) in dirs {
        let Some(xml_path) = ea_xml_in(&dir) else { continue };
        let Some(xml) = read_text_utf8_or_utf16(&xml_path) else { continue };
        if let Some(e) = ea_entry_from(&dir, &xml, title.as_deref()) {
            out.push(e);
        }
    }
    out
}

// ---------- Xbox / PC Game Pass (`.GamingRoot` + `MicrosoftGame.config`) ----------

/// Lê o caminho UTF-16LE após o cabeçalho de 8 bytes de `.GamingRoot` (`RGBX\x01\0\0\0...`).
fn parse_gaming_root(bytes: &[u8]) -> Option<String> {
    if bytes.len() < 10 || &bytes[0..4] != b"RGBX" {
        return None;
    }
    let u16s: Vec<u16> = bytes[8..]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&w| w != 0)
        .collect();
    let rel = String::from_utf16_lossy(&u16s).trim().replace('/', "\\");
    let rel = rel.trim_matches('\\').to_string();
    (!rel.is_empty()).then_some(rel)
}

/// Extrai `(DefaultDisplayName, Identity Name, Executables)` de `MicrosoftGame.config`.
fn parse_xbox_game_config(xml: &str) -> Option<(Option<String>, Option<String>, Vec<String>)> {
    let low = xml.to_ascii_lowercase();
    let first_tag = |name: &str| -> Option<&str> {
        let needle = format!("<{name}");
        let mut pos = 0usize;
        while let Some(rel) = low[pos..].find(&needle) {
            let start = pos + rel;
            let after = start + needle.len();
            if matches!(xml.as_bytes().get(after), Some(b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/')) {
                let end = xml[after..].find('>')? + after + 1;
                return Some(&xml[start..end]);
            }
            pos = after;
        }
        None
    };
    let display = first_tag("shellvisuals")
        .and_then(|t| xml_attr(t, "DefaultDisplayName"))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && !s.to_ascii_lowercase().starts_with("ms-resource:"));
    let identity = first_tag("identity")
        .and_then(|t| xml_attr(t, "Name"))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let mut exes = Vec::new();
    let mut pos = 0usize;
    while let Some(rel) = low[pos..].find("<executable") {
        let start = pos + rel;
        let after = start + "<executable".len();
        pos = after;
        if !matches!(xml.as_bytes().get(after), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            continue;
        }
        let Some(end_rel) = xml[after..].find('>') else { break };
        let tag = &xml[start..after + end_rel + 1];
        if let Some(name) = xml_attr(tag, "Name").map(|s| s.trim().replace('/', "\\")).filter(|s| !s.is_empty()) {
            let cleaned = name.trim_start_matches('\\').to_string();
            if !exes.iter().any(|x: &String| x.eq_ignore_ascii_case(&cleaned)) {
                exes.push(cleaned);
            }
        }
    }
    if display.is_none() && identity.is_none() && exes.is_empty() {
        return None;
    }
    Some((display, identity, exes))
}

fn xbox_entry_from(content_dir: &Path, xml: &str, folder_name: &str) -> Option<Entry> {
    let (display, identity, exes) = parse_xbox_game_config(xml)?;
    let title = display
        .or_else(|| (!folder_name.trim().is_empty()).then(|| folder_name.trim().to_string()))
        .or(identity)?;
    if title.is_empty() || tool(&title) {
        return None;
    }
    for rel in &exes {
        let Some(p) = safe_join_rel(content_dir, rel) else { continue };
        let low = p.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        if p.is_file() && low.ends_with(".exe") && !NOT_GAME.iter().any(|n| low.contains(n)) {
            return Some(Entry { name: title, path: p.display().to_string() });
        }
    }
    if let Some(exe) = main_exe(content_dir, if folder_name.is_empty() { &title } else { folder_name }) {
        return Some(Entry { name: title, path: exe.display().to_string() });
    }
    for rel in &exes {
        let Some(p) = safe_join_rel(content_dir, rel) else { continue };
        if p.is_file() && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("exe")) {
            return Some(Entry { name: title, path: p.display().to_string() });
        }
    }
    None
}

fn fixed_drives() -> Vec<PathBuf> {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
    let mask = unsafe { GetLogicalDrives() };
    let mut drives = Vec::new();
    for i in 2..26u8 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let letter = (b'A' + i) as char;
        let root_str = format!("{letter}:\\");
        let root = HSTRING::from(&root_str);
        if unsafe { GetDriveTypeW(&root) } == 3 {
            drives.push(PathBuf::from(root_str));
        }
    }
    drives
}

fn xbox() -> Vec<Entry> {
    let mut roots: Vec<PathBuf> = Vec::new();
    for drive in fixed_drives() {
        let gr_path = drive.join(".GamingRoot");
        if !crate::sys::is_link(&gr_path)
            && std::fs::metadata(&gr_path).is_ok_and(|m| m.is_file() && m.len() <= MAX_GAMING_ROOT_BYTES)
        {
            if let Ok(bytes) = std::fs::read(&gr_path) {
                if let Some(rel) = parse_gaming_root(&bytes) {
                    if let Some(p) = safe_join_rel(&drive, &rel) {
                        if p.is_dir() && !roots.iter().any(|r| same_dir(r, &p)) {
                            roots.push(p);
                        }
                    }
                }
            }
        }
        let fallback = drive.join("XboxGames");
        if fallback.is_dir() && !roots.iter().any(|r| same_dir(r, &fallback)) {
            roots.push(fallback);
        }
    }
    let mut out = Vec::new();
    for root in roots {
        let Ok(rd) = std::fs::read_dir(&root) else { continue };
        for e in rd.flatten() {
            if !e.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let game_dir = e.path();
            let folder_name = e.file_name().to_string_lossy().into_owned();
            let content = game_dir.join("Content");
            let (base, cfg) = if content.join("MicrosoftGame.config").is_file() {
                (content.clone(), content.join("MicrosoftGame.config"))
            } else if game_dir.join("MicrosoftGame.config").is_file() {
                (game_dir.clone(), game_dir.join("MicrosoftGame.config"))
            } else {
                continue;
            };
            let Some(xml) = read_text_utf8_or_utf16(&cfg) else { continue };
            if let Some(entry) = xbox_entry_from(&base, &xml, &folder_name) {
                out.push(entry);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_vdf_and_json() {
        let s = vdf_strings("\"AppState\"\n{\n\t\"name\"\t\t\"Game \\\"X\\\"\"\n\t\"installdir\"\t\t\"Dir\"\n}");
        assert_eq!(vdf_value(&s, "name").as_deref(), Some("Game \"X\""));
        assert_eq!(vdf_value(&s, "installdir").as_deref(), Some("Dir"));
        let lib = vdf_strings("\"0\" { \"path\" \"D:\\\\SteamLibrary\" }");
        assert_eq!(vdf_value(&lib, "path").as_deref(), Some("D:\\SteamLibrary"));
        let j = "{\n\t\"LaunchExecutable\": \"Bin/Game.exe\",\n\t\"DisplayName\": \"Caf\\u00e9 \\\"Z\\\"\"\n}";
        assert_eq!(json_text(j, "LaunchExecutable").as_deref(), Some("Bin/Game.exe"));
        assert_eq!(json_text(j, "DisplayName").as_deref(), Some("Café \"Z\""));
        assert!(tool("Steamworks Common Redistributables"));
        assert!(tool("Proton 8.0"));
        assert!(!tool("Hollow Knight"));
    }

    #[test]
    fn parses_gog_ubisoft_ea_xbox_and_deduplicates() {
        let root = std::env::temp_dir().join(format!("prisma-stores-6-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);

        // 1. GOG Galaxy (exe explícito e filtro de tool)
        let gog_dir = root.join("GOG").join("Witcher3");
        std::fs::create_dir_all(gog_dir.join("bin")).unwrap();
        let gog_exe = gog_dir.join("bin").join("witcher3.exe");
        std::fs::write(&gog_exe, b"MZ").unwrap();
        let gog_e = gog_entry_from(Some("The Witcher 3"), Some("bin/witcher3.exe"), Some(&gog_dir.to_string_lossy())).unwrap();
        assert_eq!(gog_e.name, "The Witcher 3");
        assert!(gog_e.path.eq_ignore_ascii_case(&gog_exe.display().to_string()));
        assert!(gog_entry_from(Some("Steamworks Redistributable"), Some("bin/witcher3.exe"), Some(&gog_dir.to_string_lossy())).is_none());

        // 2. Ubisoft Connect (DisplayName + fallback para nome da pasta)
        let ubi_dir = root.join("Ubisoft").join("ACMirage");
        std::fs::create_dir_all(&ubi_dir).unwrap();
        let ubi_exe = ubi_dir.join("ACMirage.exe");
        std::fs::write(&ubi_exe, b"MZ0123456789").unwrap();
        std::fs::write(ubi_dir.join("CrashReport.exe"), b"MZ").unwrap();
        let ubi_e = ubisoft_entry_from(&ubi_dir, Some("Assassin's Creed Mirage")).unwrap();
        assert_eq!(ubi_e.name, "Assassin's Creed Mirage");
        assert!(ubi_e.path.eq_ignore_ascii_case(&ubi_exe.display().to_string()));
        let ubi_fb = ubisoft_entry_from(&ubi_dir, None).unwrap();
        assert_eq!(ubi_fb.name, "ACMirage");

        // 3. EA App (`installerdata.xml` com prefixo de registro e entidades XML)
        let ea_dir = root.join("EA").join("DeadSpace");
        std::fs::create_dir_all(ea_dir.join("bin")).unwrap();
        let ea_exe = ea_dir.join("bin").join("Dead Space.exe");
        std::fs::write(&ea_exe, b"MZ").unwrap();
        let ea_xml = r#"<DiPManifest>
            <gameTitles>
                <gameTitle locale="fr_FR" />
                <gameTitle locale="de_DE">Dead Space DE</gameTitle>
                <gameTitle locale="en_US">Dead Space &amp; Remake</gameTitle>
            </gameTitles>
            <runtime>
                <launcher>
                    <filePathExtra>ignored.exe</filePathExtra>
                    <filePath>[HKEY_LOCAL_MACHINE\SOFTWARE\EA Games\Dead Space\Install Dir]bin/Dead Space.exe</filePath>
                </launcher>
            </runtime>
        </DiPManifest>"#;
        let ea_e = ea_entry_from(&ea_dir, ea_xml, None).unwrap();
        assert_eq!(ea_e.name, "Dead Space & Remake");
        assert!(ea_e.path.eq_ignore_ascii_case(&ea_exe.display().to_string()));

        // 4. Xbox / Game Pass (`.GamingRoot` UTF-16LE + `MicrosoftGame.config`)
        let mut gr_bytes = Vec::new();
        gr_bytes.extend_from_slice(b"RGBX");
        gr_bytes.extend_from_slice(&1u32.to_le_bytes());
        for w in "XboxGames\\".encode_utf16().chain(std::iter::once(0u16)) {
            gr_bytes.extend_from_slice(&w.to_le_bytes());
        }
        assert_eq!(parse_gaming_root(&gr_bytes).as_deref(), Some("XboxGames"));
        assert_eq!(parse_gaming_root(b"NOPE000000"), None);

        let xb_content = root.join("XboxGames").join("Hi-Fi RUSH").join("Content");
        std::fs::create_dir_all(xb_content.join("Hibiki\\Binaries\\WinGDK")).unwrap();
        let xb_exe = xb_content.join("Hibiki\\Binaries\\WinGDK\\Hi-Fi-RUSH.exe");
        std::fs::write(&xb_exe, b"MZ").unwrap();
        let xb_xml = r#"<?xml version="1.0" encoding="utf-8"?>
        <Game configVersion="1">
            <Identity Name="BethesdaSoftworks.ProjectHibiki" Publisher="CN=Bethesda" Version="1.0.0.0" />
            <ExecutableList>
                <Executable Name="Hibiki\Binaries\WinGDK\Hi-Fi-RUSH.exe" Id="Game" />
            </ExecutableList>
            <ShellVisuals DefaultDisplayName="Hi-Fi RUSH" />
        </Game>"#;
        let xb_e = xbox_entry_from(&xb_content, xb_xml, "Hi-Fi RUSH").unwrap();
        assert_eq!(xb_e.name, "Hi-Fi RUSH");
        assert!(xb_e.path.eq_ignore_ascii_case(&xb_exe.display().to_string()));

        // Fallback quando DefaultDisplayName é `ms-resource:` e manifesto só declara `gamelaunchhelper.exe` -> acha o exe real via `main_exe`.
        std::fs::write(xb_content.join("gamelaunchhelper.exe"), b"MZ").unwrap();
        let xb_res_xml = r#"<Game><Identity Name="Pub.App"/><ExecutableList><Executable Name="gamelaunchhelper.exe"/></ExecutableList><ShellVisuals DefaultDisplayName="ms-resource:AppName"/></Game>"#;
        let xb_e2 = xbox_entry_from(&xb_content, xb_res_xml, "Hi-Fi RUSH").unwrap();
        assert_eq!(xb_e2.name, "Hi-Fi RUSH");
        assert!(xb_e2.path.eq_ignore_ascii_case(&xb_exe.display().to_string()));

        // 5. Deduplicação case-insensitive e normalização de barras (primeira loja vence)
        let dup_in = vec![
            (Entry { name: "Witcher".into(), path: gog_exe.display().to_string().replace('\\', "/") }, "Steam"),
            (gog_e, "GOG"),
            (ubi_e, "Ubisoft"),
            (ea_e, "EA"),
            (xb_e, "Xbox"),
        ];
        let dedup = dedup_store_entries(dup_in);
        assert_eq!(dedup.len(), 4);
        assert_eq!(dedup[0].1, "Steam");
        assert_eq!(dedup[1].1, "Ubisoft");
        assert_eq!(dedup[2].1, "EA");
        assert_eq!(dedup[3].1, "Xbox");

        let _ = std::fs::remove_dir_all(&root);
    }

    /// Os jogos deste PC (sem o disco F:): `cargo test stores_here -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn stores_here() {
        let mut all = steam(&|p| !p.display().to_string().to_uppercase().starts_with("F:"));
        all.extend(epic());
        for e in &all {
            println!("{}	{}", e.name, e.path);
        }
        println!("{} jogos", all.len());
    }
}

//! Saves de jogos (fase S, `docs/PLANO_BACKUP.md` 5.5). O Prisma Launcher pede pelo `prisma-link`
//! (`answer`); o trabalho com o Drive roda numa thread própria, um pedido por vez, e o launcher pergunta o
//! estado com `SaveStatus`.
//!
//! Drive: `Game Saves/Jogos de PC/<jogo>/<AAAA-MM-DD HH-MM-SS - PC>.zip` (um .zip por slot, com
//! `prisma-slot.json` dentro) e `Game Saves/Emuladores/<emulador>/saves|states/...` (arquivos soltos).
//! Cada slot leva o hash do conteúdo em `appProperties.digest`: comparar não exige baixar.
//! Neste PC: `<dados>\backup\saves\config.json` (geral, jogos, emuladores e a base de cada jogo: o conteúdo
//! do último backup ou restauração daqui e quando foi).

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Mutex, OnceLock};

use prisma_link::{fail, Reply, Request, SaveEmulator, SaveGame, SaveSlot, SaveState, SaveTarget, StateFrom, SteamMode};
use serde::{Deserialize, Serialize};

use super::gdrive::rfc3339;
use crate::sys::{u16_at, u32_at};
use super::index::{hex, shared_hash_cache};
use super::provider::{Ctl, Provider, Remote, Up};

pub const DEFAULT_KEEP: u32 = 10;
const PC_DIR: &str = "Jogos de PC";
const EMU_DIR: &str = "Emuladores";
const BEFORE: &str = " (antes de restaurar)";
const MANIFEST: &str = "prisma-slot.json";
/// Entrada opcional dentro do .zip contendo chaves `HKCU\Software\...` salvas pelo jogo.
const REG_ENTRY: &str = "_prisma_registry.json";
/// N de slots, um só para todos os PCs (decisão dela): `Game Saves/prisma-saves.json`.
const SHARED: &str = "prisma-saves.json";
/// `Emuladores/<nome>/prisma-emu.json` (fora de `saves` e `states`): `StateFrom` dos últimos save states.
const EMU_META: &str = "prisma-emu.json";
/// Trabalhos com resultado guardado para o `SaveStatus`.
const KEPT_JOBS: usize = 32;
/// Tamanho máximo do nome deste PC, em letras (cabe na UI e no nome do .zip).
const PC_MAX: usize = 40;

/// Valida o nome do PC para entrar no nome dos slots (`<data> - <pc>.zip`) e no Windows.
fn clean_pc(raw: &str) -> Option<String> {
    let p = raw.trim();
    let valid = !p.is_empty()
        && p.chars().count() <= PC_MAX
        && p != "."
        && p != ".."
        && !p.ends_with('.')
        && !p.ends_with(BEFORE)
        && !p.chars().any(|c| c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'));
    valid.then(|| p.to_string())
}

/// Valida `pc` de um `Request::SaveConfig`: só pode ir na configuração geral (`target: None`).
fn config_pc_req(target: Option<&SaveTarget>, pc: Option<&str>) -> Result<Option<String>, &'static str> {
    let Some(raw) = pc else { return Ok(None) };
    if target.is_some() {
        return Err("nome de PC só na configuração geral");
    }
    clean_pc(raw).map(Some).ok_or("nome de PC inválido")
}

/// Erro com o código de `prisma_link::fail` que o launcher traduz.
type Res<T> = Result<T, (&'static str, String)>;

fn drive_err(e: String) -> (&'static str, String) {
    if e == super::oauth::NEED_LOGIN {
        (fail::NO_LOGIN, e)
    } else {
        (fail::DRIVE, e)
    }
}

fn disk_err(e: impl std::fmt::Display) -> (&'static str, String) {
    (fail::FAILED, e.to_string())
}

// ---------- configuração e estado deste PC ----------

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Base {
    digest: String,
    /// RFC 3339 UTC, como o `modifiedTime` do Drive.
    at: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct GameCfg {
    #[serde(default)]
    on: bool,
    #[serde(default)]
    keep: Option<u32>,
    /// Escolha de N pendente de envio ao Drive (persiste se o Prisma fechar antes do debounce de 700 ms).
    #[serde(default)]
    pending_keep: Option<u32>,
    /// A nuvem da Steam deste jogo está desligada pelo Prisma.
    #[serde(default)]
    steam_off: bool,
    /// `None`: segue o geral.
    #[serde(default)]
    steam_mode: Option<SteamMode>,
    #[serde(default)]
    game: SaveGame,
    #[serde(default)]
    base: Option<Base>,
    /// Último backup que este PC confirmou no Drive (RFC 3339 UTC; vazio: nunca).
    #[serde(default)]
    last: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct EmuCfg {
    #[serde(default)]
    on: bool,
    #[serde(default)]
    emu: SaveEmulator,
    /// Como `GameCfg::last`.
    #[serde(default)]
    last: String,
}

fn keep10() -> u32 {
    DEFAULT_KEEP
}

#[derive(Debug, Serialize, Deserialize)]
struct Config {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pc: String,
    #[serde(default = "keep10")]
    keep: u32,
    /// Escolha de N geral pendente de envio ao Drive.
    #[serde(default)]
    pending_keep: Option<u32>,
    #[serde(default)]
    steam_mode: SteamMode,
    #[serde(default)]
    games: BTreeMap<String, GameCfg>,
    #[serde(default)]
    emus: BTreeMap<String, EmuCfg>,
}

/// O que fica no Drive e vale em todos os PCs.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
struct Shared {
    #[serde(default)]
    keep: Option<u32>,
    /// N por jogo; jogo fora daqui segue o geral.
    #[serde(default)]
    games: BTreeMap<String, u32>,
}

impl Shared {
    /// O que este PC tem, para o primeiro envio (o Drive ainda sem o arquivo).
    fn of(c: &Config) -> Shared {
        Shared { keep: Some(c.keep), games: c.games.iter().filter_map(|(n, e)| e.keep.map(|k| (n.clone(), k))).collect() }
    }

    /// `game` None: o geral (`keep` None não muda nada); jogo com `keep` None volta ao geral.
    fn set(&mut self, game: Option<&str>, keep: Option<u32>) {
        let keep = keep.filter(|&k| k > 0).map(|k| k.min(1000));
        match game {
            None => self.keep = keep.or(self.keep),
            Some(n) => match keep {
                Some(k) => {
                    self.games.insert(n.to_string(), k);
                }
                None => {
                    self.games.remove(n);
                }
            },
        }
    }

    /// Põe na config deste PC, preservando escolhas `pending_keep` locais ainda não enviadas ao Drive.
    fn apply(&self, c: &mut Config) {
        if c.pending_keep.is_none() {
            if let Some(k) = self.keep.filter(|&k| k > 0) {
                c.keep = k.min(1000);
            }
        }
        for (n, e) in c.games.iter_mut() {
            if e.pending_keep.is_none() {
                e.keep = self.games.get(n).copied();
            }
        }
        // Jogo que este PC ainda não viu também leva o N (a resposta do `SaveConfig` já mostra o certo).
        for (n, &k) in &self.games {
            let entry = c.games.entry(n.clone()).or_default();
            if entry.pending_keep.is_none() {
                entry.keep = Some(k);
            }
        }
    }
}

impl Default for Config {
    fn default() -> Config {
        Config { pc: String::new(), keep: DEFAULT_KEEP, pending_keep: None, steam_mode: SteamMode::default(), games: BTreeMap::new(), emus: BTreeMap::new() }
    }
}

/// Saves de um PC: pasta do estado, pasta de cima no Drive e o nome do PC nos slots.
pub struct Saves {
    dir: PathBuf,
    top: Vec<String>,
    pc: String,
    cfg: Mutex<Config>,
}

// ---------- caminhos ----------

/// Um arquivo do save neste PC. `root` é o índice do caminho portável em `SaveGame::paths`.
#[derive(Clone, Debug, PartialEq)]
struct LocalFile {
    root: usize,
    rel: String,
    abs: PathBuf,
    size: u64,
    mtime: u64,
    sha: String,
}

/// Como um caminho portável vira arquivos: pasta inteira, um arquivo, ou um padrão (`*.sav`) numa pasta.
#[derive(Clone, Debug, PartialEq)]
enum Spot {
    Dir(PathBuf),
    File(PathBuf, String),
    Pattern(PathBuf, String),
}

impl Spot {
    fn dir(&self) -> &Path {
        match self {
            Spot::Dir(d) | Spot::File(d, _) | Spot::Pattern(d, _) => d,
        }
    }
}

/// Valor de uma variável do caminho (`%APPDATA%`, `<path-to-game>`...). `<user-id>` fica de fora: é curinga.
fn var(name: &str, g: &SaveGame) -> Option<String> {
    let low = name.to_ascii_lowercase();
    match low.as_str() {
        "<path-to-game>" => (!g.install_dir.is_empty()).then(|| g.install_dir.clone()),
        "<steam-folder>" => crate::sys::reg::text(crate::sys::reg::Hive::User, "Software\\Valve\\Steam", "SteamPath").map(|p| p.replace('/', "\\")),
        "<username>" => std::env::var("USERNAME").ok(),
        _ if low.starts_with('%') && low.ends_with('%') && low.len() > 2 => std::env::var(&name[1..name.len() - 1]).ok(),
        _ => None,
    }
}

/// O caminho portável neste PC. `<user-id>` vale a subpasta em que o resto existe (a mais nova se houver
/// várias), ou a única subpasta; sem isso, None.
fn resolve(portable: &str, g: &SaveGame) -> Option<PathBuf> {
    let parts: Vec<&str> = portable.split(['\\', '/']).filter(|p| !p.is_empty()).collect();
    let (first, rest) = parts.split_first()?;
    // `/` vira `\`: o prefixo `\\?\` da varredura não aceita a barra.
    let mut base = PathBuf::from(var(first, g).or_else(|| (first.len() == 2 && first.ends_with(':')).then(|| format!("{first}\\")))?.replace('/', "\\"));
    for (i, p) in rest.iter().enumerate() {
        if p.eq_ignore_ascii_case("<user-id>") {
            let tail: PathBuf = rest[i + 1..].iter().filter(|t| !t.contains(['*', '?'])).collect();
            let subs: Vec<(PathBuf, std::time::SystemTime)> = std::fs::read_dir(&base)
                .ok()?
                .flatten()
                .filter(|e| e.path().is_dir())
                .map(|e| (e.path(), e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH)))
                .collect();
            let hit = subs.iter().filter(|s| s.0.join(&tail).exists()).max_by_key(|s| s.1).or(if subs.len() == 1 { subs.first() } else { None });
            base = hit?.0.clone();
        } else if p.starts_with('<') || (p.starts_with('%') && p.ends_with('%')) {
            base.push(var(p, g)?.replace('/', "\\"));
        } else {
            base.push(p);
        }
    }
    Some(base)
}

/// O que o caminho portável aponta: padrão no último pedaço, arquivo que existe, ou pasta.
fn spot(portable: &str, g: &SaveGame) -> Option<Spot> {
    let p = resolve(portable, g)?;
    let last = p.file_name()?.to_string_lossy().into_owned();
    let parent = p.parent()?.to_path_buf();
    Some(if last.contains(['*', '?']) {
        Spot::Pattern(parent, last)
    } else if p.is_file() {
        Spot::File(parent, last)
    } else {
        Spot::Dir(p)
    })
}

// ---------- Registro Windows (HKCU\Software\...) ----------

/// Bloqueia chaves críticas do Windows, inicialização automática, políticas e classes.
const HKCU_DENY_PREFIXES: &[&str] = &[
    "software\\microsoft\\windows",
    "software\\microsoft\\windows nt",
    "software\\microsoft\\command processor",
    "software\\policies",
    "software\\classes",
    "software\\wow6432node\\microsoft\\windows",
    "software\\wow6432node\\microsoft\\windows nt",
];

/// Valida se um caminho portável é uma chave de registro segura sob `HKCU\Software\<subchave>`.
/// Devolve a subchave normalizada (sem o prefixo `HKCU\`) ou `None` se não for registro ou se for proibida.
pub fn allowed_hkcu_path(portable: &str) -> Option<String> {
    let norm = portable.trim().replace('/', "\\");
    let low = norm.to_ascii_lowercase();
    let sub = if let Some(rest) = low.strip_prefix("hkcu\\") {
        &norm[norm.len() - rest.len()..]
    } else if let Some(rest) = low.strip_prefix("hkey_current_user\\") {
        &norm[norm.len() - rest.len()..]
    } else {
        return None;
    };
    let sub = sub.trim_matches('\\');
    if sub.is_empty() || sub.chars().any(|c| c.is_control()) || sub.split('\\').any(|seg| seg.is_empty() || seg == "." || seg == "..") {
        return None;
    }
    let sub_low = sub.to_ascii_lowercase();
    if !sub_low.starts_with("software\\") || sub_low == "software" {
        return None;
    }
    // Exige ao menos `Software\<Fabricante>` (não permite varrer `Software` inteiro).
    if sub_low.matches('\\').count() < 1 {
        return None;
    }
    for deny in HKCU_DENY_PREFIXES {
        if sub_low == *deny || sub_low.starts_with(&format!("{deny}\\")) {
            return None;
        }
    }
    Some(sub.to_string())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegValue {
    pub name: String,
    pub reg_type: u32,
    pub data_b64: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegKeyDump {
    pub path: String,
    #[serde(default)]
    pub values: Vec<RegValue>,
    #[serde(default)]
    pub subkeys: Vec<RegKeyDump>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegSnapshot {
    #[serde(default)]
    pub roots: Vec<RegKeyDump>,
}

fn b64_decode(s: &str) -> Option<Vec<u8>> {
    let bytes: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if bytes.len() % 4 != 0 {
        return None;
    }
    let val = |b: u8| -> Option<u32> {
        match b {
            b'A'..=b'Z' => Some((b - b'A') as u32),
            b'a'..=b'z' => Some((b - b'a' + 26) as u32),
            b'0'..=b'9' => Some((b - b'0' + 52) as u32),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    for chunk in bytes.chunks_exact(4) {
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        out.push(((a << 2) | (b >> 4)) as u8);
        if chunk[2] != b'=' {
            let c = val(chunk[2])?;
            out.push((((b & 0x0F) << 4) | (c >> 2)) as u8);
            if chunk[3] != b'=' {
                let d = val(chunk[3])?;
                out.push((((c & 0x03) << 6) | d) as u8);
            }
        }
    }
    Some(out)
}

fn read_hkcu_tree(subkey: &str, depth: usize) -> Option<RegKeyDump> {
    if depth > 8 {
        return None;
    }
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS};
    use windows::Win32::System::Registry::*;
    let wsub = crate::sys::wide(subkey);
    let mut hkey = HKEY::default();
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(wsub.as_ptr()), None, KEY_READ, &mut hkey) }.is_err() {
        return None;
    }
    let mut values = Vec::new();
    let mut i = 0u32;
    let mut name_buf = vec![0u16; 16_384];
    let mut data_buf = vec![0u8; 8192];
    loop {
        let mut nlen = name_buf.len() as u32;
        let mut dlen = data_buf.len() as u32;
        let mut ty = 0u32;
        let r = unsafe {
            RegEnumValueW(
                hkey,
                i,
                Some(PWSTR(name_buf.as_mut_ptr())),
                &mut nlen,
                None,
                Some(&mut ty),
                Some(data_buf.as_mut_ptr()),
                Some(&mut dlen),
            )
        };
        if r == ERROR_MORE_DATA && (dlen as usize) > data_buf.len() {
            data_buf.resize(dlen as usize, 0);
            continue;
        }
        if r != ERROR_SUCCESS {
            break;
        }
        let name = String::from_utf16_lossy(&name_buf[..nlen as usize]);
        let data_b64 = crate::sys::quick::b64(&data_buf[..dlen as usize]);
        values.push(RegValue { name, reg_type: ty, data_b64 });
        i += 1;
    }
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    values.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    let mut subkeys = Vec::new();
    let mut names = crate::sys::reg::subkeys(crate::sys::reg::Hive::User, subkey);
    names.sort_by_key(|n| n.to_lowercase());
    for child in names {
        let child_path = format!("{subkey}\\{child}");
        if let Some(d) = read_hkcu_tree(&child_path, depth + 1) {
            subkeys.push(d);
        }
    }
    Some(RegKeyDump { path: subkey.to_string(), values, subkeys })
}

fn gather_registry(g: &SaveGame) -> RegSnapshot {
    let mut roots = Vec::new();
    for p in &g.paths {
        if let Some(sub) = allowed_hkcu_path(p) {
            if let Some(dump) = read_hkcu_tree(&sub, 0) {
                roots.push(dump);
            }
        }
    }
    RegSnapshot { roots }
}

fn safe_rel_path(rel: &str) -> bool {
    use std::path::Component;
    if rel.is_empty() {
        return false;
    }
    let norm = rel.replace('/', "\\");
    Path::new(&norm).components().all(|c| matches!(c, Component::Normal(_)))
}

fn validate_reg_dump(dump: &RegKeyDump, root_prefix_low: &str) -> Res<()> {
    let safe_sub = allowed_hkcu_path(&format!("HKCU\\{}", dump.path))
        .ok_or((fail::INVALID, format!("chave de registro fora da allowlist: {}", dump.path)))?;
    let sub_low = safe_sub.to_ascii_lowercase();
    if sub_low != root_prefix_low && !sub_low.starts_with(&format!("{root_prefix_low}\\")) {
        return Err((fail::INVALID, format!("subchave fora da raiz permitida: {}", dump.path)));
    }
    for v in &dump.values {
        if b64_decode(&v.data_b64).is_none() {
            return Err((fail::FAILED, format!("valor base64 inválido no registro: {}", v.name)));
        }
    }
    for sub in &dump.subkeys {
        validate_reg_dump(sub, root_prefix_low)?;
    }
    Ok(())
}

fn validate_reg_snapshot(snap: &RegSnapshot) -> Res<()> {
    for root in &snap.roots {
        let safe_sub = allowed_hkcu_path(&format!("HKCU\\{}", root.path))
            .ok_or((fail::INVALID, format!("chave de registro não permitida no slot: {}", root.path)))?;
        validate_reg_dump(root, &safe_sub.to_ascii_lowercase())?;
    }
    Ok(())
}

fn write_reg_dump(dump: &RegKeyDump) -> Res<()> {
    let safe_sub = allowed_hkcu_path(&format!("HKCU\\{}", dump.path))
        .ok_or((fail::INVALID, format!("chave de registro fora da allowlist: {}", dump.path)))?;
    for v in &dump.values {
        let bytes = b64_decode(&v.data_b64).ok_or((fail::FAILED, format!("valor base64 inválido no registro: {}", v.name)))?;
        if !crate::sys::reg::write(crate::sys::reg::Hive::User, &safe_sub, &v.name, v.reg_type, &bytes) {
            return Err((fail::FAILED, format!("não consegui gravar valor {} em HKCU\\{safe_sub}", v.name)));
        }
    }
    for sub in &dump.subkeys {
        write_reg_dump(sub)?;
    }
    Ok(())
}

fn restore_registry(snap: &RegSnapshot) -> Res<()> {
    // Valida recursivamente todas as raízes, subchaves e valores Base64 ANTES de apagar qualquer chave viva.
    validate_reg_snapshot(snap)?;
    for root in &snap.roots {
        let safe_sub = allowed_hkcu_path(&format!("HKCU\\{}", root.path))
            .ok_or((fail::INVALID, format!("chave de registro bloqueada: {}", root.path)))?;
        let _ = crate::sys::reg::delete_tree(crate::sys::reg::Hive::User, &safe_sub);
        write_reg_dump(root)?;
    }
    Ok(())
}

/// Arquivos do save neste PC, com o SHA-256 de cada um (acelerado pelo cache persistente). Caminho que não existe aqui não conta.
fn gather(g: &SaveGame) -> Res<Vec<LocalFile>> {
    let mut out = Vec::new();
    let cache = shared_hash_cache();
    for (i, portable) in g.paths.iter().enumerate() {
        if allowed_hkcu_path(portable).is_some() {
            continue;
        }
        let Some(s) = spot(portable, g) else { continue };
        let list: Vec<(String, PathBuf)> = match &s {
            Spot::Dir(d) => super::scan::scan_parallel(d, false, &|_| false).unwrap_or_default().files.into_iter().map(|l| (l.rel.clone(), d.join(&l.rel))).collect(),
            Spot::File(d, n) => vec![(n.clone(), d.join(n))],
            Spot::Pattern(d, pat) => std::fs::read_dir(d)
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| e.path().is_file())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| super::plan::glob(pat, n))
                .map(|n| (n.clone(), d.join(&n)))
                .collect(),
        };
        for (rel, abs) in list {
            let Some((size, mtime)) = super::scan::stat(&abs) else { continue };
            let sha = cache.hash_cached(&abs, size, mtime).map_err(disk_err)?;
            out.push(LocalFile { root: i, rel, abs, size, mtime, sha: hex(&sha) });
        }
    }
    cache.flush();
    out.sort_by(|a, b| (a.root, a.rel.to_lowercase()).cmp(&(b.root, b.rel.to_lowercase())));
    Ok(out)
}

/// Hash do conteúdo do save: caminho, tamanho e hash de cada arquivo (a data não entra: mesmo conteúdo,
/// mesmo slot). Vazio: sem arquivos.
fn digest(files: &[LocalFile]) -> Option<String> {
    digest_with_reg(files, &RegSnapshot::default())
}

fn digest_with_reg(files: &[LocalFile], reg: &RegSnapshot) -> Option<String> {
    if files.is_empty() && reg.roots.is_empty() {
        return None;
    }
    let mut text: String = files.iter().map(|f| format!("{}\t{}\t{}\t{}\n", f.root, f.rel.to_lowercase(), f.size, f.sha)).collect();
    if !reg.roots.is_empty() {
        if let Ok(rj) = serde_json::to_string(reg) {
            text.push_str("REG\t");
            text.push_str(&rj);
            text.push('\n');
        }
    }
    crate::sys::Sha::digest(text.as_bytes()).map(|d| hex(&d))
}

/// Resumo de diferenças entre um slot no Drive e o save local atual (prévia antes de restaurar).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SlotDiff {
    pub added: Vec<String>,
    pub modified: Vec<String>,
    pub removed: Vec<String>,
    pub unchanged: usize,
    pub registry_keys: usize,
}

fn diff_manifest_vs_local(m: &Manifest, local: &[LocalFile], reg_keys: usize) -> SlotDiff {
    let mut local_map: HashMap<(usize, String), &LocalFile> = HashMap::with_capacity(local.len());
    for f in local {
        local_map.insert((f.root, f.rel.to_lowercase()), f);
    }
    let mut seen = std::collections::HashSet::with_capacity(m.files.len());
    let mut diff = SlotDiff { registry_keys: reg_keys, ..Default::default() };
    for mf in &m.files {
        let key = (mf.root, mf.rel.to_lowercase());
        seen.insert(key.clone());
        match local_map.get(&key) {
            None => diff.added.push(mf.rel.clone()),
            Some(lf) if lf.size == mf.size && (mf.sha256.is_empty() || lf.sha.eq_ignore_ascii_case(&mf.sha256)) => {
                diff.unchanged += 1;
            }
            Some(_) => diff.modified.push(mf.rel.clone()),
        }
    }
    for lf in local {
        let key = (lf.root, lf.rel.to_lowercase());
        if !seen.contains(&key) {
            diff.removed.push(lf.rel.clone());
        }
    }
    diff.added.sort();
    diff.modified.sort();
    diff.removed.sort();
    diff
}

/// Compara o conteúdo de um `.zip` de slot com os arquivos atuais do save do jogo neste PC.
pub fn diff_slot_summary(zip: &Path, g: &SaveGame) -> Result<SlotDiff, String> {
    let mut f = std::fs::File::open(zip).map_err(|e| e.to_string())?;
    let entries = zip_entries(&mut f).map_err(|e| e.to_string())?;
    let man = entries.iter().find(|e| e.name == MANIFEST).ok_or("o slot não tem prisma-slot.json")?;
    let mut mb = Vec::new();
    zip_read(&mut f, man, &mut mb).map_err(|e| e.to_string())?;
    let m: Manifest = serde_json::from_slice(&mb).map_err(|e| e.to_string())?;
    let reg_keys = if let Some(re) = entries.iter().find(|e| e.name == REG_ENTRY) {
        let mut rb = Vec::new();
        if zip_read(&mut f, re, &mut rb).is_ok() {
            serde_json::from_slice::<RegSnapshot>(&rb).map(|r| r.roots.len()).unwrap_or(0)
        } else {
            0
        }
    } else {
        0
    };
    let local = gather(g).map_err(|(_, e)| e)?;
    Ok(diff_manifest_vs_local(&m, &local, reg_keys))
}

/// Baixa o slot em uma thread de fundo para calcular `SlotDiff` sem travar a tela.
pub fn preview_slot_diff(game: SaveGame, slot: String) -> std::sync::mpsc::Receiver<Result<SlotDiff, String>> {
    let (tx, rx) = channel();
    let _ = std::thread::Builder::new().name("saves-diff".into()).spawn(move || {
        let res = (|| -> Result<SlotDiff, String> {
            let d = super::engine().drive().ok_or("rede: WinHTTP não abriu")?;
            let s = saves();
            let folder = s.folder(&*d, &[PC_DIR, &game.name], false).map_err(|(_, e)| e)?.ok_or("jogo sem slots no Drive")?;
            let target = s.slots(&*d, &folder).map_err(|(_, e)| e)?.into_iter().find(|x| x.name == slot).ok_or("slot não encontrado")?;
            let tmp_dir = s.dir.join("tmp");
            let _ = std::fs::create_dir_all(&tmp_dir);
            static DIFF_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let seq = DIFF_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let tmp = tmp_dir.join(format!("diff-{}-{seq}.zip", std::process::id()));
            d.download(&target.id, &tmp)?;
            let diff = diff_slot_summary(&tmp, &game);
            let _ = std::fs::remove_file(&tmp);
            diff
        })();
        let _ = tx.send(res);
    });
    rx
}

// ---------- tempo ----------

fn now_ft() -> u64 {
    let f = unsafe { windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime() };
    (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64
}

fn unix_of_ft(ft: u64) -> u64 {
    (ft / 10_000_000).saturating_sub(11_644_473_600)
}

/// Segundos Unix de um RFC 3339 UTC do Drive (`2026-11-28T14:03:22.123Z`); 0 se não lê.
fn unix_of_rfc(s: &str) -> u64 {
    let n = |a: usize, b: usize| s.get(a..b).and_then(|x| x.parse::<i64>().ok());
    let (Some(y), Some(mo), Some(d), Some(h), Some(mi), Some(se)) = (n(0, 4), n(5, 7), n(8, 10), n(11, 13), n(14, 16), n(17, 19)) else { return 0 };
    let days = crate::sys::copylist::days_from_civil(y, mo as u32, d as u32);
    (days * 86400 + h * 3600 + mi * 60 + se).max(0) as u64
}

/// FILETIME de um RFC 3339 UTC (para pôr no arquivo baixado a data que ele tem no Drive).
fn ft_of_rfc(s: &str) -> u64 {
    let ms = s.get(20..23).and_then(|x| x.parse::<u64>().ok()).unwrap_or(0);
    (unix_of_rfc(s) + 11_644_473_600) * 10_000_000 + ms * 10_000
}

fn set_mtime(p: &Path, ft: u64) {
    let t = std::time::UNIX_EPOCH + std::time::Duration::from_nanos(ft.saturating_sub(116_444_736_000_000_000) * 100);
    if let Ok(f) = std::fs::OpenOptions::new().write(true).open(p) {
        let _ = f.set_modified(t);
    }
}

/// Hora local para o nome do slot: `AAAA-MM-DD HH-MM-SS`.
fn local_stamp() -> String {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!("{:04}-{:02}-{:02} {:02}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

// ---------- slots ----------

#[derive(Clone, Debug, Default, PartialEq)]
struct Slot {
    id: String,
    name: String,
    pc: String,
    before: bool,
    /// RFC 3339 UTC: a hora em que foi feito (o envio põe no `modifiedTime`).
    at: String,
    size: u64,
    digest: String,
    /// Nome dado por ela (vazio: sem nome); fica na descrição do arquivo no Drive.
    label: String,
    /// Fixo: a rotação nunca manda para a lixeira e não conta nos N.
    pinned: bool,
}

/// Tamanho máximo do nome de um slot, em letras.
pub(crate) const LABEL_MAX: usize = 60;

fn slot_name(stamp: &str, pc: &str, before: bool) -> String {
    format!("{stamp} - {pc}{}.zip", if before { BEFORE } else { "" })
}

/// Lê `AAAA-MM-DD HH-MM-SS - PC[ (antes de restaurar)].zip`; outro arquivo na pasta não é slot.
fn parse_slot(r: &Remote) -> Option<Slot> {
    let stem = r.name.strip_suffix(".zip")?;
    let (stem, before) = match stem.strip_suffix(BEFORE) {
        Some(s) => (s, true),
        None => (stem, false),
    };
    let (stamp, pc) = stem.split_once(" - ")?;
    let b = stamp.as_bytes();
    let shape = b.len() == 19 && b.iter().enumerate().all(|(i, c)| if matches!(i, 4 | 7 | 13 | 16) { *c == b'-' } else if i == 10 { *c == b' ' } else { c.is_ascii_digit() });
    (shape && !r.dir && !pc.is_empty()).then(|| Slot { id: r.id.clone(), name: r.name.clone(), pc: pc.into(), before, at: r.modified.clone(), size: r.size, digest: r.digest.clone(), label: r.label.clone(), pinned: r.pinned })
}

/// O mais novo primeiro (pela hora UTC; empate pelo nome).
fn sort_slots(v: &mut [Slot]) {
    v.sort_by(|a, b| (&b.at, &b.name).cmp(&(&a.at, &a.name)));
}

/// `<pasta>\<stem>.zip`, ou ` (2)`, ` (3)`... quando o nome já existe (nunca grava por cima).
fn free_path(dir: &Path, stem: &str) -> PathBuf {
    (1..).map(|n| dir.join(if n == 1 { format!("{stem}.zip") } else { format!("{stem} ({n}).zip") })).find(|p| !p.exists()).unwrap()
}

/// Slots que saem (para a lixeira), já na ordem do mais novo: os comuns além de `keep`, e os "antes de
/// restaurar" além de `keep` deles. Os fixos ficam fora da conta e nunca saem.
fn prune(sorted: &[Slot], keep: u32) -> Vec<&Slot> {
    let keep = keep.max(1) as usize;
    let normal = sorted.iter().filter(|s| !s.before && !s.pinned).skip(keep);
    let before = sorted.iter().filter(|s| s.before && !s.pinned).skip(keep);
    normal.chain(before).collect()
}

#[derive(Debug, PartialEq)]
enum Decision<'a> {
    /// Nada a trazer.
    Ready,
    /// Traz este slot (o local não mudou desde a base, ou não há save aqui).
    Pull(&'a Slot),
    /// Progresso nos dois lados.
    Ask(&'a Slot),
}

/// Antes de abrir o jogo. Conta só slot comum de outro PC feito depois da base daqui (sem base: qualquer
/// slot, o mais novo); `cur` é o hash do save local agora (None: sem save neste PC).
fn decide<'a>(cur: Option<&str>, base: Option<&Base>, sorted: &'a [Slot], pc: &str) -> Decision<'a> {
    let news = sorted.iter().find(|s| !s.before && base.is_none_or(|b| !s.pc.eq_ignore_ascii_case(pc) && s.at > b.at));
    let Some(top) = news else { return Decision::Ready };
    match (cur, base) {
        (Some(c), _) if c == top.digest => Decision::Ready,
        (None, _) => Decision::Pull(top),
        (Some(c), Some(b)) if c == b.digest => Decision::Pull(top),
        _ => Decision::Ask(top),
    }
}

fn link_slot(s: &Slot, cur: Option<&str>) -> SaveSlot {
    SaveSlot {
        name: s.name.clone(),
        taken_at: unix_of_rfc(&s.at),
        pc: s.pc.clone(),
        size: s.size,
        before_restore: s.before,
        same_as_local: cur.is_some_and(|c| c == s.digest),
        label: (!s.label.is_empty()).then(|| s.label.clone()),
        pinned: s.pinned,
    }
}

// ---------- zip ----------

#[derive(Debug, Default, Serialize, Deserialize)]
struct Manifest {
    game: String,
    pc: String,
    taken_at: u64,
    digest: String,
    paths: Vec<String>,
    files: Vec<MFile>,
}

#[derive(Debug, Serialize, Deserialize)]
struct MFile {
    root: usize,
    rel: String,
    entry: String,
    size: u64,
    sha256: String,
    mtime: u64,
}

fn crc_table() -> &'static [u32; 256] {
    static T: OnceLock<[u32; 256]> = OnceLock::new();
    T.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, v) in t.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
            *v = c;
        }
        t
    })
}

/// CRC-32 do zip, continuando de `crc` (comece com 0).
fn crc32(crc: u32, data: &[u8]) -> u32 {
    let t = crc_table();
    !data.iter().fold(!crc, |c, &b| t[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8))
}

/// Pasta da entrada no zip a partir do caminho portável, sem letras que o Explorer recusa.
fn entry_dir(portable: &str) -> String {
    let p = portable.trim_end_matches(['\\', '/']);
    let p = match p.rsplit_once(['\\', '/']) {
        Some((head, last)) if last.contains(['*', '?']) || last.contains('.') => head,
        _ => p,
    };
    p.chars().map(|c| match c { '<' => '[', '>' => ']', ':' | '*' | '?' | '"' | '|' => '_', '\\' => '/', c => c }).collect()
}

struct ZipOut {
    f: std::io::BufWriter<std::fs::File>,
    at: u64,
    central: Vec<u8>,
    count: u16,
}

impl ZipOut {
    fn create(p: &Path) -> std::io::Result<ZipOut> {
        Ok(ZipOut { f: std::io::BufWriter::new(std::fs::File::create(p)?), at: 0, central: Vec::new(), count: 0 })
    }

    fn put(&mut self, b: &[u8]) -> std::io::Result<()> {
        self.at += b.len() as u64;
        self.f.write_all(b)
    }

    /// Uma entrada, comprimida em pedaços (RAM fixa, qualquer tamanho até 4 GB).
    fn add(&mut self, name: &str, src: &mut dyn Read) -> std::io::Result<()> {
        use miniz_oxide::deflate::core::{create_comp_flags_from_zip_params, CompressorOxide};
        use miniz_oxide::deflate::stream::deflate;
        use miniz_oxide::{MZFlush, MZStatus};
        let big = || std::io::Error::other("save grande demais para o zip (4 GB por arquivo)");
        let off = u32::try_from(self.at).map_err(|_| big())?;
        // Local: versão 20, bit 3 (tamanhos no descritor depois dos dados) e bit 11 (nome em UTF-8), deflate.
        let mut h = Vec::with_capacity(30 + name.len());
        h.extend_from_slice(&[0x50, 0x4b, 3, 4, 20, 0, 0x08, 0x08, 8, 0, 0, 0, 0x21, 0]);
        h.extend_from_slice(&[0; 12]);
        h.extend_from_slice(&(name.len() as u16).to_le_bytes());
        h.extend_from_slice(&[0, 0]);
        h.extend_from_slice(name.as_bytes());
        self.put(&h)?;
        let mut c = CompressorOxide::new(create_comp_flags_from_zip_params(6, -15, 0));
        let (mut inb, mut outb) = (vec![0u8; 256 << 10], vec![0u8; 256 << 10]);
        let (mut crc, mut usize_, mut csize) = (0u32, 0u64, 0u64);
        'all: loop {
            let n = src.read(&mut inb)?;
            crc = crc32(crc, &inb[..n]);
            usize_ += n as u64;
            let flush = if n == 0 { MZFlush::Finish } else { MZFlush::None };
            let mut pos = 0;
            loop {
                let r = deflate(&mut c, &inb[pos..n], &mut outb, flush);
                pos += r.bytes_consumed;
                csize += r.bytes_written as u64;
                self.put(&outb[..r.bytes_written])?;
                match r.status {
                    Ok(MZStatus::StreamEnd) => break 'all,
                    // No fim (Finish) até o StreamEnd; no meio, até comer a entrada e esvaziar a saída.
                    Ok(_) if n == 0 || pos < n || r.bytes_written == outb.len() => {}
                    Ok(_) => break,
                    Err(_) if n != 0 && pos >= n => break,
                    Err(_) => return Err(std::io::Error::other("deflate falhou")),
                }
            }
        }
        let (cs, us) = (u32::try_from(csize).map_err(|_| big())?, u32::try_from(usize_).map_err(|_| big())?);
        let mut d = vec![0x50, 0x4b, 7, 8];
        for v in [crc, cs, us] {
            d.extend_from_slice(&v.to_le_bytes());
        }
        self.put(&d)?;
        let cd = &mut self.central;
        cd.extend_from_slice(&[0x50, 0x4b, 1, 2, 20, 0, 20, 0, 0x08, 0x08, 8, 0, 0, 0, 0x21, 0]);
        for v in [crc, cs, us] {
            cd.extend_from_slice(&v.to_le_bytes());
        }
        cd.extend_from_slice(&(name.len() as u16).to_le_bytes());
        cd.extend_from_slice(&[0; 12]);
        cd.extend_from_slice(&off.to_le_bytes());
        cd.extend_from_slice(name.as_bytes());
        self.count = self.count.checked_add(1).ok_or_else(|| std::io::Error::other("arquivos demais para o zip"))?;
        Ok(())
    }

    fn finish(mut self) -> std::io::Result<u64> {
        let off = u32::try_from(self.at).map_err(|_| std::io::Error::other("zip grande demais"))?;
        let cd = std::mem::take(&mut self.central);
        self.put(&cd)?;
        let mut e = vec![0x50, 0x4b, 5, 6, 0, 0, 0, 0];
        e.extend_from_slice(&self.count.to_le_bytes());
        e.extend_from_slice(&self.count.to_le_bytes());
        e.extend_from_slice(&(cd.len() as u32).to_le_bytes());
        e.extend_from_slice(&off.to_le_bytes());
        e.extend_from_slice(&[0, 0]);
        self.put(&e)?;
        self.f.flush()?;
        Ok(self.at)
    }
}

struct ZipEntry {
    name: String,
    method: u16,
    crc: u32,
    csize: u64,
    size: u64,
    off: u64,
}

/// Entradas pelo diretório central (zip sem ZIP64, como o que `ZipOut` escreve).
fn zip_entries(f: &mut std::fs::File) -> std::io::Result<Vec<ZipEntry>> {
    let bad = || std::io::Error::other("zip estragado");
    let len = f.seek(SeekFrom::End(0))?;
    let tail = len.min(22 + 65_535);
    f.seek(SeekFrom::Start(len - tail))?;
    let mut b = vec![0u8; tail as usize];
    f.read_exact(&mut b)?;
    let e = (0..b.len().saturating_sub(21)).rev().find(|&i| b[i..i + 4] == [0x50, 0x4b, 5, 6]).ok_or_else(bad)?;
    let (count, size, off) = (u16_at(&b, e + 10) as usize, u32_at(&b, e + 12) as usize, u32_at(&b, e + 16) as u64);
    f.seek(SeekFrom::Start(off))?;
    let mut cd = vec![0u8; size];
    f.read_exact(&mut cd)?;
    let mut out = Vec::with_capacity(count);
    let mut i = 0;
    for _ in 0..count {
        if cd.len() < i + 46 || cd[i..i + 4] != [0x50, 0x4b, 1, 2] {
            return Err(bad());
        }
        let (n, x, c) = (u16_at(&cd, i + 28) as usize, u16_at(&cd, i + 30) as usize, u16_at(&cd, i + 32) as usize);
        let name = String::from_utf8_lossy(cd.get(i + 46..i + 46 + n).ok_or_else(bad)?).into_owned();
        out.push(ZipEntry { name, method: u16_at(&cd, i + 10), crc: u32_at(&cd, i + 16), csize: u32_at(&cd, i + 20) as u64, size: u32_at(&cd, i + 24) as u64, off: u32_at(&cd, i + 42) as u64 });
        i += 46 + n + x + c;
    }
    Ok(out)
}

/// Descomprime uma entrada para `out`, conferindo tamanho e CRC.
fn zip_read(f: &mut std::fs::File, e: &ZipEntry, out: &mut dyn Write) -> std::io::Result<()> {
    use miniz_oxide::inflate::stream::{inflate, InflateState};
    use miniz_oxide::{DataFormat, MZError, MZFlush, MZStatus};
    let bad = || std::io::Error::other(format!("zip estragado em {}", e.name));
    let mut h = [0u8; 30];
    f.seek(SeekFrom::Start(e.off))?;
    f.read_exact(&mut h)?;
    if h[..4] != [0x50, 0x4b, 3, 4] {
        return Err(bad());
    }
    f.seek(SeekFrom::Current(u16_at(&h, 26) as i64 + u16_at(&h, 28) as i64))?;
    let mut left = e.csize;
    let (mut inb, mut outb) = (vec![0u8; 256 << 10], vec![0u8; 256 << 10]);
    let (mut crc, mut got) = (0u32, 0u64);
    let mut st = InflateState::new_boxed(DataFormat::Raw);
    let mut emit = |b: &[u8], out: &mut dyn Write| -> std::io::Result<()> {
        crc = crc32(crc, b);
        got += b.len() as u64;
        out.write_all(b)
    };
    let mut ended = e.method == 0;
    while left > 0 {
        let want = left.min(inb.len() as u64) as usize;
        let n = f.read(&mut inb[..want])?;
        if n == 0 {
            return Err(bad());
        }
        left -= n as u64;
        if e.method == 0 {
            emit(&inb[..n], out)?;
            continue;
        }
        let mut pos = 0;
        loop {
            let r = inflate(&mut st, &inb[pos..n], &mut outb, MZFlush::None);
            pos += r.bytes_consumed;
            emit(&outb[..r.bytes_written], out)?;
            match r.status {
                Ok(MZStatus::StreamEnd) => {
                    ended = true;
                    break;
                }
                // Saída cheia: pode haver mais guardado; senão, quer mais entrada.
                Ok(_) if pos < n || r.bytes_written == outb.len() => {}
                Ok(_) => break,
                // Sem progresso possível: quer mais entrada.
                Err(MZError::Buf) if pos >= n => break,
                Err(_) => return Err(bad()),
            }
        }
        if ended {
            break;
        }
    }
    if !ended {
        return Err(bad());
    }
    if got != e.size || crc != e.crc {
        return Err(bad());
    }
    Ok(())
}

/// Sink de verificação que calcula SHA-256 e contagem de bytes em fluxo (sem guardar arquivo inteiro em RAM).
struct VerifySink {
    sha: crate::sys::Sha,
    bytes: u64,
}

impl Write for VerifySink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.sha.add(buf)?;
        self.bytes += buf.len() as u64;
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Verifica diretório central, manifesto, CRC-32 e SHA-256 de todas as entradas do `.zip` em memória/stream
/// ANTES de encostar na pasta real de saves do jogo.
fn verify_zip_integrity(zip: &Path) -> Res<(Manifest, Option<RegSnapshot>)> {
    let mut f = std::fs::File::open(zip).map_err(disk_err)?;
    let entries = zip_entries(&mut f).map_err(disk_err)?;
    let by_name: HashMap<&str, &ZipEntry> = entries.iter().map(|e| (e.name.as_str(), e)).collect();
    let man_entry = by_name.get(MANIFEST).ok_or((fail::FAILED, "o slot não tem prisma-slot.json".to_string()))?;
    let mut mb = Vec::new();
    zip_read(&mut f, man_entry, &mut mb).map_err(disk_err)?;
    let m: Manifest = serde_json::from_slice(&mb).map_err(disk_err)?;

    for mf in &m.files {
        if !safe_rel_path(&mf.rel) {
            return Err((fail::INVALID, format!("caminho relativo inválido no manifesto do slot: {}", mf.rel)));
        }
        let ze = by_name.get(mf.entry.as_str()).ok_or((fail::FAILED, format!("falta {} no zip", mf.entry)))?;
        let mut sink = VerifySink { sha: crate::sys::Sha::new().map_err(disk_err)?, bytes: 0 };
        zip_read(&mut f, ze, &mut sink).map_err(disk_err)?;
        if sink.bytes != mf.size {
            return Err((fail::FAILED, format!("tamanho divergente em {} no zip", mf.entry)));
        }
        if !mf.sha256.is_empty() {
            let got = hex(&sink.sha.finish().map_err(disk_err)?);
            if !got.eq_ignore_ascii_case(&mf.sha256) {
                return Err((fail::FAILED, format!("SHA-256 inválido em {} no zip", mf.entry)));
            }
        }
    }

    let reg = if let Some(re) = by_name.get(REG_ENTRY) {
        let mut rb = Vec::new();
        zip_read(&mut f, re, &mut rb).map_err(disk_err)?;
        let snap: RegSnapshot = serde_json::from_slice(&rb).map_err(disk_err)?;
        validate_reg_snapshot(&snap)?;
        Some(snap)
    } else {
        None
    };

    Ok((m, reg))
}

// ---------- Saves ----------

impl Saves {
    pub fn new(dir: PathBuf, top: &[&str], pc: &str) -> Saves {
        let cfg = std::fs::read(dir.join("config.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Saves { dir, top: top.iter().map(|s| s.to_string()).collect(), pc: pc.into(), cfg: Mutex::new(cfg) }
    }

    fn pc_in(c: &Config, fallback: &str) -> String {
        if c.pc.is_empty() { fallback.into() } else { c.pc.clone() }
    }

    fn pc(&self) -> String {
        Self::pc_in(&self.cfg.lock().unwrap(), &self.pc)
    }

    fn save_cfg(&self) {
        let _ = std::fs::create_dir_all(&self.dir);
        // Preso até a troca do arquivo: a tela, o pipe e a thread "saves" gravam pelo mesmo .tmp.
        let cfg = self.cfg.lock().unwrap();
        let text = serde_json::to_vec_pretty(&*cfg).unwrap_or_default();
        let tmp = self.dir.join("config.json.tmp");
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, self.dir.join("config.json"));
        }
    }

    /// Guarda a descrição do jogo que o launcher mandou (a página e a restauração pelo Prisma usam depois).
    fn remember(&self, g: &SaveGame) {
        self.cfg.lock().unwrap().games.entry(g.name.clone()).or_default().game = g.clone();
        self.save_cfg();
    }

    fn set_base(&self, name: &str, digest: Option<String>) {
        if let Some(c) = self.cfg.lock().unwrap().games.get_mut(name) {
            c.base = digest.map(|digest| Base { digest, at: rfc3339(now_ft()) });
        }
        self.save_cfg();
    }

    /// O save de agora está no Drive: vira a base e o último backup.
    fn backed(&self, name: &str, digest: String) {
        if let Some(c) = self.cfg.lock().unwrap().games.get_mut(name) {
            c.last = rfc3339(now_ft());
        }
        self.set_base(name, Some(digest));
    }

    fn base(&self, name: &str) -> Option<Base> {
        self.cfg.lock().unwrap().games.get(name).and_then(|c| c.base.clone())
    }

    fn keep(&self, name: &str) -> u32 {
        let c = self.cfg.lock().unwrap();
        c.games.get(name).and_then(|g| g.keep).filter(|&k| k > 0).unwrap_or(c.keep)
    }

    /// Modo da Steam valendo para o jogo; fora da Steam, sempre `LauncherOnly`.
    fn mode(&self, g: &SaveGame) -> SteamMode {
        if g.steam_appid == 0 {
            return SteamMode::LauncherOnly;
        }
        let c = self.cfg.lock().unwrap();
        c.games.get(&g.name).and_then(|e| e.steam_mode).unwrap_or(c.steam_mode)
    }

    fn set_steam_off(&self, name: &str, off: bool) {
        if let Some(c) = self.cfg.lock().unwrap().games.get_mut(name) {
            c.steam_off = off;
        }
        self.save_cfg();
    }

    /// A nuvem da Steam do jogo deve estar desligada: backup ligado no modo `LauncherOnly`.
    fn want_off(&self, g: &SaveGame) -> bool {
        g.steam_appid != 0 && self.cfg.lock().unwrap().games.get(&g.name).is_some_and(|c| c.on) && self.mode(g) == SteamMode::LauncherOnly
    }

    /// Põe a nuvem da Steam do jogo como `want_off` pede.
    fn align_steam(&self, g: &SaveGame) -> Res<()> {
        if g.steam_appid == 0 {
            return Ok(());
        }
        let off = self.want_off(g);
        if self.cfg.lock().unwrap().games.get(&g.name).is_some_and(|c| c.steam_off) != off {
            steam_cloud(g.steam_appid, !off)?;
            self.set_steam_off(&g.name, off);
        }
        Ok(())
    }

    /// Com a Steam fechada, acerta a nuvem dos jogos fora de `want_off`: religa a desligada por uma restauração
    /// ou por um backup desligado, e refaz o que falhou com a Steam aberta.
    fn relink(&self) {
        let games: Vec<SaveGame> = self.cfg.lock().unwrap().games.values().filter(|c| c.game.steam_appid != 0).map(|c| c.game.clone()).collect();
        let off = |g: &SaveGame| self.cfg.lock().unwrap().games.get(&g.name).is_some_and(|c| c.steam_off);
        let pending: Vec<&SaveGame> = games.iter().filter(|g| off(g) != self.want_off(g)).collect();
        if pending.is_empty() || crate::sys::procs::running_exes().contains("steam.exe") {
            return;
        }
        for g in pending {
            if let Err((_, e)) = self.align_steam(g) {
                crate::config::log(&format!("saves: religar a nuvem da Steam de {}: {e}", g.name));
            }
        }
    }

    /// Id da pasta `top/.../path` no Drive. `create`: cria o que falta; sem ele, None se não existe.
    fn folder(&self, pv: &dyn Provider, path: &[&str], create: bool) -> Res<Option<String>> {
        let mut id = pv.root().to_string();
        for name in self.top.iter().map(String::as_str).chain(path.iter().copied()) {
            id = if create {
                pv.mkdir(&id, name).map_err(drive_err)?
            } else {
                match pv.list(&id).map_err(drive_err)?.into_iter().find(|r| r.dir && r.name == name) {
                    Some(r) => r.id,
                    None => return Ok(None),
                }
            };
        }
        Ok(Some(id))
    }

    fn slots(&self, pv: &dyn Provider, folder: &str) -> Res<Vec<Slot>> {
        let mut v: Vec<Slot> = pv.list(folder).map_err(drive_err)?.iter().filter_map(parse_slot).collect();
        sort_slots(&mut v);
        Ok(v)
    }

    /// Escreve o zip do save num arquivo temporário e envia como slot (incluindo `_prisma_registry.json` se houver chaves HKCU).
    fn make_slot(&self, pv: &dyn Provider, folder: &str, g: &SaveGame, files: &[LocalFile], reg: &RegSnapshot, digest: &str, before: bool) -> Res<Slot> {
        let pc = self.pc();
        let ft = now_ft();
        let name = slot_name(&local_stamp(), &pc, before);
        let mut seen = HashMap::new();
        let mfiles: Vec<MFile> = files
            .iter()
            .map(|f| {
                let dir = entry_dir(&g.paths[f.root]);
                // Dois caminhos com a mesma pasta de entrada: o segundo ganha o número.
                let n = seen.entry(dir.clone()).or_insert(f.root);
                let dir = if *n == f.root { dir } else { format!("{dir} ({})", f.root + 1) };
                MFile { root: f.root, rel: f.rel.clone(), entry: format!("{dir}/{}", f.rel.replace('\\', "/")), size: f.size, sha256: f.sha.clone(), mtime: f.mtime }
            })
            .collect();
        let m = Manifest { game: g.name.clone(), pc: pc.clone(), taken_at: unix_of_ft(ft), digest: digest.into(), paths: g.paths.clone(), files: mfiles };
        let _ = std::fs::create_dir_all(self.dir.join("tmp"));
        let tmp = self.dir.join("tmp").join(format!("{}.zip", &digest[..16]));
        let write = || -> std::io::Result<u64> {
            let mut z = ZipOut::create(&tmp)?;
            z.add(MANIFEST, &mut serde_json::to_vec_pretty(&m).unwrap_or_default().as_slice())?;
            if !reg.roots.is_empty() {
                z.add(REG_ENTRY, &mut serde_json::to_vec_pretty(reg).unwrap_or_default().as_slice())?;
            }
            for (f, mf) in files.iter().zip(&m.files) {
                let mut src = std::fs::OpenOptions::new().read(true).share_mode(7).open(&f.abs)?;
                z.add(&mf.entry, &mut src)?;
            }
            z.finish()
        };
        use std::os::windows::fs::OpenOptionsExt;
        let size = write().map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            disk_err(e)
        })?;
        let up = Up { path: &tmp, name: &name, parent: folder, id: None, size, mtime: ft, digest: Some(digest) };
        let res = pv.upload(&up, &Ctl { sent: &|_| {}, hold: &|| {} });
        let _ = std::fs::remove_file(&tmp);
        let (r, _) = res.map_err(drive_err)?;
        Ok(Slot { id: r.id, name, pc, before, at: rfc3339(ft), size, digest: digest.into(), ..Default::default() })
    }

    /// Manda para a lixeira o que passou do limite, um arquivo por vez.
    fn trim(&self, pv: &dyn Provider, sorted: &[Slot], keep: u32) {
        for s in prune(sorted, keep) {
            if let Err(e) = pv.trash(&s.id) {
                crate::config::log(&format!("saves: lixeira de {}: {e}", s.name));
            }
        }
    }

    /// Lê o N do Drive para a config deste PC. Devolve a pasta do topo, o arquivo (se existe) e o lido; sem
    /// arquivo, o que este PC tem.
    fn pull_keep(&self, pv: &dyn Provider) -> Res<(String, Option<String>, Shared)> {
        let top = self.folder(pv, &[], true)?.unwrap_or_default();
        let Some(r) = pv.list(&top).map_err(drive_err)?.into_iter().find(|r| !r.dir && r.name == SHARED) else {
            return Ok((top, None, Shared::of(&self.cfg.lock().unwrap())));
        };
        let _ = std::fs::create_dir_all(self.dir.join("tmp"));
        let tmp = self.dir.join("tmp").join(SHARED);
        pv.download(&r.id, &tmp).map_err(drive_err)?;
        let sh: Option<Shared> = std::fs::read(&tmp).ok().and_then(|b| serde_json::from_slice(&b).ok());
        let _ = std::fs::remove_file(&tmp);
        // Ilegível (editado à mão, formato de um Prisma mais novo): erro, nunca "tudo volta ao geral".
        let sh = sh.ok_or((fail::FAILED, format!("{SHARED} ilegível no Drive")))?;
        sh.apply(&mut self.cfg.lock().unwrap());
        self.save_cfg();
        Ok((top, Some(r.id), sh))
    }

    /// Muda o N no Drive: lê, muda só o pedido (outro PC pode ter mudado outro jogo) e envia.
    fn push_keep(&self, pv: &dyn Provider, game: Option<&str>, keep: Option<u32>) -> Res<()> {
        let (top, id, mut sh) = self.pull_keep(pv)?;
        sh.set(game, keep);
        let tmp = self.dir.join("tmp").join(SHARED);
        let _ = std::fs::create_dir_all(self.dir.join("tmp"));
        std::fs::write(&tmp, serde_json::to_vec_pretty(&sh).unwrap_or_default()).map_err(disk_err)?;
        let size = std::fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
        let up = Up { path: &tmp, name: SHARED, parent: &top, id: id.as_deref(), size, mtime: now_ft(), digest: None };
        let res = pv.upload(&up, &Ctl { sent: &|_| {}, hold: &|| {} });
        let _ = std::fs::remove_file(&tmp);
        res.map_err(drive_err)?;
        {
            let mut c = self.cfg.lock().unwrap();
            match game {
                None => {
                    if c.pending_keep == keep {
                        c.pending_keep = None;
                    }
                }
                Some(n) => {
                    if let Some(g) = c.games.get_mut(n) {
                        if g.pending_keep == keep {
                            g.pending_keep = None;
                        }
                    }
                }
            }
            sh.apply(&mut c);
        }
        self.save_cfg();
        Ok(())
    }

    /// Persiste imediatamente a escolha local de `keep` antes mesmo do debounce de 700 ms da UI.
    fn record_pending_keep(&self, game: Option<&str>, value: u32) {
        {
            let mut c = self.cfg.lock().unwrap();
            match game {
                None => {
                    let k = value.clamp(1, 1000);
                    c.keep = k;
                    c.pending_keep = Some(k);
                }
                Some(n) => {
                    let e = c.games.entry(n.to_string()).or_default();
                    let k = (value > 0).then_some(value.min(1000));
                    e.keep = k;
                    e.pending_keep = Some(value.min(1000));
                }
            }
        }
        self.save_cfg();
    }

    /// Lista todos os `pending_keep` ainda não enviados ao Drive (geral + por jogo).
    fn pending_keeps(&self) -> Vec<(Option<String>, u32)> {
        let c = self.cfg.lock().unwrap();
        let mut out = Vec::new();
        if let Some(k) = c.pending_keep.filter(|&k| k > 0) {
            out.push((None, k));
        }
        for (name, g) in &c.games {
            if let Some(k) = g.pending_keep {
                out.push((Some(name.clone()), k));
            }
        }
        out
    }

    /// N do jogo lido do Drive antes de aparar; sem Drive, vale o último lido.
    fn keep_now(&self, pv: &dyn Provider, name: &str) -> u32 {
        if let Err((_, e)) = self.pull_keep(pv) {
            crate::config::log(&format!("saves: ler o N do Drive: {e}"));
        }
        self.keep(name)
    }

    /// Fim da sessão: slot novo, se o save mudou desde o último slot.
    pub fn backup_game(&self, pv: &dyn Provider, g: &SaveGame) -> Res<Option<SaveSlot>> {
        self.remember(g);
        let files = gather(g)?;
        let reg = gather_registry(g);
        let cur = digest_with_reg(&files, &reg).ok_or((fail::NOT_FOUND, "nenhum arquivo de save achado neste PC".to_string()))?;
        let folder = self.folder(pv, &[PC_DIR, &g.name], true)?.unwrap_or_default();
        let mut slots = self.slots(pv, &folder)?;
        if slots.iter().find(|s| !s.before).is_some_and(|s| s.digest == cur) {
            self.backed(&g.name, cur);
            return Ok(None);
        }
        let s = self.make_slot(pv, &folder, g, &files, &reg, &cur, false)?;
        self.backed(&g.name, cur.clone());
        slots.insert(0, s.clone());
        self.trim(pv, &slots, self.keep_now(pv, &g.name));
        Ok(Some(link_slot(&s, Some(&cur))))
    }

    /// Envia um pacote `.zip` já pronto sem recompactar e sem limite de 4 GB (`backup.pack`).
    pub fn backup_pack(&self, pv: &dyn Provider, slug: &str, kind: &str, pack_path: &str, digest_blake3: &str) -> Res<Option<SaveSlot>> {
        let path = Path::new(pack_path);
        if slug.trim().is_empty() || kind.trim().is_empty() || digest_blake3.trim().is_empty() || !path.is_file() {
            return Err((fail::INVALID, format!("pacote inválido: {pack_path}")));
        }
        let size = std::fs::metadata(path).map_err(disk_err)?.len();
        if size == 0 {
            return Err((fail::INVALID, format!("pacote vazio: {pack_path}")));
        }
        let ft = now_ft();
        let game_name = format!("GameTranslation - {slug} ({kind})");
        // Não grava `paths` no saves/config.json: evita re-hash e re-zip (>4 GB) do próprio `.zip` pela aba Saves.
        self.remember(&SaveGame { name: game_name.clone(), paths: Vec::new(), install_dir: String::new(), steam_appid: 0 });
        let folder = self.folder(pv, &[PC_DIR, &game_name], true)?.unwrap_or_default();
        let mut slots = self.slots(pv, &folder)?;
        if slots.iter().find(|s| !s.before).is_some_and(|s| s.digest == digest_blake3) {
            self.backed(&game_name, digest_blake3.into());
            return Ok(None);
        }
        let pc = self.pc();
        let name = slot_name(&local_stamp(), &pc, false);
        let up = Up { path, name: &name, parent: &folder, id: None, size, mtime: ft, digest: Some(digest_blake3) };
        let (r, _) = pv.upload(&up, &Ctl { sent: &|_| {}, hold: &|| {} }).map_err(drive_err)?;
        let s = Slot { id: r.id, name, pc, before: false, at: rfc3339(ft), size, digest: digest_blake3.into(), ..Default::default() };
        self.backed(&game_name, digest_blake3.into());
        slots.insert(0, s.clone());
        self.trim(pv, &slots, self.keep_now(pv, &game_name));
        Ok(Some(link_slot(&s, Some(digest_blake3))))
    }

    pub fn list_slots(&self, pv: &dyn Provider, name: &str) -> Res<Vec<SaveSlot>> {
        let Some(folder) = self.folder(pv, &[PC_DIR, name], false)? else { return Ok(Vec::new()) };
        // A tela do jogo abre com o N que outro PC possa ter mudado (o `SaveConfig` responde com o lido).
        let _ = self.keep_now(pv, name);
        let g = self.cfg.lock().unwrap().games.get(name).map(|c| c.game.clone());
        let cur = g.and_then(|g| {
            let f = gather(&g).ok()?;
            let r = gather_registry(&g);
            digest_with_reg(&f, &r)
        });
        Ok(self.slots(pv, &folder)?.iter().map(|s| link_slot(s, cur.as_deref())).collect())
    }

    /// Pastas de jogos de PC e emuladores existentes no Drive (todos os PCs que usam esta conta).
    pub fn list_games(&self, pv: &dyn Provider) -> Res<(Vec<String>, Vec<String>)> {
        let Some(top) = self.folder(pv, &[], false)? else { return Ok((Vec::new(), Vec::new())) };
        let roots = pv.list(&top).map_err(drive_err)?;
        let children = |sub: &str| -> Res<Vec<String>> {
            let Some(dir) = roots.iter().find(|r| r.dir && r.name == sub) else { return Ok(Vec::new()) };
            let mut names: Vec<String> = pv.list(&dir.id).map_err(drive_err)?.into_iter().filter(|r| r.dir).map(|r| r.name).collect();
            names.sort_by_key(|n| n.to_lowercase());
            names.dedup();
            Ok(names)
        };
        Ok((children(PC_DIR)?, children(EMU_DIR)?))
    }

    /// Dá nome (`Some("")` apaga) ou fixa um slot; fica no Drive, vale em todos os PCs. Devolve o slot.
    pub fn edit_slot(&self, pv: &dyn Provider, name: &str, slot: &str, label: Option<&str>, pinned: Option<bool>) -> Res<SaveSlot> {
        let label = label.map(str::trim);
        if label.is_some_and(|l| l.chars().count() > LABEL_MAX) {
            return Err((fail::INVALID, format!("nome com mais de {LABEL_MAX} letras")));
        }
        let folder = self.folder(pv, &[PC_DIR, name], false)?.ok_or((fail::NOT_FOUND, "o jogo não tem slots no Drive".to_string()))?;
        let mut s = self.slots(pv, &folder)?.into_iter().find(|s| s.name == slot).ok_or((fail::NOT_FOUND, format!("slot {slot} não está no Drive")))?;
        if let Some(l) = label {
            s.label = l.into();
        }
        if let Some(p) = pinned {
            s.pinned = p;
        }
        pv.mark(&s.id, &s.at, &s.label, s.pinned).map_err(drive_err)?;
        let g = self.cfg.lock().unwrap().games.get(name).map(|c| c.game.clone());
        let cur = g.and_then(|g| {
            let f = gather(&g).ok()?;
            let r = gather_registry(&g);
            digest_with_reg(&f, &r)
        });
        Ok(link_slot(&s, cur.as_deref()))
    }

    /// Baixa o .zip do slot para a pasta `dest`, como `<jogo> - <slot>.zip`. Devolve o caminho do arquivo.
    pub fn download_slot(&self, pv: &dyn Provider, name: &str, slot: &str, dest: &str) -> Res<String> {
        let dir = Path::new(dest);
        if !dir.is_absolute() || !dir.is_dir() {
            return Err((fail::INVALID, format!("pasta {dest} não existe")));
        }
        let folder = self.folder(pv, &[PC_DIR, name], false)?.ok_or((fail::NOT_FOUND, "o jogo não tem slots no Drive".to_string()))?;
        let s = self.slots(pv, &folder)?.into_iter().find(|s| s.name == slot).ok_or((fail::NOT_FOUND, format!("slot {slot} não está no Drive")))?;
        let clean = crate::sys::eq::clean_name;
        let path = free_path(dir, &format!("{} - {}", clean(name), clean(s.name.trim_end_matches(".zip"))));
        pv.download(&s.id, &path).map_err(|e| if e.starts_with("gravação") { disk_err(e) } else { drive_err(e) })?;
        Ok(path.display().to_string())
    }

    /// Põe o slot no lugar do save. Antes, o estado atual vira um slot "antes de restaurar" (se já não existe
    /// um slot igual). Devolve esse slot.
    /// Modo `Together`: antes desliga a nuvem da Steam do jogo (senão ela traz o save dela de volta); `relink`
    /// a religa quando a Steam fechar, e aí ela vê o restaurado como o mais novo.
    /// Devolve também o que a nuvem da Steam vai trazer de volta (`steam_back`).
    pub fn restore_game(&self, pv: &dyn Provider, g: &SaveGame, slot: &str) -> Res<(Option<SaveSlot>, Vec<String>)> {
        self.remember(g);
        let folder = self.folder(pv, &[PC_DIR, &g.name], false)?.ok_or((fail::NOT_FOUND, "o jogo não tem slots no Drive".to_string()))?;
        let mut slots = self.slots(pv, &folder)?;
        let target = slots.iter().find(|s| s.name == slot).cloned().ok_or((fail::NOT_FOUND, format!("slot {slot} não está no Drive")))?;
        if g.steam_appid != 0 && self.mode(g) == SteamMode::Together && !self.cfg.lock().unwrap().games.get(&g.name).is_some_and(|c| c.steam_off) {
            steam_cloud(g.steam_appid, false)?;
            self.set_steam_off(&g.name, true);
        }
        let (before, gone) = self.restore_from(pv, &folder, g, &target, &mut slots)?;
        let back = if g.steam_appid != 0 && self.mode(g) == SteamMode::Together { steam_back(g.steam_appid, &gone) } else { Vec::new() };
        Ok((before, back))
    }

    /// Devolve o slot "antes de restaurar" e os arquivos daqui que o slot não tem (foram para a Lixeira).
    fn restore_from(&self, pv: &dyn Provider, folder: &str, g: &SaveGame, target: &Slot, slots: &mut Vec<Slot>) -> Res<(Option<SaveSlot>, Vec<LocalFile>)> {
        let files = gather(g)?;
        let reg = gather_registry(g);
        let cur = digest_with_reg(&files, &reg);
        if cur.as_deref() == Some(target.digest.as_str()) {
            self.set_base(&g.name, cur);
            return Ok((None, Vec::new()));
        }
        let mut before = None;
        if let Some(c) = &cur {
            if !slots.iter().any(|s| &s.digest == c) {
                let s = self.make_slot(pv, folder, g, &files, &reg, c, true)?;
                slots.insert(0, s.clone());
                before = Some(link_slot(&s, None));
            }
        }
        let _ = std::fs::create_dir_all(self.dir.join("tmp"));
        let tmp = self.dir.join("tmp").join("restaurar.zip");
        pv.download(&target.id, &tmp).map_err(drive_err)?;
        if before.is_some() {
            // Depois do download e sem o alvo: um N menor não manda para a lixeira o slot que está voltando.
            let rest: Vec<Slot> = slots.iter().filter(|s| s.id != target.id).cloned().collect();
            self.trim(pv, &rest, self.keep_now(pv, &g.name));
        }
        let r = self.apply(&tmp, g, &files);
        let _ = std::fs::remove_file(&tmp);
        let (d, gone) = r?;
        self.set_base(&g.name, Some(d));
        Ok((before, gone))
    }

    /// Verifica 100% da integridade (diretório central + CRC32 + SHA-256) ANTES de tocar na pasta real,
    /// extrai o zip ao lado de cada pasta (`.prisma-novo`), troca atomicamente e restaura eventuais chaves HKCU.
    fn apply(&self, zip: &Path, g: &SaveGame, old: &[LocalFile]) -> Res<(String, Vec<LocalFile>)> {
        let (m, reg_snap) = verify_zip_integrity(zip)?;
        let mut f = std::fs::File::open(zip).map_err(disk_err)?;
        let entries = zip_entries(&mut f).map_err(disk_err)?;
        // O caminho vem do slot; o jogo atual resolve neste PC (`<path-to-game>` daqui).
        let here = SaveGame { paths: m.paths.clone(), ..g.clone() };
        let mut spots = Vec::new();
        for (i, p) in m.paths.iter().enumerate() {
            if allowed_hkcu_path(p).is_some() || !m.files.iter().any(|x| x.root == i) {
                continue;
            }
            let s = spot(p, &here).ok_or((fail::NOT_FOUND, format!("o caminho {p} não existe neste PC (abra o jogo uma vez)")))?;
            spots.push((i, s));
        }
        let gone: Vec<LocalFile> = old.iter().filter(|o| spots.iter().any(|(i, _)| *i == o.root) && !m.files.iter().any(|x| x.root == o.root && x.rel.eq_ignore_ascii_case(&o.rel))).cloned().collect();
        let by_name: HashMap<&str, &ZipEntry> = entries.iter().map(|e| (e.name.as_str(), e)).collect();
        let mut staged: Vec<(usize, PathBuf)> = Vec::new();
        let undo = |staged: &[(usize, PathBuf)]| {
            for (_, d) in staged {
                let _ = std::fs::remove_dir_all(d);
            }
        };
        for (i, s) in &spots {
            let stage = PathBuf::from(format!("{}.prisma-novo-{i}", s.dir().display()));
            let _ = std::fs::remove_dir_all(&stage);
            staged.push((*i, stage.clone()));
            for mf in m.files.iter().filter(|x| x.root == *i) {
                let e = by_name.get(mf.entry.as_str()).ok_or((fail::FAILED, format!("falta {} no zip", mf.entry)));
                let res = e.and_then(|e| {
                    let dst = stage.join(&mf.rel);
                    let _ = std::fs::create_dir_all(dst.parent().unwrap_or(&stage));
                    let mut out = std::fs::File::create(&dst).map_err(disk_err)?;
                    zip_read(&mut f, e, &mut out).map_err(disk_err)?;
                    drop(out);
                    set_mtime(&dst, mf.mtime);
                    Ok(())
                });
                if let Err(e) = res {
                    undo(&staged);
                    return Err(e);
                }
            }
        }
        // Tudo extraído: troca. Pasta inteira por rename; arquivo e padrão, um por um.
        for ((_, stage), (i, s)) in staged.iter().zip(&spots) {
            match s {
                Spot::Dir(d) => {
                    let old_dir = PathBuf::from(format!("{}.prisma-velho", d.display()));
                    if d.exists() {
                        let _ = std::fs::remove_dir_all(&old_dir);
                        if let Err(e) = std::fs::rename(d, &old_dir) {
                            undo(&staged);
                            return Err((fail::FAILED, format!("não deu para trocar {} (o jogo está aberto?): {e}", d.display())));
                        }
                    } else if let Some(p) = d.parent() {
                        let _ = std::fs::create_dir_all(p);
                    }
                    if let Err(e) = std::fs::rename(stage, d) {
                        let _ = std::fs::rename(&old_dir, d);
                        undo(&staged);
                        return Err(disk_err(e));
                    }
                    if old_dir.exists() && !crate::sys::uninstall::to_recycle(&old_dir.display().to_string()) {
                        let _ = std::fs::remove_dir_all(&old_dir);
                    }
                }
                Spot::File(dir, _) | Spot::Pattern(dir, _) => {
                    let _ = std::fs::create_dir_all(dir);
                    let mine: Vec<&MFile> = m.files.iter().filter(|x| x.root == *i).collect();
                    // Arquivo do padrão que existe aqui e não está no slot: Lixeira.
                    for o in gone.iter().filter(|o| o.root == *i) {
                        crate::sys::uninstall::to_recycle(&o.abs.display().to_string());
                    }
                    for x in mine {
                        std::fs::rename(stage.join(&x.rel), dir.join(&x.rel)).map_err(|e| (fail::FAILED, format!("não deu para trocar {} (o jogo está aberto?): {e}", x.rel)))?;
                    }
                    let _ = std::fs::remove_dir_all(stage);
                }
            }
        }
        if let Some(snap) = reg_snap {
            restore_registry(&snap)?;
        }
        Ok((m.digest, gone))
    }

    /// Antes de abrir o jogo.
    pub fn sync_game(&self, pv: &dyn Provider, g: &SaveGame) -> Res<SaveState> {
        self.remember(g);
        let done = done_state;
        if self.mode(g) == SteamMode::Together {
            // A Steam sincroniza; o Prisma nunca troca o save local sozinho.
            return Ok(done(None));
        }
        let Some(folder) = self.folder(pv, &[PC_DIR, &g.name], false)? else { return Ok(done(None)) };
        let mut slots = self.slots(pv, &folder)?;
        let files = gather(g)?;
        let reg = gather_registry(g);
        let cur = digest_with_reg(&files, &reg);
        let base = self.base(&g.name);
        let pc = self.pc();
        match decide(cur.as_deref(), base.as_ref(), &slots, &pc) {
            Decision::Ready => {
                // Já igual ao mais novo: a base passa a ser ele.
                if cur.is_some() && slots.iter().find(|s| !s.before).is_some_and(|s| Some(&s.digest) == cur.as_ref()) {
                    self.set_base(&g.name, cur);
                }
                Ok(done(None))
            }
            Decision::Pull(s) => {
                let s = s.clone();
                self.restore_from(pv, &folder, g, &s, &mut slots)?;
                Ok(done(Some(link_slot(&s, Some(&s.digest)))))
            }
            Decision::Ask(s) => Ok(SaveState::Ask { local_changed: files.iter().map(|f| unix_of_ft(f.mtime)).max().unwrap_or(0), slot: link_slot(s, cur.as_deref()) }),
        }
    }

    // ---------- emuladores ----------

    fn emu_dirs(e: &SaveEmulator) -> [(&'static str, &str); 2] {
        [("saves", e.saves.as_str()), ("states", e.states.as_str())]
    }

    /// Arquivos (não pastas) sob `id`, com o caminho relativo (`\`).
    fn walk(pv: &dyn Provider, id: &str, rel: &str, out: &mut Vec<(String, Remote)>) -> Res<()> {
        for r in pv.list(id).map_err(drive_err)? {
            let path = if rel.is_empty() { r.name.clone() } else { format!("{rel}\\{}", r.name) };
            if r.dir {
                Self::walk(pv, &r.id, &path, out)?;
            } else {
                out.push((path, r));
            }
        }
        Ok(())
    }

    /// Sobe (`up`) ou desce os arquivos do emulador que mudaram de um lado, pela data (o envio põe no Drive a
    /// data do arquivo, então igual = mesmo arquivo). Devolve (arquivos, save states, quem subiu os states por
    /// último).
    pub fn emu_sync(&self, pv: &dyn Provider, e: &SaveEmulator, up: bool) -> Res<(u32, u32, Option<StateFrom>)> {
        {
            let mut c = self.cfg.lock().unwrap();
            c.emus.entry(e.name.clone()).or_default().emu = e.clone();
        }
        self.save_cfg();
        let (mut files, mut states) = (0u32, 0u32);
        // Um envio que falha no meio ainda grava o dono dos states que já subiram.
        let moved = (|| -> Res<()> {
            for (kind, local) in Self::emu_dirs(e) {
                if local.is_empty() {
                    continue;
                }
                let local = local.replace('/', "\\");
                let root = Path::new(&local);
                let disk = super::scan::scan(root, &|_| false).unwrap_or_default();
                let Some(base) = self.folder(pv, &[EMU_DIR, &e.name, kind], up)? else { continue };
                let mut remote = Vec::new();
                Self::walk(pv, &base, "", &mut remote)?;
                let names: HashMap<String, String> = remote.iter().map(|(k, _)| (k.to_lowercase(), k.clone())).collect();
                let remote: HashMap<String, Remote> = remote.into_iter().map(|(k, r)| (k.to_lowercase(), r)).collect();
                let moves = emu_plan(&disk, &remote, up);
                let mut dirs: HashMap<String, String> = HashMap::new();
                for (rel, r) in moves {
                    // Arquivo que só existe no Drive desce com o nome de lá (a chave do plano está em minúsculas).
                    let rel = if up { rel } else { names.get(&rel).cloned().unwrap_or(rel) };
                    let abs = root.join(&rel);
                    if up {
                        let (dir, name) = rel.rsplit_once('\\').map_or(("", rel.as_str()), |(d, n)| (d, n));
                        let parent = match dirs.get(dir) {
                            Some(p) => p.clone(),
                            None => {
                                let mut id = base.clone();
                                for part in dir.split('\\').filter(|p| !p.is_empty()) {
                                    id = pv.mkdir(&id, part).map_err(drive_err)?;
                                }
                                dirs.insert(dir.to_string(), id.clone());
                                id
                            }
                        };
                        let Some((size, mtime)) = super::scan::stat(&abs) else { continue };
                        let upf = Up { path: &abs, name, parent: &parent, id: r.map(|r| r.id.as_str()), size, mtime, digest: None };
                        pv.upload(&upf, &Ctl { sent: &|_| {}, hold: &|| {} }).map_err(drive_err)?;
                    } else {
                        let r = r.ok_or((fail::FAILED, "descida sem arquivo no Drive".to_string()))?;
                        let _ = std::fs::create_dir_all(abs.parent().unwrap_or(root));
                        let tmp = PathBuf::from(format!("{}.prisma-baixando", abs.display()));
                        pv.download(&r.id, &tmp).map_err(drive_err)?;
                        if abs.exists() && !crate::sys::uninstall::to_recycle(&abs.display().to_string()) {
                            let _ = std::fs::remove_file(&tmp);
                            return Err((fail::FAILED, format!("não deu para trocar {rel}")));
                        }
                        std::fs::rename(&tmp, &abs).map_err(disk_err)?;
                        set_mtime(&abs, ft_of_rfc(&r.modified));
                    }
                    files += 1;
                    states += (kind == "states") as u32;
                }
            }
            Ok(())
        })();
        // Só aviso: falha aqui não desfaz o que já subiu ou desceu.
        let from = (up && states > 0).then(|| StateFrom { pc: self.pc(), version: e.version.clone() });
        let from = self.state_from(pv, &e.name, from).unwrap_or_else(|(c, r)| {
            crate::config::log(&format!("saves: {c}: {EMU_META}: {r}"));
            None
        });
        moved?;
        if up {
            if let Some(c) = self.cfg.lock().unwrap().emus.get_mut(&e.name) {
                c.last = rfc3339(now_ft());
            }
            self.save_cfg();
        }
        Ok((files, states, from))
    }

    /// Lê `EMU_META` do emulador ou, com `set`, grava. Ilegível: `None`.
    fn state_from(&self, pv: &dyn Provider, name: &str, set: Option<StateFrom>) -> Res<Option<StateFrom>> {
        let Some(folder) = self.folder(pv, &[EMU_DIR, name], set.is_some())? else { return Ok(None) };
        let old = pv.list(&folder).map_err(drive_err)?.into_iter().find(|r| !r.dir && r.name == EMU_META);
        let _ = std::fs::create_dir_all(self.dir.join("tmp"));
        let tmp = self.dir.join("tmp").join(EMU_META);
        let res = match &set {
            None => match &old {
                None => return Ok(None),
                Some(r) => pv.download(&r.id, &tmp),
            },
            Some(f) => {
                std::fs::write(&tmp, serde_json::to_vec_pretty(f).unwrap_or_default()).map_err(disk_err)?;
                let size = std::fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
                let up = Up { path: &tmp, name: EMU_META, parent: &folder, id: old.as_ref().map(|r| r.id.as_str()), size, mtime: now_ft(), digest: None };
                pv.upload(&up, &Ctl { sent: &|_| {}, hold: &|| {} }).map(|_| ())
            }
        };
        let read = std::fs::read(&tmp).ok().and_then(|b| serde_json::from_slice(&b).ok());
        let _ = std::fs::remove_file(&tmp);
        res.map_err(drive_err)?;
        Ok(set.or(read))
    }

    // ---------- configuração ----------

    fn overview(&self) -> Overview {
        let c = self.cfg.lock().unwrap();
        // Jogo que só tem o N vindo do Drive (nunca visto neste PC) não entra: falta a descrição dele.
        let games = c.games.values().filter(|e| !e.game.name.is_empty()).map(|e| Row {
            target: SaveTarget::Game(e.game.clone()),
            on: e.on,
            last: unix_of_rfc(&e.last),
            keep: e.keep,
            steam_mode: e.steam_mode,
            steam_off: e.steam_off,
        });
        let emus = c.emus.values().filter(|e| !e.emu.name.is_empty()).map(|e| Row { target: SaveTarget::Emulator(e.emu.clone()), on: e.on, last: unix_of_rfc(&e.last), keep: None, steam_mode: None, steam_off: false });
        Overview { keep: c.keep, steam_mode: c.steam_mode, games: games.collect(), emus: emus.collect() }
    }

    /// `SaveConfig`. Devolve também o trabalho a abrir: `Enable` (`on: true` num jogo) ou `Align` (o modo da
    /// Steam mudou, ou o backup de um jogo da Steam desligou).
    fn config(&self, target: Option<&SaveTarget>, on: Option<bool>, keep: Option<u32>, mode: Option<SteamMode>, pc: Option<&str>) -> (Reply, Option<Job>) {
        let mut c = self.cfg.lock().unwrap();
        let mut job = None;
        let (mut on_now, mut keep_now, mut steam_off, mut mode_now) = (false, None, false, None);
        match target {
            None => {
                if let Some(p) = pc {
                    c.pc = p.to_string();
                }
                if let Some(k) = keep.filter(|&k| k > 0) {
                    c.keep = k.min(1000);
                }
                if let Some(m) = mode.filter(|&m| m != SteamMode::General && m != c.steam_mode) {
                    c.steam_mode = m;
                    let follow: Vec<SaveGame> = c.games.values().filter(|e| e.on && e.steam_mode.is_none() && e.game.steam_appid != 0).map(|e| e.game.clone()).collect();
                    job = (!follow.is_empty()).then_some(Job::Align(follow));
                }
            }
            Some(SaveTarget::Game(g)) => {
                let e = c.games.entry(g.name.clone()).or_default();
                e.game = g.clone();
                if let Some(k) = keep {
                    e.keep = (k > 0).then_some(k.min(1000));
                }
                let mut moved = false;
                if let Some(m) = mode {
                    let m = (m != SteamMode::General).then_some(m);
                    moved = m != e.steam_mode;
                    e.steam_mode = m;
                }
                if let Some(o) = on {
                    e.on = o;
                }
                if on == Some(true) {
                    job = Some(Job::Enable(g.clone()));
                } else if (moved || on.is_some()) && g.steam_appid != 0 {
                    job = Some(Job::Align(vec![g.clone()]));
                }
                (on_now, keep_now, steam_off, mode_now) = (e.on, e.keep, e.steam_off, e.steam_mode);
            }
            Some(SaveTarget::Emulator(m)) => {
                let e = c.emus.entry(m.name.clone()).or_default();
                e.emu = m.clone();
                if let Some(o) = on {
                    e.on = o;
                }
                on_now = e.on;
            }
        }
        let mut reply = Reply::SaveConfig {
            pc: Self::pc_in(&c, &self.pc),
            keep_default: c.keep,
            steam_mode_default: c.steam_mode,
            on: on_now,
            keep: keep_now,
            steam_mode: mode_now,
            steam_cloud_off: steam_off,
            job: 0,
            steam_back: Vec::new(),
        };
        drop(c);
        self.save_cfg();
        // A nuvem vai religar: o que ela tem e falta aqui volta sem aviso (PLANO 5.5.4).
        if let (Reply::SaveConfig { steam_back, .. }, Some(Job::Align(list))) = (&mut reply, &job) {
            let off = |g: &SaveGame| self.cfg.lock().unwrap().games.get(&g.name).is_some_and(|c| c.steam_off);
            for g in list.iter().filter(|g| off(g) && !self.want_off(g)) {
                steam_back.extend(cloud_missing(g).into_iter().map(|f| if target.is_some() { f } else { format!("{}: {f}", g.name) }));
            }
        }
        (reply, job)
    }

    /// Ligar o backup de um jogo: o primeiro slot sai do save atual; no modo `LauncherOnly` a nuvem da Steam
    /// desliga.
    fn enable(&self, pv: &dyn Provider, g: &SaveGame) -> Res<Option<SaveSlot>> {
        let slot = match self.backup_game(pv, g) {
            Err((code, _)) if code == fail::NOT_FOUND => None,
            r => r?,
        };
        self.align_steam(g)?;
        Ok(slot)
    }
}

/// Que arquivos de emulador mudam de lado: `up` sobe o que é novo ou mais novo no PC; senão desce o que é
/// novo ou mais novo no Drive. A chave de `remote` é o caminho em minúsculas.
fn emu_plan<'a>(disk: &[super::scan::Local], remote: &'a HashMap<String, Remote>, up: bool) -> Vec<(String, Option<&'a Remote>)> {
    let mut out = Vec::new();
    if up {
        for l in disk {
            let r = remote.get(&l.rel.to_lowercase());
            let t = rfc3339(l.mtime);
            if r.is_none_or(|r| (r.size != l.size || r.modified != t) && t > r.modified) {
                out.push((l.rel.clone(), r));
            }
        }
    } else {
        let here: HashMap<String, &super::scan::Local> = disk.iter().map(|l| (l.rel.to_lowercase(), l)).collect();
        for (k, r) in remote {
            let l = here.get(k);
            if l.is_none_or(|l| (r.size != l.size || r.modified != rfc3339(l.mtime)) && r.modified > rfc3339(l.mtime)) {
                // Existe no PC: o nome de lá. Só no Drive: a chave; `emu_sync` volta ao nome do Drive.
                out.push((l.map_or_else(|| k.clone(), |l| l.rel.clone()), Some(r)));
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
    }
    out
}

// ---------- Steam Cloud ----------

/// Um pedaço do .vdf: texto entre aspas ou chave.
#[derive(Debug, PartialEq)]
enum Tok {
    Str(usize, usize),
    Open(usize),
    Close(usize),
}

fn vdf_tokens(t: &str) -> Vec<Tok> {
    let b = t.as_bytes();
    let (mut i, mut out) = (0, Vec::new());
    while i < b.len() {
        match b[i] {
            b'"' => {
                let s = i + 1;
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
                out.push(Tok::Str(s, i.min(b.len())));
            }
            b'{' => out.push(Tok::Open(i)),
            b'}' => out.push(Tok::Close(i)),
            b'/' if b.get(i + 1) == Some(&b'/') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    out
}

/// Põe `cloudenabled` do app em `sharedconfig.vdf` (`<raiz>/Software/Valve/Steam/apps/<appid>`), criando
/// os blocos que faltam. None: o texto não é um .vdf que dê para ler.
fn set_cloud(text: &str, appid: u32, on: bool) -> Option<String> {
    let want = ["Software", "Valve", "Steam", "apps"].into_iter().map(String::from).chain([appid.to_string()]).collect::<Vec<_>>();
    let toks = vdf_tokens(text);
    let s = |a: usize, b: usize| text[a..b].to_string();
    // Pilha de (chave, posição do `}` quando achar); `best` = o bloco mais fundo do caminho e seu `}`.
    let mut stack: Vec<String> = Vec::new();
    let mut best: Option<(usize, usize)> = None; // (fundura no caminho, posição do `}`)
    let mut value: Option<(usize, usize)> = None;
    let mut i = 0;
    let on_path = |stack: &[String]| stack.len() >= 1 && stack.len() - 1 <= want.len() && stack[1..].iter().zip(&want).all(|(a, b)| a.eq_ignore_ascii_case(b));
    while i < toks.len() {
        match (&toks[i], toks.get(i + 1)) {
            (Tok::Str(a, b), Some(Tok::Open(_))) => {
                stack.push(s(*a, *b));
                i += 2;
                continue;
            }
            (Tok::Str(a, b), Some(Tok::Str(c, d))) => {
                if stack.len() == want.len() + 1 && on_path(&stack) && text[*a..*b].eq_ignore_ascii_case("cloudenabled") {
                    value = Some((*c, *d));
                }
                i += 2;
                continue;
            }
            (Tok::Close(p), _) => {
                if on_path(&stack) && best.is_none_or(|(d, _)| stack.len() - 1 > d) {
                    best = Some((stack.len() - 1, *p));
                }
                stack.pop()?;
            }
            (Tok::Open(_), _) | (Tok::Str(..), _) => return None,
        }
        i += 1;
    }
    if !stack.is_empty() {
        return None;
    }
    let v = if on { "1" } else { "0" };
    if let Some((a, b)) = value {
        return Some(format!("{}{v}{}", &text[..a], &text[b..]));
    }
    let (depth, close) = best?;
    // Indentação do Steam: um TAB por nível; a linha do `}` do bloco tem `depth` TABs.
    let mut add = String::new();
    for (k, key) in want.iter().enumerate().skip(depth) {
        add += &format!("{}\"{key}\"\n{}{{\n", "\t".repeat(k + 1), "\t".repeat(k + 1));
    }
    add += &format!("{}\"cloudenabled\"\t\t\"{v}\"\n", "\t".repeat(want.len() + 1));
    for k in (depth..want.len()).rev() {
        add += &format!("{}}}\n", "\t".repeat(k + 1));
    }
    // Entra no começo da linha do `}`.
    let line = text[..close].rfind('\n').map_or(0, |n| n + 1);
    Some(format!("{}{add}{}", &text[..line], &text[line..]))
}

/// Liga ou desliga a nuvem da Steam do app em todas as contas deste PC. Só com a Steam fechada (aberta, ela
/// regrava o arquivo ao sair); a primeira mudança guarda `sharedconfig.vdf.prisma` ao lado.
fn steam_cloud(appid: u32, on: bool) -> Res<()> {
    if crate::sys::procs::running_exes().contains("steam.exe") {
        return Err((fail::STEAM_OPEN, "feche a Steam para mudar a nuvem dela neste jogo".into()));
    }
    let root = var("<steam-folder>", &SaveGame::default()).ok_or((fail::NOT_SUPPORTED, "Steam não encontrada".to_string()))?;
    for acc in std::fs::read_dir(Path::new(&root).join("userdata")).map_err(disk_err)?.flatten() {
        let p = acc.path().join("7").join("remote").join("sharedconfig.vdf");
        if p.is_file() {
            set_cloud_file(&p, appid, on)?;
        }
    }
    Ok(())
}

/// Dos arquivos que a restauração tirou, os que a nuvem da Steam guarda: ela os traz de volta ao abrir o
/// jogo (testado com o Divinum, PLANO 5.5.4).
fn steam_back(appid: u32, gone: &[LocalFile]) -> Vec<String> {
    in_cloud(&cloud_list(appid), gone)
}

/// Arquivos que a nuvem da Steam do jogo tem e a pasta do save daqui não: ao religar a nuvem, ela os baixa.
fn cloud_missing(g: &SaveGame) -> Vec<String> {
    let dirs: Vec<PathBuf> = g.paths.iter().filter_map(|p| spot(p, g)).map(|s| s.dir().to_path_buf()).collect();
    missing(&cloud_list(g.steam_appid), &dirs)
}

/// Os arquivos na nuvem da Steam do app, pelo `remotecache.vdf` de cada conta deste PC.
fn cloud_list(appid: u32) -> Vec<String> {
    let Some(root) = var("<steam-folder>", &SaveGame::default()) else { return Vec::new() };
    let mut names = Vec::new();
    for acc in std::fs::read_dir(Path::new(&root).join("userdata")).into_iter().flatten().flatten() {
        if let Ok(t) = std::fs::read_to_string(acc.path().join(appid.to_string()).join("remotecache.vdf")) {
            names.extend(cloud_names(&t));
        }
    }
    names
}

/// Os arquivos de `remotecache.vdf`: as chaves de bloco no primeiro nível (`"pasta/arquivo" { ... }`), menos
/// os que saíram da nuvem (`persiststate` 1, esquecido, ou 2, apagado).
fn cloud_names(vdf: &str) -> Vec<String> {
    let (mut depth, mut key, mut cur, mut out) = (0, None::<String>, None::<String>, Vec::new());
    for line in vdf.lines().map(str::trim) {
        match line {
            "{" => {
                if depth == 1 {
                    cur = key.take();
                }
                depth += 1;
            }
            "}" => {
                depth -= 1;
                if depth == 1 {
                    out.extend(cur.take());
                }
            }
            _ if depth == 2 && line.starts_with("\"persiststate\"") && !line.ends_with("\"0\"") => cur = None,
            _ => key = (line.len() > 2 && line.starts_with('"') && line.ends_with('"') && line.matches('"').count() == 2).then(|| line[1..line.len() - 1].to_string()),
        }
    }
    out
}

/// `rel` dos arquivos cujo caminho termina no nome da nuvem (ela usa `/` e uma raiz como LocalLow).
fn in_cloud(names: &[String], gone: &[LocalFile]) -> Vec<String> {
    let ends: Vec<String> = names.iter().map(|n| format!("\\{}", n.replace('/', "\\").to_lowercase())).collect();
    let mut out: Vec<String> = gone.iter().filter(|f| ends.iter().any(|e| f.abs.display().to_string().to_lowercase().ends_with(e.as_str()))).map(|f| f.rel.clone()).collect();
    out.sort();
    out.dedup();
    out
}

/// Nomes da nuvem cuja pasta é uma das `dirs` e que não existem nela.
fn missing(names: &[String], dirs: &[PathBuf]) -> Vec<String> {
    let mut out: Vec<String> = names
        .iter()
        .filter_map(|n| {
            let (dir, file) = n.rsplit_once('/')?;
            let tail = format!("\\{}", dir.replace('/', "\\").to_lowercase());
            let d = dirs.iter().find(|d| d.display().to_string().to_lowercase().trim_end_matches('\\').ends_with(&tail))?;
            (!d.join(file).exists()).then(|| file.to_string())
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

fn set_cloud_file(p: &Path, appid: u32, on: bool) -> Res<()> {
    let text = std::fs::read_to_string(p).map_err(disk_err)?;
    let new = set_cloud(&text, appid, on).ok_or((fail::FAILED, format!("não entendi {}", p.display())))?;
    if new != text {
        let keep = PathBuf::from(format!("{}.prisma", p.display()));
        if !keep.exists() {
            std::fs::write(&keep, &text).map_err(disk_err)?;
        }
        let tmp = PathBuf::from(format!("{}.prisma-tmp", p.display()));
        std::fs::write(&tmp, new).map_err(disk_err)?;
        std::fs::rename(&tmp, p).map_err(disk_err)?;
    }
    Ok(())
}

// ---------- trabalhos e pedidos do launcher ----------

enum Job {
    Backup(SaveTarget),
    BackupPack { slug: String, kind: String, pack_path: String, digest_blake3: String },
    Sync(SaveTarget),
    Restore(SaveGame, String),
    Enable(SaveGame),
    /// Nuvem da Steam de acordo com o modo, para os jogos da lista.
    Align(Vec<SaveGame>),
    /// Jogo, slot, nome e fixo.
    Edit(String, String, Option<String>, Option<bool>),
    /// N no Drive: jogo (None = o geral) e valor (None ou 0 = o jogo volta ao geral).
    Keep(Option<String>, Option<u32>),
    /// Jogo, slot e pasta de destino.
    Download(String, String, String),
    /// Slots de um jogo no Drive.
    Slots(String),
    /// Jogos de PC e emuladores no Drive.
    Games,
}

impl Job {
    /// Pedido igual a um que está na fila vira o mesmo trabalho; restaurar, editar e consultas levam dados ou ordem, nunca juntam.
    fn kind(&self) -> Option<&'static str> {
        match self {
            Job::Backup(_) => Some("backup"),
            Job::Sync(_) => Some("sync"),
            Job::Enable(_) => Some("enable"),
            Job::BackupPack { .. } | Job::Restore(..) | Job::Align(_) | Job::Edit(..) | Job::Keep(..) | Job::Download(..) | Job::Slots(_) | Job::Games => None,
        }
    }
}

fn done_state(slot: Option<SaveSlot>) -> SaveState {
    SaveState::Done {
        slot,
        files: 0,
        states: 0,
        path: None,
        state_from: None,
        steam_back: Vec::new(),
        slots: None,
        games: None,
        emulators: None,
    }
}

#[derive(Default)]
struct Jobs {
    next: u64,
    /// (id, chave do jogo, estado), o mais velho primeiro.
    list: VecDeque<(u64, String, SaveState)>,
    tx: Option<Sender<(u64, Job)>>,
    /// Id do trabalho rodando agora (pedido igual a ele vira trabalho novo: o save pode ter mudado de novo).
    running: u64,
}

impl Jobs {
    fn enqueue(&mut self, key: &str, job: Job) -> (u64, Option<std::sync::mpsc::Receiver<(u64, Job)>>) {
        let key = match job.kind() {
            Some(k) => format!("{k}:{key}"),
            None => String::new(),
        };
        if let Some((id, ..)) = self.list.iter().find(|(id, k, st)| !key.is_empty() && *k == key && *st == SaveState::Busy && *id != self.running) {
            return (*id, None);
        }
        self.next += 1;
        let id = self.next;
        self.list.push_back((id, key, SaveState::Busy));
        while self.list.len() > KEPT_JOBS {
            self.list.pop_front();
        }
        let rx = if self.tx.is_none() {
            let (tx, rx) = channel::<(u64, Job)>();
            self.tx = Some(tx);
            Some(rx)
        } else {
            None
        };
        let _ = self.tx.as_ref().map(|tx| tx.send((id, job)));
        (id, rx)
    }

    fn finish(&mut self, id: u64, st: SaveState) {
        if let Some(e) = self.list.iter_mut().find(|e| e.0 == id) {
            e.2 = st;
        }
    }

    fn status(&self, id: u64) -> SaveState {
        self.list.iter().find(|e| e.0 == id).map_or(SaveState::Unknown, |e| e.2.clone())
    }
}

static JOBS: Mutex<Jobs> = Mutex::new(Jobs { next: 0, list: VecDeque::new(), tx: None, running: 0 });

fn saves() -> &'static Saves {
    static S: OnceLock<Saves> = OnceLock::new();
    // A build de teste (debug) nunca mexe no `Game Saves` de verdade: fica na pasta de teste do Drive.
    let top: &[&str] = if cfg!(debug_assertions) { &["Prisma Backup Teste", "Game Saves"] } else { &["Game Saves"] };
    S.get_or_init(|| Saves::new(crate::config::data_dir().join("backup").join("saves"), top, &pc_name()))
}

/// Um jogo ou emulador na aba Saves. `last` em segundos Unix (0: nunca).
#[derive(Clone, Debug)]
pub struct Row {
    pub target: SaveTarget,
    pub on: bool,
    pub last: u64,
    pub keep: Option<u32>,
    pub steam_mode: Option<SteamMode>,
    pub steam_off: bool,
}

/// O que a aba Saves mostra sem ir ao Drive.
#[derive(Clone, Debug, Default)]
pub struct Overview {
    pub keep: u32,
    pub steam_mode: SteamMode,
    pub games: Vec<Row>,
    pub emus: Vec<Row>,
}

pub fn overview() -> Overview {
    saves().overview()
}

/// Persiste imediatamente no disco a escolha pendente de `keep` (evita perda se fechar antes de 700 ms).
pub fn set_pending_keep(game: Option<&str>, keep: u32) {
    saves().record_pending_keep(game, keep);
}

/// Reenvia ao Drive quaisquer escolhas `pending_keep` salvas localmente numa sessão anterior.
pub fn flush_pending_keeps() {
    if !super::oauth::logged_in() {
        return;
    }
    for (game, keep) in saves().pending_keeps() {
        let key = game.clone().unwrap_or_default();
        let _ = submit(&key, Job::Keep(game, Some(keep)));
    }
}

pub fn pc_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "PC".into())
}

fn run(s: &Saves, pv: &dyn Provider, job: Job) -> SaveState {
    let r = match job {
        Job::Backup(SaveTarget::Game(g)) => s.backup_game(pv, &g).map(done_state),
        Job::BackupPack { slug, kind, pack_path, digest_blake3 } => s.backup_pack(pv, &slug, &kind, &pack_path, &digest_blake3).map(done_state),
        Job::Sync(SaveTarget::Game(g)) => s.sync_game(pv, &g),
        Job::Backup(SaveTarget::Emulator(e)) | Job::Sync(SaveTarget::Emulator(e)) if e.name.is_empty() => Err((fail::INVALID, "emulador sem nome".into())),
        Job::Backup(SaveTarget::Emulator(e)) => s.emu_sync(pv, &e, true).map(|(files, states, state_from)| SaveState::Done { slot: None, files, states, path: None, state_from, steam_back: Vec::new(), slots: None, games: None, emulators: None }),
        Job::Sync(SaveTarget::Emulator(e)) => s.emu_sync(pv, &e, false).map(|(files, states, state_from)| SaveState::Done { slot: None, files, states, path: None, state_from, steam_back: Vec::new(), slots: None, games: None, emulators: None }),
        Job::Download(game, slot, dest) => s.download_slot(pv, &game, &slot, &dest).map(|p| SaveState::Done { slot: None, files: 1, states: 0, path: Some(p), state_from: None, steam_back: Vec::new(), slots: None, games: None, emulators: None }),
        Job::Restore(g, slot) => s.restore_game(pv, &g, &slot).map(|(slot, steam_back)| SaveState::Done { slot, files: 0, states: 0, path: None, state_from: None, steam_back, slots: None, games: None, emulators: None }),
        Job::Enable(g) => s.enable(pv, &g).map(done_state),
        // Tenta todos; devolve a primeira falha (`steam_open` com a Steam aberta).
        Job::Align(list) => list.iter().map(|g| s.align_steam(g)).fold(Ok(()), |acc, r| acc.and(r)).map(|_| done_state(None)),
        Job::Edit(game, slot, label, pinned) => s.edit_slot(pv, &game, &slot, label.as_deref(), pinned).map(|x| done_state(Some(x))),
        Job::Keep(game, keep) => s.push_keep(pv, game.as_deref(), keep).map(|_| done_state(None)),
        Job::Slots(game) => s.list_slots(pv, &game).map(|slots| SaveState::Done { slot: None, files: 0, states: 0, path: None, state_from: None, steam_back: Vec::new(), slots: Some(slots), games: None, emulators: None }),
        Job::Games => s.list_games(pv).map(|(games, emulators)| SaveState::Done { slot: None, files: 0, states: 0, path: None, state_from: None, steam_back: Vec::new(), slots: None, games: Some(games), emulators: Some(emulators) }),
    };
    r.unwrap_or_else(|(code, reason)| {
        crate::config::log(&format!("saves: {code}: {reason}"));
        SaveState::Failed { code: code.into(), reason }
    })
}

/// Põe o trabalho na fila (um por vez, numa thread). O mesmo pedido para o mesmo jogo, ainda esperando na fila,
/// devolve o id dele.
fn submit(key: &str, job: Job) -> u64 {
    let (id, rx) = JOBS.lock().unwrap().enqueue(key, job);
    if let Some(rx) = rx {
        let _ = std::thread::Builder::new().name("saves".into()).spawn(move || {
            for (id, job) in rx {
                JOBS.lock().unwrap().running = id;
                saves().relink();
                let st = match super::engine().drive() {
                    Some(d) => run(saves(), &*d, job),
                    None => SaveState::Failed { code: fail::DRIVE.into(), reason: "rede: WinHTTP não abriu".into() },
                };
                JOBS.lock().unwrap().finish(id, st);
            }
        });
    }
    id
}

fn status(id: u64) -> SaveState {
    JOBS.lock().unwrap().status(id)
}

/// `reason` é detalhe em português (log); o launcher mostra o texto dele pelo `code`.
fn refused(code: &str, reason: &str) -> Reply {
    Reply::Failed { code: code.into(), reason: reason.into() }
}

const SAFE_SAVE_FRAME: usize = (prisma_link::MAX_FRAME as usize).saturating_sub(1024);

fn shrink_save(len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    (len * 3 / 4).min(len - 1)
}

/// Garante que respostas com listas longas (`SaveSlots`, `SaveGames`, `SaveJob`) caibam em `MAX_FRAME`.
fn fit_save_reply(reply: &mut Reply) {
    let fits = |r: &Reply| serde_json::to_vec(r).map(|v| v.len() <= SAFE_SAVE_FRAME).unwrap_or(false);
    while !fits(reply) {
        let shrunk = match reply {
            Reply::SaveSlots { slots } if !slots.is_empty() => {
                slots.truncate(shrink_save(slots.len()));
                true
            }
            Reply::SaveGames { games, emulators } if !games.is_empty() || !emulators.is_empty() => {
                if games.len() >= emulators.len() && !games.is_empty() {
                    games.truncate(shrink_save(games.len()));
                } else {
                    emulators.truncate(shrink_save(emulators.len()));
                }
                true
            }
            Reply::SaveJob { state: SaveState::Done { slots: Some(slots), .. }, .. } if !slots.is_empty() => {
                slots.truncate(shrink_save(slots.len()));
                true
            }
            Reply::SaveJob { state: SaveState::Done { games: Some(games), .. }, .. } if !games.is_empty() => {
                games.truncate(shrink_save(games.len()));
                true
            }
            Reply::SaveJob { state: SaveState::Done { emulators: Some(emulators), .. }, .. } if !emulators.is_empty() => {
                emulators.truncate(shrink_save(emulators.len()));
                true
            }
            Reply::SaveJob { state: SaveState::Done { steam_back, .. }, .. } if !steam_back.is_empty() => {
                steam_back.truncate(shrink_save(steam_back.len()));
                true
            }
            _ => false,
        };
        if !shrunk {
            break;
        }
    }
}

fn answer_async(
    req: &Request,
    logged_in: bool,
    submit_fn: &mut dyn FnMut(&str, Job) -> u64,
    status_fn: &mut dyn FnMut(u64) -> SaveState,
) -> Option<Reply> {
    let need_name = |name: &str| -> Option<Reply> {
        if name.trim().is_empty() {
            return Some(refused(fail::INVALID, "jogo sem nome"));
        }
        (!logged_in).then(|| refused(fail::NO_LOGIN, "conecte a conta do Google na página Backup do Prisma"))
    };
    let need = |t: &SaveTarget| need_name(t.name());
    let mut queued = |key: &str, job: Job| {
        let id = submit_fn(key, job);
        let mut r = Reply::SaveJob { job: id, state: status_fn(id) };
        fit_save_reply(&mut r);
        r
    };
    Some(match req {
        Request::SaveBackup { target } => need(target).unwrap_or_else(|| queued(target.name(), Job::Backup(target.clone()))),
        Request::BackupUploadPack { slug, kind, pack_path, digest_blake3 } => {
            if slug.trim().is_empty() || kind.trim().is_empty() || pack_path.trim().is_empty() || digest_blake3.trim().is_empty() {
                return Some(refused(fail::INVALID, "pacote inválido"));
            }
            let game_name = format!("GameTranslation - {slug} ({kind})");
            need_name(&game_name).unwrap_or_else(|| {
                let id = submit_fn(&game_name, Job::BackupPack { slug: slug.clone(), kind: kind.clone(), pack_path: pack_path.clone(), digest_blake3: digest_blake3.clone() });
                Reply::BackupJob { job: id, state: status_fn(id) }
            })
        }
        Request::SaveSync { target } => need(target).unwrap_or_else(|| queued(target.name(), Job::Sync(target.clone()))),
        Request::SaveRestore { game, slot } => {
            let t = SaveTarget::Game(game.clone());
            need(&t).unwrap_or_else(|| queued(&game.name, Job::Restore(game.clone(), slot.clone())))
        }
        Request::SaveStatus { job } => {
            let mut r = Reply::SaveJob { job: *job, state: status_fn(*job) };
            fit_save_reply(&mut r);
            r
        }
        Request::SaveSlotEdit { game, slot, label, pinned } => need_name(game).unwrap_or_else(|| queued(game, Job::Edit(game.clone(), slot.clone(), label.clone(), *pinned))),
        Request::SaveDownload { game, slot, dest } => need_name(game).unwrap_or_else(|| queued(game, Job::Download(game.clone(), slot.clone(), dest.clone()))),
        Request::SaveSlotsJob { game } => need_name(game).unwrap_or_else(|| queued(game, Job::Slots(game.clone()))),
        Request::SaveGamesJob => {
            if !logged_in {
                return Some(refused(fail::NO_LOGIN, "conecte a conta do Google na página Backup do Prisma"));
            }
            queued("", Job::Games)
        }
        _ => return None,
    })
}

/// Pedidos de saves do launcher, atendidos na thread do pipe (não esperam a janela). None: não é de saves.
pub fn answer(req: &Request) -> Option<Reply> {
    if let Some(r) = answer_async(req, super::oauth::logged_in(), &mut submit, &mut status) {
        return Some(r);
    }
    Some(match req {
        Request::SaveSlots { game } => {
            if game.trim().is_empty() {
                return Some(refused(fail::INVALID, "jogo sem nome"));
            }
            if !super::oauth::logged_in() {
                return Some(refused(fail::NO_LOGIN, "conecte a conta do Google na página Backup do Prisma"));
            }
            let Some(d) = super::engine().drive() else { return Some(refused(fail::DRIVE, "rede: WinHTTP não abriu")) };
            match saves().list_slots(&*d, game) {
                Ok(slots) => {
                    let mut r = Reply::SaveSlots { slots };
                    fit_save_reply(&mut r);
                    r
                }
                Err((code, reason)) => Reply::Failed { code: code.into(), reason },
            }
        }
        Request::SaveGames => {
            if !super::oauth::logged_in() {
                return Some(refused(fail::NO_LOGIN, "conecte a conta do Google na página Backup do Prisma"));
            }
            let Some(d) = super::engine().drive() else { return Some(refused(fail::DRIVE, "rede: WinHTTP não abriu")) };
            match saves().list_games(&*d) {
                Ok((games, emulators)) => {
                    let mut r = Reply::SaveGames { games, emulators };
                    fit_save_reply(&mut r);
                    r
                }
                Err((code, reason)) => Reply::Failed { code: code.into(), reason },
            }
        }
        Request::SaveConfig { target, on, keep, steam_mode, pc } => {
            if target.as_ref().is_some_and(|t| t.name().trim().is_empty()) {
                return Some(refused(fail::INVALID, "jogo sem nome"));
            }
            let pc = match config_pc_req(target.as_ref(), pc.as_deref()) {
                Ok(p) => p,
                Err(msg) => return Some(refused(fail::INVALID, msg)),
            };
            let (mut r, job) = saves().config(target.as_ref(), *on, *keep, *steam_mode, pc.as_deref());
            let key = target.as_ref().map_or("", |t| t.name());
            let logged = super::oauth::logged_in();
            // O N vai para o Drive (vale nos dois PCs); emulador não tem N.
            let keep_job = (*keep).filter(|_| logged && !matches!(target, Some(SaveTarget::Emulator(_)))).and_then(|k| match target {
                None => (k > 0).then(|| Job::Keep(None, Some(k))),
                Some(t) => Some(Job::Keep(Some(t.name().to_string()), Some(k))),
            });
            // O Enable precisa do Drive; o Align, só da Steam fechada.
            let job = job.filter(|j| logged || !matches!(j, Job::Enable(_)));
            // Rodam em ordem: o id do último diz quando tudo acabou.
            let ids: Vec<u64> = keep_job.into_iter().chain(job).map(|j| submit(key, j)).collect();
            if let Reply::SaveConfig { job: id, .. } = &mut r {
                *id = ids.last().copied().unwrap_or(0);
            }
            r
        }
        _ => return None,
    })
}

// ---------- testes no debug ----------

/// Linha de comando de teste (debug). `--test-saves=<ação>` com `--saves-dir=<pasta de teste>` e
/// `--saves-pc=<nome>` (dois PCs: dois nomes na mesma máquina). O jogo falso guarda em
/// `<pasta>\<pc>\jogo\save` (`<path-to-game>\save`), o emulador falso em `<pasta>\<pc>\emu\saves|states`;
/// o Drive fica em `Prisma Backup Teste/Game Saves/`. Ações: `backup`, `slots`, `restore=<nome do slot>`,
/// `sync`, `edit=<slot>|<nome>|<0|1>`, `download=<slot>` (para `<pasta>\<pc>\baixados`), `emu-backup`, `emu-sync`, `steam=<cópia do sharedconfig.vdf>|<appid>`, `login2` (segundo login,
/// guardado à parte) e `cruzado` (hipótese 5.5.6 entre os dois logins). Relatório em `<pasta>\relatorio.txt`.
#[cfg(debug_assertions)]
pub fn run_test(action: &str) -> i32 {
    let arg = |name: &str| std::env::args().find_map(|a| a.strip_prefix(name).map(str::to_string));
    // Absoluta: o `scan` dos emuladores e o `dest` do download pedem caminho absoluto.
    let root = std::path::absolute(arg("--saves-dir=").unwrap_or_else(|| crate::config::data_dir().join("backup").join("teste-saves").display().to_string())).unwrap_or_default();
    let pc = arg("--saves-pc=").unwrap_or_else(pc_name);
    let _ = std::fs::create_dir_all(&root);
    let t0 = std::time::Instant::now();
    let report = |line: String| {
        let line = format!("{} pc={pc} {action} s={:.2} {line}\n", local_stamp(), t0.elapsed().as_secs_f64());
        let _ = std::fs::OpenOptions::new().create(true).append(true).open(root.join("relatorio.txt")).and_then(|mut f| f.write_all(line.as_bytes()));
    };
    if action == "login2" {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
        }
        super::oauth::use_alt(true);
        let r = super::http::Http::new().ok_or_else(|| "rede".to_string()).and_then(|h| super::oauth::login(&h, crate::report::open_url));
        report(format!("resultado={}", r.as_ref().err().map_or("ok", |e| e.as_str())));
        return r.is_err() as i32;
    }
    if let Some(v) = action.strip_prefix("steam=") {
        let (p, id) = v.rsplit_once('|').unwrap_or((v, "0"));
        let r = set_cloud_file(Path::new(p), id.parse().unwrap_or(0), false);
        report(format!("resultado={}", r.as_ref().err().map_or("ok".into(), |e| e.1.clone())));
        return r.is_err() as i32;
    }
    let Some(d) = super::gdrive::Drive::new(super::run::DEFAULT_CHUNK) else { return 2 };
    if action == "cruzado" {
        let (ok, line) = cross(&d, &root);
        report(line);
        return (!ok) as i32;
    }
    let s = Saves::new(root.join(&pc).join("estado"), &["Prisma Backup Teste", "Game Saves"], &pc);
    let mut game = SaveGame { name: "Jogo Falso".into(), paths: vec!["<path-to-game>\\save".into()], install_dir: root.join(&pc).join("jogo").display().to_string(), steam_appid: 0 };
    // Jogo de verdade (teste da nuvem da Steam): `--saves-game=<nome>|<caminho>|<instalação>|<appid>`.
    if let Some(v) = arg("--saves-game=") {
        let p: Vec<&str> = v.split('|').collect();
        let at = |i: usize| p.get(i).unwrap_or(&"").to_string();
        game = SaveGame { name: at(0), paths: vec![at(1)], install_dir: at(2), steam_appid: at(3).parse().unwrap_or(0) };
    }
    // Como o trabalhador: acerta a nuvem da Steam antes de cada trabalho.
    s.relink();
    let emu = SaveEmulator { name: "Emulador Falso".into(), saves: root.join(&pc).join("emu").join("saves").display().to_string(), states: root.join(&pc).join("emu").join("states").display().to_string(), version: arg("--saves-emu-version=").unwrap_or_default() };
    let st = match action {
        "backup" => run(&s, &d, Job::Backup(SaveTarget::Game(game))),
        "sync" => run(&s, &d, Job::Sync(SaveTarget::Game(game))),
        "emu-backup" => run(&s, &d, Job::Backup(SaveTarget::Emulator(emu))),
        "emu-sync" => run(&s, &d, Job::Sync(SaveTarget::Emulator(emu))),
        // `enable=<together|launcher>` liga o backup no modo; `mode=<...>` só troca o modo (Align).
        a if a.starts_with("enable=") || a.starts_with("mode=") => {
            let (k, m) = a.split_once('=').unwrap_or_default();
            let m = if m == "launcher" { SteamMode::LauncherOnly } else { SteamMode::Together };
            match s.config(Some(&SaveTarget::Game(game)), (k == "enable").then_some(true), None, Some(m), None).1 {
                Some(job) => run(&s, &d, job),
                None => done_state(None),
            }
        }
        "slots" => match s.list_slots(&d, &game.name) {
            Ok(v) => {
                report(format!("slots={} {}", v.len(), v.iter().map(|x| format!("[{}{}{}{}{}]", x.name, if x.same_as_local { " =local" } else { "" }, if x.before_restore { " antes" } else { "" }, if x.pinned { " fixo" } else { "" }, x.label.as_ref().map(|l| format!(" \"{l}\"")).unwrap_or_default())).collect::<Vec<_>>().join(" ")));
                return 0;
            }
            Err(e) => SaveState::Failed { code: e.0.into(), reason: e.1 },
        },
        "keep" => match s.pull_keep(&d) {
            Ok((_, id, sh)) => {
                report(format!("arquivo={} drive={sh:?} geral={} jogo={}", id.is_some(), s.keep(""), s.keep(&game.name)));
                return 0;
            }
            Err(e) => SaveState::Failed { code: e.0.into(), reason: e.1 },
        },
        a if a.starts_with("keep=") || a.starts_with("keep-geral=") => {
            s.remember(&game);
            let (geral, n) = a.split_once('=').map(|(k, v)| (k == "keep-geral", v.parse().ok())).unwrap_or_default();
            run(&s, &d, Job::Keep((!geral).then(|| game.name.clone()), n))
        }
        a if a.starts_with("download=") => {
            let dest = root.join(&pc).join("baixados");
            let _ = std::fs::create_dir_all(&dest);
            run(&s, &d, Job::Download(game.name.clone(), a["download=".len()..].into(), dest.display().to_string()))
        }
        a => match (a.strip_prefix("restore="), a.strip_prefix("edit=")) {
            (Some(slot), _) => run(&s, &d, Job::Restore(game, slot.into())),
            // `edit=<slot>|<nome>|<0 ou 1>`
            (_, Some(v)) => {
                let mut p = v.split('|');
                let (slot, label, pin) = (p.next().unwrap_or_default(), p.next().map(str::to_string), p.next().map(|x| x == "1"));
                run(&s, &d, Job::Edit(game.name.clone(), slot.into(), label, pin))
            }
            _ => {
                report("ação desconhecida".into());
                return 2;
            }
        },
    };
    report(serde_json::to_string(&st).unwrap_or_default());
    matches!(st, SaveState::Failed { .. }) as i32
}

/// Hipótese 5.5.6: o que um login cria, o outro login (outra autorização do mesmo cliente, como outro PC)
/// acha, lista e baixa; e o contrário.
#[cfg(debug_assertions)]
fn cross(d: &super::gdrive::Drive, root: &Path) -> (bool, String) {
    use super::oauth::use_alt;
    let top = ["Prisma Backup Teste", "Cruzado"];
    let file = root.join("cruzado.txt");
    let mut line = String::new();
    let mut ok = true;
    for (who, other) in [(false, true), (true, false)] {
        use_alt(who);
        let name = format!("criado-pelo-login-{}.txt", if who { "2" } else { "1" });
        let _ = std::fs::write(&file, format!("{name} {}", local_stamp()));
        let size = std::fs::metadata(&file).map(|m| m.len()).unwrap_or(0);
        let made = top.iter().try_fold(d.root().to_string(), |id, n| d.mkdir(&id, n)).and_then(|parent| {
            let up = Up { path: &file, name: &name, parent: &parent, id: None, size, mtime: now_ft(), digest: Some("teste") };
            d.upload(&up, &Ctl { sent: &|_| {}, hold: &|| {} }).map(|r| r.0)
        });
        let Ok(made) = made else {
            return (false, format!("login {} não criou: {}", if who { 2 } else { 1 }, made.err().unwrap_or_default()));
        };
        use_alt(other);
        let seen = top.iter().try_fold(Some(d.root().to_string()), |id, n| -> Result<Option<String>, String> {
            let Some(id) = id else { return Ok(None) };
            Ok(d.list(&id)?.into_iter().find(|r| r.dir && r.name == *n).map(|r| r.id))
        });
        let found = match &seen {
            Ok(Some(parent)) => d.list(parent).map(|v| v.into_iter().find(|r| r.id == made.id)),
            Ok(None) => Ok(None),
            Err(e) => Err(e.clone()),
        };
        let back = root.join("cruzado-baixado.txt");
        let got = d.download(&made.id, &back).and_then(|_| std::fs::read(&back).map_err(|e| e.to_string()));
        let same = got.as_ref().is_ok_and(|b| *b == std::fs::read(&file).unwrap_or_default());
        let digest = found.as_ref().ok().and_then(|f| f.as_ref()).map(|r| r.digest.clone()).unwrap_or_default();
        line += &format!(
            "criou=login{} achou_pela_lista={} digest={} baixou_igual={same} erro={} | ",
            if who { 2 } else { 1 },
            found.as_ref().is_ok_and(|f| f.is_some()),
            digest,
            found.err().or(got.err()).unwrap_or_else(|| "-".into())
        );
        ok &= same && !digest.is_empty();
    }
    use_alt(false);
    (ok, format!("hipotese_drive_file={} {line}", if ok { "confirmada" } else { "falhou" }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(name: &str, pc: &str, at: &str, digest: &str, before: bool) -> Slot {
        Slot { id: name.into(), name: name.into(), pc: pc.into(), before, at: at.into(), size: 1, digest: digest.into(), ..Default::default() }
    }

    fn base(d: &str, at: &str) -> Base {
        Base { digest: d.into(), at: at.into() }
    }

    #[test]
    fn nome_do_slot() {
        let r = |n: &str| Remote { id: "x".into(), name: n.into(), modified: "2026-11-28T10:00:00.000Z".into(), ..Default::default() };
        let s = parse_slot(&r(&slot_name("2026-11-28 07-00-01", "PC-A", false))).unwrap();
        assert_eq!((s.pc.as_str(), s.before), ("PC-A", false));
        let s = parse_slot(&r(&slot_name("2026-11-28 07-00-01", "PC - B", true))).unwrap();
        assert_eq!((s.pc.as_str(), s.before), ("PC - B", true));
        assert!(parse_slot(&r("notas.zip")).is_none());
        assert!(parse_slot(&r("2026-11-28 07-00-01 - PC.txt")).is_none());
        assert!(parse_slot(&r("2026-11-28 7-00-01 - PC.zip")).is_none());
        assert_eq!(unix_of_rfc("2024-01-02T03:04:05.678Z"), 1_704_164_645);
        assert_eq!(ft_of_rfc(&rfc3339(133_000_000_001_230_000)), 133_000_000_001_230_000);
    }

    #[test]
    fn passou_de_n_sai_o_mais_velho() {
        let mut v: Vec<Slot> = (0..12).map(|i| slot(&format!("s{i}"), "A", &format!("2026-11-{:02}T00:00:00.000Z", i + 1), "d", false)).collect();
        v.push(slot("antes1", "A", "2026-11-20T00:00:00.000Z", "x", true));
        v.push(slot("antes2", "A", "2026-11-21T00:00:00.000Z", "y", true));
        sort_slots(&mut v);
        assert_eq!(v[0].name, "antes2");
        let out: Vec<&str> = prune(&v, 10).iter().map(|s| s.name.as_str()).collect();
        // Os dois mais velhos; os "antes de restaurar" não contam nos 10.
        assert_eq!(out, ["s1", "s0"]);
        let out: Vec<&str> = prune(&v, 1).iter().map(|s| s.name.as_str()).collect();
        assert_eq!(out.len(), 11 + 1);
        assert!(out.contains(&"antes1") && !out.contains(&"antes2") && !out.contains(&"s11"));
        assert!(prune(&v, 0).len() == prune(&v, 1).len(), "0 vale como 1: nunca apaga todos");
        // Fixos: nunca saem e não contam nos N (s0 e s1 fixos: com 10, nada sai).
        v.iter_mut().filter(|s| s.name == "s0" || s.name == "s1").for_each(|s| s.pinned = true);
        assert!(prune(&v, 10).is_empty());
        let out: Vec<&str> = prune(&v, 9).iter().map(|s| s.name.as_str()).collect();
        assert_eq!(out, ["s2"]);
    }

    #[test]
    fn comparacao_entre_pcs() {
        let b = slot("b", "B", "2026-11-28T12:00:00.000Z", "db", false);
        let a = slot("a", "A", "2026-11-28T10:00:00.000Z", "da", false);
        let antes = slot("x", "B", "2026-11-28T13:00:00.000Z", "dx", true);
        let v = vec![antes.clone(), b.clone(), a.clone()];
        let base_a = base("da", "2026-11-28T10:00:01.000Z");
        // Local igual à base e B fez um slot depois: traz.
        assert_eq!(decide(Some("da"), Some(&base_a), &v, "A"), Decision::Pull(&v[1]));
        // Local mudou também: pergunta.
        assert_eq!(decide(Some("dz"), Some(&base_a), &v, "A"), Decision::Ask(&v[1]));
        // Já igual ao de B.
        assert_eq!(decide(Some("db"), Some(&base_a), &v, "A"), Decision::Ready);
        // Sem save aqui: traz.
        assert_eq!(decide(None, Some(&base_a), &v, "A"), Decision::Pull(&v[1]));
        // Base depois do slot de B (restaurou um antigo de propósito): não desfaz.
        assert_eq!(decide(Some("da"), Some(&base("da", "2026-11-28T12:30:00.000Z")), &v, "A"), Decision::Ready);
        // Slot mais novo é do próprio PC: nada a trazer.
        assert_eq!(decide(Some("dz"), Some(&base("db", "2026-11-28T11:00:00.000Z")), &v, "B"), Decision::Ready);
        // Primeira vez neste PC: o mais novo; com save diferente, pergunta.
        assert_eq!(decide(None, None, &v, "C"), Decision::Pull(&v[1]));
        assert_eq!(decide(Some("dq"), None, &v, "C"), Decision::Ask(&v[1]));
        assert_eq!(decide(Some("db"), None, &v, "C"), Decision::Ready);
        // Sem slots.
        assert_eq!(decide(Some("dq"), None, &[], "C"), Decision::Ready);
        // Nome do PC sem diferença de maiúsculas.
        assert_eq!(decide(Some("dz"), Some(&base("db", "2026-11-28T11:00:00.000Z")), &v, "b"), Decision::Ready);
    }

    #[test]
    fn zip_vai_e_volta() {
        let dir = std::env::temp_dir().join(format!("prisma-saves-zip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let big: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8 ^ (i >> 13) as u8).collect();
        let p = dir.join("a.zip");
        let mut z = ZipOut::create(&p).unwrap();
        z.add("vazio.txt", &mut &b""[..]).unwrap();
        z.add("pasta/ção.bin", &mut big.as_slice()).unwrap();
        z.finish().unwrap();
        let mut f = std::fs::File::open(&p).unwrap();
        let e = zip_entries(&mut f).unwrap();
        assert_eq!(e.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["vazio.txt", "pasta/ção.bin"]);
        let mut out = Vec::new();
        zip_read(&mut f, &e[1], &mut out).unwrap();
        assert!(out == big);
        assert!(e[1].csize < e[1].size);
        assert_eq!(crc32(0, b"123456789"), 0xCBF4_3926);
        // Outro leitor (o tar do Windows, libarchive) abre e confere o CRC.
        let tar = Path::new(r"C:\Windows\System32\tar.exe");
        if tar.exists() {
            let x = dir.join("x");
            std::fs::create_dir_all(&x).unwrap();
            let ok = std::process::Command::new(tar).arg("-xf").arg(&p).arg("-C").arg(&x).status().unwrap();
            assert!(ok.success());
            assert!(std::fs::read(x.join("pasta").join("ção.bin")).unwrap() == big);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn caminhos_portaveis() {
        let dir = std::env::temp_dir().join(format!("prisma-saves-path-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("jogo").join("save")).unwrap();
        std::fs::create_dir_all(dir.join("ids").join("111")).unwrap();
        std::fs::create_dir_all(dir.join("ids").join("222").join("slots")).unwrap();
        std::fs::write(dir.join("jogo").join("save").join("a.sav"), b"1").unwrap();
        std::fs::write(dir.join("jogo").join("save").join("b.txt"), b"2").unwrap();
        let g = SaveGame { name: "x".into(), paths: vec![], install_dir: dir.join("jogo").display().to_string(), steam_appid: 0 };
        assert_eq!(resolve("<path-to-game>\\save", &g), Some(dir.join("jogo").join("save")));
        assert_eq!(spot("<path-to-game>\\save\\*.sav", &g), Some(Spot::Pattern(dir.join("jogo").join("save"), "*.sav".into())));
        assert_eq!(spot("<path-to-game>\\save\\b.txt", &g), Some(Spot::File(dir.join("jogo").join("save"), "b.txt".into())));
        let ids = SaveGame { install_dir: dir.join("ids").display().to_string(), ..g.clone() };
        assert_eq!(resolve("<path-to-game>\\<user-id>\\slots", &ids), Some(dir.join("ids").join("222").join("slots")));
        assert_eq!(resolve("<path-to-game>\\<user-id>\\outra", &ids), None, "duas contas e nenhuma com o caminho");
        assert_eq!(resolve("<path-to-game>\\save", &SaveGame::default()), None);
        assert_eq!(resolve("%PRISMA_NAO_EXISTE_X%\\a", &g), None);
        let fwd = SaveGame { install_dir: dir.join("jogo").display().to_string().replace('\\', "/"), paths: vec!["<path-to-game>\\save".into()], ..g.clone() };
        assert_eq!(gather(&fwd).unwrap().len(), 2, "barra normal no caminho que o launcher manda");
        let mut g2 = g.clone();
        g2.paths = vec!["<path-to-game>\\save\\*.sav".into(), "<path-to-game>\\save".into()];
        let f = gather(&g2).unwrap();
        assert_eq!(f.iter().map(|x| (x.root, x.rel.as_str())).collect::<Vec<_>>(), [(0, "a.sav"), (1, "a.sav"), (1, "b.txt")]);
        let d1 = digest(&f).unwrap();
        // Data diferente, mesmo conteúdo: mesmo hash.
        std::fs::write(dir.join("jogo").join("save").join("b.txt"), b"2").unwrap();
        assert_eq!(digest(&gather(&g2).unwrap()).unwrap(), d1);
        std::fs::write(dir.join("jogo").join("save").join("b.txt"), b"3").unwrap();
        assert_ne!(digest(&gather(&g2).unwrap()).unwrap(), d1);
        assert_eq!(entry_dir("<path-to-game>\\save\\*.sav"), "[path-to-game]/save");
        assert_eq!(entry_dir("%APPDATA%\\Jogo"), "%APPDATA%/Jogo");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restaurar_dois_caminhos_na_mesma_pasta() {
        let dir = std::env::temp_dir().join(format!("prisma-saves-apply-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let save = dir.join("jogo").join("save");
        std::fs::create_dir_all(&save).unwrap();
        std::fs::write(save.join("a.sav"), b"1").unwrap();
        std::fs::write(save.join("b.txt"), b"2").unwrap();
        let g = SaveGame {
            name: "x".into(),
            paths: vec!["<path-to-game>\\save\\*.sav".into(), "<path-to-game>\\save".into()],
            install_dir: dir.join("jogo").display().to_string(),
            steam_appid: 0,
        };
        let files = gather(&g).unwrap();
        let d = digest(&files).unwrap();
        let mfiles: Vec<MFile> = files
            .iter()
            .map(|f| MFile { root: f.root, rel: f.rel.clone(), entry: format!("e{}/{}", f.root, f.rel), size: f.size, sha256: f.sha.clone(), mtime: f.mtime })
            .collect();
        let m = Manifest { game: "x".into(), pc: "PC".into(), taken_at: 0, digest: d.clone(), paths: g.paths.clone(), files: mfiles };
        let zip = dir.join("slot.zip");
        let mut z = ZipOut::create(&zip).unwrap();
        z.add(MANIFEST, &mut serde_json::to_vec(&m).unwrap().as_slice()).unwrap();
        for (f, mf) in files.iter().zip(&m.files) {
            z.add(&mf.entry, &mut std::fs::read(&f.abs).unwrap().as_slice()).unwrap();
        }
        z.finish().unwrap();
        std::fs::write(save.join("a.sav"), b"9").unwrap();
        std::fs::write(save.join("b.txt"), b"8").unwrap();
        // Arquivo que o slot não tem: sai, e volta na lista (nas duas raízes que o cobrem).
        std::fs::write(save.join("c.sav"), b"7").unwrap();
        let s = Saves::new(dir.join("estado"), &["x"], "PC");
        let (got, gone) = s.apply(&zip, &g, &gather(&g).unwrap()).unwrap();
        assert_eq!(got, d);
        assert!(gone.len() == 2 && gone.iter().all(|f| f.rel == "c.sav") && !save.join("c.sav").exists());
        assert_eq!(std::fs::read(save.join("a.sav")).unwrap(), b"1");
        assert_eq!(std::fs::read(save.join("b.txt")).unwrap(), b"2");
        assert!(!dir.join("jogo").join("save.prisma-novo-0").exists() && !dir.join("jogo").join("save.prisma-novo-1").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn emulador_por_data() {
        let local = |rel: &str, size, mtime| super::super::scan::Local { rel: rel.into(), size, mtime };
        let t1 = 133_000_000_000_000_000u64;
        let t2 = t1 + 50_000_000;
        let rem = |size, ft: u64| Remote { id: "r".into(), size, modified: rfc3339(ft), ..Default::default() };
        let remote: HashMap<String, Remote> = [("a.srm".to_string(), rem(10, t1)), ("b.srm".to_string(), rem(10, t2)), ("so-drive.srm".to_string(), rem(1, t1))].into();
        let disk = vec![local("A.srm", 10, t2), local("b.srm", 10, t1), local("novo.srm", 3, t1), local("igual.srm", 1, t1)];
        let up: Vec<String> = emu_plan(&disk, &remote, true).into_iter().map(|x| x.0).collect();
        // Novo ou mais novo no PC sobe; mais novo no Drive (b.srm) fica.
        assert_eq!(up, ["A.srm", "novo.srm", "igual.srm"]);
        let down: Vec<String> = emu_plan(&disk, &remote, false).into_iter().map(|x| x.0).collect();
        assert_eq!(down, ["b.srm", "so-drive.srm"]);
        // Mesmo tamanho e mesma data: o mesmo arquivo, nada anda.
        let same: HashMap<String, Remote> = [("a.srm".to_string(), rem(10, t2))].into();
        assert!(emu_plan(&disk[..1], &same, true).is_empty() && emu_plan(&disk[..1], &same, false).is_empty());
    }

    #[test]
    fn n_no_drive() {
        let mut c = Config::default();
        c.games.insert("A".into(), GameCfg { keep: Some(3), ..Default::default() });
        c.games.insert("B".into(), GameCfg::default());
        // Primeiro envio: o que este PC tem.
        let mut sh = Shared::of(&c);
        assert_eq!(sh, Shared { keep: Some(10), games: [("A".to_string(), 3)].into() });
        // Muda só o pedido; 0 num jogo volta ao geral; o geral nunca vira 0.
        sh.set(Some("B"), Some(5));
        sh.set(Some("A"), Some(0));
        sh.set(None, Some(0));
        assert_eq!(sh, Shared { keep: Some(10), games: [("B".to_string(), 5)].into() });
        sh.set(None, Some(4000));
        // O outro PC: tudo o que veio do Drive vale lá.
        let mut other = Config::default();
        other.games.insert("A".into(), GameCfg { keep: Some(3), ..Default::default() });
        sh.apply(&mut other);
        assert_eq!((other.keep, other.games["A"].keep, other.games["B"].keep), (1000, None, Some(5)));
    }

    #[test]
    fn modo_da_steam() {
        let dir = std::env::temp_dir().join(format!("prisma-teste-modo-{}", std::process::id()));
        let s = Saves::new(dir.clone(), &["x"], "PC");
        let steam = SaveGame { name: "S".into(), steam_appid: 7, ..Default::default() };
        let gog = SaveGame { name: "G".into(), ..Default::default() };
        let t = |g: &SaveGame| SaveTarget::Game(g.clone());
        // Padrão: junto; fora da Steam, sempre só o launcher.
        assert_eq!(s.mode(&steam), SteamMode::Together);
        assert_eq!(s.mode(&gog), SteamMode::LauncherOnly);
        // Ligar abre o Enable; trocar o geral realinha os jogos ligados que seguem o geral.
        assert!(matches!(s.config(Some(&t(&steam)), Some(true), None, None, None).1, Some(Job::Enable(_))));
        let (r, job) = s.config(None, None, None, Some(SteamMode::LauncherOnly), None);
        assert!(matches!(job, Some(Job::Align(ref v)) if v.len() == 1 && v[0].name == "S"));
        assert!(matches!(r, Reply::SaveConfig { steam_mode_default: SteamMode::LauncherOnly, .. }));
        assert_eq!(s.mode(&steam), SteamMode::LauncherOnly);
        // O do jogo vence o geral; `General` volta a seguir o geral.
        let (r, job) = s.config(Some(&t(&steam)), None, None, Some(SteamMode::Together), None);
        assert!(matches!(job, Some(Job::Align(_))) && matches!(r, Reply::SaveConfig { steam_mode: Some(SteamMode::Together), .. }));
        assert_eq!(s.mode(&steam), SteamMode::Together);
        assert!(s.config(None, None, None, Some(SteamMode::Together), None).1.is_none(), "nenhum jogo ligado segue o geral: nada a realinhar");
        let (r, _) = s.config(Some(&t(&steam)), None, None, Some(SteamMode::General), None);
        assert!(matches!(r, Reply::SaveConfig { steam_mode: None, .. }));
        assert_eq!(s.mode(&steam), SteamMode::Together);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn nome_do_pc_persiste_e_valida() {
        let dir = std::env::temp_dir().join(format!("prisma-teste-pc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let s = Saves::new(dir.clone(), &["x"], "PADRAO");
        assert_eq!(s.pc(), "PADRAO");
        let (r, job) = s.config(None, None, None, None, Some("PC-SALA"));
        assert!(job.is_none());
        assert!(matches!(r, Reply::SaveConfig { ref pc, .. } if pc == "PC-SALA"));
        assert_eq!(s.pc(), "PC-SALA");
        // Reabrindo do disco mantém o nome salvo.
        let s2 = Saves::new(dir.clone(), &["x"], "OUTRO");
        assert_eq!(s2.pc(), "PC-SALA");
        // Validação de caracteres e limites.
        assert_eq!(clean_pc("  Meu PC  ").as_deref(), Some("Meu PC"));
        for bad in ["", "   ", ".", "..", "PC.", "a\\b", "a:b", "PC (antes de restaurar)"] {
            assert_eq!(clean_pc(bad), None, "{bad}");
        }
        assert_eq!(clean_pc(&"a".repeat(41)), None);
        assert_eq!(clean_pc(&"a".repeat(40)).as_deref(), Some("a".repeat(40).as_str()));
        let g = SaveTarget::Game(SaveGame { name: "J".into(), steam_appid: 0, paths: Vec::new(), install_dir: String::new() });
        assert!(config_pc_req(Some(&g), Some("PC")).is_err());
        assert_eq!(config_pc_req(None, Some("  PC-2 ")), Ok(Some("PC-2".into())));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn nuvem_da_steam() {
        let base = "\"UserRoamingConfigStore\"\n{\n\t\"Software\"\n\t{\n\t\t\"Valve\"\n\t\t{\n\t\t\t\"Steam\"\n\t\t\t{\n\t\t\t\t\"apps\"\n\t\t\t\t{\n\t\t\t\t\t\"10\"\n\t\t\t\t\t{\n\t\t\t\t\t\t\"cloudenabled\"\t\t\"1\"\n\t\t\t\t\t}\n\t\t\t\t}\n\t\t\t}\n\t\t}\n\t}\n}\n";
        let t = set_cloud(base, 10, false).unwrap();
        assert!(t.contains("\"cloudenabled\"\t\t\"0\"") && !t.contains("\"1\""));
        assert_eq!(set_cloud(&t, 10, false).unwrap(), t, "já desligado: igual");
        // App que não está na lista: entra um bloco novo dentro de `apps`.
        let t2 = set_cloud(base, 20, false).unwrap();
        let toks = vdf_tokens(&t2);
        assert_eq!(toks.iter().filter(|t| matches!(t, Tok::Open(_))).count(), toks.iter().filter(|t| matches!(t, Tok::Close(_))).count());
        assert!(t2.contains("\t\t\t\t\t\"20\"\n\t\t\t\t\t{\n\t\t\t\t\t\t\"cloudenabled\"\t\t\"0\"\n\t\t\t\t\t}\n"), "{t2}");
        assert!(set_cloud(&t2, 10, true).unwrap().contains("\"10\"\n\t\t\t\t\t{\n\t\t\t\t\t\t\"cloudenabled\"\t\t\"1\""));
        // Sem `apps` nem `Steam`: cria os dois.
        let small = "\"UserRoamingConfigStore\"\n{\n\t\"Software\"\n\t{\n\t\t\"Valve\"\n\t\t{\n\t\t}\n\t}\n}\n";
        let t3 = set_cloud(small, 7, false).unwrap();
        assert!(t3.contains("\t\t\t\"Steam\"\n\t\t\t{\n\t\t\t\t\"apps\"\n\t\t\t\t{\n\t\t\t\t\t\"7\"\n"), "{t3}");
        assert_eq!(set_cloud(&t3, 7, false).unwrap(), t3);
        assert!(set_cloud("\"a\"\n{\n", 7, false).is_none(), "quebrado não muda");
    }

    #[test]
    fn baixar_nunca_grava_por_cima() {
        let dir = std::env::temp_dir().join(format!("prisma-saves-baixar-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(free_path(&dir, "J - s"), dir.join("J - s.zip"));
        std::fs::write(dir.join("J - s.zip"), b"1").unwrap();
        std::fs::write(dir.join("J - s (2).zip"), b"2").unwrap();
        assert_eq!(free_path(&dir, "J - s"), dir.join("J - s (3).zip"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nuvem_da_steam_traz_de_volta() {
        let vdf = "\"1148130\"\n{\n\t\"ChangeNumber\"\t\t\"12\"\n\t\"Sigil Games/Divinum/save_r0.sav\"\n\t{\n\t\t\"root\"\t\t\"12\"\n\t}\n\t\"Sigil Games/Divinum/save_r4.sav\"\n\t{\n\t\t\"root\"\t\t\"12\"\n\t}\n}\n";
        // Apagado da nuvem (`persiststate` 2): não volta.
        let vdf = vdf.replace("}\n}\n", "}\n\t\"Sigil Games/Divinum/velho.sav\"\n\t{\n\t\t\"persiststate\"\t\t\"2\"\n\t}\n}\n");
        let names = cloud_names(&vdf);
        assert_eq!(names, ["Sigil Games/Divinum/save_r0.sav", "Sigil Games/Divinum/save_r4.sav"]);
        let f = |rel: &str| LocalFile { root: 0, rel: rel.into(), abs: PathBuf::from(format!(r"\\?\C:\U\AppData\LocalLow\Sigil Games\Divinum\{rel}")), size: 1, mtime: 0, sha: String::new() };
        // Duas raízes cobrindo o mesmo arquivo: um aviso só.
        assert_eq!(in_cloud(&names, &[f("SAVE_R0.sav"), f("SAVE_R0.sav"), f("save_r0.sav.bak"), f("Player.log")]), ["SAVE_R0.sav"]);
        // Ao religar: o que a nuvem tem e falta na pasta.
        let base = std::env::temp_dir().join(format!("prisma-saves-missing-{}", std::process::id()));
        let dir = base.join("Sigil Games").join("Divinum");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("save_r4.sav"), b"1").unwrap();
        assert_eq!(missing(&names, &[dir.clone()]), ["save_r0.sav"]);
        assert!(missing(&names, &[base.join("Outro")]).is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn lista_jogos_e_emuladores_no_drive() {
        struct Fake(HashMap<String, Vec<Remote>>);
        impl Provider for Fake {
            fn root(&self) -> &str { "root" }
            fn mkdir(&self, _: &str, _: &str) -> Result<String, String> { unreachable!() }
            fn list(&self, parent: &str) -> Result<Vec<Remote>, String> {
                Ok(self.0.get(parent).cloned().unwrap_or_default())
            }
            fn upload(&self, _: &Up, _: &Ctl) -> Result<(Remote, [u8; 32]), String> { unreachable!() }
            fn trash(&self, _: &str) -> Result<(), String> { unreachable!() }
        }
        let dir = |id: &str, name: &str| Remote { id: id.into(), name: name.into(), dir: true, ..Default::default() };
        let file = |id: &str, name: &str| Remote { id: id.into(), name: name.into(), dir: false, ..Default::default() };
        let base = std::env::temp_dir().join(format!("prisma-saves-games-{}", std::process::id()));
        let s = Saves::new(base.clone(), &["Game Saves"], "PC");
        let empty = Fake([("root".into(), vec![])].into());
        assert_eq!(s.list_games(&empty).unwrap(), (vec![], vec![]));
        let fake = Fake(
            [
                ("root".into(), vec![dir("gs", "Game Saves")]),
                ("gs".into(), vec![dir("pc", PC_DIR), dir("emu", EMU_DIR), file("cfg", SHARED)]),
                ("pc".into(), vec![dir("g2", "zelda"), dir("g1", "Elden Ring"), file("junk", "readme.txt")]),
                ("emu".into(), vec![dir("e2", "RetroArch"), dir("e1", "pcsx2")]),
            ]
            .into(),
        );
        assert_eq!(
            s.list_games(&fake).unwrap(),
            (vec!["Elden Ring".into(), "zelda".into()], vec!["pcsx2".into(), "RetroArch".into()])
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn slots_e_games_assincronos_com_drive_falso() {
        struct Fake {
            items: HashMap<String, Vec<Remote>>,
            fail_on: Option<String>,
        }
        impl Provider for Fake {
            fn root(&self) -> &str { "root" }
            fn mkdir(&self, _: &str, _: &str) -> Result<String, String> { Ok("gs".into()) }
            fn list(&self, parent: &str) -> Result<Vec<Remote>, String> {
                if self.fail_on.as_deref() == Some(parent) {
                    return Err("rede indisponível".into());
                }
                Ok(self.items.get(parent).cloned().unwrap_or_default())
            }
            fn upload(&self, _: &Up, _: &Ctl) -> Result<(Remote, [u8; 32]), String> { unreachable!() }
            fn trash(&self, _: &str) -> Result<(), String> { unreachable!() }
        }
        let dir = |id: &str, name: &str| Remote { id: id.into(), name: name.into(), dir: true, ..Default::default() };
        let zip = |id: &str, name: &str| Remote {
            id: id.into(),
            name: name.into(),
            modified: "2026-12-01T10:00:00.000Z".into(),
            size: 123,
            digest: "abc".into(),
            label: "Chefe".into(),
            pinned: true,
            ..Default::default()
        };
        let base = std::env::temp_dir().join(format!("prisma-saves-async-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let s = Saves::new(base.clone(), &["Game Saves"], "PC");
        let fake = Fake {
            items: [
                ("root".into(), vec![dir("gs", "Game Saves")]),
                ("gs".into(), vec![dir("pc", PC_DIR), dir("emu", EMU_DIR)]),
                ("pc".into(), vec![dir("g1", "Elden Ring"), dir("g2", "zelda")]),
                ("emu".into(), vec![dir("e1", "pcsx2")]),
                ("g1".into(), vec![zip("z1", &slot_name("2026-12-01 07-00-00", "PC", false))]),
            ]
            .into(),
            fail_on: None,
        };

        let jobs = Mutex::new(Jobs::default());
        let rx_slot = Mutex::new(None);
        let ask = |req: &Request, logged_in: bool| -> Option<Reply> {
            let mut submit_local = |k: &str, j: Job| -> u64 {
                let (id, rx) = jobs.lock().unwrap().enqueue(k, j);
                if let Some(rx) = rx {
                    *rx_slot.lock().unwrap() = Some(rx);
                }
                id
            };
            let mut status_local = |id: u64| jobs.lock().unwrap().status(id);
            answer_async(req, logged_in, &mut submit_local, &mut status_local)
        };

        // Nome vazio ou sem login recusa na hora, sem abrir trabalho.
        assert!(matches!(
            ask(&Request::SaveSlotsJob { game: String::new() }, true),
            Some(Reply::Failed { ref code, .. }) if code == fail::INVALID
        ));
        assert!(matches!(
            ask(&Request::SaveSlotsJob { game: "Elden Ring".into() }, false),
            Some(Reply::Failed { ref code, .. }) if code == fail::NO_LOGIN
        ));
        assert!(matches!(
            ask(&Request::SaveGamesJob, false),
            Some(Reply::Failed { ref code, .. }) if code == fail::NO_LOGIN
        ));

        // Pedidos válidos respondem imediatamente `SaveJob { state: Busy }` sem esperar o Drive.
        let Reply::SaveJob { job: j_slots, state: SaveState::Busy } = ask(&Request::SaveSlotsJob { game: "Elden Ring".into() }, true).unwrap() else {
            panic!("esperava Busy para SaveSlotsJob");
        };
        let Reply::SaveJob { job: j_empty, state: SaveState::Busy } = ask(&Request::SaveSlotsJob { game: "Sem Slots".into() }, true).unwrap() else {
            panic!("esperava Busy para SaveSlotsJob vazio");
        };
        let Reply::SaveJob { job: j_games, state: SaveState::Busy } = ask(&Request::SaveGamesJob, true).unwrap() else {
            panic!("esperava Busy para SaveGamesJob");
        };
        // `SaveSlotsJob` depois de `SaveSlotEdit` não junta no trabalho anterior (mantém ordem FIFO).
        let Reply::SaveJob { job: j_edit, .. } = ask(&Request::SaveSlotEdit { game: "Elden Ring".into(), slot: "z".into(), label: None, pinned: None }, true).unwrap() else {
            panic!();
        };
        let Reply::SaveJob { job: j_slots_after, .. } = ask(&Request::SaveSlotsJob { game: "Elden Ring".into() }, true).unwrap() else {
            panic!();
        };
        assert_ne!(j_slots, j_slots_after);
        assert!(j_slots_after > j_edit);

        // Executa os trabalhos pendentes contra o Drive falso e confere `SaveStatus`.
        let rx = rx_slot.lock().unwrap().take().unwrap();
        while let Ok((id, job)) = rx.try_recv() {
            jobs.lock().unwrap().running = id;
            let st = run(&s, &fake, job);
            jobs.lock().unwrap().finish(id, st);
        }

        match ask(&Request::SaveStatus { job: j_slots }, true).unwrap() {
            Reply::SaveJob { job, state: SaveState::Done { slots: Some(v), games: None, emulators: None, .. } } if job == j_slots => {
                assert_eq!(v.len(), 1);
                assert_eq!(v[0].label.as_deref(), Some("Chefe"));
                assert!(v[0].pinned);
            }
            other => panic!("{other:?}"),
        }
        match ask(&Request::SaveStatus { job: j_empty }, true).unwrap() {
            Reply::SaveJob { job, state: SaveState::Done { slots: Some(v), games: None, emulators: None, .. } } if job == j_empty => {
                assert!(v.is_empty(), "jogo sem pasta deve devolver Some([])");
            }
            other => panic!("{other:?}"),
        }
        match ask(&Request::SaveStatus { job: j_games }, true).unwrap() {
            Reply::SaveJob { job, state: SaveState::Done { slots: None, games: Some(g), emulators: Some(e), .. } } if job == j_games => {
                assert_eq!(g, ["Elden Ring", "zelda"]);
                assert_eq!(e, ["pcsx2"]);
            }
            other => panic!("{other:?}"),
        }

        // Drive vazio devolve Some([]) em ambos; falha do Drive vira `SaveState::Failed { code: "drive" }`.
        let empty = Fake { items: [("root".into(), vec![])].into(), fail_on: None };
        assert!(matches!(
            run(&s, &empty, Job::Games),
            SaveState::Done { slots: None, games: Some(ref g), emulators: Some(ref e), .. } if g.is_empty() && e.is_empty()
        ));
        let broken = Fake { items: fake.items.clone(), fail_on: Some("gs".into()) };
        assert!(matches!(run(&s, &broken, Job::Games), SaveState::Failed { ref code, .. } if code == fail::DRIVE));
        assert!(matches!(run(&s, &broken, Job::Slots("Elden Ring".into())), SaveState::Failed { ref code, .. } if code == fail::DRIVE));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn fit_save_reply_truncates_oversized_replies() {
        let slots: Vec<prisma_link::SaveSlot> = (0..600)
            .map(|i| prisma_link::SaveSlot {
                name: format!("slot-{i}"),
                pc: "PC".into(),
                taken_at: 1_700_000_000,
                size: 1024,
                label: Some("Rótulo longo de teste para ocupar espaço no quadro JSON".into()),
                pinned: false,
                before_restore: false,
                same_as_local: false,
            })
            .collect();
        let mut r1 = Reply::SaveSlots { slots: slots.clone() };
        fit_save_reply(&mut r1);
        assert!(serde_json::to_vec(&r1).unwrap().len() <= SAFE_SAVE_FRAME);
        assert!(matches!(r1, Reply::SaveSlots { ref slots } if !slots.is_empty()));

        let games: Vec<String> = (0..3000).map(|i| format!("Jogo muito longo numero {i} com nome grande")).collect();
        let mut r2 = Reply::SaveGames { games: games.clone(), emulators: vec!["pcsx2".into()] };
        fit_save_reply(&mut r2);
        assert!(serde_json::to_vec(&r2).unwrap().len() <= SAFE_SAVE_FRAME);
        assert!(matches!(r2, Reply::SaveGames { ref games, .. } if !games.is_empty()));

        let mut r3 = Reply::SaveJob {
            job: 1,
            state: SaveState::Done {
                slot: None,
                files: 0,
                states: 0,
                state_from: None,
                steam_back: Vec::new(),
                path: None,
                slots: Some(slots),
                games: None,
                emulators: None,
            },
        };
        fit_save_reply(&mut r3);
        assert!(serde_json::to_vec(&r3).unwrap().len() <= SAFE_SAVE_FRAME);

        assert!(matches!(
            answer(&Request::SaveSlots { game: "  ".into() }),
            Some(Reply::Failed { ref code, .. }) if code == fail::INVALID
        ));
    }

    #[test]
    fn backup_pack_uploads_directly_and_deduplicates() {
        struct FakePack {
            slots: std::sync::Mutex<Vec<Remote>>,
            uploads: std::sync::Mutex<Vec<(PathBuf, u64, Option<String>)>>,
        }
        impl Provider for FakePack {
            fn root(&self) -> &str { "root" }
            fn mkdir(&self, _: &str, name: &str) -> Result<String, String> { Ok(format!("dir:{name}")) }
            fn list(&self, _: &str) -> Result<Vec<Remote>, String> { Ok(self.slots.lock().unwrap().clone()) }
            fn upload(&self, up: &Up, _: &Ctl) -> Result<(Remote, [u8; 32]), String> {
                self.uploads.lock().unwrap().push((up.path.to_path_buf(), up.size, up.digest.map(str::to_string)));
                let r = Remote {
                    id: "slot-1".into(),
                    name: up.name.into(),
                    size: up.size,
                    digest: up.digest.unwrap_or_default().into(),
                    modified: "2026-12-17T12:00:00.000Z".into(),
                    ..Default::default()
                };
                self.slots.lock().unwrap().push(r.clone());
                Ok((r, [0u8; 32]))
            }
            fn trash(&self, _: &str) -> Result<(), String> { Ok(()) }
        }

        let base = std::env::temp_dir().join(format!("prisma-saves-pack-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let state_dir = base.join("state");
        std::fs::create_dir_all(&state_dir).unwrap();
        let pack = base.join("vp_texturas.zip");
        std::fs::write(&pack, b"PK\x05\x06fake-pack-bytes").unwrap();

        let s = Saves::new(state_dir, &["Prisma Backup Teste", "Game Saves"], "PC1");
        let fake = FakePack { slots: Default::default(), uploads: Default::default() };

        let slot = s.backup_pack(&fake, "vp", "texturas", pack.to_str().unwrap(), "digest-1").unwrap();
        assert!(slot.is_some());
        assert_eq!(slot.as_ref().unwrap().size, 19);
        assert_eq!(fake.uploads.lock().unwrap().as_slice(), [(pack.clone(), 19, Some("digest-1".into()))]);

        // Mesma digest não sobe duplicado no Drive.
        let dup = s.backup_pack(&fake, "vp", "texturas", pack.to_str().unwrap(), "digest-1").unwrap();
        assert!(dup.is_none());
        assert_eq!(fake.uploads.lock().unwrap().len(), 1);

        // Entradas inválidas e via `answer_async` + `run`.
        assert!(matches!(s.backup_pack(&fake, "", "texturas", pack.to_str().unwrap(), "d"), Err((fail::INVALID, _))));
        assert!(matches!(s.backup_pack(&fake, "vp", "texturas", base.join("missing.zip").to_str().unwrap(), "d"), Err((fail::INVALID, _))));

        let empty_pack = base.join("empty.zip");
        std::fs::write(&empty_pack, b"").unwrap();
        assert!(matches!(s.backup_pack(&fake, "vp", "texturas", empty_pack.to_str().unwrap(), "d"), Err((fail::INVALID, _))));

        let jobs = Mutex::new(Jobs::default());
        let mut submit_fn = |k: &str, job: Job| jobs.lock().unwrap().enqueue(k, job).0;
        let mut status_fn = |id: u64| jobs.lock().unwrap().status(id);
        let req_bad = Request::BackupUploadPack { slug: " ".into(), kind: "t".into(), pack_path: "x".into(), digest_blake3: "d".into() };
        assert!(matches!(answer_async(&req_bad, true, &mut submit_fn, &mut status_fn), Some(Reply::Failed { ref code, .. }) if code == fail::INVALID));

        let req_ok1 = Request::BackupUploadPack { slug: "vp".into(), kind: "texturas".into(), pack_path: pack.to_string_lossy().into_owned(), digest_blake3: "digest-2".into() };
        let req_ok2 = Request::BackupUploadPack { slug: "vp".into(), kind: "texturas".into(), pack_path: pack.to_string_lossy().into_owned(), digest_blake3: "digest-3".into() };
        let j1 = match answer_async(&req_ok1, true, &mut submit_fn, &mut status_fn) {
            Some(Reply::BackupJob { job, state: SaveState::Busy }) => job,
            other => panic!("{other:?}"),
        };
        let j2 = match answer_async(&req_ok2, true, &mut submit_fn, &mut status_fn) {
            Some(Reply::BackupJob { job, state: SaveState::Busy }) => job,
            other => panic!("{other:?}"),
        };
        assert_ne!(j1, j2, "dois BackupUploadPack na fila não podem colidir nem descartar o segundo");

        // Ao terminar `run` com BackupPack, `paths` no config permanece vazio para evitar re-zip na aba Saves.
        let st = run(&s, &fake, Job::BackupPack { slug: "vp".into(), kind: "texturas".into(), pack_path: pack.to_string_lossy().into_owned(), digest_blake3: "digest-2".into() });
        assert!(matches!(st, SaveState::Done { slot: Some(_), .. }));
        assert!(s.cfg.lock().unwrap().games["GameTranslation - vp (texturas)"].game.paths.is_empty());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn saves_10x_pending_keep_zip_verify_diff_e_registry_allowlist() {
        // 1) Allowlist estrita de HKCU\Software\... bloqueia Run, Policies, Classes e traversal.
        assert_eq!(allowed_hkcu_path(r"HKCU\Software\MeuEstudio\Jogo1").as_deref(), Some(r"Software\MeuEstudio\Jogo1"));
        assert_eq!(allowed_hkcu_path(r"HKEY_CURRENT_USER/Software/Indie/Save").as_deref(), Some(r"Software\Indie\Save"));
        assert_eq!(allowed_hkcu_path(r"HKCU\Software"), None);
        assert_eq!(allowed_hkcu_path(r"HKLM\Software\Jogo"), None);
        assert_eq!(allowed_hkcu_path(r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run"), None);
        assert_eq!(allowed_hkcu_path(r"HKCU\Software\Microsoft\Windows\CurrentVersion\Policies\System"), None);
        assert_eq!(allowed_hkcu_path(r"HKCU\Software\Classes\.exe"), None);
        assert_eq!(allowed_hkcu_path(r"HKCU\Software\Jogo\..\Policies"), None);
        assert_eq!(allowed_hkcu_path(r"%APPDATA%\Jogo"), None);

        // 2) Round-trip de serialização de RegSnapshot e Base64.
        let snap = RegSnapshot {
            roots: vec![RegKeyDump {
                path: r"Software\PrismaTeste\Save".into(),
                values: vec![RegValue { name: "Level".into(), reg_type: 4, data_b64: crate::sys::quick::b64(&[1, 0, 0, 0]) }],
                subkeys: vec![],
            }],
        };
        let json = serde_json::to_string(&snap).unwrap();
        let parsed: RegSnapshot = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, snap);
        assert_eq!(b64_decode(&parsed.roots[0].values[0].data_b64), Some(vec![1, 0, 0, 0]));

        // 3) Persistência imediata de `pending_keep` sobrevive a reinício antes do Drive.
        let base = std::env::temp_dir().join(format!("prisma-saves-10x-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let s1 = Saves::new(base.join("state"), &["Game Saves"], "PC");
        s1.record_pending_keep(None, 25);
        s1.record_pending_keep(Some("Hollow Knight"), 40);
        let s2 = Saves::new(base.join("state"), &["Game Saves"], "PC");
        assert_eq!(s2.keep(""), 25);
        assert_eq!(s2.keep("Hollow Knight"), 40);
        assert_eq!(s2.pending_keeps().len(), 2);

        // 4) `verify_zip_integrity` rejeita SHA-256 adulterado ANTES de tocar na pasta live, e `diff_slot_summary` lista diffs.
        let save_dir = base.join("jogo").join("save");
        std::fs::create_dir_all(&save_dir).unwrap();
        std::fs::write(save_dir.join("a.sav"), b"local-igual").unwrap();
        std::fs::write(save_dir.join("b.sav"), b"local-mudou").unwrap();
        std::fs::write(save_dir.join("extra.sav"), b"so-local").unwrap();

        let g = SaveGame { name: "J".into(), paths: vec!["<path-to-game>\\save".into()], install_dir: base.join("jogo").display().to_string(), steam_appid: 0 };
        let h_a = hex(&crate::sys::Sha::digest(b"local-igual").unwrap());
        let h_b_slot = hex(&crate::sys::Sha::digest(b"slot-antigo").unwrap());
        let h_c = hex(&crate::sys::Sha::digest(b"so-slot").unwrap());
        let m = Manifest {
            game: "J".into(),
            pc: "PC".into(),
            taken_at: 1,
            digest: "d1".into(),
            paths: g.paths.clone(),
            files: vec![
                MFile { root: 0, rel: "a.sav".into(), entry: "s/a.sav".into(), size: 11, sha256: h_a.clone(), mtime: 0 },
                MFile { root: 0, rel: "b.sav".into(), entry: "s/b.sav".into(), size: 11, sha256: h_b_slot, mtime: 0 },
                MFile { root: 0, rel: "c.sav".into(), entry: "s/c.sav".into(), size: 7, sha256: h_c, mtime: 0 },
            ],
        };
        let good_zip = base.join("good.zip");
        let mut z = ZipOut::create(&good_zip).unwrap();
        z.add(MANIFEST, &mut serde_json::to_vec(&m).unwrap().as_slice()).unwrap();
        z.add("s/a.sav", &mut &b"local-igual"[..]).unwrap();
        z.add("s/b.sav", &mut &b"slot-antigo"[..]).unwrap();
        z.add("s/c.sav", &mut &b"so-slot"[..]).unwrap();
        z.finish().unwrap();

        assert!(verify_zip_integrity(&good_zip).is_ok());
        let diff = diff_slot_summary(&good_zip, &g).unwrap();
        assert_eq!(diff.unchanged, 1);
        assert_eq!(diff.added, vec!["c.sav"]);
        assert_eq!(diff.modified, vec!["b.sav"]);
        assert_eq!(diff.removed, vec!["extra.sav"]);

        // ZIP com hash divergente do manifesto é rejeitado antes de tocar no save ao vivo.
        let bad_zip = base.join("bad.zip");
        let mut z2 = ZipOut::create(&bad_zip).unwrap();
        z2.add(MANIFEST, &mut serde_json::to_vec(&m).unwrap().as_slice()).unwrap();
        z2.add("s/a.sav", &mut &b"ADULTERADO!"[..]).unwrap();
        z2.add("s/b.sav", &mut &b"slot-antigo"[..]).unwrap();
        z2.add("s/c.sav", &mut &b"so-slot"[..]).unwrap();
        z2.finish().unwrap();
        assert!(verify_zip_integrity(&bad_zip).is_err());
        assert!(s2.apply(&bad_zip, &g, &gather(&g).unwrap()).is_err());
        assert_eq!(std::fs::read(save_dir.join("a.sav")).unwrap(), b"local-igual");

        // 5) Zip-slip (`..\escape.sav`) e subchave de registro escapando da raiz são bloqueados em `verify_zip_integrity`.
        let slip_zip = base.join("slip.zip");
        let m_slip = Manifest {
            game: m.game.clone(),
            pc: m.pc.clone(),
            taken_at: m.taken_at,
            digest: m.digest.clone(),
            paths: m.paths.clone(),
            files: vec![MFile { root: 0, rel: r"..\escape.sav".into(), entry: "s/a.sav".into(), size: 11, sha256: h_a.clone(), mtime: 0 }],
        };
        let mut z3 = ZipOut::create(&slip_zip).unwrap();
        z3.add(MANIFEST, &mut serde_json::to_vec(&m_slip).unwrap().as_slice()).unwrap();
        z3.add("s/a.sav", &mut &b"local-igual"[..]).unwrap();
        z3.finish().unwrap();
        assert!(verify_zip_integrity(&slip_zip).is_err());

        let bad_reg = RegSnapshot {
            roots: vec![RegKeyDump {
                path: r"Software\MeuEstudio\Jogo1".into(),
                values: vec![],
                subkeys: vec![RegKeyDump {
                    path: r"Software\OutroEstudio\ForaDaRaiz".into(),
                    values: vec![],
                    subkeys: vec![],
                }],
            }],
        };
        assert!(validate_reg_snapshot(&bad_reg).is_err());
        assert_eq!(allowed_hkcu_path(r"HKCU\Software\Microsoft\Windows\CurrentVersion\RunOnce"), None);

        let _ = std::fs::remove_dir_all(&base);
    }
}

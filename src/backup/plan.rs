//! Diferença entre índice, disco e o que o Drive contou (`index::Entry::gone`/`rsha`) → o que enviar, baixar,
//! renomear e mandar para a lixeira, e o estado de cada arquivo, filtrado pelas regras da pasta e pelas
//! proteções. Sem rede e sem disco: tudo testado aqui.
//!
//! Por arquivo (E = índice, o que o Prisma enviou; D = disco; "igual" = tamanho e data de E):
//! - D sem E: novo → envia (`new`). Mesmo tamanho de um E que sumiu do disco → `Move` (o motor confere o hash).
//! - D e E, Drive igual: mudou → envia trocando o conteúdo (`changed`).
//! - D e E, mudou no Drive: D igual → baixa (`download`); D mudou também → conflito (`changed`): o do Drive vira
//!   "nome (conflito AAAA-MM-DD).ext" e o do PC sobe como novo.
//! - D e E, sumiu do Drive: D igual → Lixeira do Windows (`del_local`); senão sobe de novo como novo (`new`).
//! - E sem D: sumiu do Drive também → sai do índice; mudou no Drive ou nunca esteve neste PC (data 0) → baixa
//!   (`download`); senão apagou no PC → lixeira do Drive (`del_remote`), ou sem ela baixa de volta (`download`).
//! - Proteções: pasta ausente → nada; tudo sumido do Drive (pasta do Drive apagada) → nada vai para a Lixeira do
//!   Windows; o limite por rodada (`over_limit`) é do motor.

use std::collections::{HashMap, HashSet};

use super::index::Index;
use super::scan::Local;

/// Regras por pasta, cada uma liga e desliga sozinha.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rules {
    /// Enviar o que é novo no PC.
    pub new: bool,
    /// Enviar o que mudou no PC.
    pub changed: bool,
    /// Apagou no PC → lixeira do Drive.
    pub del_remote: bool,
    /// Apagou no Drive → Lixeira do Windows.
    pub del_local: bool,
    /// Baixar o que só está no Drive (ou mudou lá).
    pub download: bool,
}

impl Default for Rules {
    fn default() -> Rules {
        Rules { new: true, changed: true, del_remote: false, del_local: false, download: false }
    }
}

impl Rules {
    /// "11000": novo, mudou, apagou no PC, apagou no Drive, baixar.
    pub fn text(&self) -> String {
        [self.new, self.changed, self.del_remote, self.del_local, self.download].iter().map(|&b| if b { '1' } else { '0' }).collect()
    }

    pub fn parse(s: &str) -> Rules {
        let b: Vec<bool> = s.chars().map(|c| c == '1').chain(std::iter::repeat(false)).take(5).collect();
        Rules { new: b[0], changed: b[1], del_remote: b[2], del_local: b[3], download: b[4] }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// No PC e no Drive (um arquivo mudado com "enviar mudou" desligado também conta aqui).
    Both,
    /// Só no PC: novo e "enviar novo" desligado.
    LocalOnly,
    /// Só no Drive: enviado antes e não está mais no PC (ou a pasta está ausente), sem regra que aja.
    RemoteOnly,
    /// Vai ser enviado, baixado, renomeado ou mandado para a lixeira.
    Pending,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub rel: String,
    pub size: u64,
    pub status: Status,
}

/// Um envio. `id`: troca o conteúdo do arquivo que já está no Drive. `check`: mesmo tamanho e data diferente,
/// então confere o hash antes (pode nem ter mudado).
#[derive(Clone, Debug, PartialEq)]
pub struct Send {
    pub rel: String,
    pub size: u64,
    pub mtime: u64,
    pub id: Option<String>,
    pub check: bool,
}

/// Novo no PC com o tamanho de arquivos que sumiram do PC (`from`): se o hash bater com um deles, foi
/// renomeado ou movido e o Drive troca o nome e a pasta, sem reenviar.
#[derive(Clone, Debug, PartialEq)]
pub struct Move {
    pub rel: String,
    pub size: u64,
    pub mtime: u64,
    pub from: Vec<String>,
}

/// Um download: `sha` é o que o Drive tem (confere no fim); `rmtime` é o FILETIME do Drive (0 = desconhecido).
#[derive(Clone, Debug, PartialEq)]
pub struct Get {
    pub rel: String,
    pub size: u64,
    pub id: String,
    pub sha: String,
    pub rmtime: u64,
}

#[derive(Debug, Default)]
pub struct Plan {
    /// Pasta ou disco ausente: nada acontece com ela.
    pub absent: bool,
    pub items: Vec<Item>,
    pub sends: Vec<Send>,
    pub moves: Vec<Move>,
    pub gets: Vec<Get>,
    /// Apagou no PC → lixeira do Drive.
    pub trash_drive: Vec<String>,
    /// Apagou no Drive → Lixeira do Windows.
    pub trash_pc: Vec<String>,
    /// Mudou dos dois lados.
    pub conflicts: Vec<String>,
    /// Sumiu dos dois lados: sai do índice.
    pub forget: Vec<String>,
}

/// O que uma rodada faria com outras regras (`simulate`), ou o que espera confirmação (limite; `download` vazio).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sim {
    pub trash_drive: Vec<String>,
    pub trash_pc: Vec<String>,
    pub download: Vec<String>,
}

impl Plan {
    pub fn sim(&self) -> Sim {
        Sim { trash_drive: self.trash_drive.clone(), trash_pc: self.trash_pc.clone(), download: self.gets.iter().map(|g| g.rel.clone()).collect() }
    }
}

/// Exclusões padrão de uma pasta nova.
pub const DEFAULT_EXCL: [&str; 4] = ["Thumbs.db", "desktop.ini", "~$*", "*.tmp"];

/// Varredura com 0 arquivos onde o índice tinha pelo menos isto conta como pasta ausente (disco trocado,
/// pasta esvaziada por engano), nunca como "tudo apagado". Vale igual para tudo sumido do Drive.
pub const MANY: usize = 10;

/// Limite padrão por rodada (decisão 1.1): mais arquivos que isto para a lixeira, dos dois lados juntos, ou
/// mais que esta porcentagem da pasta, espera ela confirmar.
pub const LIMIT_FILES: u32 = 50;
pub const LIMIT_PCT: u8 = 10;

/// `n` arquivos para a lixeira numa pasta de `total` passa do limite (0 desliga cada parte).
pub fn over_limit(n: usize, total: usize, files: u32, pct: u8) -> bool {
    n > 0 && ((files > 0 && n > files as usize) || (pct > 0 && n * 100 > total * pct as usize))
}

/// `*` e `?`, sem diferença de maiúsculas, com zero alocações no heap (caminho rápido ASCII + fallback UTF-8).
pub fn glob(p: &str, s: &str) -> bool {
    if p.is_ascii() && s.is_ascii() {
        return glob_ascii(p.as_bytes(), s.as_bytes());
    }
    glob_utf8(p, s)
}

#[inline]
fn glob_ascii(p: &[u8], s: &[u8]) -> bool {
    let (mut i, mut j, mut star, mut mark) = (0usize, 0usize, None::<usize>, 0usize);
    while j < s.len() {
        if i < p.len() && (p[i] == b'?' || p[i].to_ascii_lowercase() == s[j].to_ascii_lowercase()) {
            i += 1;
            j += 1;
        } else if i < p.len() && p[i] == b'*' {
            star = Some(i);
            mark = j;
            i += 1;
        } else if let Some(st) = star {
            i = st + 1;
            mark += 1;
            j = mark;
        } else {
            return false;
        }
    }
    p[i..].iter().all(|&b| b == b'*')
}

#[inline]
fn char_eq_fold(a: char, b: char) -> bool {
    a == b || a.to_lowercase().eq(b.to_lowercase())
}

/// Case-insensitive Unicode equality matching [`inside`] semantics.
pub fn eq_fold(a: &str, b: &str) -> bool {
    if a.is_ascii() && b.is_ascii() {
        return a.eq_ignore_ascii_case(b);
    }
    let mut ac = a.chars();
    let mut bc = b.chars();
    loop {
        match (ac.next(), bc.next()) {
            (Some(x), Some(y)) if char_eq_fold(x, y) => continue,
            (None, None) => return true,
            _ => return false,
        }
    }
}

/// Strips a matching directory prefix `dir` (plus `'\\'`) from `path` using Unicode
/// case-folding, always slicing on an exact UTF-8 character boundary.
pub fn strip_inside_prefix<'a>(path: &'a str, dir: &str) -> Option<&'a str> {
    if dir.is_empty() {
        return Some(path);
    }
    let mut pc = path.char_indices();
    for dc in dir.chars() {
        let (_, ch) = pc.next()?;
        if !char_eq_fold(ch, dc) {
            return None;
        }
    }
    let (sep_idx, sep_ch) = pc.next()?;
    if sep_ch != '\\' {
        return None;
    }
    Some(&path[sep_idx + 1..])
}

fn glob_utf8(p: &str, s: &str) -> bool {
    let (mut pi, mut si, mut star, mut mark) = (0usize, 0usize, None::<usize>, 0usize);
    while si < s.len() {
        let sc = s[si..].chars().next().unwrap();
        let pc_opt = p[pi..].chars().next();
        if let Some(pc) = pc_opt {
            if pc == '?' || (pc != '*' && char_eq_fold(pc, sc)) {
                pi += pc.len_utf8();
                si += sc.len_utf8();
                continue;
            }
            if pc == '*' {
                star = Some(pi);
                mark = si;
                pi += 1;
                continue;
            }
        }
        if let Some(st) = star {
            pi = st + 1;
            let mc = s[mark..].chars().next().unwrap();
            mark += mc.len_utf8();
            si = mark;
        } else {
            return false;
        }
    }
    p[pi..].bytes().all(|b| b == b'*')
}

/// `rel` é `dir` ou fica dentro dele (caminhos relativos com `\`, sem diferença de maiúsculas, zero alocações).
pub fn inside(rel: &str, dir: &str) -> bool {
    if rel.is_ascii() && dir.is_ascii() {
        let (rb, db) = (rel.as_bytes(), dir.as_bytes());
        return rb.len() >= db.len()
            && rb[..db.len()].eq_ignore_ascii_case(db)
            && (rb.len() == db.len() || rb[db.len()] == b'\\');
    }
    let mut rc = rel.chars();
    for dc in dir.chars() {
        match rc.next() {
            Some(c) if char_eq_fold(c, dc) => {}
            _ => return false,
        }
    }
    matches!(rc.next(), None | Some('\\'))
}

/// Como [`inside`], avaliando `join(parent_rel, name)` contra `dir` sem alocar uma `String` combinada.
#[inline]
pub fn inside_joined(parent_rel: &str, name: &str, dir: &str) -> bool {
    if parent_rel.is_empty() {
        return inside(name, dir);
    }
    if parent_rel.is_ascii() && name.is_ascii() && dir.is_ascii() {
        let (pb, nb, db) = (parent_rel.as_bytes(), name.as_bytes(), dir.as_bytes());
        if db.len() <= pb.len() {
            return inside(parent_rel, dir);
        }
        let total = pb.len() + 1 + nb.len();
        if db.len() > total {
            return false;
        }
        if !pb.eq_ignore_ascii_case(&db[..pb.len()]) || db[pb.len()] != b'\\' {
            return false;
        }
        let rem = &db[pb.len() + 1..];
        return nb.len() >= rem.len()
            && nb[..rem.len()].eq_ignore_ascii_case(rem)
            && (nb.len() == rem.len() || nb[rem.len()] == b'\\');
    }
    let mut rc = parent_rel.chars().chain(std::iter::once('\\')).chain(name.chars());
    for dc in dir.chars() {
        match rc.next() {
            Some(c) if char_eq_fold(c, dc) => {}
            _ => return false,
        }
    }
    matches!(rc.next(), None | Some('\\'))
}

#[inline]
fn starts_with_ignore_ascii_case(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len() && s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

#[inline]
fn ends_with_ignore_ascii_case(s: &str, suffix: &str) -> bool {
    s.len() >= suffix.len() && s.as_bytes()[s.len() - suffix.len()..].eq_ignore_ascii_case(suffix.as_bytes())
}

/// `dir\name` (só `name` na raiz).
pub fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() { name.into() } else { format!("{dir}\\{name}") }
}

/// Filtro pré-compilado de exclusões separando prefixos ancorados (`\Sub\Pasta`) de padrões de segmento
/// (exatos, prefixo `foo*`, sufixo `*.tmp` e curingas genéricos), permitindo testar `entry_name` antes
/// de montar o caminho relativo.
#[derive(Clone, Debug, Default)]
pub struct ExclusionMatcher {
    anchored: Vec<String>,
    exact_ascii: Vec<String>,
    prefix_ascii: Vec<String>,
    suffix_ascii: Vec<String>,
    globs: Vec<String>,
}

impl ExclusionMatcher {
    pub fn new(excl: &[String]) -> Self {
        let mut anchored = Vec::new();
        let mut exact_ascii = Vec::new();
        let mut prefix_ascii = Vec::new();
        let mut suffix_ascii = Vec::new();
        let mut globs = Vec::new();
        for p in excl {
            if let Some(a) = p.strip_prefix('\\').map(|a| a.trim_end_matches('\\')) {
                if !a.is_empty() {
                    anchored.push(a.to_string());
                }
            } else if p.is_ascii() {
                if !p.contains(['*', '?']) {
                    exact_ascii.push(p.clone());
                } else if let Some(suf) = p.strip_prefix('*') {
                    if !suf.is_empty() && !suf.contains(['*', '?']) {
                        suffix_ascii.push(suf.to_string());
                    } else {
                        globs.push(p.clone());
                    }
                } else if let Some(pre) = p.strip_suffix('*') {
                    if !pre.is_empty() && !pre.contains(['*', '?']) {
                        prefix_ascii.push(pre.to_string());
                    } else {
                        globs.push(p.clone());
                    }
                } else {
                    globs.push(p.clone());
                }
            } else {
                globs.push(p.clone());
            }
        }
        Self { anchored, exact_ascii, prefix_ascii, suffix_ascii, globs }
    }

    #[inline]
    fn has_segment_patterns(&self) -> bool {
        !(self.exact_ascii.is_empty()
            && self.prefix_ascii.is_empty()
            && self.suffix_ascii.is_empty()
            && self.globs.is_empty())
    }

    /// Testa apenas um único segmento (nome de arquivo ou pasta) contra os padrões não ancorados.
    #[inline]
    pub fn matches_segment(&self, part: &str) -> bool {
        if self.exact_ascii.iter().any(|e| part.eq_ignore_ascii_case(e)) {
            return true;
        }
        if self.suffix_ascii.iter().any(|s| ends_with_ignore_ascii_case(part, s)) {
            return true;
        }
        if self.prefix_ascii.iter().any(|p| starts_with_ignore_ascii_case(part, p)) {
            return true;
        }
        self.globs.iter().any(|g| glob(g, part))
    }

    /// Testa um filho `(parent_rel, name)` durante a varredura descendente (onde `parent_rel` já foi
    /// validado como não excluído), evitando `format!("{parent_rel}\\{name}")` e re-teste dos ancestrais.
    #[inline]
    pub fn is_child_excluded(&self, parent_rel: &str, name: &str) -> bool {
        if self.matches_segment(name) {
            return true;
        }
        if self.anchored.is_empty() {
            return false;
        }
        self.anchored.iter().any(|a| inside_joined(parent_rel, name, a))
    }

    pub fn is_excluded(&self, rel: &str) -> bool {
        if self.anchored.iter().any(|a| inside(rel, a)) {
            return true;
        }
        if !self.has_segment_patterns() {
            return false;
        }
        for part in rel.split('\\') {
            if self.matches_segment(part) {
                return true;
            }
        }
        false
    }
}

/// Entrada que começa com `\`: caminho ancorado na raiz da pasta (a árvore de seleção), tira o item e tudo
/// abaixo. As outras são padrão de nome para qualquer parte do caminho: `node_modules` tira a pasta inteira.
pub fn excluded(rel: &str, excl: &[String]) -> bool {
    let mut has_segment_rule = false;
    for p in excl {
        if let Some(a) = p.strip_prefix('\\').map(|a| a.trim_end_matches('\\')) {
            if !a.is_empty() && inside(rel, a) {
                return true;
            }
        } else {
            has_segment_rule = true;
        }
    }
    if !has_segment_rule {
        return false;
    }
    for part in rel.split('\\') {
        for p in excl {
            if !p.starts_with('\\') && glob(p, part) {
                return true;
            }
        }
    }
    false
}

/// Marcadores de projeto encontrados numa pasta para decidir se pastas ambíguas (`target`, `build`, `dist`,
/// `out`, `obj`, `bin`) são saída de compilação em vez de pasta comum do usuário.
pub const MARKER_CARGO_MAVEN: u8 = 1;
pub const MARKER_CODE_PROJECT: u8 = 2;
pub const MARKER_DOTNET: u8 = 4;

/// Marcadores de projeto identificados pelo nome de um arquivo irmão na mesma pasta (zero alocações).
#[inline]
pub fn marker_flags(name: &str) -> u8 {
    let b = name.as_bytes();
    if b.len() < 4 {
        return 0;
    }
    let mut m = 0u8;
    if b.len() <= 16 {
        let mut lo = [0u8; 16];
        for (dst, &src) in lo.iter_mut().zip(b) {
            *dst = src.to_ascii_lowercase();
        }
        match &lo[..b.len()] {
            b"cargo.toml" | b"pom.xml" => m |= MARKER_CARGO_MAVEN | MARKER_CODE_PROJECT,
            b"package.json"
            | b"cmakelists.txt"
            | b"pyproject.toml"
            | b"setup.py"
            | b"makefile"
            | b"meson.build"
            | b"build.gradle"
            | b"build.gradle.kts"
            | b"tsconfig.json" => m |= MARKER_CODE_PROJECT,
            _ => {}
        }
    }
    if m == 0
        && (starts_with_ignore_ascii_case(name, "vite.config.")
            || starts_with_ignore_ascii_case(name, "webpack.config.")
            || starts_with_ignore_ascii_case(name, "next.config."))
    {
        m |= MARKER_CODE_PROJECT;
    }
    if ends_with_ignore_ascii_case(name, ".csproj")
        || ends_with_ignore_ascii_case(name, ".vbproj")
        || ends_with_ignore_ascii_case(name, ".fsproj")
        || ends_with_ignore_ascii_case(name, ".sln")
    {
        m |= MARKER_DOTNET | MARKER_CODE_PROJECT;
    }
    m
}

/// Pastas que são sempre dependências, build ou cache (sem risco de apagar/pular conteúdo pessoal; zero alocações).
#[inline]
pub fn is_build_dir_name(name: &str) -> bool {
    let b = name.as_bytes();
    if b.len() < 3 {
        return false;
    }
    if starts_with_ignore_ascii_case(name, "cmake-build-") {
        return true;
    }
    if b.len() > 16 {
        return false;
    }
    let mut lo = [0u8; 16];
    for (dst, &src) in lo.iter_mut().zip(b) {
        *dst = src.to_ascii_lowercase();
    }
    matches!(
        &lo[..b.len()],
        b"node_modules"
            | b".venv"
            | b"venv"
            | b"__pycache__"
            | b".pytest_cache"
            | b".mypy_cache"
            | b".ruff_cache"
            | b".tox"
            | b".nox"
            | b".next"
            | b".nuxt"
            | b".svelte-kit"
            | b".turbo"
            | b".parcel-cache"
            | b".vite"
            | b".angular"
            | b".pnpm-store"
            | b".yarn"
            | b"bower_components"
            | b".gradle"
            | b".idea"
            | b".vs"
            | b"deriveddata"
            | b"ipch"
            | b".zig-cache"
            | b"zig-out"
            | b".cache"
            | b"code cache"
            | b"gpucache"
            | b"shadercache"
            | b"dawncache"
            | b"grshadercache"
    )
}

/// Pastas cujo nome só indica saída de build quando há arquivo de projeto ao lado (zero alocações).
#[inline]
pub fn is_context_build_dir(name: &str, markers: u8) -> bool {
    if markers == 0 {
        return false;
    }
    if name.eq_ignore_ascii_case("target") {
        markers & MARKER_CARGO_MAVEN != 0
    } else if name.eq_ignore_ascii_case("build")
        || name.eq_ignore_ascii_case("dist")
        || name.eq_ignore_ascii_case("out")
        || starts_with_ignore_ascii_case(name, "build-")
    {
        markers & MARKER_CODE_PROJECT != 0
    } else if name.eq_ignore_ascii_case("obj") || name.eq_ignore_ascii_case("bin") {
        markers & MARKER_DOTNET != 0
    } else {
        false
    }
}

#[inline]
pub fn is_maybe_context_build_dir(name: &str) -> bool {
    let len = name.len();
    (len == 3 && (name.eq_ignore_ascii_case("out") || name.eq_ignore_ascii_case("obj") || name.eq_ignore_ascii_case("bin")))
        || (len == 4 && name.eq_ignore_ascii_case("dist"))
        || (len == 5 && name.eq_ignore_ascii_case("build"))
        || (len == 6 && name.eq_ignore_ascii_case("target"))
        || starts_with_ignore_ascii_case(name, "build-")
}

/// Extensões típicas de artefatos intermediários de compilação (sem `.obj`, usado em modelos 3D; zero alocações).
#[inline]
pub fn is_build_file_name(name: &str) -> bool {
    let b = name.as_bytes();
    let Some(dot) = b.iter().rposition(|&c| c == b'.') else {
        return false;
    };
    let ext = &b[dot..];
    if ext.len() != 4 && ext.len() != 5 {
        return false;
    }
    let mut lo = [0u8; 5];
    for (dst, &src) in lo.iter_mut().zip(ext) {
        *dst = src.to_ascii_lowercase();
    }
    matches!(
        &lo[..ext.len()],
        b".pyc" | b".pyo" | b".pdb" | b".ilk" | b".ipdb" | b".iobj" | b".tlog" | b".pch" | b".idb" | b".sbr" | b".bsc"
    )
}

/// Nome do Drive que o Windows recusa (`<>:"/\|?*`, controle, ponto ou espaço no fim, CON, NUL, COM1...):
/// troca por `_`.
pub fn fix_name(name: &str) -> String {
    let mut s: String = name.chars().map(|c| if c < ' ' || "<>:\"/\\|?*".contains(c) { '_' } else { c }).collect();
    if s.ends_with(['.', ' ']) {
        s = format!("{}_", s.trim_end_matches(['.', ' ']));
    }
    let stem = s.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let b = stem.as_bytes();
    let numbered = b.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && (b'1'..=b'9').contains(&b[3]);
    if numbered || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        s.insert(0, '_');
    }
    s
}

/// "nome (conflito AAAA-MM-DD).ext".
pub fn conflict_name(name: &str, date: &str) -> String {
    match name.rfind('.').filter(|&i| i > 0) {
        Some(i) => format!("{} (conflito {date}){}", &name[..i], &name[i..]),
        None => format!("{name} (conflito {date})"),
    }
}

/// Particiona arquivos locais já varridos entre unidades compactadas `.tar.lz4`
/// (agrupadas pela regra ancestral mais alta em `compress_rules`) e arquivos soltos.
pub fn partition_compressed_local<'a>(
    disk: &'a [Local],
    compress_rules: &[super::compress::CompressRule],
) -> (std::collections::BTreeMap<String, Vec<&'a Local>>, Vec<&'a Local>) {
    let active = super::compress::active_compress_units(compress_rules);
    if active.is_empty() {
        return (std::collections::BTreeMap::new(), disk.iter().collect());
    }
    let mut grouped: std::collections::BTreeMap<String, Vec<&'a Local>> =
        std::collections::BTreeMap::new();
    for rule in &active {
        grouped.insert(rule.rel.clone(), Vec::new());
    }
    let mut loose = Vec::new();
    for l in disk {
        if let Some((owner, _)) = super::compress::effective_compress_owner(&active, &l.rel) {
            grouped.entry(owner.rel.clone()).or_default().push(l);
        } else {
            loose.push(l);
        }
    }
    (grouped, loose)
}

pub fn plan(ix: &Index, disk: Option<&[Local]>, rules: Rules, excl: &[String]) -> Plan {
    plan_ex(ix, disk, rules, excl, &|_| false)
}

pub fn plan_ex(ix: &Index, disk: Option<&[Local]>, rules: Rules, excl: &[String], extra_skip: &dyn Fn(&str) -> bool) -> Plan {
    let matcher = ExclusionMatcher::new(excl);
    plan_with_matcher(ix, disk, rules, &matcher, extra_skip, false)
}

/// Como [`plan_ex`], reutilizando um [`ExclusionMatcher`] já compilado e pulando a refiltragem de `disk`
/// quando a varredura (`scan_parallel_with_matcher`) já aplicou `matcher`, `own_rel` e `ignore_build`.
pub fn plan_prescanned(
    ix: &Index,
    disk: Option<&[Local]>,
    rules: Rules,
    matcher: &ExclusionMatcher,
    ix_skip: &dyn Fn(&str) -> bool,
) -> Plan {
    plan_with_matcher(ix, disk, rules, matcher, ix_skip, true)
}

pub fn plan_with_matcher(
    ix: &Index,
    disk: Option<&[Local]>,
    rules: Rules,
    matcher: &ExclusionMatcher,
    extra_skip: &dyn Fn(&str) -> bool,
    disk_prescanned: bool,
) -> Plan {
    plan_with_matcher_ex(ix, disk, rules, matcher, extra_skip, disk_prescanned, false)
}

pub fn plan_with_matcher_ex(
    ix: &Index,
    disk: Option<&[Local]>,
    rules: Rules,
    matcher: &ExclusionMatcher,
    extra_skip: &dyn Fn(&str) -> bool,
    disk_prescanned: bool,
    has_any_local_files: bool,
) -> Plan {
    let mut p = Plan::default();
    let mut known: Vec<(&String, &super::index::Entry)> = Vec::with_capacity(ix.files.len());
    for (r, e) in &ix.files {
        if !matcher.is_excluded(r) && !extra_skip(r) {
            known.push((r, e));
        }
    }
    let missing = disk.is_none();
    let filtered_disk: Vec<&Local>;
    let disk_slice: &[Local];
    let disk_len: usize;
    if let Some(d) = disk {
        if disk_prescanned {
            filtered_disk = Vec::new();
            disk_slice = d;
            disk_len = d.len();
        } else {
            filtered_disk = d.iter().filter(|l| !matcher.is_excluded(&l.rel) && !extra_skip(&l.rel)).collect();
            disk_slice = &[];
            disk_len = filtered_disk.len();
        }
    } else {
        filtered_disk = Vec::new();
        disk_slice = &[];
        disk_len = 0;
    }

    let count = known.len();
    p.absent = missing || (!has_any_local_files && disk_len == 0 && count >= MANY);
    if p.absent {
        p.items = known.iter().filter(|(_, e)| !e.gone).map(|(r, e)| Item { rel: (*r).clone(), size: e.size, status: Status::RemoteOnly }).collect();
        return p;
    }
    // A pasta inteira sumiu do Drive (apagada lá, ou outra conta): nada vai para a Lixeira do Windows.
    let drive_gone = count >= MANY && known.iter().all(|(_, e)| e.gone);
    let mut here: HashSet<&str> = HashSet::with_capacity(disk_len);
    if disk_prescanned {
        for l in disk_slice {
            here.insert(l.rel.as_str());
        }
    } else {
        for l in &filtered_disk {
            here.insert(l.rel.as_str());
        }
    }

    // Passada única sobre `known` fora do disco: coleta ausentes e, se `rules.new`, candidatos a renomeado.
    let mut missing_local: Vec<(&String, &super::index::Entry)> = Vec::new();
    let mut vanished: HashMap<u64, Vec<String>> = HashMap::new();
    for &(r, e) in &known {
        if !here.contains(r.as_str()) {
            missing_local.push((r, e));
            if rules.new && !e.gone && e.rsha.is_empty() && !e.sha.is_empty() && e.mtime != 0 && e.size > 0 {
                vanished.entry(e.size).or_default().push(r.clone());
            }
        }
    }

    p.items = Vec::with_capacity(disk_len + missing_local.len());
    let mut process_local = |l: &Local| {
        let mut status = Status::Pending;
        let new = Send { rel: l.rel.clone(), size: l.size, mtime: l.mtime, id: None, check: false };
        match ix.files.get(&l.rel) {
            None if rules.new => {
                if !vanished.is_empty() {
                    if let Some(from) = vanished.get(&l.size) {
                        p.moves.push(Move { rel: l.rel.clone(), size: l.size, mtime: l.mtime, from: from.clone() });
                    }
                }
                p.sends.push(new);
            }
            None => status = Status::LocalOnly,
            Some(e) => {
                let same = e.size == l.size && e.mtime == l.mtime;
                if e.gone {
                    if same && rules.del_local && !drive_gone {
                        p.trash_pc.push(l.rel.clone());
                    } else if rules.new {
                        p.sends.push(new);
                    } else {
                        status = Status::LocalOnly;
                    }
                } else if !e.rsha.is_empty() {
                    if same && rules.download {
                        p.gets.push(Get { rel: l.rel.clone(), size: e.rsize, id: e.id.clone(), sha: e.rsha.clone(), rmtime: e.rmtime });
                    } else if !same && rules.changed && rules.new {
                        // O do PC sobe como novo depois do conflito: sem `new` ficaria só a cópia.
                        p.conflicts.push(l.rel.clone());
                    } else {
                        status = Status::Both;
                    }
                } else if same || !rules.changed {
                    status = Status::Both;
                } else {
                    p.sends.push(Send { id: Some(e.id.clone()), check: e.size == l.size && !e.sha.is_empty(), ..new });
                }
            }
        }
        p.items.push(Item { rel: l.rel.clone(), size: l.size, status });
    };
    if disk_prescanned {
        for l in disk_slice {
            process_local(l);
        }
    } else {
        for l in &filtered_disk {
            process_local(l);
        }
    }

    for &(r, e) in &missing_local {
        let mut status = Status::Pending;
        if e.gone {
            p.forget.push(r.clone());
            continue;
        } else if e.sha.is_empty() {
            status = Status::RemoteOnly;
        } else if rules.del_remote && e.rsha.is_empty() && e.mtime != 0 {
            p.trash_drive.push(r.clone());
        } else if rules.download {
            // Mudou no Drive, veio de outro PC, ou apagou no PC sem `del_remote`: volta do Drive.
            let (size, sha) = if e.rsha.is_empty() { (e.size, &e.sha) } else { (e.rsize, &e.rsha) };
            p.gets.push(Get { rel: r.clone(), size, id: e.id.clone(), sha: sha.clone(), rmtime: e.rmtime });
        } else {
            status = Status::RemoteOnly;
        }
        p.items.push(Item { rel: r.clone(), size: e.size, status });
    }
    p
}

/// Simulação dedicada sem alocar `Vec<Item>`, `Vec<Send>`, `Vec<Move>` ou `HashMap`: produz `Sim`
/// bit-a-bit idêntico a `plan_ex(...).sim()` sobre os itens do índice já filtrados e sondados no disco.
pub fn simulate_prescanned(
    known: &[(&String, &super::index::Entry)],
    disk_state: &[Option<(u64, u64)>],
    root_missing: bool,
    has_other_local_file: bool,
    rules: Rules,
) -> Sim {
    debug_assert_eq!(known.len(), disk_state.len());
    let mut sim = Sim::default();
    let count = known.len();
    let present_count = disk_state.iter().filter(|s| s.is_some()).count();
    let absent = root_missing || (present_count == 0 && !has_other_local_file && count >= MANY);
    if absent {
        return sim;
    }
    let drive_gone = count >= MANY && known.iter().all(|(_, e)| e.gone);
    // Passada 1: arquivos presentes no disco (mesma ordem de `for l in &disk` em `plan_ex`).
    for (&(rel, e), &st) in known.iter().zip(disk_state.iter()) {
        let Some((size, mtime)) = st else { continue };
        let same = e.size == size && e.mtime == mtime;
        if e.gone {
            if same && rules.del_local && !drive_gone {
                sim.trash_pc.push(rel.clone());
            }
        } else if !e.rsha.is_empty() && same && rules.download {
            sim.download.push(rel.clone());
        }
    }
    // Passada 2: arquivos do índice ausentes no disco (mesma ordem de `known` em `plan_ex`).
    for (&(rel, e), &st) in known.iter().zip(disk_state.iter()) {
        if st.is_some() || e.gone || e.sha.is_empty() {
            continue;
        }
        if rules.del_remote && e.rsha.is_empty() && e.mtime != 0 {
            sim.trash_drive.push(rel.clone());
        } else if rules.download {
            sim.download.push(rel.clone());
        }
    }
    sim
}

#[cfg(test)]
mod tests {
    use super::super::index::Entry;
    use super::*;

    fn local(rel: &str, size: u64, mtime: u64) -> Local {
        Local { rel: rel.into(), size, mtime }
    }

    fn sent(rel: &str, size: u64, mtime: u64) -> Entry {
        Entry { size, mtime, sha: format!("sha-{rel}"), id: format!("id-{rel}"), ..Default::default() }
    }

    fn ix(files: &[(&str, Entry)]) -> Index {
        Index { files: files.iter().map(|(r, e)| (r.to_string(), e.clone())).collect(), dirs: Default::default() }
    }

    fn excl() -> Vec<String> {
        DEFAULT_EXCL.iter().map(|s| s.to_string()).collect()
    }

    fn status(p: &Plan, rel: &str) -> Status {
        p.items.iter().find(|i| i.rel == rel).unwrap().status
    }

    const ALL: Rules = Rules { new: true, changed: true, del_remote: true, del_local: true, download: true };
    const NONE: Rules = Rules { new: false, changed: false, del_remote: false, del_local: false, download: false };

    #[test]
    fn novo_ligado_e_desligado() {
        let d = [local("a.txt", 3, 1)];
        let p = plan(&Index::default(), Some(&d), Rules::default(), &[]);
        assert_eq!(p.sends, [Send { rel: "a.txt".into(), size: 3, mtime: 1, id: None, check: false }]);
        assert_eq!(status(&p, "a.txt"), Status::Pending);
        let p = plan(&Index::default(), Some(&d), Rules { new: false, ..Rules::default() }, &[]);
        assert!(p.sends.is_empty());
        assert_eq!(status(&p, "a.txt"), Status::LocalOnly);
    }

    #[test]
    fn mudou_ligado_e_desligado() {
        let i = ix(&[("tam.txt", sent("tam.txt", 3, 1)), ("data.txt", sent("data.txt", 5, 1)), ("igual.txt", sent("igual.txt", 7, 1))]);
        let d = [local("tam.txt", 4, 2), local("data.txt", 5, 9), local("igual.txt", 7, 1)];
        let p = plan(&i, Some(&d), Rules::default(), &[]);
        // Tamanho diferente: envia sem conferir; só a data: confere o hash antes.
        assert_eq!(p.sends.len(), 2);
        assert_eq!(p.sends[0], Send { rel: "tam.txt".into(), size: 4, mtime: 2, id: Some("id-tam.txt".into()), check: false });
        assert_eq!(p.sends[1], Send { rel: "data.txt".into(), size: 5, mtime: 9, id: Some("id-data.txt".into()), check: true });
        assert_eq!(status(&p, "igual.txt"), Status::Both);
        assert_eq!(status(&p, "tam.txt"), Status::Pending);
        let p = plan(&i, Some(&d), Rules { changed: false, ..Rules::default() }, &[]);
        assert!(p.sends.is_empty());
        assert_eq!(status(&p, "tam.txt"), Status::Both);
    }

    fn rels(v: &[String]) -> Vec<&str> {
        v.iter().map(|s| s.as_str()).collect()
    }

    #[test]
    fn apagou_no_pc() {
        let i = ix(&[("foi.txt", sent("foi.txt", 1, 1))]);
        let d = [local("fica.txt", 1, 1)];
        let p = plan(&i, Some(&d), ALL, &[]);
        assert_eq!(rels(&p.trash_drive), ["foi.txt"]);
        assert_eq!(status(&p, "foi.txt"), Status::Pending);
        // Sem apagar no Drive e com baixar: volta para o PC.
        let p = plan(&i, Some(&d), Rules { del_remote: false, ..ALL }, &[]);
        assert!(p.trash_drive.is_empty());
        assert_eq!(p.gets.iter().map(|g| (g.rel.as_str(), g.sha.as_str())).collect::<Vec<_>>(), [("foi.txt", "sha-foi.txt")]);
        let p = plan(&i, Some(&d), Rules { del_remote: false, download: false, ..ALL }, &[]);
        assert!(p.trash_drive.is_empty() && p.gets.is_empty());
        assert_eq!(status(&p, "foi.txt"), Status::RemoteOnly);
        let p = plan(&i, Some(&d), NONE, &[]);
        assert!(p.sends.is_empty() && p.trash_drive.is_empty());
        assert_eq!(status(&p, "fica.txt"), Status::LocalOnly);
    }

    #[test]
    fn apagou_no_drive() {
        let gone = Entry { gone: true, ..sent("a.txt", 3, 1) };
        let i = ix(&[("a.txt", gone.clone()), ("b.txt", Entry { gone: true, ..sent("b.txt", 3, 1) })]);
        // a igual ao enviado; b mudou no PC depois.
        let d = [local("a.txt", 3, 1), local("b.txt", 4, 2)];
        let p = plan(&i, Some(&d), ALL, &[]);
        assert_eq!(rels(&p.trash_pc), ["a.txt"]);
        // Mudou no PC: o do PC vale, sobe de novo como novo.
        assert_eq!(p.sends, [Send { rel: "b.txt".into(), size: 4, mtime: 2, id: None, check: false }]);
        let p = plan(&i, Some(&d), Rules { del_local: false, ..ALL }, &[]);
        assert!(p.trash_pc.is_empty());
        assert_eq!(p.sends.len(), 2);
        let p = plan(&i, Some(&d), Rules { del_local: false, new: false, ..ALL }, &[]);
        assert!(p.sends.is_empty());
        assert_eq!(status(&p, "a.txt"), Status::LocalOnly);
        // Sumiu dos dois lados: sai do índice, sem aparecer.
        let p = plan(&ix(&[("x", gone)]), Some(&d[1..]), ALL, &[]);
        assert_eq!(rels(&p.forget), ["x"]);
        assert!(p.items.iter().all(|i| i.rel != "x"));
    }

    #[test]
    fn drive_inteiro_sumiu() {
        let all: Index = Index { files: (0..MANY).map(|n| (format!("f{n}"), Entry { gone: true, ..sent("f", 1, 1) })).collect(), dirs: Default::default() };
        let d: Vec<Local> = (0..MANY).map(|n| local(&format!("f{n}"), 1, 1)).collect();
        let p = plan(&all, Some(&d), ALL, &[]);
        assert!(p.trash_pc.is_empty());
        // Sobe tudo de novo.
        assert_eq!(p.sends.len(), MANY);
    }

    #[test]
    fn baixar() {
        let changed = Entry { rsha: "novo".into(), rsize: 9, ..sent("m.txt", 3, 1) };
        let adopted = Entry { mtime: 0, ..sent("so_drive.txt", 5, 0) };
        let i = ix(&[("m.txt", changed.clone()), ("so_drive.txt", adopted), ("m2.txt", Entry { rsha: "n2".into(), rsize: 4, ..sent("m2.txt", 2, 1) })]);
        let d = [local("m.txt", 3, 1)];
        let p = plan(&i, Some(&d), ALL, &[]);
        let gets: Vec<_> = p.gets.iter().map(|g| (g.rel.as_str(), g.size, g.sha.as_str())).collect();
        assert_eq!(gets, [("m.txt", 9, "novo"), ("m2.txt", 4, "n2"), ("so_drive.txt", 5, "sha-so_drive.txt")]);
        // Nunca vai para a lixeira do Drive o que nunca esteve neste PC.
        assert!(p.trash_drive.is_empty());
        assert_eq!(p.sim().download, ["m.txt", "m2.txt", "so_drive.txt"]);
        let p = plan(&i, Some(&d), Rules { download: false, ..ALL }, &[]);
        assert!(p.gets.is_empty() && p.trash_drive.is_empty());
        assert_eq!(status(&p, "m.txt"), Status::Both);
        assert_eq!(status(&p, "so_drive.txt"), Status::RemoteOnly);
    }

    #[test]
    fn conflito() {
        let i = ix(&[("c.txt", Entry { rsha: "drive".into(), rsize: 9, ..sent("c.txt", 3, 1) })]);
        let d = [local("c.txt", 4, 2)];
        let p = plan(&i, Some(&d), ALL, &[]);
        assert_eq!(rels(&p.conflicts), ["c.txt"]);
        assert!(p.gets.is_empty() && p.sends.is_empty());
        for r in [Rules { changed: false, ..ALL }, Rules { new: false, ..ALL }] {
            let p = plan(&i, Some(&d), r, &[]);
            assert!(p.conflicts.is_empty() && p.sends.is_empty());
            assert_eq!(status(&p, "c.txt"), Status::Both);
        }
        assert_eq!(conflict_name("foto.jpg", "2026-11-29"), "foto (conflito 2026-11-29).jpg");
        assert_eq!(conflict_name(".bashrc", "2026-11-29"), ".bashrc (conflito 2026-11-29)");
        assert_eq!(conflict_name("LEIA", "2026-11-29"), "LEIA (conflito 2026-11-29)");
    }

    #[test]
    fn renomeado() {
        let i = ix(&[("velho.txt", sent("velho.txt", 7, 1)), ("outro.txt", sent("outro.txt", 8, 1))]);
        let d = [local("novo\\nome.txt", 7, 5), local("outro.txt", 8, 1)];
        let p = plan(&i, Some(&d), ALL, &[]);
        assert_eq!(p.moves, [Move { rel: "novo\\nome.txt".into(), size: 7, mtime: 5, from: vec!["velho.txt".into()] }]);
        // O motor tira o envio e a lixeira se o hash bater; o plano deixa os dois.
        assert_eq!(p.sends.len(), 1);
        assert_eq!(rels(&p.trash_drive), ["velho.txt"]);
        assert!(plan(&i, Some(&d), Rules { new: false, ..ALL }, &[]).moves.is_empty());
    }

    #[test]
    fn limite() {
        assert!(!over_limit(0, 0, LIMIT_FILES, LIMIT_PCT));
        assert!(!over_limit(50, 1000, 50, 10));
        assert!(over_limit(51, 1000, 50, 10));
        assert!(over_limit(11, 100, 50, 10) && !over_limit(10, 100, 50, 10));
        // 0 desliga cada parte.
        assert!(!over_limit(500, 1000, 0, 0) && over_limit(500, 1000, 0, 10) && !over_limit(30, 1000, 0, 10));
    }

    #[test]
    fn nomes_do_drive() {
        assert_eq!(fix_name("a:b?.txt"), "a_b_.txt");
        assert_eq!(fix_name("fim. "), "fim_");
        assert_eq!(fix_name("CON"), "_CON");
        assert_eq!(fix_name("nul.txt"), "_nul.txt");
        assert_eq!(fix_name("COM1.log"), "_COM1.log");
        assert_eq!(fix_name("COM10.log"), "COM10.log");
        assert_eq!(fix_name("console.txt"), "console.txt");
        assert_eq!(fix_name("tab\there"), "tab_here");
    }

    #[test]
    fn exclusao_ancorada() {
        let d = [local("Fotos\\2024\\a.jpg", 1, 1), local("fotos\\2025\\b.jpg", 1, 1), local("Outra\\Fotos\\2024\\c.jpg", 1, 1), local("Fotos 2024.txt", 1, 1)];
        let e = vec!["\\FOTOS\\2024".to_string()];
        let p = plan(&Index::default(), Some(&d), Rules::default(), &e);
        let sends: Vec<_> = p.sends.iter().map(|s| s.rel.as_str()).collect();
        assert_eq!(sends, ["fotos\\2025\\b.jpg", "Outra\\Fotos\\2024\\c.jpg", "Fotos 2024.txt"]);
        // Um arquivo ancorado, com barra no fim e sem nada.
        assert!(excluded("Fotos 2024.txt", &["\\fotos 2024.txt".into()]));
        assert!(excluded("a\\b", &["\\a\\".into()]));
        assert!(!excluded("a", &["\\".into()]));
        assert!(!excluded("ab", &["\\a".into()]));
    }

    #[test]
    fn exclusoes() {
        let d = [local("Thumbs.db", 1, 1), local("sub\\DESKTOP.INI", 1, 1), local("~$doc.docx", 1, 1), local("x.TMP", 1, 1), local("node_modules\\a.js", 1, 1), local("ok.txt", 1, 1)];
        let mut e = excl();
        e.push("node_modules".into());
        let p = plan(&Index::default(), Some(&d), Rules::default(), &e);
        assert_eq!(p.sends.iter().map(|s| s.rel.as_str()).collect::<Vec<_>>(), ["ok.txt"]);
        assert_eq!(p.items.len(), 1);
        // O que já foi enviado e passou a ser excluído some da lista, sem virar "só no Drive".
        let i = ix(&[("velho.tmp", sent("velho.tmp", 1, 1))]);
        assert!(plan(&i, Some(&[]), Rules::default(), &e).items.is_empty());
        assert!(glob("a?c*", "ABCdef") && !glob("a?c", "abcd") && glob("*", "") && glob("*.tmp", "a.b.tmp") && !glob("~$*", "a~$b"));
    }

    #[test]
    fn pasta_ausente() {
        let many: Vec<(String, Entry)> = (0..MANY).map(|n| (format!("f{n}"), sent("f", 1, 1))).collect();
        let many = Index { files: many.into_iter().collect(), dirs: Default::default() };
        // Raiz não existe: ausente, nada a enviar, o que estava no Drive aparece como só no Drive.
        let p = plan(&many, None, ALL, &[]);
        assert!(p.absent && p.sends.is_empty() && p.items.len() == MANY);
        assert!(plan(&Index::default(), None, ALL, &[]).absent);
        // 0 itens onde havia muitos: ausente.
        assert!(plan(&many, Some(&[]), ALL, &[]).absent);
        // 0 itens onde havia poucos: a pasta foi esvaziada de verdade.
        let few = ix(&[("a", sent("a", 1, 1))]);
        let p = plan(&few, Some(&[]), ALL, &[]);
        assert!(!p.absent);
        assert_eq!((status(&p, "a"), p.trash_drive.len()), (Status::Pending, 1));
        assert_eq!(status(&plan(&few, Some(&[]), Rules::default(), &[]), "a"), Status::RemoteOnly);
        // Pasta nova e vazia não é ausente.
        assert!(!plan(&Index::default(), Some(&[]), ALL, &[]).absent);
    }

    #[test]
    fn regras_em_texto() {
        assert_eq!(Rules::default().text(), "11000");
        assert_eq!(Rules::parse("10101"), Rules { new: true, changed: false, del_remote: true, del_local: false, download: true });
        assert_eq!(Rules::parse("1"), Rules { new: true, ..NONE });
    }

    #[test]
    fn zero_alloc_glob_inside_e_matcher_unicode() {
        // Unicode com acentos e letras maiúsculas/minúsculas.
        assert!(glob("relat?rio_*.pdf", "RELATÓRIO_2026.PDF"));
        assert!(glob("*ação*", "CORAÇÃO.txt"));
        assert!(!glob("ção", "cação"));
        assert!(glob("***", ""));
        assert!(glob("a*b*c", "axxxbyyyc"));
        assert!(!glob("a*b*c", "axxxbyyy"));
        assert!(inside("Ação\\Sub\\x.txt", "ação"));
        assert!(inside("Ação", "ação"));
        assert!(!inside("Ações\\x.txt", "ação"));

        let excl = vec!["Thumbs.db".into(), "*.tmp".into(), "\\Vídeos\\Rascunho".into(), "*ção*".into()];
        let m = ExclusionMatcher::new(&excl);
        for path in [
            "Thumbs.db",
            "sub\\THUMBS.DB",
            "x\\a.TMP",
            "vídeos\\rascunho\\clip.mp4",
            "Vídeos\\Final\\clip.mp4",
            "docs\\apresentação.pptx",
            "docs\\ok.txt",
        ] {
            assert_eq!(m.is_excluded(path), excluded(path, &excl), "divergência em {path}");
        }
        assert!(m.is_excluded("vídeos\\rascunho\\clip.mp4"));
        assert!(!m.is_excluded("Vídeos\\Final\\clip.mp4"));
        assert!(m.is_excluded("docs\\apresentação.pptx"));
        assert!(!m.is_excluded("docs\\ok.txt"));
    }

    #[test]
    fn segment_first_matcher_build_matchers_e_simulate_prescanned_paridade() {
        let excl = vec![
            "Thumbs.db".into(),
            "~$*".into(),
            "*.tmp".into(),
            "a?b*.log".into(),
            "\\Fotos\\2024".into(),
            "\\Vídeos\\Rascunho\\".into(),
        ];
        let m = ExclusionMatcher::new(&excl);
        let pairs = [
            ("", "THUMBS.DB"),
            ("sub", "thumbs.db"),
            ("sub", "~$planilha.xlsx"),
            ("sub", "temp.TMP"),
            ("sub", "AxB123.LOG"),
            ("Fotos", "2024"),
            ("Fotos\\2024", "img.jpg"),
            ("Fotos", "2025"),
            ("Outra\\Fotos", "2024"),
            ("vídeos", "rascunho"),
            ("sub", "normal.txt"),
        ];
        for (parent, name) in pairs {
            let full = join(parent, name);
            assert_eq!(m.is_child_excluded(parent, name), m.is_excluded(&full), "parent={parent} name={name}");
            assert_eq!(m.is_excluded(&full), excluded(&full, &excl), "full={full}");
        }

        // Matchers de build zero-alloc.
        assert_eq!(marker_flags("CARGO.TOML"), MARKER_CARGO_MAVEN | MARKER_CODE_PROJECT);
        assert_eq!(marker_flags("App.CsProj"), MARKER_DOTNET | MARKER_CODE_PROJECT);
        assert_eq!(marker_flags("vite.config.ts"), MARKER_CODE_PROJECT);
        assert_eq!(marker_flags("readme.md"), 0);
        assert!(is_build_dir_name("NODE_MODULES"));
        assert!(is_build_dir_name("cmake-build-debug"));
        assert!(!is_build_dir_name("src"));
        assert!(is_context_build_dir("TARGET", MARKER_CARGO_MAVEN));
        assert!(!is_context_build_dir("target", MARKER_CODE_PROJECT));
        assert!(is_context_build_dir("BIN", MARKER_DOTNET));
        assert!(is_context_build_dir("Build-Release", MARKER_CODE_PROJECT));
        assert!(is_build_file_name("game.PDB"));
        assert!(!is_build_file_name("mesh.obj"));

        // Paridade exata de `simulate_prescanned` e `plan_prescanned` contra `plan_ex`.
        let i = ix(&[
            ("igual.txt", sent("igual.txt", 10, 100)),
            ("apagado_pc.txt", sent("apagado_pc.txt", 20, 200)),
            ("apagado_drive.txt", Entry { gone: true, ..sent("apagado_drive.txt", 30, 300) }),
            ("apagado_drive_mudou.txt", Entry { gone: true, ..sent("apagado_drive_mudou.txt", 40, 400) }),
            ("atualizou_drive.txt", Entry { rsha: "novo".into(), rsize: 55, ..sent("atualizou_drive.txt", 50, 500) }),
            ("conflito.txt", Entry { rsha: "novo2".into(), rsize: 65, ..sent("conflito.txt", 60, 600) }),
            ("so_drive.txt", Entry { mtime: 0, ..sent("so_drive.txt", 70, 0) }),
            ("sumiu_ambos.txt", Entry { gone: true, ..sent("sumiu_ambos.txt", 80, 800) }),
            ("ignorado.tmp", sent("ignorado.tmp", 90, 900)),
        ]);
        let disk = vec![
            local("igual.txt", 10, 100),
            local("apagado_drive.txt", 30, 300),
            local("apagado_drive_mudou.txt", 41, 401),
            local("atualizou_drive.txt", 50, 500),
            local("conflito.txt", 61, 601),
        ];
        for rules in [ALL, NONE, Rules::default(), Rules { del_remote: true, ..NONE }, Rules { del_local: true, ..NONE }, Rules { download: true, ..NONE }] {
            let ref_plan = plan_ex(&i, Some(&disk), rules, &excl, &|_| false);
            let fast_plan = plan_prescanned(&i, Some(&disk), rules, &m, &|_| false);
            assert_eq!(fast_plan.sim(), ref_plan.sim());
            assert_eq!(fast_plan.items, ref_plan.items);

            let disk_map: HashMap<&str, (u64, u64)> = disk.iter().map(|l| (l.rel.as_str(), (l.size, l.mtime))).collect();
            let known: Vec<(&String, &Entry)> = i.files.iter().filter(|(r, _)| !m.is_excluded(r)).collect();
            let states: Vec<Option<(u64, u64)>> = known.iter().map(|(r, _)| disk_map.get(r.as_str()).copied()).collect();
            let sim_fast = simulate_prescanned(&known, &states, false, false, rules);
            assert_eq!(sim_fast, ref_plan.sim(), "divergência para rules={rules:?}");
        }
    }
}

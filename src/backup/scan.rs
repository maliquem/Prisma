//! Varredura da pasta (tamanho e data, sem abrir arquivo) e vigia de mudanças, sem administrador.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Condvar, Mutex, RwLock};

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::*;

/// Um arquivo no disco.
#[derive(Clone, Debug, PartialEq)]
pub struct Local {
    pub rel: String,
    pub size: u64,
    pub mtime: u64,
}

/// Itens deixados de fora pela varredura.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Skipped {
    pub links: usize,
    pub online: usize,
    pub excluded: usize,
    pub inaccessible: usize,
}

impl Skipped {
    pub fn total(&self) -> usize {
        self.links + self.online + self.excluded + self.inaccessible
    }
}

/// Resultado da varredura com a contagem de ignorados.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scan {
    pub files: Vec<Local>,
    pub skipped: Skipped,
}

const MOUNT_POINT: u32 = 0xA000_0003;
const SYMLINK: u32 = 0xA000_000C;

struct FindHandle(HANDLE);

impl Drop for FindHandle {
    fn drop(&mut self) {
        // SAFETY: `self.0` é um handle válido retornado por `FindFirstFileExW` e ainda não fechado.
        unsafe {
            let _ = FindClose(self.0);
        }
    }
}

/// Caminho com `\\?\`, para passar de 260 letras.
fn long(p: &Path) -> String {
    let mut s = p.display().to_string();
    if s.contains('/') {
        s = s.replace('/', "\\");
    }
    if s.starts_with(r"\\?\") {
        s
    } else if let Some(unc) = s.strip_prefix(r"\\") {
        format!(r"\\?\UNC\{unc}")
    } else {
        format!(r"\\?\{s}")
    }
}

/// Prefixo UTF-16 terminado em `\` (`\\?\<root>\`) reutilizável em buffers por worker sem alocações.
fn long_utf16_prefix(p: &Path) -> Vec<u16> {
    let mut s = long(p);
    if !s.ends_with('\\') {
        s.push('\\');
    }
    s.encode_utf16().collect()
}

/// Decodifica `WIN32_FIND_DATAW::cFileName` em buffer de pilha `[u8; 780]` sem alocar `String`.
#[inline]
fn decode_utf16_stack<'a>(wide: &[u16], buf: &'a mut [u8; 780]) -> &'a str {
    let n = wide.len();
    let mut i = 0;
    while i < n {
        let u = wide[i];
        if u >= 0x80 {
            return decode_utf16_slow(wide, buf, i);
        }
        buf[i] = u as u8;
        i += 1;
    }
    // SAFETY: todos os bytes em `buf[..n]` são ASCII (< 0x80), portanto UTF-8 válido.
    unsafe { std::str::from_utf8_unchecked(&buf[..n]) }
}

#[cold]
fn decode_utf16_slow<'a>(wide: &[u16], buf: &'a mut [u8; 780], ascii_prefix: usize) -> &'a str {
    let mut out = ascii_prefix;
    for ch in std::char::decode_utf16(wide[ascii_prefix..].iter().copied()) {
        let c = ch.unwrap_or(char::REPLACEMENT_CHARACTER);
        let mut tmp = [0u8; 4];
        let s = c.encode_utf8(&mut tmp).as_bytes();
        if out + s.len() > buf.len() {
            break;
        }
        buf[out..out + s.len()].copy_from_slice(s);
        out += s.len();
    }
    // SAFETY: o prefixo é ASCII e cada trecho adicionado veio de `char::encode_utf8`.
    unsafe { std::str::from_utf8_unchecked(&buf[..out]) }
}

#[inline]
fn join_rel(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_string()
    } else {
        let mut s = String::with_capacity(dir.len() + 1 + name.len());
        s.push_str(dir);
        s.push('\\');
        s.push_str(name);
        s
    }
}

/// Todos os arquivos sob `root`. None: a raiz não existe ou não abre (disco fora, pasta apagada).
/// Pula junção e link simbólico (seguir copiaria outra pasta, ou daria laço) e o que `skip` recusar pelo
/// caminho relativo.
pub fn scan(root: &Path, skip: &dyn Fn(&str) -> bool) -> Option<Vec<Local>> {
    scan_ex(root, skip).map(|s| s.files)
}

/// Como `scan`, devolvendo também a contagem de itens ignorados (junções/links, só online, excluídos e pastas
/// sem acesso).
pub fn scan_ex(root: &Path, skip: &dyn Fn(&str) -> bool) -> Option<Scan> {
    scan_ex_opts(root, false, skip)
}

/// Estado reutilizável por worker na varredura de diretórios (zero `PathBuf`/`HSTRING`/`RawEntry` por pasta).
struct DirScratch {
    path_buf: Vec<u16>,
    base_len: usize,
    utf8_buf: [u8; 780],
    pending_ctx_dirs: Vec<String>,
}

impl DirScratch {
    fn new(prefix: &[u16]) -> Self {
        let mut path_buf = Vec::with_capacity(prefix.len() + 260);
        path_buf.extend_from_slice(prefix);
        Self {
            path_buf,
            base_len: prefix.len(),
            utf8_buf: [0u8; 780],
            pending_ctx_dirs: Vec::new(),
        }
    }

    #[inline]
    fn build_wildcard(&mut self, dir: &str) -> PCWSTR {
        self.path_buf.truncate(self.base_len);
        if !dir.is_empty() {
            self.path_buf.extend(dir.encode_utf16());
            self.path_buf.push(b'\\' as u16);
        }
        self.path_buf.push(b'*' as u16);
        self.path_buf.push(0);
        PCWSTR(self.path_buf.as_ptr())
    }

    #[inline]
    fn build_file_path(&mut self, rel: &str) -> PCWSTR {
        self.path_buf.truncate(self.base_len);
        self.path_buf.extend(rel.encode_utf16());
        self.path_buf.push(0);
        PCWSTR(self.path_buf.as_ptr())
    }
}

/// Enumera uma única pasta `dir` em uma passada `FindFirstFileExW`, filtrando e calculando marcadores
/// de build inline (zero alocações para itens excluídos/links/online e zero `read_dir` extras).
/// Devolve `Some(markers)` em sucesso ou `None` se `FindFirstFileExW` falhar.
#[allow(clippy::too_many_arguments)]
fn scan_dir_single_pass<F>(
    scratch: &mut DirScratch,
    dir: &str,
    ignore_build: bool,
    skip_child: &mut F,
    files_out: &mut Vec<Local>,
    dirs_out: &mut Vec<String>,
    skipped: &mut Skipped,
) -> Option<u8>
where
    F: FnMut(&str, &str) -> bool,
{
    let pat = scratch.build_wildcard(dir);
    let mut d = WIN32_FIND_DATAW::default();
    // SAFETY: `pat` é UTF-16 NUL-terminado válido (aponta para `scratch.path_buf`) e `d` é `WIN32_FIND_DATAW` mutável.
    let h = unsafe {
        FindFirstFileExW(
            pat,
            FindExInfoBasic,
            &mut d as *mut _ as *mut _,
            FindExSearchNameMatch,
            None,
            FIND_FIRST_EX_LARGE_FETCH,
        )
    }
    .ok()?;
    let _find = FindHandle(h);
    let mut markers = 0u8;
    scratch.pending_ctx_dirs.clear();
    loop {
        let mut len = 0usize;
        while len < d.cFileName.len() && d.cFileName[len] != 0 {
            len += 1;
        }
        let wide = &d.cFileName[..len];
        let is_dot = (len == 1 && wide[0] == b'.' as u16)
            || (len == 2 && wide[0] == b'.' as u16 && wide[1] == b'.' as u16);
        if !is_dot {
            let attr = d.dwFileAttributes;
            let is_dir = attr & FILE_ATTRIBUTE_DIRECTORY.0 != 0;
            let link = attr & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 && matches!(d.dwReserved0, MOUNT_POINT | SYMLINK);
            let online = !is_dir && attr & (FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0 | FILE_ATTRIBUTE_RECALL_ON_OPEN.0) != 0;
            if link {
                skipped.links += 1;
            } else if online {
                skipped.online += 1;
            } else {
                let name = decode_utf16_stack(wide, &mut scratch.utf8_buf);
                if is_dir {
                    if (ignore_build && super::plan::is_build_dir_name(name)) || skip_child(dir, name) {
                        skipped.excluded += 1;
                    } else if ignore_build && super::plan::is_maybe_context_build_dir(name) {
                        scratch.pending_ctx_dirs.push(name.to_string());
                    } else {
                        dirs_out.push(join_rel(dir, name));
                    }
                } else {
                    if ignore_build {
                        markers |= super::plan::marker_flags(name);
                    }
                    if (ignore_build && super::plan::is_build_file_name(name)) || skip_child(dir, name) {
                        skipped.excluded += 1;
                    } else {
                        let size = (d.nFileSizeHigh as u64) << 32 | d.nFileSizeLow as u64;
                        let mtime = (d.ftLastWriteTime.dwHighDateTime as u64) << 32 | d.ftLastWriteTime.dwLowDateTime as u64;
                        files_out.push(Local { rel: join_rel(dir, name), size, mtime });
                    }
                }
            }
        }
        // SAFETY: `_find.0` é um handle válido aberto por `FindFirstFileExW` e `d` é `WIN32_FIND_DATAW` válido.
        if unsafe { FindNextFileW(_find.0, &mut d) }.is_err() {
            break;
        }
    }
    if !scratch.pending_ctx_dirs.is_empty() {
        for name in scratch.pending_ctx_dirs.drain(..) {
            if super::plan::is_context_build_dir(&name, markers) {
                skipped.excluded += 1;
            } else {
                dirs_out.push(join_rel(dir, &name));
            }
        }
    }
    Some(markers)
}

/// Como `scan_ex`, podendo detectar e pular automaticamente pastas de build, dependências e cache
/// sem descer dentro delas (inclusive pastas ambíguas como `target`/`build`/`dist` só quando há
/// arquivo de projeto ao lado na mesma pasta).
pub fn scan_ex_opts(root: &Path, ignore_build: bool, skip: &dyn Fn(&str) -> bool) -> Option<Scan> {
    if !root.is_dir() {
        return None;
    }
    let prefix = long_utf16_prefix(root);
    let mut scratch = DirScratch::new(&prefix);
    let mut rel_buf = String::new();
    let mut skip_child = |dir: &str, name: &str| {
        rel_buf.clear();
        if !dir.is_empty() {
            rel_buf.push_str(dir);
            rel_buf.push('\\');
        }
        rel_buf.push_str(name);
        skip(&rel_buf)
    };
    let mut out = Vec::new();
    let mut skipped = Skipped::default();
    let mut stack = vec![String::new()];
    let mut first = true;
    while let Some(dir) = stack.pop() {
        if scan_dir_single_pass(&mut scratch, &dir, ignore_build, &mut skip_child, &mut out, &mut stack, &mut skipped).is_none() {
            if first {
                return None;
            }
            skipped.inaccessible += 1;
            continue;
        }
        first = false;
    }
    Some(Scan { files: out, skipped })
}

/// Varredura paralela multi-profundidade com compartilhamento de trabalho (`4..=16` workers),
/// buffers UTF-16 reutilizáveis por thread, decodificação UTF-8 na pilha e detecção de marcadores
/// inline. Mantém saída determinística (ordenada por `rel`) e contagens de `Skipped` idênticas a `scan_ex_opts`.
pub fn scan_parallel(root: &Path, ignore_build: bool, skip: &(dyn Fn(&str) -> bool + Sync)) -> Option<Scan> {
    scan_parallel_inner(
        root,
        ignore_build,
        None,
        0,
        || {
            let mut rel_buf = String::new();
            move |dir: &str, name: &str| {
                rel_buf.clear();
                if !dir.is_empty() {
                    rel_buf.push_str(dir);
                    rel_buf.push('\\');
                }
                rel_buf.push_str(name);
                skip(&rel_buf)
            }
        },
    )
}

/// Varredura paralela segmento-primeiro usando [`super::plan::ExclusionMatcher`] pré-compilado e
/// pré-aquecendo opcionalmente `cache` com os marcadores descobertos em cada pasta visitada.
pub fn scan_parallel_with_matcher(
    root: &Path,
    ignore_build: bool,
    matcher: &super::plan::ExclusionMatcher,
    own_rel: Option<&str>,
    cache: Option<&BuildCache>,
) -> Option<Scan> {
    scan_parallel_with_matcher_max(root, ignore_build, matcher, own_rel, cache, 0)
}

/// Como [`scan_parallel_with_matcher`], limitando o pool de workers a `max_workers` (`0` = automático).
pub fn scan_parallel_with_matcher_max(
    root: &Path,
    ignore_build: bool,
    matcher: &super::plan::ExclusionMatcher,
    own_rel: Option<&str>,
    cache: Option<&BuildCache>,
    max_workers: usize,
) -> Option<Scan> {
    scan_parallel_inner(
        root,
        ignore_build,
        cache,
        max_workers,
        || {
            move |dir: &str, name: &str| {
                matcher.is_child_excluded(dir, name)
                    || own_rel.is_some_and(|o| super::plan::inside_joined(dir, name, o))
            }
        },
    )
}

fn scan_parallel_inner<Mk, F>(
    root: &Path,
    ignore_build: bool,
    cache: Option<&BuildCache>,
    max_workers: usize,
    make_skip: Mk,
) -> Option<Scan>
where
    Mk: Fn() -> F + Sync,
    F: FnMut(&str, &str) -> bool,
{
    if !root.is_dir() {
        return None;
    }
    let prefix = long_utf16_prefix(root);
    let mut root_scratch = DirScratch::new(&prefix);
    let mut root_skip = make_skip();
    let mut root_files = Vec::new();
    let mut root_subdirs = Vec::new();
    let mut root_skipped = Skipped::default();
    let root_markers = scan_dir_single_pass(
        &mut root_scratch,
        "",
        ignore_build,
        &mut root_skip,
        &mut root_files,
        &mut root_subdirs,
        &mut root_skipped,
    )?;
    if ignore_build {
        if let Some(c) = cache {
            c.insert_rel(String::new(), root_markers);
        }
    }
    if root_subdirs.is_empty() {
        root_files.sort_unstable_by(|a, b| a.rel.cmp(&b.rel));
        return Some(Scan { files: root_files, skipped: root_skipped });
    }

    let auto_workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(8)
        .clamp(4, 16);
    let workers = if max_workers > 0 { auto_workers.min(max_workers) } else { auto_workers };
    let share_target = workers * 2;
    struct QueueState {
        global: VecDeque<String>,
        active_workers: usize,
    }
    let initial_len = root_subdirs.len();
    let state = (
        Mutex::new(QueueState {
            global: VecDeque::from(root_subdirs),
            active_workers: 0,
        }),
        Condvar::new(),
    );
    let global_len = AtomicUsize::new(initial_len);
    let idle_workers = AtomicUsize::new(0);
    let merged: Mutex<(Vec<Vec<Local>>, Skipped, Vec<(String, u8)>)> =
        Mutex::new((vec![root_files], root_skipped, Vec::new()));

    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| {
                let mut scratch = DirScratch::new(&prefix);
                let mut skip_child = make_skip();
                let mut local_files: Vec<Local> = Vec::new();
                let mut local_stack: Vec<String> = Vec::new();
                let mut discovered: Vec<String> = Vec::new();
                let mut local_markers: Vec<(String, u8)> = Vec::new();
                let mut local_skipped = Skipped::default();
                let mut is_active = false;
                let record_markers = ignore_build && cache.is_some();

                loop {
                    if local_stack.len() > 1 && idle_workers.load(Relaxed) > 0 {
                        let spill = local_stack.len() / 2;
                        let split_at = local_stack.len() - spill;
                        let mut g = state.0.lock().unwrap_or_else(|e| e.into_inner());
                        g.global.extend(local_stack.drain(split_at..));
                        global_len.store(g.global.len(), Relaxed);
                        state.1.notify_all();
                    }
                    let dir = if let Some(d) = local_stack.pop() {
                        Some(d)
                    } else {
                        let mut g = state.0.lock().unwrap_or_else(|e| e.into_inner());
                        if is_active {
                            g.active_workers = g.active_workers.saturating_sub(1);
                            is_active = false;
                        }
                        loop {
                            if let Some(d) = g.global.pop_front() {
                                global_len.store(g.global.len(), Relaxed);
                                g.active_workers += 1;
                                is_active = true;
                                break Some(d);
                            }
                            if g.active_workers == 0 {
                                state.1.notify_all();
                                break None;
                            }
                            idle_workers.fetch_add(1, Relaxed);
                            g = state.1.wait(g).unwrap_or_else(|e| e.into_inner());
                            idle_workers.fetch_sub(1, Relaxed);
                        }
                    };
                    let Some(dir) = dir else { break };
                    discovered.clear();
                    match scan_dir_single_pass(
                        &mut scratch,
                        &dir,
                        ignore_build,
                        &mut skip_child,
                        &mut local_files,
                        &mut discovered,
                        &mut local_skipped,
                    ) {
                        None => local_skipped.inaccessible += 1,
                        Some(m) => {
                            if record_markers {
                                local_markers.push((dir, m));
                            }
                        }
                    }
                    if !discovered.is_empty() {
                        let keep = (discovered.len() / workers).max(1);
                        let should_share = idle_workers.load(Relaxed) > 0
                            || global_len.load(Relaxed) < share_target
                            || discovered.len() > keep * 2;
                        if should_share && (discovered.len() > 1 || !local_stack.is_empty()) {
                            let mut g = state.0.lock().unwrap_or_else(|e| e.into_inner());
                            let share_count = if discovered.len() > 1 {
                                discovered.len() - keep
                            } else {
                                1
                            };
                            if share_count > 0 {
                                let split_at = discovered.len() - share_count;
                                g.global.extend(discovered.drain(split_at..));
                                global_len.store(g.global.len(), Relaxed);
                                if share_count == 1 {
                                    state.1.notify_one();
                                } else {
                                    state.1.notify_all();
                                }
                            }
                        }
                        local_stack.extend(discovered.drain(..));
                    }
                }

                // Ordena a fatia local em paralelo antes de juntar.
                local_files.sort_unstable_by(|a, b| a.rel.cmp(&b.rel));
                let mut m = merged.lock().unwrap_or_else(|e| e.into_inner());
                if !local_files.is_empty() {
                    m.0.push(local_files);
                }
                m.1.links += local_skipped.links;
                m.1.online += local_skipped.online;
                m.1.excluded += local_skipped.excluded;
                m.1.inaccessible += local_skipped.inaccessible;
                if !local_markers.is_empty() {
                    m.2.extend(local_markers);
                }
            });
        }
    });

    let (mut chunks, skipped, markers_all) = merged.into_inner().unwrap_or_else(|e| e.into_inner());
    if ignore_build {
        if let Some(c) = cache {
            c.extend_rel(markers_all);
        }
    }
    let total_files: usize = chunks.iter().map(Vec::len).sum();
    let mut files = Vec::with_capacity(total_files);
    if let Some(first) = chunks.first_mut() {
        first.sort_unstable_by(|a, b| a.rel.cmp(&b.rel));
    }
    for mut chunk in chunks {
        files.append(&mut chunk);
    }
    files.sort_by(|a, b| a.rel.cmp(&b.rel));
    Some(Scan { files, skipped })
}

/// Cache thread-safe de marcadores de projeto por diretório durante uma operação (`load`, `replan`,
/// `simulate`, vigia), evitando repetir `read_dir` no mesmo diretório-pai para milhares de caminhos.
#[derive(Default)]
pub struct BuildCache {
    root: PathBuf,
    rel_markers: RwLock<HashMap<String, u8>>,
    abs_markers: RwLock<HashMap<PathBuf, u8>>,
}

impl BuildCache {
    pub fn for_root(root: PathBuf) -> Self {
        Self { root, rel_markers: RwLock::default(), abs_markers: RwLock::default() }
    }

    pub fn insert_rel(&self, rel_dir: String, markers: u8) {
        self.rel_markers.write().unwrap_or_else(|e| e.into_inner()).insert(rel_dir, markers);
    }

    pub fn extend_rel(&self, entries: impl IntoIterator<Item = (String, u8)>) {
        self.rel_markers.write().unwrap_or_else(|e| e.into_inner()).extend(entries);
    }

    fn markers_rel(&self, root: &Path, parent_rel: &str) -> u8 {
        if !self.root.as_os_str().is_empty() && self.root == root {
            if let Some(&m) = self.rel_markers.read().unwrap_or_else(|e| e.into_inner()).get(parent_rel) {
                return m;
            }
            let abs = if parent_rel.is_empty() { root.to_path_buf() } else { root.join(parent_rel) };
            let m = dir_markers(&abs);
            self.rel_markers.write().unwrap_or_else(|e| e.into_inner()).insert(parent_rel.to_string(), m);
            return m;
        }
        let abs = if parent_rel.is_empty() { root.to_path_buf() } else { root.join(parent_rel) };
        if let Some(&m) = self.abs_markers.read().unwrap_or_else(|e| e.into_inner()).get(&abs) {
            return m;
        }
        let m = dir_markers(&abs);
        self.abs_markers.write().unwrap_or_else(|e| e.into_inner()).insert(abs, m);
        m
    }

    /// Diz se o caminho de **arquivo** `rel` (sob `root`) cai numa pasta ou extensão de build/cache (zero alocações no caso comum).
    pub fn is_build_file(&self, root: &Path, rel: &str) -> bool {
        let (dir_part, file_name) = match rel.rsplit_once('\\') {
            Some((d, f)) => (d, f),
            None => ("", rel),
        };
        if file_name.is_empty() && dir_part.is_empty() {
            return false;
        }
        if super::plan::is_build_file_name(file_name) {
            return true;
        }
        if dir_part.is_empty() {
            return false;
        }
        let bytes = dir_part.as_bytes();
        let mut pos = 0usize;
        while pos < bytes.len() {
            let start = pos;
            while pos < bytes.len() && bytes[pos] != b'\\' {
                pos += 1;
            }
            let part = &dir_part[start..pos];
            if pos < bytes.len() {
                pos += 1;
            }
            if part.is_empty() {
                continue;
            }
            if super::plan::is_build_dir_name(part) {
                return true;
            }
            if super::plan::is_maybe_context_build_dir(part) {
                let parent_rel = if start == 0 { "" } else { dir_part[..start - 1].trim_end_matches('\\') };
                if super::plan::is_context_build_dir(part, self.markers_rel(root, parent_rel)) {
                    return true;
                }
            }
        }
        false
    }

    /// Diz se um evento do vigia em `rel` (que pode ser arquivo OU pasta) cai em build/cache.
    pub fn is_build_watch(&self, root: &Path, rel: &str) -> bool {
        let trimmed = rel.trim_matches('\\');
        if trimmed.is_empty() {
            return false;
        }
        let last_name = trimmed.rsplit_once('\\').map_or(trimmed, |(_, f)| f);
        if super::plan::is_build_file_name(last_name) {
            return true;
        }
        let bytes = trimmed.as_bytes();
        let mut pos = 0usize;
        while pos < bytes.len() {
            let start = pos;
            while pos < bytes.len() && bytes[pos] != b'\\' {
                pos += 1;
            }
            let part = &trimmed[start..pos];
            let is_last = pos >= bytes.len();
            if pos < bytes.len() {
                pos += 1;
            }
            if part.is_empty() {
                continue;
            }
            let is_dir_part = !is_last || root.join(&trimmed[..start + part.len()]).is_dir();
            if is_dir_part {
                if super::plan::is_build_dir_name(part) {
                    return true;
                }
                if super::plan::is_maybe_context_build_dir(part) {
                    let parent_rel = if start == 0 { "" } else { trimmed[..start - 1].trim_end_matches('\\') };
                    if super::plan::is_context_build_dir(part, self.markers_rel(root, parent_rel)) {
                        return true;
                    }
                }
            }
        }
        false
    }
}

/// Sonda `(size, mtime)` de `rel` usando um buffer UTF-16 pré-alocado (`GetFileAttributesExW` no caminho
/// rápido sem reparse point e `FindFirstFileExW` pontual se houver reparse point), com paridade exata
/// com `stat_local` (ignora pastas, links/junções e arquivos só online).
fn stat_local_buf(scratch: &mut DirScratch, rel: &str) -> Option<(u64, u64)> {
    let wpath = scratch.build_file_path(rel);
    let mut fad = WIN32_FILE_ATTRIBUTE_DATA::default();
    // SAFETY: `wpath` é UTF-16 NUL-terminado válido (`scratch.path_buf`) e `fad` é struct mutável do tamanho esperado.
    unsafe { GetFileAttributesExW(wpath, GetFileExInfoStandard, &mut fad as *mut _ as *mut _) }.ok()?;
    let attr = fad.dwFileAttributes;
    let is_dir = attr & FILE_ATTRIBUTE_DIRECTORY.0 != 0;
    let online = attr & (FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0 | FILE_ATTRIBUTE_RECALL_ON_OPEN.0) != 0;
    if is_dir || online {
        return None;
    }
    if attr & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        let mut d = WIN32_FIND_DATAW::default();
        // SAFETY: `wpath` é UTF-16 NUL-terminado válido e `d` é `WIN32_FIND_DATAW` mutável.
        let h = unsafe {
            FindFirstFileExW(
                wpath,
                FindExInfoBasic,
                &mut d as *mut _ as *mut _,
                FindExSearchNameMatch,
                None,
                FIND_FIRST_EX_FLAGS(0),
            )
        }
        .ok()?;
        let _find = FindHandle(h);
        if matches!(d.dwReserved0, MOUNT_POINT | SYMLINK) {
            return None;
        }
    }
    let size = (fad.nFileSizeHigh as u64) << 32 | fad.nFileSizeLow as u64;
    let mtime = (fad.ftLastWriteTime.dwHighDateTime as u64) << 32 | fad.ftLastWriteTime.dwLowDateTime as u64;
    Some((size, mtime))
}

#[inline]
fn fold_name_to_stack<'a>(name: &str, buf: &'a mut [u8; 260]) -> Option<&'a str> {
    if !name.is_ascii() || name.len() > buf.len() {
        return None;
    }
    for (dst, &src) in buf.iter_mut().zip(name.as_bytes()) {
        *dst = src.to_ascii_lowercase();
    }
    // SAFETY: bytes ASCII em minúsculas são UTF-8 válidos.
    Some(unsafe { std::str::from_utf8_unchecked(&buf[..name.len()]) })
}

#[inline]
fn name_eq_win(a: &str, b: &str) -> bool {
    if a.is_ascii() && b.is_ascii() {
        a.eq_ignore_ascii_case(b)
    } else {
        a.to_lowercase() == b.to_lowercase()
    }
}

/// Sonda em paralelo o estado local `(size, mtime)` de uma lista de caminhos relativos sob `root`,
/// agrupando por diretório-pai (`FindFirstFileExW(FIND_FIRST_EX_LARGE_FETCH)` quando o diretório tem
/// `>= 4` candidatos ou precisa de marcadores de build, e `GetFileAttributesExW` sem alocação para
/// pastas esparsas). Também pré-popula `cache` com os marcadores de todos os ancestrais necessários.
pub fn probe_indexed_parallel(
    root: &Path,
    build_on: bool,
    rels: &[&str],
    cache: &BuildCache,
) -> Vec<Option<(u64, u64)>> {
    if rels.is_empty() {
        return Vec::new();
    }
    struct DirGroup<'a> {
        dir: &'a str,
        items: Vec<(usize, &'a str)>,
        needs_markers: bool,
    }

    let mut group_idx: HashMap<&str, usize> = HashMap::new();
    let mut groups: Vec<DirGroup<'_>> = Vec::new();
    let mut marker_ancestors: HashSet<&str> = HashSet::new();

    for (idx, &rel) in rels.iter().enumerate() {
        let (dir, name) = rel.rsplit_once('\\').unwrap_or(("", rel));
        if let Some(&gi) = group_idx.get(dir) {
            groups[gi].items.push((idx, name));
        } else {
            let gi = groups.len();
            group_idx.insert(dir, gi);
            groups.push(DirGroup { dir, items: vec![(idx, name)], needs_markers: false });
        }
        if build_on && !dir.is_empty() {
            // Identifica ancestrais imediatos de pastas potencialmente de build (`target`, `build`, `bin`, etc.).
            let bytes = dir.as_bytes();
            let mut pos = 0usize;
            while pos < bytes.len() {
                let start = pos;
                while pos < bytes.len() && bytes[pos] != b'\\' {
                    pos += 1;
                }
                let part = &dir[start..pos];
                if pos < bytes.len() {
                    pos += 1;
                }
                if !part.is_empty() && super::plan::is_maybe_context_build_dir(part) {
                    let anc = if start == 0 { "" } else { dir[..start - 1].trim_end_matches('\\') };
                    marker_ancestors.insert(anc);
                }
            }
        }
    }

    for anc in marker_ancestors {
        if let Some(&gi) = group_idx.get(anc) {
            groups[gi].needs_markers = true;
        } else {
            let gi = groups.len();
            group_idx.insert(anc, gi);
            groups.push(DirGroup { dir: anc, items: Vec::new(), needs_markers: true });
        }
    }

    let prefix = long_utf16_prefix(root);
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(8)
        .clamp(4, 16)
        .min(groups.len().max(1));
    let next_group = AtomicUsize::new(0);
    let merged: Mutex<(Vec<(usize, (u64, u64))>, Vec<(String, u8)>)> = Mutex::default();

    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| {
                let mut scratch = DirScratch::new(&prefix);
                let mut local_hits: Vec<(usize, (u64, u64))> = Vec::new();
                let mut local_markers: Vec<(String, u8)> = Vec::new();
                let mut lookup: HashMap<String, Vec<usize>> = HashMap::new();
                let mut fold_buf = [0u8; 260];

                loop {
                    let gi = next_group.fetch_add(1, Relaxed);
                    if gi >= groups.len() {
                        break;
                    }
                    let g = &groups[gi];
                    if !g.needs_markers && g.items.len() < 4 {
                        for &(idx, _) in &g.items {
                            if let Some(st) = stat_local_buf(&mut scratch, rels[idx]) {
                                local_hits.push((idx, st));
                            }
                        }
                        continue;
                    }

                    let use_map = g.items.len() > 8;
                    if use_map {
                        lookup.clear();
                        for &(idx, name) in &g.items {
                            let key = if name.is_ascii() { name.to_ascii_lowercase() } else { name.to_lowercase() };
                            lookup.entry(key).or_default().push(idx);
                        }
                    }

                    let pat = scratch.build_wildcard(g.dir);
                    let mut d = WIN32_FIND_DATAW::default();
                    // SAFETY: `pat` é UTF-16 NUL-terminado válido (`scratch.path_buf`) e `d` é `WIN32_FIND_DATAW` mutável.
                    let h = unsafe {
                        FindFirstFileExW(
                            pat,
                            FindExInfoBasic,
                            &mut d as *mut _ as *mut _,
                            FindExSearchNameMatch,
                            None,
                            FIND_FIRST_EX_LARGE_FETCH,
                        )
                    };
                    let Ok(h) = h else {
                        if g.needs_markers {
                            local_markers.push((g.dir.to_string(), 0));
                        }
                        continue;
                    };
                    let _find = FindHandle(h);
                    let mut markers = 0u8;
                    let mut matched_count = 0usize;
                    let want_count = g.items.len();
                    loop {
                        let mut len = 0usize;
                        while len < d.cFileName.len() && d.cFileName[len] != 0 {
                            len += 1;
                        }
                        let wide = &d.cFileName[..len];
                        let is_dot = (len == 1 && wide[0] == b'.' as u16)
                            || (len == 2 && wide[0] == b'.' as u16 && wide[1] == b'.' as u16);
                        if !is_dot {
                            let attr = d.dwFileAttributes;
                            let is_dir = attr & FILE_ATTRIBUTE_DIRECTORY.0 != 0;
                            if !is_dir {
                                let link = attr & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
                                    && matches!(d.dwReserved0, MOUNT_POINT | SYMLINK);
                                let online = attr & (FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0 | FILE_ATTRIBUTE_RECALL_ON_OPEN.0) != 0;
                                let name = decode_utf16_stack(wide, &mut scratch.utf8_buf);
                                if g.needs_markers && !link {
                                    markers |= super::plan::marker_flags(name);
                                }
                                if !link && !online && !g.items.is_empty() {
                                    let size = (d.nFileSizeHigh as u64) << 32 | d.nFileSizeLow as u64;
                                    let mtime = (d.ftLastWriteTime.dwHighDateTime as u64) << 32 | d.ftLastWriteTime.dwLowDateTime as u64;
                                    if use_map {
                                        if let Some(folded) = fold_name_to_stack(name, &mut fold_buf) {
                                            if let Some(idxs) = lookup.get(folded) {
                                                for &idx in idxs {
                                                    local_hits.push((idx, (size, mtime)));
                                                    matched_count += 1;
                                                }
                                            }
                                        } else {
                                            let folded = name.to_lowercase();
                                            if let Some(idxs) = lookup.get(&folded) {
                                                for &idx in idxs {
                                                    local_hits.push((idx, (size, mtime)));
                                                    matched_count += 1;
                                                }
                                            }
                                        }
                                    } else {
                                        for &(idx, target) in &g.items {
                                            if name_eq_win(name, target) {
                                                local_hits.push((idx, (size, mtime)));
                                                matched_count += 1;
                                            }
                                        }
                                    }
                                    if !g.needs_markers && matched_count >= want_count {
                                        break;
                                    }
                                }
                            }
                        }
                        // SAFETY: `_find.0` é um handle válido aberto por `FindFirstFileExW` e `d` é `WIN32_FIND_DATAW` válido.
                        if unsafe { FindNextFileW(_find.0, &mut d) }.is_err() {
                            break;
                        }
                    }
                    if g.needs_markers {
                        local_markers.push((g.dir.to_string(), markers));
                    }
                }

                let mut m = merged.lock().unwrap_or_else(|e| e.into_inner());
                m.0.extend(local_hits);
                m.1.extend(local_markers);
            });
        }
    });

    let (hits, markers_all) = merged.into_inner().unwrap_or_else(|e| e.into_inner());
    if build_on && !markers_all.is_empty() {
        cache.extend_rel(markers_all);
    }
    let mut out = vec![None; rels.len()];
    for (idx, st) in hits {
        out[idx] = Some(st);
    }
    out
}

/// Marcadores de projeto encontrados nos arquivos diretamente dentro de `dir`.
pub fn dir_markers(dir: &Path) -> u8 {
    let Ok(rd) = std::fs::read_dir(long(dir)) else { return 0 };
    let mut m = 0u8;
    for e in rd.flatten() {
        if e.file_type().is_ok_and(|t| !t.is_dir()) {
            m |= super::plan::marker_flags(&e.file_name().to_string_lossy());
        }
    }
    m
}

/// Atalho sem cache para testes/checagem pontual de arquivo.
pub fn is_build_rel(root: &Path, rel: &str) -> bool {
    BuildCache::default().is_build_file(root, rel)
}

/// Varre um arquivo único (`rel` é o nome dele no Drive). `None` quando a pasta-mãe não existe (ou
/// o caminho virou pasta); `Some(vazio)` quando a pasta existe e o arquivo sumiu localmente.
pub fn scan_file(path: &Path, rel: &str) -> Option<Scan> {
    if let Some((size, mtime)) = stat(path) {
        return Some(Scan { files: vec![Local { rel: rel.into(), size, mtime }], skipped: Skipped::default() });
    }
    if path.exists() || !path.parent().is_some_and(Path::is_dir) {
        return None;
    }
    Some(Scan::default())
}

/// Tamanho e data de um arquivo agora.
pub fn stat(p: &Path) -> Option<(u64, u64)> {
    use std::os::windows::fs::MetadataExt;
    let m = std::fs::metadata(p).ok()?;
    m.is_file().then(|| (m.file_size(), m.last_write_time()))
}

/// Como `stat`, mas seguindo as mesmas regras de `scan_ex` (caminho longo, sem seguir link/junção
/// nem contar arquivo só online).
pub fn stat_local(p: &Path) -> Option<(u64, u64)> {
    use std::os::windows::fs::MetadataExt;
    let m = std::fs::symlink_metadata(long(p)).ok()?;
    let attr = m.file_attributes();
    let dir = attr & FILE_ATTRIBUTE_DIRECTORY.0 != 0;
    let link = m.file_type().is_symlink() || (attr & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 && dir);
    let online = attr & (FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0 | FILE_ATTRIBUTE_RECALL_ON_OPEN.0) != 0;
    (!dir && !link && !online).then(|| (m.file_size(), m.last_write_time()))
}

/// Diz se existe ao menos um arquivo regular não excluído em `root`, parando no primeiro encontrado.
/// Devolve `None` se a raiz não existir ou não puder ser aberta (ex.: acesso negado).
pub fn has_any_file(root: &Path, ignore_build: bool, skip: &dyn Fn(&str) -> bool) -> Option<bool> {
    if !root.is_dir() {
        return None;
    }
    let prefix = long_utf16_prefix(root);
    let mut scratch = DirScratch::new(&prefix);
    let mut rel_buf = String::new();
    let mut skip_child = |dir: &str, name: &str| {
        rel_buf.clear();
        if !dir.is_empty() {
            rel_buf.push_str(dir);
            rel_buf.push('\\');
        }
        rel_buf.push_str(name);
        skip(&rel_buf)
    };
    let mut skipped = Skipped::default();
    let mut stack = vec![String::new()];
    let mut files = Vec::new();
    let mut first = true;
    while let Some(dir) = stack.pop() {
        files.clear();
        if scan_dir_single_pass(&mut scratch, &dir, ignore_build, &mut skip_child, &mut files, &mut stack, &mut skipped).is_none() {
            if first {
                return None;
            }
            continue;
        }
        first = false;
        if !files.is_empty() {
            return Some(true);
        }
    }
    Some(false)
}

/// Vigia `root` (com subpastas) e chama `changed` a cada lote de mudanças, enquanto `alive` disser sim.
/// Pasta ausente: tenta de novo a cada minuto.
/// shortcut: a thread de uma pasta tirada da lista só sai na próxima mudança nela (ou no próximo minuto, se
/// ausente); a alça aberta segura a remoção segura de um pendrive. Trocar por E/S sobreposta e
/// `RegisterDeviceNotification` quando incomodar.
/// Mudanças em caminhos que `skip` recusa (a pasta de dados do Prisma) não contam: senão a gravação do índice
/// acordaria a vigia e daria uma rodada atrás da outra.
pub fn watch(root: PathBuf, alive: impl Fn() -> bool, skip: impl Fn(&str) -> bool, changed: impl Fn()) {
    watch_dir(root, true, alive, skip, changed);
}

/// Vigia `root` (com subpastas quando `recursive` é verdadeiro) e chama `changed` quando algo não
/// recusado por `skip` muda. Pasta ausente: tenta de novo a cada minuto.
pub fn watch_dir(root: PathBuf, recursive: bool, alive: impl Fn() -> bool, skip: impl Fn(&str) -> bool, changed: impl Fn()) {
    while alive() {
        let h = unsafe {
            CreateFileW(
                &HSTRING::from(long(&root)),
                FILE_LIST_DIRECTORY.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                None,
            )
        };
        let Ok(h) = h else {
            std::thread::sleep(std::time::Duration::from_secs(60));
            continue;
        };
        let mut buf = vec![0u32; 16 << 10];
        let filter = FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME | FILE_NOTIFY_CHANGE_SIZE | FILE_NOTIFY_CHANGE_LAST_WRITE;
        loop {
            let mut got = 0u32;
            let ok = unsafe { ReadDirectoryChangesW(h, buf.as_mut_ptr() as *mut _, (buf.len() * 4) as u32, recursive, filter, Some(&mut got), None, None) };
            if ok.is_err() || !alive() {
                break;
            }
            // got 0: o buffer transbordou e não diz o que mudou; conta como mudança.
            if got == 0 || names(&buf, got as usize).iter().any(|n| !skip(n)) {
                changed();
            }
        }
        unsafe {
            let _ = CloseHandle(h);
        }
        if alive() {
            // Pasta apagada ou disco tirado: espera antes de tentar abrir de novo.
            std::thread::sleep(std::time::Duration::from_secs(60));
        }
    }
}

/// Caminhos relativos de um lote de `FILE_NOTIFY_INFORMATION` (`got` bytes de `buf`).
fn names(buf: &[u32], got: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while at + 12 <= got {
        // Cada registro começa alinhado a 4 bytes: próximo (bytes), ação, tamanho do nome (bytes), nome UTF-16.
        let w = at / 4;
        let (next, len) = (buf[w] as usize, buf[w + 2] as usize);
        let units = unsafe { std::slice::from_raw_parts((buf.as_ptr().add(w + 3)) as *const u16, (len / 2).min((got - at - 12) / 2)) };
        out.push(String::from_utf16_lossy(units));
        if next == 0 {
            break;
        }
        at += next;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varre_e_pula() {
        let root = std::env::temp_dir().join(format!("prisma-backup-scan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("sub\\fundo")).unwrap();
        std::fs::create_dir_all(root.join("fora")).unwrap();
        std::fs::write(root.join("a.txt"), "abc").unwrap();
        std::fs::write(root.join("sub\\fundo\\b.bin"), [0u8; 10]).unwrap();
        std::fs::write(root.join("fora\\c.txt"), "x").unwrap();
        let mut got = scan(&root, &|rel| rel == "fora").unwrap();
        got.sort_by(|a, b| a.rel.cmp(&b.rel));
        let rels: Vec<_> = got.iter().map(|l| (l.rel.as_str(), l.size)).collect();
        assert_eq!(rels, [("a.txt", 3), ("sub\\fundo\\b.bin", 10)]);
        assert_eq!(stat(&root.join("a.txt")).map(|s| s.0), Some(3));
        assert_eq!(stat(&root.join("a.txt")).map(|s| s.1), Some(got[0].mtime));
        assert!(scan(&root.join("nao existe"), &|_| false).is_none());
        // Pasta vazia existe: lista vazia, não ausente.
        assert_eq!(scan(&root.join("fora"), &|_| true), Some(vec![]));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ignora_build_dependencias_e_cache() {
        let root = std::env::temp_dir().join(format!("prisma-backup-build-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        // Projeto Rust: target/ deve ser ignorado, src/ fica.
        std::fs::create_dir_all(root.join("rust_app\\target\\debug")).unwrap();
        std::fs::create_dir_all(root.join("rust_app\\src")).unwrap();
        std::fs::write(root.join("rust_app\\Cargo.toml"), "[package]").unwrap();
        std::fs::write(root.join("rust_app\\src\\main.rs"), "fn main() {}").unwrap();
        std::fs::write(root.join("rust_app\\target\\debug\\app.exe"), "bin").unwrap();
        // Projeto JS: node_modules/ e dist/ ignorados, index.js fica.
        std::fs::create_dir_all(root.join("web\\node_modules\\pkg")).unwrap();
        std::fs::create_dir_all(root.join("web\\dist")).unwrap();
        std::fs::write(root.join("web\\package.json"), "{}").unwrap();
        std::fs::write(root.join("web\\index.js"), "1").unwrap();
        std::fs::write(root.join("web\\node_modules\\pkg\\a.js"), "2").unwrap();
        std::fs::write(root.join("web\\dist\\bundle.js"), "3").unwrap();
        // Pasta comum sem arquivo de projeto: target/, build-notas.txt e modelo.obj NÃO são ignorados; .venv e *.pdb são.
        std::fs::create_dir_all(root.join("docs\\target")).unwrap();
        std::fs::create_dir_all(root.join("docs\\.venv\\lib")).unwrap();
        std::fs::write(root.join("docs\\target\\notas.txt"), "ok").unwrap();
        std::fs::write(root.join("docs\\build-notas.txt"), "ok").unwrap();
        std::fs::write(root.join("docs\\modelo.obj"), "3d").unwrap();
        std::fs::write(root.join("docs\\.venv\\lib\\x.py"), "skip").unwrap();
        std::fs::write(root.join("docs\\debug.pdb"), "skip").unwrap();

        let s = scan_ex_opts(&root, true, &|_| false).unwrap();
        let mut rels: Vec<_> = s.files.iter().map(|f| f.rel.as_str()).collect();
        rels.sort();
        assert_eq!(rels, ["docs\\build-notas.txt", "docs\\modelo.obj", "docs\\target\\notas.txt", "rust_app\\Cargo.toml", "rust_app\\src\\main.rs", "web\\index.js", "web\\package.json"]);
        let cache = BuildCache::default();
        assert!(cache.is_build_file(&root, "rust_app\\target\\debug\\app.exe"));
        assert!(cache.is_build_watch(&root, "rust_app\\target"));
        assert!(cache.is_build_file(&root, "web\\node_modules\\pkg\\a.js"));
        assert!(cache.is_build_file(&root, "web\\dist\\bundle.js"));
        assert!(cache.is_build_file(&root, "docs\\.venv\\lib\\x.py"));
        assert!(cache.is_build_file(&root, "docs\\debug.pdb"));
        assert!(!cache.is_build_file(&root, "docs\\target\\notas.txt"));
        assert!(!cache.is_build_file(&root, "docs\\build-notas.txt"));
        assert!(!cache.is_build_file(&root, "docs\\modelo.obj"));
        assert!(!cache.is_build_file(&root, "rust_app\\src\\main.rs"));
        // Com a opção desligada, tudo entra.
        let all = scan_ex_opts(&root, false, &|_| false).unwrap();
        assert_eq!(all.files.len(), 12);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn conta_ignorados() {
        let root = std::env::temp_dir().join(format!("prisma-backup-scan-skip-{}", std::process::id()));
        let target = std::env::temp_dir().join(format!("prisma-backup-scan-alvo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&target);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(root.join("ok.txt"), "1").unwrap();
        std::fs::write(root.join("pula.tmp"), "2").unwrap();
        std::fs::write(target.join("dentro.txt"), "3").unwrap();
        let junc = root.join("atalho");
        let linked = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&junc)
            .arg(&target)
            .output()
            .is_ok_and(|o| o.status.success());
        let res = scan_ex(&root, &|rel| rel.ends_with(".tmp")).unwrap();
        assert_eq!(res.files.len(), 1);
        assert_eq!(res.files[0].rel, "ok.txt");
        assert_eq!(res.skipped.excluded, 1);
        assert_eq!(res.skipped.links, usize::from(linked));
        assert_eq!(res.skipped.total(), 1 + usize::from(linked));
        if linked {
            let _ = std::fs::remove_dir(&junc);
        }
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&target);
    }

    #[test]
    fn varre_arquivo_unico() {
        let dir = std::env::temp_dir().join(format!("prisma-backup-scan-file-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("doc.txt");
        std::fs::write(&file, b"abcd").unwrap();
        let got = scan_file(&file, "doc.txt").unwrap();
        assert_eq!(got.files.len(), 1);
        assert_eq!(got.files[0].rel, "doc.txt");
        assert_eq!(got.files[0].size, 4);
        std::fs::remove_file(&file).unwrap();
        // Pasta-mãe existe e arquivo sumiu: devolve lista vazia (não ausente).
        assert_eq!(scan_file(&file, "doc.txt"), Some(Scan::default()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(scan_file(&file, "doc.txt").is_none());
    }

    #[test]
    fn varredura_paralela_identica_a_sequencial() {
        let root = std::env::temp_dir().join(format!("prisma-backup-scan-par-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for d in ["a\\x", "b\\y", "c\\z", "d\\node_modules\\pkg", "e\\target"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        std::fs::write(root.join("e\\Cargo.toml"), "[package]").unwrap();
        std::fs::write(root.join("e\\target\\bin.exe"), "bin").unwrap();
        std::fs::write(root.join("d\\node_modules\\pkg\\dep.js"), "dep").unwrap();
        std::fs::write(root.join("a\\x\\1.txt"), "1").unwrap();
        std::fs::write(root.join("a\\x\\skip.tmp"), "s").unwrap();
        std::fs::write(root.join("b\\y\\2.txt"), "22").unwrap();
        std::fs::write(root.join("c\\z\\3.txt"), "333").unwrap();
        std::fs::write(root.join("root.txt"), "r").unwrap();

        let skip = |rel: &str| rel.ends_with(".tmp");
        let mut seq = scan_ex_opts(&root, true, &skip).unwrap();
        seq.files.sort_by(|a, b| a.rel.cmp(&b.rel));
        let par = scan_parallel(&root, true, &skip).unwrap();
        assert_eq!(par.files, seq.files);
        assert_eq!(par.skipped, seq.skipped);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn varredura_paralela_subpasta_unica_preaquece_build_cache() {
        let root = std::env::temp_dir().join(format!("prisma-backup-scan-single-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        // Raiz com UMA única subpasta de topo (`unico`), contendo dezenas de subpastas aninhadas.
        for i in 0..24 {
            let d = root.join(format!("unico\\mod_{i:02}\\src"));
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("lib.rs"), format!("// {i}")).unwrap();
            std::fs::write(d.join("temp.tmp"), "skip").unwrap();
        }
        std::fs::create_dir_all(root.join("unico\\mod_00\\target\\release")).unwrap();
        std::fs::write(root.join("unico\\mod_00\\Cargo.toml"), "[package]").unwrap();
        std::fs::write(root.join("unico\\mod_00\\target\\release\\out.exe"), "bin").unwrap();
        std::fs::create_dir_all(root.join("unico\\mod_01\\bin\\Debug")).unwrap();
        std::fs::write(root.join("unico\\mod_01\\App.csproj"), "<Project/>").unwrap();
        std::fs::write(root.join("unico\\mod_01\\bin\\Debug\\app.dll"), "dll").unwrap();
        std::fs::create_dir_all(root.join("unico\\docs\\target")).unwrap();
        std::fs::write(root.join("unico\\docs\\target\\keep.txt"), "keep").unwrap();

        let excl = vec!["*.tmp".to_string()];
        let matcher = super::super::plan::ExclusionMatcher::new(&excl);
        let cache = BuildCache::for_root(root.clone());
        let par = scan_parallel_with_matcher(&root, true, &matcher, None, Some(&cache)).unwrap();
        let mut seq = scan_ex_opts(&root, true, &|r| matcher.is_excluded(r)).unwrap();
        seq.files.sort_by(|a, b| a.rel.cmp(&b.rel));
        assert_eq!(par.files, seq.files);
        assert_eq!(par.skipped, seq.skipped);
        assert!(cache.is_build_file(&root, "unico\\mod_00\\target\\release\\out.exe"));
        assert!(cache.is_build_file(&root, "unico\\mod_01\\bin\\Debug\\app.dll"));
        assert!(!cache.is_build_file(&root, "unico\\docs\\target\\keep.txt"));
        let _ = std::fs::remove_dir_all(&root);
    }
}

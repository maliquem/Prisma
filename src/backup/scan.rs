//! Varredura da pasta (tamanho e data, sem abrir arquivo) e vigia de mudanças, sem administrador.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex};

use windows::core::HSTRING;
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

/// Caminho com `\\?\`, para passar de 260 letras.
fn long(p: &Path) -> String {
    let s = p.display().to_string();
    if s.starts_with(r"\\?\") {
        s
    } else if let Some(unc) = s.strip_prefix(r"\\") {
        format!(r"\\?\UNC\{unc}")
    } else {
        format!(r"\\?\{s}")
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

struct RawEntry {
    name: String,
    is_dir: bool,
    size: u64,
    mtime: u64,
}

/// Lê as entradas de `dir` sob `root`, contando links/online pulados e marcadores de projeto.
/// Devolve `None` se `FindFirstFileExW` falhar ao abrir a pasta.
fn read_dir_entries(root: &Path, dir: &str, ignore_build: bool, skipped: &mut Skipped) -> Option<(Vec<RawEntry>, u8)> {
    let pat = HSTRING::from(long(&root.join(dir).join("*")));
    let mut d = WIN32_FIND_DATAW::default();
    let h = unsafe { FindFirstFileExW(&pat, FindExInfoBasic, &mut d as *mut _ as *mut _, FindExSearchNameMatch, None, FIND_FIRST_EX_LARGE_FETCH) }.ok()?;
    let mut entries = Vec::new();
    let mut markers = 0u8;
    loop {
        let len = d.cFileName.iter().position(|&c| c == 0).unwrap_or(d.cFileName.len());
        let name = String::from_utf16_lossy(&d.cFileName[..len]);
        let attr = d.dwFileAttributes;
        let is_dir = attr & FILE_ATTRIBUTE_DIRECTORY.0 != 0;
        let link = attr & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 && matches!(d.dwReserved0, MOUNT_POINT | SYMLINK);
        let online = !is_dir && attr & (FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0 | FILE_ATTRIBUTE_RECALL_ON_OPEN.0) != 0;
        if name != "." && name != ".." {
            if link {
                skipped.links += 1;
            } else if online {
                skipped.online += 1;
            } else {
                if ignore_build && !is_dir {
                    markers |= super::plan::marker_flags(&name);
                }
                let size = (d.nFileSizeHigh as u64) << 32 | d.nFileSizeLow as u64;
                let mtime = (d.ftLastWriteTime.dwHighDateTime as u64) << 32 | d.ftLastWriteTime.dwLowDateTime as u64;
                entries.push(RawEntry { name, is_dir, size, mtime });
            }
        }
        if unsafe { FindNextFileW(h, &mut d) }.is_err() {
            break;
        }
    }
    unsafe {
        let _ = FindClose(h);
    }
    Some((entries, markers))
}

/// Como `scan_ex`, podendo detectar e pular automaticamente pastas de build, dependências e cache
/// sem descer dentro delas (inclusive pastas ambíguas como `target`/`build`/`dist` só quando há
/// arquivo de projeto ao lado na mesma pasta).
pub fn scan_ex_opts(root: &Path, ignore_build: bool, skip: &dyn Fn(&str) -> bool) -> Option<Scan> {
    if !root.is_dir() {
        return None;
    }
    let mut out = Vec::new();
    let mut skipped = Skipped::default();
    let mut stack = vec![String::new()];
    let mut first = true;
    while let Some(dir) = stack.pop() {
        let Some((entries, markers)) = read_dir_entries(root, &dir, ignore_build, &mut skipped) else {
            if first {
                return None;
            }
            skipped.inaccessible += 1;
            continue;
        };
        first = false;
        for e in entries {
            let rel = if dir.is_empty() { e.name.clone() } else { format!("{dir}\\{}", e.name) };
            let build = ignore_build
                && if e.is_dir {
                    super::plan::is_build_dir_name(&e.name) || super::plan::is_context_build_dir(&e.name, markers)
                } else {
                    super::plan::is_build_file_name(&e.name)
                };
            if build || skip(&rel) {
                skipped.excluded += 1;
            } else if e.is_dir {
                stack.push(rel);
            } else {
                out.push(Local { rel, size: e.size, mtime: e.mtime });
            }
        }
    }
    Some(Scan { files: out, skipped })
}

/// Varredura paralela limitada a 4 workers (fila compartilhada entre subárvores), mantendo
/// saída determinística (ordenada por `rel`) e contagens de `Skipped` idênticas a `scan_ex_opts`.
pub fn scan_parallel(root: &Path, ignore_build: bool, skip: &(dyn Fn(&str) -> bool + Sync)) -> Option<Scan> {
    if !root.is_dir() {
        return None;
    }
    let mut root_skipped = Skipped::default();
    let (entries, markers) = read_dir_entries(root, "", ignore_build, &mut root_skipped)?;
    let mut root_files = Vec::new();
    let mut subdirs = VecDeque::new();
    for e in entries {
        let rel = e.name.clone();
        let build = ignore_build
            && if e.is_dir {
                super::plan::is_build_dir_name(&e.name) || super::plan::is_context_build_dir(&e.name, markers)
            } else {
                super::plan::is_build_file_name(&e.name)
            };
        if build || skip(&rel) {
            root_skipped.excluded += 1;
        } else if e.is_dir {
            subdirs.push_back(rel);
        } else {
            root_files.push(Local { rel, size: e.size, mtime: e.mtime });
        }
    }
    if subdirs.len() <= 1 {
        let mut stack: Vec<String> = subdirs.into_iter().collect();
        while let Some(dir) = stack.pop() {
            let Some((entries, markers)) = read_dir_entries(root, &dir, ignore_build, &mut root_skipped) else {
                root_skipped.inaccessible += 1;
                continue;
            };
            for e in entries {
                let rel = format!("{dir}\\{}", e.name);
                let build = ignore_build
                    && if e.is_dir {
                        super::plan::is_build_dir_name(&e.name) || super::plan::is_context_build_dir(&e.name, markers)
                    } else {
                        super::plan::is_build_file_name(&e.name)
                    };
                if build || skip(&rel) {
                    root_skipped.excluded += 1;
                } else if e.is_dir {
                    stack.push(rel);
                } else {
                    root_files.push(Local { rel, size: e.size, mtime: e.mtime });
                }
            }
        }
        root_files.sort_by(|a, b| a.rel.cmp(&b.rel));
        return Some(Scan { files: root_files, skipped: root_skipped });
    }

    let workers = subdirs.len().min(4);
    let state = (Mutex::new((subdirs, 0usize)), Condvar::new());
    let merged: Mutex<(Vec<Local>, Skipped)> = Mutex::new((root_files, root_skipped));
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| {
                let mut local_files = Vec::new();
                let mut local_skipped = Skipped::default();
                loop {
                    let dir = {
                        let mut g = state.0.lock().unwrap_or_else(|e| e.into_inner());
                        loop {
                            if let Some(d) = g.0.pop_front() {
                                g.1 += 1;
                                break Some(d);
                            }
                            if g.1 == 0 {
                                break None;
                            }
                            g = state.1.wait(g).unwrap_or_else(|e| e.into_inner());
                        }
                    };
                    let Some(dir) = dir else { break };
                    let mut discovered = Vec::new();
                    match read_dir_entries(root, &dir, ignore_build, &mut local_skipped) {
                        None => local_skipped.inaccessible += 1,
                        Some((entries, markers)) => {
                            for e in entries {
                                let rel = format!("{dir}\\{}", e.name);
                                let build = ignore_build
                                    && if e.is_dir {
                                        super::plan::is_build_dir_name(&e.name) || super::plan::is_context_build_dir(&e.name, markers)
                                    } else {
                                        super::plan::is_build_file_name(&e.name)
                                    };
                                if build || skip(&rel) {
                                    local_skipped.excluded += 1;
                                } else if e.is_dir {
                                    discovered.push(rel);
                                } else {
                                    local_files.push(Local { rel, size: e.size, mtime: e.mtime });
                                }
                            }
                        }
                    }
                    let mut g = state.0.lock().unwrap_or_else(|e| e.into_inner());
                    g.1 = g.1.saturating_sub(1);
                    let pushed = !discovered.is_empty();
                    g.0.extend(discovered);
                    if pushed || (g.0.is_empty() && g.1 == 0) {
                        state.1.notify_all();
                    }
                }
                let mut m = merged.lock().unwrap_or_else(|e| e.into_inner());
                m.0.extend(local_files);
                m.1.links += local_skipped.links;
                m.1.online += local_skipped.online;
                m.1.excluded += local_skipped.excluded;
                m.1.inaccessible += local_skipped.inaccessible;
            });
        }
    });
    let (mut files, skipped) = merged.into_inner().unwrap_or_else(|e| e.into_inner());
    files.sort_by(|a, b| a.rel.cmp(&b.rel));
    Some(Scan { files, skipped })
}

/// Cache de marcadores de projeto por diretório durante uma operação (`simulate`, `replan`, vigia),
/// evitando repetir `read_dir` no mesmo diretório-pai para milhares de caminhos.
#[derive(Default)]
pub struct BuildCache(std::cell::RefCell<std::collections::HashMap<PathBuf, u8>>);

impl BuildCache {
    fn markers(&self, dir: &Path) -> u8 {
        let mut map = self.0.borrow_mut();
        if let Some(&m) = map.get(dir) {
            return m;
        }
        let m = dir_markers(dir);
        map.insert(dir.to_path_buf(), m);
        m
    }

    /// Diz se o caminho de **arquivo** `rel` (sob `root`) cai numa pasta ou extensão de build/cache.
    pub fn is_build_file(&self, root: &Path, rel: &str) -> bool {
        let parts: Vec<&str> = rel.split('\\').filter(|p| !p.is_empty()).collect();
        if parts.is_empty() {
            return false;
        }
        let last = parts.len() - 1;
        if super::plan::is_build_file_name(parts[last]) {
            return true;
        }
        let mut cur = root.to_path_buf();
        for &part in &parts[..last] {
            if super::plan::is_build_dir_name(part) {
                return true;
            }
            if super::plan::is_maybe_context_build_dir(part) && super::plan::is_context_build_dir(part, self.markers(&cur)) {
                return true;
            }
            cur.push(part);
        }
        false
    }

    /// Diz se um evento do vigia em `rel` (que pode ser arquivo OU pasta) cai em build/cache.
    pub fn is_build_watch(&self, root: &Path, rel: &str) -> bool {
        let parts: Vec<&str> = rel.split('\\').filter(|p| !p.is_empty()).collect();
        if parts.is_empty() {
            return false;
        }
        let last = parts.len() - 1;
        if super::plan::is_build_file_name(parts[last]) {
            return true;
        }
        let mut cur = root.to_path_buf();
        for (idx, &part) in parts.iter().enumerate() {
            let is_dir_part = idx < last || cur.join(part).is_dir();
            if is_dir_part {
                if super::plan::is_build_dir_name(part) {
                    return true;
                }
                if super::plan::is_maybe_context_build_dir(part) && super::plan::is_context_build_dir(part, self.markers(&cur)) {
                    return true;
                }
            }
            cur.push(part);
        }
        false
    }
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
    let mut skipped = Skipped::default();
    let mut stack = vec![String::new()];
    let mut first = true;
    while let Some(dir) = stack.pop() {
        let Some((entries, markers)) = read_dir_entries(root, &dir, ignore_build, &mut skipped) else {
            if first {
                return None;
            }
            continue;
        };
        first = false;
        for e in entries {
            let rel = if dir.is_empty() { e.name.clone() } else { format!("{dir}\\{}", e.name) };
            let build = ignore_build
                && if e.is_dir {
                    super::plan::is_build_dir_name(&e.name) || super::plan::is_context_build_dir(&e.name, markers)
                } else {
                    super::plan::is_build_file_name(&e.name)
                };
            if !build && !skip(&rel) {
                if e.is_dir {
                    stack.push(rel);
                } else {
                    return Some(true);
                }
            }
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
}

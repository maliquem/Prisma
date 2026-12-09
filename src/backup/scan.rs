//! Varredura da pasta (tamanho e data, sem abrir arquivo) e vigia de mudanças, sem administrador.

use std::path::{Path, PathBuf};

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
    if !root.is_dir() {
        return None;
    }
    let mut out = Vec::new();
    let mut skipped = Skipped::default();
    let mut stack = vec![String::new()];
    let mut first = true;
    while let Some(dir) = stack.pop() {
        let pat = HSTRING::from(long(&root.join(&dir).join("*")));
        let mut d = WIN32_FIND_DATAW::default();
        let h = unsafe { FindFirstFileExW(&pat, FindExInfoBasic, &mut d as *mut _ as *mut _, FindExSearchNameMatch, None, FIND_FIRST_EX_LARGE_FETCH) };
        let Ok(h) = h else {
            if first {
                return None;
            }
            skipped.inaccessible += 1;
            continue;
        };
        first = false;
        loop {
            let len = d.cFileName.iter().position(|&c| c == 0).unwrap_or(d.cFileName.len());
            let name = String::from_utf16_lossy(&d.cFileName[..len]);
            let attr = d.dwFileAttributes;
            let link = attr & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 && matches!(d.dwReserved0, MOUNT_POINT | SYMLINK);
            let online = attr & FILE_ATTRIBUTE_DIRECTORY.0 == 0 && attr & (FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0 | FILE_ATTRIBUTE_RECALL_ON_OPEN.0) != 0;
            if name != "." && name != ".." {
                if link {
                    skipped.links += 1;
                } else if online {
                    skipped.online += 1;
                } else {
                    let rel = if dir.is_empty() { name } else { format!("{dir}\\{name}") };
                    if skip(&rel) {
                        skipped.excluded += 1;
                    } else if attr & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
                        stack.push(rel);
                    } else {
                        let size = (d.nFileSizeHigh as u64) << 32 | d.nFileSizeLow as u64;
                        let mtime = (d.ftLastWriteTime.dwHighDateTime as u64) << 32 | d.ftLastWriteTime.dwLowDateTime as u64;
                        out.push(Local { rel, size, mtime });
                    }
                }
            }
            if unsafe { FindNextFileW(h, &mut d) }.is_err() {
                break;
            }
        }
        unsafe {
            let _ = FindClose(h);
        }
    }
    Some(Scan { files: out, skipped })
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
pub fn has_any_file(root: &Path, skip: &dyn Fn(&str) -> bool) -> bool {
    if !root.is_dir() {
        return false;
    }
    let mut stack = vec![String::new()];
    while let Some(dir) = stack.pop() {
        let pat = HSTRING::from(long(&root.join(&dir).join("*")));
        let mut d = WIN32_FIND_DATAW::default();
        let Ok(h) = (unsafe { FindFirstFileExW(&pat, FindExInfoBasic, &mut d as *mut _ as *mut _, FindExSearchNameMatch, None, FIND_FIRST_EX_LARGE_FETCH) }) else {
            continue;
        };
        let mut found = false;
        loop {
            let len = d.cFileName.iter().position(|&c| c == 0).unwrap_or(d.cFileName.len());
            let name = String::from_utf16_lossy(&d.cFileName[..len]);
            let attr = d.dwFileAttributes;
            let link = attr & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 && matches!(d.dwReserved0, MOUNT_POINT | SYMLINK);
            let online = attr & FILE_ATTRIBUTE_DIRECTORY.0 == 0 && attr & (FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0 | FILE_ATTRIBUTE_RECALL_ON_OPEN.0) != 0;
            if name != "." && name != ".." && !link && !online {
                let rel = if dir.is_empty() { name } else { format!("{dir}\\{name}") };
                if !skip(&rel) {
                    if attr & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
                        stack.push(rel);
                    } else {
                        found = true;
                        break;
                    }
                }
            }
            if unsafe { FindNextFileW(h, &mut d) }.is_err() {
                break;
            }
        }
        unsafe {
            let _ = FindClose(h);
        }
        if found {
            return true;
        }
    }
    false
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
}

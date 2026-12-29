//! Índice de uma pasta: o que o Prisma já enviou. Uma linha por item em `<dados>\backup\<id>.idx`:
//! `f<TAB>caminho<TAB>tamanho<TAB>data<TAB>sha256<TAB>id remoto<TAB>no Drive` e `d<TAB>caminho<TAB>id remoto`
//! (pastas; caminho vazio = a raiz da pasta no Drive). "No Drive" (fase 2): vazio = igual ao enviado, `-` = foi
//! para a lixeira ou sumiu de lá, `<sha256>/<tamanho>` = mudou lá. Índice da fase 1 (6 colunas) lê igual.
//! Nome de arquivo no Windows não tem TAB nem quebra de linha. O caminho é o do PC: nome do Drive inválido no
//! Windows entra trocado (`plan::fix_name`) e o id liga os dois.

use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use super::plan;
use super::provider::{Change, Source};

/// Máximo de entradas guardadas no cache local persistente `(caminho, tamanho, mtime) -> sha256`.
const HASH_CACHE_MAX: usize = 50_000;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entry {
    pub size: u64,
    /// FILETIME da última escrita quando foi enviado. 0 = conferir pelo hash na próxima rodada.
    pub mtime: u64,
    pub sha: String,
    pub id: String,
    /// Foi para a lixeira do Drive ou sumiu de lá (fase 2).
    pub gone: bool,
    /// Mudou no Drive desde o envio: o SHA-256 e o tamanho novos de lá (vazio = não mudou).
    pub rsha: String,
    pub rsize: u64,
    /// FILETIME vindo do `modifiedTime` do Drive (usado ao baixar; 0 = não informado).
    pub rmtime: u64,
}

/// Operação incremental gravada no WAL (`<id>.idx.wal`) durante a rodada, em O(1) bytes no disco.
#[derive(Clone, Debug, PartialEq)]
pub enum WalOp {
    UpsertFile(String, Entry),
    RemoveFile(String),
    UpsertDir(String, String),
    RemoveDir(String),
}

pub fn wal_path(idx: &Path) -> PathBuf {
    idx.with_extension("idx.wal")
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Index {
    /// Caminho relativo (com `\`) → arquivo no Drive.
    pub files: BTreeMap<String, Entry>,
    /// Caminho relativo da pasta → id dela no Drive.
    pub dirs: BTreeMap<String, String>,
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

impl Index {
    pub fn parse(text: &str) -> Index {
        let mut files: Vec<(String, Entry)> = Vec::with_capacity(text.len() / 96);
        let mut dirs: Vec<(String, String)> = Vec::new();
        let mut ix: Option<Index> = None;
        for raw in text.split_inclusive('\n') {
            let line = raw.trim_end_matches(['\r', '\n']);
            if let Some(ref mut map_ix) = ix {
                map_ix.apply_line(line);
                continue;
            }
            let mut cols = line.split('\t');
            match cols.next() {
                Some("f") => {
                    let (Some(rel), Some(size), Some(mtime), Some(sha), Some(id)) =
                        (cols.next(), cols.next(), cols.next(), cols.next(), cols.next())
                    else {
                        continue;
                    };
                    let st = cols.next().unwrap_or_default();
                    let (rsha, rsize) = st.split_once('/').map_or(("", 0), |(s, n)| (s, n.parse().unwrap_or(0)));
                    files.push((
                        rel.to_string(),
                        Entry {
                            size: size.parse().unwrap_or(0),
                            mtime: mtime.parse().unwrap_or(0),
                            sha: sha.to_string(),
                            id: id.to_string(),
                            gone: st == "-",
                            rsha: rsha.into(),
                            rsize,
                            rmtime: 0,
                        },
                    ));
                }
                Some("d") => {
                    if let (Some(rel), Some(id), None) = (cols.next(), cols.next(), cols.next()) {
                        dirs.push((rel.to_string(), id.to_string()));
                    }
                }
                Some("x") | Some("r") => {
                    let mut built = Index {
                        files: files.drain(..).collect(),
                        dirs: dirs.drain(..).collect(),
                    };
                    built.apply_line(line);
                    ix = Some(built);
                }
                _ => {}
            }
        }
        ix.unwrap_or_else(|| Index {
            files: files.into_iter().collect(),
            dirs: dirs.into_iter().collect(),
        })
    }

    fn apply_line(&mut self, line: &str) {
        let mut cols = line.split('\t');
        match cols.next() {
            Some("f") => {
                let (Some(rel), Some(size), Some(mtime), Some(sha), Some(id)) =
                    (cols.next(), cols.next(), cols.next(), cols.next(), cols.next())
                else {
                    return;
                };
                let st = cols.next().unwrap_or_default();
                let (rsha, rsize) = st.split_once('/').map_or(("", 0), |(s, n)| (s, n.parse().unwrap_or(0)));
                let e = Entry {
                    size: size.parse().unwrap_or(0),
                    mtime: mtime.parse().unwrap_or(0),
                    sha: sha.to_string(),
                    id: id.to_string(),
                    gone: st == "-",
                    rsha: rsha.into(),
                    rsize,
                    rmtime: 0,
                };
                self.files.insert(rel.to_string(), e);
            }
            Some("d") => {
                if let (Some(rel), Some(id), None) = (cols.next(), cols.next(), cols.next()) {
                    self.dirs.insert(rel.to_string(), id.to_string());
                }
            }
            Some("x") => {
                if let (Some(rel), None) = (cols.next(), cols.next()) {
                    self.files.remove(rel);
                }
            }
            Some("r") => {
                if let (Some(rel), None) = (cols.next(), cols.next()) {
                    self.dirs.remove(rel);
                }
            }
            _ => {}
        }
    }

    fn apply_lines(&mut self, text: &str, require_newline: bool) {
        for raw in text.split_inclusive('\n') {
            if require_newline && !raw.ends_with('\n') {
                // Linha final truncada por queda de energia durante append no WAL: descarta com segurança.
                continue;
            }
            let line = raw.trim_end_matches(['\r', '\n']);
            self.apply_line(line);
        }
    }

    /// Reaplica um log incremental `.idx.wal` por cima do índice em memória (ignora última linha truncada).
    pub fn replay_wal(&mut self, wal_text: &str) {
        self.apply_lines(wal_text, true);
    }

    /// Reaplica bytes brutos de `.idx.wal`, tolerando corte no meio de um caractere UTF-8 multi-byte na última linha.
    pub fn replay_wal_bytes(&mut self, wal_bytes: &[u8]) {
        let Some(end) = wal_bytes.iter().rposition(|&b| b == b'\n') else {
            return;
        };
        for raw_line in wal_bytes[..end].split(|&b| b == b'\n') {
            if let Ok(line) = std::str::from_utf8(raw_line) {
                self.apply_line(line.trim_end_matches('\r'));
            }
        }
    }

    pub fn load(path: &Path) -> Index {
        let mut ix = std::fs::read_to_string(path).map(|t| Index::parse(&t)).unwrap_or_default();
        let wal = wal_path(path);
        if let Ok(raw) = std::fs::read(&wal) {
            ix.replay_wal_bytes(&raw);
        }
        ix
    }

    fn format_file_line(rel: &str, e: &Entry) -> String {
        // Sem estado do Drive, 6 colunas: a build da fase 1 lê igual.
        let st = if e.gone {
            "\t-".into()
        } else if e.rsha.is_empty() {
            String::new()
        } else {
            format!("\t{}/{}", e.rsha, e.rsize)
        };
        format!("f\t{rel}\t{}\t{}\t{}\t{}{st}\n", e.size, e.mtime, e.sha, e.id)
    }

    /// Grava uma única operação no arquivo incremental `<id>.idx.wal` (O(1) bytes).
    pub fn append_wal(idx_path: &Path, op: &WalOp) -> std::io::Result<()> {
        let line = match op {
            WalOp::UpsertFile(rel, e) => Self::format_file_line(rel, e),
            WalOp::RemoveFile(rel) => format!("x\t{rel}\n"),
            WalOp::UpsertDir(rel, id) => format!("d\t{rel}\t{id}\n"),
            WalOp::RemoveDir(rel) => format!("r\t{rel}\n"),
        };
        if let Some(p) = idx_path.parent() {
            let _ = std::fs::create_dir_all(p);
        }
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(wal_path(idx_path))?;
        f.write_all(line.as_bytes())
    }

    /// Compacta atomicamente o índice completo para `<id>.idx` e remove `<id>.idx.wal`.
    pub fn compact(&self, idx_path: &Path) -> std::io::Result<()> {
        if let Some(p) = idx_path.parent() {
            std::fs::create_dir_all(p)?;
        }
        let tmp = idx_path.with_extension("idx.new");
        std::fs::write(&tmp, self.text())?;
        atomic_replace(&tmp, idx_path)?;
        let _ = std::fs::remove_file(wal_path(idx_path));
        Ok(())
    }

    /// Id remoto → caminho, dos arquivos.
    pub fn by_id(&self) -> HashMap<String, String> {
        self.files.iter().filter(|(_, e)| !e.id.is_empty()).map(|(r, e)| (e.id.clone(), r.clone())).collect()
    }

    /// Aplica mudanças do Drive (`Provider::changes`). Só conta o que o índice conhece: arquivo dele que foi
    /// para a lixeira ou mudou de conteúdo, pasta dele que foi para a lixeira (tudo abaixo também), e item novo
    /// numa pasta dele (entra com data 0, nome via `plan::fix_name`). Nome ou pasta trocados lá não contam: vale
    /// o caminho do PC e o id segue o mesmo. Devolve se mudou algo.
    pub fn apply(&mut self, ch: &[Change]) -> bool {
        self.apply_for(ch, None)
    }

    /// Como [`Index::apply`], mas quando `only_file` é `Some(nome)` (item único), ignora criação de
    /// subpastas e de outros arquivos fora de `nome` na raiz da pasta `<PC>`.
    pub fn apply_for(&mut self, ch: &[Change], only_file: Option<&str>) -> bool {
        self.apply_for_folder(ch, only_file, false)
    }

    pub fn apply_for_folder(&mut self, ch: &[Change], only_file: Option<&str>, encrypted: bool) -> bool {
        let remote_size = |sz: u64| {
            if encrypted {
                super::crypto::plain_size_from_cipher_size(sz, super::crypto::DEFAULT_CHUNK_SIZE).unwrap_or(sz)
            } else {
                sz
            }
        };
        let by_id = self.by_id();
        let mut dir_of: HashMap<String, String> = self.dirs.iter().map(|(r, id)| (id.clone(), r.clone())).collect();
        let mut hit = false;
        // Pastas antes dos arquivos, e de novo até parar: a filha pode vir antes da mãe na lista.
        loop {
            let mut more = false;
            for c in ch {
                if !c.item.dir && !dir_of.contains_key(&c.id) {
                    continue;
                }
                match dir_of.get(&c.id).cloned() {
                    Some(rel) if c.gone => {
                        let under = |r: &str| rel.is_empty() || plan::inside(r, &rel);
                        self.files.iter_mut().filter(|(r, _)| under(r)).for_each(|(_, e)| e.gone = true);
                        self.dirs.retain(|r, _| !under(r));
                        dir_of.retain(|_, r| !under(r));
                        more = true;
                    }
                    Some(_) => {}
                    None if c.gone || only_file.is_some() => {}
                    None => {
                        if let Some(p) = c.parents.iter().find_map(|p| dir_of.get(p)).cloned() {
                            let rel = plan::join(&p, &plan::fix_name(&c.item.name));
                            if !self.dirs.contains_key(&rel) {
                                self.dirs.insert(rel.clone(), c.id.clone());
                                dir_of.insert(c.id.clone(), rel);
                                more = true;
                            }
                        }
                    }
                }
            }
            hit |= more;
            if !more {
                break;
            }
        }
        // Arquivos do índice que outro PC tirou do lugar (o conflito renomeia o do Drive): o novo no mesmo caminho
        // é o daquele PC.
        let away: HashMap<&str, &Change> = ch
            .iter()
            .filter(|c| !c.gone && !c.item.dir)
            .filter(|c| by_id.get(&c.id).is_some_and(|r| c.parents.iter().find_map(|p| dir_of.get(p)).is_some_and(|p| plan::join(p, &plan::fix_name(&c.item.name)) != *r)))
            .map(|c| (c.id.as_str(), c))
            .collect();
        for c in ch.iter().filter(|c| !c.item.dir && !dir_of.contains_key(&c.id)) {
            if let Some(e) = by_id.get(&c.id).and_then(|r| self.files.get_mut(r)).filter(|e| e.id == c.id) {
                if c.gone {
                    hit |= !e.gone;
                    e.gone = true;
                } else if !c.item.sha256.is_empty() && !e.sha.is_empty() {
                    let (rsha, rsize) = if c.item.sha256 == e.sha { (String::new(), 0) } else { (c.item.sha256.clone(), c.item.size) };
                    let rmtime = super::gdrive::parse_rfc3339_to_ft(&c.item.modified).unwrap_or(0);
                    if e.gone || e.rsha != rsha || (rmtime != 0 && e.rmtime != rmtime) {
                        (e.gone, e.rsha, e.rsize, e.rmtime) = (false, rsha, rsize, rmtime);
                        hit = true;
                    }
                }
            } else if !c.gone && !by_id.contains_key(&c.id) {
                if let Some(p) = c.parents.iter().find_map(|p| dir_of.get(p)) {
                    let fixed = plan::fix_name(&c.item.name);
                    let rel = if let Some(name) = only_file {
                        if !p.is_empty() || !fixed.eq_ignore_ascii_case(name) {
                            continue;
                        }
                        name.to_string()
                    } else {
                        plan::join(p, &fixed)
                    };
                    match self.files.get(&rel) {
                        None => {}
                        Some(e) if e.gone => {}
                        // Conflito feito por outro PC: o daqui foi renomeado lá e este é o daquele PC. O renomeado entra
                        // com o novo nome (data 0: baixa) e este fica no caminho como "mudou no Drive" (baixa por cima
                        // se o do PC não mudou; se mudou, novo conflito).
                        Some(e) if !c.item.sha256.is_empty() && away.contains_key(e.id.as_str()) => {
                            let x = away[e.id.as_str()];
                            let xrel = x.parents.iter().find_map(|p| dir_of.get(p)).map(|p| plan::join(p, &plan::fix_name(&x.item.name))).unwrap_or_default();
                            if xrel.is_empty() || self.files.get(&xrel).is_some_and(|e| !e.gone) {
                                continue;
                            }
                            let sha = if x.item.sha256.is_empty() { e.sha.clone() } else { x.item.sha256.clone() };
                            let xrmtime = super::gdrive::parse_rfc3339_to_ft(&x.item.modified).unwrap_or(0);
                            let copy = Entry { size: remote_size(x.item.size), sha, id: e.id.clone(), rmtime: xrmtime, ..Default::default() };
                            self.files.insert(xrel, copy);
                            let e = self.files.get_mut(&rel).unwrap();
                            let crmtime = super::gdrive::parse_rfc3339_to_ft(&c.item.modified).unwrap_or(0);
                            (e.id, e.gone, e.rsha, e.rsize, e.rmtime) = (c.id.clone(), false, c.item.sha256.clone(), c.item.size, crmtime);
                            hit = true;
                            continue;
                        }
                        Some(_) => continue,
                    }
                    let rmtime = super::gdrive::parse_rfc3339_to_ft(&c.item.modified).unwrap_or(0);
                    self.files.insert(rel, Entry { size: remote_size(c.item.size), sha: c.item.sha256.clone(), id: c.id.clone(), rmtime, ..Default::default() });
                    hit = true;
                }
            }
        }
        hit
    }

    pub fn text(&self) -> String {
        use std::fmt::Write as _;
        let mut out = String::with_capacity((self.dirs.len() + self.files.len()) * 96);
        for (rel, id) in &self.dirs {
            let _ = writeln!(out, "d\t{rel}\t{id}");
        }
        for (rel, e) in &self.files {
            if e.gone {
                let _ = writeln!(out, "f\t{rel}\t{}\t{}\t{}\t{}\t-", e.size, e.mtime, e.sha, e.id);
            } else if e.rsha.is_empty() {
                let _ = writeln!(out, "f\t{rel}\t{}\t{}\t{}\t{}", e.size, e.mtime, e.sha, e.id);
            } else {
                let _ = writeln!(out, "f\t{rel}\t{}\t{}\t{}\t{}\t{}/{}", e.size, e.mtime, e.sha, e.id, e.rsha, e.rsize);
            }
        }
        out
    }
}

pub(crate) fn atomic_replace(tmp: &Path, dst: &Path) -> std::io::Result<()> {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_REPLACE_EXISTING};
    let ok = unsafe { MoveFileExW(&HSTRING::from(tmp.as_os_str()), &HSTRING::from(dst.as_os_str()), MOVEFILE_REPLACE_EXISTING) };
    if ok.is_ok() {
        return Ok(());
    }
    let _ = std::fs::remove_file(dst);
    std::fs::rename(tmp, dst)
}

/// Cache persistente leve de `(caminho_minúsculo) -> (tamanho, mtime, sha256)` para evitar
/// re-hashing de arquivos grandes inalterados na detecção de renomeados e nos saves de jogos.
pub struct HashCache {
    path: PathBuf,
    map: Mutex<HashMap<String, (u64, u64, [u8; 32])>>,
    dirty: AtomicBool,
}

impl HashCache {
    pub fn open(path: PathBuf) -> Self {
        let mut map = HashMap::new();
        if let Ok(text) = std::fs::read_to_string(&path) {
            for line in text.lines() {
                let mut cols = line.split('\t');
                let (Some(k), Some(sz), Some(mt), Some(h)) = (cols.next(), cols.next(), cols.next(), cols.next()) else { continue };
                if let (Ok(sz), Ok(mt), Some(sha)) = (sz.parse::<u64>(), mt.parse::<u64>(), parse_hex32(h)) {
                    map.insert(k.to_string(), (sz, mt, sha));
                    if map.len() >= HASH_CACHE_MAX {
                        break;
                    }
                }
            }
        }
        Self { path, map: Mutex::new(map), dirty: AtomicBool::new(false) }
    }

    pub fn hash_cached(&self, path: &Path, size: u64, mtime: u64) -> std::io::Result<[u8; 32]> {
        let key = path.display().to_string().to_lowercase();
        if mtime != 0 {
            if let Some(&(csz, cmt, sha)) = self.map.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
                if csz == size && cmt == mtime {
                    return Ok(sha);
                }
            }
        }
        let sha = Source::hash(path, size)?;
        if mtime != 0 {
            let mut g = self.map.lock().unwrap_or_else(|e| e.into_inner());
            if g.len() >= HASH_CACHE_MAX && !g.contains_key(&key) {
                // Evicção simples de 10% quando atinge o teto.
                let drop_keys: Vec<String> = g.keys().take(HASH_CACHE_MAX / 10).cloned().collect();
                for dk in drop_keys {
                    g.remove(&dk);
                }
            }
            g.insert(key, (size, mtime, sha));
            self.dirty.store(true, Relaxed);
        }
        Ok(sha)
    }

    pub fn flush(&self) {
        if !self.dirty.swap(false, Relaxed) {
            return;
        }
        let snapshot: Vec<(String, u64, u64, [u8; 32])> = {
            let g = self.map.lock().unwrap_or_else(|e| e.into_inner());
            g.iter().map(|(k, &(s, m, h))| (k.clone(), s, m, h)).collect()
        };
        let mut out = String::with_capacity(snapshot.len() * 112);
        for (k, s, m, h) in snapshot {
            if !k.contains(['\t', '\n', '\r']) {
                out += &format!("{k}\t{s}\t{m}\t{}\n", hex(&h));
            }
        }
        if let Some(p) = self.path.parent() {
            let _ = std::fs::create_dir_all(p);
        }
        let tmp = self.path.with_extension("tsv.tmp");
        if std::fs::write(&tmp, out).and_then(|_| atomic_replace(&tmp, &self.path)).is_err() {
            self.dirty.store(true, Relaxed);
        }
    }
}

pub fn shared_hash_cache() -> &'static HashCache {
    static CACHE: OnceLock<HashCache> = OnceLock::new();
    CACHE.get_or_init(|| HashCache::open(crate::config::data_dir().join("backup").join("hash_cache.tsv")))
}

fn parse_hex32(s: &str) -> Option<[u8; 32]> {
    if s.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grava_e_le_igual() {
        let mut ix = Index::default();
        ix.dirs.insert(String::new(), "raiz".into());
        ix.dirs.insert("Fotos 2024".into(), "d1".into());
        ix.files.insert("Fotos 2024\\a b.jpg".into(), Entry { size: 12, mtime: 133_000_000_000_000_000, sha: "ab".repeat(32), id: "x1".into(), ..Default::default() });
        ix.files.insert("ç.txt".into(), Entry { size: 0, mtime: 0, sha: String::new(), id: "x2".into(), gone: true, ..Default::default() });
        ix.files.insert("mudou.txt".into(), Entry { size: 3, mtime: 9, sha: "aa".into(), id: "x3".into(), rsha: "bb".into(), rsize: 7, ..Default::default() });
        assert_eq!(Index::parse(&ix.text()), ix);
        // Índice da fase 1, sem a coluna do Drive.
        assert_eq!(Index::parse("f\ta.txt\t1\t2\tcc\tx9\n").files["a.txt"], Entry { size: 1, mtime: 2, sha: "cc".into(), id: "x9".into(), ..Default::default() });
        assert_eq!(Index::load(Path::new("nao existe.idx")), Index::default());
        assert_eq!(hex(&[0, 255, 16]), "00ff10");
    }

    #[test]
    fn aplica_mudancas() {
        use super::super::provider::Remote;
        let file = |id: &str, parent: &str, name: &str, sha: &str, gone| Change { id: id.into(), gone, parents: vec![parent.into()], item: Remote { id: id.into(), name: name.into(), size: sha.len() as u64, sha256: sha.into(), ..Default::default() } };
        let mut base = Index::default();
        base.dirs.insert(String::new(), "r".into());
        base.dirs.insert("sub".into(), "s".into());
        base.files.insert("e.txt".into(), Entry { size: 2, mtime: 5, sha: "aa".into(), id: "X".into(), ..Default::default() });
        base.files.insert("sub\\f.txt".into(), Entry { size: 2, mtime: 5, sha: "ff".into(), id: "F".into(), ..Default::default() });
        // Mudou lá, foi para a lixeira, apareceu outro numa pasta conhecida, e a pasta inteira sumiu.
        let mut ix = base.clone();
        assert!(ix.apply(&[file("X", "r", "e.txt", "bbb", false), file("N", "r", "novo:.txt", "cc", false)]));
        assert_eq!((ix.files["e.txt"].rsha.as_str(), ix.files["e.txt"].rsize), ("bbb", 3));
        assert_eq!(ix.files["novo_.txt"], Entry { size: 2, sha: "cc".into(), id: "N".into(), ..Default::default() });
        assert!(!ix.apply(&[file("X", "r", "e.txt", "bbb", false)]), "a mesma mudança de novo não muda nada");
        assert!(ix.apply(&[Change { id: "s".into(), gone: true, ..Default::default() }]));
        assert!(ix.files["sub\\f.txt"].gone && !ix.dirs.contains_key("sub"));
        // Conflito feito por outro PC, nas duas ordens: o daqui vira a cópia (baixa) e o de lá fica no caminho.
        let away = file("X", "r", "e (conflito 2026-11-29).txt", "aa", false);
        let theirs = file("Y", "r", "e.txt", "yyy", false);
        for ch in [[away.clone(), theirs.clone()], [theirs, away]] {
            let mut ix = base.clone();
            assert!(ix.apply(&ch));
            assert_eq!(ix.files["e.txt"], Entry { size: 2, mtime: 5, sha: "aa".into(), id: "Y".into(), rsha: "yyy".into(), rsize: 3, ..Default::default() });
            assert_eq!(ix.files["e (conflito 2026-11-29).txt"], Entry { size: 2, sha: "aa".into(), id: "X".into(), ..Default::default() });
        }
        // Dois PCs com o mesmo nome novo, sem renomear o daqui: o de lá não toma o lugar.
        let mut ix = base.clone();
        assert!(!ix.apply(&[file("Z", "r", "e.txt", "zz", false)]));
        assert_eq!(ix.files["e.txt"].id, "X");
    }

    #[test]
    fn aplica_mudancas_só_do_arquivo_único() {
        use super::super::provider::Remote;
        let dir = |id: &str, parent: &str, name: &str| Change { id: id.into(), gone: false, parents: vec![parent.into()], item: Remote { id: id.into(), name: name.into(), dir: true, ..Default::default() } };
        let file = |id: &str, parent: &str, name: &str, sha: &str| Change { id: id.into(), gone: false, parents: vec![parent.into()], item: Remote { id: id.into(), name: name.into(), size: sha.len() as u64, sha256: sha.into(), ..Default::default() } };
        let mut ix = Index::default();
        ix.dirs.insert(String::new(), "pc".into());
        ix.files.insert("contrato.pdf".into(), Entry { size: 2, mtime: 5, sha: "aa".into(), id: "C1".into(), ..Default::default() });
        // Subpasta irmã e outro arquivo em <PC> não entram no índice; edição em contrato.pdf entra.
        assert!(ix.apply_for(&[dir("D9", "pc", "OutraPasta"), file("F9", "pc", "outro.txt", "zz"), file("C1", "pc", "contrato.pdf", "bbb")], Some("contrato.pdf")));
        assert!(!ix.dirs.contains_key("OutraPasta"));
        assert!(!ix.files.contains_key("outro.txt"));
        assert_eq!(ix.files["contrato.pdf"].rsha, "bbb");

        // Diferença de maiúsculas no Drive grava pela capitalização local (`name`) sem duplicar.
        let mut fresh = Index::default();
        fresh.dirs.insert(String::new(), "pc".into());
        assert!(fresh.apply_for(&[file("C2", "pc", "CONTRATO.PDF", "cc")], Some("contrato.pdf")));
        assert!(fresh.files.contains_key("contrato.pdf") && !fresh.files.contains_key("CONTRATO.PDF"));
    }

    #[test]
    fn wal_append_crash_replay_e_compactacao() {
        let dir = std::env::temp_dir().join(format!("prisma-idx-wal-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let idx = dir.join("1.idx");

        let mut base = Index::default();
        base.dirs.insert(String::new(), "r0".into());
        base.files.insert("a.txt".into(), Entry { size: 10, mtime: 100, sha: "11".repeat(32), id: "f1".into(), ..Default::default() });
        base.compact(&idx).unwrap();
        assert!(!wal_path(&idx).exists());

        // Appends incrementais O(1) sem reescrever `1.idx`.
        Index::append_wal(&idx, &WalOp::UpsertDir("sub".into(), "d1".into())).unwrap();
        let e2 = Entry { size: 20, mtime: 200, sha: "22".repeat(32), id: "f2".into(), ..Default::default() };
        Index::append_wal(&idx, &WalOp::UpsertFile("sub\\b.txt".into(), e2.clone())).unwrap();
        Index::append_wal(&idx, &WalOp::RemoveFile("a.txt".into())).unwrap();

        // Simula queda de energia no meio de um caractere UTF-8 multi-byte ("ç" = 0xC3 0xA7 cortado em 0xC3) sem '\n'.
        let mut f = std::fs::OpenOptions::new().append(true).open(wal_path(&idx)).unwrap();
        f.write_all(b"f\tcora\xC3").unwrap();
        drop(f);

        let loaded = Index::load(&idx);
        assert!(!loaded.files.contains_key("a.txt"));
        assert_eq!(loaded.files.get("sub\\b.txt"), Some(&e2));
        assert_eq!(loaded.dirs.get("sub").map(String::as_str), Some("d1"));
        assert!(!loaded.files.contains_key("cora"));

        // Compactação grava `<id>.idx` e apaga `.idx.wal`.
        loaded.compact(&idx).unwrap();
        assert!(!wal_path(&idx).exists());
        assert_eq!(Index::load(&idx), loaded);

        // Cache local de SHA-256 evita re-hash quando `(size, mtime)` não muda.
        let p = dir.join("dados.bin");
        std::fs::write(&p, b"conteudo inicial").unwrap();
        let (sz, mt) = super::super::scan::stat(&p).unwrap();
        let cache = HashCache::open(dir.join("hash_cache.tsv"));
        let h1 = cache.hash_cached(&p, sz, mt).unwrap();
        assert_eq!(h1, crate::sys::Sha::digest(b"conteudo inicial").unwrap());
        cache.flush();
        let cache2 = HashCache::open(dir.join("hash_cache.tsv"));
        let h2 = cache2.hash_cached(&p, sz, mt).unwrap();
        assert_eq!(h1, h2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_handles_tombstones_transitions_and_crlf() {
        let tsv = concat!(
            "d\t\troot\r\n",
            "d\tsub\td1\r\n",
            "d\tstale\td2\r\n",
            "f\ta.txt\t10\t100\tsha1\tid1\r\n",
            "f\ta.txt\t11\t101\tsha1b\tid1\r\n",
            "f\tb.txt\t20\t200\tsha2\tid2\r\n",
            "x\ta.txt\r\n",
            "r\tstale\r\n",
            "x\tbad\textra\r\n",
            "r\tbad\textra\r\n",
            "f\tc.txt\t30\t300\tsha3\tid3\t-\r\n",
            "d\tsub2\td3\r\n",
        );
        let ix = Index::parse(tsv);
        assert!(!ix.files.contains_key("a.txt"));
        assert!(!ix.dirs.contains_key("stale"));
        assert_eq!(ix.dirs.get("sub").map(String::as_str), Some("d1"));
        assert_eq!(ix.dirs.get("sub2").map(String::as_str), Some("d3"));
        assert_eq!(ix.files["b.txt"].size, 20);
        assert!(ix.files["c.txt"].gone);
    }
}

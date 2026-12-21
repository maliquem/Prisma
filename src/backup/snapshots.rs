//! Snapshots temporais por pasta e recuperação de revisões do Google Drive v3.
//!
//! A cada rodada concluída com alterações, grava um manifesto leve em
//! `<dados>\backup\snapshots\<folder_id>\<YYYYMMDD_HHMMSS>.tsv` contendo todos os arquivos ativos
//! no índice naquele instante. A restauração extrai sempre para uma pasta de recuperação escolhida
//! pela usuária (sem sobrescrever os arquivos atuais no PC).

use std::path::{Component, Path, PathBuf};

use super::crypto;
use super::gdrive;
use super::index::Index;
use super::provider::{Provider, Revision};

const MAX_SNAPSHOTS_PER_FOLDER: usize = 60;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotEntry {
    pub rel: String,
    pub size: u64,
    pub mtime: u64,
    pub sha: String,
    pub drive_id: String,
    pub rev_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotMeta {
    pub folder_id: u32,
    pub stamp: String,
    pub unix_secs: u64,
    pub file_count: usize,
    pub total_bytes: u64,
    pub path: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestoreAction {
    pub entry: SnapshotEntry,
    pub dest: PathBuf,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RestoreSummary {
    pub restored: usize,
    pub bytes: u64,
    pub fallback_revisions: Vec<String>,
    pub errors: Vec<(String, String)>,
}

fn append_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

pub fn folder_snapshots_dir(base_dir: &Path, folder_id: u32) -> PathBuf {
    base_dir.join("snapshots").join(folder_id.to_string())
}

fn stamp_from_unix(unix_secs: u64) -> String {
    let mins = (unix_secs / 60) as i64;
    let secs = unix_secs % 60;
    let (y, mo, d, h, mi) = crate::sys::copylist::civil(mins);
    format!("{y:04}{mo:02}{d:02}_{h:02}{mi:02}{secs:02}")
}

/// Grava um manifesto de ponto no tempo a partir do `Index` atual e poda os mais antigos acima de 60.
pub fn save_snapshot(base_dir: &Path, folder_id: u32, folder_name: &str, ix: &Index, unix_secs: u64) -> std::io::Result<PathBuf> {
    let dir = folder_snapshots_dir(base_dir, folder_id);
    std::fs::create_dir_all(&dir)?;
    let stamp = stamp_from_unix(unix_secs);
    let path = dir.join(format!("{stamp}.tsv"));
    let mut file_count = 0usize;
    let mut total_bytes = 0u64;
    let mut body = String::with_capacity(ix.files.len() * 80);
    for (rel, e) in &ix.files {
        if e.gone || e.id.is_empty() {
            continue;
        }
        file_count += 1;
        total_bytes = total_bytes.saturating_add(e.size);
        body += &format!("f\t{rel}\t{}\t{}\t{}\t{}\t\n", e.size, e.mtime, e.sha, e.id);
    }
    let out = format!("# snapshot\t{unix_secs}\t{folder_name}\t{file_count}\t{total_bytes}\n{body}");
    let tmp = append_suffix(&path, ".tmp");
    std::fs::write(&tmp, out)?;
    let _ = std::fs::remove_file(&path);
    std::fs::rename(&tmp, &path)?;

    // Mantém no máximo MAX_SNAPSHOTS_PER_FOLDER snapshots mais recentes por pasta.
    let mut all = list_snapshots(base_dir, folder_id);
    if all.len() > MAX_SNAPSHOTS_PER_FOLDER {
        for old in all.drain(MAX_SNAPSHOTS_PER_FOLDER..) {
            let _ = std::fs::remove_file(old.path);
        }
    }
    Ok(path)
}

/// Lista os snapshots locais de uma pasta, do mais novo para o mais antigo (lê só a 1ª linha de resumo quando presente).
pub fn list_snapshots(base_dir: &Path, folder_id: u32) -> Vec<SnapshotMeta> {
    use std::io::{BufRead, BufReader};
    let dir = folder_snapshots_dir(base_dir, folder_id);
    let Ok(rd) = std::fs::read_dir(&dir) else { return Vec::new() };
    let mut out = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().and_then(|x| x.to_str()) != Some("tsv") {
            continue;
        }
        let stamp = p.file_stem().and_then(|x| x.to_str()).unwrap_or_default().to_string();
        let Ok(file) = std::fs::File::open(&p) else { continue };
        let mut reader = BufReader::new(file);
        let mut first_line = String::new();
        if reader.read_line(&mut first_line).is_err() {
            continue;
        }
        let first = first_line.trim_end_matches(&['\r', '\n'][..]);
        let mut unix_secs = 0u64;
        let mut file_count = 0usize;
        let mut total_bytes = 0u64;
        let mut header_complete = false;
        if let Some(rest) = first.strip_prefix("# snapshot\t") {
            let cols: Vec<&str> = rest.split('\t').collect();
            if let Some(ts) = cols.first() {
                unix_secs = ts.parse().unwrap_or(0);
            }
            if let (Some(fc), Some(tb)) = (cols.get(2).and_then(|s| s.parse::<usize>().ok()), cols.get(3).and_then(|s| s.parse::<u64>().ok())) {
                file_count = fc;
                total_bytes = tb;
                header_complete = true;
            }
        }
        if !header_complete {
            // Fallback para manifestos antigos sem contagem no cabeçalho.
            let mut line = String::new();
            let count_line = |l: &str, fc: &mut usize, tb: &mut u64| {
                if l.starts_with("f\t") {
                    let mut cols = l.split('\t');
                    let _ = cols.next();
                    let _ = cols.next();
                    let sz = cols.next().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
                    *fc += 1;
                    *tb = tb.saturating_add(sz);
                }
            };
            count_line(first, &mut file_count, &mut total_bytes);
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => count_line(line.trim_end_matches(&['\r', '\n'][..]), &mut file_count, &mut total_bytes),
                }
            }
        }
        out.push(SnapshotMeta { folder_id, stamp, unix_secs, file_count, total_bytes, path: p });
    }
    out.sort_by(|a, b| b.unix_secs.cmp(&a.unix_secs).then_with(|| b.stamp.cmp(&a.stamp)));
    out
}

/// Carrega as entradas de um arquivo de snapshot `.tsv`.
pub fn load_snapshot(path: &Path) -> std::io::Result<Vec<SnapshotEntry>> {
    let text = std::fs::read_to_string(path)?;
    Ok(parse_snapshot(&text))
}

pub fn parse_snapshot(text: &str) -> Vec<SnapshotEntry> {
    let mut out = Vec::new();
    for line in text.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() >= 6 && cols[0] == "f" {
            out.push(SnapshotEntry {
                rel: cols[1].to_string(),
                size: cols[2].parse().unwrap_or(0),
                mtime: cols[3].parse().unwrap_or(0),
                sha: cols[4].to_string(),
                drive_id: cols[5].to_string(),
                rev_id: cols.get(6).copied().unwrap_or_default().to_string(),
            });
        }
    }
    out
}

/// Valida e planeja onde cada entrada do snapshot será extraída sob `dest_root` (rejeita `..` e caminhos absolutos).
pub fn plan_restore(entries: &[SnapshotEntry], dest_root: &Path) -> Vec<RestoreAction> {
    let mut actions = Vec::with_capacity(entries.len());
    for e in entries {
        if e.drive_id.is_empty() || e.rel.is_empty() {
            continue;
        }
        let rel_clean = e.rel.replace('/', "\\");
        let p = Path::new(&rel_clean);
        let safe = p.components().all(|c| matches!(c, Component::Normal(_)));
        if !safe {
            continue;
        }
        actions.push(RestoreAction { entry: e.clone(), dest: dest_root.join(p) });
    }
    actions
}

/// Escolhe a revisão do Drive que bate exatamente com o `sha` (ou, se não existir, a mais recente),
/// indicando no `bool` se houve correspondência exata do SHA-256.
pub fn pick_revision_exact<'a>(revs: &'a [Revision], expected_sha: &str) -> Option<(&'a Revision, bool)> {
    if !expected_sha.is_empty() {
        if let Some(hit) = revs.iter().rev().find(|r| r.sha256.eq_ignore_ascii_case(expected_sha)) {
            return Some((hit, true));
        }
        return revs.last().map(|r| (r, false));
    }
    revs.last().map(|r| (r, true))
}

/// Escolhe a revisão do Drive que bate exatamente com o `sha` (ou, se vazio, a mais recente).
pub fn pick_revision<'a>(revs: &'a [Revision], expected_sha: &str) -> Option<&'a Revision> {
    pick_revision_exact(revs, expected_sha).map(|(r, _)| r)
}

/// Restaura um snapshot inteiro para `dest_dir` (pasta de recuperação escolhida pela usuária).
pub fn restore_snapshot_to(
    pv: &dyn Provider,
    snapshot_path: &Path,
    dest_dir: &Path,
    vault_key: Option<&[u8; 32]>,
) -> Result<RestoreSummary, String> {
    let entries = load_snapshot(snapshot_path).map_err(|e| format!("leitura do snapshot: {e}"))?;
    let actions = plan_restore(&entries, dest_dir);
    let mut sum = RestoreSummary::default();
    for act in actions {
        if let Some(parent) = act.dest.parent() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                sum.errors.push((act.entry.rel, format!("criar pasta: {e}")));
                continue;
            }
        }
        let tmp = append_suffix(&act.dest, ".prisma-snap-tmp");
        let mut used_fallback = false;
        let dl_res = if !act.entry.rev_id.is_empty() {
            pv.download_revision(&act.entry.drive_id, &act.entry.rev_id, &tmp)
        } else if !act.entry.sha.is_empty() {
            // Tenta achar a revisão exata correspondente ao hash daquele ponto no tempo.
            let rev = pv.list_revisions(&act.entry.drive_id).ok().and_then(|revs| {
                pick_revision_exact(&revs, &act.entry.sha).map(|(r, exact)| (r.id.clone(), exact))
            });
            match rev {
                Some((rid, exact)) => {
                    if !exact {
                        used_fallback = true;
                    }
                    match pv.download_revision(&act.entry.drive_id, &rid, &tmp) {
                        Ok(()) => Ok(()),
                        Err(_) => {
                            used_fallback = true;
                            pv.download(&act.entry.drive_id, &tmp)
                        }
                    }
                }
                None => {
                    used_fallback = true;
                    pv.download(&act.entry.drive_id, &tmp)
                }
            }
        } else {
            pv.download(&act.entry.drive_id, &tmp)
        };

        if let Err(e) = dl_res {
            let _ = std::fs::remove_file(&tmp);
            sum.errors.push((act.entry.rel, e));
            continue;
        }

        if crypto::is_encrypted_file(&tmp) {
            let Some(key) = vault_key else {
                let _ = std::fs::remove_file(&tmp);
                sum.errors.push((act.entry.rel, "arquivo cifrado: chave do cofre ausente".into()));
                continue;
            };
            let dec_tmp = append_suffix(&act.dest, ".prisma-dec-tmp");
            let dec_res = crypto::decrypt_file(&tmp, &dec_tmp, key);
            let _ = std::fs::remove_file(&tmp);
            match dec_res {
                Ok(n) => {
                    let _ = std::fs::remove_file(&act.dest);
                    match std::fs::rename(&dec_tmp, &act.dest) {
                        Ok(()) => {
                            if act.entry.mtime != 0 {
                                gdrive::set_file_mtime(&act.dest, act.entry.mtime);
                            }
                            if used_fallback {
                                sum.fallback_revisions.push(act.entry.rel);
                            }
                            sum.restored += 1;
                            sum.bytes = sum.bytes.saturating_add(n);
                        }
                        Err(e) => {
                            let _ = std::fs::remove_file(&dec_tmp);
                            sum.errors.push((act.entry.rel, format!("gravação: {e}")));
                        }
                    }
                }
                Err(e) => {
                    let _ = std::fs::remove_file(&dec_tmp);
                    sum.errors.push((act.entry.rel, e));
                }
            }
        } else {
            let sz = std::fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
            let _ = std::fs::remove_file(&act.dest);
            match std::fs::rename(&tmp, &act.dest) {
                Ok(()) => {
                    if act.entry.mtime != 0 {
                        gdrive::set_file_mtime(&act.dest, act.entry.mtime);
                    }
                    if used_fallback {
                        sum.fallback_revisions.push(act.entry.rel);
                    }
                    sum.restored += 1;
                    sum.bytes = sum.bytes.saturating_add(sz);
                }
                Err(e) => {
                    let _ = std::fs::remove_file(&tmp);
                    sum.errors.push((act.entry.rel, format!("gravação: {e}")));
                }
            }
        }
    }
    Ok(sum)
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::index::Entry;

    #[test]
    fn snapshot_save_load_and_safe_restore_plan() {
        let base = std::env::temp_dir().join(format!("prisma-snap-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let mut ix = Index::default();
        ix.files.insert("docs\\a.txt".into(), Entry { size: 100, mtime: 1234, sha: "aa".into(), id: "id1".into(), ..Default::default() });
        ix.files.insert("apagado.txt".into(), Entry { size: 50, mtime: 1234, sha: "bb".into(), id: "id2".into(), gone: true, ..Default::default() });
        ix.files.insert("..\\escape.txt".into(), Entry { size: 10, mtime: 1234, sha: "cc".into(), id: "id3".into(), ..Default::default() });

        let p = save_snapshot(&base, 7, "Docs", &ix, 1_750_000_000).unwrap();
        let list = list_snapshots(&base, 7);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].file_count, 2);
        assert_eq!(list[0].total_bytes, 110);

        let entries = load_snapshot(&p).unwrap();
        let plan = plan_restore(&entries, Path::new(r"D:\Recuperado"));
        // `..\escape.txt` é rejeitado por path traversal; `apagado.txt` nem entrou no snapshot.
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].dest, PathBuf::from(r"D:\Recuperado\docs\a.txt"));

        let revs = vec![
            Revision { id: "r1".into(), modified: "2026-01-01T00:00:00.000Z".into(), size: 10, sha256: "old".into(), keep_forever: false },
            Revision { id: "r2".into(), modified: "2026-01-02T00:00:00.000Z".into(), size: 100, sha256: "aa".into(), keep_forever: false },
            Revision { id: "r3".into(), modified: "2026-01-03T00:00:00.000Z".into(), size: 200, sha256: "newer".into(), keep_forever: false },
        ];
        assert_eq!(pick_revision(&revs, "aa").map(|r| r.id.as_str()), Some("r2"));
        assert_eq!(pick_revision(&revs, "missing").map(|r| r.id.as_str()), Some("r3"));
        let _ = std::fs::remove_dir_all(&base);
    }
}

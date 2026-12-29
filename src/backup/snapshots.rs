//! Snapshots temporais por pasta e recuperação de revisões do Google Drive v3.
//!
//! A cada rodada concluída com alterações, grava um manifesto leve em
//! `<dados>\backup\snapshots\<folder_id>\<YYYYMMDD_HHMMSS>.tsv` contendo todos os arquivos ativos
//! no índice naquele instante. A restauração extrai sempre para uma pasta de recuperação escolhida
//! pela usuária (sem sobrescrever os arquivos atuais no PC).

use std::path::{Component, Path, PathBuf};

use super::compress::{self, CompressedUnitsStore};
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
    pub compressed_unit_rel: Option<String>,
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
    save_snapshot_with_units(base_dir, folder_id, folder_name, ix, None, None, unix_secs)
}

/// Como [`save_snapshot`], incluindo também unidades compactadas `.tar.lz4` ativas no manifesto.
pub fn save_snapshot_with_units(
    base_dir: &Path,
    folder_id: u32,
    folder_name: &str,
    ix: &Index,
    units: Option<&CompressedUnitsStore>,
    active_rules: Option<&[compress::CompressRule]>,
    unix_secs: u64,
) -> std::io::Result<PathBuf> {
    let dir = folder_snapshots_dir(base_dir, folder_id);
    std::fs::create_dir_all(&dir)?;
    let stamp = stamp_from_unix(unix_secs);
    let path = dir.join(format!("{stamp}.tsv"));
    let mut file_count = 0usize;
    let mut total_bytes = 0u64;
    let extra_cap = units.map_or(0, |u| u.units.len());
    let mut body = String::with_capacity((ix.files.len() + extra_cap) * 80);
    for (rel, e) in &ix.files {
        if e.gone || e.id.is_empty() {
            continue;
        }
        file_count += 1;
        total_bytes = total_bytes.saturating_add(e.size);
        body += &format!("f\t{rel}\t{}\t{}\t{}\t{}\t\n", e.size, e.mtime, e.sha, e.id);
    }
    if let Some(store) = units {
        for u in store.units.values() {
            if u.gone || u.latest_drive_id.is_empty() || u.latest_remote_name.is_empty() {
                continue;
            }
            if let Some(rules) = active_rules {
                if !rules.iter().any(|r| super::plan::eq_fold(&r.rel, &u.unit_rel)) {
                    continue;
                }
            }
            let (parent_rel, _) = compress::unit_remote_parent_and_base(folder_name, &u.unit_rel);
            let remote_rel = super::plan::join(&parent_rel, &u.latest_remote_name);
            let mtime_ft = compress::unix_to_filetime(u.updated_at);
            file_count += 1;
            total_bytes = total_bytes.saturating_add(u.latest_size);
            body += &format!(
                "f\t{remote_rel}\t{}\t{mtime_ft}\t{}\t{}\t\tlz4unit:{}\n",
                u.latest_size, u.latest_sha256, u.latest_drive_id, u.unit_rel
            );
        }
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
                compressed_unit_rel: cols
                    .get(7)
                    .and_then(|c| c.strip_prefix("lz4unit:"))
                    .map(str::to_string),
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

#[inline]
fn is_name_surrogate_reparse_tag(tag: u32) -> bool {
    const MOUNT_POINT: u32 = 0xA000_0003;
    const SYMLINK: u32 = 0xA000_000C;
    (tag & 0x2000_0000) != 0 || matches!(tag, MOUNT_POINT | SYMLINK)
}

pub(crate) fn has_reparse_point(path: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    use windows::core::HSTRING;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW,
        FILE_ATTRIBUTE_REPARSE_POINT, FIND_FIRST_EX_FLAGS, WIN32_FIND_DATAW,
    };

    let Ok(m) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if (m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0) == 0 {
        return false;
    }
    struct FindGuard(HANDLE);
    impl Drop for FindGuard {
        fn drop(&mut self) {
            // SAFETY: `self.0` é handle válido aberto por `FindFirstFileExW` e não fechado antes.
            unsafe {
                let _ = FindClose(self.0);
            }
        }
    }
    let raw = path.display().to_string();
    let trimmed = raw.trim_end_matches(['\\', '/']);
    let mut data = WIN32_FIND_DATAW::default();
    let wpath = HSTRING::from(trimmed);
    // SAFETY: `wpath` é `HSTRING` NUL-terminado válido e `data` é struct mutável do tamanho esperado.
    let Ok(h) = (unsafe {
        FindFirstFileExW(
            &wpath,
            FindExInfoBasic,
            &mut data as *mut _ as *mut _,
            FindExSearchNameMatch,
            None,
            FIND_FIRST_EX_FLAGS(0),
        )
    }) else {
        // Falha fechado quando não foi possível consultar a tag do reparse point.
        return true;
    };
    let _guard = FindGuard(h);
    is_name_surrogate_reparse_tag(data.dwReserved0)
}

/// Garante que `dest_dir` e cada pasta intermediária de `rel_parent` existam e NÃO sejam links
/// simbólicos ou junções (permite pastas CloudFilter/OneDrive não-surrogate), evitando escape para
/// fora de `dest_dir`.
fn ensure_safe_parent_dirs(dest_dir: &Path, rel_parent: &Path) -> Result<(), String> {
    if has_reparse_point(dest_dir) {
        return Err("pasta de destino é um link simbólico ou junção".into());
    }
    let mut cur = dest_dir.to_path_buf();
    for comp in rel_parent.components() {
        match comp {
            Component::Normal(seg) => {
                cur.push(seg);
                match std::fs::symlink_metadata(&cur) {
                    Ok(m) => {
                        if has_reparse_point(&cur) {
                            return Err("subpasta no destino é um link simbólico ou junção".into());
                        }
                        if !m.is_dir() {
                            return Err("caminho intermediário no destino não é uma pasta".into());
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        std::fs::create_dir(&cur).map_err(|e| format!("criar pasta: {e}"))?;
                    }
                    Err(e) => return Err(format!("inspecionar pasta: {e}")),
                }
            }
            _ => return Err("componente de caminho inválido".into()),
        }
    }
    Ok(())
}

/// Escolhe um caminho de destino livre na mesma pasta sem jamais sobrescrever arquivos ou links
/// existentes (`nome (restaurado).ext`, `nome (restaurado 2).ext`, ...).
fn non_colliding_dest(dest: &Path) -> Result<PathBuf, String> {
    if std::fs::symlink_metadata(dest).is_err() {
        return Ok(dest.to_path_buf());
    }
    let parent = dest.parent().ok_or("destino sem pasta-mãe")?;
    let name = dest.file_name().and_then(|n| n.to_str()).ok_or("nome de arquivo inválido")?;
    let (stem, ext) = match name.rfind('.').filter(|&i| i > 0) {
        Some(i) => (&name[..i], &name[i..]),
        None => (name, ""),
    };
    for n in 1..1000u32 {
        let label = if n == 1 {
            format!("{stem} (restaurado){ext}")
        } else {
            format!("{stem} (restaurado {n}){ext}")
        };
        let cand = parent.join(label);
        if std::fs::symlink_metadata(&cand).is_err() {
            return Ok(cand);
        }
    }
    Err("não há nome livre para restaurar sem sobrescrever".into())
}

/// Move `src` para `dst` atomicamente SEM `MOVEFILE_REPLACE_EXISTING` (jamais sobrescreve destino existente).
fn move_file_no_overwrite(src: &Path, dst: &Path) -> std::io::Result<()> {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVE_FILE_FLAGS};
    // SAFETY: `HSTRING`s são strings UTF-16 NUL-terminadas válidas durante a chamada síncrona.
    unsafe { MoveFileExW(&HSTRING::from(src.as_os_str()), &HSTRING::from(dst.as_os_str()), MOVE_FILE_FLAGS(0)) }
        .map_err(|e| std::io::Error::other(e.to_string()))
}

fn unique_snap_tmp(parent: &Path, tag: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
    static SEQ: AtomicU32 = AtomicU32::new(0);
    let n = SEQ.fetch_add(1, Relaxed);
    parent.join(format!("~$prisma-{tag}-{}-{n}.tmp", std::process::id()))
}

/// Restaura um snapshot inteiro para `dest_dir` (pasta de recuperação escolhida pela usuária),
/// bloqueando escape por links/junções, preservando arquivos existentes e validando o SHA-256
/// antes de posicionar qualquer arquivo no destino.
pub fn restore_snapshot_to(
    pv: &dyn Provider,
    snapshot_path: &Path,
    dest_dir: &Path,
    vault_key: Option<&[u8; 32]>,
) -> Result<RestoreSummary, String> {
    if has_reparse_point(dest_dir) {
        return Err("pasta de destino é um link simbólico ou junção".into());
    }
    if std::fs::symlink_metadata(dest_dir).is_err() {
        std::fs::create_dir_all(dest_dir).map_err(|e| format!("criar pasta de destino: {e}"))?;
    } else if !dest_dir.is_dir() {
        return Err("destino de restauração não é uma pasta".into());
    }

    let entries = load_snapshot(snapshot_path).map_err(|e| format!("leitura do snapshot: {e}"))?;
    let actions = plan_restore(&entries, dest_dir);
    let mut sum = RestoreSummary::default();
    for act in actions {
        let rel_clean = act.entry.rel.replace('/', "\\");
        let rel_path = Path::new(&rel_clean);
        let rel_parent = rel_path.parent().unwrap_or_else(|| Path::new(""));
        if let Err(e) = ensure_safe_parent_dirs(dest_dir, rel_parent) {
            sum.errors.push((act.entry.rel, e));
            continue;
        }
        let Some(parent) = act.dest.parent() else {
            sum.errors.push((act.entry.rel, "destino inválido".into()));
            continue;
        };
        let tmp = unique_snap_tmp(parent, "snap");
        let mut used_fallback = false;
        let mut expected_sha = act.entry.sha.clone();
        let dl_res = if !act.entry.rev_id.is_empty() {
            pv.download_revision(&act.entry.drive_id, &act.entry.rev_id, &tmp)
        } else if !act.entry.sha.is_empty() {
            // Tenta achar a revisão exata correspondente ao hash daquele ponto no tempo.
            let rev = pv.list_revisions(&act.entry.drive_id).ok().and_then(|revs| {
                pick_revision_exact(&revs, &act.entry.sha).map(|(r, exact)| (r.id.clone(), r.sha256.clone(), exact))
            });
            match rev {
                Some((rid, rsha, exact)) => {
                    if !exact {
                        used_fallback = true;
                        if !rsha.is_empty() {
                            expected_sha = rsha;
                        }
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

        let dl_sha = if !expected_sha.is_empty() {
            match crypto::sha256_file(&tmp) {
                Ok(h) => Some(h),
                Err(e) => {
                    let _ = std::fs::remove_file(&tmp);
                    sum.errors.push((act.entry.rel, e));
                    continue;
                }
            }
        } else {
            None
        };

        let (ready_tmp, final_size) = if crypto::is_encrypted_file(&tmp) {
            let Some(key) = vault_key else {
                let _ = std::fs::remove_file(&tmp);
                sum.errors.push((act.entry.rel, "arquivo cifrado: chave do cofre ausente".into()));
                continue;
            };
            let dec_tmp = unique_snap_tmp(parent, "dec");
            let dec_res = crypto::decrypt_file(&tmp, &dec_tmp, key);
            let _ = std::fs::remove_file(&tmp);
            match dec_res {
                Ok(n) => {
                    if !expected_sha.is_empty() {
                        let cipher_match = dl_sha.as_deref().is_some_and(|h| h.eq_ignore_ascii_case(&expected_sha));
                        let plain_match = if cipher_match {
                            true
                        } else {
                            crypto::sha256_file(&dec_tmp)
                                .is_ok_and(|h| h.eq_ignore_ascii_case(&expected_sha))
                        };
                        if !plain_match {
                            let _ = std::fs::remove_file(&dec_tmp);
                            sum.errors.push((
                                act.entry.rel,
                                "verificação SHA-256 falhou: conteúdo restaurado não confere com o snapshot".into(),
                            ));
                            continue;
                        }
                    }
                    (dec_tmp, n)
                }
                Err(e) => {
                    let _ = std::fs::remove_file(&dec_tmp);
                    sum.errors.push((act.entry.rel, e));
                    continue;
                }
            }
        } else {
            if !expected_sha.is_empty() {
                let ok = dl_sha.as_deref().is_some_and(|h| h.eq_ignore_ascii_case(&expected_sha));
                if !ok {
                    let _ = std::fs::remove_file(&tmp);
                    sum.errors.push((
                        act.entry.rel,
                        "verificação SHA-256 falhou: conteúdo restaurado não confere com o snapshot".into(),
                    ));
                    continue;
                }
            }
            let sz = std::fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
            (tmp, sz)
        };

        if act.entry.compressed_unit_rel.is_some() {
            if !compress::is_lz4_frame_file(&ready_tmp) {
                let _ = std::fs::remove_file(&ready_tmp);
                sum.errors.push((
                    act.entry.rel,
                    "pacote .tar.lz4 corrompido ou sem cabeçalho LZ4 Frame v1.9 válido".into(),
                ));
                continue;
            }
            let extract_res = compress::extract_tar_lz4_smart(&ready_tmp, parent);
            let _ = std::fs::remove_file(&ready_tmp);
            match extract_res {
                Ok(out) => {
                    if used_fallback {
                        sum.fallback_revisions.push(act.entry.rel);
                    }
                    sum.restored += out.files.max(1);
                    sum.bytes = sum.bytes.saturating_add(out.bytes);
                }
                Err(e) => {
                    sum.errors.push((act.entry.rel, format!("extração .tar.lz4: {e}")));
                }
            }
            continue;
        }

        let final_dest = match non_colliding_dest(&act.dest) {
            Ok(p) => p,
            Err(e) => {
                let _ = std::fs::remove_file(&ready_tmp);
                sum.errors.push((act.entry.rel, e));
                continue;
            }
        };
        if has_reparse_point(&final_dest) {
            let _ = std::fs::remove_file(&ready_tmp);
            sum.errors.push((act.entry.rel, "destino final é um link simbólico ou junção".into()));
            continue;
        }
        match move_file_no_overwrite(&ready_tmp, &final_dest) {
            Ok(()) => {
                if act.entry.mtime != 0 {
                    gdrive::set_file_mtime(&final_dest, act.entry.mtime);
                }
                if used_fallback {
                    sum.fallback_revisions.push(act.entry.rel);
                }
                sum.restored += 1;
                sum.bytes = sum.bytes.saturating_add(final_size);
            }
            Err(e) => {
                let _ = std::fs::remove_file(&ready_tmp);
                sum.errors.push((act.entry.rel, format!("gravação: {e}")));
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

    struct MockSnapProvider {
        blobs: std::collections::HashMap<String, Vec<u8>>,
        revs: std::collections::HashMap<String, Vec<Revision>>,
    }

    impl Provider for MockSnapProvider {
        fn root(&self) -> &str { "root" }
        fn mkdir(&self, _: &str, _: &str) -> Result<String, String> { Err("unused".into()) }
        fn list(&self, _: &str) -> Result<Vec<super::super::provider::Remote>, String> { Err("unused".into()) }
        fn upload(&self, _: &super::super::provider::Up, _: &super::super::provider::Ctl) -> Result<(super::super::provider::Remote, [u8; 32]), String> { Err("unused".into()) }
        fn trash(&self, _: &str) -> Result<(), String> { Err("unused".into()) }
        fn download(&self, id: &str, dest: &Path) -> Result<(), String> {
            let data = self.blobs.get(id).ok_or("404")?;
            std::fs::write(dest, data).map_err(|e| e.to_string())
        }
        fn list_revisions(&self, id: &str) -> Result<Vec<Revision>, String> {
            Ok(self.revs.get(id).cloned().unwrap_or_default())
        }
        fn download_revision(&self, id: &str, rev_id: &str, dest: &Path) -> Result<(), String> {
            let key = format!("{id}:{rev_id}");
            let data = self.blobs.get(&key).or_else(|| self.blobs.get(id)).ok_or("404")?;
            std::fs::write(dest, data).map_err(|e| e.to_string())
        }
    }

    #[test]
    fn restore_verifies_sha256_blocks_reparse_and_never_overwrites() {
        let base = std::env::temp_dir().join(format!("prisma-snap-sec-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let dest = base.join("rec");
        let outside = base.join("fora");
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let good_bytes = b"conteudo integro verificado";
        let good_sha = super::super::index::hex(&crate::sys::Sha::digest(good_bytes).unwrap());
        let bad_bytes = b"conteudo adulterado no drive";

        // Arquivo pré-existente no destino não pode ser sobrescrito.
        std::fs::create_dir_all(dest.join("docs")).unwrap();
        std::fs::write(dest.join("docs\\ok.txt"), b"arquivo atual da usuaria").unwrap();

        // Junção intermediária dentro de `dest` apontando para `outside` deve ser bloqueada.
        let junc = dest.join("escape");
        let linked = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&junc)
            .arg(&outside)
            .output()
            .is_ok_and(|o| o.status.success());

        // Cifrado com chave válida.
        let key = [0x33u8; 32];
        let mut enc_buf = Vec::new();
        crypto::encrypt_stream(&mut std::io::Cursor::new(b"segredo cifrado"), &mut enc_buf, &key, 128).unwrap();
        let enc_sha = super::super::index::hex(&crate::sys::Sha::digest(&enc_buf).unwrap());

        let mut ix = Index::default();
        ix.files.insert("docs\\ok.txt".into(), Entry { size: good_bytes.len() as u64, mtime: 0, sha: good_sha.clone(), id: "id_ok".into(), ..Default::default() });
        ix.files.insert("docs\\adulterado.txt".into(), Entry { size: good_bytes.len() as u64, mtime: 0, sha: good_sha.clone(), id: "id_bad".into(), ..Default::default() });
        ix.files.insert("docs\\cifrado.bin".into(), Entry { size: 15, mtime: 0, sha: enc_sha.clone(), id: "id_enc".into(), ..Default::default() });
        if linked {
            ix.files.insert("escape\\pwn.txt".into(), Entry { size: good_bytes.len() as u64, mtime: 0, sha: good_sha.clone(), id: "id_ok".into(), ..Default::default() });
        }
        let snap = save_snapshot(&base, 9, "Sec", &ix, 1_750_000_001).unwrap();

        let mut blobs = std::collections::HashMap::new();
        blobs.insert("id_ok".into(), good_bytes.to_vec());
        blobs.insert("id_bad".into(), bad_bytes.to_vec());
        blobs.insert("id_enc".into(), enc_buf);
        let pv = MockSnapProvider { blobs, revs: Default::default() };

        let sum = restore_snapshot_to(&pv, &snap, &dest, Some(&key)).unwrap();
        // `docs\ok.txt` e `docs\cifrado.bin` restauram; `docs\adulterado.txt` falha SHA-256; `escape\pwn.txt` falha por junção.
        assert_eq!(sum.restored, 2, "{sum:?}");
        assert_eq!(std::fs::read(dest.join("docs\\ok.txt")).unwrap(), b"arquivo atual da usuaria");
        assert_eq!(std::fs::read(dest.join("docs\\ok (restaurado).txt")).unwrap(), good_bytes);
        assert_eq!(std::fs::read(dest.join("docs\\cifrado.bin")).unwrap(), b"segredo cifrado");
        assert!(!dest.join("docs\\adulterado.txt").exists());
        assert!(sum.errors.iter().any(|(r, e)| r == "docs\\adulterado.txt" && e.contains("SHA-256")));
        if linked {
            assert!(!outside.join("pwn.txt").exists(), "junção não pode permitir escape fora de dest_dir");
            assert!(sum.errors.iter().any(|(r, _)| r == "escape\\pwn.txt"));
            // `dest_dir` sendo junção inteira também falha imediatamente.
            assert!(restore_snapshot_to(&pv, &snap, &junc, Some(&key)).is_err());
            let _ = std::fs::remove_dir(&junc);
        }

        // Classificação de reparse tags: CloudFilter (OneDrive) permitido, MountPoint/Symlink bloqueados.
        assert!(!is_name_surrogate_reparse_tag(0x9000_001A));
        assert!(is_name_surrogate_reparse_tag(0xA000_0003));
        assert!(is_name_surrogate_reparse_tag(0xA000_000C));

        // Revisão histórica podada no Drive cai para a mais recente, valida o SHA-256 dela e registra fallback.
        let new_bytes = b"versao mais recente no drive";
        let new_sha = super::super::index::hex(&crate::sys::Sha::digest(new_bytes).unwrap());
        let mut ix_fb = Index::default();
        ix_fb.files.insert(
            "docs\\evoluiu.txt".into(),
            Entry { size: good_bytes.len() as u64, mtime: 0, sha: good_sha.clone(), id: "id_fb".into(), ..Default::default() },
        );
        let snap_fb = save_snapshot(&base, 10, "Fb", &ix_fb, 1_750_000_002).unwrap();
        let mut revs_fb = std::collections::HashMap::new();
        revs_fb.insert(
            "id_fb".into(),
            vec![Revision { id: "r_new".into(), modified: "2026-02-01T00:00:00.000Z".into(), size: new_bytes.len() as u64, sha256: new_sha.clone(), keep_forever: false }],
        );
        let mut blobs_fb = std::collections::HashMap::new();
        blobs_fb.insert("id_fb:r_new".into(), new_bytes.to_vec());
        let pv_fb = MockSnapProvider { blobs: blobs_fb, revs: revs_fb.clone() };
        let dest_fb = base.join("rec_fb");
        let sum_fb = restore_snapshot_to(&pv_fb, &snap_fb, &dest_fb, None).unwrap();
        assert_eq!(sum_fb.restored, 1, "{sum_fb:?}");
        assert_eq!(sum_fb.fallback_revisions, vec!["docs\\evoluiu.txt"]);
        assert_eq!(std::fs::read(dest_fb.join("docs\\evoluiu.txt")).unwrap(), new_bytes);

        // Fallback corrompido contra o SHA-256 da revisão escolhida continua sendo rejeitado.
        let mut blobs_bad_fb = std::collections::HashMap::new();
        blobs_bad_fb.insert("id_fb:r_new".into(), bad_bytes.to_vec());
        let pv_bad_fb = MockSnapProvider { blobs: blobs_bad_fb, revs: revs_fb };
        let dest_bad_fb = base.join("rec_bad_fb");
        let sum_bad_fb = restore_snapshot_to(&pv_bad_fb, &snap_fb, &dest_bad_fb, None).unwrap();
        assert_eq!(sum_bad_fb.restored, 0);
        assert!(sum_bad_fb.errors.iter().any(|(r, e)| r == "docs\\evoluiu.txt" && e.contains("SHA-256")));

        let _ = std::fs::remove_dir_all(&base);
    }
}

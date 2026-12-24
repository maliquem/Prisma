//! Arquivos do modo Injeção: a DLL de shaders em 64 e 32 bits e o ajudante de 32 bits. Não vêm dentro do exe:
//! saem no `Prisma-injecao.zip` da versão no GitHub, baixado pela página Shaders. Só servem da mesma versão do
//! Prisma, porque a DLL e o motor conversam pela memória compartilhada (`prisma_shader::link`), que muda entre
//! versões. A DLL entra no processo do jogo: o zip é conferido (hash e assinatura da versão) antes de extrair, e
//! cada arquivo tem a própria assinatura (`.sig`, de `tools/publish.ps1`), conferida de novo a cada vez que é usado.

use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const ZIP: &str = "Prisma-injecao.zip";
/// DLL de 64 bits, DLL de 32 bits e o ajudante de 32 bits, nessa ordem (como o `build.rs` grava).
const FILES: [&str; 3] = ["prisma_shader_hook.dll", "prisma_shader_hook32.dll", "prisma_hook32.exe"];
/// Versão do Prisma de que os arquivos vieram.
const STAMP: &str = "versao.txt";

pub const BAD: &str = "O arquivo baixado não confere. Nada foi alterado.";
pub const UNSIGNED: &str = "O arquivo baixado não tem a assinatura do Prisma. Nada foi alterado.";
pub const OFFLINE: &str = "Não consegui baixar do GitHub. Tente de novo.";
pub const MISSING: &str = "Esta versão do Prisma ainda não tem o modo Injeção publicado no GitHub.";

/// Progresso atômico da extração ZIP da biblioteca (`u8::MAX` = parado, `0..=100` = percentual atual).
static EXTRACT_PCT: AtomicU8 = AtomicU8::new(u8::MAX);

pub fn extract_progress() -> Option<u8> {
    let v = EXTRACT_PCT.load(Ordering::Relaxed);
    (v <= 100).then_some(v)
}

pub(crate) fn compute_progress_pct(done: usize, total: usize) -> u8 {
    if total == 0 {
        100
    } else {
        ((done.min(total) as u128 * 100) / total as u128).min(100) as u8
    }
}

struct ExtractProgressGuard(bool);

impl ExtractProgressGuard {
    fn new(publish: bool) -> Self {
        if publish {
            EXTRACT_PCT.store(0, Ordering::Relaxed);
        }
        Self(publish)
    }

    fn set(&self, pct: u8) {
        if self.0 {
            EXTRACT_PCT.store(pct.min(100), Ordering::Relaxed);
        }
    }
}

impl Drop for ExtractProgressGuard {
    fn drop(&mut self) {
        if self.0 {
            EXTRACT_PCT.store(u8::MAX, Ordering::Relaxed);
        }
    }
}

const MAX_ZIP_ENTRIES: usize = 100_000;
const MAX_CD_BYTES: u64 = 64 * 1024 * 1024;
const MAX_ENTRY_BYTES: u64 = 128 * 1024 * 1024;
const MAX_TOTAL_BYTES: u64 = 2 * 1024 * 1024 * 1024;

fn u16_le(b: &[u8], off: usize) -> Option<u16> {
    b.get(off..off + 2).and_then(|s| s.try_into().ok()).map(u16::from_le_bytes)
}

fn u32_le(b: &[u8], off: usize) -> Option<u32> {
    b.get(off..off + 4).and_then(|s| s.try_into().ok()).map(u32::from_le_bytes)
}

fn u64_le(b: &[u8], off: usize) -> Option<u64> {
    b.get(off..off + 8).and_then(|s| s.try_into().ok()).map(u64::from_le_bytes)
}

fn crc32_update(mut crc: u32, data: &[u8]) -> u32 {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, slot) in t.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
            *slot = c;
        }
        t
    });
    crc = !crc;
    for &b in data {
        crc = table[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    !crc
}

fn is_windows_reserved_name(seg: &str) -> bool {
    let stem = seg.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let numbered = |p: &str| {
        stem.strip_prefix(p)
            .is_some_and(|n| matches!(n, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"))
    };
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered("COM") || numbered("LPT")
}

/// Valida o caminho de uma entrada ZIP contra Zip-Slip, caminhos absolutos, prefixos de unidade,
/// streams NTFS (`:`), nomes reservados do Windows, caracteres proibidos, bytes NUL e caracteres de controle.
/// Retorna `Ok(Some(rel))` para caminho seguro ou `Ok(None)` para diretório raiz vazio.
fn validate_zip_path(raw: &str, is_dir: bool) -> Result<Option<PathBuf>, String> {
    if raw.is_empty() {
        return if is_dir { Ok(None) } else { Err("nome de arquivo vazio no .zip".into()) };
    }
    if raw.bytes().any(|b| b == 0 || b < 0x20 || b == 0x7F) {
        return Err(format!("caractere inválido no .zip: {raw:?}"));
    }
    if raw.starts_with('/') || raw.starts_with('\\') {
        return Err(format!("caminho absoluto proibido no .zip: {raw}"));
    }
    let norm = raw.replace('\\', "/");
    let trimmed = if is_dir { norm.trim_end_matches('/') } else { norm.as_str() };
    if trimmed.is_empty() {
        return if is_dir { Ok(None) } else { Err(format!("caminho vazio no .zip: {raw}")) };
    }
    let mut rel = PathBuf::new();
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".."
            || seg.contains(':')
            || seg.ends_with(['.', ' '])
            || seg.chars().any(|c| matches!(c, '<' | '>' | '"' | '|' | '?' | '*'))
            || is_windows_reserved_name(seg)
        {
            return Err(format!("caminho proibido no .zip: {raw}"));
        }
        let p = Path::new(seg);
        let mut comps = p.components();
        match (comps.next(), comps.next()) {
            (Some(Component::Normal(os)), None) => rel.push(os),
            _ => return Err(format!("componente inválido no .zip: {raw}")),
        }
    }
    if rel.as_os_str().is_empty() {
        return if is_dir { Ok(None) } else { Err(format!("caminho sem arquivo no .zip: {raw}")) };
    }
    Ok(Some(rel))
}

struct CdEntry {
    rel: Option<PathBuf>,
    is_dir: bool,
    method: u16,
    crc: u32,
    comp_size: u64,
    uncomp_size: u64,
    local_off: u64,
}

fn parse_zip64_extra(extra: &[u8], uncomp: &mut u64, comp: &mut u64, local_off: &mut u64) -> Result<(), String> {
    let mut pos = 0usize;
    while pos + 4 <= extra.len() {
        let id = u16_le(extra, pos).unwrap_or(0);
        let sz = u16_le(extra, pos + 2).unwrap_or(0) as usize;
        pos += 4;
        if pos + sz > extra.len() {
            return Err("campo extra ZIP64 cortado".into());
        }
        if id == 0x0001 {
            let field = &extra[pos..pos + sz];
            let mut ep = 0usize;
            if *uncomp == u32::MAX as u64 {
                *uncomp = u64_le(field, ep).ok_or("tamanho descomprimido ZIP64 inválido")?;
                ep += 8;
            }
            if *comp == u32::MAX as u64 {
                *comp = u64_le(field, ep).ok_or("tamanho comprimido ZIP64 inválido")?;
                ep += 8;
            }
            if *local_off == u32::MAX as u64 {
                *local_off = u64_le(field, ep).ok_or("offset local ZIP64 inválido")?;
            }
            return Ok(());
        }
        pos += sz;
    }
    Err("campo extra ZIP64 ausente".into())
}

/// Extrai um arquivo `.zip` em Rust puro (`miniz_oxide`), suportando Stored (0), Deflate (8) e ZIP64,
/// com proteção contra Zip-Slip, symlinks/reparse points e zip-bomb. Publica progresso global (`0..=100%`).
pub fn extract_zip(zip_path: &Path, dest_dir: &Path) -> Result<usize, String> {
    extract_zip_with_progress(zip_path, dest_dir, true, |_, _| {})
}

/// Extrai um arquivo `.zip` em Rust puro com callback de progresso `(extraídos, total)`.
pub fn extract_zip_with_progress(
    zip_path: &Path,
    dest_dir: &Path,
    publish_global: bool,
    mut on_progress: impl FnMut(usize, usize),
) -> Result<usize, String> {
    use miniz_oxide::inflate::stream::{inflate, InflateState};
    use miniz_oxide::{DataFormat, MZError, MZFlush, MZStatus};

    let guard = ExtractProgressGuard::new(publish_global);
    let mut f = std::fs::File::open(zip_path).map_err(|e| format!("abrir zip: {e}"))?;
    let file_len = f.metadata().map_err(|e| format!("tamanho do zip: {e}"))?.len();
    if file_len < 22 {
        return Err("arquivo .zip muito curto".into());
    }

    let tail_len = file_len.min(22 + u16::MAX as u64) as usize;
    let tail_start = file_len - tail_len as u64;
    f.seek(SeekFrom::Start(tail_start)).map_err(|e| format!("seek EOCD: {e}"))?;
    let mut tail = vec![0u8; tail_len];
    f.read_exact(&mut tail).map_err(|e| format!("ler EOCD: {e}"))?;

    let eocd_rel = (0..=tail_len - 22)
        .rev()
        .find(|&i| {
            u32_le(&tail, i) == Some(0x0605_4B50)
                && u16_le(&tail, i + 20).is_some_and(|c| i + 22 + c as usize == tail_len)
        })
        .ok_or_else(|| "cabeçalho EOCD do .zip não encontrado".to_string())?;
    let eocd_abs = tail_start + eocd_rel as u64;

    let disk_no = u16_le(&tail, eocd_rel + 4).unwrap_or(0);
    let cd_disk = u16_le(&tail, eocd_rel + 6).unwrap_or(0);
    if !((disk_no == 0 && cd_disk == 0) || (disk_no == u16::MAX && cd_disk == u16::MAX)) {
        return Err("arquivo .zip em múltiplos discos não suportado".into());
    }

    let mut total_entries = u16_le(&tail, eocd_rel + 10).unwrap_or(0) as u64;
    let mut cd_size = u32_le(&tail, eocd_rel + 12).unwrap_or(0) as u64;
    let mut cd_off = u32_le(&tail, eocd_rel + 16).unwrap_or(0) as u64;

    // Suporte a ZIP64 EOCD Locator (20 bytes logo antes do EOCD padrão).
    let needs_z64 = total_entries == u16::MAX as u64 || cd_size == u32::MAX as u64 || cd_off == u32::MAX as u64 || disk_no == u16::MAX || cd_disk == u16::MAX;
    if eocd_abs >= 20 {
        let mut loc = [0u8; 20];
        f.seek(SeekFrom::Start(eocd_abs - 20)).map_err(|e| format!("seek ZIP64 locator: {e}"))?;
        if f.read_exact(&mut loc).is_ok() && u32_le(&loc, 0) == Some(0x0706_4B50) {
            let z64_off = u64_le(&loc, 8).ok_or("offset ZIP64 inválido")?;
            if z64_off.checked_add(56).is_none_or(|end| end > eocd_abs - 20) {
                return Err("registro ZIP64 fora dos limites".into());
            }
            let mut rec = [0u8; 56];
            f.seek(SeekFrom::Start(z64_off)).map_err(|e| format!("seek ZIP64 record: {e}"))?;
            f.read_exact(&mut rec).map_err(|e| format!("ler ZIP64 record: {e}"))?;
            if u32_le(&rec, 0) != Some(0x0606_4B50) {
                return Err("assinatura ZIP64 EOCD inválida".into());
            }
            if u32_le(&rec, 16) != Some(0) || u32_le(&rec, 20) != Some(0) {
                return Err("arquivo ZIP64 em múltiplos discos não suportado".into());
            }
            total_entries = u64_le(&rec, 32).ok_or("contagem ZIP64 inválida")?;
            cd_size = u64_le(&rec, 40).ok_or("tamanho CD ZIP64 inválido")?;
            cd_off = u64_le(&rec, 48).ok_or("offset CD ZIP64 inválido")?;
        } else if needs_z64 {
            return Err("cabeçalho ZIP64 ausente".into());
        }
    } else if needs_z64 {
        return Err("cabeçalho ZIP64 inválido".into());
    }

    if total_entries > MAX_ZIP_ENTRIES as u64 {
        return Err("quantidade de arquivos no .zip excede o limite de segurança".into());
    }
    if cd_size > MAX_CD_BYTES || cd_off.checked_add(cd_size).is_none_or(|end| end > eocd_abs) {
        return Err("diretório central do .zip inválido ou corrompido".into());
    }

    let mut cd = vec![0u8; cd_size as usize];
    f.seek(SeekFrom::Start(cd_off)).map_err(|e| format!("seek CD: {e}"))?;
    f.read_exact(&mut cd).map_err(|e| format!("ler CD: {e}"))?;

    let mut entries = Vec::with_capacity((total_entries as usize).min(cd.len() / 46));
    let mut pos = 0usize;
    for _ in 0..total_entries {
        if pos + 46 > cd.len() || u32_le(&cd, pos) != Some(0x0201_4B50) {
            return Err("entrada corrompida no diretório central do .zip".into());
        }
        let ver_made_by = u16_le(&cd, pos + 4).unwrap_or(0);
        let flags = u16_le(&cd, pos + 8).unwrap_or(0);
        if flags & 0x0001 != 0 {
            return Err("arquivo .zip criptografado não é suportado".into());
        }
        let method = u16_le(&cd, pos + 10).unwrap_or(0);
        if method != 0 && method != 8 {
            return Err(format!("método de compressão não suportado: {method}"));
        }
        let crc = u32_le(&cd, pos + 16).unwrap_or(0);
        let mut comp_size = u32_le(&cd, pos + 20).unwrap_or(0) as u64;
        let mut uncomp_size = u32_le(&cd, pos + 24).unwrap_or(0) as u64;
        let nlen = u16_le(&cd, pos + 28).unwrap_or(0) as usize;
        let elen = u16_le(&cd, pos + 30).unwrap_or(0) as usize;
        let clen = u16_le(&cd, pos + 32).unwrap_or(0) as usize;
        let ext_attr = u32_le(&cd, pos + 38).unwrap_or(0);
        let mut local_off = u32_le(&cd, pos + 42).unwrap_or(0) as u64;

        let name_end = pos + 46 + nlen;
        let extra_end = name_end + elen;
        let next_pos = extra_end + clen;
        if next_pos > cd.len() {
            return Err("entrada truncada no diretório central do .zip".into());
        }

        // Rejeita symlinks Unix/macOS (`S_IFLNK = 0o120000`) e reparse points Windows (`0x0400`).
        let creator_os = ver_made_by >> 8;
        if matches!(creator_os, 3 | 19) && ((ext_attr >> 16) & 0o170000) == 0o120000 {
            return Err("symlink proibido no .zip".into());
        }
        if matches!(creator_os, 0 | 10 | 11 | 14) && (ext_attr & 0x0400) != 0 {
            return Err("reparse point proibido no .zip".into());
        }

        if uncomp_size == u32::MAX as u64 || comp_size == u32::MAX as u64 || local_off == u32::MAX as u64 {
            parse_zip64_extra(&cd[name_end..extra_end], &mut uncomp_size, &mut comp_size, &mut local_off)?;
        }
        if uncomp_size > MAX_ENTRY_BYTES {
            return Err("arquivo no .zip excede o limite de tamanho".into());
        }

        let raw_name = std::str::from_utf8(&cd[pos + 46..name_end]).map_err(|_| "nome inválido em UTF-8 no .zip".to_string())?;
        let is_dir = raw_name.ends_with('/') || raw_name.ends_with('\\');
        let rel = validate_zip_path(raw_name, is_dir)?;
        entries.push(CdEntry { rel, is_dir, method, crc, comp_size, uncomp_size, local_off });
        pos = next_pos;
    }

    std::fs::create_dir_all(dest_dir).map_err(|e| format!("criar pasta destino: {e}"))?;
    let total = entries.len();
    let mut in_buf = vec![0u8; 64 * 1024];
    let mut out_buf = vec![0u8; 64 * 1024];
    let mut total_uncomp = 0u64;
    let mut extracted_files = 0usize;

    for (idx, e) in entries.iter().enumerate() {
        if let Some(rel) = &e.rel {
            let target = dest_dir.join(rel);
            if e.is_dir {
                std::fs::create_dir_all(&target).map_err(|err| format!("criar pasta {}: {err}", target.display()))?;
            } else {
                if let Some(parent) = target.parent() {
                    std::fs::create_dir_all(parent).map_err(|err| format!("criar pasta {}: {err}", parent.display()))?;
                }
                if e.method == 0 && e.comp_size != e.uncomp_size {
                    return Err(format!("entrada Stored com tamanho divergente em {}", rel.display()));
                }
                if e.local_off.checked_add(30).is_none_or(|end| end > cd_off) {
                    return Err("cabeçalho local fora dos limites do .zip".into());
                }
                let mut lh = [0u8; 30];
                f.seek(SeekFrom::Start(e.local_off)).map_err(|err| format!("seek entrada: {err}"))?;
                f.read_exact(&mut lh).map_err(|err| format!("ler cabeçalho local: {err}"))?;
                if u32_le(&lh, 0) != Some(0x0403_4B50) {
                    return Err("assinatura de cabeçalho local inválida".into());
                }
                let l_skip = u16_le(&lh, 26).unwrap_or(0) as u64 + u16_le(&lh, 28).unwrap_or(0) as u64;
                let data_start = e.local_off.checked_add(30 + l_skip).ok_or("offset de dados inválido")?;
                let data_end = data_start.checked_add(e.comp_size).ok_or("tamanho de dados inválido")?;
                if data_end > cd_off {
                    return Err("dados de entrada truncados no .zip".into());
                }
                f.seek(SeekFrom::Start(data_start)).map_err(|err| format!("seek dados: {err}"))?;

                let write_res: Result<(), String> = (|| {
                    let file = std::fs::File::create(&target).map_err(|err| format!("criar {}: {err}", target.display()))?;
                    let mut writer = BufWriter::with_capacity(64 * 1024, file);
                    let mut left = e.comp_size;
                    let mut crc = 0u32;
                    let mut written = 0u64;
                    let mut ended = e.method == 0;
                    let mut state = (e.method == 8).then(|| InflateState::new_boxed(DataFormat::Raw));

                    while left > 0 {
                        let want = left.min(in_buf.len() as u64) as usize;
                        let n = f.read(&mut in_buf[..want]).map_err(|err| format!("ler dados do zip: {err}"))?;
                        if n == 0 {
                            return Err("fim inesperado ao ler entrada do .zip".into());
                        }
                        left -= n as u64;
                        if e.method == 0 {
                            written = written.checked_add(n as u64).ok_or("overflow de tamanho")?;
                            total_uncomp = total_uncomp.checked_add(n as u64).ok_or("overflow total")?;
                            if written > e.uncomp_size || written > MAX_ENTRY_BYTES || total_uncomp > MAX_TOTAL_BYTES {
                                return Err("limite de segurança excedido (anti zip-bomb)".into());
                            }
                            crc = crc32_update(crc, &in_buf[..n]);
                            writer.write_all(&in_buf[..n]).map_err(|err| format!("gravar {}: {err}", target.display()))?;
                            continue;
                        }
                        let st = state.as_mut().unwrap();
                        let flush = if left == 0 { MZFlush::Finish } else { MZFlush::None };
                        let mut p = 0usize;
                        loop {
                            let r = inflate(st, &in_buf[p..n], &mut out_buf, flush);
                            p += r.bytes_consumed;
                            if r.bytes_written > 0 {
                                let chunk = &out_buf[..r.bytes_written];
                                written = written.checked_add(r.bytes_written as u64).ok_or("overflow de tamanho")?;
                                total_uncomp = total_uncomp.checked_add(r.bytes_written as u64).ok_or("overflow total")?;
                                if written > e.uncomp_size || written > MAX_ENTRY_BYTES || total_uncomp > MAX_TOTAL_BYTES {
                                    return Err("limite de segurança excedido (anti zip-bomb)".into());
                                }
                                crc = crc32_update(crc, chunk);
                                writer.write_all(chunk).map_err(|err| format!("gravar {}: {err}", target.display()))?;
                            }
                            match r.status {
                                Ok(MZStatus::StreamEnd) => {
                                    ended = true;
                                    break;
                                }
                                Ok(_) if r.bytes_consumed == 0 && r.bytes_written == 0 => {
                                    return Err("fluxo Deflate sem progresso no .zip".into());
                                }
                                // miniz_oxide drena em blocos do dicionário de 32 KiB mesmo com out_buf de 64 KiB.
                                Ok(_) if p < n || r.bytes_written > 0 => {}
                                Ok(_) => break,
                                Err(MZError::Buf) if p >= n => break,
                                Err(_) => return Err("fluxo Deflate corrompido no .zip".into()),
                            }
                        }
                        if ended {
                            break;
                        }
                    }
                    if !ended {
                        return Err("fluxo Deflate incompleto no .zip".into());
                    }
                    writer.flush().map_err(|err| format!("finalizar {}: {err}", target.display()))?;
                    if written != e.uncomp_size || crc != e.crc {
                        return Err(format!("CRC ou tamanho inválido em {}", rel.display()));
                    }
                    Ok(())
                })();
                if let Err(err) = write_res {
                    let _ = std::fs::remove_file(&target);
                    return Err(err);
                }
                extracted_files += 1;
            }
        }
        let done = idx + 1;
        guard.set(compute_progress_pct(done, total));
        on_progress(done, total);
    }

    if total == 0 {
        guard.set(100);
        on_progress(0, 0);
    }
    Ok(extracted_files)
}

fn home() -> PathBuf {
    crate::config::data_dir().join("injecao")
}

/// Onde ficam e se pedem assinatura. Em debug, a pasta que o `cargo build` acabou de compilar ao lado do exe
/// (`build.rs`), sem assinatura: a chave só existe no PC de quem publica. A versão publicada só usa a baixada.
fn dir() -> (PathBuf, bool) {
    #[cfg(debug_assertions)]
    if let Some(d) = std::env::current_exe().ok().and_then(|e| Some(e.parent()?.join("injecao"))).filter(|d| has(d, VERSION, false)) {
        return (d, false);
    }
    (home(), true)
}

fn installed(d: &Path) -> Option<String> {
    std::fs::read_to_string(d.join(STAMP)).ok().map(|s| s.trim().to_string())
}

fn sig_of(f: &str) -> String {
    format!("{f}.sig")
}

/// Os três arquivos (e as assinaturas, se `signed`) estão lá e são da versão `version`, sem ler as DLLs: a página
/// olha a cada quadro.
fn has(d: &Path, version: &str, signed: bool) -> bool {
    installed(d).as_deref() == Some(version) && FILES.iter().all(|f| d.join(f).is_file() && (!signed || d.join(sig_of(f)).is_file()))
}

/// Os três arquivos, só se forem da versão `version` e, com `signed`, cada um com a assinatura do Prisma para essa
/// versão. De outra versão, faltando um ou mexido depois do download, o motor fica Por cima.
fn load_from(d: &Path, version: &str, signed: bool) -> Option<[Vec<u8>; 3]> {
    if !has(d, version, signed) {
        return None;
    }
    let read = |f: &str| {
        let data = std::fs::read(d.join(f)).ok()?;
        if signed {
            let sig = std::fs::read(d.join(sig_of(f))).ok()?;
            crate::sys::update::signed(version, &crate::sys::update::sha256(&data)?, &sig).then_some(())?;
        }
        Some(data)
    };
    let [a, b, c] = FILES.map(read);
    Some([a?, b?, c?])
}

pub fn load() -> Option<[Vec<u8>; 3]> {
    let (d, signed) = dir();
    load_from(&d, VERSION, signed)
}

pub fn ready() -> bool {
    let (d, signed) = dir();
    has(&d, VERSION, signed)
}

/// Baixados para outra versão do Prisma: depois de uma atualização, o app baixa os desta sozinho.
pub fn stale() -> bool {
    installed(&home()).is_some_and(|v| v != VERSION)
}

/// Hash do `.sha256`, assinatura da versão e cara de zip. O texto assinado junta versão e hash, como o do exe.
fn verify(version: &str, data: &[u8], sha: &[u8], sig: &[u8]) -> Result<(), &'static str> {
    let want = String::from_utf8_lossy(sha).split_whitespace().next().unwrap_or_default().to_ascii_lowercase();
    if want.len() != 64 || crate::sys::update::sha256(data).as_deref() != Some(want.as_str()) || !data.starts_with(b"PK") {
        return Err(BAD);
    }
    if !crate::sys::update::signed(version, &want, sig) {
        return Err(UNSIGNED);
    }
    Ok(())
}

/// Baixa o zip da versão deste Prisma, confere e troca a pasta inteira. `progress`: o que veio e o total.
pub fn download(progress: impl FnMut(usize, usize)) -> Result<(), &'static str> {
    use crate::sys::update;
    let base = format!("https://github.com/maliquem/Prisma/releases/download/v{VERSION}/{ZIP}");
    let to = home();
    let tmp = to.with_file_name(format!("injecao-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|_| OFFLINE)?;
    let res = (|| {
        let zip = tmp.join(ZIP);
        update::download_to(&base, &zip, progress).map_err(|e| if e == 404 { MISSING } else { OFFLINE })?;
        let sha = update::download(&format!("{base}.sha256")).map_err(|_| OFFLINE)?;
        // Sem `.sig` (404) é zip sem assinatura: recusado como assinatura errada.
        let sig = update::download(&format!("{base}.sig")).unwrap_or_default();
        verify(VERSION, &std::fs::read(&zip).map_err(|_| BAD)?, &sha, &sig)?;
        let out = tmp.join("x");
        extract_zip_with_progress(&zip, &out, false, |_, _| {}).map_err(|_| BAD)?;
        std::fs::write(out.join(STAMP), VERSION).map_err(|_| BAD)?;
        // Cada arquivo também assinado: é a mesma conferência que o motor faz antes de pôr a DLL no jogo.
        if load_from(&out, VERSION, true).is_none() {
            return Err(UNSIGNED);
        }
        // As DLLs daqui só são lidas (o jogo carrega uma cópia em `shaders\`): nada as prende.
        let _ = std::fs::remove_dir_all(&to);
        std::fs::rename(&out, &to).map_err(|_| BAD)
    })();
    let _ = std::fs::remove_dir_all(&tmp);
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_test_zip(entries: &[(&str, &[u8], u16, u16, u32, Option<u32>)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd = Vec::new();
        for &(name, data, method, ver_made_by, ext_attr, crc_override) in entries {
            let comp = match method {
                0 => data.to_vec(),
                8 => miniz_oxide::deflate::compress_to_vec(data, 6),
                _ => panic!("unsupported test method"),
            };
            let crc = crc_override.unwrap_or_else(|| crc32_update(0, data));
            let local_off = out.len() as u32;
            let name_bytes = name.as_bytes();
            // Local file header
            out.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(comp.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(&comp);

            // Central directory header
            cd.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
            cd.extend_from_slice(&ver_made_by.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&method.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&crc.to_le_bytes());
            cd.extend_from_slice(&(comp.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(data.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&ext_attr.to_le_bytes());
            cd.extend_from_slice(&local_off.to_le_bytes());
            cd.extend_from_slice(name_bytes);
        }
        let cd_off = out.len() as u32;
        let cd_len = cd.len() as u32;
        let count = entries.len() as u16;
        out.extend_from_slice(&cd);
        out.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&cd_len.to_le_bytes());
        out.extend_from_slice(&cd_off.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn so_usa_arquivos_da_mesma_versao() {
        let d = std::env::temp_dir().join(format!("prisma-injecao-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        // Sem nada baixado: o perfil com mode=inject fica Por cima.
        assert!(load_from(&d, "1.11.0", false).is_none());
        for f in FILES {
            std::fs::write(d.join(f), f).unwrap();
        }
        assert!(load_from(&d, "1.11.0", false).is_none(), "sem versão gravada passou");
        std::fs::write(d.join(STAMP), "1.10.0\n").unwrap();
        assert!(load_from(&d, "1.11.0", false).is_none(), "versão de outro Prisma passou");
        // A pasta do cargo build (debug) não tem assinatura; a baixada tem que ter.
        let got = load_from(&d, "1.10.0", false).expect("mesma versão");
        assert_eq!(got[2], b"prisma_hook32.exe");
        assert!(!has(&d, "1.10.0", true) && load_from(&d, "1.10.0", true).is_none(), "sem .sig passou");
        for f in FILES {
            std::fs::write(d.join(sig_of(f)), [7u8; 64]).unwrap();
        }
        assert!(has(&d, "1.10.0", true), "com .sig devia contar como baixado");
        assert!(load_from(&d, "1.10.0", true).is_none(), "assinatura falsa passou");
        std::fs::remove_file(d.join(FILES[1])).unwrap();
        assert!(load_from(&d, "1.10.0", false).is_none(), "faltando a DLL de 32 bits passou");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn zip_sem_hash_ou_assinatura_nao_passa() {
        let data = b"PK\x03\x04 zip de teste";
        let sha = crate::sys::update::sha256(data).unwrap();
        assert_eq!(verify("1.10.0", data, b"0000", &[]), Err(BAD));
        let exe = b"MZ outro";
        assert_eq!(verify("1.10.0", exe, crate::sys::update::sha256(exe).unwrap().as_bytes(), &[]), Err(BAD), "o que não é zip passou");
        assert_eq!(verify("1.10.0", data, format!("{sha}  {ZIP}\n").as_bytes(), &[0; 64]), Err(UNSIGNED));
        assert_eq!(verify("1.10.0", data, sha.as_bytes(), &[]), Err(UNSIGNED));
    }

    #[test]
    fn pure_rust_zip_stored_deflate_and_progress() {
        let d = std::env::temp_dir().join(format!("prisma-zip-rt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let big_payload = "shaders = 1\nshader0 = crt-lottes.slang\n".repeat(400);
        // > 96 KiB de dados variados para exercer múltiplas fronteiras do dicionário de 32 KiB do miniz_oxide.
        let large_bin: Vec<u8> = (0..98_304u32)
            .map(|i| ((i.wrapping_mul(2654435761) >> 24) ^ (i & 0xFF)) as u8)
            .collect();
        let zip_bytes = build_test_zip(&[
            ("pack/", b"", 0, 3 << 8, 0, None),
            ("pack/stored.slangp", b"shaders = 1\n", 0, 3 << 8, 0, None),
            ("pack/crt/deflated.slang", big_payload.as_bytes(), 8, 3 << 8, 0, None),
            ("pack/lut/large96k.bin", &large_bin, 8, 3 << 8, 0, None),
            ("pack/empty.txt", b"", 8, 3 << 8, 0, None),
        ]);
        let zip_path = d.join("test.zip");
        let out_dir = d.join("out");
        std::fs::write(&zip_path, &zip_bytes).unwrap();

        let mut seen = Vec::new();
        let count = extract_zip_with_progress(&zip_path, &out_dir, false, |done, total| {
            seen.push((done, total, compute_progress_pct(done, total)));
        })
        .expect("extract zip");

        assert_eq!(count, 4);
        assert_eq!(seen, vec![(1, 5, 20), (2, 5, 40), (3, 5, 60), (4, 5, 80), (5, 5, 100)]);
        assert_eq!(std::fs::read_to_string(out_dir.join("pack/stored.slangp")).unwrap(), "shaders = 1\n");
        assert_eq!(std::fs::read_to_string(out_dir.join("pack/crt/deflated.slang")).unwrap(), big_payload);
        assert_eq!(std::fs::read(out_dir.join("pack/lut/large96k.bin")).unwrap(), large_bin);
        assert_eq!(std::fs::read(out_dir.join("pack/empty.txt")).unwrap(), b"");
        assert_eq!(compute_progress_pct(0, 0), 100);
        assert_eq!(compute_progress_pct(3, 6), 50);
        assert_eq!(compute_progress_pct(9, 6), 100);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn pure_rust_zip_rejects_zip_slip_symlinks_and_bad_crc() {
        let d = std::env::temp_dir().join(format!("prisma-zip-sec-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();

        let bad_cases: [(&str, u16, u32, Option<u32>); 9] = [
            ("../escape.txt", 3 << 8, 0, None),
            ("a/../../escape.txt", 3 << 8, 0, None),
            ("/abs.txt", 3 << 8, 0, None),
            ("\\abs.txt", 3 << 8, 0, None),
            ("C:\\evil.txt", 0, 0, None),
            ("C:evil.txt", 0, 0, None),
            ("ads.txt:hidden", 0, 0, None),
            ("unix-link.slang", 3 << 8, 0o120777u32 << 16, None),
            ("win-reparse.slang", 10 << 8, 0x0400, None),
        ];

        for (i, &(name, ver, attr, crc)) in bad_cases.iter().enumerate() {
            let z = build_test_zip(&[(name, b"boom", 0, ver, attr, crc)]);
            let zp = d.join(format!("bad-{i}.zip"));
            let out = d.join(format!("out-{i}"));
            std::fs::write(&zp, &z).unwrap();
            assert!(
                extract_zip_with_progress(&zp, &out, false, |_, _| {}).is_err(),
                "devia rejeitar entrada perigosa: {name}"
            );
        }

        // NUL byte, nomes reservados do Windows, trailing '.'/' ' e caracteres proibidos rejeitados pelo validador
        for bad in ["foo\0bar.txt", "CON", "dir/NUL.slang", "com1.txt", "foo.", "bar ", "bad*name.slang"] {
            assert!(validate_zip_path(bad, false).is_err(), "devia rejeitar caminho: {bad:?}");
        }

        // CRC corrompido rejeitado e arquivo parcial removido do disco
        let bad_crc = build_test_zip(&[("ok.txt", b"hello", 8, 3 << 8, 0, Some(0xDEAD_BEEF))]);
        let zp = d.join("bad-crc.zip");
        std::fs::write(&zp, &bad_crc).unwrap();
        assert!(extract_zip_with_progress(&zp, &d.join("out-crc"), false, |_, _| {}).is_err());
        assert!(!d.join("out-crc/ok.txt").exists(), "arquivo parcial não pode ficar no disco após erro de CRC");

        let _ = std::fs::remove_dir_all(&d);
    }
}

//! Criptografia ponta a ponta (E2EE) opcional por pasta, em fluxo por blocos de 4 MiB usando
//! AES-256-GCM e PBKDF2-SHA256 nativos do Windows CNG (`BCrypt*`, zero crates externas).
//!
//! Formato binário `PRISMAE1`:
//! - Cabeçalho fixo (40 bytes):
//!   - `magic` (8 B): `"PRISMAE1"`
//!   - `chunk_size` (4 B, u32 LE): tamanho máximo do bloco de texto plano (padrão 4 MiB)
//!   - `salt` (16 B): sal aleatório por arquivo (deriva subchave AES-256 exclusiva)
//!   - `base_nonce` (12 B): nonce base de 96 bits (cada bloco faz XOR com `chunk_idx` u64 LE)
//! - Quadros sequenciais (pelo menos 1 quadro, inclusive para arquivo vazio, bloqueando truncamento):
//!   - `plain_len` (4 B, u32 LE)
//!   - `flags` (1 B): `0` = intermediário, `1` = último bloco
//!   - `ciphertext` (`plain_len` B)
//!   - `tag` (16 B): tag GCM autenticada com AAD = `magic || chunk_idx (u64 LE) || flags (u8) || plain_len (u32 LE)`

use std::ffi::c_void;
use std::io::{Read, Write};
use std::path::Path;

use windows::core::PCWSTR;
use windows::Win32::Security::Cryptography::*;

use super::index::hex;
use super::oauth;

pub const MAGIC: [u8; 8] = *b"PRISMAE1";
pub const HEADER_LEN: usize = 8 + 4 + 16 + 12; // 40 bytes
pub const TAG_LEN: usize = 16;
pub const FRAME_HDR_LEN: usize = 5; // u32 plain_len + u8 flags
pub const DEFAULT_CHUNK_SIZE: usize = 4 << 20; // 4 MiB
pub const PBKDF2_ITERATIONS: u64 = 210_000;
const CRED_VAULT_KEY: &str = "Prisma/backup/vault-key";
const RECOVERY_MAGIC: &str = "PRISMA-VAULT-KEY-V1";
const FLAG_MIDDLE: u8 = 0;
const FLAG_FINAL: u8 = 1;

struct AlgHandle(BCRYPT_ALG_HANDLE);

impl Drop for AlgHandle {
    fn drop(&mut self) {
        if !self.0 .0.is_null() {
            unsafe {
                let _ = BCryptCloseAlgorithmProvider(self.0, 0);
            }
        }
    }
}

struct KeyHandle(BCRYPT_KEY_HANDLE);

impl Drop for KeyHandle {
    fn drop(&mut self) {
        if !self.0 .0.is_null() {
            unsafe {
                let _ = BCryptDestroyKey(self.0);
            }
        }
    }
}

fn open_aes_gcm() -> Result<AlgHandle, String> {
    let mut alg = BCRYPT_ALG_HANDLE::default();
    unsafe {
        BCryptOpenAlgorithmProvider(&mut alg, BCRYPT_AES_ALGORITHM, PCWSTR::null(), BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS(0))
            .ok()
            .map_err(|e| format!("CNG AES: {e}"))?;
    }
    let guard = AlgHandle(alg);
    let mode_w: Vec<u16> = "ChainingModeGCM\0".encode_utf16().collect();
    let mode_bytes = unsafe { std::slice::from_raw_parts(mode_w.as_ptr() as *const u8, mode_w.len() * 2) };
    unsafe {
        BCryptSetProperty(BCRYPT_HANDLE(guard.0 .0), BCRYPT_CHAINING_MODE, mode_bytes, 0)
            .ok()
            .map_err(|e| format!("CNG GCM: {e}"))?;
    }
    Ok(guard)
}

fn import_aes_key(alg: &AlgHandle, raw_key: &[u8; 32]) -> Result<KeyHandle, String> {
    let mut key = BCRYPT_KEY_HANDLE::default();
    unsafe {
        BCryptGenerateSymmetricKey(alg.0, &mut key, None, raw_key, 0)
            .ok()
            .map_err(|e| format!("CNG chave AES: {e}"))?;
    }
    Ok(KeyHandle(key))
}

/// Deriva uma chave de 256 bits via PBKDF2-HMAC-SHA256 (Windows CNG).
pub fn derive_key_pbkdf2(passphrase: &[u8], salt: &[u8], iterations: u64) -> Result<[u8; 32], String> {
    if iterations == 0 {
        return Err("PBKDF2 requer ao menos 1 iteração".into());
    }
    let mut alg = BCRYPT_ALG_HANDLE::default();
    unsafe {
        BCryptOpenAlgorithmProvider(&mut alg, BCRYPT_SHA256_ALGORITHM, PCWSTR::null(), BCRYPT_ALG_HANDLE_HMAC_FLAG)
            .ok()
            .map_err(|e| format!("CNG SHA256-HMAC: {e}"))?;
    }
    let guard = AlgHandle(alg);
    let mut out = [0u8; 32];
    unsafe {
        BCryptDeriveKeyPBKDF2(guard.0, Some(passphrase), Some(salt), iterations, &mut out, 0)
            .ok()
            .map_err(|e| format!("CNG PBKDF2: {e}"))?;
    }
    Ok(out)
}

/// Deriva subchave exclusiva de 256 bits por arquivo (HMAC-SHA256 via PBKDF2 1 iteração sobre `salt`).
fn derive_file_key(master: &[u8; 32], salt: &[u8; 16]) -> Result<[u8; 32], String> {
    let mut ctx_salt = [0u8; 32];
    ctx_salt[..16].copy_from_slice(salt);
    ctx_salt[16..].copy_from_slice(b"PRISMAE1-FILEKEY");
    derive_key_pbkdf2(master, &ctx_salt, 1)
}

fn chunk_nonce(base: &[u8; 12], chunk_idx: u64) -> [u8; 12] {
    let mut n = *base;
    let c = chunk_idx.to_le_bytes();
    for i in 0..8 {
        n[4 + i] ^= c[i];
    }
    n
}

fn chunk_aad(chunk_idx: u64, flags: u8, plain_len: u32) -> [u8; 21] {
    let mut aad = [0u8; 21];
    aad[..8].copy_from_slice(&MAGIC);
    aad[8..16].copy_from_slice(&chunk_idx.to_le_bytes());
    aad[16] = flags;
    aad[17..21].copy_from_slice(&plain_len.to_le_bytes());
    aad
}

fn gcm_encrypt_chunk(key: &KeyHandle, nonce: &mut [u8; 12], aad: &mut [u8; 21], plain: &[u8], out: &mut [u8]) -> Result<[u8; TAG_LEN], String> {
    let mut tag = [0u8; TAG_LEN];
    let info = BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO {
        cbSize: std::mem::size_of::<BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO>() as u32,
        dwInfoVersion: BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO_VERSION,
        pbNonce: nonce.as_mut_ptr(),
        cbNonce: nonce.len() as u32,
        pbAuthData: aad.as_mut_ptr(),
        cbAuthData: aad.len() as u32,
        pbTag: tag.as_mut_ptr(),
        cbTag: tag.len() as u32,
        ..Default::default()
    };
    let mut wrote = 0u32;
    unsafe {
        BCryptEncrypt(
            key.0,
            Some(plain),
            Some(&info as *const _ as *const c_void),
            None,
            Some(out),
            &mut wrote,
            BCRYPT_FLAGS(0),
        )
        .ok()
        .map_err(|e| format!("CNG encrypt: {e}"))?;
    }
    if wrote as usize != plain.len() {
        return Err("CNG encrypt tamanho inesperado".into());
    }
    Ok(tag)
}

fn gcm_decrypt_chunk(key: &KeyHandle, nonce: &mut [u8; 12], aad: &mut [u8; 21], cipher: &[u8], tag: &mut [u8; TAG_LEN], out: &mut [u8]) -> Result<(), String> {
    let info = BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO {
        cbSize: std::mem::size_of::<BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO>() as u32,
        dwInfoVersion: BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO_VERSION,
        pbNonce: nonce.as_mut_ptr(),
        cbNonce: nonce.len() as u32,
        pbAuthData: aad.as_mut_ptr(),
        cbAuthData: aad.len() as u32,
        pbTag: tag.as_mut_ptr(),
        cbTag: tag.len() as u32,
        ..Default::default()
    };
    let mut wrote = 0u32;
    unsafe {
        BCryptDecrypt(
            key.0,
            Some(cipher),
            Some(&info as *const _ as *const c_void),
            None,
            Some(out),
            &mut wrote,
            BCRYPT_FLAGS(0),
        )
        .ok()
        .map_err(|_| "falha na autenticação AES-256-GCM (chave incorreta ou arquivo adulterado)".to_string())?;
    }
    if wrote as usize != cipher.len() {
        return Err("CNG decrypt tamanho inesperado".into());
    }
    Ok(())
}

/// Criptografa `reader` para `writer` em blocos limitados de `chunk_size` bytes (RAM <= 2 * chunk_size).
/// Devolve o total de bytes cifrados gravados.
pub fn encrypt_stream(reader: &mut dyn Read, writer: &mut dyn Write, master_key: &[u8; 32], chunk_size: usize) -> Result<u64, String> {
    let chunk_size = chunk_size.clamp(64, DEFAULT_CHUNK_SIZE);
    let alg = open_aes_gcm()?;
    let salt = oauth::random::<16>();
    let base_nonce = oauth::random::<12>();
    let file_key = derive_file_key(master_key, &salt)?;
    let key = import_aes_key(&alg, &file_key)?;

    let mut hdr = [0u8; HEADER_LEN];
    hdr[..8].copy_from_slice(&MAGIC);
    hdr[8..12].copy_from_slice(&(chunk_size as u32).to_le_bytes());
    hdr[12..28].copy_from_slice(&salt);
    hdr[28..40].copy_from_slice(&base_nonce);
    writer.write_all(&hdr).map_err(|e| format!("gravação: {e}"))?;
    let mut written = HEADER_LEN as u64;

    let mut plain = vec![0u8; chunk_size];
    let mut cipher = vec![0u8; chunk_size];
    let mut chunk_idx = 0u64;

    // Leitura com lookahead de 1 byte (ou buffer duplo simples) para saber exatamente qual é o bloco final.
    let mut pending_len = read_full(reader, &mut plain).map_err(|e| format!("leitura: {e}"))?;
    let mut next_byte = [0u8; 1];
    loop {
        let has_more = if pending_len == chunk_size {
            reader.read(&mut next_byte).map_err(|e| format!("leitura: {e}"))? == 1
        } else {
            false
        };
        let flags = if has_more { FLAG_MIDDLE } else { FLAG_FINAL };
        let mut nonce = chunk_nonce(&base_nonce, chunk_idx);
        let mut aad = chunk_aad(chunk_idx, flags, pending_len as u32);
        let tag = gcm_encrypt_chunk(&key, &mut nonce, &mut aad, &plain[..pending_len], &mut cipher[..pending_len])?;

        let mut fhdr = [0u8; FRAME_HDR_LEN];
        fhdr[..4].copy_from_slice(&(pending_len as u32).to_le_bytes());
        fhdr[4] = flags;
        writer.write_all(&fhdr).map_err(|e| format!("gravação: {e}"))?;
        if pending_len > 0 {
            writer.write_all(&cipher[..pending_len]).map_err(|e| format!("gravação: {e}"))?;
        }
        writer.write_all(&tag).map_err(|e| format!("gravação: {e}"))?;
        written += (FRAME_HDR_LEN + pending_len + TAG_LEN) as u64;
        chunk_idx += 1;

        if !has_more {
            break;
        }
        plain[0] = next_byte[0];
        let rest = read_full(reader, &mut plain[1..]).map_err(|e| format!("leitura: {e}"))?;
        pending_len = 1 + rest;
    }
    writer.flush().map_err(|e| format!("gravação: {e}"))?;
    Ok(written)
}

/// Calcula o tamanho exato em texto plano a partir do tamanho cifrado `PRISMAE1` e `chunk_size`.
pub fn plain_size_from_cipher_size(cipher_size: u64, chunk_size: usize) -> Option<u64> {
    let overhead = (FRAME_HDR_LEN + TAG_LEN) as u64;
    let min_len = HEADER_LEN as u64 + overhead;
    if cipher_size < min_len || !(64..=DEFAULT_CHUNK_SIZE).contains(&chunk_size) {
        return None;
    }
    let body = cipher_size - HEADER_LEN as u64;
    let frame_max = chunk_size as u64 + overhead;
    let full_chunks = body / frame_max;
    let rem = body % frame_max;
    if rem == 0 {
        Some(full_chunks.checked_mul(chunk_size as u64)?)
    } else if rem >= overhead {
        full_chunks.checked_mul(chunk_size as u64)?.checked_add(rem - overhead)
    } else {
        None
    }
}

/// Cabeçalho `PRISMAE1` decodificado (40 bytes) para acesso aleatório/streaming por bloco de 4 MiB.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamHeader {
    pub chunk_size: usize,
    pub salt: [u8; 16],
    pub base_nonce: [u8; 12],
}

pub fn parse_header(hdr: &[u8]) -> Result<StreamHeader, String> {
    if hdr.len() < HEADER_LEN {
        return Err("cabeçalho E2EE ausente ou truncado".into());
    }
    if hdr[..8] != MAGIC {
        return Err("arquivo não está no formato E2EE PRISMAE1".into());
    }
    let chunk_size = u32::from_le_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]) as usize;
    if !(64..=DEFAULT_CHUNK_SIZE).contains(&chunk_size) {
        return Err("tamanho de bloco E2EE inválido".into());
    }
    let mut salt = [0u8; 16];
    salt.copy_from_slice(&hdr[12..28]);
    let mut base_nonce = [0u8; 12];
    base_nonce.copy_from_slice(&hdr[28..40]);
    Ok(StreamHeader { chunk_size, salt, base_nonce })
}

/// Descriptografador em RAM por bloco (usado pela hidratação streaming `cfapi` sem gravar plaintext no disco).
pub struct ChunkDecryptor {
    _alg: AlgHandle,
    key: KeyHandle,
    pub chunk_size: usize,
    base_nonce: [u8; 12],
}

impl ChunkDecryptor {
    pub fn new(hdr: &StreamHeader, master_key: &[u8; 32]) -> Result<Self, String> {
        let alg = open_aes_gcm()?;
        let file_key = derive_file_key(master_key, &hdr.salt)?;
        let key = import_aes_key(&alg, &file_key)?;
        Ok(Self { _alg: alg, key, chunk_size: hdr.chunk_size, base_nonce: hdr.base_nonce })
    }

    /// Offset em bytes no arquivo cifrado onde começa o quadro `chunk_idx`.
    pub fn frame_wire_offset(&self, chunk_idx: u64) -> u64 {
        let frame_max = (self.chunk_size + FRAME_HDR_LEN + TAG_LEN) as u64;
        (HEADER_LEN as u64).saturating_add(chunk_idx.saturating_mul(frame_max))
    }

    /// Tamanho máximo em bytes de um quadro na rede (cabeçalho + ciphertext + tag GCM).
    pub fn max_frame_wire_len(&self) -> usize {
        self.chunk_size + FRAME_HDR_LEN + TAG_LEN
    }

    /// Autentica e descriptografa o quadro `chunk_idx` em `out` (reutilizando a capacidade). Devolve `true` se for o bloco final.
    pub fn decrypt_frame(&self, chunk_idx: u64, frame: &[u8], out: &mut Vec<u8>) -> Result<bool, String> {
        if frame.len() < FRAME_HDR_LEN + TAG_LEN {
            return Err("quadro E2EE truncado".into());
        }
        let plain_len = u32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]) as usize;
        let flags = frame[4];
        if plain_len > self.chunk_size || (flags != FLAG_MIDDLE && flags != FLAG_FINAL) {
            return Err("quadro E2EE corrompido".into());
        }
        if flags == FLAG_MIDDLE && plain_len != self.chunk_size {
            return Err("bloco intermediário E2EE incompleto".into());
        }
        let need = FRAME_HDR_LEN + plain_len + TAG_LEN;
        if frame.len() < need {
            return Err("bloco cifrado ou tag GCM truncada".into());
        }
        if flags == FLAG_FINAL && frame.len() != need {
            return Err("dados extras após o fim do fluxo E2EE".into());
        }
        let cipher = &frame[FRAME_HDR_LEN..FRAME_HDR_LEN + plain_len];
        let mut tag = [0u8; TAG_LEN];
        tag.copy_from_slice(&frame[FRAME_HDR_LEN + plain_len..need]);
        out.resize(plain_len, 0);
        let mut nonce = chunk_nonce(&self.base_nonce, chunk_idx);
        let mut aad = chunk_aad(chunk_idx, flags, plain_len as u32);
        gcm_decrypt_chunk(&self.key, &mut nonce, &mut aad, cipher, &mut tag, out)?;
        Ok(flags == FLAG_FINAL)
    }
}

/// Descriptografa `reader` para `writer`, validando integridade, ordem e ausência de truncamento/lixo final.
pub fn decrypt_stream(reader: &mut dyn Read, writer: &mut dyn Write, master_key: &[u8; 32]) -> Result<u64, String> {
    let mut hdr_bytes = [0u8; HEADER_LEN];
    reader.read_exact(&mut hdr_bytes).map_err(|_| "cabeçalho E2EE ausente ou truncado".to_string())?;
    let hdr = parse_header(&hdr_bytes)?;
    let chunk_size = hdr.chunk_size;
    let base_nonce = hdr.base_nonce;

    let alg = open_aes_gcm()?;
    let file_key = derive_file_key(master_key, &hdr.salt)?;
    let key = import_aes_key(&alg, &file_key)?;

    let mut cipher = vec![0u8; chunk_size];
    let mut plain = vec![0u8; chunk_size];
    let mut chunk_idx = 0u64;
    let mut total_plain = 0u64;

    loop {
        let mut fhdr = [0u8; FRAME_HDR_LEN];
        reader.read_exact(&mut fhdr).map_err(|_| "arquivo cifrado truncado antes do bloco final".to_string())?;
        let plain_len = u32::from_le_bytes([fhdr[0], fhdr[1], fhdr[2], fhdr[3]]) as usize;
        let flags = fhdr[4];
        if plain_len > chunk_size || (flags != FLAG_MIDDLE && flags != FLAG_FINAL) {
            return Err("quadro E2EE corrompido".into());
        }
        if plain_len > 0 {
            reader.read_exact(&mut cipher[..plain_len]).map_err(|_| "bloco cifrado truncado".to_string())?;
        }
        let mut tag = [0u8; TAG_LEN];
        reader.read_exact(&mut tag).map_err(|_| "tag GCM truncada".to_string())?;

        let mut nonce = chunk_nonce(&base_nonce, chunk_idx);
        let mut aad = chunk_aad(chunk_idx, flags, plain_len as u32);
        gcm_decrypt_chunk(&key, &mut nonce, &mut aad, &cipher[..plain_len], &mut tag, &mut plain[..plain_len])?;

        if plain_len > 0 {
            writer.write_all(&plain[..plain_len]).map_err(|e| format!("gravação: {e}"))?;
            total_plain += plain_len as u64;
        }
        chunk_idx += 1;
        if flags == FLAG_FINAL {
            let mut extra = [0u8; 1];
            if reader.read(&mut extra).map_err(|e| format!("leitura: {e}"))? != 0 {
                return Err("dados extras após o fim do fluxo E2EE".into());
            }
            break;
        }
    }
    writer.flush().map_err(|e| format!("gravação: {e}"))?;
    Ok(total_plain)
}

fn read_full(reader: &mut dyn Read, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut total = 0;
    while total < buf.len() {
        match reader.read(&mut buf[total..])? {
            0 => break,
            n => total += n,
        }
    }
    Ok(total)
}

/// Criptografa um arquivo do disco para `dst` usando blocos de 4 MiB.
pub fn encrypt_file(src: &Path, dst: &Path, master_key: &[u8; 32]) -> Result<u64, String> {
    use std::os::windows::fs::OpenOptionsExt;
    let mut f_in = std::fs::OpenOptions::new().read(true).share_mode(7).open(src).map_err(|e| format!("leitura: {e}"))?;
    let mut f_out = std::io::BufWriter::new(std::fs::File::create(dst).map_err(|e| format!("gravação: {e}"))?);
    encrypt_stream(&mut f_in, &mut f_out, master_key, DEFAULT_CHUNK_SIZE)
}

/// Descriptografa um arquivo cifrado `src` para `dst`.
pub fn decrypt_file(src: &Path, dst: &Path, master_key: &[u8; 32]) -> Result<u64, String> {
    let mut f_in = std::io::BufReader::new(std::fs::File::open(src).map_err(|e| format!("leitura: {e}"))?);
    let mut f_out = std::io::BufWriter::new(std::fs::File::create(dst).map_err(|e| format!("gravação: {e}"))?);
    decrypt_stream(&mut f_in, &mut f_out, master_key)
}

/// Diz se o arquivo começa com o cabeçalho mágico `PRISMAE1`.
pub fn is_encrypted_file(path: &Path) -> bool {
    let Ok(mut f) = std::fs::File::open(path) else { return false };
    let mut magic = [0u8; 8];
    f.read_exact(&mut magic).is_ok() && magic == MAGIC
}

/// Calcula o SHA-256 (hexa minúsculo) de um arquivo no disco via CNG (`BCrypt`) em streaming.
pub fn sha256_file(path: &Path) -> Result<String, String> {
    let mut f = std::fs::File::open(path).map_err(|e| format!("leitura: {e}"))?;
    let sha = crate::sys::Sha::new().map_err(|e| format!("sha256: {e}"))?;
    let mut buf = vec![0u8; 256 << 10];
    loop {
        let n = f.read(&mut buf).map_err(|e| format!("leitura: {e}"))?;
        if n == 0 {
            break;
        }
        sha.add(&buf[..n]).map_err(|e| format!("sha256: {e}"))?;
    }
    let digest = sha.finish().map_err(|e| format!("sha256: {e}"))?;
    Ok(hex(&digest))
}

// ---------- Gerenciamento de chaves (Credential Manager + arquivo de recuperação) ----------

fn decode_hex_32(s: &str) -> Option<[u8; 32]> {
    let s = s.trim();
    if s.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

pub fn has_vault_key() -> bool {
    read_vault_key().is_some()
}

pub fn read_vault_key() -> Option<[u8; 32]> {
    oauth::read_cred_key(CRED_VAULT_KEY).and_then(|s| decode_hex_32(&s))
}

pub fn store_vault_key(key: &[u8; 32]) -> Result<(), String> {
    if oauth::write_cred_key(CRED_VAULT_KEY, &hex(key)) {
        Ok(())
    } else {
        Err("não consegui gravar a chave do cofre no Gerenciador de Credenciais".into())
    }
}

/// Gera uma chave aleatória de 256 bits e grava no Gerenciador de Credenciais (se ainda não existir, devolve a existente).
pub fn ensure_vault_key() -> Result<[u8; 32], String> {
    if let Some(k) = read_vault_key() {
        return Ok(k);
    }
    let k = oauth::random::<32>();
    store_vault_key(&k)?;
    Ok(k)
}

/// Deriva uma chave de 256 bits a partir de uma frase-senha (PBKDF2-SHA256, 210.000 iterações) e grava no Cofre.
pub fn init_vault_passphrase(passphrase: &str) -> Result<[u8; 32], String> {
    if passphrase.chars().count() < 8 {
        return Err("a frase-senha precisa ter ao menos 8 caracteres".into());
    }
    // Sal determinístico de domínio para derivação direta da frase-senha.
    let key = derive_key_pbkdf2(passphrase.as_bytes(), b"PrismaBackupVaultV1Salt", PBKDF2_ITERATIONS)?;
    store_vault_key(&key)?;
    Ok(key)
}

/// Formata a chave em texto verificável para arquivo de recuperação.
pub fn format_recovery_key(key: &[u8; 32]) -> String {
    let key_hex = hex(key);
    let check = crate::sys::Sha::digest(key).map(|d| hex(&d[..8])).unwrap_or_default();
    format!("{RECOVERY_MAGIC}\nkey={key_hex}\ncheck={check}\n")
}

/// Lê e valida a chave de recuperação (confere cabeçalho e checksum SHA-256).
pub fn parse_recovery_key(text: &str) -> Result<[u8; 32], String> {
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    if lines.next() != Some(RECOVERY_MAGIC) {
        return Err("arquivo de chave de recuperação inválido".into());
    }
    let mut key_hex = None;
    let mut check = None;
    for l in lines {
        if let Some(v) = l.strip_prefix("key=") {
            key_hex = Some(v);
        } else if let Some(v) = l.strip_prefix("check=") {
            check = Some(v);
        }
    }
    let key = key_hex.and_then(decode_hex_32).ok_or("chave ausente ou corrompida")?;
    let expected = crate::sys::Sha::digest(&key).map(|d| hex(&d[..8])).unwrap_or_default();
    if check != Some(expected.as_str()) {
        return Err("checksum da chave de recuperação não confere".into());
    }
    Ok(key)
}

/// Exporta a chave do cofre para `<dir>\prisma-vault-recovery-key.txt` (sem sobrescrever se existir)
/// com DACL protegida restrita ao usuário atual e criação atômica sem TOCTOU.
pub fn export_recovery_key(dir: &Path) -> Result<std::path::PathBuf, String> {
    let key = read_vault_key().ok_or("nenhuma chave de criptografia configurada")?;
    let payload = format_recovery_key(&key);
    for n in 1..1000 {
        let cand = if n == 1 {
            dir.join("prisma-vault-recovery-key.txt")
        } else {
            dir.join(format!("prisma-vault-recovery-key ({n}).txt"))
        };
        match crate::sys::write_private_file_new(&cand, payload.as_bytes()) {
            Ok(()) => return Ok(cand),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("gravação: {e}")),
        }
    }
    Err("já existem muitos arquivos de chave de recuperação nesta pasta".into())
}

/// Importa uma chave de recuperação de arquivo e grava no Gerenciador de Credenciais.
pub fn import_recovery_key(path: &Path) -> Result<[u8; 32], String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("leitura: {e}"))?;
    let key = parse_recovery_key(&text)?;
    store_vault_key(&key)?;
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn aes_gcm_streaming_empty_single_and_multi_chunk() {
        let key = [0x42u8; 32];
        // 1) Arquivo vazio: autenticado mesmo com 0 bytes.
        let mut enc_empty = Vec::new();
        let n = encrypt_stream(&mut Cursor::new(b""), &mut enc_empty, &key, 128).unwrap();
        assert_eq!(n as usize, enc_empty.len());
        assert_eq!(&enc_empty[..8], &MAGIC);
        let mut dec_empty = Vec::new();
        let pn = decrypt_stream(&mut Cursor::new(&enc_empty), &mut dec_empty, &key).unwrap();
        assert_eq!(pn, 0);
        assert!(dec_empty.is_empty());

        // 2) Exatamente no limite do chunk (128 B) e multi-chunk (1000 B com chunks de 128 B).
        for size in [1usize, 127, 128, 129, 256, 1000] {
            let data: Vec<u8> = (0..size).map(|i| (i.wrapping_mul(31) ^ (i >> 3)) as u8).collect();
            let mut enc = Vec::new();
            encrypt_stream(&mut Cursor::new(&data), &mut enc, &key, 128).unwrap();
            assert_ne!(&enc[HEADER_LEN..], data.as_slice());
            let mut dec = Vec::new();
            let out_len = decrypt_stream(&mut Cursor::new(&enc), &mut dec, &key).unwrap();
            assert_eq!(out_len as usize, size);
            assert_eq!(dec, data);
        }
    }

    #[test]
    fn aes_gcm_detects_tamper_wrong_key_truncation_and_trailing_bytes() {
        let key = [0x11u8; 32];
        let wrong_key = [0x22u8; 32];
        let data: Vec<u8> = (0..500u32).map(|i| (i % 251) as u8).collect();
        let mut enc = Vec::new();
        encrypt_stream(&mut Cursor::new(&data), &mut enc, &key, 128).unwrap();

        // Chave errada falha autenticação.
        let mut out = Vec::new();
        assert!(decrypt_stream(&mut Cursor::new(&enc), &mut out, &wrong_key).is_err());

        // Bit invertido no ciphertext falha autenticação.
        let mut bad_ct = enc.clone();
        bad_ct[HEADER_LEN + FRAME_HDR_LEN + 10] ^= 0x01;
        assert!(decrypt_stream(&mut Cursor::new(&bad_ct), &mut Vec::new(), &key).is_err());

        // Bit invertido na tag GCM falha.
        let mut bad_tag = enc.clone();
        let last = bad_tag.len() - 1;
        bad_tag[last] ^= 0x80;
        assert!(decrypt_stream(&mut Cursor::new(&bad_tag), &mut Vec::new(), &key).is_err());

        // Truncamento no meio de um stream multi-bloco falha (flag FINAL ausente).
        let truncated = &enc[..HEADER_LEN + FRAME_HDR_LEN + 128 + TAG_LEN];
        assert!(decrypt_stream(&mut Cursor::new(truncated), &mut Vec::new(), &key).is_err());

        // Bytes extras após o bloco final falham.
        let mut extra = enc.clone();
        extra.push(0x99);
        assert!(decrypt_stream(&mut Cursor::new(&extra), &mut Vec::new(), &key).is_err());
    }

    #[test]
    fn pbkdf2_and_recovery_key_roundtrip() {
        let k1 = derive_key_pbkdf2(b"minha-senha-forte", b"sal-teste-123456", 1000).unwrap();
        let k2 = derive_key_pbkdf2(b"minha-senha-forte", b"sal-teste-123456", 1000).unwrap();
        let k3 = derive_key_pbkdf2(b"outra-senha-forte", b"sal-teste-123456", 1000).unwrap();
        assert_eq!(k1, k2);
        assert_ne!(k1, k3);

        let txt = format_recovery_key(&k1);
        assert_eq!(parse_recovery_key(&txt).unwrap(), k1);
        let tampered = txt.replace("check=", "check=0");
        assert!(parse_recovery_key(&tampered).is_err());
    }

    #[test]
    fn plain_size_inverse_and_random_access_chunk_decrypt() {
        let key = [0x7Au8; 32];
        let cs = 128usize;
        for &plain_len in &[0usize, 1, 63, 127, 128, 129, 255, 256, 257, 400] {
            let src: Vec<u8> = (0..plain_len).map(|i| (i * 19 + 7) as u8).collect();
            let mut enc = Vec::new();
            let written = encrypt_stream(&mut Cursor::new(&src), &mut enc, &key, cs).unwrap();
            assert_eq!(plain_size_from_cipher_size(written, cs), Some(plain_len as u64), "plain_len={plain_len}");

            let hdr = parse_header(&enc[..HEADER_LEN]).unwrap();
            let dec = ChunkDecryptor::new(&hdr, &key).unwrap();
            let mut out = Vec::new();
            let total_chunks = if plain_len == 0 { 1 } else { plain_len.div_ceil(cs) };
            // Descriptografa do último bloco ao primeiro (acesso aleatório fora de ordem).
            for idx in (0..total_chunks as u64).rev() {
                let off = dec.frame_wire_offset(idx) as usize;
                let end = (off + dec.max_frame_wire_len()).min(enc.len());
                let is_final = dec.decrypt_frame(idx, &enc[off..end], &mut out).unwrap();
                assert_eq!(is_final, idx + 1 == total_chunks as u64);
                let lo = idx as usize * cs;
                let hi = (lo + cs).min(plain_len);
                assert_eq!(out, &src[lo..hi]);
            }
        }
        assert_eq!(plain_size_from_cipher_size(HEADER_LEN as u64 + 10, cs), None);
    }

    #[test]
    fn sha256_file_matches_digest() {
        let dir = std::env::temp_dir().join(format!("prisma-sha-file-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("sample.bin");
        let payload: Vec<u8> = (0..10_000u32).map(|i| (i * 13 % 251) as u8).collect();
        std::fs::write(&p, &payload).unwrap();
        let got = sha256_file(&p).unwrap();
        let want = hex(&crate::sys::Sha::digest(&payload).unwrap());
        assert_eq!(got, want);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

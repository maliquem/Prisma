//! Parser puro em Rust de metadados BitTorrent (`.torrent` Bencode + `magnet:?`)
//! com cálculo nativo de info-hash SHA-1 via Windows CNG (`BCRYPT_SHA1_ALGORITHM`).

use std::collections::HashSet;
use std::path::Path;

use serde::{Deserialize, Serialize};
use windows::core::PCWSTR;
use windows::Win32::Security::Cryptography::{
    BCryptCloseAlgorithmProvider, BCryptCreateHash, BCryptDestroyHash, BCryptFinishHash,
    BCryptHashData, BCryptOpenAlgorithmProvider, BCRYPT_ALG_HANDLE, BCRYPT_HASH_HANDLE,
    BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS, BCRYPT_SHA1_ALGORITHM,
};

use super::http_engine::sanitize_filename;

const MAX_TORRENT_FILE_BYTES: u64 = 32 << 20;
const MAX_BENCODE_DEPTH: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct TorrentFileEntry {
    pub index: u32,
    pub path: String,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub struct TorrentMeta {
    /// Info-hash em hexadecimal minúsculo (40 chars para v1 SHA-1, ou 64 chars para v2 SHA-256).
    pub info_hash: String,
    pub is_v2: bool,
    pub name: String,
    pub total_bytes: u64,
    pub trackers: Vec<String>,
    pub files: Vec<TorrentFileEntry>,
}

struct AlgGuard(BCRYPT_ALG_HANDLE);

impl Drop for AlgGuard {
    fn drop(&mut self) {
        if !self.0 .0.is_null() {
            unsafe {
                let _ = BCryptCloseAlgorithmProvider(self.0, 0);
            }
        }
    }
}

struct HashGuard(BCRYPT_HASH_HANDLE);

impl Drop for HashGuard {
    fn drop(&mut self) {
        if !self.0 .0.is_null() {
            unsafe {
                let _ = BCryptDestroyHash(self.0);
            }
        }
    }
}

/// Calcula SHA-1 (20 bytes) via Windows CNG (`BCRYPT_SHA1_ALGORITHM`).
pub fn sha1_digest(data: &[u8]) -> Result<[u8; 20], String> {
    let mut alg = BCRYPT_ALG_HANDLE::default();
    unsafe {
        BCryptOpenAlgorithmProvider(
            &mut alg,
            BCRYPT_SHA1_ALGORITHM,
            PCWSTR::null(),
            BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS(0),
        )
        .ok()
        .map_err(|e| format!("CNG SHA-1 alg: {e}"))?;
    }
    let alg_guard = AlgGuard(alg);

    let mut hash = BCRYPT_HASH_HANDLE::default();
    unsafe {
        BCryptCreateHash(alg_guard.0, &mut hash, None, None, 0)
            .ok()
            .map_err(|e| format!("CNG SHA-1 create: {e}"))?;
    }
    let hash_guard = HashGuard(hash);

    if !data.is_empty() {
        unsafe {
            BCryptHashData(hash_guard.0, data, 0)
                .ok()
                .map_err(|e| format!("CNG SHA-1 update: {e}"))?;
        }
    }

    let mut out = [0u8; 20];
    unsafe {
        BCryptFinishHash(hash_guard.0, &mut out, 0)
            .ok()
            .map_err(|e| format!("CNG SHA-1 finish: {e}"))?;
    }
    Ok(out)
}

fn to_hex_lower(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// Decodifica Base32 (RFC 4648, case-insensitive, padding `=` opcional) em bytes brutos.
pub fn base32_decode(input: &str) -> Option<Vec<u8>> {
    let trimmed = input.trim();
    let s = trimmed.trim_end_matches('=');
    if s.is_empty() || s.contains('=') {
        return None;
    }
    let pad_len = trimmed.len() - s.len();
    if pad_len > 0 && trimmed.len() % 8 != 0 {
        return None;
    }
    if matches!(s.len() % 8, 1 | 3 | 6) {
        return None;
    }
    let mut out = Vec::with_capacity((s.len() * 5) / 8);
    let mut bit_buf: u32 = 0;
    let mut bit_len: u32 = 0;
    for b in s.bytes() {
        let val = match b {
            b'A'..=b'Z' => (b - b'A') as u32,
            b'a'..=b'z' => (b - b'a') as u32,
            b'2'..=b'7' => (b - b'2' + 26) as u32,
            _ => return None,
        };
        bit_buf = (bit_buf << 5) | val;
        bit_len += 5;
        if bit_len >= 8 {
            bit_len -= 8;
            out.push(((bit_buf >> bit_len) & 0xFF) as u8);
            bit_buf &= (1u32 << bit_len) - 1;
        }
    }
    if bit_len > 0 && (bit_buf & ((1u32 << bit_len) - 1)) != 0 {
        return None;
    }
    Some(out)
}

/// Decodifica 32 caracteres Base32 (RFC 4648) em 20 bytes (info-hash v1 de magnet).
pub fn base32_decode_20(input: &str) -> Option<[u8; 20]> {
    let raw = base32_decode(input)?;
    raw.try_into().ok()
}

#[derive(Debug)]
enum BVal<'a> {
    Int(i64),
    Bytes(&'a [u8]),
    List(Vec<BVal<'a>>),
    Dict(Vec<(&'a [u8], BVal<'a>, usize, usize)>),
}

impl<'a> BVal<'a> {
    fn as_int(&self) -> Option<i64> {
        match self {
            Self::Int(n) => Some(*n),
            _ => None,
        }
    }

    fn as_bytes(&self) -> Option<&'a [u8]> {
        match self {
            Self::Bytes(b) => Some(*b),
            _ => None,
        }
    }

    fn as_list(&self) -> Option<&[BVal<'a>]> {
        match self {
            Self::List(l) => Some(l),
            _ => None,
        }
    }

    fn as_dict(&self) -> Option<&[(&'a [u8], BVal<'a>, usize, usize)]> {
        match self {
            Self::Dict(d) => Some(d),
            _ => None,
        }
    }

    fn dict_get(&self, key: &[u8]) -> Option<&BVal<'a>> {
        self.as_dict()?
            .iter()
            .find(|(k, _, _, _)| *k == key)
            .map(|(_, v, _, _)| v)
    }

    fn dict_get_span(&self, key: &[u8]) -> Option<(&BVal<'a>, usize, usize)> {
        self.as_dict()?
            .iter()
            .find(|(k, _, _, _)| *k == key)
            .map(|(_, v, s, e)| (v, *s, *e))
    }
}

struct BDecoder<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> BDecoder<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn peek(&self) -> Option<u8> {
        self.data.get(self.pos).copied()
    }

    fn parse_val(&mut self, depth: usize) -> Result<BVal<'a>, String> {
        if depth > MAX_BENCODE_DEPTH {
            return Err("arquivo .torrent excedeu profundidade máxima de bencode".into());
        }
        let b = self.peek().ok_or_else(|| "fim inesperado no bencode".to_string())?;
        match b {
            b'i' => self.parse_int().map(BVal::Int),
            b'l' => self.parse_list(depth + 1).map(BVal::List),
            b'd' => self.parse_dict(depth + 1).map(BVal::Dict),
            b'0'..=b'9' => self.parse_bytes().map(BVal::Bytes),
            _ => Err(format!("byte bencode inválido 0x{b:02x} na posição {}", self.pos)),
        }
    }

    fn parse_int(&mut self) -> Result<i64, String> {
        self.pos += 1; // 'i'
        let start = self.pos;
        while self.pos < self.data.len() && self.data[self.pos] != b'e' {
            self.pos += 1;
        }
        if self.pos >= self.data.len() {
            return Err("inteiro bencode sem terminador 'e'".into());
        }
        let raw = std::str::from_utf8(&self.data[start..self.pos])
            .map_err(|_| "inteiro bencode não-UTF8".to_string())?;
        if raw.is_empty()
            || raw == "-0"
            || raw.starts_with('+')
            || (raw.len() > 1 && raw.starts_with('0'))
            || raw.starts_with("-0")
            || !raw.strip_prefix('-').unwrap_or(raw).bytes().all(|b| b.is_ascii_digit())
        {
            return Err(format!("inteiro bencode malformado: '{raw}'"));
        }
        let val = raw
            .parse::<i64>()
            .map_err(|_| format!("inteiro bencode fora do intervalo: '{raw}'"))?;
        self.pos += 1; // 'e'
        Ok(val)
    }

    fn parse_bytes(&mut self) -> Result<&'a [u8], String> {
        let start = self.pos;
        while self.pos < self.data.len() && self.data[self.pos] != b':' {
            self.pos += 1;
        }
        if self.pos >= self.data.len() {
            return Err("string bencode sem separador ':'".into());
        }
        let len_str = std::str::from_utf8(&self.data[start..self.pos])
            .map_err(|_| "tamanho de string bencode inválido".to_string())?;
        if len_str.is_empty()
            || !len_str.bytes().all(|b| b.is_ascii_digit())
            || (len_str.len() > 1 && len_str.starts_with('0'))
        {
            return Err(format!("tamanho bencode inválido: '{len_str}'"));
        }
        let len: usize = len_str
            .parse()
            .map_err(|_| format!("tamanho bencode inválido: '{len_str}'"))?;
        self.pos += 1; // ':'
        let end = self
            .pos
            .checked_add(len)
            .ok_or_else(|| "overflow de tamanho no bencode".to_string())?;
        if end > self.data.len() {
            return Err("string bencode truncada".into());
        }
        let slice = &self.data[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn parse_list(&mut self, depth: usize) -> Result<Vec<BVal<'a>>, String> {
        self.pos += 1; // 'l'
        let mut items = Vec::new();
        loop {
            let b = self.peek().ok_or_else(|| "lista bencode sem terminador 'e'".to_string())?;
            if b == b'e' {
                self.pos += 1;
                return Ok(items);
            }
            items.push(self.parse_val(depth)?);
        }
    }

    fn parse_dict(&mut self, depth: usize) -> Result<Vec<(&'a [u8], BVal<'a>, usize, usize)>, String> {
        self.pos += 1; // 'd'
        let mut entries = Vec::new();
        loop {
            let b = self.peek().ok_or_else(|| "dicionário bencode sem terminador 'e'".to_string())?;
            if b == b'e' {
                self.pos += 1;
                return Ok(entries);
            }
            let key = self.parse_bytes()?;
            let val_start = self.pos;
            let val = self.parse_val(depth)?;
            let val_end = self.pos;
            entries.push((key, val, val_start, val_end));
        }
    }
}

pub fn is_magnet_uri(s: &str) -> bool {
    let t = s.trim();
    t.get(..8)
        .is_some_and(|p| p.eq_ignore_ascii_case("magnet:?"))
}

pub fn is_torrent_path(s: &str) -> bool {
    let t = s.trim().trim_matches('"');
    let low = t.to_ascii_lowercase();
    if low.is_empty() || low.starts_with("http://") || low.starts_with("https://") || is_magnet_uri(t) {
        return false;
    }
    low.ends_with(".torrent")
}

fn push_unique(list: &mut Vec<String>, seen: &mut HashSet<String>, val: String) {
    let v = val.trim().to_string();
    if !v.is_empty() && seen.insert(v.clone()) {
        list.push(v);
    }
}

fn sha256_digest(data: &[u8]) -> Result<[u8; 32], String> {
    let sha = crate::sys::Sha::new().map_err(|e| format!("CNG SHA-256: {e}"))?;
    if !data.is_empty() {
        sha.add(data).map_err(|e| format!("CNG SHA-256 update: {e}"))?;
    }
    sha.finish().map_err(|e| format!("CNG SHA-256 finish: {e}"))
}

fn collect_v2_file_tree(
    node: &BVal<'_>,
    prefix: &mut Vec<String>,
    out: &mut Vec<TorrentFileEntry>,
    total: &mut u64,
) -> Result<(), String> {
    let Some(dict) = node.as_dict() else {
        return Ok(());
    };
    for (k, v, _, _) in dict {
        if k.is_empty() {
            if let Some(len) = v.dict_get(b"length").and_then(BVal::as_int).filter(|&n| n >= 0) {
                let sz = len as u64;
                let path = if prefix.is_empty() {
                    format!("file_{}", out.len())
                } else {
                    prefix.join("/")
                };
                *total = total.saturating_add(sz);
                out.push(TorrentFileEntry {
                    index: out.len() as u32,
                    path,
                    size: sz,
                });
            }
        } else {
            let seg = String::from_utf8_lossy(k).into_owned();
            if !seg.is_empty() && seg != "." && seg != ".." {
                prefix.push(seg);
                collect_v2_file_tree(v, prefix, out, total)?;
                prefix.pop();
            }
        }
    }
    Ok(())
}

/// Faz parse de um arquivo `.torrent` em memória (Bencode v1, v2 BEP 52 ou híbrido) e calcula o info-hash.
pub fn parse_torrent_bytes(raw: &[u8]) -> Result<TorrentMeta, String> {
    if raw.is_empty() {
        return Err("arquivo .torrent vazio".into());
    }
    let mut dec = BDecoder::new(raw);
    let root = dec.parse_val(0)?;
    if root.as_dict().is_none() {
        return Err("raiz do .torrent precisa ser um dicionário bencode".into());
    }

    let (info_val, info_start, info_end) = root
        .dict_get_span(b"info")
        .ok_or_else(|| ".torrent sem dicionário 'info'".to_string())?;
    if info_val.as_dict().is_none() {
        return Err("campo 'info' do .torrent não é dicionário".into());
    }
    let is_pure_v2 = info_val.dict_get(b"meta version").and_then(BVal::as_int) == Some(2)
        && info_val.dict_get(b"pieces").is_none()
        && info_val.dict_get(b"file tree").is_some();
    let info_hash = if is_pure_v2 {
        to_hex_lower(&sha256_digest(&raw[info_start..info_end])?)
    } else {
        to_hex_lower(&sha1_digest(&raw[info_start..info_end])?)
    };

    let name_bytes = info_val
        .dict_get(b"name.utf-8")
        .or_else(|| info_val.dict_get(b"name"))
        .and_then(BVal::as_bytes);
    let raw_name = name_bytes
        .map(|b| String::from_utf8_lossy(b).into_owned())
        .unwrap_or_else(|| format!("torrent-{}", &info_hash[..8]));
    let name = sanitize_filename(&raw_name, &format!("torrent-{}", &info_hash[..8]));

    let mut trackers = Vec::new();
    let mut seen_tr = HashSet::new();
    if let Some(ann) = root.dict_get(b"announce").and_then(BVal::as_bytes) {
        push_unique(&mut trackers, &mut seen_tr, String::from_utf8_lossy(ann).into_owned());
    }
    if let Some(tiers) = root.dict_get(b"announce-list").and_then(BVal::as_list) {
        for tier in tiers {
            if let Some(urls) = tier.as_list() {
                for u in urls {
                    if let Some(b) = u.as_bytes() {
                        push_unique(&mut trackers, &mut seen_tr, String::from_utf8_lossy(b).into_owned());
                    }
                }
            }
        }
    }

    let mut files = Vec::new();
    let mut total_bytes = 0u64;
    if let Some(file_list) = info_val.dict_get(b"files").and_then(BVal::as_list) {
        for (i, item) in file_list.iter().enumerate() {
            let len = item
                .dict_get(b"length")
                .and_then(BVal::as_int)
                .filter(|&n| n >= 0)
                .ok_or_else(|| format!("arquivo #{i} no .torrent sem campo 'length' válido"))?
                as u64;
            let parts = item
                .dict_get(b"path.utf-8")
                .or_else(|| item.dict_get(b"path"))
                .and_then(BVal::as_list)
                .ok_or_else(|| format!("arquivo #{i} no .torrent sem campo 'path'"))?;
            let rel: Vec<String> = parts
                .iter()
                .filter_map(BVal::as_bytes)
                .map(|b| String::from_utf8_lossy(b).into_owned())
                .filter(|s| !s.is_empty() && s != "." && s != "..")
                .collect();
            let path = if rel.is_empty() {
                format!("file_{i}")
            } else {
                rel.join("/")
            };
            total_bytes = total_bytes.saturating_add(len);
            files.push(TorrentFileEntry {
                index: i as u32,
                path,
                size: len,
            });
        }
    } else if let Some(len) = info_val
        .dict_get(b"length")
        .and_then(BVal::as_int)
        .filter(|&n| n >= 0)
    {
        total_bytes = len as u64;
        files.push(TorrentFileEntry {
            index: 0,
            path: name.clone(),
            size: total_bytes,
        });
    } else if let Some(ft) = info_val.dict_get(b"file tree") {
        let mut prefix = Vec::new();
        collect_v2_file_tree(ft, &mut prefix, &mut files, &mut total_bytes)?;
        if files.is_empty() {
            return Err(".torrent v2 sem arquivos em 'file tree'".into());
        }
    } else {
        return Err(".torrent sem 'length', lista 'files' nem 'file tree' em 'info'".into());
    }

    Ok(TorrentMeta {
        info_hash,
        is_v2: is_pure_v2,
        name,
        total_bytes,
        trackers,
        files,
    })
}

/// Lê e analisa um arquivo `.torrent` local do disco.
pub fn parse_torrent_file(path: &Path) -> Result<TorrentMeta, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("ler .torrent: {e}"))?;
    if !meta.is_file() {
        return Err("caminho .torrent não é um arquivo".into());
    }
    if meta.len() > MAX_TORRENT_FILE_BYTES {
        return Err("arquivo .torrent excede o limite de 32 MiB".into());
    }
    let raw = std::fs::read(path).map_err(|e| format!("ler .torrent: {e}"))?;
    parse_torrent_bytes(&raw)
}

fn decode_query_component(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Faz parse de uma URI `magnet:?...` (suporta `xt=urn:btih:` hex-40 e Base32-32, `xt=urn:btmh:1220...`, `dn=`, `xl=`, `tr=`).
pub fn parse_magnet_uri(uri: &str) -> Result<TorrentMeta, String> {
    let trimmed = uri.trim();
    if !is_magnet_uri(trimmed) {
        return Err("URI não começa com magnet:?".into());
    }
    let query = &trimmed[8..];
    let mut v1_hash: Option<String> = None;
    let mut v2_hash: Option<String> = None;
    let mut display_name: Option<String> = None;
    let mut total_bytes = 0u64;
    let mut trackers = Vec::new();
    let mut seen_tr = HashSet::new();

    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = match pair.split_once('=') {
            Some((k, v)) => (k.trim(), v.trim()),
            None => continue,
        };
        let kl = k.to_ascii_lowercase();
        let decoded = decode_query_component(v);
        if kl == "xt" || kl.starts_with("xt.") {
            let low = decoded.to_ascii_lowercase();
            if let Some(rest) = low.strip_prefix("urn:btih:") {
                let h = rest.trim();
                if h.len() == 40 && h.bytes().all(|b| b.is_ascii_hexdigit()) {
                    v1_hash = Some(h.to_string());
                } else if let Some(raw20) = base32_decode_20(h) {
                    v1_hash = Some(to_hex_lower(&raw20));
                } else {
                    return Err("info-hash btih inválido no link magnet".into());
                }
            } else if let Some(rest) = low.strip_prefix("urn:btmh:") {
                let h = rest.trim();
                if let Some(sha256_hex) = h.strip_prefix("1220") {
                    if sha256_hex.len() == 64 && sha256_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                        v2_hash = Some(sha256_hex.to_string());
                    } else {
                        return Err("info-hash btmh inválido no link magnet".into());
                    }
                } else {
                    return Err("multihash btmh não suportado (esperado 1220 + SHA-256)".into());
                }
            }
        } else if kl == "dn" {
            let clean = decoded.trim();
            if !clean.is_empty() {
                display_name = Some(sanitize_filename(clean, "torrent"));
            }
        } else if kl == "xl" {
            if let Ok(sz) = decoded.trim().parse::<u64>() {
                total_bytes = sz;
            }
        } else if kl == "tr" {
            push_unique(&mut trackers, &mut seen_tr, decoded);
        }
    }

    let (info_hash, is_v2) = match (v1_hash, v2_hash) {
        (Some(h1), _) => (h1, false),
        (None, Some(h2)) => (h2, true),
        (None, None) => return Err("link magnet sem xt=urn:btih:... ou xt=urn:btmh:...".into()),
    };

    let name = display_name.unwrap_or_else(|| format!("torrent-{}", &info_hash[..8]));
    Ok(TorrentMeta {
        info_hash,
        is_v2,
        name,
        total_bytes,
        trackers,
        files: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bencode_str(s: &[u8]) -> Vec<u8> {
        let mut v = format!("{}:", s.len()).into_bytes();
        v.extend_from_slice(s);
        v
    }

    fn build_single_file_torrent() -> Vec<u8> {
        let mut info = Vec::new();
        info.push(b'd');
        info.extend_from_slice(&bencode_str(b"length"));
        info.extend_from_slice(b"i1048576e");
        info.extend_from_slice(&bencode_str(b"name"));
        info.extend_from_slice(&bencode_str(b"ubuntu-24.04.iso"));
        info.extend_from_slice(&bencode_str(b"piece length"));
        info.extend_from_slice(b"i262144e");
        info.extend_from_slice(&bencode_str(b"pieces"));
        info.extend_from_slice(&bencode_str(&[0xAAu8; 20]));
        info.push(b'e');

        let mut root = Vec::new();
        root.push(b'd');
        root.extend_from_slice(&bencode_str(b"announce"));
        root.extend_from_slice(&bencode_str(b"udp://tracker.example.com:6969/announce"));
        root.extend_from_slice(&bencode_str(b"info"));
        root.extend_from_slice(&info);
        root.push(b'e');
        root
    }

    fn build_multi_file_torrent() -> Vec<u8> {
        let mut info = Vec::new();
        info.push(b'd');
        info.extend_from_slice(&bencode_str(b"files"));
        info.push(b'l');
        // File 0: docs/readme.txt (512 bytes)
        info.push(b'd');
        info.extend_from_slice(&bencode_str(b"length"));
        info.extend_from_slice(b"i512e");
        info.extend_from_slice(&bencode_str(b"path"));
        info.push(b'l');
        info.extend_from_slice(&bencode_str(b"docs"));
        info.extend_from_slice(&bencode_str(b"readme.txt"));
        info.push(b'e');
        info.push(b'e');
        // File 1: game.bin (4096 bytes)
        info.push(b'd');
        info.extend_from_slice(&bencode_str(b"length"));
        info.extend_from_slice(b"i4096e");
        info.extend_from_slice(&bencode_str(b"path"));
        info.push(b'l');
        info.extend_from_slice(&bencode_str(b"game.bin"));
        info.push(b'e');
        info.push(b'e');
        info.push(b'e'); // end files list
        info.extend_from_slice(&bencode_str(b"name"));
        info.extend_from_slice(&bencode_str(b"MeuPacote"));
        info.extend_from_slice(&bencode_str(b"piece length"));
        info.extend_from_slice(b"i16384e");
        info.extend_from_slice(&bencode_str(b"pieces"));
        info.extend_from_slice(&bencode_str(&[0x55u8; 20]));
        info.push(b'e');

        let mut root = Vec::new();
        root.push(b'd');
        root.extend_from_slice(&bencode_str(b"announce"));
        root.extend_from_slice(&bencode_str(b"http://t1.example/announce"));
        root.extend_from_slice(&bencode_str(b"announce-list"));
        root.push(b'l');
        root.push(b'l');
        root.extend_from_slice(&bencode_str(b"http://t1.example/announce"));
        root.extend_from_slice(&bencode_str(b"udp://t2.example:80/announce"));
        root.push(b'e');
        root.push(b'e');
        root.extend_from_slice(&bencode_str(b"info"));
        root.extend_from_slice(&info);
        root.push(b'e');
        root
    }

    #[test]
    fn sha1_cng_bate_vetor_rfc3174() {
        let dig = sha1_digest(b"abc").expect("sha1 CNG");
        assert_eq!(to_hex_lower(&dig), "a9993e364706816aba3e25717850c26c9cd0d89d");
        let empty = sha1_digest(b"").expect("sha1 empty");
        assert_eq!(to_hex_lower(&empty), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
    }

    #[test]
    fn parse_torrent_single_e_multi_file() {
        let raw_single = build_single_file_torrent();
        let meta = parse_torrent_bytes(&raw_single).expect("single-file .torrent");
        assert_eq!(meta.name, "ubuntu-24.04.iso");
        assert_eq!(meta.total_bytes, 1_048_576);
        assert_eq!(meta.info_hash.len(), 40);
        assert!(!meta.is_v2);
        assert_eq!(meta.trackers, vec!["udp://tracker.example.com:6969/announce"]);
        assert_eq!(meta.files.len(), 1);
        assert_eq!(meta.files[0].path, "ubuntu-24.04.iso");

        let raw_multi = build_multi_file_torrent();
        let meta2 = parse_torrent_bytes(&raw_multi).expect("multi-file .torrent");
        assert_eq!(meta2.name, "MeuPacote");
        assert_eq!(meta2.total_bytes, 4608);
        assert_eq!(meta2.info_hash.len(), 40);
        assert_eq!(meta2.trackers.len(), 2);
        assert_eq!(meta2.files.len(), 2);
        assert_eq!(meta2.files[0].path, "docs/readme.txt");
        assert_eq!(meta2.files[0].size, 512);
        assert_eq!(meta2.files[1].path, "game.bin");
        assert_eq!(meta2.files[1].size, 4096);
    }

    #[test]
    fn parse_magnet_hex_base32_e_v2() {
        let m_hex = "magnet:?xt=urn:btih:0123456789ABCDEF0123456789abcdef01234567&dn=Debian+12.iso&xl=650000000&tr=udp%3A%2F%2Ftracker.opentrackr.org%3A1337%2Fannounce";
        let meta = parse_magnet_uri(m_hex).expect("magnet hex");
        assert_eq!(meta.info_hash, "0123456789abcdef0123456789abcdef01234567");
        assert!(!meta.is_v2);
        assert_eq!(meta.name, "Debian 12.iso");
        assert_eq!(meta.total_bytes, 650_000_000);
        assert_eq!(meta.trackers, vec!["udp://tracker.opentrackr.org:1337/announce"]);

        // Vetores RFC 4648 Base32 ("foobar" -> "MZXW6YTBOI======") e case-insensitive sem padding.
        assert_eq!(base32_decode("MZXW6YTBOI======").as_deref(), Some(b"foobar".as_slice()));
        assert_eq!(base32_decode("mzxw6ytboi").as_deref(), Some(b"foobar".as_slice()));
        assert_eq!(base32_decode("MZXW6===").as_deref(), Some(b"foo".as_slice()));
        assert!(base32_decode("MZXW6YTBOI=").is_none());

        // SHA-1("abc") = a9993e364706816aba3e25717850c26c9cd0d89d -> RFC 4648 Base32 = VGMT4NSHA2AWVOR6EVYXQUGCNSONBWE5
        let m_b32 = "magnet:?xt=urn:btih:VGMT4NSHA2AWVOR6EVYXQUGCNSONBWE5&dn=Teste%20Base32";
        let meta_b32 = parse_magnet_uri(m_b32).expect("magnet base32");
        assert_eq!(meta_b32.info_hash, "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(meta_b32.name, "Teste Base32");

        // BitTorrent v2 multihash (1220 + 64 hex)
        let h2 = "a".repeat(64);
        let m_v2 = format!("magnet:?xt=urn:btmh:1220{h2}&dn=V2Archive.tar");
        let meta_v2 = parse_magnet_uri(&m_v2).expect("magnet v2");
        assert_eq!(meta_v2.info_hash, h2);
        assert!(meta_v2.is_v2);
        assert_eq!(meta_v2.name, "V2Archive.tar");

        // Rejeita magnet sem xt válido e texto UTF-8 multi-byte curto sem pânico.
        assert!(!is_magnet_uri("1234567é"));
        assert!(!is_torrent_path("HTTPS://example.com/file.torrent"));
        assert!(parse_magnet_uri("magnet:?dn=SemHash").is_err());
        assert!(parse_magnet_uri("https://example.com/file.bin").is_err());
    }
}

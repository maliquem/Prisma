//! Suporte a vídeo e streaming: parser/downloader paralelo de HLS (`.m3u8`) em Rust
//! e runner oculto sob demanda para `yt-dlp` / `ffmpeg` (YouTube e players protegidos).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use windows::core::{w, PCWSTR};
use windows::Win32::Security::Cryptography::{
    BCryptCloseAlgorithmProvider, BCryptDecrypt, BCryptDestroyKey, BCryptGenerateSymmetricKey,
    BCryptOpenAlgorithmProvider, BCryptSetProperty, CertCloseStore, CertEnumCertificatesInStore,
    CertOpenSystemStoreW, BCRYPT_AES_ALGORITHM, BCRYPT_ALG_HANDLE, BCRYPT_CHAINING_MODE,
    BCRYPT_FLAGS, BCRYPT_HANDLE, BCRYPT_KEY_HANDLE, BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS,
    CERT_CONTEXT, X509_ASN_ENCODING,
};

use crate::backup::http::RateLimiter;
use crate::downloads::http_engine::{
    fetch_bytes, parse_url, resolve_url, sanitize_filename, Session, MAX_CONNS,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MAX_PLAYLIST_BYTES: usize = 4 << 20;
const MAX_SEG_BYTES: usize = 64 << 20;
const HLS_MAX_READY_BYTES: usize = 64 << 20;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum VideoQuality {
    #[default]
    Best,
    P2160,
    P1440,
    P1080,
    P720,
    P480,
    P360,
    AudioOnly,
}

impl VideoQuality {
    pub const ALL: [Self; 8] = [
        Self::Best,
        Self::P2160,
        Self::P1440,
        Self::P1080,
        Self::P720,
        Self::P480,
        Self::P360,
        Self::AudioOnly,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Best => "Melhor vídeo",
            Self::P2160 => "2160p (4K)",
            Self::P1440 => "1440p",
            Self::P1080 => "1080p",
            Self::P720 => "720p",
            Self::P480 => "480p",
            Self::P360 => "360p",
            Self::AudioOnly => "Só áudio",
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::Best => "best",
            Self::P2160 => "2160",
            Self::P1440 => "1440",
            Self::P1080 => "1080",
            Self::P720 => "720",
            Self::P480 => "480",
            Self::P360 => "360",
            Self::AudioOnly => "audio",
        }
    }

    pub fn from_code(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "best" | "max" | "0" => Some(Self::Best),
            "2160" | "2160p" | "4k" => Some(Self::P2160),
            "1440" | "1440p" | "2k" => Some(Self::P1440),
            "1080" | "1080p" | "fhd" => Some(Self::P1080),
            "720" | "720p" | "hd" => Some(Self::P720),
            "480" | "480p" => Some(Self::P480),
            "360" | "360p" => Some(Self::P360),
            "audio" | "mp3" | "m4a" => Some(Self::AudioOnly),
            _ => None,
        }
    }

    pub fn max_height(self) -> Option<u32> {
        match self {
            Self::P2160 => Some(2160),
            Self::P1440 => Some(1440),
            Self::P1080 => Some(1080),
            Self::P720 => Some(720),
            Self::P480 => Some(480),
            Self::P360 => Some(360),
            Self::Best | Self::AudioOnly => None,
        }
    }

    pub fn ytdlp_format(self, has_ffmpeg: bool) -> String {
        if self == Self::AudioOnly {
            return if has_ffmpeg { "ba/b".into() } else { "ba[ext=m4a]/ba/b".into() };
        }
        if let Some(h) = self.max_height() {
            if has_ffmpeg {
                return format!("bv*[height<={h}]+ba/b[height<={h}]/b");
            }
            return format!("b[height<={h}][ext=mp4]/b[height<={h}]/b[ext=mp4]/b");
        }
        if has_ffmpeg {
            "bv*+ba/b".into()
        } else {
            "b[ext=mp4]/b".into()
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HlsKeyMethod {
    None,
    Aes128 { uri: String, iv: Option<[u8; 16]> },
    Unsupported(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HlsSegment {
    pub url: String,
    pub seq: u64,
    pub key: HlsKeyMethod,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HlsPlan {
    Master { best_url: String, has_separate_audio: bool },
    Media {
        init_url: Option<String>,
        init_key: HlsKeyMethod,
        first_media_seq: u64,
        segments: Vec<HlsSegment>,
        unsupported_crypto: bool,
        is_fmp4: bool,
    },
}

struct CngAlgGuard(BCRYPT_ALG_HANDLE);
unsafe impl Send for CngAlgGuard {}
unsafe impl Sync for CngAlgGuard {}

impl Drop for CngAlgGuard {
    fn drop(&mut self) {
        if !self.0 .0.is_null() {
            unsafe {
                let _ = BCryptCloseAlgorithmProvider(self.0, 0);
            }
        }
    }
}

struct CngKeyGuard(BCRYPT_KEY_HANDLE);

impl Drop for CngKeyGuard {
    fn drop(&mut self) {
        if !self.0 .0.is_null() {
            unsafe {
                let _ = BCryptDestroyKey(self.0);
            }
        }
    }
}

const CBC_MODE_W: [u16; 16] = [
    b'C' as u16, b'h' as u16, b'a' as u16, b'i' as u16, b'n' as u16, b'i' as u16, b'n' as u16,
    b'g' as u16, b'M' as u16, b'o' as u16, b'd' as u16, b'e' as u16, b'C' as u16, b'B' as u16,
    b'C' as u16, 0,
];

fn shared_aes_cbc_alg() -> Result<BCRYPT_ALG_HANDLE, String> {
    static ALG: std::sync::OnceLock<Result<CngAlgGuard, String>> = std::sync::OnceLock::new();
    match ALG.get_or_init(|| {
        let mut alg = BCRYPT_ALG_HANDLE::default();
        unsafe {
            BCryptOpenAlgorithmProvider(
                &mut alg,
                BCRYPT_AES_ALGORITHM,
                PCWSTR::null(),
                BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS(0),
            )
            .ok()
            .map_err(|e| format!("CNG AES: {e}"))?;
        }
        let guard = CngAlgGuard(alg);
        let mode_bytes = unsafe {
            std::slice::from_raw_parts(CBC_MODE_W.as_ptr() as *const u8, CBC_MODE_W.len() * 2)
        };
        unsafe {
            BCryptSetProperty(BCRYPT_HANDLE(guard.0 .0), BCRYPT_CHAINING_MODE, mode_bytes, 0)
                .ok()
                .map_err(|e| format!("CNG CBC: {e}"))?;
        }
        Ok(guard)
    }) {
        Ok(g) => Ok(g.0),
        Err(e) => Err(e.clone()),
    }
}

fn create_aes128_key(key: &[u8; 16]) -> Result<CngKeyGuard, String> {
    let alg = shared_aes_cbc_alg()?;
    let mut key_h = BCRYPT_KEY_HANDLE::default();
    unsafe {
        BCryptGenerateSymmetricKey(alg, &mut key_h, None, key, 0)
            .ok()
            .map_err(|e| format!("CNG chave AES-128: {e}"))?;
    }
    Ok(CngKeyGuard(key_h))
}

fn decrypt_aes128_cbc_with_handle(
    key_h: BCRYPT_KEY_HANDLE,
    iv: &[u8; 16],
    ciphertext: &[u8],
) -> Result<Vec<u8>, String> {
    if ciphertext.is_empty() || ciphertext.len() % 16 != 0 {
        return Err(format!(
            "segmento AES-128-CBC com tamanho inválido ({} bytes)",
            ciphertext.len()
        ));
    }
    let mut iv_buf = *iv;
    let mut plain = vec![0u8; ciphertext.len()];
    let mut wrote = 0u32;
    unsafe {
        BCryptDecrypt(
            key_h,
            Some(ciphertext),
            None,
            Some(&mut iv_buf),
            Some(&mut plain),
            &mut wrote,
            BCRYPT_FLAGS(0),
        )
        .ok()
        .map_err(|e| format!("CNG decrypt AES-128-CBC: {e}"))?;
    }
    if wrote as usize != ciphertext.len() {
        return Err("CNG decrypt AES-128-CBC retornou tamanho inesperado".into());
    }
    // Validação estrita do padding PKCS#7 (RFC 5652).
    let pad = *plain.last().ok_or("bloco decifrado vazio")? as usize;
    if pad == 0 || pad > 16 || pad > plain.len() {
        return Err("padding PKCS#7 inválido no segmento HLS AES-128".into());
    }
    let pad_start = plain.len() - pad;
    let mut bad = 0u8;
    for &b in &plain[pad_start..] {
        bad |= b ^ (pad as u8);
    }
    if bad != 0 {
        return Err("padding PKCS#7 corrompido no segmento HLS AES-128".into());
    }
    plain.truncate(pad_start);
    Ok(plain)
}

/// Decripta um segmento HLS `AES-128-CBC` nativamente via Windows CNG com validação estrita de PKCS#7.
#[cfg(test)]
pub fn decrypt_aes128_cbc(key: &[u8; 16], iv: &[u8; 16], ciphertext: &[u8]) -> Result<Vec<u8>, String> {
    if ciphertext.is_empty() || ciphertext.len() % 16 != 0 {
        return Err(format!(
            "segmento AES-128-CBC com tamanho inválido ({} bytes)",
            ciphertext.len()
        ));
    }
    let key_guard = create_aes128_key(key)?;
    decrypt_aes128_cbc_with_handle(key_guard.0, iv, ciphertext)
}

fn parse_hls_iv(raw: &str) -> Option<[u8; 16]> {
    let hex = raw
        .trim()
        .strip_prefix("0x")
        .or_else(|| raw.trim().strip_prefix("0X"))?;
    if hex.is_empty() || hex.len() > 32 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let padded = format!("{hex:0>32}");
    let mut out = [0u8; 16];
    for i in 0..16 {
        out[i] = u8::from_str_radix(&padded[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

/// Extrai atributo `KEY=VALUE` ou `KEY="VALUE"` respeitando vírgulas dentro de aspas e limites de chave.
fn parse_attr_val(attrs: &str, key: &str) -> Option<String> {
    let bytes = attrs.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t' || bytes[i] == b',') {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let k_start = i;
        while i < bytes.len() && bytes[i] != b'=' && bytes[i] != b',' {
            i += 1;
        }
        let k_name = attrs[k_start..i].trim();
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        i += 1; // '='
        while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
            i += 1;
        }
        let val = if i < bytes.len() && bytes[i] == b'"' {
            i += 1;
            let v_start = i;
            while i < bytes.len() && bytes[i] != b'"' {
                i += 1;
            }
            let v = &attrs[v_start..i];
            if i < bytes.len() {
                i += 1; // closing '"'
            }
            while i < bytes.len() && bytes[i] != b',' {
                i += 1;
            }
            v
        } else {
            let v_start = i;
            while i < bytes.len() && bytes[i] != b',' {
                i += 1;
            }
            attrs[v_start..i].trim()
        };
        if k_name == key {
            return Some(val.to_string());
        }
    }
    None
}

fn parse_attr_unquoted(attrs: &str, key: &str) -> Option<String> {
    parse_attr_val(attrs, key)
}

fn parse_ext_x_key(base_url: &str, attrs: &str) -> Result<HlsKeyMethod, String> {
    let method = parse_attr_unquoted(attrs, "METHOD").unwrap_or_default().to_ascii_uppercase();
    match method.as_str() {
        "" | "NONE" => Ok(HlsKeyMethod::None),
        "AES-128" => {
            if let Some(kf) = parse_attr_val(attrs, "KEYFORMAT") {
                if !kf.is_empty() && !kf.eq_ignore_ascii_case("identity") {
                    return Ok(HlsKeyMethod::Unsupported(format!("AES-128 ({kf})")));
                }
            }
            let raw_uri = parse_attr_str(attrs, "URI")
                .ok_or_else(|| "EXT-X-KEY AES-128 sem atributo URI".to_string())?;
            let uri = resolve_url(base_url, &raw_uri)?;
            let iv = match parse_attr_unquoted(attrs, "IV") {
                Some(raw_iv) => Some(
                    parse_hls_iv(&raw_iv)
                        .ok_or_else(|| format!("IV inválido em EXT-X-KEY: {raw_iv}"))?,
                ),
                None => None,
            };
            Ok(HlsKeyMethod::Aes128 { uri, iv })
        }
        other => Ok(HlsKeyMethod::Unsupported(other.to_string())),
    }
}

fn segment_iv(explicit: Option<[u8; 16]>, seq: u64) -> [u8; 16] {
    if let Some(iv) = explicit {
        return iv;
    }
    let mut out = [0u8; 16];
    out[8..16].copy_from_slice(&seq.to_be_bytes());
    out
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct HlsSidecar {
    playlist_url: String,
    is_fmp4: bool,
    #[serde(default)]
    first_media_seq: u64,
    written_segments: u64,
    written_bytes: u64,
}

/// Caminho do arquivo sidecar `.hls` que guarda o cursor de retomada de um stream HLS.
pub fn hls_sidecar_path(part_path: &Path) -> PathBuf {
    let mut os = part_path.as_os_str().to_os_string();
    os.push(".hls");
    PathBuf::from(os)
}

fn save_hls_sidecar(path: &Path, state: &HlsSidecar) {
    if let Ok(json) = serde_json::to_vec(state) {
        let _ = crate::config::write_safe(path, &json);
    }
}

fn load_hls_sidecar(path: &Path) -> Option<HlsSidecar> {
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

/// Faz parse de uma playlist `.m3u8` (Master ou Media) usando a melhor variante.
#[cfg(test)]
pub fn parse_m3u8(base_url: &str, text: &str) -> Result<HlsPlan, String> {
    parse_m3u8_with_quality(base_url, text, None)
}

/// Faz parse de uma playlist `.m3u8` respeitando um limite máximo de altura (`max_height`), se informado.
pub fn parse_m3u8_with_quality(base_url: &str, text: &str, max_height: Option<u32>) -> Result<HlsPlan, String> {
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    if !lines.first().is_some_and(|l| l.starts_with("#EXTM3U")) {
        return Err("manifesto M3U8 inválido".into());
    }

    if lines.iter().any(|l| l.starts_with("#EXT-X-STREAM-INF:")) {
        let has_separate_audio = lines
            .iter()
            .any(|l| l.starts_with("#EXT-X-MEDIA:") && l.contains("TYPE=AUDIO") && l.contains("URI="));
        let mut variants: Vec<(u64, Option<u32>, String)> = Vec::new();
        let mut i = 0;
        while i < lines.len() {
            if let Some(attrs) = lines[i].strip_prefix("#EXT-X-STREAM-INF:") {
                let bw = parse_attr_u64(attrs, "BANDWIDTH").unwrap_or(0);
                let height = parse_attr_height(attrs);
                let mut j = i + 1;
                while j < lines.len() && lines[j].starts_with('#') {
                    j += 1;
                }
                if j < lines.len() {
                    if let Ok(resolved) = resolve_url(base_url, lines[j]) {
                        variants.push((bw, height, resolved));
                    }
                }
                i = j;
            }
            i += 1;
        }
        let chosen = if let Some(cap) = max_height {
            variants
                .iter()
                .filter(|(_, h, _)| h.is_some_and(|v| v <= cap))
                .max_by_key(|(bw, h, _)| (h.unwrap_or(0), *bw))
                .or_else(|| variants.iter().min_by_key(|(bw, h, _)| (h.unwrap_or(u32::MAX), *bw)))
        } else {
            variants.iter().max_by_key(|(bw, _, _)| *bw)
        };
        return match chosen {
            Some((_, _, best_url)) => Ok(HlsPlan::Master { best_url: best_url.clone(), has_separate_audio }),
            None => Err("playlist master sem variantes válidas".into()),
        };
    }

    let mut init_url = None;
    let mut segments = Vec::new();
    let mut unsupported_crypto = false;
    let mut is_fmp4 = false;
    let mut media_seq = 0u64;
    let mut cur_key = HlsKeyMethod::None;

    let mut init_key = HlsKeyMethod::None;
    for (idx, line) in lines.iter().enumerate() {
        if let Some(rest) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            if let Ok(n) = rest.trim().parse::<u64>() {
                media_seq = n;
            }
        } else if line.starts_with("#EXT-X-BYTERANGE:") {
            unsupported_crypto = true;
        } else if let Some(rest) = line.strip_prefix("#EXT-X-KEY:") {
            let parsed = parse_ext_x_key(base_url, rest)?;
            if matches!(parsed, HlsKeyMethod::Unsupported(_)) {
                unsupported_crypto = true;
            }
            cur_key = parsed;
        } else if let Some(rest) = line.strip_prefix("#EXT-X-MAP:") {
            if parse_attr_val(rest, "BYTERANGE").is_some() {
                unsupported_crypto = true;
            }
            if let Some(uri) = parse_attr_str(rest, "URI") {
                init_url = Some(resolve_url(base_url, &uri)?);
                init_key = cur_key.clone();
                is_fmp4 = true;
            }
        } else if !line.starts_with('#') {
            let prev_extinf = idx > 0 && lines[idx - 1].starts_with("#EXTINF:");
            let prev_tag = idx > 0 && lines[idx - 1].starts_with('#');
            if prev_extinf || prev_tag {
                let u = resolve_url(base_url, line)?;
                if u.split('?').next().unwrap_or("").ends_with(".m4s") {
                    is_fmp4 = true;
                }
                let seq = media_seq + segments.len() as u64;
                segments.push(HlsSegment {
                    url: u,
                    seq,
                    key: cur_key.clone(),
                });
            }
        }
    }

    if segments.is_empty() {
        return Err("playlist M3U8 sem segmentos".into());
    }
    Ok(HlsPlan::Media {
        init_url,
        init_key,
        first_media_seq: media_seq,
        segments,
        unsupported_crypto,
        is_fmp4,
    })
}

fn parse_attr_u64(attrs: &str, key: &str) -> Option<u64> {
    parse_attr_val(attrs, key)?.parse::<u64>().ok()
}

fn parse_attr_height(attrs: &str) -> Option<u32> {
    let v = parse_attr_val(attrs, "RESOLUTION")?;
    let (_, h) = v.split_once('x')?;
    h.parse::<u32>().ok()
}

fn parse_attr_str(attrs: &str, key: &str) -> Option<String> {
    parse_attr_val(attrs, key)
}

pub fn is_hls_url(url: &str) -> bool {
    let path = parse_url(url).map(|p| p.path).unwrap_or_default();
    let clean = path.split('?').next().unwrap_or("").to_ascii_lowercase();
    clean.ends_with(".m3u8")
}

const IG_HOSTS: [&str; 2] = ["instagram.com", "instagr.am"];
const YT_HOSTS: [&str; 2] = ["youtube.com", "youtu.be"];

fn host_matches(host: &str, domains: &[&str]) -> bool {
    let h = host.to_ascii_lowercase();
    domains.iter().any(|d| h == *d || h.ends_with(&format!(".{d}")))
}

fn url_has_host(url: &str, domains: &[&str]) -> bool {
    parse_url(url).is_ok_and(|p| host_matches(&p.host, domains))
}

pub fn looks_like_video_page(url: &str) -> bool {
    let Ok(p) = parse_url(url) else { return false };
    let path = p.path.split('?').next().unwrap_or("").to_ascii_lowercase();
    if path.ends_with(".m3u8") {
        return false;
    }
    if path.ends_with(".mpd") {
        return true;
    }
    const HOSTS: [&str; 15] = [
        "youtube.com",
        "youtu.be",
        "twitch.tv",
        "vimeo.com",
        "dailymotion.com",
        "tiktok.com",
        "instagram.com",
        "instagr.am",
        "facebook.com",
        "fb.watch",
        "x.com",
        "twitter.com",
        "reddit.com",
        "kick.com",
        "bilibili.com",
    ];
    host_matches(&p.host, &HOSTS)
}

/// Procura `name` (`yt-dlp.exe` / `ffmpeg.exe`) na pasta `tools` do Prisma e depois no `PATH`.
pub fn find_tool(name: &str) -> Option<PathBuf> {
    let local = crate::config::data_dir().join("tools").join(name);
    if local.is_file() {
        return Some(local);
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

pub fn tools_dir() -> PathBuf {
    crate::config::data_dir().join("tools")
}

fn strip_m3u8_ext(name: &str) -> &str {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".m3u8") {
        &name[..name.len() - 5]
    } else if lower.ends_with(".m3u") {
        &name[..name.len() - 4]
    } else {
        name
    }
}

pub fn hls_output_name(url: &str, is_fmp4: bool) -> String {
    let p = parse_url(url).map(|x| x.path).unwrap_or_default();
    let raw = p.split('?').next().unwrap_or("").rsplit('/').next().unwrap_or("video");
    let stem = strip_m3u8_ext(raw);
    let ext = if is_fmp4 { "mp4" } else { "ts" };
    let clean = sanitize_filename(if stem.is_empty() { "video" } else { stem }, "video");
    ensure_ext(&clean, ext)
}

/// Baixa um stream HLS `.m3u8` em paralelo (até `conns` conexões), com decriptação nativa
/// `AES-128-CBC` via Windows CNG, orçamento limitado de 64 MiB em RAM e retomada via sidecar `.hls`.
/// Delega a `yt-dlp`/`ffmpeg` apenas quando há faixa de áudio separada ou DRM (`SAMPLE-AES`).
#[allow(clippy::too_many_arguments, dead_code)]
pub fn download_hls(
    session: &Arc<Session>,
    url: &str,
    headers: &[(String, String)],
    dest_dir: &Path,
    suggested_name: Option<&str>,
    conns: u32,
    quality: VideoQuality,
    convert_ts_mp4: bool,
    cancel: &AtomicBool,
    active_conns: &AtomicU32,
    done_bytes: &AtomicU64,
    total_bytes: &AtomicU64,
    limiter: &RateLimiter,
    on_title: &(dyn Fn(&str) + Sync),
) -> Result<PathBuf, String> {
    download_hls_with_part(
        session,
        url,
        headers,
        dest_dir,
        None,
        suggested_name,
        conns,
        quality,
        convert_ts_mp4,
        cancel,
        active_conns,
        done_bytes,
        total_bytes,
        limiter,
        on_title,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn download_hls_with_part(
    session: &Arc<Session>,
    url: &str,
    headers: &[(String, String)],
    dest_dir: &Path,
    resume_part: Option<&Path>,
    suggested_name: Option<&str>,
    conns: u32,
    quality: VideoQuality,
    convert_ts_mp4: bool,
    cancel: &AtomicBool,
    active_conns: &AtomicU32,
    done_bytes: &AtomicU64,
    total_bytes: &AtomicU64,
    limiter: &RateLimiter,
    on_title: &(dyn Fn(&str) + Sync),
) -> Result<PathBuf, String> {
    done_bytes.store(0, Relaxed);
    total_bytes.store(0, Relaxed);
    if quality == VideoQuality::AudioOnly {
        if let Some(yt) = find_tool("yt-dlp.exe") {
            return run_ytdlp_tool(&yt, url, headers, dest_dir, suggested_name, conns, quality, cancel, done_bytes, total_bytes, on_title);
        }
        return Err("áudio separado de HLS exige yt-dlp.exe instalado na aba Downloads".into());
    }
    let (mut cur_url, _, raw) = fetch_bytes(session, url, headers, MAX_PLAYLIST_BYTES)?;
    let mut text = String::from_utf8_lossy(&raw).into_owned();
    let mut plan = parse_m3u8_with_quality(&cur_url, &text, quality.max_height())?;

    if let HlsPlan::Master { best_url, has_separate_audio } = plan {
        if has_separate_audio {
            if let Some(yt) = find_tool("yt-dlp.exe") {
                return run_ytdlp_tool(&yt, url, headers, dest_dir, suggested_name, conns, quality, cancel, done_bytes, total_bytes, on_title);
            }
            if let Some(ff) = find_tool("ffmpeg.exe") {
                let out = unique_path(dest_dir, &hls_output_name(suggested_name.unwrap_or(url), true));
                return remux_url_with_ffmpeg(&ff, url, headers, &out, cancel);
            }
        }
        let (u2, _, r2) = fetch_bytes(session, &best_url, headers, MAX_PLAYLIST_BYTES)?;
        cur_url = u2;
        text = String::from_utf8_lossy(&r2).into_owned();
        plan = parse_m3u8_with_quality(&cur_url, &text, quality.max_height())?;
    }

    let HlsPlan::Media {
        init_url,
        init_key,
        first_media_seq,
        segments,
        unsupported_crypto,
        is_fmp4,
    } = plan
    else {
        return Err("playlist aninhada inesperada".into());
    };

    if unsupported_crypto {
        if let Some(yt) = find_tool("yt-dlp.exe") {
            return run_ytdlp_tool(&yt, url, headers, dest_dir, suggested_name, conns, quality, cancel, done_bytes, total_bytes, on_title);
        }
        if let Some(ff) = find_tool("ffmpeg.exe") {
            let out = unique_path(dest_dir, &hls_output_name(suggested_name.unwrap_or(url), true));
            return remux_url_with_ffmpeg(&ff, url, headers, &out, cancel);
        }
        return Err("stream HLS com DRM/SAMPLE-AES: instale yt-dlp.exe ou ffmpeg.exe na pasta de ferramentas".into());
    }

    std::fs::create_dir_all(dest_dir).map_err(|e| format!("criar pasta: {e}"))?;
    let base_name = suggested_name
        .map(|s| {
            let clean = strip_m3u8_ext(s.trim());
            sanitize_filename(if clean.is_empty() { "video" } else { clean }, "video")
        })
        .unwrap_or_else(|| hls_output_name(&cur_url, is_fmp4));
    let final_name = ensure_ext(&base_name, if is_fmp4 { "mp4" } else { "ts" });
    let part_path = match resume_part {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => unique_path(dest_dir, &format!("{final_name}.prisma-part")),
    };
    let sidecar_path = hls_sidecar_path(&part_path);

    let mut all_segs: Vec<HlsSegment> = Vec::with_capacity(segments.len() + 1);
    if let Some(init) = init_url {
        all_segs.push(HlsSegment {
            url: init,
            seq: first_media_seq,
            key: init_key,
        });
    }
    all_segs.extend(segments);

    let seg_count = all_segs.len() as u64;

    // Retomada via sidecar `.hls` se o arquivo parcial e a playlist (incluindo `first_media_seq`) forem compatíveis.
    let mut write_cursor = 0u64;
    let mut written_bytes = 0u64;
    let mut resumed = false;
    if let Some(sc) = load_hls_sidecar(&sidecar_path) {
        if sc.playlist_url == cur_url
            && sc.is_fmp4 == is_fmp4
            && sc.first_media_seq == first_media_seq
            && sc.written_segments <= seg_count
            && part_path.is_file()
        {
            if let Ok(meta) = std::fs::metadata(&part_path) {
                if meta.len() >= sc.written_bytes {
                    write_cursor = sc.written_segments;
                    written_bytes = sc.written_bytes;
                    resumed = true;
                }
            }
        }
    }

    let mut out_file = if resumed {
        let mut f = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&part_path)
            .map_err(|e| format!("reabrir arquivo HLS parcial: {e}"))?;
        f.set_len(written_bytes)
            .map_err(|e| format!("ajustar tamanho HLS parcial: {e}"))?;
        f.seek(SeekFrom::Start(written_bytes))
            .map_err(|e| format!("posicionar HLS parcial: {e}"))?;
        done_bytes.store(written_bytes, Relaxed);
        if write_cursor > 0 {
            let est = (written_bytes / write_cursor) * seg_count;
            total_bytes.store(est.max(written_bytes), Relaxed);
        }
        f
    } else {
        let _ = std::fs::remove_file(&sidecar_path);
        File::create(&part_path).map_err(|e| format!("criar arquivo: {e}"))?
    };

    let next_idx = AtomicU64::new(write_cursor);
    let write_cursor_atomic = AtomicU64::new(write_cursor);
    let ready: Mutex<BTreeMap<u64, Vec<u8>>> = Mutex::new(BTreeMap::new());
    let ready_bytes = AtomicUsize::new(0);
    let key_cache: Mutex<HashMap<String, [u8; 16]>> = Mutex::new(HashMap::new());
    let fatal: Mutex<Option<String>> = Mutex::new(None);
    let writer_err: Mutex<Option<String>> = Mutex::new(None);
    let stop_workers = AtomicBool::new(false);
    let remaining_segs = (seg_count - write_cursor) as usize;
    let workers = (conns.clamp(1, MAX_CONNS) as usize).min(remaining_segs.max(1));

    if write_cursor < seg_count {
        std::thread::scope(|s| {
            let mut handles = Vec::with_capacity(workers);
            for _ in 0..workers {
                let session = Arc::clone(session);
                let all_segs = &all_segs;
                let next_idx = &next_idx;
                let write_cursor_atomic = &write_cursor_atomic;
                let ready = &ready;
                let ready_bytes = &ready_bytes;
                let key_cache = &key_cache;
                let fatal = &fatal;
                let stop_workers = &stop_workers;
                handles.push(s.spawn(move || {
                    active_conns.fetch_add(1, Relaxed);
                    let mut cached_cng_key: Option<([u8; 16], CngKeyGuard)> = None;
                    loop {
                        if cancel.load(Relaxed) || stop_workers.load(Relaxed) || fatal.lock().unwrap().is_some() {
                            break;
                        }
                        let idx = next_idx.fetch_add(1, Relaxed);
                        if idx >= seg_count {
                            break;
                        }
                        // Limita o buffer em RAM a <= 64 MiB sem jamais travar o segmento esperado pelo cursor.
                        while ready_bytes.load(Relaxed) >= HLS_MAX_READY_BYTES
                            && idx > write_cursor_atomic.load(Relaxed)
                        {
                            if cancel.load(Relaxed) || stop_workers.load(Relaxed) || fatal.lock().unwrap().is_some() {
                                break;
                            }
                            std::thread::sleep(std::time::Duration::from_millis(15));
                        }
                        if cancel.load(Relaxed) || stop_workers.load(Relaxed) || fatal.lock().unwrap().is_some() {
                            break;
                        }
                        let seg = &all_segs[idx as usize];
                        let mut ok = None;
                        let mut last_e = String::new();
                        for attempt in 0..3 {
                            if cancel.load(Relaxed) || stop_workers.load(Relaxed) {
                                break;
                            }
                            match fetch_bytes(&session, &seg.url, headers, MAX_SEG_BYTES) {
                                Ok((_, _, raw_data)) => {
                                    if !limiter.acquire(raw_data.len() as u64, Some(cancel)) {
                                        last_e = "pausado".into();
                                        break;
                                    }
                                    let decrypted = match &seg.key {
                                        HlsKeyMethod::None => Ok(raw_data),
                                        HlsKeyMethod::Aes128 { uri, iv } => {
                                            let key_res = {
                                                let cached = key_cache.lock().unwrap().get(uri).copied();
                                                match cached {
                                                    Some(k) => Ok(k),
                                                    None => fetch_bytes(&session, uri, headers, 1024).and_then(|(_, _, kb)| {
                                                        if kb.len() != 16 {
                                                            return Err(format!(
                                                                "chave HLS AES-128 inválida ({} bytes)",
                                                                kb.len()
                                                            ));
                                                        }
                                                        let mut arr = [0u8; 16];
                                                        arr.copy_from_slice(&kb);
                                                        key_cache.lock().unwrap().insert(uri.clone(), arr);
                                                        Ok(arr)
                                                    }),
                                                }
                                            };
                                            match key_res {
                                                Ok(k) => {
                                                    let eff_iv = segment_iv(*iv, seg.seq);
                                                    let key_handle = if cached_cng_key.as_ref().is_some_and(|(ck, _)| *ck == k) {
                                                        Ok(cached_cng_key.as_ref().unwrap().1 .0)
                                                    } else {
                                                        create_aes128_key(&k).map(|g| {
                                                            let h = g.0;
                                                            cached_cng_key = Some((k, g));
                                                            h
                                                        })
                                                    };
                                                    key_handle.and_then(|kh| decrypt_aes128_cbc_with_handle(kh, &eff_iv, &raw_data))
                                                }
                                                Err(e) => Err(e),
                                            }
                                        }
                                        HlsKeyMethod::Unsupported(m) => {
                                            Err(format!("criptografia HLS não suportada: {m}"))
                                        }
                                    };
                                    match decrypted {
                                        Ok(data) => {
                                            ok = Some(data);
                                            break;
                                        }
                                        Err(e) => {
                                            let retryable = e.starts_with("rede (") || e.starts_with("HTTP 5") || e == "HTTP 429";
                                            last_e = e;
                                            if retryable {
                                                std::thread::sleep(std::time::Duration::from_millis(100 * (attempt + 1)));
                                                continue;
                                            }
                                            break;
                                        }
                                    }
                                }
                                Err(e) => {
                                    last_e = e;
                                    std::thread::sleep(std::time::Duration::from_millis(100 * (attempt + 1)));
                                }
                            }
                        }
                        if let Some(data) = ok {
                            let len = data.len();
                            let got = done_bytes.fetch_add(len as u64, Relaxed) + len as u64;
                            let est_total = (got / (idx + 1).max(1)) * seg_count;
                            total_bytes.store(est_total.max(got), Relaxed);
                            ready_bytes.fetch_add(len, Relaxed);
                            ready.lock().unwrap().insert(idx, data);
                        } else {
                            let mut f = fatal.lock().unwrap();
                            if f.is_none() {
                                *f = Some(if last_e.is_empty() { "pausado".into() } else { last_e });
                            }
                            break;
                        }
                    }
                    active_conns.fetch_sub(1, Relaxed);
                }));
            }

            // Thread principal drena segmentos contíguos em ordem e persiste o sidecar `.hls`.
            let mut last_sc_save = std::time::Instant::now();
            while write_cursor < seg_count {
                if cancel.load(Relaxed) || fatal.lock().unwrap().is_some() {
                    break;
                }
                let chunk = ready.lock().unwrap().remove(&write_cursor);
                if let Some(bytes) = chunk {
                    ready_bytes.fetch_sub(bytes.len(), Relaxed);
                    if let Err(e) = out_file.write_all(&bytes) {
                        *writer_err.lock().unwrap() = Some(format!("gravar: {e}"));
                        stop_workers.store(true, Relaxed);
                        break;
                    }
                    written_bytes += bytes.len() as u64;
                    write_cursor += 1;
                    write_cursor_atomic.store(write_cursor, Relaxed);
                    if last_sc_save.elapsed() >= std::time::Duration::from_millis(250) {
                        let _ = out_file.flush();
                        save_hls_sidecar(
                            &sidecar_path,
                            &HlsSidecar {
                                playlist_url: cur_url.clone(),
                                is_fmp4,
                                first_media_seq,
                                written_segments: write_cursor,
                                written_bytes,
                            },
                        );
                        last_sc_save = std::time::Instant::now();
                    }
                } else {
                    std::thread::sleep(std::time::Duration::from_millis(12));
                }
            }

            for h in handles {
                let _ = h.join();
            }
        });
    }

    let _ = out_file.flush();
    drop(out_file);
    let w_err = writer_err.into_inner().unwrap();
    if let Some(e) = w_err {
        if write_cursor > 0 {
            save_hls_sidecar(
                &sidecar_path,
                &HlsSidecar {
                    playlist_url: cur_url,
                    is_fmp4,
                    first_media_seq,
                    written_segments: write_cursor,
                    written_bytes,
                },
            );
            done_bytes.store(written_bytes, Relaxed);
        } else {
            let _ = std::fs::remove_file(&part_path);
            let _ = std::fs::remove_file(&sidecar_path);
        }
        return Err(e);
    }
    if cancel.load(Relaxed) {
        // Mantém `.prisma-part` e `.hls` intactos para retomada a partir de `write_cursor`!
        save_hls_sidecar(
            &sidecar_path,
            &HlsSidecar {
                playlist_url: cur_url,
                is_fmp4,
                first_media_seq,
                written_segments: write_cursor,
                written_bytes,
            },
        );
        done_bytes.store(written_bytes, Relaxed);
        return Err("pausado".into());
    }
    if let Some(e) = fatal.into_inner().unwrap() {
        if write_cursor > 0 {
            save_hls_sidecar(
                &sidecar_path,
                &HlsSidecar {
                    playlist_url: cur_url,
                    is_fmp4,
                    first_media_seq,
                    written_segments: write_cursor,
                    written_bytes,
                },
            );
            done_bytes.store(written_bytes, Relaxed);
        } else {
            let _ = std::fs::remove_file(&part_path);
            let _ = std::fs::remove_file(&sidecar_path);
        }
        return Err(e);
    }

    let _ = std::fs::remove_file(&sidecar_path);
    let final_path = unique_path(dest_dir, &final_name);
    std::fs::rename(&part_path, &final_path).map_err(|e| format!("finalizar arquivo: {e}"))?;

    // Se for .ts, a opção estiver ligada e ffmpeg estiver disponível, converte para .mp4 sincronizando áudio.
    if !is_fmp4 && convert_ts_mp4 {
        if let Some(ff) = find_tool("ffmpeg.exe") {
            match convert_ts_to_mp4(&ff, &final_path, cancel) {
                Ok(mp4_path) => return Ok(mp4_path),
                Err(e) if cancel.load(Relaxed) || e == "pausado" => return Err("pausado".into()),
                Err(_) => {}
            }
        }
    }

    Ok(final_path)
}

fn kill_process_tree(pid: u32) {
    let _ = Command::new("taskkill")
        .creation_flags(CREATE_NO_WINDOW)
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn wait_ffmpeg_cancelable(mut cmd: Command, out: &Path, cancel: &AtomicBool) -> Result<(), String> {
    let mut child = cmd.stdout(Stdio::null()).stderr(Stdio::null()).spawn().map_err(|e| format!("ffmpeg: {e}"))?;
    let pid = child.id();
    loop {
        if cancel.load(Relaxed) {
            kill_process_tree(pid);
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_file(out);
            return Err("pausado".into());
        }
        match child.try_wait() {
            Ok(Some(st)) if st.success() => return Ok(()),
            Ok(Some(st)) => {
                let _ = std::fs::remove_file(out);
                return Err(format!("ffmpeg falhou ({st})"));
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(120)),
            Err(e) => {
                let _ = std::fs::remove_file(out);
                return Err(format!("ffmpeg: {e}"));
            }
        }
    }
}

/// Converte um arquivo `.ts` (MPEG-TS) para `.mp4` mantendo vídeo original e reamostrando áudio para sincronização (PTS 0).
pub fn convert_ts_to_mp4(ff: &Path, ts_path: &Path, cancel: &AtomicBool) -> Result<PathBuf, String> {
    let dest_dir = ts_path.parent().unwrap_or_else(|| Path::new("."));
    let stem = ts_path.file_stem().and_then(|s| s.to_str()).unwrap_or("video");
    let mp4_path = unique_path(dest_dir, &format!("{stem}.mp4"));

    // Tentativa 1: copia vídeo sem recodificar e reamostra áudio corrigindo desvio de timestamp/PCR do `.ts`.
    let attempts: [&[&str]; 3] = [
        &[
            "-map", "0:v:0?", "-map", "0:a:0?",
            "-c:v", "copy",
            "-c:a", "aac", "-b:a", "192k", "-af", "aresample=async=1:first_pts=0",
            "-avoid_negative_ts", "make_zero", "-movflags", "+faststart", "-max_muxing_queue_size", "1024",
        ],
        // Tentativa 2: streams sem áudio ou codec AAC compatível direto em container MP4.
        &["-c", "copy", "-avoid_negative_ts", "make_zero", "-movflags", "+faststart"],
        // Tentativa 3: recodifica vídeo se o codec original do `.ts` (ex.: MPEG-2) não couber em MP4.
        &[
            "-c:v", "libx264", "-preset", "veryfast", "-crf", "19",
            "-c:a", "aac", "-b:a", "192k", "-af", "aresample=async=1:first_pts=0",
            "-avoid_negative_ts", "make_zero", "-movflags", "+faststart",
        ],
    ];

    let mut last_err = String::from("ffmpeg falhou");
    for extra in attempts {
        if cancel.load(Relaxed) {
            return Err("pausado".into());
        }
        let mut cmd = Command::new(ff);
        cmd.creation_flags(CREATE_NO_WINDOW).args(["-y", "-fflags", "+genpts", "-i"]).arg(ts_path).args(extra).arg(&mp4_path);
        match wait_ffmpeg_cancelable(cmd, &mp4_path, cancel) {
            Ok(()) if std::fs::metadata(&mp4_path).is_ok_and(|m| m.len() > 0) => {
                let _ = std::fs::remove_file(ts_path);
                return Ok(mp4_path);
            }
            Ok(()) => {
                let _ = std::fs::remove_file(&mp4_path);
            }
            Err(e) if e == "pausado" => return Err(e),
            Err(e) => last_err = e,
        }
    }
    Err(last_err)
}

/// Extrai faixa de áudio de um vídeo direto para `.mp3` e remove o arquivo de origem em caso de sucesso.
pub fn extract_audio_mp3(ff: &Path, input: &Path, cancel: &AtomicBool) -> Result<PathBuf, String> {
    let dest_dir = input.parent().unwrap_or_else(|| Path::new("."));
    let stem = input.file_stem().and_then(|s| s.to_str()).unwrap_or("audio");
    let mp3_path = unique_path(dest_dir, &format!("{stem}.mp3"));

    let mut cmd = Command::new(ff);
    cmd.creation_flags(CREATE_NO_WINDOW)
        .args(["-y", "-i"])
        .arg(input)
        .args(["-vn", "-c:a", "libmp3lame", "-b:a", "192k"])
        .arg(&mp3_path);
    wait_ffmpeg_cancelable(cmd, &mp3_path, cancel)?;
    if std::fs::metadata(&mp3_path).is_ok_and(|m| m.len() > 0) {
        let _ = std::fs::remove_file(input);
        return Ok(mp3_path);
    }
    let _ = std::fs::remove_file(&mp3_path);
    Err("ffmpeg não gerou áudio MP3".into())
}

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Verifica uma única vez por caminho se o `ffmpeg` é versão 7+ (suporta `-/headers <arquivo>`,
/// mantendo `Cookie` e `Authorization` fora da linha de comando do processo).
fn ffmpeg_supports_opt_file(ff: &Path) -> bool {
    static CACHE: std::sync::OnceLock<Mutex<std::collections::HashMap<PathBuf, bool>>> = std::sync::OnceLock::new();
    let map = CACHE.get_or_init(|| Mutex::new(std::collections::HashMap::new()));
    if let Some(&ok) = map.lock().unwrap_or_else(|e| e.into_inner()).get(ff) {
        return ok;
    }
    let ok = Command::new(ff)
        .creation_flags(CREATE_NO_WINDOW)
        .arg("-version")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()
        .and_then(|o| {
            let first = String::from_utf8_lossy(&o.stdout).lines().next()?.to_string();
            let ver = first.strip_prefix("ffmpeg version ")?.trim_start_matches(['n', 'N', 'v']);
            let major_str: String = ver.chars().take_while(|c| c.is_ascii_digit()).collect();
            major_str.parse::<u32>().ok().map(|m| m >= 7)
        })
        .unwrap_or(false);
    map.lock().unwrap_or_else(|e| e.into_inner()).insert(ff.to_path_buf(), ok);
    ok
}

/// Formata cabeçalhos HTTP para arquivo `--config-locations` do `yt-dlp` (sem expor Cookies em `argv`).
fn format_ytdlp_config_headers(headers: &[(String, String)]) -> String {
    let mut out = String::new();
    for (k, v) in headers {
        let kc: String = k.chars().filter(|&c| c != '\r' && c != '\n' && c != ':').collect();
        let vc: String = v.chars().filter(|&c| c != '\r' && c != '\n').collect();
        let kt = kc.trim();
        let vt = vc.trim();
        if !kt.is_empty()
            && !vt.is_empty()
            && !kt.eq_ignore_ascii_case("host")
            && !kt.eq_ignore_ascii_case("content-length")
        {
            let ek = kt.replace('\\', "\\\\").replace('"', "\\\"");
            let ev = vt.replace('\\', "\\\\").replace('"', "\\\"");
            out.push_str(&format!("--add-header \"{ek}: {ev}\"\n"));
        }
    }
    out
}

fn remux_url_with_ffmpeg(
    ff: &Path,
    url: &str,
    headers: &[(String, String)],
    out: &Path,
    cancel: &AtomicBool,
) -> Result<PathBuf, String> {
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err("URL inválida para ffmpeg (esperado http:// ou https://)".into());
    }
    let mut cmd = Command::new(ff);
    cmd.creation_flags(CREATE_NO_WINDOW)
        .args(["-y", "-protocol_whitelist", "http,https,tcp,tls,crypto"]);
    let mut _hdr_guard: Option<TempFileGuard> = None;
    if !headers.is_empty() {
        let mut h = String::new();
        for (k, v) in headers {
            let kc: String = k.chars().filter(|&c| c != '\r' && c != '\n' && c != ':').collect();
            let vc: String = v.chars().filter(|&c| c != '\r' && c != '\n').collect();
            if !kc.trim().is_empty() && !vc.trim().is_empty() {
                h.push_str(&format!("{}: {}\r\n", kc.trim(), vc.trim()));
            }
        }
        if !h.is_empty() {
            let parent = out.parent().unwrap_or_else(|| Path::new("."));
            let hdr_path = parent.join(format!(
                ".prisma-ffhdr-{}-{}.tmp",
                std::process::id(),
                YTDLP_WORK_SEQ.fetch_add(1, Relaxed)
            ));
            if ffmpeg_supports_opt_file(ff) && std::fs::write(&hdr_path, h.as_bytes()).is_ok() {
                cmd.arg("-/headers").arg(&hdr_path);
                _hdr_guard = Some(TempFileGuard(hdr_path));
            } else {
                cmd.args(["-headers", &h]);
            }
        }
    }
    cmd.args(["-i", url, "-c", "copy", "-movflags", "+faststart"]).arg(out);
    wait_ffmpeg_cancelable(cmd, out, cancel)?;
    Ok(out.to_path_buf())
}

pub fn is_youtube_url(url: &str) -> bool {
    url_has_host(url, &YT_HOSTS)
}

fn cookie_domain_for_url(url: &str) -> Option<(String, bool, bool)> {
    let p = parse_url(url).ok()?;
    let host: String = p
        .host
        .trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|&c| !matches!(c, '\r' | '\n' | '\t' | '\0'))
        .collect();
    if host.is_empty() {
        return None;
    }
    if host == "localhost" || host.parse::<std::net::IpAddr>().is_ok() {
        return Some((host, false, p.secure));
    }
    let base = host
        .strip_prefix("www.")
        .or_else(|| host.strip_prefix("m."))
        .or_else(|| host.strip_prefix("mobile."))
        .filter(|rest| rest.contains('.'))
        .unwrap_or(&host);
    Some((format!(".{base}"), true, p.secure))
}

/// Converte cabeçalhos `Cookie` em arquivo Netscape (`--cookies`) para que subdomínios
/// de API (ex.: `i.instagram.com`) e tokens CSRF funcionem no `yt-dlp`.
fn format_ytdlp_netscape_cookies(url: &str, headers: &[(String, String)]) -> Option<String> {
    let (domain, include_subdomains, secure) = cookie_domain_for_url(url)?;
    let flag = if include_subdomains { "TRUE" } else { "FALSE" };
    let sec = if secure { "TRUE" } else { "FALSE" };
    let mut rows = String::new();
    for (k, v) in headers {
        if !k.trim().eq_ignore_ascii_case("cookie") {
            continue;
        }
        for part in v.split(';') {
            let Some((raw_n, raw_v)) = part.trim().split_once('=') else { continue };
            let name: String = raw_n
                .trim()
                .chars()
                .filter(|&c| !matches!(c, '\r' | '\n' | '\t' | '\0'))
                .collect();
            let val: String = raw_v
                .trim()
                .chars()
                .filter(|&c| !matches!(c, '\r' | '\n' | '\t' | '\0'))
                .collect();
            if name.is_empty() {
                continue;
            }
            rows.push_str(&format!("{domain}\t{flag}\t/\t{sec}\t0\t{name}\t{val}\n"));
        }
    }
    (!rows.is_empty()).then(|| format!("# Netscape HTTP Cookie File\n{rows}"))
}

fn prepare_ytdlp_headers(url: &str, headers: &[(String, String)]) -> Vec<(String, String)> {
    let is_ig = url_has_host(url, &IG_HOSTS);
    headers
        .iter()
        .filter(|(k, _)| {
            let kt = k.trim();
            !kt.eq_ignore_ascii_case("cookie") && !(is_ig && kt.eq_ignore_ascii_case("user-agent"))
        })
        .cloned()
        .collect()
}

fn is_auth_or_block_error(err: &str) -> bool {
    let low = err.to_ascii_lowercase();
    [
        "http error 401",
        "http 401",
        "http error 403",
        "http 403",
        "unauthorized",
        "forbidden",
        "login",
        "cookie",
        "<!doctype",
        "expecting value",
    ]
    .iter()
    .any(|needle| low.contains(needle))
}

fn can_retry_without_cookies(url: &str, has_cookies: bool, err: &str) -> bool {
    has_cookies && !is_youtube_url(url) && is_auth_or_block_error(err)
}

fn format_ytdlp_error(url: &str, err: String) -> String {
    if url_has_host(url, &IG_HOSTS) && is_auth_or_block_error(&err) {
        format!(
            "Instagram recusou acesso ao vídeo ({err}). Se for privado ou exigir login, acesse logado no navegador e baixe pela extensão."
        )
    } else {
        err
    }
}

static YTDLP_WORK_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDirGuard(PathBuf);
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Debug, PartialEq)]
enum YtdlpLine<'a> {
    Title(&'a str),
    Out(&'a str),
    Progress(f64, u64),
}

fn parse_ytdlp_line(line: &str) -> Option<YtdlpLine<'_>> {
    let trimmed = line.trim();
    if let Some(t) = trimmed.strip_prefix("PRISMA_TITLE:") {
        let t = t.trim();
        return (!t.is_empty()).then_some(YtdlpLine::Title(t));
    }
    if let Some(p) = trimmed.strip_prefix("PRISMA_OUT:") {
        let p = p.trim();
        return (!p.is_empty()).then_some(YtdlpLine::Out(p));
    }
    if let Some(p) = trimmed.strip_prefix("[download] ").and_then(|s| s.strip_suffix(" has already been downloaded")) {
        let p = p.trim();
        if !p.is_empty() && !p.eq_ignore_ascii_case("The file") {
            return Some(YtdlpLine::Out(p));
        }
    }
    parse_ytdlp_progress(trimmed).map(|(pct, tot)| YtdlpLine::Progress(pct, tot))
}

fn useful_suggested_stem(name: Option<&str>) -> Option<String> {
    let raw = strip_m3u8_ext(name?.trim());
    let clean = sanitize_filename(raw, "");
    let low = clean.to_ascii_lowercase();
    if clean.is_empty() || matches!(low.as_str(), "video" | "master" | "index" | "playlist" | "download.bin") {
        None
    } else {
        Some(clean)
    }
}

/// Executa `yt-dlp.exe` em pasta temporária exclusiva por job, com UTF-8, `--no-mtime` e cancelamento seguro.
#[allow(clippy::too_many_arguments)]
pub fn run_ytdlp_tool(
    yt: &Path,
    url: &str,
    headers: &[(String, String)],
    dest_dir: &Path,
    suggested_name: Option<&str>,
    conns: u32,
    quality: VideoQuality,
    cancel: &AtomicBool,
    done_bytes: &AtomicU64,
    total_bytes: &AtomicU64,
    on_title: &(dyn Fn(&str) + Sync),
) -> Result<PathBuf, String> {
    let has_cookies = !is_youtube_url(url) && format_ytdlp_netscape_cookies(url, headers).is_some();
    let res = run_ytdlp_once(
        yt,
        url,
        headers,
        dest_dir,
        suggested_name,
        conns,
        quality,
        cancel,
        done_bytes,
        total_bytes,
        on_title,
    );
    match res {
        Ok(p) => Ok(p),
        Err(err) if !cancel.load(Relaxed) && can_retry_without_cookies(url, has_cookies, &err) => {
            // Se cookies do navegador estiverem expirados ou rejeitados pela API
            // (comum no Instagram com HTTP 401), tenta novamente em sessão anônima limpa.
            let retry_hdrs = prepare_ytdlp_headers(url, headers);
            run_ytdlp_once(
                yt,
                url,
                &retry_hdrs,
                dest_dir,
                suggested_name,
                conns,
                quality,
                cancel,
                done_bytes,
                total_bytes,
                on_title,
            )
            .map_err(|err2| format_ytdlp_error(url, err2))
        }
        Err(err) => Err(format_ytdlp_error(url, err)),
    }
}

#[allow(clippy::too_many_arguments)]
fn run_ytdlp_once(
    yt: &Path,
    url: &str,
    headers: &[(String, String)],
    dest_dir: &Path,
    suggested_name: Option<&str>,
    conns: u32,
    quality: VideoQuality,
    cancel: &AtomicBool,
    done_bytes: &AtomicU64,
    total_bytes: &AtomicU64,
    on_title: &(dyn Fn(&str) + Sync),
) -> Result<PathBuf, String> {
    done_bytes.store(0, Relaxed);
    total_bytes.store(0, Relaxed);
    std::fs::create_dir_all(dest_dir).map_err(|e| format!("criar pasta: {e}"))?;
    let work_dir = dest_dir.join(format!(
        ".prisma-ytdlp-{}-{}",
        std::process::id(),
        YTDLP_WORK_SEQ.fetch_add(1, Relaxed)
    ));
    std::fs::create_dir_all(&work_dir).map_err(|e| format!("criar pasta temporária: {e}"))?;
    let _guard = TempDirGuard(work_dir.clone());

    let mut cmd = Command::new(yt);
    cmd.creation_flags(CREATE_NO_WINDOW)
        .env("PYTHONUTF8", "1")
        .env("PYTHONIOENCODING", "utf-8");
    let conns_s = conns.clamp(1, MAX_CONNS).to_string();
    let ff = find_tool("ffmpeg.exe");
    let fmt = quality.ytdlp_format(ff.is_some());
    let out_tmpl = if let Some(stem) = useful_suggested_stem(suggested_name) {
        format!("{stem}.%(ext)s")
    } else {
        "%(title).120s [%(id)s].%(ext)s".into()
    };

    cmd.args([
        "--no-playlist",
        "--no-quiet",
        "--no-mtime",
        "--encoding",
        "utf-8",
        "--newline",
        "--progress",
        "-f",
        &fmt,
        "--concurrent-fragments",
        &conns_s,
        "-P",
    ])
    .arg(&work_dir)
    .args(["-o", &out_tmpl]);

    if let Some(ref ff_path) = ff {
        if quality == VideoQuality::AudioOnly {
            cmd.args(["-x", "--audio-format", "mp3"]);
        } else {
            cmd.args(["--merge-output-format", "mp4"]);
        }
        if let Some(dir) = ff_path.parent() {
            cmd.arg("--ffmpeg-location").arg(dir);
        }
    }
    if let Some(node) = find_tool("node.exe") {
        cmd.arg("--js-runtimes").arg(format!("node:{}", node.display()));
    } else if let Some(deno) = find_tool("deno.exe") {
        cmd.arg("--js-runtimes").arg(format!("deno:{}", deno.display()));
    }
    configure_ytdlp_windows_ca(&mut cmd);
    // No YouTube, repassar User-Agent/Cookie do navegador quebra os clientes internos do yt-dlp.
    // Fora dele, grava cookies no formato Netscape (`--cookies`) e demais cabeçalhos em arquivo
    // temporário dentro de `work_dir` para não expor `Cookie` em `argv`.
    let mut hdr_cfg_guard: Option<TempFileGuard> = None;
    let mut cookie_cfg_guard: Option<TempFileGuard> = None;
    if !is_youtube_url(url) {
        if let Some(cookies_txt) = format_ytdlp_netscape_cookies(url, headers) {
            let ck_path = work_dir.join(".prisma-cookies.txt");
            std::fs::write(&ck_path, cookies_txt.as_bytes())
                .map_err(|e| format!("gravar cookies temporários: {e}"))?;
            cmd.arg("--cookies").arg(&ck_path);
            cookie_cfg_guard = Some(TempFileGuard(ck_path));
        }
        let filtered_hdrs = prepare_ytdlp_headers(url, headers);
        let cfg_text = format_ytdlp_config_headers(&filtered_hdrs);
        if !cfg_text.is_empty() {
            let cfg_path = work_dir.join(".prisma-headers.tmp");
            std::fs::write(&cfg_path, cfg_text.as_bytes())
                .map_err(|e| format!("gravar cabeçalhos temporários: {e}"))?;
            cmd.arg("--ignore-config").arg("--config-locations").arg(&cfg_path);
            hdr_cfg_guard = Some(TempFileGuard(cfg_path));
        } else {
            cmd.arg("--ignore-config");
        }
    } else {
        cmd.arg("--ignore-config");
    }
    cmd.args([
        "--print",
        "before_dl:PRISMA_TITLE:%(title).120s",
        "--print",
        "after_move:PRISMA_OUT:%(filepath)s",
        "--",
        url,
    ]);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

    let mut child = cmd.spawn().map_err(|e| format!("iniciar yt-dlp: {e}"))?;
    let pid = child.id();
    let stdout = child.stdout.take().ok_or("stdout indisponível")?;
    let stderr = child.stderr.take();

    let watch_done = AtomicBool::new(false);
    let err_tail = Mutex::new(String::new());
    let mut final_file: Option<PathBuf> = None;

    let status = std::thread::scope(|s| {
        s.spawn(|| {
            while !watch_done.load(Relaxed) {
                if cancel.load(Relaxed) {
                    kill_process_tree(pid);
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        });
        if let Some(se) = stderr {
            s.spawn(|| {
                read_lossy_lines(se, |l| {
                    let t = l.trim();
                    if !t.is_empty() {
                        *err_tail.lock().unwrap() = t.to_string();
                    }
                    true
                });
            });
        }

        read_lossy_lines(stdout, |line| {
            if cancel.load(Relaxed) {
                kill_process_tree(pid);
                let _ = child.kill();
                return false;
            }
            match parse_ytdlp_line(line) {
                Some(YtdlpLine::Title(title)) => {
                    on_title(&sanitize_filename(title, "video"));
                }
                Some(YtdlpLine::Out(p)) => {
                    final_file = Some(PathBuf::from(p));
                }
                Some(YtdlpLine::Progress(pct, tot)) if tot > 0 => {
                    let got = ((pct / 100.0) * tot as f64) as u64;
                    done_bytes.store(got, Relaxed);
                    total_bytes.fetch_max(tot, Relaxed);
                }
                _ => {}
            }
            true
        });

        let wait_res = child.wait();
        watch_done.store(true, Relaxed);
        wait_res.map_err(|e| format!("yt-dlp: {e}"))
    })?;
    drop(hdr_cfg_guard);
    drop(cookie_cfg_guard);

    if cancel.load(Relaxed) {
        return Err("pausado".into());
    }
    if !status.success() {
        let detail = err_tail.lock().unwrap().clone();
        return Err(if detail.is_empty() { format!("yt-dlp falhou ({status})") } else { detail });
    }

    let src = final_file
        .filter(|p| !p.to_string_lossy().contains('\u{FFFD}') && p.is_file())
        .or_else(|| find_single_output_file(&work_dir))
        .ok_or_else(|| "arquivo final do yt-dlp não encontrado".to_string())?;
    let fname = src
        .file_name()
        .map(|s| sanitize_filename(&s.to_string_lossy(), "video.mp4"))
        .unwrap_or_else(|| "video.mp4".into());
    let dst = unique_path(dest_dir, &fname);
    std::fs::rename(&src, &dst).map_err(|e| format!("mover vídeo concluído: {e}"))?;
    Ok(dst)
}

fn read_lossy_lines<R: Read>(r: R, mut on_line: impl FnMut(&str) -> bool) {
    let mut reader = BufReader::new(r);
    let mut buf = Vec::with_capacity(256);
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                let text = String::from_utf8_lossy(&buf);
                if !on_line(text.trim_end_matches(['\r', '\n'])) {
                    break;
                }
            }
        }
    }
}

fn find_single_output_file(dir: &Path) -> Option<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.file_name().is_some_and(|s| {
                    let n = s.to_string_lossy();
                    !n.starts_with(".prisma-")
                        && !n.ends_with(".part")
                        && !n.ends_with(".ytdl")
                        && !n.ends_with(".tmp")
                })
        })
        .collect();
    files.sort_by_key(|p| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0));
    files.pop()
}

/// Analisa linhas como `[download]  42.3% of   120.50MiB at    8.10MiB/s ETA 00:08`.
pub fn parse_ytdlp_progress(line: &str) -> Option<(f64, u64)> {
    let rest = line.trim().strip_prefix("[download]")?.trim();
    let pct_pos = rest.find('%')?;
    let pct: f64 = rest[..pct_pos].trim().parse().ok()?;
    let after_of = rest.split(" of ").nth(1)?.trim().trim_start_matches('~').trim();
    let size_tok = after_of.split_whitespace().next()?.trim_start_matches('~');
    let tot = parse_human_bytes(size_tok)?;
    Some((pct.clamp(0.0, 100.0), tot))
}

fn parse_human_bytes(s: &str) -> Option<u64> {
    let idx = s.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(s.len());
    let num: f64 = s[..idx].parse().ok()?;
    let unit = s[idx..].trim();
    let mult = match unit {
        "B" | "" => 1.0,
        "KiB" => 1024.0,
        "MiB" => 1024.0 * 1024.0,
        "GiB" => 1024.0 * 1024.0 * 1024.0,
        "KB" | "kB" => 1000.0,
        "MB" => 1_000_000.0,
        "GB" => 1_000_000_000.0,
        _ => return None,
    };
    Some((num * mult) as u64)
}

pub fn ensure_ext(name: &str, ext: &str) -> String {
    if name.to_ascii_lowercase().ends_with(&format!(".{ext}")) {
        name.to_string()
    } else {
        format!("{name}.{ext}")
    }
}

pub fn unique_path(dir: &Path, filename: &str) -> PathBuf {
    let p = dir.join(filename);
    if !p.exists() {
        return p;
    }
    let stem = Path::new(filename).file_stem().and_then(|s| s.to_str()).unwrap_or("arquivo");
    let ext = Path::new(filename).extension().and_then(|s| s.to_str());
    for i in 1..1000 {
        let cand = match ext {
            Some(e) => format!("{stem} ({i}).{e}"),
            None => format!("{stem} ({i})"),
        };
        let cp = dir.join(cand);
        if !cp.exists() {
            return cp;
        }
    }
    dir.join(format!("{stem}_{}.bin", std::process::id()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_master_e_media_m3u8() {
        let master = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=640x360\nlow/index.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=4500000,RESOLUTION=1920x1080\nhd/index.m3u8\n";
        assert_eq!(
            parse_m3u8("https://cdn.ex/v/master.m3u8", master).unwrap(),
            HlsPlan::Master { best_url: "https://cdn.ex/v/hd/index.m3u8".into(), has_separate_audio: false }
        );

        let media = "#EXTM3U\n#EXT-X-MAP:URI=\"init.mp4\"\n#EXTINF:4.0,\nseg0.m4s\n#EXTINF:4.0,\nseg1.m4s\n";
        assert_eq!(
            parse_m3u8("https://cdn.ex/v/hd/index.m3u8", media).unwrap(),
            HlsPlan::Media {
                init_url: Some("https://cdn.ex/v/hd/init.mp4".into()),
                init_key: HlsKeyMethod::None,
                first_media_seq: 0,
                segments: vec![
                    HlsSegment { url: "https://cdn.ex/v/hd/seg0.m4s".into(), seq: 0, key: HlsKeyMethod::None },
                    HlsSegment { url: "https://cdn.ex/v/hd/seg1.m4s".into(), seq: 1, key: HlsKeyMethod::None },
                ],
                unsupported_crypto: false,
                is_fmp4: true,
            }
        );
    }

    #[test]
    fn parse_progresso_ytdlp() {
        let (pct, tot) = parse_ytdlp_progress("[download]  42.5% of ~  100.00MiB at    8.10MiB/s ETA 00:08").unwrap();
        assert!((pct - 42.5).abs() < 0.01);
        assert_eq!(tot, 100 * 1024 * 1024);
        assert!(looks_like_video_page("https://www.youtube.com/watch?v=dQw4w9WgXcQ"));
        assert!(!looks_like_video_page("https://cdn.ex/video.m3u8"));
    }

    #[test]
    fn download_hls_monta_segmentos_em_ordem_e_zera_contador_na_retomada() {
        use std::net::TcpListener;
        use std::time::Duration;

        let segs: Vec<Vec<u8>> = (0..4).map(|i| vec![0x47u8 + i; 32 * 1024]).collect();
        let expected: Vec<u8> = segs.iter().flatten().copied().collect();
        let segs_arc = Arc::new(segs);

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = Arc::clone(&stop);

        let srv = std::thread::spawn(move || {
            while !stop2.load(Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let segs = Arc::clone(&segs_arc);
                        std::thread::spawn(move || {
                            let _ = stream.set_nonblocking(false);
                            let mut r = BufReader::new(stream.try_clone().unwrap());
                            let mut line = String::new();
                            if r.read_line(&mut line).is_err() {
                                return;
                            }
                            let path = line.split_whitespace().nth(1).unwrap_or("/");
                            let body: Vec<u8> = if path == "/master.m3u8" {
                                b"#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=2000000\nmedia.m3u8\n".to_vec()
                            } else if path == "/media.m3u8" {
                                b"#EXTM3U\n#EXTINF:2.0,\nseg0.ts\n#EXTINF:2.0,\nseg1.ts\n#EXTINF:2.0,\nseg2.ts\n#EXTINF:2.0,\nseg3.ts\n".to_vec()
                            } else if let Some(idx) = path.strip_prefix("/seg").and_then(|s| s.strip_suffix(".ts")).and_then(|n| n.parse::<usize>().ok()) {
                                if idx == 0 {
                                    // Atrasa o segmento 0 para testar ordenação quando workers terminam fora de ordem.
                                    std::thread::sleep(Duration::from_millis(60));
                                }
                                segs.get(idx).cloned().unwrap_or_default()
                            } else {
                                Vec::new()
                            };
                            let hdr = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                            let _ = stream.write_all(hdr.as_bytes());
                            let _ = stream.write_all(&body);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(5)),
                    Err(_) => break,
                }
            }
        });

        let dir = std::env::temp_dir().join(format!("prisma-hls-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let session = Arc::new(Session::new().unwrap());
        let cancel = AtomicBool::new(false);
        let active = AtomicU32::new(0);
        // Simula valor residual de uma pausa anterior: `download_hls` precisa zerar antes de somar.
        let done = AtomicU64::new(999_999);
        let total = AtomicU64::new(999_999);
        let limiter = RateLimiter::new(0);

        let out = download_hls(
            &session,
            &format!("http://127.0.0.1:{port}/master.m3u8"),
            &[],
            &dir,
            Some("teste_hls"),
            4,
            VideoQuality::Best,
            false,
            &cancel,
            &active,
            &done,
            &total,
            &limiter,
            &|_| {},
        )
        .expect("download_hls");

        assert_eq!(done.load(Relaxed), expected.len() as u64);
        assert_eq!(std::fs::read(&out).unwrap(), expected);

        stop.store(true, Relaxed);
        let _ = srv.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn gera_config_headers_ytdlp_sem_expor_cookies_em_argv() {
        let hdrs = vec![
            ("Cookie".to_string(), "sid=abc\"123; theme=dark\r\nInjected: bad".to_string()),
            ("Host".to_string(), "ignorado.ex".to_string()),
            ("Referer".to_string(), "https://video.ex/watch/1".to_string()),
        ];
        let cfg = format_ytdlp_config_headers(&hdrs);
        assert!(!cfg.contains("ignorado.ex"));
        assert!(!cfg.contains('\r'));
        assert!(cfg.contains(r#"--add-header "Cookie: sid=abc\"123; theme=darkInjected: bad""#));
        assert!(cfg.contains(r#"--add-header "Referer: https://video.ex/watch/1""#));
    }

    #[test]
    fn qualidade_video_seleciona_m3u8_e_ytdlp() {
        assert_eq!(VideoQuality::from_code("720p"), Some(VideoQuality::P720));
        assert_eq!(VideoQuality::from_code("audio"), Some(VideoQuality::AudioOnly));
        assert_eq!(VideoQuality::P1080.ytdlp_format(true), "bv*[height<=1080]+ba/b[height<=1080]/b");
        assert_eq!(VideoQuality::AudioOnly.ytdlp_format(true), "ba/b");

        let master = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=640x360\n360p/index.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=2500000,RESOLUTION=1280x720\n720p/index.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=5500000,RESOLUTION=1920x1080\n1080p/index.m3u8\n";
        assert_eq!(
            parse_m3u8_with_quality("https://cdn.ex/master.m3u8", master, Some(720)).unwrap(),
            HlsPlan::Master { best_url: "https://cdn.ex/720p/index.m3u8".into(), has_separate_audio: false }
        );
    }

    #[test]
    fn converte_ts_para_mp4_e_remove_origem() {
        let Some(ff) = find_tool("ffmpeg.exe") else {
            return;
        };
        let dir = std::env::temp_dir().join(format!("prisma-ts-mp4-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ts = dir.join("clipe.ts");
        let gen = Command::new(&ff)
            .creation_flags(CREATE_NO_WINDOW)
            .args([
                "-y", "-f", "lavfi", "-i", "color=c=black:s=64x64:d=0.3",
                "-f", "lavfi", "-i", "anullsrc=r=44100:cl=stereo",
                "-t", "0.3", "-f", "mpegts",
            ])
            .arg(&ts)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(gen.success() && ts.is_file());

        let cancel = AtomicBool::new(false);
        let mp4 = convert_ts_to_mp4(&ff, &ts, &cancel).expect("convert_ts_to_mp4");
        assert!(mp4.extension().is_some_and(|e| e.eq_ignore_ascii_case("mp4")));
        assert!(std::fs::metadata(&mp4).unwrap().len() > 0);
        assert!(!ts.exists());

        let mp3 = extract_audio_mp3(&ff, &mp4, &cancel).expect("extract_audio_mp3");
        assert!(mp3.extension().is_some_and(|e| e.eq_ignore_ascii_case("mp3")));
        assert!(std::fs::metadata(&mp3).unwrap().len() > 0);
        assert!(!mp4.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn exporta_certificados_windows_e_plugin_ytdlp() {
        let dir = std::env::temp_dir().join(format!("prisma-ca-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (pem, plug_dir) = ensure_windows_ca_bundle_at(&dir).expect("exporta CA store");
        let pem_txt = std::fs::read_to_string(&pem).unwrap();
        assert!(pem_txt.contains("-----BEGIN CERTIFICATE-----"));
        assert!(pem_txt.contains("-----END CERTIFICATE-----"));
        let zip_path = plug_dir.join("prisma-winca.zip");
        assert!(zip_path.is_file());
        // Segunda chamada deve ser idempotente (não falhar nem corromper arquivo).
        let (pem2, plug_dir2) = ensure_windows_ca_bundle_at(&dir).expect("reexecução idempotente");
        assert_eq!(pem, pem2);
        assert_eq!(plug_dir, plug_dir2);

        if let Some(py) = find_tool("python.exe") {
            let script = r#"
import os, ssl, sys, zipfile
zip_p, pem_p = sys.argv[1], sys.argv[2]
with zipfile.ZipFile(zip_p, 'r') as zf:
    assert zf.testzip() is None
    src = zf.read('yt_dlp_plugins/extractor/prisma_winca.py').decode('utf-8')
code = compile(src, 'prisma_winca.py', 'exec')
os.environ['PRISMA_CA_BUNDLE'] = pem_p
ns = {}
exec(code, ns)
ctx = ssl.create_default_context()
assert ctx is not None
"#;
            let st = Command::new(py)
                .creation_flags(CREATE_NO_WINDOW)
                .args(["-c", script])
                .arg(&zip_path)
                .arg(&pem)
                .status()
                .unwrap();
            assert!(st.success(), "validação Python do ZIP/plugin falhou");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn le_stdout_ytdlp_com_bytes_nao_utf8_e_resolve_arquivo_isolado() {
        // Simula saída cp1252 (`Vídeos` com 0xED) antes das linhas estruturadas: não pode abortar o leitor.
        let mut raw = Vec::new();
        raw.extend_from_slice(b"[download] Destination: C:\\Users\\teste\\V\xeddeos\\clipe.mp4\n");
        raw.extend_from_slice(b"PRISMA_TITLE:Meu Clipe\n");
        raw.extend_from_slice(b"[download] 100.0% of 21.17MiB at 12.00MiB/s ETA 00:00\n");
        raw.extend_from_slice(b"PRISMA_OUT:C:\\Users\\teste\\V\xeddeos\\clipe.mp4\n");

        let mut title = None;
        let mut out_path = None;
        let mut seen_pct = false;
        read_lossy_lines(raw.as_slice(), |l| {
            match parse_ytdlp_line(l) {
                Some(YtdlpLine::Title(t)) => title = Some(t.to_string()),
                Some(YtdlpLine::Out(p)) => out_path = Some(p.to_string()),
                Some(YtdlpLine::Progress(..)) => seen_pct = true,
                None => {}
            }
            true
        });
        assert!(seen_pct);
        assert_eq!(title.as_deref(), Some("Meu Clipe"));
        assert_eq!(out_path.as_deref(), Some("C:\\Users\\teste\\V\u{fffd}deos\\clipe.mp4"));
        assert_eq!(
            parse_ytdlp_line("[download] C:\\tmp\\clipe.mp4 has already been downloaded"),
            Some(YtdlpLine::Out("C:\\tmp\\clipe.mp4"))
        );
        assert_eq!(parse_ytdlp_line("[download] The file has already been downloaded"), None);
        assert_eq!(hls_output_name("https://cdn.ex/master.m3u8", true), "master.mp4");

        let dir = std::env::temp_dir().join(format!("prisma-recent-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("temp.mp4.part"), b"partial").unwrap();
        let real = dir.join("Video Final [id123].mp4");
        std::fs::write(&real, vec![1u8; 8192]).unwrap();
        assert_eq!(find_single_output_file(&dir), Some(real));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn converte_cookie_header_em_netscape_cookies_e_filtra_instagram() {
        let ig_url = "https://www.instagram.com/p/DgPMV9gIrTP/";
        assert!(looks_like_video_page(ig_url));
        assert!(looks_like_video_page("https://instagr.am/p/abc/"));
        assert!(url_has_host(ig_url, &IG_HOSTS));
        assert!(url_has_host("https://instagr.am/p/abc/", &IG_HOSTS));
        assert!(!url_has_host("https://www.youtube.com/watch?v=1", &IG_HOSTS));

        let hdrs = vec![
            ("Referer".to_string(), ig_url.to_string()),
            ("Cookie".to_string(), "csrftoken=tok1; sessionid=123%3Aabc\t\nbad; vazio=".to_string()),
            ("User-Agent".to_string(), "Mozilla/5.0 Chrome/131".to_string()),
        ];
        let netscape = format_ytdlp_netscape_cookies(ig_url, &hdrs).unwrap();
        assert!(netscape.starts_with("# Netscape HTTP Cookie File\n"));
        assert!(netscape.contains(".instagram.com\tTRUE\t/\tTRUE\t0\tcsrftoken\ttok1\n"));
        assert!(netscape.contains(".instagram.com\tTRUE\t/\tTRUE\t0\tsessionid\t123%3Aabcbad\n"));
        assert!(netscape.contains(".instagram.com\tTRUE\t/\tTRUE\t0\tvazio\t\n"));

        let mobile_ck = format_ytdlp_netscape_cookies("http://m.instagram.com/reel/xyz/", &hdrs).unwrap();
        assert!(mobile_ck.contains(".instagram.com\tTRUE\t/\tFALSE\t0\tcsrftoken\ttok1\n"));

        let local_ck = format_ytdlp_netscape_cookies("http://localhost:8080/v", &hdrs).unwrap();
        assert!(local_ck.contains("localhost\tFALSE\t/\tFALSE\t0\tcsrftoken\ttok1\n"));

        let ip_ck = format_ytdlp_netscape_cookies("http://127.0.0.1:8080/v", &hdrs).unwrap();
        assert!(ip_ck.contains("127.0.0.1\tFALSE\t/\tFALSE\t0\tcsrftoken\ttok1\n"));

        let ig_filtered = prepare_ytdlp_headers(ig_url, &hdrs);
        assert_eq!(ig_filtered, vec![("Referer".to_string(), ig_url.to_string())]);

        let other_filtered = prepare_ytdlp_headers("https://vimeo.com/123", &hdrs);
        assert_eq!(
            other_filtered,
            vec![
                ("Referer".to_string(), ig_url.to_string()),
                ("User-Agent".to_string(), "Mozilla/5.0 Chrome/131".to_string()),
            ]
        );

        assert!(can_retry_without_cookies(ig_url, true, "ERROR: [Instagram] Video info extraction failed: HTTP Error 401: Unauthorized"));
        assert!(can_retry_without_cookies(ig_url, true, "JSONDecodeError(\"Expecting value in '<!DOCTYPE '...\")"));
        assert!(!can_retry_without_cookies(ig_url, false, "HTTP Error 401: Unauthorized"));
        assert!(!can_retry_without_cookies(ig_url, true, "ERROR: [Instagram] C401xyz: Unsupported URL"));
        assert!(!can_retry_without_cookies(ig_url, true, "HTTP Error 429: Too Many Requests"));
        assert!(format_ytdlp_error(ig_url, "HTTP Error 401: Unauthorized".into()).contains("Instagram recusou acesso"));
        assert_eq!(format_ytdlp_error(ig_url, "HTTP Error 429: Too Many Requests".into()), "HTTP Error 429: Too Many Requests");
    }

    fn test_encrypt_aes128_cbc(key: &[u8; 16], iv: &[u8; 16], plain: &[u8]) -> Vec<u8> {
        use windows::Win32::Security::Cryptography::BCryptEncrypt;
        let pad = 16 - (plain.len() % 16);
        let mut padded = Vec::with_capacity(plain.len() + pad);
        padded.extend_from_slice(plain);
        padded.resize(plain.len() + pad, pad as u8);

        let alg = shared_aes_cbc_alg().unwrap();
        let mut key_h = BCRYPT_KEY_HANDLE::default();
        unsafe {
            BCryptGenerateSymmetricKey(alg, &mut key_h, None, key, 0).ok().unwrap();
        }
        let key_guard = CngKeyGuard(key_h);
        let mut iv_buf = *iv;
        let mut out = vec![0u8; padded.len()];
        let mut wrote = 0u32;
        unsafe {
            BCryptEncrypt(
                key_guard.0,
                Some(&padded),
                None,
                Some(&mut iv_buf),
                Some(&mut out),
                &mut wrote,
                BCRYPT_FLAGS(0),
            )
            .ok()
            .unwrap();
        }
        assert_eq!(wrote as usize, padded.len());
        out
    }

    #[test]
    fn cng_aes128_cbc_decripta_e_rejeita_padding_invalido() {
        let key = [0x11u8; 16];
        let iv = [0x22u8; 16];
        for sz in [0usize, 1, 15, 16, 17, 4096] {
            let plain: Vec<u8> = (0..sz).map(|i| ((i * 37 + 13) & 0xff) as u8).collect();
            let ct = test_encrypt_aes128_cbc(&key, &iv, &plain);
            let dec = decrypt_aes128_cbc(&key, &iv, &ct).expect("decrypt");
            assert_eq!(dec, plain);
        }
        // Rejeita tamanho não múltiplo de 16 e chave errada (padding corrompido).
        assert!(decrypt_aes128_cbc(&key, &iv, &[1u8; 15]).is_err());
        let ct = test_encrypt_aes128_cbc(&key, &iv, b"dados secretos de teste hls");
        assert!(decrypt_aes128_cbc(&[0x99u8; 16], &iv, &ct).is_err());
    }

    #[test]
    fn parse_hls_aes128_rotacao_chaves_e_iv_implicito() {
        let m3u8 = "\
#EXTM3U
#EXT-X-MEDIA-SEQUENCE:10
#EXT-X-KEY:METHOD=AES-128,URI=\"k1.key\"
#EXTINF:4.0,
seg10.ts
#EXT-X-KEY:METHOD=AES-128,URI=\"k2.key\",IV=0x000000000000000000000000000000FF
#EXTINF:4.0,
seg11.ts
#EXT-X-KEY:METHOD=NONE
#EXTINF:4.0,
seg12.ts
";
        let plan = parse_m3u8("https://cdn.ex/v/media.m3u8", m3u8).unwrap();
        let HlsPlan::Media { segments, unsupported_crypto, .. } = plan else {
            panic!("esperava Media");
        };
        assert!(!unsupported_crypto);
        assert_eq!(segments.len(), 3);
        assert_eq!(segments[0].seq, 10);
        assert_eq!(
            segments[0].key,
            HlsKeyMethod::Aes128 { uri: "https://cdn.ex/v/k1.key".into(), iv: None }
        );
        let mut expected_iv = [0u8; 16];
        expected_iv[15] = 0xFF;
        assert_eq!(segments[1].seq, 11);
        assert_eq!(
            segments[1].key,
            HlsKeyMethod::Aes128 { uri: "https://cdn.ex/v/k2.key".into(), iv: Some(expected_iv) }
        );
        assert_eq!(segments[2].seq, 12);
        assert_eq!(segments[2].key, HlsKeyMethod::None);
    }

    #[test]
    fn download_hls_aes128_e_retomada_sidecar() {
        use std::net::TcpListener;
        use std::time::Duration;

        let k1 = [0x33u8; 16];
        let k2 = [0x77u8; 16];
        let explicit_iv = [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0, 0, 0, 0, 0, 0, 0, 0xAA];
        let plain_segs: Vec<Vec<u8>> = (0..6).map(|i| vec![0x47u8 + i; 8192 + i as usize * 17]).collect();
        let expected: Vec<u8> = plain_segs.iter().flatten().copied().collect();
        let enc_segs: Vec<Vec<u8>> = plain_segs
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let seq = 100 + i as u64;
                if i < 3 {
                    test_encrypt_aes128_cbc(&k1, &segment_iv(None, seq), p)
                } else {
                    test_encrypt_aes128_cbc(&k2, &explicit_iv, p)
                }
            })
            .collect();
        let enc_arc = Arc::new(enc_segs);
        let seg_hits = Arc::new(Mutex::new(vec![0u32; 6]));
        let seg_hits2 = Arc::clone(&seg_hits);

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = Arc::clone(&stop);

        let srv = std::thread::spawn(move || {
            while !stop2.load(Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let enc_segs = Arc::clone(&enc_arc);
                        let hits = Arc::clone(&seg_hits2);
                        std::thread::spawn(move || {
                            let _ = stream.set_nonblocking(false);
                            let mut r = BufReader::new(stream.try_clone().unwrap());
                            let mut line = String::new();
                            if r.read_line(&mut line).is_err() {
                                return;
                            }
                            let path = line.split_whitespace().nth(1).unwrap_or("/");
                            let body: Vec<u8> = if path == "/media.m3u8" {
                                b"#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:100\n#EXT-X-KEY:METHOD=AES-128,URI=\"k1.key\"\n#EXTINF:2.0,\nseg0.ts\n#EXTINF:2.0,\nseg1.ts\n#EXTINF:2.0,\nseg2.ts\n#EXT-X-KEY:METHOD=AES-128,URI=\"k2.key\",IV=0x010203040506070800000000000000AA\n#EXTINF:2.0,\nseg3.ts\n#EXTINF:2.0,\nseg4.ts\n#EXTINF:2.0,\nseg5.ts\n".to_vec()
                            } else if path == "/k1.key" {
                                k1.to_vec()
                            } else if path == "/k2.key" {
                                k2.to_vec()
                            } else if let Some(idx) = path.strip_prefix("/seg").and_then(|s| s.strip_suffix(".ts")).and_then(|n| n.parse::<usize>().ok()) {
                                hits.lock().unwrap()[idx] += 1;
                                if idx == 3 {
                                    std::thread::sleep(Duration::from_millis(80));
                                }
                                enc_segs.get(idx).cloned().unwrap_or_default()
                            } else {
                                Vec::new()
                            };
                            let hdr = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                            let _ = stream.write_all(hdr.as_bytes());
                            let _ = stream.write_all(&body);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(5)),
                    Err(_) => break,
                }
            }
        });

        let dir = std::env::temp_dir().join(format!("prisma-hls-aes-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let part = dir.join("enc_video.ts.prisma-part");
        let sidecar = hls_sidecar_path(&part);
        let session = Arc::new(Session::new().unwrap());
        let cancel = Arc::new(AtomicBool::new(false));
        let active = AtomicU32::new(0);
        let done = AtomicU64::new(0);
        let total = AtomicU64::new(0);
        let limiter = RateLimiter::new(0);

        // Passada 1: pausa após drenar os primeiros segmentos.
        let c2 = Arc::clone(&cancel);
        let p_check = part.clone();
        let pauser = std::thread::spawn(move || {
            let t0 = std::time::Instant::now();
            while t0.elapsed() < Duration::from_secs(3) {
                if std::fs::metadata(&p_check).is_ok_and(|m| m.len() >= 8192) {
                    c2.store(true, Relaxed);
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        let r1 = download_hls_with_part(
            &session,
            &format!("http://127.0.0.1:{port}/media.m3u8"),
            &[],
            &dir,
            Some(&part),
            Some("enc_video"),
            1,
            VideoQuality::Best,
            false,
            &cancel,
            &active,
            &done,
            &total,
            &limiter,
            &|_| {},
        );
        let _ = pauser.join();
        assert_eq!(r1.err().as_deref(), Some("pausado"));
        assert!(part.is_file(), ".prisma-part deve ser mantido na pausa HLS");
        assert!(sidecar.is_file(), "sidecar .hls deve existir na pausa");
        let sc = load_hls_sidecar(&sidecar).expect("sidecar válido");
        assert!(sc.written_segments >= 1);
        let hits_before_resume = seg_hits.lock().unwrap()[0];

        // Passada 2: retoma do sidecar e valida conteúdo decifrado byte-a-byte.
        cancel.store(false, Relaxed);
        let out = download_hls_with_part(
            &session,
            &format!("http://127.0.0.1:{port}/media.m3u8"),
            &[],
            &dir,
            Some(&part),
            Some("enc_video"),
            4,
            VideoQuality::Best,
            false,
            &cancel,
            &active,
            &done,
            &total,
            &limiter,
            &|_| {},
        )
        .expect("retomada HLS AES-128");

        assert_eq!(seg_hits.lock().unwrap()[0], hits_before_resume, "segmento 0 já gravado não deve ser rebaixado");
        assert!(!sidecar.exists(), "sidecar .hls deve ser removido ao concluir");
        assert_eq!(std::fs::read(&out).unwrap(), expected);

        stop.store(true, Relaxed);
        let _ = srv.join();
        let _ = std::fs::remove_dir_all(&dir);
    }
}

static CA_BUNDLE_LOCK: Mutex<()> = Mutex::new(());

const YTDLP_WINCA_PLUGIN_PY: &str = r#"import os
import ssl
import sys

_pem_path = os.environ.get("PRISMA_CA_BUNDLE")
_warned = False


def _warn_once(msg):
    global _warned
    if not _warned:
        _warned = True
        try:
            sys.stderr.write(f"[prisma-winca] {msg}\n")
        except Exception:
            pass


def _build_combined_bundle(pem_path):
    combined_path = os.path.join(os.path.dirname(pem_path), "windows-combined-ca.pem")
    chunks = []
    try:
        import certifi
        c_path = certifi.where()
        if c_path and os.path.isfile(c_path) and os.path.abspath(c_path) != os.path.abspath(combined_path):
            with open(c_path, "rb") as f:
                chunks.append(f.read())
    except Exception as e:
        _warn_once(f"aviso certifi: {e}")
    try:
        with open(pem_path, "rb") as f:
            chunks.append(b"\n" + f.read())
        data = b"".join(chunks)
        cur = None
        if os.path.isfile(combined_path):
            with open(combined_path, "rb") as f:
                cur = f.read()
        if cur != data:
            tmp = combined_path + f".tmp.{os.getpid()}"
            with open(tmp, "wb") as f:
                f.write(data)
            os.replace(tmp, combined_path)
        return combined_path
    except Exception as e:
        _warn_once(f"falha ao montar bundle combinado: {e}")
        return pem_path


if _pem_path and os.path.isfile(_pem_path):
    _bundle_path = _build_combined_bundle(_pem_path)
    _orig_load = ssl.SSLContext.load_verify_locations
    _orig_default = ssl.SSLContext.load_default_certs

    def _load_extra_ca(ctx):
        try:
            _orig_load(ctx, cafile=_pem_path)
        except Exception as e:
            _warn_once(f"aviso ao carregar CA do Windows ({_pem_path}): {e}")

    def _prisma_load(self, cafile=None, capath=None, cadata=None):
        res = _orig_load(self, cafile=cafile, capath=capath, cadata=cadata)
        if cafile and os.path.abspath(cafile) not in (os.path.abspath(_pem_path), os.path.abspath(_bundle_path)):
            _load_extra_ca(self)
        return res

    def _prisma_default(self, purpose=ssl.Purpose.SERVER_AUTH):
        res = _orig_default(self, purpose=purpose)
        _load_extra_ca(self)
        return res

    ssl.SSLContext.load_verify_locations = _prisma_load
    ssl.SSLContext.load_default_certs = _prisma_default

    os.environ["CURL_CA_BUNDLE"] = _bundle_path
    os.environ["REQUESTS_CA_BUNDLE"] = _bundle_path
    try:
        import certifi
        certifi.where = lambda: _bundle_path
    except Exception:
        pass

    try:
        import urllib3.util.ssl_ as _u3ssl
        _orig_ctx = _u3ssl.create_urllib3_context

        def _prisma_u3_ctx(*args, **kwargs):
            ctx = _orig_ctx(*args, **kwargs)
            _load_extra_ca(ctx)
            return ctx

        _u3ssl.create_urllib3_context = _prisma_u3_ctx
    except Exception:
        pass
"#;

fn cached_default_windows_ca_bundle() -> Option<(PathBuf, PathBuf)> {
    static CACHED: std::sync::OnceLock<Mutex<Option<(PathBuf, PathBuf)>>> = std::sync::OnceLock::new();
    let slot = CACHED.get_or_init(|| Mutex::new(None));
    {
        let guard = slot.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((pem, plug_dir)) = guard.as_ref() {
            if pem.is_file() && plug_dir.join("prisma-winca.zip").is_file() {
                return Some((pem.clone(), plug_dir.clone()));
            }
        }
    }
    let fresh = ensure_windows_ca_bundle_at(&tools_dir())?;
    *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(fresh.clone());
    Some(fresh)
}

fn configure_ytdlp_windows_ca(cmd: &mut Command) {
    if let Some((pem, plug_dir)) = cached_default_windows_ca_bundle() {
        cmd.args(["--plugin-dirs", "default", "--plugin-dirs"])
            .arg(&plug_dir)
            .env("PRISMA_CA_BUNDLE", &pem)
            .env("NODE_EXTRA_CA_CERTS", &pem)
            .env("DENO_CERT", &pem);
    }
}

fn write_if_changed_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    if std::fs::read(path).is_ok_and(|cur| cur == data) {
        return Ok(());
    }
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    std::fs::write(&tmp, data)?;
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

/// Exporta CAs confiáveis do Windows (`ROOT` e `CA`) para PEM e empacota o plugin do `yt-dlp` de forma atômica.
pub fn ensure_windows_ca_bundle_at(base_dir: &Path) -> Option<(PathBuf, PathBuf)> {
    let _guard = CA_BUNDLE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut seen: HashSet<Vec<u8>> = HashSet::new();
    let mut pem = String::new();
    for store_name in [w!("ROOT"), w!("CA")] {
        let Ok(store) = (unsafe { CertOpenSystemStoreW(None, store_name) }) else {
            continue;
        };
        let mut ctx: *mut CERT_CONTEXT = std::ptr::null_mut();
        loop {
            ctx = unsafe {
                CertEnumCertificatesInStore(store, if ctx.is_null() { None } else { Some(ctx as *const _) })
            };
            if ctx.is_null() {
                break;
            }
            let der = unsafe {
                let c = &*ctx;
                if (c.dwCertEncodingType.0 & X509_ASN_ENCODING.0) == 0 || c.pbCertEncoded.is_null() || c.cbCertEncoded == 0 {
                    continue;
                }
                std::slice::from_raw_parts(c.pbCertEncoded, c.cbCertEncoded as usize)
            };
            if seen.insert(der.to_vec()) {
                let encoded = crate::sys::quick::b64(der);
                pem.push_str("-----BEGIN CERTIFICATE-----\n");
                for chunk in encoded.as_bytes().chunks(64) {
                    if let Ok(line) = std::str::from_utf8(chunk) {
                        pem.push_str(line);
                        pem.push('\n');
                    }
                }
                pem.push_str("-----END CERTIFICATE-----\n");
            }
        }
        unsafe {
            let _ = CertCloseStore(Some(store), 0);
        }
    }
    if pem.is_empty() {
        return None;
    }

    let pem_path = base_dir.join("windows-ca-bundle.pem");
    let plug_dir = base_dir.join("ytdlp-plugins");
    std::fs::create_dir_all(&plug_dir).ok()?;
    write_if_changed_atomic(&pem_path, pem.as_bytes()).ok()?;

    let zip_path = plug_dir.join("prisma-winca.zip");
    let zip_bytes = crate::downloads::ext_install::build_stored_zip(&[(
        "yt_dlp_plugins/extractor/prisma_winca.py",
        YTDLP_WINCA_PLUGIN_PY.as_bytes(),
    )]);
    write_if_changed_atomic(&zip_path, &zip_bytes).ok()?;
    Some((pem_path, plug_dir))
}

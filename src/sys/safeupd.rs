//! Atualizações seguras: o que saiu do driver da NVIDIA e do Windows Update, e se vale instalar.
//!
//! Fontes: o endpoint de busca do site da NVIDIA, as "Open Issues" das notas em PDF, os "known
//! issues" da Microsoft (release health) e, com a chave da pessoa, o Gemini (busca do Google) e/ou o
//! DeepSeek (busca própria), que leem os relatos (megathreads do r/nvidia e do r/Windows11, fórum da
//! NVIDIA, Guru3D, sites de notícias...). Com os dois, os resultados são juntados num veredito só.
//! Uma novidade é avisada logo ("saiu, aguardando relatos") e só ganha o veredito depois da espera.

use super::winupd::WinUpd;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Serialize, Deserialize, Clone, Default, Debug, PartialEq)]
pub struct Driver {
    pub version: String,
    pub date: String,
    pub url: String,
    /// Notas da versão em PDF (com as "Open Issues").
    pub notes: String,
    pub details: String,
}

#[derive(Serialize, Deserialize, Clone, Copy, Default, Debug, PartialEq)]
pub enum Sev {
    High,
    #[default]
    Medium,
    Low,
}

#[derive(Serialize, Deserialize, Clone, Default, Debug, PartialEq)]
pub struct Bug {
    pub text: String,
    pub sev: Sev,
}

#[derive(Serialize, Deserialize, Clone, Default, Debug, PartialEq)]
pub struct Verdict {
    pub bugs: Vec<Bug>,
    /// Estimativa da IA, a partir das reclamações: não existe essa estatística pronta.
    pub ok_pct: u8,
    pub recommend: bool,
    pub sources: Vec<String>,
    /// O que cada IA disse quando pesquisaram juntas (vazio com uma só).
    #[serde(default)]
    pub views: Vec<View>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Default, Debug, PartialEq)]
pub enum Ai {
    #[default]
    Gemini,
    DeepSeek,
    Claude,
    ChatGpt,
}

/// Todas as IAs, na ordem em que aparecem e são chamadas: a primeira que responde junta os resultados.
pub const ALL: [Ai; 4] = [Ai::Gemini, Ai::DeepSeek, Ai::Claude, Ai::ChatGpt];

impl Ai {
    pub fn name(self) -> &'static str {
        match self {
            Ai::Gemini => "Gemini",
            Ai::DeepSeek => "DeepSeek",
            Ai::Claude => "Claude",
            Ai::ChatGpt => "ChatGPT",
        }
    }

    /// O bit da IA em `Config::safe_ais`.
    pub fn bit(self) -> u8 {
        1 << self as u8
    }
}

/// A parte de uma IA no veredito juntado; `error` quando ela falhou e o veredito ficou com a outra.
#[derive(Serialize, Deserialize, Clone, Default, Debug, PartialEq)]
pub struct View {
    pub ai: Ai,
    pub ok_pct: u8,
    pub recommend: bool,
    pub error: String,
}

/// Uma novidade acompanhada: aparece, espera os relatos e ganha o veredito.
#[derive(Serialize, Deserialize, Clone, Default, Debug)]
pub struct Watch {
    /// Versão do driver, ou os KBs pendentes do Windows separados por vírgula.
    pub name: String,
    /// Quando o Prisma viu a novidade (segundos Unix).
    pub seen: u64,
    /// Problemas que a própria empresa admite.
    pub official: Vec<String>,
    pub verdict: Option<Verdict>,
    /// Quando o veredito rodou; 0 enquanto espera (ou quando a pesquisa falhou e vai tentar de novo).
    pub judged: u64,
    pub error: String,
}

#[derive(Serialize, Deserialize, Clone, Default, Debug, PartialEq)]
pub struct AppUpd {
    pub name: String,
    pub id: String,
    pub current: String,
    pub available: String,
    pub source: String,
    #[serde(default)]
    pub pinned: bool,
}

#[derive(Serialize, Deserialize, Clone, Default, Debug, PartialEq)]
pub struct HistoryItem {
    #[serde(default)]
    pub target: String,
    #[serde(default)]
    pub judged: u64,
    #[serde(default)]
    pub ok_pct: u8,
    #[serde(default)]
    pub recommend: bool,
    #[serde(default)]
    pub summary: String,
}

#[derive(Serialize, Deserialize, Clone, Default, Debug)]
#[serde(default)]
pub struct State {
    pub checked: u64,
    /// Driver instalado, "621.24"; vazio sem placa NVIDIA.
    pub installed: String,
    pub driver: Option<Driver>,
    pub nv_error: bool,
    pub nv: Option<Watch>,
    pub updates: Vec<WinUpd>,
    pub win_error: String,
    pub win: Option<Watch>,
    #[serde(default)]
    pub alt_gpu_name: String,
    #[serde(default)]
    pub alt_gpu_driver: String,
    #[serde(default)]
    pub apps: Vec<AppUpd>,
    #[serde(default)]
    pub apps_error: String,
    #[serde(default)]
    pub history: Vec<HistoryItem>,
}

pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn path() -> std::path::PathBuf {
    crate::config::data_dir().join("atualizacoes.json")
}

pub fn load() -> State {
    std::fs::read(path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub fn save(st: &State) {
    let _ = std::fs::create_dir_all(crate::config::data_dir());
    if let Ok(b) = serde_json::to_vec(st) {
        let _ = crate::config::write_safe(&path(), b);
    }
}

/// Há conferência a fazer: passou o intervalo, ou acabou a espera de uma novidade sem veredito.
/// `every_days` 0 é desligado.
pub fn due(st: &State, every_days: u32, wait_h: u32, now: u64) -> bool {
    if every_days == 0 {
        return false;
    }
    now >= st.checked + every_days as u64 * 86400 || [&st.nv, &st.win].into_iter().flatten().any(|w| waiting_done(w, wait_h, now))
}

/// A espera acabou e o veredito ainda não saiu. Uma pesquisa que falhou espera uma hora antes de tentar de novo.
fn waiting_done(w: &Watch, wait_h: u32, now: u64) -> bool {
    w.judged == 0 && now >= w.seen + wait_h as u64 * 3600 && (w.error.is_empty() || now >= w.seen.max(retry_after(w)))
}

fn retry_after(w: &Watch) -> u64 {
    w.error.split_once('@').and_then(|(_, t)| t.parse::<u64>().ok()).map_or(0, |t| t + 3600)
}

/// Quando sai o veredito, para a tela.
pub fn verdict_at(w: &Watch, wait_h: u32) -> u64 {
    w.seen + wait_h as u64 * 3600
}

/// "621.24" a partir dos centésimos da NvAPI.
pub fn version_text(v: u32) -> String {
    format!("{}.{:02}", v / 100, v % 100)
}

/// `a` é mais nova que `b` ("621.24" > "581.97").
pub fn newer(a: &str, b: &str) -> bool {
    let n = |s: &str| -> Vec<u32> { s.split('.').map(|p| p.trim().parse().unwrap_or(0)).collect() };
    n(a) > n(b)
}

fn url_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Some(v) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn field(v: &Value, k: &str) -> String {
    match &v[k] {
        Value::String(s) => url_decode(s),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

/// O driver Game Ready mais novo da resposta da NVIDIA (a lista mistura com o Studio, `IsCRD` 1).
pub fn parse_nv(json: &str) -> Option<Driver> {
    let v: Value = serde_json::from_str(json).ok()?;
    let ids = v["IDS"].as_array()?;
    let infos: Vec<&Value> = ids.iter().map(|i| &i["downloadInfo"]).filter(|d| !field(d, "Version").is_empty()).collect();
    let d = infos.iter().find(|d| field(d, "IsCRD") != "1").or(infos.first())?;
    let other = field(d, "OtherNotes");
    let notes = other
        .split("href=\"")
        .skip(1)
        .filter_map(|s| s.split('"').next())
        .find(|h| h.ends_with("release-notes.pdf"))
        .unwrap_or_default()
        .to_string();
    Some(Driver { version: field(d, "Version"), date: field(d, "ReleaseDateTime"), url: field(d, "DownloadURL"), notes, details: field(d, "DetailsURL") })
}

fn gpu_tokens(s: &str, strip_geforce: bool, strip_laptop: bool) -> Vec<String> {
    let mut clean = s.trim().to_lowercase();
    if let Some(idx) = clean.rfind(" #") {
        if clean[idx + 2..].chars().all(|c| c.is_ascii_digit()) && !clean[idx + 2..].is_empty() {
            clean.truncate(idx);
        }
    }
    for junk in ["(tm)", "(r)", "(c)", "™", "®", "max-q"] {
        let rep = if junk == "max-q" { " laptop " } else { " " };
        clean = clean.replace(junk, rep);
    }
    let clean: String = clean
        .chars()
        .map(|c| match c {
            '-' | '_' | '/' | ',' | '(' | ')' => ' ',
            _ => c,
        })
        .collect();
    let mut out: Vec<String> = Vec::new();
    for raw in clean.split_whitespace() {
        let tok = match raw {
            "nvidia" | "graphics" | "gpu" | "with" | "design" | "edition" | "series" => continue,
            "geforce" if strip_geforce => continue,
            "mobile" | "notebook" | "laptop" => {
                if strip_laptop {
                    continue;
                }
                "laptop"
            }
            other => other,
        };
        if tok == "laptop" && out.last().is_some_and(|l| l == "laptop") {
            continue;
        }
        out.push(tok.to_string());
    }
    out
}

/// O código da placa na busca da NVIDIA, pelo nome do DXGI ("NVIDIA GeForce RTX 4070").
pub fn pfid(gpus_json: &str, name: &str) -> Option<String> {
    let v: Value = serde_json::from_str(gpus_json).ok()?;
    let trimmed = name.trim();
    let stripped = trimmed.strip_prefix("NVIDIA ").unwrap_or(trimmed);
    let want_exact = stripped.to_lowercase();
    let mut entries: Vec<(&str, &String, &str)> = Vec::new();
    for sect in ["desktop", "notebook"] {
        if let Some(obj) = v[sect].as_object() {
            for (k, id) in obj {
                if let Some(id_s) = id.as_str() {
                    entries.push((sect, k, id_s));
                }
            }
        }
    }
    if let Some((_, _, id)) = entries.iter().find(|(_, k, _)| k.to_lowercase() == want_exact) {
        return Some((*id).to_string());
    }
    let want_norm = gpu_tokens(trimmed, false, false);
    if !want_norm.is_empty() {
        if let Some((_, _, id)) = entries.iter().find(|(_, k, _)| gpu_tokens(k, false, false) == want_norm) {
            return Some((*id).to_string());
        }
        let want_no_gf = gpu_tokens(trimmed, true, false);
        if let Some((_, _, id)) = entries.iter().find(|(_, k, _)| gpu_tokens(k, true, false) == want_no_gf) {
            return Some((*id).to_string());
        }
        if want_norm.iter().any(|t| t == "laptop") {
            let want_nb = gpu_tokens(trimmed, true, true);
            if let Some((_, _, id)) = entries.iter().find(|(sect, k, _)| *sect == "notebook" && gpu_tokens(k, true, true) == want_nb) {
                return Some((*id).to_string());
            }
        }
    }
    None
}

fn has_word_token(hay: &str, token: &str) -> bool {
    hay.split(|c: char| !c.is_alphanumeric()).any(|w| w == token)
}

/// Detecta placa de vídeo local AMD/Intel e versão do driver via Registro quando não há NVIDIA ativa.
pub fn detect_alt_gpu() -> (String, String) {
    use super::reg::{text, Hive};
    let active_dxgi: Vec<String> = crate::capture::adapters()
        .into_iter()
        .map(|(n, _)| n.trim().to_lowercase())
        .filter(|n| !n.is_empty() && !n.contains("nvidia") && !n.contains("microsoft basic") && !n.contains("virtual") && !n.contains("indirect"))
        .collect();
    let mut active_match: Option<(String, String)> = None;
    let mut vendor_match: Option<(String, String)> = None;
    let mut fallback: Option<(String, String)> = None;
    for i in 0..=15 {
        let sub = format!(r"SYSTEM\CurrentControlSet\Control\Class\{{4d36e968-e325-11ce-bfc1-08002be10318}}\{i:04}");
        let Some(desc) = text(Hive::Machine, &sub, "DriverDesc").map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) else {
            continue;
        };
        let low = desc.to_lowercase();
        if low.contains("nvidia") || low.contains("microsoft basic") || low.contains("virtual") || low.contains("indirect") {
            continue;
        }
        let radeon_ver = text(Hive::Machine, &sub, "RadeonSoftwareVersion").map(|s| s.trim().to_string()).unwrap_or_default();
        let drv_ver = text(Hive::Machine, &sub, "DriverVersion").map(|s| s.trim().to_string()).unwrap_or_default();
        let ver = if !radeon_ver.is_empty() { radeon_ver } else { drv_ver };
        if active_match.is_none() && active_dxgi.iter().any(|a| a == &low || a.contains(&low) || low.contains(a)) {
            active_match = Some((desc.clone(), ver.clone()));
        }
        if vendor_match.is_none()
            && (has_word_token(&low, "amd")
                || low.contains("radeon")
                || has_word_token(&low, "ati")
                || has_word_token(&low, "intel")
                || has_word_token(&low, "arc"))
        {
            vendor_match = Some((desc.clone(), ver.clone()));
        }
        if fallback.is_none() {
            fallback = Some((desc, ver));
        }
    }
    active_match.or(vendor_match).or(fallback).unwrap_or_default()
}

pub fn alt_gpu_url(name: &str) -> &'static str {
    let low = name.to_lowercase();
    if has_word_token(&low, "amd") || low.contains("radeon") || has_word_token(&low, "ati") {
        "https://www.amd.com/en/support/download/drivers.html"
    } else if has_word_token(&low, "intel") || has_word_token(&low, "arc") {
        "https://www.intel.com/content/www/us/en/download/785597/intel-arc-iris-xe-graphics-windows.html"
    } else {
        ""
    }
}

/// Windows 11 a partir do build 22000; os códigos vêm do os-data.json do nvidia-data.
/// shortcut: só Windows 10 e 11 de 64 bits, que são os que o Prisma roda.
fn nv_os() -> &'static str {
    if win_build() >= 22000 { "135" } else { "57" }
}

fn win_build() -> u32 {
    static BUILD: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *BUILD.get_or_init(|| {
        use super::reg::{text, Hive};
        text(Hive::Machine, r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", "CurrentBuildNumber")
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0)
    })
}

fn http_text(url: &str) -> Option<String> {
    super::update::download(url).ok().map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// Lista das placas com o pfid, guardada para não baixar sempre. Volta a baixar quando a placa não está nela.
fn gpus(name: &str) -> Option<String> {
    let cache = crate::config::data_dir().join("nvidia-gpus.json");
    if let Some(id) = std::fs::read_to_string(&cache).ok().and_then(|j| pfid(&j, name)) {
        return Some(id);
    }
    let j = http_text("https://raw.githubusercontent.com/ZenitH-AT/nvidia-data/main/gpu-data.json")?;
    let id = pfid(&j, name);
    if id.is_some() {
        let _ = crate::config::write_safe(&cache, &j);
    }
    id
}

fn nvidia_name() -> Option<String> {
    crate::capture::adapters().into_iter().map(|(n, _)| n).find(|n| n.to_uppercase().contains("NVIDIA"))
}

fn nv_latest() -> Option<Driver> {
    let id = gpus(&nvidia_name()?)?;
    let url = format!(
        "https://gfwsl.geforce.com/services_toolkit/services/com/nvidia/services/AjaxDriverService.php?func=DriverManualLookup&pfid={id}&osID={}&dch=1&numberOfResults=10",
        nv_os()
    );
    parse_nv(&http_text(&url)?)
}

/// Texto de um PDF simples (as notas da NVIDIA): os blocos comprimidos com texto, linha por linha.
pub fn pdf_text(pdf: &[u8]) -> String {
    const MAX_STREAM_INFLATE: usize = 4 << 20;
    const MAX_TOTAL_TEXT: usize = 8 << 20;
    let mut out: Vec<String> = Vec::new();
    let mut total_bytes = 0usize;
    let mut pos = 0;
    while let Some(i) = find(&pdf[pos..], b"stream") {
        let mut s = pos + i + 6;
        pos = s;
        if pdf.get(s) == Some(&b'\r') {
            s += 1;
        }
        if pdf.get(s) != Some(&b'\n') {
            continue;
        }
        s += 1;
        let Some(e) = find(&pdf[s..], b"endstream") else { break };
        pos = s + e + 9;
        let Ok(t) = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&pdf[s..s + e], MAX_STREAM_INFLATE) else {
            continue;
        };
        if find(&t, b"BT").is_some() {
            let before_len = out.len();
            text_ops(&t, &mut out);
            for line in &out[before_len..] {
                total_bytes += line.len() + 1;
            }
            if total_bytes >= MAX_TOTAL_TEXT {
                break;
            }
        }
    }
    out.join("\n")
}

fn find(h: &[u8], n: &[u8]) -> Option<usize> {
    h.windows(n.len()).position(|w| w == n)
}

/// Cp1252 das notas: aspas e travessões curvos viram os simples, o resto é latin1.
fn pdf_char(b: u8) -> char {
    match b {
        0x91 | 0x92 => '\'',
        0x93 | 0x94 => '"',
        0x96 | 0x97 => '-',
        _ => b as char,
    }
}

fn read_pdf_literal(t: &[u8], i: &mut usize, out: &mut String) {
    *i += 1;
    let mut depth = 0usize;
    while *i < t.len() {
        match t[*i] {
            b'\\' if *i + 1 < t.len() => {
                *i += 1;
                let e = t[*i];
                if (b'0'..=b'7').contains(&e) {
                    let mut v = 0u32;
                    let mut k = 0;
                    while k < 3 && *i < t.len() && (b'0'..=b'7').contains(&t[*i]) {
                        v = v * 8 + (t[*i] - b'0') as u32;
                        *i += 1;
                        k += 1;
                    }
                    out.push(pdf_char(v as u8));
                    continue;
                }
                out.push(match e {
                    b'n' | b'r' | b't' => ' ',
                    x => pdf_char(x),
                });
            }
            b'(' => {
                depth += 1;
                out.push('(');
            }
            b')' if depth > 0 => {
                depth -= 1;
                out.push(')');
            }
            b')' => {
                *i += 1;
                return;
            }
            x => out.push(pdf_char(x)),
        }
        *i += 1;
    }
}

fn read_pdf_hex(t: &[u8], i: &mut usize, out: &mut String) {
    *i += 1;
    let mut nibbles: Vec<u8> = Vec::new();
    while *i < t.len() {
        let b = t[*i];
        if b == b'>' {
            *i += 1;
            break;
        }
        if !b.is_ascii_whitespace() {
            let v = match b {
                b'0'..=b'9' => Some(b - b'0'),
                b'a'..=b'f' => Some(b - b'a' + 10),
                b'A'..=b'F' => Some(b - b'A' + 10),
                _ => None,
            };
            if let Some(n) = v {
                nibbles.push(n);
            }
        }
        *i += 1;
    }
    if nibbles.is_empty() {
        return;
    }
    if nibbles.len() % 2 == 1 {
        nibbles.push(0);
    }
    let bytes: Vec<u8> = nibbles.chunks_exact(2).map(|c| (c[0] << 4) | c[1]).collect();
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let units: Vec<u16> = bytes[2..].chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        out.push_str(&String::from_utf16_lossy(&units));
    } else {
        for b in bytes {
            out.push(pdf_char(b));
        }
    }
}

fn read_pdf_num(t: &[u8], i: &mut usize) -> f32 {
    let s = *i;
    *i += 1;
    while *i < t.len() && (t[*i] == b'.' || t[*i].is_ascii_digit()) {
        *i += 1;
    }
    std::str::from_utf8(&t[s..*i]).ok().and_then(|x| x.parse().ok()).unwrap_or(0.0)
}

/// Junta as strings dos operadores de texto (`Tj`, `TJ`, hex `<...>`, `Td`/`TD`/`Tm`/`T*`/`ET`).
fn text_ops(t: &[u8], out: &mut Vec<String>) {
    let mut line = String::new();
    let mut nums: Vec<f32> = Vec::new();
    let mut y: Option<f32> = None;
    let mut i = 0;
    let push = |line: &mut String, out: &mut Vec<String>| {
        if !line.trim().is_empty() {
            out.push(line.trim().to_string());
        }
        line.clear();
    };
    while i < t.len() {
        let c = t[i];
        if c == b'(' {
            read_pdf_literal(t, &mut i, &mut line);
            nums.clear();
        } else if c == b'<' {
            if t.get(i + 1) == Some(&b'<') {
                i += 2;
            } else {
                read_pdf_hex(t, &mut i, &mut line);
                nums.clear();
            }
        } else if c == b'>' && t.get(i + 1) == Some(&b'>') {
            i += 2;
        } else if c == b'[' {
            i += 1;
            let mut had_str = false;
            let mut need_space = false;
            while i < t.len() && t[i] != b']' {
                let b = t[i];
                if b == b'<' && t.get(i + 1) == Some(&b'<') {
                    i += 2;
                } else if b == b'>' && t.get(i + 1) == Some(&b'>') {
                    i += 2;
                } else if b == b'(' || b == b'<' {
                    let mut seg = String::new();
                    if b == b'(' {
                        read_pdf_literal(t, &mut i, &mut seg);
                    } else {
                        read_pdf_hex(t, &mut i, &mut seg);
                    }
                    if need_space && !seg.is_empty() && !seg.starts_with(' ') && !line.is_empty() && !line.ends_with(' ') {
                        line.push(' ');
                    }
                    line.push_str(&seg);
                    if !seg.is_empty() {
                        had_str = true;
                        need_space = false;
                    }
                } else if b == b'-' || b == b'+' || b == b'.' || b.is_ascii_digit() {
                    let adj = read_pdf_num(t, &mut i);
                    if had_str && adj < -120.0 {
                        need_space = true;
                    }
                } else {
                    i += 1;
                }
            }
            if i < t.len() && t[i] == b']' {
                i += 1;
            }
            nums.clear();
        } else if c == b'-' || c == b'.' || c.is_ascii_digit() {
            nums.push(read_pdf_num(t, &mut i));
        } else if c.is_ascii_alphabetic() || c == b'*' {
            let s = i;
            i += 1;
            while i < t.len() && (t[i].is_ascii_alphabetic() || t[i] == b'*') {
                i += 1;
            }
            let op = &t[s..i];
            let brk = match op {
                b"Td" | b"TD" if nums.len() >= 2 => nums[nums.len() - 1] != 0.0,
                b"Tm" if nums.len() >= 6 => {
                    let ny = nums[nums.len() - 1];
                    let b = y != Some(ny);
                    y = Some(ny);
                    b
                }
                b"T*" | b"ET" => true,
                _ => false,
            };
            if brk {
                push(&mut line, out);
            } else if matches!(op, b"Td" | b"TD") && !line.is_empty() && !line.ends_with(' ') {
                line.push(' ');
            }
            nums.clear();
        } else {
            i += 1;
        }
    }
    push(&mut line, out);
}

/// Os itens de "Open Issues in Version" das notas (a última ocorrência: a primeira é o índice).
pub fn open_issues(text: &str) -> Vec<String> {
    let lines: Vec<String> = text.lines().map(|l| l.split_whitespace().collect::<Vec<_>>().join(" ")).collect();
    let squash = |l: &str| l.replace(' ', "").to_lowercase();
    let Some(start) = lines.iter().rposition(|l| squash(l).contains("openissuesinversion")) else { return Vec::new() };
    let mut items: Vec<String> = Vec::new();
    for l in &lines[start + 1..] {
        if squash(l).contains("issuesnotcaused") || squash(l).contains("openissuesinversion") {
            break;
        }
        if l.starts_with("RN -") || l.starts_with("Release") || l.contains("Driver for Windows, Version") || l.is_empty() {
            continue;
        }
        if let Some(item) = l.strip_prefix("> ").or_else(|| l.strip_prefix('>')) {
            items.push(item.trim().to_string());
        } else if let Some(last) = items.last_mut() {
            last.push(' ');
            last.push_str(l);
        }
    }
    items.retain(|i| i != "N/A" && !i.is_empty());
    items
}

fn nv_official(d: &Driver) -> Result<Vec<String>, ()> {
    if d.notes.is_empty() {
        return Err(());
    }
    super::update::download(&d.notes).map(|pdf| open_issues(&pdf_text(&pdf)))
}

/// Página "release health" da versão instalada do Windows.
fn release_health_url() -> String {
    use super::reg::{text, Hive};
    let dv = text(Hive::Machine, r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", "DisplayVersion").unwrap_or_default().to_lowercase();
    let os = if win_build() >= 22000 { 11 } else { 10 };
    format!("https://learn.microsoft.com/en-us/windows/release-health/status-windows-{os}-{}", dv.trim())
}

fn strip_tags(s: &str) -> String {
    let mut out = String::new();
    let mut tag = false;
    for c in s.chars() {
        match c {
            '<' => tag = true,
            '>' => {
                tag = false;
                out.push(' ');
            }
            _ if !tag => out.push(c),
            _ => {}
        }
    }
    let out = out.replace("&amp;", "&").replace("&quot;", "\"").replace("&#39;", "'").replace("&lt;", "<").replace("&gt;", ">").replace("&nbsp;", " ");
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Os "known issues" da página: "título (KB, situação)".
pub fn parse_known(html: &str) -> Vec<String> {
    let Some(s) = html.find("id=\"known-issues\"") else { return Vec::new() };
    let body = &html[s..];
    let body = &body[..body.find("</table>").unwrap_or(body.len())];
    let mut out = Vec::new();
    for row in body.split("<tr").skip(1) {
        let cells: Vec<&str> = row.split("<td").skip(1).collect();
        if cells.len() < 3 {
            continue;
        }
        let title = cells[0].split("<b>").nth(1).and_then(|t| t.split("</b>").next()).map(strip_tags).unwrap_or_default();
        let kb = strip_tags(cells[1].split_once('>').map_or("", |x| x.1)).split_whitespace().find(|w| w.starts_with("KB")).unwrap_or_default().to_string();
        let status = strip_tags(cells[2].split_once('>').map_or("", |x| x.1));
        if !title.is_empty() {
            out.push(format!("{title} ({})", [kb, status].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(", ")));
        }
    }
    out
}

fn win_official() -> Result<Vec<String>, ()> {
    http_text(&release_health_url()).map(|h| parse_known(&h)).ok_or(())
}

/// O idioma da tela, para a IA escrever os bugs nele.
fn lang_name() -> &'static str {
    use crate::i18n::*;
    match lang() {
        PT => "Brazilian Portuguese",
        ES => "Spanish",
        RU => "Russian",
        ZH => "Simplified Chinese",
        _ => "English",
    }
}

const ANSWER: &str = "Answer ONLY with one JSON object, no other text: {\"bugs\":[{\"text\":\"short description\",\"severity\":\"high|medium|low\"}],\"ok_percent\":0-100,\"recommend\":true|false,\"sources\":[\"url\", ...]}. ok_percent is your estimate of the share of users without problems, from how many complain. recommend is whether a typical gamer should install it now. List the problems that affect this release, including ones that started in earlier releases and are still reported for it: crashes, stutter and black screens, but also background problems such as excessive SSD or disk writes, high CPU or power use at idle, and broken features. Do not drop a problem because only news sites report it or because the vendor has not confirmed it (then say \"unconfirmed\" in the text). Most serious first, at most 8.";

pub fn nv_prompt(version: &str, installed: &str, official: &[String]) -> String {
    format!(
        "You are checking if NVIDIA GeForce Game Ready driver {version} for Windows is safe to install (the user has {installed}). Run several web searches: the r/nvidia megathread titled \"Game Ready Driver {version} FAQ/Discussion\"; tech news from the last 30 days about NVIDIA driver {version} and about problems in recent NVIDIA drivers (TechPowerUp, Wccftech, Tom's Hardware, VideoCardz, Notebookcheck, PC Gamer, Neowin); then the NVIDIA forums driver feedback thread, Guru3D and Overclockers. NVIDIA lists these open issues: {}. Write bug texts in {}. {ANSWER}",
        if official.is_empty() { "none".into() } else { official.join("; ") },
        lang_name()
    )
}

pub fn win_prompt(updates: &[&WinUpd], known: &[String]) -> String {
    let list: Vec<String> = updates.iter().map(|u| u.title.clone()).collect();
    format!(
        "You are checking if these pending Windows updates are safe to install on a gaming PC ({}): {}. Run several web searches: the r/Windows11 (or r/Windows10) megathread titled \"Cumulative Updates <release date>\" for this month; tech news from the last 30 days about these KBs and about problems in recent Windows updates (Windows Latest, BleepingComputer, Neowin, Windows Central, Tom's Hardware, The Register); then Microsoft Q&A and other recent discussions. Microsoft lists these known issues: {}. Write bug texts in {}. {ANSWER}",
        if win_build() >= 22000 { "Windows 11" } else { "Windows 10" },
        list.join("; "),
        if known.is_empty() { "none".into() } else { known.join("; ") },
        lang_name()
    )
}

/// Busca no Reddit para abrir no navegador (o Reddit não deixa ler sem login).
pub fn reddit_nv(version: &str) -> String {
    format!("https://www.reddit.com/r/nvidia/search/?q=Game+Ready+Driver+{version}&restrict_sr=1&sort=new")
}

pub fn reddit_win() -> String {
    let sub = if win_build() >= 22000 { "Windows11" } else { "Windows10" };
    format!("https://www.reddit.com/r/{sub}/search/?q=Cumulative+Updates&restrict_sr=1&sort=new")
}

/// Modelos em ordem: o 2.5 Flash e o Flash-Lite têm a busca grátis (500 por dia); o "latest" é o
/// substituto quando eles saírem do ar.
const MODELS: [&str; 3] = ["gemini-2.5-flash", "gemini-2.5-flash-lite", "gemini-flash-latest"];

/// As IAs marcadas em `mask` que têm chave (`keys` na ordem de `ALL`), na ordem de `ALL`. Só o Gemini
/// é grátis: uma IA paga desmarcada nunca é chamada.
pub fn chosen(mask: u8, keys: [&str; 4]) -> Vec<(Ai, String)> {
    ALL.into_iter()
        .zip(keys)
        .filter(|(a, k)| mask & a.bit() != 0 && !k.trim().is_empty())
        .map(|(a, k)| (a, k.trim().to_string()))
        .collect()
}

/// As IAs marcadas na `Config` que têm chave, na ordem de `ALL`.
pub fn keys_of(cfg: &crate::config::Config) -> Vec<(Ai, String)> {
    chosen(cfg.safe_ais, [&cfg.safe_key, &cfg.safe_ds_key, &cfg.safe_claude_key, &cfg.safe_gpt_key])
}

/// Versão sem alocação para checagem no ciclo de pintura.
pub fn has_keys(cfg: &crate::config::Config) -> bool {
    ALL.into_iter()
        .zip([&cfg.safe_key, &cfg.safe_ds_key, &cfg.safe_claude_key, &cfg.safe_gpt_key])
        .any(|(a, k)| cfg.safe_ais & a.bit() != 0 && !k.trim().is_empty())
}

/// Pergunta a uma IA; `search` liga a busca na web. Devolve o texto e as páginas que ela leu. A chave
/// vai só no cabeçalho, nunca no log nem no endereço.
pub fn ask(ai: Ai, key: &str, prompt: &str, search: bool) -> Result<(String, Vec<String>), String> {
    match ai {
        Ai::Gemini => gemini(key, prompt, search),
        Ai::DeepSeek => deepseek(key, prompt, search),
        Ai::Claude => claude(key, prompt, search),
        Ai::ChatGpt => chatgpt(key, prompt, search),
    }
}

fn gemini(key: &str, prompt: &str, search: bool) -> Result<(String, Vec<String>), String> {
    let mut body = serde_json::json!({"contents":[{"parts":[{"text":prompt}]}]});
    if search {
        body["tools"] = serde_json::json!([{"google_search":{}}]);
    }
    let body = body.to_string();
    let headers = format!("x-goog-api-key: {}\r\nContent-Type: application/json\r\n", key.trim());
    let mut last = String::new();
    for m in MODELS {
        let url = format!("https://generativelanguage.googleapis.com/v1beta/models/{m}:generateContent");
        let Ok((status, text)) = super::update::post(&url, &headers, &body) else { return Err("rede".into()) };
        match status {
            200 => return gemini_text(&text).ok_or_else(|| "resposta".into()),
            404 => last = "modelo".into(),
            429 => return Err("limite".into()),
            400 | 401 | 403 => return Err("chave".into()),
            s => return Err(format!("http {s}")),
        }
    }
    Err(last)
}

/// O texto da resposta do Gemini e as páginas da busca.
pub fn gemini_text(json: &str) -> Option<(String, Vec<String>)> {
    let v: Value = serde_json::from_str(json).ok()?;
    let cand = &v["candidates"][0];
    let text = cand["content"]["parts"].as_array()?.iter().filter_map(|p| p["text"].as_str()).collect();
    let pages = cand["groundingMetadata"]["groundingChunks"].as_array().map(|a| a.iter().filter_map(|c| c["web"]["uri"].as_str()).map(str::to_string).collect()).unwrap_or_default();
    Some((text, pages))
}

/// O DeepSeek pesquisa sozinho no servidor (busca e leitura de páginas) e devolve tudo numa resposta.
/// Com o raciocínio ligado (o padrão) a busca é a profunda; a junção, sem busca, vai sem raciocínio.
fn deepseek(key: &str, prompt: &str, search: bool) -> Result<(String, Vec<String>), String> {
    let mut body = serde_json::json!({"model":"deepseek-flash","messages":[{"role":"user","content":prompt}]});
    if search {
        body["tools"] = serde_json::json!([{"type":"deepseek_web_search"},{"type":"deepseek_read_url"}]);
    } else {
        body["thinking"] = serde_json::json!({"type":"disabled"});
    }
    let headers = format!("Authorization: Bearer {}\r\nContent-Type: application/json\r\n", key.trim());
    let Ok((status, text)) = super::update::post("https://api.deepseek.com/chat/completions", &headers, &body.to_string()) else { return Err("rede".into()) };
    match status {
        200 => deepseek_text(&text).ok_or_else(|| "resposta".into()),
        401 => Err("chave".into()),
        402 => Err("saldo".into()),
        429 => Err("limite".into()),
        s => Err(format!("http {s}")),
    }
}

/// O texto da resposta do DeepSeek e as páginas citadas. Antes do JSON vêm quebras de linha (ele as
/// manda enquanto pesquisa), e um erro depois do 200 vem no corpo, sem `choices`.
pub fn deepseek_text(json: &str) -> Option<(String, Vec<String>)> {
    let v: Value = serde_json::from_str(json.trim()).ok()?;
    let m = &v["choices"][0]["message"];
    let text = m["content"].as_str().filter(|t| !t.trim().is_empty())?.to_string();
    let pages = m["annotations"].as_array().map(|a| a.iter().filter_map(|c| c["url_citation"]["url"].as_str()).map(str::to_string).collect()).unwrap_or_default();
    Some((text, pages))
}

const CLAUDE_MODEL: &str = "claude-haiku-5-5";

/// O Claude (Haiku) pesquisa com a busca da Anthropic, no servidor, e responde numa chamada. Se a busca
/// passa do limite de voltas do servidor (`pause_turn`), a chamada segue com a resposta parcial.
fn claude(key: &str, prompt: &str, search: bool) -> Result<(String, Vec<String>), String> {
    let mut body = serde_json::json!({"model":CLAUDE_MODEL,"max_tokens":16000,"messages":[{"role":"user","content":prompt}]});
    if search {
        body["tools"] = serde_json::json!([{"type":"web_search_20250305","name":"web_search","max_uses":8}]);
    } else {
        body["thinking"] = serde_json::json!({"type":"disabled"});
    }
    let headers = format!("x-api-key: {}\r\nanthropic-version: 2026-10-21\r\nContent-Type: application/json\r\n", key.trim());
    for _ in 0..3 {
        let Ok((status, text)) = super::update::post("https://api.anthropic.com/v1/messages", &headers, &body.to_string()) else { return Err("rede".into()) };
        match status {
            200 => {}
            401 | 403 => return Err("chave".into()),
            402 => return Err("saldo".into()),
            400 if text.contains("credit balance") => return Err("saldo".into()),
            404 => return Err("modelo".into()),
            429 => return Err("limite".into()),
            s => return Err(format!("http {s}")),
        }
        let v: Value = serde_json::from_str(&text).map_err(|_| "resposta".to_string())?;
        if v["stop_reason"] != "pause_turn" {
            return claude_text(&v).ok_or_else(|| "resposta".into());
        }
        if let Some(m) = body["messages"].as_array_mut() {
            m.push(serde_json::json!({"role":"assistant","content":v["content"]}));
        }
    }
    Err("resposta".into())
}

/// O texto da resposta do Claude e as páginas citadas (sem repetir). Uma recusa vem sem texto.
pub fn claude_text(v: &Value) -> Option<(String, Vec<String>)> {
    let blocks = v["content"].as_array()?.iter().filter(|b| b["type"] == "text");
    let mut text = String::new();
    let mut pages: Vec<String> = Vec::new();
    for b in blocks {
        text += b["text"].as_str().unwrap_or("");
        for u in b["citations"].as_array().into_iter().flatten().filter_map(|c| c["url"].as_str()) {
            if !pages.iter().any(|p| p == u) {
                pages.push(u.to_string());
            }
        }
    }
    (!text.trim().is_empty()).then_some((text, pages))
}

const GPT_MODEL: &str = "gpt-5-mini";

/// O ChatGPT pesquisa com a busca da OpenAI (API Responses), no servidor, e responde numa chamada.
fn chatgpt(key: &str, prompt: &str, search: bool) -> Result<(String, Vec<String>), String> {
    let mut body = serde_json::json!({"model":GPT_MODEL,"input":prompt,"reasoning":{"effort":"low"}});
    if search {
        body["tools"] = serde_json::json!([{"type":"web_search"}]);
    }
    let headers = format!("Authorization: Bearer {}\r\nContent-Type: application/json\r\n", key.trim());
    let Ok((status, text)) = super::update::post("https://api.openai.com/v1/responses", &headers, &body.to_string()) else { return Err("rede".into()) };
    match status {
        200 => chatgpt_text(&text).ok_or_else(|| "resposta".into()),
        401 => Err("chave".into()),
        404 => Err("modelo".into()),
        // O 429 serve para o limite por minuto e para a conta sem crédito.
        429 if ["quota", "credit", "spend_limit", "usage_limit"].iter().any(|w| text.contains(w)) => Err("saldo".into()),
        429 => Err("limite".into()),
        s => Err(format!("http {s}")),
    }
}

/// O texto da resposta do ChatGPT (os itens "message" da saída) e as páginas citadas.
pub fn chatgpt_text(json: &str) -> Option<(String, Vec<String>)> {
    let v: Value = serde_json::from_str(json).ok()?;
    let parts: Vec<&Value> = v["output"].as_array()?.iter().filter(|o| o["type"] == "message").flat_map(|o| o["content"].as_array().into_iter().flatten()).filter(|c| c["type"] == "output_text").collect();
    let text: String = parts.iter().filter_map(|c| c["text"].as_str()).collect();
    let mut pages: Vec<String> = Vec::new();
    for u in parts.iter().flat_map(|c| c["annotations"].as_array().into_iter().flatten()).filter(|a| a["type"] == "url_citation").filter_map(|a| a["url"].as_str()) {
        if !pages.iter().any(|p| p == u) {
            pages.push(u.to_string());
        }
    }
    (!text.trim().is_empty()).then_some((text, pages))
}

fn sev(s: &str) -> Sev {
    match s.to_lowercase().as_str() {
        "high" | "grave" | "critical" | "severe" => Sev::High,
        "low" | "baixo" | "minor" => Sev::Low,
        _ => Sev::Medium,
    }
}

fn scan_object_end(bytes: &[u8], start: usize) -> Option<usize> {
    let (mut depth, mut in_str, mut escaped) = (0usize, false, false);
    for (idx, &b) in bytes.iter().enumerate().skip(start) {
        if in_str {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_str = false;
            }
        } else {
            match b {
                b'"' => in_str = true,
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(idx);
                    }
                }
                _ => {}
            }
        }
    }
    None
}

fn balanced_json_in(s: &str) -> Option<Value> {
    let bytes = s.as_bytes();
    let mut last_valid: Option<Value> = None;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'{' {
            if let Some(end) = scan_object_end(bytes, i) {
                if let Some(cand) = s.get(i..=end) {
                    if let Ok(v) = serde_json::from_str::<Value>(cand) {
                        if v.is_object() {
                            last_valid = Some(v);
                            i = end + 1;
                            continue;
                        }
                    }
                }
            }
        }
        i += 1;
    }
    last_valid
}

fn fenced_blocks(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while let Some(open_rel) = text[pos..].find("```") {
        let after_open = pos + open_rel + 3;
        let Some(close_rel) = text[after_open..].find("```") else { break };
        let close = after_open + close_rel;
        let content_start = match text[after_open..close].find('\n') {
            Some(nl) => after_open + nl + 1,
            None => after_open,
        };
        out.push(&text[content_start..close]);
        pos = close + 3;
    }
    out
}

/// O objeto JSON pedido no texto (suporta blocos markdown e chaves extras na prosa ao redor).
pub fn json_in(text: &str) -> Option<Value> {
    for block in fenced_blocks(text).into_iter().rev() {
        if let Some(v) = balanced_json_in(block) {
            return Some(v);
        }
    }
    balanced_json_in(text)
}

/// Teste rápido da chave da IA (sem busca na web).
pub fn test_key(ai: Ai, key: &str) -> Result<(), String> {
    let k = key.trim();
    if k.is_empty() {
        return Err("chave".into());
    }
    let (text, _) = ask(ai, k, "Reply ONLY with JSON: {\"ok\":true}", false)?;
    if json_in(&text).is_some() || text.to_lowercase().contains("ok") {
        Ok(())
    } else {
        Err("resposta".into())
    }
}

fn bugs_of(r: &Value) -> Vec<Bug> {
    r["bugs"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|b| {
                    let t = b["text"].as_str().or(b.as_str())?.trim();
                    (!t.is_empty()).then(|| Bug { text: t.to_string(), sev: sev(b["severity"].as_str().unwrap_or("")) })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// O veredito no texto da IA; as páginas da busca valem como fontes quando ela não cita nenhuma.
pub fn parse_verdict(text: &str, pages: Vec<String>) -> Option<Verdict> {
    let r = json_in(text)?;
    let ok_pct = r["ok_percent"].as_f64().or_else(|| r["ok_percent"].as_str().and_then(|s| s.trim_end_matches('%').parse().ok()))?.clamp(0.0, 100.0).round() as u8;
    let recommend = r["recommend"].as_bool().unwrap_or(false);
    let mut sources: Vec<String> = r["sources"].as_array().map(|a| a.iter().filter_map(|s| s.as_str()).filter(|s| s.starts_with("http")).map(str::to_string).collect()).unwrap_or_default();
    if sources.is_empty() {
        sources = pages;
    }
    sources.truncate(8);
    Some(Verdict { bugs: bugs_of(&r), ok_pct, recommend, sources, views: Vec::new() })
}

fn research(ai: Ai, key: &str, prompt: &str) -> Result<Verdict, String> {
    let (text, pages) = ask(ai, key, prompt, true)?;
    parse_verdict(&text, pages).ok_or_else(|| "resposta".into())
}

/// A IA junta as listas de problemas das pesquisas, sem buscar de novo.
fn merge_bugs(ai: Ai, key: &str, got: &[(Ai, Verdict)]) -> Option<Vec<Bug>> {
    let lists: Vec<Value> = got.iter().map(|(a, v)| serde_json::json!({"ai": a.name(), "bugs": v.bugs.iter().map(|b| serde_json::json!({"text": b.text, "severity": format!("{:?}", b.sev).to_lowercase()})).collect::<Vec<_>>()})).collect();
    let prompt = format!(
        "Several AIs researched the same update and listed its problems. Merge the lists into one: join entries that describe the same problem, keep every distinct problem and any \"unconfirmed\" mark, keep the language of the texts, most serious first, at most 10. Answer ONLY with one JSON object, no other text: {{\"bugs\":[{{\"text\":\"short description\",\"severity\":\"high|medium|low\"}}]}}. Lists: {}",
        Value::Array(lists)
    );
    let bugs = bugs_of(&json_in(&ask(ai, key, &prompt, false).ok()?.0)?);
    (!bugs.is_empty()).then_some(bugs)
}

/// Junta os vereditos das IAs: a média da estimativa, recomenda só se todas recomendam e as fontes de
/// todas. `bugs` é a lista que a IA juntou; sem ela, a união sem repetidos, os graves primeiro.
pub fn combine(got: &[(Ai, Verdict)], bugs: Option<Vec<Bug>>) -> Verdict {
    let n = got.len().max(1) as f32;
    let bugs = bugs.unwrap_or_else(|| {
        let mut all: Vec<Bug> = got.iter().flat_map(|(_, v)| v.bugs.iter().cloned()).collect();
        all.sort_by_key(|b| b.sev as u8);
        let mut seen = std::collections::HashSet::new();
        all.retain(|b| seen.insert(b.text.to_lowercase()));
        all.truncate(10);
        all
    });
    let mut sources: Vec<String> = Vec::new();
    for s in got.iter().flat_map(|(_, v)| &v.sources) {
        if !sources.contains(s) {
            sources.push(s.clone());
        }
    }
    sources.truncate(10);
    Verdict {
        bugs,
        ok_pct: (got.iter().map(|(_, v)| v.ok_pct as f32).sum::<f32>() / n).round() as u8,
        recommend: !got.is_empty() && got.iter().all(|(_, v)| v.recommend),
        sources,
        views: Vec::new(),
    }
}

/// A atualização pesa na lista do Windows: as definições do Defender saem várias vezes por dia.
fn counts(u: &WinUpd) -> bool {
    !u.definition && !u.hidden
}

/// Começa a acompanhar `name` se ele mudou; devolve se é novidade.
fn track(slot: &mut Option<Watch>, name: String, now: u64) -> bool {
    if slot.as_ref().is_some_and(|w| w.name == name) {
        return false;
    }
    *slot = Some(Watch { name, seen: now, ..Default::default() });
    true
}

/// Como `track`, mas a lista do Windows só é novidade quando entra um KB: quando só sai um (bloqueado
/// ou instalado), o veredito e a espera continuam valendo.
fn track_win(slot: &mut Option<Watch>, kbs: &[String], now: u64) -> bool {
    if let Some(w) = slot.as_mut().filter(|w| kbs.iter().all(|k| w.name.split(", ").any(|o| o == k))) {
        w.name = kbs.join(", ");
        return false;
    }
    track(slot, kbs.join(", "), now)
}

/// Roda o veredito de uma novidade: as fontes oficiais e, com chave, as IAs (juntas, ao mesmo tempo).
/// Uma IA que falha não derruba o veredito da outra; só quando todas falham a pesquisa volta a tentar.
/// Devolve `true` quando produziu um novo `Verdict`.
fn judge(w: &mut Watch, keys: &[(Ai, String)], official: impl FnOnce() -> Result<Vec<String>, ()>, prompt: impl FnOnce(&[String]) -> String, now: u64) -> bool {
    if let Ok(o) = official() {
        w.official = o;
    }
    if keys.is_empty() {
        w.judged = now;
        return false;
    }
    let p = prompt(&w.official);
    let res: Vec<(Ai, Result<Verdict, String>)> = std::thread::scope(|s| {
        let hs: Vec<_> = keys.iter().map(|(ai, k)| (*ai, s.spawn(|| research(*ai, k, &p)))).collect();
        hs.into_iter().map(|(ai, h)| (ai, h.join().unwrap_or_else(|_| Err("resposta".into())))).collect()
    });
    let mut views = Vec::new();
    let mut got = Vec::new();
    let mut err = String::new();
    for (ai, r) in res {
        match r {
            Ok(v) => {
                views.push(View { ai, ok_pct: v.ok_pct, recommend: v.recommend, error: String::new() });
                got.push((ai, v));
            }
            Err(e) => {
                crate::config::log(&format!("Atualizações seguras: o {} falhou ({e})", ai.name()));
                views.push(View { ai, error: e.clone(), ..Default::default() });
                if err.is_empty() {
                    err = format!("{}:{e}", ai.name());
                }
            }
        }
    }
    let Some(ai) = got.first().map(|(a, _)| *a) else {
        w.error = format!("{err}@{now}");
        return false;
    };
    let mut v = if got.len() == 1 {
        got.pop().map(|(_, v)| v).unwrap_or_default()
    } else {
        let key = keys.iter().find(|(a, _)| *a == ai).map_or("", |(_, k)| k.as_str());
        combine(&got, merge_bugs(ai, key, &got))
    };
    if keys.len() > 1 {
        v.views = views;
    }
    w.verdict = Some(v);
    w.error.clear();
    w.judged = now;
    true
}

const HISTORY_CAP: usize = 16;

pub fn record_history(history: &mut Vec<HistoryItem>, target: String, w: &Watch) {
    let Some(v) = &w.verdict else { return };
    let summary = match v.bugs.as_slice() {
        [] => String::new(),
        [one] => one.text.clone(),
        [first, rest @ ..] => format!("{} (+{})", first.text, rest.len()),
    };
    history.retain(|h| h.target != target);
    history.insert(
        0,
        HistoryItem {
            target,
            judged: w.judged,
            ok_pct: v.ok_pct,
            recommend: v.recommend,
            summary,
        },
    );
    history.truncate(HISTORY_CAP);
}

fn is_dash_line(s: &str) -> bool {
    let t = s.trim();
    t.len() >= 10 && t.chars().all(|c| c == '-')
}

fn char_display_width(c: char) -> usize {
    let u = c as u32;
    if matches!(
        u,
        0x1100..=0x115F
            | 0x2329..=0x232A
            | 0x2E80..=0x303E
            | 0x3040..=0xA4CF
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE19
            | 0xFE30..=0xFE6F
            | 0xFF00..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x20000..=0x2FFFD
            | 0x30000..=0x3FFFD
    ) {
        2
    } else {
        1
    }
}

/// Colunas de cabeçalho tabular do Winget separadas por >= 2 espaços (preserva cabeçalhos compostos como "Pin type" / "Tipo de pino").
fn header_col_starts(header: &str, min_cols: usize) -> Option<Vec<usize>> {
    let mut starts = Vec::new();
    let mut col = 0usize;
    let mut spaces = 2usize;
    let mut started = false;
    for c in header.chars() {
        let w = char_display_width(c);
        if c == ' ' || c == '\t' {
            spaces += w;
        } else {
            if !started || spaces >= 2 {
                starts.push(col);
                started = true;
            }
            spaces = 0;
        }
        col += w;
    }
    (starts.len() >= min_cols).then_some(starts)
}

fn slice_cols(line: &str, starts: &[usize], idx: usize) -> String {
    let Some(&s) = starts.get(idx) else { return String::new() };
    let e = starts.get(idx + 1).copied().unwrap_or(usize::MAX);
    let mut out = String::new();
    let mut col = 0usize;
    for c in line.chars() {
        let w = char_display_width(c);
        if col >= e {
            break;
        }
        if col >= s {
            out.push(c);
        }
        col += w;
    }
    out.trim().to_string()
}

/// Valida um ID de pacote Winget antes de passar como argumento CLI (`--id <id> --exact`),
/// bloqueando flags iniciadas por `-`, espaços/caracteres de controle e IDs truncados (`…`/`...`).
pub(crate) fn valid_winget_id(id: &str) -> bool {
    let t = id.trim();
    !t.is_empty()
        && !t.starts_with('-')
        && !t.ends_with('…')
        && !t.ends_with("...")
        && !t.chars().any(|c| c.is_whitespace() || c.is_control())
}

fn is_winget_footer(line: &str) -> bool {
    let low = line.trim().to_lowercase();
    low.contains("upgrades available")
        || low.contains("upgrade available")
        || low.contains("atualizações disponíveis")
        || low.contains("atualização disponível")
        || low.contains("actualizaciones disponibles")
        || low.contains("require explicit targeting")
        || low.contains("exigem direcionamento explícito")
}

/// Faz o parsing da saída tabular de `winget upgrade --include-pinned`, preservando UTF-8,
/// colunas com largura CJK/fullwidth e cabeçalhos compostos, ignorando spinners `\r` e rodapés.
pub fn parse_winget_upgrade(output: &str) -> Vec<AppUpd> {
    let output = output.trim_start_matches('\u{FEFF}');
    let lines: Vec<String> = output
        .split('\n')
        .map(|raw| {
            let trimmed = raw.trim_end_matches('\r');
            trimmed.rsplit('\r').next().unwrap_or("").to_string()
        })
        .collect();
    let mut out = Vec::new();
    let mut cols: Option<Vec<usize>> = None;
    let mut pinned_section = false;
    for idx in 0..lines.len() {
        let line = &lines[idx];
        let trimmed = line.trim();
        if is_dash_line(trimmed) {
            if let Some(prev) = idx.checked_sub(1).and_then(|p| lines.get(p)) {
                cols = header_col_starts(prev, 4);
            }
            continue;
        }
        if lines.get(idx + 1).is_some_and(|n| is_dash_line(n)) {
            continue;
        }
        if trimmed.is_empty() {
            cols = None;
            continue;
        }
        let low = trimmed.to_lowercase();
        if low.contains("pins that prevent") || low.contains("pinos que impedem") || low.contains("fixados que impedem") {
            pinned_section = true;
            cols = None;
            continue;
        }
        if low.contains("require explicit targeting") || low.contains("exigem direcionamento explícito") {
            pinned_section = false;
            cols = None;
            continue;
        }
        if is_winget_footer(trimmed) {
            cols = None;
            continue;
        }
        let Some(ref starts) = cols else { continue };
        let name = slice_cols(line, starts, 0);
        let id = slice_cols(line, starts, 1);
        let current = slice_cols(line, starts, 2);
        let available = slice_cols(line, starts, 3);
        let source = slice_cols(line, starts, 4);
        let pin_col = slice_cols(line, starts, 5);
        if name.is_empty() || id.is_empty() || available.is_empty() || id.chars().all(|c| c == '-') {
            continue;
        }
        out.push(AppUpd {
            name,
            id,
            current,
            available,
            source,
            pinned: pinned_section || !pin_col.is_empty(),
        });
    }
    out
}

/// Faz o parsing de `winget pin list` para recuperar todos os IDs fixados (inclusive pinos padrão não bloqueantes).
pub fn parse_winget_pin_list(output: &str) -> std::collections::HashSet<String> {
    let output = output.trim_start_matches('\u{FEFF}');
    let lines: Vec<String> = output
        .split('\n')
        .map(|raw| {
            let trimmed = raw.trim_end_matches('\r');
            trimmed.rsplit('\r').next().unwrap_or("").to_string()
        })
        .collect();
    let mut ids = std::collections::HashSet::new();
    let mut cols: Option<Vec<usize>> = None;
    for idx in 0..lines.len() {
        let line = &lines[idx];
        let trimmed = line.trim();
        if is_dash_line(trimmed) {
            if let Some(prev) = idx.checked_sub(1).and_then(|p| lines.get(p)) {
                cols = header_col_starts(prev, 2);
            }
            continue;
        }
        if lines.get(idx + 1).is_some_and(|n| is_dash_line(n)) {
            continue;
        }
        if trimmed.is_empty() {
            cols = None;
            continue;
        }
        let Some(ref starts) = cols else { continue };
        let id = slice_cols(line, starts, 1);
        if valid_winget_id(&id) && !id.chars().all(|c| c == '-') {
            ids.insert(id.to_ascii_lowercase());
        }
    }
    ids
}

struct JobGuard(windows::Win32::Foundation::HANDLE);

impl JobGuard {
    fn kill_on_close(child: &std::process::Child) -> Option<Self> {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::System::JobObjects::*;
        unsafe {
            let h = CreateJobObjectW(None, None).ok()?;
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                h,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                std::mem::size_of_val(&info) as u32,
            )
            .is_ok()
                && AssignProcessToJobObject(h, HANDLE(child.as_raw_handle())).is_ok();
            if ok {
                Some(Self(h))
            } else {
                let _ = windows::Win32::Foundation::CloseHandle(h);
                None
            }
        }
    }

    fn terminate(&self) {
        use windows::Win32::System::JobObjects::TerminateJobObject;
        unsafe {
            let _ = TerminateJobObject(self.0, 1);
        }
    }

    /// Em saída limpa, desarma `KILL_ON_JOB_CLOSE` para não matar apps relançados pelo instalador.
    fn disarm(&self) {
        use windows::Win32::System::JobObjects::*;
        unsafe {
            let info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            let _ = SetInformationJobObject(
                self.0,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                std::mem::size_of_val(&info) as u32,
            );
        }
    }
}

impl Drop for JobGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

fn spawn_pipe_reader(pipe: Option<impl std::io::Read + Send + 'static>, name: &str) -> std::sync::mpsc::Receiver<Vec<u8>> {
    const MAX_CAPTURE: usize = 2 * 1024 * 1024;
    let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(1);
    if let Some(mut p) = pipe {
        let _ = std::thread::Builder::new().name(name.into()).spawn(move || {
            let mut buf = Vec::new();
            let mut tmp = [0u8; 8192];
            loop {
                match p.read(&mut tmp) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if buf.len() < MAX_CAPTURE {
                            let take = n.min(MAX_CAPTURE - buf.len());
                            buf.extend_from_slice(&tmp[..take]);
                        }
                    }
                }
            }
            let _ = tx.send(buf);
        });
    } else {
        let _ = tx.send(Vec::new());
    }
    rx
}

fn run_winget(args: &[&str], timeout_secs: u64) -> Result<(i32, String, String), String> {
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::time::Duration;
    use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows::Win32::System::Threading::WaitForSingleObject;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let exe = super::system_tool("winget");
    if exe.as_os_str().is_empty() || !exe.is_absolute() {
        return Err("winget_missing".to_string());
    }
    let mut child = Command::new(&exe)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { "winget_missing".to_string() } else { format!("spawn: {e}") })?;

    let job = JobGuard::kill_on_close(&child);
    let rx_out = spawn_pipe_reader(child.stdout.take(), "wg-out");
    let rx_err = spawn_pipe_reader(child.stderr.take(), "wg-err");

    let timeout_ms = (timeout_secs.saturating_mul(1000)).min(u32::MAX as u64 - 1) as u32;
    let wait = unsafe { WaitForSingleObject(HANDLE(child.as_raw_handle()), timeout_ms) };
    if wait != WAIT_OBJECT_0 {
        if let Some(ref j) = job {
            j.terminate();
        }
        drop(job);
        let _ = child.kill();
        let _ = child.wait();
        return Err(if wait == WAIT_TIMEOUT { "timeout".into() } else { format!("wait: {}", wait.0) });
    }
    if let Some(ref j) = job {
        j.disarm();
    }
    drop(job);
    let status = child.wait().map_err(|e| format!("wait: {e}"))?;
    let out_bytes = rx_out.recv_timeout(Duration::from_millis(250)).unwrap_or_default();
    let err_bytes = rx_err.recv_timeout(Duration::from_millis(250)).unwrap_or_default();
    let out = String::from_utf8_lossy(&out_bytes).into_owned();
    let err = String::from_utf8_lossy(&err_bytes).into_owned();
    Ok((status.code().unwrap_or(-1), out, err))
}

fn winget_pinned_ids() -> std::collections::HashSet<String> {
    match run_winget(&["pin", "list", "--accept-source-agreements", "--disable-interactivity"], 20) {
        Ok((_, out, _)) => parse_winget_pin_list(&out),
        Err(_) => std::collections::HashSet::new(),
    }
}

pub fn winget_outdated() -> Result<Vec<AppUpd>, String> {
    let (code, out, err) = run_winget(
        &["upgrade", "--include-pinned", "--accept-source-agreements", "--disable-interactivity"],
        45,
    )?;
    let mut parsed = parse_winget_upgrade(&out);
    if !parsed.is_empty() {
        let pinned = winget_pinned_ids();
        if !pinned.is_empty() {
            for a in &mut parsed {
                if pinned.contains(&a.id.to_ascii_lowercase()) {
                    a.pinned = true;
                }
            }
        }
        return Ok(parsed);
    }
    if code == 0 {
        return Ok(parsed);
    }
    let low = out.to_lowercase();
    let err_low = err.to_lowercase();
    if code == 0x8A15_0014u32 as i32
        || low.contains("no installed package")
        || low.contains("no applicable update")
        || low.contains("nenhum pacote")
        || low.contains("nenhuma atualização")
        || err_low.contains("no installed package")
    {
        return Ok(Vec::new());
    }
    Err(format!("winget {code:#x}"))
}

fn winget_err(code: i32, out: &str, err: &str) -> String {
    let pick_last = |s: &str| -> Option<String> {
        s.split('\n')
            .filter_map(|raw| {
                let clean = raw.trim_end_matches('\r').rsplit('\r').next().unwrap_or("").trim();
                (!clean.is_empty() && !matches!(clean, "-" | "\\" | "|" | "/")).then(|| clean.to_string())
            })
            .last()
    };
    pick_last(err).or_else(|| pick_last(out)).unwrap_or_else(|| format!("winget {code:#x}"))
}

fn winget_upgrade_exit_ok(code: i32) -> bool {
    matches!(code, 0 | 3010 | 1641) || code == 0x8A15_010Au32 as i32
}

pub fn winget_upgrade_app(id: &str, source: &str) -> Result<(), String> {
    let id = id.trim();
    if !valid_winget_id(id) {
        return Err("id inválido".into());
    }
    let mut args = vec![
        "upgrade",
        "--id",
        id,
        "--exact",
        "--silent",
        "--accept-package-agreements",
        "--accept-source-agreements",
        "--disable-interactivity",
    ];
    let src = source.trim();
    if matches!(src, "winget" | "msstore") {
        args.push("--source");
        args.push(src);
    }
    let (code, out, err) = run_winget(&args, 300)?;
    if winget_upgrade_exit_ok(code) { Ok(()) } else { Err(winget_err(code, &out, &err)) }
}

pub fn winget_set_pin(id: &str, pin: bool) -> Result<(), String> {
    let id = id.trim();
    if !valid_winget_id(id) {
        return Err("id inválido".into());
    }
    let sub = if pin { "add" } else { "remove" };
    let (code, out, err) = run_winget(
        &["pin", sub, "--id", id, "--exact", "--accept-source-agreements", "--disable-interactivity"],
        15,
    )?;
    if code == 0 { Ok(()) } else { Err(winget_err(code, &out, &err)) }
}

/// Avisos que a conferência devolve para a tela.
pub enum Notice {
    NewDriver(String),
    NewWindows(usize),
    Verdict(String),
}

/// Uma conferência completa (de outra thread: é rede e COM). `force` pesquisa já, sem esperar os relatos.
pub fn run(mut st: State, keys: &[(Ai, String)], wait_h: u32, force: bool) -> (State, Vec<Notice>) {
    let now = now();
    let mut notes = Vec::new();
    st.checked = now;

    let prev_nv_ver = st.nv.as_ref().map(|w| w.name.clone());
    let prev_nv_has_off = st.nv.as_ref().is_some_and(|w| !w.official.is_empty());
    let prev_nv_due = st.nv.as_ref().is_some_and(|w| (force && w.verdict.is_none()) || waiting_done(w, wait_h, now));
    let prev_win_tracked = st.win.is_some();
    let prev_win_kbs = st.win.as_ref().map(|w| w.name.clone()).unwrap_or_default();
    let prev_win_has_off = st.win.as_ref().is_some_and(|w| !w.official.is_empty());
    let prev_win_due = st.win.as_ref().is_some_and(|w| (force && w.verdict.is_none()) || waiting_done(w, wait_h, now));

    let (nv_res, win_res, apps_res) = std::thread::scope(|s| {
        let h_nv = s.spawn(|| {
            let installed = super::drs::driver_version().map(version_text).unwrap_or_default();
            if installed.is_empty() {
                let (alt_name, alt_drv) = detect_alt_gpu();
                return (installed, alt_name, alt_drv, None, None, false);
            }
            let latest = nv_latest();
            let (prefetched_off, tried_off) = match &latest {
                Some(d) if newer(&d.version, &installed) => {
                    let cached = prev_nv_ver.as_deref() == Some(d.version.as_str()) && prev_nv_has_off && !prev_nv_due;
                    if cached { (None, false) } else { (nv_official(d).ok(), true) }
                }
                _ => (None, false),
            };
            (installed, String::new(), String::new(), latest, prefetched_off, tried_off)
        });
        let h_win = s.spawn(|| {
            let prefetch_win_off = prev_win_tracked && (force || !prev_win_has_off || prev_win_due);
            std::thread::scope(|ws| {
                let h_pend = ws.spawn(super::winupd::pending);
                let h_off = prefetch_win_off.then(|| ws.spawn(win_official));
                let pending = h_pend.join().unwrap_or_else(|_| Err("panic".into()));
                let mut off = h_off.and_then(|h| h.join().ok()).and_then(Result::ok);
                let mut tried_off = prefetch_win_off;
                if !tried_off {
                    if let Ok(ref list) = pending {
                        let has_counting = list.iter().any(counts);
                        let has_new_kb = list.iter().filter(|u| counts(u)).any(|u| {
                            let kb = if u.kb.is_empty() { u.title.as_str() } else { u.kb.as_str() };
                            !prev_win_kbs.split(", ").any(|o| o == kb)
                        });
                        if has_counting && (!prev_win_tracked || has_new_kb) {
                            off = win_official().ok();
                            tried_off = true;
                        }
                    }
                }
                (pending, off, tried_off)
            })
        });
        let h_apps = s.spawn(winget_outdated);
        (
            h_nv.join().unwrap_or_default(),
            h_win.join().unwrap_or_else(|_| (Err("panic".into()), None, false)),
            h_apps.join().unwrap_or_else(|_| Err("panic".into())),
        )
    });

    // Branch A: NVIDIA / Alt GPU
    let (installed, alt_name, alt_drv, latest_nv, nv_prefetched_off, nv_off_tried) = nv_res;
    st.installed = installed;
    st.alt_gpu_name = alt_name;
    st.alt_gpu_driver = alt_drv;
    if !st.installed.is_empty() {
        match latest_nv {
            Some(d) => {
                st.nv_error = false;
                if newer(&d.version, &st.installed) {
                    if track(&mut st.nv, d.version.clone(), now) {
                        notes.push(Notice::NewDriver(d.version.clone()));
                    }
                    if let (Some(w), Some(o)) = (st.nv.as_mut(), nv_prefetched_off) {
                        w.official = o;
                    }
                } else {
                    st.nv = None;
                }
                st.driver = Some(d);
            }
            None => st.nv_error = true,
        }
    } else {
        st.nv = None;
        st.driver = None;
        st.nv_error = false;
    }
    if let (Some(w), Some(d)) = (st.nv.as_mut(), st.driver.clone()) {
        if force && w.verdict.is_none() || waiting_done(w, wait_h, now) {
            let installed = st.installed.clone();
            let need_off = !nv_off_tried;
            let produced = judge(
                w,
                keys,
                || if need_off { nv_official(&d) } else { Err(()) },
                |o| nv_prompt(&d.version, &installed, o),
                now,
            );
            if w.judged != 0 {
                let target = format!("NVIDIA {}", d.version);
                if produced {
                    record_history(&mut st.history, target.clone(), w);
                }
                notes.push(Notice::Verdict(target));
            }
        }
    }

    // Branch B: Windows Update
    let (win_pending, win_prefetched_off, win_off_tried) = win_res;
    match win_pending {
        Ok(list) => {
            st.win_error.clear();
            st.updates = list;
            let mut kbs: Vec<String> = st.updates.iter().filter(|u| counts(u)).map(|u| if u.kb.is_empty() { u.title.clone() } else { u.kb.clone() }).collect();
            kbs.sort();
            if kbs.is_empty() {
                st.win = None;
            } else {
                if track_win(&mut st.win, &kbs, now) {
                    notes.push(Notice::NewWindows(kbs.len()));
                }
                if let (Some(w), Some(o)) = (st.win.as_mut(), win_prefetched_off) {
                    w.official = o;
                }
            }
        }
        Err(e) => st.win_error = e,
    }
    let ups: Vec<WinUpd> = st.updates.iter().filter(|u| counts(u)).cloned().collect();
    if let Some(w) = st.win.as_mut() {
        if force && w.verdict.is_none() || waiting_done(w, wait_h, now) {
            let need_off = !win_off_tried;
            let produced = judge(
                w,
                keys,
                || if need_off { win_official() } else { Err(()) },
                |o| win_prompt(&ups.iter().collect::<Vec<_>>(), o),
                now,
            );
            if w.judged != 0 {
                if produced {
                    let target = if w.name.is_empty() { "Windows Update".into() } else { format!("Windows ({})", w.name) };
                    record_history(&mut st.history, target, w);
                }
                notes.push(Notice::Verdict("Windows Update".into()));
            }
        }
    }

    // Branch C: Winget
    match apps_res {
        Ok(list) => {
            st.apps_error.clear();
            st.apps = list;
        }
        Err(e) => st.apps_error = e,
    }

    (st, notes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nv_escolhe_game_ready_e_decodifica() {
        let j = r#"{"Success":"2","IDS":[
            {"downloadInfo":{"Version":"621.24","IsCRD":"1","ReleaseDateTime":"Thu Nov 12, 2026","DownloadURL":"https://x/studio.exe","OtherNotes":""}},
            {"downloadInfo":{"Version":"621.24","IsCRD":"0","ReleaseDateTime":"Thu Nov 12, 2026","DownloadURL":"https://x/gr.exe","DetailsURL":"https://www.nvidia.com/d/1/",
             "OtherNotes":"%3Cul%3E%3Cli%3E%3Ca%20href%3D%22https%3A//us.download.nvidia.com/Windows/621.24/621.24-geforce-win11-x64-release-notes.pdf%22%3ENotes%3C/a%3E%3C/li%3E%3C/ul%3E"}}]}"#;
        let d = parse_nv(j).unwrap();
        assert_eq!(d.url, "https://x/gr.exe");
        assert_eq!(d.notes, "https://us.download.nvidia.com/Windows/621.24/621.24-geforce-win11-x64-release-notes.pdf");
        assert_eq!(d.date, "Thu Nov 12, 2026");
        // Só o Studio na lista: fica com ele.
        let j = r#"{"IDS":[{"downloadInfo":{"Version":"600.10","IsCRD":"1"}}]}"#;
        assert_eq!(parse_nv(j).unwrap().version, "600.10");
        assert!(parse_nv("{\"Success\":\"0\"}").is_none());
        assert_eq!(url_decode("a%20b%2"), "a b%2");
    }

    #[test]
    fn pfid_pelo_nome() {
        let j = r#"{"desktop":{"GeForce RTX 4070":"1015","GeForce RTX 4070 SUPER":"1039"},"notebook":{"GeForce RTX 4070 Laptop GPU":"1006"}}"#;
        assert_eq!(pfid(j, "NVIDIA GeForce RTX 4070").as_deref(), Some("1015"));
        assert_eq!(pfid(j, "NVIDIA GeForce RTX 4070 Laptop GPU").as_deref(), Some("1006"));
        assert_eq!(pfid(j, "NVIDIA GeForce RTX 9999"), None);
    }

    #[test]
    fn versoes() {
        assert_eq!(version_text(58197), "581.97");
        assert_eq!(version_text(62105), "621.05");
        assert!(newer("621.24", "581.97"));
        assert!(newer("621.24", "621.5"));
        assert!(!newer("621.24", "621.24"));
    }

    #[test]
    fn veredito_do_gemini() {
        let inner = "```json\n{\"bugs\":[{\"text\":\"Tela preta\",\"severity\":\"high\"},{\"text\":\"Flicker\",\"severity\":\"LOW\"},{\"text\":\" \",\"severity\":\"low\"}],\"ok_percent\":\"85%\",\"recommend\":false,\"sources\":[\"https://reddit.com/r/nvidia/x\",\"nada\"]}\n```";
        let j = serde_json::json!({"candidates":[{"content":{"parts":[{"text":inner}]}}]}).to_string();
        let (t, p) = gemini_text(&j).unwrap();
        let v = parse_verdict(&t, p).unwrap();
        assert_eq!(v.bugs, vec![Bug { text: "Tela preta".into(), sev: Sev::High }, Bug { text: "Flicker".into(), sev: Sev::Low }]);
        assert_eq!(v.ok_pct, 85);
        assert!(!v.recommend);
        assert_eq!(v.sources, vec!["https://reddit.com/r/nvidia/x".to_string()]);
        // % fora da faixa e fontes só na busca.
        let j = serde_json::json!({"candidates":[{"content":{"parts":[{"text":"{\"bugs\":[],\"ok_percent\":140,\"recommend\":true}"}]},
            "groundingMetadata":{"groundingChunks":[{"web":{"uri":"https://g/1"}}]}}]})
        .to_string();
        let (t, p) = gemini_text(&j).unwrap();
        let v = parse_verdict(&t, p).unwrap();
        assert_eq!((v.ok_pct, v.recommend), (100, true));
        assert_eq!(v.sources, vec!["https://g/1".to_string()]);
        assert!(parse_verdict("sem json", Vec::new()).is_none());
    }

    #[test]
    fn resposta_do_deepseek() {
        let content = "{\"bugs\":[{\"text\":\"Grava demais no SSD (unconfirmed)\",\"severity\":\"medium\"}],\"ok_percent\":70,\"recommend\":false,\"sources\":[]}";
        let j = serde_json::json!({"choices":[{"message":{"role":"assistant","content":content,
            "annotations":[{"type":"url_citation","url_citation":{"url":"https://techpowerup.com/x","title":"t","start_index":0,"end_index":3}}]}}]});
        // As quebras de linha que ele manda enquanto pesquisa.
        let (t, p) = deepseek_text(&format!("\n\n{j}")).unwrap();
        let v = parse_verdict(&t, p).unwrap();
        assert_eq!(v.bugs, vec![Bug { text: "Grava demais no SSD (unconfirmed)".into(), sev: Sev::Medium }]);
        assert_eq!(v.sources, vec!["https://techpowerup.com/x".to_string()]);
        // Erro depois do 200, e conteúdo barrado pelo filtro.
        assert!(deepseek_text("{\"error\":{\"message\":\"x\"},\"usage\":{}}").is_none());
        assert!(deepseek_text("{\"choices\":[{\"message\":{\"content\":\"\"}}]}").is_none());
    }

    #[test]
    fn so_chama_a_ia_escolhida() {
        let ais = |m, k| chosen(m, k).into_iter().map(|(a, _)| a).collect::<Vec<_>>();
        let all = ["g", "d", "c", "o"];
        assert_eq!(ais(1, all), vec![Ai::Gemini]);
        assert_eq!(ais(2, all), vec![Ai::DeepSeek]);
        assert_eq!(ais(4, all), vec![Ai::Claude]);
        assert_eq!(ais(8, all), vec![Ai::ChatGpt]);
        assert_eq!(ais(15, all), ALL.to_vec());
        assert_eq!(ais(15, [" ", "d", "", "o"]), vec![Ai::DeepSeek, Ai::ChatGpt]);
        assert!(ais(0, all).is_empty());
        assert!(ais(1, ["", "d", "c", "o"]).is_empty());
        assert_eq!(chosen(4, ["", "", " k ", ""]), vec![(Ai::Claude, "k".to_string())]);
    }

    #[test]
    fn resposta_do_claude() {
        let v: Value = serde_json::from_str(
            r#"{"stop_reason":"end_turn","content":[{"type":"server_tool_use","name":"web_search"},{"type":"web_search_tool_result","content":[{"type":"web_search_result","url":"https://x"}]},{"type":"text","text":"Relatos: ","citations":[{"type":"web_search_result_location","url":"https://a"}]},{"type":"text","text":"{\"ok_percent\":70}","citations":[{"url":"https://a"},{"url":"https://b"}]}]}"#,
        )
        .unwrap();
        let (text, pages) = claude_text(&v).unwrap();
        assert_eq!(text, "Relatos: {\"ok_percent\":70}");
        assert_eq!(pages, vec!["https://a".to_string(), "https://b".into()]);
        // Recusa: sem texto.
        assert!(claude_text(&serde_json::json!({"stop_reason":"refusal","content":[]})).is_none());
    }

    #[test]
    fn resposta_do_chatgpt() {
        let (text, pages) = chatgpt_text(
            r#"{"output":[{"type":"web_search_call","action":{"type":"search"}},{"type":"message","content":[{"type":"output_text","text":"{\"ok_percent\":90}","annotations":[{"type":"url_citation","url":"https://a"},{"type":"url_citation","url":"https://a"}]}]}]}"#,
        )
        .unwrap();
        assert_eq!(text, "{\"ok_percent\":90}");
        assert_eq!(pages, vec!["https://a".to_string()]);
        assert!(chatgpt_text(r#"{"output":[{"type":"reasoning"}]}"#).is_none());
    }

    #[test]
    fn junta_as_duas_ias() {
        let b = |t: &str, sev| Bug { text: t.into(), sev };
        let g = Verdict { bugs: vec![b("Flicker", Sev::Low), b("Tela preta", Sev::High)], ok_pct: 80, recommend: true, sources: vec!["https://a".into(), "https://b".into()], views: Vec::new() };
        let d = Verdict { bugs: vec![b("tela preta", Sev::High), b("SSD", Sev::Medium)], ok_pct: 65, recommend: false, sources: vec!["https://b".into(), "https://c".into()], views: Vec::new() };
        let got = [(Ai::Gemini, g), (Ai::DeepSeek, d)];
        // Sem a junção da IA: a união sem repetidos, os graves primeiro.
        let v = combine(&got, None);
        assert_eq!(v.bugs, vec![b("Tela preta", Sev::High), b("SSD", Sev::Medium), b("Flicker", Sev::Low)]);
        assert_eq!((v.ok_pct, v.recommend), (73, false));
        assert_eq!(v.sources, vec!["https://a".to_string(), "https://b".into(), "https://c".into()]);
        // Com a lista juntada pela IA, e com uma só.
        assert_eq!(combine(&got, Some(vec![b("x", Sev::Low)])).bugs, vec![b("x", Sev::Low)]);
        let v = combine(&got[..1], None);
        assert_eq!((v.ok_pct, v.recommend, v.bugs.len()), (80, true, 2));
    }

    #[test]
    fn agenda() {
        let mut st = State { checked: 1000, ..Default::default() };
        assert!(!due(&st, 0, 72, 10_000_000), "desligado");
        assert!(!due(&st, 1, 72, 1000 + 86399));
        assert!(due(&st, 1, 72, 1000 + 86400));
        // Novidade vista: a espera de 24 h vence antes da semana.
        st.nv = Some(Watch { name: "621.24".into(), seen: 5000, ..Default::default() });
        assert!(!due(&st, 7, 24, 5000 + 86399));
        assert!(due(&st, 7, 24, 5000 + 86400));
        // Já julgada: volta a seguir só o intervalo.
        st.nv.as_mut().unwrap().judged = 6000;
        assert!(!due(&st, 7, 24, 5000 + 86400));
        // Falhou: espera uma hora antes de tentar de novo.
        let w = st.nv.as_mut().unwrap();
        w.judged = 0;
        w.error = "rede@100000".into();
        assert!(!due(&st, 7, 24, 100000 + 3599));
        assert!(due(&st, 7, 24, 100000 + 3600));
    }

    #[test]
    fn acompanha_novidade() {
        let mut w = None;
        assert!(track(&mut w, "621.24".into(), 10));
        assert!(!track(&mut w, "621.24".into(), 20));
        assert_eq!(w.as_ref().unwrap().seen, 10);
        assert!(track(&mut w, "622.00".into(), 30));
        // Windows: bloquear um item não reinicia a espera nem apaga o veredito; um KB novo sim.
        let kb = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let mut w = None;
        assert!(track_win(&mut w, &kb(&["KB1", "KB2"]), 10));
        w.as_mut().unwrap().verdict = Some(Verdict::default());
        assert!(!track_win(&mut w, &kb(&["KB2"]), 20));
        assert_eq!((w.as_ref().unwrap().seen, w.as_ref().unwrap().name.as_str()), (10, "KB2"));
        assert!(w.as_ref().unwrap().verdict.is_some());
        assert!(track_win(&mut w, &kb(&["KB2", "KB3"]), 30));
        assert!(w.as_ref().unwrap().verdict.is_none());
    }

    #[test]
    fn notas_em_pdf() {
        // Texto de um bloco já descomprimido, como sai das notas da NVIDIA.
        let ops = b"BT /F1 9 Tf 72 700 Td (3.2  Open Issues in  Version 621.24) Tj 0 -14 Td (> Jogo X pode piscar com o G-SYNC) Tj 0 -12 Td (ligado. [5012345]) Tj 0 -12 Td (> Tela preta ao sair do \\223modo\\224 ) Tj 0 -12 Td (RN - 08399-001_v621) Tj 0 -12 Td (Issues Not Caused by NVIDIA) Tj ET";
        let mut out = Vec::new();
        text_ops(ops, &mut out);
        let txt = out.join("\n");
        assert_eq!(open_issues(&txt), vec!["Jogo X pode piscar com o G-SYNC ligado. [5012345]".to_string(), "Tela preta ao sair do \"modo\"".to_string()]);
        // Índice e seção vazia.
        let txt = "Open Issues in Version 621.24 .... 5\nOpen Issues in Version 621.24\n> N/A\nIssues Not Caused";
        assert!(open_issues(txt).is_empty());
        // O bloco comprimido do PDF inteiro.
        let z = miniz_oxide::deflate::compress_to_vec_zlib(b"BT (Ola) Tj 10 0 Td (mundo) Tj ET", 6);
        let mut pdf = b"%PDF-1.4\n1 0 obj<<>>stream\r\n".to_vec();
        pdf.extend_from_slice(&z);
        pdf.extend_from_slice(b"\nendstream endobj");
        assert_eq!(pdf_text(&pdf), "Ola mundo");
    }

    #[test]
    fn problemas_conhecidos_da_microsoft() {
        let html = r##"<h2 id="known-issues">Known issues</h2><table><tr><th>Summary</th></tr>
<tr><td><a href="#x"><b>Some games can&#39;t start</b></a><br>Desc<br></td><td class="has-no-wrap">OS Build 26300.100<br> <a href="y">KB5127648</a><br>2026-10-13</td><td>Confirmed<br></td><td>2026-10-14</td></tr>
<tr><td><b>Audio &amp; HDMI</b><br></td><td>OS Build 1<br></td><td>Resolved</td></tr></table><table><tr><td><b>fora</b></td><td>a</td><td>b</td></tr></table>"##;
        assert_eq!(parse_known(html), vec!["Some games can't start (KB5127648, Confirmed)".to_string(), "Audio & HDMI (Resolved)".to_string()]);
        assert!(parse_known("<html></html>").is_empty());
    }

    #[test]
    fn pdf_com_tj_array_e_hex() {
        let ops = b"BT 72 700 Td [(Open)-250( Issues )10(in Version) -180 <3632312E3234>] TJ 0 -14 Td <FEFF003E00200046006C00690063006B> Tj <6572> Tj 0 -12 Td (Issues Not Caused) Tj ET";
        let mut out = Vec::new();
        text_ops(ops, &mut out);
        let txt = out.join("\n");
        assert!(txt.contains("Open Issues in Version 621.24"), "{txt}");
        assert_eq!(open_issues(&txt), vec!["Flicker".to_string()]);
        // Hex ímpar (<434> -> "C@"), dicionário << >> dentro e fora de [].
        let z = miniz_oxide::deflate::compress_to_vec_zlib(b"BT << /Foo 1 >> [(A)-200 << /X 2 >> (B)] TJ 10 0 Td <434> Tj ET", 6);
        let mut pdf = b"%PDF-1.4\n1 0 obj<<>>stream\r\n".to_vec();
        pdf.extend_from_slice(&z);
        pdf.extend_from_slice(b"\nendstream endobj");
        assert_eq!(pdf_text(&pdf), "A B C@");
    }

    #[test]
    fn json_in_balanceado_com_prosa_e_chaves() {
        let raw = r#"Reasoning {step 1} on 27" OLED and "{ignored \"quote\"}".
```json
{"bugs":[{"text":"Crash with {shader}","severity":"high"}],"ok_percent":62,"recommend":false}
```
Trailing note {ignore}."#;
        let v = json_in(raw).unwrap();
        assert_eq!(v["ok_percent"], 62);
        assert_eq!(v["bugs"][0]["text"], "Crash with {shader}");

        // Cerca markdown de linha única.
        assert_eq!(json_in("```{\"ok_percent\":77,\"recommend\":true}```\ntext").unwrap()["ok_percent"], 77);

        // Sem cerca markdown, com aspas soltas (27") e chaves na prosa antes e depois.
        let plain = r#"See 27" monitor {foo} and {"draft":1} then final {"bugs":[],"ok_percent":95,"recommend":true} {end}"#;
        let v2 = json_in(plain).unwrap();
        assert_eq!(v2["ok_percent"], 95);
        assert_eq!(v2["recommend"], true);

        // Chave não fechada antes do JSON válido.
        let broken = "Unclosed {brace before {\"ok_percent\":88,\"recommend\":true}";
        assert_eq!(json_in(broken).unwrap()["ok_percent"], 88);
        assert!(json_in("no json {broken").is_none());
    }

    #[test]
    fn pfid_normalizado_e_laptop() {
        let j = r#"{
            "desktop": {
                "GeForce RTX 4070": "1015",
                "GeForce RTX 4070 SUPER": "1039",
                "GeForce RTX 4070 Ti SUPER": "1040"
            },
            "notebook": {
                "GeForce RTX 4070 Laptop GPU": "1006"
            }
        }"#;
        assert_eq!(pfid(j, "NVIDIA GeForce RTX 4070(TM) Ti   SUPER").as_deref(), Some("1040"));
        assert_eq!(pfid(j, "RTX 4070 Ti SUPER").as_deref(), Some("1040"));
        assert_eq!(pfid(j, "NVIDIA GeForce RTX 4070 Max-Q").as_deref(), Some("1006"));
        assert_eq!(pfid(j, "NVIDIA GeForce RTX 4070 Mobile #2").as_deref(), Some("1006"));
        // Não confunde 4070 Ti SUPER com 4070 SUPER ou 4070.
        assert_eq!(pfid(j, "NVIDIA GeForce RTX 4080 Ti SUPER"), None);
    }

    #[test]
    fn parse_winget_upgrade_en_pt_utf8_e_rodapes() {
        let en = "\r  - \r  \\ \rName                          Id                            Version      Available    Source\r\n--------------------------------------------------------------------------------------------\r\n7-Zip 24.08 (x64)             7zip.7zip                     24.08        24.09        winget\r\nVisual Studio Code            Microsoft.VisualStudioCode    1.95.0       1.96.2       winget\r\n2 upgrades available.\r\n";
        let got = parse_winget_upgrade(en);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0], AppUpd { name: "7-Zip 24.08 (x64)".into(), id: "7zip.7zip".into(), current: "24.08".into(), available: "24.09".into(), source: "winget".into(), pinned: false });
        assert_eq!(got[1].id, "Microsoft.VisualStudioCode");

        // Português com BOM, acentos UTF-8, sem coluna Source e seção de pinos + erro limpo.
        let pt = "\u{FEFF}Nome                          Id                            Versão       Disponível\n-------------------------------------------------------------------------------------\nAção & Revisão App            Acme.Acao                     1.0          1.1\n1 atualizações disponíveis.\nOs seguintes pacotes têm pinos que impedem a atualização:\nNome                          Id                            Versão       Disponível\n-------------------------------------------------------------------------------------\nFerramenta Fixa               Acme.Fixa                     2.0          2.5\n";
        let got_pt = parse_winget_upgrade(pt);
        assert_eq!(got_pt.len(), 2);
        assert_eq!(got_pt[0].name, "Ação & Revisão App");
        assert_eq!(got_pt[0].source, "");
        assert!(!got_pt[0].pinned);
        assert!(got_pt[1].pinned);
        assert_eq!(got_pt[1].id, "Acme.Fixa");
        assert_eq!(winget_err(1, "  - \r  \\ \rFound app\nInstaller failed", ""), "Installer failed");
    }

    #[test]
    fn historico_vereditos_dedup_e_limite() {
        let mut h = Vec::new();
        for i in 0..20u64 {
            let ver = 620 + i;
            let w = Watch {
                name: format!("{ver}.00"),
                judged: 1000 + i,
                verdict: Some(Verdict { ok_pct: 80 + (i % 10) as u8, recommend: i % 2 == 0, bugs: vec![Bug { text: format!("Bug {i}"), sev: Sev::Low }], ..Default::default() }),
                ..Default::default()
            };
            record_history(&mut h, format!("NVIDIA {ver}.00"), &w);
        }
        assert_eq!(h.len(), HISTORY_CAP);
        assert_eq!(h[0].target, "NVIDIA 639.00");
        // Atualiza alvo repetido sem duplicar.
        let w_dup = Watch {
            name: "639.00".into(),
            judged: 9999,
            verdict: Some(Verdict { ok_pct: 99, recommend: true, ..Default::default() }),
            ..Default::default()
        };
        record_history(&mut h, "NVIDIA 639.00".into(), &w_dup);
        assert_eq!(h.len(), HISTORY_CAP);
        assert_eq!(h[0].judged, 9999);
        assert_eq!(h[0].ok_pct, 99);
        assert_eq!(h.iter().filter(|x| x.target == "NVIDIA 639.00").count(), 1);

        // Desserialização compatível com arquivo antigo sem novos campos.
        let old_st: State = serde_json::from_str(r#"{"checked":123,"installed":"580.00","updates":[]}"#).unwrap();
        assert_eq!(old_st.checked, 123);
        assert!(old_st.apps.is_empty());
        assert!(old_st.history.is_empty());
        assert!(old_st.alt_gpu_name.is_empty());
    }

    #[test]
    fn winget_hardening_pin_list_cjk_headers_pdf_octal_and_alt_gpu() {
        // ID validation: reject flags, whitespace, control chars, truncated IDs
        assert!(valid_winget_id("7zip.7zip"));
        assert!(valid_winget_id("Microsoft.VisualStudioCode"));
        assert!(!valid_winget_id(""));
        assert!(!valid_winget_id("--all"));
        assert!(!valid_winget_id("-e"));
        assert!(!valid_winget_id("foo bar"));
        assert!(!valid_winget_id("Microsoft.DotNet.DesktopRunt…"));
        assert!(!valid_winget_id("Microsoft.DotNet..."));

        // Multi-word headers ("Pin type" / "Tipo de pino") must NOT split into extra columns
        let pin_out = "Name                  Id                         Version  Source  Pin type\r\n---------------------------------------------------------------------------\r\n7-Zip 24.08           7zip.7zip                  24.08    winget  Pinning\r\nVisual Studio Code    Microsoft.VisualStudioCode 1.95.0   winget  Blocking\r\n";
        let pinned = parse_winget_pin_list(pin_out);
        assert!(pinned.contains("7zip.7zip"));
        assert!(pinned.contains("microsoft.visualstudiocode"));

        // CJK wide display-width column alignment
        let cjk = "Name            Id            Version   Available  Source\n---------------------------------------------------------\n日本語ツール    Acme.JpTool   1.0       2.0        winget\n";
        let got_cjk = parse_winget_upgrade(cjk);
        assert_eq!(got_cjk.len(), 1);
        assert_eq!(got_cjk[0].name, "日本語ツール");
        assert_eq!(got_cjk[0].id, "Acme.JpTool");
        assert_eq!(got_cjk[0].available, "2.0");

        // Reboot-required exit codes accepted as success
        assert!(winget_upgrade_exit_ok(0));
        assert!(winget_upgrade_exit_ok(3010));
        assert!(winget_upgrade_exit_ok(1641));
        assert!(winget_upgrade_exit_ok(0x8A15_010Au32 as i32));
        assert!(!winget_upgrade_exit_ok(1));

        // PDF octal escape: \8 / \9 must NOT inject NUL bytes
        let mut i = 0;
        let mut s = String::new();
        read_pdf_literal(br"(a\8b\9c\101)", &mut i, &mut s);
        assert_eq!(s, "a8b9cA");

        // alt_gpu_url must NOT falsely match "ati" inside "Workstation" / "Compatibility"
        assert_eq!(alt_gpu_url("Workstation Display Adapter"), "");
        assert_eq!(alt_gpu_url("Compatibility GPU"), "");
        assert!(alt_gpu_url("ATI Radeon HD 5870").contains("amd.com"));
        assert!(alt_gpu_url("Intel Arc A770").contains("intel.com"));
    }
}

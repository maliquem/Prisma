//! Estado do HDR, do perfil de calibração, do Dolby Vision e do som. Só lê: nada aqui muda o PC.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::*;
use windows::Win32::Devices::Display::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::InvalidateRect;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::UI::ColorSystem::*;

use super::audio;
use super::reg::{self, Hive};

#[derive(Clone, Copy, Default, Debug)]
pub struct Light {
    pub peak: f32,
    pub full: f32,
    pub black: f32,
}

#[derive(Clone, Default, Debug)]
pub struct DolbyVision {
    /// Bloco versão 2: quais modos a tela aceita, de 0 a 3.
    pub interface: Option<u8>,
    pub light: Option<Light>,
}

/// O que uma ficha de tela (EDID) declara.
#[derive(Clone, Default, Debug)]
pub struct Edid {
    pub primaries: [[f32; 2]; 3],
    pub light: Option<Light>,
    pub dv: Option<DolbyVision>,
    /// Nome do formato de som e canais.
    pub audio: Vec<(&'static str, u8)>,
    /// EOTFs declarados no bloco CTA-861.3 Static HDR Metadata.
    pub pq_eotf: bool,
    pub hlg_eotf: bool,
}

#[derive(Clone, Default, Debug)]
pub struct Profile {
    pub name: String,
    pub date: String,
    pub light: Light,
    pub primaries: [[f32; 2]; 3],
    /// Reforço de saturação, de 0 a 1 na escala do app do Windows. `None`: matriz de outro tipo.
    pub saturation: Option<f32>,
    pub neutral_curve: bool,
}

#[derive(Clone, Default, Debug)]
pub struct Screen {
    pub name: String,
    pub size: (u32, u32),
    pub hz: f32,
    pub bits: u32,
    /// 0 SDR, 1 cor ampla, 2 HDR.
    pub mode: u32,
    pub hdr_support: bool,
    pub sdr_white: f32,
    /// O que o Windows informa aos jogos agora.
    pub windows: Option<Light>,
    pub hardware: Option<Edid>,
    pub active: Option<Edid>,
    pub overridden: bool,
    pub hdr_flavor: Option<u32>,
    pub profile: Option<Profile>,
    pub adapter: LUID,
    pub source: u32,
    pub target: u32,
    pub gdi: String,
    /// Windows 11 24H2/25H2 ACM (Auto Color Management / WCG) e políticas de cor avançada.
    pub acm_supported: bool,
    pub acm_active: bool,
    pub hdr_user_enabled: bool,
    pub limited_by_policy: bool,
    /// Origem da leitura do EDID físico (`"NVAPI"`, `"EDID físico (Windows/DDC)"` etc.).
    pub edid_source: &'static str,
    /// Perfil SDR padrão associado no Windows Color System (`CPST_STANDARD_DISPLAY_COLOR_MODE`).
    pub sdr_profile: Option<String>,
}

/// Caminhos ativos das telas (origem e destino).
fn active_paths() -> Option<Vec<DISPLAYCONFIG_PATH_INFO>> {
    unsafe {
        let (mut np, mut nm) = (0u32, 0u32);
        GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm).ok().ok()?;
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
        QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut np, paths.as_mut_ptr(), &mut nm, modes.as_mut_ptr(), None).ok().ok()?;
        paths.truncate(np as usize);
        Some(paths)
    }
}

/// Primeira tela que aceita HDR: adaptador, saída e se o HDR está ligado.
pub fn hdr_output() -> Option<(LUID, u32, bool)> {
    hdr_output_full().map(|(a, _, t, on)| (a, t, on))
}

/// Primeira tela que aceita HDR com `source_id` real (`(adapter, source_id, target_id, hdr_on)`).
pub fn hdr_output_full() -> Option<(LUID, u32, u32, bool)> {
    active_paths()?.iter().find_map(|p| {
        let (adapter, id) = (p.targetInfo.adapterId, p.targetInfo.id);
        let mut color = ColorInfo2::default();
        (info_type(&mut color, DISPLAYCONFIG_DEVICE_INFO_TYPE(15), adapter, id) && color.value & 0x10 != 0)
            .then_some((p.sourceInfo.adapterId, p.sourceInfo.id, id, color.mode == 2))
    })
}

/// O caminho da tela com este nome GDI (o `szDevice` do monitor).
fn path_of(gdi: &str) -> Option<DISPLAYCONFIG_PATH_INFO> {
    active_paths()?.into_iter().find(|p| {
        let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
        info_type(&mut source, DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, p.sourceInfo.adapterId, p.sourceInfo.id) && wide_text(&source.viewGdiDeviceName).eq_ignore_ascii_case(gdi)
    })
}

/// HDR ligado na tela com este nome GDI. None quando a tela não aparece.
pub fn hdr_on(gdi: &str) -> Option<bool> {
    let p = path_of(gdi)?;
    let mut color = ColorInfo2::default();
    info_type(&mut color, DISPLAYCONFIG_DEVICE_INFO_TYPE(15), p.targetInfo.adapterId, p.targetInfo.id).then_some(color.mode == 2)
}

/// Nome da tela com este nome GDI, o mesmo de `Screen::name` e dos perfis de calibração.
pub fn screen_name(gdi: &str) -> Option<String> {
    let p = path_of(gdi)?;
    let mut name = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
    info_type(&mut name, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, p.targetInfo.adapterId, p.targetInfo.id).then(|| wide_text(&name.monitorFriendlyDeviceName))
}

/// Nome GDI (`\\.\DISPLAY1`) do monitor.
pub fn gdi_name(m: windows::Win32::Graphics::Gdi::HMONITOR) -> String {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITORINFO, MONITORINFOEXW};
    let mut mi = MONITORINFOEXW::default();
    mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    let _ = unsafe { GetMonitorInfoW(m, &mut mi as *mut _ as *mut MONITORINFO) };
    wide_text(&mi.szDevice)
}

/// Adaptador, `source_id` e `target_id` da tela com este nome GDI.
pub fn output_for_gdi(gdi: &str) -> Option<(LUID, u32, u32)> {
    let p = path_of(gdi)?;
    Some((p.sourceInfo.adapterId, p.sourceInfo.id, p.targetInfo.id))
}

/// Acha o nome GDI da tela ativa pelo nome amigável (`Screen::name`).
pub fn gdi_for_screen_name(friendly: &str) -> Option<String> {
    if friendly.is_empty() {
        return None;
    }
    active_paths()?.into_iter().find_map(|p| {
        let mut tname = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
        if !info_type(&mut tname, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, p.targetInfo.adapterId, p.targetInfo.id) {
            return None;
        }
        if !wide_text(&tname.monitorFriendlyDeviceName).eq_ignore_ascii_case(friendly) {
            return None;
        }
        let mut sname = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
        info_type(&mut sname, DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, p.sourceInfo.adapterId, p.sourceInfo.id)
            .then(|| wide_text(&sname.viewGdiDeviceName))
    })
}

/// Liga ou desliga o HDR e espera a tela chegar lá por até `wait`.
pub fn set_hdr_for(adapter: LUID, output: u32, on: bool, wait: std::time::Duration) -> bool {
    #[repr(C)]
    struct SetState {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
        value: u32,
    }
    let mut s = SetState { header: DISPLAYCONFIG_DEVICE_INFO_HEADER::default(), value: on as u32 };
    s.header.r#type = DISPLAYCONFIG_DEVICE_INFO_TYPE(16);
    s.header.size = std::mem::size_of::<SetState>() as u32;
    s.header.adapterId = adapter;
    s.header.id = output;
    if unsafe { DisplayConfigSetDeviceInfo(&s.header) } != 0 {
        return false;
    }
    let start = std::time::Instant::now();
    loop {
        let mut color = ColorInfo2::default();
        if info_type(&mut color, DISPLAYCONFIG_DEVICE_INFO_TYPE(15), adapter, output) && (color.mode == 2) == on {
            return true;
        }
        if start.elapsed() >= wait {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// Liga ou desliga o HDR e espera a tela chegar lá.
pub fn set_hdr(adapter: LUID, output: u32, on: bool) -> bool {
    set_hdr_for(adapter, output, on, std::time::Duration::from_secs(10))
}

#[derive(Clone, Default, Debug)]
pub struct Info {
    pub screens: Vec<Screen>,
    pub sound: Option<audio::Output>,
    pub dv_app: bool,
    pub dolby_app: bool,
}

#[derive(Default)]
pub struct State {
    pub info: Option<Arc<Info>>,
    pub busy: bool,
    /// A leitura em curso foi pedida no botão "Ler de novo" (a da página aberta não conta).
    pub asked: bool,
    /// Quando a última leitura terminou.
    pub at: Option<Instant>,
}

/// De quanto em quanto tempo a página aberta relê a tela (cada leitura abre COM e consulta o vídeo).
const EVERY: Duration = Duration::from_secs(10);

impl State {
    /// O botão "Ler de novo" mostra "Lendo…": só a leitura que ele pediu, para não piscar com as da página.
    pub fn reading(&self) -> bool {
        self.busy && self.asked
    }

    /// A página aberta já pode reler.
    pub fn stale(&self) -> bool {
        self.at.is_none_or(|t| t.elapsed() >= EVERY)
    }

    fn done(&mut self, info: Info) {
        self.info = Some(Arc::new(info));
        self.busy = false;
        self.asked = false;
        self.at = Some(Instant::now());
    }
}

pub type Shared = Arc<Mutex<State>>;

/// Nits de um código PQ de 12 bits.
fn pq(code: f32) -> f32 {
    let (m1, m2, c1, c2, c3) = (0.159_301_76_f32, 78.843_75_f32, 0.835_937_5_f32, 18.851_563_f32, 18.687_5_f32);
    let e = (code / 4095.0).powf(1.0 / m2);
    10000.0 * ((e - c1).max(0.0) / (c2 - c3 * e)).powf(1.0 / m1)
}

/// CTA-861.3 Static HDR Metadata Data Block (Extended Tag `0x06`):
/// `b[1]` = EOTF flags (bit2 PQ ST2084, bit3 HLG), `b[3]` = MaxCLL (`0` = não especificado),
/// `b[4]` = MaxFALL (`0` = não especificado), `b[5]` = MinLuminance (`peak * (v/255)^2 / 100`).
fn hdr_block(b: &[u8]) -> (Option<Light>, bool, bool) {
    let eotf = b.get(1).copied().unwrap_or(0);
    let pq_eotf = eotf & 0x04 != 0;
    let hlg_eotf = eotf & 0x08 != 0;
    let peak = b.get(3).copied().filter(|&v| v > 0).map_or(0.0, |v| 50.0 * 2f32.powf(v as f32 / 32.0));
    let full = b.get(4).copied().filter(|&v| v > 0).map_or(0.0, |v| 50.0 * 2f32.powf(v as f32 / 32.0));
    let black = b.get(5).copied().map_or(0.0, |v| if peak > 0.0 { peak * (v as f32 / 255.0).powi(2) / 100.0 } else { 0.0 });
    let light = (peak > 0.0 || full > 0.0 || black > 0.0).then_some(Light { peak, full, black });
    (light, pq_eotf, hlg_eotf)
}

fn dv_block(b: &[u8]) -> DolbyVision {
    let x = &b[4..];
    if x.len() < 3 || x[0] >> 5 != 2 {
        return DolbyVision::default();
    }
    let black = pq(20.0 * (x[1] >> 3) as f32);
    let peak = pq(2055.0 + 65.0 * (x[2] >> 3) as f32);
    DolbyVision { interface: Some(x[2] & 3), light: Some(Light { peak, full: 0.0, black }) }
}

fn audio_name(b: &[u8]) -> Option<&'static str> {
    Some(match (b[0] >> 3) & 15 {
        1 => "PCM",
        2 => "Dolby Digital",
        7 => "DTS",
        10 if b[2] & 1 != 0 => "Dolby Digital Plus Atmos",
        10 => "Dolby Digital Plus",
        11 => "DTS-HD",
        12 if b[2] & 1 != 0 => "Dolby MAT Atmos",
        12 => "Dolby MAT",
        _ => return None,
    })
}

pub fn parse(e: &[u8]) -> Edid {
    let mut out = Edid::default();
    if e.len() < 128 || e[0..8] != [0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00] {
        return out;
    }
    // Cada coordenada tem 10 bits: os 2 de baixo nos bytes 25 e 26, os 8 de cima depois.
    let low = |byte: usize, shift: u32| ((e[byte] >> shift) & 3) as u32;
    let xy = |hi: usize, byte: usize, shift: u32| (((e[hi] as u32) << 2) | low(byte, shift)) as f32 / 1024.0;
    out.primaries = [
        [xy(27, 25, 6), xy(28, 25, 4)],
        [xy(29, 25, 2), xy(30, 25, 0)],
        [xy(31, 26, 6), xy(32, 26, 4)],
    ];
    for ext in e[128..].chunks_exact(128).filter(|c| c[0] == 2) {
        let end = (ext[2] as usize).clamp(4, 127);
        let mut i = 4;
        while i < end {
            let (tag, len) = (ext[i] >> 5, (ext[i] & 31) as usize);
            let Some(b) = ext.get(i + 1..i + 1 + len) else { break };
            match tag {
                1 => {
                    for sad in b.chunks_exact(3) {
                        if let Some(name) = audio_name(sad) {
                            let item = (name, (sad[0] & 7) + 1);
                            if !out.audio.contains(&item) {
                                out.audio.push(item);
                            }
                        }
                    }
                }
                7 if b.first() == Some(&6) => {
                    let (light, pq_eotf, hlg_eotf) = hdr_block(b);
                    out.light = light;
                    out.pq_eotf |= pq_eotf;
                    out.hlg_eotf |= hlg_eotf;
                }
                7 if b.len() > 4 && b[..4] == [1, 0x46, 0xd0, 0x00] => out.dv = Some(dv_block(b)),
                _ => {}
            }
            i += 1 + len;
        }
    }
    out
}

pub type Matrix = [[f64; 3]; 3];

fn inverse(m: &Matrix) -> Option<Matrix> {
    let c = |r1: usize, c1: usize, r2: usize, c2: usize| m[r1][c1] * m[r2][c2] - m[r1][c2] * m[r2][c1];
    let det = m[0][0] * c(1, 1, 2, 2) - m[0][1] * c(1, 0, 2, 2) + m[0][2] * c(1, 0, 2, 1);
    if det.abs() < 1e-9 {
        return None;
    }
    Some([
        [c(1, 1, 2, 2) / det, c(0, 2, 2, 1) / det, c(0, 1, 1, 2) / det],
        [c(1, 2, 2, 0) / det, c(0, 0, 2, 2) / det, c(0, 2, 1, 0) / det],
        [c(1, 0, 2, 1) / det, c(0, 1, 2, 0) / det, c(0, 0, 1, 1) / det],
    ])
}

fn product(a: &Matrix, b: &Matrix) -> Matrix {
    let mut out = [[0.0; 3]; 3];
    for (r, row) in out.iter_mut().enumerate() {
        for (c, v) in row.iter_mut().enumerate() {
            *v = (0..3).map(|k| a[r][k] * b[k][c]).sum();
        }
    }
    out
}

/// Matriz de RGB para XYZ com branco D65.
pub fn to_xyz(p: [[f64; 2]; 3]) -> Option<Matrix> {
    let m: Matrix = [
        [p[0][0] / p[0][1], p[1][0] / p[1][1], p[2][0] / p[2][1]],
        [1.0, 1.0, 1.0],
        [(1.0 - p[0][0] - p[0][1]) / p[0][1], (1.0 - p[1][0] - p[1][1]) / p[1][1], (1.0 - p[2][0] - p[2][1]) / p[2][1]],
    ];
    let inv = inverse(&m)?;
    let w = [0.3127 / 0.329, 1.0, (1.0 - 0.3127 - 0.329) / 0.329];
    let s: Vec<f64> = (0..3).map(|r| (0..3).map(|c| inv[r][c] * w[c]).sum()).collect();
    Some(std::array::from_fn(|r| std::array::from_fn(|c| m[r][c] * s[c])))
}

/// O app do Windows mistura as primárias de BT.709 para P3 por um fator.
pub fn saturation_matrix(t: f64) -> Option<Matrix> {
    const REC709: [[f64; 2]; 3] = [[0.64, 0.33], [0.3, 0.6], [0.15, 0.06]];
    const P3: [[f64; 2]; 3] = [[0.68, 0.32], [0.265, 0.69], [0.15, 0.06]];
    let mix: [[f64; 2]; 3] = std::array::from_fn(|p| std::array::from_fn(|c| REC709[p][c] + (P3[p][c] - REC709[p][c]) * t));
    Some(product(&to_xyz(mix)?, &inverse(&to_xyz(REC709)?)?))
}

/// Acha o fator de uma matriz gravada no perfil.
fn saturation(m: &Matrix) -> Option<f32> {
    let mut best = (1.0, 0.0);
    for i in 0..=150 {
        let t = i as f64 / 100.0;
        let fit = saturation_matrix(t)?;
        let error = (0..9).map(|k| (fit[k / 3][k % 3] - m[k / 3][k % 3]).abs()).fold(0.0, f64::max);
        if error < best.0 {
            best = (error, t);
        }
    }
    (best.0 < 0.003).then_some(best.1 as f32)
}

fn fixed(b: &[u8], at: usize) -> Option<f32> {
    let v = i32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?);
    Some(v as f32 / 65536.0)
}

fn word(b: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?) as usize)
}

fn tag<'a>(icc: &'a [u8], name: &[u8; 4]) -> Option<&'a [u8]> {
    for i in 0..word(icc, 128)?.min(64) {
        let at = 132 + i * 12;
        if icc.get(at..at + 4)? == name {
            let (start, size) = (word(icc, at + 4)?, word(icc, at + 8)?);
            return icc.get(start..start + size);
        }
    }
    None
}

fn primary(icc: &[u8], name: &[u8; 4]) -> Option<[f32; 2]> {
    let t = tag(icc, name)?;
    let (x, y, z) = (fixed(t, 8)?, fixed(t, 12)?, fixed(t, 16)?);
    Some([x / (x + y + z), y / (x + y + z)])
}

fn is_neutral(mhc2: &[u8], count: usize, at: usize) -> bool {
    (0..count).all(|i| fixed(mhc2, at + 8 + i * 4).is_some_and(|v| (v - i as f32 / (count - 1).max(1) as f32).abs() < 0.002))
}

/// Lê a calibração: pico e preto vêm do bloco MHC2, tela cheia do bloco lumi.
pub fn parse_profile(icc: &[u8]) -> Option<Profile> {
    let m = tag(icc, b"MHC2")?;
    let count = word(m, 8)?;
    let (matrix, red, green, blue) = (word(m, 20)?, word(m, 24)?, word(m, 28)?, word(m, 32)?);
    let cell = |r: usize, c: usize| fixed(m, matrix + (r * 4 + c) * 4).unwrap_or(0.0) as f64;
    let mat: Matrix = std::array::from_fn(|r| std::array::from_fn(|c| cell(r, c)));
    let flat = (0..9).all(|k| (mat[k / 3][k % 3] - (k % 4 == 0) as u8 as f64).abs() < 0.002);
    let full = tag(icc, b"lumi").and_then(|t| fixed(t, 12)).unwrap_or(0.0);
    Some(Profile {
        light: Light { peak: fixed(m, 16)?, full, black: fixed(m, 12)? },
        primaries: [primary(icc, b"rXYZ")?, primary(icc, b"gXYZ")?, primary(icc, b"bXYZ")?],
        saturation: if flat { Some(0.0) } else { saturation(&mat) },
        neutral_curve: [red, green, blue].iter().all(|at| is_neutral(m, count, *at)),
        ..Default::default()
    })
}

fn file_date(path: &std::path::Path) -> String {
    let secs = std::fs::metadata(path).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs() as i64);
    // Dias desde 1970 para ano, mês e dia.
    let z = secs / 86_400 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    format!("{:04}-{m:02}-{d:02}", yoe + era * 400 + (m <= 2) as i64)
}

/// Nome do arquivo do perfil de HDR que está valendo nesta tela.
pub fn default_profile(adapter: LUID, source: u32) -> Option<String> {
    default_profile_kind(adapter, source, CPST_EXTENDED_DISPLAY_COLOR_MODE)
}

/// Nome do arquivo do perfil SDR que está valendo nesta tela (`CPST_STANDARD_DISPLAY_COLOR_MODE`).
pub fn default_sdr_profile(adapter: LUID, source: u32) -> Option<String> {
    default_profile_kind(adapter, source, CPST_STANDARD_DISPLAY_COLOR_MODE)
}

fn default_profile_kind(adapter: LUID, source: u32, subtype: COLORPROFILESUBTYPE) -> Option<String> {
    unsafe {
        let scopes = [WCS_PROFILE_MANAGEMENT_SCOPE_CURRENT_USER, WCS_PROFILE_MANAGEMENT_SCOPE_SYSTEM_WIDE];
        let name = scopes.iter().find_map(|s| ColorProfileGetDisplayDefault(*s, adapter, source, CPT_ICC, subtype).ok().filter(|n| !n.is_null()))?;
        let file = name.to_string().unwrap_or_default();
        let _ = windows::Win32::Foundation::LocalFree(Some(HLOCAL(name.0 as *mut _)));
        Some(file)
    }
}

/// Lista todos os perfis `.icc` / `.icm` instalados na pasta do Windows Color System.
pub fn list_color_profiles() -> Vec<String> {
    let dir = crate::sys::system_dir().join("spool\\drivers\\color");
    let Ok(rd) = std::fs::read_dir(&dir) else { return Vec::new() };
    let mut out: Vec<String> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let low = name.to_ascii_lowercase();
            (low.ends_with(".icc") || low.ends_with(".icm")).then_some(name)
        })
        .collect();
    out.sort_by_cached_key(|s| s.to_ascii_lowercase());
    out
}

fn active_profile(adapter: LUID, source: u32) -> Option<Profile> {
    let file = default_profile(adapter, source)?;
    let dir = crate::sys::system_dir().join("spool\\drivers\\color");
    let path = dir.join(&file);
    let mut p = parse_profile(&std::fs::read(&path).ok()?)?;
    p.date = file_date(&path);
    p.name = file;
    Some(p)
}

/// O que o Windows informa aos jogos, por nome de saída.
pub fn windows_light() -> HashMap<String, Light> {
    let mut out = HashMap::new();
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else { return out };
        let mut a = 0;
        while let Ok(adapter) = factory.EnumAdapters1(a) {
            a += 1;
            let mut o = 0;
            while let Ok(output) = adapter.EnumOutputs(o) {
                o += 1;
                let Ok(output) = output.cast::<IDXGIOutput6>() else { continue };
                let Ok(d) = output.GetDesc1() else { continue };
                let name = String::from_utf16_lossy(&d.DeviceName).trim_end_matches('\0').to_string();
                out.insert(name, Light { peak: d.MaxLuminance, full: d.MaxFullFrameLuminance, black: d.MinLuminance });
            }
        }
    }
    out
}

/// Ficha que a própria tela envia, pelo driver NVIDIA. O registro mostra o override, não a tela.
fn nvidia_edid(gdi: &str) -> Option<Vec<u8>> {
    #[repr(C)]
    struct Data {
        version: u32,
        edid: *mut u8,
        size: u32,
        rest: [u8; 36],
    }
    type Query = unsafe extern "C" fn(u32) -> *mut core::ffi::c_void;
    type Init = unsafe extern "C" fn() -> i32;
    type IdByName = unsafe extern "C" fn(*const u8, *mut u32) -> i32;
    type GetEdid = unsafe extern "C" fn(u32, *mut Data, *mut i32) -> i32;
    const HARDWARE: i32 = 5;
    unsafe {
        let module = LoadLibraryExW(w!("nvapi64.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
        let read = || -> Option<Vec<u8>> {
            let query: Query = std::mem::transmute(GetProcAddress(module, s!("nvapi_QueryInterface"))?);
            let init = query(0x0150_e828);
            let by_name = query(0xae45_7190);
            let get = query(0x436c_ed76);
            if init.is_null() || by_name.is_null() || get.is_null() {
                return None;
            }
            let (init, by_name, get): (Init, IdByName, GetEdid) = (std::mem::transmute(init), std::mem::transmute(by_name), std::mem::transmute(get));
            if init() != 0 {
                return None;
            }
            let mut id = 0;
            let name = format!("{gdi}\0");
            if by_name(name.as_ptr(), &mut id) != 0 {
                return None;
            }
            let mut buf = vec![0u8; 2048];
            let mut data = Data { version: 56 | (2 << 16), edid: buf.as_mut_ptr(), size: buf.len() as u32, rest: [0; 36] };
            let mut flag = HARDWARE;
            if get(id, &mut data, &mut flag) != 0 || flag != HARDWARE {
                return None;
            }
            buf.truncate(data.size as usize);
            Some(buf)
        };
        let out = read();
        let _ = FreeLibrary(module);
        out
    }
}

/// A leitura direta passa pelo cabo: uma vez por tela basta enquanto o Prisma estiver aberto.
/// Guarda `(edid_fisico, origem, chave_device_parameters_em_cache)` para evitar re-enumerar `Enum\DISPLAY` a cada 10 s.
static HARDWARE: Mutex<Option<HashMap<String, (Vec<u8>, &'static str, Option<String>)>>> = Mutex::new(None);

/// Sobrepõe quaisquer blocos presentes em `EDID_OVERRIDE` (`0..=7`) sobre uma cópia do `EDID` base,
/// preservando overrides parciais do CRU (ex.: apenas bloco `"1"` CTA-861 sem bloco `"0"`).
fn merge_edid_override(base: Option<&[u8]>, overrides: &[Option<Vec<u8>>]) -> Option<Vec<u8>> {
    let mut merged = base.map(|b| b.to_vec()).unwrap_or_default();
    let mut any = false;
    for (block, ov) in overrides.iter().enumerate() {
        let Some(data) = ov.as_ref().filter(|d| d.len() >= 128) else { continue };
        let start = block * 128;
        let end = start + 128;
        if start > merged.len() {
            continue;
        }
        if merged.len() < end {
            merged.resize(end, 0);
        }
        merged[start..end].copy_from_slice(&data[..128]);
        any = true;
    }
    (any && merged.len() >= 128).then_some(merged)
}

/// Lê blocos de `EDID_OVERRIDE` (`0`..`7`) mesclados sobre o `EDID` base (suporta overrides parciais do CRU).
fn read_edid_override(device_params_key: &str, base: Option<&[u8]>) -> Option<Vec<u8>> {
    let ov_key = format!("{device_params_key}\\EDID_OVERRIDE");
    if !reg::exists(Hive::Machine, &ov_key) {
        return None;
    }
    let blocks: Vec<Option<Vec<u8>>> = (0..8u32)
        .map(|b| reg::read(Hive::Machine, &ov_key, &b.to_string()).map(|(_, d)| d))
        .collect();
    merge_edid_override(base, &blocks)
}

/// Extrai `(edidManufactureId, edidProductCodeId)` no mesmo formato little-endian retornado pelo
/// `DISPLAYCONFIG_TARGET_DEVICE_NAME` do Windows, validando o cabeçalho EDID de 8 bytes.
fn edid_ids(raw: &[u8]) -> Option<(u16, u16)> {
    if raw.len() < 128 || raw[0..8] != [0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00] {
        return None;
    }
    Some((u16::from_le_bytes([raw[8], raw[9]]), u16::from_le_bytes([raw[10], raw[11]])))
}

/// Busca universal de EDID físico no Registro do Windows (`Enum\DISPLAY\<Model>\<Instance>\Device Parameters\EDID`),
/// funcionando igualmente em **AMD, Intel e NVIDIA** (com fallback por `edidManufactureId`/`edidProductCodeId`).
fn registry_physical_edid(device: &str, mfg_id: u16, prod_id: u16) -> Option<(Vec<u8>, String)> {
    let parts: Vec<&str> = device.split('#').collect();
    if parts.len() > 2 {
        let key = format!("SYSTEM\\CurrentControlSet\\Enum\\DISPLAY\\{}\\{}\\Device Parameters", parts[1], parts[2]);
        if let Some((_, raw)) = reg::read(Hive::Machine, &key, "EDID") {
            if edid_ids(&raw).is_some() {
                return Some((raw, key));
            }
        }
    }
    if mfg_id == 0 && prod_id == 0 {
        return None;
    }
    let root = "SYSTEM\\CurrentControlSet\\Enum\\DISPLAY";
    for model in reg::subkeys(Hive::Machine, root) {
        let mkey = format!("{root}\\{model}");
        for inst in reg::subkeys(Hive::Machine, &mkey) {
            let pkey = format!("{mkey}\\{inst}\\Device Parameters");
            if let Some((_, raw)) = reg::read(Hive::Machine, &pkey, "EDID") {
                if edid_ids(&raw) == Some((mfg_id, prod_id)) {
                    return Some((raw, pkey));
                }
            }
        }
    }
    None
}

fn hardware_edid(gdi: &str, device: &str, mfg_id: u16, prod_id: u16) -> Option<(Edid, &'static str, Option<String>)> {
    let mut seen = HARDWARE.lock().unwrap();
    let map = seen.get_or_insert_with(HashMap::new);
    if !map.contains_key(device) {
        let reg_entry = registry_physical_edid(device, mfg_id, prod_id);
        let reg_key = reg_entry.as_ref().map(|(_, k)| k.clone());
        if let Some(nv) = nvidia_edid(gdi).filter(|b| b.len() >= 128) {
            map.insert(device.to_string(), (nv, "NVAPI (DDC direto)", reg_key));
        } else if let Some((raw, key)) = reg_entry {
            map.insert(device.to_string(), (raw, "EDID físico (Windows/DDC)", Some(key)));
        }
    }
    let (raw, src, key) = map.get(device)?;
    Some((parse(raw), *src, key.clone()))
}

/// Valor sem documentação: 1 tem sido visto como HDR10 e 2 como Dolby Vision.
fn hdr_flavor(monitor: &str) -> Option<u32> {
    let store = "SYSTEM\\CurrentControlSet\\Control\\GraphicsDrivers\\MonitorDataStore";
    let newest = reg::subkeys(Hive::Machine, store).into_iter().filter(|k| k.starts_with(monitor)).max_by_key(|k| reg::written(Hive::Machine, &format!("{store}\\{k}")))?;
    reg::dword(Hive::Machine, &format!("{store}\\{newest}"), "HdrFlavor")
}

fn info_type<T>(h: &mut T, kind: DISPLAYCONFIG_DEVICE_INFO_TYPE, adapter: LUID, id: u32) -> bool {
    unsafe {
        let head = h as *mut T as *mut DISPLAYCONFIG_DEVICE_INFO_HEADER;
        (*head).r#type = kind;
        (*head).size = std::mem::size_of::<T>() as u32;
        (*head).adapterId = adapter;
        (*head).id = id;
        DisplayConfigGetDeviceInfo(head) == 0
    }
}

fn wide_text(s: &[u16]) -> String {
    String::from_utf16_lossy(&s[..s.iter().position(|c| *c == 0).unwrap_or(s.len())])
}

#[repr(C)]
#[derive(Default)]
struct ColorInfo2 {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    value: u32,
    encoding: i32,
    bits: u32,
    mode: u32,
}

#[repr(C)]
#[derive(Default)]
struct ColorInfoLegacy {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    value: u32,
    encoding: i32,
    bits: u32,
}

/// Decodifica os campos de `DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO_2` (Win11 24H2/25H2):
/// `(mode, hdr_support, hdr_user_enabled, acm_supported, acm_active, limited_by_policy)`.
pub(crate) fn decode_color_info2(value: u32, mode: u32) -> (u32, bool, bool, bool, bool, bool) {
    let limited_by_policy = value & 0x08 != 0;
    let hdr_support = value & 0x10 != 0;
    let hdr_user_enabled = value & 0x20 != 0;
    let acm_supported = value & 0x40 != 0;
    let wcg_user = value & 0x80 != 0;
    let acm_active = mode == 1 || (wcg_user && mode != 2);
    (mode, hdr_support, hdr_user_enabled, acm_supported, acm_active, limited_by_policy)
}

pub fn screens() -> Vec<Screen> {
    let mut out = Vec::new();
    let reported = windows_light();
    unsafe {
        let (mut np, mut nm) = (0u32, 0u32);
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm).ok().is_err() {
            return out;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
        if QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut np, paths.as_mut_ptr(), &mut nm, modes.as_mut_ptr(), None).ok().is_err() {
            return out;
        }
        for p in &paths[..np as usize] {
            let (adapter, target) = (p.targetInfo.adapterId, p.targetInfo.id);
            let mut s = Screen::default();
            let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
            let mut name = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
            let gdi = if info_type(&mut source, DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, p.sourceInfo.adapterId, p.sourceInfo.id) { wide_text(&source.viewGdiDeviceName) } else { String::new() };
            if !info_type(&mut name, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, adapter, target) {
                continue;
            }
            s.name = wide_text(&name.monitorFriendlyDeviceName);
            let device = wide_text(&name.monitorDevicePath);
            let parts: Vec<&str> = device.split('#').collect();
            let mode = p.targetInfo.Anonymous.modeInfoIdx as usize;
            if mode < nm as usize {
                let signal = modes[mode].Anonymous.targetMode.targetVideoSignalInfo;
                s.size = (signal.activeSize.cx, signal.activeSize.cy);
            }
            let rate = p.targetInfo.refreshRate;
            s.hz = rate.Numerator as f32 / rate.Denominator.max(1) as f32;
            let mut color = ColorInfo2::default();
            if info_type(&mut color, DISPLAYCONFIG_DEVICE_INFO_TYPE(15), adapter, target) {
                let (m, hdr_sup, hdr_usr, acm_sup, acm_on, policy) = decode_color_info2(color.value, color.mode);
                s.mode = m;
                s.bits = color.bits;
                s.hdr_support = hdr_sup;
                s.hdr_user_enabled = hdr_usr;
                s.acm_supported = acm_sup;
                s.acm_active = acm_on;
                s.limited_by_policy = policy;
            } else {
                // Fallback para Windows 10 / 11 < 24H2 (`DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO`).
                let mut legacy = ColorInfoLegacy::default();
                if info_type(&mut legacy, DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO, adapter, target) {
                    s.bits = legacy.bits;
                    let supported = legacy.value & 0x01 != 0;
                    let enabled = legacy.value & 0x02 != 0;
                    let wcg_enforced = legacy.value & 0x04 != 0;
                    s.hdr_support = supported && !wcg_enforced;
                    s.acm_supported = wcg_enforced;
                    s.acm_active = enabled && wcg_enforced;
                    s.mode = if enabled && !wcg_enforced { 2 } else if s.acm_active { 1 } else { 0 };
                }
            }
            let mut white = DISPLAYCONFIG_SDR_WHITE_LEVEL::default();
            if info_type(&mut white, DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL, adapter, target) {
                s.sdr_white = white.SDRWhiteLevel as f32 / 1000.0 * 80.0;
            }
            s.windows = reported.get(&gdi).copied();
            s.adapter = p.sourceInfo.adapterId;
            s.source = p.sourceInfo.id;
            s.target = target;
            s.gdi = gdi.clone();
            let mut cached_key = None;
            if let Some((hw, src, key)) = hardware_edid(&gdi, &device, name.edidManufactureId, name.edidProductCodeId) {
                s.hardware = Some(hw);
                s.edid_source = src;
                cached_key = key;
            }
            let key = cached_key.or_else(|| {
                (parts.len() > 2).then(|| format!("SYSTEM\\CurrentControlSet\\Enum\\DISPLAY\\{}\\{}\\Device Parameters", parts[1], parts[2]))
            });
            if let Some(key) = key {
                let base_raw = reg::read(Hive::Machine, &key, "EDID").map(|(_, e)| e);
                let ov = read_edid_override(&key, base_raw.as_deref());
                s.overridden = ov.is_some() || reg::exists(Hive::Machine, &format!("{key}\\EDID_OVERRIDE"));
                s.active = ov.as_deref().or(base_raw.as_deref()).map(parse);
            }
            if parts.len() > 1 {
                s.hdr_flavor = hdr_flavor(parts[1]);
            }
            s.profile = active_profile(p.sourceInfo.adapterId, p.sourceInfo.id);
            s.sdr_profile = default_sdr_profile(p.sourceInfo.adapterId, p.sourceInfo.id);
            out.push(s);
        }
    }
    // Quem aceita HDR vem primeiro.
    out.sort_by_key(|s| !s.hdr_support);
    out
}

fn package_exists(prefix: &str) -> bool {
    reg::subkeys(Hive::User, "Software\\Classes\\Local Settings\\Software\\Microsoft\\Windows\\CurrentVersion\\AppModel\\Repository\\Packages").iter().any(|k| k.starts_with(prefix))
}

pub fn read() -> Info {
    Info {
        screens: screens(),
        sound: audio::default_output(),
        dv_app: package_exists("DolbyLaboratories.DolbyVisionAccess_"),
        dolby_app: package_exists("DolbyLaboratories.DolbyAccess_"),
    }
}

/// Lê em segundo plano e mantém a leitura anterior na tela até terminar.
pub fn load(shared: Shared, window: isize) {
    {
        let mut s = shared.lock().unwrap();
        if s.busy {
            return;
        }
        s.busy = true;
    }
    let _ = std::thread::Builder::new().name("hdr".into()).spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let info = read();
        CoUninitialize();
        shared.lock().unwrap().done(info);
        let _ = InvalidateRect(Some(HWND(window as *mut _)), None, false);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn button_shows_only_its_own_read() {
        let mut s = State::default();
        assert!(s.stale());
        // Leitura da página: o botão continua "Ler de novo".
        s.busy = true;
        assert!(!s.reading());
        // O botão pediu no meio dela: "Lendo…" até ela acabar.
        s.asked = true;
        assert!(s.reading());
        s.done(Info::default());
        assert!(!s.reading() && !s.busy && !s.asked && s.info.is_some());
        // Recém-lida: a página espera `EVERY` para reler.
        assert!(!s.stale());
        s.at = Some(Instant::now() - EVERY);
        assert!(s.stale());
    }

    #[test]
    fn parses_cta861_3_static_hdr_metadata_and_unspecified_zeros() {
        // EDID sintético 256 bytes: bloco base (cabeçalho válido + primárias Rec.709) + extensão CTA-861.3.
        let mut edid = vec![0u8; 256];
        edid[0..8].copy_from_slice(&[0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00]);
        // Primárias aproximadas em 10 bits: R=(0.64,0.33), G=(0.30,0.60), B=(0.15,0.06).
        let enc = |v: f32| (v * 1024.0).round() as u32;
        let (rx, ry, gx, gy, bx, by) = (enc(0.64), enc(0.33), enc(0.30), enc(0.60), enc(0.15), enc(0.06));
        edid[25] = (((rx & 3) << 6) | ((ry & 3) << 4) | ((gx & 3) << 2) | (gy & 3)) as u8;
        edid[26] = (((bx & 3) << 6) | ((by & 3) << 4)) as u8;
        edid[27] = (rx >> 2) as u8;
        edid[28] = (ry >> 2) as u8;
        edid[29] = (gx >> 2) as u8;
        edid[30] = (gy >> 2) as u8;
        edid[31] = (bx >> 2) as u8;
        edid[32] = (by >> 2) as u8;
        // Bloco de extensão CTA-861 (tag 0x02, rev 3, dtd_offset = 18).
        let ext = &mut edid[128..256];
        ext[0] = 0x02;
        ext[1] = 0x03;
        ext[2] = 11;
        // Extended Tag Block (tag=7, len=6): ext_tag=6 (HDR Static Metadata), EOTF=PQ|HLG (0x0C), desc=1,
        // MaxCLL CV=138 (~995 nits), MaxFALL CV=96 (400 nits), MinLum CV=18 (~0.05 nits).
        ext[4] = (7 << 5) | 6;
        ext[5] = 0x06;
        ext[6] = 0x04 | 0x08;
        ext[7] = 0x01;
        ext[8] = 138;
        ext[9] = 96;
        ext[10] = 18;

        let parsed = parse(&edid);
        assert!(parsed.pq_eotf && parsed.hlg_eotf);
        assert!((parsed.primaries[0][0] - 0.64).abs() < 0.002);
        let l = parsed.light.expect("CTA-861.3 light block");
        assert!((l.peak - 995.0).abs() < 10.0, "peak={}", l.peak);
        assert!((l.full - 400.0).abs() < 2.0, "full={}", l.full);
        assert!(l.black > 0.03 && l.black < 0.07, "black={}", l.black);

        // Valores 0 significam "não especificado" no CTA-861.3 (não 50 nits!).
        edid[128 + 8] = 0;
        edid[128 + 9] = 0;
        edid[128 + 10] = 0;
        let zeroed = parse(&edid);
        assert!(zeroed.pq_eotf && zeroed.light.is_none());

        // Cabeçalho inválido / buffer truncado: não entra em pânico e devolve vazio.
        assert!(parse(&[1, 2, 3]).light.is_none());
    }

    #[test]
    fn decodes_win11_24h2_acm_and_hdr_flags() {
        // WCG / ACM ativo em SDR (mode=1, wideColorSupported=0x40, wideColorUserEnabled=0x80, hdrSupported=0x10).
        let (mode, hdr_sup, hdr_usr, acm_sup, acm_on, policy) = decode_color_info2(0x01 | 0x02 | 0x10 | 0x40 | 0x80, 1);
        assert_eq!((mode, hdr_sup, hdr_usr, acm_sup, acm_on, policy), (1, true, false, true, true, false));
        // HDR ligado (mode=2): ACM SDR não é reportado como conflito ativo.
        let (mode, hdr_sup, hdr_usr, acm_sup, acm_on, _) = decode_color_info2(0x01 | 0x02 | 0x10 | 0x20 | 0x40 | 0x80, 2);
        assert_eq!((mode, hdr_sup, hdr_usr, acm_sup, acm_on), (2, true, true, true, false));
    }

    #[test]
    fn edid_ids_matches_windows_displayconfig_byte_order() {
        let mut edid = vec![0u8; 128];
        edid[0..8].copy_from_slice(&[0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00]);
        // Bytes 8..12 reais de EDID no Windows: `DISPLAYCONFIG_TARGET_DEVICE_NAME` expõe ambos em little-endian.
        edid[8..12].copy_from_slice(&[0x63, 0x18, 0x15, 0x96]);
        assert_eq!(edid_ids(&edid), Some((0x1863, 0x9615)));
        assert_eq!(edid_ids(&edid[..64]), None);
    }

    #[test]
    fn merges_partial_cru_block1_edid_override() {
        let mut base = vec![0u8; 128];
        base[0..8].copy_from_slice(&[0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00]);
        let mut ext1 = vec![0u8; 128];
        ext1[0] = 0x02;
        ext1[1] = 0x03;
        ext1[2] = 11;
        ext1[4] = (7 << 5) | 6;
        ext1[5] = 0x06;
        ext1[6] = 0x04;
        ext1[7] = 0x01;
        ext1[8] = 138; // ~995 nits MaxCLL
        let merged = merge_edid_override(Some(&base), &[None, Some(ext1)]).expect("block 1 partial override");
        assert_eq!(merged.len(), 256);
        let parsed = parse(&merged);
        assert!(parsed.pq_eotf);
        assert!((parsed.light.unwrap().peak - 995.0).abs() < 10.0);
        assert!(merge_edid_override(Some(&base), &[None, None]).is_none());
    }
}

//! Medidor sobre o jogo: janela própria, sem nada dentro do processo do jogo.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use windows::core::*;
use windows::Win32::Devices::Display::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{
    EnumDisplaySettingsW, GetMonitorInfoW, MonitorFromRect, DEVMODEW, ENUM_CURRENT_SETTINGS,
    MONITORINFOEXW, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_BINARY};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::config::{Config, MeterGame};
use crate::i18n::comma;
use crate::overlays::{focus_monitor, register};
use crate::sys::frames::{self, Bottleneck, PresentMode, Stats, Tracker};
use crate::sys::gamelog::{self, Log};
use crate::sys::inject::{self, Limiter, Status};
use crate::sys::stutter;
use crate::sys::{drs, fileinfo, hdr, monitor, power};
use crate::ui::gfx::*;
use crate::ui::layered::{create_overlay, ensure_topmost, Layered, OverlayTextCache, VisualHasher};

pub const VIEW_OFF: u8 = 0;
pub const VIEW_COMPACT: u8 = 1;
pub const VIEW_FULL: u8 = 2;

pub const ITEM_FPS: u32 = 1 << 0;
pub const ITEM_FRAME: u32 = 1 << 1;
pub const ITEM_LATENCY: u32 = 1 << 2;
pub const ITEM_LIMIT: u32 = 1 << 3;
pub const ITEM_UPSCALE: u32 = 1 << 4;
pub const ITEM_GEN: u32 = 1 << 5;
pub const ITEM_REFLEX: u32 = 1 << 6;
pub const ITEM_HDR: u32 = 1 << 7;
pub const ITEM_CPU: u32 = 1 << 8;
pub const ITEM_GPU: u32 = 1 << 9;
pub const ITEM_MEM: u32 = 1 << 10;
pub const ITEM_IO: u32 = 1 << 11;
pub const ITEM_MODE: u32 = 1 << 12;
pub const ITEM_TIME: u32 = 1 << 13;
pub const ITEM_LOG: u32 = 1 << 14;
pub const ITEM_POWER: u32 = 1 << 15;
/// Itens a mais da barra compacta.
pub const COMPACT_RAM: u32 = 1 << 0;
pub const COMPACT_CPU_TEMP: u32 = 1 << 1;
pub const COMPACT_GPU_TEMP: u32 = 1 << 2;
pub const COMPACT_POWER: u32 = 1 << 3;
pub const ITEMS_DEFAULT: u32 = ITEM_FPS | ITEM_FRAME | ITEM_LATENCY | ITEM_LIMIT | ITEM_UPSCALE | ITEM_GEN | ITEM_CPU | ITEM_GPU | ITEM_MEM | ITEM_LOG | ITEM_POWER;

/// Janela estatística do limitador automático: aquecimento + convergência sequencial em 30–45 s.
pub const AUTO_WARMUP_SECS: usize = 6;
pub const AUTO_MIN_SECS: usize = 30;
pub const AUTO_MAX_SECS: usize = 45;
/// Duração padrão de uma captura do Comparador A/B ("Antes vs Depois").
pub const AB_TARGET_SECS: u32 = 60;
const COMPACT_W: f32 = 760.0;
const COMPACT_H: f32 = 40.0;
const COMPACT_TOP: f32 = 7.0;
const FULL_W: f32 = 340.0;
const EDGE: f32 = 24.0;
/// A linha do tempo de quadro. Abaixo disto é ruído de quando o jogo chama a apresentação, e ela fica parada.
const STRIP_QUIET: f32 = 1.0;
/// Variação em ms que enche meia altura, igual em qualquer FPS.
const STRIP_RANGE: f32 = 12.0;
/// Espera depois de abrir o jogo: carregar cedo é a causa mais comum de queda.
const INJECT_AFTER: u64 = 8;
const VRAM_NEAR: f32 = 90.0;
const WARN_RED: Color = REC;
/// Segundos com o jogo em foco e nenhum programa apresentando antes de religar o rastreamento.
const SILENT_SECS: u32 = 6;
const RETRY_SECS: u64 = 5;

/// O que o jogo carregou. Carregado não prova que está ligado, e a tela diz isso.
#[derive(Clone, Default, Debug)]
pub struct Found {
    pub upscaler: String,
    pub version: String,
    pub frame_gen: String,
    pub reflex: bool,
    /// Fornecedor de baixa latência detectado no jogo/driver (NVIDIA Reflex, AMD Anti-Lag 2, Intel XeLL).
    pub low_latency_vendor: String,
    /// A API pelas dlls carregadas (bits de `games`).
    pub api: u8,
}

#[derive(Default)]
pub struct Session {
    pub exe: String,
    pub pid: u32,
    pub started: Option<Instant>,
    pub anti_cheat: bool,
    pub engine: crate::games::EngineKind,
    pub engine_ver: [u16; 3],
    /// Smooth Motion (geração de quadros do driver NVIDIA `0xB0D3_84C0`) ligado no perfil.
    pub smooth_motion: bool,
    /// Taxa de atualização atual da tela (Hz) lida ao entrar no jogo.
    pub refresh_hz: f32,
    /// Faixa real VRR lida do EDID do monitor `(min_hz, max_hz)`, quando disponível.
    pub vrr_min_hz: Option<f32>,
    pub vrr_max_hz: Option<f32>,
    /// VRR/G-Sync/FreeSync suportado ou ativo na tela.
    pub vrr_active: bool,
    /// Limite com que o jogo abriu: o driver só lê nessa hora.
    pub opened: Option<u32>,
    opened_preset: u8,
    inject_tried: bool,
    /// Por que a injeção não está valendo neste jogo agora.
    inject_note: Option<&'static str>,
    pub measured: VecDeque<f32>,
}

// =========================================================================
// Persistência extra do Medidor em `medidor_extra.ini` (sem tocar em config.rs)
// =========================================================================

#[derive(Default)]
struct ExtraStore {
    quiet_games: HashSet<String>,
    fractional_milli: HashMap<String, u32>,
    bg_eco_fps: HashMap<String, u32>,
    ab_a: Option<AbRun>,
    ab_b: Option<AbRun>,
}

fn extra_path() -> std::path::PathBuf {
    crate::config::data_dir().join("medidor_extra.ini")
}

fn parse_extra_ini(text: &str) -> ExtraStore {
    let mut s = ExtraStore::default();
    for line in text.lines() {
        if let Some((k, v)) = line.split_once('=') {
            match k.trim() {
                "quiet_games" => {
                    for item in v.split(',').map(str::trim).filter(|x| !x.is_empty()) {
                        s.quiet_games.insert(item.to_ascii_lowercase());
                    }
                }
                "fractional_milli" => {
                    for item in v.split(',').map(str::trim).filter(|x| !x.is_empty()) {
                        if let Some((exe, val)) = item.rsplit_once(':') {
                            if let Ok(m) = val.trim().parse::<u32>() {
                                if (20_000..=1_023_000).contains(&m) && !exe.trim().is_empty() {
                                    s.fractional_milli.insert(exe.trim().to_ascii_lowercase(), m);
                                }
                            }
                        }
                    }
                }
                "bg_eco_fps" => {
                    for item in v.split(',').map(str::trim).filter(|x| !x.is_empty()) {
                        if let Some((exe, val)) = item.rsplit_once(':') {
                            if let Ok(fps) = val.trim().parse::<u32>() {
                                if (5..=240).contains(&fps) && !exe.trim().is_empty() {
                                    s.bg_eco_fps.insert(exe.trim().to_ascii_lowercase(), fps);
                                }
                            }
                        }
                    }
                }
                "ab_run_a" => {
                    s.ab_a = serde_json::from_str(v.trim()).ok();
                }
                "ab_run_b" => {
                    s.ab_b = serde_json::from_str(v.trim()).ok();
                }
                _ => {}
            }
        }
    }
    s
}

fn format_extra_ini(s: &ExtraStore) -> String {
    let mut games: Vec<&str> = s.quiet_games.iter().map(String::as_str).collect();
    games.sort_unstable();
    let mut out = format!("quiet_games={}\n", games.join(","));
    if !s.fractional_milli.is_empty() {
        let mut frac: Vec<(&str, u32)> = s.fractional_milli.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        frac.sort_unstable_by_key(|(k, _)| *k);
        let joined: Vec<String> = frac.into_iter().map(|(k, v)| format!("{k}:{v}")).collect();
        out += &format!("fractional_milli={}\n", joined.join(","));
    }
    if !s.bg_eco_fps.is_empty() {
        let mut eco: Vec<(&str, u32)> = s.bg_eco_fps.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        eco.sort_unstable_by_key(|(k, _)| *k);
        let joined: Vec<String> = eco.into_iter().map(|(k, v)| format!("{k}:{v}")).collect();
        out += &format!("bg_eco_fps={}\n", joined.join(","));
    }
    if let Some(a) = &s.ab_a {
        if let Ok(j) = serde_json::to_string(a) {
            out += &format!("ab_run_a={j}\n");
        }
    }
    if let Some(b) = &s.ab_b {
        if let Ok(j) = serde_json::to_string(b) {
            out += &format!("ab_run_b={j}\n");
        }
    }
    out
}

fn extra_store() -> &'static Mutex<ExtraStore> {
    static STORE: OnceLock<Mutex<ExtraStore>> = OnceLock::new();
    STORE.get_or_init(|| {
        let s = std::fs::read_to_string(extra_path()).map_or_else(|_| ExtraStore::default(), |t| parse_extra_ini(&t));
        Mutex::new(s)
    })
}

fn flush_extra(s: &ExtraStore) {
    let out = format_extra_ini(s);
    let path = extra_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("ini.tmp");
    if std::fs::write(&tmp, &out).is_ok() {
        if std::fs::rename(&tmp, &path).is_err() {
            let _ = std::fs::write(&path, &out);
            let _ = std::fs::remove_file(&tmp);
        }
    } else {
        let _ = std::fs::write(&path, &out);
    }
}

/// Modo Silêncio / Eficiência (W/FPS) ligado para este jogo?
pub fn is_quiet_game(exe: &str) -> bool {
    if exe.is_empty() {
        return false;
    }
    extra_store().lock().unwrap().quiet_games.contains(&exe.to_ascii_lowercase())
}

/// Liga ou desliga o Modo Silêncio / Eficiência (W/FPS) para este jogo e persiste em `medidor_extra.ini`.
pub fn set_quiet_game(exe: &str, on: bool) {
    if exe.is_empty() {
        return;
    }
    let mut g = extra_store().lock().unwrap();
    let key = exe.to_ascii_lowercase();
    if on {
        g.quiet_games.insert(key);
    } else {
        g.quiet_games.remove(&key);
    }
    flush_extra(&g);
}

/// Limite fracionário exato em milésimos de FPS (`59_940`, `119_880`, VRR ideal, etc.) salvo para este jogo.
pub fn fractional_milli(exe: &str) -> Option<u32> {
    if exe.is_empty() {
        return None;
    }
    extra_store().lock().unwrap().fractional_milli.get(&exe.to_ascii_lowercase()).copied()
}

/// Define ou remove o limite fracionário exato em milésimos de FPS e persiste em `medidor_extra.ini`.
pub fn set_fractional_milli(exe: &str, milli: Option<u32>) {
    if exe.is_empty() {
        return;
    }
    let mut g = extra_store().lock().unwrap();
    let key = exe.to_ascii_lowercase();
    let changed = match milli.filter(|m| (20_000..=1_023_000).contains(m)) {
        Some(m) => g.fractional_milli.insert(key, m) != Some(m),
        None => g.fractional_milli.remove(&key).is_some(),
    };
    if changed {
        flush_extra(&g);
    }
}

/// Limite automático de Economia em 2º plano (em FPS, 0 = desligado) salvo para este jogo.
pub fn bg_eco_fps(exe: &str) -> u32 {
    if exe.is_empty() {
        return 0;
    }
    extra_store().lock().unwrap().bg_eco_fps.get(&exe.to_ascii_lowercase()).copied().unwrap_or(0)
}

/// Liga (`fps > 0`, ex.: 30) ou desliga (`0`) a Economia em 2º plano para este jogo e persiste em `medidor_extra.ini`.
pub fn set_bg_eco_fps(exe: &str, fps: u32) {
    if exe.is_empty() {
        return;
    }
    let mut g = extra_store().lock().unwrap();
    let key = exe.to_ascii_lowercase();
    let changed = if (5..=240).contains(&fps) {
        g.bg_eco_fps.insert(key, fps) != Some(fps)
    } else {
        g.bg_eco_fps.remove(&key).is_some()
    };
    if changed {
        flush_extra(&g);
    }
}

/// Preset 1-clique `VRR Ideal` (fórmula Blurbusters/Reflex com precisão fracionária de 0,001 FPS).
pub fn vrr_ideal_milli(refresh_hz: f32) -> u32 {
    let hz = if refresh_hz.is_finite() && refresh_hz >= 30.0 { refresh_hz as f64 } else { 60.0 };
    let ideal = hz * 3600.0 / (hz + 3600.0);
    (ideal * 1000.0).round().clamp(20_000.0, 1_023_000.0) as u32
}

/// Preset 1-clique sub-harmônico exato (`refresh_hz / div` em milésimos de FPS, ex.: 119,88 Hz ÷ 2 = 59_940).
pub fn subharmonic_milli(refresh_hz: f32, div: u32) -> u32 {
    let hz = if refresh_hz.is_finite() && refresh_hz >= 30.0 { refresh_hz as f64 } else { 60.0 };
    ((hz * 1000.0) / div.max(1) as f64).round().clamp(20_000.0, 1_023_000.0) as u32
}

/// Resolve o valor final em milésimos de FPS usando o override fracionário quando compatível com `base_fps`.
pub fn resolve_limit_milli(limit_mode: u8, base_fps: u32, fractional_override: Option<u32>) -> u32 {
    if limit_mode == 0 || base_fps == 0 {
        return 0;
    }
    if limit_mode == 2 {
        if let Some(m) = fractional_override.filter(|m| (20_000..=1_023_000).contains(m)) {
            if (m + 500) / 1000 == base_fps {
                return m;
            }
        }
    }
    base_fps.saturating_mul(1000)
}

/// Limite efetivo em milésimos de FPS para o jogo `exe` (lendo `fractional_milli` de `medidor_extra.ini`).
pub fn effective_fps_milli(exe: &str, limit_mode: u8, base_fps: u32) -> u32 {
    resolve_limit_milli(limit_mode, base_fps, fractional_milli(exe))
}

/// Formata milésimos de FPS de forma limpa (`60_000` -> `"60"`, `59_940` -> `"59,94"`, `138_462` -> `"138,46"`).
pub fn format_fps_milli(milli: u32) -> String {
    if milli % 1000 == 0 {
        (milli / 1000).to_string()
    } else {
        let s = format!("{:.2}", milli as f64 / 1000.0);
        let trimmed = s.trim_end_matches('0').trim_end_matches('.');
        trimmed.replace('.', comma())
    }
}

pub fn saved_ab_runs() -> (Option<AbRun>, Option<AbRun>) {
    let g = extra_store().lock().unwrap();
    (g.ab_a.clone(), g.ab_b.clone())
}

pub fn save_ab_runs(a: Option<&AbRun>, b: Option<&AbRun>) {
    let mut g = extra_store().lock().unwrap();
    g.ab_a = a.cloned();
    g.ab_b = b.cloned();
    flush_extra(&g);
}

// =========================================================================
// Leitura de faixa real VRR (min/max Hz) pelo EDID da tela
// =========================================================================

/// Extrai `(vrr_min_hz, vrr_max_hz)` de um bloco EDID padrão (128+ bytes):
/// 1) CTA-861 AMD FreeSync VSDB (`OUI 1A-00-00`);
/// 2) CTA-861 HDMI 2.1 Forum VSDB (`OUI D8-5D-C4`, tratando `VRRmax == 0` como `native_hz`);
/// 3) Descritor Monitor Range Limits (`00 00 00 FD`) SOMENTE quando `is_displayport == true`,
///    EDID 1.4+ com flag Continuous Frequency (`edid[18] == 1 && edid[19] >= 4 && (edid[24] & 1) != 0`)
///    e `max_hz >= 90` (telas fixas 60/75 Hz com `0xFD` retornam `None`).
pub fn parse_edid_vrr_range_for(edid: &[u8], is_displayport: bool, native_hz: f32) -> Option<(f32, f32)> {
    if edid.len() < 128 {
        return None;
    }
    // 1. Extensões CTA-861 (tag 0x02)
    for ext in edid[128..].chunks_exact(128).filter(|c| c[0] == 0x02) {
        let end = (ext[2] as usize).clamp(4, 127);
        let mut i = 4usize;
        while i < end {
            let tag = ext[i] >> 5;
            let len = (ext[i] & 0x1F) as usize;
            let Some(b) = ext.get(i + 1..i + 1 + len) else { break };
            if tag == 3 && b.len() >= 7 {
                // AMD FreeSync VSDB: IEEE OUI 00-00-1A (little-endian: 1A 00 00)
                if b[0..3] == [0x1A, 0x00, 0x00] {
                    let min_hz = b[5] as f32;
                    let max_hz = b[6] as f32;
                    if (24.0..=240.0).contains(&min_hz) && max_hz > min_hz + 5.0 {
                        return Some((min_hz, max_hz));
                    }
                }
                // HDMI 2.1 Forum VSDB: IEEE OUI C4-5D-D8 (little-endian: D8 5D C4)
                if b[0..3] == [0xD8, 0x5D, 0xC4] && b.len() >= 10 {
                    let min_hz = (b[8] & 0x3F) as f32;
                    let max_hi = ((b[8] >> 6) as u16) << 8;
                    let raw_max = (max_hi | b[9] as u16) as f32;
                    let max_hz = if raw_max == 0.0 && native_hz > min_hz + 5.0 { native_hz } else { raw_max };
                    if (20.0..=60.0).contains(&min_hz) && max_hz > min_hz + 5.0 && max_hz <= 600.0 {
                        return Some((min_hz, max_hz));
                    }
                }
            }
            i += 1 + len;
        }
    }
    // 2. Descritor Monitor Range Limits (0xFD): só indica Adaptive-Sync em DisplayPort EDID 1.4+
    // com bit Continuous Frequency ativo e teto >= 90 Hz (evita falso positivo em monitores fixos 60/75 Hz).
    let continuous_edid14 = edid[18] == 1 && edid[19] >= 4 && (edid[24] & 0x01) != 0;
    if is_displayport && continuous_edid14 {
        for off in [54usize, 72, 90, 108] {
            let d = &edid[off..off + 18];
            if d[0] == 0 && d[1] == 0 && d[2] == 0 && d[3] == 0xFD {
                let flags = d[4];
                let min_off = if flags & 0x01 != 0 { 255u16 } else { 0 };
                let max_off = if flags & 0x02 != 0 { 255u16 } else { 0 };
                let min_hz = (d[5] as u16 + min_off) as f32;
                let max_hz = (d[6] as u16 + max_off) as f32;
                if (24.0..=240.0).contains(&min_hz) && max_hz >= 90.0 && max_hz > min_hz + 5.0 && max_hz <= 600.0 {
                    return Some((min_hz, max_hz));
                }
            }
        }
    }
    None
}

/// Wrapper padrão (sem assumir DisplayPort): reconhece apenas blocos VRR explícitos (FreeSync / HDMI 2.1).
#[cfg(test)]
pub fn parse_edid_vrr_range(edid: &[u8]) -> Option<(f32, f32)> {
    parse_edid_vrr_range_for(edid, false, 0.0)
}

/// Retorna o nome GDI (`\\.\DISPLAYx`) do monitor correspondente ao retângulo informado.
fn monitor_device_name(mon: RECT) -> Option<Vec<u16>> {
    unsafe {
        let hmon = MonitorFromRect(&mon, MONITOR_DEFAULTTONEAREST);
        if hmon.is_invalid() {
            return None;
        }
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if !GetMonitorInfoW(hmon, &mut info.monitorInfo as *mut _ as *mut _).as_bool() {
            return None;
        }
        let end = info.szDevice.iter().position(|&c| c == 0).unwrap_or(info.szDevice.len());
        if end == 0 {
            return None;
        }
        let mut out = info.szDevice[..end].to_vec();
        out.push(0);
        Some(out)
    }
}

/// Lê o EDID do monitor que hospeda o jogo (`mon`) no Registro do Windows via `QueryDisplayConfig`.
fn probe_edid_vrr_range(mon: RECT, native_hz: f32) -> Option<(f32, f32)> {
    let want_gdi = monitor_device_name(mon);
    unsafe {
        let (mut np, mut nm) = (0u32, 0u32);
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm).ok().is_err() {
            return None;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
        if QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut np, paths.as_mut_ptr(), &mut nm, modes.as_mut_ptr(), None).ok().is_err() {
            return None;
        }
        for p in &paths[..np as usize] {
            if let Some(want) = &want_gdi {
                let mut src = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
                src.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
                src.header.size = std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
                src.header.adapterId = p.sourceInfo.adapterId;
                src.header.id = p.sourceInfo.id;
                if DisplayConfigGetDeviceInfo(&mut src.header) != 0 {
                    continue;
                }
                let s_end = src.viewGdiDeviceName.iter().position(|&c| c == 0).unwrap_or(src.viewGdiDeviceName.len());
                if src.viewGdiDeviceName[..s_end] != want[..want.len().saturating_sub(1)] {
                    continue;
                }
            }
            let is_dp = matches!(
                p.targetInfo.outputTechnology,
                DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EXTERNAL
                    | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED
            );
            let mut target = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
            target.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
            target.header.size = std::mem::size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32;
            target.header.adapterId = p.targetInfo.adapterId;
            target.header.id = p.targetInfo.id;
            if DisplayConfigGetDeviceInfo(&mut target.header) != 0 {
                continue;
            }
            let raw = &target.monitorDevicePath;
            let end = raw.iter().position(|&c| c == 0).unwrap_or(raw.len());
            let dev_path = String::from_utf16_lossy(&raw[..end]);
            // Formato típico: `\\?\DISPLAY#SAM7123#5&12345&0&UID4352#{e6f07b5f-...}`
            let parts: Vec<&str> = dev_path.split('#').collect();
            if parts.len() >= 3 {
                let subkey = format!("SYSTEM\\CurrentControlSet\\Enum\\DISPLAY\\{}\\{}\\Device Parameters", parts[1], parts[2]);
                let sub_w: Vec<u16> = subkey.encode_utf16().chain(Some(0)).collect();
                let mut len = 0u32;
                let st = RegGetValueW(HKEY_LOCAL_MACHINE, PCWSTR(sub_w.as_ptr()), w!("EDID"), RRF_RT_REG_BINARY, None, None, Some(&mut len));
                if st == ERROR_SUCCESS && len >= 128 && len <= 4096 {
                    let mut buf = vec![0u8; len as usize];
                    let st2 = RegGetValueW(
                        HKEY_LOCAL_MACHINE,
                        PCWSTR(sub_w.as_ptr()),
                        w!("EDID"),
                        RRF_RT_REG_BINARY,
                        None,
                        Some(buf.as_mut_ptr() as *mut _),
                        Some(&mut len),
                    );
                    if st2 == ERROR_SUCCESS {
                        if let Some(range) = parse_edid_vrr_range_for(&buf[..len as usize], is_dp, native_hz) {
                            return Some(range);
                        }
                    }
                }
            }
            // Se encontramos exatamente o monitor em foco e ele não tem VRR no EDID, não caímos para outro monitor.
            if want_gdi.is_some() {
                return None;
            }
        }
    }
    None
}

// =========================================================================
// DynamicCap 2.0: Multi-Sinal (GPUBusy, CPU Thread, VRAM, VRR/LFC) + Modo Silêncio (W/FPS)
// =========================================================================

/// Sinais completos de 1 Hz para o controlador `DynamicCap` 2.0.
#[derive(Clone, Copy, Default, Debug)]
pub struct DynamicSignal {
    pub gpu_util: f32,
    /// Razão `GPUBusy / FrameTime` (0.0..=1.0) vinda do PresentMon v2, quando disponível.
    pub gpu_busy_ratio: Option<f32>,
    /// Carga da thread mais ocupada do jogo (% de 1 núcleo).
    pub cpu_top_thread_pct: f32,
    /// Pressão de VRAM (`used / budget_or_total`, 0.0..=1.0+).
    pub vram_pressure: f32,
    pub curr_fps: f32,
    pub p1_fps: f32,
    /// Potência combinada GPU (+ CPU quando disponível), em Watts.
    pub power_watts: f32,
    pub ceiling: u32,
    pub floor: u32,
    /// Modo Silêncio / Eficiência: estabiliza no joelho da curva FPS/Watt.
    pub quiet_mode: bool,
}

/// Controlador adaptativo de teto de FPS multi-sinal com histerese anti-cintilação VRR/OLED e Modo Silêncio W/FPS.
#[derive(Clone, Debug, Default)]
pub struct DynamicCap {
    cap: u32,
    high_secs: u8,
    low_secs: u8,
    cooldown: u8,
    /// EMA de eficiência atual (FPS/Watt) e melhor joelho observado no Modo Silêncio.
    eff_ema: f32,
    best_eff: f32,
    best_cap: u32,
    quiet_probe_secs: u8,
    last_reason: &'static str,
}

impl DynamicCap {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn current(&self) -> u32 {
        self.cap
    }

    pub fn efficiency_fps_per_w(&self) -> Option<f32> {
        (self.eff_ema > 0.01).then_some(self.eff_ema)
    }

    pub fn reason(&self) -> &'static str {
        if self.last_reason.is_empty() { "Estável" } else { self.last_reason }
    }

    /// Atualiza 1×/s mantendo uso da GPU na faixa ideal (~84%–95%) sem oscilar (API legada mantida 100% compatível).
    #[cfg(test)]
    pub fn step(&mut self, gpu_util: f32, curr_fps: f32, ceiling: u32, floor: u32) -> u32 {
        self.step_multi(DynamicSignal {
            gpu_util,
            curr_fps,
            ceiling,
            floor,
            ..Default::default()
        })
    }

    /// Controlador multi-sinal 2.0: combina `GPUBusy`, `gpu_util`, thread principal da CPU,
    /// pressão de VRAM, piso VRR/LFC e (opcionalmente) o joelho de eficiência FPS/Watt.
    pub fn step_multi(&mut self, sig: DynamicSignal) -> u32 {
        let floor = sig.floor.max(20).min(sig.ceiling.max(20));
        let ceil = sig.ceiling.max(floor);
        if self.cap == 0 || self.cap > ceil {
            self.cap = ceil;
            self.high_secs = 0;
            self.low_secs = 0;
            self.cooldown = 0;
            self.quiet_probe_secs = 0;
            self.best_eff = 0.0;
            self.best_cap = ceil;
            self.last_reason = "Estável";
        }
        if self.cap < floor {
            self.cap = floor;
        }
        // Atualiza eficiência FPS/Watt ao vivo (EMA suave).
        if sig.power_watts >= 15.0 && sig.curr_fps >= 10.0 {
            let inst_eff = sig.curr_fps / sig.power_watts;
            self.eff_ema = if self.eff_ema <= 0.01 { inst_eff } else { self.eff_ema * 0.75 + inst_eff * 0.25 };
            if self.eff_ema > self.best_eff * 1.03 && (sig.p1_fps <= 0.0 || sig.p1_fps >= floor as f32 * 0.85) {
                self.best_eff = self.eff_ema;
                self.best_cap = self.cap;
            }
        }
        if self.cooldown > 0 {
            self.cooldown -= 1;
            return self.cap;
        }

        // `gpu_busy_ratio` baseado em MMIOFlip satura em 1.0 sob V-Sync/pacing mesmo com GPU a 45%;
        // só permite reforçar a leitura quando `gpu_util` real está ausente (<=1%) ou já corrobora carga alta (>=88%).
        let eff_gpu = match sig.gpu_busy_ratio {
            Some(r) if r > 0.0 && (sig.gpu_util <= 1.0 || sig.gpu_util >= 88.0) => {
                (r * 100.0).clamp(0.0, 100.0).max(sig.gpu_util)
            }
            _ => sig.gpu_util,
        };
        let gpu_hot = eff_gpu >= 95.0 && sig.curr_fps > 10.0;
        let cpu_hot = sig.cpu_top_thread_pct >= 93.0 && sig.curr_fps > 10.0 && sig.curr_fps < self.cap as f32 * 0.96;
        let vram_hot = sig.vram_pressure >= 0.94 && sig.curr_fps > 10.0;

        if gpu_hot || cpu_hot || vram_hot {
            self.high_secs = self.high_secs.saturating_add(1);
            self.low_secs = 0;
            self.quiet_probe_secs = 0;
            if self.high_secs >= 3 && self.cap > floor {
                let drop = (self.cap / 20).clamp(3, 8);
                self.cap = self.cap.saturating_sub(drop).max(floor);
                self.high_secs = 0;
                self.cooldown = 6;
                self.last_reason = if vram_hot {
                    "VRAM"
                } else if cpu_hot && !gpu_hot {
                    "CPU"
                } else {
                    "GPU"
                };
            }
            return self.cap;
        }

        // Modo Silêncio / Eficiência (W/FPS): reduz degraus suaves enquanto a GPU puxa potência alta
        // acima do joelho de eficiência, mantendo P1 suave acima do piso VRR.
        if sig.quiet_mode && sig.power_watts >= 25.0 && sig.curr_fps > 15.0 {
            self.high_secs = 0;
            let p1_safe = sig.p1_fps <= 0.0 || sig.p1_fps >= floor as f32 * 0.88;
            if eff_gpu >= 78.0 && p1_safe && self.cap > floor {
                // Se já vimos eficiência melhor em um teto mais baixo ou estamos na faixa de alto consumo (>= 82% GPU)
                let below_best = self.best_eff > 0.0 && self.eff_ema < self.best_eff * 0.97 && self.best_cap < self.cap;
                let high_draw = eff_gpu >= 82.0 && sig.curr_fps >= self.cap as f32 * 0.92;
                if below_best || high_draw {
                    self.quiet_probe_secs = self.quiet_probe_secs.saturating_add(1);
                    self.low_secs = 0;
                    if self.quiet_probe_secs >= 4 {
                        let drop = (self.cap / 20).clamp(3, 6);
                        self.cap = self.cap.saturating_sub(drop).max(floor);
                        self.quiet_probe_secs = 0;
                        self.cooldown = 8;
                        self.last_reason = "Silêncio W/FPS";
                        return self.cap;
                    }
                    return self.cap;
                }
                self.quiet_probe_secs = 0;
                self.low_secs = 0;
                return self.cap;
            } else if eff_gpu > 0.0 && eff_gpu <= 62.0 && sig.curr_fps >= self.cap as f32 * 0.94 && self.cap < ceil {
                self.low_secs = self.low_secs.saturating_add(1);
                self.quiet_probe_secs = 0;
                if self.low_secs >= 6 {
                    self.cap = (self.cap + 3).min(ceil);
                    self.low_secs = 0;
                    self.cooldown = 8;
                    self.last_reason = "Silêncio W/FPS";
                    return self.cap;
                }
                return self.cap;
            } else {
                self.quiet_probe_secs = 0;
                self.low_secs = 0;
                return self.cap;
            }
        }

        if eff_gpu > 0.0
            && eff_gpu <= 84.0
            && sig.cpu_top_thread_pct < 85.0
            && sig.vram_pressure < 0.88
            && sig.curr_fps >= self.cap as f32 * 0.94
        {
            self.low_secs = self.low_secs.saturating_add(1);
            self.high_secs = 0;
            if self.low_secs >= 5 && self.cap < ceil {
                self.cap = (self.cap + 3).min(ceil);
                self.low_secs = 0;
                self.cooldown = 6;
                self.last_reason = "Folga";
            }
        } else {
            self.high_secs = 0;
            self.low_secs = 0;
        }
        self.cap
    }
}

/// Piso anti-cintilação OLED/LFC do modo Dinâmico (assinatura legada preservada).
pub fn dynamic_floor(ceiling: u32, refresh_hz: f32) -> u32 {
    let min_vrr = if refresh_hz >= 100.0 { 60 } else { 48 };
    min_vrr.min(ceiling.max(20))
}

/// Piso VRR/LFC ciente da faixa real do EDID: mantém margem de +4 Hz acima da borda de dobramento LFC
/// (evitando cintilação de gama em painéis OLED VRR).
pub fn dynamic_floor_vrr(ceiling: u32, refresh_hz: f32, vrr_min_hz: Option<f32>) -> u32 {
    let base = match vrr_min_hz {
        Some(min_hz) if (24.0..=120.0).contains(&min_hz) => {
            let safe_lfc = min_hz.ceil() as u32 + 4;
            if refresh_hz >= 100.0 && min_hz >= 48.0 {
                safe_lfc.max(60)
            } else {
                safe_lfc.max(36)
            }
        }
        _ => dynamic_floor(ceiling, refresh_hz),
    };
    base.min(ceiling.max(20))
}

// =========================================================================
// Limitador Automático Estatístico Rápido (30–45 s) com Snap VRR / Divisores Exatos
// =========================================================================

/// Escolhe o teto ideal a partir do FPS sustentado (P5):
/// - Em telas VRR: mira `safe_cap(hz)` (fórmula Blurbusters) ou o sustentado arredondado abaixo.
/// - Em telas fixas (sem VRR): encaixa no maior divisor inteiro exato (`hz`, `hz/2`, `hz/3`, `hz/4`).
pub fn snap_auto_limit(sustained_fps: f32, hz: f32, vrr: bool, ceiling: u32) -> u32 {
    let hz = if hz > 20.0 { hz } else { 60.0 };
    let cap = ceiling.max(30);
    if vrr {
        let vrr_top = safe_cap(hz).max(30).min(cap);
        if sustained_fps >= vrr_top as f32 * 0.96 {
            return vrr_top;
        }
        let target = sustained_fps.floor().max(30.0) as u32;
        return target.min(vrr_top);
    }
    // Tela de taxa fixa: divisores inteiros exatos garantem cadência uniforme sem judder.
    let divisors = [1.0f32, 2.0, 3.0, 4.0];
    for d in divisors {
        let cand = (hz / d).round() as u32;
        if cand >= 30 && cand <= cap && (cand as f32) <= sustained_fps * 1.02 {
            return cand;
        }
    }
    30u32.min(cap)
}

/// Convergência estatística sequencial do Limitador Automático (30–45 s pós-aquecimento).
/// Devolve `Some(limit_fps)` assim que a variância de P5/P1 entre as duas metades estabiliza,
/// ou ao atingir `AUTO_MAX_SECS`.
pub fn auto_limit_converged(samples: &[f32], hz: f32, vrr: bool, ceiling: u32) -> Option<u32> {
    if samples.len() < AUTO_WARMUP_SECS + AUTO_MIN_SECS {
        return None;
    }
    let post = &samples[AUTO_WARMUP_SECS..];
    let n = post.len();
    let mut sorted = post.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let p5_all = sorted[(n - 1) / 20];

    if n >= AUTO_MAX_SECS {
        return Some(snap_auto_limit(p5_all, hz, vrr, ceiling));
    }

    let half = n / 2;
    let mut first = post[..half].to_vec();
    let mut second = post[half..].to_vec();
    first.sort_by(|a, b| a.total_cmp(b));
    second.sort_by(|a, b| a.total_cmp(b));
    let q = |v: &[f32], f: f32| v[((v.len() - 1) as f32 * f) as usize];
    let p5_a = q(&first, 0.05).max(1.0);
    let p5_b = q(&second, 0.05).max(1.0);
    let p1_a = q(&first, 0.01).max(1.0);
    let p1_b = q(&second, 0.01).max(1.0);
    let p25 = q(&sorted, 0.25);
    let p50 = q(&sorted, 0.50).max(1.0);
    let p75 = q(&sorted, 0.75);

    let p5_drift = (p5_b - p5_a).abs() / p5_a;
    let p1_drift = (p1_b - p1_a).abs() / p1_a;
    let rel_iqr = (p75 - p25) / p50;

    if p5_drift <= 0.045 && p1_drift <= 0.075 && rel_iqr <= 0.16 {
        Some(snap_auto_limit(p5_all, hz, vrr, ceiling))
    } else {
        None
    }
}

// =========================================================================
// Comparador A/B Integrado de 60 s ("Antes vs Depois") + Teste Mann-Whitney U
// =========================================================================

#[derive(Clone, Default, Debug, serde::Serialize, serde::Deserialize)]
pub struct AbRun {
    pub label: String,
    pub game: String,
    pub duration_s: u32,
    pub frames: u32,
    pub avg_fps: f32,
    pub p1_fps: f32,
    pub p01_fps: f32,
    pub avg_ms: f32,
    pub anim_error_ms: f32,
    pub display_latency_ms: f32,
    pub stutters: u32,
    pub stutter_pct: f32,
    pub avg_watts: f32,
    pub fps_per_watt: f32,
    pub sec_fps: Vec<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AbConfidence {
    HighGain,
    SignificantGain,
    HighRegression,
    SignificantRegression,
    Inconclusive,
}

impl AbConfidence {
    pub fn label(self) -> &'static str {
        match self {
            Self::HighGain => "Ganho forte",
            Self::SignificantGain => "Ganho significativo",
            Self::HighRegression => "Queda forte",
            Self::SignificantRegression => "Queda significativa",
            Self::Inconclusive => "Inconclusivo",
        }
    }
}

#[derive(Clone, Debug)]
pub struct AbComparison {
    pub avg_fps_delta: f32,
    pub avg_fps_pct: f32,
    pub p1_delta: f32,
    pub p1_pct: f32,
    pub p01_delta: f32,
    pub p01_pct: f32,
    pub anim_err_delta: f32,
    pub display_lat_delta: f32,
    pub stutters_delta: i32,
    pub fps_per_watt_delta: f32,
    pub fps_per_watt_pct: f32,
    pub p_value: f64,
    pub cliffs_delta: f32,
    pub confidence: AbConfidence,
}

/// Aproximação de `erfc(x)` (Abramowitz & Stegun 7.1.26, erro máx < 1.5e-7) para p-valor do teste Mann-Whitney U.
fn erfc_approx(x: f64) -> f64 {
    let z = x.abs();
    let t = 1.0 / (1.0 + 0.3275911 * z);
    let poly = t
        * (0.254829592
            + t * (-0.284496736 + t * (1.421413741 + t * (-1.453152027 + t * 1.061405429))));
    let r = poly * (-z * z).exp();
    if x >= 0.0 { r } else { 2.0 - r }
}

/// Teste não-paramétrico Mann-Whitney U bilateral (com correção de empates e continuidade) + Cliff's delta.
pub fn mann_whitney_u(a: &[f32], b: &[f32]) -> (f64, f32) {
    let (na, nb) = (a.len(), b.len());
    if na < 3 || nb < 3 {
        return (1.0, 0.0);
    }
    let mut combined: Vec<(f32, u8)> = Vec::with_capacity(na + nb);
    for &v in a {
        combined.push((v, 0));
    }
    for &v in b {
        combined.push((v, 1));
    }
    combined.sort_by(|x, y| x.0.total_cmp(&y.0));

    let n = (na + nb) as f64;
    let mut rank_sum_b = 0.0f64;
    let mut tie_term = 0.0f64;
    let mut i = 0usize;
    while i < combined.len() {
        let mut j = i + 1;
        while j < combined.len() && (combined[j].0 - combined[i].0).abs() <= 1e-6 {
            j += 1;
        }
        let avg_rank = (i + 1 + j) as f64 / 2.0;
        let t = (j - i) as f64;
        if t > 1.0 {
            tie_term += t * t * t - t;
        }
        for k in i..j {
            if combined[k].1 == 1 {
                rank_sum_b += avg_rank;
            }
        }
        i = j;
    }

    let (naf, nbf) = (na as f64, nb as f64);
    let u_b = rank_sum_b - nbf * (nbf + 1.0) / 2.0;
    let mu = naf * nbf / 2.0;
    let var = (naf * nbf / 12.0) * ((n + 1.0) - tie_term / (n * (n - 1.0)).max(1.0));
    if var <= 1e-12 {
        return (1.0, 0.0);
    }
    let z = ((u_b - mu).abs() - 0.5).max(0.0) / var.sqrt();
    let p_value = erfc_approx(z / std::f64::consts::SQRT_2).clamp(0.0, 1.0);
    // Cliff's delta em [-1, +1]: positivo indica que B domina A.
    let cliffs = ((2.0 * u_b) / (naf * nbf) - 1.0) as f32;
    (p_value, cliffs)
}

/// Compara Run A ("Antes") vs Run B ("Depois") em FPS, P1%, P0.1%, AnimationError, DisplayLatency, engasgos e FPS/W.
pub fn compare_ab(a: &AbRun, b: &AbRun) -> AbComparison {
    let pct = |va: f32, vb: f32| if va > 0.001 { (vb - va) / va * 100.0 } else { 0.0 };
    let avg_fps_delta = b.avg_fps - a.avg_fps;
    let avg_fps_pct = pct(a.avg_fps, b.avg_fps);
    let p1_delta = b.p1_fps - a.p1_fps;
    let p1_pct = pct(a.p1_fps, b.p1_fps);
    let p01_delta = b.p01_fps - a.p01_fps;
    let p01_pct = pct(a.p01_fps, b.p01_fps);
    let anim_err_delta = b.anim_error_ms - a.anim_error_ms;
    let display_lat_delta = b.display_latency_ms - a.display_latency_ms;
    let stutters_delta = b.stutters as i32 - a.stutters as i32;
    let fps_per_watt_delta = b.fps_per_watt - a.fps_per_watt;
    let fps_per_watt_pct = pct(a.fps_per_watt, b.fps_per_watt);
    let (p_value, cliffs_delta) = mann_whitney_u(&a.sec_fps, &b.sec_fps);

    let gain = cliffs_delta > 0.0 || (cliffs_delta == 0.0 && (avg_fps_delta > 0.0 || p1_delta > 0.0));
    let confidence = if p_value < 0.01 && cliffs_delta.abs() >= 0.33 {
        if gain { AbConfidence::HighGain } else { AbConfidence::HighRegression }
    } else if p_value < 0.05 && cliffs_delta.abs() >= 0.20 {
        if gain { AbConfidence::SignificantGain } else { AbConfidence::SignificantRegression }
    } else {
        AbConfidence::Inconclusive
    };

    AbComparison {
        avg_fps_delta,
        avg_fps_pct,
        p1_delta,
        p1_pct,
        p01_delta,
        p01_pct,
        anim_err_delta,
        display_lat_delta,
        stutters_delta,
        fps_per_watt_delta,
        fps_per_watt_pct,
        p_value,
        cliffs_delta,
        confidence,
    }
}

struct AbCapture {
    slot: u8,
    game: String,
    elapsed_s: u32,
    frames_est: u32,
    sec_fps: Vec<f32>,
    /// Último snapshot isolado da janela completa do `FrameHistogram` (resetado no `ab_start`),
    /// evitando média estatisticamente inválida de percentis em janela crescente.
    last_p1: f32,
    last_p01: f32,
    last_stutter_pct: f32,
    last_spikes_1m: u32,
    ms_sum: f64,
    anim_sum: f64,
    anim_n: u32,
    lat_sum: f64,
    lat_n: u32,
    watts_sum: f64,
    watts_n: u32,
    sec_stutters: u32,
}

impl AbCapture {
    fn new(slot: u8, game: String) -> Self {
        Self {
            slot,
            game,
            elapsed_s: 0,
            frames_est: 0,
            sec_fps: Vec::with_capacity(AB_TARGET_SECS as usize),
            last_p1: 0.0,
            last_p01: 0.0,
            last_stutter_pct: 0.0,
            last_spikes_1m: 0,
            ms_sum: 0.0,
            anim_sum: 0.0,
            anim_n: 0,
            lat_sum: 0.0,
            lat_n: 0,
            watts_sum: 0.0,
            watts_n: 0,
            sec_stutters: 0,
        }
    }

    fn push_second(&mut self, st: &Stats, gpu_watts: f32) -> bool {
        if st.frames == 0 || st.fps <= 1.0 || st.worst > stutter::LOADING_MS {
            return false;
        }
        self.elapsed_s += 1;
        self.frames_est = self.frames_est.saturating_add(st.fps.round() as u32);
        self.sec_fps.push(st.fps);
        self.last_p1 = st.low1;
        self.last_p01 = st.low01;
        self.last_stutter_pct = st.stutter_pct;
        self.last_spikes_1m = st.spikes_1m;
        self.ms_sum += st.ms as f64;
        if let Some(ae) = st.anim_error_ms {
            self.anim_sum += ae as f64;
            self.anim_n += 1;
        }
        if let Some(lat) = st.display_latency_ms.or(st.latency) {
            self.lat_sum += lat as f64;
            self.lat_n += 1;
        }
        if gpu_watts > 5.0 {
            self.watts_sum += gpu_watts as f64;
            self.watts_n += 1;
        }
        let med = if st.median_ms > 0.0 { st.median_ms } else { st.ms };
        let thr = stutter::spike_threshold(med);
        if st.worst > thr {
            self.sec_stutters += 1;
        }
        self.elapsed_s >= AB_TARGET_SECS
    }

    fn finish(self) -> Option<AbRun> {
        if self.elapsed_s < 3 || self.sec_fps.is_empty() {
            return None;
        }
        let n = self.elapsed_s as f64;
        let avg_fps = (self.sec_fps.iter().map(|&v| v as f64).sum::<f64>() / n) as f32;
        let avg_watts = if self.watts_n > 0 { (self.watts_sum / self.watts_n as f64) as f32 } else { 0.0 };
        let fps_per_watt = if avg_watts > 5.0 { avg_fps / avg_watts } else { 0.0 };
        Some(AbRun {
            label: if self.slot == 0 { "Antes (A)".into() } else { "Depois (B)".into() },
            game: self.game,
            duration_s: self.elapsed_s,
            frames: self.frames_est,
            avg_fps,
            p1_fps: self.last_p1,
            p01_fps: self.last_p01,
            avg_ms: (self.ms_sum / n) as f32,
            anim_error_ms: if self.anim_n > 0 { (self.anim_sum / self.anim_n as f64) as f32 } else { 0.0 },
            display_latency_ms: if self.lat_n > 0 { (self.lat_sum / self.lat_n as f64) as f32 } else { 0.0 },
            stutters: self.last_spikes_1m.max(self.sec_stutters),
            stutter_pct: self.last_stutter_pct,
            avg_watts,
            fps_per_watt,
            sec_fps: self.sec_fps,
        })
    }
}

/// Guarda automática contra Frame Generation: impede limitar `Present` abaixo do interposer FG.
/// Em GPU NVIDIA delega para Reflex (`PACE_REFLEX`) com o teto de quadros reais; sem NVIDIA pausa a injeção.
pub fn resolve_fg_guard(
    fg_active: bool,
    want_fps: u32,
    want_mode: u32,
    limit_real: bool,
    mult: u32,
    has_nvidia: bool,
) -> (u32, u32, Option<&'static str>) {
    if !fg_active || want_fps == 0 {
        return (want_fps, want_mode, None);
    }
    let m = mult.max(2);
    let real_fps = if limit_real { want_fps } else { (want_fps / m).max(20) };
    if has_nvidia {
        (real_fps, inject::PACE_REFLEX, Some("FG detectado: cadência via Reflex."))
    } else {
        (0, want_mode, Some("FG detectado: injeção pausada (use Driver/Reflex)."))
    }
}

fn current_refresh_hz_for(mon: RECT) -> f32 {
    let dev = monitor_device_name(mon);
    let name = dev.as_ref().map(|v| PCWSTR(v.as_ptr())).unwrap_or(PCWSTR::null());
    let mut dm = DEVMODEW { dmSize: std::mem::size_of::<DEVMODEW>() as u16, ..Default::default() };
    if unsafe { EnumDisplaySettingsW(name, ENUM_CURRENT_SETTINGS, &mut dm).as_bool() } && dm.dmDisplayFrequency > 1 {
        dm.dmDisplayFrequency as f32
    } else if unsafe { EnumDisplaySettingsW(None, ENUM_CURRENT_SETTINGS, &mut dm).as_bool() } && dm.dmDisplayFrequency > 1 {
        dm.dmDisplayFrequency as f32
    } else {
        60.0
    }
}

pub struct Meter {
    compact: Layered,
    full: Layered,
    tracker: Option<Tracker>,
    pub view: u8,
    /// A pessoa escondeu pelo atalho: o automático respeita até o jogo fechar.
    hidden: bool,
    pub session: Session,
    pub found: Arc<Mutex<Found>>,
    pub stats: Stats,
    hdr_before: Option<bool>,
    tag: Option<(String, Instant)>,
    target: u32,
    scanned: Option<Instant>,
    /// Havia quadros na última olhada: a mudança vai para o registro uma vez só.
    live: bool,
    by_flip: bool,
    by_user: bool,
    silent: u32,
    restarted: Option<Instant>,
    /// Último motivo de o rastreamento não abrir, para registrar só quando muda.
    track_error: Option<String>,
    /// Jogo com limite trocado pelos atalhos, gravado quando as teclas param.
    limit_write: Option<(String, Instant)>,
    pub log: Option<Log>,
    /// Pasta do registro que acabou de fechar, para avisar.
    pub saved: Option<std::path::PathBuf>,
    /// Largura do completo, que dobra com duas colunas.
    full_w: f32,
    limiter: Option<Limiter>,
    limiter_exe: String,
    /// Janela que estava em foco antes de abrir os controles.
    back: HWND,
    /// Linha escolhida pelo teclado.
    row: usize,
    rows: Vec<Row>,
    hover: Option<(Row, usize)>,
    hits: Vec<(Rect, Row, usize)>,
    /// Opção marcada em cada linha.
    chosen: Vec<(Row, usize)>,
    /// Número sendo digitado para o limite.
    typing: Option<String>,
    /// Planos de energia (id, nome) e o ativo, lidos de tempos em tempos.
    plans: Vec<(String, String)>,
    plan_active: String,
    plans_at: Option<Instant>,
    /// A lista de planos está aberta no completo.
    plans_open: bool,
    /// Plano que estava ativo antes do plano do jogo, para voltar quando ele fecha.
    power_before: Option<(String, String)>,
    /// Amostras dos últimos 60 s para o Radar ao vivo no medidor completo (sem gravar em disco).
    live_samples: VecDeque<stutter::SecondSample>,
    /// Amostrador leve de threads para o Radar ao vivo (só quando o medidor completo está aberto e sem anti-cheat).
    live_threads: gamelog::ThreadSampler,
    /// Contador de quedas de iFlip já contabilizadas pelo `tick` de 1 Hz (independente do `paint` a 4 Hz).
    last_iflip_drops: u32,
    /// Controlador de limite dinâmico adaptativo (modo 3).
    dyn_cap: DynamicCap,
    /// Aviso da guarda automática de Frame Generation (quando ativa).
    fg_guard_note: Option<&'static str>,
    /// Cache de layouts estáticos e larguras tabulares ASCII da sobreposição.
    text_cache: OverlayTextCache,
    /// Carga da thread principal mais recente para alimentar o `DynamicCap` 2.0 multi-sinal.
    last_top_thread_pct: f32,
    /// Comparador A/B de 60 s ("Antes vs Depois"): capturas salvas e captura em andamento.
    ab_a: Option<AbRun>,
    ab_b: Option<AbRun>,
    ab_rec: Option<AbCapture>,
}

/// Opção do campo do plano de energia: abre e fecha a lista.
const PLAN_LIST: usize = usize::MAX;

/// Opção do campo do limite. Valores acima dela são o número digitado.
const TYPE_LIMIT: usize = 2;

/// Controles abertos: só aí o medidor recebe mouse e teclado.
static CONTROLS: AtomicBool = AtomicBool::new(false);
/// Interação direta: o completo recebe o mouse sem o atalho, só com o cursor em cima dele; o teclado fica com o jogo.
static MOUSE: AtomicBool = AtomicBool::new(false);
/// Janela do completo, para o gancho do teclado mandar as teclas.
static FULL_HWND: AtomicIsize = AtomicIsize::new(0);
/// Janela em foco logo antes de um clique ativar o completo (`WM_MOUSEACTIVATE`), quando `lParam` vem zero entre processos.
static PRE_CLICK_FG: AtomicIsize = AtomicIsize::new(0);
/// Mantém o layout atual entre `WM_ACTIVATE` (clique) e `WM_LBUTTONUP` para não deslocar os botões antes de soltar o clique.
static HOLD_LAYOUT: AtomicBool = AtomicBool::new(false);
/// Tecla que o gancho pegou, entregue ao painel.
const WM_METER_KEY: u32 = WM_APP + 41;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HookAction {
    Pass,
    Meter,
    Block,
}

fn hook_action(vk: u32, mods: bool) -> HookAction {
    if mods || matches!(vk, 0x10..=0x12 | 0x2C | 0x5B | 0x5C | 0xA0..=0xA5) {
        HookAction::Pass
    } else if matches!(vk, 0x08 | 0x0D | 0x1B | 0x25..=0x28 | 0x30..=0x39 | 0x60..=0x69) {
        HookAction::Meter
    } else {
        HookAction::Block
    }
}

/// Com os controles abertos, as teclas do medidor vêm para cá e as demais sem modificador são
/// bloqueadas para não irem ao jogo; modificadores e atalhos globais passam normalmente.
unsafe extern "system" fn controls_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code >= 0 && CONTROLS.load(Relaxed) {
        let k = &*(l.0 as *const KBDLLHOOKSTRUCT);
        let mods = GetAsyncKeyState(VK_CONTROL.0 as i32) < 0
            || GetAsyncKeyState(VK_MENU.0 as i32) < 0
            || GetAsyncKeyState(VK_SHIFT.0 as i32) < 0
            || GetAsyncKeyState(VK_LWIN.0 as i32) < 0
            || GetAsyncKeyState(VK_RWIN.0 as i32) < 0;
        let down = w.0 as u32 == WM_KEYDOWN || w.0 as u32 == WM_SYSKEYDOWN;
        match hook_action(k.vkCode, mods) {
            HookAction::Pass => {}
            HookAction::Meter => {
                if down {
                    let h = HWND(FULL_HWND.load(Relaxed) as *mut _);
                    let _ = PostMessageW(Some(h), WM_METER_KEY, WPARAM(k.vkCode as usize), LPARAM(0));
                }
                return LRESULT(1);
            }
            HookAction::Block => {
                if down {
                    return LRESULT(1);
                }
            }
        }
    }
    CallNextHookEx(None, code, w, l)
}

static HOOK: std::sync::Mutex<Option<isize>> = std::sync::Mutex::new(None);

/// Pastas de jogo já olhadas: tem o DLSS (a escolha do perfil só vale com ele)?
static DLSS: std::sync::Mutex<Option<HashMap<String, Option<bool>>>> = std::sync::Mutex::new(None);

/// O jogo traz o DLSS? Olha os arquivos da pasta dele uma vez, fora da tela; até saber, None.
pub fn has_dlss(path: &str) -> Option<bool> {
    if path.is_empty() {
        return Some(false);
    }
    let mut guard = DLSS.lock().unwrap();
    let map = guard.get_or_insert_with(HashMap::new);
    if let Some(v) = map.get(path) {
        return *v;
    }
    map.insert(path.to_string(), None);
    let key = path.to_string();
    let _ = std::thread::Builder::new().name("dlss".into()).spawn(move || {
        let found = dlss_in(&game_root(&key));
        if let Some(m) = DLSS.lock().unwrap().as_mut() {
            m.insert(key, Some(found));
        }
    });
    None
}

/// A pasta do jogo: a da biblioteca da Steam, ou acima das pastas de binários.
fn game_root(exe: &str) -> std::path::PathBuf {
    let path = std::path::Path::new(exe);
    let low = exe.to_ascii_lowercase();
    if let Some(i) = low.find("\\steamapps\\common\\") {
        let rest = &exe[i + "\\steamapps\\common\\".len()..];
        if let Some(name) = rest.split('\\').next() {
            return std::path::PathBuf::from(&exe[..i + "\\steamapps\\common\\".len()]).join(name);
        }
    }
    let mut dir = path.parent().map(|p| p.to_path_buf()).unwrap_or_default();
    for _ in 0..4 {
        let name = dir.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        if !matches!(name.as_str(), "bin" | "binaries" | "win64" | "win32" | "x64" | "x86" | "game" | "retail") {
            break;
        }
        match dir.parent() {
            Some(p) => dir = p.to_path_buf(),
            None => break,
        }
    }
    dir
}

fn dlss_in(root: &std::path::Path) -> bool {
    let mut stack = vec![(root.to_path_buf(), 0)];
    let mut seen = 0;
    while let Some((dir, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            seen += 1;
            if seen > 40_000 {
                return false;
            }
            let Ok(t) = e.file_type() else { continue };
            if t.is_dir() && depth < 7 {
                stack.push((e.path(), depth + 1));
            } else if t.is_file() && e.file_name().to_string_lossy().eq_ignore_ascii_case("nvngx_dlss.dll") {
                return true;
            }
        }
    }
    false
}

/// O que o medidor recebeu com os controles abertos.
pub enum Input {
    Move(f32, f32),
    Click(f32, f32),
    Key(u32),
    Focus(isize),
    Lost,
}

/// Uma linha de controles do medidor completo.
#[derive(Clone, Copy, PartialEq)]
pub enum Row {
    Mode,
    Fps,
    Real,
    Method,
    Preset,
    Power,
    /// Botões que abrem um menu no jogo: `OPEN_SHADER` e, depois dele, o do HDR.
    Open,
}

pub const OPEN_SHADER: usize = 0;

/// De winuser.h: no crate windows ele só vem com a feature Win32_UI_Controls.
const WM_MOUSELEAVE: u32 = 0x02A3;

unsafe fn any_mod_key() -> bool {
    GetKeyState(VK_CONTROL.0 as i32) < 0
        || GetKeyState(VK_MENU.0 as i32) < 0
        || GetKeyState(VK_SHIFT.0 as i32) < 0
        || GetKeyState(VK_LWIN.0 as i32) < 0
        || GetKeyState(VK_RWIN.0 as i32) < 0
}

unsafe extern "system" fn meter_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let open = CONTROLS.load(Relaxed);
    let mouse = open || (MOUSE.load(Relaxed) && h.0 as isize == FULL_HWND.load(Relaxed));
    let point = || {
        let scale = GetDpiForWindow(h) as f32 / 96.0;
        ((l.0 & 0xffff) as i16 as f32 / scale, ((l.0 >> 16) & 0xffff) as i16 as f32 / scale)
    };
    match m {
        WM_NCHITTEST => LRESULT(if mouse { HTCLIENT as isize } else { HTTRANSPARENT as isize }),
        WM_MOUSEACTIVATE => {
            if mouse && !open {
                let fg = GetForegroundWindow().0 as isize;
                if fg != h.0 as isize {
                    PRE_CLICK_FG.store(fg, Relaxed);
                }
                HOLD_LAYOUT.store(true, Relaxed);
            }
            LRESULT(if mouse { MA_ACTIVATE as isize } else { MA_NOACTIVATE as isize })
        }
        WM_METER_KEY if open => {
            crate::app::with(|a| a.meter_input(Input::Key(w.0 as u32)));
            LRESULT(0)
        }
        WM_MOUSEMOVE if mouse => {
            if (GetKeyState(VK_LBUTTON.0 as i32) as i16) >= 0 {
                HOLD_LAYOUT.store(false, Relaxed);
            }
            // Avisa quando o cursor sai, para o destaque do botão não ficar aceso.
            let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
            let _ = TrackMouseEvent(&mut t);
            let (x, y) = point();
            crate::app::with(|a| a.meter_input(Input::Move(x, y)));
            LRESULT(0)
        }
        WM_MOUSELEAVE if mouse => {
            HOLD_LAYOUT.store(false, Relaxed);
            crate::app::with(|a| a.meter_input(Input::Move(-1.0, -1.0)));
            LRESULT(0)
        }
        WM_LBUTTONDOWN if mouse => LRESULT(0),
        WM_LBUTTONUP if mouse => {
            HOLD_LAYOUT.store(false, Relaxed);
            let (x, y) = point();
            crate::app::with(|a| a.meter_input(Input::Click(x, y)));
            LRESULT(0)
        }
        WM_CANCELMODE | WM_CAPTURECHANGED => {
            HOLD_LAYOUT.store(false, Relaxed);
            DefWindowProcW(h, m, w, l)
        }
        WM_KEYDOWN if open && !any_mod_key() => {
            crate::app::with(|a| a.meter_input(Input::Key(w.0 as u32)));
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if w.0 & 0xffff == 0 {
                HOLD_LAYOUT.store(false, Relaxed);
                PRE_CLICK_FG.store(0, Relaxed);
                if open {
                    crate::app::with(|a| a.meter_input(Input::Lost));
                }
            } else if !open && mouse {
                let prev = if l.0 != 0 { l.0 } else { PRE_CLICK_FG.swap(0, Relaxed) };
                crate::app::with(|a| a.meter_input(Input::Focus(prev)));
            }
            DefWindowProcW(h, m, w, l)
        }
        _ => DefWindowProcW(h, m, w, l),
    }
}

fn surface() -> Layered {
    let hwnd = create_overlay(w!("PrismaMeter"), true);
    crate::capture::hide_from_capture(hwnd);
    Layered::new(hwnd)
}

fn num(v: f32, digits: usize) -> String {
    format!("{v:.digits$}").replace('.', comma())
}

fn gb(b: u64) -> f32 {
    b as f32 / (1u64 << 30) as f32
}

fn clock(secs: u32) -> String {
    format!("{}:{:02}", secs / 60, secs % 60)
}

/// Limite seguro para taxa variável: abaixo da taxa da tela, onde o limite do Reflex fica.
pub fn safe_cap(hz: f32) -> u32 {
    (hz * 3600.0 / (hz + 3600.0)).floor() as u32
}

/// Módulos carregados no processo: (nome em minúsculas, caminho).
fn modules(pid: u32) -> Option<Vec<(String, String)>> {
    let mut out = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid).ok()?;
        let mut m = MODULEENTRY32W { dwSize: std::mem::size_of::<MODULEENTRY32W>() as u32, ..Default::default() };
        let mut more = Module32FirstW(snap, &mut m).is_ok();
        while more {
            let end = m.szModule.iter().position(|c| *c == 0).unwrap_or(m.szModule.len());
            let name = String::from_utf16_lossy(&m.szModule[..end]).to_ascii_lowercase();
            let end = m.szExePath.iter().position(|c| *c == 0).unwrap_or(m.szExePath.len());
            out.push((name, String::from_utf16_lossy(&m.szExePath[..end])));
            more = Module32NextW(snap, &mut m).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    Some(out)
}

/// API de vídeo pelos módulos carregados no jogo: dx11, d3d9, dx12, vulkan, opengl ou vazio (nada carregado
/// ainda). Jogo DX12 costuma carregar o d3d11 também: nesse caso a DLL de injeção confere no primeiro Present.
pub fn video_api(pid: u32) -> String {
    let names: Vec<String> = modules(pid).unwrap_or_default().into_iter().map(|m| m.0).collect();
    let has = |n: &str| names.iter().any(|x| x == n);
    let api = if has("d3d11.dll") {
        "dx11"
    } else if has("d3d12.dll") {
        "dx12"
    } else if has("d3d10.dll") || has("d3d10_1.dll") {
        "dx10"
    } else if has("d3d9.dll") {
        "d3d9"
    } else if has("vulkan-1.dll") {
        "vulkan"
    } else if has("opengl32.dll") {
        "opengl"
    } else {
        ""
    };
    api.to_string()
}

fn scan(pid: u32) -> Option<Found> {
    let mut out = Found::default();
    let list = modules(pid)?;
    out.api = crate::games::seen_api(list.iter().map(|m| m.0.as_str()));
    for (name, path) in list {
        let found = |label: &str| (label.to_string(), fileinfo::version(&path).unwrap_or_default());
        if name == "nvngx_dlss.dll" {
            (out.upscaler, out.version) = found("DLSS");
        } else if name.starts_with("libxess") && out.upscaler.is_empty() {
            (out.upscaler, out.version) = found("XeSS");
        } else if (name.starts_with("ffx_fsr") || name.starts_with("amd_fidelityfx")) && out.upscaler.is_empty() {
            (out.upscaler, out.version) = found("FSR");
        }
        if name == "nvngx_dlssg.dll" || name == "sl.dlss_g.dll" {
            out.frame_gen = "DLSS FG".to_string();
        } else if (name.starts_with("libxess_fg") || name.starts_with("libxefg")) && out.frame_gen.is_empty() {
            out.frame_gen = "XeSS FG".to_string();
        } else if (name.starts_with("ffx_frameinterpolation") || name.starts_with("amd_fidelityfx_framegeneration")) && out.frame_gen.is_empty() {
            out.frame_gen = "FSR FG".to_string();
        }
        if name == "sl.reflex.dll" || name == "nvlowlatencyvk.dll" {
            out.reflex = true;
            out.low_latency_vendor = "NVIDIA Reflex".to_string();
        } else if (name == "amd_antilag_dx11.dll" || name == "amd_ags_x64.dll") && out.low_latency_vendor.is_empty() {
            out.low_latency_vendor = "AMD Anti-Lag 2".to_string();
        } else if name == "libxell.dll" && out.low_latency_vendor.is_empty() {
            out.low_latency_vendor = "Intel XeLL".to_string();
        }
    }
    Some(out)
}

/// Linha do resumo: qual geração de quadros o jogo carregou e quanto tempo ela ficou ligada.
fn frame_gen_line(name: &str, log: &gamelog::Log) -> String {
    let mut parts = Vec::new();
    if !name.is_empty() {
        parts.push(name.to_string());
    }
    if log.gen_secs > 0 {
        parts.push(crate::i18n::tr("ligada em {} de {} s, até {}x").replacen("{}", &log.gen_secs.to_string(), 1).replacen("{}", &log.seen.to_string(), 1).replacen("{}", &log.gen_max.to_string(), 1));
    } else if !name.is_empty() {
        // Sem os marcadores do Reflex não dá para contar os quadros gerados.
        parts.push(crate::i18n::tr("carregada, sem medir se ligou").into_owned());
    }
    if log.lossless {
        parts.push(crate::i18n::tr("Lossless Scaling aberto").into_owned());
    }
    if parts.is_empty() {
        "—".to_string()
    } else {
        parts.join(", ")
    }
}

/// Linha do resumo: ajustes de Engine Optimizer (Unreal/Unity/launch/DXVK) ativos na sessão.
fn engine_opt_summary(opt: &crate::sys::engine_opt::GameOpt) -> String {
    let mut parts = Vec::new();
    if opt.ue.is_active() {
        let mut ue = Vec::new();
        if opt.ue.pool_mb == 1 {
            ue.push("pool=auto".to_string());
        } else if opt.ue.pool_mb > 1 {
            ue.push(format!("pool={}MB", opt.ue.pool_mb));
        }
        if opt.ue.allow_tearing {
            ue.push("tearing=1".to_string());
        }
        if opt.ue.async_limit {
            ue.push("async=2ms".to_string());
        }
        if opt.ue.gc_interval {
            ue.push("gc=120s".to_string());
        }
        if opt.ue.placebos_cleaned {
            ue.push("placebos=clean".to_string());
        }
        parts.push(format!("Engine.ini({})", ue.join(", ")));
    }
    if opt.unity.is_active() {
        let mut u = Vec::new();
        if opt.unity.gc_slice_ms > 0 {
            u.push(format!("gc={}ms", opt.unity.gc_slice_ms));
        }
        if opt.unity.gfx_jobs > 0 {
            u.push(format!("gfx_jobs={}", opt.unity.gfx_jobs));
        }
        if opt.unity.job_workers == 1 {
            u.push("workers=auto".to_string());
        } else if opt.unity.job_workers > 1 {
            u.push(format!("workers={}", opt.unity.job_workers));
        }
        parts.push(format!("boot.config({})", u.join(", ")));
    }
    if !opt.launch_arg.is_empty() {
        parts.push(format!("launch={}", opt.launch_arg));
    }
    if let Some(dx) = &opt.dxvk {
        parts.push(format!("DXVK({} {} {})", dx.variant, dx.version, dx.arch));
    }
    if parts.is_empty() {
        "—".to_string()
    } else {
        parts.join(" · ")
    }
}

/// `pid` foi aberto por `parent`? Só um filho do jogo pode responder pelos quadros dele:
/// qualquer outro programa desenhando na tela daria um número que parece certo.
fn child_of(pid: u32, parent: u32) -> bool {
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return false };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snap, &mut e).is_ok();
        let mut found = false;
        while more && !found {
            found = e.th32ProcessID == pid && e.th32ParentProcessID == parent;
            more = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
        found
    }
}

/// Sinais de anti-cheat na pasta do jogo. Achar nada não prova que não tem.
pub fn anti_cheat(path: &str) -> bool {
    anti_cheat_name(path).is_some()
}

/// O anti-cheat do jogo: o nome, vazio quando o sinal não diz qual, None sem sinal nenhum.
pub fn anti_cheat_name(path: &str) -> Option<&'static str> {
    let dir = std::path::Path::new(path).parent()?;
    const EAC: &str = "Easy Anti-Cheat";
    const BE: &str = "BattlEye";
    const NAMES: [(&str, &str); 13] = [("easyanticheat", EAC), ("battleye", BE), ("start_protected_game.exe", EAC), ("beclient", BE), ("vgc", "Vanguard"), ("eac", EAC), ("xigncode", "XIGNCODE3"), ("gameguard", "GameGuard"), ("nprotect", "GameGuard"), ("punkbuster", "PunkBuster"), ("pnkbstr", "PunkBuster"), ("equ8", "EQU8"), ("mhyprot", "mhyprot")];
    const ANYWHERE: [&str; 2] = ["anticheat", "anti-cheat"];
    // O VAC e outros não deixam arquivo próprio: esses jogos só dá para reconhecer pela pasta.
    const TITLES: [(&str, &str); 16] = [("counter-strike", "VAC"), ("dota 2", "VAC"), ("team fortress", "VAC"), ("left 4 dead", "VAC"), ("apex legends", EAC), ("call of duty", "Ricochet"), ("destiny 2", BE), ("pubgbattlegrounds", BE), ("rainbow six", BE), ("overwatch", ""), ("the finals", EAC), ("delta force", ""), ("marvel rivals", ""), ("war thunder", EAC), ("escape from tarkov", BE), ("dead by daylight", EAC)];
    let low = path.to_ascii_lowercase();
    if let Some((_, n)) = TITLES.iter().find(|(t, _)| low.contains(t)) {
        return Some(n);
    }
    let check = |d: &std::path::Path| {
        let mut generic = false;
        for e in std::fs::read_dir(d).ok()?.flatten() {
            let n = e.file_name().to_string_lossy().to_ascii_lowercase();
            if let Some((_, name)) = NAMES.iter().find(|(k, _)| n.starts_with(k)) {
                return Some(*name);
            }
            generic |= ANYWHERE.iter().any(|k| n.contains(k));
        }
        generic.then_some("")
    };
    // O Unreal deixa o EasyAntiCheat na raiz do jogo, três pastas acima do `Binaries\Win64` do exe. A busca para na
    // raiz da biblioteca (ou do disco): ali só há pastas de outros jogos.
    const LIBRARIES: [&str; 4] = ["common", "epic games", "gog games", "xboxgames"];
    let library = |d: &&std::path::Path| d.parent().is_none() || d.file_name().is_some_and(|n| LIBRARIES.iter().any(|l| n.eq_ignore_ascii_case(l)));
    check(dir).or_else(|| dir.ancestors().skip(1).take(3).take_while(|d| !library(d)).find_map(check))
}

fn entry<'a>(cfg: &'a Config, exe: &str) -> Option<&'a MeterGame> {
    cfg.meter_games.iter().find(|g| g.exe.eq_ignore_ascii_case(exe))
}

/// Valor que vai para o driver, que sempre conta quadros reais.
pub fn driver_limit(g: &MeterGame, multiplier: u32) -> Option<u32> {
    let value = match g.limit_mode {
        0 => return None,
        _ if uses_injection(g) => return None,
        _ => g.limit_fps,
    };
    Some(if g.limit_real { value } else { value / multiplier.max(1) })
}

pub fn uses_injection(g: &MeterGame) -> bool {
    g.inject && !g.inject_off
}

/// Grava no perfil do jogo. O driver lê ao abrir o jogo, então vale na próxima abertura.
pub fn write_limit(g: &MeterGame) -> bool {
    drs::apply(&g.exe, &[(drs::FRAME_LIMIT, driver_limit(g, 1))])
}

pub fn write_preset(g: &MeterGame) -> bool {
    let preset = match g.preset {
        1 => Some(0x00FF_FFFF),
        2 => Some(11),
        3 => Some(12),
        4 => Some(13),
        _ => None,
    };
    drs::apply(&g.exe, &[(drs::DLSS_PRESET, preset), (drs::DLSS_OVERRIDE, preset.map(|_| 1))])
}

impl Meter {
    pub fn new() -> Self {
        register(w!("PrismaMeter"), meter_proc);
        let full = surface();
        FULL_HWND.store(full.hwnd.0 as isize, Relaxed);
        Self {
            compact: surface(),
            full,
            tracker: None,
            view: VIEW_OFF,
            hidden: false,
            session: Session::default(),
            found: Default::default(),
            stats: Stats::default(),
            hdr_before: None,
            tag: None,
            target: 0,
            scanned: None,
            live: false,
            by_flip: false,
            by_user: false,
            silent: 0,
            track_error: None,
            restarted: None,
            limit_write: None,
            log: None,
            saved: None,
            full_w: FULL_W,
            limiter: None,
            limiter_exe: String::new(),
            back: HWND::default(),
            row: 0,
            rows: Vec::new(),
            hover: None,
            hits: Vec::new(),
            chosen: Vec::new(),
            typing: None,
            plans: Vec::new(),
            plan_active: String::new(),
            plans_at: None,
            plans_open: false,
            power_before: None,
            live_samples: VecDeque::new(),
            live_threads: gamelog::ThreadSampler::default(),
            last_iflip_drops: 0,
            dyn_cap: DynamicCap::default(),
            fg_guard_note: None,
            text_cache: OverlayTextCache::new(),
            last_top_thread_pct: 0.0,
            ab_a: saved_ab_runs().0,
            ab_b: saved_ab_runs().1,
            ab_rec: None,
        }
    }

    /// Inicia captura de 60 s para o Comparador A/B (`slot`: 0 = A "Antes", 1 = B "Depois").
    pub fn ab_start(&mut self, slot: u8) {
        let game = if self.session.exe.is_empty() {
            "Sessão".to_string()
        } else {
            crate::pages::app_name(&self.session.exe).to_string()
        };
        // Zera o histograma deslizante para que Run B não herde percentis 1%/0,1% de Run A.
        if let Some(t) = &mut self.tracker {
            t.reset();
        }
        self.ab_rec = Some(AbCapture::new(slot.min(1), game));
        monitor::METER.store(true, std::sync::atomic::Ordering::Relaxed);
        self.restart_if_none();
        self.set_tag(if slot == 0 { "A/B: gravando A (60s)".into() } else { "A/B: gravando B (60s)".into() });
    }

    /// Finaliza antecipadamente a captura A/B atual (salva se houver >= 3 s válidos).
    pub fn ab_stop(&mut self) {
        if let Some(cap) = self.ab_rec.take() {
            let slot = cap.slot;
            if let Some(run) = cap.finish() {
                if slot == 0 {
                    self.ab_a = Some(run);
                } else {
                    self.ab_b = Some(run);
                }
                save_ab_runs(self.ab_a.as_ref(), self.ab_b.as_ref());
                self.set_tag(if slot == 0 { "A/B: Run A salvo".into() } else { "A/B: Run B salvo".into() });
            }
        }
    }

    pub fn ab_swap(&mut self) {
        std::mem::swap(&mut self.ab_a, &mut self.ab_b);
        if let Some(a) = &mut self.ab_a {
            a.label = "Antes (A)".into();
        }
        if let Some(b) = &mut self.ab_b {
            b.label = "Depois (B)".into();
        }
        save_ab_runs(self.ab_a.as_ref(), self.ab_b.as_ref());
    }

    /// Jitter p99 ao vivo da cadência (em µs) se o gancho estiver pronto e ativo neste jogo.
    pub fn pace_jitter_us(&self, exe: &str) -> Option<u32> {
        if exe.is_empty() || !self.session.exe.eq_ignore_ascii_case(exe) {
            return None;
        }
        self.active_pace_jitter_us()
    }

    /// Jitter p99 ao vivo da cadência (em µs) da sessão atual quando o gancho está ativo.
    pub fn active_pace_jitter_us(&self) -> Option<u32> {
        let l = self.limiter.as_ref().filter(|l| l.status == Status::Ready)?;
        l.limit_milli()?;
        let us = l.pace_jitter_us();
        (us > 0).then_some(us)
    }

    pub fn ab_clear(&mut self) {
        self.ab_rec = None;
        self.ab_a = None;
        self.ab_b = None;
        save_ab_runs(None, None);
    }

    /// Retorna `(run_a, run_b, captura_ativa: Option<(slot, elapsed_s)>)`.
    pub fn ab_state(&self) -> (Option<&AbRun>, Option<&AbRun>, Option<(u8, u32)>) {
        (self.ab_a.as_ref(), self.ab_b.as_ref(), self.ab_rec.as_ref().map(|c| (c.slot, c.elapsed_s)))
    }

    /// Achados forenses ao vivo dos últimos 60 s `(causa, contagem, pior_ms, ofensor)` (para a aba Radar & Registros).
    pub fn live_findings(&self, cfg: &Config) -> Vec<(stutter::Cause, u32, f32, String)> {
        if self.live_samples.is_empty() {
            return Vec::new();
        }
        let found = self.found.lock().unwrap().clone();
        let ctx = stutter::Context {
            engine: self.session.engine,
            has_reflex: found.reflex || self.limiter.as_ref().is_some_and(|l| l.reflex_active()),
            has_limit: self.limiter.as_ref().and_then(|l| l.limit()).is_some()
                || self.session.opened.is_some()
                || entry(cfg, &self.session.exe).is_some_and(|g| g.limit_mode != 0),
        };
        let mut counts: HashMap<stutter::Cause, (u32, f32, String)> = HashMap::new();
        for s in &self.live_samples {
            let thr = stutter::spike_threshold(s.median_ms);
            if !s.iflip_dropped && (s.worst_ms <= thr || s.worst_ms > stutter::LOADING_MS) {
                continue;
            }
            let c = stutter::classify_sample(s, ctx);
            if c != stutter::Cause::Unknown {
                let e = counts.entry(c).or_insert((0, 0.0, String::new()));
                e.0 += 1;
                e.1 = e.1.max(s.worst_ms);
                if c == stutter::Cause::BackgroundCpuThief && !s.bg_name().is_empty() {
                    e.2 = s.bg_name().to_string();
                }
            }
        }
        let mut out: Vec<(stutter::Cause, u32, f32, String)> =
            counts.into_iter().map(|(c, (n, w, off))| (c, n, w, off)).collect();
        out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.2.total_cmp(&a.2)).then_with(|| (a.0 as u8).cmp(&(b.0 as u8))));
        out
    }

    pub fn sync_capture(&self) {
        crate::capture::hide_from_capture(self.compact.hwnd);
        crate::capture::hide_from_capture(self.full.hwnd);
    }

    fn hide_all(&mut self) {
        self.set_mouse(false);
        self.compact.invalidate();
        self.full.invalidate();
        unsafe {
            let _ = ShowWindow(self.compact.hwnd, SW_HIDE);
            let _ = ShowWindow(self.full.hwnd, SW_HIDE);
        }
    }

    fn apply_view(&mut self, view: u8) {
        self.view = view;
        if view == VIEW_OFF {
            self.hide_all();
            // Esconder recomeça a medição: FPS, médias e 1% low voltam do zero.
            self.stats = Stats::default();
            self.live = false;
            if let Some(t) = &mut self.tracker {
                t.reset();
            }
            if self.session.exe.is_empty() {
                self.tracker = None;
                monitor::METER.store(false, std::sync::atomic::Ordering::Relaxed);
            }
            return;
        }
        monitor::METER.store(true, std::sync::atomic::Ordering::Relaxed);
        self.restart_if_none();
    }

    fn restart_if_none(&mut self) {
        if self.tracker.is_none() {
            self.tracker = self.open_tracker();
            self.restarted = Some(Instant::now());
            self.target = 0;
            self.silent = 0;
        }
    }

    /// Abre o rastreamento; a falha vai para o registro uma vez, até o motivo mudar.
    fn open_tracker(&mut self) -> Option<Tracker> {
        match Tracker::start() {
            Ok(t) => {
                if self.track_error.take().is_some() {
                    crate::config::log("medidor: o rastreamento de quadros abriu");
                }
                Some(t)
            }
            Err(e) => {
                if self.track_error.as_deref() != Some(e.as_str()) {
                    crate::config::log(&format!("medidor: sem rastreamento de quadros, {e}"));
                    self.track_error = Some(e);
                }
                None
            }
        }
    }

    /// A sessão de eventos caiu, ou não entrega nada com o jogo em foco: religa em vez de deixar o número parado.
    fn keep_tracking(&mut self, silent: bool) {
        let dead = self.tracker.as_ref().is_some_and(|t| !t.alive());
        // Sem sessão aberta não há o que religar: a nova tentativa vem logo abaixo.
        self.silent = if silent && self.tracker.is_some() { self.silent + 1 } else { 0 };
        if dead || self.silent >= SILENT_SECS {
            let dxgi = self.tracker.as_ref().map_or(0, |t| t.dxgi);
            let why = if dxgi != 0 { format!(", o DXGI recusou (erro {dxgi})") } else { String::new() };
            crate::config::log(&format!("medidor: religou o rastreamento, sessão {}{why}", if dead { "encerrada" } else { "sem eventos" }));
            self.tracker = None;
            self.stats = Stats::default();
            self.silent = 0;
        }
        let waited = self.restarted.map_or(true, |t| t.elapsed().as_secs() >= RETRY_SECS);
        if (self.view != VIEW_OFF || self.log.is_some() || self.ab_rec.is_some()) && waited {
            self.restart_if_none();
        }
    }

    /// Liga ou desliga. Devolve true quando começou a gravar.
    pub fn toggle_log(&mut self, cfg: &Config, snap: &monitor::Snapshot) -> bool {
        if self.log.is_some() {
            self.stop_log(cfg);
            return false;
        }
        self.start_log(cfg, snap)
    }

    fn start_log(&mut self, cfg: &Config, snap: &monitor::Snapshot) -> bool {
        let gp = &snap.gpu;
        let gpu = if gp.total > 0 {
            format!(
                "GPU: driver {}, VRAM {:.1} GB, max {} MHz core / {} MHz mem, power limit {:.0} W, PCIe Gen{} x{}\n",
                snap.gpu_driver,
                gp.total as f32 / (1u64 << 30) as f32,
                gp.max_mhz,
                gp.max_mem_mhz,
                gp.power_limit,
                gp.pcie_gen,
                gp.pcie_width
            )
        } else {
            String::new()
        };
        let eng = crate::games::engine_label(self.session.engine, self.session.engine_ver, true);
        let eng_line = if eng.is_empty() { String::new() } else { format!("Engine: {eng}\n") };
        let head = format!("{}\n{}\n{eng_line}{}\n{gpu}", self.session.exe, crate::sys::tools::now_stamp(), crate::report::machine(snap, 1.0));
        let limit = (cfg.meter_log_min > 0).then(|| cfg.meter_log_min * 60);
        self.log = Log::start(&self.session.exe, head, !self.session.anti_cheat, limit);
        if self.log.is_none() {
            return false;
        }
        monitor::METER.store(true, std::sync::atomic::Ordering::Relaxed);
        crate::sys::nvml::PCIE_WANTED.store(true, Relaxed);
        self.restart_if_none();
        self.set_tag("Registro ligado".to_string());
        true
    }

    /// O que só se sabe depois de o jogo rodar um pouco vai para o fim do resumo.
    fn stop_log(&mut self, cfg: &Config) {
        let Some(log) = self.log.take() else { return };
        crate::sys::nvml::PCIE_WANTED.store(false, Relaxed);
        if let Some(t) = &mut self.tracker {
            t.set_recording(false);
        }
        let found = self.found.lock().unwrap().clone();
        let game = entry(cfg, &self.session.exe);
        // O limitador injetado vale antes do driver: é ele que segura o jogo quando está ligado.
        let injected_milli = self.limiter.as_ref().and_then(|l| l.limit_milli());
        let injected = injected_milli.map(|m| (m + 500) / 1000);
        let pace_tag = self.limiter.as_ref().map(|l| match l.active_pace_mode() {
            1 => "Async",
            2 => "Front-Edge",
            3 => "Reflex",
            4 => "Latent Sync",
            5 => "Preditivo",
            _ => "Injeção",
        });
        let limit = match (injected_milli, self.session.opened) {
            (Some(m), _) => format!("{} FPS ({})", format_fps_milli(m), crate::i18n::tr(pace_tag.unwrap_or("Injeção"))),
            (None, Some(v)) => format!("{v} FPS (Driver)"),
            _ => "—".to_string(),
        };
        let or_dash = |v: String| if v.trim().is_empty() { "—".to_string() } else { v.trim().to_string() };
        let mut tail = format!("{}: {limit}\n", crate::i18n::tr("Limite ativo"));
        if let Some(l) = self.limiter.as_ref().filter(|l| l.status == Status::Ready) {
            let wait = match l.wait_method() {
                1 => "MWAITX",
                2 => "TPAUSE",
                _ => "Spin",
            };
            tail += &format!(
                "Limitador 2.0: espera={wait}, reflex={}, swapchain_upgrade={}, jitter_p99={}us\n",
                l.reflex_active(),
                l.swap_upgraded(),
                l.pace_jitter_us()
            );
        }
        tail += &format!("Upscaling: {}\n", or_dash(format!("{} {}", found.upscaler, found.version)));
        tail += &format!("{}: {}\n", crate::i18n::tr("Geração de quadros"), frame_gen_line(&found.frame_gen, &log));
        tail += &format!("Reflex: {}\n", found.reflex);
        tail += &format!("{}: {}\n", crate::i18n::tr("Perfil DLSS"), game.map_or(0, |g| g.preset));
        let cpu_mode = game.map_or(0, |g| g.cpu_sets) as usize;
        let cpu_labels = crate::sys::cpusets::topology().mode_labels();
        let cpu_lbl = if cpu_mode == 0 {
            crate::i18n::tr("Padrão do Windows").into_owned()
        } else {
            crate::i18n::tr(cpu_labels.get(cpu_mode).copied().unwrap_or("Padrão do Windows")).into_owned()
        };
        tail += &format!("CPU Sets: {cpu_lbl}\n");
        tail += &format!("Guarda FG: {}\n", self.fg_guard_note.map_or_else(|| "—".to_string(), |n| crate::i18n::tr(n).into_owned()));
        if let Some(g) = game.filter(|g| g.limit_mode == 3) {
            let floor = dynamic_floor_vrr(g.limit_fps, self.session.refresh_hz, self.session.vrr_min_hz);
            let vrr_txt = self
                .session
                .vrr_min_hz
                .map_or_else(|| format!("{:.0} Hz", self.session.refresh_hz), |m| format!("EDID VRR {m:.0}–{:.0} Hz", self.session.vrr_max_hz.unwrap_or(self.session.refresh_hz)));
            tail += &format!("Piso VRR/OLED: {floor} FPS ({vrr_txt})\n");
        }
        let eng_opt = crate::sys::engine_opt::get(&self.session.exe);
        tail += &format!("Engine Optimizer: {}\n", engine_opt_summary(&eng_opt));
        tail += &format!("Anti-cheat: {}\n", self.session.anti_cheat);
        let ctx = stutter::Context {
            engine: self.session.engine,
            has_reflex: found.reflex,
            has_limit: injected.is_some() || self.session.opened.is_some(),
        };
        self.saved = Some(log.finish(tail, ctx));
        self.set_tag("Registro salvo".to_string());
    }

    /// Atalhos: mostrar um esconde o outro.
    pub fn show(&mut self, view: u8) {
        self.set_controls(false);
        self.hidden = view == VIEW_OFF;
        self.apply_view(view);
    }

    pub fn interacting(&self) -> bool {
        CONTROLS.load(Relaxed)
    }

    pub fn back_hwnd(&self) -> HWND {
        self.back
    }

    pub fn set_back(&mut self, hwnd: HWND) {
        self.back = hwnd;
    }

    /// Abre ou fecha os controles. O completo assume o foco (soltando o cursor do jogo) e
    /// bloqueia teclas sem modificador pelo gancho; ao fechar, devolve o foco ao jogo.
    pub fn set_controls(&mut self, on: bool) {
        if on == self.interacting() {
            return;
        }
        CONTROLS.store(on, Relaxed);
        self.typing = None;
        unsafe {
            if on {
                let fg = GetForegroundWindow();
                if fg != self.full.hwnd {
                    self.back = fg;
                }
                self.row = 0;
                self.clickable(true);
                let mut hook = HOOK.lock().unwrap();
                if hook.is_none() {
                    *hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(controls_hook), None, 0).ok().map(|h| h.0 as isize);
                }
                if GetForegroundWindow() != self.full.hwnd {
                    activate_topmost(self.full.hwnd);
                } else {
                    let _ = ClipCursor(None);
                }
            } else {
                HOLD_LAYOUT.store(false, Relaxed);
                self.hover = None;
                if let Some(hk) = HOOK.lock().unwrap().take() {
                    let _ = UnhookWindowsHookEx(HHOOK(hk as *mut _));
                }
                self.clickable(MOUSE.load(Relaxed));
                restore_focus(self.back, self.full.hwnd);
            }
        }
    }

    /// O completo recebe o mouse e foco (sem `WS_EX_TRANSPARENT` e `WS_EX_NOACTIVATE`) ou passa tudo ao jogo.
    fn clickable(&self, on: bool) {
        let h = self.full.hwnd;
        unsafe {
            let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
            let bits = (WS_EX_TRANSPARENT.0 | WS_EX_NOACTIVATE.0) as isize;
            let next = if on { ex & !bits } else { ex | bits };
            if next != ex {
                SetWindowLongPtrW(h, GWL_EXSTYLE, next);
                let _ = SetWindowPos(h, None, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
            }
        }
    }

    /// Interação direta com o completo (o padrão; `meter_need_key` volta ao jeito do atalho).
    fn set_mouse(&mut self, on: bool) {
        if MOUSE.swap(on, Relaxed) == on {
            return;
        }
        if !on {
            self.hover = None;
            self.plans_open = false;
        }
        if !self.interacting() {
            self.clickable(on);
        }
    }

    /// Devolve a opção que deve ser aplicada, se houver.
    pub fn input(&mut self, input: Input) -> Option<(Row, usize)> {
        let at = |list: &[(Rect, Row, usize)], x: f32, y: f32| list.iter().find(|h| x >= h.0.x && x < h.0.right() && y >= h.0.y && y < h.0.bottom()).map(|h| (h.1, h.2));
        match input {
            Input::Focus(prev) => {
                if prev != 0 && prev != self.full.hwnd.0 as isize {
                    self.back = HWND(prev as *mut _);
                }
                self.set_controls(true);
            }
            Input::Lost => self.set_controls(false),
            Input::Move(x, y) => self.hover = at(&self.hits, x, y),
            Input::Click(x, y) => {
                self.typing = None;
                let hit = at(&self.hits, x, y);
                if hit == Some((Row::Fps, TYPE_LIMIT)) {
                    // No clique direto o teclado é do jogo: digitar abre os controles, que pegam as teclas.
                    if !self.interacting() {
                        self.set_controls(true);
                    }
                    self.start_typing();
                    return None;
                }
                return hit;
            }
            Input::Key(key) => return self.key(key),
        }
        None
    }

    fn start_typing(&mut self) {
        if let Some(i) = self.rows.iter().position(|r| *r == Row::Fps) {
            self.row = i;
            self.typing.get_or_insert_with(String::new);
        }
    }

    fn key(&mut self, key: u32) -> Option<(Row, usize)> {
        const BACK: u32 = 0x08;
        const ESC: u32 = 0x1B;
        const ENTER: u32 = 0x0D;
        const LEFT: u32 = 0x25;
        const UP: u32 = 0x26;
        const RIGHT: u32 = 0x27;
        const DOWN: u32 = 0x28;
        // Números do teclado de cima e do teclado numérico.
        let digit = match key {
            0x30..=0x39 => Some(key - 0x30),
            0x60..=0x69 => Some(key - 0x60),
            _ => None,
        };
        if let Some(d) = digit {
            self.start_typing();
            if let Some(t) = self.typing.as_mut().filter(|t| t.len() < 4) {
                t.push(char::from_digit(d, 10)?);
            }
            return None;
        }
        if self.typing.is_some() {
            match key {
                BACK => {
                    self.typing.as_mut()?.pop();
                    return None;
                }
                ESC => {
                    self.typing = None;
                    return None;
                }
                ENTER => {
                    let v: usize = self.typing.take()?.parse().ok()?;
                    return Some((Row::Fps, v.max(TYPE_LIMIT + 1)));
                }
                _ => self.typing = None,
            }
        }
        let last = self.rows.len().saturating_sub(1);
        let on_power = self.rows.get(self.row) == Some(&Row::Power);
        match key {
            ENTER if on_power => return Some((Row::Power, PLAN_LIST)),
            ESC if self.plans_open => self.plans_open = false,
            ESC | ENTER => self.set_controls(false),
            UP => self.row = self.row.saturating_sub(1),
            DOWN => self.row = (self.row + 1).min(last),
            LEFT | RIGHT => {
                let row = *self.rows.get(self.row)?;
                let forward = key == RIGHT;
                // Nos botões dos menus, cada seta abre o do seu lado.
                if row == Row::Fps || row == Row::Open {
                    return Some((row, forward as usize));
                }
                if row == Row::Power {
                    let n = self.plans.len();
                    let at = self.plans.iter().position(|p| p.0.eq_ignore_ascii_case(&self.plan_active))?;
                    let next = if forward { (at + 1).min(n - 1) } else { at.saturating_sub(1) };
                    return (next != at).then_some((row, next));
                }
                let (selected, count) = self.selected(row)?;
                let next = if forward { (selected + 1).min(count - 1) } else { selected.saturating_sub(1) };
                return (next != selected).then_some((row, next));
            }
            _ => {}
        }
        None
    }

    fn selected(&self, row: Row) -> Option<(usize, usize)> {
        let count = self.hits.iter().filter(|h| h.1 == row).count();
        Some((self.chosen.iter().find(|c| c.0 == row)?.1, count))
    }

    /// Aplica uma opção dos controles ao jogo aberto.
    pub fn act(&mut self, cfg: &mut Config, row: Row, option: usize) {
        if row == Row::Power {
            if option == PLAN_LIST {
                self.plans_open = !self.plans_open;
                return;
            }
            self.plans_open = false;
            if let Some((id, name)) = self.plans.get(option).cloned() {
                if power::set_active(&id) {
                    self.plan_active = id;
                    crate::config::log(&format!("medidor: plano de energia {name}"));
                }
            }
            return;
        }
        if row == Row::Fps {
            if option > TYPE_LIMIT {
                self.set_limit(cfg, option as u32);
            } else {
                self.change_limit(cfg, if option == 0 { -1 } else { 1 });
            }
            return;
        }
        let protected = self.session.anti_cheat;
        let Some(g) = cfg.meter_games.iter_mut().find(|g| g.exe.eq_ignore_ascii_case(&self.session.exe)) else { return };
        match row {
            Row::Mode => {
                g.limit_mode = [1, 2, 3, 0][option.min(3)];
                if g.limit_mode == 1 {
                    g.measured = false;
                    g.limit_fps = first_limit(self.session.refresh_hz);
                    self.session.measured.clear();
                }
                if g.limit_mode == 3 {
                    self.dyn_cap.reset();
                }
            }
            Row::Real => g.limit_real = option == 0,
            Row::Method => {
                g.inject = option == 0 && !protected;
                g.inject_off = false;
                self.session.inject_tried = false;
                self.session.inject_note = (option == 0 && protected).then_some("Injeção bloqueada: anti-cheat detectado.");
            }
            Row::Preset => g.preset = option as u8,
            Row::Fps | Row::Power | Row::Open => {}
        }
        self.limit_write = Some((g.exe.clone(), Instant::now()));
    }

    /// Quanto outra janela no canto superior direito precisa recuar para não cobrir o medidor.
    pub fn corner_gap(&self, cfg: &Config) -> (f32, f32) {
        match self.view {
            VIEW_COMPACT if cfg.meter_pos_compact == 2 => (EDGE, COMPACT_TOP + COMPACT_H + 10.0),
            VIEW_FULL if cfg.meter_pos_full == 0 => (EDGE + self.full_w + 12.0, EDGE),
            _ => (EDGE, EDGE),
        }
    }

    fn set_tag(&mut self, text: String) {
        self.tag = Some((text, Instant::now()));
    }

    /// Atalhos do limitador. Cada tecla só muda o valor: o driver é gravado depois, de uma vez.
    pub fn change_limit(&mut self, cfg: &mut Config, change: i32) -> String {
        let hz = self.session.refresh_hz;
        let mut reset_auto = false;
        let text = self.apply_limit(cfg, |g| {
            if change == 0 {
                // Automático, Manual, Dinâmico, Desligado, e de volta ao Automático.
                g.limit_mode = match g.limit_mode {
                    1 => 2,
                    2 => 3,
                    3 => 0,
                    _ => {
                        g.measured = false;
                        g.limit_fps = first_limit(hz);
                        reset_auto = true;
                        1
                    }
                };
            } else {
                if g.limit_mode != 3 {
                    g.limit_mode = 2;
                }
                g.limit_fps = (g.limit_fps as i32 + change).clamp(20, 1023) as u32;
            }
        });
        if reset_auto {
            self.session.measured.clear();
        }
        text
    }

    /// Limite digitado no medidor completo.
    fn set_limit(&mut self, cfg: &mut Config, fps: u32) {
        self.apply_limit(cfg, |g| {
            g.limit_mode = 2;
            g.limit_fps = fps.clamp(20, 1023);
        });
    }

    fn apply_limit(&mut self, cfg: &mut Config, change: impl FnOnce(&mut MeterGame)) -> String {
        let Some(g) = cfg.meter_games.iter_mut().find(|g| g.exe.eq_ignore_ascii_case(&self.session.exe)) else { return String::new() };
        change(g);
        let text = match g.limit_mode {
            0 => crate::i18n::tr("Sem limite").into_owned(),
            1 if !g.measured => crate::i18n::tr("Automático: medindo").into_owned(),
            1 => format!("{} {}", crate::i18n::tr("Automático"), g.limit_fps),
            3 => format!("{} {}", crate::i18n::tr("Dinâmico"), g.limit_fps),
            _ => format!("{} {}", crate::i18n::tr("Manual"), g.limit_fps),
        };
        if g.limit_mode == 3 {
            self.dyn_cap.reset();
        }
        self.limit_write = Some((g.exe.clone(), Instant::now()));
        self.set_tag(text.clone());
        let base_fps = if g.limit_mode == 0 { 0 } else { g.limit_fps };
        let mult = self.multiplier();
        // Só ativa a guarda de FG com geração comprovada (multiplicador > 1 ou Smooth Motion), nunca só pela DLL presente.
        let fg_active = self.session.smooth_motion || mult.is_some();
        let (eff_fps, eff_mode, _) = resolve_fg_guard(
            fg_active,
            base_fps,
            g.pace_mode as u32,
            g.limit_real,
            mult.unwrap_or(2),
            drs::driver_version().is_some(),
        );
        let swap_up = g.swap_upgrade;
        let limit_mode = g.limit_mode;
        let g_fps = g.limit_fps;
        if limit_mode != 2 || fractional_milli(&self.session.exe).is_some_and(|m| (m + 500) / 1000 != g_fps) {
            set_fractional_milli(&self.session.exe, None);
        }
        let eff_milli = if fg_active {
            eff_fps.saturating_mul(1000)
        } else {
            effective_fps_milli(&self.session.exe, limit_mode, eff_fps)
        };
        let bg_milli = bg_eco_fps(&self.session.exe).saturating_mul(1000);
        if let Some(l) = &mut self.limiter {
            l.update_ex_milli(eff_milli, eff_mode, swap_up, bg_milli);
        }
        text
    }

    /// Carrega o limitador no jogo quando é seguro, passa o limite e vigia quedas.
    fn keep_limiter(&mut self, cfg: &mut Config, focused: bool, live: bool, snap: &monitor::Snapshot) {
        let code = self.limiter.as_ref().and_then(|l| l.exit_code());
        if let Some(code) = code {
            self.limiter = None;
            self.session.inject_tried = false;
            if inject::is_crash(code) {
                self.fall_back(cfg, "O jogo caiu. Limite vale ao reabrir.", &format!("o jogo caiu com {code:#x}"));
            }
        }
        let Some(g) = entry(cfg, &self.session.exe).cloned() else {
            self.fg_guard_note = None;
            return;
        };
        if !uses_injection(&g) {
            self.limiter = None;
            self.fg_guard_note = None;
            return;
        }
        // Limite dinâmico 2.0 (modo 3): controlador multi-sinal VRR/LFC + Modo Silêncio (W/FPS).
        let base_fps = if g.limit_mode == 0 {
            0
        } else if g.limit_mode == 3 {
            let floor = dynamic_floor_vrr(g.limit_fps, self.session.refresh_hz, self.session.vrr_min_hz);
            let gpu_busy_ratio = self.stats.gpu_busy_ms.and_then(|gb| (self.stats.ms > 0.1).then(|| gb / self.stats.ms));
            let vram_denom = if snap.vram_budget > 0 { snap.vram_budget } else { snap.gpu.total };
            let vram_pressure = if vram_denom > 0 { snap.gpu.used as f32 / vram_denom as f32 } else { 0.0 };
            self.dyn_cap.step_multi(DynamicSignal {
                gpu_util: snap.gpu.util,
                gpu_busy_ratio,
                cpu_top_thread_pct: self.last_top_thread_pct,
                vram_pressure,
                curr_fps: self.stats.fps,
                p1_fps: self.stats.low1,
                power_watts: snap.gpu.watts,
                ceiling: g.limit_fps.max(30),
                floor,
                quiet_mode: is_quiet_game(&self.session.exe),
            })
        } else {
            g.limit_fps
        };
        // Guarda automática contra Frame Generation só quando há geração ativa (Smooth Motion ou multiplicador > 1).
        let mult = self.multiplier();
        let fg_active = self.session.smooth_motion || mult.is_some();
        let has_nv = drs::driver_version().is_some();
        let (value, pace_mode, fg_note) = if fg_active {
            resolve_fg_guard(true, base_fps, g.pace_mode as u32, g.limit_real, mult.unwrap_or(2), has_nv)
        } else {
            (base_fps, g.pace_mode as u32, None)
        };
        self.fg_guard_note = fg_note;
        if self.session.anti_cheat {
            self.fall_back(cfg, "Anti-cheat: limite vale ao reabrir.", "anti-cheat detectado");
            return;
        }
        if self.limiter.is_none() && !self.session.inject_tried && focused && (live || self.tracker.is_none()) && self.session.started.is_some_and(|t| t.elapsed().as_secs() >= INJECT_AFTER) && value > 0 {
            self.session.inject_tried = true;
            // Sem rastreamento não há alvo medido: vale o processo do jogo.
            let pid = if self.target != 0 { self.target } else { self.session.pid };
            // O filho pode ser outro exe, em outra pasta: o anti-cheat dele também conta, e sem caminho não entra.
            if pid != self.session.pid && crate::sys::procs::image_path(pid).map_or(true, |p| anti_cheat(&p)) {
                self.fall_back(cfg, "Anti-cheat: limite vale ao reabrir.", "anti-cheat no processo filho");
                return;
            }
            crate::config::log("medidor: carregando o limitador no jogo");
            self.limiter = Limiter::attach(pid);
            self.limiter_exe = self.session.exe.clone();
            if self.limiter.is_none() {
                self.fall_back(cfg, "Injeção falhou. Limite vale ao reabrir.", "o módulo não carregou");
                return;
            }
        }
        if let Some(l) = &mut self.limiter {
            let eff_milli = if fg_active {
                value.saturating_mul(1000)
            } else {
                effective_fps_milli(&self.session.exe, g.limit_mode, value)
            };
            let bg_milli = bg_eco_fps(&self.session.exe).saturating_mul(1000);
            l.update_ex_milli(eff_milli, pace_mode, g.swap_upgrade, bg_milli);
            if l.status == Status::Failed {
                self.fall_back(cfg, "Injeção falhou. Limite vale ao reabrir.", "o limitador não engatou");
            } else if l.status == Status::Ready {
                self.session.inject_note = None;
            }
        }
    }

    fn save_limit(&mut self, cfg: &Config) {
        let ready = self.limit_write.as_ref().is_some_and(|w| w.1.elapsed().as_millis() >= 700);
        if !ready {
            return;
        }
        let Some((exe, _)) = self.limit_write.take() else { return };
        cfg.save();
        if entry(cfg, &exe).is_some_and(|g| !write_limit(g) || !write_preset(g)) {
            self.set_tag("Sem driver NVIDIA".to_string());
        }
    }

    /// Sem injeção neste jogo: o limite passa para o driver, que vale na próxima abertura.
    fn fall_back(&mut self, cfg: &mut Config, note: &'static str, why: &str) {
        self.limiter = None;
        // Depois de uma queda, a sessão já pode ser de outro programa.
        let exe = if self.limiter_exe.is_empty() { self.session.exe.clone() } else { std::mem::take(&mut self.limiter_exe) };
        self.session.inject_note = Some(note);
        crate::config::log(&format!("medidor: limite passou para o driver, {why}"));
        if let Some(g) = cfg.meter_games.iter_mut().find(|g| g.exe.eq_ignore_ascii_case(&exe)) {
            g.inject_off = true;
            write_limit(g);
        }
        cfg.save();
        self.set_tag("Limite pelo driver".to_string());
    }

    /// Chamado uma vez por segundo. Liga, desliga e mede conforme o jogo em foco.
    pub fn tick(&mut self, cfg: &mut Config, game: Option<(String, u32, String)>, fg_pid: u32, snap: &monitor::Snapshot) {
        self.save_limit(cfg);
        let want = (self.view == VIEW_COMPACT && cfg.meter_compact & COMPACT_CPU_TEMP != 0) || (self.view == VIEW_FULL && cfg.meter_items & ITEM_CPU != 0) || self.log.is_some();
        crate::sys::cputemp::WANTED.store(want, Relaxed);
        let want_pcie = self.log.is_some() || (self.view == VIEW_FULL && !self.session.exe.is_empty());
        crate::sys::nvml::PCIE_WANTED.store(want_pcie, Relaxed);
        let fg = unsafe { GetForegroundWindow() };
        if self.interacting() && fg != self.full.hwnd {
            self.set_controls(false);
        }
        let power_shown = self.view == VIEW_FULL || (self.view == VIEW_COMPACT && cfg.meter_compact & COMPACT_POWER != 0);
        if self.plans_at.map_or(true, |t| t.elapsed().as_secs() >= 5) && (power_shown || self.plans.is_empty()) {
            self.plans_at = Some(Instant::now());
            self.plans = power::list().into_iter().map(|p| (p.id, p.name)).collect();
            self.plan_active = power::active().unwrap_or_default();
        }
        match game {
            Some((exe, pid, path)) if self.session.exe != exe => self.enter(cfg, exe, pid, path, snap),
            // Mesmo jogo reaberto: é outro processo, e o antigo nunca mais manda quadros.
            Some((_, pid, _)) => self.session.pid = pid,
            None if !self.session.exe.is_empty() => self.leave(cfg),
            _ => {}
        }
        let focused = self.session.pid != 0 && (fg_pid == self.session.pid || (self.interacting() && fg == self.full.hwnd));
        let (top, own) = self.tracker.as_ref().map_or((None, 0), |t| t.presenters(self.session.pid));
        self.keep_tracking(focused && top.is_none());
        let live = self.stats.frames > 0;
        self.keep_limiter(cfg, focused, live, snap);
        let gen = self.multiplier().unwrap_or(0);
        let Some(stats) = self.tracker.as_ref().map(|t| t.stats()) else { return };
        // `tick` drena o segundo completo (1 Hz); `paint` a 4 Hz usa `peek_stats` sem zerar contadores.
        self.stats = stats;
        let iflip_dropped_1s = self.stats.iflip_drops > self.last_iflip_drops;
        self.last_iflip_drops = self.stats.iflip_drops;
        // Atualiza captura do Comparador A/B (60 s), se ativa.
        if let Some(cap) = &mut self.ab_rec {
            if cap.push_second(&self.stats, snap.gpu.watts) {
                self.ab_stop();
            }
        }
        if self.stats.frames > 0 && !self.session.exe.is_empty() {
            let group = snap.groups.iter().find(|g| g.pids.contains(&self.target));
            let disk_mb = group.map_or(0.0, |g| g.disk as f32 / (1 << 20) as f32);
            let shared_mb = group.map_or(0.0, |g| g.shared as f32 / (1 << 20) as f32);
            let need_threads = !self.session.anti_cheat
                && self.target != 0
                && (self.view == VIEW_FULL
                    || entry(cfg, &self.session.exe).is_some_and(|g| g.limit_mode == 3));
            let (threads, bg) = if need_threads {
                self.live_threads.sample_with_bg(self.target)
            } else {
                (stutter::ThreadLoad::default(), None)
            };
            self.last_top_thread_pct = threads.top_pct;
            if self.live_samples.len() >= 60 {
                self.live_samples.pop_front();
            }
            let mut sample = stutter::SecondSample {
                t_s: self.session.started.map_or(0.0, |st| st.elapsed().as_secs_f32()),
                gpu_util: snap.gpu.util,
                gpu_mhz: snap.gpu.mhz,
                gpu_max_mhz: snap.gpu.max_mhz,
                gpu_reasons: snap.gpu.reasons,
                vram_used: snap.gpu.used,
                vram_total: snap.gpu.total,
                pcie_mb_s: snap.gpu.pcie_tx + snap.gpu.pcie_rx,
                game_disk_mb_s: disk_mb,
                present_mode: self.stats.present_mode,
                iflip_dropped: iflip_dropped_1s,
                threads,
                worst_ms: self.stats.worst,
                median_ms: if self.stats.median_ms > 0.0 { self.stats.median_ms } else { self.stats.ms },
                bg_cpu_pct: bg.as_ref().map_or(0.0, |b| b.cpu_pct),
                bg_cpu_pid: bg.as_ref().map_or(0, |b| b.pid),
                vram_shared_mb: shared_mb,
                vrr_min_hz: self.session.vrr_min_hz.unwrap_or(0.0),
                ..Default::default()
            };
            if let Some(b) = &bg {
                sample.set_bg_name(&b.name);
            }
            self.live_samples.push_back(sample);
        }
        if let Some(log) = &mut self.log {
            if let Some(t) = &mut self.tracker {
                t.set_recording(true);
                let mut st = self.stats.clone();
                st.iflip_dropped_now = iflip_dropped_1s;
                log.second(gamelog::Second {
                    stats: st,
                    snap: snap.clone(),
                    frames: t.take_frames(),
                    pid: self.target,
                    gen,
                    vrr_min_hz: self.session.vrr_min_hz.unwrap_or(0.0),
                });
            }
            log.gen_secs += (gen > 0) as u32;
            log.gen_max = log.gen_max.max(gen);
            // O Lossless Scaling gera quadros por fora do jogo: aberto durante a gravação, fica anotado.
            log.lossless |= snap.procs.iter().any(|p| p.exe.eq_ignore_ascii_case("LosslessScaling.exe"));
            log.seen += (self.stats.frames > 0) as u32;
            if log.limit.is_some_and(|l| log.seen >= l) {
                self.stop_log(cfg);
            }
        }
        if self.stats.by_flip && !self.by_flip {
            crate::config::log("medidor: contando pela troca de imagem");
        }
        self.by_flip |= self.stats.by_flip;
        if self.stats.by_user && !self.by_user {
            crate::config::log("medidor: contando pelas apresentações do jogo");
        }
        self.by_user |= self.stats.by_user;
        if self.live && !live && focused {
            crate::config::log(&format!("medidor: quadros pararam, alvo {} jogo {} maior {top:?}", self.target, self.session.pid));
        }
        self.live = live;
        let game = self.session.pid;
        // Alguns jogos desenham num processo filho: vale quem está mandando quadros.
        let pid = match top {
            _ if game == 0 => fg_pid,
            _ if own > 0 => game,
            _ if live => self.target,
            Some((p, n)) if n > 15 && focused && child_of(p, game) => p,
            _ => game,
        };
        if pid != self.target {
            self.target = pid;
            self.scanned = None;
            self.live_threads.clear();
            if pid != 0 && !self.session.exe.is_empty() {
                if let Some(mode) = entry(cfg, &self.session.exe).map(|g| g.cpu_sets).filter(|&m| m != 0) {
                    crate::sys::cpusets::apply(pid, mode);
                }
            }
            let reflex = frames::reflex_pids().contains(&pid);
            if let Some(t) = &mut self.tracker {
                t.set_target(pid);
                t.set_markers(reflex);
            }
        }
        let stale = self.scanned.map_or(true, |t| t.elapsed().as_secs() >= 20);
        if stale && self.target != 0 && !self.session.anti_cheat {
            self.scanned = Some(Instant::now());
            let (slot, pid) = (self.found.clone(), self.target);
            let _ = std::thread::Builder::new().name("modulos".into()).spawn(move || {
                let mut f = scan(pid).unwrap_or_default();
                f.reflex |= frames::reflex_pids().contains(&pid);
                *slot.lock().unwrap() = f;
            });
        }
        // A aba Jogos mostra a API vista rodando no lugar da provável.
        let api = self.found.lock().unwrap().api;
        if crate::games::see_api(&mut cfg.game_apis, &self.session.exe, api) {
            cfg.save();
        }
        self.measure(cfg);
    }

    /// O atalho chamou o medidor sobre este programa: ele vira o jogo da sessão.
    pub fn start(&mut self, cfg: &mut Config, exe: String, pid: u32, path: String, snap: &monitor::Snapshot) {
        if self.session.exe != exe {
            self.enter(cfg, exe, pid, path, snap);
        } else {
            self.session.pid = pid;
        }
    }

    /// Automático estatístico rápido: converge em 30–45 s pós-aquecimento quando P5/P1 estabilizam,
    /// encaixando em `safe_cap(hz)` (VRR) ou divisor inteiro exato (`hz/1..4` em tela fixa).
    fn measure(&mut self, cfg: &mut Config) {
        let Some(g) = cfg.meter_games.iter_mut().find(|g| g.exe.eq_ignore_ascii_case(&self.session.exe)) else { return };
        if g.limit_mode != 1 || g.measured || self.stats.fps <= 0.0 || self.stats.worst > 250.0 {
            return;
        }
        self.session.measured.push_back(self.stats.fps);
        let list: Vec<f32> = self.session.measured.iter().copied().collect();
        #[cfg(debug_assertions)]
        let value = if let Ok(v) = std::env::var("PRISMA_AUTO_SECS") {
            let needed: usize = v.parse().unwrap_or(AUTO_WARMUP_SECS + AUTO_MIN_SECS);
            if list.len() < needed {
                return;
            }
            let mut sorted = list.clone();
            sorted.sort_by(|a, b| a.total_cmp(b));
            let p5 = sorted[sorted.len() / 20];
            snap_auto_limit(p5, self.session.refresh_hz, self.session.vrr_active, g.limit_fps)
        } else {
            let Some(v) = auto_limit_converged(&list, self.session.refresh_hz, self.session.vrr_active, g.limit_fps) else {
                return;
            };
            v
        };
        #[cfg(not(debug_assertions))]
        let value = {
            let Some(v) = auto_limit_converged(&list, self.session.refresh_hz, self.session.vrr_active, g.limit_fps) else {
                return;
            };
            v
        };
        g.limit_fps = value;
        g.measured = true;
        write_limit(g);
        cfg.save();
        self.set_tag(format!("Limite {value}"));
    }

    fn enter(&mut self, cfg: &mut Config, exe: String, pid: u32, path: String, snap: &monitor::Snapshot) {
        self.stop_log(cfg);
        self.ab_stop();
        self.live_samples.clear();
        self.live_threads.clear();
        self.last_iflip_drops = 0;
        self.last_top_thread_pct = 0.0;
        self.dyn_cap.reset();
        self.fg_guard_note = None;
        let (engine, engine_ver) = if path.is_empty() { (crate::games::EngineKind::Unknown, [0; 3]) } else { crate::games::detect_engine(std::path::Path::new(&path)) };
        const SMOOTH_MOTION_ID: u32 = 0xB0D3_84C0;
        let smooth_motion = drs::snapshot(&drs::Profile::Game(exe.clone()), &[SMOOTH_MOTION_ID])
            .and_then(|s| s.values.into_iter().next().flatten())
            .is_some_and(|v| v.now != 0);
        let mon = focus_monitor();
        let refresh_hz = current_refresh_hz_for(mon);
        let edid_vrr = probe_edid_vrr_range(mon, refresh_hz);
        let (vrr_min_hz, vrr_max_hz) = match edid_vrr {
            Some((mn, mx)) => (Some(mn), Some(mx)),
            None => (None, None),
        };
        let vrr_active = edid_vrr.is_some() || refresh_hz >= 100.0;
        self.session = Session {
            exe: exe.clone(),
            pid,
            anti_cheat: anti_cheat(&path),
            engine,
            engine_ver,
            smooth_motion,
            refresh_hz,
            vrr_min_hz,
            vrr_max_hz,
            vrr_active,
            started: Some(Instant::now()),
            ..Default::default()
        };
        *self.found.lock().unwrap() = Found::default();
        self.scanned = None;
        self.hidden = false;
        let listed = entry(cfg, &exe).cloned();
        if let Some(g) = cfg.meter_games.iter_mut().find(|g| g.exe.eq_ignore_ascii_case(&exe)) {
            let day = crate::config::today();
            if g.last != day {
                g.last = day;
                cfg.save();
            }
        }
        if crate::pages::is_on(cfg, crate::pages::Page::Energy) {
            self.apply_game_plan(listed.as_ref());
        }
        if let Some(mode) = listed.as_ref().map(|g| g.cpu_sets).filter(|&m| m != 0) {
            crate::sys::cpusets::apply(pid, mode);
        }
        self.session.opened = listed.as_ref().and_then(|g| driver_limit(g, 1));
        self.session.opened_preset = listed.as_ref().map_or(0, |g| g.preset);
        let hdr_wanted = match listed.as_ref().map_or(0, |g| g.hdr) {
            1 => true,
            2 => false,
            _ => match cfg.meter_hdr {
                1 => listed.is_some(),
                2 => true,
                _ => false,
            },
        };
        if should_enable_hdr(hdr_wanted, crate::pages::is_on(cfg, crate::pages::Page::Hdr), crate::stream::host::hdr_suppressed()) {
            if let Some((adapter, output, on)) = hdr::hdr_output() {
                if !on && hdr::set_hdr(adapter, output, true) {
                    self.hdr_before = Some(false);
                }
            }
        } else if hdr_wanted && crate::pages::is_on(cfg, crate::pages::Page::Hdr) {
            crate::config::log("medidor: HDR mantido desligado enquanto alguém sem HDR assiste");
        }
        // Sem escolha do jogo, o medidor só aparece pelo atalho.
        match listed.as_ref().map_or(0, |g| g.show) {
            1 => self.show(VIEW_COMPACT),
            2 => self.show(VIEW_FULL),
            _ => {}
        }
        // Medir para o limitador automático não depende do medidor.
        if listed.as_ref().is_some_and(|g| g.limit_mode == 1 && !g.measured) {
            // Medir para o limitador não depende de o medidor estar visível.
            monitor::METER.store(true, std::sync::atomic::Ordering::Relaxed);
            if self.tracker.is_none() {
                self.tracker = self.open_tracker();
                self.target = 0;
            }
        }
        if cfg.meter_log_auto {
            self.start_log(cfg, snap);
        }
    }

    /// O jogo tem plano de energia escolhido: liga ele e guarda o de antes.
    fn apply_game_plan(&mut self, g: Option<&MeterGame>) {
        let Some(want) = g.map(|g| g.power.clone()).filter(|p| !p.is_empty()) else { return };
        let now = power::active().unwrap_or_default();
        if now.eq_ignore_ascii_case(&want) {
            return;
        }
        if power::set_active(&want) {
            self.power_before = Some((now, want.clone()));
            self.plan_active = want.clone();
            let name = power::list().into_iter().find(|p| p.id.eq_ignore_ascii_case(&want)).map_or(want, |p| p.name);
            crate::config::log(&format!("medidor: plano de energia do jogo, {name}"));
        }
    }

    /// Fim do jogo, ou do Prisma: devolve o HDR e fecha o rastreamento.
    pub fn leave(&mut self, cfg: &mut Config) {
        // Volta o plano de antes, se ninguém trocou depois (a Energia automática, ou a pessoa).
        if let Some((before, game)) = self.power_before.take() {
            if !before.is_empty() && power::active().is_some_and(|a| a.eq_ignore_ascii_case(&game)) && power::set_active(&before) {
                crate::config::log("medidor: voltou o plano de energia de antes do jogo");
            }
        }
        self.plans_open = false;
        self.set_controls(false);
        self.stop_log(cfg);
        self.keep_limiter(cfg, false, false, &monitor::Snapshot::default());
        self.limiter = None;
        self.dyn_cap.reset();
        self.fg_guard_note = None;
        self.last_top_thread_pct = 0.0;
        self.ab_stop();
        if self.hdr_before.take() == Some(false) {
            if let Some((adapter, output, _)) = hdr::hdr_output() {
                hdr::set_hdr(adapter, output, false);
            }
        }
        self.session = Session::default();
        self.stats = Stats::default();
        self.live_samples.clear();
        self.live_threads.clear();
        self.last_iflip_drops = 0;
        self.apply_view(VIEW_OFF);
        self.tracker = None;
        self.target = 0;
        self.live = false;
        self.by_flip = false;
        self.by_user = false;
        crate::sys::nvml::PCIE_WANTED.store(false, Relaxed);
        monitor::METER.store(false, std::sync::atomic::Ordering::Relaxed);
    }

    /// Multiplicador da geração: usa detecção dual PresentMon/cadência em `Stats::fg_mult`.
    fn multiplier(&self) -> Option<u32> {
        if let Some(m) = self.stats.fg_mult {
            return Some(m);
        }
        let real = self.stats.real_fps?;
        let m = (self.stats.fps / real).round() as u32;
        (real > 5.0 && (2..=4).contains(&m)).then_some(m)
    }

    /// Chamado quatro vezes por segundo com o medidor na tela.
    pub fn paint(&mut self, cfg: &Config, snap: &monitor::Snapshot, hdr_light: Option<(bool, hdr::Light)>) {
        if let Some(t) = &self.tracker {
            self.stats = t.peek_stats();
        }
        if self.tag.as_ref().is_some_and(|t| t.1.elapsed().as_secs() >= 6) {
            self.tag = None;
        }
        match self.view {
            VIEW_COMPACT => {
                self.set_mouse(false);
                self.draw_compact(cfg, snap);
                self.full.invalidate();
                unsafe {
                    if IsWindowVisible(self.full.hwnd).as_bool() {
                        let _ = ShowWindow(self.full.hwnd, SW_HIDE);
                    }
                }
            }
            VIEW_FULL => {
                self.set_mouse(!cfg.meter_need_key);
                self.draw_full(cfg, snap, hdr_light);
                self.compact.invalidate();
                unsafe {
                    if IsWindowVisible(self.compact.hwnd).as_bool() {
                        let _ = ShowWindow(self.compact.hwnd, SW_HIDE);
                    }
                }
            }
            _ => {}
        }
    }

    fn draw_compact(&mut self, cfg: &Config, snap: &monitor::Snapshot) {
        let s = self.stats.clone();
        let mon = focus_monitor();
        let hwnd = self.compact.hwnd;
        let scale = unsafe { GetDpiForWindow(hwnd) } as f32 / 96.0;
        let tag = self.tag.as_ref().map(|t| t.0.clone()).or_else(|| self.limit_tag(cfg));
        let rec = self.rec_clock();
        let rec_word = self.text_cache.measure_fast(&crate::i18n::tr("Gravando"), 12.0, Weight::Semibold);
        let rec_w = rec.as_ref().map_or(0.0, |t| 14.0 + rec_word + 6.0 + self.text_cache.measure_fast(t, 12.0, Weight::Regular) + 18.0);
        let engaged = self.limiter.as_ref().and_then(|l| l.limit()).is_some() || self.session.opened.is_some();
        let quiet_on = is_quiet_game(&self.session.exe);
        let lim = entry(cfg, &self.session.exe).map(|g| match g.limit_mode {
            0 => (crate::i18n::tr("Sem limite").into_owned(), false),
            1 if !g.measured => (crate::i18n::tr("Auto: medindo").into_owned(), engaged),
            1 => (format!("{} {}", crate::i18n::tr("Auto"), g.limit_fps), engaged),
            3 => {
                let v = if self.dyn_cap.current() > 0 { self.dyn_cap.current() } else { g.limit_fps };
                if quiet_on {
                    (format!("{} {v}", crate::i18n::tr("Silêncio")), engaged)
                } else {
                    (format!("{} {v}", crate::i18n::tr("Dinâmico")), engaged)
                }
            }
            _ => (format!("{} {}", crate::i18n::tr("Manual"), g.limit_fps), engaged),
        });
        let lim_w = lim.as_ref().map_or(0.0, |l| self.text_cache.measure_fast(&l.0, 12.0, Weight::Semibold) + 30.0 + 12.0);
        let fx: Vec<&str> = self.effects().iter().map(|e| if e.0 == "HDR" { "HDR do Prisma" } else { "Shader" }).collect();
        let fx_w: f32 = fx.iter().map(|t| self.text_cache.measure_fast(&crate::i18n::tr(t), 12.0, Weight::Semibold) + 20.0 + 6.0).sum();
        let extra = cfg.meter_compact;
        let temp = |on: bool, t: Option<f32>| on.then(|| t.map_or("— °C".to_string(), |v| format!("{v:.0} °C")));
        let cpu_t = temp(extra & COMPACT_CPU_TEMP != 0, snap.cpu_temp);
        let gpu_t = temp(extra & COMPACT_GPU_TEMP != 0, (snap.gpu.temp > 0).then_some(snap.gpu.temp as f32));
        let cpu_v = format!("{:.0}%", snap.cpu);
        let gpu_v = format!("{:.0}%", snap.gpu.util);
        let cpu_vw = self.text_cache.measure_fast(&cpu_v, 14.0, Weight::Semibold).max(32.0);
        let gpu_vw = self.text_cache.measure_fast(&gpu_v, 14.0, Weight::Semibold).max(32.0);
        let cpu_tw = cpu_t.as_ref().map_or(0.0, |t| self.text_cache.measure_fast(t, 12.0, Weight::Regular) + 6.0);
        let gpu_tw = gpu_t.as_ref().map_or(0.0, |t| self.text_cache.measure_fast(t, 12.0, Weight::Regular) + 6.0);
        let cpu_adv = 30.0 + cpu_vw + cpu_tw + 12.0;
        let gpu_adv = 30.0 + gpu_vw + gpu_tw + 12.0;
        let ram = (extra & COMPACT_RAM != 0).then(|| (num(gb(snap.ram_used), 1), format!("/ {:.0} GB", gb(snap.ram_total))));
        let ram_lw = self.text_cache.measure_fast("RAM", 12.0, Weight::Regular);
        let ram_uw = ram.as_ref().map_or(0.0, |(u, _)| self.text_cache.measure_fast(u, 14.0, Weight::Semibold));
        let ram_tw = ram.as_ref().map_or(0.0, |(_, t)| self.text_cache.measure_fast(t, 12.0, Weight::Regular));
        let ram_w = if ram.is_some() { 24.0 + ram_lw + ram_uw + ram_tw + 10.0 } else { 0.0 };
        let plan = (extra & COMPACT_POWER != 0).then(|| self.plans.iter().find(|p| p.0.eq_ignore_ascii_case(&self.plan_active)).map_or("—".to_string(), |p| p.1.clone()));
        let plan_w = plan.as_ref().map_or(0.0, |p| 24.0 + self.text_cache.measure_fast(p, 12.0, Weight::Semibold) + 4.0);
        let fg_mult = self.multiplier();
        let fg_w = if fg_mult.is_some() { 34.0 } else { 0.0 };
        let grow = fg_w + lim_w + fx_w + (cpu_adv - 70.0) + (gpu_adv - 70.0) + ram_w + plan_w;
        let w = if tag.is_some() { COMPACT_W + 104.0 } else { COMPACT_W } + rec_w + grow;
        let x = match cfg.meter_pos_compact {
            0 => mon.left + (EDGE * scale) as i32,
            2 => mon.right - ((w + EDGE) * scale) as i32,
            _ => mon.left + ((mon.right - mon.left) as f32 - w * scale) as i32 / 2,
        };
        let y = mon.top + (COMPACT_TOP * scale) as i32;
        let alpha = cfg.meter_op_compact as f32 / 100.0;
        let vram = snap.vram_pct();
        let (used, total) = (gb(snap.gpu.used), gb(snap.gpu.total));
        let latency = s.latency.or(s.display_latency_ms);
        let fps_text = if s.frames > 0 { format!("{:.0}", s.fps) } else { "—".to_string() };
        let ms_text = if s.frames > 0 { format!("{} ms", num(s.ms, 1)) } else { "— ms".to_string() };
        let lat_text = latency.map_or("—".to_string(), |v| format!("{v:.0} ms"));
        let vram_used_text = num(used, 1);
        let vram_tot_text = format!("/ {total:.0} GB");

        // Hash determinístico do estado visual: pula BeginDraw + UpdateLayeredWindow se nada mudou.
        let mut h = VisualHasher::new();
        h.u32(cfg.meter_op_compact);
        h.str(&fps_text);
        h.str(&ms_text);
        h.bool(s.spike);
        h.u32(fg_mult.unwrap_or(0));
        h.str(&lat_text);
        h.str(&cpu_v);
        h.str(&gpu_v);
        h.bool(cpu_t.is_some());
        if let Some(t) = &cpu_t { h.str(t); }
        h.bool(gpu_t.is_some());
        if let Some(t) = &gpu_t { h.str(t); }
        h.str(&vram_used_text);
        h.str(&vram_tot_text);
        h.u32((vram * 2.0).round() as u32);
        h.bool(rec.is_some());
        if let Some(r) = &rec { h.str(r); }
        h.bool(lim.is_some());
        if let Some((lt, lon)) = &lim { h.str(lt); h.bool(*lon); }
        h.usize(fx.len());
        for f in &fx { h.str(f); }
        h.bool(ram.is_some());
        if let Some((u, of)) = &ram { h.str(u); h.str(of); }
        h.bool(plan.is_some());
        if let Some(p) = &plan { h.str(p); }
        h.bool(tag.is_some());
        if let Some(t) = &tag { h.str(t); }
        h.usize(s.strip.len());
        for &v in &s.strip {
            h.i32((v * 10.0).round() as i32);
        }
        h.usize(s.sim_strip.len());
        for &v in &s.sim_strip {
            h.i32((v * 10.0).round() as i32);
        }
        let state_hash = h.finish();

        let tc = &mut self.text_cache;
        self.compact.paint_if_dirty(x, y, w, COMPACT_H, state_hash, |c, r| {
            c.round(r, 10.0, rgb(0x17191d).alpha(alpha));
            c.round_line(r, 10.0, rgb(0x5a6170).alpha(0.55), 1.0);
            let mid = rect(0.0, 0.0, 0.0, r.h);
            let at = |x: f32, w: f32| rect(x, mid.y, w, mid.h);
            let mut x = 14.0;
            if let Some(t) = &rec {
                c.circle(x + 5.0, r.h / 2.0, 5.0, REC);
                c.text(at(x + 14.0, rec_word + 4.0), "Gravando", 12.0, REC, Align::Left, Weight::Semibold);
                c.text_raw(at(x + 14.0 + rec_word + 6.0, rec_w - rec_word - 34.0), t, 12.0, TEXT, Align::Left, Weight::Regular);
                x += rec_w - 4.0;
                c.line(x, 10.0, x, 30.0, rgb(0x3a3f49), 1.0);
                x += 12.0;
            }
            if let Some(m) = fg_mult {
                let gtxt = format!("G{m}x");
                c.text_raw(at(x, 34.0), &gtxt, 14.0, VIOLET, Align::Left, Weight::Semibold);
                x += 34.0;
            }
            c.text_raw(at(x, 44.0), &fps_text, 20.0, if s.spike { WARN } else { WHITE }, Align::Left, Weight::Semibold);
            c.text_raw(at(x + 44.0, 28.0), "FPS", 12.0, TEXT2, Align::Left, Weight::Regular);
            x += 84.0;
            if let Some((text, on)) = &lim {
                let cw = lim_w - 12.0;
                let chip = rect(x - 4.0, 9.0, cw, 22.0);
                c.round(chip, 11.0, if *on { ACCENT.alpha(0.18) } else { CARD2 });
                c.round_line(chip, 11.0, if *on { ACCENT } else { rgb(0x3a3f49) }, 1.0);
                c.circle(chip.x + 11.0, chip.y + 11.0, 3.5, if *on { ACCENT } else { TEXT2 });
                c.text_raw(rect(chip.x + 20.0, chip.y, cw - 26.0, chip.h), text, 12.0, if *on { ACCENT } else { TEXT2 }, Align::Left, Weight::Semibold);
                x += lim_w;
            }
            for t in &fx {
                let cw = tc.measure_fast(&crate::i18n::tr(t), 12.0, Weight::Semibold) + 20.0;
                let chip = rect(x - 4.0, 9.0, cw, 22.0);
                c.round(chip, 11.0, ACCENT.alpha(0.18));
                c.round_line(chip, 11.0, ACCENT, 1.0);
                c.text(chip, t, 12.0, ACCENT, Align::Center, Weight::Semibold);
                x += cw + 6.0;
            }
            c.line(x, 10.0, x, 30.0, rgb(0x3a3f49), 1.0);
            x += 12.0;
            strip(c, rect(x, 8.0, 120.0, 24.0), &s);
            x += 128.0;
            let ms_color = if s.spike { WARN } else { TEXT };
            c.text_raw(at(x, 60.0), &ms_text, 13.0, ms_color, Align::Left, Weight::Regular);
            x += 66.0;
            c.line(x, 10.0, x, 30.0, rgb(0x3a3f49), 1.0);
            x += 12.0;
            c.text(at(x, 50.0), "Latência", 12.0, TEXT2, Align::Left, Weight::Regular);
            c.text_raw(at(x + 54.0, 52.0), &lat_text, 14.0, WHITE, Align::Left, Weight::Semibold);
            x += 104.0;
            c.text_raw(at(x, 26.0), "CPU", 12.0, TEXT2, Align::Left, Weight::Regular);
            c.text_raw(at(x + 30.0, cpu_vw + 2.0), &cpu_v, 14.0, WHITE, Align::Left, Weight::Semibold);
            if let Some(t) = &cpu_t {
                c.text_raw(at(x + 30.0 + cpu_vw + 6.0, cpu_tw), t, 12.0, TEXT, Align::Left, Weight::Regular);
            }
            x += cpu_adv;
            c.text_raw(at(x, 26.0), "GPU", 12.0, TEXT2, Align::Left, Weight::Regular);
            c.text_raw(at(x + 30.0, gpu_vw + 2.0), &gpu_v, 14.0, WHITE, Align::Left, Weight::Semibold);
            if let Some(t) = &gpu_t {
                c.text_raw(at(x + 30.0 + gpu_vw + 6.0, gpu_tw), t, 12.0, TEXT, Align::Left, Weight::Regular);
            }
            x += gpu_adv;
            let hot = vram >= VRAM_NEAR;
            c.text_raw(at(x, 36.0), "VRAM", 12.0, if hot { WARN_RED } else { TEXT2 }, Align::Left, if hot { Weight::Semibold } else { Weight::Regular });
            x += 40.0;
            let bar = rect(x, 17.0, 64.0, 6.0);
            c.round(bar, 3.0, CARD2);
            c.round(rect(bar.x, bar.y, 64.0 * (vram / 100.0).min(1.0), 6.0), 3.0, if hot { WARN_RED } else { ACCENT });
            x += 70.0;
            c.text_raw(at(x, 34.0), &vram_used_text, 14.0, WHITE, Align::Left, Weight::Semibold);
            x += 32.0;
            c.text_raw(at(x, 50.0), &vram_tot_text, 12.0, TEXT2, Align::Left, Weight::Regular);
            x += 50.0;
            if let Some((used, of)) = &ram {
                c.line(x, 10.0, x, 30.0, rgb(0x3a3f49), 1.0);
                x += 12.0;
                c.text_raw(at(x, ram_lw + 2.0), "RAM", 12.0, TEXT2, Align::Left, Weight::Regular);
                x += ram_lw + 6.0;
                c.text_raw(at(x, ram_uw + 2.0), used, 14.0, WHITE, Align::Left, Weight::Semibold);
                x += ram_uw + 4.0;
                c.text_raw(at(x, ram_tw + 2.0), of, 12.0, TEXT2, Align::Left, Weight::Regular);
                x += ram_tw + 4.0;
            }
            if let Some(p) = &plan {
                c.line(x, 10.0, x, 30.0, rgb(0x3a3f49), 1.0);
                x += 12.0;
                c.text_raw(at(x, plan_w - 20.0), p, 12.0, ACCENT, Align::Left, Weight::Semibold);
            }
            if let Some(t) = &tag {
                c.text(rect(r.w - 110.0, 0.0, 98.0, r.h), t, 12.0, ACCENT, Align::Right, Weight::Regular);
            }
        });
        ensure_topmost(hwnd);
    }

    /// Tempo do registro que está gravando, com o limite quando há.
    fn rec_clock(&self) -> Option<String> {
        // Teste: `PRISMA_TEST_REC=1` desenha o aviso sem gravar nada.
        #[cfg(debug_assertions)]
        if std::env::var("PRISMA_TEST_REC").is_ok_and(|v| v == "1") && self.log.is_none() {
            return Some(format!("{} / {}", clock(83), clock(300)));
        }
        let l = self.log.as_ref()?;
        Some(l.limit.map_or(clock(l.seen), |v| format!("{} / {}", clock(l.seen), clock(v))))
    }

    /// Efeitos do Prisma na tela do jogo: (tipo, perfil, ms de GPU, ms do quadro; 0 usa o do medidor), lidos de
    /// quem desenha. Os ajustes do HDR são por jogo: o perfil dele leva o nome do jogo.
    fn effects(&self) -> Vec<(&'static str, String, f64, f64)> {
        let pid = self.session.pid;
        if pid == 0 {
            return Vec::new();
        }
        let shader = crate::shader::cost::read(pid).map(|(n, ms, f)| ("Shader", n, ms, f));
        let hdr = crate::sys::inject::HdrLive::connect(pid).and_then(|l| l.gpu_ms()).map(|ms| ("HDR", crate::pages::app_name(&self.session.exe).to_string(), ms, 0.0));
        shader.into_iter().chain(hdr).collect()
    }

    fn limit_tag(&self, cfg: &Config) -> Option<String> {
        let g = entry(cfg, &self.session.exe)?;
        (g.limit_mode == 1 && !g.measured).then(|| format!("Medindo {} s", self.session.measured.len()))
    }

    fn lines(&self, cfg: &Config, snap: &monitor::Snapshot, hdr_light: Option<(bool, hdr::Light)>) -> Vec<Line> {
        let s = &self.stats;
        let on = |bit: u32| cfg.meter_items & bit != 0;
        let found = self.found.lock().unwrap().clone();
        let game = entry(cfg, &self.session.exe);
        let mut out = Vec::new();
        let name = if self.session.exe.is_empty() { "Medidor".to_string() } else { crate::pages::app_name(&self.session.exe).to_string() };
        out.push(Line::Title(name));
        let shield = if self.session.exe.is_empty() {
            None
        } else if self.session.anti_cheat {
            Some("Anti-cheat detectado")
        } else {
            Some("Nenhum anti-cheat detectado")
        };
        let mode = if s.present_mode != PresentMode::Unknown {
            s.present_mode.label()
        } else if s.direct {
            "Flip direto"
        } else {
            "Composto pelo Windows"
        };
        let mut tags = shield.map(|s| crate::i18n::tr(s).into_owned()).unwrap_or_default();
        if on(ITEM_MODE) {
            if !tags.is_empty() {
                tags += " · ";
            }
            tags += &crate::i18n::tr(mode);
        }
        if !tags.is_empty() {
            out.push(Line::Note(tags, TEXT2));
        }
        if on(ITEM_MODE) && self.session.engine != crate::games::EngineKind::Unknown {
            out.push(Line::Pair("Engine".into(), crate::games::engine_label(self.session.engine, self.session.engine_ver, true), TEXT));
        }
        if on(ITEM_MODE) && s.iflip_drops > 0 {
            let msg = crate::i18n::tr("Quedas de Flip direto: {}").replace("{}", &s.iflip_drops.to_string());
            out.push(Line::Note(msg, WARN));
        }
        if let Some(time) = self.rec_clock() {
            out.push(Line::Rec(time));
        }
        if on(ITEM_FPS) {
            let split = self.multiplier().map(|m| {
                let real = s.fg_sim_fps.or(s.real_fps).unwrap_or(s.fps / m.max(1) as f32);
                format!("{real:.0} sim → {:.0} tela ({m}x)", s.fps)
            });
            out.push(Line::Big(s.fps, self.multiplier().is_some(), split.unwrap_or_default()));
            let whole = |v: f32| if s.frames > 0 { format!("{v:.0}") } else { "—".to_string() };
            out.push(Line::Three([("Média", whole(s.avg)), ("1% low", whole(s.low1)), ("0,1% low", whole(s.low01))]));
        }
        if on(ITEM_FRAME) {
            let text = if s.frames > 0 { format!("{} ms · variação {} ms", num(s.ms, 1), num(s.dev, 1)) } else { "Sem quadros agora".to_string() };
            out.push(Line::Pair("Frame time".into(), text, if s.spike { WARN } else { TEXT }));
            if s.frames > 0 && (s.cpu_busy_ms.is_some() || s.gpu_busy_ms.is_some()) {
                let cb = s.cpu_busy_ms.map_or("—".into(), |v| format!("{} ms", num(v, 1)));
                let gb = s.gpu_busy_ms.map_or("—".into(), |v| format!("{} ms", num(v, 1)));
                let b_col = match s.bottleneck {
                    Bottleneck::CpuBound | Bottleneck::GpuBound => WARN,
                    Bottleneck::Limited => ACCENT,
                    _ => TEXT,
                };
                out.push(Line::Pair(
                    "CPU / GPU Busy".into(),
                    format!("{cb} / {gb} · {}", crate::i18n::tr(s.bottleneck.label())),
                    b_col,
                ));
            }
            if let Some(ae) = s.anim_error_ms.filter(|_| s.frames > 0) {
                out.push(Line::Pair("Erro animação".into(), format!("{} ms", num(ae, 2)), if ae >= 3.0 { WARN } else { TEXT }));
            }
            if let Some(dms) = s.display_ms.filter(|&d| s.frames > 0 && ((d - s.ms).abs() > 1.0 || self.multiplier().is_some())) {
                let ddev = s.display_dev.unwrap_or(0.0);
                out.push(Line::Pair("Na tela".into(), format!("{} ms · ±{} ms", num(dms, 1), num(ddev, 1)), TEXT));
            }
            if s.frames > 0 && s.spikes_1m > 0 {
                let st = format!("{}% ({})", num(s.stutter_pct, 1), s.spikes_1m);
                out.push(Line::Pair("Engasgos".into(), st, if s.stutter_pct >= 2.0 { WARN } else { TEXT }));
            }
            if !self.live_samples.is_empty() && (s.spikes_1m > 0 || s.iflip_drops > 0) {
                let ctx = stutter::Context {
                    engine: self.session.engine,
                    has_reflex: found.reflex,
                    has_limit: self.limiter.as_ref().and_then(|l| l.limit()).is_some() || self.session.opened.is_some(),
                };
                let slice: Vec<stutter::SecondSample> = self.live_samples.iter().copied().collect();
                if let Some((cause, _, offender)) = stutter::live_cause_detail(&slice, ctx) {
                    let lbl = if !offender.is_empty() {
                        format!("{} ({offender})", crate::i18n::tr(cause.short_title()))
                    } else {
                        crate::i18n::tr(cause.short_title()).into_owned()
                    };
                    out.push(Line::Pair("Radar".into(), lbl, WARN));
                }
            }
            out.push(Line::Strip);
        }
        if on(ITEM_LATENCY) {
            let text = match (s.latency, s.display_latency_ms) {
                (Some(pcl), Some(dl)) => format!("{} ms · tela {} ms", num(pcl, 1), num(dl, 1)),
                (Some(pcl), None) => format!("{pcl:.0} ms"),
                (None, Some(dl)) => format!("{} ms (tela)", num(dl, 1)),
                (None, None) => "Aguardando flips / Reflex".to_string(),
            };
            out.push(Line::Pair("Latência do PC".into(), text, TEXT));
        }
        // Os botões ficam sempre à vista. Enquanto um clique está em curso no completo recém-ativado
        // (`HOLD_LAYOUT`), mantém as seções de antes para não deslocar os alvos antes do `WM_LBUTTONUP`.
        let open = self.interacting() && !HOLD_LAYOUT.load(Relaxed);
        let playing = !self.session.exe.is_empty();
        if on(ITEM_LIMIT) || open || self.limit_write.is_some() {
            out.push(Line::Head("Limitador".into()));
            if playing {
                out.push(Line::Choice(
                    "Modo".into(),
                    Row::Mode,
                    ["Automático", "Manual", "Dinâmico", "Desligado"].iter().map(|s| s.to_string()).collect(),
                    [3, 0, 1, 2][game.map_or(0, |g| g.limit_mode.min(3)) as usize],
                ));
                out.push(Line::Stepper("Limite".into(), Row::Fps, game.map_or(0, |g| g.limit_fps), self.typing.clone()));
                out.push(Line::Choice("Limitando".into(), Row::Real, vec!["FPS real".into(), "Com geração".into()], !game.map_or(true, |g| g.limit_real) as usize));
                out.push(Line::Choice("Método".into(), Row::Method, vec!["Injeção".into(), "Driver".into()], !game.map_or(true, uses_injection) as usize));
                if let Some(g) = game.filter(|g| g.limit_mode != 0) {
                    let now = if let Some(l) = self.limiter.as_ref().filter(|l| l.status == Status::Ready) {
                        let fps_s = match l.limit_milli() {
                            Some(m) => format_fps_milli(m),
                            None => {
                                let v = if g.limit_mode == 3 && self.dyn_cap.current() > 0 { self.dyn_cap.current() } else { g.limit_fps };
                                v.to_string()
                            }
                        };
                        let tag = match l.active_pace_mode().checked_sub(1) {
                            Some(inject::PACE_ASYNC) => "Async",
                            Some(inject::PACE_FRONT) => "Front-Edge",
                            Some(inject::PACE_REFLEX) => "Reflex",
                            Some(inject::PACE_LATENT) => "Latent Sync",
                            Some(inject::PACE_PREDICTIVE) => "Preditivo",
                            _ => "injeção",
                        };
                        let jitter = l.pace_jitter_us();
                        if jitter > 0 {
                            format!("{fps_s} FPS · {tag} · ±{jitter} µs")
                        } else {
                            format!("{fps_s} FPS · {tag}")
                        }
                    } else if uses_injection(g) {
                        "Injeção, aguardando".to_string()
                    } else {
                        self.session.opened.map_or("Sem limite".to_string(), |v| format!("{v} FPS"))
                    };
                    out.push(Line::Pair("Ativo agora".into(), now, TEXT));
                }
                if self.limiter.as_ref().is_some_and(|l| l.swap_upgraded()) {
                    out.push(Line::Pair("Swapchain".into(), "Flip + Tearing".into(), ACCENT));
                }
            } else {
                out.push(Line::Pair("Modo".into(), "Desligado".to_string(), TEXT));
            }
            if let Some(note) = self.fg_guard_note.or(self.session.inject_note) {
                out.push(Line::Note(note.to_string(), WARN));
            }
            if game.is_some_and(|g| g.limit_mode == 1 && !g.measured) {
                let cur = self.session.measured.len();
                let max_s = AUTO_WARMUP_SECS + AUTO_MAX_SECS;
                out.push(Line::Note(format!("Convergência auto: {cur} s / ~{max_s} s."), TEXT2));
            }
            if game.is_some_and(|g| g.limit_mode == 3) {
                if is_quiet_game(&self.session.exe) {
                    let eff = self.dyn_cap.efficiency_fps_per_w().map_or("—".into(), |v| format!("{} FPS/W", num(v, 2)));
                    out.push(Line::Pair("Silêncio W/FPS".into(), format!("{eff} · {}", crate::i18n::tr(self.dyn_cap.reason())), OK));
                } else {
                    out.push(Line::Pair("DynamicCap".into(), crate::i18n::tr(self.dyn_cap.reason()).into_owned(), TEXT2));
                }
            }
            if playing && !game.is_some_and(uses_injection) && game.and_then(|g| driver_limit(g, 1)) != self.session.opened {
                out.push(Line::Note("O novo limite vale ao reabrir o jogo.".into(), ACCENT));
            }
            let hint = if self.typing.is_some() {
                "Enter aplica. Esc cancela.".to_string()
            } else if open {
                "Setas, mouse ou números. Esc fecha.".to_string()
            } else if MOUSE.load(Relaxed) {
                format!("Clique para mudar. Teclado: {}", cfg.hk_meter_keys.label())
            } else {
                format!("Controles: {}", cfg.hk_meter_keys.label())
            };
            out.push(Line::Note(hint, TEXT2));
        }
        if on(ITEM_UPSCALE) || open {
            out.push(Line::Head("Upscaling".into()));
            if found.upscaler.is_empty() {
                out.push(Line::Note("Nenhum carregado".into(), TEXT2));
            } else {
                out.push(Line::Pair(found.upscaler.clone(), format!("{} · carregado", found.version), TEXT));
            }
            let dlss = found.upscaler == "DLSS" || game.is_some_and(|g| has_dlss(&g.path) == Some(true));
            if playing && dlss {
                let preset = game.map_or(0, |g| g.preset);
                out.push(Line::Choice("Perfil DLSS".into(), Row::Preset, ["Do jogo", "Recomendado", "K", "L", "M"].iter().map(|s| s.to_string()).collect(), preset as usize));
                if preset != self.session.opened_preset {
                    out.push(Line::Note("O novo perfil vale ao reabrir o jogo.".into(), ACCENT));
                }
            }
        }
        if on(ITEM_GEN) {
            let state = match (self.multiplier(), found.frame_gen.is_empty()) {
                (Some(m), _) => format!("Ligada · {m}x"),
                (None, false) => format!("{} carregado", found.frame_gen),
                _ => "Não detectada".to_string(),
            };
            out.push(Line::Pair("Geração de quadros".into(), state, TEXT));
        }
        if on(ITEM_REFLEX) {
            let ll = if self.limiter.as_ref().is_some_and(|l| l.reflex_active()) {
                if !found.low_latency_vendor.is_empty() {
                    format!("{} · ativo", found.low_latency_vendor)
                } else {
                    "Baixa latência ativa".to_string()
                }
            } else if !found.low_latency_vendor.is_empty() {
                format!("{} (no jogo)", found.low_latency_vendor)
            } else if found.reflex {
                "Integrado no jogo".to_string()
            } else {
                "Não detectado".to_string()
            };
            out.push(Line::Pair("Baixa latência".into(), ll, TEXT));
        }
        if on(ITEM_HDR) {
            out.push(Line::Head("HDR".into()));
            match hdr_light {
                Some((true, l)) => {
                    out.push(Line::Pair("Tela".into(), "HDR ligado".into(), ACCENT));
                    out.push(Line::Pair("Pico informado".into(), format!("{:.0} nits", l.peak), TEXT));
                    out.push(Line::Pair("Tela cheia".into(), format!("{:.0} nits", l.full), TEXT));
                    out.push(Line::Pair("Preto".into(), format!("{} nits", num(l.black, 3)), TEXT));
                    out.push(Line::Note(format!("Sugestão no jogo: pico {:.0} nits · branco 200 nits", l.peak), TEXT2));
                }
                _ => out.push(Line::Pair("Tela".into(), "HDR desligado".into(), TEXT)),
            }
        }
        if playing {
            // Shader e HDR do Prisma: botões dos menus no jogo e o custo de cada efeito ligado.
            out.push(Line::Head("Shader e HDR do Prisma".into()));
            out.push(Line::Buttons(vec!["Menu do shader".into(), "Menu do HDR".into()], Row::Open));
            for (kind, name, ms, frame) in self.effects() {
                let frame = if frame > 0.0 { frame } else { s.ms as f64 };
                let cost = match (ms > 0.0, prisma_shader::gpu_share(ms, frame)) {
                    (false, _) => "sem medida".to_string(),
                    (true, Some(pct)) => format!("{} ms · {}% da GPU", num(ms as f32, 2), num(pct as f32, 1)),
                    (true, None) => format!("{} ms", num(ms as f32, 2)),
                };
                out.push(Line::Pair(format!("{kind} · {name}"), cost, TEXT));
            }
        }
        if on(ITEM_POWER) || open {
            let at = self.plans.iter().position(|p| p.0.eq_ignore_ascii_case(&self.plan_active));
            let name = at.map_or("—".to_string(), |i| self.plans[i].1.clone());
            let list = if self.plans_open && (open || MOUSE.load(Relaxed)) { self.plans.iter().map(|p| p.1.clone()).collect() } else { Vec::new() };
            out.push(Line::Drop("Plano de energia".into(), Row::Power, name, list, at));
        }
        if on(ITEM_LOG) || self.log.is_some() {
            out.push(Line::Head("Registro de dados".into()));
            match &self.log {
                Some(l) => {
                    let time = l.limit.map_or(clock(l.seen), |v| format!("{} / {}", clock(l.seen), clock(v)));
                    out.push(Line::Pair("Gravando".into(), time, ACCENT));
                }
                None => {
                    let time = if cfg.meter_log_min == 0 { "Sem limite".to_string() } else { format!("{} min", cfg.meter_log_min) };
                    out.push(Line::Pair("Duração".into(), time, TEXT));
                }
            }
            out.push(Line::Note(format!("Ligar e desligar: {}", cfg.hk_log.label()), TEXT2));
        }
        if on(ITEM_CPU) {
            out.push(Line::Usage("CPU", snap.cpu));
            out.push(Line::Pair("Frequência".into(), format!("{} GHz", num(snap.ghz, 2)), TEXT));
            match snap.cpu_temp {
                Some(t) => out.push(Line::Pair("Temperatura".into(), format!("{t:.0} °C"), TEXT)),
                // Sem o PawnIO não há temperatura: o caminho para instalar fica na aba Medidor.
                None if !crate::sys::cputemp::OPEN.load(Relaxed) => out.push(Line::Pair("Temperatura".into(), crate::i18n::tr("Precisa do PawnIO").into_owned(), TEXT2)),
                None => {}
            }
            out.push(Line::Cores(snap.threads.clone()));
        }
        if on(ITEM_GPU) {
            let g = &snap.gpu;
            out.push(Line::Usage("GPU", g.util as f32));
            out.push(Line::Pair("Núcleo".into(), format!("{} MHz · {} °C · {:.0} W", g.mhz, g.temp, g.watts), TEXT));
            out.push(Line::Pair("Memória".into(), format!("{} MHz · ventoinha {}%", g.mem_mhz, g.fan), TEXT));
        }
        if on(ITEM_MEM) {
            out.push(Line::Bar("VRAM".into(), format!("{} / {:.0} GB", num(gb(snap.gpu.used), 1), gb(snap.gpu.total)), snap.vram_pct()));
            out.push(Line::Bar("RAM".into(), format!("{} / {:.0} GB", num(gb(snap.ram_used), 1), gb(snap.ram_total)), snap.ram_pct()));
        }
        if on(ITEM_IO) {
            let group = snap.groups.iter().find(|g| g.exe.eq_ignore_ascii_case(&self.session.exe));
            let mb = |v: u64| num(v as f32 / (1 << 20) as f32, 1);
            out.push(Line::Pair("Disco".into(), format!("{} MB/s", mb(group.map_or(0, |g| g.disk))), TEXT));
            out.push(Line::Pair("Rede".into(), format!("{} MB/s", mb(group.map_or(0, |g| g.net))), TEXT));
        }
        if on(ITEM_TIME) {
            if let Some(t) = self.session.started {
                out.push(Line::Pair("Tempo de jogo".into(), format!("{} min", t.elapsed().as_secs() / 60), TEXT));
            }
        }
        out
    }

    fn draw_full(&mut self, cfg: &Config, snap: &monitor::Snapshot, hdr_light: Option<(bool, hdr::Light)>) {
        let lines = self.lines(cfg, snap, hdr_light);
        let s = self.stats.clone();
        let mon = focus_monitor();
        let hwnd = self.full.hwnd;
        let scale = unsafe { GetDpiForWindow(hwnd) } as f32 / 96.0;
        let room = (mon.bottom - mon.top) as f32 / scale - 48.0;
        self.rows = lines.iter().filter_map(Line::row).collect();
        self.chosen = lines.iter().filter_map(Line::chosen).collect();
        let inner: f32 = lines.iter().map(Line::height).sum::<f32>() + 28.0;
        let two = inner > room;
        let (w, h) = if two { (FULL_W * 2.0 + 12.0, (inner / 2.0 + 60.0).min(room)) } else { (FULL_W, inner) };
        self.full_w = w;
        let x = if cfg.meter_pos_full == 1 { mon.left + (EDGE * scale) as i32 } else { mon.right - ((w + EDGE) * scale) as i32 };
        let y = mon.top + (EDGE * scale) as i32;
        let alpha = if self.interacting() { 0.97 } else { cfg.meter_op_full as f32 / 100.0 };
        let mut hits = Vec::new();
        let (focus, hover) = (self.interacting().then(|| self.rows.get(self.row).copied()).flatten(), self.hover);
        let mut h_vis = VisualHasher::new();
        h_vis.u32(cfg.meter_op_full);
        h_vis.bool(self.interacting());
        h_vis.usize(self.row);
        h_vis.bool(hover.is_some());
        if let Some((hr, hi)) = hover {
            h_vis.u8(hr as u8);
            h_vis.usize(hi);
        }
        h_vis.bool(s.spike);
        h_vis.u32(s.fg_mult.unwrap_or(0));
        h_vis.usize(lines.len());
        for l in &lines {
            l.hash_into(&mut h_vis);
        }
        h_vis.usize(s.strip.len());
        for &v in &s.strip {
            h_vis.i32((v * 10.0).round() as i32);
        }
        h_vis.usize(s.sim_strip.len());
        for &v in &s.sim_strip {
            h_vis.i32((v * 10.0).round() as i32);
        }
        let state_hash = h_vis.finish();
        let tc = &mut self.text_cache;
        let redrew = self.full.paint_if_dirty(x, y, w, h, state_hash, |c, r| {
            c.round(r, 14.0, rgb(0x17191d).alpha(alpha));
            c.round_line(r, 14.0, rgb(0x5a6170).alpha(0.55), 1.0);
            let (mut cx, mut cy) = (16.0, 14.0);
            let width = FULL_W - 32.0;
            for l in &lines {
                if cy + l.height() > r.h - 12.0 && two && cx < FULL_W {
                    cx = FULL_W + 12.0;
                    cy = 14.0;
                }
                l.draw(c, tc, cx, cy, width, &s);
                l.controls(c, cx, cy, width, focus, hover, &mut hits);
                cy += l.height();
            }
        });
        if redrew {
            self.hits = hits;
        }
        ensure_topmost(hwnd);
    }
}

/// Puxa o painel completo para o foco sem perder o topo sobre jogos e solta cursor preso (`ClipCursor`).
unsafe fn activate_topmost(h: HWND) {
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    let fg = GetForegroundWindow();
    let fg_thread = GetWindowThreadProcessId(fg, None);
    let me = GetCurrentThreadId();
    let hung = !fg.is_invalid() && IsHungAppWindow(fg).as_bool();
    let attached = !hung && fg_thread != 0 && fg_thread != me && AttachThreadInput(me, fg_thread, true).as_bool();
    let _ = SetWindowPos(h, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW);
    let _ = BringWindowToTop(h);
    let _ = SetForegroundWindow(h);
    let _ = SetFocus(Some(h));
    let _ = ClipCursor(None);
    if attached {
        let _ = AttachThreadInput(me, fg_thread, false);
    }
}

/// Devolve o foco à janela de trás quando o completo fecha os controles ainda em primeiro plano.
unsafe fn restore_focus(back: HWND, own: HWND) {
    if !back.is_invalid() && back != own && IsWindow(Some(back)).as_bool() && GetForegroundWindow() == own {
        let _ = SetForegroundWindow(back);
    }
}

/// Listra de tempo de quadro: calma quando igual, laranja quando trava.
/// Quando Frame Generation está ativo, desenha dupla camada: simulação base (violeta) + exibição (ciano).
fn strip(c: &Canvas, r: Rect, s: &Stats) {
    let mid = r.y + r.h / 2.0;
    c.line(r.x, mid, r.right(), mid, rgb(0x4a5160), 1.0);
    if s.strip.len() < 2 || s.ms <= 0.0 {
        return;
    }
    // Camada de simulação base (Frame Generation) por baixo da linha exibida
    if s.fg_mult.is_some() && s.sim_strip.len() >= 2 {
        let sim_mean = s.sim_strip.iter().sum::<f32>() / s.sim_strip.len() as f32;
        if sim_mean > 0.0 {
            let sstep = r.w / (s.sim_strip.len() - 1) as f32;
            let sy = |v: f32| {
                let d = v - sim_mean;
                (mid - d.signum() * (d.abs() - STRIP_QUIET).max(0.0) / STRIP_RANGE * r.h / 2.0).clamp(r.y, r.bottom())
            };
            let scol = VIOLET.alpha(0.65);
            for (i, pair) in s.sim_strip.windows(2).enumerate() {
                let x = r.x + i as f32 * sstep;
                c.line(x, sy(pair[0]), x + sstep, sy(pair[1]), scol, 1.2);
            }
        }
    }
    let color = if s.spike { WARN } else { ACCENT };
    let step = r.w / (s.strip.len() - 1) as f32;
    let y = |v: f32| {
        let d = v - s.ms;
        (mid - d.signum() * (d.abs() - STRIP_QUIET).max(0.0) / STRIP_RANGE * r.h / 2.0).clamp(r.y, r.bottom())
    };
    for (i, pair) in s.strip.windows(2).enumerate() {
        let x = r.x + i as f32 * step;
        c.line(x, y(pair[0]), x + step, y(pair[1]), color, 1.5);
    }
}

enum Line {
    Title(String),
    Note(String, Color),
    Head(String),
    Pair(String, String, Color),
    Big(f32, bool, String),
    Three([(&'static str, String); 3]),
    Strip,
    Cores(Vec<f32>),
    Bar(String, String, f32),
    Choice(String, Row, Vec<String>, usize),
    Stepper(String, Row, u32, Option<String>),
    /// Nome, o valor atual num campo que abre a lista, e a lista aberta (vazia quando fechada).
    Drop(String, Row, String, Vec<String>, Option<usize>),
    /// Uso da CPU ou da GPU, em número grande para ler de longe.
    Usage(&'static str, f32),
    /// O registro de dados está gravando, com o tempo.
    Rec(String),
    /// Botões lado a lado, sem estado: o clique devolve a linha e a posição.
    Buttons(Vec<String>, Row),
}

fn pack_choice_rows(widths: &[f32], max_w: f32) -> Vec<Vec<usize>> {
    let n = widths.len();
    if n == 0 {
        return Vec::new();
    }
    let gap = 4.0;
    let row_w = |s: &[f32]| s.iter().sum::<f32>() + gap * (s.len().saturating_sub(1) as f32);
    if row_w(widths) <= max_w {
        return vec![(0..n).collect()];
    }
    let mid = n.div_ceil(2);
    if row_w(&widths[..mid]) <= max_w && row_w(&widths[mid..]) <= max_w {
        return vec![(0..mid).collect(), (mid..n).collect()];
    }
    let mut rows = Vec::new();
    let mut cur = Vec::new();
    let mut cur_w = 0.0;
    for (i, &w) in widths.iter().enumerate() {
        let need = if cur.is_empty() { w } else { gap + w };
        if !cur.is_empty() && cur_w + need > max_w {
            rows.push(std::mem::take(&mut cur));
            cur_w = 0.0;
        }
        cur_w += if cur.is_empty() { w } else { gap + w };
        cur.push(i);
    }
    if !cur.is_empty() {
        rows.push(cur);
    }
    rows
}

fn choice_layout(options: &[String], max_w: f32) -> (Vec<f32>, Vec<Vec<usize>>) {
    let sizes: Vec<f32> = options.iter().map(|o| measure(o, 12.0, Weight::Semibold, None).0 + 16.0).collect();
    let rows = pack_choice_rows(&sizes, max_w);
    (sizes, rows)
}

impl Line {
    fn height(&self) -> f32 {
        match self {
            Line::Title(_) => 26.0,
            Line::Note(..) => 20.0,
            Line::Head(_) => 30.0,
            Line::Pair(..) => 22.0,
            Line::Big(..) => 62.0,
            Line::Three(_) => 40.0,
            Line::Strip => 46.0,
            Line::Cores(_) => 44.0,
            Line::Bar(..) => 34.0,
            Line::Choice(_, _, options, _) => {
                let (_, rows) = choice_layout(options, FULL_W - 32.0);
                24.0 + rows.len().max(1) as f32 * 30.0
            }
            Line::Drop(_, _, _, list, _) => 54.0 + list.len() as f32 * 28.0,
            Line::Stepper(..) => 36.0,
            Line::Usage(..) => 48.0,
            Line::Rec(_) => 34.0,
            Line::Buttons(..) => 34.0,
        }
    }

    fn row(&self) -> Option<Row> {
        match self {
            Line::Choice(_, row, ..) | Line::Stepper(_, row, ..) | Line::Drop(_, row, ..) | Line::Buttons(_, row) => Some(*row),
            _ => None,
        }
    }

    fn chosen(&self) -> Option<(Row, usize)> {
        match self {
            Line::Choice(_, row, _, selected) => Some((*row, *selected)),
            _ => None,
        }
    }

    /// Botões da linha. Cada um guarda onde está, para o clique achar a opção.
    fn controls(&self, c: &Canvas, x: f32, y: f32, w: f32, focus: Option<Row>, hover: Option<(Row, usize)>, hits: &mut Vec<(Rect, Row, usize)>) {
        let chip = |c: &Canvas, r: Rect, text: &str, on: bool, row: Row, i: usize, hits: &mut Vec<(Rect, Row, usize)>| {
            // Os botões dos menus não têm rótulo: a linha em foco acende os dois.
            let hot = hover == Some((row, i)) || (row == Row::Open && focus == Some(row));
            c.round(r, 6.0, if on { ACCENT } else if hot { CARD2 } else { rgb(0x1b1d22) });
            if !on {
                c.round_line(r, 6.0, rgb(0x5a6170), 1.0);
            }
            c.text(r, text, 12.0, if on { rgb(0x10202c) } else { TEXT }, Align::Center, if on { Weight::Semibold } else { Weight::Regular });
            hits.push((r, row, i));
        };
        match self {
            Line::Buttons(names, row) => {
                let bw = (w - 4.0 * (names.len() - 1) as f32) / names.len() as f32;
                for (i, n) in names.iter().enumerate() {
                    chip(c, rect(x + i as f32 * (bw + 4.0), y + 2.0, bw, 26.0), n, false, *row, i, hits);
                }
            }
            Line::Choice(name, row, options, selected) => {
                c.text(rect(x, y, w, 20.0), name, 12.0, if focus == Some(*row) { ACCENT } else { TEXT2 }, Align::Left, Weight::Regular);
                let (sizes, rows) = choice_layout(options, w);
                for (ri, idxs) in rows.iter().enumerate() {
                    let sum: f32 = idxs.iter().map(|&i| sizes[i]).sum();
                    let gaps = 4.0 * idxs.len().saturating_sub(1) as f32;
                    let extra = (w - sum - gaps).max(0.0) / idxs.len().max(1) as f32;
                    let mut cx = x;
                    let ry = y + 21.0 + ri as f32 * 30.0;
                    for &i in idxs {
                        let cw = (sizes[i] + extra).min(w - (cx - x)).max(1.0);
                        let r = rect(cx, ry, cw, 26.0);
                        chip(c, r, &options[i], i == *selected, *row, i, hits);
                        cx = r.right() + 4.0;
                    }
                }
            }
            Line::Drop(name, row, value, list, at) => {
                c.text(rect(x, y, w, 20.0), name, 12.0, if focus == Some(*row) { ACCENT } else { TEXT2 }, Align::Left, Weight::Regular);
                let field = rect(x, y + 21.0, w, 26.0);
                let hot = hover == Some((*row, PLAN_LIST)) || !list.is_empty();
                c.round(field, 6.0, if hot { CARD2 } else { rgb(0x1b1d22) });
                c.round_line(field, 6.0, if hot { ACCENT } else { rgb(0x3a3f49) }, 1.0);
                c.text_raw(rect(field.x + 10.0, field.y, field.w - 34.0, field.h), value, 12.0, WHITE, Align::Left, Weight::Semibold);
                c.text(rect(field.right() - 26.0, field.y, 18.0, field.h), if list.is_empty() { "▾" } else { "▴" }, 12.0, TEXT2, Align::Center, Weight::Regular);
                hits.push((field, *row, PLAN_LIST));
                for (i, item) in list.iter().enumerate() {
                    let r = rect(x, field.bottom() + 2.0 + i as f32 * 28.0, w, 26.0);
                    let on = *at == Some(i);
                    let hot = hover == Some((*row, i));
                    c.round(r, 6.0, if on { ACCENT } else if hot { CARD2 } else { rgb(0x1b1d22) });
                    c.text_raw(rect(r.x + 10.0, r.y, r.w - 20.0, r.h), item, 12.0, if on { rgb(0x10202c) } else { TEXT }, Align::Left, if on { Weight::Semibold } else { Weight::Regular });
                    hits.push((r, *row, i));
                }
            }
            Line::Stepper(name, row, value, typing) => {
                c.text(rect(x, y + 3.0, w * 0.4, 24.0), name, 12.0, if focus == Some(*row) { ACCENT } else { TEXT2 }, Align::Left, Weight::Regular);
                let right = x + w;
                chip(c, rect(right - 148.0, y + 3.0, 34.0, 26.0), "−", false, *row, 0, hits);
                let field = rect(right - 110.0, y + 3.0, 72.0, 26.0);
                let shown = match typing {
                    Some(t) => format!("{t}|"),
                    None if *value > 0 => value.to_string(),
                    None => "—".to_string(),
                };
                let hot = typing.is_some() || hover == Some((*row, TYPE_LIMIT));
                c.round(field, 6.0, rgb(0x1b1d22));
                c.round_line(field, 6.0, if hot { ACCENT } else { rgb(0x3a3f49) }, 1.0);
                c.text(field, &shown, 15.0, if typing.is_some() { ACCENT } else { WHITE }, Align::Center, Weight::Semibold);
                hits.push((field, *row, TYPE_LIMIT));
                chip(c, rect(right - 34.0, y + 3.0, 34.0, 26.0), "+", false, *row, 1, hits);
            }
            _ => {}
        }
    }

    fn hash_into(&self, h: &mut VisualHasher) {
        let hash_col = |h: &mut VisualHasher, c: &Color| {
            h.f32(c.r);
            h.f32(c.g);
            h.f32(c.b);
            h.f32(c.a);
        };
        match self {
            Line::Title(t) => { h.u8(1); h.str(t); }
            Line::Note(t, c) => { h.u8(2); h.str(t); hash_col(h, c); }
            Line::Head(t) => { h.u8(3); h.str(t); }
            Line::Pair(a, b, c) => { h.u8(4); h.str(a); h.str(b); hash_col(h, c); }
            Line::Big(fps, gen, split) => { h.u8(5); h.i32(fps.round() as i32); h.bool(*gen); h.str(split); }
            Line::Three(items) => {
                h.u8(6);
                for (n, v) in items {
                    h.str(n);
                    h.str(v);
                }
            }
            Line::Strip => h.u8(7),
            Line::Cores(v) => {
                h.u8(8);
                h.usize(v.len());
                for &x in v {
                    h.u8((x.clamp(0.0, 100.0) * 0.5).round() as u8);
                }
            }
            Line::Bar(n, v, p) => { h.u8(9); h.str(n); h.str(v); h.u32((p * 2.0).round() as u32); }
            Line::Choice(n, r, opts, sel) => {
                h.u8(10);
                h.str(n);
                h.u8(*r as u8);
                h.usize(*sel);
                for o in opts { h.str(o); }
            }
            Line::Stepper(n, r, val, typ) => {
                h.u8(11);
                h.str(n);
                h.u8(*r as u8);
                h.u32(*val);
                h.bool(typ.is_some());
                if let Some(t) = typ { h.str(t); }
            }
            Line::Drop(n, r, v, list, at) => {
                h.u8(12);
                h.str(n);
                h.u8(*r as u8);
                h.str(v);
                h.usize(list.len());
                h.usize(at.unwrap_or(usize::MAX));
            }
            Line::Usage(n, p) => { h.u8(13); h.str(n); h.i32(p.round() as i32); }
            Line::Rec(t) => { h.u8(14); h.str(t); }
            Line::Buttons(names, r) => {
                h.u8(15);
                h.u8(*r as u8);
                for n in names { h.str(n); }
            }
        }
    }

    fn draw(&self, c: &Canvas, tc: &mut OverlayTextCache, x: f32, y: f32, w: f32, s: &Stats) {
        match self {
            Line::Title(t) => c.text(rect(x, y, w, 24.0), t, 15.0, WHITE, Align::Left, Weight::Semibold),
            Line::Rec(time) => {
                let band = rect(x, y + 2.0, w, 26.0);
                c.round(band, 6.0, REC.alpha(0.18));
                c.round_line(band, 6.0, REC.alpha(0.7), 1.0);
                c.circle(band.x + 13.0, band.y + 13.0, 5.0, REC);
                let tw = tc.measure_fast(time, 12.0, Weight::Regular) + 12.0;
                c.text(rect(band.x + 24.0, band.y, band.w - 24.0 - tw, band.h), "Gravando registro de dados", 12.0, WHITE, Align::Left, Weight::Semibold);
                c.text_raw(rect(band.right() - tw, band.y, tw - 10.0, band.h), time, 12.0, TEXT, Align::Right, Weight::Regular);
            }
            Line::Note(t, color) => c.text(rect(x, y, w, 18.0), t, 12.0, *color, Align::Left, Weight::Regular),
            Line::Head(t) => {
                c.line(x, y + 6.0, x + w, y + 6.0, rgb(0x3a3f49), 1.0);
                c.text(rect(x, y + 8.0, w, 20.0), t, 13.0, WHITE, Align::Left, Weight::Semibold);
            }
            Line::Pair(a, b, color) => {
                c.text(rect(x, y, w * 0.42, 20.0), a, 12.0, TEXT2, Align::Left, Weight::Regular);
                c.text(rect(x + w * 0.42, y, w * 0.58, 20.0), b, 13.0, *color, Align::Right, Weight::Regular);
            }
            Line::Big(fps, generated, split) => {
                let mut tx = x;
                if *generated {
                    c.text_raw(rect(tx, y, 32.0, 56.0), "G", 44.0, ACCENT, Align::Left, Weight::Semibold);
                    tx += 36.0;
                }
                let shown = if *fps > 0.0 { format!("{fps:.0}") } else { "—".to_string() };
                c.text_raw(rect(tx, y, 110.0, 56.0), &shown, 44.0, WHITE, Align::Left, Weight::Semibold);
                c.text_raw(rect(tx + 104.0, y + 8.0, 40.0, 44.0), "FPS", 13.0, TEXT2, Align::Left, Weight::Regular);
                c.text(rect(tx + 140.0, y + 8.0, w - (tx - x) - 140.0, 44.0), split, 12.0, TEXT2, Align::Right, Weight::Regular);
            }
            Line::Three(items) => {
                for (i, (name, value)) in items.iter().enumerate() {
                    let cx = x + i as f32 * w / 3.0;
                    c.text(rect(cx, y, w / 3.0, 16.0), name, 12.0, TEXT2, Align::Left, Weight::Regular);
                    c.text_raw(rect(cx, y + 16.0, w / 3.0, 20.0), value, 15.0, WHITE, Align::Left, Weight::Semibold);
                }
            }
            Line::Strip => strip(c, rect(x, y + 2.0, w, 38.0), s),
            Line::Cores(list) => {
                let n = list.len().max(1) as f32;
                let bw = (w - (n - 1.0) * 2.0) / n;
                for (i, v) in list.iter().enumerate() {
                    let bx = x + i as f32 * (bw + 2.0);
                    c.round(rect(bx, y + 2.0, bw, 36.0), 2.0, CARD2);
                    let h = 36.0 * (v / 100.0).clamp(0.02, 1.0);
                    c.round(rect(bx, y + 38.0 - h, bw, h), 2.0, if *v >= 90.0 { WARN } else { ACCENT });
                }
            }
            Line::Choice(..) | Line::Stepper(..) | Line::Drop(..) | Line::Buttons(..) => {}
            Line::Usage(name, pct) => {
                c.line(x, y + 6.0, x + w, y + 6.0, rgb(0x3a3f49), 1.0);
                c.text_raw(rect(x, y + 10.0, w * 0.5, 36.0), name, 30.0, WHITE, Align::Left, Weight::Semibold);
                c.text_raw(rect(x + w * 0.5, y + 10.0, w * 0.5, 36.0), &format!("{pct:.0}%"), 30.0, WHITE, Align::Right, Weight::Semibold);
            }
            Line::Bar(name, value, pct) => {
                let hot = *pct >= VRAM_NEAR && name == "VRAM";
                c.text_raw(rect(x, y, w * 0.4, 18.0), name, 12.0, if hot { WARN_RED } else { TEXT2 }, Align::Left, if hot { Weight::Semibold } else { Weight::Regular });
                c.text_raw(rect(x + w * 0.4, y, w * 0.6, 18.0), value, 13.0, TEXT, Align::Right, Weight::Regular);
                let bar = rect(x, y + 21.0, w, 6.0);
                c.round(bar, 3.0, CARD2);
                c.round(rect(bar.x, bar.y, w * (pct / 100.0).min(1.0), 6.0), 3.0, if hot { WARN_RED } else { ACCENT });
            }
        }
    }
}

/// Teto inicial do automático, abaixo da taxa da tela.
pub fn first_limit(hz: f32) -> u32 {
    safe_cap(hz).max(30)
}

/// Só liga o HDR ao abrir o jogo se o usuário pediu, a aba HDR está ativa e o compartilhamento não o desligou.
fn should_enable_hdr(wanted: bool, page_on: bool, suppressed: bool) -> bool {
    wanted && page_on && !suppressed
}

#[cfg(test)]
mod tests {
    use super::anti_cheat_name;

    /// Monta `files` (pastas terminam em `/`) numa pasta temporária e devolve o caminho do `exe` dentro dela.
    fn tree(name: &str, files: &[&str], exe: &str) -> (std::path::PathBuf, String) {
        let root = std::env::temp_dir().join(format!("prisma-ac-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for f in files.iter().chain([&exe]) {
            let p = root.join(f);
            if f.ends_with('/') {
                std::fs::create_dir_all(&p).unwrap();
            } else {
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                std::fs::write(&p, b"").unwrap();
            }
        }
        let path = root.join(exe).to_string_lossy().into_owned();
        (root, path)
    }

    #[test]
    fn unreal_eac_at_game_root() {
        let (root, exe) = tree("eac", &["Jogo/EasyAntiCheat/", "Jogo/start_protected_game.exe"], "Jogo/Jogo/Binaries/Win64/Jogo-Win64-Shipping.exe");
        assert_eq!(anti_cheat_name(&exe), Some("Easy Anti-Cheat"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn battleye_at_game_root() {
        let (root, exe) = tree("be", &["Jogo/BattlEye/BEService_x64.exe"], "Jogo/Jogo/Binaries/Win64/Jogo.exe");
        assert_eq!(anti_cheat_name(&exe), Some("BattlEye"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn clean_game_and_library_root() {
        // O sinal acima de `steamapps\common` é de outro jogo: não conta.
        let (root, exe) = tree("lib", &["steamapps/EasyAntiCheat/", "steamapps/common/Outro/"], "steamapps/common/Limpo/Bin/Limpo.exe");
        assert_eq!(anti_cheat_name(&exe), None);
        let _ = std::fs::remove_dir_all(root);
        assert_eq!(anti_cheat_name(r"C:\Jogos\steamapps\common\Counter-Strike Global Offensive\cs2.exe"), Some("VAC"));
    }

    #[test]
    fn controls_hook_routes_meter_blocks_game_and_passes_hotkeys() {
        use super::{hook_action, HookAction};
        // Setas, Enter, Esc e números sem modificador vão para o medidor.
        for vk in [0x08u32, 0x0D, 0x1B, 0x25, 0x26, 0x27, 0x28, 0x30, 0x39, 0x60, 0x69] {
            assert_eq!(hook_action(vk, false), HookAction::Meter, "vk={vk:#x}");
        }
        // Teclas de jogo sem modificador (WASD, Espaço, Tab) ficam bloqueadas para não vazar ao jogo.
        for vk in [b'W' as u32, b'A' as u32, b'S' as u32, b'D' as u32, 0x20, 0x09] {
            assert_eq!(hook_action(vk, false), HookAction::Block, "vk={vk:#x}");
        }
        // Com modificador (atalho global Ctrl+Alt+2 etc.) ou teclas de modificador/PrintScreen, passam.
        assert_eq!(hook_action(0x32, true), HookAction::Pass);
        assert_eq!(hook_action(b'W' as u32, true), HookAction::Pass);
        for vk in [0x10u32, 0x11, 0x12, 0x2C, 0x5B, 0x5C, 0xA0, 0xA5] {
            assert_eq!(hook_action(vk, false), HookAction::Pass, "mod={vk:#x}");
        }
    }

    #[test]
    fn suppressed_share_hdr_blocks_meter_auto_enable() {
        assert!(super::should_enable_hdr(true, true, false));
        assert!(!super::should_enable_hdr(true, true, true));
        assert!(!super::should_enable_hdr(false, true, false));
        assert!(!super::should_enable_hdr(true, false, false));
    }

    #[test]
    fn dynamic_cap_hysteresis_and_oled_floor() {
        let mut dc = super::DynamicCap::default();
        let floor = super::dynamic_floor(116, 120.0);
        assert_eq!(floor, 60);
        // 2 segundos de GPU cheia não oscilam ainda (histerese de 3 s).
        assert_eq!(dc.step(98.0, 110.0, 116, floor), 116);
        assert_eq!(dc.step(97.0, 110.0, 116, floor), 116);
        // 3º segundo consecutivo desce 5% (~5 FPS) e entra em cooldown de 6 s.
        let lowered = dc.step(96.0, 110.0, 116, floor);
        assert!(lowered < 116 && lowered >= floor);
        for _ in 0..6 {
            assert_eq!(dc.step(99.0, 100.0, 116, floor), lowered);
        }
        // Zona morta 85%–94% mantém teto imóvel sem piscar OLED.
        for _ in 0..10 {
            assert_eq!(dc.step(90.0, lowered as f32, 116, floor), lowered);
        }
        // Folga sustentada <= 84% por 5 s sobe suavemente +3 FPS.
        for _ in 0..4 {
            assert_eq!(dc.step(75.0, lowered as f32, 116, floor), lowered);
        }
        assert_eq!(dc.step(75.0, lowered as f32, 116, floor), (lowered + 3).min(116));
    }

    #[test]
    fn fg_guard_delegates_to_reflex_or_pauses() {
        // Sem FG: preserva modo e alvo originais.
        assert_eq!(super::resolve_fg_guard(false, 116, super::inject::PACE_ASYNC, false, 1, true), (116, super::inject::PACE_ASYNC, None));
        // Com FG + NVIDIA: troca para Reflex com FPS real (116 / 2 = 58).
        let (fps, mode, note) = super::resolve_fg_guard(true, 116, super::inject::PACE_FRONT, false, 2, true);
        assert_eq!(fps, 58);
        assert_eq!(mode, super::inject::PACE_REFLEX);
        assert!(note.is_some());
        // Com FG sem NVIDIA: pausa injeção (0) para não brigar com interposer.
        let (fps2, _, note2) = super::resolve_fg_guard(true, 116, super::inject::PACE_ASYNC, false, 2, false);
        assert_eq!(fps2, 0);
        assert!(note2.is_some());
    }

    #[test]
    fn choice_rows_wraps_long_modes_into_balanced_rows() {
        // Cabe em 1 linha: mantém única linha.
        assert_eq!(super::pack_choice_rows(&[70.0, 60.0, 65.0, 45.0], 308.0), vec![vec![0, 1, 2, 3]]);
        // Estoura 308 px (ex.: RU/ES): quebra equilibradamente em 2x2 dentro da largura.
        assert_eq!(super::pack_choice_rows(&[102.0, 74.0, 100.0, 62.0], 308.0), vec![vec![0, 1], vec![2, 3]]);
        // Caso extremo (todas enormes): quebra linha a linha sem estourar.
        assert_eq!(super::pack_choice_rows(&[180.0, 180.0, 180.0], 308.0), vec![vec![0], vec![1], vec![2]]);
    }

    #[test]
    fn engine_opt_summary_formats_active_tweaks_and_dxvk() {
        use crate::sys::engine_opt::{DxvkInstall, GameOpt, UeOpts, UnityOpts};
        assert_eq!(super::engine_opt_summary(&GameOpt::default()), "—");
        let opt = GameOpt {
            launch_arg: "-dx12".into(),
            ue: UeOpts { pool_mb: 4096, allow_tearing: true, placebos_cleaned: true, ..Default::default() },
            unity: UnityOpts { gc_slice_ms: 3, gfx_jobs: 2, job_workers: 1 },
            dxvk: Some(DxvkInstall { variant: "gplasync".into(), version: "2.4".into(), dir: String::new(), arch: "x64".into(), files: vec![] }),
            ..Default::default()
        };
        let s = super::engine_opt_summary(&opt);
        assert!(s.contains("Engine.ini(pool=4096MB, tearing=1, placebos=clean)"));
        assert!(s.contains("boot.config(gc=3ms, gfx_jobs=2, workers=auto)"));
        assert!(s.contains("launch=-dx12"));
        assert!(s.contains("DXVK(gplasync 2.4 x64)"));
    }

    #[test]
    fn edid_vrr_parser_and_dynamic_cap_v2_multi_signal_and_quiet_mode() {
        // 1a. Monitor fixo 60/75 Hz com descritor 0xFD (50..75 Hz) NÃO pode ser marcado como VRR!
        let mut fixed_edid = vec![0u8; 128];
        fixed_edid[18] = 1;
        fixed_edid[19] = 4;
        fixed_edid[24] = 0x01;
        fixed_edid[54..58].copy_from_slice(&[0, 0, 0, 0xFD]);
        fixed_edid[59] = 50;
        fixed_edid[60] = 75;
        assert_eq!(super::parse_edid_vrr_range(&fixed_edid), None);
        assert_eq!(super::parse_edid_vrr_range_for(&fixed_edid, true, 60.0), None);

        // 1b. DisplayPort EDID 1.4 Continuous Frequency (0xFD): 40..144 Hz -> VRR reconhecido.
        let mut dp_edid = vec![0u8; 128];
        dp_edid[18] = 1;
        dp_edid[19] = 4;
        dp_edid[24] = 0x01;
        dp_edid[54..58].copy_from_slice(&[0, 0, 0, 0xFD]);
        dp_edid[58] = 0;
        dp_edid[59] = 40;
        dp_edid[60] = 144;
        assert_eq!(super::parse_edid_vrr_range_for(&dp_edid, false, 144.0), None);
        assert_eq!(super::parse_edid_vrr_range_for(&dp_edid, true, 144.0), Some((40.0, 144.0)));

        // 1c. HDMI 2.1 HF-VSDB com VRRmax == 0 usa `native_hz` da tela.
        let mut hdmi_edid = vec![0u8; 256];
        hdmi_edid[128] = 0x02; // CTA-861
        hdmi_edid[130] = 15; // end of DBC
        hdmi_edid[132] = (3 << 5) | 10; // tag=3 (VSDB), len=10
        hdmi_edid[133..136].copy_from_slice(&[0xD8, 0x5D, 0xC4]);
        hdmi_edid[141] = 40; // VRRmin=40, VRRmax_hi=0
        hdmi_edid[142] = 0; // VRRmax_lo=0 -> usar native_hz
        assert_eq!(super::parse_edid_vrr_range_for(&hdmi_edid, false, 120.0), Some((40.0, 120.0)));

        // Margem anti-LFC: 40 + 4 = 44 Hz
        assert_eq!(super::dynamic_floor_vrr(138, 144.0, Some(40.0)), 44);
        assert_eq!(super::dynamic_floor_vrr(116, 120.0, Some(48.0)), 60);

        // 2. DynamicCap 2.0: V-Sync/pacing com gpu_busy_ratio=1.0 mas gpu_util=45% NÃO derruba teto!
        let mut dv = super::DynamicCap::default();
        let sig_vsync = super::DynamicSignal {
            gpu_util: 45.0,
            gpu_busy_ratio: Some(1.0),
            curr_fps: 60.0,
            ceiling: 120,
            floor: 48,
            ..Default::default()
        };
        for _ in 0..10 {
            assert_eq!(dv.step_multi(sig_vsync), 120);
        }

        // 2b. DynamicCap 2.0: CPU single-thread saturation derruba teto mesmo com GPU folgada
        let mut dc = super::DynamicCap::default();
        let sig_cpu = super::DynamicSignal {
            gpu_util: 68.0,
            cpu_top_thread_pct: 96.0,
            curr_fps: 95.0,
            ceiling: 120,
            floor: 60,
            ..Default::default()
        };
        assert_eq!(dc.step_multi(sig_cpu), 120);
        assert_eq!(dc.step_multi(sig_cpu), 120);
        let after_cpu = dc.step_multi(sig_cpu);
        assert!(after_cpu < 120 && after_cpu >= 60);
        assert_eq!(dc.reason(), "CPU");

        // 3. DynamicCap 2.0 Modo Silêncio (W/FPS) desce suavemente sob carga >= 82% GPU
        let mut dq = super::DynamicCap::default();
        let sig_quiet = super::DynamicSignal {
            gpu_util: 88.0,
            curr_fps: 118.0,
            p1_fps: 96.0,
            power_watts: 280.0,
            ceiling: 120,
            floor: 60,
            quiet_mode: true,
            ..Default::default()
        };
        for _ in 0..3 {
            assert_eq!(dq.step_multi(sig_quiet), 120);
        }
        let quiet_cap = dq.step_multi(sig_quiet);
        assert!(quiet_cap < 120 && quiet_cap >= 60);
        assert_eq!(dq.reason(), "Silêncio W/FPS");
        assert!(dq.efficiency_fps_per_w().is_some());

        // 3b. Regressão Quiet Mode: a 80% GPU (zona morta 78..82%) NÃO pode cair no `Folga` e oscilar!
        let mut dq_flat = super::DynamicCap::default();
        dq_flat.cap = 100;
        let sig_quiet_80 = super::DynamicSignal {
            gpu_util: 80.0,
            curr_fps: 99.0,
            p1_fps: 92.0,
            power_watts: 220.0,
            ceiling: 120,
            floor: 60,
            quiet_mode: true,
            ..Default::default()
        };
        for _ in 0..20 {
            assert_eq!(dq_flat.step_multi(sig_quiet_80), 100, "Quiet Mode must stay flat at 80% GPU");
        }
    }

    #[test]
    fn statistical_auto_limiter_converges_fast_and_snaps_vrr_vs_fixed() {
        // 36 amostras (6 warmup + 30 estáveis em ~82 FPS) -> converge imediatamente aos 36 s!
        let mut samples = vec![40.0; 6]; // warmup com loading
        samples.extend((0..30).map(|i| 82.0 + (i % 3) as f32));
        // Em tela VRR 144 Hz: encaixa em ~82 FPS (<= safe_cap(144)=138)
        let vrr_cap = super::auto_limit_converged(&samples, 144.0, true, 138);
        assert_eq!(vrr_cap, Some(82));
        // Em tela fixa 120 Hz: divisor inteiro exato <= 82 é 60 FPS (120 / 2)!
        let fixed_cap = super::auto_limit_converged(&samples, 120.0, false, 120);
        assert_eq!(fixed_cap, Some(60));
        // Sustentado acima de safe_cap(144)=138 -> encaixa exatamente em safe_cap(144) = 138.
        let mut high = vec![60.0; 6];
        high.extend(vec![160.0; 30]);
        assert_eq!(super::auto_limit_converged(&high, 144.0, true, 144), Some(super::safe_cap(144.0)));
    }

    #[test]
    fn ab_comparator_computes_exact_deltas_and_mann_whitney_significance() {
        let a = super::AbRun {
            label: "Antes".into(),
            game: "Game".into(),
            duration_s: 60,
            frames: 5400,
            avg_fps: 90.0,
            p1_fps: 64.0,
            p01_fps: 48.0,
            avg_ms: 11.1,
            anim_error_ms: 2.8,
            display_latency_ms: 18.5,
            stutters: 9,
            stutter_pct: 2.1,
            avg_watts: 260.0,
            fps_per_watt: 90.0 / 260.0,
            sec_fps: (0..60).map(|i| 88.0 + (i % 5) as f32).collect(),
        };
        let b = super::AbRun {
            label: "Depois".into(),
            game: "Game".into(),
            duration_s: 60,
            frames: 6480,
            avg_fps: 108.0,
            p1_fps: 84.0,
            p01_fps: 72.0,
            avg_ms: 9.26,
            anim_error_ms: 1.1,
            display_latency_ms: 12.2,
            stutters: 1,
            stutter_pct: 0.2,
            avg_watts: 220.0,
            fps_per_watt: 108.0 / 220.0,
            sec_fps: (0..60).map(|i| 106.0 + (i % 5) as f32).collect(),
        };
        let cmp = super::compare_ab(&a, &b);
        assert!((cmp.avg_fps_delta - 18.0).abs() < 0.01);
        assert!((cmp.avg_fps_pct - 20.0).abs() < 0.1);
        assert!((cmp.p1_delta - 20.0).abs() < 0.01);
        assert_eq!(cmp.stutters_delta, -8);
        assert!(cmp.fps_per_watt_pct > 40.0);
        assert!(cmp.p_value < 0.01, "p={}", cmp.p_value);
        assert_eq!(cmp.confidence, super::AbConfidence::HighGain);

        // Duas execuções idênticas -> inconclusivo (p ≈ 1.0)
        let same = super::compare_ab(&a, &a);
        assert_eq!(same.confidence, super::AbConfidence::Inconclusive);
        assert!(same.p_value > 0.5);

        // Regressão AbCapture: usa snapshot isolado final do histograma (não média de janela crescente).
        let mut cap = super::AbCapture::new(1, "Game".into());
        for i in 0..5u32 {
            let st = crate::sys::frames::Stats {
                frames: (i as usize + 1) * 60,
                fps: 100.0,
                ms: 10.0,
                median_ms: 10.0,
                low1: 50.0 + i as f32 * 8.0,   // evolui 50 -> 82 na janela crescente
                low01: 40.0 + i as f32 * 7.0,  // evolui 40 -> 68
                stutter_pct: 0.4,
                spikes_1m: 2,
                worst: 12.0,
                ..Default::default()
            };
            cap.push_second(&st, 180.0);
        }
        let run = cap.finish().expect("5 valid seconds produce AbRun");
        assert!((run.p1_fps - 82.0).abs() < 0.01, "must use final window low1=82, got {}", run.p1_fps);
        assert!((run.p01_fps - 68.0).abs() < 0.01, "must use final window low01=68, got {}", run.p01_fps);
        assert_eq!(run.stutters, 2);
    }

    #[test]
    fn medidor_extra_ini_roundtrips_fractional_mfps_and_bg_eco_and_presets() {
        let mut s = super::ExtraStore::default();
        s.quiet_games.insert("eldenring.exe".into());
        s.fractional_milli.insert("cyberpunk2077.exe".into(), 119_880);
        s.fractional_milli.insert("eldenring.exe".into(), 59_940);
        s.bg_eco_fps.insert("cyberpunk2077.exe".into(), 30);
        let text = super::format_extra_ini(&s);
        assert!(text.contains("fractional_milli=cyberpunk2077.exe:119880,eldenring.exe:59940"));
        assert!(text.contains("bg_eco_fps=cyberpunk2077.exe:30"));
        let back = super::parse_extra_ini(&text);
        assert!(back.quiet_games.contains("eldenring.exe"));
        assert_eq!(back.fractional_milli.get("eldenring.exe"), Some(&59_940));
        assert_eq!(back.fractional_milli.get("cyberpunk2077.exe"), Some(&119_880));
        assert_eq!(back.bg_eco_fps.get("cyberpunk2077.exe"), Some(&30));

        // Presets fracionários exatos: VRR sweet-spot e divisores sub-harmônicos.
        assert_eq!(super::vrr_ideal_milli(144.0), 138_462);
        assert_eq!(super::vrr_ideal_milli(120.0), 116_129);
        assert_eq!(super::subharmonic_milli(119.88, 2), 59_940);
        assert_eq!(super::subharmonic_milli(119.88, 3), 39_960);
        assert_eq!(super::subharmonic_milli(144.0, 4), 36_000);

        // Resolução de limite fracionário: só aplica em Manual quando compatível com base_fps.
        assert_eq!(super::resolve_limit_milli(2, 60, Some(59_940)), 59_940);
        assert_eq!(super::resolve_limit_milli(2, 90, Some(59_940)), 90_000);
        assert_eq!(super::resolve_limit_milli(3, 60, Some(59_940)), 60_000);
        assert_eq!(super::resolve_limit_milli(0, 60, Some(59_940)), 0);
        assert_eq!(super::format_fps_milli(60_000), "60");
        assert!(super::format_fps_milli(59_940).ends_with("94"));
    }
}

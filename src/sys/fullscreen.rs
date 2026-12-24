//! Fullscreenizer: tira as bordas e põe a janela no monitor, mantendo a proporção (barras pretas atrás),
//! esticada ou em escala inteira. O mesmo atalho desfaz.
//! Também gerencia perfis estendidos por aplicativo (encaixe, monitor alvo, travamento seguro de cursor),
//! compensação de borda invisível DWM no Windows 11, descoberta de monitores e taxa de atualização (Hz)
//! com confirmação segura em 15 s e troca automática em jogos/bateria.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows::core::{w, BOOL, HSTRING};
use windows::Win32::Devices::Display::{
    DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QueryDisplayConfig,
    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
    DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_DEVICE_INFO_TYPE,
    DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_DEVICE_NAME,
    DISPLAYCONFIG_TARGET_DEVICE_NAME, QDC_ONLY_ACTIVE_PATHS,
};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::UI::Shell::{ITaskbarList2, TaskbarList};
use windows::Win32::UI::WindowsAndMessaging::*;

/// Como a imagem do jogo ocupa o monitor.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Fit {
    /// Mantém a proporção do jogo, com barras pretas nas sobras.
    #[default]
    Aspect,
    /// Cobre o monitor inteiro (o comportamento até a 1.10).
    Stretch,
    /// Maior múltiplo inteiro do tamanho do jogo que cabe: pixels iguais, mais barra.
    Integer,
}

impl Fit {
    pub const ALL: [Fit; 3] = [Fit::Aspect, Fit::Stretch, Fit::Integer];
    pub fn key(self) -> &'static str {
        match self {
            Fit::Aspect => "aspect",
            Fit::Stretch => "stretch",
            Fit::Integer => "integer",
        }
    }
    pub fn parse(s: &str) -> Self {
        Self::ALL.into_iter().find(|f| f.key() == s).unwrap_or_default()
    }
}

/// Retângulo da janela no monitor `mon` para um jogo de `w`×`h`, centralizado. Jogo maior que o monitor na
/// escala inteira cai para a proporção. Janela que aceita mudar de tamanho (`resizable`) desenha no tamanho novo
/// e cuida da proporção sozinha: na proporção, cobre o monitor em vez de ganhar barras.
pub fn fit_rect(mon: RECT, (w, h): (i32, i32), fit: Fit, resizable: bool) -> RECT {
    let (mw, mh) = (mon.right - mon.left, mon.bottom - mon.top);
    if fit == Fit::Stretch || (fit == Fit::Aspect && resizable) || w <= 0 || h <= 0 {
        return mon;
    }
    let k = (mw / w).min(mh / h);
    let (fw, fh) = if fit == Fit::Integer && k >= 1 {
        (w * k, h * k)
    } else if mw as i64 * h as i64 <= mh as i64 * w as i64 {
        (mw, (mw as i64 * h as i64 / w as i64) as i32)
    } else {
        ((mh as i64 * w as i64 / h as i64) as i32, mh)
    };
    let (x, y) = (mon.left + (mw - fw) / 2, mon.top + (mh - fh) / 2);
    RECT { left: x, top: y, right: x + fw, bottom: y + fh }
}

/// Compensa margens invisíveis do DWM do Windows 11 quando uma janela teimosa recusa perder o
/// `WS_THICKFRAME`: expande `target` exatamente pelos deltas entre `win_rect` (`GetWindowRect`)
/// e `ext_bounds` (`DWMWA_EXTENDED_FRAME_BOUNDS`) para que a área visível coincida pixel a pixel
/// com `target` sem frestas da área de trabalho.
pub fn compensate_dwm_frame(win_rect: RECT, ext_bounds: RECT, target: RECT) -> RECT {
    let dl = ext_bounds.left.saturating_sub(win_rect.left).max(0);
    let dt = ext_bounds.top.saturating_sub(win_rect.top).max(0);
    let dr = win_rect.right.saturating_sub(ext_bounds.right).max(0);
    let db = win_rect.bottom.saturating_sub(ext_bounds.bottom).max(0);
    const MAX_MARGIN: i32 = 64;
    if (dl == 0 && dt == 0 && dr == 0 && db == 0)
        || dl > MAX_MARGIN
        || dt > MAX_MARGIN
        || dr > MAX_MARGIN
        || db > MAX_MARGIN
    {
        return target;
    }
    RECT {
        left: target.left.saturating_sub(dl),
        top: target.top.saturating_sub(dt),
        right: target.right.saturating_add(dr),
        bottom: target.bottom.saturating_add(db),
    }
}

/// Configurações estendidas por aplicativo (lado a lado com `config.ini` em `fullscreen_ext.json`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppFsExt {
    /// `None` segue o `fs_fit` global; `Some("aspect" | "stretch" | "integer")` sobrescreve por app.
    pub fit_override: Option<String>,
    /// Vazio usa o monitor atual da janela; senão nome GDI (`\\.\DISPLAY1`).
    pub target_monitor: String,
    /// Confina o cursor à área cliente enquanto o jogo estiver em foco e não minimizado.
    pub clip_cursor: bool,
}

impl AppFsExt {
    fn is_default(&self) -> bool {
        self.fit_override.is_none() && self.target_monitor.is_empty() && !self.clip_cursor
    }
}

/// Sidecar persistente `<data_dir>\fullscreen_ext.json` (carregado uma vez em memória).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FullscreenExtConfig {
    pub per_app: HashMap<String, AppFsExt>,
    /// Sobe o monitor do jogo para a taxa máxima (Hz) enquanto um jogo em tela cheia estiver ativo.
    pub auto_game_hz: bool,
    /// Reduz o monitor principal para 60 Hz na bateria fora de jogos, restaurando na tomada ou ao jogar.
    pub battery_60hz: bool,
}

impl FullscreenExtConfig {
    pub fn from_json(text: &str) -> Self {
        let mut cfg: Self = serde_json::from_str(text).unwrap_or_default();
        let normalized: HashMap<String, AppFsExt> = cfg
            .per_app
            .into_iter()
            .filter_map(|(k, mut v)| {
                let key = k.trim().to_ascii_lowercase();
                if let Some(ref f) = v.fit_override {
                    if !Fit::ALL.iter().any(|x| x.key() == f) {
                        v.fit_override = None;
                    }
                }
                (!key.is_empty() && !v.is_default()).then_some((key, v))
            })
            .collect();
        cfg.per_app = normalized;
        cfg
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".into())
    }
}

static EXT_CFG: Mutex<Option<Arc<FullscreenExtConfig>>> = Mutex::new(None);

fn ext_config_path() -> std::path::PathBuf {
    crate::config::data_dir().join("fullscreen_ext.json")
}

/// Empresta a configuração estendida em memória sem clonar o `HashMap` no hot-path.
fn with_ext_config<R>(f: impl FnOnce(&FullscreenExtConfig) -> R) -> R {
    let mut guard = EXT_CFG.lock().unwrap_or_else(|e| e.into_inner());
    let cfg = guard.get_or_insert_with(|| {
        Arc::new(
            std::fs::read_to_string(ext_config_path())
                .map(|s| FullscreenExtConfig::from_json(&s))
                .unwrap_or_default(),
        )
    });
    f(cfg)
}

/// Lê a configuração estendida do cache em memória via `Arc` (0 alocações por quadro).
pub fn ext_config() -> Arc<FullscreenExtConfig> {
    let mut guard = EXT_CFG.lock().unwrap_or_else(|e| e.into_inner());
    let cfg = guard.get_or_insert_with(|| {
        Arc::new(
            std::fs::read_to_string(ext_config_path())
                .map(|s| FullscreenExtConfig::from_json(&s))
                .unwrap_or_default(),
        )
    });
    Arc::clone(cfg)
}

/// Atualiza o cache em memória sem regravar `fullscreen_ext.json` no disco (usado em import/undo).
pub(crate) fn set_ext_in_memory(cfg: FullscreenExtConfig) {
    *EXT_CFG.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(cfg));
}

/// Atualiza a configuração estendida em memória e grava atomicamente em `fullscreen_ext.json`.
pub fn update_ext_config<F: FnOnce(&mut FullscreenExtConfig)>(f: F) -> Arc<FullscreenExtConfig> {
    let mut guard = EXT_CFG.lock().unwrap_or_else(|e| e.into_inner());
    let mut next = guard
        .as_ref()
        .map(|a| (**a).clone())
        .unwrap_or_else(|| {
            std::fs::read_to_string(ext_config_path())
                .map(|s| FullscreenExtConfig::from_json(&s))
                .unwrap_or_default()
        });
    f(&mut next);
    // Normaliza chaves em minúsculas e remove entradas idênticas ao padrão para manter o JSON enxuto.
    let cleaned: HashMap<String, AppFsExt> = std::mem::take(&mut next.per_app)
        .into_iter()
        .filter_map(|(k, mut v)| {
            let key = k.trim().to_ascii_lowercase();
            if let Some(ref ov) = v.fit_override {
                if !Fit::ALL.iter().any(|x| x.key() == ov) {
                    v.fit_override = None;
                }
            }
            (!key.is_empty() && !v.is_default()).then_some((key, v))
        })
        .collect();
    next.per_app = cleaned;
    let snapshot = Arc::new(next);
    *guard = Some(Arc::clone(&snapshot));
    drop(guard);
    let path = ext_config_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = crate::config::write_safe(&path, snapshot.to_json());
    snapshot
}

/// Obtém o ajuste estendido do executável (busca case-insensitive).
pub fn app_ext(ext: &FullscreenExtConfig, exe: &str) -> AppFsExt {
    let key = exe.trim().to_ascii_lowercase();
    ext.per_app.get(&key).cloned().unwrap_or_default()
}

/// Resolve o `Fit` efetivo de um programa: sobrescrita por app ou fallback no `global`.
pub fn resolve_app_fit(ext: &FullscreenExtConfig, exe: &str, global: Fit) -> Fit {
    let key = exe.trim().to_ascii_lowercase();
    ext.per_app
        .get(&key)
        .and_then(|a| a.fit_override.as_deref())
        .and_then(|s| Fit::ALL.into_iter().find(|f| f.key() == s))
        .unwrap_or(global)
}

/// Informações vivas de um monitor ativo e suas taxas de atualização (Hz) na resolução atual.
#[derive(Clone, Debug, PartialEq)]
pub struct DisplayInfo {
    pub gdi_name: String,
    pub friendly_name: String,
    pub primary: bool,
    pub rect: RECT,
    pub width: u32,
    pub height: u32,
    pub current_hz: u32,
    pub max_hz_at_res: u32,
    pub available_hz: Vec<u32>,
}

/// Verdadeiro quando um monitor de alta taxa (`>= 100 Hz`) está rodando subconfigurado em `<= 60 Hz`.
pub fn underclocked_high_hz(current_hz: u32, max_hz: u32) -> bool {
    current_hz > 0 && current_hz <= 60 && max_hz >= 100
}

/// Prazo de reversão automática ao trocar manualmente a taxa de atualização (Hz).
pub const HZ_CONFIRM_SECS: u64 = 15;

/// Confirmação pendente de troca manual de taxa de atualização com reversão automática em 15 s.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingHzConfirm {
    pub gdi_name: String,
    pub friendly_name: String,
    pub width: u32,
    pub height: u32,
    pub prev_hz: u32,
    pub new_hz: u32,
    pub deadline: Instant,
}

impl PendingHzConfirm {
    pub fn remaining_secs(&self, now: Instant) -> u64 {
        let rem = self.deadline.saturating_duration_since(now);
        if rem.is_zero() {
            0
        } else {
            rem.as_secs() + u64::from(rem.subsec_nanos() > 0)
        }
    }

    pub fn is_expired(&self, now: Instant) -> bool {
        now >= self.deadline
    }
}

/// Decisão pura de taxa automática (Hz máximo em jogos ou 60 Hz na bateria).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutoHzTarget {
    KeepOriginal,
    SetHz(u32),
}

#[allow(clippy::too_many_arguments)]
pub fn decide_auto_hz(
    auto_game_hz: bool,
    battery_60hz: bool,
    game_on_monitor: bool,
    any_game_active: bool,
    on_battery: bool,
    is_primary: bool,
    baseline_hz: u32,
    max_hz: u32,
    available_hz: &[u32],
) -> AutoHzTarget {
    if game_on_monitor && auto_game_hz {
        if max_hz > baseline_hz && baseline_hz > 0 {
            return AutoHzTarget::SetHz(max_hz);
        }
        return AutoHzTarget::KeepOriginal;
    }
    if !any_game_active && battery_60hz && on_battery && is_primary {
        let low = if available_hz.contains(&60) {
            Some(60)
        } else if available_hz.contains(&59) {
            Some(59)
        } else {
            None
        };
        if let Some(hz) = low {
            if baseline_hz > hz {
                return AutoHzTarget::SetHz(hz);
            }
        }
    }
    AutoHzTarget::KeepOriginal
}

static DISPLAY_CACHE: Mutex<Option<(Instant, Arc<[DisplayInfo]>)>> = Mutex::new(None);
static PENDING_HZ: Mutex<Option<PendingHzConfirm>> = Mutex::new(None);
static LAST_REVERTED_HZ: Mutex<Option<PendingHzConfirm>> = Mutex::new(None);
static MANUAL_HZ_GEN: AtomicU64 = AtomicU64::new(0);

const DISPLAY_CACHE_TTL: Duration = Duration::from_secs(3);
const AUTO_HZ_DEBOUNCE: Duration = Duration::from_secs(3);

fn wide_text(s: &[u16]) -> String {
    let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
    String::from_utf16_lossy(&s[..end])
}

fn display_config_info<T>(
    packet: &mut T,
    kind: DISPLAYCONFIG_DEVICE_INFO_TYPE,
    adapter: LUID,
    id: u32,
) -> bool {
    unsafe {
        let head = packet as *mut T as *mut DISPLAYCONFIG_DEVICE_INFO_HEADER;
        (*head).r#type = kind;
        (*head).size = std::mem::size_of::<T>() as u32;
        (*head).adapterId = adapter;
        (*head).id = id;
        DisplayConfigGetDeviceInfo(head) == 0
    }
}

/// Mapeia nome GDI em minúsculas (`\\.\display1`) -> nome amigável do monitor via `QueryDisplayConfig`.
fn friendly_names_map() -> HashMap<String, String> {
    let mut map = HashMap::new();
    unsafe {
        let (mut np, mut nm) = (0u32, 0u32);
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm).ok().is_err() || np == 0 {
            return map;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
        if QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut np,
            paths.as_mut_ptr(),
            &mut nm,
            modes.as_mut_ptr(),
            None,
        )
        .ok()
        .is_err()
        {
            return map;
        }
        paths.truncate(np as usize);
        for p in &paths {
            let mut src = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
            if !display_config_info(
                &mut src,
                DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                p.sourceInfo.adapterId,
                p.sourceInfo.id,
            ) {
                continue;
            }
            let gdi = wide_text(&src.viewGdiDeviceName);
            if gdi.is_empty() {
                continue;
            }
            let mut tgt = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
            if display_config_info(
                &mut tgt,
                DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                p.targetInfo.adapterId,
                p.targetInfo.id,
            ) {
                let name = wide_text(&tgt.monitorFriendlyDeviceName).trim().to_string();
                if !name.is_empty() {
                    map.insert(gdi.to_ascii_lowercase(), name);
                }
            }
        }
    }
    map
}

fn gdi_fallback_name(gdi_name: &str) -> String {
    let dev = HSTRING::from(gdi_name);
    let mut dd = DISPLAY_DEVICEW {
        cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
        ..Default::default()
    };
    if unsafe { EnumDisplayDevicesW(&dev, 0, &mut dd, 0) }.as_bool() {
        let s = wide_text(&dd.DeviceString).trim().to_string();
        if !s.is_empty() && !s.eq_ignore_ascii_case("Generic PnP Monitor") {
            return s;
        }
    }
    gdi_name.trim_start_matches("\\\\.\\").to_string()
}

fn enumerate_displays_uncached() -> Vec<DisplayInfo> {
    struct RawMon {
        gdi_name: String,
        rect: RECT,
        primary: bool,
    }
    unsafe extern "system" fn enum_cb(m: HMONITOR, _: HDC, _: *mut RECT, l: LPARAM) -> BOOL {
        let out = &mut *(l.0 as *mut Vec<RawMon>);
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(m, &mut mi.monitorInfo).as_bool() {
            let gdi_name = wide_text(&mi.szDevice);
            if !gdi_name.is_empty() {
                out.push(RawMon {
                    gdi_name,
                    rect: mi.monitorInfo.rcMonitor,
                    primary: (mi.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0,
                });
            }
        }
        TRUE
    }

    let mut raw = Vec::<RawMon>::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(enum_cb), LPARAM(&mut raw as *mut _ as isize));
    }
    let names = friendly_names_map();
    let mut list = Vec::with_capacity(raw.len());

    for mon in raw {
        let dev = HSTRING::from(mon.gdi_name.as_str());
        let mut cur = DEVMODEW {
            dmSize: std::mem::size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        let has_cur = unsafe {
            EnumDisplaySettingsExW(&dev, ENUM_CURRENT_SETTINGS, &mut cur, ENUM_DISPLAY_SETTINGS_FLAGS(0))
        }
        .as_bool();
        let width = if has_cur && cur.dmPelsWidth > 0 {
            cur.dmPelsWidth
        } else {
            (mon.rect.right - mon.rect.left).max(0) as u32
        };
        let height = if has_cur && cur.dmPelsHeight > 0 {
            cur.dmPelsHeight
        } else {
            (mon.rect.bottom - mon.rect.top).max(0) as u32
        };
        let current_hz = if has_cur && cur.dmDisplayFrequency > 1 { cur.dmDisplayFrequency } else { 60 };
        let cur_bpp = if has_cur { cur.dmBitsPerPel } else { 0 };

        let mut available_hz = Vec::new();
        for i in 0..4096u32 {
            let mut dm = DEVMODEW {
                dmSize: std::mem::size_of::<DEVMODEW>() as u16,
                ..Default::default()
            };
            if !unsafe {
                EnumDisplaySettingsExW(&dev, ENUM_DISPLAY_SETTINGS_MODE(i), &mut dm, ENUM_DISPLAY_SETTINGS_FLAGS(0))
            }
            .as_bool()
            {
                break;
            }
            if dm.dmPelsWidth == width
                && dm.dmPelsHeight == height
                && (cur_bpp == 0 || dm.dmBitsPerPel == cur_bpp)
                && dm.dmDisplayFrequency > 1
            {
                available_hz.push(dm.dmDisplayFrequency);
            }
        }
        if current_hz > 1 {
            available_hz.push(current_hz);
        }
        available_hz.sort_unstable();
        available_hz.dedup();
        let max_hz_at_res = available_hz.last().copied().unwrap_or(current_hz);
        let friendly_name = names
            .get(&mon.gdi_name.to_ascii_lowercase())
            .cloned()
            .unwrap_or_else(|| gdi_fallback_name(&mon.gdi_name));

        list.push(DisplayInfo {
            gdi_name: mon.gdi_name,
            friendly_name,
            primary: mon.primary,
            rect: mon.rect,
            width,
            height,
            current_hz,
            max_hz_at_res,
            available_hz,
        });
    }

    list.sort_by(|a, b| {
        b.primary
            .cmp(&a.primary)
            .then_with(|| a.rect.left.cmp(&b.rect.left))
            .then_with(|| a.rect.top.cmp(&b.rect.top))
            .then_with(|| a.gdi_name.cmp(&b.gdi_name))
    });
    list
}

/// Lista monitores ativos com cache de 3 s via `Arc` (evita `EnumDisplaySettingsExW` e clones por quadro na UI).
pub fn displays() -> Arc<[DisplayInfo]> {
    let guard = DISPLAY_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, list)) = guard.as_ref() {
        if at.elapsed() < DISPLAY_CACHE_TTL {
            return Arc::clone(list);
        }
    }
    drop(guard);
    let fresh: Arc<[DisplayInfo]> = Arc::from(enumerate_displays_uncached());
    let mut guard = DISPLAY_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    *guard = Some((Instant::now(), Arc::clone(&fresh)));
    fresh
}

/// Invalida imediatamente o cache de monitores (após troca de modo/Hz).
pub fn invalidate_displays() {
    let mut guard = DISPLAY_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    *guard = None;
}

fn disp_change_err(code: DISP_CHANGE) -> String {
    if code == DISP_CHANGE_BADMODE {
        "Modo gráfico não suportado por este monitor".into()
    } else if code == DISP_CHANGE_RESTART {
        "O Windows pediu reinício para aplicar esta taxa".into()
    } else if code == DISP_CHANGE_NOTUPDATED {
        "Não foi possível gravar a taxa nas configurações do Windows".into()
    } else if code == DISP_CHANGE_BADPARAM || code == DISP_CHANGE_BADFLAGS {
        "Parâmetro de vídeo recusado pelo driver".into()
    } else {
        format!("O driver recusou a troca de taxa (código {})", code.0)
    }
}

/// Altera a taxa de atualização preservando `dmBitsPerPel`, posição e orientação do modo atual.
fn set_display_hz_raw(
    gdi_name: &str,
    width: u32,
    height: u32,
    hz: u32,
    flags: CDS_TYPE,
) -> Result<(), String> {
    if gdi_name.is_empty() || width == 0 || height == 0 || hz <= 1 {
        return Err("Monitor ou taxa de atualização inválida".into());
    }
    let dev = HSTRING::from(gdi_name);
    let mut dm = DEVMODEW {
        dmSize: std::mem::size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    if !unsafe {
        EnumDisplaySettingsExW(&dev, ENUM_CURRENT_SETTINGS, &mut dm, ENUM_DISPLAY_SETTINGS_FLAGS(0))
    }
    .as_bool()
    {
        return Err("Não foi possível ler o modo atual do monitor".into());
    }
    dm.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY;
    dm.dmPelsWidth = width;
    dm.dmPelsHeight = height;
    dm.dmDisplayFrequency = hz;
    let res = unsafe { ChangeDisplaySettingsExW(&dev, Some(&dm as *const DEVMODEW), None, flags, None) };
    if res == DISP_CHANGE_SUCCESSFUL {
        invalidate_displays();
        Ok(())
    } else {
        Err(disp_change_err(res))
    }
}

/// Aplica uma nova taxa de atualização (Hz) temporariamente (`CDS_TYPE(0)`) com prazo de confirmação
/// de 15 segundos. A gravação no Registro (`CDS_UPDATEREGISTRY`) só ocorre em `confirm_pending_hz()`,
/// impedindo travamento permanente em tela preta caso o PC reinicie ou o processo feche antes da confirmação.
pub fn apply_refresh_hz(
    gdi_name: &str,
    width: u32,
    height: u32,
    new_hz: u32,
) -> Result<PendingHzConfirm, String> {
    if gdi_name.is_empty() || width == 0 || height == 0 || new_hz <= 1 {
        return Err("Monitor ou taxa inválida".into());
    }
    // Se havia troca pendente em OUTRO monitor, reverte esse outro monitor antes de iniciar a nova troca.
    let prior_other = {
        let mut guard = PENDING_HZ.lock().unwrap_or_else(|e| e.into_inner());
        if guard
            .as_ref()
            .is_some_and(|p| !p.gdi_name.eq_ignore_ascii_case(gdi_name))
        {
            guard.take()
        } else {
            None
        }
    };
    if let Some(other) = prior_other {
        let _ = set_display_hz_raw(&other.gdi_name, other.width, other.height, other.prev_hz, CDS_TYPE(0));
    }

    let dev = HSTRING::from(gdi_name);
    let mut cur = DEVMODEW {
        dmSize: std::mem::size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    if !unsafe {
        EnumDisplaySettingsExW(&dev, ENUM_CURRENT_SETTINGS, &mut cur, ENUM_DISPLAY_SETTINGS_FLAGS(0))
    }
    .as_bool()
    {
        return Err("Não foi possível consultar a taxa atual do monitor".into());
    }
    let cur_hz = cur.dmDisplayFrequency;
    if cur_hz == new_hz && cur.dmPelsWidth == width && cur.dmPelsHeight == height {
        return Err("Esta taxa de atualização já está ativa".into());
    }

    // Se já havia troca pendente no mesmo monitor, preserva a taxa original confirmada antes da sequência.
    let prev_hz = {
        let guard = PENDING_HZ.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_ref() {
            Some(p) if p.gdi_name.eq_ignore_ascii_case(gdi_name) => p.prev_hz,
            _ => if cur_hz > 1 { cur_hz } else { 60 },
        }
    };
    let friendly_name = displays()
        .iter()
        .find(|d| d.gdi_name.eq_ignore_ascii_case(gdi_name))
        .map(|d| d.friendly_name.clone())
        .unwrap_or_else(|| gdi_fallback_name(gdi_name));

    // Aplica somente na sessão atual (sem `CDS_UPDATEREGISTRY`) até o usuário clicar em "Manter".
    set_display_hz_raw(gdi_name, width, height, new_hz, CDS_TYPE(0))?;

    let pending = PendingHzConfirm {
        gdi_name: gdi_name.to_string(),
        friendly_name,
        width,
        height,
        prev_hz,
        new_hz,
        deadline: Instant::now() + Duration::from_secs(HZ_CONFIRM_SECS),
    };
    let mut guard = PENDING_HZ.lock().unwrap_or_else(|e| e.into_inner());
    *guard = Some(pending.clone());
    Ok(pending)
}

/// Retorna a confirmação de Hz ativa no momento, se houver.
pub fn pending_hz() -> Option<PendingHzConfirm> {
    PENDING_HZ.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Confirma a taxa aplicada, persiste no Registro (`CDS_UPDATEREGISTRY`) e cancela a reversão automática.
pub fn confirm_pending_hz() -> Result<Option<u32>, String> {
    let pending = {
        let mut guard = PENDING_HZ.lock().unwrap_or_else(|e| e.into_inner());
        guard.take()
    };
    let Some(p) = pending else {
        return Ok(None);
    };
    set_display_hz_raw(&p.gdi_name, p.width, p.height, p.new_hz, CDS_UPDATEREGISTRY)?;
    MANUAL_HZ_GEN.fetch_add(1, Ordering::Relaxed);
    Ok(Some(p.new_hz))
}

/// Reverte imediatamente a troca pendente para `prev_hz` (sem gravar modo inválido no Registro).
pub fn revert_pending_hz() -> Option<Result<u32, String>> {
    let pending = {
        let mut guard = PENDING_HZ.lock().unwrap_or_else(|e| e.into_inner());
        guard.take()?
    };
    Some(
        set_display_hz_raw(
            &pending.gdi_name,
            pending.width,
            pending.height,
            pending.prev_hz,
            CDS_TYPE(0),
        )
        .map(|()| pending.prev_hz),
    )
}

/// Avança o cronômetro de confirmação: ao expirar (15 s), reverte automaticamente para `prev_hz`.
/// Registra a reversão em `LAST_REVERTED_HZ` para a UI exibir o aviso mesmo quando `follow`/`sweep` disparou primeiro.
pub fn tick_pending_hz() -> Option<PendingHzConfirm> {
    let expired = {
        let mut guard = PENDING_HZ.lock().unwrap_or_else(|e| e.into_inner());
        if guard.as_ref().is_some_and(|p| p.is_expired(Instant::now())) {
            guard.take()
        } else {
            None
        }
    }?;
    let _ = set_display_hz_raw(
        &expired.gdi_name,
        expired.width,
        expired.height,
        expired.prev_hz,
        CDS_TYPE(0),
    );
    *LAST_REVERTED_HZ.lock().unwrap_or_else(|e| e.into_inner()) = Some(expired.clone());
    Some(expired)
}

/// Consome a última reversão automática de Hz disparada em segundo plano para exibir aviso na UI.
pub fn take_reverted_hz() -> Option<PendingHzConfirm> {
    LAST_REVERTED_HZ.lock().unwrap_or_else(|e| e.into_inner()).take()
}

fn on_battery() -> bool {
    const NO_BATTERY: u8 = 128;
    let mut s = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut s) }.is_ok()
        && s.ACLineStatus == 0
        && (s.BatteryFlag & NO_BATTERY) == 0
}

#[derive(Clone)]
struct Saved {
    /// Caminho do exe, para o app desligar o filtro quando o jogo fecha.
    path: String,
    /// Nome do executável em minúsculas (cacheado uma vez no `apply_on`).
    exe_lower: String,
    style: i32,
    ex: i32,
    rect: RECT,
    /// Onde o Fullscreenizer pôs a janela.
    to: RECT,
    /// Vezes que o jogo devolveu as bordas e o `follow` tirou de novo.
    tries: u8,
    maximized: bool,
    /// Janela preta atrás do jogo quando ele não cobre o monitor.
    backdrop: Option<isize>,
    /// Estado anterior de minimização para evitar chamadas Win32 redundantes em `follow`.
    was_iconic: bool,
    /// Último HWND em foco para o qual o backdrop foi posicionado logo atrás.
    backdrop_top_for: isize,
    /// Compensação de borda invisível DWM já aplicada após esgotar `tries`.
    dwm_compensated: bool,
    /// Nome GDI do monitor onde a janela foi colocada (para Auto-Hz por jogo).
    monitor_gdi: String,
}

/// O que o `apply` viu do jogo antes de mexer: o tamanho da área cliente (a resolução da janela), o do monitor
/// e se a janela aceitava mudar de tamanho, pela borda ou maximizando (jogo que desenha no tamanho da janela).
#[derive(Clone, Copy, Debug)]
pub struct Applied {
    pub native: (i32, i32),
    pub monitor: (i32, i32),
    pub resizable: bool,
}

#[derive(Default)]
pub struct Fullscreenizer {
    saved: HashMap<isize, Saved>,
    /// HWND atualmente com cursor confinado (`ClipCursor`), ou `None` quando livre.
    clipped_for: Option<isize>,
    /// Retângulo exato passado ao último `ClipCursor`, evitando chamadas redundantes.
    clipped_rect: Option<RECT>,
    /// Taxa original `(gdi_name, width, height, orig_hz)` salva por monitor (GDI lowercase) antes do Auto-Hz.
    auto_hz_saved: HashMap<String, (String, u32, u32, u32)>,
    /// Taxa temporária atualmente aplicada pelo Auto-Hz por monitor (GDI lowercase).
    auto_hz_applied: HashMap<String, u32>,
    /// Última verificação de Auto-Hz (debounce de 3 s em `follow`).
    auto_hz_last_check: Option<Instant>,
    /// Última geração de confirmação manual de Hz observada.
    seen_manual_gen: u64,
}

impl Drop for Fullscreenizer {
    fn drop(&mut self) {
        self.release_cursor_clip();
        let _ = revert_pending_hz();
        self.restore_auto_hz();
    }
}

const STYLE_OFF: u32 = WS_CAPTION.0 | WS_THICKFRAME.0 | WS_MINIMIZEBOX.0 | WS_MAXIMIZEBOX.0 | WS_SYSMENU.0;
const EX_OFF: u32 = WS_EX_DLGMODALFRAME.0 | WS_EX_WINDOWEDGE.0 | WS_EX_CLIENTEDGE.0 | WS_EX_STATICEDGE.0;

/// Tira título e bordas. Devolve se a janela tinha algum; sem nenhum, não manda nada (o jogo para até responder).
unsafe fn strip(hwnd: HWND) -> bool {
    let (style, ex) = (GetWindowLongW(hwnd, GWL_STYLE), GetWindowLongW(hwnd, GWL_EXSTYLE));
    if style as u32 & STYLE_OFF == 0 && ex as u32 & EX_OFF == 0 {
        return false;
    }
    // WS_POPUP: o DefWindowProc só obedece o WM_GETMINMAXINFO (que o SDL2 trava no tamanho atual quando a janela
    // não é redimensionável) em janela que não é popup; sem ele o SetWindowPos fica preso no tamanho antigo.
    SetWindowLongW(hwnd, GWL_STYLE, (style & !(STYLE_OFF as i32)) | WS_POPUP.0 as i32);
    SetWindowLongW(hwnd, GWL_EXSTYLE, ex & !(EX_OFF as i32));
    true
}

fn monitor_rect(hwnd: HWND) -> Option<RECT> {
    unsafe {
        let m = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        GetMonitorInfoW(m, &mut mi).as_bool().then_some(mi.rcMonitor)
    }
}

fn monitor_gdi_for_rect(mon: RECT) -> String {
    unsafe {
        let m = MonitorFromRect(&mon, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(m, &mut mi.monitorInfo).as_bool() {
            wide_text(&mi.szDevice)
        } else {
            String::new()
        }
    }
}

fn client_screen_rect(hwnd: HWND) -> Option<RECT> {
    unsafe {
        let mut cr = RECT::default();
        GetClientRect(hwnd, &mut cr).ok()?;
        if cr.right <= cr.left || cr.bottom <= cr.top {
            return None;
        }
        let mut tl = POINT { x: cr.left, y: cr.top };
        let mut br = POINT { x: cr.right, y: cr.bottom };
        if !ClientToScreen(hwnd, &mut tl).as_bool() || !ClientToScreen(hwnd, &mut br).as_bool() {
            return None;
        }
        if br.x <= tl.x || br.y <= tl.y {
            return None;
        }
        Some(RECT { left: tl.x, top: tl.y, right: br.x, bottom: br.y })
    }
}

unsafe extern "system" fn backdrop_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // Clique na barra não tira o foco do jogo.
    if m == WM_MOUSEACTIVATE {
        return LRESULT(MA_NOACTIVATE as isize);
    }
    DefWindowProcW(h, m, w, l)
}

/// Janela preta do tamanho do monitor, logo abaixo do jogo.
fn backdrop(game: HWND, mon: RECT) -> Option<HWND> {
    unsafe {
        let class = w!("PrismaFullscreenBars");
        let wc = WNDCLASSW { lpfnWndProc: Some(backdrop_proc), lpszClassName: class, hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0), ..Default::default() };
        RegisterClassW(&wc);
        let ex = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let h = CreateWindowExW(ex, class, w!("Prisma"), WS_POPUP, mon.left, mon.top, mon.right - mon.left, mon.bottom - mon.top, None, None, None, None).ok()?;
        let _ = SetWindowPos(h, Some(game), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
        Some(h)
    }
}

thread_local! {
    static TASKBAR_LIST: RefCell<Option<ITaskbarList2>> = const { RefCell::new(None) };
}

/// Avisa a barra de tarefas que a janela é tela cheia: sem isso ela fica por cima do jogo que não cobre o
/// monitor inteiro. Reutiliza uma instância COM `ITaskbarList2` por thread (thread-affine STA).
fn mark_fullscreen(hwnd: HWND, on: bool) {
    TASKBAR_LIST.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            unsafe {
                if let Ok(t) = CoCreateInstance::<_, ITaskbarList2>(&TaskbarList, None, CLSCTX_INPROC_SERVER) {
                    if t.HrInit().is_ok() {
                        *slot = Some(t);
                    }
                }
            }
        }
        if let Some(t) = slot.as_ref() {
            if unsafe { t.MarkFullscreenWindow(hwnd, on) }.is_err() {
                // Se o Explorer reiniciou, descarta o proxy COM obsoleto para recriar na próxima chamada.
                *slot = None;
            }
        }
    });
}

impl Fullscreenizer {
    pub fn is_on(&self, hwnd: HWND) -> bool {
        self.saved.contains_key(&(hwnd.0 as isize))
    }

    /// Libera imediatamente qualquer confinamento de cursor ativo (`ClipCursor(None)`).
    fn release_cursor_clip(&mut self) {
        if self.clipped_for.take().is_some() {
            self.clipped_rect = None;
            unsafe {
                let _ = ClipCursor(None);
            }
        }
    }

    /// Restaura imediatamente qualquer monitor cuja taxa tenha sido alterada pelo Auto-Hz.
    fn restore_auto_hz(&mut self) {
        if self.auto_hz_saved.is_empty() {
            self.auto_hz_applied.clear();
            return;
        }
        let saved = std::mem::take(&mut self.auto_hz_saved);
        self.auto_hz_applied.clear();
        // Não sobrescreve troca manual ainda em confirmação.
        let pending_gdi = pending_hz().map(|p| p.gdi_name.to_ascii_lowercase());
        for (gdi_lower, (gdi_orig, w, h, orig_hz)) in saved {
            if pending_gdi.as_deref() == Some(gdi_lower.as_str()) {
                continue;
            }
            let _ = set_display_hz_raw(&gdi_orig, w, h, orig_hz, CDS_TYPE(0));
        }
    }

    /// Sincroniza Auto-Hz imediatamente (ex.: ao alternar os switches na página Fullscreenizer).
    pub fn sync_auto_hz(&mut self) {
        self.auto_hz_last_check = None;
        self.tick_auto_hz(true);
    }

    fn tick_auto_hz(&mut self, force: bool) {
        if cfg!(test) {
            return;
        }
        let manual_gen = MANUAL_HZ_GEN.load(Ordering::Relaxed);
        if manual_gen != self.seen_manual_gen {
            self.seen_manual_gen = manual_gen;
            // O usuário confirmou manualmente uma nova taxa permanente: descarta baselines antigos.
            self.auto_hz_saved.clear();
            self.auto_hz_applied.clear();
        }
        if pending_hz().is_some() {
            return;
        }
        let (auto_game_hz, battery_60hz) = with_ext_config(|c| (c.auto_game_hz, c.battery_60hz));
        if !auto_game_hz && !battery_60hz {
            self.restore_auto_hz();
            return;
        }
        if !force
            && self
                .auto_hz_last_check
                .is_some_and(|t| t.elapsed() < AUTO_HZ_DEBOUNCE)
        {
            return;
        }
        self.auto_hz_last_check = Some(Instant::now());

        let disps = displays();
        let battery = battery_60hz && on_battery();
        let any_game_active = self.saved.values().any(|s| !s.was_iconic);

        for d in disps.iter() {
            let key = d.gdi_name.to_ascii_lowercase();
            let game_on_this = self
                .saved
                .values()
                .any(|s| !s.was_iconic && s.monitor_gdi.eq_ignore_ascii_case(&d.gdi_name));
            let baseline = self.auto_hz_saved.get(&key).map_or(d.current_hz, |v| v.3);
            let target = decide_auto_hz(
                auto_game_hz,
                battery_60hz,
                game_on_this,
                any_game_active,
                battery,
                d.primary,
                baseline,
                d.max_hz_at_res,
                &d.available_hz,
            );

            match target {
                AutoHzTarget::SetHz(want_hz) => {
                    if self.auto_hz_applied.get(&key).copied() == Some(want_hz) {
                        continue;
                    }
                    let already_saved = self.auto_hz_saved.contains_key(&key);
                    if d.current_hz == want_hz
                        || set_display_hz_raw(&d.gdi_name, d.width, d.height, want_hz, CDS_TYPE(0)).is_ok()
                    {
                        if !already_saved {
                            self.auto_hz_saved
                                .insert(key.clone(), (d.gdi_name.clone(), d.width, d.height, d.current_hz));
                        }
                        self.auto_hz_applied.insert(key, want_hz);
                    }
                }
                AutoHzTarget::KeepOriginal => {
                    if let Some((gdi_orig, _w, _h, orig_hz)) = self.auto_hz_saved.remove(&key) {
                        self.auto_hz_applied.remove(&key);
                        if d.current_hz != orig_hz && d.available_hz.contains(&orig_hz) {
                            let _ = set_display_hz_raw(&gdi_orig, d.width, d.height, orig_hz, CDS_TYPE(0));
                        }
                    }
                }
            }
        }
    }

    /// Alterna a janela. Devolve Some(Some(..)) ao ligar e Some(None) ao restaurar.
    pub fn toggle(&mut self, hwnd: HWND, fit: Fit) -> Option<Option<Applied>> {
        if hwnd.is_invalid() {
            return None;
        }
        unsafe {
            let shell = GetShellWindow();
            let desktop = GetDesktopWindow();
            if hwnd == shell || hwnd == desktop {
                return None;
            }
        }
        if self.is_on(hwnd) {
            self.restore(hwnd);
            Some(None)
        } else {
            self.apply(hwnd, fit).map(Some)
        }
    }

    pub fn apply(&mut self, hwnd: HWND, fit: Fit) -> Option<Applied> {
        let path = super::procs::image_path(super::procs::window_pid(hwnd)).unwrap_or_default();
        let exe = super::procs::exe_name(&path);
        let (effective_fit, target_gdi) = with_ext_config(|ext| {
            (
                resolve_app_fit(ext, &exe, fit),
                app_ext(ext, &exe).target_monitor,
            )
        });
        let target_mon = if !target_gdi.is_empty() {
            displays()
                .iter()
                .find(|d| d.gdi_name.eq_ignore_ascii_case(&target_gdi))
                .map(|d| d.rect)
        } else {
            None
        };
        let mon = target_mon.or_else(|| monitor_rect(hwnd))?;
        let applied = self.apply_on_with_path(hwnd, mon, effective_fit, Some(path))?;
        self.tick_auto_hz(true);
        Some(applied)
    }

    #[cfg(test)]
    fn apply_on(&mut self, hwnd: HWND, mon: RECT, fit: Fit) -> Option<Applied> {
        self.apply_on_with_path(hwnd, mon, fit, None)
    }

    fn apply_on_with_path(&mut self, hwnd: HWND, mon: RECT, fit: Fit, pre_path: Option<String>) -> Option<Applied> {
        if self.saved.contains_key(&(hwnd.0 as isize)) {
            return None;
        }
        unsafe {
            let style = GetWindowLongW(hwnd, GWL_STYLE);
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE);
            let mut rect = RECT::default();
            GetWindowRect(hwnd, &mut rect).ok()?;
            let maximized = IsZoomed(hwnd).as_bool();
            if maximized || IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
                let _ = GetWindowRect(hwnd, &mut rect);
            }
            // A área cliente antes de mexer é a resolução em que o jogo está em janela.
            let mut cr = RECT::default();
            let _ = GetClientRect(hwnd, &mut cr);
            let native = (cr.right, cr.bottom);
            let resizable = style as u32 & (WS_THICKFRAME.0 | WS_MAXIMIZEBOX.0) != 0;
            let to = fit_rect(mon, native, fit, resizable);
            let bars = to != mon;
            let back = if bars { backdrop(hwnd, mon) } else { None };
            let path = pre_path.unwrap_or_else(|| {
                super::procs::image_path(super::procs::window_pid(hwnd)).unwrap_or_default()
            });
            let exe_lower = super::procs::exe_name(&path).to_ascii_lowercase();
            let monitor_gdi = monitor_gdi_for_rect(mon);
            self.saved.insert(
                hwnd.0 as isize,
                Saved {
                    path,
                    exe_lower,
                    style,
                    ex,
                    rect,
                    to,
                    tries: 0,
                    maximized,
                    backdrop: back.map(|b| b.0 as isize),
                    was_iconic: false,
                    backdrop_top_for: 0,
                    dwm_compensated: false,
                    monitor_gdi,
                },
            );
            strip(hwnd);
            // Janela que não deixa mexer (de outro usuário, elevada): volta como estava, sem barras sobrando.
            if SetWindowPos(hwnd, Some(HWND_TOP), to.left, to.top, to.right - to.left, to.bottom - to.top, SWP_FRAMECHANGED | SWP_SHOWWINDOW).is_err() {
                self.restore(hwnd);
                return None;
            }
            // Troca entre monitores com DPI diferente dispara WM_DPICHANGED e o jogo pode se redimensionar sobre `to`.
            let mut after = RECT::default();
            if GetWindowRect(hwnd, &mut after).is_ok() && after != to {
                let _ = SetWindowPos(hwnd, None, to.left, to.top, to.right - to.left, to.bottom - to.top, SWP_NOZORDER | SWP_NOACTIVATE);
            }
            if bars {
                mark_fullscreen(hwnd, true);
            }
            Some(Applied { native, monitor: (mon.right - mon.left, mon.bottom - mon.top), resizable })
        }
    }

    pub fn restore(&mut self, hwnd: HWND) {
        let key = hwnd.0 as isize;
        if self.clipped_for == Some(key) {
            self.release_cursor_clip();
        }
        let Some(s) = self.saved.remove(&key) else { return };
        unsafe {
            let alive = IsWindow(Some(hwnd)).as_bool();
            if let Some(b) = s.backdrop {
                let _ = DestroyWindow(HWND(b as *mut _));
                if alive {
                    mark_fullscreen(hwnd, false);
                }
            }
            if alive {
                // Primeiro o tamanho, ainda como popup (sem o limite do WM_GETMINMAXINFO); depois o estilo de volta.
                let _ = SetWindowPos(hwnd, None, s.rect.left, s.rect.top, s.rect.right - s.rect.left, s.rect.bottom - s.rect.top, SWP_NOZORDER | SWP_SHOWWINDOW);
                SetWindowLongW(hwnd, GWL_STYLE, s.style);
                SetWindowLongW(hwnd, GWL_EXSTYLE, s.ex);
                let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER);
                if s.maximized {
                    let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                }
            }
        }
        if !self.auto_hz_saved.is_empty() {
            self.tick_auto_hz(true);
        }
    }

    /// Indica se há confinamento ativo de cursor (usado para ativar guarda rápida de foco).
    pub fn has_cursor_clip(&self) -> bool {
        self.clipped_for.is_some()
    }

    /// Libera imediatamente o cursor se a janela confinada perdeu foco, foi minimizada ou fechou.
    pub fn check_cursor_clip(&mut self, fg: HWND) {
        if let Some(ch) = self.clipped_for {
            let h = HWND(ch as *mut _);
            let lost = unsafe {
                fg.0 as isize != ch || !IsWindow(Some(h)).as_bool() || IsIconic(h).as_bool()
            };
            if lost {
                self.release_cursor_clip();
            }
        }
    }

    /// As barras somem com o jogo minimizado (senão cobrem a área de trabalho de preto) e, com ele na frente,
    /// voltam para logo abaixo dele. Jogo que devolve as bordas ao mudar de tamanho (o WS_THICKFRAME sem título
    /// vira uma faixa em cima) perde elas de novo; até 3 vezes, e depois compensa margens invisíveis DWM.
    /// Também gerencia confinamento seguro de cursor (solta imediatamente no Alt+Tab ou ao minimizar),
    /// prazo de 15 s de confirmação de Hz e Auto-Hz em jogos/bateria.
    pub fn follow(&mut self, fg: HWND) {
        let _ = tick_pending_hz();
        let fg_key = fg.0 as isize;
        let mut fg_clip_exe: Option<String> = None;

        for (&h, s) in &mut self.saved {
            let game = HWND(h as *mut _);
            unsafe {
                if !IsWindow(Some(game)).as_bool() {
                    continue;
                }
                let iconic = IsIconic(game).as_bool();
                // Jogo travado não responde às mensagens e travaria o Prisma junto.
                if !iconic && !IsHungAppWindow(game).as_bool() {
                    if s.tries < 3 && strip(game) {
                        s.tries += 1;
                        let to = s.to;
                        let _ = SetWindowPos(
                            game,
                            None,
                            to.left,
                            to.top,
                            to.right - to.left,
                            to.bottom - to.top,
                            SWP_FRAMECHANGED | SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    } else if s.tries >= 3 && !s.dwm_compensated {
                        let mut wr = RECT::default();
                        let mut ext_r = RECT::default();
                        if GetWindowRect(game, &mut wr).is_ok()
                            && DwmGetWindowAttribute(
                                game,
                                DWMWA_EXTENDED_FRAME_BOUNDS,
                                &mut ext_r as *mut RECT as *mut _,
                                std::mem::size_of::<RECT>() as u32,
                            )
                            .is_ok()
                        {
                            let comp = compensate_dwm_frame(wr, ext_r, s.to);
                            if comp != s.to && comp != wr {
                                let _ = SetWindowPos(
                                    game,
                                    None,
                                    comp.left,
                                    comp.top,
                                    comp.right - comp.left,
                                    comp.bottom - comp.top,
                                    SWP_NOZORDER | SWP_NOACTIVATE,
                                );
                                s.to = comp;
                            }
                            s.dwm_compensated = true;
                        }
                    }
                }
                if !iconic && h == fg_key && !s.exe_lower.is_empty() {
                    fg_clip_exe = Some(s.exe_lower.clone());
                }
                if let Some(b) = s.backdrop {
                    let b = HWND(b as *mut _);
                    if iconic {
                        if !s.was_iconic {
                            let _ = ShowWindow(b, SW_HIDE);
                        }
                        s.backdrop_top_for = 0;
                    } else if h == fg_key {
                        if s.was_iconic || s.backdrop_top_for != fg_key {
                            let _ = SetWindowPos(
                                b,
                                Some(game),
                                0,
                                0,
                                0,
                                0,
                                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                            );
                            s.backdrop_top_for = fg_key;
                        }
                    } else {
                        s.backdrop_top_for = 0;
                    }
                }
                s.was_iconic = iconic;
            }
        }

        // Invariante crítica de segurança: só confina cursor se `fg` for uma janela salva, não minimizada
        // e com `clip_cursor` habilitado; em qualquer outro caso (Alt+Tab, minimizar, desligar), solta já.
        let want_clip = fg_clip_exe.as_deref().is_some_and(|exe| {
            with_ext_config(|ext| ext.per_app.get(exe).is_some_and(|a| a.clip_cursor))
        });
        if want_clip {
            if let Some(r) = client_screen_rect(fg) {
                if self.clipped_for != Some(fg_key) || self.clipped_rect != Some(r) {
                    if unsafe { ClipCursor(Some(&r as *const RECT)) }.is_ok() {
                        self.clipped_for = Some(fg_key);
                        self.clipped_rect = Some(r);
                    } else {
                        self.release_cursor_clip();
                    }
                }
            } else {
                self.release_cursor_clip();
            }
        } else {
            self.release_cursor_clip();
        }

        self.tick_auto_hz(false);
    }

    /// Esquece janelas que já fecharam (e fecha as barras delas). Devolve o exe de cada uma.
    pub fn sweep(&mut self) -> Vec<String> {
        let _ = tick_pending_hz();
        let mut gone = Vec::new();
        let mut clipped_gone = false;
        let clipped_key = self.clipped_for;
        self.saved.retain(|h, s| {
            let alive = unsafe { IsWindow(Some(HWND(*h as *mut _))).as_bool() };
            if !alive {
                if clipped_key == Some(*h) {
                    clipped_gone = true;
                }
                if let Some(b) = s.backdrop {
                    unsafe {
                        let _ = DestroyWindow(HWND(b as *mut _));
                    }
                }
                gone.push(std::mem::take(&mut s.path));
            }
            alive
        });
        if clipped_gone {
            self.release_cursor_clip();
        } else if let Some(ch) = self.clipped_for {
            // Garantia adicional: se o foco sumiu (desktop, UAC, janela elevada) onde `follow` não rodou,
            // ou a janela foi minimizada, libera o cursor imediatamente.
            let lost = unsafe {
                GetForegroundWindow().0 as isize != ch || IsIconic(HWND(ch as *mut _)).as_bool()
            };
            if lost {
                self.release_cursor_clip();
            }
        }
        if !gone.is_empty() && !self.auto_hz_saved.is_empty() {
            self.tick_auto_hz(true);
        }
        gone
    }

    /// Devolve todas as janelas já mexidas ao tamanho normal (ao desligar a função ou encerrar o Prisma).
    pub fn restore_all(&mut self) -> Vec<String> {
        self.release_cursor_clip();
        let _ = revert_pending_hz();
        let items: Vec<(isize, String)> = self.saved.iter().map(|(&h, s)| (h, s.path.clone())).collect();
        for (h, _) in &items {
            self.restore(HWND(*h as *mut _));
        }
        self.restore_auto_hz();
        items.into_iter().filter_map(|(_, p)| (!p.is_empty()).then_some(p)).collect()
    }
}

/// True quando a janela cobre o monitor inteiro, com ou sem bordas.
pub fn covers_monitor(hwnd: HWND) -> bool {
    unsafe {
        let Some(mon) = monitor_rect(hwnd) else { return false };
        // Janela maximizada com barra de título (navegador, pastas) não é tela cheia, mesmo cobrindo
        // o monitor sem barra de tarefas (escondida ou em outro monitor).
        let caption = WS_CAPTION.0;
        if IsZoomed(hwnd).as_bool() && GetWindowLongW(hwnd, GWL_STYLE) as u32 & caption == caption {
            return false;
        }
        let mut r = RECT::default();
        if GetWindowRect(hwnd, &mut r).is_err() {
            return false;
        }
        r.left <= mon.left && r.top <= mon.top && r.right >= mon.right && r.bottom >= mon.bottom
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

    const MON: RECT = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };

    #[test]
    fn proporcao() {
        // 800×600 (4:3) num 1080p: 1440×1080 no meio, barras de 240 dos lados.
        assert_eq!(fit_rect(MON, (800, 600), Fit::Aspect, false), RECT { left: 240, top: 0, right: 1680, bottom: 1080 });
        // Mais largo que o monitor (21:9): barras em cima e embaixo.
        assert_eq!(fit_rect(MON, (2560, 1080), Fit::Aspect, false), RECT { left: 0, top: 135, right: 1920, bottom: 945 });
        assert_eq!(fit_rect(MON, (800, 600), Fit::Stretch, false), MON);
        // Escala inteira: 640×480 ×2 = 1280×960 (×3 passaria da altura).
        assert_eq!(fit_rect(MON, (640, 480), Fit::Integer, false), RECT { left: 320, top: 60, right: 1600, bottom: 1020 });
        // Jogo maior que o monitor não tem múltiplo inteiro: cai para a proporção.
        assert_eq!(fit_rect(MON, (2560, 1440), Fit::Integer, false), MON);
        // Segundo monitor à direita: o meio é o dele.
        let m2 = RECT { left: 1920, top: 0, right: 3840, bottom: 1080 };
        assert_eq!(fit_rect(m2, (800, 600), Fit::Aspect, false).left, 2160);
        assert_eq!(fit_rect(MON, (0, 0), Fit::Aspect, false), MON, "sem tamanho, cobre tudo");
    }

    #[test]
    fn monitor_21_9() {
        // Issue 1: jogo em 1920×1080 (16:9) num 2560×1080.
        let mon = RECT { left: 0, top: 0, right: 2560, bottom: 1080 };
        let bars = RECT { left: 320, top: 0, right: 2240, bottom: 1080 };
        assert_eq!(fit_rect(mon, (1920, 1080), Fit::Aspect, false), bars, "tamanho fixo: barras dos lados");
        assert_eq!(fit_rect(mon, (1920, 1080), Fit::Aspect, true), mon, "redimensionável: desenha em 21:9, sem barras");
        assert_eq!(fit_rect(mon, (1920, 1080), Fit::Integer, true), bars, "escala inteira é escolha");
        assert_eq!(fit_rect(mon, (2560, 1080), Fit::Aspect, false), mon);
    }

    /// A janela de teste devolve o WS_THICKFRAME uma vez depois de mudar de tamanho, como alguns jogos.
    static GIVE_BACK: AtomicBool = AtomicBool::new(false);

    unsafe extern "system" fn game_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if m == WM_SIZE && GIVE_BACK.swap(false, SeqCst) {
            SetWindowLongW(h, GWL_STYLE, GetWindowLongW(h, GWL_STYLE) | WS_THICKFRAME.0 as i32);
            let _ = SetWindowPos(h, None, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
        }
        DefWindowProcW(h, m, w, l)
    }

    fn client(h: HWND) -> (i32, i32) {
        let mut r = RECT::default();
        unsafe { GetClientRect(h, &mut r).unwrap() };
        (r.right, r.bottom)
    }

    #[test]
    fn jogo_que_devolve_a_borda() {
        // Monitor 21:9 simulado, pequeno para caber em qualquer tela; janela redimensionável com título.
        let mon = RECT { left: 0, top: 0, right: 1680, bottom: 720 };
        unsafe {
            let class = w!("PrismaTesteJogo");
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(game_proc), lpszClassName: class, ..Default::default() });
            let h = CreateWindowExW(WINDOW_EX_STYLE(0), class, w!("Jogo"), WS_OVERLAPPEDWINDOW, 0, 0, 1296, 759, None, None, None, None).unwrap();
            let mut full = Fullscreenizer::default();
            GIVE_BACK.store(true, SeqCst);
            let a = full.apply_on(h, mon, Fit::Aspect).unwrap();
            assert!(a.resizable);
            // A causa da faixa em cima: o estilo voltou e a área cliente encolheu.
            assert_ne!(GetWindowLongW(h, GWL_STYLE) as u32 & WS_THICKFRAME.0, 0);
            assert!(client(h).1 < 720, "{:?}", client(h));
            full.follow(HWND::default());
            assert_eq!(GetWindowLongW(h, GWL_STYLE) as u32 & STYLE_OFF, 0);
            assert_eq!(client(h), (1680, 720), "cobre o monitor 21:9 sem borda");
            full.restore(h);
            assert_ne!(GetWindowLongW(h, GWL_STYLE) as u32 & WS_CAPTION.0, 0, "restaurar devolve o título");
            let _ = DestroyWindow(h);
        }
    }

    /// Liga depois de criar a janela: o SDL2 trava mínimo e máximo no tamanho atual quando ela não é redimensionável.
    static LOCK_SIZE: AtomicBool = AtomicBool::new(false);

    unsafe extern "system" fn sdl_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if m == WM_GETMINMAXINFO && LOCK_SIZE.load(SeqCst) {
            let mut r = RECT::default();
            let _ = GetWindowRect(h, &mut r);
            let size = POINT { x: r.right - r.left, y: r.bottom - r.top };
            let mm = &mut *(l.0 as *mut MINMAXINFO);
            (mm.ptMinTrackSize, mm.ptMaxTrackSize, mm.ptMaxSize) = (size, size, size);
            return LRESULT(0);
        }
        DefWindowProcW(h, m, w, l)
    }

    #[test]
    fn jogo_sdl_nao_redimensionavel() {
        let mon = RECT { left: 0, top: 0, right: 1680, bottom: 720 };
        unsafe {
            let class = w!("PrismaTesteSdl");
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(sdl_proc), lpszClassName: class, ..Default::default() });
            let style = WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
            let h = CreateWindowExW(WINDOW_EX_STYLE(0), class, w!("SDL_app"), style, 50, 40, 800, 600, None, None, None, None).unwrap();
            LOCK_SIZE.store(true, SeqCst);
            let mut orig = RECT::default();
            GetWindowRect(h, &mut orig).unwrap();
            let mut full = Fullscreenizer::default();
            assert!(!full.apply_on(h, mon, Fit::Stretch).unwrap().resizable);
            let mut r = RECT::default();
            GetWindowRect(h, &mut r).unwrap();
            assert_eq!((r.left, r.top, r.right, r.bottom), (0, 0, 1680, 720), "cobre o monitor apesar do limite do SDL");
            full.restore(h);
            GetWindowRect(h, &mut r).unwrap();
            assert_eq!((r.left, r.top, r.right, r.bottom), (orig.left, orig.top, orig.right, orig.bottom), "volta ao tamanho original");
            assert_eq!(GetWindowLongW(h, GWL_STYLE) as u32 & style.0, style.0, "devolve o título");
            let _ = DestroyWindow(h);
        }
    }

    #[test]
    fn modo_pelo_nome() {
        for f in Fit::ALL {
            assert_eq!(Fit::parse(f.key()), f);
        }
        assert_eq!(Fit::parse(""), Fit::Aspect, "config antiga mantém a proporção");
    }

    #[test]
    fn restore_all_restores_saved_window() {
        let mon = RECT { left: 0, top: 0, right: 1680, bottom: 720 };
        unsafe {
            let class = w!("PrismaTesteRestoreAll");
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(sdl_proc), lpszClassName: class, ..Default::default() });
            let style = WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
            let h = CreateWindowExW(WINDOW_EX_STYLE(0), class, w!("App"), style, 50, 40, 800, 600, None, None, None, None).unwrap();
            let mut full = Fullscreenizer::default();
            assert!(full.apply_on(h, mon, Fit::Stretch).is_some());
            assert!(full.is_on(h));
            let _ = full.restore_all();
            assert!(!full.is_on(h));
            assert_eq!(GetWindowLongW(h, GWL_STYLE) as u32 & style.0, style.0);
            let _ = DestroyWindow(h);
        }
    }

    #[test]
    fn dwm_frame_compensation() {
        // Margens típicas de sombra invisível no Win11 (7px esquerda/direita/baixo, 0px topo).
        let wr = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let ext = RECT { left: 7, top: 0, right: 1913, bottom: 1073 };
        let comp = compensate_dwm_frame(wr, ext, MON);
        assert_eq!(comp, RECT { left: -7, top: 0, right: 1927, bottom: 1087 });
        // Sem margens invisíveis: mantém `target` intacto.
        assert_eq!(compensate_dwm_frame(MON, MON, MON), MON);
        // Margens absurdas (> 64px, ex. janela parcialmente fora/DWM corrompido): ignora com segurança.
        let bad_ext = RECT { left: 100, top: 0, right: 1820, bottom: 1000 };
        assert_eq!(compensate_dwm_frame(MON, bad_ext, MON), MON);
        // Monitor secundário à direita: expande nas coordenadas dele.
        let m2 = RECT { left: 1920, top: 0, right: 3840, bottom: 1080 };
        let m2_ext = RECT { left: 1928, top: 2, right: 3832, bottom: 1072 };
        assert_eq!(
            compensate_dwm_frame(m2, m2_ext, m2),
            RECT { left: 1912, top: -2, right: 3848, bottom: 1088 }
        );
    }

    #[test]
    fn underclocked_high_hz_detection() {
        assert!(underclocked_high_hz(60, 144));
        assert!(underclocked_high_hz(59, 120));
        assert!(underclocked_high_hz(60, 100));
        assert!(!underclocked_high_hz(60, 75));
        assert!(!underclocked_high_hz(144, 144));
        assert!(!underclocked_high_hz(120, 240));
        assert!(!underclocked_high_hz(0, 144));
    }

    #[test]
    fn ext_config_serde_and_fit_resolution() {
        let mut cfg = FullscreenExtConfig {
            per_app: HashMap::new(),
            auto_game_hz: true,
            battery_60hz: true,
        };
        cfg.per_app.insert(
            "Game.EXE".into(),
            AppFsExt {
                fit_override: Some("integer".into()),
                target_monitor: "\\\\.\\DISPLAY2".into(),
                clip_cursor: true,
            },
        );
        cfg.per_app.insert("empty.exe".into(), AppFsExt::default());

        let json = cfg.to_json();
        let parsed = FullscreenExtConfig::from_json(&json);
        assert!(parsed.auto_game_hz);
        assert!(parsed.battery_60hz);
        assert!(!parsed.per_app.contains_key("empty.exe"), "entradas padrão são podadas");
        let g = app_ext(&parsed, "GAME.exe");
        assert_eq!(g.fit_override.as_deref(), Some("integer"));
        assert_eq!(g.target_monitor, "\\\\.\\DISPLAY2");
        assert!(g.clip_cursor);

        // Resolução de Fit por aplicativo vs global.
        assert_eq!(resolve_app_fit(&parsed, "game.exe", Fit::Aspect), Fit::Integer);
        assert_eq!(resolve_app_fit(&parsed, "other.exe", Fit::Stretch), Fit::Stretch);

        // JSON parcial/antigo usa defaults seguros.
        let partial = FullscreenExtConfig::from_json(r#"{"auto_game_hz": true}"#);
        assert!(partial.auto_game_hz);
        assert!(!partial.battery_60hz);
        assert!(partial.per_app.is_empty());
    }

    #[test]
    fn pending_hz_confirm_expiry_machine() {
        let start = Instant::now();
        let pending = PendingHzConfirm {
            gdi_name: "\\\\.\\DISPLAY1".into(),
            friendly_name: "Monitor 1".into(),
            width: 2560,
            height: 1440,
            prev_hz: 60,
            new_hz: 165,
            deadline: start + Duration::from_secs(HZ_CONFIRM_SECS),
        };
        assert!(!pending.is_expired(start));
        assert_eq!(pending.remaining_secs(start), 15);
        assert_eq!(pending.remaining_secs(start + Duration::from_secs(5)), 10);
        assert!(!pending.is_expired(start + Duration::from_secs(14)));
        assert_eq!(pending.remaining_secs(start + Duration::from_secs(14)), 1);
        assert!(pending.is_expired(start + Duration::from_secs(15)));
        assert_eq!(pending.remaining_secs(start + Duration::from_secs(15)), 0);
        assert!(pending.is_expired(start + Duration::from_secs(20)));
    }

    #[test]
    fn auto_hz_decision_matrix() {
        let rates = [60, 120, 144];
        // Jogo ativo neste monitor + auto_game_hz -> sobe para 144 Hz mesmo na bateria.
        assert_eq!(
            decide_auto_hz(true, true, true, true, true, true, 60, 144, &rates),
            AutoHzTarget::SetHz(144)
        );
        // Jogo ativo no monitor 2: monitor 1 (primário) não sobe nem cai para 60 Hz.
        assert_eq!(
            decide_auto_hz(true, true, false, true, true, true, 60, 144, &rates),
            AutoHzTarget::KeepOriginal
        );
        // Fora do jogo na bateria (monitor primário em 144 Hz) -> desce para 60 Hz.
        assert_eq!(
            decide_auto_hz(true, true, false, false, true, true, 144, 144, &rates),
            AutoHzTarget::SetHz(60)
        );
        // Monitor secundário na bateria -> não reduz.
        assert_eq!(
            decide_auto_hz(true, true, false, false, true, false, 144, 144, &rates),
            AutoHzTarget::KeepOriginal
        );
        // Na tomada fora do jogo -> mantém original.
        assert_eq!(
            decide_auto_hz(true, true, false, false, false, true, 144, 144, &rates),
            AutoHzTarget::KeepOriginal
        );
        // Fallback 59 Hz quando 60 não existe na lista.
        assert_eq!(
            decide_auto_hz(false, true, false, false, true, true, 120, 120, &[59, 120]),
            AutoHzTarget::SetHz(59)
        );
    }

    #[test]
    fn clip_cursor_releases_on_blur_and_restore() {
        let mut full = Fullscreenizer::default();
        full.clipped_for = Some(0x1234);
        full.clipped_rect = Some(MON);
        // Ao perder foco (`follow` com outro HWND), `clipped_for` precisa ser zerado imediatamente.
        full.follow(HWND(0x9999 as *mut _));
        assert_eq!(full.clipped_for, None);
        assert_eq!(full.clipped_rect, None);

        // Também libera ao restaurar especificamente a janela confinada.
        full.clipped_for = Some(0x5678);
        full.clipped_rect = Some(MON);
        full.restore(HWND(0x5678 as *mut _));
        assert_eq!(full.clipped_for, None);
        assert_eq!(full.clipped_rect, None);

        // E libera em `restore_all`.
        full.clipped_for = Some(0x4321);
        full.clipped_rect = Some(MON);
        let _ = full.restore_all();
        assert_eq!(full.clipped_for, None);
        assert_eq!(full.clipped_rect, None);
    }
}

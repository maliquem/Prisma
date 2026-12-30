//! Exportação e importação granular de configurações por função (`.prisma-cfg.zip`).
//!
//! Segurança: usa lista explícita (allowlist) de chaves e arquivos por função, omitindo
//! sempre chaves de API, tokens, identidade P2P, aparelhos pareados e credenciais do Windows.
//! Na leitura de `.zip`, valida nomes contra path traversal e limita tamanhos contra zip-bomb.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use crate::config::{Config, FsApp, HdrGame, RunKey};
use crate::pages::{self, Page};

pub const FORMAT_VERSION: u32 = 1;
const MAX_ARCHIVE_BYTES: usize = 32 * 1024 * 1024;
const MAX_ENTRIES: usize = 512;
const MAX_ENTRY_BYTES: usize = 4 * 1024 * 1024;
const MAX_TOTAL_BYTES: usize = 16 * 1024 * 1024;
const PRE_IMPORT_LAST: &str = "pre_import_last.prisma-cfg.zip";
const MAX_PRE_IMPORT_BACKUPS: usize = 3;
/// Cache do estado de `pre_import_last.prisma-cfg.zip` no diretório padrão (`0=desconhecido, 1=ausente, 2=presente`).
static UNDO_BACKUP_CACHE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Sidecars JSON (`<data_dir>/*.json`) mapeados exatamente para a função dona.
const EXT_JSON_FILES: [(&str, Feature); 19] = [
    ("home_ext.json", Feature::General),
    ("widget_ext.json", Feature::General),
    ("shell_theme.json", Feature::General),
    ("files_state.json", Feature::General),
    ("bar_state.json", Feature::General),
    ("start_state.json", Feature::General),
    ("control_state.json", Feature::General),
    ("calendar_state.json", Feature::General),
    ("wallpaper_state.json", Feature::General),
    ("desktop_layouts.json", Feature::General),
    ("shell_shortcuts.json", Feature::General),
    ("shell_adoption.json", Feature::General),
    ("vdesk_state.json", Feature::General),
    ("shortcuts_ext.json", Feature::Shortcuts),
    ("fullscreen_ext.json", Feature::Fullscreen),
    ("mic_ext.json", Feature::SoundEq),
    ("power_ext.json", Feature::Energy),
    ("capture_ext.json", Feature::Capture),
    ("shaders_ext.json", Feature::Shaders),
];

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Feature {
    General,
    Shortcuts,
    Fullscreen,
    SoundEq,
    MonitorHdr,
    Energy,
    Nvidia,
    Capture,
    Controllers,
    Games,
    Optimize,
    Shaders,
    Reminders,
    Backup,
    Share,
}

impl Feature {
    pub const ALL: [Feature; 15] = [
        Feature::General,
        Feature::Shortcuts,
        Feature::Fullscreen,
        Feature::SoundEq,
        Feature::MonitorHdr,
        Feature::Energy,
        Feature::Nvidia,
        Feature::Capture,
        Feature::Controllers,
        Feature::Games,
        Feature::Optimize,
        Feature::Shaders,
        Feature::Reminders,
        Feature::Backup,
        Feature::Share,
    ];

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|&f| f == self).unwrap_or(0)
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Shortcuts => "shortcuts",
            Self::Fullscreen => "fullscreen",
            Self::SoundEq => "sound_eq",
            Self::MonitorHdr => "monitor_hdr",
            Self::Energy => "energy",
            Self::Nvidia => "nvidia",
            Self::Capture => "capture",
            Self::Controllers => "controllers",
            Self::Games => "games",
            Self::Optimize => "optimize",
            Self::Shaders => "shaders",
            Self::Reminders => "reminders",
            Self::Backup => "backup",
            Self::Share => "share",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::General => "Geral",
            Self::Shortcuts => "Atalhos",
            Self::Fullscreen => "Fullscreen",
            Self::SoundEq => "Som/EQ",
            Self::MonitorHdr => "Monitor/HDR",
            Self::Energy => "Energia",
            Self::Nvidia => "NVIDIA",
            Self::Capture => "Captura",
            Self::Controllers => "Controles",
            Self::Games => "Jogos",
            Self::Optimize => "Otimizar",
            Self::Shaders => "Shaders",
            Self::Reminders => "Lembretes",
            Self::Backup => "Backup (pastas/regras)",
            Self::Share => "Compartilhar (opções)",
        }
    }

    pub fn pages(self) -> &'static [Page] {
        match self {
            Self::General => &[],
            Self::Shortcuts => &[Page::Shortcuts],
            Self::Fullscreen => &[Page::Fullscreen],
            Self::SoundEq => &[Page::Volume],
            Self::MonitorHdr => &[Page::Meter, Page::Hdr],
            Self::Energy => &[Page::Energy],
            Self::Nvidia => &[Page::Nvidia],
            Self::Capture => &[Page::Capture],
            Self::Controllers => &[Page::Controllers],
            Self::Games => &[Page::Games],
            Self::Optimize => &[Page::Optimize],
            Self::Shaders => &[Page::Shaders],
            Self::Reminders => &[Page::Reminders],
            Self::Backup => &[Page::Backup],
            Self::Share => &[Page::Share],
        }
    }
}

/// Chaves de `config.ini` que nunca entram no pacote (segredos, tokens ou estado exclusivo da máquina).
pub const EXCLUDED_INI_KEYS: [&str; 10] = [
    "safe_key",
    "safe_ds_key",
    "safe_claude_key",
    "safe_gpt_key",
    "share_name",
    "always_admin",
    "upd_checked",
    "upd_found",
    "seen_version",
    "plans_rev",
];

pub fn feature_of_ini_key(k: &str) -> Option<Feature> {
    Some(match k {
        "lang"
        | "toast_secs"
        | "update_auto"
        | "welcome"
        | "side_compact"
        | "explorer_menu"
        | "paste_key"
        | "del_key"
        | "tm_hook"
        | "un_restore"
        | "un_silent"
        | "tw_log"
        | "perf_always"
        | "widget_on"
        | "widget_style"
        | "widget_items"
        | "widget_x"
        | "widget_y"
        | "widget_dock"
        | "widget_dock_left"
        | "widget_panel"
        | "search_on"
        | "search_drives"
        | "search_apps"
        | "search_web"
        | "search_engines"
        | "search_cmds"
        | "search_term"
        | "safe_every"
        | "safe_wait"
        | "safe_ais"
        | "hk_force"
        | "hk_explorer"
        | "hk_show"
        | "hk_find"
        | "hk_widget"
        | "funcs_off"
        | "diag_ai_cli"
        | "diag_ai_cmd"
        | "diag_ai_args"
        | "diag_ai_restore_point" => Feature::General,
        "run_key" | "act_key" | "run_key_uac" => Feature::Shortcuts,
        "hk_fullscreen" | "fs_remember" | "fs_fit" | "fs_filter_3d" | "fs_filter_mix" | "fs_filter_2d" | "fs_app" => Feature::Fullscreen,
        "vol_mods"
        | "vol_step"
        | "vol_osd"
        | "snd_keep"
        | "surround_auto"
        | "surround_out"
        | "surround_eq"
        | "surround_rear_db"
        | "snd_app"
        | "eq_app"
        | "eq_dev"
        | "snd_key" => Feature::SoundEq,
        "meter_hdr"
        | "meter_items"
        | "meter_power"
        | "meter_compact"
        | "meter_op_compact"
        | "meter_op_full"
        | "hk_meter_compact"
        | "hk_meter_full"
        | "hk_meter_off"
        | "meter_pos_compact"
        | "meter_pos_full"
        | "hk_log"
        | "meter_log_min"
        | "meter_log_auto"
        | "meter_hide_days"
        | "hk_meter_keys"
        | "meter_need_key"
        | "hk_limit_toggle"
        | "hk_hdr_menu"
        | "hk_limit_up"
        | "hk_limit_down"
        | "meter_game"
        | "hdr_game"
        | "hdr_profile" => Feature::MonitorHdr,
        "power_auto"
        | "plan_game"
        | "plan_rest"
        | "plan_fixed"
        | "on_game"
        | "game_action"
        | "rule_fullscreen"
        | "rule_gpu"
        | "rule_cpu"
        | "rule_library"
        | "load_gpu_pct"
        | "load_gpu_secs"
        | "load_cpu_pct"
        | "load_cpu_secs" => Feature::Energy,
        "nv_game" => Feature::Nvidia,
        "hk_shot"
        | "hk_shot_full"
        | "hk_shot_win"
        | "hk_shot_mon"
        | "hk_record"
        | "hk_record_full"
        | "hk_replay"
        | "cap_dir"
        | "cap_target"
        | "cap_mode"
        | "cap_codec"
        | "cap_hdr"
        | "cap_sys_audio"
        | "cap_mic"
        | "cap_cursor"
        | "shot_hdr"
        | "replay_on"
        | "replay_secs" => Feature::Capture,
        "hk_macro"
        | "pad_notify"
        | "pad_map"
        | "pad_low"
        | "pad_jitter_ms"
        | "pad_speaker"
        | "dsx_udp"
        | "pad_xbox"
        | "pad_xbox_merge"
        | "pad_xbox_game_only"
        | "xbridge_usbip"
        | "pad_radial"
        | "pad_radial_two"
        | "pad_radial_left"
        | "pad_radial_prog"
        | "pad_fixed"
        | "pad_hide"
        | "pad_radial_btn"
        | "pad_radial_ms"
        | "pad_radial_tap"
        | "pad_radial_keep"
        | "pad_reopen_last"
        | "pad_desktop"
        | "pad_osk_two"
        | "pad_osk_letters_right"
        | "pad_osk_dodge"
        | "pad_osk_repeat"
        | "pad_osk_repeat_ms"
        | "pad_radial_ok"
        | "pad_radial_back"
        | "pad_guide"
        | "pad_gamebar_prev" => Feature::Controllers,
        "game" | "game_api" | "profile" => Feature::Games,
        "hk_optimize" | "black" | "white" | "ignored" | "opt_skip" => Feature::Optimize,
        "hk_shader" => Feature::Shaders,
        "files_dest" | "files_notify" => Feature::Share,
        _ => return None,
    })
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Manifest {
    pub version: u32,
    pub app_version: String,
    pub created_unix: u64,
    pub pc_name: String,
    pub functions: Vec<Feature>,
}

#[derive(Clone, Debug)]
pub struct DataDirs {
    pub data: PathBuf,
    pub eq: PathBuf,
    pub share: PathBuf,
    pub share_user: PathBuf,
}

impl DataDirs {
    pub fn system() -> Self {
        Self {
            data: crate::config::data_dir(),
            eq: crate::sys::eq::dir(),
            share: crate::stream::dir(),
            share_user: crate::stream::user_dir(),
        }
    }
}

// --- Leitura e escrita segura de .zip (miniz_oxide) ---

fn crc_table() -> &'static [u32; 256] {
    static T: OnceLock<[u32; 256]> = OnceLock::new();
    T.get_or_init(|| {
        let mut t = [0u32; 256];
        for i in 0..256 {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
            t[i] = c;
        }
        t
    })
}

fn crc32(data: &[u8]) -> u32 {
    let t = crc_table();
    !data.iter().fold(!0u32, |c, &b| t[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8))
}

fn is_forbidden_bundle_name(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    let file = low.rsplit('/').next().unwrap_or(&low);
    matches!(file, "identidade.bin" | "chaves_ia.bin" | "aparelhos.tsv" | "client.json" | "servico.tsv")
        || file.ends_with(".key")
        || file.ends_with(".pem")
        || file.ends_with(".bin")
        || file.ends_with(".dmp")
}

fn safe_zip_name(name: &str) -> Option<&str> {
    if name.is_empty()
        || name.len() > 260
        || name.starts_with('/')
        || name.ends_with('/')
        || name.contains('\\')
        || name.contains(':')
        || name.chars().any(|c| c == '\0' || c.is_control())
    {
        return None;
    }
    for seg in name.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return None;
        }
        let upper = seg.split('.').next().unwrap_or(seg).to_ascii_uppercase();
        if matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || (upper.len() == 4 && (upper.starts_with("COM") || upper.starts_with("LPT")) && upper.as_bytes()[3].is_ascii_digit())
        {
            return None;
        }
    }
    if is_forbidden_bundle_name(name) {
        return None;
    }
    Some(name)
}

fn zip_write(entries: &[(&str, &[u8])]) -> Result<Vec<u8>, String> {
    if entries.len() > MAX_ENTRIES {
        return Err("Muitos arquivos no pacote".into());
    }
    let mut out = Vec::new();
    let mut central = Vec::new();
    for &(name, data) in entries {
        safe_zip_name(name).ok_or_else(|| crate::i18n::tr("Nome inválido no pacote: {}").replace("{}", name))?;
        let crc = crc32(data);
        let comp = miniz_oxide::deflate::compress_to_vec(data, 6);
        let off = u32::try_from(out.len()).map_err(|_| "Pacote grande demais".to_string())?;
        let nlen = u16::try_from(name.len()).map_err(|_| "Nome grande demais".to_string())?;
        let clen = u32::try_from(comp.len()).map_err(|_| "Entrada grande demais".to_string())?;
        let ulen = u32::try_from(data.len()).map_err(|_| "Entrada grande demais".to_string())?;

        // Local file header (flag bit 11 = UTF-8, método 8 = deflate)
        out.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0x0800u16.to_le_bytes());
        out.extend_from_slice(&8u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&clen.to_le_bytes());
        out.extend_from_slice(&ulen.to_le_bytes());
        out.extend_from_slice(&nlen.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&comp);

        central.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0x0800u16.to_le_bytes());
        central.extend_from_slice(&8u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&clen.to_le_bytes());
        central.extend_from_slice(&ulen.to_le_bytes());
        central.extend_from_slice(&nlen.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&off.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let cd_off = u32::try_from(out.len()).map_err(|_| "Pacote grande demais".to_string())?;
    let cd_len = u32::try_from(central.len()).map_err(|_| "Diretório grande demais".to_string())?;
    let count = entries.len() as u16;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_len.to_le_bytes());
    out.extend_from_slice(&cd_off.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    Ok(out)
}

fn u16_le(b: &[u8], off: usize) -> Option<u16> {
    b.get(off..off + 2).and_then(|s| s.try_into().ok()).map(u16::from_le_bytes)
}

fn u32_le(b: &[u8], off: usize) -> Option<u32> {
    b.get(off..off + 4).and_then(|s| s.try_into().ok()).map(u32::from_le_bytes)
}

fn zip_read(bytes: &[u8]) -> Result<HashMap<String, Vec<u8>>, String> {
    if bytes.len() < 22 || bytes.len() > MAX_ARCHIVE_BYTES {
        return Err("Arquivo .zip inválido ou grande demais".into());
    }
    let min_eocd = bytes.len().saturating_sub(22 + u16::MAX as usize);
    let eocd_off = (min_eocd..=bytes.len() - 22)
        .rev()
        .find(|&i| {
            u32_le(bytes, i) == Some(0x0605_4B50)
                && u16_le(bytes, i + 20).is_some_and(|c| i + 22 + c as usize == bytes.len())
        })
        .ok_or_else(|| "Cabeçalho do .zip não encontrado".to_string())?;
    if u16_le(bytes, eocd_off + 4) != Some(0) || u16_le(bytes, eocd_off + 6) != Some(0) {
        return Err("Arquivo .zip em várias partes não suportado".into());
    }
    let total_entries = u16_le(bytes, eocd_off + 10).unwrap_or(0) as usize;
    if total_entries == 0 || total_entries > MAX_ENTRIES {
        return Err("Quantidade inválida de arquivos no .zip".into());
    }
    let cd_size = u32_le(bytes, eocd_off + 12).unwrap_or(0) as usize;
    let cd_off = u32_le(bytes, eocd_off + 16).unwrap_or(0) as usize;
    let cd_end = cd_off.checked_add(cd_size).ok_or_else(|| "Índice do .zip inválido".to_string())?;
    if cd_end > eocd_off {
        return Err("Índice do .zip corrompido".into());
    }

    let mut out = HashMap::with_capacity(total_entries);
    let mut pos = cd_off;
    let mut total_uncomp = 0usize;
    for _ in 0..total_entries {
        if pos + 46 > cd_end || u32_le(bytes, pos) != Some(0x0201_4B50) {
            return Err("Entrada corrompida no índice do .zip".into());
        }
        let flags = u16_le(bytes, pos + 8).unwrap_or(0);
        if flags & 0x0001 != 0 {
            return Err("Arquivo .zip protegido por senha não é suportado".into());
        }
        let method = u16_le(bytes, pos + 10).unwrap_or(0);
        let crc = u32_le(bytes, pos + 16).unwrap_or(0);
        let comp_size = u32_le(bytes, pos + 20).unwrap_or(0) as usize;
        let uncomp_decl = u32_le(bytes, pos + 24).unwrap_or(0) as usize;
        let nlen = u16_le(bytes, pos + 28).unwrap_or(0) as usize;
        let elen = u16_le(bytes, pos + 30).unwrap_or(0) as usize;
        let clen = u16_le(bytes, pos + 32).unwrap_or(0) as usize;
        let local_off = u32_le(bytes, pos + 42).unwrap_or(0) as usize;

        if uncomp_decl > MAX_ENTRY_BYTES || comp_size > MAX_ARCHIVE_BYTES {
            return Err("Arquivo interno passa do limite de segurança".into());
        }
        let name_end = pos + 46 + nlen;
        if name_end + elen + clen > cd_end {
            return Err("Nome cortado no índice do .zip".into());
        }
        let name = std::str::from_utf8(&bytes[pos + 46..name_end]).map_err(|_| "Nome inválido em UTF-8 no .zip".to_string())?;
        if name.ends_with('/') {
            // Ignora entradas explícitas de diretório desde que não tenham traversal.
            let stripped = name.trim_end_matches('/');
            if !stripped.is_empty() && safe_zip_name(stripped).is_none() {
                return Err(crate::i18n::tr("Caminho inválido ou proibido no .zip: {}").replace("{}", name));
            }
            pos = name_end + elen + clen;
            continue;
        }
        let safe_name = safe_zip_name(name).ok_or_else(|| crate::i18n::tr("Caminho inválido ou proibido no .zip: {}").replace("{}", name))?;
        if out.contains_key(safe_name) {
            return Err(crate::i18n::tr("Entrada duplicada no .zip: {}").replace("{}", safe_name));
        }

        if local_off + 30 > cd_off || u32_le(bytes, local_off) != Some(0x0403_4B50) {
            return Err(crate::i18n::tr("Cabeçalho local inválido para {}").replace("{}", safe_name));
        }
        let l_nlen = u16_le(bytes, local_off + 26).unwrap_or(0) as usize;
        let l_elen = u16_le(bytes, local_off + 28).unwrap_or(0) as usize;
        let data_start = local_off.checked_add(30 + l_nlen + l_elen).ok_or_else(|| "Offset inválido no .zip".to_string())?;
        let data_end = data_start.checked_add(comp_size).ok_or_else(|| "Tamanho inválido no .zip".to_string())?;
        if data_end > cd_off {
            return Err(crate::i18n::tr("Dados cortados para {}").replace("{}", safe_name));
        }
        let comp = &bytes[data_start..data_end];
        let budget = MAX_TOTAL_BYTES.saturating_sub(total_uncomp).min(MAX_ENTRY_BYTES);
        let raw = match method {
            0 => {
                if comp.len() > budget {
                    return Err("Conteúdo descompactado passa do limite de segurança".into());
                }
                comp.to_vec()
            }
            8 => miniz_oxide::inflate::decompress_to_vec_with_limit(comp, budget)
                .map_err(|_| crate::i18n::tr("Conteúdo inválido ou acima do limite de segurança (anti zip-bomb)").into_owned())?,
            _ => return Err(crate::i18n::tr("Método de compressão não suportado em {}").replace("{}", safe_name)),
        };
        if raw.len() != uncomp_decl || crc32(&raw) != crc {
            return Err(crate::i18n::tr("Conferência CRC falhou em {}").replace("{}", safe_name));
        }
        total_uncomp = total_uncomp.saturating_add(raw.len());
        out.insert(safe_name.to_string(), raw);
        pos = name_end + elen + clen;
    }
    Ok(out)
}

// --- Resolução automática de caminhos de programas (.exe) ---

#[derive(Clone, Debug)]
pub struct ProgramEntry {
    pub path: String,
    pub install_dir: String,
    pub name: String,
}

#[derive(Clone, Debug, Default)]
pub struct ProgramIndex {
    by_exe: HashMap<String, Vec<ProgramEntry>>,
    install_dirs: Vec<String>,
    known_roots: Vec<String>,
    existing: Option<HashSet<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PathResolve {
    Unchanged,
    Adapted(String),
    Unmatched,
}

fn norm_win(s: &str) -> String {
    s.trim().replace('/', "\\")
}

fn exe_filename(s: &str) -> String {
    norm_win(s).rsplit('\\').next().unwrap_or("").to_ascii_lowercase()
}

fn clean_reg_exe(raw: &str) -> String {
    let s = raw.trim();
    if let Some(rest) = s.strip_prefix('"') {
        return rest.split('"').next().unwrap_or("").trim().to_string();
    }
    let low = s.to_ascii_lowercase();
    if let Some(i) = low.find(".exe") {
        return s[..i + 4].trim().to_string();
    }
    s.split(',').next().unwrap_or("").trim().to_string()
}

fn looks_like_local_program(raw: &str) -> bool {
    let s = raw.trim();
    if s.is_empty() || s.contains("://") || s.starts_with("\\\\") || s.starts_with("//") {
        return false;
    }
    let b = s.as_bytes();
    let has_drive = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/');
    let low = s.to_ascii_lowercase();
    has_drive && (low.ends_with(".exe") || low.ends_with(".com") || low.ends_with(".bat") || low.ends_with(".cmd"))
}

fn looks_like_local_cmd(raw: &str) -> bool {
    let s = raw.trim();
    let exe_part = if let Some(rest) = s.strip_prefix('"') {
        match rest.split_once('"') {
            Some((e, _)) => e.trim(),
            None => return false,
        }
    } else {
        let low = s.to_ascii_lowercase();
        let split = [".exe ", ".com ", ".bat ", ".cmd "]
            .iter()
            .filter_map(|ext| low.find(ext).map(|i| i + 4))
            .min();
        match split {
            Some(i) => s[..i].trim(),
            None => s,
        }
    };
    looks_like_local_program(exe_part)
}

impl ProgramIndex {
    pub fn from_entries(entries: Vec<ProgramEntry>, install_dirs: Vec<String>, known_roots: Vec<String>, existing_override: Option<HashSet<String>>) -> Self {
        let mut by_exe: HashMap<String, Vec<ProgramEntry>> = HashMap::new();
        let mut dirs: Vec<String> = Vec::new();
        let mut seen_dir = HashSet::new();
        for d in install_dirs {
            let clean = norm_win(&d).trim_end_matches('\\').to_string();
            if !clean.is_empty() && seen_dir.insert(clean.to_ascii_lowercase()) {
                dirs.push(clean);
            }
        }
        for e in entries {
            let key = exe_filename(&e.path);
            if !key.is_empty() {
                by_exe.entry(key).or_default().push(e);
            }
        }
        Self { by_exe, install_dirs: dirs, known_roots, existing: existing_override }
    }

    pub fn collect_system() -> Self {
        use crate::sys::reg::{self, Hive};
        let mut entries = Vec::new();
        let mut dirs = Vec::new();

        // 1. Registro Uninstall
        for p in crate::sys::uninstall::list() {
            if !p.location.is_empty() && Path::new(&p.location).is_dir() {
                dirs.push(p.location.clone());
            }
            let exe = clean_reg_exe(&p.icon);
            if exe.to_ascii_lowercase().ends_with(".exe") && Path::new(&exe).is_file() {
                entries.push(ProgramEntry { path: exe, install_dir: p.location, name: p.name });
            }
        }

        // 2. Registro App Paths (HKLM, WOW6432Node e HKCU)
        for (hive, key) in [
            (Hive::Machine, "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\App Paths"),
            (Hive::Machine, "SOFTWARE\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\App Paths"),
            (Hive::User, "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\App Paths"),
        ] {
            for sub in reg::subkeys(hive, key) {
                let full = format!("{key}\\{sub}");
                let Some(val) = reg::text(hive, &full, "") else { continue };
                let exe = clean_reg_exe(&val);
                if exe.to_ascii_lowercase().ends_with(".exe") && Path::new(&exe).is_file() {
                    let install_dir = reg::text(hive, &full, "Path")
                        .or_else(|| Path::new(&exe).parent().map(|d| d.display().to_string()))
                        .unwrap_or_default();
                    entries.push(ProgramEntry { path: exe, install_dir, name: sub });
                }
            }
        }

        // 3. Lojas (Steam / Epic / etc.)
        for g in crate::sys::stores::games() {
            if Path::new(&g.path).is_file() {
                let install_dir = Path::new(&g.path).parent().map(|d| d.display().to_string()).unwrap_or_default();
                entries.push(ProgramEntry { path: g.path, install_dir, name: g.name });
            }
        }

        // 4. Menu Iniciar
        for s in crate::sys::catalog::start_apps() {
            if !s.path.is_empty() && Path::new(&s.path).is_file() {
                let install_dir = Path::new(&s.path).parent().map(|d| d.display().to_string()).unwrap_or_default();
                entries.push(ProgramEntry { path: s.path, install_dir, name: s.name });
            }
        }

        let mut roots = Vec::new();
        for env in ["ProgramFiles", "ProgramFiles(x86)", "LocalAppData", "AppData"] {
            if let Ok(v) = std::env::var(env) {
                if !v.is_empty() {
                    roots.push(v);
                }
            }
        }
        Self::from_entries(entries, dirs, roots, None)
    }

    fn exists(&self, path: &str) -> bool {
        match &self.existing {
            Some(set) => set.contains(&norm_win(path).to_ascii_lowercase()),
            None => Path::new(path).is_file(),
        }
    }

    /// Resolve caminho de `.exe` inexistente no PC atual usando Uninstall/App Paths/Lojas/Menu Iniciar.
    pub fn resolve(&self, orig: &str) -> PathResolve {
        let orig = orig.trim();
        if !looks_like_local_program(orig) {
            return PathResolve::Unchanged;
        }
        let norm = norm_win(orig);
        if self.exists(&norm) {
            return PathResolve::Unchanged;
        }
        let low = norm.to_ascii_lowercase();
        let exe = exe_filename(&norm);

        // 1. Tenta sufixo relativo em diretórios padrão do Windows atual (%ProgramFiles%, etc.)
        for marker in ["\\program files (x86)\\", "\\program files\\", "\\appdata\\local\\", "\\appdata\\roaming\\"] {
            if let Some(idx) = low.find(marker) {
                let rel = &norm[idx + marker.len()..];
                for root in &self.known_roots {
                    let cand = format!("{}\\{rel}", norm_win(root).trim_end_matches('\\'));
                    if self.exists(&cand) {
                        return PathResolve::Adapted(cand);
                    }
                }
            }
        }

        // 2. Tenta sufixo após `steamapps\common\<jogo>\...` ou `<install_dir>\...`
        let segs: Vec<&str> = norm.split('\\').collect();
        if let Some(pos) = segs.iter().position(|s| s.eq_ignore_ascii_case("common")) {
            if pos + 2 < segs.len() {
                let game_dir = segs[pos + 1];
                let rel = segs[pos + 2..].join("\\");
                if let Some(hit) = self
                    .by_exe
                    .get(&exe)
                    .into_iter()
                    .flatten()
                    .find(|e| norm_win(&e.path).to_ascii_lowercase().contains(&format!("\\{}\\{}", game_dir.to_ascii_lowercase(), rel.to_ascii_lowercase())))
                {
                    return PathResolve::Adapted(hit.path.clone());
                }
            }
        }

        // 3. Tenta `<install_dir>\<exe>` ou `<install_dir>\<pai>\<exe>` nos diretórios do Uninstall
        let orig_exe = norm.rsplit('\\').next().unwrap_or(&exe);
        let parent_orig = Path::new(&norm).parent().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let parent_name = parent_orig.to_ascii_lowercase();
        for dir in &self.install_dirs {
            let direct = format!("{dir}\\{orig_exe}");
            if self.exists(&direct) {
                if let Some(hit) = self.by_exe.get(&exe).into_iter().flatten().find(|c| norm_win(&c.path).eq_ignore_ascii_case(&direct)) {
                    return PathResolve::Adapted(hit.path.clone());
                }
                return PathResolve::Adapted(direct);
            }
            if !parent_orig.is_empty() {
                let sub = format!("{dir}\\{parent_orig}\\{orig_exe}");
                if self.exists(&sub) {
                    if let Some(hit) = self.by_exe.get(&exe).into_iter().flatten().find(|c| norm_win(&c.path).eq_ignore_ascii_case(&sub)) {
                        return PathResolve::Adapted(hit.path.clone());
                    }
                    return PathResolve::Adapted(sub);
                }
            }
        }

        // 4. Correspondência direta pelo nome do `.exe` no índice (App Paths, Uninstall, Lojas, Menu Iniciar)
        if let Some(cands) = self.by_exe.get(&exe) {
            if let Some(best) = cands
                .iter()
                .filter(|c| self.exists(&c.path))
                .max_by_key(|c| {
                    let cp = Path::new(&c.path).parent().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
                    let same_parent = usize::from(!parent_name.is_empty() && cp == parent_name);
                    let same_dir_name = usize::from(!parent_name.is_empty() && norm_win(&c.install_dir).to_ascii_lowercase().ends_with(&parent_name));
                    let same_name = usize::from(!parent_name.is_empty() && c.name.to_ascii_lowercase().contains(&parent_name));
                    (same_parent, same_dir_name, same_name)
                })
            {
                return PathResolve::Adapted(best.path.clone());
            }
        }

        PathResolve::Unmatched
    }

    /// Resolve comando com possíveis argumentos (ex.: `"C:\Pasta\app.exe" --flag`), preservando os argumentos.
    pub fn resolve_cmd(&self, raw: &str) -> (String, PathResolve) {
        let s = raw.trim();
        let (exe_part, args) = if let Some(rest) = s.strip_prefix('"') {
            match rest.split_once('"') {
                Some((e, tail)) => (e.trim(), tail.trim()),
                None => return (raw.to_string(), PathResolve::Unchanged),
            }
        } else {
            let low = s.to_ascii_lowercase();
            let split = [".exe ", ".com ", ".bat ", ".cmd "]
                .iter()
                .filter_map(|ext| low.find(ext).map(|i| i + 4))
                .min();
            match split {
                Some(i) => (s[..i].trim(), s[i..].trim()),
                None => (s, ""),
            }
        };
        match self.resolve(exe_part) {
            PathResolve::Adapted(new_exe) => {
                let rebuilt = if args.is_empty() {
                    if new_exe.contains(' ') { format!("\"{new_exe}\"") } else { new_exe.clone() }
                } else {
                    format!("\"{new_exe}\" {args}")
                };
                (rebuilt, PathResolve::Adapted(new_exe))
            }
            other => (raw.to_string(), other),
        }
    }
}

// --- Exportação e Importação ---

#[derive(Clone, Debug, Default)]
pub struct PathReport {
    pub adapted: usize,
    pub unmatched: usize,
    pub adapted_samples: Vec<(String, String)>,
    pub unmatched_samples: Vec<String>,
}

impl PathReport {
    fn record(&mut self, orig: &str, res: &PathResolve, new_val: &str) {
        match res {
            PathResolve::Unchanged => {}
            PathResolve::Adapted(_) => {
                self.adapted += 1;
                if self.adapted_samples.len() < 4 {
                    self.adapted_samples.push((orig.to_string(), new_val.to_string()));
                }
            }
            PathResolve::Unmatched => {
                self.unmatched += 1;
                if self.unmatched_samples.len() < 4 {
                    self.unmatched_samples.push(orig.to_string());
                }
            }
        }
    }
}

fn collect_txt_dir(dir: &Path, zip_prefix: &str, files: &mut Vec<(String, Vec<u8>)>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_file() && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("txt")) {
            let name = e.file_name().to_string_lossy().into_owned();
            let entry = format!("{zip_prefix}/{name}");
            if safe_zip_name(&entry).is_some() {
                if let Ok(b) = std::fs::read(&p) {
                    files.push((entry, b));
                }
            }
        }
    }
}

pub fn export_to_bytes(cfg: &Config, features: &[Feature], dirs: &DataDirs) -> Result<Vec<u8>, String> {
    if features.is_empty() {
        return Err("Escolha pelo menos uma função para exportar".into());
    }
    let want: HashSet<Feature> = features.iter().copied().collect();
    let mut ordered_features: Vec<Feature> = Feature::ALL.iter().copied().filter(|f| want.contains(f)).collect();
    let mut ini_by_feat: HashMap<Feature, String> = HashMap::new();
    for line in cfg.text().lines() {
        let Some((k, _)) = line.split_once('=') else { continue };
        if EXCLUDED_INI_KEYS.contains(&k) {
            continue;
        }
        if let Some(f) = feature_of_ini_key(k) {
            if want.contains(&f) {
                let buf = ini_by_feat.entry(f).or_default();
                buf.push_str(line);
                buf.push('\n');
            }
        }
    }

    let mut owned: Vec<(String, Vec<u8>)> = Vec::new();
    for &f in &ordered_features {
        if let Some(text) = ini_by_feat.remove(&f) {
            if !text.is_empty() {
                owned.push((format!("config/{}.ini", f.id()), text.into_bytes()));
            }
        }
    }

    if want.contains(&Feature::SoundEq) {
        if let Ok(rd) = std::fs::read_dir(&dirs.eq) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if name.starts_with("perfil-") && name.ends_with(".txt") && e.path().is_file() {
                    if let Ok(b) = std::fs::read(e.path()) {
                        owned.push((format!("files/eq/{name}"), b));
                    }
                }
            }
        }
        if let Ok(rd) = std::fs::read_dir(dirs.eq.join("perfis")) {
            for g in rd.flatten() {
                if g.path().is_dir() {
                    let guid = g.file_name().to_string_lossy().into_owned();
                    collect_txt_dir(&g.path(), &format!("files/eq/perfis/{guid}"), &mut owned);
                }
            }
        }
    }
    if want.contains(&Feature::Controllers) {
        collect_txt_dir(&dirs.data.join("perfis"), "files/perfis", &mut owned);
    }
    if want.contains(&Feature::Fullscreen) {
        collect_txt_dir(&dirs.data.join("shaders").join("perfis").join("fullscreenizer"), "files/shaders_fs", &mut owned);
    }
    if want.contains(&Feature::Shaders) {
        let sroot = dirs.data.join("shaders");
        if let Ok(b) = std::fs::read(sroot.join("teclas.txt")) {
            owned.push(("files/shaders/teclas.txt".into(), b));
        }
        collect_txt_dir(&sroot.join("perfis"), "files/shaders/perfis", &mut owned);
        if let Ok(rd) = std::fs::read_dir(&sroot) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_file() && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("slangp")) {
                    if let Ok(b) = std::fs::read(&p) {
                        owned.push((format!("files/shaders/presets/{}", e.file_name().to_string_lossy()), b));
                    }
                }
            }
        }
    }
    if want.contains(&Feature::Reminders) {
        if let Ok(b) = std::fs::read(dirs.data.join("lembretes").join("lembretes.json")) {
            if let Ok(mut st) = serde_json::from_slice::<crate::reminders::RemindersState>(&b) {
                sanitize_reminders_state(&mut st);
                if let Ok(clean) = serde_json::to_vec_pretty(&st) {
                    owned.push(("files/lembretes/lembretes.json".into(), clean));
                }
            }
        }
    }
    if want.contains(&Feature::Backup) {
        if let Ok(b) = std::fs::read(dirs.data.join("backup").join("folders.tsv")) {
            owned.push(("files/backup/folders.tsv".into(), b));
        }
    }
    if want.contains(&Feature::Share) {
        for base in [&dirs.share, &dirs.share_user] {
            let op = base.join("opcoes.txt");
            if let Ok(text) = std::fs::read_to_string(&op) {
                let mut opts = crate::stream::Opts::parse(&text);
                opts.window = (0, 0);
                owned.push(("files/compartilhar/opcoes.txt".into(), opts.text().into_bytes()));
                break;
            }
        }
        if let Ok(text) = std::fs::read_to_string(dirs.share_user.join("cliente.txt")) {
            let opts = crate::stream::ClientOpts::parse(&text);
            owned.push(("files/compartilhar/cliente.txt".into(), opts.text().into_bytes()));
        }
        if let Ok(b) = std::fs::read(dirs.share_user.join("tela_virtual.txt")) {
            owned.push(("files/compartilhar/tela_virtual.txt".into(), b));
        }
    }

    // Sidecars `*_ext.json` persistentes mapeados por função (somente objetos JSON válidos).
    for &(file_name, feat) in &EXT_JSON_FILES {
        if !want.contains(&feat) {
            continue;
        }
        if let Ok(raw) = std::fs::read(dirs.data.join(file_name)) {
            let clean = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&raw);
            if let Ok(val) = serde_json::from_slice::<serde_json::Value>(clean) {
                if val.is_object() {
                    if let Ok(pretty) = serde_json::to_vec_pretty(&val) {
                        owned.push((format!("files/ext/{file_name}"), pretty));
                    }
                }
            }
        }
    }

    if ordered_features.is_empty() {
        return Err("Nenhuma função selecionada".into());
    }
    // Mantém apenas as funções que de fato foram pedidas (mesmo se sem arquivos extras).
    ordered_features.sort_by_key(|f| f.index());
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let pc_name = std::env::var("COMPUTERNAME").unwrap_or_default();
    let manifest = Manifest {
        version: FORMAT_VERSION,
        app_version: crate::sys::update::current().to_string(),
        created_unix: now,
        pc_name,
        functions: ordered_features,
    };
    let manifest_bytes = serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?;
    let mut entries: Vec<(&str, &[u8])> = Vec::with_capacity(owned.len() + 1);
    entries.push(("manifest.json", &manifest_bytes));
    for (k, v) in &owned {
        entries.push((k.as_str(), v.as_slice()));
    }
    zip_write(&entries)
}

fn adapt_path_field(val: &str, index: &ProgramIndex, report: &mut PathReport) -> String {
    match index.resolve(val) {
        PathResolve::Unchanged => val.to_string(),
        PathResolve::Adapted(ref p) => {
            report.record(val, &PathResolve::Adapted(p.clone()), p);
            p.clone()
        }
        PathResolve::Unmatched => {
            report.record(val, &PathResolve::Unmatched, val);
            val.to_string()
        }
    }
}

fn adapt_ini_for_feature(feat: Feature, raw: &str, index: &ProgramIndex, report: &mut PathReport) -> String {
    let mut out = String::new();
    for line in raw.lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        if EXCLUDED_INI_KEYS.contains(&k) || feature_of_ini_key(k) != Some(feat) {
            continue;
        }
        let rewritten = match k {
            "run_key" => RunKey::parse(v).map(|mut r| {
                r.path = adapt_path_field(&r.path, index, report);
                format!("run_key={}", r.line())
            }),
            "fs_app" => FsApp::parse(v).map(|mut a| {
                a.path = adapt_path_field(&a.path, index, report);
                format!("fs_app={}", a.line())
            }),
            "snd_app" => {
                let mut tmp = Config::default();
                tmp.parse_lines(&format!("{line}\n"));
                tmp.snd_apps.pop().map(|mut a| {
                    a.path = adapt_path_field(&a.path, index, report);
                    format!("snd_app={}", a.line())
                })
            }
            "meter_game" => {
                let mut tmp = Config::default();
                tmp.parse_lines(&format!("{line}\n"));
                tmp.meter_games.pop().map(|mut g| {
                    g.path = adapt_path_field(&g.path, index, report);
                    format!("meter_game={}", g.line())
                })
            }
            "hdr_game" => HdrGame::parse(v).map(|mut g| {
                g.path = adapt_path_field(&g.path, index, report);
                format!("hdr_game={}", g.line())
            }),
            "game" => crate::games::Game::parse(v).map(|mut g| {
                g.path = adapt_path_field(&g.path, index, report);
                format!("game={}", g.line())
            }),
            "pad_radial_prog" => {
                let mut tmp = Config::default();
                tmp.parse_lines(&format!("{line}\n"));
                for (_, p) in &mut tmp.pad_radial_prog {
                    if !p.is_empty() {
                        *p = adapt_path_field(p, index, report);
                    }
                }
                let joined = tmp.pad_radial_prog.iter().map(|(n, p)| format!("{n}\t{p}")).collect::<Vec<_>>().join("|");
                Some(format!("pad_radial_prog={joined}"))
            }
            _ => Some(line.to_string()),
        };
        if let Some(l) = rewritten {
            out.push_str(&l);
            out.push('\n');
        }
    }
    out
}

fn adapt_pad_profile(text: &str, index: &ProgramIndex, report: &mut PathReport) -> String {
    let Some(mut p) = crate::sys::remap::Profile::parse(text) else { return text.to_string() };
    let run_indices: HashSet<u8> = p
        .layers
        .iter()
        .flat_map(|l| l.binds.iter().chain(&l.keys))
        .filter_map(|b| match b.out {
            crate::sys::remap::Out::Run(i) => Some(i),
            _ => None,
        })
        .collect();
    for i in run_indices {
        if let Some(s) = p.strings.get_mut(i as usize) {
            if !s.starts_with("http://") && !s.starts_with("https://") {
                *s = adapt_path_field(s, index, report);
            }
        }
    }
    p.to_text()
}

fn adapt_shader_profile(text: &str, index: &ProgramIndex, report: &mut PathReport) -> String {
    let mut p = crate::shader_profile::Profile::parse(text);
    let raw = p.exe.to_string_lossy().into_owned();
    if !raw.is_empty() {
        let next = adapt_path_field(&raw, index, report);
        p.exe = PathBuf::from(next);
    }
    p.text()
}

fn sanitize_reminders_state(st: &mut crate::reminders::RemindersState) {
    st.device_id.clear();
    st.telegram_chat_id.clear();
    st.drive_last_sync = 0;
}

fn adapt_reminders_json(
    raw: &[u8],
    index: &ProgramIndex,
    report: &mut PathReport,
    local_keep: Option<&crate::reminders::RemindersState>,
) -> Option<Vec<u8>> {
    let mut st: crate::reminders::RemindersState = serde_json::from_slice(raw).ok()?;
    sanitize_reminders_state(&mut st);
    if let Some(local) = local_keep {
        st.device_id = local.device_id.clone();
        st.telegram_chat_id = local.telegram_chat_id.clone();
        st.drive_last_sync = local.drive_last_sync;
    }
    for r in &mut st.doc.reminders {
        if r.trigger.kind == crate::reminders::TriggerKind::App && !r.trigger.value.trim().is_empty() {
            let orig = r.trigger.value.clone();
            let (next, res) = index.resolve_cmd(&orig);
            report.record(&orig, &res, &next);
            r.trigger.value = next;
        }
    }
    serde_json::to_vec_pretty(&st).ok()
}

fn adapt_json_value(
    val: &mut serde_json::Value,
    index: &ProgramIndex,
    report: &mut PathReport,
    adapt_cmds: bool,
    lower_keys: bool,
) {
    match val {
        serde_json::Value::String(s) => {
            if looks_like_local_program(s) {
                *s = adapt_path_field(s, index, report);
            } else if adapt_cmds && looks_like_local_cmd(s) {
                let orig = s.clone();
                let (next, res) = index.resolve_cmd(&orig);
                report.record(&orig, &res, &next);
                *s = next;
            }
        }
        serde_json::Value::Array(arr) => {
            for item in arr {
                adapt_json_value(item, index, report, adapt_cmds, lower_keys);
            }
        }
        serde_json::Value::Object(map) => {
            if adapt_cmds {
                let rekeys: Vec<(String, String)> = map
                    .keys()
                    .filter(|k| looks_like_local_program(k))
                    .map(|k| {
                        let mut next = adapt_path_field(k, index, report);
                        if lower_keys {
                            next = norm_win(&next).to_ascii_lowercase();
                        }
                        (k.clone(), next)
                    })
                    .filter(|(old, new)| old != new)
                    .collect();
                for (old, new) in rekeys {
                    if let Some(v) = map.remove(&old) {
                        map.insert(new, v);
                    }
                }
            }
            for v in map.values_mut() {
                adapt_json_value(v, index, report, adapt_cmds, lower_keys);
            }
        }
        _ => {}
    }
}

fn adapt_ext_json(file_name: &str, raw: &[u8], index: &ProgramIndex, report: &mut PathReport) -> Option<Vec<u8>> {
    let clean = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(raw);
    let mut val: serde_json::Value = serde_json::from_slice(clean).ok()?;
    if !val.is_object() {
        return None;
    }
    let adapt_cmds = matches!(file_name, "shortcuts_ext.json" | "fullscreen_ext.json");
    let lower_keys = file_name == "shortcuts_ext.json";
    adapt_json_value(&mut val, index, report, adapt_cmds, lower_keys);
    // Valida esquema tipado na fronteira de confiança antes de gravar no disco.
    let valid = match file_name {
        "home_ext.json" => serde_json::from_value::<crate::pages::home::HomeExt>(val.clone()).is_ok(),
        "widget_ext.json" => serde_json::from_value::<crate::overlays::WidgetExtConfig>(val.clone()).is_ok(),
        "shell_theme.json" => match serde_json::from_value::<crate::shell::theme::ShellThemeStore>(val.clone()) {
            Ok(store) => {
                val = serde_json::to_value(store.sanitized()).ok()?;
                true
            }
            Err(_) => false,
        },
        "files_state.json" => match serde_json::from_value::<crate::files::state::FilesState>(val.clone()) {
            Ok(st) => {
                val = serde_json::to_value(st.sanitized()).ok()?;
                true
            }
            Err(_) => false,
        },
        "bar_state.json" => match serde_json::from_value::<crate::bar::state::BarState>(val.clone()) {
            Ok(st) => {
                val = serde_json::to_value(st.sanitized()).ok()?;
                true
            }
            Err(_) => false,
        },
        "start_state.json" => match serde_json::from_value::<crate::start::state::StartState>(val.clone()) {
            Ok(st) => {
                val = serde_json::to_value(st.sanitized()).ok()?;
                true
            }
            Err(_) => false,
        },
        "control_state.json" => match serde_json::from_value::<crate::control::state::ControlState>(val.clone()) {
            Ok(st) => {
                val = serde_json::to_value(st.sanitized()).ok()?;
                true
            }
            Err(_) => false,
        },
        "calendar_state.json" => match serde_json::from_value::<crate::calendar::state::CalendarState>(val.clone()) {
            Ok(st) => {
                val = serde_json::to_value(st.sanitized()).ok()?;
                true
            }
            Err(_) => false,
        },
        "wallpaper_state.json" => match serde_json::from_value::<crate::shell::wallpaper::WallpaperState>(val.clone()) {
            Ok(st) => {
                val = serde_json::to_value(st.sanitized()).ok()?;
                true
            }
            Err(_) => false,
        },
        "desktop_layouts.json" => match serde_json::from_value::<crate::files::desktop::DesktopLayoutsState>(val.clone()) {
            Ok(st) => {
                val = serde_json::to_value(st.sanitized()).ok()?;
                true
            }
            Err(_) => false,
        },
        "shell_shortcuts.json" => match serde_json::from_value::<crate::shell::win_shortcuts::WinShortcutsConfig>(val.clone()) {
            Ok(st) => {
                val = serde_json::to_value(st.sanitized()).ok()?;
                true
            }
            Err(_) => false,
        },
        "shell_adoption.json" => match serde_json::from_value::<crate::shell::adoption::ShellAdoptionState>(val.clone()) {
            Ok(st) => {
                val = serde_json::to_value(st.sanitized_for_import()).ok()?;
                true
            }
            Err(_) => false,
        },
        "vdesk_state.json" => match serde_json::from_value::<crate::bar::snap_vdesk::VirtualDesktopState>(val.clone()) {
            Ok(st) => {
                val = serde_json::to_value(st.sanitized()).ok()?;
                true
            }
            Err(_) => false,
        },
        "shortcuts_ext.json" => serde_json::from_value::<crate::sys::quick::ShortcutsExt>(val.clone()).is_ok(),
        "fullscreen_ext.json" => serde_json::from_value::<crate::sys::fullscreen::FullscreenExtConfig>(val.clone()).is_ok(),
        "mic_ext.json" => serde_json::from_value::<crate::sys::audio::MicExtConfig>(val.clone()).is_ok(),
        "power_ext.json" => serde_json::from_value::<crate::sys::power::PowerExtConfig>(val.clone()).is_ok(),
        "capture_ext.json" => serde_json::from_value::<crate::capture::CaptureExtConfig>(val.clone()).is_ok(),
        "shaders_ext.json" => serde_json::from_value::<crate::shader_profile::ShadersExtConfig>(val.clone()).is_ok(),
        _ => true,
    };
    if !valid {
        return None;
    }
    serde_json::to_vec_pretty(&val).ok()
}

fn collect_feature_ini_map(text: &str, feat: Feature) -> HashMap<String, Vec<String>> {
    let mut map: HashMap<String, Vec<String>> = HashMap::new();
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        if EXCLUDED_INI_KEYS.contains(&k) || feature_of_ini_key(k) != Some(feat) {
            continue;
        }
        map.entry(k.to_string()).or_default().push(v.to_string());
    }
    map
}

fn count_ini_diff(local_text: &str, incoming_text: &str, feat: Feature) -> usize {
    let loc = collect_feature_ini_map(local_text, feat);
    let inc = collect_feature_ini_map(incoming_text, feat);
    let mut keys: HashSet<&str> = HashSet::with_capacity(loc.len() + inc.len());
    for k in loc.keys() {
        keys.insert(k.as_str());
    }
    for k in inc.keys() {
        keys.insert(k.as_str());
    }
    let mut total = 0usize;
    for k in keys {
        let lv = loc.get(k);
        let iv = inc.get(k);
        if lv == iv {
            continue;
        }
        let mut lc: HashMap<&str, usize> = HashMap::new();
        if let Some(v) = lv {
            for s in v {
                *lc.entry(s.as_str()).or_insert(0) += 1;
            }
        }
        let mut ic: HashMap<&str, usize> = HashMap::new();
        if let Some(v) = iv {
            for s in v {
                *ic.entry(s.as_str()).or_insert(0) += 1;
            }
        }
        let mut loc_only = 0usize;
        let mut inc_only = 0usize;
        for (val, &c) in &lc {
            let o = ic.get(val).copied().unwrap_or(0);
            if c > o {
                loc_only += c - o;
            }
        }
        for (val, &c) in &ic {
            let o = lc.get(val).copied().unwrap_or(0);
            if c > o {
                inc_only += c - o;
            }
        }
        total += loc_only.max(inc_only);
    }
    total
}

fn bytes_differ_on_disk(dest: &Path, expected: &[u8], is_json: bool) -> bool {
    let Ok(existing) = std::fs::read(dest) else { return true };
    if is_json {
        let a = existing.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&existing);
        let b = expected.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(expected);
        if let (Ok(va), Ok(vb)) = (serde_json::from_slice::<serde_json::Value>(a), serde_json::from_slice::<serde_json::Value>(b)) {
            return va != vb;
        }
    }
    existing.as_slice() != expected
}

#[derive(Clone, Debug)]
pub struct ImportPreview {
    pub file_name: String,
    pub manifest: Manifest,
    pub available: [bool; 15],
    pub selected: [bool; 15],
    pub off_features: Vec<Feature>,
    pub per_feature_paths: [PathReport; 15],
    pub paths: PathReport,
    pub feature_changes: [usize; 15],
    pub total_changes: usize,
    pub entries: HashMap<String, Vec<u8>>,
    pub index: ProgramIndex,
}

impl ImportPreview {
    pub fn recompute(&mut self, cfg: &Config) {
        self.off_features.clear();
        self.paths = PathReport::default();
        self.total_changes = 0;
        for f in Feature::ALL {
            let i = f.index();
            if !(self.available[i] && self.selected[i]) {
                continue;
            }
            self.total_changes += self.feature_changes[i];
            if f.pages().iter().any(|&p| !pages::is_on(cfg, p)) {
                self.off_features.push(f);
            }
            let pr = &self.per_feature_paths[i];
            self.paths.adapted += pr.adapted;
            self.paths.unmatched += pr.unmatched;
            for s in &pr.adapted_samples {
                if self.paths.adapted_samples.len() < 4 {
                    self.paths.adapted_samples.push(s.clone());
                }
            }
            for s in &pr.unmatched_samples {
                if self.paths.unmatched_samples.len() < 4 {
                    self.paths.unmatched_samples.push(s.clone());
                }
            }
        }
    }

    pub fn any_selected(&self) -> bool {
        Feature::ALL.iter().any(|f| self.available[f.index()] && self.selected[f.index()])
    }
}

#[derive(Clone, Debug, Default)]
pub struct ApplySummary {
    pub functions: usize,
    pub re_enabled: usize,
    pub paths_adapted: usize,
    pub paths_unmatched: usize,
}

fn feature_of_extra_path(path: &str) -> Option<Feature> {
    if let Some(name) = path.strip_prefix("files/ext/") {
        EXT_JSON_FILES.iter().find(|&&(f, _)| f == name).map(|&(_, feat)| feat)
    } else if path.starts_with("files/eq/") {
        Some(Feature::SoundEq)
    } else if path.starts_with("files/perfis/") {
        Some(Feature::Controllers)
    } else if path.starts_with("files/shaders_fs/") {
        Some(Feature::Fullscreen)
    } else if path.starts_with("files/shaders/") {
        Some(Feature::Shaders)
    } else if path == "files/lembretes/lembretes.json" {
        Some(Feature::Reminders)
    } else if path == "files/backup/folders.tsv" {
        Some(Feature::Backup)
    } else if path.starts_with("files/compartilhar/") {
        Some(Feature::Share)
    } else {
        None
    }
}

#[cfg(test)]
pub fn inspect_zip_bytes(file_name: &str, bytes: &[u8], cfg: &Config, index: &ProgramIndex) -> Result<ImportPreview, String> {
    inspect_zip_bytes_in(file_name, bytes, cfg, &DataDirs::system(), index)
}

pub fn inspect_zip_bytes_in(
    file_name: &str,
    bytes: &[u8],
    cfg: &Config,
    dirs: &DataDirs,
    index: &ProgramIndex,
) -> Result<ImportPreview, String> {
    let entries = zip_read(bytes)?;
    let mraw = entries.get("manifest.json").ok_or_else(|| "O arquivo não tem manifest.json".to_string())?;
    let manifest: Manifest = serde_json::from_slice(mraw).map_err(|_| "manifest.json inválido".to_string())?;
    if manifest.version == 0 || manifest.version > FORMAT_VERSION {
        return Err(crate::i18n::tr("Versão de pacote não suportada: {}").replace("{}", &manifest.version.to_string()));
    }
    if manifest.functions.is_empty() {
        return Err("O pacote não traz nenhuma função".into());
    }

    let mut available = [false; 15];
    for &f in &manifest.functions {
        available[f.index()] = true;
    }
    let selected = available;
    let mut per_feature_paths: [PathReport; 15] = std::array::from_fn(|_| PathReport::default());
    let mut feature_changes = [0usize; 15];
    let local_ini = cfg.text();

    for f in Feature::ALL {
        let idx = f.index();
        if !available[idx] {
            continue;
        }
        let adapted_ini = if let Some(raw) = entries.get(&format!("config/{}.ini", f.id())) {
            let text = String::from_utf8_lossy(raw);
            adapt_ini_for_feature(f, &text, index, &mut per_feature_paths[idx])
        } else {
            String::new()
        };
        feature_changes[idx] += count_ini_diff(&local_ini, &adapted_ini, f);
    }

    for (k, v) in &entries {
        let Some(feat) = feature_of_extra_path(k) else { continue };
        let idx = feat.index();
        if !available[idx] {
            continue;
        }
        if let Some(name) = k.strip_prefix("files/ext/") {
            if let Some(adapted) = adapt_ext_json(name, v, index, &mut per_feature_paths[idx]) {
                if bytes_differ_on_disk(&dirs.data.join(name), &adapted, true) {
                    feature_changes[idx] += 1;
                }
            }
            continue;
        }
        match feat {
            Feature::SoundEq => {
                let rel = k.strip_prefix("files/eq/").unwrap_or("");
                if rel.starts_with("perfil-") && rel.ends_with(".txt") && !rel.contains('/') {
                    let (prof, _) = prisma_eq::Profile::import(&String::from_utf8_lossy(v));
                    if bytes_differ_on_disk(&dirs.eq.join(rel), prof.to_text().as_bytes(), false) {
                        feature_changes[idx] += 1;
                    }
                } else if let Some(rest) = rel.strip_prefix("perfis/") {
                    if let Some((guid, file)) = rest.split_once('/') {
                        if !file.contains('/') && file.ends_with(".txt") && !guid.is_empty() {
                            let (prof, _) = prisma_eq::Profile::import(&String::from_utf8_lossy(v));
                            let name = crate::sys::eq::clean_name(file.strip_suffix(".txt").unwrap_or(file));
                            if !name.is_empty()
                                && bytes_differ_on_disk(&dirs.eq.join("perfis").join(guid).join(format!("{name}.txt")), prof.to_text().as_bytes(), false)
                            {
                                feature_changes[idx] += 1;
                            }
                        }
                    }
                }
            }
            Feature::Controllers => {
                if let Some(name) = k.strip_prefix("files/perfis/") {
                    if !name.contains('/') && name.ends_with(".txt") {
                        let adapted = adapt_pad_profile(&String::from_utf8_lossy(v), index, &mut per_feature_paths[idx]);
                        if let Some(p) = crate::sys::remap::Profile::parse(&adapted) {
                            let file = crate::sys::remap::file_name(&p.name);
                            if bytes_differ_on_disk(&dirs.data.join("perfis").join(file), p.to_text().as_bytes(), false) {
                                feature_changes[idx] += 1;
                            }
                        }
                    }
                }
            }
            Feature::Fullscreen => {
                if let Some(name) = k.strip_prefix("files/shaders_fs/") {
                    if !name.contains('/') && name.ends_with(".txt") {
                        let p = crate::shader_profile::Profile::parse(&String::from_utf8_lossy(v));
                        let dest = dirs.data.join("shaders").join("perfis").join("fullscreenizer").join(name);
                        if bytes_differ_on_disk(&dest, p.text().as_bytes(), false) {
                            feature_changes[idx] += 1;
                        }
                    }
                }
            }
            Feature::Shaders => {
                let sroot = dirs.data.join("shaders");
                if k == "files/shaders/teclas.txt" {
                    let keys = crate::shader_profile::Keys::parse(&String::from_utf8_lossy(v));
                    if bytes_differ_on_disk(&sroot.join("teclas.txt"), keys.text().as_bytes(), false) {
                        feature_changes[idx] += 1;
                    }
                } else if let Some(name) = k.strip_prefix("files/shaders/perfis/") {
                    if !name.contains('/') && name.ends_with(".txt") {
                        let adapted = adapt_shader_profile(&String::from_utf8_lossy(v), index, &mut per_feature_paths[idx]);
                        if bytes_differ_on_disk(&sroot.join("perfis").join(name), adapted.as_bytes(), false) {
                            feature_changes[idx] += 1;
                        }
                    }
                } else if let Some(name) = k.strip_prefix("files/shaders/presets/") {
                    if !name.contains('/') && name.ends_with(".slangp") && bytes_differ_on_disk(&sroot.join(name), v, false) {
                        feature_changes[idx] += 1;
                    }
                }
            }
            Feature::Reminders => {
                let dest = dirs.data.join("lembretes").join("lembretes.json");
                let local = std::fs::read(&dest)
                    .ok()
                    .and_then(|b| serde_json::from_slice::<crate::reminders::RemindersState>(&b).ok());
                if let Some(adapted) = adapt_reminders_json(v, index, &mut per_feature_paths[idx], local.as_ref()) {
                    if bytes_differ_on_disk(&dest, &adapted, true) {
                        feature_changes[idx] += 1;
                    }
                }
            }
            Feature::Backup => {
                if bytes_differ_on_disk(&dirs.data.join("backup").join("folders.tsv"), v, false) {
                    feature_changes[idx] += 1;
                }
            }
            Feature::Share => {
                if k == "files/compartilhar/opcoes.txt" {
                    let mut opts = crate::stream::Opts::parse(&String::from_utf8_lossy(v));
                    opts.window = (0, 0);
                    let target = if dirs.share.join("servico.tsv").exists() { &dirs.share } else { &dirs.share_user };
                    if bytes_differ_on_disk(&target.join("opcoes.txt"), opts.text().as_bytes(), false) {
                        feature_changes[idx] += 1;
                    }
                } else if k == "files/compartilhar/cliente.txt" {
                    let opts = crate::stream::ClientOpts::parse(&String::from_utf8_lossy(v));
                    if bytes_differ_on_disk(&dirs.share_user.join("cliente.txt"), opts.text().as_bytes(), false) {
                        feature_changes[idx] += 1;
                    }
                } else if k == "files/compartilhar/tela_virtual.txt"
                    && bytes_differ_on_disk(&dirs.share_user.join("tela_virtual.txt"), v, false)
                {
                    feature_changes[idx] += 1;
                }
            }
            _ => {}
        }
    }

    let mut preview = ImportPreview {
        file_name: file_name.to_string(),
        manifest,
        available,
        selected,
        off_features: Vec::new(),
        per_feature_paths,
        paths: PathReport::default(),
        feature_changes,
        total_changes: 0,
        entries,
        index: index.clone(),
    };
    preview.recompute(cfg);
    Ok(preview)
}

fn write_safe_parent(path: &Path, data: &[u8]) -> Result<(), String> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    crate::config::write_safe(path, data).map_err(|e| e.to_string())
}

fn prune_pre_import_backups(bdir: &Path, keep: usize) {
    let Ok(rd) = std::fs::read_dir(bdir) else { return };
    let mut stamped: Vec<(u64, String, PathBuf)> = rd
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if !p.is_file() {
                return None;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            if name == PRE_IMPORT_LAST {
                return None;
            }
            let ts = name
                .strip_prefix("pre_import_")?
                .strip_suffix(".prisma-cfg.zip")?
                .parse::<u64>()
                .ok()?;
            Some((ts, name, p))
        })
        .collect();
    stamped.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    for (_, _, old) in stamped.into_iter().skip(keep) {
        let _ = std::fs::remove_file(old);
    }
}

fn save_pre_import_snapshot(cfg: &Config, dirs: &DataDirs) -> Result<(), String> {
    let bytes = export_to_bytes(cfg, &Feature::ALL, dirs)?;
    let bdir = dirs.data.join("backups");
    write_safe_parent(&bdir.join(PRE_IMPORT_LAST), &bytes)?;
    let unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let stamped = bdir.join(format!("pre_import_{unix}.prisma-cfg.zip"));
    write_safe_parent(&stamped, &bytes)?;
    prune_pre_import_backups(&bdir, MAX_PRE_IMPORT_BACKUPS);
    if dirs.data == crate::config::data_dir() {
        UNDO_BACKUP_CACHE.store(2, std::sync::atomic::Ordering::Relaxed);
    }
    Ok(())
}

#[cfg(test)]
pub fn has_undo_backup_in(dirs: &DataDirs) -> bool {
    dirs.data.join("backups").join(PRE_IMPORT_LAST).is_file()
}

pub fn has_undo_backup() -> bool {
    use std::sync::atomic::Ordering;
    match UNDO_BACKUP_CACHE.load(Ordering::Relaxed) {
        1 => false,
        2 => true,
        _ => {
            let exists = crate::config::data_dir().join("backups").join(PRE_IMPORT_LAST).is_file();
            UNDO_BACKUP_CACHE.store(if exists { 2 } else { 1 }, Ordering::Relaxed);
            exists
        }
    }
}

pub fn apply_preview_in(
    preview: &ImportPreview,
    cfg: &mut Config,
    dirs: &DataDirs,
    index: &ProgramIndex,
    re_enable_off: bool,
) -> Result<ApplySummary, String> {
    apply_preview_core(preview, cfg, dirs, index, re_enable_off, true)
}

fn apply_preview_core(
    preview: &ImportPreview,
    cfg: &mut Config,
    dirs: &DataDirs,
    index: &ProgramIndex,
    re_enable_off: bool,
    make_backup: bool,
) -> Result<ApplySummary, String> {
    let selected: HashSet<Feature> = Feature::ALL
        .iter()
        .copied()
        .filter(|f| preview.available[f.index()] && preview.selected[f.index()])
        .collect();
    if selected.is_empty() {
        return Err("Nenhuma função selecionada para importar".into());
    }

    if make_backup {
        save_pre_import_snapshot(cfg, dirs)?;
    }

    // 1. Mescla apenas as chaves das funções selecionadas preservando as demais funções e todos os segredos.
    let mut merged = String::new();
    for line in cfg.text().lines() {
        let Some((k, _)) = line.split_once('=') else { continue };
        if EXCLUDED_INI_KEYS.contains(&k) || feature_of_ini_key(k).is_none_or(|f| !selected.contains(&f)) {
            merged.push_str(line);
            merged.push('\n');
        }
    }
    let mut report = PathReport::default();
    for &f in &Feature::ALL {
        if !selected.contains(&f) {
            continue;
        }
        if let Some(raw) = preview.entries.get(&format!("config/{}.ini", f.id())) {
            merged.push_str(&adapt_ini_for_feature(f, &String::from_utf8_lossy(raw), index, &mut report));
        }
    }

    let mut next = Config::default();
    next.first_run = cfg.first_run;
    next.keep_file = cfg.keep_file;
    next.welcome = cfg.welcome;
    next.always_admin = cfg.always_admin;
    next.upd_checked = cfg.upd_checked;
    next.upd_found = cfg.upd_found.clone();
    next.seen_version = cfg.seen_version.clone();
    next.plans_rev = cfg.plans_rev;
    next.safe_key = cfg.safe_key.clone();
    next.safe_ds_key = cfg.safe_ds_key.clone();
    next.safe_claude_key = cfg.safe_claude_key.clone();
    next.safe_gpt_key = cfg.safe_gpt_key.clone();
    next.parse_lines(&merged);
    if !selected.contains(&Feature::General) {
        next.funcs_off = cfg.funcs_off.clone();
    }

    let mut re_enabled = 0usize;
    if re_enable_off {
        for &f in &selected {
            for &p in f.pages() {
                if !pages::is_on(&next, p) {
                    pages::set_on(&mut next, p, true);
                    re_enabled += 1;
                }
            }
        }
    }
    *cfg = next;

    // 2. Grava os arquivos extras das funções selecionadas (validados e adaptados).
    for (k, v) in &preview.entries {
        let Some(feat) = feature_of_extra_path(k) else { continue };
        if !selected.contains(&feat) || safe_zip_name(k).is_none() {
            continue;
        }
        if let Some(name) = k.strip_prefix("files/ext/") {
            if EXT_JSON_FILES.iter().any(|&(f, _)| f == name) {
                if let Some(adapted) = adapt_ext_json(name, v, index, &mut report) {
                    write_safe_parent(&dirs.data.join(name), &adapted)?;
                }
            }
            continue;
        }
        match feat {
            Feature::SoundEq => {
                let rel = k.strip_prefix("files/eq/").unwrap_or("");
                if rel.starts_with("perfil-") && rel.ends_with(".txt") && !rel.contains('/') {
                    let text = String::from_utf8_lossy(v);
                    let (prof, _) = prisma_eq::Profile::import(&text);
                    write_safe_parent(&dirs.eq.join(rel), prof.to_text().as_bytes())?;
                } else if let Some(rest) = rel.strip_prefix("perfis/") {
                    if let Some((guid, file)) = rest.split_once('/') {
                        if !file.contains('/') && file.ends_with(".txt") {
                            let text = String::from_utf8_lossy(v);
                            let (prof, _) = prisma_eq::Profile::import(&text);
                            let name = crate::sys::eq::clean_name(file.strip_suffix(".txt").unwrap_or(file));
                            if !name.is_empty() && !guid.is_empty() {
                                crate::sys::eq::save_in(&dirs.eq, guid, &name, &prof)?;
                            }
                        }
                    }
                }
            }
            Feature::Controllers => {
                if let Some(name) = k.strip_prefix("files/perfis/") {
                    if !name.contains('/') && name.ends_with(".txt") {
                        let adapted = adapt_pad_profile(&String::from_utf8_lossy(v), index, &mut report);
                        if let Some(p) = crate::sys::remap::Profile::parse(&adapted) {
                            let file = crate::sys::remap::file_name(&p.name);
                            write_safe_parent(&dirs.data.join("perfis").join(file), p.to_text().as_bytes())?;
                        }
                    }
                }
            }
            Feature::Fullscreen => {
                if let Some(name) = k.strip_prefix("files/shaders_fs/") {
                    if !name.contains('/') && name.ends_with(".txt") {
                        let p = crate::shader_profile::Profile::parse(&String::from_utf8_lossy(v));
                        write_safe_parent(&dirs.data.join("shaders").join("perfis").join("fullscreenizer").join(name), p.text().as_bytes())?;
                    }
                }
            }
            Feature::Shaders => {
                let sroot = dirs.data.join("shaders");
                if k == "files/shaders/teclas.txt" {
                    let keys = crate::shader_profile::Keys::parse(&String::from_utf8_lossy(v));
                    keys.save(&sroot.join("teclas.txt")).map_err(|e| e.to_string())?;
                } else if let Some(name) = k.strip_prefix("files/shaders/perfis/") {
                    if !name.contains('/') && name.ends_with(".txt") {
                        let adapted = adapt_shader_profile(&String::from_utf8_lossy(v), index, &mut report);
                        write_safe_parent(&sroot.join("perfis").join(name), adapted.as_bytes())?;
                    }
                } else if let Some(name) = k.strip_prefix("files/shaders/presets/") {
                    if !name.contains('/') && name.ends_with(".slangp") {
                        write_safe_parent(&sroot.join(name), v)?;
                    }
                }
            }
            Feature::Reminders => {
                let dest = dirs.data.join("lembretes").join("lembretes.json");
                let local = std::fs::read(&dest)
                    .ok()
                    .and_then(|b| serde_json::from_slice::<crate::reminders::RemindersState>(&b).ok());
                if let Some(adapted) = adapt_reminders_json(v, index, &mut report, local.as_ref()) {
                    write_safe_parent(&dest, &adapted)?;
                }
            }
            Feature::Backup => {
                write_safe_parent(&dirs.data.join("backup").join("folders.tsv"), v)?;
            }
            Feature::Share => {
                if k == "files/compartilhar/opcoes.txt" {
                    let mut opts = crate::stream::Opts::parse(&String::from_utf8_lossy(v));
                    opts.window = (0, 0);
                    let target = if dirs.share.join("servico.tsv").exists() { &dirs.share } else { &dirs.share_user };
                    write_safe_parent(&target.join("opcoes.txt"), opts.text().as_bytes())?;
                } else if k == "files/compartilhar/cliente.txt" {
                    let opts = crate::stream::ClientOpts::parse(&String::from_utf8_lossy(v));
                    write_safe_parent(&dirs.share_user.join("cliente.txt"), opts.text().as_bytes())?;
                } else if k == "files/compartilhar/tela_virtual.txt" {
                    write_safe_parent(&dirs.share_user.join("tela_virtual.txt"), v)?;
                }
            }
            _ => {}
        }
    }

    Ok(ApplySummary {
        functions: selected.len(),
        re_enabled,
        paths_adapted: report.adapted,
        paths_unmatched: report.unmatched,
    })
}

pub fn undo_last_import_in(cfg: &mut Config, dirs: &DataDirs) -> Result<ApplySummary, String> {
    let path = dirs.data.join("backups").join(PRE_IMPORT_LAST);
    let meta = match std::fs::metadata(&path) {
        Ok(m) => m,
        Err(e) => {
            if e.kind() == std::io::ErrorKind::NotFound && dirs.data == crate::config::data_dir() {
                UNDO_BACKUP_CACHE.store(1, std::sync::atomic::Ordering::Relaxed);
            }
            return Err("Nenhum snapshot anterior encontrado para desfazer".to_string());
        }
    };
    if meta.len() > MAX_ARCHIVE_BYTES as u64 {
        return Err("Snapshot de reversão grande demais".into());
    }
    let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
    let idx = ProgramIndex::default();
    let preview = inspect_zip_bytes_in(PRE_IMPORT_LAST, &bytes, cfg, dirs, &idx)?;
    let summary = apply_preview_core(&preview, cfg, dirs, &idx, false, false)?;
    // Remove sidecars `*_ext.json` que não existiam antes da importação desfeita.
    for &(file_name, _) in &EXT_JSON_FILES {
        if !preview.entries.contains_key(&format!("files/ext/{file_name}")) {
            match std::fs::remove_file(dirs.data.join(file_name)) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => {}
            }
        }
    }
    Ok(summary)
}

/// Estado da aba Exportar em Configurações (`pages::adjust`).
pub struct UiData {
    pub export_sel: [bool; 15],
    pub preview: Option<ImportPreview>,
    pub last_result: Option<ApplySummary>,
    pub loading: bool,
    pub load_slot: std::sync::Arc<std::sync::Mutex<Option<Result<ImportPreview, String>>>>,
}

impl Default for UiData {
    fn default() -> Self {
        Self {
            export_sel: [true; 15],
            preview: None,
            last_result: None,
            loading: false,
            load_slot: Default::default(),
        }
    }
}

impl UiData {
    pub fn selected_features(&self) -> Vec<Feature> {
        Feature::ALL.iter().copied().filter(|f| self.export_sel[f.index()]).collect()
    }

    pub fn set_all_export(&mut self, on: bool) {
        self.export_sel = [on; 15];
    }

    #[cfg(debug_assertions)]
    pub fn fill_test_preview(&mut self, cfg: &mut Config) {
        pages::set_on(cfg, Page::Hdr, false);
        pages::set_on(cfg, Page::Reminders, false);
        let mut available = [false; 15];
        for f in [Feature::Shortcuts, Feature::SoundEq, Feature::MonitorHdr, Feature::Games, Feature::Reminders, Feature::Backup, Feature::Share] {
            available[f.index()] = true;
        }
        let mut per_feature_paths: [PathReport; 15] = std::array::from_fn(|_| PathReport::default());
        per_feature_paths[Feature::Shortcuts.index()] = PathReport {
            adapted: 1,
            unmatched: 0,
            adapted_samples: vec![(r"D:\OldApps\7zFM.exe".into(), r"C:\Program Files\7-Zip\7zFM.exe".into())],
            unmatched_samples: Vec::new(),
        };
        per_feature_paths[Feature::Games.index()] = PathReport {
            adapted: 1,
            unmatched: 1,
            adapted_samples: vec![(r"D:\Steam\steamapps\common\Hades\x64\Hades.exe".into(), r"E:\SteamLibrary\steamapps\common\Hades\x64\Hades.exe".into())],
            unmatched_samples: vec![r"D:\Antigo\NaoInstalado.exe".into()],
        };
        let mut feature_changes = [0usize; 15];
        feature_changes[Feature::Shortcuts.index()] = 2;
        feature_changes[Feature::Games.index()] = 3;
        feature_changes[Feature::Reminders.index()] = 1;
        let mut preview = ImportPreview {
            file_name: "perfil-notebook.prisma-cfg.zip".into(),
            manifest: Manifest {
                version: FORMAT_VERSION,
                app_version: crate::sys::update::current().to_string(),
                created_unix: 1_796_169_600,
                pc_name: "NOTEBOOK-JOGO".into(),
                functions: Feature::ALL.iter().copied().filter(|f| available[f.index()]).collect(),
            },
            available,
            selected: available,
            off_features: Vec::new(),
            per_feature_paths,
            paths: PathReport::default(),
            feature_changes,
            total_changes: 0,
            entries: HashMap::new(),
            index: ProgramIndex::default(),
        };
        preview.recompute(cfg);
        self.preview = Some(preview);
    }
}

/// Fluxo chamado pelos diálogos do Windows (`WM_CFG_EXPORT` / `WM_CFG_IMPORT`).
pub fn export_file(app: &crate::app::App, path: &str) -> Result<usize, String> {
    let feats = app.cfg_ui.selected_features();
    let bytes = export_to_bytes(&app.cfg, &feats, &DataDirs::system())?;
    std::fs::write(path, bytes).map_err(|e| e.to_string())?;
    Ok(feats.len())
}

pub fn load_preview(cfg: &Config, path: &str) -> Result<ImportPreview, String> {
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if meta.len() > MAX_ARCHIVE_BYTES as u64 {
        return Err("Arquivo .prisma-cfg.zip grande demais".into());
    }
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let name = Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string());
    let index = ProgramIndex::collect_system();
    inspect_zip_bytes_in(&name, &bytes, cfg, &DataDirs::system(), &index)
}

pub fn start_load_preview(
    cfg: &Config,
    path: String,
    slot: std::sync::Arc<std::sync::Mutex<Option<Result<ImportPreview, String>>>>,
    hub: isize,
) -> bool {
    let cfg_clone = cfg.clone();
    std::thread::Builder::new()
        .name("cfg-import".into())
        .spawn(move || {
            let res = load_preview(&cfg_clone, &path);
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(res);
            if hub != 0 {
                unsafe {
                    let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                        Some(windows::Win32::Foundation::HWND(hub as *mut _)),
                        crate::app::WM_CFG_IMPORT,
                        windows::Win32::Foundation::WPARAM(1),
                        windows::Win32::Foundation::LPARAM(0),
                    );
                }
            }
        })
        .is_ok()
}

fn sync_after_apply(
    app: &mut crate::app::App,
    dirs: &DataDirs,
    selected: &[bool; 15],
    before: Vec<(Page, bool)>,
    re_enable_off: bool,
    is_undo: bool,
) {
    let is_selected = |f: Feature| selected[f.index()];
    let selected_controllers = is_selected(Feature::Controllers);
    let selected_reminders = is_selected(Feature::Reminders);
    let selected_backup = is_selected(Feature::Backup);
    let selected_volume = is_selected(Feature::SoundEq);
    let selected_general = is_selected(Feature::General);
    let selected_shaders = is_selected(Feature::Shaders);
    let selected_fullscreen = is_selected(Feature::Fullscreen);
    let selected_shortcuts = is_selected(Feature::Shortcuts);
    let selected_energy = is_selected(Feature::Energy);
    let selected_capture = is_selected(Feature::Capture);

    app.cfg.save();

    // Sincroniza motores e serviços de todas as funções cujo estado ligado/desligado mudou.
    for (p, was) in before {
        let now = app.on(p);
        if now != was {
            app.sync_func(p, now);
        }
    }
    if selected_general || re_enable_off {
        crate::i18n::set_lang(app.cfg.lang);
        crate::overlays::set_notice_secs(app.cfg.toast_secs);
        app.sync_explorer_menu();
        app.sync_hook();
        if selected_general {
            match std::fs::read_to_string(dirs.data.join("widget_ext.json")) {
                Ok(raw) => {
                    let clean = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
                    if let Ok(ext) = serde_json::from_str::<crate::overlays::WidgetExtConfig>(clean) {
                        app.widget.set_ext_in_memory(ext);
                    }
                }
                Err(_) if is_undo => app.widget.set_ext_in_memory(Default::default()),
                Err(_) => {}
            }
            crate::pages::home::reload_ext_cache();
            let shell_store = crate::shell::theme::ShellThemeStore::load_from(
                &dirs.data.join(crate::shell::theme::SHELL_THEME_FILE),
            );
            if let Some(shm) = crate::shell::ipc::PrismaShellThemeShm::open_default() {
                let acc = shell_store.active.effective_accent_rgb();
                shm.publish(&shell_store.active, acc, true);
            }
            app.search_sync();
        }
        app.widget.set_visible(app.cfg.widget_on && app.on(Page::Widget));
        app.widget.update(&app.cfg, &app.snap);
    }
    if selected_shortcuts {
        crate::pages::shortcuts::reload_ext_cache(app);
    }
    if selected_fullscreen {
        match std::fs::read_to_string(dirs.data.join("fullscreen_ext.json")) {
            Ok(raw) => {
                let clean = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
                let loaded = crate::sys::fullscreen::FullscreenExtConfig::from_json(clean);
                crate::sys::fullscreen::set_ext_in_memory(loaded);
            }
            Err(_) if is_undo => {
                crate::sys::fullscreen::set_ext_in_memory(Default::default());
            }
            Err(_) => {}
        }
    }
    if selected_energy {
        match std::fs::read_to_string(dirs.data.join("power_ext.json")) {
            Ok(raw) => {
                let clean = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
                if let Ok(ext) = serde_json::from_str::<crate::sys::power::PowerExtConfig>(clean) {
                    crate::sys::power::set_ext_in_memory(ext);
                }
            }
            Err(_) if is_undo => crate::sys::power::set_ext_in_memory(Default::default()),
            Err(_) => {}
        }
        let _ = crate::sys::power::sync_guards(&app.cfg, app.detector.mode);
    }
    if selected_capture {
        let ext = crate::capture::load_ext_config();
        crate::pages::capture::reset_ext_cache(ext);
    }
    app.register_hotkeys();
    app.replay_changed();
    app.apply_pads();
    app.radial.update(&app.cfg);
    if selected_controllers {
        crate::sys::remap::reload();
    }
    if selected_shaders || selected_fullscreen {
        crate::pages::shaders::reload_from_disk();
        crate::pages::shaders::restart();
    }
    if selected_volume || re_enable_off {
        app.eq_sync.invalidate();
        if !app.on(Page::Volume) {
            crate::sys::surround::stop(true);
        } else {
            crate::sys::surround::set_rear_db(app.cfg.surround_rear_db);
        }
        crate::sys::keepalive::set(if app.on(Page::Volume) { app.cfg.snd_keep } else { 0 });
        crate::pages::volume::reload_mic_ext_cache();
        let mic = crate::sys::audio::load_mic_ext();
        crate::sys::audio::configure_auto_duck(mic.auto_duck_enabled, mic.duck_target_pct, mic.duck_threshold_dbfs);
    }
    if selected_reminders {
        crate::reminders::reload_from_disk();
    }
    if selected_backup {
        crate::backup::reload_folders();
    }
    crate::games::forget_extra();
    crate::games::forget_info();
    app.apply_power_choice();
    crate::link::options_changed("");
    app.refresh_page();
    app.invalidate();
}

pub fn apply_preview(app: &mut crate::app::App, re_enable_off: bool) -> Result<ApplySummary, String> {
    let Some(preview) = app.cfg_ui.preview.take() else {
        return Err("Nenhuma prévia aberta".into());
    };
    let selected_mask: [bool; 15] = std::array::from_fn(|i| preview.available[i] && preview.selected[i]);
    let before: Vec<(Page, bool)> = pages::ACTION_PAGES.iter().copied().map(|p| (p, app.on(p))).collect();
    let dirs = DataDirs::system();

    let res = apply_preview_in(&preview, &mut app.cfg, &dirs, &preview.index, re_enable_off);
    let summary = match res {
        Ok(s) => s,
        Err(e) => {
            app.cfg_ui.preview = Some(preview);
            return Err(e);
        }
    };
    sync_after_apply(app, &dirs, &selected_mask, before, re_enable_off, false);
    app.cfg_ui.last_result = Some(summary.clone());
    Ok(summary)
}

pub fn undo_last_import(app: &mut crate::app::App) -> Result<ApplySummary, String> {
    let dirs = DataDirs::system();
    let before: Vec<(Page, bool)> = pages::ACTION_PAGES.iter().copied().map(|p| (p, app.on(p))).collect();
    let summary = undo_last_import_in(&mut app.cfg, &dirs)?;
    let all_mask = [true; 15];
    sync_after_apply(app, &dirs, &all_mask, before, false, true);
    app.cfg_ui.preview = None;
    app.cfg_ui.last_result = Some(summary.clone());
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch_dirs(tag: &str) -> (PathBuf, DataDirs) {
        let root = std::env::temp_dir().join(format!("prisma-bundle-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dirs = DataDirs {
            data: root.join("data"),
            eq: root.join("eq"),
            share: root.join("share"),
            share_user: root.join("share"),
        };
        std::fs::create_dir_all(&dirs.data).unwrap();
        std::fs::create_dir_all(&dirs.eq).unwrap();
        std::fs::create_dir_all(&dirs.share).unwrap();
        (root, dirs)
    }

    #[test]
    fn every_config_key_is_classified_and_secrets_excluded() {
        let cfg = Config::default();
        for line in cfg.text().lines() {
            let k = line.split_once('=').unwrap().0;
            let mapped = feature_of_ini_key(k).is_some();
            let excluded = EXCLUDED_INI_KEYS.contains(&k);
            assert!(mapped ^ excluded, "chave '{k}' deve estar exatamente em whitelist ou excluídos");
        }
        // Chaves de lista (vazias no Default) também precisam estar classificadas.
        for k in [
            "snd_app", "eq_app", "eq_dev", "snd_key", "run_key", "act_key", "meter_game", "hdr_game",
            "hdr_profile", "nv_game", "game", "game_api", "fs_app", "black", "white", "ignored", "opt_skip", "profile",
        ] {
            assert!(feature_of_ini_key(k).is_some(), "chave de lista '{k}' sem função");
        }
        for secret in ["safe_key", "safe_ds_key", "safe_claude_key", "safe_gpt_key", "share_name"] {
            assert!(feature_of_ini_key(secret).is_none());
            assert!(EXCLUDED_INI_KEYS.contains(&secret));
        }
    }

    #[test]
    fn export_omits_all_secrets_and_selective_import_keeps_other_functions() {
        let (root, dirs) = scratch_dirs("secrets");
        // Segredos que não podem jamais entrar no .prisma-cfg.zip
        std::fs::write(dirs.share.join("identidade.bin"), b"SECRET_KEY_BYTES").unwrap();
        std::fs::write(dirs.share.join("aparelhos.tsv"), b"peer_id\tMeuOutroPC\n").unwrap();
        std::fs::write(dirs.share.join("servico.tsv"), b"secret").unwrap();
        std::fs::write(dirs.share.join("opcoes.txt"), "pessoas=4\ncodec=av1\n").unwrap();
        std::fs::write(dirs.share.join("cliente.txt"), "vsync=1\nfps=120\n").unwrap();
        std::fs::create_dir_all(dirs.data.join("backup")).unwrap();
        std::fs::write(dirs.data.join("backup/client.json"), r#"{"installed":{"client_secret":"TOP_SECRET"}}"#).unwrap();
        std::fs::write(dirs.data.join("backup/folders.tsv"), "opts\t4\t16\t2\t50\t10\t1\t0\nfolder\t1\tD:\\Docs\tDocs\t1,0,0,0,0\tm\t0\t\n").unwrap();
        std::fs::create_dir_all(dirs.data.join("lembretes")).unwrap();
        std::fs::write(dirs.data.join("lembretes/identidade.bin"), b"REM_SECRET").unwrap();
        let rem = crate::reminders::RemindersState {
            device_id: "pc1".into(),
            telegram_chat_id: "12345".into(),
            ..Default::default()
        };
        std::fs::write(dirs.data.join("lembretes/lembretes.json"), serde_json::to_vec(&rem).unwrap()).unwrap();

        let mut cfg = Config::default();
        cfg.safe_key = "AIzaSySecretGemini".into();
        cfg.safe_ds_key = "sk-deepseek-secret".into();
        cfg.safe_claude_key = "sk-ant-secret".into();
        cfg.safe_gpt_key = "sk-openai-secret".into();
        cfg.share_names.push(("deadbeef".into(), "PC Secreto".into()));
        cfg.run_keys.push(RunKey { key: crate::config::Hotkey::new(2, 65), admin: true, path: r"C:\Windows\notepad.exe".into() });
        cfg.black.push("discord.exe".into());

        let zip = export_to_bytes(&cfg, &Feature::ALL, &dirs).unwrap();
        let entries = zip_read(&zip).unwrap();
        for (name, data) in &entries {
            let txt = String::from_utf8_lossy(data);
            assert!(!name.contains("identidade") && !name.contains("aparelhos") && !name.contains("client.json") && !name.contains("servico.tsv"), "arquivo secreto vazou: {name}");
            for secret in ["AIzaSySecretGemini", "sk-deepseek-secret", "sk-ant-secret", "sk-openai-secret", "TOP_SECRET", "SECRET_KEY_BYTES", "REM_SECRET", "deadbeef", "MeuOutroPC", "12345", "pc1"] {
                assert!(!txt.contains(secret), "segredo '{secret}' vazou em {name}");
            }
        }
        assert!(entries.contains_key("files/backup/folders.tsv"));
        assert!(entries.contains_key("files/compartilhar/opcoes.txt"));
        assert!(entries.contains_key("files/lembretes/lembretes.json"));

        // Importa SOMENTE Atalhos em um Config que já tem segredos e outra configuração em Otimizar.
        let mut target = Config::default();
        target.safe_key = "MINHA_CHAVE_ATUAL".into();
        target.black.push("meu_app.exe".into());
        let idx = ProgramIndex::default();
        let mut prev = inspect_zip_bytes("teste.prisma-cfg.zip", &zip, &target, &idx).unwrap();
        for f in Feature::ALL {
            prev.selected[f.index()] = f == Feature::Shortcuts;
        }
        prev.recompute(&target);
        let summary = apply_preview_in(&prev, &mut target, &dirs, &idx, false).unwrap();
        assert_eq!(summary.functions, 1);
        assert_eq!(target.run_keys.len(), 1);
        assert_eq!(target.safe_key, "MINHA_CHAVE_ATUAL");
        assert_eq!(target.black, vec!["meu_app.exe"]);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_path_traversal_forbidden_names_and_zip_bomb() {
        // Traversal e nomes proibidos no writer/reader
        assert!(safe_zip_name("../evil.txt").is_none());
        assert!(safe_zip_name("/etc/passwd").is_none());
        assert!(safe_zip_name("a\\b.txt").is_none());
        assert!(safe_zip_name("C:/windows/x.txt").is_none());
        assert!(safe_zip_name("files/CON.txt").is_none());
        assert!(safe_zip_name("files/share/identidade.bin").is_none());
        assert!(safe_zip_name("files/chaves_ia.bin").is_none());
        assert!(safe_zip_name("files/aparelhos.tsv").is_none());

        // Forja um zip onde o header mente dizendo tamanho pequeno, mas o stream deflate expande acima do teto.
        let big = vec![b'A'; MAX_ENTRY_BYTES + 4096];
        let mut bad_zip = zip_write(&[("config/general.ini", &big)]).unwrap();
        // Altera uncomp_size no Central Directory e Local Header para tentar enganar o parser.
        let fake_u32 = 100u32.to_le_bytes();
        bad_zip[22..26].copy_from_slice(&fake_u32);
        let cd_off = bad_zip.len() - 22 - (46 + "config/general.ini".len());
        bad_zip[cd_off + 24..cd_off + 28].copy_from_slice(&fake_u32);
        assert!(zip_read(&bad_zip).is_err());

        // Traversal injetado diretamente no .zip binário
        let mut trav = zip_write(&[("config/general.ini", b"lang=1\n")]).unwrap();
        let needle = b"config/general.ini";
        let repl = b"../evil/config.ini";
        assert_eq!(needle.len(), repl.len());
        for w in 0..=trav.len() - needle.len() {
            if &trav[w..w + needle.len()] == needle {
                trav[w..w + needle.len()].copy_from_slice(repl);
            }
        }
        assert!(zip_read(&trav).is_err());
    }

    #[test]
    fn detects_funcs_off_and_adapts_program_paths() {
        let (root, dirs) = scratch_dirs("adapt");
        let existing_set: HashSet<String> = [
            r"c:\program files\7-zip\7zfm.exe".to_string(),
            r"e:\games\steamapps\common\hades\x64\hades.exe".to_string(),
            r"c:\apps\discord\discord.exe".to_string(),
        ]
        .into_iter()
        .collect();
        let index = ProgramIndex::from_entries(
            vec![
                ProgramEntry { path: r"C:\Program Files\7-Zip\7zFM.exe".into(), install_dir: r"C:\Program Files\7-Zip".into(), name: "7-Zip".into() },
                ProgramEntry { path: r"E:\Games\steamapps\common\Hades\x64\Hades.exe".into(), install_dir: r"E:\Games\steamapps\common\Hades".into(), name: "Hades".into() },
                ProgramEntry { path: r"C:\Apps\Discord\Discord.exe".into(), install_dir: r"C:\Apps\Discord".into(), name: "Discord".into() },
            ],
            vec![r"C:\Apps\Discord".into()],
            vec![r"C:\Program Files".into()],
            Some(existing_set),
        );

        let mut src = Config::default();
        src.run_keys.push(RunKey { key: crate::config::Hotkey::new(2, 65), admin: false, path: r"D:\Tools\7-Zip\7zFM.exe".into() });
        src.games.push(crate::games::Game { name: "Hades".into(), path: r"D:\SteamLibrary\steamapps\common\Hades\x64\Hades.exe".into(), store: "Steam".into(), size: 1 });
        src.games.push(crate::games::Game { name: "Ausente".into(), path: r"Z:\Velho\SumiuParaSempre.exe".into(), store: "".into(), size: 1 });
        let rem = crate::reminders::RemindersState {
            device_id: "old".into(),
            doc: crate::reminders::SyncDoc {
                version: 1,
                reminders: vec![crate::reminders::Reminder {
                    id: "r1".into(),
                    enabled: true,
                    title: "Abrir Discord".into(),
                    kind: "Pessoal".into(),
                    importance: crate::reminders::Importance::Normal,
                    body: "".into(),
                    due_utc: 1000,
                    snoozed_until_utc: None,
                    last_fired_slot: None,
                    last_ack_slot: None,
                    repeat: crate::reminders::Repeat::Once,
                    trigger: crate::reminders::Trigger {
                        kind: crate::reminders::TriggerKind::App,
                        mode: crate::reminders::TriggerMode::Button,
                        value: r#""F:\OutroDisco\Discord\Discord.exe" --minimized"#.into(),
                    },
                    telegram: false,
                    fse: false,
                    fse_override: None,
                    updated_at: 1,
                    updated_by: "old".into(),
                }],
                ..Default::default()
            },
            ..Default::default()
        };
        std::fs::create_dir_all(dirs.data.join("lembretes")).unwrap();
        std::fs::write(dirs.data.join("lembretes/lembretes.json"), serde_json::to_vec(&rem).unwrap()).unwrap();

        let zip = export_to_bytes(&src, &[Feature::Shortcuts, Feature::Games, Feature::Reminders], &dirs).unwrap();

        // PC de destino com Jogos e Lembretes desligados em funcs_off.
        let mut dst = Config::default();
        pages::set_on(&mut dst, Page::Games, false);
        pages::set_on(&mut dst, Page::Reminders, false);

        let prev = inspect_zip_bytes("pc.prisma-cfg.zip", &zip, &dst, &index).unwrap();
        assert_eq!(prev.off_features, vec![Feature::Games, Feature::Reminders]);
        assert_eq!(prev.paths.adapted, 3);
        assert_eq!(prev.paths.unmatched, 1);

        // Simula o PC de destino com seu próprio identificador/Telegram guardados localmente.
        let local_rem = crate::reminders::RemindersState {
            device_id: "pc-atual".into(),
            telegram_chat_id: "local-chat-99".into(),
            drive_last_sync: 777,
            ..Default::default()
        };
        std::fs::write(dirs.data.join("lembretes/lembretes.json"), serde_json::to_vec(&local_rem).unwrap()).unwrap();

        // 1) Importa mantendo desligadas
        let mut dst_keep = dst.clone();
        let s1 = apply_preview_in(&prev, &mut dst_keep, &dirs, &index, false).unwrap();
        assert_eq!((s1.re_enabled, s1.paths_adapted, s1.paths_unmatched), (0, 3, 1));
        assert!(!pages::is_on(&dst_keep, Page::Games));
        assert!(!pages::is_on(&dst_keep, Page::Reminders));
        assert_eq!(dst_keep.run_keys[0].path, r"C:\Program Files\7-Zip\7zFM.exe");
        assert_eq!(dst_keep.games[0].path, r"E:\Games\steamapps\common\Hades\x64\Hades.exe");
        assert_eq!(dst_keep.games[1].path, r"Z:\Velho\SumiuParaSempre.exe");
        let rem_saved: crate::reminders::RemindersState = serde_json::from_slice(&std::fs::read(dirs.data.join("lembretes/lembretes.json")).unwrap()).unwrap();
        assert_eq!(rem_saved.doc.reminders[0].trigger.value, r#""C:\Apps\Discord\Discord.exe" --minimized"#);
        assert_eq!(rem_saved.device_id, "pc-atual");
        assert_eq!(rem_saved.telegram_chat_id, "local-chat-99");
        assert_eq!(rem_saved.drive_last_sync, 777);

        // 2) Importa religando as funções desligadas
        let mut dst_on = dst;
        let s2 = apply_preview_in(&prev, &mut dst_on, &dirs, &index, true).unwrap();
        assert_eq!(s2.re_enabled, 2);
        assert!(pages::is_on(&dst_on, Page::Games));
        assert!(pages::is_on(&dst_on, Page::Reminders));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ext_json_sidecars_export_adapt_reject_malformed_and_undo_restores() {
        let (root, dirs) = scratch_dirs("ext_undo");
        let existing_set: HashSet<String> = [r"c:\program files\7-zip\7zfm.exe".to_string()].into_iter().collect();
        let index = ProgramIndex::from_entries(
            vec![ProgramEntry {
                path: r"C:\Program Files\7-Zip\7zFM.exe".into(),
                install_dir: r"C:\Program Files\7-Zip".into(),
                name: "7-Zip".into(),
            }],
            vec![r"C:\Program Files\7-Zip".into()],
            vec![r"C:\Program Files".into()],
            Some(existing_set),
        );

        // Grava todos os sidecars JSON (incluindo shell_theme.json) no diretório de origem.
        std::fs::write(dirs.data.join("home_ext.json"), r#"{"pinned":["meter"]}"#).unwrap();
        std::fs::write(dirs.data.join("widget_ext.json"), r#"{"opacity":80,"ghost":true}"#).unwrap();
        let mut shell_store = crate::shell::theme::ShellThemeStore::default();
        shell_store
            .create_look(
                "Noite Vidro",
                crate::shell::theme::ShellTheme::from_preset(crate::shell::theme::ShellMaterial::LiquidGlass),
            )
            .unwrap();
        shell_store.apply_look("Noite Vidro");
        std::fs::write(
            dirs.data.join("shell_theme.json"),
            serde_json::to_vec_pretty(&shell_store).unwrap(),
        )
        .unwrap();
        let mut files_st = crate::files::state::FilesState::default();
        files_st.open_folders_in_single_window = false;
        files_st.dual_split_ratio = 0.6;
        std::fs::write(
            dirs.data.join("files_state.json"),
            serde_json::to_vec_pretty(&files_st).unwrap(),
        )
        .unwrap();
        let mut bar_st = crate::bar::state::BarState::default();
        bar_st.dock_edge = crate::bar::state::DockEdge::Left;
        bar_st.auto_hide = crate::bar::state::AutoHideMode::OnWindowTouch;
        std::fs::write(
            dirs.data.join("bar_state.json"),
            serde_json::to_vec_pretty(&bar_st).unwrap(),
        )
        .unwrap();
        let mut start_st = crate::start::state::StartState::default();
        start_st.set_grid_columns(7);
        start_st.all_apps_view = crate::start::state::AllAppsViewMode::Categories;
        start_st.record_run_history("wt.exe");
        std::fs::write(
            dirs.data.join("start_state.json"),
            serde_json::to_vec_pretty(&start_st).unwrap(),
        )
        .unwrap();
        let mut ctrl_st = crate::control::state::ControlState::default();
        ctrl_st.dnd_enabled = true;
        ctrl_st.night_light_kelvin = 3600;
        std::fs::write(
            dirs.data.join("control_state.json"),
            serde_json::to_vec_pretty(&ctrl_st).unwrap(),
        )
        .unwrap();
        let mut cal_st = crate::calendar::state::CalendarState::default();
        cal_st.week_starts_monday = true;
        cal_st.clock_show_seconds = true;
        cal_st.pomodoro_focus_mins = 50;
        std::fs::write(
            dirs.data.join("calendar_state.json"),
            serde_json::to_vec_pretty(&cal_st).unwrap(),
        )
        .unwrap();
        let mut wp_st = crate::shell::wallpaper::WallpaperState::default();
        wp_st.enabled = true;
        wp_st.hdr_paper_white_nits = 220.0;
        std::fs::write(
            dirs.data.join("wallpaper_state.json"),
            serde_json::to_vec_pretty(&wp_st).unwrap(),
        )
        .unwrap();
        let mut desk_st = crate::files::desktop::DesktopLayoutsState::default();
        desk_st.scale = crate::files::desktop::DesktopIconScale::Compact;
        std::fs::write(
            dirs.data.join("desktop_layouts.json"),
            serde_json::to_vec_pretty(&desk_st).unwrap(),
        )
        .unwrap();
        let mut sc_st = crate::shell::win_shortcuts::WinShortcutsConfig::default();
        sc_st.enabled = true;
        std::fs::write(
            dirs.data.join("shell_shortcuts.json"),
            serde_json::to_vec_pretty(&sc_st).unwrap(),
        )
        .unwrap();
        let mut adopt_st = crate::shell::adoption::ShellAdoptionState::default();
        adopt_st.level = crate::shell::adoption::AdoptionLevel::Level3PureShell;
        adopt_st.level3_explicit_opt_in = true;
        std::fs::write(
            dirs.data.join("shell_adoption.json"),
            serde_json::to_vec_pretty(&adopt_st).unwrap(),
        )
        .unwrap();
        let vdesk_st = crate::bar::snap_vdesk::VirtualDesktopState::default();
        std::fs::write(
            dirs.data.join("vdesk_state.json"),
            serde_json::to_vec_pretty(&vdesk_st).unwrap(),
        )
        .unwrap();
        std::fs::write(
            dirs.data.join("shortcuts_ext.json"),
            r#"{"version":1,"run_opts":{"d:\\old\\7zfm.exe":{"args":"\"D:\\Old\\7zFM.exe\" --flag","working_dir":"","window_mode":1,"quake_toggle":false}}}"#,
        )
        .unwrap();
        std::fs::write(dirs.data.join("fullscreen_ext.json"), r#"{"auto_game_hz":true,"battery_60hz":false}"#).unwrap();
        std::fs::write(dirs.data.join("mic_ext.json"), r#"{"sidetone_gain_pct":75,"auto_duck_enabled":true}"#).unwrap();
        std::fs::write(dirs.data.join("power_ext.json"), r#"{"alt_tab_hold_secs":120,"thermal_guard_on":true}"#).unwrap();
        std::fs::write(dirs.data.join("capture_ext.json"), r#"{"image_format":2,"auto_copy_shots":true}"#).unwrap();
        std::fs::write(dirs.data.join("shaders_ext.json"), r#"{"favorites":["crt.slangp"],"recents":[]}"#).unwrap();

        let mut src = Config::default();
        src.lang = 1;
        src.toast_secs = 5;
        let zip = export_to_bytes(&src, &Feature::ALL, &dirs).unwrap();
        let raw_entries = zip_read(&zip).unwrap();
        for &(file_name, _) in &EXT_JSON_FILES {
            assert!(raw_entries.contains_key(&format!("files/ext/{file_name}")), "faltou {file_name}");
        }

        // Simula diretório de destino com configuração local própria.
        let (root_dst, dirs_dst) = scratch_dirs("ext_undo_dst");
        std::fs::write(dirs_dst.data.join("widget_ext.json"), r#"{"opacity":100,"ghost":false}"#).unwrap();
        let mut dst = Config::default();
        dst.lang = 0;
        dst.toast_secs = 3;

        assert!(!has_undo_backup_in(&dirs_dst));
        let prev = inspect_zip_bytes_in("ext.prisma-cfg.zip", &zip, &dst, &dirs_dst, &index).unwrap();
        assert!(prev.total_changes > 0);
        assert!(prev.feature_changes[Feature::General.index()] >= 3); // lang + toast_secs + widget_ext/home_ext
        assert_eq!(prev.per_feature_paths[Feature::Shortcuts.index()].adapted, 2);

        // Aplica importação -> snapshot pre_import_last criado e sidecars gravados/adaptados.
        apply_preview_in(&prev, &mut dst, &dirs_dst, &index, false).unwrap();
        assert!(has_undo_backup_in(&dirs_dst));
        assert_eq!(dst.lang, 1);
        assert_eq!(dst.toast_secs, 5);
        let sc_text = std::fs::read_to_string(dirs_dst.data.join("shortcuts_ext.json")).unwrap();
        assert!(sc_text.contains(r"c:\\program files\\7-zip\\7zfm.exe"));
        assert!(sc_text.contains(r"C:\\Program Files\\7-Zip\\7zFM.exe"));
        let w_after: serde_json::Value = serde_json::from_slice(&std::fs::read(dirs_dst.data.join("widget_ext.json")).unwrap()).unwrap();
        assert_eq!(w_after["opacity"], 80);
        assert!(dirs_dst.data.join("mic_ext.json").exists());
        let bar_after = crate::bar::state::BarState::load_from(&dirs_dst.data.join("bar_state.json"));
        assert_eq!(bar_after.dock_edge, crate::bar::state::DockEdge::Left);
        assert_eq!(bar_after.auto_hide, crate::bar::state::AutoHideMode::OnWindowTouch);
        let start_after = crate::start::state::StartState::load_from(&dirs_dst.data.join("start_state.json"));
        assert_eq!(start_after.grid_columns, 7);
        assert_eq!(start_after.all_apps_view, crate::start::state::AllAppsViewMode::Categories);
        assert_eq!(start_after.run_history, vec!["wt.exe".to_string()]);
        let ctrl_after = crate::control::state::ControlState::load_from(&dirs_dst.data.join("control_state.json"));
        assert!(ctrl_after.dnd_enabled);
        assert_eq!(ctrl_after.night_light_kelvin, 3600);
        let cal_after = crate::calendar::state::CalendarState::load_from(&dirs_dst.data.join("calendar_state.json"));
        assert!(cal_after.week_starts_monday);
        let wp_after = crate::shell::wallpaper::WallpaperState::load_from(&dirs_dst.data.join("wallpaper_state.json"));
        assert!(wp_after.enabled);
        assert!((wp_after.hdr_paper_white_nits - 220.0).abs() < 1e-3);
        let desk_after = crate::files::desktop::DesktopLayoutsState::load_from(&dirs_dst.data.join("desktop_layouts.json"));
        assert_eq!(desk_after.scale, crate::files::desktop::DesktopIconScale::Compact);
        let sc_after = crate::shell::win_shortcuts::WinShortcutsConfig::load_from(&dirs_dst.data.join("shell_shortcuts.json"));
        assert!(sc_after.enabled);
        assert!(sc_after.respect_password_manager_exclusion);
        // Security invariant: importing shell_adoption.json must never auto-elevate to Level 3.
        let adopt_after = crate::shell::adoption::ShellAdoptionState::load_from(&dirs_dst.data.join("shell_adoption.json"));
        assert_eq!(adopt_after.level, crate::shell::adoption::AdoptionLevel::Level1Companion);
        assert!(!adopt_after.level3_explicit_opt_in);
        let vdesk_after = crate::bar::snap_vdesk::VirtualDesktopState::load_from(&dirs_dst.data.join("vdesk_state.json"));
        assert_eq!(vdesk_after.desktops.len(), 3);
        assert!(cal_after.clock_show_seconds);
        assert_eq!(cal_after.pomodoro_focus_mins, 50);

        // Desfaz a última importação -> restaura estado local exato e remove sidecars novos.
        undo_last_import_in(&mut dst, &dirs_dst).unwrap();
        assert_eq!(dst.lang, 0);
        assert_eq!(dst.toast_secs, 3);
        let w_restored: serde_json::Value = serde_json::from_slice(&std::fs::read(dirs_dst.data.join("widget_ext.json")).unwrap()).unwrap();
        assert_eq!(w_restored["opacity"], 100);
        assert!(!dirs_dst.data.join("mic_ext.json").exists(), "sidecar criado só na importação deve sumir no undo");
        assert!(!dirs_dst.data.join("bar_state.json").exists(), "bar_state.json criado só na importação deve sumir no undo");
        assert!(!dirs_dst.data.join("start_state.json").exists(), "start_state.json criado só na importação deve sumir no undo");
        assert!(!dirs_dst.data.join("calendar_state.json").exists(), "calendar_state.json criado só na importação deve sumir no undo");

        // Rejeita JSON malformado, raiz não-objeto ou tipos inválidos sem corromper arquivo existente em disco.
        let mut bad_rep = PathReport::default();
        assert!(adapt_ext_json("power_ext.json", b"{malformed", &index, &mut bad_rep).is_none());
        assert!(adapt_ext_json("power_ext.json", b"[1,2,3]", &index, &mut bad_rep).is_none());
        assert!(adapt_ext_json("widget_ext.json", br#"{"opacity":"bad"}"#, &index, &mut bad_rep).is_none());
        assert!(adapt_ext_json("shell_theme.json", br#"{"active":"bad"}"#, &index, &mut bad_rep).is_none());
        assert!(adapt_ext_json("files_state.json", br#"{"dual_split_ratio":"bad"}"#, &index, &mut bad_rep).is_none());
        assert!(adapt_ext_json("bar_state.json", br#"{"dock_edge":"bad"}"#, &index, &mut bad_rep).is_none());
        assert!(adapt_ext_json("start_state.json", br#"{"grid_columns":"bad"}"#, &index, &mut bad_rep).is_none());
        assert!(adapt_ext_json("start_state.json", br#"{"all_apps_view":"invalid"}"#, &index, &mut bad_rep).is_none());

        // Pruning mantém apenas os 3 backups pre_import_<unix> mais recentes além do pre_import_last.
        let prune_dir = root_dst.join("prune_backups");
        std::fs::create_dir_all(&prune_dir).unwrap();
        std::fs::write(prune_dir.join(PRE_IMPORT_LAST), b"last").unwrap();
        for ts in [100u64, 200, 300, 400, 500] {
            std::fs::write(prune_dir.join(format!("pre_import_{ts}.prisma-cfg.zip")), b"ok").unwrap();
        }
        prune_pre_import_backups(&prune_dir, MAX_PRE_IMPORT_BACKUPS);
        assert!(prune_dir.join(PRE_IMPORT_LAST).exists());
        assert!(!prune_dir.join("pre_import_100.prisma-cfg.zip").exists());
        assert!(!prune_dir.join("pre_import_200.prisma-cfg.zip").exists());
        assert!(prune_dir.join("pre_import_300.prisma-cfg.zip").exists());
        assert!(prune_dir.join("pre_import_400.prisma-cfg.zip").exists());
        assert!(prune_dir.join("pre_import_500.prisma-cfg.zip").exists());

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&root_dst);
    }

    #[test]
    fn shell_theme_bundle_roundtrip_selective_import_and_undo() {
        use crate::shell::theme::{ShellMaterial, ShellTheme, ShellThemeStore, SHELL_THEME_FILE};

        let (root_src, dirs_src) = scratch_dirs("shell_theme_src");
        let (root_dst, dirs_dst) = scratch_dirs("shell_theme_dst");
        let index = ProgramIndex::default();

        // Source machine has custom Saved Looks and active LiquidGlass theme.
        let mut src_store = ShellThemeStore::default();
        let mut glass = ShellTheme::from_preset(ShellMaterial::LiquidGlass);
        glass.bar_opacity = 0.62;
        glass.blur_px = 30;
        src_store.create_look("Obsidian Glass", glass).unwrap();
        src_store.apply_look("Obsidian Glass");
        src_store.save_to(&dirs_src.data.join(SHELL_THEME_FILE)).unwrap();

        // Destination machine has its own Abyssal look.
        let mut dst_store = ShellThemeStore::default();
        dst_store.apply_look("Abyssal");
        dst_store.save_to(&dirs_dst.data.join(SHELL_THEME_FILE)).unwrap();

        let src_cfg = Config::default();
        let mut dst_cfg = Config::default();
        assert_eq!(Feature::ALL.len(), 15);

        // Export only Feature::General -> shell_theme.json must be bundled.
        let zip = export_to_bytes(&src_cfg, &[Feature::General], &dirs_src).unwrap();
        let entries = zip_read(&zip).unwrap();
        assert!(entries.contains_key("files/ext/shell_theme.json"));

        // Inspect & import selectively.
        let prev = inspect_zip_bytes_in("shell.prisma-cfg.zip", &zip, &dst_cfg, &dirs_dst, &index).unwrap();
        assert!(prev.available[Feature::General.index()]);
        apply_preview_in(&prev, &mut dst_cfg, &dirs_dst, &index, false).unwrap();

        let imported = ShellThemeStore::load_from(&dirs_dst.data.join(SHELL_THEME_FILE));
        assert_eq!(imported.active.material, ShellMaterial::LiquidGlass);
        assert_eq!(imported.active.blur_px, 30);
        assert!(imported.looks.iter().any(|l| l.name == "Obsidian Glass"));

        // 1-click Undo restores destination's Abyssal theme cleanly.
        undo_last_import_in(&mut dst_cfg, &dirs_dst).unwrap();
        let undone = ShellThemeStore::load_from(&dirs_dst.data.join(SHELL_THEME_FILE));
        assert_eq!(undone.active.material, ShellMaterial::Abyssal);
        assert!(undone.looks.is_empty());

        let _ = std::fs::remove_dir_all(&root_src);
        let _ = std::fs::remove_dir_all(&root_dst);
    }
}

//! Saúde dos caches de shaders (NVIDIA DXCache/GLCache/NV_Cache, DirectX D3DSCache, Steam)
//! e leitura/validação de `vrrFrameSplitBehavior` na chave de classe do driver NVIDIA.
//! Zero injeção; nunca segue junções/reparse points.

use std::path::{Path, PathBuf};
use std::time::{Instant, UNIX_EPOCH};

use super::reg::{self, Hive};

pub const DISPLAY_CLASS_KEY: &str = "SYSTEM\\CurrentControlSet\\Control\\Class\\{4d36e968-e325-11ce-bfc1-08002be10318}";
pub const VRR_SPLIT_VALUE: &str = "vrrFrameSplitBehavior";
/// Padrão do driver NVIDIA (dispara dobra LFC mais cedo, perto de 58–65 FPS).
pub const VRR_SPLIT_DEFAULT: u32 = 0x8000_0055;
/// Bit 16 ligado: espera o limite inferior real de VRR antes de dobrar quadros (reduz cintilação OLED/VRR).
pub const VRR_SPLIT_LOWEST_LFC: u32 = 0x8001_0055;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DirStats {
    pub bytes: u64,
    pub files: u32,
    pub newest_epoch_s: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NvDisplayReg {
    pub subkey: String,
    pub desc: String,
    pub driver_version: String,
    pub driver_date: String,
    pub driver_date_epoch_s: Option<u64>,
    pub vrr_frame_split: Option<u32>,
}

/// Caminho seguro dos caches de shader do usuário em `%LOCALAPPDATA%`.
pub fn local_app_data() -> PathBuf {
    super::known_folder(&windows::Win32::UI::Shell::FOLDERID_LocalAppData)
}

pub fn nv_dx_cache_dir() -> PathBuf {
    local_app_data().join("NVIDIA\\DXCache")
}

pub fn nv_gl_cache_dir() -> PathBuf {
    local_app_data().join("NVIDIA\\GLCache")
}

pub fn nv_legacy_cache_dir() -> PathBuf {
    local_app_data().join("NVIDIA Corporation\\NV_Cache")
}

pub fn d3ds_cache_dir() -> PathBuf {
    local_app_data().join("D3DSCache")
}

pub fn amd_dx_cache_dir() -> PathBuf {
    local_app_data().join("AMD\\DxCache")
}

pub fn amd_gl_cache_dir() -> PathBuf {
    local_app_data().join("AMD\\GLCache")
}

/// Varre uma pasta de cache com limite de entradas e tempo, sem seguir reparse points/junções.
pub fn scan_dir_stats(root: &Path, max_entries: usize, deadline: Instant) -> DirStats {
    let mut out = DirStats::default();
    if !root.is_dir() || super::is_link(root) {
        return out;
    }
    let mut seen = 0usize;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if seen >= max_entries || Instant::now() >= deadline {
            break;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for entry in rd.flatten() {
            seen += 1;
            if seen > max_entries || Instant::now() >= deadline {
                break;
            }
            let p = entry.path();
            if super::is_link(&p) {
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                stack.push(p);
            } else {
                out.bytes = out.bytes.saturating_add(meta.len());
                out.files = out.files.saturating_add(1);
                if let Ok(m) = meta.modified() {
                    if let Ok(d) = m.duration_since(UNIX_EPOCH) {
                        out.newest_epoch_s = out.newest_epoch_s.max(d.as_secs());
                    }
                }
            }
        }
    }
    out
}

/// Soma somente leitura de `<SteamLib>\steamapps\shadercache` em todas as bibliotecas Steam.
pub fn scan_steam_shadercache(max_entries: usize, deadline: Instant) -> DirStats {
    let mut total = DirStats::default();
    let libs = super::stores::steam_libraries();
    if libs.is_empty() {
        return total;
    }
    let per_lib = (max_entries / libs.len()).max(500);
    for lib in libs {
        if Instant::now() >= deadline {
            break;
        }
        let st = scan_dir_stats(&lib.join("steamapps\\shadercache"), per_lib, deadline);
        total.bytes = total.bytes.saturating_add(st.bytes);
        total.files = total.files.saturating_add(st.files);
        total.newest_epoch_s = total.newest_epoch_s.max(st.newest_epoch_s);
    }
    total
}

/// Confere formato estrito de subchave de classe de vídeo (`0000`..`9999`).
pub fn is_valid_display_subkey(sub: &str) -> bool {
    sub.len() == 4 && sub.bytes().all(|b| b.is_ascii_digit())
}

/// Confere se a subchave pertence a um driver NVIDIA antes de qualquer escrita em HKLM.
pub fn is_nvidia_display_subkey(sub: &str) -> bool {
    if !is_valid_display_subkey(sub) {
        return false;
    }
    let full = format!("{DISPLAY_CLASS_KEY}\\{sub}");
    reg::text(Hive::Machine, &full, "ProviderName")
        .is_some_and(|p| p.to_ascii_lowercase().contains("nvidia"))
}

/// Localiza a subchave ativa do adaptador NVIDIA em `Control\Class\{4d36e968-...}`.
pub fn find_nvidia_display_reg() -> Option<NvDisplayReg> {
    for sub in reg::subkeys(Hive::Machine, DISPLAY_CLASS_KEY) {
        if !is_valid_display_subkey(&sub) {
            continue;
        }
        let full = format!("{DISPLAY_CLASS_KEY}\\{sub}");
        let Some(prov) = reg::text(Hive::Machine, &full, "ProviderName") else { continue };
        if !prov.to_ascii_lowercase().contains("nvidia") {
            continue;
        }
        let desc = reg::text(Hive::Machine, &full, "DriverDesc").unwrap_or_default();
        if desc.is_empty() {
            continue;
        }
        let driver_version = reg::text(Hive::Machine, &full, "DriverVersion").unwrap_or_default();
        let driver_date = reg::text(Hive::Machine, &full, "DriverDate").unwrap_or_default();
        let driver_date_epoch_s = parse_driver_date_epoch(&driver_date);
        let vrr_frame_split = reg::dword(Hive::Machine, &full, VRR_SPLIT_VALUE);
        return Some(NvDisplayReg {
            subkey: sub,
            desc,
            driver_version,
            driver_date,
            driver_date_epoch_s,
            vrr_frame_split,
        });
    }
    None
}

pub fn vrr_split_is_lowest(val: Option<u32>) -> bool {
    val == Some(VRR_SPLIT_LOWEST_LFC)
}

/// Converte `DriverDate` do registro (`MM-DD-YYYY` ou `M-D-YYYY`) em segundos Unix aproximados (UTC 00:00).
pub fn parse_driver_date_epoch(raw: &str) -> Option<u64> {
    let mut parts = raw.trim().split('-');
    let month: u32 = parts.next()?.parse().ok()?;
    let day: u32 = parts.next()?.parse().ok()?;
    let year: i32 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) || !(1990..=2100).contains(&year) {
        return None;
    }
    // Fórmula civil de Howard Hinnant (dias desde 1970-01-01).
    let y = year - i32::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u32;
    let m = month as i32 + if month > 2 { -3 } else { 9 };
    let doy = (153 * m as u32 + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era as i64 * 146_097 + doe as i64 - 719_468;
    (days >= 0).then_some(days as u64 * 86_400)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_display_subkey_strictly() {
        assert!(is_valid_display_subkey("0000"));
        assert!(is_valid_display_subkey("0012"));
        assert!(!is_valid_display_subkey("000"));
        assert!(!is_valid_display_subkey("00000"));
        assert!(!is_valid_display_subkey("000a"));
        assert!(!is_valid_display_subkey("..\\x"));
    }

    #[test]
    fn parses_windows_driver_date_to_epoch() {
        // 2026-01-01 00:00:00 UTC = 1767225600
        assert_eq!(parse_driver_date_epoch("1-1-2026"), Some(1_767_225_600));
        assert_eq!(parse_driver_date_epoch("01-01-2026"), Some(1_767_225_600));
        assert!(parse_driver_date_epoch("13-01-2026").is_none());
        assert!(parse_driver_date_epoch("bad").is_none());
    }

    #[test]
    fn scans_temp_cache_stats_without_following_links() {
        let base = std::env::temp_dir().join(format!("prisma_sc_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("sub")).unwrap();
        std::fs::write(base.join("a.bin"), vec![0u8; 1024]).unwrap();
        std::fs::write(base.join("sub\\b.bin"), vec![0u8; 2048]).unwrap();
        let st = scan_dir_stats(&base, 100, Instant::now() + std::time::Duration::from_secs(2));
        assert_eq!(st.bytes, 3072);
        assert_eq!(st.files, 2);
        assert!(st.newest_epoch_s > 1_600_000_000);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn recognizes_vrr_split_lowest_flag() {
        assert!(!vrr_split_is_lowest(None));
        assert!(!vrr_split_is_lowest(Some(VRR_SPLIT_DEFAULT)));
        assert!(vrr_split_is_lowest(Some(VRR_SPLIT_LOWEST_LFC)));
    }
}

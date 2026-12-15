//! Empacotamento e instalação assistida da extensão do navegador (Chromium e Firefox),
//! com pareamento automático via `prisma-config.json` e Native Messaging (`com.prisma.downloads`).

use std::ffi::OsStr;
use std::io::{Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use windows::core::PCWSTR;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegGetValueW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
    HKEY_LOCAL_MACHINE, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_SZ,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub const NATIVE_HOST_NAME: &str = "com.prisma.downloads";
pub const CHROMIUM_EXT_ID: &str = "egponnkalioblncjigcckkecbonahkjg";
pub const FIREFOX_EXT_ID: &str = "prisma-dl@prisma.local";

const MANIFEST_CHROMIUM: &str = include_str!("../../extensions/prisma-dl/manifest.json");
const BACKGROUND_JS: &str = include_str!("../../extensions/prisma-dl/background.js");
const CONTENT_JS: &str = include_str!("../../extensions/prisma-dl/content.js");
const POPUP_HTML: &str = include_str!("../../extensions/prisma-dl/popup.html");
const POPUP_CSS: &str = include_str!("../../extensions/prisma-dl/popup.css");
const POPUP_JS: &str = include_str!("../../extensions/prisma-dl/popup.js");
const ICON_16: &[u8] = include_bytes!("../../extensions/prisma-dl/icons/icon16.png");
const ICON_32: &[u8] = include_bytes!("../../extensions/prisma-dl/icons/icon32.png");
const ICON_48: &[u8] = include_bytes!("../../extensions/prisma-dl/icons/icon48.png");
const ICON_128: &[u8] = include_bytes!("../../extensions/prisma-dl/icons/icon128.png");

const CHROMIUM_HOST_KEYS: [&str; 5] = [
    r"Software\Google\Chrome\NativeMessagingHosts\com.prisma.downloads",
    r"Software\Microsoft\Edge\NativeMessagingHosts\com.prisma.downloads",
    r"Software\BraveSoftware\Brave-Browser\NativeMessagingHosts\com.prisma.downloads",
    r"Software\Vivaldi\NativeMessagingHosts\com.prisma.downloads",
    r"Software\Opera Software\Opera Stable\NativeMessagingHosts\com.prisma.downloads",
];

const FIREFOX_HOST_KEYS: [&str; 3] = [
    r"Software\Mozilla\NativeMessagingHosts\com.prisma.downloads",
    r"Software\LibreWolf\NativeMessagingHosts\com.prisma.downloads",
    r"Software\Floorp\NativeMessagingHosts\com.prisma.downloads",
];

pub fn extension_root() -> PathBuf {
    crate::config::data_dir().join("extension")
}

/// Trata protocolo Native Messaging de Chrome/Edge/Firefox antes de abrir a interface gráfica.
pub fn handle_native_messaging_if_invoked() -> bool {
    let is_native = std::env::args().any(|a| {
        a == "--native-msg"
            || a.starts_with(&format!("chrome-extension://{CHROMIUM_EXT_ID}"))
            || a == FIREFOX_EXT_ID
            || a.ends_with("com.prisma.downloads.firefox.json")
    });
    if !is_native {
        return false;
    }

    let mut stdin = std::io::stdin().lock();
    let mut len_buf = [0u8; 4];
    if stdin.read_exact(&mut len_buf).is_err() {
        return true;
    }
    let len = (u32::from_le_bytes(len_buf) as usize).min(64 * 1024);
    if len > 0 {
        let mut req_buf = vec![0u8; len];
        let _ = stdin.read_exact(&mut req_buf);
    }

    let (port, token) = super::token_for_native_host();
    let payload = serde_json::json!({
        "ok": true,
        "port": port,
        "token": token,
    })
    .to_string();
    let bytes = payload.as_bytes();
    let out_len = (bytes.len() as u32).to_le_bytes();
    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(&out_len);
    let _ = stdout.write_all(bytes);
    let _ = stdout.flush();
    true
}

fn firefox_manifest_json() -> Result<String, String> {
    let mut v: serde_json::Value =
        serde_json::from_str(MANIFEST_CHROMIUM).map_err(|e| format!("manifest inválido: {e}"))?;
    if let Some(obj) = v.as_object_mut() {
        obj.remove("key");
        obj.insert(
            "background".into(),
            serde_json::json!({ "scripts": ["background.js"] }),
        );
        obj.insert(
            "browser_specific_settings".into(),
            serde_json::json!({
                "gecko": {
                    "id": FIREFOX_EXT_ID,
                    "strict_min_version": "109.0"
                }
            }),
        );
    }
    serde_json::to_string_pretty(&v).map_err(|e| format!("serializar manifest Firefox: {e}"))
}

fn write_common_assets(dir: &Path, config_json: &str) -> Result<(), String> {
    let icons = dir.join("icons");
    std::fs::create_dir_all(&icons).map_err(|e| format!("criar pasta extensão: {e}"))?;
    let files: [(&str, &[u8]); 10] = [
        ("prisma-config.json", config_json.as_bytes()),
        ("background.js", BACKGROUND_JS.as_bytes()),
        ("content.js", CONTENT_JS.as_bytes()),
        ("popup.html", POPUP_HTML.as_bytes()),
        ("popup.css", POPUP_CSS.as_bytes()),
        ("popup.js", POPUP_JS.as_bytes()),
        ("icons/icon16.png", ICON_16),
        ("icons/icon32.png", ICON_32),
        ("icons/icon48.png", ICON_48),
        ("icons/icon128.png", ICON_128),
    ];
    for (rel, data) in files {
        std::fs::write(dir.join(rel), data).map_err(|e| format!("gravar {rel}: {e}"))?;
    }
    Ok(())
}

/// Materializa pastas prontas da extensão (Chromium + Firefox `.xpi`/unpacked) e registra Native Messaging.
pub fn prepare_packages_at(root: &Path, port: u16, token: &str, register_hosts: bool) -> Result<(PathBuf, PathBuf, PathBuf), String> {
    std::fs::create_dir_all(root).map_err(|e| format!("criar pasta base: {e}"))?;
    let cfg_json = serde_json::json!({ "port": port, "token": token }).to_string();

    let chr_dir = root.join("chromium");
    write_common_assets(&chr_dir, &cfg_json)?;
    std::fs::write(chr_dir.join("manifest.json"), MANIFEST_CHROMIUM)
        .map_err(|e| format!("gravar manifest Chromium: {e}"))?;

    let ff_dir = root.join("firefox");
    write_common_assets(&ff_dir, &cfg_json)?;
    let ff_manifest = firefox_manifest_json()?;
    std::fs::write(ff_dir.join("manifest.json"), &ff_manifest)
        .map_err(|e| format!("gravar manifest Firefox: {e}"))?;

    let xpi_path = root.join("prisma-dl-firefox.xpi");
    let xpi_entries: [(&str, &[u8]); 11] = [
        ("manifest.json", ff_manifest.as_bytes()),
        ("prisma-config.json", cfg_json.as_bytes()),
        ("background.js", BACKGROUND_JS.as_bytes()),
        ("content.js", CONTENT_JS.as_bytes()),
        ("popup.html", POPUP_HTML.as_bytes()),
        ("popup.css", POPUP_CSS.as_bytes()),
        ("popup.js", POPUP_JS.as_bytes()),
        ("icons/icon16.png", ICON_16),
        ("icons/icon32.png", ICON_32),
        ("icons/icon48.png", ICON_48),
        ("icons/icon128.png", ICON_128),
    ];
    write_stored_zip(&xpi_path, &xpi_entries).map_err(|e| format!("empacotar .xpi: {e}"))?;

    if register_hosts {
        if let Ok(exe) = std::env::current_exe() {
            let exe_str = exe.to_string_lossy();
            let chr_host = root.join("com.prisma.downloads.chromium.json");
            let chr_json = serde_json::json!({
                "name": NATIVE_HOST_NAME,
                "description": "Prisma Downloads Native Host",
                "path": exe_str.as_ref(),
                "type": "stdio",
                "allowed_origins": [format!("chrome-extension://{CHROMIUM_EXT_ID}/")]
            });
            let _ = std::fs::write(&chr_host, serde_json::to_string_pretty(&chr_json).unwrap_or_default());
            for sub in CHROMIUM_HOST_KEYS {
                set_reg_sz_default(HKEY_CURRENT_USER, sub, &chr_host.to_string_lossy());
            }

            let ff_host = root.join("com.prisma.downloads.firefox.json");
            let ff_json = serde_json::json!({
                "name": NATIVE_HOST_NAME,
                "description": "Prisma Downloads Native Host",
                "path": exe_str.as_ref(),
                "type": "stdio",
                "allowed_extensions": [FIREFOX_EXT_ID]
            });
            let _ = std::fs::write(&ff_host, serde_json::to_string_pretty(&ff_json).unwrap_or_default());
            for sub in FIREFOX_HOST_KEYS {
                set_reg_sz_default(HKEY_CURRENT_USER, sub, &ff_host.to_string_lossy());
            }
        }
    }

    Ok((chr_dir, ff_dir, xpi_path))
}

pub fn install_chromium(hwnd: HWND, port: u16, token: &str) -> Result<String, String> {
    let (chr_dir, _, _) = prepare_packages_at(&extension_root(), port, token, true)?;
    let _ = crate::capture::copy_text(hwnd, &chr_dir.to_string_lossy());

    const CANDIDATES: [(&str, &str, &str); 5] = [
        ("chrome.exe", "Chrome", "chrome://extensions"),
        ("msedge.exe", "Edge", "edge://extensions"),
        ("brave.exe", "Brave", "brave://extensions"),
        ("vivaldi.exe", "Vivaldi", "vivaldi://extensions"),
        ("opera.exe", "Opera", "opera://extensions"),
    ];
    for (exe, name, ext_url) in CANDIDATES {
        if let Some(bin) = find_browser_exe(exe) {
            if launch_browser_url(&bin, ext_url) {
                return Ok(format!(
                    "{name} aberto em {ext_url} (token automático). Ative 'Modo do desenvolvedor' → 'Carregar sem compactação' → Ctrl+V no caminho copiado."
                ));
            }
        }
    }
    let _ = crate::sys::quick::open_as_user(&chr_dir.to_string_lossy());
    Ok(format!(
        "Pasta copiada e aberta ({}). Carregue em chrome://extensions (Modo desenvolvedor); o token já vai automático.",
        chr_dir.display()
    ))
}

pub fn install_firefox(hwnd: HWND, port: u16, token: &str) -> Result<String, String> {
    let (_, ff_dir, xpi_path) = prepare_packages_at(&extension_root(), port, token, true)?;
    let manifest = ff_dir.join("manifest.json");
    let _ = crate::capture::copy_text(hwnd, &manifest.to_string_lossy());

    const CANDIDATES: [(&str, &str); 4] = [
        ("firefox.exe", "Firefox"),
        ("librewolf.exe", "LibreWolf"),
        ("floorp.exe", "Floorp"),
        ("zen.exe", "Zen"),
    ];
    for (exe, name) in CANDIDATES {
        if let Some(bin) = find_browser_exe(exe) {
            if launch_browser_url(&bin, "about:debugging#/runtime/this-firefox") {
                return Ok(format!(
                    "{name} aberto em about:debugging (token automático). Clique em 'Carregar extensão temporária…' → Ctrl+V (manifest.json) ou arraste prisma-dl-firefox.xpi em Dev/Nightly/forks."
                ));
            }
        }
    }
    let _ = crate::sys::quick::open_as_user(&xpi_path.parent().unwrap_or(&ff_dir).to_string_lossy());
    Ok(format!(
        "Pacote Firefox pronto em {} (token automático). Carregue manifest.json em about:debugging#/runtime/this-firefox.",
        ff_dir.display()
    ))
}

fn launch_browser_url(bin: &Path, url: &str) -> bool {
    if crate::startup::is_elevated() {
        let exe = bin.to_string_lossy();
        let dir = bin.parent().map(|p| p.to_string_lossy()).unwrap_or_default();
        return crate::sys::quick::run_as_user(
            &exe,
            url,
            &dir,
            windows::Win32::System::Threading::PROCESS_CREATION_FLAGS(0),
        );
    }
    Command::new(bin).creation_flags(CREATE_NO_WINDOW).arg(url).spawn().is_ok()
}

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

fn set_reg_sz_default(root: HKEY, subkey: &str, val: &str) {
    unsafe {
        let mut key = HKEY::default();
        let sk = wide(subkey);
        if RegCreateKeyExW(root, PCWSTR(sk.as_ptr()), None, None, REG_OPTION_NON_VOLATILE, KEY_SET_VALUE, None, &mut key, None).is_ok() {
            let v = wide(val);
            let bytes = std::slice::from_raw_parts(v.as_ptr() as *const u8, v.len() * 2);
            let _ = RegSetValueExW(key, PCWSTR::null(), None, REG_SZ, Some(bytes));
            let _ = RegCloseKey(key);
        }
    }
}

fn read_app_path(root: HKEY, exe: &str) -> Option<PathBuf> {
    let sub = wide(&format!(r"Software\Microsoft\Windows\CurrentVersion\App Paths\{exe}"));
    let mut buf = [0u16; 520];
    let mut len = (buf.len() * 2) as u32;
    let ok = unsafe {
        RegGetValueW(
            root,
            PCWSTR(sub.as_ptr()),
            PCWSTR::null(),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut _),
            Some(&mut len),
        )
    }
    .is_ok();
    if !ok || len < 2 {
        return None;
    }
    let chars = (len as usize / 2).saturating_sub(1);
    let s = String::from_utf16_lossy(&buf[..chars]);
    let trimmed = s.trim().trim_matches('"');
    let p = PathBuf::from(trimmed);
    p.is_file().then_some(p)
}

fn find_browser_exe(exe: &str) -> Option<PathBuf> {
    if let Some(p) = read_app_path(HKEY_CURRENT_USER, exe).or_else(|| read_app_path(HKEY_LOCAL_MACHINE, exe)) {
        return Some(p);
    }
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let pf = std::env::var_os("ProgramFiles").map(PathBuf::from);
    let pf86 = std::env::var_os("ProgramFiles(x86)").map(PathBuf::from);
    let rels: &[&str] = match exe {
        "chrome.exe" => &[r"Google\Chrome\Application\chrome.exe"],
        "msedge.exe" => &[r"Microsoft\Edge\Application\msedge.exe"],
        "brave.exe" => &[r"BraveSoftware\Brave-Browser\Application\brave.exe"],
        "vivaldi.exe" => &[r"Vivaldi\Application\vivaldi.exe"],
        "opera.exe" => &[r"Opera\opera.exe", r"Programs\Opera\opera.exe"],
        "firefox.exe" => &[r"Mozilla Firefox\firefox.exe"],
        "librewolf.exe" => &[r"LibreWolf\librewolf.exe"],
        "floorp.exe" => &[r"Ablaze Floorp\floorp.exe"],
        "zen.exe" => &[r"Zen Browser\zen.exe"],
        _ => &[],
    };
    for base in [local, pf, pf86].into_iter().flatten() {
        for r in rels {
            let p = base.join(r);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

/// Empacota entradas sem compressão (Stored) em memória como ZIP padrão.
pub(crate) fn build_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for &(name, data) in entries {
        let nb = name.as_bytes();
        let off = out.len() as u32;
        let crc = crc32(data);
        let sz = data.len() as u32;

        // Local file header
        out.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0x5421u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&sz.to_le_bytes());
        out.extend_from_slice(&sz.to_le_bytes());
        out.extend_from_slice(&(nb.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(nb);
        out.extend_from_slice(data);

        // Central directory header
        central.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0x5421u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&sz.to_le_bytes());
        central.extend_from_slice(&sz.to_le_bytes());
        central.extend_from_slice(&(nb.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&off.to_le_bytes());
        central.extend_from_slice(nb);
    }

    let cd_off = out.len() as u32;
    let cd_size = central.len() as u32;
    out.extend_from_slice(&central);

    // End of central directory
    out.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_off.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());

    out
}

pub(crate) fn write_stored_zip(path: &Path, entries: &[(&str, &[u8])]) -> std::io::Result<()> {
    std::fs::write(path, build_stored_zip(entries))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gera_pacotes_chromium_firefox_e_xpi_validos() {
        let root = std::env::temp_dir().join(format!("prisma-ext-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (chr, ff, xpi) = prepare_packages_at(&root, 17890, "token_teste_0123456789abcdef", false).unwrap();

        assert!(chr.join("icons/icon128.png").is_file());
        assert!(chr.join("content.js").is_file());
        let chr_cfg: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(chr.join("prisma-config.json")).unwrap()).unwrap();
        assert_eq!(chr_cfg["token"], "token_teste_0123456789abcdef");

        let ff_man: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(ff.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(ff_man["browser_specific_settings"]["gecko"]["id"], FIREFOX_EXT_ID);
        assert!(ff_man["key"].is_null());
        assert!(xpi.is_file());
        let xpi_bytes = std::fs::read(&xpi).unwrap();
        assert!(xpi_bytes.starts_with(b"PK\x03\x04"));

        let _ = std::fs::remove_dir_all(&root);
    }
}

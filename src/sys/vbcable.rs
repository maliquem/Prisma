//! VB-CABLE (VB-Audio, donationware de terceiros): o cabo de som virtual onde o host toca o
//! microfone de quem assiste (`stream/mic.rs`); os programas do host ouvem o CABLE Output como
//! microfone. Não vem no instalador do Prisma. Com o consentimento na tela, o Prisma baixa o pacote
//! da página oficial, confere a soma e abre o instalador da VB-Audio, onde a pessoa clica em
//! Install Driver. Remover abre o mesmo instalador (Remove Driver) e só aparece se foi o Prisma que
//! instalou. Mesmo padrão da ponte VIIPER (`xbridge.rs`) e da tela virtual (`vdd.rs`).

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub use super::xbridge::Stage;

const URL: &str = "https://download.vb-audio.com/Download_CABLE/VBCABLE_Driver_Pack46.zip";
/// SHA-256 do pacote 46 (31/10/2026). A VB-Audio não publica a soma: tirada do download oficial em 18/11/2026.
const SUM: &str = "bc44e8974191a5a2427d6c979e2dab08dbb09925f3f435dfa2f0ba3e45b6eb90";
/// SHA-256 do instalador de 64 bits que vem no pacote (assinado por BUREL VINCENT, o autor).
const SETUP_SUM: &str = "734c35dfa6d98f48782a451633ceb471166ec70d60482fd89a1123d0ee3c4f41";
/// Começo do nome da saída do cabo no Windows: "CABLE Input (VB-Audio Virtual Cable)".
const INPUT: &str = "CABLE Input";
/// Código PnP `CM_PROB_NEED_RESTART` (14): driver pede reinício do Windows para concluir.
const CM_PROB_NEED_RESTART_CODE: u32 = 14;

/// O id do Windows do CABLE Input, se o VB-CABLE está instalado e ligado.
pub fn input_id() -> Option<String> {
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    super::audio::devices(false).into_iter().find(|d| d.name.starts_with(INPUT)).map(|d| d.id)
}

fn present() -> bool {
    input_id().is_some()
}

/// Formato atual `(canais, taxa_hz, mascara)` do `CABLE Input`.
pub fn cable_input_format() -> Option<(u16, u32, u32)> {
    let id = input_id()?;
    super::audio::endpoint_mix_format(&id)
}

/// Validação estrita de GUID (36 chars `8-4-4-4-12` hex + traços) para CLI elevado `--surround-cable-71=`.
pub fn valid_guid(g: &str) -> bool {
    if g.len() != 36 {
        return false;
    }
    for (i, b) in g.bytes().enumerate() {
        let is_dash = matches!(i, 8 | 13 | 18 | 23);
        if is_dash {
            if b != b'-' {
                return false;
            }
        } else if !b.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

/// Configura `CABLE Input` para 8 canais 7.1 (`0x63F`) a `48 000 Hz`.
/// Se `IPolicyConfig` retornar acesso negado, aciona fallback elevado `--surround-cable-71=<guid>`.
pub fn ensure_71_48k() -> Result<(u16, u32, u32), String> {
    let id = input_id().ok_or_else(|| "VB-CABLE não encontrado".to_string())?;
    match super::audio::configure_endpoint_71_48k(&id) {
        Ok(fmt) => Ok(fmt),
        Err(e) if e.starts_with("ACCESS_DENIED") => {
            let guid = super::eq::guid_of(&id);
            if !valid_guid(&guid) {
                return Err(e);
            }
            if crate::startup::run_elevated_wait(&format!("--surround-cable-71={guid}")) == Some(0) {
                if let Some(fmt) = cable_input_format() {
                    if (fmt.0 == 8 && fmt.1 == 48_000 && fmt.2 == 0x063F)
                        || (fmt.0 >= 6 && fmt.1 == 48_000)
                    {
                        return Ok(fmt);
                    }
                }
            }
            Err("Não foi possível configurar o CABLE Input em 7.1 (48 kHz)".into())
        }
        Err(e) => Err(e),
    }
}

/// Cópia de administrador (`--surround-cable-71=<guid>`): configura somente o `CABLE Input` em 7.1 48 kHz.
pub fn run_arg() -> Option<i32> {
    let guid = std::env::args()
        .find_map(|a| a.strip_prefix("--surround-cable-71=").map(str::to_string))?;
    if !valid_guid(&guid) {
        return Some(3);
    }
    let Some(id) = input_id() else {
        return Some(3);
    };
    if !super::eq::guid_of(&id).eq_ignore_ascii_case(&guid) {
        return Some(3);
    }
    Some(match super::audio::configure_endpoint_71_48k(&id) {
        Ok(_) => 0,
        Err(e) => {
            crate::config::log(&format!("--surround-cable-71={guid}: {e}"));
            3
        }
    })
}

/// O pacote conferido fica guardado: marca que o Prisma instalou e serve ao Remover.
/// Enquanto houver reinício pendente específico do VB-CABLE na sessão atual de boot, a marca é preservada.
fn kept() -> PathBuf {
    crate::config::data_dir().join("compartilhar").join("vbcable.zip")
}

/// Marca de reinício pendente escopada exclusivamente ao VB-CABLE e à sessão de boot atual.
fn reboot_marker_path() -> PathBuf {
    crate::config::data_dir().join("compartilhar").join("vbcable.reboot")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RebootAction {
    Install,
    Remove,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RebootMarker {
    action: RebootAction,
    boot_epoch_secs: u64,
    uptime_secs: u64,
}

fn current_boot_clock() -> (u64, u64) {
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let up_secs = unsafe { windows::Win32::System::SystemInformation::GetTickCount64() } / 1000;
    (now_secs.saturating_sub(up_secs), up_secs)
}

fn format_reboot_marker(m: RebootMarker) -> String {
    let act = match m.action {
        RebootAction::Install => "install",
        RebootAction::Remove => "remove",
    };
    format!("{act}|{}|{}", m.boot_epoch_secs, m.uptime_secs)
}

fn parse_reboot_marker(raw: &str) -> Option<RebootMarker> {
    let mut parts = raw.trim().split('|');
    let action = match parts.next()? {
        "install" => RebootAction::Install,
        "remove" => RebootAction::Remove,
        _ => return None,
    };
    let boot_epoch_secs: u64 = parts.next()?.parse().ok()?;
    let uptime_secs: u64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(RebootMarker {
        action,
        boot_epoch_secs,
        uptime_secs,
    })
}

/// Determina se a marca de reinício ainda pertence à mesma sessão de boot do Windows.
/// Qualquer reinício do PC reinicia o uptime (`cur_up < saved_up`) ou desloca `boot_epoch_secs`.
fn is_same_boot_session(saved_boot: u64, saved_up: u64, cur_boot: u64, cur_up: u64) -> bool {
    cur_up.saturating_add(2) >= saved_up && cur_boot.abs_diff(saved_boot) <= 30
}

/// Avalia se um marcador de reinício do VB-CABLE ainda exige reinício dado o estado atual.
fn evaluate_reboot_marker(marker: RebootMarker, cur_boot: u64, cur_up: u64, cable_present: bool) -> bool {
    if !is_same_boot_session(marker.boot_epoch_secs, marker.uptime_secs, cur_boot, cur_up) {
        return false;
    }
    match marker.action {
        RebootAction::Install => !cable_present,
        RebootAction::Remove => cable_present,
    }
}

fn write_reboot_marker(action: RebootAction) {
    let path = reboot_marker_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let (boot_epoch_secs, uptime_secs) = current_boot_clock();
    let txt = format_reboot_marker(RebootMarker {
        action,
        boot_epoch_secs,
        uptime_secs,
    });
    let _ = crate::config::write_safe(&path, txt.as_bytes());
}

fn clear_reboot_marker() {
    let _ = std::fs::remove_file(reboot_marker_path());
}

/// Identifica exclusivamente nós PnP do driver VB-CABLE (nunca confunde com Windows Update ou outros drivers).
fn is_vbcable_pnp_node(instance_id: &str, friendly_name: &str) -> bool {
    let id = instance_id.to_ascii_uppercase();
    let name = friendly_name.to_ascii_lowercase();
    id.contains("VBAUDIOVAC")
        || id.contains("VBCABLE")
        || name.contains("vb-audio virtual cable")
        || name.contains("vb-cable")
        || name.contains("cable input (vb-audio")
        || name.contains("cable output (vb-audio")
}

/// Consulta exclusivamente o status PnP (`CM_PROB_NEED_RESTART` = 14) dos nós de driver do VB-CABLE.
fn pnp_vbcable_needs_restart() -> bool {
    use windows::core::PCWSTR;
    use windows::Win32::Devices::DeviceAndDriverInstallation::*;
    use windows::Win32::Devices::Properties::*;
    use windows::Win32::Foundation::DEVPROPKEY;

    unsafe fn dev_prop_string(set: HDEVINFO, dev: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<String> {
        let mut ptype = DEVPROPTYPE(0);
        let mut need = 0u32;
        let _ = SetupDiGetDevicePropertyW(set, dev, key, &mut ptype, None, Some(&mut need), 0);
        if need < 2 || need > 4096 {
            return None;
        }
        let mut buf = vec![0u8; need as usize];
        if SetupDiGetDevicePropertyW(set, dev, key, &mut ptype, Some(&mut buf), Some(&mut need), 0).is_err() {
            return None;
        }
        let wide: Vec<u16> = buf
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&w| w != 0)
            .collect();
        if wide.is_empty() {
            None
        } else {
            Some(String::from_utf16_lossy(&wide))
        }
    }

    unsafe {
        let Ok(set) = SetupDiGetClassDevsW(None, PCWSTR::null(), None, DIGCF_ALLCLASSES | DIGCF_PRESENT) else {
            return false;
        };
        let mut found = false;
        let mut idx = 0u32;
        let mut id_buf = [0u16; 512];
        loop {
            let mut dev = SP_DEVINFO_DATA {
                cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
                ..Default::default()
            };
            if SetupDiEnumDeviceInfo(set, idx, &mut dev).is_err() {
                break;
            }
            idx += 1;

            let mut n = 0u32;
            let id = if SetupDiGetDeviceInstanceIdW(set, &dev, Some(&mut id_buf), Some(&mut n)).is_ok() && n > 1 {
                let len = (n as usize).saturating_sub(1).min(id_buf.len());
                String::from_utf16_lossy(&id_buf[..len])
            } else {
                String::new()
            };
            let name = dev_prop_string(set, &dev, &DEVPKEY_Device_FriendlyName)
                .or_else(|| dev_prop_string(set, &dev, &DEVPKEY_Device_DeviceDesc))
                .unwrap_or_default();

            if !is_vbcable_pnp_node(&id, &name) {
                continue;
            }
            let mut status = CM_DEVNODE_STATUS_FLAGS(0);
            let mut prob = CM_PROB(0);
            if CM_Get_DevNode_Status(&mut status, &mut prob, dev.DevInst, 0) == CR_SUCCESS
                && ((status.0 & DN_NEED_RESTART.0) != 0
                    || ((status.0 & DN_HAS_PROBLEM.0) != 0 && prob.0 == CM_PROB_NEED_RESTART_CODE))
            {
                found = true;
                break;
            }
        }
        let _ = SetupDiDestroyDeviceInfoList(set);
        found
    }
}

/// Retorna `true` somente quando o próprio driver VB-CABLE tem reinício pendente (`CM_PROB_NEED_RESTART`
/// ou marcador escopado desta sessão de boot). Nunca dispara por `PendingFileRenameOperations` do Windows Update.
pub fn pending_reboot() -> bool {
    let cable_present = present();
    if pnp_vbcable_needs_restart() {
        return true;
    }
    let path = reboot_marker_path();
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return false;
    };
    let Some(marker) = parse_reboot_marker(&raw) else {
        clear_reboot_marker();
        return false;
    };
    let (cur_boot, cur_up) = current_boot_clock();
    if evaluate_reboot_marker(marker, cur_boot, cur_up, cable_present) {
        true
    } else {
        clear_reboot_marker();
        false
    }
}

/// O Prisma instalou o VB-CABLE neste PC; só então o cartão oferece Remover.
pub fn ours() -> bool {
    kept().exists()
}

/// O script que roda como administrador: confere a soma do pacote de novo, abre numa pasta do
/// sistema, confere o instalador e espera a pessoa terminar nele (instalar ou remover).
pub fn setup_script(zip: &Path) -> String {
    format!(
        "$ErrorActionPreference='Stop'\n\
function Sum($p){{(Get-FileHash -LiteralPath $p -Algorithm SHA256).Hash.ToLower()}}\n\
if((Sum {z}) -ne '{zs}'){{exit 5}}\n\
$d=Join-Path $env:SystemRoot ('Temp\\prisma-vbcable-'+[guid]::NewGuid().ToString('N'))\n\
Expand-Archive -LiteralPath {z} -DestinationPath $d\n\
$s=Join-Path $d 'VBCABLE_Setup_x64.exe'\n\
if((Sum $s) -ne '{ss}'){{Remove-Item -LiteralPath $d -Recurse -Force; exit 5}}\n\
Start-Process -FilePath $s -WorkingDirectory $d -Wait\n\
Remove-Item -LiteralPath $d -Recurse -Force -ErrorAction SilentlyContinue\n\
exit 0\n",
        z = super::quick::ps_quote(&zip.to_string_lossy()),
        zs = SUM,
        ss = SETUP_SUM,
    )
}

/// Abre o instalador da VB-Audio como administrador, com o pacote preso sem escrita até o fim.
fn run_setup(zip: &Path) -> Result<(), String> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;
    let lock = std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ.0).open(zip).map_err(|_| "o pacote guardado sumiu".to_string())?;
    let script = setup_script(zip);
    let r = super::xbridge::shell_wait(&super::system_tool("powershell").to_string_lossy(), &format!("-NoProfile -NonInteractive -ExecutionPolicy Bypass -EncodedCommand {}", super::quick::utf16_b64(&script)), true);
    drop(lock);
    r
}

fn install() -> Stage {
    let zip = kept();
    let data = match super::update::download(URL) {
        Ok(d) => d,
        Err(_) => return Stage::Failed("o download falhou".into()),
    };
    if super::update::sha256(&data).as_deref() != Some(SUM) {
        return Stage::Failed("o arquivo baixado não confere com o pacote oficial".into());
    }
    if let Err(e) = std::fs::create_dir_all(zip.parent().unwrap()).and_then(|_| std::fs::write(&zip, data)) {
        return Stage::Failed(e.to_string());
    }
    set_stage(Stage::Installing);
    if let Err(e) = run_setup(&zip) {
        // Recusou o UAC ou o instalador falhou: nada foi instalado, então o Prisma não é dono.
        let _ = std::fs::remove_file(&zip);
        clear_reboot_marker();
        return Stage::Failed(e);
    }
    // O cabo costuma aparecer logo; senão, depois de reiniciar (ou ela fechou sem instalar).
    for _ in 0..20 {
        if present() {
            clear_reboot_marker();
            return Stage::Ready;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    // Marca reinício escopado à sessão atual (limpa automaticamente se o cabo aparecer ou após reinício).
    write_reboot_marker(RebootAction::Install);
    Stage::Reboot
}

static STAGE: Mutex<Option<Stage>> = Mutex::new(None);

fn set_stage(s: Stage) {
    *STAGE.lock().unwrap() = Some(s);
}

fn detect_stage() -> Stage {
    if pending_reboot() {
        return Stage::Reboot;
    }
    if present() {
        clear_reboot_marker();
        Stage::Ready
    } else {
        let _ = std::fs::remove_file(kept());
        Stage::Absent
    }
}

/// Estado agora (olha o sistema na primeira vez e depois de `recheck`).
pub fn stage() -> Stage {
    let mut g = STAGE.lock().unwrap();
    g.get_or_insert_with(detect_stage).clone()
}

/// Olha o sistema de novo (depois de reiniciar o PC, por exemplo).
pub fn recheck() {
    if !stage().busy() {
        set_stage(detect_stage());
    }
}

/// Começa a instalar, numa linha à parte. Só depois do consentimento na tela.
pub fn start_install() {
    if stage().busy() {
        return;
    }
    set_stage(Stage::Downloading);
    std::thread::spawn(|| set_stage(install()));
}

/// Abre o instalador da VB-Audio para remover. Instalado por outro caminho: não mexe (o cartão nem
/// mostra o botão).
pub fn start_remove() {
    if !ours() || stage().busy() {
        return;
    }
    set_stage(Stage::Removing);
    std::thread::spawn(|| {
        let zip = kept();
        set_stage(match run_setup(&zip) {
            Ok(()) if !present() => {
                clear_reboot_marker();
                let _ = std::fs::remove_file(zip);
                Stage::Absent
            }
            Ok(()) => {
                write_reboot_marker(RebootAction::Remove);
                Stage::Reboot
            }
            Err(e) => Stage::Failed(e),
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_confere_pacote_e_instalador() {
        let s = setup_script(Path::new(r"C:\Users\o'neil\vbcable.zip"));
        assert!(s.contains(&format!("(Sum 'C:\\Users\\o''neil\\vbcable.zip') -ne '{SUM}'")));
        assert!(s.contains(SETUP_SUM));
        // A pessoa clica no instalador: ele não pode rodar escondido nem sem esperar.
        assert!(s.contains("Start-Process -FilePath $s -WorkingDirectory $d -Wait\n"));
    }

    #[test]
    fn filtro_pnp_vbcable_evita_falsos_positivos() {
        assert!(is_vbcable_pnp_node(r"ROOT\MEDIA\0001", "VB-Audio Virtual Cable"));
        assert!(is_vbcable_pnp_node(r"SWD\MMDEVAPI\{0.0.0.00000000}", "CABLE Input (VB-Audio Virtual Cable)"));
        assert!(is_vbcable_pnp_node(r"ROOT\VBAUDIOVAC\0000", "Audio Device"));
        assert!(!is_vbcable_pnp_node(r"HDAUDIO\FUNC_01&VEN_10EC", "Realtek High Definition Audio"));
        assert!(!is_vbcable_pnp_node(r"PCI\VEN_10DE&DEV_2684", "NVIDIA High Definition Audio"));
    }

    #[test]
    fn valid_guid_aceita_somente_uuid_estrito() {
        assert!(valid_guid("11111111-2222-3333-4444-555555555555"));
        assert!(valid_guid("aAbBcCdD-0123-4567-89aB-cDeF01234567"));
        assert!(!valid_guid(""));
        assert!(!valid_guid("{11111111-2222-3333-4444-555555555555}"));
        assert!(!valid_guid("11111111-2222-3333-4444-55555555555g"));
        assert!(!valid_guid("111111112222-3333-4444-5555555555555"));
    }

    #[test]
    fn marcador_de_reinicio_escopado_a_sessao_de_boot() {
        let m = RebootMarker {
            action: RebootAction::Install,
            boot_epoch_secs: 1_750_000_000,
            uptime_secs: 3600,
        };
        let encoded = format_reboot_marker(m);
        assert_eq!(parse_reboot_marker(&encoded), Some(m));

        // Mesma sessão de boot e cabo ainda ausente -> ainda precisa reiniciar.
        assert!(evaluate_reboot_marker(m, 1_750_000_002, 3660, false));
        // Mesma sessão, mas cabo já apareceu -> não precisa mais reiniciar.
        assert!(!evaluate_reboot_marker(m, 1_750_000_002, 3660, true));
        // Após reinício real (uptime zerou / boot_epoch avançou) -> marcador expira automaticamente.
        assert!(!evaluate_reboot_marker(m, 1_750_003_700, 45, false));
        assert!(!evaluate_reboot_marker(m, 1_750_003_700, 4000, false));

        // Remoção pendente: só pede reinício enquanto o cabo ainda está presente na mesma sessão.
        let rm = RebootMarker {
            action: RebootAction::Remove,
            boot_epoch_secs: 1_750_000_000,
            uptime_secs: 1200,
        };
        assert!(evaluate_reboot_marker(rm, 1_750_000_000, 1260, true));
        assert!(!evaluate_reboot_marker(rm, 1_750_000_000, 1260, false));
        assert!(!evaluate_reboot_marker(rm, 1_750_001_500, 30, true));
    }
}

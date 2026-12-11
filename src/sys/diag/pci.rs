//! Coleta via SetupAPI + CfgMgr32 (sem Admin):
//! - PCIe Gen/Width atual e máximo de GPUs/NVMe/placas + resolução de largura da porta pai (`DEVPKEY_Device_Parent`)
//! - Dispositivos com problema PnP (`CM_Get_DevNode_Status` -> `DN_HAS_PROBLEM`, `CM_PROB_*`)
//! - Idade de drivers de Chipset, Rede e GPU (`DEVPKEY_Device_DriverDate`)
//! - Mapeamento de controladoras SATA para discos (correlação C5)

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use windows::core::{GUID, PCWSTR};
use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Devices::Properties::*;
use windows::Win32::Foundation::{DEVPROPKEY, FILETIME};

/// Chaves padrão do WDK (`pciprop.h`) para link PCIe (GUID `{3ab22e31-8264-4b4e-9af5-a8d2d8e33e62}`).
const PCI_PROP_GUID: GUID = GUID::from_u128(0x3ab22e31_8264_4b4e_9af5_a8d2d8e33e62);
const PKEY_PCI_CURR_SPEED: DEVPROPKEY = DEVPROPKEY { fmtid: PCI_PROP_GUID, pid: 9 };
const PKEY_PCI_CURR_WIDTH: DEVPROPKEY = DEVPROPKEY { fmtid: PCI_PROP_GUID, pid: 10 };
const PKEY_PCI_MAX_SPEED: DEVPROPKEY = DEVPROPKEY { fmtid: PCI_PROP_GUID, pid: 11 };
const PKEY_PCI_MAX_WIDTH: DEVPROPKEY = DEVPROPKEY { fmtid: PCI_PROP_GUID, pid: 12 };

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct PcieDeviceInfo {
    pub instance_id: String,
    pub name: String,
    pub class_name: String,
    pub is_gpu: bool,
    pub is_nvme: bool,
    pub current_width: u32,
    pub max_width: u32,
    pub current_speed: u32,
    pub max_speed: u32,
    pub parent_id: String,
    pub parent_max_width: u32,
    pub parent_max_speed: u32,
    pub location_paths: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct PnpProblem {
    pub instance_id: String,
    pub name: String,
    pub class_name: String,
    pub problem_code: u32,
    pub problem_label: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct DriverAgeInfo {
    pub category: String,
    pub device_name: String,
    pub version: String,
    pub driver_date: String,
    pub age_months: u32,
}

#[derive(Clone, Debug, Default)]
pub struct SetupApiResult {
    pub pcie_devices: Vec<PcieDeviceInfo>,
    pub pnp_problems: Vec<PnpProblem>,
    pub outdated_drivers: Vec<DriverAgeInfo>,
    /// Mapa normalizado (modelo ou serial em maiúsculas) → (controller_id, controller_name).
    pub disk_controllers: Vec<(String, String, String)>,
}

fn prop_u32(set: HDEVINFO, info: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<u32> {
    let mut ty = DEVPROPTYPE(0);
    let mut buf = [0u8; 4];
    let mut req = 0u32;
    let ok = unsafe {
        SetupDiGetDevicePropertyW(set, info, key, &mut ty, Some(&mut buf), Some(&mut req), 0).is_ok()
    };
    if ok && req >= 4 {
        Some(u32::from_le_bytes(buf))
    } else {
        None
    }
}

fn prop_string(set: HDEVINFO, info: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<String> {
    let mut ty = DEVPROPTYPE(0);
    let mut req = 0u32;
    let _ = unsafe { SetupDiGetDevicePropertyW(set, info, key, &mut ty, None, Some(&mut req), 0) };
    if req < 2 || req > 32_768 {
        return None;
    }
    let mut buf = vec![0u8; req as usize];
    if unsafe { SetupDiGetDevicePropertyW(set, info, key, &mut ty, Some(&mut buf), Some(&mut req), 0) }.is_err() {
        return None;
    }
    let wide: Vec<u16> = buf.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    let end = wide.iter().position(|&c| c == 0).unwrap_or(wide.len());
    let s = String::from_utf16_lossy(&wide[..end]).trim().to_string();
    (!s.is_empty()).then_some(s)
}

fn prop_string_list(set: HDEVINFO, info: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Vec<String> {
    let mut ty = DEVPROPTYPE(0);
    let mut req = 0u32;
    let _ = unsafe { SetupDiGetDevicePropertyW(set, info, key, &mut ty, None, Some(&mut req), 0) };
    if req < 2 || req > 65_536 {
        return Vec::new();
    }
    let mut buf = vec![0u8; req as usize];
    if unsafe { SetupDiGetDevicePropertyW(set, info, key, &mut ty, Some(&mut buf), Some(&mut req), 0) }.is_err() {
        return Vec::new();
    }
    let wide: Vec<u16> = buf.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    wide.split(|&c| c == 0)
        .filter(|s| !s.is_empty())
        .map(String::from_utf16_lossy)
        .collect()
}

fn prop_filetime_ym(set: HDEVINFO, info: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<(u32, u32, String)> {
    use windows::Win32::Foundation::SYSTEMTIME;
    use windows::Win32::System::Time::FileTimeToSystemTime;
    let mut ty = DEVPROPTYPE(0);
    let mut buf = [0u8; 8];
    let mut req = 0u32;
    if unsafe { SetupDiGetDevicePropertyW(set, info, key, &mut ty, Some(&mut buf), Some(&mut req), 0) }.is_err() || req < 8 {
        return None;
    }
    let ft = FILETIME {
        dwLowDateTime: u32::from_le_bytes(buf[0..4].try_into().ok()?),
        dwHighDateTime: u32::from_le_bytes(buf[4..8].try_into().ok()?),
    };
    let mut st = SYSTEMTIME::default();
    if unsafe { FileTimeToSystemTime(&ft, &mut st) }.is_err() || st.wYear < 2000 {
        return None;
    }
    Some((
        st.wYear as u32,
        st.wMonth as u32,
        format!("{:04}-{:02}-{:02}", st.wYear, st.wMonth, st.wDay),
    ))
}

fn instance_id(set: HDEVINFO, info: &SP_DEVINFO_DATA) -> String {
    let mut buf = [0u16; 512];
    let mut req = 0u32;
    if unsafe { SetupDiGetDeviceInstanceIdW(set, info, Some(&mut buf), Some(&mut req)) }.is_ok() {
        crate::sys::from_wide(&buf)
    } else {
        String::new()
    }
}

pub fn cm_prob_label(code: u32) -> &'static str {
    match code {
        1 => "Não configurado corretamente (CM_PROB_NOT_CONFIGURED)",
        10 => "Falha ao iniciar dispositivo (CM_PROB_FAILED_START)",
        12 => "Conflito de recursos (CM_PROB_NORMAL_CONFLICT)",
        14 => "Pede reinício (CM_PROB_NEED_RESTART)",
        18 => "Reinstalar driver (CM_PROB_REINSTALL)",
        22 => "Desativado manualmente (CM_PROB_DISABLED)",
        24 => "Dispositivo ausente ou falhou (CM_PROB_DEVICE_NOT_THERE)",
        28 => "Driver não instalado (CM_PROB_FAILED_INSTALL)",
        31 => "Falha ao carregar driver (CM_PROB_FAILED_ADD)",
        37 => "Driver falhou na inicialização (CM_PROB_FAILED_DRIVER_ENTRY)",
        43 => "Dispositivo interrompido por erro (CM_PROB_FAILED_POST_START)",
        45 => "Dispositivo desconectado (CM_PROB_PHANTOM)",
        52 => "Assinatura de driver não verificada (CM_PROB_UNSIGNED_DRIVER)",
        _ => "Erro de dispositivo PnP",
    }
}

fn now_ym() -> (u32, u32) {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    let st = unsafe { GetLocalTime() };
    (st.wYear as u32, st.wMonth as u32)
}

fn months_since(now: (u32, u32), then: (u32, u32)) -> u32 {
    ((now.0 as i32 * 12 + now.1 as i32) - (then.0 as i32 * 12 + then.1 as i32)).max(0) as u32
}

/// Decodifica o campo `DEVPKEY_PciDevice_CurrentLinkWidth/MaxLinkWidth` (o Windows devolve o número de lanes: 1, 2, 4, 8, 16).
pub fn decode_pcie_width(raw: u32) -> u32 {
    match raw {
        1 | 2 | 4 | 8 | 12 | 16 | 32 => raw,
        _ => 0,
    }
}

/// Decodifica a velocidade PCIe (`1..=6` = Gen 1..6).
pub fn decode_pcie_speed(raw: u32) -> u32 {
    if (1..=6).contains(&raw) { raw } else { 0 }
}

pub fn collect() -> SetupApiResult {
    let mut out = SetupApiResult::default();
    let now = now_ym();
    let Ok(set) = (unsafe { SetupDiGetClassDevsW(None, PCWSTR::null(), None, DIGCF_ALLCLASSES | DIGCF_PRESENT) }) else {
        return out;
    };

    // Mapa auxiliar de todos os nós PCI / controladoras (instance_id -> (name, max_width, max_speed)).
    let mut node_info: HashMap<String, (String, u32, u32)> = HashMap::new();
    let mut raw_pcie: Vec<PcieDeviceInfo> = Vec::new();
    let mut raw_disks: Vec<(String, String)> = Vec::new(); // (disk_name, parent_id)

    let mut idx = 0u32;
    loop {
        let mut dev = SP_DEVINFO_DATA {
            cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
            ..Default::default()
        };
        if unsafe { SetupDiEnumDeviceInfo(set, idx, &mut dev) }.is_err() {
            break;
        }
        idx += 1;

        let id = instance_id(set, &dev);
        if id.is_empty() {
            continue;
        }
        let id_up = id.to_ascii_uppercase();
        let name = prop_string(set, &dev, &DEVPKEY_Device_FriendlyName)
            .or_else(|| prop_string(set, &dev, &DEVPKEY_Device_DeviceDesc))
            .unwrap_or_else(|| id.clone());
        let class_name = prop_string(set, &dev, &DEVPKEY_Device_Class).unwrap_or_default();
        let parent_id = prop_string(set, &dev, &DEVPKEY_Device_Parent).unwrap_or_default();

        // 1) Problemas PnP (ignora CM_PROB_DISABLED = 22).
        let mut status = CM_DEVNODE_STATUS_FLAGS(0);
        let mut prob = CM_PROB(0);
        if unsafe { CM_Get_DevNode_Status(&mut status, &mut prob, dev.DevInst, 0) } == CR_SUCCESS {
            if (status.0 & DN_HAS_PROBLEM.0) != 0 && prob.0 != 22 && prob.0 != 0 {
                out.pnp_problems.push(PnpProblem {
                    instance_id: id.clone(),
                    name: name.clone(),
                    class_name: class_name.clone(),
                    problem_code: prob.0,
                    problem_label: cm_prob_label(prob.0).to_string(),
                });
            }
        }

        // 2) PCIe Link Width / Speed.
        if id_up.starts_with("PCI\\") {
            let cw = prop_u32(set, &dev, &PKEY_PCI_CURR_WIDTH).map_or(0, decode_pcie_width);
            let mw = prop_u32(set, &dev, &PKEY_PCI_MAX_WIDTH).map_or(0, decode_pcie_width);
            let cs = prop_u32(set, &dev, &PKEY_PCI_CURR_SPEED).map_or(0, decode_pcie_speed);
            let ms = prop_u32(set, &dev, &PKEY_PCI_MAX_SPEED).map_or(0, decode_pcie_speed);
            node_info.insert(id_up.clone(), (name.clone(), mw, ms));

            let is_gpu = class_name.eq_ignore_ascii_case("Display");
            let is_nvme = class_name.eq_ignore_ascii_case("SCSIAdapter") && name.to_ascii_uppercase().contains("NVM");
            if (is_gpu || is_nvme || mw >= 4) && (cw > 0 || mw > 0) {
                raw_pcie.push(PcieDeviceInfo {
                    instance_id: id.clone(),
                    name: name.clone(),
                    class_name: class_name.clone(),
                    is_gpu,
                    is_nvme,
                    current_width: cw,
                    max_width: mw,
                    current_speed: cs,
                    max_speed: ms,
                    parent_id: parent_id.clone(),
                    parent_max_width: 0,
                    parent_max_speed: 0,
                    location_paths: prop_string_list(set, &dev, &DEVPKEY_Device_LocationPaths),
                });
            }
        } else if class_name.eq_ignore_ascii_case("DiskDrive") {
            raw_disks.push((name.clone(), parent_id.clone()));
        } else if class_name.eq_ignore_ascii_case("HDC") || class_name.eq_ignore_ascii_case("SCSIAdapter") {
            node_info.insert(id_up.clone(), (name.clone(), 0, 0));
        }

        // 3) Idade de drivers relevantes (GPU, Rede, Chipset).
        let is_gpu_drv = class_name.eq_ignore_ascii_case("Display")
            && !name.to_ascii_lowercase().contains("microsoft basic")
            && !name.to_ascii_lowercase().contains("parsec")
            && !name.to_ascii_lowercase().contains("virtual");
        let is_net_drv = class_name.eq_ignore_ascii_case("Net")
            && id_up.starts_with("PCI\\")
            && !name.to_ascii_lowercase().contains("virtual")
            && !name.to_ascii_lowercase().contains("wan miniport");
        let is_chipset_drv = class_name.eq_ignore_ascii_case("System")
            && id_up.starts_with("PCI\\")
            && (name.to_ascii_uppercase().contains("AMD") || name.to_ascii_uppercase().contains("INTEL"))
            && (name.to_ascii_uppercase().contains("PCI")
                || name.to_ascii_uppercase().contains("SMBUS")
                || name.to_ascii_uppercase().contains("CHIPSET")
                || name.to_ascii_uppercase().contains("PSP")
                || name.to_ascii_uppercase().contains("GPIO"));

        if is_gpu_drv || is_net_drv || is_chipset_drv {
            if let Some((y, m, date_str)) = prop_filetime_ym(set, &dev, &DEVPKEY_Device_DriverDate) {
                let age = months_since(now, (y, m));
                let threshold = if is_gpu_drv {
                    6
                } else if is_chipset_drv {
                    18
                } else {
                    24
                };
                if age > threshold {
                    let cat = if is_gpu_drv {
                        "GPU"
                    } else if is_chipset_drv {
                        "Chipset"
                    } else {
                        "Rede"
                    };
                    // Evita inundar com 15 nós de chipset repetidos: guarda no máximo 1 por categoria+driver.
                    let version = prop_string(set, &dev, &DEVPKEY_Device_DriverVersion).unwrap_or_default();
                    let dup = out.outdated_drivers.iter().any(|d| d.category == cat && (cat == "Chipset" || d.device_name == name));
                    if !dup {
                        out.outdated_drivers.push(DriverAgeInfo {
                            category: cat.to_string(),
                            device_name: name,
                            version,
                            driver_date: date_str,
                            age_months: age,
                        });
                    }
                }
            }
        }
    }

    unsafe {
        let _ = SetupDiDestroyDeviceInfoList(set);
    }

    // Resolve largura/velocidade máxima da porta PCIe pai para cada dispositivo.
    for d in &mut raw_pcie {
        if let Some((_, pw, ps)) = node_info.get(&d.parent_id.to_ascii_uppercase()) {
            d.parent_max_width = *pw;
            d.parent_max_speed = *ps;
        }
    }
    out.pcie_devices = raw_pcie;

    // Resolve nome da controladora pai para cada disco físico (correlação C5).
    for (disk_name, parent) in raw_disks {
        let up = parent.to_ascii_uppercase();
        if up.is_empty() {
            continue;
        }
        let ctrl_name = node_info.get(&up).map_or_else(|| parent.clone(), |v| v.0.clone());
        out.disk_controllers.push((disk_name, up, ctrl_name));
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_pcie_and_months() {
        assert_eq!(decode_pcie_width(16), 16);
        assert_eq!(decode_pcie_width(1), 1);
        assert_eq!(decode_pcie_width(99), 0);
        assert_eq!(decode_pcie_speed(4), 4);
        assert_eq!(decode_pcie_speed(0), 0);
        assert_eq!(months_since((2026, 12), (2024, 6)), 30);
    }
}

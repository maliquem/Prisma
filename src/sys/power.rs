//! Planos de energia e detecção de carga para a troca automática.

use std::time::{Duration, Instant};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Power::*;
use windows::Win32::System::SystemInformation::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use super::{fullscreen, procs, reg};
use crate::config::Config;

/// Versão dos perfis Prisma; subir ao mudar a tabela para reaplicar uma vez nas instalações antigas.
pub const PLANS_REV: u32 = 2;

pub const BALANCED_ID: &str = "381b4222-f694-41f0-9685-ff5bb260df2e";
pub const HIGH_PERF_ID: &str = "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c";

const BALANCED: GUID = GUID::from_u128(0x381b4222_f694_41f0_9685_ff5bb260df2e);

// Subgrupos e ajustes verificados via `powercfg /qh` no Windows 10/11.
const SUB_NONE: GUID = GUID::from_u128(0xfea3413e_7e05_4911_9a71_700331f1c294);
const PERSONALITY: GUID = GUID::from_u128(0x245d8541_3943_4422_b025_13a784f679b7);
const DEVICE_IDLE: GUID = GUID::from_u128(0x4faab71a_92e5_4726_b531_224559672d19);

const SUB_PROCESSOR: GUID = GUID::from_u128(0x54533251_82be_4824_96c1_47b60b740d00);
const MIN_STATE: GUID = GUID::from_u128(0x893dee8e_2bef_41e0_89c6_b55d0929964c);
const MIN_STATE_1: GUID = GUID::from_u128(0x893dee8e_2bef_41e0_89c6_b55d0929964d);
const MIN_STATE_2: GUID = GUID::from_u128(0x893dee8e_2bef_41e0_89c6_b55d0929964e);
const MAX_STATE: GUID = GUID::from_u128(0xbc5038f7_23e0_4960_96da_33abaf5935ec);
const MAX_STATE_1: GUID = GUID::from_u128(0xbc5038f7_23e0_4960_96da_33abaf5935ed);
const MAX_STATE_2: GUID = GUID::from_u128(0xbc5038f7_23e0_4960_96da_33abaf5935ee);
const EPP: GUID = GUID::from_u128(0x36687f9e_e3a5_4dbf_b1dc_15eb381c6863);
const EPP_1: GUID = GUID::from_u128(0x36687f9e_e3a5_4dbf_b1dc_15eb381c6864);
const EPP_2: GUID = GUID::from_u128(0x36687f9e_e3a5_4dbf_b1dc_15eb381c6865);
const BOOST_MODE: GUID = GUID::from_u128(0xbe337238_0d82_4146_a960_4f3749d470c7);
const BOOST_POL: GUID = GUID::from_u128(0x45bcc044_d885_43e2_8605_ee0ec6e96b59);
const PARK_MIN: GUID = GUID::from_u128(0x0cc5b647_c1df_4637_891a_dec35c318583);
const PARK_MIN_1: GUID = GUID::from_u128(0x0cc5b647_c1df_4637_891a_dec35c318584);
const PARK_MAX: GUID = GUID::from_u128(0xea062031_0e34_4ff1_9b6d_eb1059334028);
const PARK_MAX_1: GUID = GUID::from_u128(0xea062031_0e34_4ff1_9b6d_eb1059334029);
const PARK_INC_TIME: GUID = GUID::from_u128(0x2ddd5a84_5a71_437e_912a_db0b8c788732);
const PARK_DEC_TIME: GUID = GUID::from_u128(0xdfd10d17_d5eb_45dd_877a_9a34ddd15c82);
const PARK_OVERUTIL: GUID = GUID::from_u128(0x943c8cb6_6f93_4227_ad87_e9a3feec08d1);
const IDLE_DISABLE: GUID = GUID::from_u128(0x5d76a2ca_e8c0_402f_a133_2158492d58ad);
const IDLE_SCALING: GUID = GUID::from_u128(0x6c2993b0_8f48_481f_bcc6_00dd2742aa06);
const IDLE_PROMOTE: GUID = GUID::from_u128(0x7b224883_b3cc_4d79_819f_8374152cbe7c);
const IDLE_DEMOTE: GUID = GUID::from_u128(0x4b92d758_5a24_4851_a470_815d78aee119);
const PERF_CHECK: GUID = GUID::from_u128(0x4d2b0152_7d5c_498b_88e2_34345392a2c5);
const PERF_INC_TH: GUID = GUID::from_u128(0x06cadf0e_64ed_448a_8927_ce7bf90eb35d);
const PERF_DEC_TH: GUID = GUID::from_u128(0x12a0ab44_fe28_4fa9_b3bd_4b64f44960a6);
const PERF_INC_POL: GUID = GUID::from_u128(0x465e1f50_b610_473a_ab58_00d1077dc418);
const PERF_DEC_POL: GUID = GUID::from_u128(0x40fbefc7_2e9d_4d25_a185_0cfd8574bac6);
const PERF_INC_TIME: GUID = GUID::from_u128(0x984cf492_3bed_4488_a8f9_4286c97bf5aa);
const PERF_INC_TIME_1: GUID = GUID::from_u128(0x984cf492_3bed_4488_a8f9_4286c97bf5ab);
const LATENCY_PERF: GUID = GUID::from_u128(0x619b7505_003b_4e82_b7a6_4dd29c300971);
const LATENCY_PERF_1: GUID = GUID::from_u128(0x619b7505_003b_4e82_b7a6_4dd29c300972);
const PERF_AUTO: GUID = GUID::from_u128(0x8baa4a8a_14c6_4451_8e8b_14bdbd197537);
const HETERO_POL: GUID = GUID::from_u128(0x7f2f5cfa_f10c_4823_b5e1_e93ae85f46b5);
const SCHED_POL: GUID = GUID::from_u128(0x93b8b6dc_0698_4d1c_9ee4_0644e900c85d);
const SHORT_SCHED_POL: GUID = GUID::from_u128(0xbae08b81_2d5e_4688_ad6a_13243356654b);
const COOL_POL: GUID = GUID::from_u128(0x94d3a615_a899_4ac5_ae2b_e4d8f634367f);

const SUB_DISK: GUID = GUID::from_u128(0x0012ee47_9041_4b5d_9b77_535fba8b1442);
const DISK_IDLE: GUID = GUID::from_u128(0x6738e2c4_e8a5_4a42_b16a_e040e769756e);
const DISK_BURST: GUID = GUID::from_u128(0x80e3c60e_bb94_4ad8_bbe0_0d3195efc663);
const AHCI_LPM: GUID = GUID::from_u128(0x0b2d69d7_a2a1_449c_9680_f91c70521c60);
const AHCI_ADAPT: GUID = GUID::from_u128(0xdab60367_53fe_4fbc_825e_521d069d2456);
const NVME_PRIM_IDLE: GUID = GUID::from_u128(0xd639518a_e56d_4345_8af2_b9f32fb26109);
const NVME_PRIM_LAT: GUID = GUID::from_u128(0xfc95af4d_40e7_4b6d_835a_56d131dbc80e);
const NVME_SEC_IDLE: GUID = GUID::from_u128(0xd3d55efd_c1ff_424e_9dc3_441be7833010);
const NVME_SEC_LAT: GUID = GUID::from_u128(0xdbc9e238_6de9_49e3_92cd_8c2b4946b472);

const SUB_PCIE: GUID = GUID::from_u128(0x501a4d13_42af_4429_9fd1_a8218c268e20);
const PCIE_ASPM: GUID = GUID::from_u128(0xee12f906_d277_404b_b6da_e5fa1a576df5);

const SUB_USB: GUID = GUID::from_u128(0x2a737441_1930_4402_8d77_b2bebba308a3);
const USB_SUSP: GUID = GUID::from_u128(0x48e6b7a6_50f5_4782_a5d4_53bb8f07e226);
const USB3_LPM: GUID = GUID::from_u128(0xd4e98f31_5ffe_4ce1_be31_1b38b384c009);

const SUB_WIRELESS: GUID = GUID::from_u128(0x19cbb8fa_5279_450e_9fac_8a3d5fedd0c1);
const WIFI_POWER: GUID = GUID::from_u128(0x12bbebe6_58d6_4636_95bb_3217ef867c1a);

const SUB_GRAPHICS: GUID = GUID::from_u128(0x5fb4938d_1ee8_4b0f_9a3c_5036b0ab995c);
const GPU_PREF: GUID = GUID::from_u128(0xdd848b2a_8a5d_4451_9ae2_39cd41658f6c);

const SUB_BG: GUID = GUID::from_u128(0x0d7dbae2_4294_402a_ba8e_26777e8488cd);
const SLIDESHOW: GUID = GUID::from_u128(0x309dce9b_bef4_4119_9921_a851fb12f0f4);

const SUB_IR: GUID = GUID::from_u128(0x2e601130_5351_4d9d_8e04_252966bad054);
const IR_DEEPSLEEP: GUID = GUID::from_u128(0xd502f7ee_1dc7_4efd_a55d_f04b6f5c0545);
const IR_COALTIME: GUID = GUID::from_u128(0xc36f0eb4_2988_4a70_8eee_0884fc2c2433);

/// Nomes dos planos em português; no Windows eles ficam no idioma do Prisma (`res/*.tsv`).
pub const NAME_REST: &str = "Prisma Repouso";
pub const NAME_GAME: &str = "Prisma Jogo";

const DESC_REST: &str = "Consumo, calor e ruído baixos no ocioso e em tarefas leves, mantendo resposta ágil.";
const DESC_GAME: &str = "Desempenho máximo e baixa latência em jogos e tarefas pesadas, preservando o agendador do Windows.";

#[derive(Clone)]
pub struct Plan {
    pub guid: GUID,
    pub id: String,
    pub name: String,
}

pub fn guid_str(g: &GUID) -> String {
    format!("{g:?}").to_ascii_lowercase()
}

pub fn parse_guid(s: &str) -> Option<GUID> {
    let hex: String = s.chars().filter(|c| *c != '-').collect();
    u128::from_str_radix(&hex, 16).ok().map(GUID::from_u128)
}

fn friendly_name(g: &GUID) -> String {
    unsafe {
        let mut size = 0u32;
        let _ = PowerReadFriendlyName(None, Some(g), None, None, None, &mut size);
        let mut buf = vec![0u16; size as usize / 2 + 1];
        if PowerReadFriendlyName(None, Some(g), None, None, Some(buf.as_mut_ptr() as *mut u8), &mut size).0 != 0 {
            return guid_str(g);
        }
        let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end])
    }
}

pub fn list() -> Vec<Plan> {
    let mut out = Vec::new();
    unsafe {
        let mut i = 0;
        loop {
            let mut g = GUID::zeroed();
            let mut size = std::mem::size_of::<GUID>() as u32;
            let r = PowerEnumerate(
                None,
                None,
                None,
                ACCESS_SCHEME,
                i,
                Some(&mut g as *mut GUID as *mut u8),
                &mut size,
            );
            if r.0 != 0 {
                break;
            }
            out.push(Plan { guid: g, id: guid_str(&g), name: friendly_name(&g) });
            i += 1;
        }
    }
    out
}

pub fn active() -> Option<String> {
    unsafe {
        let mut p: *mut GUID = std::ptr::null_mut();
        if PowerGetActiveScheme(None, &mut p).0 != 0 || p.is_null() {
            return None;
        }
        let g = *p;
        let _ = LocalFree(Some(HLOCAL(p as *mut _)));
        Some(guid_str(&g))
    }
}

pub fn set_active(id: &str) -> bool {
    let Some(g) = parse_guid(id) else { return false };
    let changed = active().is_none_or(|a| !a.eq_ignore_ascii_case(&guid_str(&g)));
    let ok = unsafe { PowerSetActiveScheme(None, Some(&g)).0 == 0 };
    if ok && changed {
        crate::link::options_changed("");
    }
    ok
}

#[derive(Clone, Default)]
pub struct PlanValues {
    pub name: String,
    pub min: u32,
    pub epp: u32,
    pub boost: u32,
    pub park: u32,
}

fn read_ac(scheme: &GUID, setting: &GUID) -> u32 {
    let mut v = 0;
    unsafe {
        let _ = PowerReadACValueIndex(None, Some(scheme), Some(&SUB_PROCESSOR), Some(setting), &mut v);
    }
    v
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Entry {
    sub: GUID,
    set: GUID,
    ac: u32,
    dc: u32,
}

const fn entry(sub: GUID, set: GUID, ac: u32, dc: u32) -> Entry {
    Entry { sub, set, ac, dc }
}

/// Resultado da criação/atualização dos planos do Prisma.
pub struct PrismaPlans {
    pub rest: Option<String>,
    pub game: Option<String>,
    pub applied: bool,
}

pub fn values(p: &Plan) -> PlanValues {
    PlanValues {
        name: p.name.clone(),
        min: read_ac(&p.guid, &MIN_STATE),
        epp: read_ac(&p.guid, &EPP),
        boost: read_ac(&p.guid, &BOOST_MODE),
        park: read_ac(&p.guid, &PARK_MIN),
    }
}

pub fn boost_name(v: u32) -> &'static str {
    match v {
        0 => "Desligado",
        1 => "Ativado",
        2 => "Agressivo",
        3 => "Eficiente",
        4 => "Efic. agressivo",
        5 => "Agr. garantido",
        6 => "Efic. garantido",
        _ => "Outro",
    }
}

/// Ryzen X3D assimétrico (7900X3D/7950X3D/9900X3D/9950X3D): tem L3 maior só em um CCD e depende
/// do estacionamento de núcleos para isolar o jogo no CCD com 3D V-Cache.
fn is_asymmetric_x3d(brand: &str, l3_sizes: &[u32]) -> bool {
    if !brand.to_ascii_lowercase().contains("x3d") {
        return false;
    }
    let mut first = 0u32;
    for &sz in l3_sizes {
        if sz == 0 {
            continue;
        }
        if first == 0 {
            first = sz;
        } else if sz != first {
            return true;
        }
    }
    false
}

fn query_l3_cache_sizes() -> Vec<u32> {
    let mut out = Vec::new();
    unsafe {
        let mut bytes = 0u32;
        let _ = GetLogicalProcessorInformationEx(RelationCache, None, &mut bytes);
        if bytes == 0 {
            return out;
        }
        let mut buf = vec![0u64; (bytes as usize + 7) / 8];
        if GetLogicalProcessorInformationEx(RelationCache, Some(buf.as_mut_ptr() as *mut _), &mut bytes).is_err() {
            return out;
        }
        let raw = std::slice::from_raw_parts(buf.as_ptr() as *const u8, (bytes as usize).min(buf.len() * 8));
        let hdr = std::mem::size_of::<LOGICAL_PROCESSOR_RELATIONSHIP>() + std::mem::size_of::<u32>();
        let mut off = 0usize;
        while off + hdr <= raw.len() {
            let sz = u32::from_ne_bytes(raw[off + 4..off + 8].try_into().unwrap()) as usize;
            if sz < hdr || off + sz > raw.len() {
                break;
            }
            // Copia só os bytes do registro para uma struct zerada: a union completa pode ser maior que `sz`.
            let mut slot = std::mem::MaybeUninit::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>::zeroed();
            let copy = sz.min(std::mem::size_of::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>());
            std::ptr::copy_nonoverlapping(raw.as_ptr().add(off), slot.as_mut_ptr() as *mut u8, copy);
            let info = slot.assume_init();
            if info.Relationship == RelationCache {
                let c = info.Anonymous.Cache;
                if c.Level == 3 && c.CacheSize > 0 {
                    out.push(c.CacheSize);
                }
            }
            off += sz;
        }
    }
    out
}

pub fn is_dual_ccd_x3d() -> bool {
    let brand = reg::text(reg::Hive::Machine, "HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0", "ProcessorNameString").unwrap_or_default();
    brand.to_ascii_lowercase().contains("x3d") && is_asymmetric_x3d(&brand, &query_l3_cache_sizes())
}

/// Prisma Repouso: ocioso e tarefas leves — baixo consumo/calor/ruído sem perder agilidade.
/// Tempo de tela e suspensão ficam intactos (herdados do Equilibrado ao criar).
const REST_SETTINGS: &[Entry] = &[
        // Personalidade Equilibrada mantém agendador moderno, vídeo e rede normais.
        entry(SUB_NONE, PERSONALITY, 2, 2),
        entry(SUB_NONE, DEVICE_IDLE, 0, 1),
        // CPU: piso 5%, teto 100%, EPP 65/80 e Boost Eficiente (3) evitam picos à toa de voltagem e ventoinha.
        entry(SUB_PROCESSOR, MIN_STATE, 5, 5),
        entry(SUB_PROCESSOR, MIN_STATE_1, 5, 5),
        entry(SUB_PROCESSOR, MIN_STATE_2, 5, 5),
        entry(SUB_PROCESSOR, MAX_STATE, 100, 100),
        entry(SUB_PROCESSOR, MAX_STATE_1, 100, 100),
        entry(SUB_PROCESSOR, MAX_STATE_2, 100, 100),
        entry(SUB_PROCESSOR, EPP, 65, 80),
        entry(SUB_PROCESSOR, EPP_1, 65, 80),
        entry(SUB_PROCESSOR, EPP_2, 65, 80),
        entry(SUB_PROCESSOR, BOOST_MODE, 3, 3),
        entry(SUB_PROCESSOR, BOOST_POL, 40, 30),
        // Estacionamento livre (P-cores em 0% no híbrido para E-cores levarem o fundo).
        entry(SUB_PROCESSOR, PARK_MIN, 10, 5),
        entry(SUB_PROCESSOR, PARK_MIN_1, 0, 0),
        entry(SUB_PROCESSOR, PARK_MAX, 100, 100),
        entry(SUB_PROCESSOR, PARK_MAX_1, 100, 100),
        entry(SUB_PROCESSOR, PARK_INC_TIME, 2, 2),
        entry(SUB_PROCESSOR, PARK_DEC_TIME, 5, 3),
        entry(SUB_PROCESSOR, PARK_OVERUTIL, 85, 85),
        // C-states ativos com entrada mais cedo em estados profundos.
        entry(SUB_PROCESSOR, IDLE_DISABLE, 0, 0),
        entry(SUB_PROCESSOR, IDLE_SCALING, 1, 1),
        entry(SUB_PROCESSOR, IDLE_PROMOTE, 45, 40),
        entry(SUB_PROCESSOR, IDLE_DEMOTE, 25, 20),
        // Escala proporcional à carga, sem reagir a ruído de fundo.
        entry(SUB_PROCESSOR, PERF_CHECK, 30, 45),
        entry(SUB_PROCESSOR, PERF_INC_TH, 50, 65),
        entry(SUB_PROCESSOR, PERF_DEC_TH, 20, 30),
        entry(SUB_PROCESSOR, PERF_INC_POL, 0, 0),
        entry(SUB_PROCESSOR, PERF_DEC_POL, 0, 0),
        entry(SUB_PROCESSOR, PERF_INC_TIME, 2, 2),
        entry(SUB_PROCESSOR, PERF_INC_TIME_1, 2, 2),
        entry(SUB_PROCESSOR, LATENCY_PERF, 50, 30),
        entry(SUB_PROCESSOR, LATENCY_PERF_1, 50, 30),
        entry(SUB_PROCESSOR, PERF_AUTO, 1, 1),
        entry(SUB_PROCESSOR, HETERO_POL, 4, 4),
        entry(SUB_PROCESSOR, SCHED_POL, 5, 5),
        entry(SUB_PROCESSOR, SHORT_SCHED_POL, 5, 4),
        entry(SUB_PROCESSOR, COOL_POL, 1, 0),
        // Discos: sem spin-down na tomada (evita travar HD 3–5 s no Explorer); NVMe economiza em PS1-PS3.
        entry(SUB_DISK, DISK_IDLE, 0, 300),
        entry(SUB_DISK, DISK_BURST, 0, 30),
        entry(SUB_DISK, AHCI_LPM, 1, 2),
        entry(SUB_DISK, AHCI_ADAPT, 100, 100),
        entry(SUB_DISK, NVME_PRIM_IDLE, 200, 100),
        entry(SUB_DISK, NVME_PRIM_LAT, 15, 50),
        entry(SUB_DISK, NVME_SEC_IDLE, 2000, 1000),
        entry(SUB_DISK, NVME_SEC_LAT, 100, 150),
        // PCIe/USB/Wi-Fi: estáveis na tomada (zero queda de GPU/DAC/HD USB); econômicos na bateria.
        entry(SUB_PCIE, PCIE_ASPM, 0, 2),
        entry(SUB_USB, USB_SUSP, 0, 1),
        entry(SUB_USB, USB3_LPM, 2, 3),
        entry(SUB_WIRELESS, WIFI_POWER, 0, 2),
        entry(SUB_GRAPHICS, GPU_PREF, 0, 1),
        entry(SUB_BG, SLIDESHOW, 0, 1),
        entry(SUB_IR, IR_DEEPSLEEP, 1, 1),
        entry(SUB_IR, IR_COALTIME, 0, 60000),
];

fn rest_settings() -> &'static [Entry] {
    REST_SETTINGS
}

/// Prisma Jogo: jogos e tarefas pesadas — resposta instantânea (EPP 0, Boost Agressivo, links sem
/// latência de wake) preservando C-states, folga térmica (piso 5%) e agendador moderno (X3D/híbrido).
fn game_settings(dual_ccd_x3d: bool) -> Vec<Entry> {
    // Em Ryzen dual-CCD X3D, travar estacionamento em 100% impede o driver da AMD de estacionar o CCD sem V-Cache.
    let (park_ac, park_dc) = if dual_ccd_x3d { (0, 0) } else { (100, 50) };
    vec![
        // Personalidade Equilibrada mantém Modo de Jogo, Thread Director e otimizador 3D V-Cache ativos.
        entry(SUB_NONE, PERSONALITY, 2, 2),
        entry(SUB_NONE, DEVICE_IDLE, 0, 0),
        // CPU: piso 5% com EPP 0 + Boost Agressivo (AC) / Efic. Agressivo (DC) + Foguete.
        entry(SUB_PROCESSOR, MIN_STATE, 5, 5),
        entry(SUB_PROCESSOR, MIN_STATE_1, 5, 5),
        entry(SUB_PROCESSOR, MIN_STATE_2, 5, 5),
        entry(SUB_PROCESSOR, MAX_STATE, 100, 100),
        entry(SUB_PROCESSOR, MAX_STATE_1, 100, 100),
        entry(SUB_PROCESSOR, MAX_STATE_2, 100, 100),
        entry(SUB_PROCESSOR, EPP, 0, 20),
        entry(SUB_PROCESSOR, EPP_1, 0, 15),
        entry(SUB_PROCESSOR, EPP_2, 0, 20),
        entry(SUB_PROCESSOR, BOOST_MODE, 2, 4),
        entry(SUB_PROCESSOR, BOOST_POL, 100, 80),
        entry(SUB_PROCESSOR, PARK_MIN, park_ac, park_dc),
        entry(SUB_PROCESSOR, PARK_MIN_1, park_ac, park_dc),
        entry(SUB_PROCESSOR, PARK_MAX, 100, 100),
        entry(SUB_PROCESSOR, PARK_MAX_1, 100, 100),
        entry(SUB_PROCESSOR, PARK_INC_TIME, 1, 1),
        entry(SUB_PROCESSOR, PARK_DEC_TIME, 20, 15),
        entry(SUB_PROCESSOR, PARK_OVERUTIL, 60, 70),
        // Nunca desligar C-states: núcleo ocioso em C6 libera teto térmico/elétrico para boost mais alto.
        entry(SUB_PROCESSOR, IDLE_DISABLE, 0, 0),
        entry(SUB_PROCESSOR, IDLE_SCALING, 0, 0),
        entry(SUB_PROCESSOR, IDLE_PROMOTE, 60, 50),
        entry(SUB_PROCESSOR, IDLE_DEMOTE, 40, 30),
        entry(SUB_PROCESSOR, PERF_CHECK, 15, 15),
        entry(SUB_PROCESSOR, PERF_INC_TH, 20, 30),
        entry(SUB_PROCESSOR, PERF_DEC_TH, 8, 10),
        entry(SUB_PROCESSOR, PERF_INC_POL, 2, 2),
        entry(SUB_PROCESSOR, PERF_DEC_POL, 1, 1),
        entry(SUB_PROCESSOR, PERF_INC_TIME, 1, 1),
        entry(SUB_PROCESSOR, PERF_INC_TIME_1, 1, 1),
        entry(SUB_PROCESSOR, LATENCY_PERF, 99, 99),
        entry(SUB_PROCESSOR, LATENCY_PERF_1, 99, 99),
        entry(SUB_PROCESSOR, PERF_AUTO, 1, 1),
        entry(SUB_PROCESSOR, HETERO_POL, 4, 4),
        entry(SUB_PROCESSOR, SCHED_POL, 5, 5),
        entry(SUB_PROCESSOR, SHORT_SCHED_POL, 2, 2),
        entry(SUB_PROCESSOR, COOL_POL, 1, 1),
        // Discos: NVMe sem latência de transição (0 ms AC = sempre em PS0) e SATA AHCI sempre Ativo.
        entry(SUB_DISK, DISK_IDLE, 0, 0),
        entry(SUB_DISK, DISK_BURST, 0, 0),
        entry(SUB_DISK, AHCI_LPM, 0, 0),
        entry(SUB_DISK, AHCI_ADAPT, 0, 0),
        entry(SUB_DISK, NVME_PRIM_IDLE, 200, 200),
        entry(SUB_DISK, NVME_PRIM_LAT, 0, 10),
        entry(SUB_DISK, NVME_SEC_IDLE, 2000, 2000),
        entry(SUB_DISK, NVME_SEC_LAT, 0, 10),
        // PCIe/USB/Wi-Fi sem economia de link (zero engasgo em GPU, mouse, controle, DAC e ping).
        entry(SUB_PCIE, PCIE_ASPM, 0, 0),
        entry(SUB_USB, USB_SUSP, 0, 0),
        entry(SUB_USB, USB3_LPM, 0, 0),
        entry(SUB_WIRELESS, WIFI_POWER, 0, 0),
        entry(SUB_GRAPHICS, GPU_PREF, 0, 0),
        // Pausa troca de papel de parede para evitar engasgo do DWM durante o jogo.
        entry(SUB_BG, SLIDESHOW, 1, 1),
        entry(SUB_IR, IR_DEEPSLEEP, 1, 1),
        entry(SUB_IR, IR_COALTIME, 0, 0),
    ]
}

fn write_text(g: &GUID, text: &str, desc: bool) {
    let w: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let bytes = std::slice::from_raw_parts(w.as_ptr() as *const u8, w.len() * 2);
        if desc {
            let _ = PowerWriteDescription(None, g, None, None, bytes);
        } else {
            let _ = PowerWriteFriendlyName(None, g, None, None, bytes);
        }
    }
}

fn write_entry(scheme: &GUID, e: &Entry) -> bool {
    unsafe {
        let ac_ok = PowerWriteACValueIndex(None, scheme, Some(&e.sub), Some(&e.set), e.ac).0 == 0;
        let dc_ok = PowerWriteDCValueIndex(None, scheme, Some(&e.sub), Some(&e.set), e.dc) == 0;
        ac_ok && dc_ok
    }
}

fn apply_settings(g: &GUID, name: &str, desc: &str, vals: &[Entry]) -> bool {
    write_text(g, name, false);
    write_text(g, desc, true);
    let mut core_ok = 0usize;
    for e in vals {
        let ok = write_entry(g, e);
        if ok && e.sub == SUB_PROCESSOR && matches!(e.set, MIN_STATE | EPP | BOOST_MODE | PARK_MIN) {
            core_ok += 1;
        }
    }
    if active().is_some_and(|a| a.eq_ignore_ascii_case(&guid_str(g))) {
        unsafe {
            let _ = PowerSetActiveScheme(None, Some(g));
        }
    }
    core_ok == 4
}

/// Duplica sempre a partir do Equilibrado (existe também em notebooks Modern Standby S0ix),
/// caindo para o plano ativo só se até o Equilibrado não estiver listado.
fn base_scheme(plans: &[Plan]) -> Option<GUID> {
    if plans.iter().any(|p| p.guid == BALANCED) {
        return Some(BALANCED);
    }
    active().and_then(|id| parse_guid(&id)).or_else(|| plans.first().map(|p| p.guid))
}

fn duplicate_scheme(base: &GUID) -> Option<GUID> {
    unsafe {
        let mut p: *mut GUID = std::ptr::null_mut();
        if PowerDuplicateScheme(None, base, &mut p).0 != 0 || p.is_null() {
            return None;
        }
        let g = *p;
        let _ = LocalFree(Some(HLOCAL(p as *mut _)));
        Some(g)
    }
}

/// O plano do Prisma tem este nome em algum idioma (`pt` é o nome em português).
pub fn is_prisma(name: &str, pt: &str) -> bool {
    crate::i18n::every(pt).any(|n| n == name)
}

/// Acha o plano do Prisma por qualquer nome que ele já teve e atualiza nome e descrição no idioma atual.
fn find_prisma<'a>(plans: &'a [Plan], pt: &str, desc_pt: &str) -> Option<&'a Plan> {
    let p = plans.iter().find(|p| is_prisma(&p.name, pt))?;
    let name = crate::i18n::tr(pt);
    if p.name != name {
        write_text(&p.guid, &name, false);
        write_text(&p.guid, &crate::i18n::tr(desc_pt), true);
    }
    Some(p)
}

/// Troca o nome dos planos do Prisma que existirem para o idioma atual, sem criar nenhum.
pub fn rename_prisma_plans() {
    let plans = list();
    find_prisma(&plans, NAME_REST, DESC_REST);
    find_prisma(&plans, NAME_GAME, DESC_GAME);
}

fn sync_one(plans: &[Plan], pt: &str, desc_pt: &str, vals: &[Entry]) -> (Option<String>, bool) {
    let name = crate::i18n::tr(pt);
    let desc = crate::i18n::tr(desc_pt);
    if let Some(p) = find_prisma(plans, pt, desc_pt) {
        return (Some(p.id.clone()), apply_settings(&p.guid, &name, &desc, vals));
    }
    let Some(base) = base_scheme(plans) else { return (None, false) };
    let Some(g) = duplicate_scheme(&base) else { return (None, false) };
    let ok = apply_settings(&g, &name, &desc, vals);
    (Some(guid_str(&g)), ok)
}

/// Cria os planos que faltam e reaplica todos os ajustes nos existentes mantendo o mesmo GUID.
pub fn reapply_prisma_plans() -> PrismaPlans {
    let plans = list();
    let x3d = is_dual_ccd_x3d();
    let (rest, ok_r) = sync_one(&plans, NAME_REST, DESC_REST, rest_settings());
    let (game, ok_g) = sync_one(&plans, NAME_GAME, DESC_GAME, &game_settings(x3d));
    PrismaPlans { rest, game, applied: ok_r && ok_g }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mode {
    Rest,
    Load,
    Game,
}

/// Trecho da linha do tempo da tela Energia.
#[derive(Clone)]
pub struct Span {
    pub mode: Mode,
    pub label: String,
    pub start: Instant,
    pub end: Option<Instant>,
}

pub struct Detector {
    pub mode: Mode,
    pub game_exe: String,
    pub game_pid: u32,
    pub since: Instant,
    pub timeline: Vec<Span>,
    gpu_since: Option<Instant>,
    cpu_since: Option<Instant>,
    last_load: Option<Instant>,
    /// Jogos abertos pelo launcher: (pid, nome do exe).
    launched: Vec<(u32, String)>,
}

const LIBRARIES: &[&str] = &[
    "\\steamapps\\common\\",
    "\\epic games\\",
    "\\gog games\\",
    "\\gog galaxy\\games\\",
    "\\xboxgames\\",
    "\\ubisoft game launcher\\games\\",
    "\\ea games\\",
];

/// Usam a GPU em tela cheia sem ser jogo: navegador, vídeo, acesso remoto, gravação, edição e
/// os próprios lançadores. Também os programas de ferramenta que moram na pasta da Steam.
const NOT_GAMES: &[&str] = &[
    "chrome.exe", "msedge.exe", "firefox.exe", "zen.exe", "brave.exe", "opera.exe", "vivaldi.exe", "arc.exe", "librewolf.exe", "floorp.exe", "waterfox.exe",
    "vlc.exe", "mpc-hc64.exe", "mpc-hc.exe", "mpc-be64.exe", "mpv.exe", "potplayermini64.exe", "potplayermini.exe", "kodi.exe", "plex.exe", "stremio.exe", "photos.exe", "applicationframehost.exe",
    "parsecd.exe", "moonlight.exe", "anydesk.exe", "teamviewer.exe", "mstsc.exe", "msrdc.exe", "rustdesk.exe",
    "discord.exe", "obs64.exe", "spotify.exe", "powerpnt.exe", "resolve.exe", "blender.exe", "photoshop.exe", "afterfx.exe", "adobe premiere pro.exe",
    "gamebar.exe", "playnite.fullscreenapp.exe", "playnite.desktopapp.exe",
    "losslessscaling.exe", "wallpaper64.exe", "wallpaper32.exe", "nvidia overlay.exe",
];

/// Programas de apoio que nascem com o jogo ou ficam abertos ao lado dele: o Windows, o Prisma e o
/// Prisma Launcher (prendia a sessão do Medidor com 0 FPS), as lojas e os vigias de travamento.
const HELPERS: &[&str] = &[
    "explorer.exe", "searchhost.exe", "startmenuexperiencehost.exe", "shellexperiencehost.exe", "textinputhost.exe", "lockapp.exe",
    "prisma.exe", "prisma-launcher.exe", "unitycrashhandler64.exe", "unitycrashhandler32.exe",
    "steam.exe", "steamwebhelper.exe", "epicgameslauncher.exe", "galaxyclient.exe", "eadesktop.exe", "upc.exe", "battle.net.exe", "xboxpcapp.exe",
];

/// Programa de apoio (lista acima, ou vigia de travamento de outra engine): nunca ganha linha de jogo.
pub fn is_helper(exe: &str) -> bool {
    HELPERS.iter().any(|h| exe.eq_ignore_ascii_case(h)) || is_crash_helper(exe)
}

/// Vigia de travamento (UnityCrashHandler64.exe, CrashReportClient.exe...): nunca é escolha da pessoa.
pub fn is_crash_helper(exe: &str) -> bool {
    let low = exe.to_ascii_lowercase();
    ["crashhandler", "crashreport", "crashpad", "crashsender"].iter().any(|c| low.contains(c))
}

/// Programa que nunca é jogo, mesmo em tela cheia.
pub fn not_game(exe: &str) -> bool {
    is_helper(exe) || NOT_GAMES.iter().any(|n| exe.eq_ignore_ascii_case(n))
}

pub fn in_library(path: &str) -> bool {
    let low = path.to_ascii_lowercase();
    LIBRARIES.iter().any(|l| low.contains(l))
}

/// O programa é um jogo: está na lista explícita ou (sem ser navegador, player ou apoio) está em
/// tela cheia ou dentro de uma pasta de biblioteca de jogos.
pub fn is_game(exe: &str, path: &str, covers_monitor: bool, extra_games: &[String]) -> bool {
    extra_games.iter().any(|g| g.eq_ignore_ascii_case(exe))
        || (!not_game(exe) && (covers_monitor || in_library(path)))
}

/// O programa da janela em primeiro plano agora é um jogo?
pub fn foreground_is_game(extra_games: &[String]) -> bool {
    let fg = unsafe { GetForegroundWindow() };
    if fg.is_invalid() || fg == unsafe { GetShellWindow() } {
        return false;
    }
    let pid = procs::window_pid(fg);
    let Some(path) = procs::image_path(pid) else { return false };
    let exe = procs::exe_name(&path);
    is_game(&exe, &path, fullscreen::covers_monitor(fg), extra_games)
}

pub enum Event {
    None,
    Enter { game: Option<String> },
    Leave,
}

impl Detector {
    pub fn new() -> Self {
        Self {
            mode: Mode::Rest,
            game_exe: String::new(),
            game_pid: 0,
            since: Instant::now(),
            timeline: vec![Span { mode: Mode::Rest, label: "Repouso".into(), start: Instant::now(), end: None }],
            gpu_since: None,
            cpu_since: None,
            last_load: None,
            launched: Vec::new(),
        }
    }

    /// O launcher abriu este jogo: quando for o primeiro plano, entra no modo jogo na hora.
    pub fn hint(&mut self, pid: u32, exe: &str) {
        self.launched.retain(|(p, _)| *p != pid);
        self.launched.push((pid, procs::exe_name(&exe.replace('/', "\\"))));
    }

    pub fn unhint(&mut self, pid: u32) {
        self.launched.retain(|(p, _)| *p != pid);
    }

    /// Esquece os jogos avisados cujo processo já saiu (o aviso de parada pode ter se perdido).
    fn prune(&mut self, alive: impl Fn(u32) -> bool) {
        self.launched.retain(|(p, _)| alive(*p));
    }

    fn hinted(&self, pid: u32, exe: &str) -> bool {
        self.launched.iter().any(|(p, n)| *p == pid || n.eq_ignore_ascii_case(exe))
    }

    fn set_mode(&mut self, mode: Mode, label: &str) {
        let now = Instant::now();
        if let Some(l) = self.timeline.last_mut() {
            l.end = Some(now);
        }
        self.timeline.push(Span { mode, label: label.into(), start: now, end: None });
        let cut = now.checked_sub(Duration::from_secs(2 * 3600));
        if let Some(cut) = cut {
            self.timeline.retain(|s| s.end.map_or(true, |e| e > cut));
        }
        self.mode = mode;
        self.since = now;
    }

    /// `groups` traz a GPU de cada programa: jogo é quem desenha, não quem divide a tela com ele.
    pub fn tick(&mut self, cfg: &Config, cpu: f32, gpu: f32, groups: &[crate::sys::monitor::Group]) -> Event {
        let now = Instant::now();
        self.prune(procs::is_alive);
        let gpu_on = cfg.rule_gpu && gpu > cfg.load_gpu_pct as f32;
        let cpu_on = cfg.rule_cpu && cpu > cfg.load_cpu_pct as f32;
        self.gpu_since = if gpu_on { self.gpu_since.or(Some(now)) } else { None };
        self.cpu_since = if cpu_on { self.cpu_since.or(Some(now)) } else { None };
        let gpu_load = self.gpu_since.is_some_and(|t| now - t >= Duration::from_secs(cfg.load_gpu_secs as u64));
        let cpu_load = self.cpu_since.is_some_and(|t| now - t >= Duration::from_secs(cfg.load_cpu_secs as u64));

        crate::sys::monitor::GPU_WANTED.store(self.mode == Mode::Game, std::sync::atomic::Ordering::Relaxed);
        let fg = unsafe { GetForegroundWindow() };
        let mut game: Option<(String, u32)> = None;
        if !fg.is_invalid() && fg != unsafe { GetShellWindow() } {
            let pid = procs::window_pid(fg);
            if let Some(path) = procs::image_path(pid) {
                let exe = procs::exe_name(&path);
                let known = not_game(&exe);
                let cover = cfg.rule_fullscreen && fullscreen::covers_monitor(fg);
                let lib = cfg.rule_library && in_library(&path);
                let candidate = !known && (cover || lib);
                crate::sys::monitor::GPU_WANTED.store(candidate || self.mode == Mode::Game, std::sync::atomic::Ordering::Relaxed);
                let own = groups.iter().find(|g| g.pids.contains(&pid)).map_or(0.0, |g| g.gpu);
                if self.hinted(pid, &exe) || (candidate && ((cover && own >= 10.0) || (lib && own >= 3.0))) {
                    game = Some((exe, pid));
                }
            }
        }

        let load = game.is_some() || gpu_load || cpu_load;
        if load {
            self.last_load = Some(now);
        }
        match (self.mode, &game) {
            (Mode::Rest | Mode::Load, Some((exe, pid))) => {
                self.game_exe = exe.clone();
                self.game_pid = *pid;
                let label = exe.trim_end_matches(".exe").to_string();
                self.set_mode(Mode::Game, &label);
                return Event::Enter { game: Some(exe.clone()) };
            }
            (Mode::Game, Some((exe, pid))) if *pid != self.game_pid => {
                self.game_exe = exe.clone();
                self.game_pid = *pid;
            }
            (Mode::Rest, None) if load => {
                self.set_mode(Mode::Load, "Carga alta");
                return Event::Enter { game: None };
            }
            _ => {}
        }
        if self.mode != Mode::Rest && !load {
            let idle = self.last_load.map_or(true, |t| now - t >= Duration::from_secs(60));
            if idle {
                self.game_exe.clear();
                self.game_pid = 0;
                self.set_mode(Mode::Rest, "Repouso");
                return Event::Leave;
            }
        }
        Event::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launcher_and_crash_handler_are_not_games() {
        assert!(not_game("Prisma-Launcher.exe") && not_game("UnityCrashHandler64.exe"));
        assert!(!not_game("Castlevania Belmont's Curse.exe"));
        assert!(is_helper("CrashReportClient.exe") && is_helper("Steam.exe") && !is_helper("CrashBandicootNSTrilogy.exe") && !is_helper("vlc.exe"));
    }

    #[test]
    fn hint_matches_pid() {
        let mut d = Detector::new();
        d.hint(10, r"C:\G\Hades.exe");
        assert!(d.hinted(10, "other.exe"));
    }

    #[test]
    fn hint_matches_exe_name_any_case() {
        let mut d = Detector::new();
        d.hint(10, r"C:\G\Launcher.exe");
        assert!(d.hinted(99, "LAUNCHER.EXE"));
        assert!(!d.hinted(99, "game.exe"));
    }

    #[test]
    fn hint_normalises_forward_slashes() {
        let mut d = Detector::new();
        d.hint(10, "C:/G/Hades.exe");
        assert!(d.hinted(99, "hades.exe"));
    }

    #[test]
    fn prune_drops_dead_pids() {
        let mut d = Detector::new();
        d.hint(10, r"C:\G\A.exe");
        d.hint(11, r"C:\G\B.exe");
        d.prune(|p| p == 11);
        assert!(!d.hinted(10, "x.exe") && !d.hinted(99, "a.exe"));
        assert!(d.hinted(11, "x.exe"));
    }

    #[test]
    fn unhint_removes() {
        let mut d = Detector::new();
        d.hint(10, r"C:\G\Launcher.exe");
        d.unhint(10);
        assert!(!d.hinted(10, "x.exe"));
        assert!(!d.hinted(99, "launcher.exe"));
    }

    #[test]
    fn is_game_checks_explicit_list_library_fullscreen_and_not_games() {
        let extra = vec!["mygame.exe".to_string()];
        assert!(is_game("MyGame.exe", r"C:\Games\MyGame.exe", false, &extra));
        assert!(is_game("hades.exe", r"D:\Steam\steamapps\common\Hades\hades.exe", false, &[]));
        assert!(is_game("indie.exe", r"C:\indie.exe", true, &[]));
        assert!(!is_game("indie.exe", r"C:\indie.exe", false, &[]));
        assert!(!is_game("chrome.exe", r"C:\Program Files\Chrome\chrome.exe", true, &[]));
        assert!(!is_game("prisma.exe", r"D:\steamapps\common\prisma.exe", true, &[]));
    }

    #[test]
    fn asymmetric_x3d_detection() {
        let mb = 1024 * 1024;
        assert!(!is_asymmetric_x3d("AMD Ryzen 7 5800X 8-Core Processor", &[32 * mb]));
        assert!(!is_asymmetric_x3d("AMD Ryzen 7 7800X3D 8-Core Processor", &[96 * mb]));
        assert!(!is_asymmetric_x3d("AMD Ryzen 9 7950X 16-Core Processor", &[32 * mb, 32 * mb]));
        assert!(is_asymmetric_x3d("AMD Ryzen 9 7950X3D 16-Core Processor", &[96 * mb, 32 * mb]));
        assert!(is_asymmetric_x3d("AMD Ryzen 9 9950X3D 16-Core Processor", &[96 * mb, 32 * mb]));
        assert!(!is_asymmetric_x3d("Intel(R) Core(TM) Ultra 9 285K", &[36 * mb]));
    }

    fn find_val(list: &[Entry], sub: GUID, set: GUID) -> (u32, u32) {
        let e = list.iter().find(|e| e.sub == sub && e.set == set).expect("setting ausente");
        (e.ac, e.dc)
    }

    fn assert_unique(list: &[Entry]) {
        for (i, a) in list.iter().enumerate() {
            assert!(!list[i + 1..].iter().any(|b| b.sub == a.sub && b.set == a.set), "GUID repetido: {:?}", a.set);
        }
    }

    #[test]
    fn rest_plan_invariants() {
        let r = rest_settings();
        assert_unique(r);
        assert_eq!(find_val(r, SUB_NONE, PERSONALITY), (2, 2));
        assert_eq!(find_val(r, SUB_PROCESSOR, MIN_STATE), (5, 5));
        assert_eq!(find_val(r, SUB_PROCESSOR, MAX_STATE), (100, 100));
        assert_eq!(find_val(r, SUB_PROCESSOR, EPP), (65, 80));
        assert_eq!(find_val(r, SUB_PROCESSOR, EPP_1), (65, 80));
        assert_eq!(find_val(r, SUB_PROCESSOR, BOOST_MODE), (3, 3));
        assert_eq!(find_val(r, SUB_PROCESSOR, PARK_MIN), (10, 5));
        assert_eq!(find_val(r, SUB_PROCESSOR, PARK_MIN_1), (0, 0));
        assert_eq!(find_val(r, SUB_PROCESSOR, IDLE_DISABLE), (0, 0));
        assert_eq!(find_val(r, SUB_DISK, DISK_IDLE), (0, 300));
        assert_eq!(find_val(r, SUB_DISK, NVME_PRIM_LAT), (15, 50));
        assert_eq!(find_val(r, SUB_PCIE, PCIE_ASPM), (0, 2));
        assert_eq!(find_val(r, SUB_USB, USB_SUSP), (0, 1));
    }

    #[test]
    fn game_plan_invariants_and_x3d_parking() {
        let normal = game_settings(false);
        assert_unique(&normal);
        assert_eq!(find_val(&normal, SUB_NONE, PERSONALITY), (2, 2));
        assert_eq!(find_val(&normal, SUB_PROCESSOR, MIN_STATE), (5, 5));
        assert_eq!(find_val(&normal, SUB_PROCESSOR, MAX_STATE), (100, 100));
        assert_eq!(find_val(&normal, SUB_PROCESSOR, EPP), (0, 20));
        assert_eq!(find_val(&normal, SUB_PROCESSOR, EPP_1), (0, 15));
        assert_eq!(find_val(&normal, SUB_PROCESSOR, BOOST_MODE), (2, 4));
        assert_eq!(find_val(&normal, SUB_PROCESSOR, BOOST_POL), (100, 80));
        assert_eq!(find_val(&normal, SUB_PROCESSOR, PARK_MIN), (100, 50));
        assert_eq!(find_val(&normal, SUB_PROCESSOR, IDLE_DISABLE), (0, 0));
        assert_eq!(find_val(&normal, SUB_DISK, NVME_PRIM_LAT), (0, 10));
        assert_eq!(find_val(&normal, SUB_DISK, NVME_SEC_LAT), (0, 10));
        assert_eq!(find_val(&normal, SUB_DISK, AHCI_LPM), (0, 0));
        assert_eq!(find_val(&normal, SUB_PCIE, PCIE_ASPM), (0, 0));
        assert_eq!(find_val(&normal, SUB_USB, USB_SUSP), (0, 0));
        assert_eq!(find_val(&normal, SUB_USB, USB3_LPM), (0, 0));
        assert_eq!(find_val(&normal, SUB_BG, SLIDESHOW), (1, 1));

        let x3d = game_settings(true);
        assert_unique(&x3d);
        assert_eq!(find_val(&x3d, SUB_PROCESSOR, PARK_MIN), (0, 0));
        assert_eq!(find_val(&x3d, SUB_PROCESSOR, PARK_MIN_1), (0, 0));
    }
}

//! Leitor binário 100% seguro (zero panic, zero `dbghelp.dll`) de minidumps (`MDMP` e `PAGEDU64`)
//! em `C:\Windows\Minidump\*.dmp` e `C:\Windows\LiveKernelReports\WATCHDOG\*.dmp`,
//! mais decodificador forense de parâmetros BugCheck (`Arg1..Arg4`) e registros WHEA/CPER.

use std::collections::HashSet;
use std::fs::File;
use std::io::Read;
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

use crate::sys::events::Event;

/// Limite máximo lido por arquivo `.dmp` (cabeçalho + diretório + streams relevantes).
const MAX_DUMP_READ_BYTES: usize = 2 * 1024 * 1024;
const MAX_MDMP_STREAMS: usize = 64;
const MAX_MODULES: usize = 512;

const STREAM_MODULE_LIST: u32 = 4;
const STREAM_EXCEPTION: u32 = 6;
const STREAM_SYSTEM_INFO: u32 = 7;
const STREAM_UNLOADED_MODULE_LIST: u32 = 14;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct MinidumpInfo {
    #[serde(default)]
    pub file_name: String,
    #[serde(default)]
    pub format: String,
    #[serde(default)]
    pub bugcheck_code: u32,
    #[serde(default)]
    pub bugcheck_args: [u64; 4],
    #[serde(default)]
    pub timestamp_secs: u64,
    #[serde(default)]
    pub os_build: u32,
    #[serde(default)]
    pub faulting_module: Option<String>,
    #[serde(default)]
    pub third_party_modules: Vec<String>,
    #[serde(default)]
    pub unloaded_modules: Vec<String>,
    #[serde(default)]
    pub param_hint: Option<String>,
}

fn read_u16_le(buf: &[u8], off: usize) -> Option<u16> {
    let s = buf.get(off..off.checked_add(2)?)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

fn read_u32_le(buf: &[u8], off: usize) -> Option<u32> {
    let s = buf.get(off..off.checked_add(4)?)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_u64_le(buf: &[u8], off: usize) -> Option<u64> {
    let s = buf.get(off..off.checked_add(8)?)?;
    Some(u64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))
}

fn read_mdmp_string(buf: &[u8], rva: usize) -> Option<String> {
    let byte_len = read_u32_le(buf, rva)? as usize;
    if byte_len == 0 || byte_len > 2048 || (byte_len & 1) != 0 {
        return None;
    }
    let start = rva.checked_add(4)?;
    let end = start.checked_add(byte_len)?;
    let raw = buf.get(start..end)?;
    let units: Vec<u16> = raw.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    let s = String::from_utf16_lossy(&units);
    let trimmed = s.trim_end_matches('\0').trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn module_basename(path: &str) -> String {
    path.rsplit(['\\', '/']).next().unwrap_or(path).trim().to_string()
}

/// True para drivers inbox padrão do Windows (para destacar módulos `.sys` de terceiros no dump).
pub fn is_windows_inbox_module(name: &str) -> bool {
    let low = module_basename(name).to_ascii_lowercase();
    const INBOX: &[&str] = &[
        "ntoskrnl.exe", "hal.dll", "kdcom.dll", "mcupdate_authenticamd.dll", "mcupdate_genuineintel.dll",
        "clfs.sys", "tm.sys", "pshed.dll", "bootvid.dll", "ci.dll", "cng.sys", "wdf01000.sys",
        "wdfldr.sys", "acpi.sys", "acpiex.sys", "wmilib.sys", "pci.sys", "msisadrv.sys", "vdrvroot.sys",
        "pdc.sys", "partmgr.sys", "spaceport.sys", "volmgr.sys", "volmgrx.sys", "mountmgr.sys",
        "storahci.sys", "stornvme.sys", "storport.sys", "ehstorclass.sys", "fileinfo.sys", "wof.sys",
        "fltmgr.sys", "ntfs.sys", "ndis.sys", "netio.sys", "ksecdd.sys", "ksecpkg.sys", "tcpip.sys",
        "fwpkclnt.sys", "wfplwfs.sys", "volsnap.sys", "rdyboost.sys", "mup.sys", "iorate.sys",
        "disk.sys", "classpnp.sys", "crashdmp.sys", "dump_storport.sys", "dump_stornvme.sys",
        "dump_storahci.sys", "dump_dumpfve.sys", "dxgkrnl.sys", "dxgmms2.sys", "watchdog.sys",
        "win32k.sys", "win32kbase.sys", "win32kfull.sys", "cdd.dll", "basicdisplay.sys", "basicrender.sys",
        "usbxhci.sys", "ucx01000.sys", "usbhub3.sys", "usbccgp.sys", "hidusb.sys", "hidclass.sys",
        "hidparse.sys", "kbdclass.sys", "mouclass.sys", "kbdhid.sys", "mouhid.sys", "hdaudbus.sys",
        "portcls.sys", "drmk.sys", "ks.sys", "ksthunk.sys", "afd.sys", "tdx.sys", "netbt.sys",
        "pacer.sys", "rdbss.sys", "nsiproxy.sys", "npsvctrig.sys", "mssmbios.sys", "gpuenergydrv.sys",
        "dfsc.sys", "bam.sys", "ahcache.sys", "compositebus.sys", "kdnic.sys", "umbus.sys",
        "swenum.sys", "rdpbus.sys", "condrv.sys", "null.sys", "beep.sys", "msfs.sys", "npfs.sys",
        "cdrom.sys", "fvevol.sys", "wdfilter.sys", "wdboot.sys", "wdnisdrv.sys", "luafv.sys",
        "wcifs.sys", "cldflt.sys", "storqosflt.sys", "bindflt.sys", "lltdio.sys", "mslldp.sys",
        "rspndr.sys", "wanarp.sys", "ndisuio.sys", "nwifi.sys", "vwififlt.sys", "vwifibus.sys",
        "http.sys", "bowser.sys", "mpsdrv.sys", "mrxsmb.sys", "mrxsmb20.sys", "srvnet.sys", "srv2.sys",
        "peauth.sys", "tcpipreg.sys", "ndu.sys", "raspppoe.sys", "ndistapi.sys", "ndiswan.sys",
        "rasl2tp.sys", "raspptp.sys", "rassstp.sys", "agilevpn.sys", "bthport.sys", "bthusb.sys",
        "rfcomm.sys", "bthenum.sys", "hidbth.sys", "intelppm.sys", "amdppm.sys", "processr.sys",
        "hvix64.exe", "hvax64.exe", "winhvr.sys", "vmbus.sys", "vmbkmcl.sys", "vhdmp.sys",
        "winnat.sys", "mmcss.sys", "monitor.sys", "wmiacpi.sys", "cmbatt.sys", "battc.sys",
    ];
    if INBOX.contains(&low.as_str()) {
        return true;
    }
    low.starts_with("dump_") || low.starts_with("api-ms-win-")
}

/// Rótulo amigável de drivers de terceiros conhecidos em minidumps.
pub fn describe_third_party_driver(mod_name: &str) -> Option<&'static str> {
    let low = module_basename(mod_name).to_ascii_lowercase();
    match low.as_str() {
        "nvlddmkm.sys" | "nvvad64v.sys" | "nvhda64v.sys" => Some("NVIDIA GPU/Audio"),
        "amdkmdag.sys" | "amdwddmg.sys" | "amdkmpfd.sys" => Some("AMD GPU"),
        "igdkmd64.sys" | "igdkmdn64.sys" => Some("Intel GPU"),
        "atc.sys" | "gzflt.sys" | "vlflt.sys" | "bdvedisk.sys" | "bdfndisf6.sys" | "trufos.sys" => Some("Bitdefender"),
        "klif.sys" | "klhk.sys" | "klwtp.sys" | "kl1.sys" => Some("Kaspersky"),
        "aswsnx.sys" | "aswmonflt.sys" | "aswsp.sys" => Some("Avast/AVG"),
        "eamonm.sys" | "ehdrv.sys" => Some("ESET"),
        "vgk.sys" => Some("Riot Vanguard"),
        "bedaisy.sys" => Some("BattlEye"),
        "easyanticheat.sys" | "easyanticheat_eos.sys" => Some("Easy Anti-Cheat"),
        "faceit.sys" => Some("FACEIT Anti-Cheat"),
        "rt640x64.sys" | "rt25cx21x64.sys" | "rtwlanu.sys" => Some("Realtek NIC/Wi-Fi"),
        "e1d68x64.sys" | "e2fn.sys" | "netwtw10.sys" | "netwtw12.sys" | "netwtw14.sys" => Some("Intel NIC/Wi-Fi"),
        "e2xw10x64.sys" | "kfe10x64.sys" => Some("Killer Network"),
        "winring0x64.sys" | "ene.sys" | "asio2.sys" | "asio3.sys" | "gdrv.sys" | "rtcore64.sys" => Some("Driver legado RGB/HW"),
        "vigembus.sys" | "hidhide.sys" | "vjoy.sys" => Some("Controle virtual/HID"),
        _ => {
            // Tenta casar prefixo de 4 caracteres do basename na tabela de pool tags (UTF-8 seguro).
            let tag4: String = module_basename(mod_name).chars().take(4).collect();
            if tag4.chars().count() == 4 {
                if let Some((drv, _, _)) = super::pool::lookup_static_tag(&tag4) {
                    return Some(drv);
                }
            }
            None
        }
    }
}

/// Decodificação forense específica dos argumentos (`Arg1..Arg4`) para os BugChecks mais críticos.
pub fn decode_bugcheck_params(code: u32, args: &[u64; 4]) -> Option<String> {
    match code {
        0x133 => match args[0] {
            0 => Some("Arg1=0x0: único DPC de um driver monopolizou a CPU acima do limite (culpado isolado: GPU, NVMe/AHCI, Wi-Fi ou USB).".into()),
            1 => Some("Arg1=0x1: tempo acumulado de DPCs excedeu o watchdog (tempestade de interrupções / múltiplos drivers presos em DISPATCH_LEVEL).".into()),
            other => Some(format!("Arg1=0x{other:X}: violação DPC Watchdog.")),
        },
        0x9F => match args[0] {
            3 => Some(format!("Arg1=0x3: objeto de dispositivo (0x{:X}) bloqueou um IRP de energia (suspensão/desligamento/driver travado).", args[1])),
            4 => Some("Arg1=0x4: transição síncrona de energia/PnP expirou por deadlock entre drivers.".into()),
            other => Some(format!("Arg1=0x{other:X}: falha de transição de estado de energia de driver.")),
        },
        0x116 => Some(format!(
            "TDR de GPU: contexto 0x{:X}, rotina do driver 0x{:X}, status 0x{:X}{}.",
            args[0],
            args[1],
            args[2],
            match args[2] as u32 {
                0xC000_009A => " (STATUS_INSUFFICIENT_RESOURCES)",
                0xC000_0001 => " (STATUS_UNSUCCESSFUL)",
                0xC000_00B5 => " (STATUS_IO_TIMEOUT)",
                _ => "",
            }
        )),
        0x124 => match args[0] {
            0 => Some("Arg1=0x0: Machine Check Exception (CPU core/cache/interconnect — conferir Vcore, Curve Optimizer, temperatura e BIOS).".into()),
            4 => Some("Arg1=0x4: erro fatal PCI Express (slot GPU, riser, NVMe ou root port da placa-mãe).".into()),
            7 => Some("Arg1=0x7: erro fatal de hardware reportado no boot (WHEA).".into()),
            0x10 => Some("Arg1=0x10: erro fatal de hardware reportado por driver de dispositivo (NVMe/PCIe).".into()),
            other => Some(format!("Arg1=0x{other:X}: erro fatal WHEA de hardware.")),
        },
        0x1A => match args[0] {
            0x41790 | 0x41792 => Some(format!("Arg1=0x{:X}: tabela de páginas (PTE) corrompida — forte indício de instabilidade de RAM/XMP.", args[0])),
            0x61941 => Some("Arg1=0x61941: violação de acesso de página no kernel.".into()),
            0x41287 | 0x41284 => Some("Arg1: erro ao trazer página do pagefile/disco.".into()),
            other => Some(format!("Arg1=0x{other:X}: subtipo de MEMORY_MANAGEMENT.")),
        },
        0x50 => {
            let op = match args[1] {
                0 => "leitura",
                1 => "escrita",
                2 => "execução",
                _ => "acesso",
            };
            Some(format!("Falha de {op} em endereço inválido 0x{:X} (IP 0x{:X}).", args[0], args[2]))
        }
        0xD1 | 0x0A => {
            let rw = if args[2] == 0 { "leitura" } else if args[2] == 1 { "escrita" } else { "execução" };
            Some(format!("Acesso inválido ({rw}) em 0x{:X} no IRQL {} (IP 0x{:X}).", args[0], args[1], args[3]))
        }
        0x141 => Some(format!("LiveKernel WATCHDOG TDR de vídeo (contexto 0x{:X}, driver 0x{:X}, status 0x{:X}).", args[0], args[1], args[2])),
        _ => None,
    }
}

/// Analisa um buffer binário de dump (`MDMP` ou `PAGEDU64`), 100% bounds-checked e sem panics.
pub fn parse_dump_bytes(bytes: &[u8], file_name: &str) -> Option<MinidumpInfo> {
    if bytes.len() < 32 {
        return None;
    }
    if &bytes[0..4] == b"MDMP" {
        parse_mdmp(bytes, file_name)
    } else if bytes.len() >= 0x60 && &bytes[0..8] == b"PAGEDU64" {
        parse_pagedu64(bytes, file_name)
    } else {
        None
    }
}

fn parse_mdmp(bytes: &[u8], file_name: &str) -> Option<MinidumpInfo> {
    let stream_count = (read_u32_le(bytes, 8)? as usize).min(MAX_MDMP_STREAMS);
    let dir_rva = read_u32_le(bytes, 12)? as usize;
    let timestamp_secs = read_u32_le(bytes, 20)? as u64;

    let mut info = MinidumpInfo {
        file_name: file_name.to_string(),
        format: "MDMP".into(),
        timestamp_secs,
        ..Default::default()
    };

    let mut exc_addr: u64 = 0;
    let mut loaded_ranges: Vec<(u64, u64, String)> = Vec::new();
    let mut seen_3p: HashSet<String> = HashSet::new();

    for i in 0..stream_count {
        let entry_off = match dir_rva.checked_add(i.checked_mul(12)?) {
            Some(o) => o,
            None => break,
        };
        let Some(stream_type) = read_u32_le(bytes, entry_off) else { break };
        let Some(data_size) = read_u32_le(bytes, entry_off + 4) else { break };
        let Some(data_rva) = read_u32_le(bytes, entry_off + 8) else { break };
        let rva = data_rva as usize;
        let sz = data_size as usize;
        if sz == 0 || rva.checked_add(sz).is_none_or(|end| end > bytes.len()) {
            continue;
        }

        match stream_type {
            STREAM_SYSTEM_INFO if sz >= 24 => {
                // MINIDUMP_SYSTEM_INFO: BuildNumber em offset +16.
                if let Some(build) = read_u32_le(bytes, rva + 16) {
                    info.os_build = build;
                }
            }
            STREAM_EXCEPTION if sz >= 48 => {
                // MINIDUMP_EXCEPTION_STREAM: ThreadId(0), __align(4), ExceptionRecord começa em +8.
                // ExceptionCode(+8), ExceptionFlags(+12), ExceptionRecord(+16), ExceptionAddress(+24), NumberParameters(+32), __unused(+36), ExceptionInformation[0..4](+40..+72)
                if let Some(code) = read_u32_le(bytes, rva + 8) {
                    info.bugcheck_code = code;
                }
                exc_addr = read_u64_le(bytes, rva + 24).unwrap_or(0);
                let nparams = read_u32_le(bytes, rva + 32).unwrap_or(0).min(4) as usize;
                for p in 0..nparams {
                    if let Some(v) = read_u64_le(bytes, rva + 40 + p * 8) {
                        info.bugcheck_args[p] = v;
                    }
                }
            }
            STREAM_MODULE_LIST if sz >= 4 => {
                let n = (read_u32_le(bytes, rva).unwrap_or(0) as usize).min(MAX_MODULES);
                // MINIDUMP_MODULE tem 108 bytes: BaseOfImage(0, u64), SizeOfImage(8, u32), CheckSum(12, u32), TimeDateStamp(16, u32), ModuleNameRva(20, u32)
                for m in 0..n {
                    let mo = match rva.checked_add(4).and_then(|b| b.checked_add(m * 108)) {
                        Some(x) if x + 108 <= rva + sz => x,
                        _ => break,
                    };
                    let base = read_u64_le(bytes, mo).unwrap_or(0);
                    let msz = read_u32_le(bytes, mo + 8).unwrap_or(0) as u64;
                    let name_rva = read_u32_le(bytes, mo + 20).unwrap_or(0) as usize;
                    if let Some(full_name) = read_mdmp_string(bytes, name_rva) {
                        let base_name = module_basename(&full_name);
                        if base > 0 && msz > 0 {
                            loaded_ranges.push((base, base.saturating_add(msz), base_name.clone()));
                        }
                        if base_name.to_ascii_lowercase().ends_with(".sys") && !is_windows_inbox_module(&base_name) {
                            let key = base_name.to_ascii_lowercase();
                            if seen_3p.insert(key) {
                                info.third_party_modules.push(base_name);
                            }
                        }
                    }
                }
            }
            STREAM_UNLOADED_MODULE_LIST if sz >= 12 => {
                let hdr_sz = read_u32_le(bytes, rva).unwrap_or(0) as usize;
                let ent_sz = read_u32_le(bytes, rva + 4).unwrap_or(0) as usize;
                let n = (read_u32_le(bytes, rva + 8).unwrap_or(0) as usize).min(128);
                if hdr_sz >= 12 && ent_sz >= 24 {
                    let mut seen_u = HashSet::new();
                    for u in 0..n {
                        let uo = match rva.checked_add(hdr_sz).and_then(|b| b.checked_add(u * ent_sz)) {
                            Some(x) if x + 24 <= rva + sz => x,
                            _ => break,
                        };
                        let name_rva = read_u32_le(bytes, uo + 20).unwrap_or(0) as usize;
                        if let Some(full_name) = read_mdmp_string(bytes, name_rva) {
                            let base_name = module_basename(&full_name);
                            if base_name.to_ascii_lowercase().ends_with(".sys")
                                && !is_windows_inbox_module(&base_name)
                                && seen_u.insert(base_name.to_ascii_lowercase())
                            {
                                info.unloaded_modules.push(base_name);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    if exc_addr > 0 {
        if let Some((_, _, m)) = loaded_ranges.iter().find(|(lo, hi, _)| exc_addr >= *lo && exc_addr < *hi) {
            info.faulting_module = Some(m.clone());
        }
    }
    if info.faulting_module.is_none() {
        info.faulting_module = info.third_party_modules.first().cloned();
    }
    info.third_party_modules.truncate(12);
    info.unloaded_modules.truncate(8);
    if info.bugcheck_code != 0 {
        info.param_hint = decode_bugcheck_params(info.bugcheck_code, &info.bugcheck_args);
    }
    Some(info)
}

/// Analisa cabeçalho `DUMP_HEADER64` (`PAGEDU64`) usado pelos Kernel Minidumps reais de `C:\Windows\Minidump`.
fn parse_pagedu64(bytes: &[u8], file_name: &str) -> Option<MinidumpInfo> {
    // DUMP_HEADER64 offsets padrão x64:
    // 0x00 "PAGEDU64", 0x0C MinorVersion (OS Build), 0x38 BugCheckCode (u32), 0x40..0x60 BugCheckParameter1..4 (u64)
    let os_build = read_u32_le(bytes, 0x0C).unwrap_or(0);
    let bugcheck_code = read_u32_le(bytes, 0x38).unwrap_or(0);
    let bugcheck_args = [
        read_u64_le(bytes, 0x40).unwrap_or(0),
        read_u64_le(bytes, 0x48).unwrap_or(0),
        read_u64_le(bytes, 0x50).unwrap_or(0),
        read_u64_le(bytes, 0x58).unwrap_or(0),
    ];

    // Extrai nomes UTF-16LE de drivers `.sys` de terceiros (filtrando inbox ANTES de aplicar o limite).
    let third_party_modules = extract_utf16_third_party_sys_names(bytes, 16);
    let faulting_module = third_party_modules.first().cloned();
    let param_hint = if bugcheck_code != 0 {
        decode_bugcheck_params(bugcheck_code, &bugcheck_args)
    } else {
        None
    };

    Some(MinidumpInfo {
        file_name: file_name.to_string(),
        format: "PAGEDU64".into(),
        bugcheck_code,
        bugcheck_args,
        timestamp_secs: 0,
        os_build,
        faulting_module,
        third_party_modules,
        unloaded_modules: Vec::new(),
        param_hint,
    })
}

/// Procura padrões UTF-16LE `<ident>.sys` de terceiros dentro de um buffer de dump de kernel (máximo `limit` únicos).
fn extract_utf16_third_party_sys_names(bytes: &[u8], limit: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let len = bytes.len();
    if len < 16 {
        return out;
    }
    let mut i = 0usize;
    while i + 8 <= len && out.len() < limit {
        if bytes[i] == b'.'
            && bytes[i + 1] == 0
            && bytes[i + 2].eq_ignore_ascii_case(&b's')
            && bytes[i + 3] == 0
            && bytes[i + 4].eq_ignore_ascii_case(&b'y')
            && bytes[i + 5] == 0
            && bytes[i + 6].eq_ignore_ascii_case(&b's')
            && bytes[i + 7] == 0
        {
            let mut start = i;
            let mut steps = 0usize;
            while start >= 2 && steps < 48 {
                let lo = bytes[start - 2];
                let hi = bytes[start - 1];
                if hi == 0 && (lo.is_ascii_alphanumeric() || matches!(lo, b'_' | b'-' | b'.')) {
                    start -= 2;
                    steps += 1;
                } else {
                    break;
                }
            }
            if steps >= 2 {
                let mut name = String::with_capacity(steps + 4);
                let mut p = start;
                while p < i + 8 {
                    name.push(bytes[p] as char);
                    p += 2;
                }
                let key = name.to_ascii_lowercase();
                if !is_windows_inbox_module(&name) && seen.insert(key) {
                    out.push(name);
                }
            }
            i += 8;
        } else {
            i += 2;
        }
    }
    out
}

/// Lê e inspeciona os `.dmp` dos últimos 30 dias em `C:\Windows\Minidump` e `C:\Windows\LiveKernelReports\WATCHDOG`.
pub fn collect_recent_dumps(max_files: usize) -> Vec<MinidumpInfo> {
    let win = crate::sys::windows_dir();
    let now_secs = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let cutoff_30d = now_secs.saturating_sub(30 * 86_400);
    let dirs = [
        win.join("Minidump"),
        win.join("LiveKernelReports").join("WATCHDOG"),
    ];
    let mut files: Vec<(u64, std::path::PathBuf)> = Vec::new();
    for dir in &dirs {
        if !dir.is_dir() || crate::sys::is_link(dir) {
            continue;
        }
        let Ok(rd) = std::fs::read_dir(dir) else { continue };
        for entry in rd.flatten() {
            let p = entry.path();
            if crate::sys::is_link(&p) {
                continue;
            }
            if !p.extension().is_some_and(|e| e.eq_ignore_ascii_case("dmp")) {
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
            if !meta.is_file() || meta.len() < 32 {
                continue;
            }
            let mtime = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
            if mtime > 0 && mtime < cutoff_30d {
                continue;
            }
            files.push((mtime, p));
        }
    }
    files.sort_by(|a, b| b.0.cmp(&a.0));
    files.truncate(max_files);

    let mut out = Vec::new();
    for (mtime, path) in files {
        let Ok(f) = File::open(&path) else { continue };
        let mut buf = Vec::new();
        if f.take(MAX_DUMP_READ_BYTES as u64).read_to_end(&mut buf).is_err() {
            continue;
        }
        let fname = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        if let Some(mut info) = parse_dump_bytes(&buf, &fname) {
            if info.timestamp_secs == 0 {
                info.timestamp_secs = mtime;
            }
            out.push(info);
        }
    }
    out
}

/// Extrai pista estruturada de um evento `Microsoft-Windows-WHEA-Logger` (IDs 1, 17, 18, 19, 20, 47).
pub fn parse_whea_cper_hint(ev: &Event) -> Option<String> {
    let mut parts = Vec::new();
    match ev.id {
        17 => parts.push("Erro corrigido PCI Express (AER)".to_string()),
        18 => parts.push("Erro fatal de hardware (Machine Check Exception)".to_string()),
        19 => parts.push("Erro corrigido de hardware (CPU/Cache/Memória)".to_string()),
        20 => parts.push("Erro fatal de Northbridge/Memory Controller".to_string()),
        47 => parts.push("Erro corrigido de memória RAM".to_string()),
        1 => parts.push("Registro fatal WHEA (CPER)".to_string()),
        _ => {}
    }
    if let Some(src) = ev.field("ErrorSource").or_else(|| ev.field("Component")) {
        if !src.trim().is_empty() {
            parts.push(format!("Fonte={}", src.trim()));
        }
    }
    if let Some(apic) = ev.field("ApicId") {
        if !apic.trim().is_empty() {
            parts.push(format!("APIC/Core={}", apic.trim()));
        }
    }
    if let Some(bank) = ev.field("MCABank") {
        if !bank.trim().is_empty() {
            parts.push(format!("MCABank={}", bank.trim()));
        }
    }
    if let (Some(vid), Some(did)) = (ev.field("VendorID").or_else(|| ev.field("PrimaryDeviceId")), ev.field("DeviceID")) {
        if !vid.trim().is_empty() || !did.trim().is_empty() {
            parts.push(format!("PCI VEN_{}&DEV_{}", vid.trim(), did.trim()));
        }
    }
    if let Some(raw_hex) = ev.field("RawData") {
        let up = raw_hex.to_ascii_uppercase();
        // GUID CPER PCIe (D995E954-BBC1-430F-AD91-B44DCB3C6F35 -> little-endian 54E995D9C1BB0F43)
        if up.contains("54E995D9C1BB0F43") {
            parts.push("CPER=PCIe".into());
        } else if up.contains("DC3EA0B0A144497F") {
            parts.push("CPER=x86/x64 Processor".into());
        } else if up.contains("A5BC11146F644EDE") {
            parts.push("CPER=Memory".into());
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(format!("{} (WHEA ID {}): {}", ev.time, ev.id, parts.join(" · ")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_mdmp_str(buf: &mut Vec<u8>, s: &str) -> u32 {
        let rva = buf.len() as u32;
        let units: Vec<u16> = s.encode_utf16().collect();
        buf.extend_from_slice(&((units.len() * 2) as u32).to_le_bytes());
        for u in units {
            buf.extend_from_slice(&u.to_le_bytes());
        }
        buf.extend_from_slice(&0u16.to_le_bytes());
        rva
    }

    fn build_synthetic_mdmp() -> Vec<u8> {
        let mut buf = Vec::new();
        // Header (32 bytes): Magic, Version, NumberOfStreams=4, StreamDirectoryRva=32, CheckSum=0, TimeDateStamp=1765000000, Flags=0
        buf.extend_from_slice(b"MDMP");
        buf.extend_from_slice(&0x0000_A793u32.to_le_bytes());
        buf.extend_from_slice(&4u32.to_le_bytes());
        buf.extend_from_slice(&32u32.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&1_765_000_000u32.to_le_bytes());
        buf.extend_from_slice(&0u64.to_le_bytes());
        // Reserve 4 directory entries (4 * 12 = 48 bytes) at offset 32..80
        buf.resize(80, 0);

        // Strings
        let s_nt = push_mdmp_str(&mut buf, r"\SystemRoot\System32\ntoskrnl.exe");
        let s_nv = push_mdmp_str(&mut buf, r"\SystemRoot\System32\DriverStore\FileRepository\nvlddmkm.sys");
        let s_unloaded = push_mdmp_str(&mut buf, r"EasyAntiCheat_EOS.sys");

        // Stream 0: SystemInfo (24 bytes)
        let sys_rva = buf.len() as u32;
        let mut sys = vec![0u8; 24];
        sys[16..20].copy_from_slice(&26100u32.to_le_bytes());
        buf.extend_from_slice(&sys);

        // Stream 1: ExceptionStream (80 bytes): BugCheck 0x133, Arg1=0, ExceptionAddress inside nvlddmkm.sys
        let exc_rva = buf.len() as u32;
        let mut exc = vec![0u8; 80];
        exc[8..12].copy_from_slice(&0x133u32.to_le_bytes());
        exc[24..32].copy_from_slice(&0xFFFF_F800_2000_1234u64.to_le_bytes());
        exc[32..36].copy_from_slice(&2u32.to_le_bytes());
        exc[40..48].copy_from_slice(&0u64.to_le_bytes()); // Arg1 = 0 (single long DPC)
        exc[48..56].copy_from_slice(&0x501u64.to_le_bytes());
        buf.extend_from_slice(&exc);

        // Stream 2: ModuleListStream (4 + 2 * 108 bytes)
        let mod_rva = buf.len() as u32;
        let mut ml = Vec::new();
        ml.extend_from_slice(&2u32.to_le_bytes());
        let mut m1 = vec![0u8; 108];
        m1[0..8].copy_from_slice(&0xFFFF_F800_1000_0000u64.to_le_bytes());
        m1[8..12].copy_from_slice(&0x0080_0000u32.to_le_bytes());
        m1[20..24].copy_from_slice(&s_nt.to_le_bytes());
        ml.extend_from_slice(&m1);
        let mut m2 = vec![0u8; 108];
        m2[0..8].copy_from_slice(&0xFFFF_F800_2000_0000u64.to_le_bytes());
        m2[8..12].copy_from_slice(&0x0200_0000u32.to_le_bytes());
        m2[20..24].copy_from_slice(&s_nv.to_le_bytes());
        ml.extend_from_slice(&m2);
        let mod_sz = ml.len() as u32;
        buf.extend_from_slice(&ml);

        // Stream 3: UnloadedModuleListStream (12 + 24 bytes)
        let unl_rva = buf.len() as u32;
        let mut ul = Vec::new();
        ul.extend_from_slice(&12u32.to_le_bytes()); // SizeOfHeader
        ul.extend_from_slice(&24u32.to_le_bytes()); // SizeOfEntry
        ul.extend_from_slice(&1u32.to_le_bytes()); // NumberOfEntries
        let mut u1 = vec![0u8; 24];
        u1[20..24].copy_from_slice(&s_unloaded.to_le_bytes());
        ul.extend_from_slice(&u1);
        let unl_sz = ul.len() as u32;
        buf.extend_from_slice(&ul);

        // Fill directory entries
        let entries = [
            (STREAM_SYSTEM_INFO, 24u32, sys_rva),
            (STREAM_EXCEPTION, 80u32, exc_rva),
            (STREAM_MODULE_LIST, mod_sz, mod_rva),
            (STREAM_UNLOADED_MODULE_LIST, unl_sz, unl_rva),
        ];
        for (idx, (ty, sz, rva)) in entries.iter().enumerate() {
            let o = 32 + idx * 12;
            buf[o..o + 4].copy_from_slice(&ty.to_le_bytes());
            buf[o + 4..o + 8].copy_from_slice(&sz.to_le_bytes());
            buf[o + 8..o + 12].copy_from_slice(&rva.to_le_bytes());
        }
        buf
    }

    #[test]
    fn parses_valid_mdmp_and_identifies_faulting_and_unloaded_modules() {
        let raw = build_synthetic_mdmp();
        let info = parse_dump_bytes(&raw, "WATCHDOG-20261221.dmp").expect("synthetic MDMP must parse");
        assert_eq!(info.format, "MDMP");
        assert_eq!(info.os_build, 26100);
        assert_eq!(info.bugcheck_code, 0x133);
        assert_eq!(info.bugcheck_args[0], 0);
        assert_eq!(info.faulting_module.as_deref(), Some("nvlddmkm.sys"));
        assert_eq!(info.third_party_modules, vec!["nvlddmkm.sys"]);
        assert_eq!(info.unloaded_modules, vec!["EasyAntiCheat_EOS.sys"]);
        assert!(info.param_hint.as_deref().unwrap_or("").contains("único DPC"));
    }

    #[test]
    fn parses_pagedu64_kernel_minidump_and_extracts_args() {
        let mut buf = vec![0u8; 256];
        buf[0..8].copy_from_slice(b"PAGEDU64");
        buf[0x0C..0x10].copy_from_slice(&26100u32.to_le_bytes());
        buf[0x38..0x3C].copy_from_slice(&0x124u32.to_le_bytes());
        buf[0x40..0x48].copy_from_slice(&4u64.to_le_bytes()); // PCIe WHEA
        // Coloca 20 drivers inbox antes de `vgk.sys` para provar que inbox não satura o limite de terceiros.
        for drv in [
            "acpi.sys", "pci.sys", "ntfs.sys", "fltmgr.sys", "ndis.sys", "tcpip.sys", "dxgkrnl.sys",
            "usbxhci.sys", "stornvme.sys", "storport.sys", "volmgr.sys", "volsnap.sys", "disk.sys",
            "classpnp.sys", "afd.sys", "wdf01000.sys", "partmgr.sys", "mountmgr.sys", "vgk.sys",
        ] {
            for u in drv.encode_utf16() {
                buf.extend_from_slice(&u.to_le_bytes());
            }
            buf.extend_from_slice(&0u16.to_le_bytes());
        }
        let info = parse_dump_bytes(&buf, "122126-10234-01.dmp").expect("PAGEDU64 must parse");
        assert_eq!(info.format, "PAGEDU64");
        assert_eq!(info.bugcheck_code, 0x124);
        assert_eq!(info.bugcheck_args[0], 4);
        assert_eq!(info.faulting_module.as_deref(), Some("vgk.sys"));
        assert!(info.param_hint.as_deref().unwrap_or("").contains("PCI Express"));
        // Não deve dar panic com UTF-8 multi-byte em describe_third_party_driver.
        assert!(describe_third_party_driver("C:\\éé\\αβ.sys").is_none());
    }

    #[test]
    fn corrupt_and_truncated_dumps_never_panic() {
        assert!(parse_dump_bytes(&[], "empty.dmp").is_none());
        assert!(parse_dump_bytes(b"NOTADUMP123456789012345678901234", "junk.dmp").is_none());
        let mut evil = vec![0u8; 64];
        evil[0..4].copy_from_slice(b"MDMP");
        evil[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        evil[12..16].copy_from_slice(&0xFFFF_FFF0u32.to_le_bytes());
        let parsed = parse_dump_bytes(&evil, "corrupt.dmp");
        assert!(parsed.is_some());
        assert_eq!(parsed.unwrap().bugcheck_code, 0);

        let full = build_synthetic_mdmp();
        for cut in [0, 4, 16, 32, 48, 80, 120, full.len() / 2] {
            let _ = parse_dump_bytes(&full[..cut], "trunc.dmp");
        }
    }

    #[test]
    fn decodes_bugcheck_params_and_whea_cper() {
        assert!(decode_bugcheck_params(0x133, &[1, 0, 0, 0]).unwrap().contains("acumulado"));
        assert!(decode_bugcheck_params(0x9F, &[3, 0x1234, 0, 0]).unwrap().contains("IRP de energia"));
        assert!(decode_bugcheck_params(0x116, &[1, 2, 0xC000_009A, 0]).unwrap().contains("INSUFFICIENT_RESOURCES"));
        assert!(decode_bugcheck_params(0x124, &[0, 0, 0, 0]).unwrap().contains("Machine Check"));

        let ev = Event {
            id: 17,
            provider: "Microsoft-Windows-WHEA-Logger".into(),
            time: "2026-12-21T12:00:00".into(),
            time_ms: 1,
            data: String::new(),
            fields: vec![
                ("VendorID".into(), "10DE".into()),
                ("DeviceID".into(), "2783".into()),
                ("RawData".into(), "000054E995D9C1BB0F43AABB".into()),
            ],
        };
        let hint = parse_whea_cper_hint(&ev).unwrap();
        assert!(hint.contains("PCI Express") && hint.contains("10DE") && hint.contains("CPER=PCIe"));
    }
}

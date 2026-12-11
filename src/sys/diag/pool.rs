//! Kernel Pool (`NonPaged` e `Paged`) sem Admin via `NtQuerySystemInformation(22)`.
//! Faz 2 amostras separadas para detectar crescimento contínuo e resolve tags via tabela estática + scanner `.sys` em cache.

use std::collections::HashMap;
use std::ffi::c_void;
use std::path::PathBuf;
use std::time::{Duration, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

#[link(name = "ntdll")]
extern "system" {
    fn NtQuerySystemInformation(class: u32, info: *mut c_void, len: u32, ret: *mut u32) -> i32;
}

const SYSTEM_POOLTAG_INFORMATION: u32 = 22;
const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004u32 as i32;

#[repr(C)]
#[derive(Clone, Copy)]
struct SystemPoolTag {
    tag: [u8; 4],
    paged_allocs: u32,
    paged_frees: u32,
    paged_used: usize,
    nonpaged_allocs: u32,
    nonpaged_frees: u32,
    nonpaged_used: usize,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct PoolTagEntry {
    pub tag: String,
    pub nonpaged_bytes: u64,
    pub paged_bytes: u64,
    pub nonpaged_delta_bytes: i64,
    pub driver: String,
    pub category: String,
    pub is_antivirus: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct PoolSnap {
    pub nonpaged_bytes: u64,
    pub paged_bytes: u64,
    pub nonpaged_delta_bytes: i64,
    pub paged_delta_bytes: i64,
    pub sample_interval_ms: u64,
    pub top_nonpaged: Vec<PoolTagEntry>,
    pub top_paged: Vec<PoolTagEntry>,
}

/// Tabela estática de tags de kernel pool conhecidas (Windows + terceiros comuns).
pub fn lookup_static_tag(tag: &str) -> Option<(&'static str, &'static str, bool)> {
    let t = tag.trim_end();
    // Matches exatos primeiro.
    const EXACT: &[(&str, &str, &str, bool)] = &[
        // Bitdefender
        ("#*", "Bitdefender (atc.sys / bdvedisk)", "Antivírus", true),
        ("#FCI", "Bitdefender File Cache (atc.sys)", "Antivírus", true),
        ("gnpa", "Bitdefender (gzflt.sys / atc.sys)", "Antivírus", true),
        ("VLhb", "Bitdefender (vlflt.sys / atc.sys)", "Antivírus", true),
        ("BdfM", "Bitdefender (bdfndisf)", "Antivírus", true),
        ("BdfN", "Bitdefender Network", "Antivírus", true),
        ("BdfS", "Bitdefender Self-Defense", "Antivírus", true),
        ("AtcM", "Bitdefender Active Threat Control", "Antivírus", true),
        ("Avc3", "Bitdefender AVC3", "Antivírus", true),
        ("GzfM", "Bitdefender GZ Filter", "Antivírus", true),
        ("TrfM", "Bitdefender Traffic Scan", "Antivírus", true),
        // Kaspersky
        ("KLIF", "Kaspersky (klif.sys)", "Antivírus", true),
        ("KlBg", "Kaspersky (klbackupdisk)", "Antivírus", true),
        ("Klwf", "Kaspersky WFP (klwtp)", "Antivírus", true),
        ("KLHK", "Kaspersky Hook (klhk.sys)", "Antivírus", true),
        // Avast / AVG / Norton / McAfee / Defender / ESET / Malwarebytes
        ("aswS", "Avast/AVG (aswSnx/aswSP)", "Antivírus", true),
        ("aswM", "Avast/AVG (aswMonFlt)", "Antivírus", true),
        ("aswN", "Avast/AVG Net (aswNetSec)", "Antivírus", true),
        ("McAf", "McAfee / Trellix", "Antivírus", true),
        ("mfeh", "McAfee (mfehidk.sys)", "Antivírus", true),
        ("eamM", "ESET (eamonm.sys)", "Antivírus", true),
        ("Eset", "ESET Kernel", "Antivírus", true),
        ("MBAM", "Malwarebytes (mbam.sys)", "Antivírus", true),
        ("WdFl", "Windows Defender (WdFilter.sys)", "Antivírus", true),
        ("WdNi", "Windows Defender Network (WdNisDrv)", "Antivírus", true),
        ("MpFm", "Windows Defender MiniFilter", "Antivírus", true),
        // NVIDIA / AMD / Intel GPU
        ("NVRM", "NVIDIA Driver (nvlddmkm.sys)", "GPU", false),
        ("NvLd", "NVIDIA Driver (nvlddmkm.sys)", "GPU", false),
        ("NvKm", "NVIDIA Kernel (nvlddmkm.sys)", "GPU", false),
        ("NV__", "NVIDIA Driver (nvlddmkm.sys)", "GPU", false),
        ("AMDK", "AMD Display (amdkmdag.sys)", "GPU", false),
        ("AtiP", "AMD Display (amdkmdag.sys)", "GPU", false),
        ("IGDK", "Intel Graphics (igdkmd64.sys)", "GPU", false),
        ("DxgK", "DirectX Graphics Kernel (dxgkrnl.sys)", "GPU", false),
        ("DxgM", "DirectX Graphics Memory (dxgmms2.sys)", "GPU", false),
        ("Vid ", "DirectX Video Memory", "GPU", false),
        ("VidM", "DirectX Video Memory Manager", "GPU", false),
        // Filter Manager & NTFS / Storage
        ("FMfn", "Filter Manager File Names (fltmgr.sys — amplificado por antivírus)", "Sistema de arquivos", false),
        ("FMic", "Filter Manager IRP Context (fltmgr.sys)", "Sistema de arquivos", false),
        ("FMsl", "Filter Manager Stream List (fltmgr.sys)", "Sistema de arquivos", false),
        ("FMsr", "Filter Manager Stream Context (fltmgr.sys)", "Sistema de arquivos", false),
        ("FMvo", "Filter Manager Volume (fltmgr.sys)", "Sistema de arquivos", false),
        ("FMla", "Filter Manager Lookaside (fltmgr.sys)", "Sistema de arquivos", false),
        ("Ntfs", "NTFS (ntfs.sys)", "Sistema de arquivos", false),
        ("Ntf0", "NTFS General (ntfs.sys)", "Sistema de arquivos", false),
        ("Ntff", "NTFS FCB (ntfs.sys)", "Sistema de arquivos", false),
        ("Ntfi", "NTFS Index (ntfs.sys)", "Sistema de arquivos", false),
        ("Ntfl", "NTFS LCB (ntfs.sys)", "Sistema de arquivos", false),
        ("Ntfr", "NTFS Record (ntfs.sys)", "Sistema de arquivos", false),
        ("NtFS", "NTFS Stream (ntfs.sys)", "Sistema de arquivos", false),
        ("File", "Windows File Objects (ntoskrnl)", "Kernel", false),
        ("CcBc", "Cache Manager BCB (ntoskrnl)", "Kernel", false),
        ("CcSc", "Cache Manager Shared Cache Map", "Kernel", false),
        ("CcVa", "Cache Manager VACB", "Kernel", false),
        ("VhdM", "Virtual Disk (vhdmp.sys)", "Armazenamento", false),
        ("Stor", "StorPort (storport.sys)", "Armazenamento", false),
        ("NVMe", "NVMe StorPort (stornvme.sys)", "Armazenamento", false),
        ("ahci", "AHCI StorPort (storahci.sys)", "Armazenamento", false),
        // Rede & Killer / NDU / WFP
        ("Ndu", "Windows Network Data Usage (ndu.sys)", "Rede", false),
        ("NDIS", "NDIS Network Stack (ndis.sys)", "Rede", false),
        ("NDnd", "NDIS NetBufferList (ndis.sys)", "Rede", false),
        ("NDpk", "NDIS Packet Pool (ndis.sys)", "Rede", false),
        ("TcpE", "TCP/IP Endpoint (tcpip.sys)", "Rede", false),
        ("TcpC", "TCP/IP Connection (tcpip.sys)", "Rede", false),
        ("TcpB", "TCP/IP Buffer (tcpip.sys)", "Rede", false),
        ("AFD ", "Ancillary Function Driver (afd.sys)", "Rede", false),
        ("AfdC", "AFD Connection (afd.sys)", "Rede", false),
        ("AfdE", "AFD Endpoint (afd.sys)", "Rede", false),
        ("WfpN", "Windows Filtering Platform (netio.sys)", "Rede", false),
        ("bCw2", "Killer Network / Rivet (e2xw10x64.sys)", "Rede", false),
        ("RtkN", "Realtek NIC (rt640x64.sys)", "Rede", false),
        ("e1d ", "Intel Ethernet (e1d68x64.sys)", "Rede", false),
        ("NetI", "Intel Wi-Fi (Netwtw*.sys)", "Rede", false),
        // Periféricos / Virtualização / Anti-cheat
        ("Tag1", "HidHide / Virtual Bus (HidHide.sys)", "Periféricos", false),
        ("ViGE", "ViGEmBus (ViGEmBus.sys)", "Periféricos", false),
        ("VBox", "VirtualBox Kernel Driver", "Virtualização", false),
        ("vmx8", "VMware Kernel Driver", "Virtualização", false),
        ("Hv  ", "Hyper-V / VBS (hvix64 / winhvr)", "Virtualização", false),
        ("VmbK", "Hyper-V VMBus", "Virtualização", false),
        ("vgk ", "Riot Vanguard (vgk.sys)", "Anti-cheat", false),
        ("EAC ", "Easy Anti-Cheat", "Anti-cheat", false),
        ("BEDa", "BattlEye (BEDaisy.sys)", "Anti-cheat", false),
        ("USB3", "USB 3.0 xHCI (USBXHCI.sys)", "USB", false),
        ("USBD", "USB Driver Stack", "USB", false),
        ("HIDC", "HID Class Driver (hidclass.sys)", "Periféricos", false),
        ("BTHP", "Bluetooth Port (bthport.sys)", "Bluetooth", false),
        // Kernel genérico
        ("Pool", "Kernel Pool Tables (ntoskrnl)", "Kernel", false),
        ("MmCm", "Memory Manager MDL/Contiguous", "Kernel", false),
        ("MmSt", "Memory Manager Segment Prototype", "Kernel", false),
        ("MmCa", "Memory Manager Control Area", "Kernel", false),
        ("MmCi", "Memory Manager Image Control Area", "Kernel", false),
        ("MmLd", "Memory Manager Loaded Module", "Kernel", false),
        ("MmRe", "Memory Manager Registry", "Kernel", false),
        ("Irp", "I/O Request Packets (ntoskrnl)", "Kernel", false),
        ("Icp", "I/O Completion Port", "Kernel", false),
        ("Thre", "Thread Objects (ntoskrnl)", "Kernel", false),
        ("Proc", "Process Objects (ntoskrnl)", "Kernel", false),
        ("Toke", "Security Tokens (ntoskrnl)", "Kernel", false),
        ("SeSd", "Security Descriptors", "Kernel", false),
        ("ObNm", "Object Manager Names", "Kernel", false),
        ("ObSt", "Object Manager Handles", "Kernel", false),
        ("CM31", "Registry Hive Bins (ntoskrnl)", "Registro", false),
        ("CM25", "Registry Key Control Blocks", "Registro", false),
        ("CMNb", "Registry Name Hash", "Registro", false),
        ("ALPC", "ALPC IPC Messages", "Kernel", false),
        ("Even", "Event Objects", "Kernel", false),
        ("Muta", "Mutant Objects", "Kernel", false),
        ("Sema", "Semaphore Objects", "Kernel", false),
        ("Wait", "Wait Blocks", "Kernel", false),
        ("EtwB", "ETW Buffers (ntoskrnl)", "Diagnóstico", false),
        ("EtwR", "ETW Registrations", "Diagnóstico", false),
        ("WmiR", "WMI Registrations", "Sistema", false),
        ("ConT", "Console Driver (condrv.sys)", "Sistema", false),
        ("Gla1", "Win32k GDI / Window Manager", "Interface", false),
        ("Gla5", "Win32k GDI Objects", "Interface", false),
        ("Usqu", "Win32k User Queue", "Interface", false),
        ("Ushm", "Win32k Handle Map", "Interface", false),
    ];
    for &(k, drv, cat, av) in EXACT {
        if k.trim_end() == t {
            return Some((drv, cat, av));
        }
    }
    // Prefixos conhecidos.
    if t.starts_with("FM") {
        return Some(("Filter Manager (fltmgr.sys)", "Sistema de arquivos", false));
    }
    if t.starts_with("Nt") || t.starts_with("NF") {
        return Some(("NTFS (ntfs.sys)", "Sistema de arquivos", false));
    }
    if t.starts_with("Bdf") || t.starts_with("#F") {
        return Some(("Bitdefender Kernel", "Antivírus", true));
    }
    if t.starts_with("asw") {
        return Some(("Avast/AVG Kernel", "Antivírus", true));
    }
    if t.starts_with("Kl") || t.starts_with("KL") {
        return Some(("Kaspersky Kernel", "Antivírus", true));
    }
    if t.starts_with("NV") || t.starts_with("Nv") {
        return Some(("NVIDIA Driver (nvlddmkm.sys)", "GPU", false));
    }
    if t.starts_with("Mm") {
        return Some(("Windows Memory Manager (ntoskrnl)", "Kernel", false));
    }
    if t.starts_with("CM") {
        return Some(("Windows Registry (ntoskrnl)", "Registro", false));
    }
    if t.starts_with("Tcp") || t.starts_with("ND") {
        return Some(("Windows Network Stack", "Rede", false));
    }
    if t.starts_with("Dxg") || t.starts_with("Vid") {
        return Some(("DirectX Graphics Kernel", "GPU", false));
    }
    None
}

fn read_raw_tags() -> Option<HashMap<[u8; 4], (u64, u64)>> {
    let mut len = 256 * 1024u32;
    // Buffer alinhado em 8 bytes (Vec<u64>) para cumprir o alinhamento de SystemPoolTag em x64.
    let mut buf = vec![0u64; (len as usize).div_ceil(8)];
    for _ in 0..6 {
        let mut ret = 0u32;
        let byte_len = (buf.len() * 8) as u32;
        let st = unsafe { NtQuerySystemInformation(SYSTEM_POOLTAG_INFORMATION, buf.as_mut_ptr() as *mut c_void, byte_len, &mut ret) };
        if st == 0 {
            let bytes = unsafe {
                // SAFETY: `buf` é memória inicializada de `buf.len() * 8` bytes válida por toda esta leitura.
                std::slice::from_raw_parts(buf.as_ptr() as *const u8, buf.len() * 8)
            };
            if bytes.len() < 8 {
                return None;
            }
            let count = u32::from_le_bytes(bytes[0..4].try_into().ok()?) as usize;
            let header = std::mem::align_of::<SystemPoolTag>().max(4);
            let stride = std::mem::size_of::<SystemPoolTag>();
            let max_items = bytes.len().saturating_sub(header) / stride;
            let n = count.min(max_items);
            let mut map = HashMap::with_capacity(n);
            for i in 0..n {
                // SAFETY: `header + i * stride + stride <= bytes.len()` garantido por `max_items`; `read_unaligned` evita UB.
                let item = unsafe { std::ptr::read_unaligned(bytes.as_ptr().add(header + i * stride) as *const SystemPoolTag) };
                let e = map.entry(item.tag).or_insert((0u64, 0u64));
                e.0 = e.0.saturating_add(item.nonpaged_used as u64);
                e.1 = e.1.saturating_add(item.paged_used as u64);
            }
            return Some(map);
        }
        if st == STATUS_INFO_LENGTH_MISMATCH {
            len = ret.max(len.saturating_mul(2)).min(64 * 1024 * 1024);
            buf.resize((len as usize).div_ceil(8), 0);
        } else {
            return None;
        }
    }
    None
}

fn tag_string(raw: [u8; 4]) -> String {
    raw.iter()
        .map(|&b| if (0x20..=0x7E).contains(&b) { b as char } else { '?' })
        .collect()
}

#[derive(Default, Serialize, Deserialize)]
struct SysTagCache {
    /// filename -> (mtime_secs, matched_tags)
    files: HashMap<String, (u64, HashMap<String, bool>)>,
}

fn cache_path() -> PathBuf {
    crate::config::data_dir().join("pool_tag_cache.json")
}

/// Lista caminhos de `.sys` de drivers de terceiros ativos no SCM (evita varrer inbox Microsoft em ordem alfabética).
fn active_third_party_sys_paths() -> Vec<PathBuf> {
    use windows::Win32::System::Services::*;
    use crate::sys::reg::{self, Hive};
    let mut out = Vec::new();
    let Ok(scm) = (unsafe { OpenSCManagerW(None, None, SC_MANAGER_ENUMERATE_SERVICE) }) else { return out };
    unsafe {
        let (mut need, mut count, mut resume) = (0u32, 0u32, 0u32);
        let _ = EnumServicesStatusExW(scm, SC_ENUM_PROCESS_INFO, SERVICE_DRIVER, SERVICE_ACTIVE, None, &mut need, &mut count, Some(&mut resume), None);
        let mut buf = vec![0u64; ((need as usize) + 4096).div_ceil(8)];
        let bytes = std::slice::from_raw_parts_mut(buf.as_mut_ptr() as *mut u8, buf.len() * 8);
        resume = 0;
        if EnumServicesStatusExW(scm, SC_ENUM_PROCESS_INFO, SERVICE_DRIVER, SERVICE_ACTIVE, Some(bytes), &mut need, &mut count, Some(&mut resume), None).is_ok() {
            // SAFETY: `buf` é `Vec<u64>` (alinhamento 8) e `count` itens cabem no buffer preenchido pelo SCM.
            let max_n = (buf.len() * 8) / std::mem::size_of::<ENUM_SERVICE_STATUS_PROCESSW>();
            let items = std::slice::from_raw_parts(buf.as_ptr() as *const ENUM_SERVICE_STATUS_PROCESSW, (count as usize).min(max_n));
            for s in items {
                let svc = if s.lpServiceName.is_null() { continue } else { s.lpServiceName.to_string().unwrap_or_default() };
                let Some(img) = reg::text(Hive::Machine, &format!("SYSTEM\\CurrentControlSet\\Services\\{svc}"), "ImagePath") else { continue };
                let p = super::collect::resolve_driver_path(&img);
                if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("sys")) && p.is_file() {
                    if !super::collect::is_microsoft_file(&p) {
                        out.push(p);
                    }
                }
            }
        }
        let _ = CloseServiceHandle(scm);
    }
    out
}

/// Fallback: procura os 4 bytes de tags desconhecidas (> 32 MB) nos `.sys` de drivers de terceiros ativos.
fn resolve_unknown_via_sys(unknown_tags: &[[u8; 4]]) -> HashMap<[u8; 4], String> {
    let mut found = HashMap::new();
    if unknown_tags.is_empty() {
        return found;
    }
    let candidates = active_third_party_sys_paths();
    let mut cache: SysTagCache = std::fs::read_to_string(cache_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let mut dirty = false;
    let mut scanned = 0usize;

    for path in candidates {
        if found.len() >= unknown_tags.len() || scanned >= 80 {
            break;
        }
        let Ok(meta) = std::fs::metadata(&path) else { continue };
        let len = meta.len();
        if len == 0 || len > 16 * 1024 * 1024 {
            continue;
        }
        let name = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        if name.is_empty() {
            continue;
        }
        let mtime = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
        let entry_cache = cache.files.get(&name).filter(|(mt, _)| *mt == mtime);

        let mut need_read = false;
        for &tag in unknown_tags {
            if found.contains_key(&tag) {
                continue;
            }
            let ts = tag_string(tag);
            if let Some((_, map)) = entry_cache {
                match map.get(&ts) {
                    Some(true) => {
                        found.insert(tag, name.clone());
                    }
                    Some(false) => {}
                    None => need_read = true,
                }
            } else {
                need_read = true;
            }
        }
        if !need_read {
            continue;
        }
        scanned += 1;
        let Ok(bytes) = std::fs::read(&path) else { continue };
        let rec = cache.files.entry(name.clone()).or_insert_with(|| (mtime, HashMap::new()));
        if rec.0 != mtime {
            rec.0 = mtime;
            rec.1.clear();
        }
        for &tag in unknown_tags {
            let hit = bytes.windows(4).any(|w| w == tag);
            rec.1.insert(tag_string(tag), hit);
            if hit && !found.contains_key(&tag) {
                found.insert(tag, name.clone());
            }
        }
        dirty = true;
    }
    if dirty {
        if let Ok(json) = serde_json::to_string(&cache) {
            let _ = std::fs::write(cache_path(), json);
        }
    }
    found
}

/// Coleta padrão: 2 amostras separadas por `interval_ms` (ex.: 1400 ms ou 2400 ms) para medir crescimento.
pub fn collect_with_interval(interval_ms: u64) -> PoolSnap {
    let Some(s1) = read_raw_tags() else { return PoolSnap::default() };
    if interval_ms > 0 {
        std::thread::sleep(Duration::from_millis(interval_ms));
    }
    let s2 = read_raw_tags().unwrap_or_else(|| s1.clone());
    build_snap(&s1, &s2, interval_ms, true)
}

fn build_snap(s1: &HashMap<[u8; 4], (u64, u64)>, s2: &HashMap<[u8; 4], (u64, u64)>, interval_ms: u64, scan_sys: bool) -> PoolSnap {
    let mut total_np1 = 0u64;
    let mut total_p1 = 0u64;
    for &(np, p) in s1.values() {
        total_np1 = total_np1.saturating_add(np);
        total_p1 = total_p1.saturating_add(p);
    }
    let mut total_np2 = 0u64;
    let mut total_p2 = 0u64;
    let mut rows: Vec<([u8; 4], u64, u64, i64)> = Vec::with_capacity(s2.len());
    for (&tag, &(np, p)) in s2 {
        total_np2 = total_np2.saturating_add(np);
        total_p2 = total_p2.saturating_add(p);
        let prev_np = s1.get(&tag).map_or(0, |v| v.0);
        let delta = np as i64 - prev_np as i64;
        rows.push((tag, np, p, delta));
    }

    let mut by_np = rows.clone();
    by_np.sort_by(|a, b| b.1.cmp(&a.1));
    by_np.truncate(12);

    let mut by_p = rows;
    by_p.sort_by(|a, b| b.2.cmp(&a.2));
    by_p.truncate(10);

    // Fallback .sys apenas para tags desconhecidas no top NonPaged > 32 MiB.
    let mut unknown_big: Vec<[u8; 4]> = Vec::new();
    if scan_sys {
        for &(tag, np, _, _) in &by_np {
            if np >= 32 * 1024 * 1024 && lookup_static_tag(&tag_string(tag)).is_none() {
                unknown_big.push(tag);
            }
        }
    }
    let sys_hits = if unknown_big.is_empty() { HashMap::new() } else { resolve_unknown_via_sys(&unknown_big) };

    let to_entry = |(tag, np, p, delta): ([u8; 4], u64, u64, i64)| {
        let ts = tag_string(tag);
        if let Some((drv, cat, av)) = lookup_static_tag(&ts) {
            PoolTagEntry {
                tag: ts,
                nonpaged_bytes: np,
                paged_bytes: p,
                nonpaged_delta_bytes: delta,
                driver: drv.to_string(),
                category: cat.to_string(),
                is_antivirus: av,
            }
        } else if let Some(sys) = sys_hits.get(&tag) {
            let av = ["atc", "bdf", "gzflt", "vlflt", "klif", "asw", "mfe", "eamon", "wdfilter"]
                .iter()
                .any(|k| sys.to_ascii_lowercase().contains(k));
            PoolTagEntry {
                tag: ts,
                nonpaged_bytes: np,
                paged_bytes: p,
                nonpaged_delta_bytes: delta,
                driver: sys.clone(),
                category: if av { "Antivírus".into() } else { "Driver de terceiro".into() },
                is_antivirus: av,
            }
        } else {
            PoolTagEntry {
                tag: ts,
                nonpaged_bytes: np,
                paged_bytes: p,
                nonpaged_delta_bytes: delta,
                driver: "Driver desconhecido".into(),
                category: "Kernel".into(),
                is_antivirus: false,
            }
        }
    };

    PoolSnap {
        nonpaged_bytes: total_np2,
        paged_bytes: total_p2,
        nonpaged_delta_bytes: total_np2 as i64 - total_np1 as i64,
        paged_delta_bytes: total_p2 as i64 - total_p1 as i64,
        sample_interval_ms: interval_ms,
        top_nonpaged: by_np.into_iter().map(to_entry).collect(),
        top_paged: by_p.into_iter().map(to_entry).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_known_pool_tags() {
        assert!(lookup_static_tag("#*").is_some_and(|(_, _, av)| av));
        assert!(lookup_static_tag("gnpa").is_some_and(|(_, _, av)| av));
        assert!(lookup_static_tag("NVRM").is_some_and(|(d, _, av)| d.contains("NVIDIA") && !av));
        assert!(lookup_static_tag("FMfn").is_some_and(|(d, _, _)| d.contains("fltmgr")));
        assert!(lookup_static_tag("Ndu ").is_some_and(|(d, _, _)| d.contains("ndu")));
    }

    #[test]
    fn computes_pool_deltas() {
        let mut s1 = HashMap::new();
        s1.insert(*b"#FCI", (500 << 20, 0));
        let mut s2 = HashMap::new();
        s2.insert(*b"#FCI", (530 << 20, 0));
        let snap = build_snap(&s1, &s2, 3000, false);
        assert_eq!(snap.nonpaged_delta_bytes, 30 << 20);
        assert_eq!(snap.top_nonpaged[0].tag, "#FCI");
        assert!(snap.top_nonpaged[0].is_antivirus);
    }
}

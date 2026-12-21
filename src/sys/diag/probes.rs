//! Sondas ativas sob demanda (100% sem Admin, ~2 s):
//! 1. Rede & DNS: latência/jitter do gateway local (ICMP nativo iphlpapi), DNS direto (`1.1.1.1` / `8.8.8.8` via UDP RFC 1035)
//!    e resolvedor padrão do Windows (`ToSocketAddrs`) para isolar Wi-Fi/roteador vs provedor vs DNS lento.
//! 2. Armazenamento 4K: leituras aleatórias não-destrutivas de 4 KB com `FILE_FLAG_NO_BUFFERING` em arquivos existentes
//!    de cada volume local, medindo p50, p95 e p99 em milissegundos.

use std::ffi::c_void;
use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom};
use std::net::{Ipv4Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::Severity;
use crate::sys::disks;

#[link(name = "iphlpapi")]
extern "system" {
    fn IcmpCreateFile() -> isize;
    fn IcmpCloseHandle(handle: isize) -> i32;
    fn IcmpSendEcho(
        icmp_handle: isize,
        dest_addr: u32,
        req_data: *const u8,
        req_size: u16,
        req_options: *const c_void,
        reply_buffer: *mut u8,
        reply_size: u32,
        timeout_ms: u32,
    ) -> u32;
    fn GetBestRoute(dest_addr: u32, source_addr: u32, best_route: *mut u8) -> u32;
}

const INVALID_HANDLE_VALUE: isize = -1;
const FILE_FLAG_NO_BUFFERING: u32 = 0x2000_0000;
const FILE_FLAG_RANDOM_ACCESS: u32 = 0x1000_0000;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct EndpointProbe {
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub target: String,
    #[serde(default)]
    pub p50_ms: Option<f32>,
    #[serde(default)]
    pub max_ms: Option<f32>,
    #[serde(default)]
    pub jitter_ms: Option<f32>,
    #[serde(default)]
    pub loss_pct: u8,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct NetworkProbeResult {
    #[serde(default)]
    pub gateway: Option<EndpointProbe>,
    #[serde(default)]
    pub dns_cloudflare: EndpointProbe,
    #[serde(default)]
    pub dns_google: EndpointProbe,
    #[serde(default)]
    pub dns_system_ms: Option<f32>,
    #[serde(default)]
    pub diagnosis: String,
    #[serde(default)]
    pub severity: Severity,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct DiskLatencyProbe {
    #[serde(default)]
    pub volume: char,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub ssd: bool,
    #[serde(default)]
    pub samples: usize,
    #[serde(default)]
    pub unbuffered: bool,
    #[serde(default)]
    pub p50_ms: f32,
    #[serde(default)]
    pub p95_ms: f32,
    #[serde(default)]
    pub p99_ms: f32,
    #[serde(default)]
    pub max_ms: f32,
    #[serde(default)]
    pub stalled: bool,
    #[serde(default)]
    pub note: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct ProbeReport {
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub network: NetworkProbeResult,
    #[serde(default)]
    pub disks: Vec<DiskLatencyProbe>,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub verdict: Severity,
}

/// Calcula percentil linear (`pct` em `0.0..=100.0`) sobre valores positivos já coletados.
pub fn percentile(values: &[f32], pct: f32) -> f32 {
    if values.is_empty() {
        return 0.0;
    }
    let mut s = values.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    let p = pct.clamp(0.0, 100.0) / 100.0;
    let idx = ((s.len() - 1) as f32 * p).round() as usize;
    s[idx.min(s.len() - 1)]
}

fn mean_jitter(samples: &[f32]) -> f32 {
    if samples.len() < 2 {
        return 0.0;
    }
    let sum: f32 = samples.windows(2).map(|w| (w[1] - w[0]).abs()).sum();
    sum / (samples.len() - 1) as f32
}

/// Monta consulta DNS UDP mínima (RFC 1035, tipo A, classe IN) para `example.com`.
pub(crate) fn build_dns_query(tx_id: u16) -> [u8; 29] {
    let mut pkt = [0u8; 29];
    pkt[0..2].copy_from_slice(&tx_id.to_be_bytes());
    pkt[2] = 0x01; // RD = 1 (recursion desired)
    pkt[5] = 0x01; // QDCOUNT = 1
    // QNAME: 7 "example" 3 "com" 0
    pkt[12] = 7;
    pkt[13..20].copy_from_slice(b"example");
    pkt[20] = 3;
    pkt[21..24].copy_from_slice(b"com");
    pkt[24] = 0;
    pkt[25..27].copy_from_slice(&1u16.to_be_bytes()); // QTYPE = A
    pkt[27..29].copy_from_slice(&1u16.to_be_bytes()); // QCLASS = IN
    pkt
}

pub(crate) fn is_valid_dns_reply(reply: &[u8], tx_id: u16) -> bool {
    reply.len() >= 12 && reply[0..2] == tx_id.to_be_bytes() && (reply[2] & 0x80) != 0
}

fn probe_dns_udp(label: &str, ip: Ipv4Addr, attempts: usize) -> EndpointProbe {
    let target = ip.to_string();
    let mut rtts = Vec::with_capacity(attempts);
    let mut ok = 0usize;
    let Ok(sock) = UdpSocket::bind("0.0.0.0:0") else {
        return EndpointProbe {
            label: label.into(),
            target,
            loss_pct: 100,
            ..Default::default()
        };
    };
    let _ = sock.set_read_timeout(Some(Duration::from_millis(400)));
    let _ = sock.set_write_timeout(Some(Duration::from_millis(250)));
    let dst = SocketAddr::from((ip, 53));
    let mut rx = [0u8; 256];

    for i in 0..attempts {
        let tx_id = 0x50A0u16.wrapping_add(i as u16);
        let q = build_dns_query(tx_id);
        let t0 = Instant::now();
        if sock.send_to(&q, dst).is_ok() {
            if let Ok((n, _)) = sock.recv_from(&mut rx) {
                if is_valid_dns_reply(&rx[..n], tx_id) {
                    rtts.push(t0.elapsed().as_secs_f32() * 1000.0);
                    ok += 1;
                }
            }
        }
    }
    let loss_pct = if attempts == 0 {
        0
    } else {
        (((attempts - ok) * 100) / attempts) as u8
    };
    EndpointProbe {
        label: label.into(),
        target,
        p50_ms: (!rtts.is_empty()).then(|| percentile(&rtts, 50.0)),
        max_ms: rtts.iter().copied().reduce(f32::max),
        jitter_ms: (rtts.len() >= 2).then(|| mean_jitter(&rtts)),
        loss_pct,
    }
}

/// Resolve o gateway IPv4 da rota ativa real via `GetBestRoute(1.1.1.1)` (ignora adaptadores desconectados/virtuais).
fn discover_default_gateway() -> Option<Ipv4Addr> {
    // MIB_IPFORWARDROW: 14 DWORDs (56 bytes, alinhamento 4); dwForwardNextHop fica no índice 3 (bytes 12..16).
    let mut row = [0u32; 16];
    let dest = u32::from_ne_bytes([1, 1, 1, 1]);
    let st = unsafe { GetBestRoute(dest, 0, row.as_mut_ptr() as *mut u8) };
    if st != 0 {
        return None;
    }
    let gw_bytes = row[3].to_ne_bytes();
    let gw = Ipv4Addr::new(gw_bytes[0], gw_bytes[1], gw_bytes[2], gw_bytes[3]);
    if gw.is_unspecified() || gw.is_loopback() {
        None
    } else {
        Some(gw)
    }
}

fn probe_icmp(label: &str, ip: Ipv4Addr, attempts: usize) -> EndpointProbe {
    let target = ip.to_string();
    let h = unsafe { IcmpCreateFile() };
    if h == INVALID_HANDLE_VALUE || h == 0 {
        return EndpointProbe {
            label: label.into(),
            target,
            loss_pct: 100,
            ..Default::default()
        };
    }
    let dest = u32::from_ne_bytes(ip.octets());
    let payload = b"PRISMA-PING-0123";
    // Alinhamento de 8 bytes para PICMP_ECHO_REPLY (256 bytes totais).
    let mut reply = [0u64; 32];
    let mut rtts = Vec::with_capacity(attempts);
    let mut ok = 0usize;

    for _ in 0..attempts {
        let t0 = Instant::now();
        let n = unsafe {
            IcmpSendEcho(
                h,
                dest,
                payload.as_ptr(),
                payload.len() as u16,
                std::ptr::null(),
                reply.as_mut_ptr() as *mut u8,
                std::mem::size_of_val(&reply) as u32,
                350,
            )
        };
        if n > 0 {
            let reply_bytes = unsafe { std::slice::from_raw_parts(reply.as_ptr() as *const u8, std::mem::size_of_val(&reply)) };
            let status = u32::from_le_bytes([reply_bytes[4], reply_bytes[5], reply_bytes[6], reply_bytes[7]]);
            if status == 0 {
                // Usa precisão sub-ms de Instant para captar jitter real em LAN/Wi-Fi.
                let rtt_ms = t0.elapsed().as_secs_f32() * 1000.0;
                rtts.push(rtt_ms);
                ok += 1;
            }
        }
    }
    unsafe {
        let _ = IcmpCloseHandle(h);
    }
    let loss_pct = if attempts == 0 {
        0
    } else {
        (((attempts - ok) * 100) / attempts) as u8
    };
    EndpointProbe {
        label: label.into(),
        target,
        p50_ms: (!rtts.is_empty()).then(|| percentile(&rtts, 50.0)),
        max_ms: rtts.iter().copied().reduce(f32::max),
        jitter_ms: (rtts.len() >= 2).then(|| mean_jitter(&rtts)),
        loss_pct,
    }
}

fn probe_system_resolver_ms() -> Option<f32> {
    let (tx, rx) = std::sync::mpsc::sync_channel::<Option<f32>>(1);
    let _ = std::thread::Builder::new().name("diag-dns-probe".into()).spawn(move || {
        let t0 = Instant::now();
        let ok = ("one.one.one.one", 443).to_socket_addrs().is_ok()
            || ("dns.google", 443).to_socket_addrs().is_ok();
        let _ = tx.send(ok.then(|| t0.elapsed().as_secs_f32() * 1000.0));
    });
    rx.recv_timeout(Duration::from_millis(1500)).ok().flatten()
}

/// Classifica a causa mais provável de latência/jitter na rede (função pura para testes).
pub fn classify_network_probe(
    gateway: Option<&EndpointProbe>,
    cf: &EndpointProbe,
    gg: &EndpointProbe,
    sys_ms: Option<f32>,
) -> (Severity, String) {
    let gw_bad = gateway.is_some_and(|g| {
        g.loss_pct >= 25 || g.p50_ms.is_some_and(|v| v >= 20.0) || g.jitter_ms.is_some_and(|j| j >= 12.0)
    });
    let wan_down = cf.loss_pct == 100 && gg.loss_pct == 100;
    let wan_slow = cf.loss_pct >= 33
        || gg.loss_pct >= 33
        || cf.p50_ms.is_some_and(|v| v >= 95.0)
        || gg.p50_ms.is_some_and(|v| v >= 95.0)
        || cf.jitter_ms.is_some_and(|j| j >= 25.0);
    let best_public = match (cf.p50_ms, gg.p50_ms) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };
    let sys_dns_slow = match (sys_ms, best_public) {
        (Some(s), Some(pub_ms)) => s >= 120.0 && s > pub_ms * 3.0,
        (None, Some(_)) => true,
        _ => false,
    };

    if gw_bad {
        (
            Severity::Alto,
            "Pico ou perda já no roteador/gateway local — indício de Wi-Fi congestionado, cabo RJ45 ou economia da NIC.".into(),
        )
    } else if wan_down {
        (
            Severity::Alto,
            "Sem resposta DNS externa (1.1.1.1 e 8.8.8.8) — verifique conexão com a internet ou firewall UDP/53.".into(),
        )
    } else if sys_dns_slow {
        (
            Severity::Medio,
            "DNS padrão do Windows está muito mais lento que 1.1.1.1/8.8.8.8 — trocar DNS do adaptador reduz atrasos de conexão.".into(),
        )
    } else if wan_slow {
        (
            Severity::Medio,
            "Gateway local estável, mas há latência/jitter elevado na rota externa (provedor/ISP).".into(),
        )
    } else {
        (
            Severity::Ok,
            "Rede local, rota externa e resolução DNS responderam com baixa latência e sem perda.".into(),
        )
    }
}

fn run_network_probe() -> NetworkProbeResult {
    let gw_ip = discover_default_gateway();
    let h_gw = std::thread::spawn(move || gw_ip.map(|ip| probe_icmp("Gateway local", ip, 4)));
    let h_cf = std::thread::spawn(|| probe_dns_udp("DNS Cloudflare", Ipv4Addr::new(1, 1, 1, 1), 3));
    let h_gg = std::thread::spawn(|| probe_dns_udp("DNS Google", Ipv4Addr::new(8, 8, 8, 8), 3));
    let dns_system_ms = probe_system_resolver_ms();

    let gateway = h_gw.join().ok().flatten();
    let dns_cloudflare = h_cf.join().unwrap_or_default();
    let dns_google = h_gg.join().unwrap_or_default();
    let (severity, diagnosis) = classify_network_probe(gateway.as_ref(), &dns_cloudflare, &dns_google, dns_system_ms);

    NetworkProbeResult {
        gateway,
        dns_cloudflare,
        dns_google,
        dns_system_ms,
        diagnosis,
        severity,
    }
}

/// Localiza um arquivo existente e legível (>= 256 KB) no volume, sem criar/modificar nada.
fn find_readonly_probe_file(letter: char) -> Option<(PathBuf, u64)> {
    let up = letter.to_ascii_uppercase();
    if up == 'C' {
        let win = crate::sys::windows_dir();
        for rel in ["System32\\imageres.dll", "System32\\shell32.dll", "System32\\ntoskrnl.exe", "explorer.exe"] {
            let p = win.join(rel);
            if let Ok(m) = std::fs::metadata(&p) {
                if m.is_file() && m.len() >= 256 * 1024 {
                    return Some((p, m.len()));
                }
            }
        }
    }
    let root = PathBuf::from(format!("{up}:\\"));
    if !root.is_dir() {
        return None;
    }
    let mut stack: Vec<(PathBuf, u8)> = vec![(root, 0)];
    let mut best: Option<(PathBuf, u64)> = None;
    let mut visited = 0usize;
    while let Some((dir, depth)) = stack.pop() {
        if visited >= 220 {
            break;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for entry in rd.flatten() {
            visited += 1;
            if visited >= 220 {
                break;
            }
            let p = entry.path();
            if crate::sys::is_link(&p) {
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_file() {
                let len = meta.len();
                if len >= 4 * 1024 * 1024 {
                    return Some((p, len));
                }
                if len >= 256 * 1024 && best.as_ref().is_none_or(|(_, bl)| len > *bl) {
                    best = Some((p, len));
                }
            } else if meta.is_dir() && depth < 2 {
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                if !matches!(name.as_str(), "$recycle.bin" | "system volume information" | "recovery") {
                    stack.push((p, depth + 1));
                }
            }
        }
    }
    best
}

/// Mede latência p50/p95/p99 de leituras aleatórias de 4 KB em um arquivo existente (100% somente leitura).
pub(crate) fn probe_file_4k_latency(path: &Path, file_len: u64, samples: usize, ssd: bool) -> Option<(f32, f32, f32, f32, usize, bool)> {
    const BLOCK: usize = 4096;
    let max_blocks = (file_len / BLOCK as u64) as usize;
    if max_blocks < 4 {
        return None;
    }
    let (mut file, unbuffered) = match OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_NO_BUFFERING | FILE_FLAG_RANDOM_ACCESS)
        .open(path)
    {
        Ok(f) => (f, true),
        Err(_) => (OpenOptions::new().read(true).open(path).ok()?, false),
    };

    // Garante buffer alinhado em 4096 bytes para FILE_FLAG_NO_BUFFERING.
    let mut backing = vec![0u8; BLOCK * 2];
    let ptr = backing.as_mut_ptr() as usize;
    let mis = ptr % BLOCK;
    let off = if mis == 0 { 0 } else { BLOCK - mis };
    let buf = &mut backing[off..off + BLOCK];

    // Xorshift determinístico para distribuir leituras aleatórias 4K pelo arquivo.
    let mut rng: u64 = 0x9E37_79B9_7F4A_7C15 ^ file_len;
    let mut lats = Vec::with_capacity(samples);
    for _ in 0..samples {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        let blk = (rng as usize) % max_blocks;
        let pos = (blk as u64) * BLOCK as u64;
        let t0 = Instant::now();
        if file.seek(SeekFrom::Start(pos)).is_ok() && file.read(buf).is_ok_and(|n| n > 0) {
            lats.push(t0.elapsed().as_secs_f32() * 1000.0);
        }
    }
    if lats.is_empty() {
        return None;
    }
    let _ = ssd;
    Some((
        percentile(&lats, 50.0),
        percentile(&lats, 95.0),
        percentile(&lats, 99.0),
        lats.iter().copied().reduce(f32::max).unwrap_or(0.0),
        lats.len(),
        unbuffered,
    ))
}

fn run_disk_probes() -> Vec<DiskLatencyProbe> {
    let list = disks::list();
    let mut out = Vec::new();
    for d in &list {
        for v in &d.volumes {
            if out.len() >= 6 {
                break;
            }
            let Some((path, len)) = find_readonly_probe_file(v.letter) else { continue };
            let samples = if d.ssd { 48 } else { 24 };
            let Some((p50, p95, p99, max_ms, got, unbuffered)) = probe_file_4k_latency(&path, len, samples, d.ssd) else {
                continue;
            };
            let stall_lim = if d.ssd { 25.0 } else { 120.0 };
            let stalled = p99 >= stall_lim;
            let note = if stalled {
                if d.ssd {
                    format!("p99 elevado para SSD ({p99:.1} ms >= {stall_lim:.0} ms) — possível GC/QLC saturado, temperatura ou link.")
                } else {
                    format!("p99 elevado para HD ({p99:.1} ms) — unidade lenta ou sob carga/retentativa.")
                }
            } else {
                format!("Leitura 4K saudável ({}).", if unbuffered { "sem cache OS" } else { "cache padrão" })
            };
            out.push(DiskLatencyProbe {
                volume: v.letter,
                model: d.name.clone(),
                ssd: d.ssd,
                samples: got,
                unbuffered,
                p50_ms: p50,
                p95_ms: p95,
                p99_ms: p99,
                max_ms,
                stalled,
                note,
            });
        }
    }
    out
}

/// Executa sondas de Rede/DNS e Latência 4K de Discos em paralelo (~1–2 s, 100% sem Admin).
pub fn run_probes() -> ProbeReport {
    let t0 = Instant::now();
    let h_net = std::thread::spawn(run_network_probe);
    let disks = run_disk_probes();
    let network = h_net.join().unwrap_or_default();

    let stalled_disks = disks.iter().filter(|d| d.stalled).count();
    let verdict = if stalled_disks > 0 {
        network.severity.min(Severity::Alto)
    } else {
        network.severity
    };
    let summary = if stalled_disks > 0 {
        format!(
            "{} · {} volume(s) com pico de latência 4K p99.",
            network.diagnosis, stalled_disks
        )
    } else if !disks.is_empty() {
        format!("{} · {} volume(s) medido(s) sem travamentos 4K.", network.diagnosis, disks.len())
    } else {
        network.diagnosis.clone()
    };

    ProbeReport {
        duration_ms: t0.elapsed().as_millis() as u64,
        network,
        disks,
        summary,
        verdict,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_percentiles_and_dns_packets() {
        let v = [1.0, 2.0, 3.0, 4.0, 5.0, 10.0, 20.0, 50.0, 100.0, 200.0];
        assert!((percentile(&v, 50.0) - 10.0).abs() <= 6.0);
        assert!(percentile(&v, 99.0) >= 100.0);
        assert_eq!(percentile(&[], 50.0), 0.0);

        let pkt = build_dns_query(0x1234);
        assert_eq!(pkt[0..2], [0x12, 0x34]);
        let mut fake_reply = [0u8; 16];
        fake_reply[0..2].copy_from_slice(&0x1234u16.to_be_bytes());
        fake_reply[2] = 0x81;
        assert!(is_valid_dns_reply(&fake_reply, 0x1234));
        assert!(!is_valid_dns_reply(&fake_reply, 0x9999));
    }

    #[test]
    fn classifies_local_wifi_vs_isp_vs_slow_system_dns() {
        let good_gw = EndpointProbe { p50_ms: Some(1.5), jitter_ms: Some(0.4), loss_pct: 0, ..Default::default() };
        let bad_gw = EndpointProbe { p50_ms: Some(45.0), jitter_ms: Some(18.0), loss_pct: 25, ..Default::default() };
        let fast_dns = EndpointProbe { p50_ms: Some(14.0), jitter_ms: Some(1.2), loss_pct: 0, ..Default::default() };
        let slow_dns = EndpointProbe { p50_ms: Some(140.0), jitter_ms: Some(30.0), loss_pct: 33, ..Default::default() };

        let (s1, d1) = classify_network_probe(Some(&bad_gw), &fast_dns, &fast_dns, Some(20.0));
        assert_eq!(s1, Severity::Alto);
        assert!(d1.contains("roteador/gateway"));

        let (s2, d2) = classify_network_probe(Some(&good_gw), &fast_dns, &fast_dns, Some(220.0));
        assert_eq!(s2, Severity::Medio);
        assert!(d2.contains("DNS padrão"));

        let (s3, d3) = classify_network_probe(Some(&good_gw), &slow_dns, &slow_dns, Some(150.0));
        assert_eq!(s3, Severity::Medio);
        assert!(d3.contains("ISP"));

        let (s4, _) = classify_network_probe(Some(&good_gw), &fast_dns, &fast_dns, Some(18.0));
        assert_eq!(s4, Severity::Ok);
    }

    #[test]
    fn probes_temp_file_4k_micro_latency() {
        let p = std::env::temp_dir().join(format!("prisma_probe_test_{}.bin", std::process::id()));
        let data = vec![0xA5u8; 512 * 1024];
        std::fs::write(&p, &data).unwrap();
        let res = probe_file_4k_latency(&p, data.len() as u64, 16, true);
        let _ = std::fs::remove_file(&p);
        let (p50, p95, p99, max_ms, n, _) = res.expect("4K probe must succeed on 512 KB file");
        assert_eq!(n, 16);
        assert!(p50 <= p95 && p95 <= p99 && p99 <= max_ms);
    }
}

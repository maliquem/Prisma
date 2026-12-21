//! Adaptadores de rede, diagnóstico ao vivo (ping/jitter/perda/bufferbloat),
//! benchmark paralelo DNS RFC 1035, conexões TCP/UDP por programa, Firewall COM e QoS DSCP 46.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, UdpSocket};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::{Interface, BSTR, IUnknown, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_BUFFER_OVERFLOW, ERROR_INSUFFICIENT_BUFFER, HANDLE, NO_ERROR,
    RPC_E_CHANGED_MODE, S_FALSE, S_OK, VARIANT_TRUE,
};
use windows::Win32::Globalization::{GetOEMCP, MultiByteToWideChar, MULTI_BYTE_TO_WIDE_CHAR_FLAGS};
use windows::Win32::NetworkManagement::IpHelper::*;
use windows::Win32::NetworkManagement::Ndis::*;
use windows::Win32::NetworkManagement::WindowsFirewall::*;
use windows::Win32::Networking::WinSock::*;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, IDispatch, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Ole::IEnumVARIANT;
use windows::Win32::System::Registry::REG_SZ;
use windows::Win32::System::Variant::VARIANT;

use crate::sys::reg::{self, Hive};

// =========================================================================
// 1. Adaptadores de rede (descoberta em passada única + anel limitado)
// =========================================================================

#[derive(Clone)]
pub struct Net {
    pub luid: u64,
    pub name: String,
    pub desc: String,
    pub up: bool,
    pub speed: u64,
    pub ip: String,
    pub down_rate: u64,
    pub up_rate: u64,
    pub total_down: u64,
    pub total_up: u64,
    pub hist: Vec<f32>,
    /// MAC, quando o adaptador tem um de 6 bytes.
    pub mac: Option<[u8; 6]>,
    /// Bits da máscara do endereço IPv4.
    pub prefix: u8,
    /// Placa de verdade (não VPN, Hyper-V nem outra placa virtual).
    pub hardware: bool,
    /// Todos os endereços da placa, IPv4 e IPv6, com os bits da máscara.
    pub addrs: Vec<(IpAddr, u8)>,
    /// Gateway padrão (IPv4 preferencial, fallback IPv6).
    pub gateway: String,
    /// Servidores DNS ativos (IPv4 e IPv6, sem placeholders FEC0 do Windows).
    pub dns_servers: Vec<String>,
    /// MTU da interface em bytes.
    pub mtu: u32,
    /// Tipo legível do meio físico/virtual ("Wi-Fi", "Ethernet", "Celular", "Virtual / VPN", "Rede").
    pub medium: &'static str,
    /// Histórico de download em Mbps (até 60 amostras em anel).
    pub down_hist: Vec<f32>,
    /// Histórico de upload em Mbps (até 60 amostras em anel).
    pub up_hist: Vec<f32>,
    prev: Option<(u64, u64, Instant)>,
}

fn pwstr(p: PWSTR) -> String {
    if p.is_null() {
        String::new()
    } else {
        unsafe { p.to_string().unwrap_or_default() }
    }
}

fn is_windows_fec0_dns(v6: Ipv6Addr) -> bool {
    let seg = v6.segments();
    seg[0] == 0xfec0 && seg[1] == 0 && seg[2] == 0 && seg[3] == 0xffff
}

unsafe fn sockaddr_to_ip(s: *const SOCKADDR) -> Option<IpAddr> {
    if s.is_null() {
        return None;
    }
    if (*s).sa_family == AF_INET {
        let v4 = &*(s as *const SOCKADDR_IN);
        let b = v4.sin_addr.S_un.S_un_b;
        Some(IpAddr::V4(Ipv4Addr::new(b.s_b1, b.s_b2, b.s_b3, b.s_b4)))
    } else if (*s).sa_family == AF_INET6 {
        let v6 = &*(s as *const SOCKADDR_IN6);
        Some(IpAddr::V6(Ipv6Addr::from(v6.sin6_addr.u.Byte)))
    } else {
        None
    }
}

#[inline]
fn push_ring(v: &mut Vec<f32>, val: f32) {
    const CAP: usize = 60;
    if v.len() > CAP {
        let excess = v.len() - CAP;
        v.drain(..excess);
    }
    if v.len() == CAP {
        v.copy_within(1..CAP, 0);
        v[CAP - 1] = val;
    } else {
        v.push(val);
    }
}

/// Lista como a do Painel de Controle, sem as entradas internas do Windows, já trazendo
/// gateway, servidores DNS, MTU e tipo de meio numa única chamada `GetAdaptersAddresses`.
pub fn list() -> Vec<Net> {
    let mut out = Vec::new();
    unsafe {
        let mut size = 32768u32;
        let mut buf = vec![0u64; (size as usize).div_ceil(8)];
        let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_INCLUDE_GATEWAYS;
        let p = buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH;
        let mut r = GetAdaptersAddresses(AF_UNSPEC.0 as u32, flags, None, Some(p), &mut size);
        if r == ERROR_BUFFER_OVERFLOW.0 {
            buf.resize((size as usize).div_ceil(8), 0);
            size = (buf.len() * 8) as u32;
            let p = buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH;
            r = GetAdaptersAddresses(AF_UNSPEC.0 as u32, flags, None, Some(p), &mut size);
        }
        if r != 0 {
            return out;
        }
        let mut a = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while !a.is_null() {
            let x = &*a;
            a = x.Next;
            if x.IfType == 24 || x.IfType == 131 {
                continue;
            }
            let mut ip = String::new();
            let mut prefix = 0;
            let mut addrs = Vec::new();
            let mut u = x.FirstUnicastAddress;
            while !u.is_null() {
                if let Some(addr) = sockaddr_to_ip((*u).Address.lpSockaddr) {
                    if let IpAddr::V4(v4) = addr {
                        if ip.is_empty() {
                            ip = v4.to_string();
                            prefix = (*u).OnLinkPrefixLength;
                        }
                    }
                    addrs.push((addr, (*u).OnLinkPrefixLength));
                }
                u = (*u).Next;
            }

            let mut gateway = String::new();
            let mut gateway_v6 = String::new();
            let mut gw = x.FirstGatewayAddress;
            while !gw.is_null() {
                if let Some(addr) = sockaddr_to_ip((*gw).Address.lpSockaddr) {
                    match addr {
                        IpAddr::V4(v4) if !v4.is_unspecified() => {
                            if gateway.is_empty() {
                                gateway = v4.to_string();
                            }
                        }
                        IpAddr::V6(v6) if !v6.is_unspecified() => {
                            if gateway_v6.is_empty() {
                                gateway_v6 = v6.to_string();
                            }
                        }
                        _ => {}
                    }
                }
                gw = (*gw).Next;
            }
            if gateway.is_empty() {
                gateway = gateway_v6;
            }

            let mut dns_servers = Vec::new();
            let mut dns = x.FirstDnsServerAddress;
            while !dns.is_null() {
                if let Some(addr) = sockaddr_to_ip((*dns).Address.lpSockaddr) {
                    let keep = match addr {
                        IpAddr::V4(v4) => !v4.is_unspecified(),
                        IpAddr::V6(v6) => !v6.is_unspecified() && !is_windows_fec0_dns(v6),
                    };
                    if keep {
                        let s = addr.to_string();
                        if !dns_servers.contains(&s) {
                            dns_servers.push(s);
                        }
                    }
                }
                dns = (*dns).Next;
            }

            let hardware = {
                let mut row = MIB_IF_ROW2 { InterfaceLuid: x.Luid, ..Default::default() };
                // HardwareInterface é o primeiro bit.
                GetIfEntry2(&mut row).is_ok() && row.InterfaceAndOperStatusFlags._bitfield & 1 != 0
            };
            let medium = if !hardware {
                "Virtual / VPN"
            } else {
                match x.IfType {
                    71 => "Wi-Fi",
                    6 => "Ethernet",
                    243 | 244 => "Celular",
                    _ => "Rede",
                }
            };

            out.push(Net {
                luid: x.Luid.Value,
                name: pwstr(x.FriendlyName),
                desc: pwstr(x.Description),
                up: x.OperStatus == IfOperStatusUp,
                speed: if x.TransmitLinkSpeed == u64::MAX { 0 } else { x.TransmitLinkSpeed.min(x.ReceiveLinkSpeed) },
                ip,
                down_rate: 0,
                up_rate: 0,
                total_down: 0,
                total_up: 0,
                hist: Vec::with_capacity(60),
                mac: (x.PhysicalAddressLength == 6).then(|| x.PhysicalAddress[..6].try_into().unwrap()),
                prefix,
                addrs,
                hardware,
                gateway,
                dns_servers,
                mtu: x.Mtu,
                medium,
                down_hist: Vec::with_capacity(60),
                up_hist: Vec::with_capacity(60),
                prev: None,
            });
        }
    }
    out.sort_by_key(|n| !n.up);
    out
}

/// Atualiza as taxas e os históricos em anel (60 amostras sem deslocamento de heap).
pub fn sample(list: &mut [Net]) {
    for n in list {
        let mut row = MIB_IF_ROW2::default();
        row.InterfaceLuid = NET_LUID_LH { Value: n.luid };
        if unsafe { GetIfEntry2(&mut row) }.is_err() {
            continue;
        }
        let now = Instant::now();
        n.total_down = row.InOctets;
        n.total_up = row.OutOctets;
        n.up = row.OperStatus == IfOperStatusUp;
        if let Some((d, u, t)) = n.prev {
            let dt = (now - t).as_secs_f64().max(0.05);
            n.down_rate = (row.InOctets.saturating_sub(d) as f64 / dt) as u64;
            n.up_rate = (row.OutOctets.saturating_sub(u) as f64 / dt) as u64;
        }
        n.prev = Some((row.InOctets, row.OutOctets, now));
        let pct = if n.speed > 0 {
            ((n.down_rate + n.up_rate) * 8) as f64 / n.speed as f64 * 100.0
        } else {
            0.0
        };
        push_ring(&mut n.hist, pct.min(100.0) as f32);
        push_ring(&mut n.down_hist, (n.down_rate as f64 * 8.0 / 1_000_000.0) as f32);
        push_ring(&mut n.up_hist, (n.up_rate as f64 * 8.0 / 1_000_000.0) as f32);
    }
}

// =========================================================================
// 2. Monitor ao vivo de Ping, Jitter, Perda de Pacotes e Bufferbloat
// =========================================================================

#[derive(Clone, Debug, Default)]
pub struct ProbeStats {
    pub samples: usize,
    pub last_ms: Option<f32>,
    pub avg_ms: f32,
    pub min_ms: f32,
    pub max_ms: f32,
    pub jitter_ms: f32,
    pub loss_pct: f32,
    pub history: Vec<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineVerdictKind {
    Collecting,
    Stable,
    LocalWifi,
    IspRoute,
    Bufferbloat,
}

#[derive(Clone, Debug)]
pub struct LineVerdict {
    pub kind: LineVerdictKind,
    pub title: &'static str,
    pub detail: &'static str,
}

#[derive(Clone, Debug)]
pub struct LineSnapshot {
    pub seq: u64,
    pub gateway_ip: Option<Ipv4Addr>,
    pub internet_label: String,
    pub gateway: ProbeStats,
    pub internet: ProbeStats,
    pub verdict: LineVerdict,
}

impl Default for LineSnapshot {
    fn default() -> Self {
        Self {
            seq: 0,
            gateway_ip: None,
            internet_label: "1.1.1.1".to_string(),
            gateway: ProbeStats::default(),
            internet: ProbeStats::default(),
            verdict: LineVerdict {
                kind: LineVerdictKind::Collecting,
                title: "Medindo qualidade da linha…",
                detail: "Coletando amostras de gateway local e rota externa.",
            },
        }
    }
}

/// Calcula latência, jitter médio consecutivo (`|rtt[i] - rtt[i-1]|`, RFC 3550), perda e série.
pub fn compute_probe_stats(samples: &[Option<f32>]) -> ProbeStats {
    if samples.is_empty() {
        return ProbeStats::default();
    }
    let mut lost = 0usize;
    let mut sum = 0.0f32;
    let mut min_v = f32::INFINITY;
    let mut max_v = 0.0f32;
    let mut valid = 0usize;
    let mut last_ms = None;
    let mut prev_valid: Option<f32> = None;
    let mut jitter_sum = 0.0f32;
    let mut jitter_n = 0usize;
    let mut history = Vec::with_capacity(samples.len());

    for &s in samples {
        match s {
            Some(rtt) if rtt.is_finite() && rtt >= 0.0 => {
                valid += 1;
                sum += rtt;
                if rtt < min_v {
                    min_v = rtt;
                }
                if rtt > max_v {
                    max_v = rtt;
                }
                if let Some(prev) = prev_valid {
                    jitter_sum += (rtt - prev).abs();
                    jitter_n += 1;
                }
                prev_valid = Some(rtt);
                last_ms = Some(rtt);
                history.push(rtt);
            }
            _ => {
                lost += 1;
            }
        }
    }

    ProbeStats {
        samples: samples.len(),
        last_ms,
        avg_ms: if valid > 0 { sum / valid as f32 } else { 0.0 },
        min_ms: if valid > 0 { min_v } else { 0.0 },
        max_ms: max_v,
        jitter_ms: if jitter_n > 0 { jitter_sum / jitter_n as f32 } else { 0.0 },
        loss_pct: (lost as f32 / samples.len() as f32) * 100.0,
        history,
    }
}

/// Classifica a saúde da conexão cruzando gateway local, rota externa e carga do adaptador.
pub fn classify_line(gw: &ProbeStats, inet: &ProbeStats, util_pct: f32, active_mbps: f32) -> LineVerdict {
    if inet.samples < 3 {
        return LineVerdict {
            kind: LineVerdictKind::Collecting,
            title: "Medindo qualidade da linha…",
            detail: "Aguarde alguns segundos para fechar o diagnóstico de rota e Bufferbloat.",
        };
    }
    let inet_now = inet.last_ms.unwrap_or(inet.avg_ms);
    let high_load = util_pct > 60.0 || active_mbps > 25.0;
    if high_load && inet.min_ms > 0.0 && inet_now > inet.min_ms * 3.0 && inet_now >= 15.0 {
        return LineVerdict {
            kind: LineVerdictKind::Bufferbloat,
            title: "Bufferbloat sob tráfego alto",
            detail: "O ping dispara acima de 3× o mínimo durante carga alta. Ative QoS/SQM no roteador ou limite downloads.",
        };
    }

    let gw_bad = gw.samples >= 2
        && (gw.loss_pct >= 5.0 || gw.jitter_ms >= 8.0 || gw.last_ms.unwrap_or(gw.avg_ms) >= 15.0);
    let inet_bad = inet.loss_pct >= 5.0
        || inet.jitter_ms >= 10.0
        || (inet.min_ms > 0.0 && inet_now > inet.min_ms * 2.5 && inet_now >= 40.0);

    if gw_bad && (inet_bad || gw.loss_pct >= 10.0 || gw.jitter_ms >= 15.0) {
        return LineVerdict {
            kind: LineVerdictKind::LocalWifi,
            title: "Instabilidade na rede local / Wi-Fi",
            detail: "O próprio roteador está oscilando ou perdendo pacotes. Verifique sinal Wi-Fi, canal ou cabo.",
        };
    }

    let gw_solid = gw.samples == 0 || (gw.loss_pct < 2.0 && gw.avg_ms < 3.0 && gw.jitter_ms < 2.5);
    if gw_solid && inet_bad {
        return LineVerdict {
            kind: LineVerdictKind::IspRoute,
            title: "Oscilação na rota da operadora",
            detail: "A rede local está firme (< 3 ms), mas a rota externa apresenta picos ou perdas.",
        };
    }

    if inet.loss_pct >= 5.0 || inet.jitter_ms >= 15.0 {
        return LineVerdict {
            kind: LineVerdictKind::IspRoute,
            title: "Oscilação na rota da operadora",
            detail: "Perda ou variação elevada na conexão externa.",
        };
    }

    LineVerdict {
        kind: LineVerdictKind::Stable,
        title: "Linha estável",
        detail: "Latência consistente, sem perda relevante nem sinais de Bufferbloat.",
    }
}

struct IcmpHandle(HANDLE);
impl Drop for IcmpHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = IcmpCloseHandle(self.0);
        }
    }
}

#[repr(C, align(8))]
struct IcmpReplyBuf([u8; 256]);

fn icmp_ping_v4_with(h: HANDLE, ip: Ipv4Addr, timeout_ms: u32) -> Option<f32> {
    let dest = u32::from_ne_bytes(ip.octets());
    let payload = b"PRISMA_PING_PROBE_08";
    let mut reply = IcmpReplyBuf([0u8; 256]);
    let t0 = Instant::now();
    let count = unsafe {
        IcmpSendEcho(
            h,
            dest,
            payload.as_ptr() as *const _,
            payload.len() as u16,
            None,
            reply.0.as_mut_ptr() as *mut _,
            reply.0.len() as u32,
            timeout_ms,
        )
    };
    if count == 0 {
        return None;
    }
    let rep = unsafe { *(reply.0.as_ptr() as *const ICMP_ECHO_REPLY) };
    if rep.Status != IP_SUCCESS {
        return None;
    }
    if rep.RoundTripTime == 0 {
        Some((t0.elapsed().as_secs_f32() * 1000.0).clamp(0.1, 0.99))
    } else {
        Some(rep.RoundTripTime as f32)
    }
}

fn icmp_ping_v4(ip: Ipv4Addr, timeout_ms: u32) -> Option<f32> {
    let h = IcmpHandle(unsafe { IcmpCreateFile() }.ok()?);
    icmp_ping_v4_with(h.0, ip, timeout_ms)
}

fn tcp_443_probe(ip: Ipv4Addr, timeout_ms: u32) -> Option<f32> {
    let addr = SocketAddr::from((ip, 443));
    let t0 = Instant::now();
    TcpStream::connect_timeout(&addr, Duration::from_millis(timeout_ms as u64)).ok()?;
    Some((t0.elapsed().as_secs_f32() * 1000.0).max(0.1))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InternetTarget {
    IcmpCf,
    IcmpGoogle,
    TcpCf443,
}

impl InternetTarget {
    fn label(self) -> &'static str {
        match self {
            InternetTarget::IcmpCf => "1.1.1.1",
            InternetTarget::IcmpGoogle => "8.8.8.8",
            InternetTarget::TcpCf443 => "1.1.1.1 (TCP 443)",
        }
    }

    fn next(self) -> Self {
        match self {
            InternetTarget::IcmpCf => InternetTarget::IcmpGoogle,
            InternetTarget::IcmpGoogle => InternetTarget::TcpCf443,
            InternetTarget::TcpCf443 => InternetTarget::IcmpCf,
        }
    }

    fn probe(self, icmp: Option<HANDLE>) -> Option<f32> {
        match self {
            InternetTarget::IcmpCf => match icmp {
                Some(h) => icmp_ping_v4_with(h, Ipv4Addr::new(1, 1, 1, 1), 650),
                None => icmp_ping_v4(Ipv4Addr::new(1, 1, 1, 1), 650),
            },
            InternetTarget::IcmpGoogle => match icmp {
                Some(h) => icmp_ping_v4_with(h, Ipv4Addr::new(8, 8, 8, 8), 650),
                None => icmp_ping_v4(Ipv4Addr::new(8, 8, 8, 8), 650),
            },
            InternetTarget::TcpCf443 => tcp_443_probe(Ipv4Addr::new(1, 1, 1, 1), 650),
        }
    }
}

struct LineMonitorState {
    running: bool,
    last_poll: Instant,
    target_gw: Option<Ipv4Addr>,
    util_pct: f32,
    active_mbps: f32,
    snapshot: LineSnapshot,
}

static LINE_MONITOR: Mutex<Option<LineMonitorState>> = Mutex::new(None);

/// Consulta o monitor ao vivo de Ping/Jitter/Perda/Bufferbloat.
/// Inicia a thread sob demanda e encerra sozinho se ficar > 3 s sem ser consultado (custo 0% fora da aba).
pub fn poll_line_monitor(gateway_ip: Option<Ipv4Addr>, util_pct: f32, active_mbps: f32) -> LineSnapshot {
    let mut spawn = false;
    let snap = {
        let mut g = LINE_MONITOR.lock().unwrap_or_else(|e| e.into_inner());
        let st = g.get_or_insert_with(|| LineMonitorState {
            running: false,
            last_poll: Instant::now(),
            target_gw: gateway_ip,
            util_pct,
            active_mbps,
            snapshot: LineSnapshot::default(),
        });
        st.last_poll = Instant::now();
        st.target_gw = gateway_ip;
        st.util_pct = util_pct;
        st.active_mbps = active_mbps;
        if !st.running {
            st.running = true;
            spawn = true;
        }
        st.snapshot.clone()
    };

    if spawn
        && std::thread::Builder::new()
            .name("net-line".into())
            .spawn(line_monitor_loop)
            .is_err()
    {
        let mut g = LINE_MONITOR.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(st) = g.as_mut() {
            st.running = false;
        }
    }
    snap
}

fn line_monitor_loop() {
    let mut gw_hist: VecDeque<Option<f32>> = VecDeque::with_capacity(60);
    let mut inet_hist: VecDeque<Option<f32>> = VecDeque::with_capacity(60);
    let mut last_gw: Option<Ipv4Addr> = None;
    let mut target = InternetTarget::IcmpCf;
    let mut consec_fail = 0u8;
    // Handle ICMP persistente reutilizado em todo o ciclo (zero churn de 120 handles/min e zero thread spawn a 1 Hz).
    let icmp_handle = unsafe { IcmpCreateFile() }.ok().map(IcmpHandle);
    let icmp_raw = icmp_handle.as_ref().map(|h| h.0);

    loop {
        let cycle_start = Instant::now();
        let (gw_target, util_pct, active_mbps) = {
            let mut g = LINE_MONITOR.lock().unwrap_or_else(|e| e.into_inner());
            let Some(st) = g.as_mut() else { return };
            if st.last_poll.elapsed() > Duration::from_secs(3) {
                st.running = false;
                return;
            }
            (st.target_gw, st.util_pct, st.active_mbps)
        };

        if gw_target != last_gw {
            gw_hist.clear();
            last_gw = gw_target;
        }

        // Gateway local tem RTT típico < 3 ms; timeout curto de 250 ms mantém o ciclo sob 1 s sem spawn de thread.
        let gw_rtt = gw_target.and_then(|ip| match icmp_raw {
            Some(h) => icmp_ping_v4_with(h, ip, 250),
            None => icmp_ping_v4(ip, 250),
        });
        let mut inet_rtt = target.probe(icmp_raw);
        if inet_rtt.is_some() {
            consec_fail = 0;
        } else {
            consec_fail = consec_fail.saturating_add(1);
            // Após 3 falhas seguidas, rotaciona 1 alvo por ciclo (evita travar 2,1 s offline e honra idle-stop).
            if consec_fail >= 3 {
                let still_polled = LINE_MONITOR
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_ref()
                    .is_some_and(|st| st.last_poll.elapsed() <= Duration::from_secs(3));
                if !still_polled {
                    if let Some(st) = LINE_MONITOR.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                        st.running = false;
                    }
                    return;
                }
                let next_target = target.next();
                if let Some(rtt) = next_target.probe(icmp_raw) {
                    target = next_target;
                    consec_fail = 0;
                    inet_hist.clear();
                    inet_rtt = Some(rtt);
                } else {
                    target = next_target;
                    consec_fail = 1;
                }
            }
        }

        if gw_target.is_some() {
            if gw_hist.len() == 60 {
                gw_hist.pop_front();
            }
            gw_hist.push_back(gw_rtt);
        }
        if inet_hist.len() == 60 {
            inet_hist.pop_front();
        }
        inet_hist.push_back(inet_rtt);

        let gw_slice: Vec<Option<f32>> = gw_hist.iter().copied().collect();
        let inet_slice: Vec<Option<f32>> = inet_hist.iter().copied().collect();
        let gw_stats = compute_probe_stats(&gw_slice);
        let inet_stats = compute_probe_stats(&inet_slice);
        let verdict = classify_line(&gw_stats, &inet_stats, util_pct, active_mbps);

        {
            let mut g = LINE_MONITOR.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(st) = g.as_mut() {
                st.snapshot = LineSnapshot {
                    seq: st.snapshot.seq.wrapping_add(1),
                    gateway_ip: gw_target,
                    internet_label: target.label().to_string(),
                    gateway: gw_stats,
                    internet: inet_stats,
                    verdict,
                };
            } else {
                return;
            }
        }

        let remain = Duration::from_secs(1).saturating_sub(cycle_start.elapsed());
        if !remain.is_zero() {
            std::thread::sleep(remain);
        }
    }
}

// =========================================================================
// 3. Benchmark DNS paralelo em Rust puro (RFC 1035) + Switcher IPv4/IPv6/DoH
// =========================================================================

#[derive(Clone, Copy, Debug)]
pub struct DnsPreset {
    pub name: &'static str,
    pub v4_primary: &'static str,
    pub v4_secondary: &'static str,
    pub v6_primary: &'static str,
    pub v6_secondary: &'static str,
    pub doh: &'static str,
}

/// Catálogo compartilhado por `Redes -> DNS & Benchmark` e `Ferramentas -> Trocar DNS`.
pub const DNS_PRESETS: &[DnsPreset] = &[
    DnsPreset {
        name: "Automático do roteador",
        v4_primary: "",
        v4_secondary: "",
        v6_primary: "",
        v6_secondary: "",
        doh: "",
    },
    DnsPreset {
        name: "Cloudflare",
        v4_primary: "1.1.1.1",
        v4_secondary: "1.0.0.1",
        v6_primary: "2606:4700:4700::1111",
        v6_secondary: "2606:4700:4700::1001",
        doh: "https://cloudflare-dns.com/dns-query",
    },
    DnsPreset {
        name: "Google",
        v4_primary: "8.8.8.8",
        v4_secondary: "8.8.4.4",
        v6_primary: "2001:4860:4860::8888",
        v6_secondary: "2001:4860:4860::8844",
        doh: "https://dns.google/dns-query",
    },
    DnsPreset {
        name: "Quad9",
        v4_primary: "9.9.9.9",
        v4_secondary: "149.112.112.112",
        v6_primary: "2620:fe::fe",
        v6_secondary: "2620:fe::9",
        doh: "https://dns.quad9.net/dns-query",
    },
    DnsPreset {
        name: "AdGuard",
        v4_primary: "94.140.14.14",
        v4_secondary: "94.140.15.15",
        v6_primary: "2a10:50c0::ad1:ff",
        v6_secondary: "2a10:50c0::ad2:ff",
        doh: "https://dns.adguard-dns.com/dns-query",
    },
    DnsPreset {
        name: "OpenDNS",
        v4_primary: "208.67.222.222",
        v4_secondary: "208.67.220.220",
        v6_primary: "2620:119:35::35",
        v6_secondary: "2620:119:53::53",
        doh: "https://doh.opendns.com/dns-query",
    },
];

const BENCH_DOMAINS: [&str; 3] = ["cloudflare.com", "google.com", "microsoft.com"];

/// Monta uma consulta DNS RFC 1035 (classe IN, tipo A, RD=1) validando rótulos e limites.
pub fn encode_dns_query(txid: u16, domain: &str) -> Result<Vec<u8>, &'static str> {
    let trimmed = domain.trim().trim_end_matches('.');
    if trimmed.is_empty() || trimmed.len() > 253 {
        return Err("domínio inválido");
    }
    let mut pkt = Vec::with_capacity(12 + trimmed.len() + 6);
    pkt.extend_from_slice(&txid.to_be_bytes());
    pkt.extend_from_slice(&[0x01, 0x00]); // Flags: RD=1
    pkt.extend_from_slice(&[0x00, 0x01]); // QDCOUNT=1
    pkt.extend_from_slice(&[0x00, 0x00, 0x00, 0x00, 0x00, 0x00]); // AN/NS/AR=0

    let mut wire_len = 0usize;
    for label in trimmed.split('.') {
        let bytes = label.as_bytes();
        if bytes.is_empty() || bytes.len() > 63 {
            return Err("rótulo DNS fora do limite (1..=63)");
        }
        if !bytes.iter().all(|&b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
            return Err("caractere inválido no domínio");
        }
        wire_len += 1 + bytes.len();
        if wire_len >= 255 {
            return Err("nome DNS excede 255 octetos");
        }
        pkt.push(bytes.len() as u8);
        pkt.extend_from_slice(bytes);
    }
    pkt.push(0x00); // raiz
    pkt.extend_from_slice(&[0x00, 0x01, 0x00, 0x01]); // QTYPE=A, QCLASS=IN
    Ok(pkt)
}

/// Avança um nome DNS (com suporte seguro a ponteiros de compressão `0xC0..`) sem loops nem OOB.
pub fn skip_dns_name(buf: &[u8], start: usize) -> Result<usize, &'static str> {
    let mut pos = start;
    let mut jumps = 0usize;
    let mut end_after_first_ptr: Option<usize> = None;

    while pos < buf.len() {
        let len = buf[pos];
        if len == 0 {
            return Ok(end_after_first_ptr.unwrap_or(pos + 1));
        }
        if (len & 0xC0) == 0xC0 {
            if pos + 1 >= buf.len() {
                return Err("ponteiro DNS truncado");
            }
            let target = (((len & 0x3F) as usize) << 8) | (buf[pos + 1] as usize);
            if target >= buf.len() || target == pos {
                return Err("ponteiro DNS fora dos limites");
            }
            if end_after_first_ptr.is_none() {
                end_after_first_ptr = Some(pos + 2);
            }
            jumps += 1;
            if jumps > 16 {
                return Err("ciclo de compressão DNS");
            }
            pos = target;
            continue;
        }
        if (len & 0xC0) != 0 {
            return Err("rótulo DNS reservado");
        }
        let next = pos + 1 + len as usize;
        if next > buf.len() {
            return Err("rótulo DNS truncado");
        }
        pos = next;
    }
    Err("nome DNS sem terminador")
}

/// Valida cabeçalho RFC 1035: tamanho >= 12, TXID exato, `QR == 1`, `RCODE == 0` e seção Question íntegra.
pub fn validate_dns_response(buf: &[u8], expected_txid: u16) -> Result<u16, &'static str> {
    if buf.len() < 12 {
        return Err("resposta DNS curta");
    }
    let txid = u16::from_be_bytes([buf[0], buf[1]]);
    if txid != expected_txid {
        return Err("TXID divergente");
    }
    let flags = u16::from_be_bytes([buf[2], buf[3]]);
    if (flags & 0x8000) == 0 {
        return Err("pacote não é resposta (QR=0)");
    }
    let rcode = flags & 0x000F;
    if rcode != 0 {
        return Err("erro DNS (RCODE != 0)");
    }
    let qdcount = u16::from_be_bytes([buf[4], buf[5]]);
    let ancount = u16::from_be_bytes([buf[6], buf[7]]);
    let mut pos = 12usize;
    for _ in 0..qdcount {
        pos = skip_dns_name(buf, pos)?;
        if pos + 4 > buf.len() {
            return Err("seção Question truncada");
        }
        pos += 4;
    }
    Ok(ancount)
}

#[derive(Clone, Debug)]
pub struct DnsBenchRow {
    pub name: String,
    pub ip: String,
    pub preset_index: Option<usize>,
    pub p50_ms: Option<f32>,
    pub max_ms: Option<f32>,
    pub ok_count: u8,
    pub total: u8,
}

#[derive(Clone, Debug, Default)]
pub struct DnsBenchResult {
    pub running: bool,
    pub rows: Vec<DnsBenchRow>,
}

fn probe_dns_server(ip: Ipv4Addr, base_txid: u16) -> (Option<f32>, Option<f32>, u8) {
    let Ok(sock) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)) else {
        return (None, None, 0);
    };
    let _ = sock.set_read_timeout(Some(Duration::from_millis(800)));
    let _ = sock.set_write_timeout(Some(Duration::from_millis(800)));
    if sock.connect(SocketAddr::from((ip, 53))).is_err() {
        return (None, None, 0);
    }
    let mut rtts = Vec::with_capacity(BENCH_DOMAINS.len());
    let mut rx = [0u8; 2048];
    for (i, domain) in BENCH_DOMAINS.iter().enumerate() {
        let txid = base_txid.wrapping_add((i as u16).wrapping_mul(257));
        let Ok(pkt) = encode_dns_query(txid, domain) else { continue };
        let t0 = Instant::now();
        let deadline = t0 + Duration::from_millis(800);
        if sock.send(&pkt).is_err() {
            continue;
        }
        loop {
            let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            if rem.is_zero() {
                break;
            }
            let _ = sock.set_read_timeout(Some(rem));
            match sock.recv(&mut rx) {
                Ok(n) => {
                    let ms = (t0.elapsed().as_secs_f64() * 1000.0) as f32;
                    if n < 2 || u16::from_be_bytes([rx[0], rx[1]]) != txid {
                        // Descarta pacote curto/atrasado de consulta anterior com TXID antigo.
                        continue;
                    }
                    if matches!(validate_dns_response(&rx[..n], txid), Ok(an) if an > 0) {
                        rtts.push(ms.max(0.1));
                    }
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    }
    if rtts.is_empty() {
        return (None, None, 0);
    }
    rtts.sort_by(|a, b| a.total_cmp(b));
    let p50 = rtts[rtts.len() / 2];
    let max = *rtts.last().unwrap_or(&p50);
    (Some(p50), Some(max), rtts.len() as u8)
}

/// Dispara benchmark paralelo dos 6 provedores DNS (Roteador/Atual + 5 públicos) sem travar a UI.
pub fn start_dns_benchmark(current_dns_v4: Option<Ipv4Addr>) -> Arc<Mutex<DnsBenchResult>> {
    let state = Arc::new(Mutex::new(DnsBenchResult {
        running: true,
        rows: Vec::new(),
    }));
    let out = state.clone();
    if std::thread::Builder::new()
        .name("dns-bench".into())
        .spawn(move || {
            let mut targets: Vec<(String, Option<Ipv4Addr>, Option<usize>, u16)> = Vec::with_capacity(6);
            targets.push(("Roteador / Atual".to_string(), current_dns_v4, Some(0), 0x4100));
            for (idx, preset) in DNS_PRESETS.iter().enumerate().skip(1) {
                let ip = preset.v4_primary.parse::<Ipv4Addr>().ok();
                targets.push((preset.name.to_string(), ip, Some(idx), 0x4200 + (idx as u16) * 0x100));
            }

            let mut handles = Vec::with_capacity(targets.len());
            for (name, ip_opt, preset_index, txid) in targets {
                handles.push(std::thread::spawn(move || {
                    let (ip_str, p50_ms, max_ms, ok_count) = match ip_opt {
                        Some(ip) => {
                            let (p50, max, ok) = probe_dns_server(ip, txid);
                            (ip.to_string(), p50, max, ok)
                        }
                        None => ("Não detectado".to_string(), None, None, 0),
                    };
                    DnsBenchRow {
                        name,
                        ip: ip_str,
                        preset_index,
                        p50_ms,
                        max_ms,
                        ok_count,
                        total: BENCH_DOMAINS.len() as u8,
                    }
                }));
            }

            let mut rows: Vec<DnsBenchRow> = handles
                .into_iter()
                .filter_map(|h| h.join().ok())
                .collect();

            rows.sort_by(|a, b| {
                b.ok_count
                    .cmp(&a.ok_count)
                    .then_with(|| a.p50_ms.unwrap_or(f32::INFINITY).total_cmp(&b.p50_ms.unwrap_or(f32::INFINITY)))
                    .then_with(|| a.max_ms.unwrap_or(f32::INFINITY).total_cmp(&b.max_ms.unwrap_or(f32::INFINITY)))
            });

            let mut g = out.lock().unwrap_or_else(|e| e.into_inner());
            g.rows = rows;
            g.running = false;
        })
        .is_err()
    {
        state.lock().unwrap_or_else(|e| e.into_inner()).running = false;
    }
    state
}

fn decode_tool_output(b: &[u8]) -> String {
    if b.is_empty() {
        return String::new();
    }
    if let Ok(s) = std::str::from_utf8(b) {
        return s.trim().to_string();
    }
    unsafe {
        let cp = GetOEMCP();
        let n = MultiByteToWideChar(cp, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), b, None);
        if n <= 0 {
            return String::from_utf8_lossy(b).trim().to_string();
        }
        let mut w = vec![0u16; n as usize];
        let written = MultiByteToWideChar(cp, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), b, Some(&mut w));
        w.truncate(written.max(0) as usize);
        String::from_utf16_lossy(&w).trim().to_string()
    }
}

fn run_hidden_tool(exe: &str, args: &[&str]) -> (bool, String) {
    let Ok(mut child) = Command::new(crate::sys::system_tool(exe))
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(0x0800_0000)
        .spawn()
    else {
        return (false, format!("Falha ao iniciar {exe}."));
    };

    let out_h = child.stdout.take().map(|mut s| {
        std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = s.read_to_end(&mut b);
            b
        })
    });
    let err_h = child.stderr.take().map(|mut s| {
        std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = s.read_to_end(&mut b);
            b
        })
    });

    let deadline = Instant::now() + Duration::from_secs(12);
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => break None,
        }
    };

    let out_b = out_h.and_then(|h| h.join().ok()).unwrap_or_default();
    let err_b = err_h.and_then(|h| h.join().ok()).unwrap_or_default();
    let Some(st) = status else {
        return (false, format!("Tempo esgotado ao executar {exe}."));
    };
    let txt = decode_tool_output(&out_b);
    let err = decode_tool_output(&err_b);
    let msg = if !txt.is_empty() { txt } else { err };
    (st.success(), msg)
}

/// Configura IPv6 (melhor esforço) e DoH nativo do Windows 11 (melhor esforço) via `netsh`.
/// Compartilhado por `Redes -> DNS & Benchmark` e `Ferramentas -> Trocar DNS`.
/// Retorna `(ipv6_ok, doh_ok)`.
pub fn apply_dns_ipv6_and_doh(adapter_name: &str, preset: &DnsPreset, enable_doh: bool, log: &mut Vec<String>) -> (bool, bool) {
    let iface = format!("name={adapter_name}");
    if preset.v4_primary.is_empty() {
        let (ok6, msg6) = run_hidden_tool("netsh", &["interface", "ipv6", "set", "dnsservers", &iface, "source=dhcp"]);
        if ok6 {
            log.push("  ✓ IPv6 voltou para automático (DHCP).".to_string());
        } else if !msg6.is_empty() {
            log.push(format!("  IPv6 opcional não alterado: {msg6}"));
        }
        return (ok6, false);
    }

    let mut v6_ok = false;
    if !preset.v6_primary.is_empty() {
        let (ok6a, msg6a) = run_hidden_tool(
            "netsh",
            &["interface", "ipv6", "set", "dnsservers", &iface, "static", preset.v6_primary, "primary"],
        );
        if ok6a {
            v6_ok = true;
            log.push(format!("  ✓ IPv6 principal: {}", preset.v6_primary));
            if !preset.v6_secondary.is_empty() {
                let (ok6b, _) = run_hidden_tool(
                    "netsh",
                    &["interface", "ipv6", "add", "dnsservers", &iface, preset.v6_secondary, "index=2"],
                );
                if ok6b {
                    log.push(format!("  ✓ IPv6 secundário: {}", preset.v6_secondary));
                }
            }
        } else if !msg6a.is_empty() {
            log.push(format!("  IPv6 opcional ignorado: {msg6a}"));
        }
    }

    let mut doh_ok = 0usize;
    if enable_doh && !preset.doh.is_empty() {
        let tpl = format!("dohtemplate={}", preset.doh);
        for ip in [preset.v4_primary, preset.v4_secondary, preset.v6_primary, preset.v6_secondary] {
            if ip.is_empty() {
                continue;
            }
            let srv = format!("server={ip}");
            let (ok, _) = run_hidden_tool(
                "netsh",
                &["dns", "add", "encryption", &srv, &tpl, "autoupgrade=yes", "udpfallback=no"],
            );
            if ok {
                doh_ok += 1;
            }
        }
        if doh_ok > 0 {
            log.push(format!("  ✓ DoH nativo configurado ({doh_ok} servidores: {}).", preset.doh));
        } else {
            log.push("  DoH nativo já configurado ou indisponível nesta versão do Windows.".to_string());
        }
    }
    (v6_ok, doh_ok > 0)
}

/// Aplica um preset DNS completo (IPv4 + IPv6 + DoH opcional + flush) em um adaptador.
pub fn apply_dns_preset(adapter_name: &str, preset_idx: usize, enable_doh: bool) -> Result<String, String> {
    let preset = DNS_PRESETS.get(preset_idx).ok_or_else(|| "Preset DNS inválido.".to_string())?;
    if adapter_name.trim().is_empty() {
        return Err("Nenhum adaptador selecionado.".to_string());
    }
    let iface = format!("name={adapter_name}");
    if preset.v4_primary.is_empty() {
        let (ok, msg) = run_hidden_tool("netsh", &["interface", "ipv4", "set", "dnsservers", &iface, "source=dhcp"]);
        if !ok {
            return Err(if msg.is_empty() { "Falha ao voltar DNS para automático (requer Administrador).".to_string() } else { msg });
        }
    } else {
        let (ok1, msg1) = run_hidden_tool(
            "netsh",
            &["interface", "ipv4", "set", "dnsservers", &iface, "static", preset.v4_primary, "primary"],
        );
        if !ok1 {
            return Err(if msg1.is_empty() { "Falha ao aplicar DNS IPv4 principal (requer Administrador).".to_string() } else { msg1 });
        }
        if !preset.v4_secondary.is_empty() {
            let (ok2, msg2) = run_hidden_tool(
                "netsh",
                &["interface", "ipv4", "add", "dnsservers", &iface, preset.v4_secondary, "index=2"],
            );
            if !ok2 {
                crate::config::log(&format!("dns: secundário IPv4 falhou em {adapter_name}: {msg2}"));
            }
        }
    }

    let mut notes = Vec::new();
    let (v6_ok, doh_ok) = apply_dns_ipv6_and_doh(adapter_name, preset, enable_doh, &mut notes);
    let _ = run_hidden_tool("ipconfig", &["/flushdns"]);
    let proto = match (v6_ok, doh_ok) {
        (true, true) => "IPv4 + IPv6 + DoH",
        (true, false) => "IPv4 + IPv6",
        (false, true) => "IPv4 + DoH",
        (false, false) => "IPv4",
    };
    Ok(format!("DNS {} aplicado em {adapter_name} ({proto}).", preset.name))
}

/// Limpa o cache DNS local (`ipconfig /flushdns`) sem janela de console.
pub fn flush_dns_cache() -> Result<String, String> {
    let (ok, msg) = run_hidden_tool("ipconfig", &["/flushdns"]);
    if ok {
        Ok("Cache de DNS limpo.".to_string())
    } else {
        Err(if msg.is_empty() { "Falha ao limpar cache DNS.".to_string() } else { msg })
    }
}

// =========================================================================
// 4. Segurança de alvos, Firewall do Windows (COM INetFwPolicy2) e QoS DSCP 46
// =========================================================================

pub const PRISMA_FW_GROUP: &str = "Prisma Firewall";
const QOS_POLICY_KEY: &str = "SOFTWARE\\Policies\\Microsoft\\Windows\\QoS";
const QOS_PREFIX: &str = "Prisma QoS - ";
const TCPIP_QOS_KEY: &str = "SYSTEM\\CurrentControlSet\\Services\\Tcpip\\QoS";

/// Bloqueia nomes críticos do Windows e o próprio Prisma em ações de Firewall/QoS.
pub fn is_protected_net_exe(exe_name: &str) -> bool {
    let low = exe_name.trim().to_ascii_lowercase();
    if low.is_empty() {
        return true;
    }
    crate::optimizer::is_system(&low)
        || matches!(
            low.as_str(),
            "prisma.exe"
                | "ntoskrnl.exe"
                | "idle"
                | "system"
                | "wininit.exe"
                | "lsass.exe"
                | "services.exe"
                | "svchost.exe"
        )
}

/// Valida caminho absoluto `.exe` para regras de Firewall (recusa relativos, `..`, vazios e sistema).
pub fn validate_firewall_target(exe_path: &str) -> Result<String, String> {
    let raw = exe_path.trim();
    if raw.is_empty() {
        return Err("Caminho do executável vazio.".to_string());
    }
    let norm = raw.replace('/', "\\");
    let b = norm.as_bytes();
    if b.len() < 7 || !b[0].is_ascii_alphabetic() || b[1] != b':' || b[2] != b'\\' {
        return Err("Informe um caminho absoluto válido no formato C:\\...\\app.exe.".to_string());
    }
    if norm.split('\\').any(|part| part == "..") {
        return Err("Caminho relativo com '..' não é permitido.".to_string());
    }
    if !norm.to_ascii_lowercase().ends_with(".exe") {
        return Err("Apenas executáveis .exe podem ser controlados no Firewall.".to_string());
    }
    let exe = crate::sys::procs::exe_name(&norm);
    if is_protected_net_exe(&exe) {
        return Err(format!("{exe} é um processo protegido do sistema/Prisma e não pode ser bloqueado."));
    }
    Ok(norm)
}

/// Valida nome de executável para política QoS DSCP 46 (recusa sistema, Prisma e caracteres inválidos).
pub fn validate_qos_target(exe_name: &str) -> Result<String, String> {
    let exe = exe_name.trim();
    if exe.is_empty() {
        return Err("Nome do executável vazio.".to_string());
    }
    if exe.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|']) || exe.contains("..") {
        return Err("Nome de executável inválido para política QoS.".to_string());
    }
    if !exe.to_ascii_lowercase().ends_with(".exe") {
        return Err("Apenas executáveis .exe suportam prioridade QoS DSCP 46.".to_string());
    }
    if is_protected_net_exe(exe) {
        return Err(format!("{exe} é protegido e não recebe política QoS de jogo."));
    }
    Ok(exe.to_string())
}

fn fnv1a_32(s: &str) -> u32 {
    let mut h = 0x811c_9dc5u32;
    for &b in s.as_bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

struct ComGuard(bool);
impl ComGuard {
    fn enter() -> Result<Self, String> {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr == S_OK || hr == S_FALSE {
            Ok(Self(true))
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self(false))
        } else {
            Err(format!("Falha ao inicializar COM (0x{:08X}).", hr.0 as u32))
        }
    }
}
impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

struct PrismaFirewallRule {
    name: String,
    app_path: String,
    enabled: bool,
}

fn enumerate_prisma_fw_rules_in(rules: &INetFwRules) -> Result<Vec<PrismaFirewallRule>, String> {
    let unk = unsafe { rules._NewEnum() }.map_err(|e| format!("Falha ao enumerar regras do Firewall: {e}"))?;
    let ev: IEnumVARIANT = unk.cast().map_err(|e| format!("Falha ao obter IEnumVARIANT: {e}"))?;
    let mut out = Vec::new();
    loop {
        let mut vars: [VARIANT; 32] = std::array::from_fn(|_| VARIANT::default());
        let mut fetched = 0u32;
        let hr = unsafe { ev.Next(&mut vars, &mut fetched) };
        if hr.is_err() {
            return Err(format!("Falha ao enumerar regras do Firewall: {hr}"));
        }
        if fetched == 0 {
            break;
        }
        let count = (fetched as usize).min(vars.len());
        for var in &vars[..count] {
            let rule_opt: Option<INetFwRule> = IDispatch::try_from(var)
                .ok()
                .and_then(|d| d.cast::<INetFwRule>().ok())
                .or_else(|| IUnknown::try_from(var).ok().and_then(|u| u.cast::<INetFwRule>().ok()));
            if let Some(rule) = rule_opt {
                let grp = unsafe { rule.Grouping() }.map(|b| b.to_string()).unwrap_or_default();
                if grp == PRISMA_FW_GROUP {
                    let name = unsafe { rule.Name() }.map(|b| b.to_string()).unwrap_or_default();
                    let app_path = unsafe { rule.ApplicationName() }.map(|b| b.to_string()).unwrap_or_default();
                    let enabled = unsafe { rule.Enabled() }.map(|b| b == VARIANT_TRUE).unwrap_or(false);
                    out.push(PrismaFirewallRule { name, app_path, enabled });
                }
            }
        }
        if hr == S_FALSE {
            break;
        }
    }
    Ok(out)
}

type PolicyCache = (Instant, HashMap<String, String>, HashSet<String>);
static POLICY_CACHE: Mutex<Option<PolicyCache>> = Mutex::new(None);

/// Invalida o cache local de regras de Firewall e QoS (chamado após mutações ou atualização manual).
pub fn invalidate_policy_cache() {
    *POLICY_CACHE.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Lê regras de Firewall + QoS com cache de 20 s para evitar enumeração COM completa a cada 2 s.
pub fn cached_policy_sets(force_refresh: bool) -> (HashMap<String, String>, HashSet<String>) {
    let prev_fw = {
        let g = POLICY_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((ts, fw, qos)) = g.as_ref() {
            if !force_refresh && ts.elapsed() < Duration::from_secs(20) {
                return (fw.clone(), qos.clone());
            }
            Some(fw.clone())
        } else {
            None
        }
    };
    let qos = list_prisma_qos_apps();
    match try_list_prisma_firewall_blocked_paths() {
        Ok(fw) => {
            *POLICY_CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), fw.clone(), qos.clone()));
            (fw, qos)
        }
        Err(_) => (prev_fw.unwrap_or_default(), qos),
    }
}

fn try_list_prisma_firewall_blocked_paths() -> Result<HashMap<String, String>, String> {
    let _com = ComGuard::enter()?;
    let policy: INetFwPolicy2 = unsafe { CoCreateInstance(&NetFwPolicy2, None, CLSCTX_INPROC_SERVER) }
        .map_err(|e| format!("Falha ao abrir INetFwPolicy2: {e}"))?;
    let rules = unsafe { policy.Rules() }.map_err(|e| format!("Falha ao ler regras do Firewall: {e}"))?;
    let items = enumerate_prisma_fw_rules_in(&rules)?;
    let mut out = HashMap::new();
    for r in items {
        if r.enabled && !r.app_path.is_empty() {
            let norm = r.app_path.replace('/', "\\");
            out.entry(norm.to_ascii_lowercase()).or_insert(norm);
        }
    }
    Ok(out)
}

/// Bloqueia ou desbloqueia um executável no Firewall do Windows (Entrada + Saída) sob `"Prisma Firewall"`.
pub fn set_app_firewall_block(exe_path: &str, app_label: &str, block: bool) -> Result<(), String> {
    let norm = validate_firewall_target(exe_path)?;
    if block && !Path::new(&norm).is_file() {
        return Err("Executável não encontrado no disco para criar regra de Firewall.".to_string());
    }
    let _com = ComGuard::enter()?;
    let policy: INetFwPolicy2 = unsafe { CoCreateInstance(&NetFwPolicy2, None, CLSCTX_INPROC_SERVER) }
        .map_err(|e| format!("Falha ao abrir INetFwPolicy2: {e}"))?;
    let rules = unsafe { policy.Rules() }.map_err(|e| format!("Falha ao ler regras do Firewall: {e}"))?;

    let target_low = norm.to_ascii_lowercase();
    let existing = enumerate_prisma_fw_rules_in(&rules)?;
    let mut mutated = false;
    for r in existing {
        if r.app_path.replace('/', "\\").to_ascii_lowercase() == target_low && !r.name.is_empty() {
            let bname = BSTR::from(r.name.as_str());
            if let Err(e) = unsafe { rules.Remove(&bname) } {
                if mutated {
                    invalidate_policy_cache();
                }
                return Err(format!("Falha ao remover regra '{}' (requer Administrador): {e}", r.name));
            }
            mutated = true;
        }
    }

    if !block {
        invalidate_policy_cache();
        return Ok(());
    }

    let clean_label = if app_label.trim().is_empty() {
        crate::sys::procs::exe_name(&norm)
    } else {
        app_label.trim().to_string()
    };
    let hash = fnv1a_32(&target_low);
    let grp_bstr = BSTR::from(PRISMA_FW_GROUP);
    let app_bstr = BSTR::from(norm.as_str());
    let desc_bstr = BSTR::from("Bloqueio gerenciado pelo Prisma (100% reversível).");

    let mut added_names: Vec<BSTR> = Vec::with_capacity(2);
    for (dir, tag) in [(NET_FW_RULE_DIR_OUT, "OUT"), (NET_FW_RULE_DIR_IN, "IN")] {
        let rname = BSTR::from(format!("Prisma Firewall [{tag}] {clean_label} ({hash:08x})"));
        let res: Result<(), String> = (|| {
            let rule: INetFwRule = unsafe { CoCreateInstance(&NetFwRule, None, CLSCTX_INPROC_SERVER) }
                .map_err(|e| format!("Falha ao criar INetFwRule: {e}"))?;
            unsafe {
                rule.SetName(&rname).map_err(|e| e.to_string())?;
                rule.SetDescription(&desc_bstr).map_err(|e| e.to_string())?;
                rule.SetApplicationName(&app_bstr).map_err(|e| e.to_string())?;
                rule.SetProtocol(NET_FW_IP_PROTOCOL_ANY.0).map_err(|e| e.to_string())?;
                rule.SetDirection(dir).map_err(|e| e.to_string())?;
                rule.SetAction(NET_FW_ACTION_BLOCK).map_err(|e| e.to_string())?;
                rule.SetProfiles(NET_FW_PROFILE2_ALL.0).map_err(|e| e.to_string())?;
                rule.SetGrouping(&grp_bstr).map_err(|e| e.to_string())?;
                rule.SetEnabled(VARIANT_TRUE).map_err(|e| e.to_string())?;
                rules
                    .Add(&rule)
                    .map_err(|e| format!("Falha ao gravar regra no Firewall (requer Administrador): {e}"))?;
            }
            Ok(())
        })();
        if let Err(err) = res {
            for prev in &added_names {
                let _ = unsafe { rules.Remove(prev) };
            }
            if mutated || !added_names.is_empty() {
                invalidate_policy_cache();
            }
            return Err(err);
        }
        added_names.push(rname);
    }
    invalidate_policy_cache();
    Ok(())
}

/// Remove todas as regras criadas pelo Prisma (`Grouping == "Prisma Firewall"`).
pub fn clear_all_prisma_firewall_rules() -> Result<usize, String> {
    let _com = ComGuard::enter()?;
    let policy: INetFwPolicy2 = unsafe { CoCreateInstance(&NetFwPolicy2, None, CLSCTX_INPROC_SERVER) }
        .map_err(|e| format!("Falha ao abrir INetFwPolicy2: {e}"))?;
    let rules = unsafe { policy.Rules() }.map_err(|e| format!("Falha ao ler regras do Firewall: {e}"))?;
    let existing = enumerate_prisma_fw_rules_in(&rules)?;
    let mut removed = 0usize;
    for r in existing {
        if r.name.is_empty() {
            continue;
        }
        let bname = BSTR::from(r.name.as_str());
        if let Err(e) = unsafe { rules.Remove(&bname) } {
            if removed > 0 {
                invalidate_policy_cache();
            }
            return Err(format!("Falha ao remover '{}' (requer Administrador): {e}", r.name));
        }
        removed += 1;
    }
    invalidate_policy_cache();
    Ok(removed)
}

fn reg_write_sz(key: &str, name: &str, value: &str) -> bool {
    let bytes: Vec<u8> = value
        .encode_utf16()
        .chain(std::iter::once(0))
        .flat_map(u16::to_le_bytes)
        .collect();
    reg::write(Hive::Machine, key, name, REG_SZ.0, &bytes)
}

/// Lista nomes de executáveis (em minúsculas) com política QoS DSCP 46 ativa do Prisma.
pub fn list_prisma_qos_apps() -> HashSet<String> {
    let mut out = HashSet::new();
    for sub in reg::subkeys(Hive::Machine, QOS_POLICY_KEY) {
        if let Some(rest) = sub.strip_prefix(QOS_PREFIX) {
            let full = format!("{QOS_POLICY_KEY}\\{sub}");
            let app = reg::text(Hive::Machine, &full, "Application Name").unwrap_or_else(|| rest.to_string());
            if !app.is_empty() {
                out.insert(app.to_ascii_lowercase());
            }
        }
    }
    out
}

const PRISMA_NLA_MARKER: &str = "Prisma Created NLA";

fn cleanup_qos_nla_if_empty() {
    if !list_prisma_qos_apps().is_empty() {
        return;
    }
    if reg::text(Hive::Machine, TCPIP_QOS_KEY, PRISMA_NLA_MARKER).is_some() {
        let _ = reg::delete(Hive::Machine, TCPIP_QOS_KEY, "Do not use NLA");
        let _ = reg::delete(Hive::Machine, TCPIP_QOS_KEY, PRISMA_NLA_MARKER);
    }
}

/// Ativa ou remove prioridade de pacotes de jogo (`DSCP EF 46`) via Windows Policy QoS.
pub fn set_app_gaming_qos(exe_name: &str, enable: bool) -> Result<(), String> {
    let clean = validate_qos_target(exe_name)?;
    let low = clean.to_ascii_lowercase();
    let subkey = format!("{QOS_POLICY_KEY}\\{QOS_PREFIX}{low}");
    if !enable {
        if reg::delete_tree(Hive::Machine, &subkey) {
            cleanup_qos_nla_if_empty();
            invalidate_policy_cache();
            return Ok(());
        }
        return Err("Falha ao remover política QoS (requer Administrador).".to_string());
    }

    let pairs = [
        ("Version", "1.0"),
        ("Application Name", clean.as_str()),
        ("Protocol", "*"),
        ("Local Port", "*"),
        ("Local IP", "*"),
        ("Local IP Prefix Length", "*"),
        ("Remote Port", "*"),
        ("Remote IP", "*"),
        ("Remote IP Prefix Length", "*"),
        ("DSCP Value", "46"),
        ("Throttle Rate", "-1"),
    ];
    for (k, v) in pairs {
        if !reg_write_sz(&subkey, k, v) {
            let _ = reg::delete_tree(Hive::Machine, &subkey);
            return Err("Falha ao gravar política QoS no Registro (requer Administrador).".to_string());
        }
    }
    let had_nla = reg::read(Hive::Machine, TCPIP_QOS_KEY, "Do not use NLA").is_some();
    if !reg_write_sz(TCPIP_QOS_KEY, "Do not use NLA", "1") {
        let _ = reg::delete_tree(Hive::Machine, &subkey);
        return Err("Falha ao gravar política QoS no Registro (requer Administrador).".to_string());
    }
    if !had_nla {
        let _ = reg_write_sz(TCPIP_QOS_KEY, PRISMA_NLA_MARKER, "1");
    }
    invalidate_policy_cache();
    Ok(())
}

/// Remove todas as políticas QoS criadas pelo Prisma em `HKLM\...\Windows\QoS`.
pub fn clear_all_prisma_qos_policies() -> Result<usize, String> {
    let mut removed = 0usize;
    for sub in reg::subkeys(Hive::Machine, QOS_POLICY_KEY) {
        if sub.starts_with(QOS_PREFIX) {
            let full = format!("{QOS_POLICY_KEY}\\{sub}");
            if !reg::delete_tree(Hive::Machine, &full) {
                if removed > 0 {
                    invalidate_policy_cache();
                }
                return Err(format!("Falha ao remover política QoS '{sub}' (requer Administrador)."));
            }
            removed += 1;
        }
    }
    cleanup_qos_nla_if_empty();
    invalidate_policy_cache();
    Ok(removed)
}

// =========================================================================
// 5. Mapa de conexões ativas TCP/UDP por programa (sem precisar de Admin)
// =========================================================================

#[derive(Clone, Debug)]
pub struct AppNetEntry {
    pub exe_name: String,
    pub exe_path: String,
    pub pids: Vec<u32>,
    pub tcp_established: u32,
    pub tcp_listen: u32,
    pub udp_endpoints: u32,
    pub sample_remote: String,
    pub rx_bps: u64,
    pub tx_bps: u64,
    pub fw_blocked: bool,
    pub qos_active: bool,
    pub system_protected: bool,
}

static PID_INFO_CACHE: Mutex<Option<HashMap<u32, (Instant, String, String)>>> = Mutex::new(None);

fn toolhelp_names() -> HashMap<u32, String> {
    let mut map = HashMap::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return map };
        let mut e = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snap, &mut e).is_ok() {
            loop {
                let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
                let name = String::from_utf16_lossy(&e.szExeFile[..len]);
                map.insert(e.th32ProcessID, name);
                if Process32NextW(snap, &mut e).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    map
}

fn resolve_pid_cached(pid: u32, fallback_names: &mut Option<HashMap<u32, String>>) -> (String, String) {
    if pid == 0 {
        return ("Idle".to_string(), String::new());
    }
    if pid == 4 {
        return ("System".to_string(), String::new());
    }
    let now = Instant::now();
    {
        let mut g = PID_INFO_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        let map = g.get_or_insert_with(HashMap::new);
        if let Some((ts, name, path)) = map.get(&pid) {
            if now.saturating_duration_since(*ts) < Duration::from_secs(15) {
                return (name.clone(), path.clone());
            }
        }
        if map.len() > 512 {
            map.retain(|_, (ts, _, _)| now.saturating_duration_since(*ts) < Duration::from_secs(15));
        }
    }

    let resolved = if let Some(path) = crate::sys::procs::image_path(pid) {
        let name = crate::sys::procs::exe_name(&path);
        (name, path)
    } else {
        let names = fallback_names.get_or_insert_with(toolhelp_names);
        let name = names.get(&pid).cloned().unwrap_or_else(|| format!("PID {pid}"));
        (name, String::new())
    };

    let mut g = PID_INFO_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let map = g.get_or_insert_with(HashMap::new);
    map.insert(pid, (now, resolved.0.clone(), resolved.1.clone()));
    resolved
}

fn read_tcp_v4() -> Vec<(u32, u32, String)> {
    let mut out = Vec::new();
    let mut size = 16384u32;
    let mut buf = vec![0u64; (size as usize).div_ceil(8)];
    for _ in 0..3 {
        let r = unsafe {
            GetExtendedTcpTable(
                Some(buf.as_mut_ptr() as *mut _),
                &mut size,
                false,
                AF_INET.0 as u32,
                TCP_TABLE_OWNER_PID_ALL,
                0,
            )
        };
        if r == NO_ERROR.0 {
            let buf_bytes = buf.len() * 8;
            if buf_bytes < std::mem::size_of::<MIB_TCPTABLE_OWNER_PID>() {
                return out;
            }
            unsafe {
                let base = buf.as_ptr() as *const u8;
                let hdr_ptr = base as *const MIB_TCPTABLE_OWNER_PID;
                let num_entries = std::ptr::addr_of!((*hdr_ptr).dwNumEntries).read() as usize;
                let off = std::mem::offset_of!(MIB_TCPTABLE_OWNER_PID, table);
                let cap = buf_bytes.saturating_sub(off) / std::mem::size_of::<MIB_TCPROW_OWNER_PID>();
                let n = num_entries.min(cap);
                let rows = std::slice::from_raw_parts(base.add(off) as *const MIB_TCPROW_OWNER_PID, n);
                for row in rows {
                    let remote = if row.dwState == MIB_TCP_STATE_ESTAB.0 as u32 {
                        let ip = Ipv4Addr::from(row.dwRemoteAddr.to_ne_bytes());
                        let port = u16::from_be((row.dwRemotePort & 0xFFFF) as u16);
                        if !ip.is_unspecified() && port != 0 {
                            format!("{ip}:{port}")
                        } else {
                            String::new()
                        }
                    } else {
                        String::new()
                    };
                    out.push((row.dwOwningPid, row.dwState, remote));
                }
            }
            return out;
        }
        if r == ERROR_INSUFFICIENT_BUFFER.0 {
            buf.resize((size as usize + 1024).div_ceil(8), 0);
            size = (buf.len() * 8) as u32;
        } else {
            return out;
        }
    }
    out
}

fn read_tcp_v6() -> Vec<(u32, u32, String)> {
    let mut out = Vec::new();
    let mut size = 16384u32;
    let mut buf = vec![0u64; (size as usize).div_ceil(8)];
    for _ in 0..3 {
        let r = unsafe {
            GetExtendedTcpTable(
                Some(buf.as_mut_ptr() as *mut _),
                &mut size,
                false,
                AF_INET6.0 as u32,
                TCP_TABLE_OWNER_PID_ALL,
                0,
            )
        };
        if r == NO_ERROR.0 {
            let buf_bytes = buf.len() * 8;
            if buf_bytes < std::mem::size_of::<MIB_TCP6TABLE_OWNER_PID>() {
                return out;
            }
            unsafe {
                let base = buf.as_ptr() as *const u8;
                let hdr_ptr = base as *const MIB_TCP6TABLE_OWNER_PID;
                let num_entries = std::ptr::addr_of!((*hdr_ptr).dwNumEntries).read() as usize;
                let off = std::mem::offset_of!(MIB_TCP6TABLE_OWNER_PID, table);
                let cap = buf_bytes.saturating_sub(off) / std::mem::size_of::<MIB_TCP6ROW_OWNER_PID>();
                let n = num_entries.min(cap);
                let rows = std::slice::from_raw_parts(base.add(off) as *const MIB_TCP6ROW_OWNER_PID, n);
                for row in rows {
                    let remote = if row.dwState == MIB_TCP_STATE_ESTAB.0 as u32 {
                        let ip = Ipv6Addr::from(row.ucRemoteAddr);
                        let port = u16::from_be((row.dwRemotePort & 0xFFFF) as u16);
                        if !ip.is_unspecified() && port != 0 {
                            format!("[{ip}]:{port}")
                        } else {
                            String::new()
                        }
                    } else {
                        String::new()
                    };
                    out.push((row.dwOwningPid, row.dwState, remote));
                }
            }
            return out;
        }
        if r == ERROR_INSUFFICIENT_BUFFER.0 {
            buf.resize((size as usize + 1024).div_ceil(8), 0);
            size = (buf.len() * 8) as u32;
        } else {
            return out;
        }
    }
    out
}

fn read_udp_v4() -> Vec<u32> {
    let mut out = Vec::new();
    let mut size = 8192u32;
    let mut buf = vec![0u64; (size as usize).div_ceil(8)];
    for _ in 0..3 {
        let r = unsafe {
            GetExtendedUdpTable(
                Some(buf.as_mut_ptr() as *mut _),
                &mut size,
                false,
                AF_INET.0 as u32,
                UDP_TABLE_OWNER_PID,
                0,
            )
        };
        if r == NO_ERROR.0 {
            let buf_bytes = buf.len() * 8;
            if buf_bytes < std::mem::size_of::<MIB_UDPTABLE_OWNER_PID>() {
                return out;
            }
            unsafe {
                let base = buf.as_ptr() as *const u8;
                let hdr_ptr = base as *const MIB_UDPTABLE_OWNER_PID;
                let num_entries = std::ptr::addr_of!((*hdr_ptr).dwNumEntries).read() as usize;
                let off = std::mem::offset_of!(MIB_UDPTABLE_OWNER_PID, table);
                let cap = buf_bytes.saturating_sub(off) / std::mem::size_of::<MIB_UDPROW_OWNER_PID>();
                let n = num_entries.min(cap);
                let rows = std::slice::from_raw_parts(base.add(off) as *const MIB_UDPROW_OWNER_PID, n);
                out.extend(rows.iter().map(|row| row.dwOwningPid));
            }
            return out;
        }
        if r == ERROR_INSUFFICIENT_BUFFER.0 {
            buf.resize((size as usize + 1024).div_ceil(8), 0);
            size = (buf.len() * 8) as u32;
        } else {
            return out;
        }
    }
    out
}

fn read_udp_v6() -> Vec<u32> {
    let mut out = Vec::new();
    let mut size = 8192u32;
    let mut buf = vec![0u64; (size as usize).div_ceil(8)];
    for _ in 0..3 {
        let r = unsafe {
            GetExtendedUdpTable(
                Some(buf.as_mut_ptr() as *mut _),
                &mut size,
                false,
                AF_INET6.0 as u32,
                UDP_TABLE_OWNER_PID,
                0,
            )
        };
        if r == NO_ERROR.0 {
            let buf_bytes = buf.len() * 8;
            if buf_bytes < std::mem::size_of::<MIB_UDP6TABLE_OWNER_PID>() {
                return out;
            }
            unsafe {
                let base = buf.as_ptr() as *const u8;
                let hdr_ptr = base as *const MIB_UDP6TABLE_OWNER_PID;
                let num_entries = std::ptr::addr_of!((*hdr_ptr).dwNumEntries).read() as usize;
                let off = std::mem::offset_of!(MIB_UDP6TABLE_OWNER_PID, table);
                let cap = buf_bytes.saturating_sub(off) / std::mem::size_of::<MIB_UDP6ROW_OWNER_PID>();
                let n = num_entries.min(cap);
                let rows = std::slice::from_raw_parts(base.add(off) as *const MIB_UDP6ROW_OWNER_PID, n);
                out.extend(rows.iter().map(|row| row.dwOwningPid));
            }
            return out;
        }
        if r == ERROR_INSUFFICIENT_BUFFER.0 {
            buf.resize((size as usize + 1024).div_ceil(8), 0);
            size = (buf.len() * 8) as u32;
        } else {
            return out;
        }
    }
    out
}

/// Coleta mapa agregado de conexões TCP/UDP por executável, cruzando taxas Rx/Tx do ETW,
/// estado no Firewall do Windows e políticas QoS DSCP 46 do Prisma (incluindo apps com regras
/// ativas do Prisma mesmo quando momentaneamente sem sockets abertos, para reversão em 1 clique).
pub fn snapshot_active_connections(
    fw_blocked: &HashMap<String, String>,
    qos_apps: &HashSet<String>,
) -> Vec<AppNetEntry> {
    let etw_rates = crate::sys::etw::latest_net_rates();
    let mut fallback_names = None;
    let mut by_app: HashMap<String, AppNetEntry> = HashMap::new();

    fn touch<'a>(
        by_app: &'a mut HashMap<String, AppNetEntry>,
        pid: u32,
        fallback_names: &mut Option<HashMap<u32, String>>,
        etw_rates: &HashMap<u32, (u64, u64)>,
        fw_blocked: &HashMap<String, String>,
        qos_apps: &HashSet<String>,
    ) -> &'a mut AppNetEntry {
        let (exe_name, exe_path) = resolve_pid_cached(pid, fallback_names);
        let key = if !exe_path.is_empty() {
            exe_path.replace('/', "\\").to_ascii_lowercase()
        } else {
            exe_name.to_ascii_lowercase()
        };
        let e = by_app.entry(key.clone()).or_insert_with(|| {
            let low_exe = exe_name.to_ascii_lowercase();
            let blocked = !exe_path.is_empty() && fw_blocked.contains_key(&key);
            let qos = qos_apps.contains(&low_exe);
            let system_protected = is_protected_net_exe(&exe_name);
            AppNetEntry {
                exe_name,
                exe_path,
                pids: Vec::new(),
                tcp_established: 0,
                tcp_listen: 0,
                udp_endpoints: 0,
                sample_remote: String::new(),
                rx_bps: 0,
                tx_bps: 0,
                fw_blocked: blocked,
                qos_active: qos,
                system_protected,
            }
        });
        if !e.pids.contains(&pid) {
            e.pids.push(pid);
            if let Some(&(rx, tx)) = etw_rates.get(&pid) {
                e.rx_bps = e.rx_bps.saturating_add(rx);
                e.tx_bps = e.tx_bps.saturating_add(tx);
            }
        }
        e
    }

    for (pid, state, remote) in read_tcp_v4().into_iter().chain(read_tcp_v6()) {
        let e = touch(&mut by_app, pid, &mut fallback_names, &etw_rates, fw_blocked, qos_apps);
        if state == MIB_TCP_STATE_ESTAB.0 as u32 {
            e.tcp_established += 1;
            if e.sample_remote.is_empty() && !remote.is_empty() {
                e.sample_remote = remote;
            }
        } else if state == MIB_TCP_STATE_LISTEN.0 as u32 {
            e.tcp_listen += 1;
        }
    }
    for pid in read_udp_v4().into_iter().chain(read_udp_v6()) {
        let e = touch(&mut by_app, pid, &mut fallback_names, &etw_rates, fw_blocked, qos_apps);
        e.udp_endpoints += 1;
    }
    for &pid in etw_rates.keys() {
        let _ = touch(&mut by_app, pid, &mut fallback_names, &etw_rates, fw_blocked, qos_apps);
    }

    // Garante que apps bloqueados no Firewall ou com QoS ativo continuem visíveis para desbloqueio em 1 clique.
    for (low_path, orig_path) in fw_blocked {
        if !by_app.contains_key(low_path) {
            let exe_name = crate::sys::procs::exe_name(orig_path);
            let low_exe = exe_name.to_ascii_lowercase();
            let system_protected = is_protected_net_exe(&exe_name);
            by_app.insert(
                low_path.clone(),
                AppNetEntry {
                    exe_name,
                    exe_path: orig_path.clone(),
                    pids: Vec::new(),
                    tcp_established: 0,
                    tcp_listen: 0,
                    udp_endpoints: 0,
                    sample_remote: String::new(),
                    rx_bps: 0,
                    tx_bps: 0,
                    fw_blocked: true,
                    qos_active: qos_apps.contains(&low_exe),
                    system_protected,
                },
            );
        }
    }
    let seen_exes: HashSet<String> = by_app.values().map(|e| e.exe_name.to_ascii_lowercase()).collect();
    for qos_exe in qos_apps {
        if !seen_exes.contains(qos_exe) {
            let system_protected = is_protected_net_exe(qos_exe);
            by_app.insert(
                format!("qos:{qos_exe}"),
                AppNetEntry {
                    exe_name: qos_exe.clone(),
                    exe_path: String::new(),
                    pids: Vec::new(),
                    tcp_established: 0,
                    tcp_listen: 0,
                    udp_endpoints: 0,
                    sample_remote: String::new(),
                    rx_bps: 0,
                    tx_bps: 0,
                    fw_blocked: false,
                    qos_active: true,
                    system_protected,
                },
            );
        }
    }

    let mut list: Vec<AppNetEntry> = by_app.into_values().collect();
    list.sort_by(|a, b| {
        (b.rx_bps + b.tx_bps)
            .cmp(&(a.rx_bps + a.tx_bps))
            .then_with(|| b.tcp_established.cmp(&a.tcp_established))
            .then_with(|| b.udp_endpoints.cmp(&a.udp_endpoints))
            .then_with(|| b.tcp_listen.cmp(&a.tcp_listen))
            .then_with(|| (b.fw_blocked || b.qos_active).cmp(&(a.fw_blocked || a.qos_active)))
            .then_with(|| a.exe_name.to_ascii_lowercase().cmp(&b.exe_name.to_ascii_lowercase()))
    });
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dns_query_encoding_and_response_validation_handle_edge_cases() {
        let q = encode_dns_query(0x1A2B, "cloudflare.com").expect("valid query");
        assert_eq!(&q[0..2], &[0x1A, 0x2B]);
        assert_eq!(&q[2..4], &[0x01, 0x00]); // RD=1
        assert_eq!(&q[4..6], &[0x00, 0x01]); // QDCOUNT=1
        assert_eq!(q[12], 10);
        assert_eq!(&q[13..23], b"cloudflare");
        assert_eq!(q[23], 3);
        assert_eq!(&q[24..27], b"com");
        assert_eq!(q[27], 0);
        assert_eq!(&q[28..32], &[0x00, 0x01, 0x00, 0x01]);

        // Rejeita domínio vazio, rótulo vazio e rótulo > 63 bytes.
        assert!(encode_dns_query(1, "").is_err());
        assert!(encode_dns_query(1, "bad..domain").is_err());
        let long_label = format!("{}.com", "a".repeat(64));
        assert!(encode_dns_query(1, &long_label).is_err());

        // Resposta válida com QR=1, RCODE=0, QDCOUNT=1, ANCOUNT=2.
        let mut resp = q.clone();
        resp[2] = 0x81; // QR=1, RD=1
        resp[3] = 0x80; // RA=1, RCODE=0
        resp[7] = 0x02; // ANCOUNT=2
        assert_eq!(validate_dns_response(&resp, 0x1A2B), Ok(2));

        // Rejeita TXID incorreto.
        assert!(validate_dns_response(&resp, 0x9999).is_err());

        // Rejeita NXDOMAIN (RCODE=3) e SERVFAIL (RCODE=2).
        let mut nx = resp.clone();
        nx[3] = 0x83;
        assert!(validate_dns_response(&nx, 0x1A2B).is_err());

        // Rejeita pacote de consulta (QR=0) e pacote truncado (<12 bytes).
        assert!(validate_dns_response(&q, 0x1A2B).is_err());
        assert!(validate_dns_response(&resp[..11], 0x1A2B).is_err());

        // Valida ponteiro de compressão e rejeita ciclo/OOB.
        let compressed = [
            0x1A, 0x2B, 0x81, 0x80, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00,
            0x03, b'w', b'w', b'w', 0x00, 0x00, 0x01, 0x00, 0x01,
        ];
        assert_eq!(validate_dns_response(&compressed, 0x1A2B), Ok(1));
        let self_loop = [
            0x1A, 0x2B, 0x81, 0x80, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0xC0, 0x0C, 0x00, 0x01, 0x00, 0x01,
        ];
        assert!(validate_dns_response(&self_loop, 0x1A2B).is_err());
    }

    #[test]
    fn line_classifier_and_jitter_distinguish_stable_wifi_isp_and_bufferbloat() {
        let gw_ok = compute_probe_stats(&[Some(0.8), Some(0.9), Some(0.8), Some(1.0), Some(0.9)]);
        assert!((gw_ok.jitter_ms - 0.125).abs() < 0.01);
        assert_eq!(gw_ok.loss_pct, 0.0);

        let inet_ok = compute_probe_stats(&[Some(12.0), Some(13.0), Some(12.5), Some(12.8)]);
        assert_eq!(classify_line(&gw_ok, &inet_ok, 10.0, 5.0).kind, LineVerdictKind::Stable);

        // Bufferbloat: carga > 60% ou > 25 Mbps com RTT > 3x mínimo base.
        let inet_bloat = compute_probe_stats(&[Some(12.0), Some(13.0), Some(14.0), Some(65.0)]);
        assert_eq!(classify_line(&gw_ok, &inet_bloat, 72.0, 80.0).kind, LineVerdictKind::Bufferbloat);

        // Instabilidade local / Wi-Fi: gateway e internet oscilam juntos.
        let gw_bad = compute_probe_stats(&[Some(2.0), Some(38.0), None, Some(45.0), Some(3.0)]);
        let inet_bad = compute_probe_stats(&[Some(15.0), Some(62.0), None, Some(74.0), Some(16.0)]);
        assert_eq!(classify_line(&gw_bad, &inet_bad, 15.0, 2.0).kind, LineVerdictKind::LocalWifi);

        // Rota da operadora: gateway < 3 ms sólido enquanto internet perde pacotes/oscila.
        let inet_isp = compute_probe_stats(&[Some(14.0), Some(95.0), None, Some(18.0), Some(82.0)]);
        assert_eq!(classify_line(&gw_ok, &inet_isp, 12.0, 4.0).kind, LineVerdictKind::IspRoute);
    }

    #[test]
    fn firewall_and_qos_guards_reject_system_prisma_and_relative_paths() {
        assert!(validate_firewall_target("").is_err());
        assert!(validate_firewall_target("relative\\game.exe").is_err());
        assert!(validate_firewall_target("C:\\Games\\..\\Windows\\game.exe").is_err());
        assert!(validate_firewall_target("C:\\Games\\readme.txt").is_err());
        assert!(validate_firewall_target("C:\\Windows\\System32\\svchost.exe").is_err());
        assert!(validate_firewall_target("C:\\Apps\\Prisma\\prisma.exe").is_err());
        assert!(validate_firewall_target("C:\\Windows\\explorer.exe").is_err());
        assert_eq!(
            validate_firewall_target("C:/Games/App/game.exe").unwrap(),
            "C:\\Games\\App\\game.exe"
        );

        assert!(validate_qos_target("").is_err());
        assert!(validate_qos_target("svchost.exe").is_err());
        assert!(validate_qos_target("prisma.exe").is_err());
        assert!(validate_qos_target("..\\game.exe").is_err());
        assert!(validate_qos_target("game.dll").is_err());
        assert_eq!(validate_qos_target("Valorant-Win64-Shipping.exe").unwrap(), "Valorant-Win64-Shipping.exe");
    }

    #[test]
    fn fec0_filter_and_ring_buffer_bounds() {
        let fec0: Ipv6Addr = "fec0:0:0:ffff::1".parse().unwrap();
        let cf6: Ipv6Addr = "2606:4700:4700::1111".parse().unwrap();
        assert!(is_windows_fec0_dns(fec0));
        assert!(!is_windows_fec0_dns(cf6));

        let mut ring = Vec::with_capacity(60);
        for i in 0..75 {
            push_ring(&mut ring, i as f32);
        }
        assert_eq!(ring.len(), 60);
        assert_eq!(ring[0], 15.0);
        assert_eq!(ring[59], 74.0);
    }
}

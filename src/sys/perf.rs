//! Leituras extras da página Desempenho: cada engine da GPU, VRAM compartilhada, clock de cada
//! thread, listas da RAM, SMBIOS 3.x e otimizador de RAM/Standby em 2 níveis.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Performance::*;
use windows::Win32::System::ProcessStatus::{GetPerformanceInfo, K32EmptyWorkingSet, PERFORMANCE_INFORMATION};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

/// Engines na ordem da página: 3D, Copy, Video Encode, Video Decode, Compute.
pub const ENGINES: usize = 5;

pub const STANDBY_GUARD_MIN_STANDBY_MB: u64 = 3072;
pub const STANDBY_GUARD_MAX_HARD_FAULTS: f32 = 80.0;
pub const STANDBY_GUARD_COOLDOWN_SECS: u64 = 60;
pub const STANDBY_GUARD_CHECK_SECS: u64 = 15;

#[link(name = "ntdll")]
extern "system" {
    fn NtQuerySystemInformation(class: u32, info: *mut c_void, len: u32, ret: *mut u32) -> i32;
    fn NtSetSystemInformation(class: u32, info: *mut c_void, len: u32) -> i32;
}

#[derive(Clone, Default)]
pub struct Reading {
    /// Uso de cada tipo de engine (a engine mais cheia daquele tipo), em %.
    pub eng: [f32; ENGINES],
    /// A engine mais cheia de qualquer tipo (o "Video Codec" da AMD também), como no Gerenciador de Tarefas.
    pub busiest: f32,
    /// Por processo: uso de cada tipo de engine, somando as engines físicas daquele tipo, em %.
    pub pid_eng: HashMap<u32, [f32; ENGINES]>,
    pub pid_shared: HashMap<u32, u64>,
    /// Memória compartilhada da GPU em uso (sai da RAM).
    pub shared: u64,
    /// Clock efetivo de cada thread, em % do clock base.
    pub thread_perf: Vec<f32>,
    pub modified: u64,
    pub standby: u64,
    pub free: u64,
    /// Hard page faults por segundo (`\Memory\Page Reads/sec`).
    pub hard_faults_sec: f32,
    /// True quando `Free & Zero Page List Bytes` e `Page Reads/sec` foram lidos com sucesso neste tick.
    pub(super) ram_lists_ok: bool,
    /// Uso atual do arquivo de paginação em % (`\Paging File(_Total)\% Usage`).
    pub pagefile_pct: f32,
    /// Telemetria do kernel coletada 1× por tick via `GetPerformanceInfo` (off-UI).
    pub commit_used: u64,
    pub commit_limit: u64,
    pub system_cache: u64,
    pub paged_pool: u64,
    pub nonpaged_pool: u64,
    pub process_count: u32,
    pub thread_count: u32,
    #[allow(dead_code)]
    pub handle_count: u32,
}

pub struct Counters {
    query: PDH_HQUERY,
    engine: PDH_HCOUNTER,
    pid_shared: PDH_HCOUNTER,
    shared: PDH_HCOUNTER,
    thread: PDH_HCOUNTER,
    modified: PDH_HCOUNTER,
    standby: [PDH_HCOUNTER; 3],
    free: PDH_HCOUNTER,
    hard_faults: PDH_HCOUNTER,
    pagefile: PDH_HCOUNTER,
    buf: Vec<u64>,
    eng_arena: Vec<u16>,
    eng_entries: Vec<(u64, u32, u32, Option<usize>, f32)>,
    threads_scratch: Vec<((u32, u32), f32)>,
}

/// Sonda leve de listas da RAM e hard faults para o Guardião automático quando a aba Desempenho está fechada.
pub(super) struct StandbyProbe {
    query: PDH_HQUERY,
    standby: [PDH_HCOUNTER; 3],
    free: PDH_HCOUNTER,
    hard_faults: PDH_HCOUNTER,
}

impl StandbyProbe {
    pub(super) fn new() -> Option<Self> {
        unsafe {
            let mut query = PDH_HQUERY::default();
            if PdhOpenQueryW(None, 0, &mut query) != 0 {
                return None;
            }
            let p = Self {
                query,
                standby: [
                    add(query, w!("\\Memory\\Standby Cache Reserve Bytes")),
                    add(query, w!("\\Memory\\Standby Cache Normal Priority Bytes")),
                    add(query, w!("\\Memory\\Standby Cache Core Bytes")),
                ],
                free: add(query, w!("\\Memory\\Free & Zero Page List Bytes")),
                hard_faults: add(query, w!("\\Memory\\Page Reads/sec")),
            };
            if p.free == PDH_HCOUNTER::default()
                || p.hard_faults == PDH_HCOUNTER::default()
                || p.standby.iter().all(|&c| c == PDH_HCOUNTER::default())
            {
                PdhCloseQuery(query);
                return None;
            }
            PdhCollectQueryData(query);
            Some(p)
        }
    }

    /// Retorna `Some((free_and_zero_bytes, standby_bytes, hard_faults_sec))` somente quando a coleta e os contadores críticos respondem sem erro.
    pub(super) fn read(&mut self) -> Option<(u64, u64, f32)> {
        if unsafe { PdhCollectQueryData(self.query) } != 0 {
            return None;
        }
        let free = try_value(self.free)?.max(0.0) as u64;
        let faults = try_value(self.hard_faults)?.max(0.0) as f32;
        let mut standby = 0u64;
        let mut any_standby = false;
        for &c in &self.standby {
            if let Some(v) = try_value(c) {
                standby = standby.saturating_add(v.max(0.0) as u64);
                any_standby = true;
            }
        }
        if !any_standby {
            return None;
        }
        Some((free, standby, faults))
    }
}

impl Drop for StandbyProbe {
    fn drop(&mut self) {
        unsafe {
            PdhCloseQuery(self.query);
        }
    }
}

fn add(query: PDH_HQUERY, path: PCWSTR) -> PDH_HCOUNTER {
    let mut c = PDH_HCOUNTER::default();
    unsafe { PdhAddEnglishCounterW(query, path, 0, &mut c) };
    c
}

fn try_value(c: PDH_HCOUNTER) -> Option<f64> {
    if c == PDH_HCOUNTER::default() {
        return None;
    }
    let mut v = PDH_FMT_COUNTERVALUE::default();
    if unsafe { PdhGetFormattedCounterValue(c, PDH_FMT_DOUBLE, None, &mut v) } == 0 {
        let d = unsafe { v.Anonymous.doubleValue };
        if d.is_finite() { Some(d) } else { None }
    } else {
        None
    }
}

fn value(c: PDH_HCOUNTER) -> f64 {
    try_value(c).unwrap_or(0.0)
}

fn value_u64(c: PDH_HCOUNTER) -> u64 {
    value(c).max(0.0) as u64
}

/// Preenche campos de `GetPerformanceInfo` em `Reading` (1 syscall por tick fora da UI).
fn fill_perf_info(r: &mut Reading) {
    let mut pi = PERFORMANCE_INFORMATION {
        cb: std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32,
        ..Default::default()
    };
    if unsafe { GetPerformanceInfo(&mut pi, pi.cb) }.is_ok() {
        let page = pi.PageSize as u64;
        r.commit_used = (pi.CommitTotal as u64).saturating_mul(page);
        r.commit_limit = (pi.CommitLimit as u64).saturating_mul(page);
        r.system_cache = (pi.SystemCache as u64).saturating_mul(page);
        r.paged_pool = (pi.KernelPaged as u64).saturating_mul(page);
        r.nonpaged_pool = (pi.KernelNonpaged as u64).saturating_mul(page);
        r.process_count = pi.ProcessCount;
        r.thread_count = pi.ThreadCount;
        r.handle_count = pi.HandleCount;
    }
}

/// Leitura pontual de `GetPerformanceInfo` para fallback do 1º quadro da UI antes do 1º tick.
pub fn sample_perf_info() -> Reading {
    let mut r = Reading::default();
    fill_perf_info(&mut r);
    r
}

fn eq_ascii_u16(s: &[u16], ascii: &[u8]) -> bool {
    s.len() == ascii.len() && s.iter().zip(ascii).all(|(&w, &b)| w == b as u16)
}

fn starts_with_ascii_u16(s: &[u16], ascii: &[u8]) -> bool {
    s.len() >= ascii.len() && s.iter().zip(ascii).all(|(&w, &b)| w == b as u16)
}

fn parse_u32_u16(s: &[u16]) -> Option<u32> {
    if s.is_empty() {
        return None;
    }
    let mut acc = 0u32;
    for &w in s {
        if w < b'0' as u16 || w > b'9' as u16 {
            return None;
        }
        acc = acc.checked_mul(10)?.checked_add((w - b'0' as u16) as u32)?;
    }
    Some(acc)
}

fn hash_u16(s: &[u16]) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    for &w in s {
        h ^= w as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Subslice após `_luid_` de uma instância UTF-16 do `\GPU Engine(*)`.
pub(super) fn luid_engine_key_u16(name: &[u16]) -> Option<&[u16]> {
    const NEEDLE: [u16; 6] = [b'_' as u16, b'l' as u16, b'u' as u16, b'i' as u16, b'd' as u16, b'_' as u16];
    let pos = name.windows(NEEDLE.len()).position(|w| w == NEEDLE)?;
    Some(&name[pos + NEEDLE.len()..])
}

/// Tipo de engine de uma instância UTF-16 `pid_1_luid_0x0_0x1_phys_0_eng_3_engtype_VideoDecode`.
pub(super) fn engine_kind_u16(name: &[u16]) -> Option<usize> {
    const NEEDLE: [u16; 9] = [
        b'_' as u16, b'e' as u16, b'n' as u16, b'g' as u16, b't' as u16, b'y' as u16, b'p' as u16, b'e' as u16, b'_' as u16,
    ];
    let pos = name.windows(NEEDLE.len()).rposition(|w| w == NEEDLE)?;
    let tail = &name[pos + NEEDLE.len()..];
    if eq_ascii_u16(tail, b"3D") {
        Some(0)
    } else if eq_ascii_u16(tail, b"Copy") {
        Some(1)
    } else if eq_ascii_u16(tail, b"VideoEncode") {
        Some(2)
    } else if eq_ascii_u16(tail, b"VideoDecode") {
        Some(3)
    } else if starts_with_ascii_u16(tail, b"Compute") || eq_ascii_u16(tail, b"Cuda") {
        Some(4)
    } else {
        None
    }
}

/// Posição de uma thread da instância UTF-16 "grupo,número" do `Processor Information`.
pub(super) fn thread_of_u16(name: &[u16]) -> Option<(u32, u32)> {
    let comma = name.iter().position(|&w| w == b',' as u16)?;
    let g = parse_u32_u16(&name[..comma])?;
    let n = parse_u32_u16(&name[comma + 1..])?;
    Some((g, n))
}

/// Tipo de engine de uma instância `pid_1_luid_0x0_0x1_phys_0_eng_3_engtype_VideoDecode`.
#[cfg_attr(not(test), allow(dead_code))]
fn engine_kind(name: &str) -> Option<usize> {
    Some(match name.rsplit_once("_engtype_")?.1 {
        "3D" => 0,
        "Copy" => 1,
        "VideoEncode" => 2,
        "VideoDecode" => 3,
        t if t.starts_with("Compute") || t == "Cuda" => 4,
        _ => return None,
    })
}

/// Soma as instâncias de `\GPU Engine(*)`: cada engine física com todos os processos (o tipo mostra a
/// mais cheia, como o Gerenciador de Tarefas) e cada processo por tipo.
// shortcut: junta as engines de todas as placas (iGPU incluída); separar por LUID se alguém tiver duas.
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn engines(items: &[(String, f64)]) -> Reading {
    let mut r = Reading::default();
    let mut by_engine: HashMap<&str, (Option<usize>, f32)> = HashMap::new();
    for (name, v) in items {
        let Some((_, engine)) = name.split_once("_luid_") else { continue };
        let kind = engine_kind(engine);
        by_engine.entry(engine).or_insert((kind, 0.0)).1 += *v as f32;
        if let (Some(k), Some(pid)) = (kind, super::monitor::instance_pid(name)) {
            r.pid_eng.entry(pid).or_default()[k] += *v as f32;
        }
    }
    for (kind, v) in by_engine.into_values() {
        let v = v.min(100.0);
        r.busiest = r.busiest.max(v);
        if let Some(k) = kind {
            r.eng[k] = r.eng[k].max(v);
        }
    }
    r
}

/// Posição de uma thread da instância "grupo,número" do `Processor Information`; os totais ficam de fora.
#[cfg(test)]
fn thread_of(name: &str) -> Option<(u32, u32)> {
    let (g, n) = name.split_once(',')?;
    Some((g.parse().ok()?, n.parse().ok()?))
}

impl Counters {
    pub fn new() -> Option<Self> {
        unsafe {
            let mut query = PDH_HQUERY::default();
            if PdhOpenQueryW(None, 0, &mut query) != 0 {
                return None;
            }
            let c = Self {
                query,
                engine: add(query, w!("\\GPU Engine(*)\\Utilization Percentage")),
                pid_shared: add(query, w!("\\GPU Process Memory(*)\\Shared Usage")),
                shared: add(query, w!("\\GPU Adapter Memory(*)\\Shared Usage")),
                thread: add(query, w!("\\Processor Information(*)\\% Processor Performance")),
                modified: add(query, w!("\\Memory\\Modified Page List Bytes")),
                standby: [
                    add(query, w!("\\Memory\\Standby Cache Reserve Bytes")),
                    add(query, w!("\\Memory\\Standby Cache Normal Priority Bytes")),
                    add(query, w!("\\Memory\\Standby Cache Core Bytes")),
                ],
                free: add(query, w!("\\Memory\\Free & Zero Page List Bytes")),
                hard_faults: add(query, w!("\\Memory\\Page Reads/sec")),
                pagefile: add(query, w!("\\Paging File(_Total)\\% Usage")),
                buf: Vec::new(),
                eng_arena: Vec::with_capacity(1024),
                eng_entries: Vec::with_capacity(32),
                threads_scratch: Vec::with_capacity(64),
            };
            PdhCollectQueryData(query);
            Some(c)
        }
    }

    /// False quando o Windows não tem o contador de engines da GPU (máquina virtual, driver antigo).
    pub fn has_gpu(&self) -> bool {
        self.engine != PDH_HCOUNTER::default()
    }

    pub fn read(&mut self) -> Reading {
        let collect_ok = unsafe { PdhCollectQueryData(self.query) } == 0;
        let mut r = Reading::default();

        self.eng_arena.clear();
        self.eng_entries.clear();
        let eng_arena = &mut self.eng_arena;
        let eng_entries = &mut self.eng_entries;
        super::monitor::for_each_counter_item(self.engine, &mut self.buf, |wide, v| {
            let Some(key) = luid_engine_key_u16(wide) else { return };
            let kind = engine_kind_u16(key);
            let h = hash_u16(key);
            let vf = if v.is_finite() { (v as f32).max(0.0) } else { 0.0 };
            if let Some(entry) = eng_entries.iter_mut().find(|e| {
                e.0 == h && {
                    let s = e.1 as usize;
                    let len = e.2 as usize;
                    &eng_arena[s..s + len] == key
                }
            }) {
                entry.4 += vf;
            } else {
                let start = eng_arena.len() as u32;
                let len = key.len() as u32;
                eng_arena.extend_from_slice(key);
                eng_entries.push((h, start, len, kind, vf));
            }
            if let Some(k) = kind {
                if let Some(pid) = super::monitor::instance_pid_u16(wide) {
                    r.pid_eng.entry(pid).or_default()[k] += vf;
                }
            }
        });
        for &(_, _, _, kind, v) in self.eng_entries.iter() {
            let v = v.clamp(0.0, 100.0);
            r.busiest = r.busiest.max(v);
            if let Some(k) = kind {
                r.eng[k] = r.eng[k].max(v);
            }
        }

        super::monitor::for_each_counter_item(self.pid_shared, &mut self.buf, |wide, v| {
            if v.is_finite() && v > 0.0 {
                if let Some(pid) = super::monitor::instance_pid_u16(wide) {
                    let e = r.pid_shared.entry(pid).or_default();
                    *e = e.saturating_add(v as u64);
                }
            }
        });
        super::monitor::for_each_counter_item(self.shared, &mut self.buf, |_wide, v| {
            if v.is_finite() && v > 0.0 {
                r.shared = r.shared.max(v as u64);
            }
        });

        self.threads_scratch.clear();
        let threads_scratch = &mut self.threads_scratch;
        super::monitor::for_each_counter_item(self.thread, &mut self.buf, |wide, v| {
            if let Some(k) = thread_of_u16(wide) {
                let vf = if v.is_finite() { (v as f32).max(0.0) } else { 0.0 };
                threads_scratch.push((k, vf));
            }
        });
        self.threads_scratch.sort_by_key(|t| t.0);
        r.thread_perf = self.threads_scratch.iter().map(|t| t.1).collect();

        r.modified = value_u64(self.modified);
        let mut standby = 0u64;
        let mut any_standby = false;
        for &c in &self.standby {
            if let Some(v) = try_value(c) {
                standby = standby.saturating_add(v.max(0.0) as u64);
                any_standby = true;
            }
        }
        r.standby = standby;
        let free_opt = try_value(self.free);
        let faults_opt = try_value(self.hard_faults);
        r.free = free_opt.map_or(0, |v| v.max(0.0) as u64);
        r.hard_faults_sec = faults_opt.map_or(0.0, |v| v.max(0.0) as f32);
        r.ram_lists_ok = collect_ok && free_opt.is_some() && faults_opt.is_some() && any_standby;
        r.pagefile_pct = value(self.pagefile).clamp(0.0, 100.0) as f32;
        fill_perf_info(&mut r);
        r
    }
}

impl Drop for Counters {
    fn drop(&mut self) {
        unsafe {
            PdhCloseQuery(self.query);
        }
    }
}

/// A placa principal, para o orçamento de VRAM.
// shortcut: usa a primeira placa do DXGI (a da tela principal); ler a mesma da NVML se alguém tiver duas.
pub struct Adapter(windows::Win32::Graphics::Dxgi::IDXGIAdapter3);

impl Adapter {
    pub fn main() -> Option<Self> {
        use windows::Win32::Graphics::Dxgi::*;
        unsafe { CreateDXGIFactory1::<IDXGIFactory1>().ok()?.EnumAdapters1(0).ok()?.cast().ok().map(Self) }
    }

    /// Quanto da VRAM dedicada o Windows deixa um programa usar agora; muda com a pressão na placa.
    pub fn budget(&self) -> u64 {
        use windows::Win32::Graphics::Dxgi::*;
        let mut i = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        unsafe { self.0.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut i) }.map_or(0, |_| i.Budget)
    }
}

/// Pentes de memória pela tabela SMBIOS: tipo (DDR4, DDR5), velocidade em MT/s, slots ocupados e total.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Ram {
    pub kind: &'static str,
    pub speed: u32,
    pub used: u32,
    pub slots: u32,
}

/// Informações extras SMBIOS 3.x: capacidade total somada (MiB) e formato do módulo (DIMM, SODIMM...).
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct RamExtra {
    pub total_mb: u64,
    pub form_factor: &'static str,
}

fn smbios_cached() -> (Ram, RamExtra) {
    static CACHE: OnceLock<(Ram, RamExtra)> = OnceLock::new();
    *CACHE.get_or_init(|| {
        use windows::Win32::System::SystemInformation::*;
        let rsmb = FIRMWARE_TABLE_PROVIDER(u32::from_be_bytes(*b"RSMB"));
        let n = unsafe { GetSystemFirmwareTable(rsmb, 0, None) } as usize;
        let mut buf = vec![0u8; n];
        if n == 0 || unsafe { GetSystemFirmwareTable(rsmb, 0, Some(&mut buf)) } as usize != n || n < 8 {
            return (Ram::default(), RamExtra::default());
        }
        parse_smbios_full(&buf[8..])
    })
}

pub fn ram() -> Ram {
    smbios_cached().0
}

pub fn ram_extra() -> RamExtra {
    smbios_cached().1
}

/// Lê as estruturas tipo 17 (Memory Device) de uma tabela SMBIOS 2.x/3.x crua.
fn parse_smbios_full(t: &[u8]) -> (Ram, RamExtra) {
    let mut r = Ram::default();
    let mut ex = RamExtra::default();
    let mut off = 0;
    while off + 4 <= t.len() {
        let (ty, len) = (t[off], t[off + 1] as usize);
        if len < 4 || off + len > t.len() || ty == 127 {
            break;
        }
        let s = &t[off..off + len];
        let u16_at = |i: usize| s.get(i..i + 2).map_or(0u32, |b| u16::from_le_bytes([b[0], b[1]]) as u32);
        let u32_at = |i: usize| s.get(i..i + 4).map_or(0u32, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
        if ty == 17 && len >= 0x17 {
            r.slots += 1;
            let raw_size = u16_at(0x0C);
            let mod_mb: u64 = if raw_size == 0 || raw_size == 0xFFFF {
                0
            } else if raw_size == 0x7FFF {
                // SMBIOS 2.7+/3.x: módulos >= 32 GB usam Extended Size (MiB) em 0x1C..0x20, bit 31 reservado.
                if len >= 0x20 { (u32_at(0x1C) & 0x7FFF_FFFF) as u64 } else { 0 }
            } else if raw_size & 0x8000 != 0 {
                // Bit 15 ligado = unidade em KiB.
                ((raw_size & 0x7FFF) / 1024) as u64
            } else {
                (raw_size & 0x7FFF) as u64
            };
            let populated = raw_size != 0 && raw_size != 0xFFFF && (raw_size != 0x7FFF || mod_mb > 0);
            if populated {
                r.used += 1;
                ex.total_mb = ex.total_mb.saturating_add(mod_mb);
                r.kind = match s[0x12] {
                    0x18 => "DDR3",
                    0x1A => "DDR4",
                    0x1D => "LPDDR3",
                    0x1E => "LPDDR4",
                    0x20 => "HBM",
                    0x21 => "HBM2",
                    0x22 => "DDR5",
                    0x23 => "LPDDR5",
                    0x24 => "HBM3",
                    _ => r.kind,
                };
                ex.form_factor = match s[0x0E] {
                    0x09 => "DIMM",
                    0x0B => "Soldada",
                    0x0C => "RIMM",
                    0x0D => "SODIMM",
                    0x0E => "SRIMM",
                    0x0F => "FB-DIMM",
                    0x10 => "Die",
                    _ => ex.form_factor,
                };
                // Velocidade configurada (SMBIOS 2.7+/3.3+): 0xFFFF delega para Extended (DSP0134: 0x58..0x5C, fallback 0x54..0x58), bit 31 mascarado.
                let cfg_raw = if len >= 0x22 { u16_at(0x20) } else { 0 };
                let cfg_speed = if cfg_raw == 0xFFFF {
                    let ext_cfg = if len >= 0x5C { u32_at(0x58) & 0x7FFF_FFFF } else { 0 };
                    if ext_cfg != 0 {
                        ext_cfg
                    } else if len >= 0x58 {
                        u32_at(0x54) & 0x7FFF_FFFF
                    } else {
                        0
                    }
                } else {
                    cfg_raw
                };
                // Velocidade máxima do pente: 0xFFFF delega para Extended Speed (DSP0134: 0x54..0x58, nunca 0x50 que é Logical Size).
                let max_raw = u16_at(0x15);
                let max_speed = if max_raw == 0xFFFF {
                    if len >= 0x58 { u32_at(0x54) & 0x7FFF_FFFF } else { 0 }
                } else {
                    max_raw
                };
                let speed = if cfg_speed != 0 { cfg_speed } else { max_speed };
                r.speed = r.speed.max(speed);
            }
        }
        // As strings vêm depois da parte fixa e terminam em dois zeros.
        let mut end = off + len;
        while end + 1 < t.len() && (t[end] != 0 || t[end + 1] != 0) {
            end += 1;
        }
        off = end + 2;
    }
    (r, ex)
}

#[cfg(test)]
fn parse_smbios(t: &[u8]) -> Ram {
    parse_smbios_full(t).0
}

// --- Otimizador de RAM em 2 níveis & Guardião Automático de Standby ---

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RamCleanMode {
    BackgroundWorkingSet,
    StandbyLowPriority,
    StandbyFull,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RamCleanReport {
    pub mode: RamCleanMode,
    pub freed_bytes: u64,
    pub trimmed_procs: usize,
    pub standby_ok: bool,
    pub needs_admin: bool,
    pub before_used: u64,
    pub after_used: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RamGuardConfig {
    pub guard_on: bool,
    pub free_floor_mb: u32,
}

impl Default for RamGuardConfig {
    fn default() -> Self {
        Self { guard_on: false, free_floor_mb: 1024 }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RamGuardStatus {
    pub last_freed_bytes: u64,
    pub last_at_secs: u64,
    pub auto_runs: u32,
    pub needs_admin: bool,
}

#[derive(Default)]
struct RamCleanState {
    running: bool,
    last: Option<RamCleanReport>,
}

static ACTIVE_GAME_PID: AtomicU32 = AtomicU32::new(0);
static LAST_GUARD_NOOP: AtomicBool = AtomicBool::new(false);

/// Registra o PID do jogo ativo para o otimizador Tier 1 nunca compactá-lo.
pub fn set_active_game_pid(pid: u32) {
    ACTIVE_GAME_PID.store(pid, Ordering::Relaxed);
}

fn ram_clean_state() -> &'static Mutex<RamCleanState> {
    static STATE: OnceLock<Mutex<RamCleanState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(RamCleanState::default()))
}

fn busy_gpu_pids_store() -> &'static Mutex<Vec<u32>> {
    static PIDS: OnceLock<Mutex<Vec<u32>>> = OnceLock::new();
    PIDS.get_or_init(|| Mutex::new(Vec::new()))
}

/// Atualiza a lista de PIDs com uso de GPU > 2% para o Tier 1 nunca compactar processos em renderização ativa.
pub(super) fn set_busy_gpu_pids(pids: &[u32]) {
    if let Ok(mut guard) = busy_gpu_pids_store().lock() {
        guard.clear();
        guard.extend_from_slice(pids);
    }
}

fn ram_guard_path() -> std::path::PathBuf {
    crate::config::data_dir().join("ram_guard.ini")
}

fn parse_ram_guard_ini(text: &str) -> RamGuardConfig {
    let mut cfg = RamGuardConfig::default();
    for line in text.trim_start_matches('\u{feff}').lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let v = v.trim();
        match k.trim() {
            "guard_on" => cfg.guard_on = v == "1" || v.eq_ignore_ascii_case("true"),
            "free_floor_mb" => {
                if let Ok(mb) = v.parse::<u32>() {
                    cfg.free_floor_mb = mb.clamp(256, 16384);
                }
            }
            _ => {}
        }
    }
    cfg
}

fn format_ram_guard_ini(cfg: RamGuardConfig) -> String {
    format!(
        "guard_on={}\nfree_floor_mb={}\n",
        if cfg.guard_on { 1 } else { 0 },
        cfg.free_floor_mb.clamp(256, 16384)
    )
}

fn guard_cfg_store() -> &'static Mutex<RamGuardConfig> {
    static CFG: OnceLock<Mutex<RamGuardConfig>> = OnceLock::new();
    CFG.get_or_init(|| {
        let loaded = std::fs::read_to_string(ram_guard_path())
            .map(|s| parse_ram_guard_ini(&s))
            .unwrap_or_default();
        Mutex::new(loaded)
    })
}

fn guard_status_store() -> &'static Mutex<RamGuardStatus> {
    static ST: OnceLock<Mutex<RamGuardStatus>> = OnceLock::new();
    ST.get_or_init(|| Mutex::new(RamGuardStatus::default()))
}

pub fn ram_guard_config() -> RamGuardConfig {
    guard_cfg_store().lock().map(|g| *g).unwrap_or_default()
}

pub fn set_ram_guard_config(mut cfg: RamGuardConfig) {
    cfg.free_floor_mb = cfg.free_floor_mb.clamp(256, 16384);
    if let Ok(mut g) = guard_cfg_store().lock() {
        *g = cfg;
    }
    let path = ram_guard_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let body = format_ram_guard_ini(cfg);
    let tmp = path.with_extension("ini.tmp");
    if std::fs::write(&tmp, &body).is_ok() {
        if std::fs::rename(&tmp, &path).is_err() {
            let _ = std::fs::remove_file(&path);
            if std::fs::rename(&tmp, &path).is_err() {
                let _ = std::fs::write(&path, &body);
                let _ = std::fs::remove_file(&tmp);
            }
        }
    }
}

pub fn ram_guard_status() -> RamGuardStatus {
    guard_status_store().lock().map(|g| *g).unwrap_or_default()
}

/// Regra pura do Guardião Automático de Standby (testável isoladamente).
pub fn should_trigger_standby_guard(
    cfg: RamGuardConfig,
    free_and_zero_mb: u64,
    standby_mb: u64,
    hard_faults_sec: f32,
    secs_since_last_fire: Option<u64>,
) -> bool {
    if !cfg.guard_on {
        return false;
    }
    if let Some(secs) = secs_since_last_fire {
        if secs < STANDBY_GUARD_COOLDOWN_SECS {
            return false;
        }
    }
    free_and_zero_mb < cfg.free_floor_mb as u64
        && standby_mb >= STANDBY_GUARD_MIN_STANDBY_MB
        && hard_faults_sec.is_finite()
        && hard_faults_sec < STANDBY_GUARD_MAX_HARD_FAULTS
}

fn memory_status() -> (u64, u64) {
    let mut mem = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    unsafe {
        let _ = GlobalMemoryStatusEx(&mut mem);
    }
    (mem.ullAvailPhys, mem.ullTotalPhys.saturating_sub(mem.ullAvailPhys))
}

/// Lê total de bytes na Standby List via `NtQuerySystemInformation(SystemMemoryListInformation = 80)`.
/// Requer `SeProfileSingleProcessPrivilege` já ativado; devolve `None` em falha.
fn query_standby_bytes() -> Option<u64> {
    #[repr(C)]
    #[derive(Default)]
    struct SystemMemoryListInfo {
        zero_pages: usize,
        free_pages: usize,
        modified_pages: usize,
        modified_no_write_pages: usize,
        bad_pages: usize,
        page_count_by_priority: [usize; 8],
        repurposed_by_priority: [usize; 8],
        modified_pagefile: usize,
    }
    let mut info = SystemMemoryListInfo::default();
    let mut ret = 0u32;
    let st = unsafe {
        NtQuerySystemInformation(
            80,
            &mut info as *mut _ as *mut c_void,
            std::mem::size_of::<SystemMemoryListInfo>() as u32,
            &mut ret,
        )
    };
    if st != 0 {
        return None;
    }
    let mut pi = PERFORMANCE_INFORMATION {
        cb: std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32,
        ..Default::default()
    };
    let page = if unsafe { GetPerformanceInfo(&mut pi, pi.cb) }.is_ok() && pi.PageSize > 0 {
        pi.PageSize as u64
    } else {
        4096
    };
    let standby_pages: u64 = info.page_count_by_priority.iter().map(|&p| p as u64).sum();
    Some(standby_pages.saturating_mul(page))
}

fn enable_profile_single_process() -> bool {
    use windows::Win32::Security::*;
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut tok = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut tok).is_err() {
            return false;
        }
        let mut luid = LUID::default();
        let mut ok = false;
        if LookupPrivilegeValueW(None, SE_PROF_SINGLE_PROCESS_NAME, &mut luid).is_ok() {
            let tp = TOKEN_PRIVILEGES {
                PrivilegeCount: 1,
                Privileges: [LUID_AND_ATTRIBUTES {
                    Luid: luid,
                    Attributes: SE_PRIVILEGE_ENABLED,
                }],
            };
            if AdjustTokenPrivileges(tok, false, Some(&tp), 0, None, None).is_ok() {
                ok = GetLastError() != ERROR_NOT_ALL_ASSIGNED;
            }
        }
        let _ = CloseHandle(tok);
        ok
    }
}

fn active_audio_pids() -> Vec<u32> {
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
    let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let need_uninit = hr == S_OK || hr == S_FALSE;
    let pids = {
        let sessions = crate::sys::audio::sessions();
        sessions.into_iter().filter(|s| s.active && s.pid > 4).map(|s| s.pid).collect()
    };
    if need_uninit {
        unsafe { CoUninitialize() };
    }
    pids
}

fn clean_background_working_set(game_pid: u32) -> RamCleanReport {
    use windows::Win32::System::Diagnostics::ToolHelp::*;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA};
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

    let (before_avail, before_used) = memory_status();
    let self_pid = std::process::id();
    let fg_pid = unsafe {
        let hwnd = GetForegroundWindow();
        let mut pid = 0u32;
        if !hwnd.0.is_null() {
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
        }
        pid
    };
    let busy_gpu: Vec<u32> = busy_gpu_pids_store().lock().map(|g| g.clone()).unwrap_or_default();
    let busy_audio = active_audio_pids();
    let mut trimmed_procs = 0usize;

    unsafe {
        if let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) {
            let mut entry = PROCESSENTRY32W {
                dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            if Process32FirstW(snap, &mut entry).is_ok() {
                loop {
                    let pid = entry.th32ProcessID;
                    let skip_pid = pid <= 4
                        || pid == self_pid
                        || pid == fg_pid
                        || (game_pid != 0 && pid == game_pid)
                        || busy_gpu.contains(&pid)
                        || busy_audio.contains(&pid);
                    if !skip_pid {
                        let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
                        let exe = String::from_utf16_lossy(&entry.szExeFile[..len]);
                        if !crate::optimizer::is_system(&exe) {
                            if let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_QUOTA, false, pid) {
                                if K32EmptyWorkingSet(h).as_bool() {
                                    trimmed_procs += 1;
                                }
                                let _ = CloseHandle(h);
                            }
                        }
                    }
                    if Process32NextW(snap, &mut entry).is_err() {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snap);
        }
    }

    let (after_avail, after_used) = memory_status();
    RamCleanReport {
        mode: RamCleanMode::BackgroundWorkingSet,
        freed_bytes: after_avail.saturating_sub(before_avail),
        trimmed_procs,
        standby_ok: false,
        needs_admin: false,
        before_used,
        after_used,
    }
}

fn clean_standby(mode: RamCleanMode) -> RamCleanReport {
    let (before_avail, _) = memory_status();
    if !enable_profile_single_process() {
        return RamCleanReport {
            mode,
            freed_bytes: 0,
            trimmed_procs: 0,
            standby_ok: false,
            needs_admin: true,
            before_used: 0,
            after_used: 0,
        };
    }

    let standby_before = query_standby_bytes();
    let mut cmd: i32 = match mode {
        RamCleanMode::StandbyLowPriority => 5, // MemoryPurgeLowPriorityStandbyList
        RamCleanMode::StandbyFull => 4,        // MemoryPurgeStandbyList
        RamCleanMode::BackgroundWorkingSet => 5,
    };
    let st = unsafe { NtSetSystemInformation(80, &mut cmd as *mut i32 as *mut c_void, 4) };
    if st == STATUS_PRIVILEGE_NOT_HELD.0 || st == STATUS_ACCESS_DENIED.0 {
        return RamCleanReport {
            mode,
            freed_bytes: 0,
            trimmed_procs: 0,
            standby_ok: false,
            needs_admin: true,
            before_used: 0,
            after_used: 0,
        };
    }

    let standby_ok = st == 0;
    let (after_avail, _) = memory_status();
    let standby_after = if standby_ok { query_standby_bytes() } else { None };
    let avail_delta = after_avail.saturating_sub(before_avail);
    let (freed_bytes, before_used, after_used) = match (standby_before, standby_after) {
        (Some(b), Some(a)) if b > 0 => (b.saturating_sub(a), b, a),
        (Some(b), Some(a)) => (b.saturating_sub(a), 0, 0),
        _ => (avail_delta, 0, 0),
    };
    RamCleanReport {
        mode,
        freed_bytes,
        trimmed_procs: 0,
        standby_ok,
        needs_admin: false,
        before_used,
        after_used,
    }
}

/// Dispara limpeza de RAM em thread separada (nunca bloqueia a UI a 60 FPS).
pub fn trigger_ram_clean(mode: RamCleanMode) {
    {
        let Ok(mut st) = ram_clean_state().lock() else { return };
        if st.running {
            return;
        }
        st.running = true;
    }
    let game_pid = ACTIVE_GAME_PID.load(Ordering::Relaxed);
    let spawned = std::thread::Builder::new().name("ram-clean".into()).spawn(move || {
        let report = match mode {
            RamCleanMode::BackgroundWorkingSet => clean_background_working_set(game_pid),
            RamCleanMode::StandbyLowPriority | RamCleanMode::StandbyFull => clean_standby(mode),
        };
        if let Ok(mut st) = ram_clean_state().lock() {
            st.last = Some(report);
            st.running = false;
        }
    });
    if spawned.is_err() {
        if let Ok(mut st) = ram_clean_state().lock() {
            st.running = false;
        }
    }
}

/// True enquanto há uma operação assíncrona de limpeza em andamento.
pub fn ram_clean_busy() -> bool {
    ram_clean_state().lock().map(|st| st.running).unwrap_or(false)
}

/// Último resultado concluído de limpeza de RAM (para exibição `Antes → Depois` na aba RAM).
pub fn poll_ram_clean() -> Option<RamCleanReport> {
    ram_clean_state().lock().ok().and_then(|st| st.last)
}

/// True quando a última tentativa automática liberou < 1 MiB (permite backoff de 5 min em Standby Normal/Core).
pub(super) fn standby_guard_last_noop() -> bool {
    LAST_GUARD_NOOP.load(Ordering::Relaxed)
}

/// Dispara limpeza automática da Standby leve em thread separada, serializada com ações manuais.
pub(super) fn trigger_standby_guard_purge() -> bool {
    {
        let Ok(mut st) = ram_clean_state().lock() else { return false };
        if st.running {
            return false;
        }
        st.running = true;
    }
    let spawned = std::thread::Builder::new().name("ram-guard".into()).spawn(|| {
        let rep = clean_standby(RamCleanMode::StandbyLowPriority);
        if let Ok(mut st) = guard_status_store().lock() {
            st.needs_admin = rep.needs_admin;
            if rep.standby_ok && rep.freed_bytes >= (1 << 20) {
                st.last_freed_bytes = rep.freed_bytes;
                st.last_at_secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
                st.auto_runs = st.auto_runs.saturating_add(1);
                LAST_GUARD_NOOP.store(false, Ordering::Relaxed);
            } else {
                LAST_GUARD_NOOP.store(true, Ordering::Relaxed);
            }
        }
        if let Ok(mut st) = ram_clean_state().lock() {
            st.running = false;
        }
    });
    if spawned.is_err() {
        if let Ok(mut st) = ram_clean_state().lock() {
            st.running = false;
        }
        return false;
    }
    true
}

/// Nome do processador, como o Windows mostra.
pub fn cpu_name() -> String {
    static CACHE: OnceLock<String> = OnceLock::new();
    CACHE
        .get_or_init(|| {
            super::reg::text(super::reg::Hive::Machine, "HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0", "ProcessorNameString")
                .map(|s| s.trim().to_string())
                .unwrap_or_default()
        })
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to_u16(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn engine_names() {
        assert_eq!(engine_kind("pid_12_luid_0x0_0xD1B3_phys_0_eng_3_engtype_VideoDecode"), Some(3));
        assert_eq!(engine_kind("pid_12_luid_0x0_0xD1B3_phys_0_eng_0_engtype_3D"), Some(0));
        assert_eq!(engine_kind("pid_12_luid_0x0_0x1_phys_0_eng_9_engtype_Compute_1"), Some(4));
        assert_eq!(engine_kind("pid_12_luid_0x0_0x1_phys_0_eng_9_engtype_Security"), None);
        assert_eq!(thread_of("0,7"), Some((0, 7)));
        assert_eq!(thread_of("0,_Total"), None);
        assert_eq!(thread_of("_Total"), None);
    }

    #[test]
    fn utf16_engine_and_thread_parsers() {
        let s_3d = to_u16("pid_1234_luid_0x0_0xD1B3_phys_0_eng_0_engtype_3D");
        let s_copy = to_u16("pid_12_luid_0x0_0x1_phys_0_eng_1_engtype_Copy");
        let s_enc = to_u16("pid_12_luid_0x0_0x1_phys_0_eng_2_engtype_VideoEncode");
        let s_dec = to_u16("pid_12_luid_0x0_0x1_phys_0_eng_3_engtype_VideoDecode");
        let s_comp = to_u16("pid_12_luid_0x0_0x1_phys_0_eng_4_engtype_Compute_2");
        let s_cuda = to_u16("pid_12_luid_0x0_0x1_phys_0_eng_5_engtype_Cuda");
        let s_sec = to_u16("pid_12_luid_0x0_0x1_phys_0_eng_6_engtype_Security");
        let s_tot = to_u16("_Total");

        assert_eq!(luid_engine_key_u16(&s_3d), Some(to_u16("0x0_0xD1B3_phys_0_eng_0_engtype_3D").as_slice()));
        assert_eq!(luid_engine_key_u16(&s_tot), None);
        assert_eq!(engine_kind_u16(&s_3d), Some(0));
        assert_eq!(engine_kind_u16(&s_copy), Some(1));
        assert_eq!(engine_kind_u16(&s_enc), Some(2));
        assert_eq!(engine_kind_u16(&s_dec), Some(3));
        assert_eq!(engine_kind_u16(&s_comp), Some(4));
        assert_eq!(engine_kind_u16(&s_cuda), Some(4));
        assert_eq!(engine_kind_u16(&s_sec), None);
        assert_eq!(engine_kind_u16(&s_tot), None);

        assert_eq!(thread_of_u16(&to_u16("0,7")), Some((0, 7)));
        assert_eq!(thread_of_u16(&to_u16("1,31")), Some((1, 31)));
        assert_eq!(thread_of_u16(&to_u16("0,_Total")), None);
        assert_eq!(thread_of_u16(&to_u16("_Total")), None);
        assert_eq!(thread_of_u16(&to_u16(",7")), None);
        assert_eq!(thread_of_u16(&to_u16("0,")), None);
        assert_eq!(thread_of_u16(&to_u16("0,999999999999")), None);
        assert_eq!(thread_of_u16(&to_u16("0,1,2")), None);
    }

    #[test]
    fn smbios_memory() {
        // Dois slots de DDR5: um com pente de 16 GB a 6000 MT/s, um vazio; depois o fim da tabela.
        let mut dev = vec![0u8; 0x28];
        dev[0] = 17;
        dev[1] = 0x28;
        dev[0x0C..0x0E].copy_from_slice(&16384u16.to_le_bytes());
        dev[0x12] = 0x22;
        dev[0x15..0x17].copy_from_slice(&6400u16.to_le_bytes());
        dev[0x20..0x22].copy_from_slice(&6000u16.to_le_bytes());
        let mut empty = dev.clone();
        empty[0x0C..0x0E].copy_from_slice(&0u16.to_le_bytes());
        let mut t = Vec::new();
        for s in [&dev, &empty] {
            t.extend_from_slice(s);
            t.extend_from_slice(b"DIMM\0\0");
        }
        t.extend_from_slice(&[127, 4, 0, 0, 0, 0]);
        assert_eq!(parse_smbios(&t), Ram { kind: "DDR5", speed: 6000, used: 1, slots: 2 });
    }

    #[test]
    fn smbios_3x_extended_size_speed_and_lpddr5x() {
        // 2× 32 GB DDR5 DIMM (0x7FFF -> Extended Size = 32768 MiB, bit 31 set no topo mascarado) + 2 slots vazios.
        let mut dimm32 = vec![0u8; 0x58];
        dimm32[0] = 17;
        dimm32[1] = 0x58;
        dimm32[0x0C..0x0E].copy_from_slice(&0x7FFFu16.to_le_bytes());
        dimm32[0x0E] = 0x09; // DIMM
        dimm32[0x12] = 0x22; // DDR5
        dimm32[0x15..0x17].copy_from_slice(&6400u16.to_le_bytes());
        dimm32[0x1C..0x20].copy_from_slice(&(0x8000_0000u32 | 32768u32).to_le_bytes());
        dimm32[0x20..0x22].copy_from_slice(&0xFFFFu16.to_le_bytes());
        dimm32[0x54..0x58].copy_from_slice(&7200u32.to_le_bytes());

        let mut empty = dimm32.clone();
        empty[0x0C..0x0E].copy_from_slice(&0u16.to_le_bytes());

        let mut t = Vec::new();
        for s in [&dimm32, &dimm32, &empty, &empty] {
            t.extend_from_slice(s);
            t.extend_from_slice(b"DIMM\0\0");
        }
        t.extend_from_slice(&[127, 4, 0, 0, 0, 0]);
        let (r, ex) = parse_smbios_full(&t);
        assert_eq!(r, Ram { kind: "DDR5", speed: 7200, used: 2, slots: 4 });
        assert_eq!(ex, RamExtra { total_mb: 65536, form_factor: "DIMM" });

        // 64 GB LPDDR5 SODIMM (Extended Size = 65536 MiB) + tabela DSP0134 completa (0x5C) com 0x50 sujo (Logical Size).
        let mut lp64 = vec![0u8; 0x5C];
        lp64[0] = 17;
        lp64[1] = 0x5C;
        lp64[0x0C..0x0E].copy_from_slice(&0x7FFFu16.to_le_bytes());
        lp64[0x0E] = 0x0D; // SODIMM
        lp64[0x12] = 0x23; // LPDDR5 (DSP0134)
        lp64[0x15..0x17].copy_from_slice(&0xFFFFu16.to_le_bytes());
        lp64[0x1C..0x20].copy_from_slice(&65536u32.to_le_bytes());
        lp64[0x20..0x22].copy_from_slice(&0xFFFFu16.to_le_bytes());
        lp64[0x50..0x54].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes()); // Logical Size high DWORD — nunca ler!
        lp64[0x54..0x58].copy_from_slice(&(0x8000_0000u32 | 9600u32).to_le_bytes()); // Extended Speed
        lp64[0x58..0x5C].copy_from_slice(&(0x8000_0000u32 | 8533u32).to_le_bytes()); // Extended Configured Speed
        let mut t2 = Vec::new();
        t2.extend_from_slice(&lp64);
        t2.extend_from_slice(b"M0\0\0");
        t2.extend_from_slice(&[127, 4, 0, 0, 0, 0]);
        let (r2, ex2) = parse_smbios_full(&t2);
        assert_eq!(r2, Ram { kind: "LPDDR5", speed: 8533, used: 1, slots: 1 });
        assert_eq!(ex2, RamExtra { total_mb: 65536, form_factor: "SODIMM" });

        // 0x24 = HBM3 conforme DMTF DSP0134 Table 77.
        lp64[0x12] = 0x24;
        let mut t_hbm = Vec::new();
        t_hbm.extend_from_slice(&lp64);
        t_hbm.extend_from_slice(b"M0\0\0");
        t_hbm.extend_from_slice(&[127, 4, 0, 0, 0, 0]);
        assert_eq!(parse_smbios(&t_hbm).kind, "HBM3");

        // Fallback para Extended Max Speed em 0x54 quando Configured Speed é 0 (ignorando 0x50).
        lp64[0x20..0x22].copy_from_slice(&0u16.to_le_bytes());
        let mut t3 = Vec::new();
        t3.extend_from_slice(&lp64);
        t3.extend_from_slice(b"M0\0\0");
        t3.extend_from_slice(&[127, 4, 0, 0, 0, 0]);
        assert_eq!(parse_smbios(&t3).speed, 9600);
    }

    #[test]
    fn standby_guard_rules_and_ini_roundtrip() {
        let off = RamGuardConfig { guard_on: false, free_floor_mb: 1024 };
        assert!(!should_trigger_standby_guard(off, 512, 4096, 10.0, None));

        let on = RamGuardConfig { guard_on: true, free_floor_mb: 1024 };
        // Dispara quando free < piso, standby >= 3072, faults < 80 e sem cooldown ativo.
        assert!(should_trigger_standby_guard(on, 900, 3072, 25.0, None));
        assert!(should_trigger_standby_guard(on, 900, 4096, 79.9, Some(60)));
        // Bloqueado no limite exato do piso, standby insuficiente, carga de disco alta (loading), NaN ou cooldown.
        assert!(!should_trigger_standby_guard(on, 1024, 4096, 10.0, None));
        assert!(!should_trigger_standby_guard(on, 512, 3071, 10.0, None));
        assert!(!should_trigger_standby_guard(on, 512, 4096, 80.0, None));
        assert!(!should_trigger_standby_guard(on, 512, 4096, f32::NAN, None));
        assert!(!should_trigger_standby_guard(on, 512, 4096, 10.0, Some(59)));

        let cfg = RamGuardConfig { guard_on: true, free_floor_mb: 2048 };
        let txt = format_ram_guard_ini(cfg);
        assert_eq!(parse_ram_guard_ini(&txt), cfg);
        assert_eq!(parse_ram_guard_ini(&format!("\u{feff}{txt}")), cfg);
        assert_eq!(
            parse_ram_guard_ini("# comentario\nguard_on=true\nfree_floor_mb=999999\n"),
            RamGuardConfig { guard_on: true, free_floor_mb: 16384 }
        );
        assert_eq!(parse_ram_guard_ini(""), RamGuardConfig::default());
    }
}

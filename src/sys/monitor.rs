//! Medições do sistema em uma thread própria. A parte cara, uso de GPU por programa,
//! só roda com a janela principal aberta.

use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Performance::*;
use windows::Win32::System::Power::*;
use windows::Win32::System::SystemInformation::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use super::etw::{self, Trace};
use super::kmt::Kmt;
use super::nvml::{GpuReading, Nvml};

pub const HISTORY: usize = 60;

#[link(name = "ntdll")]
extern "system" {
    fn NtQuerySystemInformation(class: u32, info: *mut c_void, len: u32, ret: *mut u32) -> i32;
}

#[derive(Clone, Default)]
pub struct Group {
    pub exe: String,
    pub pids: Vec<u32>,
    pub cpu: f32,
    pub ram: u64,
    pub gpu: f32,
    pub vram: u64,
    /// Bytes por segundo.
    pub disk: u64,
    pub net: u64,
    /// Só com a página Desempenho aberta: uso de cada tipo de engine, VRAM compartilhada e threads.
    pub eng: [f32; super::perf::ENGINES],
    pub shared: u64,
    pub threads: u32,
    /// Também só com o Desempenho: a thread mais cheia (% de um núcleo), a prioridade base mais alta
    /// dos processos e o maior uso de VRAM dedicada desde que a página começou a medir.
    pub hot: f32,
    pub prio: u8,
    pub vram_peak: u64,
    /// Conjunto de trabalho total (WorkingSetSize) em bytes.
    pub working_set: u64,
}

/// Uma linha da aba Detalhes: um processo, não o programa inteiro.
#[derive(Clone, Default)]
pub struct ProcRow {
    pub pid: u32,
    pub exe: String,
    pub cpu: f32,
    pub ram: u64,
    pub gpu: f32,
    pub vram: u64,
    pub disk: u64,
    pub net: u64,
}

#[derive(Clone, Default)]
pub struct Snapshot {
    pub cpu: f32,
    pub threads: Vec<f32>,
    pub ghz: f32,
    pub ram_used: u64,
    pub ram_total: u64,
    pub gpu: GpuReading,
    pub gpu_name: String,
    pub gpu_driver: String,
    pub hist_cpu: VecDeque<f32>,
    pub hist_gpu: VecDeque<f32>,
    pub hist_ram: VecDeque<f32>,
    pub hist_vram: VecDeque<f32>,
    pub groups: Vec<Group>,
    pub procs: Vec<ProcRow>,
    pub detail: bool,
    /// Temperatura da CPU pelo PawnIO, só quando o medidor pede.
    pub cpu_temp: Option<f32>,
    /// False quando falta administrador e a coluna de rede não tem dados.
    pub net_ok: bool,
    /// Leituras da página Desempenho; vazio quando ela não pede (`PERF`).
    pub perf: super::perf::Reading,
    pub hist_eng: [VecDeque<f32>; super::perf::ENGINES],
    /// Clock do núcleo em % do máximo e temperatura da GPU em °C, dos últimos 60 s.
    pub hist_gclock: VecDeque<f32>,
    pub hist_gtemp: VecDeque<f32>,
    pub base_mhz: f32,
    /// VRAM que o Windows deixa um programa usar na placa principal (DXGI); 0 sem leitura.
    pub vram_budget: u64,
    /// WorkingSetSize do processo de sistema "Memory Compression" (store físico comprimido).
    pub compressed_ram: u64,
    /// Histórico de 60 s de Hard Faults/s (`\Memory\Page Reads/sec`).
    pub hist_faults: VecDeque<f32>,
}

impl Snapshot {
    pub fn ram_pct(&self) -> f32 {
        if self.ram_total == 0 {
            0.0
        } else {
            self.ram_used as f32 / self.ram_total as f32 * 100.0
        }
    }
    pub fn vram_pct(&self) -> f32 {
        if self.gpu.total == 0 {
            0.0
        } else {
            self.gpu.used as f32 / self.gpu.total as f32 * 100.0
        }
    }
}

pub static DETAIL: AtomicBool = AtomicBool::new(false);
/// A detecção de jogo precisa da GPU de cada programa mesmo com a janela fechada, mas só
/// enquanto há um candidato em foco: ler todos os contadores da GPU custa.
pub static GPU_WANTED: AtomicBool = AtomicBool::new(false);
/// Painel detalhado do widget aberto: carrega a NVML sem o resto do modo detalhado.
pub static PANEL: AtomicBool = AtomicBool::new(false);
/// O medidor sobre o jogo também precisa das leituras completas.
pub static METER: AtomicBool = AtomicBool::new(false);
/// O widget mostra a temperatura da GPU: lida pelo Windows, sem a biblioteca da NVIDIA.
pub static GPU_TEMP: AtomicBool = AtomicBool::new(false);
/// O widget mostra o uso da GPU: carrega a NVML só quando há placa NVIDIA.
pub static WIDGET_GPU: AtomicBool = AtomicBool::new(false);
/// A aba Widget aberta precisa do mesmo cálculo nas prévias.
pub static WIDGET_PREVIEW: AtomicBool = AtomicBool::new(false);
/// Atualiza a cada segundo, sem as leituras caras do modo detalhado.
pub static FAST: AtomicBool = AtomicBool::new(false);
/// Página Desempenho aberta, ou a opção de medir com a janela fechada ligada.
pub static PERF: AtomicBool = AtomicBool::new(false);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct CpuTimes {
    idle: i64,
    kernel: i64,
    user: i64,
    dpc: i64,
    interrupt: i64,
    irq_count: u32,
    _pad: u32,
}

struct Proc {
    pid: u32,
    time: i64,
    ram: u64,
    working_set: u64,
    io: u64,
    threads: u32,
    /// Maior tempo de CPU de uma thread desde a leitura anterior, em 100 ns (só com `times`).
    hot: i64,
    prio: u8,
    exe: String,
}

/// `times`: tempo de cada thread na leitura anterior e o mapa que recebe o de agora, para achar a
/// thread mais cheia de cada processo.
fn read_processes(
    buf: &mut Vec<u64>,
    out: &mut Vec<Proc>,
    threads: Option<&mut HashMap<u32, u32>>,
    times: Option<(&HashMap<u32, i64>, &mut HashMap<u32, i64>)>,
) {
    out.clear();
    const MAX_BUF_BYTES: usize = 64 << 20;
    unsafe {
        let mut valid_len = 0usize;
        let mut ok = false;
        for _ in 0..8 {
            let mut ret = 0u32;
            let buf_bytes = buf.len() * std::mem::size_of::<u64>();
            let st = NtQuerySystemInformation(5, buf.as_mut_ptr() as *mut _, buf_bytes as u32, &mut ret);
            if st as u32 == 0xC0000004 {
                let next_bytes = (ret as usize).max(buf_bytes).saturating_add(65536);
                if next_bytes > MAX_BUF_BYTES {
                    return;
                }
                buf.resize(next_bytes.div_ceil(std::mem::size_of::<u64>()), 0);
                continue;
            }
            if st != 0 {
                return;
            }
            valid_len = if ret > 0 { (ret as usize).min(buf_bytes) } else { buf_bytes };
            ok = true;
            break;
        }
        if !ok {
            return;
        }
        let base = buf.as_ptr() as *const u8;
        let buf_start = base as usize;
        let buf_end = buf_start.saturating_add(valid_len);
        let mut off = 0usize;
        let mut threads = threads;
        let mut times = times;
        loop {
            if off + 256 > valid_len {
                break;
            }
            let p = base.add(off);
            let next = (p as *const u32).read_unaligned() as usize;
            let private = (p.add(8) as *const i64).read_unaligned().max(0) as u64;
            let user = (p.add(40) as *const i64).read_unaligned();
            let kernel = (p.add(48) as *const i64).read_unaligned();
            let name_len = ((p.add(56) as *const u16).read_unaligned() as usize / 2).min(1024);
            let name_ptr = (p.add(64) as *const *const u16).read_unaligned();
            let pid = (p.add(80) as *const usize).read_unaligned() as u32;
            let working_set = (p.add(144) as *const usize).read_unaligned() as u64;
            let reads = (p.add(232) as *const u64).read_unaligned();
            let writes = (p.add(240) as *const u64).read_unaligned();
            let nthreads = (p.add(4) as *const u32).read_unaligned();
            let prio = (p.add(72) as *const i32).read_unaligned().clamp(0, 31) as u8;
            let mut hot = 0;
            // Cada SYSTEM_THREAD_INFORMATION tem 80 bytes: tempo de kernel em 0, de usuário em 8, id em 48.
            let rec_end = if next == 0 { valid_len } else { off.saturating_add(next).min(valid_len) };
            let max_threads = rec_end.saturating_sub(off + 256) / 80;
            for i in 0..(nthreads as usize).min(max_threads) {
                let t = p.add(256 + i * 80);
                let tid = (t.add(48) as *const usize).read_unaligned() as u32;
                if let Some(map) = &mut threads {
                    map.insert(tid, pid);
                }
                if let Some((prev, now)) = &mut times {
                    let time = (t as *const i64).read_unaligned() + (t.add(8) as *const i64).read_unaligned();
                    hot = hot.max(time - prev.get(&tid).copied().unwrap_or(time));
                    now.insert(tid, time);
                }
            }
            if pid != 0 {
                let name_addr = name_ptr as usize;
                let name_bytes = name_len.saturating_mul(2);
                let name_valid = !name_ptr.is_null()
                    && name_len > 0
                    && name_addr % 2 == 0
                    && name_addr >= buf_start
                    && name_addr.checked_add(name_bytes).is_some_and(|e| e <= buf_end);
                let exe = if name_valid {
                    String::from_utf16_lossy(std::slice::from_raw_parts(name_ptr, name_len))
                } else {
                    "System".to_string()
                };
                out.push(Proc {
                    pid,
                    time: user + kernel,
                    ram: private,
                    working_set,
                    io: reads + writes,
                    threads: nthreads,
                    hot,
                    prio,
                    exe,
                });
            }
            if next == 0 {
                break;
            }
            let Some(next_off) = off.checked_add(next) else { break };
            if next_off >= valid_len {
                break;
            }
            off = next_off;
        }
    }
}

/// % de CPU desde a leitura anterior (`prev` guarda a anterior; a primeira dá 0).
pub fn read_cpu(prev: &mut Vec<CpuTimes>, threads: &mut Vec<f32>) -> f32 {
    let n = unsafe {
        let mut si = SYSTEM_INFO::default();
        GetSystemInfo(&mut si);
        si.dwNumberOfProcessors as usize
    };
    let mut cur = vec![CpuTimes::default(); n];
    let size = (n * std::mem::size_of::<CpuTimes>()) as u32;
    let mut ret = 0;
    unsafe {
        if NtQuerySystemInformation(8, cur.as_mut_ptr() as *mut _, size, &mut ret) != 0 {
            return 0.0;
        }
    }
    threads.resize(n, 0.0);
    let (mut idle_all, mut total_all) = (0i64, 0i64);
    if prev.len() == n {
        for i in 0..n {
            let idle = cur[i].idle - prev[i].idle;
            let total = (cur[i].kernel - prev[i].kernel) + (cur[i].user - prev[i].user);
            threads[i] = if total > 0 { 100.0 * (total - idle) as f32 / total as f32 } else { 0.0 };
            idle_all += idle;
            total_all += total;
        }
    }
    *prev = cur;
    if total_all > 0 {
        100.0 * (total_all - idle_all) as f32 / total_all as f32
    } else {
        0.0
    }
}

pub(super) struct GpuCounters {
    query: PDH_HQUERY,
    engine: PDH_HCOUNTER,
    memory: PDH_HCOUNTER,
    perf: PDH_HCOUNTER,
}

impl GpuCounters {
    fn new() -> Option<Self> {
        unsafe {
            let mut query = PDH_HQUERY::default();
            if PdhOpenQueryW(None, 0, &mut query) != 0 {
                return None;
            }
            let mut engine = PDH_HCOUNTER::default();
            let mut memory = PDH_HCOUNTER::default();
            let mut perf = PDH_HCOUNTER::default();
            // shortcut: soma o motor 3D de todas as placas (iGPU incluída); separar por LUID se houver duas.
            PdhAddEnglishCounterW(query, w!("\\GPU Engine(*engtype_3D)\\Utilization Percentage"), 0, &mut engine);
            PdhAddEnglishCounterW(query, w!("\\GPU Process Memory(*)\\Dedicated Usage"), 0, &mut memory);
            PdhAddEnglishCounterW(query, w!("\\Processor Information(_Total)\\% Processor Performance"), 0, &mut perf);
            PdhCollectQueryData(query);
            Some(Self { query, engine, memory, perf })
        }
    }

}

/// Visita instâncias de um contador PDH com `*` em UTF-16 sem alocar `String` temporária.
pub(super) fn for_each_counter_item(counter: PDH_HCOUNTER, buf: &mut Vec<u64>, mut f: impl FnMut(&[u16], f64)) {
    if counter == PDH_HCOUNTER::default() {
        return;
    }
    const MAX_PDH_BYTES: usize = 32 << 20;
    unsafe {
        let mut size = 0u32;
        let mut count = 0u32;
        let st = PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut size, &mut count, None);
        if st != PDH_MORE_DATA || size == 0 || (size as usize) > MAX_PDH_BYTES {
            return;
        }
        for _ in 0..2 {
            let need_words = (size as usize).div_ceil(std::mem::size_of::<u64>());
            if buf.len() < need_words {
                if need_words * std::mem::size_of::<u64>() > MAX_PDH_BYTES {
                    return;
                }
                buf.resize(need_words, 0);
            }
            let buf_bytes = buf.len() * std::mem::size_of::<u64>();
            size = buf_bytes as u32;
            let items = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
            let st = PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut size, &mut count, Some(items));
            if st == PDH_MORE_DATA && size > 0 {
                continue;
            }
            if st != 0 {
                return;
            }
            let valid_bytes = (size as usize).min(buf_bytes);
            let max_items = valid_bytes / std::mem::size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>();
            let n = (count as usize).min(max_items);
            let buf_start = buf.as_ptr() as usize;
            let buf_end = buf_start.saturating_add(valid_bytes);
            for i in 0..n {
                let it = items.add(i).read_unaligned();
                // PDH_CSTATUS_VALID_DATA (0) e PDH_CSTATUS_NEW_DATA (1) são leituras válidas.
                if (it.FmtValue.CStatus != 0 && it.FmtValue.CStatus != 1) || it.szName.is_null() {
                    continue;
                }
                let ptr = it.szName.0 as *const u16;
                let addr = ptr as usize;
                if addr < buf_start || addr >= buf_end || addr % 2 != 0 {
                    continue;
                }
                let max_u16 = (buf_end - addr) / 2;
                let slice = std::slice::from_raw_parts(ptr, max_u16);
                let len = slice.iter().position(|&w| w == 0).unwrap_or(max_u16);
                f(&slice[..len], it.FmtValue.Anonymous.doubleValue);
            }
            return;
        }
    }
}

/// Valores de um contador com `*`: (instância, valor).
pub(super) fn counter_array(counter: PDH_HCOUNTER, buf: &mut Vec<u64>) -> Vec<(String, f64)> {
    let mut out = Vec::new();
    for_each_counter_item(counter, buf, |wide, v| {
        out.push((String::from_utf16_lossy(wide), v));
    });
    out
}

impl GpuCounters {
    fn read_into(&self, buf: &mut Vec<u64>, gpu: &mut HashMap<u32, f32>, vram: &mut HashMap<u32, u64>) -> f32 {
        gpu.clear();
        vram.clear();
        unsafe { PdhCollectQueryData(self.query) };
        for_each_counter_item(self.engine, buf, |wide, v| {
            if let Some(pid) = instance_pid_u16(wide) {
                let vf = if v.is_finite() { (v as f32).max(0.0) } else { 0.0 };
                *gpu.entry(pid).or_default() += vf;
            }
        });
        for_each_counter_item(self.memory, buf, |wide, v| {
            if v.is_finite() && v > 0.0 {
                if let Some(pid) = instance_pid_u16(wide) {
                    let e = vram.entry(pid).or_default();
                    *e = e.saturating_add(v as u64);
                }
            }
        });
        let mut perf = 0.0;
        unsafe {
            let mut v = PDH_FMT_COUNTERVALUE::default();
            if PdhGetFormattedCounterValue(self.perf, PDH_FMT_DOUBLE, None, &mut v) == 0 {
                let d = v.Anonymous.doubleValue;
                if d.is_finite() {
                    perf = d as f32;
                }
            }
        }
        perf
    }
}

impl Drop for GpuCounters {
    fn drop(&mut self) {
        unsafe {
            PdhCloseQuery(self.query);
        }
    }
}

/// Tempo ativo de cada disco físico, como no Gerenciador de Tarefas (100 menos o "% Idle Time").
pub struct DiskBusy {
    query: PDH_HQUERY,
    idle: PDH_HCOUNTER,
    buf: Vec<u64>,
}

impl DiskBusy {
    pub fn new() -> Option<Self> {
        unsafe {
            let mut query = PDH_HQUERY::default();
            if PdhOpenQueryW(None, 0, &mut query) != 0 {
                return None;
            }
            let mut idle = PDH_HCOUNTER::default();
            if PdhAddEnglishCounterW(query, w!("\\PhysicalDisk(*)\\% Idle Time"), 0, &mut idle) != 0 {
                PdhCloseQuery(query);
                return None;
            }
            PdhCollectQueryData(query);
            Some(Self { query, idle, buf: Vec::new() })
        }
    }

    /// (instância, % ativo) desde a leitura anterior. A instância é "0 C: D:": número e letras.
    pub fn read(&mut self) -> Vec<(String, f32)> {
        unsafe { PdhCollectQueryData(self.query) };
        counter_array(self.idle, &mut self.buf).into_iter().map(|(n, idle)| (n, (100.0 - idle as f32).clamp(0.0, 100.0))).collect()
    }
}

impl Drop for DiskBusy {
    fn drop(&mut self) {
        unsafe {
            PdhCloseQuery(self.query);
        }
    }
}

/// Qual instância do PhysicalDisk tem a letra `drive` ("C:").
pub fn disk_of(disks: &[(String, f32)], drive: &str) -> Option<usize> {
    disks.iter().position(|(n, _)| n.split_whitespace().any(|t| t.eq_ignore_ascii_case(drive)))
}

/// Instâncias têm a forma `pid_1234_luid_0x..._phys_0...`.
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn instance_pid(name: &str) -> Option<u32> {
    name.strip_prefix("pid_")?.split('_').next()?.parse().ok()
}

/// Versão zero-alloc em UTF-16 de [`instance_pid`].
pub(super) fn instance_pid_u16(name: &[u16]) -> Option<u32> {
    const PREFIX: [u16; 4] = [b'p' as u16, b'i' as u16, b'd' as u16, b'_' as u16];
    if !name.starts_with(&PREFIX) {
        return None;
    }
    let rest = &name[4..];
    let end = rest.iter().position(|&w| w == b'_' as u16).unwrap_or(rest.len());
    let digits = &rest[..end];
    if digits.is_empty() {
        return None;
    }
    let mut acc = 0u32;
    for &w in digits {
        if w < b'0' as u16 || w > b'9' as u16 {
            return None;
        }
        acc = acc.checked_mul(10)?.checked_add((w - b'0' as u16) as u32)?;
    }
    Some(acc)
}

fn base_mhz() -> f32 {
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Info {
        number: u32,
        max: u32,
        current: u32,
        limit: u32,
        idle_max: u32,
        idle_cur: u32,
    }
    unsafe {
        let mut si = SYSTEM_INFO::default();
        GetSystemInfo(&mut si);
        let mut v = vec![Info::default(); si.dwNumberOfProcessors as usize];
        let size = (v.len() * std::mem::size_of::<Info>()) as u32;
        let st = CallNtPowerInformation(ProcessorInformation, None, 0, Some(v.as_mut_ptr() as *mut _), size);
        if st.is_ok() {
            v[0].max as f32
        } else {
            0.0
        }
    }
}

fn push(h: &mut VecDeque<f32>, v: f32) {
    if h.len() == HISTORY {
        h.pop_front();
    }
    h.push_back(v);
}

pub fn spawn(hub: isize, msg: u32) -> Arc<Mutex<Snapshot>> {
    let shared = Arc::new(Mutex::new(Snapshot::default()));
    let out = shared.clone();
    std::thread::Builder::new()
        .name("monitor".into())
        .spawn(move || run(out, hub, msg))
        .expect("thread do monitor");
    shared
}

fn run(out: Arc<Mutex<Snapshot>>, hub: isize, msg: u32) {
    let mut kmt = Kmt::new();
    let mut nvml: Option<Nvml> = None;
    let mut nvml_at: Option<Instant> = None;
    let mut gpu_from_nvml: Option<bool> = None;
    let mut gpu_name = String::new();
    let mut gpu_driver = String::new();
    let mhz = base_mhz();
    let mut prev_cpu = Vec::new();
    let mut threads = Vec::new();
    let mut prev_time: HashMap<u32, i64> = HashMap::with_capacity(512);
    let mut curr_time: HashMap<u32, i64> = HashMap::with_capacity(512);
    let mut prev_io: HashMap<u32, u64> = HashMap::with_capacity(512);
    let mut curr_io: HashMap<u32, u64> = HashMap::with_capacity(512);
    let mut trace: Option<Trace> = None;
    let mut trace_tried = false;
    let mut pbuf = vec![0u64; (1 << 20) / std::mem::size_of::<u64>()];
    let mut cbuf: Vec<u64> = Vec::new();
    let mut procs: Vec<Proc> = Vec::with_capacity(512);
    let mut pgpu: HashMap<u32, f32> = HashMap::with_capacity(128);
    let mut pvram: HashMap<u32, u64> = HashMap::with_capacity(128);
    let mut groups_map: HashMap<String, Group> = HashMap::with_capacity(256);
    let mut busy_gpu_pids: Vec<u32> = Vec::with_capacity(32);
    let mut counters: Option<GpuCounters> = None;
    let mut perf_counters: Option<super::perf::Counters> = None;
    let mut standby_probe: Option<super::perf::StandbyProbe> = None;
    let mut standby_probe_at: Option<Instant> = None;
    let mut last_guard_check = Instant::now();
    let mut last_guard_fire: Option<Instant> = None;
    let mut h_eng: [VecDeque<f32>; super::perf::ENGINES] = Default::default();
    let (mut h_gclock, mut h_gtemp, mut h_faults) = (VecDeque::new(), VecDeque::new(), VecDeque::new());
    // Desempenho: tempo de cada thread na leitura anterior, pico de VRAM de cada programa e a placa principal.
    let mut thread_times: HashMap<u32, i64> = HashMap::new();
    let mut curr_thread_times: HashMap<u32, i64> = HashMap::new();
    let mut peaks: HashMap<String, u64> = HashMap::new();
    let mut adapter: Option<super::perf::Adapter> = None;
    let mut cpu_temp: Option<super::cputemp::CpuTemp> = None;
    let mut cpu_temp_at: Option<Instant> = None;
    let mut last = Instant::now();
    let logical = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) as f32;
    let (mut h_cpu, mut h_gpu, mut h_ram, mut h_vram) =
        (VecDeque::new(), VecDeque::new(), VecDeque::new(), VecDeque::new());
    loop {
        let perf_on = PERF.load(Ordering::Relaxed);
        let detail = DETAIL.load(Ordering::Relaxed) || METER.load(Ordering::Relaxed);
        let cpu = read_cpu(&mut prev_cpu, &mut threads);
        let elapsed = last.elapsed().as_secs_f32().max(0.05);
        last = Instant::now();

        let mut mem = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        unsafe {
            let _ = GlobalMemoryStatusEx(&mut mem);
        }
        // A biblioteca da NVIDIA pesa cerca de 20 MB: só fica carregada com a janela, painel ou uso da GPU visível;
        // em segundo plano (`GPU_WANTED` da Energia), fica só no `kmt` leve.
        let want_nvml = detail || perf_on || PANEL.load(Ordering::Relaxed) || WIDGET_GPU.load(Ordering::Relaxed) || WIDGET_PREVIEW.load(Ordering::Relaxed);
        if want_nvml {
            if nvml.is_none() && nvml_at.map_or(true, |t| t.elapsed().as_secs() >= 60) {
                nvml_at = Some(Instant::now());
                nvml = Nvml::load();
                if let Some(n) = &nvml {
                    gpu_name = n.name.clone();
                    gpu_driver = n.driver.clone();
                }
            }
        } else {
            nvml = None;
            nvml_at = None;
        }
        // O driver só fica aberto enquanto alguém mostra a temperatura; sem ele, tenta de novo a cada 30 s.
        if (detail && super::cputemp::WANTED.load(Ordering::Relaxed)) || perf_on || super::cputemp::WIDGET.load(Ordering::Relaxed) {
            if cpu_temp.is_none() && cpu_temp_at.map_or(true, |t| t.elapsed().as_secs() >= 30) {
                cpu_temp_at = Some(Instant::now());
                cpu_temp = super::cputemp::CpuTemp::open();
                super::cputemp::OPEN.store(cpu_temp.is_some(), Ordering::Relaxed);
            }
        } else {
            cpu_temp = None;
            cpu_temp_at = None;
        }
        let cpu_c = cpu_temp.as_ref().and_then(|t| t.read());
        let mut gpu = kmt.as_mut().map(|k| k.read()).unwrap_or_default();
        if GPU_TEMP.load(Ordering::Relaxed) {
            gpu.temp = kmt.as_ref().map_or(0, |k| k.temp());
        }
        let nv = nvml.as_ref().map(|n| n.read());
        let from_nvml = nv.as_ref().is_some_and(|r| r.util_ok);
        gpu = merge_gpu(gpu, nv);

        if detail && !trace_tried {
            trace_tried = true;
            trace = Trace::start();
        } else if !detail {
            trace = None;
            trace_tried = false;
        }
        let mut tids = HashMap::new();
        curr_thread_times.clear();
        read_processes(
            &mut pbuf,
            &mut procs,
            if trace.is_some() { Some(&mut tids) } else { None },
            perf_on.then_some((&thread_times, &mut curr_thread_times)),
        );
        if perf_on {
            std::mem::swap(&mut thread_times, &mut curr_thread_times);
        } else {
            thread_times.clear();
        }
        if !perf_on {
            peaks.clear();
            adapter = None;
        } else if adapter.is_none() {
            adapter = super::perf::Adapter::main();
        }
        let io_now = if trace.is_some() {
            etw::set_threads(tids);
            etw::take()
        } else {
            HashMap::new()
        };
        curr_io.clear();
        groups_map.clear();
        curr_time.clear();
        busy_gpu_pids.clear();
        let mut perf = 0.0;
        if detail || perf_on || GPU_WANTED.load(Ordering::Relaxed) {
            if counters.is_none() {
                counters = GpuCounters::new();
            }
            if let Some(c) = &counters {
                perf = c.read_into(&mut cbuf, &mut pgpu, &mut pvram);
            }
        } else {
            counters = None;
            pgpu.clear();
            pvram.clear();
        }
        if perf_on && perf_counters.is_none() {
            perf_counters = super::perf::Counters::new();
            // Evita avaliar o Guardião antes de Page Reads/sec ter janela de 2 amostras.
            last_guard_check = Instant::now();
        } else if !perf_on {
            perf_counters = None;
        }
        let mut pr = perf_counters.as_mut().map(|c| c.read()).unwrap_or_default();

        // Guardião Automático de Standby: verifica suavemente a cada 15 s (cooldown de 60 s; 5 min após no-op).
        let guard_cfg = super::perf::ram_guard_config();
        if guard_cfg.guard_on && !perf_on {
            if standby_probe.is_none() && standby_probe_at.map_or(true, |t| t.elapsed().as_secs() >= 60) {
                standby_probe_at = Some(Instant::now());
                standby_probe = super::perf::StandbyProbe::new();
                // Garante uma janela completa de 15 s entre a amostra inicial e a leitura de Page Reads/sec.
                last_guard_check = Instant::now();
            }
        } else {
            standby_probe = None;
            standby_probe_at = None;
        }
        if guard_cfg.guard_on
            && !super::perf::ram_clean_busy()
            && last_guard_check.elapsed().as_secs() >= super::perf::STANDBY_GUARD_CHECK_SECS
        {
            last_guard_check = Instant::now();
            let sample = if perf_on {
                pr.ram_lists_ok.then_some((pr.free, pr.standby, pr.hard_faults_sec))
            } else {
                standby_probe.as_mut().and_then(|probe| probe.read())
            };
            if let Some((free_b, standby_b, faults)) = sample {
                let secs_since = last_guard_fire.map(|t| t.elapsed().as_secs());
                let min_cd = if super::perf::standby_guard_last_noop() {
                    300
                } else {
                    super::perf::STANDBY_GUARD_COOLDOWN_SECS
                };
                let cd_ok = secs_since.is_none_or(|s| s >= min_cd);
                if cd_ok
                    && super::perf::should_trigger_standby_guard(
                        guard_cfg,
                        free_b >> 20,
                        standby_b >> 20,
                        faults,
                        secs_since,
                    )
                    && super::perf::trigger_standby_guard_purge()
                {
                    last_guard_fire = Some(Instant::now());
                }
            }
        }

        let want_procs = detail || super::procs::manager_active();
        let mut rows = Vec::with_capacity(if want_procs { procs.len() } else { 0 });
        let mut compressed_ram = 0u64;
        for p in procs.drain(..) {
            if p.exe.eq_ignore_ascii_case("Memory Compression") {
                compressed_ram = compressed_ram.saturating_add(p.working_set);
            }
            let before = prev_time.get(&p.pid).copied().unwrap_or(p.time);
            let dt = (p.time - before).max(0) as f32 / 1e7;
            curr_time.insert(p.pid, p.time);
            let g = groups_map.entry(p.exe.to_ascii_lowercase()).or_default();
            let mut row = ProcRow { pid: p.pid, cpu: dt / elapsed / logical * 100.0, ram: p.ram, ..Default::default() };
            if want_procs {
                row.exe = p.exe.clone();
            }
            if g.exe.is_empty() {
                g.exe = p.exe;
            }
            g.pids.push(p.pid);
            if detail {
                let done = prev_io.get(&p.pid).copied().unwrap_or(p.io);
                curr_io.insert(p.pid, p.io);
                match io_now.get(&p.pid) {
                    Some(v) => {
                        row.net = (v.net as f32 / elapsed) as u64;
                        row.disk = (v.disk as f32 / elapsed) as u64;
                    }
                    None if trace.is_none() => {
                        row.disk = (p.io.saturating_sub(done) as f32 / elapsed) as u64;
                    }
                    None => {}
                }
            }
            row.gpu = pgpu.get(&p.pid).copied().unwrap_or(0.0);
            let eng_busy = pr.pid_eng.get(&p.pid).is_some_and(|e| e.iter().any(|&v| v > 2.0));
            if row.gpu > 2.0 || eng_busy {
                busy_gpu_pids.push(p.pid);
            }
            // O Windows às vezes reporta mais do que a placa tem; isso não é VRAM real.
            let v = pvram.get(&p.pid).copied().unwrap_or(0);
            if gpu.total == 0 || v <= gpu.total {
                row.vram = v;
            }
            g.cpu += row.cpu;
            g.ram += row.ram;
            g.working_set = g.working_set.saturating_add(p.working_set);
            g.gpu += row.gpu;
            g.vram += row.vram;
            g.net += row.net;
            g.disk += row.disk;
            g.threads += p.threads;
            g.hot = g.hot.max(p.hot as f32 / 1e7 / elapsed * 100.0);
            g.prio = g.prio.max(p.prio);
            if let Some(e) = pr.pid_eng.get(&p.pid) {
                for (a, b) in g.eng.iter_mut().zip(e) {
                    *a += b;
                }
            }
            g.shared += pr.pid_shared.get(&p.pid).copied().unwrap_or(0);
            if want_procs {
                rows.push(row);
            }
        }
        super::perf::set_busy_gpu_pids(&busy_gpu_pids);
        std::mem::swap(&mut prev_time, &mut curr_time);
        std::mem::swap(&mut prev_io, &mut curr_io);
        let mut groups: Vec<Group> = groups_map.drain().map(|(_, g)| g).collect();
        reconcile_gpu(gpu.util, &mut groups, &mut rows, &mut pr.eng);
        if perf_on {
            for g in &mut groups {
                let peak = peaks.entry(g.exe.to_ascii_lowercase()).or_default();
                *peak = (*peak).max(g.vram);
                g.vram_peak = *peak;
            }
        }
        groups.sort_by(|a, b| {
            let (x, y) = (a.cpu + a.gpu, b.cpu + b.gpu);
            y.partial_cmp(&x).unwrap().then(b.ram.cmp(&a.ram))
        });

        let ram_used = mem.ullTotalPhys - mem.ullAvailPhys;
        push(&mut h_cpu, cpu);
        // Trocar entre kmt (fila WDDM) e NVML (carga real) muda a escala do histórico de 1 minuto.
        if gpu_from_nvml.is_some_and(|prev| prev != from_nvml) {
            h_gpu.clear();
        }
        gpu_from_nvml = Some(from_nvml);
        push(&mut h_gpu, gpu.util);
        push(&mut h_ram, mem.dwMemoryLoad as f32);
        let vp = if gpu.total > 0 { gpu.used as f32 / gpu.total as f32 * 100.0 } else { 0.0 };
        push(&mut h_vram, vp);
        for (h, v) in h_eng.iter_mut().zip(pr.eng) {
            push(h, v);
        }
        push(&mut h_gclock, if gpu.max_mhz > 0 { gpu.mhz as f32 / gpu.max_mhz as f32 * 100.0 } else { 0.0 });
        push(&mut h_gtemp, gpu.temp as f32);
        push(&mut h_faults, pr.hard_faults_sec);
        {
            let mut s = out.lock().unwrap();
            s.cpu = cpu;
            s.threads = threads.clone();
            if (detail || perf_on) && perf > 0.0 {
                s.ghz = perf / 100.0 * mhz / 1000.0;
            }
            s.ram_used = ram_used;
            s.ram_total = mem.ullTotalPhys;
            s.compressed_ram = compressed_ram;
            s.gpu = gpu;
            s.cpu_temp = cpu_c;
            s.gpu_name = gpu_name.clone();
            s.gpu_driver = gpu_driver.clone();
            s.hist_cpu = h_cpu.clone();
            s.hist_gpu = h_gpu.clone();
            s.hist_ram = h_ram.clone();
            s.hist_vram = h_vram.clone();
            s.groups = groups;
            s.procs = rows;
            s.detail = detail;
            s.net_ok = trace.is_some();
            s.perf = pr;
            s.hist_eng = h_eng.clone();
            s.hist_gclock = h_gclock.clone();
            s.hist_gtemp = h_gtemp.clone();
            s.hist_faults = h_faults.clone();
            s.vram_budget = adapter.as_ref().map_or(0, |a| a.budget());
            s.base_mhz = mhz;
        }
        unsafe {
            let _ = PostMessageW(Some(HWND(hub as *mut _)), msg, WPARAM(0), LPARAM(0));
        }
        let fast = detail || perf_on || FAST.load(Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(if fast { 1000 } else { 2000 }));
    }
}

/// Alinha o uso por processo e das engines 3D/Compute à carga total da placa (`total`):
/// o contador do Windows (fila WDDM) pode passar da carga real da NVML. Copy, Encode e Decode
/// são motores separados na placa e mantêm a leitura própria (com os processos cabendo nela).
fn reconcile_gpu(total: f32, groups: &mut [Group], rows: &mut [ProcRow], eng: &mut [f32; super::perf::ENGINES]) {
    let total = total.max(0.0);
    let sum_gpu: f32 = groups.iter().map(|g| g.gpu).sum();
    if sum_gpu > total && sum_gpu > 0.0 {
        let scale = total / sum_gpu;
        for g in groups.iter_mut() {
            g.gpu *= scale;
        }
        for r in rows.iter_mut() {
            r.gpu *= scale;
        }
    }
    for k in [0, 4] {
        eng[k] = eng[k].min(total);
    }
    for k in 0..super::perf::ENGINES {
        let cap = eng[k].max(0.0);
        let sum_k: f32 = groups.iter().map(|g| g.eng[k]).sum();
        if sum_k > cap && sum_k > 0.0 {
            let scale = cap / sum_k;
            for g in groups.iter_mut() {
                g.eng[k] *= scale;
            }
        }
    }
}

/// Junta a leitura do Windows (`kmt`) com a da NVIDIA (`nv`): carga real vem da NVML, VRAM em uso fica no Windows.
fn merge_gpu(kmt: super::nvml::GpuReading, nv: Option<super::nvml::GpuReading>) -> super::nvml::GpuReading {
    let Some(nv) = nv else { return kmt };
    super::nvml::GpuReading {
        util: if nv.util_ok { nv.util } else { kmt.util },
        used: kmt.used,
        total: if nv.total > 0 { nv.total } else { kmt.total },
        temp: if nv.temp > 0 { nv.temp } else { kmt.temp },
        ..nv
    }
}

#[cfg(test)]
mod tests {
    use super::{merge_gpu, super::nvml::GpuReading};

    #[test]
    fn disk_by_letter() {
        let disks = vec![("0 C: D:".to_string(), 10.0), ("1 E:".to_string(), 80.0), ("_Total".to_string(), 45.0)];
        assert_eq!(super::disk_of(&disks, "D:"), Some(0));
        assert_eq!(super::disk_of(&disks, "e:"), Some(1));
        assert_eq!(super::disk_of(&disks, "F:"), None);
    }

    #[test]
    fn merge_gpu_prefers_nvml_util_and_keeps_kmt_vram() {
        let kmt = GpuReading { util: 94.0, used: 4096, total: 8192, temp: 52, ..Default::default() };
        assert_eq!(merge_gpu(kmt, None).util, 94.0);

        let nv = GpuReading { util: 12.0, util_ok: true, used: 5000, total: 12288, temp: 61, mhz: 2400, ..Default::default() };
        let merged = merge_gpu(kmt, Some(nv));
        assert_eq!(merged.util, 12.0);
        assert_eq!(merged.used, 4096);
        assert_eq!(merged.total, 12288);
        assert_eq!(merged.temp, 61);
        assert_eq!(merged.mhz, 2400);

        let idle = GpuReading { util: 0.0, util_ok: true, ..Default::default() };
        assert_eq!(merge_gpu(kmt, Some(idle)).util, 0.0);

        let partial = GpuReading { util: 0.0, util_ok: false, total: 0, temp: 0, ..Default::default() };
        let fallback = merge_gpu(kmt, Some(partial));
        assert_eq!(fallback.util, 94.0);
        assert_eq!(fallback.total, 8192);
        assert_eq!(fallback.temp, 52);
    }

    #[test]
    fn reconcile_gpu_aligns_overreported_processes_and_3d_but_preserves_media_engines() {
        use super::{reconcile_gpu, Group, ProcRow};
        let mut groups = vec![
            Group { exe: "jogo.exe".into(), gpu: 43.0, eng: [44.0, 2.0, 0.0, 0.0, 28.0], ..Default::default() },
            Group { exe: "prisma.exe".into(), gpu: 1.0, eng: [1.0, 0.0, 18.0, 0.0, 2.0], ..Default::default() },
        ];
        let mut rows = vec![
            ProcRow { pid: 1, gpu: 43.0, ..Default::default() },
            ProcRow { pid: 2, gpu: 1.0, ..Default::default() },
        ];
        let mut eng = [45.0, 2.0, 18.0, 0.0, 30.0];
        reconcile_gpu(24.0, &mut groups, &mut rows, &mut eng);

        let sum_g: f32 = groups.iter().map(|g| g.gpu).sum();
        let sum_r: f32 = rows.iter().map(|r| r.gpu).sum();
        assert!((sum_g - 24.0).abs() < 0.01, "sum_g={sum_g}");
        assert!((sum_r - 24.0).abs() < 0.01, "sum_r={sum_r}");
        assert!((groups[0].gpu - 43.0 * (24.0 / 44.0)).abs() < 0.01);
        assert_eq!(eng, [24.0, 2.0, 18.0, 0.0, 24.0]);
        assert!((groups.iter().map(|g| g.eng[0]).sum::<f32>() - 24.0).abs() < 0.01);
        assert_eq!(groups[1].eng[2], 18.0);
    }

    #[test]
    fn reconcile_gpu_does_not_upscale_and_zeroes_3d_when_total_is_zero() {
        use super::{reconcile_gpu, Group, ProcRow};
        let mut groups = vec![Group { exe: "a.exe".into(), gpu: 15.0, eng: [12.0, 0.0, 0.0, 0.0, 0.0], ..Default::default() }];
        let mut rows = vec![ProcRow { pid: 1, gpu: 15.0, ..Default::default() }];
        let mut eng = [12.0, 0.0, 0.0, 0.0, 0.0];
        reconcile_gpu(60.0, &mut groups, &mut rows, &mut eng);
        assert_eq!(groups[0].gpu, 15.0);
        assert_eq!(rows[0].gpu, 15.0);
        assert_eq!(eng[0], 12.0);

        eng[2] = 12.0;
        reconcile_gpu(0.0, &mut groups, &mut rows, &mut eng);
        assert_eq!(groups[0].gpu, 0.0);
        assert_eq!(rows[0].gpu, 0.0);
        assert_eq!(eng[0], 0.0);
        assert_eq!(groups[0].eng[0], 0.0);
        assert_eq!(eng[2], 12.0);
    }

    #[test]
    fn instance_pid_u16_matches_str_and_edge_cases() {
        let cases = [
            ("pid_1234_luid_0x0_0x1_phys_0_eng_0_engtype_3D", Some(1234)),
            ("pid_0_luid_0x0", Some(0)),
            ("pid_42", Some(42)),
            ("pid_4294967295_rest", Some(u32::MAX)),
            ("pid_4294967296_rest", None),
            ("pid__luid", None),
            ("pid_", None),
            ("pid_12a_luid", None),
            ("PID_12_luid", None),
            ("_Total", None),
            ("", None),
        ];
        for (raw, expected) in cases {
            let wide: Vec<u16> = raw.encode_utf16().collect();
            assert_eq!(super::instance_pid_u16(&wide), expected, "u16 mismatch for {raw:?}");
            assert_eq!(super::instance_pid(raw), expected, "str mismatch for {raw:?}");
        }
    }
}

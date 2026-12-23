//! Registro detalhado de uma sessão de jogo, em Documentos. É opcional: sem ligar, nada disto roda.
//! Amostragem direta por processo via `NtQuerySystemInformation(SystemProcessInformation)` com
//! cache de handles de thread e atribuição forense de processos externos (CPU thief).

use std::collections::HashMap;
use std::ffi::c_void;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Sender};
use std::sync::OnceLock;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::core::{s, w};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::*;

use super::frames::Stats;
use super::monitor::Snapshot;
use super::stutter::{self, Context as StutterCtx, SecondSample, ThreadLoad};
use crate::i18n::tr;

/// Abaixo disto uma thread não entra no arquivo, em % de um núcleo.
const THREAD_MIN: f32 = 0.5;
const THREADS_SHOWN: usize = 12;
const WORST_SHOWN: usize = 10;
/// Daqui para cima, a leitura final aponta o gargalo.
const BUSY: f32 = 90.0;
/// Intervalo de descarga em disco dos CSVs durante a sessão (evita 3 flush/s em gameplay).
const FLUSH_INTERVAL: Duration = Duration::from_secs(10);

const SYSTEM_PROCESS_INFORMATION: u32 = 5;
const STATUS_INFO_LENGTH_MISMATCH: u32 = 0xC000_0004;

type NtQuerySystemInfoFn = unsafe extern "system" fn(u32, *mut c_void, u32, *mut u32) -> i32;

fn nt_query_system_info() -> Option<NtQuerySystemInfoFn> {
    static FN: OnceLock<Option<NtQuerySystemInfoFn>> = OnceLock::new();
    *FN.get_or_init(|| unsafe {
        let h = GetModuleHandleW(w!("ntdll.dll")).ok()?;
        let p = GetProcAddress(h, s!("NtQuerySystemInformation"))?;
        Some(std::mem::transmute(p))
    })
}

/// Processo em segundo plano que mais consumiu CPU fora do jogo no último segundo.
#[derive(Clone, Default, Debug)]
pub(crate) struct BgOffender {
    pub pid: u32,
    pub name: String,
    pub cpu_pct: f32,
}

/// Leitura direta de threads do processo alvo + processo externo mais pesado em uma única chamada
/// `NtQuerySystemInformation(SystemProcessInformation)` (sem `CreateToolhelp32Snapshot` global).
struct NtProcessQuery {
    /// Buffer alinhado a 8 bytes (exigência de `SYSTEM_PROCESS_INFORMATION` em x64).
    buf: Vec<u64>,
    prev_proc_time: HashMap<u32, u64>,
    scratch_proc_time: HashMap<u32, u64>,
    own_pid: u32,
}

impl Default for NtProcessQuery {
    fn default() -> Self {
        Self {
            buf: vec![0u64; 32 * 1024],
            prev_proc_time: HashMap::with_capacity(128),
            scratch_proc_time: HashMap::with_capacity(128),
            own_pid: std::process::id(),
        }
    }
}

impl NtProcessQuery {
    fn clear(&mut self) {
        self.prev_proc_time.clear();
        self.scratch_proc_time.clear();
    }

    /// Registra o tempo acumulado de um processo externo no mapa de trabalho (zero alocação)
    /// e devolve o % de núcleo consumido quando passou de 10%.
    fn record_bg_proc(&mut self, pid: u32, total: u64, span_100ns: Option<f32>) -> Option<f32> {
        let mut hit = None;
        if let (Some(span), Some(&prev)) = (span_100ns, self.prev_proc_time.get(&pid)) {
            if span > 0.0 && total > prev {
                let pct = total.saturating_sub(prev) as f32 / span * 100.0;
                if pct >= 10.0 {
                    hit = Some(pct);
                }
            }
        }
        self.scratch_proc_time.insert(pid, total);
        hit
    }

    /// Troca os mapas `prev_proc_time` <-> `scratch_proc_time` sem realocar a tabela hash.
    fn finish_proc_pass(&mut self) {
        std::mem::swap(&mut self.prev_proc_time, &mut self.scratch_proc_time);
    }

    /// Preenche `target_threads` (`(tid, kernel_100ns, user_100ns)`) reutilizando o vetor e devolve
    /// `Some(top_bg_offender)` em caso de sucesso ou `None` se a chamada ao kernel falhar transitoriamente.
    fn sample_into(&mut self, target_pid: u32, span_100ns: Option<f32>, target_threads: &mut Vec<(u32, u64, u64)>) -> Option<Option<BgOffender>> {
        target_threads.clear();
        let query = nt_query_system_info()?;
        unsafe {
            const MAX_RETRIES: usize = 8;
            const MAX_BUF_BYTES: usize = 32 * 1024 * 1024;
            let mut ok = false;
            let mut returned_bytes = 0usize;
            for _ in 0..MAX_RETRIES {
                let mut ret = 0u32;
                let byte_len = self.buf.len().saturating_mul(std::mem::size_of::<u64>());
                let st = query(
                    SYSTEM_PROCESS_INFORMATION,
                    self.buf.as_mut_ptr() as *mut c_void,
                    byte_len as u32,
                    &mut ret,
                );
                if st as u32 == STATUS_INFO_LENGTH_MISMATCH {
                    let next_bytes = (ret as usize)
                        .saturating_add(65_536)
                        .max(byte_len.saturating_mul(2))
                        .min(MAX_BUF_BYTES);
                    let next_words = next_bytes.div_ceil(std::mem::size_of::<u64>());
                    if next_words <= self.buf.len() {
                        return None;
                    }
                    self.buf.resize(next_words, 0);
                    continue;
                }
                if st != 0 {
                    return None;
                }
                returned_bytes = if ret > 0 { (ret as usize).min(byte_len) } else { byte_len };
                ok = true;
                break;
            }
            if !ok {
                return None;
            }
            let buf_base = self.buf.as_ptr() as *const u8;
            let buf_start = buf_base as usize;
            let buf_len = returned_bytes;
            let buf_end = buf_start.saturating_add(buf_len);
            let mut off = 0usize;
            self.scratch_proc_time.clear();
            let mut best_bg: Option<BgOffender> = None;

            while off + 256 <= buf_len {
                let p = buf_base.add(off);
                let next = (p as *const u32).read_unaligned() as usize;
                let nthreads = (p.add(4) as *const u32).read_unaligned() as usize;
                let user = (p.add(40) as *const i64).read_unaligned().max(0) as u64;
                let kernel = (p.add(48) as *const i64).read_unaligned().max(0) as u64;
                let name_len = (p.add(56) as *const u16).read_unaligned() as usize / 2;
                let name_ptr = (p.add(64) as *const *const u16).read_unaligned();
                let pid = (p.add(80) as *const usize).read_unaligned() as u32;
                let total = kernel.saturating_add(user);

                if pid == target_pid && pid != 0 {
                    let entry_end = if next == 0 { buf_len } else { off.saturating_add(next).min(buf_len) };
                    target_threads.reserve(nthreads.min(4096));
                    for i in 0..nthreads {
                        let t_off = off + 256 + i * 80;
                        if t_off + 80 > entry_end {
                            break;
                        }
                        let t = buf_base.add(t_off);
                        let tk = (t as *const i64).read_unaligned().max(0) as u64;
                        let tu = (t.add(8) as *const i64).read_unaligned().max(0) as u64;
                        let tid = (t.add(48) as *const usize).read_unaligned() as u32;
                        if tid != 0 {
                            target_threads.push((tid, tk, tu));
                        }
                    }
                } else if pid != 0 && pid != 4 && pid != self.own_pid {
                    if let Some(pct) = self.record_bg_proc(pid, total, span_100ns) {
                        if best_bg.as_ref().is_none_or(|b| pct > b.cpu_pct) {
                            let ptr_addr = name_ptr as usize;
                            let byte_len = name_len.saturating_mul(2);
                            let valid_name = !name_ptr.is_null()
                                && name_len > 0
                                && name_len <= 260
                                && ptr_addr % std::mem::align_of::<u16>() == 0
                                && ptr_addr >= buf_start
                                && ptr_addr.checked_add(byte_len).is_some_and(|e| e <= buf_end);
                            let name = if !valid_name {
                                format!("pid:{pid}")
                            } else {
                                String::from_utf16_lossy(std::slice::from_raw_parts(name_ptr, name_len))
                            };
                            best_bg = Some(BgOffender { pid, name, cpu_pct: pct });
                        }
                    }
                }

                if next == 0 {
                    break;
                }
                let Some(next_off) = off.checked_add(next) else { break };
                if next_off <= off {
                    break;
                }
                off = next_off;
            }
            self.finish_proc_pass();
            Some(best_bg)
        }
    }
}

/// Nome cacheado de uma thread viva do processo monitorado (evicção automática de TIDs mortas;
/// zero handles mantidos abertos porque `NtQuerySystemInformation` já entrega `KernelTime`/`UserTime`).
struct CachedThreadName {
    name: String,
    epoch: u64,
}

/// Um segundo de jogo, montado pelo medidor e gravado fora da linha principal.
pub struct Second {
    pub stats: Stats,
    pub snap: Snapshot,
    pub frames: Vec<i64>,
    pub pid: u32,
    /// Quantas vezes a geração de quadros multiplica o FPS neste segundo (0: desligada ou sem como saber).
    pub gen: u32,
    /// Piso VRR real (Hz) do monitor onde o jogo roda (0 se fixo/desconhecido), para detectar cruzamentos LFC.
    pub vrr_min_hz: f32,
}

enum Msg {
    Second(Box<Second>),
    End(String, StutterCtx),
}

pub struct Log {
    tx: Option<Sender<Msg>>,
    thread: Option<JoinHandle<()>>,
    pub dir: PathBuf,
    /// Segundos com quadros: é tempo de jogo, não de relógio.
    pub seen: u32,
    pub limit: Option<u32>,
    /// Segundos com a geração de quadros ligada, e a maior multiplicação vista.
    pub gen_secs: u32,
    pub gen_max: u32,
    /// O Lossless Scaling esteve aberto durante a gravação.
    pub lossless: bool,
}

/// Documentos do Windows, que pode estar em outra pasta ou no OneDrive.
pub fn root() -> PathBuf {
    let docs = unsafe {
        SHGetKnownFolderPath(&FOLDERID_Documents, KF_FLAG_DEFAULT, None).ok().and_then(|p| {
            let text = p.to_string().ok();
            CoTaskMemFree(Some(p.0 as *const _));
            text
        })
    };
    let base = docs.unwrap_or_else(|| format!("{}\\Documents", std::env::var("USERPROFILE").unwrap_or_default()));
    PathBuf::from(base).join("Prisma").join("Logs")
}

#[derive(Default)]
struct ThreadTotal {
    name: String,
    sum: f32,
    max: f32,
    seen: u32,
}

struct Writer {
    summary: PathBuf,
    seconds: BufWriter<File>,
    frames: BufWriter<File>,
    threads: BufWriter<File>,
    read_threads: bool,
    begin: Instant,
    last_flush: Instant,
    ms_per_tick: f64,
    first: Option<i64>,
    last: i64,
    frame_ms: Vec<f32>,
    frame_at: Vec<f32>,
    rows: u32,
    cpu: f32,
    gpu: f32,
    cores: Vec<f32>,
    vram: u64,
    ram: u64,
    sampler: ThreadSampler,
    totals: HashMap<u32, ThreadTotal>,
    mem_util: f32,
    power_pct: f32,
    reasons: [u32; super::nvml::REASONS.len()],
    vram_total: u64,
    samples: Vec<SecondSample>,
    sample_top_threads: Vec<(f32, String)>,
}

fn opt(v: Option<f32>) -> String {
    v.map_or(String::new(), |v| format!("{v:.2}"))
}

fn gb(b: u64) -> f32 {
    b as f32 / (1u64 << 30) as f32
}

fn mb(b: u64) -> f32 {
    b as f32 / (1u64 << 20) as f32
}

/// Remove `.exe` sem diferenciar maiúsculas/minúsculas.
pub(crate) fn exe_stem(exe: &str) -> &str {
    if exe.len() >= 4 && exe[exe.len() - 4..].eq_ignore_ascii_case(".exe") {
        &exe[..exe.len() - 4]
    } else {
        exe
    }
}

/// Amostrador direto de threads do PID monitorado + detecção de processo externo CPU-thief
/// via `NtQuerySystemInformation(SystemProcessInformation)` (usa tempos diretos do kernel, zero `GetThreadTimes`/s).
#[derive(Default)]
pub(crate) struct ThreadSampler {
    times: HashMap<u32, (u64, u64)>,
    cached: HashMap<u32, CachedThreadName>,
    epoch: u64,
    nt_query: NtProcessQuery,
    threads_scratch: Vec<(u32, u64, u64)>,
    sampled: Option<Instant>,
}

impl ThreadSampler {
    pub(crate) fn clear(&mut self) {
        self.times.clear();
        self.cached.clear();
        self.nt_query.clear();
        self.threads_scratch.clear();
        self.sampled = None;
    }

    pub(crate) fn sample_with_bg(&mut self, pid: u32) -> (ThreadLoad, Option<BgOffender>) {
        self.sample_each(pid, |_, _, _, _| {})
    }

    fn sample_bg_only(&mut self, pid: u32) -> Option<BgOffender> {
        let span = self.sampled.map(|s| s.elapsed().as_secs_f32() * 1e7);
        self.sampled = Some(Instant::now());
        self.nt_query.sample_into(pid, span, &mut self.threads_scratch).flatten()
    }

    /// Núcleo compartilhado entre Radar ao vivo e `Writer` de log: consulta o snapshot único do kernel,
    /// resolve o nome de cada TID nova uma única vez (abrindo e fechando imediatamente) e invoca `on_thread`.
    fn sample_each<F>(&mut self, pid: u32, mut on_thread: F) -> (ThreadLoad, Option<BgOffender>)
    where
        F: FnMut(u32, &str, f32, f32),
    {
        let mut load = ThreadLoad::default();
        if pid == 0 {
            return (load, None);
        }
        let span = self.sampled.map(|s| s.elapsed().as_secs_f32() * 1e7);
        self.sampled = Some(Instant::now());
        self.epoch = self.epoch.wrapping_add(1);
        let cur_epoch = self.epoch;

        let Some(bg) = self.nt_query.sample_into(pid, span, &mut self.threads_scratch) else {
            return (load, None);
        };
        for &(tid, k, u) in &self.threads_scratch {
            let entry = self.cached.entry(tid).or_insert_with(|| {
                let name = unsafe {
                    if let Ok(h) = OpenThread(THREAD_QUERY_LIMITED_INFORMATION, false, tid) {
                        let n = thread_name(h);
                        let _ = CloseHandle(h);
                        n
                    } else {
                        String::new()
                    }
                };
                CachedThreadName { name, epoch: cur_epoch }
            });
            entry.epoch = cur_epoch;
            if let (Some(span), Some((ok, ou))) = (span, self.times.get(&tid).copied()) {
                if span > 0.0 {
                    let pct = k.saturating_add(u).saturating_sub(ok.saturating_add(ou)) as f32 / span * 100.0;
                    let kpct = k.saturating_sub(ok) as f32 / span * 100.0;
                    stutter::classify_thread(&entry.name, pct, &mut load);
                    on_thread(tid, &entry.name, pct, kpct);
                }
            }
            self.times.insert(tid, (k, u));
        }
        self.cached.retain(|tid, ct| {
            let alive = ct.epoch == cur_epoch;
            if !alive {
                self.times.remove(tid);
            }
            alive
        });
        (load, bg)
    }
}

/// Nome que o próprio jogo deu à thread, quando deu.
unsafe fn thread_name(h: HANDLE) -> String {
    let Ok(p) = GetThreadDescription(h) else { return String::new() };
    let text = p.to_string().unwrap_or_default();
    let _ = LocalFree(Some(HLOCAL(p.0 as *mut _)));
    text.replace([',', '\n', '\r'], " ")
}

fn should_flush(last_flush: Instant, now: Instant) -> bool {
    now.saturating_duration_since(last_flush) >= FLUSH_INTERVAL
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.flush_all();
    }
}

impl Writer {
    fn flush_all(&mut self) {
        let _ = self.seconds.flush();
        let _ = self.frames.flush();
        let _ = self.threads.flush();
    }

    fn second(&mut self, s: &Second) {
        let t = self.begin.elapsed().as_secs_f32();
        if self.rows == 0 {
            let cores: String = (0..s.snap.threads.len()).map(|i| format!(",core{i}_pct")).collect();
            let _ = writeln!(self.seconds, "t_s,fps,frametime_ms,worst_ms,dev_ms,avg_fps,low1_fps,low01_fps,real_fps,latency_ms,frame_gen_x,direct_flip,counted_by_flip,spike,frames_kept,cpu_pct,cpu_ghz,gpu_pct,gpu_mhz,gpu_mem_mhz,gpu_c,gpu_w,fan_pct,vram_gb,ram_gb,game_cpu_pct,game_ram_gb,game_gpu_pct,game_vram_gb,game_disk_mb_s,game_net_mb_s,gpu_mem_ctrl_pct,gpu_power_limit_w,gpu_power_pct,gpu_clock_limited_by,gpu_max_mhz,pcie_tx_mb_s,pcie_rx_mb_s,vram_total_gb,cpu_c,display_ms,display_dev_ms,stutter_pct,present_mode,iflip_drops,cpu_busy_ms,gpu_busy_ms,display_latency_ms,anim_error_ms,bottleneck,fg_sim_fps,bg_cpu_thief,bg_cpu_pct{cores}");
            let _ = writeln!(self.frames, "t_ms,frametime_ms");
            let _ = writeln!(self.threads, "t_s,tid,name,cpu_pct_of_core,kernel_pct_of_core");
        }
        let (st, sn) = (&s.stats, &s.snap);
        let group = sn.groups.iter().find(|g| g.pids.contains(&s.pid));
        let g = group.cloned().unwrap_or_default();
        let (threads, top_name, bg) = if self.read_threads {
            self.sample_threads(s.pid, t)
        } else {
            let bg = self.sampler.sample_bg_only(s.pid);
            (ThreadLoad::default(), String::new(), bg)
        };
        let bg_name = bg.as_ref().map_or("", |b| b.name.as_str()).replace([',', '\n', '\r'], " ");
        let bg_pct = bg.as_ref().map_or(0.0, |b| b.cpu_pct);
        let cores: String = sn.threads.iter().map(|v| format!(",{v:.1}")).collect();
        let gp = &sn.gpu;
        let power_pct = if gp.power_limit > 0.0 { gp.watts / gp.power_limit * 100.0 } else { 0.0 };
        let limited: Vec<&str> = super::nvml::REASONS.iter().filter(|r| gp.reasons & r.0 != 0).map(|r| r.1).collect();
        let extra = format!(
            ",{},{:.1},{:.1},{},{},{:.1},{:.1},{:.2},{},{},{},{:.2},{},{},{},{},{},{},{},{},{},{:.1}",
            gp.mem_util,
            gp.power_limit,
            power_pct,
            limited.join("+"),
            gp.max_mhz,
            gp.pcie_tx,
            gp.pcie_rx,
            gb(gp.total),
            sn.cpu_temp.map_or(String::new(), |t| format!("{t:.1}")),
            opt(st.display_ms),
            opt(st.display_dev),
            st.stutter_pct,
            st.present_mode.csv_name(),
            st.iflip_drops,
            opt(st.cpu_busy_ms),
            opt(st.gpu_busy_ms),
            opt(st.display_latency_ms),
            opt(st.anim_error_ms),
            st.bottleneck.csv_name(),
            opt(st.fg_sim_fps),
            bg_name,
            bg_pct,
        );
        for (i, r) in super::nvml::REASONS.iter().enumerate() {
            self.reasons[i] += (gp.reasons & r.0 != 0) as u32;
        }
        self.mem_util += gp.mem_util as f32;
        self.power_pct += power_pct;
        self.vram_total = gp.total;
        let _ = writeln!(
            self.seconds,
            "{t:.2},{:.2},{:.3},{:.3},{:.3},{:.2},{:.2},{:.2},{},{},{},{},{},{},{},{:.2},{:.2},{:.2},{},{},{},{:.1},{},{:.3},{:.3},{:.2},{:.3},{:.2},{:.3},{:.2},{:.2}{extra}{cores}",
            st.fps, st.ms, st.worst, st.dev, st.avg, st.low1, st.low01, opt(st.real_fps), opt(st.latency), s.gen, st.direct as u8, st.by_flip as u8, st.spike as u8, st.frames,
            sn.cpu, sn.ghz, sn.gpu.util, sn.gpu.mhz, sn.gpu.mem_mhz, sn.gpu.temp, sn.gpu.watts, sn.gpu.fan, gb(sn.gpu.used), gb(sn.ram_used),
            g.cpu, gb(g.ram), g.gpu, gb(g.vram), mb(g.disk), mb(g.net),
        );
        for f in &s.frames {
            let first = *self.first.get_or_insert(*f);
            if self.last != 0 {
                let ms = ((*f - self.last) as f64 * self.ms_per_tick) as f32;
                let at = ((*f - first) as f64 * self.ms_per_tick) as f32;
                let _ = writeln!(self.frames, "{at:.3},{ms:.3}");
                self.frame_ms.push(ms);
                self.frame_at.push(at);
            }
            self.last = *f;
        }
        self.rows += 1;
        self.cpu += sn.cpu;
        self.gpu += sn.gpu.util;
        self.vram = self.vram.max(sn.gpu.used);
        self.ram = self.ram.max(sn.ram_used);
        self.cores.resize(sn.threads.len(), 0.0);
        for (sum, v) in self.cores.iter_mut().zip(&sn.threads) {
            *sum += v;
        }
        if let Some(first) = self.first {
            let qpc = s.frames.last().copied().unwrap_or_else(|| {
                let mut now = 0i64;
                unsafe {
                    let _ = QueryPerformanceCounter(&mut now);
                }
                now
            });
            let t_rel = ((qpc - first) as f64 * self.ms_per_tick / 1000.0).max(0.0) as f32;
            let mut sample = SecondSample {
                t_s: t_rel,
                gpu_util: sn.gpu.util,
                gpu_mhz: sn.gpu.mhz,
                gpu_max_mhz: sn.gpu.max_mhz,
                gpu_reasons: sn.gpu.reasons,
                vram_used: sn.gpu.used,
                vram_total: sn.gpu.total,
                pcie_mb_s: sn.gpu.pcie_tx + sn.gpu.pcie_rx,
                game_disk_mb_s: mb(g.disk),
                present_mode: st.present_mode,
                iflip_dropped: st.iflip_dropped_now,
                threads,
                worst_ms: st.worst,
                median_ms: if st.median_ms > 0.0 { st.median_ms } else { st.ms },
                bg_cpu_pct: bg_pct,
                bg_cpu_pid: bg.as_ref().map_or(0, |b| b.pid),
                vram_shared_mb: mb(g.shared),
                vrr_min_hz: s.vrr_min_hz,
                ..Default::default()
            };
            if !bg_name.is_empty() {
                sample.set_bg_name(&bg_name);
            }
            self.samples.push(sample);
            self.sample_top_threads.push((t_rel, top_name));
        }
        let now = Instant::now();
        if should_flush(self.last_flush, now) {
            self.flush_all();
            self.last_flush = now;
        }
    }

    /// Uso direto de cada thread do jogo via `ThreadSampler` compartilhado.
    fn sample_threads(&mut self, pid: u32, t: f32) -> (ThreadLoad, String, Option<BgOffender>) {
        let mut top = (0.0f32, String::new());
        let totals = &mut self.totals;
        let threads_file = &mut self.threads;
        let (load, bg) = self.sampler.sample_each(pid, |tid, name, pct, kpct| {
            let total = totals.entry(tid).or_insert_with(|| ThreadTotal { name: name.to_string(), ..Default::default() });
            if total.name.is_empty() && !name.is_empty() {
                total.name = name.to_string();
            }
            total.sum += pct;
            total.max = total.max.max(pct);
            total.seen += 1;
            if pct > top.0 {
                top.0 = pct;
                top.1 = if total.name.is_empty() { format!("tid:{tid}") } else { total.name.clone() };
            }
            if pct >= THREAD_MIN {
                let _ = writeln!(threads_file, "{t:.2},{tid},{},{pct:.1},{kpct:.1}", total.name);
            }
        });
        (load, top.1, bg)
    }

    fn finish(&mut self, tail: &str, ctx: StutterCtx) {
        self.flush_all();
        let Ok(mut out) = std::fs::OpenOptions::new().append(true).open(&self.summary) else { return };
        let _ = writeln!(out, "\n{tail}");
        let line = |out: &mut File, name: &str, value: String| {
            let _ = writeln!(out, "{}: {value}", tr(name));
        };
        let rows = self.rows.max(1) as f32;
        line(&mut out, "Duração", format!("{:.0} s", self.begin.elapsed().as_secs_f32()));
        line(&mut out, "Quadros", self.frame_ms.len().to_string());
        let mut sorted = self.frame_ms.clone();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let (mut median, mut top_gpu, mut top_thread) = (0.0, self.gpu / rows, 0.0f32);
        let (mut fps_avg, mut low1, mut low01) = (0.0f32, 0.0f32, 0.0f32);
        if !sorted.is_empty() {
            let pick = |q: f32| sorted[((sorted.len() - 1) as f32 * q) as usize];
            median = pick(0.5);
            let span: f32 = sorted.iter().sum();
            let p99 = pick(0.99);
            let p999 = pick(0.999);
            fps_avg = if span > 0.0 { sorted.len() as f32 * 1000.0 / span } else { 0.0 };
            low1 = if p99 > 0.0 { 1000.0 / p99 } else { 0.0 };
            low01 = if p999 > 0.0 { 1000.0 / p999 } else { 0.0 };
            line(&mut out, "FPS médio", format!("{fps_avg:.1}"));
            line(&mut out, "1% low", format!("{low1:.1}"));
            line(&mut out, "0,1% low", format!("{low01:.1}"));
            line(&mut out, "Frame time mediano", format!("{median:.2} ms"));
            line(&mut out, "Frame time p95", format!("{:.2} ms", pick(0.95)));
            line(&mut out, "Frame time p99", format!("{:.2} ms", pick(0.99)));
            line(&mut out, "Frame time p99,9", format!("{:.2} ms", pick(0.999)));
            line(&mut out, "Pior quadro", format!("{:.2} ms", sorted[sorted.len() - 1]));
        }
        let rep = stutter::analyze(&self.frame_ms, &self.frame_at, &self.samples, ctx);
        if let Some(dir) = self.summary.parent() {
            write_stutters_csv(dir, &rep.spikes, &self.sample_top_threads);
            if fps_avg > 0.0 && fps_avg.is_finite() {
                let dominant_cause = rep
                    .findings
                    .iter()
                    .max_by(|a, b| a.count.cmp(&b.count).then_with(|| a.worst_ms.total_cmp(&b.worst_ms)))
                    .map(|f| f.cause.short_title().to_string())
                    .unwrap_or_default();
                let duration_s = self.begin.elapsed().as_secs().min(u32::MAX as u64) as u32;
                let m = super::engine_opt::SessionMetric {
                    ts_unix: super::engine_opt::now_unix(),
                    fps_avg,
                    low1: if low1.is_finite() { low1 } else { 0.0 },
                    low01: if low01.is_finite() { low01 } else { 0.0 },
                    stutter_pct: if rep.stutter_pct.is_finite() { rep.stutter_pct } else { 0.0 },
                    spikes: rep.gameplay_spikes,
                    dominant_cause,
                    duration_s,
                };
                if let Ok(json) = serde_json::to_string(&m) {
                    let _ = crate::config::write_safe(&dir.join("metrics.json"), json);
                }
            }
        }
        let limit = rep.threshold_ms.max((median * 2.5).max(median + 8.0));
        let mut spikes: Vec<(f32, f32)> = self.frame_ms.iter().zip(&self.frame_at).filter(|p| *p.0 > rep.threshold_ms && *p.0 <= stutter::LOADING_MS).map(|(m, a)| (*m, *a)).collect();
        let _ = limit;
        let spikes_val = tr("{} ({}% do tempo)").replacen("{}", &rep.gameplay_spikes.to_string(), 1).replacen("{}", &format!("{:.2}", rep.stutter_pct), 1);
        line(&mut out, "Engasgos", spikes_val);
        if rep.loading_hitches > 0 {
            line(&mut out, "Pausas de carregamento (> 1,5 s)", rep.loading_hitches.to_string());
        }
        if rep.dominant_mode != super::frames::PresentMode::Unknown {
            line(&mut out, "Modo de exibição", tr(rep.dominant_mode.label()).into_owned());
        }
        if rep.iflip_drops > 0 {
            line(&mut out, "Quedas de Flip direto", rep.iflip_drops.to_string());
        }
        spikes.sort_by(|a, b| b.0.total_cmp(&a.0));
        for (ms, at) in spikes.iter().take(WORST_SHOWN) {
            let _ = writeln!(out, "  {:.1} s: {ms:.1} ms", at / 1000.0);
        }
        if !rep.findings.is_empty() {
            let _ = writeln!(out, "\n{}:", tr("Radar de engasgos"));
            for f in &rep.findings {
                let detail = tr("{}x, pior {} ms, 1º em {} s")
                    .replacen("{}", &f.count.to_string(), 1)
                    .replacen("{}", &format!("{:.1}", f.worst_ms), 1)
                    .replacen("{}", &format!("{:.1}", f.first_at_s), 1);
                if !f.offender.is_empty() {
                    let _ = writeln!(out, "  - {} [{}] ({detail})", tr(f.cause.title()), f.offender);
                } else {
                    let _ = writeln!(out, "  - {} ({detail})", tr(f.cause.title()));
                }
                let _ = writeln!(out, "    {}", tr(f.cause.hint(ctx.engine)));
            }
        }
        let _ = writeln!(out);
        line(&mut out, "CPU média", format!("{:.1}%", self.cpu / rows));
        let core = self.cores.iter().copied().fold(0.0, f32::max) / rows;
        line(&mut out, "Núcleo lógico mais usado", format!("{core:.1}%"));
        line(&mut out, "GPU média", format!("{top_gpu:.1}%"));
        line(&mut out, "Controlador de memória da GPU, média", format!("{:.1}%", self.mem_util / rows));
        line(&mut out, "Energia da GPU, média do limite", format!("{:.1}%", self.power_pct / rows));
        let held: Vec<String> = super::nvml::REASONS
            .iter()
            .zip(self.reasons)
            .filter(|(_, n)| *n > 0)
            .map(|(r, n)| format!("{} {:.0}%", r.1, n as f32 / rows * 100.0))
            .collect();
        line(&mut out, "Clock da GPU segurado por", if held.is_empty() { "—".to_string() } else { held.join(", ") });
        if self.vram_total > 0 {
            line(&mut out, "Pico de VRAM", format!("{:.2} / {:.2} GB", gb(self.vram), gb(self.vram_total)));
        } else {
            line(&mut out, "Pico de VRAM", format!("{:.2} GB", gb(self.vram)));
        }
        line(&mut out, "Pico de RAM", format!("{:.2} GB", gb(self.ram)));
        let mut list: Vec<(&u32, &ThreadTotal)> = self.totals.iter().filter(|t| t.1.seen > 0 && t.1.sum / t.1.seen as f32 >= 0.1).collect();
        list.sort_by(|a, b| (b.1.sum / b.1.seen as f32).total_cmp(&(a.1.sum / a.1.seen as f32)));
        if !list.is_empty() {
            let _ = writeln!(out, "\n{}:", tr("Threads mais ocupadas, em % de um núcleo"));
            for (tid, t) in list.iter().take(THREADS_SHOWN) {
                let avg = t.sum / t.seen as f32;
                top_thread = top_thread.max(avg);
                let name = if t.name.is_empty() { "—" } else { t.name.as_str() };
                let _ = writeln!(out, "  {tid} {name}: {} {avg:.1}%, {} {:.1}%", tr("média"), tr("pico"), t.max);
            }
        }
        if top_gpu.is_nan() {
            top_gpu = 0.0;
        }
        let power_share = self.reasons[0] as f32 / rows;
        let thermal_share = (self.reasons[2] + self.reasons[3]) as f32 / rows;
        let vram_near = self.vram_total > 0 && self.vram as f32 >= self.vram_total as f32 * 0.92;
        if vram_near {
            let _ = writeln!(out, "\n{}", tr("A VRAM chegou perto do total: texturas e resolução são os primeiros ajustes."));
        }
        if thermal_share >= 0.1 {
            let _ = writeln!(out, "\n{}", tr("A temperatura segurou o clock da GPU em parte do tempo."));
        }
        let reading = if top_gpu >= BUSY && power_share >= 0.5 {
            "Leitura: GPU cheia e no limite de energia, então o limite é a GPU. Menos carga por quadro (resolução, sombras, efeitos) é o que rende."
        } else if top_gpu >= BUSY {
            "Leitura: GPU cheia na maior parte do tempo, então o limite parece ser a GPU."
        } else if top_thread >= BUSY {
            "Leitura: uma thread perto de um núcleo inteiro com a GPU sobrando, então o limite parece ser a CPU."
        } else {
            "Leitura: nem GPU nem uma thread sozinha ficaram cheias. Veja os trechos em segundos.csv."
        };
        let _ = writeln!(out, "\n{}", tr(reading));
    }
}

impl Log {
    /// `threads` fica desligado em jogos com anti-cheat, que não devem ver outro programa abrindo suas threads.
    pub fn start(exe: &str, head: String, threads: bool, limit: Option<u32>) -> Option<Self> {
        let stamp = crate::sys::tools::now_stamp().replace(':', "-");
        let dir = root().join(format!("{} {stamp}", exe_stem(exe)));
        std::fs::create_dir_all(&dir).ok()?;
        let summary = dir.join("resumo.txt");
        std::fs::write(&summary, head).ok()?;
        let open = |name: &str| File::create(dir.join(name)).ok().map(BufWriter::new);
        let mut f = 0i64;
        unsafe {
            let _ = QueryPerformanceFrequency(&mut f);
        }
        let now = Instant::now();
        let mut w = Writer {
            summary,
            seconds: open("segundos.csv")?,
            frames: open("quadros.csv")?,
            threads: open("threads.csv")?,
            read_threads: threads,
            begin: now,
            last_flush: now,
            ms_per_tick: 1000.0 / f.max(1) as f64,
            first: None,
            last: 0,
            frame_ms: Vec::new(),
            frame_at: Vec::new(),
            rows: 0,
            cpu: 0.0,
            gpu: 0.0,
            cores: Vec::new(),
            vram: 0,
            ram: 0,
            sampler: ThreadSampler::default(),
            totals: HashMap::new(),
            mem_util: 0.0,
            power_pct: 0.0,
            reasons: [0; super::nvml::REASONS.len()],
            vram_total: 0,
            samples: Vec::new(),
            sample_top_threads: Vec::new(),
        };
        let (tx, rx) = channel();
        let thread = std::thread::Builder::new()
            .name("registro".into())
            .spawn(move || {
                for m in rx {
                    match m {
                        Msg::Second(s) => w.second(&s),
                        Msg::End(tail, ctx) => w.finish(&tail, ctx),
                    }
                }
            })
            .ok()?;
        Some(Self { tx: Some(tx), thread: Some(thread), dir, seen: 0, limit, gen_secs: 0, gen_max: 0, lossless: false })
    }

    pub fn second(&self, s: Second) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(Msg::Second(Box::new(s)));
        }
    }

    /// Fecha os arquivos com o resumo final. `tail` traz o que só se soube durante o jogo.
    pub fn finish(mut self, tail: String, ctx: StutterCtx) -> PathBuf {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(Msg::End(tail, ctx));
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        std::mem::take(&mut self.dir)
    }
}

impl Drop for Log {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Grava `engasgos.csv` com cada pico de frame time correlacionado à causa, thread, disco, PCIe, modo e processo externo.
fn write_stutters_csv(dir: &std::path::Path, spikes: &[stutter::SpikeDetail], top_threads: &[(f32, String)]) {
    let Ok(f) = File::create(dir.join("engasgos.csv")) else { return };
    let mut w = BufWriter::new(f);
    let _ = writeln!(
        w,
        "t_s,frametime_ms,cause,present_mode,iflip_dropped,gpu_pct,gpu_mhz,vram_pct,pcie_mb_s,game_disk_mb_s,top_thread_name,top_thread_pct,shader_thread_pct,stream_thread_pct,main_thread_pct,bg_cpu_thief,bg_cpu_pct"
    );
    for sp in spikes {
        let tname = top_threads
            .iter()
            .filter(|(ts, _)| (*ts - sp.at_s).abs() <= 1.5)
            .min_by(|a, b| (a.0 - sp.at_s).abs().total_cmp(&(b.0 - sp.at_s).abs()))
            .map_or("", |(_, n)| n.as_str());
        let _ = writeln!(
            w,
            "{:.3},{:.3},{},{},{},{:.1},{},{:.1},{:.1},{:.1},{},{:.1},{:.1},{:.1},{:.1},{},{:.1}",
            sp.at_s,
            sp.frametime_ms,
            sp.cause.csv_name(),
            sp.present_mode.csv_name(),
            sp.iflip_dropped as u8,
            sp.gpu_util,
            sp.gpu_mhz,
            sp.vram_pct,
            sp.pcie_mb_s,
            sp.disk_mb_s,
            tname,
            sp.top_thread_pct,
            sp.shader_thread_pct,
            sp.stream_thread_pct,
            sp.main_thread_pct,
            sp.offender_name(),
            sp.bg_cpu_pct,
        );
    }
    let _ = w.flush();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stutters_csv_records_correlated_causes_and_top_thread() {
        let dir = std::env::temp_dir().join(format!("prisma-gamelog-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let spikes = [stutter::SpikeDetail {
            at_s: 12.4,
            frametime_ms: 48.2,
            cause: stutter::Cause::ShaderPso,
            present_mode: super::super::frames::PresentMode::HardwareIndependentFlip,
            iflip_dropped: false,
            gpu_util: 68.5,
            gpu_mhz: 2520,
            vram_pct: 61.3,
            pcie_mb_s: 185.0,
            disk_mb_s: 4.2,
            top_thread_pct: 84.0,
            shader_thread_pct: 72.5,
            stream_thread_pct: 3.1,
            main_thread_pct: 41.0,
            bg_cpu_pct: 0.0,
            bg_cpu_name: [0; 32],
        }];
        write_stutters_csv(&dir, &spikes, &[(12.0, "RHIThread".to_string()), (15.0, "GameThread".to_string())]);
        let csv = std::fs::read_to_string(dir.join("engasgos.csv")).expect("engasgos.csv");
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with("t_s,frametime_ms,cause,present_mode,"));
        assert!(lines[1].contains("12.400,48.200,shader_pso,hardware_iflip,0,68.5,2520,61.3,185.0,4.2,RHIThread,84.0,72.5,3.1,41.0"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nt_query_thread_sampler_reads_current_process_without_toolhelp() {
        let mut sampler = ThreadSampler::default();
        let pid = std::process::id();
        let _ = sampler.sample_with_bg(pid);
        assert!(!sampler.cached.is_empty(), "expected at least one cached thread handle for own pid");
        let (load, _) = sampler.sample_with_bg(pid);
        assert!(load.top_pct >= 0.0);
        sampler.clear();
        assert!(sampler.cached.is_empty());
    }

    #[test]
    fn swapped_proc_time_maps_compute_accurate_deltas_without_realloc() {
        let mut q = NtProcessQuery::default();
        // Passo 1: popula linha de base (sem delta ainda)
        q.scratch_proc_time.clear();
        assert_eq!(q.record_bg_proc(4242, 10_000_000, Some(10_000_000.0)), None);
        assert_eq!(q.record_bg_proc(9999, 5_000_000, Some(10_000_000.0)), None);
        q.finish_proc_pass();

        // Passo 2: pid 4242 consumiu 25% de 1 núcleo em 1 s; pid 9999 consumiu 5% (abaixo do limiar de 10%)
        q.scratch_proc_time.clear();
        let p1 = q.record_bg_proc(4242, 12_500_000, Some(10_000_000.0)).expect("25% hit");
        assert!((p1 - 25.0).abs() < 0.01);
        assert_eq!(q.record_bg_proc(9999, 5_500_000, Some(10_000_000.0)), None);
        q.finish_proc_pass();

        // Passo 3: pid 4242 encerrou e não aparece; novo pid 7777 entra; capacidade permanece pré-alocada
        q.scratch_proc_time.clear();
        assert_eq!(q.record_bg_proc(7777, 1_000_000, Some(10_000_000.0)), None);
        q.finish_proc_pass();
        assert!(!q.prev_proc_time.contains_key(&4242));
        assert!(q.prev_proc_time.contains_key(&7777));
        assert!(q.prev_proc_time.capacity() >= 128 && q.scratch_proc_time.capacity() >= 128);
    }

    #[test]
    fn flush_interval_batches_at_ten_seconds() {
        let t0 = Instant::now();
        assert!(!should_flush(t0, t0 + Duration::from_secs(1)));
        assert!(!should_flush(t0, t0 + Duration::from_secs(9)));
        assert!(should_flush(t0, t0 + Duration::from_secs(10)));
        assert!(should_flush(t0, t0 + Duration::from_secs(15)));
    }
}

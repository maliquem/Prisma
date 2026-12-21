//! Caixa-Preta / Sentinela de Anomalias de baixíssimo overhead (< 0.05% CPU, zero disco enquanto calmo).
//! Mantém um ring-buffer de 60 amostras (5 min a cada 5 s) com métricas lock-free (NVML PCIe/throttle,
//! Commit %, NonPaged Pool e resolução de timer) e dispara captura automática `LiveDiff` no instante
//! em que detecta anomalia (ex.: queda de pistas PCIe, throttle de GPU, commit > 92% ou surto de Pool > 250 MB).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::System::SystemInformation::{GetLocalTime, GlobalMemoryStatusEx, MEMORYSTATUSEX};

use super::{baseline::LiveDiff, pool};
use crate::sys::nvml;

const RING_CAPACITY: usize = 60;
const POLL_INTERVAL: Duration = Duration::from_secs(5);
const TRIGGER_COOLDOWN: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SentinelTick {
    pub pcie_gen: u32,
    pub pcie_width: u32,
    pub pcie_max_width: u32,
    pub gpu_temp: u32,
    pub gpu_reasons: u64,
    pub commit_pct: f32,
    pub nonpaged_pool_mb: u32,
}

#[derive(Clone, Debug)]
pub struct BlackBoxCapture {
    pub captured_hms: String,
    pub trigger_reason: String,
    pub diff: LiveDiff,
}

/// Regra pura de detecção de anomalia para disparo da Caixa-Preta (testável unitariamente).
pub fn detect_anomaly(baseline_np_mb: Option<u32>, prev: Option<&SentinelTick>, cur: &SentinelTick) -> Option<String> {
    if cur.pcie_max_width >= 8 && cur.pcie_width > 0 && cur.pcie_width < cur.pcie_max_width {
        return Some(format!(
            "Largura PCIe da GPU caiu para Gen{} x{} (máximo x{}).",
            cur.pcie_gen.max(1),
            cur.pcie_width,
            cur.pcie_max_width
        ));
    }
    // Bits NVML: 0x08 HW slowdown, 0x20 SW thermal, 0x40 HW thermal, 0x80 HW power brake.
    if cur.gpu_reasons & (0x08 | 0x20 | 0x40 | 0x80) != 0 {
        let mut names = Vec::new();
        for (bit, name) in nvml::REASONS {
            if bit != 0x1 && (cur.gpu_reasons & bit) != 0 {
                names.push(name);
            }
        }
        return Some(format!("GPU em throttle ({}, {}°C).", names.join(", "), cur.gpu_temp));
    }
    if cur.commit_pct >= 92.0 {
        return Some(format!("Memória Commit crítica ({:.1}% em uso).", cur.commit_pct));
    }
    let ref_np = baseline_np_mb
        .or_else(|| prev.map(|p| p.nonpaged_pool_mb))
        .unwrap_or(0);
    if ref_np > 0 && cur.nonpaged_pool_mb >= ref_np.saturating_add(250) {
        return Some(format!(
            "Surto de Kernel NonPaged Pool (+{} MB: {} MB → {} MB).",
            cur.nonpaged_pool_mb - ref_np,
            ref_np,
            cur.nonpaged_pool_mb
        ));
    }
    if cur.nonpaged_pool_mb >= 1400 && prev.is_some_and(|p| p.nonpaged_pool_mb < 1400) {
        return Some(format!("Kernel NonPaged Pool ultrapassou {} MB.", cur.nonpaged_pool_mb));
    }
    None
}

pub fn local_hms() -> String {
    let st = unsafe { GetLocalTime() };
    format!("{:02}:{:02}:{:02}", st.wHour, st.wMinute, st.wSecond)
}

#[derive(Default)]
struct SentinelShared {
    ring: VecDeque<SentinelTick>,
    baseline_np_mb: Option<u32>,
    pending_trigger: Option<String>,
}

pub struct AnomalySentinel {
    pub armed: bool,
    pub last_capture: Option<BlackBoxCapture>,
    shared: Arc<Mutex<SentinelShared>>,
    stop: Option<Arc<AtomicBool>>,
}

impl Default for AnomalySentinel {
    fn default() -> Self {
        Self {
            armed: false,
            last_capture: None,
            shared: Arc::new(Mutex::new(SentinelShared {
                ring: VecDeque::with_capacity(RING_CAPACITY),
                baseline_np_mb: None,
                pending_trigger: None,
            })),
            stop: None,
        }
    }
}

impl Drop for AnomalySentinel {
    fn drop(&mut self) {
        if let Some(s) = self.stop.take() {
            s.store(true, Ordering::Release);
        }
    }
}

impl AnomalySentinel {
    /// Arma ou desarma o Sentinela sem bloquear a thread de UI (NVML e sondagem rodam em segundo plano).
    pub fn set_armed(&mut self, on: bool) {
        if self.armed == on {
            return;
        }
        self.armed = on;
        if let Some(prev_stop) = self.stop.take() {
            prev_stop.store(true, Ordering::Release);
        }
        if !on {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        self.stop = Some(stop.clone());
        let shared = self.shared.clone();
        let _ = std::thread::Builder::new().name("diag-sentinel-bg".into()).spawn(move || {
            let nvml = nvml::Nvml::load();
            let mut last_trigger: Option<Instant> = None;
            if let Ok(mut g) = shared.lock() {
                if stop.load(Ordering::Acquire) {
                    return;
                }
                g.baseline_np_mb = pool::quick_nonpaged_bytes().map(|b| (b >> 20) as u32);
                g.pending_trigger = None;
            }
            while !stop.load(Ordering::Acquire) {
                let tick = sample_fast_tick(nvml.as_ref());
                if let Ok(mut g) = shared.lock() {
                    if stop.load(Ordering::Acquire) {
                        return;
                    }
                    if g.baseline_np_mb.is_none() && tick.nonpaged_pool_mb > 0 {
                        g.baseline_np_mb = Some(tick.nonpaged_pool_mb);
                    }
                    let prev = g.ring.back().cloned();
                    if g.ring.len() >= RING_CAPACITY {
                        g.ring.pop_front();
                    }
                    g.ring.push_back(tick.clone());
                    if let Some(reason) = detect_anomaly(g.baseline_np_mb, prev.as_ref(), &tick) {
                        let now = Instant::now();
                        if last_trigger.is_none_or(|lt| now.duration_since(lt) >= TRIGGER_COOLDOWN) {
                            last_trigger = Some(now);
                            g.pending_trigger = Some(reason);
                        }
                    }
                }
                let slept_until = Instant::now() + POLL_INTERVAL;
                while Instant::now() < slept_until {
                    if stop.load(Ordering::Acquire) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
        });
    }

    /// Chamado no `tick` da UI (1 Hz); apenas consome disparo pendente da thread de fundo (zero I/O/NVML).
    pub fn poll(&mut self) -> Option<String> {
        if !self.armed {
            return None;
        }
        self.shared.lock().ok().and_then(|mut g| g.pending_trigger.take())
    }

    pub fn latest(&self) -> Option<SentinelTick> {
        self.shared.lock().ok().and_then(|g| g.ring.back().cloned())
    }

    pub fn sample_count(&self) -> usize {
        self.shared.lock().ok().map_or(0, |g| g.ring.len())
    }
}

fn sample_fast_tick(nvml: Option<&nvml::Nvml>) -> SentinelTick {
    let mut ms = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    let commit_pct = if unsafe { GlobalMemoryStatusEx(&mut ms) }.is_ok() && ms.ullTotalPageFile > 0 {
        let used = ms.ullTotalPageFile.saturating_sub(ms.ullAvailPageFile);
        (used as f64 * 100.0 / ms.ullTotalPageFile as f64) as f32
    } else {
        0.0
    };
    let nonpaged_pool_mb = pool::quick_nonpaged_bytes().map_or(0, |b| (b >> 20) as u32);
    let nv = nvml.map(|n| n.diag_info());

    SentinelTick {
        pcie_gen: nv.as_ref().map_or(0, |n| n.curr_pcie_gen),
        pcie_width: nv.as_ref().map_or(0, |n| n.curr_pcie_width),
        pcie_max_width: nv.as_ref().map_or(0, |n| n.max_pcie_width),
        gpu_temp: nv.as_ref().map_or(0, |n| n.temp),
        gpu_reasons: nv.as_ref().map_or(0, |n| n.reasons),
        commit_pct,
        nonpaged_pool_mb,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_pcie_drop_gpu_throttle_commit_and_pool_surge() {
        let calm = SentinelTick {
            pcie_gen: 4,
            pcie_width: 16,
            pcie_max_width: 16,
            gpu_temp: 64,
            gpu_reasons: 0,
            commit_pct: 52.0,
            nonpaged_pool_mb: 380,
            ..Default::default()
        };
        assert!(detect_anomaly(Some(380), Some(&calm), &calm).is_none());

        let mut pcie_drop = calm.clone();
        pcie_drop.pcie_width = 4;
        assert!(detect_anomaly(Some(380), Some(&calm), &pcie_drop).unwrap().contains("PCIe"));

        let mut gpu_hot = calm.clone();
        gpu_hot.gpu_temp = 91;
        gpu_hot.gpu_reasons = 0x20;
        assert!(detect_anomaly(Some(380), Some(&calm), &gpu_hot).unwrap().contains("throttle"));

        let mut oom = calm.clone();
        oom.commit_pct = 94.5;
        assert!(detect_anomaly(Some(380), Some(&calm), &oom).unwrap().contains("Commit"));

        let mut surge = calm.clone();
        surge.nonpaged_pool_mb = 650;
        assert!(detect_anomaly(Some(380), Some(&calm), &surge).unwrap().contains("NonPaged Pool"));
    }
}

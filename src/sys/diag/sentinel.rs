//! Caixa-Preta / Sentinela de Anomalias de baixíssimo overhead (< 0.05% CPU, zero disco enquanto calmo).
//! Mantém um ring-buffer de 60 amostras (5 min a cada 5 s) com métricas lock-free (NVML PCIe/throttle,
//! Commit %, NonPaged Pool e resolução de timer) e dispara captura automática `LiveDiff` no instante
//! em que detecta anomalia (ex.: queda de pistas PCIe, throttle de GPU, commit > 92% ou surto de Pool > 250 MB).

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use windows::Win32::System::SystemInformation::{GetLocalTime, GlobalMemoryStatusEx, MEMORYSTATUSEX};

use super::{baseline::LiveDiff, collect, pool};
use crate::sys::nvml;

const RING_CAPACITY: usize = 60;
const POLL_INTERVAL: Duration = Duration::from_secs(5);
const TRIGGER_COOLDOWN: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, Default, PartialEq)]
#[allow(dead_code)]
pub struct SentinelTick {
    pub timestamp_ms: i64,
    pub pcie_gen: u32,
    pub pcie_width: u32,
    pub pcie_max_width: u32,
    pub gpu_temp: u32,
    pub gpu_reasons: u64,
    pub commit_pct: f32,
    pub nonpaged_pool_mb: u32,
    pub timer_res_100ns: Option<u32>,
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
            "Largura PCIe da GPU caiu para x{} (máximo x{}).",
            cur.pcie_width, cur.pcie_max_width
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

pub struct AnomalySentinel {
    pub armed: bool,
    pub ring: VecDeque<SentinelTick>,
    pub baseline_np_mb: Option<u32>,
    #[allow(dead_code)]
    pub last_trigger_reason: Option<String>,
    pub last_capture: Option<BlackBoxCapture>,
    last_poll: Option<Instant>,
    last_trigger: Option<Instant>,
    nvml: Option<nvml::Nvml>,
    nvml_loaded: bool,
}

impl Default for AnomalySentinel {
    fn default() -> Self {
        Self {
            armed: false,
            ring: VecDeque::with_capacity(RING_CAPACITY),
            baseline_np_mb: None,
            last_trigger_reason: None,
            last_capture: None,
            last_poll: None,
            last_trigger: None,
            nvml: None,
            nvml_loaded: false,
        }
    }
}

impl AnomalySentinel {
    pub fn set_armed(&mut self, on: bool) {
        if self.armed == on {
            return;
        }
        self.armed = on;
        if on {
            self.last_poll = None;
            self.baseline_np_mb = pool::quick_nonpaged_bytes().map(|b| (b >> 20) as u32);
            if !self.nvml_loaded {
                self.nvml = nvml::Nvml::load();
                self.nvml_loaded = true;
            }
        } else {
            self.nvml = None;
            self.nvml_loaded = false;
        }
    }

    /// Chamado no `tick` (1 Hz); só amostra a cada 5 s quando armado.
    /// Devolve `Some(motivo)` quando deve disparar captura automática de `LiveDiff`.
    pub fn poll(&mut self) -> Option<String> {
        if !self.armed {
            return None;
        }
        let now = Instant::now();
        if let Some(lp) = self.last_poll {
            if now.duration_since(lp) < POLL_INTERVAL {
                return None;
            }
        }
        self.last_poll = Some(now);

        let tick = self.sample_fast_tick();
        if self.baseline_np_mb.is_none() && tick.nonpaged_pool_mb > 0 {
            self.baseline_np_mb = Some(tick.nonpaged_pool_mb);
        }
        let prev = self.ring.back().cloned();
        if self.ring.len() >= RING_CAPACITY {
            self.ring.pop_front();
        }
        self.ring.push_back(tick.clone());

        let reason = detect_anomaly(self.baseline_np_mb, prev.as_ref(), &tick)?;
        if let Some(lt) = self.last_trigger {
            if now.duration_since(lt) < TRIGGER_COOLDOWN {
                return None;
            }
        }
        self.last_trigger = Some(now);
        self.last_trigger_reason = Some(reason.clone());
        Some(reason)
    }

    pub fn latest(&self) -> Option<&SentinelTick> {
        self.ring.back()
    }

    fn sample_fast_tick(&self) -> SentinelTick {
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
        let timer_res_100ns = collect::current_timer_resolution_100ns();
        let nv = self.nvml.as_ref().map(|n| n.diag_info());

        SentinelTick {
            timestamp_ms: collect::now_epoch_ms(),
            pcie_gen: nv.as_ref().map_or(0, |n| n.curr_pcie_gen),
            pcie_width: nv.as_ref().map_or(0, |n| n.curr_pcie_width),
            pcie_max_width: nv.as_ref().map_or(0, |n| n.max_pcie_width),
            gpu_temp: nv.as_ref().map_or(0, |n| n.temp),
            gpu_reasons: nv.as_ref().map_or(0, |n| n.reasons),
            commit_pct,
            nonpaged_pool_mb,
            timer_res_100ns,
        }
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

//! Camada 4 — Modo "Sintoma ao Vivo" (comparador objetivo Bom vs Ruim, sem IA)
//! e comparador `Antes → Depois` pós-reparo.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::*;
use crate::sys::{events, nvml};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct LiveBaseline {
    pub saved_at_ms: i64,
    pub pcie_gen: u32,
    pub pcie_width: u32,
    pub gpu_mhz: u32,
    pub gpu_watts: f32,
    pub gpu_temp: u32,
    pub cpu_perf_pct: f32,
    pub cpu_dpc_pct: f32,
    pub cpu_int_pct: f32,
    pub pool_nonpaged_bytes: u64,
    pub pool_paged_bytes: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct LiveSample {
    pub captured_at_ms: i64,
    pub pcie_gen: u32,
    pub pcie_max_gen: u32,
    pub pcie_width: u32,
    pub pcie_max_width: u32,
    pub gpu_name: String,
    pub gpu_mhz: u32,
    pub gpu_max_mhz: u32,
    pub gpu_watts: f32,
    pub gpu_temp: u32,
    pub gpu_util: f32,
    pub gpu_reasons: u64,
    pub cpu_usage_pct: f32,
    pub cpu_perf_pct: f32,
    pub cpu_perf_limit_pct: f32,
    pub cpu_dpc_pct: f32,
    pub cpu_int_pct: f32,
    pub cpu_temp: Option<f32>,
    pub pool_nonpaged_bytes: u64,
    pub pool_paged_bytes: u64,
    #[serde(default)]
    pub pool_nonpaged_delta_bytes: i64,
    pub top_pool_tags: Vec<pool::PoolTagEntry>,
    pub top_procs: Vec<ProcLeakSnap>,
    pub recent_events_3m: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct LiveDeviation {
    pub severity: Severity,
    pub metric: String,
    pub before: String,
    pub now: String,
    pub note: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct LiveDiff {
    pub has_baseline: bool,
    pub sample: LiveSample,
    pub deviations: Vec<LiveDeviation>,
    /// True quando não há pico de CPU/DPC mas o usuário relatou sintoma (orienta teste `Win+Ctrl+Shift+B`).
    pub suggest_gpu_reset_test: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct ReportDelta {
    pub label: String,
    pub before: String,
    pub after: String,
    pub improved: bool,
}

pub fn baseline_path() -> PathBuf {
    crate::config::data_dir().join("diag_baseline.json")
}

pub fn load_baseline() -> Option<LiveBaseline> {
    std::fs::read_to_string(baseline_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
}

/// Salva automaticamente o baseline quando uma varredura termina sem achados `Crítico`.
pub fn save_if_healthy(rep: &DiagReport) {
    if rep.counts.critico > 0 {
        return;
    }
    let b = LiveBaseline {
        saved_at_ms: rep.snapshot.collected_at_ms,
        pcie_gen: rep.snapshot.video.nvml.as_ref().map_or(0, |n| n.curr_pcie_gen),
        pcie_width: rep.snapshot.video.nvml.as_ref().map_or(0, |n| n.curr_pcie_width),
        gpu_mhz: rep.snapshot.video.nvml.as_ref().map_or(0, |n| n.mhz),
        gpu_watts: rep.snapshot.video.nvml.as_ref().map_or(0.0, |n| n.watts),
        gpu_temp: rep.snapshot.video.nvml.as_ref().map_or(0, |n| n.temp),
        cpu_perf_pct: rep.snapshot.cpu.perf_pct,
        cpu_dpc_pct: rep.snapshot.cpu.dpc_pct,
        cpu_int_pct: rep.snapshot.cpu.interrupt_pct,
        pool_nonpaged_bytes: rep.snapshot.memory.pool.nonpaged_bytes,
        pool_paged_bytes: rep.snapshot.memory.pool.paged_bytes,
    };
    let p = baseline_path();
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(json) = serde_json::to_string_pretty(&b) {
        let _ = crate::config::write_safe(&p, json.as_bytes());
    }
}

/// Captura instantânea de ~3 s para o Modo "Sintoma ao Vivo" (CPU PDH, taxa de Kernel Pool e CPU por processo em paralelo).
pub fn capture_live() -> LiveDiff {
    let h_pool = std::thread::spawn(|| pool::collect_with_interval(2400));
    let h_procs = std::thread::spawn(|| collect::sample_process_cpu_and_leaks(2400));
    let cpu = collect::sample_cpu_pdh(2400);
    let nv = nvml::Nvml::load().map(|n| n.diag_info());
    let pool_s = h_pool.join().unwrap_or_default();
    let mut top_procs = h_procs.join().unwrap_or_default();
    top_procs.truncate(5);

    // Eventos dos últimos 3 minutos (180_000 ms).
    let x_sys = "*[System[(\
        Provider[@Name='nvlddmkm'] or Provider[@Name='Display'] or Provider[@Name='disk'] or \
        Provider[@Name='storahci'] or Provider[@Name='stornvme'] or \
        Provider[@Name='Microsoft-Windows-WHEA-Logger'] or \
        Provider[@Name='Microsoft-Windows-Kernel-Processor-Power'] or \
        Provider[@Name='Microsoft-Windows-Kernel-PnP']\
    ) and TimeCreated[timediff(@SystemTime) <= 180000]]]";
    let mut recent: Vec<String> = events::query_channel("System", x_sys, 15)
        .into_iter()
        .map(|e| format!("{} {} (ID {}): {}", e.time, e.provider, e.id, e.data.chars().take(70).collect::<String>()))
        .collect();
    let ntfs_3m = events::query_channel(
        "Microsoft-Windows-Ntfs/Operational",
        "*[System[(EventID=147) and TimeCreated[timediff(@SystemTime) <= 180000]]]",
        10,
    );
    for e in ntfs_3m {
        let vol = e.field("VolumeName").unwrap_or("");
        let ms = e.field("LatencyMs").unwrap_or("");
        recent.push(format!("{} Ntfs 147 em `{vol}` ({ms} ms)", e.time));
    }

    let sample = LiveSample {
        captured_at_ms: collect::now_epoch_ms(),
        pcie_gen: nv.as_ref().map_or(0, |n| n.curr_pcie_gen),
        pcie_max_gen: nv.as_ref().map_or(0, |n| n.max_pcie_gen),
        pcie_width: nv.as_ref().map_or(0, |n| n.curr_pcie_width),
        pcie_max_width: nv.as_ref().map_or(0, |n| n.max_pcie_width),
        gpu_name: nv.as_ref().map_or_else(String::new, |n| n.name.clone()),
        gpu_mhz: nv.as_ref().map_or(0, |n| n.mhz),
        gpu_max_mhz: nv.as_ref().map_or(0, |n| n.max_mhz),
        gpu_watts: nv.as_ref().map_or(0.0, |n| n.watts),
        gpu_temp: nv.as_ref().map_or(0, |n| n.temp),
        gpu_util: nv.as_ref().map_or(0.0, |n| n.util),
        gpu_reasons: nv.as_ref().map_or(0, |n| n.reasons),
        cpu_usage_pct: cpu.usage_pct,
        cpu_perf_pct: cpu.perf_pct,
        cpu_perf_limit_pct: cpu.perf_limit_pct,
        cpu_dpc_pct: cpu.dpc_pct,
        cpu_int_pct: cpu.interrupt_pct,
        cpu_temp: cpu.temp_c,
        pool_nonpaged_bytes: pool_s.nonpaged_bytes,
        pool_paged_bytes: pool_s.paged_bytes,
        pool_nonpaged_delta_bytes: pool_s.nonpaged_delta_bytes,
        top_pool_tags: pool_s.top_nonpaged.into_iter().take(5).collect(),
        top_procs,
        recent_events_3m: recent,
    };

    let base = load_baseline();
    diff_live(base.as_ref(), sample)
}

/// Função pura: compara `Baseline → Agora` destacando apenas desvios reais.
pub fn diff_live(baseline: Option<&LiveBaseline>, now: LiveSample) -> LiveDiff {
    use crate::i18n::tr;
    let mut devs = Vec::new();
    let mb = |b: u64| format!("{:.0} MB", b as f64 / (1024.0 * 1024.0));

    // 1) PCIe link width / gen
    let ref_w = baseline.map_or(now.pcie_max_width, |b| b.pcie_width.max(now.pcie_max_width));
    let ref_g = baseline.map_or(now.pcie_max_gen, |b| b.pcie_gen);
    if ref_w >= 8 && now.pcie_width > 0 && now.pcie_width < ref_w {
        devs.push(LiveDeviation {
            severity: Severity::Critico,
            metric: tr("Link PCIe da GPU").into_owned(),
            before: format!("PCIe {}.0 x{}", ref_g.max(1), ref_w),
            now: format!("PCIe {}.0 x{}", now.pcie_gen, now.pcie_width),
            note: tr("Largura PCIe caiu — problema físico/slot/riser ou negociação do barramento.").into_owned(),
        });
    }

    // 2) CPU % Perf (queda brusca)
    let base_perf = baseline.map_or(95.0, |b| b.cpu_perf_pct.max(80.0));
    if now.cpu_perf_pct > 0.0 && now.cpu_perf_pct < 50.0 && base_perf - now.cpu_perf_pct >= 25.0 {
        devs.push(LiveDeviation {
            severity: Severity::Critico,
            metric: tr("Desempenho da CPU (% Perf)").into_owned(),
            before: format!("{base_perf:.0}%"),
            now: format!("{:.0}%", now.cpu_perf_pct),
            note: tr("CPU limitada por PROCHOT, temperatura ou plano de energia.").into_owned(),
        });
    }

    // 3) DPC / Interrupt spike
    let base_dpc = baseline.map_or(1.0, |b| b.cpu_dpc_pct);
    if now.cpu_dpc_pct >= 5.0 || (now.cpu_dpc_pct - base_dpc >= 4.0 && now.cpu_dpc_pct >= 3.0) {
        devs.push(LiveDeviation {
            severity: Severity::Alto,
            metric: tr("Latência DPC").into_owned(),
            before: format!("{base_dpc:.1}%"),
            now: format!("{:.1}%", now.cpu_dpc_pct),
            note: tr("Pico de DPC em driver de kernel causando travamentos e engasgos (se usa mouse 4000/8000 Hz, teste reduzir para 1000 Hz / conferir usbxhci.sys).").into_owned(),
        });
    }
    let base_int = baseline.map_or(1.0, |b| b.cpu_int_pct);
    if now.cpu_int_pct >= 5.0 {
        devs.push(LiveDeviation {
            severity: Severity::Alto,
            metric: tr("Interrupções (ISR)").into_owned(),
            before: format!("{base_int:.1}%"),
            now: format!("{:.1}%", now.cpu_int_pct),
            note: tr("Tempestade de interrupções de hardware/driver (verifique mouse 4K/8KHz, USB, rede e áudio).").into_owned(),
        });
    }

    // 4) Kernel NonPaged Pool (nível ou crescimento contínuo)
    let base_np = baseline.map_or(500 << 20, |b| b.pool_nonpaged_bytes.max(256 << 20));
    if now.pool_nonpaged_bytes > (900 << 20)
        || now.pool_nonpaged_bytes > base_np.saturating_add(400 << 20)
        || now.pool_nonpaged_delta_bytes > (16 << 20)
    {
        let top = now
            .top_pool_tags
            .first()
            .map_or_else(String::new, |t| format!(" (`{}` · {})", t.tag, t.driver));
        devs.push(LiveDeviation {
            severity: Severity::Alto,
            metric: tr("Kernel NonPaged Pool").into_owned(),
            before: mb(base_np),
            now: format!("{}{top}", mb(now.pool_nonpaged_bytes)),
            note: tr("Memória de kernel inflada acima do normal.").into_owned(),
        });
    }

    // 5) GPU Thermal / Power throttle reasons
    if now.gpu_reasons & (0x20 | 0x40 | 0x8 | 0x80) != 0 {
        let mut r = Vec::new();
        for (bit, name) in nvml::REASONS {
            if bit != 0x1 && (now.gpu_reasons & bit) != 0 {
                r.push(name);
            }
        }
        devs.push(LiveDeviation {
            severity: Severity::Alto,
            metric: tr("Limitação na GPU").into_owned(),
            before: tr("Sem throttle").into_owned(),
            now: format!("{} ({}°C · {:.0} W)", r.join(", "), now.gpu_temp, now.gpu_watts),
            note: tr("A GPU reduziu clock por proteção térmica ou de energia.").into_owned(),
        });
    }

    // 6) Eventos nos últimos 3 minutos
    if !now.recent_events_3m.is_empty() {
        devs.push(LiveDeviation {
            severity: Severity::Alto,
            metric: tr("Eventos nos últimos 3 min").into_owned(),
            before: "0".into(),
            now: tr("{} evento(s)").replacen("{}", &now.recent_events_3m.len().to_string(), 1),
            note: now.recent_events_3m[0].clone(),
        });
    }

    let cpu_or_dpc_bad = devs.iter().any(|d| d.metric.contains("CPU") || d.metric.contains("DPC") || d.metric.contains("ISR"));
    let suggest_gpu_reset_test = !cpu_or_dpc_bad;

    LiveDiff {
        has_baseline: baseline.is_some(),
        sample: now,
        deviations: devs,
        suggest_gpu_reset_test,
    }
}

/// Compara relatório anterior vs revalidação (`Antes → Depois`).
pub fn diff_reports(before: &DiagReport, after: &DiagReport) -> Vec<ReportDelta> {
    let mut out = Vec::new();
    let bad_before = before.counts.critico + before.counts.alto + before.counts.medio;
    let bad_after = after.counts.critico + after.counts.alto + after.counts.medio;
    let crit_lbl = crate::i18n::tr("crítico");
    out.push(ReportDelta {
        label: "Alertas ativos".into(),
        before: format!("{bad_before} ({} {crit_lbl})", before.counts.critico),
        after: format!("{bad_after} ({} {crit_lbl})", after.counts.critico),
        improved: bad_after < bad_before,
    });

    let c_free = |r: &DiagReport| {
        r.snapshot
            .storage
            .disks
            .iter()
            .flat_map(|d| d.volumes.iter())
            .find(|v| v.letter.eq_ignore_ascii_case(&'C'))
            .map(|v| v.free_bytes)
    };
    if let (Some(b), Some(a)) = (c_free(before), c_free(after)) {
        if b.abs_diff(a) >= (50 << 20) {
            out.push(ReportDelta {
                label: "Espaço livre em C:".into(),
                before: format!("{:.1} GB", b as f64 / (1024.0 * 1024.0 * 1024.0)),
                after: format!("{:.1} GB", a as f64 / (1024.0 * 1024.0 * 1024.0)),
                improved: a > b,
            });
        }
    }

    let np_b = before.snapshot.memory.pool.nonpaged_bytes;
    let np_a = after.snapshot.memory.pool.nonpaged_bytes;
    if np_b.abs_diff(np_a) >= (32 << 20) {
        out.push(ReportDelta {
            label: "Kernel NonPaged Pool".into(),
            before: format!("{:.0} MB", np_b as f64 / (1024.0 * 1024.0)),
            after: format!("{:.0} MB", np_a as f64 / (1024.0 * 1024.0)),
            improved: np_a < np_b,
        });
    }

    if let (Some(b), Some(a)) = (&before.snapshot.video.nvml, &after.snapshot.video.nvml) {
        if b.curr_pcie_width != a.curr_pcie_width || b.curr_pcie_gen != a.curr_pcie_gen {
            out.push(ReportDelta {
                label: "Link PCIe GPU".into(),
                before: format!("Gen {} x{}", b.curr_pcie_gen, b.curr_pcie_width),
                after: format!("Gen {} x{}", a.curr_pcie_gen, a.curr_pcie_width),
                improved: a.curr_pcie_width > b.curr_pcie_width || a.curr_pcie_gen > b.curr_pcie_gen,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_diff_highlights_pcie_cpu_dpc_and_pool_regressions() {
        let base = LiveBaseline {
            pcie_gen: 4,
            pcie_width: 16,
            cpu_perf_pct: 108.0,
            cpu_dpc_pct: 0.4,
            pool_nonpaged_bytes: 450 << 20,
            ..Default::default()
        };
        let now = LiveSample {
            pcie_gen: 1,
            pcie_max_gen: 4,
            pcie_width: 1,
            pcie_max_width: 16,
            cpu_perf_pct: 14.0,
            cpu_dpc_pct: 24.0,
            pool_nonpaged_bytes: 3_100 << 20,
            top_pool_tags: vec![pool::PoolTagEntry {
                tag: "#FCI".into(),
                driver: "Bitdefender File Cache (atc.sys)".into(),
                ..Default::default()
            }],
            recent_events_3m: vec!["nvlddmkm 153 há 40s".into()],
            ..Default::default()
        };
        let d = diff_live(Some(&base), now);
        assert!(d.has_baseline);
        assert!(d.deviations.iter().any(|x| x.metric.contains("PCIe") && x.now.contains("x1")));
        assert!(d.deviations.iter().any(|x| x.metric.contains("CPU")));
        assert!(d.deviations.iter().any(|x| x.metric.contains("DPC")));
        assert!(d.deviations.iter().any(|x| x.metric.contains("Pool") && x.now.contains("#FCI")));
        assert!(!d.suggest_gpu_reset_test);
    }

    #[test]
    fn live_diff_suggests_gpu_reset_when_cpu_and_dpc_are_normal() {
        let base = LiveBaseline { pcie_gen: 4, pcie_width: 16, cpu_perf_pct: 100.0, cpu_dpc_pct: 0.5, pool_nonpaged_bytes: 400 << 20, ..Default::default() };
        let now = LiveSample { pcie_gen: 4, pcie_max_gen: 4, pcie_width: 16, pcie_max_width: 16, cpu_perf_pct: 100.0, cpu_dpc_pct: 0.6, pool_nonpaged_bytes: 410 << 20, ..Default::default() };
        let d = diff_live(Some(&base), now);
        assert!(d.deviations.is_empty());
        assert!(d.suggest_gpu_reset_test);
    }
}

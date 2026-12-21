//! Histórico longitudinal de saúde do PC (`%APPDATA%\Prisma\diag_history.json`)
//! com deduplicação de 10 min, teto de 90 amostras e detector de regressões progressivas.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::{DiagReport, Severity};

const MAX_HISTORY_ENTRIES: usize = 90;
const DEDUP_WINDOW_MS: i64 = 10 * 60 * 1000;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct HealthHistoryPoint {
    #[serde(default)]
    pub timestamp_ms: i64,
    #[serde(default)]
    pub score: i32,
    #[serde(default)]
    pub critico: usize,
    #[serde(default)]
    pub alto: usize,
    #[serde(default)]
    pub medio: usize,
    #[serde(default)]
    pub c_free_gb: Option<f32>,
    #[serde(default)]
    pub nonpaged_pool_mb: u32,
    #[serde(default)]
    pub last_boot_ms: Option<u64>,
    #[serde(default)]
    pub last_shutdown_ms: Option<u64>,
    #[serde(default)]
    pub worst_ssd_life_pct: Option<u32>,
    #[serde(default)]
    pub total_media_errors: u64,
    #[serde(default)]
    pub pcie_width: u32,
    #[serde(default)]
    pub collect_duration_ms: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct TrendAlert {
    #[serde(default)]
    pub severity: Severity,
    #[serde(default)]
    pub metric: String,
    #[serde(default)]
    pub detail: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct HealthTrend {
    #[serde(default)]
    pub entries: Vec<HealthHistoryPoint>,
    #[serde(default)]
    pub score_delta: Option<i32>,
    #[serde(default)]
    pub regressions: Vec<TrendAlert>,
}

pub fn history_path() -> PathBuf {
    crate::config::data_dir().join("diag_history.json")
}

pub fn compute_score(rep: &DiagReport) -> i32 {
    (100i32
        - rep.counts.critico as i32 * 18
        - rep.counts.alto as i32 * 9
        - rep.counts.medio as i32 * 4)
        .clamp(12, 100)
}

pub fn point_from_report(rep: &DiagReport) -> HealthHistoryPoint {
    let c_free_gb = rep
        .snapshot
        .storage
        .disks
        .iter()
        .flat_map(|d| d.volumes.iter())
        .find(|v| v.letter.eq_ignore_ascii_case(&'C'))
        .map(|v| (v.free_bytes as f64 / (1024.0 * 1024.0 * 1024.0)) as f32);

    let worst_ssd_life_pct = rep
        .snapshot
        .storage
        .disks
        .iter()
        .filter(|d| d.ssd)
        .filter_map(|d| d.smart_life_pct)
        .min();

    let total_media_errors: u64 = rep
        .snapshot
        .storage
        .disks
        .iter()
        .map(|d| d.smart_media_errors.saturating_add(d.smart_uncorrectable))
        .fold(0u64, |acc, v| acc.saturating_add(v));

    let pcie_width = rep
        .snapshot
        .video
        .nvml
        .as_ref()
        .map(|n| n.curr_pcie_width)
        .filter(|&w| w > 0)
        .or_else(|| rep.snapshot.pcie_devices.iter().find(|p| p.is_gpu).map(|p| p.current_width))
        .unwrap_or(0);

    HealthHistoryPoint {
        timestamp_ms: rep.snapshot.collected_at_ms,
        score: compute_score(rep),
        critico: rep.counts.critico,
        alto: rep.counts.alto,
        medio: rep.counts.medio,
        c_free_gb,
        nonpaged_pool_mb: (rep.snapshot.memory.pool.nonpaged_bytes >> 20) as u32,
        last_boot_ms: rep.snapshot.timeline.last_boot_ms,
        last_shutdown_ms: rep.snapshot.timeline.last_shutdown_ms,
        worst_ssd_life_pct,
        total_media_errors,
        pcie_width,
        collect_duration_ms: rep.snapshot.collect_duration_ms,
    }
}

/// Adiciona um ponto aplicando deduplicação de 10 min e limite de 90 amostras (função pura para testes).
pub fn append_point(list: &mut Vec<HealthHistoryPoint>, pt: HealthHistoryPoint) {
    if let Some(last) = list.last_mut() {
        if pt.timestamp_ms >= last.timestamp_ms && (pt.timestamp_ms - last.timestamp_ms) <= DEDUP_WINDOW_MS {
            *last = pt;
            return;
        }
    }
    list.push(pt);
    if list.len() > MAX_HISTORY_ENTRIES {
        let drop_n = list.len() - MAX_HISTORY_ENTRIES;
        list.drain(0..drop_n);
    }
}

/// Analisa tendências longitudinais e regressões progressivas a partir do histórico ordenado.
pub fn analyze_trends(points: &[HealthHistoryPoint]) -> HealthTrend {
    let entries = points.to_vec();
    if points.len() < 2 {
        return HealthTrend {
            entries,
            score_delta: None,
            regressions: Vec::new(),
        };
    }

    let first = &points[0];
    let latest = &points[points.len() - 1];
    let score_delta = Some(latest.score - first.score);
    let mut regressions = Vec::new();

    // 1) Queda de largura PCIe comparada ao maior valor histórico já visto.
    let peak_pcie = points.iter().map(|p| p.pcie_width).max().unwrap_or(0);
    if peak_pcie >= 8 && latest.pcie_width > 0 && latest.pcie_width < peak_pcie {
        regressions.push(TrendAlert {
            severity: Severity::Critico,
            metric: "Link PCIe da GPU".into(),
            detail: format!("Caiu de x{peak_pcie} no histórico para x{} agora.", latest.pcie_width),
        });
    }

    // 2) Desgaste de SSD ou aumento de erros de mídia.
    let best_ssd_life = points.iter().filter_map(|p| p.worst_ssd_life_pct).max();
    if let (Some(best), Some(now)) = (best_ssd_life, latest.worst_ssd_life_pct) {
        if best >= now + 3 {
            regressions.push(TrendAlert {
                severity: if now <= 20 || best >= now + 8 { Severity::Alto } else { Severity::Medio },
                metric: "Saúde de SSD".into(),
                detail: format!("Vida útil caiu de {best}% para {now}% ao longo do histórico."),
            });
        }
    }
    if latest.total_media_errors > first.total_media_errors {
        regressions.push(TrendAlert {
            severity: Severity::Critico,
            metric: "Erros físicos de mídia".into(),
            detail: format!(
                "Erros de mídia/incorrigíveis subiram de {} para {}.",
                first.total_media_errors, latest.total_media_errors
            ),
        });
    }

    // 3) Boot crescendo progressivamente (+40% e >= +8 s).
    let base_boot = points[..points.len() - 1].iter().filter_map(|p| p.last_boot_ms).min();
    if let (Some(b0), Some(b1)) = (base_boot, latest.last_boot_ms) {
        if b0 > 0 && b1 >= b0.saturating_add(8_000) && (b1 as f64) >= (b0 as f64) * 1.40 {
            regressions.push(TrendAlert {
                severity: Severity::Medio,
                metric: "Tempo de boot".into(),
                detail: format!("Subiu de {:.1} s para {:.1} s.", b0 as f64 / 1000.0, b1 as f64 / 1000.0),
            });
        }
    }

    // 4) Desligamento crescendo progressivamente (+50% e >= +10 s).
    let base_shut = points[..points.len() - 1].iter().filter_map(|p| p.last_shutdown_ms).min();
    if let (Some(s0), Some(s1)) = (base_shut, latest.last_shutdown_ms) {
        if s0 > 0 && s1 >= s0.saturating_add(10_000) && (s1 as f64) >= (s0 as f64) * 1.50 {
            regressions.push(TrendAlert {
                severity: Severity::Medio,
                metric: "Tempo de desligamento".into(),
                detail: format!("Subiu de {:.1} s para {:.1} s.", s0 as f64 / 1000.0, s1 as f64 / 1000.0),
            });
        }
    }

    // 5) Baseline de NonPaged Pool crescendo (>= +350 MB acima da mediana anterior).
    let prev_min_np = points[..points.len() - 1]
        .iter()
        .map(|p| p.nonpaged_pool_mb)
        .filter(|&v| v > 0)
        .min()
        .unwrap_or(0);
    if prev_min_np > 0 && latest.nonpaged_pool_mb >= prev_min_np.saturating_add(350) {
        regressions.push(TrendAlert {
            severity: if latest.nonpaged_pool_mb >= 1200 { Severity::Alto } else { Severity::Medio },
            metric: "Kernel NonPaged Pool".into(),
            detail: format!("Linha base subiu de {prev_min_np} MB para {} MB.", latest.nonpaged_pool_mb),
        });
    }

    // 6) Queda acentuada de espaço livre em C: (>= 25 GB perdidos e abaixo de 35 GB).
    let max_c_free = points[..points.len() - 1]
        .iter()
        .filter_map(|p| p.c_free_gb)
        .fold(0.0f32, f32::max);
    if let Some(now_c) = latest.c_free_gb {
        if max_c_free - now_c >= 25.0 && now_c < 35.0 {
            regressions.push(TrendAlert {
                severity: Severity::Medio,
                metric: "Espaço livre em C:".into(),
                detail: format!("Caiu de {max_c_free:.0} GB para {now_c:.0} GB."),
            });
        }
    }

    // 7) Queda acentuada do índice determinístico (>= 15 pts).
    if latest.score <= first.score - 15 {
        regressions.push(TrendAlert {
            severity: Severity::Alto,
            metric: "Índice de saúde".into(),
            detail: format!("Caiu de {}/100 para {}/100.", first.score, latest.score),
        });
    }

    HealthTrend {
        entries,
        score_delta,
        regressions,
    }
}

pub fn load_entries() -> Vec<HealthHistoryPoint> {
    std::fs::read_to_string(history_path())
        .ok()
        .and_then(|s| serde_json::from_str::<Vec<HealthHistoryPoint>>(&s).ok())
        .unwrap_or_default()
}

pub fn load_trend() -> HealthTrend {
    analyze_trends(&load_entries())
}

/// Registra uma varredura concluída em `diag_history.json` e devolve a análise de tendência atualizada.
pub fn record_report(rep: &DiagReport) -> HealthTrend {
    let mut list = load_entries();
    append_point(&mut list, point_from_report(rep));
    let p = history_path();
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(json) = serde_json::to_string_pretty(&list) {
        let _ = crate::config::write_safe(&p, json.as_bytes());
    }
    analyze_trends(&list)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dedup_within_10_min_and_cap_at_90() {
        let mut list = Vec::new();
        append_point(&mut list, HealthHistoryPoint { timestamp_ms: 1_000_000, score: 95, ..Default::default() });
        append_point(&mut list, HealthHistoryPoint { timestamp_ms: 1_000_000 + 5 * 60_000, score: 92, ..Default::default() });
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].score, 92);

        for i in 1..=105i64 {
            append_point(
                &mut list,
                HealthHistoryPoint {
                    timestamp_ms: 1_000_000 + i * 20 * 60_000,
                    score: 90,
                    ..Default::default()
                },
            );
        }
        assert_eq!(list.len(), MAX_HISTORY_ENTRIES);
    }

    #[test]
    fn detects_progressive_regressions_and_stays_clean_when_stable() {
        let stable = vec![
            HealthHistoryPoint {
                timestamp_ms: 1,
                score: 100,
                c_free_gb: Some(150.0),
                nonpaged_pool_mb: 320,
                last_boot_ms: Some(14_000),
                worst_ssd_life_pct: Some(98),
                pcie_width: 16,
                ..Default::default()
            },
            HealthHistoryPoint {
                timestamp_ms: 1_000_000,
                score: 96,
                c_free_gb: Some(145.0),
                nonpaged_pool_mb: 360,
                last_boot_ms: Some(15_200),
                worst_ssd_life_pct: Some(98),
                pcie_width: 16,
                ..Default::default()
            },
        ];
        let tr_ok = analyze_trends(&stable);
        assert!(tr_ok.regressions.is_empty());
        assert_eq!(tr_ok.score_delta, Some(-4));

        let degraded = vec![
            stable[0].clone(),
            HealthHistoryPoint {
                timestamp_ms: 2_000_000,
                score: 64,
                c_free_gb: Some(22.0),
                nonpaged_pool_mb: 980,
                last_boot_ms: Some(32_000),
                worst_ssd_life_pct: Some(93),
                total_media_errors: 4,
                pcie_width: 4,
                ..Default::default()
            },
        ];
        let tr_bad = analyze_trends(&degraded);
        assert!(tr_bad.regressions.iter().any(|r| r.metric.contains("PCIe") && r.severity == Severity::Critico));
        assert!(tr_bad.regressions.iter().any(|r| r.metric.contains("SSD")));
        assert!(tr_bad.regressions.iter().any(|r| r.metric.contains("mídia") && r.severity == Severity::Critico));
        assert!(tr_bad.regressions.iter().any(|r| r.metric.contains("boot")));
        assert!(tr_bad.regressions.iter().any(|r| r.metric.contains("Pool")));
        assert!(tr_bad.regressions.iter().any(|r| r.metric.contains("C:")));
        assert!(tr_bad.regressions.iter().any(|r| r.metric.contains("Índice")));
    }
}

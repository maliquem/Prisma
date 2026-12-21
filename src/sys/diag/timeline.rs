//! Reconstrução da linha do tempo de desligamento, reinício e boot (últimos 10 ciclos)
//! sem Admin (`System`, `Application`, `Ntfs/Operational`, `VHDMP-Operational`), mais
//! `Diagnostics-Performance/Operational` quando elevado.

use serde::{Deserialize, Serialize};

use crate::sys::events::{self, Event};

const DAY_MS: u64 = 86_400_000;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct NtfsStall {
    pub time: String,
    pub time_ms: i64,
    pub volume: String,
    pub device_model: String,
    pub device_serial: String,
    pub process_name: String,
    pub io_type: String,
    pub latency_ms: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct CycleTimeline {
    pub started_at: String,
    /// Fase 1: Apps/Serviços (`User32 1074` → `EventLog 6006`), em ms.
    pub phase1_apps_ms: Option<u64>,
    /// Fase 2: Kernel/Drivers/Flush (`Kernel-Power 109` → `KP 577` / `KG 13`), em ms.
    pub phase2_kernel_ms: Option<u64>,
    /// Fase 3: Boot Kernel (`Kernel-General 12` → `Wininit 12`), em ms.
    pub phase3_boot_kernel_ms: Option<u64>,
    /// Fase 4: Shell/Logon (`Wininit 12` → `EventLog 6005`), em ms.
    pub phase4_shell_ms: Option<u64>,
    pub total_shutdown_ms: Option<u64>,
    pub total_boot_ms: Option<u64>,
    /// Culpa principal atribuída na Fase 2 (ex.: `Volume flush` em `F:` / `ST3000DM001`).
    pub flush_culprit: Option<NtfsStall>,
    pub vhdmp_delay_ms: Option<u64>,
    /// Maior gap > 5 s na Fase 3 (montagem de volume `Ntfs 98` ou `PnP 219`).
    pub boot_gap_ms: Option<u64>,
    pub boot_gap_target: Option<String>,
    /// Processos/serviços citados na Fase 1 (`winsrvext 100`, `SCM 7043`, `App 1530`).
    pub phase1_blockers: Vec<String>,
    /// Frase pronta com atribuição percentual exata.
    pub attribution: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct TimelineInfo {
    pub cycles: Vec<CycleTimeline>,
    pub last_shutdown_ms: Option<u64>,
    pub last_boot_ms: Option<u64>,
    /// Drivers/serviços citados por `Diagnostics-Performance/Operational` (IDs 101–110 / 201–210, quando elevado).
    #[serde(default)]
    pub diag_perf_culprits: Vec<String>,
}

/// Conjunto de eventos brutos de entrada para reconstrução pura (testável unitariamente).
#[derive(Clone, Debug, Default)]
pub struct TimelineInputs {
    pub system: Vec<Event>,
    pub application: Vec<Event>,
    pub ntfs_147: Vec<NtfsStall>,
    pub vhdmp: Vec<Event>,
    pub diag_perf: Vec<Event>,
}

/// Extrai eventos `Microsoft-Windows-Ntfs/Operational` ID 147 (travamentos de E/S > 30 s).
pub fn parse_ntfs_147(events: &[Event]) -> Vec<NtfsStall> {
    let mut out = Vec::new();
    for e in events {
        if e.id != 147 {
            continue;
        }
        let latency_ms = e
            .field("LatencyMs")
            .or_else(|| e.field("DelayMs"))
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(0);
        let volume = e
            .field("VolumeName")
            .or_else(|| e.field("DriveName"))
            .unwrap_or("")
            .trim()
            .to_string();
        let device_model = e.field("DeviceModel").unwrap_or("").trim().to_string();
        let device_serial = e.field("DeviceSerial").unwrap_or("").trim().to_string();
        let process_name = e.field("ProcessName").unwrap_or("").trim().to_string();
        let io_type = e.field("IoType").or_else(|| e.field("Operation")).unwrap_or("").trim().to_string();
        out.push(NtfsStall {
            time: e.time.clone(),
            time_ms: e.time_ms,
            volume,
            device_model,
            device_serial,
            process_name,
            io_type,
            latency_ms,
        });
    }
    out
}

pub fn query_ntfs_147(days: u64) -> Vec<NtfsStall> {
    let x = format!("*[System[(EventID=147) and TimeCreated[timediff(@SystemTime) <= {}]]]", days * DAY_MS);
    let evs = events::query_channel("Microsoft-Windows-Ntfs/Operational", &x, 200);
    parse_ntfs_147(&evs)
}

fn is_provider(e: &Event, needle: &str) -> bool {
    e.provider.eq_ignore_ascii_case(needle) || e.provider.to_ascii_lowercase().contains(&needle.to_ascii_lowercase())
}

fn format_secs(ms: u64) -> String {
    let s = ms as f64 / 1000.0;
    if s >= 60.0 {
        let mins = (s / 60.0).floor() as u64;
        let rem = s - mins as f64 * 60.0;
        format!("{mins}m{:04.1}s", rem)
    } else {
        format!("{s:.1} s")
    }
}

/// Reconstrói até 10 ciclos de desligamento/boot em ordem cronológica reversa (mais recente primeiro).
pub fn build_timeline(inp: &TimelineInputs) -> TimelineInfo {
    let mut sys = inp.system.clone();
    sys.sort_by_key(|e| e.time_ms);

    let mut app = inp.application.clone();
    app.sort_by_key(|e| e.time_ms);

    let mut vhd = inp.vhdmp.clone();
    vhd.sort_by_key(|e| e.time_ms);

    // Identifica pontos âncora de desligamento (`KP 109` ou `User32 1074`) e boot (`KG 12`).
    let mut cycles: Vec<CycleTimeline> = Vec::new();

    // 1) Desligamentos: cada `Kernel-Power 109` (ou `User32 1074` seguido de `EventLog 6006`).
    let kp109s: Vec<&Event> = sys
        .iter()
        .filter(|e| e.id == 109 && is_provider(e, "Kernel-Power"))
        .collect();

    let kg12s: Vec<&Event> = sys
        .iter()
        .filter(|e| e.id == 12 && is_provider(e, "Kernel-General"))
        .collect();

    // Para cada boot (`KG 12`), tenta emparelhar com o desligamento imediatamente anterior (até 20 min antes).
    let mut used_kp109 = vec![false; kp109s.len()];

    for boot in kg12s.iter().rev().take(10) {
        let mut cyc = CycleTimeline {
            started_at: boot.time.clone(),
            ..Default::default()
        };

        // Procura o `KP 109` mais próximo antes deste boot (até 20 min).
        if let Some((idx, kp109)) = kp109s
            .iter()
            .enumerate()
            .rev()
            .find(|(_, e)| e.time_ms <= boot.time_ms && boot.time_ms - e.time_ms <= 20 * 60_000)
        {
            used_kp109[idx] = true;
            cyc.started_at = kp109.time.clone();

            // Fase 1: `User32 1074` (até 10 min antes do `KP 109`) → `EventLog 6006` (entre 1074 e boot).
            let ev_1074 = sys
                .iter()
                .rev()
                .find(|e| e.id == 1074 && is_provider(e, "User32") && e.time_ms <= kp109.time_ms && kp109.time_ms - e.time_ms <= 10 * 60_000);
            let ev_6006 = sys
                .iter()
                .find(|e| e.id == 6006 && is_provider(e, "EventLog") && e.time_ms >= ev_1074.map_or(kp109.time_ms - 10_000, |a| a.time_ms) && e.time_ms <= boot.time_ms);

            if let (Some(a), Some(b)) = (ev_1074, ev_6006) {
                if b.time_ms >= a.time_ms {
                    let dur = (b.time_ms - a.time_ms) as u64;
                    cyc.phase1_apps_ms = Some(dur);
                    if dur > 30_000 {
                        for ev in sys.iter().filter(|e| e.time_ms >= a.time_ms && e.time_ms <= b.time_ms) {
                            if (ev.id == 100 && is_provider(ev, "winsrvext")) || (ev.id == 7043 && is_provider(ev, "Service Control Manager")) {
                                let label = format!("{} (ID {}): {}", ev.provider, ev.id, ev.data.chars().take(80).collect::<String>());
                                if !cyc.phase1_blockers.contains(&label) {
                                    cyc.phase1_blockers.push(label);
                                }
                            }
                        }
                        for ev in app.iter().filter(|e| e.id == 1530 && e.time_ms >= a.time_ms && e.time_ms <= b.time_ms) {
                            let label = format!("Perfil preso (App 1530): {}", ev.data.chars().take(60).collect::<String>());
                            if !cyc.phase1_blockers.contains(&label) {
                                cyc.phase1_blockers.push(label);
                            }
                        }
                    }
                }
            }

            // Fase 2: `Kernel-Power 109` → `Kernel-Power 577` ou `Kernel-General 13` (até boot).
            let ev_end = sys.iter().find(|e| {
                e.time_ms >= kp109.time_ms
                    && e.time_ms <= boot.time_ms
                    && ((e.id == 577 && is_provider(e, "Kernel-Power")) || (e.id == 13 && is_provider(e, "Kernel-General")))
            });
            if let Some(end) = ev_end {
                let dur = (end.time_ms - kp109.time_ms) as u64;
                cyc.phase2_kernel_ms = Some(dur);
                if dur > 20_000 {
                    let win_lo = kp109.time_ms - 5_000;
                    let win_hi = end.time_ms + 5_000;
                    // Cruza janela `[t109 - 5s, t577 + 5s]` com `Ntfs/Operational 147`.
                    if let Some(stall) = inp
                        .ntfs_147
                        .iter()
                        .filter(|s| s.time_ms >= win_lo && s.time_ms <= win_hi)
                        .max_by_key(|s| s.latency_ms)
                    {
                        cyc.flush_culprit = Some(stall.clone());
                    }
                    // Cruza VHDMP-Operational na mesma janela.
                    let vhd_ev: Vec<&Event> = vhd.iter().filter(|e| e.time_ms >= win_lo && e.time_ms <= win_hi).collect();
                    if vhd_ev.len() >= 2 {
                        let span = (vhd_ev.last().unwrap().time_ms - vhd_ev.first().unwrap().time_ms).max(0) as u64;
                        if span >= 5_000 {
                            cyc.vhdmp_delay_ms = Some(span);
                        }
                    }
                }
            }

            let tot = cyc.phase1_apps_ms.unwrap_or(0) + cyc.phase2_kernel_ms.unwrap_or(0);
            if tot > 0 {
                cyc.total_shutdown_ms = Some(tot);
            }
        }

        // Fase 3: Boot Kernel (`KG 12` → `Wininit 12`, até 10 min depois).
        let wininit = sys
            .iter()
            .find(|e| e.id == 12 && is_provider(e, "Wininit") && e.time_ms >= boot.time_ms && e.time_ms - boot.time_ms <= 10 * 60_000);
        if let Some(wi) = wininit {
            let dur = (wi.time_ms - boot.time_ms) as u64;
            cyc.phase3_boot_kernel_ms = Some(dur);
            if dur > 35_000 {
                // Procura maior gap > 5 s entre eventos `Ntfs 98` (montagem de volume) e `Kernel-PnP 219`.
                let mut boot_evs: Vec<&Event> = sys
                    .iter()
                    .filter(|e| {
                        e.time_ms >= boot.time_ms
                            && e.time_ms <= wi.time_ms
                            && ((e.id == 98 && is_provider(e, "Ntfs")) || (e.id == 219 && is_provider(e, "Kernel-PnP")))
                    })
                    .collect();
                boot_evs.sort_by_key(|e| e.time_ms);
                let mut prev_t = boot.time_ms;
                let mut best_gap = 0u64;
                let mut best_target: Option<String> = None;
                for ev in boot_evs {
                    let gap = (ev.time_ms - prev_t).max(0) as u64;
                    if gap > best_gap && gap > 5_000 {
                        best_gap = gap;
                        let target = if ev.id == 98 {
                            let vol = ev.field("VolumeName").or_else(|| ev.field("DriveName")).unwrap_or(&ev.data);
                            format!("Montagem de volume ({})", vol.trim())
                        } else {
                            let dev = ev.field("DeviceInstance").or_else(|| ev.field("DriverName")).unwrap_or(&ev.data);
                            format!("Timeout PnP 219 ({})", dev.trim())
                        };
                        best_target = Some(target);
                    }
                    prev_t = ev.time_ms;
                }
                if best_gap > 5_000 {
                    cyc.boot_gap_ms = Some(best_gap);
                    cyc.boot_gap_target = best_target;
                }
            }

            // Fase 4: Shell/Logon (`Wininit 12` → `EventLog 6005`).
            let ev_6005 = sys
                .iter()
                .find(|e| e.id == 6005 && is_provider(e, "EventLog") && e.time_ms >= wi.time_ms && e.time_ms - wi.time_ms <= 5 * 60_000);
            if let Some(e5) = ev_6005 {
                cyc.phase4_shell_ms = Some((e5.time_ms - wi.time_ms) as u64);
            }
            let tot_boot = cyc.phase3_boot_kernel_ms.unwrap_or(0) + cyc.phase4_shell_ms.unwrap_or(0);
            if tot_boot > 0 {
                cyc.total_boot_ms = Some(tot_boot);
            }
        }

        // Gera frase de atribuição percentual exata.
        cyc.attribution = build_attribution(&cyc);
        cycles.push(cyc);
    }

    // Também captura desligamento pendente sem boot correspondente (ex.: último shutdown antes do atual, se `KG 12` faltou).
    for (idx, kp109) in kp109s.iter().enumerate().rev() {
        if used_kp109[idx] || cycles.len() >= 10 {
            continue;
        }
        let ev_end = sys.iter().find(|e| {
            e.time_ms >= kp109.time_ms
                && e.time_ms - kp109.time_ms <= 20 * 60_000
                && ((e.id == 577 && is_provider(e, "Kernel-Power")) || (e.id == 13 && is_provider(e, "Kernel-General")))
        });
        if let Some(end) = ev_end {
            let dur = (end.time_ms - kp109.time_ms) as u64;
            let win_lo = kp109.time_ms - 5_000;
            let win_hi = end.time_ms + 5_000;
            let culprit = if dur > 20_000 {
                inp.ntfs_147
                    .iter()
                    .filter(|s| s.time_ms >= win_lo && s.time_ms <= win_hi)
                    .max_by_key(|s| s.latency_ms)
                    .cloned()
            } else {
                None
            };
            let mut cyc = CycleTimeline {
                started_at: kp109.time.clone(),
                phase2_kernel_ms: Some(dur),
                total_shutdown_ms: Some(dur),
                flush_culprit: culprit,
                ..Default::default()
            };
            cyc.attribution = build_attribution(&cyc);
            cycles.push(cyc);
        }
    }

    // Lê Diagnostics-Performance/Operational (quando elevado): boot (100), shutdown (200) e gargalos (101..110 / 201..210).
    let diag_perf_boot_ms = inp
        .diag_perf
        .iter()
        .find(|e| e.id == 100)
        .and_then(|e| e.field("BootTime").and_then(|v| v.parse::<u64>().ok()));
    let diag_perf_shutdown_ms = inp
        .diag_perf
        .iter()
        .find(|e| e.id == 200)
        .and_then(|e| e.field("ShutdownTime").and_then(|v| v.parse::<u64>().ok()));
    let mut diag_perf_culprits = Vec::new();
    for e in &inp.diag_perf {
        if matches!(e.id, 101..=110 | 201..=210) {
            let name = e
                .field("FriendlyName")
                .or_else(|| e.field("Name"))
                .or_else(|| e.field("FileName"))
                .unwrap_or("")
                .trim();
            let ms = e
                .field("TotalTime")
                .or_else(|| e.field("DegradationTime"))
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(0);
            if !name.is_empty() && ms >= 1_000 {
                let kind = if e.id < 200 { "Boot" } else { "Shutdown" };
                let line = format!("[{kind} ID {}] {name} ({})", e.id, format_secs(ms));
                if !diag_perf_culprits.contains(&line) {
                    diag_perf_culprits.push(line);
                }
            }
        }
    }
    diag_perf_culprits.truncate(8);

    let last_shutdown_ms = cycles.iter().find_map(|c| c.total_shutdown_ms).or(diag_perf_shutdown_ms);
    let last_boot_ms = cycles.iter().find_map(|c| c.total_boot_ms).or(diag_perf_boot_ms);

    TimelineInfo {
        cycles,
        last_shutdown_ms,
        last_boot_ms,
        diag_perf_culprits,
    }
}

fn build_attribution(cyc: &CycleTimeline) -> String {
    if let (Some(tot), Some(stall)) = (cyc.total_shutdown_ms, &cyc.flush_culprit) {
        if tot > 0 && stall.latency_ms > 0 {
            let pct = ((stall.latency_ms as f64 / tot as f64) * 100.0).min(100.0);
            let vol = if stall.volume.is_empty() { "volume" } else { &stall.volume };
            let model = if stall.device_model.is_empty() {
                String::new()
            } else {
                format!(" ({})", stall.device_model)
            };
            let op = if stall.io_type.is_empty() { "Volume flush" } else { &stall.io_type };
            return crate::i18n::tr("Desligamento/reinício de {}: {}% ({}) em `{}` de `{}`{}")
                .replacen("{}", &format_secs(tot), 1)
                .replacen("{}", &format!("{pct:.1}"), 1)
                .replacen("{}", &format_secs(stall.latency_ms), 1)
                .replacen("{}", op, 1)
                .replacen("{}", vol, 1)
                .replacen("{}", &model, 1);
        }
    }
    if let (Some(tot), Some(vhd)) = (cyc.total_shutdown_ms, cyc.vhdmp_delay_ms) {
        if tot > 0 {
            let pct = ((vhd as f64 / tot as f64) * 100.0).min(100.0);
            return crate::i18n::tr("Desligamento de {}: {}% ({}) desmontando disco virtual (VHDMP)")
                .replacen("{}", &format_secs(tot), 1)
                .replacen("{}", &format!("{pct:.1}"), 1)
                .replacen("{}", &format_secs(vhd), 1);
        }
    }
    if let (Some(boot), Some(gap), Some(target)) = (cyc.total_boot_ms, cyc.boot_gap_ms, &cyc.boot_gap_target) {
        if boot > 0 {
            let pct = ((gap as f64 / boot as f64) * 100.0).min(100.0);
            return crate::i18n::tr("Boot de {}: {}% ({}) em {}")
                .replacen("{}", &format_secs(boot), 1)
                .replacen("{}", &format!("{pct:.1}"), 1)
                .replacen("{}", &format_secs(gap), 1)
                .replacen("{}", target, 1);
        }
    }
    match (cyc.total_shutdown_ms, cyc.total_boot_ms) {
        (Some(s), Some(b)) => format!("Desligamento {} · Boot {}", format_secs(s), format_secs(b)),
        (Some(s), None) => format!("Desligamento {}", format_secs(s)),
        (None, Some(b)) => format!("Boot {}", format_secs(b)),
        (None, None) => String::new(),
    }
}

/// Reconstrói a linha do tempo reaproveitando eventos `System` e `Application` já coletados em lote único.
pub fn collect_from_batch(elevated: bool, system: Vec<Event>, application: Vec<Event>) -> (TimelineInfo, Vec<NtfsStall>) {
    let t30 = 30 * DAY_MS;
    let ntfs_147 = query_ntfs_147(30);

    let vhd_xpath = format!("*[System[TimeCreated[timediff(@SystemTime) <= {t30}]]]");
    let vhdmp = events::query_channel("Microsoft-Windows-VHDMP-Operational", &vhd_xpath, 100);

    let diag_perf = if elevated {
        let dp_xpath = format!(
            "*[System[((EventID>=100 and EventID<=110) or (EventID>=200 and EventID<=210)) and TimeCreated[timediff(@SystemTime) <= {t30}]]]"
        );
        events::query_channel("Microsoft-Windows-Diagnostics-Performance/Operational", &dp_xpath, 60)
    } else {
        Vec::new()
    };

    let info = build_timeline(&TimelineInputs {
        system,
        application,
        ntfs_147: ntfs_147.clone(),
        vhdmp,
        diag_perf,
    });
    (info, ntfs_147)
}

#[allow(dead_code)]
pub fn collect(elevated: bool) -> (TimelineInfo, Vec<NtfsStall>) {
    let t30 = 30 * DAY_MS;
    let sys_xpath = format!(
        "*[System[(\
            (Provider[@Name='User32'] and EventID=1074) or \
            (Provider[@Name='EventLog'] and (EventID=6005 or EventID=6006)) or \
            (Provider[@Name='Microsoft-Windows-Kernel-Power'] and (EventID=109 or EventID=577)) or \
            (Provider[@Name='Microsoft-Windows-Kernel-General'] and (EventID=12 or EventID=13)) or \
            (Provider[@Name='Microsoft-Windows-Wininit'] and EventID=12) or \
            (Provider[@Name='Microsoft-Windows-Ntfs'] and EventID=98) or \
            (Provider[@Name='Microsoft-Windows-Kernel-PnP'] and EventID=219) or \
            (Provider[@Name='winsrvext'] and EventID=100) or \
            (Provider[@Name='Service Control Manager'] and EventID=7043)\
        ) and TimeCreated[timediff(@SystemTime) <= {t30}]]]"
    );
    let system = events::query_channel("System", &sys_xpath, 400);

    let app_xpath = format!("*[System[(EventID=1530) and TimeCreated[timediff(@SystemTime) <= {t30}]]]");
    let application = events::query_channel("Application", &app_xpath, 50);

    collect_from_batch(elevated, system, application)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(id: u32, provider: &str, time_ms: i64, fields: Vec<(&str, &str)>) -> Event {
        Event {
            id,
            provider: provider.to_string(),
            time: format!("t={time_ms}"),
            time_ms,
            data: fields.iter().map(|(_, v)| *v).collect::<Vec<_>>().join(" "),
            fields: fields.into_iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        }
    }

    #[test]
    fn attributes_slow_shutdown_to_ntfs_147_flush() {
        let base = 1_765_000_000_000i64;
        let inp = TimelineInputs {
            system: vec![
                ev(1074, "User32", base, vec![]),
                ev(6006, "EventLog", base + 2_000, vec![]),
                ev(109, "Microsoft-Windows-Kernel-Power", base + 2_500, vec![]),
                ev(577, "Microsoft-Windows-Kernel-Power", base + 272_700, vec![]),
                ev(12, "Microsoft-Windows-Kernel-General", base + 290_000, vec![]),
                ev(12, "Microsoft-Windows-Wininit", base + 305_000, vec![]),
                ev(6005, "EventLog", base + 308_000, vec![]),
            ],
            ntfs_147: vec![NtfsStall {
                time: "2026-12-10T22:10:00".into(),
                time_ms: base + 272_000,
                volume: "F:".into(),
                device_model: "ST3000DM001".into(),
                device_serial: "Z1F01234".into(),
                process_name: "System".into(),
                io_type: "Volume flush".into(),
                latency_ms: 270_200,
            }],
            ..Default::default()
        };
        let tl = build_timeline(&inp);
        assert_eq!(tl.cycles.len(), 1);
        let c = &tl.cycles[0];
        assert_eq!(c.phase2_kernel_ms, Some(270_200));
        assert!(c.flush_culprit.is_some());
        assert!(c.attribution.contains("F:") && c.attribution.contains("ST3000DM001"));
    }

    #[test]
    fn attributes_slow_boot_to_ntfs_98_mount_gap() {
        let base = 1_765_000_000_000i64;
        let inp = TimelineInputs {
            system: vec![
                ev(12, "Microsoft-Windows-Kernel-General", base, vec![]),
                ev(98, "Microsoft-Windows-Ntfs", base + 4_000, vec![("VolumeName", "C:")]),
                ev(98, "Microsoft-Windows-Ntfs", base + 49_000, vec![("VolumeName", "F:")]),
                ev(12, "Microsoft-Windows-Wininit", base + 52_000, vec![]),
                ev(6005, "EventLog", base + 55_000, vec![]),
            ],
            ..Default::default()
        };
        let tl = build_timeline(&inp);
        assert_eq!(tl.cycles.len(), 1);
        let c = &tl.cycles[0];
        assert_eq!(c.phase3_boot_kernel_ms, Some(52_000));
        assert_eq!(c.boot_gap_ms, Some(45_000));
        assert!(c.boot_gap_target.as_deref().unwrap_or("").contains("F:"));
    }

    #[test]
    fn extracts_phase1_blockers_and_diag_perf_culprits() {
        let base = 1_765_000_000_000i64;
        let inp = TimelineInputs {
            system: vec![
                ev(1074, "User32", base, vec![]),
                ev(7043, "Service Control Manager", base + 12_000, vec![("param1", "MySlowSvc")]),
                ev(6006, "EventLog", base + 42_000, vec![]),
                ev(109, "Microsoft-Windows-Kernel-Power", base + 43_000, vec![]),
                ev(577, "Microsoft-Windows-Kernel-Power", base + 48_000, vec![]),
                ev(12, "Microsoft-Windows-Kernel-General", base + 60_000, vec![]),
                ev(12, "Microsoft-Windows-Wininit", base + 70_000, vec![]),
                ev(6005, "EventLog", base + 73_000, vec![]),
            ],
            application: vec![ev(1530, "Microsoft-Windows-User Profiles Service", base + 20_000, vec![("Detail", "registry handle open")])],
            diag_perf: vec![
                ev(100, "Microsoft-Windows-Diagnostics-Performance", base + 80_000, vec![("BootTime", "18500")]),
                ev(101, "Microsoft-Windows-Diagnostics-Performance", base + 81_000, vec![("FriendlyName", "OneDrive.exe"), ("TotalTime", "3400")]),
            ],
            ..Default::default()
        };
        let tl = build_timeline(&inp);
        assert_eq!(tl.cycles.len(), 1);
        assert!(tl.cycles[0].phase1_blockers.len() >= 2);
        assert!(tl.diag_perf_culprits.iter().any(|s| s.contains("OneDrive.exe")));
    }
}

//! Camada 2 — Motor puro de regras determinísticas e correlação de causa raiz (C1–C5 + domínios 3.1–3.7).
//! Nenhuma chamada de sistema aqui: recebe apenas `&SystemSnapshot`, permitindo testes 100% reproduzíveis.

use std::collections::HashSet;

use super::*;
use crate::i18n::tr;
use crate::sys::power::guid_str;

fn t(s: &str) -> String {
    tr(s).into_owned()
}

fn t1(s: &str, a: impl std::fmt::Display) -> String {
    tr(s).replacen("{}", &a.to_string(), 1)
}

fn t2(s: &str, a: impl std::fmt::Display, b: impl std::fmt::Display) -> String {
    tr(s).replacen("{}", &a.to_string(), 1).replacen("{}", &b.to_string(), 1)
}

fn t3(s: &str, a: impl std::fmt::Display, b: impl std::fmt::Display, c: impl std::fmt::Display) -> String {
    tr(s)
        .replacen("{}", &a.to_string(), 1)
        .replacen("{}", &b.to_string(), 1)
        .replacen("{}", &c.to_string(), 1)
}

/// Decodificador estático dos ~25 BugChecks principais do Windows.
pub fn decode_bugcheck(code: u32) -> (&'static str, &'static str) {
    match code {
        0x0000_000A => ("IRQL_NOT_LESS_OR_EQUAL", "Driver acessou memória inválida em IRQL alto; atualize chipset, rede e áudio."),
        0x0000_001A => ("MEMORY_MANAGEMENT", "Falha grave na RAM ou pagefile; rode o Diagnóstico de Memória e confira XMP/DOCP."),
        0x0000_001E => ("KMODE_EXCEPTION_NOT_HANDLED", "Exceção não tratada em driver de kernel; confira drivers legados ou recém-atualizados."),
        0x0000_0024 => ("NTFS_FILE_SYSTEM", "Erro grave no sistema de arquivos NTFS ou disco falhando; faça backup antes de reparar."),
        0x0000_003B => ("SYSTEM_SERVICE_EXCEPTION", "Exceção de driver gráfico, antivírus ou filtro de kernel."),
        0x0000_0050 => ("PAGE_FAULT_IN_NONPAGED_AREA", "Memória RAM instável, antivírus ou driver corrompido."),
        0x0000_007A => ("KERNEL_DATA_INPAGE_ERROR", "Falha ao ler página do pagefile/disco — forte sinal de SSD/HD ou cabo SATA com defeito."),
        0x0000_007E => ("SYSTEM_THREAD_EXCEPTION_NOT_HANDLED", "Driver de kernel falhou na inicialização ou operação."),
        0x0000_007F => ("UNEXPECTED_KERNEL_MODE_TRAP", "Estouro de pilha de kernel ou instabilidade de CPU/RAM/overclock."),
        0x0000_009F => ("DRIVER_POWER_STATE_FAILURE", "Driver travou ao entrar/sair de suspensão ou desligar (GPU, USB ou disco)."),
        0x0000_00D1 => ("DRIVER_IRQL_NOT_LESS_OR_EQUAL", "Driver (geralmente rede, áudio ou storage) acessou endereço inválido."),
        0x0000_00EF => ("CRITICAL_PROCESS_DIED", "Processo crítico do Windows caiu; verifique saúde do disco de sistema e rode DISM/SFC."),
        0x0000_00F4 => ("CRITICAL_OBJECT_TERMINATION", "Disco de boot desconectou ou processo crítico foi encerrado abruptamente."),
        0x0000_0101 => ("CLOCK_WATCHDOG_TIMEOUT", "Núcleo da CPU parou de responder — instabilidade de Vcore/overclock/BIOS."),
        0x0000_010E => ("VIDEO_MEMORY_MANAGEMENT_INTERNAL", "Falha no gerenciador de VRAM / barramento PCIe da GPU."),
        0x0000_0113 => ("VIDEO_DXGKRNL_FATAL_ERROR", "Erro fatal no subsistema DirectX / driver de vídeo."),
        0x0000_0116 => ("VIDEO_TDR_FAILURE", "GPU travou e o driver não conseguiu recuperar no tempo limite (link PCIe, energia ou driver)."),
        0x0000_0119 => ("VIDEO_SCHEDULER_INTERNAL_ERROR", "Erro interno do agendador de GPU (driver, PCIe ou VRAM)."),
        0x0000_0124 => ("WHEA_UNCORRECTABLE_ERROR", "Erro fatal de hardware (CPU, cache, barramento PCIe, RAM ou VRM/fonte)."),
        0x0000_0133 => ("DPC_WATCHDOG_VIOLATION", "Driver travou em DPC por muito tempo (SSD/AHCI/NVMe, Wi-Fi, GPU ou firmware)."),
        0x0000_0139 => ("KERNEL_SECURITY_CHECK_FAILURE", "Corrupção de memória em driver de kernel ou RAM instável."),
        0x0000_0141 => ("VIDEO_ENGINE_TIMEOUT_DETECTED", "Timeout de recuperação da GPU (LiveKernelEvent WATCHDOG)."),
        0x0000_0154 => ("UNEXPECTED_STORE_EXCEPTION", "Falha na leitura do armazenamento/pagefile — verifique SSD/HD imediatamente."),
        0x0000_019C => ("WIN32K_POWER_WATCHDOG_TIMEOUT", "Monitor/driver de vídeo travou ao acordar ou trocar modo."),
        0x0000_01D => ("NO_EXCEPTION_HANDLING_SUPPORT", "Erro raro de exceção no kernel."),
        _ => ("BUGCHECK_DESCONHECIDO", "Consulte o minidump em C:\\Windows\\Minidump ou o Histórico de falhas."),
    }
}

fn fmt_gb(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
}

fn fmt_mb(bytes: u64) -> String {
    format!("{:.0} MB", bytes as f64 / (1024.0 * 1024.0))
}

fn fmt_secs(ms: u64) -> String {
    let s = ms as f64 / 1000.0;
    if s >= 60.0 {
        let m = (s / 60.0).floor() as u64;
        format!("{m}m{:04.1}s", s - m as f64 * 60.0)
    } else {
        format!("{s:.1} s")
    }
}

fn c_volume(snap: &SystemSnapshot) -> Option<&DiskVolumeSnap> {
    snap.storage
        .disks
        .iter()
        .flat_map(|d| d.volumes.iter())
        .find(|v| v.letter.eq_ignore_ascii_case(&'C'))
}

fn find_pagefile_target_ssd(snap: &SystemSnapshot) -> Option<char> {
    // Outra partição NTFS em SSD/NVMe (preferencialmente no mesmo NVMe ou outro SSD) com > 80 GB livres.
    const MIN_FREE: u64 = 80 * 1024 * 1024 * 1024;
    snap.storage
        .disks
        .iter()
        .filter(|d| d.ssd && !d.smart_failing && d.disk_err_7_30d == 0)
        .flat_map(|d| d.volumes.iter())
        .find(|v| !v.letter.eq_ignore_ascii_case(&'C') && v.fs.eq_ignore_ascii_case("NTFS") && v.free_bytes >= MIN_FREE)
        .map(|v| v.letter.to_ascii_uppercase())
}

fn power_fix(snap: &SystemSnapshot, id: &str, title: &str, what: &str, sub: windows::core::GUID, set: windows::core::GUID, val: u32, label: &str) -> Option<AutoFix> {
    if snap.power.active_guid.is_empty() {
        return None;
    }
    Some(AutoFix {
        id: id.to_string(),
        title: t(title),
        what_changes: t(what),
        tier: RiskTier::S1,
        needs_admin: false,
        needs_reboot: false,
        reversible: true,
        risk_warning: t("Sem perda de dados pessoais. O plano AC ativo pode consumir ligeiramente mais energia em repouso; reversível em 1 clique no Diário."),
        op: FixOp::PowerPlanAc {
            scheme: snap.power.active_guid.clone(),
            sub: guid_str(&sub),
            setting: guid_str(&set),
            value: val,
            label: label.to_string(),
        },
    })
}

fn disk_offline_fix(d: &DiskSnap) -> Option<AutoFix> {
    if d.is_windows_disk {
        return None;
    }
    let vols: Vec<String> = d.volumes.iter().map(|v| format!("{}:", v.letter)).collect();
    let tag = if vols.is_empty() { format!("Disco {}", d.number) } else { vols.join(", ") };
    Some(AutoFix {
        id: format!("offline-disk-{}", d.number),
        title: t2("Colocar {} ({}) em Offline", &tag, &d.model),
        what_changes: t3("Marca PhysicalDrive{} (modelo {}, serial {}) como Offline no Windows (validado antes de executar).", d.number, &d.model, &d.serial),
        tier: RiskTier::S3,
        needs_admin: true,
        needs_reboot: false,
        reversible: true,
        risk_warning: t("ALTO IMPACTO: o disco desaparece do Explorador de Arquivos até ser religado no Gerenciamento de Disco. Confirme que já copiou os dados importantes antes de aplicar."),
        op: FixOp::OfflineFailingDisk {
            disk_number: d.number,
            expected_model: d.model.clone(),
            expected_serial: d.serial.clone(),
            expected_size: d.size_bytes,
        },
    })
}

fn clean_s1_caches_fix(snap: &SystemSnapshot) -> Option<AutoFix> {
    let c = &snap.storage.caches;
    let mut targets = Vec::new();
    if c.user_temp_bytes >= (256 << 20) || c.user_temp_orphan_dirs >= 500 {
        targets.push(SafeCacheTarget::UserTempOrphans);
    }
    if c.pip_bytes >= (256 << 20) {
        targets.push(SafeCacheTarget::PipCache);
    }
    if c.npm_bytes >= (256 << 20) {
        targets.push(SafeCacheTarget::NpmCache);
    }
    if c.d3ds_bytes >= (256 << 20) {
        targets.push(SafeCacheTarget::D3dsCache);
    }
    if targets.is_empty() {
        return None;
    }
    Some(AutoFix {
        id: "clean-s1-caches".into(),
        title: format!("Limpar caches seguros ({})", fmt_gb(c.s1_cleanable_bytes())),
        what_changes: "Remove apenas caches verificados (pip, npm, D3DSCache e pastas temporárias órfãs > 2 dias em %TEMP%). Preserva NGX/DLSS, pastas pessoais e de código.".into(),
        tier: RiskTier::S1,
        needs_admin: false,
        needs_reboot: false,
        reversible: false,
        risk_warning: "Sem perda de dados pessoais. Shaders e caches de pacotes são recriados automaticamente no próximo uso (o 1º carregamento pode levar alguns segundos a mais).".into(),
        op: FixOp::CleanSafeCaches { targets },
    })
}

fn pagefile_move_fix(target: char) -> AutoFix {
    AutoFix {
        id: format!("move-pagefile-{target}"),
        title: t1("Mover pagefile.sys para {}: (gerenciado pelo sistema)", target),
        what_changes: t1("Altera PagingFiles para `{}:\\pagefile.sys 0 0` liberando o espaço preso em C:.", target),
        tier: RiskTier::S2,
        needs_admin: true,
        needs_reboot: true,
        reversible: true,
        risk_warning: t("Pagefile fora de C:: o Windows não consegue gravar dump de tela azul (BSOD) sem um pagefile mínimo em C:. Requer reinício e pode ser desfeito no Diário."),
        op: FixOp::MovePagefile { target_drive: target },
    }
}

/// Avalia todo o snapshot e devolve os diagnósticos ordenados por severidade e confiança.
pub fn evaluate(snap: &SystemSnapshot) -> Vec<Diagnosis> {
    let mut out: Vec<Diagnosis> = Vec::new();
    let mut covered_disks: HashSet<u32> = HashSet::new();
    let mut covered_pcie_gpu = false;
    let mut covered_slow_shutdown = false;
    let mut covered_slow_boot = false;
    let mut covered_pool_c4 = false;
    let mut covered_oom_c4 = false;
    let mut covered_c_space_c4 = false;
    let mut covered_bios_age = false;

    // =========================================================================
    // CORRELAÇÃO C1: Reinício/Desligamento lento atribuído a disco travando
    // =========================================================================
    if let Some(cyc) = snap.timeline.cycles.iter().find(|c| {
        c.phase2_kernel_ms.is_some_and(|ms| ms > 20_000) && c.flush_culprit.is_some()
    }) {
        let stall = cyc.flush_culprit.as_ref().unwrap();
        let culprit_letter = stall.volume.chars().find(|c| c.is_ascii_alphabetic()).map(|c| c.to_ascii_uppercase());
        let matched_disk = snap.storage.disks.iter().find(|d| {
            culprit_letter.is_some_and(|ch| d.volumes.iter().any(|v| v.letter.eq_ignore_ascii_case(&ch)))
                || (!stall.device_model.is_empty() && d.model.to_ascii_uppercase().contains(&stall.device_model.to_ascii_uppercase()))
        });

        let mut ev = vec![cyc.attribution.clone()];
        ev.push(
            tr("Ntfs/Operational 147: volume `{}` ({}) travou por {} em `{}` (processo `{}`).")
                .replacen("{}", &stall.volume, 1)
                .replacen("{}", if stall.device_model.is_empty() { "n/d" } else { &stall.device_model }, 1)
                .replacen("{}", &fmt_secs(stall.latency_ms), 1)
                .replacen("{}", if stall.io_type.is_empty() { "Volume flush" } else { &stall.io_type }, 1)
                .replacen("{}", if stall.process_name.is_empty() { "System" } else { &stall.process_name }, 1),
        );
        let mut fixes = Vec::new();
        let mut guide = None;
        if let Some(d) = matched_disk {
            covered_disks.insert(d.number);
            if d.disk_err_7_30d > 0 {
                ev.push(t2("Driver `disk` ID 7 (blocos defeituosos): {} eventos em 30 dias no Disco {}.", d.disk_err_7_30d, d.number));
            }
            if d.controller_reset_129_30d > 0 {
                ev.push(t1("Controladora (`storahci`/`stornvme`) ID 129 (reset de barramento): {} vezes em 30 dias.", d.controller_reset_129_30d));
            }
            if d.smart_read && (d.smart_pending > 0 || d.smart_uncorrectable > 0 || d.smart_failing) {
                ev.push(t3("SMART: pendentes {}, incorrigíveis {}, realocados {}.", d.smart_pending, d.smart_uncorrectable, d.smart_reallocated));
            }
            if let Some(f) = disk_offline_fix(d) {
                fixes.push(f);
            }
            guide = Some(guides::failing_disk_guide(d));
        }
        covered_slow_shutdown = true;
        out.push(Diagnosis {
            id: "corr-c1-shutdown-disk".into(),
            code: "C1".into(),
            domain: Domain::Discos,
            severity: Severity::Critico,
            confidence: Confidence::Comprovado,
            title: t1(
                "Desligamento/reinício lento causado por disco travando ({})",
                if stall.volume.is_empty() { &stall.device_model } else { &stall.volume },
            ),
            summary: t("A lentidão no desligamento e os erros de disco têm a mesma causa raiz: o Windows fica preso esperando o flush final de uma unidade com setores/barramento falhando."),
            evidence: ev,
            fixes,
            guide,
        });
    }

    // =========================================================================
    // CORRELAÇÃO C2: Boot lento atribuído a volume (Ntfs 98) ou PnP 219
    // =========================================================================
    if let Some(cyc) = snap.timeline.cycles.iter().find(|c| {
        c.phase3_boot_kernel_ms.is_some_and(|ms| ms > 35_000) && c.boot_gap_ms.is_some_and(|g| g > 5_000)
    }) {
        let gap = cyc.boot_gap_ms.unwrap();
        let target = cyc.boot_gap_target.as_deref().unwrap_or("dispositivo/volume");
        covered_slow_boot = true;
        out.push(Diagnosis {
            id: "corr-c2-boot-gap".into(),
            code: "C2".into(),
            domain: Domain::Boot,
            severity: if gap >= 25_000 { Severity::Alto } else { Severity::Medio },
            confidence: Confidence::Comprovado,
            title: format!("Boot lento ({}) atribuído a {target}", fmt_secs(cyc.phase3_boot_kernel_ms.unwrap())),
            summary: "Durante a inicialização do kernel houve uma pausa longa isolada em um único volume ou driver PnP.".into(),
            evidence: vec![
                cyc.attribution.clone(),
                format!("Fase 3 (Kernel-General 12 → Wininit 12): {}.", fmt_secs(cyc.phase3_boot_kernel_ms.unwrap())),
                format!("Maior intervalo travado: {} em {target}.", fmt_secs(gap)),
            ],
            fixes: Vec::new(),
            guide: None,
        });
    }

    // =========================================================================
    // CORRELAÇÃO C3: Instabilidade PCIe / Drop de frames intermitente
    // =========================================================================
    let gpu_pcie_degraded = snap.video.nvml.as_ref().is_some_and(|nv| {
        (nv.max_pcie_width >= 8 && nv.curr_pcie_width > 0 && nv.curr_pcie_width < nv.max_pcie_width)
            || nv.pcie_replay.is_some_and(|r| r > 0)
    }) || snap.pcie_devices.iter().any(|p| {
        p.is_gpu && p.max_width >= 8 && p.current_width > 0 && p.current_width < p.max_width && (p.parent_max_width == 0 || p.parent_max_width >= 16)
    });
    let has_gpu_crash = snap.video.nvlddmkm_153_30d > 0
        || snap.video.display_tdr_4101_30d > 0
        || snap.crashes.bugchecks.iter().any(|b| matches!(b.code, 0x10E | 0x116 | 0x119 | 0x141));
    let old_bios = snap.smbios.bios_age_months.is_some_and(|m| m > 24);

    if gpu_pcie_degraded && (has_gpu_crash || old_bios) {
        covered_pcie_gpu = true;
        if old_bios {
            covered_bios_age = true;
        }
        let mut ev = Vec::new();
        if let Some(nv) = &snap.video.nvml {
            ev.push(
                tr("GPU {} rodando em PCIe {}.0 x{} (máximo da placa: {}.0 x{} — largura nunca reduz por economia de energia).")
                    .replacen("{}", &nv.name, 1)
                    .replacen("{}", &nv.curr_pcie_gen.to_string(), 1)
                    .replacen("{}", &nv.curr_pcie_width.to_string(), 1)
                    .replacen("{}", &nv.max_pcie_gen.to_string(), 1)
                    .replacen("{}", &nv.max_pcie_width.to_string(), 1),
            );
            if let Some(rep) = nv.pcie_replay.filter(|&r| r > 0) {
                ev.push(t1("Contador de retransmissões PCIe (ReplayCounter): {} erros de link.", rep));
            }
        }
        if let Some(p) = snap.pcie_devices.iter().find(|p| p.is_gpu && p.current_width < p.max_width) {
            ev.push(format!(
                "SetupAPI: `{}` em x{} / Gen {} (máx x{}, porta pai x{}).",
                p.name, p.current_width, p.current_speed, p.max_width, p.parent_max_width
            ));
        }
        if snap.video.nvlddmkm_153_30d > 0 {
            ev.push(t2("Erros `nvlddmkm` ID 153: {} em 30 dias ({} nos últimos 3 dias).", snap.video.nvlddmkm_153_30d, snap.video.nvlddmkm_153_3d));
        }
        for b in snap.crashes.bugchecks.iter().filter(|b| matches!(b.code, 0x10E | 0x116 | 0x119 | 0x141)).take(3) {
            let (name, _) = decode_bugcheck(b.code);
            ev.push(format!("BugCheck 0x{:X} ({name}) — {}.", b.code, b.time));
        }
        if old_bios {
            ev.push(
                tr("BIOS {} ({}, {} meses) na placa `{}`.")
                    .replacen("{}", &snap.smbios.bios_version, 1)
                    .replacen("{}", &snap.smbios.bios_date, 1)
                    .replacen("{}", &snap.smbios.bios_age_months.unwrap_or(0).to_string(), 1)
                    .replacen("{}", &snap.smbios.board_product, 1),
            );
        }

        let mut fixes = Vec::new();
        if !snap.power.has_battery && snap.power.pcie_aspm_ac.is_some_and(|v| v != 0) {
            if let Some(f) = power_fix(
                snap,
                "pcie-aspm-off",
                "Desligar economia PCIe (ASPM) no plano AC",
                "Define Gerenciamento de Energia do Estado de Link PCI Express = Desligado (0) no plano ativo.",
                collect::SUB_PCIE,
                collect::SET_PCIE_ASPM,
                0,
                "PCIe ASPM = Desligado",
            ) {
                fixes.push(f);
            }
        }

        out.push(Diagnosis {
            id: "corr-c3-pcie-instability".into(),
            code: "C3".into(),
            domain: Domain::Hardware,
            severity: Severity::Critico,
            confidence: if has_gpu_crash { Confidence::Comprovado } else { Confidence::Forte },
            title: t("Instabilidade de barramento PCIe da GPU (largura degradada)"),
            summary: t("A placa de vídeo está negociando menos pistas PCIe do que suporta, combinada com erros de vídeo e/ou BIOS antiga — causa clássica de quedas bruscas de FPS, microstutter e travamentos `nvlddmkm 153`."),
            evidence: ev,
            fixes,
            guide: Some(guides::pcie_and_bios_guide(snap, has_gpu_crash)),
        });
    }

    // =========================================================================
    // CORRELAÇÃO C4: Lentidão progressiva (Pool NonPaged + OOM 2004 + C:/Pagefile)
    // =========================================================================
    let np_bytes = snap.memory.pool.nonpaged_bytes;
    let np_pct = if snap.memory.total_phys_bytes > 0 {
        (np_bytes as f64 / snap.memory.total_phys_bytes as f64) * 100.0
    } else {
        0.0
    };
    let pool_high = np_bytes > (900 << 20) || np_pct > 3.5 || snap.memory.pool.nonpaged_delta_bytes > (16 << 20);
    let oom_high = snap.memory.oom_2004_30d.len() >= 3;
    let c_vol = c_volume(snap);
    let c_free_pct = c_vol.filter(|v| v.total_bytes > 0).map_or(100.0, |v| (v.free_bytes as f64 / v.total_bytes as f64) * 100.0);
    let c_tight_with_pf = c_vol.is_some_and(|v| c_free_pct < 15.0 || v.free_bytes < (30 << 30)) && snap.memory.pagefile_fixed_c_mb.is_some_and(|mb| mb >= 12_000);

    if (pool_high && oom_high) || (pool_high && c_tight_with_pf) || (oom_high && c_tight_with_pf) {
        covered_pool_c4 = pool_high;
        covered_oom_c4 = oom_high;
        covered_c_space_c4 = c_tight_with_pf;

        let mut ev = Vec::new();
        if pool_high {
            ev.push(t3(
                "Kernel NonPaged Pool em {} ({}% da RAM; variação na amostra: {} MB).",
                fmt_mb(np_bytes),
                format!("{np_pct:.1}"),
                format!("{:+}", snap.memory.pool.nonpaged_delta_bytes / (1024 * 1024)),
            ));
            for tag in snap.memory.pool.top_nonpaged.iter().take(3) {
                ev.push(format!("Tag `{}`: {} — {}.", tag.tag, fmt_mb(tag.nonpaged_bytes), tag.driver));
            }
        }
        if oom_high {
            ev.push(t1("Esgotamento de memória (Resource-Exhaustion-Detector 2004): {} eventos nos últimos 30 dias.", snap.memory.oom_2004_30d.len()));
        }
        if let Some(cv) = c_vol {
            if c_tight_with_pf {
                ev.push(t3(
                    "C: com {} livres ({}%) e pagefile.sys fixo de {} MB ocupando o disco do sistema.",
                    fmt_gb(cv.free_bytes),
                    format!("{c_free_pct:.1}"),
                    snap.memory.pagefile_fixed_c_mb.unwrap_or(0),
                ));
            }
        }

        let mut fixes = Vec::new();
        if let Some(cf) = clean_s1_caches_fix(snap) {
            fixes.push(cf);
        }
        if snap.storage.caches.nvidia_ota_bytes >= (256 << 20) {
            fixes.push(AutoFix {
                id: "clean-nv-ota".into(),
                title: format!("Limpar instaladores antigos do NVIDIA App ({})", fmt_mb(snap.storage.caches.nvidia_ota_bytes)),
                what_changes: "Remove apenas `ProgramData\\NVIDIA Corporation\\NVIDIA App\\UpdateFramework\\ota-artifacts` (preserva `NGX`/DLSS).".into(),
                tier: RiskTier::S2,
                needs_admin: true,
                needs_reboot: false,
                reversible: false,
                risk_warning: "Remove apenas arquivos temporários de atualização do NVIDIA App; não altera drivers nem DLLs de DLSS.".into(),
                op: FixOp::CleanNvidiaOtaArtifacts,
            });
        }
        if c_tight_with_pf {
            if let Some(target) = find_pagefile_target_ssd(snap) {
                fixes.push(pagefile_move_fix(target));
            }
        }
        let top_drv = snap
            .memory
            .pool
            .top_nonpaged
            .first()
            .map_or("antivírus/driver de filtro", |t| t.driver.as_str());
        let guide = if !snap.memory.detected_av.is_empty() || snap.memory.pool.top_nonpaged.iter().any(|t| t.is_antivirus || t.tag.starts_with("FM")) {
            Some(guides::av_exclusions_guide(snap, top_drv))
        } else {
            None
        };

        out.push(Diagnosis {
            id: "corr-c4-progressive-slowdown".into(),
            code: "C4".into(),
            domain: Domain::Memoria,
            severity: if np_bytes > (1500 << 20) || c_free_pct < 8.0 { Severity::Critico } else { Severity::Alto },
            confidence: Confidence::Comprovado,
            title: t("Lentidão progressiva: pressão combinada de Kernel Pool, memória virtual e espaço em C:"),
            summary: t("O acúmulo de Kernel NonPaged Pool, eventos de falta de commit e o estrangulamento de C:/pagefile se retroalimentam ao longo do uso."),
            evidence: ev,
            fixes,
            guide,
        });
    }

    // =========================================================================
    // CORRELAÇÃO C5: Controladora SATA compartilhada com disco falhando
    // =========================================================================
    let failing_sata: Vec<&DiskSnap> = snap
        .storage
        .disks
        .iter()
        .filter(|d| d.disk_err_7_30d > 0 && d.controller_reset_129_30d > 0 && !d.controller_id.is_empty())
        .collect();
    for bad in failing_sata {
        let siblings: Vec<&DiskSnap> = snap
            .storage
            .disks
            .iter()
            .filter(|o| o.number != bad.number && o.controller_id.eq_ignore_ascii_case(&bad.controller_id) && o.disk_err_7_30d == 0)
            .collect();
        if !siblings.is_empty() {
            let bad_vols: Vec<String> = bad.volumes.iter().map(|v| format!("{}:", v.letter)).collect();
            let sib_list: Vec<String> = siblings
                .iter()
                .map(|s| {
                    let ls: Vec<String> = s.volumes.iter().map(|v| format!("{}:", v.letter)).collect();
                    format!("{} ({})", if ls.is_empty() { format!("Disco {}", s.number) } else { ls.join("/") }, s.model)
                })
                .collect();
            out.push(Diagnosis {
                id: format!("corr-c5-shared-sata-{}", bad.number),
                code: "C5".into(),
                domain: Domain::Discos,
                severity: Severity::Alto,
                confidence: Confidence::Comprovado,
                title: format!("Controladora SATA compartilhada afetando outros discos saudáveis"),
                summary: format!(
                    "Os resets de barramento (`storahci 129`) causados por {} ({}) congelam temporariamente os demais discos ligados na mesma controladora.",
                    if bad_vols.is_empty() { format!("Disco {}", bad.number) } else { bad_vols.join("/") },
                    bad.model
                ),
                evidence: vec![
                    format!("Controladora compartilhada: {}.", bad.controller_name),
                    format!("Disco com falha: {} — {}× disk 7 e {}× reset 129 em 30 dias.", bad.model, bad.disk_err_7_30d, bad.controller_reset_129_30d),
                    format!("Discos saudáveis afetados pelo mesmo barramento: {}.", sib_list.join(", ")),
                ],
                fixes: Vec::new(),
                guide: Some(guides::failing_disk_guide(bad)),
            });
        }
    }

    // =========================================================================
    // REGRAS INDIVIDUAIS — 3.1 Hardware, PCIe, BIOS, RAM, CPU, Segurança, BSOD
    // =========================================================================
    if !covered_pcie_gpu && gpu_pcie_degraded {
        let mut ev = Vec::new();
        if let Some(nv) = &snap.video.nvml {
            ev.push(format!("NVML: {} em PCIe {}.0 x{} (máx {}.0 x{}).", nv.name, nv.curr_pcie_gen, nv.curr_pcie_width, nv.max_pcie_gen, nv.max_pcie_width));
            if let Some(r) = nv.pcie_replay.filter(|&x| x > 0) {
                ev.push(format!("PCIe ReplayCounter: {r}."));
            }
        }
        out.push(Diagnosis {
            id: "hw-pcie-width".into(),
            code: "HW_PCIE".into(),
            domain: Domain::Hardware,
            severity: Severity::Critico,
            confidence: Confidence::Comprovado,
            title: "Largura PCIe da placa de vídeo degradada".into(),
            summary: "A largura de pistas PCIe nunca diminui por economia de energia — rodar abaixo de x16 indica mau contato no slot, cabo riser, bifurcação ou BIOS.".into(),
            evidence: ev,
            fixes: Vec::new(),
            guide: Some(guides::pcie_and_bios_guide(snap, false)),
        });
    }

    // Re-Size BAR (BAR1 <= 256 MiB em GPU >= 8 GB VRAM)
    if let Some(nv) = &snap.video.nvml {
        if nv.vram_total >= (8u64 << 30) && nv.bar1_total > 0 && nv.bar1_total <= (256u64 << 20) {
            out.push(Diagnosis {
                id: "hw-rebar".into(),
                code: "HW_REBAR".into(),
                domain: Domain::Hardware,
                severity: Severity::Dica,
                confidence: Confidence::Comprovado,
                title: t("Re-Size BAR (Above 4G Decoding) desligado na GPU"),
                summary: t("A GPU tem 8 GB+ de VRAM mas a janela BAR1 está limitada a 256 MiB. Religar Above 4G + Re-Size BAR na BIOS melhora o desempenho em jogos compatíveis."),
                evidence: vec![format!("GPU {}: VRAM {}, BAR1 {}.", nv.name, fmt_gb(nv.vram_total), fmt_mb(nv.bar1_total))],
                fixes: Vec::new(),
                guide: Some(guides::bios_only_guide(snap, &["Above 4G Decoding = Enabled", "Re-Size BAR Support = Auto/Enabled"])),
            });
        }
    }

    // BIOS antiga (> 24 meses) quando não entrou em C3
    if !covered_bios_age && old_bios {
        let months = snap.smbios.bios_age_months.unwrap_or(0);
        out.push(Diagnosis {
            id: "hw-bios-age".into(),
            code: "HW_BIOS".into(),
            domain: Domain::Hardware,
            severity: Severity::Medio,
            confidence: Confidence::Comprovado,
            title: format!("BIOS com {} meses sem atualização ({})", months, snap.smbios.bios_version),
            summary: "Firmwares com mais de 2 anos frequentemente ficam sem correções de compatibilidade PCIe, estabilidade de RAM/AGESA e segurança.".into(),
            evidence: vec![
                format!("Placa-mãe exata: {} {}.", snap.smbios.board_manufacturer, snap.smbios.board_product),
                format!("BIOS atual: {} (data {}).", snap.smbios.bios_version, snap.smbios.bios_date),
            ],
            fixes: Vec::new(),
            guide: Some(guides::bios_only_guide(snap, &["Atualizar BIOS para o modelo exato", "Reativar XMP/DOCP, SVM e Re-Size BAR"])),
        });
    }

    // RAM: XMP/DOCP, single-channel, velocidades misturadas
    if snap.smbios.xmp_disabled() {
        let ev: Vec<String> = snap
            .smbios
            .modules
            .iter()
            .map(|m| format!("{} ({} MB {}): rodando a {} MT/s (nominal {} MT/s).", m.device_locator, m.size_mb, m.memory_type, m.configured_speed_mhz, m.rated_speed_mhz))
            .collect();
        out.push(Diagnosis {
            id: "hw-ram-xmp".into(),
            code: "HW_XMP".into(),
            domain: Domain::Hardware,
            severity: Severity::Medio,
            confidence: Confidence::Comprovado,
            title: "Memória RAM rodando abaixo da velocidade nominal (XMP/DOCP desligado)".into(),
            summary: "Os módulos estão operando no perfil JEDEC básico em vez da frequência nominal de fábrica.".into(),
            evidence: ev,
            fixes: Vec::new(),
            guide: Some(guides::bios_only_guide(snap, &["Ativar XMP / DOCP / EXPO na BIOS"])),
        });
    }
    if snap.smbios.is_single_channel() {
        out.push(Diagnosis {
            id: "hw-ram-single-channel".into(),
            code: "HW_RAM_CH".into(),
            domain: Domain::Hardware,
            severity: Severity::Medio,
            confidence: Confidence::Forte,
            title: "Memória RAM operando em Single-Channel".into(),
            summary: "Usar apenas 1 pente ou 2 pentes no mesmo canal corta a largura de banda de memória pela metade em jogos limitados por CPU.".into(),
            evidence: snap
                .smbios
                .modules
                .iter()
                .map(|m| format!("Slot `{}` / Banco `{}`: {} MB {}.", m.device_locator, m.bank_locator, m.size_mb, m.memory_type))
                .collect(),
            fixes: Vec::new(),
            guide: None,
        });
    } else if snap.smbios.has_mixed_speeds() {
        out.push(Diagnosis {
            id: "hw-ram-mixed".into(),
            code: "HW_RAM_MIX".into(),
            domain: Domain::Hardware,
            severity: Severity::Dica,
            confidence: Confidence::Comprovado,
            title: "Pentes de RAM com velocidades nominais misturadas".into(),
            summary: "Todos os pentes ficam limitados ao mais lento e o perfil XMP pode ficar instável.".into(),
            evidence: snap
                .smbios
                .modules
                .iter()
                .map(|m| format!("{}: {} MT/s (configurado {} MT/s).", m.device_locator, m.rated_speed_mhz, m.configured_speed_mhz))
                .collect(),
            fixes: Vec::new(),
            guide: None,
        });
    }

    // CPU throttling / PROCHOT / temperatura >= 92°C
    let cpu_throttled = (snap.cpu.usage_pct > 20.0 && snap.cpu.perf_pct > 0.0 && snap.cpu.perf_pct < 45.0)
        || snap.cpu.power_throttle_events_35_37 >= 3
        || snap.cpu.temp_c.is_some_and(|t| t >= 92.0);
    if cpu_throttled {
        let mut ev = vec![format!(
            "CPU {}: uso {:.0}%, % Perf {:.0}%, freq {:.0} MHz.",
            snap.cpu.name, snap.cpu.usage_pct, snap.cpu.perf_pct, snap.cpu.freq_mhz
        )];
        if let Some(t) = snap.cpu.temp_c {
            ev.push(format!("Temperatura lida da CPU: {t:.0} °C."));
        }
        if snap.cpu.power_throttle_events_35_37 > 0 {
            ev.push(format!("Kernel-Processor-Power ID 35/37 (limitação por firmware/PROCHOT): {} eventos em 30 dias.", snap.cpu.power_throttle_events_35_37));
        }
        out.push(Diagnosis {
            id: "hw-cpu-throttle".into(),
            code: "HW_CPU_THROTTLE".into(),
            domain: Domain::Hardware,
            severity: if snap.cpu.temp_c.is_some_and(|t| t >= 95.0) || (snap.cpu.perf_pct > 0.0 && snap.cpu.perf_pct < 30.0) {
                Severity::Critico
            } else {
                Severity::Alto
            },
            confidence: Confidence::Comprovado,
            title: "CPU sofrendo limitação severa (PROCHOT / temperatura / firmware)".into(),
            summary: "O processador está rodando muito abaixo do clock esperado sob carga.".into(),
            evidence: ev,
            fixes: Vec::new(),
            guide: None,
        });
    }

    // Virtualização desligada (Hyper-V 42) + HVCI informativo
    if snap.security.hyperv_no_virt_event42 {
        out.push(Diagnosis {
            id: "hw-svm-off".into(),
            code: "HW_VIRT".into(),
            domain: Domain::Hardware,
            severity: Severity::Alto,
            confidence: Confidence::Comprovado,
            title: "Virtualização (SVM / VT-x) desligada na BIOS".into(),
            summary: "O Hyper-V registrou evento 42: recursos que dependem de virtualização (WSL2, máquinas virtuais, segurança) falham até ligar SVM/VT-x.".into(),
            evidence: vec!["Evento `Microsoft-Windows-Hyper-V-Hypervisor` ID 42 recente no log System.".into()],
            fixes: Vec::new(),
            guide: Some(guides::bios_only_guide(snap, &["Ativar SVM Mode (AMD) ou Intel Virtualization Technology (VT-x)"])),
        });
    }
    if snap.security.hvci_running {
        out.push(Diagnosis {
            id: "sec-hvci-info".into(),
            code: "SEC_HVCI".into(),
            domain: Domain::Hardware,
            severity: Severity::Dica,
            confidence: Confidence::Comprovado,
            title: "Integridade da Memória (HVCI) ativa".into(),
            summary: "Proteção contra drivers maliciosos ligada (custo típico de ~2% em 4K a ~6% em jogos limitados por CPU). O Prisma nunca desliga automaticamente.".into(),
            evidence: vec!["NtQuerySystemInformation(103): HVCI ativo.".into()],
            fixes: Vec::new(),
            guide: None,
        });
    }

    // WHEA e BSODs
    if snap.crashes.whea_count_30d > 0 || !snap.crashes.bugchecks.is_empty() || snap.crashes.kernel_power_41_30d >= 2 {
        let mut ev = Vec::new();
        if snap.crashes.whea_count_30d > 0 {
            ev.push(format!("WHEA-Logger (erros de hardware): {} eventos em 30 dias.", snap.crashes.whea_count_30d));
            ev.extend(snap.crashes.whea_details.iter().take(2).cloned());
        }
        if snap.crashes.kernel_power_41_30d > 0 {
            ev.push(format!("Kernel-Power 41 (reinício inesperado / perda de energia): {} vezes em 30 dias.", snap.crashes.kernel_power_41_30d));
        }
        for bc in snap.crashes.bugchecks.iter().take(4) {
            let (name, hint) = decode_bugcheck(bc.code);
            ev.push(format!("BSOD 0x{:X} ({name}) em {} — {hint}", bc.code, bc.time));
        }
        if snap.crashes.minidump_count > 0 || snap.crashes.watchdog_count > 0 {
            ev.push(format!(
                "Dumps gravados: {} em Minidump · {} em LiveKernelReports\\WATCHDOG.",
                snap.crashes.minidump_count, snap.crashes.watchdog_count
            ));
        }
        let sev = if snap.crashes.whea_count_30d >= 3 || snap.crashes.bugchecks.len() >= 2 {
            Severity::Critico
        } else {
            Severity::Alto
        };
        out.push(Diagnosis {
            id: "hw-crashes-whea".into(),
            code: "HW_BSOD".into(),
            domain: Domain::Hardware,
            severity: sev,
            confidence: Confidence::Comprovado,
            title: "Erros de hardware (WHEA) ou telas azuis (BSOD) recentes".into(),
            summary: "Foram encontrados registros de erro de hardware ou travamento fatal do kernel nos últimos 30 dias.".into(),
            evidence: ev,
            fixes: Vec::new(),
            guide: None,
        });
    }

    // =========================================================================
    // 3.2 Discos, SMART, Ntfs 147 isolado, Espaço C:, Caches e TRIM
    // =========================================================================
    for d in &snap.storage.disks {
        if covered_disks.contains(&d.number) {
            continue;
        }
        let critical_disk = d.smart_uncorrectable > 0
            || d.disk_err_7_30d >= 5
            || d.controller_reset_129_30d >= 3
            || d.smart_media_errors > 0
            || (d.smart_pending > 0 && (d.disk_err_7_30d > 0 || d.disk_err_11_51_153_157 > 0));
        let preventive_disk = !critical_disk
            && (d.smart_pending > 0 || d.smart_reallocated > 0 || d.disk_err_7_30d > 0 || d.ntfs_55_30d > 0 || d.classpnp_errors_30d >= 3);

        if critical_disk || preventive_disk {
            let vols: Vec<String> = d.volumes.iter().map(|v| format!("{}:", v.letter)).collect();
            let vtag = if vols.is_empty() { format!("Disco {}", d.number) } else { vols.join(", ") };
            let mut ev = Vec::new();
            if d.smart_read {
                ev.push(format!(
                    "SMART ({}): pendentes {}, incorrigíveis {}, realocados {}, erros de mídia {}.",
                    d.smart_summary, d.smart_pending, d.smart_uncorrectable, d.smart_reallocated, d.smart_media_errors
                ));
            }
            if d.disk_err_7_30d > 0 {
                ev.push(format!("`disk` ID 7 (setores ruins): {} eventos em 30 dias.", d.disk_err_7_30d));
            }
            if d.controller_reset_129_30d > 0 {
                ev.push(format!("Reset de controladora (ID 129): {} eventos em 30 dias.", d.controller_reset_129_30d));
            }
            if d.ntfs_55_30d > 0 {
                ev.push(format!("NTFS ID 55 (estrutura corrompida): {} eventos em 30 dias.", d.ntfs_55_30d));
            }
            if d.classpnp_errors_30d > 0 {
                ev.push(format!("Storage-ClassPnP (500/502/505): {} retentativas/falhas em 30 dias.", d.classpnp_errors_30d));
            }

            let mut fixes = Vec::new();
            if critical_disk {
                if let Some(f) = disk_offline_fix(d) {
                    fixes.push(f);
                }
            }
            out.push(Diagnosis {
                id: format!("disk-health-{}", d.number),
                code: if critical_disk { "DISK_FAIL" } else { "DISK_WARN" }.into(),
                domain: Domain::Discos,
                severity: if critical_disk { Severity::Critico } else { Severity::Alto },
                confidence: Confidence::Comprovado,
                title: if critical_disk {
                    format!("Disco {vtag} ({}) em estado crítico — copie seus dados primeiro", d.model)
                } else {
                    format!("Alerta preventivo de saúde em {vtag} ({})", d.model)
                },
                summary: if critical_disk {
                    "O disco apresenta falha física ativa. Nunca rode `chkdsk /r` nele: faça backup resiliente primeiro e depois coloque em Offline / substitua.".into()
                } else {
                    "Há setores instáveis ou erros de E/S registrados. Faça backup preventivo antes que o quadro piore.".into()
                },
                evidence: ev,
                fixes,
                guide: Some(guides::failing_disk_guide(d)),
            });
        }
    }

    // Ntfs 147 isolados (quando não houve C1)
    if !covered_slow_shutdown && !snap.storage.ntfs_147_stalls.is_empty() {
        let worst = snap.storage.ntfs_147_stalls.iter().max_by_key(|s| s.latency_ms).unwrap();
        out.push(Diagnosis {
            id: "disk-ntfs-147".into(),
            code: "DISK_STALL".into(),
            domain: Domain::Discos,
            severity: if worst.latency_ms >= 30_000 { Severity::Alto } else { Severity::Medio },
            confidence: Confidence::Comprovado,
            title: format!("Travamento de E/S > 30 s detectado em `{}`", if worst.volume.is_empty() { &worst.device_model } else { &worst.volume }),
            summary: "O NTFS registrou operação de disco travada por dezenas de segundos (ID 147).".into(),
            evidence: snap
                .storage
                .ntfs_147_stalls
                .iter()
                .take(5)
                .map(|s| format!("{} — `{}` ({}) · processo `{}` · {} em `{}`.", s.time, s.volume, s.device_model, s.process_name, fmt_secs(s.latency_ms), s.io_type))
                .collect(),
            fixes: Vec::new(),
            guide: None,
        });
    }

    // Espaço livre crítico em C: (quando não coberto por C4)
    if !covered_c_space_c4 {
        if let Some(cv) = c_vol {
            let crit = c_free_pct < 8.0 || cv.free_bytes < (20 << 30) || snap.storage.volsnap_errors_30d > 0;
            let med = !crit && (c_free_pct < 15.0 || cv.free_bytes < (30 << 30));
            if crit || med {
                let mut ev = vec![format!("Volume C:: {} livres de {} ({:.1}%).", fmt_gb(cv.free_bytes), fmt_gb(cv.total_bytes), c_free_pct)];
                if snap.storage.volsnap_errors_30d > 0 {
                    ev.push(format!("Volsnap (IDs 6/15/36 — falha por falta de espaço de sombra): {} eventos em 30 dias.", snap.storage.volsnap_errors_30d));
                }
                let mut fixes = Vec::new();
                if let Some(cf) = clean_s1_caches_fix(snap) {
                    fixes.push(cf);
                }
                if snap.memory.pagefile_fixed_c_mb.is_some_and(|mb| mb >= 16_000) {
                    if let Some(target) = find_pagefile_target_ssd(snap) {
                        fixes.push(pagefile_move_fix(target));
                    }
                }
                out.push(Diagnosis {
                    id: "disk-c-space".into(),
                    code: "DISK_SPACE".into(),
                    domain: Domain::Discos,
                    severity: if crit { Severity::Critico } else { Severity::Medio },
                    confidence: Confidence::Comprovado,
                    title: format!("Espaço livre baixo no disco do Windows C: ({})", fmt_gb(cv.free_bytes)),
                    summary: "SSDs com pouco espaço livre perdem o cache SLC e causam travamentos severos em gravações, atualizações e memória virtual.".into(),
                    evidence: ev,
                    fixes,
                    guide: None,
                });
            }
        }
    }

    // Caches seguros / explosão de %TEMP% (se ainda não criou card com S1 caches)
    let caches_big = snap.storage.caches.s1_cleanable_bytes() >= (3 << 30) || snap.storage.caches.user_temp_orphan_dirs > 2_000;
    if caches_big && !out.iter().any(|d| d.fixes.iter().any(|f| f.id == "clean-s1-caches")) {
        if let Some(cf) = clean_s1_caches_fix(snap) {
            let c = &snap.storage.caches;
            out.push(Diagnosis {
                id: "disk-safe-caches".into(),
                code: "DISK_CACHE".into(),
                domain: Domain::Discos,
                severity: Severity::Medio,
                confidence: Confidence::Comprovado,
                title: format!("Caches seguros acumulados ({} · {} pastas órfãs em %TEMP%)", fmt_gb(c.s1_cleanable_bytes()), c.user_temp_orphan_dirs),
                summary: "Caches temporários de desenvolvimento/shaders e pastas órfãs podem ser limpos sem afetar dados pessoais nem DLSS/NGX.".into(),
                evidence: vec![
                    format!("%TEMP% órfãos (>2d): {} ({} pastas)", fmt_mb(c.user_temp_bytes), c.user_temp_orphan_dirs),
                    format!("pip: {} · npm: {} · D3DSCache: {}", fmt_mb(c.pip_bytes), fmt_mb(c.npm_bytes), fmt_mb(c.d3ds_bytes)),
                ],
                fixes: vec![cf],
                guide: None,
            });
        }
    }

    // TRIM desativado com SSD presente
    if snap.storage.trim_disabled && snap.storage.disks.iter().any(|d| d.ssd) {
        out.push(Diagnosis {
            id: "disk-trim-off".into(),
            code: "DISK_TRIM".into(),
            domain: Domain::Discos,
            severity: Severity::Alto,
            confidence: Confidence::Comprovado,
            title: "TRIM desativado com SSD instalado".into(),
            summary: "Sem TRIM, o SSD perde velocidade de escrita progressivamente e sofre maior desgaste.".into(),
            evidence: vec!["HKLM\\SYSTEM\\CurrentControlSet\\Control\\FileSystem: DisableDeleteNotify = 1.".into()],
            fixes: vec![AutoFix {
                id: "enable-trim".into(),
                title: "Reativar TRIM (DisableDeleteNotify = 0)".into(),
                what_changes: "Define DisableDeleteNotify e NtfsDisableDeleteNotify como 0 no registro do sistema.".into(),
                tier: RiskTier::S2,
                needs_admin: true,
                needs_reboot: false,
                reversible: true,
                risk_warning: "Comportamento padrão recomendado pelo Windows para qualquer SSD moderno; reversível no Diário.".into(),
                op: FixOp::EnableTrim,
            }],
            guide: None,
        });
    }

    // =========================================================================
    // 3.3 Timeline isolado (quando não coberto por C1/C2)
    // =========================================================================
    if !covered_slow_shutdown {
        if let Some(cyc) = snap.timeline.cycles.iter().find(|c| c.phase1_apps_ms.is_some_and(|ms| ms > 30_000) || c.vhdmp_delay_ms.is_some_and(|ms| ms >= 15_000)) {
            let mut ev = vec![cyc.attribution.clone()];
            ev.extend(cyc.phase1_blockers.iter().take(4).cloned());
            out.push(Diagnosis {
                id: "boot-slow-shutdown".into(),
                code: "BOOT_SHUTDOWN".into(),
                domain: Domain::Boot,
                severity: Severity::Medio,
                confidence: Confidence::Forte,
                title: format!("Desligamento lento ({})", fmt_secs(cyc.total_shutdown_ms.unwrap_or(0))),
                summary: "Um aplicativo, serviço ou disco virtual (VHDMP) atrasou a fase de encerramento do Windows.".into(),
                evidence: ev,
                fixes: Vec::new(),
                guide: None,
            });
        }
    }
    if !covered_slow_boot {
        if let Some(ms) = snap.timeline.last_boot_ms.filter(|&m| m > 45_000) {
            out.push(Diagnosis {
                id: "boot-slow-generic".into(),
                code: "BOOT_SLOW".into(),
                domain: Domain::Boot,
                severity: Severity::Dica,
                confidence: Confidence::Indicativo,
                title: format!("Último boot acima de 45 s ({})", fmt_secs(ms)),
                summary: "Rode o diagnóstico como Administrador para incluir o canal `Diagnostics-Performance` com detalhe por driver.".into(),
                evidence: vec![format!("Duração medida do boot: {}.", fmt_secs(ms))],
                fixes: Vec::new(),
                guide: None,
            });
        }
    }

    // =========================================================================
    // 3.4 Memória, Kernel Pool, Pagefile, OOM, Process leaks, Driver Verifier
    // =========================================================================
    if !covered_pool_c4 && pool_high {
        let mut ev = vec![format!(
            "NonPaged Pool: {} ({:.1}% da RAM) · variação na amostra: {:+} MB.",
            fmt_mb(np_bytes),
            np_pct,
            snap.memory.pool.nonpaged_delta_bytes / (1024 * 1024)
        )];
        for t in snap.memory.pool.top_nonpaged.iter().take(4) {
            ev.push(format!("Tag `{}`: {} — {} ({}).", t.tag, fmt_mb(t.nonpaged_bytes), t.driver, t.category));
        }
        let top_drv = snap.memory.pool.top_nonpaged.first().map_or("driver de filtro", |t| t.driver.as_str());
        let guide = if !snap.memory.detected_av.is_empty() || snap.memory.pool.top_nonpaged.iter().any(|t| t.is_antivirus || t.tag.starts_with("FM")) {
            Some(guides::av_exclusions_guide(snap, top_drv))
        } else {
            None
        };
        out.push(Diagnosis {
            id: "mem-kernel-pool".into(),
            code: "MEM_POOL".into(),
            domain: Domain::Memoria,
            severity: if np_bytes > (1500 << 20) || np_pct > 6.0 { Severity::Critico } else { Severity::Alto },
            confidence: Confidence::Comprovado,
            title: format!("Kernel NonPaged Pool elevado ({})", fmt_mb(np_bytes)),
            summary: "Drivers de kernel estão retendo memória física não paginável (frequentemente amplificado por varredura de antivírus em pastas de build/jogos).".into(),
            evidence: ev,
            fixes: Vec::new(),
            guide,
        });
    }

    if !covered_oom_c4 && oom_high {
        let mut ev = vec![format!("{} eventos `Resource-Exhaustion-Detector` (ID 2004) em 30 dias.", snap.memory.oom_2004_30d.len())];
        if let Some(last) = snap.memory.oom_2004_30d.first() {
            let sum_mb: u64 = last.top_procs.iter().map(|(_, m)| *m).sum();
            let list: Vec<String> = last.top_procs.iter().map(|(n, m)| format!("{n} ({m} MB)")).collect();
            ev.push(format!("Último ({}): teto de commit {} MB · top processos: {}.", last.time, last.commit_limit_mb, list.join(", ")));
            if last.commit_limit_mb > 0 && sum_mb * 2 < last.commit_limit_mb {
                ev.push("Soma dos top 3 processos está bem abaixo do teto de commit — indica acúmulo distribuído em kernel pool ou uptime longo.".into());
            }
        }
        out.push(Diagnosis {
            id: "mem-oom-2004".into(),
            code: "MEM_OOM".into(),
            domain: Domain::Memoria,
            severity: Severity::Alto,
            confidence: Confidence::Comprovado,
            title: "Esgotamento recorrente de memória virtual (Commit Limit)".into(),
            summary: "O Windows atingiu o teto de memória virtual repetidas vezes, causando fechamento súbito de jogos e aplicativos.".into(),
            evidence: ev,
            fixes: Vec::new(),
            guide: None,
        });
    }

    if !snap.memory.pagefile_enabled {
        out.push(Diagnosis {
            id: "mem-pagefile-off".into(),
            code: "MEM_PAGEFILE_OFF".into(),
            domain: Domain::Memoria,
            severity: Severity::Critico,
            confidence: Confidence::Comprovado,
            title: "Arquivo de paginação (pagefile.sys) desligado".into(),
            summary: "Com o pagefile desligado, jogos e compilações fecham abruptamente ao atingir o teto de commit mesmo havendo RAM livre.".into(),
            evidence: vec![format!("Commit total ({}) quase igual à RAM física ({}).", fmt_gb(snap.memory.total_commit_bytes), fmt_gb(snap.memory.total_phys_bytes))],
            fixes: Vec::new(),
            guide: None,
        });
    } else if !covered_c_space_c4
        && snap.memory.pagefile_fixed_c_mb.is_some_and(|mb| mb >= 16_000)
        && c_vol.is_some_and(|v| v.free_bytes < (25 << 30))
    {
        if let Some(target) = find_pagefile_target_ssd(snap) {
            out.push(Diagnosis {
                id: "mem-pagefile-c-choke".into(),
                code: "MEM_PAGEFILE_C".into(),
                domain: Domain::Memoria,
                severity: Severity::Alto,
                confidence: Confidence::Comprovado,
                title: format!("Pagefile fixo ({} MB) estrangulando C:", snap.memory.pagefile_fixed_c_mb.unwrap_or(0)),
                summary: format!("Há outra partição NTFS em SSD ({target}:) com folga acima de 80 GB para abrigar o pagefile gerenciado pelo sistema."),
                evidence: vec![format!("C: livre: {} · PagingFiles: {}", fmt_gb(c_vol.unwrap().free_bytes), snap.memory.paging_files_raw.join("; "))],
                fixes: vec![pagefile_move_fix(target)],
                guide: None,
            });
        }
    }

    // Vazamento de processo (GDI > 5000, USER > 5000, Handles > 15000)
    for p in &snap.memory.top_leaks {
        let low = p.name.to_ascii_lowercase();
        let is_sys = low == "system" || low == "svchost.exe";
        if p.gdi > 5_000 || p.user_objs > 5_000 {
            out.push(Diagnosis {
                id: format!("mem-gdi-leak-{}", p.pid),
                code: "MEM_GDI".into(),
                domain: Domain::Memoria,
                severity: Severity::Critico,
                confidence: Confidence::Comprovado,
                title: format!("Vazamento crítico de objetos GDI/USER em `{}`", p.name),
                summary: "O teto do Windows é 10.000 objetos por processo — ao encostar no limite, menus ficam pretos e o app trava.".into(),
                evidence: vec![format!("PID {} (`{}`): GDI {}, USER {}, Handles {}, RAM {} MB.", p.pid, p.name, p.gdi, p.user_objs, p.handles, p.ram_mb)],
                fixes: Vec::new(),
                guide: None,
            });
            break;
        } else if !is_sys && p.handles > 15_000 {
            out.push(Diagnosis {
                id: format!("mem-handle-leak-{}", p.pid),
                code: "MEM_HANDLES".into(),
                domain: Domain::Memoria,
                severity: Severity::Alto,
                confidence: Confidence::Forte,
                title: format!("Possível vazamento de Handles em `{}` ({} handles)", p.name, p.handles),
                summary: "Número incomum de handles abertos para um processo de usuário; reiniciar o aplicativo libera o consumo.".into(),
                evidence: vec![format!("PID {} (`{}`): {} handles · {} MB RAM.", p.pid, p.name, p.handles, p.ram_mb)],
                fixes: Vec::new(),
                guide: None,
            });
            break;
        }
    }

    // Driver Verifier esquecido ativo
    if !snap.memory.verify_drivers.is_empty() {
        out.push(Diagnosis {
            id: "mem-verifier-on".into(),
            code: "MEM_VERIFIER".into(),
            domain: Domain::Memoria,
            severity: Severity::Critico,
            confidence: Confidence::Comprovado,
            title: "Driver Verifier esquecido ativo no Windows".into(),
            summary: "O Driver Verifier força checagens pesadas em cada chamada de kernel, derrubando drasticamente o FPS e provocando BSODs.".into(),
            evidence: vec![format!("Memory Management\\VerifyDrivers = `{}`.", snap.memory.verify_drivers)],
            fixes: vec![AutoFix {
                id: "reset-verifier".into(),
                title: "Desligar Driver Verifier (`verifier /reset`)".into(),
                what_changes: "Limpa as chaves VerifyDrivers/VerifyDriverLevel via `verifier /reset`.".into(),
                tier: RiskTier::S2,
                needs_admin: true,
                needs_reboot: true,
                reversible: false,
                risk_warning: "Desativa apenas o modo de depuração do Driver Verifier e requer reinício para surtir efeito.".into(),
                op: FixOp::ResetDriverVerifier,
            }],
            guide: None,
        });
    }

    // =========================================================================
    // 3.5 Vídeo, Monitor, GPU, Camadas Vulkan e Overlays
    // =========================================================================
    let total_gpu_errs = snap.video.nvlddmkm_153_30d + snap.video.nvlddmkm_other_30d + snap.video.amd_gpu_errors_30d + snap.video.display_tdr_4101_30d;
    if !covered_pcie_gpu && (total_gpu_errs >= 3 || snap.video.nvlddmkm_153_3d >= 1) {
        let mut ev = vec![format!(
            "nvlddmkm 153: {} (30d) / {} (3d) · outros GPU: {} · TDR 4101: {}.",
            snap.video.nvlddmkm_153_30d,
            snap.video.nvlddmkm_153_3d,
            snap.video.nvlddmkm_other_30d + snap.video.amd_gpu_errors_30d,
            snap.video.display_tdr_4101_30d
        )];
        if !snap.video.edid_overrides.is_empty() {
            ev.push(format!("EDID_OVERRIDE ativo em: {}.", snap.video.edid_overrides.join(", ")));
        }
        ev.push(format!(
            "HAGS: {} · MPO: {}.",
            match snap.video.hags_on { Some(true) => "Ligado", Some(false) => "Desligado", None => "Padrão" },
            if snap.video.mpo_disabled { "Desligado (OverlayTestMode=5)" } else { "Ligado (padrão)" }
        ));
        let mpo_toggle = AutoFix {
            id: "toggle-mpo".into(),
            title: if snap.video.mpo_disabled { "Religar MPO do DWM (padrão)" } else { "Desligar MPO temporariamente para teste" }.into(),
            what_changes: "Alterna `HKLM\\SOFTWARE\\Microsoft\\Windows\\Dwm\\OverlayTestMode` (5 = desligado, ausente = padrão).".into(),
            tier: RiskTier::S2,
            needs_admin: true,
            needs_reboot: true,
            reversible: true,
            risk_warning: "Pede reinício. Desligar MPO pode eliminar engasgos/telas pretas em HDMI 2.1/VRR e pode ser revertido no Diário.".into(),
            op: FixOp::ToggleMpo { disable: !snap.video.mpo_disabled },
        };
        out.push(Diagnosis {
            id: "vid-gpu-tdr".into(),
            code: "VID_TDR".into(),
            domain: Domain::Video,
            severity: if total_gpu_errs >= 5 || snap.video.nvlddmkm_153_3d >= 2 { Severity::Critico } else { Severity::Alto },
            confidence: Confidence::Comprovado,
            title: "Erros de driver de vídeo / TDR detectados".into(),
            summary: "O driver gráfico sofreu reinicializações ou falhas recentes. Em telas HDMI 2.1/VRR, teste Win+Ctrl+Shift+B quando engasgar e avalie MPO/DDU.".into(),
            evidence: ev,
            fixes: vec![mpo_toggle],
            guide: None,
        });
    }

    // Monitor >= 120 Hz rodando em <= 60 Hz
    for disp in &snap.video.displays {
        if disp.max_hz >= 120 && disp.current_hz > 0 && disp.current_hz <= 60 {
            out.push(Diagnosis {
                id: format!("vid-hz-{}", disp.device),
                code: "VID_HZ".into(),
                domain: Domain::Video,
                severity: Severity::Alto,
                confidence: Confidence::Comprovado,
                title: format!("Monitor capaz de {} Hz rodando em {} Hz", disp.max_hz, disp.current_hz),
                summary: "A taxa de atualização está limitada a 60 Hz na resolução atual.".into(),
                evidence: vec![format!("{} ({}×{}): atual {} Hz · máximo suportado {} Hz.", disp.device, disp.width, disp.height, disp.current_hz, disp.max_hz)],
                fixes: Vec::new(),
                guide: Some(StepGuide {
                    title: "Ajustar taxa de atualização no Windows".into(),
                    risk_banner: "Sem risco: o Windows reverte automaticamente em 15 segundos se a tela não suportar o modo.".into(),
                    prechecks: Vec::new(),
                    steps: vec![GuideStep {
                        text: format!("Abra Configurações > Sistema > Tela > Tela avançada e troque de {} Hz para {} Hz.", disp.current_hz, disp.max_hz),
                        copy_block: None,
                        shortcut: Some(("Abrir Tela do Windows".into(), Shortcut::DisplaySettings)),
                    }],
                }),
            });
        }
    }

    // GPU presa em P0 no idle por perfil global "Desempenho máximo"
    if let Some(nv) = &snap.video.nvml {
        if nv.util < 5.0 && nv.watts > 30.0 && nv.pstate == Some(0) && snap.video.nv_global_pstate_pref == Some(1) {
            out.push(Diagnosis {
                id: "vid-gpu-p0-idle".into(),
                code: "VID_P0".into(),
                domain: Domain::Video,
                severity: Severity::Medio,
                confidence: Confidence::Comprovado,
                title: format!("GPU presa em P0 em repouso ({:.0} W no perfil global)", nv.watts),
                summary: "O perfil global NVIDIA está em 'Preferir desempenho máximo', impedindo a placa de baixar clocks e consumo na área de trabalho.".into(),
                evidence: vec![format!("NVML: uso {:.0}%, {:.1} W, P-State P0 · DRS global 0x1057EB71 = 1.", nv.util, nv.watts)],
                fixes: vec![AutoFix {
                    id: "nv-global-pstate-default".into(),
                    title: "Voltar energia global da NVIDIA para Padrão".into(),
                    what_changes: "Remove o override global `0x1057EB71` (mantendo seus perfis por jogo intactos).".into(),
                    tier: RiskTier::S1,
                    needs_admin: false,
                    needs_reboot: false,
                    reversible: true,
                    risk_warning: "Sem risco: a GPU sobe normalmente para P0 ao abrir jogos e economiza energia/temperatura no desktop.".into(),
                    op: FixOp::NvidiaGlobalDefaultPstate,
                }],
                guide: None,
            });
        }
    }

    // Camadas Vulkan quebradas ou profilers pesados ativos
    let missing_vk: Vec<&VulkanLayerSnap> = snap.video.vulkan_layers.iter().filter(|l| !l.exists).collect();
    if !missing_vk.is_empty() {
        let fixes: Vec<AutoFix> = missing_vk
            .iter()
            .filter(|l| l.hive == "HKCU")
            .take(5)
            .enumerate()
            .map(|(i, l)| AutoFix {
                id: format!("clean-vk-{i}"),
                title: format!("Remover camada Vulkan inexistente ({})", l.path.rsplit('\\').next().unwrap_or(&l.path)),
                what_changes: format!("Apaga a entrada órfã em {}\\{}.", l.hive, l.key),
                tier: RiskTier::S1,
                needs_admin: false,
                needs_reboot: false,
                reversible: true,
                risk_warning: "O arquivo .json já não existe no disco; remover evita atrasos na inicialização de jogos Vulkan.".into(),
                op: FixOp::CleanMissingVulkanLayer {
                    hive: l.hive.clone(),
                    key: l.key.clone(),
                    value_name: l.path.clone(),
                },
            })
            .collect();
        out.push(Diagnosis {
            id: "vid-vulkan-missing".into(),
            code: "VID_VK_ORPHAN".into(),
            domain: Domain::Video,
            severity: Severity::Medio,
            confidence: Confidence::Comprovado,
            title: format!("{} camada(s) Vulkan apontando para arquivo inexistente", missing_vk.len()),
            summary: "Restos de ferramentas desinstaladas no registro do Vulkan podem atrasar ou derrubar jogos Vulkan.".into(),
            evidence: missing_vk.iter().take(5).map(|l| format!("[{}] {}", l.hive, l.path)).collect(),
            fixes,
            guide: None,
        });
    }
    let heavy_vk: Vec<&VulkanLayerSnap> = snap.video.vulkan_layers.iter().filter(|l| l.exists && l.is_heavy_profiler).collect();
    if !heavy_vk.is_empty() {
        out.push(Diagnosis {
            id: "vid-vulkan-profiler".into(),
            code: "VID_VK_PROF".into(),
            domain: Domain::Video,
            severity: Severity::Dica,
            confidence: Confidence::Comprovado,
            title: "Camada implícita de profiler/overlay Vulkan ativa globalmente".into(),
            summary: "Camadas como Nsight, RenderDoc ou Overwolf injetam em todo app Vulkan e podem causar stutter ou conflito com anti-cheat.".into(),
            evidence: heavy_vk.iter().map(|l| format!("[{}] {}", l.hive, l.path)).collect(),
            fixes: Vec::new(),
            guide: None,
        });
    }

    // Múltiplos overlays simultâneos
    if snap.video.active_overlays.len() >= 3 {
        out.push(Diagnosis {
            id: "vid-overlays".into(),
            code: "VID_OVERLAYS".into(),
            domain: Domain::Video,
            severity: Severity::Dica,
            confidence: Confidence::Indicativo,
            title: format!("{} overlays/hooks ativos ao mesmo tempo", snap.video.active_overlays.len()),
            summary: "Vários hooks de tela simultâneos aumentam risco de microstutter e crash em jogos DirectX/Vulkan.".into(),
            evidence: vec![format!("Detectados agora: {}.", snap.video.active_overlays.join(", "))],
            fixes: Vec::new(),
            guide: None,
        });
    }

    // =========================================================================
    // 3.6 Drivers, PnP, USB, DPC/Interrupt, NIC, Serviços em loop
    // =========================================================================
    if !snap.drivers.pnp_problems.is_empty() {
        out.push(Diagnosis {
            id: "drv-pnp-problems".into(),
            code: "DRV_PNP".into(),
            domain: Domain::Drivers,
            severity: Severity::Alto,
            confidence: Confidence::Comprovado,
            title: format!("{} dispositivo(s) com falha PnP no Gerenciador de Dispositivos", snap.drivers.pnp_problems.len()),
            summary: "Dispositivos com erro de inicialização ou driver ausente podem causar timeouts no boot e instabilidade USB/PCIe.".into(),
            evidence: snap
                .drivers
                .pnp_problems
                .iter()
                .take(6)
                .map(|p| format!("{} (código {}): {}", p.name, p.problem_code, p.problem_label))
                .collect(),
            fixes: Vec::new(),
            guide: None,
        });
    }

    if !snap.drivers.legacy_drivers.is_empty() || !snap.drivers.duplicate_driver_pairs.is_empty() || !snap.drivers.usbhub3_upper_filters.is_empty() {
        let mut ev = Vec::new();
        let mut fixes = Vec::new();
        for l in &snap.drivers.legacy_drivers {
            ev.push(format!("Driver legado ativo: `{}` ({}) — ano {}.", l.service, l.path, l.year));
            fixes.push(AutoFix {
                id: format!("disable-drv-{}", l.service),
                title: format!("Desativar driver legado `{}`", l.service),
                what_changes: format!("Define Start = 4 (Desativado) no serviço de driver `{}`.", l.service),
                tier: RiskTier::S3,
                needs_admin: true,
                needs_reboot: true,
                reversible: true,
                risk_warning: "ALTO IMPACTO: o periférico ou aplicativo antigo que depende deste driver deixará de funcionar até reverter no Diário.".into(),
                op: FixOp::DisableLegacyDriver { service: l.service.clone() },
            });
        }
        for (a, b) in &snap.drivers.duplicate_driver_pairs {
            ev.push(format!("Par duplicado de drivers virtuais rodando juntos: `{a}` + `{b}`."));
        }
        if !snap.drivers.usbhub3_upper_filters.is_empty() {
            ev.push(format!("Filtros superiores em USB/USBHUB3: {}.", snap.drivers.usbhub3_upper_filters.join(", ")));
        }
        out.push(Diagnosis {
            id: "drv-legacy-dups".into(),
            code: "DRV_LEGACY".into(),
            domain: Domain::Drivers,
            severity: Severity::Medio,
            confidence: Confidence::Forte,
            title: "Drivers de kernel legados, duplicados ou filtros USB detectados".into(),
            summary: "Drivers antigos de terceiros em modo kernel costumam quebrar HVCI, causar BSODs ou conflitar com dispositivos virtuais.".into(),
            evidence: ev,
            fixes,
            guide: None,
        });
    }

    if !snap.drivers.outdated_drivers.is_empty() {
        out.push(Diagnosis {
            id: "drv-outdated".into(),
            code: "DRV_OLD".into(),
            domain: Domain::Drivers,
            severity: Severity::Medio,
            confidence: Confidence::Forte,
            title: format!("{} driver(s) principais defasados (Chipset/Rede/GPU)", snap.drivers.outdated_drivers.len()),
            summary: "Atualizar pelos pacotes oficiais do fabricante corrige travamentos de energia, USB e desempenho.".into(),
            evidence: snap
                .drivers
                .outdated_drivers
                .iter()
                .map(|d| format!("[{}] {} — versão {} ({}, {} meses).", d.category, d.device_name, d.version, d.driver_date, d.age_months))
                .collect(),
            fixes: Vec::new(),
            guide: None,
        });
    }

    // Tempestade de DPC / Interrupções
    if snap.cpu.dpc_pct > 5.0 || snap.cpu.interrupt_pct > 5.0 {
        out.push(Diagnosis {
            id: "drv-dpc-storm".into(),
            code: "DRV_DPC".into(),
            domain: Domain::Drivers,
            severity: Severity::Alto,
            confidence: Confidence::Comprovado,
            title: format!("Latência DPC/Interrupções elevada (DPC {:.1}% · ISR {:.1}%)", snap.cpu.dpc_pct, snap.cpu.interrupt_pct),
            summary: "Um driver de kernel está consumindo tempo excessivo de CPU em interrupções — causa típica de estalos no áudio e stutter global.".into(),
            evidence: vec![
                format!("PDH % DPC Time: {:.1}% · % Interrupt Time: {:.1}%.", snap.cpu.dpc_pct, snap.cpu.interrupt_pct),
                format!("Resolução atual do timer: {} ms.", snap.cpu.timer_resolution_100ns.map_or("n/d".into(), |v| format!("{:.2}", v as f64 / 10_000.0))),
            ],
            fixes: Vec::new(),
            guide: None,
        });
    }

    // Economia agressiva da NIC em desktop
    if !snap.power.has_battery && !snap.drivers.nic_power_saving.is_empty() {
        let mut ev = Vec::new();
        let mut fixes = Vec::new();
        for nic in &snap.drivers.nic_power_saving {
            let flags: Vec<String> = nic.active_flags.iter().map(|(k, v)| format!("{k}={v}")).collect();
            ev.push(format!("{}: {}", nic.name, flags.join(", ")));
            fixes.push(AutoFix {
                id: format!("nic-eee-{}", nic.reg_subkey),
                title: format!("Desativar economia agressiva (EEE/Green) em {}", nic.name),
                what_changes: format!("Define {} como 0 na chave de classe Net\\{}.", flags.join(", "), nic.reg_subkey),
                tier: RiskTier::S2,
                needs_admin: true,
                needs_reboot: true,
                reversible: true,
                risk_warning: "Pede reinício ou reconexão da rede. Pode aumentar ligeiramente o consumo da placa de rede em repouso; reversível no Diário.".into(),
                op: FixOp::DisableNicPowerSaving {
                    reg_subkey: nic.reg_subkey.clone(),
                    values: nic.active_flags.iter().map(|(k, _)| (k.clone(), "0".to_string())).collect(),
                },
            });
        }
        out.push(Diagnosis {
            id: "drv-nic-eee".into(),
            code: "DRV_NIC_EEE".into(),
            domain: Domain::Drivers,
            severity: Severity::Dica,
            confidence: Confidence::Indicativo,
            title: "Placa de rede com economia agressiva (EEE / Green Ethernet) em desktop".into(),
            summary: "Em desktops ligados na tomada, EEE/PowerSaving pode introduzir micro-quedas ou picos de ping.".into(),
            evidence: ev,
            fixes,
            guide: None,
        });
    }

    // Falhas USB / Bluetooth
    if snap.drivers.usb_bt_failures_30d >= 4 {
        out.push(Diagnosis {
            id: "drv-usb-bt".into(),
            code: "DRV_USB_BT".into(),
            domain: Domain::Drivers,
            severity: Severity::Medio,
            confidence: Confidence::Forte,
            title: format!("Falhas repetidas de USB ou Bluetooth ({} em 30 dias)", snap.drivers.usb_bt_failures_30d),
            summary: "Verifique a porta/hub USB, alimentação dos periféricos e a versão de Chipset/BIOS.".into(),
            evidence: snap.drivers.usb_bt_details.clone(),
            fixes: Vec::new(),
            guide: None,
        });
    }

    // Serviços caindo em loop (SCM 7034)
    if !snap.drivers.looping_services.is_empty() {
        let mut ev = Vec::new();
        let mut fixes = Vec::new();
        for s in snap.drivers.looping_services.iter().take(4) {
            ev.push(format!("Serviço `{}` caiu {} vezes em {} dias/boots diferentes (SCM 7034/7031).", s.name, s.crash_count_30d, s.distinct_boots));
            if !fixes::is_protected_service(&s.name) {
                fixes.push(AutoFix {
                    id: format!("disable-svc-{}", s.name),
                    title: format!("Desativar serviço em loop `{}`", s.name),
                    what_changes: format!("Para e define o serviço `{}` como Desativado (reversível no Diário).", s.name),
                    tier: RiskTier::S2,
                    needs_admin: true,
                    needs_reboot: false,
                    reversible: true,
                    risk_warning: format!("A função associada ao serviço `{}` deixará de rodar até você reativar no Diário.", s.name),
                    op: FixOp::DisableLoopingService { service: s.name.clone() },
                });
            }
        }
        out.push(Diagnosis {
            id: "drv-looping-svc".into(),
            code: "DRV_SVC_LOOP".into(),
            domain: Domain::Drivers,
            severity: Severity::Medio,
            confidence: Confidence::Comprovado,
            title: format!("{} serviço(s) caindo em loop repetidamente", snap.drivers.looping_services.len()),
            summary: "Serviços quebrados consomem CPU e geram spam no Event Log a cada inicialização.".into(),
            evidence: ev,
            fixes,
            guide: None,
        });
    }

    // Apps caindo >= 5x em 7d ou Winlogon 1002
    if !snap.drivers.crashing_apps.is_empty() || snap.drivers.winlogon_1002_30d >= 2 {
        let mut ev = Vec::new();
        for a in snap.drivers.crashing_apps.iter().take(4) {
            ev.push(format!("`{}` fechou com erro (App 1000) {} vezes em 7 dias.", a.exe, a.count_7d));
        }
        if snap.drivers.winlogon_1002_30d >= 2 {
            ev.push(format!("Winlogon 1002 (shell reiniciado): {} vezes em 30 dias.", snap.drivers.winlogon_1002_30d));
        }
        out.push(Diagnosis {
            id: "drv-app-crashes".into(),
            code: "DRV_APP_CRASH".into(),
            domain: Domain::Drivers,
            severity: Severity::Medio,
            confidence: Confidence::Comprovado,
            title: "Aplicativos fechando com erro repetidamente".into(),
            summary: "Um executável está falhando em sequência (Application Error 1000) ou o shell está reiniciando.".into(),
            evidence: ev,
            fixes: Vec::new(),
            guide: None,
        });
    }

    // =========================================================================
    // 3.7 Energia, Planos Ativos e Configurações do Windows
    // =========================================================================
    if snap.power.proc_throttle_max_ac.is_some_and(|m| m > 0 && m < 100) {
        let cur = snap.power.proc_throttle_max_ac.unwrap();
        let fixes = power_fix(
            snap,
            "proc-max-100",
            "Restaurar estado máximo do processador para 100%",
            "Define PROCTHROTTLEMAX = 100% no plano de energia AC ativo.",
            collect::SUB_PROC,
            collect::SET_PROC_MAX,
            100,
            "CPU máximo = 100%",
        )
        .into_iter()
        .collect();
        out.push(Diagnosis {
            id: "pwr-cpu-cap".into(),
            code: "PWR_CPU_CAP".into(),
            domain: Domain::Energia,
            severity: Severity::Critico,
            confidence: Confidence::Comprovado,
            title: format!("Processador capado em {cur}% no plano `{}`", snap.power.active_name),
            summary: "O estado máximo do processador abaixo de 100% desliga o Turbo Boost e corta drasticamente o desempenho.".into(),
            evidence: vec![format!("Plano ativo `{}`: PROCTHROTTLEMAX (AC) = {cur}%.", snap.power.active_name)],
            fixes,
            guide: None,
        });
    }

    let has_hdd = snap.storage.disks.iter().any(|d| !d.ssd);
    if has_hdd && snap.power.disk_idle_ac_sec.is_some_and(|s| s > 0) {
        let secs = snap.power.disk_idle_ac_sec.unwrap();
        let fixes = power_fix(
            snap,
            "disk-idle-0",
            "Desligar spin-down de HDs (DISKIDLE = 0)",
            "Define 'Desligar disco rígido após' = Nunca (0) no plano AC ativo.",
            collect::SUB_DISK,
            collect::SET_DISKIDLE,
            0,
            "DISKIDLE = 0 (Nunca)",
        )
        .into_iter()
        .collect();
        out.push(Diagnosis {
            id: "pwr-disk-idle".into(),
            code: "PWR_DISKIDLE".into(),
            domain: Domain::Energia,
            severity: Severity::Medio,
            confidence: Confidence::Comprovado,
            title: format!("Spin-down de HD mecânico ativo ({} min)", secs / 60),
            summary: "Desligar HDs mecânicos após inatividade provoca travamentos de 3–5 segundos toda vez que o Explorer ou um jogo precisa acordá-los.".into(),
            evidence: vec![format!("Plano `{}`: DISKIDLE AC = {secs} s com HD mecânico presente.", snap.power.active_name)],
            fixes,
            guide: None,
        });
    }

    let has_usb_disk = snap.storage.disks.iter().any(|d| d.bus.eq_ignore_ascii_case("USB"));
    if !snap.power.has_battery && (has_usb_disk || snap.drivers.usb_bt_failures_30d > 0) && snap.power.usb_selective_suspend_ac == Some(1) {
        let fixes = power_fix(
            snap,
            "usb-susp-0",
            "Desligar Suspensão Seletiva USB (AC)",
            "Define USB_SUSP = 0 (Desativado) no plano de energia ativo.",
            collect::SUB_USB,
            collect::SET_USB_SUSP,
            0,
            "USB Selective Suspend = Desligado",
        )
        .into_iter()
        .collect();
        out.push(Diagnosis {
            id: "pwr-usb-susp".into(),
            code: "PWR_USB".into(),
            domain: Domain::Energia,
            severity: Severity::Medio,
            confidence: Confidence::Forte,
            title: "Suspensão seletiva USB ativa em desktop".into(),
            summary: "Pode derrubar HDs externos USB, DACs de áudio e receptores sem fio durante o uso.".into(),
            evidence: vec![format!("Plano `{}`: USB_SUSP AC = Ligado (desktop sem bateria).", snap.power.active_name)],
            fixes,
            guide: None,
        });
    }

    if !covered_pcie_gpu && !snap.power.has_battery && snap.power.pcie_aspm_ac.is_some_and(|v| v != 0) && snap.video.nvml.is_some() {
        let fixes = power_fix(
            snap,
            "pcie-aspm-off",
            "Desligar PCIe ASPM no plano AC",
            "Define Gerenciamento de Energia do Estado de Link PCIe = Desligado (0).",
            collect::SUB_PCIE,
            collect::SET_PCIE_ASPM,
            0,
            "PCIe ASPM = Desligado",
        )
        .into_iter()
        .collect();
        out.push(Diagnosis {
            id: "pwr-pcie-aspm".into(),
            code: "PWR_ASPM".into(),
            domain: Domain::Energia,
            severity: if total_gpu_errs > 0 { Severity::Alto } else { Severity::Dica },
            confidence: Confidence::Forte,
            title: "Economia de energia PCIe (ASPM) ativa em desktop".into(),
            summary: "Em desktops com GPU dedicada, ASPM pode induzir erros de link PCIe e engasgos ao acordar o barramento.".into(),
            evidence: vec![format!("Plano `{}`: PCIe ASPM AC = {}.", snap.power.active_name, snap.power.pcie_aspm_ac.unwrap_or(0))],
            fixes,
            guide: None,
        });
    }

    if snap.power.proc_throttle_min_ac == Some(100) && snap.power.active_name.to_ascii_lowercase().contains("repouso") {
        let fixes = power_fix(
            snap,
            "proc-min-5",
            "Reduzir estado mínimo da CPU para 5% no plano de repouso",
            "Define PROCTHROTTLEMIN = 5% no plano AC ativo.",
            collect::SUB_PROC,
            collect::SET_PROC_MIN,
            5,
            "CPU mínimo = 5%",
        )
        .into_iter()
        .collect();
        out.push(Diagnosis {
            id: "pwr-cpu-min-100".into(),
            code: "PWR_CPU_MIN".into(),
            domain: Domain::Energia,
            severity: Severity::Dica,
            confidence: Confidence::Comprovado,
            title: "Estado mínimo da CPU em 100% em plano de repouso".into(),
            summary: "Mantém clocks e tensão altos mesmo com o PC parado, aumentando calor e ruído das ventoinhas.".into(),
            evidence: vec![format!("Plano `{}`: PROCTHROTTLEMIN AC = 100%.", snap.power.active_name)],
            fixes,
            guide: None,
        });
    }

    if snap.windows.clear_pagefile_at_shutdown == Some(1) {
        out.push(Diagnosis {
            id: "win-clear-pf".into(),
            code: "WIN_CLEAR_PF".into(),
            domain: Domain::Energia,
            severity: Severity::Alto,
            confidence: Confidence::Comprovado,
            title: "`ClearPageFileAtShutdown` ligado (atrasa desligamento e desgasta SSD)".into(),
            summary: "O Windows está zerando gigabytes inteiros do pagefile a cada desligamento.".into(),
            evidence: vec!["Memory Management\\ClearPageFileAtShutdown = 1.".into()],
            fixes: vec![AutoFix {
                id: "clear-pf-zero".into(),
                title: "Desligar ClearPageFileAtShutdown (= 0)".into(),
                what_changes: "Grava ClearPageFileAtShutdown = 0 (padrão do Windows).".into(),
                tier: RiskTier::S2,
                needs_admin: true,
                needs_reboot: false,
                reversible: true,
                risk_warning: "Comportamento padrão do Windows; apenas máquinas com exigência de conformidade forense mantêm zeragem no desligamento.".into(),
                op: FixOp::SetClearPageFileAtShutdownZero,
            }],
            guide: None,
        });
    }

    if snap.windows.wait_to_kill_service_ms.is_some_and(|ms| ms > 15_000) {
        out.push(Diagnosis {
            id: "win-wait-kill".into(),
            code: "WIN_WAIT_KILL".into(),
            domain: Domain::Energia,
            severity: Severity::Medio,
            confidence: Confidence::Comprovado,
            title: format!("`WaitToKillServiceTimeout` alto ({} ms)", snap.windows.wait_to_kill_service_ms.unwrap()),
            summary: "Serviços que travam no encerramento seguram o desligamento por mais tempo do que o normal.".into(),
            evidence: vec![format!("Control\\WaitToKillServiceTimeout = {} ms (padrão: 5000 ms).", snap.windows.wait_to_kill_service_ms.unwrap())],
            fixes: Vec::new(),
            guide: None,
        });
    }

    if snap.windows.hiberboot_enabled == Some(1) && snap.memory.uptime_hours > 168 && (total_gpu_errs > 0 || !snap.drivers.pnp_problems.is_empty()) {
        out.push(Diagnosis {
            id: "win-fast-startup".into(),
            code: "WIN_HIBERBOOT".into(),
            domain: Domain::Energia,
            severity: Severity::Dica,
            confidence: Confidence::Indicativo,
            title: format!("Inicialização Rápida ligada com {} dias de uptime e falhas de driver", snap.memory.uptime_hours / 24),
            summary: "Desligar o Windows com Fast Startup hiberna o kernel em vez de zerá-lo, preservando estados corrompidos de drivers.".into(),
            evidence: vec![format!("HiberbootEnabled = 1 · Uptime do kernel: {} horas.", snap.memory.uptime_hours)],
            fixes: vec![AutoFix {
                id: "disable-fast-startup".into(),
                title: "Desligar Inicialização Rápida (HiberbootEnabled = 0)".into(),
                what_changes: "Define `Power\\HiberbootEnabled = 0` para que Desligar faça boot limpo do kernel.".into(),
                tier: RiskTier::S2,
                needs_admin: true,
                needs_reboot: true,
                reversible: true,
                risk_warning: "Pede reinício. O boot após Desligar pode levar alguns segundos a mais, mas evita carregar estado corrompido de drivers.".into(),
                op: FixOp::DisableFastStartup,
            }],
            guide: None,
        });
    }

    if !snap.windows.trusted_installer_ok {
        out.push(Diagnosis {
            id: "win-trusted-installer".into(),
            code: "WIN_TI".into(),
            domain: Domain::Energia,
            severity: Severity::Critico,
            confidence: Confidence::Comprovado,
            title: "Serviço TrustedInstaller alterado".into(),
            summary: "O caminho do TrustedInstaller foi modificado, o que quebra Windows Update e reparos do sistema.".into(),
            evidence: vec!["Services\\TrustedInstaller\\ImagePath não aponta para TrustedInstaller.exe.".into()],
            fixes: vec![AutoFix {
                id: "run-dism-sfc".into(),
                title: "Abrir reparo do Windows (DISM + SFC)".into(),
                what_changes: "Abre a ferramenta Reparar o Windows (DISM + SFC) na página Ferramentas.".into(),
                tier: RiskTier::S3,
                needs_admin: true,
                needs_reboot: false,
                reversible: false,
                risk_warning: "Leva de 10 a 30 minutos e usa o disco do sistema. Confirme que o disco do Windows está saudável antes.".into(),
                op: FixOp::RunDismSfc,
            }],
            guide: None,
        });
    }

    if snap.windows.reboot_pending {
        out.push(Diagnosis {
            id: "win-reboot-pending".into(),
            code: "WIN_REBOOT".into(),
            domain: Domain::Energia,
            severity: Severity::Medio,
            confidence: Confidence::Comprovado,
            title: "Reinício pendente do Windows".into(),
            summary: "Há atualizações aguardando reinício — reinicie antes de aplicar ajustes ou avaliar reparos.".into(),
            evidence: vec!["Chave RebootPending / RebootRequired ativa no registro.".into()],
            fixes: Vec::new(),
            guide: None,
        });
    }

    // Ordenação: Crítico -> Alto -> Médio -> Dica -> OK, depois por confiança.
    out.sort_by_key(|d| (d.severity, d.confidence));

    // Se nenhum problema real foi encontrado, devolve cartão OK limpo.
    if !out.iter().any(|d| matches!(d.severity, Severity::Critico | Severity::Alto | Severity::Medio)) {
        out.insert(
            0,
            Diagnosis {
                id: "sys-ok".into(),
                code: "OK".into(),
                domain: Domain::Hardware,
                severity: Severity::Ok,
                confidence: Confidence::Comprovado,
                title: t("Nenhum problema crítico ou moderado detectado"),
                summary: t("PCIe, discos, boot, memória, vídeo, drivers e energia passaram nas checagens sem alertas graves."),
                evidence: vec![format!(
                    "Varredura concluída em {:.1} s ({}).",
                    snap.collect_duration_ms as f64 / 1000.0,
                    if snap.elevated { "modo Administrador" } else { "modo padrão sem UAC" }
                )],
                fixes: Vec::new(),
                guide: None,
            },
        );
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::nvml::NvmlDiag;

    fn base_healthy_snap() -> SystemSnapshot {
        SystemSnapshot {
            collected_at_ms: 1_765_000_000_000,
            collect_duration_ms: 1800,
            elevated: true,
            memory: MemorySnap {
                total_phys_bytes: 32 << 30,
                avail_phys_bytes: 18 << 30,
                total_commit_bytes: 40 << 30,
                avail_commit_bytes: 24 << 30,
                pagefile_enabled: true,
                pool: pool::PoolSnap {
                    nonpaged_bytes: 380 << 20,
                    paged_bytes: 420 << 20,
                    ..Default::default()
                },
                ..Default::default()
            },
            storage: StorageSnap {
                disks: vec![DiskSnap {
                    number: 0,
                    model: "Kingston NV2 1TB".into(),
                    serial: "NV2-001".into(),
                    bus: "NVMe".into(),
                    ssd: true,
                    size_bytes: 1000 << 30,
                    is_windows_disk: true,
                    volumes: vec![DiskVolumeSnap {
                        letter: 'C',
                        label: "Windows".into(),
                        fs: "NTFS".into(),
                        total_bytes: 500 << 30,
                        free_bytes: 220 << 30,
                        dirty: Some(false),
                    }],
                    ..Default::default()
                }],
                ..Default::default()
            },
            windows: WindowsCfgSnap {
                build: 26100,
                trusted_installer_ok: true,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn healthy_pc_reports_ok() {
        let rep = evaluate_snapshot(base_healthy_snap());
        assert_eq!(rep.counts.critico, 0);
        assert_eq!(rep.counts.alto, 0);
        assert_eq!(rep.counts.medio, 0);
        assert_eq!(rep.diagnoses[0].severity, Severity::Ok);
    }

    #[test]
    fn c1_and_c5_correlate_failing_sata_disk_and_shared_controller() {
        let mut s = base_healthy_snap();
        let ctrl = "PCI\\VEN_1022&DEV_7901\\SATA0".to_string();
        s.storage.disks.push(DiskSnap {
            number: 1,
            model: "ST3000DM001".into(),
            serial: "Z1F999".into(),
            bus: "SATA".into(),
            ssd: false,
            size_bytes: 3000 << 30,
            is_windows_disk: false,
            volumes: vec![DiskVolumeSnap { letter: 'F', fs: "NTFS".into(), total_bytes: 2800 << 30, free_bytes: 500 << 30, ..Default::default() }],
            smart_read: true,
            smart_failing: true,
            smart_pending: 48,
            disk_err_7_30d: 19,
            controller_reset_129_30d: 6,
            controller_id: ctrl.clone(),
            controller_name: "AMD SATA Controller".into(),
            ..Default::default()
        });
        s.storage.disks.push(DiskSnap {
            number: 2,
            model: "WDC WD20EZBX".into(),
            serial: "WD-200".into(),
            bus: "SATA".into(),
            ssd: false,
            size_bytes: 2000 << 30,
            is_windows_disk: false,
            volumes: vec![DiskVolumeSnap { letter: 'N', fs: "NTFS".into(), total_bytes: 1800 << 30, free_bytes: 900 << 30, ..Default::default() }],
            smart_read: true,
            smart_pending: 16,
            controller_id: ctrl,
            controller_name: "AMD SATA Controller".into(),
            ..Default::default()
        });
        s.timeline.cycles.push(timeline::CycleTimeline {
            started_at: "2026-12-10T22:00:00".into(),
            phase2_kernel_ms: Some(270_200),
            total_shutdown_ms: Some(270_500),
            flush_culprit: Some(timeline::NtfsStall {
                volume: "F:".into(),
                device_model: "ST3000DM001".into(),
                io_type: "Volume flush".into(),
                latency_ms: 270_200,
                ..Default::default()
            }),
            attribution: "Desligamento/reinício de 4m30.5s: 99.9% (4m30.2s) em `Volume flush` de `F:` (ST3000DM001)".into(),
            ..Default::default()
        });
        let rep = evaluate_snapshot(s);
        assert!(rep.diagnoses.iter().any(|d| d.code == "C1" && d.severity == Severity::Critico));
        assert!(rep.diagnoses.iter().any(|d| d.code == "C5" && d.evidence.iter().any(|e| e.contains("WDC WD20EZBX"))));
        // N: com 16 pendentes sem erro de I/O deve aparecer como alerta preventivo Alto (DISK_WARN).
        assert!(rep.diagnoses.iter().any(|d| d.code == "DISK_WARN" && d.severity == Severity::Alto && d.title.contains("N:")));
    }

    #[test]
    fn c3_correlates_pcie_x1_nvlddmkm_153_and_old_bios_with_bitlocker_precheck() {
        let mut s = base_healthy_snap();
        s.video.nvml = Some(NvmlDiag {
            name: "RTX 4070 SUPER".into(),
            driver: "566.36".into(),
            curr_pcie_gen: 4,
            max_pcie_gen: 4,
            curr_pcie_width: 1,
            max_pcie_width: 16,
            vram_total: 12 << 30,
            bar1_total: 256 << 20,
            ..Default::default()
        });
        s.video.nvlddmkm_153_30d = 7;
        s.video.nvlddmkm_153_3d = 2;
        s.smbios.board_manufacturer = "ASUSTeK COMPUTER INC.".into();
        s.smbios.board_product = "TUF GAMING B550M-PLUS (WI-FI)".into();
        s.smbios.bios_version = "2803".into();
        s.smbios.bios_date = "04/27/2022".into();
        s.smbios.bios_age_months = Some(56);
        s.security.bitlocker_status = Some(1);
        s.security.microsoft_account = true;

        let rep = evaluate_snapshot(s);
        let c3 = rep.diagnoses.iter().find(|d| d.code == "C3").expect("C3 missing");
        assert_eq!(c3.severity, Severity::Critico);
        let guide = c3.guide.as_ref().expect("C3 must carry BIOS/PCIe guide");
        assert!(guide.prechecks.iter().any(|(ok, msg)| !ok && msg.contains("BITLOCKER")));
        assert!(guide.prechecks.iter().any(|(ok, msg)| !ok && msg.contains("Conta Microsoft")));
        // BIOS age não deve duplicar fora de C3.
        assert!(!rep.diagnoses.iter().any(|d| d.code == "HW_BIOS"));
    }

    #[test]
    fn c4_correlates_pool_oom_and_c_pagefile_with_move_proposal() {
        let mut s = base_healthy_snap();
        s.storage.disks[0].volumes[0].free_bytes = 18 << 30;
        s.storage.disks[0].volumes.push(DiskVolumeSnap {
            letter: 'K',
            label: "Dados".into(),
            fs: "NTFS".into(),
            total_bytes: 500 << 30,
            free_bytes: 200 << 30,
            dirty: Some(false),
        });
        s.memory.pagefile_fixed_c_mb = Some(24_576);
        s.memory.pool.nonpaged_bytes = 2_400 << 20;
        s.memory.pool.top_nonpaged.push(pool::PoolTagEntry {
            tag: "#FCI".into(),
            nonpaged_bytes: 1_900 << 20,
            driver: "Bitdefender File Cache (atc.sys)".into(),
            category: "Antivírus".into(),
            is_antivirus: true,
            ..Default::default()
        });
        s.memory.detected_av.push("Bitdefender".into());
        s.memory.av_exclusion_paths.push("K:\\src".into());
        s.memory.oom_2004_30d = vec![OomEvent::default(), OomEvent::default(), OomEvent::default()];

        let rep = evaluate_snapshot(s);
        let c4 = rep.diagnoses.iter().find(|d| d.code == "C4").expect("C4 missing");
        assert_eq!(c4.severity, Severity::Critico);
        assert!(c4.fixes.iter().any(|f| matches!(f.op, FixOp::MovePagefile { target_drive: 'K' })));
        assert!(c4.guide.as_ref().is_some_and(|g| g.title.contains("Bitdefender")));
    }

    #[test]
    fn c2_and_standalone_rules_fire_correctly() {
        let mut s = base_healthy_snap();
        s.timeline.cycles.push(timeline::CycleTimeline {
            phase3_boot_kernel_ms: Some(50_000),
            boot_gap_ms: Some(38_000),
            boot_gap_target: Some("Montagem de volume (F:)".into()),
            attribution: "Boot de 52.0 s: 73.1% (38.0 s) em Montagem de volume (F:)".into(),
            ..Default::default()
        });
        s.video.displays.push(DisplayRefreshSnap {
            device: "\\\\.\\DISPLAY1".into(),
            width: 2560,
            height: 1440,
            current_hz: 60,
            max_hz: 165,
        });
        s.power.active_guid = "381b4222-f694-41f0-9685-ff5bb260df2e".into();
        s.power.active_name = "Equilibrado".into();
        s.power.proc_throttle_max_ac = Some(80);

        let rep = evaluate_snapshot(s);
        assert!(rep.diagnoses.iter().any(|d| d.code == "C2"));
        assert!(rep.diagnoses.iter().any(|d| d.code == "VID_HZ"));
        assert!(rep.diagnoses.iter().any(|d| d.code == "PWR_CPU_CAP" && d.severity == Severity::Critico));
    }
}

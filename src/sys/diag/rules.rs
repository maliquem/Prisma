//! Camada 2 — Motor puro de regras determinísticas e correlação de causa raiz (C1–C12 + domínios 3.1–3.7).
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

/// Decodificador estático dos ~50 BugChecks principais do Windows.
pub fn decode_bugcheck(code: u32) -> (&'static str, &'static str) {
    match code {
        0x0000_000A => ("IRQL_NOT_LESS_OR_EQUAL", "Driver acessou memória inválida em IRQL alto; atualize chipset, rede e áudio."),
        0x0000_0012 => ("TRAP_CAUSE_UNKNOWN", "Exceção de hardware/kernel desconhecida; verifique CPU, RAM e drivers recém-instalados."),
        0x0000_0019 => ("BAD_POOL_HEADER", "Corrupção do cabeçalho de Kernel Pool causada por driver de terceiros ou antivírus."),
        0x0000_001A => ("MEMORY_MANAGEMENT", "Falha grave na RAM ou pagefile; rode o Diagnóstico de Memória e confira XMP/DOCP."),
        0x0000_001D => ("NO_EXCEPTION_HANDLING_SUPPORT", "Erro raro de exceção no kernel."),
        0x0000_001E => ("KMODE_EXCEPTION_NOT_HANDLED", "Exceção não tratada em driver de kernel; confira drivers legados ou recém-atualizados."),
        0x0000_0020 => ("KERNEL_APC_PENDING_DURING_EXIT", "Driver saiu de thread com APC pendente no kernel (antivírus ou filtro de I/O)."),
        0x0000_0023 => ("FAT_FILE_SYSTEM", "Erro grave no sistema de arquivos FAT/exFAT ou unidade removível."),
        0x0000_0024 => ("NTFS_FILE_SYSTEM", "Erro grave no sistema de arquivos NTFS ou disco falhando; faça backup antes de reparar."),
        0x0000_002E => ("DATA_BUS_ERROR", "Erro de paridade ou hardware na memória RAM, cache L2/L3 ou barramento de dados."),
        0x0000_003B => ("SYSTEM_SERVICE_EXCEPTION", "Exceção de driver gráfico, antivírus ou filtro de kernel."),
        0x0000_003F => ("NO_MORE_SYSTEM_PTES", "Esgotamento de System PTEs por vazamento de driver de kernel."),
        0x0000_0044 => ("MULTIPLE_IRP_COMPLETE_REQUESTS", "Driver completou o mesmo IRP duas vezes (storage, USB ou antivírus)."),
        0x0000_004E => ("PFN_LIST_CORRUPT", "Lista de frames de página corrompida — RAM instável ou driver com buffer overflow."),
        0x0000_0050 => ("PAGE_FAULT_IN_NONPAGED_AREA", "Memória RAM instável, antivírus ou driver corrompido."),
        0x0000_0051 => ("REGISTRY_ERROR", "Hive do Registro corrompido ou falha de leitura/gravação no disco do sistema."),
        0x0000_0077 => ("KERNEL_STACK_INPAGE_ERROR", "Falha ao ler pilha do kernel do pagefile — verifique SSD/HD, cabo SATA ou RAM."),
        0x0000_007A => ("KERNEL_DATA_INPAGE_ERROR", "Falha ao ler página do pagefile/disco — forte sinal de SSD/HD ou cabo SATA com defeito."),
        0x0000_007B => ("INACCESSIBLE_BOOT_DEVICE", "Controladora de boot (NVMe/AHCI/VMD) ou partição do Windows inacessível."),
        0x0000_007E => ("SYSTEM_THREAD_EXCEPTION_NOT_HANDLED", "Driver de kernel falhou na inicialização ou operação."),
        0x0000_007F => ("UNEXPECTED_KERNEL_MODE_TRAP", "Estouro de pilha de kernel ou instabilidade de CPU/RAM/overclock."),
        0x0000_008E => ("KERNEL_MODE_EXCEPTION_NOT_HANDLED", "Exceção de modo kernel em driver de vídeo, áudio ou RAM."),
        0x0000_009C => ("MACHINE_CHECK_EXCEPTION", "Erro fatal de hardware detectado pela CPU (overclock, Vcore, temperatura ou placa-mãe)."),
        0x0000_009F => ("DRIVER_POWER_STATE_FAILURE", "Driver travou ao entrar/sair de suspensão ou desligar (GPU, USB ou disco)."),
        0x0000_00C2 => ("BAD_POOL_CALLER", "Driver alocou ou liberou memória do Kernel Pool incorretamente."),
        0x0000_00C4 => ("DRIVER_VERIFIER_DETECTED_VIOLATION", "O Driver Verifier flagrou violação grave em driver de kernel."),
        0x0000_00C5 => ("DRIVER_CORRUPTED_EXPOOL", "Driver corrompeu memória de Kernel Pool em uso por outro componente."),
        0x0000_00CE => ("DRIVER_UNLOADED_WITHOUT_CANCELLING_PENDING_OPERATIONS", "Driver foi descarregado deixando timers/DPCs ativos (anti-cheat ou driver legado)."),
        0x0000_00D1 => ("DRIVER_IRQL_NOT_LESS_OR_EQUAL", "Driver (geralmente rede, áudio ou storage) acessou endereço inválido."),
        0x0000_00D8 => ("DRIVER_USED_EXCESSIVE_PTES", "Driver consumiu PTEs em excesso no kernel."),
        0x0000_00E2 => ("MANUALLY_INITIATED_CRASH", "Crash disparado manualmente via teclado/debugger."),
        0x0000_00EA => ("THREAD_STUCK_IN_DEVICE_DRIVER", "Thread travou em loop infinito dentro do driver de vídeo."),
        0x0000_00EF => ("CRITICAL_PROCESS_DIED", "Processo crítico do Windows caiu; verifique saúde do disco de sistema e rode DISM/SFC."),
        0x0000_00F4 => ("CRITICAL_OBJECT_TERMINATION", "Disco de boot desconectou ou processo crítico foi encerrado abruptamente."),
        0x0000_00F7 => ("DRIVER_OVERRAN_STACK_BUFFER", "Driver sobrescreveu pilha do kernel (bug de driver ou instabilidade de RAM)."),
        0x0000_00FC => ("ATTEMPTED_EXECUTE_OF_NOEXECUTE_MEMORY", "Driver tentou executar memória não executável."),
        0x0000_0101 => ("CLOCK_WATCHDOG_TIMEOUT", "Núcleo da CPU parou de responder — instabilidade de Vcore/overclock/BIOS."),
        0x0000_0109 => ("CRITICAL_STRUCTURE_CORRUPTION", "PatchGuard detectou modificação/corrupção de código crítico do kernel (RAM ou driver/anti-cheat)."),
        0x0000_010D => ("WDF_VIOLATION", "Violação do framework de driver KMDF/WDF (USB, rede ou periférico)."),
        0x0000_010E => ("VIDEO_MEMORY_MANAGEMENT_INTERNAL", "Falha no gerenciador de VRAM / barramento PCIe da GPU."),
        0x0000_0113 => ("VIDEO_DXGKRNL_FATAL_ERROR", "Erro fatal no subsistema DirectX / driver de vídeo."),
        0x0000_0116 => ("VIDEO_TDR_FAILURE", "GPU travou e o driver não conseguiu recuperar no tempo limite (link PCIe, energia ou driver)."),
        0x0000_0117 => ("VIDEO_TDR_TIMEOUT_DETECTED", "Driver de vídeo demorou além do limite para responder (LiveKernel WATCHDOG)."),
        0x0000_0119 => ("VIDEO_SCHEDULER_INTERNAL_ERROR", "Erro interno do agendador de GPU (driver, PCIe ou VRAM)."),
        0x0000_0124 => ("WHEA_UNCORRECTABLE_ERROR", "Erro fatal de hardware (CPU, cache, barramento PCIe, RAM ou VRM/fonte)."),
        0x0000_0133 => ("DPC_WATCHDOG_VIOLATION", "Driver travou em DPC por muito tempo (SSD/AHCI/NVMe, Wi-Fi, GPU ou firmware)."),
        0x0000_0138 => ("GPIO_CONTROLLER_DRIVER_ERROR", "Erro no driver controlador GPIO da placa-mãe/chipset."),
        0x0000_0139 => ("KERNEL_SECURITY_CHECK_FAILURE", "Corrupção de memória em driver de kernel ou RAM instável."),
        0x0000_013A => ("KERNEL_MODE_HEAP_CORRUPTION", "Corrupção de heap do kernel causada por driver ou memória RAM instável."),
        0x0000_0141 => ("VIDEO_ENGINE_TIMEOUT_DETECTED", "Timeout de recuperação da GPU (LiveKernelEvent WATCHDOG)."),
        0x0000_0142 => ("VIDEO_TDR_APPLICATION_BLOCKED", "Aplicativo bloqueado repetidamente de acessar o hardware gráfico."),
        0x0000_0144 => ("BUGCODE_USB3_DRIVER", "Falha fatal no controlador/driver USB 3.0 xHCI (hub, cabo ou periférico)."),
        0x0000_0154 => ("UNEXPECTED_STORE_EXCEPTION", "Falha na leitura do armazenamento/pagefile — verifique SSD/HD imediatamente."),
        0x0000_0192 => ("KERNEL_AUTO_BOOST_LOCK_ACQUISITION_WITH_RAISED_IRQL", "Driver adquiriu trava de kernel em IRQL incompatível."),
        0x0000_019C => ("WIN32K_POWER_WATCHDOG_TIMEOUT", "Monitor/driver de vídeo travou ao acordar ou trocar modo."),
        0x0000_01C7 => ("STORE_DATA_STRUCTURE_CORRUPTION", "Corrupção na compressão de memória do Windows (RAM instável ou disco)."),
        0x0000_01D4 => ("UCMUCSI_LIVEDUMP", "Falha de negociação USB-C/Power Delivery no firmware."),
        0x0000_01E0 => ("HYPERVISOR_ERROR", "Erro fatal no hipervisor (VBS/HVCI/BIOS/CPU)."),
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
            expected_unique_id: d.unique_id.clone(),
        },
    })
}

fn clean_nv_ota_fix(snap: &SystemSnapshot) -> Option<AutoFix> {
    if snap.storage.caches.nvidia_ota_bytes < (256 << 20) {
        return None;
    }
    Some(AutoFix {
        id: "clean-nv-ota".into(),
        title: t1("Limpar instaladores antigos do NVIDIA App ({})", fmt_mb(snap.storage.caches.nvidia_ota_bytes)),
        what_changes: t("Remove apenas `ProgramData\\NVIDIA Corporation\\NVIDIA App\\UpdateFramework\\ota-artifacts` (preserva `NGX`/DLSS)."),
        tier: RiskTier::S2,
        needs_admin: true,
        needs_reboot: false,
        reversible: false,
        risk_warning: t("Remove apenas arquivos temporários de atualização do NVIDIA App; não altera drivers nem DLLs de DLSS."),
        op: FixOp::CleanNvidiaOtaArtifacts,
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
        title: t1("Limpar caches seguros ({})", fmt_gb(c.s1_cleanable_bytes())),
        what_changes: t("Remove apenas caches verificados (pip, npm, D3DSCache e pastas temporárias órfãs > 2 dias em %TEMP%). Preserva NGX/DLSS, pastas pessoais e de código."),
        tier: RiskTier::S1,
        needs_admin: false,
        needs_reboot: false,
        reversible: false,
        risk_warning: t("Sem perda de dados pessoais. Shaders e caches de pacotes são recriados automaticamente no próximo uso (o 1º carregamento pode levar alguns segundos a mais)."),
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

fn smart_confirms_healthy(d: &DiskSnap) -> bool {
    d.smart_read
        && !d.smart_failing
        && !d.smart_predictive_fail
        && !d.smart_warn
        && d.smart_media_errors == 0
        && d.smart_uncorrectable == 0
        && d.smart_pending == 0
        && d.smart_reallocated == 0
        && d.smart_life_pct.is_none_or(|l| l > 10)
}

fn disk_has_hardware_evidence(d: &DiskSnap) -> bool {
    d.smart_predictive_fail
        || d.smart_failing
        || d.smart_media_errors > 0
        || d.smart_uncorrectable > 0
        || d.smart_pending > 0
        || d.disk_err_7_30d > 0
        || d.classpnp_media_errors_30d > 0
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
        let mut severity = Severity::Critico;
        let mut confidence = Confidence::Comprovado;
        let mut summary = t("A lentidão no desligamento e os erros de disco têm a mesma causa raiz: o Windows fica preso esperando o flush final de uma unidade com setores/barramento falhando.");
        if let Some(d) = matched_disk {
            covered_disks.insert(d.number);
            let hw_evidence = disk_has_hardware_evidence(d) || (!smart_confirms_healthy(d) && d.controller_reset_129_30d > 0);
            if d.disk_err_7_30d > 0 {
                ev.push(t2("Driver `disk` ID 7 (blocos defeituosos): {} eventos em 30 dias no Disco {}.", d.disk_err_7_30d, d.number));
            }
            if d.controller_reset_129_30d > 0 {
                ev.push(t1("Controladora (`storahci`/`stornvme`) ID 129 (reset de barramento): {} vezes em 30 dias.", d.controller_reset_129_30d));
            }
            if d.smart_read && (d.smart_pending > 0 || d.smart_uncorrectable > 0 || d.smart_failing || d.smart_predictive_fail || d.smart_media_errors > 0) {
                ev.push(t3("SMART: pendentes {}, incorrigíveis {}, realocados {}.", d.smart_pending, d.smart_uncorrectable, d.smart_reallocated));
            }
            if hw_evidence || !d.smart_read {
                if let Some(f) = disk_offline_fix(d) {
                    fixes.push(f);
                }
                guide = Some(guides::failing_disk_guide(d));
            } else {
                severity = Severity::Alto;
                confidence = Confidence::Forte;
                ev.push(format!(
                    "SMART de {} está saudável ({}): 0 erros de mídia, 0 setores pendentes/incorrigíveis.",
                    d.model, d.smart_summary
                ));
                summary = t("O Windows demorou no flush de encerramento neste volume, mas o SMART do disco está saudável e sem erros de hardware; investigue antivírus/filtros de sistema de arquivos, drivers de storage ou processos travados.");
            }
        }
        covered_slow_shutdown = true;
        out.push(Diagnosis {
            id: "corr-c1-shutdown-disk".into(),
            code: "C1".into(),
            domain: Domain::Discos,
            severity,
            confidence,
            title: t1(
                "Desligamento/reinício lento causado por disco travando ({})",
                if stall.volume.is_empty() { &stall.device_model } else { &stall.volume },
            ),
            summary,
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
        let mut ev = vec![
            cyc.attribution.clone(),
            t1("Fase 3 (Kernel-General 12 → Wininit 12): {}.", fmt_secs(cyc.phase3_boot_kernel_ms.unwrap())),
            t2("Maior intervalo travado: {} em {}.", fmt_secs(gap), target),
        ];
        for c in snap.timeline.diag_perf_culprits.iter().take(3) {
            ev.push(c.clone());
        }
        out.push(Diagnosis {
            id: "corr-c2-boot-gap".into(),
            code: "C2".into(),
            domain: Domain::Boot,
            severity: if gap >= 25_000 { Severity::Alto } else { Severity::Medio },
            confidence: Confidence::Comprovado,
            title: t2("Boot lento ({}) atribuído a {}", fmt_secs(cyc.phase3_boot_kernel_ms.unwrap()), target),
            summary: t("Durante a inicialização do kernel houve uma pausa longa isolada em um único volume ou driver PnP."),
            evidence: ev,
            fixes: Vec::new(),
            guide: None,
        });
    }

    // =========================================================================
    // CORRELAÇÃO C3: Instabilidade PCIe / Drop de frames intermitente
    // =========================================================================
    let gpu_width_degraded = snap.video.nvml.as_ref().is_some_and(|nv| {
        nv.max_pcie_width >= 8 && nv.curr_pcie_width > 0 && nv.curr_pcie_width < nv.max_pcie_width
    }) || snap.pcie_devices.iter().any(|p| {
        p.is_gpu && p.max_width >= 8 && p.current_width > 0 && p.current_width < p.max_width && (p.parent_max_width == 0 || p.parent_max_width >= 16)
    });
    let gpu_replay_only = !gpu_width_degraded
        && snap.video.nvml.as_ref().is_some_and(|nv| nv.pcie_replay.is_some_and(|r| r > 0));
    let has_gpu_crash = snap.video.nvlddmkm_153_30d > 0
        || snap.video.display_tdr_4101_30d > 0
        || snap.crashes.bugchecks.iter().any(|b| matches!(b.code, 0x10E | 0x116 | 0x119 | 0x141));
    let old_bios = snap.smbios.bios_age_months.is_some_and(|m| m > 24);

    if (gpu_width_degraded || gpu_replay_only) && (has_gpu_crash || old_bios) {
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
            severity: if gpu_width_degraded { Severity::Critico } else { Severity::Alto },
            confidence: if has_gpu_crash { Confidence::Comprovado } else { Confidence::Forte },
            title: if gpu_width_degraded {
                t("Instabilidade de barramento PCIe da GPU (largura degradada)")
            } else {
                t("Instabilidade de barramento PCIe da GPU (erros de retransmissão)")
            },
            summary: if gpu_width_degraded {
                t("A placa de vídeo está negociando menos pistas PCIe do que suporta, combinada com erros de vídeo e/ou BIOS antiga — causa clássica de quedas bruscas de FPS, microstutter e travamentos `nvlddmkm 153`.")
            } else {
                t("O barramento PCIe da GPU registrou retransmissões de link combinadas com erros de vídeo e/ou BIOS antiga — sinal de contato instável no slot, riser ou firmware.")
            },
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
        if let Some(nf) = clean_nv_ota_fix(snap) {
            fixes.push(nf);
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
                title: t("Controladora SATA compartilhada afetando outros discos saudáveis"),
                summary: t2(
                    "Os resets de barramento (`storahci 129`) causados por {} ({}) congelam temporariamente os demais discos ligados na mesma controladora.",
                    if bad_vols.is_empty() { format!("Disco {}", bad.number) } else { bad_vols.join("/") },
                    &bad.model,
                ),
                evidence: vec![
                    t1("Controladora compartilhada: {}.", &bad.controller_name),
                    t3("Disco com falha: {} — {}× disk 7 e {}× reset 129 em 30 dias.", &bad.model, bad.disk_err_7_30d, bad.controller_reset_129_30d),
                    t1("Discos saudáveis afetados pelo mesmo barramento: {}.", sib_list.join(", ")),
                ],
                fixes: Vec::new(),
                guide: Some(guides::failing_disk_guide(bad)),
            });
        }
    }

    // =========================================================================
    // CORRELAÇÃO C6: Causa raiz de Stutter e Frame-Pacing em Jogos
    // =========================================================================
    {
        let mut c6_ev: Vec<String> = Vec::new();
        let mut c6_fixes: Vec<AutoFix> = Vec::new();
        let dpc_isr = snap.cpu.dpc_pct >= 2.5 || snap.cpu.interrupt_pct >= 2.5;
        if dpc_isr {
            c6_ev.push(format!(
                "Latência de kernel elevada: DPC {:.1}% · ISR {:.1}%.",
                snap.cpu.dpc_pct, snap.cpu.interrupt_pct
            ));
        }
        // Apenas `useplatformclock` (HPET forçado) ou thrash agressivo (< 0,49 ms) conta como anomalia de timer (15,625 ms é o padrão ocioso do Win11).
        let timer_anom = snap.windows.use_platform_clock
            || snap.cpu.timer_resolution_100ns.is_some_and(|r| r > 0 && r < 4_900);
        if snap.windows.use_platform_clock {
            c6_ev.push("HPET forçado (`useplatformclock` ativo no boot) — degrada leituras de tempo e frametimes.".into());
            c6_fixes.push(AutoFix {
                id: "c6-remove-useplatformclock".into(),
                title: t("Remover `useplatformclock` do boot (restaurar TSC)"),
                what_changes: t("Executa `bcdedit /deletevalue useplatformclock` para restaurar o relógio TSC invariante."),
                tier: RiskTier::S2,
                needs_admin: true,
                needs_reboot: true,
                reversible: true,
                risk_warning: t("Pede reinício; restaura o padrão oficial do Windows e é reversível no Diário."),
                op: FixOp::RemoveUsePlatformClock,
            });
        } else if let Some(res) = snap.cpu.timer_resolution_100ns.filter(|&r| r > 0 && r < 4_900) {
            c6_ev.push(format!(
                "Timer do sistema forçado abaixo de 0,5 ms ({:.2} ms) — aumenta overhead de interrupções de clock.",
                res as f64 / 10_000.0
            ));
        }
        if snap.security.hvci_running {
            c6_ev.push("VBS/HVCI (Integridade da Memória) ativo — adiciona sobrecarga em jogos limitados por CPU.".into());
        }
        let shader_off = snap.video.nv_drs_read && snap.video.nv_shader_cache_on == Some(0);
        if shader_off {
            c6_ev.push("Cache de shaders NVIDIA desligado no perfil global (causa travamentos constantes de compilação).".into());
            c6_fixes.push(AutoFix {
                id: "c6-enable-nv-shader-cache".into(),
                title: t("Reativar Cache de Shaders NVIDIA (10 GB)"),
                what_changes: t("Ativa Shader Cache e define teto de 10 GB no perfil global NVIDIA (DRS)."),
                tier: RiskTier::S1,
                needs_admin: false,
                needs_reboot: false,
                reversible: true,
                risk_warning: t("Usa até 10 GB em LocalAppData; reversível no Diário."),
                op: FixOp::SetNvidiaShaderCache { enable: true, size: Some(crate::sys::drs::SHADER_CACHE_10GB) },
            });
        }
        let pstate_forced = snap.video.nv_global_pstate_pref.is_some_and(|v| v != 0 && v != 5);
        if pstate_forced {
            c6_ev.push(format!("Perfil global NVIDIA com gerenciamento de energia forçado (P-State pref={}).", snap.video.nv_global_pstate_pref.unwrap_or(0)));
        }
        if snap.video.mpo_disabled && !snap.video.mpo_min_fps_zero {
            c6_ev.push("MPO parcialmente desativado (`OverlayTestMode=5` sem `OverlayMinFPS=0` no Win11 24H2+).".into());
        } else if snap.video.hags_on == Some(false) && snap.video.nvml.is_some() {
            c6_ev.push("HAGS (Agendamento de GPU por Hardware) desligado com GPU NVIDIA dedicada.".into());
        }
        if snap.windows.dynamic_lighting_enabled == Some(1) && snap.windows.build >= 26100 {
            c6_ev.push("Iluminação Dinâmica do Windows 11 24H2+ ativa (causa conhecida de stutter rítmico ~1 Hz).".into());
        }

        let primary_stutter = dpc_isr || timer_anom || shader_off || pstate_forced;
        if primary_stutter && c6_ev.len() >= 2 {
            out.push(Diagnosis {
                id: "corr-c6-gaming-framepacing".into(),
                code: "C6".into(),
                domain: Domain::Video,
                severity: if dpc_isr || snap.windows.use_platform_clock || shader_off { Severity::Alto } else { Severity::Medio },
                confidence: Confidence::Forte,
                title: t1("Causa raiz combinada de stutter e frame-pacing ({} fatores ativos)", c6_ev.len()),
                summary: t("Múltiplos gargalos de latência de kernel, temporizador, compositor/MPO ou cache de shaders estão somando variações nos tempos de quadro (1% low)."),
                evidence: c6_ev,
                fixes: c6_fixes,
                guide: None,
            });
        }
    }

    // =========================================================================
    // CORRELAÇÃO C7: Estalos, quedas de áudio e atraso de lip-sync
    // =========================================================================
    {
        let a = &snap.audio;
        let deep_apo = a.max_apo_chain_depth >= 4;
        let dpc_audio = snap.cpu.dpc_pct >= 2.5 || snap.cpu.interrupt_pct >= 2.5;
        let svc_crash = a.audiosrv_restarts_30d >= 2;
        let xhci = a.xhci_resets_30d >= 2;
        let spatial = a.spatial_bitstream_active.is_some();

        let fire_c7 = (svc_crash && (deep_apo || xhci || dpc_audio || a.disable_protected_audio_dg))
            || (deep_apo && (spatial || a.disable_protected_audio_dg || xhci || dpc_audio))
            || (spatial && (a.disable_protected_audio_dg || xhci || a.audiosrv_restarts_30d >= 1))
            || (xhci && dpc_audio);
        if fire_c7 {
            let mut ev = Vec::new();
            if a.max_apo_chain_depth > 0 {
                ev.push(format!("Profundidade máxima da cadeia APO de áudio: {} filtros empilhados.", a.max_apo_chain_depth));
            }
            for ep in a.apo_endpoints_heavy.iter().take(3) {
                ev.push(format!("Saída com cadeia APO densa: {ep}."));
            }
            if a.disable_protected_audio_dg {
                ev.push("`DisableProtectedAudioDG = 1` ativo no Registro (altera proteção do motor de áudio).".into());
            }
            if let Some(sp) = &a.spatial_bitstream_active {
                ev.push(format!("Bitstream/Spatial Audio ativo ({sp}) — adiciona latência de codificação/MAT (lip-sync)."));
            }
            if a.audiosrv_restarts_30d > 0 {
                ev.push(format!("Serviço `Audiosrv` caiu/reiniciou {}× nos últimos 30 dias.", a.audiosrv_restarts_30d));
            }
            if a.xhci_resets_30d > 0 {
                ev.push(format!("Controlador USB xHCI registrou {} resets/eventos em 30 dias (impacta DACs e headsets USB).", a.xhci_resets_30d));
            }
            if dpc_audio {
                ev.push(format!("Latência DPC/ISR elevada (DPC {:.1}% · ISR {:.1}%) causa dropouts de buffer de áudio.", snap.cpu.dpc_pct, snap.cpu.interrupt_pct));
            }
            out.push(Diagnosis {
                id: "corr-c7-audio-glitches".into(),
                code: "C7".into(),
                domain: Domain::Drivers,
                severity: if svc_crash || (xhci && dpc_audio) { Severity::Alto } else { Severity::Medio },
                confidence: Confidence::Forte,
                title: t("Causa combinada de estalos, cortes de áudio ou atraso de lip-sync"),
                summary: t("A combinação de cadeia APO longa, quedas do serviço de áudio, resets USB xHCI ou bitstream espacial provoca estalos, silêncios momentâneos e dessincronia de voz."),
                evidence: ev,
                fixes: Vec::new(),
                guide: None,
            });
        }
    }

    // =========================================================================
    // CORRELAÇÃO C8: Micro-quedas de rede, roaming Wi-Fi e economia da NIC
    // =========================================================================
    {
        let net = &snap.network;
        let has_ndis = net.ndis_resets_30d >= 2;
        let has_wlan = net.wlan_disconnects_30d >= 3;
        let has_dns = net.dns_timeouts_30d >= 5;
        let has_nic_eee = !snap.drivers.nic_power_saving.is_empty();
        let net_signals = (has_ndis as u8) + (has_wlan as u8) + (has_dns as u8) + (has_nic_eee as u8);
        if net_signals >= 2 && (has_ndis || has_wlan || has_dns) {
            let mut ev = Vec::new();
            if net.ndis_resets_30d > 0 {
                ev.push(format!("NDIS Event 10400 (reset de placa de rede): {}× em 30 dias.", net.ndis_resets_30d));
            }
            if net.wlan_disconnects_30d > 0 {
                ev.push(format!("WLAN-AutoConfig (desconexões/roaming Wi-Fi): {}× em 30 dias.", net.wlan_disconnects_30d));
            }
            if net.dns_timeouts_30d > 0 {
                ev.push(format!("DNS Client Event 1014 (timeouts de resolução DNS): {}× em 30 dias.", net.dns_timeouts_30d));
            }
            let mut fixes = Vec::new();
            for nic in &snap.drivers.nic_power_saving {
                let flags_s: Vec<String> = nic.active_flags.iter().map(|(k, v)| format!("{k}={v}")).collect();
                ev.push(format!("NIC `{}` com economia agressiva: {}.", nic.name, flags_s.join(", ")));
                let zero_vals: Vec<(String, String)> = nic.active_flags.iter().map(|(k, _)| (k.clone(), "0".into())).collect();
                fixes.push(AutoFix {
                    id: format!("c8-nic-power-{}", nic.reg_subkey),
                    title: t1("Desligar EEE / economia agressiva em {}", &nic.name),
                    what_changes: t("Grava 0 nas flags EEE/GreenEthernet/PowerSavingMode da placa de rede no Registro."),
                    tier: RiskTier::S2,
                    needs_admin: true,
                    needs_reboot: true,
                    reversible: true,
                    risk_warning: t("Pede reinício; consome fração mínima a mais na placa de rede, mas elimina quedas de link."),
                    op: FixOp::DisableNicPowerSaving { reg_subkey: nic.reg_subkey.clone(), values: zero_vals },
                });
            }
            ev.extend(net.details.iter().take(2).cloned());
            out.push(Diagnosis {
                id: "corr-c8-network-drops".into(),
                code: "C8".into(),
                domain: Domain::Drivers,
                severity: if has_ndis && (has_nic_eee || has_dns) { Severity::Alto } else { Severity::Medio },
                confidence: Confidence::Comprovado,
                title: t("Micro-quedas de rede correlacionadas (NDIS / Wi-Fi / DNS / economia da NIC)"),
                summary: t("Resets do driver de rede, timeouts DNS e modos agressivos de economia (EEE/GreenEthernet) estão gerando desconexões breves e picos de latência."),
                evidence: ev,
                fixes,
                guide: None,
            });
        }
    }

    // =========================================================================
    // CORRELAÇÃO C9: Saturação térmica cruzada entre GPU, CPU e NVMe
    // =========================================================================
    {
        let gpu_hot = snap.video.nvml.as_ref().is_some_and(|n| n.temp >= 83 || (n.reasons & (0x20 | 0x40)) != 0);
        let cpu_hot = snap.cpu.temp_c.is_some_and(|t| t >= 88.0) || snap.cpu.power_throttle_events_35_37 >= 3;
        let hot_nvmes: Vec<&DiskSnap> = snap
            .storage
            .disks
            .iter()
            .filter(|d| d.bus == "NVMe" && d.smart_temp.is_some_and(|t| t >= 68))
            .collect();
        let thermal_count = (gpu_hot as u8) + (cpu_hot as u8) + (!hot_nvmes.is_empty() as u8);
        if thermal_count >= 2 {
            let mut ev = Vec::new();
            if let Some(nv) = &snap.video.nvml {
                if gpu_hot {
                    ev.push(format!("GPU {}: {}°C (throttle flags 0x{:X}).", nv.name, nv.temp, nv.reasons));
                }
            }
            if cpu_hot {
                ev.push(format!(
                    "CPU {}: temp {} · eventos PROCHOT/35-37 = {}.",
                    snap.cpu.name,
                    snap.cpu.temp_c.map_or("n/d".into(), |t| format!("{t:.0}°C")),
                    snap.cpu.power_throttle_events_35_37
                ));
            }
            for d in &hot_nvmes {
                ev.push(format!(
                    "SSD NVMe `{}` a {}°C (limite térmico >= 68°C — comum em slot M.2 sob o exaustor da GPU).",
                    d.model,
                    d.smart_temp.unwrap_or(0)
                ));
            }
            out.push(Diagnosis {
                id: "corr-c9-thermal-saturation".into(),
                code: "C9".into(),
                domain: Domain::Hardware,
                severity: if gpu_hot && cpu_hot { Severity::Critico } else { Severity::Alto },
                confidence: Confidence::Comprovado,
                title: t("Saturação térmica cruzada no gabinete (GPU / CPU / SSD NVMe)"),
                summary: t("Mais de um componente está sob estresse térmico ao mesmo tempo — sinal de fluxo de ar insuficiente no gabinete ou SSD M.2 aquecido diretamente pelo exaustor da GPU."),
                evidence: ev,
                fixes: Vec::new(),
                guide: None,
            });
        }
    }

    // =========================================================================
    // CORRELAÇÃO C10: Degradação silenciosa de integridade (WHEA + NTFS + Volsnap + CBS)
    // =========================================================================
    {
        let ntfs_55_sum: u32 = snap.storage.disks.iter().map(|d| d.ntfs_55_30d).sum();
        let has_whea = snap.crashes.whea_count_30d >= 1;
        let has_ntfs = ntfs_55_sum >= 1 || snap.windows.ntfs_130_30d >= 1;
        let has_volsnap = snap.storage.volsnap_errors_30d >= 2;
        let has_cbs = snap.windows.cbs_failures_30d >= 1 || !snap.windows.trusted_installer_ok;
        let sig_n = (has_whea as u8) + (has_ntfs as u8) + (has_volsnap as u8) + (has_cbs as u8);
        if sig_n >= 2 {
            let mut ev = Vec::new();
            if has_whea {
                ev.push(format!("WHEA-Logger: {} erro(s) de hardware nos últimos 30 dias.", snap.crashes.whea_count_30d));
            }
            if has_ntfs {
                ev.push(format!("NTFS: {}× Event 55 e {}× Event 130 (corrupção/inconsistência de metadados).", ntfs_55_sum, snap.windows.ntfs_130_30d));
            }
            if has_volsnap {
                ev.push(format!("Volsnap (Cópias de Sombra): {} erro(s) em 30 dias.", snap.storage.volsnap_errors_30d));
            }
            if has_cbs {
                ev.push(format!("Servicing/CBS: {} falha(s) · TrustedInstaller OK = {}.", snap.windows.cbs_failures_30d, snap.windows.trusted_installer_ok));
            }
            let any_phys_failing = snap.storage.disks.iter().any(|d| d.smart_failing || d.smart_predictive_fail || d.smart_media_errors > 0);
            let fixes = if !any_phys_failing {
                vec![AutoFix {
                    id: "c10-run-dism-sfc".into(),
                    title: t("Abrir reparo de integridade do Windows (DISM + SFC)"),
                    what_changes: t("Abre a ferramenta DISM + SFC na página Ferramentas para reparar arquivos protegidos do Windows."),
                    tier: RiskTier::S3,
                    needs_admin: true,
                    needs_reboot: false,
                    reversible: false,
                    risk_warning: t("Rode somente com discos fisicamente saudáveis; leva de 10 a 30 minutos."),
                    op: FixOp::RunDismSfc,
                }]
            } else {
                Vec::new()
            };
            out.push(Diagnosis {
                id: "corr-c10-silent-integrity".into(),
                code: "C10".into(),
                domain: Domain::Discos,
                severity: if has_whea && has_ntfs { Severity::Critico } else { Severity::Alto },
                confidence: Confidence::Comprovado,
                title: t("Degradação silenciosa de integridade do sistema e sistema de arquivos"),
                summary: t("A coincidência de erros de hardware/armazenamento, inconsistências NTFS, falhas de Volsnap ou CBS indica risco de corrupção progressiva do Windows."),
                evidence: ev,
                fixes,
                guide: None,
            });
        }
    }

    // =========================================================================
    // CORRELAÇÃO C11: Colisão de Overlays, Camadas Vulkan e Hooks de Kernel
    // =========================================================================
    {
        let ov_n = snap.video.active_overlays.len();
        let heavy_vk: Vec<&VulkanLayerSnap> = snap
            .video
            .vulkan_layers
            .iter()
            .filter(|v| !v.disabled && v.exists && v.is_heavy_profiler)
            .collect();
        let active_vk = snap.video.vulkan_layers.iter().filter(|v| !v.disabled && v.exists).count();
        let has_hooks = !snap.drivers.legacy_drivers.is_empty() || !snap.drivers.usbhub3_upper_filters.is_empty();
        let fire_c11 = (ov_n >= 3 && (!heavy_vk.is_empty() || active_vk >= 3 || has_hooks))
            || (ov_n >= 2 && !heavy_vk.is_empty() && has_hooks)
            || ov_n >= 4;
        if fire_c11 {
            let mut ev = vec![format!(
                "{} overlay(s) simultâneo(s): {}.",
                ov_n,
                snap.video.active_overlays.join(", ")
            )];
            if !heavy_vk.is_empty() {
                ev.push(format!(
                    "{} camada(s) Vulkan pesada(s) implícita(s): {}.",
                    heavy_vk.len(),
                    heavy_vk.iter().map(|v| v.path.as_str()).collect::<Vec<_>>().join(", ")
                ));
            } else if active_vk >= 3 {
                ev.push(format!("{active_vk} camadas Vulkan ImplicitLayers ativas globalmente em todo processo 3D."));
            }
            if !snap.drivers.legacy_drivers.is_empty() {
                ev.push(format!(
                    "{} driver(s) legado(s) de kernel ativo(s) ({}).",
                    snap.drivers.legacy_drivers.len(),
                    snap.drivers.legacy_drivers.iter().take(3).map(|d| d.service.as_str()).collect::<Vec<_>>().join(", ")
                ));
            }
            if !snap.drivers.usbhub3_upper_filters.is_empty() {
                ev.push(format!("Filtros superiores USBHUB3: {}.", snap.drivers.usbhub3_upper_filters.join(", ")));
            }
            out.push(Diagnosis {
                id: "corr-c11-overlay-hook-collision".into(),
                code: "C11".into(),
                domain: Domain::Video,
                severity: if !heavy_vk.is_empty() || ov_n >= 4 { Severity::Alto } else { Severity::Medio },
                confidence: Confidence::Forte,
                title: t("Colisão de overlays, camadas Vulkan implícitas e hooks de kernel"),
                summary: t("Empilhar múltiplos hooks de renderização (DirectX/Vulkan) e filtros legados aumenta crashes ao abrir jogos, conflitos com anti-cheat e microstutter."),
                evidence: ev,
                fixes: Vec::new(),
                guide: None,
            });
        }
    }

    // =========================================================================
    // CORRELAÇÃO C12: Desgaste de bateria e dreno em Modern Standby (S0ix)
    // =========================================================================
    if snap.power.has_battery || snap.power.portable_chassis || snap.smbios.is_portable_chassis() {
        let wear = snap.power.battery_wear_pct;
        let wear_high = wear.is_some_and(|w| w >= 25);
        let wear_severe = wear.is_some_and(|w| w >= 40);
        let s0ix = snap.power.modern_standby_s0ix;
        let real_drain = snap.power.sleep_drain_events_30d >= 3 && (!snap.power.power_requests.is_empty() || wear_high || snap.power.sleep_drain_events_30d >= 20);
        if wear_severe || (wear_high && (s0ix || real_drain || !snap.power.power_requests.is_empty())) || (s0ix && real_drain) {
            let mut ev = Vec::new();
            if let Some(w) = wear {
                ev.push(format!("Desgaste medido da bateria: {w}% ({}% da capacidade original restante).", 100u8.saturating_sub(w)));
            }
            if let Some(pct) = snap.power.battery_pct {
                ev.push(format!(
                    "Carga atual: {pct}% ({}).",
                    if snap.power.ac_online == Some(true) { "na tomada" } else { "na bateria" }
                ));
            }
            if s0ix {
                ev.push(format!(
                    "Modern Standby (S0ix) ativo · {} transições/acordadas S0ix (Kernel-Power 506/507/566) em 30 dias.",
                    snap.power.sleep_drain_events_30d
                ));
            }
            if !snap.power.power_requests.is_empty() {
                ev.push(format!("{} bloqueio(s) de suspensão ativos em `powercfg /requests`.", snap.power.power_requests.len()));
            }
            out.push(Diagnosis {
                id: "corr-c12-battery-s0ix-drain".into(),
                code: "C12".into(),
                domain: Domain::Energia,
                severity: if wear_severe { Severity::Alto } else { Severity::Medio },
                confidence: Confidence::Comprovado,
                title: t("Desgaste de bateria e dreno em Modern Standby (S0ix)"),
                summary: t("Em notebooks com Modern Standby (S0ix), acordadas frequentes em repouso drenam a bateria na mochila e aceleram o desgaste químico das células."),
                evidence: ev,
                fixes: Vec::new(),
                guide: None,
            });
        }
    }

    // =========================================================================
    // REGRAS INDIVIDUAIS — 3.1 Hardware, PCIe, BIOS, RAM, CPU, Segurança, BSOD
    // =========================================================================
    if !covered_pcie_gpu && (gpu_width_degraded || gpu_replay_only) {
        let mut ev = Vec::new();
        if let Some(nv) = &snap.video.nvml {
            ev.push(format!("NVML: {} em PCIe {}.0 x{} (máx {}.0 x{}).", nv.name, nv.curr_pcie_gen, nv.curr_pcie_width, nv.max_pcie_gen, nv.max_pcie_width));
            if let Some(r) = nv.pcie_replay.filter(|&x| x > 0) {
                ev.push(t1("Contador de retransmissões PCIe (ReplayCounter): {} erros de link.", r));
            }
        }
        if let Some(p) = snap.pcie_devices.iter().find(|p| p.is_gpu && p.current_width > 0 && p.current_width < p.max_width) {
            ev.push(format!("SetupAPI: `{}` em x{} / Gen {} (máx x{}, porta pai x{}).", p.name, p.current_width, p.current_speed, p.max_width, p.parent_max_width));
        }
        out.push(Diagnosis {
            id: "hw-pcie-width".into(),
            code: "HW_PCIE".into(),
            domain: Domain::Hardware,
            severity: if gpu_width_degraded { Severity::Critico } else { Severity::Alto },
            confidence: Confidence::Comprovado,
            title: if gpu_width_degraded {
                t("Largura PCIe da placa de vídeo degradada")
            } else {
                t("Erros de retransmissão PCIe na placa de vídeo")
            },
            summary: if gpu_width_degraded {
                t("A largura de pistas PCIe nunca diminui por economia de energia — rodar abaixo de x16 indica mau contato no slot, cabo riser, bifurcação ou BIOS.")
            } else {
                t("O contador de retransmissões PCIe está acima de zero apesar da largura cheia — sinal de ruído no link, mau contato no slot ou cabo riser.")
            },
            evidence: ev,
            fixes: Vec::new(),
            guide: Some(guides::pcie_and_bios_guide(snap, false)),
        });
    }

    // Largura PCIe degradada em SSD NVMe ou outras placas PCIe >= x4
    for p in snap.pcie_devices.iter().filter(|p| !p.is_gpu) {
        let nvme_deg = p.is_nvme && p.max_width >= 4 && p.current_width > 0 && p.current_width < p.max_width;
        let card_deg = !p.is_nvme
            && p.max_width >= 4
            && p.current_width > 0
            && p.current_width < p.max_width
            && (p.parent_max_width == 0 || p.parent_max_width >= p.max_width);
        if nvme_deg || card_deg {
            out.push(Diagnosis {
                id: format!("hw-pcie-dev-{}", p.instance_id.replace(['\\', '&'], "_")),
                code: "HW_PCIE_DEV".into(),
                domain: Domain::Hardware,
                severity: if nvme_deg { Severity::Alto } else { Severity::Medio },
                confidence: Confidence::Comprovado,
                title: t3("Largura PCIe reduzida em {} (x{} de x{})", &p.name, p.current_width, p.max_width),
                summary: if nvme_deg {
                    t("O SSD NVMe está negociando menos pistas PCIe do que suporta, limitando a taxa máxima de leitura/gravação.")
                } else {
                    t("O dispositivo PCIe está operando abaixo da largura máxima de pistas da placa e da porta pai.")
                },
                evidence: vec![format!(
                    "{}: PCIe Gen {} x{} (máx Gen {} x{}, porta pai x{}).",
                    p.name, p.current_speed, p.current_width, p.max_speed, p.max_width, p.parent_max_width
                )],
                fixes: Vec::new(),
                guide: None,
            });
        }
    }

    // Re-Size BAR (BAR1 <= 256 MiB em GPU >= 8 GB VRAM — NVML ou fallback AMD/Intel via DXGI + CfgMgr32)
    let rebar_info: Option<(String, u64, u64)> = if let Some(nv) = &snap.video.nvml {
        if nv.vram_total >= (8u64 << 30) && nv.bar1_total > 0 && nv.bar1_total <= (256u64 << 20) {
            Some((nv.name.clone(), nv.vram_total, nv.bar1_total))
        } else {
            None
        }
    } else if snap.video.dxgi_vram_bytes >= (8u64 << 30) {
        snap.pcie_devices
            .iter()
            .find(|p| p.is_gpu && p.max_bar_bytes > 0 && p.max_bar_bytes <= (256u64 << 20))
            .map(|p| (p.name.clone(), snap.video.dxgi_vram_bytes, p.max_bar_bytes))
    } else {
        None
    };
    if let Some((gpu_name, vram_b, bar_b)) = rebar_info {
        out.push(Diagnosis {
            id: "hw-rebar".into(),
            code: "HW_REBAR".into(),
            domain: Domain::Hardware,
            severity: Severity::Dica,
            confidence: Confidence::Comprovado,
            title: t("Re-Size BAR (Above 4G Decoding) desligado na GPU"),
            summary: t("A GPU tem 8 GB+ de VRAM mas a janela BAR1 está limitada a 256 MiB. Religar Above 4G + Re-Size BAR na BIOS melhora o desempenho em jogos compatíveis."),
            evidence: vec![format!("GPU {gpu_name}: VRAM {}, BAR1 {}.", fmt_gb(vram_b), fmt_mb(bar_b))],
            fixes: Vec::new(),
            guide: Some(guides::bios_only_guide(snap, &["Above 4G Decoding = Enabled", "Re-Size BAR Support = Auto/Enabled"])),
        });
    }

    // BIOS antiga (> 24 meses) quando não entrou em C3
    if !covered_bios_age && old_bios {
        let months = snap.smbios.bios_age_months.unwrap_or(0);
        out.push(Diagnosis {
            id: "hw-bios-age".into(),
            code: "HW_BIOS".into(),
            domain: Domain::Hardware,
            severity: if snap.video.nvlddmkm_153_30d > 0 { Severity::Alto } else { Severity::Medio },
            confidence: Confidence::Comprovado,
            title: t2("BIOS com {} meses sem atualização ({})", months, &snap.smbios.bios_version),
            summary: t("Firmwares com mais de 2 anos frequentemente ficam sem correções de compatibilidade PCIe, estabilidade de RAM/AGESA e segurança."),
            evidence: vec![
                t2("Placa-mãe exata: {} {}.", &snap.smbios.board_manufacturer, &snap.smbios.board_product),
                t2("BIOS atual: {} (data {}).", &snap.smbios.bios_version, &snap.smbios.bios_date),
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
            title: t("Memória RAM rodando abaixo da velocidade nominal (XMP/DOCP desligado)"),
            summary: t("Os módulos estão operando no perfil JEDEC básico em vez da frequência nominal de fábrica."),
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
            title: t("Memória RAM operando em Single-Channel"),
            summary: t("Usar apenas 1 pente ou 2 pentes no mesmo canal corta a largura de banda de memória pela metade em jogos limitados por CPU."),
            evidence: snap
                .smbios
                .modules
                .iter()
                .map(|m| format!("Slot `{}` / Banco `{}`: {} MB {}.", m.device_locator, m.bank_locator, m.size_mb, m.memory_type))
                .collect(),
            fixes: Vec::new(),
            guide: None,
        });
    }
    if snap.smbios.has_mixed_speeds() {
        out.push(Diagnosis {
            id: "hw-ram-mixed".into(),
            code: "HW_RAM_MIX".into(),
            domain: Domain::Hardware,
            severity: Severity::Dica,
            confidence: Confidence::Comprovado,
            title: t("Pentes de RAM com velocidades nominais misturadas"),
            summary: t("Todos os pentes ficam limitados ao mais lento e o perfil XMP pode ficar instável."),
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
        || (snap.cpu.perf_limit_pct > 0.0 && snap.cpu.perf_limit_pct < 75.0)
        || snap.cpu.power_throttle_events_35_37 >= 3
        || snap.cpu.temp_c.is_some_and(|t| t >= 92.0);
    if cpu_throttled {
        let mut ev = vec![format!(
            "CPU {}: uso {:.0}%, % Perf {:.0}%, freq {:.0} MHz.",
            snap.cpu.name, snap.cpu.usage_pct, snap.cpu.perf_pct, snap.cpu.freq_mhz
        )];
        if snap.cpu.perf_limit_flags != 0 || (snap.cpu.perf_limit_pct > 0.0 && snap.cpu.perf_limit_pct < 99.0) {
            ev.push(format!("Performance Limit: {:.0}% (flags 0x{:X}).", snap.cpu.perf_limit_pct, snap.cpu.perf_limit_flags));
        }
        if let Some(temp) = snap.cpu.temp_c {
            ev.push(t1("Temperatura lida da CPU: {} °C.", format!("{temp:.0}")));
        }
        if snap.cpu.power_throttle_events_35_37 > 0 {
            ev.push(t1("Kernel-Processor-Power ID 35/37 (limitação por firmware/PROCHOT): {} eventos em 30 dias.", snap.cpu.power_throttle_events_35_37));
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
            title: t("CPU sofrendo limitação severa (PROCHOT / temperatura / firmware)"),
            summary: t("O processador está rodando muito abaixo do clock esperado sob carga."),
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
            title: t("Virtualização (SVM / VT-x) desligada na BIOS"),
            summary: t("O Hyper-V registrou evento 42: recursos que dependem de virtualização (WSL2, máquinas virtuais, segurança) falham até ligar SVM/VT-x."),
            evidence: vec![t("Evento `Microsoft-Windows-Hyper-V-Hypervisor` ID 42 recente no log System.")],
            fixes: Vec::new(),
            guide: Some(guides::bios_only_guide(snap, &["Ativar SVM Mode (AMD) ou Intel Virtualization Technology (VT-x)"])),
        });
    }
    if snap.security.hvci_running {
        let mut ev = vec!["NtQuerySystemInformation(103): HVCI ativo.".to_string()];
        if let Some(vbs) = &snap.security.kernel_boot_124_vbs {
            ev.push(format!("Kernel-Boot 124: {vbs}"));
        }
        out.push(Diagnosis {
            id: "sec-hvci-info".into(),
            code: "SEC_HVCI".into(),
            domain: Domain::Hardware,
            severity: Severity::Dica,
            confidence: Confidence::Comprovado,
            title: t("Integridade da Memória (HVCI) ativa"),
            summary: t("Proteção contra drivers maliciosos ligada (custo típico de ~2% em 4K a ~6% em jogos limitados por CPU). O Prisma nunca desliga automaticamente."),
            evidence: ev,
            fixes: Vec::new(),
            guide: Some(StepGuide {
                title: t("Consultar Isolamento de Núcleo (HVCI)"),
                risk_banner: t("Informativo: desligar HVCI reduz a proteção contra drivers maliciosos; mantenha ligado salvo necessidade específica."),
                prechecks: Vec::new(),
                steps: vec![GuideStep {
                    text: t("Abra Segurança do Windows > Segurança do dispositivo > Isolamento de núcleo para revisar a configuração."),
                    copy_block: None,
                    shortcut: Some((t("Abrir Isolamento de Núcleo"), Shortcut::CoreIsolation)),
                }],
            }),
        });
    }

    // WHEA, BSODs e Minidumps forenses
    if snap.crashes.whea_count_30d > 0
        || !snap.crashes.bugchecks.is_empty()
        || snap.crashes.kernel_power_41_30d >= 2
        || !snap.crashes.minidumps.is_empty()
    {
        let mut ev = Vec::new();
        if snap.crashes.whea_count_30d > 0 {
            ev.push(t1("WHEA-Logger (erros de hardware): {} eventos em 30 dias.", snap.crashes.whea_count_30d));
            if !snap.crashes.whea_decoded.is_empty() {
                ev.extend(snap.crashes.whea_decoded.iter().take(3).cloned());
            } else {
                ev.extend(snap.crashes.whea_details.iter().take(2).cloned());
            }
        }
        if snap.crashes.kernel_power_41_30d > 0 {
            ev.push(t1("Kernel-Power 41 (reinício inesperado / perda de energia): {} vezes em 30 dias.", snap.crashes.kernel_power_41_30d));
        }
        for bc in snap.crashes.bugchecks.iter().take(4) {
            let (name, hint) = decode_bugcheck(bc.code);
            ev.push(format!("BSOD 0x{:X} ({name}) em {} — {}", bc.code, bc.time, tr(hint)));
        }
        for md in snap.crashes.minidumps.iter().take(4) {
            let (name, _) = if md.bugcheck_code != 0 {
                decode_bugcheck(md.bugcheck_code)
            } else {
                ("DUMP", "")
            };
            let culprit = md.faulting_module.as_deref().map_or_else(String::new, |m| {
                let desc = minidump::describe_third_party_driver(m).map_or_else(String::new, |d| format!(" [{d}]"));
                format!(" · módulo no IP da falha: `{m}`{desc}")
            });
            ev.push(format!("Dump `{}` ({}): 0x{:X} ({name}){culprit}.", md.file_name, md.format, md.bugcheck_code));
            if md.faulting_module.is_none() && !md.third_party_modules.is_empty() {
                let loaded: Vec<String> = md
                    .third_party_modules
                    .iter()
                    .take(4)
                    .map(|m| match minidump::describe_third_party_driver(m) {
                        Some(d) => format!("`{m}` [{d}]"),
                        None => format!("`{m}`"),
                    })
                    .collect();
                ev.push(format!("  ↳ Drivers de terceiros presentes no dump (não prova culpa direta): {}.", loaded.join(", ")));
            }
            if let Some(hint) = &md.param_hint {
                ev.push(format!("  ↳ {hint}"));
            }
            if !md.unloaded_modules.is_empty() {
                ev.push(format!("  ↳ Módulos recém-descarregados: {}.", md.unloaded_modules.iter().take(4).cloned().collect::<Vec<_>>().join(", ")));
            }
        }
        if snap.crashes.minidump_count > 0 || snap.crashes.watchdog_count > 0 {
            ev.push(t2(
                "Dumps gravados: {} em Minidump · {} em LiveKernelReports\\WATCHDOG.",
                snap.crashes.minidump_count,
                snap.crashes.watchdog_count,
            ));
        }
        let sev = if snap.crashes.whea_count_30d >= 3 || snap.crashes.bugchecks.len() >= 2 || snap.crashes.minidumps.len() >= 2 {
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
            title: t("Erros de hardware (WHEA) ou telas azuis (BSOD) recentes"),
            summary: t("Foram encontrados registros de erro de hardware ou travamento fatal do kernel nos últimos 30 dias."),
            evidence: ev,
            fixes: Vec::new(),
            guide: Some(StepGuide {
                title: t("Investigar memória e logs de falha"),
                risk_banner: t("Sem alterações automáticas: o teste de memória reinicia o PC para validar a RAM antes do Windows subir."),
                prechecks: Vec::new(),
                steps: vec![
                    GuideStep {
                        text: t("Rode o Diagnóstico de Memória do Windows para descartar erros de RAM/XMP."),
                        copy_block: None,
                        shortcut: Some((t("Testar memória no Prisma"), Shortcut::ToolsMemory)),
                    },
                    GuideStep {
                        text: t("Inspecione os detalhes completos dos eventos WHEA/BugCheck no Visualizador de Eventos."),
                        copy_block: None,
                        shortcut: Some((t("Abrir Visualizador de Eventos"), Shortcut::EventViewer)),
                    },
                ],
            }),
        });
    }

    // =========================================================================
    // 3.2 Discos, SMART, Ntfs 147 isolado, Espaço C:, Caches e TRIM
    // =========================================================================
    for d in &snap.storage.disks {
        if covered_disks.contains(&d.number) {
            continue;
        }
        let smart_healthy = smart_confirms_healthy(d);
        let critical_disk = d.smart_predictive_fail
            || d.smart_failing
            || d.smart_media_errors > 0
            || d.smart_uncorrectable > 0
            || (d.smart_pending > 0 && (d.disk_err_7_30d > 0 || d.disk_err_11_51_153_157 > 0))
            || (d.disk_err_7_30d >= 5 && !smart_healthy)
            || (d.classpnp_media_errors_30d >= 3 && !smart_healthy)
            || (d.controller_reset_129_30d >= 3 && d.disk_err_7_30d > 0 && !smart_healthy);
        let preventive_disk = !critical_disk
            && (d.smart_pending > 0
                || d.smart_reallocated > 0
                || d.smart_life_pct.is_some_and(|l| l <= 10)
                || d.smart_warn
                || (d.disk_err_7_30d > 0 && !smart_healthy)
                || (d.classpnp_media_errors_30d > 0 && !smart_healthy));

        let vols: Vec<String> = d.volumes.iter().map(|v| format!("{}:", v.letter)).collect();
        let vtag = if vols.is_empty() { format!("Disco {}", d.number) } else { vols.join(", ") };

        if critical_disk || preventive_disk {
            let mut ev = Vec::new();
            if d.smart_read {
                ev.push(format!(
                    "SMART ({}): pendentes {}, incorrigíveis {}, realocados {}, erros de mídia {}.",
                    d.smart_summary, d.smart_pending, d.smart_uncorrectable, d.smart_reallocated, d.smart_media_errors
                ));
            } else {
                ev.push(t("SMART não foi lido neste modo; rode Como Admin para confirmar o estado físico do disco."));
            }
            if let Some(life) = d.smart_life_pct {
                ev.push(t1("Vida útil restante estimada do SSD (SMART): {}%.", life));
            }
            let temp_limit = if d.bus == "NVMe" { 70 } else { 55 };
            if let Some(temp) = d.smart_temp.filter(|&c| c >= temp_limit) {
                ev.push(t1("Temperatura lida do disco (SMART): {} °C.", temp));
            }
            let dirty_vols: Vec<String> = d.volumes.iter().filter(|v| v.dirty == Some(true)).map(|v| format!("{}:", v.letter)).collect();
            if !dirty_vols.is_empty() {
                ev.push(t1("Bit 'dirty' (sistema de arquivos marcado para verificação) em: {}.", dirty_vols.join(", ")));
            }
            if d.disk_err_7_30d > 0 {
                ev.push(t1("`disk` ID 7 (setores ruins): {} eventos em 30 dias.", d.disk_err_7_30d));
            }
            if d.controller_reset_129_30d > 0 {
                ev.push(t1("Reset de controladora (ID 129): {} eventos em 30 dias.", d.controller_reset_129_30d));
            }
            if d.ntfs_55_30d > 0 {
                ev.push(t1("NTFS ID 55 (estrutura corrompida): {} eventos em 30 dias.", d.ntfs_55_30d));
            }
            if d.classpnp_media_errors_30d > 0 {
                ev.push(t1("Storage-ClassPnP (erro de mídia/dados): {} eventos em 30 dias.", d.classpnp_media_errors_30d));
            } else if d.classpnp_errors_30d > 0 {
                ev.push(t1("Storage-ClassPnP (500/502/505): {} retentativas/falhas em 30 dias.", d.classpnp_errors_30d));
            }

            let wear_only = !critical_disk
                && d.smart_life_pct.is_some_and(|l| l <= 10)
                && d.smart_pending == 0
                && d.smart_uncorrectable == 0
                && d.smart_reallocated == 0
                && d.smart_media_errors == 0
                && d.disk_err_7_30d == 0
                && d.classpnp_media_errors_30d == 0
                && !d.smart_failing;
            let smart_confirmed = d.smart_predictive_fail
                || d.smart_failing
                || d.smart_media_errors > 0
                || d.smart_uncorrectable > 0
                || d.smart_pending > 0
                || d.smart_reallocated > 0
                || d.smart_warn
                || d.smart_life_pct.is_some_and(|l| l <= 10);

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
                confidence: if smart_confirmed { Confidence::Comprovado } else { Confidence::Forte },
                title: if critical_disk {
                    t2("Disco {} ({}) em estado crítico — copie seus dados primeiro", &vtag, &d.model)
                } else {
                    t2("Alerta preventivo de saúde em {} ({})", &vtag, &d.model)
                },
                summary: if critical_disk {
                    t("O disco apresenta falha física ativa. Nunca rode `chkdsk /r` nele: faça backup resiliente primeiro e depois coloque em Offline / substitua.")
                } else if wear_only {
                    t("O contador de desgaste estimado (TBW) do SSD atingiu a faixa final de garantia, sem erros físicos de mídia registrados. Planeje backup e substituição preventiva.")
                } else {
                    t("Há setores instáveis, desgaste avançado ou erros de E/S registrados. Faça backup preventivo antes que o quadro piore.")
                },
                evidence: ev,
                fixes,
                guide: Some(guides::failing_disk_guide(d)),
            });
        } else {
            // SMART saudável (ou sem indícios físicos graves): separa resets de barramento, conflitos, retentativas e NTFS lógico.
            if d.controller_reset_129_30d >= 3 {
                let mut ev = vec![t1("Reset de controladora (Event ID 129): {} evento(s) em 30 dias.", d.controller_reset_129_30d)];
                if d.bus_reset_ambiguous {
                    ev.push(t("Múltiplos discos NVMe detectados e o log `stornvme` não informa o número da unidade; atribuição indicativa."));
                }
                if d.smart_read {
                    ev.push(format!(
                        "SMART ({}): erros de mídia {}, pendentes {}, incorrigíveis {}.",
                        d.smart_summary, d.smart_media_errors, d.smart_pending, d.smart_uncorrectable
                    ));
                }
                let mut fixes = Vec::new();
                let aspm_fix_exists = out.iter().any(|x| x.fixes.iter().any(|f| f.id == "pcie-aspm-off"));
                if !aspm_fix_exists && d.bus == "NVMe" && !snap.power.has_battery && snap.power.pcie_aspm_ac.is_some_and(|v| v != 0) {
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
                    id: format!("disk-bus-reset-{}", d.number),
                    code: "DISK_BUS_RESET".into(),
                    domain: Domain::Discos,
                    severity: if d.controller_reset_129_30d >= 10 { Severity::Alto } else { Severity::Medio },
                    confidence: if d.bus_reset_ambiguous { Confidence::Indicativo } else { Confidence::Forte },
                    title: t2("Resets de barramento/controladora em {} ({})", &vtag, &d.model),
                    summary: if smart_healthy {
                        t1(
                            "O SMART do disco está saudável ({}% restantes, 0 erros de mídia). Resets Event ID 129 costumam vir de economia de energia PCIe/APST, driver da controladora, encaixe M.2/cabo SATA ou picos de gravação — não indicam defeito físico automático.",
                            d.smart_life_pct.unwrap_or(100),
                        )
                    } else {
                        t("A controladora reiniciou a comunicação com o disco (Event ID 129). Confira driver da controladora, economia de energia PCIe/ASPM e encaixe/cabo; rode Como Admin para ler o SMART.")
                    },
                    evidence: ev,
                    fixes,
                    guide: None,
                });
            }

            if smart_healthy && (d.disk_err_7_30d > 0 || d.classpnp_media_errors_30d > 0) {
                let mut ev = vec![format!(
                    "SMART ({}): 0 erros de mídia, 0 incorrigíveis, 0 pendentes, 0 realocados.",
                    d.smart_summary
                )];
                if d.disk_err_7_30d > 0 {
                    ev.push(t1("`disk` ID 7: {} eventos em 30 dias.", d.disk_err_7_30d));
                }
                if d.classpnp_media_errors_30d > 0 {
                    ev.push(t1("Storage-ClassPnP (erro de mídia/dados): {} eventos em 30 dias.", d.classpnp_media_errors_30d));
                }
                out.push(Diagnosis {
                    id: format!("disk-io-conflict-{}", d.number),
                    code: "DISK_IO_CONFLICT".into(),
                    domain: Domain::Discos,
                    severity: if d.disk_err_7_30d >= 5 { Severity::Alto } else { Severity::Medio },
                    confidence: Confidence::Indicativo,
                    title: t2("Divergência entre Windows e SMART em {} ({})", &vtag, &d.model),
                    summary: t1(
                        "O Windows registrou erros de leitura/gravação, mas o SMART reporta disco saudável ({}% e 0 erros de mídia). Antes de condenar o SSD/HD, verifique cabo SATA/encaixe M.2, driver da controladora e se houve troca recente de unidade.",
                        d.smart_life_pct.unwrap_or(100),
                    ),
                    evidence: ev,
                    fixes: Vec::new(),
                    guide: None,
                });
            } else if d.classpnp_errors_30d >= 5 && d.classpnp_media_errors_30d == 0 {
                let mut ev = vec![t1("Storage-ClassPnP (500/502/505 filtrados): {} ocorrências em 30 dias.", d.classpnp_errors_30d)];
                if d.smart_read {
                    ev.push(format!("SMART ({}): sem falhas físicas reportadas.", d.smart_summary));
                }
                out.push(Diagnosis {
                    id: format!("disk-io-retry-{}", d.number),
                    code: "DISK_IO_RETRY".into(),
                    domain: Domain::Discos,
                    severity: if d.classpnp_errors_30d >= 15 { Severity::Medio } else { Severity::Dica },
                    confidence: Confidence::Indicativo,
                    title: t2("Retentativas transitórias de E/S em {} ({})", &vtag, &d.model),
                    summary: t("O driver de armazenamento registrou retentativas sem erro físico de mídia (comum em suspensão, USB/adaptador ou pico de fila de E/S)."),
                    evidence: ev,
                    fixes: Vec::new(),
                    guide: None,
                });
            }

            if d.ntfs_55_30d > 0 {
                let mut ev = vec![t1("NTFS ID 55 (estrutura do volume): {} eventos em 30 dias.", d.ntfs_55_30d)];
                if d.smart_read {
                    ev.push(format!("SMART ({}): 0 erros de mídia.", d.smart_summary));
                }
                if d.smart_unsafe_shutdowns > 0 {
                    ev.push(t1("Desligamentos incorretos registrados no SMART: {}.", d.smart_unsafe_shutdowns));
                }
                out.push(Diagnosis {
                    id: format!("disk-fs-err-{}", d.number),
                    code: "DISK_FS_ERR".into(),
                    domain: Domain::Discos,
                    severity: Severity::Medio,
                    confidence: Confidence::Forte,
                    title: t2("Inconsistência lógica NTFS em {} ({})", &vtag, &d.model),
                    summary: t("O Windows registrou erro de estrutura do sistema de arquivos NTFS (Event ID 55). Com SMART saudável, isso aponta para falha lógica (ex.: queda de energia/desligamento forçado), não defeito físico no SSD/HD."),
                    evidence: ev,
                    fixes: Vec::new(),
                    guide: Some(StepGuide {
                        title: t1("Verificar sistema de arquivos de {}", &vtag),
                        risk_banner: t("Faça backup dos arquivos importantes antes de qualquer reparo de sistema de arquivos."),
                        prechecks: vec![(
                            !d.smart_read || smart_healthy,
                            if smart_healthy {
                                t("SMART confirma hardware saudável (seguro verificar NTFS).")
                            } else {
                                t("Leia o SMART como Admin antes de rodar reparos intensivos.")
                            },
                        )],
                        steps: vec![GuideStep {
                            text: t1("1. Abra Discos e redes > Ferramentas no Prisma e clique em Analisar (somente leitura) para {}.", &vtag),
                            copy_block: None,
                            shortcut: Some((t("Abrir Discos e redes"), Shortcut::Disks)),
                        }],
                    }),
                });
            }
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
            title: t1("Travamento de E/S > 30 s detectado em `{}`", if worst.volume.is_empty() { &worst.device_model } else { &worst.volume }),
            summary: t("O NTFS registrou operação de disco travada por dezenas de segundos (ID 147)."),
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
                let mut ev = vec![t3("Volume C:: {} livres de {} ({}%).", fmt_gb(cv.free_bytes), fmt_gb(cv.total_bytes), format!("{c_free_pct:.1}"))];
                if snap.storage.volsnap_errors_30d > 0 {
                    ev.push(t1("Volsnap (IDs 6/15/36 — falha por falta de espaço de sombra): {} eventos em 30 dias.", snap.storage.volsnap_errors_30d));
                }
                let c = &snap.storage.caches;
                if c.win_temp_bytes >= (512 << 20) || c.wu_download_bytes >= (512 << 20) {
                    ev.push(format!("Windows\\Temp: {} · SoftwareDistribution\\Download: {}.", fmt_mb(c.win_temp_bytes), fmt_mb(c.wu_download_bytes)));
                }
                if c.windows_old_present {
                    ev.push(t("Pasta `C:\\Windows.old` presente (pode ser removida pela Limpeza de Disco do Windows se não precisar reverter versão)."));
                }
                let mut fixes = Vec::new();
                if let Some(cf) = clean_s1_caches_fix(snap) {
                    fixes.push(cf);
                }
                if let Some(nf) = clean_nv_ota_fix(snap) {
                    fixes.push(nf);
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
                    title: t1("Espaço livre baixo no disco do Windows C: ({})", fmt_gb(cv.free_bytes)),
                    summary: t("SSDs com pouco espaço livre perdem o cache SLC e causam travamentos severos em gravações, atualizações e memória virtual."),
                    evidence: ev,
                    fixes,
                    guide: None,
                });
            }
        }
    }

    // Caches seguros / instaladores NVIDIA OTA / explosão de %TEMP% (se ainda não oferecidos em cards anteriores)
    let caches_big = snap.storage.caches.s1_cleanable_bytes() >= (3 << 30) || snap.storage.caches.user_temp_orphan_dirs > 2_000;
    let nv_ota_big = snap.storage.caches.nvidia_ota_bytes >= (256 << 20);
    let has_s1_already = out.iter().any(|d| d.fixes.iter().any(|f| f.id == "clean-s1-caches"));
    let has_nv_already = out.iter().any(|d| d.fixes.iter().any(|f| f.id == "clean-nv-ota"));
    if (caches_big && !has_s1_already) || (nv_ota_big && !has_nv_already) {
        let mut fixes = Vec::new();
        if caches_big && !has_s1_already {
            if let Some(cf) = clean_s1_caches_fix(snap) {
                fixes.push(cf);
            }
        }
        if nv_ota_big && !has_nv_already {
            if let Some(nf) = clean_nv_ota_fix(snap) {
                fixes.push(nf);
            }
        }
        if !fixes.is_empty() {
            let c = &snap.storage.caches;
            let mut ev = vec![
                format!("%TEMP% órfãos (>2d): {} ({} pastas)", fmt_mb(c.user_temp_bytes), c.user_temp_orphan_dirs),
                format!("pip: {} · npm: {} · D3DSCache: {}", fmt_mb(c.pip_bytes), fmt_mb(c.npm_bytes), fmt_mb(c.d3ds_bytes)),
            ];
            if c.nvidia_ota_bytes >= (256 << 20) {
                ev.push(format!("NVIDIA App ota-artifacts: {}.", fmt_mb(c.nvidia_ota_bytes)));
            }
            if c.win_temp_bytes >= (512 << 20) || c.wu_download_bytes >= (512 << 20) {
                ev.push(format!("Windows\\Temp: {} · SoftwareDistribution\\Download: {}.", fmt_mb(c.win_temp_bytes), fmt_mb(c.wu_download_bytes)));
            }
            if c.windows_old_present {
                ev.push(t("Pasta `C:\\Windows.old` presente (pode ser removida pela Limpeza de Disco do Windows se não precisar reverter versão)."));
            }
            let total_clean = c.s1_cleanable_bytes() + c.nvidia_ota_bytes;
            out.push(Diagnosis {
                id: "disk-safe-caches".into(),
                code: "DISK_CACHE".into(),
                domain: Domain::Discos,
                severity: Severity::Medio,
                confidence: Confidence::Comprovado,
                title: t2("Caches seguros acumulados ({} · {} pastas órfãs em %TEMP%)", fmt_gb(total_clean), c.user_temp_orphan_dirs),
                summary: t("Caches temporários de desenvolvimento/shaders, instaladores antigos do NVIDIA App e pastas órfãs podem ser limpos sem afetar dados pessoais nem DLSS/NGX."),
                evidence: ev,
                fixes,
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
            title: t("TRIM desativado com SSD instalado"),
            summary: t("Sem TRIM, o SSD perde velocidade de escrita progressivamente e sofre maior desgaste."),
            evidence: vec!["HKLM\\SYSTEM\\CurrentControlSet\\Control\\FileSystem: DisableDeleteNotify = 1.".into()],
            fixes: vec![AutoFix {
                id: "enable-trim".into(),
                title: t("Reativar TRIM (DisableDeleteNotify = 0)"),
                what_changes: t("Define DisableDeleteNotify/NtfsDisableDeleteNotify = 0 e ativa o TRIM em tempo real via fsutil."),
                tier: RiskTier::S2,
                needs_admin: true,
                needs_reboot: false,
                reversible: true,
                risk_warning: t("Comportamento padrão recomendado pelo Windows para qualquer SSD moderno; reversível no Diário."),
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
            ev.extend(snap.timeline.diag_perf_culprits.iter().take(3).cloned());
            out.push(Diagnosis {
                id: "boot-slow-shutdown".into(),
                code: "BOOT_SHUTDOWN".into(),
                domain: Domain::Boot,
                severity: Severity::Medio,
                confidence: Confidence::Forte,
                title: t1("Desligamento lento ({})", fmt_secs(cyc.total_shutdown_ms.unwrap_or(0))),
                summary: t("Um aplicativo, serviço ou disco virtual (VHDMP) atrasou a fase de encerramento do Windows."),
                evidence: ev,
                fixes: Vec::new(),
                guide: None,
            });
        }
    }
    if !covered_slow_boot {
        if let Some(ms) = snap.timeline.last_boot_ms.filter(|&m| m > 45_000) {
            let mut ev = vec![t1("Duração medida do boot: {}.", fmt_secs(ms))];
            ev.extend(snap.timeline.diag_perf_culprits.iter().take(4).cloned());
            let summary = if !snap.timeline.diag_perf_culprits.is_empty() {
                t("O canal `Diagnostics-Performance` listou drivers/serviços que atrasaram a inicialização.")
            } else if snap.elevated {
                t("O boot ultrapassou 45 s sem um driver isolado registrado em `Diagnostics-Performance`; confira apps de inicialização e volumes externos.")
            } else {
                t("Rode o diagnóstico como Administrador para incluir o canal `Diagnostics-Performance` com detalhe por driver.")
            };
            out.push(Diagnosis {
                id: "boot-slow-generic".into(),
                code: "BOOT_SLOW".into(),
                domain: Domain::Boot,
                severity: Severity::Dica,
                confidence: if snap.timeline.diag_perf_culprits.is_empty() { Confidence::Indicativo } else { Confidence::Forte },
                title: t1("Último boot acima de 45 s ({})", fmt_secs(ms)),
                summary,
                evidence: ev,
                fixes: Vec::new(),
                guide: None,
            });
        }
    }

    // =========================================================================
    // 3.4 Memória, Kernel Pool, Pagefile, OOM, Process leaks, Driver Verifier
    // =========================================================================
    if !covered_pool_c4 && pool_high {
        let mut ev = vec![t3(
            "Kernel NonPaged Pool em {} ({}% da RAM; variação na amostra: {} MB).",
            fmt_mb(np_bytes),
            format!("{np_pct:.1}"),
            format!("{:+}", snap.memory.pool.nonpaged_delta_bytes / (1024 * 1024)),
        )];
        for t_tag in snap.memory.pool.top_nonpaged.iter().take(4) {
            ev.push(format!("Tag `{}`: {} — {} ({}).", t_tag.tag, fmt_mb(t_tag.nonpaged_bytes), t_tag.driver, t_tag.category));
        }
        if snap.memory.pool.paged_bytes > (1500 << 20) {
            ev.push(format!("Paged Pool: {}.", fmt_mb(snap.memory.pool.paged_bytes)));
            for pt in snap.memory.pool.top_paged.iter().take(2) {
                ev.push(format!("Paged Tag `{}`: {} — {}.", pt.tag, fmt_mb(pt.paged_bytes), pt.driver));
            }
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
            title: t1("Kernel NonPaged Pool elevado ({})", fmt_mb(np_bytes)),
            summary: t("Drivers de kernel estão retendo memória física não paginável (frequentemente amplificado por varredura de antivírus em pastas de build/jogos)."),
            evidence: ev,
            fixes: Vec::new(),
            guide,
        });
    }

    if !covered_oom_c4 && oom_high {
        let mut ev = vec![t1("Esgotamento de memória (Resource-Exhaustion-Detector 2004): {} eventos nos últimos 30 dias.", snap.memory.oom_2004_30d.len())];
        if let Some(last) = snap.memory.oom_2004_30d.first() {
            let sum_mb: u64 = last.top_procs.iter().map(|(_, m)| *m).sum();
            let list: Vec<String> = last.top_procs.iter().map(|(n, m)| format!("{n} ({m} MB)")).collect();
            ev.push(format!("Último ({}): teto de commit {} MB · top processos: {}.", last.time, last.commit_limit_mb, list.join(", ")));
            if last.commit_limit_mb > 0 && sum_mb * 2 < last.commit_limit_mb {
                ev.push(t("Soma dos top 3 processos está bem abaixo do teto de commit — indica acúmulo distribuído em kernel pool ou uptime longo."));
            }
        }
        out.push(Diagnosis {
            id: "mem-oom-2004".into(),
            code: "MEM_OOM".into(),
            domain: Domain::Memoria,
            severity: Severity::Alto,
            confidence: Confidence::Comprovado,
            title: t("Esgotamento recorrente de memória virtual (Commit Limit)"),
            summary: t("O Windows atingiu o teto de memória virtual repetidas vezes, causando fechamento súbito de jogos e aplicativos."),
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
            title: t("Arquivo de paginação (pagefile.sys) desligado"),
            summary: t("Com o pagefile desligado, jogos e compilações fecham abruptamente ao atingir o teto de commit mesmo havendo RAM livre."),
            evidence: vec![t2("Commit total ({}) quase igual à RAM física ({}).", fmt_gb(snap.memory.total_commit_bytes), fmt_gb(snap.memory.total_phys_bytes))],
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
                title: t1("Pagefile fixo ({} MB) estrangulando C:", snap.memory.pagefile_fixed_c_mb.unwrap_or(0)),
                summary: t1("Há outra partição NTFS em SSD ({}:) com folga acima de 80 GB para abrigar o pagefile gerenciado pelo sistema.", target),
                evidence: vec![format!("C: livre: {} · PagingFiles: {}", fmt_gb(c_vol.unwrap().free_bytes), snap.memory.paging_files_raw.join("; "))],
                fixes: vec![pagefile_move_fix(target)],
                guide: None,
            });
        }
    }

    // Vazamento de processo (GDI > 5000, USER > 5000, Handles > 15000) — nunca deixa Handles ocultar um vazamento crítico de GDI/USER.
    let mut found_gdi = false;
    let mut found_handle = false;
    for p in &snap.memory.top_leaks {
        let low = p.name.to_ascii_lowercase();
        let is_sys = low == "system" || low == "svchost.exe";
        if !found_gdi && (p.gdi > 5_000 || p.user_objs > 5_000) {
            found_gdi = true;
            let cpu_note = if p.cpu_pct >= 1.0 { format!(" · CPU {:.1}%", p.cpu_pct) } else { String::new() };
            out.push(Diagnosis {
                id: format!("mem-gdi-leak-{}", p.pid),
                code: "MEM_GDI".into(),
                domain: Domain::Memoria,
                severity: Severity::Critico,
                confidence: Confidence::Comprovado,
                title: t1("Vazamento crítico de objetos GDI/USER em `{}`", &p.name),
                summary: t("O teto do Windows é 10.000 objetos por processo — ao encostar no limite, menus ficam pretos e o app trava."),
                evidence: vec![format!("PID {} (`{}`): GDI {}, USER {}, Handles {}, RAM {} MB{cpu_note}.", p.pid, p.name, p.gdi, p.user_objs, p.handles, p.ram_mb)],
                fixes: Vec::new(),
                guide: None,
            });
        } else if !found_handle && !is_sys && p.handles > 15_000 {
            found_handle = true;
            let cpu_note = if p.cpu_pct >= 1.0 { format!(" · CPU {:.1}%", p.cpu_pct) } else { String::new() };
            out.push(Diagnosis {
                id: format!("mem-handle-leak-{}", p.pid),
                code: "MEM_HANDLES".into(),
                domain: Domain::Memoria,
                severity: Severity::Alto,
                confidence: Confidence::Forte,
                title: t2("Possível vazamento de Handles em `{}` ({} handles)", &p.name, p.handles),
                summary: t("Número incomum de handles abertos para um processo de usuário; reiniciar o aplicativo libera o consumo."),
                evidence: vec![format!("PID {} (`{}`): {} handles · {} MB RAM{cpu_note}.", p.pid, p.name, p.handles, p.ram_mb)],
                fixes: Vec::new(),
                guide: None,
            });
        }
        if found_gdi && found_handle {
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
            title: t("Driver Verifier esquecido ativo no Windows"),
            summary: t("O Driver Verifier força checagens pesadas em cada chamada de kernel, derrubando drasticamente o FPS e provocando BSODs."),
            evidence: vec![format!("Memory Management\\VerifyDrivers = `{}`.", snap.memory.verify_drivers)],
            fixes: vec![AutoFix {
                id: "reset-verifier".into(),
                title: t("Desligar Driver Verifier (`verifier /reset`)"),
                what_changes: t("Limpa as chaves VerifyDrivers/VerifyDriverLevel via `verifier /reset`."),
                tier: RiskTier::S2,
                needs_admin: true,
                needs_reboot: true,
                reversible: false,
                risk_warning: t("Desativa apenas o modo de depuração do Driver Verifier e requer reinício para surtir efeito."),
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
        if let Some(u) = snap.video.unsupported_modes_allowed.filter(|&v| v != 0) {
            ev.push(format!("UnsupportedMonitorModesAllowed = {u}."));
        }
        if !snap.video.dx_user_global_settings.is_empty() {
            ev.push(format!("DirectXUserGlobalSettings: {}.", snap.video.dx_user_global_settings));
        }
        let mpo_fully_off = snap.video.mpo_disabled && (snap.windows.build < 26100 || snap.video.mpo_min_fps_zero);
        ev.push(format!(
            "HAGS: {} · MPO: {}.",
            match snap.video.hags_on { Some(true) => "Ligado", Some(false) => "Desligado", None => "Padrão" },
            if mpo_fully_off {
                "Desligado (OverlayTestMode=5 + OverlayMinFPS=0)"
            } else if snap.video.mpo_disabled {
                "Parcial (OverlayTestMode=5 sem OverlayMinFPS=0)"
            } else {
                "Ligado (padrão)"
            }
        ));
        let mut fixes = vec![AutoFix {
            id: "toggle-mpo".into(),
            title: if mpo_fully_off { t("Religar MPO do DWM (padrão)") } else { t("Desligar MPO temporariamente para teste") },
            what_changes: t("Alterna `HKLM\\SOFTWARE\\Microsoft\\Windows\\Dwm\\OverlayTestMode` (=5) e `OverlayMinFPS` (=0) juntos (necessário no Win 11 24H2/25H2)."),
            tier: RiskTier::S2,
            needs_admin: true,
            needs_reboot: true,
            reversible: true,
            risk_warning: t("Pede reinício. Desligar MPO pode eliminar engasgos/telas pretas em HDMI 2.1/VRR e pode ser revertido no Diário."),
            op: FixOp::ToggleMpo { disable: !mpo_fully_off },
        }];
        if let Some(hags_on) = snap.video.hags_on {
            fixes.push(AutoFix {
                id: "toggle-hags".into(),
                title: if hags_on { t("Desligar HAGS (agendamento de GPU por hardware) para teste") } else { t("Religar HAGS (agendamento de GPU por hardware)") },
                what_changes: t("Alterna `HKLM\\SYSTEM\\CurrentControlSet\\Control\\GraphicsDrivers\\HwSchMode` (2 = ligado, 1 = desligado)."),
                tier: RiskTier::S2,
                needs_admin: true,
                needs_reboot: true,
                reversible: true,
                risk_warning: t("Pede reinício. Frame Generation (DLSS 3/4) exige HAGS ligado; útil para testar travamentos TDR/stutter e reversível no Diário."),
                op: FixOp::ToggleHags { enable: !hags_on },
            });
        }
        out.push(Diagnosis {
            id: "vid-gpu-tdr".into(),
            code: "VID_TDR".into(),
            domain: Domain::Video,
            severity: if total_gpu_errs >= 5 || snap.video.nvlddmkm_153_3d >= 2 { Severity::Critico } else { Severity::Alto },
            confidence: Confidence::Comprovado,
            title: t("Erros de driver de vídeo / TDR detectados"),
            summary: t("O driver gráfico sofreu reinicializações ou falhas recentes. Em telas HDMI 2.1/VRR, teste Win+Ctrl+Shift+B quando engasgar e avalie MPO/HAGS/DDU."),
            evidence: ev,
            fixes,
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
                title: t2("Monitor capaz de {} Hz rodando em {} Hz", disp.max_hz, disp.current_hz),
                summary: t("A taxa de atualização está limitada a 60 Hz na resolução atual."),
                evidence: vec![format!("{} ({}×{}): atual {} Hz · máximo suportado {} Hz.", disp.device, disp.width, disp.height, disp.current_hz, disp.max_hz)],
                fixes: Vec::new(),
                guide: Some(StepGuide {
                    title: t("Ajustar taxa de atualização no Windows"),
                    risk_banner: t("Sem risco: o Windows reverte automaticamente em 15 segundos se a tela não suportar o modo."),
                    prechecks: Vec::new(),
                    steps: vec![GuideStep {
                        text: t2("Abra Configurações > Sistema > Tela > Tela avançada e troque de {} Hz para {} Hz.", disp.current_hz, disp.max_hz),
                        copy_block: None,
                        shortcut: Some((t("Abrir Tela do Windows"), Shortcut::DisplaySettings)),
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
                title: t1("GPU presa em P0 em repouso ({} W no perfil global)", format!("{:.0}", nv.watts)),
                summary: t("O perfil global NVIDIA está em 'Preferir desempenho máximo', impedindo a placa de baixar clocks e consumo na área de trabalho."),
                evidence: vec![format!("NVML: uso {:.0}%, {:.1} W, P-State P0 · DRS global 0x1057EB71 = 1.", nv.util, nv.watts)],
                fixes: vec![AutoFix {
                    id: "nv-global-pstate-default".into(),
                    title: t("Voltar energia global da NVIDIA para Padrão"),
                    what_changes: t("Remove o override global `0x1057EB71` (mantendo seus perfis por jogo intactos)."),
                    tier: RiskTier::S1,
                    needs_admin: false,
                    needs_reboot: false,
                    reversible: true,
                    risk_warning: t("Sem risco: a GPU sobe normalmente para P0 ao abrir jogos e economiza energia/temperatura no desktop."),
                    op: FixOp::NvidiaGlobalDefaultPstate,
                }],
                guide: None,
            });
        }
    }

    // Camadas Vulkan quebradas (HKCU como S1 sem Admin; HKLM/WOW6432Node como S2 com Admin) ou profilers pesados ativos
    let missing_vk: Vec<&VulkanLayerSnap> = snap.video.vulkan_layers.iter().filter(|l| !l.exists).collect();
    if !missing_vk.is_empty() {
        let fixes: Vec<AutoFix> = missing_vk
            .iter()
            .take(5)
            .enumerate()
            .map(|(i, l)| {
                let is_hklm = !l.hive.eq_ignore_ascii_case("HKCU");
                AutoFix {
                    id: format!("clean-vk-{i}"),
                    title: t1("Remover camada Vulkan inexistente ({})", l.path.rsplit('\\').next().unwrap_or(&l.path)),
                    what_changes: t2("Apaga a entrada órfã em {}\\{}.", &l.hive, &l.key),
                    tier: if is_hklm { RiskTier::S2 } else { RiskTier::S1 },
                    needs_admin: is_hklm,
                    needs_reboot: false,
                    reversible: true,
                    risk_warning: t("O arquivo .json já não existe no disco; remover evita atrasos na inicialização de jogos Vulkan."),
                    op: FixOp::CleanMissingVulkanLayer {
                        hive: l.hive.clone(),
                        key: l.key.clone(),
                        value_name: l.path.clone(),
                    },
                }
            })
            .collect();
        out.push(Diagnosis {
            id: "vid-vulkan-missing".into(),
            code: "VID_VK_ORPHAN".into(),
            domain: Domain::Video,
            severity: Severity::Medio,
            confidence: Confidence::Comprovado,
            title: t1("{} camada(s) Vulkan apontando para arquivo inexistente", missing_vk.len()),
            summary: t("Restos de ferramentas desinstaladas no registro do Vulkan podem atrasar ou derrubar jogos Vulkan."),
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
            title: t("Camada implícita de profiler/overlay Vulkan ativa globalmente"),
            summary: t("Camadas como Nsight, RenderDoc ou Overwolf injetam em todo app Vulkan e podem causar stutter ou conflito com anti-cheat."),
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
            title: t1("{} overlays/hooks ativos ao mesmo tempo", snap.video.active_overlays.len()),
            summary: t("Vários hooks de tela simultâneos aumentam risco de microstutter e crash em jogos DirectX/Vulkan."),
            evidence: vec![format!("Detectados agora: {}.", snap.video.active_overlays.join(", "))],
            fixes: Vec::new(),
            guide: None,
        });
    }

    // Cache de shaders NVIDIA: desligado ou abaixo de 10 GB (causa evicção e stutter repetido em UE4/UE5/DX12)
    if snap.video.nv_drs_read {
        let sc_disabled = snap.video.nv_shader_cache_on == Some(0)
            || (snap.video.nv_shader_cache_size_mine && snap.video.nv_shader_cache_size == Some(0));
        let sc_small = !sc_disabled
            && ((!snap.video.nv_shader_cache_size_mine
                && snap.video.nv_shader_cache_size.unwrap_or(0x1000) < crate::sys::drs::SHADER_CACHE_10GB)
                || (snap.video.nv_shader_cache_size_mine
                    && snap.video.nv_shader_cache_size.is_some_and(|v| v < crate::sys::drs::SHADER_CACHE_10GB)));
        if sc_disabled {
            out.push(Diagnosis {
                id: "vid-nv-shader-off".into(),
                code: "VID_SHADER_CAP".into(),
                domain: Domain::Video,
                severity: Severity::Alto,
                confidence: Confidence::Comprovado,
                title: t("Cache de shaders da NVIDIA desligado"),
                summary: t("Com o cache de shaders desligado, cada partida recompila shaders do zero, gerando engasgos pesados em jogos DX11/DX12/Vulkan."),
                evidence: vec![format!(
                    "DRS global: Cache de shaders (0x00198FFF) = {:?} · Tamanho (0x00AC8497) = {:?}.",
                    snap.video.nv_shader_cache_on, snap.video.nv_shader_cache_size
                )],
                fixes: vec![AutoFix {
                    id: "nv-shader-cache-10gb".into(),
                    title: t("Ligar cache de shaders NVIDIA e definir para 10 GB"),
                    what_changes: t("Ativa `0x00198FFF = 1` e define `0x00AC8497 = 10 GB` no perfil global NVIDIA."),
                    tier: RiskTier::S1,
                    needs_admin: false,
                    needs_reboot: false,
                    reversible: true,
                    risk_warning: t("Usa até 10 GB em disco para guardar shaders compilados e eliminar recompilações repetidas; reversível no Diário."),
                    op: FixOp::SetNvidiaShaderCache { enable: true, size: Some(crate::sys::drs::SHADER_CACHE_10GB) },
                }],
                guide: None,
            });
        } else if sc_small {
            let cur_lbl = if !snap.video.nv_shader_cache_size_mine {
                t("Padrão do driver (~4 GB)")
            } else {
                match snap.video.nv_shader_cache_size {
                    Some(0x400) => "1 GB".into(),
                    Some(0x1000) => "4 GB".into(),
                    Some(0x2000) => "8 GB".into(),
                    Some(v) => format!("0x{v:X}"),
                    None => t("Padrão"),
                }
            };
            out.push(Diagnosis {
                id: "vid-nv-shader-small".into(),
                code: "VID_SHADER_CAP".into(),
                domain: Domain::Video,
                severity: Severity::Dica,
                confidence: Confidence::Forte,
                title: t1("Cache de shaders NVIDIA pequeno ({})", &cur_lbl),
                summary: t("O teto padrão de ~4 GB expulsa shaders antigos ao alternar entre poucos jogos modernos (UE4/UE5/DX12), fazendo o shader stutter voltar."),
                evidence: vec![format!("DRS global 0x00AC8497: {cur_lbl} (recomendado: 10 GB ou Ilimitado).")],
                fixes: vec![
                    AutoFix {
                        id: "nv-shader-cache-10gb".into(),
                        title: t("Aumentar cache de shaders NVIDIA para 10 GB"),
                        what_changes: t("Grava `Tamanho do cache de shaders = 10 GB` (0x2800) no perfil global NVIDIA."),
                        tier: RiskTier::S1,
                        needs_admin: false,
                        needs_reboot: false,
                        reversible: true,
                        risk_warning: t("Reserva até 10 GB em C: conforme os jogos compilam shaders; reversível em 1 clique no Diário."),
                        op: FixOp::SetNvidiaShaderCache { enable: false, size: Some(crate::sys::drs::SHADER_CACHE_10GB) },
                    },
                    AutoFix {
                        id: "nv-shader-cache-unlimited".into(),
                        title: t("Definir cache de shaders NVIDIA como Ilimitado"),
                        what_changes: t("Grava `Tamanho do cache de shaders = Ilimitado` (0xFFFFFFFF) no perfil global NVIDIA."),
                        tier: RiskTier::S1,
                        needs_admin: false,
                        needs_reboot: false,
                        reversible: true,
                        risk_warning: t("Evita expulsão de shaders entre vários jogos; monitore o espaço livre em C: se jogar muitos títulos grandes."),
                        op: FixOp::SetNvidiaShaderCache { enable: false, size: Some(crate::sys::drs::SHADER_CACHE_UNLIMITED) },
                    },
                ],
                guide: None,
            });
        }
    }

    // Saúde dos caches de shader em disco (NVIDIA DXCache/GLCache/NV_Cache, D3DSCache, Steam) + aviso pós-troca de driver
    let c = &snap.storage.caches;
    let gpu_sc_bytes = c.nv_dx_bytes + c.nv_gl_bytes + c.nv_legacy_bytes + c.d3ds_bytes;
    let now_s = (snap.collected_at_ms / 1000).max(0) as u64;
    let recent_driver = snap
        .video
        .nv_driver_date_epoch_s
        .is_some_and(|drv_s| now_s > drv_s && now_s.saturating_sub(drv_s) <= 7 * 86_400);
    if gpu_sc_bytes >= (2u64 << 30) || (recent_driver && (gpu_sc_bytes > 0 || snap.video.nvml.is_some())) {
        let mut ev = Vec::new();
        if c.nv_dx_bytes > 0 {
            ev.push(format!("NVIDIA DXCache: {} ({} arquivos).", fmt_mb(c.nv_dx_bytes), c.nv_dx_files));
        }
        if c.nv_gl_bytes > 0 {
            ev.push(format!("NVIDIA GLCache: {} ({} arquivos).", fmt_mb(c.nv_gl_bytes), c.nv_gl_files));
        }
        if c.nv_legacy_bytes > 0 {
            ev.push(format!("NVIDIA NV_Cache (legado): {}.", fmt_mb(c.nv_legacy_bytes)));
        }
        if c.d3ds_bytes > 0 {
            ev.push(format!("DirectX D3DSCache: {}.", fmt_mb(c.d3ds_bytes)));
        }
        if c.steam_shader_bytes > 0 {
            ev.push(format!("Steam shadercache (somente leitura): {} ({} arquivos).", fmt_mb(c.steam_shader_bytes), c.steam_shader_files));
        }
        if recent_driver {
            ev.push(t1("Driver NVIDIA recente ({}): recompilação de shaders nas primeiras partidas é esperada.", &snap.video.nv_driver_date));
        }
        let mut targets = Vec::new();
        if c.nv_dx_bytes > 0 {
            targets.push(SafeCacheTarget::NvidiaDxCache);
        }
        if c.nv_gl_bytes > 0 {
            targets.push(SafeCacheTarget::NvidiaGlCache);
        }
        if c.nv_legacy_bytes > 0 {
            targets.push(SafeCacheTarget::NvidiaLegacyCache);
        }
        if c.d3ds_bytes > 0 {
            targets.push(SafeCacheTarget::D3dsCache);
        }
        let fixes = if !targets.is_empty() && gpu_sc_bytes >= (512 << 20) {
            vec![AutoFix {
                id: "clean-shader-caches".into(),
                title: t1("Limpar caches de shader da GPU ({})", fmt_gb(gpu_sc_bytes)),
                what_changes: t("Limpa apenas DXCache, GLCache, NV_Cache e D3DSCache (sem tocar em Steam nem NGX/DLSS)."),
                tier: RiskTier::S1,
                needs_admin: false,
                needs_reboot: false,
                reversible: false,
                risk_warning: t("Use somente se estiver com travamentos por cache corrompido ou precisando liberar espaço: a próxima abertura de cada jogo vai recompilar shaders."),
                op: FixOp::CleanSafeCaches { targets },
            }]
        } else {
            Vec::new()
        };
        out.push(Diagnosis {
            id: "vid-shader-health".into(),
            code: "VID_SHADER_HEALTH".into(),
            domain: Domain::Video,
            severity: Severity::Dica,
            confidence: Confidence::Comprovado,
            title: if recent_driver {
                t("Driver NVIDIA recém-atualizado: cache de shaders em reconstrução")
            } else {
                t1("Caches de shaders da GPU ocupando {}", fmt_gb(gpu_sc_bytes))
            },
            summary: if recent_driver {
                t("Após atualizar o driver de vídeo, o cache de shaders é reconstruído sob demanda — engasgos nos primeiros minutos de cada jogo são normais até o cache encher.")
            } else {
                t("Caches de shader grandes são normais quando você joga vários títulos, mas limpar seletivamente ajuda se um jogo passou a engasgar após atualização.")
            },
            evidence: ev,
            fixes,
            guide: None,
        });
    }

    // NVIDIA vrrFrameSplitBehavior (cintilação VRR/OLED perto de 60 FPS por LFC prematuro)
    let has_high_hz = snap.video.displays.iter().any(|d| d.max_hz >= 120);
    if has_high_hz
        && !snap.video.nv_display_subkey.is_empty()
        && !crate::sys::shadercache::vrr_split_is_lowest(snap.video.nv_vrr_frame_split)
    {
        out.push(Diagnosis {
            id: "vid-nv-vrr-lfc".into(),
            code: "VID_VRR_LFC".into(),
            domain: Domain::Video,
            severity: Severity::Dica,
            confidence: Confidence::Indicativo,
            title: t("Ajuste opcional para cintilação VRR/OLED perto de 60 FPS (LFC NVIDIA)"),
            summary: t("Em monitores/TVs OLED ou VRR >= 120 Hz, o padrão da NVIDIA dobra quadros (LFC) cedo demais perto de 60 FPS. Trocar `vrrFrameSplitBehavior` para Menor multiplicador reduz a cintilação (também acessível em Driver NVIDIA)."),
            evidence: vec![format!(
                "Adaptador NVIDIA (classe {}) · vrrFrameSplitBehavior = {}.",
                snap.video.nv_display_subkey,
                snap.video.nv_vrr_frame_split.map_or("Padrão (0x80000055)".into(), |v| format!("0x{v:08X}"))
            )],
            fixes: vec![AutoFix {
                id: "nv-vrr-lowest-lfc".into(),
                title: t("Usar Menor multiplicador LFC (`vrrFrameSplitBehavior = 0x80010055`)"),
                what_changes: t1("Grava `vrrFrameSplitBehavior = 0x80010055` na subchave NVIDIA `{}` (reversível no Diário).", &snap.video.nv_display_subkey),
                tier: RiskTier::S2,
                needs_admin: true,
                needs_reboot: true,
                reversible: true,
                risk_warning: t("Pede reinício. Aplique apenas se notar cintilação (flicker) em jogos travados a 60 FPS com G-SYNC/VRR; reversível no Diário ou na aba Driver NVIDIA."),
                op: FixOp::SetNvidiaVrrFrameSplit {
                    reg_subkey: snap.video.nv_display_subkey.clone(),
                    lowest_mult: true,
                },
            }],
            guide: None,
        });
    }

    // =========================================================================
    // 3.6 Drivers, PnP, USB, DPC/Interrupt, NIC, Serviços em loop
    // =========================================================================
    if !snap.drivers.pnp_problems.is_empty() || !snap.drivers.pnp_219_timeouts.is_empty() {
        let mut ev: Vec<String> = snap
            .drivers
            .pnp_problems
            .iter()
            .take(6)
            .map(|p| format!("{} (código {}): {}", p.name, p.problem_code, p.problem_label))
            .collect();
        for t219 in snap.drivers.pnp_219_timeouts.iter().take(4) {
            ev.push(format!("Kernel-PnP 219 (timeout de carregamento): {t219}"));
        }
        let n_pnp = snap.drivers.pnp_problems.len().max(snap.drivers.pnp_219_timeouts.len());
        out.push(Diagnosis {
            id: "drv-pnp-problems".into(),
            code: "DRV_PNP".into(),
            domain: Domain::Drivers,
            severity: Severity::Alto,
            confidence: Confidence::Comprovado,
            title: t1("{} dispositivo(s) com falha PnP no Gerenciador de Dispositivos", n_pnp),
            summary: t("Dispositivos com erro de inicialização ou driver ausente podem causar timeouts no boot e instabilidade USB/PCIe."),
            evidence: ev,
            fixes: Vec::new(),
            guide: Some(StepGuide {
                title: t("Inspecionar dispositivos com falha PnP"),
                risk_banner: t("Somente leitura até você reinstalar ou atualizar o driver do dispositivo listado."),
                prechecks: Vec::new(),
                steps: vec![
                    GuideStep {
                        text: t("Consulte a lista detalhada de dispositivos com problema na ferramenta Drivers do Prisma."),
                        copy_block: None,
                        shortcut: Some((t("Abrir Drivers com problema"), Shortcut::ToolsDrivers)),
                    },
                    GuideStep {
                        text: t("Se necessário, atualize ou desinstale o dispositivo defeituoso pelo Gerenciador de Dispositivos."),
                        copy_block: None,
                        shortcut: Some((t("Abrir Gerenciador de Dispositivos"), Shortcut::DeviceManager)),
                    },
                ],
            }),
        });
    }

    if !snap.drivers.legacy_drivers.is_empty() || !snap.drivers.duplicate_driver_pairs.is_empty() || !snap.drivers.usbhub3_upper_filters.is_empty() {
        let mut ev = Vec::new();
        let mut fixes = Vec::new();
        for l in &snap.drivers.legacy_drivers {
            let vendor_tag = if l.vendor.is_empty() { String::new() } else { format!(" · {}", l.vendor) };
            let ddk_tag = if l.is_win7_ddk { " [Win7 DDK]" } else { "" };
            ev.push(format!("Driver legado ativo: `{}` ({}) — ano {}{vendor_tag}{ddk_tag}.", l.service, l.path, l.year));
            fixes.push(AutoFix {
                id: format!("disable-drv-{}", l.service),
                title: t1("Desativar driver legado `{}`", &l.service),
                what_changes: t1("Define Start = 4 (Desativado) no serviço de driver `{}`.", &l.service),
                tier: RiskTier::S3,
                needs_admin: true,
                needs_reboot: true,
                reversible: true,
                risk_warning: t("ALTO IMPACTO: o periférico ou aplicativo antigo que depende deste driver deixará de funcionar até reverter no Diário."),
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
            title: t("Drivers de kernel legados, duplicados ou filtros USB detectados"),
            summary: t("Drivers antigos de terceiros em modo kernel costumam quebrar HVCI, causar BSODs ou conflitar com dispositivos virtuais."),
            evidence: ev,
            fixes,
            guide: None,
        });
    }

    if !snap.drivers.outdated_drivers.is_empty() {
        let mut links: Vec<&'static str> = Vec::new();
        for d in &snap.drivers.outdated_drivers {
            let low = d.device_name.to_ascii_lowercase();
            if (low.contains("amd") || low.contains("radeon") || low.contains("ryzen")) && !links.contains(&"AMD: https://www.amd.com/en/support/download/drivers.html") {
                links.push("AMD: https://www.amd.com/en/support/download/drivers.html");
            }
            if low.contains("intel") && !links.contains(&"Intel: https://www.intel.com/content/www/us/en/download-center/home.html") {
                links.push("Intel: https://www.intel.com/content/www/us/en/download-center/home.html");
            }
            if (low.contains("nvidia") || low.contains("geforce") || low.contains("rtx")) && !links.contains(&"NVIDIA: https://www.nvidia.com/drivers") {
                links.push("NVIDIA: https://www.nvidia.com/drivers");
            }
            if low.contains("realtek") && !links.contains(&"Realtek: https://www.realtek.com/Download/Index") {
                links.push("Realtek: https://www.realtek.com/Download/Index");
            }
        }
        let guide = if !links.is_empty() {
            Some(StepGuide {
                title: t("Baixar pacotes oficiais de driver"),
                risk_banner: t("Baixe sempre apenas do portal oficial do fabricante; evite instaladores de terceiros."),
                prechecks: Vec::new(),
                steps: vec![GuideStep {
                    text: t("Copie os portais oficiais abaixo e instale a versão mais recente para o seu modelo:"),
                    copy_block: Some(links.join("\n")),
                    shortcut: None,
                }],
            })
        } else {
            None
        };
        out.push(Diagnosis {
            id: "drv-outdated".into(),
            code: "DRV_OLD".into(),
            domain: Domain::Drivers,
            severity: Severity::Medio,
            confidence: Confidence::Forte,
            title: t1("{} driver(s) principais defasados (Chipset/Rede/GPU)", snap.drivers.outdated_drivers.len()),
            summary: t("Atualizar pelos pacotes oficiais do fabricante corrige travamentos de energia, USB e desempenho."),
            evidence: snap
                .drivers
                .outdated_drivers
                .iter()
                .map(|d| format!("[{}] {} — versão {} ({}, {} meses).", d.category, d.device_name, d.version, d.driver_date, d.age_months))
                .collect(),
            fixes: Vec::new(),
            guide,
        });
    }

    // Tempestade de DPC / Interrupções (incluindo correlação com mouses 4K/8KHz + usbxhci.sys)
    if snap.cpu.dpc_pct > 5.0 || snap.cpu.interrupt_pct > 5.0 {
        out.push(Diagnosis {
            id: "drv-dpc-storm".into(),
            code: "DRV_DPC".into(),
            domain: Domain::Drivers,
            severity: Severity::Alto,
            confidence: Confidence::Comprovado,
            title: t2("Latência DPC/Interrupções elevada (DPC {}% · ISR {}%)", format!("{:.1}", snap.cpu.dpc_pct), format!("{:.1}", snap.cpu.interrupt_pct)),
            summary: t("Um driver de kernel está consumindo tempo excessivo de CPU em interrupções — causa típica de estalos no áudio, engasgos ao mexer a câmera (mouse 4000/8000 Hz) e stutter global."),
            evidence: vec![
                format!("PDH % DPC Time: {:.1}% · % Interrupt Time: {:.1}%.", snap.cpu.dpc_pct, snap.cpu.interrupt_pct),
                format!("Resolução atual do timer: {} ms.", snap.cpu.timer_resolution_100ns.map_or("n/d".into(), |v| format!("{:.2}", v as f64 / 10_000.0))),
            ],
            fixes: Vec::new(),
            guide: Some(StepGuide {
                title: t("Investigar picos de DPC e polling de mouse"),
                risk_banner: t("Testes sem risco: ajudam a isolar se o pico vem de mouse 4K/8KHz (`usbxhci.sys`), rede, áudio ou GPU."),
                prechecks: Vec::new(),
                steps: vec![
                    GuideStep {
                        text: t("Se usa mouse com taxa de 4000 Hz ou 8000 Hz, teste reduzir temporariamente para 1000–2000 Hz e observe se o engasgo ao girar a câmera some."),
                        copy_block: None,
                        shortcut: None,
                    },
                    GuideStep {
                        text: t("Conecte o receptor do mouse direto em uma porta USB traseira da placa-mãe (evite hubs ou painel frontal) e confira drivers de Chipset, Rede e Áudio."),
                        copy_block: None,
                        shortcut: Some((t("Abrir Gerenciador de Dispositivos"), Shortcut::DeviceManager)),
                    },
                ],
            }),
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
                title: t1("Desativar economia agressiva (EEE/Green) em {}", &nic.name),
                what_changes: t2("Define {} como 0 na chave de classe Net\\{}.", flags.join(", "), &nic.reg_subkey),
                tier: RiskTier::S2,
                needs_admin: true,
                needs_reboot: true,
                reversible: true,
                risk_warning: t("Pede reinício ou reconexão da rede. Pode aumentar ligeiramente o consumo da placa de rede em repouso; reversível no Diário."),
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
            title: t("Placa de rede com economia agressiva (EEE / Green Ethernet) em desktop"),
            summary: t("Em desktops ligados na tomada, EEE/PowerSaving pode introduzir micro-quedas ou picos de ping."),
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
            title: t1("Falhas repetidas de USB ou Bluetooth ({} em 30 dias)", snap.drivers.usb_bt_failures_30d),
            summary: t("Verifique a porta/hub USB, alimentação dos periféricos e a versão de Chipset/BIOS."),
            evidence: snap.drivers.usb_bt_details.clone(),
            fixes: Vec::new(),
            guide: None,
        });
    }

    // Serviços caindo em loop (SCM 7034/7031) ou timeouts SCM 7009
    if !snap.drivers.looping_services.is_empty() || snap.drivers.scm_7009_timeouts_30d >= 3 {
        let mut ev = Vec::new();
        let mut fixes = Vec::new();
        for s in snap.drivers.looping_services.iter().take(4) {
            let shown = if s.display_name.is_empty() || s.display_name.eq_ignore_ascii_case(&s.name) {
                s.name.clone()
            } else {
                format!("{} ({})", s.display_name, s.name)
            };
            ev.push(format!("Serviço `{shown}` caiu {} vezes em {} dias/boots diferentes (SCM 7034/7031).", s.crash_count_30d, s.distinct_boots));
            if !fixes::is_protected_service(&s.name) {
                fixes.push(AutoFix {
                    id: format!("disable-svc-{}", s.name),
                    title: t1("Desativar serviço em loop `{}`", &shown),
                    what_changes: t1("Para e define o serviço `{}` como Desativado (reversível no Diário).", &s.name),
                    tier: RiskTier::S2,
                    needs_admin: true,
                    needs_reboot: false,
                    reversible: true,
                    risk_warning: t1("A função associada ao serviço `{}` deixará de rodar até você reativar no Diário.", &shown),
                    op: FixOp::DisableLoopingService { service: s.name.clone() },
                });
            }
        }
        if snap.drivers.scm_7009_timeouts_30d > 0 {
            ev.push(t1("Service Control Manager 7009 (timeout aguardando resposta de serviço): {} eventos em 30 dias.", snap.drivers.scm_7009_timeouts_30d));
        }
        out.push(Diagnosis {
            id: "drv-looping-svc".into(),
            code: "DRV_SVC_LOOP".into(),
            domain: Domain::Drivers,
            severity: Severity::Medio,
            confidence: Confidence::Comprovado,
            title: if snap.drivers.looping_services.is_empty() {
                t1("Timeouts repetidos ao iniciar serviços ({} eventos SCM 7009)", snap.drivers.scm_7009_timeouts_30d)
            } else {
                t1("{} serviço(s) caindo em loop repetidamente", snap.drivers.looping_services.len())
            },
            summary: t("Serviços quebrados consomem CPU e geram spam no Event Log a cada inicialização."),
            evidence: ev,
            fixes,
            guide: None,
        });
    }

    // Apps caindo >= 5x em 7d, Winlogon 1002, App 4176 ou falhas repetidas do Windows Update
    if !snap.drivers.crashing_apps.is_empty()
        || snap.drivers.winlogon_1002_30d >= 2
        || snap.drivers.app_4176_30d >= 2
        || snap.drivers.wu_failures_20_30d >= 3
    {
        let mut ev = Vec::new();
        for a in snap.drivers.crashing_apps.iter().take(4) {
            ev.push(format!("`{}` fechou com erro (App 1000) {} vezes em 7 dias.", a.exe, a.count_7d));
        }
        if snap.drivers.winlogon_1002_30d >= 2 {
            ev.push(format!("Winlogon 1002 (shell reiniciado): {} vezes em 30 dias.", snap.drivers.winlogon_1002_30d));
        }
        if snap.drivers.app_4176_30d >= 2 {
            ev.push(format!("Application 4176 (falha de componente/app): {} vezes em 30 dias.", snap.drivers.app_4176_30d));
        }
        if snap.drivers.wu_failures_20_30d >= 3 {
            ev.push(format!("WindowsUpdateClient 20 (falha ao instalar atualização): {} vezes em 30 dias.", snap.drivers.wu_failures_20_30d));
        }
        out.push(Diagnosis {
            id: "drv-app-crashes".into(),
            code: "DRV_APP_CRASH".into(),
            domain: Domain::Drivers,
            severity: Severity::Medio,
            confidence: Confidence::Comprovado,
            title: t("Aplicativos ou atualizações falhando repetidamente"),
            summary: t("Um executável está falhando em sequência (Application Error 1000), o shell reiniciou ou atualizações do Windows estão falhando."),
            evidence: ev,
            fixes: Vec::new(),
            guide: Some(StepGuide {
                title: t("Ver detalhes dos erros no Visualizador de Eventos"),
                risk_banner: t("Somente leitura: inspecione o módulo com falha para decidir se atualiza ou reinstala o aplicativo."),
                prechecks: Vec::new(),
                steps: vec![GuideStep {
                    text: t("Abra o Visualizador de Eventos > Logs do Windows > Aplicativo para ver o módulo exato da falha."),
                    copy_block: None,
                    shortcut: Some((t("Abrir Visualizador de Eventos"), Shortcut::EventViewer)),
                }],
            }),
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
            title: t2("Processador capado em {}% no plano `{}`", cur, &snap.power.active_name),
            summary: t("O estado máximo do processador abaixo de 100% desliga o Turbo Boost e corta drasticamente o desempenho."),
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
            title: t1("Spin-down de HD mecânico ativo ({} min)", secs / 60),
            summary: t("Desligar HDs mecânicos após inatividade provoca travamentos de 3–5 segundos toda vez que o Explorer ou um jogo precisa acordá-los."),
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
            title: t("Suspensão seletiva USB ativa em desktop"),
            summary: t("Pode derrubar HDs externos USB, DACs de áudio e receptores sem fio durante o uso."),
            evidence: vec![format!("Plano `{}`: USB_SUSP AC = Ligado (desktop sem bateria).", snap.power.active_name)],
            fixes,
            guide: None,
        });
    }

    let has_dedicated_gpu = snap.video.nvml.is_some() || snap.pcie_devices.iter().any(|p| p.is_gpu);
    if !covered_pcie_gpu && !snap.power.has_battery && snap.power.pcie_aspm_ac.is_some_and(|v| v != 0) && has_dedicated_gpu {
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
            title: t("Economia de energia PCIe (ASPM) ativa em desktop"),
            summary: t("Em desktops com GPU dedicada, ASPM pode induzir erros de link PCIe e engasgos ao acordar o barramento."),
            evidence: vec![format!("Plano `{}`: PCIe ASPM AC = {}.", snap.power.active_name, snap.power.pcie_aspm_ac.unwrap_or(0))],
            fixes,
            guide: None,
        });
    }

    // PCIe ASPM ativo especificamente no plano `Prisma Jogo` (mesmo quando outro plano está ativo na varredura)
    if !snap.power.has_battery
        && has_dedicated_gpu
        && !snap.power.prisma_game_guid.is_empty()
        && !snap.power.prisma_game_guid.eq_ignore_ascii_case(&snap.power.active_guid)
        && snap.power.prisma_game_aspm_ac.is_some_and(|v| v != 0)
    {
        out.push(Diagnosis {
            id: "pwr-pcie-aspm-prisma-game".into(),
            code: "PWR_ASPM_GAME".into(),
            domain: Domain::Energia,
            severity: Severity::Medio,
            confidence: Confidence::Comprovado,
            title: t("Economia PCIe (ASPM) ligada no plano `Prisma Jogo`"),
            summary: t("Ao abrir jogos com o plano Prisma Jogo, o ASPM ativo pode causar microstutter de link PCIe em desktops."),
            evidence: vec![format!("Plano `Prisma Jogo`: PCIe ASPM AC = {} (recomendado: 0 / Desligado).", snap.power.prisma_game_aspm_ac.unwrap_or(0))],
            fixes: vec![AutoFix {
                id: "pcie-aspm-off-prisma-game".into(),
                title: t("Desligar PCIe ASPM no plano `Prisma Jogo`"),
                what_changes: t("Define Gerenciamento de Energia do Estado de Link PCIe = Desligado (0) no plano `Prisma Jogo`."),
                tier: RiskTier::S1,
                needs_admin: false,
                needs_reboot: false,
                reversible: true,
                risk_warning: t("Sem risco: vale apenas durante jogos quando o plano Prisma Jogo estiver ativo; reversível no Diário."),
                op: FixOp::PowerPlanAc {
                    scheme: snap.power.prisma_game_guid.clone(),
                    sub: guid_str(&collect::SUB_PCIE),
                    setting: guid_str(&collect::SET_PCIE_ASPM),
                    value: 0,
                    label: "Prisma Jogo: PCIe ASPM = Desligado".into(),
                },
            }],
            guide: None,
        });
    }

    let is_rest_plan = crate::i18n::every(crate::sys::power::NAME_REST)
        .any(|n| snap.power.active_name.eq_ignore_ascii_case(n))
        || {
            let low = snap.power.active_name.to_ascii_lowercase();
            low.contains("repouso") || low.contains("rest")
        };
    if snap.power.proc_throttle_min_ac == Some(100) && is_rest_plan {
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
            title: t("Estado mínimo da CPU em 100% em plano de repouso"),
            summary: t("Mantém clocks e tensão altos mesmo com o PC parado, aumentando calor e ruído das ventoinhas."),
            evidence: vec![format!("Plano `{}`: PROCTHROTTLEMIN AC = 100%.", snap.power.active_name)],
            fixes,
            guide: None,
        });
    }

    if !snap.power.power_requests.is_empty() {
        out.push(Diagnosis {
            id: "pwr-requests-active".into(),
            code: "PWR_REQUESTS".into(),
            domain: Domain::Energia,
            severity: Severity::Dica,
            confidence: Confidence::Comprovado,
            title: t1("{} processo(s)/driver(s) impedindo o PC de entrar em suspensão", snap.power.power_requests.len()),
            summary: t("O comando `powercfg /requests` detectou bloqueios ativos impedindo a tela ou o sistema de descansar."),
            evidence: snap.power.power_requests.clone(),
            fixes: Vec::new(),
            guide: Some(StepGuide {
                title: t("Revisar energia e repouso no Prisma"),
                risk_banner: t("Somente leitura: feche o aplicativo listado ou ajuste o plano de energia."),
                prechecks: Vec::new(),
                steps: vec![GuideStep {
                    text: t("Abra a aba Energia do Prisma para conferir planos ativos e opções de suspensão."),
                    copy_block: None,
                    shortcut: Some((t("Abrir Energia no Prisma"), Shortcut::Energy)),
                }],
            }),
        });
    }

    if snap.windows.clear_pagefile_at_shutdown == Some(1) {
        out.push(Diagnosis {
            id: "win-clear-pf".into(),
            code: "WIN_CLEAR_PF".into(),
            domain: Domain::Energia,
            severity: Severity::Alto,
            confidence: Confidence::Comprovado,
            title: t("`ClearPageFileAtShutdown` ligado (atrasa desligamento e desgasta SSD)"),
            summary: t("O Windows está zerando gigabytes inteiros do pagefile a cada desligamento."),
            evidence: vec!["Memory Management\\ClearPageFileAtShutdown = 1.".into()],
            fixes: vec![AutoFix {
                id: "clear-pf-zero".into(),
                title: t("Desligar ClearPageFileAtShutdown (= 0)"),
                what_changes: t("Grava ClearPageFileAtShutdown = 0 (padrão do Windows)."),
                tier: RiskTier::S2,
                needs_admin: true,
                needs_reboot: false,
                reversible: true,
                risk_warning: t("Comportamento padrão do Windows; apenas máquinas com exigência de conformidade forense mantêm zeragem no desligamento."),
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
            title: t1("`WaitToKillServiceTimeout` alto ({} ms)", snap.windows.wait_to_kill_service_ms.unwrap()),
            summary: t("Serviços que travam no encerramento seguram o desligamento por mais tempo do que o normal."),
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
            title: t1("Inicialização Rápida ligada com {} dias de uptime e falhas de driver", snap.memory.uptime_hours / 24),
            summary: t("Desligar o Windows com Fast Startup hiberna o kernel em vez de zerá-lo, preservando estados corrompidos de drivers."),
            evidence: vec![format!("HiberbootEnabled = 1 · Uptime do kernel: {} horas.", snap.memory.uptime_hours)],
            fixes: vec![AutoFix {
                id: "disable-fast-startup".into(),
                title: t("Desligar Inicialização Rápida (HiberbootEnabled = 0)"),
                what_changes: t("Define `Power\\HiberbootEnabled = 0` para que Desligar faça boot limpo do kernel."),
                tier: RiskTier::S2,
                needs_admin: true,
                needs_reboot: true,
                reversible: true,
                risk_warning: t("Pede reinício. O boot após Desligar pode levar alguns segundos a mais, mas evita carregar estado corrompido de drivers."),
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
            title: t("Serviço TrustedInstaller alterado"),
            summary: t("O caminho do TrustedInstaller foi modificado, o que quebra Windows Update e reparos do sistema."),
            evidence: vec!["Services\\TrustedInstaller\\ImagePath não aponta para TrustedInstaller.exe.".into()],
            fixes: vec![AutoFix {
                id: "run-dism-sfc".into(),
                title: t("Abrir reparo do Windows (DISM + SFC)"),
                what_changes: t("Abre a ferramenta Reparar o Windows (DISM + SFC) na página Ferramentas e inicia automaticamente se já estiver como Administrador."),
                tier: RiskTier::S3,
                needs_admin: true,
                needs_reboot: false,
                reversible: false,
                risk_warning: t("Leva de 10 a 30 minutos e usa o disco do sistema. Confirme que o disco do Windows está saudável antes."),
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
            title: t("Reinício pendente do Windows"),
            summary: t("Há atualizações aguardando reinício — reinicie antes de aplicar ajustes ou avaliar reparos."),
            evidence: vec![t("Chave RebootPending / RebootRequired ativa no registro.")],
            fixes: Vec::new(),
            guide: None,
        });
    }

    // Windows Dynamic Lighting (causa conhecida de stutter rítmico a cada ~1 s no Windows 11 24H2/25H2)
    if snap.windows.dynamic_lighting_enabled == Some(1) {
        let is_24h2_plus = snap.windows.build >= 26100;
        out.push(Diagnosis {
            id: "win-dynamic-lighting".into(),
            code: "WIN_DYN_LIGHTING".into(),
            domain: Domain::Energia,
            severity: if is_24h2_plus { Severity::Medio } else { Severity::Dica },
            confidence: Confidence::Forte,
            title: t("Iluminação Dinâmica do Windows ativa"),
            summary: t("No Windows 11 24H2/25H2, a Iluminação Dinâmica (RGB nativo) é causa conhecida de engasgos rítmicos a cada ~1 segundo em jogos, mesmo sem controle RGB configurado."),
            evidence: vec![format!(
                "HKCU\\Software\\Microsoft\\Lighting\\AmbientLightingEnabled = 1 (build {}).",
                snap.windows.build
            )],
            fixes: vec![AutoFix {
                id: "disable-dynamic-lighting".into(),
                title: t("Desligar Iluminação Dinâmica do Windows"),
                what_changes: t("Grava `HKCU\\Software\\Microsoft\\Lighting\\AmbientLightingEnabled = 0` (sem Admin, reversível no Diário)."),
                tier: RiskTier::S1,
                needs_admin: false,
                needs_reboot: false,
                reversible: true,
                risk_warning: t("Desativa apenas o controle nativo de LEDs RGB pelo Windows; periféricos continuam funcionando normalmente."),
                op: FixOp::SetDynamicLighting { enable: false },
            }],
            guide: None,
        });
    }

    // HPET forçado via BCD (`useplatformclock true`) — degrada TSC e framepacing
    if snap.windows.use_platform_clock {
        let mut ev = vec!["SystemStartOptions contém `USEPLATFORMCLOCK` ativo.".to_string()];
        if snap.windows.qpf_hz > 0 {
            ev.push(format!("QueryPerformanceFrequency atual: {:.3} MHz (padrão TSC Win10/11: 10.000 MHz).", snap.windows.qpf_hz as f64 / 1_000_000.0));
        }
        out.push(Diagnosis {
            id: "win-useplatformclock".into(),
            code: "WIN_HPET".into(),
            domain: Domain::Energia,
            severity: Severity::Alto,
            confidence: Confidence::Comprovado,
            title: t("HPET forçado no boot (`useplatformclock`) — piora framepacing"),
            summary: t("Forçar `useplatformclock` substitui o relógio TSC invariante por um temporizador bem mais lento, gerando overhead em cada leitura de tempo e piorando o ritmo de quadros."),
            evidence: ev,
            fixes: vec![AutoFix {
                id: "remove-useplatformclock".into(),
                title: t("Remover `useplatformclock` do boot (restaurar TSC padrão)"),
                what_changes: t("Executa `bcdedit /deletevalue useplatformclock` para voltar ao temporizador padrão do Windows."),
                tier: RiskTier::S2,
                needs_admin: true,
                needs_reboot: true,
                reversible: true,
                risk_warning: t("Pede reinício. Restaura o padrão oficial do Windows (TSC invariante); reversível no Diário."),
                op: FixOp::RemoveUsePlatformClock,
            }],
            guide: None,
        });
    }

    // Tweaks externos ou políticas fora do padrão que explicam sintomas sutis (informativo Dica)
    let prio_non_default = snap.windows.win32_priority_separation.filter(|&v| !matches!(v, 2 | 38));
    if snap.windows.telemetry_zero_on_pro || snap.windows.deprovisioned_apps >= 5 || prio_non_default.is_some() {
        let mut ev = Vec::new();
        if let Some(v) = prio_non_default {
            ev.push(format!("Win32PrioritySeparation = 0x{v:X} ({v}) — fora do padrão do Windows (2 ou 38)."));
        }
        if snap.windows.telemetry_zero_on_pro {
            ev.push(t("Política AllowTelemetry = 0 em edição Windows Pro/Home (pode gerar avisos/bloqueios em recursos de diagnóstico)."));
        }
        if snap.windows.deprovisioned_apps >= 5 {
            ev.push(t1("{} pacotes em Appx\\Deprovisioned (indício de debloater externo prévio).", snap.windows.deprovisioned_apps));
        }
        out.push(Diagnosis {
            id: "win-external-tweaks".into(),
            code: "WIN_CFG".into(),
            domain: Domain::Energia,
            severity: Severity::Dica,
            confidence: Confidence::Indicativo,
            title: t("Ajustes manuais / políticas fora do padrão detectados no Windows"),
            summary: t("Informativo: chaves modificadas por scripts externos podem alterar o escalonador de CPU ou recursos da Loja/Windows Update."),
            evidence: ev,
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

    #[test]
    fn disk_smart_failing_and_low_life_trigger_correctly() {
        let mut s = base_healthy_snap();
        s.storage.disks.push(DiskSnap {
            number: 1,
            model: "OldSSD 512G".into(),
            serial: "SSD-FAIL".into(),
            bus: "SATA".into(),
            ssd: true,
            size_bytes: 512 << 30,
            smart_read: true,
            smart_failing: true,
            ..Default::default()
        });
        s.storage.disks.push(DiskSnap {
            number: 2,
            model: "WornNVMe 1TB".into(),
            serial: "NV-WORN".into(),
            bus: "NVMe".into(),
            ssd: true,
            size_bytes: 1000 << 30,
            smart_read: true,
            smart_life_pct: Some(8),
            ..Default::default()
        });
        let rep = evaluate_snapshot(s);
        assert!(rep.diagnoses.iter().any(|d| d.code == "DISK_FAIL" && d.severity == Severity::Critico && d.title.contains("OldSSD")));
        assert!(rep.diagnoses.iter().any(|d| d.code == "DISK_WARN" && d.severity == Severity::Alto && d.title.contains("WornNVMe")));
    }

    #[test]
    fn pcie_replay_at_full_width_is_alto_not_critico() {
        let mut s = base_healthy_snap();
        s.video.nvml = Some(NvmlDiag {
            name: "RTX 4080".into(),
            curr_pcie_gen: 4,
            max_pcie_gen: 4,
            curr_pcie_width: 16,
            max_pcie_width: 16,
            pcie_replay: Some(5),
            ..Default::default()
        });
        let rep = evaluate_snapshot(s);
        let d = rep.diagnoses.iter().find(|d| d.code == "HW_PCIE").expect("HW_PCIE missing");
        assert_eq!(d.severity, Severity::Alto);
    }

    #[test]
    fn nvme_degraded_width_and_amd_rebar_fire() {
        let mut s = base_healthy_snap();
        s.video.dxgi_vram_bytes = 16 << 30;
        s.pcie_devices.push(pci::PcieDeviceInfo {
            instance_id: "PCI\\VEN_1002&DEV_744C".into(),
            name: "AMD Radeon RX 7900 XT".into(),
            is_gpu: true,
            current_width: 16,
            max_width: 16,
            max_bar_bytes: 256 << 20,
            ..Default::default()
        });
        s.pcie_devices.push(pci::PcieDeviceInfo {
            instance_id: "PCI\\VEN_144D&DEV_A80A".into(),
            name: "Samsung 980 PRO".into(),
            is_nvme: true,
            current_width: 2,
            max_width: 4,
            current_speed: 4,
            max_speed: 4,
            ..Default::default()
        });
        let rep = evaluate_snapshot(s);
        assert!(rep.diagnoses.iter().any(|d| d.code == "HW_REBAR"));
        assert!(rep.diagnoses.iter().any(|d| d.code == "HW_PCIE_DEV" && d.severity == Severity::Alto));
    }

    #[test]
    fn mem_gdi_not_masked_by_earlier_handle_leak() {
        let mut s = base_healthy_snap();
        s.memory.top_leaks = vec![
            ProcLeakSnap { pid: 100, name: "browser.exe".into(), handles: 18_000, gdi: 400, ram_mb: 1200, ..Default::default() },
            ProcLeakSnap { pid: 200, name: "broken_ui.exe".into(), handles: 900, gdi: 7_500, ram_mb: 300, ..Default::default() },
        ];
        let rep = evaluate_snapshot(s);
        assert!(rep.diagnoses.iter().any(|d| d.code == "MEM_HANDLES"));
        assert!(rep.diagnoses.iter().any(|d| d.code == "MEM_GDI" && d.severity == Severity::Critico));
    }

    #[test]
    fn ram_mixed_speeds_fires_with_single_channel() {
        let mut s = base_healthy_snap();
        s.smbios.modules = vec![
            smbios::RamModule { device_locator: "DIMM_A1".into(), bank_locator: "BANK 0".into(), size_mb: 8192, rated_speed_mhz: 3200, configured_speed_mhz: 2666, memory_type: "DDR4".into(), ..Default::default() },
            smbios::RamModule { device_locator: "DIMM_A2".into(), bank_locator: "BANK 0".into(), size_mb: 8192, rated_speed_mhz: 2666, configured_speed_mhz: 2666, memory_type: "DDR4".into(), ..Default::default() },
        ];
        let rep = evaluate_snapshot(s);
        assert!(rep.diagnoses.iter().any(|d| d.code == "HW_RAM_CH"));
        assert!(rep.diagnoses.iter().any(|d| d.code == "HW_RAM_MIX"));
    }

    #[test]
    fn rest_plan_english_and_non_nvml_aspm_and_hklm_vulkan_s2() {
        let mut s = base_healthy_snap();
        s.power.active_guid = "381b4222-f694-41f0-9685-ff5bb260df2e".into();
        s.power.active_name = "Prisma Rest".into();
        s.power.proc_throttle_min_ac = Some(100);
        s.power.pcie_aspm_ac = Some(2);
        s.pcie_devices.push(pci::PcieDeviceInfo {
            instance_id: "PCI\\VEN_1002&DEV_744C".into(),
            name: "AMD Radeon RX 7800 XT".into(),
            is_gpu: true,
            current_width: 16,
            max_width: 16,
            ..Default::default()
        });
        s.video.vulkan_layers.push(VulkanLayerSnap {
            hive: "HKLM".into(),
            key: "SOFTWARE\\Khronos\\Vulkan\\ImplicitLayers".into(),
            path: "C:\\Program Files\\OldTool\\layer.json".into(),
            exists: false,
            disabled: false,
            is_heavy_profiler: false,
        });
        let rep = evaluate_snapshot(s);
        assert!(rep.diagnoses.iter().any(|d| d.code == "PWR_CPU_MIN"));
        assert!(rep.diagnoses.iter().any(|d| d.code == "PWR_ASPM"));
        let vk = rep.diagnoses.iter().find(|d| d.code == "VID_VK_ORPHAN").expect("VID_VK_ORPHAN missing");
        assert!(vk.fixes.iter().any(|f| f.tier == RiskTier::S2 && f.needs_admin));
    }

    #[test]
    fn phase2_rules_detect_shader_cache_vrr_lighting_hpet_and_game_aspm() {
        let mut s = base_healthy_snap();
        s.video.nv_drs_read = true;
        s.video.nv_shader_cache_on = Some(1);
        s.video.nv_shader_cache_size = Some(0x1000); // 4 GB default
        s.video.nv_shader_cache_size_mine = false;
        s.video.nv_display_subkey = "0000".into();
        s.video.nv_vrr_frame_split = None;
        s.video.displays.push(DisplayRefreshSnap { device: "\\\\.\\DISPLAY1".into(), width: 3840, height: 2160, current_hz: 120, max_hz: 120 });
        s.storage.caches.nv_dx_bytes = 2_500 << 20;
        s.storage.caches.nv_dx_files = 420;
        s.windows.dynamic_lighting_enabled = Some(1);
        s.windows.use_platform_clock = true;
        s.windows.qpf_hz = 14_318_180;
        s.power.active_guid = "aaaa".into();
        s.power.prisma_game_guid = "bbbb".into();
        s.power.prisma_game_aspm_ac = Some(2);
        s.video.nvml = Some(NvmlDiag { name: "RTX 4070 SUPER".into(), curr_pcie_width: 16, max_pcie_width: 16, ..Default::default() });

        let rep = evaluate_snapshot(s);
        assert!(rep.diagnoses.iter().any(|d| d.code == "VID_SHADER_CAP" && d.severity == Severity::Dica));
        assert!(rep.diagnoses.iter().any(|d| d.code == "VID_SHADER_HEALTH"));
        assert!(rep.diagnoses.iter().any(|d| d.code == "VID_VRR_LFC"));
        assert!(rep.diagnoses.iter().any(|d| d.code == "WIN_DYN_LIGHTING" && d.severity == Severity::Medio));
        assert!(rep.diagnoses.iter().any(|d| d.code == "WIN_HPET" && d.severity == Severity::Alto));
        assert!(rep.diagnoses.iter().any(|d| d.code == "PWR_ASPM_GAME" && d.severity == Severity::Medio));

        // Cache desligado sobe para Alto; vrrFrameSplitBehavior = 0x80010055 suprime VID_VRR_LFC.
        let mut s2 = base_healthy_snap();
        s2.video.nv_drs_read = true;
        s2.video.nv_shader_cache_on = Some(0);
        s2.video.nv_display_subkey = "0000".into();
        s2.video.nv_vrr_frame_split = Some(crate::sys::shadercache::VRR_SPLIT_LOWEST_LFC);
        s2.video.displays.push(DisplayRefreshSnap { device: "\\\\.\\DISPLAY1".into(), width: 2560, height: 1440, current_hz: 144, max_hz: 144 });
        let rep2 = evaluate_snapshot(s2);
        assert!(rep2.diagnoses.iter().any(|d| d.code == "VID_SHADER_CAP" && d.severity == Severity::Alto));
        assert!(!rep2.diagnoses.iter().any(|d| d.code == "VID_VRR_LFC"));
    }

    #[test]
    fn healthy_nvme_with_event129_ntfs55_and_classpnp_is_not_condemned_as_disk_fail() {
        let mut s = base_healthy_snap();
        s.storage.disks[0] = DiskSnap {
            number: 0,
            model: "SM2P41D8Q-512GC1".into(),
            serial: "KP40291N1SNE".into(),
            bus: "NVMe".into(),
            ssd: true,
            size_bytes: 512 << 30,
            is_windows_disk: true,
            volumes: vec![DiskVolumeSnap {
                letter: 'C',
                label: "Windows".into(),
                fs: "NTFS".into(),
                total_bytes: 476 << 30,
                free_bytes: 180 << 30,
                dirty: Some(false),
            }],
            smart_read: true,
            smart_failing: false,
            smart_warn: false,
            smart_predictive_fail: false,
            smart_critical_warning: 0,
            smart_life_pct: Some(98),
            smart_spare_pct: Some(100),
            smart_spare_min_pct: Some(10),
            smart_temp: Some(46),
            smart_hours: Some(1971),
            smart_unsafe_shutdowns: 9,
            smart_error_log_entries: 0,
            smart_media_errors: 0,
            controller_reset_129_30d: 4,
            ntfs_55_30d: 2,
            classpnp_errors_30d: 6,
            classpnp_media_errors_30d: 0,
            ..Default::default()
        };

        let rep = evaluate_snapshot(s);
        assert!(!rep.diagnoses.iter().any(|d| d.code == "DISK_FAIL"), "healthy 98% NVMe must not emit DISK_FAIL: {:?}", rep.diagnoses.iter().map(|d| &d.code).collect::<Vec<_>>());
        assert!(!rep.diagnoses.iter().any(|d| d.code == "DISK_WARN"), "healthy 98% NVMe must not emit DISK_WARN");
        assert!(
            !rep.diagnoses.iter().any(|d| d.guide.as_ref().is_some_and(|g| g.steps.iter().any(|st| st.text.contains("NÃO rode")))),
            "healthy 98% NVMe must not attach failing_disk_guide"
        );
        assert!(rep.diagnoses.iter().any(|d| d.code == "DISK_BUS_RESET" && d.severity == Severity::Medio));
        assert!(rep.diagnoses.iter().any(|d| d.code == "DISK_FS_ERR" && d.severity == Severity::Medio));
    }

    #[test]
    fn healthy_nvme_with_disk7_reports_io_conflict_not_confirmed_fail() {
        let mut s = base_healthy_snap();
        s.storage.disks[0].model = "SM2P41D8Q-512GC1".into();
        s.storage.disks[0].smart_read = true;
        s.storage.disks[0].smart_life_pct = Some(98);
        s.storage.disks[0].smart_spare_pct = Some(100);
        s.storage.disks[0].smart_spare_min_pct = Some(10);
        s.storage.disks[0].smart_critical_warning = 0;
        s.storage.disks[0].smart_media_errors = 0;
        s.storage.disks[0].smart_error_log_entries = 0;
        s.storage.disks[0].disk_err_7_30d = 3;

        let rep = evaluate_snapshot(s);
        assert!(!rep.diagnoses.iter().any(|d| d.code == "DISK_FAIL"), "healthy SMART without media/CRC proof should emit DISK_IO_CONFLICT");
        assert!(rep.diagnoses.iter().any(|d| d.code == "DISK_IO_CONFLICT"));
    }

    #[test]
    fn healthy_nvme_with_disk7_and_bus_resets_does_not_trigger_disk_fail() {
        let mut s = base_healthy_snap();
        s.storage.disks[0].model = "SM2P41D8Q-512GC1".into();
        s.storage.disks[0].smart_read = true;
        s.storage.disks[0].smart_life_pct = Some(98);
        s.storage.disks[0].smart_spare_pct = Some(100);
        s.storage.disks[0].smart_spare_min_pct = Some(10);
        s.storage.disks[0].smart_critical_warning = 0;
        s.storage.disks[0].smart_media_errors = 0;
        s.storage.disks[0].smart_error_log_entries = 0;
        s.storage.disks[0].disk_err_7_30d = 1;
        s.storage.disks[0].controller_reset_129_30d = 3;

        let rep = evaluate_snapshot(s);
        assert!(!rep.diagnoses.iter().any(|d| d.code == "DISK_FAIL"));
        assert!(rep.diagnoses.iter().any(|d| d.code == "DISK_IO_CONFLICT"));
        assert!(rep.diagnoses.iter().any(|d| d.code == "DISK_BUS_RESET"));
    }

    #[test]
    fn c1_flush_stall_on_healthy_nvme_does_not_recommend_disk_replacement() {
        let mut s = base_healthy_snap();
        s.storage.disks[0] = DiskSnap {
            number: 0,
            model: "SM2P41D8Q-512GC1".into(),
            serial: "KP40291N1SNE".into(),
            bus: "NVMe".into(),
            ssd: true,
            size_bytes: 512 << 30,
            is_windows_disk: true,
            volumes: vec![DiskVolumeSnap {
                letter: 'C',
                label: "Windows".into(),
                fs: "NTFS".into(),
                total_bytes: 476 << 30,
                free_bytes: 180 << 30,
                dirty: Some(false),
            }],
            smart_read: true,
            smart_life_pct: Some(98),
            smart_spare_pct: Some(100),
            smart_spare_min_pct: Some(10),
            smart_critical_warning: 0,
            smart_media_errors: 0,
            smart_error_log_entries: 0,
            smart_temp: Some(46),
            controller_reset_129_30d: 4,
            ..Default::default()
        };
        s.timeline.cycles.push(timeline::CycleTimeline {
            started_at: "2026-12-10T22:00:00".into(),
            phase2_kernel_ms: Some(180_000),
            total_shutdown_ms: Some(181_000),
            flush_culprit: Some(timeline::NtfsStall {
                volume: "C:".into(),
                device_model: "SM2P41D8Q-512GC1".into(),
                io_type: "Volume flush".into(),
                latency_ms: 180_000,
                ..Default::default()
            }),
            attribution: "Flush demorado em C:".into(),
            ..Default::default()
        });

        let rep = evaluate_snapshot(s);
        let c1 = rep.diagnoses.iter().find(|d| d.code == "C1").expect("C1 should still fire for volume flush stall");
        assert_eq!(c1.severity, Severity::Alto);
        assert!(c1.guide.is_none());
        assert!(!c1.fixes.iter().any(|f| matches!(f.op, FixOp::OfflineFailingDisk { .. })));
    }

    #[test]
    fn c6_through_c12_causal_correlations_and_expanded_bugchecks_work() {
        // BugCheck table coverage (> 45 codes)
        assert_eq!(decode_bugcheck(0x133).0, "DPC_WATCHDOG_VIOLATION");
        assert_eq!(decode_bugcheck(0x109).0, "CRITICAL_STRUCTURE_CORRUPTION");
        assert_eq!(decode_bugcheck(0x13A).0, "KERNEL_MODE_HEAP_CORRUPTION");
        assert_eq!(decode_bugcheck(0x144).0, "BUGCODE_USB3_DRIVER");
        assert_eq!(decode_bugcheck(0x7B).0, "INACCESSIBLE_BOOT_DEVICE");

        // C6: Gaming frame-pacing & stutter
        let mut s6 = base_healthy_snap();
        s6.cpu.dpc_pct = 4.2;
        s6.windows.use_platform_clock = true;
        s6.security.hvci_running = true;
        let r6 = evaluate_snapshot(s6);
        assert!(r6.diagnoses.iter().any(|d| d.code == "C6" && d.severity == Severity::Alto));

        // C7: Audio crackling / dropouts / lip-sync
        let mut s7 = base_healthy_snap();
        s7.audio = AudioSnap {
            max_apo_chain_depth: 5,
            apo_endpoints_heavy: vec!["HDMI AVR (5 APOs)".into()],
            disable_protected_audio_dg: true,
            spatial_bitstream_active: Some("Dolby Atmos for Home Theater".into()),
            audiosrv_restarts_30d: 2,
            xhci_resets_30d: 3,
        };
        let r7 = evaluate_snapshot(s7);
        assert!(r7.diagnoses.iter().any(|d| d.code == "C7" && d.severity == Severity::Alto));

        // C8: Network micro-drops + NIC EEE
        let mut s8 = base_healthy_snap();
        s8.network = NetworkSnap { ndis_resets_30d: 4, wlan_disconnects_30d: 5, dns_timeouts_30d: 8, details: vec![] };
        s8.drivers.nic_power_saving.push(NicPowerSnap {
            name: "Realtek PCIe 2.5GbE".into(),
            reg_subkey: "0001".into(),
            active_flags: vec![("EEE".into(), "1".into())],
        });
        let r8 = evaluate_snapshot(s8);
        let c8 = r8.diagnoses.iter().find(|d| d.code == "C8").expect("C8 missing");
        assert!(c8.fixes.iter().any(|f| matches!(f.op, FixOp::DisableNicPowerSaving { .. })));

        // C9: Cross-component thermal saturation (GPU + M.2 NVMe under GPU exhaust)
        let mut s9 = base_healthy_snap();
        s9.video.nvml = Some(NvmlDiag { name: "RTX 4080".into(), temp: 86, reasons: 0x20, curr_pcie_width: 16, max_pcie_width: 16, ..Default::default() });
        s9.storage.disks[0].smart_temp = Some(72);
        let r9 = evaluate_snapshot(s9);
        assert!(r9.diagnoses.iter().any(|d| d.code == "C9" && d.severity == Severity::Alto));

        // C10: Silent system/filesystem integrity degradation
        let mut s10 = base_healthy_snap();
        s10.crashes.whea_count_30d = 2;
        s10.storage.disks[0].ntfs_55_30d = 2;
        s10.storage.volsnap_errors_30d = 3;
        s10.windows.cbs_failures_30d = 1;
        let r10 = evaluate_snapshot(s10);
        assert!(r10.diagnoses.iter().any(|d| d.code == "C10" && d.severity == Severity::Critico));

        // C11: Overlay + Vulkan layer + kernel hook collision
        let mut s11 = base_healthy_snap();
        s11.video.active_overlays = vec!["RTSS (RivaTuner)".into(), "Discord Overlay".into(), "Overwolf".into()];
        s11.video.vulkan_layers.push(VulkanLayerSnap {
            hive: "HKLM".into(),
            key: "SOFTWARE\\Khronos\\Vulkan\\ImplicitLayers".into(),
            path: "C:\\Tools\\RenderDoc\\renderdoc.json".into(),
            exists: true,
            disabled: false,
            is_heavy_profiler: true,
        });
        let r11 = evaluate_snapshot(s11);
        assert!(r11.diagnoses.iter().any(|d| d.code == "C11" && d.severity == Severity::Alto));

        // C12: Battery wear + Modern Standby S0ix drain
        let mut s12 = base_healthy_snap();
        s12.power.has_battery = true;
        s12.power.battery_wear_pct = Some(34);
        s12.power.modern_standby_s0ix = true;
        s12.power.sleep_drain_events_30d = 6;
        let r12 = evaluate_snapshot(s12);
        assert!(r12.diagnoses.iter().any(|d| d.code == "C12"));
    }
}

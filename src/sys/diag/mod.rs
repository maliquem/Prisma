//! Motor determinístico de diagnóstico do sistema (100% local, zero IA).
//!
//! 4 camadas:
//! 1. `collect` / `pci` / `smbios` / `pool` / `timeline`: coleta somente leitura em paralelo -> `SystemSnapshot`
//! 2. `rules`: funções puras `SystemSnapshot -> Vec<Diagnosis>` com correlações cruzadas C1–C5
//! 3. `guides` / `fixes`: guias passo a passo com pré-checagens reais + propostas tipadas S1/S2/S3
//! 4. `fixes` / `baseline`: execução segura (`--diag-apply` com allowlist), diário reversível e Sintoma ao Vivo

pub mod ai;
pub mod baseline;
pub mod collect;
pub mod fixes;
pub mod guides;
pub mod history;
pub mod minidump;
pub mod pci;
pub mod pool;
pub mod probes;
pub mod rules;
pub mod sentinel;
pub mod smbios;
pub mod timeline;

use serde::{Deserialize, Serialize};

use crate::sys::nvml::NvmlDiag;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default, Serialize, Deserialize)]
pub enum Severity {
    Critico,
    Alto,
    Medio,
    Dica,
    #[default]
    Ok,
}

impl Severity {
    pub fn label(self) -> &'static str {
        match self {
            Severity::Critico => "Crítico",
            Severity::Alto => "Alto",
            Severity::Medio => "Médio",
            Severity::Dica => "Dica",
            Severity::Ok => "OK",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default, Serialize, Deserialize)]
pub enum Confidence {
    #[default]
    Comprovado,
    Forte,
    Indicativo,
}

impl Confidence {
    pub fn label(self) -> &'static str {
        match self {
            Confidence::Comprovado => "Comprovado",
            Confidence::Forte => "Forte",
            Confidence::Indicativo => "Indicativo",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum Domain {
    #[default]
    Hardware,
    Discos,
    Boot,
    Memoria,
    Video,
    Drivers,
    Energia,
    AoVivo,
}

impl Domain {
    pub fn label(self) -> &'static str {
        match self {
            Domain::Hardware => "Hardware e PCIe",
            Domain::Discos => "Discos e armazenamento",
            Domain::Boot => "Boot e desligamento",
            Domain::Memoria => "Memória e kernel pool",
            Domain::Video => "Vídeo e GPU",
            Domain::Drivers => "Drivers e dispositivos",
            Domain::Energia => "Energia e Windows",
            Domain::AoVivo => "Sintoma ao vivo",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum RiskTier {
    /// Seguro: 1 clique, sem Admin, reversível na hora.
    S1,
    /// Moderado: confirmação + UAC em batch único, reversível no diário.
    S2,
    /// Alto impacto: confirmação dupla (ciência explícita) + pré-checagens rígidas + UAC.
    S3,
}

impl RiskTier {
    pub fn label(self) -> &'static str {
        match self {
            RiskTier::S1 => "S1 · Seguro",
            RiskTier::S2 => "S2 · Admin",
            RiskTier::S3 => "S3 · Alto impacto",
        }
    }
}

/// Alvos de limpeza segura permitidos (allowlist fechada; nunca toca em pastas pessoais/dev).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum SafeCacheTarget {
    UserTempOrphans,
    PipCache,
    NpmCache,
    D3dsCache,
    NvidiaDxCache,
    NvidiaGlCache,
    NvidiaLegacyCache,
}

/// Operações de melhoria estritamente tipadas (allowlist). Nunca executa strings/scripts arbitrários.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum FixOp {
    // --- S1 (sem Admin) ---
    PowerPlanAc {
        scheme: String,
        sub: String,
        setting: String,
        value: u32,
        label: String,
    },
    NvidiaGlobalDefaultPstate,
    SetNvidiaShaderCache {
        enable: bool,
        size: Option<u32>,
    },
    SetDynamicLighting {
        enable: bool,
    },
    CleanSafeCaches {
        targets: Vec<SafeCacheTarget>,
    },
    CleanMissingVulkanLayer {
        hive: String,
        key: String,
        value_name: String,
    },

    // --- S2 (Admin via --diag-apply, reversível no diário) ---
    MovePagefile {
        target_drive: char,
    },
    CleanNvidiaOtaArtifacts,
    DisableLoopingService {
        service: String,
    },
    DisableNicPowerSaving {
        reg_subkey: String,
        values: Vec<(String, String)>,
    },
    SetClearPageFileAtShutdownZero,
    EnableTrim,
    ResetDriverVerifier,
    DisableFastStartup,
    ToggleMpo {
        disable: bool,
    },
    ToggleHags {
        enable: bool,
    },
    SetNvidiaVrrFrameSplit {
        reg_subkey: String,
        lowest_mult: bool,
    },
    RemoveUsePlatformClock,

    // --- S3 (Admin, confirmação dupla + pré-checagens rígidas) ---
    OfflineFailingDisk {
        disk_number: u32,
        expected_model: String,
        expected_serial: String,
        expected_size: u64,
        #[serde(default)]
        expected_unique_id: String,
    },
    DisableLegacyDriver {
        service: String,
    },
    RunDismSfc,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoFix {
    pub id: String,
    pub title: String,
    pub what_changes: String,
    pub tier: RiskTier,
    pub needs_admin: bool,
    pub needs_reboot: bool,
    pub reversible: bool,
    pub risk_warning: String,
    pub op: FixOp,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Shortcut {
    Disks,
    ToolsCopy(char),
    ToolsRepair,
    ToolsFirmware,
    ToolsAdvanced,
    ToolsDrivers,
    ToolsMemory,
    Energy,
    DisplaySettings,
    CoreIsolation,
    EventViewer,
    DeviceManager,
    DiskManagement,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuideStep {
    pub text: String,
    pub copy_block: Option<String>,
    pub shortcut: Option<(String, Shortcut)>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepGuide {
    pub title: String,
    pub risk_banner: String,
    /// `(ok, texto)` — pré-checagens reais feitas no PC (ex.: BitLocker, Conta Microsoft).
    pub prechecks: Vec<(bool, String)>,
    pub steps: Vec<GuideStep>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnosis {
    pub id: String,
    pub code: String,
    pub domain: Domain,
    pub severity: Severity,
    pub confidence: Confidence,
    pub title: String,
    pub summary: String,
    pub evidence: Vec<String>,
    pub fixes: Vec<AutoFix>,
    pub guide: Option<StepGuide>,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeverityCounts {
    pub critico: usize,
    pub alto: usize,
    pub medio: usize,
    pub dica: usize,
    pub ok: usize,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct DiagReport {
    pub snapshot: SystemSnapshot,
    pub diagnoses: Vec<Diagnosis>,
    pub counts: SeverityCounts,
}

// ---------- Estruturas do Snapshot serializável ----------

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct CpuReading {
    pub name: String,
    pub usage_pct: f32,
    pub perf_pct: f32,
    pub perf_limit_pct: f32,
    pub perf_limit_flags: u32,
    pub freq_mhz: f32,
    pub dpc_pct: f32,
    pub interrupt_pct: f32,
    pub temp_c: Option<f32>,
    pub timer_resolution_100ns: Option<u32>,
    pub power_throttle_events_35_37: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct SecurityPrecheck {
    /// 1 = BitLocker ativo, 2 = desligado, 0/None = desconhecido.
    pub bitlocker_status: Option<u32>,
    pub microsoft_account: bool,
    pub hvci_running: bool,
    pub hyperv_no_virt_event42: bool,
    pub kernel_boot_124_vbs: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct CrashInfo {
    pub whea_count_30d: u32,
    pub whea_details: Vec<String>,
    pub kernel_power_41_30d: u32,
    pub bugchecks: Vec<BugCheckEvent>,
    pub minidump_count: u32,
    pub watchdog_count: u32,
    #[serde(default)]
    pub minidumps: Vec<minidump::MinidumpInfo>,
    #[serde(default)]
    pub whea_decoded: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct BugCheckEvent {
    pub code: u32,
    pub time: String,
    pub raw: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct DiskVolumeSnap {
    pub letter: char,
    pub label: String,
    pub fs: String,
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub dirty: Option<bool>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct DiskSnap {
    pub number: u32,
    pub model: String,
    pub serial: String,
    #[serde(default)]
    pub unique_id: String,
    pub bus: String,
    pub ssd: bool,
    pub size_bytes: u64,
    pub is_windows_disk: bool,
    pub volumes: Vec<DiskVolumeSnap>,
    pub smart_read: bool,
    pub smart_failing: bool,
    #[serde(default)]
    pub smart_predictive_fail: bool,
    #[serde(default)]
    pub smart_warn: bool,
    #[serde(default)]
    pub smart_critical_warning: u8,
    #[serde(default)]
    pub smart_spare_pct: Option<u32>,
    #[serde(default)]
    pub smart_spare_min_pct: Option<u32>,
    #[serde(default)]
    pub smart_unsafe_shutdowns: u64,
    #[serde(default)]
    pub smart_error_log_entries: u64,
    #[serde(default)]
    pub smart_hours: Option<u64>,
    pub smart_summary: String,
    pub smart_temp: Option<i32>,
    pub smart_pending: u64,
    pub smart_uncorrectable: u64,
    pub smart_reallocated: u64,
    pub smart_media_errors: u64,
    pub smart_life_pct: Option<u32>,
    pub disk_err_7_30d: u32,
    pub disk_err_11_51_153_157: u32,
    pub controller_reset_129_30d: u32,
    pub ntfs_55_30d: u32,
    pub classpnp_errors_30d: u32,
    #[serde(default)]
    pub classpnp_media_errors_30d: u32,
    #[serde(default)]
    pub bus_reset_ambiguous: bool,
    /// Identificador da controladora pai (para correlação C5).
    pub controller_id: String,
    pub controller_name: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct CacheSnap {
    pub user_temp_bytes: u64,
    pub user_temp_orphan_dirs: u32,
    pub pip_bytes: u64,
    pub npm_bytes: u64,
    pub d3ds_bytes: u64,
    pub nvidia_ota_bytes: u64,
    pub win_temp_bytes: u64,
    pub wu_download_bytes: u64,
    pub windows_old_present: bool,
    #[serde(default)]
    pub nv_dx_bytes: u64,
    #[serde(default)]
    pub nv_dx_files: u32,
    #[serde(default)]
    pub nv_dx_newest_s: u64,
    #[serde(default)]
    pub nv_gl_bytes: u64,
    #[serde(default)]
    pub nv_gl_files: u32,
    #[serde(default)]
    pub nv_legacy_bytes: u64,
    #[serde(default)]
    pub steam_shader_bytes: u64,
    #[serde(default)]
    pub steam_shader_files: u32,
}

impl CacheSnap {
    pub fn s1_cleanable_bytes(&self) -> u64 {
        self.user_temp_bytes + self.pip_bytes + self.npm_bytes + self.d3ds_bytes
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct StorageSnap {
    pub disks: Vec<DiskSnap>,
    pub volsnap_errors_30d: u32,
    pub ntfs_147_stalls: Vec<timeline::NtfsStall>,
    pub trim_disabled: bool,
    pub caches: CacheSnap,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct OomEvent {
    pub time: String,
    pub commit_limit_mb: u64,
    pub top_procs: Vec<(String, u64)>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct ProcLeakSnap {
    pub pid: u32,
    pub name: String,
    #[serde(default)]
    pub cpu_pct: f32,
    pub ram_mb: u64,
    pub handles: u32,
    pub gdi: u32,
    pub user_objs: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct MemorySnap {
    pub total_phys_bytes: u64,
    pub avail_phys_bytes: u64,
    pub total_commit_bytes: u64,
    pub avail_commit_bytes: u64,
    pub pool: pool::PoolSnap,
    pub paging_files_raw: Vec<String>,
    pub pagefile_enabled: bool,
    pub pagefile_fixed_c_mb: Option<u64>,
    pub oom_2004_30d: Vec<OomEvent>,
    pub verify_drivers: String,
    pub detected_av: Vec<String>,
    pub av_exclusion_paths: Vec<String>,
    pub top_leaks: Vec<ProcLeakSnap>,
    pub uptime_hours: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct DisplayRefreshSnap {
    pub device: String,
    pub width: u32,
    pub height: u32,
    pub current_hz: u32,
    pub max_hz: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct VulkanLayerSnap {
    pub hive: String,
    pub key: String,
    pub path: String,
    pub exists: bool,
    pub disabled: bool,
    pub is_heavy_profiler: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct VideoSnap {
    pub nvml: Option<NvmlDiag>,
    #[serde(default)]
    pub dxgi_vram_bytes: u64,
    pub nv_global_pstate_pref: Option<u32>,
    pub nvlddmkm_153_30d: u32,
    pub nvlddmkm_153_3d: u32,
    pub nvlddmkm_other_30d: u32,
    pub amd_gpu_errors_30d: u32,
    pub display_tdr_4101_30d: u32,
    pub displays: Vec<DisplayRefreshSnap>,
    pub edid_overrides: Vec<String>,
    pub hags_on: Option<bool>,
    pub mpo_disabled: bool,
    #[serde(default)]
    pub mpo_min_fps_zero: bool,
    #[serde(default)]
    pub unsupported_modes_allowed: Option<u32>,
    #[serde(default)]
    pub dx_user_global_settings: String,
    pub vulkan_layers: Vec<VulkanLayerSnap>,
    pub active_overlays: Vec<String>,
    #[serde(default)]
    pub nv_drs_read: bool,
    #[serde(default)]
    pub nv_shader_cache_on: Option<u32>,
    #[serde(default)]
    pub nv_shader_cache_size: Option<u32>,
    #[serde(default)]
    pub nv_shader_cache_size_mine: bool,
    #[serde(default)]
    pub nv_precompile_shaders: Option<u32>,
    #[serde(default)]
    pub nv_display_subkey: String,
    #[serde(default)]
    pub nv_driver_date: String,
    #[serde(default)]
    pub nv_driver_date_epoch_s: Option<u64>,
    #[serde(default)]
    pub nv_vrr_frame_split: Option<u32>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct LegacyDriverSnap {
    pub service: String,
    pub path: String,
    pub year: u32,
    pub vendor: String,
    pub is_win7_ddk: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct NicPowerSnap {
    pub name: String,
    pub reg_subkey: String,
    pub active_flags: Vec<(String, String)>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct LoopingServiceSnap {
    /// Nome real do serviço no SCM (`lpServiceName`), usado pelo `OpenServiceW`.
    pub name: String,
    /// Nome de exibição do Windows (`lpDisplayName`), mostrado na UI.
    #[serde(default)]
    pub display_name: String,
    pub crash_count_30d: u32,
    pub distinct_boots: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct CrashingAppSnap {
    pub exe: String,
    pub count_7d: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct DriversSnap {
    pub pnp_problems: Vec<pci::PnpProblem>,
    pub pnp_219_timeouts: Vec<String>,
    pub legacy_drivers: Vec<LegacyDriverSnap>,
    pub duplicate_driver_pairs: Vec<(String, String)>,
    pub usbhub3_upper_filters: Vec<String>,
    pub outdated_drivers: Vec<pci::DriverAgeInfo>,
    pub nic_power_saving: Vec<NicPowerSnap>,
    pub usb_bt_failures_30d: u32,
    pub usb_bt_details: Vec<String>,
    pub looping_services: Vec<LoopingServiceSnap>,
    #[serde(default)]
    pub scm_7009_timeouts_30d: u32,
    pub crashing_apps: Vec<CrashingAppSnap>,
    pub winlogon_1002_30d: u32,
    #[serde(default)]
    pub app_4176_30d: u32,
    pub wu_failures_20_30d: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct PowerPlanDiag {
    pub active_guid: String,
    pub active_name: String,
    pub has_battery: bool,
    pub disk_idle_ac_sec: Option<u32>,
    pub usb_selective_suspend_ac: Option<u32>,
    pub pcie_aspm_ac: Option<u32>,
    pub proc_throttle_min_ac: Option<u32>,
    pub proc_throttle_max_ac: Option<u32>,
    /// Saída resumida de `powercfg /requests` (somente quando elevado).
    #[serde(default)]
    pub power_requests: Vec<String>,
    /// Plano `Prisma Jogo` (mesmo quando não está ativo no momento da varredura).
    #[serde(default)]
    pub prisma_game_guid: String,
    #[serde(default)]
    pub prisma_game_aspm_ac: Option<u32>,
    #[serde(default)]
    pub portable_chassis: bool,
    #[serde(default)]
    pub battery_pct: Option<u8>,
    #[serde(default)]
    pub ac_online: Option<bool>,
    #[serde(default)]
    pub battery_wear_pct: Option<u8>,
    #[serde(default)]
    pub modern_standby_s0ix: bool,
    #[serde(default)]
    pub sleep_drain_events_30d: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct AudioSnap {
    #[serde(default)]
    pub max_apo_chain_depth: u32,
    #[serde(default)]
    pub apo_endpoints_heavy: Vec<String>,
    #[serde(default)]
    pub disable_protected_audio_dg: bool,
    #[serde(default)]
    pub spatial_bitstream_active: Option<String>,
    #[serde(default)]
    pub audiosrv_restarts_30d: u32,
    #[serde(default)]
    pub xhci_resets_30d: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct NetworkSnap {
    #[serde(default)]
    pub ndis_resets_30d: u32,
    #[serde(default)]
    pub wlan_disconnects_30d: u32,
    #[serde(default)]
    pub dns_timeouts_30d: u32,
    #[serde(default)]
    pub details: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct WindowsCfgSnap {
    pub build: u32,
    pub display_version: String,
    pub hiberboot_enabled: Option<u32>,
    pub clear_pagefile_at_shutdown: Option<u32>,
    pub wait_to_kill_service_ms: Option<u32>,
    pub win32_priority_separation: Option<u32>,
    pub reboot_pending: bool,
    pub trusted_installer_ok: bool,
    pub telemetry_zero_on_pro: bool,
    pub deprovisioned_apps: u32,
    #[serde(default)]
    pub dynamic_lighting_enabled: Option<u32>,
    #[serde(default)]
    pub use_platform_clock: bool,
    #[serde(default)]
    pub qpf_hz: i64,
    #[serde(default)]
    pub ntfs_130_30d: u32,
    #[serde(default)]
    pub cbs_failures_30d: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct SystemSnapshot {
    pub collected_at_ms: i64,
    pub collect_duration_ms: u64,
    pub elevated: bool,
    pub partial_timeouts: Vec<String>,
    pub pcie_devices: Vec<pci::PcieDeviceInfo>,
    pub smbios: smbios::SmbiosInfo,
    pub cpu: CpuReading,
    pub security: SecurityPrecheck,
    pub crashes: CrashInfo,
    pub storage: StorageSnap,
    pub timeline: timeline::TimelineInfo,
    pub memory: MemorySnap,
    pub video: VideoSnap,
    pub drivers: DriversSnap,
    pub power: PowerPlanDiag,
    pub windows: WindowsCfgSnap,
    #[serde(default)]
    pub audio: AudioSnap,
    #[serde(default)]
    pub network: NetworkSnap,
}

/// Conta quantos diagnósticos existem em cada severidade.
pub fn count_severities(list: &[Diagnosis]) -> SeverityCounts {
    let mut c = SeverityCounts::default();
    for d in list {
        match d.severity {
            Severity::Critico => c.critico += 1,
            Severity::Alto => c.alto += 1,
            Severity::Medio => c.medio += 1,
            Severity::Dica => c.dica += 1,
            Severity::Ok => c.ok += 1,
        }
    }
    c
}

/// Constrói um `DiagReport` puro a partir de um `SystemSnapshot` (útil para testes e replays).
pub fn evaluate_snapshot(snapshot: SystemSnapshot) -> DiagReport {
    let diagnoses = rules::evaluate(&snapshot);
    let counts = count_severities(&diagnoses);
    DiagReport { snapshot, diagnoses, counts }
}

/// Executa a varredura completa do PC reportando progresso ao vivo por domínio.
pub fn scan_with_progress(progress: Option<std::sync::Arc<collect::ScanProgress>>) -> DiagReport {
    let snapshot = collect::collect_all_with_progress(progress);
    let report = evaluate_snapshot(snapshot);
    baseline::save_if_healthy(&report);
    let _ = history::record_report(&report);
    report
}

/// Varredura rápida (~0,6 s) com janela de amostragem reduzida e sem varredura profunda de caches.
#[allow(dead_code)]
pub fn scan_fast() -> DiagReport {
    let snapshot = collect::collect_fast();
    let report = evaluate_snapshot(snapshot);
    baseline::save_if_healthy(&report);
    report
}

/// Executa a varredura completa do PC (padrão sem UAC; usa SMART/Diagnostics-Performance quando elevado).
pub fn scan() -> DiagReport {
    scan_with_progress(None)
}

/// Processa argumentos elevados (`--diag-apply=<json>`, `--diag-ai-apply=<json>` ou `--diag-scan`). Devolve `Some(exit_code)` se consumiu.
pub fn run_arg() -> Option<i32> {
    if let Some(c) = ai::run_arg() {
        return Some(c);
    }
    fixes::run_arg()
}

/// Sanitiza caminhos de usuário (`C:\Users\<nome>\...` → `%USERPROFILE%\...`) para exportação sem dados pessoais.
pub fn sanitize_pii(text: &str) -> String {
    let mut out = text.to_string();
    if let Ok(profile) = std::env::var("USERPROFILE") {
        if !profile.is_empty() {
            let escaped = profile.replace('\\', "\\\\");
            if escaped != profile {
                out = replace_ci(&out, &escaped, "%USERPROFILE%");
            }
            out = replace_ci(&out, &profile, "%USERPROFILE%");
        }
    }
    if let Ok(user) = std::env::var("USERNAME") {
        if user.len() >= 3 {
            let pat_esc = format!("\\\\Users\\\\{user}");
            out = replace_ci(&out, &pat_esc, "\\\\Users\\\\<usuario>");
            let pat = format!("\\Users\\{user}");
            out = replace_ci(&out, &pat, "\\Users\\<usuario>");
        }
    }
    if let Ok(pc) = std::env::var("COMPUTERNAME") {
        if pc.len() >= 3 {
            out = replace_ci(&out, &pc, "<PC>");
        }
    }
    out
}

fn replace_ci(haystack: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() {
        return haystack.to_string();
    }
    let low_h = haystack.to_ascii_lowercase();
    let low_n = needle.to_ascii_lowercase();
    let mut out = String::with_capacity(haystack.len());
    let mut pos = 0;
    while let Some(idx) = low_h[pos..].find(&low_n) {
        out.push_str(&haystack[pos..pos + idx]);
        out.push_str(replacement);
        pos += idx + needle.len();
    }
    out.push_str(&haystack[pos..]);
    out
}

/// Exporta relatório técnico em Markdown limpo, sem dados pessoais.
pub fn export_report(rep: &DiagReport) -> String {
    use crate::i18n::tr;
    let mut s = String::new();
    s.push_str(&format!("# {}\n\n", tr("Relatório de Diagnóstico do Sistema — Prisma")));
    s.push_str(&format!(
        "- {}: {} | {}: {:.1} s\n",
        tr("Modo"),
        if rep.snapshot.elevated { tr("Varredura completa (Admin)") } else { tr("Modo padrão (sem UAC)") },
        tr("Tempo de coleta"),
        rep.snapshot.collect_duration_ms as f64 / 1000.0
    ));
    s.push_str(&format!(
        "- {}: {} {} · {} {} · {} {} · {} {} · {} {}\n",
        tr("Resumo"),
        rep.counts.critico, tr("Crítico"),
        rep.counts.alto, tr("Alto"),
        rep.counts.medio, tr("Médio"),
        rep.counts.dica, tr("Dica"),
        rep.counts.ok, tr("OK")
    ));
    if !rep.snapshot.smbios.board_product.is_empty() {
        s.push_str(&format!(
            "- {}: {} {} | BIOS: {} ({})\n",
            tr("Placa-mãe"),
            rep.snapshot.smbios.board_manufacturer,
            rep.snapshot.smbios.board_product,
            rep.snapshot.smbios.bios_version,
            rep.snapshot.smbios.bios_date
        ));
    }
    if !rep.snapshot.cpu.name.is_empty() {
        s.push_str(&format!("- CPU: {}\n", rep.snapshot.cpu.name));
    }
    if let Some(nv) = &rep.snapshot.video.nvml {
        s.push_str(&format!(
            "- GPU: {} (driver {}) | PCIe {}.0 x{} (max {}.0 x{}) | BAR1 {:.0} MiB\n",
            nv.name,
            nv.driver,
            nv.curr_pcie_gen,
            nv.curr_pcie_width,
            nv.max_pcie_gen,
            nv.max_pcie_width,
            nv.bar1_total as f64 / (1024.0 * 1024.0)
        ));
    }
    if !rep.snapshot.partial_timeouts.is_empty() {
        s.push_str(&format!("- {}: {}\n", tr("Coletores com timeout parcial"), rep.snapshot.partial_timeouts.join(", ")));
    }
    s.push_str(&format!("\n## {}\n\n", tr("Achados")));
    for d in &rep.diagnoses {
        s.push_str(&format!(
            "### [{}] {} ({} · {} · {})\n{}\n",
            tr(d.severity.label()),
            d.title,
            tr(d.confidence.label()),
            tr(d.domain.label()),
            d.code,
            d.summary
        ));
        for e in &d.evidence {
            s.push_str(&format!("- {e}\n"));
        }
        if !d.fixes.is_empty() {
            s.push_str(&format!("- {}:\n", tr("Melhorias propostas")));
            for f in &d.fixes {
                s.push_str(&format!("  - [{}] {} — {} {}\n", tr(f.tier.label()), f.title, tr("Aviso de risco:"), f.risk_warning));
            }
        }
        s.push('\n');
    }
    sanitize_pii(&s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_replaces_case_insensitively() {
        let out = replace_ci("C:\\Users\\Maria\\AppData\\Local\\Temp", "c:\\users\\maria", "%USERPROFILE%");
        assert_eq!(out, "%USERPROFILE%\\AppData\\Local\\Temp");
    }

    #[test]
    fn sanitize_redacts_json_escaped_user_paths_preserving_valid_json() {
        let user = std::env::var("USERNAME").unwrap_or_default();
        if user.len() >= 3 {
            let sample = serde_json::json!({ "path": format!("D:\\Users\\{user}\\.cargo") }).to_string();
            let red = sanitize_pii(&sample);
            assert!(!red.to_ascii_lowercase().contains(&format!("users\\\\{}", user.to_ascii_lowercase())));
            let parsed: serde_json::Value = serde_json::from_str(&red).expect("sanitized JSON must stay valid");
            assert!(parsed["path"].as_str().unwrap().contains("<usuario>") || parsed["path"].as_str().unwrap().contains("%USERPROFILE%"));
        }
    }
}

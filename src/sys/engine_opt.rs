//! Engine Advisor & Optimizer (Fase 4 — 100% opt-in e reversível por jogo):
//! - Unreal Engine 4 & 5: editor cirúrgico de `Engine.ini` (apenas CVars válidas em Shipping),
//!   detector/limpador de CVars placebo ou perigosas, launch args (`-dx11` / `-dx12`).
//! - Unity: editor seguro de `*_Data\boot.config`, launch args (`-force-d3d12`/`-force-d3d11`/
//!   `-force-vulkan`/`-force-d3d11-bitblt-model`) e recomendação de teto múltiplo de 50 Hz.
//! - DXVK / DXVK-GPLAsync gerenciado (1 clique, estritamente offline / bloqueado em anti-cheat,
//!   confere arquitetura PE 64/32-bit, nunca sobrescreve DLL de terceiros, remoção por SHA-256).
//! - Diário reversível em `<data_dir>\engine_opt.json` + comparativo `Antes → Depois` via `gamelog`.

use std::collections::{HashMap, HashSet};
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::config::{data_dir, write_safe};
use crate::i18n::{every, tr};
use crate::sys::update;

const STORE_FILE: &str = "engine_opt.json";
const DXVK_DIR: &str = "dxvk";
const DXVK_MANIFEST: &str = "manifest.json";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Opções de launch permitidas para Unreal 4 & 5.
pub const UE_LAUNCH_OPTS: [(&str, &str); 3] = [
    ("", "Padrão do jogo"),
    ("-dx11", "DirectX 11 (-dx11)"),
    ("-dx12", "DirectX 12 (-dx12)"),
];

/// Opções de launch permitidas para Unity.
pub const UNITY_LAUNCH_OPTS: [(&str, &str); 5] = [
    ("", "Padrão do jogo"),
    ("-force-d3d12", "DirectX 12 (-force-d3d12)"),
    ("-force-d3d11", "DirectX 11 (-force-d3d11)"),
    ("-force-vulkan", "Vulkan (-force-vulkan)"),
    ("-force-d3d11-bitblt-model", "DX11 BitBlt (-force-d3d11-bitblt-model)"),
];

/// Escolhas do pool de texturas na Unreal (`0` padrão, `1` Auto pela VRAM, ou MB explícito).
pub const UE_POOL_MB: [u32; 7] = [0, 1, 2048, 3072, 4096, 6144, 8192];
pub const UE_POOL_LABELS: [&str; 7] = ["Padrão do jogo", "Auto (VRAM)", "2048 MB", "3072 MB", "4096 MB", "6144 MB", "8192 MB"];

/// Escolhas de GC incremental no `boot.config` da Unity (`0` padrão, ou ms).
pub const UNITY_GC_MS: [u8; 4] = [0, 3, 2, 5];
pub const UNITY_GC_LABELS: [&str; 4] = ["Padrão do jogo", "Suave (3 ms)", "Agressivo (2 ms)", "Folgado (5 ms)"];

/// Escolhas de workers de CPU no `boot.config` da Unity (`0` padrão, `1` Auto, ou N fixo).
pub const UNITY_WORKERS: [u8; 6] = [0, 1, 4, 6, 8, 12];
pub const UNITY_WORKER_LABELS: [&str; 6] = ["Padrão do jogo", "Auto (núcleos físicos)", "4", "6", "8", "12"];

/// Chaves gerenciadas em `[SystemSettings]` do `Engine.ini`.
const UE_MANAGED_KEYS: [&str; 5] = [
    "r.Streaming.PoolSize",
    "r.Streaming.LimitPoolSizeToVRAM",
    "r.D3D12.AllowTearing",
    "s.AsyncLoadingTimeLimit",
    "gc.TimeBetweenPurgingPendingKillObjects",
];

/// Chaves gerenciadas no `boot.config` da Unity.
const UNITY_MANAGED_KEYS: [&str; 5] = [
    "gc-max-time-slice",
    "gfx-enable-gfx-jobs",
    "gfx-enable-native-gfx-jobs",
    "job-worker-count",
    "wait-for-native-debugger",
];

/// CVars/flags comprovadamente placebo ou prejudiciais em builds Shipping da Unreal.
const UE_PLACEBOS: [(&str, &str); 8] = [
    ("r.CreateShadersOnLoad", "Placebo em Shipping: consome RAM sem evitar PSO stutter"),
    ("r.OneFrameThreadLag", "Desligar (0) aumenta engasgos de CPU em UE4/5"),
    ("r.GTSyncType", "Forçar sincronia de GameThread piora estabilidade do frame time"),
    ("r.FinishCurrentFrame", "Forçar r.FinishCurrentFrame!=0 destrói paralelismo CPU/GPU e derruba FPS"),
    ("r.Streaming.FullyLoadUsedTextures", "Forçar carga total de texturas (=1) causa estouro de VRAM e engasgos"),
    ("-NoVerifyGC", "Risco de corrupção e queda no coletor de lixo"),
    ("-USEALLAVAILABLECORES", "Placebo em builds Shipping (ignorado pela engine)"),
    ("-malloc=system", "Placebo em builds modernos da Unreal"),
];

#[derive(Clone, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UeOpts {
    /// `0` = padrão do jogo, `1` = Auto pela VRAM, `>= 512` = MB fixo.
    #[serde(default)]
    pub pool_mb: u32,
    #[serde(default)]
    pub allow_tearing: bool,
    /// `s.AsyncLoadingTimeLimit=2.0` (avançado, com aviso).
    #[serde(default)]
    pub async_limit: bool,
    /// `gc.TimeBetweenPurgingPendingKillObjects=120` (avançado, com aviso).
    #[serde(default)]
    pub gc_interval: bool,
    /// Placebos limpos pelo Prisma (composto com as demais CVars ao reaplicar sobre `b.original`).
    #[serde(default)]
    pub placebos_cleaned: bool,
}

impl UeOpts {
    pub fn is_active(&self) -> bool {
        self.pool_mb != 0 || self.allow_tearing || self.async_limit || self.gc_interval || self.placebos_cleaned
    }

    pub fn adv_index(&self) -> usize {
        match (self.async_limit, self.gc_interval) {
            (false, false) => 0,
            (true, false) => 1,
            (false, true) => 2,
            (true, true) => 3,
        }
    }

    pub fn set_adv_index(&mut self, idx: usize) {
        (self.async_limit, self.gc_interval) = match idx {
            1 => (true, false),
            2 => (false, true),
            3 => (true, true),
            _ => (false, false),
        };
    }
}

#[derive(Clone, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnityOpts {
    /// `0` = padrão do jogo, ou ms (`2`, `3`, `5`).
    #[serde(default)]
    pub gc_slice_ms: u8,
    /// `0` = padrão, `1` = `gfx-enable-gfx-jobs=1`, `2` = + `gfx-enable-native-gfx-jobs=1`.
    #[serde(default)]
    pub gfx_jobs: u8,
    /// `0` = padrão, `1` = Auto (núcleos físicos), `2..=16` = valor fixo.
    #[serde(default)]
    pub job_workers: u8,
}

impl UnityOpts {
    pub fn is_active(&self) -> bool {
        self.gc_slice_ms != 0 || self.gfx_jobs != 0 || self.job_workers != 0
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileBackup {
    pub path: String,
    pub existed: bool,
    pub original: String,
    pub applied_sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManagedFile {
    pub name: String,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DxvkInstall {
    pub variant: String,
    pub version: String,
    pub dir: String,
    pub arch: String,
    pub files: Vec<ManagedFile>,
}

#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionMetric {
    pub ts_unix: u64,
    pub fps_avg: f32,
    pub low1: f32,
    pub low01: f32,
    pub stutter_pct: f32,
    pub spikes: u32,
    #[serde(default)]
    pub dominant_cause: String,
    #[serde(default)]
    pub duration_s: u32,
}

/// Fotografia reversível dos ajustes do Medidor antes de um perfil automático 1-clique.
#[derive(Clone, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeterSnap {
    #[serde(default)]
    pub existed: bool,
    #[serde(default)]
    pub limit_mode: u8,
    #[serde(default)]
    pub limit_fps: u32,
    #[serde(default)]
    pub limit_real: bool,
    #[serde(default)]
    pub inject: bool,
    #[serde(default)]
    pub pace_mode: u8,
    #[serde(default)]
    pub swap_upgrade: bool,
    #[serde(default)]
    pub power: String,
    #[serde(default)]
    pub fractional_milli: Option<u32>,
    #[serde(default)]
    pub bg_eco_fps: u32,
}

/// Fotografia reversível do Fullscreenizer antes de um perfil automático 1-clique.
#[derive(Clone, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FsSnap {
    #[serde(default)]
    pub existed: bool,
    #[serde(default)]
    pub auto: bool,
    #[serde(default)]
    pub kind: usize,
}

/// Fotografia completa pré-perfil para restaurar tudo em 1 clique (`Desfazer perfil`).
#[derive(Clone, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoProfileSnapshot {
    #[serde(default)]
    pub profile_id: String,
    #[serde(default)]
    pub meter: MeterSnap,
    #[serde(default)]
    pub fs: FsSnap,
    #[serde(default)]
    pub prev_launch_arg: String,
    #[serde(default)]
    pub prev_ue: UeOpts,
    #[serde(default)]
    pub prev_unity: UnityOpts,
    #[serde(default)]
    pub engine_touched: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutoProfileKind {
    Competitive,
    Campaign,
    Portable,
}

impl AutoProfileKind {
    pub fn id(self) -> &'static str {
        match self {
            Self::Competitive => "competitive",
            Self::Campaign => "campaign",
            Self::Portable => "portable",
        }
    }
}

/// Alvos calculados por um perfil automático 1-clique (respeitando `protected` / anti-cheat).
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct AutoProfileTargets {
    pub limit_mode: u8,
    pub limit_fps: u32,
    pub fractional_milli: Option<u32>,
    pub pace_mode: Option<u8>,
    pub swap_upgrade: Option<bool>,
    pub bg_eco_fps: Option<u32>,
    pub fs_auto: Option<bool>,
    pub power_mode: u8, // 0 = não muda, 1 = plan_game, 2 = plan_rest
    pub ue_allow_tearing: bool,
    pub ue_pool_auto: bool,
    pub unity_gfx_jobs: u8,
    pub unity_gc_slice_ms: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionTrend {
    Single,
    Improved,
    Stable,
    Attention,
}

#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
pub struct GameOpt {
    #[serde(default)]
    pub launch_arg: String,
    #[serde(default)]
    pub ue: UeOpts,
    #[serde(default)]
    pub unity: UnityOpts,
    #[serde(default)]
    pub file_backup: Option<FileBackup>,
    #[serde(default)]
    pub dxvk: Option<DxvkInstall>,
    #[serde(default)]
    pub baseline: Option<SessionMetric>,
    #[serde(default)]
    pub auto_profile: Option<AutoProfileSnapshot>,
}

impl GameOpt {
    pub fn is_adjusted(&self) -> bool {
        !self.launch_arg.is_empty() || self.ue.is_active() || self.unity.is_active() || self.file_backup.is_some() || self.dxvk.is_some()
    }
}

#[derive(Clone, Default, Debug, Serialize, Deserialize)]
struct Store {
    #[serde(default)]
    games: HashMap<String, GameOpt>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DxvkCache {
    pub variant: String,
    pub version: String,
    pub has_x64: bool,
    pub has_x32: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DxvkDlState {
    Idle,
    Running,
    Done(String),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaceboHit {
    pub key: &'static str,
    pub reason: &'static str,
}

static STORE: Mutex<Option<Store>> = Mutex::new(None);
static DXVK_DL: Mutex<DxvkDlState> = Mutex::new(DxvkDlState::Idle);

fn store_path() -> PathBuf {
    data_dir().join(STORE_FILE)
}

fn load_store_from(path: &Path) -> Store {
    std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn save_store_to(path: &Path, st: &Store) -> bool {
    let Ok(json) = serde_json::to_string_pretty(st) else { return false };
    write_safe(path, &json).is_ok()
}

fn with_store<R>(f: impl FnOnce(&Store) -> R) -> R {
    let mut g = STORE.lock().unwrap_or_else(|e| e.into_inner());
    let st = g.get_or_insert_with(|| load_store_from(&store_path()));
    f(st)
}

fn mutate_store<R>(f: impl FnOnce(&mut Store) -> R) -> R {
    let mut g = STORE.lock().unwrap_or_else(|e| e.into_inner());
    let st = g.get_or_insert_with(|| load_store_from(&store_path()));
    let r = f(st);
    let _ = save_store_to(&store_path(), st);
    r
}

fn key_of(exe: &str) -> String {
    exe.trim().to_ascii_lowercase()
}

pub fn get(exe: &str) -> GameOpt {
    let k = key_of(exe);
    with_store(|st| st.games.get(&k).cloned().unwrap_or_default())
}

/// Lê o estado de Engine para pintura da UI sem clonar `FileBackup::original` (pode ter dezenas de KB).
pub fn get_ui(exe: &str) -> GameOpt {
    let k = key_of(exe);
    with_store(|st| {
        st.games
            .get(&k)
            .map(|g| GameOpt {
                launch_arg: g.launch_arg.clone(),
                ue: g.ue.clone(),
                unity: g.unity.clone(),
                file_backup: g.file_backup.as_ref().map(|b| FileBackup {
                    path: b.path.clone(),
                    existed: b.existed,
                    original: String::new(),
                    applied_sha256: b.applied_sha256.clone(),
                }),
                dxvk: g.dxvk.clone(),
                baseline: g.baseline.clone(),
                auto_profile: g.auto_profile.clone(),
            })
            .unwrap_or_default()
    })
}

fn is_adjusted_in(st: &Store, exe: &str) -> bool {
    let k = key_of(exe);
    st.games.get(&k).is_some_and(GameOpt::is_adjusted)
}

/// Verifica se o jogo tem ajuste de Engine ativo sem clonar `GameOpt` nem `FileBackup::original`.
pub fn is_adjusted_fast(exe: &str) -> bool {
    with_store(|st| is_adjusted_in(st, exe))
}

/// Conjunto de executáveis (em minúsculas) com ajustes de Engine ativos, numa única trava do diário.
pub fn adjusted_exes() -> HashSet<String> {
    with_store(|st| {
        st.games
            .iter()
            .filter_map(|(k, v)| v.is_adjusted().then(|| k.clone()))
            .collect()
    })
}

pub fn clear_game(exe: &str) {
    let k = key_of(exe);
    mutate_store(|st| {
        st.games.remove(&k);
    });
}

/// Confere se `arg` pertence à família de engine de destino (evita copiar `-dx12` para Unity ou `-force-*` para Unreal).
pub fn is_launch_arg_for_engine(arg: &str, kind: crate::games::EngineKind) -> bool {
    if arg.is_empty() {
        return true;
    }
    if UE_LAUNCH_OPTS.iter().any(|(a, _)| !a.is_empty() && a.eq_ignore_ascii_case(arg)) {
        return kind.is_unreal();
    }
    if UNITY_LAUNCH_OPTS.iter().any(|(a, _)| !a.is_empty() && a.eq_ignore_ascii_case(arg)) {
        return kind.is_unity();
    }
    false
}

/// Copia apenas o `launch_arg` compatível de `from_exe` para `to_exe` (nunca copia DXVK nem backups de outro jogo).
pub fn copy_launch_arg_safe(from_exe: &str, to_exe: &str, to_engine: crate::games::EngineKind) -> bool {
    let from_k = key_of(from_exe);
    let to_k = key_of(to_exe);
    if from_k.is_empty() || to_k.is_empty() || from_k == to_k {
        return false;
    }
    let arg = with_store(|st| st.games.get(&from_k).map(|g| g.launch_arg.clone()).unwrap_or_default());
    if arg.is_empty() || !is_allowed_launch_arg(&arg) || !is_launch_arg_for_engine(&arg, to_engine) {
        return false;
    }
    let snap = latest_metric(to_exe);
    mutate_store(|st| {
        let entry = st.games.entry(to_k).or_default();
        if entry.baseline.is_none() {
            entry.baseline = snap;
        }
        entry.launch_arg = arg;
    });
    true
}

pub fn auto_profile_snapshot(exe: &str) -> Option<AutoProfileSnapshot> {
    let k = key_of(exe);
    with_store(|st| st.games.get(&k).and_then(|g| g.auto_profile.clone()))
}

/// Salva o snapshot pré-perfil. Se já existir um snapshot ativo (troca direta de um perfil para outro),
/// preserva o estado original anterior do usuário e atualiza apenas o `profile_id` e `engine_touched`.
pub fn save_auto_profile_snapshot(exe: &str, snap: AutoProfileSnapshot) {
    let k = key_of(exe);
    mutate_store(|st| {
        let entry = st.games.entry(k).or_default();
        match entry.auto_profile.as_mut() {
            Some(existing) => {
                existing.profile_id = snap.profile_id;
                existing.engine_touched |= snap.engine_touched;
            }
            None => {
                entry.auto_profile = Some(snap);
            }
        }
    });
}

pub fn take_auto_profile_snapshot(exe: &str) -> Option<AutoProfileSnapshot> {
    let k = key_of(exe);
    mutate_store(|st| {
        let snap = st.games.get_mut(&k).and_then(|g| g.auto_profile.take());
        if st.games.get(&k).is_some_and(|g| !g.is_adjusted() && g.baseline.is_none() && g.auto_profile.is_none()) {
            st.games.remove(&k);
        }
        snap
    })
}

/// Calcula os alvos de um perfil automático 1-clique, garantindo estritamente zero injeção/swap_upgrade/DXVK quando `protected == true`.
pub fn compute_auto_profile_targets(
    kind: AutoProfileKind,
    refresh_hz: f32,
    engine: crate::games::EngineKind,
    protected: bool,
) -> AutoProfileTargets {
    let hz = if refresh_hz > 1.0 && refresh_hz.is_finite() { refresh_hz } else { 60.0 };
    match kind {
        AutoProfileKind::Competitive => {
            let milli = crate::meter::vrr_ideal_milli(hz);
            let fps = if milli > 0 { (milli + 500) / 1000 } else { crate::meter::first_limit(hz) };
            AutoProfileTargets {
                limit_mode: 2,
                limit_fps: fps.max(20),
                fractional_milli: (milli > 0).then_some(milli),
                pace_mode: if protected { None } else { Some(crate::sys::inject::PACE_REFLEX as u8) },
                swap_upgrade: Some(!protected),
                bg_eco_fps: None,
                fs_auto: None,
                power_mode: 1,
                ue_allow_tearing: !protected && engine.is_unreal(),
                ue_pool_auto: false,
                unity_gfx_jobs: if !protected && engine.is_unity() { 1 } else { 0 },
                unity_gc_slice_ms: 0,
            }
        }
        AutoProfileKind::Campaign => {
            let (fps, milli) = if hz >= 110.0 {
                let m = crate::meter::subharmonic_milli(hz, 2);
                ((m + 500) / 1000, Some(m))
            } else if engine.is_unity() {
                (unity_50hz_cap(hz), None)
            } else {
                (60, None)
            };
            AutoProfileTargets {
                limit_mode: 2,
                limit_fps: fps.max(20),
                fractional_milli: milli,
                pace_mode: None,
                swap_upgrade: protected.then_some(false),
                bg_eco_fps: None,
                fs_auto: Some(true),
                power_mode: 0,
                ue_allow_tearing: false,
                ue_pool_auto: !protected && engine.is_unreal(),
                unity_gfx_jobs: 0,
                unity_gc_slice_ms: if !protected && engine.is_unity() { 3 } else { 0 },
            }
        }
        AutoProfileKind::Portable => {
            let fps = ((hz / 2.0).round() as u32).clamp(40, 60);
            AutoProfileTargets {
                limit_mode: 2,
                limit_fps: fps,
                fractional_milli: None,
                pace_mode: None,
                swap_upgrade: protected.then_some(false),
                bg_eco_fps: Some(15),
                fs_auto: None,
                power_mode: 2,
                ue_allow_tearing: false,
                ue_pool_auto: false,
                unity_gfx_jobs: 0,
                unity_gc_slice_ms: 0,
            }
        }
    }
}

/// Confere se um argumento de inicialização está na allowlist fechada (nunca aceita texto arbitrário).
pub fn is_allowed_launch_arg(arg: &str) -> bool {
    arg.is_empty()
        || UE_LAUNCH_OPTS.iter().any(|(a, _)| *a == arg)
        || UNITY_LAUNCH_OPTS.iter().any(|(a, _)| *a == arg)
}

/// Argumentos configurados para o jogo (lido em `autohdr::run`, sempre filtrado pela allowlist).
pub fn launch_args_for(exe: &str) -> Vec<String> {
    let arg = get(exe).launch_arg;
    if !arg.is_empty() && is_allowed_launch_arg(&arg) {
        vec![arg]
    } else {
        Vec::new()
    }
}

/// Mescla argumentos extras sem duplicar flags já presentes (case-insensitive).
pub fn merge_launch_args(existing: &[String], extra: &[String]) -> Vec<String> {
    let mut out = existing.to_vec();
    for a in extra {
        if !a.is_empty() && is_allowed_launch_arg(a) && !out.iter().any(|e| e.eq_ignore_ascii_case(a)) {
            out.push(a.clone());
        }
    }
    out
}

/// Salva o argumento de launch (allowlist) e captura referência `Antes` se houver log anterior.
pub fn set_launch_arg(exe: &str, arg: &str) -> Result<(), String> {
    if !is_allowed_launch_arg(arg) {
        return Err("Argumento de inicialização não permitido.".into());
    }
    let k = key_of(exe);
    let snap = latest_metric(exe);
    mutate_store(|st| {
        let entry = st.games.entry(k).or_default();
        if entry.baseline.is_none() {
            entry.baseline = snap;
        }
        entry.launch_arg = arg.to_string();
    });
    Ok(())
}

/// Texto pronto para colar em Opções de Inicialização da Steam (`None` se nem wrapper nem argumento estiver ativo).
pub fn steam_launch_option(exe: &str, needs_wrapper: bool) -> Option<String> {
    let k = key_of(exe);
    let arg = with_store(|st| st.games.get(&k).map(|g| g.launch_arg.clone()).unwrap_or_default());
    let valid_arg = (!arg.is_empty() && is_allowed_launch_arg(&arg)).then_some(arg);
    match (needs_wrapper, valid_arg) {
        (true, Some(a)) => Some(format!("{} {a}", crate::sys::autohdr::launch_option())),
        (true, None) => Some(crate::sys::autohdr::launch_option()),
        (false, Some(a)) => Some(a),
        (false, None) => None,
    }
}

// ---------- Unreal Engine 4 & 5 (`Engine.ini`) ----------

/// Pool de texturas seguro (MB) em função da VRAM total (nunca passa de ~55% da VRAM).
pub fn recommended_pool_mb(vram_bytes: u64) -> u32 {
    let gb = vram_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    if vram_bytes == 0 {
        3072
    } else if gb >= 19.5 {
        8192
    } else if gb >= 15.0 {
        6144
    } else if gb >= 9.5 {
        4096
    } else if gb >= 7.0 {
        3072
    } else {
        2048
    }
}

/// Extrai prováveis nomes de projeto UE a partir de `<Raiz>\<Projeto>\Binaries\Win64\<Exe>-Win64-Shipping.exe`.
fn ue_project_candidates(exe_path: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let push = |out: &mut Vec<String>, s: String| {
        if !s.is_empty() && !out.iter().any(|x| x.eq_ignore_ascii_case(&s)) {
            out.push(s);
        }
    };
    if let Some(stem) = exe_path.file_stem().and_then(|s| s.to_str()) {
        let low = stem.to_ascii_lowercase();
        for suf in ["-win64-shipping", "-win32-shipping", "-wingdk-shipping"] {
            if low.ends_with(suf) && stem.len() > suf.len() {
                push(&mut out, stem[..stem.len() - suf.len()].to_string());
            }
        }
    }
    // `<Projeto>\Binaries\Win64\<exe>` -> avô de `Win64` é `<Projeto>`.
    if let Some(win) = exe_path.parent() {
        if let Some(bin) = win.parent() {
            if bin.file_name().is_some_and(|n| n.eq_ignore_ascii_case("Binaries")) {
                if let Some(proj) = bin.parent().and_then(|p| p.file_name()).and_then(|n| n.to_str()) {
                    push(&mut out, proj.to_string());
                }
            }
        }
    }
    out
}

/// Procura `Engine.ini` existente (ou pasta `Saved\Config\Windows[NoEditor]` já criada pelo jogo).
pub fn find_ue_engine_ini(exe_path: &Path) -> Option<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    find_ue_engine_ini_in(exe_path, local.as_deref())
}

pub fn find_ue_engine_ini_in(exe_path: &Path, local_appdata: Option<&Path>) -> Option<PathBuf> {
    let subdirs = ["Windows", "WindowsNoEditor", "WinGDK"];
    let mut roots: Vec<PathBuf> = Vec::new();
    // 1. Portátil na árvore do jogo (`<Projeto>\Saved\Config\...`).
    if let Some(win) = exe_path.parent() {
        if let Some(bin) = win.parent().filter(|p| p.file_name().is_some_and(|n| n.eq_ignore_ascii_case("Binaries"))) {
            if let Some(proj) = bin.parent() {
                roots.push(proj.to_path_buf());
            }
        }
        roots.push(win.to_path_buf());
    }
    // 2. `%LOCALAPPDATA%\<Projeto>\Saved\Config\...` (padrão UE4/UE5).
    if let Some(la) = local_appdata {
        for cand in ue_project_candidates(exe_path) {
            roots.push(la.join(cand));
        }
    }
    // Primeiro: um `Engine.ini` já existente.
    for root in &roots {
        let cfg = root.join("Saved").join("Config");
        if !cfg.is_dir() {
            continue;
        }
        for sub in subdirs {
            let p = cfg.join(sub).join("Engine.ini");
            if p.is_file() {
                return Some(p);
            }
        }
    }
    // Segundo: pasta `Saved\Config\Windows[NoEditor|WinGDK]` já existente (jogo abriu, mas `Engine.ini` ainda vazio/ausente).
    for root in &roots {
        let cfg = root.join("Saved").join("Config");
        if !cfg.is_dir() {
            continue;
        }
        for sub in subdirs {
            let d = cfg.join(sub);
            if d.is_dir() {
                return Some(d.join("Engine.ini"));
            }
        }
    }
    None
}

fn is_ue_placebo_line(line: &str, key: &str) -> bool {
    if key.starts_with('-') {
        return line.to_ascii_lowercase().contains(&key.to_ascii_lowercase());
    }
    let Some((k, v)) = line.split_once('=') else { return false };
    if !k.trim().eq_ignore_ascii_case(key) {
        return false;
    }
    let val = v.split([';', '#']).next().unwrap_or("").trim();
    let is_zero = val == "0" || val.eq_ignore_ascii_case("false") || val.parse::<f32>().ok() == Some(0.0);
    if key.eq_ignore_ascii_case("r.OneFrameThreadLag") {
        is_zero
    } else if key.eq_ignore_ascii_case("r.FinishCurrentFrame") {
        !val.is_empty() && !is_zero
    } else if key.eq_ignore_ascii_case("r.Streaming.FullyLoadUsedTextures") {
        val == "1" || val.eq_ignore_ascii_case("true") || val.parse::<f32>().ok().is_some_and(|n| n > 0.0)
    } else {
        true
    }
}

/// Detecta CVars placebo ou perigosas já presentes no `Engine.ini`.
pub fn scan_ue_placebos(text: &str) -> Vec<PlaceboHit> {
    let mut hits = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') || line.starts_with('[') {
            continue;
        }
        for &(key, reason) in &UE_PLACEBOS {
            if is_ue_placebo_line(line, key) && !hits.iter().any(|h: &PlaceboHit| h.key == key) {
                hits.push(PlaceboHit { key, reason });
            }
        }
    }
    hits
}

/// Remove linhas placebo/perigosas do `Engine.ini`, preservando o restante do arquivo.
pub fn strip_ue_placebos(text: &str) -> (String, usize) {
    let crlf = text.contains("\r\n");
    let nl = if crlf { "\r\n" } else { "\n" };
    let mut out = Vec::new();
    let mut removed = 0usize;
    for raw in text.lines() {
        let line = raw.trim();
        let is_bad = !line.is_empty()
            && !line.starts_with(';')
            && !line.starts_with('#')
            && !line.starts_with('[')
            && UE_PLACEBOS.iter().any(|&(key, _)| is_ue_placebo_line(line, key));
        if is_bad {
            removed += 1;
        } else {
            out.push(raw);
        }
    }
    let mut joined = out.join(nl);
    if !joined.is_empty() {
        joined.push_str(nl);
    }
    (joined, removed)
}

/// Extrai `FrameRateLimit=<valor>` (> 0) de um `GameUserSettings.ini` da Unreal.
pub fn parse_ue_fps_cap(text: &str) -> Option<u32> {
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') || line.starts_with('[') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        if k.trim().eq_ignore_ascii_case("FrameRateLimit") {
            if let Ok(fps) = v.trim().parse::<f32>() {
                if fps.is_finite() && fps > 0.5 {
                    return Some(fps.round() as u32);
                }
            }
        }
    }
    None
}

/// Detecta conflito somente-leitura entre `FrameRateLimit` do `GameUserSettings.ini` e o limitador do Prisma.
pub fn detect_ue_fps_cap_conflict(exe_path: &Path, prisma_limit_fps: u32) -> Option<u32> {
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    detect_ue_fps_cap_conflict_in(exe_path, local.as_deref(), prisma_limit_fps)
}

pub fn detect_ue_fps_cap_conflict_in(exe_path: &Path, local_appdata: Option<&Path>, prisma_limit_fps: u32) -> Option<u32> {
    if prisma_limit_fps == 0 {
        return None;
    }
    let ini = find_ue_engine_ini_in(exe_path, local_appdata)?;
    let gus = ini.with_file_name("GameUserSettings.ini");
    let raw = std::fs::read_to_string(&gus).ok()?;
    let game_cap = parse_ue_fps_cap(&raw)?;
    (game_cap <= prisma_limit_fps.saturating_add(5)).then_some(game_cap)
}

/// Aplica apenas as CVars da allowlist na seção `[SystemSettings]`, preservando o resto do arquivo.
pub fn patch_ue_engine_ini(original: &str, opts: &UeOpts, resolved_pool_mb: u32) -> String {
    let clean = original.strip_prefix('\u{feff}').unwrap_or(original);
    let nl = if clean.contains("\r\n") || clean.is_empty() { "\r\n" } else { "\n" };
    let mut desired: Vec<(&'static str, String)> = Vec::new();
    if opts.pool_mb != 0 {
        let mb = if opts.pool_mb == 1 { resolved_pool_mb } else { opts.pool_mb };
        desired.push(("r.Streaming.PoolSize", mb.to_string()));
        desired.push(("r.Streaming.LimitPoolSizeToVRAM", "1".into()));
    }
    if opts.allow_tearing {
        desired.push(("r.D3D12.AllowTearing", "1".into()));
    }
    if opts.async_limit {
        desired.push(("s.AsyncLoadingTimeLimit", "2.0".into()));
    }
    if opts.gc_interval {
        desired.push(("gc.TimeBetweenPurgingPendingKillObjects", "120".into()));
    }

    let mut out: Vec<String> = Vec::new();
    let mut in_sys = false;
    let mut seen_sys = false;
    let mut emitted = false;

    for raw in clean.lines() {
        let trimmed = raw.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if in_sys && !emitted && !desired.is_empty() {
                for (k, v) in &desired {
                    out.push(format!("{k}={v}"));
                }
                emitted = true;
            }
            in_sys = trimmed.eq_ignore_ascii_case("[SystemSettings]");
            if in_sys {
                seen_sys = true;
            }
            out.push(raw.to_string());
            continue;
        }
        if in_sys {
            if let Some((k, _)) = trimmed.split_once('=') {
                if UE_MANAGED_KEYS.iter().any(|m| k.trim().eq_ignore_ascii_case(m)) {
                    continue;
                }
            }
        }
        out.push(raw.to_string());
    }
    if in_sys && !emitted && !desired.is_empty() {
        for (k, v) in &desired {
            out.push(format!("{k}={v}"));
        }
        emitted = true;
    }
    if !seen_sys && !desired.is_empty() && !emitted {
        if !out.is_empty() && !out.last().is_some_and(|l| l.trim().is_empty()) {
            out.push(String::new());
        }
        out.push("[SystemSettings]".to_string());
        for (k, v) in &desired {
            out.push(format!("{k}={v}"));
        }
    }
    let mut res = out.join(nl);
    if !res.is_empty() {
        res.push_str(nl);
    }
    res
}

// ---------- Unity (`*_Data\boot.config`) ----------

/// Localiza `<PastaDoExe>\*_Data\boot.config`.
pub fn find_unity_boot_config(exe_path: &Path) -> Option<PathBuf> {
    let dir = exe_path.parent()?;
    std::fs::read_dir(dir).ok()?.flatten().find_map(|e| {
        let ok = e.file_type().is_ok_and(|t| t.is_dir()) && e.file_name().to_string_lossy().to_ascii_lowercase().ends_with("_data");
        if !ok {
            return None;
        }
        let cfg = e.path().join("boot.config");
        if cfg.is_file() || e.path().join("globalgamemanagers").is_file() {
            Some(cfg)
        } else {
            None
        }
    })
}

/// Workers recomendados para Unity (`job-worker-count`): núcleos físicos úteis menos 1 (faixa 2..=12).
pub fn recommended_unity_workers() -> u8 {
    let topo = crate::sys::cpusets::topology();
    let logical = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(8);
    let phys = if topo.kind == crate::sys::cpusets::TopologyKind::Hybrid && topo.p_physical_cores > 0 {
        topo.p_physical_cores
    } else if topo.physical_cores > 0 {
        topo.physical_cores
    } else {
        (logical / 2).max(2)
    };
    phys.saturating_sub(1).clamp(2, 12) as u8
}

/// Teto múltiplo de 50 Hz para mitigar judder de `FixedUpdate` (50 Hz) em jogos Unity com VRR.
pub fn unity_50hz_cap(refresh_hz: f32) -> u32 {
    if refresh_hz >= 98.0 { 100 } else { 50 }
}

/// Aplica apenas as chaves gerenciadas da allowlist no `boot.config`, preservando as originais do jogo.
pub fn patch_unity_boot_config(original: &str, opts: &UnityOpts, resolved_workers: u8) -> String {
    let clean = original.strip_prefix('\u{feff}').unwrap_or(original);
    let nl = if clean.contains("\r\n") { "\r\n" } else { "\n" };
    let mut out: Vec<String> = Vec::new();
    for raw in clean.lines() {
        let trimmed = raw.trim();
        if let Some((k, _)) = trimmed.split_once('=') {
            if UNITY_MANAGED_KEYS.iter().any(|m| k.trim().eq_ignore_ascii_case(m)) {
                continue;
            }
        }
        out.push(raw.to_string());
    }
    if opts.gc_slice_ms > 0 {
        out.push(format!("gc-max-time-slice={}", opts.gc_slice_ms));
    }
    if opts.gfx_jobs >= 1 {
        out.push("gfx-enable-gfx-jobs=1".to_string());
        out.push("wait-for-native-debugger=0".to_string());
    }
    if opts.gfx_jobs >= 2 {
        out.push("gfx-enable-native-gfx-jobs=1".to_string());
    }
    if opts.job_workers != 0 {
        let w = if opts.job_workers == 1 { resolved_workers } else { opts.job_workers.clamp(2, 16) };
        out.push(format!("job-worker-count={w}"));
    }
    let mut res = out.join(nl);
    if !res.is_empty() {
        res.push_str(nl);
    }
    res
}

// ---------- Escrita segura com diário + backup SHA-256 ----------

fn sha256_str(s: &str) -> String {
    update::sha256(s.as_bytes()).unwrap_or_default()
}

fn sha256_file(path: &Path) -> Option<String> {
    let data = std::fs::read(path).ok()?;
    update::sha256(&data)
}

fn is_readonly(path: &Path) -> bool {
    std::fs::metadata(path).map(|m| m.permissions().readonly()).unwrap_or(false)
}

fn render_ue_ini(base: &str, opts: &UeOpts, pool: u32) -> (String, usize) {
    let (stripped, removed) = if opts.placebos_cleaned {
        strip_ue_placebos(base)
    } else {
        (base.to_string(), 0)
    };
    (patch_ue_engine_ini(&stripped, opts, pool), removed)
}

#[cfg(test)]
fn apply_file_patch_with(
    store: &mut Store,
    exe: &str,
    path: &Path,
    snap: Option<SessionMetric>,
    make: impl FnOnce(&str) -> String,
    update_entry: impl FnOnce(&mut GameOpt),
) -> Result<(), String> {
    if path.exists() && is_readonly(path) {
        return Err(tr("O arquivo está somente leitura: {}").replace("{}", &path.display().to_string()));
    }
    let existed = path.is_file();
    let current = if existed {
        std::fs::read_to_string(path).map_err(|e| format!("{e}"))?
    } else {
        String::new()
    };
    let k = key_of(exe);
    let existing_backup = store.games.get(&k).and_then(|g| g.file_backup.clone());
    // Só reaproveita `b.original` se o arquivo em disco ainda bate com o último hash gravado pelo Prisma.
    // Se foi editado externamente, o conteúdo atual vira a nova base protegida para não apagar edições manuais no undo.
    let same_unmodified = existing_backup
        .as_ref()
        .is_some_and(|b| b.path.eq_ignore_ascii_case(&path.to_string_lossy()) && !b.applied_sha256.is_empty() && sha256_str(&current) == b.applied_sha256);
    let base_text = if same_unmodified {
        existing_backup.as_ref().map(|b| b.original.clone()).unwrap_or_else(|| current.clone())
    } else {
        current.clone()
    };
    let patched = make(&base_text);
    let applied_sha = sha256_str(&patched);
    if applied_sha.is_empty() {
        return Err(tr("Não consegui calcular o hash do arquivo salvo.").into_owned());
    }
    write_safe(path, &patched).map_err(|e| format!("{e}"))?;
    let entry = store.games.entry(k).or_default();
    if entry.baseline.is_none() {
        entry.baseline = snap;
    }
    if same_unmodified {
        if let Some(b) = entry.file_backup.as_mut() {
            b.applied_sha256 = applied_sha;
        }
    } else {
        entry.file_backup = Some(FileBackup {
            path: path.to_string_lossy().into_owned(),
            existed,
            original: current,
            applied_sha256: applied_sha,
        });
    }
    update_entry(entry);
    Ok(())
}

fn apply_file_patch(exe: &str, path: &Path, make: impl FnOnce(&str) -> String, update_entry: impl FnOnce(&mut GameOpt)) -> Result<(), String> {
    let snap = latest_metric(exe);
    let mut g = STORE.lock().unwrap_or_else(|e| e.into_inner());
    let st = g.get_or_insert_with(|| load_store_from(&store_path()));
    if path.exists() && is_readonly(path) {
        return Err(tr("O arquivo está somente leitura: {}").replace("{}", &path.display().to_string()));
    }
    let existed = path.is_file();
    let current = if existed {
        std::fs::read_to_string(path).map_err(|e| format!("{e}"))?
    } else {
        String::new()
    };
    let k = key_of(exe);
    let prev_entry = st.games.get(&k).cloned();
    let existing_backup = prev_entry.as_ref().and_then(|e| e.file_backup.clone());
    let same_unmodified = existing_backup
        .as_ref()
        .is_some_and(|b| b.path.eq_ignore_ascii_case(&path.to_string_lossy()) && !b.applied_sha256.is_empty() && sha256_str(&current) == b.applied_sha256);
    let base_text = if same_unmodified {
        existing_backup.as_ref().map(|b| b.original.clone()).unwrap_or_else(|| current.clone())
    } else {
        current.clone()
    };
    let patched = make(&base_text);
    let applied_sha = sha256_str(&patched);
    if applied_sha.is_empty() {
        return Err(tr("Não consegui calcular o hash do arquivo salvo.").into_owned());
    }
    // Persiste o diário com o backup original ANTES de alterar o arquivo do jogo (evita perda do backup se o disco falhar).
    {
        let entry = st.games.entry(k.clone()).or_default();
        if entry.baseline.is_none() {
            entry.baseline = snap;
        }
        if same_unmodified {
            if let Some(b) = entry.file_backup.as_mut() {
                b.applied_sha256 = applied_sha;
            }
        } else {
            entry.file_backup = Some(FileBackup {
                path: path.to_string_lossy().into_owned(),
                existed,
                original: current,
                applied_sha256: applied_sha,
            });
        }
        update_entry(entry);
    }
    let sp = store_path();
    if !save_store_to(&sp, st) {
        match prev_entry {
            Some(old) => {
                st.games.insert(k, old);
            }
            None => {
                st.games.remove(&k);
            }
        }
        return Err(tr("Não consegui salvar o diário de backup antes de editar o arquivo.").into_owned());
    }
    if let Err(e) = write_safe(path, &patched) {
        match prev_entry {
            Some(old) => {
                st.games.insert(k, old);
            }
            None => {
                st.games.remove(&k);
            }
        }
        let _ = save_store_to(&sp, st);
        return Err(format!("{e}"));
    }
    Ok(())
}

/// Restaura apenas o arquivo de configuração (`Engine.ini` / `boot.config`) a partir do `file_backup`,
/// preservando DXVK, `launch_arg` e `auto_profile` quando existirem.
pub fn restore_file_only(exe: &str) -> Result<(), String> {
    let k = key_of(exe);
    mutate_store(|st| {
        let backup = st.games.get(&k).and_then(|g| g.file_backup.clone());
        if let Some(b) = &backup {
            restore_file_backup(b)?;
        }
        if let Some(entry) = st.games.get_mut(&k) {
            entry.ue = UeOpts::default();
            entry.unity = UnityOpts::default();
            entry.file_backup = None;
            if let Some(ap) = entry.auto_profile.as_mut() {
                ap.engine_touched = false;
            }
            if !entry.is_adjusted() && entry.baseline.is_none() && entry.auto_profile.is_none() {
                st.games.remove(&k);
            }
        }
        Ok(())
    })
}

pub fn apply_ue_opts(exe: &str, exe_path: &Path, opts: UeOpts, vram_bytes: u64) -> Result<(), String> {
    let Some(ini) = find_ue_engine_ini(exe_path) else {
        return Err(tr("Abra o jogo uma vez para gerar o Engine.ini.").into_owned());
    };
    let pool = recommended_pool_mb(vram_bytes);
    let saved = opts.clone();
    apply_file_patch(
        exe,
        &ini,
        |base| render_ue_ini(base, &opts, pool).0,
        |entry| entry.ue = saved,
    )
}

pub fn clean_ue_placebos(exe: &str, exe_path: &Path, vram_bytes: u64) -> Result<usize, String> {
    let Some(ini) = find_ue_engine_ini(exe_path) else {
        return Err(tr("Engine.ini não encontrado.").into_owned());
    };
    if !ini.is_file() {
        return Ok(0);
    }
    let pool = recommended_pool_mb(vram_bytes);
    let mut next = get(exe).ue;
    next.placebos_cleaned = true;
    let saved = next.clone();
    let mut removed = 0usize;
    apply_file_patch(
        exe,
        &ini,
        |base| {
            let (out, n) = render_ue_ini(base, &next, pool);
            removed = n;
            out
        },
        |entry| entry.ue = saved,
    )?;
    Ok(removed)
}

pub fn apply_unity_opts(exe: &str, exe_path: &Path, opts: UnityOpts) -> Result<(), String> {
    let Some(cfg) = find_unity_boot_config(exe_path) else {
        return Err(tr("boot.config da Unity não encontrado.").into_owned());
    };
    let workers = recommended_unity_workers();
    let saved = opts.clone();
    apply_file_patch(
        exe,
        &cfg,
        |base| patch_unity_boot_config(base, &opts, workers),
        |entry| entry.unity = saved,
    )
}

/// Restaura o arquivo original (`Engine.ini` / `boot.config`), conferindo SHA-256 para não sobrescrever edição manual externa.
fn restore_file_backup(b: &FileBackup) -> Result<(), String> {
    let path = Path::new(&b.path);
    if path.is_file() {
        if is_readonly(path) {
            return Err(tr("O arquivo está somente leitura: {}").replace("{}", &b.path));
        }
        let cur = std::fs::read_to_string(path).map_err(|e| format!("{e}"))?;
        if b.applied_sha256.is_empty() || sha256_str(&cur) != b.applied_sha256 {
            return Err(tr("Arquivo alterado fora do Prisma; restauração cancelada para não perder suas edições.").into_owned());
        }
    }
    if b.existed {
        write_safe(path, &b.original).map_err(|e| format!("{e}"))?;
    } else if path.is_file() {
        std::fs::remove_file(path).map_err(|e| format!("{e}"))?;
    }
    Ok(())
}

// ---------- DXVK / DXVK-GPLAsync gerenciado (offline, anti-cheat bloqueado) ----------

/// Lê apenas o cabeçalho PE (buffer de 4 KB na pilha, com seek só se `e_lfanew` passar de 4090)
/// para saber se o executável/DLL é x64 (`Some(true)`) ou x86 (`Some(false)`).
pub fn pe_is_64bit(path: &Path) -> Option<bool> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut buf = [0u8; 4096];
    let mut n = 0usize;
    while n < buf.len() {
        match f.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
    }
    if n < 0x40 || &buf[0..2] != b"MZ" {
        return None;
    }
    let off = u32::from_le_bytes(buf[0x3C..0x40].try_into().ok()?) as usize;
    let pe_hdr = if off.checked_add(6).is_some_and(|end| end <= n) {
        [buf[off], buf[off + 1], buf[off + 2], buf[off + 3], buf[off + 4], buf[off + 5]]
    } else {
        f.seek(SeekFrom::Start(off as u64)).ok()?;
        let mut pe = [0u8; 6];
        f.read_exact(&mut pe).ok()?;
        pe
    };
    if &pe_hdr[0..4] != b"PE\0\0" {
        return None;
    }
    let machine = u16::from_le_bytes([pe_hdr[4], pe_hdr[5]]);
    match machine {
        0x8664 => Some(true),
        0x014C => Some(false),
        _ => None,
    }
}

#[cfg(test)]
pub fn pe_is_64bit_bytes(data: &[u8]) -> Option<bool> {
    if data.len() < 0x40 || &data[0..2] != b"MZ" {
        return None;
    }
    let off = u32::from_le_bytes(data[0x3C..0x40].try_into().ok()?) as usize;
    let end = off.checked_add(6)?;
    if end > data.len() || &data[off..off + 4] != b"PE\0\0" {
        return None;
    }
    let machine = u16::from_le_bytes(data[off + 4..off + 6].try_into().ok()?);
    match machine {
        0x8664 => Some(true),
        0x014C => Some(false),
        _ => None,
    }
}

pub fn dxvk_cache_dir() -> PathBuf {
    data_dir().join(DXVK_DIR)
}

pub fn cached_dxvk() -> Option<DxvkCache> {
    cached_dxvk_in(&dxvk_cache_dir())
}

pub fn cached_dxvk_in(dir: &Path) -> Option<DxvkCache> {
    let raw = std::fs::read_to_string(dir.join(DXVK_MANIFEST)).ok()?;
    let mut m: DxvkCache = serde_json::from_str(&raw).ok()?;
    m.has_x64 = dir.join("x64").join("d3d11.dll").is_file() && dir.join("x64").join("dxgi.dll").is_file();
    m.has_x32 = dir.join("x32").join("d3d11.dll").is_file() && dir.join("x32").join("dxgi.dll").is_file();
    (m.has_x64 || m.has_x32).then_some(m)
}

pub fn dxvk_dl_state() -> DxvkDlState {
    DXVK_DL.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn clear_dxvk_dl_notice() {
    let mut g = DXVK_DL.lock().unwrap_or_else(|e| e.into_inner());
    if matches!(*g, DxvkDlState::Done(_) | DxvkDlState::Failed(_)) {
        *g = DxvkDlState::Idle;
    }
}

/// Ordena nomes de versão como `dxvk-gplasync-v2.6.2-1.tar.gz` por tupla numérica.
fn version_key(name: &str) -> Vec<u32> {
    name.split(|c: char| !c.is_ascii_digit())
        .filter(|p| !p.is_empty())
        .filter_map(|p| p.parse::<u32>().ok())
        .collect()
}

fn fetch_latest_dxvk_url() -> Result<(String, String, String), String> {
    // 1. Tenta DXVK-GPLAsync (GitLab oficial Ph42oN).
    let gl_api = "https://gitlab.com/api/v4/projects/Ph42oN%2Fdxvk-gplasync/repository/tree?path=releases&per_page=100";
    if let Ok(bytes) = update::download(gl_api) {
        if let Ok(items) = serde_json::from_slice::<Vec<serde_json::Value>>(&bytes) {
            let mut names: Vec<String> = items
                .iter()
                .filter_map(|v| v.get("name").and_then(|n| n.as_str()))
                .filter(|n| n.starts_with("dxvk-gplasync-v") && n.ends_with(".tar.gz") && !n.contains(".."))
                .map(str::to_string)
                .collect();
            names.sort_by(|a, b| version_key(a).cmp(&version_key(b)));
            if let Some(best) = names.pop() {
                let ver = best
                    .strip_prefix("dxvk-gplasync-")
                    .and_then(|s| s.strip_suffix(".tar.gz"))
                    .unwrap_or(&best)
                    .to_string();
                let url = format!("https://gitlab.com/Ph42oN/dxvk-gplasync/-/raw/main/releases/{best}");
                return Ok(("DXVK-GPLAsync".into(), ver, url));
            }
        }
    }
    // 2. Fallback: DXVK oficial (GitHub doitsujin/dxvk).
    let gh_api = "https://api.github.com/repos/doitsujin/dxvk/releases/latest";
    let bytes = update::download(gh_api).map_err(|_| tr("Sem conexão para buscar o DXVK.").into_owned())?;
    let v: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| tr("Resposta inválida ao buscar o DXVK.").into_owned())?;
    let tag = v.get("tag_name").and_then(|t| t.as_str()).unwrap_or("latest").to_string();
    let url = v
        .get("assets")
        .and_then(|a| a.as_array())
        .and_then(|arr| {
            arr.iter()
                .filter_map(|a| a.get("browser_download_url").and_then(|u| u.as_str()))
                .find(|u| u.starts_with("https://github.com/doitsujin/dxvk/releases/download/") && u.ends_with(".tar.gz"))
        })
        .ok_or_else(|| tr("Pacote .tar.gz do DXVK não encontrado.").into_owned())?
        .to_string();
    Ok(("DXVK".into(), tag, url))
}

fn find_dlls_in_tree(root: &Path, arch: &str, expect_64: bool) -> Vec<(String, PathBuf)> {
    const NAMES: [&str; 3] = ["d3d11.dll", "dxgi.dll", "d3d9.dll"];
    let mut found = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if crate::sys::is_link(&p) {
                continue;
            }
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                stack.push(p);
            } else if e.file_type().is_ok_and(|t| t.is_file()) {
                let parent_ok = p.parent().and_then(|d| d.file_name()).is_some_and(|n| n.eq_ignore_ascii_case(arch));
                if !parent_ok {
                    continue;
                }
                if let Some(fname) = p.file_name().and_then(|n| n.to_str()) {
                    if NAMES.iter().any(|n| n.eq_ignore_ascii_case(fname)) && pe_is_64bit(&p) == Some(expect_64) {
                        found.push((fname.to_ascii_lowercase(), p));
                    }
                }
            }
        }
    }
    found
}

/// Baixa e extrai DXVK-GPLAsync (ou DXVK oficial) para `<data_dir>\dxvk\` em segundo plano.
pub fn start_dxvk_download(hub: isize) {
    {
        let mut g = DXVK_DL.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(*g, DxvkDlState::Running) {
            return;
        }
        *g = DxvkDlState::Running;
    }
    std::thread::Builder::new()
        .name("dxvk-dl".into())
        .spawn(move || {
            let res = download_dxvk_sync();
            {
                let mut g = DXVK_DL.lock().unwrap_or_else(|e| e.into_inner());
                *g = match res {
                    Ok(msg) => DxvkDlState::Done(msg),
                    Err(e) => DxvkDlState::Failed(e),
                };
            }
            if hub != 0 {
                unsafe {
                    let _ = PostMessageW(Some(HWND(hub as *mut _)), windows::Win32::UI::WindowsAndMessaging::WM_APP + 106, WPARAM(crate::pages::games::REDRAW), LPARAM(0));
                }
            }
        })
        .ok();
}

fn download_dxvk_sync() -> Result<String, String> {
    let (variant, version, url) = fetch_latest_dxvk_url()?;
    let cache = dxvk_cache_dir();
    let tmp = cache.with_file_name(format!("dxvk-tmp-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|e| format!("{e}"))?;
    let res = (|| {
        let archive = tmp.join("dxvk.tar.gz");
        update::download_to(&url, &archive, |_, _| {}).map_err(|c| tr("Erro HTTP {} ao baixar DXVK.").replace("{}", &c.to_string()))?;
        let ext = tmp.join("ext");
        std::fs::create_dir_all(&ext).map_err(|e| format!("{e}"))?;
        let ok = std::process::Command::new(crate::sys::system_tool("tar.exe"))
            .args(["-xzf", &archive.to_string_lossy(), "-C", &ext.to_string_lossy()])
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            return Err(tr("Não consegui extrair o pacote do DXVK.").into_owned());
        }
        let x64 = find_dlls_in_tree(&ext, "x64", true);
        let x32 = find_dlls_in_tree(&ext, "x32", false);
        if x64.is_empty() && x32.is_empty() {
            return Err(tr("DLLs válidas do DXVK não encontradas no pacote.").into_owned());
        }
        let stage = tmp.join("ready");
        if !x64.is_empty() {
            std::fs::create_dir_all(stage.join("x64")).map_err(|e| format!("{e}"))?;
            for (name, src) in &x64 {
                std::fs::copy(src, stage.join("x64").join(name)).map_err(|e| format!("{e}"))?;
            }
        }
        if !x32.is_empty() {
            std::fs::create_dir_all(stage.join("x32")).map_err(|e| format!("{e}"))?;
            for (name, src) in &x32 {
                std::fs::copy(src, stage.join("x32").join(name)).map_err(|e| format!("{e}"))?;
            }
        }
        let manifest = DxvkCache {
            variant: variant.clone(),
            version: version.clone(),
            has_x64: !x64.is_empty(),
            has_x32: !x32.is_empty(),
        };
        let json = serde_json::to_string_pretty(&manifest).map_err(|e| format!("{e}"))?;
        write_safe(&stage.join(DXVK_MANIFEST), &json).map_err(|e| format!("{e}"))?;
        let _ = std::fs::remove_dir_all(&cache);
        std::fs::rename(&stage, &cache).map_err(|e| format!("{e}"))?;
        Ok(format!("{variant} {version}"))
    })();
    let _ = std::fs::remove_dir_all(&tmp);
    res
}

const DXVK_CONF_CONTENT: &str = "# Gerado pelo Prisma (reversivel)\r\ndxvk.enableGraphicsPipelineLibrary = Auto\r\ndxvk.enableAsync = true\r\ndxvk.gplAsyncCache = true\r\ndxvk.numCompilerThreads = 0\r\n";

/// Instala DXVK na pasta do jogo (bloqueado em anti-cheat; nunca sobrescreve DLL de terceiros).
pub fn install_dxvk(exe: &str, exe_path: &Path) -> Result<String, String> {
    install_dxvk_with(exe, exe_path, &dxvk_cache_dir(), crate::meter::anti_cheat(&exe_path.to_string_lossy()))
}

pub fn install_dxvk_with(exe: &str, exe_path: &Path, cache_dir: &Path, protected: bool) -> Result<String, String> {
    if protected {
        return Err(tr("DXVK bloqueado: anti-cheat detectado.").into_owned());
    }
    let Some(game_dir) = exe_path.parent().filter(|p| p.is_dir()) else {
        return Err(tr("Pasta do jogo não encontrada.").into_owned());
    };
    let Some(is_64) = pe_is_64bit(exe_path) else {
        return Err(tr("Não consegui ler a arquitetura do executável.").into_owned());
    };
    let Some(cache) = cached_dxvk_in(cache_dir) else {
        return Err(tr("Baixe o DXVK-GPLAsync antes de instalar.").into_owned());
    };
    let arch = if is_64 { "x64" } else { "x32" };
    let src_dir = cache_dir.join(arch);
    let dlls = ["d3d11.dll", "dxgi.dll"];
    for d in dlls {
        if !src_dir.join(d).is_file() {
            return Err(tr("Cache DXVK sem binários {}.").replace("{}", arch));
        }
        if game_dir.join(d).exists() {
            return Err(tr("Já existe {} na pasta do jogo; instalação cancelada para não sobrescrever mods.").replace("{}", d));
        }
    }
    let conf_path = game_dir.join("dxvk.conf");
    let write_conf = !conf_path.exists();
    let mut installed: Vec<ManagedFile> = Vec::new();
    for d in dlls {
        let dst = game_dir.join(d);
        if let Err(e) = std::fs::copy(src_dir.join(d), &dst) {
            for done in &installed {
                let _ = std::fs::remove_file(game_dir.join(&done.name));
            }
            return Err(format!("{e}"));
        }
        let Some(hash) = sha256_file(&dst).filter(|h| !h.is_empty()) else {
            let _ = std::fs::remove_file(&dst);
            for done in &installed {
                let _ = std::fs::remove_file(game_dir.join(&done.name));
            }
            return Err(tr("Não consegui calcular o hash do arquivo salvo.").into_owned());
        };
        installed.push(ManagedFile {
            name: d.to_string(),
            sha256: hash,
        });
    }
    if write_conf {
        let conf_hash = sha256_str(DXVK_CONF_CONTENT);
        if !conf_hash.is_empty() && write_safe(&conf_path, DXVK_CONF_CONTENT).is_ok() {
            installed.push(ManagedFile {
                name: "dxvk.conf".to_string(),
                sha256: conf_hash,
            });
        }
    }
    let k = key_of(exe);
    let snap = latest_metric(exe);
    let label = format!("{} {}", cache.variant, cache.version);
    mutate_store(|st| {
        let entry = st.games.entry(k).or_default();
        if entry.baseline.is_none() {
            entry.baseline = snap;
        }
        entry.dxvk = Some(DxvkInstall {
            variant: cache.variant,
            version: cache.version,
            dir: game_dir.to_string_lossy().into_owned(),
            arch: arch.to_string(),
            files: installed,
        });
    });
    Ok(label)
}

/// Remove somente os arquivos DXVK gravados pelo Prisma cujo SHA-256 ainda confere.
pub fn remove_dxvk(exe: &str) -> Result<usize, String> {
    let k = key_of(exe);
    let Some(inst) = with_store(|st| st.games.get(&k).and_then(|g| g.dxvk.clone())) else {
        return Ok(0);
    };
    let (removed, skipped) = remove_dxvk_files(&inst)?;
    mutate_store(|st| {
        if let Some(entry) = st.games.get_mut(&k) {
            entry.dxvk = None;
        }
    });
    if skipped > 0 {
        return Err(tr("Removidos {} arquivos; {} foram alterados fora do Prisma e mantidos.").replacen("{}", &removed.to_string(), 1).replacen("{}", &skipped.to_string(), 1));
    }
    Ok(removed)
}

fn remove_dxvk_files(inst: &DxvkInstall) -> Result<(usize, usize), String> {
    let dir = Path::new(&inst.dir);
    let mut removed = 0usize;
    let mut skipped = 0usize;
    for f in &inst.files {
        let p = dir.join(&f.name);
        if !p.is_file() {
            continue;
        }
        if f.sha256.is_empty() {
            skipped += 1;
            continue;
        }
        let data = std::fs::read(&p).map_err(|e| format!("{e}"))?;
        if update::sha256(&data).as_deref() != Some(f.sha256.as_str()) {
            skipped += 1;
            continue;
        }
        std::fs::remove_file(&p).map_err(|e| format!("{e}"))?;
        removed += 1;
    }
    Ok((removed, skipped))
}

fn undo_game_with(store: &mut Store, exe: &str) -> Result<(), String> {
    let k = key_of(exe);
    let cur = store.games.get(&k).cloned().unwrap_or_default();
    let mut first_err: Option<String> = None;
    let mut file_restored = cur.file_backup.is_none();
    if let Some(b) = &cur.file_backup {
        match restore_file_backup(b) {
            Ok(()) => file_restored = true,
            Err(e) => {
                first_err.get_or_insert(e);
            }
        }
    }
    let mut dxvk_cleared = cur.dxvk.is_none();
    if let Some(d) = &cur.dxvk {
        match remove_dxvk_files(d) {
            Ok((_, 0)) => dxvk_cleared = true,
            Ok((_, _)) => {
                // Os arquivos gerenciados intactos já saíram; os restantes foram modificados pelo usuário.
                dxvk_cleared = true;
                first_err.get_or_insert_with(|| tr("Alguns arquivos DXVK foram alterados fora do Prisma e mantidos.").into_owned());
            }
            Err(e) => {
                // Falha de E/S (ex.: DLL presa com o jogo aberto): preserva `entry.dxvk` no diário.
                first_err.get_or_insert(e);
            }
        }
    }
    if first_err.is_none() {
        if let Some(entry) = store.games.get_mut(&k) {
            if let Some(ap) = entry.auto_profile.as_mut() {
                // Preserva o snapshot do perfil automático (Medidor/Energia/Fullscreenizer ainda precisam do Desfazer).
                ap.engine_touched = false;
                entry.launch_arg.clear();
                entry.ue = UeOpts::default();
                entry.unity = UnityOpts::default();
                entry.file_backup = None;
                entry.dxvk = None;
                entry.baseline = None;
            } else {
                store.games.remove(&k);
            }
        }
    } else if let Some(entry) = store.games.get_mut(&k) {
        entry.launch_arg.clear();
        if file_restored {
            entry.ue = UeOpts::default();
            entry.unity = UnityOpts::default();
            entry.file_backup = None;
            if let Some(ap) = entry.auto_profile.as_mut() {
                ap.engine_touched = false;
            }
        }
        if dxvk_cleared {
            entry.dxvk = None;
        }
    }
    match first_err {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// Desfaz todos os ajustes de Engine do jogo (`Engine.ini`/`boot.config`, DXVK e launch args).
pub fn undo_game(exe: &str) -> Result<(), String> {
    mutate_store(|st| undo_game_with(st, exe))
}

// ---------- Comparativo `Antes → Depois` via `gamelog` ----------

pub fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn parse_f32_prefix(s: &str) -> Option<f32> {
    let tok = s.trim().split_whitespace().next()?;
    tok.replace(',', ".").trim_end_matches('%').parse::<f32>().ok()
}

/// Fallback para `resumo.txt` antigo sem `metrics.json` (aceita chaves em qualquer idioma do Prisma).
pub fn parse_resumo_metrics(text: &str, ts_unix: u64) -> Option<SessionMetric> {
    let fps_keys: Vec<String> = every("FPS médio").map(str::to_string).collect();
    let low1_keys: Vec<String> = every("1% low").map(str::to_string).collect();
    let low01_keys: Vec<String> = every("0,1% low").map(str::to_string).collect();
    let spike_keys: Vec<String> = every("Engasgos").map(str::to_string).collect();
    let dur_keys: Vec<String> = every("Duração").map(str::to_string).collect();
    let mut m = SessionMetric { ts_unix, ..Default::default() };
    let mut got_fps = false;
    for raw in text.lines() {
        let Some((k, v)) = raw.split_once(':') else { continue };
        let k = k.trim();
        let v = v.trim();
        if fps_keys.iter().any(|x| x.eq_ignore_ascii_case(k)) {
            if let Some(n) = parse_f32_prefix(v) {
                m.fps_avg = n;
                got_fps = true;
            }
        } else if low1_keys.iter().any(|x| x.eq_ignore_ascii_case(k)) {
            if let Some(n) = parse_f32_prefix(v) {
                m.low1 = n;
            }
        } else if low01_keys.iter().any(|x| x.eq_ignore_ascii_case(k)) {
            if let Some(n) = parse_f32_prefix(v) {
                m.low01 = n;
            }
        } else if spike_keys.iter().any(|x| x.eq_ignore_ascii_case(k)) {
            if let Some(n) = v.split_whitespace().next().and_then(|t| t.parse::<u32>().ok()) {
                m.spikes = n;
            }
            if let Some(p) = v.split('(').nth(1).and_then(|r| r.split('%').next()).and_then(parse_f32_prefix) {
                m.stutter_pct = p;
            }
        } else if dur_keys.iter().any(|x| x.eq_ignore_ascii_case(k)) {
            if let Some(n) = v.split_whitespace().next().and_then(|t| t.parse::<u32>().ok()) {
                m.duration_s = n;
            }
        }
    }
    got_fps.then_some(m)
}

pub fn latest_metric(exe: &str) -> Option<SessionMetric> {
    latest_metric_in(&crate::sys::gamelog::root(), exe)
}

/// Lê até as últimas `max` sessões gravadas do jogo, da mais recente para a mais antiga.
pub fn recent_metrics(exe: &str, max: usize) -> Vec<SessionMetric> {
    recent_metrics_in(&crate::sys::gamelog::root(), exe, max)
}

/// Confere prefixo de carimbo `YYYY-MM-DD ` (ou `YYYY-MM-DD_`), impedindo `doom.exe` de casar com `doom eternal 2026-...`.
fn is_log_stamp(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 10
        && b[0..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'-'
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[7] == b'-'
        && b[8..10].iter().all(u8::is_ascii_digit)
        && (b.len() == 10 || b[10] == b' ' || b[10] == b'_')
}

pub fn recent_metrics_in(root: &Path, exe: &str, max: usize) -> Vec<SessionMetric> {
    if max == 0 {
        return Vec::new();
    }
    let stem = crate::sys::gamelog::exe_stem(exe).to_ascii_lowercase();
    if stem.is_empty() {
        return Vec::new();
    }
    let prefix = format!("{stem} ");
    let Ok(rd) = std::fs::read_dir(root) else { return Vec::new() };
    let mut dirs: Vec<(u64, PathBuf)> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_ascii_lowercase();
            let ok = e.file_type().is_ok_and(|t| t.is_dir())
                && name.strip_prefix(&prefix).is_some_and(is_log_stamp);
            if !ok {
                return None;
            }
            let p = e.path();
            let ts = std::fs::metadata(p.join("metrics.json"))
                .or_else(|_| std::fs::metadata(p.join("resumo.txt")))
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            Some((ts, p))
        })
        .collect();
    dirs.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    let mut out = Vec::with_capacity(max.min(dirs.len()));
    for (ts, dir) in dirs {
        if let Ok(raw) = std::fs::read_to_string(dir.join("metrics.json")) {
            if let Ok(mut m) = serde_json::from_str::<SessionMetric>(&raw) {
                if m.ts_unix == 0 {
                    m.ts_unix = ts;
                }
                if m.fps_avg > 0.0 {
                    out.push(m);
                    if out.len() >= max {
                        break;
                    }
                    continue;
                }
            }
        }
        if let Ok(raw) = std::fs::read_to_string(dir.join("resumo.txt")) {
            if let Some(m) = parse_resumo_metrics(&raw, ts) {
                out.push(m);
                if out.len() >= max {
                    break;
                }
            }
        }
    }
    out.sort_by(|a, b| b.ts_unix.cmp(&a.ts_unix));
    out
}

pub fn latest_metric_in(root: &Path, exe: &str) -> Option<SessionMetric> {
    recent_metrics_in(root, exe, 1).into_iter().next()
}

/// Tendência entre a sessão mais recente (`sessions[0]`) e a anterior (`sessions[1]`).
pub fn session_trend(sessions: &[SessionMetric]) -> SessionTrend {
    if sessions.len() < 2 {
        return SessionTrend::Single;
    }
    let newest = &sessions[0];
    let prev = &sessions[1];
    let low_delta = newest.low1 - prev.low1;
    let stutter_drop = prev.stutter_pct - newest.stutter_pct;
    if low_delta <= -2.0 || stutter_drop <= -0.5 {
        SessionTrend::Attention
    } else if low_delta >= 1.5 || stutter_drop >= 0.3 || (newest.spikes < prev.spikes && low_delta >= -0.5) {
        SessionTrend::Improved
    } else {
        SessionTrend::Stable
    }
}

/// Devolve `(antes, depois)` quando já existe um registro de sessão posterior à referência salva.
#[allow(dead_code)]
pub fn before_after(exe: &str) -> Option<(SessionMetric, SessionMetric)> {
    before_after_in(&crate::sys::gamelog::root(), exe)
}

#[allow(dead_code)]
pub fn before_after_in(root: &Path, exe: &str) -> Option<(SessionMetric, SessionMetric)> {
    let base = get(exe).baseline?;
    let after = latest_metric_in(root, exe)?;
    (after.ts_unix > base.ts_unix).then_some((base, after))
}

/// Formata o delta `Antes → Depois` e indica se melhorou (`true`) ou piorou (`false`).
pub fn format_before_after(before: &SessionMetric, after: &SessionMetric) -> (String, bool) {
    let low_gain = after.low1 - before.low1;
    let stutter_drop = before.stutter_pct - after.stutter_pct;
    let improved = low_gain >= -0.5 && (low_gain >= 1.5 || stutter_drop >= 0.3 || after.spikes < before.spikes);
    let text = tr("Antes → Depois: 1% low {} → {} FPS · Engasgos {}% → {}%")
        .replacen("{}", &format!("{:.0}", before.low1), 1)
        .replacen("{}", &format!("{:.0}", after.low1), 1)
        .replacen("{}", &format!("{:.1}", before.stutter_pct), 1)
        .replacen("{}", &format!("{:.1}", after.stutter_pct), 1);
    (text, improved)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("prisma-engopt-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn fake_pe(is_64: bool) -> Vec<u8> {
        let mut b = vec![0u8; 0x90];
        b[0] = b'M';
        b[1] = b'Z';
        b[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        b[0x80..0x84].copy_from_slice(b"PE\0\0");
        let mach: u16 = if is_64 { 0x8664 } else { 0x014C };
        b[0x84..0x86].copy_from_slice(&mach.to_le_bytes());
        b
    }

    #[test]
    fn ue_engine_ini_patch_preserves_other_sections_and_reverts_cleanly() {
        let orig = "[Core.System]\r\nPaths=../../../Engine/Content\r\n\r\n[SystemSettings]\r\nr.BloomQuality=3\r\nr.Streaming.PoolSize=1000\r\n";
        let opts = UeOpts { pool_mb: 1, allow_tearing: true, async_limit: true, gc_interval: false, placebos_cleaned: false };
        let patched = patch_ue_engine_ini(orig, &opts, recommended_pool_mb(12 * 1024 * 1024 * 1024));
        assert!(patched.contains("[Core.System]"));
        assert!(patched.contains("r.BloomQuality=3"));
        assert!(patched.contains("r.Streaming.PoolSize=4096"));
        assert!(patched.contains("r.Streaming.LimitPoolSizeToVRAM=1"));
        assert!(patched.contains("r.D3D12.AllowTearing=1"));
        assert!(patched.contains("s.AsyncLoadingTimeLimit=2.0"));
        assert!(!patched.contains("r.Streaming.PoolSize=1000"));
        assert!(!patched.contains("gc.TimeBetweenPurgingPendingKillObjects"));

        let cleared = patch_ue_engine_ini(&patched, &UeOpts::default(), 4096);
        assert!(cleared.contains("r.BloomQuality=3"));
        assert!(!cleared.contains("r.Streaming.PoolSize"));
        assert!(!cleared.contains("r.D3D12.AllowTearing"));
    }

    #[test]
    fn ue_placebo_detector_and_cleaner() {
        let sample = "[SystemSettings]\r\nr.CreateShadersOnLoad=1\r\nr.OneFrameThreadLag=0\r\nr.Streaming.PoolSize=4096\r\n-USEALLAVAILABLECORES\r\n";
        let hits = scan_ue_placebos(sample);
        assert_eq!(hits.len(), 3);
        let (clean, n) = strip_ue_placebos(sample);
        assert_eq!(n, 3);
        assert!(clean.contains("r.Streaming.PoolSize=4096"));
        assert!(scan_ue_placebos(&clean).is_empty());
        // r.OneFrameThreadLag=1 é o padrão seguro da UE e não deve ser marcado como placebo.
        assert!(scan_ue_placebos("[SystemSettings]\nr.OneFrameThreadLag=1\n").is_empty());
    }

    #[test]
    fn unity_boot_config_patch_preserves_game_keys_and_reverts() {
        let orig = "hdr-display-enabled=1\nscripting-runtime-version=latest\ngc-max-time-slice=10\n";
        let opts = UnityOpts { gc_slice_ms: 3, gfx_jobs: 2, job_workers: 1 };
        let patched = patch_unity_boot_config(orig, &opts, 7);
        assert!(patched.contains("hdr-display-enabled=1"));
        assert!(patched.contains("scripting-runtime-version=latest"));
        assert!(patched.contains("gc-max-time-slice=3"));
        assert!(!patched.contains("gc-max-time-slice=10"));
        assert!(patched.contains("gfx-enable-gfx-jobs=1"));
        assert!(patched.contains("gfx-enable-native-gfx-jobs=1"));
        assert!(patched.contains("wait-for-native-debugger=0"));
        assert!(patched.contains("job-worker-count=7"));
    }

    #[test]
    fn launch_args_allowlist_and_merge_deduplicates() {
        assert!(is_allowed_launch_arg("-dx12"));
        assert!(is_allowed_launch_arg("-force-d3d12"));
        assert!(!is_allowed_launch_arg("-NoVerifyGC"));
        assert!(!is_allowed_launch_arg("& calc.exe"));
        let merged = merge_launch_args(&["-windowed".into(), "-DX12".into()], &["-dx12".into(), "-force-vulkan".into(), "-evil".into()]);
        assert_eq!(merged, vec!["-windowed", "-DX12", "-force-vulkan"]);
    }

    #[test]
    fn pe_architecture_detection_64_vs_32() {
        assert_eq!(pe_is_64bit_bytes(&fake_pe(true)), Some(true));
        assert_eq!(pe_is_64bit_bytes(&fake_pe(false)), Some(false));
        assert_eq!(pe_is_64bit_bytes(b"not a pe"), None);
    }

    #[test]
    fn dxvk_install_blocks_anticheat_and_foreign_dll_and_reverts_by_sha256() {
        let root = temp_dir("dxvk");
        let game = root.join("game");
        let cache = root.join("cache");
        std::fs::create_dir_all(&game).unwrap();
        std::fs::create_dir_all(cache.join("x64")).unwrap();
        let exe = game.join("mygame.exe");
        std::fs::write(&exe, fake_pe(true)).unwrap();
        std::fs::write(cache.join("x64").join("d3d11.dll"), fake_pe(true)).unwrap();
        std::fs::write(cache.join("x64").join("dxgi.dll"), fake_pe(true)).unwrap();
        std::fs::write(
            cache.join(DXVK_MANIFEST),
            r#"{"variant":"DXVK-GPLAsync","version":"v2.6.2-1","has_x64":true,"has_x32":false}"#,
        )
        .unwrap();

        // Anti-cheat bloqueado.
        assert!(install_dxvk_with("mygame.exe", &exe, &cache, true).is_err());
        assert!(!game.join("d3d11.dll").exists());

        // DLL de terceiros existente nunca é sobrescrita.
        std::fs::write(game.join("dxgi.dll"), b"reshade").unwrap();
        assert!(install_dxvk_with("mygame.exe", &exe, &cache, false).is_err());
        assert_eq!(std::fs::read(game.join("dxgi.dll")).unwrap(), b"reshade");
        std::fs::remove_file(game.join("dxgi.dll")).unwrap();

        // Instalação limpa e remoção verificada por SHA-256.
        let inst = DxvkInstall {
            variant: "DXVK-GPLAsync".into(),
            version: "v2.6.2-1".into(),
            dir: game.to_string_lossy().into_owned(),
            arch: "x64".into(),
            files: vec![
                ManagedFile { name: "d3d11.dll".into(), sha256: sha256_file(&cache.join("x64").join("d3d11.dll")).unwrap() },
                ManagedFile { name: "dxgi.dll".into(), sha256: sha256_file(&cache.join("x64").join("dxgi.dll")).unwrap() },
            ],
        };
        std::fs::copy(cache.join("x64").join("d3d11.dll"), game.join("d3d11.dll")).unwrap();
        std::fs::copy(cache.join("x64").join("dxgi.dll"), game.join("dxgi.dll")).unwrap();
        // Simula usuário trocando dxgi.dll externamente e uma entrada com hash vazio (fail-closed): só d3d11.dll sai.
        std::fs::write(game.join("dxgi.dll"), b"mod-externo").unwrap();
        std::fs::write(game.join("dxvk.conf"), b"user-conf").unwrap();
        let mut inst = inst;
        inst.files.push(ManagedFile { name: "dxvk.conf".into(), sha256: String::new() });
        let (rem, skip) = remove_dxvk_files(&inst).unwrap();
        assert_eq!((rem, skip), (1, 2));
        assert!(!game.join("d3d11.dll").exists());
        assert!(game.join("dxgi.dll").exists());
        assert!(game.join("dxvk.conf").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ue_placebo_clean_and_opts_compose_in_both_orders_and_keep_external_edits() {
        let root = temp_dir("compose");
        let ini = root.join("Engine.ini");
        let initial = "[SystemSettings]\r\nr.CreateShadersOnLoad=1\r\nr.BloomQuality=3\r\n";
        std::fs::write(&ini, initial).unwrap();
        let mut store = Store::default();

        // Ordem 1: aplicar opção UE -> depois limpar placebos (mantém a opção UE!).
        let opts1 = UeOpts { pool_mb: 4096, allow_tearing: true, async_limit: false, gc_interval: false, placebos_cleaned: false };
        let s1 = opts1.clone();
        apply_file_patch_with(&mut store, "g.exe", &ini, None, |b| render_ue_ini(b, &opts1, 4096).0, |e| e.ue = s1).unwrap();
        let mut opts2 = store.games["g.exe"].ue.clone();
        opts2.placebos_cleaned = true;
        let s2 = opts2.clone();
        apply_file_patch_with(&mut store, "g.exe", &ini, None, |b| render_ue_ini(b, &opts2, 4096).0, |e| e.ue = s2).unwrap();
        let after_clean = std::fs::read_to_string(&ini).unwrap();
        assert!(after_clean.contains("r.Streaming.PoolSize=4096"));
        assert!(after_clean.contains("r.D3D12.AllowTearing=1"));
        assert!(!after_clean.contains("r.CreateShadersOnLoad"));

        // Ordem 2: alterar outra opção UE depois -> placebos continuam limpos!
        let mut opts3 = store.games["g.exe"].ue.clone();
        opts3.async_limit = true;
        let s3 = opts3.clone();
        apply_file_patch_with(&mut store, "g.exe", &ini, None, |b| render_ue_ini(b, &opts3, 4096).0, |e| e.ue = s3).unwrap();
        let after_more = std::fs::read_to_string(&ini).unwrap();
        assert!(after_more.contains("s.AsyncLoadingTimeLimit=2.0"));
        assert!(!after_more.contains("r.CreateShadersOnLoad"));

        // Edição manual externa seguida de mudança no Prisma -> undo restaura a edição manual, nunca o original velho!
        let manual = format!("{after_more}r.UserCustom=7\r\n");
        std::fs::write(&ini, &manual).unwrap();
        let mut opts4 = store.games["g.exe"].ue.clone();
        opts4.gc_interval = true;
        let s4 = opts4.clone();
        apply_file_patch_with(&mut store, "g.exe", &ini, None, |b| render_ue_ini(b, &opts4, 4096).0, |e| e.ue = s4).unwrap();
        assert!(undo_game_with(&mut store, "g.exe").is_ok());
        let restored = std::fs::read_to_string(&ini).unwrap();
        assert!(restored.contains("r.UserCustom=7"), "edição manual externa foi preservada no undo");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn undo_keeps_dxvk_journal_when_dll_cannot_be_removed() {
        let root = temp_dir("undolock");
        let dll = root.join("d3d11.dll");
        std::fs::write(&dll, b"dxvk-bytes").unwrap();
        let hash = sha256_file(&dll).unwrap();
        let mut store = Store::default();
        store.games.insert(
            "locked.exe".into(),
            GameOpt {
                dxvk: Some(DxvkInstall {
                    variant: "DXVK".into(),
                    version: "v2.6".into(),
                    dir: root.to_string_lossy().into_owned(),
                    arch: "x64".into(),
                    files: vec![ManagedFile { name: "d3d11.dll".into(), sha256: hash }],
                }),
                ..Default::default()
            },
        );
        // Trava o arquivo (share_mode 1 = leitura compartilhada, sem delete, como LoadLibrary com jogo aberto).
        use std::os::windows::fs::OpenOptionsExt;
        let _hold = std::fs::OpenOptions::new().read(true).share_mode(1).open(&dll).unwrap();
        assert!(undo_game_with(&mut store, "locked.exe").is_err());
        assert!(store.games.get("locked.exe").and_then(|g| g.dxvk.as_ref()).is_some(), "diário DXVK preservado enquanto a DLL estiver presa");
        drop(_hold);
        // Também testa share_mode(0) (bloqueio exclusivo de leitura).
        let _hold0 = std::fs::OpenOptions::new().read(true).share_mode(0).open(&dll).unwrap();
        assert!(undo_game_with(&mut store, "locked.exe").is_err());
        assert!(store.games.get("locked.exe").and_then(|g| g.dxvk.as_ref()).is_some());
        drop(_hold0);
        assert!(undo_game_with(&mut store, "locked.exe").is_ok());
        assert!(!dll.exists());
        assert!(!store.games.contains_key("locked.exe"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn journal_undo_refuses_overwrite_after_external_edit() {
        let root = temp_dir("undo");
        let ini = root.join("Engine.ini");
        std::fs::write(&ini, "orig=1\n").unwrap();
        let applied = "orig=1\nr.D3D12.AllowTearing=1\n";
        std::fs::write(&ini, applied).unwrap();
        let backup = FileBackup {
            path: ini.to_string_lossy().into_owned(),
            existed: true,
            original: "orig=1\n".into(),
            applied_sha256: sha256_str(applied),
        };
        // Edição manual externa impede clobber.
        std::fs::write(&ini, "custom-user-edit=1\n").unwrap();
        assert!(restore_file_backup(&backup).is_err());
        assert_eq!(std::fs::read_to_string(&ini).unwrap(), "custom-user-edit=1\n");

        // Intacto: restaura exatamente o original.
        std::fs::write(&ini, applied).unwrap();
        assert!(restore_file_backup(&backup).is_ok());
        assert_eq!(std::fs::read_to_string(&ini).unwrap(), "orig=1\n");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn before_after_metrics_from_gamelog_json_and_resumo() {
        let root = temp_dir("metrics");
        let s1 = root.join("eldenring 2026-12-10 10-00-00");
        let s2 = root.join("eldenring 2026-12-11 10-00-00");
        std::fs::create_dir_all(&s1).unwrap();
        std::fs::create_dir_all(&s2).unwrap();
        std::fs::write(s1.join("resumo.txt"), "FPS médio: 78.4\n1% low: 46.2\n0,1% low: 31.0\nEngasgos: 14 (3.40% do tempo)\n").unwrap();
        let m1 = parse_resumo_metrics(&std::fs::read_to_string(s1.join("resumo.txt")).unwrap(), 100).unwrap();
        assert!((m1.fps_avg - 78.4).abs() < 0.1);
        assert!((m1.low1 - 46.2).abs() < 0.1);
        assert_eq!(m1.spikes, 14);
        assert!((m1.stutter_pct - 3.4).abs() < 0.05);

        let m2 = SessionMetric { ts_unix: 200, fps_avg: 82.0, low1: 71.0, low01: 60.0, stutter_pct: 0.4, spikes: 2, ..Default::default() };
        std::fs::write(s2.join("metrics.json"), serde_json::to_string(&m2).unwrap()).unwrap();
        let latest = latest_metric_in(&root, "eldenring.exe").unwrap();
        assert_eq!(latest.ts_unix, 200);
        assert!((latest.low1 - 71.0).abs() < 0.1);
        // Prefixo curto não pode casar com outro jogo (ex.: `doom.exe` não pode ler pasta de `doom eternal`).
        let sequel = root.join("doom eternal 2026-12-11 10-00-00");
        std::fs::create_dir_all(&sequel).unwrap();
        std::fs::write(sequel.join("metrics.json"), serde_json::to_string(&m2).unwrap()).unwrap();
        assert!(latest_metric_in(&root, "doom.exe").is_none());
        assert!(latest_metric_in(&root, "EldenRing.EXE").is_some());
        let (msg, improved) = format_before_after(&m1, &latest);
        assert!(improved);
        assert!(msg.contains("46") && msg.contains("71"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ue_engine_ini_finder_detects_localappdata_and_portable() {
        let root = temp_dir("findue");
        let game_exe = root.join("GameRoot").join("MyProj").join("Binaries").join("Win64").join("MyProj-Win64-Shipping.exe");
        std::fs::create_dir_all(game_exe.parent().unwrap()).unwrap();
        std::fs::write(&game_exe, b"").unwrap();
        let la = root.join("LocalAppData");
        let ini = la.join("MyProj").join("Saved").join("Config").join("Windows").join("Engine.ini");
        std::fs::create_dir_all(ini.parent().unwrap()).unwrap();
        std::fs::write(&ini, "[SystemSettings]\n").unwrap();
        assert_eq!(find_ue_engine_ini_in(&game_exe, Some(&la)), Some(ini));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pe_is_64bit_reads_4kb_stack_and_seeks_large_offset() {
        let root = temp_dir("pe4k");
        let small = root.join("small64.exe");
        std::fs::write(&small, fake_pe(true)).unwrap();
        assert_eq!(pe_is_64bit(&small), Some(true));

        let small32 = root.join("small32.exe");
        std::fs::write(&small32, fake_pe(false)).unwrap();
        assert_eq!(pe_is_64bit(&small32), Some(false));

        // Cabeçalho PE além de 4096 bytes (ex.: stub grande em 0x1800) exige seek seguro.
        let mut big = vec![0u8; 0x2000];
        big[0] = b'M';
        big[1] = b'Z';
        big[0x3C..0x40].copy_from_slice(&0x1800u32.to_le_bytes());
        big[0x1800..0x1804].copy_from_slice(b"PE\0\0");
        big[0x1804..0x1806].copy_from_slice(&0x8664u16.to_le_bytes());
        let big_p = root.join("big64.exe");
        std::fs::write(&big_p, &big).unwrap();
        assert_eq!(pe_is_64bit(&big_p), Some(true));

        let bad = root.join("bad.exe");
        std::fs::write(&bad, b"MZ\x00\x00").unwrap();
        assert_eq!(pe_is_64bit(&bad), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn new_ue_placebos_and_gameusersettings_fps_conflict() {
        // r.FinishCurrentFrame=0 (ou 0.0 / comentário) e r.Streaming.FullyLoadUsedTextures=0 são seguros.
        assert!(scan_ue_placebos("[SystemSettings]\nr.FinishCurrentFrame=0.0 ; ok\nr.Streaming.FullyLoadUsedTextures=0 # ok\n").is_empty());
        let bad = "[SystemSettings]\r\nr.FinishCurrentFrame=1\r\nr.Streaming.FullyLoadUsedTextures=1\r\nr.BloomQuality=3\r\n";
        let hits = scan_ue_placebos(bad);
        assert_eq!(hits.len(), 2);
        let (clean, n) = strip_ue_placebos(bad);
        assert_eq!(n, 2);
        assert!(clean.contains("r.BloomQuality=3"));
        assert!(scan_ue_placebos(&clean).is_empty());

        // Detector de conflito `FrameRateLimit` no GameUserSettings.ini
        assert_eq!(parse_ue_fps_cap("[/Script/Engine.GameUserSettings]\nFrameRateLimit=0.000000\n"), None);
        assert_eq!(parse_ue_fps_cap("[/Script/Engine.GameUserSettings]\nFrameRateLimit=60.000000\n"), Some(60));

        let root = temp_dir("gus");
        let exe = root.join("Proj").join("Binaries").join("Win64").join("Proj-Win64-Shipping.exe");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, b"").unwrap();
        let cfg_dir = root.join("Proj").join("Saved").join("Config").join("Windows");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        std::fs::write(cfg_dir.join("Engine.ini"), "[SystemSettings]\n").unwrap();
        std::fs::write(cfg_dir.join("GameUserSettings.ini"), "[/Script/Engine.GameUserSettings]\nFrameRateLimit=60.000000\n").unwrap();
        assert_eq!(detect_ue_fps_cap_conflict_in(&exe, None, 120), Some(60));
        assert_eq!(detect_ue_fps_cap_conflict_in(&exe, None, 60), Some(60));
        assert_eq!(detect_ue_fps_cap_conflict_in(&exe, None, 30), None);
        assert_eq!(detect_ue_fps_cap_conflict_in(&exe, None, 0), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn recent_metrics_ordering_backward_compat_and_trend() {
        let root = temp_dir("recent");
        // JSON antigo sem `dominant_cause` nem `duration_s` continua desserializando perfeitamente.
        let legacy_json = r#"{"ts_unix":100,"fps_avg":75.0,"low1":48.0,"low01":32.0,"stutter_pct":2.5,"spikes":9}"#;
        let legacy: SessionMetric = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(legacy.dominant_cause, "");
        assert_eq!(legacy.duration_s, 0);

        let s1 = root.join("mygame 2026-12-01 10-00-00");
        let s2 = root.join("mygame 2026-12-02 10-00-00");
        let s3 = root.join("mygame 2026-12-03 10-00-00");
        for s in [&s1, &s2, &s3] {
            std::fs::create_dir_all(s).unwrap();
        }
        std::fs::write(s1.join("metrics.json"), legacy_json).unwrap();
        let m2 = SessionMetric { ts_unix: 200, fps_avg: 80.0, low1: 58.0, low01: 44.0, stutter_pct: 1.2, spikes: 4, dominant_cause: "Shaders / PSO".into(), duration_s: 620 };
        let m3 = SessionMetric { ts_unix: 300, fps_avg: 84.0, low1: 68.0, low01: 55.0, stutter_pct: 0.3, spikes: 1, dominant_cause: String::new(), duration_s: 900 };
        std::fs::write(s2.join("metrics.json"), serde_json::to_string(&m2).unwrap()).unwrap();
        std::fs::write(s3.join("metrics.json"), serde_json::to_string(&m3).unwrap()).unwrap();

        let rec = recent_metrics_in(&root, "mygame.exe", 5);
        assert_eq!(rec.len(), 3);
        assert_eq!(rec[0].ts_unix, 300);
        assert_eq!(rec[1].ts_unix, 200);
        assert_eq!(rec[1].dominant_cause, "Shaders / PSO");
        assert_eq!(rec[2].ts_unix, 100);
        assert_eq!(session_trend(&rec), SessionTrend::Improved);
        assert_eq!(session_trend(&rec[..1]), SessionTrend::Single);
        // Regressão forte -> Attention
        let reg = [
            SessionMetric { ts_unix: 400, fps_avg: 70.0, low1: 42.0, low01: 30.0, stutter_pct: 3.1, spikes: 12, ..Default::default() },
            m3,
        ];
        assert_eq!(session_trend(&reg), SessionTrend::Attention);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn auto_profile_targets_respect_anticheat_and_launch_arg_engine_compat() {
        use crate::games::EngineKind;
        // Competitivo sem anti-cheat vs com anti-cheat
        let comp_open = compute_auto_profile_targets(AutoProfileKind::Competitive, 144.0, EngineKind::Unreal5, false);
        assert_eq!(comp_open.limit_mode, 2);
        assert_eq!(comp_open.swap_upgrade, Some(true));
        assert!(comp_open.ue_allow_tearing);
        let comp_ac = compute_auto_profile_targets(AutoProfileKind::Competitive, 144.0, EngineKind::Unreal5, true);
        assert_eq!(comp_ac.swap_upgrade, Some(false));
        assert!(!comp_ac.ue_allow_tearing);
        assert_eq!(comp_ac.pace_mode, None);

        // Campanha 144Hz -> sub-harmônico ÷2; 60Hz Unity -> 50 FPS
        let camp_hi = compute_auto_profile_targets(AutoProfileKind::Campaign, 144.0, EngineKind::Unreal5, false);
        assert_eq!(camp_hi.limit_fps, 72);
        assert_eq!(camp_hi.fs_auto, Some(true));
        assert!(camp_hi.ue_pool_auto);
        let camp_u = compute_auto_profile_targets(AutoProfileKind::Campaign, 60.0, EngineKind::UnityIl2Cpp, false);
        assert_eq!(camp_u.limit_fps, 50);
        assert_eq!(camp_u.unity_gc_slice_ms, 3);
        let camp_ac_ue = compute_auto_profile_targets(AutoProfileKind::Campaign, 144.0, EngineKind::Unreal5, true);
        assert!(!camp_ac_ue.ue_pool_auto);
        let camp_ac_u = compute_auto_profile_targets(AutoProfileKind::Campaign, 60.0, EngineKind::UnityIl2Cpp, true);
        assert_eq!(camp_ac_u.unity_gc_slice_ms, 0);

        // Portátil -> 40..=60 FPS + bg_eco_fps = 15 + plano repouso
        let port = compute_auto_profile_targets(AutoProfileKind::Portable, 90.0, EngineKind::Unknown, true);
        assert_eq!(port.limit_fps, 45);
        assert_eq!(port.bg_eco_fps, Some(15));
        assert_eq!(port.power_mode, 2);
        assert_eq!(port.swap_upgrade, Some(false));

        // Compatibilidade de launch_arg por engine
        assert!(is_launch_arg_for_engine("-dx12", EngineKind::Unreal5));
        assert!(!is_launch_arg_for_engine("-dx12", EngineKind::UnityIl2Cpp));
        assert!(is_launch_arg_for_engine("-force-vulkan", EngineKind::UnityMono));
        assert!(!is_launch_arg_for_engine("-force-vulkan", EngineKind::Unreal4));
        assert!(!is_launch_arg_for_engine("-dx12", EngineKind::Unknown));

        // Round-trip de AutoProfileSnapshot no JSON do store (compatível com versões anteriores)
        let mut st = Store::default();
        st.games.insert(
            "test.exe".into(),
            GameOpt {
                launch_arg: "-dx12".into(),
                auto_profile: Some(AutoProfileSnapshot {
                    profile_id: "competitive".into(),
                    meter: MeterSnap { existed: true, limit_mode: 2, limit_fps: 90, ..Default::default() },
                    ..Default::default()
                }),
                ..Default::default()
            },
        );
        let ser = serde_json::to_string(&st).unwrap();
        let back: Store = serde_json::from_str(&ser).unwrap();
        assert_eq!(back.games["test.exe"].auto_profile.as_ref().unwrap().meter.limit_fps, 90);
        assert!(back.games["test.exe"].is_adjusted());

        // `is_adjusted_in` (mesma lógica sem clone de `is_adjusted_fast`) e `undo_game_with` preservando `auto_profile`
        assert!(is_adjusted_in(&st, "TEST.EXE"));
        assert!(!is_adjusted_in(&st, "other.exe"));
        st.games.get_mut("test.exe").unwrap().auto_profile.as_mut().unwrap().engine_touched = true;
        assert!(undo_game_with(&mut st, "test.exe").is_ok());
        assert!(!is_adjusted_in(&st, "test.exe"));
        let kept = st.games.get("test.exe").and_then(|g| g.auto_profile.as_ref()).expect("auto_profile preservado após undo de engine");
        assert!(!kept.engine_touched);
        assert_eq!(kept.meter.limit_fps, 90);
    }
}

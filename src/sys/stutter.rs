//! Radar determinístico de engasgos (zero IA): correlaciona spikes de frame time com VRAM/PCIe,
//! threads nomeadas, disco, modo de apresentação (iFlip/DWM), throttle térmico/energia e periodicidade (GC Unity).

use crate::games::EngineKind;
use crate::sys::frames::PresentMode;

/// Picos acima disto (1,5 s) são tratados como tela de carregamento/pausa, fora dos engasgos de jogo.
pub const LOADING_MS: f32 = 1500.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Cause {
    ShaderPso,
    StreamingTraversal,
    UnityGc,
    VramSpill,
    DwmFallback,
    GpuQueueSat,
    ClockOscillation,
    ThermalPowerThrottle,
    CpuSingleThread,
    BackgroundCpuThief,
    VrrLfcBoundary,
    Unknown,
}

impl Cause {
    pub fn title(self) -> &'static str {
        match self {
            Self::ShaderPso => "Compilação de shaders / PSO",
            Self::StreamingTraversal => "Streaming de cenário / disco",
            Self::UnityGc => "Pausa de memória do Unity (GC)",
            Self::VramSpill => "Estouro de VRAM (troca pela PCIe)",
            Self::DwmFallback => "Queda de Flip direto (DWM)",
            Self::GpuQueueSat => "Fila da GPU saturada",
            Self::ClockOscillation => "Oscilação de clock sob limite",
            Self::ThermalPowerThrottle => "Limite térmico ou de energia da GPU",
            Self::CpuSingleThread => "Thread da CPU no limite",
            Self::BackgroundCpuThief => "Processo em segundo plano (CPU)",
            Self::VrrLfcBoundary => "Troca de faixa VRR / LFC",
            Self::Unknown => "Engasgo sem causa isolada",
        }
    }

    pub fn short_title(self) -> &'static str {
        match self {
            Self::ShaderPso => "Shaders / PSO",
            Self::StreamingTraversal => "Disco / streaming",
            Self::UnityGc => "GC do Unity",
            Self::VramSpill => "Estouro de VRAM",
            Self::DwmFallback => "Queda de Flip direto",
            Self::GpuQueueSat => "Fila da GPU cheia",
            Self::ClockOscillation => "Clock oscilando",
            Self::ThermalPowerThrottle => "Térmico / energia",
            Self::CpuSingleThread => "Thread CPU cheia",
            Self::BackgroundCpuThief => "CPU em 2º plano",
            Self::VrrLfcBoundary => "Borda VRR / LFC",
            Self::Unknown => "Sem causa isolada",
        }
    }

    /// Identificador estável em inglês/ASCII para planilhas e scripts (`engasgos.csv`).
    pub fn csv_name(self) -> &'static str {
        match self {
            Self::ShaderPso => "shader_pso",
            Self::StreamingTraversal => "streaming_traversal",
            Self::UnityGc => "unity_gc",
            Self::VramSpill => "vram_spill",
            Self::DwmFallback => "dwm_fallback",
            Self::GpuQueueSat => "gpu_queue_sat",
            Self::ClockOscillation => "clock_oscillation",
            Self::ThermalPowerThrottle => "thermal_power_throttle",
            Self::CpuSingleThread => "cpu_single_thread",
            Self::BackgroundCpuThief => "bg_cpu_thief",
            Self::VrrLfcBoundary => "vrr_lfc_boundary",
            Self::Unknown => "unknown",
        }
    }

    pub fn hint(self, engine: EngineKind) -> &'static str {
        match self {
            Self::ShaderPso if engine.is_unreal() => {
                "Na Unreal, aumente o cache de shaders no Driver NVIDIA (>= 10 GB) e ative a pré-compilação; os primeiros minutos após trocar o driver sempre recompilam."
            }
            Self::ShaderPso => "Aumente o cache de shaders no Driver NVIDIA (>= 10 GB) e ative a pré-compilação; após trocar o driver, o cache precisa aquecer de novo.",
            Self::StreamingTraversal if engine.is_unreal() => {
                "Picos de carregamento/travessia na Unreal: confira espaço livre e saúde do SSD em Diagnóstico e o orçamento de texturas/VRAM."
            }
            Self::StreamingTraversal => "Picos ligados à leitura de disco/streaming: confira espaço livre e saúde do SSD em Diagnóstico.",
            Self::UnityGc => "Padrão rítmico típico de coleta de lixo (GC) do Unity em intervalos regulares na thread principal.",
            Self::VramSpill => "A VRAM encostou no limite e transbordou pela PCIe: reduza texturas/RT e feche apps pesados em segundo plano.",
            Self::DwmFallback => "O jogo saiu de Flip direto para composto pelo Windows: feche sobreposições ou apps acelerados (navegador/Discord) por cima.",
            Self::GpuQueueSat => "GPU em 97%+ sem Reflex ou limite: ative Reflex no jogo ou limite o FPS logo abaixo da taxa sustentada.",
            Self::ClockOscillation => "O clock da GPU oscilou com o limite ligado: teste Desempenho máximo apenas no perfil deste jogo na aba Driver NVIDIA.",
            Self::ThermalPowerThrottle => "Temperatura ou limite de energia segurou o clock da GPU durante os engasgos.",
            Self::CpuSingleThread => "Uma thread do jogo saturou um núcleo com a GPU sobrando: reduzir carga de CPU (distância, multidão, RT) ajuda mais que baixar resolução.",
            Self::BackgroundCpuThief => "Um processo fora do jogo disparou uso de CPU durante os engasgos: feche atualizadores, navegadores ou antivírus pesados em segundo plano.",
            Self::VrrLfcBoundary => "O frame time cruzou o piso VRR do monitor ativando LFC (multiplicação de taxa): ative o Limitador Dinâmico ou mantenha o FPS acima do piso VRR.",
            Self::Unknown => "Veja segundos.csv e threads.csv nos instantes listados para conferir processos externos ou carga interna da engine.",
        }
    }
}

/// Resumo das threads do jogo num segundo, extraído de `GetThreadDescription` + `GetThreadTimes`.
#[derive(Clone, Copy, Default, Debug)]
pub struct ThreadLoad {
    pub top_pct: f32,
    pub shader_pct: f32,
    pub stream_pct: f32,
    pub main_pct: f32,
}

/// Classifica uma thread nomeada nos buckets relevantes para o Radar (Unreal, Unity e genéricos).
pub fn classify_thread(name: &str, pct: f32, out: &mut ThreadLoad) {
    out.top_pct = out.top_pct.max(pct);
    let low = name.to_ascii_lowercase();
    if low.is_empty() {
        return;
    }
    if low.contains("rhi") || low.contains("shader") || low.contains("pso") || low.contains("pipeline") || low.contains("compile") {
        out.shader_pct = out.shader_pct.max(pct);
    }
    if low.contains("asyncload") || low.contains("streaming") || low.contains("io_thread") || low.contains("iothread") || low.contains("pak") || low.contains("worldpartition") {
        out.stream_pct = out.stream_pct.max(pct);
    }
    if low.contains("gamethread") || low.contains("main thread") || low == "main" || low.contains("unitygfx") {
        out.main_pct = out.main_pct.max(pct);
    }
}

/// Amostra de 1 segundo usada para correlacionar engasgos no `gamelog` e ao vivo no Medidor.
#[derive(Clone, Copy, Default, Debug)]
pub struct SecondSample {
    pub t_s: f32,
    pub gpu_util: f32,
    pub gpu_mhz: u32,
    pub gpu_max_mhz: u32,
    pub gpu_reasons: u64,
    pub vram_used: u64,
    pub vram_total: u64,
    pub pcie_mb_s: f32,
    pub game_disk_mb_s: f32,
    pub present_mode: PresentMode,
    pub iflip_dropped: bool,
    pub threads: ThreadLoad,
    /// Pico de frame time visto neste segundo (usado no modo ao vivo do Medidor).
    pub worst_ms: f32,
    pub median_ms: f32,
    /// Processo externo que mais consumiu CPU neste segundo (% de 1 núcleo, PID e nome inline zero-alloc).
    pub bg_cpu_pct: f32,
    pub bg_cpu_pid: u32,
    pub bg_cpu_name: [u8; 32],
    /// Memória compartilhada usada pela GPU (MB), sinaliza spill antes de saturar 100% da VRAM dedicada.
    pub vram_shared_mb: f32,
    /// Piso real VRR do monitor via EDID (Hz; 0 = desconhecido), para detectar cruzamento de borda LFC.
    pub vrr_min_hz: f32,
}

fn fixed_str(buf: &[u8; 32]) -> &str {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    std::str::from_utf8(&buf[..end]).unwrap_or("")
}

impl SecondSample {
    pub fn set_bg_name(&mut self, name: &str) {
        self.bg_cpu_name = [0; 32];
        let mut len = 0usize;
        for ch in name.chars() {
            if ch == ',' || ch == '\n' || ch == '\r' {
                continue;
            }
            let n = ch.len_utf8();
            if len + n > self.bg_cpu_name.len() {
                break;
            }
            ch.encode_utf8(&mut self.bg_cpu_name[len..len + n]);
            len += n;
        }
    }

    pub fn bg_name(&self) -> &str {
        fixed_str(&self.bg_cpu_name)
    }
}

#[derive(Clone, Copy, Default, Debug)]
pub struct Context {
    pub engine: EngineKind,
    pub has_reflex: bool,
    pub has_limit: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Finding {
    pub cause: Cause,
    pub count: u32,
    pub worst_ms: f32,
    pub first_at_s: f32,
    /// Nome do processo externo ofensor quando `cause == Cause::BackgroundCpuThief`.
    pub offender: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpikeDetail {
    pub at_s: f32,
    pub frametime_ms: f32,
    pub cause: Cause,
    pub present_mode: PresentMode,
    pub iflip_dropped: bool,
    pub gpu_util: f32,
    pub gpu_mhz: u32,
    pub vram_pct: f32,
    pub pcie_mb_s: f32,
    pub disk_mb_s: f32,
    pub top_thread_pct: f32,
    pub shader_thread_pct: f32,
    pub stream_thread_pct: f32,
    pub main_thread_pct: f32,
    pub bg_cpu_pct: f32,
    pub bg_cpu_name: [u8; 32],
}

impl SpikeDetail {
    pub fn offender_name(&self) -> &str {
        fixed_str(&self.bg_cpu_name)
    }
}

#[derive(Clone, Default, Debug)]
pub struct Report {
    pub threshold_ms: f32,
    pub gameplay_spikes: u32,
    pub loading_hitches: u32,
    pub stutter_pct: f32,
    pub iflip_drops: u32,
    pub dominant_mode: PresentMode,
    pub findings: Vec<Finding>,
    pub spikes: Vec<SpikeDetail>,
}

/// Limiar padrão de engasgo (CapFrameX/PresentMon): > 2x mediana e pelo menos +12 ms acima da mediana.
pub fn spike_threshold(median_ms: f32) -> f32 {
    if median_ms <= 0.0 {
        return 25.0;
    }
    (median_ms * 2.0).max(median_ms + 12.0)
}

/// Encontra a amostra mais próxima dentro de +/- 1,5 s do instante do engasgo.
fn nearest<'a>(samples: &'a [SecondSample], at_s: f32) -> Option<&'a SecondSample> {
    samples
        .iter()
        .filter(|s| (s.t_s - at_s).abs() <= 1.5)
        .min_by(|a, b| (a.t_s - at_s).abs().total_cmp(&(b.t_s - at_s).abs()))
}

/// Classifica um único engasgo dado o contexto do segundo mais próximo.
pub fn classify_sample(sec: &SecondSample, ctx: Context) -> Cause {
    classify_sample_with_ms(sec, ctx, sec.worst_ms)
}

/// Classifica um único engasgo usando o `spike_ms` individual (evita que um pico maior no mesmo segundo mascare borda LFC).
pub fn classify_sample_with_ms(sec: &SecondSample, ctx: Context, spike_ms: f32) -> Cause {
    if sec.iflip_dropped {
        return Cause::DwmFallback;
    }
    let vram_ratio = if sec.vram_total > 0 { sec.vram_used as f64 / sec.vram_total as f64 } else { 0.0 };
    if (vram_ratio >= 0.92 && (sec.pcie_mb_s >= 400.0 || sec.gpu_util < 85.0))
        || (vram_ratio >= 0.85 && sec.vram_shared_mb >= 512.0 && (sec.pcie_mb_s >= 250.0 || sec.gpu_util < 85.0))
    {
        return Cause::VramSpill;
    }
    // NVML: 0x08 hw_slowdown, 0x20 sw_thermal, 0x40 hw_thermal, 0x80 power_brake.
    if sec.gpu_reasons & (0x08 | 0x20 | 0x40 | 0x80) != 0 {
        return Cause::ThermalPowerThrottle;
    }
    // Processo externo roubando CPU durante a janela de engasgo (>= 45% de 1 núcleo com GPU não saturada).
    if sec.bg_cpu_pct >= 45.0 && sec.gpu_util < 92.0 {
        return Cause::BackgroundCpuThief;
    }
    if sec.threads.shader_pct >= 35.0 || (ctx.engine.is_unreal() && sec.threads.shader_pct >= 20.0 && sec.game_disk_mb_s < 10.0) {
        return Cause::ShaderPso;
    }
    if sec.game_disk_mb_s >= 15.0 || sec.threads.stream_pct >= 35.0 {
        return Cause::StreamingTraversal;
    }
    // NVML: 0x01 idle. Oscilação de P-State sob limite ativo com clock abaixo de 78% do máximo.
    if ctx.has_limit && sec.gpu_max_mhz > 0 && sec.gpu_mhz > 0 && (sec.gpu_mhz as f32) < sec.gpu_max_mhz as f32 * 0.78 && (sec.gpu_reasons & 0x01 != 0) {
        return Cause::ClockOscillation;
    }
    if sec.threads.top_pct >= 88.0 && sec.gpu_util < 85.0 {
        return Cause::CpuSingleThread;
    }
    if !ctx.has_limit && !ctx.has_reflex && sec.gpu_util >= 97.0 {
        return Cause::GpuQueueSat;
    }
    // Cruzamento da borda LFC/VRR (frame time mediano acima do piso VRR, mas pico cruzou 1000 / vrr_min_hz).
    if sec.vrr_min_hz >= 30.0 && sec.median_ms > 0.0 {
        let lfc_ms = 1000.0 / sec.vrr_min_hz;
        if sec.median_ms < lfc_ms * 0.95 && spike_ms >= lfc_ms && spike_ms <= lfc_ms * 2.5 {
            return Cause::VrrLfcBoundary;
        }
    }
    Cause::Unknown
}

/// Detecta padrão periódico de Boehm GC em jogos Unity (intervalos regulares entre 2 s e 45 s, GPU e disco baixos).
fn unity_gc_mask(spikes: &[(f32, f32)], samples: &[SecondSample], engine: EngineKind) -> Vec<bool> {
    let mut mask = vec![false; spikes.len()];
    if !engine.is_unity() || spikes.len() < 4 {
        return mask;
    }
    // Filtra candidatos com GPU < 85% e disco < 10 MB/s.
    let cand: Vec<usize> = spikes
        .iter()
        .enumerate()
        .filter(|(_, (at, _))| nearest(samples, *at).is_none_or(|s| s.gpu_util < 85.0 && s.game_disk_mb_s < 10.0 && !s.iflip_dropped))
        .map(|(i, _)| i)
        .collect();
    if cand.len() < 4 {
        return mask;
    }
    let deltas: Vec<f32> = cand.windows(2).map(|w| spikes[w[1]].0 - spikes[w[0]].0).filter(|&d| (2.0..=45.0).contains(&d)).collect();
    if deltas.len() < 3 {
        return mask;
    }
    let mean = deltas.iter().sum::<f32>() / deltas.len() as f32;
    let var = deltas.iter().map(|d| (d - mean).powi(2)).sum::<f32>() / deltas.len() as f32;
    let cv = var.sqrt() / mean.max(0.001);
    if cv <= 0.30 {
        for idx in cand {
            mask[idx] = true;
        }
    }
    mask
}

/// Analisa todos os quadros e amostras de 1 segundo de uma sessão gravada (`gamelog.rs`).
pub fn analyze(frame_ms: &[f32], frame_at_ms: &[f32], samples: &[SecondSample], ctx: Context) -> Report {
    let mut mode_counts: std::collections::HashMap<PresentMode, u32> = std::collections::HashMap::new();
    for s in samples {
        if s.present_mode != PresentMode::Unknown {
            *mode_counts.entry(s.present_mode).or_default() += 1;
        }
    }
    let dominant_mode = mode_counts
        .into_iter()
        .max_by(|(m1, n1), (m2, n2)| n1.cmp(n2).then_with(|| (*m2 as u8).cmp(&(*m1 as u8))))
        .map_or(PresentMode::Unknown, |(m, _)| m);
    let mut out = Report { iflip_drops: samples.iter().filter(|s| s.iflip_dropped).count() as u32, dominant_mode, ..Default::default() };
    if frame_ms.is_empty() {
        return out;
    }
    let mut sorted = frame_ms.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let median = sorted[(sorted.len() - 1) / 2];
    let thr = spike_threshold(median);
    out.threshold_ms = thr;
    let mut total_ms = 0.0f32;
    let mut stutter_ms = 0.0f32;
    let mut spikes: Vec<(f32, f32)> = Vec::new();
    for (&ms, &at_ms) in frame_ms.iter().zip(frame_at_ms) {
        if ms > LOADING_MS {
            out.loading_hitches += 1;
            continue;
        }
        total_ms += ms;
        if ms > thr {
            stutter_ms += ms;
            spikes.push((at_ms / 1000.0, ms));
        }
    }
    out.gameplay_spikes = spikes.len() as u32;
    out.stutter_pct = if total_ms > 0.0 { stutter_ms / total_ms * 100.0 } else { 0.0 };
    if spikes.is_empty() {
        return out;
    }

    let gc_mask = unity_gc_mask(&spikes, samples, ctx.engine);
    let mut counts: std::collections::HashMap<Cause, (u32, f32, f32, String)> = std::collections::HashMap::new();
    let mut details = Vec::with_capacity(spikes.len());
    for (idx, &(at_s, ms)) in spikes.iter().enumerate() {
        let sec = nearest(samples, at_s);
        let cause = if gc_mask[idx] {
            Cause::UnityGc
        } else if let Some(s) = sec {
            classify_sample_with_ms(s, ctx, ms)
        } else {
            Cause::Unknown
        };
        let off_name = sec.map(|s| {
            let n = s.bg_name();
            if !n.is_empty() { n.to_string() } else if s.bg_cpu_pid != 0 { format!("pid:{}", s.bg_cpu_pid) } else { String::new() }
        }).unwrap_or_default();
        let entry = counts.entry(cause).or_insert((0, 0.0, at_s, String::new()));
        entry.0 += 1;
        if ms >= entry.1 && !off_name.is_empty() && cause == Cause::BackgroundCpuThief {
            entry.3 = off_name;
        }
        entry.1 = entry.1.max(ms);
        entry.2 = entry.2.min(at_s);
        let vram_pct = sec.filter(|s| s.vram_total > 0).map_or(0.0, |s| (s.vram_used as f64 / s.vram_total as f64 * 100.0) as f32);
        details.push(SpikeDetail {
            at_s,
            frametime_ms: ms,
            cause,
            present_mode: sec.map_or(PresentMode::Unknown, |s| s.present_mode),
            iflip_dropped: sec.is_some_and(|s| s.iflip_dropped),
            gpu_util: sec.map_or(0.0, |s| s.gpu_util),
            gpu_mhz: sec.map_or(0, |s| s.gpu_mhz),
            vram_pct,
            pcie_mb_s: sec.map_or(0.0, |s| s.pcie_mb_s),
            disk_mb_s: sec.map_or(0.0, |s| s.game_disk_mb_s),
            top_thread_pct: sec.map_or(0.0, |s| s.threads.top_pct),
            shader_thread_pct: sec.map_or(0.0, |s| s.threads.shader_pct),
            stream_thread_pct: sec.map_or(0.0, |s| s.threads.stream_pct),
            main_thread_pct: sec.map_or(0.0, |s| s.threads.main_pct),
            bg_cpu_pct: sec.map_or(0.0, |s| s.bg_cpu_pct),
            bg_cpu_name: sec.map_or([0; 32], |s| s.bg_cpu_name),
        });
    }
    let mut findings: Vec<Finding> = counts
        .into_iter()
        .map(|(cause, (count, worst_ms, first_at_s, offender))| Finding { cause, count, worst_ms, first_at_s, offender })
        .collect();
    findings.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| b.worst_ms.total_cmp(&a.worst_ms)));
    out.findings = findings;
    out.spikes = details;
    out
}

/// Resumo leve ao vivo para o Medidor completo: olha os últimos segundos com engasgo ou queda de iFlip.
#[cfg(test)]
pub fn live_cause(recent: &[SecondSample], ctx: Context) -> Option<(Cause, u32)> {
    live_cause_detail(recent, ctx).map(|(c, n, _)| (c, n))
}

/// Igual a `live_cause`, devolvendo também o nome do processo ofensor quando houver `BackgroundCpuThief`.
pub fn live_cause_detail(recent: &[SecondSample], ctx: Context) -> Option<(Cause, u32, String)> {
    let mut counts: std::collections::HashMap<Cause, (u32, f32, String)> = std::collections::HashMap::new();
    for s in recent {
        let thr = spike_threshold(s.median_ms);
        if !s.iflip_dropped && (s.worst_ms <= thr || s.worst_ms > LOADING_MS) {
            continue;
        }
        let c = classify_sample(s, ctx);
        if c != Cause::Unknown {
            let e = counts.entry(c).or_insert((0, 0.0, String::new()));
            e.0 += 1;
            e.1 = e.1.max(s.worst_ms);
            if c == Cause::BackgroundCpuThief {
                if !s.bg_name().is_empty() {
                    e.2 = s.bg_name().to_string();
                } else if s.bg_cpu_pid != 0 && e.2.is_empty() {
                    e.2 = format!("pid:{}", s.bg_cpu_pid);
                }
            }
        }
    }
    // Desempate determinístico: contagem -> pior pico ms -> prioridade da causa (menor discriminante).
    counts
        .into_iter()
        .max_by(|(c1, (n1, w1, _)), (c2, (n2, w2, _))| {
            n1.cmp(n2)
                .then_with(|| w1.total_cmp(w2))
                .then_with(|| (*c2 as u8).cmp(&(*c1 as u8)))
        })
        .map(|(c, (n, _, off))| (c, n, off))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_sec(t_s: f32) -> SecondSample {
        SecondSample { t_s, gpu_util: 70.0, gpu_mhz: 2400, gpu_max_mhz: 2500, vram_used: 6 << 30, vram_total: 12 << 30, median_ms: 8.3, ..Default::default() }
    }

    #[test]
    fn classifies_all_root_causes_and_separates_loadings() {
        // 1. VRAM spill
        let mut s = base_sec(5.0);
        s.vram_used = 11_500_000_000;
        s.vram_total = 12_000_000_000;
        s.pcie_mb_s = 1200.0;
        assert_eq!(classify_sample(&s, Context::default()), Cause::VramSpill);

        // 2. DWM fallback (iFlip drop)
        let mut s = base_sec(6.0);
        s.iflip_dropped = true;
        assert_eq!(classify_sample(&s, Context::default()), Cause::DwmFallback);

        // 3. Thermal throttle
        let mut s = base_sec(7.0);
        s.gpu_reasons = 0x20;
        assert_eq!(classify_sample(&s, Context::default()), Cause::ThermalPowerThrottle);

        // 4. Shader / PSO (RHIThread na UE5)
        let mut s = base_sec(8.0);
        classify_thread("RHIThread", 42.0, &mut s.threads);
        assert_eq!(classify_sample(&s, Context { engine: EngineKind::Unreal5, ..Default::default() }), Cause::ShaderPso);

        // 5. Streaming / Traversal (disco alto)
        let mut s = base_sec(9.0);
        s.game_disk_mb_s = 80.0;
        assert_eq!(classify_sample(&s, Context { engine: EngineKind::Unreal5, ..Default::default() }), Cause::StreamingTraversal);

        // 6. Clock oscillation sob limite
        let mut s = base_sec(10.0);
        s.gpu_mhz = 1400;
        s.gpu_max_mhz = 2500;
        s.gpu_reasons = 0x01;
        assert_eq!(classify_sample(&s, Context { has_limit: true, ..Default::default() }), Cause::ClockOscillation);

        // 7. GPU queue saturation (sem limite nem Reflex)
        let mut s = base_sec(11.0);
        s.gpu_util = 99.0;
        assert_eq!(classify_sample(&s, Context { has_limit: false, has_reflex: false, ..Default::default() }), Cause::GpuQueueSat);
        assert_eq!(classify_sample(&s, Context { has_limit: false, has_reflex: true, ..Default::default() }), Cause::Unknown);

        // 8. CPU single-thread bottleneck
        let mut s = base_sec(12.0);
        s.threads.top_pct = 94.0;
        s.gpu_util = 60.0;
        assert_eq!(classify_sample(&s, Context::default()), Cause::CpuSingleThread);

        // 9. Unity GC periódico + separação de loading (>1500 ms)
        let mut frames = vec![8.3f32; 100];
        let mut at_ms: Vec<f32> = (0..100).map(|i| i as f32 * 500.0).collect();
        // Spikes periódicos em 5 s, 15 s, 25 s, 35 s (intervalo = 10 s exact)
        for &i in &[10usize, 30, 50, 70] {
            frames[i] = 45.0;
        }
        // Um loading de 3000 ms em 45 s não deve contaminar gameplay_spikes.
        frames[90] = 3000.0;
        at_ms[90] = 45_000.0;
        let samples: Vec<SecondSample> = (0..50).map(|t| base_sec(t as f32)).collect();
        let rep = analyze(&frames, &at_ms, &samples, Context { engine: EngineKind::UnityIl2Cpp, ..Default::default() });
        assert_eq!(rep.loading_hitches, 1);
        assert_eq!(rep.gameplay_spikes, 4);
        assert_eq!(rep.findings[0].cause, Cause::UnityGc);
        assert_eq!(rep.findings[0].count, 4);
        assert_eq!(rep.spikes.len(), 4);
        assert_eq!(rep.spikes[0].cause, Cause::UnityGc);
        assert_eq!(rep.spikes[0].cause.csv_name(), "unity_gc");
        assert!((rep.spikes[0].vram_pct - 50.0).abs() < 0.5);
    }

    #[test]
    fn live_cause_picks_dominant_recent_issue() {
        let mut a = base_sec(1.0);
        a.worst_ms = 40.0;
        a.iflip_dropped = true;
        let mut b = base_sec(2.0);
        b.worst_ms = 38.0;
        b.iflip_dropped = true;
        let mut c = base_sec(3.0);
        c.worst_ms = 10.0;
        assert_eq!(live_cause(&[a, b, c], Context::default()), Some((Cause::DwmFallback, 2)));
    }

    #[test]
    fn forensic_radar_attributes_bg_cpu_thief_vram_shared_and_vrr_lfc() {
        // 1. Background CPU thief com nome exato preservado
        let mut s = base_sec(10.0);
        s.bg_cpu_pct = 68.0;
        s.bg_cpu_pid = 8888;
        s.set_bg_name("MsMpEng.exe");
        s.worst_ms = 42.0;
        assert_eq!(classify_sample(&s, Context::default()), Cause::BackgroundCpuThief);
        assert_eq!(live_cause_detail(&[s], Context::default()), Some((Cause::BackgroundCpuThief, 1, "MsMpEng.exe".into())));

        // 2. VRAM spill detectado por memória compartilhada + PCIe antes de 92% dedicada
        let mut v = base_sec(11.0);
        v.vram_used = (10.5 * (1u64 << 30) as f64) as u64; // 87.5% de 12 GB
        v.vram_total = 12 << 30;
        v.vram_shared_mb = 768.0;
        v.pcie_mb_s = 320.0;
        assert_eq!(classify_sample(&v, Context::default()), Cause::VramSpill);

        // 3. Cruzamento de borda VRR / LFC (piso 48 Hz -> 20.83 ms)
        let mut l = base_sec(12.0);
        l.vrr_min_hz = 48.0;
        l.median_ms = 14.0;
        l.worst_ms = 24.5;
        assert_eq!(classify_sample(&l, Context::default()), Cause::VrrLfcBoundary);
    }
}

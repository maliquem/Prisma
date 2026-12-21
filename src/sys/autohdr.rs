//! HDR do jogo: uma escolha por programa, com um só HDR ligado de cada vez. Auto HDR é uma chave no
//! registro do usuário, RTX HDR fica no perfil do driver NVIDIA e o HDR do Prisma vai pelo `--hdr`.

use std::collections::HashMap;
use std::path::PathBuf;

use super::reg::{self, Hive};
use crate::config::HdrGame;
use crate::pages::hdr::{knob, KNOBS};
use crate::sys::drs;
use crate::sys::inject::{
    Hdr, HdrLive, Scan, ScanExtra, HDR_FLAG_ANTI_ABL, HDR_FLAG_AUTO_KNEE, HDR_FLAG_DEBAND,
    HDR_FLAG_FSE_PROMOTE,
};

const ROOT: &str = "Software\\Microsoft\\Direct3D";
const PREFIX: &str = "Prisma ";

/// Números gravados no config. 0, 1 e 2 são os do formato antigo (padrão, forçar, desligar).
pub const DEFAULT: u8 = 0;
pub const AUTO: u8 = 1;
pub const OFF: u8 = 2;
pub const AUTO10: u8 = 3;
pub const RTX: u8 = 4;
pub const PRISMA: u8 = 5;
/// Ordem na tela, com o nome longo (aba HDR) e o curto (Medidor).
pub const MODES: [(u8, &str, &str); 6] = [
    (DEFAULT, "Padrão do Windows", "Padrão"),
    (OFF, "Desligado", "Desligado"),
    (AUTO, "Auto HDR", "Auto HDR"),
    (AUTO10, "Auto HDR 10 bits", "Auto 10 bits"),
    (RTX, "RTX HDR", "RTX HDR"),
    (PRISMA, "HDR do Prisma", "Prisma"),
];

/// Se o jogo tem HDR próprio (`HdrGame::native`). Visto: o jogo saiu em HDR com o HDR do Prisma. Não visto:
/// só saiu em SDR até agora e vira visto se sair em HDR. Sim e não: marcados à mão na aba, valem sobre o visto.
pub const NATIVE_UNKNOWN: u8 = 0;
pub const NATIVE_NOT_SEEN: u8 = 1;
pub const NATIVE_SEEN: u8 = 2;
pub const NATIVE_YES: u8 = 3;
pub const NATIVE_NO: u8 = 4;
/// Quadros em SDR até o jogo contar como não visto: uns 10 s a 60 fps, passando das telas de abertura.
const NOT_SEEN_FRAMES: u64 = 600;

/// Medidas do Analisar que o Prisma liga sozinho num buffer de 10 bits sem espaço de cor, para saber se
/// o jogo manda HDR10 sem dizer (o ELDEN RING faz isso). Duas, alternadas: só um número novo zera a soma.
pub const GUESS_SCAN: u32 = 0x5051_0000;
const GUESS_SCANS: [u32; 2] = [GUESS_SCAN, GUESS_SCAN + 1];
/// Lido como SDR, o branco do jogo chega a ~100 nits. O HDR10 lido assim fica abaixo de 65 até o sinal
/// de ~2500 nits: o ELDEN RING dá 40. Abaixo de 10 é tela escura (carregando), que não diz nada.
/// shortcut: jogo SDR que passa 600 quadros com imagem e sem nada acima de 82% do sinal passa por HDR10;
/// a aba marca "não" à mão.
const GUESS_FRAMES: u32 = 600;
const GUESS_PEAK: std::ops::Range<f32> = 10.0..65.0;

/// Se 600 quadros que o Analisar leu como SDR parecem HDR10; nada enquanto mede.
pub fn guess_pq(frames: u32, peak: f32) -> Option<bool> {
    (frames >= GUESS_FRAMES).then(|| GUESS_PEAK.contains(&peak))
}

/// Veredito do classificador multi-sinal `guess_pq` 2.0 (distingue HDR10 PQ real de cenas escuras SDR 10-bit).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PqVerdict {
    Measuring,
    Hdr10Pq,
    StableSdr,
    Inconclusive,
}

/// Classificador multi-sinal `guess_pq` 2.0:
/// combina janela de pico + mediana de luminância + concentração nos meios-tons PQ (6..50 nits falsos)
/// + entropia de Shannon do histograma + agrupamento de branco de papel da interface (UI),
/// eliminando falsos positivos em cavernas/menus escuros SDR de 10 bits.
pub fn guess_pq_v2(scan: &Scan, extra: &ScanExtra) -> PqVerdict {
    if scan.frames < GUESS_FRAMES {
        return PqVerdict::Measuring;
    }
    // Branco SDR comum ou HUD SDR branco (>55-68 nits falsos) veta HDR10 imediatamente.
    if scan.peak >= 68.0 || scan.ui >= 55.0 {
        return PqVerdict::StableSdr;
    }
    // Tela quase toda preta (carregamento / fade): não decide ainda.
    if scan.peak < 10.0 {
        return PqVerdict::Inconclusive;
    }
    // UI em HDR10 PQ (100..350 nits reais) cai agrupada em 18..44 nits quando lida como gama 2.2.
    let pq_ui = scan.ui >= 18.0 && scan.ui <= 44.0;
    let peak_ok = (12.0..65.0).contains(&scan.peak);
    let med_ok = if pq_ui { scan.med >= 2.5 } else { scan.med >= 4.0 };
    let mid_ok = if pq_ui { extra.mid_ratio >= 0.25 } else { extra.mid_ratio >= 0.35 };
    let ent_ok = extra.entropy >= 1.5 && extra.entropy <= 4.85;
    if peak_ok && med_ok && mid_ok && ent_ok {
        return PqVerdict::Hdr10Pq;
    }
    // Caverna/noite/menu escuro SDR de 10 bits: mediana baixa (<3.5 nits) e pouca energia na banda média PQ.
    if (!pq_ui && scan.med < 3.5 && extra.mid_ratio < 0.28)
        || (scan.peak >= 45.0 && extra.mid_ratio < 0.25)
        || extra.entropy > 5.0
    {
        return PqVerdict::StableSdr;
    }
    PqVerdict::Inconclusive
}

/// Decide, sobre uma amostra nova de heartbeat (1-em-120 quadros), se o quadro realmente parece HDR10 PQ
/// e merece acordar a validação completa de 600 quadros. Aplica os mesmos vetos de SDR (`ui >= 55`,
/// mediana baixa e distribuição fora da banda PQ) para evitar despertar em loop em menus/cavernas SDR escuros.
pub fn heartbeat_should_wake(scan: &Scan, extra: &ScanExtra) -> bool {
    if scan.frames == 0 || scan.peak >= 58.0 || scan.peak < 12.0 || scan.ui >= 55.0 {
        return false;
    }
    let pq_ui = scan.ui >= 18.0 && scan.ui <= 44.0;
    let med_ok = if pq_ui { scan.med >= 2.5 } else { scan.med >= 4.0 };
    let mid_ok = if pq_ui { extra.mid_ratio >= 0.25 } else { extra.mid_ratio >= 0.35 };
    let ent_ok = extra.entropy >= 1.5 && extra.entropy <= 4.85;
    med_ok && mid_ok && ent_ok
}

/// Uma passada num jogo aberto com o HDR do Prisma:
/// - Usa `guess_pq_v2` multi-sinal para classificar buffers 10-bit sem espaço de cor;
/// - Quando confirma SDR 10-bit estável, reduz o `cs` para heartbeat 1-em-120 quadros (`<0,8%` GPU);
/// - Se um batimento da NOVA geração detectar possível entrada em HDR10 (ex.: menu SDR -> gameplay HDR10), acorda e revalida.
pub fn watch(live: &HdrLive, native: u8) -> Option<u8> {
    live.set_pq(has_native(native));
    let (mode, frames) = live.native();
    let mut seen = detect(native, mode, frames);
    if live.untold() && native != NATIVE_NO && !has_native(native) {
        match live.scanning() {
            0 => {
                live.set_scan_heartbeat(false);
                live.scan_set(GUESS_SCAN);
            }
            g if GUESS_SCANS.contains(&g) => {
                if live.scan_heartbeat() {
                    // Em heartbeat 1-em-120: aguarda uma amostra nova desta geração `g` antes de decidir acordar.
                    if let Some(sc) = live.scan(g).filter(|sc| sc.frames >= 1) {
                        let ex = live.scan_extra(g).unwrap_or_default();
                        if heartbeat_should_wake(&sc, &ex) {
                            live.set_scan_heartbeat(false);
                        }
                        // Sempre gira a geração para o próximo heartbeat medir quadros frescos (sem diluir em amostras antigas).
                        live.scan_set(g ^ 1);
                    }
                    return seen;
                }
                if let Some(sc) = live.scan(g) {
                    let ex = live.scan_extra(g).unwrap_or_default();
                    let verdict = if ex.entropy > 0.0 || ex.mid_ratio > 0.0 {
                        guess_pq_v2(&sc, &ex)
                    } else {
                        match guess_pq(sc.frames, sc.peak) {
                            None => PqVerdict::Measuring,
                            Some(true) => PqVerdict::Hdr10Pq,
                            Some(false) => PqVerdict::StableSdr,
                        }
                    };
                    match verdict {
                        PqVerdict::Measuring => {}
                        PqVerdict::Hdr10Pq => {
                            live.set_scan_heartbeat(false);
                            live.scan_set(0);
                            seen = Some(NATIVE_SEEN);
                        }
                        PqVerdict::StableSdr => {
                            // Confirmação SDR estável: cai para heartbeat 1-em-120 quadros sem desperdiçar GPU.
                            live.set_scan_heartbeat(true);
                            live.scan_set(g ^ 1);
                        }
                        PqVerdict::Inconclusive => {
                            live.scan_set(g ^ 1);
                        }
                    }
                }
            }
            _ => {}
        }
    } else if GUESS_SCANS.contains(&live.scanning()) {
        live.set_scan_heartbeat(false);
        live.scan_set(0);
    }
    seen
}

// --- Persistência estendida em `hdr_extra.ini` (sem tocar em `src/config.rs`) ---

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GameExtra {
    pub deband: bool,
    pub auto_knee: bool,
    pub anti_abl: bool,
    pub black_toe: f32,
    pub abl_limit: f32,
    pub fse_promote: bool,
}

impl Default for GameExtra {
    fn default() -> Self {
        Self {
            deband: true,
            auto_knee: false,
            anti_abl: false,
            black_toe: 0.0,
            abl_limit: 200.0,
            fse_promote: false,
        }
    }
}

impl GameExtra {
    pub fn flags(&self, global_fse: bool) -> u32 {
        let mut f = 0u32;
        if self.deband {
            f |= HDR_FLAG_DEBAND;
        }
        if self.auto_knee {
            f |= HDR_FLAG_AUTO_KNEE;
        }
        if self.anti_abl {
            f |= HDR_FLAG_ANTI_ABL;
        }
        if self.fse_promote || global_fse {
            f |= HDR_FLAG_FSE_PROMOTE;
        }
        f
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExtraConfig {
    pub fse_promote: bool,
    pub dual_enabled: bool,
    pub dual_screen: String,
    pub dual_sdr_profile: String,
    pub dual_hdr_profile: String,
    pub games: HashMap<String, GameExtra>,
}

impl ExtraConfig {
    pub fn game(&self, exe: &str) -> GameExtra {
        self.games.get(&exe.to_ascii_lowercase()).copied().unwrap_or_default()
    }

    pub fn set_game(&mut self, exe: &str, g: GameExtra) {
        self.games.insert(exe.to_ascii_lowercase(), g);
    }
}

pub fn extra_path() -> PathBuf {
    crate::config::data_dir().join("hdr_extra.ini")
}

pub fn parse_extra(text: &str) -> ExtraConfig {
    let mut cfg = ExtraConfig::default();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let (k, v) = (k.trim(), v.trim());
        match k {
            "fse_promote" => cfg.fse_promote = v == "1" || v.eq_ignore_ascii_case("true"),
            "dual_enabled" => cfg.dual_enabled = v == "1" || v.eq_ignore_ascii_case("true"),
            "dual_screen" => cfg.dual_screen = v.to_string(),
            "dual_sdr_profile" => cfg.dual_sdr_profile = v.to_string(),
            "dual_hdr_profile" => cfg.dual_hdr_profile = v.to_string(),
            "game" => {
                let p: Vec<&str> = v.split('|').collect();
                if p.len() >= 6 && !p[0].is_empty() {
                    let g = GameExtra {
                        deband: p[1] != "0",
                        auto_knee: p[2] == "1",
                        anti_abl: p[3] == "1",
                        black_toe: p[4].parse::<f32>().ok().filter(|x| x.is_finite()).unwrap_or(0.0).clamp(0.0, 5.0),
                        abl_limit: p[5].parse::<f32>().ok().filter(|x| x.is_finite()).unwrap_or(200.0).clamp(80.0, 600.0),
                        fse_promote: p.get(6).is_some_and(|x| *x == "1"),
                    };
                    cfg.games.insert(p[0].to_ascii_lowercase(), g);
                }
            }
            _ => {}
        }
    }
    cfg
}

pub fn format_extra(cfg: &ExtraConfig) -> String {
    let b = |v: bool| u8::from(v);
    let mut out = format!(
        "fse_promote={}\ndual_enabled={}\ndual_screen={}\ndual_sdr_profile={}\ndual_hdr_profile={}\n",
        b(cfg.fse_promote),
        b(cfg.dual_enabled),
        cfg.dual_screen,
        cfg.dual_sdr_profile,
        cfg.dual_hdr_profile
    );
    let mut keys: Vec<&String> = cfg.games.keys().collect();
    keys.sort();
    for k in keys {
        let g = cfg.games[k];
        out.push_str(&format!(
            "game={}|{}|{}|{}|{:.3}|{:.1}|{}\n",
            k,
            b(g.deband),
            b(g.auto_knee),
            b(g.anti_abl),
            g.black_toe,
            g.abl_limit,
            b(g.fse_promote),
        ));
    }
    out
}

pub fn load_extra() -> ExtraConfig {
    std::fs::read_to_string(extra_path()).map(|s| parse_extra(&s)).unwrap_or_default()
}

pub fn save_extra(cfg: &ExtraConfig) {
    let path = extra_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = crate::config::write_safe(&path, &format_extra(cfg));
}

/// Sobrepõe as configurações estendidas (`hdr_extra.ini`) num `Hdr` pronto para envio ao gancho.
pub fn apply_extra(h: &mut Hdr, exe: &str, extra: &ExtraConfig) {
    let g = extra.game(exe);
    h.flags = g.flags(extra.fse_promote);
    h.black_toe = if g.black_toe.is_finite() { g.black_toe.clamp(0.0, 5.0) } else { 0.0 };
    h.abl_limit = if g.abl_limit.is_finite() { g.abl_limit.clamp(80.0, 600.0) } else { 200.0 };
}

pub fn has_native(n: u8) -> bool {
    n == NATIVE_SEEN || n == NATIVE_YES
}

pub fn lacks_native(n: u8) -> bool {
    n == NATIVE_NOT_SEEN || n == NATIVE_NO
}

/// O estado novo pelo que o gancho viu: saída do último quadro (`mode`, 0 SDR) e quadros desenhados.
pub fn detect(old: u8, mode: u32, frames: u64) -> Option<u8> {
    match old {
        NATIVE_SEEN | NATIVE_YES | NATIVE_NO => None,
        _ if mode != 0 => Some(NATIVE_SEEN),
        NATIVE_UNKNOWN if frames >= NOT_SEEN_FRAMES => Some(NATIVE_NOT_SEEN),
        _ => None,
    }
}

const RTX_ON: u32 = 0x00DD_48FB;
/// Liga pelo perfil, sem o app da NVIDIA; 2 é a suavização de faixas máxima.
const RTX_FLAGS: u32 = 0x0043_2F84;
/// Permite o RTX HDR nos jogos que a NVIDIA bloqueia.
const RTX_ALLOW: u32 = 0x1077_A11A;

fn text(s: &str) -> Vec<u8> {
    s.encode_utf16().chain(std::iter::once(0)).flat_map(u16::to_le_bytes).collect()
}

/// Placa NVIDIA com driver: só então o RTX HDR aparece.
pub fn nvidia() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| drs::driver_version().is_some())
}

/// Por que `apply` recusou `mode`: o driver NVIDIA só grava o RTX HDR com o Prisma como administrador.
pub fn refusal(mode: u8) -> &'static str {
    if mode == RTX && !crate::startup::is_elevated() {
        "O driver NVIDIA só aceita o RTX HDR com o Prisma aberto como administrador."
    } else {
        "Não consegui gravar a escolha."
    }
}

/// Grava a escolha. Vale na próxima vez que o jogo abrir.
pub fn apply(exe: &str, mode: u8) -> bool {
    const REG_SZ: u32 = 1;
    if nvidia() {
        let rtx = match mode {
            RTX => [(RTX_ON, Some(1)), (RTX_FLAGS, Some(2)), (RTX_ALLOW, Some(1))],
            DEFAULT => [(RTX_ON, None), (RTX_FLAGS, None), (RTX_ALLOW, None)],
            // O app da NVIDIA pode ligar o RTX HDR em tudo: o 0 no perfil do jogo desliga só neste.
            _ => [(RTX_ON, Some(0)), (RTX_FLAGS, None), (RTX_ALLOW, None)],
        };
        // O driver só aceita estas opções de quem roda como administrador. Fora do RTX HDR, gravar
        // o 0 é só proteção: sem ele a escolha vale do mesmo jeito.
        if !drs::apply(exe, &rtx) && mode == RTX {
            return false;
        }
    }
    let key = format!("{ROOT}\\{PREFIX}{exe}");
    let behavior = match mode {
        AUTO => "BufferUpgradeOverride=1",
        AUTO10 => "BufferUpgradeOverride=1;BufferUpgradeEnable10Bit=1",
        // Desligado, RTX HDR e Prisma: o Auto HDR fica de fora para não somar dois HDR.
        OFF | RTX | PRISMA => "DisableBufferUpgrade=1",
        _ => "",
    };
    if behavior.is_empty() {
        reg::delete_key(Hive::User, &key)
    } else {
        reg::write(Hive::User, &key, "Name", REG_SZ, &text(exe)) && reg::write(Hive::User, &key, "D3DBehaviors", REG_SZ, &text(behavior))
    }
}

/// Tira todas as escolhas feitas pelo Prisma na chave Direct3D.
pub fn clear_all() {
    for k in reg::subkeys(Hive::User, ROOT).iter().filter(|k| k.starts_with(PREFIX)) {
        reg::delete_key(Hive::User, &format!("{ROOT}\\{k}"));
    }
}

/// A chave geral do Auto HDR em Configurações do Windows.
pub fn global_on() -> bool {
    let key = "Software\\Microsoft\\DirectX\\UserGpuPreferences";
    reg::text(Hive::User, key, "DirectXUserGlobalSettings").is_some_and(|v| v.contains("AutoHDREnable=1"))
}

/// O que colar nas opções de inicialização da Steam: a Steam troca `%command%` pelo jogo e abre o
/// Prisma, que abre o jogo com o HDR. Nas outras escolhas o Prisma só abre o jogo.
pub fn launch_option() -> String {
    let me = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default();
    format!("\"{me}\" --hdr %command%")
}

/// `prisma.exe --hdr [--dir <pasta>] jogo.exe [argumentos]`: abre o jogo com o HDR do Prisma se ele
/// for a escolha, espera o jogo fechar (a Steam conta o tempo por este processo) e passa os ajustes ao vivo.
pub fn run_args() -> bool {
    let args: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    if args.first().map(String::as_str) != Some("--hdr") {
        return false;
    }
    if let Some((dir, exe, rest)) = parse_hdr_args(&args) {
        run(&exe, &rest, dir.as_deref());
    }
    true
}

fn parse_hdr_args(args: &[String]) -> Option<(Option<String>, String, Vec<String>)> {
    let mut it = args.iter();
    if it.next().map(String::as_str) != Some("--hdr") {
        return None;
    }
    let first = it.next()?;
    let (work_dir, exe) = if first == "--dir" {
        let dir = it.next()?.clone();
        let exe = it.next()?.clone();
        ((!dir.is_empty()).then_some(dir), exe)
    } else {
        (None, first.clone())
    };
    Some((work_dir, exe, it.cloned().collect()))
}

/// Coloca aspas ao redor de um argumento com espaço, tab ou vazio e dobra `\` finais para o parser do Windows.
// shortcut: não escapa `"` interno; `working_dir` já recusa `"` em `link.rs`.
fn quote_arg(a: &str) -> String {
    if !a.is_empty() && !a.contains([' ', '\t']) {
        return a.to_string();
    }
    let bs = a.bytes().rev().take_while(|&b| b == b'\\').count();
    format!("\"{a}{}\"", "\\".repeat(bs))
}

/// Junta os argumentos de volta numa linha de comando.
fn join(args: &[String]) -> String {
    args.iter().map(|a| quote_arg(a)).collect::<Vec<_>>().join(" ")
}

fn elevated_hdr_args(path: &str, args: &[String], working_dir: Option<&str>) -> String {
    let mut parts = vec!["--hdr".to_string()];
    if let Some(d) = working_dir.map(str::trim).filter(|d| !d.is_empty()) {
        parts.push("--dir".into());
        parts.push(d.into());
    }
    parts.push(path.into());
    parts.extend(args.iter().cloned());
    join(&parts)
}

/// A escolha do jogo `exe` (caminho ou nome) é o HDR do Prisma.
pub fn uses_prisma(cfg: &crate::config::Config, exe: &str) -> bool {
    game_hdr(cfg, &super::procs::exe_name(exe)).is_some()
}

/// A calibração da tela com este nome GDI: a mesma que a aba HDR mostra para ela.
pub fn calibrated(cfg: &crate::config::Config, gdi: &str) -> Hdr {
    let screen = super::hdr::screen_name(gdi);
    Hdr::from_profile(cfg.hdr_profiles.iter().rfind(|p| screen.as_deref() == Some(p.screen.as_str())))
}

/// Nome GDI da tela principal, onde o jogo abre.
pub fn primary_gdi() -> String {
    use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTOPRIMARY};
    super::hdr::gdi_name(unsafe { MonitorFromPoint(Default::default(), MONITOR_DEFAULTTOPRIMARY) })
}

/// O que o jogo em HDR entrega, se o Analisar mediu com ele saindo em HDR.
fn source(h: &mut Hdr, g: &HdrGame) {
    if let Some(s) = g.scan.filter(|s| s.mode != 0) {
        (h.src_peak, h.src_black, h.src_paper) = (s.peak, s.black, s.ui);
    }
}

/// Base do Automático: a calibração `cal` da tela. Jogo com HDR próprio fica sem realce dos claros (a curva
/// só leva o que ele entrega até a tela); no SDR, cena com muito branco de papel ganha menos realce.
pub fn auto_base(cal: Hdr, g: &HdrGame) -> Hdr {
    let mut h = cal;
    if has_native(g.native) || g.scan.is_some_and(|s| s.mode != 0) {
        h.boost = 0.0;
    } else if let Some(s) = g.scan {
        // Inteiro com até 2% da cena em branco de papel, 40% com 12% ou mais.
        h.boost = cal.boost * (1.0 - 0.6 * ((s.white - 0.02) / 0.10).clamp(0.0, 1.0));
    }
    source(&mut h, g);
    h
}

/// `base` com o ajuste fino por cima, dentro das faixas dos ajustes.
pub fn tuned(base: Hdr, tune: &[f32; KNOBS.len()]) -> Hdr {
    let mut h = base;
    for (i, (_, lo, hi)) in KNOBS.iter().enumerate().filter(|(i, _)| tune[*i] != 0.0) {
        let v = knob(&mut h, i);
        *v = (*v + tune[i]).clamp(*lo, *hi);
    }
    h
}

/// O ajuste fino que leva `base` a `h`.
pub fn tune_of(base: Hdr, h: Hdr) -> [f32; KNOBS.len()] {
    let (mut a, mut b) = (h, base);
    std::array::from_fn(|i| *knob(&mut a, i) - *knob(&mut b, i))
}

/// O que vale no jogo: no Manual os ajustes salvos, no Automático a base com o ajuste fino.
pub fn resolve(cal: Hdr, g: &HdrGame) -> Hdr {
    match g.prisma {
        Some(mut h) => {
            source(&mut h, g);
            h
        }
        None => tuned(auto_base(cal, g), &g.tune),
    }
}

fn game_hdr(cfg: &crate::config::Config, name: &str) -> Option<Hdr> {
    let g = cfg.hdr_games.iter().find(|g| g.exe.eq_ignore_ascii_case(name) && g.mode == PRISMA)?;
    let mut h = resolve(calibrated(cfg, &primary_gdi()), g);
    let extra = load_extra();
    apply_extra(&mut h, name, &extra);
    Some(h)
}

/// Processos de anti-cheat que só rodam com um jogo protegido aberto.
const AC_RUNNING: [&str; 4] = ["start_protected_game", "easyanticheat", "beservice", "bedaisy"];

/// Se o HDR do Prisma pode entrar no jogo `path`. O anti-cheat achado na pasta barra, a não ser que a pessoa
/// tenha marcado o jogo para ignorar (offline, mods); com um anti-cheat rodando agora, nunca.
pub fn allowed(cfg: &crate::config::Config, path: &str) -> Result<(), String> {
    let name = super::procs::exe_name(path);
    let running = super::procs::running_exes();
    if running.iter().any(|n| AC_RUNNING.iter().any(|a| n.starts_with(a))) || name.to_ascii_lowercase().starts_with(AC_RUNNING[0]) {
        return Err("anti-cheat rodando".into());
    }
    let off = cfg.hdr_games.iter().any(|g| g.ac_off && g.exe.eq_ignore_ascii_case(&name));
    if !off && crate::meter::anti_cheat(path) {
        return Err("anti-cheat detectado".into());
    }
    Ok(())
}

/// Gancho que um carregador de mods abriu com o jogo (`inject::put_native`): ele nasce sem ajustes (pico zero).
/// Passa agora e segue passando até o jogo fechar. Jogo aberto pelo Prisma já tem os ajustes e fica como está.
// shortcut: o Prisma reaberto com o jogo aberto vê o pico já gravado e não passa os ajustes ao vivo até o jogo reabrir;
// guardar os pids servidos se alguém reclamar.
pub fn adopt(cfg: &crate::config::Config, live: &crate::sys::inject::HdrLive, pid: u32, name: &str) {
    if live.get().peak != 0.0 {
        return;
    }
    let Some(hdr) = game_hdr(cfg, name) else { return };
    // Já aqui, para o próximo segundo não adotar de novo.
    live.set(&hdr);
    let name = name.to_string();
    std::thread::spawn(move || {
        if let Some(l) = crate::sys::inject::Limiter::adopt(pid) {
            crate::config::log(&format!("HDR do Prisma: {name} com o gancho do carregador de mods"));
            serve(&l, &name, hdr);
        }
    });
}

/// Teste: espera até 10 min o jogo `name` ter janela e faz o que o app faz com ele na frente (`adopt`), gravando o
/// estado do gancho a cada segundo até ele fechar.
#[cfg(debug_assertions)]
pub fn test_adopt(out: &str, name: &str) {
    use super::procs;
    let cfg = crate::config::Config::load();
    let mut log = String::new();
    for g in cfg.hdr_games.iter().filter(|g| !g.mods.is_empty()) {
        log += &format!("gancho em {}: {}
", g.mods, crate::sys::inject::put_native(&g.mods));
    }
    let found = (0..600).find_map(|_| {
        let pid = procs::top_windows().into_iter().map(procs::window_pid).find(|p| procs::image_path(*p).is_some_and(|i| procs::exe_name(&i).eq_ignore_ascii_case(name)));
        if pid.is_none() {
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
        pid
    });
    let Some(pid) = found else {
        let _ = std::fs::write(out, "o jogo não apareceu
");
        return;
    };
    let mut i = 0;
    while procs::is_alive(pid) {
        let live = crate::sys::inject::HdrLive::connect(pid);
        if let Some(live) = &live {
            adopt(&cfg, live, pid, name);
        }
        let l = crate::sys::inject::Limiter::adopt(pid);
        log += &format!("{i} s pid {pid}: gancho {} cadeias, quadros, erro {:?} saída, interface {:?} ajustes {:?}
", live.is_some(), l.as_ref().and_then(|l| l.hdr_stats()), l.as_ref().and_then(|l| l.hdr_split()), live.as_ref().map(|l| l.get()));
        let _ = std::fs::write(out, &log);
        std::thread::sleep(std::time::Duration::from_secs(1));
        i += 1;
    }
}

/// Troca para "Jogo HDR Calibrado" se o Perfil Duplo automático estiver ligado; devolve `(gdi, estava_hdr)`.
fn dual_enter_game(extra: &ExtraConfig) -> Option<(String, bool)> {
    if !extra.dual_enabled || (extra.dual_hdr_profile.is_empty() && extra.dual_sdr_profile.is_empty()) {
        return None;
    }
    let gdi = super::hdr::gdi_for_screen_name(&extra.dual_screen).unwrap_or_else(primary_gdi);
    let was_hdr = super::hdr::hdr_on(&gdi).unwrap_or(false);
    let _ = super::hdrcal::apply_dual_mode(&gdi, true, &extra.dual_sdr_profile, &extra.dual_hdr_profile);
    Some((gdi, was_hdr))
}

/// Restaura "Trabalho SDR Preciso" ao sair do jogo quando o Perfil Duplo automático foi acionado.
fn dual_leave_game(extra: &ExtraConfig, token: Option<(String, bool)>) {
    let Some((gdi, was_hdr)) = token else { return };
    if !was_hdr || !extra.dual_sdr_profile.is_empty() {
        let _ = super::hdrcal::apply_dual_mode(&gdi, false, &extra.dual_sdr_profile, &extra.dual_hdr_profile);
    }
}

/// Passa os ajustes ao vivo até o jogo fechar (observa `config.ini` e `hdr_extra.ini`).
fn serve(l: &crate::sys::inject::Limiter, name: &str, mut hdr: Hdr) {
    let path = crate::config::config_path();
    let epath = extra_path();
    let mut seen = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
    let mut eseen = std::fs::metadata(&epath).and_then(|m| m.modified()).ok();
    let live = crate::sys::inject::HdrLive::connect(l.pid);
    let pq = |cfg: &crate::config::Config| cfg.hdr_games.iter().any(|g| g.exe.eq_ignore_ascii_case(name) && has_native(g.native));
    if let Some(live) = &live {
        live.set_pq(pq(&crate::config::Config::load()));
    }
    while l.exit_code().is_none() {
        std::thread::sleep(std::time::Duration::from_millis(250));
        let now = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        let enow = std::fs::metadata(&epath).and_then(|m| m.modified()).ok();
        if now != seen || enow != eseen {
            seen = now;
            eseen = enow;
            let cfg = crate::config::Config::load();
            if let Some(live) = &live {
                live.set_pq(pq(&cfg));
            }
            if let Some(mut h) = game_hdr(&cfg, name) {
                // Preserva modo do Inspetor ativo no menu dentro do jogo ao recarregar ajustes do disco.
                if let Some(live) = &live {
                    h.inspector = live.telemetry().inspector;
                }
                if h != hdr {
                    hdr = h;
                    l.set_hdr(&hdr);
                }
            }
        }
    }
    if let Some((_, how, 0)) = l.hdr_split().filter(|_| hdr.ui >= 1.0) {
        let why = if how == crate::sys::inject::SPLIT_LATE { "passe de tela cheia depois da interface" } else { "nada desenhado no buffer depois da cena" };
        crate::config::log(&format!("HDR do Prisma: {name} sem brilho da interface separado ({why})"));
    }
}

fn exe_dir(exe: &str, working_dir: Option<&str>) -> Option<std::path::PathBuf> {
    working_dir
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| std::path::Path::new(exe).parent().filter(|p| !p.as_os_str().is_empty()).map(|p| p.to_path_buf()))
}

fn run(exe: &str, args: &[String], working_dir: Option<&str>) {
    let name = super::procs::exe_name(exe);
    let cfg = crate::config::Config::load();
    let merged = super::engine_opt::merge_launch_args(args, &super::engine_opt::launch_args_for(&name));
    let line = join(&merged);
    let swap_up = cfg.meter_games.iter().any(|g| g.exe.eq_ignore_ascii_case(&name) && g.swap_upgrade);
    let extra = load_extra();
    let dual_token = dual_enter_game(&extra);
    if let Some(hdr) = game_hdr(&cfg, &name) {
        match allowed(&cfg, exe).and_then(|_| crate::sys::inject::Limiter::launch_ex(exe, &line, Some(&hdr), working_dir, swap_up)) {
            Ok(l) => {
                serve(&l, &name, hdr);
                dual_leave_game(&load_extra(), dual_token);
                return;
            }
            Err(e) => crate::config::log(&format!("HDR do Prisma: {name} abre sem ele ({e})")),
        }
    } else if swap_up {
        match allowed(&cfg, exe).and_then(|_| crate::sys::inject::Limiter::launch_ex(exe, &line, None, working_dir, true)) {
            Ok(l) => {
                crate::config::log(&format!("Swapchain Upgrade: {name} aberto com Flip + Tearing"));
                while l.exit_code().is_none() {
                    std::thread::sleep(std::time::Duration::from_secs(1));
                }
                dual_leave_game(&load_extra(), dual_token);
                return;
            }
            Err(e) => crate::config::log(&format!("Swapchain Upgrade: {name} abre sem ele ({e})")),
        }
    }
    let mut cmd = std::process::Command::new(exe);
    cmd.args(&merged);
    if let Some(dir) = exe_dir(exe, working_dir) {
        cmd.current_dir(dir);
    }
    let _ = cmd.status();
    dual_leave_game(&load_extra(), dual_token);
}

/// "Abrir com HDR" de um jogo fora da Steam, ou o jogo que o Prisma Launcher pediu: o Prisma abre outra
/// cópia dele com `--hdr`, como usuário comum.
pub fn open(path: &str, args: &[String], working_dir: Option<&str>) -> bool {
    let Ok(me) = std::env::current_exe() else { return false };
    let me = me.display().to_string();
    let custom = working_dir.map(str::trim).filter(|d| !d.is_empty());
    let dir = exe_dir(path, custom);
    if crate::startup::is_elevated() {
        let cmdline = elevated_hdr_args(path, args, custom);
        let dir_s = dir.as_deref().map(|d| d.to_string_lossy()).unwrap_or_default();
        let ok = super::quick::run_as_user(&me, &cmdline, &dir_s, Default::default());
        if !ok {
            crate::config::log(&format!("HDR do Prisma: não consegui abrir {path} como usuário"));
        }
        return ok;
    }
    let mut cmd = std::process::Command::new(me);
    cmd.arg("--hdr");
    if let Some(d) = custom {
        cmd.args(["--dir", d]);
    }
    cmd.arg(path).args(args);
    if let Some(d) = dir {
        cmd.current_dir(d);
    }
    cmd.spawn().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::inject::Scan;

    #[test]
    fn exe_dir_skips_empty_parent_for_bare_exe() {
        assert_eq!(exe_dir("jogo.exe", None), None);
        assert_eq!(exe_dir("C:\\Games\\jogo.exe", None), Some(std::path::PathBuf::from("C:\\Games")));
        assert_eq!(exe_dir("jogo.exe", Some("  C:\\Work  ")), Some(std::path::PathBuf::from("C:\\Work")));
    }

    #[test]
    fn parses_hdr_args_with_optional_dir() {
        let s = |a: &[&str]| a.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(parse_hdr_args(&s(&["--hdr", "C:\\g\\g.exe", "-w"])), Some((None, "C:\\g\\g.exe".into(), s(&["-w"]))));
        assert_eq!(
            parse_hdr_args(&s(&["--hdr", "--dir", "C:\\pasta com espaco", "C:\\g\\g.exe", "-dx11"])),
            Some((Some("C:\\pasta com espaco".into()), "C:\\g\\g.exe".into(), s(&["-dx11"])))
        );
        assert_eq!(parse_hdr_args(&s(&["--hdr"])), None);
        assert_eq!(parse_hdr_args(&s(&["--outro", "g.exe"])), None);
    }

    #[test]
    fn formats_elevated_hdr_args_with_trailing_backslashes() {
        let s = |a: &[&str]| a.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(elevated_hdr_args("C:\\g\\g.exe", &[], None), "--hdr C:\\g\\g.exe");
        assert_eq!(
            elevated_hdr_args("C:\\My Games\\g.exe", &s(&["-w", "with space"]), Some("C:\\Program Files\\My Game\\")),
            "--hdr --dir \"C:\\Program Files\\My Game\\\\\" \"C:\\My Games\\g.exe\" -w \"with space\""
        );
        assert_eq!(
            elevated_hdr_args("C:\\g\\g.exe", &[], Some("C:\\Program Files\\My Game\\\\")),
            "--hdr --dir \"C:\\Program Files\\My Game\\\\\\\\\" C:\\g\\g.exe"
        );
        assert_eq!(
            elevated_hdr_args("C:\\g\\g.exe", &[], Some("C:\\Games\\Jogo")),
            "--hdr --dir C:\\Games\\Jogo C:\\g\\g.exe"
        );
    }

    #[test]
    fn native_detection() {
        assert_eq!(detect(NATIVE_UNKNOWN, 0, 10), None);
        assert_eq!(detect(NATIVE_UNKNOWN, 0, NOT_SEEN_FRAMES), Some(NATIVE_NOT_SEEN));
        // Não visto vira visto quando sai em HDR; marcado à mão não muda.
        assert_eq!(detect(NATIVE_NOT_SEEN, 1, 5000), Some(NATIVE_SEEN));
        assert_eq!(detect(NATIVE_NO, 2, 5000), None);
        assert_eq!(detect(NATIVE_SEEN, 0, 5000), None);
        // 10 bits sem espaço de cor: o ELDEN RING lido como SDR (pico 40) é HDR10; o DQ7R (103) é SDR.
        assert_eq!(guess_pq(100, 40.0), None);
        assert_eq!(guess_pq(GUESS_FRAMES, 40.0), Some(true));
        assert_eq!(guess_pq(GUESS_FRAMES, 103.0), Some(false));
        assert_eq!(guess_pq(GUESS_FRAMES, 2.0), Some(false));
    }

    #[test]
    fn automatic_with_tune_and_scan() {
        let cal = Hdr::from_profile(None);
        let mut g = HdrGame::default();
        assert_eq!(resolve(cal, &g), cal);
        // Ajuste fino como diferença, dentro da faixa do ajuste.
        let moved = Hdr { peak: cal.peak + 100.0, sat: 1.6, ..cal };
        g.tune = tune_of(cal, moved);
        assert_eq!(resolve(cal, &g).peak, cal.peak + 100.0);
        assert_eq!(resolve(cal, &g).sat, 1.5);
        // SDR com muito branco: menos realce. HDR medido: sem realce e com o que o jogo entrega.
        g.scan = Some(Scan { frames: 100, white: 0.5, ..Default::default() });
        assert!((auto_base(cal, &g).boost - 0.4).abs() < 1e-6);
        g.scan = Some(Scan { frames: 100, peak: 900.0, black: 0.01, ui: 220.0, mode: 1, ..Default::default() });
        let h = resolve(cal, &g);
        assert_eq!((h.boost, h.src_peak, h.src_paper), (0.0, 900.0, 220.0));
        // Manual vale como foi salvo, ainda com o que o jogo entrega.
        g.prisma = Some(Hdr { peak: 700.0, ..cal });
        assert_eq!((resolve(cal, &g).peak, resolve(cal, &g).src_peak), (700.0, 900.0));
    }

    #[test]
    fn guess_pq_v2_discriminates_dark_sdr_vs_true_hdr10_pq() {
        // 1. ELDEN RING HDR10 PQ real: pico ~42 nits falsos, mediana ~15 nits, alta concentração na banda PQ (6..50), entropia moderada.
        let pq_scene = Scan { frames: GUESS_FRAMES, peak: 42.0, med: 14.5, ui: 28.0, ..Default::default() };
        let pq_extra = ScanExtra { fall: 18.0, entropy: 3.1, mid_ratio: 0.72 };
        assert_eq!(guess_pq_v2(&pq_scene, &pq_extra), PqVerdict::Hdr10Pq);

        // 2. Cena escura HDR10 PQ de terror com HUD PQ em paper white (~30 nits falsos): ainda reconhecida como PQ.
        let dark_pq = Scan { frames: GUESS_FRAMES, peak: 34.0, med: 3.0, ui: 30.0, ..Default::default() };
        let dark_pq_ex = ScanExtra { fall: 5.0, entropy: 2.9, mid_ratio: 0.30 };
        assert_eq!(guess_pq_v2(&dark_pq, &dark_pq_ex), PqVerdict::Hdr10Pq);

        // 3. Caverna escura SDR de 10 bits: pico ~50 nits (cairia na armadilha do v1!), mas mediana baixa e sombras espalhadas!
        let dark_sdr_cave = Scan { frames: GUESS_FRAMES, peak: 50.0, med: 1.8, ui: 0.0, ..Default::default() };
        let dark_sdr_ex = ScanExtra { fall: 3.2, entropy: 5.4, mid_ratio: 0.14 };
        assert_eq!(guess_pq_v2(&dark_sdr_cave, &dark_sdr_ex), PqVerdict::StableSdr);

        // 4. Menu escuro SDR de 10 bits com texto branco SDR (UI >= 60 nits): classificado como SDR estável.
        let dark_sdr_menu = Scan { frames: GUESS_FRAMES, peak: 52.0, med: 8.0, ui: 85.0, ..Default::default() };
        let menu_ex = ScanExtra { fall: 9.0, entropy: 2.5, mid_ratio: 0.45 };
        assert_eq!(guess_pq_v2(&dark_sdr_menu, &menu_ex), PqVerdict::StableSdr);

        // 5. Cena SDR normal de 10 bits (DQ7R ~100 nits): SDR estável.
        let bright_sdr = Scan { frames: GUESS_FRAMES, peak: 102.0, med: 32.0, ui: 95.0, ..Default::default() };
        assert_eq!(guess_pq_v2(&bright_sdr, &ScanExtra { fall: 40.0, entropy: 4.1, mid_ratio: 0.50 }), PqVerdict::StableSdr);

        // 6. Menos de GUESS_FRAMES: ainda medindo.
        let early = Scan { frames: 200, ..pq_scene };
        assert_eq!(guess_pq_v2(&early, &pq_extra), PqVerdict::Measuring);
    }

    #[test]
    fn hdr_extra_ini_round_trip() {
        let mut cfg = ExtraConfig {
            fse_promote: true,
            dual_enabled: true,
            dual_screen: "LG OLED C3".into(),
            dual_sdr_profile: "sRGB_Work.icc".into(),
            dual_hdr_profile: "Prisma HDR Jogo.icc".into(),
            games: HashMap::new(),
        };
        cfg.set_game(
            "Starfield.exe",
            GameExtra { deband: true, auto_knee: true, anti_abl: true, black_toe: 1.25, abl_limit: 185.0, fse_promote: true },
        );
        let serialized = format_extra(&cfg);
        let back = parse_extra(&serialized);
        assert_eq!(back, cfg);
        let mut h = Hdr::from_profile(None);
        apply_extra(&mut h, "STARFIELD.EXE", &back);
        assert_eq!(h.flags, HDR_FLAG_DEBAND | HDR_FLAG_AUTO_KNEE | HDR_FLAG_ANTI_ABL | HDR_FLAG_FSE_PROMOTE);
        assert!((h.black_toe - 1.25).abs() < 1e-4);
        assert!((h.abl_limit - 185.0).abs() < 1e-3);

        // Valores NaN/Inf corrompidos no INI caem em padrões finitos seguros.
        let bad = parse_extra("game=corrupt.exe|1|0|1|NaN|inf|0\n");
        let g = bad.game("corrupt.exe");
        assert_eq!(g.black_toe, 0.0);
        assert_eq!(g.abl_limit, 200.0);
    }

    #[test]
    fn heartbeat_wakeup_stays_asleep_on_dark_sdr_and_wakes_on_pq() {
        // Menu escuro SDR (peak=52, ui=85): NÃO acorda o heartbeat.
        let dark_sdr_menu = Scan { frames: 1, peak: 52.0, med: 8.0, ui: 85.0, ..Default::default() };
        let menu_ex = ScanExtra { fall: 9.0, entropy: 2.5, mid_ratio: 0.45 };
        assert!(!heartbeat_should_wake(&dark_sdr_menu, &menu_ex));

        // Caverna escura SDR: NÃO acorda o heartbeat.
        let dark_sdr_cave = Scan { frames: 1, peak: 50.0, med: 1.8, ui: 0.0, ..Default::default() };
        let cave_ex = ScanExtra { fall: 3.2, entropy: 5.4, mid_ratio: 0.14 };
        assert!(!heartbeat_should_wake(&dark_sdr_cave, &cave_ex));

        // Sem quadros na geração nova: NÃO acorda.
        let empty = Scan { frames: 0, peak: 42.0, med: 14.5, ui: 28.0, ..Default::default() };
        let pq_ex = ScanExtra { fall: 18.0, entropy: 3.1, mid_ratio: 0.72 };
        assert!(!heartbeat_should_wake(&empty, &pq_ex));

        // Entrada em gameplay HDR10 PQ real: acorda imediatamente para validação completa.
        let pq_live = Scan { frames: 1, ..empty };
        assert!(heartbeat_should_wake(&pq_live, &pq_ex));
    }
}

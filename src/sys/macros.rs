//! Macros dos perfis: cada uma roda numa thread própria, com os passos e as esperas dela, e para no
//! fim (uma vez), ao soltar o botão (enquanto segura), no próximo aperto (até apertar de novo) ou
//! quando o mapeamento solta tudo (parada de emergência, troca de perfil, teclado do Prisma).
//! O gravador pega teclado, cliques e roda do mouse e os botões e gatilhos de todo controle, lidos
//! direto do leitor (`pad_input`), em qualquer modo. Começa pelo editor (grava na macro escolhida)
//! ou pela ação liga/desliga (atalho, radial, combinação: grava numa macro nova do perfil em uso).
//! Na reprodução, o botão gravado é apertado no controle que rodou a macro, antes do perfil e da
//! ponte Xbox: o motor e o Xbox virtual o veem como se fosse do controle.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::pads::{Buttons, Family, Input};
use super::remap::{self, Act, Macro, Mode, Out, Profile, Step};

/// Botões do controle que a macro grava e aperta: os físicos com nome e os dois gatilhos.
/// shortcut: sticks e gyro não gravam (só botões e gatilhos); gravar eixos pede passo com valor.
pub const PAD_BITS: Buttons = (super::pads::PHYSICAL & ((1 << 62) - 1)) | remap::LT | remap::RT;

/// Macros rodando: (controle, número) → modo e o sinal de parar.
static RUNNING: Mutex<Option<HashMap<(String, u8), (Mode, Arc<AtomicBool>)>>> = Mutex::new(None);
/// Quantas macros estão ativas em `RUNNING`: leitura lock-free no hot-path de `pad_input`.
static ACTIVE_MACRO_COUNT: AtomicU32 = AtomicU32::new(0);
/// Há algum botão de controle segurado por macro em `HELD`: leitura lock-free no hot-path de `pad_input`.
static HAS_HELD_PADS: AtomicBool = AtomicBool::new(false);
/// Gravador ativo: lido sem trava no hot-path de `pad_input`, `key_hook` e `mouse_hook`.
static IS_RECORDING: AtomicBool = AtomicBool::new(false);
/// Threads de macro vivas: a que parou sai de `RUNNING` na hora, mas solta as teclas um pouco depois.
static LIVE: AtomicU32 = AtomicU32::new(0);
/// Último estado de anti-cheat conhecido, para checagem lock-free durante execução de macro.
static ANTICHEAT_ACTIVE: AtomicBool = AtomicBool::new(false);
/// Instante monotônico (ms via QPC) da última marcação `ANTICHEAT_ACTIVE = true` (evita travamento permanente após fechar jogo).
static ANTICHEAT_SEEN_MS: AtomicU64 = AtomicU64::new(0);
/// Cache curto (500 ms) da varredura de processos/janelas anti-cheat.
static ANTICHEAT_CACHE: Mutex<Option<(Instant, Option<&'static str>)>> = Mutex::new(None);
/// Cache curto (500 ms) do processo em primeiro plano `(pid, instante, resultado)` para evitar `fs::read_dir` repetido.
static FG_AC_CACHE: Mutex<Option<(u32, Instant, Option<&'static str>)>> = Mutex::new(None);
/// Cache `path -> Option<&'static str>` limitado a 256 entradas para não repetir `anti_cheat_name` em disco.
static PATH_AC_CACHE: Mutex<Option<HashMap<String, Option<&'static str>>>> = Mutex::new(None);
/// Último motivo de bloqueio por anti-cheat, exibido na aba Atalhos -> Macros & Snippets.
static LAST_BLOCK_REASON: Mutex<Option<String>> = Mutex::new(None);

#[cfg(test)]
static TEST_ANTICHEAT: Mutex<Option<Option<&'static str>>> = Mutex::new(None);
#[cfg(test)]
pub(crate) static TEST_LOCK: Mutex<()> = Mutex::new(());

/// Processos ativos de anti-cheat (em minúsculas) para bloqueio fail-closed.
/// Nota: auxiliares ociosos de bandeja/serviço de boot (`vgtray.exe`, `pnkbstra.exe`) ficam de fora
/// para não bloquear o desktop o dia inteiro quando nenhum jogo está aberto.
const ANTICHEAT_EXES: &[(&str, &str)] = &[
    ("easyanticheat.exe", "Easy Anti-Cheat"),
    ("easyanticheat_eos.exe", "Easy Anti-Cheat"),
    ("start_protected_game.exe", "Easy Anti-Cheat"),
    ("beservice.exe", "BattlEye"),
    ("bedaisy.exe", "BattlEye"),
    ("beclient.exe", "BattlEye"),
    ("beclient_x64.exe", "BattlEye"),
    ("vgc.exe", "Vanguard"),
    ("faceitclient.exe", "FACEIT Anti-Cheat"),
    ("faceitservice.exe", "FACEIT Anti-Cheat"),
    ("eseaclient.exe", "ESEA Anti-Cheat"),
    ("eaanticheat.gameservice.exe", "EA AntiCheat"),
    ("eaanticheat.gameservicelauncher.exe", "EA AntiCheat"),
    ("sguard64.exe", "ACE Anti-Cheat"),
    ("sguardsvc64.exe", "ACE Anti-Cheat"),
    ("gameguard.des", "GameGuard"),
    ("gamemon.des", "GameGuard"),
    ("gamemon64.des", "GameGuard"),
    ("xigncode.exe", "XIGNCODE3"),
    ("pnkbstrb.exe", "PunkBuster"),
    ("equ8_helper.exe", "EQU8"),
];

fn detect_anticheat_exe(exe_lower: &str) -> Option<&'static str> {
    ANTICHEAT_EXES.iter().find(|(k, _)| *k == exe_lower).map(|(_, name)| *name)
}

fn format_ac_name(raw: &'static str) -> &'static str {
    if raw.is_empty() { "Anti-Cheat" } else { raw }
}

pub(super) fn cached_path_anticheat(path: &str) -> Option<&'static str> {
    {
        let g = PATH_AC_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(map) = g.as_ref() {
            if let Some(&res) = map.get(path) {
                return res;
            }
        }
    }
    let res = crate::meter::anti_cheat_name(path).map(format_ac_name);
    let mut g = PATH_AC_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let map = g.get_or_insert_with(HashMap::new);
    if map.len() >= 256 {
        map.clear();
    }
    map.insert(path.to_string(), res);
    res
}

#[inline]
fn set_anticheat_flag(active: bool) {
    if active {
        ANTICHEAT_SEEN_MS.store(super::audio::qpc_ms(), Ordering::Relaxed);
    }
    ANTICHEAT_ACTIVE.store(active, Ordering::Release);
}

/// Leitura lock-free do estado de anti-cheat conhecido, segura dentro de ganchos `WH_KEYBOARD_LL`.
#[inline(always)]
pub fn is_anticheat_active() -> bool {
    ANTICHEAT_ACTIVE.load(Ordering::Acquire)
}

/// Leitura lock-free com janela máxima de frescor (`max_age_ms`): se o último sinal de anti-cheat
/// envelheceu sem renovação (ex.: jogo fechou com a aba Atalhos fechada), devolve `false` para que
/// o worker revalide `running_anticheat()` de forma autoritativa (fail-closed) e se recupere sozinho.
#[inline(always)]
pub fn is_anticheat_active_fresh(max_age_ms: u64) -> bool {
    if !ANTICHEAT_ACTIVE.load(Ordering::Acquire) {
        return false;
    }
    let seen = ANTICHEAT_SEEN_MS.load(Ordering::Relaxed);
    super::audio::qpc_ms().saturating_sub(seen) <= max_age_ms
}

/// Fail-closed: devolve o nome do anti-cheat ativo no momento (foco, janela visível ou processo ativo).
pub fn running_anticheat() -> Option<&'static str> {
    #[cfg(test)]
    if let Some(over) = *TEST_ANTICHEAT.lock().unwrap_or_else(|e| e.into_inner()) {
        set_anticheat_flag(over.is_some());
        return over;
    }

    const TTL: Duration = Duration::from_millis(500);

    // 1) Checagem do programa em primeiro plano (com cache por PID de 500 ms + cache de caminho).
    let fg = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
    if !fg.is_invalid() {
        let pid = super::procs::window_pid(fg);
        if pid != 0 && pid != std::process::id() {
            let cached_fg = {
                let g = FG_AC_CACHE.lock().unwrap_or_else(|e| e.into_inner());
                g.filter(|(p, at, _)| *p == pid && at.elapsed() < TTL).map(|(_, _, r)| r)
            };
            let fg_res = match cached_fg {
                Some(r) => r,
                None => {
                    let r = super::procs::image_path(pid).and_then(|p| cached_path_anticheat(&p));
                    *FG_AC_CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some((pid, Instant::now(), r));
                    r
                }
            };
            if let Some(name) = fg_res {
                set_anticheat_flag(true);
                return Some(name);
            }
        }
    }
    if remap::anti_cheat_front() {
        set_anticheat_flag(true);
        return Some("Anti-Cheat");
    }

    // 2) Varredura de processos e janelas visíveis com cache curto de 500 ms.
    {
        let g = ANTICHEAT_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, cached)) = *g {
            if at.elapsed() < TTL {
                set_anticheat_flag(cached.is_some());
                return cached;
            }
        }
    }

    let mut found = None;
    let exes = super::procs::running_exes();
    for exe in &exes {
        if let Some(name) = detect_anticheat_exe(exe) {
            found = Some(name);
            break;
        }
    }
    if found.is_none() {
        let me = std::process::id();
        for h in super::procs::top_windows() {
            let pid = super::procs::window_pid(h);
            if pid == 0 || pid == me {
                continue;
            }
            if let Some(path) = super::procs::image_path(pid) {
                if let Some(name) = cached_path_anticheat(&path) {
                    found = Some(name);
                    break;
                }
            }
        }
    }

    *ANTICHEAT_CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), found));
    set_anticheat_flag(found.is_some());
    found
}

#[cfg(test)]
pub(crate) fn set_test_anticheat(val: Option<Option<&'static str>>) {
    *TEST_ANTICHEAT.lock().unwrap_or_else(|e| e.into_inner()) = val;
    if let Some(v) = val {
        set_anticheat_flag(v.is_some());
    }
}

fn record_block_reason(action: &str, ac: &str) {
    let msg = crate::i18n::tr("{} bloqueada: anti-cheat ativo ({})")
        .replacen("{}", &crate::i18n::tr(action), 1)
        .replacen("{}", ac, 1);
    *LAST_BLOCK_REASON.lock().unwrap_or_else(|e| e.into_inner()) = Some(msg.clone());
    if !cfg!(test) {
        crate::config::log(&format!("macro: {msg}"));
    }
}

pub fn last_block_reason() -> Option<String> {
    LAST_BLOCK_REASON.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn active_count() -> u32 {
    ACTIVE_MACRO_COUNT.load(Ordering::Relaxed)
}

/// O botão ligado à macro `n` foi apertado no controle `pad`.
pub fn press(pad: &str, n: u8, m: &Macro) {
    if let Some(ac) = running_anticheat() {
        record_block_reason("Execução de macro", ac);
        return;
    }
    let mut g = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
    let map = g.get_or_insert_with(HashMap::new);
    let key = (pad.to_string(), n);
    if let Some((_, stop)) = map.get(&key) {
        // Rodando: "até apertar de novo" para; as outras seguem.
        if m.mode == Mode::Toggle {
            stop.store(true, Ordering::Relaxed);
            map.remove(&key);
            ACTIVE_MACRO_COUNT.store(map.len() as u32, Ordering::Release);
        }
        return;
    }
    let stop = Arc::new(AtomicBool::new(false));
    map.insert(key.clone(), (m.mode, stop.clone()));
    ACTIVE_MACRO_COUNT.store(map.len() as u32, Ordering::Release);
    let (steps, mode) = (m.steps.clone(), m.mode);
    let pad = pad.to_string();
    LIVE.fetch_add(1, Ordering::SeqCst);
    std::thread::spawn(move || {
        run(&steps, mode, &stop, |a| {
            // Reavalia anti-cheat (cache 500 ms) para parar macros longas mesmo sem outras abas abertas.
            let ac = running_anticheat();
            if let Some(name) = ac {
                record_block_reason("Execução de macro", name);
                stop.store(true, Ordering::Relaxed);
            }
            // Botão do controle: pelo caminho do controle; o resto, ao Windows.
            let (b, rest): (Vec<Act>, Vec<Act>) = a.iter().copied().partition(|x| matches!(x, Act::Down(Out::Pad(_)) | Act::Up(Out::Pad(_))));
            if ac.is_none() && !rest.is_empty() {
                remap::send(&rest);
            }
            for x in b {
                match x {
                    // Sempre solta bits segurados em `HELD` mesmo sob anti-cheat para nunca vazar estado preso.
                    Act::Up(Out::Pad(n)) => press_pad(&pad, 1 << n, false),
                    Act::Down(Out::Pad(n)) if ac.is_none() => press_pad(&pad, 1 << n, true),
                    _ => {}
                }
            }
        });
        let mut g = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(map) = g.as_mut() {
            if map.get(&key).is_some_and(|(_, s)| Arc::ptr_eq(s, &stop)) {
                map.remove(&key);
                ACTIVE_MACRO_COUNT.store(map.len() as u32, Ordering::Release);
            }
        }
        drop(g);
        if ACTIVE_MACRO_COUNT.load(Ordering::Acquire) == 0 {
            if let Some(hmap) = HELD.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                hmap.retain(|_, (bits, _)| *bits != 0);
                HAS_HELD_PADS.store(!hmap.is_empty(), Ordering::Release);
            }
        }
        LIVE.fetch_sub(1, Ordering::SeqCst);
    });
}

/// Espera até `max` as macros paradas soltarem o que seguravam (o fechamento, antes do `TerminateProcess`).
pub fn wait_stopped(max: Duration) {
    let end = Instant::now() + max;
    while LIVE.load(Ordering::SeqCst) > 0 && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// O botão soltou: "enquanto segura" para.
pub fn release(pad: &str, n: u8) {
    let mut g = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
    let Some(map) = g.as_mut() else { return };
    let key = (pad.to_string(), n);
    if map.get(&key).is_some_and(|(m, _)| *m == Mode::Held) {
        map.remove(&key).unwrap().1.store(true, Ordering::Relaxed);
        ACTIVE_MACRO_COUNT.store(map.len() as u32, Ordering::Release);
    }
}

/// Para todas as macros; cada uma solta o que segurava.
pub fn stop_all() {
    if let Some(map) = RUNNING.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        map.drain().for_each(|(_, (_, s))| s.store(true, Ordering::Relaxed));
        ACTIVE_MACRO_COUNT.store(0, Ordering::Release);
    }
}

/// Para as macros do controle que saiu.
pub fn stop_pad(pad: &str) {
    if let Some(map) = RUNNING.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        map.retain(|k, (_, s)| {
            let keep = k.0 != pad;
            if !keep {
                s.store(true, Ordering::Relaxed);
            }
            keep
        });
        ACTIVE_MACRO_COUNT.store(map.len() as u32, Ordering::Release);
    }
}

/// O controle saiu: para as macros dele e esquece o que segurava.
pub fn forget(pad: &str) {
    stop_pad(pad);
    if let Some(m) = HELD.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        m.remove(pad);
        HAS_HELD_PADS.store(m.values().any(|(b, _)| *b != 0), Ordering::Release);
    }
}

/// Roda os passos: uma vez, ou de novo até `stop`. No fim, solta o que ficou apertado.
fn run(steps: &[Step], mode: Mode, stop: &AtomicBool, mut send: impl FnMut(&[Act])) {
    let mut held: Vec<Out> = vec![];
    'all: loop {
        let start = Instant::now();
        for s in steps {
            if stop.load(Ordering::Relaxed) {
                break 'all;
            }
            match *s {
                Step::Down(Out::Wheel(n)) => send(&[Act::Wheel(n as i32 * 120)]),
                Step::Down(o) => {
                    send(&[Act::Down(o)]);
                    held.push(o);
                }
                Step::Up(o) => {
                    send(&[Act::Up(o)]);
                    if let Some(i) = held.iter().position(|&x| x == o) {
                        held.remove(i);
                    }
                }
                Step::Wait(ms) => {
                    // Em pedaços, para parar logo.
                    let end = Instant::now() + Duration::from_millis(ms as u64);
                    while Instant::now() < end && !stop.load(Ordering::Relaxed) {
                        std::thread::sleep(end.saturating_duration_since(Instant::now()).min(Duration::from_millis(10)));
                    }
                }
            }
        }
        if mode == Mode::Once || stop.load(Ordering::Relaxed) {
            break;
        }
        // Macro sem espera: no mínimo 10 ms por volta, para não travar o PC.
        if start.elapsed() < Duration::from_millis(10) {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    let ups: Vec<Act> = held.into_iter().rev().map(Act::Up).collect();
    if !ups.is_empty() {
        send(&ups);
    }
}

// ---------- Gravador ----------

/// O que o gravador juntou até agora e o que está apertado (a repetição do Windows não conta).
#[derive(Default)]
struct Rec {
    steps: Vec<Step>,
    last: Option<Instant>,
    down: Vec<Out>,
    /// Botões de cada controle no último relatório; o primeiro só marca o ponto de partida.
    pads: HashMap<String, Buttons>,
    /// Primeiro controle que apertou algo: a macro mostra os botões dele.
    pad: Option<String>,
    /// Último aperto, para o aviso na tela.
    pressed: Option<Out>,
    /// Destino: a macro `n` do perfil (o editor); sem ele, uma macro nova.
    into: Option<(String, usize)>,
    start: Option<Instant>,
}

impl Rec {
    fn event(&mut self, now: Instant, s: Step) {
        match s {
            Step::Down(o) if !matches!(o, Out::Wheel(_)) => {
                if self.down.contains(&o) {
                    return;
                }
                self.down.push(o);
            }
            Step::Up(o) => {
                // Soltar o que não foi apertado gravando (o clique em Gravar, uma tecla de antes).
                let Some(i) = self.down.iter().position(|&x| x == o) else { return };
                self.down.remove(i);
            }
            _ => {}
        }
        if self.steps.len() + 2 > remap::MAX_STEPS {
            return;
        }
        if let Some(t) = self.last {
            // Esperas em passos de 10 ms; menos que isso fica junto.
            let ms = (now.saturating_duration_since(t).as_millis() as u32 / 10 * 10).min(remap::MAX_WAIT);
            if ms > 0 {
                self.steps.push(Step::Wait(ms));
            }
        }
        self.last = Some(now);
        self.steps.push(s);
        if let Step::Down(o) = s {
            self.pressed = Some(o);
        }
    }

    /// Relatório do controle `key`: o que mudou nos botões vira aperto ou soltura.
    fn pad(&mut self, key: &str, b: Buttons, now: Instant) {
        let old = if let Some(slot) = self.pads.get_mut(key) {
            std::mem::replace(slot, b)
        } else {
            self.pads.insert(key.to_string(), b);
            return;
        };
        for i in 0..64u8 {
            let bit: Buttons = 1 << i;
            if (old ^ b) & bit != 0 {
                let n = self.steps.len();
                self.event(now, if b & bit != 0 { Step::Down(Out::Pad(i)) } else { Step::Up(Out::Pad(i)) });
                if self.steps.len() > n && self.pad.is_none() {
                    self.pad = Some(key.to_string());
                }
            }
        }
    }

    /// Os passos gravados. O que ainda está apertado (o clique em Parar) sai, com a espera antes dele.
    fn finish(mut self) -> Vec<Step> {
        for o in self.down {
            if let Some(i) = self.steps.iter().rposition(|s| *s == Step::Down(o)) {
                self.steps.remove(i);
                if i > 0 && matches!(self.steps.get(i - 1), Some(Step::Wait(_))) {
                    self.steps.remove(i - 1);
                }
            }
        }
        while matches!(self.steps.last(), Some(Step::Wait(_))) {
            self.steps.pop();
        }
        self.steps
    }
}

static REC: Mutex<Option<Rec>> = Mutex::new(None);
static REC_THREAD: AtomicU32 = AtomicU32::new(0);
static REC_JOIN: Mutex<Option<std::thread::JoinHandle<()>>> = Mutex::new(None);

/// Os botões que a macro grava, num relatório: os físicos e os gatilhos passando da metade.
fn pad_bits(inp: &Input) -> Buttons {
    let lt = if inp.lt >= 0.5 { remap::LT } else { 0 };
    let rt = if inp.rt >= 0.5 { remap::RT } else { 0 };
    (inp.buttons & PAD_BITS & !(remap::LT | remap::RT)) | lt | rt
}

/// Botões que as macros seguram agora, por controle, e o último relatório de verdade de cada um.
static HELD: Mutex<Option<HashMap<String, (Buttons, Option<Input>)>>> = Mutex::new(None);

/// Cada relatório de controle passa aqui antes de tudo (`sys::pads`, HID e XInput, em todo modo):
/// caminho rápido lock-free e zero-alloc quando não está gravando nem há macros/botões ativos.
pub fn pad_input(key: &str, inp: &mut Input, now: Instant) {
    let rec = IS_RECORDING.load(Ordering::Relaxed);
    let active = ACTIVE_MACRO_COUNT.load(Ordering::Relaxed) > 0
        || LIVE.load(Ordering::Relaxed) > 0
        || HAS_HELD_PADS.load(Ordering::Relaxed);
    if !rec && !active {
        return;
    }
    if rec {
        if let Some(r) = REC.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            r.pad(key, pad_bits(inp), now);
        }
    }
    if !active {
        return;
    }
    let held = {
        let mut g = HELD.lock().unwrap_or_else(|e| e.into_inner());
        let map = g.get_or_insert_with(HashMap::new);
        if let Some(e) = map.get_mut(key) {
            e.1 = Some(*inp);
            e.0
        } else {
            map.insert(key.to_string(), (0, Some(*inp)));
            0
        }
    };
    if held != 0 {
        hold(inp, held);
    }
}

/// Soma os botões seguros ao relatório; gatilho seguro vai ao fim.
fn hold(inp: &mut Input, held: Buttons) {
    inp.buttons |= held & !(remap::LT | remap::RT);
    if held & remap::LT != 0 {
        inp.lt = 1.0;
    }
    if held & remap::RT != 0 {
        inp.rt = 1.0;
    }
}

/// A macro aperta ou solta `bit` no controle `key`. Vale já: o último relatório volta pelo caminho
/// do controle, para o controle que só manda relatório quando algo muda.
fn press_pad(key: &str, bit: Buttons, down: bool) {
    // Se `pad_input` ainda não passou (caminho ocioso zero-alloc), lê o estado real atual fora da trava `HELD`.
    let need_seed = {
        let g = HELD.lock().unwrap_or_else(|e| e.into_inner());
        g.as_ref().and_then(|m| m.get(key)).and_then(|e| e.1).is_none()
    };
    let seeded = if need_seed {
        super::pads::list().into_iter().find(|p| p.key == key).map(|p| p.input)
    } else {
        None
    };

    let last = {
        let mut g = HELD.lock().unwrap_or_else(|e| e.into_inner());
        let map = g.get_or_insert_with(HashMap::new);
        let e = if let Some(e) = map.get_mut(key) {
            e
        } else {
            map.entry(key.to_string()).or_insert((0, seeded))
        };
        if e.1.is_none() {
            e.1 = seeded;
        }
        if down {
            e.0 |= bit;
        } else {
            e.0 &= !bit;
        }
        let held_bits = e.0;
        let base_inp = e.1.unwrap_or_default();
        if held_bits == 0 && ACTIVE_MACRO_COUNT.load(Ordering::Acquire) == 0 {
            map.remove(key);
        }
        HAS_HELD_PADS.store(map.values().any(|(b, _)| *b != 0), Ordering::Release);
        let mut inp = base_inp;
        hold(&mut inp, held_bits);
        inp
    };
    if !is_anticheat_active() {
        super::pads::refeed(key, &last);
    }
}

pub fn recording() -> bool {
    IS_RECORDING.load(Ordering::Acquire)
}

/// A gravação em curso, para o editor e o aviso na tela.
pub struct Live {
    pub steps: Vec<Step>,
    pub secs: u64,
    pub pressed: Option<Out>,
    pub pad: Option<(Family, u16)>,
    pub into: Option<(String, usize)>,
}

pub fn live() -> Option<Live> {
    if !IS_RECORDING.load(Ordering::Acquire) {
        return None;
    }
    let (l, key) = {
        let g = REC.lock().unwrap_or_else(|e| e.into_inner());
        let r = g.as_ref()?;
        let secs = r.start.map_or(0, |t| t.elapsed().as_secs());
        (Live { steps: r.steps.clone(), secs, pressed: r.pressed, pad: None, into: r.into.clone() }, r.pad.clone())
    };
    // Fora da trava do gravador: a lista de controles tem a dela.
    Some(Live { pad: key.and_then(|k| pad_of(&k)), ..l })
}

fn pad_of(key: &str) -> Option<(Family, u16)> {
    super::pads::list().into_iter().find(|p| p.key == key).map(|p| (p.family, p.vid))
}

/// Começa a gravar na macro `into` (perfil, número) ou, sem ela, numa macro nova. Nada do que
/// acontece com o Prisma em foco entra, menos o controle, nem o que o Prisma manda.
pub fn record_start(into: Option<(String, usize)>) {
    if let Some(ac) = running_anticheat() {
        record_block_reason("Gravação de macro", ac);
        return;
    }
    let mut g = REC.lock().unwrap_or_else(|e| e.into_inner());
    if g.is_some() {
        return;
    }
    *g = Some(Rec { into, start: Some(Instant::now()), ..Default::default() });
    IS_RECORDING.store(true, Ordering::Release);
    drop(g);
    if let Some(prev) = REC_JOIN.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let _ = prev.join();
    }
    if !cfg!(test) {
        crate::config::log("macro: gravação começou");
    }
    if let Ok(handle) = std::thread::Builder::new().name("macro-rec".into()).spawn(hooks) {
        *REC_JOIN.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle);
    }
}

/// Encerra qualquer gravação de macro em curso e aguarda os ganchos serem removidos (ex.: shutdown).
pub fn stop_recording_and_join() {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_QUIT};
    IS_RECORDING.store(false, Ordering::Release);
    *REC.lock().unwrap_or_else(|e| e.into_inner()) = None;
    let t = REC_THREAD.swap(0, Ordering::SeqCst);
    if t != 0 {
        unsafe {
            let _ = PostThreadMessageW(t, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
    if let Some(handle) = REC_JOIN.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let _ = handle.join();
    }
}

/// Para de gravar e guarda no perfil: devolve o nome da macro, ou o motivo de não ter guardado.
pub fn record_stop() -> Result<String, &'static str> {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_QUIT};
    IS_RECORDING.store(false, Ordering::Release);
    let rec = REC.lock().unwrap_or_else(|e| e.into_inner()).take();
    let t = REC_THREAD.swap(0, Ordering::SeqCst);
    if t != 0 {
        unsafe {
            let _ = PostThreadMessageW(t, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
    if let Some(handle) = REC_JOIN.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let _ = handle.join();
    }
    let Some(rec) = rec else { return Err("Nenhuma macro estava sendo gravada") };
    let (pads, key, into) = (rec.pads.len(), rec.pad.clone(), rec.into.clone());
    let steps = rec.finish();
    // Fora dos testes: o registro é o do PC.
    if !cfg!(test) {
        crate::config::log(&format!("macro: gravação parou com {} passos ({pads} controles ouvidos)", steps.len()));
    }
    if steps.is_empty() && into.is_none() {
        return Err("Gravação parada: nada foi gravado");
    }
    let prof = match &into {
        Some((p, _)) => Some(p.clone()),
        None => remap::profile_for(key.as_deref()),
    };
    let mut p = prof.and_then(|n| remap::profiles().into_iter().find(|p| p.name == n)).ok_or("Não deu para salvar a macro")?;
    let name = store(&mut p, into.map(|x| x.1), steps, key.and_then(|k| pad_of(&k)), &crate::i18n::tr("Macro")).ok_or("Este perfil já tem macros demais")?;
    if !remap::save(&p) {
        return Err("Não deu para salvar a macro");
    }
    Ok(name)
}

/// Guarda os passos na macro `into` ou numa nova com o próximo nome livre. `None`: sem lugar.
fn store(p: &mut Profile, into: Option<usize>, steps: Vec<Step>, pad: Option<(Family, u16)>, word: &str) -> Option<String> {
    if let Some(m) = into.and_then(|i| p.macros.get_mut(i)) {
        m.steps = steps;
        m.pad = pad.or(m.pad);
        return Some(m.name.clone());
    }
    if p.macros.len() >= remap::MAX_MACROS {
        return None;
    }
    let name = next_name(p, word);
    p.macros.push(Macro { name: name.clone(), mode: Mode::Once, steps, pad });
    Some(name)
}

/// "Macro N" com o menor N que nenhuma macro do perfil usa.
pub fn next_name(p: &Profile, word: &str) -> String {
    (1..).map(|n| format!("{word} {n}")).find(|n| !p.macros.iter().any(|m| m.name == *n)).unwrap_or_default()
}

fn record(s: Step) {
    if let Some(r) = REC.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        r.event(Instant::now(), s);
    }
}

/// Filtro rápido puro de mensagens de mouse: elimina 100% das syscalls em `WM_MOUSEMOVE` (1000-8000 Hz)
/// e descarta eventos injetados ou fora de gravação antes de qualquer chamada Win32.
#[inline(always)]
fn is_recorded_mouse_msg(msg: u32) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::*;
    matches!(
        msg,
        WM_LBUTTONDOWN
            | WM_LBUTTONUP
            | WM_RBUTTONDOWN
            | WM_RBUTTONUP
            | WM_MBUTTONDOWN
            | WM_MBUTTONUP
            | WM_XBUTTONDOWN
            | WM_XBUTTONUP
            | WM_MOUSEWHEEL
            | WM_MOUSEHWHEEL
    )
}

#[inline(always)]
fn filter_mouse_event(msg: u32, flags: u32, mouse_data: u32, recording: bool) -> Option<Step> {
    use windows::Win32::UI::WindowsAndMessaging::*;
    if !recording || !is_recorded_mouse_msg(msg) || (flags & LLMHF_INJECTED) != 0 {
        return None;
    }
    let x = if (mouse_data >> 16) as u16 == 1 { 4 } else { 5 };
    match msg {
        WM_LBUTTONDOWN => Some(Step::Down(Out::Mouse(1))),
        WM_LBUTTONUP => Some(Step::Up(Out::Mouse(1))),
        WM_RBUTTONDOWN => Some(Step::Down(Out::Mouse(2))),
        WM_RBUTTONUP => Some(Step::Up(Out::Mouse(2))),
        WM_MBUTTONDOWN => Some(Step::Down(Out::Mouse(3))),
        WM_MBUTTONUP => Some(Step::Up(Out::Mouse(3))),
        WM_XBUTTONDOWN => Some(Step::Down(Out::Mouse(x))),
        WM_XBUTTONUP => Some(Step::Up(Out::Mouse(x))),
        WM_MOUSEWHEEL => {
            let d = (mouse_data >> 16) as u16 as i16 / 120;
            (d != 0).then(|| Step::Down(Out::Wheel(d.clamp(-127, 127) as i8)))
        }
        // WM_MOUSEHWHEEL filtrado no caminho rápido; Out não tem eixo horizontal.
        WM_MOUSEHWHEEL => None,
        _ => None,
    }
}

unsafe extern "system" fn key_hook(code: i32, w: windows::Win32::Foundation::WPARAM, l: windows::Win32::Foundation::LPARAM) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::UI::WindowsAndMessaging::*;
    if code >= 0 && code == HC_ACTION as i32 && IS_RECORDING.load(Ordering::Relaxed) && !is_anticheat_active() {
        let k = &*(l.0 as *const KBDLLHOOKSTRUCT);
        if (k.flags.0 & LLKHF_INJECTED.0) == 0 && (1..=254).contains(&k.vkCode) && !super::nav::front() {
            let o = Out::Key(k.vkCode as u16, 0);
            match w.0 as u32 {
                WM_KEYDOWN | WM_SYSKEYDOWN => record(Step::Down(o)),
                WM_KEYUP | WM_SYSKEYUP => record(Step::Up(o)),
                _ => {}
            }
        }
    }
    CallNextHookEx(None, code, w, l)
}

unsafe extern "system" fn mouse_hook(code: i32, w: windows::Win32::Foundation::WPARAM, l: windows::Win32::Foundation::LPARAM) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::UI::WindowsAndMessaging::*;
    if code >= 0 && code == HC_ACTION as i32 && IS_RECORDING.load(Ordering::Relaxed) && !is_anticheat_active() {
        let msg = w.0 as u32;
        // WM_MOUSEMOVE sai daqui direto para CallNextHookEx em < 50 ns (0 syscalls, 0 travas, 0 alocações).
        if is_recorded_mouse_msg(msg) {
            let m = &*(l.0 as *const MSLLHOOKSTRUCT);
            if let Some(s) = filter_mouse_event(msg, m.flags, m.mouseData, true) {
                // Só consulta a janela sob o cursor em cliques/roda reais não injetados.
                let mut pid = 0;
                GetWindowThreadProcessId(WindowFromPoint(m.pt), Some(&mut pid));
                if pid != std::process::id() {
                    record(s);
                }
            }
        }
    }
    CallNextHookEx(None, code, w, l)
}

/// Os ganchos só existem enquanto grava, numa thread com fila de mensagens; WM_QUIT ou anti-cheat encerra.
fn hooks() {
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::*;
    unsafe {
        let mut msg = MSG::default();
        // Cria a fila antes de dizer quem é, para o WM_QUIT não se perder.
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
        let my_tid = GetCurrentThreadId();
        REC_THREAD.store(my_tid, Ordering::SeqCst);
        // Parou antes de a thread começar ou anti-cheat entrou: não liga os ganchos e limpa estado.
        if !IS_RECORDING.load(Ordering::Acquire) {
            let _ = REC_THREAD.compare_exchange(my_tid, 0, Ordering::SeqCst, Ordering::Acquire);
            return;
        }
        if let Some(ac) = running_anticheat() {
            IS_RECORDING.store(false, Ordering::Release);
            *REC.lock().unwrap_or_else(|e| e.into_inner()) = None;
            let _ = REC_THREAD.compare_exchange(my_tid, 0, Ordering::SeqCst, Ordering::Acquire);
            record_block_reason("Gravação de macro", ac);
            return;
        }
        let inst = GetModuleHandleW(None).unwrap_or_default();
        let m = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), Some(inst.into()), 0);
        let k = SetWindowsHookExW(WH_KEYBOARD_LL, Some(key_hook), Some(inst.into()), 0);
        let timer = SetTimer(None, 0, 500, None);
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.message == WM_TIMER {
                if !IS_RECORDING.load(Ordering::Acquire) {
                    break;
                }
                if let Some(ac) = running_anticheat() {
                    IS_RECORDING.store(false, Ordering::Release);
                    *REC.lock().unwrap_or_else(|e| e.into_inner()) = None;
                    record_block_reason("Gravação de macro", ac);
                    break;
                }
            }
        }
        if timer != 0 {
            let _ = KillTimer(None, timer);
        }
        if let Ok(h) = m {
            let _ = UnhookWindowsHookEx(h);
        }
        if let Ok(h) = k {
            let _ = UnhookWindowsHookEx(h);
        }
        let _ = REC_THREAD.compare_exchange(my_tid, 0, Ordering::SeqCst, Ordering::Acquire);
    }
}

/// Uma macro "rodando" de mentira, para os testes de quem a para.
#[cfg(test)]
pub(super) fn fake_running(pad: &str, n: u8) -> Arc<AtomicBool> {
    let stop = Arc::new(AtomicBool::new(false));
    let mut g = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
    let map = g.get_or_insert_with(HashMap::new);
    map.insert((pad.into(), n), (Mode::Held, stop.clone()));
    ACTIVE_MACRO_COUNT.store(map.len() as u32, Ordering::Release);
    stop
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forgetting_a_pad_stops_its_macros_and_drops_its_held_buttons() {
        let _lock = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mine = fake_running("forget-a", 0);
        pad_input("forget-a", &mut Input::default(), Instant::now());
        forget("forget-a");
        assert!(mine.load(Ordering::Relaxed));
        assert!(!RUNNING.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|m| m.keys().any(|k| k.0 == "forget-a")));
        assert!(!HELD.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|m| m.contains_key("forget-a")));
    }

    #[test]
    fn recorder_keeps_waits_and_drops_repeats_and_loose_ends() {
        let t = Instant::now();
        let at = |ms| t + Duration::from_millis(ms);
        let (a, click) = (Out::Key(0x41, 0), Out::Mouse(1));
        let mut r = Rec::default();
        // Soltar o que não apertou gravando não entra; a repetição do Windows também não.
        r.event(at(0), Step::Up(click));
        r.event(at(100), Step::Down(a));
        r.event(at(130), Step::Down(a));
        r.event(at(205), Step::Up(a));
        r.event(at(300), Step::Down(Out::Wheel(-1)));
        // Clique em Parar: o aperto sem a soltura sai, com a espera antes dele.
        r.event(at(900), Step::Down(click));
        assert_eq!(r.finish(), vec![Step::Down(a), Step::Wait(100), Step::Up(a), Step::Wait(90), Step::Down(Out::Wheel(-1))]);
    }

    #[test]
    fn recorder_takes_controller_buttons_and_triggers_from_the_reader() {
        use crate::sys::pads::{A, START};
        // O leitor é o mesmo em Nativo, Teclado e mouse e Xbox: o gravador não depende do modo
        // nem do perfil. Botão virtual (direção do stick) não entra; o gatilho entra pela metade.
        let t = Instant::now();
        let at = |ms| t + Duration::from_millis(ms);
        let b = |buttons, lt| pad_bits(&Input { buttons, lt, ..Default::default() });
        let mut r = Rec::default();
        r.pad("hid#ds", b(START, 0.0), at(0));
        r.pad("hid#ds", b(START | A | remap::LSU, 0.0), at(10));
        r.pad("xinput:0", b(0, 0.0), at(20));
        r.pad("xinput:0", b(0, 0.9), at(60));
        r.pad("hid#ds", b(START, 0.0), at(110));
        r.pad("xinput:0", b(0, 0.1), at(150));
        let lt = remap::LT.trailing_zeros() as u8;
        assert_eq!(r.finish(), vec![Step::Down(Out::Pad(0)), Step::Wait(50), Step::Down(Out::Pad(lt)), Step::Wait(50), Step::Up(Out::Pad(0)), Step::Wait(40), Step::Up(Out::Pad(lt))]);
    }

    #[test]
    fn new_recordings_take_the_next_free_name_and_the_editor_keeps_its_own() {
        let mut p = remap::Profile::base();
        let m = |n: &str| Macro { name: n.into(), mode: Mode::Once, steps: vec![], pad: None };
        p.macros = vec![m("Macro 1"), m("Macro 2")];
        let a = vec![Step::Down(Out::Pad(0)), Step::Up(Out::Pad(0))];
        let ds = Some((Family::DualSense, 0x054c));
        assert_eq!(store(&mut p, None, a.clone(), ds, "Macro").as_deref(), Some("Macro 3"));
        assert_eq!((p.macros[2].steps.clone(), p.macros[2].pad), (a.clone(), ds));
        // Buraco na numeração: o primeiro livre.
        p.macros.remove(0);
        assert_eq!(next_name(&p, "Macro"), "Macro 1");
        // Pelo editor: troca os passos da macro escolhida, sem nome novo.
        assert_eq!(store(&mut p, Some(0), vec![], None, "Macro").as_deref(), Some("Macro 2"));
        assert_eq!((p.macros.len(), p.macros[0].steps.len()), (2, 0));
        p.macros = (0..remap::MAX_MACROS).map(|i| m(&i.to_string())).collect();
        assert_eq!(store(&mut p, None, a, None, "Macro"), None);
    }

    #[test]
    fn live_recording_shows_steps_as_they_come_and_the_toggle_turns_it_off() {
        use crate::sys::pads::A;
        let _lock = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // Liga, aperta: o passo aparece já, antes de parar; desliga: some.
        assert!(!recording());
        *REC.lock().unwrap_or_else(|e| e.into_inner()) = Some(Rec { start: Some(Instant::now()), ..Default::default() });
        IS_RECORDING.store(true, Ordering::Release);
        assert!(recording());
        let t = Instant::now();
        pad_input("xinput:9", &mut Input::default(), t);
        pad_input("xinput:9", &mut Input { buttons: A, ..Default::default() }, t + Duration::from_millis(30));
        let l = live().unwrap();
        assert_eq!((l.steps, l.pressed), (vec![Step::Down(Out::Pad(0))], Some(Out::Pad(0))));
        let _ = record_stop();
        assert!(!recording() && live().is_none());
    }

    #[test]
    fn held_pad_buttons_reach_the_report_and_survive_the_profile_text() {
        use crate::sys::pads::{A, B};
        let mut inp = Input { buttons: B, ..Default::default() };
        hold(&mut inp, A | remap::RT);
        assert_eq!(inp.buttons, A | B);
        assert_eq!(inp.rt, 1.0);
        let mut p = remap::Profile::base();
        p.macros.push(Macro { name: "M".into(), mode: Mode::Once, steps: vec![Step::Down(Out::Pad(0)), Step::Up(Out::Pad(17))], pad: Some((Family::DualSense, 0x054c)) });
        assert_eq!(remap::Profile::parse(&p.to_text()).unwrap().macros[0].steps, p.macros[0].steps);
    }

    #[test]
    fn runner_repeats_until_stopped_and_releases_what_it_holds() {
        let a = Out::Key(0x41, 0);
        let mut sent = vec![];
        run(&[Step::Down(a), Step::Up(a), Step::Down(Out::Wheel(1))], Mode::Once, &AtomicBool::new(false), |x| sent.extend_from_slice(x));
        assert_eq!(sent, vec![Act::Down(a), Act::Up(a), Act::Wheel(120)]);
        // Parado no meio da espera: solta a tecla que segurava.
        let stop = Arc::new(AtomicBool::new(false));
        let s2 = stop.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            s2.store(true, Ordering::Relaxed);
        });
        let mut sent = vec![];
        let t = Instant::now();
        run(&[Step::Down(a), Step::Wait(5000)], Mode::Toggle, &stop, |x| sent.extend_from_slice(x));
        assert!(t.elapsed() < Duration::from_millis(1000));
        assert_eq!(sent, vec![Act::Down(a), Act::Up(a)]);
    }

    #[test]
    fn mouse_filter_skips_mousemove_injected_and_non_recording_fast() {
        use windows::Win32::UI::WindowsAndMessaging::*;
        // WM_MOUSEMOVE sempre retorna None (caminho zero-syscall).
        assert!(!is_recorded_mouse_msg(WM_MOUSEMOVE));
        assert_eq!(filter_mouse_event(WM_MOUSEMOVE, 0, 0, true), None);
        // Fora de gravação retorna None imediatamente.
        assert_eq!(filter_mouse_event(WM_LBUTTONDOWN, 0, 0, false), None);
        // Evento injetado retorna None antes de qualquer consulta de janela.
        assert_eq!(filter_mouse_event(WM_LBUTTONDOWN, LLMHF_INJECTED, 0, true), None);
        // Cliques reais e roda funcionam quando gravando.
        assert_eq!(filter_mouse_event(WM_LBUTTONDOWN, 0, 0, true), Some(Step::Down(Out::Mouse(1))));
        assert_eq!(filter_mouse_event(WM_RBUTTONUP, 0, 0, true), Some(Step::Up(Out::Mouse(2))));
        assert_eq!(filter_mouse_event(WM_XBUTTONDOWN, 0, 1 << 16, true), Some(Step::Down(Out::Mouse(4))));
        assert_eq!(filter_mouse_event(WM_XBUTTONUP, 0, 2 << 16, true), Some(Step::Up(Out::Mouse(5))));
        assert_eq!(filter_mouse_event(WM_MOUSEWHEEL, 0, (120u16 as u32) << 16, true), Some(Step::Down(Out::Wheel(1))));
        assert!(is_recorded_mouse_msg(WM_MOUSEHWHEEL));
    }

    #[test]
    fn anticheat_guard_blocks_recording_and_playback_fail_closed() {
        let _lock = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(detect_anticheat_exe("easyanticheat_eos.exe"), Some("Easy Anti-Cheat"));
        assert_eq!(detect_anticheat_exe("vgc.exe"), Some("Vanguard"));
        assert_eq!(detect_anticheat_exe("vgtray.exe"), None);
        assert_eq!(detect_anticheat_exe("pnkbstra.exe"), None);
        assert_eq!(detect_anticheat_exe("notepad.exe"), None);

        set_test_anticheat(Some(Some("Easy Anti-Cheat")));
        assert_eq!(running_anticheat(), Some("Easy Anti-Cheat"));
        record_start(None);
        assert!(!recording());
        assert!(last_block_reason().is_some_and(|r| r.contains("Easy Anti-Cheat")));

        let m = Macro { name: "Blocked".into(), mode: Mode::Once, steps: vec![Step::Down(Out::Key(0x41, 0))], pad: None };
        let before = active_count();
        press("ac-pad", 1, &m);
        assert_eq!(active_count(), before);

        set_test_anticheat(None);
    }

    #[test]
    fn pad_input_idle_fast_path_skips_held_insertion() {
        let _lock = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        stop_all();
        let key = "idle-zero-alloc-pad";
        let mut inp = Input::default();
        pad_input(key, &mut inp, Instant::now());
        let has_key = HELD.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|m| m.contains_key(key));
        assert!(!has_key);
    }
}

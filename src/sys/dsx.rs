//! Compatibilidade com mods feitos para o DSX: o mod do jogo manda instruções em JSON por UDP para
//! a porta 6969, e o Prisma põe a luz e os gatilhos pedidos no DualSense. Desligada de fábrica; só
//! escuta no próprio PC (127.0.0.1). Formato em `research_notes/dsx-udp-6969.md`.
//! O que o mod pede fica até ele mandar voltar às opções do usuário, até a opção ser desligada ou
//! até o Prisma fechar; a parada de emergência passa na frente.

use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::remap::Trig;

pub const PORT: u16 = 6969;
/// Limite rígido de payload UDP aceito localmente.
const MAX_PACKET: usize = 8192;
/// Máximo de instruções processadas por datagrama e nós por JSON.
const MAX_INSTRUCTIONS: usize = 32;
const MAX_PARAMS: usize = 16;
const MAX_JSON_NODES: usize = 512;
const MAX_TTL_MS: u64 = 300_000;

/// O que os mods pediram: a cor da luz e os gatilhos (L2, R2). `None` é o do perfil.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Over {
    pub light: Option<[u8; 3]>,
    pub trig: [Option<Trig>; 2],
}

#[derive(Default)]
struct State {
    over: Over,
    expires: Option<Instant>,
}

impl State {
    fn current(&mut self, now: Instant) -> Over {
        if self.expires.is_some_and(|exp| now >= exp) {
            self.over = Over::default();
            self.expires = None;
        }
        self.over
    }

    fn clear(&mut self) {
        self.over = Over::default();
        self.expires = None;
    }
}

static OVER: Mutex<State> = Mutex::new(State { over: Over { light: None, trig: [None, None] }, expires: None });
static ON: AtomicBool = AtomicBool::new(false);
static RUNNING: AtomicBool = AtomicBool::new(false);

/// Luz pedida por um mod, se houver.
pub fn light() -> Option<[u8; 3]> {
    if ON.load(Ordering::Relaxed) { OVER.lock().unwrap_or_else(|e| e.into_inner()).current(Instant::now()).light } else { None }
}

/// Gatilhos pedidos por um mod (cada um `None` quando o mod não mexeu nele).
pub fn triggers() -> [Option<Trig>; 2] {
    if ON.load(Ordering::Relaxed) { OVER.lock().unwrap_or_else(|e| e.into_inner()).current(Instant::now()).trig } else { [None; 2] }
}

/// Liga ou desliga a escuta. Desligar solta o que os mods tinham pedido.
pub fn set_enabled(on: bool) {
    ON.store(on, Ordering::Release);
    if !on {
        OVER.lock().unwrap_or_else(|e| e.into_inner()).clear();
        return;
    }
    if !RUNNING.swap(true, Ordering::AcqRel) && std::thread::Builder::new().name("mods do DSX".into()).spawn(serve).is_err() {
        RUNNING.store(false, Ordering::Release);
    }
}

fn serve() {
    loop {
        // Só o próprio PC: um mod roda junto do jogo, e ninguém da rede manda no controle.
        let Ok(sock) = UdpSocket::bind(("127.0.0.1", PORT)) else {
            RUNNING.store(false, Ordering::Release);
            return;
        };
        let _ = sock.set_read_timeout(Some(Duration::from_millis(500)));
        let mut buf = [0u8; MAX_PACKET];
        while ON.load(Ordering::Acquire) {
            let Ok((n, from)) = sock.recv_from(&mut buf) else { continue };
            if n == 0 || n > MAX_PACKET || !from.ip().is_loopback() {
                continue;
            }
            let Ok(text) = std::str::from_utf8(&buf[..n]) else { continue };
            let Some(v) = Json::parse(text) else { continue };
            {
                let mut st = OVER.lock().unwrap_or_else(|e| e.into_inner());
                let now = Instant::now();
                st.current(now);
                apply_state(&mut st, &v, now);
            }
            let _ = sock.send_to(reply().as_bytes(), from);
        }
        drop(sock);
        OVER.lock().unwrap_or_else(|e| e.into_inner()).clear();
        RUNNING.store(false, Ordering::Release);
        // Fecha janela de corrida se `set_enabled(true)` rodou logo antes de soltarmos `RUNNING`.
        if !(ON.load(Ordering::Acquire) && !RUNNING.swap(true, Ordering::AcqRel)) {
            return;
        }
    }
}

/// Resposta no formato do DSX: alguns mods esperam saber que a mensagem chegou.
fn reply() -> String {
    let pads = super::pads::list();
    let ds = pads.iter().find(|p| p.family == super::pads::Family::DualSense);
    let battery = match ds.map(|p| p.battery) {
        Some(super::pads::Battery::Percent { pct, .. }) => pct as u32,
        _ => 0,
    };
    format!("{{\"Status\":\"DSX Received UDP Instructions\",\"TimeReceived\":\"{}\",\"isControllerConnected\":{},\"BatteryLevel\":{battery}}}", now_text(), ds.is_some())
}

fn now_text() -> String {
    let s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    format!("{s}")
}

/// Aplica as instruções e eventual expiração (`ttlMs`/`expireMs`) de uma mensagem.
fn apply_state(st: &mut State, v: &Json, now: Instant) {
    let changed = apply(&mut st.over, v);
    if st.over == Over::default() {
        st.expires = None;
    } else if let Some(ttl_ms) = v.get("ttlMs").or_else(|| v.get("expireMs")).and_then(Json::num) {
        if ttl_ms.is_finite() && ttl_ms > 0.0 {
            let ms = (ttl_ms.round() as u64).clamp(100, MAX_TTL_MS);
            st.expires = Some(now + Duration::from_millis(ms));
        } else {
            st.expires = None;
        }
    } else if changed {
        st.expires = None;
    }
}

/// Aplica as instruções de uma mensagem e devolve `true` se alguma instrução alterou luz/gatilho/reset.
fn apply(o: &mut Over, v: &Json) -> bool {
    let Some(list) = v.get("instructions").and_then(Json::array) else { return false };
    let mut changed = false;
    for ins in list.iter().take(MAX_INSTRUCTIONS) {
        let Some(kind) = ins.get("type").and_then(|t| t.code(INSTRUCTIONS)) else { continue };
        // O modo do gatilho (terceiro número) também pode vir pelo nome.
        let p: Vec<f64> = ins
            .get("parameters")
            .and_then(Json::array)
            .map(|a| a.iter().take(MAX_PARAMS).map(|x| x.code(MODES).unwrap_or(0.0)).collect())
            .unwrap_or_default();
        let at = |i: usize| p.get(i).copied().filter(|n| n.is_finite()).unwrap_or(0.0);
        match kind as i64 {
            // TriggerUpdate: controle, gatilho (1 esquerdo, 2 direito), modo e os números do modo.
            1 => {
                let side = match at(1) as i64 {
                    1 => 0,
                    2 => 1,
                    _ => continue,
                };
                o.trig[side] = trigger(at(2) as i64, &p[3.min(p.len())..]);
                changed = true;
            }
            // RGBUpdate: controle, vermelho, verde, azul.
            2 => {
                o.light = Some([at(1), at(2), at(3)].map(|c| clamped_u8(c, 0, 255)));
                changed = true;
            }
            // ResetToUserSettings: volta ao perfil.
            7 => {
                *o = Over::default();
                changed = true;
            }
            _ => {}
        }
    }
    changed
}

/// Nomes das instruções e dos modos do gatilho, na ordem dos números do DSX.
const INSTRUCTIONS: &[&str] = &["GetDSXStatus", "TriggerUpdate", "RGBUpdate", "PlayerLED", "TriggerThreshold", "MicLED", "PlayerLEDNewRevision", "ResetToUserSettings"];
const MODES: &[&str] = &["Normal", "GameCube", "VerySoft", "Soft", "Hard", "VeryHard", "Hardest", "Rigid", "VibrateTrigger", "Choppy", "Medium", "VibrateTriggerPulse", "CustomTriggerValue", "Resistance", "Bow", "Galloping", "SemiAutomaticGun", "AutomaticGun", "Machine", "VIBRATE_TRIGGER_10Hz", "OFF", "FEEDBACK", "WEAPON", "VIBRATION"];

fn clamped_u8(v: f64, lo: u8, hi: u8) -> u8 {
    if !v.is_finite() {
        return lo;
    }
    v.round().clamp(lo as f64, hi as f64) as u8
}

/// Um número de 0 a 255 do mod numa das dez zonas do curso (0 a 9).
fn zone(v: f64) -> u8 {
    if !v.is_finite() {
        return 0;
    }
    (v.clamp(0.0, 255.0) / 255.0 * 9.0).round() as u8
}

/// Um número de 0 a 255 do mod numa força de 1 a 8.
fn power(v: f64) -> u8 {
    if !v.is_finite() {
        return 1;
    }
    ((v.clamp(0.0, 255.0) / 255.0 * 7.0).round() as u8 + 1).min(8)
}

/// O modo do DSX nos efeitos que o Prisma já sabe pôr no gatilho. Os modos de força fixa viram
/// Resistência a partir do começo; os de arma, Arma; os de vibrar, Vibração.
/// shortcut: modos sem par exato (Bow, Galloping, Machine, CustomTriggerValue) ficam no mais
/// próximo; trocar por blocos próprios se alguém pedir o efeito igual.
fn trigger(mode: i64, p: &[f64]) -> Option<Trig> {
    let at = |i: usize| p.get(i).copied().filter(|n| n.is_finite()).unwrap_or(0.0);
    let st = |i: usize| clamped_u8(at(i), 0, 9);
    let pw = |i: usize| clamped_u8(at(i), 1, 8);
    let hz = |i: usize| clamped_u8(at(i), 1, 40);
    Some(match mode {
        0 => Trig::Off,
        // GameCube: resiste no fim do curso, como o gatilho de dois estágios.
        1 => Trig::Click { start: 8, power: 8 },
        2 => Trig::Rigid { start: 0, power: 1 },
        3 => Trig::Rigid { start: 0, power: 2 },
        10 => Trig::Rigid { start: 0, power: 4 },
        4 => Trig::Rigid { start: 0, power: 5 },
        5 => Trig::Rigid { start: 0, power: 6 },
        6 => Trig::Rigid { start: 0, power: 7 },
        7 => Trig::Rigid { start: 0, power: 8 },
        // VibrateTrigger: a frequência vem no primeiro número.
        8 => Trig::Buzz { start: 0, power: 6, hz: hz(0) },
        9 => Trig::Buzz { start: 0, power: 3, hz: 10 },
        // VibrateTriggerPulse.
        11 => Trig::Buzz { start: 0, power: 8, hz: 20 },
        // CustomTriggerValue: o modo do firmware vem no primeiro número; fica a Resistência
        // do ponto e da força dos seguintes.
        12 => Trig::Rigid { start: zone(at(1)), power: power(at(2)) },
        // Resistance: começo (0 a 9) e força (0 a 8).
        13 => Trig::Rigid { start: st(0), power: pw(1) },
        // Bow: começo, fim, força e força de volta.
        14 => Trig::Click { start: st(0), power: pw(2) },
        // Galloping: começo, fim, os dois pés e a frequência.
        15 => Trig::Buzz { start: st(0), power: 4, hz: hz(4) },
        // SemiAutomaticGun: começo, fim e força.
        16 => Trig::Click { start: st(0), power: pw(2) },
        // AutomaticGun: começo, força e frequência.
        17 => Trig::Buzz { start: st(0), power: pw(1), hz: hz(2) },
        // Machine: começo, fim, as duas forças, a frequência e o período.
        18 => Trig::Buzz { start: st(0), power: pw(2).max(pw(3)), hz: hz(4) },
        19 => Trig::Buzz { start: 0, power: 6, hz: 10 },
        20 => Trig::Off,
        // FEEDBACK: começo e força.
        21 => Trig::Rigid { start: st(0), power: pw(1) },
        // WEAPON: começo, fim e força.
        22 => Trig::Click { start: st(0), power: pw(2) },
        // VIBRATION: começo, força e frequência.
        23 => Trig::Buzz { start: st(0), power: pw(1), hz: hz(2) },
        _ => return None,
    })
}

/// JSON mínimo para as mensagens dos mods: números, textos, verdadeiro e falso, nulo, listas e
/// objetos. Profundidade limitada: a mensagem vem de outro programa.
#[derive(Debug, PartialEq)]
enum Json {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    fn parse(s: &str) -> Option<Json> {
        if s.len() > MAX_PACKET {
            return None;
        }
        let s = s.trim_start_matches('\u{feff}');
        let mut it = s.char_indices().peekable();
        let mut nodes = 0usize;
        let v = Self::value(s, &mut it, 0, &mut nodes)?;
        Self::ws(&mut it);
        it.peek().is_none().then_some(v)
    }
    fn get(&self, k: &str) -> Option<&Json> {
        // O DSX aceita os nomes sem diferença de maiúsculas.
        match self {
            Json::Obj(m) => m.iter().find(|e| e.0.eq_ignore_ascii_case(k)).map(|e| &e.1),
            _ => None,
        }
    }
    fn array(&self) -> Option<&Vec<Json>> {
        if let Json::Arr(a) = self { Some(a) } else { None }
    }
    fn num(&self) -> Option<f64> {
        match self {
            Json::Num(n) if n.is_finite() => Some(*n),
            Json::Bool(b) => Some(*b as u8 as f64),
            Json::Str(s) => s.trim().parse::<f64>().ok().filter(|n| n.is_finite()),
            _ => None,
        }
    }
    /// Número, ou o nome dele em `names` (sem diferença de maiúsculas).
    fn code(&self, names: &[&str]) -> Option<f64> {
        self.num().or_else(|| match self {
            Json::Str(s) => names.iter().position(|n| n.eq_ignore_ascii_case(s.trim())).map(|i| i as f64),
            _ => None,
        })
    }
    fn ws(it: &mut std::iter::Peekable<std::str::CharIndices>) {
        while it.peek().is_some_and(|c| c.1.is_whitespace()) {
            it.next();
        }
    }
    fn value(s: &str, it: &mut std::iter::Peekable<std::str::CharIndices>, depth: u8, nodes: &mut usize) -> Option<Json> {
        if depth > 16 || *nodes >= MAX_JSON_NODES {
            return None;
        }
        *nodes += 1;
        Self::ws(it);
        let &(start, c) = it.peek()?;
        Some(match c {
            '{' => {
                it.next();
                let mut m = vec![];
                loop {
                    Self::ws(it);
                    if it.peek()?.1 == '}' {
                        it.next();
                        break;
                    }
                    let Json::Str(k) = Self::value(s, it, depth + 1, nodes)? else { return None };
                    Self::ws(it);
                    (it.next()?.1 == ':').then_some(())?;
                    m.push((k, Self::value(s, it, depth + 1, nodes)?));
                    Self::ws(it);
                    match it.next()?.1 {
                        ',' => {}
                        '}' => break,
                        _ => return None,
                    }
                }
                Json::Obj(m)
            }
            '[' => {
                it.next();
                let mut a = vec![];
                loop {
                    Self::ws(it);
                    if it.peek()?.1 == ']' {
                        it.next();
                        break;
                    }
                    a.push(Self::value(s, it, depth + 1, nodes)?);
                    Self::ws(it);
                    match it.next()?.1 {
                        ',' => {}
                        ']' => break,
                        _ => return None,
                    }
                }
                Json::Arr(a)
            }
            '"' => {
                it.next();
                let mut out = String::new();
                loop {
                    match it.next()?.1 {
                        '"' => break,
                        '\\' => match it.next()?.1 {
                            'n' => out.push('\n'),
                            't' => out.push('\t'),
                            'u' => {
                                let h: String = (0..4).filter_map(|_| it.next().map(|c| c.1)).collect();
                                out.push(char::from_u32(u32::from_str_radix(&h, 16).ok()?).unwrap_or('?'));
                            }
                            c => out.push(c),
                        },
                        c => out.push(c),
                    }
                }
                Json::Str(out)
            }
            _ => {
                let mut end = start;
                while let Some(&(i, c)) = it.peek() {
                    if c == ',' || c == ']' || c == '}' || c.is_whitespace() {
                        break;
                    }
                    end = i + c.len_utf8();
                    it.next();
                }
                match &s[start..end] {
                    "true" => Json::Bool(true),
                    "false" => Json::Bool(false),
                    "null" => Json::Null,
                    t => Json::Num(t.parse().ok().filter(|n: &f64| n.is_finite())?),
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pela porta de verdade: `cargo test --offline dsx_port_answers -- --ignored`.
    #[test]
    #[ignore]
    fn dsx_port_answers() {
        set_enabled(true);
        std::thread::sleep(Duration::from_millis(200));
        let s = UdpSocket::bind("127.0.0.1:0").unwrap();
        s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        s.send_to(br#"{"instructions":[{"type":2,"parameters":[0,1,2,3]}]}"#, ("127.0.0.1", PORT)).unwrap();
        let mut b = [0u8; 512];
        let n = s.recv(&mut b).unwrap();
        assert!(std::str::from_utf8(&b[..n]).unwrap().contains("DSX Received UDP Instructions"));
        assert_eq!(light(), Some([1, 2, 3]));
        // Desligar solta o pedido e fecha a porta.
        set_enabled(false);
        assert_eq!(light(), None);
        std::thread::sleep(Duration::from_millis(800));
        assert!(!RUNNING.load(Ordering::Relaxed));
    }

    #[test]
    fn dsx_messages_set_light_and_triggers() {
        let mut o = Over::default();
        let msg = r#"{"instructions":[{"type":2,"parameters":[0,255,"10",300]},{"type":1,"parameters":[0,2,13,3,6]},{"type":1,"parameters":[0,1,8,30]}]}"#;
        apply(&mut o, &Json::parse(msg).unwrap());
        assert_eq!(o.light, Some([255, 10, 255]));
        assert_eq!(o.trig[1], Some(Trig::Rigid { start: 3, power: 6 }));
        assert_eq!(o.trig[0], Some(Trig::Buzz { start: 0, power: 6, hz: 30 }));
        // Pelo nome, como o dsz aceita.
        apply(&mut o, &Json::parse(r#"{"instructions":[{"type":"TriggerUpdate","parameters":[0,1,"semiautomaticgun",2,7,8]}]}"#).unwrap());
        assert_eq!(o.trig[0], Some(Trig::Click { start: 2, power: 8 }));
        // Volta às opções do usuário.
        apply(&mut o, &Json::parse(r#"{"Instructions":[{"Type":7,"Parameters":[0]}]}"#).unwrap());
        assert_eq!(o, Over::default());
        // Lixo, gatilho inválido e mensagem funda demais não mexem em nada nem travam.
        for bad in ["", "{", "[1,2", "{\"instructions\":[{\"type\":1,\"parameters\":[0,9,7]}]}", &"[".repeat(500)] {
            if let Some(v) = Json::parse(bad) {
                apply(&mut o, &v);
            }
        }
        assert_eq!(o, Over::default());
        assert_eq!(Json::parse(" {\"a\": [true, null, -1.5e2, \"x\\\"\\u0041\"]} ").unwrap().get("A").unwrap().array().unwrap().len(), 4);
        // BOM no começo: os índices têm de ser do texto sem ele.
        assert!(matches!(Json::parse("\u{feff}{\"ab\": \"cd\"}").unwrap().get("ab"), Some(Json::Str(v)) if v == "cd"));
    }

    #[test]
    fn dsx_hardening_bounds_and_ttl_expiry() {
        // Payload acima do limite ou com nós demais é rejeitado.
        assert!(Json::parse(&" ".repeat(MAX_PACKET + 1)).is_none());
        let many = format!("[{}]", vec!["1"; MAX_JSON_NODES + 5].join(","));
        assert!(Json::parse(&many).is_none());

        // Strings não finitas ("NaN", "Infinity") e limites fora da faixa são contidos com segurança.
        let mut st = State::default();
        let t0 = Instant::now();
        let msg = r#"{"ttlMs":500,"instructions":[{"type":2,"parameters":[0,-50,"NaN","Infinity"]},{"type":1,"parameters":[0,1,17,-4,99,250]}]}"#;
        apply_state(&mut st, &Json::parse(msg).unwrap(), t0);
        assert_eq!(st.current(t0).light, Some([0, 0, 0]));
        assert_eq!(st.current(t0).trig[0], Some(Trig::Buzz { start: 0, power: 8, hz: 40 }));

        // Expiração automática após `ttlMs`.
        assert_eq!(st.current(t0 + Duration::from_millis(600)), Over::default());
        assert!(st.expires.is_none());

        // Poll sem mutação (`GetDSXStatus` ou `{}`) preserva a expiração pendente.
        apply_state(&mut st, &Json::parse(r#"{"ttlMs":500,"instructions":[{"type":2,"parameters":[0,1,2,3]}]}"#).unwrap(), t0);
        let prev_exp = st.expires;
        assert!(prev_exp.is_some());
        apply_state(&mut st, &Json::parse(r#"{"instructions":[{"type":0,"parameters":[]}]}"#).unwrap(), t0);
        assert_eq!(st.expires, prev_exp);
        apply_state(&mut st, &Json::parse(r#"{}"#).unwrap(), t0);
        assert_eq!(st.expires, prev_exp);

        // `ttlMs <= 0` limpa qualquer expiração pendente em vez de preservá-la.
        apply_state(&mut st, &Json::parse(r#"{"ttlMs":0,"instructions":[{"type":2,"parameters":[0,4,5,6]}]}"#).unwrap(), t0);
        assert!(st.expires.is_none());
        assert_eq!(st.current(t0 + Duration::from_secs(5)).light, Some([4, 5, 6]));
    }
}

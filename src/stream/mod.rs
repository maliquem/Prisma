//! Compartilhar tela: a página Compartilhar tela chama estes modos em processos próprios.
//!
//! Rede local, sem pareamento nem criptografia (só na versão de desenvolvimento): `--stream-host[=porta]` espera quem assiste; `--stream-control[=porta]` faz o mesmo e aceita mouse
//! e teclado de quem assiste. `--stream-view=endereço[:porta]|saida.txt|segundos` abre a janela que
//! assiste (saída e segundos são opcionais, para medir sem ninguém olhando).
//!
//! Internet, com pareamento e criptografia (compilado com `--features stream`): veja `net.rs`.

pub mod audio_dsp;
mod clip;
#[cfg(feature = "stream")]
pub mod cursor;
pub mod files;
mod hud;
pub mod ipc;
#[cfg(feature = "stream")]
pub mod code;
pub mod host;
#[cfg(feature = "stream")]
mod ear;
#[cfg(feature = "stream")]
mod kvm;
mod link;
mod mic;
#[cfg(feature = "stream")]
pub(crate) mod net;
#[cfg(feature = "stream")]
pub mod route;
mod pace;
mod pointer;
mod fec;
mod opus;
pub use opus::{Decoder as OpusDecoder, SurroundDecoder};
pub use fec::Rx as FecRx;
#[cfg(feature = "stream")]
pub use net::{device_rows, forget_device, me, net_path, presence_keep, presence_of, revoke_invite, set_device, wake_device, wake_note, DeviceRow, Presence, CODE_FAIL, CODE_LINE, CODE_OK, EXPIRES_LINE, INVITE_MINUTES};
#[cfg(feature = "stream")]
pub use net::unix_now;
pub(crate) mod pads;
mod screen;
#[cfg(feature = "stream")]
pub mod service;
pub mod rate;
pub mod view;
pub mod wave;
#[cfg(feature = "stream")]
mod wake;
#[cfg(feature = "stream")]
pub mod weblink;

pub use link::*;
mod opts;
pub use opts::*;

use crate::capture::mux::Codec;
pub use crate::sys::gpuuse::GpuUse;

pub const PORT: u16 = 47_600;

/// Pasta dos dados do compartilhamento: a do serviço, quando ele está instalado (ela é a mesma
/// para o ajudante SYSTEM e para quem usa o PC).
pub fn dir() -> std::path::PathBuf {
    let service = service_dir();
    if SERVICE.load(std::sync::atomic::Ordering::Relaxed) || service.join("servico.tsv").exists() {
        service
    } else {
        user_dir()
    }
}

pub fn user_dir() -> std::path::PathBuf {
    crate::config::data_dir().join("compartilhar")
}

/// Um aviso para a tela deste PC, de um processo do compartilhamento (o host, o Mouse e teclado):
/// o Prisma mostra por um instante. `key` é o texto em português, traduzido na hora de mostrar,
/// com `{}` trocado por `arg`.
pub fn notice(key: &str, arg: &str) {
    use std::io::Write;
    let clean = |s: &str| s.chars().filter(|c| !c.is_control()).collect::<String>();
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    let ck = clean(key);
    let ca = clean(arg);
    // Caminho zero-disco: anel atômico em memória compartilhada.
    if let Some(shm) = ipc::global() {
        shm.push_notice(&ck, &ca);
        // Só grava em disco se for serviço SYSTEM (cruzamento de sessão).
        if !SERVICE.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
    }
    let d = dir();
    let _ = std::fs::create_dir_all(&d);
    let p = d.join("avisos.txt");
    // Recomeça aqui: com o serviço, a página não consegue esvaziar o arquivo.
    if std::fs::metadata(&p).is_ok_and(|m| m.len() > 64 * 1024) {
        let _ = std::fs::write(&p, "");
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
        let _ = writeln!(f, "{ms}\t{ck}\t{ca}");
    }
}

/// Os avisos novos desde `since` (ms desde 1970), priorizando a memória compartilhada e caindo
/// para `avisos.txt` (serviço cross-session), já traduzidos.
pub fn take_notices(since: &mut u128) -> Vec<String> {
    let mut out: Vec<(u128, String)> = Vec::new();
    let mut newest = *since;
    if let Some(shm) = ipc::global() {
        let mut shm_since = *since;
        for (ms, key, arg) in shm.pop_notices(&mut shm_since) {
            out.push((ms, crate::i18n::tr(&key).replace("{}", &arg)));
            newest = newest.max(ms);
        }
    }
    let dirs = if ipc::global().is_some() {
        // Com SHM ativo na sessão do usuário, só precisa checar o diretório do serviço cross-session.
        vec![service_dir()]
    } else {
        vec![user_dir(), service_dir()]
    };
    for d in dirs {
        let p = d.join("avisos.txt");
        let Ok(text) = std::fs::read_to_string(&p) else { continue };
        for line in text.lines() {
            let mut f = line.splitn(3, '\t');
            let (Some(Ok(ms)), Some(key), arg) = (f.next().map(str::parse::<u128>), f.next(), f.next().unwrap_or("")) else { continue };
            if ms > *since {
                let msg = crate::i18n::tr(key).replace("{}", arg);
                if !out.iter().any(|(t, m)| *t == ms && m == &msg) {
                    out.push((ms, msg));
                }
                newest = newest.max(ms);
            }
        }
        if text.len() > 64 * 1024 {
            let _ = std::fs::write(&p, "");
        }
    }
    *since = newest;
    out.sort_by_key(|o| o.0);
    out.into_iter().map(|o| o.1).collect()
}

/// O começo das linhas de latência que os modos escrevem no registro deles; a página mostra.
pub const LAT_LINE: &str = "latência: ";
/// A dica quando a conexão pela internet cai no relé da n0 (o caminho começa com "pelo relé").
pub const RELAY_TIP: &str = "Pelo relé fica lento: abra a porta fixa no host ou use VPN.";

/// Junta as medidas de latência e escreve uma linha no registro a cada 5 segundos: a média, a
/// menor e a maior da rede (ida e volta) e, quando há, a do que a pessoa sente (`extra`, com nome).
pub struct LatLog {
    net: Vec<f64>,
    extra: Vec<f64>,
    extra_name: &'static str,
    /// O PC medido, quando o processo fala com mais de um (Mouse e teclado).
    who: String,
    at: std::time::Instant,
}

impl LatLog {
    pub fn new(extra_name: &'static str) -> Self {
        LatLog { net: Vec::new(), extra: Vec::new(), extra_name, who: String::new(), at: std::time::Instant::now() }
    }

    /// Com o nome do PC na linha.
    #[cfg_attr(not(feature = "stream"), allow(dead_code))]
    pub fn of(mut self, who: &str) -> Self {
        self.who = format!("«{who}» ");
        self
    }

    pub fn add(&mut self, net_ms: f64, extra_ms: Option<f64>) {
        if net_ms > 0.0 {
            self.net.push(net_ms);
        }
        if let Some(e) = extra_ms.filter(|e| *e > 0.0) {
            self.extra.push(e);
        }
        if self.at.elapsed() >= std::time::Duration::from_secs(5) {
            if let Some(line) = self.line() {
                let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
                eprintln!("{LAT_LINE}{:02}:{:02}:{:02} {}{line}", t.wHour, t.wMinute, t.wSecond, self.who);
            }
            self.net.clear();
            self.extra.clear();
            self.at = std::time::Instant::now();
        }
    }

    fn line(&self) -> Option<String> {
        let stats = |v: &[f64]| {
            let avg = v.iter().sum::<f64>() / v.len() as f64;
            let (lo, hi) = v.iter().fold((f64::MAX, 0.0f64), |(l, h), &x| (l.min(x), h.max(x)));
            format!("{avg:.0} ms (mín {lo:.0}, máx {hi:.0})")
        };
        if self.net.is_empty() {
            return None;
        }
        let mut s = format!("rede {}", stats(&self.net));
        if !self.extra.is_empty() {
            s.push_str(&format!(" · {} {}", self.extra_name, stats(&self.extra)));
        }
        Some(s)
    }
}

pub fn service_dir() -> std::path::PathBuf {
    crate::sys::known_folder(&windows::Win32::UI::Shell::FOLDERID_ProgramData).join("Prisma").join("compartilhar")
}

/// Este processo é o ajudante do serviço (SYSTEM, na sessão de quem usa o PC).
pub static SERVICE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Tamanho máximo de um pacote: cabe em qualquer rede sem se partir.
pub const MTU: usize = 1200;
const MAGIC: [u8; 2] = *b"PR";
const VERSION: u8 = 1;
pub const VIDEO_HEAD: usize = 24;

#[derive(Clone, Copy, PartialEq, Debug)]
#[repr(u8)]
pub enum Kind {
    Video = 1,
    Info = 2,
    Hello = 3,
    KeyReq = 4,
    Ping = 5,
    Pong = 6,
    Bye = 7,
    Audio = 8,
    Input = 9,
    Nack = 10,
    Pad = 11,
    Rumble = 12,
    PadInfo = 13,
    Sas = 14,
    Clip = 15,
    // Números a partir de 20: versões anteriores ignoram tipo que não conhecem.
    Fec = 20,
    Loss = 21,
    Opus = 22,
    ClipOffer = 23,
    ClipWant = 24,
    ClipData = 25,
    /// Número alto de propósito: os de 16 em diante ficam para as outras frentes do compartilhamento.
    Rate = 26,
    /// Microfone de quem assiste para o host (veja `mic.rs`). Host antigo ignora.
    Mic = 27,
    /// Cursor do host desenhado por quem assiste (veja `pointer.rs`). Versões antigas ignoram.
    Cursor = 28,
    /// O jogo do host prendeu o cursor: quem pediu o mouse relativo passa a mandar deslocamentos.
    Mouse = 29,
    /// Bloco de som surround 5.1 / 7.1 em Opus multistream. Versões antigas ignoram.
    OpusMulti = 30,
    /// Retomada rápida de sessão após queda breve de Wi-Fi (<300 ms), mantendo controles virtuais.
    Resume = 31,
}

// ---------- Permissões de quem assiste ----------
// Ver o vídeo vale sempre; o resto é por aparelho. Os bits livres ficam para o que vier
// (área de transferência, controle do host), e o "Acesso total" já os inclui.

pub const SOUND: u8 = 1;
pub const PAD: u8 = 2;
pub const KEYBOARD: u8 = 4;
pub const MOUSE: u8 = 8;
/// A tela segura do Windows (UAC, bloqueio, PIN) e o Ctrl+Alt+Del, só com o serviço.
pub const SYSTEM: u8 = 16;
/// Área de transferência, só texto, nos dois sentidos.
pub const COPY: u8 = 32;
/// O microfone de quem assiste toca no CABLE Input do host (VB-CABLE).
pub const MIC: u8 = 64;
/// Compartilhamento de arquivos P2P entre os dois PCs.
pub const FILES: u8 = 128;
pub const TOTAL: u8 = 0xFF;

/// Predefinições: nome no arquivo e na linha de comando, nome na tela, permissões.
pub const PRESETS: [(&str, &str, u8); 4] = [
    ("total", "Acesso total", TOTAL),
    ("jogar", "Ver e usar controle", SOUND | PAD),
    ("teclado-mouse", "Ver, controle, teclado e mouse", SOUND | PAD | KEYBOARD | MOUSE),
    ("ver", "Só ver", SOUND),
];
pub const PERM_NAMES: [(&str, &str, u8); 8] = [
    ("som", "som", SOUND),
    ("controle", "controle de jogo", PAD),
    ("teclado", "teclado", KEYBOARD),
    ("mouse", "mouse", MOUSE),
    ("sistema", "tela segura do Windows", SYSTEM),
    ("copiar", "área de transferência", COPY),
    ("microfone", "microfone de quem assiste", MIC),
    ("arquivos", "compartilhar arquivos", FILES),
];

/// Lê uma predefinição ou uma lista como `som,controle`. `video` é só o vídeo, sem nada mais.
/// Aceita os nomes antigos do arquivo: `controlar` (tudo) e `ver`.
#[cfg_attr(not(feature = "stream"), allow(dead_code))]
pub fn parse_perms(s: &str) -> Option<u8> {
    let s = s.trim().to_lowercase();
    match s.as_str() {
        "controlar" | "control" => return Some(TOTAL),
        "video" | "vídeo" => return Some(0),
        _ => {}
    }
    if let Some(p) = PRESETS.iter().find(|p| p.0 == s) {
        return Some(p.2);
    }
    let mut bits = 0;
    for part in s.split([',', '+', ' ']).filter(|p| !p.is_empty()) {
        bits |= PERM_NAMES.iter().find(|n| n.0 == part)?.2;
    }
    (bits != 0).then_some(bits)
}

/// Como as permissões vão para o arquivo: a predefinição, ou a lista.
#[cfg_attr(not(feature = "stream"), allow(dead_code))]
pub fn perms_key(p: u8) -> String {
    if let Some(x) = PRESETS.iter().find(|x| x.2 == p) {
        return x.0.to_string();
    }
    let list: Vec<&str> = PERM_NAMES.iter().filter(|n| p & n.2 != 0).map(|n| n.0).collect();
    if list.is_empty() {
        "video".to_string()
    } else {
        list.join(",")
    }
}

/// Como as permissões aparecem para ela.
pub fn perms_text(p: u8) -> String {
    if let Some(x) = PRESETS.iter().find(|x| x.2 == p) {
        return x.1.to_string();
    }
    let mut list = vec!["ver"];
    list.extend(PERM_NAMES.iter().filter(|n| p & n.2 != 0).map(|n| n.1));
    list.join(", ")
}

// ---------- Controles ----------

/// Estado de um controle tipo Xbox, igual ao do XInput.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct PadState {
    pub buttons: u16,
    pub lt: u8,
    pub rt: u8,
    pub lx: i16,
    pub ly: i16,
    pub rx: i16,
    pub ry: i16,
}

/// Até quatro controles de cada lado, como no XInput. O número 4 é o teclado virando controle.
pub const PADS: usize = 5;
/// `PadInfo.why`: por que o controle não entrou.
pub const PAD_OK: u8 = 0;
pub const PAD_NO_PERMISSION: u8 = 1;
pub const PAD_NO_DRIVER: u8 = 2;
pub const PAD_FULL: u8 = 3;
pub const PAD_ANTI_CHEAT: u8 = 4;
pub const PAD_LOOP: u8 = 5;
pub const PAD_NO_GAME: u8 = 6;

pub fn pad_why(why: u8) -> &'static str {
    match why {
        PAD_NO_PERMISSION => "sem permissão de controle",
        PAD_NO_DRIVER => "o host não tem a ponte de controles",
        PAD_FULL => "as quatro vagas estão ocupadas",
        PAD_ANTI_CHEAT => "o jogo aberto no host tem anti-cheat",
        PAD_LOOP => "é um controle virtual do próprio host",
        PAD_NO_GAME => "aguardando um jogo abrir no host",
        _ => "",
    }
}

/// Som: 48 kHz, dois canais, 16 bits, em blocos de 5 ms.
pub const AUDIO_RATE: u32 = 48_000;
pub const AUDIO_BLOCK: usize = 240;
/// Microfone de quem assiste: 48 kHz, um canal, 16 bits, em blocos de 10 ms.
pub const MIC_BLOCK: usize = 480;

/// Um evento de mouse ou teclado de quem assiste.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Input {
    /// Posição na imagem, de 0 a 65535 nos dois eixos.
    Move { x: u16, y: u16 },
    /// 0 esquerdo, 1 direito, 2 meio, 3 e 4 laterais.
    Button { button: u8, down: bool },
    Wheel { delta: i16, horizontal: bool },
    /// Código de varredura do teclado, que não depende do idioma do teclado.
    Key { scan: u16, extended: bool, down: bool },
    /// Mouse e teclado: o mouse saiu desta tela para a de outro PC. Quem recebe esconde o cursor
    /// até o mouse voltar ou o mouse de lá se mexer. Versões antigas ignoram.
    Away,
    /// Teclado: o Caps Lock e o Num Lock de quem assiste. O host acerta os dele por eles; as
    /// teclas em si não vão, senão os dois lados trocariam e podiam ficar diferentes.
    Locks { caps: bool, num: bool },
    /// Teclado: um atalho de quem assiste usou Ctrl, Alt e Shift, que já desceram no host. Ele
    /// toca uma tecla sem uso antes de soltá-los, senão o Alt+Shift e o Ctrl+Shift trocam o
    /// teclado dele (ABNT2, US-Internacional...).
    Mask,
    /// Mouse relativo: quanto o mouse andou, para o jogo que escondeu e prendeu o cursor
    /// ([`RELATIVE_MOUSE`]). Host antigo ignora.
    Rel { dx: i16, dy: i16 },
}

pub const INPUT_SIZE: usize = 8;
/// Quantos eventos recentes vão em cada pacote, para um pacote perdido não perder uma tecla.
pub const INPUT_KEEP: usize = 16;

impl Input {
    fn put(&self, out: &mut Vec<u8>) {
        let (k, f, a, b): (u8, u8, u16, u16) = match *self {
            Input::Move { x, y } => (1, 0, x, y),
            Input::Button { button, down } => (2, down as u8, button as u16, 0),
            Input::Wheel { delta, horizontal } => (3, horizontal as u8, delta as u16, 0),
            Input::Key { scan, extended, down } => (4, down as u8 | (extended as u8) << 1, scan, 0),
            Input::Away => (5, 0, 0, 0),
            Input::Locks { caps, num } => (6, caps as u8 | (num as u8) << 1, 0, 0),
            Input::Mask => (7, 0, 0, 0),
            Input::Rel { dx, dy } => (8, 0, dx as u16, dy as u16),
        };
        out.push(k);
        out.push(f);
        out.extend_from_slice(&a.to_le_bytes());
        out.extend_from_slice(&b.to_le_bytes());
        out.extend_from_slice(&[0, 0]);
    }

    pub fn get(b: &[u8]) -> Option<Self> {
        let (k, f, a, c) = (*b.first()?, *b.get(1)?, u16_at(b, 2)?, u16_at(b, 4)?);
        Some(match k {
            1 => Input::Move { x: a, y: c },
            2 => Input::Button { button: a as u8, down: f & 1 != 0 },
            3 => Input::Wheel { delta: a as i16, horizontal: f & 1 != 0 },
            4 => Input::Key { scan: a, extended: f & 2 != 0, down: f & 1 != 0 },
            5 => Input::Away,
            6 => Input::Locks { caps: f & 1 != 0, num: f & 2 != 0 },
            7 => Input::Mask,
            8 => Input::Rel { dx: a as i16, dy: c as i16 },
            _ => return None,
        })
    }
}

/// `Hello.flags`: a tela de quem assiste está em HDR.
pub const SEES_HDR: u16 = 1;
/// `Hello.flags`: quem assiste pede 4:4:4 (`PRISMA_444=1`) e decodifica HEVC 4:4:4 (NVDEC numa placa
/// NVIDIA).
pub const DECODES_444: u16 = 2;
/// `Hello.flags`: só mouse, teclado e área de transferência, sem vídeo nem som (o mouse passa
/// da borda desta tela para a do host). Host de versão anterior manda o vídeo assim mesmo.
#[cfg_attr(not(feature = "stream"), allow(dead_code))]
pub const NO_VIDEO: u16 = 4;
/// `Hello.flags`: só o som do host, sem vídeo (Só o som). Host de versão anterior manda o vídeo
/// assim mesmo.
#[cfg_attr(not(feature = "stream"), allow(dead_code))]
pub const SOUND_ONLY: u16 = 8;
/// `Hello.flags`: quem assiste pede 4:4:4. Vale para o PyroWave, que decodifica 4:4:4 em qualquer
/// placa; o HEVC 4:4:4 ainda pede também [`DECODES_444`].
pub const ASKS_444: u16 = 16;
/// `Hello.flags`: quem assiste refaz pedaços perdidos com a paridade ([`Msg::Fec`]) e mede a perda
/// ([`Msg::Loss`]). Só ele recebe a paridade.
pub const FEC_OK: u16 = 32;
/// `Hello.flags`: quem assiste decodifica o som em Opus ([`Msg::Opus`]). O host só manda Opus
/// fora da rede local; na rede local o som continua PCM.
pub const OPUS_OK: u16 = 64;
/// `Hello.flags`: quem assiste pede o ritmo constante (com a tela parada, o host repete o último
/// quadro). Sem o bit, o host manda só quando a tela muda. Mudar só ele não recomeça o vídeo.
pub const CONSTANT: u16 = 128;
/// `Hello.flags` (segundo byte, no fim; host antigo ignora): quem assiste pede 10 bits com a tela
/// SDR, para tirar as faixas dos degradês. O host aceita com a opção de 10 bits e um NVENC que faça.
pub const ASKS_10: u16 = 256;
/// `Hello.flags` (segundo byte): quem assiste desenha o cursor do host com o cursor dele, para o
/// mouse não esperar a ida e volta. Com uma pessoa só assistindo, que pediu, o host tira o cursor
/// do vídeo e manda o formato ([`Msg::Cursor`]). Mudar só ele não recomeça o vídeo. Host antigo ignora.
pub const LOCAL_CURSOR: u16 = 512;
/// `Hello.flags` (segundo byte): quem assiste manda o mouse relativo ([`Input::Rel`]) quando o host
/// avisa que o jogo escondeu e prendeu o cursor ([`Msg::Mouse`]). Mudar só ele não recomeça o
/// vídeo. Host antigo ignora.
pub const RELATIVE_MOUSE: u16 = 1024;
/// `Hello.flags` (segundo byte): quem assiste suporta áudio surround 5.1/7.1 em Opus multistream (`Msg::OpusMulti`).
pub const SURROUND_OK: u16 = 2048;
/// `Hello.flags` (segundo byte): quem assiste suporta retomada rápida de sessão (`Msg::Resume`).
pub const FAST_RECONNECT: u16 = 4096;

/// O que um pacote diz.
#[derive(Debug, PartialEq)]
pub enum Msg<'a> {
    /// Um pedaço de quadro. `more`: o pacote do PyroWave continua no pedaço seguinte (um bloco maior
    /// que um datagrama); no NVENC é sempre falso.
    Video { key: bool, more: bool, idx: u16, count: u16, frame: u32, pts: i64, data: &'a [u8] },
    /// Como o vídeo está saindo: codec, tamanho e quadros por segundo.
    /// `perms` são as permissões de quem assiste ([`SOUND`], [`PAD`], [`KEYBOARD`], [`MOUSE`]); `recover`, se ele se recupera de um quadro
    /// perdido sem quadro-chave (quem assiste avisa com `Nack` e segue mostrando). `hdr10`: 10 bits,
    /// BT.2020 com PQ. `yuv444`: HEVC com a cor inteira em cada pixel. `deep`: 10 bits com a tela SDR
    /// (BT.709); só vai a quem pediu [`ASKS_10`] (byte no fim, depois do `priority`).
    /// `priority`: 0 menor atraso, 1 equilibrado, 2 qualidade; 255 quando o host é de uma versão
    /// que não manda (o byte veio depois, no fim, e as versões antigas o ignoram).
    Info { codec: VideoCodec, w: u32, h: u32, fps: u32, perms: u8, recover: bool, hdr10: bool, yuv444: bool, priority: u8, deep: bool },
    /// Quem assiste chegou: tamanho e Hz da tela dele, codecs que ele decodifica (bits 0 H.264,
    /// 1 HEVC, 2 AV1, 3 PyroWave) e o número do processo, para o host tirar o som dele quando os dois estão no mesmo PC.
    /// `flags`: [`SEES_HDR`] e [`DECODES_444`].
    Hello { w: u32, h: u32, hz: u32, codecs: u8, pid: u32, flags: u16 },
    KeyReq,
    /// `gpu`: quem assiste está com o medidor detalhado e quer o uso da GPU do host (byte no fim; host antigo ignora).
    Ping { t: i64, gpu: bool },
    /// Resposta ao Ping, com a hora do host para acertar os relógios e, se pedido, o uso da GPU
    /// dele (no fim; quem assiste antigo ignora, host antigo não manda).
    Pong { t: i64, host: i64, gpu: Option<GpuUse> },
    Bye,
    /// Bloco de som, com número de sequência.
    Audio { seq: u32, pts: i64, data: &'a [u8] },
    /// Os eventos mais recentes; o primeiro tem o número `first` e os seguintes vêm em ordem.
    Input { first: u32, events: &'a [u8] },
    /// Quem assiste perdeu este quadro (e talvez os seguintes até agora).
    Nack { frame: u32 },
    /// Um controle de quem assiste: o número dele lá (0 a 3, 4 é o teclado), a sequência (só vale a
    /// mais nova) e o estado. `on` falso: o controle saiu.
    Pad { pad: u8, seq: u16, on: bool, state: PadState },
    /// Vibração do controle virtual, de 0 a 255 nos dois motores.
    Rumble { pad: u8, low: u8, high: u8 },
    /// O que o host fez com o controle: jogador 1 a 4, a vaga do XInput lá (255 sem saber), ou
    /// jogador 0 e o motivo em `why`.
    PadInfo { pad: u8, player: u8, slot: u8, why: u8 },
    /// Ctrl+Alt+Del no host (só com o serviço e a permissão `SYSTEM`).
    Sas,
    /// Um pedaço de texto copiado: `part` de `parts`, do texto `id`.
    Clip { id: u16, part: u8, parts: u8, data: &'a [u8] },
    /// Paridade Reed-Solomon do quadro `frame` (que tem `count` pedaços): a `idx` de `rec` (veja
    /// `fec.rs`). O cabeçalho tem o tamanho do vídeo.
    Fec { frame: u32, pts: i64, key: bool, count: u16, idx: u16, rec: u16, data: &'a [u8] },
    /// Quem assiste conta ao host a perda de pacotes de vídeo do último segundo, em milésimos,
    /// medida antes do FEC refazer.
    Loss { permille: u16 },
    /// Bloco de som de 5 ms em Opus, como o [`Msg::Audio`].
    Opus { seq: u32, pts: i64, data: &'a [u8] },
    /// Área de transferência com imagem ou arquivos: há `size` bytes para buscar. Quem tem a
    /// permissão `COPY` pede com [`Msg::ClipWant`]; uma versão anterior ignora.
    ClipOffer { id: u16, size: u32 },
    /// Pede os pedaços `start..start + count` do conteúdo `id`.
    ClipWant { id: u16, start: u32, count: u16 },
    /// O pedaço `idx` do conteúdo `id`.
    ClipData { id: u16, idx: u32, data: &'a [u8] },
    /// Retorno de quem assiste para o controle de taxa (veja `rate.rs`). Host antigo ignora.
    Rate(rate::Report),
    /// Microfone de quem assiste, um bloco de `MIC_BLOCK` amostras. Host antigo ignora.
    Mic(&'a [u8]),
    /// O cursor do host para quem pediu [`LOCAL_CURSOR`]: `visible` falso (o jogo escondeu, ou o
    /// cursor voltou ao vídeo) vem sem pedaços; visível, cada pacote leva um pedaço do formato
    /// `shape` (comprimido, veja `pointer.rs`). `std`: o cursor padrão do Windows que está à vista
    /// (veja `pointer.rs`), ou 0 para o formato próprio. Vai no mesmo byte do `visible` (1 + `std`):
    /// quem assiste antigo lê só "à vista", e host antigo manda 1.
    Cursor { shape: u16, visible: bool, std: u8, part: u8, parts: u8, data: &'a [u8] },
    /// Para quem pediu [`RELATIVE_MOUSE`]: o mouse vai relativo (o jogo prendeu o cursor) ou não.
    Mouse { relative: bool },
    /// Bloco de som surround 5.1 / 7.1 (6 ou 8 canais) em Opus multistream.
    OpusMulti { seq: u32, pts: i64, channels: u8, data: &'a [u8] },
    /// Token de retomada rápida de sessão para reconectar sem fechar a janela nem desplugar ViGEm.
    Resume { token: [u8; 16] },
}

/// O codec do vídeo na rede: um dos de sempre (NVENC e Media Foundation) ou o PyroWave, que só
/// sai na rede local ou pela VPN (veja `wave.rs`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum VideoCodec {
    Std(Codec),
    Wave,
}

/// `Hello.codecs`: quem assiste tem o PyroWave. Quem não conhece o bit nunca o liga, e o host
/// nunca manda PyroWave para quem não pediu.
pub const WAVE: u8 = 8;

pub fn codec_bit(c: Codec) -> u8 {
    match c {
        Codec::H264 => 1,
        Codec::Hevc => 2,
        Codec::Av1 => 4,
    }
}

fn codec_id(c: VideoCodec) -> u8 {
    match c {
        VideoCodec::Std(Codec::H264) => 0,
        VideoCodec::Std(Codec::Hevc) => 1,
        VideoCodec::Std(Codec::Av1) => 2,
        VideoCodec::Wave => 3,
    }
}

fn codec_of(v: u8) -> Option<VideoCodec> {
    Some(match v {
        0 => VideoCodec::Std(Codec::H264),
        1 => VideoCodec::Std(Codec::Hevc),
        2 => VideoCodec::Std(Codec::Av1),
        3 => VideoCodec::Wave,
        _ => return None,
    })
}

pub fn codec_name(c: VideoCodec) -> &'static str {
    match c {
        VideoCodec::Std(Codec::Av1) => "AV1",
        VideoCodec::Std(Codec::Hevc) => "HEVC",
        VideoCodec::Std(Codec::H264) => "H.264",
        VideoCodec::Wave => "PyroWave",
    }
}

fn head(out: &mut Vec<u8>, k: Kind) {
    out.clear();
    out.extend_from_slice(&MAGIC);
    out.push(k as u8);
    out.push(VERSION);
}

/// Monta o cabeçalho fixo de 24 bytes de um pacote `Msg::Video` diretamente em array de pilha (zero heap).
pub(crate) fn video_head_ex(key: bool, more: bool, idx: u16, count: u16, frame: u32, pts: i64) -> [u8; VIDEO_HEAD] {
    let mut h = [0u8; VIDEO_HEAD];
    h[0] = MAGIC[0];
    h[1] = MAGIC[1];
    h[2] = Kind::Video as u8;
    h[3] = VERSION;
    h[4] = key as u8;
    h[5] = more as u8;
    h[6..8].copy_from_slice(&idx.to_le_bytes());
    h[8..10].copy_from_slice(&count.to_le_bytes());
    h[12..16].copy_from_slice(&frame.to_le_bytes());
    h[16..24].copy_from_slice(&pts.to_le_bytes());
    h
}

pub(crate) fn video_head(frame: u32, idx: u16, count: u16, more: bool, pts: i64) -> [u8; VIDEO_HEAD] {
    video_head_ex(false, more, idx, count, frame, pts)
}

pub fn write(out: &mut Vec<u8>, m: &Msg) {
    match *m {
        Msg::Video { key, more, idx, count, frame, pts, data } => {
            head(out, Kind::Video);
            out.push(key as u8);
            out.push(more as u8);
            out.extend_from_slice(&idx.to_le_bytes());
            out.extend_from_slice(&count.to_le_bytes());
            out.extend_from_slice(&[0, 0]);
            out.extend_from_slice(&frame.to_le_bytes());
            out.extend_from_slice(&pts.to_le_bytes());
            out.extend_from_slice(data);
        }
        Msg::Info { codec, w, h, fps, perms, recover, hdr10, yuv444, priority, deep } => {
            head(out, Kind::Info);
            out.push(codec_id(codec));
            out.extend_from_slice(&w.to_le_bytes());
            out.extend_from_slice(&h.to_le_bytes());
            out.extend_from_slice(&fps.to_le_bytes());
            out.push(perms);
            out.push(recover as u8);
            out.push(hdr10 as u8);
            out.push(yuv444 as u8);
            out.push(priority);
            out.push(deep as u8);
        }
        Msg::Hello { w, h, hz, codecs, pid, flags } => {
            head(out, Kind::Hello);
            out.extend_from_slice(&w.to_le_bytes());
            out.extend_from_slice(&h.to_le_bytes());
            out.extend_from_slice(&hz.to_le_bytes());
            out.push(codecs);
            out.extend_from_slice(&pid.to_le_bytes());
            out.push(flags as u8);
            if flags > 0xFF {
                out.push((flags >> 8) as u8);
            }
        }
        Msg::KeyReq => head(out, Kind::KeyReq),
        Msg::Ping { t, gpu } => {
            head(out, Kind::Ping);
            out.extend_from_slice(&t.to_le_bytes());
            if gpu {
                out.push(1);
            }
        }
        Msg::Pong { t, host, gpu } => {
            head(out, Kind::Pong);
            out.extend_from_slice(&t.to_le_bytes());
            out.extend_from_slice(&host.to_le_bytes());
            if let Some(g) = gpu {
                out.extend_from_slice(&g.bytes());
            }
        }
        Msg::Bye => head(out, Kind::Bye),
        Msg::Audio { seq, pts, data } => {
            head(out, Kind::Audio);
            out.extend_from_slice(&seq.to_le_bytes());
            out.extend_from_slice(&pts.to_le_bytes());
            out.extend_from_slice(data);
        }
        Msg::Input { first, events } => {
            head(out, Kind::Input);
            out.extend_from_slice(&first.to_le_bytes());
            out.extend_from_slice(events);
        }
        Msg::Nack { frame } => {
            head(out, Kind::Nack);
            out.extend_from_slice(&frame.to_le_bytes());
        }
        Msg::Pad { pad, seq, on, state: s } => {
            head(out, Kind::Pad);
            out.push(pad);
            out.push(on as u8);
            out.extend_from_slice(&seq.to_le_bytes());
            out.extend_from_slice(&s.buttons.to_le_bytes());
            out.push(s.lt);
            out.push(s.rt);
            for v in [s.lx, s.ly, s.rx, s.ry] {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        Msg::Rumble { pad, low, high } => {
            head(out, Kind::Rumble);
            out.extend_from_slice(&[pad, low, high]);
        }
        Msg::PadInfo { pad, player, slot, why } => {
            head(out, Kind::PadInfo);
            out.extend_from_slice(&[pad, player, slot, why]);
        }
        Msg::Sas => head(out, Kind::Sas),
        Msg::Clip { id, part, parts, data } => {
            head(out, Kind::Clip);
            out.extend_from_slice(&id.to_le_bytes());
            out.extend_from_slice(&[part, parts]);
            out.extend_from_slice(data);
        }
        Msg::Fec { frame, pts, key, count, idx, rec, data } => {
            head(out, Kind::Fec);
            out.extend_from_slice(&frame.to_le_bytes());
            out.extend_from_slice(&pts.to_le_bytes());
            out.extend_from_slice(&[key as u8, 0]);
            out.extend_from_slice(&count.to_le_bytes());
            out.extend_from_slice(&idx.to_le_bytes());
            out.extend_from_slice(&rec.to_le_bytes());
            out.extend_from_slice(data);
        }
        Msg::Loss { permille } => {
            head(out, Kind::Loss);
            out.extend_from_slice(&permille.to_le_bytes());
        }
        Msg::Opus { seq, pts, data } => {
            head(out, Kind::Opus);
            out.extend_from_slice(&seq.to_le_bytes());
            out.extend_from_slice(&pts.to_le_bytes());
            out.extend_from_slice(data);
        }
        Msg::ClipOffer { id, size } => {
            head(out, Kind::ClipOffer);
            out.extend_from_slice(&id.to_le_bytes());
            out.extend_from_slice(&size.to_le_bytes());
        }
        Msg::ClipWant { id, start, count } => {
            head(out, Kind::ClipWant);
            out.extend_from_slice(&id.to_le_bytes());
            out.extend_from_slice(&start.to_le_bytes());
            out.extend_from_slice(&count.to_le_bytes());
        }
        Msg::ClipData { id, idx, data } => {
            head(out, Kind::ClipData);
            out.extend_from_slice(&id.to_le_bytes());
            out.extend_from_slice(&idx.to_le_bytes());
            out.extend_from_slice(data);
        }
        Msg::Rate(r) => {
            head(out, Kind::Rate);
            out.extend_from_slice(&r.delay_ms.to_le_bytes());
            out.extend_from_slice(&r.loss_pm.to_le_bytes());
            out.extend_from_slice(&r.kbps.to_le_bytes());
        }
        Msg::Mic(data) => {
            head(out, Kind::Mic);
            out.extend_from_slice(data);
        }
        Msg::Cursor { shape, visible, std, part, parts, data } => {
            head(out, Kind::Cursor);
            out.extend_from_slice(&shape.to_le_bytes());
            out.extend_from_slice(&[if visible { std.saturating_add(1) } else { 0 }, part, parts]);
            out.extend_from_slice(data);
        }
        Msg::Mouse { relative } => {
            head(out, Kind::Mouse);
            out.push(relative as u8);
        }
        Msg::OpusMulti { seq, pts, channels, data } => {
            head(out, Kind::OpusMulti);
            out.extend_from_slice(&seq.to_le_bytes());
            out.extend_from_slice(&pts.to_le_bytes());
            out.push(channels);
            out.extend_from_slice(data);
        }
        Msg::Resume { token } => {
            head(out, Kind::Resume);
            out.extend_from_slice(&token);
        }
    }
}

/// Monta o pacote de entrada com os eventos guardados (o mais antigo tem o número `first`).
pub fn write_input(out: &mut Vec<u8>, first: u32, events: &[Input]) {
    let mut ev = Vec::with_capacity(events.len() * INPUT_SIZE);
    for e in events {
        e.put(&mut ev);
    }
    write(out, &Msg::Input { first, events: &ev });
}

fn u16_at(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?))
}
fn u32_at(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
}
fn i64_at(b: &[u8], i: usize) -> Option<i64> {
    Some(i64::from_le_bytes(b.get(i..i + 8)?.try_into().ok()?))
}

/// Lê um pacote. Pacote de outro programa, de outra versão ou cortado vira `None`.
pub fn read(b: &[u8]) -> Option<Msg<'_>> {
    if b.len() < 4 || b[..2] != MAGIC || b[3] != VERSION {
        return None;
    }
    Some(match b[2] {
        1 => Msg::Video {
            key: *b.get(4)? != 0,
            more: *b.get(5)? != 0,
            idx: u16_at(b, 6)?,
            count: u16_at(b, 8)?,
            frame: u32_at(b, 12)?,
            pts: i64_at(b, 16)?,
            data: b.get(VIDEO_HEAD..)?,
        },
        2 => Msg::Info { codec: codec_of(*b.get(4)?)?, w: u32_at(b, 5)?, h: u32_at(b, 9)?, fps: u32_at(b, 13)?, perms: *b.get(17)?, recover: *b.get(18)? != 0, hdr10: *b.get(19)? != 0, yuv444: *b.get(20)? != 0, priority: b.get(21).copied().unwrap_or(255), deep: b.get(22) == Some(&1) },
        3 => Msg::Hello { w: u32_at(b, 4)?, h: u32_at(b, 8)?, hz: u32_at(b, 12)?, codecs: *b.get(16)?, pid: u32_at(b, 17)?, flags: *b.get(21)? as u16 | (b.get(22).copied().unwrap_or(0) as u16) << 8 },
        4 => Msg::KeyReq,
        5 => Msg::Ping { t: i64_at(b, 4)?, gpu: b.get(12) == Some(&1) },
        6 => Msg::Pong { t: i64_at(b, 4)?, host: i64_at(b, 12)?, gpu: b.get(20..).and_then(GpuUse::from_bytes) },
        7 => Msg::Bye,
        8 => Msg::Audio { seq: u32_at(b, 4)?, pts: i64_at(b, 8)?, data: b.get(16..)? },
        9 => {
            let events = b.get(8..)?;
            if events.len() % INPUT_SIZE != 0 {
                return None;
            }
            Msg::Input { first: u32_at(b, 4)?, events }
        }
        10 => Msg::Nack { frame: u32_at(b, 4)? },
        11 => Msg::Pad {
            pad: *b.get(4)?,
            on: *b.get(5)? != 0,
            seq: u16_at(b, 6)?,
            state: PadState {
                buttons: u16_at(b, 8)?,
                lt: *b.get(10)?,
                rt: *b.get(11)?,
                lx: u16_at(b, 12)? as i16,
                ly: u16_at(b, 14)? as i16,
                rx: u16_at(b, 16)? as i16,
                ry: u16_at(b, 18)? as i16,
            },
        },
        12 => Msg::Rumble { pad: *b.get(4)?, low: *b.get(5)?, high: *b.get(6)? },
        13 => Msg::PadInfo { pad: *b.get(4)?, player: *b.get(5)?, slot: *b.get(6)?, why: *b.get(7)? },
        14 => Msg::Sas,
        15 => Msg::Clip { id: u16_at(b, 4)?, part: *b.get(6)?, parts: *b.get(7)?, data: b.get(8..)? },
        20 => Msg::Fec { frame: u32_at(b, 4)?, pts: i64_at(b, 8)?, key: *b.get(16)? != 0, count: u16_at(b, 18)?, idx: u16_at(b, 20)?, rec: u16_at(b, 22)?, data: b.get(VIDEO_HEAD..)? },
        21 => Msg::Loss { permille: u16_at(b, 4)? },
        22 => Msg::Opus { seq: u32_at(b, 4)?, pts: i64_at(b, 8)?, data: b.get(16..)? },
        23 => Msg::ClipOffer { id: u16_at(b, 4)?, size: u32_at(b, 6)? },
        24 => Msg::ClipWant { id: u16_at(b, 4)?, start: u32_at(b, 6)?, count: u16_at(b, 10)? },
        25 => Msg::ClipData { id: u16_at(b, 4)?, idx: u32_at(b, 6)?, data: b.get(10..)? },
        26 => Msg::Rate(rate::Report { delay_ms: u16_at(b, 4)?, loss_pm: u16_at(b, 6)?, kbps: u32_at(b, 8)? }),
        27 => Msg::Mic(b.get(4..)?),
        28 => Msg::Cursor { shape: u16_at(b, 4)?, visible: *b.get(6)? != 0, std: b.get(6)?.saturating_sub(1), part: *b.get(7)?, parts: *b.get(8)?, data: b.get(9..)? },
        29 => Msg::Mouse { relative: *b.get(4)? != 0 },
        30 => Msg::OpusMulti { seq: u32_at(b, 4)?, pts: i64_at(b, 8)?, channels: *b.get(16)?, data: b.get(17..)? },
        31 => Msg::Resume { token: b.get(4..20)?.try_into().ok()? },
        _ => return None,
    })
}

/// Vídeo que um host de verdade manda (10 a 240 FPS, tamanho de uma tela). O resto derrubaria o
/// decodificador de quem assiste: divisão por zero, textura impossível.
pub fn sane_video(w: u32, h: u32, fps: u32) -> bool {
    fps > 0 && fps <= 1000 && (1..=16384).contains(&w) && (1..=16384).contains(&h)
}

/// Agora em 100 ns, na mesma régua do relógio da captura.
pub fn now() -> i64 {
    use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    unsafe {
        let (mut c, mut f) = (0i64, 0i64);
        let _ = QueryPerformanceCounter(&mut c);
        let _ = QueryPerformanceFrequency(&mut f);
        (c as i128 * 10_000_000 / f.max(1) as i128) as i64
    }
}

/// Hz da tela de um monitor.
pub fn monitor_hz(mon: windows::Win32::Graphics::Gdi::HMONITOR) -> u32 {
    use windows::Win32::Graphics::Gdi::*;
    unsafe {
        let mut ex = MONITORINFOEXW::default();
        ex.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        let _ = GetMonitorInfoW(mon, &mut ex as *mut _ as *mut MONITORINFO);
        let mut dm = DEVMODEW { dmSize: std::mem::size_of::<DEVMODEW>() as u16, ..Default::default() };
        if EnumDisplaySettingsW(windows::core::PCWSTR(ex.szDevice.as_ptr()), ENUM_CURRENT_SETTINGS, &mut dm).as_bool() && dm.dmDisplayFrequency > 1 {
            dm.dmDisplayFrequency
        } else {
            60
        }
    }
}

/// Trata os argumentos da transmissão. Devolve verdadeiro quando um deles rodou.
pub fn run_args() -> bool {
    for a in std::env::args() {
        // Teste: desenha o menu da conexão em `pasta\menu_*.png`, sem conectar.
        #[cfg(debug_assertions)]
        if let Some(dir) = a.strip_prefix("--test-stream-menu=") {
            hud::test_menu(dir);
            return true;
        }
        // Rede local sem pareamento nem criptografia: quem mandar um pacote entra. Só para medir,
        // na versão de desenvolvimento; a página usa sempre o canal pareado.
        #[cfg(debug_assertions)]
        for (name, control) in [("--stream-host", false), ("--stream-control", true)] {
            if a == name || a.strip_prefix(name).is_some_and(|r| r.starts_with('=')) {
                let port = a.strip_prefix(name).and_then(|r| r.strip_prefix('=')).and_then(|p| p.parse().ok()).unwrap_or(PORT);
                host::run(port, control);
                return true;
            }
        }
        if let Some(v) = a.strip_prefix("--stream-view=") {
            view::run(v);
            return true;
        }
        if let Some(v) = a.strip_prefix("--test-dda=") {
            screen::bench(v);
            return true;
        }
        if let Some(v) = a.strip_prefix("--test-wave=") {
            wave::bench(v);
            return true;
        }
        // Teste: a pergunta de quem entra, como o host faz (`Nome` ou `Nome|código`), sem rede.
        #[cfg(all(debug_assertions, feature = "stream"))]
        if let Some(v) = a.strip_prefix("--test-share-ask=") {
            net::test_ask(v);
            return true;
        }
        #[cfg(feature = "stream")]
        {
            // Sem valor: quem parear agora só vê. `--stream-net=jogar`, `=total` e outros dão mais.
            if a == "--stream-net" || a.starts_with("--stream-net=") {
                let v = a.strip_prefix("--stream-net=").unwrap_or("ver");
                match parse_perms(v) {
                    Some(p) => net::host(p),
                    None => eprintln!("permissão desconhecida: «{v}» (use total, jogar, teclado-mouse, ver, video, ou uma lista de som, controle, teclado, mouse)"),
                }
                return true;
            }
            // A página: compartilha sem convite; os convites vêm de --stream-invite.
            if a == "--stream-share" {
                net::host_quiet();
                return true;
            }
            if let Some(v) = a.strip_prefix("--stream-allow=") {
                net::allow(v);
                return true;
            }
            if let Some(v) = a.strip_prefix("--test-pads=") {
                pads::bench(v);
                return true;
            }
            if service::run_args(&a) {
                return true;
            }
            if let Some(v) = a.strip_prefix("--stream-pair=") {
                net::pair(v);
                return true;
            }
            if let Some(v) = a.strip_prefix("--stream-join=") {
                net::join_invite(v);
                return true;
            }
            if let Some(v) = a.strip_prefix("--stream-connect=") {
                net::connect(v);
                return true;
            }
            if let Some(v) = a.strip_prefix("--stream-sound=") {
                ear::listen(v);
                return true;
            }
            if let Some(v) = a.strip_prefix("--stream-mouse=") {
                kvm::control(v);
                return true;
            }
            if a == "--stream-devices" {
                net::devices();
                return true;
            }
            if let Some(v) = a.strip_prefix("--stream-forget=") {
                net::forget(v);
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round(m: Msg) {
        let mut b = Vec::new();
        write(&mut b, &m);
        assert_eq!(read(&b), Some(m));
    }

    #[test]
    fn packets_round_trip() {
        round(Msg::Video { key: true, more: true, idx: 3, count: 9, frame: 77, pts: -5, data: &[1, 2, 3] });
        round(Msg::Info { codec: VideoCodec::Std(Codec::Av1), w: 1920, h: 1080, fps: 60, perms: SOUND | PAD, recover: true, hdr10: true, yuv444: false, priority: 2, deep: false });
        round(Msg::Info { codec: VideoCodec::Wave, w: 1920, h: 1080, fps: 60, perms: 0, recover: true, hdr10: false, yuv444: false, priority: 1, deep: true });
        // Host de versão anterior: sem o byte da prioridade, que vira "sem informação".
        let mut old = Vec::new();
        write(&mut old, &Msg::Info { codec: VideoCodec::Std(Codec::Hevc), w: 1280, h: 720, fps: 30, perms: 0, recover: false, hdr10: false, yuv444: true, priority: 0, deep: false });
        old.pop();
        // Host da 1.9: sem o byte dos 10 bits, o vídeo é de 8.
        assert!(matches!(read(&old), Some(Msg::Info { priority: 0, deep: false, yuv444: true, .. })));
        old.pop();
        assert!(matches!(read(&old), Some(Msg::Info { priority: 255, yuv444: true, fps: 30, .. })));
        round(Msg::Pad { pad: 4, seq: 65535, on: true, state: PadState { buttons: 0xF00F, lt: 255, rt: 1, lx: -32768, ly: 32767, rx: -1, ry: 0 } });
        round(Msg::Pad { pad: 0, seq: 0, on: false, state: PadState::default() });
        round(Msg::Rumble { pad: 2, low: 200, high: 7 });
        round(Msg::PadInfo { pad: 1, player: 3, slot: 2, why: PAD_OK });
        round(Msg::Sas);
        round(Msg::Clip { id: 300, part: 1, parts: 3, data: b"texto" });
        round(Msg::Rate(rate::Report { delay_ms: 31, loss_pm: 1000, kbps: 150_000 }));
        round(Msg::Mic(&[1, 2, 3, 4]));
        round(Msg::Cursor { shape: 9, visible: true, std: 0, part: 1, parts: 2, data: &[7, 8] });
        round(Msg::Cursor { shape: 9, visible: true, std: 3, part: 0, parts: 1, data: &[7] });
        round(Msg::Cursor { shape: 0, visible: false, std: 0, part: 0, parts: 0, data: &[] });
        round(Msg::Mouse { relative: true });
        round(Msg::Mouse { relative: false });
        round(Msg::OpusMulti { seq: 11, pts: 4200, channels: 6, data: &[1, 2, 3, 4] });
        round(Msg::Resume { token: [7; 16] });
        round(Msg::Nack { frame: 77 });
        round(Msg::Hello { w: 3840, h: 2160, hz: 119, codecs: 7, pid: 4321, flags: SEES_HDR | DECODES_444 });
        round(Msg::Hello { w: 1920, h: 1080, hz: 60, codecs: 7, pid: 1, flags: CONSTANT | ASKS_10 | LOCAL_CURSOR | RELATIVE_MOUSE });
        // Sem bit do segundo byte, o Hello sai do tamanho antigo (a versão anterior lê igual).
        let mut plain = Vec::new();
        write(&mut plain, &Msg::Hello { w: 1, h: 1, hz: 60, codecs: 7, pid: 1, flags: CONSTANT });
        assert_eq!(plain.len(), 22);
        round(Msg::Audio { seq: 9, pts: 10, data: &[0, 1, 2, 3] });
        round(Msg::KeyReq);
        round(Msg::Ping { t: 123, gpu: false });
        round(Msg::Ping { t: 123, gpu: true });
        round(Msg::Pong { t: 1, host: 2, gpu: None });
        round(Msg::Pong { t: 1, host: 2, gpu: Some(GpuUse { total: 90, d3: 5, encode: 30, decode: 0, copy: 2 }) });
        // Host antigo: Pong sem a GPU; quem assiste antigo lê só os dois relógios.
        let mut old = Vec::new();
        write(&mut old, &Msg::Pong { t: 1, host: 2, gpu: Some(GpuUse::default()) });
        assert!(matches!(read(&old[..20]), Some(Msg::Pong { t: 1, host: 2, gpu: None })));
        round(Msg::Bye);
        round(Msg::Fec { frame: 4, pts: -9, key: true, count: 30, idx: 2, rec: 6, data: &[5, 6] });
        round(Msg::Loss { permille: 123 });
        round(Msg::Opus { seq: 7, pts: -3, data: &[9, 8, 7] });
        round(Msg::ClipOffer { id: 3, size: 70_000 });
        round(Msg::ClipWant { id: 3, start: 64, count: 256 });
        round(Msg::ClipData { id: 3, idx: 69, data: &[1, 2, 3] });
        // O cabeçalho da paridade tem o tamanho do vídeo: o pedaço refeito cabe onde cabia o original.
        let mut b = Vec::new();
        write(&mut b, &Msg::Fec { frame: 0, pts: 0, key: false, count: 1, idx: 0, rec: 1, data: &[] });
        assert_eq!(b.len(), VIDEO_HEAD);
    }

    #[test]
    fn input_round_trip() {
        let evs = [
            Input::Move { x: 65535, y: 12 },
            Input::Button { button: 4, down: true },
            Input::Wheel { delta: -120, horizontal: true },
            Input::Key { scan: 0x1D, extended: true, down: false },
            Input::Away,
            Input::Locks { caps: false, num: true },
            Input::Mask,
            Input::Rel { dx: -5, dy: 300 },
        ];
        let mut b = Vec::new();
        write_input(&mut b, 41, &evs);
        let Some(Msg::Input { first, events }) = read(&b) else { panic!() };
        assert_eq!(first, 41);
        let back: Vec<Input> = events.chunks(INPUT_SIZE).filter_map(Input::get).collect();
        assert_eq!(back, evs);
    }

    #[test]
    fn perms_presets_and_lists() {
        assert_eq!(parse_perms("total"), Some(TOTAL));
        assert_eq!(parse_perms("controlar"), Some(TOTAL));
        assert_eq!(parse_perms("Ver"), Some(SOUND));
        assert_eq!(parse_perms("jogar"), Some(SOUND | PAD));
        assert_eq!(parse_perms("controle"), Some(PAD));
        assert_eq!(parse_perms("som,controle,teclado,mouse"), Some(SOUND | PAD | KEYBOARD | MOUSE));
        assert_eq!(parse_perms("teclado mouse"), Some(KEYBOARD | MOUSE));
        assert_eq!(parse_perms("video"), Some(0));
        assert_eq!(parse_perms("voar"), None);
        assert_eq!(parse_perms(""), None);
        // Ida e volta pelo arquivo.
        assert_eq!(parse_perms("teclado,mouse,sistema"), Some(KEYBOARD | MOUSE | SYSTEM));
        assert_eq!(parse_perms("copiar"), Some(COPY));
        assert_eq!(parse_perms("arquivos"), Some(FILES));
        assert_eq!(TOTAL & FILES, FILES);
        for p in [0, SOUND, PAD, SOUND | PAD, PAD | MOUSE, KEYBOARD | MOUSE, SOUND | PAD | KEYBOARD | MOUSE, SYSTEM | MOUSE, SOUND | FILES, TOTAL] {
            assert_eq!(parse_perms(&perms_key(p)), Some(p), "{p}");
        }
        assert_eq!(perms_text(SOUND | PAD), "Ver e usar controle");
        assert_eq!(perms_text(PAD | MOUSE), "ver, controle de jogo, mouse");
    }

    #[test]
    fn rejects_foreign_packets() {
        assert_eq!(read(b"XX\x01\x01"), None);
        assert_eq!(read(b"PR\x01\x02"), None);
        assert_eq!(read(b"PR\x02\x01\x09"), None);
        assert_eq!(read(b"PR"), None);
        assert!(sane_video(3840, 2160, 120));
        assert!(!sane_video(1920, 1080, 0));
        assert!(!sane_video(0, 1080, 60));
        assert!(!sane_video(1920, 100_000, 60));
    }

    #[test]
    fn cut_and_random_packets_never_panic() {
        // Os pacotes vêm do outro PC: cortados em qualquer ponto ou com lixo, só None ou um Msg.
        let msgs = [
            Msg::Video { key: true, more: false, idx: 3, count: 9, frame: 77, pts: -5, data: &[1, 2, 3] },
            Msg::Info { codec: VideoCodec::Wave, w: 1920, h: 1080, fps: 60, perms: 0, recover: true, hdr10: false, yuv444: false, priority: 1, deep: true },
            Msg::Hello { w: 3840, h: 2160, hz: 119, codecs: 7, pid: 4321, flags: SEES_HDR | DECODES_444 },
            Msg::Pong { t: 1, host: 2, gpu: Some(GpuUse::default()) },
            Msg::Input { first: 5, events: &[0; INPUT_SIZE * 2] },
            Msg::Pad { pad: 4, seq: 65535, on: true, state: PadState::default() },
            Msg::Fec { frame: 4, pts: -9, key: true, count: 30, idx: 2, rec: 6, data: &[5, 6] },
            Msg::ClipWant { id: 3, start: 64, count: 256 },
            Msg::ClipData { id: 3, idx: 69, data: &[1, 2, 3] },
            Msg::Rate(rate::Report { delay_ms: 31, loss_pm: 1000, kbps: 150_000 }),
        ];
        for m in &msgs {
            let mut b = Vec::new();
            write(&mut b, m);
            for n in 0..b.len() {
                let _ = read(&b[..n]);
            }
        }
        let mut x = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        for _ in 0..20_000 {
            let len = (next() % 48) as usize;
            let mut b: Vec<u8> = (0..len).map(|_| next() as u8).collect();
            if len >= 4 {
                b[..2].copy_from_slice(&MAGIC);
                b[2] = (next() % 30) as u8;
                b[3] = VERSION;
            }
            if let Some(m) = read(&b) {
                write(&mut Vec::new(), &m);
            }
        }
    }

    #[test]
    fn video_header_size() {
        let mut b = Vec::new();
        write(&mut b, &Msg::Video { key: false, more: false, idx: 0, count: 1, frame: 0, pts: 0, data: &[] });
        assert_eq!(b.len(), VIDEO_HEAD);
    }
}

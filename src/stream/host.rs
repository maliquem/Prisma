//! Quem compartilha: captura a tela principal e o som, codifica e manda para quem assiste.
//! Várias pessoas podem assistir juntas (co-op): cada uma com as permissões do aparelho dela,
//! o mouse e o teclado aplicados aqui e os controles dela virando controles virtuais.

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::*;
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::*;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Media::Audio::eRender;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::Media::timeBeginPeriod;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::*;
use windows::Win32::System::WinRT::Direct3D11::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use super::pads::{Bridge, VirtualPad};
use super::*;
use crate::capture::live_enc::{LiveEncoder, RoiFocus, VideoFmt};
use crate::capture::engine::{bgra_texture, bitrate, even, ConvOut, Prep};
use crate::capture::hdr::{Downscale, ToneMap};
use crate::capture::mux::{Codec, Pkt};
use crate::capture::sound;
use crate::capture::{monitor_color, monitor_item, D3d};

/// Sem notícia de quem assiste por este tempo, ela sai da sessão.
const SILENCE: Duration = Duration::from_secs(5);
/// Controle sem notícia por este tempo fica parado (solto), sem sair.
const PAD_STALE: Duration = Duration::from_secs(1);
/// Vagas do XInput: quatro controles no Windows, contando os de verdade do host.
const MAX_PADS: usize = 4;

#[derive(Clone, Copy)]
pub(super) struct Hello {
    w: u32,
    h: u32,
    hz: u32,
    codecs: u8,
    pub(super) pid: u32,
    pub(super) flags: u16,
}

impl Hello {
    pub(super) fn from_msg(m: &Msg) -> Option<Self> {
        match *m {
            Msg::Hello { w, h, hz, codecs, pid, flags } => Some(Hello { w, h, hz, codecs, pid, flags }),
            _ => None,
        }
    }
}

/// Quem chegou e vai entrar na sessão.
pub(super) struct Joiner {
    pub link: Arc<dyn Link>,
    pub hello: Hello,
    pub perms: u8,
    pub name: String,
    /// Id do aparelho pareado (vazio pelo UDP direto, que não tem pareamento).
    pub id: String,
}

/// Um controle de quem assiste, ligado aqui.
struct Slot {
    dev: Box<dyn VirtualPad>,
    seq: u16,
    heard: Instant,
    /// Parado por falta de notícia.
    idle: bool,
    rumble: (u8, u8),
    rumble_sent: Instant,
}

impl Slot {
    fn player(&self, fallback: usize) -> u8 {
        self.dev.slot().map_or(fallback as u8 + 1, |s| s + 1)
    }
}

/// Uma pessoa assistindo.
struct Guest {
    link: Arc<dyn Link>,
    hello: Hello,
    perms: u8,
    name: String,
    id: String,
    input: Option<Injector>,
    pads: [Option<Slot>; PADS],
    /// Último motivo de recusa avisado para cada controle, para não repetir a cada pacote.
    refused: [u8; PADS],
    heard: Instant,
    gone: bool,
    clip_in: super::clip::Pieces,
    /// Imagem ou arquivos com esta pessoa.
    rich: super::clip::Rich,
    /// Perda de pacotes de vídeo que ela mediu no último segundo, em milésimos (`Msg::Loss`; zero
    /// enquanto não chega nenhuma, e sempre com versões que não medem).
    loss: u16,
    /// Desconexão explícita (`Msg::Bye` ou comando da página) vs queda abrupta de transporte.
    explicit_bye: bool,
    /// Identificador monotônico estável usado pelo planejador Dual-Tier (imune a remoção de outros convidados).
    tier_id: u32,
}

static NEXT_TIER_ID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

impl Guest {
    fn new(j: Joiner) -> Self {
        let tier_id = NEXT_TIER_ID.fetch_add(1, Ordering::Relaxed);
        Guest { link: j.link, hello: j.hello, perms: j.perms, name: j.name, id: j.id, input: None, pads: Default::default(), refused: [PAD_OK; PADS], heard: Instant::now(), gone: false, clip_in: Default::default(), rich: Default::default(), loss: 0, explicit_bye: false, tier_id }
    }

    fn send(&self, m: &Msg, out: &mut Vec<u8>) {
        write(out, m);
        self.link.send(out);
    }

    /// Recebe a paridade do FEC: pediu, e não está no mesmo PC (sem rede para perder pacote).
    fn wants_fec(&self) -> bool {
        self.hello.flags & FEC_OK != 0 && !self.link.same_pc()
    }

    /// Como a página Compartilhar tela acha esta pessoa: o id do aparelho, ou o endereço pelo UDP.
    fn key(&self) -> &str {
        if self.id.is_empty() {
            &self.name
        } else {
            &self.id
        }
    }
}

/// Quem está na sala e a ponte dos controles. Vive entre uma sessão e outra, para os controles não
/// caírem quando o vídeo recomeça.
struct Room {
    guests: Vec<Guest>,
    bridge: Option<Bridge>,
    /// Por que a ponte não abriu, e quando tentar de novo.
    bridge_err: Option<(String, Instant)>,
    /// O jogo em primeiro plano tem anti-cheat: os controles virtuais saem.
    anti_cheat: bool,
    checked: Instant,
    /// Modo "Só quando houver um jogo": fora de jogo os controles virtuais ficam desconectados.
    no_game: bool,
    game_checked: Instant,
    /// A área de transferência do host, aberta quando entra alguém com a permissão `COPY`.
    clip: Option<super::clip::Clip>,
    clip_id: u16,
    /// Número do próximo quadro de vídeo, contínuo entre as sessões da sala.
    frame_id: u32,
    /// GPU em desempenho máximo: travada do primeiro que chega até o último sair.
    gpu: GpuMax,
    /// O PyroWave não abriu nesta sala: fica o automático até ela acabar (senão recomeçaria sem fim).
    wave_failed: bool,
    /// Controles virtuais mantidos por até 8 s durante reconexão rápida de sessão (não desplugam ViGEm).
    suspended: HashMap<String, ([Option<Slot>; PADS], Instant)>,
}

impl Room {
    fn pads(&self) -> usize {
        let live: usize = self.guests.iter().map(|g| g.pads.iter().flatten().count()).sum();
        let susp: usize = self.suspended.values().map(|(p, _)| p.iter().flatten().count()).sum();
        live + susp
    }

    /// Vagas do XInput dos controles virtuais daqui (ativos e suspensos na janela de reconexão).
    fn virtual_slots(&self) -> u8 {
        self.guests
            .iter()
            .flat_map(|g| g.pads.iter().flatten())
            .chain(self.suspended.values().flat_map(|(p, _)| p.iter().flatten()))
            .filter_map(|s| s.dev.slot())
            .fold(0, |m, s| m | 1 << s)
    }

    fn bridge(&mut self) -> std::result::Result<&Bridge, String> {
        if self.bridge.is_none() {
            if let Some((e, t)) = &self.bridge_err {
                if t.elapsed() < Duration::from_secs(10) {
                    return Err(e.clone());
                }
            }
            match Bridge::open() {
                Ok(b) => {
                    eprintln!("controles: ponte {} aberta", b.name);
                    self.bridge = Some(b);
                    self.bridge_err = None;
                }
                Err(e) => {
                    eprintln!("controles: {e}");
                    self.bridge_err = Some((e.clone(), Instant::now()));
                    return Err(e);
                }
            }
        }
        Ok(self.bridge.as_ref().unwrap())
    }
}

pub(super) enum End {
    /// Todo mundo saiu.
    Gone,
    /// Recomeça com quem está na sala (alguém reabriu, ou chegou alguém que pede outro vídeo).
    Again,
    /// Outro chegou pelo UDP (só na rede local, uma pessoa por vez).
    Stranger(Hello, SocketAddr),
}

/// Prepara o Windows e o Direct3D para compartilhar.
pub(super) fn prepare() -> Option<D3d> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let _ = MFStartup(MF_VERSION, MFSTARTUP_LITE);
        let _ = timeBeginPeriod(1);
    }
    match device(None) {
        Ok(d) => Some(d),
        Err(e) => {
            eprintln!("sem Direct3D: {e:?}");
            None
        }
    }
}

/// Direct3D para compartilhar, numa placa escolhida ou na padrão.
fn device(adapter: Option<&windows::Win32::Graphics::Dxgi::IDXGIAdapter1>) -> Result<D3d> {
    let d = crate::capture::d3d_on(adapter)?;
    unsafe {
        if let Ok(mt) = d.ctx.cast::<ID3D11Multithread>() {
            let _ = mt.SetMultithreadProtected(true);
        }
    }
    Ok(d)
}

/// Quantas pessoas assistem juntas: a opção da página (padrão 3), ou `PRISMA_GUESTS` por cima.
fn max_guests() -> usize {
    std::env::var("PRISMA_GUESTS").ok().and_then(|v| v.parse().ok()).unwrap_or_else(|| Opts::load().guests).clamp(1, 8)
}

/// HDR opção B: com a opção ligada, o HDR do Windows desliga enquanto alguém sem tela HDR assiste,
/// e volta quando a sala esvazia ou todo mundo passa a ver HDR. A marca no disco também trava o HDR
/// automático do Medidor mesmo se o desktop já estava em SDR (`- - - pid` não religa HDR em queda).
// shortcut: `hdr::hdr_output()` escolhe a primeira saída HDR ativa, mesmo se outra tela for transmitida.
#[derive(Default)]
struct HdrOff {
    restore: Option<(windows::Win32::Foundation::LUID, u32)>,
    marked: bool,
}

fn hdr_mark() -> std::path::PathBuf {
    super::dir().join("hdr_desligado.txt")
}

fn hdr_off_want(env_override: Option<&str>, opt_off: bool, sdr_guest: bool) -> bool {
    let off = env_override.map(|v| v == "desligar").unwrap_or(opt_off);
    off && sdr_guest
}

impl HdrOff {
    fn sync(&mut self, guests: &[Guest], opt_off: bool) {
        self.sync_flags(guests.iter().any(|g| g.hello.flags & SEES_HDR == 0), opt_off);
    }

    fn sync_flags(&mut self, sdr_guest: bool, opt_off: bool) {
        let env = std::env::var("PRISMA_HDR").ok();
        if hdr_off_want(env.as_deref(), opt_off, sdr_guest) == self.marked {
            return;
        }
        if !self.marked {
            if std::fs::create_dir_all(super::dir()).is_err() {
                eprintln!("HDR: não deu para gravar a marca de volta; o HDR fica ligado");
                return;
            }
            let pid = std::process::id();
            if let Some((adapter, output, true)) = crate::sys::hdr::hdr_output() {
                let mark = format!("{} {} {} {pid}\n", adapter.LowPart, adapter.HighPart, output);
                if std::fs::write(hdr_mark(), mark).is_err() {
                    eprintln!("HDR: não deu para gravar a marca de volta; o HDR fica ligado");
                    return;
                }
                if crate::sys::hdr::set_hdr(adapter, output, false) {
                    eprintln!("HDR do Windows desligado enquanto alguém assiste");
                    self.restore = Some((adapter, output));
                    self.marked = true;
                } else {
                    let _ = std::fs::remove_file(hdr_mark());
                    eprintln!("HDR: o Windows não desligou; seguindo com a conversão");
                }
            } else if std::fs::write(hdr_mark(), format!("- - - {pid}\n")).is_ok() {
                self.restore = None;
                self.marked = true;
            }
        } else {
            self.release();
        }
    }

    fn release(&mut self) {
        if let Some((adapter, output)) = self.restore.take() {
            if crate::sys::hdr::set_hdr(adapter, output, true) {
                eprintln!("HDR do Windows ligado de novo");
            }
        }
        if self.marked {
            let _ = std::fs::remove_file(hdr_mark());
            self.marked = false;
        }
    }
}

impl Drop for HdrOff {
    fn drop(&mut self) {
        self.release();
    }
}

/// Opção GPU em desempenho máximo: enquanto alguém assiste, a NVML trava o clock da GPU e o da
/// memória da placa NVIDIA no máximo, em MHz (como `nvidia-smi -lgc 3105,3105 -lmc 10501,10501`;
/// o `-lgc tdp,unlimited` de antes a NVML aceitava e a placa ignorava, parada em P5/P8). Vale na
/// hora, sem reabrir nada; precisa do serviço ou do Prisma como administrador. A marca guarda o processo,
/// para destravar mesmo se o Prisma cair (veja [`restore_hdr`]).
// shortcut: só a placa 0 da NVML, e um travamento feito antes por fora é desfeito no fim; ler o de antes se alguém usar os dois.
struct GpuMax(bool);

fn gpu_lock_mark() -> std::path::PathBuf {
    super::dir().join("gpu_travada.txt")
}

/// O que dizer quando a NVML recusa (códigos de `nvmlReturn_t`; -1: sem NVML).
fn gpu_lock_note(code: i32) -> String {
    let why = match code {
        -1 => "sem NVML: sem placa ou driver NVIDIA",
        2 => "INVALID_ARGUMENT: a placa não aceita esse clock",
        3 => "NOT_SUPPORTED: esta placa ou este driver não deixa travar o clock",
        4 => "NO_PERMISSION: precisa do serviço do Prisma ou do Prisma como administrador",
        _ => "erro da NVML",
    };
    format!("código {code}, {why}")
}

/// Destrava o clock da placa 0. Devolve o código da NVML (0: certo; -1: sem NVML).
fn gpu_unlock() -> i32 {
    crate::sys::nvml::Nvml::load().map_or(-1, |nv| nv.reset_locked_clocks())
}

/// Extrai o PID gravado na marca `hdr_desligado.txt` (`low high output pid`).
fn parse_hdr_mark_pid(s: &str) -> Option<u32> {
    s.split_whitespace().nth(3)?.parse().ok()
}

/// Se a marca `hdr_desligado.txt` em algum dos caminhos pertence a um processo ainda ativo.
fn hdr_mark_held(paths: &[std::path::PathBuf], alive: impl Fn(u32) -> bool) -> bool {
    paths.iter().any(|path| std::fs::read_to_string(path).ok().and_then(|s| parse_hdr_mark_pid(&s)).is_some_and(&alive))
}

/// Há uma sessão de compartilhamento ativa segurando o HDR do Windows desligado (`hdr_desligado.txt`)?
pub fn hdr_suppressed() -> bool {
    hdr_mark_held(&[super::user_dir().join("hdr_desligado.txt"), super::service_dir().join("hdr_desligado.txt")], |pid| held_by_prisma(pid, true))
}

/// A marca pertence a um processo do Prisma ainda ativo; `allow_self` inclui este próprio processo.
/// Um número de processo reaproveitado por outro programa não segura a marca.
fn held_by_prisma(pid: u32, allow_self: bool) -> bool {
    use crate::sys::procs::{exe_name, image_path, is_alive};
    let me = std::env::current_exe().ok().and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or_default();
    (allow_self || pid != std::process::id()) && is_alive(pid) && image_path(pid).is_none_or(|path| exe_name(&path).eq_ignore_ascii_case(&me))
}

/// A marca é de outro Prisma que ainda está compartilhando (o serviço, com o Prisma aberto ao lado)?
fn held_by_other(pid: Option<u32>) -> bool {
    pid.is_some_and(|p| held_by_prisma(p, false))
}

/// Marca da 1.9.3, que punha o perfil do .exe em "Preferir desempenho máximo" no DRS: o .exe, o
/// valor de antes (`-`: nada gravado) e o processo, um por linha. Só para devolver depois de uma queda.
fn gpu_mark_parse(s: &str) -> Option<(String, Option<u32>, Option<u32>)> {
    let mut l = s.lines().map(str::trim);
    let exe = l.next().filter(|e| !e.is_empty())?;
    let old = match l.next()? {
        "-" => None,
        v => Some(v.parse().ok()?),
    };
    Some((exe.to_string(), old, l.next().and_then(|p| p.parse().ok())))
}

/// Devolve o perfil do .exe ao valor de antes. Sem valor de antes, tira também o perfil vazio que o Prisma criou.
fn gpu_back(exe: &str, old: Option<u32>) -> bool {
    let ok = crate::sys::drs::apply(exe, &[(crate::sys::drs::PREFERRED_PSTATE, old)]);
    if ok && old.is_none() {
        crate::sys::drs::forget(exe);
    }
    ok
}

impl GpuMax {
    fn new() -> Self {
        let mut g = GpuMax(false);
        g.follow(room_opts().gpu_max);
        g
    }

    /// Trava ou destrava conforme a opção; a página muda a opção no meio da sala e vale na hora.
    fn follow(&mut self, on: bool) {
        if on && !self.0 {
            self.0 = gpu_lock();
        } else if !on && self.0 {
            self.0 = !gpu_release();
        }
    }
}

fn gpu_lock() -> bool {
    let Some(nv) = crate::sys::nvml::Nvml::load() else {
        eprintln!("GPU em desempenho máximo: a opção não faz nada aqui ({})", gpu_lock_note(-1));
        return false;
    };
    if std::fs::create_dir_all(super::dir()).and_then(|_| std::fs::write(gpu_lock_mark(), format!("{}\n", std::process::id()))).is_err() {
        eprintln!("GPU em desempenho máximo: não deu para gravar a marca de volta; o clock fica livre");
        return false;
    }
    let (gpu, mem) = nv.max_clocks();
    match nv.lock_max_clocks(gpu, mem) {
        (0, m) => {
            let mem_note = if m == 0 { format!("memória em {mem} MHz") } else { format!("memória livre: {}", gpu_lock_note(m)) };
            eprintln!("GPU em desempenho máximo: clock da {} travado em {gpu} MHz, {mem_note}, enquanto alguém assiste", nv.name);
            drop(nv);
            // A NVML já disse "certo" e a placa não subiu: confere de verdade depois de uns segundos.
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(4));
                let mine = std::fs::read_to_string(gpu_lock_mark()).is_ok_and(|t| t.trim() == std::process::id().to_string());
                let Some(nv) = crate::sys::nvml::Nvml::load().filter(|_| mine) else { return };
                let r = nv.read();
                if gpu_low(r.mhz, gpu) {
                    eprintln!("GPU em desempenho máximo: a placa aceitou a trava, mas o clock está em {} MHz de {gpu} (memória {} MHz)", r.mhz, r.mem_mhz);
                    super::notice("GPU em desempenho máximo: a placa aceitou, mas o clock ficou em {} MHz", &r.mhz.to_string());
                }
            });
            true
        }
        (code, _) => {
            let _ = std::fs::remove_file(gpu_lock_mark());
            eprintln!("GPU em desempenho máximo: a placa recusou travar o clock ({}); o clock fica livre", gpu_lock_note(code));
            if code == 4 {
                super::notice("GPU em desempenho máximo não ligou: precisa do serviço do Prisma ou do Prisma como administrador", "");
            } else {
                super::notice("GPU em desempenho máximo não ligou: a placa ou o driver recusou travar o clock (código {})", &code.to_string());
            }
            false
        }
    }
}

/// O clock lido ficou bem abaixo do travado (a placa não cumpriu a trava)?
fn gpu_low(now: u32, target: u32) -> bool {
    target > 0 && now < target / 2
}

/// Destrava e apaga a marca. Sem conseguir, a marca fica para a próxima abertura.
fn gpu_release() -> bool {
    match gpu_unlock() {
        0 => {
            eprintln!("GPU em desempenho máximo: clock destravado");
            let _ = std::fs::remove_file(gpu_lock_mark());
            true
        }
        code => {
            eprintln!("GPU em desempenho máximo: o clock não destravou ({}); tenta de novo na próxima abertura", gpu_lock_note(code));
            false
        }
    }
}

impl Drop for GpuMax {
    fn drop(&mut self) {
        if self.0 {
            gpu_release();
        }
    }
}

/// Quem está conectado agora, para a página Compartilhar tela (vazio: ninguém). Uma pessoa por
/// linha: chave (id do aparelho), permissões, caminho e nome, separados por tabulação.
pub fn room_path() -> std::path::PathBuf {
    super::dir().join("sala.txt")
}

/// Uma pessoa da sala, lida pela página.
#[derive(Clone, PartialEq, Debug)]
pub struct Present {
    pub key: String,
    pub perms: u8,
    pub route: String,
    pub name: String,
}

pub fn room() -> Vec<Present> {
    if let Some(s) = super::ipc::global().and_then(|shm| shm.read_room()) {
        if !s.is_empty() || !super::service_dir().join("servico.tsv").exists() {
            return parse_room(&s);
        }
    }
    parse_room(&std::fs::read_to_string(room_path()).unwrap_or_default())
}

fn parse_room(s: &str) -> Vec<Present> {
    s.lines()
        .filter(|l| !l.is_empty())
        .map(|l| {
            let f: Vec<&str> = l.splitn(4, '\t').collect();
            match f[..] {
                [key, perms, route, name] => Present { key: key.into(), perms: perms.parse().unwrap_or(0), route: route.into(), name: name.into() },
                // Formato antigo: só o nome.
                _ => Present { key: l.into(), perms: 0, route: String::new(), name: l.into() },
            }
        })
        .collect()
}

/// Pedidos da página para a sala aberta: `desconectar <chave>` e `acesso <chave> <permissões>`.
pub fn commands_path() -> std::path::PathBuf {
    super::dir().join("comandos.txt")
}

/// A página pede: empurra no anel lock-free de memória compartilhada (wakeup instantâneo) e
/// grava no arquivo somente quando o serviço cross-session está ativo ou sem SHM.
#[cfg_attr(not(feature = "stream"), allow(dead_code))]
pub fn ask_room(line: &str) -> std::io::Result<()> {
    use std::io::Write;
    let pushed = super::ipc::global().is_some_and(|s| s.push_command(line));
    if pushed && !super::service_dir().join("servico.tsv").exists() {
        return Ok(());
    }
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(commands_path())?;
    writeln!(f, "{line}")
}

/// Lê comandos do anel de memória compartilhada (zero disco) e do arquivo legado se presente.
fn take_commands() -> Vec<(String, String, Option<u8>)> {
    let mut out = Vec::new();
    let parse_line = |l: &str| {
        let mut w = l.split_whitespace();
        let (cmd, key) = (w.next()?, w.next()?);
        Some((cmd.to_string(), key.to_string(), w.next().and_then(|p| p.parse().ok())))
    };
    if let Some(shm) = super::ipc::global() {
        for l in shm.pop_commands() {
            if let Some(parsed) = parse_line(&l) {
                out.push(parsed);
            }
        }
    }
    let path = commands_path();
    if path.exists() {
        let read = path.with_extension("lendo");
        if std::fs::rename(&path, &read).is_ok() {
            let s = std::fs::read_to_string(&read).unwrap_or_default();
            let _ = std::fs::remove_file(&read);
            out.extend(s.lines().filter_map(parse_line));
        }
    }
    out
}

fn write_room(names: &str) {
    if let Some(shm) = super::ipc::global() {
        if names.is_empty() {
            shm.clear_host();
        } else {
            shm.write_room(names);
        }
    }
    let _ = std::fs::write(room_path(), names);
    if names.is_empty() {
        let _ = std::fs::write(pads_path(), "");
    }
}

/// Os controles virtuais ligados agora, para a aba Controles e bloqueio do modo Desktop:
/// pessoa, controle dela, jogador, parado, slot XInput (255 sem slot) e se tem Mouse/Teclado.
pub fn pads_path() -> std::path::PathBuf {
    super::dir().join("controles.txt")
}

fn format_pads(room: &Room) -> String {
    let mut list = String::new();
    let mut k = 0;
    for g in &room.guests {
        let kbm = ((g.perms & (MOUSE | KEYBOARD)) != 0) as u8;
        for (i, p) in g.pads.iter().enumerate() {
            if let Some(s) = p {
                let slot = s.dev.slot().unwrap_or(255);
                list += &format!("{}\t{}\t{}\t{}\t{slot}\t{kbm}\n", g.name, i + 1, s.player(k), s.idle as u8);
                k += 1;
            }
        }
    }
    list
}

fn write_pads(room: &Room) {
    let text = format_pads(room);
    if let Some(shm) = super::ipc::global() {
        shm.write_pads(&text);
    }
    let _ = std::fs::write(pads_path(), text);
    invalidate_share_pad_masks();
}

/// Linhas de `controles.txt` (aceita 4 ou 6 colunas): pessoa, número do controle, jogador, parado.
#[cfg_attr(not(feature = "stream"), allow(dead_code))]
pub fn parse_pads_lines(s: &str) -> Vec<(&str, &str, &str, &str)> {
    s.lines()
        .filter_map(|l| {
            let mut f = l.split('\t');
            Some((f.next()?, f.next()?, f.next()?, f.next()?))
        })
        .collect()
}

/// Máscaras de slots XInput (`0..4`) lidas de `controles.txt`: `(share_slots, share_no_kbm)`.
pub(crate) fn parse_pad_masks(s: &str) -> (u8, u8) {
    let (mut slots, mut no_kbm) = (0u8, 0u8);
    for line in s.lines() {
        let mut f = line.split('\t');
        let (Some(_), Some(_), Some(_), Some(_), Some(slot), Some(kbm)) = (f.next(), f.next(), f.next(), f.next(), f.next(), f.next()) else {
            continue;
        };
        let Ok(slot) = slot.trim().parse::<u8>() else { continue };
        if slot >= 4 {
            continue;
        }
        let bit = 1u8 << slot;
        slots |= bit;
        if kbm.trim() == "0" {
            no_kbm |= bit;
        }
    }
    (slots, no_kbm)
}

pub(crate) fn pad_plug_path() -> std::path::PathBuf {
    super::dir().join("plugando.txt")
}

struct PadPlugGuard(Option<std::path::PathBuf>);

impl Drop for PadPlugGuard {
    fn drop(&mut self) {
        if let Some(shm) = super::ipc::global() {
            shm.set_plugging(false);
        }
        if let Some(p) = self.0.take() {
            let _ = std::fs::remove_file(p);
            invalidate_share_pad_masks();
        }
    }
}

fn stamp_of(p: &std::path::Path) -> Option<(u64, std::time::SystemTime)> {
    let m = std::fs::metadata(p).ok()?;
    Some((m.len(), m.modified().ok()?))
}

type MaskStamp = [Option<(u64, std::time::SystemTime)>; 6];

fn mask_stamp(u: &std::path::Path, s: &std::path::Path) -> MaskStamp {
    [
        stamp_of(&u.join("sala.txt")),
        stamp_of(&u.join("controles.txt")),
        stamp_of(&u.join("plugando.txt")),
        stamp_of(&s.join("sala.txt")),
        stamp_of(&s.join("controles.txt")),
        stamp_of(&s.join("plugando.txt")),
    ]
}

pub(crate) fn read_pad_masks_in(dirs: &[&std::path::Path]) -> (u8, u8, bool) {
    let (mut slots, mut no_kbm, mut plugging) = (0u8, 0u8, false);
    for d in dirs {
        let has_room = std::fs::read_to_string(d.join("sala.txt")).is_ok_and(|s| !s.trim().is_empty());
        if !has_room {
            continue;
        }
        if std::fs::metadata(d.join("plugando.txt"))
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|e| e < Duration::from_secs(3))
        {
            plugging = true;
        }
        let Ok(text) = std::fs::read_to_string(d.join("controles.txt")) else { continue };
        let (a, b) = parse_pad_masks(&text);
        slots |= a;
        no_kbm |= b;
    }
    (slots, no_kbm, plugging)
}

static SHARE_PADS_CACHE: Mutex<Option<(Instant, MaskStamp, (u8, u8, bool))>> = Mutex::new(None);

pub fn invalidate_share_pad_masks() {
    *SHARE_PADS_CACHE.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Máscaras de slots XInput virtuais abertos pelo Compartilhar em `user_dir()` ou `service_dir()`,
/// com invalidação imediata quando `sala.txt`, `controles.txt` ou `plugando.txt` mudam:
/// `(share_slots, share_no_kbm, plugging)`.
pub fn share_pad_masks() -> (u8, u8, bool) {
    if !super::service_dir().join("servico.tsv").exists() {
        if let Some(shm) = super::ipc::global() {
            if let Some(room_txt) = shm.read_room() {
                if room_txt.trim().is_empty() {
                    return (0, 0, false);
                }
                let pads_txt = shm.read_pads().unwrap_or_default();
                let (slots, no_kbm) = parse_pad_masks(&pads_txt);
                return (slots, no_kbm, shm.is_plugging());
            }
        }
    }
    let (u, s) = (super::user_dir(), super::service_dir());
    let stamp = mask_stamp(u.as_path(), s.as_path());
    {
        let g = SHARE_PADS_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, prev, v)) = &*g {
            if *prev == stamp && at.elapsed() < Duration::from_millis(200) {
                return *v;
            }
        }
    }
    let v = read_pad_masks_in(&[u.as_path(), s.as_path()]);
    *SHARE_PADS_CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), stamp, v));
    v
}

/// Tecla de emergência do host: Ctrl+Alt+Shift+Q desconecta todo mundo na hora, fechando o
/// processo que compartilha (com o serviço, ele abre outro, sem ninguém conectado).
#[cfg_attr(not(feature = "stream"), allow(dead_code))]
pub fn emergency_key() {
    std::thread::Builder::new()
        .name("compartilhar-emergencia".into())
        .spawn(|| unsafe {
            use windows::Win32::UI::Input::KeyboardAndMouse::*;
            let (mods, vk) = Opts::load().key_panic;
            let label = crate::config::Hotkey::new(mods, vk).label();
            if RegisterHotKey(None, 1, HOT_KEY_MODIFIERS(mods) | MOD_NOREPEAT, vk).is_err() {
                eprintln!("a tecla de emergência ({label}) já está em uso por outro programa");
                return;
            }
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                if msg.message == WM_HOTKEY {
                    eprintln!("tecla de emergência: todo mundo desconectado");
                    super::notice("Tecla de emergência: todo mundo desconectado", "");
                    crate::config::log("compartilhar: tecla de emergência apertada, todo mundo desconectado");
                    write_room("");
                    restore_hdr();
                    std::process::exit(0);
                }
            }
        })
        .ok();
}

/// No início do Prisma: se uma sessão caiu com o HDR desligado, liga de volta. Pula as marcas de
/// outro processo vivo (a sessão ainda está aberta); as deste processo voltam (tecla de emergência).
pub fn restore_hdr() {
    crate::sys::vdd::restore();
    // A GPU em desempenho máximo também volta; sem conseguir (sem permissão), a marca fica para o serviço.
    for path in [super::user_dir().join("gpu_travada.txt"), super::service_dir().join("gpu_travada.txt")] {
        let Ok(s) = std::fs::read_to_string(&path) else { continue };
        if held_by_other(s.trim().parse().ok()) {
            continue;
        }
        match gpu_unlock() {
            0 => {
                crate::config::log("compartilhar: clock da GPU destravado depois de uma sessão interrompida");
                let _ = std::fs::remove_file(&path);
            }
            code => crate::config::log(&format!("compartilhar: o clock da GPU ficou travado de uma sessão interrompida e não destravou ({}); destrava com o serviço, com o Prisma como administrador ou ao reiniciar o PC", gpu_lock_note(code))),
        }
    }
    // A marca da 1.9.3 (perfil do DRS).
    for path in [super::user_dir().join("gpu_maximo.txt"), super::service_dir().join("gpu_maximo.txt")] {
        let Some((exe, old, pid)) = std::fs::read_to_string(&path).ok().and_then(|s| gpu_mark_parse(&s)) else { continue };
        if !held_by_other(pid) && gpu_back(&exe, old) {
            crate::config::log("compartilhar: GPU de volta ao gerenciamento de energia de antes, depois de uma sessão interrompida");
            let _ = std::fs::remove_file(&path);
        }
    }
    for path in [super::user_dir().join("hdr_desligado.txt"), super::service_dir().join("hdr_desligado.txt")] {
        let Ok(s) = std::fs::read_to_string(&path) else { continue };
        if held_by_other(parse_hdr_mark_pid(&s)) {
            continue;
        }
        let v: Vec<i64> = s.split_whitespace().filter_map(|x| x.parse().ok()).collect();
        if let [low, high, output, ..] = v[..] {
            let adapter = windows::Win32::Foundation::LUID { LowPart: low as u32, HighPart: high as i32 };
            if crate::sys::hdr::set_hdr(adapter, output as u32, true) {
                crate::config::log("compartilhar: HDR ligado de volta depois de uma sessão interrompida");
            }
        }
        let _ = std::fs::remove_file(&path);
    }
}

/// Uma sala, do primeiro que chega até o último sair. Quem chega pelo `joins` entra junto.
/// Devolve o endereço de alguém novo que chegou pelo UDP, se for o caso.
pub(super) fn serve(d: &D3d, first: Joiner, joins: Option<&mpsc::Receiver<Joiner>>) -> Option<(Hello, SocketAddr)> {
    *LEAD.lock().unwrap() = first.id.clone();
    let mut hdr_off = HdrOff::default();
    hdr_off.sync_flags(first.hello.flags & SEES_HDR == 0, room_opts().hdr_off);
    let h = &first.hello;
    let _virtual = crate::sys::vdd::Virtual::for_monitor(room_opts().monitor, h.w, h.h, h.hz, h.flags & SEES_HDR != 0);
    let mut room = Room { guests: vec![Guest::new(first)], bridge: None, bridge_err: None, anti_cheat: false, checked: Instant::now() - Duration::from_secs(10), no_game: false, game_checked: Instant::now() - Duration::from_secs(10), clip: None, clip_id: 0, frame_id: 0, wave_failed: false, gpu: GpuMax::new(), suspended: HashMap::new() };
    let g = &room.guests[0];
    eprintln!("chegou «{}»: tela {}x{} a {} Hz, {} ({})", g.name, g.hello.w, g.hello.h, g.hello.hz, perms_text(g.perms), g.link.route());
    loop {
        match unsafe { session(d, &mut room, joins, &mut hdr_off) } {
            Ok(End::Gone) => {
                // Reconexão rápida para sessão de 1 convidado: mantém controles virtuais ViGEm vivos
                // por até 8 s esperando o convidado voltar pelo canal `joins` antes de encerrar a sala.
                if !room.suspended.is_empty() {
                    if let Some(rx) = joins {
                        let mut reconnected = false;
                        loop {
                            room.suspended.retain(|_, (_, at)| at.elapsed() < Duration::from_secs(8));
                            let Some(rem) = room
                                .suspended
                                .values()
                                .map(|(_, at)| Duration::from_secs(8).saturating_sub(at.elapsed()))
                                .max()
                            else {
                                break;
                            };
                            if rem.is_zero() {
                                break;
                            }
                            match rx.recv_timeout(rem.min(Duration::from_millis(250))) {
                                Ok(j) => {
                                    let mut g = Guest::new(j);
                                    if let Some((saved_pads, at)) = room.suspended.remove(g.key()) {
                                        if at.elapsed() < Duration::from_secs(8) {
                                            g.pads = saved_pads;
                                            eprintln!("«{}» reconectou em {:.0} ms; controles virtuais mantidos sem desplugar", g.name, at.elapsed().as_millis());
                                        }
                                    }
                                    room.guests.push(g);
                                    reconnected = true;
                                    break;
                                }
                                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                            }
                        }
                        if reconnected {
                            continue;
                        }
                    }
                    room.suspended.clear();
                }
                write_room("");
                let _ = std::fs::write(pads_path(), "");
                let _ = std::fs::remove_file(pad_plug_path());
                invalidate_share_pad_masks();
                eprintln!("todo mundo saiu");
                return None;
            }
            Ok(End::Again) => {}
            Ok(End::Stranger(h, from)) => return Some((h, from)),
            Err(e) => {
                write_room("");
                let _ = std::fs::write(pads_path(), "");
                let _ = std::fs::remove_file(pad_plug_path());
                invalidate_share_pad_masks();
                eprintln!("a sessão parou: {e:?}");
                return None;
            }
        }
    }
}

#[cfg_attr(not(debug_assertions), allow(dead_code))]
pub fn run(port: u16, control: bool) {
    let sock = match UdpSocket::bind(("0.0.0.0", port)) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("não deu para abrir a porta {port}: {e}");
            return;
        }
    };
    let Some(d) = prepare() else { return };
    let mode = if control { "com mouse, teclado e controles de quem assiste" } else { "só para ver" };
    eprintln!("Prisma compartilhando ({mode}): esperando quem assiste na porta UDP {port}");
    let mut buf = vec![0u8; 2048];
    let mut next: Option<(Hello, SocketAddr)> = None;
    loop {
        let (hello, from) = match next.take() {
            Some(h) => h,
            None => {
                let _ = sock.set_nonblocking(false);
                let _ = sock.set_read_timeout(None);
                let Ok((n, from)) = sock.recv_from(&mut buf) else { continue };
                match read(&buf[..n]).as_ref().and_then(Hello::from_msg) {
                    Some(h) => (h, from),
                    None => continue,
                }
            }
        };
        let Ok(s) = sock.try_clone() else { continue };
        let j = Joiner { link: Arc::new(Udp::new(s, from)), hello, perms: if control { TOTAL } else { SOUND }, name: from.to_string(), id: String::new() };
        next = serve(&d, j, None);
    }
}

/// Programas de chamada: o som deles sai do que vai para quem assiste, se a opção estiver ligada.
const CALL_APPS: [&str; 10] = ["discord.exe", "ms-teams.exe", "teams.exe", "zoom.exe", "whatsapp.exe", "whatsapp.root.exe", "skype.exe", "telegram.exe", "slack.exe", "signal.exe"];

pub fn is_call_app(exe: &str) -> bool {
    CALL_APPS.iter().any(|c| c.eq_ignore_ascii_case(exe))
}

/// Processos pelo nome do exe, só os de cima da árvore (a captura por processo leva a árvore toda).
fn top_pids(names: &[&str]) -> Vec<(u32, String)> {
    use windows::Win32::System::Diagnostics::ToolHelp::*;
    let mut all: Vec<(u32, u32, String)> = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return Vec::new() };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        if Process32FirstW(snap, &mut e).is_ok() {
            loop {
                let n = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
                all.push((e.th32ProcessID, e.th32ParentProcessID, String::from_utf16_lossy(&e.szExeFile[..n]).to_lowercase()));
                if Process32NextW(snap, &mut e).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    let wanted = |s: &str| names.iter().any(|n| n.eq_ignore_ascii_case(s));
    all.iter()
        .filter(|(_, parent, name)| wanted(name) && !all.iter().any(|(p, _, pn)| p == parent && pn == name))
        .map(|(pid, _, name)| (*pid, name.clone()))
        .collect()
}

/// De onde vem o som: o PC todo, só um programa, o PC sem um programa, ou uma saída escolhida.
#[derive(Clone, PartialEq, Debug)]
enum SoundFrom {
    /// O PC todo, na saída padrão atual (id do Windows para perceber quando a saída padrão troca).
    All(String),
    Only(u32, String),
    Without(u32, String),
    /// A saída escolhida nas opções (id do Windows): o que toca nela, sem tirar programa.
    Device(String),
}

/// O aparelho que conectou primeiro: as opções próprias dele valem para a sala toda.
static LEAD: Mutex<String> = Mutex::new(String::new());

/// As opções que valem agora: as do aparelho que lidera a sala, ou as de todos.
fn room_opts() -> Opts {
    Opts::load_for(&LEAD.lock().unwrap())
}

/// O nome de um aparelho de som pelo id, para o registro.
fn device_name(id: &str, capture: bool) -> String {
    crate::sys::audio::devices(capture).into_iter().find(|d| d.id == id).map_or_else(|| id.to_string(), |d| d.name)
}

/// O programa de chamada que sai do som. O Windows só deixa tirar um programa por captura: vale o
/// que está tocando agora (o Discord numa chamada, e não o Telegram aberto e calado). Se nenhum
/// toca, fica o que já estava fora; senão, o primeiro da lista (o Discord antes dos outros).
fn call_to_exclude(keep: Option<u32>) -> Option<(u32, String)> {
    let mut open = top_pids(&CALL_APPS);
    open.sort_by_key(|(_, n)| CALL_APPS.iter().position(|c| c == n).unwrap_or(usize::MAX));
    if open.len() < 2 {
        return open.pop();
    }
    let playing: Vec<String> = crate::sys::audio::sessions().into_iter().filter(|s| s.active).map(|s| s.exe.to_lowercase()).collect();
    let loud: Vec<&(u32, String)> = open.iter().filter(|(_, n)| playing.contains(n)).collect();
    if let Some(k) = keep.and_then(|k| open.iter().find(|(p, _)| *p == k)) {
        if loud.is_empty() || loud.iter().any(|(p, _)| *p == k.0) {
            return Some(k.clone());
        }
    }
    loud.first().map(|x| (*x).clone()).or_else(|| open.first().cloned())
}

/// A escolha do som e o texto para o registro. `keep`: o programa que já está fora do som.
fn sound_from(opts: &Opts, viewer_here: Option<u32>, keep: Option<u32>) -> (SoundFrom, String) {
    let def_out = crate::sys::audio::default_id(false).unwrap_or_default();
    sound_from_with(
        opts,
        viewer_here,
        keep,
        &def_out,
        |id| crate::sys::audio::devices(false).iter().any(|d| d.id == id),
        |id| device_name(id, false),
        top_pids,
        call_to_exclude,
    )
}

/// Ativo enquanto a voz do convidado está sendo reproduzida direto na saída padrão do host
/// (sem VB-CABLE): faz `sound_from_with` excluir o próprio processo Prisma do loopback WASAPI.
static DIRECT_VOICE_ACTIVE: AtomicBool = AtomicBool::new(false);

#[allow(clippy::too_many_arguments)]
fn sound_from_with(
    opts: &Opts,
    viewer_here: Option<u32>,
    keep: Option<u32>,
    def_out: &str,
    has_dev: impl Fn(&str) -> bool,
    dev_name: impl Fn(&str) -> String,
    find_pids: impl Fn(&[&str]) -> Vec<(u32, String)>,
    call_exclude: impl Fn(Option<u32>) -> Option<(u32, String)>,
) -> (SoundFrom, String) {
    // Uma saída escolhida: o Windows só tira programa do som da saída padrão.
    if !opts.sound_out.is_empty() {
        if has_dev(&opts.sound_out) {
            return (SoundFrom::Device(opts.sound_out.clone()), format!("da saída «{}»", dev_name(&opts.sound_out)));
        }
        eprintln!("a saída de som escolhida não está ligada: vai a padrão");
    }
    // Tirar o programa de chamada vale mais que escolher ele como o som que vai.
    let mut note = String::new();
    if opts.no_calls && is_call_app(&opts.sound_app) {
        note = format!(" ({} é programa de chamada e a opção tira ele do som)", opts.sound_app);
    } else if !opts.sound_app.is_empty() {
        match find_pids(&[opts.sound_app.as_str()]).first() {
            Some((pid, _)) => return (SoundFrom::Only(*pid, def_out.to_string()), format!("só de {}", opts.sound_app)),
            None => note = format!(" ({} não está aberto)", opts.sound_app),
        }
    }
    // Quem assiste no mesmo PC: o som da janela dele voltaria em eco.
    if let Some(pid) = viewer_here {
        return (SoundFrom::Without(pid, def_out.to_string()), format!("sem a janela que assiste neste PC{note}"));
    }
    // Voz direta do convidado sem VB-CABLE: exclui o próprio processo Prisma para zero eco.
    if DIRECT_VOICE_ACTIVE.load(Ordering::Acquire) {
        return (SoundFrom::Without(std::process::id(), def_out.to_string()), format!("sem eco da voz do convidado (sem VB-CABLE){note}"));
    }
    if opts.no_calls {
        if let Some((pid, name)) = call_exclude(keep) {
            return (SoundFrom::Without(pid, def_out.to_string()), format!("sem {name} (programa de chamada){note}"));
        }
    }
    (SoundFrom::All(def_out.to_string()), format!("o PC todo{note}"))
}

/// Destino de áudio de um convidado: link, usa Opus, aceita Surround 5.1/7.1.
pub(super) struct AudioTarget {
    pub link: Arc<dyn Link>,
    pub opus: bool,
    pub surround: bool,
}

/// Áudio estéreo + surround 5.1/7.1 Opus multistream (quando host e convidado têm saída multicanal).
pub(super) fn audio_multi(links: Arc<Mutex<Vec<AudioTarget>>>, viewer_here: Option<u32>, stop: Arc<AtomicBool>) {
    type Choice = (SoundFrom, String, (String, String), bool);
    let choice: Arc<Mutex<Option<Choice>>> = Arc::new(Mutex::new(None));
    let chooser = {
        let (choice, stop) = (choice.clone(), stop.clone());
        std::thread::Builder::new().name("compartilhar-som-origem".into()).spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            let mut keep = None;
            while !stop.load(Ordering::Relaxed) {
                let opts = room_opts();
                let (from, text) = sound_from(&opts, viewer_here, keep);
                keep = match from {
                    SoundFrom::Without(p, _) => Some(p),
                    _ => None,
                };
                let mic_key = if opts.sound_in == super::MIC_DEFAULT {
                    crate::sys::audio::default_id(true).unwrap_or_else(|| super::MIC_DEFAULT.to_string())
                } else {
                    opts.sound_in.clone()
                };
                *choice.lock().unwrap() = Some((from, text, (mic_key, opts.sound_in), opts.surround));
                for _ in 0..10 {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        })
    };
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let mut src: Option<sound::Source> = None;
        let mut multi_src: Option<super::audio_dsp::MultiSource> = None;
        let mut multi_enc: Option<super::opus::SurroundEncoder> = None;
        let mut multi_ch: u8 = 2;
        let mut from: Option<SoundFrom> = None;
        let mut want_surround = false;
        let mut last_src_err = String::new();
        let mut mic: Option<sound::Source> = None;
        let mut mic_from: Option<String> = None;
        let mut last_mic_err = String::new();
        let (mut a, mut m) = (Vec::<f32>::new(), Vec::<f32>::new());
        let mut multi_raw: Vec<f32> = Vec::new();
        let mut multi_samples: Vec<i16> = Vec::new();
        let mut pcm: Vec<f32> = Vec::new();
        let mut block = Vec::with_capacity(AUDIO_BLOCK * 4);
        let mut samples = Vec::with_capacity(AUDIO_BLOCK * 2);
        let mut enc = super::opus::Encoder::default();
        let mut out = Vec::with_capacity(MTU);
        let mut seq = 0u32;
        while !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(2));
            if let Some((want, text, (mic_key, want_mic), surr_opt)) = choice.lock().unwrap().take() {
                let any_surr_guest = links.lock().unwrap().iter().any(|l| l.surround);
                let target_surr_ch = if surr_opt && any_surr_guest {
                    match &want {
                        SoundFrom::All(id) | SoundFrom::Device(id) => super::audio_dsp::endpoint_channels(id),
                        _ => 2,
                    }
                } else {
                    2
                };
                let use_surr = target_surr_ch >= 6;
                if from.as_ref() != Some(&want) || want_surround != use_surr || (use_surr && multi_ch != target_surr_ch) {
                    if let Some(s) = src.take() {
                        let _ = s.client.Stop();
                    }
                    if let Some(ms) = multi_src.take() {
                        let _ = ms.client.Stop();
                    }
                    multi_enc = None;
                    a.clear();
                    multi_raw.clear();
                    want_surround = use_surr;
                    multi_ch = if use_surr { target_surr_ch } else { 2 };

                    let mut opened_multi = false;
                    if use_surr {
                        if let SoundFrom::All(id) | SoundFrom::Device(id) = &want {
                            if let Ok(ms) = super::audio_dsp::MultiSource::open_loopback(id, target_surr_ch) {
                                if let Some(me) = super::opus::SurroundEncoder::new(target_surr_ch) {
                                    eprintln!("som: {text} (surround {}.1 Opus)", target_surr_ch - 1);
                                    from = Some(want.clone());
                                    multi_src = Some(ms);
                                    multi_enc = Some(me);
                                    opened_multi = true;
                                }
                            }
                        }
                    }
                    if !opened_multi {
                        let s = match &want {
                            SoundFrom::Only(pid, _) => sound::open_process_mode(*pid, false),
                            SoundFrom::Without(pid, _) => sound::open_process_mode(*pid, true),
                            SoundFrom::All(id) | SoundFrom::Device(id) => sound::open_on(id, eRender, true),
                        };
                        match s {
                            Ok(s) => {
                                last_src_err.clear();
                                eprintln!("som: {text}");
                                from = Some(want);
                                src = Some(s);
                            }
                            Err(e) => {
                                from = None;
                                let err = format!("sem som ({text}): {e:?}");
                                if err != last_src_err {
                                    eprintln!("{err}");
                                    last_src_err = err;
                                }
                            }
                        }
                    }
                }
                if mic_from.as_ref() != Some(&mic_key) {
                    if let Some(s) = mic.take() {
                        let _ = s.client.Stop();
                    }
                    m.clear();
                    if want_mic.is_empty() {
                        last_mic_err.clear();
                        if mic_from.as_ref().is_some_and(|old| !old.is_empty()) {
                            eprintln!("microfone do host desligado");
                        }
                        mic_from = Some(mic_key);
                    } else {
                        let id = if want_mic == super::MIC_DEFAULT { "" } else { want_mic.as_str() };
                        let name = if id.is_empty() { "a entrada padrão".to_string() } else { format!("«{}»", device_name(id, true)) };
                        match sound::open_on(id, windows::Win32::Media::Audio::eCapture, false) {
                            Ok(s) => {
                                last_mic_err.clear();
                                eprintln!("entrada junto com o som: {name}");
                                mic_from = Some(mic_key);
                                mic = Some(s);
                            }
                            Err(e) => {
                                mic_from = None;
                                let err = format!("a entrada {name} não abriu: {e:?}");
                                if err != last_mic_err {
                                    eprintln!("{err}");
                                    last_mic_err = err;
                                }
                            }
                        }
                    }
                }
            }
            // Caminho multicanal 5.1/7.1: manda OpusMulti para quem aceita e downmix estéreo para os demais.
            if let Some(ms) = &multi_src {
                if let Some(s) = &mic {
                    if !sound::read(s, &mut m) {
                        let _ = s.client.Stop();
                        mic = None;
                        mic_from = None;
                        m.clear();
                    }
                }
                if !ms.read(&mut multi_raw) {
                    let _ = ms.client.Stop();
                    multi_src = None;
                    multi_enc = None;
                    from = None;
                    multi_raw.clear();
                } else {
                    let ch = ms.channels as usize;
                    let block_samps = AUDIO_BLOCK * ch;
                    while multi_raw.len() >= block_samps {
                        multi_samples.clear();
                        samples.clear();
                        let mix_mic = m.len() >= AUDIO_BLOCK * 2;
                        for (fi, f) in multi_raw[..block_samps].chunks_exact(ch).enumerate() {
                            let (ml, mr) = if mix_mic { (m[fi * 2], m[fi * 2 + 1]) } else { (0.0, 0.0) };
                            for (ci, &v) in f.iter().enumerate() {
                                let mv = match ci {
                                    0 => (v + ml).clamp(-1.0, 1.0),
                                    1 => (v + mr).clamp(-1.0, 1.0),
                                    _ => v.clamp(-1.0, 1.0),
                                };
                                multi_samples.push((mv * 32767.0) as i16);
                            }
                            // Downmix ITU-R BS.775 (5.1 e 7.1 com canais laterais SL/SR) para convidados estéreo.
                            let c = f.get(2).copied().unwrap_or(0.0) * 0.707;
                            let rl = f.get(4).copied().unwrap_or(0.0) * 0.707;
                            let rr = f.get(5).copied().unwrap_or(0.0) * 0.707;
                            let sl = f.get(6).copied().unwrap_or(0.0) * 0.707;
                            let sr = f.get(7).copied().unwrap_or(0.0) * 0.707;
                            let l = (f[0] + ml + c + rl + sl).clamp(-1.0, 1.0);
                            let r = (f[1] + mr + c + rr + sr).clamp(-1.0, 1.0);
                            samples.push((l * 32767.0) as i16);
                            samples.push((r * 32767.0) as i16);
                        }
                        multi_raw.drain(..block_samps);
                        if mix_mic {
                            m.drain(..AUDIO_BLOCK * 2);
                        }
                        let ls = links.lock().unwrap();
                        let surr_coded = if ls.iter().any(|l| l.surround) {
                            multi_enc.as_mut().and_then(|me| me.encode(&multi_samples))
                        } else {
                            None
                        };
                        if let Some(c) = &surr_coded {
                            write(&mut out, &Msg::OpusMulti { seq, pts: now(), channels: ms.channels, data: c });
                            ls.iter().filter(|l| l.surround).for_each(|l| l.link.send(&out));
                        }
                        let need_stereo_opus = ls.iter().any(|l| !l.surround && l.opus);
                        let stereo_coded = if need_stereo_opus { enc.encode(&samples) } else { None };
                        if let Some(c) = &stereo_coded {
                            write(&mut out, &Msg::Opus { seq, pts: now(), data: c });
                            ls.iter().filter(|l| !l.surround && l.opus).for_each(|l| l.link.send(&out));
                        }
                        if ls.iter().any(|l| (!l.surround && (!l.opus || stereo_coded.is_none())) || (l.surround && surr_coded.is_none())) {
                            block.clear();
                            samples.iter().for_each(|v| block.extend_from_slice(&v.to_le_bytes()));
                            write(&mut out, &Msg::Audio { seq, pts: now(), data: &block });
                            ls.iter()
                                .filter(|l| (!l.surround && (!l.opus || stereo_coded.is_none())) || (l.surround && surr_coded.is_none()))
                                .for_each(|l| l.link.send(&out));
                        }
                        drop(ls);
                        seq = seq.wrapping_add(1);
                    }
                }
                continue;
            }
            if let Some(s) = &src {
                if !sound::read(s, &mut a) {
                    let _ = s.client.Stop();
                    src = None;
                    from = None;
                    a.clear();
                }
            }
            if let Some(s) = &mic {
                if !sound::read(s, &mut m) {
                    let _ = s.client.Stop();
                    mic = None;
                    mic_from = None;
                    m.clear();
                }
            }
            match &mic {
                Some(_) => mix(&mut a, &mut m, &mut pcm),
                None => pcm.append(&mut a),
            }
            while pcm.len() >= AUDIO_BLOCK * 2 {
                samples.clear();
                samples.extend(pcm.drain(..AUDIO_BLOCK * 2).map(|v| (v.clamp(-1.0, 1.0) * 32767.0) as i16));
                let ls = links.lock().unwrap();
                let coded = if ls.iter().any(|l| l.opus) { enc.encode(&samples) } else { None };
                if let Some(c) = &coded {
                    write(&mut out, &Msg::Opus { seq, pts: now(), data: c });
                    ls.iter().filter(|l| l.opus).for_each(|l| l.link.send(&out));
                }
                if ls.iter().any(|l| !l.opus || coded.is_none()) {
                    block.clear();
                    samples.iter().for_each(|v| block.extend_from_slice(&v.to_le_bytes()));
                    write(&mut out, &Msg::Audio { seq, pts: now(), data: &block });
                    ls.iter().filter(|l| !l.opus || coded.is_none()).for_each(|l| l.link.send(&out));
                }
                drop(ls);
                seq = seq.wrapping_add(1);
            }
        }
        if let Some(s) = src {
            let _ = s.client.Stop();
        }
        if let Some(ms) = multi_src {
            let _ = ms.client.Stop();
        }
        if let Some(s) = mic.take() {
            let _ = s.client.Stop();
        }
        m.clear();
    }
    if let Ok(t) = chooser {
        let _ = t.join();
    }
}

/// Compatibilidade com `ear.rs` (Só o som).
#[cfg(feature = "stream")]
pub(super) fn audio(links: Arc<Mutex<Vec<(Arc<dyn Link>, bool)>>>, viewer_here: Option<u32>, stop: Arc<AtomicBool>) {
    let wrapped: Arc<Mutex<Vec<AudioTarget>>> = Arc::new(Mutex::new(
        links
            .lock()
            .unwrap()
            .iter()
            .map(|(link, opus)| AudioTarget { link: link.clone(), opus: *opus, surround: false })
            .collect(),
    ));
    let w2 = wrapped.clone();
    let stop2 = stop.clone();
    let syncer = std::thread::Builder::new().name("compartilhar-som-sync".into()).spawn(move || {
        while !stop2.load(Ordering::Relaxed) {
            let cur: Vec<AudioTarget> = links
                .lock()
                .unwrap()
                .iter()
                .map(|(link, opus)| AudioTarget { link: link.clone(), opus: *opus, surround: false })
                .collect();
            *w2.lock().unwrap() = cur;
            std::thread::sleep(Duration::from_millis(200));
        }
    });
    audio_multi(wrapped, viewer_here, stop);
    if let Ok(t) = syncer {
        let _ = t.join();
    }
}

/// Folga entre o som e a entrada antes de uma seguir sozinha: 40 ms em estéreo a 48 kHz. Sem
/// nada tocando, o Windows não entrega blocos de som, e a voz não pode esperar por eles.
const MIX_SLACK: usize = 48 * 40 * 2;

/// Junta o som (`a`) e a entrada (`m`) em `out`, amostra por amostra, no que os dois têm. Quando
/// um passa da folga sem o outro, ele segue sozinho.
fn mix(a: &mut Vec<f32>, m: &mut Vec<f32>, out: &mut Vec<f32>) {
    let n = a.len().min(m.len());
    out.extend(a.drain(..n).zip(m.drain(..n)).map(|(x, y)| x + y));
    if a.len() > MIX_SLACK {
        out.append(a);
    }
    if m.len() > MIX_SLACK {
        out.append(m);
    }
}

/// Hora (ms desde o início do processo) do último mouse ou teclado de verdade deste PC.
static HOST_INPUT_MS: AtomicI64 = AtomicI64::new(i64::MIN / 2);
/// Quem está no mouse e no teclado agora, quando é um por vez: (injetor, ms).
static INPUT_OWNER: Mutex<Option<(u64, i64)>> = Mutex::new(None);
static INJECTORS: AtomicU64 = AtomicU64::new(1);
/// Os visitantes param por este tempo depois do mouse ou teclado daqui.
const HOST_FIRST_MS: i64 = 1000;
/// Um visitante parado por este tempo libera a vez.
const OWNER_IDLE_MS: i64 = 2000;

pub(super) fn ms_now() -> i64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as i64
}

/// Hora (ms desde o início do processo) do último movimento do mouse de verdade deste PC.
pub(super) static HOST_MOUSE_MS: AtomicI64 = AtomicI64::new(i64::MIN / 2);
/// Hora da última entrada de quem assiste aplicada aqui: o Mouse e teclado devolve o cursor.
pub(super) static GUEST_INPUT_MS: AtomicI64 = AtomicI64::new(i64::MIN / 2);

/// Vigia o mouse e o teclado de verdade (o Windows marca o que foi injetado), numa linha própria.
pub(super) fn watch_host_input() {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.swap(true, Ordering::Relaxed) {
        return;
    }
    ms_now();
    unsafe extern "system" fn kb(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
        if code >= 0 && (*(l.0 as *const KBDLLHOOKSTRUCT)).flags.0 & LLKHF_INJECTED.0 == 0 {
            HOST_INPUT_MS.store(ms_now(), Ordering::Relaxed);
        }
        CallNextHookEx(None, code, w, l)
    }
    unsafe extern "system" fn mouse(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
        if code >= 0 && (*(l.0 as *const MSLLHOOKSTRUCT)).flags & LLMHF_INJECTED == 0 {
            HOST_INPUT_MS.store(ms_now(), Ordering::Relaxed);
            if w.0 as u32 == WM_MOUSEMOVE {
                HOST_MOUSE_MS.store(ms_now(), Ordering::Relaxed);
            }
        }
        CallNextHookEx(None, code, w, l)
    }
    let _ = std::thread::Builder::new().name("compartilhar-host-primeiro".into()).spawn(|| unsafe {
        let a = SetWindowsHookExW(WH_KEYBOARD_LL, Some(kb), None, 0);
        let b = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), None, 0);
        if a.is_err() || b.is_err() {
            eprintln!("não deu para vigiar o mouse e o teclado daqui: o host não tem prioridade");
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {}
    });
}

/// Aplica no PC o mouse e o teclado de quem assiste, só o que as permissões dela deixam.
pub(super) struct Injector {
    /// Monitor transmitido e área de todos os monitores, em pixels.
    mon: RECT,
    virt: RECT,
    perms: u8,
    next: Option<u32>,
    keys: HashSet<(u16, bool)>,
    buttons: [bool; 5],
    id: u64,
    one_at_a_time: bool,
    host_first: bool,
    /// Só esta janela (e o processo dela) recebe: a imagem é ela, e não o monitor.
    win: Option<(HWND, u32)>,
    /// Onde o mouse de quem assiste está, em pixels da área de trabalho.
    at: POINT,
    /// Com o serviço e sem a permissão de sistema: o nível de integridade de quem usa o PC. Tecla
    /// e clique para um programa acima dele não vão (sem o serviço, o próprio Windows barra).
    cap: Option<u32>,
}

/// Nível de integridade do token: 0x2000 comum, 0x3000 administrador, 0x4000 SYSTEM.
unsafe fn integrity(tok: HANDLE) -> Option<u32> {
    use windows::Win32::Security::*;
    let mut need = 0u32;
    let _ = GetTokenInformation(tok, TokenIntegrityLevel, None, 0, &mut need);
    let mut buf = vec![0u64; (need as usize).div_ceil(8)];
    GetTokenInformation(tok, TokenIntegrityLevel, Some(buf.as_mut_ptr() as *mut _), need, &mut need).ok()?;
    let sid = (*(buf.as_ptr() as *const TOKEN_MANDATORY_LABEL)).Label.Sid;
    let n = (*GetSidSubAuthorityCount(sid)).checked_sub(1)?;
    Some(*GetSidSubAuthority(sid, n as u32))
}

fn process_integrity(pid: u32) -> Option<u32> {
    unsafe {
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut tok = HANDLE::default();
        let r = OpenProcessToken(p, windows::Win32::Security::TOKEN_QUERY, &mut tok);
        let _ = CloseHandle(p);
        r.ok()?;
        let level = integrity(tok);
        let _ = CloseHandle(tok);
        level
    }
}

/// O nível de quem está nesta sessão (o do Explorer dela); comum se não der para ler.
fn user_integrity() -> u32 {
    use windows::Win32::System::RemoteDesktop::{ProcessIdToSessionId, WTSQueryUserToken};
    unsafe {
        let mut session = 0;
        let mut tok = HANDLE::default();
        if ProcessIdToSessionId(GetCurrentProcessId(), &mut session).is_err() || WTSQueryUserToken(session, &mut tok).is_err() {
            return 0x2000;
        }
        let level = integrity(tok);
        let _ = CloseHandle(tok);
        level.unwrap_or(0x2000)
    }
}

/// A janela é de um programa acima de `cap` (ou de um que não se deixa ler).
fn above(h: HWND, cap: u32) -> bool {
    if h.is_invalid() {
        return false;
    }
    let pid = crate::sys::procs::window_pid(h);
    pid != std::process::id() && process_integrity(pid).is_none_or(|l| l > cap)
}

/// Da imagem (0 a 65535) para a área transmitida em pixels, e daí para a escala de 0 a 65535 da
/// área de todos os monitores, que o `SendInput` usa.
fn to_desktop(x: u16, y: u16, area: RECT, virt: RECT) -> (POINT, i32, i32) {
    let mw = (area.right - area.left).max(1) as i64;
    let mh = (area.bottom - area.top).max(1) as i64;
    let px = area.left as i64 + x as i64 * (mw - 1) / 65535;
    let py = area.top as i64 + y as i64 * (mh - 1) / 65535;
    let vw = (virt.right - virt.left).max(2) as i64;
    let vh = (virt.bottom - virt.top).max(2) as i64;
    let dx = ((px - virt.left as i64) * 65535 / (vw - 1)) as i32;
    let dy = ((py - virt.top as i64) * 65535 / (vh - 1)) as i32;
    (POINT { x: px as i32, y: py as i32 }, dx, dy)
}

/// A área visível da janela, a mesma que o WGC captura (sem a borda invisível do Windows).
fn window_rect(h: HWND) -> RECT {
    use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
    let mut r = RECT::default();
    unsafe {
        if DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut RECT as *mut _, std::mem::size_of::<RECT>() as u32).is_err() {
            let _ = GetWindowRect(h, &mut r);
        }
    }
    r
}

/// Traz a janela para frente (e de volta do minimizado). Falso se o Windows não deixou: aí a
/// entrada não vai, para não cair noutro programa.
fn bring_front(h: HWND, pid: u32) -> bool {
    let pid_of = crate::sys::procs::window_pid;
    unsafe {
        if IsIconic(h).as_bool() {
            let _ = ShowWindow(h, SW_RESTORE);
        }
        if pid_of(GetForegroundWindow()) == pid {
            return true;
        }
        if !SetForegroundWindow(h).as_bool() {
            // O Windows só passa o primeiro plano para quem recebeu a última entrada: um Alt
            // apertado e solto por aqui conta como essa entrada.
            let alt = |up: bool| INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VK_MENU, wScan: 0, dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) }, time: 0, dwExtraInfo: 0 } },
            };
            SendInput(&[alt(false), alt(true)], std::mem::size_of::<INPUT>() as i32);
            let _ = SetForegroundWindow(h);
        }
        pid_of(GetForegroundWindow()) == pid
    }
}

impl Injector {
    /// Só a janela `win` recebe o mouse e o teclado, com as posições na área dela.
    pub(super) fn with_window(mut self, win: Option<HWND>) -> Self {
        self.win = win.map(|h| (h, crate::sys::procs::window_pid(h)));
        self
    }

    pub(super) fn new(mon: HMONITOR, perms: u8) -> Self {
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        unsafe {
            let _ = GetMonitorInfoW(mon, &mut mi);
        }
        let virt = unsafe {
            let (x, y) = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
            RECT { left: x, top: y, right: x + GetSystemMetrics(SM_CXVIRTUALSCREEN), bottom: y + GetSystemMetrics(SM_CYVIRTUALSCREEN) }
        };
        let id = INJECTORS.fetch_add(1, Ordering::Relaxed);
        let cap = (SERVICE.load(Ordering::Relaxed) && perms & SYSTEM == 0).then(user_integrity);
        let mut me = Self { mon: mi.rcMonitor, virt, perms, next: None, keys: HashSet::new(), buttons: [false; 5], id, one_at_a_time: false, host_first: false, win: None, at: POINT::default(), cap };
        me.rules(&Opts::load());
        me
    }

    /// As regras da página para o mouse e o teclado (valem na hora quando mudam).
    fn rules(&mut self, o: &Opts) {
        if o.host_first {
            watch_host_input();
        }
        self.one_at_a_time = o.one_at_a_time;
        self.host_first = o.host_first;
    }

    fn mouse(flags: MOUSE_EVENT_FLAGS, dx: i32, dy: i32, data: i32) -> INPUT {
        INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 { mi: MOUSEINPUT { dx, dy, mouseData: data as u32, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
        }
    }

    fn key(scan: u16, extended: bool, down: bool) -> INPUT {
        let mut f = KEYEVENTF_SCANCODE;
        if extended {
            f |= KEYEVENTF_EXTENDEDKEY;
        }
        if !down {
            f |= KEYEVENTF_KEYUP;
        }
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(0), wScan: scan, dwFlags: f, time: 0, dwExtraInfo: 0 } },
        }
    }

    fn button(b: u8, down: bool) -> Option<INPUT> {
        let (f, data) = match (b, down) {
            (0, true) => (MOUSEEVENTF_LEFTDOWN, 0),
            (0, false) => (MOUSEEVENTF_LEFTUP, 0),
            (1, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
            (1, false) => (MOUSEEVENTF_RIGHTUP, 0),
            (2, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
            (2, false) => (MOUSEEVENTF_MIDDLEUP, 0),
            (3, true) => (MOUSEEVENTF_XDOWN, XBUTTON1 as i32),
            (3, false) => (MOUSEEVENTF_XUP, XBUTTON1 as i32),
            (4, true) => (MOUSEEVENTF_XDOWN, XBUTTON2 as i32),
            (4, false) => (MOUSEEVENTF_XUP, XBUTTON2 as i32),
            _ => return None,
        };
        Some(Self::mouse(f, 0, 0, data))
    }

    fn one(&mut self, e: Input) -> Option<INPUT> {
        let allowed = match e {
            Input::Away => return None,
            Input::Key { .. } | Input::Locks { .. } | Input::Mask => self.perms & KEYBOARD != 0,
            _ => self.perms & MOUSE != 0,
        };
        if !allowed {
            return None;
        }
        Some(match e {
            Input::Move { x, y } => {
                // A janela anda e muda de tamanho: a área dela é lida a cada movimento.
                let area = self.win.map_or(self.mon, |(h, _)| window_rect(h));
                let (at, dx, dy) = to_desktop(x, y, area, self.virt);
                self.at = at;
                Self::mouse(MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK, dx, dy, 0)
            }
            Input::Button { button, down } => {
                let (inside, windowed) = (!down || self.inside(), self.win.is_some());
                let s = self.buttons.get_mut(button as usize)?;
                // Só a janela: clique em cima de outro programa não vai, e o soltar só vai se o
                // apertar foi.
                if !inside || (!down && !*s && windowed) {
                    return None;
                }
                *s = down;
                Self::button(button, down)?
            }
            Input::Wheel { .. } if !self.inside() => return None,
            Input::Wheel { delta, horizontal } => Self::mouse(if horizontal { MOUSEEVENTF_HWHEEL } else { MOUSEEVENTF_WHEEL }, 0, 0, delta as i32),
            Input::Key { scan, extended, down } => {
                let changed = if down { self.keys.insert((scan, extended)) } else { self.keys.remove(&(scan, extended)) };
                // Para achar o Shift preso: o registro guarda cada Ctrl, Alt e Shift que desce e sobe.
                if let Some(name) = mod_name(scan, extended).filter(|_| changed) {
                    eprintln!("teclado: {name} {}", if down { "desce" } else { "sobe" });
                }
                Self::key(scan, extended, down)
            }
            Input::Rel { dx, dy } => Self::mouse(MOUSEEVENTF_MOVE, dx as i32, dy as i32, 0),
            Input::Away | Input::Locks { .. } | Input::Mask => return None,
        })
    }

    /// Toca uma tecla pelo código virtual (desce e sobe).
    fn tap(vk: VIRTUAL_KEY) -> [INPUT; 2] {
        // O Num Lock só troca com a marca de tecla estendida.
        let ext = if vk == VK_NUMLOCK { KEYEVENTF_EXTENDEDKEY } else { KEYBD_EVENT_FLAGS(0) };
        let k = |up: KEYBD_EVENT_FLAGS| INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: 0, dwFlags: ext | up, time: 0, dwExtraInfo: 0 } } };
        [k(KEYBD_EVENT_FLAGS(0)), k(KEYEVENTF_KEYUP)]
    }

    /// Tecla ou clique que iria a um programa acima de quem usa o PC (`cap`). Soltar e mover vão:
    /// nada fica preso, e o mouse sai de cima da janela.
    fn into_admin(&self, e: Input) -> bool {
        let Some(cap) = self.cap else { return false };
        let fg = || above(unsafe { GetForegroundWindow() }, cap);
        let under = || above(unsafe { WindowFromPoint(self.at) }, cap);
        match e {
            Input::Key { down: true, .. } | Input::Locks { .. } | Input::Mask => fg(),
            Input::Button { down: true, .. } => under(),
            Input::Wheel { .. } => under() || fg(),
            _ => false,
        }
    }

    /// O mouse está em cima da janela compartilhada (ou de um menu dela)? Sem janela, sempre.
    fn inside(&self) -> bool {
        let Some((_, pid)) = self.win else { return true };
        let under = unsafe { GetAncestor(WindowFromPoint(self.at), GA_ROOT) };
        crate::sys::procs::window_pid(under) == pid
    }

    /// Pode mexer agora? O host mexeu há pouco, ou outro visitante está com a vez.
    fn may_act(&mut self) -> bool {
        let now = ms_now();
        if self.host_first && now - HOST_INPUT_MS.load(Ordering::Relaxed) < HOST_FIRST_MS {
            return false;
        }
        if self.one_at_a_time {
            let mut owner = INPUT_OWNER.lock().unwrap();
            match *owner {
                Some((id, at)) if id != self.id && now - at < OWNER_IDLE_MS => return false,
                _ => *owner = Some((self.id, now)),
            }
        }
        true
    }

    /// Aplica só os eventos novos do pacote: os repetidos de pacotes anteriores são pulados.
    pub(super) fn apply(&mut self, first: u32, events: &[u8]) {
        let fresh = events.chunks(INPUT_SIZE).enumerate().any(|(i, _)| self.next.is_none_or(|n| (first.wrapping_add(i as u32).wrapping_sub(n) as i32) >= 0));
        if fresh && !self.may_act() {
            // Pula a vez, sem deixar nada apertado no host.
            self.release();
            let n = (events.len() / INPUT_SIZE) as u32;
            if n > 0 {
                self.next = Some(first.wrapping_add(n));
            }
            return;
        }
        // Só uma janela: ela vem para frente antes; se o Windows não deixar, nada vai, para o
        // teclado não cair noutro programa.
        if fresh && self.win.is_some_and(|(h, pid)| !bring_front(h, pid)) {
            // As subidas deste pacote também não vão: o que estava apertado sobe agora, senão
            // um Shift ficava preso até a pessoa sair.
            self.release();
            let n = (events.len() / INPUT_SIZE) as u32;
            if n > 0 {
                self.next = Some(first.wrapping_add(n));
            }
            return;
        }
        let (mut list, mut moved) = (Vec::new(), false);
        for (i, chunk) in events.chunks(INPUT_SIZE).enumerate() {
            let seq = first.wrapping_add(i as u32);
            if self.next.is_some_and(|n| (seq.wrapping_sub(n) as i32) < 0) {
                continue;
            }
            let e = Input::get(chunk);
            if moved && matches!(e, Some(Input::Button { .. } | Input::Wheel { .. })) {
                // Só o Windows sabe onde o movimento relativo deixou o cursor: ele sai antes, para
                // o clique conferir se caiu na janela compartilhada.
                self.send_moves(&mut list);
                moved = false;
            }
            if let Some(e) = e.filter(|&e| !self.into_admin(e)) {
                if matches!(e, Input::Locks { .. } | Input::Mask) && self.perms & KEYBOARD != 0 {
                    // O mesmo GetKeyState do Console.CapsLock do .NET: vale fora da janela da frente.
                    let now = unsafe { (GetKeyState(VK_CAPITAL.0 as i32) & 1 != 0, GetKeyState(VK_NUMLOCK.0 as i32) & 1 != 0) };
                    list.extend(keyboard_taps(e, now).into_iter().flat_map(Self::tap));
                } else if let Some(inp) = self.one(e) {
                    moved |= matches!(e, Input::Rel { .. });
                    list.push(inp);
                }
            }
            self.next = Some(seq.wrapping_add(1));
        }
        if moved {
            self.send_moves(&mut list);
        } else if !list.is_empty() {
            unsafe {
                SendInput(&list, std::mem::size_of::<INPUT>() as i32);
            }
        }
    }

    /// Manda o que juntou e relê onde o cursor ficou.
    fn send_moves(&mut self, list: &mut Vec<INPUT>) {
        unsafe {
            SendInput(list, std::mem::size_of::<INPUT>() as i32);
            let _ = GetCursorPos(&mut self.at);
        }
        list.clear();
    }

    /// Solta tudo que ficou apertado, para nenhuma tecla ficar presa quando quem assiste sai.
    pub(super) fn release(&mut self) {
        let mods: Vec<&str> = self.keys.iter().filter_map(|&(s, e)| mod_name(s, e)).collect();
        if !mods.is_empty() {
            eprintln!("teclado: solta tudo ({})", mods.join(", "));
        }
        let mut list: Vec<INPUT> = self.keys.drain().map(|(s, e)| Self::key(s, e, false)).collect();
        for (i, down) in self.buttons.iter_mut().enumerate() {
            if std::mem::take(down) {
                list.extend(Self::button(i as u8, false));
            }
        }
        if !list.is_empty() {
            unsafe {
                SendInput(&list, std::mem::size_of::<INPUT>() as i32);
            }
        }
    }
}

/// O nome de um Ctrl, Alt ou Shift pelo scan code, para o registro.
fn mod_name(scan: u16, extended: bool) -> Option<&'static str> {
    Some(match (scan, extended) {
        (0x2A, false) => "Shift esquerdo",
        (0x36, _) => "Shift direito",
        (0x1D, false) => "Ctrl esquerdo",
        (0x1D, true) => "Ctrl direito",
        (0x38, false) => "Alt esquerdo",
        (0x38, true) => "Alt direito",
        _ => return None,
    })
}

/// Teclas que o host toca por um pedido de teclado de quem assiste: as travas que estão diferentes
/// das dele (`now`: Caps e Num Lock daqui) ou, no atalho, uma sem uso (0xE8, como no AutoHotkey),
/// para o Windows não ver Alt+Shift nem Ctrl+Shift sozinhos ao soltar.
fn keyboard_taps(e: Input, now: (bool, bool)) -> Vec<VIRTUAL_KEY> {
    match e {
        Input::Locks { caps, num } => [(caps != now.0, VK_CAPITAL), (num != now.1, VK_NUMLOCK)].into_iter().filter(|x| x.0).map(|x| x.1).collect(),
        Input::Mask => vec![VIRTUAL_KEY(0xE8)],
        _ => Vec::new(),
    }
}

/// O programa em primeiro plano tem sinal de anti-cheat. `PRISMA_PADS_ANTICHEAT=1` ignora (por conta dela).
fn foreground_anti_cheat() -> bool {
    if std::env::var("PRISMA_PADS_ANTICHEAT").as_deref() == Ok("1") {
        return false;
    }
    let pid = crate::sys::procs::window_pid(unsafe { GetForegroundWindow() });
    pid != 0 && pid != std::process::id() && crate::sys::procs::image_path(pid).is_some_and(|p| crate::meter::anti_cheat(&p))
}

/// O que um controle de quem assiste mandou.
struct PadMsg {
    guest: usize,
    pad: u8,
    seq: u16,
    on: bool,
    state: PadState,
}

/// Liga, atualiza ou solta o controle virtual de um controle de quem assiste.
/// Devolve `true` quando um controle virtual entrou ou saiu (para atualizar `controles.txt`).
fn pad_msg(room: &mut Room, m: PadMsg, out: &mut Vec<u8>) -> bool {
    let i = m.pad as usize;
    if i >= PADS {
        return false;
    }
    let refuse = |room: &mut Room, why: u8, out: &mut Vec<u8>| -> bool {
        let g = &mut room.guests[m.guest];
        let dropped = g.pads[i].take().is_some();
        if g.refused[i] != why {
            g.refused[i] = why;
            eprintln!("controle {} de «{}» recusado: {}", i + 1, g.name, pad_why(why));
            g.send(&Msg::PadInfo { pad: m.pad, player: 0, slot: 255, why }, out);
        }
        dropped
    };
    if !m.on {
        let g = &mut room.guests[m.guest];
        let dropped = g.pads[i].take().is_some();
        if dropped {
            eprintln!("controle {} de «{}» saiu", i + 1, g.name);
        }
        g.refused[i] = PAD_OK;
        return dropped;
    }
    if room.guests[m.guest].perms & PAD == 0 {
        return refuse(room, PAD_NO_PERMISSION, out);
    }
    if room.anti_cheat {
        return refuse(room, PAD_ANTI_CHEAT, out);
    }
    if room.no_game {
        return refuse(room, PAD_NO_GAME, out);
    }
    // No mesmo PC, quem assiste também enxerga os controles virtuais daqui: um deles voltando
    // viraria outro controle, sem fim.
    if room.guests[m.guest].link.same_pc() && i < 4 && room.virtual_slots() & (1 << i) != 0 {
        return refuse(room, PAD_LOOP, out);
    }
    if let Some(s) = &mut room.guests[m.guest].pads[i] {
        if (m.seq.wrapping_sub(s.seq) as i16) > 0 || s.idle {
            s.seq = m.seq;
            s.heard = Instant::now();
            s.idle = false;
            if !s.dev.update(&m.state) {
                room.guests[m.guest].pads[i] = None;
                return true;
            }
        }
        return false;
    }
    if room.pads() >= MAX_PADS {
        return refuse(room, PAD_FULL, out);
    }
    let _plug_guard = if cfg!(not(test)) {
        if let Some(shm) = super::ipc::global() {
            shm.set_plugging(true);
        }
        let p = pad_plug_path();
        let _ = std::fs::write(&p, "1");
        invalidate_share_pad_masks();
        PadPlugGuard(Some(p))
    } else {
        PadPlugGuard(None)
    };
    let dev = match room.bridge().and_then(|b| b.plug()) {
        Ok(d) => d,
        Err(e) => {
            if room.guests[m.guest].refused[i] != PAD_NO_DRIVER {
                eprintln!("controles: {e}");
            }
            return refuse(room, PAD_NO_DRIVER, out);
        }
    };
    let count = room.pads();
    let g = &mut room.guests[m.guest];
    let mut s = Slot { dev, seq: m.seq, heard: Instant::now(), idle: false, rumble: (0, 0), rumble_sent: Instant::now() };
    s.dev.update(&m.state);
    let player = s.player(count);
    eprintln!("controle {} de «{}» ligado: jogador {player}", i + 1, g.name);
    g.refused[i] = PAD_OK;
    g.send(&Msg::PadInfo { pad: m.pad, player, slot: s.dev.slot().unwrap_or(255), why: PAD_OK }, out);
    g.pads[i] = Some(s);
    if cfg!(not(test)) {
        write_pads(room);
    }
    true
}

fn unplug_guest_pads(g: &mut Guest, why: u8, out: &mut Vec<u8>) -> bool {
    let mut dirty = false;
    for i in 0..PADS {
        if g.pads[i].take().is_some() {
            dirty = true;
            g.refused[i] = why;
            g.send(&Msg::PadInfo { pad: i as u8, player: 0, slot: 255, why }, out);
        }
    }
    dirty
}

fn unplug_all_pads(room: &mut Room, why: u8, out: &mut Vec<u8>) -> bool {
    let mut dirty = false;
    for g in &mut room.guests {
        dirty |= unplug_guest_pads(g, why, out);
    }
    dirty
}

fn clear_pad_refusal(room: &mut Room, why: u8) {
    for g in &mut room.guests {
        for r in &mut g.refused {
            if *r == why {
                *r = PAD_OK;
            }
        }
    }
}

/// Vibração, controles parados, modo jogo e o aviso de vaga repetido de tempos em tempos.
fn pads_tick(room: &mut Room, game_only: bool, out: &mut Vec<u8>, repeat_info: bool) {
    pads_tick_with(
        room,
        game_only,
        || {
            let mut games = crate::sys::remap::games();
            games.extend(super::Opts::load_games());
            crate::sys::power::foreground_is_game(&games)
        },
        out,
        repeat_info,
    );
}

fn pads_tick_with(room: &mut Room, game_only: bool, game_fn: impl FnOnce() -> bool, out: &mut Vec<u8>, repeat_info: bool) {
    let mut dirty = false;
    // Jogo com anti-cheat em primeiro plano: os controles virtuais saem do Windows.
    if room.checked.elapsed() > Duration::from_secs(2) {
        room.checked = Instant::now();
        let ac = room.guests.iter().any(|g| g.perms & PAD != 0) && foreground_anti_cheat();
        if ac != room.anti_cheat {
            room.anti_cheat = ac;
            if ac {
                eprintln!("controles: o jogo em primeiro plano tem anti-cheat; os controles virtuais saíram");
                dirty |= unplug_all_pads(room, PAD_ANTI_CHEAT, out);
            } else {
                eprintln!("controles: anti-cheat fora do primeiro plano; os controles voltam no próximo toque");
                clear_pad_refusal(room, PAD_ANTI_CHEAT);
            }
        }
    }
    if !game_only {
        if room.no_game {
            room.no_game = false;
            eprintln!("controles: sempre conectados (não espera mais por um jogo)");
            clear_pad_refusal(room, PAD_NO_GAME);
        }
    } else if room.game_checked.elapsed() >= Duration::from_secs(1) {
        room.game_checked = Instant::now();
        let no_game = !game_fn();
        if no_game != room.no_game {
            room.no_game = no_game;
            if no_game {
                eprintln!("controles: nenhum jogo em foco; os controles virtuais saíram");
                dirty |= unplug_all_pads(room, PAD_NO_GAME, out);
            } else {
                eprintln!("controles: jogo em primeiro plano; os controles voltam no próximo toque");
                clear_pad_refusal(room, PAD_NO_GAME);
            }
        }
    }
    let mut n = 0;
    for g in &mut room.guests {
        for (i, p) in g.pads.iter_mut().enumerate() {
            let Some(s) = p else { continue };
            n += 1;
            if !s.idle && s.heard.elapsed() > PAD_STALE {
                s.idle = true;
                s.dev.update(&PadState::default());
            }
            let r = s.dev.rumble();
            if r != s.rumble || (r != (0, 0) && s.rumble_sent.elapsed() > Duration::from_millis(250)) {
                s.rumble = r;
                s.rumble_sent = Instant::now();
                write(out, &Msg::Rumble { pad: i as u8, low: r.0, high: r.1 });
                g.link.send(out);
            }
            if repeat_info {
                write(out, &Msg::PadInfo { pad: i as u8, player: s.player(n - 1), slot: s.dev.slot().unwrap_or(255), why: PAD_OK });
                g.link.send(out);
            }
        }
    }
    // Expira controles virtuais suspensos de convidados que não reconectaram em 8 s.
    let before_susp = room.suspended.len();
    room.suspended.retain(|_, (_, at)| at.elapsed() < Duration::from_secs(8));
    if room.suspended.len() != before_susp {
        dirty = true;
    }
    if dirty || (repeat_info && room.pads() > 0) {
        write_pads(room);
    }
}

/// Ordem dos formatos e codecs tentados no host: 4:4:4 primeiro, depois HDR10, 10 bits SDR e 4:2:0 8 bits.
/// Em GPU NVIDIA com 4:2:0 fora de 1080p e 4K (ex.: 720p, 1440p), o AV1 cai em CUDA no motor 3D,
/// então prioriza HEVC antes de AV1.
fn codec_tries(want444: bool, want_hdr: bool, want_deep: bool, nvidia: bool, w: u32, h: u32) -> Vec<(Codec, VideoFmt)> {
    let full = VideoFmt { yuv444: true, ..Default::default() };
    let ten = VideoFmt { hdr10: true, ..Default::default() };
    let deep = VideoFmt { deep: true, ..Default::default() };
    let hevc_first = nvidia && !matches!((w, h), (1920, 1080) | (3840, 2160));
    let pair = if hevc_first { [Codec::Hevc, Codec::Av1] } else { [Codec::Av1, Codec::Hevc] };
    let std = if hevc_first { [Codec::Hevc, Codec::Av1, Codec::H264] } else { [Codec::Av1, Codec::Hevc, Codec::H264] };
    let mut tries = Vec::new();
    if want444 {
        tries.push((Codec::Hevc, full));
    }
    if want_hdr {
        tries.extend(pair.map(|c| (c, ten)));
    }
    if want_deep {
        tries.extend(pair.map(|c| (c, deep)));
    }
    tries.extend(std.map(|c| (c, VideoFmt::default())));
    tries
}

fn is_nvidia(dev: &ID3D11Device) -> bool {
    unsafe { dev.cast::<IDXGIDevice>().and_then(|x| x.GetAdapter()).and_then(|a| a.GetDesc()).is_ok_and(|x| x.VendorId == 0x10de) }
}

/// O formato no registro: ", HDR10", ", 4:4:4", ", 10 bits" ou nada.
fn fmt_extra(vf: VideoFmt) -> &'static str {
    if vf.hdr10 {
        ", HDR10"
    } else if vf.yuv444 {
        ", 4:4:4"
    } else if vf.deep {
        ", 10 bits"
    } else {
        ""
    }
}

/// O vídeo que já está saindo serve para quem chegou? (O PyroWave também pede o caminho perto,
/// que quem chama confere pelo canal.)
fn fits(hello: &Hello, codec: VideoCodec, vf: VideoFmt) -> bool {
    let codec = match codec {
        VideoCodec::Wave => return hello.codecs & WAVE != 0 && (!vf.hdr10 || hello.flags & SEES_HDR != 0),
        VideoCodec::Std(c) => c,
    };
    if vf.deep && hello.flags & ASKS_10 == 0 {
        return false;
    }
    if vf.yuv444 {
        return hello.flags & DECODES_444 != 0;
    }
    hello.codecs & codec_bit(codec) != 0 && (!vf.hdr10 || hello.flags & SEES_HDR != 0)
}

/// O codificador da sessão: o NVENC (depois da conversão para NV12, P010 ou AYUV) ou o PyroWave,
/// que lê a captura direto e faz cada quadro sozinho, sem quadro-chave.
enum Coder {
    Nv { enc: LiveEncoder, conv: Prep, scale: Option<Downscale>, last_tex: Option<ID3D11Texture2D> },
    Wave { enc: super::wave::WaveEncoder, scale: Option<Downscale>, scaled: bool },
}

impl Coder {
    fn ready(&self) -> bool {
        match self {
            Coder::Nv { enc, .. } => enc.ready(),
            Coder::Wave { .. } => true,
        }
    }

    fn force_key(&self) {
        if let Coder::Nv { enc, .. } = self {
            enc.force_key();
        }
    }

    fn invalidate(&self, pts: i64) -> bool {
        match self {
            Coder::Nv { enc, .. } => enc.invalidate(pts),
            Coder::Wave { .. } => true,
        }
    }

    /// Troca a taxa em tempo real (NVENC, AMF, Media Foundation e PyroWave dinâmico).
    fn set_bitrate(&mut self, bits: u32) -> bool {
        match self {
            Coder::Nv { enc, .. } => enc.set_bitrate(bits),
            Coder::Wave { enc, .. } => enc.set_bitrate(bits as u64),
        }
    }

    /// Atualiza o foco ROI (cursor/mira/HUD) no NVENC ou AMF.
    fn set_roi(&mut self, focus: Option<RoiFocus>) {
        if let Coder::Nv { enc, .. } = self {
            enc.set_roi(focus);
        }
    }

    /// Recicla buffers de bitstream para evitar alocações de heap por quadro.
    fn recycle_buf(&mut self, buf: Vec<u8>) {
        if let Coder::Nv { enc, .. } = self {
            enc.recycle_buf(buf);
        }
    }

    fn recovers(&self) -> bool {
        match self {
            Coder::Nv { enc, .. } => enc.recovers(),
            Coder::Wave { .. } => true,
        }
    }

    /// Alimenta o codificador padrão (`Coder::Nv`) com o quadro que está na textura do meio.
    /// Quando a imagem não mudou (`!fresh`) e o codificador é síncrono na textura de entrada,
    /// reaproveita a última textura convertida.
    unsafe fn feed_nv(&mut self, ctx: &ID3D11DeviceContext, pts: i64, fresh: bool) -> Result<()> {
        if let Coder::Nv { enc, conv, scale, last_tex } = self {
            if !fresh && enc.sync_input() {
                if let Some(t) = last_tex {
                    return enc.feed(t, pts);
                }
            }
            if let Some(ds) = scale {
                ds.draw(ctx);
            }
            let t = conv.convert(ctx)?;
            *last_tex = enc.sync_input().then(|| t.clone());
            return enc.feed(&t, pts);
        }
        Ok(())
    }

    /// Caminho zero-alloc do PyroWave: escreve diretamente no `PacketSlab` reciclado.
    unsafe fn feed_wave_slab(
        &mut self,
        ctx: &ID3D11DeviceContext,
        pts: i64,
        fresh: bool,
        space: usize,
        frame_id: u32,
        slab: &mut super::fec::PacketSlab,
    ) -> Result<Option<usize>> {
        if let Coder::Wave { enc, scale, scaled } = self {
            if let Some(ds) = scale {
                if fresh || !*scaled {
                    ds.draw(ctx);
                    *scaled = true;
                }
            }
            let crit = enc.encode_into_slab(ctx, space, frame_id, pts, slab)?;
            Ok(Some(crit))
        } else {
            Ok(None)
        }
    }

    fn pump_pkts(&mut self, pkts: &mut Vec<Pkt>) -> Result<()> {
        if let Coder::Nv { enc, .. } = self {
            enc.pump(pkts)?;
        }
        Ok(())
    }
}

/// Codificador secundário leve para isolamento Dual-Tier Co-op (metade da resolução, 1/2 taxa de quadros):
/// impede que um convidado lento/relay puxe a sala inteira para baixo em codecs padrão (H.264/HEVC/AV1).
struct SecondaryTier {
    enc: LiveEncoder,
    conv: Prep,
    scale: Downscale,
    w: u32,
    h: u32,
    fps: u32,
    codec: Codec,
    hdr10: bool,
    bitrate: u32,
    pkts: Vec<Pkt>,
}

impl SecondaryTier {
    unsafe fn open(d: &D3d, mid: &ID3D11Texture2D, src_w: u32, src_h: u32, out_w: u32, out_h: u32, fps: u32, codec: Codec, bitrate: u32, fmt: DXGI_FORMAT, hdr10: bool) -> Option<Self> {
        let sw = even((out_w / 2).max(640));
        let sh = even((out_h / 2).max(360));
        let sfps = (fps / 2).max(15);
        let scale = Downscale::new(&d.dev, mid, src_w, src_h, sw, sh, fmt).ok()?;
        let conv_out = if hdr10 { ConvOut::P010 } else { ConvOut::Nv12 };
        let vf = if hdr10 { VideoFmt { hdr10: true, ..Default::default() } } else { VideoFmt::default() };
        let conv = Prep::new(&d.dev, &d.ctx, scale.output(), sw, sh, sw, sh, sfps, conv_out).ok()?;
        let enc = LiveEncoder::open(&d.dev, codec, sw, sh, sfps, bitrate.max(1_000_000), vf).ok()?;
        eprintln!("co-op dual-tier: camada secundária aberta ({sw}x{sh} a {sfps} FPS{}, {:.1} Mbit/s)", if hdr10 { ", HDR10" } else { "" }, bitrate as f64 / 1e6);
        Some(Self { enc, conv, scale, w: sw, h: sh, fps: sfps, codec, hdr10, bitrate, pkts: Vec::new() })
    }

    unsafe fn set_bitrate(&mut self, bits: u32) {
        let bits = bits.max(1_000_000);
        if bits.abs_diff(self.bitrate) > self.bitrate / 10 {
            if self.enc.set_bitrate(bits) {
                self.bitrate = bits;
            }
        }
    }

    unsafe fn encode_and_send(
        &mut self,
        ctx: &ID3D11DeviceContext,
        pts: i64,
        space: usize,
        frame_id: &mut u32,
        fec_arena: &mut super::fec::TxArena,
        pacer: &super::pace::Pacer,
        guests: &[&Guest],
        gap: Duration,
    ) {
        if guests.is_empty() {
            return;
        }
        self.scale.draw(ctx);
        let Ok(tex) = self.conv.convert(ctx) else { return };
        if self.enc.feed(&tex, pts).is_err() {
            return;
        }
        let _ = self.enc.pump(&mut self.pkts);
        let loss = guests.iter().filter(|g| g.wants_fec()).map(|g| g.loss).max().unwrap_or(0);
        let fec_pct = if guests.iter().any(|g| g.wants_fec()) { super::fec::percent(loss) } else { 0 };
        for p in self.pkts.drain(..) {
            let mut slab = pacer.take_slab();
            let fid = *frame_id;
            let parity_from = fec_arena.pack_frame_into(&mut slab, &p.data, space, fid, p.pts, p.key, fec_pct);
            self.enc.recycle_buf(p.data);
            if parity_from > 0 {
                let dests: Vec<super::pace::Dest> = guests
                    .iter()
                    .map(|g| super::pace::Dest { link: g.link.clone(), fec: g.wants_fec(), max_data_pkts: usize::MAX })
                    .collect();
                pacer.frame_slab(dests, slab, parity_from, gap);
                *frame_id = frame_id.wrapping_add(1);
            }
        }
    }
}

/// Intervalos guardados para o registro do ritmo: os primeiros 10 minutos a 60 por segundo.
const GAPS_KEPT: usize = 36_000;

/// Ritmo constante: quem lidera a sala (o primeiro a conectar) pediu. Quem assiste numa versão
/// sem o pedido fica no dinâmico.
fn asks_constant(guests: &[Guest]) -> bool {
    guests.first().is_some_and(|g| g.hello.flags & CONSTANT != 0)
}

fn pace_name(constant: bool) -> &'static str {
    if constant {
        "constante"
    } else {
        "dinâmico"
    }
}

/// Mudou só o pedido de ritmo ou o do cursor local: o vídeo segue sem recomeçar.
fn only_pace_changed(a: &Hello, b: &Hello) -> bool {
    let d = a.flags ^ b.flags;
    d != 0 && d & !(CONSTANT | LOCAL_CURSOR | RELATIVE_MOUSE) == 0 && (a.w, a.h, a.hz, a.codecs, a.pid) == (b.w, b.h, b.hz, b.codecs, b.pid)
}

/// O cursor sai do vídeo só com uma pessoa assistindo, que pediu o cursor local e mexe o mouse daqui.
/// Quem não mexe veria a própria seta, e não a do host; com duas mexendo, cada uma veria a sua e
/// clicaria onde a outra deixou o cursor.
fn local_cursor(guests: &[Guest]) -> bool {
    matches!(guests, [g] if g.hello.flags & LOCAL_CURSOR != 0 && g.perms & MOUSE != 0)
}

/// Hora de dar um quadro ao codificador, numa grade de horários (`due`) que anda um intervalo por
/// quadro. Um quadro novo vale até 0,1 intervalo antes da hora: a captura oscila em volta do vsync.
/// Se o quadro anterior foi uma repetição parada (`last_was_repeat`), o próximo quadro novo entra na hora.
/// Contar do quadro anterior, e não da grade, deixava a tela de 119 Hz sair a ~64 de 60 por segundo
/// (o primeiro quadro depois de 0,9 intervalo); contar do fim do NVENC deixava a de 60 Hz sair a ~53.
/// No ritmo constante (`repeat`), sem quadro novo, o mesmo vai de novo na hora exata.
fn time_to_feed(now: i64, due: i64, interval: i64, fresh: bool, repeat: bool, last_was_repeat: bool) -> bool {
    if fresh { last_was_repeat || now >= due - interval / 10 } else { repeat && now >= due }
}

/// A hora do quadro seguinte: um intervalo depois desta, mais 1/10 do atraso, para a grade seguir
/// devagar a fase da captura (sem isso, a 119,88 Hz ela escorrega e pula um quadro por segundo). Se o
/// vídeo ficou parado ou atrasou mais de um intervalo, 0,9 intervalo depois de agora (sem rajada);
/// se furou a fila antes da hora (após repetição estática), reancora em `now + interval`.
fn next_due(now: i64, due: i64, interval: i64) -> i64 {
    let late = now - due;
    if late > interval {
        now + interval * 9 / 10
    } else if late < -interval / 10 {
        now + interval
    } else {
        due + interval + late.max(0) / 10
    }
}

/// De onde vem a imagem: WGC (com o cursor do Windows) ou Desktop Duplication (no serviço, para
/// alcançar a tela segura; `PRISMA_CAPTURE=dda` também liga, para teste).
enum Cap {
    Wgc { item: GraphicsCaptureItem, pool: Option<(Direct3D11CaptureFramePool, GraphicsCaptureSession, HANDLE, i64)> },
    Dda(Box<super::screen::Dda>),
}

fn use_dda() -> bool {
    SERVICE.load(Ordering::Relaxed) || std::env::var("PRISMA_CAPTURE").as_deref() == Ok("dda")
}

/// Tamanho da tela principal, pela saída de vídeo (a Desktop Duplication não usa o WGC).
unsafe fn output_size(mon: HMONITOR) -> Result<(u32, u32)> {
    let Some((_, o)) = crate::capture::monitor_adapter(mon) else { return Err(Error::new(E_FAIL, "monitor sem placa de vídeo")) };
    let r = o.GetDesc()?.DesktopCoordinates;
    Ok(((r.right - r.left) as u32, (r.bottom - r.top) as u32))
}

/// Os monitores, na ordem do Windows.
pub fn monitors() -> Vec<HMONITOR> {
    unsafe extern "system" fn add(m: HMONITOR, _: HDC, _: *mut RECT, l: LPARAM) -> BOOL {
        (*(l.0 as *mut Vec<HMONITOR>)).push(m);
        TRUE
    }
    let mut list: Vec<HMONITOR> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(add), LPARAM(&mut list as *mut _ as isize));
    }
    list
}

/// O monitor das opções: 0 é o principal; 1, 2... a ordem do Windows.
pub(super) fn pick_monitor(n: u32) -> HMONITOR {
    let primary = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
    if n == 0 {
        return primary;
    }
    if n >= crate::sys::vdd::VIRTUAL {
        return crate::sys::vdd::monitor().unwrap_or(primary);
    }
    monitors().get(n as usize - 1).copied().unwrap_or(primary)
}

/// A janela das opções, se ainda existe e é do mesmo processo (o número de uma janela fechada
/// pode voltar noutra).
pub fn chosen_window(w: (u64, u32)) -> Option<HWND> {
    let h = HWND(w.0 as usize as *mut _);
    (w.0 != 0 && unsafe { IsWindow(Some(h)).as_bool() } && crate::sys::procs::window_pid(h) == w.1).then_some(h)
}

/// Uma janela que dá para compartilhar: hwnd, processo e título.
#[cfg_attr(not(feature = "stream"), allow(dead_code))]
pub struct Shareable {
    pub hwnd: u64,
    pub pid: u32,
    pub title: String,
}

/// Fica na lista? As do próprio Prisma (página, host, avisos) saem.
fn shareable(exe: Option<&str>, own_exe: &str) -> bool {
    let name = |p: &str| p.rsplit(['\\', '/']).next().unwrap_or(p).to_ascii_lowercase();
    exe.is_none_or(|e| name(e) != name(own_exe))
}

/// As janelas abertas que dá para compartilhar, de cima para baixo: visíveis, com título, sem as
/// de ferramenta, as escondidas e as do Prisma (o filtro de `top_windows`, mais este).
#[cfg_attr(not(feature = "stream"), allow(dead_code))]
pub fn share_windows() -> Vec<Shareable> {
    let own = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    crate::sys::procs::top_windows()
        .into_iter()
        .filter_map(|h| {
            let pid = crate::sys::procs::window_pid(h);
            let title = crate::sys::procs::window_title(h).trim().to_string();
            (pid != std::process::id() && !title.is_empty() && shareable(crate::sys::procs::image_path(pid).as_deref(), &own)).then(|| Shareable { hwnd: h.0 as usize as u64, pid, title })
        })
        .collect()
}

/// A janela compartilhada fechou: todo mundo sai e um aviso aparece aqui. Nunca troca sozinho
/// para a tela inteira; a página tira a escolha velha quando abre.
fn window_closed(room: &Room) -> End {
    eprintln!("a janela compartilhada fechou: o compartilhamento parou");
    super::notice("A janela compartilhada fechou: o compartilhamento parou", "");
    let mut out = Vec::new();
    write(&mut out, &Msg::Bye);
    for g in &room.guests {
        g.link.send(&out);
        g.link.send(&out);
    }
    End::Gone
}

unsafe fn session(d: &D3d, room: &mut Room, joins: Option<&mpsc::Receiver<Joiner>>, hdr_off: &mut HdrOff) -> Result<End> {
    *LEAD.lock().unwrap() = room.guests[0].id.clone();
    let mut opts = room_opts();
    hdr_off.sync(&room.guests, opts.hdr_off);
    // Só uma janela, se foi escolhida. Fechada antes de começar: o compartilhamento para (nunca
    // cai sozinho para a tela inteira).
    let win = chosen_window(opts.window);
    if opts.window.0 != 0 && win.is_none() {
        return Ok(window_closed(room));
    }
    let mon = match win {
        Some(h) => {
            // Minimizada, a janela não tem imagem nem tamanho.
            if IsIconic(h).as_bool() {
                let _ = ShowWindow(h, SW_RESTORE);
            }
            MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST)
        }
        None => pick_monitor(opts.monitor),
    };
    let color = monitor_color(mon);
    // A placa que codifica: a das opções, ou a do monitor transmitido. Num notebook com duas, a
    // Desktop Duplication só lê a tela pela placa ligada a ela; a imagem passa para a outra.
    let screen_ad = crate::capture::monitor_adapter(mon).map(|(a, _)| a);
    let chosen = crate::capture::adapter_named(&opts.gpu);
    if !opts.gpu.is_empty() && chosen.is_none() {
        eprintln!("placa de vídeo «{}» não encontrada: vai a do monitor", opts.gpu);
    }
    let want = chosen.or_else(|| screen_ad.clone());
    let own = match &want {
        Some(a) if !crate::capture::same_adapter(a, &d.dev) => match device(Some(a)) {
            Ok(x) => Some(x),
            Err(e) => {
                eprintln!("não deu para usar a placa escolhida ({e:?}); vai a padrão");
                None
            }
        },
        _ => None,
    };
    let d: &D3d = own.as_ref().unwrap_or(d);
    // A janela vai sempre pelo WGC, mesmo no serviço (a Desktop Duplication só pega a tela toda).
    let mut cap = match win {
        Some(h) => {
            eprintln!("captura: só a janela «{}»", crate::sys::procs::window_title(h));
            Some(crate::capture::window_item(h)?)
        }
        None if use_dda() => None,
        None => Some(monitor_item(mon)?),
    };
    let (src_w, src_h) = match &cap {
        Some(item) => {
            let s = item.Size()?;
            (even(s.Width as u32), even(s.Height as u32))
        }
        None => {
            let (w, h) = output_size(mon)?;
            (even(w), even(h))
        }
    };
    // O tamanho e os Hz seguem quem chegou primeiro; os codecs e formatos, o que todos aceitam.
    let lead = room.guests[0].hello;
    let codecs = room.guests.iter().fold(0xFF, |m, g| m & g.hello.codecs);
    let flags = room.guests.iter().fold(0xFFFF, |m, g| m & g.hello.flags);
    // Automático: a altura da tela de quem assiste, sem passar da daqui nem do limite das opções.
    let want_h = if lead.h == 0 { src_h } else { lead.h };
    let want_h = if opts.res > 0 { want_h.min(opts.res) } else { want_h };
    let out_h = if want_h >= src_h { src_h } else { even(want_h.max(240)) };
    let out_w = even((src_w as u64 * out_h as u64 / src_h as u64) as u32);
    // Automático: o menor entre os Hz daqui e os de quem assiste (que também pode pedir menos pelo
    // menu da conexão). Um número fixo não passa dos Hz daqui nem do que quem assiste pediu.
    let guest_hz = room.guests.iter().map(|g| g.hello.hz).filter(|&z| z > 1).min().unwrap_or(60);
    let fps = if opts.fps > 0 { opts.fps.min(monitor_hz(mon)).min(guest_hz) } else { monitor_hz(mon).min(guest_hz) }.clamp(10, 240);

    let codec_opt = std::env::var("PRISMA_CODEC").unwrap_or_else(|_| opts.codec.clone());
    let wanted: Option<Codec> = match codec_opt.as_str() {
        "h264" => Some(Codec::H264),
        "hevc" => Some(Codec::Hevc),
        "av1" => Some(Codec::Av1),
        _ => None,
    };
    // Formato do vídeo, do melhor ao comum. HDR10 quando as telas estão em HDR; 4:4:4 quando quem
    // assiste pede, porque gasta mais rede; 10 bits com a tela SDR quando todos pedem. Se o NVENC
    // daqui não fizer, cai para o próximo.
    let want444 = flags & DECODES_444 != 0 && opts.allow444;
    let ten_bit = std::env::var("PRISMA_HDR10").map(|v| v != "0").unwrap_or(opts.ten_bit);
    let want_hdr = color.hdr && flags & SEES_HDR != 0 && ten_bit;
    let want_deep = !want_hdr && flags & ASKS_10 != 0 && ten_bit;
    let tries = codec_tries(want444, want_hdr, want_deep, is_nvidia(&d.dev), out_w, out_h);
    let mbps = std::env::var("PRISMA_MBPS").ok().and_then(|v| v.parse::<u32>().ok()).or((opts.mbps > 0).then_some(opts.mbps));

    // PyroWave: só pedido, com todos numa versão que o tenha e todos na rede local ou na VPN (nunca pelo
    // relé). HDR10 nas mesmas condições do NVENC; 4:4:4 quando todos pedem e o host aceita, em
    // qualquer placa (o PyroWave não depende do NVDEC).
    let downscale = out_w < src_w || out_h < src_h;
    let mut wave = None;
    if codec_opt == "pyrowave" && !room.wave_failed {
        let far: Vec<String> = room.guests.iter().filter(|g| !g.link.near()).map(|g| format!("«{}» ({})", g.name, g.link.route())).collect();
        if codecs & WAVE == 0 {
            eprintln!("PyroWave: quem assiste está numa versão sem ele; fica o automático");
        } else if !far.is_empty() {
            eprintln!("PyroWave só na rede local ou pela VPN, e {} não está: fica o automático", far.join(", "));
        } else {
            let vf = VideoFmt { hdr10: want_hdr, yuv444: flags & ASKS_444 != 0 && opts.allow444, deep: false };
            let bits = mbps.map(|m| m as u64 * 1_000_000).unwrap_or_else(|| super::wave::auto_bits(out_w, out_h, fps, vf));
            // Quando reduz resolução, o Downscale (Lanczos2) entrega já em `out_w` × `out_h`.
            let (in_w, in_h) = if downscale { (out_w, out_h) } else { (src_w, src_h) };
            match super::wave::WaveEncoder::new(d, in_w, in_h, out_w, out_h, fps, bits, vf) {
                Ok(w) => {
                    eprintln!("vídeo: {}x{} a {} quadros/s, PyroWave {}, {:.0} Mbit/s ({})", out_w, out_h, fps, super::wave::fmt_name(vf), bits as f64 / 1e6, w.name());
                    wave = Some((w, bits));
                }
                Err(e) => {
                    eprintln!("{}; fica o automático", e.message());
                    room.wave_failed = true;
                }
            }
        }
    }
    let mut made = None;
    // Teto da taxa do codificador aberto; o controle de taxa (`rate.rs`) só desce dele.
    let mut top_bits = 0u32;
    for (c, vf) in tries {
        if wave.is_some() {
            break;
        }
        // O 4:4:4 vai para o NVDEC de quem assiste, não para o Media Foundation da lista de codecs.
        if (!vf.yuv444 && codecs & codec_bit(c) == 0) || wanted.is_some_and(|w| w != c) {
            continue;
        }
        // Prioridade: menor atraso usa menos banda (quadros menores chegam antes); qualidade, mais.
        let factor: u64 = match opts.priority {
            0 => 3,
            2 => 6,
            _ => 4,
        };
        let bits = match mbps {
            Some(m) => m.min(super::NV_MAX_MBPS) * 1_000_000,
            None => (bitrate(out_w, out_h, fps, c) as u64 * factor / 2).min(150_000_000) as u32,
        };
        // O 4:4:4 leva cerca de metade a mais de dados pela mesma nitidez.
        let bits = if vf.yuv444 { (bits as u64 * 3 / 2).min(150_000_000) as u32 } else { bits };
        match LiveEncoder::open(&d.dev, c, out_w, out_h, fps, bits, vf) {
            Ok(e) => {
                let extra = fmt_extra(vf);
                eprintln!("vídeo: {}x{} a {} quadros/s, {}{}, {:.1} Mbit/s ({})", out_w, out_h, fps, codec_name(VideoCodec::Std(c)), extra, bits as f64 / 1e6, e.name());
                made = Some((e, c, vf));
                top_bits = bits;
                break;
            }
            Err(e) if vf != VideoFmt::default() => eprintln!("vídeo: {}{} recusado ({}); tentando o próximo", codec_name(VideoCodec::Std(c)), fmt_extra(vf).trim_start_matches(", "), e.message()),
            Err(_) => {}
        }
    }
    // A textura do meio recebe a captura: a do PyroWave é compartilhada com o Vulkan dele.
    // HDR10 sai em PQ de 10 bits; senão a tela em HDR vira SDR antes de codificar.
    let (mut enc, mid, codec, vf) = match (wave, made) {
        (Some((w, wave_bits)), _) => {
            top_bits = wave_bits.min(u32::MAX as u64) as u32;
            let vf = w.vf;
            if downscale {
                let fmt = if vf.hdr10 { DXGI_FORMAT_R10G10B10A2_UNORM } else { DXGI_FORMAT_B8G8R8A8_UNORM };
                let mid = bgra_texture(&d.dev, src_w, src_h, fmt)?;
                let scale = Some(Downscale::new_into(&d.dev, &mid, w.input(), src_w, src_h, out_w, out_h)?);
                (Coder::Wave { enc: w, scale, scaled: false }, mid, VideoCodec::Wave, vf)
            } else {
                let mid = w.input().clone();
                (Coder::Wave { enc: w, scale: None, scaled: false }, mid, VideoCodec::Wave, vf)
            }
        }
        (None, Some((e, c, vf))) => {
            let fmt = if vf.hdr10 { DXGI_FORMAT_R10G10B10A2_UNORM } else { DXGI_FORMAT_B8G8R8A8_UNORM };
            let mid = bgra_texture(&d.dev, src_w, src_h, fmt)?;
            let out_fmt = if vf.yuv444 {
                ConvOut::Ayuv
            } else if vf.hdr10 {
                ConvOut::P010
            } else if vf.deep {
                ConvOut::P010Sdr
            } else {
                ConvOut::Nv12
            };
            let scale = if downscale {
                Some(Downscale::new(&d.dev, &mid, src_w, src_h, out_w, out_h, fmt)?)
            } else {
                None
            };
            let (in_tex, cw, ch) = match &scale {
                Some(s) => (s.output(), out_w, out_h),
                None => (&mid, src_w, src_h),
            };
            let conv = Prep::new(&d.dev, &d.ctx, in_tex, cw, ch, out_w, out_h, fps, out_fmt)?;
            (Coder::Nv { enc: e, conv, scale, last_tex: None }, mid, VideoCodec::Std(c), vf)
        }
        (None, None) => return Err(Error::new(E_FAIL, "nenhum codec em comum com quem assiste")),
    };
    // Na Desktop Duplication, a conversão de cor e o cursor ficam com ela.
    let tone = if color.hdr && cap.is_some() { Some(ToneMap::new(&d.dev, &mid, vf.hdr10, color.white_nits)?) } else { None };

    let priority = opts.priority;
    // Desktop Duplication com a tela noutra placa: a captura fica lá, com a sua textura.
    let mut cross: Option<(D3d, ID3D11Texture2D, super::screen::CrossCopy)> = None;
    let mut cap = match cap.take() {
        Some(item) => {
            let fmt = if color.hdr { DirectXPixelFormat::R16G16B16A16Float } else { DirectXPixelFormat::B8G8R8A8UIntNormalized };
            let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&d.rt, fmt, 2, item.Size()?)?;
            let event = CreateEventW(None, false, false, None)?;
            let ev = event.0 as isize;
            let token = pool.FrameArrived(&TypedEventHandler::new(move |_, _| {
                let _ = SetEvent(HANDLE(ev as *mut _));
                Ok(())
            }))?;
            let capture = pool.CreateCaptureSession(&item)?;
            let _ = capture.SetIsCursorCaptureEnabled(!local_cursor(&room.guests));
            let _ = capture.SetIsBorderRequired(false);
            let _ = capture.SetMinUpdateInterval(windows::Foundation::TimeSpan { Duration: 10_000_000 / fps as i64 });
            capture.StartCapture()?;
            Cap::Wgc { item, pool: Some((pool, capture, event, token)) }
        }
        None => {
            let fmt = if vf.hdr10 { DXGI_FORMAT_R10G10B10A2_UNORM } else { DXGI_FORMAT_B8G8R8A8_UNORM };
            if let Some(a) = screen_ad.as_ref().filter(|a| !crate::capture::same_adapter(a, &d.dev)) {
                let cd = device(Some(a))?;
                let cm = bgra_texture(&cd.dev, src_w, src_h, fmt)?;
                let cc = super::screen::CrossCopy::new(&cd, d, fmt, src_w, src_h)?;
                eprintln!(
                    "captura: a tela é de outra placa; {}",
                    if cc.is_zero_copy() { "compartilhamento DXGI direto entre GPUs (zero-copy)" } else { "staging ping-pong assíncrono entre GPUs" }
                );
                cross = Some((cd, cm, cc));
            }
            let x = match &cross {
                Some((cd, cm, _)) => super::screen::Dda::new(cd, mon, color.hdr, color.white_nits, cm, vf.hdr10, src_w, src_h)?,
                None => super::screen::Dda::new(d, mon, color.hdr, color.white_nits, &mid, vf.hdr10, src_w, src_h)?,
            };
            eprintln!("captura: Desktop Duplication, área de trabalho «{}»", x.desk_name);
            let mut x = Box::new(x);
            x.draw_cursor = !local_cursor(&room.guests);
            Cap::Dda(x)
        }
    };
    let mut fed_at = Instant::now() - Duration::from_secs(1);
    let mut due = 0i64;
    let mut was_secure = false;
    // Cursor local: o formato vai à parte para quem pediu, e com todos pedindo sai do vídeo.
    let mut pointer = super::pointer::Sender::default();
    pointer.scale = Some(out_h as f64 / src_h as f64);
    let mut grab = super::pointer::Grab::default();
    let mut cursor_out = local_cursor(&room.guests);
    if cursor_out {
        eprintln!("cursor: fora do vídeo, desenhado por quem assiste");
    }
    // Tamanho novo da janela compartilhada e desde quando.
    let mut resize: Option<((u32, u32), Instant)> = None;
    let mut first_size: Option<(u32, u32)> = None;

    // Som para quem tem a permissão. Mesmo PC: tira o som da janela que assiste.
    // Fora da rede local, quem decodifica Opus recebe o som em Opus (e 5.1/7.1 se SURROUND_OK).
    let hearing = |guests: &[Guest]| -> Vec<AudioTarget> {
        guests
            .iter()
            .filter(|g| g.perms & SOUND != 0)
            .map(|g| AudioTarget {
                link: g.link.clone(),
                opus: g.hello.flags & OPUS_OK != 0 && !g.link.near(),
                surround: g.hello.flags & SURROUND_OK != 0,
            })
            .collect()
    };
    let audio_links = Arc::new(Mutex::new(hearing(&room.guests)));
    let exclude = room.guests.iter().find(|g| g.link.same_pc() && g.hello.pid != 0).map(|g| g.hello.pid);
    let stop_audio = Arc::new(AtomicBool::new(false));
    let audio_thread = {
        let (l, stop) = (audio_links.clone(), stop_audio.clone());
        std::thread::Builder::new().name("compartilhar-som".into()).spawn(move || audio_multi(l, exclude, stop)).ok()
    };
    // Evento dedicado sincronizado (`WakeHandle`) para socket/input + comandos SHM (sem use-after-close).
    let io_wake = CreateEventW(None, false, false, None).ok().map(super::link::WakeHandle::new);
    for g in &mut room.guests {
        g.input = (g.perms & (KEYBOARD | MOUSE) != 0).then(|| Injector::new(mon, g.perms).with_window(win));
        g.heard = Instant::now();
        g.link.attach_wakeup(io_wake.clone());
    }

    let mut out = Vec::with_capacity(MTU);
    let mut buf = vec![0u8; 2048];
    let info = |perms: u8| Msg::Info { codec, w: out_w, h: out_h, fps, perms, recover: enc.recovers(), hdr10: vf.hdr10, yuv444: vf.yuv444, priority, deep: vf.deep };
    let infos: Vec<Vec<u8>> = (0..=255u8).map(|p| {
        let mut b = Vec::new();
        write(&mut b, &info(p));
        b
    }).collect();
    // Quadros enviados há pouco, com a hora de cada um, para invalidar os que se perderam.
    let mut sent: VecDeque<(u32, i64)> = VecDeque::new();
    // Controle de taxa Kalman GCC + planejador Dual-Tier Co-op.
    let mut rates: HashMap<String, super::rate::Rate> = HashMap::new();
    let mut coop = super::rate::CoopTierPlanner::new();
    let mut sec_tier: Option<SecondaryTier> = None;
    let mut sec_tier_failed = false;
    let mut guest_tiers: HashMap<String, super::rate::GuestTier> = HashMap::new();
    let mut applied = top_bits;
    let mut sec_applied = (top_bits / 3).max(1_500_000);
    let mut tel_at = Instant::now();
    // Voz do convidado: tenta VB-CABLE primeiro; sem ele e com `direct_voice`, toca direto com exclusão de eco.
    let mut cable: Option<Option<super::mic::Cable>> = None;
    let born = Instant::now();
    for g in &room.guests {
        g.link.send(&infos[g.perms as usize]);
    }

    let interval = 10_000_000i64 / fps as i64;
    // Quadros dados ao codificador; o ritmo constante só repete depois do primeiro.
    let mut fed = 0u32;
    let mut pending: Option<i64> = None;
    let mut last_was_repeat = false;
    let mut pkts: Vec<Pkt> = Vec::new();
    let slab_pool = super::fec::SlabPool::new(8, 128 * 1024, 128);
    let pacer = super::pace::Pacer::with_pool(slab_pool);
    let mut fec_arena = super::fec::TxArena::default();
    let mut wave_slabs: Vec<(i64, u32, usize, super::fec::PacketSlab)> = Vec::new();
    // Retângulo do monitor ou janela capturada, para mapear o cursor no mapa de ROI QP.
    let mut cap_rect: RECT = if let Some(h) = win {
        let mut r = RECT::default();
        let _ = GetWindowRect(h, &mut r);
        r
    } else {
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut mi);
        mi.rcMonitor
    };
    let mid_fmt = if vf.hdr10 { DXGI_FORMAT_R10G10B10A2_UNORM } else { DXGI_FORMAT_B8G8R8A8_UNORM };
    // PyroWave pedido: se o caminho de alguém sair da rede local ou da VPN (ou voltar), o vídeo
    // recomeça com o codec que cabe.
    let wave_asked = codec_opt == "pyrowave" && !room.wave_failed;
    // A contagem continua de uma sessão para a outra: quem assiste descarta quadro "velho".
    let mut frame_id = room.frame_id;
    let mut result = End::Gone;
    let mut failed = None;
    // Intervalos entre quadros dados ao codificador, para o registro no fim.
    let mut fed_gaps: Vec<i64> = Vec::new();
    let mut captured = 0u32;
    let mut pad_msgs: Vec<PadMsg> = Vec::new();
    let mut info_tick = Instant::now();

    let mut room_names = String::from("\u{0}");
    let mut room_at = Instant::now() - Duration::from_secs(10);
    // Uso da GPU daqui, lido só enquanto alguém com o medidor detalhado pede.
    let gpu_use = crate::sys::gpuuse::Watch::default();
    let mut room_count = usize::MAX;
    let mut constant = asks_constant(&room.guests);
    eprintln!("ritmo: {}, pedido por quem assiste", pace_name(constant));
    let _ = std::fs::remove_file(commands_path());
    'run: loop {
        // Expira controles virtuais suspensos que passaram da janela de reconexão de 8 s.
        if !room.suspended.is_empty() {
            let before = room.suspended.len();
            room.suspended.retain(|_, (_, at)| at.elapsed() < Duration::from_secs(8));
            if room.suspended.len() != before {
                write_pads(room);
            }
        }
        // Comandos ao vivo da página (SHM `cmd_ev` / fallback arquivo): executam imediatamente no wakeup,
        // sem esperar o temporizador de 1 s.
        let mut cmd_pads_dirty = false;
        for (cmd, key, perms) in take_commands() {
            let Some(g) = room.guests.iter_mut().find(|g| g.key() == key) else { continue };
            match (cmd.as_str(), perms) {
                ("desconectar", _) => {
                    eprintln!("«{}» desconectado por este PC", g.name);
                    write(&mut out, &Msg::Bye);
                    g.link.send(&out);
                    g.link.send(&out);
                    g.explicit_bye = true;
                    g.gone = true;
                }
                ("acesso", Some(p)) if p != g.perms => {
                    let old = g.perms;
                    eprintln!("«{}» agora: {}", g.name, perms_text(p));
                    super::notice("Acesso de «{}» mudou na hora", &g.name);
                    g.perms = p;
                    if p & PAD == 0 {
                        cmd_pads_dirty |= unplug_guest_pads(g, PAD_NO_PERMISSION, &mut out);
                    }
                    if let Some(inj) = &mut g.input {
                        inj.release();
                    }
                    g.input = (p & (KEYBOARD | MOUSE) != 0).then(|| Injector::new(mon, p).with_window(win));
                    g.link.send(&infos[p as usize]);
                    *audio_links.lock().unwrap() = hearing(&room.guests);
                    room_count = usize::MAX;
                    if (old ^ p) & (PAD | MOUSE | KEYBOARD) != 0 {
                        cmd_pads_dirty = true;
                    }
                }
                _ => {}
            }
        }
        if cmd_pads_dirty {
            write_pads(room);
        }
        // A lista da sala, para a página: na hora quando alguém entra ou sai, e a cada segundo
        // pelo caminho, que muda (relé, direto) e custa uma consulta à conexão.
        if room.guests.len() != room_count || room_at.elapsed() > Duration::from_secs(1) {
            room_at = Instant::now();
            room_count = room.guests.len();
            let names: String = room.guests.iter().map(|g| format!("{}\t{}\t{}\t{}\n", g.key(), g.perms, g.link.route(), g.name)).collect();
            if names != room_names {
                write_room(&names);
                room_names = names;
            }
            // O ritmo segue o que pede quem lidera a sala, sem recomeçar o vídeo.
            if constant != asks_constant(&room.guests) {
                constant = !constant;
                eprintln!("ritmo: {}, pedido por quem assiste", pace_name(constant));
            }
            // As opções da página valem na hora: o que o vídeo usa recomeça a transmissão (um
            // quadro-chave); mouse e teclado mudam aqui; o som se ajusta sozinho.
            let fresh = room_opts();
            if fresh != opts {
                super::notice("Opções do host aplicadas na conexão", "");
                room.gpu.follow(fresh.gpu_max);
                hdr_off.sync(&room.guests, fresh.hdr_off);
                if fresh.video_differs(&opts) {
                    eprintln!("opções do vídeo mudaram: recomeçando");
                    result = End::Again;
                    break 'run;
                }
                for g in &mut room.guests {
                    if let Some(inj) = &mut g.input {
                        inj.rules(&fresh);
                    }
                }
                if fresh.pad_mode != opts.pad_mode && fresh.pad_mode == "jogo" {
                    room.game_checked = Instant::now() - Duration::from_secs(10);
                }
                opts = fresh;
            }
            if win.is_some_and(|h| !IsWindow(Some(h)).as_bool()) {
                result = window_closed(room);
                break 'run;
            }
            if wave_asked {
                let fit = room.guests.iter().all(|g| g.hello.codecs & WAVE != 0 && g.link.near());
                if fit != (codec == VideoCodec::Wave) {
                    eprintln!("{}", if fit { "todos na rede local ou na VPN: o vídeo volta ao PyroWave" } else { "alguém saiu da rede local ou da VPN: o vídeo sai do PyroWave" });
                    result = End::Again;
                    break 'run;
                }
            }
        }
        // Jogo que prende o cursor na janela: a seta daqui sairia da borda, então volta ao vídeo.
        let local = local_cursor(&room.guests) && !super::pointer::clipped();
        if local != cursor_out {
            cursor_out = local;
            eprintln!("cursor: {}", if local { "fora do vídeo, desenhado por quem assiste" } else { "de volta ao vídeo" });
            match &mut cap {
                // shortcut: no WGC, com a tela parada, o último quadro fica com o cursor até a tela
                // mudar; a troca no meio da sessão é rara (alguém entra, sai ou muda a opção).
                Cap::Wgc { pool: Some((_, session, ..)), .. } => {
                    let _ = session.SetIsCursorCaptureEnabled(!local);
                }
                Cap::Wgc { .. } => {}
                Cap::Dda(x) => {
                    x.draw_cursor = !local;
                    // Monta a imagem de novo, com ou sem o cursor.
                    pending = Some(now());
                }
            }
        }
        if room.guests.iter().any(|g| g.hello.flags & LOCAL_CURSOR != 0) {
            match &cap {
                Cap::Wgc { .. } => {
                    if local {
                        pointer.read_system();
                    }
                }
                Cap::Dda(x) => {
                    if x.cursor_shapes != pointer.seen {
                        pointer.seen = x.cursor_shapes;
                        if let Some(s) = &x.shape {
                            pointer.set_shape(s);
                        }
                    }
                    pointer.set_visible(x.cursor_visible);
                    if local {
                        pointer.read_standard();
                    }
                }
            }
            if let Some(pk) = pointer.due(local) {
                for g in room.guests.iter().filter(|g| g.hello.flags & LOCAL_CURSOR != 0) {
                    for p in &pk {
                        g.link.send(p);
                    }
                }
            }
        }
        if room.guests.iter().any(|g| g.hello.flags & RELATIVE_MOUSE != 0) {
            let hidden = match &cap {
                Cap::Wgc { .. } => !super::pointer::showing(),
                Cap::Dda(x) => !x.cursor_visible,
            };
            let held = super::pointer::clipped() || super::pointer::front_fullscreen();
            if let Some((relative, times)) = grab.due(hidden && held, Instant::now()) {
                if times == 2 {
                    eprintln!("mouse: {}", if relative { "relativo (o jogo escondeu e prendeu o cursor)" } else { "absoluto" });
                }
                let mut pk = Vec::new();
                write(&mut pk, &Msg::Mouse { relative });
                for g in room.guests.iter().filter(|g| g.hello.flags & RELATIVE_MOUSE != 0) {
                    for _ in 0..times {
                        g.link.send(&pk);
                    }
                }
            }
        }
        let secure = match &cap {
            Cap::Wgc { pool, .. } => {
                if let Some((_, _, event, _)) = pool {
                    // Multiplexação de eventos Win32: acorda imediatamente no quadro WGC, datagrama
                    // de rede/input ou comando IPC sem polling de 1 ms.
                    let mut handles = [*event; 3];
                    let mut hlen = 1usize;
                    if let Some(io) = io_wake.as_ref().and_then(|w| w.handle()) {
                        handles[hlen] = io;
                        hlen += 1;
                    }
                    if let Some(cmd_ev) = super::ipc::global().and_then(|s| s.cmd_event()) {
                        handles[hlen] = cmd_ev;
                        hlen += 1;
                    }
                    let _ = WaitForMultipleObjects(&handles[..hlen], false, 4);
                }
                false
            }
            Cap::Dda(x) => x.secure,
        };
        if secure != was_secure {
            was_secure = secure;
            eprintln!("{}", if secure { "tela segura do Windows (UAC, bloqueio ou PIN)" } else { "de volta à área de trabalho" });
        }
        // Quem chegou entra; se o vídeo atual não serve para ela, recomeça com todo mundo.
        if let Some(rx) = joins {
            while let Ok(j) = rx.try_recv() {
                if room.guests.len() >= max_guests() {
                    eprintln!("«{}» não entrou: a sala já tem {} pessoas (PRISMA_GUESTS)", j.name, room.guests.len());
                    write(&mut out, &Msg::Bye);
                    j.link.send(&out);
                    continue;
                }
                eprintln!("chegou «{}»: tela {}x{} a {} Hz, {} ({})", j.name, j.hello.w, j.hello.h, j.hello.hz, perms_text(j.perms), j.link.route());
                let echo = j.link.same_pc() && exclude.is_none() && j.perms & SOUND != 0;
                let ok = fits(&j.hello, codec, vf) && (codec != VideoCodec::Wave || j.link.near()) && !echo;
                let mut g = Guest::new(j);
                g.link.attach_wakeup(io_wake.clone());
                // Reconexão rápida: devolve controles virtuais ViGEm preservados na janela de 8 s.
                if let Some((saved_pads, at)) = room.suspended.remove(g.key()) {
                    if at.elapsed() < Duration::from_secs(8) {
                        g.pads = saved_pads;
                        eprintln!("reconexão rápida: controles virtuais de «{}» preservados", g.name);
                    }
                }
                if ok {
                    g.input = (g.perms & (KEYBOARD | MOUSE) != 0).then(|| Injector::new(mon, g.perms).with_window(win));
                    g.link.send(&infos[g.perms as usize]);
                    enc.force_key();
                    room.guests.push(g);
                    hdr_off.sync(&room.guests, opts.hdr_off);
                    *audio_links.lock().unwrap() = hearing(&room.guests);
                } else {
                    room.guests.push(g);
                    result = End::Again;
                    break 'run;
                }
            }
        }
        // Texto copiado no host vai para quem tem a permissão (duas vezes, contra perda).
        if room.clip.is_none() && room.guests.iter().any(|g| g.perms & COPY != 0) {
            room.clip = Some(super::clip::start());
        }
        if let Some(c) = &room.clip {
            while let Ok(t) = c.changed.try_recv() {
                room.clip_id = room.clip_id.wrapping_add(1);
                let pk = super::clip::packets(&t, room.clip_id);
                for g in room.guests.iter().filter(|g| g.perms & COPY != 0) {
                    for p in pk.iter().chain(pk.iter()) {
                        g.link.send(p);
                    }
                }
            }
            while let Ok(b) = c.rich.try_recv() {
                room.clip_id = room.clip_id.wrapping_add(1);
                for g in room.guests.iter_mut().filter(|g| g.perms & COPY != 0) {
                    g.rich.offer(room.clip_id, b.clone(), &*g.link);
                }
            }
            let now = Instant::now();
            for g in room.guests.iter_mut().filter(|g| g.perms & COPY != 0) {
                g.rich.tick(&*g.link, now);
            }
        }
        // O que cada pessoa mandou.
        for (gi, g) in room.guests.iter_mut().enumerate() {
            loop {
                match g.link.recv(&mut buf, Duration::ZERO) {
                    Poll::Got(n) => {
                        let Some(m) = read(&buf[..n]) else { continue };
                        if let Some(h) = Hello::from_msg(&m) {
                            // Reabriu, ou pediu outros quadros por segundo: recomeça com a tela nova
                            // dela. A mesma descrição repetida (contra perda) não recomeça de novo.
                            let same = (h.w, h.h, h.hz, h.codecs, h.flags, h.pid) == (g.hello.w, g.hello.h, g.hello.hz, g.hello.codecs, g.hello.flags, g.hello.pid);
                            g.heard = Instant::now();
                            if same {
                                // Talvez a descrição do vídeo não tenha chegado: vai de novo.
                                g.link.send(&infos[g.perms as usize]);
                                continue;
                            }
                            if only_pace_changed(&h, &g.hello) {
                                if (h.flags ^ g.hello.flags) & CONSTANT != 0 {
                                    super::notice("«{}» mudou o ritmo dos quadros", &g.name);
                                }
                                g.hello = h;
                                // O ritmo novo vale já na próxima volta, sem esperar o segundo.
                                room_at = Instant::now() - Duration::from_secs(10);
                                continue;
                            }
                            // Pediu outros quadros por segundo ou o 4:4:4: avisa aqui o que mudou.
                            if h.hz != g.hello.hz && h.w == g.hello.w && h.h == g.hello.h {
                                super::notice("«{}» mudou os quadros por segundo", &g.name);
                            } else if (h.flags ^ g.hello.flags) & ASKS_444 != 0 {
                                super::notice("«{}» mudou o pedido de 4:4:4", &g.name);
                            } else if (h.flags ^ g.hello.flags) & ASKS_10 != 0 {
                                super::notice("«{}» mudou o pedido de 10 bits", &g.name);
                            }
                            g.hello = h;
                            result = End::Again;
                            break 'run;
                        }
                        g.heard = Instant::now();
                        let g_is_sec = sec_tier.is_some() && guest_tiers.get(g.key()).copied() == Some(super::rate::GuestTier::Secondary);
                        match m {
                            Msg::Ping { t, gpu } => g.send(&Msg::Pong { t, host: now(), gpu: if gpu { gpu_use.get() } else { None } }, &mut out),
                            Msg::KeyReq => {
                                if g_is_sec {
                                    if let Some(st) = &sec_tier {
                                        st.enc.force_key();
                                    }
                                } else {
                                    enc.force_key();
                                }
                            }
                            Msg::Loss { permille } => g.loss = permille.min(1000),
                            Msg::Nack { frame } => {
                                if g_is_sec {
                                    if let Some(st) = &sec_tier {
                                        st.enc.force_key();
                                    }
                                } else {
                                    // Para de usar o quadro perdido e os enviados depois dele, que dependiam dele.
                                    let mut ok = false;
                                    let mut gone = 0;
                                    for &(id, pts) in sent.iter() {
                                        if id == frame || (id.wrapping_sub(frame) as i32) > 0 {
                                            gone += 1;
                                            ok = enc.invalidate(pts) || ok;
                                        }
                                    }
                                    // Sem como invalidar, ou perda antiga demais: quadro-chave.
                                    if !ok || gone == 0 || gone > 16 {
                                        enc.force_key();
                                    }
                                }
                            }
                            Msg::Rate(mut r) if top_bits > 0 => {
                                // O Meter conta também os pedaços que o FEC refez; a perda de rede de verdade vem no Loss.
                                r.loss_pm = r.loss_pm.max(g.loss);
                                let t = born.elapsed().as_millis() as i64;
                                rates.entry(g.key().to_string()).or_insert_with(|| super::rate::Rate::new(top_bits)).feedback(r, t);
                            }
                            Msg::Input { first, events } => {
                                // Na tela segura, só quem tem a permissão de sistema.
                                if let Some(inj) = g.input.as_mut().filter(|_| !secure || g.perms & SYSTEM != 0) {
                                    GUEST_INPUT_MS.store(ms_now(), Ordering::Relaxed);
                                    inj.apply(first, events);
                                }
                            }
                            Msg::Clip { id, part, parts, data } if g.perms & COPY != 0 => {
                                if let (Some(c), Some(t)) = (&room.clip, g.clip_in.add(id, part, parts, data)) {
                                    let _ = c.set.send(t);
                                }
                            }
                            m @ (Msg::ClipOffer { .. } | Msg::ClipWant { .. } | Msg::ClipData { .. }) if g.perms & COPY != 0 => {
                                if let Some(c) = &room.clip {
                                    if let Some(b) = g.rich.on(&m, &*g.link) {
                                        let _ = c.set_rich.send(b);
                                    }
                                }
                            }
                            Msg::Sas => {
                                if g.perms & SYSTEM == 0 {
                                    eprintln!("Ctrl+Alt+Del de «{}» recusado: sem a permissão de sistema", g.name);
                                } else {
                                    #[cfg(feature = "stream")]
                                    super::service::request_sas(&g.name);
                                    #[cfg(not(feature = "stream"))]
                                    eprintln!("Ctrl+Alt+Del só existe com o serviço");
                                }
                            }
                            Msg::Pad { pad, seq, on, state } => pad_msgs.push(PadMsg { guest: gi, pad, seq, on, state }),
                            Msg::Mic(data) if g.perms & MIC != 0 => {
                                let c = cable.get_or_insert_with(|| {
                                    let c = super::mic::Cable::open_with_fallback(opts.direct_voice);
                                    if let Some(ref cab) = c {
                                        if cab.is_direct() {
                                            DIRECT_VOICE_ACTIVE.store(true, Ordering::Release);
                                        }
                                    } else {
                                        eprintln!("microfone de «{}»: o VB-CABLE não está instalado neste PC", g.name);
                                    }
                                    c
                                });
                                if let Some(c) = c {
                                    c.push(g.key(), data);
                                }
                            }
                            Msg::Resume { .. } => {
                                // Reconexão rápida confirmada: reenvia descrição e força quadro-chave.
                                g.link.send(&infos[g.perms as usize]);
                                enc.force_key();
                                if let Some((saved_pads, at)) = room.suspended.remove(g.key()) {
                                    if at.elapsed() < Duration::from_secs(8) {
                                        g.pads = saved_pads;
                                    }
                                }
                            }
                            Msg::Bye => {
                                g.explicit_bye = true;
                                g.gone = true;
                                break;
                            }
                            _ => {}
                        }
                    }
                    Poll::Stranger(n, from) => {
                        // Outro chegou pelo UDP: passa a vez para ele.
                        if let Some(h) = read(&buf[..n]).as_ref().and_then(Hello::from_msg) {
                            result = End::Stranger(h, from);
                            break 'run;
                        }
                    }
                    Poll::Empty => break,
                    Poll::Closed => {
                        g.gone = true;
                        break;
                    }
                }
            }
            if g.heard.elapsed() > SILENCE {
                g.gone = true;
            }
        }
        // Controle de taxa Kalman GCC + isolamento Dual-Tier Co-op.
        let t_now_ms = born.elapsed().as_millis() as i64;
        let min_bits = (top_bits / 6).max(1_000_000).min(top_bits);
        let prev_tiers = guest_tiers.clone();
        let plan = if opts.dual_tier && room.guests.len() > 1 && top_bits > 0 {
            let samples: Vec<super::rate::GuestLinkSample> = room
                .guests
                .iter()
                .map(|g| {
                    let r = rates.get(g.key());
                    super::rate::GuestLinkSample {
                        id: g.tier_id,
                        rate_bps: r.map_or(top_bits, |r| r.current()),
                        delay_ms: r.map_or(0.0, |r| r.delay_ms()),
                        loss_pm: r.map_or(g.loss as f32, |r| r.loss_pm()),
                        gradient_ms_s: r.map_or(0.0, |r| r.gradient_ms_per_sec()),
                        relayed: g.link.is_relayed(),
                    }
                })
                .collect();
            let p = coop.update(&samples, top_bits, min_bits, t_now_ms);
            guest_tiers.clear();
            for g in &room.guests {
                guest_tiers.insert(g.key().to_string(), coop.tier_of(g.tier_id));
            }
            p
        } else {
            guest_tiers.clear();
            let want = rates.values().map(|r| r.current()).min().unwrap_or(top_bits);
            super::rate::CoopPlan { primary_bps: want, secondary_bps: min_bits, primary_count: room.guests.len(), secondary_count: 0 }
        };
        if plan.primary_bps != applied && plan.primary_bps > 0 {
            let _ = enc.set_bitrate(plan.primary_bps);
            applied = plan.primary_bps;
        }
        if plan.has_secondary() {
            sec_applied = plan.secondary_bps;
            if let VideoCodec::Std(std_c) = codec {
                let mut newly_opened = false;
                if sec_tier.is_none() && !sec_tier_failed {
                    match SecondaryTier::open(d, &mid, src_w, src_h, out_w, out_h, fps, std_c, plan.secondary_bps, mid_fmt, vf.hdr10) {
                        Some(st) => {
                            sec_tier = Some(st);
                            newly_opened = true;
                        }
                        None => sec_tier_failed = true,
                    }
                }
                if let Some(st) = &mut sec_tier {
                    let mut sec_info = Vec::new();
                    let mut need_sec_key = false;
                    let mut need_pri_key = false;
                    for g in &room.guests {
                        let cur_t = guest_tiers.get(g.key()).copied().unwrap_or(super::rate::GuestTier::Primary);
                        let old_t = prev_tiers.get(g.key()).copied().unwrap_or(super::rate::GuestTier::Primary);
                        if cur_t == super::rate::GuestTier::Secondary && (newly_opened || old_t != super::rate::GuestTier::Secondary) {
                            write(
                                &mut sec_info,
                                &Msg::Info {
                                    codec: VideoCodec::Std(st.codec),
                                    w: st.w,
                                    h: st.h,
                                    fps: st.fps,
                                    perms: g.perms,
                                    recover: st.enc.recovers(),
                                    hdr10: st.hdr10,
                                    yuv444: false,
                                    priority: 0,
                                    deep: false,
                                },
                            );
                            g.link.send(&sec_info);
                            need_sec_key = true;
                        } else if cur_t == super::rate::GuestTier::Primary && old_t == super::rate::GuestTier::Secondary {
                            g.link.send(&infos[g.perms as usize]);
                            need_pri_key = true;
                        }
                    }
                    if need_sec_key {
                        st.enc.force_key();
                    }
                    if need_pri_key {
                        enc.force_key();
                    }
                    st.set_bitrate(plan.secondary_bps);
                }
            }
        } else if sec_tier.is_some() {
            sec_tier = None;
            for g in &room.guests {
                g.link.send(&infos[g.perms as usize]);
            }
            enc.force_key();
        }
        // Publica telemetria ao vivo a 60 Hz na memória compartilhada (zero disco).
        if tel_at.elapsed() >= Duration::from_millis(16) {
            tel_at = Instant::now();
            if let Some(shm) = super::ipc::global() {
                let max_loss = room.guests.iter().map(|g| g.loss).max().unwrap_or(0);
                let max_delay_us = rates.values().map(|r| (r.delay_ms().max(0.0) * 1000.0) as u32).max().unwrap_or(0);
                shm.write_host_telemetry(
                    fps.saturating_mul(10),
                    applied / 1000,
                    max_delay_us,
                    max_loss,
                    room.guests.len().min(255) as u8,
                    plan.secondary_count.min(255) as u8,
                );
            }
        }
        let repeat = info_tick.elapsed() > Duration::from_secs(2);
        if repeat {
            info_tick = Instant::now();
        }
        pads_tick(room, opts.pad_mode == "jogo", &mut out, repeat);
        let mut pads_dirty = false;
        for m in pad_msgs.drain(..) {
            pads_dirty |= pad_msg(room, m, &mut out);
        }
        if room.guests.iter().any(|g| g.gone) {
            for g in room.guests.iter_mut().filter(|g| g.gone) {
                // Desvincula o handle `io_wake` antes de descartar o convidado.
                g.link.attach_wakeup(None);
                // Queda abrupta com FAST_RECONNECT: neutraliza entradas e mantém controles ViGEm vivos por 8 s.
                let keep_pads = !g.explicit_bye && g.hello.flags & FAST_RECONNECT != 0 && g.pads.iter().any(Option::is_some);
                if keep_pads {
                    let mut saved = std::mem::take(&mut g.pads);
                    for s in saved.iter_mut().flatten() {
                        s.dev.update(&PadState::default());
                        s.idle = true;
                    }
                    room.suspended.insert(g.key().to_string(), (saved, Instant::now()));
                    eprintln!("«{}» desconectou inesperadamente; preservando controles por 8 s para reconexão rápida", g.name);
                } else if g.pads.iter().any(Option::is_some) {
                    pads_dirty = true;
                }
                if let Some(inj) = &mut g.input {
                    inj.release();
                }
                eprintln!("«{}» saiu", g.name);
            }
            room.guests.retain(|g| !g.gone);
            rates.retain(|k, _| room.guests.iter().any(|g| g.key() == k));
            *audio_links.lock().unwrap() = hearing(&room.guests);
            if room.guests.is_empty() {
                write_pads(room);
                break;
            }
            hdr_off.sync(&room.guests, opts.hdr_off);
        }
        if pads_dirty {
            write_pads(room);
        }

        let mut changed = false;
        // O mesmo vídeo para todo mundo, em pedaços que cabem no caminho mais estreito.
        let room_mtu = room.guests.iter().map(|g| g.link.mtu()).min().unwrap_or(MTU);
        // O PyroWave fica sem FEC: só sai na rede local, e os pedaços críticos já vão duas vezes.
        let fec_on = codec != VideoCodec::Wave && room.guests.iter().any(Guest::wants_fec);
        let space = room_mtu - VIDEO_HEAD - if fec_on { super::fec::EXTRA } else { 0 };
        // Atualiza foco ROI (posição do cursor normalizada + faixas HUD) para NVENC/AMF.
        if opts.roi_boost {
            if let Some(h) = win {
                let _ = GetWindowRect(h, &mut cap_rect);
            }
            let mut pt = POINT::default();
            if GetCursorPos(&mut pt).is_ok() {
                let rw = (cap_rect.right - cap_rect.left).max(1) as f32;
                let rh = (cap_rect.bottom - cap_rect.top).max(1) as f32;
                let fx = ((pt.x - cap_rect.left) as f32 / rw).clamp(0.0, 1.0);
                let fy = ((pt.y - cap_rect.top) as f32 / rh).clamp(0.0, 1.0);
                enc.set_roi(Some(RoiFocus { x: fx, y: fy, hud_boost: true }));
            }
        } else {
            enc.set_roi(None);
        }
        let mut feed_pts_sec: Option<i64> = None;
        let step = (|| -> Result<()> {
            let pool = match &mut cap {
                Cap::Wgc { pool: Some((pool, ..)), .. } => pool,
                Cap::Wgc { .. } => return Ok(()),
                Cap::Dda(x) => {
                    match x.poll(&mid)? {
                        super::screen::Got::Frame(pts) => {
                            captured += 1;
                            pending = Some(pts)
                        }
                        super::screen::Got::Changed => changed = true,
                        super::screen::Got::Nothing => {}
                    }
                    enc.pump_pkts(&mut pkts)?;
                    let t = now();
                    if enc.ready() && time_to_feed(t, due, interval, pending.is_some(), constant && fed > 0, last_was_repeat) {
                        due = next_due(t, due, interval);
                        if fed_gaps.len() < GAPS_KEPT {
                            fed_gaps.push(fed_at.elapsed().as_nanos() as i64 / 100);
                        }
                        fed_at = Instant::now();
                        let fresh = pending.is_some();
                        last_was_repeat = !fresh;
                        let pts = match pending.take() {
                            Some(pts) => {
                                match &cross {
                                    Some((cd, cm, cc)) => {
                                        x.compose(cm)?;
                                        cc.copy(cd, cm, d, &mid)?;
                                    }
                                    None => x.compose(&mid)?,
                                }
                                pts
                            }
                            None => now(),
                        };
                        if matches!(enc, Coder::Wave { .. }) {
                            let mut slab = pacer.take_slab();
                            let fid = frame_id;
                            frame_id = frame_id.wrapping_add(1);
                            if let Some(crit) = enc.feed_wave_slab(&d.ctx, pts, fresh, space, fid, &mut slab)? {
                                wave_slabs.push((pts, fid, crit, slab));
                            }
                        } else {
                            enc.feed_nv(&d.ctx, pts, fresh)?;
                            feed_pts_sec = Some(pts);
                        }
                        fed += 1;
                    }
                    return Ok(());
                }
            };
            let mut newest = None;
            while let Ok(f) = pool.TryGetNextFrame() {
                let pts = f.SystemRelativeTime()?.Duration;
                captured += 1;
                if let Some((old, _)) = newest.replace((f, pts)) {
                    let _ = old.Close();
                }
            }
            if let Some((f, pts)) = newest {
                if win.is_some() {
                    let cs = f.ContentSize()?;
                    let now_size = (even(cs.Width.max(0) as u32), even(cs.Height.max(0) as u32));
                    let base = *first_size.get_or_insert(now_size);
                    if now_size == base || now_size.0 < 16 || now_size.1 < 16 {
                        resize = None;
                    } else if resize.is_none_or(|(s, _)| s != now_size) {
                        resize = Some((now_size, Instant::now()));
                    }
                }
                let access: IDirect3DDxgiInterfaceAccess = f.Surface()?.cast()?;
                let tex: ID3D11Texture2D = access.GetInterface()?;
                if let Some(t) = &tone {
                    t.draw(&d.ctx, &d.dev, &tex, src_w, src_h)?;
                } else {
                    let bx = D3D11_BOX { left: 0, top: 0, front: 0, right: src_w, bottom: src_h, back: 1 };
                    d.ctx.CopySubresourceRegion(&mid, 0, 0, 0, 0, &tex, 0, Some(&bx));
                }
                let _ = f.Close();
                pending = Some(pts);
            }
            if resize.is_some_and(|(_, t)| t.elapsed() > Duration::from_millis(500)) {
                changed = true;
            }
            enc.pump_pkts(&mut pkts)?;
            let t = now();
            if enc.ready() && time_to_feed(t, due, interval, pending.is_some(), constant && fed > 0, last_was_repeat) {
                due = next_due(t, due, interval);
                if fed_gaps.len() < GAPS_KEPT {
                    fed_gaps.push(fed_at.elapsed().as_nanos() as i64 / 100);
                }
                fed_at = Instant::now();
                let fresh = pending.is_some();
                last_was_repeat = !fresh;
                let pts = pending.take().unwrap_or_else(now);
                if matches!(enc, Coder::Wave { .. }) {
                    let mut slab = pacer.take_slab();
                    let fid = frame_id;
                    frame_id = frame_id.wrapping_add(1);
                    if let Some(crit) = enc.feed_wave_slab(&d.ctx, pts, fresh, space, fid, &mut slab)? {
                        wave_slabs.push((pts, fid, crit, slab));
                    }
                } else {
                    enc.feed_nv(&d.ctx, pts, fresh)?;
                    feed_pts_sec = Some(pts);
                }
                fed += 1;
            }
            Ok(())
        })();
        if let Err(e) = step {
            failed = Some(e);
            break;
        }
        if changed {
            eprintln!("a tela mudou de tamanho: recomeçando");
            result = End::Again;
            break;
        }
        let gap = if room.guests.iter().all(|g| g.link.same_pc()) { Duration::ZERO } else { Duration::from_nanos(interval as u64 * 100) };
        // Envia camada secundária Dual-Tier (a metade do FPS) para convidados lentos isolados.
        if let (Some(pts), Some(st)) = (feed_pts_sec, &mut sec_tier) {
            if fed % 2 == 0 {
                let sec_guests: Vec<&Guest> = room
                    .guests
                    .iter()
                    .filter(|g| guest_tiers.get(g.key()).copied() == Some(super::rate::GuestTier::Secondary))
                    .collect();
                st.encode_and_send(&d.ctx, pts, space, &mut frame_id, &mut fec_arena, &pacer, &sec_guests, gap);
            }
        }
        // Envia quadros PyroWave via PacketSlab zero-alloc (com cap de sub-bandas base para convidados Secondary).
        for (pts, fid, crit, slab) in wave_slabs.drain(..) {
            let total_pkts = slab.len();
            if total_pkts == 0 {
                continue;
            }
            let base_cap = ((total_pkts / 2).max(crit)).max(1);
            let dests: Vec<super::pace::Dest> = room
                .guests
                .iter()
                .filter_map(|g| {
                    let is_sec = guest_tiers.get(g.key()).copied() == Some(super::rate::GuestTier::Secondary);
                    if is_sec && sec_applied * 100 < applied.max(1) * 30 && (fid & 1) != 0 {
                        return None;
                    }
                    Some(super::pace::Dest {
                        link: g.link.clone(),
                        fec: false,
                        max_data_pkts: if is_sec { base_cap } else { usize::MAX },
                    })
                })
                .collect();
            pacer.frame_slab(dests, slab, total_pkts, gap);
            sent.push_back((fid, pts));
            if sent.len() > 32 {
                sent.pop_front();
            }
        }
        // Envia quadros NVENC/AMF/MF via TxArena + PacketSlab zero-alloc (reciclando Pkt::data).
        // Exclui convidados Secondary do cálculo de perda da camada primária.
        let primary_loss = room
            .guests
            .iter()
            .filter(|g| g.wants_fec() && (sec_tier.is_none() || guest_tiers.get(g.key()).copied() != Some(super::rate::GuestTier::Secondary)))
            .map(|g| g.loss)
            .max()
            .unwrap_or(0);
        let fec_pct = if fec_on { super::fec::percent(primary_loss) } else { 0 };
        for p in pkts.drain(..) {
            if p.key {
                for g in &room.guests {
                    if sec_tier.is_none() || guest_tiers.get(g.key()).copied() != Some(super::rate::GuestTier::Secondary) {
                        g.link.send(&infos[g.perms as usize]);
                    }
                }
            }
            let mut slab = pacer.take_slab();
            let parity_from = fec_arena.pack_frame_into(&mut slab, &p.data, space, frame_id, p.pts, p.key, fec_pct);
            enc.recycle_buf(p.data);
            if parity_from == 0 {
                continue;
            }
            let dests: Vec<super::pace::Dest> = room
                .guests
                .iter()
                .filter(|g| sec_tier.is_none() || guest_tiers.get(g.key()).copied() != Some(super::rate::GuestTier::Secondary))
                .map(|g| super::pace::Dest { link: g.link.clone(), fec: g.wants_fec(), max_data_pkts: usize::MAX })
                .collect();
            if !dests.is_empty() {
                pacer.frame_slab(dests, slab, parity_from, gap);
            }
            sent.push_back((frame_id, p.pts));
            if sent.len() > 32 {
                sent.pop_front();
            }
            frame_id = frame_id.wrapping_add(1);
        }
    }
    room.frame_id = frame_id;
    if fed_gaps.len() > 1 {
        eprint!("ritmo: {}, {captured} capturados, {fed} quadros ao codificador; {}", pace_name(constant), super::view::gap_line(&mut fed_gaps[1..], fps).replace("mostrados", "dados ao codificador"));
    }
    for g in &mut room.guests {
        if let Some(inj) = &mut g.input {
            inj.release();
        }
        g.input = None;
    }
    DIRECT_VOICE_ACTIVE.store(false, Ordering::Release);
    drop(cable);
    if let Some(ev) = io_wake {
        for g in &room.guests {
            g.link.attach_wakeup(None);
        }
        ev.close();
    }
    stop_audio.store(true, Ordering::Relaxed);
    if let Some(t) = audio_thread {
        let _ = t.join();
    }
    if let Cap::Wgc { item, pool: Some((pool, capture, event, token)) } = cap {
        let _ = pool.RemoveFrameArrived(token);
        let _ = capture.Close();
        let _ = pool.Close();
        let _ = CloseHandle(event);
        drop(item);
    }
    match failed {
        Some(e) => Err(e),
        None => Ok(result),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integrity_of_this_process() {
        // Sem elevar, comum (0x2000); elevado, 0x3000. Janela nenhuma não barra nada.
        let me = process_integrity(std::process::id()).unwrap();
        assert!((0x2000..=0x4000).contains(&me));
        assert!(!above(HWND::default(), 0));
        assert!(process_integrity(0).is_none());
    }

    #[test]
    fn gpu_mark_round_trip() {
        assert_eq!(gpu_mark_parse("prisma.exe\n5\n42\n"), Some(("prisma.exe".into(), Some(5), Some(42))));
        assert_eq!(gpu_mark_parse("prisma.exe\n-\n42\n"), Some(("prisma.exe".into(), None, Some(42))));
        // A recusa da NVML diz o porquê no registro.
        assert!(gpu_lock_note(4).contains("NO_PERMISSION") && gpu_lock_note(3).contains("NOT_SUPPORTED"));
        // A 4070 SUPER parada em P5 com a trava aceita: 1290 de 3105 é "não subiu"; 2900 é a trava valendo.
        assert!(gpu_low(1290, 3105) && gpu_low(210, 3105) && !gpu_low(2900, 3105) && !gpu_low(0, 0));
        // Sem a opção, a sala não mexe na placa.
        let mut g = GpuMax(false);
        g.follow(false);
        assert!(!g.0);
        // Marca de antes do processo: volta sempre.
        assert_eq!(gpu_mark_parse("prisma.exe\n-\n"), Some(("prisma.exe".into(), None, None)));
        assert!(!held_by_other(None) && !held_by_other(Some(std::process::id())));
        // Marca quebrada não mexe no driver.
        assert_eq!(gpu_mark_parse("prisma.exe\nx\n"), None);
        assert_eq!(gpu_mark_parse("\n-\n"), None);
        assert_eq!(gpu_mark_parse("prisma.exe"), None);
    }

    #[test]
    fn feeds_on_the_capture_rhythm_and_repeats_only_when_constant() {
        let i = 10_000_000 / 60;
        let ms = |v: i64| v * 10_000;
        // O quadro do vsync seguinte chega um pouco antes da hora: vale.
        assert!(time_to_feed(ms(16), i, i, true, false, false));
        assert!(!time_to_feed(ms(14), i, i, true, true, false));
        // Quadro novo 2 ms depois de uma repetição estática entra na hora e reancora a grade.
        assert!(time_to_feed(ms(2), i, i, true, true, true));
        assert_eq!(next_due(ms(2), i, i), ms(2) + i);
        assert!(!time_to_feed(ms(2), i, i, true, true, false));
        // Tela parada: só o ritmo constante repete, e só na hora.
        assert!(!time_to_feed(ms(40), i, i, false, false, false));
        assert!(!time_to_feed(ms(16), i, i, false, true, false));
        assert!(time_to_feed(ms(17), i, i, false, true, false));
        // Vídeo a 60: a 119 Hz sai um quadro sim, outro não (595 em 10 s, não ~640); a 144 Hz, perto de 600.
        let fed_at = |hz: i64| {
            let (mut due, mut fed) = (0, 0);
            for k in 0..hz * 10 {
                let t = k * 10_000_000 / hz;
                if time_to_feed(t, due, i, true, false, false) {
                    due = next_due(t, due, i);
                    fed += 1;
                }
            }
            fed
        };
        assert_eq!(fed_at(60), 600);
        assert_eq!(fed_at(119), 595);
        assert!((585..=600).contains(&fed_at(144)), "{}", fed_at(144));
        // Depois de a tela ficar parada, o quadro novo vai na hora e o seguinte não vem em rajada.
        assert_eq!(next_due(ms(5000), i, i), ms(5000) + i * 9 / 10);
    }

    struct FakeLink {
        sent: Mutex<Vec<Vec<u8>>>,
        local: bool,
    }

    impl Link for FakeLink {
        fn send(&self, b: &[u8]) {
            self.sent.lock().unwrap().push(b.to_vec());
        }
        fn recv(&self, _: &mut [u8], _: Duration) -> Poll {
            Poll::Empty
        }
        fn same_pc(&self) -> bool {
            self.local
        }
    }

    #[test]
    fn keyboard_taps_fix_locks_and_mask_shortcuts() {
        // Só a trava diferente troca; iguais, nada.
        assert_eq!(keyboard_taps(Input::Locks { caps: false, num: true }, (true, true)), vec![VK_CAPITAL]);
        assert_eq!(keyboard_taps(Input::Locks { caps: true, num: false }, (false, true)), vec![VK_CAPITAL, VK_NUMLOCK]);
        assert!(keyboard_taps(Input::Locks { caps: true, num: true }, (true, true)).is_empty());
        assert_eq!(keyboard_taps(Input::Mask, (false, false)), vec![VIRTUAL_KEY(0xE8)]);
        assert!(keyboard_taps(Input::Key { scan: 0x2A, extended: false, down: true }, (false, false)).is_empty());
    }

    #[test]
    fn cursor_leaves_the_video_only_when_everyone_draws_it() {
        assert!(!local_cursor(&[]));
        let (mut a, _) = guest(MOUSE, false);
        let (b, _) = guest(MOUSE, false);
        a.hello.flags |= LOCAL_CURSOR;
        assert!(local_cursor(std::slice::from_ref(&a)));
        // Sem mexer o mouse daqui, ou com mais alguém assistindo: o cursor fica no vídeo.
        a.perms = 0;
        assert!(!local_cursor(std::slice::from_ref(&a)));
        a.perms = MOUSE;
        let mut guests = vec![a, b];
        guests[1].hello.flags |= LOCAL_CURSOR;
        assert!(!local_cursor(&guests));
    }

    #[test]
    fn pace_follows_the_lead_guest_without_restarting() {
        let (mut a, _) = guest(0, true);
        let (b, _) = guest(0, true);
        assert!(!asks_constant(&[]));
        let old = a.hello;
        a.hello.flags |= CONSTANT;
        // Só o ritmo mudou: segue sem recomeçar. Com outra mudança junto, recomeça.
        assert!(only_pace_changed(&a.hello, &old));
        assert!(!only_pace_changed(&Hello { hz: 30, ..a.hello }, &old));
        assert!(!only_pace_changed(&Hello { flags: CONSTANT | ASKS_444, ..a.hello }, &old));
        assert!(!only_pace_changed(&old, &old));
        // O cursor local também muda sem recomeçar, sozinho ou junto com o ritmo.
        assert!(only_pace_changed(&Hello { flags: old.flags | LOCAL_CURSOR, ..old }, &old));
        assert!(only_pace_changed(&Hello { flags: a.hello.flags | LOCAL_CURSOR, ..old }, &old));
        assert!(only_pace_changed(&Hello { flags: old.flags | RELATIVE_MOUSE, ..old }, &old));
        // Vale o pedido de quem lidera (o primeiro); o do segundo não muda a sala.
        let guests = vec![a, b];
        assert!(asks_constant(&guests));
        assert!(!asks_constant(&guests[1..]));
    }

    fn guest(perms: u8, local: bool) -> (Guest, Arc<FakeLink>) {
        let link = Arc::new(FakeLink { sent: Mutex::new(Vec::new()), local });
        let hello = Hello { w: 1920, h: 1080, hz: 60, codecs: 7, pid: 0, flags: 0 };
        (Guest::new(Joiner { link: link.clone(), hello, perms, name: "teste".into(), id: String::new() }), link)
    }

    /// Os avisos de controle que a pessoa recebeu: (controle, jogador, motivo).
    fn infos(l: &FakeLink) -> Vec<(u8, u8, u8)> {
        l.sent.lock().unwrap().iter().filter_map(|b| match read(b) {
            Some(Msg::PadInfo { pad, player, why, .. }) => Some((pad, player, why)),
            _ => None,
        }).collect()
    }

    #[test]
    fn room_file() {
        let r = parse_room("a1b2\t3\tdireto pela internet, 1.2.3.4:5, 9 ms\tNotebook da sala\nvelho\n\n");
        assert_eq!(r.len(), 2);
        assert_eq!((r[0].key.as_str(), r[0].perms, r[0].name.as_str()), ("a1b2", 3, "Notebook da sala"));
        assert!(r[0].route.ends_with("9 ms"));
        assert_eq!((r[1].key.as_str(), r[1].name.as_str()), ("velho", "velho"));
    }

    fn room(guests: Vec<Guest>) -> (Room, super::super::pads::FakeLog) {
        let log = Arc::new(Mutex::new(Vec::new()));
        let r = Room { guests, bridge: Some(Bridge::fake(log.clone())), bridge_err: None, anti_cheat: false, checked: Instant::now(), no_game: false, game_checked: Instant::now() - Duration::from_secs(10), clip: None, clip_id: 0, frame_id: 0, wave_failed: false, gpu: GpuMax(false), suspended: HashMap::new() };
        (r, log)
    }

    fn msg(guest: usize, pad: u8, seq: u16, buttons: u16) -> PadMsg {
        PadMsg { guest, pad, seq, on: true, state: PadState { buttons, ..Default::default() } }
    }

    #[test]
    fn pads_need_permission() {
        let (g, l) = guest(SOUND | KEYBOARD | MOUSE, false);
        let (mut r, _) = room(vec![g]);
        let mut out = Vec::new();
        pad_msg(&mut r, msg(0, 0, 1, 1), &mut out);
        pad_msg(&mut r, msg(0, 0, 2, 1), &mut out);
        assert_eq!(r.pads(), 0);
        // Um aviso só, não um por pacote.
        assert_eq!(infos(&l), vec![(0, 0, PAD_NO_PERMISSION)]);
    }

    #[test]
    fn pads_plug_in_order_and_ignore_old_packets() {
        let (g, l) = guest(SOUND | PAD, false);
        let (mut r, log) = room(vec![g]);
        let mut out = Vec::new();
        pad_msg(&mut r, msg(0, 2, 10, 0x1000), &mut out);
        assert_eq!(infos(&l), vec![(2, 1, PAD_OK)]);
        pad_msg(&mut r, msg(0, 2, 9, 0x2000), &mut out);
        pad_msg(&mut r, msg(0, 2, 11, 0x4000), &mut out);
        let seen: Vec<u16> = log.lock().unwrap().iter().map(|x| x.1.buttons).filter(|&b| b != 0xFFFF).collect();
        assert_eq!(seen, vec![0x1000, 0x4000]);
        // A sequência dá a volta sem confundir o mais novo.
        r.guests[0].pads[2].as_mut().unwrap().seq = 65535;
        pad_msg(&mut r, msg(0, 2, 0, 0x8000), &mut out);
        assert_eq!(log.lock().unwrap().last().unwrap().1.buttons, 0x8000);
        // Controle que saiu solta a vaga.
        pad_msg(&mut r, PadMsg { guest: 0, pad: 2, seq: 1, on: false, state: PadState::default() }, &mut out);
        assert_eq!(r.pads(), 0);
    }

    #[test]
    fn four_pads_at_most() {
        let (a, _) = guest(PAD, false);
        let (b, lb) = guest(PAD, false);
        let (mut r, _) = room(vec![a, b]);
        let mut out = Vec::new();
        for p in 0..3 {
            pad_msg(&mut r, msg(0, p, 1, 0), &mut out);
        }
        pad_msg(&mut r, msg(1, 0, 1, 0), &mut out);
        pad_msg(&mut r, msg(1, 1, 1, 0), &mut out);
        assert_eq!(r.pads(), 4);
        assert_eq!(infos(&lb), vec![(0, 4, PAD_OK), (1, 0, PAD_FULL)]);

        // Controles suspensos na janela de reconexão de 8 s continuam contando no limite de 4 vagas.
        let saved = std::mem::take(&mut r.guests[0].pads);
        r.suspended.insert(r.guests[0].key().to_string(), (saved, Instant::now()));
        assert_eq!(r.pads(), 4);
        pad_msg(&mut r, msg(1, 2, 1, 0), &mut out);
        assert_eq!(infos(&lb).last().copied(), Some((2, 0, PAD_FULL)));
    }

    #[test]
    fn same_pc_does_not_loop() {
        let (g, l) = guest(PAD, true);
        let (mut r, _) = room(vec![g]);
        let mut out = Vec::new();
        // O controle de verdade (vaga 1 lá) vira o virtual da vaga 0; o virtual, visto como
        // controle 0 por quem assiste, não pode virar outro.
        pad_msg(&mut r, msg(0, 1, 1, 0), &mut out);
        pad_msg(&mut r, msg(0, 0, 1, 0), &mut out);
        assert_eq!(r.pads(), 1);
        assert_eq!(infos(&l), vec![(1, 1, PAD_OK), (0, 0, PAD_LOOP)]);
    }

    #[test]
    fn joiner_fits_current_video() {
        let h = |codecs, flags| Hello { w: 0, h: 0, hz: 0, codecs, pid: 0, flags };
        let plain = VideoFmt::default();
        assert!(fits(&h(2, 0), VideoCodec::Std(Codec::Hevc), plain));
        assert!(!fits(&h(1, 0), VideoCodec::Std(Codec::Hevc), plain));
        assert!(!fits(&h(7, 0), VideoCodec::Std(Codec::Av1), VideoFmt { hdr10: true, yuv444: false, deep: false }));
        assert!(fits(&h(7, SEES_HDR), VideoCodec::Std(Codec::Av1), VideoFmt { hdr10: true, yuv444: false, deep: false }));
        assert!(!fits(&h(7, SEES_HDR), VideoCodec::Std(Codec::Hevc), VideoFmt { hdr10: false, yuv444: true, deep: false }));
        assert!(fits(&h(0, DECODES_444), VideoCodec::Std(Codec::Hevc), VideoFmt { hdr10: false, yuv444: true, deep: false }));
        assert!(fits(&h(WAVE, 0), VideoCodec::Wave, plain));
        assert!(!fits(&h(7, DECODES_444), VideoCodec::Wave, plain));
        // O PyroWave 4:4:4 serve a quem o tem, peça ou não; o HDR10 pede a tela em HDR.
        assert!(fits(&h(WAVE, 0), VideoCodec::Wave, VideoFmt { hdr10: false, yuv444: true, deep: false }));
        assert!(!fits(&h(WAVE, ASKS_444), VideoCodec::Wave, VideoFmt { hdr10: true, yuv444: true, deep: false }));
        assert!(fits(&h(WAVE, SEES_HDR), VideoCodec::Wave, VideoFmt { hdr10: true, yuv444: true, deep: false }));
        // Os 10 bits SDR só vão a quem pediu (quem não conhece o pedido decodifica em 8).
        let deep = VideoFmt { deep: true, ..plain };
        assert!(!fits(&h(7, 0), VideoCodec::Std(Codec::Hevc), deep));
        assert!(fits(&h(7, ASKS_10), VideoCodec::Std(Codec::Av1), deep));
        assert!(!fits(&h(1, ASKS_10), VideoCodec::Std(Codec::Av1), deep));
    }

    #[test]
    fn window_point_to_desktop() {
        let r = |l, t, r, b| RECT { left: l, top: t, right: r, bottom: b };
        // Janela de 800x600 em (100, 50), com um monitor à esquerda do principal.
        let (win, virt) = (r(100, 50, 900, 650), r(-1920, 0, 1920, 1080));
        let (p, dx, dy) = to_desktop(0, 0, win, virt);
        assert_eq!((p.x, p.y), (100, 50));
        assert_eq!((dx, dy), ((2020i64 * 65535 / 3839) as i32, (50i64 * 65535 / 1079) as i32));
        let (p, ..) = to_desktop(65535, 65535, win, virt);
        assert_eq!((p.x, p.y), (899, 649));
        let (p, ..) = to_desktop(32768, 32768, win, virt);
        assert_eq!((p.x, p.y), (499, 349));
        // Janela sem tamanho (fechando): fica no canto dela, sem dividir por zero.
        let (p, ..) = to_desktop(65535, 65535, r(10, 10, 10, 10), virt);
        assert_eq!((p.x, p.y), (10, 10));
    }

    #[test]
    fn prisma_windows_stay_out() {
        let own = r"C:\Program Files\Prisma\prisma.exe";
        assert!(!shareable(Some(r"C:\Program Files\Prisma\Prisma.EXE"), own));
        assert!(!shareable(Some(r"D:\outra\prisma.exe"), own));
        assert!(shareable(Some(r"C:\Windows\notepad.exe"), own));
        // Sem acesso ao caminho (programa elevado): fica na lista.
        assert!(shareable(None, own));
    }

    #[test]
    fn pads_file_formats_6_cols_and_parses_4_or_6_cols() {
        let (g1, _) = guest(PAD, false);
        let (g2, _) = guest(PAD | MOUSE, false);
        let (mut r, _) = room(vec![g1, g2]);
        let mut out = Vec::new();
        assert!(pad_msg(&mut r, msg(0, 0, 1, 0), &mut out));
        assert!(pad_msg(&mut r, msg(1, 0, 1, 0), &mut out));
        let formatted = format_pads(&r);
        let six = parse_pads_lines(&formatted);
        assert_eq!(six.len(), 2);
        assert_eq!(six[0], ("teste", "1", "1", "0"));
        assert_eq!(parse_pad_masks(&formatted), (0b11, 0b01));

        // Aceita também linhas legadas com 4 colunas sem quebrar a listagem.
        let legacy = "Ana\t1\t1\t0\nBeto\t2\t2\t1\n";
        assert_eq!(parse_pads_lines(legacy), vec![("Ana", "1", "1", "0"), ("Beto", "2", "2", "1")]);
        assert_eq!(parse_pad_masks(legacy), (0, 0));
    }

    #[test]
    fn read_pad_masks_ignores_closed_room_and_combines_dirs() {
        let base = std::env::temp_dir().join(format!("prisma-pad-masks-{}", std::process::id()));
        let d_closed = base.join("closed");
        let d_user = base.join("user");
        let d_svc = base.join("svc");
        let _ = std::fs::create_dir_all(&d_closed);
        let _ = std::fs::create_dir_all(&d_user);
        let _ = std::fs::create_dir_all(&d_svc);
        // Sala vazia/fechada: ignora controles.txt e plugando.txt velhos.
        std::fs::write(d_closed.join("sala.txt"), "  \n").unwrap();
        std::fs::write(d_closed.join("controles.txt"), "Old\t1\t1\t0\t0\t0\n").unwrap();
        std::fs::write(d_closed.join("plugando.txt"), "1").unwrap();
        // Sala aberta do usuário: slot 1 sem mouse/teclado; serviço: slot 2 com mouse/teclado.
        std::fs::write(d_user.join("sala.txt"), "k1\t2\tdireto\tAna\n").unwrap();
        std::fs::write(d_user.join("controles.txt"), "Ana\t1\t1\t0\t1\t0\n").unwrap();
        std::fs::write(d_svc.join("sala.txt"), "k2\t7\tdireto\tBeto\n").unwrap();
        std::fs::write(d_svc.join("controles.txt"), "Beto\t1\t2\t0\t2\t1\n").unwrap();

        assert_eq!(read_pad_masks_in(&[&d_closed, &d_user, &d_svc]), (0b0110, 0b0010, false));
        std::fs::write(d_svc.join("plugando.txt"), "1").unwrap();
        assert_eq!(read_pad_masks_in(&[&d_closed, &d_user, &d_svc]), (0b0110, 0b0010, true));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn game_only_mode_disconnects_and_reconnects_pads() {
        let (g, l) = guest(PAD, false);
        let (mut r, _) = room(vec![g]);
        let mut out = Vec::new();
        // Jogo aberto -> controle conecta normal.
        pads_tick_with(&mut r, true, || true, &mut out, false);
        assert!(pad_msg(&mut r, msg(0, 0, 1, 0x1000), &mut out));
        assert_eq!(r.pads(), 1);
        // Jogo fecha -> desconecta na hora com PAD_NO_GAME e recusa novo pedido.
        r.game_checked = Instant::now() - Duration::from_secs(2);
        pads_tick_with(&mut r, true, || false, &mut out, false);
        assert_eq!(r.pads(), 0);
        assert!(!pad_msg(&mut r, msg(0, 0, 2, 0x1000), &mut out));
        assert_eq!(r.pads(), 0);
        // Jogo abre de novo -> limpa a recusa e o próximo pacote religa.
        r.game_checked = Instant::now() - Duration::from_secs(2);
        pads_tick_with(&mut r, true, || true, &mut out, false);
        assert!(pad_msg(&mut r, msg(0, 0, 3, 0x1000), &mut out));
        assert_eq!(r.pads(), 1);
        assert_eq!(infos(&l), vec![(0, 1, PAD_OK), (0, 0, PAD_NO_GAME), (0, 2, PAD_OK)]);
        // Modo "sempre" ligado enquanto não há jogo -> limpa no_game e aceita controle.
        r.game_checked = Instant::now() - Duration::from_secs(2);
        pads_tick_with(&mut r, true, || false, &mut out, false);
        assert_eq!(r.pads(), 0);
        pads_tick_with(&mut r, false, || false, &mut out, false);
        assert!(pad_msg(&mut r, msg(0, 0, 4, 0x1000), &mut out));
        assert_eq!(r.pads(), 1);
    }

    #[test]
    fn sound_from_tracks_default_output_across_modes() {
        let dev_a = "out-a";
        let dev_b = "out-b";
        let pick = |o: &Opts, viewer: Option<u32>, def: &str, pid: u32, call: Option<(u32, &str)>| {
            sound_from_with(
                o,
                viewer,
                None,
                def,
                |id| id == "fixed",
                |id| id.to_string(),
                |_| if pid != 0 { vec![(pid, "jogo.exe".into())] } else { Vec::new() },
                |_| call.as_ref().map(|(p, n)| (*p, (*n).to_string())),
            )
            .0
        };
        let o_calls = Opts { no_calls: true, ..Opts::default() };
        assert_ne!(pick(&o_calls, None, dev_a, 0, None), pick(&o_calls, None, dev_b, 0, None));
        assert_ne!(pick(&o_calls, None, dev_a, 0, Some((42, "discord.exe"))), pick(&o_calls, None, dev_b, 0, Some((42, "discord.exe"))));
        let o_app = Opts { no_calls: false, sound_app: "jogo.exe".into(), ..Opts::default() };
        assert_ne!(pick(&o_app, None, dev_a, 99, None), pick(&o_app, None, dev_b, 99, None));
        let o_dev = Opts { sound_out: "fixed".into(), ..Opts::default() };
        assert_eq!(pick(&o_dev, None, dev_a, 0, None), pick(&o_dev, None, dev_b, 0, None));
    }

    #[test]
    fn nvidia_outside_1080p_and_4k_prefers_hevc_before_av1_in_420() {
        let std = |c| (c, VideoFmt::default());
        let hdr = |c| (c, VideoFmt { hdr10: true, ..Default::default() });
        let deep = |c| (c, VideoFmt { deep: true, ..Default::default() });
        let full = (Codec::Hevc, VideoFmt { yuv444: true, ..Default::default() });

        // NVIDIA em 720p e 1440p prioriza HEVC antes de AV1 em todos os modos 4:2:0, mantendo 4:4:4 primeiro.
        for (w, h) in [(1280, 720), (2560, 1440), (1600, 900)] {
            assert_eq!(codec_tries(false, false, false, true, w, h), vec![std(Codec::Hevc), std(Codec::Av1), std(Codec::H264)]);
            assert_eq!(codec_tries(false, true, false, true, w, h), vec![hdr(Codec::Hevc), hdr(Codec::Av1), std(Codec::Hevc), std(Codec::Av1), std(Codec::H264)]);
            assert_eq!(codec_tries(false, false, true, true, w, h), vec![deep(Codec::Hevc), deep(Codec::Av1), std(Codec::Hevc), std(Codec::Av1), std(Codec::H264)]);
            assert_eq!(codec_tries(true, false, false, true, w, h), vec![full, std(Codec::Hevc), std(Codec::Av1), std(Codec::H264)]);
        }
        // Em 1080p e 4K (e em GPU não-NVIDIA em qualquer resolução), mantém AV1 antes de HEVC.
        for (nvidia, w, h) in [(true, 1920, 1080), (true, 3840, 2160), (false, 1280, 720), (false, 2560, 1440)] {
            assert_eq!(codec_tries(false, false, false, nvidia, w, h), vec![std(Codec::Av1), std(Codec::Hevc), std(Codec::H264)]);
            assert_eq!(codec_tries(false, true, false, nvidia, w, h), vec![hdr(Codec::Av1), hdr(Codec::Hevc), std(Codec::Av1), std(Codec::Hevc), std(Codec::H264)]);
        }
    }

    #[test]
    fn hdr_mark_held_checks_live_pid_across_paths() {
        assert_eq!(parse_hdr_mark_pid("1234 0 1 9876\n"), Some(9876));
        assert_eq!(parse_hdr_mark_pid("- - - 9876\n"), Some(9876));
        assert_eq!(parse_hdr_mark_pid("1234 0 1"), None);
        assert_eq!(parse_hdr_mark_pid("1234 0 1 abc"), None);
        assert!(!hdr_off_want(None, true, false));
        assert!(hdr_off_want(None, true, true));
        assert!(!hdr_off_want(None, false, true));
        assert!(hdr_off_want(Some("desligar"), false, true));
        assert!(!hdr_off_want(Some("desligar"), true, false));

        let base = std::env::temp_dir().join(format!("prisma-hdr-mark-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let p_missing = base.join("missing.txt");
        let p_bad = base.join("bad.txt");
        let p_dead = base.join("dead.txt");
        let p_live = base.join("live.txt");
        let p_sdr = base.join("sdr.txt");
        std::fs::write(&p_bad, "1 2 3 nope\n").unwrap();
        std::fs::write(&p_dead, "1 2 3 111\n").unwrap();
        std::fs::write(&p_live, "1 2 3 222\n").unwrap();
        std::fs::write(&p_sdr, "- - - 222\n").unwrap();

        let is_live = |pid: u32| pid == 222;
        assert!(!hdr_mark_held(&[p_missing.clone(), p_bad.clone()], is_live));
        assert!(!hdr_mark_held(&[p_dead.clone()], is_live));
        assert!(hdr_mark_held(&[p_dead, p_live], is_live));
        assert!(hdr_mark_held(&[p_sdr], is_live));
        let _ = std::fs::remove_dir_all(&base);
    }
}

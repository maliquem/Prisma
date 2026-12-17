//! Ponte com o Prisma Launcher: um pipe nomeado atende o launcher numa thread própria.
//! A thread do pipe nunca toca no `App`: cada pedido entra numa fila, a janela de controle
//! recebe `WM_LINK` e a thread principal responde.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use prisma_link::{cap, fail as code, AudioDevice, Controller, FpsLimit, GameInvite, HdrMode, MeterView, NvidiaKind, NvidiaSetting, NvidiaValue, OptionValue, Page as LinkPage, PowerPlan, ReplayOptions, ReplayResolution, Reply, Request, ShareMode, VolumeChange};
#[cfg(feature = "stream")]
use prisma_link::InviteState;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

use crate::app::App;
use crate::pages::Page;
use crate::sys::remap;
use crate::sys::drs::{self, Profile};
use crate::sys::nvset::{self, Kind, Setting};
use crate::sys::{audio, autohdr, power, procs, radial};

/// Os modos de HDR do protocolo e os números que o config grava (`autohdr`).
const HDR_MODES: [(HdrMode, u8); 6] = [
    (HdrMode::Default, autohdr::DEFAULT),
    (HdrMode::Off, autohdr::OFF),
    (HdrMode::Auto, autohdr::AUTO),
    (HdrMode::Auto10, autohdr::AUTO10),
    (HdrMode::Rtx, autohdr::RTX),
    (HdrMode::Prisma, autohdr::PRISMA),
];

/// Avisa a janela de controle que há pedidos do launcher na fila.
pub const WM_LINK: u32 = WM_APP + 92;

/// Quanto a thread do pipe espera a thread principal antes de seguir sem responder.
const WAIT: Duration = Duration::from_secs(5);

/// Quanto a thread do pipe espera o código aparecer no registro do convite. Com `WAIT`, fica
/// abaixo dos 30 s em que o launcher desiste.
#[cfg(feature = "stream")]
const INVITE_WAIT: Duration = Duration::from_secs(20);

pub enum Outcome {
    Done,
    /// O convite está sendo criado pelo processo `pid`; o código aparece neste registro.
    #[cfg_attr(not(feature = "stream"), allow(dead_code))]
    InviteLog { log: PathBuf, pid: u32 },
    /// Código de `prisma_link::fail` e o motivo já no idioma do Prisma.
    Failed(&'static str, String),
    /// A pasta de capturas (`cfg.cap_dir`), para as fotos e as gravações.
    CaptureDirs(String),
    /// Resposta pronta.
    Reply(Reply),
    /// Trabalho demorado que não toca no `App` (o HDR espera a tela trocar): roda na thread do
    /// pipe, sem travar a janela.
    Later(Box<dyn FnOnce() -> Reply + Send>),
}

impl std::fmt::Debug for Outcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Outcome::Done => write!(f, "Done"),
            Outcome::InviteLog { log, pid } => write!(f, "InviteLog({log:?}, {pid})"),
            Outcome::Failed(c, r) => write!(f, "Failed({c}, {r:?})"),
            Outcome::CaptureDirs(d) => write!(f, "CaptureDirs({d:?})"),
            Outcome::Reply(r) => write!(f, "Reply({r:?})"),
            Outcome::Later(_) => write!(f, "Later"),
        }
    }
}

/// `Later` nunca é igual a nada: só serve aos testes, que comparam o resto.
impl PartialEq for Outcome {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Outcome::Done, Outcome::Done) => true,
            (Outcome::InviteLog { log: a, pid: p }, Outcome::InviteLog { log: b, pid: q }) => a == b && p == q,
            (Outcome::Failed(c, a), Outcome::Failed(d, b)) => c == d && a == b,
            (Outcome::CaptureDirs(a), Outcome::CaptureDirs(b)) => a == b,
            (Outcome::Reply(a), Outcome::Reply(b)) => a == b,
            _ => false,
        }
    }
}

/// Falha com o código e o motivo no idioma do Prisma.
/// Um controle como o launcher recebe: só números inteiros, porque `Reply` compara com `Eq`.
/// Perfis do mapeamento, o que está em uso e se está ligado ou parado.
fn pad_profiles(bridge: bool) -> Reply {
    Reply::PadProfiles {
        profiles: remap::profiles().into_iter().map(|p| p.name).collect(),
        active: remap::active().unwrap_or_default(),
        // O Launcher chama o modo Teclado e mouse de mapeamento; o motor roda nos dois modos.
        mapping: remap::kbm(),
        stopped: remap::stopped(),
        bridge,
    }
}

fn controller_of(p: &crate::sys::pads::Pad) -> Controller {
    use crate::sys::pads::{Battery, Link};
    let (battery, charging) = match p.battery {
        Battery::Percent { pct, charging } => (Some(pct as u32), charging),
        Battery::Level(l) => (Some((l.min(3) as u32 * 100 + 1) / 3), false),
        _ => (None, false),
    };
    Controller {
        name: p.name.clone(),
        link: if p.link == Link::Bluetooth { "bluetooth" } else { "usb" }.into(),
        battery,
        charging,
        wired: p.battery == Battery::Wired,
        rate_hz: p.rate.map(|r| r.hz.round() as u32),
        p99_us: p.rate.filter(|r| !r.counted).map(|r| (r.p99_ms * 1000.0).round() as u32),
    }
}

/// O convite armado pelo launcher: `(estado, minutos, perms, temporario)`.
static GAME_INVITE: Mutex<Option<(GameInvite, Option<u32>, Option<u8>, bool)>> = Mutex::new(None);

#[cfg(feature = "stream")]
pub fn has_armed_invite() -> bool {
    GAME_INVITE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|(i, _, _, _)| i.state == InviteState::Armed)
}

/// Guarda o resultado do convite do jogo `exe`, se ninguém o cancelou ou armou outro enquanto isso.
#[cfg(feature = "stream")]
fn invite_done(exe: &str, reply: Reply) {
    let changed = {
        let mut g = GAME_INVITE.lock().unwrap_or_else(|e| e.into_inner());
        let Some((i, _, _, _)) = g.as_mut().filter(|(i, _, _, _)| i.state == InviteState::Creating && i.exe.eq_ignore_ascii_case(exe)) else { return };
        match reply {
            Reply::ShareInviteCode { code, link } => {
                i.state = InviteState::Ready;
                (i.code, i.link) = (code, link);
                true
            }
            Reply::ShareInviteFailed { reason } => {
                i.state = InviteState::Failed;
                i.reason = reason;
                true
            }
            _ => false,
        }
    };
    if changed {
        options_changed(exe);
    }
}

const SAFE_FRAME: usize = (prisma_link::MAX_FRAME as usize).saturating_sub(1024);

fn shrink_step(len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    (len * 3 / 4).min(len - 1)
}

/// Garante que respostas com listas longas (`Options`, `FilesAdded`) caibam em `MAX_FRAME`.
fn fit_reply(reply: &mut Reply) {
    let fits = |r: &Reply| serde_json::to_vec(r).map(|v| v.len() <= SAFE_FRAME).unwrap_or(false);
    while !fits(reply) {
        let shrunk = match reply {
            Reply::Options { shader_presets, eq_profiles, audio_out, audio_in, .. } => {
                let mut trimmed = false;
                for d in audio_out.iter_mut().chain(audio_in.iter_mut()) {
                    if d.name.len() > 80 {
                        let mut end = 80;
                        while end > 0 && !d.name.is_char_boundary(end) {
                            end -= 1;
                        }
                        d.name.truncate(end);
                        trimmed = true;
                    }
                }
                if trimmed {
                    true
                } else if !shader_presets.is_empty() {
                    shader_presets.truncate(shrink_step(shader_presets.len()));
                    true
                } else if !eq_profiles.is_empty() {
                    eq_profiles.truncate(shrink_step(eq_profiles.len()));
                    true
                } else if !audio_out.is_empty() || !audio_in.is_empty() {
                    audio_out.truncate(shrink_step(audio_out.len()));
                    audio_in.truncate(shrink_step(audio_in.len()));
                    true
                } else {
                    false
                }
            }
            Reply::FilesAdded { items, addrs, .. } => {
                if !items.is_empty() {
                    items.truncate(shrink_step(items.len()));
                    true
                } else if !addrs.is_empty() {
                    addrs.truncate(shrink_step(addrs.len()));
                    true
                } else {
                    false
                }
            }
            _ => false,
        };
        if !shrunk {
            break;
        }
    }
}

/// Muda quando qualquer campo do `Options` muda: o launcher só redesenha com outro número.
fn rev_of(reply: &Reply) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    format!("{reply:?}").hash(&mut h);
    h.finish()
}

/// Pasta de trabalho opcional do `LaunchGame`: tem que ser caminho absoluto existente e sem `"` ou controle.
fn valid_work_dir(d: &str) -> bool {
    let p = std::path::Path::new(d);
    !d.contains('"') && !d.chars().any(char::is_control) && p.is_absolute() && p.is_dir()
}

/// O Compartilhar tela está em "Só a janela" com uma janela que ainda existe.
fn share_window() -> bool {
    #[cfg(feature = "stream")]
    return crate::stream::host::chosen_window(crate::stream::Opts::load().window).is_some();
    #[cfg(not(feature = "stream"))]
    false
}

fn fail(code: &'static str, reason: &str) -> Outcome {
    Outcome::Failed(code, crate::i18n::tr(reason).into_owned())
}

/// O que o cliente espera de cada pedido.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Wait {
    /// Avisos e pedidos sem resposta: o cliente não espera.
    Nothing,
    /// O convite responde código ou `ShareInviteFailed`, sempre.
    Invite,
    /// As pastas de captura: sem resposta a tempo, o launcher desiste sozinho.
    Dirs,
    /// Os pedidos novos respondem sempre: a resposta própria, `Done` ou `Failed`.
    Answer,
}

fn wait_of(req: &Request) -> Wait {
    match req {
        Request::Hello { .. } | Request::Unknown | Request::GameStarted { .. } | Request::GameStopped { .. } | Request::OpenPage { .. } | Request::SaveReplay => Wait::Nothing,
        Request::ShareInvite { .. } => Wait::Invite,
        Request::CaptureDirs => Wait::Dirs,
        _ => Wait::Answer,
    }
}

/// Cada pedido leva a hora em que entrou: pedido mais velho que `WAIT` já perdeu o cliente.
type Entry = (Instant, Request, SyncSender<Outcome>);

static QUEUE: Mutex<VecDeque<Entry>> = Mutex::new(VecDeque::new());

/// Avisos para o launcher que pediu `Watch` (`options_changed`).
static EVENTS: Mutex<Option<SyncSender<Reply>>> = Mutex::new(None);
#[cfg(test)]
static EVENTS_TEST: Mutex<()> = Mutex::new(());
static BACKUP_ON: AtomicBool = AtomicBool::new(true);
static HDR_ON: AtomicBool = AtomicBool::new(true);
static LAUNCHER_CONNECTED: AtomicBool = AtomicBool::new(false);

pub fn set_backup_on(on: bool) {
    BACKUP_ON.store(on, Ordering::Relaxed);
}

pub fn set_hdr_on(on: bool) {
    HDR_ON.store(on, Ordering::Relaxed);
}

pub fn launcher_connected() -> bool {
    LAUNCHER_CONNECTED.load(Ordering::Relaxed)
}

fn is_save_request(req: &Request) -> bool {
    matches!(
        req,
        Request::SaveBackup { .. }
            | Request::BackupUploadPack { .. }
            | Request::SaveSync { .. }
            | Request::SaveRestore { .. }
            | Request::SaveSlotEdit { .. }
            | Request::SaveDownload { .. }
            | Request::SaveSlots { .. }
            | Request::SaveConfig { .. }
            | Request::SaveStatus { .. }
            | Request::SaveGames
            | Request::SaveSlotsJob { .. }
            | Request::SaveGamesJob
    )
}

fn save_if_off(req: &Request) -> Option<Reply> {
    (is_save_request(req) && !BACKUP_ON.load(Ordering::Relaxed)).then(|| Reply::Failed {
        code: code::DISABLED.into(),
        reason: crate::i18n::tr("A função Backup está desligada").into_owned(),
    })
}

fn option_page(opt: &OptionValue) -> Option<Page> {
    match opt {
        OptionValue::FpsLimit(_) | OptionValue::Meter(_) => Some(Page::Meter),
        OptionValue::AutoHdr(_) | OptionValue::HdrMode(_) | OptionValue::NativeHdr(_) | OptionValue::HdrOnLaunch(_) => Some(Page::Hdr),
        OptionValue::Shaders(_) | OptionValue::ShaderPreset(_) => Some(Page::Shaders),
        OptionValue::AudioOut(_) | OptionValue::AudioIn(_) | OptionValue::Volume(_) | OptionValue::EqProfile(_) => Some(Page::Volume),
        OptionValue::ShareMode(_) => Some(Page::Share),
        OptionValue::Replay(_) => Some(Page::Capture),
        OptionValue::Fullscreenizer(_) => Some(Page::Fullscreen),
        OptionValue::Optimize(_) => Some(Page::Optimize),
        OptionValue::Unknown(_) => None,
    }
}

fn req_page(req: &Request) -> Option<Page> {
    match req {
        Request::SaveReplay | Request::CaptureDirs | Request::WindowShot { .. } | Request::RecordScreen | Request::RecordWindow { .. } => Some(Page::Capture),
        Request::ShareInvite { .. }
        | Request::ShareInviteForGame { .. }
        | Request::ShareInviteCancel { .. }
        | Request::ShareRevokeTemp
        | Request::ShareJoin { .. }
        | Request::FilesIdentity
        | Request::FilesStatus
        | Request::FilesSetActive { .. }
        | Request::FilesAdd { .. }
        | Request::FilesAddTargeted { .. }
        | Request::FilesRemove { .. }
        | Request::FilesDownload { .. }
        | Request::FilesDownloadFrom { .. }
        | Request::FilesCancel { .. } => Some(Page::Share),
        Request::MeterView { .. } => Some(Page::Meter),
        Request::Controllers | Request::PadProfiles | Request::SetPadProfile { .. } | Request::PadStop { .. } | Request::PadMap { .. } | Request::PadBridge { .. } | Request::Keyboard { .. } => Some(Page::Controllers),
        Request::PowerPlans | Request::SetPowerPlan { .. } => Some(Page::Energy),
        Request::Fullscreen { .. } => Some(Page::Fullscreen),
        Request::Volume { .. } => Some(Page::Volume),
        Request::Hdr { .. } | Request::LaunchGame { .. } => Some(Page::Hdr),
        Request::NvidiaCatalog | Request::NvidiaGet { .. } | Request::NvidiaSet { .. } => Some(Page::Nvidia),
        Request::Games { .. } => Some(Page::Games),
        Request::SetOption { option, .. } => option_page(option),
        _ => None,
    }
}

/// Jogos abertos pelo launcher (`GameStarted`): o processo e o nome que o launcher mostra.
static GAMES: Mutex<Vec<(u32, String)>> = Mutex::new(Vec::new());

/// Avisa o launcher que uma opção do jogo `exe` (o nome do .exe) ou o estado global (`exe` vazio:
/// gravação, plano de energia, perfil/estado de controle) mudou. Sem launcher olhando, o aviso se perde.
pub fn options_changed(exe: &str) {
    if let Some(tx) = EVENTS.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        let _ = tx.try_send(Reply::OptionsChanged { exe: exe.to_string() });
    }
}

/// Avisa o launcher que pediu `Watch` que a lista ou transferências de arquivos P2P mudou.
pub fn files_changed() {
    if let Some(tx) = EVENTS.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        let _ = tx.try_send(Reply::FilesChanged);
    }
}

#[cfg(test)]
struct EventsGuard;

#[cfg(test)]
impl Drop for EventsGuard {
    fn drop(&mut self) {
        *EVENTS.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

#[cfg(test)]
fn install_events_for_test() -> (std::sync::MutexGuard<'static, ()>, EventsGuard, std::sync::mpsc::Receiver<Reply>) {
    let g = EVENTS_TEST.lock().unwrap_or_else(|e| e.into_inner());
    let (tx, rx) = sync_channel(64);
    *EVENTS.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
    (g, EventsGuard, rx)
}

#[cfg(test)]
pub(crate) fn with_events_for_test<R>(f: impl FnOnce() -> R) -> (R, Vec<Reply>) {
    let (_g, reset, rx) = install_events_for_test();
    let res = f();
    drop(reset);
    (res, rx.try_iter().collect())
}

/// Nome do jogo aberto pelo launcher mais recente que ainda roda.
pub fn game_name() -> Option<String> {
    let mut g = GAMES.lock().unwrap_or_else(|e| e.into_inner());
    // O aviso de parada pode ter se perdido (launcher fechado com o jogo aberto).
    g.retain(|(pid, _)| procs::is_alive(*pid));
    g.last().map(|(_, n)| n.clone())
}

/// O que este Prisma sabe fazer pelo launcher, alinhado com `funcs_off` e as capacidades do PC.
pub fn caps() -> Vec<String> {
    let cfg = crate::config::Config::load();
    caps_with(crate::pages::nvidia::available(), |p| crate::pages::is_on(&cfg, p))
}

/// `nvidia`: há placa NVIDIA com driver; `on`: se a função da página está ligada em `funcs_off`.
fn caps_with(nvidia: bool, on: impl Fn(Page) -> bool) -> Vec<String> {
    let mut caps = vec![cap::GAME_EVENTS, cap::OPTIONS, cap::WATCH];
    if on(Page::Meter) {
        caps.extend([cap::PAGE_METER, cap::METER_VIEW, cap::METER_FPS_LIMIT, cap::METER_ON_LAUNCH]);
    }
    if on(Page::Share) {
        caps.push(cap::PAGE_SHARE);
        if cfg!(feature = "stream") {
            caps.extend([
                cap::SHARE_MODE,
                cap::SHARE_INVITE_GAME,
                cap::SHARE_INVITE,
                cap::SHARE_INVITE_MINUTES,
                cap::SHARE_INVITE_PERMS,
                cap::SHARE_TEMP,
                cap::SHARE_JOIN,
                cap::SHARE_ASK,
                cap::FILES,
                cap::FILES_SHARE,
            ]);
        }
    }
    if on(Page::Energy) {
        caps.extend([cap::PAGE_ENERGY, cap::POWER_PLAN]);
    }
    if on(Page::Fullscreen) {
        caps.extend([cap::PAGE_FULLSCREEN, cap::FULLSCREEN, cap::FULLSCREENIZER]);
    }
    if on(Page::Volume) {
        caps.extend([
            cap::PAGE_SOUND,
            cap::SOUND_VOLUME,
            cap::SOUND_DEVICES,
            cap::SOUND_GAME_VOLUME,
            cap::SOUND_EQ,
        ]);
    }
    if on(Page::Hdr) {
        caps.extend([
            cap::PAGE_HDR,
            cap::HDR,
            cap::HDR_AUTO,
            cap::HDR_ON_LAUNCH,
            cap::LAUNCH_HDR,
            cap::LAUNCH_HDR_WORKDIR,
            cap::HDR_MODE,
            cap::HDR_NATIVE,
        ]);
    }
    if on(Page::Capture) {
        caps.extend([
            cap::CAPTURE_DIRS,
            cap::PAGE_CAPTURE,
            cap::SAVE_REPLAY,
            cap::WINDOW_SHOT,
            cap::RECORD_WINDOW,
            cap::RECORD_SCREEN,
            cap::RECORD_STATE,
            cap::REPLAY_OPTIONS,
            cap::CAPTURE_GAME_DIRS,
        ]);
    }
    if on(Page::Controllers) {
        caps.extend([
            cap::PAGE_CONTROLLERS,
            cap::CONTROLLERS,
            cap::CONTROLLERS_MAPPING,
            cap::CONTROLLERS_KEYBOARD,
            cap::CONTROLLERS_GUIDE,
        ]);
        if cfg!(feature = "stream") {
            caps.push(cap::CONTROLLERS_BRIDGE);
        }
    }
    if on(Page::Optimize) {
        caps.push(cap::OPTIMIZE);
    }
    if on(Page::Games) {
        caps.extend([cap::GAMES, cap::PAGE_GAME_PROFILE]);
    }
    if on(Page::Shaders) {
        caps.extend([cap::PAGE_SHADERS, cap::SHADERS, cap::SHADERS_PRESET]);
    }
    if on(Page::Backup) {
        caps.extend([cap::PAGE_BACKUP, cap::SAVES, cap::SAVES_DOWNLOAD, cap::SAVES_GAMES, cap::SAVES_ASYNC, cap::BACKUP_PACK]);
    }
    if nvidia && on(Page::Nvidia) {
        caps.extend([cap::NVIDIA, cap::PAGE_NVIDIA]);
    }
    caps.into_iter().map(String::from).collect()
}

/// Abre a thread do pipe. Se o pipe não puder ser criado (outro Prisma já o tem), registra e
/// a thread termina; o resto do Prisma segue normal. Com o compartilhar tela, abre também o pipe
/// das perguntas do serviço: o launcher prende o principal enquanto está aberto.
pub fn start(hub: HWND) {
    let sid = match prisma_link::current_user_sid() {
        Ok(s) => s,
        Err(e) => return crate::config::log(&format!("ponte com o launcher: sem nome do pipe ({e})")),
    };
    // Teste com o Prisma em uso aberto (ele prende o pipe): a versão de desenvolvimento usa outro nome.
    let dev = std::env::var("PRISMA_LINK_PIPE").ok().filter(|_| cfg!(debug_assertions));
    let (tx, events) = sync_channel(64);
    *EVENTS.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
    // O launcher saiu: o Guia volta a ser só do Prisma.
    serve_on(dev.unwrap_or_else(|| prisma_link::pipe_name(&sid)), hub, events, true, || {
        LAUNCHER_CONNECTED.store(false, Ordering::Relaxed);
        radial::set_launcher(0, false);
    });
    if cfg!(feature = "stream") {
        // Sem avisos: quem usa este pipe é o serviço de compartilhar tela.
        serve_on(prisma_link::share_pipe_name(&sid), hub, sync_channel(0).1, false, || {});
    }
}

fn serve_on(name: String, hub: HWND, events: Receiver<Reply>, is_launcher: bool, ended: fn()) {
    let hub = hub.0 as isize;
    std::thread::spawn(move || {
        // O `Options` lê os aparelhos e as sessões de som nesta thread.
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        }
        let handler = |req| {
            // Só mexe no radial: responde daqui, sem esperar a janela, que pode estar ocupada
            // justo quando o Guia é apertado.
            if let Request::LauncherGuide { hold_ms, overlay_open } = req {
                radial::set_launcher(hold_ms, overlay_open);
                return Some(Reply::Done);
            }
            // Saves: o trabalho com o Drive roda na thread dos saves; a janela não entra.
            if let Some(r) = save_if_off(&req) {
                return Some(r);
            }
            if let Some(r) = crate::backup::saves::answer(&req) {
                return Some(r);
            }
            if let Request::Hdr { on } = req {
                return Some(if !HDR_ON.load(Ordering::Relaxed) {
                    Reply::Failed {
                        code: code::DISABLED.into(),
                        reason: crate::i18n::tr("Esta função está desligada no Prisma").into_owned(),
                    }
                } else {
                    hdr_reply(on)
                });
            }
            let wait = wait_of(&req);
            let (tx, rx) = sync_channel(1);
            push(req, tx);
            unsafe {
                let _ = PostMessageW(Some(HWND(hub as *mut _)), WM_LINK, WPARAM(0), LPARAM(0));
            }
            if wait == Wait::Nothing {
                return None;
            }
            match rx.recv_timeout(WAIT) {
                Ok(outcome) => reply_for(wait, outcome),
                Err(_) => timeout_reply(wait),
            }
        };
        let cap_fn = || {
            if is_launcher {
                LAUNCHER_CONNECTED.store(true, Ordering::Relaxed);
            }
            caps()
        };
        let res = prisma_link::serve_events_with(&name, env!("CARGO_PKG_VERSION"), cap_fn, &events, handler, ended);
        if let Err(e) = res {
            crate::config::log(&format!("ponte com o launcher: pipe {name} indisponível ({e})"));
        }
    });
}

/// A janela não atendeu a tempo (ocupada, menu aberto).
fn timeout_reply(wait: Wait) -> Option<Reply> {
    let reason = || crate::i18n::tr("O Prisma não respondeu").into_owned();
    match wait {
        // O launcher sempre recebe resposta do convite e dos pedidos novos.
        Wait::Invite => Some(Reply::ShareInviteFailed { reason: reason() }),
        Wait::Answer => Some(Reply::Failed { code: code::BUSY.into(), reason: reason() }),
        // Sem resposta das pastas: o launcher desiste sozinho.
        Wait::Dirs | Wait::Nothing => None,
    }
}

/// Resposta ao cliente. Roda na thread do pipe: esperar o código no registro ou o HDR da tela
/// não trava a janela.
fn reply_for(wait: Wait, outcome: Outcome) -> Option<Reply> {
    let invite = wait == Wait::Invite;
    let answer = wait == Wait::Answer;
    match outcome {
        Outcome::Reply(r) => Some(r),
        Outcome::Later(work) => Some(work()),
        Outcome::Done if answer => Some(Reply::Done),
        Outcome::Failed(_, reason) if invite => Some(Reply::ShareInviteFailed { reason }),
        Outcome::Failed(c, reason) if answer => Some(Reply::Failed { code: c.into(), reason }),
        Outcome::CaptureDirs(dir) => Some(Reply::CaptureDirs { shots: dir.clone(), replays: dir }),
        #[cfg(feature = "stream")]
        Outcome::InviteLog { log, pid } if invite => Some(wait_invite(&log, INVITE_WAIT, || crate::sys::procs::is_alive(pid))),
        #[cfg(not(feature = "stream"))]
        Outcome::InviteLog { .. } if invite => Some(Reply::ShareInviteFailed {
            reason: "indisponível".into(),
        }),
        _ => None,
    }
}

/// Lê o registro do convite a cada 250 ms. Com o código na mão, espera o resultado da
/// publicação nos relés: publicado responde o código, não publicado responde a falha. Se o prazo
/// acabar ou o processo do convite sair, uma última leitura decide: código sem resultado ainda
/// vale (o convite longo funciona), sem código é falha.
#[cfg(feature = "stream")]
fn wait_invite(log: &std::path::Path, limit: Duration, alive: impl Fn() -> bool) -> Reply {
    use crate::stream::{weblink::web_link, CODE_FAIL};
    const NOT_PUBLISHED: &str = "o código não foi publicado; use o convite longo na página Compartilhar tela";
    let failed = |reason: &str| Reply::ShareInviteFailed { reason: reason.into() };
    let start = Instant::now();
    loop {
        // O processo é visto antes da leitura: se já tinha saído, esta leitura é a última.
        let late = start.elapsed() >= limit;
        let over = late || !alive();
        let lines: Vec<String> = std::fs::read(log)
            .map(|b| String::from_utf8_lossy(&b).lines().filter(|l| !l.trim().is_empty()).map(str::to_string).collect())
            .unwrap_or_default();
        match crate::pages::share::invite_of(&lines) {
            Some(s) if s.published == Some(false) => return failed(NOT_PUBLISHED),
            Some(s) if s.published == Some(true) || over => {
                let link = web_link(&s.code);
                return Reply::ShareInviteCode { code: s.code, link };
            }
            None if lines.iter().any(|l| l.starts_with(CODE_FAIL)) => return failed(NOT_PUBLISHED),
            None if late => return failed("o convite não ficou pronto a tempo"),
            None if over => return failed("o convite não foi criado"),
            _ => {}
        }
        std::thread::sleep(Duration::from_millis(250).min(limit.saturating_sub(start.elapsed())));
    }
}

fn push(req: Request, tx: SyncSender<Outcome>) {
    push_at(Instant::now(), req, tx);
}

fn push_at(at: Instant, req: Request, tx: SyncSender<Outcome>) {
    QUEUE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push_back((at, req, tx));
}

/// Na thread principal, no `WM_LINK` e a cada `WM_TICK` (o `WM_LINK` se perde se chega com a
/// janela num laço modal, como o menu da bandeja): atende tudo o que está na fila.
pub fn drain(app: &mut App) {
    drain_with(|req| app.on_link(req));
}

fn drain_with(mut f: impl FnMut(Request) -> Outcome) {
    loop {
        // A trava sai antes de atender: o pedido pode demorar e a thread do pipe empilha.
        let next = QUEUE.lock().unwrap_or_else(|e| e.into_inner()).pop_front();
        let Some((at, req, tx)) = next else { break };
        // Pedido parado na fila (janela ocupada, menu aberto) não roda atrasado: o cliente já desistiu.
        // Os avisos de jogo ficam de fora: perder um deixaria a dica errada para sempre.
        let notice = matches!(req, Request::GameStarted { .. } | Request::GameStopped { .. });
        if !notice && at.elapsed() > WAIT {
            continue;
        }
        let _ = tx.send(f(req));
    }
}

fn link_page(page: LinkPage) -> Option<Page> {
    match page {
        LinkPage::Meter => Some(Page::Meter),
        LinkPage::Share => Some(Page::Share),
        LinkPage::GameProfile => Some(Page::Games),
        LinkPage::Energy => Some(Page::Energy),
        LinkPage::Fullscreen => Some(Page::Fullscreen),
        LinkPage::Sound => Some(Page::Volume),
        LinkPage::Hdr => Some(Page::Hdr),
        LinkPage::Nvidia if crate::pages::nvidia::available() => Some(Page::Nvidia),
        LinkPage::Capture => Some(Page::Capture),
        LinkPage::Controllers => Some(Page::Controllers),
        LinkPage::Backup => Some(Page::Backup),
        LinkPage::Shaders => Some(Page::Shaders),
        _ => None,
    }
}

impl App {
    pub(crate) fn on_link(&mut self, req: Request) -> Outcome {
        if req_page(&req).is_some_and(|p| !self.on(p)) {
            return fail(code::DISABLED, "Esta função está desligada no Prisma");
        }
        match req {
            Request::OpenPage { page } => {
                let Some(page) = link_page(page) else { return Outcome::Done };
                if !self.on(page) {
                    return Outcome::Done;
                }
                self.go(page);
                self.show_main();
                Outcome::Done
            }
            Request::SaveReplay => {
                self.save_replay();
                Outcome::Done
            }
            #[cfg(feature = "stream")]
            Request::ShareInvite { minutes, perms, temporary } => match crate::pages::share::create_invite_quiet_ex(self, minutes, perms, temporary.unwrap_or(false)) {
                Some((log, pid)) => Outcome::InviteLog { log, pid },
                None => Outcome::Failed(code::FAILED, "não deu para criar o convite".into()),
            },
            #[cfg(not(feature = "stream"))]
            Request::ShareInvite { .. } => Outcome::Failed(code::NOT_SUPPORTED, "indisponível".into()),
            #[cfg(feature = "stream")]
            Request::ShareRevokeTemp => Outcome::Later(Box::new(|| {
                crate::stream::files::clear_temp_peers();
                let res = crate::stream::net::revoke_temp_viewers();
                files_changed();
                match res {
                    Ok(()) => Reply::Done,
                    Err(e) => Reply::Failed { code: code::FAILED.into(), reason: e },
                }
            })),
            #[cfg(not(feature = "stream"))]
            Request::ShareRevokeTemp => Outcome::Failed(code::NOT_SUPPORTED, "indisponível".into()),
            #[cfg(feature = "stream")]
            Request::ShareJoin { link } => {
                let trimmed = link.trim();
                let valid = !trimmed.is_empty()
                    && !trimmed.chars().any(|c| c.is_control())
                    && (crate::stream::code::normalize(trimmed).is_some() || trimmed.starts_with("PRISMA-"));
                if !valid {
                    return fail(code::INVALID, "convite inválido");
                }
                if crate::pages::share::join_invite_ui(self, trimmed) {
                    Outcome::Done
                } else {
                    fail(code::FAILED, "não consegui abrir o compartilhamento")
                }
            }
            #[cfg(not(feature = "stream"))]
            Request::ShareJoin { .. } => Outcome::Failed(code::NOT_SUPPORTED, "indisponível".into()),
            Request::CaptureDirs => Outcome::CaptureDirs(self.cfg.cap_dir.clone()),
            Request::GameStarted { pid, exe, name } => {
                self.detector.hint(pid, &exe);
                let mut g = GAMES.lock().unwrap_or_else(|e| e.into_inner());
                g.retain(|(p, _)| *p != pid);
                g.push((pid, name));
                Outcome::Done
            }
            Request::GameStopped { pid } => {
                self.detector.unhint(pid);
                GAMES.lock().unwrap_or_else(|e| e.into_inner()).retain(|(p, _)| *p != pid);
                Outcome::Done
            }
            Request::MeterView { view } => {
                self.set_meter_view(match view {
                    MeterView::Off => crate::meter::VIEW_OFF,
                    MeterView::Compact => crate::meter::VIEW_COMPACT,
                    MeterView::Full => crate::meter::VIEW_FULL,
                });
                Outcome::Done
            }
            Request::Controllers => Outcome::Reply(Reply::Controllers { pads: crate::sys::pads::list().iter().map(controller_of).collect() }),
            Request::PadProfiles => Outcome::Reply(pad_profiles(self.cfg.pad_xbox)),
            Request::SetPadProfile { name } => {
                if !remap::enabled() {
                    Outcome::Failed(code::NOT_SUPPORTED, crate::i18n::tr("O controle como teclado e mouse está desligado").into_owned())
                } else if remap::switch_to(&name) {
                    Outcome::Done
                } else {
                    Outcome::Failed(code::INVALID, crate::i18n::tr("Esse perfil não existe").into_owned())
                }
            }
            Request::PadStop { on } => {
                if !remap::enabled() {
                    Outcome::Failed(code::NOT_SUPPORTED, crate::i18n::tr("O controle como teclado e mouse está desligado").into_owned())
                } else {
                    Outcome::Reply(Reply::Toggled { on: remap::set_stopped(on.unwrap_or(!remap::stopped())) })
                }
            }
            Request::PadMap { on } => {
                self.cfg.pad_map = on.unwrap_or(!self.cfg.pad_map);
                if self.cfg.pad_map {
                    self.cfg.pad_xbox = false;
                }
                self.cfg.save();
                self.apply_pads();
                Outcome::Reply(Reply::Toggled { on: self.cfg.pad_map })
            }
            Request::PadBridge { on } => {
                use crate::sys::xbridge::{stage, Stage};
                if !matches!(stage(), Stage::Ready | Stage::Reboot) {
                    Outcome::Failed(code::NOT_SUPPORTED, crate::i18n::tr("A ponte do controle Xbox não está instalada").into_owned())
                } else {
                    let on = on.unwrap_or(!self.cfg.pad_xbox);
                    self.cfg.pad_xbox = on;
                    if on {
                        self.cfg.pad_map = false;
                    }
                    self.cfg.save();
                    self.apply_pads();
                    Outcome::Reply(Reply::Toggled { on })
                }
            }
            Request::Keyboard { on } => {
                let on = on.unwrap_or(!crate::sys::osk::view().open);
                self.set_keyboard(on, None);
                Outcome::Reply(Reply::Toggled { on })
            }
            Request::PowerPlans => Outcome::Reply(Reply::PowerPlans {
                plans: power::list().into_iter().map(|p| PowerPlan { id: p.id, name: p.name }).collect(),
                active: power::active().unwrap_or_default(),
                fixed: self.cfg.plan_fixed.clone(),
                auto: self.cfg.power_auto,
            }),
            Request::SetPowerPlan { id } => self.link_power(&id),
            Request::Fullscreen { pid } => {
                let Some((h, exe)) = self.link_window(pid) else { return fail(code::NO_WINDOW, "Janela do jogo não encontrada") };
                let before = self.full.is_on(h);
                self.toggle_window(h, &exe);
                let on = self.full.is_on(h);
                if on == before {
                    return fail(code::FAILED, "Essa janela não pode ficar sem bordas");
                }
                Outcome::Reply(Reply::Toggled { on })
            }
            Request::Volume { pid, change } => {
                let pid = if pid == 0 { self.fg_info().map_or(0, |f| f.1) } else { pid };
                match audio::change_focused(pid, audio_change(change)) {
                    Some((vol, muted)) => Outcome::Reply(Reply::Volume { level: (vol * 100.0).round() as u32, muted }),
                    None => fail(code::NO_AUDIO, "O jogo ainda não tem som aberto"),
                }
            }
            Request::Hdr { on } => Outcome::Later(Box::new(move || hdr_reply(on))),
            Request::LaunchGame { exe, args, working_dir } => {
                if !autohdr::uses_prisma(&self.cfg, &exe) {
                    return fail(code::NOT_SUPPORTED, "O jogo não usa o HDR do Prisma");
                }
                let wd = working_dir.as_deref().map(str::trim).filter(|d| !d.is_empty());
                if wd.is_some_and(|d| !valid_work_dir(d)) {
                    return fail(code::INVALID, "Pasta de trabalho inválida");
                }
                if autohdr::open(&exe, &args, wd) { Outcome::Reply(Reply::Done) } else { fail(code::FAILED, "O Prisma não abriu o jogo") }
            }
            Request::Games { games, first } => {
                crate::games::receive(&mut self.cfg.games, games, first);
                self.cfg.save();
                self.invalidate();
                Outcome::Done
            }
            Request::NvidiaCatalog => {
                if !crate::pages::nvidia::available() {
                    return fail(code::NOT_SUPPORTED, "Sem placa NVIDIA");
                }
                let ver = drs::driver_version().unwrap_or(0);
                Outcome::Reply(Reply::NvidiaCatalog { settings: nv_shown(ver, true).map(|(g, s)| nv_setting(g, s)).collect() })
            }
            Request::NvidiaGet { exe } => {
                if !crate::pages::nvidia::available() {
                    return fail(code::NOT_SUPPORTED, "Sem placa NVIDIA");
                }
                let who = match nv_profile(&exe) {
                    Ok(w) => w,
                    Err(e) => return fail(code::INVALID, e),
                };
                let ver = drs::driver_version().unwrap_or(0);
                let ids: Vec<u32> = nv_shown(ver, who == Profile::Global).map(|(_, s)| s.id).collect();
                match drs::snapshot(&who, &ids) {
                    Some(snap) => Outcome::Reply(Reply::NvidiaValues {
                        values: ids
                            .iter()
                            .zip(snap.values)
                            .map(|(id, v)| NvidiaValue { id: *id, value: v.filter(|v| v.mine).map(|v| v.now), now: v.map(|v| v.now) })
                            .collect(),
                    }),
                    None => fail(code::FAILED, "O driver NVIDIA não respondeu"),
                }
            }
            Request::NvidiaSet { exe, id, value } => self.link_nvidia_set(&exe, id, value),
            Request::WindowShot { pid } => {
                let Some((h, _)) = self.link_window(pid) else { return fail(code::NO_WINDOW, "Janela do jogo não encontrada") };
                match self.save_window_shot(h) {
                    Some(path) => Outcome::Reply(Reply::Shot { path }),
                    None => fail(code::FAILED, "Não consegui capturar a janela"),
                }
            }
            Request::RecordScreen => {
                // Com gravação em andamento, para, como o atalho.
                self.toggle_record_of(false, None);
                Outcome::Reply(Reply::Toggled { on: self.is_recording() })
            }
            Request::RecordWindow { pid } => {
                // Com gravação em andamento, para, como o atalho.
                if self.is_recording() {
                    self.toggle_record_of(true, None);
                    return Outcome::Reply(Reply::Toggled { on: false });
                }
                let Some((h, _)) = self.link_window(pid) else { return fail(code::NO_WINDOW, "Janela do jogo não encontrada") };
                self.toggle_record_of(true, Some(h));
                Outcome::Reply(Reply::Toggled { on: self.is_recording() })
            }
            #[cfg(feature = "stream")]
            Request::ShareAsk { name, perms, code } => {
                let rx = self.share_ask(&crate::stream::net::clean_name(&name), &crate::stream::perms_text(perms), code.as_deref());
                // Espera na thread do pipe com limite de 60 s para não travar o pipe -share indefinidamente.
                Outcome::Later(Box::new(move || {
                    let (allow, trust) = rx.recv_timeout(Duration::from_secs(60)).unwrap_or((false, false));
                    Reply::ShareAnswer { allow, trust }
                }))
            }
            #[cfg(not(feature = "stream"))]
            Request::ShareAsk { .. } => Outcome::Failed(code::NOT_SUPPORTED, "indisponível".into()),
            Request::Options { exe, pid } => self.link_options(&procs::exe_name(&exe), pid),
            #[cfg(feature = "stream")]
            Request::ShareInviteForGame { exe, minutes, perms, temporary, .. } => self.link_arm_invite(procs::exe_name(&exe), minutes, perms, temporary.unwrap_or(false)),
            #[cfg(not(feature = "stream"))]
            Request::ShareInviteForGame { .. } => fail(code::NOT_SUPPORTED, "indisponível"),
            Request::ShareInviteCancel { exe } => {
                let exe = procs::exe_name(&exe);
                let mut g = GAME_INVITE.lock().unwrap_or_else(|e| e.into_inner());
                if g.as_ref().is_some_and(|(i, _, _, _)| exe.is_empty() || i.exe.eq_ignore_ascii_case(&exe)) {
                    *g = None;
                }
                Outcome::Done
            }
            Request::SetOption { exe, pid, option } => self.link_set_option(&exe, pid, option),
            #[cfg(feature = "stream")]
            Request::FilesIdentity => Outcome::Later(Box::new(|| match crate::stream::files::identity_info() {
                Ok((main_id, files_id, addrs)) => Reply::FilesIdentity { main_id, files_id, addrs },
                Err(e) => Reply::Failed { code: code::FAILED.into(), reason: e },
            })),
            #[cfg(feature = "stream")]
            Request::FilesStatus => {
                let s = crate::stream::files::snapshot();
                Outcome::Reply(Reply::files_status_fitted(s.active, s.peers, s.transfers))
            }
            #[cfg(feature = "stream")]
            Request::FilesSetActive { on } => match crate::stream::files::set_active(on) {
                Ok(()) => {
                    files_changed();
                    Outcome::Done
                }
                Err(e) => fail(code::INVALID, &e),
            },
            #[cfg(feature = "stream")]
            Request::FilesAdd { paths } => {
                if paths.is_empty() || paths.iter().any(|p| p.trim().is_empty() || p.chars().any(|c| c.is_control())) {
                    return fail(code::INVALID, "caminho inválido");
                }
                Outcome::Later(Box::new(move || match crate::stream::files::add_paths(&paths, true) {
                    Ok(_) => {
                        files_changed();
                        Reply::Done
                    }
                    Err(e) => Reply::Failed { code: code::INVALID.into(), reason: e },
                }))
            }
            #[cfg(feature = "stream")]
            Request::FilesAddTargeted { paths, allow_peers, exclusive } => {
                if paths.is_empty() || paths.iter().any(|p| p.trim().is_empty() || p.chars().any(|c| c.is_control())) {
                    return fail(code::INVALID, "caminho inválido");
                }
                Outcome::Later(Box::new(move || match crate::stream::files::add_paths_targeted(&paths, &allow_peers, exclusive) {
                    Ok((main_id, files_id, addrs, items)) => {
                        files_changed();
                        let mut reply = Reply::FilesAdded { main_id, files_id, addrs, items };
                        fit_reply(&mut reply);
                        reply
                    }
                    Err(e) => Reply::Failed { code: code::INVALID.into(), reason: e },
                }))
            }
            #[cfg(feature = "stream")]
            Request::FilesDownloadFrom { peer_id, files_id, addrs, share_id, dest } => {
                let dest_dir = dest.filter(|d| !d.trim().is_empty()).unwrap_or_else(|| self.cfg.files_dest.clone());
                Outcome::Later(Box::new(move || match crate::stream::files::start_download_from(&peer_id, files_id.as_deref(), &addrs, share_id, &dest_dir) {
                    Ok(transfer_id) => {
                        files_changed();
                        Reply::FileTransferStarted { transfer_id }
                    }
                    Err(e) => Reply::Failed { code: code::INVALID.into(), reason: e },
                }))
            }
            #[cfg(feature = "stream")]
            Request::FilesRemove { id } => match crate::stream::files::remove_item(id) {
                Ok(()) => {
                    files_changed();
                    Outcome::Done
                }
                Err(e) => fail(code::INVALID, &e),
            },
            #[cfg(feature = "stream")]
            Request::FilesDownload { peer_id, share_id, dest } => {
                let dest_dir = dest.filter(|d| !d.trim().is_empty()).unwrap_or_else(|| self.cfg.files_dest.clone());
                Outcome::Later(Box::new(move || match crate::stream::files::start_download(&peer_id, share_id, &dest_dir) {
                    Ok(transfer_id) => {
                        files_changed();
                        Reply::FileTransferStarted { transfer_id }
                    }
                    Err(e) => Reply::Failed { code: code::INVALID.into(), reason: e },
                }))
            }
            #[cfg(feature = "stream")]
            Request::FilesCancel { transfer_id } => match crate::stream::files::cancel_transfer(transfer_id) {
                Ok(()) => {
                    files_changed();
                    Outcome::Done
                }
                Err(e) => fail(code::INVALID, &e),
            },
            #[cfg(not(feature = "stream"))]
            Request::FilesIdentity
            | Request::FilesStatus
            | Request::FilesSetActive { .. }
            | Request::FilesAdd { .. }
            | Request::FilesAddTargeted { .. }
            | Request::FilesRemove { .. }
            | Request::FilesDownload { .. }
            | Request::FilesDownloadFrom { .. }
            | Request::FilesCancel { .. } => Outcome::Failed(code::NOT_SUPPORTED, "indisponível".into()),
            // `Watch` fica no prisma-link; `LauncherGuide` e os saves, na thread do pipe: não chegam aqui.
            Request::Hello { .. }
            | Request::Unknown
            | Request::Watch
            | Request::LauncherGuide { .. }
            | Request::SaveBackup { .. }
            | Request::BackupUploadPack { .. }
            | Request::SaveSync { .. }
            | Request::SaveSlots { .. }
            | Request::SaveRestore { .. }
            | Request::SaveConfig { .. }
            | Request::SaveSlotEdit { .. }
            | Request::SaveDownload { .. }
            | Request::SaveStatus { .. }
            | Request::SaveGames
            | Request::SaveSlotsJob { .. }
            | Request::SaveGamesJob => Outcome::Done,
        }
    }

    /// O estado da barra do launcher para o jogo `exe` (só o nome do .exe). O que vem do config sai
    /// aqui; som, HDR e Compartilhar são lidos na thread do pipe, sem segurar a janela.
    fn link_options(&self, exe: &str, pid: u32) -> Outcome {
        let same = |e: &str| !exe.is_empty() && e.eq_ignore_ascii_case(exe);
        let c = &self.cfg;
        let snd = c.snd_apps.iter().find(|a| same(&a.exe));
        let (audio_out_id, audio_in_id) = snd.map_or_else(Default::default, |a| (a.output.clone(), a.input.clone()));
        let game = c.meter_games.iter().find(|g| same(&g.exe));
        let meter = match game.map_or(0, |g| g.show) {
            1 => MeterView::Compact,
            2 => MeterView::Full,
            _ => MeterView::Off,
        };
        // A mesma conta do Medidor ao abrir o jogo.
        let hdr_on_launch = match game.map(|g| g.hdr) {
            Some(1) => true,
            Some(2) => false,
            listed => match c.meter_hdr {
                1 => listed.is_some(),
                2 => true,
                _ => false,
            },
        };
        let volume = snd.filter(|a| a.pinned && a.volume >= 0).map(|a| a.volume as u32);
        let fps_limit = match game {
            Some(g) if g.limit_mode == 1 => FpsLimit::Auto,
            Some(g) if g.limit_mode == 2 => FpsLimit::Manual(g.limit_fps),
            _ => FpsLimit::Off,
        };
        let auto_hdr = match c.hdr_games.iter().find(|h| same(&h.exe)).map_or(0, |h| h.mode) {
            autohdr::AUTO | autohdr::AUTO10 => Some(true),
            autohdr::OFF | autohdr::RTX | autohdr::PRISMA => Some(false),
            _ => None,
        };
        let replay = ReplayOptions {
            on: c.replay_on,
            secs: c.replay_secs,
            target: if c.cap_target == 1 { ShareMode::Game } else { ShareMode::Screen },
            resolution: match c.cap_mode {
                1 => ReplayResolution::P2160,
                2 => ReplayResolution::P1440,
                3 => ReplayResolution::P1080,
                _ => ReplayResolution::Native,
            },
            hdr: c.cap_hdr,
        };
        let fullscreenizer = c.fs_auto(exe);
        let optimize = !c.opt_skip.iter().any(|e| same(e));
        let eq_profile = c.eq_apps.iter().find(|(e, _)| same(e)).map(|(_, p)| p.clone()).unwrap_or_default();
        let eq_out = audio_out_id.clone();
        let hdr_game = c.hdr_games.iter().find(|h| same(&h.exe));
        let hdr_mode = HDR_MODES.iter().find(|m| m.1 == hdr_game.map_or(autohdr::DEFAULT, |h| h.mode)).map_or(HdrMode::Default, |m| m.0);
        // Só a marca feita à mão, como a aba HDR: o que o gancho viu não é escolha.
        let native_hdr = match hdr_game.map_or(autohdr::NATIVE_UNKNOWN, |h| h.native) {
            autohdr::NATIVE_YES => Some(true),
            autohdr::NATIVE_NO => Some(false),
            _ => None,
        };
        let recording = self.is_recording();
        let recording_target = recording.then_some(if self.rec_window { ShareMode::Game } else { ShareMode::Screen });
        let exe = exe.to_string();
        Outcome::Later(Box::new(move || {
            let same = |e: &str| !exe.is_empty() && e.eq_ignore_ascii_case(&exe);
            let devices = |capture| {
                let def = audio::default_id(capture).unwrap_or_default();
                audio::devices(capture).into_iter().map(|d| AudioDevice { default: d.id == def, id: d.id, name: d.name }).collect()
            };
            // O perfil de shader é um arquivo: lê aqui, na thread do pipe.
            let shader = (!exe.is_empty()).then(|| crate::shader_profile::Profile::load(&crate::shader_profile::path_for(std::path::Path::new(&exe))).ok()).flatten();
            let sessions: Vec<_> = if pid != 0 { audio::for_process(pid) } else { audio::sessions().into_iter().filter(|s| same(&s.exe)).collect() };
            let mut reply = Reply::Options {
                meter,
                fps_limit,
                hdr: crate::sys::hdr::hdr_output().map(|h| h.2),
                auto_hdr,
                auto_hdr_windows: autohdr::global_on(),
                hdr_on_launch,
                audio_out: devices(false),
                audio_in: devices(true),
                audio_out_id,
                audio_in_id,
                volume,
                muted: sessions.first().is_some_and(|s| s.muted),
                share_mode: if share_window() { ShareMode::Game } else { ShareMode::Screen },
                replay,
                fullscreenizer,
                optimize,
                rev: 0,
                invite: GAME_INVITE.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|(i, _, _, _)| i.clone()),
                eq_profiles: crate::sys::eq::profiles(&crate::sys::eq::guid_of(&if eq_out.is_empty() { audio::default_id(false).unwrap_or_default() } else { eq_out })),
                eq_profile,
                hdr_mode,
                native_hdr,
                shaders: shader.as_ref().is_some_and(|p| p.on),
                shader_preset: shader.as_ref().map(crate::pages::shaders::preset_of).unwrap_or_default(),
                shader_presets: crate::pages::shaders::offered(),
                recording,
                recording_target,
            };
            fit_reply(&mut reply);
            let r = rev_of(&reply);
            if let Reply::Options { rev, .. } = &mut reply {
                *rev = r;
            }
            reply
        }))
    }

    /// Arma o convite só do jogo `exe`; se o jogo já está em primeiro plano, cria agora.
    #[cfg(feature = "stream")]
    fn link_arm_invite(&mut self, exe: String, minutes: Option<u32>, perms: Option<u8>, temporary: bool) -> Outcome {
        if exe.is_empty() {
            return fail(code::INVALID, "Falta o .exe do jogo");
        }
        let armed = GameInvite { exe: exe.clone(), state: InviteState::Armed, code: String::new(), link: String::new(), reason: String::new() };
        *GAME_INVITE.lock().unwrap_or_else(|e| e.into_inner()) = Some((armed, minutes, perms, temporary));
        if self.fg_info().is_some_and(|(_, _, e)| e.eq_ignore_ascii_case(&exe)) {
            self.link_game_entered(&exe);
        }
        Outcome::Done
    }

    /// O jogo `game` entrou: com convite armado para ele, escolhe a janela no Compartilhar tela e
    /// cria o convite. O código chega pelo registro, numa thread, e aparece no `Options`.
    #[cfg(feature = "stream")]
    pub fn link_game_entered(&mut self, game: &str) {
        let Some((h, _, _)) = self.fg_info().filter(|(_, _, e)| e.eq_ignore_ascii_case(game)) else {
            return;
        };
        let (minutes, perms, temporary) = {
            let mut g = GAME_INVITE.lock().unwrap_or_else(|e| e.into_inner());
            let Some((i, m, p, t)) = g.as_mut().filter(|(i, _, _, _)| i.state == InviteState::Armed && i.exe.eq_ignore_ascii_case(game)) else { return };
            i.state = InviteState::Creating;
            (*m, *p, *t)
        };
        options_changed(game);
        let pid = procs::window_pid(h);
        let prev_window = crate::stream::Opts::load().window;
        let res = match self.link_share_mode(ShareMode::Game, pid) {
            Outcome::Failed(_, reason) => Err(reason),
            _ => match crate::pages::share::create_invite_quiet_ex(self, minutes, perms, temporary) {
                Some(ok) => Ok(ok),
                None => {
                    let mut opts = crate::stream::Opts::load();
                    if opts.window != prev_window {
                        opts.window = prev_window;
                        let _ = opts.save();
                        crate::pages::share::reload_opts();
                        options_changed("");
                    }
                    Err("não deu para criar o convite".to_string())
                }
            },
        };
        let game = game.to_string();
        match res {
            Err(reason) => invite_done(&game, Reply::ShareInviteFailed { reason }),
            Ok((log, pid)) => {
                std::thread::spawn(move || invite_done(&game, wait_invite(&log, INVITE_WAIT, || crate::sys::procs::is_alive(pid))));
            }
        }
    }

    /// Muda uma opção da barra, como a tela do Prisma que cuida dela.
    fn link_set_option(&mut self, exe_path: &str, pid: u32, option: OptionValue) -> Outcome {
        let exe = procs::exe_name(exe_path);
        // O caminho completo só serve à lista das telas; um nome sozinho fica sem caminho.
        let path = if exe_path.contains('\\') { exe_path } else { "" };
        let per_game = !matches!(option, OptionValue::ShareMode(_) | OptionValue::Replay(_) | OptionValue::Unknown(_));
        if per_game && exe.is_empty() {
            return fail(code::INVALID, "Falta o .exe do jogo");
        }
        match option {
            OptionValue::FpsLimit(limit) => {
                if matches!(limit, FpsLimit::Manual(f) if !(20..=1023).contains(&f)) {
                    return fail(code::INVALID, "Valor fora das opções");
                }
                self.add_meter_game(&exe, path);
                let first = crate::meter::first_limit(self.refresh_hz());
                let Some(g) = self.cfg.meter_games.iter_mut().find(|g| g.exe.eq_ignore_ascii_case(&exe)) else { return fail(code::FAILED, "Valor fora das opções") };
                match limit {
                    FpsLimit::Off => g.limit_mode = 0,
                    FpsLimit::Auto => {
                        g.limit_mode = 1;
                        g.limit_fps = first;
                        g.measured = false;
                    }
                    FpsLimit::Manual(f) => {
                        g.limit_mode = 2;
                        g.limit_fps = f;
                    }
                }
                let g = g.clone();
                self.cfg.save();
                // Com injeção, o limite vale sem o driver NVIDIA.
                if !crate::meter::write_limit(&g) && !crate::meter::uses_injection(&g) {
                    return fail(code::FAILED, "Não consegui gravar no driver NVIDIA.");
                }
            }
            OptionValue::AutoHdr(on) => {
                let mode = match on {
                    Some(true) => HdrMode::Auto,
                    Some(false) => HdrMode::Off,
                    None => HdrMode::Default,
                };
                if let Err(o) = self.link_hdr_mode(&exe, path, mode) {
                    return o;
                }
            }
            OptionValue::HdrMode(mode) => {
                if let Err(o) = self.link_hdr_mode(&exe, path, mode) {
                    return o;
                }
            }
            OptionValue::NativeHdr(mark) => {
                let n = match mark {
                    Some(true) => autohdr::NATIVE_YES,
                    Some(false) => autohdr::NATIVE_NO,
                    None => autohdr::NATIVE_UNKNOWN,
                };
                match self.cfg.hdr_games.iter_mut().find(|h| h.exe.eq_ignore_ascii_case(&exe)) {
                    Some(h) => h.native = n,
                    None if mark.is_some() => self.cfg.hdr_games.push(crate::config::HdrGame { exe: exe.clone(), path: path.to_string(), native: n, ..Default::default() }),
                    None => {}
                }
                self.cfg.save();
            }
            OptionValue::Shaders(on) => {
                let prof_path = crate::shader_profile::path_for(std::path::Path::new(exe_path));
                let has = prof_path.exists();
                // Criar o perfil precisa do caminho inteiro, com `\` ou `/`; só o nome não basta.
                let full = exe_path.contains(['\\', '/']);
                // Sem perfil, desligar já é o que ele está.
                if has || on {
                    if !has && !full {
                        return fail(code::INVALID, "Falta o .exe do jogo");
                    }
                    let check_exe = if full {
                        Some(exe_path.to_string())
                    } else {
                        crate::shader_profile::Profile::load(&prof_path)
                            .ok()
                            .map(|p| p.exe.to_string_lossy().into_owned())
                    };
                    if on && check_exe.as_deref().is_some_and(crate::meter::anti_cheat) {
                        return fail(code::NOT_SUPPORTED, "Jogo com anti-cheat: o shader não entra nele");
                    }
                    if let Err(e) = crate::pages::shaders::edit_game(self, exe_path, on, |p| p.on = on) {
                        return fail(code::FAILED, e);
                    }
                }
            }
            OptionValue::ShaderPreset(name) => {
                let prof_path = crate::shader_profile::path_for(std::path::Path::new(exe_path));
                let has = prof_path.exists();
                // Criar o perfil precisa do caminho inteiro, com `\` ou `/`; só o nome não basta.
                let full = exe_path.contains(['\\', '/']);
                let file = match name.is_empty() {
                    true => None,
                    false => match crate::pages::shaders::preset_file(&name) {
                        Some(f) => Some(f),
                        None => return fail(code::INVALID, "Valor fora das opções"),
                    },
                };
                // Sem perfil, tirar os passes já é o que ele está. O perfil novo nasce desligado: ligar é o `Shaders`.
                if has || file.is_some() {
                    if !has && !full {
                        return fail(code::INVALID, "Falta o .exe do jogo");
                    }
                    let check_exe = if full {
                        Some(exe_path.to_string())
                    } else {
                        crate::shader_profile::Profile::load(&prof_path)
                            .ok()
                            .map(|p| p.exe.to_string_lossy().into_owned())
                    };
                    if file.is_some() && check_exe.as_deref().is_some_and(crate::meter::anti_cheat) {
                        return fail(code::NOT_SUPPORTED, "Jogo com anti-cheat: o shader não entra nele");
                    }
                    let set = |p: &mut crate::shader_profile::Profile| {
                        p.passes.clear();
                        p.params.clear();
                        if let Some(f) = file {
                            crate::shader_profile::add_pass(p, f);
                        }
                    };
                    if let Err(e) = crate::pages::shaders::edit_game(self, exe_path, false, set) {
                        return fail(code::FAILED, e);
                    }
                }
            }
            OptionValue::AudioOut(id) if !id.is_empty() && !audio::devices(false).iter().any(|d| d.id == id) => {
                return fail(code::INVALID, "Valor fora das opções");
            }
            OptionValue::AudioIn(id) if !id.is_empty() && !audio::devices(true).iter().any(|d| d.id == id) => {
                return fail(code::INVALID, "Valor fora das opções");
            }
            OptionValue::AudioOut(id) => crate::pages::volume::set_device(self, &exe, path, false, id),
            OptionValue::AudioIn(id) => crate::pages::volume::set_device(self, &exe, path, true, id),
            OptionValue::ShareMode(mode) => return self.link_share_mode(mode, pid),
            OptionValue::Replay(r) => {
                if ![15, 30, 60, 120].contains(&r.secs) {
                    return fail(code::INVALID, "Valor fora das opções");
                }
                let c = &mut self.cfg;
                let toggled = c.replay_on != r.on;
                c.replay_on = r.on;
                c.replay_secs = r.secs;
                c.cap_hdr = r.hdr;
                c.cap_target = if r.target == ShareMode::Game { 1 } else { 0 };
                c.cap_mode = match r.resolution {
                    ReplayResolution::Native => 0,
                    ReplayResolution::P2160 => 1,
                    ReplayResolution::P1440 => 2,
                    ReplayResolution::P1080 => 3,
                };
                c.save();
                if toggled {
                    self.replay_changed();
                }
            }
            OptionValue::Fullscreenizer(on) => {
                self.cfg.fs_note(&exe, path);
                if let Some(a) = self.cfg.fs_apps.iter_mut().find(|a| a.exe.eq_ignore_ascii_case(&exe)) {
                    a.auto = on;
                }
                self.cfg.save();
            }
            OptionValue::Optimize(on) => {
                self.cfg.opt_skip.retain(|e| !e.eq_ignore_ascii_case(&exe));
                if !on {
                    self.cfg.opt_skip.push(exe);
                }
                self.cfg.save();
            }
            OptionValue::Meter(view) => {
                self.add_meter_game(&exe, path);
                if let Some(g) = self.cfg.meter_games.iter_mut().find(|g| g.exe.eq_ignore_ascii_case(&exe)) {
                    g.show = match view {
                        MeterView::Compact => 1,
                        MeterView::Full => 2,
                        _ => 0,
                    };
                }
                self.cfg.save();
            }
            OptionValue::HdrOnLaunch(on) => {
                self.add_meter_game(&exe, path);
                // Desligado volta à regra geral, a não ser que ela ligue: aí o jogo fica em "não liga".
                let rule_on = self.cfg.meter_hdr != 0;
                if let Some(g) = self.cfg.meter_games.iter_mut().find(|g| g.exe.eq_ignore_ascii_case(&exe)) {
                    g.hdr = match (on, rule_on) {
                        (true, _) => 1,
                        (false, true) => 2,
                        (false, false) => 0,
                    };
                }
                self.cfg.save();
            }
            OptionValue::Volume(Some(v)) if v > 100 => return fail(code::INVALID, "Valor fora das opções"),
            OptionValue::Volume(v) => {
                crate::pages::volume::set_pinned(self, &exe, path, v.is_some(), v.map(|v| v as f32 / 100.0));
                // Com o jogo aberto, vale já.
                if let (Some(v), true) = (v, pid != 0) {
                    for s in audio::for_process(pid) {
                        if v > 0 {
                            s.set_mute(false);
                        }
                        s.set_volume(v as f32 / 100.0);
                    }
                }
            }
            OptionValue::EqProfile(name) => {
                let guid = crate::sys::eq::guid_of(&self.eq_device(&exe));
                if !name.is_empty() && !crate::sys::eq::profiles(&guid).contains(&name) {
                    return fail(code::INVALID, "Valor fora das opções");
                }
                self.cfg.eq_apps.retain(|(e, _)| !e.eq_ignore_ascii_case(&exe));
                if !name.is_empty() {
                    self.cfg.eq_apps.push((exe.clone(), name));
                }
                self.cfg.save();
                // Com o jogo aberto, o próximo `eq_tick` troca o som.
            }
            OptionValue::Unknown(_) => return fail(code::NOT_SUPPORTED, "indisponível"),
        }
        self.invalidate();
        Outcome::Done
    }

    /// Grava o modo de HDR do jogo, como a aba HDR; `Rtx` só com placa NVIDIA, e modo desconhecido nunca.
    fn link_hdr_mode(&mut self, exe: &str, path: &str, mode: HdrMode) -> Result<(), Outcome> {
        if mode == HdrMode::Unknown || mode == HdrMode::Rtx && !autohdr::nvidia() {
            return Err(fail(code::NOT_SUPPORTED, "indisponível"));
        }
        let n = HDR_MODES.iter().find(|m| m.0 == mode).map_or(autohdr::DEFAULT, |m| m.1);
        if !crate::pages::meter::set_auto_hdr(self, exe, path, n) {
            return Err(fail(code::FAILED, autohdr::refusal(n)));
        }
        self.cfg.save();
        Ok(())
    }

    /// Tela inteira ou só a janela do jogo, como a escolha da página Compartilhar tela.
    #[cfg(feature = "stream")]
    fn link_share_mode(&mut self, mode: ShareMode, pid: u32) -> Outcome {
        let mut opts = crate::stream::Opts::load();
        opts.window = match mode {
            ShareMode::Screen => (0, 0),
            ShareMode::Game => {
                // Sem `pid` não há jogo: a janela em primeiro plano seria a do launcher.
                let Some((h, _)) = self.link_window(pid).filter(|_| pid != 0) else { return fail(code::NO_WINDOW, "Janela do jogo não encontrada") };
                (h.0 as usize as u64, procs::window_pid(h))
            }
        };
        if opts.save().is_err() {
            return fail(code::FAILED, "Não deu para salvar. Com o serviço, abra o Prisma como administrador.");
        }
        crate::pages::share::reload_opts();
        options_changed("");
        self.invalidate();
        Outcome::Done
    }

    #[cfg(not(feature = "stream"))]
    fn link_share_mode(&mut self, _: ShareMode, _: u32) -> Outcome {
        fail(code::NOT_SUPPORTED, "indisponível")
    }

    /// A janela do jogo que o launcher abriu; `pid` 0 é a janela em primeiro plano, como os atalhos.
    fn link_window(&self, pid: u32) -> Option<(HWND, String)> {
        if pid == 0 {
            return self.fg_info().map(|(h, _, exe)| (h, exe));
        }
        let h = procs::main_window(pid)?;
        let exe = procs::image_path(procs::window_pid(h)).map(|p| procs::exe_name(&p)).unwrap_or_default();
        Some((h, exe))
    }

    /// Plano fixo, como a página Energia com a troca automática desligada; vazio volta à troca.
    pub(crate) fn link_power(&mut self, id: &str) -> Outcome {
        let plans = power::list();
        let fixed = match fixed_plan(id, &plans) {
            Ok(f) => f,
            Err(e) => return fail(code::INVALID, e),
        };
        let cfg_changed = apply_power_cfg(&mut self.cfg.power_auto, &mut self.cfg.plan_fixed, &fixed);
        self.cfg.save();
        let switched = self.apply_power_choice();
        self.invalidate();
        if !switched && cfg_changed {
            options_changed("");
        }
        match fixed {
            Some(f) if !self.active_plan.eq_ignore_ascii_case(&f) => fail(code::FAILED, "O Windows não trocou o plano"),
            _ => Outcome::Done,
        }
    }

    fn link_nvidia_set(&mut self, exe: &str, id: u32, value: Option<u32>) -> Outcome {
        if !crate::pages::nvidia::available() {
            return fail(code::NOT_SUPPORTED, "Sem placa NVIDIA");
        }
        let who = match nv_profile(exe).and_then(|w| nv_check(drs::driver_version().unwrap_or(0), &w, id, value).map(|_| w)) {
            Ok(w) => w,
            Err(e) => return fail(code::INVALID, e),
        };
        let ok = drs::write(&who, &[(id, value)]);
        crate::config::log(&format!(
            "driver NVIDIA pelo launcher: {} 0x{id:08X} = {} ({ok})",
            if exe.is_empty() { "global" } else { exe },
            value.map_or("padrão".into(), |v| format!("0x{v:08X}"))
        ));
        // O jogo entra na lista da página, como quando a pessoa escolhe por lá.
        if !exe.is_empty() && !self.cfg.nv_games.iter().any(|g| g.eq_ignore_ascii_case(exe)) {
            self.cfg.nv_games.push(exe.to_string());
            self.cfg.save();
        }
        crate::pages::nvidia::stale();
        self.invalidate();
        if ok {
            Outcome::Done
        } else {
            fail(code::FAILED, "O driver não aceitou a mudança")
        }
    }
}

fn audio_change(c: VolumeChange) -> audio::Change {
    match c {
        VolumeChange::Step(n) => audio::Change::Step(n),
        VolumeChange::Set(v) => audio::Change::Set(v.min(100) as f32 / 100.0),
        VolumeChange::ToggleMute => audio::Change::ToggleMute,
    }
}

/// O plano pedido, com o id como o Windows escreve; `None` é a troca automática.
fn fixed_plan(id: &str, plans: &[power::Plan]) -> Result<Option<String>, &'static str> {
    if id.is_empty() {
        return Ok(None);
    }
    plans.iter().find(|p| p.id.eq_ignore_ascii_case(id)).map(|p| Some(p.id.clone())).ok_or("Esse plano não existe")
}

/// Atualiza `power_auto` e `plan_fixed` a partir da escolha e diz se o que `PowerPlans` mostra mudou.
fn apply_power_cfg(power_auto: &mut bool, plan_fixed: &mut String, fixed: &Option<String>) -> bool {
    let before = (*power_auto, plan_fixed.clone());
    match fixed {
        None => *power_auto = true,
        Some(f) => {
            *power_auto = false;
            *plan_fixed = f.clone();
        }
    }
    *power_auto != before.0 || !plan_fixed.eq_ignore_ascii_case(&before.1)
}

/// Liga, desliga ou alterna o HDR da tela. Espera até 6 s (abaixo do prazo de 10 s do launcher).
fn hdr_reply(on: Option<bool>) -> Reply {
    let failed = |c: &str, r: &str| Reply::Failed { code: c.into(), reason: crate::i18n::tr(r).into_owned() };
    let Some((adapter, output, now)) = crate::sys::hdr::hdr_output() else { return failed(code::NOT_SUPPORTED, "Nenhuma tela aceita HDR") };
    let want = on.unwrap_or(!now);
    if want == now {
        return Reply::Toggled { on: want };
    }
    if crate::sys::hdr::set_hdr_for(adapter, output, want, Duration::from_secs(6)) {
        options_changed("");
        Reply::Toggled { on: want }
    } else {
        failed(code::FAILED, "O Windows não trocou o HDR")
    }
}

/// Opções que este driver tem, com o grupo; sem as da placa toda fora do perfil global.
fn nv_shown(ver: u32, global: bool) -> impl Iterator<Item = (&'static str, &'static Setting)> {
    nvset::GROUPS
        .iter()
        .flat_map(|(g, list)| list.iter().map(move |s| (*g, s)))
        .filter(move |(_, s)| s.min_driver <= ver && (global || !s.global_only))
}

fn nv_setting(group: &str, s: &Setting) -> NvidiaSetting {
    let tr = |t: &str| crate::i18n::tr(t).into_owned();
    NvidiaSetting {
        id: s.id,
        name: tr(s.name),
        group: tr(group),
        global_only: s.global_only,
        kind: match &s.kind {
            Kind::List(l) => NvidiaKind::List(l.iter().map(|(v, n)| (*v, tr(n))).collect()),
            Kind::Number { min, max, step, unit, .. } => NvidiaKind::Number { min: *min, max: *max, step: *step, unit: unit.to_string() },
        },
    }
}

/// Perfil do pedido: vazio é o global; o jogo vem pelo nome do executável, sem pasta.
fn nv_profile(exe: &str) -> Result<Profile, &'static str> {
    if exe.is_empty() {
        return Ok(Profile::Global);
    }
    let ok = exe.len() > 4 && exe.to_ascii_lowercase().ends_with(".exe") && !exe.contains(['\\', '/', ':']);
    if ok {
        Ok(Profile::Game(exe.to_string()))
    } else {
        Err("Nome de executável inválido")
    }
}

/// O valor pedido precisa ser um que a página aceitaria.
fn nv_check(ver: u32, who: &Profile, id: u32, value: Option<u32>) -> Result<(), &'static str> {
    let Some((_, s)) = nv_shown(ver, *who == Profile::Global).find(|(_, s)| s.id == id) else { return Err("O Prisma não conhece essa opção") };
    let Some(v) = value else { return Ok(()) };
    let fits = match &s.kind {
        Kind::List(l) => l.iter().any(|x| x.0 == v),
        Kind::Number { min, max, .. } => (*min..=*max).contains(&v),
    };
    if fits {
        Ok(())
    } else {
        Err("Valor fora das opções")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::sync_channel;
    use std::time::Duration;

    #[test]
    fn caps_follow_features() {
        for nvidia in [false, true] {
            let caps = caps_with(nvidia, |_| true);
            let has = |c: &str| caps.iter().any(|x| x == c);
            for c in [
                cap::PAGE_METER, cap::PAGE_SHARE, cap::PAGE_GAME_PROFILE, cap::PAGE_BACKUP, cap::PAGE_SHADERS,
                cap::SAVE_REPLAY, cap::GAME_EVENTS, cap::CAPTURE_DIRS,
                cap::METER_VIEW, cap::POWER_PLAN, cap::FULLSCREEN, cap::SOUND_VOLUME, cap::HDR,
                cap::WINDOW_SHOT, cap::RECORD_WINDOW, cap::RECORD_SCREEN, cap::RECORD_STATE, cap::PAGE_ENERGY, cap::PAGE_FULLSCREEN,
                cap::PAGE_SOUND, cap::PAGE_HDR, cap::PAGE_CAPTURE, cap::PAGE_CONTROLLERS, cap::CONTROLLERS,
                cap::CONTROLLERS_MAPPING, cap::CONTROLLERS_KEYBOARD, cap::OPTIONS, cap::METER_FPS_LIMIT,
                cap::HDR_AUTO, cap::SOUND_DEVICES, cap::REPLAY_OPTIONS, cap::FULLSCREENIZER, cap::OPTIMIZE,
                cap::METER_ON_LAUNCH, cap::HDR_ON_LAUNCH, cap::SOUND_GAME_VOLUME, cap::SOUND_EQ,
                cap::LAUNCH_HDR, cap::LAUNCH_HDR_WORKDIR, cap::GAMES, cap::HDR_MODE, cap::HDR_NATIVE, cap::SHADERS, cap::SHADERS_PRESET,
                cap::WATCH, cap::CONTROLLERS_GUIDE, cap::CAPTURE_GAME_DIRS, cap::SAVES, cap::SAVES_DOWNLOAD, cap::SAVES_GAMES, cap::SAVES_ASYNC, cap::BACKUP_PACK,
            ] {
                assert!(has(c), "{c}");
            }
            assert_eq!(has(cap::SHARE_INVITE), cfg!(feature = "stream"));
            assert_eq!(has(cap::SHARE_INVITE_MINUTES), cfg!(feature = "stream"));
            assert_eq!(has(cap::SHARE_ASK), cfg!(feature = "stream"));
            assert_eq!(has(cap::SHARE_MODE), cfg!(feature = "stream"));
            assert_eq!(has(cap::SHARE_INVITE_GAME), cfg!(feature = "stream"));
            assert_eq!(has(cap::FILES), cfg!(feature = "stream"));
            assert_eq!(has(cap::CONTROLLERS_BRIDGE), cfg!(feature = "stream"));
            assert_eq!(has(cap::NVIDIA), nvidia);
            assert_eq!(has(cap::PAGE_NVIDIA), nvidia);
        }
        let off = caps_with(true, |p| !matches!(p, Page::Backup | Page::Games | Page::Shaders | Page::Nvidia | Page::Share));
        let has_off = |c: &str| off.iter().any(|x| x == c);
        for absent in [
            cap::SAVES, cap::SAVES_DOWNLOAD, cap::SAVES_GAMES, cap::SAVES_ASYNC, cap::BACKUP_PACK, cap::PAGE_BACKUP,
            cap::GAMES, cap::PAGE_GAME_PROFILE,
            cap::SHADERS, cap::SHADERS_PRESET, cap::PAGE_SHADERS,
            cap::NVIDIA, cap::PAGE_NVIDIA,
            cap::FILES, cap::PAGE_SHARE,
        ] {
            assert!(!has_off(absent), "{absent}");
        }
        assert!(has_off(cap::GAME_EVENTS) && has_off(cap::OPTIONS) && has_off(cap::WATCH) && has_off(cap::PAGE_METER));
    }

    #[test]
    fn hdr_modes_cover_every_number_of_the_hdr_page() {
        for (n, _, _) in autohdr::MODES {
            assert!(HDR_MODES.iter().any(|m| m.1 == n), "{n}");
        }
        for (i, a) in HDR_MODES.iter().enumerate() {
            assert!(HDR_MODES.iter().skip(i + 1).all(|b| a.0 != b.0 && a.1 != b.1));
        }
    }

    #[test]
    fn every_new_request_gets_an_answer() {
        let answer = [
            Request::MeterView { view: MeterView::Off },
            Request::PowerPlans,
            Request::SetPowerPlan { id: String::new() },
            Request::Fullscreen { pid: 1 },
            Request::Volume { pid: 1, change: VolumeChange::ToggleMute },
            Request::Hdr { on: None },
            Request::NvidiaCatalog,
            Request::NvidiaGet { exe: String::new() },
            Request::NvidiaSet { exe: String::new(), id: 1, value: None },
            Request::WindowShot { pid: 1 },
            Request::RecordWindow { pid: 1 },
            Request::RecordScreen,
            Request::Controllers,
            Request::PadProfiles,
            Request::SetPadProfile { name: String::new() },
            Request::PadStop { on: None },
            Request::PadMap { on: None },
            Request::PadBridge { on: None },
            Request::Keyboard { on: None },
            Request::ShareAsk { name: String::new(), perms: 0, code: None },
            Request::Options { exe: String::new(), pid: 0 },
            Request::SetOption { exe: String::new(), pid: 0, option: OptionValue::Optimize(true) },
            Request::ShareInviteForGame { exe: String::new(), minutes: None, to: None, perms: None, temporary: None },
            Request::ShareInviteCancel { exe: String::new() },
            Request::Games { games: Vec::new(), first: true },
            Request::SetOption { exe: String::new(), pid: 0, option: OptionValue::HdrMode(HdrMode::Prisma) },
            Request::SetOption { exe: String::new(), pid: 0, option: OptionValue::NativeHdr(None) },
            Request::SetOption { exe: String::new(), pid: 0, option: OptionValue::Shaders(true) },
            Request::SetOption { exe: String::new(), pid: 0, option: OptionValue::ShaderPreset(String::new()) },
            Request::LaunchGame { exe: String::new(), args: Vec::new(), working_dir: None },
            Request::SaveSlotsJob { game: String::new() },
            Request::SaveGamesJob,
            Request::FilesStatus,
            Request::FilesSetActive { on: true },
            Request::FilesAdd { paths: Vec::new() },
            Request::FilesRemove { id: 1 },
            Request::FilesDownload { peer_id: String::new(), share_id: 1, dest: None },
            Request::FilesCancel { transfer_id: 1 },
            Request::ShareRevokeTemp,
            Request::ShareJoin { link: String::new() },
            Request::FilesIdentity,
            Request::FilesAddTargeted { paths: Vec::new(), allow_peers: Vec::new(), exclusive: false },
            Request::FilesDownloadFrom { peer_id: String::new(), files_id: None, addrs: Vec::new(), share_id: 1, dest: None },
        ];
        for r in &answer {
            assert_eq!(wait_of(r), Wait::Answer, "{r:?}");
            assert!(matches!(timeout_reply(Wait::Answer), Some(Reply::Failed { code, .. }) if code == "busy"));
        }
        assert_eq!(wait_of(&Request::ShareInvite { minutes: Some(5), perms: None, temporary: None }), Wait::Invite);
        assert_eq!(wait_of(&Request::CaptureDirs), Wait::Dirs);
        assert_eq!(wait_of(&Request::SaveReplay), Wait::Nothing);
        assert_eq!(wait_of(&Request::GameStopped { pid: 1 }), Wait::Nothing);
        assert!(timeout_reply(Wait::Dirs).is_none());
        assert!(matches!(timeout_reply(Wait::Invite), Some(Reply::ShareInviteFailed { .. })));
    }

    #[test]
    fn replies_by_kind() {
        assert_eq!(reply_for(Wait::Answer, Outcome::Done), Some(Reply::Done));
        assert_eq!(reply_for(Wait::Nothing, Outcome::Done), None);
        assert_eq!(reply_for(Wait::Answer, Outcome::Failed(code::NO_WINDOW, "x".into())), Some(Reply::Failed { code: "no_window".into(), reason: "x".into() }));
        assert_eq!(reply_for(Wait::Invite, Outcome::Failed(code::FAILED, "x".into())), Some(Reply::ShareInviteFailed { reason: "x".into() }));
        assert_eq!(reply_for(Wait::Answer, Outcome::Reply(Reply::Toggled { on: true })), Some(Reply::Toggled { on: true }));
        // O trabalho demorado roda na thread do pipe e vira a resposta.
        let later = Outcome::Later(Box::new(|| Reply::Toggled { on: false }));
        assert_eq!(reply_for(Wait::Answer, later), Some(Reply::Toggled { on: false }));
    }

    #[test]
    fn volume_changes_map() {
        assert!(matches!(audio_change(VolumeChange::Step(-5)), audio::Change::Step(-5)));
        assert!(matches!(audio_change(VolumeChange::Set(40)), audio::Change::Set(v) if (v - 0.4).abs() < 1e-6));
        assert!(matches!(audio_change(VolumeChange::Set(250)), audio::Change::Set(v) if v == 1.0));
        assert!(matches!(audio_change(VolumeChange::ToggleMute), audio::Change::ToggleMute));
    }

    #[test]
    fn fixed_plan_checks_the_id() {
        let plans = vec![power::Plan { guid: Default::default(), id: "381b4222-f694-41f0-9685-ff5bb260df2e".into(), name: "Equilibrado".into() }];
        assert_eq!(fixed_plan("", &plans), Ok(None));
        assert_eq!(fixed_plan("381B4222-F694-41F0-9685-FF5BB260DF2E", &plans), Ok(Some(plans[0].id.clone())));
        assert!(fixed_plan("nada", &plans).is_err());
    }

    #[test]
    fn nvidia_catalog_fits_one_frame() {
        let settings: Vec<NvidiaSetting> = nv_shown(u32::MAX, true).map(|(g, s)| nv_setting(g, s)).collect();
        assert_eq!(settings.len(), nvset::ids().len());
        let mut frame = Vec::new();
        prisma_link::write_frame(&mut frame, &Reply::NvidiaCatalog { settings }).unwrap();
        assert!(frame.len() < prisma_link::MAX_FRAME as usize / 2, "{} bytes", frame.len());
        // Fora do global, sem as opções da placa toda; driver velho, sem as novas.
        assert!(nv_shown(u32::MAX, false).all(|(_, s)| !s.global_only));
        assert!(nv_shown(0, true).all(|(_, s)| s.min_driver == 0));
    }

    #[test]
    fn nvidia_requests_are_checked() {
        assert_eq!(nv_profile(""), Ok(Profile::Global));
        assert_eq!(nv_profile("Jogo.EXE"), Ok(Profile::Game("Jogo.EXE".into())));
        for bad in ["jogo", ".exe", r"C:\jogo.exe", "../jogo.exe", "a:b.exe"] {
            assert!(nv_profile(bad).is_err(), "{bad}");
        }
        let game = Profile::Game("g.exe".into());
        // Limite de FPS: número de 10 a 1000.
        assert_eq!(nv_check(u32::MAX, &game, 0x1083_5002, Some(60)), Ok(()));
        assert_eq!(nv_check(u32::MAX, &game, 0x1083_5002, None), Ok(()));
        assert!(nv_check(u32::MAX, &game, 0x1083_5002, Some(5)).is_err());
        // Modo de baixa latência: lista 0, 1, 2.
        assert!(nv_check(u32::MAX, &game, 0x0005_F543, Some(3)).is_err());
        // G-SYNC só no global.
        assert!(nv_check(u32::MAX, &game, 0x1094_F157, Some(1)).is_err());
        assert_eq!(nv_check(u32::MAX, &Profile::Global, 0x1094_F157, Some(1)), Ok(()));
        assert!(nv_check(u32::MAX, &game, 0xDEAD_BEEF, None).is_err());
    }

    #[test]
    fn no_window_for_missing_process() {
        assert_eq!(procs::main_window(0), None);
        // O processo dos testes não tem janela.
        assert_eq!(procs::main_window(std::process::id()), None);
    }

    /// A fila é global: os testes que a usam rodam um de cada vez.
    static QUEUE_TEST: Mutex<()> = Mutex::new(());

    #[test]
    fn queue_round_trip() {
        let _g = QUEUE_TEST.lock().unwrap_or_else(|e| e.into_inner());
        let (tx, rx) = sync_channel(1);
        push(Request::SaveReplay, tx);
        drain_with(|req| {
            assert_eq!(req, Request::SaveReplay);
            Outcome::Done
        });
        assert_eq!(rx.recv_timeout(Duration::from_secs(1)), Ok(Outcome::Done));
    }

    #[test]
    fn capture_dirs_reply_uses_config_dir() {
        let _g = QUEUE_TEST.lock().unwrap_or_else(|e| e.into_inner());
        let (tx, rx) = sync_channel(1);
        push(Request::CaptureDirs, tx);
        drain_with(|req| {
            assert_eq!(req, Request::CaptureDirs);
            Outcome::CaptureDirs(r"C:\Videos\Prisma".into())
        });
        let outcome = rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(
            reply_for(Wait::Dirs, outcome),
            Some(Reply::CaptureDirs { shots: r"C:\Videos\Prisma".into(), replays: r"C:\Videos\Prisma".into() })
        );
    }

    #[test]
    fn stale_entries_are_dropped() {
        let _g = QUEUE_TEST.lock().unwrap_or_else(|e| e.into_inner());
        let old = Instant::now()
            .checked_sub(WAIT + Duration::from_secs(1))
            .expect("relógio com tempo suficiente");
        let (tx_old, rx_old) = sync_channel(1);
        push_at(old, Request::SaveReplay, tx_old);
        let (tx_new, rx_new) = sync_channel(1);
        push(Request::SaveReplay, tx_new);
        let mut calls = 0;
        drain_with(|_| {
            calls += 1;
            Outcome::Done
        });
        assert_eq!(calls, 1);
        assert!(rx_old.recv_timeout(Duration::from_millis(100)).is_err());
        assert_eq!(rx_new.recv_timeout(Duration::from_secs(1)), Ok(Outcome::Done));
    }

    #[test]
    fn stale_game_notices_still_run() {
        let _g = QUEUE_TEST.lock().unwrap_or_else(|e| e.into_inner());
        let old = Instant::now()
            .checked_sub(WAIT + Duration::from_secs(1))
            .expect("relógio com tempo suficiente");
        let (tx, rx) = sync_channel(1);
        drop(rx); // o cliente já foi embora
        push_at(old, Request::GameStopped { pid: 7 }, tx);
        let mut calls = 0;
        drain_with(|_| {
            calls += 1;
            Outcome::Done
        });
        assert_eq!(calls, 1);
    }

    /// Arquivo de registro temporário, um por teste.
    #[cfg(feature = "stream")]
    fn temp_log(name: &str, text: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("prisma-link-{}-{name}.log", std::process::id()));
        std::fs::write(&p, text).unwrap();
        p
    }

    #[cfg(feature = "stream")]
    fn code_reply() -> Reply {
        let link = crate::stream::weblink::web_link("K7Q-2PX");
        Reply::ShareInviteCode { code: "K7Q-2PX".into(), link }
    }

    #[cfg(feature = "stream")]
    fn code_log(after: &str) -> String {
        format!("Convite novo ...\n{}K7Q-2PX\nPRISMA-LONGO\n{after}", crate::stream::CODE_LINE)
    }

    #[cfg(feature = "stream")]
    #[test]
    fn invite_found_in_log() {
        let p = temp_log("found", &code_log(&format!("{} (2 de 3 relés)\n", crate::stream::CODE_OK)));
        let t = Instant::now();
        let r = wait_invite(&p, Duration::from_secs(5), || true);
        let _ = std::fs::remove_file(&p);
        assert_eq!(r, code_reply());
        assert!(t.elapsed() < Duration::from_secs(1));
    }

    #[cfg(feature = "stream")]
    #[test]
    fn invite_not_published() {
        let p = temp_log("fail", &code_log(&format!("{}: mande o convite longo\n", crate::stream::CODE_FAIL)));
        let r = wait_invite(&p, Duration::from_secs(5), || true);
        let _ = std::fs::remove_file(&p);
        assert!(matches!(r, Reply::ShareInviteFailed { .. }), "{r:?}");
    }

    #[cfg(feature = "stream")]
    #[test]
    fn invite_publishing_at_deadline_still_gives_code() {
        let p = temp_log("pending", &code_log(""));
        let t = Instant::now();
        let r = wait_invite(&p, Duration::from_millis(500), || true);
        let _ = std::fs::remove_file(&p);
        assert_eq!(r, code_reply());
        assert!(t.elapsed() >= Duration::from_millis(500));
    }

    #[cfg(feature = "stream")]
    #[test]
    fn invite_written_late() {
        let p = temp_log("late", "");
        let q = p.clone();
        let w = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            std::fs::write(&q, code_log("")).unwrap();
            std::thread::sleep(Duration::from_millis(300));
            std::fs::write(&q, code_log(&format!("{} (3 de 3 relés)\n", crate::stream::CODE_OK))).unwrap();
        });
        let r = wait_invite(&p, Duration::from_secs(5), || true);
        w.join().unwrap();
        let _ = std::fs::remove_file(&p);
        assert_eq!(r, code_reply());
    }

    #[cfg(feature = "stream")]
    #[test]
    fn invite_times_out() {
        let p = temp_log("timeout", "Convite novo ...\n");
        let t = Instant::now();
        let r = wait_invite(&p, Duration::from_millis(500), || true);
        let _ = std::fs::remove_file(&p);
        assert!(matches!(r, Reply::ShareInviteFailed { .. }), "{r:?}");
        assert!(t.elapsed() < Duration::from_secs(2));
    }

    #[cfg(feature = "stream")]
    #[test]
    fn invite_process_gone_answers_at_once() {
        let p = temp_log("gone", "erro: sem identidade\n");
        let t = Instant::now();
        let r = wait_invite(&p, Duration::from_secs(20), || false);
        let _ = std::fs::remove_file(&p);
        assert!(matches!(r, Reply::ShareInviteFailed { .. }), "{r:?}");
        assert!(t.elapsed() < Duration::from_secs(1));
    }

    #[cfg(feature = "stream")]
    #[test]
    fn invite_process_gone_after_code() {
        let p = temp_log("gone-code", &code_log(""));
        let r = wait_invite(&p, Duration::from_secs(20), || false);
        let _ = std::fs::remove_file(&p);
        assert_eq!(r, code_reply());
    }

    #[test]
    fn backup_off_blocks_save_requests_and_maps_pages() {
        for req in [
            Request::SaveStatus { job: 1 },
            Request::SaveGames,
            Request::SaveSlotsJob { game: "Jogo".into() },
            Request::SaveGamesJob,
            Request::BackupUploadPack { slug: "vp".into(), kind: "texturas".into(), pack_path: "x".into(), digest_blake3: "d".into() },
        ] {
            assert!(save_if_off(&req).is_none());
            set_backup_on(false);
            let blocked = save_if_off(&req);
            set_backup_on(true);
            assert!(matches!(blocked, Some(Reply::Failed { ref code, .. }) if code == code::DISABLED));
        }
        assert_eq!(req_page(&Request::WindowShot { pid: 1 }), Some(Page::Capture));
        assert_eq!(req_page(&Request::SetPowerPlan { id: String::new() }), Some(Page::Energy));
        assert_eq!(req_page(&Request::SetOption { exe: "g.exe".into(), pid: 1, option: OptionValue::Shaders(true) }), Some(Page::Shaders));
        assert_eq!(req_page(&Request::Games { games: Vec::new(), first: true }), Some(Page::Games));
        assert_eq!(req_page(&Request::CaptureDirs), Some(Page::Capture));
        assert_eq!(req_page(&Request::PowerPlans), Some(Page::Energy));
        assert_eq!(req_page(&Request::Controllers), Some(Page::Controllers));
        assert_eq!(req_page(&Request::PadProfiles), Some(Page::Controllers));
        assert_eq!(link_page(LinkPage::GameProfile), Some(Page::Games));
        assert_eq!(link_page(LinkPage::Backup), Some(Page::Backup));
        assert_eq!(link_page(LinkPage::Shaders), Some(Page::Shaders));
    }

    #[test]
    fn power_cfg_update_tracks_real_changes() {
        let mut auto = true;
        let mut fixed = String::new();
        assert!(!apply_power_cfg(&mut auto, &mut fixed, &None));
        assert!(apply_power_cfg(&mut auto, &mut fixed, &Some("plan-a".into())));
        assert!(!auto && fixed == "plan-a");
        assert!(!apply_power_cfg(&mut auto, &mut fixed, &Some("PLAN-A".into())));
        assert!(apply_power_cfg(&mut auto, &mut fixed, &None));
        assert!(auto && fixed == "PLAN-A");
        assert!(apply_power_cfg(&mut auto, &mut fixed, &Some("plan-a".into())));
    }

    #[test]
    fn options_changed_reaches_watching_client() {
        let (_g, _reset, rx) = install_events_for_test();
        let pipe = format!(r"\\.\pipe\prisma-link-watch-test-{}", std::process::id());
        let pipe_srv = pipe.clone();
        std::thread::spawn(move || {
            let _ = prisma_link::serve_events_with(&pipe_srv, "test", || caps_with(false, |_| true), &rx, |_| Some(Reply::Done), || {});
        });
        let start = Instant::now();
        let mut client = loop {
            match prisma_link::Client::connect(&pipe, "test") {
                Ok(c) => break c,
                Err(_) if start.elapsed() < Duration::from_secs(2) => std::thread::sleep(Duration::from_millis(10)),
                Err(e) => panic!("não conectou ao pipe: {e}"),
            }
        };
        assert!(client.capabilities().has(cap::SAVES_ASYNC));
        assert!(client.capabilities().has(cap::BACKUP_PACK));
        client.send(&Request::Watch).unwrap();
        assert_eq!(client.recv_timeout(Duration::from_secs(2)).unwrap(), Reply::Done);
        options_changed("");
        let deadline = Instant::now() + Duration::from_secs(2);
        let events = loop {
            let ev = client.events().unwrap();
            if !ev.is_empty() || Instant::now() >= deadline {
                break ev;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(events, vec![Reply::OptionsChanged { exe: String::new() }]);
        files_changed();
        let deadline2 = Instant::now() + Duration::from_secs(2);
        let file_events = loop {
            let ev = client.events().unwrap();
            if !ev.is_empty() || Instant::now() >= deadline2 {
                break ev;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(file_events, vec![Reply::FilesChanged]);
        assert_eq!(req_page(&Request::FilesStatus), Some(Page::Share));
    }

    #[test]
    fn validates_launch_working_dir() {
        let dir = std::env::temp_dir();
        assert!(valid_work_dir(&dir.to_string_lossy()));
        assert!(!valid_work_dir("."));
        assert!(!valid_work_dir("relative\\dir"));
        assert!(!valid_work_dir(&format!("{}\"x", dir.display())));
        assert!(!valid_work_dir(&format!("{}\nx", dir.display())));
        assert!(!valid_work_dir(&dir.join("prisma_missing_workdir_xyz").to_string_lossy()));
    }

    #[test]
    fn fit_reply_clamps_oversized_options_and_files_added() {
        let mut opts = Reply::Options {
            meter: MeterView::Off,
            fps_limit: FpsLimit::Off,
            hdr: None,
            auto_hdr: None,
            auto_hdr_windows: false,
            hdr_on_launch: false,
            audio_out: Vec::new(),
            audio_in: Vec::new(),
            audio_out_id: String::new(),
            audio_in_id: String::new(),
            volume: None,
            muted: false,
            share_mode: ShareMode::Screen,
            replay: ReplayOptions { on: false, secs: 30, target: ShareMode::Screen, resolution: ReplayResolution::Native, hdr: false },
            fullscreenizer: false,
            optimize: false,
            rev: 0,
            invite: None,
            eq_profiles: (0..1000).map(|i| format!("Perfil de equalizador numero {i}")).collect(),
            eq_profile: String::new(),
            hdr_mode: HdrMode::Default,
            native_hdr: None,
            shaders: false,
            shader_preset: String::new(),
            shader_presets: (0..2000).map(|i| format!("pasta\\subpasta\\PresetDeShaderMuitoLongo_{i}.ini")).collect(),
            recording: false,
            recording_target: None,
        };
        fit_reply(&mut opts);
        assert!(serde_json::to_vec(&opts).unwrap().len() <= SAFE_FRAME);

        let mut added = Reply::FilesAdded {
            main_id: "m".into(),
            files_id: "f".into(),
            addrs: (0..200).map(|i| format!("192.168.1.{}:45123", i % 250)).collect(),
            items: (0..1000)
                .map(|i| prisma_link::FileItem { id: i, name: format!("arquivo_muito_longo_de_teste_{i}.bin"), bytes: 1024, is_dir: false, file_count: 1 })
                .collect(),
        };
        fit_reply(&mut added);
        assert!(serde_json::to_vec(&added).unwrap().len() <= SAFE_FRAME);
    }

    #[cfg(feature = "stream")]
    #[test]
    fn invite_done_emits_options_changed() {
        let (_g, _reset, rx) = install_events_for_test();
        *GAME_INVITE.lock().unwrap_or_else(|e| e.into_inner()) = Some((
            GameInvite { exe: "jogo.exe".into(), state: InviteState::Creating, code: String::new(), link: String::new(), reason: String::new() },
            None,
            None,
            false,
        ));
        invite_done("jogo.exe", Reply::ShareInviteCode { code: "ABC-123".into(), link: "https://example.invalid/#ABC".into() });
        assert_eq!(rx.try_recv().unwrap(), Reply::OptionsChanged { exe: "jogo.exe".into() });
        *GAME_INVITE.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

//! Estado do programa e janelas principais. Tudo aqui roda na thread da interface.

use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use windows::core::*;
use crate::config::Defaults;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::RemoteDesktop::{WTSRegisterSessionNotification, WTSUnRegisterSessionNotification, NOTIFY_FOR_THIS_SESSION};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::capture;
use crate::config::{Config, Hotkey, MOD_ALT, MOD_CTRL, MOD_SHIFT, MOD_WIN};
use crate::optimizer::{self, Candidate, Usage};
use crate::capture::engine::{self, Cmd, Handle, Settings, Target};
use crate::capture::mux::Codec;
use crate::overlays::{Hud, Keyboard, Prompt, Radial, Toast, Widget, PROMPT_MS};
use crate::pages::{self, Page};
use crate::sys::audio::{self, Session};
use crate::sys::fullscreen::Fullscreenizer;
use crate::sys::{audit, autostart, disks, fileinfo, mft, nets, services, tools, tweaks, uninstall};
use crate::sys::monitor::{self, Snapshot};
use crate::sys::power::{self, Detector, Event, Mode, Plan, PlanValues};
use crate::sys::procs;
use crate::ui::gfx::*;
use crate::ui::UiState;

pub const WM_TICK: u32 = WM_APP + 1;
pub const WM_TRAY: u32 = WM_APP + 2;
pub const WM_SHOW: u32 = WM_APP + 3;
/// WPARAM do WM_SHOW: abrir em Compartilhar tela (chegou um link de convite).
pub const SHOW_SHARE: usize = 2;
pub(crate) const WM_PICK: u32 = WM_APP + 4;
const TIMER_HUD: usize = 7;
const TIMER_METER: usize = 77;
/// A página Compartilhar tela se atualiza enquanto está aberta.
const TIMER_SHARE: usize = 78;
/// Quem entra e sai da sala do compartilhamento, para avisar.
const TIMER_ROOM: usize = 79;
/// A aba Controles redesenha o controle ao vivo enquanto está aberta.
const TIMER_PADS: usize = 80;
/// O aviso da gravação de macro se atualiza enquanto ela grava.
const TIMER_MACRO: usize = 81;
const TIMER_ANIM: usize = 82;
const TIMER_FS_CLIP: usize = 83;
const WM_UPDATED: u32 = WM_APP + 77;
pub(crate) const WM_PICK_FS: u32 = WM_APP + 78;
pub(crate) const WM_PICK_SND: u32 = WM_APP + 79;
pub(crate) const WM_PICK_GAME: u32 = WM_APP + 80;
pub(crate) const WM_POW_IN: u32 = WM_APP + 81;
pub(crate) const WM_PICK_METER: u32 = WM_APP + 83;
pub(crate) const WM_PICK_NV: u32 = WM_APP + 91;
pub(crate) const WM_PICK_PAD: u32 = WM_APP + 94;
pub(crate) const WM_PAD_IN: u32 = WM_APP + 95;
pub(crate) const WM_PAD_OUT: u32 = WM_APP + 96;
/// Avisa a janela que a cópia de administrador do equalizador terminou (de outra thread).
pub fn post_eq_done(hub: isize, ok: bool) {
    unsafe {
        let _ = PostMessageW(Some(HWND(hub as *mut _)), WM_EQ_DONE, WPARAM(ok as usize), LPARAM(0));
    }
}

/// Equalizador: importar e exportar perfil, e a cópia de administrador do motor terminou (WPARAM 1: deu certo).
pub(crate) const WM_EQ_IN: u32 = WM_APP + 101;
pub(crate) const WM_EQ_OUT: u32 = WM_APP + 102;
pub(crate) const WM_EQ_DONE: u32 = WM_APP + 103;
/// Saída padrão de áudio mudou: reavalia o perfil de EQ do jogo aberto.
pub const WM_EQ_DEVICE: u32 = WM_APP + 114;
/// Pedidos cross-process da Área de Controle para alternar Surround DTS / Tela Virtual no processo dono do Hub.
pub const WM_CONTROL_SURROUND_TOGGLE: u32 = WM_APP + 115;
pub const WM_CONTROL_VDD_TOGGLE: u32 = WM_APP + 116;

static CONTROL_VDD_GUARD: std::sync::Mutex<Option<crate::sys::vdd::Virtual>> =
    std::sync::Mutex::new(None);
static CONTROL_VDD_BUSY: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
/// Escolher o .exe de um lugar do radial; WPARAM é o lugar.
pub(crate) const WM_PICK_RADIAL: u32 = WM_APP + 97;
/// Página Cópias: escolher arquivos (0), pastas (1) ou o destino (2) da lista aberta.
pub const WM_PICK_COPY: u32 = WM_APP + 98;
/// Ctrl+V numa pasta do Explorer (`PASTE_HOOK`); `lparam` é o controle em foco.
pub(crate) const WM_PASTE_KEY: u32 = WM_APP + 99;
/// Shift+Del numa pasta do Explorer ou na Área de Trabalho (`DEL_HOOK`); `lparam` é o controle em foco.
pub(crate) const WM_DEL_KEY: u32 = WM_APP + 108;
/// Página Backup: escolher a pasta ou o cliente do Google; WPARAM é `pages::backup::PICK_*`.
pub const WM_PICK_BACKUP: u32 = WM_APP + 109;
/// Página Lembretes: escolher executável para gatilho local.
pub const WM_PICK_REMINDER: u32 = WM_APP + 110;
/// Acorda a thread da interface quando há mudança de lembretes, ações em notificações ou fechamento de aviso remoto.
pub const WM_REMINDERS_WAKE: u32 = WM_APP + 111;
/// Acorda a janela ao mudar lista de arquivos, pares ou transferências P2P.
pub const WM_FILES_WAKE: u32 = WM_APP + 112;
/// Aba Arquivos: escolher arquivos (0), pastas (1) ou pasta de destino (2).
pub const WM_PICK_FILES: u32 = WM_APP + 113;
/// Espaço em disco: progresso ou término de exclusão em segundo plano.
pub const WM_ANALYZE_DONE: u32 = WM_APP + 115;
/// Configurações → Exportar: escolher destino do pacote `.prisma-cfg.zip` ou abrir pacote para prévia.
pub const WM_CFG_EXPORT: u32 = WM_APP + 116;
pub const WM_CFG_IMPORT: u32 = WM_APP + 117;
/// Página Downloads: escolher pasta padrão de saída e acordar a janela ao atualizar filas.
pub const WM_PICK_DOWNLOADS: u32 = WM_APP + 118;
pub const WM_DOWNLOADS_WAKE: u32 = WM_APP + 119;
/// Paleta Ctrl+K: captura tela inteira após repaint sem o modal aberto.
pub(crate) const WM_PALETTE_SHOT: u32 = WM_APP + 120;
/// Reportar bug: notificação de conclusão da exportação do pacote diagnóstico `.zip`.
pub(crate) const WM_REPORT_ZIP: u32 = WM_APP + 121;
/// Escolher o .exe de um atalho da página Atalhos; WPARAM é o atalho.
pub(crate) const WM_PICK_RUN: u32 = WM_APP + 100;
/// Janelas da página Shaders; o WPARAM diz qual (`pages::shaders::PICK_*`).
pub const WM_PICK_SHADER: u32 = WM_APP + 104;
pub(crate) const WM_PICK_MODS: u32 = WM_APP + 105;
/// Página Jogos; o WPARAM diz o quê (`pages::games::ADD`, `SCAN` ou `REDRAW`).
pub const WM_PICK_GAMES: u32 = WM_APP + 106;
/// A barra lateral voltou ao menu Completo: a janela cresce até o mínimo dele.
pub const WM_SIDE_FULL: u32 = WM_APP + 107;
pub(crate) const WM_POW_OUT: u32 = WM_APP + 82;
pub(crate) const WM_REPORT_PHOTO: u32 = WM_APP + 84;
pub(crate) const WM_REPORT_DONE: u32 = WM_APP + 85;
pub(crate) const WM_PICK_WIN: u32 = WM_APP + 86;
const WM_SETUP_DONE: u32 = WM_APP + 87;
const WM_EXPLORER_DONE: u32 = WM_APP + 88;
const WM_TM_DONE: u32 = WM_APP + 89;
/// Resultado da pesquisa de arquivos: 0 é a página, 1 é a janelinha.
pub const WM_FIND_DONE: u32 = WM_APP + 90;
const PICKER_SIZE: (f32, f32) = (540.0, 680.0);
const PICKER_MIN: (f32, f32) = (420.0, 400.0);

/// Print Screen (`VK_SNAPSHOT`): no Windows 11 a Captura de Tela toma a tecla antes do RegisterHotKey.
pub(crate) fn uses_hook_only(hk: Hotkey) -> bool {
    hk.vk == VK_SNAPSHOT.0 as u32
}

/// Só `HK_SHADER_MENU` fora de `Print Screen` fica de fora do gancho, para `GetAsyncKeyState` do motor ver a tecla.
fn should_hook_key(id: i32, hk: Hotkey) -> bool {
    id != HK_SHADER_MENU || uses_hook_only(hk)
}

/// Formata a mensagem curta de atalho em uso para exibir nas abas (Som, Fullscreenizer, Shaders).
pub(crate) fn hk_in_use_msg(err: &str) -> String {
    let combo = err.rsplit_once(": ").map_or("", |x| x.1).trim_end_matches(" já está em uso");
    crate::i18n::tr("{} já está em uso por outro programa").replace("{}", combo)
}

fn apply_route(pid: u32, a: &crate::config::SndApp) -> bool {
    audio::set_route(pid, false, &a.output) && audio::set_route(pid, true, &a.input)
}
pub const ACT_SHOT: i32 = HK_SHOT;
pub const ACT_RECORD: i32 = HK_REC;
pub const ACT_RECORD_FULL: i32 = HK_REC_FULL;

/// O que perguntar depois de gravar um atalho.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum HkAsk {
    /// A combinação já era de outra função do Prisma (`other`).
    Swap { id: i32, hk: Hotkey, other: i32 },
    /// O Windows recusou: outro programa já usa.
    Taken(Hotkey),
}

/// Atalhos que podem trocar de dono. shortcut: os de volume saem porque vêm de `vol_mods`, sem campo
/// próprio; repetir um deles cai no aviso de outro programa.
/// Janela de acesso remoto (a de assistir do Prisma, Parsec, Área de Trabalho Remota...): com ela na frente, os
/// atalhos são do PC do outro lado, e este Prisma solta os dele para as teclas passarem.
fn remote_window(class: &str, exe: &str) -> bool {
    class.starts_with("PrismaAssistir")
        || ["parsecd.exe", "mstsc.exe", "msrdc.exe", "moonlight.exe", "rustdesk.exe", "anydesk.exe", "teamviewer.exe"].iter().any(|e| exe.eq_ignore_ascii_case(e))
}

fn hk_keys(list: &[(i32, Hotkey, &str, bool)]) -> Vec<(i32, Hotkey)> {
    list.iter().filter(|e| !matches!(e.0, HK_VOL_UP | HK_VOL_DOWN | HK_MUTE)).map(|e| (e.0, e.1)).collect()
}

/// O atalho `id` mudou desde o último registro. Um que não estava (linha nova da página Atalhos)
/// também conta; na primeira leitura, nenhum.
fn hk_changed(old: &[(i32, Hotkey)], id: i32, hk: Hotkey) -> bool {
    !old.is_empty() && !old.iter().any(|&(o, ohk)| o == id && ohk == hk)
}

/// Atalho que mudou desde `old` e repete o de outra função: (o que mudou, o dono).
fn hk_conflict(old: &[(i32, Hotkey)], now: &[(i32, Hotkey)]) -> Option<(i32, i32)> {
    now.iter()
        .filter(|&&(id, hk)| hk.vk != 0 && hk_changed(old, id, hk))
        .find_map(|(id, hk)| now.iter().find(|(o, ohk)| o != id && ohk == hk).map(|(o, _)| (*id, *o)))
}

fn hk_error(name: &str, hk: Hotkey) -> String {
    format!("{name}: {} já está em uso", hk.label())
}

/// Atalhos que o Windows recusou e continuam na lista de erros: os que valem uma nova tentativa.
fn hk_to_retry<'a>(list: &[(i32, Hotkey, &'a str, bool)], errors: &[String]) -> Vec<(i32, Hotkey, &'a str, bool)> {
    list.iter().filter(|e| e.1.vk != 0 && errors.contains(&hk_error(e.2, e.1))).copied().collect()
}

/// Página onde se muda o atalho `id` (nome da barra lateral): a da função dona, menos o de Otimizar,
/// que fica em Configurações.
fn hk_place_page(id: i32) -> &'static str {
    if id == HK_OPT { "Configurações" } else { crate::pages::nav_label(hk_page(id)) }
}

/// Função dona do atalho `id`: desligada, o atalho não fica preso no Windows.
fn hk_page(id: i32) -> Page {
    match id {
        HK_FULL => Page::Fullscreen,
        HK_WIDGET => Page::Widget,
        HK_OPT => Page::Optimize,
        HK_FORCE | HK_EXPLORER | HK_SHOW => Page::Adjust,
        HK_SHOT | HK_SHOT_FULL | HK_SHOT_WIN | HK_SHOT_MON | HK_REC | HK_REC_FULL | HK_REPLAY => Page::Capture,
        HK_METER_C | HK_METER_F | HK_METER_O | HK_LIMIT_T | HK_LIMIT_UP | HK_LIMIT_DOWN | HK_LOG | HK_METER_KEYS => Page::Meter,
        HK_FIND => Page::Search,
        HK_MACRO => Page::Controllers,
        HK_SHADER | HK_SHADER_MENU => Page::Shaders,
        HK_HDR_MENU => Page::Hdr,
        id if (HK_ACT..HK_ACT_END).contains(&id) => {
            let n = (id - HK_ACT) as u8;
            if n == crate::sys::remap::DIAG_LIVE {
                Page::Diag
            } else if n >= crate::sys::remap::PAGES && n < crate::sys::remap::MACRO_REC {
                crate::pages::nav_page((n - crate::sys::remap::PAGES) as usize).map_or(Page::Shortcuts, |p| p.0)
            } else {
                Page::Shortcuts
            }
        }
        id if (crate::shell::win_shortcuts::HK_SHELL_BASE
            ..crate::shell::win_shortcuts::HK_SHELL_BASE + 100)
            .contains(&id) =>
        {
            Page::Shell
        }
        id if id >= HK_RUN => Page::Shortcuts,
        _ => Page::Volume,
    }
}

const HK_FULL: i32 = 1;
const HK_WIDGET: i32 = 2;
const HK_OPT: i32 = 3;
const HK_SHOT: i32 = 4;
const HK_SHOT_FULL: i32 = 5;
const HK_REC: i32 = 6;
const HK_REPLAY: i32 = 7;
const HK_FORCE: i32 = 8;
const HK_SHOT_WIN: i32 = 9;
const HK_REC_FULL: i32 = 13;
const HK_METER_C: i32 = 14;
const HK_METER_F: i32 = 15;
const HK_METER_O: i32 = 16;
const HK_LIMIT_T: i32 = 17;
const HK_LIMIT_UP: i32 = 18;
const HK_LIMIT_DOWN: i32 = 19;
const HK_LOG: i32 = 20;
const HK_METER_KEYS: i32 = 21;
const HK_EXPLORER: i32 = 22;
const HK_FIND: i32 = 23;
const HK_MACRO: i32 = 24;
const HK_SHOW: i32 = 25;
const HK_SHADER: i32 = 26;
const HK_SHADER_MENU: i32 = 27;
const HK_HDR_MENU: i32 = 28;
const HK_SHOT_MON: i32 = 29;
const HK_VOL_UP: i32 = 10;
const HK_VOL_DOWN: i32 = 11;
const HK_MUTE: i32 = 12;
/// Atalhos de aparelho padrão: um id para cada, a partir daqui.
const HK_SND: i32 = 100;
pub const SND_KEYS_MAX: usize = 12;
/// Atalhos da página Atalhos: um id para cada, a partir daqui.
const HK_RUN: i32 = 200;
pub const RUN_KEYS_MAX: usize = 32;
/// Atalhos da página Atalhos para as ações do Prisma sem atalho próprio: `HK_ACT + ação`.
const HK_ACT: i32 = 300;
/// As ações vão até antes das combinações de som (`remap::SOUND`).
const HK_ACT_END: i32 = HK_ACT + crate::sys::remap::SOUND as i32;

/// Atalho próprio da ação `n` do Prisma (`remap::ACTIONS` e `remap::MORE`); 0 se não tem.
fn action_hotkey(n: u8) -> i32 {
    // Mesma ordem de `remap::ACTIONS`; 0 marca as que não são atalho.
    const HK: [i32; 28] = [
        HK_SHOT, HK_SHOT_FULL, HK_SHOT_WIN, HK_REC, HK_REC_FULL, HK_REPLAY, HK_METER_C, HK_METER_F, HK_METER_O, HK_METER_KEYS, HK_LOG,
        HK_LIMIT_T, HK_LIMIT_UP, HK_LIMIT_DOWN, 0, HK_VOL_UP, HK_VOL_DOWN, HK_MUTE, HK_FULL, HK_WIDGET, HK_OPT, HK_FORCE, HK_EXPLORER,
        HK_FIND, 0, 0, 0, 0,
    ];
    // Mesma ordem de `remap::MORE`.
    const MORE: [i32; crate::sys::remap::MORE.len()] = [HK_MACRO, HK_SHOT_MON, HK_SHOW, HK_HDR_MENU, HK_SHADER, HK_SHADER_MENU, 0, 0];
    let m = crate::sys::remap::MACRO_REC;
    if n >= m { MORE.get((n - m) as usize) } else { HK.get(n as usize) }.copied().unwrap_or(0)
}

const VK_VOL_UP: u32 = 0xAF;
const VK_VOL_DOWN: u32 = 0xAE;
const VK_MUTE: u32 = 0xAD;

const TRAY_OPEN: u32 = 1;
const TRAY_WIDGET: u32 = 2;
const TRAY_OPT: u32 = 3;
const TRAY_SHOT: u32 = 4;
const TRAY_SURROUND: u32 = 5;
const TRAY_EXIT: u32 = 9;

pub struct MainWin {
    pub hwnd: HWND,
    // Ordem de drop importa: ícones e Canvas soltam o alvo Direct2D antes de WindowSurface apagar o DC/DIB.
    pub ui: UiState,
    pub canvas: Canvas,
    pub rt: WindowSurface,
    pub scale: f32,
    pub w: f32,
    pub h: f32,
}

pub struct WinInfo {
    pub hwnd: HWND,
    pub title: String,
    pub exe: String,
    pub path: String,
    pub size: (i32, i32),
}

pub struct App {
    pub cfg: Config,
    pub hub: HWND,
    shared: Arc<Mutex<Snapshot>>,
    pub snap: Snapshot,
    pub main: Option<MainWin>,
    pick_win: Option<MainWin>,
    pub page: Page,
    /// A página da última `refresh_page`: separa "a aba abriu" de "mais um tick".
    refreshed_page: Option<Page>,
    /// Página e altura da barra lateral no último desenho: mudou, a barra rola até o item da página.
    pub side_seen: Option<(Page, f32)>,
    /// Botões da barra de título no último desenho: lá o clique é do Prisma, no resto arrasta a janela.
    pub title_hot: Vec<crate::ui::gfx::Rect>,
    /// Paleta de comandos rápida (`Ctrl+K`).
    pub palette: crate::pages::palette::Palette,
    /// Grupos dobrados na barra lateral (modo completo).
    pub side_folded: [bool; 5],
    pub full: Fullscreenizer,
    pub detector: Detector,
    pub widget: Widget,
    pub toast: Toast,
    keyboard: Keyboard,
    pub(crate) radial: Radial,
    pub pads: crate::pages::controllers::State,
    pub eq: crate::pages::equalizer::State,
    /// Quem estava na sala do compartilhamento na última olhada (chave, nome).
    room_seen: Option<Vec<(String, String)>>,
    /// Até onde os avisos do compartilhamento já foram mostrados (ms desde 1970; 0 antes da primeira olhada).
    notices_since: u128,
    pub prompt: Prompt,
    pub file_prompt: Prompt,
    pub hdr_menu: crate::hdr_menu::HdrMenu,
    /// Pergunta do compartilhamento aberta no `prompt`: para onde vai a escolha (permitir,
    /// confiar) e se é um pareamento.
    pub share_ask: Option<(std::sync::mpsc::SyncSender<(bool, bool)>, bool)>,
    file_notice_cur: Option<crate::stream::files::SharedFileNotice>,
    file_notice_queue: std::collections::VecDeque<crate::stream::files::SharedFileNotice>,
    pub usage: Usage,
    pub hk_errors: Vec<String>,
    /// Pergunta pendente sobre o atalho que acabou de ser gravado.
    pub hk_ask: Option<HkAsk>,
    /// A que está na tela, até a resposta.
    pub hk_asked: Option<HkAsk>,
    /// Atalhos como estavam no último registro, para saber qual mudou.
    hk_last: Vec<(i32, Hotkey)>,
    pub sessions: Vec<Session>,
    pub plans: Vec<Plan>,
    pub plan_values: Vec<PlanValues>,
    pub active_plan: String,
    #[cfg(debug_assertions)]
    test_meter_shown: bool,
    pub cands: Vec<Candidate>,
    pub unchecked: HashSet<String>,
    pub checked: HashSet<String>,
    pub stubborn: Vec<(String, Vec<u32>)>,
    pending: Vec<(String, Vec<u32>, Option<String>, u64, Instant)>,
    pub windows: Vec<WinInfo>,
    pub sort: u8,
    pub store_tab: u8,
    pub disks: Vec<disks::Disk>,
    pub disk_sel: usize,
    pub health: disks::HealthMap,
    pub nets: Vec<nets::Net>,
    /// Leitura de discos e redes em segundo plano para a página Discos e redes; existe enquanto corre.
    pub disk_load: Option<Arc<Mutex<Option<(Vec<disks::Disk>, Vec<nets::Net>)>>>>,
    pub tw_tab: u8,
    /// Aba de Configurações: 0 Geral, 1 Funções, 2 Exportar.
    pub adj_tab: usize,
    pub shell_snap_engine: crate::bar::snap_vdesk::DirectionalSnapEngine,
    pub shell_vdesk_ctrl: crate::bar::snap_vdesk::VirtualDesktopController,
    pub cfg_ui: crate::cfg_bundle::UiData,
    /// Aba de Atalhos: 0 Programas, 1 Funções do Prisma.
    pub shortcuts_tab: usize,
    pub tw_layers: Vec<char>,
    pub tw_on: HashSet<&'static str>,
    pub tw_journal: Vec<tweaks::Entry>,
    pub tw_apps: Vec<String>,
    tw_apps_slot: std::sync::Arc<Mutex<Option<Vec<String>>>>,
    tw_apps_loading: bool,
    tw_apps_loaded: bool,
    tw_was_running: bool,
    pub tw_run: tweaks::Shared,
    pub upd: crate::sys::update::Shared,
    /// Janela aberta e já perguntou nesta abertura.
    upd_opened: bool,
    /// Falta mostrar a pergunta de atualizar.
    pub upd_ask: bool,
    /// Busca automática em andamento, para guardar o resultado.
    upd_wait: bool,
    /// Veio de `--update`: atualizar assim que achar a versão.
    upd_go: bool,
    pub welcome: Option<crate::pages::welcome::Choices>,
    pub guide: Option<crate::pages::guide::Layout>,
    pub news: Option<crate::pages::news::Layout>,
    /// Versão de antes da atualização. Sem ela, Novidades mostra todas as versões.
    pub news_from: Option<String>,
    setup_plan: Option<crate::startup::Plan>,
    tm_check: Option<Instant>,
    /// A troca do Gerenciador foi recusada: Configurações avisa uma vez.
    pub tm_refused: bool,
    hook_keys: Vec<crate::sys::hotkeys::HookKey>,
    pub meter: crate::meter::Meter,
    pub rec_window: bool,
    /// Janela que a gravação pedida pelo launcher grava; 0 é a janela em primeiro plano.
    rec_hwnd: isize,
    pub pw_sel: String,
    pub report: crate::report::Form,
    /// Janela e escala durante o desenho, quando `main` está emprestada ao passe.
    pub paint_window: (HWND, f32),
    pub pw_edit: Option<String>,
    pub pw_search: String,
    pub pw_hidden: bool,
    pub pw_battery: bool,
    pub pw_list: crate::sys::powerplan::Shared,
    pub hdr: crate::sys::hdr::Shared,
    pub hdr_screen: usize,
    pub hdr_mode: usize,
    pub hdr_keep_sat: usize,
    pub cal: crate::sys::hdrcal::Shared,
    pub sync: crate::sys::avsync::Shared,
    pub pick_for: Option<crate::pages::picker::Target>,
    pub pick_search: String,
    /// Pesquisa de arquivos: a da página, a da janelinha do atalho e a janelinha.
    pub find: crate::pages::search::Find,
    pub pop: crate::pages::search::Find,
    find_win: Option<MainWin>,
    /// Pedido de fechar a janelinha no meio do desenho dela.
    find_close: bool,
    pub find_opts: bool,
    /// Discos que podem entrar na pesquisa.
    pub find_drives: Vec<char>,
    pub pick_list: crate::sys::catalog::Shared,
    snd_seen: std::collections::HashSet<u32>,
    /// Rastreia o dispositivo e o perfil de EQ de jogo aplicados por último.
    pub eq_sync: crate::sys::eq::GameEq,
    /// Processos de programas fixos e quantas vezes o volume guardado já foi tentado neles.
    snd_vol_tries: std::collections::HashMap<u32, u8>,
    upd_last: Option<Instant>,
    started: Instant,
    pub audit: audit::Shared,
    pub diag: crate::pages::diag::State,
    pub tool_sel: usize,
    pub tool_drive: usize,
    pub tool_mode: usize,
    pub tool_net: usize,
    pub tool_dns: usize,
    pub tool_ack: bool,
    pub tool_src: String,
    pub tool_dst: String,
    pub programs: Vec<uninstall::Program>,
    pub un_sort: u8,
    pub boot_sort: u8,
    pub un_search: String,
    pub un_review: bool,
    pub un_job: uninstall::Shared,
    pub un_left: Option<Vec<uninstall::Leftover>>,
    pub scan: mft::Slot,
    pub scan_progress: std::sync::Arc<mft::Progress>,
    pub scan_drive: usize,
    pub scan_at: Option<u32>,
    pub scan_tab: u8,
    pub scan_sel: Option<u32>,
    /// Pasta pedida pelo menu do Explorer, aberta quando a análise do disco termina.
    pub scan_goto: Option<String>,
    pub scan_delete: Option<u32>,
    /// Tipo aberto na lista de tipos: extensão, versão da análise e arquivos, do maior para o menor.
    pub scan_type: Option<(String, u32, Vec<u32>)>,
    /// Arquivos escolhidos na lista do tipo, e a linha do último clique (para o Shift).
    pub scan_pick: Vec<u32>,
    pub scan_anchor: usize,
    /// Arquivos a apagar para sempre, já confirmados.
    pub scan_purge: Vec<u32>,
    pub scan_del: std::sync::Arc<crate::pages::analyze::DeleteShared>,
    pub installed: bool,
    pub boot_items: Vec<autostart::Item>,
    pub boot_sel: Option<usize>,
    /// Página Cópias: histórico, listas e a lista aberta.
    pub cp: crate::pages::copies::Data,
    pub bk: crate::pages::backup::Data,
    pub su: crate::pages::updates::Data,
    pub rm: crate::pages::reminders::Data,
    pub dl: crate::pages::downloads::Data,
    pub boot_sig: Option<String>,
    pub services: Vec<services::Service>,
    pub svc_filter: u8,
    pub svc_search: String,
    pub svc_sel: Option<String>,
    pub svc_info: (String, String),
    pub selected: Option<String>,
    pub mon_tab: u8,
    pub mon_filter: Option<String>,
    pub mon_search: String,
    /// Primeiro toque no atalho de reiniciar o Explorer: o segundo, logo depois, confirma.
    explorer_armed: Option<Instant>,
    pub sel_pid: Option<u32>,
    /// Alvo do menu aberto no Monitor: programa, processos e o primeiro PID.
    pub mon_target: Option<(String, Vec<u32>)>,
    /// Desempenho: seção aberta (GPU, CPU, RAM, VRAM) e o programa aberto no detalhe.
    pub perf_tab: u8,
    pub perf_sel: Option<String>,
    pub svc_target: Option<(String, String)>,
    tool_logs: std::collections::HashMap<usize, tools::Shared>,
    exe_names: std::collections::HashMap<String, String>,
    exe_paths: std::collections::HashMap<String, Option<String>>,
    pub elevated: bool,
    pub autostart: bool,
    pub replaces_tm: bool,
    fg_pid: u32,
    pub fg_exe: String,
    /// Jogo em que outro mod trocou o formato da imagem e o HDR do Prisma ficou de fora (`HdrLive::other_format`).
    pub hdr_other_format: String,
    asked: HashSet<String>,
    last_tick: Instant,
    last_save: Instant,
    /// Última nova tentativa dos atalhos que o Windows recusou (a outra cópia do Prisma pode ter fechado).
    hk_retry: Instant,
    /// Campo de captura de atalho aberto na janela principal.
    ui_capturing: bool,
    /// Uma janela de acesso remoto está na frente: atalhos soltos (`remote_window`).
    remote_front: bool,
    /// Atalhos globais e ganchos pausados (`ui_capturing || remote_front`).
    hotkeys_paused: bool,
    engine: Option<Handle>,
    rec_start: Option<Instant>,
    /// Pasta da gravação em curso, para o aviso ao parar.
    rec_dir: String,
    hud: Hud,
    macro_hud: crate::overlays::MacroHud,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// Acessa o estado. Devolve None numa mensagem reentrante, que segue para o padrão.
pub fn with<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| a.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

pub fn start(background: bool) {
    unsafe {
        let inst = GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(hub_proc),
            lpszClassName: w!("PrismaHub"),
            hInstance: inst.into(),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let main = WNDCLASSW {
            lpfnWndProc: Some(main_proc),
            lpszClassName: w!("PrismaMain"),
            hInstance: inst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: LoadIconW(Some(inst.into()), PCWSTR(1 as *const u16)).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassW(&main);
        let picker = WNDCLASSW { lpfnWndProc: Some(picker_proc), lpszClassName: w!("PrismaPicker"), ..main };
        RegisterClassW(&picker);
        let find = WNDCLASSW { lpfnWndProc: Some(find_proc), lpszClassName: w!("PrismaFind"), ..main };
        RegisterClassW(&find);
        let Ok(hub) = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("PrismaHub"),
            w!("Prisma"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(inst.into()),
            None,
        ) else {
            return;
        };
        // Sem isso, uma cópia comum não consegue avisar a cópia aberta como administrador.
        let _ = ChangeWindowMessageFilterEx(hub, WM_SHOW, MSGFLT_ALLOW, None);
        let _ = ChangeWindowMessageFilterEx(hub, WM_COPYDATA, MSGFLT_ALLOW, None);
        let cfg = Config::load();
        // Gancho na pasta do carregador de mods: um Prisma novo leva o gancho novo (o mapa muda junto).
        if crate::pages::is_on(&cfg, Page::Hdr) {
            for g in cfg.hdr_games.iter().filter(|g| !g.mods.is_empty()) {
                crate::sys::inject::put_native(&g.mods);
            }
        }
        // Filtro de upscale que ficou ligado (o Prisma fechou com o jogo no Fullscreenizer): sem isso o motor
        // desenha por cima do jogo em janela na próxima vez.
        for a in cfg.fs_apps.iter().filter(|a| !a.path.is_empty()) {
            crate::shader_profile::upscale_off(std::path::Path::new(&a.path));
        }
        monitor::PERF.store(cfg.perf_always && crate::pages::is_on(&cfg, Page::Performance), Ordering::Relaxed);
        crate::capture::set_sharing(crate::pages::is_on(&cfg, Page::Share) && !crate::stream::host::room().is_empty());
        let shared = monitor::spawn(hub.0 as isize, WM_TICK);
        let mut app = App {
            hub,
            shared,
            snap: Snapshot::default(),
            main: None,
            page: Page::Home,
            refreshed_page: None,
            full: Fullscreenizer::default(),
            detector: Detector::new(),
            widget: Widget::new(),
            toast: Toast::new(),
            keyboard: Keyboard::new(),
            radial: Radial::new(),
            pads: Default::default(),
            eq: Default::default(),
            room_seen: None,
            notices_since: 0,
            prompt: Prompt::new(),
            file_prompt: Prompt::new_bottom(),
            hdr_menu: crate::hdr_menu::HdrMenu::new(),
            share_ask: None,
            file_notice_cur: None,
            file_notice_queue: std::collections::VecDeque::new(),
            usage: Usage::load(),
            hk_errors: Vec::new(),
            hk_ask: None,
            hk_asked: None,
            hk_last: Vec::new(),
            sessions: Vec::new(),
            plans: Vec::new(),
            plan_values: Vec::new(),
            active_plan: String::new(),
            #[cfg(debug_assertions)]
            test_meter_shown: false,
            cands: Vec::new(),
            unchecked: HashSet::new(),
            checked: HashSet::new(),
            stubborn: Vec::new(),
            pending: Vec::new(),
            windows: Vec::new(),
            sort: 0,
            store_tab: 0,
            disks: Vec::new(),
            disk_sel: 0,
            health: Default::default(),
            nets: Vec::new(),
            disk_load: None,
            tw_tab: 0,
            adj_tab: 0,
            shell_snap_engine: crate::bar::snap_vdesk::DirectionalSnapEngine::default(),
            shell_vdesk_ctrl: crate::bar::snap_vdesk::VirtualDesktopController::new(
                crate::bar::snap_vdesk::VirtualDesktopState::load(),
                crate::shell::adoption::is_explorer_shell_alive(),
                true,
            ),
            cfg_ui: Default::default(),
            shortcuts_tab: 0,
            tw_layers: Vec::new(),
            tw_on: HashSet::new(),
            tw_journal: tweaks::load_journal(),
            tw_apps: Vec::new(),
            tw_apps_slot: Default::default(),
            tw_apps_loading: false,
            tw_apps_loaded: false,
            tw_was_running: false,
            tw_run: Default::default(),
            upd: Default::default(),
            upd_opened: false,
            upd_ask: false,
            upd_wait: false,
            upd_go: std::env::args().any(|a| a == "--update"),
            welcome: cfg.welcome.then(crate::pages::welcome::Choices::new),
            guide: None,
            news: None,
            news_from: None,
            setup_plan: None,
            tm_check: None,
            tm_refused: false,
            hook_keys: Vec::new(),
            meter: crate::meter::Meter::new(),
            rec_window: true,
            rec_hwnd: 0,
            pw_sel: String::new(),
            report: crate::report::Form::default(),
            paint_window: (HWND::default(), 1.0),
            pw_edit: None,
            pw_search: String::new(),
            pw_hidden: false,
            pw_battery: false,
            pw_list: Default::default(),
            hdr: Default::default(),
            hdr_screen: 0,
            hdr_mode: 0,
            hdr_keep_sat: 0,
            cal: Default::default(),
            sync: Default::default(),
            pick_for: None,
            pick_win: None,
            pick_search: String::new(),
            find: Default::default(),
            pop: Default::default(),
            find_win: None,
            find_close: false,
            find_opts: false,
            find_drives: Vec::new(),
            pick_list: Default::default(),
            snd_seen: std::collections::HashSet::new(),
            eq_sync: Default::default(),
            snd_vol_tries: std::collections::HashMap::new(),
            upd_last: None,
            started: Instant::now(),
            audit: Default::default(),
            diag: Default::default(),
            tool_sel: 0,
            tool_drive: 0,
            tool_mode: 0,
            tool_net: 0,
            tool_dns: 0,
            tool_ack: false,
            tool_src: String::new(),
            tool_dst: String::new(),
            programs: Vec::new(),
            un_sort: 0,
            boot_sort: 0,
            un_search: String::new(),
            un_review: false,
            un_job: Default::default(),
            un_left: None,
            scan: Default::default(),
            scan_progress: Default::default(),
            scan_drive: 0,
            scan_at: None,
            scan_tab: 0,
            scan_sel: None,
            scan_goto: None,
            scan_delete: None,
            scan_type: None,
            scan_pick: Vec::new(),
            scan_anchor: 0,
            scan_purge: Vec::new(),
            scan_del: Default::default(),
            installed: crate::startup::is_installed(),
            boot_items: Vec::new(),
            boot_sel: None,
            cp: Default::default(),
            bk: Default::default(),
            su: Default::default(),
            rm: Default::default(),
            dl: Default::default(),
            boot_sig: None,
            services: Vec::new(),
            svc_filter: 0,
            svc_search: String::new(),
            svc_sel: None,
            svc_info: Default::default(),
            selected: None,
            mon_tab: 0,
            mon_filter: None,
            mon_search: String::new(),
            explorer_armed: None,
            sel_pid: None,
            mon_target: None,
            perf_tab: 0,
            perf_sel: None,
            svc_target: None,
            tool_logs: std::collections::HashMap::new(),
            exe_names: std::collections::HashMap::new(),
            exe_paths: std::collections::HashMap::new(),
            elevated: crate::startup::is_elevated(),
            autostart: crate::startup::is_enabled(),
            replaces_tm: crate::startup::replaces_taskmgr(),
            fg_pid: 0,
            fg_exe: String::new(),
            hdr_other_format: String::new(),
            asked: HashSet::new(),
            last_tick: Instant::now(),
            side_seen: None,
            title_hot: Vec::new(),
            palette: Default::default(),
            side_folded: [false; 5],
            last_save: Instant::now(),
            hk_retry: Instant::now(),
            ui_capturing: false,
            remote_front: false,
            hotkeys_paused: false,
            engine: None,
            rec_start: None,
            rec_dir: String::new(),
            hud: Hud::new(),
            macro_hud: crate::overlays::MacroHud::new(),
            cfg,
        };
        if !app.first_run() {
            app.sync_prisma_plans();
        }
        #[cfg(debug_assertions)]
        for a in std::env::args() {
            if let Some(path) = a.strip_prefix("--test-grab=") {
                let mon = capture::cursor_monitor();
                eprintln!("{:?}", capture::monitor_color(mon));
                let t = Instant::now();
                match capture::grab(mon) {
                    Ok(f) => {
                        eprintln!("{}x{} hdr={} {:?}", f.w, f.h, f.half.is_some(), t.elapsed());
                        eprintln!("{:?}", capture::save_png(path, f.w, f.h, &f.bgra));
                        if let Some(h) = &f.half {
                            eprintln!("nits maior, media, p99: {:?}", capture::half_nits(h));
                            eprintln!("{:?}", capture::save_jxr(&format!("{path}.jxr"), f.w, f.h, h));
                        }
                    }
                    Err(e) => eprintln!("erro {e:?}"),
                }
                std::process::exit(0);
            }
            if let Some(path) = a.strip_prefix("--test-rec=") {
                use capture::engine::*;
                let mon = capture::cursor_monitor();
                let codec = match std::env::var("PRISMA_CODEC").as_deref() {
                    Ok("hevc") => capture::mux::Codec::Hevc,
                    Ok("h264") => capture::mux::Codec::H264,
                    _ => capture::mux::Codec::Av1,
                };
                let h = start(Settings {
                    // PRISMA_TEST_WINDOW=<hwnd> grava uma janela em vez do monitor.
                    target: std::env::var("PRISMA_TEST_WINDOW").ok().and_then(|v| v.parse().ok()).map_or(Target::Monitor(mon.0 as isize), Target::Window),
                    out_h: 0,
                    fps: 60,
                    codec,
                    cursor: true,
                    sys_audio: true,
                    audio_pid: 0,
                    mic: false,
                    hdr10: std::env::var("PRISMA_HDR10").is_ok(),
                    replay_secs: 3,
                });
                std::thread::sleep(std::time::Duration::from_millis(1500));
                h.send(Cmd::Record(path.to_string()));
                std::thread::sleep(std::time::Duration::from_secs(6));
                h.send(Cmd::SaveReplay(format!("{path}.replay.mp4")));
                std::thread::sleep(std::time::Duration::from_millis(300));
                h.send(Cmd::StopRecord);
                std::thread::sleep(std::time::Duration::from_millis(300));
                let (f, d, b) = (h.status.frames.load(std::sync::atomic::Ordering::Relaxed), h.status.dropped.load(std::sync::atomic::Ordering::Relaxed), h.status.bytes.load(std::sync::atomic::Ordering::Relaxed));
                eprintln!("quadros {f} perdidos {d} bytes {b} falhou {} {}", h.status.failed.load(std::sync::atomic::Ordering::Relaxed), h.info.lock().unwrap());
                h.stop();
                std::process::exit(0);
            }
            if let Some(v) = a.strip_prefix("--test-stream=") {
                capture::live::bench(v);
                std::process::exit(0);
            }
            if let Some(path) = a.strip_prefix("--selftest=") {
                crate::selftest::run(path, app.shared.clone());
                std::process::exit(0);
            }
            if let Some(path) = a.strip_prefix("--test-uninstall=") {
                crate::selftest::fake_uninstall(path);
                std::process::exit(0);
            }
            if let Some(path) = a.strip_prefix("--test-misc=") {
                crate::selftest::misc(path);
                std::process::exit(0);
            }
            if let Some(path) = a.strip_prefix("--test-tweaks=") {
                crate::selftest::tweaks(path);
                std::process::exit(0);
            }
            if let Some(path) = a.strip_prefix("--test-tools=") {
                crate::selftest::toolrun(path);
                std::process::exit(0);
            }
            if let Some(path) = a.strip_prefix("--test-audit=") {
                crate::selftest::audit(path);
                std::process::exit(0);
            }
            if a == "--test-crash" {
                windows::Win32::System::Diagnostics::Debug::RaiseException(0xE000_0001, 0, None);
            }
            // Só diz qual Explorer fecharia, sem fechar.
            if let Some(path) = a.strip_prefix("--test-explorer=") {
                let pid = procs::shell_pid();
                let file = pid.and_then(procs::image_path).unwrap_or_default();
                let before = crate::sys::update::file_version(std::path::Path::new(&std::env::current_exe().unwrap_or_default()));
                let _ = std::fs::write(path, format!("pid={pid:?}\nfile={file}\nversion={before:?}\n"));
                std::process::exit(0);
            }
            if let Some(path) = a.strip_prefix("--test-report=") {
                crate::report::self_test(path, &Snapshot::default());
                std::process::exit(0);
            }
            if a == "--test-panic" {
                panic!("teste do relatório");
            }
            if let Some(path) = a.strip_prefix("--test-patterns=") {
                let info = crate::sys::hdr::read();
                let _ = std::fs::write(path, crate::sys::patterns::exact_test(&info.screens[0].gdi));
                std::process::exit(0);
            }
            if let Some(v) = a.strip_prefix("--test-restore=") {
                let (path, previous) = v.split_once('|').unwrap();
                let info = crate::sys::hdr::read();
                let s = &info.screens[0];
                let t = crate::sys::hdrcal::Target { adapter: s.adapter, source: s.source };
                let _ = std::fs::write(path, crate::sys::hdrcal::restore_test(t, previous));
                std::process::exit(0);
            }
            if let Some(path) = a.strip_prefix("--test-profile=") {
                use crate::sys::hdrcal::{self, Target};
                let info = crate::sys::hdr::read();
                let s = &info.screens[0];
                let p = s.profile.as_ref().unwrap();
                let t = Target { adapter: s.adapter, source: s.source };
                let e = s.hardware.as_ref().unwrap();
                let _ = std::fs::write(path, hdrcal::activation_test(t, &s.gdi, &p.name, p.light, e.primaries, p.saturation.unwrap_or(0.0)));
                std::process::exit(0);
            }
            if let Some(path) = a.strip_prefix("--test-hdr=") {
                let _ = std::fs::write(path, format!("{:#?}", crate::sys::hdr::read()));
                std::process::exit(0);
            }
            if let Some(v) = a.strip_prefix("--test-autohdr=") {
                let (exe, mode) = v.split_once('|').unwrap();
                let ok = crate::sys::autohdr::apply(exe, mode.parse().unwrap());
                let rtx = [0x00DD_48FB, 0x0043_2F84, 0x1077_A11A].map(|id| crate::sys::drs::read(exe, id));
                println!("{ok} rtx {rtx:?}");
                std::process::exit(0);
            }
            if let Some(v) = a.strip_prefix("--test-plan=") {
                use crate::sys::powerplan as pp;
                let (path, id) = v.split_once('|').unwrap();
                let g = power::parse_guid(id).unwrap();
                let t = Instant::now();
                let list = pp::read(&g);
                let mut out = format!("{} opcoes em {} ms, {} ocultas, bateria {}\n", list.len(), t.elapsed().as_millis(), list.iter().filter(|s| s.hidden).count(), pp::has_battery());
                for s in &list {
                    out += &format!("{} | {} | ac {} dc {} | oculta {} | {:?}\n", s.group, s.name, s.ac, s.dc, s.hidden, s.kind);
                }
                if let Some(s) = list.iter().find(|s| matches!(s.kind, pp::Kind::Range { max, .. } if max >= 100 && max < 1000) && s.ac < 50) {
                    let wrote = pp::write(&g, s, false, s.ac + 1, false);
                    let again = pp::read(&g);
                    out += &format!("escrevi {} de {} para {}: {wrote}, leitura {:?}\n", s.name, s.ac, s.ac + 1, again.iter().find(|x| x.id == s.id).map(|x| x.ac));
                }
                let _ = std::fs::write(path, out);
                std::process::exit(0);
            }
            if let Some(path) = a.strip_prefix("--test-keep=") {
                let _ = std::fs::write(path, crate::sys::keepalive::probe(2, 3));
                std::process::exit(0);
            }
            if let Some(v) = a.strip_prefix("--test-frames=") {
                let p: Vec<&str> = v.split('|').collect();
                let _ = std::fs::write(p[0], crate::sys::frames::measure(p[1].parse().unwrap(), p[2].parse().unwrap()));
                std::process::exit(0);
            }
            if let Some(v) = a.strip_prefix("--test-inject=") {
                let p: Vec<&str> = v.split('|').collect();
                let _ = std::fs::write(p[0], crate::sys::inject::test(p[1].parse().unwrap(), p[2].parse().unwrap(), p[3].parse().unwrap()));
                std::process::exit(0);
            }
            // Estado do HDR num jogo já aberto com ele e os nits da tela: --test-hdrstat=saida.txt|pid
            if let Some(v) = a.strip_prefix("--test-hdrstat=") {
                let (out, pid) = v.split_once('|').unwrap();
                let l = crate::sys::inject::Limiter::attach(pid.parse().unwrap());
                let (stats, split) = (l.as_ref().and_then(|l| l.hdr_stats()), l.as_ref().and_then(|l| l.hdr_split()));
                let nits = crate::capture::grab(crate::capture::cursor_monitor()).ok().and_then(|f| f.half.as_ref().map(|h| crate::capture::half_nits(h)));
                let _ = std::fs::write(out, format!("cadeias, quadros, erro {stats:?}; saída, interface, quadros separados {split:?}; nits maior, média, p99 {nits:?}\n"));
                std::process::exit(0);
            }
            // Saída, jogo, arquivo de ajustes e, se houver, argumentos do jogo: --test-hdrgame=saida.txt|C:\jogo.exe|ajustes.txt|-force-vulkan
            if let Some(v) = a.strip_prefix("--test-hdrgame=") {
                let p: Vec<&str> = v.split('|').collect();
                crate::sys::inject::test_hdr(p[0], p[1], p[2], p.get(3).copied().unwrap_or(""));
                std::process::exit(0);
            }
            if let Some(v) = a.strip_prefix("--test-drs=") {
                let p: Vec<&str> = v.split('|').collect();
                let r = match p[2] {
                    "0" => crate::sys::drs::test_clear(p[1]),
                    "read" => format!("{:?}", crate::sys::drs::read(p[1], crate::sys::drs::FRAME_LIMIT)),
                    "page" => crate::sys::drs::test_page(p[1]),
                    fps => crate::sys::drs::test(p[1], fps.parse().unwrap()),
                };
                let _ = std::fs::write(p[0], r);
                std::process::exit(0);
            }
            if let Some(path) = a.strip_prefix("--test-catalog=") {
                let t = Instant::now();
                let list = crate::sys::catalog::list(Vec::new());
                let mut out = format!("{} programas em {} ms\n", list.len(), t.elapsed().as_millis());
                for e in &list {
                    out += &format!("{} | {}\n", e.name, e.path);
                }
                let _ = std::fs::write(path, out);
                std::process::exit(0);
            }
            // Disco, pasta para o arquivo de teste e onde gravar: --test-index=C|pasta|saida.txt
            #[cfg(debug_assertions)]
            if let Some(v) = a.strip_prefix("--test-index=") {
                let p: Vec<&str> = v.split('|').collect();
                let letter = p[0].chars().next().unwrap_or('C').to_ascii_uppercase();
                let _ = std::fs::write(p[2], crate::sys::index::self_test(letter, p[1]));
                std::process::exit(0);
            }
            if let Some(path) = a.strip_prefix("--test-update=") {
                let _ = std::fs::write(path, crate::sys::update::speed_test());
                std::process::exit(0);
            }
            if let Some(v) = a.strip_prefix("--test-dl-bench=") {
                let (url, out_path) = v.split_once('|').unwrap_or((crate::downloads::YTDLP_RELEASE_URL, v));
                let target = if url.is_empty() { crate::downloads::YTDLP_RELEASE_URL } else { url };
                let text = match crate::downloads::http_engine::benchmark_url(target, 8, 16 << 20) {
                    Ok(r) => format!(
                        "url={}\nbytes={}\n1x={:.2} MB/s ({} ms)\n{}x={:.2} MB/s ({} ms)\nspeedup={:.2}x\n",
                        r.url, r.bytes, r.single_mbps, r.single_ms, r.conns, r.multi_mbps, r.multi_ms, r.speedup
                    ),
                    Err(e) => format!("erro={e}\n"),
                };
                let _ = std::fs::write(out_path, text);
                std::process::exit(0);
            }
            // Arquivo assinado por tools/update-key.ps1, a versão usada e onde gravar o resultado.
            if let Some(arg) = a.strip_prefix("--test-sign=") {
                let p: Vec<&str> = arg.split('|').collect();
                let _ = std::fs::write(p[2], crate::sys::update::sign_test(p[0], p[1]));
                std::process::exit(0);
            }
            if let Some(v) = a.strip_prefix("--test-scan=") {
                let (name, path) = v.split_once('|').unwrap_or((v, "scan.txt"));
                let _ = std::fs::write(path, crate::sys::uninstall::scan_preview(name));
                std::process::exit(0);
            }
            if let Some(v) = a.strip_prefix("--test-force=") {
                let (h, path) = v.split_once('|').unwrap_or((v, "forca.txt"));
                let hwnd = HWND(h.parse::<isize>().unwrap_or(0) as *mut _);
                let text = match procs::force_close(hwnd) {
                    procs::Forced::Killed(n) => format!("encerrou {n}"),
                    procs::Forced::Closed => "fechamento normal".to_string(),
                    procs::Forced::Denied(n) => format!("recusado {n}"),
                    procs::Forced::Nothing => "nada".to_string(),
                };
                let _ = std::fs::write(path, text);
                std::process::exit(0);
            }
            if let Some(v) = a.strip_prefix("--test-route=") {
                let (pid, path) = v.split_once('|').unwrap_or((v, "rota.txt"));
                let pid: u32 = pid.parse().unwrap_or(0);
                let mut out = String::new();
                for (capture, name) in [(false, "saida"), (true, "entrada")] {
                    for d in audio::devices(capture) {
                        let on = audio::set_route(pid, capture, &d.id);
                        let read = audio::route_of(pid, capture).unwrap_or_default();
                        out += &format!("{name} {}: {on} leitura confere {}\n", d.name, read.contains(&d.id));
                    }
                    out += &format!("  padrao: {} vazio {}\n", audio::set_route(pid, capture, ""), audio::route_of(pid, capture).is_some_and(|r| r.is_empty()));
                }
                let _ = std::fs::write(path, out);
                std::process::exit(0);
            }
            if let Some(v) = a.strip_prefix("--test-proc-audio=") {
                let (pid, path) = v.split_once('|').unwrap_or((v, "som.txt"));
                let _ = std::fs::write(path, capture::sound::probe(pid.parse().unwrap_or(0), 4000));
                std::process::exit(0);
            }
            if a == "--twlog" {
                app.cfg.tw_log = true;
                app.tw_run.lock().unwrap().lines = crate::selftest::tweak_log();
            }
            if a == "--profiles" {
                app.page = Page::Tweaks;
                app.tw_tab = 1;
                app.tw_layers = vec!['J', 'D'];
                for t in tweaks::CATALOG {
                    if t.base.chars().any(|c| "JD".contains(c)) {
                        app.tw_on.insert(t.id);
                    }
                }
            }
            if let Some(path) = a.strip_prefix("--test-svc=") {
                let mut out = String::new();
                // Sem fechar nada entre um e outro: cada abertura tem de fechar a anterior.
                for name in ["Agendador de Tarefas", "Adaptador de Desempenho WMI", "Windows Update"] {
                    let t0 = Instant::now();
                    let r = services::open_properties(name);
                    let elapsed = t0.elapsed();
                    let open = services::console_windows();
                    out += &format!("{name}: {r:?} em {elapsed:?}, consoles {}\n", open.len());
                    for f in open {
                        out += &format!("  {:?}\n", services::console_dump(f));
                    }
                }
                services::close_consoles();
                let _ = std::fs::write(path, out);
                std::process::exit(0);
            }
            if let Some(d) = a.strip_prefix("--scan=") {
                app.page = Page::Analyze;
                let c = d.chars().next().unwrap_or('X');
                app.scan_drive = mft::drives().iter().position(|l| *l == c).unwrap_or(0);
                mft::start(c, app.scan_progress.clone(), app.scan.clone());
            }
            if a == "--test-gpu" {
                let mut k = crate::sys::kmt::Kmt::new().expect("kmt");
                k.read();
                for _ in 0..3 {
                    std::thread::sleep(std::time::Duration::from_secs(1));
                    let r = k.read();
                    eprintln!("kmt uso {:.1}% vram {} de {} MB", r.util, r.used >> 20, r.total >> 20);
                }
                if let Some(n) = crate::sys::nvml::Nvml::load() {
                    let r = n.read();
                    eprintln!("nvml uso {:.1}% vram {} de {} MB {} C", r.util, r.used >> 20, r.total >> 20, r.temp);
                }
                std::process::exit(0);
            }
            if a == "--test-audio" {
                for s in audio::sessions() {
                    eprintln!("{} pid {} vol {:.2} mudo {} ativo {}", s.exe, s.pid, s.volume, s.muted, s.active);
                }
                if let Some(s) = audio::sessions().into_iter().next() {
                    let v = s.volume;
                    let pid = s.pid;
                    eprintln!("mudança {:?}", audio::change_focused(pid, audio::Change::Step(-5)).map(|r| r.0));
                    eprintln!("lido {:?}", audio::for_process(pid).first().map(|x| x.volume));
                    for x in audio::for_process(pid) {
                        x.set_volume(v);
                    }
                    eprintln!("restaurado {:?}", audio::for_process(pid).first().map(|x| x.volume));
                }
                std::process::exit(0);
            }
            if let Some(name) = a.strip_prefix("--test-task=") {
                let exe = std::path::PathBuf::from(std::env::var("ComSpec").unwrap_or_default());
                let mine = std::env::current_exe().unwrap_or_default().with_file_name("cmd.exe");
                let _ = std::fs::copy(&exe, &mine);
                eprintln!("criou: {}", crate::startup::create_task(name, &mine, "/c exit", true, false));
                std::process::exit(0);
            }
            if let Some(path) = a.strip_prefix("--test-overlay=") {
                let mon = capture::cursor_monitor();
                if let Ok(f) = capture::grab(mon) {
                    capture::shot::open(f, mon, String::new(), false, None);
                    capture::shot::debug_setup(path);
                }
            }
            // Imagens do guia: como um PC que ainda não escolheu nada.
            if a == "--shot-clean" {
                app.replaces_tm = false;
                app.cfg.tm_hook = false;
            }
            app.page = match a.as_str() {
                "--page=storage" => Page::Storage,
                "--page=boot" => Page::Startup,
                "--page=tweaks" => Page::Tweaks,
                "--page=tools" => Page::Tools,
                "--page=copies" => Page::Copies,
                "--page=downloads" => Page::Downloads,
                "--taskmgr" => Page::Monitor,
                "--page=home" => Page::Home,
                "--page=backup" => Page::Backup,
                "--page=games" => Page::Games,
                "--page=updates" => Page::Updates,
                "--page=uninstall" => Page::Uninstall,
                "--page=analyze" => Page::Analyze,
                "--page=search" => Page::Search,
                "--page=services" => Page::Services,
                "--page=optimize" => Page::Optimize,
                "--page=energy" => Page::Energy,
                "--page=full" => Page::Fullscreen,
                "--page=volume" => Page::Volume,
                "--page=hdr" => Page::Hdr,
                "--page=nvidia" => Page::Nvidia,
                "--page=meter" => Page::Meter,
                "--page=capture" => Page::Capture,
                "--page=share" => Page::Share,
                "--page=shaders" => Page::Shaders,
                "--page=controllers" => Page::Controllers,
                "--page=shell" => Page::Shell,
                "--page=reminders" => Page::Reminders,
                "--page=diag" => Page::Diag,
                "--page=widget" => Page::Widget,
                "--page=adjust" => Page::Adjust,
                "--page=report" => Page::Report,
                "--page=guide" => Page::Guide,
                "--page=news" => Page::News,
                _ => app.page,
            };
        }
        app.refresh_plans();
        // Plano fixo vale também depois de reiniciar; com a troca ligada, quem decide é o detector.
        if !app.cfg.power_auto && !app.cfg.plan_fixed.is_empty() && app.on(Page::Energy) {
            app.apply_power_choice();
        }
        if app.search_live() {
            app.load_disks();
        }
        app.register_hotkeys();
        crate::sys::keepalive::set(if app.on(Page::Volume) { app.cfg.snd_keep } else { 0 });
        app.widget.set_visible(app.cfg.widget_on && app.on(Page::Widget));
        tray_add(hub, true);
        let testing = std::env::args().any(|a| a.starts_with("--test-"));
        let open = !background && !testing;
        if !testing {
            if app.on(Page::Volume) {
                let mic_ext = audio::load_mic_ext();
                if mic_ext.auto_duck_enabled {
                    audio::configure_auto_duck(true, mic_ext.duck_target_pct, mic_ext.duck_threshold_dbfs);
                }
                if app.cfg.surround_auto && !app.cfg.surround_out.is_empty() && crate::sys::vbcable::input_id().is_some() {
                    let hdmi_id = app.cfg.surround_out.clone();
                    let eq_on = app.cfg.surround_eq;
                    let rear_db = app.cfg.surround_rear_db;
                    let (eq_name, eq_prof) = crate::sys::surround::resolve_eq_for_app(&app, &hdmi_id);
                    let _ = std::thread::Builder::new().name("surround-auto".into()).spawn(move || {
                        if let Err(e) = crate::sys::surround::start(&hdmi_id, eq_on, rear_db, &eq_name, eq_prof.as_ref()) {
                            crate::config::log(&format!("surround auto: {e}"));
                        }
                    });
                }
            }
            let _ = WTSRegisterSessionNotification(hub, NOTIFY_FOR_THIS_SESSION);
            audio::watch_default_output(hub.0 as isize);
            SetTimer(Some(hub), TIMER_ROOM, 1000, None);
            crate::link::set_backup_on(app.on(Page::Backup));
            crate::link::set_hdr_on(app.on(Page::Hdr));
            if app.on(Page::Backup) {
                crate::backup::start();
            }
            if app.on(Page::Reminders) {
                crate::reminders::start(hub);
            }
            crate::downloads::set_wake(hub, WM_DOWNLOADS_WAKE);
            if app.on(Page::Downloads) {
                let _ = crate::downloads::manager().start_bridge();
            }
            let need_eq_refresh = !app.elevated && crate::sys::eqapo::needs_refresh();
            if open && need_eq_refresh {
                app.toast.info("O motor do equalizador precisa atualizar (abra Som > Equalizador)");
            }
            if !need_eq_refresh {
                std::thread::spawn(|| {
                    if let Some(line) = crate::sys::eqapo::refresh_dll() {
                        crate::config::log(&format!("equalizador: {line}"));
                    }
                });
            } else {
                crate::config::log("equalizador: o motor do equalizador é de outra versão, e trocar pede administrador");
            }
        }
        // O .exe pode ter mudado de lugar (atualização, portátil movido): o item aponta para este.
        if !testing && !cfg!(debug_assertions) && crate::sys::copy::menu_on() {
            std::thread::spawn(|| crate::sys::copy::set_menu(true));
        }
        #[cfg(feature = "stream")]
        {
            crate::stream::files::set_wake_hwnd(hub.0 as isize);
            if !testing && app.on(Page::Share) {
                if crate::stream::weblink::has_pending() {
                    app.page = Page::Share;
                }
                share_start();
            }
        }
        APP.with(|a| *a.borrow_mut() = Some(app));
        if open {
            let _ = PostMessageW(Some(hub), WM_SHOW, WPARAM(0), LPARAM(0));
        }
    }
}

/// O que o Compartilhar faz ao abrir o Prisma, e de novo quando a função é religada.
fn share_start() {
    #[cfg(feature = "stream")]
    {
        std::thread::spawn(crate::stream::weblink::register);
        std::thread::spawn(|| {
            if let Some(line) = crate::stream::service::refresh_copy() {
                crate::config::log(&format!("compartilhar: {line}"));
            }
        });
    }
}

static SHUTTING_DOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static FS_CLIP_TIMER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn shutdown() {
    if SHUTTING_DOWN.swap(true, Ordering::AcqRel) {
        return;
    }
    crate::sys::hotkeys::stop();
    crate::sys::macros::stop_recording_and_join();
    // O TerminateProcess não manda o Up: sem isto, tecla ou clique segurado pelo controle fica preso no Windows.
    crate::sys::remap::release_held();
    // A macro parada solta a tecla da thread dela, até uns 10 ms depois.
    crate::sys::macros::wait_stopped(std::time::Duration::from_millis(50));
    crate::sys::remap::flush_last();
    crate::sys::pads::release_pads();
    crate::sys::surround::shutdown();
    crate::sys::audio::shutdown();
    crate::pages::share::shutdown();
    crate::downloads::shutdown();
    crate::reminders::stop();
    crate::sys::procs::shutdown();
    crate::sys::power::restore_all_guards();
    let _ = crate::optimizer::restore_all_ecoqos();
    with(|a| a.meter.leave(&mut a.cfg));
    with(|a| {
        if a.on(Page::Energy) && a.cfg.power_auto && a.detector.mode != Mode::Rest && !a.cfg.plan_rest.is_empty() {
            let _ = power::set_active(&a.cfg.plan_rest);
        }
        for p in a.full.restore_all() {
            crate::shader_profile::upscale_off(std::path::Path::new(&p));
        }
        if FS_CLIP_TIMER.swap(false, Ordering::AcqRel) {
            unsafe {
                let _ = KillTimer(Some(a.hub), TIMER_FS_CLIP);
            }
        }
        if a.rec_start.is_some() {
            a.toggle_record(true);
        }
        capture::set_paused(false);
        a.stop_engine();
        a.report.window_closed();
        if let Ok(mut g) = CONTROL_VDD_GUARD.lock() {
            *g = None;
        }
        a.cfg.save();
        a.usage.save();
        crate::sys::index::flush();
        crate::sys::cmds::term_stop();
        let _ = unsafe { WTSUnRegisterSessionNotification(a.hub) };
        tray_remove(a.hub);
    });
    capture::set_paused(false);
    crate::shader::cost::read(0);
}

unsafe fn tray_add(hub: HWND, add: bool) {
    let inst = GetModuleHandleW(None).unwrap_or_default();
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hub,
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        hIcon: LoadIconW(Some(inst.into()), PCWSTR(1 as *const u16)).unwrap_or_default(),
        ..Default::default()
    };
    let tip: Vec<u16> = "Prisma".encode_utf16().collect();
    nid.szTip[..tip.len()].copy_from_slice(&tip);
    let _ = Shell_NotifyIconW(if add { NIM_ADD } else { NIM_MODIFY }, &nid);
}

fn tray_remove(hub: HWND) {
    let nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hub,
        uID: 1,
        ..Default::default()
    };
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

impl App {
    /// Na primeira vez, cria os planos do Prisma e vincula ambos à troca automática.
    fn first_run(&mut self) -> bool {
        if !self.cfg.first_run {
            return false;
        }
        self.cfg.first_run = false;
        // O modo portátil não deixa rastros: planos só na versão instalada.
        if self.installed && !std::env::args().any(|a| a.starts_with("--test-")) {
            let res = power::reapply_prisma_plans();
            self.bind_prisma_plans(&res, true);
            if res.applied {
                self.cfg.plans_rev = power::PLANS_REV;
            }
        }
        self.cfg.save();
        true
    }

    /// Reaplica os planos Prisma uma única vez após atualização de perfil, mantendo os mesmos GUIDs.
    fn sync_prisma_plans(&mut self) {
        if !self.installed || self.cfg.plans_rev >= power::PLANS_REV || std::env::args().any(|a| a.starts_with("--test-")) {
            return;
        }
        let plans = power::list();
        let had_any = plans
            .iter()
            .any(|p| power::is_prisma(&p.name, power::NAME_REST) || power::is_prisma(&p.name, power::NAME_GAME));
        if !had_any {
            self.cfg.plans_rev = power::PLANS_REV;
            self.cfg.save();
            return;
        }
        self.backup_prisma_plans(&plans);
        let res = power::reapply_prisma_plans();
        if !res.applied {
            return;
        }
        self.bind_prisma_plans(&res, false);
        self.cfg.plans_rev = power::PLANS_REV;
        self.cfg.save();
    }

    fn backup_prisma_plans(&self, plans: &[Plan]) {
        let dir = crate::config::data_dir().join("planos");
        for p in plans {
            if power::is_prisma(&p.name, power::NAME_REST) || power::is_prisma(&p.name, power::NAME_GAME) {
                crate::sys::powerplan::backup(&dir, &p.id);
            }
        }
    }

    fn bind_prisma_plans(&mut self, res: &power::PrismaPlans, force: bool) {
        if let Some(rest) = &res.rest {
            if force || self.cfg.plan_rest.is_empty() || self.cfg.plan_rest.eq_ignore_ascii_case(power::BALANCED_ID) {
                self.cfg.plan_rest = rest.clone();
            }
        }
        if let Some(game) = &res.game {
            if force || self.cfg.plan_game.is_empty() || self.cfg.plan_game.eq_ignore_ascii_case(power::HIGH_PERF_ID) {
                self.cfg.plan_game = game.clone();
            }
        }
    }

    /// Cria ou refaz Prisma Repouso e Prisma Jogo no mesmo GUID (botão da aba Energia).
    pub fn apply_prisma_plans(&mut self, creating: bool) {
        let cur = power::list();
        self.backup_prisma_plans(&cur);
        let res = power::reapply_prisma_plans();
        if !res.applied {
            self.refresh_plans();
            let hint = if self.elevated { "O Windows não aplicou os planos" } else { "Precisa do Prisma como administrador" };
            self.toast.info(hint);
            return;
        }
        self.bind_prisma_plans(&res, creating);
        self.cfg.plans_rev = power::PLANS_REV;
        self.cfg.save();
        self.refresh_plans();
        self.apply_power_choice();
        self.toast.info(if creating { "Planos Prisma criados" } else { "Planos Prisma atualizados" });
    }

    /// Abrir uma versão mais nova que a última aberta mostra o que mudou desde ela. `before` é a
    /// versão do arquivo trocado na atualização, para quem veio de uma versão que não anotava.
    pub fn check_news(&mut self, before: Option<String>) {
        let cur = crate::sys::update::current();
        let from = if self.cfg.seen_version.is_empty() { before } else { Some(self.cfg.seen_version.clone()) };
        if let Some(f) = from.filter(|f| crate::sys::update::is_newer(&cur, f) && crate::pages::news::has_news(f)) {
            self.news_from = Some(f);
            self.page = Page::News;
        }
        if self.cfg.seen_version != cur {
            self.cfg.seen_version = cur;
            self.cfg.save();
        }
    }

    pub fn refresh_plans(&mut self) {
        let had = !self.plans.is_empty();
        let prev_plans: Vec<(String, String)> = self.plans.iter().map(|p| (p.id.clone(), p.name.clone())).collect();
        let prev_active = self.active_plan.clone();
        // O nome dos planos do Prisma acompanha o idioma; só grava quando muda, e como a criação, só na versão instalada.
        if self.installed {
            power::rename_prisma_plans();
        }
        self.plans = power::list();
        self.plan_values = self.plans.iter().map(power::values).collect();
        self.active_plan = power::active().unwrap_or_default();
        if had
            && (self.plans.iter().map(|p| (&p.id, &p.name)).ne(prev_plans.iter().map(|(i, n)| (i, n)))
                || !self.active_plan.eq_ignore_ascii_case(&prev_active))
        {
            crate::link::options_changed("");
        }
    }

    fn unregister_all_hotkeys(&self) {
        unsafe {
            for id in [HK_FULL, HK_WIDGET, HK_OPT, HK_SHOT, HK_SHOT_FULL, HK_SHOT_WIN, HK_SHOT_MON, HK_REC, HK_REC_FULL, HK_METER_C, HK_METER_F, HK_METER_O, HK_LIMIT_T, HK_LIMIT_UP, HK_LIMIT_DOWN, HK_LOG, HK_METER_KEYS, HK_REPLAY, HK_FORCE, HK_EXPLORER, HK_FIND, HK_MACRO, HK_SHOW, HK_SHADER, HK_SHADER_MENU, HK_HDR_MENU, HK_VOL_UP, HK_VOL_DOWN, HK_MUTE] {
                let _ = UnregisterHotKey(Some(self.hub), id);
            }
            for i in 0..SND_KEYS_MAX as i32 {
                let _ = UnregisterHotKey(Some(self.hub), HK_SND + i);
            }
            for i in 0..RUN_KEYS_MAX as i32 {
                let _ = UnregisterHotKey(Some(self.hub), HK_RUN + i);
            }
            for id in HK_ACT..HK_ACT_END {
                let _ = UnregisterHotKey(Some(self.hub), id);
            }
        }
    }

    pub fn register_hotkeys(&mut self) {
        self.register_hotkeys_ex(false);
    }

    pub fn rearm_hotkeys(&mut self) {
        self.register_hotkeys_ex(true);
    }

    fn register_hotkeys_ex(&mut self, rearm: bool) {
        self.unregister_all_hotkeys();
        self.hook_keys.clear();
        self.hk_errors.clear();
        let mut list = self.hotkey_list();
        let mut now = hk_keys(&list);
        if let Some((id, other)) = hk_conflict(&self.hk_last, &now) {
            // Volta ao que estava até a resposta: Não mantém como antes.
            let hk = now.iter().find(|e| e.0 == id).map_or(Hotkey::default(), |e| e.1);
            let old = self.hk_last.iter().find(|e| e.0 == id).map_or(Hotkey::default(), |e| e.1);
            if let Some(s) = self.hk_slot(id) {
                *s = old;
            }
            self.cfg.save();
            self.hk_ask = Some(HkAsk::Swap { id, hk, other });
            list = self.hotkey_list();
            now = hk_keys(&list);
        }
        if self.hotkeys_paused {
            // Preserva `hk_last` para que ao despausar `hk_changed` dispare `HkAsk::Taken` se a nova tecla já tiver dono.
            self.sync_hook_ex(false);
            return;
        }
        let mut errors = Vec::new();
        let mut taken = None;
        for &(id, hk, name, norepeat) in &list {
            if hk.vk == 0 {
                continue;
            }
            // A versão de teste não pega o Alt+F4 do PC: ela roda junto com programas de verdade.
            #[cfg(debug_assertions)]
            if id == HK_FORCE && !std::env::args().any(|a| a.starts_with("--test-force-key=")) {
                continue;
            }
            if uses_hook_only(hk) {
                self.hook_keys.push(crate::sys::hotkeys::HookKey { id, vk: hk.vk, mods: hk.mods, norepeat });
                continue;
            }
            if self.try_register(id, hk, norepeat) || id == HK_FORCE {
                // Todo atalho aceito também entra no gancho dedicado (menos `HK_SHADER_MENU`, que o motor lê por
                // `GetAsyncKeyState`): `RegisterHotKey` falha em jogos (`RIDEV_NOHOTKEYS`/DirectInput) e teclas de mídia.
                if should_hook_key(id, hk) {
                    self.hook_keys.push(crate::sys::hotkeys::HookKey { id, vk: hk.vk, mods: hk.mods, norepeat });
                }
            } else {
                errors.push(hk_error(name, hk));
                if hk_changed(&self.hk_last, id, hk) {
                    taken = Some(hk);
                }
            }
        }
        if let (Some(hk), None) = (taken, self.hk_ask) {
            self.hk_ask = Some(HkAsk::Taken(hk));
        }
        self.hk_last = now;
        self.hk_errors = errors;
        self.sync_hook_ex(rearm);
    }

    fn try_register(&self, id: i32, hk: Hotkey, norepeat: bool) -> bool {
        let mut m = HOT_KEY_MODIFIERS(hk.mods);
        if norepeat {
            m |= MOD_NOREPEAT;
        }
        unsafe { RegisterHotKey(Some(self.hub), id, m, hk.vk) }.is_ok()
    }

    /// De tempos em tempos, tenta de novo só os atalhos que falharam: quem os segurava (a outra cópia do Prisma)
    /// pode ter fechado. Não mexe em pergunta nem no gancho do Fechar à força.
    fn retry_hotkeys(&mut self) {
        if self.hk_errors.is_empty() || self.hotkeys_paused || self.hk_retry.elapsed().as_secs() < 5 {
            return;
        }
        self.hk_retry = Instant::now();
        let mut got = false;
        for (id, hk, name, norepeat) in hk_to_retry(&self.hotkey_list(), &self.hk_errors) {
            if self.try_register(id, hk, norepeat) {
                let e = hk_error(name, hk);
                // Uma só: dois atalhos iguais na lista dão dois avisos iguais, e o segundo continua recusado.
                if let Some(i) = self.hk_errors.iter().position(|x| *x == e) {
                    self.hk_errors.remove(i);
                }
                if should_hook_key(id, hk) && !self.hook_keys.iter().any(|k| k.id == id) {
                    self.hook_keys.push(crate::sys::hotkeys::HookKey { id, vk: hk.vk, mods: hk.mods, norepeat });
                }
                got = true;
            }
        }
        if got {
            self.sync_hook();
        }
    }

    /// Atalhos globais: número, combinação, nome da função e se ignora a repetição da tecla.
    fn hotkey_list(&self) -> Vec<(i32, Hotkey, &'static str, bool)> {
        let c = &self.cfg;
        let mut list = vec![
            (HK_FULL, c.hk_fullscreen, "Fullscreenizer", true),
            (HK_WIDGET, c.hk_widget, "Widget", true),
            (HK_OPT, c.hk_optimize, "Otimizar", true),
            (HK_SHOT, c.hk_shot, "Foto da área", true),
            (HK_SHOT_FULL, c.hk_shot_full, "Foto da tela inteira", true),
            (HK_SHOT_WIN, c.hk_shot_win, "Foto da janela", true),
            (HK_SHOT_MON, c.hk_shot_mon, "Foto do monitor do mouse", true),
            (HK_REC, c.hk_record, "Gravar janela", true),
            (HK_REC_FULL, c.hk_record_full, "Gravar tela", true),
            (HK_METER_C, c.hk_meter_compact, "Medidor compacto", true),
            (HK_METER_F, c.hk_meter_full, "Medidor completo", true),
            (HK_METER_O, c.hk_meter_off, "Esconder medidor", true),
            (HK_LOG, c.hk_log, "Registro de dados", true),
            (HK_METER_KEYS, c.hk_meter_keys, "Controles do medidor", true),
            (HK_LIMIT_T, c.hk_limit_toggle, "Ligar o limitador", true),
            (HK_LIMIT_UP, c.hk_limit_up, "Aumentar o limite", false),
            (HK_LIMIT_DOWN, c.hk_limit_down, "Diminuir o limite", false),
            (HK_REPLAY, c.hk_replay, "Replay", true),
            (HK_FORCE, c.hk_force, "Fechar à força", true),
            (HK_EXPLORER, c.hk_explorer, "Reiniciar o Explorer", true),
            (HK_MACRO, c.hk_macro, "Gravar macro e parar", true),
            (HK_SHOW, c.hk_show, "Mostrar ou esconder o Prisma", true),
            (HK_HDR_MENU, c.hk_hdr_menu, "Menu do HDR no jogo", true),
            (HK_VOL_UP, Hotkey::new(c.vol_mods, VK_VOL_UP), "Aumentar volume", false),
            (HK_VOL_DOWN, Hotkey::new(c.vol_mods, VK_VOL_DOWN), "Diminuir volume", false),
            (HK_MUTE, Hotkey::new(c.vol_mods, VK_MUTE), "Mudo", true),
        ];
        // Pesquisa desligada: o atalho fica guardado, mas não conta.
        // Shaders: só com algum perfil a combinação fica presa no Windows.
        if crate::pages::shaders::in_use() {
            list.push((HK_SHADER, c.hk_shader[0], "Shader liga / desliga", true));
        }
        // O menu sempre: no jogo sem perfil é ele que cria um. Com o motor rodando, quem abre o menu é o motor.
        list.push((HK_SHADER_MENU, c.hk_shader[1], "Menu do shader no jogo", true));
        if c.search_on {
            list.push((HK_FIND, c.hk_find, "Pesquisar arquivos", true));
        }
        for (i, k) in c.snd_keys.iter().take(SND_KEYS_MAX).enumerate() {
            list.push((HK_SND + i as i32, k.key, "Aparelho padrão", true));
        }
        for (i, k) in c.run_keys.iter().take(RUN_KEYS_MAX).enumerate() {
            list.push((HK_RUN + i as i32, k.key, "Abrir programa", true));
        }
        for &(n, k) in &c.act_keys {
            // Os de aumentar e diminuir repetem segurando, como os próprios.
            list.push((HK_ACT + n as i32, k, crate::sys::remap::action_name(n), !matches!(n, 15 | 16)));
        }
        list.retain(|e| crate::pages::is_on(c, hk_page(e.0)));
        list
    }

    /// Onde fica no config o atalho de número `id`.
    fn hk_slot(&mut self, id: i32) -> Option<&mut Hotkey> {
        let c = &mut self.cfg;
        Some(match id {
            HK_FULL => &mut c.hk_fullscreen,
            HK_WIDGET => &mut c.hk_widget,
            HK_OPT => &mut c.hk_optimize,
            HK_SHOT => &mut c.hk_shot,
            HK_SHOT_FULL => &mut c.hk_shot_full,
            HK_SHOT_WIN => &mut c.hk_shot_win,
            HK_SHOT_MON => &mut c.hk_shot_mon,
            HK_REC => &mut c.hk_record,
            HK_REC_FULL => &mut c.hk_record_full,
            HK_METER_C => &mut c.hk_meter_compact,
            HK_METER_F => &mut c.hk_meter_full,
            HK_METER_O => &mut c.hk_meter_off,
            HK_LOG => &mut c.hk_log,
            HK_METER_KEYS => &mut c.hk_meter_keys,
            HK_LIMIT_T => &mut c.hk_limit_toggle,
            HK_LIMIT_UP => &mut c.hk_limit_up,
            HK_LIMIT_DOWN => &mut c.hk_limit_down,
            HK_REPLAY => &mut c.hk_replay,
            HK_FORCE => &mut c.hk_force,
            HK_EXPLORER => &mut c.hk_explorer,
            HK_FIND => &mut c.hk_find,
            HK_MACRO => &mut c.hk_macro,
            HK_SHOW => &mut c.hk_show,
            HK_SHADER => &mut c.hk_shader[0],
            HK_SHADER_MENU => &mut c.hk_shader[1],
            HK_HDR_MENU => &mut c.hk_hdr_menu,
            id if (HK_ACT..HK_ACT_END).contains(&id) => {
                let n = (id - HK_ACT) as u8;
                if !c.act_keys.iter().any(|e| e.0 == n) {
                    c.act_keys.push((n, Hotkey::default()));
                }
                &mut c.act_keys.iter_mut().find(|e| e.0 == n)?.1
            }
            id if id >= HK_RUN => &mut c.run_keys.get_mut((id - HK_RUN) as usize)?.key,
            id if id >= HK_SND => &mut c.snd_keys.get_mut((id - HK_SND) as usize)?.key,
            _ => return None,
        })
    }

    /// Onde fica o atalho `id`, para a pergunta de troca: (item, página). Na página Atalhos, o item é
    /// o programa.
    pub fn hk_place(&self, id: i32) -> (String, &'static str) {
        let run = (HK_RUN..HK_RUN + RUN_KEYS_MAX as i32).contains(&id);
        let prog = self.cfg.run_keys.get((id - HK_RUN).max(0) as usize).filter(|k| run && !k.path.is_empty());
        (prog.map_or_else(|| self.hk_name(id).to_string(), |k| crate::sys::procs::exe_name(&k.path)), hk_place_page(id))
    }

    /// Atalho da ação `n` do Prisma na página Atalhos: o próprio dela (o mesmo da página dona) ou,
    /// sem um, o desta página (`HK_ACT`). As combinações de som são as da página Som.
    pub fn action_key_id(&mut self, n: u8) -> i32 {
        let s = crate::sys::remap::SOUND;
        let own = if n >= s { HK_SND + (n - s) as i32 } else { action_hotkey(n) };
        if own != 0 && self.hk_slot(own).is_some() { own } else { HK_ACT + n as i32 }
    }

    /// Teclas do atalho `id` (sem criar a linha de um `HK_ACT` que ainda não existe).
    pub fn hotkey_of(&mut self, id: i32) -> Hotkey {
        if (HK_ACT..HK_ACT_END).contains(&id) {
            return self.cfg.act_keys.iter().find(|e| e.0 as i32 == id - HK_ACT).map_or(Hotkey::default(), |e| e.1);
        }
        self.hk_slot(id).map_or(Hotkey::default(), |h| *h)
    }

    /// Troca as teclas do atalho `id`; quem chama grava e registra de novo.
    pub fn set_hotkey(&mut self, id: i32, hk: Hotkey) {
        if let Some(s) = self.hk_slot(id) {
            *s = hk;
        }
    }

    /// Atalhos que o Windows recusou (outro programa já tem a combinação).
    /// Atalhos que valem agora (os de função desligada ficam guardados, mas fora do Windows).
    pub fn hk_live(&self) -> Vec<i32> {
        self.hotkey_list().into_iter().map(|e| e.0).collect()
    }

    pub fn hk_taken(&self) -> Vec<i32> {
        hk_to_retry(&self.hotkey_list(), &self.hk_errors).into_iter().map(|e| e.0).collect()
    }

    pub fn hk_name(&self, id: i32) -> &'static str {
        self.hotkey_list().into_iter().find(|e| e.0 == id).map_or("", |e| e.2)
    }

    /// Resposta Sim à troca: a combinação sai da outra função e fica nesta.
    pub fn hk_swap(&mut self, id: i32, hk: Hotkey, other: i32) {
        if let Some(s) = self.hk_slot(other) {
            *s = Hotkey::default();
        }
        if let Some(s) = self.hk_slot(id) {
            *s = hk;
        }
        self.cfg.save();
        self.register_hotkeys();
    }

    fn sync_hotkey_pause(&mut self) {
        let want = self.ui_capturing || self.remote_front;
        if self.hotkeys_paused == want {
            return;
        }
        self.hotkeys_paused = want;
        if want {
            self.unregister_all_hotkeys();
            self.hook_keys.clear();
            self.sync_hook_ex(false);
        } else {
            self.register_hotkeys_ex(true);
        }
    }

    /// Se o jogo da frente, aberto com o HDR do Prisma, tem HDR próprio: o gancho vê o que ele entrega e
    /// o perfil do jogo guarda. Gancho posto por um carregador de mods recebe os ajustes aqui.
    fn hdr_watch(&mut self) {
        let Some(g) = self.cfg.hdr_games.iter_mut().find(|g| g.mode == crate::sys::autohdr::PRISMA && g.exe.eq_ignore_ascii_case(&self.fg_exe)) else { return };
        let Some(live) = crate::sys::inject::HdrLive::connect(self.fg_pid) else { return };
        if let Some(n) = crate::sys::autohdr::watch(&live, g.native) {
            g.native = n;
            self.cfg.save();
            self.invalidate();
        }
        // Fica marcado depois que o jogo fecha, para a aba dizer por quê; sai na próxima abertura sem o problema.
        let other = live.other_format();
        if other != self.hdr_other_format.eq_ignore_ascii_case(&self.fg_exe) {
            self.hdr_other_format = if other { self.fg_exe.clone() } else { String::new() };
            self.invalidate();
        }
        crate::sys::autohdr::adopt(&self.cfg, &live, self.fg_pid, &self.fg_exe);
    }

    pub(crate) fn fg_info(&self) -> Option<(HWND, u32, String)> {
        self.fg_window().filter(|(_, _, exe)| !exe.is_empty())
    }

    /// Janela e PID em foco mesmo quando o Windows esconde o caminho do executável (processo protegido).
    fn fg_window(&self) -> Option<(HWND, u32, String)> {
        unsafe {
            let h = GetForegroundWindow();
            if h.is_invalid() {
                return None;
            }
            let mut pid = procs::window_pid(h);
            if pid == 0 {
                return None;
            }
            let mut exe = procs::image_path(pid).map(|p| procs::exe_name(&p)).unwrap_or_default();
            if exe.eq_ignore_ascii_case("ApplicationFrameHost.exe") {
                let real = procs::app_pid(h, pid);
                if real != pid {
                    pid = real;
                    exe = procs::image_path(pid).map(|p| procs::exe_name(&p)).unwrap_or_default();
                }
            }
            Some((h, pid, exe))
        }
    }

    fn on_hotkey(&mut self, id: i32) {
        // Também chega das ações dos controles e da bandeja, que não passam pelo registro dos atalhos.
        if !self.on(hk_page(id)) {
            return;
        }
        match id {
            HK_FULL => self.toggle_fullscreen(),
            HK_WIDGET => self.toggle_widget(),
            HK_OPT => self.optimize_prompt(true),
            HK_SHOT => self.take_shot(),
            HK_SHOT_FULL => self.take_full_shot(),
            HK_SHOT_WIN => self.take_window_shot(),
            HK_SHOT_MON => self.take_monitor_shot(),
            HK_METER_C => self.meter_view(crate::meter::VIEW_COMPACT),
            HK_METER_F => self.meter_view(crate::meter::VIEW_FULL),
            HK_METER_O => self.meter_view(crate::meter::VIEW_OFF),
            HK_LOG => self.meter_log(),
            HK_METER_KEYS => self.meter_controls(),
            HK_LIMIT_T => self.meter_limit(0),
            HK_LIMIT_UP => self.meter_limit(1),
            HK_LIMIT_DOWN => self.meter_limit(-1),
            HK_REC => self.toggle_record(true),
            HK_REC_FULL => self.toggle_record(false),
            HK_REPLAY => self.save_replay(),
            HK_FORCE => self.force_close(),
            HK_EXPLORER => self.explorer_key(),
            HK_FIND => self.toggle_find(),
            HK_MACRO => self.macro_toggle(None),
            HK_SHOW => self.toggle_main(),
            HK_SHADER => crate::pages::shaders::toggle_focused(self),
            HK_SHADER_MENU => crate::pages::shaders::menu_focused(self),
            HK_HDR_MENU => self.hdr_menu_key(),
            HK_VOL_UP => self.volume(audio::Change::Step(self.cfg.vol_step as i32)),
            HK_VOL_DOWN => self.volume(audio::Change::Step(-(self.cfg.vol_step as i32))),
            HK_MUTE => self.volume(audio::Change::ToggleMute),
            id if (HK_SND..HK_SND + SND_KEYS_MAX as i32).contains(&id) => self.sound_default((id - HK_SND) as usize),
            id if (HK_RUN..HK_RUN + RUN_KEYS_MAX as i32).contains(&id) => self.run_key((id - HK_RUN) as usize),
            id if (HK_ACT..HK_ACT_END).contains(&id) => {
                if let Some(t) = self.pad_action((id - HK_ACT) as u8, "") {
                    self.toast.info(&t);
                }
            }
            id if (crate::shell::win_shortcuts::HK_SHELL_BASE
                ..crate::shell::win_shortcuts::HK_SHELL_BASE + 100)
                .contains(&id) =>
            {
                if self.on(Page::Shell) {
                    self.on_shell_shortcut(id);
                }
            }
            _ => {}
        }
    }

    fn on_shell_shortcut(&mut self, id: i32) {
        use crate::bar::appbar::{enumerate_monitors, RectPx};
        use crate::bar::snap_vdesk::{
            DirectionalSnapEngine, SnapDirection, WindowSnapPlacement,
        };
        use crate::bar::state::{AutoHideMode, BarState};
        use crate::shell::theme::ShellThemeStore;
        use crate::shell::win_shortcuts::{
            activate_taskbar_slot_live, dispatch_shell_shortcut, open_clipboard_popup_live,
            open_emoji_popup_live, open_snap_picker_popup_live, open_task_view_popup_live,
            open_winx_popup_live, publish_capture_island_indicator, toggle_show_desktop_live,
            ShellShortcutAction,
        };
        let Some(action) = ShellShortcutAction::from_hook_id(id) else {
            return;
        };
        match action {
            ShellShortcutAction::CaptureScreenHdrOcrPin => self.take_shot(),
            ShellShortcutAction::ToggleHdrRecord => {
                self.toggle_record(false);
                publish_capture_island_indicator(
                    false,
                    self.is_recording(),
                    if self.is_recording() { "NVENC/AMF · HDR10" } else { "" },
                    0,
                );
            }
            ShellShortcutAction::SaveInstantReplay => {
                let had_replay = self.cfg.replay_on;
                self.save_replay();
                if had_replay {
                    publish_capture_island_indicator(true, true, "Replay salvo · NVENC/AMF", 0);
                }
            }
            ShellShortcutAction::TaskbarSlot(slot) => activate_taskbar_slot_live(slot),
            ShellShortcutAction::ShowDesktop => toggle_show_desktop_live(),
            ShellShortcutAction::OpenWinXMenu => open_winx_popup_live(),
            ShellShortcutAction::OpenClipboardHistory => open_clipboard_popup_live(),
            ShellShortcutAction::OpenEmojiPicker => open_emoji_popup_live(),
            ShellShortcutAction::OpenSnapLayouts => {
                let fg = unsafe { GetForegroundWindow() };
                open_snap_picker_popup_live(fg);
            }
            ShellShortcutAction::OpenTaskView => {
                open_task_view_popup_live(
                    self.shell_vdesk_ctrl.state.clone(),
                    self.shell_vdesk_ctrl.mode,
                );
            }
            ShellShortcutAction::VDeskPrev => {
                if self.shell_vdesk_ctrl.switch_relative(-1).is_some() {
                    let _ = self.shell_vdesk_ctrl.state.save();
                }
            }
            ShellShortcutAction::VDeskNext => {
                if self.shell_vdesk_ctrl.switch_relative(1).is_some() {
                    let _ = self.shell_vdesk_ctrl.state.save();
                }
            }
            ShellShortcutAction::VDeskNew => {
                if self.shell_vdesk_ctrl.create_desktop(None).is_some() {
                    let _ = self.shell_vdesk_ctrl.state.save();
                }
            }
            ShellShortcutAction::VDeskClose => {
                if self.shell_vdesk_ctrl.close_active_desktop().is_some() {
                    let _ = self.shell_vdesk_ctrl.state.save();
                }
            }
            ShellShortcutAction::VDeskJump(n) => {
                if self.shell_vdesk_ctrl.switch_to(n.saturating_sub(1) as usize).is_some() {
                    let _ = self.shell_vdesk_ctrl.state.save();
                }
            }
            ShellShortcutAction::SnapLeft
            | ShellShortcutAction::SnapRight
            | ShellShortcutAction::SnapUp
            | ShellShortcutAction::SnapDown => {
                let dir = match action {
                    ShellShortcutAction::SnapLeft => SnapDirection::Left,
                    ShellShortcutAction::SnapRight => SnapDirection::Right,
                    ShellShortcutAction::SnapUp => SnapDirection::Up,
                    _ => SnapDirection::Down,
                };
                let fg = unsafe { GetForegroundWindow() };
                if !fg.0.is_null() {
                    let mons = enumerate_monitors();
                    let mut rc = RECT::default();
                    if unsafe { GetWindowRect(fg, &mut rc).is_ok() } && !mons.is_empty() {
                        let cur = RectPx::from_win32(rc);
                        let cx = (cur.left + cur.right) / 2;
                        let cy = (cur.top + cur.bottom) / 2;
                        let mon_idx = mons
                            .iter()
                            .position(|m| m.monitor_rect.contains_point(cx, cy))
                            .unwrap_or(0);
                        if unsafe { IsZoomed(fg).as_bool() } {
                            self.shell_snap_engine.seed_if_untracked(
                                fg.0 as isize,
                                mon_idx,
                                WindowSnapPlacement::Maximized,
                                None,
                            );
                        }
                        let bar = BarState::load();
                        let bar_edge = if bar.auto_hide == AutoHideMode::Never {
                            Some((
                                bar.dock_edge,
                                mons[mon_idx].bar_thickness_px(ShellThemeStore::load().active.metrics),
                            ))
                        } else {
                            None
                        };
                        if let Some(dec) = self.shell_snap_engine.step(
                            fg.0 as isize,
                            mon_idx,
                            cur,
                            dir,
                            &mons,
                            bar_edge,
                            0,
                        ) {
                            let _ = DirectionalSnapEngine::execute_live(fg, dec);
                        }
                    }
                }
            }
            other => {
                let _ = dispatch_shell_shortcut(other);
            }
        }
    }

    /// Atualiza os atalhos e teclas especiais vigiados pela thread dedicada de gancho.
    pub fn sync_hook(&mut self) {
        self.sync_hook_ex(false);
    }

    fn sync_hook_ex(&mut self, rearm: bool) {
        #[cfg(debug_assertions)]
        if std::env::args().any(|a| a.starts_with("--test-"))
            && !std::env::args().any(|a| a.starts_with("--test-force-key=") || a == "--try-tm-hook")
        {
            crate::sys::hotkeys::sync(crate::sys::hotkeys::HookSpec::default(), false);
            return;
        }
        let active = !self.hotkeys_paused;
        // A versão de teste só pega o Ctrl+Shift+Esc quando o teste pede: o PC continua em uso.
        let tm = active
            && if cfg!(debug_assertions) {
                std::env::args().any(|a| a == "--try-tm-hook")
            } else {
                self.cfg.tm_hook && !self.replaces_tm
            };
        let paste = active && self.cfg.paste_key && self.on(Page::Copies);
        let del = active && self.cfg.del_key && self.on(Page::Copies);
        let mut keys = if active { self.hook_keys.clone() } else { Vec::new() };
        if active && self.on(Page::Shell) {
            let sc_cfg = crate::shell::win_shortcuts::WinShortcutsConfig::load();
            let adopt = crate::shell::adoption::ShellAdoptionState::load();
            let shell_keys = crate::shell::win_shortcuts::build_shell_hook_keys(&sc_cfg, adopt.level);
            if !shell_keys.is_empty() && sc_cfg.win_v_clipboard {
                crate::shell::win_shortcuts::ensure_clipboard_listener_started();
            }
            for sk in shell_keys {
                // Deduplicate by BOTH id AND (vk, mods) so user-bound hotkeys are never shadowed.
                if !keys
                    .iter()
                    .any(|k| k.id == sk.id || (k.vk == sk.vk && k.mods == sk.mods))
                {
                    keys.push(sk);
                }
            }
        }
        crate::sys::hotkeys::sync(
            crate::sys::hotkeys::HookSpec {
                hub: self.hub.0 as isize,
                wm_show: WM_SHOW,
                wm_paste: WM_PASTE_KEY,
                wm_del: WM_DEL_KEY,
                active,
                tm,
                paste,
                del,
                keys,
            },
            rearm,
        );
    }

    /// Substituir a cópia do Windows: só a configuração e o gancho do Prisma aberto, nada no Windows.
    pub fn set_paste_key(&mut self, on: bool) {
        self.cfg.paste_key = on;
        self.cfg.save();
        self.sync_hook();
    }

    /// Shift+Del do Prisma: como o Ctrl+V, só a configuração e o gancho, nada no Windows.
    pub fn set_del_key(&mut self, on: bool) {
        self.cfg.del_key = on;
        self.cfg.save();
        self.sync_hook();
    }

    fn force_close(&mut self) {
        let h = unsafe { GetForegroundWindow() };
        // No teste, só a janela descartável pode ser fechada.
        #[cfg(debug_assertions)]
        {
            let allowed = std::env::args().find_map(|a| a.strip_prefix("--test-force-key=").and_then(|p| p.parse::<u32>().ok()));
            if allowed != Some(procs::window_pid(h)) {
                return;
            }
        }
        match procs::force_close(h) {
            procs::Forced::Killed(name) => {
                self.log(&format!("fechou à força {name}"));
                self.toast.info(&format!("{name} fechado à força"));
            }
            procs::Forced::Denied(name) => {
                let hint = if self.elevated { "O Windows protegeu {}" } else { "Precisa do Prisma como administrador" };
                self.toast.info(&hint.replace("{}", &name));
            }
            _ => {}
        }
    }

    /// O atalho fecha a barra de tarefas: o primeiro toque só avisa, o segundo em 4 segundos reinicia.
    fn explorer_key(&mut self) {
        if self.explorer_armed.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(4)) {
            self.explorer_armed = None;
            self.restart_explorer();
        } else {
            self.explorer_armed = Some(Instant::now());
            let key = self.cfg.hk_explorer.label();
            self.toast.info(&format!("Aperte {key} de novo para reiniciar o Explorer"));
        }
    }

    pub fn restart_explorer(&mut self) {
        self.log("reiniciando o Explorer");
        self.toast.info("Reiniciando o Explorer…");
        let hub = self.hub.0 as isize;
        let _ = std::thread::Builder::new().name("explorer".into()).spawn(move || {
            let ok = procs::restart_explorer();
            unsafe {
                let _ = PostMessageW(Some(HWND(hub as *mut _)), WM_EXPLORER_DONE, WPARAM(ok as usize), LPARAM(0));
            }
        });
    }

    /// Pede uma ação de um botão pela fila, fora do desenho da tela.
    pub fn post_action(&self, id: i32) {
        unsafe {
            let _ = PostMessageW(Some(self.hub), WM_HOTKEY, WPARAM(id as usize), LPARAM(0));
        }
    }

    /// Pasta de DLLs do carregador de mods do jogo `i` da aba HDR (`inject::put_native`).
    pub fn pick_mods(&self, i: usize) {
        unsafe {
            let _ = PostMessageW(Some(self.hub), WM_PICK_MODS, WPARAM(i), LPARAM(0));
        }
    }

    pub fn pick_folder(&self) {
        unsafe {
            let _ = PostMessageW(Some(self.hub), WM_PICK, WPARAM(0), LPARAM(0));
        }
    }

    pub fn is_recording(&self) -> bool {
        self.rec_start.is_some()
    }

    fn capture_settings(&self, replay: bool) -> Settings {
        let fg = match self.rec_hwnd {
            h if h != 0 && !replay => HWND(h as *mut _),
            _ => unsafe { GetForegroundWindow() },
        };
        let mon = unsafe { MonitorFromWindow(fg, MONITOR_DEFAULTTOPRIMARY) };
        // O replay segue a escolha da tela Captura; a gravação, o botão usado.
        let window = !fg.is_invalid() && if replay { self.cfg.cap_target == 1 } else { self.rec_window };
        let target = if window { Target::Window(fg.0 as isize) } else { Target::Monitor(mon.0 as isize) };
        let (out_h, fps) = match self.cfg.cap_mode {
            1 => (2160, 60),
            2 => (1440, 60),
            3 => (1080, 60),
            _ => (0, native_fps(mon)),
        };
        Settings {
            target,
            out_h,
            fps,
            codec: match self.cfg.cap_codec {
                1 => Codec::Hevc,
                2 => Codec::H264,
                _ => Codec::Av1,
            },
            cursor: self.cfg.cap_cursor,
            sys_audio: self.cfg.cap_sys_audio,
            // Sem o som do sistema, a janela capturada grava só o som dela.
            audio_pid: if !self.cfg.cap_sys_audio && window { procs::window_pid(fg) } else { 0 },
            mic: self.cfg.cap_mic,
            hdr10: self.cfg.cap_hdr,
            replay_secs: if replay { self.cfg.replay_secs } else { 0 },
        }
    }

    fn start_engine(&mut self, replay: bool) {
        if self.engine.is_none() {
            let s = self.capture_settings(replay);
            self.engine = Some(engine::start(s));
        }
    }

    fn stop_engine(&mut self) {
        if let Some(e) = self.engine.take() {
            e.stop();
        }
    }

    /// Libera o motor se ele já encerrou ou não é motor de replay ativo; se o replay em modo jogo
    /// estiver ligado, sobe um motor de replay limpo via `replay_changed()`.
    fn release_engine_after_record(&mut self) {
        let keep_replay = self.cfg.replay_on
            && self.detector.mode == Mode::Game
            && self.engine.as_ref().is_some_and(|e| e.replay && e.status.running.load(Ordering::Relaxed));
        if !keep_replay {
            self.stop_engine();
            self.replay_changed();
        }
    }

    pub(crate) fn poll_capture_notice(&mut self) -> bool {
        let Some(notice) = capture::take_capture_notice() else {
            return false;
        };
        self.end_record_ui();
        self.release_engine_after_record();
        self.toast.info(&notice);
        true
    }

    fn end_record_ui(&mut self) {
        let was = self.rec_start.take().is_some();
        capture::set_paused(false);
        let _ = crate::pages::capture::rec_elapsed_secs(false, false);
        self.hud.hide();
        unsafe {
            let _ = KillTimer(Some(self.hub), TIMER_HUD);
        }
        if was {
            crate::pages::capture::invalidate_recent_captures();
            crate::link::options_changed("");
        }
    }

    /// Com gravação em andamento, qualquer um dos dois atalhos para.
    fn toggle_record(&mut self, window: bool) {
        self.toggle_record_of(window, None);
    }

    /// Como o atalho, mas gravando a janela `target` em vez da que está em primeiro plano.
    pub(crate) fn toggle_record_of(&mut self, window: bool, target: Option<HWND>) {
        if self.rec_start.is_some() {
            if let Some(e) = &self.engine {
                e.send(Cmd::StopRecord);
            }
            self.end_record_ui();
            self.release_engine_after_record();
            self.toast.info(&format!("Gravação salva em {}", self.rec_dir));
            return;
        }
        let _ = capture::take_capture_notice();
        self.rec_window = window;
        self.rec_hwnd = target.map_or(0, |h| h.0 as isize);
        self.start_engine(false);
        self.rec_dir = capture::game_dir(&self.cfg.cap_dir, true);
        let path = capture::new_path(&self.rec_dir, "mp4");
        if let Some(e) = &self.engine {
            e.send(Cmd::Record(path));
        }
        self.rec_start = Some(Instant::now());
        let _ = crate::pages::capture::rec_elapsed_secs(true, false);
        crate::link::options_changed("");
        self.hud_update();
        if self.rec_start.is_some() {
            unsafe {
                SetTimer(Some(self.hub), TIMER_HUD, 1000, None);
            }
        }
    }

    pub(crate) fn save_replay(&mut self) {
        if !self.cfg.replay_on {
            self.toast.info("O replay está desligado na tela Captura");
            return;
        }
        match &self.engine {
            Some(e) => {
                e.send(Cmd::SaveReplay(capture::new_path(&capture::game_dir(&self.cfg.cap_dir, true), "mp4")));
                self.toast.info(&format!("Últimos {} s salvos", self.cfg.replay_secs));
            }
            None => self.toast.info("O replay só grava em modo jogo"),
        }
    }

    fn hud_update(&mut self) {
        if self.poll_capture_notice() {
            return;
        }
        let Some(t) = self.rec_start else { return };
        let Some(e) = &self.engine else { return };
        let dead = !e.status.running.load(Ordering::Relaxed) && t.elapsed().as_secs() > 2;
        if e.status.failed.load(Ordering::Relaxed) || dead {
            self.end_record_ui();
            self.stop_engine();
            self.replay_changed();
            self.toast.info("A gravação parou por um erro");
            return;
        }
        let paused = capture::is_paused();
        let secs = crate::pages::capture::rec_elapsed_secs(true, paused).unwrap_or(0);
        let info = e.info.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let bytes = e.status.bytes.load(Ordering::Relaxed);
        self.hud.update(secs, paused, &info, bytes);
    }

    /// Começa ou para a gravação de macro: pelo atalho, o radial e a combinação no controle (macro
    /// nova no perfil em uso) ou pelo botão do editor (`into`: perfil e número da macro dele).
    /// Parando, guarda no perfil e avisa no alto da tela.
    pub fn macro_toggle(&mut self, into: Option<(String, usize)>) {
        use crate::sys::macros;
        if macros::recording() {
            let text = match macros::record_stop() {
                Ok(name) => crate::i18n::tr("Gravação parada e salva como {}").replace("{}", &name),
                Err(e) => crate::i18n::tr(e).into_owned(),
            };
            self.macro_hud.done(&text);
        } else {
            macros::record_start(into);
            unsafe {
                SetTimer(Some(self.hub), TIMER_MACRO, 200, None);
            }
            self.macro_tick();
        }
        self.invalidate();
    }

    /// Aviso da gravação de macro com o Prisma fora da frente; na frente, o editor mostra os passos.
    fn macro_tick(&mut self) {
        let Some(l) = crate::sys::macros::live() else {
            // Parou: o aviso de salva fica até o tempo dele.
            unsafe {
                let _ = KillTimer(Some(self.hub), TIMER_MACRO);
            }
            return;
        };
        if crate::sys::nav::front() {
            self.macro_hud.hide();
            return;
        }
        let last = l.pressed.map_or_else(|| crate::i18n::tr("aperte um botão ou uma tecla").into_owned(), |o| crate::pages::pad_profiles::out_label(o, l.pad));
        let style = l.pad.map_or_else(crate::ui::glyph::Style::current, |(f, vid)| crate::ui::glyph::Style::of(f, vid));
        let icon = match l.pressed {
            Some(crate::sys::remap::Out::Pad(b)) => Some((style, 1 << b)),
            _ => None,
        };
        self.macro_hud.recording(l.secs, &last, icon);
    }

    pub fn hud_stop(&mut self) {
        capture::set_paused(false);
        if self.rec_start.is_some() {
            self.toggle_record(true);
        }
    }

    /// Caminho do executável, lembrado por nome para não abrir o processo a cada quadro.
    pub fn path_of(&mut self, exe: &str, pid: u32) -> Option<String> {
        self.exe_paths.entry(exe.to_ascii_lowercase()).or_insert_with(|| procs::image_path(pid)).clone()
    }

    /// Caminho de um programa da lista, se ele estiver aberto ou já tiver sido visto.
    pub fn path_by_name(&mut self, exe: &str) -> String {
        let pid = self.snap.groups.iter().find(|g| g.exe.eq_ignore_ascii_case(exe)).and_then(|g| g.pids.first().copied());
        match pid {
            Some(pid) => self.path_of(exe, pid).unwrap_or_default(),
            None => self.exe_paths.get(&exe.to_ascii_lowercase()).cloned().flatten().unwrap_or_default(),
        }
    }

    fn load_disks(&mut self) {
        if self.disks.is_empty() {
            self.disk_load = None;
            self.got_disks(disks::list(), nets::list());
        }
    }

    fn got_disks(&mut self, list: Vec<disks::Disk>, net: Vec<nets::Net>) {
        self.disks = list;
        self.nets = net;
        if self.health.lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
            disks::spawn_health(&self.disks, self.health.clone());
        }
    }

    /// Como `load_disks`, sem prender a janela: um disco acordando não congela a página Discos e redes,
    /// que mostra o carregamento enquanto `disk_load` existe. Chamada de novo, pega o resultado.
    /// shortcut: num PC sem disco nenhum a lista fica vazia e cada refresh lê de novo (como antes, agora fora da janela).
    pub fn load_disks_bg(&mut self) {
        if !self.disks.is_empty() {
            return;
        }
        if self.disk_load.is_none() {
            let slot = Arc::new(Mutex::new(None));
            self.disk_load = Some(slot.clone());
            let window = self.main.as_ref().map_or(0, |m| m.hwnd.0 as isize);
            let _ = std::thread::Builder::new().name("discos".into()).spawn(move || {
                *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some((disks::list(), nets::list()));
                if window != 0 {
                    unsafe {
                        let _ = InvalidateRect(Some(HWND(window as *mut _)), None, false);
                    }
                }
            });
            return;
        }
        if let Some((list, net)) = take_ready(&mut self.disk_load) {
            self.got_disks(list, net);
        }
    }

    pub fn go(&mut self, page: Page) {
        self.page = page;
        self.refresh_page();
        self.invalidate();
    }

    /// Função `p` ligada (Configurações > Funções).
    pub fn on(&self, p: Page) -> bool {
        pages::is_on(&self.cfg, p)
    }

    fn perf_always(&self) -> bool {
        self.cfg.perf_always && self.on(Page::Performance)
    }

    /// Liga ou desliga uma função: desligada, some da barra lateral e para o que ela roda sozinha
    /// (atalhos, relógios, overlays e serviços do próprio Prisma).
    pub fn set_func(&mut self, page: Page, on: bool) {
        pages::set_on(&mut self.cfg, page, on);
        self.cfg.save();
        self.sync_func(page, on);
        self.register_hotkeys();
        self.apply_pads();
        self.refresh_page();
        self.invalidate();
    }

    /// Aplica os efeitos em memória de ligar ou desligar uma página sem regravar o `config.ini`.
    pub(crate) fn sync_func(&mut self, page: Page, on: bool) {
        match page {
            Page::Meter if !on => {
                self.meter.leave(&mut self.cfg);
                self.meter_timer();
            }
            Page::Widget => self.widget.set_visible(on && self.cfg.widget_on),
            Page::Search => self.search_sync(),
            Page::Capture if !on => {
                if self.rec_start.is_some() {
                    self.toggle_record(true);
                }
                self.stop_engine();
            }
            Page::Capture => self.replay_changed(),
            Page::Volume => {
                crate::sys::keepalive::set(if on { self.cfg.snd_keep } else { 0 });
                if !on {
                    crate::sys::surround::stop(true);
                    let _ = crate::sys::eq::apply(None);
                    self.eq_sync.invalidate();
                }
            }
            Page::Energy if on => {
                self.apply_power_choice();
            }
            Page::Energy => {
                power::restore_all_guards();
                self.detector.release_fallbacks();
                if self.cfg.power_auto && !self.cfg.plan_rest.is_empty() {
                    let plan = self.cfg.plan_rest.clone();
                    self.apply_plan(&plan);
                }
            }
            Page::Fullscreen if !on => {
                for p in self.full.restore_all() {
                    crate::shader_profile::upscale_off(std::path::Path::new(&p));
                }
                self.sync_fs_clip_timer();
            }
            Page::Controllers if !on => {
                self.set_keyboard(false, None);
                crate::sys::macros::stop_all();
            }
            Page::Hdr => {
                crate::link::set_hdr_on(on);
                if !on {
                    self.hdr_menu.hide();
                }
            }
            Page::Share if on => share_start(),
            Page::Share => {
                self.clear_file_notices();
                pages::share::shutdown();
            }
            // Desligada, nada sobe: o motor que já roda fica em pausa.
            Page::Backup => {
                crate::link::set_backup_on(on);
                if on {
                    crate::backup::start();
                }
                crate::backup::pause(!on);
            }
            Page::Shaders if !on => pages::shaders::restart(),
            Page::Reminders => {
                if on {
                    crate::reminders::start(self.hub);
                } else {
                    crate::reminders::stop();
                }
            }
            Page::Downloads => {
                if on {
                    let _ = crate::downloads::manager().start_bridge();
                } else {
                    crate::downloads::manager().stop_bridge();
                    crate::downloads::notify::hide_all();
                }
            }
            _ => {}
        }
        if page == Page::Controllers && !on {
            self.radial.update(&self.cfg);
        }
    }

    fn sync_capture_overlays(&self) {
        self.widget.sync_capture();
        self.toast.sync_capture();
        self.prompt.sync_capture();
        self.file_prompt.sync_capture();
        self.hud.sync_capture();
        self.macro_hud.sync_capture();
        self.meter.sync_capture();
        self.hdr_menu.sync_capture();
    }

    /// A cada segundo: avisa quem conectou a este PC e quem saiu. A primeira olhada só anota.
    fn room_watch(&mut self) {
        crate::pages::share::sync_files_session();
        self.poll_file_notices();
        // Avisos dos processos do compartilhamento (opções trocadas, atalhos): uma nota rápida na tela.
        let first = self.notices_since == 0;
        if first {
            self.notices_since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
        }
        // Um Mouse e teclado que caiu com o cursor escondido: o cursor volta.
        #[cfg(feature = "stream")]
        crate::stream::cursor::restore_orphan();
        let notes = crate::stream::take_notices(&mut self.notices_since);
        let launcher_on = crate::link::launcher_connected();
        if !first && !notes.is_empty() && !launcher_on {
            self.toast.info(&notes.join(" · "));
        }
        let now: Vec<(String, String)> = crate::stream::host::room().into_iter().map(|p| (p.key, p.name)).collect();
        if crate::capture::set_sharing(!now.is_empty()) {
            self.sync_capture_overlays();
        }
        let Some(before) = self.room_seen.replace(now.clone()) else { return };
        let title = crate::i18n::tr("Compartilhar tela").into_owned();
        let came = now.iter().filter(|n| !before.iter().any(|b| b.0 == n.0));
        let left = before.iter().filter(|b| !now.iter().any(|n| n.0 == b.0));
        let msgs: Vec<String> = came
            .map(|n| crate::i18n::tr("«{}» conectou a este PC").replace("{}", &n.1))
            .chain(left.map(|b| crate::i18n::tr("«{}» saiu").replace("{}", &b.1)))
            .collect();
        if msgs.is_empty() {
            return;
        }
        if !launcher_on {
            self.toast.info(&format!("{title}\n{}", msgs.join("\n")));
        }
        if self.page == Page::Share {
            self.invalidate();
        }
    }

    /// Letras em discos com nota abaixo de Bom.
    pub fn suspect_letters(&self) -> Vec<char> {
        let h = self.health.lock().unwrap_or_else(|e| e.into_inner());
        let bad = |n: u32| h.get(&n).is_some_and(|v| matches!(v.level, disks::Level::Warn | disks::Level::Risk));
        self.disks.iter().filter(|d| bad(d.number)).flat_map(|d| d.volumes.iter().map(|v| v.letter)).collect()
    }

    /// Roda em segundo plano e espera a saúde dos discos para não dar falso "tudo certo".
    pub fn start_audit(&mut self) {
        *self.audit.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let list: Vec<(u32, String, Vec<char>)> =
            self.disks.iter().map(|d| (d.number, d.name.clone(), d.volumes.iter().map(|v| v.letter).collect())).collect();
        let (slot, health) = (self.audit.clone(), self.health.clone());
        let _ = std::thread::Builder::new().name("auditoria".into()).spawn(move || {
            for _ in 0..120 {
                if health.lock().unwrap_or_else(|e| e.into_inner()).len() >= list.len() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            let h: Vec<(u32, disks::Health)> = health.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|(k, v)| (*k, v.clone())).collect();
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(audit::run(&list, &h));
        });
    }

    pub fn mark_tw_running(&mut self) {
        self.tw_was_running = true;
    }

    /// Detecta o término de uma rodada em segundo plano de Ajustes e recarrega diário + lista de apps
    /// sem depender de reabrir a página e sem sobrescrita tardia do fallback PowerShell.
    pub fn sync_tweaks_run(&mut self) -> bool {
        let running = self.tw_run.lock().unwrap_or_else(|e| e.into_inner()).running;
        if self.tw_was_running && !running {
            self.tw_was_running = false;
            self.tw_journal = tweaks::load_journal();
            let _ = self.tw_apps_slot.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(v) = tweaks::installed_apps_native() {
                self.tw_apps = v;
                self.tw_apps_loaded = true;
                self.tw_apps_loading = false;
            } else {
                self.tw_apps_loaded = false;
            }
            return true;
        }
        if running {
            self.tw_was_running = true;
        }
        false
    }

    pub fn tw_undo(&mut self, id: &str) {
        let rep = tweaks::undo(id, &mut self.tw_journal);
        if let Some(v) = tweaks::installed_apps_native() {
            self.tw_apps = v;
            self.tw_apps_loaded = true;
            self.tw_apps_loading = false;
        } else if !rep.apps.is_empty() {
            self.tw_apps_loaded = false;
        }
        {
            let mut run = self.tw_run.lock().unwrap_or_else(|e| e.into_inner());
            let what = if id.is_empty() { "Desfazendo tudo" } else { "Desfazendo" };
            run.lines.push(format!("▸ {}  {what}", crate::sys::tools::clock()));
            run.lines.extend(rep.lines.iter().cloned());
        }
        self.log(&format!("desfez ajustes {id}: {} restaurados, {} intocados", rep.restored, rep.skipped.len()));
        let msg = if !rep.apps.is_empty() {
            format!("{} valores restaurados. Apps voltam pela Loja.", rep.restored)
        } else if rep.skipped.is_empty() {
            format!("{} valores restaurados", rep.restored)
        } else {
            format!("{} restaurados, {} mudaram depois e ficaram como estão", rep.restored, rep.skipped.len())
        };
        self.toast.info(&crate::i18n::tr(&msg));
    }

    pub fn pick_tool_folder(&self, which: usize) {
        unsafe {
            let _ = PostMessageW(Some(self.hub), WM_PICK, WPARAM(which), LPARAM(0));
        }
    }

    /// Nome amigável gravado no executável; sem ele, o nome do arquivo.
    pub fn name_of(&mut self, exe: &str, pid: u32) -> String {
        let key = exe.to_ascii_lowercase();
        if let Some(n) = self.exe_names.get(&key) {
            return n.clone();
        }
        let n = self
            .path_of(exe, pid)
            .and_then(|p| fileinfo::description(&p))
            .unwrap_or_else(|| exe.trim_end_matches(".exe").trim_end_matches(".EXE").to_string());
        self.exe_names.insert(key, n.clone());
        n
    }

    /// Procura uma vez por dia, mesmo reabrindo. A pergunta espera a janela aberta:
    /// minimizado ou na bandeja, o programa nunca interrompe.
    fn update_tick(&mut self) {
        use crate::sys::update::{self, Phase};
        let s = self.upd.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        if self.upd_wait && !matches!(s.phase, Phase::Checking) {
            self.upd_wait = false;
            if !matches!(s.phase, Phase::Failed(_)) {
                self.cfg.upd_checked = now;
                self.cfg.upd_found = if s.phase == Phase::Available { s.version.clone() } else { String::new() };
                self.cfg.save();
            }
        }
        if self.upd_go && s.phase == Phase::Available {
            self.upd_go = false;
            self.page = Page::Adjust;
            self.update_now();
            return;
        }
        if !self.cfg.update_auto && !self.upd_go {
            return;
        }
        let failed = matches!(s.phase, Phase::Failed(_));
        let due = match self.upd_last {
            // Sem internet, tenta de novo em uma hora em vez de esperar o dia seguinte.
            Some(t) => t.elapsed().as_secs() > if failed { 3_600 } else { 86_400 },
            None => self.started.elapsed().as_secs() > 8 && (self.upd_go || update::is_newer(&self.cfg.upd_found, &update::current()) || now.saturating_sub(self.cfg.upd_checked) >= 86_400),
        };
        if due && matches!(s.phase, Phase::Idle | Phase::Latest | Phase::Failed(_)) {
            self.upd_last = Some(Instant::now());
            self.upd_wait = true;
            update::check(self.upd.clone());
        }
        let open = self.main.as_ref().is_some_and(|m| unsafe { !IsIconic(m.hwnd).as_bool() });
        if !open {
            self.upd_opened = false;
        } else if s.phase == Phase::Available && !self.upd_opened {
            self.upd_opened = true;
            self.upd_ask = true;
            self.invalidate();
        }
    }

    /// Cada ferramenta guarda o próprio passo a passo.
    pub fn tool_log(&mut self, i: usize) -> tools::Shared {
        self.tool_logs.entry(i).or_default().clone()
    }

    pub fn tool_busy(&self) -> bool {
        self.tool_logs.values().any(|t| t.lock().unwrap_or_else(|e| e.into_inner()).running)
    }

    pub fn update_now(&mut self) {
        let busy = self.tw_run.lock().unwrap_or_else(|e| e.into_inner()).running
            || self.tool_busy()
            || self.un_job.lock().unwrap_or_else(|e| e.into_inner()).running
            || self.rec_start.is_some();
        if busy {
            self.toast.info("Espere a tarefa em andamento terminar.");
        } else if self.installed && !self.elevated {
            // Em Arquivos de Programas só administrador troca o arquivo: a cópia nova continua daqui.
            if !crate::startup::relaunch_elevated("--update") {
                self.toast.info("A atualização precisa da permissão de administrador");
            }
        } else {
            crate::sys::update::install(self.upd.clone(), self.hub.0 as isize, WM_UPDATED);
        }
    }

    pub fn sort_boot(&mut self, by: u8) {
        self.boot_sort = by;
        self.boot_sel = None;
        match by {
            1 => self.boot_items.sort_by_key(|i| (!i.enabled, i.name.to_lowercase())),
            2 => self.boot_items.sort_by_key(|i| (i.enabled, i.name.to_lowercase())),
            _ => self.boot_items.sort_by_key(|i| i.name.to_lowercase()),
        }
    }

    pub fn sort_programs(&mut self, by: u8) {
        self.un_sort = by;
        match by {
            1 => self.programs.sort_by_key(|p| (std::cmp::Reverse(p.size), p.name.to_lowercase())),
            // A data vem como AAAAMMDD: comparar o texto já dá a ordem certa.
            2 => self.programs.sort_by_key(|p| (std::cmp::Reverse(p.date.clone()), p.name.to_lowercase())),
            _ => self.programs.sort_by_key(|p| p.name.to_lowercase()),
        }
    }

    pub fn select_boot(&mut self, i: usize) {
        self.boot_sel = Some(i);
        self.boot_sig = self.boot_items.get(i).map(|it| fileinfo::check(&it.path).label());
    }

    pub fn select_service(&mut self, name: String) {
        self.svc_info = services::details(&name);
        self.svc_sel = Some(name);
    }

    /// Instala com a escolha de administrador que já está em Configurações.
    pub fn install_now(&mut self) {
        let admin = self.cfg.always_admin;
        self.run_setup(crate::startup::Plan { install: true, admin, taskmgr: false, restart: admin });
    }

    /// Faz tudo numa cópia de administrador, para o Windows perguntar uma vez só.
    /// Se a pessoa recusar, nada muda e o programa continua aberto.
    pub fn run_setup(&mut self, plan: crate::startup::Plan) {
        let (args, hub) = (plan.args(), self.hub.0 as isize);
        // Teste sem a confirmação do Windows: guarda o que seria feito.
        #[cfg(debug_assertions)]
        if let Ok(path) = std::env::var("PRISMA_SETUP_OUT") {
            let _ = std::fs::write(path, &args);
            return;
        }
        self.setup_plan = Some(plan);
        let _ = std::thread::Builder::new().name("instalacao".into()).spawn(move || unsafe {
            use windows::Win32::System::Com::*;
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let code = crate::startup::run_elevated_wait(&args).map_or(0, |c| c as usize + 1);
            let _ = PostMessageW(Some(HWND(hub as *mut _)), WM_SETUP_DONE, WPARAM(code), LPARAM(0));
        });
    }

    fn setup_done(&mut self, code: usize) {
        use crate::startup::{self, SETUP_NO_INSTALL};
        let Some(plan) = self.setup_plan.take() else { return };
        match code {
            0 => return self.toast.info("Essas escolhas precisam da permissão de administrador"),
            1 => {}
            c if c as u32 - 1 == SETUP_NO_INSTALL => return self.toast.info("Não consegui instalar o Prisma."),
            // O resto foi feito: o Prisma pega o atalho ele mesmo.
            _ => {
                self.log("o Windows recusou a troca do Gerenciador de Tarefas; o Prisma passou a pegar o Ctrl+Shift+Esc");
                self.cfg.tm_hook = true;
                self.tm_refused = true;
            }
        }
        self.cfg.always_admin = plan.admin;
        self.cfg.save();
        self.sync_hook();
        self.tm_check = Some(Instant::now());
        self.log(&format!("escolhas aplicadas: instalar {}, administrador {}, gerenciador {}", plan.install, plan.admin, plan.taskmgr));
        // A cópia nova já foi aberta pela de administrador, ou abre agora sem a permissão.
        if plan.restart || (plan.install && startup::open_installed()) {
            unsafe { PostQuitMessage(0) };
        }
    }

    /// Sempre abrir como administrador. Na versão portátil, é só uma escolha para a próxima abertura.
    pub fn set_admin(&mut self, on: bool) {
        if !self.installed {
            self.cfg.always_admin = on;
            self.cfg.save();
        } else if !self.elevated {
            self.run_setup(crate::startup::Plan { admin: on, ..Default::default() });
        } else if crate::startup::sync_admin(on) {
            self.cfg.always_admin = on;
            self.cfg.save();
        }
    }

    /// Liga ou desliga Ctrl+Shift+Esc. Sem administrador, uma cópia elevada faz a troca.
    pub fn set_taskmgr(&mut self, on: bool) {
        if !on && self.cfg.tm_hook {
            self.cfg.tm_hook = false;
            self.cfg.save();
            self.sync_hook();
            self.log("parou de pegar o Ctrl+Shift+Esc");
            if !self.replaces_tm {
                return;
            }
        }
        if self.elevated {
            let done = crate::startup::set_replace_taskmgr(on);
            self.taskmgr_done(on, if done { 1 } else { 2 });
            return;
        }
        let hub = self.hub.0 as isize;
        let _ = std::thread::Builder::new().name("gerenciador".into()).spawn(move || {
            let code = match crate::startup::run_elevated_wait(&format!("--set-taskmgr={}", on as u8)) {
                None => 0,
                Some(0) => 1,
                Some(_) => 2,
            };
            unsafe {
                let _ = PostMessageW(Some(HWND(hub as *mut _)), WM_TM_DONE, WPARAM(code), LPARAM(on as isize));
            }
        });
    }

    /// 0: a pessoa recusou a permissão; 1: trocou; 2: o Windows recusou a gravação.
    fn taskmgr_done(&mut self, on: bool, code: usize) {
        match code {
            1 => {
                self.replaces_tm = crate::startup::replaces_taskmgr();
                self.log(if on { "passou a substituir o Gerenciador de Tarefas" } else { "devolveu o Gerenciador de Tarefas" });
                self.sync_hook();
            }
            2 if on => self.taskmgr_refused(),
            2 => self.log("o Windows recusou devolver o Gerenciador de Tarefas"),
            _ => {}
        }
    }

    /// Algumas versões do Windows protegem a chave do Gerenciador até de administrador. Aí o
    /// Prisma pega o Ctrl+Shift+Esc com o mesmo gancho do Fechar à força, enquanto estiver aberto.
    fn taskmgr_refused(&mut self) {
        self.log("o Windows recusou a troca do Gerenciador de Tarefas; o Prisma passou a pegar o Ctrl+Shift+Esc");
        self.cfg.tm_hook = true;
        self.cfg.save();
        self.sync_hook();
        self.tm_refused = true;
    }

    pub fn pick_exe(&self) {
        unsafe {
            let _ = PostMessageW(Some(self.hub), WM_PICK, WPARAM(1), LPARAM(0));
        }
    }

    /// Registro simples de tudo que o Prisma mudou no sistema, para consultar e desfazer.
    pub fn log(&self, line: &str) {
        crate::config::log(line);
    }

    fn take_shot(&mut self) {
        let mon = capture::cursor_monitor();
        match capture::grab(mon) {
            Ok(f) => capture::shot::open(f, mon, capture::game_dir(&self.cfg.cap_dir, false), self.cfg.shot_hdr, None),
            Err(_) => self.toast.info("Não consegui capturar a tela"),
        }
    }

    /// Abre o editor de foto com a área cliente da janela em foco já selecionada, sem a barra de título.
    fn take_window_shot(&mut self) {
        let fg = unsafe { GetForegroundWindow() };
        let Some(r) = (!fg.is_invalid()).then(|| capture::client_rect(fg).or_else(|| capture::frame_rect(fg))).flatten() else {
            return self.take_shot();
        };
        let mon = unsafe { MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST) };
        match capture::grab(mon) {
            Ok(f) => capture::shot::open(f, mon, capture::game_dir(&self.cfg.cap_dir, false), self.cfg.shot_hdr, Some(r)),
            Err(_) => self.toast.info("Não consegui capturar a tela"),
        }
    }

    /// Foto só da janela, salva direto na pasta de capturas, sem abrir o editor. Devolve o arquivo.
    pub(crate) fn save_window_shot(&mut self, h: HWND) -> Option<String> {
        let f = capture::grab_window(h).ok()?;
        let dir = capture::game_dir(&self.cfg.cap_dir, false);
        let ext = capture::load_ext_config();
        let path = capture::new_path(&dir, capture::image_format_ext(ext.image_format));
        let written = match capture::encode_image_format(&path, ext.image_format, f.w, f.h, &f.bgra) {
            Ok(p) => p,
            Err(_) => {
                self.toast.info("Não consegui salvar a foto");
                return None;
            }
        };
        if let (true, Some(half)) = (self.cfg.shot_hdr, &f.half) {
            let _ = capture::save_jxr(&capture::new_path(&dir, "jxr"), f.w, f.h, half);
        }
        crate::pages::capture::invalidate_recent_captures();
        let copied = ext.auto_copy_shots && capture::copy_to_clipboard(self.hub, f.w, f.h, &f.bgra);
        self.toast.info(if copied { "Foto salva e copiada" } else { "Foto salva" });
        Some(written)
    }

    /// Todos os monitores numa foto só, como a área de trabalho.
    pub(crate) fn take_full_shot(&mut self) {
        self.save_shot(capture::grab_all());
    }

    fn take_monitor_shot(&mut self) {
        self.save_shot(capture::grab(capture::cursor_monitor()));
    }

    /// Salva a foto na pasta de capturas (e o JPEG XR, se pedido) e copia se configurado.
    fn save_shot(&mut self, f: windows::core::Result<capture::Frame>) {
        let Ok(f) = f else {
            self.toast.info("Não consegui capturar a tela");
            return;
        };
        let dir = capture::game_dir(&self.cfg.cap_dir, false);
        let ext = capture::load_ext_config();
        let path = capture::new_path(&dir, capture::image_format_ext(ext.image_format));
        let mut ok = capture::encode_image_format(&path, ext.image_format, f.w, f.h, &f.bgra).is_ok();
        if let (true, Some(half)) = (self.cfg.shot_hdr, &f.half) {
            ok &= capture::save_jxr(&capture::new_path(&dir, "jxr"), f.w, f.h, half).is_ok();
        }
        if ok {
            crate::pages::capture::invalidate_recent_captures();
        }
        let msg = if ok {
            if ext.auto_copy_shots && capture::copy_to_clipboard(self.hub, f.w, f.h, &f.bgra) {
                "Foto salva e copiada"
            } else {
                "Foto salva"
            }
        } else {
            "Não consegui salvar a foto"
        };
        self.toast.info(msg);
    }

    fn volume(&mut self, ch: audio::Change) {
        let Some((h, pid, exe)) = self.fg_window() else { return };
        let label = if !exe.is_empty() {
            exe.trim_end_matches(".exe").to_string()
        } else {
            let t = procs::window_title(h);
            if t.is_empty() { "Programa".to_string() } else { t }
        };
        match audio::change_focused(pid, ch) {
            Some((vol, muted)) => {
                if self.cfg.vol_osd {
                    self.toast.volume(&label, vol, muted);
                }
                if self.detector.game_pid == pid && !exe.is_empty() {
                    self.cfg.profile_mut(&exe).volume = (vol * 100.0).round() as i32;
                    self.cfg.save();
                }
            }
            None => self.toast.info(&format!("{label} não tem som tocando")),
        }
    }

    /// Atalho da página Atalhos: abre o programa; como administrador, com o Prisma já elevado o Windows
    /// só pergunta se `run_key_uac`.
    fn run_key(&mut self, i: usize) {
        let Some(k) = self.cfg.run_keys.get(i).cloned() else { return };
        if k.path.is_empty() {
            return;
        }
        if !crate::sys::quick::launch_to_front_slot(Some(i), &k.path, k.admin, self.cfg.run_key_uac) {
            self.toast.info("O programa do atalho não abriu");
        }
    }

    /// Atalho de aparelho padrão: troca a saída e a entrada do Windows e avisa na tela.
    fn sound_default(&mut self, i: usize) {
        let Some(k) = self.cfg.snd_keys.get(i).cloned() else { return };
        let mut said = Vec::new();
        for (capture, id, label) in [(false, &k.output, "Saída"), (true, &k.input, "Entrada")] {
            if id.is_empty() {
                continue;
            }
            let name = audio::devices(capture).into_iter().find(|d| &d.id == id).map(|d| d.name);
            match name {
                Some(name) if audio::set_default(id) => said.push(format!("{}: {name}", crate::i18n::tr(label))),
                Some(_) => said.push(format!("{}: {}", crate::i18n::tr(label), crate::i18n::tr("não deu para trocar"))),
                None => said.push(format!("{}: {}", crate::i18n::tr(label), crate::i18n::tr("aparelho desligado"))),
            }
        }
        if !k.eq.is_empty() && !k.output.is_empty() {
            let g = crate::sys::eq::guid_of(&k.output);
            let r = crate::pages::equalizer::set_profile(self, &g, &k.eq);
            if let Err(e) = &r {
                self.log(&format!("equalizador: {e}"));
            }
            said.push(format!("{}: {}", crate::i18n::tr("Equalizador"), if r.is_ok() { k.eq.clone() } else { crate::i18n::tr("não deu para trocar").into_owned() }));
        }
        if !said.is_empty() {
            self.toast.info(&said.join(" · "));
        }
        if self.on(Page::Volume) {
            self.eq_tick();
        }
    }

    fn toggle_fullscreen(&mut self) {
        let Some((h, _, exe)) = self.fg_window() else { return };
        if let Some((on, warn)) = self.fs_toggle(h, &exe) {
            let msg = format!("{} · {} desfaz", if on { "Sem bordas" } else { "Janela restaurada" }, self.cfg.hk_fullscreen.label());
            self.toast.info(warn.unwrap_or(&msg));
        }
    }

    /// Liga ou desliga o Fullscreenizer na janela, com o filtro de upscale: (ligou, aviso do filtro).
    fn fs_toggle(&mut self, h: HWND, exe: &str) -> Option<(bool, Option<&'static str>)> {
        let r = self.full.toggle(h, self.cfg.fs_fit)?;
        let path = procs::image_path(procs::window_pid(h)).unwrap_or_default();
        let mut warn = None;
        match r {
            Some(a) => {
                if !exe.is_empty() {
                    self.note_fullscreen(h, exe);
                }
                warn = self.fs_upscale(&path, exe, a);
            }
            None if !path.is_empty() => crate::shader_profile::upscale_off(std::path::Path::new(&path)),
            None => {}
        }
        Some((r.is_some(), warn))
    }

    /// Jogo menor que o monitor com filtro escolhido: o perfil de shader do Fullscreenizer liga, e o motor de
    /// shaders (modo Por cima) desenha o filtro sobre a janela. Anti-cheat: nada, como nos shaders.
    fn fs_upscale(&self, path: &str, exe: &str, a: crate::sys::fullscreen::Applied) -> Option<&'static str> {
        use crate::shader_profile as sp;
        if !self.on(Page::Shaders) {
            return None;
        }
        let kind = self.cfg.fs_apps.iter().find(|p| p.exe.eq_ignore_ascii_case(exe)).map_or(0, |p| p.kind);
        let key = &self.cfg.fs_filters[kind];
        sp::upscale_preset(key, a.native, a.monitor)?;
        if path.is_empty() {
            return None;
        }
        if crate::meter::anti_cheat(path) {
            return Some("Jogo com anti-cheat: o shader não entra nele");
        }
        sp::upscale_on(std::path::Path::new(path), key, &sp::upscale_input(a.native, a.resizable)).err()
    }

    /// Quem usou o Fullscreenizer uma vez entra na lista de programas salvos.
    fn note_fullscreen(&mut self, h: HWND, exe: &str) {
        let path = procs::image_path(procs::window_pid(h)).unwrap_or_default();
        self.cfg.fs_note(exe, &path);
        self.cfg.save();
    }

    pub fn toggle_window(&mut self, h: HWND, exe: &str) {
        if let Some((_, Some(w))) = self.fs_toggle(h, exe) {
            self.toast.info(w);
        }
    }

    /// Programas com rota escolhida recebem ela assim que abrem.
    fn sound_tick(&mut self) {
        self.sound_volumes();
        if !self.cfg.snd_apps.iter().any(|a| !a.output.is_empty() || !a.input.is_empty()) {
            return;
        }
        if self.snd_seen.len() > 4096 {
            self.snd_seen.clear();
        }
        // O Windows só aceita depois que o processo abre o áudio: quem falhou tenta de novo.
        for g in &self.snap.groups {
            let Some(a) = self.cfg.snd_apps.iter().find(|a| a.exe.eq_ignore_ascii_case(&g.exe)) else { continue };
            for pid in &g.pids {
                if !self.snd_seen.contains(pid) && apply_route(*pid, a) {
                    self.snd_seen.insert(*pid);
                }
            }
        }
    }

    /// Aparelho de saída do jogo: o escolhido no Som, senão o padrão do Windows agora.
    pub fn eq_device(&self, exe: &str) -> String {
        let chosen = self.cfg.snd_apps.iter().find(|a| a.exe.eq_ignore_ascii_case(exe)).map(|a| a.output.clone()).unwrap_or_default();
        if chosen.is_empty() { audio::default_id(false).unwrap_or_default() } else { chosen }
    }

    /// Jogo aberto com perfil de EQ escolhido: o perfil vai para o aparelho dele; se a saída padrão
    /// ou a rota do jogo mudar com o jogo aberto, limpa o aparelho anterior e reaplica no novo.
    pub(crate) fn eq_tick(&mut self) {
        let game = self.snap.groups.iter().find_map(|g| self.cfg.eq_apps.iter().find(|(e, _)| e.eq_ignore_ascii_case(&g.exe)));
        let active = game.map(|(exe, prof)| {
            let chosen = self.cfg.snd_apps.iter().find(|a| a.exe.eq_ignore_ascii_case(exe)).map(|a| a.output.as_str()).unwrap_or("");
            (chosen, prof.as_str())
        });
        if let Err(e) = self.eq_sync.sync(active, audio::default_output_seq(), audio::default_output_watched(), || audio::default_id(false)) {
            self.log(&format!("equalizador: {e}"));
        }
    }

    /// Programa fixo que abre volta com o volume guardado. O Windows só mostra a sessão de
    /// som depois que o processo toca algo: cada processo novo é tentado algumas vezes.
    fn sound_volumes(&mut self) {
        let pinned: Vec<(String, f32)> = self.cfg.snd_apps.iter().filter(|a| a.pinned && a.volume >= 0).map(|a| (a.exe.clone(), a.volume as f32 / 100.0)).collect();
        if pinned.is_empty() {
            self.snd_vol_tries.clear();
            return;
        }
        let alive: std::collections::HashSet<u32> = self.snap.groups.iter().flat_map(|g| g.pids.iter().copied()).collect();
        self.snd_vol_tries.retain(|pid, _| alive.contains(pid));
        let mut want: Vec<(u32, f32)> = Vec::new();
        for g in &self.snap.groups {
            let Some((_, v)) = pinned.iter().find(|p| p.0.eq_ignore_ascii_case(&g.exe)) else { continue };
            for pid in &g.pids {
                let tries = self.snd_vol_tries.entry(*pid).or_insert(0);
                if *tries < 20 {
                    *tries += 1;
                    want.push((*pid, *v));
                }
            }
        }
        if want.is_empty() {
            return;
        }
        for s in audio::sessions() {
            if let Some((_, v)) = want.iter().find(|w| w.0 == s.pid) {
                s.set_volume(*v);
                // Feito: não tenta de novo neste processo.
                self.snd_vol_tries.insert(s.pid, u8::MAX);
            }
        }
    }

    /// Aplica agora a rota em tudo que está aberto desse programa.
    pub fn route_app(&mut self, exe: &str) {
        let Some(a) = self.cfg.snd_apps.iter().find(|a| a.exe.eq_ignore_ascii_case(exe)).cloned() else { return };
        for g in self.snap.groups.iter().filter(|g| g.exe.eq_ignore_ascii_case(exe)) {
            for pid in &g.pids {
                if apply_route(*pid, &a) {
                    self.snd_seen.insert(*pid);
                } else {
                    self.snd_seen.remove(pid);
                }
            }
        }
    }

    /// Quem chama está desenhando a janela principal: a janela nova abre logo depois.
    pub fn open_picker(&mut self, target: crate::pages::picker::Target) {
        self.pick_for = Some(target);
        self.pick_search.clear();
        unsafe {
            let _ = PostMessageW(Some(self.hub), WM_PICK_WIN, WPARAM(0), LPARAM(0));
        }
    }

    /// Janela da lista, presa à principal. Quem está aberto entra também, mesmo sem atalho no Iniciar.
    pub(crate) fn show_picker(&mut self) {
        if let Some(p) = &self.pick_win {
            unsafe {
                let _ = ShowWindow(p.hwnd, SW_RESTORE);
                let _ = SetForegroundWindow(p.hwnd);
                let _ = InvalidateRect(Some(p.hwnd), None, false);
            }
            return;
        }
        let owner = self.main.as_ref().map(|m| m.hwnd);
        let Some(hwnd) = owner else { return };
        let mut open: Vec<(String, String)> = self.windows.iter().map(|w| (w.exe.clone(), w.path.clone())).collect();
        let sessions: Vec<(String, u32)> = self.sessions.iter().map(|s| (s.exe.clone(), s.pid)).collect();
        for (exe, pid) in sessions {
            if let Some(path) = self.path_of(&exe, pid) {
                open.push((exe, path));
            }
        }
        *self.pick_list.lock().unwrap_or_else(|e| e.into_inner()) = None;
        unsafe {
            let inst = GetModuleHandleW(None).unwrap_or_default();
            let title = HSTRING::from(crate::i18n::tr("Adicionar programa").as_ref());
            let Ok(h) = CreateWindowExW(WINDOW_EX_STYLE(0), w!("PrismaPicker"), &title, WS_OVERLAPPEDWINDOW, CW_USEDEFAULT, CW_USEDEFAULT, 100, 100, Some(hwnd), None, Some(inst.into()), None) else { return };
            dark_caption(h);
            let dpi = GetDpiForWindow(h);
            let scale = dpi as f32 / 96.0;
            let mut r = RECT { left: 0, top: 0, right: (PICKER_SIZE.0 * scale) as i32, bottom: (PICKER_SIZE.1 * scale) as i32 };
            let _ = AdjustWindowRectExForDpi(&mut r, WS_OVERLAPPEDWINDOW, false, WINDOW_EX_STYLE(0), dpi);
            let (w, h_px) = (r.right - r.left, r.bottom - r.top);
            let mut main = RECT::default();
            let _ = GetWindowRect(hwnd, &mut main);
            let (x, y) = (main.left + (main.right - main.left - w) / 2, main.top + (main.bottom - main.top - h_px) / 2);
            let _ = SetWindowPos(h, None, x, y, w, h_px, SWP_NOZORDER);
            let mut c = RECT::default();
            let _ = GetClientRect(h, &mut c);
            let Ok((rt, base)) = WindowSurface::new(c.right as u32, c.bottom as u32, dpi as f32) else {
                let _ = DestroyWindow(h);
                return;
            };
            let mut ui = UiState::default();
            crate::ui::focus_on(&mut ui, crate::pages::picker::SEARCH);
            self.pick_win = Some(MainWin { hwnd: h, rt, canvas: Canvas::new(base), ui, scale, w: c.right as f32 / scale, h: c.bottom as f32 / scale });
            crate::sys::catalog::load(self.pick_list.clone(), open, h.0 as isize);
            let _ = ShowWindow(h, SW_SHOW);
            let _ = SetForegroundWindow(h);
        }
    }

    fn invalidate_picker(&self) {
        if let Some(p) = &self.pick_win {
            unsafe {
                let _ = InvalidateRect(Some(p.hwnd), None, false);
            }
        }
    }

    fn paint_picker(&mut self, hdc: HDC, rc: RECT) {
        let Some(mut m) = self.pick_win.take() else { return };
        if !m.rt.ready() {
            let _ = m.rt.resize((m.w * m.scale).round().max(1.0) as u32, (m.h * m.scale).round().max(1.0) as u32);
        }
        let (w, h) = (m.w, m.h);
        m.rt.begin();
        m.ui.view_h = h;
        m.ui.view_w = w;
        let mut ui = crate::ui::Ui::begin(&m.canvas, &mut m.ui);
        m.canvas.clear(BG);
        pages::picker::draw(&mut ui, self, rect(0.0, 0.0, w, h));
        ui.end();
        let lost = m.rt.end().is_err();
        if !lost {
            m.rt.present(hdc, rc);
        } else {
            let px = ((m.w * m.scale).round().max(1.0) as u32, (m.h * m.scale).round().max(1.0) as u32);
            if let Ok((rt, base)) = WindowSurface::new(px.0, px.1, 96.0 * m.scale) {
                m.ui.clear_icons();
                m.canvas = Canvas::new(base);
                m.rt = rt;
            }
        }
        let hwnd = m.hwnd;
        if self.pick_for.is_none() {
            drop(m);
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return;
        }
        let again = std::mem::take(&mut m.ui.needs_redraw);
        self.pick_win = Some(m);
        if again {
            self.invalidate_picker();
        }
    }

    /// Abre o editor. O plano é lido em segundo plano, porque são centenas de opções.
    pub fn open_plan(&mut self, id: &str) {
        let Some(guid) = power::parse_guid(id) else { return };
        self.pw_edit = Some(id.to_string());
        self.pw_search.clear();
        self.pw_battery = crate::sys::powerplan::has_battery();
        crate::sys::powerplan::load(self.pw_list.clone(), guid, self.main.as_ref().map_or(0, |m| m.hwnd.0 as isize));
    }

    pub fn close_plan(&mut self) {
        self.pw_edit = None;
        *self.pw_list.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.refresh_plans();
    }

    pub fn set_plan_value(&mut self, plan: &Plan, index: usize, dc: bool, value: u32) -> bool {
        use crate::sys::powerplan;
        let Some(s) = self.pw_list.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|l| l.get(index).cloned()) else { return false };
        powerplan::backup(&crate::config::data_dir().join("planos"), &plan.id);
        if !powerplan::write(&plan.guid, &s, dc, value, plan.id == self.active_plan) {
            let hint = if self.elevated { "O Windows não aceitou esse valor" } else { "Precisa do Prisma como administrador" };
            self.toast.info(hint);
            return false;
        }
        if let Some(item) = self.pw_list.lock().unwrap_or_else(|e| e.into_inner()).as_mut().and_then(|l| l.get_mut(index)) {
            if dc {
                item.dc = value;
            } else {
                item.ac = value;
            }
        }
        self.log(&format!("plano {}: {} = {value}{}", plan.name, s.name, if dc { " na bateria" } else { "" }));
        true
    }

    fn sync_fs_clip_timer(&self) {
        let want = self.full.has_cursor_clip();
        let have = FS_CLIP_TIMER.load(Ordering::Acquire);
        if want && !have {
            unsafe {
                SetTimer(Some(self.hub), TIMER_FS_CLIP, 80, None);
            }
            FS_CLIP_TIMER.store(true, Ordering::Release);
        } else if !want && have {
            unsafe {
                let _ = KillTimer(Some(self.hub), TIMER_FS_CLIP);
            }
            FS_CLIP_TIMER.store(false, Ordering::Release);
        }
    }

    pub fn pick_report_photo(&self) {
        unsafe {
            let _ = PostMessageW(Some(self.hub), WM_REPORT_PHOTO, WPARAM(0), LPARAM(0));
        }
    }

    pub fn prepare_report(&mut self) {
        let area_name = crate::pages::report::areas().get(self.report.area).copied().unwrap_or("Outra coisa");
        let area = crate::i18n::tr(area_name).into_owned();
        let pc = crate::report::machine(&self.snap, self.paint_window.1);
        // Desktop e Base são do Prisma; o resto foi nomeado pela pessoa.
        let mut names: Vec<String> = crate::sys::remap::profiles().into_iter().skip(2).map(|p| p.name).collect();
        let c = &self.cfg;
        names.extend(c.share_names.iter().chain(&c.eq_apps).chain(&c.eq_devs).map(|(_, n)| n.clone()));
        names.extend(c.snd_keys.iter().flat_map(|k| [k.output.clone(), k.input.clone()]));
        let log = crate::report::recent_log(&names);
        self.report.prepare(&area, &pc, &log);
    }

    pub fn copy_report_photo(&mut self) {
        if let Some(p) = &self.report.photo {
            let ok = capture::copy_to_clipboard(self.paint_window.0, p.w, p.h, &p.bgra);
            self.toast.info(if ok { "Foto copiada" } else { "Não consegui copiar" });
        }
    }

    pub fn copy_report_text(&mut self) {
        if let Some(r) = &self.report.ready {
            let ok = capture::copy_text(self.paint_window.0, &r.full);
            self.toast.info(if ok { "Relatório copiado" } else { "Não consegui copiar" });
        }
    }

    /// A foto não cabe no endereço: ela vai para a área de transferência, e o texto fica pronto na página.
    pub fn send_report(&mut self) {
        let Some(r) = &self.report.ready else { return };
        if r.short {
            capture::copy_text(self.paint_window.0, &r.full);
        } else if let Some(p) = &self.report.photo {
            capture::copy_to_clipboard(self.paint_window.0, p.w, p.h, &p.bgra);
        }
        if crate::report::open_url(&r.url) {
            self.report.view = crate::report::View::Sent;
        } else {
            self.toast.info("Não consegui abrir o navegador");
        }
    }

    pub fn send_report_direct(&mut self) {
        if let Some(p) = &self.report.photo {
            capture::copy_to_clipboard(self.paint_window.0, p.w, p.h, &p.bgra);
        }
        self.report.view = crate::report::View::Direct;
        crate::report::start_direct(&self.report, self.hub.0 as isize, WM_REPORT_DONE);
    }

    /// Exportar (true) ou importar o perfil de controle aberto no editor, pela janela de arquivo.
    pub fn pad_profile_file(&self, export: bool) {
        unsafe {
            let _ = PostMessageW(Some(self.hub), if export { WM_PAD_OUT } else { WM_PAD_IN }, WPARAM(0), LPARAM(0));
        }
    }

    pub fn eq_file(&self, export: bool) {
        unsafe {
            let _ = PostMessageW(Some(self.hub), if export { WM_EQ_OUT } else { WM_EQ_IN }, WPARAM(0), LPARAM(0));
        }
    }

    pub fn import_plan(&self) {
        unsafe {
            let _ = PostMessageW(Some(self.hub), WM_POW_IN, WPARAM(0), LPARAM(0));
        }
    }

    pub fn export_plan(&mut self, id: &str) {
        self.pw_sel = id.to_string();
        unsafe {
            let _ = PostMessageW(Some(self.hub), WM_POW_OUT, WPARAM(0), LPARAM(0));
        }
    }

    fn meter_view(&mut self, view: u8) {
        // O mesmo atalho de novo esconde o medidor.
        let view = if view != crate::meter::VIEW_OFF && self.meter.view == view { crate::meter::VIEW_OFF } else { view };
        self.set_meter_view(view);
    }

    /// Mostra o medidor nesta vista, sem o "de novo esconde" do atalho.
    pub(crate) fn set_meter_view(&mut self, view: u8) {
        if view != crate::meter::VIEW_OFF {
            self.meter_session();
        }
        // O jogo aberto entra na lista, para guardar o limite, o HDR e o perfil dele.
        if view != crate::meter::VIEW_OFF && !self.meter.session.exe.is_empty() {
            let (exe, pid) = (self.meter.session.exe.clone(), self.meter.session.pid);
            self.add_session_game(&exe, pid);
            if let Some(g) = self.cfg.meter_games.iter_mut().find(|g| g.exe.eq_ignore_ascii_case(&exe)) {
                g.view = if view == crate::meter::VIEW_FULL { 1 } else { 0 };
            }
            self.cfg.save();
        }
        self.meter.show(view);
        self.meter_timer();
        if view != crate::meter::VIEW_OFF {
            self.load_hdr();
            self.meter_paint();
            if view == crate::meter::VIEW_FULL && !self.cfg.meter_need_key {
                self.meter.set_controls(true);
                self.meter_paint();
            }
        }
    }

    /// Liga ou desliga o registro em arquivo do jogo aberto.
    pub fn meter_log(&mut self) {
        if self.meter.session.exe.is_empty() {
            self.toast.info("Abra um jogo para gravar o registro.");
            return;
        }
        if self.meter.toggle_log(&self.cfg, &self.snap) {
            if self.meter.view == crate::meter::VIEW_OFF {
                self.toast.info("Registro iniciado");
            }
        } else if self.meter.log.is_none() && self.meter.saved.is_none() {
            self.toast.info("Não consegui criar a pasta do registro");
        }
        self.show_saved_log();
    }

    fn show_saved_log(&mut self) {
        if self.meter.saved.take().is_some() {
            self.toast.info("Registro salvo em Documentos\\Prisma\\Logs");
        }
    }

    /// Abre ou fecha os controles dentro do medidor completo.
    fn meter_controls(&mut self) {
        if self.meter.interacting() {
            self.meter.set_controls(false);
            return;
        }
        self.meter_session();
        if !self.meter.session.exe.is_empty() {
            let (exe, pid) = (self.meter.session.exe.clone(), self.meter.session.pid);
            self.add_session_game(&exe, pid);
            self.cfg.save();
        }
        self.meter.show(crate::meter::VIEW_FULL);
        self.meter_timer();
        self.load_hdr();
        self.meter_paint();
        self.meter.set_controls(true);
        self.meter_paint();
    }

    pub fn meter_input(&mut self, input: crate::meter::Input) {
        let (exe, pid) = (self.meter.session.exe.clone(), self.meter.session.pid);
        let act = self.meter.input(input);
        if let Some((crate::meter::Row::Open, which)) = act {
            self.meter_open(which, pid);
        } else if let Some((row, option)) = act {
            if exe.is_empty() {
                self.toast.info("Abra um jogo para usar o limitador.");
            } else {
                self.add_session_game(&exe, pid);
                self.meter.act(&mut self.cfg, row, option);
            }
        }
        self.meter_paint();
    }

    /// Botões do completo. O shader: o motor do jogo abre o menu dele; sem motor, o mesmo caminho do atalho do
    /// menu (cria o perfil e abre já com o menu). O HDR: com o HDR do Prisma no jogo, o menu dele (o mesmo do
    /// atalho, que pega o jogo em foco: o medidor não tira o foco); sem ele, a página HDR, onde se liga.
    fn focus_meter_game(&mut self, pid: u32) {
        if pid != 0 && procs::window_pid(self.meter.back_hwnd()) != pid {
            if let Some(w) = procs::main_window(pid) {
                self.meter.set_back(w);
            }
        }
        self.meter.set_controls(false);
        if pid != 0 && procs::window_pid(unsafe { GetForegroundWindow() }) != pid {
            if let Some(w) = procs::main_window(pid) {
                unsafe {
                    crate::paste::to_front(w);
                }
            }
        }
    }

    fn meter_open(&mut self, which: usize, pid: u32) {
        if which == crate::meter::OPEN_SHADER {
            if !self.on(Page::Shaders) {
                return;
            }
            self.focus_meter_game(pid);
            if !crate::shader::cost::ask_menu(pid) {
                crate::pages::shaders::menu_focused(self);
            }
        } else if !self.on(Page::Hdr) {
            return;
        } else if self.hdr_menu.is_open() || crate::sys::inject::HdrLive::connect(pid).is_some() {
            self.focus_meter_game(pid);
            self.hdr_menu_key();
        } else {
            self.meter.set_controls(false);
            self.show_main();
            self.go(Page::Hdr);
        }
    }

    /// Atalhos do limitador: valem para o jogo aberto, mesmo fora da lista.
    fn meter_limit(&mut self, change: i32) {
        let (exe, pid) = (self.meter.session.exe.clone(), self.meter.session.pid);
        if exe.is_empty() {
            self.toast.info("Abra um jogo para usar o limitador.");
            return;
        }
        self.add_session_game(&exe, pid);
        let text = self.meter.change_limit(&mut self.cfg, change);
        if self.meter.view == crate::meter::VIEW_OFF {
            self.toast.info(&text);
        }
    }

    fn meter_timer(&self) {
        unsafe {
            if self.meter.view != crate::meter::VIEW_OFF {
                SetTimer(Some(self.hub), TIMER_METER, 250, None);
            } else {
                let _ = KillTimer(Some(self.hub), TIMER_METER);
            }
        }
    }

    /// O jogo do medidor: o da sessão enquanto ele estiver aberto, um da lista em foco, ou o que
    /// o modo jogo do Energia achou (para o HDR em todos e o registro automático).
    fn meter_game(&self) -> Option<(String, u32, String)> {
        let s = &self.meter.session;
        if s.pid != 0 {
            if let Some(path) = procs::image_path(s.pid) {
                return Some((s.exe.clone(), s.pid, path));
            }
        }
        if let Some(path) = procs::image_path(self.fg_pid) {
            let exe = procs::exe_name(&path);
            if !crate::sys::power::is_helper(&exe) && self.cfg.meter_games.iter().any(|g| g.exe.eq_ignore_ascii_case(&exe)) {
                return Some((exe, self.fg_pid, path));
            }
        }
        (self.detector.mode == Mode::Game && !self.detector.game_exe.is_empty()).then(|| {
            let pid = self.detector.game_pid;
            (self.detector.game_exe.clone(), pid, procs::image_path(pid).unwrap_or_default())
        })
    }

    /// O programa em foco quando o atalho do medidor foi apertado, se ele puder ser um jogo.
    fn focused_game(&self) -> Option<(String, u32, String)> {
        let fg = unsafe { GetForegroundWindow() };
        let pid = procs::window_pid(fg);
        if pid == 0 || pid == std::process::id() || fg == unsafe { GetShellWindow() } {
            return None;
        }
        let path = procs::image_path(pid)?;
        let exe = procs::exe_name(&path);
        (!crate::sys::power::is_helper(&exe)).then_some((exe, pid, path))
    }

    /// Sem jogo na sessão, o atalho usa o programa em foco.
    fn meter_session(&mut self) {
        if self.meter.session.exe.is_empty() {
            if let Some((exe, pid, path)) = self.focused_game() {
                self.meter.start(&mut self.cfg, exe, pid, path, &self.snap);
            }
        }
    }

    fn meter_tick(&mut self) {
        let game = self.meter_game();
        #[cfg(debug_assertions)]
        let game = (|| {
            let pid: u32 = std::env::var("PRISMA_METER_GAME").ok()?.parse().ok()?;
            let path = procs::image_path(pid)?;
            Some((procs::exe_name(&path), pid, path))
        })()
        .or(game);
        let was = self.meter.view;
        #[cfg(debug_assertions)]
        let pid = std::env::var("PRISMA_METER_PID").ok().and_then(|v| v.parse().ok()).unwrap_or(self.fg_pid);
        #[cfg(not(debug_assertions))]
        let pid = self.fg_pid;
        let entered = game.clone().filter(|g| g.0 != self.meter.session.exe);
        self.meter.tick(&mut self.cfg, game, pid, &self.snap);
        // Jogo novo na tela: se ele saiu de um posto à mão na aba Jogos com outro exe, a lista passa a ele.
        if let Some((_, gpid, path)) = entered {
            let parent = procs::parent_map().get(&gpid).and_then(|p| procs::image_path(*p));
            if let Some(name) = crate::games::seen_exe(&mut self.cfg.games, &path, parent.as_deref()) {
                self.cfg.save();
                self.toast.info(&crate::i18n::tr("{} agora usa {} na aba Jogos.").replacen("{}", &name, 1).replacen("{}", &procs::exe_name(&path), 1));
            }
        }
        // Teste: `PRISMA_TEST_METER=1` (compacto) ou `2` (completo) abre o medidor uma vez, sem atalho.
        #[cfg(debug_assertions)]
        if let Some(v) = std::env::var("PRISMA_TEST_METER").ok().and_then(|v| v.parse::<u8>().ok()) {
            if self.meter.view == crate::meter::VIEW_OFF && self.started.elapsed().as_secs() >= 2 && !self.test_meter_shown {
                self.test_meter_shown = true;
                self.meter.show(v);
            }
        }
        self.show_saved_log();
        if was != self.meter.view {
            self.meter_timer();
            // Aberto sozinho com o jogo, como pelo atalho.
            if was == crate::meter::VIEW_OFF {
                self.load_hdr();
            }
        }
    }

    fn meter_paint(&mut self) {
        let info = self.hdr.lock().unwrap_or_else(|e| e.into_inner()).info.clone();
        let light = info.as_ref().and_then(|i| i.screens.first()).and_then(|s| s.windows.map(|l| (s.mode == 2, l)));
        self.meter.paint(&self.cfg, &self.snap, light);
    }

    /// Taxa da tela do jogo, para o teto do limitador.
    pub fn refresh_hz(&self) -> f32 {
        native_fps(capture::cursor_monitor()) as f32
    }

    /// A linha de um jogo visto pela primeira vez no Medidor.
    pub fn new_meter_game(&self, exe: &str, path: &str) -> crate::config::MeterGame {
        crate::config::MeterGame { limit_fps: crate::meter::first_limit(self.refresh_hz()), ..Self::meter_row(exe, path) }
    }

    /// A mesma linha sem o teto (`limit_fps` 0), que pede a taxa da tela: para mostrar a cada quadro.
    pub fn meter_row(exe: &str, path: &str) -> crate::config::MeterGame {
        crate::config::MeterGame { exe: exe.to_string(), path: path.to_string(), limit_real: true, inject: true, last: crate::config::today(), ..Default::default() }
    }

    /// Entra o jogo do foco ou da sessão do Medidor, sem programa de apoio (vigia de travamento, lançador).
    fn add_session_game(&mut self, exe: &str, pid: u32) {
        if !crate::sys::power::is_helper(exe) {
            self.add_meter_game(exe, &procs::image_path(pid).unwrap_or_default());
        }
    }

    pub fn add_meter_game(&mut self, exe: &str, path: &str) {
        if !self.cfg.meter_games.iter().any(|g| g.exe.eq_ignore_ascii_case(exe)) {
            let g = self.new_meter_game(exe, path);
            self.cfg.meter_games.push(g);
            self.apply_pads();
        }
    }

    pub fn load_hdr(&self) {
        crate::sys::hdr::load(self.hdr.clone(), self.main.as_ref().map_or(0, |m| m.hwnd.0 as isize));
    }

    /// Liga ou desliga a pesquisa de arquivos. Desligar tira o índice da memória e do disco.
    pub fn set_search(&mut self, on: bool) {
        self.cfg.search_on = on;
        self.cfg.save();
        if !on {
            crate::sys::index::turn_off();
        }
        self.search_sync();
        self.register_hotkeys();
        self.invalidate();
    }

    /// A pesquisa roda: ligada na página dela e a função Pesquisar ligada.
    fn search_live(&self) -> bool {
        self.cfg.search_on && self.on(Page::Search)
    }

    /// Índice e janelinha conforme `search_live`. A função desligada só tira o índice da memória: o salvo fica.
    pub(crate) fn search_sync(&mut self) {
        if self.search_live() {
            self.load_disks();
            self.find_drives = mft::drives();
            self.sync_index();
        } else {
            crate::sys::index::set(false, Vec::new());
            self.find.clear();
            self.pop.clear();
            self.close_find();
        }
    }

    /// Discos marcados na pesquisa. Sem escolha, todos menos os com problema de saúde.
    pub fn search_letters(&self) -> Vec<char> {
        match self.cfg.search_drives.as_str() {
            "" => {
                let bad = self.suspect_letters();
                mft::drives().into_iter().filter(|l| !bad.contains(l)).collect()
            }
            s => s.chars().filter(|c| c.is_ascii_uppercase()).collect(),
        }
    }

    /// Passa ao índice o que ler. Na escolha automática, espera a saúde dos discos: um disco
    /// com problema não pode ser lido inteiro antes de se saber disso.
    fn sync_index(&mut self) {
        if !self.search_live() {
            return;
        }
        if self.cfg.search_drives.is_empty() && self.health.lock().unwrap_or_else(|e| e.into_inner()).len() < self.disks.len() {
            return;
        }
        crate::sys::index::set(true, self.search_letters());
    }

    fn toggle_find(&mut self) {
        if self.find_win.is_some() {
            self.close_find();
        } else {
            self.show_find();
        }
    }

    /// Janelinha de pesquisa no monitor do mouse, um pouco acima do meio.
    fn show_find(&mut self) {
        use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
        use crate::pages::search::{pop_height, POP_SEARCH, POP_W};
        if !self.search_live() {
            return;
        }
        self.pop.clear();
        self.find_close = false;
        unsafe {
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(mon, &mut mi);
            let (mut dx, mut dy) = (96u32, 96u32);
            let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            let scale = dx as f32 / 96.0;
            let wa = mi.rcWork;
            let w = ((POP_W * scale) as i32).min(wa.right - wa.left - 32);
            let h = (pop_height(self) * scale).round() as i32;
            let x = wa.left + (wa.right - wa.left - w) / 2;
            let y = wa.top + (wa.bottom - wa.top) / 5;
            let inst = GetModuleHandleW(None).unwrap_or_default();
            let Ok(hw) = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST, w!("PrismaFind"), w!("Prisma"), WS_POPUP, x, y, w, h, None, None, Some(inst.into()), None) else { return };
            let round: u32 = 2;
            let _ = DwmSetWindowAttribute(hw, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as _, 4);
            let border: u32 = 0x0048403b;
            let _ = DwmSetWindowAttribute(hw, DWMWA_BORDER_COLOR, &border as *const _ as _, 4);
            dark_caption(hw);
            let mut c = RECT::default();
            let _ = GetClientRect(hw, &mut c);
            let dpi = GetDpiForWindow(hw);
            let Ok((rt, base)) = WindowSurface::new(c.right as u32, c.bottom as u32, dpi as f32) else {
                let _ = DestroyWindow(hw);
                return;
            };
            let s = dpi as f32 / 96.0;
            let mut ui = UiState::default();
            crate::ui::focus_on(&mut ui, POP_SEARCH);
            self.find_win = Some(MainWin { hwnd: hw, rt, canvas: Canvas::new(base), ui, scale: s, w: c.right as f32 / s, h: c.bottom as f32 / s });
            let _ = ShowWindow(hw, SW_SHOW);
            let _ = SetForegroundWindow(hw);
        }
    }

    /// Fecha a janelinha. No meio do desenho dela, fecha logo depois.
    pub fn close_find(&mut self) {
        self.find_close = true;
        if let Some(f) = self.find_win.take() {
            self.find_close = false;
            let h = f.hwnd;
            drop(f);
            unsafe {
                let _ = DestroyWindow(h);
            }
        }
    }

    /// Ajusta a altura da janelinha ao que ela mostra. O alvo de desenho muda junto, porque
    /// o aviso de tamanho chega enquanto o app está ocupado aqui.
    fn fit_find(&mut self) {
        self.pop.take();
        let want = crate::pages::search::pop_height(self);
        let Some(f) = &mut self.find_win else { return };
        unsafe {
            let px = (want * f.scale).round() as i32;
            if px != (f.h * f.scale).round() as i32 {
                let mut r = RECT::default();
                let _ = GetWindowRect(f.hwnd, &mut r);
                let _ = SetWindowPos(f.hwnd, None, 0, 0, r.right - r.left, px, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
                let mut c = RECT::default();
                let _ = GetClientRect(f.hwnd, &mut c);
                let _ = f.rt.resize(c.right as u32, c.bottom as u32);
                f.w = c.right as f32 / f.scale;
                f.h = c.bottom as f32 / f.scale;
            }
            let _ = InvalidateRect(Some(f.hwnd), None, false);
        }
    }

    fn paint_find(&mut self, hdc: HDC, rc: RECT) {
        let Some(mut m) = self.find_win.take() else { return };
        if !m.rt.ready() {
            let _ = m.rt.resize((m.w * m.scale).round().max(1.0) as u32, (m.h * m.scale).round().max(1.0) as u32);
        }
        let (w, h) = (m.w, m.h);
        m.rt.begin();
        m.ui.view_h = h;
        m.ui.view_w = w;
        let mut ui = crate::ui::Ui::begin(&m.canvas, &mut m.ui);
        m.canvas.clear(BG);
        pages::search::draw_popup(&mut ui, self, rect(0.0, 0.0, w, h));
        ui.end();
        let lost = m.rt.end().is_err();
        if !lost {
            m.rt.present(hdc, rc);
        } else {
            let px = ((m.w * m.scale).round().max(1.0) as u32, (m.h * m.scale).round().max(1.0) as u32);
            if let Ok((rt, base)) = WindowSurface::new(px.0, px.1, 96.0 * m.scale) {
                m.ui.clear_icons();
                m.canvas = Canvas::new(base);
                m.rt = rt;
            }
        }
        let hwnd = m.hwnd;
        if std::mem::take(&mut self.find_close) {
            drop(m);
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return;
        }
        let want = (pages::search::pop_height(self) * m.scale).round() as i32;
        let again = std::mem::take(&mut m.ui.needs_redraw);
        let resize = want != (m.h * m.scale).round() as i32;
        self.find_win = Some(m);
        unsafe {
            if resize {
                let _ = PostMessageW(Some(self.hub), WM_FIND_DONE, WPARAM(1), LPARAM(0));
            } else if again {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
        }
    }

    /// Teste: desenha a página (ou a janelinha) fora da tela e grava em PNG, sem precisar do monitor.
    /// `--test-shot=saida.png`, `--test-query=texto`, `--test-delay=segundos`, `--test-popup`.
    #[cfg(debug_assertions)]
    fn test_shot_tick(&mut self) {
        let args: Vec<String> = std::env::args().collect();
        let arg = |p: &str| args.iter().find_map(|a| a.strip_prefix(p).map(str::to_string));
        let Some(out) = arg("--test-shot=") else { return };
        let delay: u64 = arg("--test-delay=").and_then(|v| v.parse().ok()).unwrap_or(5);
        let popup = args.iter().any(|a| a == "--test-popup");
        if args.iter().any(|a| a == "--test-opts") {
            self.find_opts = true;
        }
        let el = self.started.elapsed().as_secs();
        // Sem janela o `refresh_page` não liga as leituras do Desempenho: liga já, para encherem até a foto.
        if arg("--test-page=").is_some_and(|p| p.starts_with("perf")) {
            monitor::PERF.store(true, Ordering::Relaxed);
        }
        if arg("--test-page=").as_deref() == Some("hdr") && self.hdr.lock().unwrap_or_else(|e| e.into_inner()).info.is_none() {
            self.load_hdr();
        }
        if el + 2 >= delay {
            if let Some(q) = arg("--test-query=") {
                if self.find.q.is_empty() {
                    self.find.q = q.clone();
                    self.pop.q = q;
                }
            }
        }
        if el >= delay {
            // O idioma vem antes da página: o teclado e o radial montam as dicas ao abrir.
            if args.iter().any(|a| a == "--test-en") {
                crate::i18n::set_english(true);
            }
            #[cfg(debug_assertions)]
            if let Some(k) = arg("--test-pad=") {
                crate::sys::pads::fake(&k);
            }
            // `--test-lang=N`: um idioma pelo número (2 espanhol, 3 russo, 4 chinês).
            if let Some(n) = arg("--test-lang=").and_then(|v| v.parse().ok()) {
                crate::i18n::set_lang(n);
            }
            if arg("--test-page=").is_some() {
                self.welcome = None;
            }
            if arg("--test-side=").as_deref() == Some("full") {
                self.cfg.side_compact = false;
            }
            // `--test-page=share`: a página Compartilhar tela por cima das Novidades; `--test-en`: inglês.
            match arg("--test-page=").as_deref() {
                Some("share") => self.page = Page::Share,
                #[cfg(debug_assertions)]
                Some(p @ ("share-file-prompt" | "share-file-prompt-long")) => {
                    self.page = Page::Share;
                    crate::pages::share::open_files_tab();
                    let long = p == "share-file-prompt-long";
                    let title = file_notice_title(false, if long { 2 } else { 0 });
                    let body = if long {
                        format_shared_notice(
                            "COMPUTADOR-ESCRITORIO-PRINCIPAL",
                            "pacote-de-atualizacao-completa-com-nome-comprido-v2.5.2-final.zip",
                            false,
                        )
                    } else {
                        format_shared_notice("DESKTOP-SALA", "instalador-v2.5.exe", false)
                    };
                    self.file_prompt.preview_raw(title, vec![body], &[("Sim", true), ("Não", false)], (0.0, 24.0));
                }
                Some("games") => self.page = Page::Games,
                Some("games-open") => {
                    self.page = Page::Games;
                    crate::pages::games::open_first(self);
                }
                Some("controllers") => self.page = Page::Controllers,
                Some("controllers-edit") => {
                    self.page = Page::Controllers;
                    self.pads.open_editor();
                }
                Some(p @ ("controllers-action" | "controllers-run" | "controllers-wizard" | "controllers-keyboard" | "controllers-macro" | "controllers-keys" | "controllers-text" | "controllers-settings" | "controllers-radial" | "controllers-color" | "controllers-battery" | "controllers-blink" | "controllers-stick" | "controllers-trigger" | "controllers-link" | "controllers-opens" | "controllers-gyro" | "controllers-naming" | "controllers-shared")) => {
                    self.page = Page::Controllers;
                    self.pads.open_editor();
                    crate::pages::pad_profiles::test_target(self, &p[12..]);
                }
                #[cfg(debug_assertions)]
                Some("glyphs") => {
                    self.page = Page::Controllers;
                    crate::ui::glyph::SHEET.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                Some("keyboard") => {
                    crate::sys::osk::show_for_test(1);
                    self.keyboard_refresh();
                }
                Some("radial") => {
                    self.apply_pads();
                    // `--test-radial=lugar,opção`: outro lugar escolhido, e a opção do direcional.
                    let pick = arg("--test-radial=").unwrap_or_default();
                    let mut it = pick.split(',').map(|v| v.parse::<usize>().ok());
                    crate::sys::radial::show_for_test(it.next().flatten().unwrap_or(1), it.next().flatten());
                    self.radial.update(&self.cfg);
                }
                #[cfg(debug_assertions)]
                Some(p) if p == "meter" || p.starts_with("meter-") => {
                    self.page = Page::Meter;
                    crate::pages::meter::test_fill(self, p);
                }
                #[cfg(not(debug_assertions))]
                Some("meter") => self.page = Page::Meter,
                Some("shaders") => self.page = Page::Shaders,
                Some("sound") => self.page = Page::Volume,
                #[cfg(debug_assertions)]
                Some("sound-eq") => {
                    self.page = Page::Volume;
                    self.eq.tab = 1;
                }
                #[cfg(debug_assertions)]
                Some("sound-surround") => {
                    self.page = Page::Volume;
                    self.eq.tab = 4;
                }
                Some("guide") => self.page = Page::Guide,
                Some("home") => self.page = Page::Home,
                Some("palette") => {
                    self.page = Page::Home;
                    self.palette.open();
                }
                Some("monitor") => self.page = Page::Monitor,
                Some(p @ ("perf" | "perf-cpu" | "perf-ram" | "perf-vram")) => {
                    self.page = Page::Performance;
                    self.perf_tab = ["perf", "perf-cpu", "perf-ram", "perf-vram"].iter().position(|t| *t == p).unwrap_or(0) as u8;
                }
                Some("storage") => self.page = Page::Storage,
                Some("search") => self.page = Page::Search,
                Some("startup") => self.page = Page::Startup,
                Some("services") => self.page = Page::Services,
                Some("uninstall") => self.page = Page::Uninstall,
                Some("tweaks") => self.page = Page::Tweaks,
                Some("tools") => self.page = Page::Tools,
                Some("copies") => self.page = Page::Copies,
                #[cfg(debug_assertions)]
                Some(p) if p == "downloads" || p.starts_with("downloads-") => {
                    self.page = Page::Downloads;
                    crate::pages::downloads::test_fill(&mut self.dl, p);
                }
                #[cfg(debug_assertions)]
                Some("copies-erased") => {
                    self.page = Page::Copies;
                    crate::pages::copies::test_erased(&mut self.cp);
                }
                #[cfg(debug_assertions)]
                Some(p) if p == "backup" || p.starts_with("backup-") => {
                    self.page = Page::Backup;
                    crate::pages::backup::test_fill(&mut self.bk, p);
                }
                Some("updates") => self.page = Page::Updates,
                #[cfg(debug_assertions)]
                Some(p) if p == "reminders" || p.starts_with("reminders-") => {
                    self.page = Page::Reminders;
                    crate::pages::reminders::test_fill(&mut self.rm, p);
                }
                #[cfg(debug_assertions)]
                Some(p) if p == "diag" || p.starts_with("diag-") => {
                    self.page = Page::Diag;
                    crate::pages::diag::test_fill(&mut self.diag, p);
                }
                Some("shortcuts") => self.page = Page::Shortcuts,
                Some("shortcuts-prisma") => {
                    self.page = Page::Shortcuts;
                    self.shortcuts_tab = 1;
                }
                Some("optimize") => self.page = Page::Optimize,
                Some("energy") => self.page = Page::Energy,
                Some("fullscreen") => self.page = Page::Fullscreen,
                Some("hdr") => self.page = Page::Hdr,
                Some("nvidia") => self.page = Page::Nvidia,
                Some("capture") => self.page = Page::Capture,
                Some("widget") => self.page = Page::Widget,
                Some("shell") => self.page = Page::Shell,
                Some("adjust") => self.page = Page::Adjust,
                Some("adjust-funcs") => {
                    self.page = Page::Adjust;
                    self.adj_tab = 1;
                }
                Some("adjust-export") => {
                    self.page = Page::Adjust;
                    self.adj_tab = 2;
                }
                #[cfg(debug_assertions)]
                Some("adjust-export-preview") => {
                    self.page = Page::Adjust;
                    self.adj_tab = 2;
                    self.cfg_ui.fill_test_preview(&mut self.cfg);
                }
                Some("welcome-funcs") => {
                    self.welcome = Some(crate::pages::welcome::Choices { funcs: true, ..crate::pages::welcome::Choices::new() })
                }
                Some("report") => self.page = Page::Report,
                _ => {}
            }
            // Uma foto só: refazer a cada aviso do relógio deixava a fila sempre cheia, e o
            // pedido de saída nunca chegava.
            static DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if DONE.swap(true, std::sync::atomic::Ordering::Relaxed) {
                return;
            }
            self.render_test(&out, popup);
            unsafe { PostQuitMessage(0) };
        }
    }

    #[cfg(debug_assertions)]
    fn render_test(&mut self, out: &str, popup: bool) {
        use windows::Win32::Graphics::Direct2D::Common::*;
        use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
        use windows::Win32::Graphics::Imaging::*;
        use windows::Win32::System::Com::*;
        // Programas, comandos e o PowerShell escondido chegam em segundo plano: espera por eles.
        let warm: u64 = std::env::args().find_map(|a| a.strip_prefix("--test-warm=").and_then(|v| v.parse().ok())).unwrap_or(3);
        let hub = self.hub.0 as isize;
        for _ in 0..warm {
            self.pop.extras(&self.cfg, hub);
            self.pop.send(hub, 1);
            self.find.extras(&self.cfg, hub);
            self.find.send(hub, 0);
            std::thread::sleep(std::time::Duration::from_millis(1000));
            self.pop.take();
            self.find.take();
        }
        self.pop.extras(&self.cfg, hub);
        self.find.extras(&self.cfg, hub);
        unsafe {
            let (w, h) = if popup { (crate::pages::search::POP_W, crate::pages::search::pop_height(self)) } else { (std::env::args().find_map(|a| a.strip_prefix("--test-w=").and_then(|v| v.parse().ok())).unwrap_or(1180.0), std::env::args().find_map(|a| a.strip_prefix("--test-h=").and_then(|v| v.parse().ok())).unwrap_or(780.0)) };
            let Ok(wic) = CoCreateInstance::<_, IWICImagingFactory>(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) else { return };
            let Ok(bmp) = wic.CreateBitmap(w as u32, h as u32, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad) else { return };
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            };
            let Ok(rt) = crate::ui::gfx::factory().CreateWicBitmapRenderTarget(&bmp, &props) else { return };
            let canvas = Canvas::new(rt.clone());
            let mut st = UiState::default();
            st.top = if popup { 0.0 } else { pages::TITLE_H };
            st.view_w = w;
            st.view_h = h;
            // `--test-scroll=key:px` desce uma área rolável antes da foto.
            let scroll = std::env::args().find_map(|a| a.strip_prefix("--test-scroll=").and_then(|v| v.split_once(':')).map(|(k, p)| (k.to_string(), p.parse().unwrap_or(0.0))));
            // `--test-click=x,y`: aperta no primeiro passe e solta no segundo.
            let click: Option<(f32, f32)> = std::env::args().find_map(|a| {
                let (x, y) = a.strip_prefix("--test-click=")?.split_once(',')?;
                Some((x.parse().ok()?, y.parse().ok()?))
            });
            // Três passes: a pesquisa sai no primeiro e o resultado chega antes do último.
            // Com rolagem, o clique fica um passe depois: a altura da área só se sabe no primeiro.
            let first = scroll.is_some() as usize;
            // `--test-list=top|end`: a lista que o clique abriu, rolada ao começo ou ao fim, num passe a mais.
            let list = std::env::args().find_map(|a| a.strip_prefix("--test-list=").map(|v| v == "end"));
            let passes = 3 + list.is_some() as usize;
            for pass in 0..passes {
                if let Some((key, px)) = &scroll {
                    st.set_scroll(key, *px);
                }
                if let Some((x, y)) = click {
                    st.mx = x;
                    // O clique vem em px da foto, que tem a barra de título em cima.
                    st.my = y - st.top;
                    st.pressed = pass == first;
                    st.down = pass == first;
                    st.released = pass == first + 1;
                }
                if let Some(end) = list.filter(|_| pass == passes - 1) {
                    st.popup_scroll(end);
                }
                if pass > 0 {
                    std::thread::sleep(std::time::Duration::from_millis(1500));
                    self.find.take();
                    self.pop.take();
                }
                rt.BeginDraw();
                canvas.clear(BG);
                let mut ui = crate::ui::Ui::begin(&canvas, &mut st);
                if popup {
                    pages::search::draw_popup(&mut ui, self, rect(0.0, 0.0, w, h));
                    ui.end();
                } else {
                    let full_h = h;
                    let h = h - ui.s.top;
                    let h = if ui.s.pad { h - crate::ui::PAD_BAR } else { h };
                    ui.s.view_h = h;
                    pages::draw(ui, self, rect(0.0, 0.0, w, h));
                    self.file_prompt.draw_preview(&canvas, w, full_h);
                }
                let _ = rt.EndDraw(None, None);
            }
            let r = WICRect { X: 0, Y: 0, Width: w as i32, Height: h as i32 };
            let Ok(lock) = bmp.Lock(&r, WICBitmapLockRead.0 as u32) else { return };
            let mut size = 0u32;
            let mut ptr = std::ptr::null_mut();
            if lock.GetDataPointer(&mut size, &mut ptr).is_err() {
                return;
            }
            let stride = lock.GetStride().unwrap_or(w as u32 * 4) as usize;
            let mut px = Vec::with_capacity(w as usize * h as usize * 4);
            for y in 0..h as usize {
                px.extend_from_slice(std::slice::from_raw_parts(ptr.add(y * stride), w as usize * 4));
            }
            drop(lock);
            let _ = crate::capture::save_png(out, w as u32, h as u32, &px);
        }
    }

    pub fn close_picker(&mut self) {
        self.pick_for = None;
        *self.pick_list.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.invalidate();
    }

    pub fn pick_exe_for(&self, target: crate::pages::picker::Target) {
        use crate::pages::picker::Target;
        let msg = match target {
            Target::Sound => WM_PICK_SND,
            Target::Fullscreen => WM_PICK_FS,
            Target::HdrGame => WM_PICK_GAME,
            Target::MeterGame => WM_PICK_METER,
            Target::NvGame => WM_PICK_NV,
            Target::PadProgram | Target::PadGame => WM_PICK_PAD,
            Target::RadialProgram(_) => WM_PICK_RADIAL,
            Target::RunKey(_) => WM_PICK_RUN,
            Target::ShaderGame => WM_PICK_SHADER,
        };
        let slot = match target {
            Target::RadialProgram(i) | Target::RunKey(i) => i as usize,
            Target::PadGame => 1,
            _ => 0,
        };
        unsafe {
            let _ = PostMessageW(Some(self.hub), msg, WPARAM(slot), LPARAM(0));
        }
    }

    /// Volta as opções de uma tela ao padrão e aplica na hora.
    pub fn reset_defaults(&mut self, page: Defaults) {
        let prev_power = (self.cfg.power_auto, self.cfg.plan_fixed.clone());
        self.cfg.reset(page);
        if matches!(page, Defaults::Energy) {
            if let Some(p) = self.plans.iter().find(|p| power::is_prisma(&p.name, power::NAME_REST)) {
                self.cfg.plan_rest = p.id.clone();
            }
            if let Some(p) = self.plans.iter().find(|p| power::is_prisma(&p.name, power::NAME_GAME)) {
                self.cfg.plan_game = p.id.clone();
            }
        }
        self.cfg.save();
        match page {
            Defaults::Capture => {
                let def_ext = capture::CaptureExtConfig::default();
                let _ = capture::save_ext_config(&def_ext);
                crate::pages::capture::reset_ext_cache(def_ext);
                self.register_hotkeys();
                self.replay_changed();
            }
            Defaults::Widget => {
                let on = self.cfg.widget_on;
                self.widget.set_ext(crate::overlays::WidgetExtConfig::default());
                self.set_widget(on);
                self.widget.update(&self.cfg, &self.snap);
                self.register_hotkeys();
            }
            Defaults::Settings => {
                crate::i18n::set_lang(self.cfg.lang);
                crate::overlays::set_notice_secs(self.cfg.toast_secs);
                self.sync_explorer_menu();
                self.register_hotkeys();
            }
            Defaults::Fullscreen => self.register_hotkeys(),
            Defaults::Energy => {
                power::set_ext_config(power::PowerExtConfig::default());
                let _ = power::sync_guards(&self.cfg, self.detector.mode);
                let switched = self.apply_power_choice();
                if !switched && (self.cfg.power_auto != prev_power.0 || !self.cfg.plan_fixed.eq_ignore_ascii_case(&prev_power.1)) {
                    crate::link::options_changed("");
                }
            }
            _ => {}
        }
        self.toast.info("As opções desta tela voltaram ao padrão");
    }

    pub fn toggle_widget(&mut self) {
        let on = !self.widget.visible;
        self.set_widget(on);
    }

    pub fn set_widget(&mut self, on: bool) {
        self.cfg.widget_on = on;
        self.widget.set_visible(on);
        self.widget.update(&self.cfg, &self.snap);
        self.cfg.save();
    }

    pub fn refresh_candidates(&mut self) {
        let downloads_active = crate::downloads::manager()
            .snapshot()
            .iter()
            .any(|j| j.state.is_active());
        let _ = optimizer::sync_prisma_tasks_active(self.is_recording(), downloads_active);
        let fg = self.fg_pid;
        self.cands = optimizer::candidates(&self.cfg, &self.usage, &self.snap.groups, fg, self.detector.game_pid);
        for c in &mut self.cands {
            if self.unchecked.contains(&c.exe) {
                c.on = false;
            } else if self.checked.contains(&c.exe) {
                c.on = true;
            }
        }
    }

    pub fn close_selected(&mut self) {
        self.refresh_candidates();
        let now = Instant::now();
        let picked: Vec<usize> = self.cands.iter().enumerate().filter(|(_, c)| c.on).map(|(i, _)| i).collect();
        for i in picked {
            let c = &self.cands[i];
            let restore_path = optimizer::snapshot_close_path(&c.pids);
            if optimizer::close(c) {
                self.pending.push((c.exe.clone(), c.pids.clone(), restore_path, c.ram, now));
            } else {
                self.stubborn.push((c.exe.clone(), c.pids.clone()));
            }
        }
    }

    pub fn force_stubborn(&mut self) {
        let mut matched = Vec::new();
        for (exe, pids) in self.stubborn.drain(..) {
            for pid in pids {
                if crate::sys::procs::image_path(pid)
                    .is_some_and(|p| crate::sys::procs::exe_name(&p).eq_ignore_ascii_case(&exe))
                {
                    matched.push(pid);
                }
            }
        }
        if !matched.is_empty() {
            optimizer::force(&matched);
        }
    }

    /// Mostra a pergunta de otimização. `manual` mostra mesmo sem nada a fechar.
    fn optimize_prompt(&mut self, manual: bool) {
        // A pergunta do compartilhamento espera resposta: não é trocada por esta.
        if self.share_ask.is_some() {
            return;
        }
        self.refresh_candidates();
        let selected: Vec<&Candidate> = self.cands.iter().filter(|c| c.on).collect();
        if selected.is_empty() {
            if manual {
                self.toast.info("Nada para fechar agora");
            }
            return;
        }
        let ram: u64 = selected.iter().map(|c| c.ram).sum();
        let gb = format!("{:.1}", ram as f64 / (1u64 << 30) as f64).replace('.', crate::i18n::comma());
        let n = selected.len();
        let title = if self.detector.game_exe.is_empty() {
            "Otimizar".to_string()
        } else {
            format!("{} detectado", self.detector.game_exe.trim_end_matches(".exe"))
        };
        let plural = if n == 1 { "programa" } else { "programas" };
        let gap = self.meter.corner_gap(&self.cfg);
        let buttons = [("Fechar", true), ("Ver lista", false), ("Agora não", false)];
        self.prompt.ask(title, vec![format!("Fechar {n} {plural} e liberar {gb} GB?")], &buttons, gap, Some(PROMPT_MS), false);
    }

    /// Alguém pede para entrar no compartilhamento de tela (pedido `ShareAsk` do serviço ou do
    /// host): aviso de 5 s e a pergunta no canto, até ela escolher. `code` só no pareamento.
    /// Devolve por onde chega a escolha (permitir, confiar).
    #[cfg_attr(not(feature = "stream"), allow(dead_code))]
    pub fn share_ask(&mut self, name: &str, perms: &str, code: Option<&str>) -> std::sync::mpsc::Receiver<(bool, bool)> {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        self.toast.info(&format!("«{name}» está pedindo para entrar no compartilhamento de tela"));
        let mut body = vec![format!("Permissões: {perms}.")];
        let (title, buttons): (String, &[(&'static str, bool)]) = match code {
            Some(code) => {
                body.push(format!("Código de confirmação: {code}"));
                body.push("Confira se o outro PC mostra o mesmo código. Se não mostrar, recuse.".to_string());
                (format!("«{name}» quer parear com este PC."), &[("Parear", false), ("Parear e confiar", false), ("Recusar", false)])
            }
            None => (format!("«{name}» quer se conectar a este PC."), &[("Permitir", false), ("Recusar", false)]),
        };
        let gap = self.meter.corner_gap(&self.cfg);
        // Uma pergunta nova toma o lugar da anterior: a anterior perde o canal e vale como recusa.
        self.share_ask = Some((tx, code.is_some()));
        self.prompt.ask(title, body, buttons, gap, Some(58_000), true);
        rx
    }

    pub fn prompt_mouse(&mut self, msg: u32, x: f32, y: f32) {
        let Some(i) = self.prompt.mouse(msg, x, y) else { return };
        self.prompt.hide();
        if let Some((tx, pairing)) = self.share_ask.take() {
            // Pareamento: Parear (pergunta a cada conexão), Parear e confiar, Recusar.
            // Conexão: Permitir, Recusar.
            let choice = match (pairing, i) {
                (_, 0) => (true, false),
                (true, 1) => (true, true),
                _ => (false, false),
            };
            let _ = tx.send(choice);
            return;
        }
        match i {
            0 => self.close_selected(),
            1 => {
                self.page = Page::Optimize;
                self.show_main();
            }
            _ => {}
        }
    }

    pub fn prompt_hide(&mut self) {
        // Pergunta do compartilhamento fechada sem escolha vale como recusa (canal perdido).
        self.share_ask = None;
        self.prompt.hide();
    }

    pub fn clear_file_notices(&mut self) {
        self.file_notice_queue.clear();
        self.file_notice_cur = None;
        self.file_prompt.hide();
    }

    pub fn poll_file_notices(&mut self) {
        let notices = crate::stream::files::take_notices();
        let enabled = self.cfg.files_notify && self.on(Page::Share) && !crate::link::launcher_connected();
        if !enabled {
            self.clear_file_notices();
            return;
        }
        if notices.is_empty() {
            return;
        }
        match sync_file_notices(enabled, &mut self.file_notice_cur, &mut self.file_notice_queue, notices) {
            FileNoticeSync::Keep => {}
            FileNoticeSync::Clear => self.file_prompt.hide(),
            FileNoticeSync::Show => {
                self.file_notice_cur = None;
                let Some(next) = self.file_notice_queue.pop_front() else { return };
                self.show_file_notice(next);
            }
            FileNoticeSync::Title => {
                if let Some(cur) = &self.file_notice_cur {
                    self.file_prompt.set_title(file_notice_title(cur.is_dir, self.file_notice_queue.len()));
                }
            }
        }
    }

    fn show_file_notice(&mut self, cur: crate::stream::files::SharedFileNotice) {
        let title = file_notice_title(cur.is_dir, self.file_notice_queue.len());
        let body = format_shared_notice(&cur.peer_name, &cur.name, cur.is_dir);
        self.file_notice_cur = Some(cur);
        self.file_prompt.ask_raw(title, vec![body], &[("Sim", true), ("Não", false)], (0.0, 24.0), None, false);
    }

    fn show_next_file_notice(&mut self) {
        if !self.cfg.files_notify || !self.on(Page::Share) || crate::link::launcher_connected() {
            self.clear_file_notices();
            return;
        }
        let Some(cur) = self.file_notice_queue.pop_front() else {
            self.file_notice_cur = None;
            self.file_prompt.hide();
            return;
        };
        self.show_file_notice(cur);
    }

    pub fn file_prompt_mouse(&mut self, msg: u32, x: f32, y: f32) {
        let Some(i) = self.file_prompt.mouse(msg, x, y) else { return };
        let res = self.file_notice_cur.take().filter(|_| i == 0).map(|cur| {
            crate::stream::files::start_download(&cur.peer_id, cur.share_id, &self.cfg.files_dest)
        });
        self.show_next_file_notice();
        if let Some(res) = res {
            let msg = match res {
                Ok(_) => {
                    crate::link::files_changed();
                    "Download iniciado".to_string()
                }
                Err(e) => e,
            };
            self.toast.info_at(&msg, self.file_prompt.bottom_lift());
        }
    }

    /// A troca automática manda: o plano do momento (jogo ou repouso). Desligada: o plano fixo, se houver.
    /// Devolve se trocou o plano ativo do Windows.
    pub fn apply_power_choice(&mut self) -> bool {
        self.active_plan = power::active().unwrap_or_default();
        let plan = if !self.cfg.power_auto {
            self.cfg.plan_fixed.clone()
        } else if self.detector.mode == Mode::Rest {
            self.cfg.plan_rest.clone()
        } else {
            self.cfg.plan_game.clone()
        };
        self.apply_plan(&plan)
    }

    fn apply_plan(&mut self, id: &str) -> bool {
        if !id.is_empty() && self.active_plan != id && power::set_active(id) {
            self.active_plan = id.to_string();
            return true;
        }
        false
    }

    fn on_tick(&mut self) {
        self.snap = self.shared.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if (self.page == Page::Monitor && self.main.is_some()) || procs::manager_active() {
            let win = procs::ui_window_snap();
            let _ = procs::tick_manager(&self.snap, &win);
        }
        #[cfg(debug_assertions)]
        self.test_shot_tick();
        crate::sys::cmds::term_tick();
        crate::sys::surround::tick(self);
        if self.on(Page::Shaders) {
            crate::pages::shaders::tick(self);
        }
        if self.search_live() {
            self.sync_index();
            let hub = self.hub.0 as isize;
            if self.page == Page::Search && self.main.is_some() {
                self.find.stale(hub, 0);
                if crate::sys::index::status().iter().any(|d| d.state != crate::sys::index::State::Ready) {
                    self.invalidate();
                }
            }
            if self.find_win.is_some() {
                self.pop.stale(hub, 1);
            }
        }
        let secs = self.last_tick.elapsed().as_secs().max(1);
        self.last_tick = Instant::now();

        let fg = unsafe { GetForegroundWindow() };
        let fg_pid = if fg.is_invalid() { 0 } else { procs::window_pid(fg) };
        let fg_exe = (fg_pid != 0).then(|| procs::image_path(fg_pid).map(|p| procs::exe_name(&p))).flatten();
        if self.on(Page::Fullscreen) {
            self.full.follow(fg);
            self.sync_fs_clip_timer();
        }
        if fg_pid != self.fg_pid {
            self.fg_pid = fg_pid;
            self.fg_exe = fg_exe.clone().unwrap_or_default();
            if let Some(exe) = fg_exe.as_deref() {
                self.apply_profile(fg, exe);
            }
        }
        let remote = !fg.is_invalid() && remote_window(&procs::class_of(fg), fg_exe.as_deref().unwrap_or(""));
        if remote != self.remote_front {
            self.remote_front = remote;
            self.sync_hotkey_pause();
        }
        let fg_exe = self.fg_exe.clone();
        if self.on(Page::Optimize) {
            self.usage.note(&self.snap.groups, &fg_exe, secs);
        }
        if self.on(Page::Hdr) {
            self.hdr_watch();
        }

        let energy_on = self.on(Page::Energy);
        let ev = if self.on(Page::Capture) || energy_on || self.on(Page::Optimize) || self.on(Page::Share) {
            self.detector.tick(&self.cfg, self.snap.cpu, self.snap.gpu.util, &self.snap.groups, energy_on)
        } else {
            self.detector.release_fallbacks();
            crate::sys::monitor::GPU_WANTED.store(false, Ordering::Relaxed);
            Event::None
        };
        match ev {
            Event::Enter { game } => {
                if game.is_some() && self.cfg.replay_on && self.on(Page::Capture) {
                    self.start_engine(true);
                }
                if self.cfg.power_auto && self.on(Page::Energy) {
                    let mut plan = self.cfg.plan_game.clone();
                    if let Some(p) = game.as_ref().and_then(|g| self.cfg.profile(g)) {
                        if !p.plan.is_empty() {
                            plan = p.plan.clone();
                        }
                    }
                    self.apply_plan(&plan);
                }
                if let Some(g) = game {
                    #[cfg(feature = "stream")]
                    if self.on(Page::Share) {
                        self.link_game_entered(&g);
                    }
                    let skip = self.cfg.opt_skip.iter().any(|e| e.eq_ignore_ascii_case(&g));
                    if self.cfg.on_game != 2 && self.on(Page::Optimize) && !skip && self.asked.insert(g.clone()) {
                        if self.cfg.on_game == 1 {
                            self.close_selected();
                        } else {
                            self.optimize_prompt(false);
                        }
                    }
                }
            }
            Event::Leave => {
                if self.rec_start.is_none() {
                    self.stop_engine();
                }
                if self.on(Page::Energy) {
                    // Na troca automática, o plano de repouso; senão o fixo volta se algo trocou durante o
                    // jogo (o plano por jogo do Medidor, por exemplo).
                    if self.cfg.power_auto {
                        let plan = self.cfg.plan_rest.clone();
                        self.apply_plan(&plan);
                    } else {
                        self.apply_power_choice();
                    }
                }
            }
            Event::None => {}
        }
        #[cfg(feature = "stream")]
        if self.on(Page::Share) && crate::link::has_armed_invite() {
            if let Some((_, _, exe)) = self.fg_info() {
                self.link_game_entered(&exe);
            }
        }

        let now = Instant::now();
        let mut done = Vec::new();
        let mut confirmed = Vec::new();
        for (i, (exe, pids, restore_path, ram, t)) in self.pending.iter().enumerate() {
            if now.duration_since(*t).as_secs() >= 3 {
                let alive = self.snap.groups.iter().any(|g| g.pids.iter().any(|p| pids.contains(p)));
                if alive {
                    self.stubborn.push((exe.clone(), pids.clone()));
                } else if let Some(path) = restore_path {
                    confirmed.push((exe.clone(), path.clone(), *ram));
                }
                done.push(i);
            }
        }
        for i in done.into_iter().rev() {
            self.pending.remove(i);
        }
        if !confirmed.is_empty() {
            optimizer::record_confirmed_closed_batch(confirmed, false);
        }

        if self.on(Page::Meter) {
            self.meter_tick();
        }
        self.widget.update(&self.cfg, &self.snap);
        for p in self.full.sweep().into_iter().filter(|p| !p.is_empty()) {
            crate::shader_profile::upscale_off(std::path::Path::new(&p));
        }
        self.sync_fs_clip_timer();
        self.retry_hotkeys();
        self.update_tick();
        if self.on(Page::Volume) {
            self.sound_tick();
            self.eq_tick();
        }
        if let Some(t) = self.tm_check {
            self.replaces_tm = crate::startup::replaces_taskmgr();
            if t.elapsed().as_secs() > 6 {
                self.tm_check = None;
            }
        }
        if self.on(Page::Optimize) && self.last_save.elapsed().as_secs() > 300 {
            self.last_save = Instant::now();
            self.usage.save();
        }
        if services::has_pending() {
            let updates = services::drain_updates(&mut self.services);
            if !updates.is_empty() {
                self.apply_service_updates(updates);
            }
        }
        if self.main.is_some() {
            self.refresh_page();
            self.invalidate();
        }
    }

    pub fn apply_service_updates(&mut self, updates: Vec<services::ServiceStateUpdate>) {
        if updates.is_empty() {
            return;
        }
        services::bump_deps_gen();
        let mut last_ok_toast: Option<String> = None;
        let mut last_err_toast: Option<String> = None;
        for upd in updates {
            let disp = self
                .services
                .iter()
                .find(|s| s.name.eq_ignore_ascii_case(&upd.name))
                .map(|s| s.display.clone())
                .unwrap_or_else(|| upd.name.clone());
            if let Some(err) = upd.error {
                last_err_toast = Some(format!("{disp}: {err}"));
                self.log(&format!("serviço {} falhou: {err}", upd.name));
            } else {
                let st = if upd.running { "rodando" } else { "parado" };
                last_ok_toast = Some(format!("{disp}: agora {st}"));
                self.log(&format!("serviço {} agora {st}", upd.name));
            }
        }
        if let Some(msg) = last_err_toast.or(last_ok_toast) {
            self.toast.info(&msg);
        }
    }

    pub fn replay_changed(&mut self) {
        if !self.cfg.replay_on && self.rec_start.is_none() {
            self.stop_engine();
        }
        if self.cfg.replay_on && self.on(Page::Capture) && self.detector.mode == Mode::Game {
            self.start_engine(true);
        }
    }

    fn apply_profile(&mut self, h: HWND, exe: &str) {
        if self.on(Page::Fullscreen) && self.cfg.fs_auto(exe) && !self.full.is_on(h) {
            if let Some(a) = self.full.apply(h, self.cfg.fs_fit) {
                let path = procs::image_path(procs::window_pid(h)).unwrap_or_default();
                if let Some(w) = self.fs_upscale(&path, exe, a) {
                    self.toast.info(w);
                }
            }
        }
        let Some(p) = self.cfg.profile(exe).cloned() else { return };
        if self.on(Page::Volume) && p.volume >= 0 {
            for s in audio::for_process(self.fg_pid) {
                s.set_volume(p.volume as f32 / 100.0);
            }
        }
        match p.widget {
            _ if !self.on(Page::Widget) => {}
            1 if !self.widget.visible => self.widget.set_visible(true),
            2 if self.widget.visible => self.widget.set_visible(false),
            _ => {}
        }
    }

    /// Perfil `prof` num controle (dos que `on` aceita) sem alguma parte que ele usa: o aviso diz
    /// quais. O perfil carrega do mesmo jeito; essas ligações só não fazem nada nele.
    fn profile_loss(prof: &str, on: impl Fn(&crate::sys::pads::Pad) -> bool) -> Option<String> {
        use crate::sys::remap;
        let p = remap::profiles().into_iter().find(|p| p.name == prof)?;
        crate::sys::pads::list().into_iter().filter(|d| on(d)).find_map(|d| {
            let lost = p.lost_on(d.family);
            (!lost.is_empty()).then(|| {
                let list: Vec<String> = lost.iter().map(|l| crate::i18n::tr(l).into_owned()).collect();
                format!("Perfil {} de {}: o {} não tem {}", p.name, remap::made_for_name(p.made_for), d.name, list.join(", "))
            })
        })
    }

    /// Avisos dos controles, pelo aviso do próprio Prisma (como o do volume).
    fn pad_events(&mut self) {
        use crate::sys::pads::{Battery, Event, Link};
        let pads_on = self.on(Page::Controllers);
        for e in crate::sys::pads::take_events() {
            if !pads_on {
                match e {
                    Event::Nav(c) => self.pad_nav(c),
                    Event::Menu(c) if self.on(Page::Hdr) => self.hdr_menu_pad(c),
                    _ => {}
                }
                continue;
            }
            if self.cfg.pad_speaker {
                if let Some(c) = crate::sys::pad_sound::for_event(&e) {
                    crate::sys::pad_sound::play(c);
                }
            }
            let text = match e {
                // Perfil em uso com partes que este controle não tem: o aviso diz quais, mesmo sem os
                // avisos de conexão.
                Event::Connected { name, link } => {
                    let active = crate::sys::remap::active();
                    let via = if link == Link::Usb { "USB" } else { "Bluetooth" };
                    match active.as_deref().and_then(|p| Self::profile_loss(p, |d| d.name == name)) {
                        Some(t) => t,
                        None if !self.cfg.pad_notify => continue,
                        None => match active {
                            Some(p) => format!("{name} conectado por {via}, perfil {p}"),
                            None => format!("{name} conectado por {via}"),
                        },
                    }
                }
                Event::Disconnected { name } if self.cfg.pad_notify => format!("{name} desconectado"),
                Event::BatteryLow { name, battery: Battery::Percent { pct, .. } } => format!("Bateria do {name} em {pct}%"),
                Event::BatteryLow { name, .. } => format!("Bateria do {name} baixa"),
                Event::Jitter { name, p99_ms } => format!("{name}: variação de {} ms entre relatórios", p99_ms.round()),
                Event::Profile { name } => {
                    let fixed: Vec<String> = self.cfg.pad_fixed.iter().map(|e| e.0.clone()).collect();
                    Self::profile_loss(&name, |p| !fixed.contains(&p.key)).unwrap_or_else(|| format!("Perfil {name}"))
                }
                Event::Stopped { on: true } => "Mapeamento parado. Segure a mesma combinação para voltar.".into(),
                Event::Stopped { on: false } => "Mapeamento ligado de novo".into(),
                Event::Elevated { exe } => format!("{exe} roda como administrador: o Windows não deixa as teclas do controle chegarem nele."),
                Event::Action { id, pad } => match self.pad_action(id, &pad) {
                    Some(t) => t,
                    None => continue,
                },
                Event::Notice { text } => text,
                Event::Keyboard => {
                    self.keyboard_refresh();
                    continue;
                }
                Event::Radial => {
                    self.radial.update(&self.cfg);
                    continue;
                }
                Event::Nav(c) => {
                    self.pad_nav(c);
                    continue;
                }
                Event::Menu(c) => {
                    self.hdr_menu_pad(c);
                    continue;
                }
                Event::PadProfile { key, name } => {
                    if let Some(e) = self.cfg.pad_fixed.iter_mut().find(|e| e.0 == key) {
                        e.1 = name.clone();
                        self.cfg.save();
                    }
                    Self::profile_loss(&name, |p| p.key == key).unwrap_or_else(|| format!("Perfil {name}"))
                }
                Event::Turbo { button, on, pad } => {
                    let f = crate::sys::pads::list().into_iter().find(|p| p.key == pad).map_or(crate::sys::pads::Family::Generic, |p| p.family);
                    let b = crate::pages::pad_profiles::button_label(f, button);
                    if on { format!("Turbo ligado no {b}") } else { format!("Turbo desligado no {b}") }
                }
                Event::Run { path } => {
                    if crate::sys::quick::launch_to_front(&path, false, false) {
                        continue;
                    }
                    format!("Não consegui abrir {path}")
                }
                _ => continue,
            };
            self.toast.info(&text);
        }
        if self.page == Page::Controllers {
            self.invalidate();
        }
    }

    /// Redesenha o teclado do Prisma e avisa quando ele abre ou fecha. Não há aviso de perfil: o
    /// teclado não troca de perfil, só segura o controle enquanto está aberto.
    fn keyboard_refresh(&mut self) {
        match self.keyboard.update() {
            Some(true) => self.toast.info_at("Teclado ativado", crate::overlays::KB_LIFT),
            Some(false) => self.toast.info("Teclado desativado"),
            None => {}
        }
    }

    /// Quadro da seta do radial do Prisma.
    pub fn radial_tick(&mut self) {
        self.radial.tick();
    }

    /// Quadro da seta do teclado do Prisma (relógio da janela dele).
    pub fn keyboard_tick(&mut self) {
        self.keyboard.tick();
    }

    /// Abre ou fecha o teclado do Prisma para controle.
    /// `pad`: o controle que abriu, o único que mexe no teclado.
    pub fn set_keyboard(&mut self, on: bool, pad: Option<&str>) {
        if on {
            crate::sys::osk::open(pad);
        } else {
            crate::sys::osk::close();
        }
        self.keyboard_refresh();
    }

    /// Botão de navegação do controle, com o Prisma em foco (`sys::nav`).
    fn pad_nav(&mut self, c: crate::sys::nav::Cmd) {
        use crate::sys::nav::{self, Cmd};
        let Some(m) = &mut self.main else { return };
        let woke = !std::mem::replace(&mut m.ui.pad, true);
        let (mut to, mut keyboard, mut page) = (None, false, None);
        match c {
            Cmd::Move(d) => to = m.ui.pad_move(Some(d)),
            // O primeiro A só mostra onde está o foco: nada é clicado sem ver onde.
            Cmd::Ok if woke => to = m.ui.pad_move(None),
            Cmd::Ok => {
                keyboard = m.ui.pad_field();
                nav::click();
            }
            Cmd::Back => {
                m.ui.cancel();
            }
            Cmd::Page(d) => page = Some(crate::pages::nav_step(&self.cfg, self.page, d)),
            Cmd::Tab(d) => m.ui.pad_tab = Some(d),
            Cmd::Hide => unsafe {
                m.ui.pad = false;
                let _ = ShowWindow(m.hwnd, SW_MINIMIZE);
            },
            Cmd::Wake => {}
        }
        if let Some(xy) = to {
            cursor_to(m, xy);
        }
        if let Some(p) = page.filter(|&p| p != self.page) {
            self.page = p;
            self.refresh_page();
        }
        if keyboard {
            self.set_keyboard(true, None);
        }
        self.invalidate();
    }

    /// Teclado na janela, sem campo de texto em foco, pelo mesmo caminho do controle (o cursor vai até
    /// o controle): Tab e Shift+Tab, as setas, Enter e Espaço clicam, Esc fecha a lista aberta,
    /// Ctrl+Tab troca de aba e Ctrl+PgUp/PgDn de página. O primeiro Enter só mostra onde está o foco.
    fn key_nav(&mut self, vk: u32) {
        let held = |k: VIRTUAL_KEY| unsafe { GetKeyState(k.0 as i32) } < 0;
        let (ctrl, shift) = (held(VK_CONTROL), held(VK_SHIFT));
        if held(VK_MENU) || held(VK_LWIN) || held(VK_RWIN) {
            return;
        }
        let Some(m) = &mut self.main else { return };
        let woke = !m.ui.keys && !m.ui.pad;
        let (mut to, mut page) = (None, None);
        match vk {
            0x09 if ctrl => m.ui.pad_tab = Some(if shift { -1 } else { 1 }),
            0x21 | 0x22 if ctrl => page = Some(crate::pages::nav_step(&self.cfg, self.page, if vk == 0x21 { -1 } else { 1 })),
            0x09 => to = m.ui.tab_move(shift),
            0x25..=0x28 if !ctrl => to = m.ui.pad_move(Some((vk - 0x25) as u8)),
            0x0D | 0x20 if woke => to = m.ui.pad_move(None),
            0x0D | 0x20 => crate::sys::nav::click(),
            0x1B => {
                m.ui.cancel();
            }
            _ => return,
        }
        m.ui.keys = true;
        if let Some(xy) = to {
            cursor_to(m, xy);
        }
        if let Some(p) = page.filter(|&p| p != self.page) {
            self.page = p;
            self.refresh_page();
        }
        self.invalidate();
    }

    /// Botão do controle ligado a uma ação do Prisma. Devolve o aviso a mostrar, se houver.
    fn pad_action(&mut self, id: u8, pad: &str) -> Option<String> {
        let name = crate::sys::pads::list().into_iter().find(|p| p.key == pad);
        match id {
            14 if !self.on(Page::Hdr) => return None,
            14 => {
                // O Windows leva até alguns segundos para trocar a tela: fora da janela.
                std::thread::spawn(|| {
                    let ok = crate::sys::hdr::hdr_output().is_some_and(|(a, o, now)| crate::sys::hdr::set_hdr(a, o, !now));
                    if ok {
                        crate::link::options_changed("");
                    } else {
                        crate::sys::pads::emit(crate::sys::pads::Event::Notice { text: "O Windows não trocou o HDR".into() });
                    }
                });
            }
            24 | 25 | crate::sys::remap::MACRO_REC | crate::sys::remap::DESKTOP_MODE | crate::sys::remap::RADIAL | crate::sys::remap::KEYBOARD
                if !self.on(Page::Controllers) =>
            {
                return None;
            }
            24 => {
                let n = name.map(|p| p.name).unwrap_or_default();
                return Some(if crate::sys::pads::disconnect(pad) { format!("{n} desconectado") } else { format!("{n} não está no Bluetooth ou não desconectou") });
            }
            crate::sys::remap::MACRO_REC => self.macro_toggle(None),
            crate::sys::remap::DESKTOP_MODE => {
                self.cfg.pad_desktop = !self.cfg.pad_desktop;
                self.cfg.save();
                self.apply_pads();
                self.invalidate();
                return Some(crate::i18n::tr(if self.cfg.pad_desktop { "Modo Desktop ligado" } else { "Modo Desktop desligado: fora dos jogos vale o Base" }).into_owned());
            }
            crate::sys::remap::DIAG_LIVE if !self.on(Page::Diag) => return None,
            crate::sys::remap::DIAG_LIVE => {
                crate::pages::diag::start_live_capture(self);
                self.go(Page::Diag);
                self.show_main();
                return Some(crate::i18n::tr("Capturando sintoma ao vivo (3 s)…").into_owned());
            }
            crate::sys::remap::RADIAL => {
                crate::sys::radial::open_action(pad);
                self.radial.update(&self.cfg);
            }
            crate::sys::remap::KEYBOARD => {
                let open = crate::sys::osk::view().open;
                self.set_keyboard(!open, Some(pad));
            }
            25 => return name.map(|p| format!("{}: {}", p.name, crate::pages::controllers::battery_label(&p))),
            28 => self.show_main(),
            29..=31 if !self.on(Page::Energy) => return None,
            29..=31 => {
                let plan = match id {
                    29 => String::new(),
                    30 => self.cfg.plan_game.clone(),
                    _ => self.cfg.plan_rest.clone(),
                };
                let ok = matches!(self.link_power(&plan), crate::link::Outcome::Done);
                return Some(crate::i18n::tr(if ok { crate::sys::remap::ACTIONS[id as usize] } else { "O Windows não trocou o plano" }).into_owned());
            }
            32 if !self.on(Page::Share) => return None,
            32 => {
                #[cfg(feature = "stream")]
                {
                    // O convite aparece na página: é lá que se lê e se copia o código.
                    crate::pages::share::create_invite(self, None);
                    self.go(Page::Share);
                    self.show_main();
                }
            }
            n if n >= crate::sys::remap::PAGES && n < crate::sys::remap::MACRO_REC => {
                if let Some((page, _)) = crate::pages::nav_page((n - crate::sys::remap::PAGES) as usize) {
                    if crate::pages::shown(&self.cfg, page) {
                        self.go(page);
                        self.show_main();
                    }
                }
            }
            n if n >= crate::sys::remap::SOUND && !self.on(Page::Volume) => return None,
            n if n >= crate::sys::remap::SOUND => self.sound_default((n - crate::sys::remap::SOUND) as usize),
            n => match action_hotkey(n) {
                0 => {}
                hk => self.on_hotkey(hk),
            },
        }
        None
    }

    /// Passa ao leitor de controles os limites dos avisos e, ao mapeamento, se está ligado e quais
    /// são os jogos do Medidor (usam o perfil Base).
    pub fn apply_pads(&self) {
        let was_on = crate::sys::remap::enabled();
        let was_kbm = crate::sys::remap::kbm();
        let was_bridge = crate::sys::xbridge::enabled();
        crate::sys::pads::set_limits(self.cfg.pad_low, self.cfg.pad_jitter_ms);
        // Controles desligado: o Prisma ainda lê os controles para navegar nele mesmo, mas não mapeia nem abre o radial.
        let pads = self.on(Page::Controllers);
        let games: Vec<String> = self.cfg.meter_games.iter().map(|g| g.exe.clone()).collect();
        if !cfg!(test) {
            crate::stream::Opts::save_games(&games);
        }
        if pads {
            crate::sys::remap::configure(self.cfg.pad_map, games);
        } else {
            crate::sys::remap::set_enabled(false);
            crate::sys::osk::close();
        }
        crate::sys::remap::set_reopen_last(self.cfg.pad_reopen_last);
        crate::sys::remap::set_desktop(self.cfg.pad_desktop);
        crate::sys::remap::set_fixed(&self.cfg.pad_fixed);
        crate::sys::dsx::set_enabled(self.cfg.dsx_udp && pads);
        crate::sys::xbridge::configure(self.cfg.pad_xbox && pads, self.cfg.pad_xbox_merge, self.cfg.pad_xbox_game_only);
        if (was_on, was_kbm, was_bridge) != (crate::sys::remap::enabled(), crate::sys::remap::kbm(), crate::sys::xbridge::enabled()) {
            crate::link::options_changed("");
        }
        let c = &self.cfg;
        crate::sys::radial::set_programs(c.pad_radial_prog.clone().map(|(_, p)| p));
        crate::sys::osk::configure(c.pad_osk_two, c.pad_osk_letters_right, c.pad_osk_dodge, c.pad_osk_repeat, c.pad_osk_repeat_ms);
        crate::sys::radial::configure(crate::sys::radial::Config {
            slots: c.pad_radial,
            two: c.pad_radial_two,
            left: c.pad_radial_left,
            button: if pads { [0, crate::sys::pads::BACK, crate::sys::pads::GUIDE][c.pad_radial_btn.min(2) as usize] } else { 0 },
            hold: std::time::Duration::from_millis(c.pad_radial_ms as u64),
            tap_opens: c.pad_radial_tap,
            keep: c.pad_radial_keep,
            ok: crate::sys::radial::PICK_BUTTONS[c.pad_radial_ok.min(5) as usize],
            back: crate::sys::radial::PICK_BUTTONS[c.pad_radial_back.min(5) as usize],
            guide_normal: c.pad_guide,
        });
    }

    pub fn refresh_page(&mut self) {
        let opened = self.refreshed_page != Some(self.page);
        self.refreshed_page = Some(self.page);
        if self.page == Page::Share {
            unsafe {
                SetTimer(Some(self.hub), TIMER_SHARE, 500, None);
            }
        }
        if self.page == Page::Controllers {
            crate::pages::controllers::refresh(self);
            crate::sys::pads::set_live(true);
            unsafe {
                SetTimer(Some(self.hub), TIMER_PADS, 33, None);
            }
        }
        match self.page {
            Page::Home => self.active_plan = power::active().unwrap_or_default(),
            Page::Volume => self.sessions = audio::sessions(),
            Page::Hdr if opened || self.hdr.lock().unwrap_or_else(|e| e.into_inner()).stale() => self.load_hdr(),
            Page::Optimize => self.refresh_candidates(),
            Page::Fullscreen => self.refresh_windows(),
            Page::Games if opened => crate::pages::games::refresh(),
            Page::Energy => self.active_plan = power::active().unwrap_or_default(),
            Page::Tweaks => {
                self.load_disks();
                if self.audit.lock().unwrap_or_else(|e| e.into_inner()).is_none() {
                    self.start_audit();
                }
                let finished = self.sync_tweaks_run();
                if opened {
                    let _ = self.tw_apps_slot.lock().unwrap_or_else(|e| e.into_inner()).take();
                    if let Some(v) = tweaks::installed_apps_native() {
                        self.tw_apps = v;
                        self.tw_apps_loaded = true;
                        self.tw_apps_loading = false;
                    } else {
                        self.tw_apps_loaded = false;
                    }
                }
                if !self.tw_apps_loaded {
                    if let Some(v) = self.tw_apps_slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
                        self.tw_apps = v;
                        self.tw_apps_loading = false;
                        self.tw_apps_loaded = true;
                    } else if !self.tw_apps_loading {
                        self.tw_apps_loading = true;
                        let slot = self.tw_apps_slot.clone();
                        if std::thread::Builder::new()
                            .name("apps".into())
                            .spawn(move || {
                                *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(tweaks::installed_apps());
                            })
                            .is_err()
                        {
                            self.tw_apps_loading = false;
                        }
                    }
                }
                if !finished && (opened || self.tw_was_running) {
                    self.tw_journal = tweaks::load_journal();
                }
            }
            Page::Tools => {
                self.load_disks();
            }
            Page::Copies => crate::pages::copies::enter(self),
            Page::Downloads => crate::pages::downloads::enter(self),
            Page::Backup => crate::pages::backup::enter(self),
            Page::Updates => crate::pages::updates::enter(self),
            Page::Reminders => crate::pages::reminders::enter(self),
            Page::Shell if opened => crate::pages::shell::invalidate_cache(),
            Page::Diag => crate::pages::diag::enter(self),
            Page::Search => {
                self.load_disks();
                self.find_drives = crate::sys::mft::drives();
            }
            Page::Uninstall => {
                if self.programs.is_empty() {
                    self.programs = uninstall::list();
                    self.sort_programs(self.un_sort);
                }
            }
            Page::Startup => {
                if self.boot_items.is_empty() {
                    self.boot_items = autostart::list();
                    self.sort_boot(self.boot_sort);
                }
            }
            Page::Services => {
                thread_local! {
                    static LAST_SVC_LIST: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
                }
                let stale = self.services.is_empty()
                    || LAST_SVC_LIST.with(|c| c.get().is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(5)));
                if stale {
                    let fresh = services::list();
                    if !fresh.is_empty() || self.services.is_empty() {
                        self.services = fresh;
                    }
                    LAST_SVC_LIST.with(|c| c.set(Some(Instant::now())));
                }
            }
            Page::Storage => {
                self.load_disks_bg();
                disks::sample(&mut self.disks);
                nets::sample(&mut self.nets);
            }
            _ => {}
        }
        let fast = matches!(self.page, Page::Storage | Page::Tools | Page::Tweaks)
            || self.scan_progress.running.load(Ordering::Relaxed)
            || self.scan_del.running.load(Ordering::Relaxed)
            || self.un_job.lock().unwrap_or_else(|e| e.into_inner()).running
            || (self.page == Page::Uninstall && uninstall::size_hydration_active())
            || services::has_pending();
        monitor::FAST.store(fast && self.main.is_some(), Ordering::Relaxed);
        let detail = matches!(self.page, Page::Monitor | Page::Optimize | Page::Services | Page::Startup);
        monitor::DETAIL.store(detail && self.main.is_some(), Ordering::Relaxed);
        monitor::PERF.store((self.page == Page::Performance && self.main.is_some()) || self.perf_always(), Ordering::Relaxed);
        monitor::WIDGET_PREVIEW.store(self.page == Page::Widget && self.main.is_some(), Ordering::Relaxed);
    }

    fn refresh_windows(&mut self) {
        let own = self.main.as_ref().map(|m| m.hwnd);
        self.windows = procs::top_windows()
            .into_iter()
            .filter(|h| Some(*h) != own)
            .map(|h| {
                let path = procs::image_path(procs::window_pid(h)).unwrap_or_default();
                let exe = Some(path.clone()).filter(|p| !p.is_empty()).map(|p| procs::exe_name(&p)).unwrap_or_default();
                let mut r = RECT::default();
                unsafe {
                    let _ = GetClientRect(h, &mut r);
                }
                WinInfo { hwnd: h, title: procs::window_title(h), exe, path, size: (r.right, r.bottom) }
            })
            .collect();
    }

    /// Abre Pesquisar ou Espaço em disco já na pasta escolhida no menu do Explorer.
    pub fn open_folder(&mut self, kind: crate::sys::shellmenu::Open, dir: &str) {
        use crate::sys::shellmenu::Open;
        match kind {
            Open::Search if !self.on(Page::Search) => {
                self.toast.info("Esta função está desligada no Prisma");
                return;
            }
            Open::Space if !self.on(Page::Analyze) => {
                self.toast.info("Esta função está desligada no Prisma");
                return;
            }
            Open::ShareFile if !self.on(Page::Share) => {
                self.toast.info("Esta função está desligada no Prisma");
                return;
            }
            Open::BackupDrive if !self.on(Page::Backup) => {
                self.toast.info("Esta função está desligada no Prisma");
                return;
            }
            Open::ShareFile => {
                self.page = Page::Share;
                crate::pages::share::open_files_tab();
                match crate::stream::files::add_paths(&[dir.to_string()], true) {
                    Ok(n) => {
                        crate::link::files_changed();
                        if n > 0 {
                            self.toast.info("Adicionado ao compartilhamento de arquivos");
                        } else {
                            self.toast.info("Este item já está compartilhado");
                        }
                    }
                    Err(e) => self.toast.info(&e),
                }
            }
            Open::BackupDrive => {
                self.page = Page::Backup;
                crate::pages::backup::open_from_explorer(self, dir);
            }
            Open::Search => {
                self.page = Page::Search;
                self.find.q = crate::sys::shellmenu::search_query(dir);
            }
            Open::Space => {
                self.page = Page::Analyze;
                let c = dir.chars().next().unwrap_or('?').to_ascii_uppercase();
                let drives = mft::drives();
                match drives.iter().position(|l| *l == c) {
                    Some(i) => {
                        self.scan_drive = i;
                        self.scan_goto = Some(dir.to_string());
                        let same = self.scan.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|s| s.drive == c);
                        if !same && !self.scan_progress.running.load(Ordering::Relaxed) {
                            *self.scan.lock().unwrap_or_else(|e| e.into_inner()) = None;
                            self.scan_at = None;
                            self.scan_sel = None;
                            mft::start(c, self.scan_progress.clone(), self.scan.clone());
                        }
                    }
                    None => self.toast.info("Esse disco não pode ser analisado"),
                }
            }
        }
        self.show_main();
        self.invalidate();
    }

    /// Liga ou desliga as entradas do menu do Explorer. Desligar apaga as chaves.
    pub fn set_explorer_menu(&mut self, on: bool) {
        if crate::sys::shellmenu::set(on) {
            self.cfg.explorer_menu = on;
            self.cfg.save();
        } else {
            crate::sys::shellmenu::set(false);
            self.toast.info("Não consegui mudar o menu do Explorer");
        }
    }

    /// Regrava as entradas do menu do Explorer (caminho e idioma de agora), se estão ligadas.
    pub fn sync_explorer_menu(&self) {
        if self.cfg.explorer_menu && self.installed {
            crate::sys::shellmenu::set(true);
        }
    }

    /// O atalho de mostrar: com a janela na frente e em foco, volta para a bandeja como no X.
    fn toggle_main(&mut self) {
        match &self.main {
            Some(m) if unsafe { GetForegroundWindow() == m.hwnd && !IsIconic(m.hwnd).as_bool() } => unsafe {
                let _ = PostMessageW(Some(m.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            },
            _ => self.show_main(),
        }
    }

    pub fn show_main(&mut self) {
        if let Some(m) = &self.main {
            unsafe {
                let _ = ShowWindow(m.hwnd, SW_RESTORE);
                // Chamado pelo controle com o Prisma em segundo plano, o Windows recusaria só o SetForegroundWindow.
                crate::paste::to_front(m.hwnd);
            }
            return;
        }
        unsafe {
            let inst = GetModuleHandleW(None).unwrap_or_default();
            let Ok(h) = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("PrismaMain"),
                w!("Prisma"),
                WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                100,
                100,
                None,
                None,
                Some(inst.into()),
                None,
            ) else {
                return;
            };
            crate::sys::nav::set_window(h.0 as isize);
            dark_caption(h);
            let dpi = GetDpiForWindow(h);
            let scale = dpi as f32 / 96.0;
            let mut r = RECT { left: 0, top: 0, right: (1280.0 * scale) as i32, bottom: (820.0 * scale) as i32 };
            let _ = AdjustWindowRectExForDpi(&mut r, WS_OVERLAPPEDWINDOW, false, WINDOW_EX_STYLE(0), dpi);
            // No centro da tela onde está o mouse, sem passar da área livre (fora a barra de tarefas).
            let (x, y, ww, wh) = centered(work_area_at_cursor(), r.right - r.left, r.bottom - r.top, (16.0 * scale) as i32);
            // SWP_FRAMECHANGED: o WM_NCCALCSIZE tira a barra de título do Windows (a do Prisma fica no lugar).
            let _ = SetWindowPos(h, None, x, y, ww, wh, SWP_NOZORDER | SWP_FRAMECHANGED);
            let mut c = RECT::default();
            let _ = GetClientRect(h, &mut c);
            let Ok((rt, base)) = WindowSurface::new(c.right as u32, c.bottom as u32, dpi as f32) else {
                let _ = DestroyWindow(h);
                return;
            };
            self.main = Some(MainWin {
                hwnd: h,
                rt,
                canvas: Canvas::new(base),
                ui: {
                    let mut ui = UiState::default();
                    ui.top = pages::TITLE_H;
                    ui
                },
                scale,
                w: c.right as f32 / scale,
                h: c.bottom as f32 / scale,
            });
            // Janela nova começa a barra lateral no topo: ela rola de novo até a página aberta.
            self.side_seen = None;
            self.refresh_plans();
            self.refresh_page();
            let _ = ShowWindow(h, SW_SHOW);
            let _ = SetForegroundWindow(h);
        }
    }

    pub fn invalidate(&self) {
        if let Some(m) = &self.main {
            unsafe {
                let _ = InvalidateRect(Some(m.hwnd), None, false);
            }
        }
    }

    fn paint(&mut self, hdc: HDC, rc: RECT) {
        let Some(mut m) = self.main.take() else { return };
        if !m.rt.ready() {
            let _ = m.rt.resize((m.w * m.scale).round().max(1.0) as u32, (m.h * m.scale).round().max(1.0) as u32);
        }
        let (w, h) = (m.w, m.h);
        self.paint_window = (m.hwnd, m.scale);
        m.rt.begin();
        m.ui.view_w = w;
        let ui = crate::ui::Ui::begin(&m.canvas, &mut m.ui);
        // A página fica abaixo da barra de título, e a faixa de dicas do controle embaixo, fora dela.
        let h = h - ui.s.top;
        let h = if ui.s.pad { h - crate::ui::PAD_BAR } else { h };
        ui.s.view_h = h;
        m.canvas.clear(BG);
        pages::draw(ui, self, rect(0.0, 0.0, w, h));
        let lost = m.rt.end().is_err();
        if !lost {
            m.rt.present(hdc, rc);
        } else {
            let dpi = 96.0 * m.scale;
            let pw = (m.w * m.scale).round().max(1.0) as u32;
            let ph = (m.h * m.scale).round().max(1.0) as u32;
            if let Ok((rt, base)) = WindowSurface::new(pw, ph, dpi) {
                m.ui.clear_icons();
                crate::pages::report::clear_render_caches();
                m.canvas = Canvas::new(base);
                m.rt = rt;
            }
        }
        let mut again = std::mem::take(&mut m.ui.needs_redraw);
        let anim = m.ui.animating;
        let cap = m.ui.capturing != 0;
        if cap != self.ui_capturing {
            self.ui_capturing = cap;
            self.sync_hotkey_pause();
            if !cap && (self.hk_ask.is_some() || !self.hk_errors.is_empty()) {
                again = true;
            }
        }
        // Onde o controle é lido (campo de tecla, gravação, medição), ele não navega pelo Prisma.
        crate::sys::nav::pause(m.ui.capturing != 0 || crate::sys::macros::recording() || crate::pages::controllers::measuring(&self.pads));
        m.ui.publish(m.hwnd, m.scale);
        let hwnd = m.hwnd;
        self.main = Some(m);
        if again {
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
        } else if anim {
            unsafe {
                SetTimer(Some(hwnd), TIMER_ANIM, 16, None);
            }
        }
    }

    fn on_key(&mut self, vk: u32) {
        let held = |k: VIRTUAL_KEY| unsafe { GetKeyState(k.0 as i32) } < 0;
        let Some(m) = &mut self.main else { return };
        if m.ui.capturing == 0 && vk == 0x4B && held(VK_CONTROL) && !held(VK_MENU) && !held(VK_LWIN) && !held(VK_RWIN) {
            if self.palette.open {
                self.palette.close();
                m.ui.modal = false;
                m.ui.focus = 0;
            } else if !m.ui.asking() {
                m.ui.close_popup();
                self.palette.open();
                m.ui.modal = true;
                crate::ui::focus_on(&mut m.ui, "pal-q");
            }
            self.invalidate();
            return;
        }
        if vk == 0x1B && self.palette.open {
            self.palette.close();
            m.ui.modal = false;
            m.ui.focus = 0;
            self.invalidate();
            return;
        }
        if self.palette.open && m.ui.capturing == 0 {
            crate::ui::focus_on(&mut m.ui, "pal-q");
            if matches!(vk, 0x23 | 0x24) {
                m.ui.nav.push((vk, 0));
                self.invalidate();
            } else if nav_key(&mut m.ui, vk) {
                self.invalidate();
            }
            return;
        }
        if vk == 0x1B && m.ui.close_ask() {
            self.invalidate();
            return;
        }
        if m.ui.capturing == 0 {
            if m.ui.focus == 0 {
                self.key_nav(vk);
            } else if nav_key(&mut m.ui, vk) {
                self.invalidate();
            }
            return;
        }
        let down = |k: VIRTUAL_KEY| unsafe { GetAsyncKeyState(k.0 as i32) as u16 & 0x8000 != 0 };
        match vk {
            0x1B => m.ui.key_cancel = true,
            0x08 => m.ui.key_event = Some(Hotkey::new(0, 0)),
            0x10 | 0x11 | 0x12 | 0x5B | 0x5C => return,
            _ => {
                let mut mods = 0;
                if down(VK_CONTROL) {
                    mods |= MOD_CTRL;
                }
                if down(VK_MENU) {
                    mods |= MOD_ALT;
                }
                if down(VK_SHIFT) {
                    mods |= MOD_SHIFT;
                }
                if down(VK_LWIN) || down(VK_RWIN) {
                    mods |= MOD_WIN;
                }
                m.ui.key_event = Some(Hotkey::new(mods, vk));
            }
        }
        self.invalidate();
    }

    pub fn toggle_surround(&mut self) {
        if crate::sys::surround::is_transitioning() {
            return;
        }
        let hwnd_raw = self.main.as_ref().map_or(0isize, |m| m.hwnd.0 as isize);
        if crate::sys::surround::is_active() {
            crate::sys::surround::stop_async(true, "Surround DTS 5.1 desligado — saída restaurada", hwnd_raw);
            self.invalidate();
            return;
        }
        let hdmi_id = self.cfg.surround_out.clone();
        if hdmi_id.is_empty() {
            self.toast.info("Escolha uma saída HDMI com suporte a DTS 5.1 em Som > Surround");
            self.page = Page::Volume;
            self.eq.tab = 4;
            self.show_main();
            return;
        }
        let (eq_name, eq_prof) = crate::sys::surround::resolve_eq_for_app(self, &hdmi_id);
        crate::sys::surround::start_async(
            hdmi_id,
            self.cfg.surround_eq,
            self.cfg.surround_rear_db,
            eq_name,
            eq_prof,
            hwnd_raw,
        );
        self.invalidate();
    }

    fn tray_spec(&self) -> (HWND, bool, bool, bool, bool, bool, bool) {
        let sur_on = crate::sys::surround::is_active();
        let sur_show = self.on(Page::Volume) && (sur_on || !self.cfg.surround_out.is_empty());
        (
            self.hub,
            self.on(Page::Widget),
            self.widget.visible,
            self.on(Page::Optimize),
            self.on(Page::Capture),
            sur_show,
            sur_on,
        )
    }

    fn run_tray_cmd(&mut self, cmd: u32) {
        match cmd {
            TRAY_OPEN => self.show_main(),
            TRAY_WIDGET => self.toggle_widget(),
            TRAY_OPT => self.optimize_prompt(true),
            TRAY_SHOT => self.on_hotkey(HK_SHOT),
            TRAY_SURROUND => self.toggle_surround(),
            TRAY_EXIT => unsafe { PostQuitMessage(0) },
            _ => {}
        }
    }
}

static TASKBAR_MSG: std::sync::OnceLock<u32> = std::sync::OnceLock::new();

unsafe extern "system" fn hub_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let tb = *TASKBAR_MSG.get_or_init(|| RegisterWindowMessageW(w!("TaskbarCreated")));
    if m == tb {
        tray_add(h, true);
        with(|a| a.rearm_hotkeys());
        return LRESULT(0);
    }
    match m {
        WM_ENDSESSION if w.0 != 0 => {
            shutdown();
            LRESULT(0)
        }
        WM_DISPLAYCHANGE => {
            crate::sys::fullscreen::invalidate_displays();
            with(|a| a.widget.on_display_change(&mut a.cfg, &a.snap));
            LRESULT(0)
        }
        WM_POWERBROADCAST if matches!(w.0 as u32, PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND) => {
            with(|a| a.rearm_hotkeys());
            LRESULT(1)
        }
        WM_WTSSESSION_CHANGE if matches!(w.0 as u32, WTS_SESSION_UNLOCK | WTS_CONSOLE_CONNECT | WTS_REMOTE_CONNECT) => {
            with(|a| a.rearm_hotkeys());
            LRESULT(0)
        }
        WM_HOTKEY => {
            with(|a| a.on_hotkey(w.0 as i32));
            LRESULT(0)
        }
        WM_TICK => {
            with(|a| {
                a.on_tick();
                crate::link::drain(a);
            });
            LRESULT(0)
        }
        WM_SHOW => {
            with(|a| {
                if w.0 == 1 {
                    a.page = Page::Monitor;
                }
                if w.0 == SHOW_SHARE {
                    a.page = Page::Share;
                }
                a.show_main();
            });
            LRESULT(0)
        }
        // Outra cópia, aberta pelo menu do Explorer, manda a pasta (UTF-16) e a página em dwData.
        WM_COPYDATA => {
            let cd = &*(l.0 as *const windows::Win32::System::DataExchange::COPYDATASTRUCT);
            let kind = crate::sys::shellmenu::Open::from(cd.dwData);
            if let (Some(kind), false) = (kind, cd.lpData.is_null()) {
                let w = std::slice::from_raw_parts(cd.lpData as *const u16, cd.cbData as usize / 2);
                let args = [String::new(), format!("{}{}", kind.flag(), String::from_utf16_lossy(w))];
                if let Some((k, dir)) = crate::sys::shellmenu::from_args(&args) {
                    with(|a| a.open_folder(k, &dir));
                    return LRESULT(1);
                }
            }
            LRESULT(0)
        }
        crate::link::WM_LINK => {
            with(crate::link::drain);
            LRESULT(0)
        }
        WM_SETUP_DONE => {
            with(|a| a.setup_done(w.0));
            LRESULT(0)
        }
        WM_TM_DONE => {
            with(|a| a.taskmgr_done(l.0 != 0, w.0));
            LRESULT(0)
        }
        crate::sys::pads::WM_PADS => {
            with(|a| a.pad_events());
            LRESULT(0)
        }
        WM_FIND_DONE => {
            with(|a| {
                crate::pages::search::poll_sha256(a, w.0 == 1);
                if w.0 == 1 {
                    a.fit_find();
                } else if a.page == Page::Search {
                    a.invalidate();
                }
            });
            LRESULT(0)
        }
        WM_EXPLORER_DONE => {
            with(|a| {
                if w.0 == 1 {
                    a.toast.info("Explorer reiniciado");
                } else {
                    let hint = if a.elevated { "O Windows não deixou fechar o Explorer" } else { "Precisa do Prisma como administrador" };
                    a.toast.info(hint);
                    a.log("não consegui reiniciar o Explorer");
                }
            });
            LRESULT(0)
        }
        WM_CONTROL_SURROUND_TOGGLE => {
            with(|a| {
                let hwnd_raw = h.0 as isize;
                if crate::sys::surround::is_active() {
                    crate::sys::surround::stop_async(
                        true,
                        "Surround DTS 5.1 desligado — saída anterior restaurada",
                        hwnd_raw,
                    );
                } else if !crate::sys::surround::is_transitioning() {
                    let hdmi_id = if !a.cfg.surround_out.is_empty() {
                        a.cfg.surround_out.clone()
                    } else {
                        crate::sys::audio::devices(false)
                            .into_iter()
                            .find(|d| {
                                let nl = d.name.to_ascii_lowercase();
                                !nl.contains("cable")
                                    && (nl.contains("hdmi")
                                        || nl.contains("avr")
                                        || nl.contains("denon")
                                        || nl.contains("lg")
                                        || nl.contains("samsung")
                                        || nl.contains("sony"))
                            })
                            .map(|d| d.id)
                            .unwrap_or_default()
                    };
                    if hdmi_id.is_empty() {
                        a.toast.info("Escolha a saída HDMI do Surround no Prisma");
                    } else {
                        let (eq_name, eq_prof) =
                            crate::sys::surround::resolve_eq_for_app(a, &hdmi_id);
                        crate::sys::surround::start_async(
                            hdmi_id,
                            a.cfg.surround_eq,
                            a.cfg.surround_rear_db,
                            eq_name,
                            eq_prof,
                            hwnd_raw,
                        );
                    }
                }
            });
            LRESULT(0)
        }
        WM_CONTROL_VDD_TOGGLE => {
            if !CONTROL_VDD_BUSY.swap(true, std::sync::atomic::Ordering::AcqRel) {
                let _ = std::thread::Builder::new()
                    .name("prisma-hub-vdd".into())
                    .spawn(|| {
                        let was_active = {
                            let mut g = CONTROL_VDD_GUARD
                                .lock()
                                .unwrap_or_else(|e| e.into_inner());
                            let taken = g.take().is_some();
                            if !taken && crate::sys::vdd::monitor().is_some() {
                                crate::sys::vdd::restore();
                                true
                            } else {
                                taken
                            }
                        };
                        if !was_active {
                            if crate::sys::vdd::present() {
                                let vdd = crate::sys::vdd::Virtual::start(
                                    1920, 1080, 60, false, false,
                                );
                                if let Some(v) = vdd {
                                    let mut g = CONTROL_VDD_GUARD
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner());
                                    *g = Some(v);
                                }
                            }
                        }
                        CONTROL_VDD_BUSY.store(false, std::sync::atomic::Ordering::Release);
                    });
            }
            LRESULT(0)
        }
        WM_UPDATED => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_TIMER => {
            with(|a| {
                if w.0 == TIMER_METER {
                    a.meter_paint();
                } else if w.0 == TIMER_ROOM {
                    if a.on(Page::Share) {
                        a.room_watch();
                    } else if crate::capture::set_sharing(false) {
                        a.sync_capture_overlays();
                    }
                    if a.on(Page::Copies) {
                        crate::pages::copies::tick(a);
                    }
                    if a.on(Page::Backup) {
                        crate::pages::backup_saves::tick(a);
                    }
                    if a.page == Page::Backup {
                        a.invalidate();
                    }
                    if a.on(Page::Updates) {
                        crate::pages::updates::tick(a);
                    }
                    if a.on(Page::Reminders) {
                        crate::reminders::notify::drain_closed();
                        crate::reminders::tick(&mut a.toast);
                        if a.page == Page::Reminders && a.rm.rev != crate::reminders::revision() {
                            a.invalidate();
                        }
                    }
                    if a.on(Page::Diag) {
                        crate::pages::diag::tick(a);
                    }
                    if a.on(Page::Nvidia) {
                        crate::pages::nvidia::tick(a);
                    }
                    crate::pages::downloads::tick(a);
                    if a.page == Page::Downloads && a.dl.rev != crate::downloads::revision() {
                        a.invalidate();
                    }
                } else if w.0 == TIMER_PADS {
                    if a.page == Page::Controllers && a.main.is_some() {
                        crate::pages::controllers::tick(a);
                        a.invalidate();
                    } else {
                        crate::sys::pads::set_live(false);
                        crate::sys::remap::preview_clear();
                        let _ = KillTimer(Some(a.hub), TIMER_PADS);
                    }
                } else if w.0 == TIMER_SHARE {
                    if a.page == Page::Share && a.main.is_some() {
                        crate::pages::share::tick(a);
                        a.invalidate();
                    } else {
                        let _ = KillTimer(Some(a.hub), TIMER_SHARE);
                    }
                } else if w.0 == TIMER_MACRO {
                    a.macro_tick();
                } else if w.0 == TIMER_FS_CLIP {
                    let fg = unsafe { GetForegroundWindow() };
                    a.full.check_cursor_clip(fg);
                    a.sync_fs_clip_timer();
                } else {
                    a.hud_update();
                }
            });
            LRESULT(0)
        }
        WM_TRAY => {
            match l.0 as u32 {
                WM_LBUTTONUP => {
                    with(|a| a.show_main());
                }
                WM_RBUTTONUP => {
                    // Solta o `RefMut` de `APP` antes de `TrackPopupMenu`, para `WM_TICK`, `prisma-link`,
                    // `WM_HOTKEY` e `WM_PAINT` continuarem rodando enquanto o menu está aberto.
                    if let Some((hub, widget_on, widget_vis, opt_on, cap_on, sur_show, sur_on)) = with(|a| a.tray_spec()) {
                        if let Ok(menu) = CreatePopupMenu() {
                            let item = |s: &str| HSTRING::from(crate::i18n::tr(s).as_ref());
                            let _ = AppendMenuW(menu, MF_STRING, TRAY_OPEN as usize, &item("Abrir o Prisma"));
                            if widget_on {
                                let flag = if widget_vis { MF_CHECKED } else { MF_UNCHECKED };
                                let _ = AppendMenuW(menu, MF_STRING | flag, TRAY_WIDGET as usize, w!("Widget"));
                            }
                            if sur_show {
                                let flag = if sur_on { MF_CHECKED } else { MF_UNCHECKED };
                                let _ = AppendMenuW(menu, MF_STRING | flag, TRAY_SURROUND as usize, &item("Surround DTS 5.1"));
                            }
                            if opt_on {
                                let _ = AppendMenuW(menu, MF_STRING, TRAY_OPT as usize, &item("Otimizar agora"));
                            }
                            if cap_on {
                                let _ = AppendMenuW(menu, MF_STRING, TRAY_SHOT as usize, &item("Tirar foto da área"));
                            }
                            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
                            let _ = AppendMenuW(menu, MF_STRING, TRAY_EXIT as usize, &item("Sair"));
                            let mut p = POINT::default();
                            let _ = GetCursorPos(&mut p);
                            let _ = SetForegroundWindow(hub);
                            let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY, p.x, p.y, None, hub, None);
                            let _ = DestroyMenu(menu);
                            if cmd.0 != 0 {
                                with(|a| a.run_tray_cmd(cmd.0 as u32));
                            }
                        }
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        _ => crate::app_dialogs::handle(h, m, w, l).unwrap_or_else(|| DefWindowProcW(h, m, w, l)),
    }
}

/// Mouse ou teclado de verdade (sem a marca do Prisma): some o anel e a faixa do controle. O anel do
/// teclado só some com o mouse (`mouse`), porque a própria tecla o acende.
fn pad_off(a: &mut App, mouse: bool) {
    if unsafe { GetMessageExtraInfo() }.0 as usize == crate::sys::remap::MARK {
        return;
    }
    if a.main.as_mut().is_some_and(|mw| std::mem::take(&mut mw.ui.pad) | (mouse && std::mem::take(&mut mw.ui.keys))) {
        a.invalidate();
    }
}

/// Leva o cursor ao ponto `xy` da janela (em px sem escala), com a marca do Prisma.
fn cursor_to(m: &MainWin, (x, y): (f32, f32)) {
    let mut p = POINT { x: (x * m.scale) as i32, y: ((y + m.ui.top) * m.scale) as i32 };
    unsafe {
        let _ = ClientToScreen(m.hwnd, &mut p);
    }
    crate::sys::nav::point_to(p.x, p.y);
}

fn mouse_xy(a: &mut App, l: LPARAM) {
    if let Some(mw) = &mut a.main {
        let (x, y) = ((l.0 & 0xffff) as i16 as f32, ((l.0 >> 16) & 0xffff) as i16 as f32);
        mw.ui.mx = x / mw.scale;
        mw.ui.my = y / mw.scale - mw.ui.top;
    }
}

/// Tecla que as listas com campo de busca usam. Devolve true se guardou.
/// Guarda a tecla com Ctrl (1) e Shift (2).
fn nav_key(ui: &mut UiState, vk: u32) -> bool {
    let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
    let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
    if matches!(vk, 0x26 | 0x28 | 0x21 | 0x22 | 0x0D | 0x1B | 0x09) || (vk == 0x43 && ctrl) {
        ui.nav.push((vk, ctrl as u8 | (shift as u8) << 1));
        return true;
    }
    false
}

/// Caractere digitado num campo de texto: Backspace, Ctrl+Backspace e Ctrl+V incluídos.
fn typed_char(ui: &mut UiState, owner: HWND, c: u32) {
    match c {
        8 => ui.backspace += 1,
        127 => ui.kill_word += 1,
        22 => {
            if let Some(t) = crate::capture::clipboard_text(owner) {
                ui.typed.push_str(&t);
            }
        }
        c if c >= 32 => ui.typed.extend(char::from_u32(c)),
        _ => {}
    }
}

/// Grossura da borda de redimensionar da janela, em px.
unsafe fn frame_px(h: HWND) -> i32 {
    let dpi = GetDpiForWindow(h);
    GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
}

unsafe fn dark_caption(h: HWND) {
    let dark: BOOL = true.into();
    let _ = DwmSetWindowAttribute(h, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as _, 4);
    let cap: u32 = 0x001f1713;
    let _ = DwmSetWindowAttribute(h, DWMWA_CAPTION_COLOR, &cap as *const _ as _, 4);
    let round: u32 = 2;
    let _ = DwmSetWindowAttribute(h, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as _, 4);
    let border: u32 = 0x0046352d;
    let _ = DwmSetWindowAttribute(h, DWMWA_BORDER_COLOR, &border as *const _ as _, 4);
}

fn find_mouse(a: &mut App, l: LPARAM) {
    if let Some(p) = &mut a.find_win {
        p.ui.mx = (l.0 & 0xffff) as i16 as f32 / p.scale;
        p.ui.my = ((l.0 >> 16) & 0xffff) as i16 as f32 / p.scale;
    }
}

/// Janelinha de pesquisa: some ao perder o foco ou com Esc.
unsafe extern "system" fn find_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let r = with(|a| {
        let inval = |a: &App| {
            if let Some(f) = &a.find_win {
                let _ = InvalidateRect(Some(f.hwnd), None, false);
            }
        };
        match m {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(h, &mut ps);
                a.paint_find(hdc, ps.rcPaint);
                let _ = EndPaint(h, &ps);
                Some(0)
            }
            WM_ERASEBKGND => Some(1),
            WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONUP => {
                find_mouse(a, l);
                if let Some(p) = &mut a.find_win {
                    match m {
                        WM_LBUTTONDOWN => {
                            p.ui.down = true;
                            p.ui.pressed = true;
                            SetCapture(h);
                        }
                        WM_LBUTTONUP => {
                            p.ui.down = false;
                            p.ui.released = true;
                            let _ = ReleaseCapture();
                        }
                        WM_RBUTTONUP => p.ui.right_released = true,
                        _ => {}
                    }
                }
                inval(a);
                Some(0)
            }
            WM_MOUSEWHEEL => {
                if let Some(p) = &mut a.find_win {
                    p.ui.wheel += ((w.0 >> 16) & 0xffff) as i16 as f32 / 120.0;
                }
                inval(a);
                Some(0)
            }
            WM_KEYDOWN if w.0 == 0x1B => {
                a.close_find();
                Some(0)
            }
            WM_KEYDOWN => {
                if let Some(p) = &mut a.find_win {
                    if nav_key(&mut p.ui, w.0 as u32) {
                        inval(a);
                    }
                }
                Some(0)
            }
            WM_CHAR => {
                if let Some(p) = &mut a.find_win {
                    typed_char(&mut p.ui, h, w.0 as u32);
                }
                inval(a);
                Some(0)
            }
            WM_ACTIVATE if (w.0 & 0xffff) == 0 => {
                let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
                Some(0)
            }
            WM_CLOSE => {
                a.close_find();
                Some(0)
            }
            _ => None,
        }
    })
    .flatten();
    match r {
        Some(v) => LRESULT(v),
        None => DefWindowProcW(h, m, w, l),
    }
}

fn picker_mouse(a: &mut App, l: LPARAM) {
    if let Some(p) = &mut a.pick_win {
        p.ui.mx = (l.0 & 0xffff) as i16 as f32 / p.scale;
        p.ui.my = ((l.0 >> 16) & 0xffff) as i16 as f32 / p.scale;
    }
}

unsafe extern "system" fn picker_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let r = with(|a| {
        match m {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(h, &mut ps);
                a.paint_picker(hdc, ps.rcPaint);
                let _ = EndPaint(h, &ps);
                Some(0)
            }
            WM_ERASEBKGND => Some(1),
            WM_SIZE => {
                if let Some(p) = &mut a.pick_win {
                    let (pw, ph) = ((l.0 & 0xffff) as u32, ((l.0 >> 16) & 0xffff) as u32);
                    if w.0 == SIZE_MINIMIZED as usize || pw == 0 || ph == 0 {
                        p.rt.release_buffer();
                        p.ui.clear_icons();
                    } else {
                        let _ = p.rt.resize(pw, ph);
                        p.w = pw as f32 / p.scale;
                        p.h = ph as f32 / p.scale;
                    }
                }
                Some(0)
            }
            WM_DPICHANGED => {
                let dpi = (w.0 & 0xffff) as u32;
                let rc = &*(l.0 as *const RECT);
                if let Some(p) = &mut a.pick_win {
                    p.scale = dpi as f32 / 96.0;
                    p.rt.set_dpi(dpi as f32);
                }
                let _ = SetWindowPos(h, None, rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top, SWP_NOZORDER | SWP_NOACTIVATE);
                Some(0)
            }
            WM_GETMINMAXINFO => {
                let mi = &mut *(l.0 as *mut MINMAXINFO);
                let s = GetDpiForWindow(h) as f32 / 96.0;
                mi.ptMinTrackSize.x = (PICKER_MIN.0 * s) as i32;
                mi.ptMinTrackSize.y = (PICKER_MIN.1 * s) as i32;
                Some(0)
            }
            WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP => {
                picker_mouse(a, l);
                if let Some(p) = &mut a.pick_win {
                    if m == WM_LBUTTONDOWN {
                        p.ui.down = true;
                        p.ui.pressed = true;
                        SetCapture(h);
                    } else if m == WM_LBUTTONUP {
                        p.ui.down = false;
                        p.ui.released = true;
                        let _ = ReleaseCapture();
                    }
                }
                a.invalidate_picker();
                Some(0)
            }
            WM_MOUSEWHEEL => {
                if let Some(p) = &mut a.pick_win {
                    p.ui.wheel += ((w.0 >> 16) & 0xffff) as i16 as f32 / 120.0;
                }
                a.invalidate_picker();
                Some(0)
            }
            WM_KEYDOWN => {
                let vk = w.0 as u32;
                if vk == 0x1B {
                    let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
                    Some(0)
                } else {
                    let handled = if let Some(p) = &mut a.pick_win {
                        if matches!(vk, 0x23 | 0x24) {
                            p.ui.nav.push((vk, 0));
                            true
                        } else {
                            nav_key(&mut p.ui, vk)
                        }
                    } else {
                        false
                    };
                    if handled {
                        a.invalidate_picker();
                        Some(0)
                    } else {
                        None
                    }
                }
            }
            WM_CHAR => {
                if let Some(p) = &mut a.pick_win {
                    if p.ui.focus != 0 {
                        typed_char(&mut p.ui, h, w.0 as u32);
                    }
                }
                a.invalidate_picker();
                Some(0)
            }
            WM_DESTROY => {
                a.pick_win = None;
                a.close_picker();
                Some(0)
            }
            _ => None,
        }
    });
    match r.flatten() {
        Some(v) => LRESULT(v),
        None => DefWindowProcW(h, m, w, l),
    }
}

unsafe extern "system" fn main_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // Vem também durante o desenho, quando o estado está ocupado.
    if m == WM_CTLCOLOREDIT {
        return crate::ui::edit::paint_colors(HDC(w.0 as *mut _));
    }
    // Narrador: pode chegar no meio do desenho, então não passa pelo estado do app.
    if m == WM_GETOBJECT {
        if let Some(r) = crate::ui::a11y::answer(h, w, l) {
            return r;
        }
    }
    // Sem a barra de título do Windows: a janela toda é da página, menos as bordas de redimensionar
    // dos lados e de baixo. Maximizada, o Windows põe a janela além da tela pela grossura da borda,
    // então o topo desce o mesmo tanto. Fora do estado: chega dentro do `show_main`.
    if m == WM_NCCALCSIZE && w.0 != 0 {
        let p = &mut *(l.0 as *mut NCCALCSIZE_PARAMS);
        let top = p.rgrc[0].top;
        let r = DefWindowProcW(h, m, w, l);
        p.rgrc[0].top = top + if IsZoomed(h).as_bool() { frame_px(h) } else { 0 };
        return r;
    }
    // Menu Completo de volta: a janela mais estreita que o mínimo dele cresce até o mínimo. Fora do
    // estado, porque o `SetWindowPos` manda WM_SIZE na hora.
    if m == WM_SIDE_FULL {
        let mut wr = RECT::default();
        if !IsZoomed(h).as_bool() && GetWindowRect(h, &mut wr).is_ok() {
            let (min_w, _) = min_track(h, false);
            if wr.right - wr.left < min_w {
                let wa = work_area_of(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST));
                let x = wr.left.min(wa.right - min_w).max(wa.left);
                let _ = SetWindowPos(h, None, x, wr.top, min_w, wr.bottom - wr.top, SWP_NOZORDER | SWP_NOACTIVATE);
            }
        }
        return LRESULT(0);
    }
    let r = with(|a| {
        match m {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(h, &mut ps);
                a.paint(hdc, ps.rcPaint);
                let _ = EndPaint(h, &ps);
                Some(0)
            }
            WM_TIMER if w.0 == TIMER_ANIM => {
                let _ = KillTimer(Some(h), TIMER_ANIM);
                a.invalidate();
                Some(0)
            }
            WM_ERASEBKGND => Some(1),
            WM_NCHITTEST => {
                let d = DefWindowProcW(h, m, w, l);
                if d.0 != HTCLIENT as isize {
                    return Some(d.0);
                }
                let mw = a.main.as_ref()?;
                let mut p = POINT { x: (l.0 & 0xffff) as i16 as i32, y: ((l.0 >> 16) & 0xffff) as i16 as i32 };
                let _ = ScreenToClient(h, &mut p);
                let (x, y) = (p.x as f32 / mw.scale, p.y as f32 / mw.scale - mw.ui.top);
                // A borda de cima, que a barra do Prisma cobre, continua redimensionando.
                let edge = frame_px(h);
                if !IsZoomed(h).as_bool() && p.y < edge {
                    let w_px = (mw.w * mw.scale) as i32;
                    let hit = if p.x < edge * 2 {
                        HTTOPLEFT
                    } else if p.x >= w_px - edge * 2 {
                        HTTOPRIGHT
                    } else {
                        HTTOP
                    };
                    return Some(hit as isize);
                }
                if let Some(i) = pages::caption_button(mw.w, x, y) {
                    return Some([HTMINBUTTON, HTMAXBUTTON, HTCLOSE][i] as isize);
                }
                let free = y < 0.0 && !a.title_hot.iter().any(|r| r.contains(x, y));
                Some((if free { HTCAPTION } else { HTCLIENT }) as isize)
            }
            // O mouse sobre a barra de título também acende os botões dela.
            WM_NCMOUSEMOVE => {
                if let Some(mw) = &mut a.main {
                    let mut p = POINT { x: (l.0 & 0xffff) as i16 as i32, y: ((l.0 >> 16) & 0xffff) as i16 as i32 };
                    let _ = ScreenToClient(h, &mut p);
                    mw.ui.mx = p.x as f32 / mw.scale;
                    mw.ui.my = p.y as f32 / mw.scale - mw.ui.top;
                }
                // Avisa quando o mouse sai pela barra: o botão de fechar não fica aceso.
                let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE | TME_NONCLIENT, hwndTrack: h, dwHoverTime: 0 };
                let _ = TrackMouseEvent(&mut t);
                a.invalidate();
                None
            }
            WM_NCMOUSELEAVE => {
                // Também chega ao passar da barra para a página: aí o WM_MOUSEMOVE já cuida.
                let mut p = POINT::default();
                let _ = GetCursorPos(&mut p);
                if WindowFromPoint(p) == h {
                    return None;
                }
                if let Some(mw) = &mut a.main {
                    mw.ui.mx = -1.0;
                    mw.ui.my = -1.0e4;
                }
                a.invalidate();
                None
            }
            // Minimizar, maximizar e fechar são desenhados pelo Prisma: o Windows não pode pintar os dele.
            WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if matches!(w.0 as u32, HTMINBUTTON | HTMAXBUTTON | HTCLOSE) => Some(0),
            WM_NCLBUTTONUP if matches!(w.0 as u32, HTMINBUTTON | HTMAXBUTTON | HTCLOSE) => {
                let cmd = match w.0 as u32 {
                    HTMINBUTTON => SC_MINIMIZE,
                    HTMAXBUTTON if IsZoomed(h).as_bool() => SC_RESTORE,
                    HTMAXBUTTON => SC_MAXIMIZE,
                    _ => SC_CLOSE,
                };
                // Postado: o fechar passa pelo WM_DESTROY, que precisa do estado livre.
                let _ = PostMessageW(Some(h), WM_SYSCOMMAND, WPARAM(cmd as usize), LPARAM(0));
                Some(0)
            }
            WM_SIZE => {
                if let Some(mw) = &mut a.main {
                    let (pw, ph) = ((l.0 & 0xffff) as u32, ((l.0 >> 16) & 0xffff) as u32);
                    if w.0 == SIZE_MINIMIZED as usize || pw == 0 || ph == 0 {
                        mw.rt.release_buffer();
                        mw.ui.clear_icons();
                        let me = windows::Win32::System::Threading::GetCurrentProcess();
                        let _ = windows::Win32::System::Memory::SetProcessWorkingSetSizeEx(me, usize::MAX, usize::MAX, Default::default());
                    } else {
                        let _ = mw.rt.resize(pw, ph);
                        mw.w = pw as f32 / mw.scale;
                        mw.h = ph as f32 / mw.scale;
                    }
                }
                Some(0)
            }
            WM_DPICHANGED => {
                let dpi = (w.0 & 0xffff) as u32;
                let rc = &*(l.0 as *const RECT);
                if let Some(mw) = &mut a.main {
                    mw.scale = dpi as f32 / 96.0;
                    mw.rt.set_dpi(dpi as f32);
                }
                let _ = SetWindowPos(
                    h,
                    None,
                    rc.left,
                    rc.top,
                    rc.right - rc.left,
                    rc.bottom - rc.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                Some(0)
            }
            WM_GETMINMAXINFO => {
                let mi = &mut *(l.0 as *mut MINMAXINFO);
                (mi.ptMinTrackSize.x, mi.ptMinTrackSize.y) = min_track(h, a.cfg.side_compact);
                Some(0)
            }
            WM_MOUSEMOVE => {
                let before = a.main.as_ref().map(|mw| (mw.ui.mx, mw.ui.my));
                mouse_xy(a, l);
                // Mexer no mouse de verdade esconde as dicas do controle; o Windows repete a posição às vezes.
                if before != a.main.as_ref().map(|mw| (mw.ui.mx, mw.ui.my)) {
                    pad_off(a, true);
                }
                a.invalidate();
                Some(0)
            }
            WM_LBUTTONDOWN => {
                pad_off(a, true);
                mouse_xy(a, l);
                if let Some(mw) = &mut a.main {
                    mw.ui.down = true;
                    mw.ui.pressed = true;
                }
                SetCapture(h);
                a.invalidate();
                Some(0)
            }
            WM_LBUTTONUP => {
                mouse_xy(a, l);
                if let Some(mw) = &mut a.main {
                    mw.ui.down = false;
                    mw.ui.released = true;
                }
                let _ = ReleaseCapture();
                a.invalidate();
                Some(0)
            }
            WM_RBUTTONUP => {
                pad_off(a, true);
                mouse_xy(a, l);
                if let Some(mw) = &mut a.main {
                    mw.ui.right_released = true;
                }
                a.invalidate();
                Some(0)
            }
            WM_MBUTTONUP => {
                mouse_xy(a, l);
                if let Some(mw) = &mut a.main {
                    mw.ui.middle_released = true;
                }
                a.invalidate();
                Some(0)
            }
            WM_MOUSEWHEEL => {
                let d = ((w.0 >> 16) & 0xffff) as i16 as f32 / 120.0;
                pad_off(a, true);
                if let Some(mw) = &mut a.main {
                    // Shift+roda rola para os lados (roda para cima vai à esquerda).
                    if GetKeyState(VK_SHIFT.0 as i32) < 0 {
                        mw.ui.hwheel -= d;
                    } else {
                        mw.ui.wheel += d;
                    }
                }
                a.invalidate();
                Some(0)
            }
            // A roda de lado do mouse: positivo é para a direita.
            WM_MOUSEHWHEEL => {
                let d = ((w.0 >> 16) & 0xffff) as i16 as f32 / 120.0;
                pad_off(a, true);
                if let Some(mw) = &mut a.main {
                    mw.ui.hwheel += d;
                }
                a.invalidate();
                Some(0)
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                pad_off(a, false);
                a.on_key(w.0 as u32);
                None
            }
            // O Windows só entrega a tecla Print Screen ao soltar.
            WM_KEYUP | WM_SYSKEYUP if w.0 == 0x2C => {
                a.on_key(0x2C);
                None
            }
            WM_CHAR => {
                if let Some(mw) = &mut a.main {
                    if mw.ui.focus != 0 {
                        typed_char(&mut mw.ui, h, w.0 as u32);
                    }
                }
                a.invalidate();
                Some(0)
            }
            // A caixa de texto avisa cada mudança: o botão de enviar depende dela.
            WM_COMMAND if (w.0 >> 16) as u32 == EN_CHANGE => {
                a.invalidate();
                Some(0)
            }
            WM_DESTROY => {
                crate::sys::nav::set_window(0);
                a.report.window_closed();
                a.palette.close();
                crate::pages::report::clear_render_caches();
                a.main = None;
                if a.ui_capturing {
                    a.ui_capturing = false;
                    a.sync_hotkey_pause();
                }
                a.refreshed_page = None;
                a.sessions.clear();
                a.exe_paths.clear();
                a.disks = Vec::new();
                a.nets = Vec::new();
                a.disk_load = None;
                a.scan_progress.cancel.store(true, Ordering::Relaxed);
                *a.scan.lock().unwrap_or_else(|e| e.into_inner()) = None;
                a.scan_at = None;
                a.boot_items = Vec::new();
                a.services = Vec::new();
                if !a.un_review {
                    a.programs = Vec::new();
                }
                a.exe_names.clear();
                a.guide = None;
                monitor::FAST.store(false, Ordering::Relaxed);
                monitor::DETAIL.store(false, Ordering::Relaxed);
                monitor::PERF.store(a.perf_always(), Ordering::Relaxed);
                monitor::WIDGET_PREVIEW.store(false, Ordering::Relaxed);
                a.cfg.save();
                let me = windows::Win32::System::Threading::GetCurrentProcess();
                let _ = windows::Win32::System::Memory::SetProcessWorkingSetSizeEx(me, usize::MAX, usize::MAX, Default::default());
                Some(0)
            }
            _ => None,
        }
    });
    match r.flatten() {
        Some(v) => LRESULT(v),
        None => DefWindowProcW(h, m, w, l),
    }
}


/// Posição e tamanho da janela no centro da área livre, encolhida para caber com uma margem.
fn centered(wa: RECT, want_w: i32, want_h: i32, margin: i32) -> (i32, i32, i32, i32) {
    let (aw, ah) = (wa.right - wa.left, wa.bottom - wa.top);
    let w = want_w.min(aw - 2 * margin).max(1);
    let h = want_h.min(ah - 2 * margin).max(1);
    (wa.left + (aw - w) / 2, wa.top + (ah - h) / 2, w, h)
}

/// O resultado de uma leitura em segundo plano, se já chegou; ao pegar, a leitura deixa de existir.
fn take_ready<T>(load: &mut Option<Arc<Mutex<Option<T>>>>) -> Option<T> {
    let got = load.as_ref()?.lock().unwrap_or_else(|e| e.into_inner()).take();
    if got.is_some() {
        *load = None;
    }
    got
}

#[cfg(test)]
mod window_tests {
    use super::*;

    #[test]
    fn take_ready_ends_the_load_only_when_it_arrives() {
        let mut load: Option<Arc<Mutex<Option<u8>>>> = None;
        assert_eq!(take_ready(&mut load), None);
        let slot = Arc::new(Mutex::new(None));
        load = Some(slot.clone());
        assert_eq!(take_ready(&mut load), None);
        assert!(load.is_some(), "ainda lendo: continua o carregamento");
        *slot.lock().unwrap() = Some(7);
        assert_eq!(take_ready(&mut load), Some(7));
        assert!(load.is_none(), "chegou: o carregamento acaba");
    }

    #[test]
    fn remote_window_frees_hotkeys() {
        assert!(remote_window("PrismaAssistir", "prisma.exe"));
        assert!(remote_window("PrismaAssistirMenu", "prisma.exe"));
        assert!(remote_window("", "parsecd.exe"));
        assert!(remote_window("", "MSTSC.EXE"));
        assert!(!remote_window("PrismaMain", "prisma.exe"));
        assert!(!remote_window("", "notepad.exe"));
        assert_ne!(crate::sys::copy::FALLBACK_MARK, 0);
    }

    #[test]
    fn retries_only_failed_hotkeys() {
        let (f, g) = (Hotkey::new(3, 0x46), Hotkey::new(3, 0x47));
        let list = [(HK_FULL, f, "Fullscreenizer", true), (HK_FIND, g, "Busca", true), (HK_WIDGET, Hotkey::default(), "Widget", true)];
        assert!(hk_to_retry(&list, &[]).is_empty());
        let r = hk_to_retry(&list, &[hk_error("Busca", g), hk_error("Widget", Hotkey::default())]);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].0, HK_FIND);
        // Combinação trocada depois do erro: o erro velho não vale para a nova.
        assert!(hk_to_retry(&[(HK_FIND, f, "Busca", true)], &[hk_error("Busca", g)]).is_empty());
    }

    #[test]
    fn hotkey_conflict_between_functions() {
        let f = Hotkey::new(3, 0x46);
        let old = [(HK_FULL, f), (HK_FIND, Hotkey::new(3, 0x20)), (HK_WIDGET, Hotkey::default())];
        // Nada mudou, ou a primeira leitura: sem pergunta, mesmo com repetição já gravada.
        assert_eq!(hk_conflict(&old, &old), None);
        assert_eq!(hk_conflict(&[], &[(HK_FULL, f), (HK_FIND, f)]), None);
        // A Busca ganhou a combinação do Fullscreenizer; o campo vazio que ganha também conta.
        assert_eq!(hk_conflict(&old, &[(HK_FULL, f), (HK_FIND, f), (HK_WIDGET, Hotkey::default())]), Some((HK_FIND, HK_FULL)));
        assert_eq!(hk_conflict(&old, &[(HK_FULL, f), (HK_FIND, Hotkey::new(3, 0x20)), (HK_WIDGET, f)]), Some((HK_WIDGET, HK_FULL)));
        // Combinação nova e livre, ou campo apagado: sem pergunta.
        assert_eq!(hk_conflict(&old, &[(HK_FULL, f), (HK_FIND, Hotkey::new(3, 0x47)), (HK_WIDGET, Hotkey::default())]), None);
        assert_eq!(hk_conflict(&old, &[(HK_FULL, Hotkey::default()), (HK_FIND, Hotkey::new(3, 0x20)), (HK_WIDGET, Hotkey::default())]), None);
        // Linha nova da página Atalhos (fora do registro anterior) com a combinação do Fullscreenizer.
        let run = [(HK_FULL, f), (HK_FIND, Hotkey::new(3, 0x20)), (HK_WIDGET, Hotkey::default()), (HK_RUN, f)];
        assert_eq!(hk_conflict(&old, &run), Some((HK_RUN, HK_FULL)));
        // O liga/desliga do shader aparece quando o primeiro perfil liga: pega a tecla de um programa da página Atalhos.
        let spotify = Hotkey::new(3, 0x53);
        assert_eq!(hk_conflict(&[(HK_RUN, spotify)], &[(HK_RUN, spotify), (HK_SHADER, spotify)]), Some((HK_SHADER, HK_RUN)));
        assert_eq!(hk_place_page(HK_RUN), "Atalhos");
        assert_eq!(hk_place_page(HK_SHOW), "Configurações");
        assert_eq!(hk_place_page(HK_OPT), "Configurações");
        assert_eq!(hk_place_page(HK_LOG), "Medidor");
        assert_eq!(hk_place_page(crate::shell::win_shortcuts::HK_SHELL_BASE), "Prisma Shell");
        assert_eq!(hk_page(crate::shell::win_shortcuts::HK_SHELL_BASE), Page::Shell);
        assert_eq!(hk_place_page(HK_SND + 3), "Som");
        // Volume não tem campo próprio: fica fora.
        let list = [(HK_VOL_UP, f, "", false), (HK_FULL, f, "", true)];
        assert_eq!(hk_keys(&list), vec![(HK_FULL, f)]);
    }

    /// Resoluções comuns com a barra de tarefas embaixo (48 px a 100%) e escalas usuais.
    #[test]
    fn main_window_fits_and_centers() {
        for (sw, sh, scale) in [(1280, 720, 1.0), (1366, 768, 1.0), (1600, 900, 1.0), (1920, 1080, 1.0), (1920, 1080, 1.25), (1920, 1080, 1.5), (2560, 1080, 1.0), (2560, 1440, 1.0), (2560, 1440, 1.25), (3440, 1440, 1.0), (3840, 2160, 1.5), (3840, 2160, 2.0)] {
            let bar = (48.0 * scale) as i32;
            let wa = RECT { left: 0, top: 0, right: sw, bottom: sh - bar };
            // Tamanho pedido com a moldura do Windows, como no programa.
            let (want_w, want_h) = ((1280.0 * scale) as i32 + 16, (820.0 * scale) as i32 + 39);
            let (x, y, w, h) = centered(wa, want_w, want_h, (16.0 * scale) as i32);
            assert!(x >= wa.left && y >= wa.top && x + w <= wa.right && y + h <= wa.bottom, "{sw}x{sh} a {scale}: {x},{y} {w}x{h}");
            assert!(((x - wa.left) - (wa.right - x - w)).abs() <= 1 && ((y - wa.top) - (wa.bottom - y - h)).abs() <= 1, "{sw}x{sh} a {scale}: fora do centro");
        }
        // Segunda tela à esquerda, com coordenadas negativas.
        let (x, _, w, _) = centered(RECT { left: -1920, top: 0, right: 0, bottom: 1032 }, 1296, 859, 16);
        assert!(x >= -1920 && x + w <= 0);
    }

    #[test]
    fn print_screen_always_uses_hook_only() {
        let prtsc = Hotkey::new(0, VK_SNAPSHOT.0 as u32);
        let alt_prtsc = Hotkey::new(MOD_ALT, VK_SNAPSHOT.0 as u32);
        let m_hk = Hotkey::new(MOD_CTRL | MOD_ALT, b'M' as u32);
        assert!(uses_hook_only(prtsc));
        assert!(uses_hook_only(alt_prtsc));
        assert!(!uses_hook_only(Hotkey::new(3, 0x41)));
        assert!(!should_hook_key(HK_SHADER_MENU, m_hk));
        assert!(should_hook_key(HK_SHADER_MENU, prtsc));
        assert!(should_hook_key(HK_FULL, Hotkey::new(MOD_CTRL | MOD_ALT, b'F' as u32)));
        assert!(should_hook_key(HK_VOL_UP, Hotkey::new(MOD_CTRL, VK_VOL_UP)));
        assert!(should_hook_key(HK_SHADER, Hotkey::new(MOD_CTRL | MOD_ALT, b'H' as u32)));
    }

    #[test]
    fn shared_file_notice_keeps_braces_in_names() {
        assert_eq!(
            format_shared_notice("PC-{1}", "arq-{2}.zip", false),
            "PC-{1} compartilhou o arquivo arq-{2}.zip. Deseja baixar?"
        );
        assert_eq!(
            format_shared_notice("Host", "Pasta {}", true),
            "Host compartilhou a pasta Pasta {}. Deseja baixar?"
        );
    }

    #[test]
    fn file_notice_queue_dedups_advances_and_clears() {
        let notice = |peer: &str, id: u64, name: &str| crate::stream::files::SharedFileNotice {
            peer_id: peer.into(),
            peer_name: "PC".into(),
            share_id: id,
            name: name.into(),
            is_dir: false,
        };
        let mut cur = None;
        let mut q = std::collections::VecDeque::new();
        assert_eq!(
            sync_file_notices(true, &mut cur, &mut q, vec![notice("a", 1, "um.zip"), notice("a", 1, "um.zip"), notice("a", 2, "dois.zip")]),
            FileNoticeSync::Show
        );
        assert_eq!(q.len(), 2);
        cur = q.pop_front();
        // Mesmo peer/share_id com nome novo (reinício no meio da sessão) entra na fila; duplicata do atual ou da fila é ignorada.
        assert_eq!(
            sync_file_notices(true, &mut cur, &mut q, vec![notice("a", 1, "um.zip"), notice("a", 2, "dois.zip"), notice("a", 1, "novo.zip")]),
            FileNoticeSync::Title
        );
        assert_eq!(q.len(), 2);
        assert_eq!(q.back().unwrap().name, "novo.zip");
        assert_eq!(sync_file_notices(false, &mut cur, &mut q, vec![notice("b", 1, "x.zip")]), FileNoticeSync::Clear);
        assert!(cur.is_none() && q.is_empty());
    }
}

#[derive(Debug, PartialEq, Eq)]
enum FileNoticeSync {
    Keep,
    Show,
    Title,
    Clear,
}

fn sync_file_notices(
    enabled: bool,
    cur: &mut Option<crate::stream::files::SharedFileNotice>,
    queue: &mut std::collections::VecDeque<crate::stream::files::SharedFileNotice>,
    notices: Vec<crate::stream::files::SharedFileNotice>,
) -> FileNoticeSync {
    if !enabled {
        let had = cur.take().is_some() || !queue.is_empty();
        queue.clear();
        return if had { FileNoticeSync::Clear } else { FileNoticeSync::Keep };
    }
    let prev_more = queue.len();
    for n in notices {
        let dup_cur = cur.as_ref().is_some_and(|c| c.peer_id == n.peer_id && c.share_id == n.share_id && c.name == n.name);
        let dup_q = queue.iter().any(|c| c.peer_id == n.peer_id && c.share_id == n.share_id && c.name == n.name);
        if !dup_cur && !dup_q {
            queue.push_back(n);
        }
    }
    if cur.is_none() {
        if queue.is_empty() { FileNoticeSync::Keep } else { FileNoticeSync::Show }
    } else if queue.len() != prev_more {
        FileNoticeSync::Title
    } else {
        FileNoticeSync::Keep
    }
}

fn file_notice_title(is_dir: bool, more: usize) -> String {
    let base = crate::i18n::tr(if is_dir { "Pasta compartilhada" } else { "Arquivo compartilhado" });
    if more > 0 { format!("{base} (+{more})") } else { base.into_owned() }
}

pub fn format_shared_notice(peer: &str, name: &str, is_dir: bool) -> String {
    let tmpl = crate::i18n::tr(if is_dir {
        "{} compartilhou a pasta {}. Deseja baixar?"
    } else {
        "{} compartilhou o arquivo {}. Deseja baixar?"
    });
    let mut parts = tmpl.split("{}");
    let p0 = parts.next().unwrap_or("");
    let p1 = parts.next().unwrap_or(" ");
    let p2 = parts.next().unwrap_or("");
    format!("{p0}{peer}{p1}{name}{p2}")
}

/// Tamanho mínimo da janela principal, em pixels: com o menu Compacto ela fica mais estreita. Nunca
/// passa da área livre da tela, para a janela ainda caber em telas pequenas.
unsafe fn min_track(h: HWND, compact: bool) -> (i32, i32) {
    let s = GetDpiForWindow(h) as f32 / 96.0;
    let wa = work_area_of(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST));
    (((crate::pages::min_width(compact) * s) as i32).min(wa.right - wa.left), ((700.0 * s) as i32).min(wa.bottom - wa.top))
}

/// Área livre do monitor, sem a barra de tarefas.
fn work_area_of(mon: HMONITOR) -> RECT {
    unsafe {
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(mon, &mut mi).as_bool() {
            mi.rcWork
        } else {
            RECT { left: 0, top: 0, right: GetSystemMetrics(SM_CXSCREEN), bottom: GetSystemMetrics(SM_CYSCREEN) }
        }
    }
}

/// Área livre da tela onde está o mouse: a janela abre onde a pessoa está olhando.
fn work_area_at_cursor() -> RECT {
    unsafe {
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        work_area_of(MonitorFromPoint(pt, MONITOR_DEFAULTTOPRIMARY))
    }
}

/// Frequência do monitor arredondada: 119 vira 120 e 59 vira 60.
pub fn native_fps(mon: HMONITOR) -> u32 {
    unsafe {
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        let _ = GetMonitorInfoW(mon, &mut mi as *mut _ as *mut _);
        let mut dm = DEVMODEW { dmSize: std::mem::size_of::<DEVMODEW>() as u16, ..Default::default() };
        let name = PCWSTR(mi.szDevice.as_ptr());
        if EnumDisplaySettingsW(name, ENUM_CURRENT_SETTINGS, &mut dm).as_bool() {
            match dm.dmDisplayFrequency {
                0 | 1 => 60,
                f if (f + 1) % 10 == 0 => f + 1,
                f => f,
            }
        } else {
            60
        }
    }
}

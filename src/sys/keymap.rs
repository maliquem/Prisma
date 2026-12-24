//! Gancho do teclado e do mouse para as ligações de teclado do perfil em uso (`remap::key_event`)
//! e bloqueio opcional de toque acidental na tecla Windows em jogos sem anti-cheat.
//! Só existe enquanto o perfil em uso tem ligação de teclado/mouse ou a proteção da tecla Windows
//! está ligada; em qualquer jogo com anti-cheat, falha fechado sem instalar ganchos globais.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::Mutex;

use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const WM_SYNC: u32 = WM_APP + 1;
/// Marca para eventos reenviados pela proteção da tecla Windows ao detectar combinação `Win+<Tecla>`.
const WIN_GUARD_MARK: usize = 0x5052_5747;
/// Se um `KEYUP` da tecla Windows se perder, não deixa o estado preso.
const WIN_STALE_MS: u32 = 1500;

/// O que o perfil em uso precisa: 1 teclado, 2 mouse, 4 só o relógio (jogo com anti-cheat).
static NEED: AtomicU8 = AtomicU8::new(0);
static WIN_GUARD_ON: AtomicBool = AtomicBool::new(false);
static WIN_GUARD_SUPPRESS: AtomicBool = AtomicBool::new(false);
static WIN_GUARD_PAUSED_AC: AtomicBool = AtomicBool::new(false);
static WIN_GUARD_GAMES: Mutex<Vec<String>> = Mutex::new(Vec::new());
static THREAD: AtomicU32 = AtomicU32::new(0);
static STARTING: AtomicBool = AtomicBool::new(false);
static JOIN: Mutex<Option<std::thread::JoinHandle<()>>> = Mutex::new(None);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WinGuardStatus {
    Off,
    WaitingGame,
    ActiveInGame,
    BlockedAntiCheat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WinGuardAction {
    Pass,
    Swallow,
    ReplayCombo { win_vk: u16, win_scan: u16, key_vk: u16, key_scan: u16, key_ext: bool },
}

#[derive(Default)]
struct WinGuardState {
    pending: Option<(u16, u16, u32)>,
}

impl WinGuardState {
    fn reset(&mut self) {
        self.pending = None;
    }

    fn process(&mut self, vk: u32, scan: u32, ext: bool, down: bool, time_ms: u32) -> WinGuardAction {
        let is_win = vk == VK_LWIN.0 as u32 || vk == VK_RWIN.0 as u32;
        if is_win {
            if down {
                if let Some((pvk, _, t)) = self.pending {
                    if pvk as u32 == vk && time_ms.wrapping_sub(t) <= WIN_STALE_MS {
                        return WinGuardAction::Swallow;
                    }
                }
                self.pending = Some((vk as u16, scan as u16, time_ms));
                return WinGuardAction::Swallow;
            }
            if let Some((pvk, _, t)) = self.pending.take() {
                let fresh = pvk as u32 == vk && time_ms.wrapping_sub(t) <= WIN_STALE_MS;
                return if fresh { WinGuardAction::Swallow } else { WinGuardAction::Pass };
            }
            return WinGuardAction::Pass;
        }

        if down {
            if let Some((win_vk, win_scan, t)) = self.pending.take() {
                if time_ms.wrapping_sub(t) <= WIN_STALE_MS {
                    return WinGuardAction::ReplayCombo {
                        win_vk,
                        win_scan,
                        key_vk: vk as u16,
                        key_scan: scan as u16,
                        key_ext: ext,
                    };
                }
            }
        }
        WinGuardAction::Pass
    }
}

thread_local! {
    static WIN_STATE: RefCell<WinGuardState> = RefCell::new(WinGuardState::default());
}

fn ensure_thread_or_wake(want: bool) {
    let tid = THREAD.load(Ordering::Acquire);
    if tid != 0 {
        unsafe {
            let _ = PostThreadMessageW(tid, WM_SYNC, WPARAM(0), LPARAM(0));
        }
        return;
    }
    if !want || STARTING.swap(true, Ordering::AcqRel) {
        return;
    }
    if let Some(prev) = JOIN.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let _ = prev.join();
    }
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    match std::thread::Builder::new().name("prisma-keymap".into()).spawn(move || run(tx)) {
        Ok(handle) => {
            let _ = rx.recv();
            *JOIN.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle);
            STARTING.store(false, Ordering::Release);
            let tid = THREAD.load(Ordering::Acquire);
            if tid != 0 {
                unsafe {
                    let _ = PostThreadMessageW(tid, WM_SYNC, WPARAM(0), LPARAM(0));
                }
            }
        }
        Err(_) => STARTING.store(false, Ordering::Release),
    }
}

/// Chamado quando o perfil, o mapeamento ou a parada mudam.
/// Preserva os bits de `need` para restaurar os ganchos automaticamente quando o anti-cheat encerrar.
pub fn sync(need: u8) {
    NEED.store(need, Ordering::SeqCst);
    ensure_thread_or_wake(need != 0 || WIN_GUARD_ON.load(Ordering::Acquire));
}

/// Ativa ou desativa a proteção contra toque acidental na tecla Windows em jogos sem anti-cheat.
pub fn set_win_guard(enabled: bool, game_exes: Vec<String>) {
    *WIN_GUARD_GAMES.lock().unwrap_or_else(|e| e.into_inner()) = game_exes;
    WIN_GUARD_ON.store(enabled, Ordering::Release);
    if !enabled {
        WIN_GUARD_SUPPRESS.store(false, Ordering::Release);
        WIN_GUARD_PAUSED_AC.store(false, Ordering::Release);
    }
    ensure_thread_or_wake(enabled || NEED.load(Ordering::Acquire) != 0);
}

/// Desliga todos os ganchos do keymap (incluindo proteção da tecla Windows) e aguarda a thread encerrar.
pub fn stop() {
    NEED.store(0, Ordering::SeqCst);
    WIN_GUARD_ON.store(false, Ordering::Release);
    WIN_GUARD_SUPPRESS.store(false, Ordering::Release);
    WIN_GUARD_PAUSED_AC.store(false, Ordering::Release);
    STARTING.store(false, Ordering::Release);
    let tid = THREAD.swap(0, Ordering::AcqRel);
    if tid != 0 {
        unsafe {
            let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
    if let Some(handle) = JOIN.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let _ = handle.join();
    }
}

/// Status atual da proteção da tecla Windows usando o flag `ac_active` já calculado no frame.
pub fn win_guard_status_with_ac(ac_active: bool) -> WinGuardStatus {
    if !WIN_GUARD_ON.load(Ordering::Acquire) {
        return WinGuardStatus::Off;
    }
    if WIN_GUARD_PAUSED_AC.load(Ordering::Acquire) || ac_active {
        return WinGuardStatus::BlockedAntiCheat;
    }
    if WIN_GUARD_SUPPRESS.load(Ordering::Acquire) {
        WinGuardStatus::ActiveInGame
    } else {
        WinGuardStatus::WaitingGame
    }
}

fn foreground_is_non_ac_game() -> bool {
    let fg = unsafe { GetForegroundWindow() };
    if fg.is_invalid() || fg == unsafe { GetShellWindow() } {
        return false;
    }
    let pid = super::procs::window_pid(fg);
    if pid == 0 || pid == std::process::id() {
        return false;
    }
    let Some(path) = super::procs::image_path(pid) else {
        return false;
    };
    // Fail-closed: nunca ativa em processo com indício de anti-cheat (usa cache de caminho sem repetir fs::read_dir).
    if super::macros::cached_path_anticheat(&path).is_some() {
        return false;
    }
    let exe = super::procs::exe_name(&path);
    let mut games = WIN_GUARD_GAMES.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if games.is_empty() {
        games = super::remap::games();
    }
    super::power::is_game(&exe, &path, super::fullscreen::covers_monitor(fg), &games)
}

unsafe fn send_win_combo_sync(win_vk: u16, win_scan: u16, key_vk: u16, key_scan: u16, key_ext: bool) {
    // Checagem fail-closed lock-free antes de injetar o par [Win DOWN, Tecla DOWN].
    if super::macros::is_anticheat_active() {
        return;
    }
    let key_flags = if key_ext { KEYEVENTF_EXTENDEDKEY } else { KEYBD_EVENT_FLAGS(0) };
    let inputs = [
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(win_vk),
                    wScan: win_scan,
                    dwFlags: KEYEVENTF_EXTENDEDKEY,
                    dwExtraInfo: WIN_GUARD_MARK,
                    ..Default::default()
                },
            },
        },
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(key_vk),
                    wScan: key_scan,
                    dwFlags: key_flags,
                    dwExtraInfo: WIN_GUARD_MARK,
                    ..Default::default()
                },
            },
        },
    ];
    SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
}

unsafe extern "system" fn key_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code >= 0 && code == HC_ACTION as i32 {
        let k = &*(l.0 as *const KBDLLHOOKSTRUCT);
        // O que o Prisma (ou outro programa) manda passa direto.
        if k.flags.0 & LLKHF_INJECTED.0 == 0 && k.dwExtraInfo != WIN_GUARD_MARK && (1..=254).contains(&k.vkCode) {
            let down = matches!(w.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
            if WIN_GUARD_SUPPRESS.load(Ordering::Relaxed) && !super::macros::is_anticheat_active() {
                let ext = (k.flags.0 & LLKHF_EXTENDED.0) != 0;
                let act = WIN_STATE.with(|cell| {
                    let Ok(mut st) = cell.try_borrow_mut() else {
                        return WinGuardAction::Pass;
                    };
                    st.process(k.vkCode, k.scanCode, ext, down, k.time)
                });
                match act {
                    WinGuardAction::Swallow => return LRESULT(1),
                    WinGuardAction::ReplayCombo { win_vk, win_scan, key_vk, key_scan, key_ext } => {
                        // Injeção síncrona garante ordem estrita [Win DOWN, Key DOWN] antes de qualquer KEYUP.
                        send_win_combo_sync(win_vk, win_scan, key_vk, key_scan, key_ext);
                        return LRESULT(1);
                    }
                    WinGuardAction::Pass => {}
                }
            }
            if (NEED.load(Ordering::Relaxed) & 1) != 0 && !super::macros::is_anticheat_active() && super::remap::key_event(k.vkCode as u16, down) {
                return LRESULT(1);
            }
        }
    }
    CallNextHookEx(None, code, w, l)
}

unsafe extern "system" fn mouse_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code >= 0 && code == HC_ACTION as i32 {
        let msg = w.0 as u32;
        // Só o botão do meio e os laterais; movimento e cliques esquerdo/direito passam em < 20 ns.
        if matches!(msg, WM_MBUTTONDOWN | WM_MBUTTONUP | WM_XBUTTONDOWN | WM_XBUTTONUP) {
            let m = &*(l.0 as *const MSLLHOOKSTRUCT);
            if m.flags & LLMHF_INJECTED == 0 && !super::macros::is_anticheat_active() {
                let side = if (m.mouseData >> 16) as u16 == 1 { 5 } else { 6 };
                let (vk, down) = match msg {
                    WM_MBUTTONDOWN => (4, true),
                    WM_MBUTTONUP => (4, false),
                    WM_XBUTTONDOWN => (side, true),
                    _ => (side, false),
                };
                if super::remap::key_event(vk, down) {
                    return LRESULT(1);
                }
            }
        }
    }
    CallNextHookEx(None, code, w, l)
}

/// Thread do gancho: liga e desliga cada gancho instantaneamente via `WM_SYNC`, respeita anti-cheat
/// fail-closed (reavaliando a cada ~480 ms, nunca 33×/s) e sai imediatamente quando nada precisa dela.
fn run(ready: SyncSender<u32>) {
    unsafe {
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
        let my_tid = GetCurrentThreadId();
        THREAD.store(my_tid, Ordering::Release);
        let _ = ready.send(my_tid);
        let mut timer_ms: u32 = if NEED.load(Ordering::SeqCst) != 0 { 30 } else { 480 };
        let mut timer = SetTimer(None, 0, timer_ms, None);
        let inst = GetModuleHandleW(None).unwrap_or_default();
        let (mut kb, mut ms) = (None, None);
        let mut tick_div: u8 = 0;
        let mut need_eval = true;

        loop {
            let need = NEED.load(Ordering::SeqCst);
            let guard_on = WIN_GUARD_ON.load(Ordering::Acquire);
            if need == 0 && !guard_on {
                THREAD.store(0, Ordering::SeqCst);
                if NEED.load(Ordering::SeqCst) == 0 && !WIN_GUARD_ON.load(Ordering::Acquire) {
                    break;
                }
                if STARTING.swap(true, Ordering::SeqCst) {
                    break;
                }
                THREAD.store(my_tid, Ordering::SeqCst);
                STARTING.store(false, Ordering::SeqCst);
                need_eval = true;
                continue;
            }

            let want_ms_period: u32 = if need != 0 { 30 } else { 480 };
            if want_ms_period != timer_ms {
                let _ = KillTimer(None, timer);
                timer = SetTimer(None, 0, want_ms_period, None);
                timer_ms = want_ms_period;
                tick_div = 0;
            }

            if need_eval {
                need_eval = false;
                let ac = super::macros::running_anticheat().is_some();
                WIN_GUARD_PAUSED_AC.store(guard_on && ac, Ordering::Release);
                let fg_game = !ac && guard_on && foreground_is_non_ac_game();
                WIN_GUARD_SUPPRESS.store(fg_game, Ordering::Release);
                if !fg_game {
                    WIN_STATE.with(|cell| cell.borrow_mut().reset());
                }

                let want_kb = !ac && ((need & 1) != 0 || fg_game);
                let want_ms = !ac && (need & 2) != 0;
                match (want_kb, kb) {
                    (true, None) => {
                        kb = SetWindowsHookExW(WH_KEYBOARD_LL, Some(key_hook), Some(inst.into()), 0).ok();
                    }
                    (false, Some(h)) => {
                        let _ = UnhookWindowsHookEx(h);
                        kb = None;
                    }
                    _ => {}
                }
                match (want_ms, ms) {
                    (true, None) => {
                        ms = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), Some(inst.into()), 0).ok();
                    }
                    (false, Some(h)) => {
                        let _ = UnhookWindowsHookEx(h);
                        ms = None;
                    }
                    _ => {}
                }
            }

            if !GetMessageW(&mut msg, None, 0, 0).as_bool() {
                break;
            }
            if msg.hwnd.is_invalid() && msg.message == WM_SYNC {
                need_eval = true;
                continue;
            }
            if msg.message == WM_TIMER {
                if need != 0 {
                    super::remap::key_tick();
                    tick_div = tick_div.wrapping_add(1);
                    if tick_div & 0x0F == 0 {
                        need_eval = true;
                    }
                } else {
                    // Timer já está em 480 ms quando apenas o Win-Key Guard está ligado.
                    need_eval = true;
                }
            }
        }

        for h in [kb, ms].into_iter().flatten() {
            let _ = UnhookWindowsHookEx(h);
        }
        let _ = KillTimer(None, timer);
        let _ = THREAD.compare_exchange(my_tid, 0, Ordering::AcqRel, Ordering::Acquire);
        WIN_GUARD_SUPPRESS.store(false, Ordering::Release);
        WIN_STATE.with(|cell| cell.borrow_mut().reset());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn win_guard_suppresses_bare_tap_and_preserves_combos_and_extended_keys() {
        let mut st = WinGuardState::default();
        // Toque simples em LWIN: engole descida, repetição e subida sem injetar nada.
        assert_eq!(st.process(VK_LWIN.0 as u32, 0x5B, true, true, 100), WinGuardAction::Swallow);
        assert_eq!(st.process(VK_LWIN.0 as u32, 0x5B, true, true, 200), WinGuardAction::Swallow);
        assert_eq!(st.process(VK_LWIN.0 as u32, 0x5B, true, false, 240), WinGuardAction::Swallow);

        // Combinação Win+G: engole Win down, ao receber G reenvia [LWIN down, G down] sincronamente.
        assert_eq!(st.process(VK_LWIN.0 as u32, 0x5B, true, true, 500), WinGuardAction::Swallow);
        assert_eq!(
            st.process(0x47, 0x22, false, true, 550),
            WinGuardAction::ReplayCombo { win_vk: VK_LWIN.0, win_scan: 0x5B, key_vk: 0x47, key_scan: 0x22, key_ext: false }
        );
        assert_eq!(st.process(0x47, 0x22, false, false, 600), WinGuardAction::Pass);
        assert_eq!(st.process(VK_LWIN.0 as u32, 0x5B, true, false, 620), WinGuardAction::Pass);

        // Win+Seta (tecla estendida): preserva `key_ext = true` para Snap de janelas.
        assert_eq!(st.process(VK_LWIN.0 as u32, 0x5B, true, true, 800), WinGuardAction::Swallow);
        assert_eq!(
            st.process(VK_LEFT.0 as u32, 0x4B, true, true, 820),
            WinGuardAction::ReplayCombo { win_vk: VK_LWIN.0, win_scan: 0x5B, key_vk: VK_LEFT.0, key_scan: 0x4B, key_ext: true }
        );

        // Win+Shift+S: primeiro modificador já dispara ReplayCombo, depois S passa direto.
        assert_eq!(st.process(VK_RWIN.0 as u32, 0x5C, true, true, 1000), WinGuardAction::Swallow);
        assert_eq!(
            st.process(VK_LSHIFT.0 as u32, 0x2A, false, true, 1020),
            WinGuardAction::ReplayCombo { win_vk: VK_RWIN.0, win_scan: 0x5C, key_vk: VK_LSHIFT.0, key_scan: 0x2A, key_ext: false }
        );
        assert_eq!(st.process(0x53, 0x1F, false, true, 1060), WinGuardAction::Pass);
        assert_eq!(st.process(VK_RWIN.0 as u32, 0x5C, true, false, 1100), WinGuardAction::Pass);

        // Keyup perdido além de WIN_STALE_MS não trava a próxima tecla.
        assert_eq!(st.process(VK_LWIN.0 as u32, 0x5B, true, true, 2000), WinGuardAction::Swallow);
        assert_eq!(st.process(0x41, 0x1E, false, true, 4000), WinGuardAction::Pass);
    }
}

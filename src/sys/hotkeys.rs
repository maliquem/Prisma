//! Thread dedicada ao gancho global de teclado (`WH_KEYBOARD_LL`) dos atalhos do Prisma.
//! Fica fora da thread da interface para travamentos de desenho, E/S ou diálogos não causarem
//! expulsão silenciosa pelo `LowLevelHooksTimeout` do Windows, e permite rearmar o gancho.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::Mutex;
use std::thread::JoinHandle;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::config::{MOD_ALT, MOD_CTRL, MOD_SHIFT, MOD_WIN};

const WM_SYNC: u32 = WM_APP + 1;
/// Se um `KEYUP` se perder (UAC, bloqueio de tela, pausa), evita travar o atalho preso para sempre.
const HELD_STALE_MS: u32 = 1500;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HookKey {
    pub id: i32,
    pub vk: u32,
    pub mods: u32,
    pub norepeat: bool,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct HookSpec {
    pub hub: isize,
    pub wm_show: u32,
    pub wm_paste: u32,
    pub wm_del: u32,
    pub tm: bool,
    pub paste: bool,
    pub del: bool,
    pub keys: Vec<HookKey>,
}

impl HookSpec {
    pub fn want(&self) -> bool {
        self.hub != 0 && (self.tm || self.paste || self.del || self.keys.iter().any(|k| k.vk != 0))
    }
}

#[derive(Default)]
struct MatchState {
    spec: HookSpec,
    held: Vec<Option<u32>>,
    tm_held: Option<u32>,
    paste_held: Option<u32>,
    del_held: Option<u32>,
}

impl MatchState {
    fn apply(&mut self, spec: HookSpec) {
        self.held = vec![None; spec.keys.len()];
        self.tm_held = None;
        self.paste_held = None;
        self.del_held = None;
        self.spec = spec;
    }
}

#[derive(Debug, PartialEq, Eq)]
enum KeyAction {
    Pass,
    Swallow,
    Post { msg: u32, w: usize, l: isize },
}

struct Pending {
    spec: HookSpec,
    rearm: bool,
}

static STATE: Mutex<Option<Pending>> = Mutex::new(None);
static THREAD: AtomicU32 = AtomicU32::new(0);
static STARTING: AtomicBool = AtomicBool::new(false);
static JOIN: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);

thread_local! {
    static LOCAL: RefCell<MatchState> = RefCell::new(MatchState::default());
}

/// Atualiza os atalhos vigiados pela thread dedicada; cria a thread só quando precisa do gancho.
pub fn sync(spec: HookSpec, rearm: bool) {
    let want = spec.want();
    {
        let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
        let prev_rearm = g.as_ref().is_some_and(|p| p.rearm);
        *g = Some(Pending { spec, rearm: rearm || prev_rearm });
    }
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
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    match std::thread::Builder::new().name("prisma-hotkeys".into()).spawn(move || run(tx)) {
        Ok(handle) => {
            let tid = rx.recv().unwrap_or(0);
            if tid != 0 {
                THREAD.store(tid, Ordering::Release);
                unsafe {
                    let _ = PostThreadMessageW(tid, WM_SYNC, WPARAM(0), LPARAM(0));
                }
            }
            STARTING.store(false, Ordering::Release);
            *JOIN.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle);
        }
        Err(_) => STARTING.store(false, Ordering::Release),
    }
}

/// Solta o gancho e encerra a thread dedicada ao fechar o Prisma.
pub fn stop() {
    *STATE.lock().unwrap_or_else(|e| e.into_inner()) = None;
    let tid = THREAD.swap(0, Ordering::AcqRel);
    STARTING.store(false, Ordering::Release);
    if tid != 0 {
        unsafe {
            let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
    if let Some(handle) = JOIN.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let _ = handle.join();
    }
}

fn held_mods(flags: u32) -> u32 {
    let down = |k: VIRTUAL_KEY| unsafe { GetAsyncKeyState(k.0 as i32) as u16 & 0x8000 != 0 };
    let mut m = 0;
    if down(VK_CONTROL) || down(VK_LCONTROL) || down(VK_RCONTROL) {
        m |= MOD_CTRL;
    }
    if down(VK_MENU) || down(VK_LMENU) || down(VK_RMENU) || (flags & LLKHF_ALTDOWN.0 != 0) {
        m |= MOD_ALT;
    }
    if down(VK_SHIFT) || down(VK_LSHIFT) || down(VK_RSHIFT) {
        m |= MOD_SHIFT;
    }
    if down(VK_LWIN) || down(VK_RWIN) {
        m |= MOD_WIN;
    }
    m
}

fn trigger_once(slot: &mut Option<u32>, time_ms: u32, msg: u32, w: usize, l: isize) -> KeyAction {
    let already = slot.is_some_and(|t| time_ms.wrapping_sub(t) <= HELD_STALE_MS);
    *slot = Some(time_ms);
    if already { KeyAction::Swallow } else { KeyAction::Post { msg, w, l } }
}

fn take_fresh(slot: &mut Option<u32>, time_ms: u32) -> bool {
    slot.take().is_some_and(|t| time_ms.wrapping_sub(t) <= HELD_STALE_MS)
}

fn decide_key(
    st: &mut MatchState,
    vk: u32,
    mods: u32,
    down: bool,
    time_ms: u32,
    own_fallback: bool,
    explorer_paste: impl FnOnce() -> Option<isize>,
    explorer_del: impl FnOnce() -> Option<isize>,
) -> KeyAction {
    if vk == VK_ESCAPE.0 as u32 && st.spec.tm {
        if !down {
            if take_fresh(&mut st.tm_held, time_ms) {
                return KeyAction::Swallow;
            }
        } else if mods == MOD_CTRL | MOD_SHIFT {
            return trigger_once(&mut st.tm_held, time_ms, st.spec.wm_show, 1, 0);
        }
    }
    if vk == 0x56 && !own_fallback && st.spec.paste {
        if !down {
            if take_fresh(&mut st.paste_held, time_ms) {
                return KeyAction::Swallow;
            }
        } else if mods == MOD_CTRL {
            if let Some(focus) = explorer_paste() {
                return trigger_once(&mut st.paste_held, time_ms, st.spec.wm_paste, 0, focus);
            }
        }
    }
    if vk == VK_DELETE.0 as u32 && !own_fallback && st.spec.del {
        if !down {
            if take_fresh(&mut st.del_held, time_ms) {
                return KeyAction::Swallow;
            }
        } else if mods == MOD_SHIFT {
            if let Some(focus) = explorer_del() {
                return trigger_once(&mut st.del_held, time_ms, st.spec.wm_del, 0, focus);
            }
        }
    }
    if !down {
        let mut swallowed = false;
        for (i, k) in st.spec.keys.iter().enumerate() {
            if k.vk == vk && take_fresh(&mut st.held[i], time_ms) {
                swallowed = true;
            }
        }
        return if swallowed { KeyAction::Swallow } else { KeyAction::Pass };
    }
    if let Some(i) = st.spec.keys.iter().position(|k| k.vk != 0 && k.vk == vk && k.mods == mods) {
        let k = st.spec.keys[i];
        let same_held = st.held[i].is_some_and(|t| time_ms.wrapping_sub(t) <= HELD_STALE_MS);
        let other_vk_held = st
            .spec
            .keys
            .iter()
            .enumerate()
            .any(|(j, other)| j != i && other.vk == vk && st.held[j].is_some_and(|t| time_ms.wrapping_sub(t) <= HELD_STALE_MS));
        if same_held {
            st.held[i] = Some(time_ms);
            return if k.norepeat {
                KeyAction::Swallow
            } else {
                KeyAction::Post { msg: WM_HOTKEY, w: k.id as usize, l: 0 }
            };
        }
        if other_vk_held {
            return KeyAction::Swallow;
        }
        st.held[i] = Some(time_ms);
        return KeyAction::Post { msg: WM_HOTKEY, w: k.id as usize, l: 0 };
    }
    KeyAction::Pass
}

/// Roda a cada tecla do sistema na thread dedicada: sem travas de mutex ou chamadas pesadas.
unsafe extern "system" fn key_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let kb = &*(l.0 as *const KBDLLHOOKSTRUCT);
        let down = matches!(w.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
        let mods = held_mods(kb.flags.0);
        let own_fallback = kb.dwExtraInfo == crate::sys::copy::FALLBACK_MARK;
        let (hub, act) = LOCAL.with(|cell| {
            let Ok(mut st) = cell.try_borrow_mut() else {
                return (0, KeyAction::Pass);
            };
            let act = decide_key(
                &mut st,
                kb.vkCode,
                mods,
                down,
                kb.time,
                own_fallback,
                || crate::sys::copy::explorer_paste_target().map(|h| h.0 as isize),
                || crate::sys::copy::explorer_del_target().map(|h| h.0 as isize),
            );
            (st.spec.hub, act)
        });
        match act {
            KeyAction::Pass => {}
            KeyAction::Swallow => return LRESULT(1),
            KeyAction::Post { msg, w, l } => {
                if hub != 0 {
                    let _ = PostMessageW(Some(HWND(hub as *mut _)), msg, WPARAM(w), LPARAM(l));
                }
                return LRESULT(1);
            }
        }
    }
    CallNextHookEx(None, code, w, l)
}

unsafe fn apply_pending(hook: &mut Option<HHOOK>) {
    let Some(pending) = STATE.lock().unwrap_or_else(|e| e.into_inner()).take() else {
        return;
    };
    let want = pending.spec.want();
    LOCAL.with(|cell| cell.borrow_mut().apply(pending.spec));
    if !want || pending.rearm {
        if let Some(h) = hook.take() {
            let _ = UnhookWindowsHookEx(h);
        }
    }
    if want && hook.is_none() {
        let inst = GetModuleHandleW(None).unwrap_or_default();
        *hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(key_hook), Some(inst.into()), 0).ok();
    }
}

fn run(ready: SyncSender<u32>) {
    unsafe {
        let mut msg = MSG::default();
        // Garante a fila de mensagens da thread antes de devolver o ID.
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
        let _ = ready.send(GetCurrentThreadId());
        let mut hook: Option<HHOOK> = None;
        apply_pending(&mut hook);
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.hwnd.is_invalid() && msg.message == WM_SYNC {
                apply_pending(&mut hook);
            }
        }
        if let Some(h) = hook.take() {
            let _ = UnhookWindowsHookEx(h);
        }
        LOCAL.with(|cell| *cell.borrow_mut() = MatchState::default());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_state() -> MatchState {
        let mut st = MatchState::default();
        st.apply(HookSpec {
            hub: 1,
            wm_show: WM_APP + 3,
            wm_paste: WM_APP + 99,
            wm_del: WM_APP + 108,
            tm: true,
            paste: true,
            del: true,
            keys: vec![
                HookKey { id: 1, vk: 0x46, mods: MOD_CTRL | MOD_ALT, norepeat: true },
                HookKey { id: 10, vk: 0xAF, mods: MOD_CTRL, norepeat: false },
                HookKey { id: 4, vk: 0x2C, mods: 0, norepeat: true },
                HookKey { id: 5, vk: 0x2C, mods: MOD_CTRL, norepeat: true },
            ],
        });
        st
    }

    #[test]
    fn norepeat_and_repeat_hotkeys_handle_hold_release_and_stale() {
        let mut st = test_state();
        let no_exp = || None;
        // Fullscreenizer: dispara uma vez ao descer, engole repetição e limpa ao soltar mesmo sem Ctrl/Alt.
        assert_eq!(decide_key(&mut st, 0x46, MOD_CTRL | MOD_ALT, true, 100, false, no_exp, no_exp), KeyAction::Post { msg: WM_HOTKEY, w: 1, l: 0 });
        assert_eq!(decide_key(&mut st, 0x46, MOD_CTRL | MOD_ALT, true, 400, false, no_exp, no_exp), KeyAction::Swallow);
        assert_eq!(decide_key(&mut st, 0x46, 0, false, 450, false, no_exp, no_exp), KeyAction::Swallow);
        // Keyup perdido (UAC / troca de janela): após HELD_STALE_MS soltura comum dessa tecla passa livre e o atalho volta.
        assert_eq!(decide_key(&mut st, 0x46, MOD_CTRL | MOD_ALT, true, 1000, false, no_exp, no_exp), KeyAction::Post { msg: WM_HOTKEY, w: 1, l: 0 });
        assert_eq!(decide_key(&mut st, 0x46, 0, true, 2600, false, no_exp, no_exp), KeyAction::Pass);
        assert_eq!(decide_key(&mut st, 0x46, 0, false, 2650, false, no_exp, no_exp), KeyAction::Pass);
        assert_eq!(decide_key(&mut st, 0x46, MOD_CTRL | MOD_ALT, true, 2700, false, no_exp, no_exp), KeyAction::Post { msg: WM_HOTKEY, w: 1, l: 0 });
        assert_eq!(decide_key(&mut st, 0x46, MOD_CTRL | MOD_ALT, false, 2750, false, no_exp, no_exp), KeyAction::Swallow);
        // Volume (`norepeat: false`): dispara a cada repetição segurando.
        assert_eq!(decide_key(&mut st, 0xAF, MOD_CTRL, true, 3000, false, no_exp, no_exp), KeyAction::Post { msg: WM_HOTKEY, w: 10, l: 0 });
        assert_eq!(decide_key(&mut st, 0xAF, MOD_CTRL, true, 3100, false, no_exp, no_exp), KeyAction::Post { msg: WM_HOTKEY, w: 10, l: 0 });
        assert_eq!(decide_key(&mut st, 0xAF, 0, false, 3150, false, no_exp, no_exp), KeyAction::Swallow);
    }

    #[test]
    fn shared_vk_release_and_fallback_keys_behave_cleanly() {
        let mut st = test_state();
        let no_exp = || None;
        // Soltar Ctrl antes de Print Screen não dispara o Print Screen puro (id 4).
        assert_eq!(decide_key(&mut st, 0x2C, MOD_CTRL, true, 100, false, no_exp, no_exp), KeyAction::Post { msg: WM_HOTKEY, w: 5, l: 0 });
        assert_eq!(decide_key(&mut st, 0x2C, 0, true, 200, false, no_exp, no_exp), KeyAction::Swallow);
        assert_eq!(decide_key(&mut st, 0x2C, 0, false, 250, false, no_exp, no_exp), KeyAction::Swallow);
        assert_eq!(decide_key(&mut st, 0x2C, 0, true, 300, false, no_exp, no_exp), KeyAction::Post { msg: WM_HOTKEY, w: 4, l: 0 });
        assert_eq!(decide_key(&mut st, 0x2C, 0, false, 350, false, no_exp, no_exp), KeyAction::Swallow);
        // Fallback do próprio Explorer passa direto; keyup solto de tecla não interceptada também passa direto.
        assert_eq!(decide_key(&mut st, 0x56, MOD_CTRL, true, 500, true, || Some(99), no_exp), KeyAction::Pass);
        assert_eq!(decide_key(&mut st, 0x56, MOD_CTRL, false, 520, false, no_exp, no_exp), KeyAction::Pass);
        assert_eq!(decide_key(&mut st, 0x56, MOD_CTRL, true, 600, false, || Some(99), no_exp), KeyAction::Post { msg: WM_APP + 99, w: 0, l: 99 });
        assert_eq!(decide_key(&mut st, 0x56, 0, false, 640, false, no_exp, no_exp), KeyAction::Swallow);
    }
}

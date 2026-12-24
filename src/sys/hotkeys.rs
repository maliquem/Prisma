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
const WM_SNIPPET: u32 = WM_APP + 2;
/// Se um `KEYUP` se perder (UAC, bloqueio de tela, pausa), evita travar o atalho preso para sempre.
const HELD_STALE_MS: u32 = 1500;
const VK_TABLE_LEN: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HookKey {
    pub id: i32,
    pub vk: u32,
    pub mods: u32,
    pub norepeat: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SnippetKey {
    pub id: usize,
    pub vk: u32,
    pub mods: u32,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct HookSpec {
    pub hub: isize,
    pub wm_show: u32,
    pub wm_paste: u32,
    pub wm_del: u32,
    pub active: bool,
    pub tm: bool,
    pub paste: bool,
    pub del: bool,
    pub keys: Vec<HookKey>,
}

impl HookSpec {
    pub fn want(&self) -> bool {
        self.hub != 0 && (self.tm || self.paste || self.del || self.keys.iter().any(|k| k.vk != 0))
    }

    pub fn want_with_snippets(&self, has_snippets: bool) -> bool {
        self.want() || (self.hub != 0 && self.active && has_snippets)
    }
}

/// Tabela de despacho `O(1)` por Virtual-Key (`0..256`): miss instantâneo em 1 leitura de array.
struct VkTable {
    counts: [u8; VK_TABLE_LEN],
    offsets: [u16; VK_TABLE_LEN],
    indices: Vec<u16>,
}

impl Default for VkTable {
    fn default() -> Self {
        Self { counts: [0; VK_TABLE_LEN], offsets: [0; VK_TABLE_LEN], indices: Vec::new() }
    }
}

impl VkTable {
    fn build(vks: impl Iterator<Item = u32> + Clone) -> Self {
        let mut counts = [0u8; VK_TABLE_LEN];
        let mut total = 0usize;
        for vk in vks.clone() {
            if vk != 0 && (vk as usize) < VK_TABLE_LEN {
                let c = &mut counts[vk as usize];
                if *c < u8::MAX {
                    *c += 1;
                    total += 1;
                }
            }
        }
        let mut offsets = [0u16; VK_TABLE_LEN];
        let mut cursor = 0u16;
        for vk in 0..VK_TABLE_LEN {
            offsets[vk] = cursor;
            cursor = cursor.saturating_add(counts[vk] as u16);
        }
        let mut fill = offsets;
        let mut indices = vec![0u16; total];
        for (i, vk) in vks.enumerate() {
            if vk != 0 && (vk as usize) < VK_TABLE_LEN {
                let end = offsets[vk as usize].saturating_add(counts[vk as usize] as u16);
                let pos = fill[vk as usize];
                if pos < end && (pos as usize) < indices.len() && i <= u16::MAX as usize {
                    indices[pos as usize] = i as u16;
                    fill[vk as usize] = pos + 1;
                }
            }
        }
        Self { counts, offsets, indices }
    }

    #[inline(always)]
    fn has(&self, vk: u32) -> bool {
        (vk as usize) < VK_TABLE_LEN && self.counts[vk as usize] != 0
    }

    #[inline(always)]
    fn slice(&self, vk: u32) -> &[u16] {
        let idx = vk as usize;
        if idx >= VK_TABLE_LEN {
            return &[];
        }
        let len = self.counts[idx] as usize;
        if len == 0 {
            return &[];
        }
        let start = self.offsets[idx] as usize;
        &self.indices[start..start + len]
    }
}

/// Origem de um conflito detectado para explicação clara na UI de Atalhos.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConflictKind {
    ReservedSystem(&'static str),
    PrismaFunction(String),
    VolumeShortcut(String),
    ProgramShortcut(String),
    SnippetShortcut(String),
    ExternalApp,
}

#[derive(Clone, Debug)]
struct IndexItem {
    tag: u64,
    mods: u32,
    vk: u32,
    kind: ConflictKind,
}

/// Índice `O(1)` (`[u8; 256]`) para consulta instantânea de conflitos entre todos os atalhos do Prisma.
#[derive(Default)]
pub struct HotkeyIndex {
    items: Vec<IndexItem>,
    table: VkTable,
}

impl HotkeyIndex {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, tag: u64, mods: u32, vk: u32, kind: ConflictKind) {
        if vk == 0 || (vk as usize) >= VK_TABLE_LEN {
            return;
        }
        self.items.push(IndexItem { tag, mods, vk, kind });
    }

    pub fn finish(mut self) -> Self {
        self.table = VkTable::build(self.items.iter().map(|it| it.vk));
        self
    }

    /// Consulta em `O(1)` qual função, volume, programa, snippet ou reserva do Windows conflita com `(mods, vk)`.
    /// `allow_alt_f4` isenta o padrão nativo `Alt + F4` da ação "Fechar à força".
    pub fn find_conflict(&self, skip_tag: u64, mods: u32, vk: u32, external_taken: bool, allow_alt_f4: bool) -> Option<ConflictKind> {
        if vk == 0 {
            return None;
        }
        for &idx in self.table.slice(vk) {
            let item = &self.items[idx as usize];
            if item.tag != skip_tag && item.mods == mods && item.vk == vk {
                return Some(item.kind.clone());
            }
        }
        if let Some(sys) = reserved_system_combo(mods, vk) {
            if !(allow_alt_f4 && mods == MOD_ALT && vk == 0x73) {
                return Some(ConflictKind::ReservedSystem(sys));
            }
        }
        if external_taken {
            return Some(ConflictKind::ExternalApp);
        }
        None
    }
}

/// Combinações reservadas pelo Windows ou problemáticas para atalhos globais.
pub fn reserved_system_combo(mods: u32, vk: u32) -> Option<&'static str> {
    if vk == 0 {
        return None;
    }
    match (mods, vk) {
        (MOD_WIN, 0x4C) => Some("Win + L (Bloquear tela do Windows)"),
        (m, 0x2E) if m == MOD_CTRL | MOD_ALT => Some("Ctrl + Alt + Del (Segurança do Windows)"),
        (m, 0x1B) if m == MOD_CTRL | MOD_SHIFT => Some("Ctrl + Shift + Esc (Gerenciador de Tarefas)"),
        (MOD_ALT, 0x09) => Some("Alt + Tab (Alternar janelas)"),
        (MOD_ALT, 0x73) => Some("Alt + F4 (Fechar janela)"),
        (MOD_WIN, 0x09) => Some("Win + Tab (Visão de tarefas)"),
        (MOD_WIN, 0x44) => Some("Win + D (Mostrar área de trabalho)"),
        (MOD_WIN, 0x45) => Some("Win + E (Explorador de Arquivos)"),
        (MOD_WIN, 0x52) => Some("Win + R (Executar)"),
        (MOD_WIN, 0x49) => Some("Win + I (Configurações do Windows)"),
        (MOD_WIN, 0x50) => Some("Win + P (Projetar tela)"),
        (MOD_WIN, 0x58) => Some("Win + X (Menu rápido do Windows)"),
        (MOD_WIN, 0x47) => Some("Win + G (Xbox Game Bar)"),
        (m, 0x53) if m == MOD_WIN | MOD_SHIFT => Some("Win + Shift + S (Captura do Windows)"),
        (0, 0x7B) => Some("F12 (Reservada para depurador do Windows)"),
        _ => None,
    }
}

pub fn format_conflict(kind: &ConflictKind) -> String {
    use crate::i18n::tr;
    match kind {
        ConflictKind::ReservedSystem(desc) => tr("Reservado pelo Windows: {}").replace("{}", &tr(desc)),
        ConflictKind::PrismaFunction(name) => tr("Conflito com função do Prisma: {}").replace("{}", name),
        ConflictKind::VolumeShortcut(name) => tr("Conflito com atalho de volume: {}").replace("{}", name),
        ConflictKind::ProgramShortcut(name) => tr("Conflito com programa: {}").replace("{}", name),
        ConflictKind::SnippetShortcut(name) => tr("Conflito com snippet: {}").replace("{}", name),
        ConflictKind::ExternalApp => tr("Já usada por outro programa no Windows").into_owned(),
    }
}

#[derive(Default)]
struct MatchState {
    spec: HookSpec,
    vk_table: VkTable,
    held: Vec<Option<u32>>,
    snippets: Vec<SnippetKey>,
    snip_table: VkTable,
    snip_held: Vec<Option<u32>>,
    tm_held: Option<u32>,
    paste_held: Option<u32>,
    del_held: Option<u32>,
}

impl MatchState {
    fn apply(&mut self, spec: HookSpec, snippets: Vec<SnippetKey>) {
        self.vk_table = VkTable::build(spec.keys.iter().map(|k| k.vk));
        self.held = vec![None; spec.keys.len()];
        self.snip_table = VkTable::build(snippets.iter().map(|s| s.vk));
        self.snip_held = vec![None; snippets.len()];
        self.tm_held = None;
        self.paste_held = None;
        self.del_held = None;
        self.spec = spec;
        self.snippets = snippets;
    }
}

#[derive(Debug, PartialEq, Eq)]
enum KeyAction {
    Pass,
    Swallow,
    Post { msg: u32, w: usize, l: isize },
    Snippet(usize),
}

struct Pending {
    spec: HookSpec,
    rearm: bool,
}

static STATE: Mutex<Option<Pending>> = Mutex::new(None);
static LAST_SPEC: Mutex<HookSpec> = Mutex::new(HookSpec {
    hub: 0,
    wm_show: 0,
    wm_paste: 0,
    wm_del: 0,
    active: false,
    tm: false,
    paste: false,
    del: false,
    keys: Vec::new(),
});
static SNIPPETS: Mutex<(Vec<SnippetKey>, Option<fn(usize)>)> = Mutex::new((Vec::new(), None));
static EXT_BOOTSTRAPPED: AtomicBool = AtomicBool::new(false);
static THREAD: AtomicU32 = AtomicU32::new(0);
static STARTING: AtomicBool = AtomicBool::new(false);
static JOIN: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);

thread_local! {
    static LOCAL: RefCell<MatchState> = RefCell::new(MatchState::default());
}

fn ensure_thread_and_sync(want: bool) {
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

/// Atualiza os atalhos vigiados pela thread dedicada; cria a thread só quando precisa do gancho.
pub fn sync(spec: HookSpec, rearm: bool) {
    // Quando `hub == 0` (modo teste `--test-*` ou encerramento) não inicializa snippets/Win-Guard nem arma ganchos.
    if !cfg!(test) && spec.hub != 0 && !EXT_BOOTSTRAPPED.swap(true, Ordering::AcqRel) {
        let ext = super::quick::load_shortcuts_ext();
        let keys: Vec<SnippetKey> = ext
            .snippets
            .iter()
            .enumerate()
            .filter(|(_, s)| s.enabled && s.key.vk != 0 && !s.text.trim().is_empty())
            .map(|(i, s)| SnippetKey { id: i, vk: s.key.vk, mods: s.key.mods })
            .collect();
        *SNIPPETS.lock().unwrap_or_else(|e| e.into_inner()) = (keys, Some(super::quick::trigger_snippet_by_index));
        if ext.win_key_guard {
            super::keymap::set_win_guard(true, Vec::new());
        }
    }
    let has_snips = !SNIPPETS.lock().unwrap_or_else(|e| e.into_inner()).0.is_empty();
    let want = spec.want_with_snippets(has_snips);
    *LAST_SPEC.lock().unwrap_or_else(|e| e.into_inner()) = spec.clone();
    {
        let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
        let prev_rearm = g.as_ref().is_some_and(|p| p.rearm);
        *g = Some(Pending { spec, rearm: rearm || prev_rearm });
    }
    ensure_thread_and_sync(want);
}

/// Atualiza os atalhos globais de Snippets Seguros na mesma thread dedicada (`O(1)` por VK).
pub fn sync_snippets(keys: Vec<SnippetKey>, on_trigger: fn(usize)) {
    EXT_BOOTSTRAPPED.store(true, Ordering::Release);
    let has_snips = !keys.is_empty();
    {
        let mut sg = SNIPPETS.lock().unwrap_or_else(|e| e.into_inner());
        *sg = (keys, Some(on_trigger));
    }
    let spec = LAST_SPEC.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let want = spec.want_with_snippets(has_snips);
    {
        let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
        let prev_rearm = g.as_ref().is_some_and(|p| p.rearm);
        *g = Some(Pending { spec, rearm: prev_rearm });
    }
    ensure_thread_and_sync(want);
}

/// Solta o gancho, desliga os ganchos do keymap/proteção da tecla Windows e encerra as threads ao fechar o Prisma.
pub fn stop() {
    super::keymap::stop();
    *STATE.lock().unwrap_or_else(|e| e.into_inner()) = None;
    SNIPPETS.lock().unwrap_or_else(|e| e.into_inner()).0.clear();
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
    anticheat_fresh: bool,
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

    // Despacho O(1): 99% das teclas digitadas saem aqui em 2 leituras de tabela `[u8; 256]`.
    if !st.vk_table.has(vk) && !st.snip_table.has(vk) {
        return KeyAction::Pass;
    }

    if !down {
        let mut swallowed = false;
        for &idx in st.vk_table.slice(vk) {
            if take_fresh(&mut st.held[idx as usize], time_ms) {
                swallowed = true;
            }
        }
        for &idx in st.snip_table.slice(vk) {
            if take_fresh(&mut st.snip_held[idx as usize], time_ms) {
                swallowed = true;
            }
        }
        return if swallowed { KeyAction::Swallow } else { KeyAction::Pass };
    }

    let bucket = st.vk_table.slice(vk);
    if let Some(&idx_u16) = bucket.iter().find(|&&j| st.spec.keys[j as usize].mods == mods) {
        let i = idx_u16 as usize;
        let k = st.spec.keys[i];
        let same_held = st.held[i].is_some_and(|t| time_ms.wrapping_sub(t) <= HELD_STALE_MS);
        let other_vk_held = bucket
            .iter()
            .any(|&j| j as usize != i && st.held[j as usize].is_some_and(|t| time_ms.wrapping_sub(t) <= HELD_STALE_MS));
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

    if !anticheat_fresh {
        let s_bucket = st.snip_table.slice(vk);
        if let Some(&idx_u16) = s_bucket.iter().find(|&&j| st.snippets[j as usize].mods == mods) {
            let i = idx_u16 as usize;
            let sk = st.snippets[i];
            let already = st.snip_held[i].is_some_and(|t| time_ms.wrapping_sub(t) <= HELD_STALE_MS);
            let other_held = s_bucket
                .iter()
                .any(|&j| j as usize != i && st.snip_held[j as usize].is_some_and(|t| time_ms.wrapping_sub(t) <= HELD_STALE_MS))
                || bucket
                    .iter()
                    .any(|&j| st.held[j as usize].is_some_and(|t| time_ms.wrapping_sub(t) <= HELD_STALE_MS));
            if already || other_held {
                if already {
                    st.snip_held[i] = Some(time_ms);
                }
                return KeyAction::Swallow;
            }
            st.snip_held[i] = Some(time_ms);
            return KeyAction::Snippet(sk.id);
        }
    }

    KeyAction::Pass
}

/// Roda a cada tecla do sistema na thread dedicada: sem travas de mutex ou chamadas pesadas.
unsafe extern "system" fn key_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code >= 0 && code == HC_ACTION as i32 {
        let kb = &*(l.0 as *const KBDLLHOOKSTRUCT);
        if kb.dwExtraInfo == super::quick::SNIPPET_MARK {
            return CallNextHookEx(None, code, w, l);
        }
        let down = matches!(w.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
        let mods = held_mods(kb.flags.0);
        let own_fallback = kb.dwExtraInfo == crate::sys::copy::FALLBACK_MARK;
        let ac_fresh = super::macros::is_anticheat_active_fresh(2000);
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
                ac_fresh,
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
            KeyAction::Snippet(id) => {
                let tid = THREAD.load(Ordering::Relaxed);
                if tid != 0 {
                    let _ = PostThreadMessageW(tid, WM_SNIPPET, WPARAM(id), LPARAM(0));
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
    let snippets = if pending.spec.hub != 0 && pending.spec.active {
        SNIPPETS.lock().unwrap_or_else(|e| e.into_inner()).0.clone()
    } else {
        Vec::new()
    };
    let want = pending.spec.want_with_snippets(!snippets.is_empty());
    LOCAL.with(|cell| cell.borrow_mut().apply(pending.spec, snippets));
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
            } else if msg.hwnd.is_invalid() && msg.message == WM_SNIPPET {
                let id = msg.wParam.0;
                let cb = SNIPPETS.lock().unwrap_or_else(|e| e.into_inner()).1;
                if let Some(f) = cb {
                    let _ = std::thread::Builder::new().name("prisma-snippet".into()).spawn(move || f(id));
                }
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
        st.apply(
            HookSpec {
                hub: 1,
                wm_show: WM_APP + 3,
                wm_paste: WM_APP + 99,
                wm_del: WM_APP + 108,
                active: true,
                tm: true,
                paste: true,
                del: true,
                keys: vec![
                    HookKey { id: 1, vk: 0x46, mods: MOD_CTRL | MOD_ALT, norepeat: true },
                    HookKey { id: 10, vk: 0xAF, mods: MOD_CTRL, norepeat: false },
                    HookKey { id: 4, vk: 0x2C, mods: 0, norepeat: true },
                    HookKey { id: 5, vk: 0x2C, mods: MOD_CTRL, norepeat: true },
                ],
            },
            vec![SnippetKey { id: 7, vk: 0x31, mods: MOD_CTRL | MOD_ALT }],
        );
        st
    }

    #[test]
    fn norepeat_and_repeat_hotkeys_handle_hold_release_and_stale() {
        let mut st = test_state();
        let no_exp = || None;
        // Fullscreenizer: dispara uma vez ao descer, engole repetição e limpa ao soltar mesmo sem Ctrl/Alt.
        assert_eq!(decide_key(&mut st, 0x46, MOD_CTRL | MOD_ALT, true, 100, false, false, no_exp, no_exp), KeyAction::Post { msg: WM_HOTKEY, w: 1, l: 0 });
        assert_eq!(decide_key(&mut st, 0x46, MOD_CTRL | MOD_ALT, true, 400, false, false, no_exp, no_exp), KeyAction::Swallow);
        assert_eq!(decide_key(&mut st, 0x46, 0, false, 450, false, false, no_exp, no_exp), KeyAction::Swallow);
        // Keyup perdido (UAC / troca de janela): após HELD_STALE_MS soltura comum dessa tecla passa livre e o atalho volta.
        assert_eq!(decide_key(&mut st, 0x46, MOD_CTRL | MOD_ALT, true, 1000, false, false, no_exp, no_exp), KeyAction::Post { msg: WM_HOTKEY, w: 1, l: 0 });
        assert_eq!(decide_key(&mut st, 0x46, 0, true, 2600, false, false, no_exp, no_exp), KeyAction::Pass);
        assert_eq!(decide_key(&mut st, 0x46, 0, false, 2650, false, false, no_exp, no_exp), KeyAction::Pass);
        assert_eq!(decide_key(&mut st, 0x46, MOD_CTRL | MOD_ALT, true, 2700, false, false, no_exp, no_exp), KeyAction::Post { msg: WM_HOTKEY, w: 1, l: 0 });
        assert_eq!(decide_key(&mut st, 0x46, MOD_CTRL | MOD_ALT, false, 2750, false, false, no_exp, no_exp), KeyAction::Swallow);
        // Volume (`norepeat: false`): dispara a cada repetição segurando.
        assert_eq!(decide_key(&mut st, 0xAF, MOD_CTRL, true, 3000, false, false, no_exp, no_exp), KeyAction::Post { msg: WM_HOTKEY, w: 10, l: 0 });
        assert_eq!(decide_key(&mut st, 0xAF, MOD_CTRL, true, 3100, false, false, no_exp, no_exp), KeyAction::Post { msg: WM_HOTKEY, w: 10, l: 0 });
        assert_eq!(decide_key(&mut st, 0xAF, 0, false, 3150, false, false, no_exp, no_exp), KeyAction::Swallow);
    }

    #[test]
    fn shared_vk_release_and_fallback_keys_behave_cleanly() {
        let mut st = test_state();
        let no_exp = || None;
        // Soltar Ctrl antes de Print Screen não dispara o Print Screen puro (id 4).
        assert_eq!(decide_key(&mut st, 0x2C, MOD_CTRL, true, 100, false, false, no_exp, no_exp), KeyAction::Post { msg: WM_HOTKEY, w: 5, l: 0 });
        assert_eq!(decide_key(&mut st, 0x2C, 0, true, 200, false, false, no_exp, no_exp), KeyAction::Swallow);
        assert_eq!(decide_key(&mut st, 0x2C, 0, false, 250, false, false, no_exp, no_exp), KeyAction::Swallow);
        assert_eq!(decide_key(&mut st, 0x2C, 0, true, 300, false, false, no_exp, no_exp), KeyAction::Post { msg: WM_HOTKEY, w: 4, l: 0 });
        assert_eq!(decide_key(&mut st, 0x2C, 0, false, 350, false, false, no_exp, no_exp), KeyAction::Swallow);
        // Fallback do próprio Explorer passa direto; keyup solto de tecla não interceptada também passa direto.
        assert_eq!(decide_key(&mut st, 0x56, MOD_CTRL, true, 500, true, false, || Some(99), no_exp), KeyAction::Pass);
        assert_eq!(decide_key(&mut st, 0x56, MOD_CTRL, false, 520, false, false, no_exp, no_exp), KeyAction::Pass);
        assert_eq!(decide_key(&mut st, 0x56, MOD_CTRL, true, 600, false, false, || Some(99), no_exp), KeyAction::Post { msg: WM_APP + 99, w: 0, l: 99 });
        assert_eq!(decide_key(&mut st, 0x56, 0, false, 640, false, false, no_exp, no_exp), KeyAction::Swallow);
    }

    #[test]
    fn o1_vk_table_dispatches_snippets_and_fast_misses_unbound_keys() {
        let mut st = test_state();
        let no_exp = || None;
        assert!(!st.vk_table.has(0x41));
        assert_eq!(st.vk_table.counts[0x2C], 2);
        assert_eq!(st.snip_table.counts[0x31], 1);
        assert_eq!(decide_key(&mut st, 0x41, 0, true, 10, false, false, no_exp, no_exp), KeyAction::Pass);
        // Sob anti-cheat fresco: tanto KEYDOWN quanto KEYUP passam intactos (sem prender tecla).
        assert_eq!(decide_key(&mut st, 0x31, MOD_CTRL | MOD_ALT, true, 50, false, true, no_exp, no_exp), KeyAction::Pass);
        assert_eq!(decide_key(&mut st, 0x31, MOD_CTRL | MOD_ALT, false, 70, false, true, no_exp, no_exp), KeyAction::Pass);
        // Sem anti-cheat: dispara snippet e engole repetição + soltura.
        assert_eq!(decide_key(&mut st, 0x31, MOD_CTRL | MOD_ALT, true, 100, false, false, no_exp, no_exp), KeyAction::Snippet(7));
        assert_eq!(decide_key(&mut st, 0x31, MOD_CTRL | MOD_ALT, true, 200, false, false, no_exp, no_exp), KeyAction::Swallow);
        assert_eq!(decide_key(&mut st, 0x31, 0, false, 250, false, false, no_exp, no_exp), KeyAction::Swallow);
        // Snippets-only armam o gancho quando `hub != 0 && active`.
        let only_snips = HookSpec { hub: 1, active: true, ..Default::default() };
        assert!(!only_snips.want());
        assert!(only_snips.want_with_snippets(true));
        assert!(!only_snips.want_with_snippets(false));
        let paused = HookSpec { hub: 1, active: false, ..Default::default() };
        assert!(!paused.want_with_snippets(true));
    }

    #[test]
    fn conflict_index_and_reserved_combos_classify_accurately() {
        let mut idx = HotkeyIndex::new();
        idx.push(1, MOD_CTRL | MOD_ALT, 0x46, ConflictKind::PrismaFunction("Fullscreenizer".into()));
        idx.push(2, MOD_CTRL, 0xAF, ConflictKind::VolumeShortcut("Aumentar volume".into()));
        idx.push(3, MOD_CTRL | MOD_SHIFT, 0x54, ConflictKind::ProgramShortcut("wt.exe".into()));
        idx.push(4, MOD_ALT, 0x31, ConflictKind::SnippetShortcut("Assinatura".into()));
        let idx = idx.finish();

        // Mesmo tag (si mesmo) não gera falso conflito.
        assert_eq!(idx.find_conflict(1, MOD_CTRL | MOD_ALT, 0x46, false, false), None);
        // Outro tag com mesma combinação identifica exatamente o dono.
        assert_eq!(
            idx.find_conflict(99, MOD_CTRL | MOD_ALT, 0x46, false, false),
            Some(ConflictKind::PrismaFunction("Fullscreenizer".into()))
        );
        assert_eq!(
            idx.find_conflict(99, MOD_CTRL, 0xAF, false, false),
            Some(ConflictKind::VolumeShortcut("Aumentar volume".into()))
        );
        assert_eq!(
            idx.find_conflict(99, MOD_CTRL | MOD_SHIFT, 0x54, false, false),
            Some(ConflictKind::ProgramShortcut("wt.exe".into()))
        );
        assert_eq!(
            idx.find_conflict(99, MOD_ALT, 0x31, false, false),
            Some(ConflictKind::SnippetShortcut("Assinatura".into()))
        );
        // Combinações reservadas pelo Windows (com isenção opcional para Alt+F4 em Fechar à força).
        assert!(matches!(idx.find_conflict(99, MOD_WIN, 0x4C, false, false), Some(ConflictKind::ReservedSystem(_))));
        assert!(matches!(idx.find_conflict(99, MOD_CTRL | MOD_ALT, 0x2E, false, false), Some(ConflictKind::ReservedSystem(_))));
        assert!(matches!(idx.find_conflict(99, 0, 0x7B, false, false), Some(ConflictKind::ReservedSystem(_))));
        assert!(matches!(idx.find_conflict(99, MOD_ALT, 0x73, false, false), Some(ConflictKind::ReservedSystem(_))));
        assert_eq!(idx.find_conflict(99, MOD_ALT, 0x73, false, true), None);
        // Sem conflito interno, respeita flag de app externo.
        assert_eq!(idx.find_conflict(99, MOD_CTRL | MOD_ALT, 0x4B, true, false), Some(ConflictKind::ExternalApp));
        assert!(format_conflict(&ConflictKind::ReservedSystem("Win + L")).contains("Win + L"));
    }
}

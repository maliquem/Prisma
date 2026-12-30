//! Mouse e teclado entre PCs: até três telas lado a lado (esquerda, meio, direita), cada uma num
//! PC com tela própria. O mouse passa da borda de uma tela para a vizinha e o teclado vai junto,
//! sem vídeo. Vale entre Prismas no Windows, pela mesma conexão do Compartilhar tela, com as
//! permissões de mouse e teclado que cada outro PC deu a este.
//!
//! Este PC vigia o próprio mouse e teclado com ganchos do Windows. Quando o mouse sai para outra
//! tela, o cursor daqui fica parado a uns pixels da borda e cada movimento vira posição na tela
//! de lá. Um atalho trava o mouse na tela em que ele está.

use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL, VK_LBUTTON, VK_MBUTTON, VK_MENU, VK_RBUTTON, VK_SHIFT};
use windows::Win32::UI::Input::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use super::*;
use crate::capture::mux::Codec;

/// Quanto o cursor daqui fica para dentro da borda enquanto o mouse está em outra tela.
const PARK_IN: i32 = 200;
const SILENCE: Duration = Duration::from_secs(5);

/// As posições das telas, da esquerda para a direita.
pub const SLOTS: usize = 3;

/// Lê uma posição: `esquerda`, `meio`, `direita` ou o número (0, 1, 2).
#[cfg(test)]
fn slot_parse(s: &str) -> Option<u8> {
    Some(match s.trim() {
        "esquerda" | "left" => 0,
        "meio" | "middle" => 1,
        "direita" | "right" => 2,
        n => return n.parse::<u8>().ok().filter(|n| (*n as usize) < SLOTS),
    })
}

/// Borda de transição 2D entre telas.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Edge {
    Left,
    Right,
    Top,
    Bottom,
}

impl Edge {
    fn step(self) -> (i32, i32) {
        match self {
            Edge::Left => (-1, 0),
            Edge::Right => (1, 0),
            Edge::Top => (0, -1),
            Edge::Bottom => (0, 1),
        }
    }

    fn is_horizontal(self) -> bool {
        matches!(self, Edge::Left | Edge::Right)
    }
}

/// Posição 2D em grade livre para topologia KVM (esquerda, direita, cima, baixo ou `x:y`).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub struct Pos2D {
    pub x: i32,
    pub y: i32,
}

impl Pos2D {
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }

    pub const fn from_slot(slot: u8) -> Self {
        Self { x: slot as i32, y: 0 }
    }

    pub fn label(self) -> String {
        match (self.x, self.y) {
            (0, 0) => "esquerda".into(),
            (1, 0) => "meio".into(),
            (2, 0) => "direita".into(),
            (_, y) if y < 0 && self.x == 1 => "cima".into(),
            (_, y) if y > 0 && self.x == 1 => "baixo".into(),
            _ => format!("{}:{}", self.x, self.y),
        }
    }
}

/// Lê uma posição 2D: `esquerda`, `meio`, `direita`, `cima`/`top`, `baixo`/`bottom`, `0..2`, ou `x:y`.
pub fn pos_parse(s: &str, anchor: Pos2D) -> Option<Pos2D> {
    let t = s.trim();
    if let Some((xs, ys)) = t.split_once(':') {
        let x: i32 = xs.trim().parse().ok()?;
        let y: i32 = ys.trim().parse().ok()?;
        return Some(Pos2D::new(x.clamp(-8, 8), y.clamp(-8, 8)));
    }
    Some(match t {
        "esquerda" | "left" => Pos2D::new(0, 0),
        "meio" | "middle" | "centro" | "center" => Pos2D::new(1, 0),
        "direita" | "right" => Pos2D::new(2, 0),
        "cima" | "acima" | "top" | "up" => Pos2D::new(anchor.x, anchor.y - 1),
        "baixo" | "abaixo" | "bottom" | "down" => Pos2D::new(anchor.x, anchor.y + 1),
        n => {
            let slot = n.parse::<u8>().ok().filter(|n| (*n as usize) < SLOTS)?;
            Pos2D::from_slot(slot)
        }
    })
}

/// Em qual tela o mouse está.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Screen {
    Local,
    /// Um PC pareado, pelo índice na lista dos alvos.
    Remote(usize),
}

/// Um PC pareado no arranjo.
struct Remote {
    pos: Pos2D,
    /// Tamanho do monitor de lá, em pixels, depois que a conexão abre.
    size: Option<(i32, i32)>,
    perms: u8,
    /// O que ficou apertado lá, para soltar quando o mouse sai.
    keys: HashSet<(u16, bool)>,
    buttons: u8,
}

/// O que os ganchos e as conexões dividem.
struct State {
    local_pos: Pos2D,
    remotes: Vec<Remote>,
    at: Screen,
    /// O atalho travou o mouse na tela em que ele está.
    locked: bool,
    lock_key: Keys,
    /// A tecla do atalho desceu: a subida dela também fica aqui.
    lock_held: bool,
    /// Onde o cursor daqui fica parado enquanto o mouse está fora, e o monitor por onde ele saiu.
    park: POINT,
    mon: RECT,
    /// Posição do mouse na tela de fora.
    rx: i32,
    ry: i32,
    /// Instante do último delta cru `WM_INPUT` (1000 Hz, sem aceleração): só suprime `WM_MOUSEMOVE`
    /// enquanto houver eventos crus recentes (<100 ms), permitindo touchpad/caneta/RDP absolutos.
    last_raw: Option<Instant>,
    /// Encaminha `Input::Rel` em paralelo quando em modo relativo de alta taxa.
    forward_rel: bool,
    /// Eventos para mandar, com o índice do PC.
    pending: Vec<(usize, Input)>,
    /// Teclas apertadas aqui antes de o mouse sair: soltam aqui.
    local_keys: HashSet<u32>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static HOOK_THREAD: AtomicU32 = AtomicU32::new(0);

fn virtual_screen() -> RECT {
    unsafe {
        let (x, y) = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
        RECT { left: x, top: y, right: x + GetSystemMetrics(SM_CXVIRTUALSCREEN), bottom: y + GetSystemMetrics(SM_CYVIRTUALSCREEN) }
    }
}

fn monitor_rect(mon: HMONITOR) -> RECT {
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe {
        let _ = GetMonitorInfoW(mon, &mut mi);
    }
    mi.rcMonitor
}

fn monitor_at(p: POINT) -> RECT {
    monitor_rect(unsafe { MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST) })
}

/// Os testes não mexem no cursor de verdade.
fn set_cursor(x: i32, y: i32) {
    #[cfg(not(test))]
    unsafe {
        let _ = SetCursorPos(x, y);
    }
    #[cfg(test)]
    let _ = (x, y);
}

fn down(vk: u16) -> bool {
    unsafe { GetAsyncKeyState(vk as i32) as u16 & 0x8000 != 0 }
}

/// Fração de `v` entre `a` e `b` (os dois inclusos).
fn frac(v: i32, a: i32, b: i32) -> f64 {
    ((v - a) as f64 / (b - a).max(1) as f64).clamp(0.0, 1.0)
}

impl State {
    #[cfg(test)]
    fn new(local_slot: u8, slots: &[u8], lock_key: Keys) -> Self {
        let positions: Vec<Pos2D> = slots.iter().map(|&s| Pos2D::from_slot(s)).collect();
        Self::new_2d(Pos2D::from_slot(local_slot), &positions, lock_key, false)
    }

    fn new_2d(local_pos: Pos2D, positions: &[Pos2D], lock_key: Keys, forward_rel: bool) -> Self {
        Self {
            local_pos,
            remotes: positions.iter().map(|&pos| Remote { pos, size: None, perms: 0, keys: HashSet::new(), buttons: 0 }).collect(),
            at: Screen::Local,
            locked: false,
            lock_key,
            lock_held: false,
            park: POINT::default(),
            mon: RECT::default(),
            rx: 0,
            ry: 0,
            last_raw: None,
            forward_rel,
            pending: Vec::new(),
            local_keys: HashSet::new(),
        }
    }

    fn pos(&self, s: Screen) -> Pos2D {
        match s {
            Screen::Local => self.local_pos,
            Screen::Remote(i) => self.remotes[i].pos,
        }
    }

    /// A tela vizinha de `from` na direção `edge` (esquerda, direita, cima ou baixo), pulando
    /// células vazias e PCs ainda desconectados.
    fn next_2d(&self, from: Screen, edge: Edge) -> Option<Screen> {
        let p = self.pos(from);
        let (dx, dy) = edge.step();
        let (mut cx, mut cy) = (p.x + dx, p.y + dy);
        for _ in 0..16 {
            if self.local_pos == Pos2D::new(cx, cy) {
                return Some(Screen::Local);
            }
            if let Some(i) = self.remotes.iter().position(|r| r.pos == Pos2D::new(cx, cy) && r.size.is_some()) {
                return Some(Screen::Remote(i));
            }
            cx += dx;
            cy += dy;
        }
        None
    }

    /// Compatibilidade 1D (direita/esquerda).
    #[cfg(test)]
    fn next(&self, from: Screen, right: bool) -> Option<Screen> {
        self.next_2d(from, if right { Edge::Right } else { Edge::Left })
    }

    fn size(&self, i: usize) -> (i32, i32) {
        self.remotes[i].size.unwrap_or((2, 2))
    }

    fn send_move(&mut self) {
        let Screen::Remote(i) = self.at else { return };
        let (w, h) = self.size(i);
        let x = (self.rx as i64 * 65535 / (w - 1).max(1) as i64) as u16;
        let y = (self.ry as i64 * 65535 / (h - 1).max(1) as i64) as u16;
        self.pending.push((i, Input::Move { x, y }));
    }

    /// Solta o que ficou apertado no PC de fora em que o mouse estava.
    fn release_here(&mut self) {
        let Screen::Remote(i) = self.at else { return };
        let r = &mut self.remotes[i];
        let keys: Vec<_> = r.keys.drain().collect();
        let buttons = std::mem::take(&mut r.buttons);
        for (scan, extended) in keys {
            self.pending.push((i, Input::Key { scan, extended, down: false }));
        }
        for b in 0..5u8 {
            if buttons & 1 << b != 0 {
                self.pending.push((i, Input::Button { button: b, down: false }));
            }
        }
    }

    /// O mouse entra na tela `to` pela borda oposta à direção `edge`, na fração normalizada `along`
    /// (`[0.0, 1.0]` ao longo do eixo paralelo à borda — mapeia resoluções diferentes com precisão).
    fn enter_2d(&mut self, to: Screen, edge: Edge, along: f64) {
        let along = along.clamp(0.0, 1.0);
        self.release_here();
        if let Screen::Remote(i) = self.at {
            if to != self.at {
                self.pending.push((i, Input::Away));
            }
        }
        self.at = to;
        match to {
            Screen::Local => {
                super::cursor::show();
                let v = virtual_screen();
                let (x, y) = match edge {
                    Edge::Right => {
                        let x = v.left + 2;
                        let m = monitor_at(POINT { x, y: self.park.y });
                        (x, m.top + (along * (m.bottom - m.top - 1) as f64) as i32)
                    }
                    Edge::Left => {
                        let x = v.right - 3;
                        let m = monitor_at(POINT { x, y: self.park.y });
                        (x, m.top + (along * (m.bottom - m.top - 1) as f64) as i32)
                    }
                    Edge::Bottom => {
                        let y = v.top + 2;
                        let m = monitor_at(POINT { x: self.park.x, y });
                        (m.left + (along * (m.right - m.left - 1) as f64) as i32, y)
                    }
                    Edge::Top => {
                        let y = v.bottom - 3;
                        let m = monitor_at(POINT { x: self.park.x, y });
                        (m.left + (along * (m.right - m.left - 1) as f64) as i32, y)
                    }
                };
                set_cursor(x, y);
            }
            Screen::Remote(i) => {
                super::cursor::hide();
                let (w, h) = self.size(i);
                match edge {
                    Edge::Right => {
                        self.rx = 0;
                        self.ry = (along * (h - 1) as f64) as i32;
                    }
                    Edge::Left => {
                        self.rx = w - 1;
                        self.ry = (along * (h - 1) as f64) as i32;
                    }
                    Edge::Bottom => {
                        self.rx = (along * (w - 1) as f64) as i32;
                        self.ry = 0;
                    }
                    Edge::Top => {
                        self.rx = (along * (w - 1) as f64) as i32;
                        self.ry = h - 1;
                    }
                }
                self.send_move();
            }
        }
    }

    /// Compatibilidade 1D (direita/esquerda).
    #[cfg(test)]
    fn enter(&mut self, to: Screen, right: bool, fy: f64) {
        self.enter_2d(to, if right { Edge::Right } else { Edge::Left }, fy);
    }

    /// O mouse sai desta tela pelo ponto `p`, cruzando a borda `edge` rumo à tela `to`.
    fn leave_2d(&mut self, p: POINT, to: Screen, edge: Edge) {
        let m = monitor_at(p);
        let along = if edge.is_horizontal() {
            frac(p.y, m.top, m.bottom - 1)
        } else {
            frac(p.x, m.left, m.right - 1)
        };
        let (px, py) = match edge {
            Edge::Right => (p.x - PARK_IN, p.y),
            Edge::Left => (p.x + PARK_IN, p.y),
            Edge::Bottom => (p.x, p.y - PARK_IN),
            Edge::Top => (p.x, p.y + PARK_IN),
        };
        self.park = POINT { x: px.clamp(m.left + 1, m.right - 2), y: py.clamp(m.top + 1, m.bottom - 2) };
        self.mon = m;
        set_cursor(self.park.x, self.park.y);
        self.enter_2d(to, edge, along);
    }

    /// Volta o mouse para cá (a conexão caiu ou acabou), pela borda do lado daquele PC.
    fn come_back(&mut self) {
        if let Screen::Remote(i) = self.at {
            let (w, h) = self.size(i);
            let rp = self.remotes[i].pos;
            let (edge, along) = if (rp.x - self.local_pos.x).abs() >= (rp.y - self.local_pos.y).abs() {
                let e = if rp.x < self.local_pos.x { Edge::Right } else { Edge::Left };
                (e, frac(self.ry, 0, h - 1))
            } else {
                let e = if rp.y < self.local_pos.y { Edge::Bottom } else { Edge::Top };
                (e, frac(self.rx, 0, w - 1))
            };
            self.enter_2d(Screen::Local, edge, along);
        }
    }

    /// Aplica deslocamento relativo `(dx, dy)` (1000 Hz `WM_INPUT` sem aceleração ou delta de hook)
    /// na tela remota ativa, respeitando transições 2D em todas as 4 bordas.
    fn apply_remote_delta(&mut self, dx: i32, dy: i32, is_raw: bool) -> bool {
        let Screen::Remote(i) = self.at else { return false };
        if dx == 0 && dy == 0 {
            return true;
        }
        let (w, h) = self.size(i);
        self.rx += dx;
        self.ry += dy;
        if !self.locked {
            if self.rx < 0 || self.rx > w - 1 {
                let edge = if self.rx > w - 1 { Edge::Right } else { Edge::Left };
                if let Some(to) = self.next_2d(self.at, edge) {
                    let fy = frac(self.ry.clamp(0, h - 1), 0, h - 1);
                    self.enter_2d(to, edge, fy);
                    return true;
                }
            }
            if self.ry < 0 || self.ry > h - 1 {
                let edge = if self.ry > h - 1 { Edge::Bottom } else { Edge::Top };
                if let Some(to) = self.next_2d(self.at, edge) {
                    let fx = frac(self.rx.clamp(0, w - 1), 0, w - 1);
                    self.enter_2d(to, edge, fx);
                    return true;
                }
            }
        }
        self.rx = self.rx.clamp(0, w - 1);
        self.ry = self.ry.clamp(0, h - 1);
        if is_raw && self.forward_rel {
            let mut rel = Vec::with_capacity(2);
            super::pointer::coalesce_rel(&mut rel, dx, dy);
            for ev in rel {
                self.pending.push((i, ev));
            }
        } else {
            self.send_move();
        }
        true
    }

    /// Entrada bruta de 1000 Hz (`WM_INPUT`, zero aceleração do Windows).
    fn raw_delta(&mut self, dx: i32, dy: i32) {
        self.last_raw = Some(Instant::now());
        if matches!(self.at, Screen::Remote(_)) {
            self.apply_remote_delta(dx, dy, true);
        }
    }

    /// Devolve verdadeiro para o evento não chegar a este PC.
    fn mouse(&mut self, msg: u32, m: &MSLLHOOKSTRUCT) -> bool {
        match msg {
            WM_MOUSEMOVE => self.moved(m.pt),
            WM_LBUTTONDOWN | WM_LBUTTONUP => self.button(0, msg == WM_LBUTTONDOWN),
            WM_RBUTTONDOWN | WM_RBUTTONUP => self.button(1, msg == WM_RBUTTONDOWN),
            WM_MBUTTONDOWN | WM_MBUTTONUP => self.button(2, msg == WM_MBUTTONDOWN),
            WM_XBUTTONDOWN | WM_XBUTTONUP => {
                let b = if (m.mouseData >> 16) as u16 == XBUTTON2 { 4 } else { 3 };
                self.button(b, msg == WM_XBUTTONDOWN)
            }
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => match self.at {
                Screen::Remote(i) => {
                    self.pending.push((i, Input::Wheel { delta: (m.mouseData >> 16) as u16 as i16, horizontal: msg == WM_MOUSEHWHEEL }));
                    true
                }
                Screen::Local => false,
            },
            _ => false,
        }
    }

    fn moved(&mut self, p: POINT) -> bool {
        let Screen::Remote(_) = self.at else {
            // Travado, ou arrastando algo: o mouse não passa.
            if self.locked || [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON].iter().any(|v| down(v.0)) {
                return false;
            }
            let v = virtual_screen();
            let edge = if p.x >= v.right - 1 {
                Edge::Right
            } else if p.x <= v.left {
                Edge::Left
            } else if p.y <= v.top {
                Edge::Top
            } else if p.y >= v.bottom - 1 {
                Edge::Bottom
            } else {
                return false;
            };
            return match self.next_2d(Screen::Local, edge) {
                Some(to) => {
                    self.leave_2d(p, to, edge);
                    true
                }
                None => false,
            };
        };
        // Quando `WM_INPUT` entregou delta cru há <100 ms, o hook só bloqueia o cursor local;
        // após 100 ms sem raw delta, ponteiros absolutos (touchpad/caneta/RDP) continuam funcionando.
        if self.last_raw.is_some_and(|t| t.elapsed() < Duration::from_millis(100)) {
            return true;
        }
        let (dx, dy) = (p.x - self.park.x, p.y - self.park.y);
        self.apply_remote_delta(dx, dy, false)
    }

    fn button(&mut self, b: u8, pressed: bool) -> bool {
        let Screen::Remote(i) = self.at else { return false };
        let r = &mut self.remotes[i];
        if pressed {
            r.buttons |= 1 << b;
        } else {
            r.buttons &= !(1 << b);
        }
        self.pending.push((i, Input::Button { button: b, down: pressed }));
        true
    }

    /// O atalho de travar: liga e desliga a trava, e não vai para lugar nenhum.
    fn lock_key_event(&mut self, vk: u32, up: bool, mods: u32, injected: bool) -> bool {
        if vk != self.lock_key.1 {
            return false;
        }
        if up {
            return std::mem::take(&mut self.lock_held);
        }
        if self.lock_held {
            return true;
        }
        // Só a pessoa trava: programas que acertam o LED do Scroll Lock mandam a tecla sozinhos,
        // e cada toque deles acendia e apagava o aviso sem ninguém ter apertado nada.
        if injected || mods != self.lock_key.0 {
            return false;
        }
        self.lock_held = true;
        self.locked = !self.locked;
        eprintln!("{}", if self.locked { "mouse travado nesta tela" } else { "mouse destravado" });
        super::notice(if self.locked { "Mouse travado nesta tela" } else { "Mouse destravado" }, "");
        true
    }

    fn key(&mut self, k: &KBDLLHOOKSTRUCT) -> bool {
        let up = k.flags.0 & LLKHF_UP.0 != 0;
        let vk = k.vkCode;
        let mods = mods_now(down(VK_CONTROL.0), down(VK_MENU.0), down(VK_SHIFT.0));
        if self.lock_key_event(vk, up, mods, k.flags.0 & LLKHF_INJECTED.0 != 0) {
            return true;
        }
        let Screen::Remote(i) = self.at else {
            if up {
                self.local_keys.remove(&vk);
            } else {
                self.local_keys.insert(vk);
            }
            return false;
        };
        // Apertada aqui antes de o mouse sair: a repetição e o soltar ficam aqui.
        if self.local_keys.contains(&vk) {
            if up {
                self.local_keys.remove(&vk);
            }
            return false;
        }
        let r = &mut self.remotes[i];
        if r.perms & KEYBOARD == 0 {
            return false;
        }
        let key = (k.scanCode as u16, k.flags.0 & LLKHF_EXTENDED.0 != 0);
        if up {
            r.keys.remove(&key);
        } else {
            r.keys.insert(key);
        }
        self.pending.push((i, Input::Key { scan: key.0, extended: key.1, down: !up }));
        true
    }
}

unsafe extern "system" fn mouse_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let m = &*(l.0 as *const MSLLHOOKSTRUCT);
        if let Ok(mut g) = STATE.lock() {
            if g.as_mut().is_some_and(|s| s.mouse(w.0 as u32, m)) {
                return LRESULT(1);
            }
        }
    }
    CallNextHookEx(None, code, w, l)
}

unsafe extern "system" fn key_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let k = &*(l.0 as *const KBDLLHOOKSTRUCT);
        if let Ok(mut g) = STATE.lock() {
            if g.as_mut().is_some_and(|s| s.key(k)) {
                return LRESULT(1);
            }
        }
    }
    CallNextHookEx(None, code, w, l)
}

/// Janela oculta `HWND_MESSAGE` para receber `WM_INPUT` de mouse a 1000 Hz sem aceleração.
unsafe extern "system" fn raw_wnd_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == WM_INPUT {
        let mut raw = RAWINPUT::default();
        let mut sz = std::mem::size_of::<RAWINPUT>() as u32;
        let got = GetRawInputData(HRAWINPUT(l.0 as *mut _), RID_INPUT, Some(&mut raw as *mut _ as *mut _), &mut sz, std::mem::size_of::<RAWINPUTHEADER>() as u32);
        if got != u32::MAX && raw.header.dwType == RIM_TYPEMOUSE.0 {
            let m = raw.data.mouse;
            if (m.usFlags.0 & MOUSE_MOVE_ABSOLUTE.0) == 0 && (m.lLastX != 0 || m.lLastY != 0) {
                if let Ok(mut g) = STATE.lock() {
                    if let Some(s) = g.as_mut() {
                        s.raw_delta(m.lLastX, m.lLastY);
                    }
                }
            }
        }
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, w, l)
}

/// Os ganchos precisam de uma thread com fila de mensagens; WM_QUIT encerra.
fn hooks() {
    unsafe {
        let mut msg = MSG::default();
        // Cria a fila antes de dizer quem é, para o WM_QUIT não se perder.
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
        HOOK_THREAD.store(GetCurrentThreadId(), Ordering::SeqCst);

        // Registra janela somente-mensagens para Raw Input de mouse (1000 Hz zero aceleração).
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls = w!("PrismaKvmRawInput");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(raw_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        let raw_hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            cls,
            w!(""),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(hinst.into()),
            None,
        )
        .ok();
        if let Some(hwnd) = raw_hwnd {
            let dev = RAWINPUTDEVICE {
                usUsagePage: 0x01,
                usUsage: 0x02,
                dwFlags: RIDEV_INPUTSINK,
                hwndTarget: hwnd,
            };
            let _ = RegisterRawInputDevices(&[dev], std::mem::size_of::<RAWINPUTDEVICE>() as u32);
        }

        let m = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), None, 0);
        let k = SetWindowsHookExW(WH_KEYBOARD_LL, Some(key_hook), None, 0);
        if m.is_err() || k.is_err() {
            eprintln!("não deu para vigiar o mouse e o teclado deste PC");
        }
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if let Ok(h) = m {
            let _ = UnhookWindowsHookEx(h);
        }
        if let Ok(h) = k {
            let _ = UnhookWindowsHookEx(h);
        }
        if let Some(hwnd) = raw_hwnd {
            let _ = DestroyWindow(hwnd);
        }
    }
}

// ---------- Quem controla ----------

/// Lê o arranjo: `eu|meio,nome|direita,nome|esquerda`. Sem `eu`, este PC fica na posição
/// das opções do Cliente; um PC sem posição vai para a primeira livre ao lado deste.
#[cfg(test)]
fn layout(arg: &str, default_me: u8) -> (u8, Vec<(String, u8)>) {
    let mut me = None;
    let mut list: Vec<(String, Option<u8>)> = Vec::new();
    for item in arg.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let (name, slot) = match item.rsplit_once('|') {
            Some((n, s)) => (n.trim(), slot_parse(s)),
            None => (item, None),
        };
        if name == "eu" {
            me = slot;
        } else {
            list.push((name.to_string(), slot));
        }
    }
    let me = me.unwrap_or(default_me);
    let mut taken = vec![me];
    let mut out = Vec::new();
    for (name, slot) in &list {
        if let Some(s) = slot.filter(|s| !taken.contains(s)) {
            taken.push(s);
            out.push((name.clone(), s));
        }
    }
    for (name, slot) in list {
        if out.iter().any(|o| o.0 == name) {
            continue;
        }
        if slot.is_some() {
            eprintln!("«{name}» ficou fora: a posição dele já tem outra tela");
            continue;
        }
        // Do lado deste PC primeiro: direita, esquerda, e depois o que sobrar.
        let order = [me as i32 + 1, me as i32 - 1, me as i32 + 2, me as i32 - 2];
        match order.into_iter().filter(|s| (0..SLOTS as i32).contains(s)).map(|s| s as u8).find(|s| !taken.contains(s)) {
            Some(s) => {
                taken.push(s);
                out.push((name, s));
            }
            None => eprintln!("«{name}» ficou fora: as três posições já têm tela"),
        }
    }
    (me, out)
}

/// Lê um arranjo 2D livre: `eu|1:0,pcA|cima,pcB|baixo,pcC|direita,pcD|-1:1`.
/// Suporta também os nomes 1D legados (`esquerda`, `meio`, `direita`) e coordenadas `x:y`.
pub fn layout_2d(arg: &str, default_me: Pos2D) -> (Pos2D, Vec<(String, Pos2D)>) {
    let mut me = None;
    let mut raw: Vec<(String, Option<String>)> = Vec::new();
    for item in arg.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let (name, pos_s) = match item.rsplit_once('|') {
            Some((n, s)) => (n.trim(), Some(s.trim().to_string())),
            None => (item, None),
        };
        if name == "eu" {
            me = pos_s.as_deref().and_then(|s| pos_parse(s, default_me));
        } else {
            raw.push((name.to_string(), pos_s));
        }
    }
    let me = me.unwrap_or(default_me);
    let mut taken = vec![me];
    let mut out = Vec::new();
    let mut pending = Vec::new();
    for (name, pos_s) in raw {
        match pos_s.as_deref().and_then(|s| pos_parse(s, me)) {
            Some(p) if !taken.contains(&p) => {
                taken.push(p);
                out.push((name, p));
            }
            Some(_) => eprintln!("«{name}» ficou fora: a posição dele já tem outra tela"),
            None => pending.push(name),
        }
    }
    let fallback = [
        Pos2D::new(me.x + 1, me.y),
        Pos2D::new(me.x - 1, me.y),
        Pos2D::new(me.x, me.y - 1),
        Pos2D::new(me.x, me.y + 1),
        Pos2D::new(me.x + 2, me.y),
        Pos2D::new(me.x - 2, me.y),
    ];
    for name in pending {
        if let Some(p) = fallback.into_iter().find(|p| !taken.contains(p)) {
            taken.push(p);
            out.push((name, p));
        } else {
            eprintln!("«{name}» ficou fora: sem posição livre ao redor");
        }
    }
    (me, out)
}

/// `--stream-mouse=eu|meio,nome|direita,...`: usa o mouse e o teclado daqui nos PCs pareados,
/// cada um na sua posição (1D ou 2D livre: esquerda, direita, cima, baixo ou `x:y`).
pub fn control(arg: &str) {
    unsafe {
        let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let co = ClientOpts::load();
    let effective = if arg.is_empty() && !co.screens_2d.is_empty() { co.screens_2d.as_str() } else { arg };
    let default_me = Pos2D::from_slot(co.screens.iter().position(|s| s == "eu").unwrap_or(1) as u8);
    let (me, targets) = layout_2d(effective, default_me);
    if targets.is_empty() {
        return eprintln!("nenhum PC para usar o mouse e o teclado daqui");
    }
    run_2d(me, targets, co.key_lock, co.relative_mouse);
}

/// Uma conexão aberta com um PC do arranjo.
struct Peer {
    link: Arc<dyn Link>,
    /// Imagem ou arquivos com este PC.
    rich: super::clip::Rich,
    name: String,
    /// Avisa a linha da conexão que pode fechar.
    done: Arc<AtomicBool>,
    history: VecDeque<Input>,
    first: u32,
    /// Eventos do fim de `history` que ainda não foram mandados nenhuma vez.
    unsent: usize,
    last_input: Instant,
    last_send: Instant,
    last_ping: Instant,
    heard: Instant,
    perms: u8,
    lat: super::LatLog,
}

enum Event {
    Up { i: usize, link: Arc<dyn Link>, name: String, w: u32, h: u32, perms: u8, done: Arc<AtomicBool> },
    /// A linha da conexão acabou (não conectou, foi recusada ou fechou).
    Gone(usize),
}

/// Pede mouse e teclado ao host e espera o Info. Devolve tamanho e permissões.
fn handshake(link: &Arc<dyn Link>, name: &str) -> Option<(u32, u32, u8)> {
    let bye = || {
        let mut out = Vec::new();
        write(&mut out, &Msg::Bye);
        link.send(&out);
        link.send(&out);
    };
    // Um host de versão anterior trata isto como quem assiste: vai a tela de verdade daqui,
    // para ele não estranhar, e ele se revela mandando vídeo (quadros por segundo acima de zero).
    let mon = monitor_rect(unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) });
    let mut hello = Vec::new();
    let (w, h) = ((mon.right - mon.left) as u32, (mon.bottom - mon.top) as u32);
    write(&mut hello, &Msg::Hello { w, h, hz: 60, codecs: codec_bit(Codec::H264), pid: std::process::id(), flags: NO_VIDEO });
    let mut buf = vec![0u8; 2048];
    let start = Instant::now();
    let mut last_hello = start - Duration::from_secs(2);
    loop {
        if start.elapsed() > Duration::from_secs(15) {
            eprintln!("«{name}» não respondeu ao pedido de mouse e teclado");
            bye();
            return None;
        }
        if last_hello.elapsed() > Duration::from_secs(1) {
            link.send(&hello);
            last_hello = Instant::now();
        }
        match link.recv(&mut buf, Duration::from_millis(100)) {
            Poll::Got(n) => match read(&buf[..n]) {
                Some(Msg::Info { fps, .. }) if fps != 0 => {
                    eprintln!("«{name}» tem uma versão do Prisma sem mouse e teclado entre PCs: atualize o Prisma lá");
                    bye();
                    return None;
                }
                Some(Msg::Info { perms, .. }) if perms & MOUSE == 0 => {
                    eprintln!("«{name}» não deu a este PC a permissão de mouse");
                    bye();
                    return None;
                }
                Some(Msg::Info { w, h, perms, .. }) => return Some((w, h, perms)),
                Some(Msg::Bye) => {
                    eprintln!("«{name}» recusou: este PC não tem a permissão de mouse lá");
                    return None;
                }
                _ => {}
            },
            Poll::Closed => {
                eprintln!("a conexão com «{name}» fechou");
                return None;
            }
            _ => {}
        }
    }
}

fn run_2d(me: Pos2D, targets: Vec<(String, Pos2D)>, lock_key: Keys, forward_rel: bool) {
    let positions: Vec<Pos2D> = targets.iter().map(|t| t.1).collect();
    *STATE.lock().unwrap() = Some(State::new_2d(me, &positions, lock_key, forward_rel));
    // Cada PC conecta na sua linha; a conexão fica aberta até esta avisar.
    let (tx, rx) = mpsc::channel::<Event>();
    for (i, (target, _)) in targets.iter().enumerate() {
        let (tx, target) = (tx.clone(), target.clone());
        let _ = std::thread::Builder::new().name(format!("mouse-teclado-{i}")).spawn(move || {
            super::net::with_host(&target, |link, name| {
                let Some((w, h, perms)) = handshake(&link, name) else { return };
                let done = Arc::new(AtomicBool::new(false));
                let _ = tx.send(Event::Up { i, link, name: name.to_string(), w, h, perms, done: done.clone() });
                while !done.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(50));
                }
            });
            let _ = tx.send(Event::Gone(i));
        });
    }
    drop(tx);
    let hook_thread = std::thread::Builder::new().name("mouse-teclado-ganchos".into()).spawn(hooks).ok();
    eprintln!("este PC fica na posição {}; {} trava o mouse na tela em que ele está", me.label(), crate::config::Hotkey::new(lock_key.0, lock_key.1).label());

    let mut peers: Vec<Option<Peer>> = (0..targets.len()).map(|_| None).collect();
    let mut lines = targets.len();
    let mut out = Vec::with_capacity(64);
    let mut pkt = Vec::with_capacity(INPUT_SIZE * INPUT_KEEP + 16);
    let mut buf = vec![0u8; 2048];
    let mut clip: Option<super::clip::Clip> = None;
    let mut clip_in = super::clip::Pieces::default();
    let mut clip_id = 0u16;
    let send_input = |p: &mut Peer, pkt: &mut Vec<u8>| {
        let list: Vec<Input> = p.history.iter().copied().collect();
        write_input(pkt, p.first, &list);
        p.link.send(pkt);
        p.last_send = Instant::now();
        p.unsent = 0;
    };
    // Fecha a conexão com um PC: o mouse volta se estava lá, e o que ficou apertado é solto.
    let drop_peer = |peers: &mut Vec<Option<Peer>>, i: usize, why: &str, out: &mut Vec<u8>, pkt: &mut Vec<u8>| {
        let Some(mut p) = peers[i].take() else { return };
        eprintln!("«{}» {why}", p.name);
        let fresh: Vec<Input> = {
            let mut g = STATE.lock().unwrap();
            let s = g.as_mut().unwrap();
            if s.at == Screen::Remote(i) {
                s.come_back();
            }
            s.remotes[i].size = None;
            let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut s.pending).into_iter().partition(|e| e.0 == i);
            s.pending = rest;
            mine.into_iter().map(|e| e.1).collect()
        };
        if !fresh.is_empty() {
            for e in fresh {
                push(&mut p, e, pkt);
            }
            send_input(&mut p, pkt);
            send_input(&mut p, pkt);
        }
        write(out, &Msg::Bye);
        p.link.send(out);
        p.link.send(out);
        p.done.store(true, Ordering::Relaxed);
    };
    while lines > 0 {
        while let Ok(ev) = rx.try_recv() {
            match ev {
                Event::Up { i, link, name, w, h, perms, done } => {
                    let now_ = Instant::now();
                    if let Some(s) = STATE.lock().unwrap().as_mut() {
                        let r = &mut s.remotes[i];
                        r.size = Some((w.max(2) as i32, h.max(2) as i32));
                        r.perms = perms;
                    }
                    eprintln!("pronto: «{name}» ({w}×{h}) fica na posição {}", positions[i].label());
                    if perms & KEYBOARD == 0 {
                        eprintln!("«{name}» não deu a permissão de teclado: lá só vai o mouse");
                    }
                    peers[i] = Some(Peer { lat: super::LatLog::new("").of(&name), rich: Default::default(), link, name, done, history: VecDeque::new(), first: 0, unsent: 0, last_input: now_, last_send: now_, last_ping: now_ - Duration::from_secs(1), heard: now_, perms });
                }
                Event::Gone(i) => {
                    lines -= 1;
                    drop_peer(&mut peers, i, "saiu", &mut out, &mut pkt);
                }
            }
        }
        if peers.iter().all(Option::is_none) {
            std::thread::sleep(Duration::from_millis(20));
            continue;
        }
        let copy = peers.iter().flatten().any(|p| p.perms & COPY != 0);
        if clip.is_none() && copy {
            clip = Some(super::clip::start());
        }
        if let Some(c) = &clip {
            while let Ok(t) = c.changed.try_recv() {
                clip_id = clip_id.wrapping_add(1);
                let pk = super::clip::packets(&t, clip_id);
                for p in peers.iter().flatten().filter(|p| p.perms & COPY != 0) {
                    for k in pk.iter().chain(pk.iter()) {
                        p.link.send(k);
                    }
                }
            }
            while let Ok(b) = c.rich.try_recv() {
                clip_id = clip_id.wrapping_add(1);
                for p in peers.iter_mut().flatten().filter(|p| p.perms & COPY != 0) {
                    p.rich.offer(clip_id, b.clone(), &*p.link);
                }
            }
            let now_ = Instant::now();
            for p in peers.iter_mut().flatten().filter(|p| p.perms & COPY != 0) {
                p.rich.tick(&*p.link, now_);
            }
        }
        // Os eventos novos vão na hora; os recentes vão de novo por um instante, contra perda.
        let fresh = STATE.lock().ok().and_then(|mut g| g.as_mut().map(|s| std::mem::take(&mut s.pending))).unwrap_or_default();
        for (i, e) in fresh {
            if let Some(p) = peers[i].as_mut() {
                push(p, e, &mut pkt);
                p.last_input = Instant::now();
            }
        }
        let mut gone: Vec<(usize, &str)> = Vec::new();
        for (i, slot) in peers.iter_mut().enumerate() {
            let Some(p) = slot else { continue };
            if p.last_ping.elapsed() > Duration::from_millis(500) {
                write(&mut out, &Msg::Ping { t: now(), gpu: false });
                p.link.send(&out);
                p.last_ping = Instant::now();
            }
            if !p.history.is_empty() && (p.last_input > p.last_send || (p.last_input.elapsed() < Duration::from_millis(300) && p.last_send.elapsed() > Duration::from_millis(30))) {
                send_input(p, &mut pkt);
            }
            match p.link.recv(&mut buf, Duration::from_millis(1)) {
                Poll::Got(n) => {
                    p.heard = Instant::now();
                    match read(&buf[..n]) {
                        Some(Msg::Pong { t, .. }) => p.lat.add((now() - t) as f64 / 10_000.0, None),
                        Some(Msg::Bye) => gone.push((i, "encerrou a conexão")),
                        Some(Msg::Info { perms, .. }) => {
                            p.perms = perms;
                            if let Some(s) = STATE.lock().unwrap().as_mut() {
                                s.remotes[i].perms = perms;
                            }
                        }
                        Some(Msg::Clip { id, part, parts, data }) => {
                            if let (Some(c), Some(t)) = (&clip, clip_in.add(id, part, parts, data)) {
                                let _ = c.set.send(t);
                            }
                        }
                        Some(m @ (Msg::ClipOffer { .. } | Msg::ClipWant { .. } | Msg::ClipData { .. })) if p.perms & COPY != 0 => {
                            if let Some(c) = &clip {
                                if let Some(b) = p.rich.on(&m, &*p.link) {
                                    let _ = c.set_rich.send(b);
                                }
                            }
                        }
                        _ => {}
                    }
                }
                Poll::Closed => gone.push((i, "fechou a conexão")),
                _ => {}
            }
            if p.heard.elapsed() > SILENCE {
                gone.push((i, "parou de responder"));
            }
        }
        for (i, why) in gone {
            drop_peer(&mut peers, i, why, &mut out, &mut pkt);
        }
    }
    *STATE.lock().unwrap() = None;
    super::cursor::show();
    if let Some(t) = hook_thread {
        while HOOK_THREAD.load(Ordering::SeqCst) == 0 && !t.is_finished() {
            std::thread::sleep(Duration::from_millis(5));
        }
        unsafe {
            let _ = PostThreadMessageW(HOOK_THREAD.load(Ordering::SeqCst), WM_QUIT, WPARAM(0), LPARAM(0));
        }
        let _ = t.join();
    }
}

fn push(p: &mut Peer, e: Input, pkt: &mut Vec<u8>) {
    // Mais de INPUT_KEEP de uma vez: manda o que juntou antes que o mais velho saia sem ter ido.
    if p.unsent == INPUT_KEEP {
        let list: Vec<Input> = p.history.iter().copied().collect();
        write_input(pkt, p.first, &list);
        p.link.send(pkt);
        p.unsent = 0;
    }
    p.unsent += 1;
    p.history.push_back(e);
    if p.history.len() > INPUT_KEEP {
        p.history.pop_front();
        p.first = p.first.wrapping_add(1);
    }
}

// ---------- Quem é controlado ----------

/// Um PC pareado usa o mouse e o teclado daqui, sem vídeo: os eventos vão para o monitor que
/// o Compartilhar tela transmitiria.
pub(super) fn serve(link: Arc<dyn Link>, perms: u8, name: String) {
    let mut out = Vec::with_capacity(64);
    if perms & MOUSE == 0 {
        eprintln!("«{name}» pediu mouse e teclado, mas não tem a permissão de mouse aqui");
        write(&mut out, &Msg::Bye);
        link.send(&out);
        link.send(&out);
        return;
    }
    let mon = host::pick_monitor(Opts::load().monitor);
    let r = monitor_rect(mon);
    let mut info = Vec::new();
    write(
        &mut info,
        &Msg::Info { codec: VideoCodec::Std(Codec::H264), w: (r.right - r.left) as u32, h: (r.bottom - r.top) as u32, fps: 0, perms, recover: false, hdr10: false, yuv444: false, priority: 255, deep: false },
    );
    link.send(&info);
    let mut inj = host::Injector::new(mon, perms);
    host::watch_host_input();
    // Desde quando o cursor daqui está escondido (o mouse foi para outro PC).
    let mut hidden_at: Option<i64> = None;
    eprintln!("«{name}» usa o mouse e o teclado daqui");
    crate::config::log(&format!("compartilhar: «{name}» usa o mouse e o teclado deste PC"));
    let mut clip = (perms & COPY != 0).then(super::clip::start);
    let mut clip_in = super::clip::Pieces::default();
    let mut clip_id = 0u16;
    let mut rich = super::clip::Rich::default();
    let mut buf = vec![0u8; 2048];
    let mut heard = Instant::now();
    loop {
        if let Some(c) = &clip {
            while let Ok(t) = c.changed.try_recv() {
                clip_id = clip_id.wrapping_add(1);
                let pk = super::clip::packets(&t, clip_id);
                for p in pk.iter().chain(pk.iter()) {
                    link.send(p);
                }
            }
            while let Ok(b) = c.rich.try_recv() {
                clip_id = clip_id.wrapping_add(1);
                rich.offer(clip_id, b, &*link);
            }
            rich.tick(&*link, Instant::now());
        }
        match link.recv(&mut buf, Duration::from_millis(20)) {
            Poll::Got(n) => {
                heard = Instant::now();
                match read(&buf[..n]) {
                    // Repetido contra perda: a resposta vai de novo.
                    Some(Msg::Hello { .. }) => link.send(&info),
                    Some(Msg::Ping { t, .. }) => {
                        write(&mut out, &Msg::Pong { t, host: now(), gpu: None });
                        link.send(&out);
                    }
                    Some(Msg::Input { first, events }) => {
                        // O evento mais novo diz onde o mouse está: saiu daqui, ou voltou.
                        match events.chunks(INPUT_SIZE).filter_map(Input::get).last() {
                            Some(Input::Away) if hidden_at.is_none() => {
                                super::cursor::hide();
                                hidden_at = Some(host::ms_now());
                            }
                            Some(Input::Away) => {}
                            Some(_) if hidden_at.is_some() => {
                                super::cursor::show();
                                hidden_at = None;
                            }
                            _ => {}
                        }
                        inj.apply(first, events)
                    }
                    Some(Msg::Clip { id, part, parts, data }) => {
                        if let (Some(c), Some(t)) = (&clip, clip_in.add(id, part, parts, data)) {
                            let _ = c.set.send(t);
                        }
                    }
                    Some(m @ (Msg::ClipOffer { .. } | Msg::ClipWant { .. } | Msg::ClipData { .. })) => {
                        if let Some(c) = &clip {
                            if let Some(b) = rich.on(&m, &*link) {
                                let _ = c.set_rich.send(b);
                            }
                        }
                    }
                    Some(Msg::Bye) => break,
                    _ => {}
                }
            }
            Poll::Closed => break,
            _ => {}
        }
        // O mouse daqui se mexeu, ou alguém usa este PC pelo Compartilhar tela: o cursor volta.
        if hidden_at.is_some_and(|t| host::HOST_MOUSE_MS.load(Ordering::Relaxed).max(host::GUEST_INPUT_MS.load(Ordering::Relaxed)) > t) {
            super::cursor::show();
            hidden_at = None;
        }
        if heard.elapsed() > SILENCE {
            break;
        }
    }
    super::cursor::show();
    inj.release();
    clip.take();
    eprintln!("«{name}» parou de usar o mouse e o teclado daqui");
    crate::config::log(&format!("compartilhar: «{name}» parou de usar o mouse e o teclado deste PC"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::MOD_CTRL;

    fn connected(s: &mut State) {
        for r in &mut s.remotes {
            r.size = Some((1920, 1080));
            r.perms = MOUSE | KEYBOARD;
        }
    }

    #[test]
    fn back_to_this_pc() {
        // Este PC no meio, um à direita.
        let mut s = State::new(1, &[2], (0, 0x91));
        connected(&mut s);
        s.park = POINT { x: 100, y: 100 };
        s.enter(Screen::Remote(0), true, 0.5);
        assert_eq!((s.at, s.rx, s.ry), (Screen::Remote(0), 0, 539));
        assert!(s.moved(POINT { x: 150, y: 100 }));
        assert_eq!(s.rx, 50);
        // Muito para a direita: não há tela, para na borda.
        s.moved(POINT { x: 100 + 5000, y: 100 });
        assert_eq!(s.rx, 1919);
        s.remotes[0].buttons = 1;
        s.remotes[0].keys.insert((30, false));
        s.pending.clear();
        // Para a esquerda além da borda: volta para cá, soltando o que ficou apertado.
        s.moved(POINT { x: 100 - 3000, y: 100 });
        assert_eq!(s.at, Screen::Local);
        assert!(s.pending.contains(&(0, Input::Button { button: 0, down: false })));
        assert!(s.pending.contains(&(0, Input::Key { scan: 30, extended: false, down: false })));
    }

    #[test]
    fn from_screen_to_screen() {
        // Este PC à esquerda, um no meio e outro à direita: do meio passa direto para a direita.
        let mut s = State::new(0, &[1, 2], (0, 0x91));
        connected(&mut s);
        s.park = POINT { x: 100, y: 100 };
        s.enter(Screen::Remote(0), true, 0.0);
        s.remotes[0].buttons = 2;
        s.pending.clear();
        s.moved(POINT { x: 100 + 2000, y: 100 });
        assert_eq!((s.at, s.rx), (Screen::Remote(1), 0));
        assert!(s.pending.contains(&(0, Input::Button { button: 1, down: false })));
        assert!(matches!(s.pending.last(), Some((1, Input::Move { .. }))));
        // Sem conexão com o do meio, a direita fica ao lado deste.
        s.remotes[0].size = None;
        assert_eq!(s.next(Screen::Local, true), Some(Screen::Remote(1)));
        assert_eq!(s.next(Screen::Remote(1), false), Some(Screen::Local));
        assert_eq!(s.next(Screen::Local, false), None);
    }

    #[test]
    fn lock_keeps_the_mouse() {
        let mut s = State::new(1, &[0], (MOD_CTRL, 0x4C));
        connected(&mut s);
        s.park = POINT { x: 100, y: 100 };
        s.enter(Screen::Remote(0), false, 0.5);
        // Sem o Ctrl, a tecla não é o atalho.
        assert!(!s.lock_key_event(0x4C, false, 0, false));
        // Mandada por um programa: não trava nada.
        assert!(!s.lock_key_event(0x4C, false, MOD_CTRL, true));
        assert!(!s.locked);
        assert!(s.lock_key_event(0x4C, false, MOD_CTRL, false));
        assert!(s.lock_key_event(0x4C, true, MOD_CTRL, false));
        assert!(s.locked);
        s.moved(POINT { x: 100 + 3000, y: 100 });
        assert_eq!((s.at, s.rx), (Screen::Remote(0), 1919));
        s.lock_key_event(0x4C, false, MOD_CTRL, false);
        s.lock_key_event(0x4C, true, MOD_CTRL, false);
        s.moved(POINT { x: 100 + 10, y: 100 });
        assert_eq!(s.at, Screen::Local);
    }

    #[test]
    fn layout_and_slots() {
        assert_eq!(slot_parse("esquerda"), Some(0));
        assert_eq!(slot_parse("2"), Some(2));
        assert_eq!(slot_parse("x"), None);
        assert_eq!(layout("eu|esquerda,a|direita,b", 1), (0, vec![("a".into(), 2), ("b".into(), 1)]));
        // Sem posição: ao lado deste, primeiro à direita.
        assert_eq!(layout("a,b", 1), (1, vec![("a".into(), 2), ("b".into(), 0)]));
        // Posição repetida: o segundo fica fora.
        assert_eq!(layout("a|meio,b|meio", 0), (0, vec![("a".into(), 1)]));
        assert_eq!(layout("a,b,c", 1).1.len(), 2);
    }

    #[test]
    fn topology_2d_all_four_edges_and_mixed_resolutions() {
        // Arranjo em cruz 2D: eu em (1, 0), cima em (1, -1) 4K, baixo em (1, 1) 1080p, esquerda em (0, 0), direita em (2, 0).
        let (me, list) = layout_2d("eu|1:0,top|cima,bot|baixo,left|esquerda,right|direita", Pos2D::new(1, 0));
        assert_eq!(me, Pos2D::new(1, 0));
        let positions: Vec<Pos2D> = list.iter().map(|x| x.1).collect();
        let mut s = State::new_2d(me, &positions, (0, 0x91), false);
        s.remotes[0].size = Some((3840, 2160)); // top 4K
        s.remotes[1].size = Some((1920, 1080)); // bot 1080p
        s.remotes[2].size = Some((2560, 1440)); // left 1440p
        s.remotes[3].size = Some((1920, 1080)); // right 1080p

        assert_eq!(s.next_2d(Screen::Local, Edge::Top), Some(Screen::Remote(0)));
        assert_eq!(s.next_2d(Screen::Local, Edge::Bottom), Some(Screen::Remote(1)));
        assert_eq!(s.next_2d(Screen::Local, Edge::Left), Some(Screen::Remote(2)));
        assert_eq!(s.next_2d(Screen::Local, Edge::Right), Some(Screen::Remote(3)));

        // Entra em top (4K) pelo meio da borda inferior (along = 0.5 => x ~ 1919, y = 2159).
        s.enter_2d(Screen::Remote(0), Edge::Top, 0.5);
        assert_eq!(s.at, Screen::Remote(0));
        assert_eq!(s.ry, 2159);
        assert!((s.rx - 1919).abs() <= 1);

        // Move para baixo além da borda inferior de top => volta para Local.
        s.park = POINT { x: 100, y: 100 };
        s.moved(POINT { x: 100, y: 110 });
        assert_eq!(s.at, Screen::Local);

        // Entra em bot (1080p) pela borda superior com 25% da largura => x ~ 480, y = 0.
        s.enter_2d(Screen::Remote(1), Edge::Bottom, 0.25);
        assert_eq!(s.at, Screen::Remote(1));
        assert_eq!(s.ry, 0);
        assert!((s.rx - 479).abs() <= 1);
    }

    #[test]
    fn raw_delta_1000hz_zero_accel_and_edge_crossing() {
        let mut s = State::new_2d(Pos2D::new(0, 0), &[Pos2D::new(1, 0)], (0, 0x91), true);
        s.remotes[0].size = Some((1920, 1080));
        s.enter_2d(Screen::Remote(0), Edge::Right, 0.5);
        s.pending.clear();

        // Deltas crus 1000 Hz encaminham Input::Rel sem aceleração.
        s.raw_delta(12, -4);
        s.raw_delta(8, 2);
        assert!(s.last_raw.is_some());
        assert_eq!(s.rx, 20);
        assert_eq!(s.ry, 537);
        assert!(s.pending.contains(&(0, Input::Rel { dx: 12, dy: -4 })));
        assert!(s.pending.contains(&(0, Input::Rel { dx: 8, dy: 2 })));

        // Enquanto `last_raw` está recente (<100 ms), WM_MOUSEMOVE do hook é suprimido sem duplicar delta.
        let before = s.rx;
        assert!(s.moved(POINT { x: 500, y: 500 }));
        assert_eq!(s.rx, before);

        // Após >100 ms sem raw delta (ex.: usuário mudou para touchpad/caneta), `moved` volta a funcionar.
        s.last_raw = Some(Instant::now() - Duration::from_millis(150));
        s.park = POINT { x: 500, y: 500 };
        assert!(s.moved(POINT { x: 515, y: 505 }));
        assert_eq!(s.rx, before + 15);

        // Cruzar de volta pela borda esquerda via delta cru retorna para Local.
        s.raw_delta(-50, 0);
        assert_eq!(s.at, Screen::Local);
    }

    #[test]
    fn enter_2d_remote_in_test_keeps_system_cursor_hermetic() {
        let mut s = State::new_2d(Pos2D::new(0, 0), &[Pos2D::new(1, 0)], (0, 0x91), false);
        s.remotes[0].size = Some((1920, 1080));
        s.enter_2d(Screen::Remote(0), Edge::Right, 0.5);
        assert_eq!(s.at, Screen::Remote(0));
        assert!(
            !super::cursor::mark_exists(),
            "State::enter_2d(Screen::Remote) em teste nao pode criar cursor-escondido.txt"
        );
        assert!(
            super::cursor::arrow_cursor_is_visible(),
            "State::enter_2d(Screen::Remote) em teste nao pode esconder IDC_ARROW"
        );
        s.enter_2d(Screen::Local, Edge::Left, 0.5);
        assert_eq!(s.at, Screen::Local);
    }
}

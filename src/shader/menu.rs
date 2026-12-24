//! Menu dentro do jogo: ligar e desligar, trocar de perfil, escolher um preset (os do jogador em `shaders\` ou
//! a biblioteca, pasta por pasta), passes com liga e desliga, Insert põe um passe e Delete tira, e os parâmetros
//! do passe escolhido. No título, o consumo da cadeia na GPU (ms e %). Janela transparente acima da janela por
//! cima, sem foco: enquanto está aberto, ↑↓←→ Enter Backspace Insert Delete viram atalhos globais (soltos ao
//! fechar; o Esc fica com o jogo) e o controle XInput navega (Select+L1 abre e fecha, direcional, A, B, X põe e
//! Y tira passe). Cada mudança grava no perfil, então a página do app vê na hora.

use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Input::XboxController::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use std::os::windows::ffi::OsStrExt;

use prisma_shader::chain::Engine;
use crate::shader_profile::{Param, ShadersExtConfig};
use crate::ui::gfx::{self, rect, Align, Weight};
use crate::ui::layered::{create_overlay, Layered, VisualHasher};

const HK_BASE: i32 = 100;
const NAV: [VIRTUAL_KEY; 8] = [VK_UP, VK_DOWN, VK_LEFT, VK_RIGHT, VK_RETURN, VK_BACK, VK_INSERT, VK_DELETE];

#[derive(Clone, Copy, PartialEq)]
enum Key {
    Up,
    Down,
    Left,
    Right,
    Ok,
    Back,
    Add,
    Remove,
}
const KEYS: [Key; 8] = [Key::Up, Key::Down, Key::Left, Key::Right, Key::Ok, Key::Back, Key::Add, Key::Remove];

const W: f32 = 380.0;
const ROW: f32 = 28.0;
const VISIBLE: usize = 14;
/// Linhas fixas do menu principal (Shader, Comparar A/B, Perfil, Favoritos, Recentes, Presets, Biblioteca);
/// os passes vêm depois.
const FIRST_PASS: usize = 7;

#[derive(Clone, Copy, PartialEq, Eq)]
enum FileSource {
    Mine,
    Lib,
    Favorites,
    Recents,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Main,
    /// Parâmetros do passe i.
    Params(usize),
    /// Lista de presets: jogador, biblioteca (com pastas), favoritos ou recentes.
    Files(FileSource),
}

pub struct Menu {
    layer: Option<Layered>,
    pub open: bool,
    keys_on: bool,
    sel: usize,
    view: View,
    /// Pasta e itens da lista de presets aberta, com `true` nas pastas.
    dir: std::path::PathBuf,
    files: Vec<(std::path::PathBuf, bool)>,
    params: Vec<Param>,
    params_of: Vec<std::path::PathBuf>,
    pad_prev: u16,
    nav: [super::Press; 8],
    shown: bool,
    capture_visible: bool,
    /// Lista de presets aberta pelo Insert: (posição dos passes onde o escolhido entra, sem trocar a cadeia; linha
    /// do menu para onde o Backspace volta).
    adding: Option<(usize, usize)>,
    /// Consumo da cadeia: (ms de GPU, ms entre quadros), em média; `None` sem medida.
    pub load: Option<(f64, f64)>,
    /// Comparação A/B dividida (`None` = desligada, `Some(0.05..=0.95)` = esquerda original / direita com shader).
    pub split: Option<f32>,
    /// Falso no modo Injeção (a DLL não faz recorte A/B); verdadeiro no modo Por cima.
    pub split_supported: bool,
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    DefWindowProcW(h, m, w, l)
}

#[inline]
fn hash_path(h: &mut VisualHasher, p: &std::path::Path) {
    let mut len = 0u32;
    for unit in p.as_os_str().encode_wide() {
        h.write_bytes(&unit.to_le_bytes());
        len = len.wrapping_add(1);
    }
    h.u32(len);
}

/// Assinatura zero-alocação (via `VisualHasher`) para pular `Layered::paint` em quadros estáticos.
#[allow(clippy::too_many_arguments)]
fn hash_menu_state<'a>(
    open: bool,
    view_tag: u64,
    sel: usize,
    scroll: usize,
    cost_tenths: Option<(u32, Option<u32>)>,
    split_supported: bool,
    split_pct: Option<u32>,
    adding: Option<(usize, usize)>,
    preset_path: &std::path::Path,
    shader_on: bool,
    passes: impl ExactSizeIterator<Item = (bool, &'a std::path::Path)>,
    params: impl ExactSizeIterator<Item = (&'a str, f32)>,
    extra: impl FnOnce(&mut VisualHasher),
) -> u64 {
    let mut h = VisualHasher::new();
    h.bool(open);
    h.u64(view_tag);
    h.usize(sel);
    h.usize(scroll);
    match cost_tenths {
        Some((t, pct)) => {
            h.u8(1);
            h.u32(t);
            h.u64(pct.map_or(u64::MAX, u64::from));
        }
        None => h.u8(0),
    }
    h.bool(split_supported);
    h.u64(split_pct.map_or(u64::MAX, u64::from));
    match adding {
        Some((a, b)) => {
            h.u8(1);
            h.usize(a);
            h.usize(b);
        }
        None => h.u8(0),
    }
    hash_path(&mut h, preset_path);
    h.bool(shader_on);
    h.usize(passes.len());
    for (on, p) in passes {
        h.bool(on);
        hash_path(&mut h, p);
    }
    h.usize(params.len());
    for (k, v) in params {
        h.str(k);
        h.f32(v);
    }
    extra(&mut h);
    h.finish()
}

impl Menu {
    pub fn new() -> Self {
        // `--shader-menu`: o app abriu o motor pelo atalho do menu, que já vem aberto.
        let open = std::env::args().any(|a| a == "--shader-menu");
        Self {
            layer: None,
            open,
            keys_on: false,
            sel: 0,
            view: View::Main,
            dir: Default::default(),
            files: vec![],
            params: vec![],
            params_of: vec![],
            pad_prev: 0,
            nav: Default::default(),
            shown: false,
            capture_visible: false,
            adding: None,
            load: None,
            split: None,
            split_supported: true,
        }
    }

    pub fn sync_capture(&mut self, visible: bool) {
        self.capture_visible = visible;
        if let Some(l) = &self.layer {
            crate::capture::set_capture_affinity(l.hwnd, !visible);
        }
    }

    pub fn toggle(&mut self) {
        self.open = !self.open;
        (self.sel, self.view, self.adding) = (0, View::Main, None);
    }

    /// Põe o menu de volta acima da janela por cima (que acabou de aparecer).
    pub fn raise(&self) {
        if let (true, Some(l)) = (self.shown, &self.layer) {
            unsafe {
                let _ = SetWindowPos(l.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
    }

    /// ↑↓←→ Enter Backspace Insert Delete com o menu aberto e o jogo em foco, pelo estado da tecla (`Press`): os atalhos de
    /// `set_keys` só seguram a tecla longe do jogo, onde ele deixa.
    pub fn keys(&mut self, fg: bool, eng: &mut Engine, dev: &ID3D11Device) {
        for (i, (vk, k)) in NAV.iter().zip(KEYS).enumerate() {
            let down = fg && self.open && unsafe { GetAsyncKeyState(vk.0 as i32) } < 0;
            if self.nav[i].hit(down, matches!(k, Key::Up | Key::Down | Key::Left | Key::Right)) {
                self.key(k, eng, dev);
            }
        }
    }

    /// Controle: Select+L1 abre e fecha; com o menu aberto, direcional, A (confirma), B (volta), X (põe passe) e
    /// Y (tira passe).
    /// shortcut: o jogo também recebe esses botões (o XInput não deixa segurar), por isso o par Select+L1.
    pub fn pad(&mut self, eng: &mut Engine, dev: &ID3D11Device) {
        let b = (0..4)
            .find_map(|i| {
                let mut st = XINPUT_STATE::default();
                (unsafe { XInputGetState(i, &mut st) } == 0).then_some(st.Gamepad.wButtons.0)
            })
            .unwrap_or(0);
        let new = b & !self.pad_prev;
        self.pad_prev = b;
        let combo = XINPUT_GAMEPAD_BACK.0 | XINPUT_GAMEPAD_LEFT_SHOULDER.0;
        if b & combo == combo && new & combo != 0 {
            self.toggle();
            return;
        }
        if !self.open {
            return;
        }
        let map = [
            (XINPUT_GAMEPAD_DPAD_UP, Key::Up),
            (XINPUT_GAMEPAD_DPAD_DOWN, Key::Down),
            (XINPUT_GAMEPAD_DPAD_LEFT, Key::Left),
            (XINPUT_GAMEPAD_DPAD_RIGHT, Key::Right),
            (XINPUT_GAMEPAD_A, Key::Ok),
            (XINPUT_GAMEPAD_B, Key::Back),
            (XINPUT_GAMEPAD_X, Key::Add),
            (XINPUT_GAMEPAD_Y, Key::Remove),
        ];
        for (btn, k) in map {
            if new & btn.0 != 0 {
                self.key(k, eng, dev);
            }
        }
    }

    fn key(&mut self, k: Key, eng: &mut Engine, dev: &ID3D11Device) {
        if !self.open {
            return;
        }
        let rows = self.rows(eng);
        match (k, self.view) {
            (Key::Up, _) => self.sel = (self.sel + rows.max(1) - 1) % rows.max(1),
            (Key::Down, _) => self.sel = (self.sel + 1) % rows.max(1),
            (Key::Remove, View::Main) if self.sel >= FIRST_PASS => {
                let i = self.sel - FIRST_PASS;
                eng.edit(dev, |p| crate::shader_profile::remove_pass(p, i));
            }
            (Key::Remove, _) | (Key::Add, View::Params(_)) => {}
            // Depois do passe escolhido (fora de um passe, no fim), da lista selecionada ou biblioteca.
            (Key::Add, View::Main) => {
                let at = self.sel.checked_sub(FIRST_PASS).map_or(eng.profile.passes.len(), |i| i + 1);
                let from = self.sel;
                match self.sel {
                    3 => self.list_ext(FileSource::Favorites),
                    4 => self.list_ext(FileSource::Recents),
                    5 => self.list_dir(FileSource::Mine, crate::shader_profile::root()),
                    _ if crate::shader_profile::lib_dir().exists() => self.list_dir(FileSource::Lib, crate::shader_profile::lib_dir()),
                    _ => self.list_dir(FileSource::Mine, crate::shader_profile::root()),
                }
                self.adding = Some((at, from));
            }
            (Key::Back, View::Main) => self.toggle(),
            (Key::Back, View::Params(i)) => (self.view, self.sel) = (View::Main, FIRST_PASS + i),
            // Na biblioteca sobe uma pasta, com a de onde veio escolhida; da raiz volta ao menu.
            (Key::Back, View::Files(src)) => match self.dir.parent().filter(|_| src == FileSource::Lib && self.dir != crate::shader_profile::lib_dir()).map(|d| d.to_path_buf()) {
                Some(up) => {
                    let from = self.dir.clone();
                    self.list_dir(src, up);
                    self.sel = self.files.iter().position(|(f, _)| *f == from).unwrap_or(0);
                }
                None => {
                    let fallback_row = match src {
                        FileSource::Favorites => 3,
                        FileSource::Recents => 4,
                        FileSource::Mine => 5,
                        FileSource::Lib => 6,
                    };
                    (self.view, self.sel) = (View::Main, self.adding.take().map_or(fallback_row, |a| a.1));
                }
            },
            (_, View::Main) => match self.sel {
                0 => eng.edit(dev, |p| p.on = !p.on),
                1 if self.split_supported => match k {
                    Key::Ok => self.split = if self.split.is_some() { None } else { Some(0.5) },
                    Key::Left => self.split = Some((self.split.unwrap_or(0.5) - 0.05).clamp(super::SPLIT_MIN, super::SPLIT_MAX)),
                    Key::Right => self.split = Some((self.split.unwrap_or(0.5) + 0.05).clamp(super::SPLIT_MIN, super::SPLIT_MAX)),
                    _ => {}
                },
                1 => {}
                2 => eng.next(dev, if k == Key::Left { -1 } else { 1 }),
                3 if k == Key::Ok => self.list_ext(FileSource::Favorites),
                4 if k == Key::Ok => self.list_ext(FileSource::Recents),
                5 if k == Key::Ok => self.list_dir(FileSource::Mine, crate::shader_profile::root()),
                6 if k == Key::Ok => self.list_dir(FileSource::Lib, crate::shader_profile::lib_dir()),
                3..=6 => {}
                s if k == Key::Ok => (self.view, self.sel) = (View::Params(s - FIRST_PASS), 0),
                // A lista pode ter encolhido pela página antes do `update` acertar a linha.
                s => eng.edit(dev, |p| {
                    if let Some(x) = p.passes.get_mut(s - FIRST_PASS) {
                        x.on ^= true;
                    }
                }),
            },
            (Key::Ok | Key::Add, View::Files(src)) => match self.files.get(self.sel).cloned() {
                Some((d, true)) => self.list_dir(src, d),
                // Insert (ou a lista aberta por ele): o preset entra nos passes, sem trocar a cadeia.
                Some((f, false)) if k == Key::Add || self.adding.is_some() => {
                    record_recent_path(&f);
                    let at = self.adding.take().map_or(eng.profile.passes.len(), |a| a.0).min(eng.profile.passes.len());
                    eng.edit(dev, |p| crate::shader_profile::insert_pass(p, at, f));
                    (self.view, self.sel) = (View::Main, FIRST_PASS + at);
                }
                // O preset escolhido toma o lugar dos passes, como o Carregar preset da página.
                Some((f, false)) => {
                    record_recent_path(&f);
                    eng.edit(dev, |p| {
                        p.passes.clear();
                        p.params.clear();
                        crate::shader_profile::add_pass(p, f);
                    });
                    (self.view, self.sel) = (View::Main, FIRST_PASS);
                }
                None => {}
            },
            (_, View::Files(_)) => {}
            (_, View::Params(i)) => {
                let Some(p) = self.params.iter().filter(|p| p.pass == i).nth(self.sel).cloned() else { return };
                let cur = eng.profile.param(&p.name).unwrap_or(p.default);
                let v = match k {
                    Key::Left => (cur - p.step).max(p.min),
                    Key::Right => (cur + p.step).min(p.max),
                    _ => p.default,
                };
                // De volta ao padrão some do arquivo, como na página do app.
                let v = (((v - p.default) / p.step.max(1e-6)).abs() > 0.01).then_some(v);
                eng.edit(dev, |pr| pr.set_param(&p.name, v));
            }
        }
    }

    fn rows(&self, eng: &Engine) -> usize {
        match self.view {
            View::Main => FIRST_PASS + eng.profile.passes.len(),
            View::Params(i) => self.params.iter().filter(|p| p.pass == i).count(),
            View::Files(_) => self.files.len(),
        }
    }

    /// Abre a lista de presets em `dir`: pastas primeiro (só na biblioteca, menos as `shaders` de cada uma, que
    /// têm os passes soltos), depois os .slangp (e os .slang da biblioteca).
    fn list_dir(&mut self, src: FileSource, dir: std::path::PathBuf) {
        let lib = src == FileSource::Lib;
        let ext = |p: &std::path::Path, e: &str| p.extension().is_some_and(|x| x.eq_ignore_ascii_case(e));
        let mut v: Vec<(std::path::PathBuf, bool)> = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| (e.path(), e.file_type().is_ok_and(|t| t.is_dir())))
            .filter(|(p, d)| if *d { lib && !p.file_name().is_some_and(|n| n.eq_ignore_ascii_case("shaders")) } else { ext(p, "slangp") || (lib && ext(p, "slang")) })
            .collect();
        v.sort_by_cached_key(|(p, d)| (!d, p.file_stem().map(|n| n.to_string_lossy().to_lowercase())));
        (self.view, self.dir, self.files, self.sel) = (View::Files(src), dir, v, 0);
    }

    /// Abre a lista rápida de Favoritos ou Recentes lidos de `shaders_ext.json`.
    fn list_ext(&mut self, src: FileSource) {
        let cfg = ShadersExtConfig::load();
        let raw = match src {
            FileSource::Favorites => &cfg.favorites,
            FileSource::Recents => &cfg.recents,
            _ => return,
        };
        let v: Vec<(std::path::PathBuf, bool)> = raw
            .iter()
            .filter_map(|rel| crate::shader_profile::resolve_preset_rel(rel))
            .filter(|p| p.is_file())
            .map(|p| (p, false))
            .collect();
        (self.view, self.dir, self.files, self.sel) = (View::Files(src), std::path::PathBuf::new(), v, 0);
    }

    fn cost_tenths(&self) -> Option<(u32, Option<u32>)> {
        self.load.filter(|l| l.0 > 0.0).map(|(ms, frame)| {
            let tenths = (ms * 10.0).round().max(0.0) as u32;
            let pct = prisma_shader::gpu_share(ms, frame).map(|p| p.round().max(0.0) as u32);
            (tenths, pct)
        })
    }

    fn dirty_sig(&self, eng: &Engine, first: usize) -> u64 {
        let view_tag = match self.view {
            View::Main => 1,
            View::Params(i) => (2u64 << 32) | i as u64,
            View::Files(FileSource::Mine) => 3,
            View::Files(FileSource::Lib) => 4,
            View::Files(FileSource::Favorites) => 5,
            View::Files(FileSource::Recents) => 6,
        };
        let split_pct = self.split.map(|r| (r.clamp(super::SPLIT_MIN, super::SPLIT_MAX) * 100.0).round() as u32);
        hash_menu_state(
            self.open,
            view_tag,
            self.sel,
            first,
            self.cost_tenths(),
            self.split_supported,
            split_pct,
            self.adding,
            &eng.path,
            eng.profile.on,
            eng.profile.passes.iter().map(|p| (p.on, p.path.as_path())),
            eng.profile.params.iter().map(|(k, v)| (k.as_str(), *v)),
            |h| {
                if matches!(self.view, View::Files(_)) {
                    hash_path(h, &self.dir);
                    h.usize(self.files.len());
                    for (p, d) in self.files.iter().skip(first).take(VISIBLE) {
                        h.bool(*d);
                        hash_path(h, p);
                    }
                } else if matches!(self.view, View::Params(_)) {
                    h.usize(self.params.len());
                }
            },
        )
    }

    /// Mostra, esconde e redesenha (pulando o repaint inteiro em quadros estáticos).
    /// Menu aberto com o jogo fora de foco fecha: as setas não ficam presas.
    pub fn update(&mut self, fg: bool, at: Option<POINT>, eng: &mut Engine) {
        if self.open && !fg {
            self.open = false;
        }
        self.set_keys(self.open);
        let Some(at) = at.filter(|_| self.open) else {
            if self.shown {
                if let Some(l) = &self.layer {
                    unsafe {
                        let _ = ShowWindow(l.hwnd, SW_HIDE);
                    }
                }
                self.shown = false;
            }
            return;
        };
        let paths: Vec<_> = eng.profile.passes.iter().map(|p| p.path.clone()).collect();
        if paths != self.params_of {
            self.params = crate::shader_profile::params(&eng.profile);
            self.params_of = paths;
        }
        self.sel = self.sel.min(self.rows(eng).saturating_sub(1));
        if matches!(self.view, View::Params(i) if i >= eng.profile.passes.len()) {
            (self.view, self.sel) = (View::Main, 0);
        }
        let hint: &[&str] = match self.view {
            View::Main => &["↑↓ escolher · ←→ mudar · Enter abrir", "Ins adicionar passe · Del tirar passe · Backspace fechar"],
            View::Params(_) => &["←→ ajustar · Enter padrão · Backspace voltar"],
            View::Files(_) if self.adding.is_some() => &["↑↓ escolher · Enter adicionar · Backspace voltar"],
            View::Files(_) => &["↑↓ escolher · Enter trocar · Ins adicionar · Backspace voltar"],
        };
        let vis_rows = match self.view {
            View::Files(_) => self.files.len().max(1),
            _ => self.rows(eng),
        }
        .min(VISIBLE);
        let h = 52.0 + vis_rows as f32 * ROW + 14.0 + 16.0 * hint.len() as f32;
        let first = self.sel.saturating_sub(VISIBLE - 1);
        let sel = self.sel;
        let sig = self.dirty_sig(eng, first);
        let cost_tenths = self.cost_tenths();
        let capture_visible = self.capture_visible;
        let mut layer = self.layer.take().unwrap_or_else(|| {
            crate::overlays::register(w!("PrismaShaderMenu"), wndproc);
            let l = Layered::new(create_overlay(w!("PrismaShaderMenu"), true));
            // O menu fica fora da gravação/transmissão normal, mas aparece se `capture_visible` estiver ligado.
            crate::capture::set_capture_affinity(l.hwnd, !capture_visible);
            l
        });
        layer.paint_if_dirty(at.x + 24, at.y + 24, W, h, sig, |c, r| {
            let lines = self.lines(eng);
            let load = match cost_tenths {
                Some((tenths, Some(pct))) => format!("GPU {:.1} ms · {pct}%", tenths as f64 / 10.0),
                Some((tenths, None)) => format!("GPU {:.1} ms", tenths as f64 / 10.0),
                None => "GPU —".into(),
            };
            let title = match self.view {
                View::Main => format!("Shaders · {}", eng.path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()),
                View::Params(i) => eng.profile.passes.get(i).map(|p| stem(&p.path)).unwrap_or_default(),
                View::Files(FileSource::Mine) => "Presets".into(),
                View::Files(FileSource::Favorites) => "★ Favoritos".into(),
                View::Files(FileSource::Recents) => "Recentes".into(),
                View::Files(FileSource::Lib) => match self.dir.strip_prefix(crate::shader_profile::lib_dir()) {
                    Ok(r) if !r.as_os_str().is_empty() => format!("Biblioteca · {}", r.display()),
                    _ => "Biblioteca".into(),
                },
            };
            c.round(r, 10.0, gfx::BG.alpha(0.94));
            c.round_line(r.inset(0.5), 10.0, gfx::BORDER, 1.0);
            c.text_fit(rect(16.0, 12.0, W - 160.0, 26.0), &title, 15.0, gfx::TEXT, Align::Left, Weight::Semibold);
            c.text(rect(W - 140.0, 12.0, 124.0, 26.0), &load, 12.0, gfx::MUTED, Align::Right, Weight::Regular);
            for (i, (label, value, changed)) in lines.iter().enumerate().skip(first).take(VISIBLE) {
                let y = 46.0 + (i - first) as f32 * ROW;
                if i == sel {
                    c.round(rect(8.0, y, W - 16.0, ROW), 6.0, gfx::CARD2);
                }
                let col = if i == sel { gfx::ACCENT } else { gfx::TEXT2 };
                c.text_fit(rect(16.0, y, W - 130.0, ROW), label, 13.0, col, Align::Left, Weight::Regular);
                c.text(rect(W - 124.0, y, 108.0, ROW), value, 13.0, if *changed { gfx::WARN } else { col }, Align::Right, Weight::Regular);
            }
            for (i, line) in hint.iter().enumerate() {
                c.text_fit(rect(16.0, h - 8.0 - 16.0 * (hint.len() - i) as f32, W - 32.0, 16.0), line, 11.0, gfx::MUTED, Align::Left, Weight::Regular);
            }
        });
        let hwnd = layer.hwnd;
        self.layer = Some(layer);
        if !self.shown {
            unsafe {
                let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
            }
            self.shown = true;
        }
    }

    /// (rótulo, valor, diferente do padrão) de cada linha da tela atual.
    fn lines(&self, eng: &Engine) -> Vec<(String, String, bool)> {
        let p = &eng.profile;
        let onoff = |b: bool| if b { "ligado" } else { "desligado" }.to_string();
        match self.view {
            View::Main => {
                let (split_val, split_hi) = if !self.split_supported {
                    ("só Por cima".into(), false)
                } else if let Some(r) = self.split {
                    (format!("{}%", (r.clamp(super::SPLIT_MIN, super::SPLIT_MAX) * 100.0).round() as u32), true)
                } else {
                    ("desligado".into(), false)
                };
                let mut v = vec![
                    ("Shader".into(), onoff(p.on), false),
                    ("Comparar A/B".into(), split_val, split_hi),
                    ("Perfil".into(), format!("◂ {} ▸", stem(&eng.path)), false),
                    ("★ Favoritos".into(), "▸".into(), false),
                    ("Recentes".into(), "▸".into(), false),
                    ("Presets".into(), "▸".into(), false),
                    ("Biblioteca".into(), "▸".into(), false),
                ];
                v.extend(p.passes.iter().map(|x| (stem(&x.path), onoff(x.on), false)));
                v
            }
            View::Files(src) if self.files.is_empty() => {
                let why = match src {
                    FileSource::Lib if !crate::shader_profile::lib_dir().exists() => "Baixe a biblioteca na página Shaders",
                    FileSource::Favorites => "Nenhum favorito salvo (★ na página Shaders)",
                    FileSource::Recents => "Nenhum preset recente ainda",
                    _ => "Nenhum preset aqui",
                };
                vec![(why.into(), String::new(), false)]
            }
            View::Files(_) => self.files.iter().map(|(f, d)| if *d { (f.file_name().unwrap_or_default().to_string_lossy().into_owned(), "▸".into(), false) } else { (stem(f), String::new(), false) }).collect(),
            View::Params(i) => self
                .params
                .iter()
                .filter(|x| x.pass == i)
                .map(|x| {
                    let v = p.param(&x.name);
                    let label = if x.desc.trim().is_empty() { x.name.clone() } else { x.desc.trim().to_string() };
                    (label, format!("{:.3}", v.unwrap_or(x.default)).trim_end_matches('0').trim_end_matches('.').to_string(), v.is_some())
                })
                .collect(),
        }
    }

    fn set_keys(&mut self, on: bool) {
        if on == self.keys_on {
            return;
        }
        self.keys_on = on;
        for (i, vk) in NAV.iter().enumerate() {
            unsafe {
                if on {
                    // Sem MOD_NOREPEAT: segurar a seta repete.
                    let _ = RegisterHotKey(None, HK_BASE + i as i32, HOT_KEY_MODIFIERS(0), vk.0 as u32);
                } else {
                    let _ = UnregisterHotKey(None, HK_BASE + i as i32);
                }
            }
        }
    }
}

impl Drop for Menu {
    fn drop(&mut self) {
        self.set_keys(false);
        if let Some(l) = self.layer.take() {
            let h = l.hwnd;
            drop(l);
            unsafe {
                let _ = DestroyWindow(h);
            }
        }
    }
}

fn record_recent_path(path: &std::path::Path) {
    if let Some(rel) = crate::shader_profile::preset_rel_key(path) {
        let mut ext = ShadersExtConfig::load();
        ext.record_recent(&rel);
        let _ = ext.save();
    }
}

fn stem(p: &std::path::Path) -> String {
    p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dirty_sig_stable_on_static_and_sensitive_to_changes() {
        let pass = std::path::Path::new("crt\\crt-lottes.slangp");
        let prof = std::path::Path::new("game.txt");
        let sig = |sel, cost, split, val| {
            hash_menu_state(
                true,
                1,
                sel,
                0,
                cost,
                true,
                split,
                None,
                prof,
                true,
                [(true, pass)].into_iter(),
                [("hardScan", val)].into_iter(),
                |_| {},
            )
        };
        let base = sig(0, Some((15, Some(10))), None, -12.0);
        assert_eq!(base, sig(0, Some((15, Some(10))), None, -12.0));
        assert_ne!(base, sig(1, Some((15, Some(10))), None, -12.0));
        assert_ne!(base, sig(0, Some((15, Some(10))), Some(50), -12.0));
        assert_ne!(base, sig(0, Some((16, Some(10))), None, -12.0));
        assert_ne!(base, sig(0, Some((15, Some(10))), None, -14.0));
    }
}

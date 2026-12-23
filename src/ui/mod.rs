//! Interface imediata desenhada só quando algo muda: cada redesenho descreve a tela
//! e os controles respondem ao mouse nesse mesmo passe.

pub mod a11y;
pub mod edit;
pub mod gfx;
pub mod glyph;
pub mod icons;
pub mod layered;

use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use crate::config::Hotkey;
use gfx::*;

/// Faixa da barra de rolagem, na margem à direita da lista.
pub const BAR_GAP: f32 = 2.0;
pub const BAR_W: f32 = 8.0;

/// Deixa um campo pronto para digitar.
pub fn focus_on(s: &mut UiState, key: &str) {
    s.focus = hash_id(key);
}

fn hash_id(key: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    key.hash(&mut h);
    h.finish() | 1
}

struct Popup {
    id: u64,
    rect: Rect,
    options: Vec<String>,
    selected: usize,
    /// Opções de menu que aparecem apagadas e não respondem.
    off: Vec<bool>,
    /// Lista mais alta que a caixa: quanto já desceu.
    top: f32,
    /// Lista de botões do controle: o ícone de cada opção (0 é sem ícone).
    glyphs: Vec<crate::sys::pads::Buttons>,
    style: glyph::Style,
}

/// Altura do ícone de botão do controle dentro de uma lista.
const GLYPH_H: f32 = 16.0;

/// Altura de uma opção da lista, e quantas cabem antes de rolar.
const ROW: f32 = 36.0;
const ROWS_MAX: f32 = 10.0;

/// Altura da caixa da lista: no máximo `ROWS_MAX` opções e o que cabe na janela.
fn popup_h(n: usize, view_h: f32) -> f32 {
    let h = (n as f32).min(ROWS_MAX) * ROW + 8.0;
    if view_h > 0.0 { h.min(view_h - 16.0) } else { h }
}

/// Pergunta no meio da tela: nada atrás dela responde até escolher.
struct Ask {
    id: u64,
    title: String,
    body: String,
    /// Só avisa: mostra OK em vez de Sim e Não.
    notice: bool,
    /// Caixa de marcar abaixo do texto: rótulo e estado.
    check: Option<(String, bool)>,
}

/// Controle clicável deste desenho, para o controle (gamepad) andar entre eles. `r` já está em
/// coordenadas da janela; `clip` é a parte visível da lista dele; `area` é a lista (0: fora de lista).
#[derive(Clone, Copy, Debug)]
struct Target {
    r: Rect,
    clip: Rect,
    area: u64,
    field: bool,
    /// Linha de uma lista de `begin_rows`: para o Tab a lista toda é uma parada só.
    rows: bool,
    /// Área de `begin_hscroll` dele (0: fora de uma).
    harea: u64,
}

/// Altura da faixa de dicas do controle, embaixo da página.
pub const PAD_BAR: f32 = 40.0;

/// Área das opções de uma lista aberta (as ids de `hash_id` são ímpares).
const POPUP: u64 = 2;

impl Target {
    fn center(&self) -> (f32, f32) {
        (self.r.x + self.r.w / 2.0, self.r.y + self.r.h / 2.0)
    }

    fn shown(&self) -> bool {
        let (x, y) = self.center();
        self.clip.contains(x, y)
    }
}

/// O alvo mais perto de `from` na direção `dir` (0 esquerda, 1 cima, 2 direita, 3 baixo): andar de
/// lado pesa o dobro.
fn pick(ts: &[Target], from: (f32, f32), dir: u8, ok: impl Fn(&Target) -> bool) -> Option<usize> {
    ts.iter()
        .enumerate()
        .filter(|(_, t)| ok(t))
        .filter_map(|(i, t)| {
            let (dx, dy) = (t.center().0 - from.0, t.center().1 - from.1);
            let (along, side) = match dir {
                0 => (-dx, dy),
                1 => (-dy, dx),
                2 => (dx, dy),
                _ => (dy, dx),
            };
            (along > 4.0).then_some((i, along + side.abs() * 2.0))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

/// Barra de rolagem: `y` e `h` são o começo e o tamanho do trilho claro ao longo dela (na horizontal,
/// `x` e largura).
struct Bar {
    r: Rect,
    y: f32,
    h: f32,
    id: u64,
}

#[derive(Default)]
pub struct UiState {
    /// Altura da barra de título desenhada pelo Prisma: a página começa abaixo dela, e o mouse
    /// (`mx`, `my`) vem nas coordenadas da página.
    pub top: f32,
    pub mx: f32,
    pub my: f32,
    pub down: bool,
    pub pressed: bool,
    pub released: bool,
    pub right_released: bool,
    /// Botão do meio (roda) solto neste quadro.
    pub middle_released: bool,
    pub wheel: f32,
    /// Roda para os lados (Shift+roda ou a roda de lado do mouse); positivo é para a direita.
    pub hwheel: f32,
    active: u64,
    popup: Option<Popup>,
    /// A lista acabou de abrir: o clique que a abriu não pode fechá-la.
    popup_new: bool,
    pub view_h: f32,
    pub view_w: f32,
    ask: Option<Ask>,
    ask_new: bool,
    answer: Option<u64>,
    /// Estado da caixa da pergunta que acabou de fechar.
    ask_mark: Option<(u64, bool)>,
    grab: f32,
    popup_pick: Option<(u64, usize)>,
    pub capturing: u64,
    /// Último campo de tecla que gravou, para reabrir se o atalho não serviu.
    pub last_hotkey: u64,
    pub key_event: Option<Hotkey>,
    pub key_cancel: bool,
    scroll: HashMap<u64, f32>,
    scroll_max: HashMap<u64, f32>,
    stick: u64,
    pub needs_redraw: bool,
    icons: HashMap<String, Option<windows::Win32::Graphics::Direct2D::ID2D1Bitmap>>,
    /// Campo de texto com o foco, e o que foi digitado desde o último desenho.
    pub focus: u64,
    pub typed: String,
    pub backspace: u32,
    /// Ctrl+Backspace: apaga a última palavra.
    pub kill_word: u32,
    /// Setas, Enter, Esc e Ctrl+C com um campo de texto em foco: (tecla, Ctrl apertado).
    pub nav: Vec<(u32, u8)>,
    /// Navegação pelo controle: anel no controle sob o cursor e faixa de dicas embaixo.
    pub pad: bool,
    /// LT/RT: aba anterior (-1) ou seguinte (1), para a página que tiver abas.
    pub pad_tab: Option<i8>,
    /// Navegação pelo teclado (Tab, setas): o mesmo anel do controle, sem a faixa de dicas.
    pub keys: bool,
    /// Controles clicáveis do desenho em curso e do último.
    targets: Vec<Target>,
    last: Vec<Target>,
    /// Nome e papel de cada alvo, na mesma ordem, para o Narrador (vazios até um leitor pedir).
    names: Vec<a11y::Node>,
    last_names: Vec<a11y::Node>,
    /// Micro-animações (hover, switches): dorme em 0% CPU assim que os valores chegam ao alvo.
    anim: HashMap<u64, f32>,
    pub animating: bool,
    anim_at: Option<std::time::Instant>,
    dt: f32,
    /// Modal de camada superior aberto (ex.: paleta `Ctrl+K`): sinaliza `covered()`.
    pub modal: bool,
}

impl UiState {
    /// Fotos de teste: começa a área rolável `key` já descida.
    #[cfg(debug_assertions)]
    pub fn set_scroll(&mut self, key: &str, v: f32) {
        self.scroll.insert(hash_id(key), v);
    }

    /// Foto de teste (`--test-list=top|end`): a lista aberta rolada até a primeira ou a última opção.
    #[cfg(debug_assertions)]
    pub fn popup_scroll(&mut self, end: bool) {
        if let Some(p) = &mut self.popup {
            p.top = if end { (p.options.len() as f32 * ROW + 8.0 - p.rect.h).max(0.0) } else { 0.0 };
        }
    }

    /// Há lista, pergunta ou modal na frente: janelas filhas do Windows ficariam por cima delas.
    pub fn covered(&self) -> bool {
        self.popup.is_some() || self.ask.is_some() || self.modal
    }

    /// Há uma pergunta modal (`ask`/`notice`) aberta agora.
    pub fn asking(&self) -> bool {
        self.ask.is_some()
    }

    /// Fecha qualquer lista suspensa ou menu de contexto aberto.
    pub fn close_popup(&mut self) {
        self.popup = None;
        self.popup_new = false;
    }

    /// Libera o cache de ícones e imagens (ex.: ao minimizar ou recriar o alvo de desenho).
    pub fn clear_icons(&mut self) {
        self.icons.clear();
    }

    /// Fecha a pergunta aberta como se a resposta fosse não.
    pub fn close_ask(&mut self) -> bool {
        self.ask.take().is_some()
    }

    /// Controle: leva o cursor ao próximo controle na direção `dir` (0 esquerda, 1 cima, 2 direita,
    /// 3 baixo), rolando a lista se ele estiver fora da vista; sem direção, ao controle mais perto,
    /// se o cursor não estiver sobre um. Devolve onde pôr o cursor.
    pub fn pad_move(&mut self, dir: Option<u8>) -> Option<(f32, f32)> {
        let (mx, my) = (self.mx, self.my);
        let ts = &self.last;
        let cur = ts.iter().rposition(|t| t.shown() && t.r.contains(mx, my));
        let Some(dir) = dir else {
            let d = |t: &Target| (t.center().0 - mx).hypot(t.center().1 - my);
            return if cur.is_some() { None } else { ts.iter().filter(|t| t.shown()).min_by(|a, b| d(a).total_cmp(&d(b))).map(Target::center) };
        };
        let from = cur.map_or((mx, my), |i| ts[i].center());
        let (area, harea) = cur.map_or((0, 0), |i| (ts[i].area, ts[i].harea));
        if let Some(c) = cur.filter(|_| area != 0 || harea != 0) {
            let same = |t: &Target| if area != 0 { t.area == area } else { t.harea == harea };
            if let Some(i) = pick(ts, from, dir, same) {
                let t = ts[i];
                return Some(self.reveal(t));
            }
            // Lista que só desenha as linhas à vista: rola um pedaço e as próximas aparecem.
            if dir & 1 == 1 && area != 0 {
                let h = ts[c].clip.h * 0.6;
                if self.scroll_by(area, if dir == 1 { -h } else { h }) != 0.0 {
                    return None;
                }
            }
        }
        let ts = &self.last;
        pick(ts, from, dir, |t| t.shown()).map(|i| ts[i].center())
    }

    /// Rola a lista do alvo `t` (e a rolagem de lado dele) até ele caber na vista e devolve onde pôr
    /// o cursor.
    fn reveal(&mut self, t: Target) -> (f32, f32) {
        let want = |a: f32, b: f32, lo: f32, hi: f32| if a < lo { a - lo - 8.0 } else if b > hi { b - hi + 8.0 } else { 0.0 };
        let wy = want(t.r.y, t.r.bottom(), t.clip.y, t.clip.bottom());
        let wx = want(t.r.x, t.r.right(), t.clip.x, t.clip.right());
        let moved = if wy != 0.0 && t.area != 0 { self.scroll_by(t.area, wy) } else { 0.0 };
        let moved_x = if wx != 0.0 && t.harea != 0 { self.scroll_by(t.harea, wx) } else { 0.0 };
        let (x, y) = t.center();
        // Só aperta no eixo que rolou: sem rolagem de lado, o alvo fica onde está, como antes.
        let x = if t.harea != 0 { (x - moved_x).clamp(t.clip.x + 2.0, (t.clip.right() - 2.0).max(t.clip.x + 2.0)) } else { x };
        (x, (y - moved).clamp(t.clip.y + 2.0, t.clip.bottom() - 2.0))
    }

    /// Teclado: Tab leva ao próximo controle na ordem do desenho (Shift+Tab, ao anterior), dando a
    /// volta; os de uma área rolável fora da vista entram também e ela rola até eles. Uma lista de
    /// `begin_rows` é uma parada só: Tab entra na primeira linha à vista e sai da lista inteira, e
    /// as setas andam nela. Devolve onde pôr o cursor.
    pub fn tab_move(&mut self, back: bool) -> Option<(f32, f32)> {
        let (mx, my) = (self.mx, self.my);
        let ts = &self.last;
        let same_list = |a: &Target, b: &Target| a.rows && b.rows && a.area == b.area;
        let mut stops: Vec<usize> = Vec::new();
        for (i, t) in ts.iter().enumerate() {
            let stop = if t.rows { t.shown() && !stops.iter().any(|&j| same_list(&ts[j], t)) } else { t.shown() || t.area != 0 || t.harea != 0 };
            if stop {
                stops.push(i);
            }
        }
        let n = stops.len();
        if n == 0 {
            return None;
        }
        let cur = ts.iter().rposition(|t| t.shown() && t.r.contains(mx, my)).and_then(|c| stops.iter().position(|&j| j == c || same_list(&ts[j], &ts[c])));
        let k = match cur {
            Some(c) if back => (c + n - 1) % n,
            Some(c) => (c + 1) % n,
            None if back => n - 1,
            None => 0,
        };
        let t = ts[stops[k]];
        Some(self.reveal(t))
    }

    /// Rola a lista `area` em `d` e devolve quanto andou de fato.
    fn scroll_by(&mut self, area: u64, d: f32) -> f32 {
        self.needs_redraw = true;
        if area == POPUP {
            let Some(p) = &mut self.popup else { return 0.0 };
            let max = (p.options.len() as f32 * ROW + 8.0 - p.rect.h).max(0.0);
            let v = p.top;
            p.top = (v + d).clamp(0.0, max);
            return p.top - v;
        }
        let max = self.scroll_max.get(&area).copied().unwrap_or(0.0);
        let v = self.scroll.get(&area).copied().unwrap_or(0.0);
        let to = (v + d).clamp(0.0, max);
        self.scroll.insert(area, to);
        to - v
    }

    /// O cursor está sobre um campo de texto.
    pub fn pad_field(&self) -> bool {
        self.last.iter().rev().find(|t| t.shown() && t.r.contains(self.mx, self.my)).is_some_and(|t| t.field)
    }

    /// Botão de voltar do controle: fecha a lista, a pergunta ou o campo de texto aberto.
    pub fn cancel(&mut self) -> bool {
        if self.popup.take().is_some() {
            self.popup_new = false;
        } else if !self.close_ask() {
            if self.focus == 0 {
                return false;
            }
            self.focus = 0;
        }
        self.needs_redraw = true;
        true
    }

    fn end_frame(&mut self) {
        self.pressed = false;
        self.released = false;
        self.right_released = false;
        self.middle_released = false;
        self.wheel = 0.0;
        self.hwheel = 0.0;
        self.key_event = None;
        self.key_cancel = false;
        self.nav.clear();
        self.pad_tab = None;
        self.last = std::mem::take(&mut self.targets);
        self.last_names = std::mem::take(&mut self.names);
    }

    /// Narrador: passa os controles à vista do último desenho e qual tem o foco (o do anel).
    pub fn publish(&self, hwnd: windows::Win32::Foundation::HWND, scale: f32) {
        if !a11y::on() {
            return;
        }
        let mut focus = None;
        let mut items = Vec::new();
        for (t, n) in self.last.iter().zip(&self.last_names).filter(|(t, _)| t.shown()) {
            if (self.pad || self.keys) && t.r.contains(self.mx, self.my) {
                focus = Some(items.len());
            }
            items.push((rect(t.r.x, t.r.y + self.top, t.r.w, t.r.h), n.clone()));
        }
        a11y::publish(hwnd, scale, items, focus);
    }
}

pub struct Ui<'a> {
    pub c: &'a Canvas,
    pub s: &'a mut UiState,
    dy: f32,
    /// Quanto a rolagem de lado em curso andou (0 fora de `begin_hscroll`).
    dx: f32,
    blocked: bool,
    clip: Option<Rect>,
    /// Lista rolável em curso (0: nenhuma), para os alvos do controle.
    area: u64,
    /// A lista em curso é de `begin_rows`.
    rows: bool,
    bar: Option<Bar>,
    /// Rolagem de lado em curso: id, barra e a vista de fora, que volta no `end_hscroll`.
    harea: u64,
    hbar: Option<Bar>,
    hout: Option<Option<Rect>>,
    tip: Option<(Rect, String)>,
    /// Narrador: dica que chegou antes do alvo dela, com o lugar dele.
    tip_name: Option<(Rect, String)>,
}

impl<'a> Ui<'a> {
    pub fn begin(c: &'a Canvas, s: &'a mut UiState) -> Self {
        let now = std::time::Instant::now();
        s.dt = if s.animating {
            s.anim_at.map_or(0.016, |t| t.elapsed().as_secs_f32().clamp(0.004, 0.05))
        } else {
            0.016
        };
        s.anim_at = Some(now);
        s.animating = false;
        let blocked = s.popup.is_some() || s.ask.is_some();
        // Teste: `PRISMA_TEST_MOUSE=x,y` deixa o mouse parado ali, para a foto mostrar a dica.
        #[cfg(debug_assertions)]
        if let Some((x, y)) = std::env::var("PRISMA_TEST_MOUSE").ok().and_then(|v| v.split_once(',').and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?)))) {
            (s.mx, s.my) = (x, y);
        }
        // Teste: `PRISMA_TEST_PAD=1` mostra o anel e as dicas do controle.
        #[cfg(debug_assertions)]
        if std::env::var_os("PRISMA_TEST_PAD").is_some() {
            s.pad = true;
        }
        c.set_top(s.top);
        c.translate(0.0, 0.0);
        Self { c, s, dy: 0.0, dx: 0.0, blocked, clip: None, area: 0, rows: false, bar: None, harea: 0, hbar: None, hout: None, tip: None, tip_name: None }
    }

    fn hover(&self, r: Rect) -> bool {
        if self.blocked {
            return false;
        }
        if let Some(c) = self.clip {
            if !c.contains(self.s.mx, self.s.my) {
                return false;
            }
        }
        r.contains(self.s.mx + self.dx, self.s.my + self.dy)
    }

    /// `r` do conteúdo rolado na tela (coordenadas da página).
    fn screen(&self, r: Rect) -> Rect {
        rect(r.x - self.dx, r.y - self.dy, r.w, r.h)
    }

    /// A vista em curso na tela: a da lista rolável, ou a página toda.
    fn view(&self) -> Rect {
        self.clip.unwrap_or(rect(0.0, -self.s.top, self.s.view_w, self.s.view_h + self.s.top))
    }

    /// Guarda um alvo para o controle andar até ele.
    fn target(&mut self, r: Rect, clip: Option<Rect>, area: u64) {
        let view = rect(0.0, -self.s.top, self.s.view_w, self.s.view_h + self.s.top);
        self.s.targets.push(Target { r, clip: clip.unwrap_or(view), area, field: false, rows: self.rows, harea: self.harea });
        let mut node = a11y::Node::default();
        // Ícone com dica desenhada antes do clique: a dica é o nome.
        if let Some((tr, name)) = self.tip_name.take() {
            if tr == r {
                node.name = name;
            }
        }
        self.s.names.push(node);
    }

    /// Narrador: nome e papel do alvo `n` (o índice de antes de registrá-lo). Nada se o alvo não
    /// entrou (controle bloqueado) ou se nenhum leitor de tela pediu.
    fn named(&mut self, n: usize, name: &str, role: a11y::Role, on: Option<bool>) {
        if !a11y::on() {
            return;
        }
        if let Some(x) = self.s.names.get_mut(n) {
            *x = a11y::Node { name: crate::i18n::tr(name).into_owned(), role, on };
        }
    }

    /// `hit` com nome, papel e estado (`on`: escolhido ou marcado) para o Narrador.
    pub fn hit_as(&mut self, key: &str, r: Rect, name: &str, role: a11y::Role, on: Option<bool>) -> bool {
        let n = self.s.targets.len();
        let clicked = self.hit(key, r);
        self.named(n, name, role, on);
        clicked
    }

    /// Devolve true no clique que começou e terminou sobre este controle.
    fn clickable(&mut self, id: u64, r: Rect) -> bool {
        if !self.blocked {
            self.target(self.screen(r), self.clip, self.area);
        }
        let hover = self.hover(r);
        if hover && self.s.pressed {
            self.s.active = id;
        }
        let clicked = hover && self.s.released && self.s.active == id;
        if self.s.released && self.s.active == id {
            self.s.active = 0;
        }
        clicked
    }

    pub fn is_hover(&self, r: Rect) -> bool {
        self.hover(r)
    }

    /// Interpola suavemente um estado visual até `target`; para sozinho ao assentar.
    pub fn anim(&mut self, key: u64, target: f32, speed: f32) -> f32 {
        let dt = self.s.dt;
        let cur = *self.s.anim.entry(key).or_insert(target);
        let diff = target - cur;
        if diff.abs() <= 0.008 {
            self.s.anim.insert(key, target);
            return target;
        }
        let next = cur + diff * (1.0 - (-speed * dt).exp());
        let done = (target - next).abs() <= 0.008;
        let val = if done { target } else { next };
        self.s.anim.insert(key, val);
        if !done {
            self.s.animating = true;
        }
        val
    }

    /// Área rolável. O conteúdo desenhado depois disso usa coordenadas sem rolagem.
    pub fn begin_scroll(&mut self, key: &str, r: Rect, content_h: f32) {
        debug_assert!(self.harea == 0, "begin_scroll dentro de begin_hscroll");
        let id = hash_id(key);
        let max = (content_h - r.h).max(0.0);
        let mut v = self.s.scroll.get(&id).copied().unwrap_or(0.0);
        if self.s.stick == id {
            v = max;
            self.s.stick = 0;
        }
        self.s.scroll_max.insert(id, max);
        if !self.blocked && r.contains(self.s.mx, self.s.my) && self.s.wheel != 0.0 {
            v -= self.s.wheel * 72.0;
            self.s.needs_redraw = true;
        }
        self.bar = None;
        if max > 0.0 {
            let bar_id = id ^ 2;
            let h = (r.h * r.h / content_h).max(32.0);
            let span = r.h - h;
            let top = r.y + span * (v.clamp(0.0, max) / max);
            let over = self.s.mx >= r.right() && self.s.mx <= r.right() + BAR_GAP + BAR_W && self.s.my >= r.y && self.s.my <= r.bottom();
            if !self.blocked && over && self.s.pressed {
                self.s.active = bar_id;
                // Clicar fora do trilho claro leva a barra até ali.
                let on_thumb = self.s.my >= top && self.s.my <= top + h;
                self.s.grab = if on_thumb { self.s.my - top } else { h / 2.0 };
            }
            if self.s.active == bar_id {
                v = (self.s.my - self.s.grab - r.y) / span * max;
                self.s.needs_redraw = true;
                if self.s.released || !self.s.down {
                    self.s.active = 0;
                }
            }
            v = v.clamp(0.0, max);
            self.bar = Some(Bar { r, y: r.y + span * (v / max), h, id: bar_id });
        }
        v = v.clamp(0.0, max);
        self.s.scroll.insert(id, v);
        self.dy = v;
        self.clip = Some(r);
        self.area = id;
        self.c.push_clip(r);
        self.c.translate(0.0, -v);
    }

    /// `begin_scroll` de uma lista de linhas, que pode ter milhares: para o Tab ela é uma parada só.
    pub fn begin_rows(&mut self, key: &str, r: Rect, content_h: f32) {
        self.begin_scroll(key, r, content_h);
        self.rows = true;
    }

    pub fn end_scroll(&mut self) {
        self.c.translate(0.0, 0.0);
        self.c.pop_clip();
        self.dy = 0.0;
        self.clip = None;
        self.area = 0;
        self.rows = false;
        if let Some(b) = self.bar.take() {
            let hot = self.s.active == b.id;
            let near = !self.blocked
                && self.s.mx >= b.r.right()
                && self.s.mx <= b.r.right() + BAR_GAP + BAR_W
                && self.s.my >= b.r.y
                && self.s.my <= b.r.bottom();
            let color = if hot { ACCENT } else if near { TEXT2 } else { BORDER2 };
            let w = if hot || near { 5.0 } else { 3.0 };
            self.c.round(rect(b.r.right() + BAR_GAP, b.y, w, b.h), w / 2.0, color);
        }
    }

    /// Rolagem para os lados em `r` (nas coordenadas de agora: pode ficar dentro de `begin_scroll`, não
    /// o contrário). O que se desenha até `end_hscroll` tem `content_w` de largura e anda para os
    /// lados; a barra fica embaixo de `r`, na margem, como a vertical fica à direita. Rola com
    /// Shift+roda ou a roda de lado, arrastando a barra, e com Tab ou o controle até o item à vista.
    pub fn begin_hscroll(&mut self, key: &str, r: Rect, content_w: f32) {
        debug_assert!(self.harea == 0, "begin_hscroll dentro de outro");
        let id = hash_id(key);
        let max = (content_w - r.w).max(0.0);
        let mut v = self.s.scroll.get(&id).copied().unwrap_or(0.0);
        self.s.scroll_max.insert(id, max);
        let out = self.view();
        let live = !self.blocked && out.contains(self.s.mx, self.s.my);
        // Mouse nas coordenadas de `r`.
        let (mx, my) = (self.s.mx, self.s.my + self.dy);
        if live && r.contains(mx, my) && self.s.hwheel != 0.0 && max > 0.0 {
            v += self.s.hwheel * 72.0;
            self.s.needs_redraw = true;
        }
        self.hbar = None;
        if max > 0.0 {
            let bar_id = id ^ 4;
            let w = (r.w * r.w / content_w).max(32.0);
            let span = r.w - w;
            let left = r.x + span * (v.clamp(0.0, max) / max);
            let over = live && mx >= r.x && mx <= r.right() && my >= r.bottom() && my <= r.bottom() + BAR_GAP + BAR_W;
            if over && self.s.pressed {
                self.s.active = bar_id;
                // Clicar fora do trilho claro leva a barra até ali.
                self.s.grab = if mx >= left && mx <= left + w { mx - left } else { w / 2.0 };
            }
            if self.s.active == bar_id {
                v = (mx - self.s.grab - r.x) / span * max;
                self.s.needs_redraw = true;
                if self.s.released || !self.s.down {
                    self.s.active = 0;
                }
            }
            v = v.clamp(0.0, max);
            self.hbar = Some(Bar { r, y: r.x + span * (v / max), h: w, id: bar_id });
        }
        v = v.clamp(0.0, max);
        self.s.scroll.insert(id, v);
        // A vista nova é `r` na tela, presa à de fora: com `r` fora dela, a vista fica na borda (vazia)
        // e o Tab e o controle ainda sabem para que lado rolar.
        let at = self.screen(r);
        let (x0, x1) = (at.x.clamp(out.x, out.right()), at.right().clamp(out.x, out.right()));
        let (y0, y1) = (at.y.clamp(out.y, out.bottom()), at.bottom().clamp(out.y, out.bottom()));
        self.hout = Some(self.clip);
        self.clip = Some(rect(x0, y0, x1 - x0, y1 - y0));
        self.dx = v;
        self.harea = id;
        self.c.push_clip(r);
        self.c.translate(-v, -self.dy);
    }

    pub fn end_hscroll(&mut self) {
        self.c.translate(0.0, -self.dy);
        self.c.pop_clip();
        self.dx = 0.0;
        self.harea = 0;
        self.clip = self.hout.take().flatten();
        if let Some(b) = self.hbar.take() {
            let (mx, my) = (self.s.mx, self.s.my + self.dy);
            let hot = self.s.active == b.id;
            let near = !self.blocked && self.view().contains(self.s.mx, self.s.my) && mx >= b.r.x && mx <= b.r.right() && my >= b.r.bottom() && my <= b.r.bottom() + BAR_GAP + BAR_W;
            let color = if hot { ACCENT } else if near { TEXT2 } else { BORDER2 };
            let h = if hot || near { 5.0 } else { 3.0 };
            self.c.round(rect(b.y, b.r.bottom() + BAR_GAP, b.h, h), h / 2.0, color);
        }
    }

    /// Se a lista está no fim, continua no fim quando crescer. Rolar para cima solta.
    pub fn stick_bottom(&mut self, key: &str) {
        let id = hash_id(key);
        let v = self.s.scroll.get(&id).copied().unwrap_or(0.0);
        if v >= self.s.scroll_max.get(&id).copied().unwrap_or(0.0) - 2.0 {
            self.s.stick = id;
        }
    }

    /// Volta uma lista ao topo, ao trocar de pasta ou de aba.
    pub fn reset_scroll(&mut self, key: &str) {
        self.s.scroll.remove(&hash_id(key));
    }

    /// Leva uma lista direto a um ponto do conteúdo.
    pub fn set_scroll(&mut self, key: &str, y: f32) {
        self.s.scroll.insert(hash_id(key), y);
        self.s.needs_redraw = true;
    }

    /// Dica que aparece com o mouse em cima, por cima de tudo.
    pub fn tip(&mut self, r: Rect, text: &str) {
        if a11y::on() {
            // A dica dá nome ao ícone clicável do mesmo lugar, venha antes ou depois do clique.
            let at = self.screen(r);
            let name = crate::i18n::tr(text).into_owned();
            match (self.s.targets.last(), self.s.names.last_mut()) {
                (Some(t), Some(n)) if t.r == at && n.name.is_empty() => n.name = name,
                _ => self.tip_name = Some((at, name)),
            }
        }
        if self.hover(r) {
            // A dica é desenhada fora da lista: guarda onde a linha está na tela, já com a rolagem.
            self.tip = Some((self.screen(r), text.to_string()));
        }
    }

    /// `tip` que abre à direita do controle, no meio da altura dele (ícones da barra lateral compacta).
    pub fn tip_right(&mut self, r: Rect, text: &str) {
        self.tip(r, text);
        if self.hover(r) {
            // A dica abre 6 abaixo do retângulo guardado: um sem altura, acima do meio, a centraliza.
            let at = self.screen(r);
            self.tip = Some((rect(at.right() + 8.0, at.y + at.h / 2.0 - 21.0, 0.0, 0.0), text.to_string()));
        }
    }

    /// Rolagem guardada de uma lista, antes de desenhar.
    pub fn scroll_y_of(&self, key: &str) -> f32 {
        self.s.scroll.get(&hash_id(key)).copied().unwrap_or(0.0)
    }

    pub fn scroll_y(&self) -> f32 {
        self.dy
    }

    pub fn card(&self, r: Rect) {
        self.c.round(r, 12.0, CARD);
        self.c.round_line(r, 12.0, BORDER, 1.0);
        if r.w > 28.0 {
            self.c.line(r.x + 12.0, r.y + 1.0, r.right() - 12.0, r.y + 1.0, SHEEN, 1.0);
        }
    }

    pub fn card_on(&self, r: Rect) {
        self.c.round(r, 12.0, CARD2);
        self.c.round_line(r, 12.0, ACCENT.alpha(0.35), 1.0);
        if r.w > 28.0 {
            self.c.line(r.x + 12.0, r.y + 1.0, r.right() - 12.0, r.y + 1.0, ACCENT.alpha(0.22), 1.0);
        }
    }

    /// Cartão de destaque com gradiente tonal sutil da cor de acento.
    pub fn card_hero(&self, r: Rect) {
        self.c.round(r, 14.0, CARD);
        self.c.round_grad_h(
            r,
            14.0,
            &[
                (0.0, ACCENT.alpha(0.10)),
                (1.0, ACCENT_DEEP.alpha(0.02)),
            ],
        );
        self.c.round_line(r, 14.0, ACCENT.alpha(0.30), 1.0);
        if r.w > 32.0 {
            self.c.line(r.x + 14.0, r.y + 1.0, r.right() - 14.0, r.y + 1.0, WHITE.alpha(0.12), 1.0);
        }
    }

    /// Etiqueta pílula colorida (traduzida). Devolve a largura ocupada.
    pub fn badge(&self, x: f32, y: f32, h: f32, text: &str, color: Color) -> f32 {
        let t = crate::i18n::tr(text);
        self.badge_raw(x, y, h, &t, color)
    }

    /// Etiqueta pílula colorida (texto cru, sem tradução). Devolve a largura ocupada.
    pub fn badge_raw(&self, x: f32, y: f32, h: f32, text: &str, color: Color) -> f32 {
        let w = (measure_raw(text, 11.5, Weight::Semibold) + 18.0).max(28.0);
        let r = rect(x, y, w, h);
        self.c.round(r, h / 2.0, color.alpha(0.14));
        self.c.round_line(r, h / 2.0, color.alpha(0.34), 1.0);
        self.c.text_raw(r, text, 11.5, color, Align::Center, Weight::Semibold);
        w
    }

    /// Etiqueta pílula com ponto de estado à esquerda (traduzida). Devolve a largura ocupada.
    #[allow(dead_code)]
    pub fn badge_dot(&self, x: f32, y: f32, h: f32, text: &str, color: Color) -> f32 {
        let t = crate::i18n::tr(text);
        self.badge_dot_raw(x, y, h, &t, color)
    }

    /// Etiqueta pílula com ponto de estado à esquerda (texto cru). Devolve a largura ocupada.
    #[allow(dead_code)]
    pub fn badge_dot_raw(&self, x: f32, y: f32, h: f32, text: &str, color: Color) -> f32 {
        let tw = measure_raw(text, 11.5, Weight::Semibold);
        let w = (tw + 28.0).max(38.0);
        let r = rect(x, y, w, h);
        self.c.round(r, h / 2.0, color.alpha(0.14));
        self.c.round_line(r, h / 2.0, color.alpha(0.34), 1.0);
        self.c.circle(r.x + 11.0, r.y + h / 2.0, 3.0, color);
        self.c.text_raw(rect(r.x + 18.0, r.y, w - 24.0, h), text, 11.5, color, Align::Left, Weight::Semibold);
        w
    }

    fn draw_switch_pill(&self, pill: Rect, t: f32, hover: bool, enabled: bool) {
        let track = if enabled { rgb(0x252c3b).lerp(ACCENT.alpha(0.30), t) } else { SIDE };
        let rim = if !enabled { BORDER } else if hover { BORDER2 } else { BORDER }.lerp(if enabled { ACCENT } else { BORDER }, t);
        let rad = pill.h / 2.0;
        self.c.round(pill, rad, track);
        self.c.round_line(pill, rad, rim, 1.0);
        let travel = (pill.w - pill.h).max(0.0);
        let cx = pill.x + rad + travel * t;
        let cy = pill.y + rad;
        if enabled && t > 0.2 {
            self.c.circle(cx, cy, rad * 0.85, ACCENT.alpha(0.22 * t));
        }
        let knob = if enabled { TEXT2.lerp(ACCENT, t) } else { MUTED.alpha(0.6) };
        self.c.circle(cx, cy, (rad - 3.5).max(5.0), knob);
    }

    /// Interruptor pílula moderno à esquerda + rótulo à direita.
    pub fn switch(&mut self, key: &str, r: Rect, label: &str, val: &mut bool) -> bool {
        let id = hash_id(key);
        let n = self.s.targets.len();
        let clicked = self.clickable(id, r);
        if clicked {
            *val = !*val;
        }
        self.named(n, label, a11y::Role::Check, Some(*val));
        let hover = self.hover(r);
        let t = self.anim(id ^ 0x55, if *val { 1.0 } else { 0.0 }, 18.0);
        let pill = rect(r.x, r.y + (r.h - 20.0) / 2.0, 36.0, 20.0);
        self.draw_switch_pill(pill, t, hover, true);
        self.c.text_fit(rect(r.x + 44.0, r.y, (r.w - 44.0).max(0.0), r.h), label, 13.5, TEXT, Align::Left, Weight::Regular);
        clicked
    }

    /// Interruptor pílula à esquerda + rótulo com quebra de linha à direita.
    #[allow(dead_code)]
    pub fn switch_wrap(&mut self, key: &str, r: Rect, label: &str, val: &mut bool) -> bool {
        let id = hash_id(key);
        let n = self.s.targets.len();
        let clicked = self.clickable(id, r);
        if clicked {
            *val = !*val;
        }
        self.named(n, label, a11y::Role::Check, Some(*val));
        let hover = self.hover(r);
        let t = self.anim(id ^ 0x56, if *val { 1.0 } else { 0.0 }, 18.0);
        let pill = rect(r.x, r.y + 3.0, 36.0, 20.0);
        self.draw_switch_pill(pill, t, hover, true);
        self.c.text_wrap(rect(r.x + 44.0, r.y + 2.0, (r.w - 44.0).max(0.0), (r.h - 2.0).max(0.0)), label, 13.5, TEXT, Weight::Regular);
        clicked
    }

    /// Rótulo à esquerda + interruptor pílula alinhado à direita.
    #[allow(dead_code)]
    pub fn switch_right(&mut self, key: &str, r: Rect, label: &str, val: &mut bool) -> bool {
        let id = hash_id(key);
        let n = self.s.targets.len();
        let clicked = self.clickable(id, r);
        if clicked {
            *val = !*val;
        }
        self.named(n, label, a11y::Role::Check, Some(*val));
        let hover = self.hover(r);
        let t = self.anim(id ^ 0x58, if *val { 1.0 } else { 0.0 }, 18.0);
        self.c.text_fit(rect(r.x, r.y, (r.w - 46.0).max(0.0), r.h), label, 13.5, TEXT, Align::Left, Weight::Regular);
        let pill = rect(r.right() - 38.0, r.y + (r.h - 20.0) / 2.0, 36.0, 20.0);
        self.draw_switch_pill(pill, t, hover, true);
        clicked
    }

    /// Cartão interativo com título, subtítulo e interruptor pílula à direita.
    pub fn switch_tile(&mut self, key: &str, r: Rect, title: &str, sub: &str, val: &mut bool) -> bool {
        self.switch_tile_ex(key, r, title, sub, val, true, None)
    }

    /// Cartão interativo com opção de trava (`enabled`) e etiqueta opcional junto ao título.
    #[allow(clippy::too_many_arguments)]
    pub fn switch_tile_ex(
        &mut self,
        key: &str,
        r: Rect,
        title: &str,
        sub: &str,
        val: &mut bool,
        enabled: bool,
        tag: Option<(&str, Color)>,
    ) -> bool {
        let id = hash_id(key);
        let hover = enabled && self.hover(r);
        let n = self.s.targets.len();
        let clicked = enabled && self.clickable(id, r);
        if clicked {
            *val = !*val;
        }
        self.named(n, title, a11y::Role::Check, Some(*val));
        let t = self.anim(id ^ 0x57, if *val { 1.0 } else { 0.0 }, 18.0);
        let bg = if !enabled { SIDE } else if hover { CARD2 } else { CARD };
        self.c.round(r, 12.0, bg);
        let rim = if !enabled { BORDER } else if *val { ACCENT.alpha(0.32) } else if hover { BORDER2 } else { BORDER };
        self.c.round_line(r, 12.0, rim, 1.0);
        if r.w > 28.0 {
            self.c.line(r.x + 12.0, r.y + 1.0, r.right() - 12.0, r.y + 1.0, SHEEN, 1.0);
        }
        let tw = (r.w - 68.0).max(20.0);
        let mut title_w = tw;
        if let Some((bt, bc)) = tag {
            let bw = (measure(bt, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
            if tw > bw + 56.0 {
                let title_need = measure(title, 13.5, Weight::Semibold, None).0.min(tw - bw - 8.0);
                self.badge(r.x + 14.0 + title_need + 8.0, r.y + 10.0, 20.0, bt, bc);
                title_w = title_need;
            }
        }
        let fg = if enabled { TEXT } else { TEXT2 };
        self.c.text_fit(rect(r.x + 14.0, r.y + 10.0, title_w, 20.0), title, 13.5, fg, Align::Left, Weight::Semibold);
        if r.h >= 66.0 {
            self.c.text_wrap(rect(r.x + 14.0, r.y + 32.0, tw, (r.h - 38.0).max(16.0)), sub, 11.5, MUTED, Weight::Regular);
        } else {
            self.c.text_fit(rect(r.x + 14.0, r.y + 31.0, tw, 18.0), sub, 11.5, MUTED, Align::Left, Weight::Regular);
        }
        let pill = rect(r.right() - 52.0, r.y + (r.h - 22.0) / 2.0, 38.0, 22.0);
        self.draw_switch_pill(pill, t, hover, enabled);
        clicked
    }

    /// Cartão de indicador numérico (KPI): rótulo superior, valor em destaque e detalhe inferior.
    #[allow(dead_code)]
    pub fn kpi_card(&self, r: Rect, label: &str, value: &str, sub: &str, accent: Color) {
        self.card(r);
        if r.w > 28.0 {
            self.c.round(rect(r.x + 14.0, r.y + 1.0, (r.w - 28.0).min(42.0), 2.5), 1.25, accent.alpha(0.75));
        }
        self.c.text_fit(rect(r.x + 14.0, r.y + 10.0, (r.w - 28.0).max(0.0), 16.0), label, 11.5, MUTED, Align::Left, Weight::Semibold);
        self.c.text_fit_raw(rect(r.x + 14.0, r.y + 28.0, (r.w - 28.0).max(0.0), 26.0), value, 20.0, TEXT, Align::Left, Weight::Semibold);
        if !sub.is_empty() && r.h >= 72.0 {
            self.c.text_fit_raw(rect(r.x + 14.0, r.bottom() - 22.0, (r.w - 28.0).max(0.0), 16.0), sub, 11.5, MUTED, Align::Left, Weight::Regular);
        }
    }

    /// Altura exata necessária para `banner` numa largura `w`, evitando qualquer corte de texto.
    #[allow(dead_code)]
    pub fn banner_h(w: f32, title: &str, body: &str) -> f32 {
        let tw = (w - 34.0).max(80.0);
        let th = if title.is_empty() { 0.0 } else { 20.0 };
        let bh = if body.is_empty() { 0.0 } else { measure(body, 12.5, Weight::Regular, Some(tw)).1.ceil() };
        (20.0 + th + if !title.is_empty() && !body.is_empty() { 4.0 } else { 0.0 } + bh).max(40.0)
    }

    /// Faixa tonal de aviso/informação com barra lateral colorida (sem gradiente arco-íris).
    #[allow(dead_code)]
    pub fn banner(&self, r: Rect, title: &str, body: &str, color: Color) {
        self.c.round(r, 10.0, color.alpha(0.08));
        self.c.round_line(r, 10.0, color.alpha(0.30), 1.0);
        self.c.round(rect(r.x + 1.0, r.y + 7.0, 3.0, (r.h - 14.0).max(6.0)), 1.5, color);
        let tx = r.x + 14.0;
        let tw = (r.w - 26.0).max(0.0);
        let mut y = r.y + 9.0;
        if !title.is_empty() {
            self.c.text_fit(rect(tx, y, tw, 18.0), title, 13.0, color, Align::Left, Weight::Semibold);
            y += 22.0;
        }
        if !body.is_empty() {
            self.c.text_wrap(rect(tx, y, tw, (r.bottom() - y - 6.0).max(16.0)), body, 12.5, TEXT2, Weight::Regular);
        }
    }

    /// Barra de progresso arredondada com transição tonal sutil de uma única cor.
    #[allow(dead_code)]
    pub fn progress_bar(&self, r: Rect, frac: f32, color: Color) {
        let rad = r.h / 2.0;
        self.c.round(r, rad, LINE);
        let f = frac.clamp(0.0, 1.0);
        let fw = (r.w * f).max(if f > 0.0 { r.h.min(r.w) } else { 0.0 });
        if fw > 0.5 {
            self.c.round_grad_h(rect(r.x, r.y, fw, r.h), rad, &[(0.0, color.lerp(WHITE, 0.14)), (1.0, color.lerp(BG, 0.14))]);
        }
    }

    /// Largura de uma pílula de filtro (`pill_chip`) já traduzida.
    #[allow(dead_code)]
    pub fn pill_chip_w(label: &str) -> f32 {
        (measure(label, 12.0, Weight::Semibold, None).0 + 22.0).max(40.0)
    }

    /// Largura de uma pílula de filtro com texto cru (ex.: com contadores dinâmicos).
    #[allow(dead_code)]
    pub fn pill_chip_raw_w(label: &str) -> f32 {
        (measure_raw(label, 12.0, Weight::Semibold) + 22.0).max(40.0)
    }

    /// Pílula selecionável para filtros rápidos.
    #[allow(dead_code)]
    pub fn pill_chip(&mut self, key: &str, r: Rect, label: &str, active: bool, color: Color) -> bool {
        let t = crate::i18n::tr(label);
        self.pill_chip_raw(key, r, &t, active, color)
    }

    /// Pílula selecionável para filtros rápidos com texto cru.
    #[allow(dead_code)]
    pub fn pill_chip_raw(&mut self, key: &str, r: Rect, label: &str, active: bool, color: Color) -> bool {
        let id = hash_id(key);
        let hover = self.hover(r);
        let n = self.s.targets.len();
        let clicked = self.clickable(id, r);
        self.named(n, label, a11y::Role::Tab, Some(active));
        let rad = r.h / 2.0;
        if active {
            self.c.round(r, rad, color.alpha(0.16));
            self.c.round_line(r, rad, color.alpha(0.48), 1.0);
            self.c.text_fit_raw(r.inset_xy(6.0, 0.0), label, 12.0, color, Align::Center, Weight::Semibold);
        } else {
            self.c.round(r, rad, if hover { CARD2 } else { CARD });
            self.c.round_line(r, rad, if hover { BORDER2 } else { BORDER }, 1.0);
            self.c.text_fit_raw(r.inset_xy(6.0, 0.0), label, 12.0, if hover { TEXT } else { TEXT2 }, Align::Center, Weight::Regular);
        }
        clicked
    }

    /// Botão secundário com tom semântico (`OK`, `WARN`, `REC`, `ACCENT`), sem competir com `button_prism`.
    #[allow(dead_code)]
    pub fn button_tone(&mut self, key: &str, r: Rect, label: &str, tone: Color, on: bool) -> bool {
        let id = hash_id(key);
        let hover = on && self.hover(r);
        let n = self.s.targets.len();
        let clicked = on && self.clickable(id, r);
        self.named(n, label, a11y::Role::Button, None);
        if on {
            self.c.round(r, 9.0, tone.alpha(if hover { 0.22 } else { 0.13 }));
            self.c.round_line(r, 9.0, tone.alpha(if hover { 0.56 } else { 0.36 }), 1.0);
            self.c.text_fit(rect(r.x + 6.0, r.y, r.w - 12.0, r.h), label, 13.5, tone, Align::Center, Weight::Semibold);
        } else {
            self.c.round(r, 9.0, SIDE);
            self.c.round_line(r, 9.0, BORDER, 1.0);
            self.c.text_fit(rect(r.x + 6.0, r.y, r.w - 12.0, r.h), label, 13.5, MUTED, Align::Center, Weight::Regular);
        }
        clicked
    }

    /// Linha chave-valor alinhada com divisória inferior sutil.
    #[allow(dead_code)]
    pub fn kv_row(&self, r: Rect, key: &str, val: &str, val_color: Color) {
        let kw = (r.w * 0.46).max(60.0);
        self.c.text_fit(rect(r.x, r.y, kw, r.h), key, 12.5, MUTED, Align::Left, Weight::Regular);
        self.c.text_fit_raw(rect(r.x + kw + 6.0, r.y, (r.w - kw - 6.0).max(0.0), r.h), val, 12.5, val_color, Align::Right, Weight::Semibold);
        self.c.line(r.x, r.bottom() - 0.5, r.right(), r.bottom() - 0.5, LINE.alpha(0.55), 1.0);
    }

    pub fn title(&self, r: Rect, s: &str) {
        self.c.text(r, s, 15.0, TEXT, Align::Left, Weight::Semibold);
    }

    pub fn label(&self, r: Rect, s: &str, color: Color) {
        self.c.text(r, s, 13.0, color, Align::Left, Weight::Regular);
    }

    pub fn button(&mut self, key: &str, r: Rect, label: &str, primary: bool) -> bool {
        self.button_ex(key, r, label, primary, true)
    }

    /// Botão principal com transição tonal sutil na mesma cor (ação de destaque da tela).
    pub fn button_prism(&mut self, key: &str, r: Rect, label: &str, on: bool) -> bool {
        let id = hash_id(key);
        let hover = on && self.hover(r);
        let n = self.s.targets.len();
        let clicked = on && self.clickable(id, r);
        self.named(n, label, a11y::Role::Button, None);
        if on {
            let boost = if hover { 0.12 } else { 0.0 };
            self.c.round_grad_v(r, 9.0, ACCENT_LIGHT.lerp(WHITE, boost), ACCENT_DEEP.lerp(WHITE, boost));
            if r.w > 20.0 {
                self.c.line(r.x + 9.0, r.y + 1.0, r.right() - 9.0, r.y + 1.0, WHITE.alpha(0.24), 1.0);
            }
            self.c.text_fit(rect(r.x + 8.0, r.y, r.w - 16.0, r.h), label, 13.5, ON_ACCENT, Align::Center, Weight::Semibold);
        } else {
            self.c.round(r, 9.0, LINE);
            self.c.text_fit(rect(r.x + 8.0, r.y, r.w - 16.0, r.h), label, 13.5, MUTED, Align::Center, Weight::Semibold);
        }
        clicked
    }

    pub fn button_ex(&mut self, key: &str, r: Rect, label: &str, primary: bool, on: bool) -> bool {
        let id = hash_id(key);
        let hover = on && self.hover(r);
        let n = self.s.targets.len();
        let clicked = on && self.clickable(id, r);
        self.named(n, label, a11y::Role::Button, None);
        if primary {
            let bg = if !on {
                LINE
            } else if hover {
                rgb(0x98d8ff)
            } else {
                ACCENT
            };
            self.c.round(r, 9.0, bg);
            if on && r.w > 20.0 {
                self.c.line(r.x + 9.0, r.y + 1.0, r.right() - 9.0, r.y + 1.0, WHITE.alpha(0.28), 1.0);
            }
            let fg = if on { ON_ACCENT } else { MUTED };
            self.c.text_fit(rect(r.x + 6.0, r.y, r.w - 12.0, r.h), label, 14.0, fg, Align::Center, Weight::Semibold);
        } else {
            let bg = if !on {
                SIDE
            } else if hover {
                rgb(0x283042)
            } else {
                CARD2
            };
            self.c.round(r, 9.0, bg);
            self.c.round_line(r, 9.0, if !on { BORDER } else if hover { BORDER2 } else { BORDER }, 1.0);
            self.c.text_fit(rect(r.x + 6.0, r.y, r.w - 12.0, r.h), label, 14.0, if on { TEXT } else { MUTED }, Align::Center, Weight::Regular);
        }
        clicked
    }

    /// Largura de `segment` com estes nomes, para alinhar à direita.
    pub fn segment_width(names: &[&str]) -> f32 {
        names.iter().map(|n| measure(n, 14.0, Weight::Semibold, None).0 + 28.0 + 4.0).sum::<f32>() - 4.0
    }

    /// Abas (ou escolha de uma entre poucas): trilho escuro rebaixado com a escolha em CARD2 e traço prismático.
    pub fn segment(&mut self, key: &str, x: f32, y: f32, h: f32, names: &[&str], sel: &mut usize) -> bool {
        let total_w = Self::segment_width(names);
        if total_w > 0.0 {
            let track = rect(x - 3.0, y - 2.0, total_w + 6.0, h + 4.0);
            self.c.round(track, 10.0, BG);
            self.c.round_line(track, 10.0, BORDER, 1.0);
        }
        let mut cx = x;
        let mut changed = false;
        for (i, name) in names.iter().enumerate() {
            let w = measure(name, 14.0, Weight::Semibold, None).0 + 28.0;
            let r = rect(cx, y, w, h);
            let id = hash_id(&format!("{key}#{i}"));
            let hover = self.hover(r);
            let n = self.s.targets.len();
            let hit = self.clickable(id, r);
            self.named(n, name, a11y::Role::Tab, Some(*sel == i));
            if hit && *sel != i {
                *sel = i;
                changed = true;
                self.s.needs_redraw = true;
            }
            let on = *sel == i;
            if on {
                self.c.round(r, 8.0, CARD2);
                self.c.round_line(r, 8.0, BORDER2.alpha(0.65), 1.0);
                self.c.round_grad_h(rect(r.x + 12.0, r.bottom() - 3.0, r.w - 24.0, 2.0), 1.0, &[(0.0, ACCENT_LIGHT), (1.0, ACCENT_DEEP)]);
            } else if hover {
                self.c.round(r, 8.0, LINE.alpha(0.65));
            }
            let color = if on || hover { TEXT } else { TEXT2 };
            self.c.text(r, name, 14.0, color, Align::Center, if on { Weight::Semibold } else { Weight::Regular });
            cx += w + 4.0;
        }
        changed
    }

    #[allow(clippy::too_many_arguments)]
    /// Abas sob o título de uma página: a escolhida em CARD2 com indicador luminoso, as outras em MUTED.
    pub fn tabs<S: AsRef<str>>(&mut self, key: &str, x: f32, y: f32, names: &[S], sel: &mut usize, on: bool, warn: Option<usize>) {
        if on {
            self.tab_step(sel, names.len());
        }
        let mut cx = x;
        for (i, name) in names.iter().enumerate() {
            let name = name.as_ref();
            let w = measure(name, 14.0, Weight::Semibold, None).0 + 28.0;
            let r = rect(cx, y, w, 34.0);
            let cur = *sel == i;
            let hover = on && self.hover(r);
            if cur {
                self.c.round(r, 9.0, CARD2);
                self.c.round_line(r, 9.0, BORDER2.alpha(0.7), 1.0);
                self.c.round_grad_h(rect(r.x + 12.0, r.bottom() - 3.0, r.w - 24.0, 2.0), 1.0, &[(0.0, ACCENT_LIGHT), (1.0, ACCENT_DEEP)]);
            } else if hover {
                self.c.round(r, 9.0, CARD);
            }
            if on && self.hit(&format!("{key}{i}"), r) {
                *sel = i;
            }
            let color = if warn == Some(i) { WARN } else if cur || hover { TEXT } else { MUTED };
            self.c.text_raw(r, name, 14.0, color, Align::Center, if cur { Weight::Semibold } else { Weight::Regular });
            cx += w + 4.0;
        }
    }

    pub fn check(&mut self, key: &str, r: Rect, label: &str, val: &mut bool) -> bool {
        self.check_in(key, r, Some(label), label, val, false)
    }

    pub fn check_wrap(&mut self, key: &str, r: Rect, label: &str, val: &mut bool) -> bool {
        self.check_in(key, r, Some(label), label, val, true)
    }

    /// Caixa de marcar sem rótulo visível, centralizada em `r`.
    pub fn check_box(&mut self, key: &str, r: Rect, a11y_label: &str, val: &mut bool) -> bool {
        self.check_in(key, r, None, a11y_label, val, false)
    }

    fn check_in(&mut self, key: &str, r: Rect, shown: Option<&str>, a11y_label: &str, val: &mut bool, wrap: bool) -> bool {
        let id = hash_id(key);
        let n = self.s.targets.len();
        let clicked = self.clickable(id, r);
        if clicked {
            *val = !*val;
        }
        self.named(n, a11y_label, a11y::Role::Check, Some(*val));
        let hover = self.hover(r);
        let bx = match shown {
            Some(_) => rect(r.x, if wrap { r.y + 4.0 } else { r.y + (r.h - 18.0) / 2.0 }, 18.0, 18.0),
            None => rect(r.x + (r.w - 18.0).max(0.0) / 2.0, r.y + (r.h - 18.0).max(0.0) / 2.0, 18.0, 18.0),
        };
        if *val {
            self.c.round(bx, 5.0, ACCENT);
            self.c.icon(bx.x, bx.y, 18.0, &[&[(6.0, 12.5), (10.0, 16.5), (18.0, 7.5)]], ON_ACCENT);
        } else {
            self.c.round(bx, 5.0, BG);
            self.c.round_line(bx, 5.0, if hover { ACCENT.alpha(0.75) } else { BORDER2 }, 1.2);
        }
        if let Some(label) = shown {
            let t = rect(r.x + 28.0, r.y + if wrap { 2.0 } else { 0.0 }, r.w - 28.0, r.h);
            if wrap {
                self.c.text_wrap(t, label, 14.0, TEXT, Weight::Regular);
            } else {
                self.c.text(t, label, 14.0, TEXT, Align::Left, Weight::Regular);
            }
        }
        clicked
    }

    pub fn select(&mut self, key: &str, r: Rect, options: &[String], sel: &mut usize) -> bool {
        self.select_in(key, r, options, &[], glyph::Style::Xbox, sel)
    }

    /// Lista de botões do controle: cada opção mostra o ícone do botão antes do nome. `glyphs` tem
    /// um bit por opção, na mesma ordem; 0 é opção sem ícone ("Nenhum", "Sozinho").
    pub fn select_pad(&mut self, key: &str, r: Rect, options: &[String], glyphs: &[crate::sys::pads::Buttons], style: glyph::Style, sel: &mut usize) -> bool {
        self.select_in(key, r, options, glyphs, style, sel)
    }

    fn select_in(&mut self, key: &str, r: Rect, options: &[String], glyphs: &[crate::sys::pads::Buttons], style: glyph::Style, sel: &mut usize) -> bool {
        let id = hash_id(key);
        let mut changed = false;
        if let Some((pid, v)) = self.s.popup_pick {
            if pid == id {
                *sel = v;
                changed = true;
                self.s.popup_pick = None;
            }
        }
        let hover = self.hover(r);
        let n = self.s.targets.len();
        let open = self.clickable(id, r);
        self.named(n, options.get(*sel).map_or("", |o| o.as_str()), a11y::Role::Combo, None);
        if open {
            let h = popup_h(options.len(), self.s.view_h);
            // Larga só o bastante para a opção mais longa: uma caixa larga não abre uma lista enorme.
            let widest = options.iter().map(|o| measure(o, 14.0, Weight::Regular, None).0).fold(0.0, f32::max);
            let icon = if glyphs.iter().any(|&g| g != 0) { GLYPH_H + 8.0 } else { 0.0 };
            let w = r.w.min((widest + icon + 40.0).max(200.0));
            let (x, y) = (r.x - self.dx, r.y - self.dy);
            let mut top = y + r.h + 4.0;
            // Sem espaço embaixo, a lista abre para cima.
            if self.s.view_h > 0.0 && top + h > self.s.view_h - 8.0 {
                top = (y - h - 4.0).max(8.0);
            }
            // Abre já mostrando a opção escolhida.
            let max = (options.len() as f32 * ROW + 8.0 - h).max(0.0);
            self.s.popup = Some(Popup {
                id,
                rect: rect(x, top, w, h),
                options: options.to_vec(),
                selected: *sel,
                off: Vec::new(),
                top: ((*sel as f32 - (ROWS_MAX / 2.0).floor()).max(0.0) * ROW).min(max),
                glyphs: glyphs.to_vec(),
                style,
            });
            self.s.popup_new = true;
            self.s.needs_redraw = true;
        }
        self.c.round(r, 9.0, BG);
        self.c.round_line(r, 9.0, if hover { BORDER2 } else { BORDER }, 1.0);
        let label = options.get(*sel).map(String::as_str).unwrap_or("");
        let gap = match glyphs.get(*sel).copied().unwrap_or(0) {
            0 => 0.0,
            bit => glyph::draw(self.c, r.x + 10.0, r.y + r.h / 2.0, GLYPH_H, style, bit, TEXT) + 6.0,
        };
        // O texto acaba 8 px antes do chevron (que começa em right - 24), para não encostar nele.
        let t = rect(r.x + 10.0 + gap, r.y, r.w - 42.0 - gap, r.h);
        self.c.text_fit(t, label, 14.0, TEXT, Align::Left, Weight::Regular);
        let (ax, ay) = (r.right() - 24.0, r.y + r.h / 2.0 - 2.0);
        self.c.line(ax, ay, ax + 5.0, ay + 5.0, MUTED, 1.5);
        self.c.line(ax + 5.0, ay + 5.0, ax + 10.0, ay, MUTED, 1.5);
        changed
    }

    /// Abre um menu onde o mouse está. A escolha chega depois por `menu_pick`.
    pub fn menu(&mut self, key: &str, items: &[(&str, bool)]) {
        let w = 230.0;
        let h = popup_h(items.len(), self.s.view_h);
        let mut x = self.s.mx;
        let mut y = self.s.my;
        if self.s.view_w > 0.0 && x + w > self.s.view_w - 8.0 {
            x = self.s.view_w - w - 8.0;
        }
        if self.s.view_h > 0.0 && y + h > self.s.view_h - 8.0 {
            y = (y - h).max(8.0);
        }
        self.s.popup = Some(Popup {
            id: hash_id(key),
            rect: rect(x, y, w, h),
            options: items.iter().map(|i| i.0.to_string()).collect(),
            selected: usize::MAX,
            off: items.iter().map(|i| !i.1).collect(),
            top: 0.0,
            glyphs: Vec::new(),
            style: glyph::Style::Xbox,
        });
        self.s.popup_new = true;
        self.s.needs_redraw = true;
    }

    pub fn menu_pick(&mut self, key: &str) -> Option<usize> {
        let id = hash_id(key);
        match self.s.popup_pick {
            Some((pid, v)) if pid == id => {
                self.s.popup_pick = None;
                Some(v)
            }
            _ => None,
        }
    }

    /// Janela própria de uma página. Enquanto ela estiver aberta, a página chama `block` antes de
    /// desenhar o resto (que deixa de receber cliques) e `sheet` no fim, para desenhar o fundo dela;
    /// os controles desenhados depois de `sheet` voltam a responder.
    #[cfg_attr(not(feature = "stream"), allow(dead_code))]
    pub fn block(&mut self) {
        self.blocked = true;
    }

    #[cfg_attr(not(feature = "stream"), allow(dead_code))]
    pub fn sheet(&mut self, w: f32, h: f32) -> Rect {
        let (vw, vh) = (self.s.view_w, self.s.view_h);
        self.c.translate(0.0, 0.0);
        self.dy = 0.0;
        self.dx = 0.0;
        self.clip = None;
        self.area = 0;
        self.harea = 0;
        self.c.fill(rect(0.0, 0.0, vw, vh), rgb(0x000000).alpha(0.6));
        #[cfg(debug_assertions)]
        gfx::forget_boxes();
        let w = w.min(vw - 48.0);
        let b = rect(((vw - w) / 2.0).floor(), ((vh - h) / 2.0).floor(), w, h);
        self.c.round(b, 14.0, CARD2);
        self.c.round_line(b, 14.0, BORDER2, 1.0);
        self.blocked = self.s.popup.is_some() || self.s.ask.is_some() || self.s.modal;
        b
    }

    /// Pergunta Sim ou Não. A resposta chega depois por `answered`, com a mesma chave.
    /// Há uma pergunta aberta (fechada sem `answered`, a resposta foi não).
    pub fn asking(&self) -> bool {
        self.s.ask.is_some()
    }

    pub fn ask(&mut self, key: &str, title: &str, body: &str) {
        self.s.ask = Some(Ask { id: hash_id(key), title: title.to_string(), body: body.to_string(), notice: false, check: None });
        self.s.ask_new = true;
        self.s.needs_redraw = true;
    }

    /// Pergunta com uma caixa de marcar. O estado dela chega por `ask_mark`, com qualquer resposta.
    pub fn ask_check(&mut self, key: &str, title: &str, body: &str, label: &str) {
        self.ask(key, title, body);
        if let Some(a) = &mut self.s.ask {
            a.check = Some((label.to_string(), false));
        }
    }

    pub fn ask_mark(&mut self, key: &str) -> Option<bool> {
        let id = hash_id(key);
        match self.s.ask_mark {
            Some((i, v)) if i == id => {
                self.s.ask_mark = None;
                Some(v)
            }
            _ => None,
        }
    }

    /// Aviso com um botão só.
    pub fn notice(&mut self, title: &str, body: &str) {
        self.s.ask = Some(Ask { id: 0, title: title.to_string(), body: body.to_string(), notice: true, check: None });
        self.s.ask_new = true;
        self.s.needs_redraw = true;
    }

    pub fn answered(&mut self, key: &str) -> bool {
        let id = hash_id(key);
        if self.s.answer == Some(id) {
            self.s.answer = None;
            return true;
        }
        false
    }

    /// Número com botões de menos e mais.
    pub fn stepper(&mut self, key: &str, r: Rect, val: &mut u32, range: (u32, u32), step: u32, unit: &str) -> bool {
        let mut changed = false;
        self.c.round(r, 9.0, BG);
        self.c.round_line(r, 9.0, BORDER, 1.0);
        let less = rect(r.x, r.y, 30.0, r.h);
        let more = rect(r.right() - 30.0, r.y, 30.0, r.h);
        if self.clickable(hash_id(&format!("{key}-")), less) {
            *val = val.saturating_sub(step).max(range.0);
            changed = true;
        }
        if self.clickable(hash_id(&format!("{key}+")), more) {
            *val = val.saturating_add(step).min(range.1);
            changed = true;
        }
        for (b, s) in [(less, "−"), (more, "+")] {
            let color = if self.hover(b) { ACCENT } else { TEXT2 };
            self.c.text(b, s, 16.0, color, Align::Center, Weight::Semibold);
        }
        self.c.text(r, &format!("{val}{unit}"), 13.0, TEXT, Align::Center, Weight::Regular);
        changed
    }

    /// Seletor de cor: o quadrado de saturação e brilho da matiz atual, e a faixa de matiz à
    /// direita. `r.h` é o lado do quadrado; a faixa ocupa mais 36 px de largura. Devolve true
    /// enquanto a pessoa arrasta.
    pub fn color_picker(&mut self, key: &str, r: Rect, hsv: &mut [f32; 3]) -> bool {
        const N: u32 = 64;
        let sq = rect(r.x, r.y, r.h, r.h);
        let hue = rect(r.x + r.h + 12.0, r.y, 24.0, r.h);
        // O quadrado é redesenhado a cada quadro porque muda junto com a matiz.
        let mut px = vec![0u8; (N * N * 4) as usize];
        for yy in 0..N {
            for xx in 0..N {
                let c = hsv_rgb(hsv[0], xx as f32 / (N - 1) as f32, 1.0 - yy as f32 / (N - 1) as f32);
                let i = ((yy * N + xx) * 4) as usize;
                px[i..i + 4].copy_from_slice(&[c[2], c[1], c[0], 255]);
            }
        }
        if let Some(b) = self.c.bitmap(N, N, &px) {
            self.c.draw_bitmap(&b, sq);
        }
        let mut hpx = vec![0u8; (N * 4) as usize];
        for yy in 0..N {
            let c = hsv_rgb(yy as f32 / (N - 1) as f32 * 360.0, 1.0, 1.0);
            let i = (yy * 4) as usize;
            hpx[i..i + 4].copy_from_slice(&[c[2], c[1], c[0], 255]);
        }
        if let Some(b) = self.c.bitmap(1, N, &hpx) {
            self.c.draw_bitmap(&b, hue);
        }
        let mut changed = false;
        let drag = |ui: &mut Self, name: &str, area: Rect| -> Option<(f32, f32)> {
            let id = hash_id(&format!("{key}{name}"));
            if ui.hover(area) && ui.s.pressed {
                ui.s.active = id;
            }
            if ui.s.active != id {
                return None;
            }
            if ui.s.released || !ui.s.down {
                ui.s.active = 0;
            }
            Some((((ui.s.mx + ui.dx - area.x) / area.w).clamp(0.0, 1.0), ((ui.s.my + ui.dy - area.y) / area.h).clamp(0.0, 1.0)))
        };
        if let Some((fx, fy)) = drag(self, "-sv", sq) {
            (hsv[1], hsv[2]) = (fx, 1.0 - fy);
            changed = true;
        }
        if let Some((_, fy)) = drag(self, "-h", hue) {
            hsv[0] = fy * 360.0;
            changed = true;
        }
        self.c.round_line(sq, 2.0, BORDER2, 1.0);
        self.c.round_line(hue, 2.0, BORDER2, 1.0);
        // Marcas: um anel no quadrado e uma barra na faixa.
        let (mx, my) = (sq.x + hsv[1] * sq.w, sq.y + (1.0 - hsv[2]) * sq.h);
        self.c.circle_line(mx, my, 6.0, if hsv[2] > 0.6 { rgb(0x000000) } else { WHITE }, 2.0);
        let hy = hue.y + hsv[0] / 360.0 * hue.h;
        self.c.round_line(rect(hue.x - 2.0, hy - 3.0, hue.w + 4.0, 6.0), 3.0, WHITE, 2.0);
        changed
    }

    pub fn slider(&mut self, key: &str, r: Rect, val: &mut f32) -> bool {
        let id = hash_id(key);
        let hover = self.hover(r);
        if hover && self.s.pressed {
            self.s.active = id;
        }
        let mut changed = false;
        if self.s.active == id {
            *val = ((self.s.mx + self.dx - r.x) / r.w).clamp(0.0, 1.0);
            changed = true;
            if self.s.released || !self.s.down {
                self.s.active = 0;
            }
        }
        let cy = r.y + r.h / 2.0;
        let fill_w = (r.w * *val).max(0.0);
        self.c.round(rect(r.x, cy - 3.0, r.w, 6.0), 3.0, LINE);
        if fill_w > 1.0 {
            self.c.round_grad_h(rect(r.x, cy - 3.0, fill_w, 6.0), 3.0, &[(0.0, ACCENT_LIGHT), (1.0, ACCENT_DEEP)]);
        }
        let kx = r.x + fill_w;
        if hover || self.s.active == id {
            self.c.circle(kx, cy, 11.0, ACCENT.alpha(0.22));
        }
        self.c.circle(kx, cy, 7.5, if hover || self.s.active == id { WHITE } else { ACCENT });
        self.c.circle_line(kx, cy, 7.5, BG, 2.0);
        changed
    }

    /// Arrastar que começou dentro de `r`: true enquanto o botão segue apertado (o mouse pode sair).
    pub fn drag(&mut self, key: &str, r: Rect) -> bool {
        let id = hash_id(key);
        if self.hover(r) && self.s.pressed {
            self.s.active = id;
        }
        let on = self.s.active == id;
        if on && (self.s.released || !self.s.down) {
            self.s.active = 0;
        }
        on
    }

    /// O campo de texto `key` está com o foco.
    pub fn focused(&self, key: &str) -> bool {
        self.s.focus == hash_id(key)
    }

    /// Campo que captura a próxima combinação de teclas. Esc cancela e Backspace limpa.
    pub fn hotkey(&mut self, key: &str, r: Rect, hk: &mut Hotkey) -> bool {
        let id = hash_id(key);
        let mut changed = false;
        if self.clickable(id, r) {
            self.s.capturing = id;
            self.s.needs_redraw = true;
        }
        // Botão do meio (roda) no campo apaga a combinação.
        if self.s.middle_released && self.hover(r) {
            *hk = Hotkey::default();
            changed = true;
            self.s.last_hotkey = id;
            if self.s.capturing == id {
                self.s.capturing = 0;
            }
        }
        let active = self.s.capturing == id;
        if active {
            if let Some(k) = self.s.key_event {
                *hk = k;
                changed = true;
                self.s.last_hotkey = id;
                self.s.capturing = 0;
            } else if self.s.key_cancel {
                self.s.capturing = 0;
            }
        }
        self.c.round(r, 9.0, BG);
        self.c.round_line(r, 9.0, if active { ACCENT } else { BORDER }, 1.0);
        let txt = if active { "Pressione as teclas".to_string() } else { hk.label() };
        let color = if active { ACCENT } else { TEXT };
        self.c.text(r.inset_xy(10.0, 0.0), &txt, 14.0, color, Align::Left, Weight::Regular);
        changed
    }

    /// Ícone do programa em `path`. Sem ícone, desenha a inicial de `name`.
    /// Imagem embutida no programa, em pixels prontos para a tela.
    pub fn image(&mut self, key: &str, size: u32, px: &[u8], r: Rect) {
        if !self.s.icons.contains_key(key) {
            let b = self.c.bitmap(size, size, px);
            self.s.icons.insert(key.to_string(), b);
        }
        if let Some(b) = self.s.icons.get(key).and_then(|b| b.as_ref()) {
            self.c.draw_bitmap(b, r);
        }
    }

    /// PNG embutido. Só abre quando aparece, e sai da memória ao fechar a janela.
    pub fn png(&mut self, key: &str, data: &[u8], r: Rect) {
        if !self.s.icons.contains_key(key) {
            let b = icons::decode_png(data).and_then(|(w, h, px)| self.c.bitmap(w, h, &px));
            self.s.icons.insert(key.to_string(), b);
        }
        if let Some(b) = self.s.icons.get(key).and_then(|b| b.as_ref()) {
            self.c.draw_bitmap(b, r);
        }
    }

    pub fn file_icon(&mut self, path: &str, name: &str, r: Rect) {
        let key = path.to_ascii_lowercase();
        if !self.s.icons.contains_key(&key) {
            let b = icons::load(path).and_then(|(w, h, px)| self.c.bitmap(w, h, &px));
            self.s.icons.insert(key.clone(), b);
        }
        match self.s.icons.get(&key).and_then(|b| b.as_ref()) {
            Some(b) => self.c.draw_bitmap(b, r),
            None => {
                self.c.round(r, 6.0, LINE);
                let l: String = name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
                self.c.text(r, &l, 11.0, TEXT2, Align::Center, Weight::Semibold);
            }
        }
    }

    /// Ícone pelo tipo do arquivo. Programas e atalhos usam o ícone deles mesmos.
    pub fn kind_icon(&mut self, path: &str, name: &str, dir: bool, r: Rect) {
        let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
        if !dir && matches!(ext.as_str(), "exe" | "lnk" | "ico" | "url" | "msc" | "cpl" | "scr") {
            return self.file_icon(path, name, r);
        }
        let key = if dir { "<pasta>".to_string() } else { format!("<tipo>.{ext}") };
        if !self.s.icons.contains_key(&key) {
            let probe = if dir { "pasta".to_string() } else { format!("arquivo.{ext}") };
            let b = icons::load_kind(&probe, dir).and_then(|(w, h, px)| self.c.bitmap(w, h, &px));
            self.s.icons.insert(key.clone(), b);
        }
        match self.s.icons.get(&key).and_then(|b| b.as_ref()) {
            Some(b) => self.c.draw_bitmap(b, r),
            None => self.c.round(r, 4.0, LINE),
        }
    }

    /// Campo de busca. Clique dá o foco; digitação chega pela janela.
    pub fn search(&mut self, key: &str, r: Rect, text: &mut String, hint: &str) -> bool {
        let id = hash_id(key);
        let n = self.s.targets.len();
        let clicked = self.clickable(id, r);
        if let Some(t) = self.s.targets.get_mut(n) {
            t.field = true;
        }
        self.named(n, if text.is_empty() { hint } else { text.as_str() }, a11y::Role::Edit, None);
        if clicked {
            self.s.focus = id;
        } else if self.s.released && !self.hover(r) && self.s.focus == id {
            self.s.focus = 0;
        }
        let on = self.s.focus == id;
        let mut changed = false;
        if on {
            if !self.s.typed.is_empty() {
                text.push_str(&self.s.typed);
                self.s.typed.clear();
                changed = true;
            }
            for _ in 0..self.s.backspace {
                changed |= text.pop().is_some();
            }
            self.s.backspace = 0;
            for _ in 0..self.s.kill_word {
                while text.ends_with(' ') {
                    text.pop();
                }
                while text.chars().last().is_some_and(|c| c != ' ') {
                    text.pop();
                }
                changed = true;
            }
            self.s.kill_word = 0;
        }
        self.c.round(r, 9.0, BG);
        self.c.round_line(r, 9.0, if on { ACCENT } else { BORDER }, 1.0);
        let t = r.inset_xy(10.0, 0.0);
        if text.is_empty() && !on {
            self.c.text(t, hint, 14.0, MUTED, Align::Left, Weight::Regular);
        } else {
            let shown = if on { format!("{text}|") } else { text.clone() };
            self.c.text(t, &shown, 14.0, TEXT, Align::Left, Weight::Regular);
        }
        changed
    }

    /// Clique com o botão direito numa área.
    pub fn right_hit(&mut self, r: Rect) -> bool {
        self.s.right_released && self.hover(r)
    }

    /// LT/RT do controle: aba anterior ou seguinte entre `n`, dando a volta.
    pub fn tab_step(&mut self, sel: &mut usize, n: usize) {
        if let Some(d) = self.s.pad_tab.take().filter(|_| n > 0) {
            *sel = (*sel as isize + d as isize).rem_euclid(n as isize) as usize;
            self.s.needs_redraw = true;
        }
    }

    /// Botão com área invisível, para linhas clicáveis.
    pub fn hit(&mut self, key: &str, r: Rect) -> bool {
        self.clickable(hash_id(key), r)
    }

    pub fn end(mut self) {
        self.c.translate(0.0, 0.0);
        let mut close = false;
        let mut pick = None;
        if let Some(p) = &mut self.s.popup {
            let max = (p.options.len() as f32 * ROW + 8.0 - p.rect.h).max(0.0);
            if self.s.wheel != 0.0 && p.rect.contains(self.s.mx, self.s.my) {
                p.top = (p.top - self.s.wheel * ROW * 3.0).clamp(0.0, max);
                self.s.needs_redraw = true;
            }
            let p = &*p;
            let shadow = rect(p.rect.x, p.rect.y, p.rect.w, p.rect.h);
            self.c.round(shadow, 10.0, CARD2);
            self.c.round_line(shadow, 10.0, BORDER2, 1.0);
            let inner = p.rect.inset_xy(0.0, 4.0);
            let mut rows = vec![];
            self.c.push_clip(inner);
            for (i, o) in p.options.iter().enumerate() {
                let r = rect(p.rect.x + 4.0, p.rect.y + 4.0 + i as f32 * ROW - p.top, p.rect.w - (if max > 0.0 { 16.0 } else { 8.0 }), ROW);
                if r.bottom() < inner.y || r.y > inner.bottom() {
                    continue;
                }
                let off = p.off.get(i).copied().unwrap_or(false);
                if !off {
                    rows.push((r, o.to_string()));
                }
                let hover = !off && r.contains(self.s.mx, self.s.my) && inner.contains(self.s.mx, self.s.my);
                if hover {
                    self.c.round(r, 6.0, BORDER);
                }
                let color = if off {
                    MUTED
                } else if i == p.selected {
                    ACCENT
                } else {
                    TEXT
                };
                let gap = match p.glyphs.get(i).copied().unwrap_or(0) {
                    0 => 0.0,
                    bit => glyph::draw(self.c, r.x + 8.0, r.y + r.h / 2.0, GLYPH_H, p.style, bit, color) + 6.0,
                };
                let tr = r.inset_xy(8.0, 0.0);
                self.c.text_fit(rect(tr.x + gap, tr.y, tr.w - gap, tr.h), o, 14.0, color, Align::Left, Weight::Regular);
                if hover && self.s.released && !self.s.popup_new {
                    pick = Some((p.id, i));
                }
            }
            self.c.pop_clip();
            if max > 0.0 {
                let span = inner.h;
                let th = (span * span / (span + max)).max(24.0);
                let ty = inner.y + (span - th) * (p.top / max);
                self.c.round(rect(p.rect.right() - 8.0, ty, 4.0, th), 2.0, BORDER2);
            }
            if (self.s.released || self.s.right_released) && !self.s.popup_new {
                close = true;
            }
            self.s.popup_new = false;
            for (r, o) in rows {
                let n = self.s.targets.len();
                self.target(r, Some(inner), POPUP);
                self.named(n, &o, a11y::Role::Item, None);
            }
        }
        if close {
            self.s.popup = None;
            self.s.popup_pick = pick;
            self.s.needs_redraw = true;
        }
        if let Some((r, text)) = self.tip.take() {
            // Texto longo quebra em linhas; sem espaço embaixo da linha, a dica abre em cima.
            let max = (self.s.view_w - 16.0).min(640.0).max(120.0);
            let one = measure(&text, 13.0, Weight::Regular, None).0 + 20.0;
            let w = one.min(max);
            let h = if one > max { measure(&text, 13.0, Weight::Regular, Some(w - 20.0)).1 + 14.0 } else { 30.0 };
            let below = r.bottom() + 6.0;
            let y = if self.s.view_h > 0.0 && below + h > self.s.view_h - 8.0 { (r.y - h - 6.0).max(8.0) } else { below };
            let b = rect(r.x.min(self.s.view_w - w - 8.0).max(8.0), y, w, h);
            self.c.round(b, 8.0, CARD2);
            self.c.round_line(b, 8.0, BORDER2, 1.0);
            if one > max {
                self.c.text_wrap(rect(b.x + 10.0, b.y + 7.0, b.w - 20.0, b.h - 14.0), &text, 13.0, TEXT, Weight::Regular);
            } else {
                self.c.text(b, &text, 13.0, TEXT, Align::Center, Weight::Regular);
            }
        }
        self.draw_ask();
        if self.s.pad {
            self.pad_bar();
        } else if self.s.keys {
            self.ring();
        }
        self.blocked = false;
        self.s.end_frame();
    }

    /// Anel azul no controle sob o cursor, que é onde está o foco do controle ou do teclado.
    fn ring(&mut self) {
        let (mx, my) = (self.s.mx, self.s.my);
        if let Some(t) = self.s.targets.iter().rev().find(|t| t.shown() && t.r.contains(mx, my)) {
            self.c.round_line(t.r.inset(-3.0), 10.0, ACCENT, 2.0);
        }
    }

    /// Controle em uso: anel no controle sob o cursor e, embaixo, o que cada botão faz.
    fn pad_bar(&mut self) {
        use crate::sys::{pads, remap};
        self.ring();
        let t = |s: &str| crate::i18n::tr(s).into_owned();
        let mut items = vec![(vec![glyph::DPAD_ANY], t("Mover")), (vec![pads::A], t("Escolher"))];
        if self.s.popup.is_some() || self.s.ask.is_some() {
            items.push((vec![pads::B], t("Fechar")));
        } else {
            items.extend([
                (vec![pads::B], t("Voltar")),
                (vec![pads::LB, pads::RB], t("Página")),
                (vec![remap::LT, remap::RT], t("Aba")),
                (vec![pads::LS], t("Mouse")),
                (vec![pads::RS], t("Rolar")),
                (vec![pads::X], t("Clique")),
                (vec![pads::Y], t("Esconder")),
            ]);
        }
        let r = rect(0.0, self.s.view_h, self.s.view_w, PAD_BAR);
        self.c.fill(r, SIDE);
        self.c.line(r.x, r.y, r.right(), r.y, BORDER, 1.0);
        glyph::hints(self.c, r.inset_xy(16.0, 9.0), glyph::Style::current(), &items, 13.0, TEXT2);
    }

    fn draw_ask(&mut self) {
        let Some(a) = &self.s.ask else { return };
        let (vw, vh) = (self.s.view_w, self.s.view_h);
        self.c.fill(rect(0.0, 0.0, vw, vh), rgb(0x000000).alpha(0.6));
        let w = 460.0f32.min(vw - 48.0);
        let body_h = measure(&a.body, 14.0, Weight::Regular, Some(w - 48.0)).1;
        let h = 76.0 + body_h + 76.0 + if a.check.is_some() { 40.0 } else { 0.0 };
        let b = rect((vw - w) / 2.0, (vh - h) / 2.0, w, h);
        self.c.round(b, 14.0, CARD2);
        self.c.round_line(b, 14.0, BORDER2, 1.0);
        self.c.text(rect(b.x + 24.0, b.y + 22.0, b.w - 48.0, 28.0), &a.title, 17.0, TEXT, Align::Left, Weight::Semibold);
        self.c.text_wrap(rect(b.x + 24.0, b.y + 62.0, b.w - 48.0, body_h + 4.0), &a.body, 14.0, TEXT2, Weight::Regular);
        let by = b.bottom() - 60.0;
        let yes = rect(b.right() - 24.0 - 112.0, by, 112.0, 40.0);
        let no = rect(yes.x - 120.0, by, 112.0, 40.0);
        let (mx, my) = (self.s.mx, self.s.my);
        let check_row = a.check.as_ref().map(|_| rect(b.x + 24.0, by - 38.0, b.w - 48.0, 28.0));
        let mut toggle = false;
        if let Some((label, on)) = &a.check {
            let row = rect(b.x + 24.0, by - 38.0, b.w - 48.0, 28.0);
            let bx = rect(row.x, row.y + 5.0, 18.0, 18.0);
            if *on {
                self.c.round(bx, 4.0, ACCENT);
                self.c.icon(bx.x, bx.y, 18.0, &[&[(6.0, 12.5), (10.0, 16.5), (18.0, 7.5)]], ON_ACCENT);
            } else {
                self.c.round_line(bx, 4.0, BORDER2, 1.0);
            }
            self.c.text(rect(row.x + 28.0, row.y, row.w - 28.0, row.h), label, 14.0, TEXT, Align::Left, Weight::Regular);
            toggle = self.s.released && !self.s.ask_new && row.contains(mx, my);
        }
        let bg = if yes.contains(mx, my) { rgb(0xa9d9ff) } else { ACCENT };
        self.c.round(yes, 8.0, bg);
        self.c.text(yes, if a.notice { "OK" } else { "Sim" }, 14.0, ON_ACCENT, Align::Center, Weight::Semibold);
        if !a.notice {
            if no.contains(mx, my) {
                self.c.round(no, 8.0, BORDER);
            }
            self.c.round_line(no, 8.0, BORDER2, 1.0);
            self.c.text(no, "Não", 14.0, TEXT, Align::Center, Weight::Regular);
        }
        if self.s.released && !self.s.ask_new {
            let id = a.id;
            let notice = a.notice;
            let mark = a.check.as_ref().map(|c| (id, c.1));
            if yes.contains(mx, my) {
                self.s.ask = None;
                self.s.ask_mark = mark;
                if !notice {
                    self.s.answer = Some(id);
                }
                self.s.needs_redraw = true;
            } else if !notice && no.contains(mx, my) {
                self.s.ask = None;
                self.s.ask_mark = mark;
                self.s.needs_redraw = true;
            }
        }
        if toggle {
            if let Some((_, on)) = self.s.ask.as_mut().and_then(|a| a.check.as_mut()) {
                *on = !*on;
            }
        }
        self.s.ask_new = false;
        let notice = self.s.ask.as_ref().is_some_and(|a| a.notice);
        let mark = self.s.ask.as_ref().and_then(|a| a.check.clone());
        let named = [
            check_row.map(|r| (r, mark.as_ref().map_or(String::new(), |c| c.0.clone()), a11y::Role::Check, mark.as_ref().map(|c| c.1))),
            (!notice).then_some((no, "Não".to_string(), a11y::Role::Button, None)),
            Some((yes, if notice { "OK" } else { "Sim" }.to_string(), a11y::Role::Button, None)),
        ];
        for (r, name, role, on) in named.into_iter().flatten() {
            let n = self.s.targets.len();
            self.target(r, None, 0);
            self.named(n, &name, role, on);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(x: f32, y: f32, area: u64, clip: Rect) -> Target {
        Target { r: rect(x, y, 100.0, 30.0), clip, area, field: false, rows: false, harea: 0 }
    }

    #[test]
    fn pad_moves_and_scrolls() {
        let (view, list, id) = (rect(0.0, 0.0, 800.0, 600.0), rect(0.0, 100.0, 400.0, 200.0), 7);
        let mut s = UiState::default();
        s.scroll_max.insert(id, 500.0);
        // Botão à direita, três linhas da lista (a última fora da vista) e um botão embaixo.
        s.last = vec![t(500.0, 120.0, 0, view), t(10.0, 110.0, id, list), t(10.0, 150.0, id, list), t(10.0, 320.0, id, list), t(10.0, 400.0, 0, view)];
        (s.mx, s.my) = (20.0, 160.0);
        // Para baixo: a linha seguinte está fora da vista, a lista rola até ela caber.
        assert_eq!(s.pad_move(Some(3)), Some((60.0, 277.0)));
        assert_eq!(s.scroll[&id], 58.0);
        assert_eq!(s.pad_move(Some(2)), Some((550.0, 135.0)));
        assert_eq!(s.pad_move(Some(1)), Some((60.0, 125.0)));
        assert_eq!(s.pad_move(Some(0)), None);
        // Fora de qualquer controle: vai ao mais perto.
        (s.mx, s.my) = (700.0, 500.0);
        assert_eq!(s.pad_move(None), Some((550.0, 135.0)));
    }

    #[test]
    fn tab_scrolls_sideways_to_a_cut_off_control() {
        let (view, id) = (rect(0.0, 0.0, 400.0, 300.0), 9);
        let mut s = UiState::default();
        s.scroll_max.insert(id, 300.0);
        // Dois botões à vista e um terceiro além da borda direita, numa rolagem de lado.
        let col = |x| Target { harea: id, ..t(x, 10.0, 0, view) };
        s.last = vec![col(10.0), col(150.0), col(450.0)];
        (s.mx, s.my) = (200.0, 25.0);
        let to = s.tab_move(false).unwrap();
        // 450..550 passa de 400 por 150, mais a folga de 8: rolou 158 e o cursor ficou dentro da vista.
        assert_eq!(s.scroll[&id], 158.0);
        assert!(view.contains(to.0, to.1));
    }

    #[test]
    fn tab_goes_round_in_draw_order() {
        let view = rect(0.0, 0.0, 800.0, 600.0);
        let mut s = UiState::default();
        // O do meio está fora da vista: Tab pula ele.
        s.last = vec![t(10.0, 10.0, 0, view), t(10.0, 700.0, 0, view), t(10.0, 100.0, 0, view)];
        (s.mx, s.my) = (400.0, 400.0);
        assert_eq!(s.tab_move(false), Some((60.0, 25.0)));
        assert_eq!(s.tab_move(true), Some((60.0, 115.0)));
        (s.mx, s.my) = (60.0, 25.0);
        assert_eq!(s.tab_move(false), Some((60.0, 115.0)));
        assert_eq!(s.tab_move(true), Some((60.0, 115.0)));
        (s.mx, s.my) = (60.0, 115.0);
        assert_eq!(s.tab_move(false), Some((60.0, 25.0)));
    }

    #[test]
    fn tab_scrolls_a_list_to_the_next_row() {
        let (list, id) = (rect(0.0, 100.0, 400.0, 100.0), 7);
        let mut s = UiState::default();
        s.scroll_max.insert(id, 500.0);
        // Duas linhas à vista e a terceira abaixo da vista da lista.
        s.last = vec![t(10.0, 110.0, id, list), t(10.0, 150.0, id, list), t(10.0, 230.0, id, list)];
        (s.mx, s.my) = (20.0, 165.0);
        // Tab: o cursor desce até a linha de fora, e a lista rola até ela caber.
        let to = s.tab_move(false).unwrap();
        assert_eq!(s.scroll[&id], 68.0);
        assert!(list.contains(to.0, to.1));
    }

    #[test]
    fn tab_takes_a_row_list_as_one_stop() {
        let (view, list, id) = (rect(0.0, 0.0, 800.0, 600.0), rect(0.0, 100.0, 400.0, 100.0), 7);
        let row = |y| Target { rows: true, ..t(10.0, y, id, list) };
        let mut s = UiState::default();
        s.scroll_max.insert(id, 5000.0);
        // Botão, duas linhas à vista e uma abaixo da vista da lista, e outro botão.
        s.last = vec![t(10.0, 10.0, 0, view), row(110.0), row(150.0), row(230.0), t(10.0, 400.0, 0, view)];
        (s.mx, s.my) = (60.0, 25.0);
        // Tab entra na primeira linha à vista.
        assert_eq!(s.tab_move(false), Some((60.0, 125.0)));
        // De qualquer linha, Tab sai da lista sem rolar, e Shift+Tab volta a ela.
        (s.mx, s.my) = (60.0, 165.0);
        assert_eq!(s.tab_move(false), Some((60.0, 415.0)));
        assert!(s.scroll.is_empty());
        assert_eq!(s.tab_move(true), Some((60.0, 25.0)));
        (s.mx, s.my) = (60.0, 415.0);
        assert_eq!(s.tab_move(true), Some((60.0, 125.0)));
    }

    #[test]
    fn banner_and_chip_metrics_are_bounded() {
        let h_short = Ui::banner_h(420.0, "Aviso", "Texto curto.");
        let h_long = Ui::banner_h(180.0, "Aviso", "Texto bem mais longo que precisa quebrar em várias linhas dentro de um painel estreito.");
        assert!(h_short >= 40.0);
        assert!(h_long > h_short);
        assert!(Ui::pill_chip_raw_w("Todos (12)") >= 40.0);
    }
}

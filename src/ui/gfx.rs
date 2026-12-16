//! Desenho com Direct2D e DirectWrite. Serve à janela principal, ao widget e aos avisos.

use std::cell::RefCell;
use std::collections::HashMap;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::*;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

pub const fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect { x, y, w, h }
}

impl Rect {
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }
    pub fn inset(&self, d: f32) -> Rect {
        rect(self.x + d, self.y + d, (self.w - 2.0 * d).max(0.0), (self.h - 2.0 * d).max(0.0))
    }
    pub fn inset_xy(&self, dx: f32, dy: f32) -> Rect {
        rect(self.x + dx, self.y + dy, (self.w - 2.0 * dx).max(0.0), (self.h - 2.0 * dy).max(0.0))
    }
    fn d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F { left: self.x, top: self.y, right: self.right(), bottom: self.bottom() }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

pub const fn rgb(v: u32) -> Color {
    Color {
        r: ((v >> 16) & 255) as f32 / 255.0,
        g: ((v >> 8) & 255) as f32 / 255.0,
        b: (v & 255) as f32 / 255.0,
        a: 1.0,
    }
}

impl Color {
    pub const fn alpha(self, a: f32) -> Color {
        Color { a, ..self }
    }

    pub fn lerp(self, to: Color, t: f32) -> Color {
        let t = t.clamp(0.0, 1.0);
        Color {
            r: self.r + (to.r - self.r) * t,
            g: self.g + (to.g - self.g) * t,
            b: self.b + (to.b - self.b) * t,
            a: self.a + (to.a - self.a) * t,
        }
    }
}

pub const BG: Color = rgb(0x0f1217);
pub const SIDE: Color = rgb(0x13171f);
pub const CARD: Color = rgb(0x181c25);
pub const CARD2: Color = rgb(0x202633);
pub const LINE: Color = rgb(0x272e3d);
pub const BORDER: Color = rgb(0x2d3546);
pub const BORDER2: Color = rgb(0x455066);
pub const TEXT: Color = rgb(0xeef1f7);
pub const TEXT2: Color = rgb(0xb9c1cf);
pub const MUTED: Color = rgb(0x8892a6);
pub const ACCENT: Color = rgb(0x72c6ff);
pub const ACCENT_LIGHT: Color = rgb(0x8cd3ff);
pub const ACCENT_DEEP: Color = rgb(0x4ea7ec);
pub const ON_ACCENT: Color = rgb(0x091520);
pub const WARN: Color = rgb(0xffb469);
pub const REC: Color = rgb(0xff6464);
pub const OK: Color = rgb(0x56e39f);
pub const VIOLET: Color = rgb(0xa98bff);
pub const SHEEN: Color = Color { r: 1.0, g: 1.0, b: 1.0, a: 0.08 };
pub const WHITE: Color = rgb(0xffffff);

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Weight {
    Regular,
    Semibold,
}

const TEXT_CACHE_GEN_CAP: usize = 512;

#[derive(Clone, PartialEq, Eq, Hash)]
struct WidthKey {
    text: Box<str>,
    size_tenths: u32,
    weight: Weight,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct LayoutKey {
    text: Box<str>,
    size_tenths: u32,
    weight: Weight,
    align: Align,
    wrap: bool,
    w_q: u32,
    h_q: u32,
}

struct GenCache<K, V> {
    cur: HashMap<K, V>,
    prev: HashMap<K, V>,
}

impl<K: Eq + std::hash::Hash, V: Clone> GenCache<K, V> {
    fn new() -> Self {
        Self { cur: HashMap::new(), prev: HashMap::new() }
    }

    fn get(&mut self, key: &K) -> Option<V> {
        if let Some(v) = self.cur.get(key) {
            return Some(v.clone());
        }
        if let Some((k, v)) = self.prev.remove_entry(key) {
            let out = v.clone();
            if self.cur.len() >= TEXT_CACHE_GEN_CAP {
                self.prev = std::mem::take(&mut self.cur);
            }
            self.cur.insert(k, v);
            return Some(out);
        }
        None
    }

    fn insert(&mut self, key: K, val: V) {
        if self.cur.len() >= TEXT_CACHE_GEN_CAP {
            self.prev = std::mem::take(&mut self.cur);
        }
        self.cur.insert(key, val);
    }
}

struct Shared {
    d2d: ID2D1Factory,
    dw: IDWriteFactory,
    fmts: HashMap<(u32, Weight, bool, Align), IDWriteTextFormat>,
    ellipsis: Option<IDWriteInlineObject>,
    wide_buf: Vec<u16>,
    widths: GenCache<WidthKey, f32>,
    layouts: GenCache<LayoutKey, IDWriteTextLayout>,
}

thread_local! {
    static SHARED: RefCell<Option<Shared>> = const { RefCell::new(None) };
}

fn shared<T>(f: impl FnOnce(&mut Shared) -> T) -> T {
    SHARED.with(|s| {
        let mut s = s.borrow_mut();
        if s.is_none() {
            unsafe {
                let d2d: ID2D1Factory =
                    D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).expect("Direct2D");
                let dw: IDWriteFactory =
                    DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).expect("DirectWrite");
                *s = Some(Shared {
                    d2d,
                    dw,
                    fmts: HashMap::new(),
                    ellipsis: None,
                    wide_buf: Vec::with_capacity(128),
                    widths: GenCache::new(),
                    layouts: GenCache::new(),
                });
            }
        }
        f(s.as_mut().unwrap())
    })
}

/// Matiz (0 a 360), saturação e brilho (0 a 1) em R, G e B de 0 a 255.
pub fn hsv_rgb(h: f32, s: f32, v: f32) -> [u8; 3] {
    let h = h.rem_euclid(360.0);
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = v - c;
    let (r, g, b) = match (h / 60.0) as u32 % 6 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [r, g, b].map(|v| ((v + m) * 255.0).round().clamp(0.0, 255.0) as u8)
}

/// O contrário: R, G e B de 0 a 255 em matiz, saturação e brilho.
pub fn rgb_hsv(c: [u8; 3]) -> [f32; 3] {
    let [r, g, b] = c.map(|v| v as f32 / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d == 0.0 {
        0.0
    } else if max == r {
        60.0 * (((g - b) / d) % 6.0)
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    [h.rem_euclid(360.0), if max == 0.0 { 0.0 } else { d / max }, max]
}

pub fn factory() -> ID2D1Factory {
    shared(|s| s.d2d.clone())
}

#[cfg_attr(not(debug_assertions), allow(dead_code))]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn create_or_get_format(s: &mut Shared, size: f32, weight: Weight, wrap: bool, align: Align) -> IDWriteTextFormat {
    let key = ((size * 10.0).round() as u32, weight, wrap, align);
    if let Some(f) = s.fmts.get(&key) {
        return f.clone();
    }
    unsafe {
        let w = match weight {
            Weight::Regular => DWRITE_FONT_WEIGHT_NORMAL,
            Weight::Semibold => DWRITE_FONT_WEIGHT_SEMI_BOLD,
        };
        let f = s
            .dw
            .CreateTextFormat(
                w!("Segoe UI Variable Text"),
                None,
                w,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                w!("pt-BR"),
            )
            .expect("formato de texto");
        let _ = f.SetTextAlignment(match align {
            Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
            Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
            Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
        });
        let _ = f.SetParagraphAlignment(if wrap {
            DWRITE_PARAGRAPH_ALIGNMENT_NEAR
        } else {
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER
        });
        if wrap {
            let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
        } else {
            let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            if s.ellipsis.is_none() {
                s.ellipsis = s.dw.CreateEllipsisTrimmingSign(&f).ok();
            }
            let trim = DWRITE_TRIMMING {
                granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                delimiter: 0,
                delimiterCount: 0,
            };
            let _ = f.SetTrimming(&trim, s.ellipsis.as_ref());
        }
        s.fmts.insert(key, f.clone());
        f
    }
}

fn format(size: f32, weight: Weight, wrap: bool) -> IDWriteTextFormat {
    shared(|s| create_or_get_format(s, size, weight, wrap, Align::Left))
}

/// Teste (`PRISMA_OVERFLOW`): o arquivo onde vão os textos que não cabem.
#[cfg(debug_assertions)]
fn overflow_path() -> Option<&'static str> {
    static P: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    P.get_or_init(|| std::env::var("PRISMA_OVERFLOW").ok()).as_deref()
}

#[cfg(debug_assertions)]
thread_local! {
    /// Teste: as caixas desenhadas neste quadro (a janela, cartões, botões, campos), já na posição
    /// da tela, o deslocamento em uso (rolagem ou miniatura), os recortes abertos (o recorte e
    /// quantas caixas já havia quando ele abriu: só as de dentro contam para o texto de dentro) e a
    /// escala em uso.
    static BOXES: RefCell<(Vec<Rect>, f32, f32, Vec<(Rect, usize)>, f32)> = const { RefCell::new((Vec::new(), 0.0, 0.0, Vec::new(), 1.0)) };
}

/// Teste: uma janela própria cobre a página, então as caixas de trás deixam de valer para o texto
/// desenhado em cima dela (senão o texto da janela é medido contra uma caixinha do fundo).
#[cfg(debug_assertions)]
pub fn forget_boxes() {
    if overflow_path().is_some() {
        BOXES.with(|b| b.borrow_mut().0.clear());
    }
}

#[cfg(debug_assertions)]
fn note_box(r: Rect) {
    if overflow_path().is_some() {
        BOXES.with(|b| {
            let mut b = b.borrow_mut();
            let (dx, dy, k) = (b.1, b.2, b.4);
            b.0.push(Rect { x: r.x * k + dx, y: r.y * k + dy, w: r.w * k, h: r.h * k });
        });
    }
}

/// Teste: grava o texto que não cabe no espaço onde foi desenhado, e o que passa da borda da caixa
/// em volta (a menor caixa desenhada antes que tem o meio do texto e é pelo menos da altura dele).
/// Mede o que o DirectWrite vai desenhar, sem foto.
#[cfg(debug_assertions)]
fn note_overflow(f: &IDWriteTextFormat, t: &[u16], s: &str, r: Rect, a: Align, wrap: bool) {
    use std::io::Write;
    let Some(path) = overflow_path() else { return };
    if r.w < 4.0 || s.trim().is_empty() {
        return;
    }
    let (left, w, h) = shared(|sh| unsafe {
        let Ok(l) = sh.dw.CreateTextLayout(t, f, if wrap { r.w } else { 100000.0 }, 100000.0) else { return (0.0, 0.0, 0.0) };
        let mut m = DWRITE_TEXT_METRICS::default();
        let _ = l.GetMetrics(&mut m);
        (m.left, m.width, m.height)
    });
    let mut out = vec![];
    let bad = if wrap { h > r.h + 1.0 && r.h > 0.0 } else { w > r.w + 0.5 };
    if bad {
        // Numa linha o que não cabe termina em reticências; quebrado, as linhas passam de baixo.
        let how = if wrap { "needs" } else { "reticências, needs" };
        out.push(format!("{:.0}x{:.0} at {:.0},{:.0} {how} {:.0}x{:.0}: {s}", r.w, r.h, r.x, r.y, w, h));
    }
    let w = if wrap { w } else { w.min(r.w) };
    // Onde o texto fica de fato: no quebrado o próprio layout alinha; numa linha, o alinhamento
    // pedido e o meio na vertical.
    let x = if wrap {
        r.x + left
    } else {
        match a {
            Align::Left => r.x,
            Align::Center => r.x + (r.w - w) / 2.0,
            Align::Right => r.right() - w,
        }
    };
    let y = if wrap { r.y } else { r.y + (r.h - h) / 2.0 };
    BOXES.with(|b| {
        let b = b.borrow();
        let k = b.4;
        let tb = Rect { x: x * k + b.1, y: y * k + b.2, w: w * k, h: h * k };
        let (cx, cy) = (tb.x + tb.w / 2.0, tb.y + tb.h / 2.0);
        // Rolado para fora do recorte: não aparece.
        let from = match b.3.last() {
            Some((clip, _)) if !clip.contains(cx, cy) => return,
            Some((_, n)) => *n,
            None => 0,
        };
        let inner = b.0[from..].iter().filter(|c| c.h + 1.0 >= tb.h && c.contains(cx, cy)).min_by(|p, q| (p.w * p.h).total_cmp(&(q.w * q.h)));
        if let Some(c) = inner {
            let over = [c.x - tb.x, tb.right() - c.right(), c.y - tb.y, tb.bottom() - c.bottom()];
            let worst = over.iter().copied().fold(0.0f32, f32::max);
            if worst > 1.0 {
                let side = ["esquerda", "direita", "cima", "baixo"][over.iter().position(|&v| v == worst).unwrap_or(0)];
                out.push(format!("borda {side} {worst:.0}px: caixa {:.0}x{:.0} at {:.0},{:.0}, texto {:.0}x{:.0} at {:.0},{:.0}: {s}", c.w, c.h, c.x, c.y, w, h, tb.x, tb.y));
            }
        }
    });
    if !out.is_empty() {
        if let Ok(mut o) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            for l in out {
                let _ = writeln!(o, "{l}");
            }
        }
    }
}

/// Largura de uma linha já traduzida (com cache em 2 gerações para botões e `text_fit_raw`).
pub fn measure_raw(text: &str, size: f32, weight: Weight) -> f32 {
    if text.is_empty() {
        return 0.0;
    }
    let size_tenths = (size * 10.0).round() as u32;
    shared(|s| {
        let key = WidthKey { text: text.into(), size_tenths, weight };
        if let Some(w) = s.widths.get(&key) {
            return w;
        }
        let f = create_or_get_format(s, size, weight, false, Align::Left);
        s.wide_buf.clear();
        s.wide_buf.extend(text.encode_utf16());
        let w = unsafe {
            match s.dw.CreateTextLayout(&s.wide_buf, &f, 100000.0, 100000.0) {
                Ok(layout) => {
                    let mut m = DWRITE_TEXT_METRICS::default();
                    let _ = layout.GetMetrics(&mut m);
                    m.width
                }
                Err(_) => 0.0,
            }
        };
        s.widths.insert(key, w);
        w
    })
}

/// Mede o texto em DIPs (sem traduzir). `max_w` limita a largura quando há quebra de linha.
pub fn measure_raw_box(text: &str, size: f32, weight: Weight, max_w: Option<f32>) -> (f32, f32) {
    let wrap = max_w.is_some();
    let mw = max_w.unwrap_or(100000.0).max(0.0);
    let key = LayoutKey {
        text: text.into(),
        size_tenths: (size * 10.0).round() as u32,
        weight,
        align: Align::Left,
        wrap,
        w_q: if wrap { (mw * 4.0).round() as u32 } else { 0 },
        h_q: 0,
    };
    shared(|s| unsafe {
        let layout = if let Some(l) = s.layouts.get(&key) {
            l
        } else {
            let f = create_or_get_format(s, size, weight, wrap, Align::Left);
            s.wide_buf.clear();
            s.wide_buf.extend(text.encode_utf16());
            let l = s
                .dw
                .CreateTextLayout(&s.wide_buf, &f, mw, 100000.0)
                .expect("layout de texto");
            s.layouts.insert(key, l.clone());
            l
        };
        let mut m = DWRITE_TEXT_METRICS::default();
        let _ = layout.GetMetrics(&mut m);
        (m.widthIncludingTrailingWhitespace, m.height)
    })
}

/// Mede o texto em DIPs. `max_w` limita a largura quando há quebra de linha.
pub fn measure(text: &str, size: f32, weight: Weight, max_w: Option<f32>) -> (f32, f32) {
    measure_raw_box(&crate::i18n::tr(text), size, weight, max_w)
}

/// Texto longo do guia: já vem no idioma certo e `**` marca negrito.
/// Fica guardado pronto, para a rolagem não refazer tudo a cada quadro.
pub fn rich_layout(text: &str, size: f32, max_w: f32) -> Option<IDWriteTextLayout> {
    let (mut plain, mut bold) = (Vec::new(), Vec::new());
    for (i, part) in text.split("**").enumerate() {
        let start = plain.len() as u32;
        plain.extend(part.encode_utf16());
        if i % 2 == 1 {
            bold.push(DWRITE_TEXT_RANGE { startPosition: start, length: plain.len() as u32 - start });
        }
    }
    let f = format(size, Weight::Regular, true);
    shared(|s| unsafe {
        let l = s.dw.CreateTextLayout(&plain, &f, max_w, 100000.0).ok()?;
        let _ = l.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
        let _ = l.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
        for r in bold {
            let _ = l.SetFontWeight(DWRITE_FONT_WEIGHT_SEMI_BOLD, r);
        }
        Some(l)
    })
}

pub fn layout_height(l: &IDWriteTextLayout) -> f32 {
    let mut m = DWRITE_TEXT_METRICS::default();
    let _ = unsafe { l.GetMetrics(&mut m) };
    m.height
}

pub struct Canvas {
    pub rt: ID2D1RenderTarget,
    brush: ID2D1SolidColorBrush,
    factory: ID2D1Factory,
    /// Tudo desce `top` (a barra de título da janela principal fica acima do zero).
    top: std::cell::Cell<f32>,
}

fn cc(c: Color) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r: c.r, g: c.g, b: c.b, a: c.a }
}

impl Canvas {
    pub fn new(rt: ID2D1RenderTarget) -> Self {
        unsafe {
            let brush = rt.CreateSolidColorBrush(&cc(WHITE), None).expect("pincel");
            rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let factory = rt.GetFactory().expect("fábrica");
            Self { factory, rt, brush, top: Default::default() }
        }
    }

    fn b(&self, c: Color) -> &ID2D1SolidColorBrush {
        unsafe { self.brush.SetColor(&cc(c)) };
        &self.brush
    }

    pub fn clear(&self, c: Color) {
        // Quadro novo: a janela é a primeira caixa.
        #[cfg(debug_assertions)]
        BOXES.with(|b| {
            let s = unsafe { self.rt.GetSize() };
            *b.borrow_mut() = (vec![Rect { x: 0.0, y: 0.0, w: s.width, h: s.height }], 0.0, 0.0, vec![], 1.0);
        });
        unsafe { self.rt.Clear(Some(&cc(c))) }
    }

    fn linear_brush(&self, p0: (f32, f32), p1: (f32, f32), stops: &[(f32, Color)]) -> Option<ID2D1LinearGradientBrush> {
        let gs: Vec<D2D1_GRADIENT_STOP> = stops
            .iter()
            .map(|(pos, c)| D2D1_GRADIENT_STOP { position: *pos, color: cc(*c) })
            .collect();
        let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
            startPoint: windows_numerics::Vector2 { X: p0.0, Y: p0.1 },
            endPoint: windows_numerics::Vector2 { X: p1.0, Y: p1.1 },
        };
        unsafe {
            let coll = self.rt.CreateGradientStopCollection(&gs, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP).ok()?;
            self.rt.CreateLinearGradientBrush(&props, None, &coll).ok()
        }
    }

    pub fn fill(&self, r: Rect, c: Color) {
        unsafe { self.rt.FillRectangle(&r.d2d(), self.b(c)) }
    }

    /// Retângulo com gradiente horizontal.
    pub fn grad_h(&self, r: Rect, stops: &[(f32, Color)]) {
        if let Some(b) = self.linear_brush((r.x, r.y), (r.right(), r.y), stops) {
            unsafe { self.rt.FillRectangle(&r.d2d(), &b) }
        } else if let Some((_, c)) = stops.first() {
            self.fill(r, *c);
        }
    }

    pub fn round(&self, r: Rect, radius: f32, c: Color) {
        #[cfg(debug_assertions)]
        note_box(r);
        let rr = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
        unsafe { self.rt.FillRoundedRectangle(&rr, self.b(c)) }
    }

    /// Retângulo arredondado com gradiente horizontal.
    pub fn round_grad_h(&self, r: Rect, radius: f32, stops: &[(f32, Color)]) {
        #[cfg(debug_assertions)]
        note_box(r);
        let rr = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
        if let Some(b) = self.linear_brush((r.x, r.y), (r.right(), r.y), stops) {
            unsafe { self.rt.FillRoundedRectangle(&rr, &b) }
        } else if let Some((_, c)) = stops.first() {
            unsafe { self.rt.FillRoundedRectangle(&rr, self.b(*c)) }
        }
    }

    /// Retângulo arredondado com gradiente vertical.
    pub fn round_grad_v(&self, r: Rect, radius: f32, top: Color, bottom: Color) {
        #[cfg(debug_assertions)]
        note_box(r);
        let rr = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
        if let Some(b) = self.linear_brush((r.x, r.y), (r.x, r.bottom()), &[(0.0, top), (1.0, bottom)]) {
            unsafe { self.rt.FillRoundedRectangle(&rr, &b) }
        } else {
            unsafe { self.rt.FillRoundedRectangle(&rr, self.b(top)) }
        }
    }

    /// Polígono fechado preenchido (grade em coordenadas absolutas).
    pub fn poly_fill(&self, pts: &[(f32, f32)], c: Color) {
        if pts.len() < 3 {
            return;
        }
        unsafe {
            let Ok(path) = self.factory.CreatePathGeometry() else { return };
            let Ok(sink) = path.Open() else { return };
            sink.BeginFigure(windows_numerics::Vector2 { X: pts[0].0, Y: pts[0].1 }, D2D1_FIGURE_BEGIN_FILLED);
            for p in &pts[1..] {
                sink.AddLine(windows_numerics::Vector2 { X: p.0, Y: p.1 });
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            let _ = sink.Close();
            self.rt.FillGeometry(&path, self.b(c), None);
        }
    }

    /// Ícone oficial do Prisma 2.5.9 (`res/logo-icon.svg`): prisma azul em 3 facetas (grade 64×64).
    pub fn prism_logo(&self, x: f32, y: f32, size: f32) {
        let k = size / 64.0;
        let pt = |px: f32, py: f32| (x + px * k, y + py * k);
        self.poly_fill(&[pt(32.0, 6.0), pt(32.0, 40.0), pt(6.0, 56.0)], rgb(0xa9d9ff));
        self.poly_fill(&[pt(32.0, 6.0), pt(58.0, 56.0), pt(32.0, 40.0)], rgb(0x7cc4ff));
        self.poly_fill(&[pt(6.0, 56.0), pt(32.0, 40.0), pt(58.0, 56.0)], rgb(0x3f86c4));
    }

    pub fn round_line(&self, r: Rect, radius: f32, c: Color, w: f32) {
        #[cfg(debug_assertions)]
        note_box(r);
        let r = r.inset(w / 2.0);
        let rr = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
        unsafe { self.rt.DrawRoundedRectangle(&rr, self.b(c), w, None) }
    }

    pub fn line(&self, x0: f32, y0: f32, x1: f32, y1: f32, c: Color, w: f32) {
        unsafe {
            self.rt.DrawLine(
                windows_numerics::Vector2 { X: x0, Y: y0 },
                windows_numerics::Vector2 { X: x1, Y: y1 },
                self.b(c),
                w,
                None,
            )
        }
    }

    pub fn circle(&self, cx: f32, cy: f32, r: f32, c: Color) {
        let e = D2D1_ELLIPSE {
            point: windows_numerics::Vector2 { X: cx, Y: cy },
            radiusX: r,
            radiusY: r,
        };
        unsafe { self.rt.FillEllipse(&e, self.b(c)) }
    }

    pub fn circle_line(&self, cx: f32, cy: f32, r: f32, c: Color, w: f32) {
        let e = D2D1_ELLIPSE {
            point: windows_numerics::Vector2 { X: cx, Y: cy },
            radiusX: r,
            radiusY: r,
        };
        unsafe { self.rt.DrawEllipse(&e, self.b(c), w, None) }
    }

    pub fn ellipse_line(&self, e: &D2D1_ELLIPSE, c: Color, w: f32) {
        unsafe { self.rt.DrawEllipse(e, self.b(c), w, None) }
    }

    /// Arco de anel, começando no topo, em sentido horário.
    pub fn arc(&self, cx: f32, cy: f32, r: f32, frac: f32, c: Color, w: f32) {
        let frac = frac.clamp(0.0, 0.9999);
        if frac <= 0.0 {
            return;
        }
        let a = frac * std::f32::consts::TAU;
        let (sx, sy) = (cx, cy - r);
        let (ex, ey) = (cx + r * a.sin(), cy - r * a.cos());
        unsafe {
            let Ok(path) = self.factory.CreatePathGeometry() else { return };
            let Ok(sink) = path.Open() else { return };
            sink.BeginFigure(windows_numerics::Vector2 { X: sx, Y: sy }, D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddArc(&D2D1_ARC_SEGMENT {
                point: windows_numerics::Vector2 { X: ex, Y: ey },
                size: D2D_SIZE_F { width: r, height: r },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                arcSize: if a > std::f32::consts::PI {
                    D2D1_ARC_SIZE_LARGE
                } else {
                    D2D1_ARC_SIZE_SMALL
                },
            });
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            let _ = sink.Close();
            self.rt.DrawGeometry(&path, self.b(c), w, None);
        }
    }

    /// Arco de `a0` a `a1` graus (0 em cima, sentido horário), menor que meia volta.
    pub fn arc_span(&self, cx: f32, cy: f32, r: f32, a0: f32, a1: f32, c: Color, w: f32) {
        let p = |a: f32| windows_numerics::Vector2 { X: cx + r * a.to_radians().sin(), Y: cy - r * a.to_radians().cos() };
        unsafe {
            let Ok(path) = self.factory.CreatePathGeometry() else { return };
            let Ok(sink) = path.Open() else { return };
            sink.BeginFigure(p(a0), D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddArc(&D2D1_ARC_SEGMENT { point: p(a1), size: D2D_SIZE_F { width: r, height: r }, rotationAngle: 0.0, sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE, arcSize: D2D1_ARC_SIZE_SMALL });
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            let _ = sink.Close();
            self.rt.DrawGeometry(&path, self.b(c), w, None);
        }
    }

    /// Gomo de anel entre os raios `r0` e `r1`, de `a0` a `a1` graus (0 em cima, sentido
    /// horário): pinta cada cor de `fills` por cima da anterior e depois o contorno.
    pub fn sector(&self, cx: f32, cy: f32, r0: f32, r1: f32, a0: f32, a1: f32, fills: &[Color], line: Option<(Color, f32)>) {
        let p = |r: f32, a: f32| windows_numerics::Vector2 { X: cx + r * a.to_radians().sin(), Y: cy - r * a.to_radians().cos() };
        let arc = |r: f32, a: f32, dir| D2D1_ARC_SEGMENT { point: p(r, a), size: D2D_SIZE_F { width: r, height: r }, rotationAngle: 0.0, sweepDirection: dir, arcSize: D2D1_ARC_SIZE_SMALL };
        unsafe {
            let Ok(path) = self.factory.CreatePathGeometry() else { return };
            let Ok(sink) = path.Open() else { return };
            sink.BeginFigure(p(r1, a0), D2D1_FIGURE_BEGIN_FILLED);
            sink.AddArc(&arc(r1, a1, D2D1_SWEEP_DIRECTION_CLOCKWISE));
            sink.AddLine(p(r0, a1));
            sink.AddArc(&arc(r0, a0, D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE));
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            let _ = sink.Close();
            for &f in fills {
                self.rt.FillGeometry(&path, self.b(f), None);
            }
            if let Some((c, w)) = line {
                self.rt.DrawGeometry(&path, self.b(c), w, None);
            }
        }
    }

    /// Linha de um gráfico com área suave em gradiente. Valores de 0 a 100, do mais antigo ao mais novo.
    pub fn sparkline(&self, r: Rect, vals: &[f32], c: Color, w: f32) {
        if vals.len() < 2 {
            return;
        }
        let dx = r.w / (vals.len() - 1) as f32;
        let pad_top = 2.0f32.min(r.h * 0.12);
        let span = (r.h - pad_top - 1.0).max(1.0);
        let y = |v: f32| r.bottom() - 1.0 - v.clamp(0.0, 100.0) / 100.0 * span;
        unsafe {
            // Área preenchida sob a curva em gradiente vertical suave.
            if let Ok(area) = self.factory.CreatePathGeometry() {
                if let Ok(sink) = area.Open() {
                    sink.BeginFigure(windows_numerics::Vector2 { X: r.x, Y: r.bottom() }, D2D1_FIGURE_BEGIN_FILLED);
                    for (i, v) in vals.iter().enumerate() {
                        sink.AddLine(windows_numerics::Vector2 { X: r.x + i as f32 * dx, Y: y(*v) });
                    }
                    sink.AddLine(windows_numerics::Vector2 { X: r.right(), Y: r.bottom() });
                    sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                    let _ = sink.Close();
                    if let Some(grad) = self.linear_brush((r.x, r.y), (r.x, r.bottom()), &[(0.0, c.alpha(0.28)), (1.0, c.alpha(0.0))]) {
                        self.rt.FillGeometry(&area, &grad, None);
                    }
                }
            }
            let Ok(path) = self.factory.CreatePathGeometry() else { return };
            let Ok(sink) = path.Open() else { return };
            sink.BeginFigure(
                windows_numerics::Vector2 { X: r.x, Y: y(vals[0]) },
                D2D1_FIGURE_BEGIN_HOLLOW,
            );
            for (i, v) in vals.iter().enumerate().skip(1) {
                sink.AddLine(windows_numerics::Vector2 { X: r.x + i as f32 * dx, Y: y(*v) });
            }
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            let _ = sink.Close();
            self.rt.DrawGeometry(&path, self.b(c), w.max(1.7), None);
        }
        if let Some(&last) = vals.last() {
            let ly = y(last);
            self.circle(r.right() - 1.5, ly, 2.5, c);
        }
    }

    /// Traço de ícone em grade de 24 unidades. `d` lista polilinhas de pontos.
    pub fn icon(&self, x: f32, y: f32, size: f32, lines: &[&[(f32, f32)]], c: Color) {
        let k = size / 24.0;
        for pts in lines {
            for p in pts.windows(2) {
                self.line(
                    x + p[0].0 * k,
                    y + p[0].1 * k,
                    x + p[1].0 * k,
                    y + p[1].1 * k,
                    c,
                    1.5,
                );
            }
        }
    }

    pub fn text(&self, r: Rect, s: &str, size: f32, c: Color, align: Align, weight: Weight) {
        self.text_ex(r, &crate::i18n::tr(s), size, c, align, weight, false)
    }

    /// Texto que não passa pela tradução: nomes de arquivos e pastas.
    pub fn text_raw(&self, r: Rect, s: &str, size: f32, c: Color, align: Align, weight: Weight) {
        self.text_ex(r, s, size, c, align, weight, false)
    }

    /// Uma linha que diminui a letra, até 11 px, quando o texto não cabe; serve aos botões e
    /// seletores, cujo texto em outros idiomas pode passar da largura.
    pub fn text_fit(&self, r: Rect, s: &str, size: f32, c: Color, align: Align, weight: Weight) {
        self.text_fit_raw(r, &crate::i18n::tr(s), size, c, align, weight)
    }

    pub fn text_fit_raw(&self, r: Rect, t: &str, size: f32, c: Color, align: Align, weight: Weight) {
        let mut sz = size;
        while sz > 11.0 && measure_raw(t, sz, weight) > r.w {
            sz -= 1.0;
        }
        self.text_ex(r, t, sz, c, align, weight, false)
    }

    /// Como `text_wrap`, com as linhas centradas.
    pub fn text_wrap_center(&self, r: Rect, s: &str, size: f32, c: Color, weight: Weight) {
        self.text_ex(r, &crate::i18n::tr(s), size, c, Align::Center, weight, true)
    }

    pub fn text_wrap(&self, r: Rect, s: &str, size: f32, c: Color, weight: Weight) {
        self.text_wrap_raw(r, &crate::i18n::tr(s), size, c, weight)
    }

    pub fn text_wrap_raw(&self, r: Rect, s: &str, size: f32, c: Color, weight: Weight) {
        self.text_ex(r, s, size, c, Align::Left, weight, true)
    }

    fn text_ex(&self, r: Rect, s: &str, size: f32, c: Color, a: Align, wt: Weight, wrap: bool) {
        if s.is_empty() || r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        #[cfg(debug_assertions)]
        if overflow_path().is_some() {
            let f = shared(|sh| create_or_get_format(sh, size, wt, wrap, a));
            let t = wide(s);
            note_overflow(&f, &t, s, r, a, wrap);
        }
        let key = LayoutKey {
            text: s.into(),
            size_tenths: (size * 10.0).round() as u32,
            weight: wt,
            align: a,
            wrap,
            w_q: (r.w * 4.0).round() as u32,
            h_q: (r.h * 4.0).round() as u32,
        };
        let layout = shared(|sh| {
            if let Some(l) = sh.layouts.get(&key) {
                return Some(l);
            }
            let f = create_or_get_format(sh, size, wt, wrap, a);
            sh.wide_buf.clear();
            sh.wide_buf.extend(s.encode_utf16());
            let l = unsafe { sh.dw.CreateTextLayout(&sh.wide_buf, &f, r.w, r.h).ok()? };
            sh.layouts.insert(key, l.clone());
            Some(l)
        });
        if let Some(l) = layout {
            unsafe {
                self.rt.DrawTextLayout(
                    windows_numerics::Vector2 { X: r.x, Y: r.y },
                    &l,
                    self.b(c),
                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                );
            }
        }
    }

    pub fn draw_layout(&self, l: &IDWriteTextLayout, x: f32, y: f32, c: Color) {
        unsafe {
            self.rt.DrawTextLayout(windows_numerics::Vector2 { X: x, Y: y }, l, self.b(c), D2D1_DRAW_TEXT_OPTIONS_NONE);
        }
    }

    /// Bitmap BGRA pré-multiplicado, usado nos ícones de programas.
    pub fn bitmap(&self, w: u32, h: u32, px: &[u8]) -> Option<ID2D1Bitmap> {
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        let size = D2D_SIZE_U { width: w, height: h };
        unsafe { self.rt.CreateBitmap(size, Some(px.as_ptr() as *const _), w * 4, &props).ok() }
    }

    pub fn draw_bitmap(&self, b: &ID2D1Bitmap, r: Rect) {
        unsafe {
            self.rt.DrawBitmap(b, Some(&r.d2d()), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
        }
    }

    pub fn push_clip(&self, r: Rect) {
        #[cfg(debug_assertions)]
        BOXES.with(|b| {
            let mut b = b.borrow_mut();
            let (n, dx, dy, k) = (b.0.len(), b.1, b.2, b.4);
            b.3.push((Rect { x: r.x * k + dx, y: r.y * k + dy, w: r.w * k, h: r.h * k }, n));
        });
        unsafe { self.rt.PushAxisAlignedClip(&r.d2d(), D2D1_ANTIALIAS_MODE_ALIASED) }
    }

    pub fn pop_clip(&self) {
        #[cfg(debug_assertions)]
        BOXES.with(|b| _ = b.borrow_mut().3.pop());
        unsafe { self.rt.PopAxisAlignedClip() }
    }

    pub fn set_top(&self, y: f32) {
        self.top.set(y);
    }

    pub fn translate(&self, dx: f32, dy: f32) {
        let dy = dy + self.top.get();
        #[cfg(debug_assertions)]
        BOXES.with(|b| {
            let mut b = b.borrow_mut();
            (b.1, b.2, b.4) = (dx, dy, 1.0);
        });
        let m = windows_numerics::Matrix3x2::translation(dx, dy);
        unsafe { self.rt.SetTransform(&m) }
    }

    /// Desenha na escala `k` a partir de `x`,`y` (miniaturas); `translate(0.0, 0.0)` volta ao normal.
    pub fn scale_at(&self, k: f32, x: f32, y: f32) {
        let y = y + self.top.get();
        #[cfg(debug_assertions)]
        BOXES.with(|b| {
            let mut b = b.borrow_mut();
            (b.1, b.2, b.4) = (x, y, k);
        });
        let m = windows_numerics::Matrix3x2::scale(k, k) * windows_numerics::Matrix3x2::translation(x, y);
        unsafe { self.rt.SetTransform(&m) }
    }
}

/// Superfície de janela em CPU (`D2D1_RENDER_TARGET_TYPE_SOFTWARE` + `CreateDIBSection` + `BitBlt`).
/// Mantém 0,0 MB de VRAM dedicada e devolve o buffer de pixels na hora ao redimensionar ou minimizar.
pub struct WindowSurface {
    rt: Option<ID2D1DCRenderTarget>,
    mem: HDC,
    dib: HBITMAP,
    old: HGDIOBJ,
    w: i32,
    h: i32,
}

impl WindowSurface {
    pub fn new(w: u32, h: u32, dpi: f32) -> Result<(Self, ID2D1RenderTarget)> {
        unsafe {
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_IGNORE,
                },
                dpiX: dpi,
                dpiY: dpi,
                ..Default::default()
            };
            let rt = factory().CreateDCRenderTarget(&props)?;
            let base: ID2D1RenderTarget = rt.cast()?;
            let mem = CreateCompatibleDC(None);
            if mem.is_invalid() {
                return Err(Error::from_thread());
            }
            let mut s = Self {
                rt: Some(rt),
                mem,
                dib: HBITMAP::default(),
                old: HGDIOBJ::default(),
                w: 0,
                h: 0,
            };
            if w > 0 && h > 0 {
                s.resize(w, h)?;
            }
            Ok((s, base))
        }
    }

    pub fn ready(&self) -> bool {
        self.rt.is_some() && !self.dib.is_invalid() && self.w > 0 && self.h > 0
    }

    /// Solta o DIB da janela (ex.: ao minimizar), devolvendo os MB de pixels imediatamente.
    pub fn release_buffer(&mut self) {
        unsafe {
            if !self.dib.is_invalid() {
                SelectObject(self.mem, self.old);
                let _ = DeleteObject(self.dib.into());
                self.dib = HBITMAP::default();
                self.old = HGDIOBJ::default();
            }
        }
        self.w = 0;
        self.h = 0;
    }

    pub fn resize(&mut self, w: u32, h: u32) -> Result<()> {
        if w == 0 || h == 0 {
            self.release_buffer();
            return Ok(());
        }
        let (iw, ih) = (w.min(16384) as i32, h.min(16384) as i32);
        if self.w == iw && self.h == ih && !self.dib.is_invalid() {
            return Ok(());
        }
        self.release_buffer();
        unsafe {
            let bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: iw,
                    biHeight: -ih,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let dib = CreateDIBSection(None, &bi, DIB_RGB_COLORS, &mut bits, None, 0)?;
            self.old = SelectObject(self.mem, dib.into());
            self.dib = dib;
            self.w = iw;
            self.h = ih;
            if let Some(rt) = &self.rt {
                let bounds = RECT { left: 0, top: 0, right: iw, bottom: ih };
                rt.BindDC(self.mem, &bounds)?;
            }
        }
        Ok(())
    }

    pub fn set_dpi(&self, dpi: f32) {
        if let Some(rt) = &self.rt {
            unsafe { rt.SetDpi(dpi, dpi) };
        }
    }

    pub fn begin(&self) {
        if let Some(rt) = &self.rt {
            unsafe { rt.BeginDraw() };
        }
    }

    pub fn end(&self) -> Result<()> {
        match &self.rt {
            Some(rt) => unsafe { rt.EndDraw(None, None) },
            None => Ok(()),
        }
    }

    pub fn present(&self, dst: HDC, rc: RECT) {
        if !self.ready() || dst.is_invalid() {
            return;
        }
        let x0 = rc.left.clamp(0, self.w);
        let y0 = rc.top.clamp(0, self.h);
        let x1 = rc.right.clamp(x0, self.w);
        let y1 = rc.bottom.clamp(y0, self.h);
        let (bw, bh) = (x1 - x0, y1 - y0);
        if bw > 0 && bh > 0 {
            unsafe {
                let _ = BitBlt(dst, x0, y0, bw, bh, Some(self.mem), x0, y0, SRCCOPY);
            }
        }
    }
}

impl Drop for WindowSurface {
    fn drop(&mut self) {
        // Solta o alvo Direct2D antes do DC/DIB para não deixar ponteiro pendente no BindDC.
        self.rt = None;
        self.release_buffer();
        if !self.mem.is_invalid() {
            unsafe {
                let _ = DeleteDC(self.mem);
            }
        }
    }
}

#[cfg(test)]
mod surface_tests {
    use super::*;

    #[test]
    fn window_surface_resizes_releases_and_preserves_bitmaps() {
        let (mut surf, base) = WindowSurface::new(320, 200, 96.0).expect("surface");
        assert!(surf.ready());
        let c = Canvas::new(base);
        let px = [255u8, 128, 64, 255].repeat(4 * 4);
        let bmp = c.bitmap(4, 4, &px).expect("bitmap");

        surf.begin();
        c.clear(BG);
        c.draw_bitmap(&bmp, rect(10.0, 10.0, 16.0, 16.0));
        surf.end().expect("draw 1");

        surf.resize(1280, 720).expect("resize up");
        assert!(surf.ready());
        surf.begin();
        c.clear(BG);
        c.draw_bitmap(&bmp, rect(20.0, 20.0, 16.0, 16.0));
        surf.end().expect("draw after resize");

        surf.release_buffer();
        assert!(!surf.ready());

        surf.resize(640, 480).expect("rebind after release");
        assert!(surf.ready());
        surf.begin();
        c.clear(BG);
        c.draw_bitmap(&bmp, rect(4.0, 4.0, 16.0, 16.0));
        surf.end().expect("draw after rebind");
    }
}

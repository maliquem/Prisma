//! Cursor local: quem assiste mostra o cursor do host com o cursor do Windows dele, que anda na hora,
//! em vez de esperar o cursor pintado no vídeo fazer a ida e volta (opção [`LOCAL_CURSOR`]).
//!
//! O host tira o cursor do vídeo e manda só o formato e se ele está à vista ([`Msg::Cursor`]); a
//! posição é a do mouse de quem assiste, que o host já segue. Com o cursor escondido no host (jogo
//! que trava o mouse), quem assiste esconde o dele também, como sem a opção.
//!
//! O cursor fica do tamanho que teria dentro do vídeo: o host reduz o formato junto com o vídeo
//! (tela para vídeo) e quem assiste o escala junto com a janela (vídeo para janela).
//!
//! Com um cursor padrão do Windows ([`STANDARD`]) vai também o id dele, e quem assiste usa o dele:
//! a rodinha gira e segue o tema daqui. O formato vai junto para quem não conhece o id.

use std::borrow::Cow;
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use super::screen::{cursor_image, CursorImage};
use super::*;

/// O formato do cursor e o ponto que clica, dentro da imagem.
#[derive(Debug, PartialEq, Clone)]
pub(super) struct Shape {
    pub img: CursorImage,
    pub hot: (u16, u16),
}

const PART: usize = 1000;
const MAX_PARTS: usize = 255;
/// Cabeçalho (largura, altura, ponto, inversão) e, no máximo, 256x256 em BGRA mais a inversão.
const MAX_RAW: usize = 9 + 256 * 256 * 5;
/// Quem perdeu um pedaço, ou acabou de entrar, recebe o estado de novo a cada segundo.
const REPEAT: Duration = Duration::from_secs(1);

/// Os cursores do Windows que quem assiste troca pelos dele. Na rede vai a posição mais 1 (0:
/// formato próprio): só acrescentar no fim.
/// shortcut: um programa que troca um deles no Windows inteiro (`SetSystemCursor`, como um
/// conta-gotas) aparece lá com o cursor normal; comparar a imagem com a do tema se incomodar.
const STANDARD: [PCWSTR; 11] = [IDC_ARROW, IDC_WAIT, IDC_APPSTARTING, IDC_IBEAM, IDC_HAND, IDC_SIZEALL, IDC_SIZENWSE, IDC_SIZENESW, IDC_SIZEWE, IDC_SIZENS, IDC_NO];

/// O cursor do Windows deste PC com este id.
pub(super) fn standard_cursor(std: u8) -> Option<HCURSOR> {
    let name = *STANDARD.get((std as usize).checked_sub(1)?)?;
    unsafe { LoadCursorW(None, name) }.ok()
}

/// O id do cursor padrão que `c` é (0: nenhum). O handle deles é o mesmo em todo processo.
fn standard_id(c: HCURSOR) -> u8 {
    (1..=STANDARD.len() as u8).find(|&i| standard_cursor(i) == Some(c)).unwrap_or(0)
}

/// Números de formato únicos no processo: uma sessão nova do vídeo nunca repete um número antigo.
static NEXT_SHAPE: AtomicU16 = AtomicU16::new(1);

/// O formato `f` vezes o tamanho, com o maior lado entre 8 e 256 px (um formato já menor que 8
/// não cresce por causa do limite).
fn scaled(s: &Shape, f: f64) -> Cow<'_, Shape> {
    let side = s.img.w.max(s.img.h) as f64;
    let f = f.clamp(side.min(8.0) / side, 256.0 / side);
    let to = |v: u32| ((v as f64 * f).round() as u32).max(1);
    let (w, h) = (to(s.img.w), to(s.img.h));
    if (w, h) == (s.img.w, s.img.h) {
        Cow::Borrowed(s)
    } else {
        Cow::Owned(resize(s, w, h))
    }
}

/// Reamostra para `w`x`h`. A cor vai pela média da área ao encolher e bilinear ao aumentar, com o
/// alfa pré-multiplicado (o pixel transparente não suja a borda). Com inversão não há mistura: vale um pixel vizinho e, ao
/// encolher, o que aparece ganha do transparente, para o traço fino do cursor de texto não sumir.
fn resize(s: &Shape, w: u32, h: u32) -> Shape {
    let (sw, sh, dw, dh) = (s.img.w as usize, s.img.h as usize, w as usize, h as usize);
    let src = &s.img.color;
    let mut color = vec![0u8; dw * dh * 4];
    let mut invert = s.img.invert.as_ref().map(|_| vec![0u8; dw * dh * 4]);
    let (fx, fy) = (sw as f64 / dw as f64, sh as f64 / dh as f64);
    for y in 0..dh {
        for x in 0..dw {
            let o = (y * dw + x) * 4;
            if let (Some(inv), Some(out)) = (&s.img.invert, &mut invert) {
                let span = |d: usize, from: usize, to: usize| d * from / to..((d + 1) * from / to).max(d * from / to + 1);
                let seen = |i: &usize| if inv[i * 4] != 0 { 2 } else { (src[i * 4 + 3] >= 128) as u8 };
                let i = span(y, sh, dh).flat_map(|sy| span(x, sw, dw).map(move |sx| sy * sw + sx)).max_by_key(seen).unwrap_or(0) * 4;
                color[o..o + 4].copy_from_slice(&src[i..i + 4]);
                out[o..o + 4].copy_from_slice(&inv[i..i + 4]);
                continue;
            }
            // O trecho da origem que vale neste pixel: a área dele ao encolher; ao aumentar, 1 px em
            // volta do centro, o que dá o bilinear. O que passa da borda não conta.
            let span = |d: usize, f: f64, from: usize| {
                let (mid, half) = ((d as f64 + 0.5) * f, f.max(1.0) / 2.0);
                ((mid - half).max(0.0), (mid + half).min(from as f64))
            };
            let ((x0, x1), (y0, y1)) = (span(x, fx, sw), span(y, fy, sh));
            // Soma de B, G e R vezes o alfa, e do alfa, cada um pela área coberta.
            let mut sum = [0.0f64; 4];
            for sy in y0 as usize..(y1.ceil() as usize).min(sh) {
                let wy = y1.min((sy + 1) as f64) - y0.max(sy as f64);
                for sx in x0 as usize..(x1.ceil() as usize).min(sw) {
                    let p = &src[(sy * sw + sx) * 4..][..4];
                    let a = p[3] as f64 * wy * (x1.min((sx + 1) as f64) - x0.max(sx as f64));
                    for c in 0..3 {
                        sum[c] += p[c] as f64 * a;
                    }
                    sum[3] += a;
                }
            }
            if sum[3] > 0.0 {
                for c in 0..3 {
                    color[o + c] = (sum[c] / sum[3]).round() as u8;
                }
                color[o + 3] = (sum[3] / ((x1 - x0) * (y1 - y0))).round() as u8;
            }
        }
    }
    let at = |v: u16, to: u32, from: u32| (v as u32 * to / from).min(to - 1) as u16;
    Shape { img: CursorImage { w, h, color, invert }, hot: (at(s.hot.0, w, s.img.w), at(s.hot.1, h, s.img.h)) }
}

/// Nenhum pixel aparece: o cursor que esconde o do Windows (o do Mouse e teclado, ou o de um
/// jogo). Feito cursor sem inversão, o Windows ignora o alfa todo zero e pinta um quadrado preto.
fn blank(s: &Shape) -> bool {
    s.img.invert.is_none() && s.img.color.chunks_exact(4).all(|p| p[3] == 0)
}

fn encode(s: &Shape) -> Vec<u8> {
    let mut raw = Vec::with_capacity(9 + s.img.color.len() * 5 / 4);
    for v in [s.img.w as u16, s.img.h as u16, s.hot.0, s.hot.1] {
        raw.extend_from_slice(&v.to_le_bytes());
    }
    raw.push(s.img.invert.is_some() as u8);
    raw.extend_from_slice(&s.img.color);
    if let Some(inv) = &s.img.invert {
        raw.extend(inv.chunks_exact(4).map(|p| p[0]));
    }
    miniz_oxide::deflate::compress_to_vec(&raw, 6)
}

fn decode(b: &[u8]) -> Option<Shape> {
    let raw = miniz_oxide::inflate::decompress_to_vec_with_limit(b, MAX_RAW).ok()?;
    let u = |i: usize| raw.get(i..i + 2).map(|x| u16::from_le_bytes([x[0], x[1]]));
    let (w, h, hx, hy) = (u(0)?, u(2)?, u(4)?, u(6)?);
    if w == 0 || h == 0 || w > 256 || h > 256 {
        return None;
    }
    let n = w as usize * h as usize;
    let inverts = *raw.get(8)? != 0;
    if raw.len() != 9 + n * 4 + if inverts { n } else { 0 } {
        return None;
    }
    let color = raw[9..9 + n * 4].to_vec();
    let invert = inverts.then(|| raw[9 + n * 4..].iter().flat_map(|&v| [v; 4]).collect());
    Some(Shape { img: CursorImage { w: w as u32, h: h as u32, color, invert }, hot: (hx.min(w - 1), hy.min(h - 1)) })
}

/// Os pacotes de um estado: escondido (um pacote sem pedaços) ou à vista com o formato em pedaços.
fn packets(shape: u16, std: u8, blob: Option<&[u8]>) -> Vec<Vec<u8>> {
    let pieces: Vec<&[u8]> = blob.map_or(Vec::new(), |b| b.chunks(PART).collect());
    let parts = pieces.len() as u8;
    let one = |part: u8, data: &[u8]| {
        let mut out = Vec::with_capacity(data.len() + 16);
        write(&mut out, &Msg::Cursor { shape, visible: blob.is_some(), std, part, parts, data });
        out
    };
    if pieces.is_empty() {
        return vec![one(0, &[])];
    }
    pieces.iter().enumerate().map(|(i, d)| one(i as u8, d)).collect()
}

/// O cursor do host, do lado de quem transmite.
#[derive(Default)]
pub(super) struct Sender {
    shape: u16,
    /// Quanto o vídeo encolhe a tela (altura do vídeo ÷ altura capturada): o formato encolhe junto.
    pub scale: Option<f64>,
    /// O formato atual, comprimido.
    blob: Option<Vec<u8>>,
    visible: bool,
    /// O cursor padrão do Windows em uso (0: nenhum).
    std: u8,
    /// O último cursor do Windows lido (0: escondido).
    handle: isize,
    /// Desktop Duplication: quantos formatos ela já tinha dado na última leitura.
    pub seen: u32,
    sent: Option<(Instant, bool)>,
    dirty: bool,
}

impl Sender {
    /// Formato novo, da Desktop Duplication ou do Windows.
    pub fn set_shape(&mut self, s: &Shape) {
        let b = encode(&scaled(s, self.scale.unwrap_or(1.0)));
        // shortcut: formato que não cabe em 255 pedaços (256x256 sem nada transparente) é ignorado e
        // fica o anterior; trocar por um formato reduzido se aparecer cursor assim.
        if b.len() > PART * MAX_PARTS || self.blob.as_ref() == Some(&b) {
            return;
        }
        self.shape = NEXT_SHAPE.fetch_add(1, Ordering::Relaxed);
        self.blob = Some(b);
        self.dirty = true;
    }

    pub fn set_visible(&mut self, v: bool) {
        self.visible = v;
    }

    fn set_standard(&mut self, std: u8) {
        self.dirty |= std != self.std;
        self.std = std;
    }

    /// Vê se o cursor do Windows à vista é um dos padrões (Desktop Duplication, que só dá a imagem).
    pub fn read_standard(&mut self) {
        self.new_cursor(system_cursor());
    }

    /// Só compara quando o handle muda (isto roda a cada volta do laço do host). Devolve se mudou.
    fn new_cursor(&mut self, cur: Option<HCURSOR>) -> bool {
        let handle = cur.map_or(0, |c| c.0 as isize);
        if handle == self.handle {
            return false;
        }
        self.handle = handle;
        self.set_standard(cur.map_or(0, standard_id));
        true
    }

    /// WGC: lê o cursor do Windows (a Desktop Duplication já entrega o dela).
    pub fn read_system(&mut self) {
        let cur = system_cursor();
        if self.new_cursor(cur) {
            // shortcut: cursor animado próprio de um programa (ou os de espera, em quem assiste antigo)
            // vai só no quadro que o Windows dá aqui; ler os quadros pede uma função não documentada.
            if let Some(s) = cur.and_then(|c| unsafe { shape_of(c) }) {
                self.set_shape(&s);
            }
        }
        self.visible = cur.is_some();
    }

    /// Os pacotes a mandar agora: na mudança (duas vezes, contra perda) e a cada segundo. `on`
    /// falso: o cursor está no vídeo, e quem pediu o local esconde o dele.
    pub fn due(&mut self, on: bool) -> Option<Vec<Vec<u8>>> {
        let visible = on && self.visible && self.blob.is_some();
        let changed = std::mem::take(&mut self.dirty) || self.sent.is_none_or(|(_, v)| v != visible);
        let now = Instant::now();
        if !changed && self.sent.is_some_and(|(t, _)| now - t < REPEAT) {
            return None;
        }
        self.sent = Some((now, visible));
        let p = packets(self.shape, self.std, if visible { self.blob.as_deref() } else { None });
        Some(if changed { p.iter().chain(p.iter()).cloned().collect() } else { p })
    }
}

/// O cursor do Windows, se está à vista (o jogo não escondeu).
fn system_cursor() -> Option<HCURSOR> {
    let mut ci = CURSORINFO { cbSize: std::mem::size_of::<CURSORINFO>() as u32, ..Default::default() };
    let ok = unsafe { GetCursorInfo(&mut ci) }.is_ok() && ci.flags.0 & CURSOR_SHOWING.0 != 0 && !ci.hCursor.is_invalid();
    ok.then_some(ci.hCursor)
}

pub(super) fn showing() -> bool {
    system_cursor().is_some()
}

/// Escondido e preso por este tempo antes do mouse relativo: um esconder rápido não troca o modo.
const GRAB_WAIT: Duration = Duration::from_millis(150);

/// O modo do mouse para quem pediu o relativo: relativo quando o jogo escondeu e prendeu o
/// cursor. Manda na mudança (duas vezes, contra perda) e a cada segundo, para quem entrou depois.
#[derive(Default)]
pub(super) struct Grab {
    since: Option<Instant>,
    sent: Option<Instant>,
    on: bool,
}

impl Grab {
    /// `locked`: o cursor está escondido e preso agora. Devolve o modo e quantas vezes mandar.
    pub fn due(&mut self, locked: bool, now: Instant) -> Option<(bool, usize)> {
        self.since = if locked { self.since.or(Some(now)) } else { None };
        let on = self.since.is_some_and(|t| now - t >= GRAB_WAIT);
        if on != self.on || self.sent.is_none() {
            self.on = on;
            self.sent = Some(now);
            return Some((on, 2));
        }
        if self.sent.is_some_and(|t| now - t >= REPEAT) {
            self.sent = Some(now);
            return Some((on, 1));
        }
        None
    }
}

/// O cursor do host está preso numa área (`ClipCursor`) menor que a área de trabalho inteira.
/// shortcut: o Windows também prende durante o arraste de janela, e o cursor volta ao vídeo nesse
/// tempo; trocar por um teste do processo em primeiro plano se isso incomodar.
pub(super) fn clipped() -> bool {
    let mut r = windows::Win32::Foundation::RECT::default();
    if unsafe { GetClipCursor(&mut r) }.is_err() {
        return false;
    }
    let (x, y) = unsafe { (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN)) };
    let (w, h) = unsafe { (GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN)) };
    r.left > x || r.top > y || r.right < x + w || r.bottom < y + h
}

/// A janela da frente cobre o monitor inteiro (jogo em tela cheia ou sem borda). Com um monitor só,
/// o jogo que prende o cursor na própria janela prende na tela toda, e `clipped` não vê.
pub(super) fn front_fullscreen() -> bool {
    unsafe {
        let h = GetForegroundWindow();
        let mut r = windows::Win32::Foundation::RECT::default();
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if h.is_invalid() || GetWindowRect(h, &mut r).is_err() || h == GetShellWindow() {
            return false;
        }
        if !GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() {
            return false;
        }
        let m = mi.rcMonitor;
        r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom
    }
}

/// Junta o cursor do lado de quem assiste.
#[derive(Default)]
pub(super) struct Receiver {
    pieces: super::clip::Pieces,
    shape: Option<u16>,
    visible: bool,
    std: u8,
}

impl Receiver {
    /// Um pacote do cursor. Devolve o que mudou: se ele está à vista, o cursor padrão (0: o
    /// formato próprio) e, quando chegou inteiro, o formato novo.
    pub fn on(&mut self, shape: u16, visible: bool, std: u8, part: u8, parts: u8, data: &[u8]) -> Option<(bool, u8, Option<Shape>)> {
        if !visible {
            return std::mem::take(&mut self.visible).then_some((false, 0, None));
        }
        // Id que esta versão não conhece: vale o formato.
        let std = if std as usize <= STANDARD.len() { std } else { 0 };
        let new = self.pieces.add_bytes(shape, part, parts, data, MAX_PARTS).and_then(|b| decode(&b));
        if new.is_some() {
            self.shape = Some(shape);
        }
        // O cursor padrão não espera o formato; o próprio só vale depois que ele chega.
        if std == 0 && self.shape != Some(shape) {
            return None;
        }
        let appeared = !std::mem::replace(&mut self.visible, true);
        let changed = std::mem::replace(&mut self.std, std) != std;
        (appeared || changed || new.is_some()).then_some((true, std, new))
    }
}

/// A imagem de um cursor do Windows, no formato da Desktop Duplication.
unsafe fn shape_of(c: HCURSOR) -> Option<Shape> {
    let mut ii = ICONINFO::default();
    GetIconInfo(HICON(c.0), &mut ii).ok()?;
    let img = if ii.hbmColor.is_invalid() {
        // Monocromático: máscara E em cima, OU-exclusivo embaixo.
        bits(ii.hbmMask, 1).and_then(|(w, h, p, b)| cursor_image(1, w, h, p, &b))
    } else {
        bits(ii.hbmColor, 32).and_then(|(w, h, p, mut px)| {
            if px.chunks_exact(4).any(|q| q[3] != 0) {
                return cursor_image(2, w, h, p, &px);
            }
            // Sem alfa: a máscara diz onde a cor se combina com a tela (alfa 255, como o tipo 4).
            let (_, _, mp, m) = bits(ii.hbmMask, 1)?;
            for y in 0..h as usize {
                for x in 0..w as usize {
                    let on = m.get(y * mp as usize + x / 8).is_some_and(|b| b >> (7 - x % 8) & 1 != 0);
                    px[y * p as usize + x * 4 + 3] = if on { 255 } else { 0 };
                }
            }
            cursor_image(4, w, h, p, &px)
        })
    };
    if !ii.hbmColor.is_invalid() {
        let _ = DeleteObject(ii.hbmColor.into());
    }
    let _ = DeleteObject(ii.hbmMask.into());
    let img = img?;
    Some(Shape { hot: ((ii.xHotspot as u16).min(img.w as u16 - 1), (ii.yHotspot as u16).min(img.h as u16 - 1)), img })
}

/// BITMAPINFO com lugar para a paleta de 2 cores que o GetDIBits escreve no 1 bit por pixel.
#[repr(C)]
#[derive(Default)]
struct Bmi {
    head: BITMAPINFOHEADER,
    colors: [RGBQUAD; 2],
}

/// Os pixels de um bitmap, de cima para baixo: largura, altura, bytes por linha e os bytes.
unsafe fn bits(bm: HBITMAP, bpp: u16) -> Option<(u32, u32, u32, Vec<u8>)> {
    let mut b = BITMAP::default();
    if GetObjectW(bm.into(), std::mem::size_of::<BITMAP>() as i32, Some(&mut b as *mut _ as *mut _)) == 0 {
        return None;
    }
    let (w, h) = (b.bmWidth.max(0) as u32, b.bmHeight.max(0) as u32);
    if w == 0 || h == 0 || w > 256 || h > 512 {
        return None;
    }
    let pitch = (w * bpp as u32).div_ceil(32) * 4;
    let mut buf = vec![0u8; (pitch * h) as usize];
    let mut bi = Bmi { head: BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: w as i32, biHeight: -(h as i32), biPlanes: 1, biBitCount: bpp, biCompression: BI_RGB.0, ..Default::default() }, ..Default::default() };
    let dc = CreateCompatibleDC(None);
    if dc.is_invalid() {
        return None;
    }
    let n = GetDIBits(dc, bm, 0, h, Some(buf.as_mut_ptr() as *mut _), &mut bi as *mut Bmi as *mut BITMAPINFO, DIB_RGB_COLORS);
    let _ = DeleteDC(dc);
    (n == h as i32).then_some((w, h, pitch, buf))
}

/// O cursor do Windows deste PC com o formato do host, `f` vezes o tamanho (o da imagem do vídeo
/// na janela). Sem inversão, a cor com transparência; com inversão, as máscaras do Windows (o
/// cursor de texto continua invertendo o que está atrás).
pub(super) unsafe fn to_cursor(s: &Shape, f: f64) -> Option<HCURSOR> {
    let s = scaled(s, f);
    // Invisível lá (o Mouse e teclado esconde o cursor do host assim): uma cópia da seta daqui
    // em vez do quadrado preto; sumir deixaria quem controla o host sem cursor. A seta também
    // fica quando o Windows não monta o cursor.
    let arrow = || CopyIcon(HICON(LoadCursorW(None, IDC_ARROW).ok()?.0)).ok().map(|i| HCURSOR(i.0));
    if blank(&s) {
        return arrow();
    }
    build(&s).or_else(arrow)
}

unsafe fn build(s: &Shape) -> Option<HCURSOR> {
    let (w, h) = (s.img.w as usize, s.img.h as usize);
    let bi = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: w as i32, biHeight: -(h as i32), biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() }, ..Default::default() };
    let mut ptr = std::ptr::null_mut();
    let color = CreateDIBSection(None, &bi, DIB_RGB_COLORS, &mut ptr, None, 0).ok()?;
    let px = std::slice::from_raw_parts_mut(ptr as *mut u8, w * h * 4);
    // Máscara E, linhas de 16 bits: 1 deixa a tela (e, com cor, a inverte).
    let pitch = w.div_ceil(16) * 2;
    let mut and = vec![0u8; pitch * h];
    match &s.img.invert {
        None => px.copy_from_slice(&s.img.color),
        Some(inv) => {
            // Alfa todo zero: o Windows usa as máscaras.
            for i in 0..w * h {
                let c = &s.img.color[i * 4..i * 4 + 4];
                let (rgb, keep) = if inv[i * 4] != 0 { ([255; 3], true) } else if c[3] >= 128 { ([c[0], c[1], c[2]], false) } else { ([0; 3], true) };
                px[i * 4..i * 4 + 4].copy_from_slice(&[rgb[0], rgb[1], rgb[2], 0]);
                if keep {
                    and[(i / w) * pitch + (i % w) / 8] |= 0x80 >> (i % w % 8);
                }
            }
        }
    }
    let mask = CreateBitmap(w as i32, h as i32, 1, 1, Some(and.as_ptr() as *const _));
    if mask.is_invalid() {
        let _ = DeleteObject(color.into());
        return None;
    }
    let ii = ICONINFO { fIcon: false.into(), xHotspot: s.hot.0 as u32, yHotspot: s.hot.1 as u32, hbmMask: mask, hbmColor: color };
    let c = CreateIconIndirect(&ii);
    let _ = DeleteObject(color.into());
    let _ = DeleteObject(mask.into());
    c.ok().map(|i| HCURSOR(i.0))
}

/// Acumula deslocamentos relativos de alta taxa (1000 Hz `WM_INPUT`) sem saturar `i16` e sem
/// inundar pacotes UDP quando múltiplos eventos chegam no mesmo intervalo.
#[cfg(any(feature = "stream", test))]
pub(super) fn coalesce_rel(events: &mut Vec<Input>, mut dx: i32, mut dy: i32) {
    if dx == 0 && dy == 0 {
        return;
    }
    if let Some(Input::Rel { dx: lx, dy: ly }) = events.last_mut() {
        let nx = *lx as i32 + dx;
        let ny = *ly as i32 + dy;
        if (i16::MIN as i32..=i16::MAX as i32).contains(&nx) && (i16::MIN as i32..=i16::MAX as i32).contains(&ny) {
            *lx = nx as i16;
            *ly = ny as i16;
            return;
        }
    }
    while dx != 0 || dy != 0 {
        let sx = dx.clamp(i16::MIN as i32, i16::MAX as i32);
        let sy = dy.clamp(i16::MIN as i32, i16::MAX as i32);
        events.push(Input::Rel { dx: sx as i16, dy: sy as i16 });
        dx -= sx;
        dy -= sy;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape(invert: bool) -> Shape {
        let (w, h) = (3u32, 2u32);
        let color: Vec<u8> = (0..w * h * 4).map(|i| i as u8).collect();
        let inv = invert.then(|| (0..w * h).flat_map(|i| [if i == 4 { 255 } else { 0 }; 4]).collect());
        Shape { img: CursorImage { w, h, color, invert: inv }, hot: (2, 1) }
    }

    #[test]
    fn cursor_escala_com_o_video() {
        // 4x4: o quadrado de cima à esquerda é vermelho, com um pixel transparente de cor suja.
        let mut color = vec![0u8; 64];
        for i in [0, 1, 4] {
            color[i * 4..i * 4 + 4].copy_from_slice(&[0, 0, 255, 255]);
        }
        color[5 * 4..5 * 4 + 4].copy_from_slice(&[255, 255, 255, 0]);
        let mut s = Shape { img: CursorImage { w: 4, h: 4, color, invert: None }, hot: (3, 2) };
        let half = resize(&s, 2, 2);
        assert_eq!((half.img.w, half.img.h, half.hot), (2, 2, (1, 1)));
        assert_eq!(half.img.color[..8], [0, 0, 255, 191, 0, 0, 0, 0]);
        // Ao aumentar, a passagem entre dois pixels é gradual.
        let two = Shape { img: CursorImage { w: 2, h: 1, color: vec![0, 0, 0, 255, 255, 255, 255, 255], invert: None }, hot: (1, 0) };
        let wide = resize(&two, 4, 1);
        assert_eq!(wide.img.color.iter().step_by(4).copied().collect::<Vec<_>>(), [0, 64, 191, 255]);
        // Com inversão, o traço de 1 px numa coluna ímpar continua depois de encolher.
        s.img.color = vec![0; 64];
        s.img.invert = Some((0..16).flat_map(|i| [if i % 4 == 1 { 255 } else { 0 }; 4]).collect());
        let inv = resize(&s, 2, 2).img.invert.unwrap();
        assert_eq!((inv[0], inv[4], inv[8], inv[12]), (255, 0, 255, 0));
        // Limites: nem menor que 8 px nem maior que 256; o já pequeno e a escala 1 ficam como estão.
        assert!(matches!(scaled(&s, 0.5), Cow::Borrowed(_)));
        let big = resize(&s, 32, 32);
        assert_eq!(scaled(&big, 0.01).img.w, 8);
        assert_eq!(scaled(&big, 100.0).img.w, 256);
        assert!(matches!(scaled(&big, 1.0), Cow::Borrowed(_)));
        // O host manda o formato já encolhido junto com o vídeo.
        let mut tx = Sender { scale: Some(0.5), ..Default::default() };
        tx.set_shape(&big);
        assert_eq!(tx.blob.as_deref().and_then(decode).map(|x| x.img.w), Some(16));
    }

    #[test]
    fn relativo_so_depois_de_preso_um_tempo() {
        let t = Instant::now();
        let mut g = Grab::default();
        assert_eq!(g.due(false, t), Some((false, 2)));
        assert_eq!(g.due(true, t), None);
        assert_eq!(g.due(true, t + GRAB_WAIT), Some((true, 2)));
        assert_eq!(g.due(true, t + GRAB_WAIT * 2), None);
        assert_eq!(g.due(true, t + GRAB_WAIT + REPEAT), Some((true, 1)));
        // Soltou: volta na hora; um esconder curto não liga de novo.
        assert_eq!(g.due(false, t + REPEAT * 2), Some((false, 2)));
        assert_eq!(g.due(true, t + REPEAT * 2), None);
        assert_eq!(g.due(false, t + REPEAT * 2 + GRAB_WAIT / 2), None);
    }

    #[test]
    fn formato_vai_e_volta() {
        for invert in [false, true] {
            let s = shape(invert);
            assert_eq!(decode(&encode(&s)), Some(s));
        }
        assert_eq!(decode(b"lixo"), None);
        // Tamanho que não bate com o cabeçalho.
        let mut raw = encode(&shape(false));
        raw.truncate(raw.len() / 2);
        assert_eq!(decode(&raw), None);
    }

    #[test]
    fn quem_assiste_junta_esconde_e_ignora_repetido() {
        let mut tx = Sender::default();
        let s = shape(true);
        tx.set_shape(&s);
        tx.set_visible(true);
        // Fora do vídeo: o estado novo vai duas vezes; logo depois, nada.
        let pk = tx.due(true).unwrap();
        assert!(tx.due(true).is_none());
        let mut rx = Receiver::default();
        let mut got = Vec::new();
        for p in pk.iter().rev() {
            if let Some(Msg::Cursor { shape, visible, std, part, parts, data }) = read(p) {
                got.extend(rx.on(shape, visible, std, part, parts, data));
            }
        }
        assert_eq!(got, vec![(true, 0, Some(s.clone()))], "um formato só, mesmo com o pacote repetido");
        // O cursor volta ao vídeo: quem assiste esconde o dele.
        let pk = tx.due(false).unwrap();
        let Some(Msg::Cursor { shape, visible, std, part, parts, data }) = read(&pk[0]) else { panic!() };
        assert_eq!(rx.on(shape, visible, std, part, parts, data), Some((false, 0, None)));
        assert_eq!(rx.on(shape, visible, std, part, parts, data), None);
        // E de volta à vista com o mesmo formato: só a visibilidade muda.
        let pk = tx.due(true).unwrap();
        let Some(Msg::Cursor { shape, visible, std, part, parts, data }) = read(&pk[0]) else { panic!() };
        assert_eq!(rx.on(shape, visible, std, part, parts, data), Some((true, 0, None)));
    }

    #[test]
    fn id_do_cursor_padrao_vai_e_volta() {
        for i in 1..=STANDARD.len() as u8 {
            let c = standard_cursor(i).expect("cursor do Windows");
            assert_eq!(standard_id(c), i);
        }
        assert_eq!((standard_cursor(0), standard_cursor(STANDARD.len() as u8 + 1)), (None, None));
        let wait = 2;
        assert_eq!(STANDARD[wait as usize - 1], IDC_WAIT);
        let mut tx = Sender::default();
        tx.set_shape(&shape(false));
        tx.set_visible(true);
        tx.set_standard(wait);
        let pk = tx.due(true).unwrap();
        // Quem assiste antigo lê o mesmo byte só como "à vista".
        assert_eq!(pk[0][6], wait + 1);
        let Some(Msg::Cursor { shape: n, visible, std, part, parts, data }) = read(&pk[0]) else { panic!() };
        assert_eq!((visible, std), (true, wait));
        let mut rx = Receiver::default();
        assert_eq!(rx.on(n, visible, std, part, parts, data), Some((true, wait, Some(shape(false)))));
        // Só o id muda, com o mesmo formato: vai na hora.
        tx.set_standard(0);
        let pk = tx.due(true).expect("o id mudou");
        let Some(Msg::Cursor { shape: n, visible, std, part, parts, data }) = read(&pk[0]) else { panic!() };
        assert_eq!(rx.on(n, visible, std, part, parts, data), Some((true, 0, None)));
        // O host só compara de novo com um handle novo; escondido zera o id.
        let c = standard_cursor(wait);
        assert!(tx.new_cursor(c) && !tx.new_cursor(c));
        assert_eq!(tx.std, wait);
        assert!(tx.new_cursor(None));
        assert_eq!(tx.std, 0);
        // O cursor padrão não espera o formato; id desconhecido espera, como o formato próprio.
        let mut rx = Receiver::default();
        assert_eq!(rx.on(7, true, wait, 0, 2, &[1]), Some((true, wait, None)));
        assert_eq!(rx.on(8, true, 0, 0, 2, &[1]), None);
        assert_eq!(rx.on(8, true, 200, 0, 2, &[1]), None);
    }

    #[test]
    fn formato_invisivel_nao_vira_quadrado_preto() {
        // O cursor do Mouse e teclado ao esconder: máscara E toda 1, OU-exclusivo todo 0.
        let masks: Vec<u8> = [0xFFu8; 4 * 32].into_iter().chain([0; 4 * 32]).collect();
        let mono = cursor_image(1, 32, 64, 4, &masks).unwrap();
        let hidden = Shape { img: mono, hot: (0, 0) };
        assert!(blank(&hidden) && !blank(&shape(false)) && !blank(&shape(true)));
        // Vira a seta do Windows daqui, nunca o quadrado.
        unsafe {
            let arrow = shape_of(LoadCursorW(None, IDC_ARROW).unwrap()).unwrap();
            for f in [1.0, 0.5] {
                let c = to_cursor(&hidden, f).expect("a seta");
                assert_eq!(shape_of(c), Some(arrow.clone()));
                let _ = DestroyCursor(c);
            }
        }
    }

    #[test]
    fn cursor_de_verdade_vira_formato_e_volta() {
        let non_blank = |w: u32, h: u32, invert: bool| -> Shape {
            let mut color = vec![0u8; (w * h * 4) as usize];
            for px in color.chunks_exact_mut(4) {
                px.copy_from_slice(&[255, 255, 255, 255]);
            }
            let inv = invert.then(|| {
                let mut v = vec![0u8; (w * h * 4) as usize];
                v[..4].copy_from_slice(&[255, 255, 255, 255]);
                v
            });
            Shape { img: CursorImage { w, h, color, invert: inv }, hot: (1, 1) }
        };
        unsafe {
            let arrow = LoadCursorW(None, IDC_ARROW).unwrap();
            let s = shape_of(arrow).expect("a seta do Windows");
            assert!(s.img.w >= 16 && s.img.h >= 16);
            let ibeam = shape_of(LoadCursorW(None, IDC_IBEAM).unwrap()).expect("o cursor de texto");
            // Se o cursor do sistema estiver oculto no momento (ex.: digitação/KVM), usa amostra
            // não-transparente equivalente para testar o ciclo CreateIconIndirect/shape_of sem flake.
            let c1 = if blank(&s) { non_blank(s.img.w, s.img.h, false) } else { s };
            let c2 = if blank(&ibeam) { non_blank(ibeam.img.w, ibeam.img.h, true) } else { ibeam };
            for x in [&c1, &c2] {
                for f in [1.0, 0.5] {
                    let c = to_cursor(x, f).expect("cursor daqui");
                    // O Windows guarda o cursor no tamanho pedido.
                    let back = shape_of(c).expect("o cursor feito aqui");
                    let want = scaled(x, f);
                    assert_eq!((back.img.w, back.img.h), (want.img.w, want.img.h));
                    let _ = DestroyCursor(c);
                }
            }
        }
    }

    #[test]
    fn coalesce_rel_preserves_high_rate_deltas_without_overflow() {
        let mut evs = Vec::new();
        coalesce_rel(&mut evs, 10, -5);
        coalesce_rel(&mut evs, 20, -10);
        assert_eq!(evs, vec![Input::Rel { dx: 30, dy: -15 }]);
        // Saturação acima de i16::MAX divide em múltiplos eventos sem perder nenhum pixel.
        coalesce_rel(&mut evs, 40_000, 0);
        let sum_x: i32 = evs.iter().map(|e| match *e { Input::Rel { dx, .. } => dx as i32, _ => 0 }).sum();
        assert_eq!(sum_x, 40_030);
    }
}

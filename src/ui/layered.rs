//! Janela transparente sem GPU: o widget e os avisos desenham num bitmap e o
//! Windows compõe. Inclui cache de larguras tabulares ASCII, dirty-check por
//! hash visual e restauração sob demanda de `HWND_TOPMOST`.

use std::collections::HashMap;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::*;

use super::gfx::{factory, measure_raw, rect, Canvas, Rect, Weight};

/// Hasher FNV-1a 64-bit determinístico e zero-alocação para dirty-check de estado visual da sobreposição.
#[derive(Clone, Copy, Debug)]
pub struct VisualHasher(u64);

impl Default for VisualHasher {
    fn default() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
}

impl VisualHasher {
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    pub fn write_bytes(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 ^= b as u64;
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }

    #[inline]
    pub fn u8(&mut self, v: u8) {
        self.write_bytes(&[v]);
    }

    #[inline]
    pub fn bool(&mut self, v: bool) {
        self.u8(u8::from(v));
    }

    #[inline]
    pub fn u32(&mut self, v: u32) {
        self.write_bytes(&v.to_le_bytes());
    }

    #[inline]
    pub fn i32(&mut self, v: i32) {
        self.write_bytes(&v.to_le_bytes());
    }

    #[inline]
    pub fn u64(&mut self, v: u64) {
        self.write_bytes(&v.to_le_bytes());
    }

    #[inline]
    pub fn usize(&mut self, v: usize) {
        self.u64(v as u64);
    }

    #[inline]
    pub fn f32(&mut self, v: f32) {
        // Normaliza -0.0 para +0.0 para evitar falsos dirty.
        let bits = if v == 0.0 { 0u32 } else { v.to_bits() };
        self.u32(bits);
    }

    #[inline]
    pub fn str(&mut self, s: &str) {
        self.u32(s.len() as u32);
        self.write_bytes(s.as_bytes());
    }

    #[inline]
    pub fn finish(self) -> u64 {
        self.0
    }
}

/// Cache de larguras tabulares ASCII (0x20..0x80) por tamanho/peso de fonte:
/// mede números, `%`, `ms`, `GB` e `W` em O(len) sem chamadas COM repetidas.
/// O desenho de texto continua usando `Canvas::text`/`text_raw` (`gfx.rs::GenCache`),
/// preservando elipse de recorte e instrumentação `PRISMA_OVERFLOW`.
pub struct OverlayTextCache {
    dw: Option<IDWriteFactory>,
    fmts: HashMap<(u32, Weight), IDWriteTextFormat>,
    ascii_widths: HashMap<(u32, Weight), [f32; 96]>,
}

impl Default for OverlayTextCache {
    fn default() -> Self {
        Self::new()
    }
}

impl OverlayTextCache {
    pub fn new() -> Self {
        let dw = unsafe { DWriteCreateFactory::<IDWriteFactory>(DWRITE_FACTORY_TYPE_SHARED).ok() };
        Self {
            dw,
            fmts: HashMap::new(),
            ascii_widths: HashMap::new(),
        }
    }

    fn format(&mut self, size: f32, weight: Weight) -> Option<IDWriteTextFormat> {
        let key = ((size * 10.0).round() as u32, weight);
        if let Some(f) = self.fmts.get(&key) {
            return Some(f.clone());
        }
        let dw = self.dw.as_ref()?;
        unsafe {
            let w = match weight {
                Weight::Regular => DWRITE_FONT_WEIGHT_NORMAL,
                Weight::Semibold => DWRITE_FONT_WEIGHT_SEMI_BOLD,
            };
            let f = dw
                .CreateTextFormat(
                    w!("Segoe UI Variable Text"),
                    None,
                    w,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!("pt-BR"),
                )
                .ok()?;
            let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
            let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            self.fmts.insert(key, f.clone());
            Some(f)
        }
    }

    fn ascii_table(&mut self, size: f32, weight: Weight) -> Option<[f32; 96]> {
        let key = ((size * 10.0).round() as u32, weight);
        if let Some(&tbl) = self.ascii_widths.get(&key) {
            return Some(tbl);
        }
        let fmt = self.format(size, weight)?;
        let dw = self.dw.as_ref()?;
        let mut tbl = [0.0f32; 96];
        let mut digit_max = 0.0f32;
        unsafe {
            for (i, slot) in tbl.iter_mut().enumerate() {
                let ch = (0x20 + i as u8) as u16;
                if let Ok(layout) = dw.CreateTextLayout(&[ch], &fmt, 1000.0, 1000.0) {
                    let mut m = DWRITE_TEXT_METRICS::default();
                    if layout.GetMetrics(&mut m).is_ok() {
                        *slot = m.widthIncludingTrailingWhitespace;
                        if (b'0'..=b'9').contains(&(0x20 + i as u8)) {
                            digit_max = digit_max.max(*slot);
                        }
                    }
                }
            }
        }
        // Largura tabular uniforme para dígitos 0..9 evita tremor horizontal quando FPS/ms mudam.
        if digit_max > 0.0 {
            for d in b'0'..=b'9' {
                tbl[(d - 0x20) as usize] = digit_max;
            }
        }
        self.ascii_widths.insert(key, tbl);
        Some(tbl)
    }

    /// Mede strings ASCII (números, `%`, `ms`, `GB`, `W`) em O(len) sem chamadas COM; fallback seguro para UTF-8.
    pub fn measure_fast(&mut self, text: &str, size: f32, weight: Weight) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        if text.bytes().all(|b| (0x20..0x80).contains(&b)) {
            if let Some(tbl) = self.ascii_table(size, weight) {
                return text.bytes().map(|b| tbl[(b - 0x20) as usize]).sum();
            }
        }
        measure_raw(text, size, weight)
    }
}

pub struct Layered {
    pub hwnd: HWND,
    mem: HDC,
    dib: HBITMAP,
    old: HGDIOBJ,
    size: (i32, i32),
    canvas: Option<Canvas>,
    dc_rt: Option<ID2D1DCRenderTarget>,
    pub scale: f32,
    /// Opacidade da janela inteira (animação de entrada).
    pub alpha: u8,
    /// Estado visual do último quadro publicado para pular redraw/UpdateLayeredWindow quando nada mudou.
    last_hash: Option<u64>,
    last_pos: (i32, i32),
    last_alpha: u8,
    last_scale_bits: u32,
    #[cfg(debug_assertions)]
    bits: *mut u8,
}

impl Layered {
    pub fn new(hwnd: HWND) -> Self {
        let mem = unsafe { CreateCompatibleDC(None) };
        Self {
            hwnd,
            mem,
            dib: HBITMAP::default(),
            old: HGDIOBJ::default(),
            size: (0, 0),
            canvas: None,
            dc_rt: None,
            scale: 1.0,
            alpha: 255,
            last_hash: None,
            last_pos: (i32::MIN, i32::MIN),
            last_alpha: 255,
            last_scale_bits: 0,
            #[cfg(debug_assertions)]
            bits: std::ptr::null_mut(),
        }
    }

    /// Força redesenho no próximo `paint_if_dirty` (ex.: após esconder a janela).
    pub fn invalidate(&mut self) {
        self.last_hash = None;
    }

    /// Informa se o próximo `paint(w, h)` vai recriar o DIB e o `ID2D1DCRenderTarget`.
    /// Permite a quem mantém `ID2D1Bitmap`s em cache liberá-los antes de `ensure()` apagar o DIB.
    pub fn needs_recreate(&self, w: f32, h: f32) -> bool {
        let scale = unsafe { GetDpiForWindow(self.hwnd) as f32 / 96.0 };
        let (pw, ph) = ((w * scale).ceil() as i32, (h * scale).ceil() as i32);
        self.dc_rt.is_none() || self.size != (pw, ph)
    }

    /// Atualiza apenas a opacidade global da janela layered sem redesenhar, mantendo `last_alpha` sincronizado.
    pub fn set_alpha_only(&mut self, alpha: u8) -> bool {
        self.alpha = alpha;
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: alpha,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let ok = unsafe {
            UpdateLayeredWindow(
                self.hwnd,
                None,
                None,
                None,
                None,
                None,
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
            .is_ok()
        };
        if ok {
            self.last_alpha = alpha;
        }
        ok
    }

    /// Prepara o bitmap. Falha (janela já destruída, tamanho zero) só pula o desenho.
    fn ensure(&mut self, w: i32, h: i32) -> bool {
        if w <= 0 || h <= 0 {
            return false;
        }
        if self.size == (w, h) && self.dc_rt.is_some() {
            if self.last_scale_bits != self.scale.to_bits() {
                if let Some(rt) = &self.dc_rt {
                    let dpi = 96.0 * self.scale;
                    unsafe { rt.SetDpi(dpi, dpi) };
                }
            }
            return true;
        }
        unsafe {
            if !self.dib.is_invalid() {
                SelectObject(self.mem, self.old);
                let _ = DeleteObject(self.dib.into());
            }
            let bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            self.dc_rt = None;
            self.canvas = None;
            self.last_hash = None;
            self.dib = match CreateDIBSection(None, &bi, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(b) => b,
                Err(_) => {
                    self.dib = Default::default();
                    return false;
                }
            };
            #[cfg(debug_assertions)]
            {
                self.bits = bits as *mut u8;
            }
            self.old = SelectObject(self.mem, self.dib.into());
            self.size = (w, h);
            let dpi = 96.0 * self.scale;
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: dpi,
                dpiY: dpi,
                ..Default::default()
            };
            let Ok(rt) = factory().CreateDCRenderTarget(&props) else { return false };
            let bounds = RECT { left: 0, top: 0, right: w, bottom: h };
            let _ = rt.BindDC(self.mem, &bounds);
            let base: ID2D1RenderTarget = rt.cast().unwrap();
            self.canvas = Some(Canvas::new(base));
            self.dc_rt = Some(rt);
        }
        true
    }

    /// Desenha `w`×`h` DIPs e publica no canto `x`,`y` da tela, em pixels.
    pub fn paint(&mut self, x: i32, y: i32, w: f32, h: f32, draw: impl FnOnce(&Canvas, Rect)) {
        self.last_hash = None;
        self.paint_inner(x, y, w, h, draw);
    }

    /// Desenha e publica apenas quando o hash visual, tamanho, DPI, posição ou opacidade mudarem.
    /// Se apenas posição/opacidade mudaram, atualiza a janela sem `BeginDraw` nem cópia de bitmap.
    /// Retorna `true` se houve redesenho completo.
    pub fn paint_if_dirty(&mut self, x: i32, y: i32, w: f32, h: f32, content_hash: u64, draw: impl FnOnce(&Canvas, Rect)) -> bool {
        unsafe {
            self.scale = GetDpiForWindow(self.hwnd) as f32 / 96.0;
        }
        let scale_bits = self.scale.to_bits();
        let (pw, ph) = ((w * self.scale).ceil() as i32, (h * self.scale).ceil() as i32);
        if pw <= 0 || ph <= 0 {
            return false;
        }
        let pixels_clean = self.last_hash == Some(content_hash)
            && self.size == (pw, ph)
            && self.last_scale_bits == scale_bits
            && self.dc_rt.is_some();
        if pixels_clean {
            if self.last_pos == (x, y) && self.last_alpha == self.alpha {
                return false;
            }
            // Move / opacidade sem redesenho nem cópia do bitmap DIB
            let ok = unsafe {
                let pos = POINT { x, y };
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: self.alpha,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                UpdateLayeredWindow(
                    self.hwnd,
                    None,
                    Some(&pos),
                    None,
                    None,
                    None,
                    COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                )
                .is_ok()
            };
            if ok {
                self.last_pos = (x, y);
                self.last_alpha = self.alpha;
            }
            return false;
        }
        if self.paint_inner(x, y, w, h, draw) {
            self.last_hash = Some(content_hash);
            self.last_pos = (x, y);
            self.last_alpha = self.alpha;
            self.last_scale_bits = scale_bits;
            true
        } else {
            false
        }
    }

    fn paint_inner(&mut self, x: i32, y: i32, w: f32, h: f32, draw: impl FnOnce(&Canvas, Rect)) -> bool {
        unsafe {
            self.scale = GetDpiForWindow(self.hwnd) as f32 / 96.0;
        }
        let (pw, ph) = ((w * self.scale).ceil() as i32, (h * self.scale).ceil() as i32);
        if !self.ensure(pw, ph) {
            return false;
        }
        let Some(c) = self.canvas.as_ref() else { return false };
        unsafe {
            c.rt.BeginDraw();
            c.clear(crate::ui::gfx::Color { r: 0.0, g: 0.0, b: 0.0, a: 0.0 });
            draw(c, rect(0.0, 0.0, w, h));
            if c.rt.EndDraw(None, None).is_err() {
                self.dc_rt = None;
                self.canvas = None;
                self.last_hash = None;
                return false;
            }
            #[cfg(debug_assertions)]
            if let Ok(dir) = std::env::var("PRISMA_LAYER_DUMP") {
                let px = std::slice::from_raw_parts(self.bits, (pw * ph * 4) as usize);
                let _ = crate::capture::save_png(&format!("{dir}\\camada_{}.png", pw), pw as u32, ph as u32, px);
            }
            let pos = POINT { x, y };
            let size = SIZE { cx: pw, cy: ph };
            let src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: self.alpha,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            UpdateLayeredWindow(
                self.hwnd,
                None,
                Some(&pos),
                Some(&size),
                Some(self.mem),
                Some(&src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
            .is_ok()
        }
    }
}

impl Drop for Layered {
    fn drop(&mut self) {
        unsafe {
            self.canvas = None;
            self.dc_rt = None;
            if !self.dib.is_invalid() {
                SelectObject(self.mem, self.old);
                let _ = DeleteObject(self.dib.into());
            }
            let _ = DeleteDC(self.mem);
        }
    }
}

/// Retorna `true` se `h` pertence à classe `PrismaShader` (overlay D3D11 de shaders).
pub fn is_prisma_shader_hwnd(h: HWND) -> bool {
    if h.is_invalid() {
        return false;
    }
    const TARGET: &[u16] = &[
        b'P' as u16, b'r' as u16, b'i' as u16, b's' as u16, b'm' as u16, b'a' as u16,
        b'S' as u16, b'h' as u16, b'a' as u16, b'd' as u16, b'e' as u16, b'r' as u16,
    ];
    let mut buf = [0u16; 32];
    // SAFETY: `h` was checked `!is_invalid()` and `buf` is a writable stack UTF-16 slice.
    let n = unsafe { GetClassNameW(h, &mut buf) };
    n as usize == TARGET.len() && &buf[..TARGET.len()] == TARGET
}

/// Retorna `true` se `hwnd` perdeu `WS_EX_TOPMOST` ou está abaixo de uma janela visível
/// não-topmost ou de um overlay `PrismaShader` (varre até 32 predecessores visíveis / 256 saltos na ordem Z).
pub fn should_reraise_overlay(hwnd: HWND) -> bool {
    // SAFETY: `GetWindowLongPtrW`, `GetWindow`, and `IsWindowVisible` query Z-order window
    // attributes safely across the bounded predecessor walk; stale HWNDs yield errors/false.
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        if (ex & WS_EX_TOPMOST.0 as isize) == 0 {
            return true;
        }
        let mut cur = hwnd;
        let mut vis_checked = 0u32;
        for _ in 0..256 {
            let Ok(prev) = GetWindow(cur, GW_HWNDPREV) else { break };
            if prev.is_invalid() || prev == cur {
                break;
            }
            if IsWindowVisible(prev).as_bool() {
                let prev_ex = GetWindowLongPtrW(prev, GWL_EXSTYLE);
                if (prev_ex & WS_EX_TOPMOST.0 as isize) == 0 || is_prisma_shader_hwnd(prev) {
                    return true;
                }
                vis_checked += 1;
                if vis_checked >= 32 {
                    break;
                }
            }
            cur = prev;
        }
        false
    }
}

/// Garante visibilidade e `HWND_TOPMOST` apenas quando a janela está oculta, perdeu `WS_EX_TOPMOST`,
/// há uma janela comum (não-topmost) acima dela ou o overlay `PrismaShader` ficou por cima na ordem Z.
pub fn ensure_topmost(hwnd: HWND) {
    // SAFETY: `hwnd` is a caller-owned overlay window; `SetWindowPos` and `ShowWindow` use
    // `SWP_NOACTIVATE` / `SW_SHOWNOACTIVATE` so focus is never stolen.
    unsafe {
        let visible = IsWindowVisible(hwnd).as_bool();
        if should_reraise_overlay(hwnd) {
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
        if !visible {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
    }
}

/// Cria uma janela flutuante que não rouba o foco do jogo.
pub fn create_overlay(class: PCWSTR, click_through: bool) -> HWND {
    unsafe {
        let mut ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        if click_through {
            ex |= WS_EX_TRANSPARENT;
        }
        CreateWindowExW(
            ex,
            class,
            w!("Prisma"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            None,
            None,
        )
        .expect("janela flutuante")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visual_hasher_is_deterministic_and_normalizes_negative_zero() {
        let mut h1 = VisualHasher::new();
        h1.f32(0.0);
        h1.str("120 FPS");
        let mut h2 = VisualHasher::new();
        h2.f32(-0.0);
        h2.str("120 FPS");
        assert_eq!(h1.finish(), h2.finish());

        let mut h3 = VisualHasher::new();
        h3.f32(0.0);
        h3.str("119 FPS");
        assert_ne!(h1.finish(), h3.finish());
    }

    #[test]
    fn overlay_text_cache_tabular_digits_have_uniform_width() {
        let mut cache = OverlayTextCache::new();
        let w1 = cache.measure_fast("111", 14.0, Weight::Semibold);
        let w8 = cache.measure_fast("888", 14.0, Weight::Semibold);
        assert!(w1 > 0.0);
        assert!((w1 - w8).abs() < 1e-3, "tabular digits must match: w1={w1} w8={w8}");
    }

    #[test]
    fn ensure_topmost_raises_meter_above_topmost_prisma_shader() {
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;

        struct HwndGuard(HWND);
        impl Drop for HwndGuard {
            fn drop(&mut self) {
                // SAFETY: `self.0` was created in this test and is destroyed once on scope exit.
                unsafe {
                    if !self.0.is_invalid() {
                        let _ = DestroyWindow(self.0);
                    }
                }
            }
        }

        unsafe extern "system" fn dummy_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
            // SAFETY: Standard Win32 window procedure forwarding unhandled messages to `DefWindowProcW`.
            unsafe { DefWindowProcW(h, m, w, l) }
        }

        // SAFETY: Registers test window classes and creates offscreen `-32000,-32000` 1x1 tool
        // windows owned by `HwndGuard` to exercise Z-order detection without desktop flicker.
        unsafe {
            let hinst = GetModuleHandleW(None).ok().map(Into::into).unwrap_or_default();
            for cls in [w!("PrismaMeter"), w!("PrismaShader")] {
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(dummy_proc),
                    hInstance: hinst,
                    lpszClassName: cls,
                    ..Default::default()
                };
                let _ = RegisterClassW(&wc);
            }
            let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT;
            let meter = HwndGuard(
                CreateWindowExW(ex, w!("PrismaMeter"), w!("Meter"), WS_POPUP, -32000, -32000, 1, 1, None, None, Some(hinst), None)
                    .expect("dummy PrismaMeter"),
            );
            let shader = HwndGuard(
                CreateWindowExW(ex, w!("PrismaShader"), w!("Shader"), WS_POPUP, -32000, -32000, 1, 1, None, None, Some(hinst), None)
                    .expect("dummy PrismaShader"),
            );
            let _ = ShowWindow(meter.0, SW_SHOWNOACTIVATE);
            let _ = ShowWindow(shader.0, SW_SHOWNOACTIVATE);
            let _ = SetWindowPos(shader.0, Some(HWND_TOPMOST), -32000, -32000, 1, 1, SWP_NOACTIVATE | SWP_SHOWWINDOW);

            assert!(is_prisma_shader_hwnd(shader.0));
            assert!(!is_prisma_shader_hwnd(meter.0));
            assert!(
                should_reraise_overlay(meter.0),
                "meter covered by topmost PrismaShader must trigger reraise"
            );

            ensure_topmost(meter.0);
            assert!(
                !should_reraise_overlay(meter.0),
                "meter must sit above PrismaShader after ensure_topmost"
            );
        }
    }
}

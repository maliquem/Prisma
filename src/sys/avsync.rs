//! Teste de sincronia: clarão na tela e clique no som, ao mesmo tempo, em ciclos fixos.
//! A pessoa atrasa ou adianta o clarão (-300 ms a +1000 ms, passo fino de 1 ms) até os dois
//! coincidirem, ou filma com o celular e conta os quadros.

use std::cell::RefCell;
use std::sync::{Arc, Mutex, OnceLock};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::InvalidateRect;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use super::patterns::find_output;
use crate::ui::gfx::{rect, rgb, Align, Canvas, Weight};

const PERIOD_MS: u64 = 1500;
const FLASH_MS: f64 = 100.0;
const CLICK_MS: u64 = 12;
const PANEL_H: u32 = 156;
pub const MIN_OFFSET: i32 = -300;
pub const MAX_OFFSET: i32 = 1000;

static CLASS_REGISTERED: OnceLock<bool> = OnceLock::new();

/// Formato de som na hora da medida e o atraso achado, em ms.
#[derive(Default)]
pub struct State {
    pub running: bool,
    pub failed: bool,
    pub results: Vec<(String, i32)>,
}

pub type Shared = Arc<Mutex<State>>;

struct Keys {
    offset: i32,
    done: bool,
}

thread_local! {
    static KEYS: RefCell<Keys> = const { RefCell::new(Keys { offset: 0, done: false }) };
}

pub(crate) fn clamp_offset(ms: i32) -> i32 {
    ms.clamp(MIN_OFFSET, MAX_OFFSET)
}

/// Passo em ms por tecla: `Left`/`Right` = 5 ms (`Shift` = 1 ms), `Down`/`Up` = 25 ms (`Shift` = 5 ms).
pub(crate) fn step_for_key(vk: VIRTUAL_KEY, shift: bool) -> Option<i32> {
    match vk {
        VK_LEFT => Some(if shift { -1 } else { -5 }),
        VK_RIGHT => Some(if shift { 1 } else { 5 }),
        VK_DOWN => Some(if shift { -5 } else { -25 }),
        VK_UP => Some(if shift { 5 } else { 25 }),
        _ => None,
    }
}

/// Passo em ms pela roda do mouse: 5 ms por dente (`Shift` = 1 ms fino).
pub(crate) fn step_for_wheel(delta: i16, shift: bool) -> i32 {
    if delta == 0 {
        return 0;
    }
    let notches = (delta as i32 / 120).clamp(-10, 10);
    let ticks = if notches != 0 { notches } else { delta.signum() as i32 };
    ticks * if shift { 1 } else { 5 }
}

unsafe extern "system" fn proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_KEYDOWN => {
            let vk = VIRTUAL_KEY(w.0 as u16);
            let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
            KEYS.with(|k| {
                let mut k = k.borrow_mut();
                match vk {
                    VK_ESCAPE | VK_RETURN => k.done = true,
                    VIRTUAL_KEY(0x30) | VK_NUMPAD0 | VK_HOME => k.offset = 0,
                    _ => {
                        if let Some(step) = step_for_key(vk, shift) {
                            k.offset = clamp_offset(k.offset + step);
                        }
                    }
                }
            });
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((w.0 >> 16) & 0xFFFF) as i16;
            let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
            let step = step_for_wheel(delta, shift);
            if step != 0 {
                KEYS.with(|k| {
                    let mut k = k.borrow_mut();
                    k.offset = clamp_offset(k.offset + step);
                });
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            SetCursor(None);
            LRESULT(1)
        }
        WM_CLOSE => {
            KEYS.with(|k| k.borrow_mut().done = true);
            LRESULT(0)
        }
        _ => DefWindowProcW(h, msg, w, l),
    }
}

struct Sound {
    client: IAudioClient,
    render: IAudioRenderClient,
    clock: IAudioClock,
    frequency: u64,
    rate: u64,
    channels: usize,
    size: u32,
    written: u64,
}

impl Sound {
    unsafe fn open_device(device_id: &str) -> Result<Sound> {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let dev = if device_id.is_empty() {
            en.GetDefaultAudioEndpoint(eRender, eConsole)?
        } else {
            en.GetDevice(&HSTRING::from(device_id))?
        };
        let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
        let format = client.GetMixFormat()?;
        let (rate, channels) = ((*format).nSamplesPerSec as u64, (*format).nChannels as usize);
        let valid_float = is_float32_format(format);
        if channels == 0 || rate == 0 || !valid_float {
            CoTaskMemFree(Some(format as *const _));
            return Err(Error::from(E_FAIL));
        }
        let opened = client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 2_000_000, 0, format, None);
        CoTaskMemFree(Some(format as *const _));
        opened?;
        let render: IAudioRenderClient = client.GetService()?;
        let clock: IAudioClock = client.GetService()?;
        let frequency = clock.GetFrequency()?;
        let size = client.GetBufferSize()?;
        let mut s = Sound { client, render, clock, frequency, rate, channels, size, written: 0 };
        s.fill()?;
        s.client.Start()?;
        Ok(s)
    }

    fn period(&self) -> u64 {
        self.rate * PERIOD_MS / 1000
    }

    /// Mantém o som correndo em silêncio: o clique sai numa posição exata do fluxo.
    unsafe fn fill(&mut self) -> Result<()> {
        let free = self.size.saturating_sub(self.client.GetCurrentPadding()?);
        if free == 0 {
            return Ok(());
        }
        let data = self.render.GetBuffer(free)? as *mut f32;
        let out = std::slice::from_raw_parts_mut(data, free as usize * self.channels);
        let length = self.rate * CLICK_MS / 1000;
        let period = self.period().max(1);
        for (i, frame) in out.chunks_exact_mut(self.channels).enumerate() {
            let at = (self.written + i as u64) % period;
            let v = if at < length { 0.6 * (at as f32 * 2000.0 * std::f32::consts::PI / self.rate as f32).sin() } else { 0.0 };
            frame.fill(0.0);
            frame[0] = v;
            if self.channels > 1 {
                frame[1] = v;
            }
        }
        self.render.ReleaseBuffer(free, 0)?;
        self.written += free as u64;
        Ok(())
    }

    /// Instante do próximo clique, em microssegundos do relógio do sistema.
    unsafe fn next_click(&self, now_us: f64, offset_us: f64) -> Result<f64> {
        let (mut pos, mut qpc) = (0u64, 0u64);
        self.clock.GetPosition(&mut pos, Some(&mut qpc))?;
        let played = pos as f64 / self.frequency.max(1) as f64 * self.rate as f64;
        let at_us = qpc as f64 / 10.0;
        let time = |frame: f64| at_us + (frame - played) / self.rate as f64 * 1_000_000.0;
        let period = self.period().max(1) as f64;
        let mut frame = (played / period).floor() * period;
        while time(frame) + offset_us + FLASH_MS * 1000.0 < now_us {
            frame += period;
        }
        Ok(time(frame))
    }
}

fn now_us(frequency: i64) -> f64 {
    let mut c = 0i64;
    unsafe {
        let _ = QueryPerformanceCounter(&mut c);
    }
    c as f64 / frequency.max(1) as f64 * 1_000_000.0
}

struct View {
    swap: IDXGISwapChain1,
    ctx: ID3D11DeviceContext1,
    rtv: ID3D11RenderTargetView,
    back: ID3D11Texture2D,
    panel: ID3D11Texture2D,
    /// Buffer de pixels pré-alocado uma única vez (0 alocações por quadro).
    panel_px: Vec<u8>,
    canvas: Canvas,
    target: IWICBitmap,
    size: (i32, i32),
    panel_size: (u32, u32),
    shown: i32,
}

impl View {
    unsafe fn text(&mut self, offset: i32) -> Result<()> {
        self.shown = offset;
        let (w, h) = self.panel_size;
        let k = self.size.1 as f32 / 1080.0;
        let rt = &self.canvas.rt;
        rt.BeginDraw();
        rt.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 1.0 }));
        let color = rgb(0xc4c9d4);
        let accent = rgb(0x72c6ff);
        let grid_col = rgb(0x4b5568);
        let zero_col = rgb(0x56e39f);
        let full = w as f32;

        let dir = if offset < 0 {
            " (áudio adiantado)"
        } else if offset > 0 {
            " (áudio atrasado)"
        } else {
            " (alinhado)"
        };
        let off_txt = if offset == 0 { "0".to_string() } else { format!("{offset:+}") };
        let a = format!("Atraso do som: {off_txt} ms{dir}");
        let b = "Ajuste até o clarão e o clique parecerem um só. Para medir no celular, deixe em 0 ms e conte os quadros.";
        let c = "← → 5 ms · Shift + ← → 1 ms · ↑ ↓ 25 ms · Roda do mouse · 0 zera · Enter/Esc guarda e sai";

        self.canvas.text(rect(0.0, 2.0 * k, full, 32.0 * k), &a, 24.0 * k, rgb(0xeef1f7), Align::Center, Weight::Semibold);
        self.canvas.text(rect(0.0, 34.0 * k, full, 22.0 * k), b, 16.0 * k, color, Align::Center, Weight::Regular);

        // Régua de milissegundos (-300 ms .. +1000 ms) com marcações principais e cursor ao vivo.
        let bar_x = full * 0.08;
        let bar_w = full * 0.84;
        let bar_y = 74.0 * k;
        let span = (MAX_OFFSET - MIN_OFFSET) as f32;
        self.canvas.line(bar_x, bar_y, bar_x + bar_w, bar_y, grid_col, (1.5 * k).max(1.0));
        let mut tick = MIN_OFFSET;
        while tick <= MAX_OFFSET {
            let frac = (tick - MIN_OFFSET) as f32 / span;
            let tx = bar_x + frac * bar_w;
            let major = tick % 100 == 0;
            let th = if tick == 0 { 14.0 * k } else if major { 10.0 * k } else { 5.0 * k };
            let tc = if tick == 0 { zero_col } else if major { color } else { grid_col };
            self.canvas.line(tx, bar_y - th * 0.5, tx, bar_y + th * 0.5, tc, if tick == 0 { (2.0 * k).max(1.5) } else { 1.0 });
            if major && (tick == MIN_OFFSET || tick == 0 || tick == 500 || tick == MAX_OFFSET || tick % 200 == 0) {
                let lbl = if tick == 0 { "0".to_string() } else { format!("{tick:+}") };
                self.canvas.text_raw(rect(tx - 32.0 * k, bar_y + 8.0 * k, 64.0 * k, 18.0 * k), &lbl, 12.5 * k, tc, Align::Center, Weight::Regular);
            }
            tick += 25;
        }
        let cur_frac = (offset - MIN_OFFSET) as f32 / span;
        let cx = bar_x + cur_frac * bar_w;
        self.canvas.round(rect(cx - 4.0 * k, bar_y - 10.0 * k, 8.0 * k, 20.0 * k), 3.0 * k, accent);

        self.canvas.text(rect(0.0, 118.0 * k, full, 24.0 * k), c, 15.5 * k, color, Align::Center, Weight::Regular);
        rt.EndDraw(None, None)?;

        let expected_len = (w * h * 4) as usize;
        if self.panel_px.len() != expected_len {
            self.panel_px.resize(expected_len, 0);
        }
        self.target.CopyPixels(std::ptr::null(), w * 4, &mut self.panel_px)?;
        self.ctx.UpdateSubresource(&self.panel, 0, None, self.panel_px.as_ptr() as *const _, w * 4, 0);
        Ok(())
    }

    unsafe fn draw(&self, flash: bool, phase_frac: f32) -> Result<()> {
        self.ctx.ClearView(&self.rtv, &[0.0, 0.0, 0.0, 1.0], None);
        let (w, h) = self.size;
        if flash {
            let r = RECT { left: w / 4, top: h / 8, right: w * 3 / 4, bottom: h * 5 / 8 };
            self.ctx.ClearView(&self.rtv, &[1.0, 1.0, 1.0, 1.0], Some(&[r]));
        }
        // Barra de varredura de fase pura na GPU (0 alocações por quadro) para alinhamento visual contínuo.
        let bar_l = w / 4;
        let bar_r = w * 3 / 4;
        let bar_t = (h * 5 / 8) + (h / 28).max(16);
        let bar_b = bar_t + (h / 90).max(8);
        if bar_r > bar_l + 8 && bar_b < h - self.panel_size.1 as i32 - 20 {
            let track = RECT { left: bar_l, top: bar_t, right: bar_r, bottom: bar_b };
            self.ctx.ClearView(&self.rtv, &[0.12, 0.14, 0.19, 1.0], Some(&[track]));
            let cx = (bar_l + bar_r) / 2;
            let zero_mark = RECT { left: cx - 2, top: bar_t - 4, right: cx + 2, bottom: bar_b + 4 };
            self.ctx.ClearView(&self.rtv, &[0.34, 0.89, 0.62, 1.0], Some(&[zero_mark]));
            let sweep_w = ((bar_r - bar_l) / 48).max(8);
            let px = bar_l + ((bar_r - bar_l - sweep_w) as f32 * phase_frac.clamp(0.0, 1.0)) as i32;
            let cursor = RECT { left: px, top: bar_t - 2, right: px + sweep_w, bottom: bar_b + 2 };
            let col = if flash { [1.0, 1.0, 1.0, 1.0] } else { [0.45, 0.78, 1.0, 1.0] };
            self.ctx.ClearView(&self.rtv, &col, Some(&[cursor]));
        }
        let (pw, ph) = self.panel_size;
        let dst_x = (w as u32).saturating_sub(pw) / 2;
        let dst_y = (h as u32).saturating_sub(ph).saturating_sub((h as u32) / 36);
        self.ctx.CopySubresourceRegion(&self.back, 0, dst_x, dst_y, 0, &self.panel, 0, None);
        self.swap.Present(1, DXGI_PRESENT(0)).ok()
    }
}

unsafe fn open(gdi: &str) -> Result<(HWND, View)> {
    let (adapter, full) = find_output(gdi)?;
    #[cfg(debug_assertions)]
    let area = if std::env::var("PRISMA_PATTERN_SMALL").is_ok() { RECT { left: 40, top: 40, right: 680, bottom: 400 } } else { full };
    #[cfg(not(debug_assertions))]
    let area = full;
    let (w, h) = (area.right - area.left, area.bottom - area.top);
    let inst = GetModuleHandleW(None)?;
    let class = w!("PrismaSincronia");
    CLASS_REGISTERED.get_or_init(|| {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc),
            hInstance: inst.into(),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassExW(&wc) != 0
    });
    let hwnd = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, class, w!("Prisma"), WS_POPUP, area.left, area.top, w, h, None, None, Some(inst.into()), None)?;

    let mut dev = None;
    let mut ctx = None;
    D3D11CreateDevice(&adapter, D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(), D3D11_CREATE_DEVICE_FLAG(0), None, D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx))?;
    let dev: ID3D11Device = dev.ok_or(Error::from(E_FAIL))?;
    let ctx: ID3D11DeviceContext1 = ctx.ok_or(Error::from(E_FAIL))?.cast()?;
    let dxgi: IDXGIDevice = dev.cast()?;
    let factory: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
    const FORMAT: DXGI_FORMAT = DXGI_FORMAT_B8G8R8A8_UNORM;
    let desc = DXGI_SWAP_CHAIN_DESC1 {
        Width: w as u32,
        Height: h as u32,
        Format: FORMAT,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: 2,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
        ..Default::default()
    };
    let swap = factory.CreateSwapChainForHwnd(&dev, hwnd, &desc, None, None)?;
    factory.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER)?;
    let back: ID3D11Texture2D = swap.GetBuffer(0)?;
    let mut rtv = None;
    dev.CreateRenderTargetView(&back, None, Some(&mut rtv))?;

    let k = h as f32 / 1080.0;
    let (pw, ph) = (((w as f32 * 0.9) as u32).max(16), ((PANEL_H as f32 * k) as u32).clamp(32, (h as u32 / 2).max(32)));
    let tex = D3D11_TEXTURE2D_DESC {
        Width: pw,
        Height: ph,
        MipLevels: 1,
        ArraySize: 1,
        Format: FORMAT,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        ..Default::default()
    };
    let mut panel = None;
    dev.CreateTexture2D(&tex, None, Some(&mut panel))?;
    let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
    let target = wic.CreateBitmap(pw, ph, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnDemand)?;
    let props = D2D1_RENDER_TARGET_PROPERTIES {
        pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
        dpiX: 96.0,
        dpiY: 96.0,
        ..Default::default()
    };
    let rt = crate::ui::gfx::factory().CreateWicBitmapRenderTarget(&target, &props)?;
    let panel_px = vec![0u8; (pw * ph * 4) as usize];
    let view = View {
        swap,
        ctx,
        rtv: rtv.ok_or(Error::from(E_FAIL))?,
        back,
        panel: panel.ok_or(Error::from(E_FAIL))?,
        panel_px,
        canvas: Canvas::new(rt.cast()?),
        target,
        size: (w, h),
        panel_size: (pw, ph),
        shown: i32::MIN,
    };
    Ok((hwnd, view))
}

unsafe fn is_float32_format(fmt: *const WAVEFORMATEX) -> bool {
    use windows::Win32::Media::KernelStreaming::WAVE_FORMAT_EXTENSIBLE;
    use windows::Win32::Media::Multimedia::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
    if fmt.is_null() {
        return false;
    }
    let tag = (*fmt).wFormatTag;
    let bits = (*fmt).wBitsPerSample;
    if tag == 0x0003 && bits == 32 {
        return true;
    }
    if tag == WAVE_FORMAT_EXTENSIBLE as u16 && bits == 32 && (*fmt).cbSize >= 22 {
        let sub = std::ptr::addr_of!((*(fmt as *const WAVEFORMATEXTENSIBLE)).SubFormat).read_unaligned();
        return sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
    }
    false
}

struct HwndGuard(HWND);
impl Drop for HwndGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

unsafe fn measure(gdi: &str, device_id: &str, hz: f32) -> Result<i32> {
    KEYS.with(|k| *k.borrow_mut() = Keys { offset: 0, done: false });
    let (hwnd, mut view) = open(gdi)?;
    let _hwnd_guard = HwndGuard(hwnd);
    let mut sound = Sound::open_device(device_id)?;
    let _ = ShowWindow(hwnd, SW_SHOW);
    let _ = SetForegroundWindow(hwnd);
    let _ = SetFocus(Some(hwnd));
    let mut frequency = 0i64;
    QueryPerformanceFrequency(&mut frequency)?;
    let frame_us = 1_000_000.0 / hz.max(30.0) as f64;
    let period_us = PERIOD_MS as f64 * 1000.0;
    loop {
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let (offset, done) = KEYS.with(|k| {
            let k = k.borrow();
            (k.offset, k.done)
        });
        if done {
            break;
        }
        if view.shown != offset {
            view.text(offset)?;
        }
        sound.fill()?;
        let now = now_us(frequency);
        // O quadro desenhado agora só aparece no próximo ciclo da tela.
        let shown_at = now + frame_us;
        let offset_us = offset as f64 * 1000.0;
        let start = sound.next_click(shown_at, offset_us)? + offset_us;
        let flash = shown_at >= start && shown_at < start + FLASH_MS * 1000.0;
        // Fase normalizada [0..1] centrada em 0.5 no instante exato do clarão/clique.
        let dt = shown_at - start;
        let phase = (0.5 + (dt / period_us)).rem_euclid(1.0) as f32;
        view.draw(flash, phase)?;
    }
    let _ = sound.client.Stop();
    Ok(KEYS.with(|k| k.borrow().offset))
}

/// Mede em segundo plano na saída padrão e guarda o resultado com o formato de som usado.
pub fn run(shared: Shared, gdi: String, format: String, hz: f32, window: isize) {
    run_for_device(shared, gdi, String::new(), format, hz, window);
}

/// Mede em segundo plano mirando uma saída de áudio específica (`device_id` vazio = padrão).
pub fn run_for_device(shared: Shared, gdi: String, device_id: String, format: String, hz: f32, window: isize) {
    {
        let mut s = shared.lock().unwrap();
        s.running = true;
        s.failed = false;
    }
    let _ = std::thread::Builder::new().name("sincronia".into()).spawn(move || unsafe {
        let com_ok = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let result = measure(&gdi, &device_id, hz);
        if com_ok {
            CoUninitialize();
        }
        let mut s = shared.lock().unwrap();
        s.running = false;
        #[cfg(debug_assertions)]
        if let Err(e) = &result {
            let _ = std::fs::write(std::env::temp_dir().join("prisma_sincronia.txt"), format!("{e:?}"));
        }
        match result {
            Ok(ms) => {
                s.results.retain(|r| r.0 != format);
                s.results.push((format, ms));
            }
            Err(_) => s.failed = true,
        }
        drop(s);
        let _ = InvalidateRect(Some(HWND(window as *mut _)), None, false);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offset_respeita_intervalo_menos_300_a_mais_1000() {
        assert_eq!(clamp_offset(-500), -300);
        assert_eq!(clamp_offset(-300), -300);
        assert_eq!(clamp_offset(0), 0);
        assert_eq!(clamp_offset(1000), 1000);
        assert_eq!(clamp_offset(1500), 1000);
    }

    #[test]
    fn passos_fino_e_grosso_teclado_e_roda() {
        assert_eq!(step_for_key(VK_LEFT, false), Some(-5));
        assert_eq!(step_for_key(VK_RIGHT, false), Some(5));
        assert_eq!(step_for_key(VK_LEFT, true), Some(-1));
        assert_eq!(step_for_key(VK_RIGHT, true), Some(1));
        assert_eq!(step_for_key(VK_DOWN, false), Some(-25));
        assert_eq!(step_for_key(VK_UP, false), Some(25));
        assert_eq!(step_for_key(VK_DOWN, true), Some(-5));
        assert_eq!(step_for_key(VK_UP, true), Some(5));
        assert_eq!(step_for_key(VK_SPACE, false), None);

        assert_eq!(step_for_wheel(120, false), 5);
        assert_eq!(step_for_wheel(-120, false), -5);
        assert_eq!(step_for_wheel(120, true), 1);
        assert_eq!(step_for_wheel(-120, true), -1);
        assert_eq!(step_for_wheel(30, true), 1);
        assert_eq!(step_for_wheel(-30, false), -5);
        assert_eq!(step_for_wheel(0, false), 0);
    }
}

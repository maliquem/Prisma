//! Direct2D 1.1 + Direct3D 11 BGRA + DirectComposition premultiplied-alpha rendering surface,
//! graceful `UpdateLayeredWindow` DIB fallback, GPU `Trim()` for Game Focus Freeze,
//! Per-Monitor DPI V2 + DWM / `SetWindowCompositionAttribute` backdrop controller,
//! and material-aware Direct2D chrome helpers.

use std::ffi::c_void;
use std::sync::OnceLock;

use windows::core::{s, w, BOOL, Interface};
use windows::Win32::Foundation::{
    COLORREF, D2DERR_RECREATE_TARGET, HWND, POINT, RECT, SIZE,
};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap1, ID2D1DCRenderTarget, ID2D1Device, ID2D1DeviceContext,
    ID2D1Factory1, ID2D1RenderTarget, D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET,
    D2D1_BITMAP_PROPERTIES1, D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_SOFTWARE,
};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_10_0,
    D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMSBT_MAINWINDOW, DWMSBT_NONE, DWMSBT_TRANSIENTWINDOW,
    DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_DONOTROUND, DWMWCP_ROUND, DWMWCP_ROUNDSMALL,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_UNKNOWN,
    DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIDevice3, IDXGIFactory2, IDXGISurface, IDXGISwapChain1,
    DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET, DXGI_PRESENT, DXGI_SCALING_STRETCH,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
    DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, InvalidateRect, SelectObject,
    AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS,
    HBITMAP, HDC, HGDIOBJ,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::UI::HiDpi::{
    GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowLongW, SetWindowLongW, UpdateLayeredWindow, GWL_EXSTYLE, ULW_ALPHA, WS_EX_LAYERED,
    WS_EX_NOREDIRECTIONBITMAP,
};

use super::theme::{ResolvedShellPalette, ShellMaterial, MAX_BLUR_PX};
use crate::ui::gfx::{factory as d2d_shared_factory, rect, Canvas, Color, Rect};

const WCA_ACCENT_POLICY: u32 = 19;
const ACCENT_DISABLED: u32 = 0;
const ACCENT_ENABLE_BLURBEHIND: u32 = 3;
const ACCENT_ENABLE_ACRYLICBLURBEHIND: u32 = 4;

#[repr(C)]
struct DwmMargins {
    cx_left_width: i32,
    cx_right_width: i32,
    cy_top_height: i32,
    cy_bottom_height: i32,
}

#[link(name = "dwmapi")]
extern "system" {
    fn DwmExtendFrameIntoClientArea(hwnd: HWND, p_mar_inset: *const DwmMargins) -> windows::core::HRESULT;
}

#[repr(C)]
struct AccentPolicy {
    accent_state: u32,
    accent_flags: u32,
    gradient_color: u32, // 0xAABBGGRR
    animation_id: u32,
}

#[repr(C)]
struct WindowCompositionAttribData {
    attrib: u32,
    pv_data: *mut c_void,
    cb_data: usize,
}

type SetWindowCompositionAttributeFn =
    unsafe extern "system" fn(HWND, *mut WindowCompositionAttribData) -> BOOL;

fn set_window_composition_attribute_fn() -> Option<SetWindowCompositionAttributeFn> {
    static FN: OnceLock<Option<SetWindowCompositionAttributeFn>> = OnceLock::new();
    *FN.get_or_init(|| unsafe {
        let user32 = GetModuleHandleW(w!("user32.dll")).ok()?;
        let proc = GetProcAddress(user32, s!("SetWindowCompositionAttribute"))?;
        Some(std::mem::transmute::<unsafe extern "system" fn() -> isize, SetWindowCompositionAttributeFn>(proc))
    })
}

/// Enables Per-Monitor DPI Awareness V2 for the current process.
pub fn enable_per_monitor_dpi_v2() -> bool {
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).is_ok() }
}

/// Queries the Per-Monitor V2 DPI for `hwnd`, defaulting to 96 if unavailable.
pub fn window_dpi(hwnd: HWND) -> u32 {
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi >= 96 { dpi } else { 96 }
}

/// Computes the small DWM Acrylic tint alpha (`[1/255, 0.18]`) used under the Direct2D layer
/// when `blur_px > 0`. Coordinated with `d2d_surface_alpha()` so total composited translucency
/// matches the user's `0.35..=1.0` opacity slider linearly without double-darkening.
#[inline]
pub fn dwm_tint_alpha(opacity: f32, blur_px: u8) -> f32 {
    if blur_px == 0 {
        return 0.0;
    }
    let op = if opacity.is_finite() { opacity.clamp(0.35, 1.0) } else { 0.92 };
    let blur_scale = 1.0 - (blur_px.min(MAX_BLUR_PX) as f32 / (MAX_BLUR_PX as f32 * 2.0));
    (op * 0.16 * blur_scale).clamp(1.0 / 255.0, 0.18)
}

/// Computes the exact Direct2D surface fill alpha so `Over(d2d, dwm_tint) == opacity` when
/// DWM Acrylic blur is active (`blur_px > 0`), preventing double-composited opacity inflation.
#[inline]
pub fn d2d_surface_alpha(opacity: f32, blur_px: u8) -> f32 {
    let op = if opacity.is_finite() { opacity.clamp(0.35, 1.0) } else { 0.92 };
    if blur_px == 0 {
        return op;
    }
    let a_dwm = dwm_tint_alpha(op, blur_px);
    ((op - a_dwm) / (1.0 - a_dwm)).clamp(0.0, 1.0)
}

/// Encodes an OKLCH-derived surface RGB + opacity + blur radius into the **straight** (non-premultiplied)
/// `0xAABBGGRR` gradient value expected by `ACCENT_POLICY.GradientColor`.
///
/// Guarantees `AA >= 1` when blur is active so Windows 11 DWM never silently disables Acrylic.
pub fn encode_accent_abgr(surface_rgb: u32, opacity: f32, blur_px: u8) -> u32 {
    let r = (surface_rgb >> 16) & 0xFF;
    let g = (surface_rgb >> 8) & 0xFF;
    let b = surface_rgb & 0xFF;
    let eff_a = dwm_tint_alpha(opacity, blur_px.max(1));
    let a_u8 = ((eff_a * 255.0).round() as u32).clamp(1, 254);
    (a_u8 << 24) | (b << 16) | (g << 8) | r
}

/// Probes whether Direct3D 11 (Hardware or WARP) + Direct2D 1.1 + DirectComposition can initialize
/// on this system, allowing callers to choose `WS_EX_NOREDIRECTIONBITMAP` vs `WS_EX_LAYERED`
/// upfront before `CreateWindowExW`.
pub fn probe_direct_composition_available() -> bool {
    let d3d = create_d3d11_device(D3D_DRIVER_TYPE_HARDWARE)
        .or_else(|_| create_d3d11_device(D3D_DRIVER_TYPE_WARP));
    let Ok(d3d) = d3d else { return false };
    let Ok(dxgi) = d3d.cast::<IDXGIDevice>() else { return false };
    let Ok(factory) = (unsafe { D2D1CreateFactory::<ID2D1Factory1>(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) }) else {
        return false;
    };
    if unsafe { factory.CreateDevice(&dxgi) }.is_err() {
        return false;
    }
    unsafe { DCompositionCreateDevice::<_, IDCompositionDevice>(&dxgi) }.is_ok()
}

/// Configures DWM rounded corners, immersive dark mode, and **mutually exclusive**
/// `SetWindowCompositionAttribute` (`WCA_ACCENT_POLICY`) OR `DWMWA_SYSTEMBACKDROP_TYPE` backdrop.
///
/// When `frozen` is true (Game Focus Freeze) or `blur_px == 0`, DWM blur is disabled cleanly.
pub fn apply_window_backdrop(
    hwnd: HWND,
    palette: &ResolvedShellPalette,
    corner_radius_dip: u16,
    frozen: bool,
) {
    let dark = BOOL(if palette.is_dark { 1 } else { 0 });
    let corner_pref = if corner_radius_dip == 0 {
        DWMWCP_DONOTROUND
    } else if corner_radius_dip <= 6 {
        DWMWCP_ROUNDSMALL
    } else {
        DWMWCP_ROUND
    };

    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark as *const BOOL).cast(),
            std::mem::size_of::<BOOL>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            std::ptr::from_ref(&corner_pref).cast(),
            std::mem::size_of_val(&corner_pref) as u32,
        );
    }

    let use_blur = !frozen && palette.blur_px > 0;
    if !use_blur {
        let none = DWMSBT_NONE;
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                std::ptr::from_ref(&none).cast(),
                std::mem::size_of_val(&none) as u32,
            );
        }
        if let Some(set_wca) = set_window_composition_attribute_fn() {
            let mut policy = AccentPolicy {
                accent_state: ACCENT_DISABLED,
                accent_flags: 0,
                gradient_color: 0,
                animation_id: 0,
            };
            let mut data = WindowCompositionAttribData {
                attrib: WCA_ACCENT_POLICY,
                pv_data: (&mut policy as *mut AccentPolicy).cast(),
                cb_data: std::mem::size_of::<AccentPolicy>(),
            };
            unsafe {
                let _ = set_wca(hwnd, &mut data);
            }
        }
        return;
    }

    // Primary path: custom-tinted WCA_ACCENT_POLICY with DWMWA_SYSTEMBACKDROP_TYPE = NONE
    // so the two DWM backdrop engines never conflict on Windows 11.
    let mut wca_applied = false;
    if let Some(set_wca) = set_window_composition_attribute_fn() {
        let none = DWMSBT_NONE;
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                std::ptr::from_ref(&none).cast(),
                std::mem::size_of_val(&none) as u32,
            );
        }
        let state = if palette.blur_px >= 8 || palette.material == ShellMaterial::LiquidGlass {
            ACCENT_ENABLE_ACRYLICBLURBEHIND
        } else {
            ACCENT_ENABLE_BLURBEHIND
        };
        let mut policy = AccentPolicy {
            accent_state: state,
            accent_flags: 0,
            gradient_color: encode_accent_abgr(palette.surface_rgb, palette.opacity, palette.blur_px),
            animation_id: 0,
        };
        let mut data = WindowCompositionAttribData {
            attrib: WCA_ACCENT_POLICY,
            pv_data: (&mut policy as *mut AccentPolicy).cast(),
            cb_data: std::mem::size_of::<AccentPolicy>(),
        };
        wca_applied = unsafe { set_wca(hwnd, &mut data).as_bool() };
    }

    // Fallback path: Windows 11 system backdrop (Mica/Acrylic) + extended glass frame.
    if !wca_applied {
        let backdrop_type = if palette.material == ShellMaterial::LiquidGlass {
            DWMSBT_TRANSIENTWINDOW
        } else {
            DWMSBT_MAINWINDOW
        };
        let full_frame = DwmMargins {
            cx_left_width: -1,
            cx_right_width: -1,
            cy_top_height: -1,
            cy_bottom_height: -1,
        };
        unsafe {
            let _ = DwmExtendFrameIntoClientArea(hwnd, &full_frame);
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                std::ptr::from_ref(&backdrop_type).cast(),
                std::mem::size_of_val(&backdrop_type) as u32,
            );
        }
    }
}

/// Active rendering backend reported for diagnostics and tests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceBackendKind {
    DirectCompositionHardware,
    DirectCompositionWarp,
    LayeredDibFallback,
}

/// Per-frame logical dimensions and DPI passed into draw closures.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShellFrameCtx {
    pub width_dip: f32,
    pub height_dip: f32,
    pub width_px: u32,
    pub height_px: u32,
    pub dpi: u32,
}

struct DcompBackend {
    _d3d_device: ID3D11Device,
    dxgi_device: IDXGIDevice,
    _d2d_factory: ID2D1Factory1,
    _d2d_device: ID2D1Device,
    d2d_ctx: ID2D1DeviceContext,
    canvas: Canvas,
    dcomp_device: IDCompositionDevice,
    _dcomp_target: IDCompositionTarget,
    dcomp_visual: IDCompositionVisual,
    swap_chain: Option<IDXGISwapChain1>,
    target_bitmap: Option<ID2D1Bitmap1>,
    is_warp: bool,
}

impl DcompBackend {
    fn try_create(hwnd: HWND, width_px: u32, height_px: u32, dpi: u32) -> windows::core::Result<Self> {
        let (d3d_device, is_warp) = match create_d3d11_device(D3D_DRIVER_TYPE_HARDWARE) {
            Ok(dev) => (dev, false),
            Err(_) => (create_d3d11_device(D3D_DRIVER_TYPE_WARP)?, true),
        };
        let dxgi_device: IDXGIDevice = d3d_device.cast()?;
        let d2d_factory: ID2D1Factory1 =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        let d2d_device = unsafe { d2d_factory.CreateDevice(&dxgi_device)? };
        let d2d_ctx = unsafe { d2d_device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)? };
        let rt: ID2D1RenderTarget = d2d_ctx.cast()?;
        // Pre-verify brush/factory creation before calling `Canvas::new` so mid-init device loss
        // degrades cleanly via `Err` instead of panicking inside `Canvas::new`.
        let probe_color = windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: 1.0,
        };
        let _ = unsafe { rt.CreateSolidColorBrush(&probe_color, None)? };
        let _ = unsafe { rt.GetFactory()? };
        let canvas = Canvas::new(rt);

        let dcomp_device: IDCompositionDevice = unsafe { DCompositionCreateDevice(&dxgi_device)? };
        let dcomp_target = unsafe { dcomp_device.CreateTargetForHwnd(hwnd, true)? };
        let dcomp_visual = unsafe { dcomp_device.CreateVisual()? };
        unsafe {
            dcomp_target.SetRoot(&dcomp_visual)?;
        }

        let mut backend = Self {
            _d3d_device: d3d_device,
            dxgi_device,
            _d2d_factory: d2d_factory,
            _d2d_device: d2d_device,
            d2d_ctx,
            canvas,
            dcomp_device,
            _dcomp_target: dcomp_target,
            dcomp_visual,
            swap_chain: None,
            target_bitmap: None,
            is_warp,
        };
        backend.ensure_swap_chain(width_px.max(1), height_px.max(1), dpi)?;
        Ok(backend)
    }

    fn ensure_swap_chain(&mut self, width_px: u32, height_px: u32, dpi: u32) -> windows::core::Result<()> {
        let w = width_px.max(1);
        let h = height_px.max(1);
        let dpi_f = dpi.max(96) as f32;

        if self.swap_chain.is_none() {
            let adapter = unsafe { self.dxgi_device.GetAdapter()? };
            let dxgi_factory: IDXGIFactory2 = unsafe { adapter.GetParent()? };
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: w,
                Height: h,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                Stereo: BOOL(0),
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                Flags: 0,
            };
            let sc = unsafe { dxgi_factory.CreateSwapChainForComposition(&self.dxgi_device, &desc, None)? };
            unsafe {
                self.dcomp_visual.SetContent(&sc)?;
                self.dcomp_device.Commit()?;
            }
            self.swap_chain = Some(sc);
            self.bind_backbuffer(dpi_f)?;
        } else if self.target_bitmap.is_none() {
            self.bind_backbuffer(dpi_f)?;
        }
        Ok(())
    }

    fn bind_backbuffer(&mut self, dpi: f32) -> windows::core::Result<()> {
        let Some(sc) = &self.swap_chain else {
            return Ok(());
        };
        let surface: IDXGISurface = unsafe { sc.GetBuffer(0)? };
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: dpi,
            dpiY: dpi,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            ..Default::default()
        };
        let bmp = unsafe { self.d2d_ctx.CreateBitmapFromDxgiSurface(&surface, Some(&props))? };
        unsafe {
            self.d2d_ctx.SetDpi(dpi, dpi);
            self.d2d_ctx.SetTarget(&bmp);
        }
        self.target_bitmap = Some(bmp);
        Ok(())
    }

    fn resize(&mut self, width_px: u32, height_px: u32, dpi: u32) -> windows::core::Result<()> {
        let w = width_px.max(1);
        let h = height_px.max(1);
        let dpi_f = dpi.max(96) as f32;
        unsafe {
            self.d2d_ctx.SetTarget(None);
        }
        self.target_bitmap = None;

        if let Some(sc) = &self.swap_chain {
            unsafe {
                sc.ResizeBuffers(0, w, h, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0))?;
            }
            self.bind_backbuffer(dpi_f)?;
        } else {
            self.ensure_swap_chain(w, h, dpi)?;
        }
        Ok(())
    }

    fn paint(
        &mut self,
        ctx: &ShellFrameCtx,
        draw: &mut impl FnMut(&Canvas, &ShellFrameCtx),
    ) -> windows::core::Result<()> {
        self.ensure_swap_chain(ctx.width_px, ctx.height_px, ctx.dpi)?;
        unsafe {
            self.d2d_ctx.BeginDraw();
            self.canvas.clear(Color { r: 0.0, g: 0.0, b: 0.0, a: 0.0 });
        }
        draw(&self.canvas, ctx);
        let end = unsafe { self.d2d_ctx.EndDraw(None, None) };
        end?;
        if let Some(sc) = &self.swap_chain {
            unsafe {
                sc.Present(0, DXGI_PRESENT(0)).ok()?;
                self.dcomp_device.Commit()?;
            }
        }
        Ok(())
    }

    fn trim(&mut self) {
        unsafe {
            self.d2d_ctx.SetTarget(None);
        }
        self.target_bitmap = None;
        if self.swap_chain.take().is_some() {
            unsafe {
                let _ = self.dcomp_visual.SetContent(None);
                let _ = self.dcomp_device.Commit();
            }
        }
        if let Ok(dxgi3) = self.dxgi_device.cast::<IDXGIDevice3>() {
            unsafe {
                dxgi3.Trim();
            }
        }
    }
}

fn create_d3d11_device(driver: D3D_DRIVER_TYPE) -> windows::core::Result<ID3D11Device> {
    let levels = [
        D3D_FEATURE_LEVEL_11_1,
        D3D_FEATURE_LEVEL_11_0,
        D3D_FEATURE_LEVEL_10_1,
        D3D_FEATURE_LEVEL_10_0,
    ];
    let mut device: Option<ID3D11Device> = None;
    unsafe {
        D3D11CreateDevice(
            None,
            driver,
            Default::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )?;
    }
    device.ok_or_else(|| windows::core::Error::from(DXGI_ERROR_DEVICE_REMOVED))
}

struct LayeredDibBackend {
    mem_dc: HDC,
    dib: HBITMAP,
    old_obj: HGDIOBJ,
    dc_rt: Option<ID2D1DCRenderTarget>,
    canvas: Option<Canvas>,
    size_px: (u32, u32),
    dpi: u32,
}

impl LayeredDibBackend {
    fn new(hwnd: HWND) -> Self {
        unsafe {
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE);
            if (ex & (WS_EX_LAYERED.0 as i32)) == 0 {
                let _ = SetWindowLongW(hwnd, GWL_EXSTYLE, ex | (WS_EX_LAYERED.0 as i32));
            }
        }
        Self {
            mem_dc: unsafe { CreateCompatibleDC(None) },
            dib: HBITMAP::default(),
            old_obj: HGDIOBJ::default(),
            dc_rt: None,
            canvas: None,
            size_px: (0, 0),
            dpi: 96,
        }
    }

    fn ensure(&mut self, width_px: u32, height_px: u32, dpi: u32) -> bool {
        if self.mem_dc.is_invalid() {
            return false;
        }
        let w = width_px.max(1);
        let h = height_px.max(1);
        let dpi = dpi.max(96);
        if self.size_px == (w, h) && self.dc_rt.is_some() {
            if self.dpi != dpi {
                self.dpi = dpi;
                if let Some(rt) = &self.dc_rt {
                    unsafe { rt.SetDpi(dpi as f32, dpi as f32) };
                }
            }
            return true;
        }
        self.release_buffers();
        unsafe {
            let bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w as i32,
                    biHeight: -(h as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let Ok(dib) = CreateDIBSection(None, &bi, DIB_RGB_COLORS, &mut bits, None, 0) else {
                return false;
            };
            self.old_obj = SelectObject(self.mem_dc, dib.into());
            self.dib = dib;
            self.size_px = (w, h);
            self.dpi = dpi;

            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: dpi as f32,
                dpiY: dpi as f32,
                ..Default::default()
            };
            let Ok(rt) = d2d_shared_factory().CreateDCRenderTarget(&props) else {
                self.release_buffers();
                return false;
            };
            let bounds = RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 };
            if rt.BindDC(self.mem_dc, &bounds).is_err() {
                self.release_buffers();
                return false;
            }
            let Ok(base) = rt.cast::<ID2D1RenderTarget>() else {
                self.release_buffers();
                return false;
            };
            self.canvas = Some(Canvas::new(base));
            self.dc_rt = Some(rt);
        }
        true
    }

    fn paint(
        &mut self,
        hwnd: HWND,
        ctx: &ShellFrameCtx,
        draw: &mut impl FnMut(&Canvas, &ShellFrameCtx),
    ) -> bool {
        if !self.ensure(ctx.width_px, ctx.height_px, ctx.dpi) {
            return false;
        }
        let (Some(rt), Some(canvas)) = (&self.dc_rt, &self.canvas) else {
            return false;
        };
        unsafe {
            rt.BeginDraw();
            canvas.clear(Color { r: 0.0, g: 0.0, b: 0.0, a: 0.0 });
        }
        draw(canvas, ctx);
        if unsafe { rt.EndDraw(None, None) }.is_err() {
            return false;
        }
        let sz = SIZE { cx: ctx.width_px as i32, cy: ctx.height_px as i32 };
        let src_pt = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            UpdateLayeredWindow(
                hwnd,
                None,
                None,
                Some(&sz),
                Some(self.mem_dc),
                Some(&src_pt),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
            .is_ok()
        }
    }

    fn release_buffers(&mut self) {
        self.canvas = None;
        self.dc_rt = None;
        if !self.dib.is_invalid() {
            unsafe {
                SelectObject(self.mem_dc, self.old_obj);
                let _ = DeleteObject(self.dib.into());
            }
            self.dib = HBITMAP::default();
            self.old_obj = HGDIOBJ::default();
        }
        self.size_px = (0, 0);
    }
}

impl Drop for LayeredDibBackend {
    fn drop(&mut self) {
        self.release_buffers();
        if !self.mem_dc.is_invalid() {
            unsafe {
                let _ = DeleteDC(self.mem_dc);
            }
        }
    }
}

enum SurfaceBackend {
    Dcomp(Box<DcompBackend>),
    Layered(LayeredDibBackend),
}

/// Unified Direct2D + DirectComposition surface (with automatic `UpdateLayeredWindow` DIB fallback,
/// `VisualHasher` dirty-check skipping unchanged frames at 0.0% CPU/GPU, and `IDXGIDevice3::Trim()`
/// for zero wasted VRAM during hide or Game Focus Freeze).
pub struct ShellSurface {
    hwnd: HWND,
    backend: Option<SurfaceBackend>,
    width_px: u32,
    height_px: u32,
    dpi: u32,
    last_hash: Option<u64>,
    frozen: bool,
    trimmed: bool,
}

impl ShellSurface {
    /// Creates a hardware DirectComposition surface for `hwnd`, transparently falling back to
    /// WARP DirectComposition and finally to a premultiplied DIB + `UpdateLayeredWindow` surface
    /// (on HWNDs without `WS_EX_NOREDIRECTIONBITMAP`).
    pub fn new(hwnd: HWND, width_px: u32, height_px: u32) -> Self {
        let dpi = window_dpi(hwnd);
        let w = width_px.max(1);
        let h = height_px.max(1);
        let backend = match DcompBackend::try_create(hwnd, w, h, dpi) {
            Ok(dcomp) => Some(SurfaceBackend::Dcomp(Box::new(dcomp))),
            Err(_) => Some(SurfaceBackend::Layered(LayeredDibBackend::new(hwnd))),
        };
        Self {
            hwnd,
            backend,
            width_px: w,
            height_px: h,
            dpi,
            last_hash: None,
            frozen: false,
            trimmed: false,
        }
    }

    /// Explicitly constructs the premultiplied DIB + `UpdateLayeredWindow` fallback backend.
    /// Caller's `hwnd` must NOT carry `WS_EX_NOREDIRECTIONBITMAP`.
    #[allow(dead_code)]
    pub fn new_layered(hwnd: HWND, width_px: u32, height_px: u32) -> Self {
        Self {
            hwnd,
            backend: Some(SurfaceBackend::Layered(LayeredDibBackend::new(hwnd))),
            width_px: width_px.max(1),
            height_px: height_px.max(1),
            dpi: window_dpi(hwnd),
            last_hash: None,
            frozen: false,
            trimmed: false,
        }
    }

    #[allow(dead_code)]
    pub fn backend_kind(&self) -> SurfaceBackendKind {
        match &self.backend {
            Some(SurfaceBackend::Dcomp(d)) if d.is_warp => SurfaceBackendKind::DirectCompositionWarp,
            Some(SurfaceBackend::Dcomp(_)) => SurfaceBackendKind::DirectCompositionHardware,
            Some(SurfaceBackend::Layered(_)) | None => SurfaceBackendKind::LayeredDibFallback,
        }
    }

    #[allow(dead_code)]
    pub fn is_frozen(&self) -> bool {
        self.frozen
    }

    #[allow(dead_code)]
    pub fn is_trimmed(&self) -> bool {
        self.trimmed
    }

    pub fn dpi(&self) -> u32 {
        self.dpi
    }

    pub fn invalidate(&mut self) {
        self.last_hash = None;
    }

    /// Enables or disables Game Focus Freeze (0.0% CPU/GPU + immediate VRAM trim when frozen).
    #[allow(dead_code)]
    pub fn set_frozen(&mut self, frozen: bool) {
        if self.frozen == frozen {
            return;
        }
        self.frozen = frozen;
        if frozen {
            self.trim_gpu();
        } else {
            self.invalidate();
        }
    }

    /// Releases swapchain/DIB backbuffers and calls `IDXGIDevice3::Trim()` (`0` wasted VRAM).
    pub fn trim_gpu(&mut self) {
        match &mut self.backend {
            Some(SurfaceBackend::Dcomp(d)) => d.trim(),
            Some(SurfaceBackend::Layered(l)) => l.release_buffers(),
            None => {}
        }
        self.trimmed = true;
        self.last_hash = None;
    }

    /// Resizes the surface and updates its Per-Monitor V2 DPI.
    pub fn resize(&mut self, width_px: u32, height_px: u32, dpi: u32) {
        let w = width_px.max(1);
        let h = height_px.max(1);
        let dpi = dpi.max(96);
        if self.width_px == w && self.height_px == h && self.dpi == dpi && !self.trimmed {
            return;
        }
        self.width_px = w;
        self.height_px = h;
        self.dpi = dpi;
        self.last_hash = None;

        if self.frozen {
            return;
        }
        let err = match &mut self.backend {
            Some(SurfaceBackend::Dcomp(d)) => d.resize(w, h, dpi).err(),
            _ => None,
        };
        if let Some(err) = err {
            self.recover_or_fallback(err);
        } else if matches!(self.backend, Some(SurfaceBackend::Dcomp(_))) {
            self.trimmed = false;
        }
    }

    /// Renders only if `state_hash` changed since the last presented frame (and surface is not frozen).
    /// Automatically recovers once from device-lost (`D2DERR_RECREATE_TARGET` / TDR) by dropping the
    /// old `IDCompositionTarget` before recreating DirectComposition and retrying the draw closure.
    pub fn paint_if_dirty(
        &mut self,
        state_hash: u64,
        mut draw: impl FnMut(&Canvas, &ShellFrameCtx),
    ) -> bool {
        if self.frozen {
            return false;
        }
        if !self.trimmed && self.last_hash == Some(state_hash) {
            return false;
        }

        let scale = self.dpi.max(96) as f32 / 96.0;
        let ctx = ShellFrameCtx {
            width_dip: self.width_px as f32 / scale,
            height_dip: self.height_px as f32 / scale,
            width_px: self.width_px,
            height_px: self.height_px,
            dpi: self.dpi,
        };

        for attempt in 0..2 {
            let outcome = match &mut self.backend {
                Some(SurfaceBackend::Dcomp(d)) => match d.paint(&ctx, &mut draw) {
                    Ok(()) => Ok(true),
                    Err(e) => Err(e),
                },
                Some(SurfaceBackend::Layered(l)) => Ok(l.paint(self.hwnd, &ctx, &mut draw)),
                None => Ok(false),
            };
            match outcome {
                Ok(true) => {
                    self.trimmed = false;
                    self.last_hash = Some(state_hash);
                    return true;
                }
                Ok(false) => {
                    unsafe {
                        let _ = InvalidateRect(Some(self.hwnd), None, false);
                    }
                    return false;
                }
                Err(err) if attempt == 0 => {
                    self.recover_or_fallback(err);
                }
                Err(_) => {
                    unsafe {
                        let _ = InvalidateRect(Some(self.hwnd), None, false);
                    }
                    return false;
                }
            }
        }
        false
    }

    fn recover_or_fallback(&mut self, err: windows::core::Error) {
        let code = err.code();
        let is_device_lost = code == D2DERR_RECREATE_TARGET
            || code == DXGI_ERROR_DEVICE_REMOVED
            || code == DXGI_ERROR_DEVICE_RESET;
        // CRITICAL: drop old DcompBackend (and its topmost IDCompositionTarget) BEFORE calling
        // `CreateTargetForHwnd`, otherwise Windows fails with DCOMPOSITION_ERROR_WINDOW_ALREADY_COMPOSED.
        self.backend = None;
        if is_device_lost {
            if let Ok(recreated) = DcompBackend::try_create(self.hwnd, self.width_px, self.height_px, self.dpi) {
                self.backend = Some(SurfaceBackend::Dcomp(Box::new(recreated)));
                self.trimmed = false;
                self.last_hash = None;
                return;
            }
        }
        let ex = unsafe { GetWindowLongW(self.hwnd, GWL_EXSTYLE) };
        if (ex & (WS_EX_NOREDIRECTIONBITMAP.0 as i32)) == 0 {
            self.backend = Some(SurfaceBackend::Layered(LayeredDibBackend::new(self.hwnd)));
        }
        self.trimmed = false;
        self.last_hash = None;
    }
}

/// Material-aware Direct2D chrome renderer shared by Prisma Bar, Flyouts, and Prisma Files.
///
/// - `LiquidGlass`: translucent OKLCH base + vertical inner refraction wash + top-lit `1 px` specular rim.
/// - `ObsidianMatte` / `Graphite` / `Abyssal` / `EditorialLight` / `CompactClassic`: crisp `1 px` matte border
///   and calibrated elevation sheen.
pub fn draw_shell_chrome(
    canvas: &Canvas,
    bounds: Rect,
    palette: &ResolvedShellPalette,
    corner_radius_dip: f32,
) {
    let r = corner_radius_dip.max(0.0);
    // 1. Base translucent surface fill calibrated against DWM Acrylic tint so total opacity matches `palette.opacity`.
    let fill_alpha = d2d_surface_alpha(palette.opacity, palette.blur_px);
    canvas.round(bounds, r, palette.surface.alpha(fill_alpha));

    // 2. Material-specific lighting and refraction pass.
    match palette.material {
        ShellMaterial::LiquidGlass => {
            let top_wash = if palette.is_dark {
                Color { r: 1.0, g: 1.0, b: 1.0, a: 0.10 }
            } else {
                Color { r: 1.0, g: 1.0, b: 1.0, a: 0.28 }
            };
            let bottom_wash = if palette.is_dark {
                Color { r: 0.0, g: 0.0, b: 0.0, a: 0.14 }
            } else {
                Color { r: 0.0, g: 0.0, b: 0.0, a: 0.04 }
            };
            canvas.round_grad_v(bounds.inset(0.5), (r - 0.5).max(0.0), top_wash, bottom_wash);

            // Top-lit 1 px specular highlight bar along the inner upper edge.
            let sheen_inset = (r * 0.75).max(4.0);
            if bounds.w > sheen_inset * 2.0 + 4.0 {
                canvas.line(
                    bounds.x + sheen_inset,
                    bounds.y + 1.0,
                    bounds.right() - sheen_inset,
                    bounds.y + 1.0,
                    palette.specular_rim,
                    1.0,
                );
            }
            // Outer glass rim.
            canvas.round_line(bounds, r, palette.border, 1.0);
        }
        ShellMaterial::Abyssal => {
            let top_tint = palette.accent.alpha(0.06);
            let bottom_tint = Color { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };
            canvas.round_grad_v(bounds.inset(0.5), (r - 0.5).max(0.0), top_tint, bottom_tint);
            canvas.round_line(bounds, r, palette.border, 1.0);
        }
        _ => {
            // ObsidianMatte, Graphite, EditorialLight, CompactClassic: crisp 1 px matte border.
            canvas.round_line(bounds, r, palette.border, 1.0);
            if bounds.w > 16.0 && palette.specular_rim.a > 0.01 {
                let inset = (r * 0.6).max(3.0);
                canvas.line(
                    bounds.x + inset,
                    bounds.y + 1.0,
                    bounds.right() - inset,
                    bounds.y + 1.0,
                    palette.specular_rim,
                    1.0,
                );
            }
        }
    }
}

/// Renders a minimal Phase 1 foundation shell frame (header + material badge + palette swatches)
/// reusing `src/ui/gfx.rs` DirectWrite text caches.
pub fn draw_foundation_frame(
    canvas: &Canvas,
    ctx: &ShellFrameCtx,
    title: &str,
    subtitle: &str,
    palette: &ResolvedShellPalette,
    corner_radius_dip: f32,
) {
    use crate::ui::gfx::{Align, Weight};

    let bounds = rect(0.0, 0.0, ctx.width_dip, ctx.height_dip);
    draw_shell_chrome(canvas, bounds, palette, corner_radius_dip);

    let pad = 12.0;
    let logo_size = (ctx.height_dip - 16.0).clamp(16.0, 26.0);
    canvas.prism_logo(pad, (ctx.height_dip - logo_size) * 0.5, logo_size);

    let tx = pad + logo_size + 10.0;
    let tw = (ctx.width_dip - tx - pad).max(40.0);
    if ctx.height_dip <= 64.0 {
        canvas.text_raw(
            rect(tx, 0.0, tw, ctx.height_dip),
            title,
            13.0,
            palette.text,
            Align::Left,
            Weight::Semibold,
        );
    } else {
        canvas.text_raw(
            rect(tx, pad, tw, 24.0),
            title,
            15.0,
            palette.text,
            Align::Left,
            Weight::Semibold,
        );
        canvas.text_raw(
            rect(tx, pad + 26.0, tw, 20.0),
            subtitle,
            12.0,
            palette.text2,
            Align::Left,
            Weight::Regular,
        );
        let pill = rect(pad, pad + 56.0, (tw + logo_size).min(220.0), 28.0);
        canvas.round(pill, 6.0, palette.accent_pill_bg);
        canvas.round_line(pill, 6.0, palette.accent.alpha(0.45), 1.0);
        canvas.text_raw(
            pill.inset_xy(10.0, 0.0),
            palette.material.display_name(),
            12.0,
            palette.accent,
            Align::Left,
            Weight::Semibold,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::theme::{ShellSurfaceKind, ShellTheme};
    use crate::ui::layered::VisualHasher;
    use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, WNDCLASSW,
        WS_EX_LAYERED, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_POPUP,
    };

    #[test]
    fn accent_abgr_encoding_is_straight_rgb_nonzero_alpha_and_calibrated() {
        // Straight (non-premultiplied) RGB channels preserve light materials cleanly.
        let abgr = encode_accent_abgr(0x102030, 0.50, 20);
        let a = (abgr >> 24) & 0xFF;
        let b = (abgr >> 16) & 0xFF;
        let g = (abgr >> 8) & 0xFF;
        let r = abgr & 0xFF;
        assert!(a >= 1 && a <= 254, "invalid alpha {a}");
        assert_eq!((r, g, b), (0x10, 0x20, 0x30), "must use straight RGB in ACCENT_POLICY");

        // Verify Over(d2d_alpha, dwm_alpha) == target opacity linearly across 0.35..=1.0.
        for op in [0.35f32, 0.64, 0.94, 1.0] {
            let a_dwm = dwm_tint_alpha(op, 24);
            let a_d2d = d2d_surface_alpha(op, 24);
            let composed = a_d2d + a_dwm * (1.0 - a_d2d);
            assert!((composed - op).abs() < 1e-4, "opacity mismatch for {op}: composed={composed}");
        }

        // Extreme minimum opacity + max blur still maintains AA >= 1.
        let low = encode_accent_abgr(0xFFFFFF, 0.35, 40);
        assert!(((low >> 24) & 0xFF) >= 1);
    }

    unsafe extern "system" fn test_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    #[test]
    fn surface_lifecycle_dirty_check_trim_and_fallback() {
        enable_per_monitor_dpi_v2();
        let class_name = w!("PrismaShellSurfaceTestWnd");
        let hinst = unsafe { GetModuleHandleW(None).unwrap() };
        let wc = WNDCLASSW {
            lpfnWndProc: Some(test_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: class_name,
            ..Default::default()
        };
        unsafe {
            let _ = RegisterClassW(&wc);
        }

        // Hidden tool window with WS_EX_NOREDIRECTIONBITMAP (standard DirectComposition host style).
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW,
                class_name,
                w!("PrismaShellTest"),
                WS_POPUP,
                -32000,
                -32000,
                320,
                120,
                None,
                None,
                Some(hinst.into()),
                None,
            )
            .expect("create hidden test window")
        };

        let theme = ShellTheme::from_preset(ShellMaterial::LiquidGlass);
        let pal = theme.resolve_surface_with_accent(ShellSurfaceKind::Bar, theme.accent_rgb);
        apply_window_backdrop(hwnd, &pal, theme.metrics.corner_radius_dip, false);

        let mut surf = ShellSurface::new(hwnd, 320, 120);
        let mut h = VisualHasher::new();
        h.u32(pal.surface_rgb);
        h.u8(pal.blur_px);
        let hash1 = h.finish();

        // First paint renders; identical hash skips cleanly (0% CPU/GPU).
        assert!(surf.paint_if_dirty(hash1, |c, ctx| {
            draw_foundation_frame(c, ctx, "Prisma Bar", "Phase 1", &pal, 10.0);
        }));
        assert!(!surf.paint_if_dirty(hash1, |_, _| panic!("must not repaint unchanged hash")));

        // Resize + new paint succeeds.
        surf.resize(480, 64, surf.dpi());
        assert!(surf.paint_if_dirty(hash1, |c, ctx| {
            draw_foundation_frame(c, ctx, "Prisma Bar", "Resized", &pal, 10.0);
        }));

        // Game Focus Freeze trims VRAM and suppresses repaints.
        surf.set_frozen(true);
        assert!(surf.is_frozen() && surf.is_trimmed());
        assert!(!surf.paint_if_dirty(hash1.wrapping_add(1), |_, _| panic!("must not paint while frozen")));

        // Unfreezing transparently recreates buffers on next paint.
        surf.set_frozen(false);
        assert!(surf.paint_if_dirty(hash1.wrapping_add(1), |c, ctx| {
            draw_foundation_frame(c, ctx, "Prisma Bar", "Resumed", &pal, 10.0);
        }));

        // Explicit layered DIB fallback tested on a real WS_EX_LAYERED HWND (without WS_EX_NOREDIRECTIONBITMAP)
        // so `UpdateLayeredWindow` genuinely succeeds and returns true.
        let layered_hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW,
                class_name,
                w!("PrismaShellLayeredTest"),
                WS_POPUP,
                -32000,
                -32000,
                240,
                80,
                None,
                None,
                Some(hinst.into()),
                None,
            )
            .expect("create hidden layered test window")
        };
        let mut layered = ShellSurface::new_layered(layered_hwnd, 240, 80);
        assert_eq!(layered.backend_kind(), SurfaceBackendKind::LayeredDibFallback);
        assert!(layered.paint_if_dirty(hash1, |c, ctx| {
            draw_foundation_frame(c, ctx, "Prisma Fallback", "DIB", &pal, 8.0);
        }));
        assert!(!layered.paint_if_dirty(hash1, |_, _| panic!("layered fallback must skip clean frame")));
        layered.trim_gpu();
        assert!(layered.is_trimmed());

        drop(layered);
        drop(surf);
        unsafe {
            let _ = DestroyWindow(layered_hwnd);
            let _ = DestroyWindow(hwnd);
        }
    }
}

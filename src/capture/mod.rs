//! Captura com a API do Windows. Foto: um quadro levado para a CPU.

pub mod decoder;
pub mod encoder;
pub mod engine;
pub mod hdr;
#[cfg(debug_assertions)]
pub mod live;
pub mod live_enc;
pub mod amf;
#[cfg(feature = "stream")]
pub mod nvenc;
#[cfg(feature = "stream")]
pub mod nvdec;
pub mod mux;
pub mod shot;
pub mod sound;

use windows::core::*;
use windows::Graphics::Capture::*;
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Devices::Display::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::WinRT::Direct3D11::*;
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::*;

pub struct D3d {
    pub dev: ID3D11Device,
    pub ctx: ID3D11DeviceContext,
    pub rt: IDirect3DDevice,
}

pub fn d3d() -> Result<D3d> {
    d3d_on(None)
}

/// Direct3D numa placa escolhida (`None`: a padrão do Windows).
pub fn d3d_on(adapter: Option<&IDXGIAdapter1>) -> Result<D3d> {
    unsafe {
        let mut dev = None;
        let mut ctx = None;
        let adapter: Option<IDXGIAdapter> = adapter.and_then(|a| a.cast().ok());
        D3D11CreateDevice(
            adapter.as_ref(),
            if adapter.is_some() { D3D_DRIVER_TYPE_UNKNOWN } else { D3D_DRIVER_TYPE_HARDWARE },
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut dev),
            None,
            Some(&mut ctx),
        )?;
        let dev: ID3D11Device = dev.unwrap();
        let dxgi: IDXGIDevice = dev.cast()?;
        let insp = CreateDirect3D11DeviceFromDXGIDevice(&dxgi)?;
        Ok(D3d { dev, ctx: ctx.unwrap(), rt: insp.cast()? })
    }
}

/// As placas de vídeo de verdade, na ordem do Windows (sem o "Microsoft Basic Render Driver").
pub fn adapters() -> Vec<(String, IDXGIAdapter1)> {
    let mut out = Vec::new();
    unsafe {
        let Ok(f) = CreateDXGIFactory1::<IDXGIFactory1>() else { return out };
        let mut i = 0;
        while let Ok(a) = f.EnumAdapters1(i) {
            i += 1;
            let Ok(d) = a.GetDesc1() else { continue };
            if d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                continue;
            }
            let n = d.Description.iter().position(|&c| c == 0).unwrap_or(d.Description.len());
            let name = String::from_utf16_lossy(&d.Description[..n]).trim().to_string();
            // Duas placas iguais: a segunda ganha um número, para a escolha ser de uma só.
            let same = out.iter().filter(|(x, _): &&(String, IDXGIAdapter1)| x == &name || x.starts_with(&format!("{name} #"))).count();
            out.push((if same == 0 { name } else { format!("{name} #{}", same + 1) }, a));
        }
    }
    out
}

/// A placa escolhida pelo nome (como em `adapters`); vazio ou ausente: `None`.
pub fn adapter_named(name: &str) -> Option<IDXGIAdapter1> {
    if name.is_empty() {
        return None;
    }
    adapters().into_iter().find(|(n, _)| n == name).map(|(_, a)| a)
}

/// A placa ligada a este monitor, e a saída dele nela.
pub fn monitor_adapter(mon: HMONITOR) -> Option<(IDXGIAdapter1, IDXGIOutput)> {
    unsafe {
        let f = CreateDXGIFactory1::<IDXGIFactory1>().ok()?;
        let mut a = 0;
        while let Ok(ad) = f.EnumAdapters1(a) {
            let mut i = 0;
            while let Ok(o) = ad.EnumOutputs(i) {
                if o.GetDesc().is_ok_and(|d| d.Monitor == mon) {
                    return Some((ad, o));
                }
                i += 1;
            }
            a += 1;
        }
    }
    None
}

/// O identificador da placa onde o dispositivo está.
pub fn device_luid(dev: &ID3D11Device) -> Option<windows::Win32::Foundation::LUID> {
    unsafe { Some(dev.cast::<IDXGIDevice>().ok()?.GetAdapter().ok()?.GetDesc().ok()?.AdapterLuid) }
}

pub fn same_adapter(a: &IDXGIAdapter1, dev: &ID3D11Device) -> bool {
    let l = unsafe { a.GetDesc1().map(|d| d.AdapterLuid) };
    match (l, device_luid(dev)) {
        (Ok(x), Some(y)) => (x.LowPart, x.HighPart) == (y.LowPart, y.HighPart),
        _ => false,
    }
}

/// Na lista do Media Foundation, o primeiro codificador ou decodificador da placa do dispositivo
/// (num notebook com duas placas, o primeiro da lista pode ser da outra). Sem marca: o primeiro.
/// Toma posse da lista do `MFTEnumEx`: libera a lista aqui, e cada ativação é solta quando o Vec cai.
pub(crate) unsafe fn mft_list(list: *mut Option<windows::Win32::Media::MediaFoundation::IMFActivate>, n: u32) -> Vec<Option<windows::Win32::Media::MediaFoundation::IMFActivate>> {
    if list.is_null() {
        return Vec::new();
    }
    let v = (0..n as usize).map(|i| std::ptr::read(list.add(i))).collect();
    windows::Win32::System::Com::CoTaskMemFree(Some(list as *const _));
    v
}

pub(crate) unsafe fn mft_for_device(items: &[Option<windows::Win32::Media::MediaFoundation::IMFActivate>], dev: &ID3D11Device) -> usize {
    use windows::Win32::Media::MediaFoundation::MFT_ENUM_ADAPTER_LUID;
    let Some(l) = device_luid(dev) else { return 0 };
    let want = ((l.HighPart as u32 as u64) << 32) | l.LowPart as u64;
    items.iter().position(|a| a.as_ref().and_then(|a| a.GetUINT64(&MFT_ENUM_ADAPTER_LUID).ok()) == Some(want)).unwrap_or(0)
}

pub fn monitor_item(mon: HMONITOR) -> Result<GraphicsCaptureItem> {
    let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
    unsafe { interop.CreateForMonitor(mon) }
}

pub fn window_item(hwnd: HWND) -> Result<GraphicsCaptureItem> {
    let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
    unsafe { interop.CreateForWindow(hwnd) }
}

/// Informações de cor do monitor: se está em HDR e o branco do SDR, em nits.
#[derive(Clone, Copy, Debug)]
pub struct MonitorColor {
    pub hdr: bool,
    pub white_nits: f32,
}

pub fn monitor_color(mon: HMONITOR) -> MonitorColor {
    let mut out = MonitorColor { hdr: false, white_nits: 80.0 };
    unsafe {
        let Ok(f) = CreateDXGIFactory1::<IDXGIFactory1>() else { return out };
        let mut a = 0;
        while let Ok(ad) = f.EnumAdapters1(a) {
            let mut i = 0;
            while let Ok(o) = ad.EnumOutputs(i) {
                if let Ok(o6) = o.cast::<IDXGIOutput6>() {
                    if let Ok(d) = o6.GetDesc1() {
                        if d.Monitor == mon {
                            out.hdr = d.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020;
                            out.white_nits = sdr_white(&d.DeviceName).unwrap_or(80.0);
                            return out;
                        }
                    }
                }
                i += 1;
            }
            a += 1;
        }
    }
    out
}

fn sdr_white(device: &[u16; 32]) -> Option<f32> {
    unsafe {
        let (mut np, mut nm) = (0u32, 0u32);
        GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm).ok().ok()?;
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
        QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut np, paths.as_mut_ptr(), &mut nm, modes.as_mut_ptr(), None)
            .ok()
            .ok()?;
        for p in &paths[..np as usize] {
            let mut src = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
            src.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
            src.header.size = std::mem::size_of_val(&src) as u32;
            src.header.adapterId = p.sourceInfo.adapterId;
            src.header.id = p.sourceInfo.id;
            if DisplayConfigGetDeviceInfo(&mut src.header) != 0 || src.viewGdiDeviceName != *device {
                continue;
            }
            let mut w = DISPLAYCONFIG_SDR_WHITE_LEVEL::default();
            w.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL;
            w.header.size = std::mem::size_of_val(&w) as u32;
            w.header.adapterId = p.targetInfo.adapterId;
            w.header.id = p.targetInfo.id;
            if DisplayConfigGetDeviceInfo(&mut w.header) == 0 {
                return Some(w.SDRWhiteLevel as f32 / 1000.0 * 80.0);
            }
        }
        None
    }
}

/// Quadro capturado. `bgra` é sempre SDR; `half` guarda o original em HDR.
pub struct Frame {
    pub w: u32,
    pub h: u32,
    pub bgra: Vec<u8>,
    pub half: Option<Vec<u16>>,
}

fn half_table() -> &'static [f32; 65536] {
    static TABLE: std::sync::OnceLock<Box<[f32; 65536]>> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        let mut v = vec![0.0f32; 65536].into_boxed_slice();
        for (i, slot) in v.iter_mut().enumerate() {
            let bits = i as u32;
            let s = if bits & 0x8000 != 0 { -1.0f32 } else { 1.0 };
            let e = ((bits >> 10) & 31) as i32;
            let m = (bits & 1023) as f32;
            *slot = s * match e {
                0 => m / 16777216.0,
                31 => 0.0,
                _ => (1.0 + m / 1024.0) * 2f32.powi(e - 15),
            };
        }
        v.try_into().expect("65536 f32 entries")
    })
}

/// Teste: luminância (nits) do quadro HDR: maior, média e o percentil 99.
#[cfg(debug_assertions)]
pub fn half_nits(half: &[u16]) -> (f32, f32, f32) {
    let t = half_table();
    let mut y: Vec<f32> = half.chunks_exact(4).map(|p| 80.0 * (0.2126 * t[p[0] as usize] + 0.7152 * t[p[1] as usize] + 0.0722 * t[p[2] as usize])).collect();
    let mean = y.iter().sum::<f32>() / y.len().max(1) as f32;
    y.sort_by(f32::total_cmp);
    (y.last().copied().unwrap_or(0.0), mean, y.get(y.len() * 99 / 100).copied().unwrap_or(0.0))
}

/// Curva de HDR para SDR: mantém igual o que é SDR e dobra só o que passa do branco.
#[inline]
pub fn rolloff(l: f32) -> f32 {
    const KNEE: f32 = 0.8;
    if l <= KNEE {
        l
    } else {
        KNEE + (1.0 - KNEE) * (1.0 - (-(l - KNEE) / (1.0 - KNEE)).exp())
    }
}

#[inline]
fn srgb(v: f32) -> u8 {
    let v = v.clamp(0.0, 1.0);
    let c = if v <= 0.0031308 { 12.92 * v } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
    (c * 255.0 + 0.5) as u8
}

fn tonemap(half: &[u16], w: usize, h: usize, white_nits: f32) -> Vec<u8> {
    let table = half_table();
    let scale = 80.0 / white_nits.max(80.0);
    let mut out = vec![0u8; w * h * 4];
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    let rows = (h / threads).max(1);
    std::thread::scope(|s| {
        for (src, dst) in half.chunks(rows * w * 4).zip(out.chunks_mut(rows * w * 4)) {
            s.spawn(move || {
                for (p, q) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
                    let r = table[p[0] as usize].max(0.0) * scale;
                    let g = table[p[1] as usize].max(0.0) * scale;
                    let b = table[p[2] as usize].max(0.0) * scale;
                    let l = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                    let k = if l > 0.0 { rolloff(l) / l } else { 1.0 };
                    q[0] = srgb(b * k);
                    q[1] = srgb(g * k);
                    q[2] = srgb(r * k);
                    q[3] = 255;
                }
            });
        }
    });
    out
}

/// Monitor em que está o cursor.
pub fn cursor_monitor() -> HMONITOR {
    unsafe {
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        MonitorFromPoint(p, MONITOR_DEFAULTTOPRIMARY)
    }
}

/// Tira um quadro do monitor.
pub fn grab(mon: HMONITOR) -> Result<Frame> {
    grab_item(&monitor_item(mon)?, monitor_color(mon))
}

/// Os monitores e onde cada um fica na área de trabalho, em pixels de verdade (o Prisma é PerMonitorV2).
pub fn monitors() -> Vec<(HMONITOR, RECT)> {
    unsafe extern "system" fn add(m: HMONITOR, _: HDC, r: *mut RECT, l: LPARAM) -> BOOL {
        (*(l.0 as *mut Vec<(HMONITOR, RECT)>)).push((m, *r));
        TRUE
    }
    let mut list = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(add), LPARAM(&mut list as *mut _ as isize));
    }
    list
}

/// Foto de todos os monitores juntos, cada um no lugar dele na área de trabalho.
pub fn grab_all() -> Result<Frame> {
    let shots = monitors().into_iter().map(|(m, r)| Ok((r, grab(m)?))).collect::<Result<Vec<_>>>()?;
    join(&shots).ok_or_else(|| Error::new(E_FAIL, "sem monitor"))
}

/// Junta as fotos pela posição de cada monitor; o que fica fora de todos sai preto. O JPEG XR só vem
/// quando todas têm HDR.
// shortcut: monitor em SDR junto de um em HDR fica sem JPEG XR, converter o SDR para meia precisão se pedirem.
fn join(shots: &[(RECT, Frame)]) -> Option<Frame> {
    let left = shots.iter().map(|s| s.0.left).min()?;
    let top = shots.iter().map(|s| s.0.top).min()?;
    let w = (shots.iter().map(|s| s.0.right).max()? - left) as usize;
    let h = (shots.iter().map(|s| s.0.bottom).max()? - top) as usize;
    let mut bgra = [0u8, 0, 0, 255].repeat(w * h);
    // Preto opaco em meia precisão: alfa 1,0.
    let mut half = shots.iter().all(|s| s.1.half.is_some()).then(|| [0u16, 0, 0, 0x3C00].repeat(w * h));
    for (r, f) in shots {
        let (x, y) = ((r.left - left) as usize, (r.top - top) as usize);
        paste(&mut bgra, w, &f.bgra, f.w as usize, f.h as usize, x, y);
        if let (Some(dst), Some(src)) = (&mut half, &f.half) {
            paste(dst, w, src, f.w as usize, f.h as usize, x, y);
        }
    }
    Some(Frame { w: w as u32, h: h as u32, bgra, half })
}

/// Cola a imagem `sw` × `sh` (4 canais) em (`x`, `y`) da de largura `dw`, cortando o que passa da borda.
fn paste<T: Copy>(dst: &mut [T], dw: usize, src: &[T], sw: usize, sh: usize, x: usize, y: usize) {
    let dh = dst.len() / 4 / dw.max(1);
    let cw = sw.min(dw.saturating_sub(x));
    for row in 0..sh.min(dh.saturating_sub(y)) {
        let d = ((y + row) * dw + x) * 4;
        dst[d..d + cw * 4].copy_from_slice(&src[row * sw * 4..(row * sw + cw) * 4]);
    }
}

/// Borda visível da janela na tela (a da captura): sem a borda invisível de redimensionar.
pub fn frame_rect(hwnd: HWND) -> Option<RECT> {
    use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
    let mut r = RECT::default();
    unsafe { DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut RECT as *mut _, std::mem::size_of::<RECT>() as u32) }.ok()?;
    Some(r)
}

/// Área cliente da janela na tela, sem barra de título nem borda. Os dois cantos passam pelo
/// `ClientToScreen`, que já converte o DPI de uma janela sem suporte a ele.
pub fn client_rect(hwnd: HWND) -> Option<RECT> {
    let mut c = RECT::default();
    unsafe { GetClientRect(hwnd, &mut c) }.ok()?;
    let mut p = [POINT::default(), POINT { x: c.right, y: c.bottom }];
    for q in &mut p {
        if !unsafe { ClientToScreen(hwnd, q) }.as_bool() {
            return None;
        }
    }
    (p[1].x > p[0].x && p[1].y > p[0].y).then_some(RECT { left: p[0].x, top: p[0].y, right: p[1].x, bottom: p[1].y })
}

/// Onde fica a área cliente no quadro `fw` × `fh` da captura da janela: x, y, largura e altura. Sem
/// área cliente à vista, o quadro todo.
pub fn client_box(hwnd: HWND, fw: u32, fh: u32) -> (u32, u32, u32, u32) {
    match (frame_rect(hwnd), client_rect(hwnd)) {
        (Some(f), Some(c)) => crop_box(f, c, fw, fh),
        _ => (0, 0, fw, fh),
    }
}

/// A conta do `client_box`: `client` relativo ao canto de `frame`, preso dentro do quadro.
fn crop_box(frame: RECT, client: RECT, fw: u32, fh: u32) -> (u32, u32, u32, u32) {
    let x0 = (client.left - frame.left).clamp(0, fw as i32) as u32;
    let y0 = (client.top - frame.top).clamp(0, fh as i32) as u32;
    let x1 = (client.right - frame.left).clamp(0, fw as i32) as u32;
    let y1 = (client.bottom - frame.top).clamp(0, fh as i32) as u32;
    if x1 <= x0 || y1 <= y0 {
        return (0, 0, fw, fh);
    }
    (x0, y0, x1 - x0, y1 - y0)
}

/// Tira um quadro só da área cliente da janela, mesmo com outra por cima.
pub fn grab_window(hwnd: HWND) -> Result<Frame> {
    let mon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    let f = grab_item(&window_item(hwnd)?, monitor_color(mon))?;
    let (x, y, w, h) = client_box(hwnd, f.w, f.h);
    Ok(Frame { w, h, bgra: cut(&f.bgra, f.w, x, y, w, h), half: f.half.as_deref().map(|v| cut(v, f.w, x, y, w, h)) })
}

/// O retângulo `w` × `h` em (`x`, `y`) da imagem de largura `fw` (4 canais).
fn cut<T: Copy>(v: &[T], fw: u32, x: u32, y: u32, w: u32, h: u32) -> Vec<T> {
    let mut out = Vec::with_capacity(w as usize * h as usize * 4);
    for row in y..y + h {
        let start = (row * fw + x) as usize * 4;
        out.extend_from_slice(&v[start..start + w as usize * 4]);
    }
    out
}

fn grab_item(item: &GraphicsCaptureItem, color: MonitorColor) -> Result<Frame> {
    let d = d3d()?;
    let size = item.Size()?;
    let fmt = if color.hdr { DirectXPixelFormat::R16G16B16A16Float } else { DirectXPixelFormat::B8G8R8A8UIntNormalized };
    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&d.rt, fmt, 1, size)?;
    let session = pool.CreateCaptureSession(item)?;
    let _ = session.SetIsCursorCaptureEnabled(false);
    let _ = session.SetIsBorderRequired(false);
    session.StartCapture()?;
    let mut frame = None;
    for _ in 0..200 {
        if let Ok(f) = pool.TryGetNextFrame() {
            frame = Some(f);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let frame = frame.ok_or_else(|| Error::new(E_FAIL, "sem quadro"))?;
    let (w, h) = (size.Width as usize, size.Height as usize);
    let surf = frame.Surface()?;
    let access: IDirect3DDxgiInterfaceAccess = surf.cast()?;
    let out = unsafe {
        let tex: ID3D11Texture2D = access.GetInterface()?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        tex.GetDesc(&mut desc);
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        desc.MiscFlags = 0;
        let mut st = None;
        d.dev.CreateTexture2D(&desc, None, Some(&mut st))?;
        let st = st.unwrap();
        d.ctx.CopyResource(&st, &tex);
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        d.ctx.Map(&st, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
        let px = if color.hdr { 8 } else { 4 };
        let mut raw = vec![0u8; w * h * px];
        for y in 0..h {
            let src = (m.pData as *const u8).add(y * m.RowPitch as usize);
            std::ptr::copy_nonoverlapping(src, raw.as_mut_ptr().add(y * w * px), w * px);
        }
        d.ctx.Unmap(&st, 0);
        if color.hdr {
            let half: Vec<u16> = raw.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
            let bgra = tonemap(&half, w, h, color.white_nits);
            Frame { w: w as u32, h: h as u32, bgra, half: Some(half) }
        } else {
            Frame { w: w as u32, h: h as u32, bgra: raw, half: None }
        }
    };
    let _ = frame.Close();
    let _ = session.Close();
    let _ = pool.Close();
    Ok(out)
}

fn stamp() -> String {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!("{:04}-{:02}-{:02}_{:02}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

/// Pasta das fotos (`videos: false`) ou dos vídeos: com um jogo aberto pelo launcher,
/// `<root>\<jogo>\Fotos` ou `\Vídeos` (`Screenshots` e `Videos` fora do português); sem, `root`.
pub fn game_dir(root: &str, videos: bool) -> String {
    let Some(game) = crate::link::game_name().as_deref().and_then(folder_name) else {
        return root.to_string();
    };
    let sub = match (videos, crate::i18n::lang() == crate::i18n::PT) {
        (false, true) => "Fotos",
        (false, false) => "Screenshots",
        (true, true) => "Vídeos",
        (true, false) => "Videos",
    };
    format!("{}\\{game}\\{sub}", root.trim_end_matches(['\\', '/']))
}

/// O nome do jogo como nome de pasta que o Windows aceita: sem `<>:"/\|?*` nem controle, sem ponto ou
/// espaço no fim, e com `_` na frente dos nomes reservados (CON, COM1, LPT1.txt...). `None` se não sobra nada.
pub fn folder_name(name: &str) -> Option<String> {
    let s: String = name.chars().filter(|c| !c.is_control() && !r#"<>:"/\|?*"#.contains(*c)).take(100).collect();
    let s = s.trim().trim_end_matches(['.', ' ']);
    if s.is_empty() {
        return None;
    }
    let stem = s.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let numbered = |p: &str| stem.strip_prefix(p).is_some_and(|n| matches!(n, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"));
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered("COM") || numbered("LPT");
    Some(if reserved { format!("_{s}") } else { s.to_string() })
}

pub fn new_path(dir: &str, ext: &str) -> String {
    let _ = std::fs::create_dir_all(dir);
    format!("{}\\Prisma_{}.{ext}", dir.trim_end_matches(['\\', '/']), stamp())
}

pub const IMG_FMT_PNG: u8 = 0;
pub const IMG_FMT_JPEG: u8 = 1;
pub const IMG_FMT_WEBP: u8 = 2;

/// Preferências estendidas de captura salvas em `<data_dir>\capture_ext.json`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct CaptureExtConfig {
    /// 0 = PNG (sem perdas), 1 = JPEG (92%), 2 = WebP (cai para PNG se o encoder não existir).
    pub image_format: u8,
    /// Copia fotos diretas automaticamente para a área de transferência ao salvar.
    pub auto_copy_shots: bool,
}

impl CaptureExtConfig {
    pub fn sanitize(mut self) -> Self {
        if self.image_format > IMG_FMT_WEBP {
            self.image_format = IMG_FMT_PNG;
        }
        self
    }
}

fn capture_ext_path() -> std::path::PathBuf {
    crate::config::data_dir().join("capture_ext.json")
}

/// Lê `CaptureExtConfig` de JSON tolerando UTF-8 BOM e saneando campos fora da faixa.
pub fn parse_ext_config(raw: &str) -> CaptureExtConfig {
    let clean = raw.trim_start_matches('\u{feff}').trim();
    if clean.is_empty() {
        return CaptureExtConfig::default();
    }
    serde_json::from_str::<CaptureExtConfig>(clean).unwrap_or_default().sanitize()
}

pub fn load_ext_config() -> CaptureExtConfig {
    match std::fs::read_to_string(capture_ext_path()) {
        Ok(raw) => parse_ext_config(&raw),
        Err(_) => CaptureExtConfig::default(),
    }
}

pub fn save_ext_config(cfg: &CaptureExtConfig) -> std::io::Result<()> {
    let path = capture_ext_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let clean = cfg.sanitize();
    let json = serde_json::to_string_pretty(&clean).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    crate::config::write_safe(&path, json.as_bytes())
}

pub fn image_format_ext(fmt: u8) -> &'static str {
    match fmt {
        IMG_FMT_JPEG => "jpg",
        IMG_FMT_WEBP => "webp",
        _ => "png",
    }
}

fn fallback_png_path(path: &str) -> String {
    let p = std::path::Path::new(path);
    if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("webp")) {
        p.with_extension("png").to_string_lossy().into_owned()
    } else {
        format!("{path}.png")
    }
}

/// Salva BGRA como PNG pelo WIC, que já vem no Windows.
pub fn save_png(path: &str, w: u32, h: u32, bgra: &[u8]) -> Result<()> {
    encode_wic(path, &GUID_ContainerFormatPng, None, w, h, GUID_WICPixelFormat32bppBGRA, bgra, w * 4)
}

/// Codifica BGRA no formato escolhido (`0 = PNG`, `1 = JPEG 92%`, `2 = WebP` com fallback para PNG).
/// Devolve o caminho final realmente gravado (pode terminar em `.png` se WebP não estiver disponível).
pub fn encode_image_format(path: &str, format: u8, w: u32, h: u32, bgra: &[u8]) -> Result<String> {
    match format {
        IMG_FMT_JPEG => {
            encode_wic(path, &GUID_ContainerFormatJpeg, Some(0.92), w, h, GUID_WICPixelFormat32bppBGRA, bgra, w * 4)?;
            Ok(path.to_string())
        }
        IMG_FMT_WEBP => {
            if encode_wic(path, &GUID_ContainerFormatWebp, None, w, h, GUID_WICPixelFormat32bppBGRA, bgra, w * 4).is_ok() {
                Ok(path.to_string())
            } else {
                let _ = std::fs::remove_file(path);
                let fb = fallback_png_path(path);
                save_png(&fb, w, h, bgra)?;
                Ok(fb)
            }
        }
        _ => {
            save_png(path, w, h, bgra)?;
            Ok(path.to_string())
        }
    }
}

/// Salva uma imagem BGRA na pasta `dir` usando o formato configurado em `capture_ext.json`.
pub fn save_capture_image(dir: &str, prefix: &str, w: u32, h: u32, bgra: &[u8]) -> Result<String> {
    let cfg = load_ext_config();
    let _ = std::fs::create_dir_all(dir);
    let ext = image_format_ext(cfg.image_format);
    let path = format!("{}\\{prefix}_{}.{ext}", dir.trim_end_matches(['\\', '/']), stamp());
    encode_image_format(&path, cfg.image_format, w, h, bgra)
}

/// Salva o quadro HDR original em JPEG XR.
pub fn save_jxr(path: &str, w: u32, h: u32, half: &[u16]) -> Result<()> {
    let bytes = unsafe { std::slice::from_raw_parts(half.as_ptr() as *const u8, half.len() * 2) };
    encode_wic(path, &GUID_ContainerFormatWmp, None, w, h, GUID_WICPixelFormat64bppRGBAHalf, bytes, w * 8)
}

#[allow(clippy::too_many_arguments)]
fn encode_wic(
    path: &str,
    container: &GUID,
    jpeg_quality: Option<f32>,
    w: u32,
    h: u32,
    fmt: GUID,
    data: &[u8],
    stride: u32,
) -> Result<()> {
    use windows::Win32::System::Com::StructuredStorage::{IPropertyBag2, PROPBAG2};
    use windows::Win32::System::Variant::VARIANT;
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        // Cria o codificador antes de abrir o arquivo para nunca deixar arquivo vazio se o codec não existir.
        let enc = wic.CreateEncoder(container, std::ptr::null())?;
        let stream = wic.CreateStream()?;
        stream.InitializeFromFilename(&HSTRING::from(path), GENERIC_WRITE.0)?;
        let write_res: Result<()> = (|| {
            enc.Initialize(&stream, WICBitmapEncoderNoCache)?;
            let mut frame = None;
            let mut bag: Option<IPropertyBag2> = None;
            if jpeg_quality.is_some() {
                enc.CreateNewFrame(&mut frame, &mut bag)?;
            } else {
                enc.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
            }
            let frame = frame.ok_or_else(|| Error::from(E_FAIL))?;
            if let (Some(q), Some(b)) = (jpeg_quality, bag.as_ref()) {
                let mut prop_name: Vec<u16> = "ImageQuality\0".encode_utf16().collect();
                let mut prop = PROPBAG2 {
                    pstrName: PWSTR(prop_name.as_mut_ptr()),
                    ..Default::default()
                };
                let mut val = VARIANT::from(q);
                let _ = b.Write(1, &mut prop, &mut val);
            }
            frame.Initialize(bag.as_ref())?;
            frame.SetSize(w, h)?;
            let mut f = fmt;
            frame.SetPixelFormat(&mut f)?;
            if f == fmt || (fmt == GUID_WICPixelFormat32bppBGRA && f == GUID_WICPixelFormat32bppBGR) {
                frame.WritePixels(h, stride, data)?;
            } else if fmt == GUID_WICPixelFormat32bppBGRA && f == GUID_WICPixelFormat24bppBGR {
                let row_bytes = (w as usize).checked_mul(4).ok_or_else(|| Error::from(E_INVALIDARG))?;
                let bgr_stride = w.checked_mul(3).ok_or_else(|| Error::from(E_INVALIDARG))?;
                let bgr_len = (bgr_stride as usize).checked_mul(h as usize).ok_or_else(|| Error::from(E_INVALIDARG))?;
                let mut bgr = Vec::with_capacity(bgr_len);
                for row in 0..h as usize {
                    let row_start = row.checked_mul(stride as usize).ok_or_else(|| Error::from(E_INVALIDARG))?;
                    let row_end = row_start.checked_add(row_bytes).ok_or_else(|| Error::from(E_INVALIDARG))?;
                    let row_slice = data.get(row_start..row_end).ok_or_else(|| Error::from(E_INVALIDARG))?;
                    for px in row_slice.chunks_exact(4) {
                        bgr.push(px[0]);
                        bgr.push(px[1]);
                        bgr.push(px[2]);
                    }
                }
                frame.WritePixels(h, bgr_stride, &bgr)?;
            } else {
                let src = wic.CreateBitmapFromMemory(w, h, &fmt, stride, data)?;
                let conv = wic.CreateFormatConverter()?;
                conv.Initialize(&src, &f, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
                frame.WriteSource(&conv, std::ptr::null())?;
            }
            frame.Commit()?;
            enc.Commit()
        })();
        drop(enc);
        drop(stream);
        if write_res.is_err() {
            let _ = std::fs::remove_file(path);
        }
        write_res
    }
}

unsafe fn open_clipboard_retry(owner: Option<HWND>) -> bool {
    use windows::Win32::System::DataExchange::OpenClipboard;
    for attempt in 0..3 {
        if OpenClipboard(owner).is_ok() {
            return true;
        }
        if attempt < 2 {
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
    }
    false
}

/// Copia BGRA para a área de transferência como DIB de 32 bits.
pub fn copy_to_clipboard(owner: HWND, w: u32, h: u32, bgra: &[u8]) -> bool {
    use windows::Win32::System::DataExchange::*;
    use windows::Win32::System::Memory::*;
    const CF_DIB: u32 = 8;
    let Some(expected) = (w as usize).checked_mul(h as usize).and_then(|n| n.checked_mul(4)) else { return false };
    if expected == 0 || bgra.len() < expected {
        return false;
    }
    unsafe {
        let head = std::mem::size_of::<BITMAPINFOHEADER>();
        let Some(size) = head.checked_add(expected) else { return false };
        let Ok(mem) = GlobalAlloc(GMEM_MOVEABLE, size) else { return false };
        let p = GlobalLock(mem) as *mut u8;
        if p.is_null() {
            let _ = GlobalFree(Some(mem));
            return false;
        }
        let bi = BITMAPINFOHEADER {
            biSize: head as u32,
            biWidth: w as i32,
            biHeight: h as i32,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        };
        std::ptr::copy_nonoverlapping(&bi as *const _ as *const u8, p, head);
        let row = w as usize * 4;
        for y in 0..h as usize {
            let s = bgra.as_ptr().add((h as usize - 1 - y) * row);
            std::ptr::copy_nonoverlapping(s, p.add(head + y * row), row);
        }
        let _ = GlobalUnlock(mem);
        if !open_clipboard_retry(Some(owner)) {
            let _ = GlobalFree(Some(mem));
            return false;
        }
        let _ = EmptyClipboard();
        let ok = SetClipboardData(CF_DIB, Some(HANDLE(mem.0))).is_ok();
        if !ok {
            let _ = GlobalFree(Some(mem));
        }
        let _ = CloseClipboard();
        ok
    }
}

/// Copia um texto para a área de transferência.
pub fn copy_text(owner: HWND, text: &str) -> bool {
    use windows::Win32::System::DataExchange::*;
    use windows::Win32::System::Memory::*;
    const CF_UNICODETEXT: u32 = 13;
    unsafe {
        let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
        let Ok(mem) = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2) else { return false };
        let p = GlobalLock(mem) as *mut u16;
        if p.is_null() {
            let _ = GlobalFree(Some(mem));
            return false;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
        let _ = GlobalUnlock(mem);
        if !open_clipboard_retry(Some(owner)) {
            let _ = GlobalFree(Some(mem));
            return false;
        }
        let _ = EmptyClipboard();
        let ok = SetClipboardData(CF_UNICODETEXT, Some(HANDLE(mem.0))).is_ok();
        if !ok {
            let _ = GlobalFree(Some(mem));
        }
        let _ = CloseClipboard();
        ok
    }
}

/// Monta o bloco `DROPFILES` (UTF-16, terminado por duplo nulo) para copiar arquivo via `CF_HDROP`.
fn build_hdrop_bytes(path: &str) -> Vec<u8> {
    let wide: Vec<u16> = path.encode_utf16().collect();
    let mut out = Vec::with_capacity(20 + (wide.len() + 2) * 2);
    out.extend_from_slice(&20u32.to_le_bytes()); // pFiles
    out.extend_from_slice(&[0u8; 12]); // pt (8) + fNC (4)
    out.extend_from_slice(&1u32.to_le_bytes()); // fWide = TRUE
    for u in wide {
        out.extend_from_slice(&u.to_le_bytes());
    }
    out.extend_from_slice(&[0u8; 4]); // duplo terminador UTF-16
    out
}

/// Copia uma captura para a área de transferência: fotos vão como imagem DIB (para colar direto),
/// vídeos/outros vão como arquivo (`CF_HDROP`).
pub fn copy_file_to_clipboard(owner: HWND, path: &str) -> bool {
    if !std::path::Path::new(path).is_file() {
        return false;
    }
    if matches!(classify_capture_file(path), Some(CaptureKind::Photo)) {
        if let Some((w, h, px)) = load_image(path) {
            if copy_to_clipboard(owner, w, h, &px) {
                return true;
            }
        }
    }
    use windows::Win32::System::DataExchange::*;
    use windows::Win32::System::Memory::*;
    const CF_HDROP: u32 = 15;
    let bytes = build_hdrop_bytes(path);
    unsafe {
        let Ok(mem) = GlobalAlloc(GMEM_MOVEABLE, bytes.len()) else { return false };
        let p = GlobalLock(mem) as *mut u8;
        if p.is_null() {
            let _ = GlobalFree(Some(mem));
            return false;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        let _ = GlobalUnlock(mem);
        if !open_clipboard_retry(Some(owner)) {
            let _ = GlobalFree(Some(mem));
            return false;
        }
        let _ = EmptyClipboard();
        let ok = SetClipboardData(CF_HDROP, Some(HANDLE(mem.0))).is_ok();
        if !ok {
            let _ = GlobalFree(Some(mem));
        }
        let _ = CloseClipboard();
        ok
    }
}

/// Lê texto UTF-16 da área de transferência limitado a `max_u16` code units.
pub fn clipboard_text_multiline(owner: HWND, max_u16: usize) -> Option<String> {
    use windows::Win32::System::DataExchange::*;
    use windows::Win32::System::Memory::*;
    const CF_UNICODETEXT: u32 = 13;
    if max_u16 == 0 {
        return None;
    }
    unsafe {
        if !open_clipboard_retry(Some(owner)) {
            return None;
        }
        let out = (|| {
            let h = GetClipboardData(CF_UNICODETEXT).ok()?;
            let mem = HGLOBAL(h.0);
            let avail_u16 = (GlobalSize(mem) / std::mem::size_of::<u16>()).min(max_u16);
            if avail_u16 == 0 {
                return None;
            }
            let p = GlobalLock(mem) as *const u16;
            if p.is_null() {
                return None;
            }
            let slice = std::slice::from_raw_parts(p, avail_u16);
            let n = slice.iter().position(|&c| c == 0).unwrap_or(avail_u16);
            let s = String::from_utf16_lossy(&slice[..n]);
            let _ = GlobalUnlock(mem);
            Some(s)
        })();
        let _ = CloseClipboard();
        out
    }
}

/// Texto copiado, numa linha só.
pub fn clipboard_text(owner: HWND) -> Option<String> {
    clipboard_text_multiline(owner, 4096).map(|s| s.split(['\r', '\n']).next().unwrap_or("").to_string())
}

/// O bloco de `size` bytes tem o cabeçalho e as `h` linhas de `w` pixels de `bytes` bytes?
fn dib_fits(size: usize, head: usize, w: usize, h: usize, bytes: usize) -> bool {
    let row = w.checked_mul(bytes).and_then(|r| r.checked_add(3)).map(|r| r & !3);
    let need = row.and_then(|r| r.checked_mul(h)).and_then(|n| n.checked_add(head));
    head >= 40 && need.is_some_and(|n| n <= size)
}

/// Lê a imagem copiada, em BGRA de cima para baixo.
pub fn clipboard_image() -> Option<(u32, u32, Vec<u8>)> {
    use windows::Win32::System::DataExchange::*;
    use windows::Win32::System::Memory::*;
    const CF_DIB: u32 = 8;
    unsafe {
        OpenClipboard(None).ok()?;
        let read = || {
            let mem = HGLOBAL(GetClipboardData(CF_DIB).ok()?.0);
            let p = GlobalLock(mem) as *const u8;
            if p.is_null() {
                return None;
            }
            let size = GlobalSize(mem);
            let mut out = None;
            // Outro programa pode pôr um cabeçalho que promete mais do que o bloco tem.
            let bi = (size >= std::mem::size_of::<BITMAPINFOHEADER>()).then(|| &*(p as *const BITMAPINFOHEADER));
            let fine = bi.and_then(|bi| {
                let (w, h) = (usize::try_from(bi.biWidth).ok()?, bi.biHeight.unsigned_abs() as usize);
                let bytes = bi.biBitCount as usize / 8;
                let bitfields = bi.biCompression == BI_BITFIELDS.0 && bi.biSize == 40;
                let ok = w > 0 && h > 0 && matches!(bytes, 3 | 4) && (bi.biCompression == BI_RGB.0 || bi.biCompression == BI_BITFIELDS.0);
                let head = bi.biSize as usize + if bitfields { 12 } else { 0 };
                (ok && dib_fits(size, head, w, h, bytes)).then_some((bi, w, h, bytes, head))
            });
            if let Some((bi, w, h, bytes, head)) = fine {
                let start = p.add(head);
                let row = (w * bytes + 3) & !3;
                let mut px = vec![255u8; w * h * 4];
                for y in 0..h {
                    let from = if bi.biHeight > 0 { h - 1 - y } else { y };
                    let line = start.add(from * row);
                    for x in 0..w {
                        // O alfa do Windows costuma vir zerado: a foto é sempre opaca.
                        std::ptr::copy_nonoverlapping(line.add(x * bytes), px.as_mut_ptr().add((y * w + x) * 4), 3);
                    }
                }
                out = Some((w as u32, h as u32, px));
            }
            let _ = GlobalUnlock(mem);
            out
        };
        let image = read();
        let _ = CloseClipboard();
        image
    }
}

/// Abre uma imagem do disco em BGRA.
pub fn load_image(path: &str) -> Option<(u32, u32, Vec<u8>)> {
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let dec = wic.CreateDecoderFromFilename(&HSTRING::from(path), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand).ok()?;
        let frame = dec.GetFrame(0).ok()?;
        let conv = wic.CreateFormatConverter().ok()?;
        conv.Initialize(&frame, &GUID_WICPixelFormat32bppBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom).ok()?;
        let (mut w, mut h) = (0, 0);
        conv.GetSize(&mut w, &mut h).ok()?;
        let mut px = vec![0u8; w as usize * h as usize * 4];
        conv.CopyPixels(std::ptr::null(), w * 4, &mut px).ok()?;
        Some((w, h, px))
    }
}

/// Janela do Windows para escolher pasta.
pub fn choose_folder(owner: HWND) -> Option<String> {
    use windows::Win32::UI::Shell::*;
    unsafe {
        let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let o = d.GetOptions().ok()?;
        d.SetOptions(o | FOS_PICKFOLDERS).ok()?;
        d.Show(Some(owner)).ok()?;
        let item = d.GetResult().ok()?;
        let p = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

/// Janela do Windows para escolher arquivos (um ou vários) ou pastas, de qualquer tipo.
pub fn choose_many(owner: HWND, folders: bool) -> Vec<String> {
    use windows::Win32::UI::Shell::*;
    let pick = || -> Option<Vec<String>> {
        unsafe {
            let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
            let o = d.GetOptions().ok()?;
            d.SetOptions(o | FOS_ALLOWMULTISELECT | if folders { FOS_PICKFOLDERS } else { FILEOPENDIALOGOPTIONS(0) }).ok()?;
            d.Show(Some(owner)).ok()?;
            let items = d.GetResults().ok()?;
            let mut out = Vec::new();
            for i in 0..items.GetCount().ok()? {
                let Ok(p) = items.GetItemAt(i).and_then(|it| it.GetDisplayName(SIGDN_FILESYSPATH)) else { continue };
                if let Ok(s) = p.to_string() {
                    out.push(s);
                }
                CoTaskMemFree(Some(p.0 as *const _));
            }
            Some(out)
        }
    };
    pick().unwrap_or_default()
}

/// Janela do Windows para escolher um programa.
pub fn choose_file(owner: HWND, kind: &str, spec: PCWSTR) -> Option<String> {
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::*;
    unsafe {
        let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let name = HSTRING::from(crate::i18n::tr(kind).as_ref());
        d.SetFileTypes(&[COMDLG_FILTERSPEC { pszName: PCWSTR(name.as_ptr()), pszSpec: spec }]).ok()?;
        d.Show(Some(owner)).ok()?;
        let p = d.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

pub fn save_file(owner: HWND, kind: &str, spec: PCWSTR, ext: PCWSTR, file: &str) -> Option<String> {
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::*;
    unsafe {
        let d: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let name = HSTRING::from(crate::i18n::tr(kind).as_ref());
        d.SetFileTypes(&[COMDLG_FILTERSPEC { pszName: PCWSTR(name.as_ptr()), pszSpec: spec }]).ok()?;
        d.SetDefaultExtension(ext).ok()?;
        d.SetFileName(&HSTRING::from(file)).ok()?;
        d.Show(Some(owner)).ok()?;
        let p = d.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

pub fn choose_exe(owner: HWND) -> Option<String> {
    choose_with(owner, w!("*.exe"))
}

pub fn choose_program(owner: HWND) -> Option<String> {
    choose_with(owner, w!("*.exe;*.com;*.bat;*.cmd"))
}

fn choose_with(owner: HWND, spec: windows::core::PCWSTR) -> Option<String> {
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::*;
    unsafe {
        let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let name = HSTRING::from(crate::i18n::tr("Programas").as_ref());
        let f = [COMDLG_FILTERSPEC { pszName: PCWSTR(name.as_ptr()), pszSpec: spec }];
        d.SetFileTypes(&f).ok()?;
        d.Show(Some(owner)).ok()?;
        let item = d.GetResult().ok()?;
        let p = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

static SHARING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static PAUSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static CAPTURE_NOTICE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
static REPLAY_PATHS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

pub fn sharing() -> bool {
    SHARING.load(std::sync::atomic::Ordering::Relaxed)
}

/// Atualiza se há compartilhamento de tela ativo e devolve `true` quando mudou.
pub fn set_sharing(on: bool) -> bool {
    SHARING.swap(on, std::sync::atomic::Ordering::Relaxed) != on
}

/// Pausa ou retoma a gravação de vídeo ativa.
pub fn set_paused(paused: bool) {
    PAUSED.store(paused, std::sync::atomic::Ordering::Relaxed);
}

/// Alterna o estado de pausa da gravação e devolve o novo estado (`true` = pausada).
pub fn toggle_pause() -> bool {
    !PAUSED.fetch_xor(true, std::sync::atomic::Ordering::Relaxed)
}

/// Indica se a gravação ativa está pausada.
pub fn is_paused() -> bool {
    PAUSED.load(std::sync::atomic::Ordering::Relaxed)
}

pub(crate) fn set_capture_notice(msg: impl Into<String>) {
    *CAPTURE_NOTICE.lock().unwrap_or_else(|e| e.into_inner()) = Some(msg.into());
}

/// Consome o último aviso assíncrono do motor de captura (ex.: parada por falta de espaço em disco).
pub fn take_capture_notice() -> Option<String> {
    CAPTURE_NOTICE.lock().unwrap_or_else(|e| e.into_inner()).take()
}

pub(crate) fn note_replay_saved(path: &str) {
    let mut g = REPLAY_PATHS.lock().unwrap_or_else(|e| e.into_inner());
    let key = path.to_ascii_lowercase();
    if !g.iter().any(|p| p == &key) {
        if g.len() >= 32 {
            g.remove(0);
        }
        g.push(key);
    }
}

fn is_saved_replay_path(path: &str) -> bool {
    let key = path.to_ascii_lowercase();
    REPLAY_PATHS.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|p| p == &key)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureKind {
    Photo,
    Video,
    Replay,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecentCapture {
    pub path: String,
    pub name: String,
    pub kind: CaptureKind,
    pub size: u64,
    pub modified: u64,
}

/// Classifica um nome/caminho de arquivo de captura (`.png`, `.jpg`, `.jpeg`, `.webp`, `.mp4`).
pub fn classify_capture_file(path_or_name: &str) -> Option<CaptureKind> {
    let p = std::path::Path::new(path_or_name);
    let ext = p.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "webp" => Some(CaptureKind::Photo),
        "mp4" => {
            let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
            if stem.contains("replay") || is_saved_replay_path(path_or_name) {
                Some(CaptureKind::Replay)
            } else {
                Some(CaptureKind::Video)
            }
        }
        _ => None,
    }
}

/// Lista até `max` capturas mais recentes nas pastas informadas, ordenadas da mais nova para a mais antiga.
pub fn list_recent_captures_in_dirs(dirs: &[&std::path::Path], max: usize) -> Vec<RecentCapture> {
    if max == 0 {
        return Vec::new();
    }
    let mut seen = std::collections::HashSet::<String>::new();
    let mut items = Vec::new();
    for dir in dirs {
        let Ok(rd) = std::fs::read_dir(dir) else { continue };
        for entry in rd.flatten() {
            let path = entry.path();
            let Ok(meta) = entry.metadata() else { continue };
            if !meta.is_file() {
                continue;
            }
            let full = path.to_string_lossy().into_owned();
            let Some(kind) = classify_capture_file(&full) else { continue };
            let key = full.to_ascii_lowercase();
            if !seen.insert(key) {
                continue;
            }
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
            let modified = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs());
            items.push(RecentCapture { path: full, name, kind, size: meta.len(), modified });
        }
    }
    items.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| b.name.cmp(&a.name)));
    items.truncate(max);
    items
}

/// Lista até `max` capturas mais recentes na pasta de saída configurada (e na subpasta do jogo ativo, se houver).
pub fn list_recent_captures(dir: &str, max: usize) -> Vec<RecentCapture> {
    let base = std::path::PathBuf::from(dir);
    let photos = std::path::PathBuf::from(game_dir(dir, false));
    let videos = std::path::PathBuf::from(game_dir(dir, true));
    let mut dirs: Vec<&std::path::Path> = vec![base.as_path()];
    if photos != base {
        dirs.push(photos.as_path());
    }
    if videos != base && videos != photos {
        dirs.push(videos.as_path());
    }
    list_recent_captures_in_dirs(&dirs, max)
}

/// Controla se uma janela nossa sai de capturas (`WDA_EXCLUDEFROMCAPTURE`) ou aparece (`WDA_NONE`).
pub fn set_capture_affinity(h: HWND, hide: bool) {
    unsafe {
        let _ = SetWindowDisplayAffinity(h, if hide { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE });
    }
}

/// Deixa uma janela nossa de fora de fotos e vídeos; durante o compartilhamento de tela ativo,
/// usa `WDA_NONE` porque a Desktop Duplication pinta janelas ocultas como um bloco preto.
pub fn hide_from_capture(h: HWND) {
    set_capture_affinity(h, !sharing());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_names_become_valid_folders() {
        assert_eq!(folder_name("Half-Life 2: Episode One").as_deref(), Some("Half-Life 2 Episode One"));
        assert_eq!(folder_name("  Who? <What>/Why|*\u{7}  ").as_deref(), Some("Who WhatWhy"));
        assert_eq!(folder_name("Game... ").as_deref(), Some("Game"));
        assert_eq!(folder_name("con").as_deref(), Some("_con"));
        assert_eq!(folder_name("LPT1.txt").as_deref(), Some("_LPT1.txt"));
        assert_eq!(folder_name("com¹").as_deref(), Some("_com¹"));
        assert_eq!(folder_name("COM10").as_deref(), Some("COM10"));
        assert_eq!(folder_name("Console").as_deref(), Some("Console"));
        assert_eq!(folder_name("..."), None);
        assert_eq!(folder_name("???"), None);
        assert_eq!(folder_name(&"a".repeat(300)).map(|s| s.len()), Some(100));
    }

    fn r(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT { left, top, right, bottom }
    }

    #[test]
    fn client_area_leaves_title_bar_and_border_out() {
        // Janela com borda visível de 1 px e barra de título de 31 px, num monitor à esquerda do principal.
        let frame = r(-1920 + 100, 200, -1920 + 900, 800);
        let client = r(-1920 + 101, 232, -1920 + 899, 799);
        assert_eq!(crop_box(frame, client, 800, 600), (1, 32, 798, 567));
        // Quadro menor que a janela (redimensionou no meio): fica dentro do quadro.
        assert_eq!(crop_box(frame, client, 400, 300), (1, 32, 399, 268));
        // Minimizada ou sem área cliente à vista: o quadro todo.
        assert_eq!(crop_box(frame, r(-32000, -32000, -31800, -31900), 800, 600), (0, 0, 800, 600));
        let px: Vec<u8> = (0..4 * 4 * 3).map(|v| v as u8).collect();
        assert_eq!(cut(&px, 4, 1, 1, 2, 1), [20, 21, 22, 23, 24, 25, 26, 27]);
    }

    #[test]
    fn monitors_join_without_gaps_or_overlap() {
        let shot = |w: u32, h: u32, v: u8| Frame { w, h, bgra: vec![v; (w * h * 4) as usize], half: None };
        // 4K a 150% à esquerda e 1080p a 100% à direita, mais abaixo: posições em pixels de verdade.
        let j = join(&[(r(0, 0, 6, 4), shot(6, 4, 1)), (r(6, 1, 9, 3), shot(3, 2, 2))]).unwrap();
        assert_eq!((j.w, j.h), (9, 4));
        let at = |x: usize, y: usize| j.bgra[(y * 9 + x) * 4];
        assert_eq!((at(5, 1), at(6, 1), at(8, 2)), (1, 2, 2));
        // Fora dos dois monitores: preto opaco.
        assert_eq!(&j.bgra[8 * 4..][..4], &[0, 0, 0, 255]);
        assert_eq!(j.bgra.iter().filter(|&&v| v == 1).count(), 6 * 4 * 4);
        assert_eq!(j.bgra.iter().filter(|&&v| v == 2).count(), 3 * 2 * 4);
        // Monitor à esquerda do principal (coordenada negativa) e HDR nos dois.
        let hdr = |w: u32, h: u32| Frame { w, h, bgra: vec![9; (w * h * 4) as usize], half: Some(vec![7; (w * h * 4) as usize]) };
        let j = join(&[(r(-2, 0, 0, 1), hdr(2, 1)), (r(0, 0, 1, 1), hdr(1, 1))]).unwrap();
        assert_eq!((j.w, j.h, j.half.map(|h| h.len())), (3, 1, Some(12)));
        assert!(join(&[]).is_none());
    }

    #[test]
    fn cut_bitmap_is_refused() {
        // 3x2 em 24 bits: linhas de 12 bytes (9 com o enchimento até 4).
        assert!(super::dib_fits(40 + 24, 40, 3, 2, 3));
        assert!(!super::dib_fits(40 + 23, 40, 3, 2, 3));
        // Cabeçalho que se diz menor que o de verdade, e tamanhos que estouram a conta.
        assert!(!super::dib_fits(1000, 12, 3, 2, 3));
        assert!(!super::dib_fits(usize::MAX, 40, usize::MAX / 2, 3, 4));
    }

    #[test]
    fn sharing_state_toggles_affinity_flag() {
        let _ = set_sharing(false);
        assert!(!sharing());
        assert!(set_sharing(true));
        assert!(sharing());
        assert!(!set_sharing(true));
        assert!(set_sharing(false));
        assert!(!sharing());
    }

    #[test]
    fn half_table_exact_ieee754_values_and_cached_ptr() {
        let t1 = half_table();
        let t2 = half_table();
        assert!(std::ptr::eq(t1, t2));
        // +0.0 e -0.0
        assert_eq!(t1[0x0000], 0.0);
        assert_eq!(t1[0x8000], 0.0);
        // 1.0 (0x3C00) e -2.0 (0xC000)
        assert!((t1[0x3C00] - 1.0).abs() < 1e-6);
        assert!((t1[0xC000] - (-2.0)).abs() < 1e-6);
        // Subnormal mínimo (2^-24) e máximo subnormal (1023 * 2^-24)
        let min_sub = 1.0f32 / 16_777_216.0;
        assert!((t1[0x0001] - min_sub).abs() < 1e-12);
        assert!((t1[0x03FF] - 1023.0 * min_sub).abs() < 1e-10);
        // Infinitos e NaNs mapeiam para 0.0 finito (sem propagar NaN no tonemap)
        for bits in [0x7C00usize, 0xFC00, 0x7E00, 0x7FFF, 0xFFFF] {
            assert_eq!(t1[bits], 0.0);
            assert!(t1[bits].is_finite());
        }
    }

    #[test]
    fn capture_ext_config_roundtrip_bom_and_sanitization() {
        let cfg = CaptureExtConfig { image_format: IMG_FMT_JPEG, auto_copy_shots: true };
        let json = serde_json::to_string(&cfg).unwrap();
        assert_eq!(parse_ext_config(&json), cfg);
        // UTF-8 BOM + espaços
        let with_bom = format!("\u{feff}  {{\"image_format\": 2, \"auto_copy_shots\": true}} ");
        assert_eq!(parse_ext_config(&with_bom), CaptureExtConfig { image_format: IMG_FMT_WEBP, auto_copy_shots: true });
        // Valor inválido fora da faixa cai para PNG (0)
        assert_eq!(parse_ext_config("{\"image_format\": 99, \"auto_copy_shots\": true}"), CaptureExtConfig { image_format: IMG_FMT_PNG, auto_copy_shots: true });
        // JSON corrompido ou vazio cai para default seguro
        assert_eq!(parse_ext_config(""), CaptureExtConfig::default());
        assert_eq!(parse_ext_config("{invalido"), CaptureExtConfig::default());
        assert_eq!(fallback_png_path("C:\\Caps\\shot.webp"), "C:\\Caps\\shot.png");
        assert_eq!(fallback_png_path("C:\\Caps\\shot.WEBP"), "C:\\Caps\\shot.png");
    }

    #[test]
    fn recent_captures_filter_sort_and_limit() {
        assert_eq!(classify_capture_file("Prisma_2026.png"), Some(CaptureKind::Photo));
        assert_eq!(classify_capture_file("shot.JPG"), Some(CaptureKind::Photo));
        assert_eq!(classify_capture_file("shot.webp"), Some(CaptureKind::Photo));
        assert_eq!(classify_capture_file("Prisma_2026.mp4"), Some(CaptureKind::Video));
        assert_eq!(classify_capture_file("Prisma_replay_01.mp4"), Some(CaptureKind::Replay));
        assert_eq!(classify_capture_file("Prisma_2026.jxr"), None);
        assert_eq!(classify_capture_file("notes.txt"), None);

        let dir = std::env::temp_dir().join(format!("prisma_cap_recent_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["a.png", "b.jpg", "c.webp", "d.mp4", "e_replay.mp4", "f.png", "ignore.txt", "hdr.jxr"] {
            std::fs::write(dir.join(name), b"1234").unwrap();
        }
        let found = list_recent_captures_in_dirs(&[dir.as_path()], 5);
        assert_eq!(found.len(), 5);
        assert!(found.iter().all(|it| !it.name.ends_with(".txt") && !it.name.ends_with(".jxr")));
        assert!(found.iter().any(|it| it.kind == CaptureKind::Replay));
        assert_eq!(list_recent_captures_in_dirs(&[dir.as_path()], 0).len(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

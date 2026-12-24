//! Prévia com imagem: `--shader-preview=<perfil.txt>,<scene|bars|imagem>` (com `--shader-split` opcional).
//! Janela normal, redimensionável, com suporte a PNG/JPG/JPEG/BMP/WebP/JXR via WIC, recarregamento ao vivo
//! e comparação A/B interativa com arraste da divisória.

use std::cell::Cell;
use std::path::Path;
use std::time::Instant;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use prisma_shader::{chain::Engine, rtv, FullPass, Res};

const ID_TOGGLE_SPLIT: usize = 1001;
const ID_RESET_SPLIT: usize = 1002;
const KEY_B: usize = 0x42;
const KEY_R: usize = 0x52;
const KEY_S: usize = 0x53;

/// Copia a imagem original sem shader apenas à esquerda da coluna `k.x` (0 texturas extras).
const PS_COPY_CLIP: &str = r#"
Texture2D tex : register(t0);
SamplerState smp : register(s0);
cbuffer C : register(b0) { float4 k; };
float4 main(float4 p : SV_Position, float2 t : T) : SV_Target {
    if (p.x >= k.x) discard;
    return float4(tex.SampleLevel(smp, t, 0).rgb, 1);
}
"#;

#[derive(Clone, Copy)]
struct PreviewUi {
    split: Option<f32>,
    dragging: bool,
    vp_x: f32,
    vp_w: f32,
    hover_bar: bool,
    title_dirty: bool,
}

impl Default for PreviewUi {
    fn default() -> Self {
        Self {
            split: None,
            dragging: false,
            vp_x: 0.0,
            vp_w: 1.0,
            hover_bar: false,
            title_dirty: true,
        }
    }
}

thread_local! {
    static UI: Cell<PreviewUi> = Cell::new(PreviewUi::default());
}

/// Cena 2D de 320×240 feita aqui: céu em faixas, sol, morros, chão de tijolos e um boneco.
fn scene() -> (u32, u32, Vec<u8>) {
    let (w, h) = (320usize, 240usize);
    let mut px = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let hill = 150.0 + 18.0 * (x as f32 / 28.0).sin() + 8.0 * (x as f32 / 11.0).cos();
            let (dx, dy) = (x as i32 - 250, y as i32 - 44);
            let c = if (200..224).contains(&y) && (72..88).contains(&x) && (y < 206 || (76..84).contains(&x)) {
                if y < 206 { 0xf2c094 } else { 0xd83a3a } // boneco: cabeça e corpo
            } else if y >= 208 {
                if y % 8 == 0 || (x + if (y / 8) % 2 == 0 { 0 } else { 8 }) % 16 == 0 { 0x3a2416 } else { 0xa0522d }
            } else if y as f32 > hill {
                if (x / 4 + y / 4) % 7 == 0 { 0x2e7d32 } else { 0x43a047 }
            } else if dx * dx + dy * dy < 18 * 18 {
                0xffe066
            } else {
                [0x1e3a8a, 0x2549a8, 0x2d5bc4, 0x3b6fd8, 0x4f86e6, 0x6aa0f0, 0x8ab8f5, 0xa9cdf8][(y / 19).min(7)]
            };
            px[(y * w + x) * 4..][..4].copy_from_slice(&[c as u8, (c >> 8) as u8, (c >> 16) as u8, 255]);
        }
    }
    (w as u32, h as u32, px)
}

/// Barras de cor e uma escada de cinzas, 320×240.
fn bars() -> (u32, u32, Vec<u8>) {
    let (w, h) = (320usize, 240usize);
    let top = [0xc0c0c0, 0xc0c000, 0x00c0c0, 0x00c000, 0xc000c0, 0xc00000, 0x0000c0];
    let mut px = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let c = if y < 180 { top[x * 7 / w] } else { (x * 8 / w) as u32 * 0x242424 + 0x0f0f0f };
            px[(y * w + x) * 4..][..4].copy_from_slice(&[c as u8, (c >> 8) as u8, (c >> 16) as u8, 255]);
        }
    }
    (w as u32, h as u32, px)
}

/// Abre `.png`, `.jpg`, `.jpeg`, `.bmp`, `.webp`, `.jxr` (via WIC `capture::load_image` em BGRA),
/// com fallback para `decode_png`.
fn load_preview_image(path: &str) -> Res<(u32, u32, Vec<u8>)> {
    if let Some((w, h, px)) = crate::capture::load_image(path) {
        if w > 0 && h > 0 && px.len() >= w as usize * h as usize * 4 {
            return Ok((w, h, px));
        }
    }
    let bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    let (w, h, px) = crate::ui::icons::decode_png(&bytes).ok_or_else(|| format!("{path}: imagem que não abre"))?;
    if w == 0 || h == 0 || px.len() < w as usize * h as usize * 4 {
        return Err(format!("{path}: imagem vazia ou inválida").into());
    }
    Ok((w, h, px))
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_COMMAND => {
            let id = w.0 & 0xFFFF;
            let was_dragging = UI.with(|cell| {
                let mut st = cell.get();
                match id {
                    ID_TOGGLE_SPLIT => {
                        let prev = st.dragging;
                        st.split = if st.split.is_some() { None } else { Some(0.5) };
                        st.dragging = false;
                        st.hover_bar = false;
                        st.title_dirty = true;
                        cell.set(st);
                        prev
                    }
                    ID_RESET_SPLIT => {
                        st.split = Some(0.5);
                        st.title_dirty = true;
                        cell.set(st);
                        false
                    }
                    _ => false,
                }
            });
            if was_dragging {
                let _ = ReleaseCapture();
            }
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            let was_dragging = UI.with(|cell| {
                let mut st = cell.get();
                if w.0 == KEY_B || w.0 == KEY_S {
                    let prev = st.dragging;
                    st.split = if st.split.is_some() { None } else { Some(0.5) };
                    st.dragging = false;
                    st.hover_bar = false;
                    st.title_dirty = true;
                    cell.set(st);
                    return prev;
                } else if w.0 == KEY_R {
                    st.split = Some(0.5);
                    st.title_dirty = true;
                    cell.set(st);
                } else if w.0 == VK_LEFT.0 as usize {
                    if let Some(r) = st.split {
                        st.split = Some((r - 0.05).clamp(super::SPLIT_MIN, super::SPLIT_MAX));
                        st.title_dirty = true;
                        cell.set(st);
                    }
                } else if w.0 == VK_RIGHT.0 as usize {
                    if let Some(r) = st.split {
                        st.split = Some((r + 0.05).clamp(super::SPLIT_MIN, super::SPLIT_MAX));
                        st.title_dirty = true;
                        cell.set(st);
                    }
                }
                false
            });
            if was_dragging {
                let _ = ReleaseCapture();
            }
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let mx = (l.0 & 0xFFFF) as i16 as f32;
            let start_drag = UI.with(|cell| {
                let mut st = cell.get();
                if st.split.is_some() && st.vp_w > 1.0 {
                    st.dragging = true;
                    st.split = Some(((mx - st.vp_x) / st.vp_w).clamp(super::SPLIT_MIN, super::SPLIT_MAX));
                    st.title_dirty = true;
                    cell.set(st);
                    true
                } else {
                    false
                }
            });
            if start_drag {
                SetCapture(h);
                return LRESULT(0);
            }
        }
        WM_MOUSEMOVE => {
            let mx = (l.0 & 0xFFFF) as i16 as f32;
            UI.with(|cell| {
                let mut st = cell.get();
                if st.dragging && st.vp_w > 1.0 {
                    st.split = Some(((mx - st.vp_x) / st.vp_w).clamp(super::SPLIT_MIN, super::SPLIT_MAX));
                    st.hover_bar = true;
                    st.title_dirty = true;
                    cell.set(st);
                } else if let Some(r) = st.split {
                    let bar_x = st.vp_x + st.vp_w * r.clamp(super::SPLIT_MIN, super::SPLIT_MAX);
                    st.hover_bar = (mx - bar_x).abs() <= 12.0;
                    cell.set(st);
                } else if st.hover_bar {
                    st.hover_bar = false;
                    cell.set(st);
                }
            });
        }
        WM_LBUTTONUP | WM_CAPTURECHANGED => {
            let was = UI.with(|cell| {
                let mut st = cell.get();
                let prev = st.dragging;
                st.dragging = false;
                cell.set(st);
                prev
            });
            if was && m == WM_LBUTTONUP {
                let _ = ReleaseCapture();
            }
        }
        WM_SETCURSOR if (l.0 & 0xFFFF) as u32 == HTCLIENT => {
            let want_resize = UI.with(|cell| {
                let st = cell.get();
                st.dragging || st.hover_bar
            });
            if want_resize {
                if let Ok(cur) = LoadCursorW(None, IDC_SIZEWE) {
                    SetCursor(Some(cur));
                    return LRESULT(1);
                }
            }
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(h, m, w, l)
}

pub fn run(arg: &str) -> Res<()> {
    // O perfil sempre termina em .txt: a imagem depois da vírgula pode ter vírgulas no caminho.
    let cut = arg.to_ascii_lowercase().find(".txt,").ok_or("uso: --shader-preview=<perfil.txt>,<scene|bars|imagem>")? + 4;
    let (path, what) = (Path::new(&arg[..cut]), arg[cut + 1..].trim_matches('"'));
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let (iw, ih, px) = match what {
        "scene" => scene(),
        "bars" => bars(),
        f => load_preview_image(f)?,
    };
    let d = crate::capture::d3d()?;
    let (img, srv) = super::texture(&d.dev, iw, ih, DXGI_FORMAT_B8G8R8A8_UNORM, false)?;
    unsafe { d.ctx.UpdateSubresource(&img, 0, None, px.as_ptr() as *const _, iw * 4, 0) };
    let mut eng = Engine::open(path, &d.dev, false)?;
    let copy_clip = FullPass::new(&d.dev, PS_COPY_CLIP)?;
    let solid = FullPass::new(&d.dev, super::PS_SOLID)?;

    let start_split = std::env::args().any(|a| a == "--shader-split").then_some(0.5f32);
    UI.with(|cell| {
        cell.set(PreviewUi {
            split: start_split,
            title_dirty: true,
            ..PreviewUi::default()
        });
    });

    let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let hwnd = unsafe {
        crate::overlays::register(w!("PrismaShaderPreview"), wndproc);
        let hmenu = CreateMenu()?;
        let _ = AppendMenuW(hmenu, MF_STRING, ID_TOGGLE_SPLIT, w!("Comparar A/B (B)"));
        let _ = AppendMenuW(hmenu, MF_STRING, ID_RESET_SPLIT, w!("Centralizar 50% (R)"));
        // Cerca de 3× a imagem, sem passar da tela.
        let k = (900.0 / iw.max(ih) as f32).clamp(1.0, 4.0);
        let mut r = RECT { left: 0, top: 0, right: (iw as f32 * k) as i32, bottom: (ih as f32 * k) as i32 };
        let _ = AdjustWindowRect(&mut r, WS_OVERLAPPEDWINDOW, true);
        let title = HSTRING::from(format!("Prisma · prévia · {stem}"));
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("PrismaShaderPreview"),
            &title,
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            r.right - r.left,
            r.bottom - r.top,
            None,
            Some(hmenu),
            None,
            None,
        )?
    };
    let factory: IDXGIFactory2 = unsafe { d.dev.cast::<IDXGIDevice>()?.GetAdapter()?.GetParent()? };
    let desc = DXGI_SWAP_CHAIN_DESC1 {
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: 2,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
        ..Default::default()
    };
    let swap = unsafe { factory.CreateSwapChainForHwnd(&d.dev, hwnd, &desc, None, None)? };
    let (mut size, mut polled) = ((0u32, 0u32), Instant::now());
    loop {
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    return Ok(());
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if polled.elapsed().as_millis() >= 250 {
                polled = Instant::now();
                eng.poll(&d.dev);
            }
            let mut rc = RECT::default();
            GetClientRect(hwnd, &mut rc)?;
            let (cw, ch) = (rc.right.max(1) as u32, rc.bottom.max(1) as u32);
            if IsIconic(hwnd).as_bool() {
                std::thread::sleep(std::time::Duration::from_millis(50));
                continue;
            }
            if (cw, ch) != size {
                swap.ResizeBuffers(2, cw, ch, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SWAP_CHAIN_FLAG(0))?;
                size = (cw, ch);
            }
            // A imagem inteira no meio da janela, na proporção dela.
            let k = (cw as f32 / iw as f32).min(ch as f32 / ih as f32);
            let (vw, vh) = ((iw as f32 * k).round(), (ih as f32 * k).round());
            let vp = [((cw as f32 - vw) / 2.0).floor(), ((ch as f32 - vh) / 2.0).floor(), vw, vh];

            let (split, update_title) = UI.with(|cell| {
                let mut st = cell.get();
                st.vp_x = vp[0];
                st.vp_w = vp[2].max(1.0);
                let dirty = st.title_dirty;
                st.title_dirty = false;
                cell.set(st);
                (st.split, dirty)
            });
            if update_title {
                let title_txt = match split {
                    Some(r) => format!(
                        "Prisma · prévia · {stem} · Comparar A/B {}% (arraste a linha · B desliga)",
                        (r.clamp(super::SPLIT_MIN, super::SPLIT_MAX) * 100.0).round() as u32
                    ),
                    None => format!("Prisma · prévia · {stem} · B = Comparar A/B · segure clique = original"),
                };
                let _ = SetWindowTextW(hwnd, &HSTRING::from(title_txt));
            }

            let out = rtv(&d.dev, &swap.GetBuffer::<ID3D11Texture2D>(0)?)?;
            d.ctx.ClearRenderTargetView(&out, &[0.0, 0.0, 0.0, 1.0]);
            if !eng.profile.on {
                eng.bypass(&d.ctx, &srv, &out, vp)?;
            } else if let Some(ratio) = split {
                eng.render(&d.dev, &d.ctx, (&img, &srv), (iw, ih), &out, vp)?;
                let split_x = super::split_viewport_px(ratio, vp[0] as i32, vp[2].max(0.0) as u32, cw);
                if split_x > 0 {
                    copy_clip.draw(&d.ctx, &srv, &out, vp, [split_x as f32, 0.0, 0.0, 0.0])?;
                }
                if cw >= 2 && vp[3] > 0.0 {
                    let lx = split_x.saturating_sub(1).min(cw - 2) as f32;
                    let _ = solid.draw(&d.ctx, &srv, &out, [(lx - 1.0).max(0.0), vp[1], 4.0f32.min(cw as f32), vp[3]], [0.05, 0.05, 0.08, 1.0]);
                    let _ = solid.draw(&d.ctx, &srv, &out, [lx, vp[1], 2.0, vp[3]], [0.95, 0.98, 1.0, 1.0]);
                    let gh = 36.0f32.min(vp[3] * 0.4);
                    let gy = vp[1] + (vp[3] - gh) * 0.5;
                    let _ = solid.draw(&d.ctx, &srv, &out, [(lx - 3.0).max(0.0), (gy - 1.0).max(vp[1]), 8.0f32.min(cw as f32), gh + 2.0], [0.05, 0.05, 0.08, 1.0]);
                    let _ = solid.draw(&d.ctx, &srv, &out, [(lx - 2.0).max(0.0), gy, 6.0f32.min(cw as f32), gh], [0.35, 0.78, 1.0, 1.0]);
                }
            } else {
                let mut cur = POINT::default();
                let _ = GetCursorPos(&mut cur);
                let pressed = GetAsyncKeyState(VK_LBUTTON.0 as i32) < 0 && GetForegroundWindow() == hwnd && WindowFromPoint(cur) == hwnd;
                if pressed {
                    eng.bypass(&d.ctx, &srv, &out, vp)?;
                } else {
                    eng.render(&d.dev, &d.ctx, (&img, &srv), (iw, ih), &out, vp)?;
                }
            }
            swap.Present(1, DXGI_PRESENT(0)).ok()?;
        }
    }
}

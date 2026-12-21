//! HDR próprio 10x: o jogo desenha num buffer nosso, e a cadeia de troca de verdade vira FP16 scRGB.
//! Shaders HLSL e assinatura raiz D3D12 são pré-compilados em tempo de build (`hook/build.rs` -> `.dxbc`)
//! sem carregar `d3dcompiler_47.dll` dentro do processo do jogo.
//! No `Present`, um passe de tela cheia aplica:
//! - Debanding multi-tap (4 amostras) + dithering IGN sub-LSB em SDR de 8 bits antes da expansão;
//! - Expansão perceptual em Oklab / ICtCp preservando matiz (0° de desvio até 4.000+ nits) + compressão
//!   suave de gamut BT.2020 e ombro hiperbólico C1 no pico (sem recorte duro por canal);
//! - Perceptual Black Floor Fix (curva shadow-toe em luminância perceptual), OLED Anti-ABL suave,
//!   Auto-Knee dinâmico sem flicker, Inspetor ao vivo (Mapa de Nits / Gamut BT.2020 / Dividido) e
//!   detecção dinâmica de `Win+Alt+B` sem reiniciar o jogo.
//!
//! Separação da interface usa Lazy Scene Copy (0 cópias sem HUD, no máximo 1 cópia imediatamente antes
//! do 1º desenho de interface) e cache leve de viewport/RTV/SRV sem churn COM por draw call.

use std::cell::Cell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Mutex, MutexGuard};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITORINFOEXW, MONITOR_DEFAULTTONEAREST};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowLongW, IsWindow, SetWindowLongW, SetWindowPos, GWL_STYLE, HWND_TOP,
    SWP_ASYNCWINDOWPOS, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_NOZORDER,
    WS_CAPTION, WS_THICKFRAME,
};

use crate::{hdr12, patch, scan, unpatch, Ptr, Shared, HDR_FLAG_ANTI_ABL, HDR_FLAG_AUTO_KNEE, HDR_FLAG_FSE_PROMOTE};

const SLOT_CREATE: usize = 10;
const SLOT_CREATE_HWND: usize = 15;
const SLOT_GET_BUFFER: usize = 9;
const SLOT_SET_FULLSCREEN: usize = 10;
const SLOT_GET_DESC: usize = 12;
const SLOT_RESIZE: usize = 13;
const SLOT_GET_DESC1: usize = 18;
const SLOT_CHECK_COLOR_SPACE: usize = 37;
const SLOT_SET_COLOR_SPACE: usize = 38;
const SLOT_RESIZE1: usize = 39;
const SLOT_CREATE_SRV: usize = 7;
const SLOT_CREATE_UAV: usize = 8;
const SLOT_CREATE_RTV: usize = 9;
const SLOT_PS_SET_SRV: usize = 8;
const SLOT_DRAW_INDEXED: usize = 12;
const SLOT_DRAW: usize = 13;
const SLOT_DRAW_INDEXED_INSTANCED: usize = 20;
const SLOT_DRAW_INSTANCED: usize = 21;
const SLOT_OM_SET: usize = 33;
const SLOT_OM_SET_UAV: usize = 34;
const SLOT_RS_SET_VIEWPORTS: usize = 44;
const GDI_COMPATIBLE: u32 = 4;
const USAGE_UAV: u32 = 0x400;
/// Intervalo de verificação do estado ao vivo de HDR do Windows (`Win+Alt+B`).
const HDR_POLL_MS: u64 = 250;

/// Blobs DXBC pré-compilados pelo `hook/build.rs` (`D3DCOMPILE_OPTIMIZATION_LEVEL3`).
pub(crate) const VS_DXBC: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/hdr_vs.dxbc"));
pub(crate) const PS_DXBC: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/hdr_ps.dxbc"));
pub(crate) const CS_DXBC: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/hdr_cs.dxbc"));
pub(crate) const RS_DXBC: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/hdr_rs.dxbc"));

type Create = unsafe extern "system" fn(Ptr, Ptr, *const DXGI_SWAP_CHAIN_DESC, *mut Ptr) -> HRESULT;
type CreateHwnd = unsafe extern "system" fn(Ptr, Ptr, HWND, *const DXGI_SWAP_CHAIN_DESC1, *const DXGI_SWAP_CHAIN_FULLSCREEN_DESC, Ptr, *mut Ptr) -> HRESULT;
type GetBuffer = unsafe extern "system" fn(Ptr, u32, *const GUID, *mut Ptr) -> HRESULT;
type SetFullscreen = unsafe extern "system" fn(Ptr, BOOL, Ptr) -> HRESULT;
type GetDesc = unsafe extern "system" fn(Ptr, *mut DXGI_SWAP_CHAIN_DESC) -> HRESULT;
type GetDesc1 = unsafe extern "system" fn(Ptr, *mut DXGI_SWAP_CHAIN_DESC1) -> HRESULT;
type Resize = unsafe extern "system" fn(Ptr, u32, u32, u32, DXGI_FORMAT, u32) -> HRESULT;
type Resize1 = unsafe extern "system" fn(Ptr, u32, u32, u32, DXGI_FORMAT, u32, *const u32, *const Ptr) -> HRESULT;
type SetColorSpace = unsafe extern "system" fn(Ptr, DXGI_COLOR_SPACE_TYPE) -> HRESULT;
type CheckColorSpace = unsafe extern "system" fn(Ptr, DXGI_COLOR_SPACE_TYPE, *mut u32) -> HRESULT;
type OmSet = unsafe extern "system" fn(Ptr, u32, *const Ptr, Ptr);
type OmSetUav = unsafe extern "system" fn(Ptr, u32, *const Ptr, Ptr, u32, u32, *const Ptr, *const u32);
type SetViewports = unsafe extern "system" fn(Ptr, u32, *const D3D11_VIEWPORT);
type PsSetSrv = unsafe extern "system" fn(Ptr, u32, u32, *const Ptr);
type Draw = unsafe extern "system" fn(Ptr, u32, u32);
type DrawIndexed = unsafe extern "system" fn(Ptr, u32, u32, i32);
type DrawInstanced = unsafe extern "system" fn(Ptr, u32, u32, u32, u32);
type DrawIndexedInstanced = unsafe extern "system" fn(Ptr, u32, u32, u32, i32, u32);
type CreateView = unsafe extern "system" fn(Ptr, Ptr, *const c_void, *mut Ptr) -> HRESULT;

static OLD_CREATE: AtomicUsize = AtomicUsize::new(0);
static OLD_CREATE_HWND: AtomicUsize = AtomicUsize::new(0);
static OLD_GET_BUFFER: AtomicUsize = AtomicUsize::new(0);
static OLD_SET_FULLSCREEN: AtomicUsize = AtomicUsize::new(0);
static OLD_GET_DESC: AtomicUsize = AtomicUsize::new(0);
static OLD_GET_DESC1: AtomicUsize = AtomicUsize::new(0);
static OLD_RESIZE: AtomicUsize = AtomicUsize::new(0);
static OLD_RESIZE1: AtomicUsize = AtomicUsize::new(0);
static OLD_SET_COLOR_SPACE: AtomicUsize = AtomicUsize::new(0);
static OLD_CREATE_SRV: AtomicUsize = AtomicUsize::new(0);
static OLD_CREATE_UAV: AtomicUsize = AtomicUsize::new(0);
static OLD_CREATE_RTV: AtomicUsize = AtomicUsize::new(0);
static OLD_CHECK_COLOR_SPACE: AtomicUsize = AtomicUsize::new(0);
static OLD_PS_SET_SRV: AtomicUsize = AtomicUsize::new(0);
static OLD_RS_SET_VIEWPORTS: AtomicUsize = AtomicUsize::new(0);
static OLD_OM_SET: AtomicUsize = AtomicUsize::new(0);
static OLD_OM_SET_UAV: AtomicUsize = AtomicUsize::new(0);
static OLD_DRAW: AtomicUsize = AtomicUsize::new(0);
static OLD_DRAW_INDEXED: AtomicUsize = AtomicUsize::new(0);
static OLD_DRAW_INSTANCED: AtomicUsize = AtomicUsize::new(0);
static OLD_DRAW_INDEXED_INSTANCED: AtomicUsize = AtomicUsize::new(0);
static PROXIES: Mutex<Vec<Proxy>> = Mutex::new(Vec::new());
static UPGRADED: Mutex<Vec<UpgradedChain>> = Mutex::new(Vec::new());

struct UpgradedChain {
    chain: usize,
    added_flags: u32,
    wait_handle: usize,
}

#[link(name = "kernel32")]
extern "system" {
    fn WaitForSingleObject(h: Ptr, ms: u32) -> u32;
    fn GetTickCount64() -> u64;
}

/// Verifica suporte real da fábrica a `DXGI_FEATURE_PRESENT_ALLOW_TEARING` e devolve flags seguras a acrescentar.
unsafe fn swap_upgrade_flags(factory: Ptr, orig_flags: u32, windowed: bool, msaa: u32) -> u32 {
    if !crate::swap_upgrade_wanted() || !windowed || msaa > 1 {
        return 0;
    }
    let mut added = 0u32;
    let allow_tearing = DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING.0 as u32;
    let waitable = DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0 as u32;
    if orig_flags & allow_tearing == 0 {
        if let Some(unk) = IUnknown::from_raw_borrowed(&factory) {
            if let Ok(f5) = unk.cast::<IDXGIFactory5>() {
                let mut supported = FALSE;
                if f5
                    .CheckFeatureSupport(
                        DXGI_FEATURE_PRESENT_ALLOW_TEARING,
                        &mut supported as *mut _ as *mut c_void,
                        std::mem::size_of::<BOOL>() as u32,
                    )
                    .is_ok()
                    && supported.as_bool()
                {
                    added |= allow_tearing;
                }
            }
        }
    }
    if orig_flags & waitable == 0 {
        added |= waitable;
    }
    added
}

/// Registra uma cadeia que recebeu Upgrade de Swapchain, configura `SetMaximumFrameLatency(1)` e guarda o waitable handle.
unsafe fn register_upgraded(chain: Ptr, added_flags: u32) {
    if chain.is_null() {
        return;
    }
    let waitable = DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0 as u32;
    let mut wait_handle = 0usize;
    if added_flags & waitable != 0 {
        if let Some(sc) = IDXGISwapChain::from_raw_borrowed(&chain) {
            if let Ok(sc2) = sc.cast::<IDXGISwapChain2>() {
                let _ = sc2.SetMaximumFrameLatency(1);
                let h = sc2.GetFrameLatencyWaitableObject();
                if !h.is_invalid() {
                    wait_handle = h.0 as usize;
                }
            }
        }
    }
    let mut list = UPGRADED.lock().unwrap_or_else(|e| e.into_inner());
    list.retain(|u| {
        if u.chain == chain as usize {
            if u.wait_handle != 0 && u.wait_handle != wait_handle {
                let _ = CloseHandle(HANDLE(u.wait_handle as *mut _));
            }
            false
        } else {
            true
        }
    });
    list.push(UpgradedChain { chain: chain as usize, added_flags, wait_handle });
    if let Some(s) = shared() {
        s.swap_upgraded.store(1, Relaxed);
    }
}

/// Aguarda o `FrameLatencyWaitableObject` da cadeia atualizada (teto de 100 ms para nunca travar).
pub(crate) unsafe fn wait_upgraded(chain: Ptr, flags: u32) {
    if flags & crate::PRESENT_TEST != 0 || chain.is_null() {
        return;
    }
    let h = {
        let list = UPGRADED.lock().unwrap_or_else(|e| e.into_inner());
        list.iter().find(|u| u.chain == chain as usize).map_or(0, |u| u.wait_handle)
    };
    if h != 0 {
        WaitForSingleObject(h as Ptr, 100);
    }
}

/// Como saiu o último quadro, em `Shared::hdr_split`.
pub const SPLIT_NONE: u32 = 0; // nada desenhado depois de um passe de tela cheia: tudo junto, como antes
pub const SPLIT_ON: u32 = 1; // cena guardada e interface separada
pub const SPLIT_LATE: u32 = 2; // passe de tela cheia depois da interface: tudo junto
pub const SPLIT_OFF: u32 = 3; // brilho da interface em zero
/// O que o jogo entrega, em `Shared::hdr_native`.
pub const MODE_SDR: u32 = 0;
pub const MODE_HDR10: u32 = 1;
pub const MODE_SCRGB: u32 = 2;

/// Separação da interface no quadro da vez (Lazy Scene Copy):
/// - `PHASE_NONE`: nenhum passe de tela cheia visto ainda neste quadro;
/// - `PHASE_SCENE`: cena candidata no backbuffer (ainda NÃO copiada!);
/// - `PHASE_UI`: cópia única executada imediatamente antes do 1º draw de UI;
/// - `PHASE_LATE`: passe de tela cheia depois da interface (separação invalidada no quadro).
pub(crate) const PHASE_NONE: u32 = 0;
pub(crate) const PHASE_SCENE: u32 = 1;
pub(crate) const PHASE_UI: u32 = 2;
pub(crate) const PHASE_LATE: u32 = 3;

/// shortcut: um proxy só separa a interface (o mais novo); jogo com duas janelas D3D11 fica sem na outra.
static CTX: AtomicUsize = AtomicUsize::new(0);
/// O buffer do jogo que separa, e o tamanho dele (largura << 32 | altura). Zero: nenhum.
static TEX: AtomicUsize = AtomicUsize::new(0);
static SIZE: AtomicU64 = AtomicU64::new(0);
static ON_BB: AtomicBool = AtomicBool::new(false);
static PHASE: AtomicU32 = AtomicU32::new(PHASE_NONE);
/// Estado em cache de viewport, RTVs e máscara de SRVs do contexto imediato (zero COM churn por draw e zero ponteiros SRV guardados).
static VP_FULL: AtomicBool = AtomicBool::new(false);
static VP_SEEN: AtomicBool = AtomicBool::new(false);
static BB_RTVS: [AtomicUsize; 4] = [const { AtomicUsize::new(0) }; 4];
static NON_BB_RTVS: [AtomicUsize; 8] = [const { AtomicUsize::new(0) }; 8];
static NON_BB_NEXT: AtomicUsize = AtomicUsize::new(0);
/// Bits 0..4: slot tem SRV de tela cheia; bits 4..8: slot já observado desde a última sincronização.
static PS_SRV_STATE: AtomicU32 = AtomicU32::new(0);
/// Cache lock-free (16 entradas): ponteiro SRV vivo -> 1 (pequeno/UI) ou 2 (tamanho de tela).
static SRV_CACHE_KEY: [AtomicUsize; 16] = [const { AtomicUsize::new(0) }; 16];
static SRV_CACHE_VAL: [AtomicU32; 16] = [const { AtomicU32::new(0) }; 16];
static SRV_CACHE_NEXT: AtomicUsize = AtomicUsize::new(0);

/// Pico que a tela do jogo informa ao Windows (bits de f32), atualizado na criação e no `Win+Alt+B`.
static SCREEN_PEAK: AtomicU32 = AtomicU32::new(0);

thread_local! {
    /// Nosso código rodando nesta linha (criar, redimensionar, desenhar, o resto do Present): os
    /// ganchos deixam passar direto. Evita trava dupla e mostra a cadeia de verdade a overlays.
    pub(crate) static INSIDE: Cell<bool> = const { Cell::new(false) };
}

/// Fonte HLSL única compartilhada entre D3D11/D3D12 (pré-compilada em `hook/build.rs` para `.dxbc`)
/// e Vulkan (compilada/validada para SPIR-V pelo teste `spirv_matches_hlsl` em `hdrvk.rs`).
/// Em builds release não vai para o binário: apenas os blobs `.dxbc` / `.spv` pré-compilados são embutidos.
#[cfg(test)]
pub(crate) const SHADER: &str = r#"
// @PRISMA_HLSL_BEGIN
#ifdef VULKAN
[[vk::binding(0)]] Texture2D<float4> tex;
[[vk::binding(1)]] Texture2D<float4> scene;
[[vk::push_constant]] cbuffer C {
    float paper, peak, gamma, sat, boost, black, ui;
    uint srgb, on, split, mode;
    float src_peak, src_black, src_paper, contrast;
    uint flags;
    float black_toe, abl_gain;
    uint inspector, win_hdr;
};
#ifdef SCAN
[[vk::binding(2)]] RWByteAddressBuffer hist;
#endif
#else
Texture2D<float4> tex : register(t0);
Texture2D<float4> scene : register(t1);
cbuffer C : register(b0) {
    float paper, peak, gamma, sat, boost, black, ui;
    uint srgb, on, split, mode;
    float src_peak, src_black, src_paper, contrast;
    uint flags;
    float black_toe, abl_gain;
    uint inspector, win_hdr;
};
#ifdef SCAN
RWByteAddressBuffer hist : register(u0);
#endif
#define RS "RootConstants(num32BitConstants=20, b0), DescriptorTable(SRV(t0, numDescriptors=2)), UAV(u0)"
#endif

static const float3 LUM = float3(0.2126, 0.7152, 0.0722);
static const float3 LUM2020 = float3(0.2627, 0.6780, 0.0593);
static const float3x3 BT2020_TO_709 = {
     1.6604910, -0.5876411, -0.0728499,
    -0.1245505,  1.1328999, -0.0083494,
    -0.0181508, -0.1005789,  1.1187297
};
static const float3x3 BT709_TO_2020 = {
    0.6274039, 0.3292830, 0.0433131,
    0.0690973, 0.9195404, 0.0113623,
    0.0163914, 0.0880133, 0.8955953
};
// Björn Ottosson Oklab (D65): linearidade perceptual de matiz de 0 a 4000+ nits (sem desvio para amarelo).
static const float3x3 RGB709_TO_LMS = {
    0.4122214708, 0.5363325363, 0.0514459929,
    0.2119034982, 0.6806995451, 0.1073969566,
    0.0883024619, 0.2817188376, 0.6299787005
};
static const float3x3 LMS_TO_OKLAB = {
    0.2104542553,  0.7936177850, -0.0040720468,
    1.9779984951, -2.4285922050,  0.4505937099,
    0.0259040371,  0.7827717662, -0.8086757660
};
static const float3x3 OKLAB_TO_LMS = {
    1.0,  0.3963377774,  0.2158037573,
    1.0, -0.1055613458, -0.0638541728,
    1.0, -0.0894841775, -1.2914855480
};
static const float3x3 LMS_TO_RGB709 = {
     4.0767416621, -3.3077115913,  0.2309699292,
    -1.2684380046,  2.6097574011, -0.3413193965,
    -0.0041960863, -0.7034186147,  1.7076147010
};

float4 vs(uint id : SV_VertexID) : SV_Position {
    float2 t = float2((id << 1) & 2, id & 2);
    return float4(t * float2(2, -2) + float2(-1, 1), 0, 1);
}
float3 encode_srgb(float3 l) { return l <= 0.0031308 ? l * 12.92 : 1.055 * pow(max(l, 0), 1 / 2.4) - 0.055; }
float3 decode_srgb(float3 v) { return v <= 0.04045 ? v / 12.92 : pow(max((v + 0.055) / 1.055, 0), 2.4); }
float3 pq_nits(float3 v) {
    float3 e = pow(saturate(v), 1 / 78.84375);
    return 10000 * pow(max(e - 0.8359375, 0) / (18.8515625 - 18.6875 * e), 1 / 0.1593017578125);
}
float pq_of(float n) {
    float y = pow(saturate(n / 10000), 0.1593017578125);
    return pow((0.8359375 + 18.8515625 * y) / (1 + 18.6875 * y), 78.84375);
}
float nits_of(float e) { return pq_nits(e.xxx).x; }
float3 cbrt_signed(float3 v) { return sign(v) * pow(max(abs(v), 1e-12), 1.0 / 3.0); }
float3 rgb709_to_oklab(float3 nits709) {
    float3 lms = mul(RGB709_TO_LMS, nits709 * 0.01);
    return mul(LMS_TO_OKLAB, cbrt_signed(lms));
}
float3 oklab_to_rgb709(float3 lab) {
    float3 lms_c = mul(OKLAB_TO_LMS, lab);
    return mul(LMS_TO_RGB709, lms_c * lms_c * lms_c) * 100.0;
}
// Interleaved Gradient Noise (espectro tipo blue-noise de alta frequência, zero textura).
float ign(float2 xy) {
    return frac(52.9829189 * frac(dot(xy, float2(0.06711056, 0.00583715))));
}
// Perceptual Black Floor Fix: curva C-infinito estritamente monotônica localizada nas sombras (0..12*toe).
// Remove cinza elevado (Starfield/Cyberpunk) sem esmagar detalhes nem deslocar matiz escuro.
float black_floor_toe(float y, float toe) {
    if (toe <= 1e-5 || y <= 0.0) return max(y, 0.0);
    float d = y + toe;
    float soft = (y * y * y) / (d * d);
    float w = smoothstep(0.0, 12.0 * toe, y);
    return lerp(soft, y, w);
}
// Contraste: curva em S no valor codificado (0 a 1), presa no preto, no meio e no branco; a inclinação no
// meio é 1 + contrast. Zero devolve o mesmo valor.
float3 contrasted(float3 c) {
    float p = 1 + contrast;
    return c < 0.5 ? 0.5 * pow(2 * c, p) : 1 - 0.5 * pow(2 - 2 * c, p);
}
// BT.2390: o que o jogo entrega, de lb a lw nits, cabe no preto e no pico da tela. Abaixo do joelho fica
// igual; acima, uma curva de Hermite encosta no pico; o preto da tela entra pelo termo (1-e)^4.
float eetf(float n, float lb, float lw) {
    float pb = pq_of(lb), range = max(pq_of(lw) - pb, 1e-4);
    float e = max(pq_of(n) - pb, 0) / range;
    float lo = max(pq_of(black) - pb, 0) / range, hi = (pq_of(peak) - pb) / range;
    float ks = 1.5 * hi - 0.5;
    if (e > ks && ks < 1) {
        float t = saturate((e - ks) / (1 - ks)), t2 = t * t, t3 = t2 * t;
        e = (2 * t3 - 3 * t2 + 1) * ks + (t3 - 2 * t2 + t) * (1 - ks) + (-2 * t3 + 3 * t2) * hi;
    }
    e += lo * pow(saturate(1 - e), 4);
    return nits_of(e * range + pb);
}
// Compressão suave de gamut BT.2020 (projeção constante em luminância) + contenção exata de pico.
// Dentro de [0, peak_lim] é identidade 1:1 (zero perda de pico e zero duplo tone-mapping após BT.2390 EETF).
// Devolve RGB709 scRGB em nits e escreve em `pre_peak` o máximo pré-contenção para alerta de clipping.
float3 compress_bt2020_peak(float3 nits709, float peak_lim, out float pre_peak) {
    float3 c20 = mul(BT709_TO_2020, nits709);
    float y20 = max(dot(c20, LUM2020), 0.0);
    float min20 = min(c20.r, min(c20.g, c20.b));
    if (min20 < 0.0) {
        float t = y20 / max(y20 - min20, 1e-6);
        c20 = lerp(y20.xxx, c20, saturate(t));
    }
    float max20 = max(c20.r, max(c20.g, c20.b));
    pre_peak = max20;
    if (max20 > peak_lim && peak_lim > 1e-3) {
        // Escala uniforme no teto preserva matiz Oklab com 0,000° de desvio (Oklab(k*RGB) = k^(1/3)*Oklab(RGB)).
        c20 *= (peak_lim / max20);
    }
    c20 = clamp(c20, 0.0, peak_lim);
    return mul(BT2020_TO_709, c20);
}
// Grade perceptual em Oklab: saturação, Black Floor Toe, expansão de luminância e Anti-ABL preservando matiz.
float3 perceptual_grade(float3 nits709, float lum_scale, float peak_lim, out float pre_peak) {
    float3 lab = rgb709_to_oklab(nits709);
    lab.yz *= sat;
    float y_in = max(dot(nits709, LUM), 0.0);
    float toe_ratio = 1.0;
    if (black_toe > 1e-5 && y_in > 1e-6) {
        toe_ratio = saturate(black_floor_toe(y_in, black_toe) / y_in);
    }
    float total_scale = max(lum_scale * toe_ratio * abl_gain, 0.0);
    lab *= total_scale > 0.0 ? pow(total_scale, 1.0 / 3.0) : 0.0;
    float3 graded = oklab_to_rgb709(lab);
    return compress_bt2020_peak(graded, peak_lim, pre_peak);
}
// Debanding 4-tap preservador de bordas + dithering IGN triangular-PDF sub-LSB em SDR de 8 bits.
float3 load_sdr_code(int2 xy, int2 lim) {
    float3 r = tex.Load(int3(clamp(xy, int2(0, 0), lim), 0)).rgb;
    return saturate(srgb ? encode_srgb(saturate(r)) : r);
}
float3 deband_sdr(int2 xy, float3 c) {
    uint w, h;
    tex.GetDimensions(w, h);
    int2 lim = int2(max((int)w - 1, 0), max((int)h - 1, 0));
    float n1 = ign(float2(xy));
    float n2 = ign(float2(xy) + float2(17.0, 31.0));
    float rad = 2.0 + n1 * 10.0;
    float ang = n2 * 6.2831853;
    int2 d1 = int2(round(float2(cos(ang), sin(ang)) * rad));
    int2 d2 = int2(-d1.y, d1.x);
    float3 c0 = load_sdr_code(xy + d1, lim);
    float3 c1 = load_sdr_code(xy - d1, lim);
    float3 c2 = load_sdr_code(xy + d2, lim);
    float3 c3 = load_sdr_code(xy - d2, lim);
    float3 avg = 0.25 * (c0 + c1 + c2 + c3);
    float3 ad = abs(c - avg);
    float diff = max(ad.r, max(ad.g, ad.b));
    float3 sp = max(max(abs(c0 - c), abs(c1 - c)), max(abs(c2 - c), abs(c3 - c)));
    float spread = max(sp.r, max(sp.g, sp.b));
    const float thresh = 0.0063;
    if (diff < thresh && spread < thresh * 2.2) {
        c = lerp(avg, c, smoothstep(thresh * 0.45, thresh, diff));
    }
    if (max(c.r, max(c.g, c.b)) > 0.002) {
        c = saturate(c + (n1 - n2) * (0.5 / 255.0));
    }
    return c;
}
// Inspetor ao vivo de estúdio: Mapa de Nits + alerta de clipping + excursão BT.2020.
float3 inspector_overlay(float2 xy, float3 nits709, float pre_peak) {
    uint w, h;
    tex.GetDimensions(w, h);
    if (inspector == 3) {
        float mid = (float)w * 0.5;
        if (abs(xy.x - mid) < 1.5) return float3(160, 160, 160);
        if (xy.x < mid) return nits709;
    }
    float y = max(dot(nits709, LUM), 0.0);
    bool clipped = pre_peak > peak * 1.005;
    bool hatch = (((int)xy.x + (int)xy.y) & 7) < 2;
    float base_nits = win_hdr ? 160.0 : 80.0;
    if (inspector == 2) {
        // Modo 2: Excursão de gamut amplo (P3 / BT.2020 fora do Rec.709) + Clipping.
        if (clipped) return (hatch ? float3(1.0, 0.15, 0.95) : float3(0.65, 0.0, 0.65)) * base_nits;
        float neg709 = max(-min(nits709.r, min(nits709.g, nits709.b)), 0.0);
        float exc = saturate(neg709 / max(y * 0.18, 2.0));
        float gray = saturate(pow(y / max(paper, 80.0), 0.45)) * 0.28;
        float3 col = lerp(float3(gray, gray, gray), lerp(float3(0.10, 0.85, 1.0), float3(0.68, 0.25, 1.0), exc), smoothstep(0.04, 0.35, exc));
        return col * base_nits;
    }
    // Modo 1 (e metade direita do Modo 3): Mapa de Nits (0..100 SDR, 100..203 Paper White, 203..400, 400..1000, >peak).
    if (clipped) return (hatch ? float3(1.0, 0.08, 0.92) : float3(0.55, 0.0, 0.55)) * base_nits;
    float3 map;
    if (y < 0.5) {
        // Sonda de piso de preto (<0.5 nit): azul profundo indica preto elevado/quase preto.
        map = lerp(float3(0.01, 0.01, 0.03), float3(0.05, 0.12, 0.42), saturate(y / 0.5));
    } else if (y < 100.0) {
        float g = lerp(0.06, 0.38, saturate(y / 100.0));
        map = float3(g, g, g);
    } else if (y < 203.0) {
        float t = saturate((y - 100.0) / 103.0);
        map = lerp(float3(0.04, 0.55, 0.65), float3(0.06, 0.84, 0.88), t);
    } else if (y < 400.0) {
        float t = saturate((y - 203.0) / 197.0);
        map = lerp(float3(0.10, 0.78, 0.28), float3(0.45, 0.94, 0.20), t);
    } else if (y < 1000.0) {
        float t = saturate((y - 400.0) / 600.0);
        map = lerp(float3(0.96, 0.82, 0.08), float3(1.0, 0.42, 0.04), t);
    } else {
        float t = saturate((y - 1000.0) / max(peak - 1000.0, 200.0));
        map = lerp(float3(1.0, 0.22, 0.06), float3(1.0, 0.04, 0.06), t);
    }
    return map * base_nits;
}
// HDR do jogo: os nits que ele pediu, reajustados para a tela. Sem medida, o jogo supõe paper white de
// 203 nits e pico igual ao da tela.
float3 game_nits(float3 raw) { return mode == 1 ? mul(BT2020_TO_709, pq_nits(raw)) : raw * 80; }
float4 native(float2 xy, float3 raw, bool hud) {
    float3 n = game_nits(raw);
    if (!win_hdr) {
        // Win+Alt+B desligou o HDR do Windows: tone-map C1 [0, inf) -> [0, 1) preservando luminância e matiz.
        float3 sdr = max(n, 0.0) / max(src_paper, 80.0);
        float y = max(dot(sdr, LUM), 0.0);
        float y_tm = y <= 0.65 ? y : 0.65 + 0.35 * ((y - 0.65) / (0.35 + (y - 0.65)));
        if (y > 1e-6) sdr *= (y_tm / y);
        float m = max(sdr.r, max(sdr.g, sdr.b));
        if (m > 1.0) sdr = lerp(y_tm.xxx, sdr, (1.0 - y_tm) / max(m - y_tm, 1e-6));
        return float4(saturate(sdr), 1);
    }
    if (!on) return float4(n / 80, 1);
    float pre_peak = 0.0;
    if (hud) {
        float3 h = compress_bt2020_peak(n * (ui / src_paper), peak, pre_peak);
        return float4(h / 80, 1);
    }
    float k = paper / src_paper, lw = src_peak * k;
    n *= k;
    // Contraste no PQ, entre o preto e o pico do jogo; o que passa do pico fica como está.
    if (contrast != 0) {
        float m0 = max(max(n.r, n.g), n.b), lo = pq_of(src_black * k), span = max(pq_of(lw) - lo, 1e-4);
        float e0 = (pq_of(m0) - lo) / span;
        if (m0 > 1e-6 && e0 > 0 && e0 < 1) n *= nits_of(contrasted(e0.xxx).x * span + lo) / m0;
    }
    // EETF BT.2390 sobre o pico máximo do sinal + expansão perceptual em Oklab com compressão suave BT.2020.
    float m = max(max(n.r, n.g), n.b), t = saturate(m / max(lw, 1e-3)), up = max(peak / max(lw, 1e-3) - 1, 0) * boost;
    float o = eetf(m * (1 + up * t * t * t), src_black * k, lw * (1 + up));
    float lum_scale = m > 1e-6 ? (o / m) : 1.0;
    float3 out709 = m > 1e-6 ? perceptual_grade(n, lum_scale, peak, pre_peak) : float3(o, o, o);
    if (inspector != 0) out709 = inspector_overlay(xy, out709, pre_peak);
    return float4(out709 / 80, 1);
}
float4 ps(float4 p : SV_Position) : SV_Target {
    int3 at = int3(p.xy, 0);
    float3 raw = tex.Load(at).rgb;
    // Interface: o que mudou desde a cena guardada logo depois do passe de tela cheia.
    bool hud = split && any(abs(raw - scene.Load(at).rgb) > 0.004);
    if (mode) return native(p.xy, raw, hud);
    // Buffer _SRGB: a leitura já decodificou pela curva por partes; volta ao valor que o jogo gravou.
    float3 c = saturate(srgb ? encode_srgb(saturate(raw)) : raw);
    // Win+Alt+B desligou o HDR do Windows: devolve SDR 1:1 exato (1.0 = branco SDR) sem estourar.
    if (!win_hdr) return float4(decode_srgb(c), 1);
    // Desligado: o mesmo que o Windows faz com SDR, curva sRGB por partes no paper white.
    if (!on) return float4(decode_srgb(c) * paper / 80, 1);
    // Gama 2.2 pura para HUD: mantém fontes nítidas sem deband/contraste.
    if (hud) {
        float pre_h = 0.0;
        float3 h = compress_bt2020_peak(pow(c, gamma) * ui, peak, pre_h);
        return float4(h / 80, 1);
    }
    // Debanding 4-tap + IGN sub-LSB em 8-bit SDR ANTES da expansão de altos nits.
    if ((flags & 1u) != 0) {
        c = deband_sdr(int2(p.xy), c);
    }
    // Em 0 nem passa pela curva: pow(x, 1) na GPU não devolve x exato.
    float3 l = pow(contrast != 0 ? contrasted(c) : c, gamma);
    float y = saturate(dot(l, LUM));
    // Expansão perceptual de brilhos em Oklab + roll-off BT.2390 quando boost > 1.0 + piso de preto calibrado.
    float gain = 1.0 + max(peak / paper - 1.0, 0.0) * boost * (y * y * y);
    float lw_sdr = paper + max(peak - paper, 0.0) * boost;
    float y_in = y * paper;
    if (lw_sdr > peak + 1e-3 && y_in > 1e-6) {
        gain = eetf(y_in * gain, 0.0, lw_sdr) / y_in;
    }
    float pre_peak = 0.0;
    float3 n = perceptual_grade(l * paper, gain, peak, pre_peak);
    n = n * (1.0 - black / peak) + black;
    if (inspector != 0) n = inspector_overlay(p.xy, n, pre_peak);
    return float4(n / 80, 1);
}
#ifdef SCAN
// Analisar: histograma do quadro do jogo antes da nossa curva, em faixas de 1/8 de oitava de 1/256 a
// 15 mil nits. Cena (Y e maior canal) e interface (Y) à parte; a CPU soma e tira os percentis.
groupshared uint bins[528];
uint bin_of(float n) { return n <= 0 ? 0 : (uint)clamp((log2(n) + 8) * 8, 0, 175); }
[numthreads(16, 16, 1)]
void cs(uint3 id : SV_DispatchThreadID, uint gi : SV_GroupIndex) {
    for (uint i = gi; i < 528; i += 256) bins[i] = 0;
    GroupMemoryBarrierWithGroupSync();
    uint w, h;
    tex.GetDimensions(w, h);
    uint2 at = id.xy * 2;
    if (at.x < w && at.y < h) {
        float3 raw = tex.Load(int3(at, 0)).rgb;
        bool hud = split && any(abs(raw - scene.Load(int3(at, 0)).rgb) > 0.004);
        float3 c = saturate(srgb ? encode_srgb(saturate(raw)) : raw);
        float3 n = max(mode ? game_nits(raw) : pow(c, 2.2) * 100, 0);
        float y = dot(n, LUM);
        uint dummy;
        if (hud) {
            InterlockedAdd(bins[352 + bin_of(y)], 1, dummy);
        } else {
            InterlockedAdd(bins[bin_of(y)], 1, dummy);
            InterlockedAdd(bins[176 + bin_of(max(max(n.r, n.g), n.b))], 1, dummy);
        }
    }
    GroupMemoryBarrierWithGroupSync();
    for (uint j = gi; j < 528; j += 256) {
        if (bins[j]) hist.InterlockedAdd(j * 4, bins[j]);
    }
}
#endif
// @PRISMA_HLSL_END
"#;

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Params {
    paper: f32,
    peak: f32,
    gamma: f32,
    sat: f32,
    boost: f32,
    black: f32,
    ui: f32,
    srgb: u32,
    on: u32,
    split: u32,
    mode: u32,
    /// O que o jogo entrega no HDR dele: pico (ou pico dinâmico Auto-Knee), preto e paper white em nits.
    src_peak: f32,
    src_black: f32,
    src_paper: f32,
    /// Inclinação da curva de contraste no meio, menos 1 (`Shared::hdr_contrast`): 0 é neutro.
    contrast: f32,
    /// Máscara `HDR_FLAG_*` (bit0 deband+IGN, bit1 Auto-Knee, bit2 Anti-ABL, bit3 FSE->Flip).
    flags: u32,
    /// Perceptual Black Floor Fix em nits (0..=5).
    black_toe: f32,
    /// Ganho suave do OLED Anti-ABL (<= 1.0, 1.0 = neutro).
    abl_gain: f32,
    /// Modo do Inspetor ao vivo (0 off, 1 Nit Heatmap, 2 Gamut BT.2020, 3 Split).
    inspector: u32,
    /// 1 se o HDR do Windows está ativo na tela do jogo (Win+Alt+B dinâmico).
    win_hdr: u32,
}

const _: () = assert!(std::mem::size_of::<Params>() == 80);

/// Monitor leve de estado `Win+Alt+B` usando `IDXGIFactory1::IsCurrent()` (~50 ns em regime permanente).
pub(crate) struct LiveHdr {
    factory: Option<IDXGIFactory1>,
    last_ms: u64,
    pub on: bool,
}

impl LiveHdr {
    pub(crate) unsafe fn new(hwnd: HWND) -> Self {
        let factory = CreateDXGIFactory1::<IDXGIFactory1>().ok();
        let on = factory.as_ref().is_some_and(|f| screen_hdr_from(f, hwnd));
        Self { factory, last_ms: GetTickCount64(), on }
    }

    /// Re-verifica no máximo a cada `HDR_POLL_MS` ms; só re-enumera saídas se `IsCurrent()` virar `false`
    /// (ou seja, quando o usuário realmente apertou `Win+Alt+B` ou mudou de monitor/modo).
    /// Devolve `Some(novo_estado)` apenas quando houve transição.
    pub(crate) unsafe fn poll(&mut self, hwnd: HWND) -> Option<bool> {
        let now = GetTickCount64();
        if now.wrapping_sub(self.last_ms) < HDR_POLL_MS {
            return None;
        }
        self.last_ms = now;
        if self.factory.as_ref().is_some_and(|f| f.IsCurrent().as_bool()) {
            return None;
        }
        let fresh = CreateDXGIFactory1::<IDXGIFactory1>().ok()?;
        let next = screen_hdr_from(&fresh, hwnd);
        self.factory = Some(fresh);
        if next != self.on {
            self.on = next;
            Some(next)
        } else {
            None
        }
    }

    /// Força atualização imediata (ex.: após `ResizeBuffers` ou troca de tela).
    pub(crate) unsafe fn refresh(&mut self, hwnd: HWND) -> bool {
        self.last_ms = GetTickCount64();
        if let Ok(fresh) = CreateDXGIFactory1::<IDXGIFactory1>() {
            self.on = screen_hdr_from(&fresh, hwnd);
            self.factory = Some(fresh);
        }
        self.on
    }
}

/// O que o jogo pediu: o buffer dele segue isso, não a cadeia de verdade.
#[derive(Clone, Copy)]
pub(crate) struct Want {
    pub width: u32,
    pub height: u32,
    pub format: DXGI_FORMAT,
    samples: u32,
    pub usage: u32,
    /// O espaço de cor que o jogo deu à cadeia: G2084 no buffer de 10 bits é HDR10. Nenhum: o jogo não
    /// disse (o ELDEN RING manda HDR10 assim).
    space: Option<DXGI_COLOR_SPACE_TYPE>,
}

impl Want {
    fn new(width: u32, height: u32, format: DXGI_FORMAT, samples: u32, usage: u32) -> Self {
        Self { width, height, format, samples, usage, space: None }
    }

    /// `pq`: o Prisma diz que o jogo manda HDR10 no buffer de 10 bits sem espaço de cor (`Shared::hdr_pq`).
    pub fn mode(&self, pq: bool) -> u32 {
        match (self.format, self.space) {
            (DXGI_FORMAT_R16G16B16A16_FLOAT, _) => MODE_SCRGB,
            (DXGI_FORMAT_R10G10B10A2_UNORM, Some(DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020)) => MODE_HDR10,
            (DXGI_FORMAT_R10G10B10A2_UNORM, None) if pq => MODE_HDR10,
            _ => MODE_SDR,
        }
    }

    /// Buffer de 10 bits sem espaço de cor dado pelo jogo: pode ser SDR ou HDR10.
    pub fn untold(&self) -> bool {
        self.format == DXGI_FORMAT_R10G10B10A2_UNORM && self.space.is_none()
    }
}

/// Os espaços de cor que a cadeia aceita do jogo: o que ele aceitaria numa cadeia do formato que pediu.
fn takes(format: DXGI_FORMAT, space: DXGI_COLOR_SPACE_TYPE) -> bool {
    match space {
        DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709 => format != DXGI_FORMAT_R16G16B16A16_FLOAT,
        DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020 => format == DXGI_FORMAT_R10G10B10A2_UNORM,
        DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709 => format == DXGI_FORMAT_R16G16B16A16_FLOAT,
        _ => false,
    }
}

struct Proxy {
    chain: usize,
    hwnd: usize,
    want: Want,
    device: ID3D11Device,
    ctx: ID3D11DeviceContext1,
    state: ID3DDeviceContextState,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    cb: ID3D11Buffer,
    /// O buffer que o jogo recebe no `GetBuffer`.
    tex: Option<ID3D11Texture2D>,
    /// Com MSAA, a cópia resolvida que o shader lê.
    resolved: Option<ID3D11Texture2D>,
    srv: Option<ID3D11ShaderResourceView>,
    /// A cena guardada logo antes do primeiro draw de interface (Lazy Scene Copy). Sem MSAA só.
    scene: Option<ID3D11Texture2D>,
    scene_srv: Option<ID3D11ShaderResourceView>,
    /// O buffer 0 da cadeia de verdade: no modelo flip do D3D11 ele sempre aponta o buffer da vez.
    rtv: Option<ID3D11RenderTargetView>,
    /// Sem consultas na placa, o passe roda sem medida.
    timer: Option<Timer>,
    /// Sem compute (placa antiga), o Analisar/Inspetor/Auto-Knee não mede neste jogo.
    scan: Option<Scan>,
    /// Estado ao vivo de HDR do Windows (`Win+Alt+B`).
    live_hdr: LiveHdr,
}

/// O histograma do Analisar: o `cs` pré-compilado, o buffer que ele soma e três cópias em giro (zero heap).
struct Scan {
    cs: ID3D11ComputeShader,
    buf: ID3D11Buffer,
    uav: ID3D11UnorderedAccessView,
    staging: [ID3D11Buffer; 3],
    written: usize,
    read_cur: usize,
    ring: scan::Ring,
}

impl Scan {
    unsafe fn new(dev: &ID3D11Device) -> Result<Self> {
        let mut cs = None;
        dev.CreateComputeShader(CS_DXBC, None, Some(&mut cs))?;
        let bd = D3D11_BUFFER_DESC {
            ByteWidth: scan::BYTES as u32,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_UNORDERED_ACCESS.0 as u32,
            MiscFlags: D3D11_RESOURCE_MISC_BUFFER_ALLOW_RAW_VIEWS.0 as u32,
            ..Default::default()
        };
        let mut buf = None;
        dev.CreateBuffer(&bd, None, Some(&mut buf))?;
        let buf = buf.ok_or(Error::from(E_FAIL))?;
        let mut ud = D3D11_UNORDERED_ACCESS_VIEW_DESC { Format: DXGI_FORMAT_R32_TYPELESS, ViewDimension: D3D11_UAV_DIMENSION_BUFFER, ..Default::default() };
        ud.Anonymous.Buffer = D3D11_BUFFER_UAV { FirstElement: 0, NumElements: scan::WORDS as u32, Flags: D3D11_BUFFER_UAV_FLAG_RAW.0 as u32 };
        let mut uav = None;
        dev.CreateUnorderedAccessView(&buf, Some(&ud), Some(&mut uav))?;
        let sd = D3D11_BUFFER_DESC { ByteWidth: scan::BYTES as u32, Usage: D3D11_USAGE_STAGING, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, ..Default::default() };
        let make = || -> Result<ID3D11Buffer> {
            let mut b = None;
            dev.CreateBuffer(&sd, None, Some(&mut b))?;
            b.ok_or(Error::from(E_FAIL))
        };
        let staging = [make()?, make()?, make()?];
        Ok(Self {
            cs: cs.ok_or(Error::from(E_FAIL))?,
            buf,
            uav: uav.ok_or(Error::from(E_FAIL))?,
            staging,
            written: 0,
            read_cur: 0,
            ring: scan::Ring::new(3),
        })
    }

    /// Soma o quadro no buffer (quando `ring.start` pedir), copia para a vaga da vez e lê vagas prontas sem alocar.
    unsafe fn run(&mut self, ctx: &ID3D11DeviceContext1, s: &Shared, w: Want, views: [Option<ID3D11ShaderResourceView>; 2], cb: &ID3D11Buffer) {
        let dispatch = self.ring.start(s);
        // Drena vagas pendentes que já terminaram na GPU (non-blocking DO_NOT_WAIT), inclusive em quadros pulados.
        let min_lag = if s.scan_heartbeat.load(Relaxed) != 0 { 1 } else { 2 };
        if self.written.saturating_sub(self.read_cur) >= min_lag {
            let get = self.read_cur % 3;
            if self.ring.ready(get) {
                let mut m = D3D11_MAPPED_SUBRESOURCE::default();
                if ctx.Map(&self.staging[get], 0, D3D11_MAP_READ, D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32, Some(&mut m)).is_ok() {
                    let mut cur = [0u32; scan::WORDS];
                    std::ptr::copy_nonoverlapping(m.pData as *const u32, cur.as_mut_ptr(), scan::WORDS);
                    ctx.Unmap(&self.staging[get], 0);
                    self.ring.consume(get);
                    self.read_cur += 1;
                    self.ring.feed(s, w.mode(pq(s)), &cur);
                }
            } else {
                self.read_cur = self.written;
            }
        }
        if !dispatch {
            return;
        }
        ctx.CSSetShader(&self.cs, None);
        ctx.CSSetShaderResources(0, Some(&views));
        ctx.CSSetConstantBuffers(0, Some(&[Some(cb.clone())]));
        ctx.CSSetUnorderedAccessViews(0, 1, Some(&Some(self.uav.clone())), None);
        ctx.Dispatch(w.width.div_ceil(scan::TILE), w.height.div_ceil(scan::TILE), 1);
        ctx.CSSetUnorderedAccessViews(0, 1, Some(&None), None);
        ctx.CSSetShaderResources(0, Some(&[None, None]));
        let put = self.written % 3;
        ctx.CopyResource(&self.staging[put], &self.buf);
        self.ring.wrote(put);
        self.written += 1;
        if self.written.saturating_sub(self.read_cur) > 3 {
            self.read_cur = self.written - 3;
        }
    }
}

/// Tempo de GPU do passe, como `prisma_shader::GpuTimer`: carimbos lidos alguns quadros depois, sem esperar a GPU.
struct Timer {
    slots: [[ID3D11Query; 3]; 4],
    n: usize,
    ms: f64,
}

impl Timer {
    unsafe fn new(dev: &ID3D11Device) -> Option<Self> {
        let make = |q| {
            let mut out = None;
            dev.CreateQuery(&D3D11_QUERY_DESC { Query: q, MiscFlags: 0 }, Some(&mut out)).ok()?;
            out
        };
        let one = || Some([make(D3D11_QUERY_TIMESTAMP_DISJOINT)?, make(D3D11_QUERY_TIMESTAMP)?, make(D3D11_QUERY_TIMESTAMP)?]);
        Some(Self { slots: [one()?, one()?, one()?, one()?], n: 0, ms: 0.0 })
    }

    unsafe fn time(&mut self, ctx: &ID3D11DeviceContext, f: impl FnOnce()) -> f64 {
        let i = self.n % self.slots.len();
        if self.n >= self.slots.len() {
            if let Some(ms) = self.read(ctx, i) {
                self.ms = if self.ms <= 0.0 { ms } else { self.ms * 0.9 + ms * 0.1 };
            }
        }
        let [dis, a, b] = &self.slots[i];
        ctx.Begin(dis);
        ctx.End(a);
        f();
        ctx.End(b);
        ctx.End(dis);
        self.n += 1;
        self.ms
    }

    unsafe fn get<T: Default>(ctx: &ID3D11DeviceContext, q: &ID3D11Query) -> Option<T> {
        let mut v = T::default();
        let hr = (Interface::vtable(ctx).GetData)(Interface::as_raw(ctx), Interface::as_raw(q), &mut v as *mut T as *mut _, std::mem::size_of::<T>() as u32, D3D11_ASYNC_GETDATA_DONOTFLUSH.0 as u32);
        (hr == S_OK).then_some(v)
    }

    unsafe fn read(&self, ctx: &ID3D11DeviceContext, i: usize) -> Option<f64> {
        let [dis, a, b] = &self.slots[i];
        let d: D3D11_QUERY_DATA_TIMESTAMP_DISJOINT = Self::get(ctx, dis)?;
        let (t0, t1): (u64, u64) = (Self::get(ctx, a)?, Self::get(ctx, b)?);
        (!d.Disjoint.as_bool() && d.Frequency > 0).then(|| t1.saturating_sub(t0) as f64 * 1000.0 / d.Frequency as f64)
    }
}

unsafe impl Send for Proxy {}

fn proxies() -> MutexGuard<'static, Vec<Proxy>> {
    PROXIES.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn shared() -> Option<&'static Shared> {
    let at = crate::SHARED.load(Relaxed);
    (at != 0).then(|| unsafe { &*(at as *const Shared) })
}

/// A pessoa abriu o jogo pelo Prisma com o HDR pedido.
pub fn wanted() -> bool {
    shared().is_some_and(|s| s.hdr_proxy.load(Relaxed) != 0)
}

/// Promoção de Tela Cheia Exclusiva (`!Windowed`) para Flip Borderless scRGB pedida pelo Prisma.
pub(crate) fn fse_promote_wanted() -> bool {
    shared().is_some_and(|s| s.hdr_flags.load(Relaxed) & HDR_FLAG_FSE_PROMOTE != 0)
}

pub(crate) fn note(hr: HRESULT) {
    if let Some(s) = shared() {
        s.hdr_error.store(hr.0 as u32, Relaxed);
    }
}

/// O pedido do jogo para esta cadeia, quando ela é nossa e o chamador não é o nosso código.
fn want_of(chain: Ptr) -> Option<Want> {
    if INSIDE.get() {
        return None;
    }
    proxies().iter().find(|p| p.chain == chain as usize).map(|p| p.want).or_else(|| hdr12::proxies().iter().find(|p| p.chain == chain as usize).map(|p| p.want))
}

/// Roda `f` marcado como nosso: o resto do `Present` (e overlays pendurados nele) vê a cadeia de verdade.
pub fn passthrough<T>(f: impl FnOnce() -> T) -> T {
    let was = INSIDE.replace(true);
    let r = f();
    INSIDE.set(was);
    r
}

/// Remove `_SRGB` do formato ao criar nossas SRVs internas (sobre texturas `TYPELESS`):
/// evita decodificação sRGB de hardware + 5× `encode_srgb`/`pow()` por pixel em 4K no `deband_sdr`.
pub(crate) fn unorm_view(f: DXGI_FORMAT) -> DXGI_FORMAT {
    match f {
        DXGI_FORMAT_R8G8B8A8_UNORM_SRGB => DXGI_FORMAT_R8G8B8A8_UNORM,
        DXGI_FORMAT_B8G8R8A8_UNORM_SRGB => DXGI_FORMAT_B8G8R8A8_UNORM,
        DXGI_FORMAT_B8G8R8X8_UNORM_SRGB => DXGI_FORMAT_B8G8R8X8_UNORM,
        f => f,
    }
}

/// Formatos SDR de 8 bits que se beneficiam de debanding 4-tap + dithering IGN sub-LSB (evita dither em SDR 10-bit).
pub(crate) fn is_8bit_format(f: DXGI_FORMAT) -> bool {
    matches!(
        f,
        DXGI_FORMAT_R8G8B8A8_UNORM
            | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB
            | DXGI_FORMAT_B8G8R8A8_UNORM
            | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB
            | DXGI_FORMAT_B8G8R8X8_UNORM
            | DXGI_FORMAT_B8G8R8X8_UNORM_SRGB
    )
}

/// O buffer de uma cadeia aceita vista _SRGB sobre formato UNORM (o Unity faz isso); textura comum só
/// aceita se nascer sem tipo. A vista sem formato ganha o pedido em `view_desc`. Formato sem par _SRGB
/// (10 bits, FP16) fica com tipo: o ELDEN RING lê o formato do buffer e cai com um sem tipo.
pub(crate) fn typeless(f: DXGI_FORMAT) -> DXGI_FORMAT {
    match f {
        DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB => DXGI_FORMAT_R8G8B8A8_TYPELESS,
        DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB => DXGI_FORMAT_B8G8R8A8_TYPELESS,
        DXGI_FORMAT_B8G8R8X8_UNORM | DXGI_FORMAT_B8G8R8X8_UNORM_SRGB => DXGI_FORMAT_B8G8R8X8_TYPELESS,
        f => f,
    }
}

/// Formato que, num buffer de cadeia, vale o do buffer: `UNKNOWN` (o Unreal pede assim) ou o sem tipo
/// que o `GetDesc` do nosso buffer devolve.
fn untyped(f: DXGI_FORMAT) -> bool {
    matches!(f, DXGI_FORMAT_UNKNOWN | DXGI_FORMAT_R8G8B8A8_TYPELESS | DXGI_FORMAT_B8G8R8A8_TYPELESS | DXGI_FORMAT_B8G8R8X8_TYPELESS)
}

/// Descrição de vista sobre um buffer do jogo (`want` acha o proxy dele): sem descrição ou sem formato,
/// ganha o formato que o jogo pediu; o resto da descrição dele fica. `None`: a do jogo serve como está.
pub(crate) unsafe fn view_desc<D: Copy>(desc: *const c_void, want: impl FnOnce() -> Option<Want>, make: impl FnOnce(Want) -> D) -> Option<D> {
    let given = (!desc.is_null()).then(|| *(desc as *const DXGI_FORMAT));
    if INSIDE.get() || given.is_some_and(|f| !untyped(f)) {
        return None;
    }
    let w = want()?;
    Some(match given {
        None => make(w),
        Some(_) => {
            let mut d = *(desc as *const D);
            *(&mut d as *mut D as *mut DXGI_FORMAT) = w.format;
            d
        }
    })
}

/// Limpa caches de rastreamento de RTV/SRV/Viewport quando o buffer do jogo muda ou é solto.
fn reset_track_caches() {
    ON_BB.store(false, Relaxed);
    PHASE.store(PHASE_NONE, Relaxed);
    VP_SEEN.store(false, Relaxed);
    VP_FULL.store(false, Relaxed);
    PS_SRV_STATE.store(0, Relaxed);
    BB_RTVS.iter().for_each(|a| a.store(0, Relaxed));
    NON_BB_RTVS.iter().for_each(|a| a.store(0, Relaxed));
    SRV_CACHE_KEY.iter().for_each(|a| a.store(0, Relaxed));
    SRV_CACHE_VAL.iter().for_each(|a| a.store(0, Relaxed));
}

/// Atualiza os bits `(known << 4) | full` de `PS_SRV_STATE` sem nunca armazenar ponteiros SRV brutos.
fn update_srv_state(cur: u32, start: u32, count: u32, full_bits: u32) -> u32 {
    if start >= 4 || count == 0 {
        return cur;
    }
    let end = start.saturating_add(count).min(4);
    let mut touched = 0u32;
    for slot in start..end {
        touched |= 1u32 << slot;
    }
    let known = ((cur >> 4) & 0b1111) | touched;
    let full = ((cur & 0b1111) & !touched) | (full_bits & touched);
    (known << 4) | full
}

/// Ajusta uma janela promovida de Tela Cheia Exclusiva para Borderless cobrindo o monitor atual.
/// Usa `SWP_ASYNCWINDOWPOS` para nunca travar em deadlock quando chamada da thread de render.
pub(crate) unsafe fn promote_borderless_window(hwnd: HWND) {
    if hwnd.is_invalid() || !IsWindow(Some(hwnd)).as_bool() {
        return;
    }
    let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    if !GetMonitorInfoW(mon, &mut mi).as_bool() {
        return;
    }
    let style = GetWindowLongW(hwnd, GWL_STYLE);
    let clean = style & !((WS_CAPTION.0 | WS_THICKFRAME.0) as i32);
    if clean != style {
        SetWindowLongW(hwnd, GWL_STYLE, clean);
    }
    let r = mi.rcMonitor;
    let _ = SetWindowPos(
        hwnd,
        Some(HWND_TOP),
        r.left,
        r.top,
        r.right - r.left,
        r.bottom - r.top,
        SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_FRAMECHANGED | SWP_ASYNCWINDOWPOS,
    );
}

impl Proxy {
    unsafe fn new(chain: Ptr, hwnd: HWND, device: ID3D11Device, want: Want) -> Result<Self> {
        let d1: ID3D11Device1 = device.cast()?;
        let imm = device.GetImmediateContext()?;
        CTX.store(imm.as_raw() as usize, Relaxed);
        hook_context(imm.as_raw());
        let ctx: ID3D11DeviceContext1 = imm.cast()?;
        let single = device.GetCreationFlags() & D3D11_CREATE_DEVICE_SINGLETHREADED.0;
        let mut state = None;
        d1.CreateDeviceContextState(single, &[device.GetFeatureLevel()], D3D11_SDK_VERSION, &ID3D11Device::IID, None, Some(&mut state))?;
        let (mut vs, mut ps, mut cb) = (None, None, None);
        // Zero `d3dcompiler_47.dll` no processo do jogo: blobs pré-compilados em build time.
        device.CreateVertexShader(VS_DXBC, None, Some(&mut vs))?;
        device.CreatePixelShader(PS_DXBC, None, Some(&mut ps))?;
        let bd = D3D11_BUFFER_DESC { ByteWidth: std::mem::size_of::<Params>() as u32, Usage: D3D11_USAGE_DEFAULT, BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32, ..Default::default() };
        device.CreateBuffer(&bd, None, Some(&mut cb))?;
        let timer = Timer::new(&device);
        let scan = Scan::new(&device).ok();
        let live_hdr = LiveHdr::new(hwnd);
        let mut me = Self {
            chain: chain as usize,
            hwnd: hwnd.0 as usize,
            want,
            device,
            ctx,
            state: state.ok_or(Error::from(E_FAIL))?,
            vs: vs.ok_or(Error::from(E_FAIL))?,
            ps: ps.ok_or(Error::from(E_FAIL))?,
            cb: cb.ok_or(Error::from(E_FAIL))?,
            tex: None,
            resolved: None,
            srv: None,
            scene: None,
            scene_srv: None,
            rtv: None,
            timer,
            scan,
            live_hdr,
        };
        me.rebuild(chain)?;
        Ok(me)
    }

    /// Solta tudo que segura buffers: o `ResizeBuffers` falha com algum preso.
    fn drop_buffers(&mut self) {
        if let Some(t) = &self.tex {
            if TEX.compare_exchange(t.as_raw() as usize, 0, Relaxed, Relaxed).is_ok() {
                reset_track_caches();
            }
        }
        (self.tex, self.resolved, self.srv, self.rtv, self.scene, self.scene_srv) = (None, None, None, None, None, None);
    }

    /// Refaz o buffer do jogo no tamanho atual da cadeia de verdade. Só com `INSIDE` ligado.
    unsafe fn rebuild(&mut self, chain: Ptr) -> Result<()> {
        self.drop_buffers();
        let real = IDXGISwapChain::from_raw_borrowed(&chain).ok_or(Error::from(E_POINTER))?;
        let bb: ID3D11Texture2D = real.GetBuffer(0)?;
        let mut bd = D3D11_TEXTURE2D_DESC::default();
        bb.GetDesc(&mut bd);
        (self.want.width, self.want.height) = (bd.Width, bd.Height);
        let rd = D3D11_RENDER_TARGET_VIEW_DESC { Format: DXGI_FORMAT_R16G16B16A16_FLOAT, ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D, ..Default::default() };
        let mut rtv = None;
        self.device.CreateRenderTargetView(&bb, Some(&rd), Some(&mut rtv))?;
        let w = self.want;
        let mut bind = (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32;
        if w.usage & USAGE_UAV != 0 {
            bind |= D3D11_BIND_UNORDERED_ACCESS.0 as u32;
        }
        let mut td = D3D11_TEXTURE2D_DESC {
            Width: w.width,
            Height: w.height,
            MipLevels: 1,
            ArraySize: 1,
            Format: typeless(w.format),
            SampleDesc: DXGI_SAMPLE_DESC { Count: w.samples.max(1), Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: bind,
            ..Default::default()
        };
        let mut tex = None;
        self.device.CreateTexture2D(&td, None, Some(&mut tex))?;
        let tex = tex.ok_or(Error::from(E_FAIL))?;
        let read = if w.samples > 1 {
            td.SampleDesc.Count = 1;
            td.BindFlags = D3D11_BIND_SHADER_RESOURCE.0 as u32;
            let mut r = None;
            self.device.CreateTexture2D(&td, None, Some(&mut r))?;
            self.resolved = r;
            self.resolved.clone().ok_or(Error::from(E_FAIL))?
        } else {
            tex.clone()
        };
        let view_fmt = unorm_view(w.format);
        let mut srv = None;
        self.device.CreateShaderResourceView(&read, Some(&srv_desc(view_fmt, false)), Some(&mut srv))?;
        if w.samples <= 1 {
            let sd = D3D11_TEXTURE2D_DESC { BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32, ..td };
            let (mut scene, mut ssrv) = (None, None);
            if self.device.CreateTexture2D(&sd, None, Some(&mut scene)).is_ok() {
                if let Some(s) = &scene {
                    if self.device.CreateShaderResourceView(s, Some(&srv_desc(view_fmt, false)), Some(&mut ssrv)).is_ok() {
                        (self.scene, self.scene_srv) = (scene, ssrv);
                        reset_track_caches();
                        SIZE.store((w.width as u64) << 32 | w.height as u64, Relaxed);
                        TEX.store(tex.as_raw() as usize, Relaxed);
                    }
                }
            }
        }
        (self.srv, self.rtv, self.tex) = (srv, rtv, Some(tex));
        let hdr_now = self.live_hdr.refresh(HWND(self.hwnd as *mut c_void));
        if let Ok(c3) = real.cast::<IDXGISwapChain3>() {
            let res = c3.SetColorSpace1(DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709);
            if hdr_now {
                res?;
            }
        }
        Ok(())
    }

    unsafe fn draw(&mut self, p: Params, s: &Shared) {
        let (Some(tex), Some(srv), Some(rtv)) = (&self.tex, &self.srv, &self.rtv) else { return };
        if let Some(r) = &self.resolved {
            self.ctx.ResolveSubresource(r, 0, tex, 0, self.want.format);
        }
        let mut prev = None;
        self.ctx.SwapDeviceContextState(&self.state, Some(&mut prev));
        self.ctx.UpdateSubresource(&self.cb, 0, None, &p as *const _ as *const c_void, 0, 0);
        if let Some(sc) = &mut self.scan {
            sc.run(&self.ctx, s, self.want, [Some(srv.clone()), self.scene_srv.clone()], &self.cb);
        }
        self.ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        self.ctx.VSSetShader(&self.vs, None);
        self.ctx.PSSetShader(&self.ps, None);
        self.ctx.PSSetShaderResources(0, Some(&[Some(srv.clone()), self.scene_srv.clone()]));
        self.ctx.PSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));
        self.ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
        let vp = D3D11_VIEWPORT { Width: self.want.width as f32, Height: self.want.height as f32, MaxDepth: 1.0, ..Default::default() };
        self.ctx.RSSetViewports(Some(&[vp]));
        self.ctx.Draw(3, 0);
        self.ctx.PSSetShaderResources(0, Some(&[None, None]));
        self.ctx.OMSetRenderTargets(None, None);
        if let Some(prev) = prev {
            self.ctx.SwapDeviceContextState(&prev, None);
        }
    }
}

fn srv_desc(format: DXGI_FORMAT, ms: bool) -> D3D11_SHADER_RESOURCE_VIEW_DESC {
    let mut d = D3D11_SHADER_RESOURCE_VIEW_DESC { Format: format, ViewDimension: D3D11_SRV_DIMENSION_TEXTURE2DMS, ..Default::default() };
    if !ms {
        d.ViewDimension = D3D11_SRV_DIMENSION_TEXTURE2D;
        d.Anonymous.Texture2D = D3D11_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1 };
    }
    d
}

fn ui_of(s: &Shared) -> f32 {
    Some(f32::from_bits(s.hdr_ui.load(Relaxed))).filter(|v| *v >= 1.0).unwrap_or(0.0)
}

pub(crate) fn params(s: &Shared, srgb: bool, deband_ok: bool, mode: u32, split: bool, win_hdr: bool) -> Params {
    let f = |a: &AtomicU32| f32::from_bits(a.load(Relaxed));
    let peak = f(&s.hdr_peak).max(80.0);
    let mut flags = s.hdr_flags.load(Relaxed) & (crate::HDR_FLAG_DEBAND | HDR_FLAG_AUTO_KNEE | HDR_FLAG_ANTI_ABL | HDR_FLAG_FSE_PROMOTE);
    if !deband_ok {
        flags &= !crate::HDR_FLAG_DEBAND;
    }
    let measured = f(&s.hdr_src_peak);
    let mut src_peak = [measured, f32::from_bits(SCREEN_PEAK.load(Relaxed))]
        .into_iter()
        .find(|v| *v >= 80.0)
        .unwrap_or(1000.0)
        .min(10_000.0);
    // Auto-Knee dinâmico ("Resgate Dinâmico de HDR Nativo"): usa o pico temporal suavizado pelo `scan`.
    if mode != MODE_SDR && (flags & HDR_FLAG_AUTO_KNEE) != 0 {
        let dyn_p = f(&s.hdr_dyn_peak);
        if dyn_p >= peak {
            src_peak = dyn_p.min(10_000.0);
        }
    }
    let boost = if mode != MODE_SDR && measured < 80.0 && (flags & HDR_FLAG_AUTO_KNEE) == 0 {
        0.0
    } else {
        f(&s.hdr_boost).clamp(0.0, 2.0)
    };
    let abl_gain = if (flags & HDR_FLAG_ANTI_ABL) != 0 {
        let g = f(&s.hdr_abl_gain);
        if g.is_finite() && (0.45..=1.0).contains(&g) { g } else { 1.0 }
    } else {
        1.0
    };
    let black_toe = f(&s.hdr_black_toe);
    let black_toe = if black_toe.is_finite() { black_toe.clamp(0.0, 5.0) } else { 0.0 };
    Params {
        paper: f(&s.hdr_paper).clamp(80.0, peak),
        peak,
        gamma: f(&s.hdr_gamma).clamp(1.0, 3.0),
        sat: f(&s.hdr_sat).clamp(0.0, 2.0),
        boost,
        black: f(&s.hdr_black).clamp(0.0, 1.0),
        ui: ui_of(s).min(peak),
        srgb: srgb as u32,
        on: (s.hdr_on.load(Relaxed) != 0) as u32,
        split: split as u32,
        mode,
        src_peak,
        src_black: f(&s.hdr_src_black).clamp(0.0, src_peak / 2.0),
        src_paper: Some(f(&s.hdr_src_paper)).filter(|v| *v >= 40.0).unwrap_or(203.0).min(src_peak),
        contrast: f(&s.hdr_contrast).clamp(-0.5, 0.5),
        flags,
        black_toe,
        abl_gain,
        inspector: s.hdr_inspector.load(Relaxed).min(3),
        win_hdr: win_hdr as u32,
    }
}

/// Como sai o quadro, pela fase que a separação viu nele.
pub(crate) fn split_of(s: &Shared, phase: u32) -> u32 {
    match phase {
        _ if ui_of(s) <= 0.0 => SPLIT_OFF,
        PHASE_UI => SPLIT_ON,
        PHASE_LATE => SPLIT_LATE,
        _ => SPLIT_NONE,
    }
}

/// O Prisma marcou que o jogo manda HDR10 sem dizer (`Want::untold`).
pub(crate) fn pq(s: &Shared) -> bool {
    s.hdr_pq.load(Relaxed) == 1
}

/// O que a aba e o menu do jogo mostram do último quadro.
pub(crate) fn report(s: &Shared, ms: f64, split: u32, mode: u32, untold: bool, win_hdr: bool) {
    s.hdr_gpu_us.store((ms * 1000.0) as u32, Relaxed);
    s.hdr_untold.store(untold as u32, Relaxed);
    s.hdr_win_active.store(win_hdr as u32, Relaxed);
    s.hdr_frames.fetch_add(1, Relaxed);
    s.hdr_split.store(split, Relaxed);
    s.hdr_native.store(mode, Relaxed);
    if split == SPLIT_ON {
        s.hdr_split_frames.fetch_add(1, Relaxed);
    }
}

/// Chamado antes de cada apresentação: desenha o quadro do jogo na cadeia FP16.
pub unsafe fn present(chain: Ptr, flags: u32) {
    let Some(s) = shared() else { return };
    if flags & crate::PRESENT_TEST != 0 || INSIDE.get() {
        return;
    }
    if hdr12::present(s, chain) {
        return;
    }
    let mut list = proxies();
    let Some(p) = list.iter_mut().find(|p| p.chain == chain as usize) else { return };
    // Detecção dinâmica de `Win+Alt+B` sem reiniciar o jogo (~50 ns com `IsCurrent()`).
    if let Some(hdr_now) = passthrough(|| p.live_hdr.poll(HWND(p.hwnd as *mut c_void))) {
        if hdr_now {
            if let Some(sc) = IDXGISwapChain::from_raw_borrowed(&chain).and_then(|c| c.cast::<IDXGISwapChain3>().ok()) {
                let _ = passthrough(|| sc.SetColorSpace1(DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709));
            }
        }
    }
    let win_hdr = p.live_hdr.on;
    let mine = p.tex.as_ref().is_some_and(|t| t.as_raw() as usize == TEX.load(Relaxed));
    let phase = if mine {
        PS_SRV_STATE.store(0, Relaxed);
        VP_SEEN.store(false, Relaxed);
        PHASE.swap(PHASE_NONE, Relaxed)
    } else {
        PHASE_NONE
    };
    let split = split_of(s, phase);
    let mode = p.want.mode(pq(s));
    let deband_ok = mode == MODE_SDR && is_8bit_format(p.want.format);
    let pr = params(s, false, deband_ok, mode, split == SPLIT_ON, win_hdr);
    let mut timer = p.timer.take();
    let ctx = p.ctx.clone();
    let ms = passthrough(|| match timer.as_mut() {
        Some(t) => t.time(&ctx, || p.draw(pr, s)),
        None => {
            p.draw(pr, s);
            0.0
        }
    });
    p.timer = timer;
    report(s, ms, split, mode, p.want.untold(), win_hdr);
}

fn flip(effect: DXGI_SWAP_EFFECT) -> DXGI_SWAP_EFFECT {
    if effect == DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL { effect } else { DXGI_SWAP_EFFECT_FLIP_DISCARD }
}

unsafe fn d3d11(device: Ptr) -> Option<ID3D11Device> {
    IUnknown::from_raw_borrowed(&device)?.cast().ok()
}

unsafe fn screen_hdr_from(factory: &IDXGIFactory1, hwnd: HWND) -> bool {
    let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
    for a in (0..).map_while(|i| factory.EnumAdapters1(i).ok()) {
        for o in (0..).map_while(|i| a.EnumOutputs(i).ok()) {
            if let Ok(d) = o.cast::<IDXGIOutput6>().and_then(|o| o.GetDesc1()) {
                if d.Monitor == monitor {
                    SCREEN_PEAK.store(d.MaxLuminance.to_bits(), Relaxed);
                    return d.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020;
                }
            }
        }
    }
    false
}

// --- FFI mínimo do Windows DisplayConfig em `user32.dll` (sem adicionar features ao `hook/Cargo.toml`) ---

const QDC_ONLY_ACTIVE_PATHS: u32 = 2;
const DC_GET_SOURCE_NAME: i32 = 1;
const DC_GET_ADV_COLOR_LEGACY: i32 = 9;
const DC_GET_ADV_COLOR_2: i32 = 15;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct DcHeader {
    kind: i32,
    size: u32,
    adapter_id: LUID,
    id: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DcPathInfo {
    src_adapter: LUID,
    src_id: u32,
    src_mode_idx: u32,
    src_status: u32,
    tgt_adapter: LUID,
    tgt_id: u32,
    tgt_mode_idx: u32,
    tgt_tech: i32,
    tgt_rot: i32,
    tgt_scaling: i32,
    tgt_rate_num: u32,
    tgt_rate_den: u32,
    tgt_scanline: i32,
    tgt_avail: i32,
    tgt_status: u32,
    flags: u32,
}

#[repr(C, align(8))]
#[derive(Clone, Copy)]
struct DcModeInfo([u64; 8]);

#[repr(C)]
#[derive(Clone, Copy)]
struct DcSourceName {
    header: DcHeader,
    gdi_name: [u16; 32],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct DcColorInfo2 {
    header: DcHeader,
    value: u32,
    encoding: i32,
    bits: u32,
    mode: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct DcColorInfoLegacy {
    header: DcHeader,
    value: u32,
    encoding: i32,
    bits: u32,
}

const _: () = assert!(std::mem::size_of::<DcHeader>() == 20);
const _: () = assert!(std::mem::size_of::<DcPathInfo>() == 72);
const _: () = assert!(std::mem::size_of::<DcModeInfo>() == 64);
const _: () = assert!(std::mem::size_of::<DcSourceName>() == 84);
const _: () = assert!(std::mem::size_of::<DcColorInfo2>() == 36);
const _: () = assert!(std::mem::size_of::<DcColorInfoLegacy>() == 32);

#[link(name = "user32")]
extern "system" {
    fn GetDisplayConfigBufferSizes(flags: u32, num_paths: *mut u32, num_modes: *mut u32) -> i32;
    fn QueryDisplayConfig(
        flags: u32,
        num_paths: *mut u32,
        paths: *mut DcPathInfo,
        num_modes: *mut u32,
        modes: *mut DcModeInfo,
        topology: *mut c_void,
    ) -> i32;
    fn DisplayConfigGetDeviceInfo(packet: *mut DcHeader) -> i32;
}

fn decode_hdr_cap_v2(value: u32) -> bool {
    value & 0x10 != 0
}

fn decode_hdr_cap_legacy(value: u32) -> bool {
    let supported = value & 0x01 != 0;
    let wcg_enforced = value & 0x04 != 0;
    supported && !wcg_enforced
}

fn wide_eq_ascii_ci(a: &[u16], b: &[u16]) -> bool {
    fn trim(s: &[u16]) -> &[u16] {
        &s[..s.iter().position(|&c| c == 0).unwrap_or(s.len())]
    }
    let (a, b) = (trim(a), trim(b));
    a.len() == b.len()
        && a.iter().zip(b).all(|(&x, &y)| {
            let lx = if (b'A' as u16..=b'Z' as u16).contains(&x) { x + 32 } else { x };
            let ly = if (b'A' as u16..=b'Z' as u16).contains(&y) { y + 32 } else { y };
            lx == ly
        })
}

/// Verifica capacidade real de hardware HDR na tela da janela (permite criar proxy FP16 mesmo quando
/// o Windows iniciou em SDR para `Win+Alt+B`, mas nunca força proxy FP16 em monitores somente SDR).
pub(crate) unsafe fn screen_supports_hdr(hwnd: HWND) -> bool {
    let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
    if let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() {
        for a in (0..).map_while(|i| factory.EnumAdapters1(i).ok()) {
            for o in (0..).map_while(|i| a.EnumOutputs(i).ok()) {
                if let Ok(d) = o.cast::<IDXGIOutput6>().and_then(|o| o.GetDesc1()) {
                    if d.Monitor == monitor {
                        SCREEN_PEAK.store(d.MaxLuminance.to_bits(), Relaxed);
                        if d.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020 {
                            return true;
                        }
                    }
                }
            }
        }
    }
    let mut mi = MONITORINFOEXW::default();
    mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    if !GetMonitorInfoW(monitor, &mut mi as *mut _ as *mut MONITORINFO).as_bool() {
        return false;
    }
    let (mut np, mut nm) = (0u32, 0u32);
    if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm) != 0 || np == 0 {
        return false;
    }
    let mut paths = vec![std::mem::zeroed::<DcPathInfo>(); np as usize];
    let mut modes = vec![DcModeInfo([0; 8]); nm as usize];
    if QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut np, paths.as_mut_ptr(), &mut nm, modes.as_mut_ptr(), std::ptr::null_mut()) != 0 {
        return false;
    }
    for p in &paths[..np as usize] {
        let mut src = DcSourceName {
            header: DcHeader { kind: DC_GET_SOURCE_NAME, size: std::mem::size_of::<DcSourceName>() as u32, adapter_id: p.src_adapter, id: p.src_id },
            gdi_name: [0; 32],
        };
        if DisplayConfigGetDeviceInfo(&mut src.header) != 0 || !wide_eq_ascii_ci(&src.gdi_name, &mi.szDevice) {
            continue;
        }
        let mut c2 = DcColorInfo2 {
            header: DcHeader { kind: DC_GET_ADV_COLOR_2, size: std::mem::size_of::<DcColorInfo2>() as u32, adapter_id: p.tgt_adapter, id: p.tgt_id },
            ..Default::default()
        };
        if DisplayConfigGetDeviceInfo(&mut c2.header) == 0 {
            return decode_hdr_cap_v2(c2.value);
        }
        let mut leg = DcColorInfoLegacy {
            header: DcHeader { kind: DC_GET_ADV_COLOR_LEGACY, size: std::mem::size_of::<DcColorInfoLegacy>() as u32, adapter_id: p.tgt_adapter, id: p.tgt_id },
            ..Default::default()
        };
        if DisplayConfigGetDeviceInfo(&mut leg.header) == 0 {
            return decode_hdr_cap_legacy(leg.value);
        }
        return false;
    }
    false
}

/// Uma cadeia nova pode nascer no endereço de uma já solta, e janela fechada não volta.
unsafe fn created(hr: HRESULT, out: *mut Ptr, hwnd: HWND) -> HRESULT {
    if hr.is_ok() && !out.is_null() {
        let raw = *out;
        let chain = raw as usize;
        prune(|c, h| c != chain && h != hwnd.0 as usize && unsafe { IsWindow(Some(HWND(h as *mut c_void))) }.as_bool());
        crate::pace::invalidate_chain(raw);
    }
    hr
}

pub(crate) fn ours(chain: Ptr) -> bool {
    proxies().iter().any(|p| p.chain == chain as usize) || hdr12::has(chain)
}

pub(crate) fn forget(chain: Ptr) {
    prune(|c, _| c != chain as usize);
    unsafe { crate::pace::invalidate_chain(chain) };
}

fn prune(keep: impl Fn(usize, usize) -> bool) {
    let mut dropped = Vec::new();
    {
        let mut list = proxies();
        list.retain(|p| {
            let ok = keep(p.chain, p.hwnd);
            if !ok {
                dropped.push(p.chain);
            }
            ok
        });
        let mut list12 = hdr12::proxies();
        list12.retain(|p| {
            let ok = keep(p.chain, p.hwnd);
            if !ok {
                dropped.push(p.chain);
            }
            ok
        });
        if let Some(s) = shared().filter(|_| list.is_empty() && list12.is_empty()) {
            s.hdr_gpu_us.store(0, Relaxed);
        }
    }
    for chain in dropped {
        unsafe { crate::pace::invalidate_chain(chain as Ptr) };
    }
}

fn needs_swap_upgrade(swap_effect: DXGI_SWAP_EFFECT, buffer_count: u32, added_flags: u32) -> bool {
    let is_flip = swap_effect == DXGI_SWAP_EFFECT_FLIP_DISCARD || swap_effect == DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL;
    !is_flip || buffer_count < 2 || added_flags != 0
}

fn upgrade_swap_effect(swap_effect: DXGI_SWAP_EFFECT) -> DXGI_SWAP_EFFECT {
    if swap_effect == DXGI_SWAP_EFFECT_FLIP_DISCARD || swap_effect == DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL {
        swap_effect
    } else {
        DXGI_SWAP_EFFECT_FLIP_DISCARD
    }
}

/// Cria a cadeia FP16 e o proxy (inclusive quando o Windows inicia em SDR, habilitando hot-toggle `Win+Alt+B`).
unsafe fn proxied(device: Ptr, hwnd: HWND, want: Want, out: *mut Ptr, real: impl Fn() -> HRESULT, plain: impl Fn() -> HRESULT) -> (HRESULT, bool) {
    let fit = !INSIDE.get() && !out.is_null() && wanted() && screen_supports_hdr(hwnd);
    let (dev, queue) = if fit { (d3d11(device), hdr12::queue(device)) } else { (None, None) };
    if dev.is_none() && queue.is_none() {
        return (created(plain(), out, hwnd), false);
    }
    INSIDE.set(true);
    let mut hr = real();
    let mut used_real = false;
    let fp16 = || IDXGISwapChain::from_raw_borrowed(&*out).and_then(|c| c.GetDesc().ok()).is_some_and(|d| d.BufferDesc.Format == DXGI_FORMAT_R16G16B16A16_FLOAT);
    if hr.is_ok() && !fp16() {
        note(HRESULT(crate::OTHER_FORMAT as i32));
        INSIDE.set(false);
        return (created(hr, out, hwnd), true);
    }
    if hr.is_ok() {
        hook_chain(*out);
        let _ = created(hr, out, hwnd);
        let made = match (dev, queue) {
            (Some(dev), _) => {
                hook_device(&dev);
                Proxy::new(*out, hwnd, dev, want).map(|p| proxies().push(p))
            }
            (_, Some(q)) => hdr12::Proxy::new(*out, hwnd, q, want).map(|p| hdr12::proxies().push(p)),
            _ => Err(E_FAIL.into()),
        };
        match made {
            Ok(()) => {
                used_real = true;
                if let Some(s) = shared() {
                    s.hdr_chains.fetch_add(1, Relaxed);
                }
            }
            Err(e) => {
                note(e.code());
                crate::release(*out);
                *out = std::ptr::null_mut();
                hr = created(plain(), out, hwnd);
            }
        }
    } else {
        note(hr);
        hr = created(plain(), out, hwnd);
    }
    INSIDE.set(false);
    (hr, used_real)
}

unsafe extern "system" fn on_create(this: Ptr, device: Ptr, desc: *const DXGI_SWAP_CHAIN_DESC, out: *mut Ptr) -> HRESULT {
    let old: Create = std::mem::transmute(OLD_CREATE.load(Relaxed));
    if desc.is_null() {
        return old(this, device, desc, out);
    }
    let d = *desc;
    let promote_fse = !d.Windowed.as_bool() && wanted() && fse_promote_wanted();
    if !d.Windowed.as_bool() && !promote_fse {
        return created(old(this, device, desc, out), out, d.OutputWindow);
    }
    let added = swap_upgrade_flags(this, d.Flags, true, d.SampleDesc.Count);
    if !wanted() {
        if crate::swap_upgrade_wanted() && d.SampleDesc.Count <= 1 && !INSIDE.get() && needs_swap_upgrade(d.SwapEffect, d.BufferCount, added) {
            let mut up = d;
            up.SwapEffect = upgrade_swap_effect(d.SwapEffect);
            up.BufferCount = d.BufferCount.max(2);
            up.Flags = (d.Flags & !GDI_COMPATIBLE) | added;
            let hr = passthrough(|| old(this, device, &up, out));
            if hr.is_ok() {
                if !out.is_null() && !(*out).is_null() {
                    register_upgraded(*out, added);
                }
                return created(hr, out, d.OutputWindow);
            }
        }
        return created(old(this, device, desc, out), out, d.OutputWindow);
    }
    let want = Want::new(d.BufferDesc.Width, d.BufferDesc.Height, d.BufferDesc.Format, d.SampleDesc.Count, d.BufferUsage.0);
    let mut real = d;
    if promote_fse {
        real.Windowed = TRUE;
        real.Flags &= !(DXGI_SWAP_CHAIN_FLAG_ALLOW_MODE_SWITCH.0 as u32);
    }
    real.BufferDesc.Format = DXGI_FORMAT_R16G16B16A16_FLOAT;
    real.SampleDesc = DXGI_SAMPLE_DESC { Count: 1, Quality: 0 };
    real.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT;
    real.BufferCount = d.BufferCount.max(2);
    real.SwapEffect = flip(d.SwapEffect);
    real.Flags = (real.Flags & !GDI_COMPATIBLE) | added;
    let (hr, used_real) = proxied(device, d.OutputWindow, want, out, || old(this, device, &real, out), || old(this, device, desc, out));
    if used_real && hr.is_ok() {
        if promote_fse {
            promote_borderless_window(d.OutputWindow);
        }
        if added != 0 && !out.is_null() && !(*out).is_null() {
            register_upgraded(*out, added);
        }
    }
    hr
}

unsafe extern "system" fn on_create_hwnd(this: Ptr, device: Ptr, hwnd: HWND, desc: *const DXGI_SWAP_CHAIN_DESC1, fs: *const DXGI_SWAP_CHAIN_FULLSCREEN_DESC, output: Ptr, out: *mut Ptr) -> HRESULT {
    let old: CreateHwnd = std::mem::transmute(OLD_CREATE_HWND.load(Relaxed));
    if desc.is_null() {
        return created(old(this, device, hwnd, desc, fs, output, out), out, hwnd);
    }
    let is_fse = !fs.is_null() && !(*fs).Windowed.as_bool();
    let promote_fse = is_fse && wanted() && fse_promote_wanted();
    if is_fse && !promote_fse {
        return created(old(this, device, hwnd, desc, fs, output, out), out, hwnd);
    }
    let d = *desc;
    let added = swap_upgrade_flags(this, d.Flags, true, d.SampleDesc.Count);
    if !wanted() {
        if crate::swap_upgrade_wanted() && d.SampleDesc.Count <= 1 && !INSIDE.get() && needs_swap_upgrade(d.SwapEffect, d.BufferCount, added) {
            let mut up = d;
            up.SwapEffect = upgrade_swap_effect(d.SwapEffect);
            up.BufferCount = d.BufferCount.max(2);
            up.Flags = (d.Flags & !GDI_COMPATIBLE) | added;
            if up.Scaling == DXGI_SCALING_NONE && up.SwapEffect != d.SwapEffect {
                up.Scaling = DXGI_SCALING_STRETCH;
            }
            let hr = passthrough(|| old(this, device, hwnd, &up, fs, output, out));
            if hr.is_ok() {
                if !out.is_null() && !(*out).is_null() {
                    register_upgraded(*out, added);
                }
                return created(hr, out, hwnd);
            }
        }
        return created(old(this, device, hwnd, desc, fs, output, out), out, hwnd);
    }
    let want = Want::new(d.Width, d.Height, d.Format, d.SampleDesc.Count, d.BufferUsage.0);
    let mut real = d;
    real.Format = DXGI_FORMAT_R16G16B16A16_FLOAT;
    real.SampleDesc = DXGI_SAMPLE_DESC { Count: 1, Quality: 0 };
    real.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT;
    real.BufferCount = d.BufferCount.max(2);
    real.SwapEffect = flip(d.SwapEffect);
    real.Flags = (d.Flags & !GDI_COMPATIBLE) | added;
    if promote_fse {
        real.Flags &= !(DXGI_SWAP_CHAIN_FLAG_ALLOW_MODE_SWITCH.0 as u32);
    }
    if real.Scaling == DXGI_SCALING_NONE && real.SwapEffect != d.SwapEffect {
        real.Scaling = DXGI_SCALING_STRETCH;
    }
    let fs_promoted = promote_fse.then(|| {
        let mut f = *fs;
        f.Windowed = TRUE;
        f
    });
    let fs_real = fs_promoted.as_ref().map_or(fs, |f| f as *const _);
    let (hr, used_real) = proxied(device, hwnd, want, out, || old(this, device, hwnd, &real, fs_real, output, out), || old(this, device, hwnd, desc, fs, output, out));
    if used_real && hr.is_ok() {
        if promote_fse {
            promote_borderless_window(hwnd);
        }
        if added != 0 && !out.is_null() && !(*out).is_null() {
            register_upgraded(*out, added);
        }
    }
    hr
}

/// Com promoção FSE -> Borderless Flip ligada, intercepta tentativas tardias de entrar em tela cheia exclusiva.
unsafe extern "system" fn on_set_fullscreen(this: Ptr, fullscreen: BOOL, target: Ptr) -> HRESULT {
    if !INSIDE.get() && fullscreen.as_bool() && fse_promote_wanted() {
        let hwnd = proxies()
            .iter()
            .find(|p| p.chain == this as usize)
            .map(|p| p.hwnd)
            .or_else(|| hdr12::proxies().iter().find(|p| p.chain == this as usize).map(|p| p.hwnd));
        if let Some(h) = hwnd {
            promote_borderless_window(HWND(h as *mut c_void));
            return S_OK;
        }
    }
    let old: SetFullscreen = std::mem::transmute(OLD_SET_FULLSCREEN.load(Relaxed));
    old(this, fullscreen, target)
}

unsafe extern "system" fn on_get_buffer(this: Ptr, index: u32, riid: *const GUID, out: *mut Ptr) -> HRESULT {
    if !INSIDE.get() {
        let list = proxies();
        if let Some(tex) = list.iter().find(|p| p.chain == this as usize).and_then(|p| p.tex.as_ref()) {
            return tex.query(riid, out);
        }
        drop(list);
        if let Some(p) = hdr12::proxies().iter().find(|p| p.chain == this as usize) {
            return p.buffer(index, riid, out);
        }
    }
    let old: GetBuffer = std::mem::transmute(OLD_GET_BUFFER.load(Relaxed));
    old(this, index, riid, out)
}

unsafe extern "system" fn on_get_desc(this: Ptr, out: *mut DXGI_SWAP_CHAIN_DESC) -> HRESULT {
    let old: GetDesc = std::mem::transmute(OLD_GET_DESC.load(Relaxed));
    let hr = old(this, out);
    if let Some(w) = want_of(this).filter(|_| hr.is_ok() && !out.is_null()) {
        let d = &mut *out;
        (d.BufferDesc.Format, d.SampleDesc.Count, d.BufferUsage) = (w.format, w.samples.max(1), DXGI_USAGE(w.usage));
    }
    hr
}

unsafe extern "system" fn on_get_desc1(this: Ptr, out: *mut DXGI_SWAP_CHAIN_DESC1) -> HRESULT {
    let old: GetDesc1 = std::mem::transmute(OLD_GET_DESC1.load(Relaxed));
    let hr = old(this, out);
    if let Some(w) = want_of(this).filter(|_| hr.is_ok() && !out.is_null()) {
        let d = &mut *out;
        (d.Format, d.SampleDesc.Count, d.BufferUsage) = (w.format, w.samples.max(1), DXGI_USAGE(w.usage));
    }
    hr
}

unsafe extern "system" fn on_set_color_space(this: Ptr, space: DXGI_COLOR_SPACE_TYPE) -> HRESULT {
    if !INSIDE.get() {
        let set = |w: &mut Want| if takes(w.format, space) { w.space = Some(space); S_OK } else { DXGI_ERROR_UNSUPPORTED };
        if let Some(p) = proxies().iter_mut().find(|p| p.chain == this as usize) {
            return set(&mut p.want);
        }
        if let Some(p) = hdr12::proxies().iter_mut().find(|p| p.chain == this as usize) {
            return set(&mut p.want);
        }
    }
    let old: SetColorSpace = std::mem::transmute(OLD_SET_COLOR_SPACE.load(Relaxed));
    old(this, space)
}

unsafe extern "system" fn on_check_color_space(this: Ptr, space: DXGI_COLOR_SPACE_TYPE, out: *mut u32) -> HRESULT {
    if let Some(w) = want_of(this).filter(|_| !out.is_null()) {
        *out = if takes(w.format, space) { DXGI_SWAP_CHAIN_COLOR_SPACE_SUPPORT_FLAG_PRESENT.0 as u32 } else { 0 };
        return S_OK;
    }
    let old: CheckColorSpace = std::mem::transmute(OLD_CHECK_COLOR_SPACE.load(Relaxed));
    old(this, space, out)
}

fn cache_bb_rtv(rtv: usize) {
    if rtv == 0 || BB_RTVS.iter().any(|a| a.load(Relaxed) == rtv) {
        return;
    }
    if let Some(slot) = BB_RTVS.iter().find(|a| a.load(Relaxed) == 0) {
        slot.store(rtv, Relaxed);
    } else {
        BB_RTVS[0].store(rtv, Relaxed);
    }
}

fn evict_rtv_caches(rtv: usize) {
    if rtv == 0 {
        return;
    }
    for a in &BB_RTVS {
        let _ = a.compare_exchange(rtv, 0, Relaxed, Relaxed);
    }
    for a in &NON_BB_RTVS {
        let _ = a.compare_exchange(rtv, 0, Relaxed, Relaxed);
    }
}

fn evict_srv_cache(srv: usize) {
    if srv == 0 {
        return;
    }
    for (k, v) in SRV_CACHE_KEY.iter().zip(&SRV_CACHE_VAL) {
        if k.load(Acquire) == srv {
            k.store(0, Release);
            v.store(0, Relaxed);
        }
    }
}

/// Rastreamento leve de RTV no `OMSetRenderTargets`: hits de cache têm ZERO chamadas COM (`GetResource`).
unsafe fn track(this: Ptr, count: u32, rtvs: *const Ptr) {
    if INSIDE.get() || this as usize != CTX.load(Relaxed) {
        return;
    }
    let tex = TEX.load(Relaxed);
    if tex == 0 || count == 0 || rtvs.is_null() || !shared().is_some_and(|s| ui_of(s) > 0.0) {
        ON_BB.store(false, Relaxed);
        return;
    }
    let rtv0 = *rtvs as usize;
    if rtv0 == 0 {
        ON_BB.store(false, Relaxed);
        return;
    }
    let on = if BB_RTVS.iter().any(|a| a.load(Relaxed) == rtv0) {
        true
    } else if NON_BB_RTVS.iter().any(|a| a.load(Relaxed) == rtv0) {
        false
    } else {
        let matched = ID3D11View::from_raw_borrowed(&*rtvs).and_then(|v| v.GetResource().ok()).is_some_and(|r| r.as_raw() as usize == tex);
        if matched {
            cache_bb_rtv(rtv0);
        } else {
            let slot = NON_BB_NEXT.fetch_add(1, Relaxed) % NON_BB_RTVS.len();
            NON_BB_RTVS[slot].store(rtv0, Relaxed);
        }
        matched
    };
    ON_BB.store(on, Relaxed);
    if on {
        // Sincroniza SRVs/Viewport uma vez por entrada no backbuffer (cobre RTV/SRV hazard, ClearState e ExecuteCommandList).
        PS_SRV_STATE.store(0, Relaxed);
        VP_SEEN.store(false, Relaxed);
        hook_context(this);
    }
}

fn vp_covers_screen(vp: &D3D11_VIEWPORT) -> bool {
    let size = SIZE.load(Relaxed);
    let (w, h) = ((size >> 32) as f32, (size & 0xffff_ffff) as f32);
    h > 0.0 && vp.TopLeftX <= 0.5 && vp.TopLeftY <= 0.5 && vp.Width >= w - 1.0 && vp.Height >= h - 1.0
}

/// Consulta cache lock-free de tamanho de SRV sobre referência COM comprovadamente viva na chamada atual.
unsafe fn srv_is_fullscreen_sized(v: &ID3D11ShaderResourceView, w: f32, h: f32) -> bool {
    if h <= 0.0 {
        return false;
    }
    let raw = v.as_raw() as usize;
    for i in 0..SRV_CACHE_KEY.len() {
        if SRV_CACHE_KEY[i].load(Acquire) == raw {
            let val = SRV_CACHE_VAL[i].load(Relaxed);
            if val != 0 && SRV_CACHE_KEY[i].load(Acquire) == raw {
                return val == 2;
            }
        }
    }
    let is_full = v.GetResource().and_then(|r| r.cast::<ID3D11Texture2D>()).is_ok_and(|t| {
        let mut d = D3D11_TEXTURE2D_DESC::default();
        t.GetDesc(&mut d);
        let (tw, th) = (d.Width as f32, d.Height as f32);
        th > 0.0 && tw >= w / 2.0 && (tw / th - w / h).abs() < 0.02 * w / h
    });
    let slot = SRV_CACHE_NEXT.fetch_add(1, Relaxed) % SRV_CACHE_KEY.len();
    SRV_CACHE_KEY[slot].store(0, Release);
    SRV_CACHE_VAL[slot].store(if is_full { 2 } else { 1 }, Relaxed);
    SRV_CACHE_KEY[slot].store(raw, Release);
    is_full
}

/// Avalia se o draw atual é passe de tela cheia usando viewport + máscara de SRVs (ZERO ponteiros SRV em cache).
unsafe fn is_fullscreen_draw(ctx: &ID3D11DeviceContext) -> bool {
    let size = SIZE.load(Relaxed);
    let (w, h) = ((size >> 32) as f32, (size & 0xffff_ffff) as f32);
    if h <= 0.0 {
        return false;
    }
    let vp_full = if VP_SEEN.load(Relaxed) {
        VP_FULL.load(Relaxed)
    } else {
        let (mut n, mut vp) = (1u32, D3D11_VIEWPORT::default());
        ctx.RSGetViewports(&mut n, Some(&mut vp));
        let ok = n > 0 && vp_covers_screen(&vp);
        VP_FULL.store(ok, Relaxed);
        VP_SEEN.store(true, Relaxed);
        ok
    };
    if !vp_full {
        return false;
    }
    let st = PS_SRV_STATE.load(Relaxed);
    if ((st >> 4) & 0b1111) == 0b1111 {
        return (st & 0b1111) != 0;
    }
    let mut srvs: [Option<ID3D11ShaderResourceView>; 4] = Default::default();
    ctx.PSGetShaderResources(0, Some(&mut srvs));
    let mut full_mask = 0u32;
    for (i, s) in srvs.iter().enumerate() {
        if let Some(v) = s {
            if srv_is_fullscreen_sized(v, w, h) {
                full_mask |= 1u32 << i;
            }
        }
    }
    PS_SRV_STATE.store((0b1111 << 4) | full_mask, Relaxed);
    full_mask != 0
}

/// Guarda a cena (executada no máximo UMA vez por quadro, logo antes do 1º draw de UI).
unsafe fn snap(ctx: &ID3D11DeviceContext) {
    let tex = TEX.load(Relaxed);
    let list = proxies();
    if let Some(p) = list.iter().find(|p| p.tex.as_ref().is_some_and(|t| t.as_raw() as usize == tex)) {
        if let (Some(t), Some(s)) = (&p.tex, &p.scene) {
            ctx.CopyResource(s, t);
        }
    }
}

/// Lazy Scene Copy — chamado ANTES de cada desenho no buffer do jogo:
/// - Passes de tela cheia consecutivos (TAA -> Bloom -> Vignette -> Tonemap -> FXAA) apenas marcam
///   `PHASE_SCENE` sem copiar o backbuffer 4K (`0` cópias!).
/// - Imediatamente ANTES do 1º draw não-tela-cheia (interface), copia `tex -> scene` UMA ÚNICA VEZ e entra em `PHASE_UI`.
/// - Quadros sem interface (cutscenes / HUD desligado) fazem ZERO cópias!
unsafe fn before_draw(this: Ptr, count: u32, instances: u32) {
    if INSIDE.get() || !ON_BB.load(Relaxed) || this as usize != CTX.load(Relaxed) {
        return;
    }
    let phase = PHASE.load(Relaxed);
    if phase == PHASE_LATE {
        return;
    }
    let full = if count > 6 || instances > 1 {
        false
    } else if let Some(ctx) = ID3D11DeviceContext::from_raw_borrowed(&this) {
        passthrough(|| is_fullscreen_draw(ctx))
    } else {
        false
    };
    let (next, take_before_ui) = step(phase, full);
    if take_before_ui {
        if let Some(ctx) = ID3D11DeviceContext::from_raw_borrowed(&this) {
            passthrough(|| snap(ctx));
        }
    }
    PHASE.store(next, Relaxed);
}

/// Máquina de estados Lazy Scene Copy (chamada ANTES do draw em D3D11 e D3D12):
/// - `(PHASE_NONE, true)` -> `(PHASE_SCENE, false)`: 1º passe de tela cheia (sem cópia).
/// - `(PHASE_SCENE, true)` -> `(PHASE_SCENE, false)`: passes de pós-processamento consecutivos (0 cópias!).
/// - `(PHASE_SCENE, false)` -> `(PHASE_UI, true)`: transição cena -> 1º draw de UI -> copia UMA VEZ antes do UI!
/// - `(PHASE_UI, false)` -> `(PHASE_UI, false)`: draws seguintes de UI (0 cópias).
/// - `(PHASE_UI, true)` -> `(PHASE_LATE, false)`: passe de tela cheia tardio desfaz separação (0 cópias).
pub(crate) fn step(phase: u32, full: bool) -> (u32, bool) {
    match (phase, full) {
        (PHASE_LATE, _) => (PHASE_LATE, false),
        (PHASE_UI, true) => (PHASE_LATE, false),
        (PHASE_UI, false) => (PHASE_UI, false),
        (PHASE_SCENE, true) => (PHASE_SCENE, false),
        (PHASE_SCENE, false) => (PHASE_UI, true),
        (_, true) => (PHASE_SCENE, false),
        (_, false) => (PHASE_NONE, false),
    }
}

unsafe extern "system" fn on_om_set(this: Ptr, count: u32, rtvs: *const Ptr, dsv: Ptr) {
    let old: OmSet = std::mem::transmute(OLD_OM_SET.load(Relaxed));
    old(this, count, rtvs, dsv);
    track(this, count, rtvs);
}

unsafe extern "system" fn on_om_set_uav(this: Ptr, count: u32, rtvs: *const Ptr, dsv: Ptr, start: u32, uavs: u32, views: *const Ptr, counts: *const u32) {
    let old: OmSetUav = std::mem::transmute(OLD_OM_SET_UAV.load(Relaxed));
    old(this, count, rtvs, dsv, start, uavs, views, counts);
    if count != D3D11_KEEP_RENDER_TARGETS_AND_DEPTH_STENCIL {
        track(this, count, rtvs);
    }
}

unsafe extern "system" fn on_rs_set_viewports(this: Ptr, count: u32, vps: *const D3D11_VIEWPORT) {
    let old: SetViewports = std::mem::transmute(OLD_RS_SET_VIEWPORTS.load(Relaxed));
    old(this, count, vps);
    if !INSIDE.get() && this as usize == CTX.load(Relaxed) {
        let ok = count > 0 && !vps.is_null() && vp_covers_screen(&*vps);
        VP_FULL.store(ok, Relaxed);
        VP_SEEN.store(true, Relaxed);
    }
}

unsafe extern "system" fn on_ps_set_srv(this: Ptr, start: u32, count: u32, views: *const Ptr) {
    let old: PsSetSrv = std::mem::transmute(OLD_PS_SET_SRV.load(Relaxed));
    old(this, start, count, views);
    if !INSIDE.get() && ON_BB.load(Relaxed) && this as usize == CTX.load(Relaxed) && start < 4 && count > 0 {
        let size = SIZE.load(Relaxed);
        let (w, h) = ((size >> 32) as f32, (size & 0xffff_ffff) as f32);
        if h > 0.0 {
            let end = start.saturating_add(count).min(4);
            let mut full_bits = 0u32;
            for slot in start..end {
                let ptr = if views.is_null() { std::ptr::null_mut() } else { *views.add((slot - start) as usize) };
                if let Some(v) = ID3D11ShaderResourceView::from_raw_borrowed(&ptr) {
                    if srv_is_fullscreen_sized(v, w, h) {
                        full_bits |= 1u32 << slot;
                    }
                }
            }
            let mut cur = PS_SRV_STATE.load(Relaxed);
            loop {
                let next = update_srv_state(cur, start, count, full_bits);
                match PS_SRV_STATE.compare_exchange_weak(cur, next, Relaxed, Relaxed) {
                    Ok(_) => break,
                    Err(actual) => cur = actual,
                }
            }
        }
    }
}

unsafe extern "system" fn on_draw(this: Ptr, count: u32, start: u32) {
    before_draw(this, count, 1);
    let old: Draw = std::mem::transmute(OLD_DRAW.load(Relaxed));
    old(this, count, start);
}

unsafe extern "system" fn on_draw_indexed(this: Ptr, count: u32, start: u32, base: i32) {
    before_draw(this, count, 1);
    let old: DrawIndexed = std::mem::transmute(OLD_DRAW_INDEXED.load(Relaxed));
    old(this, count, start, base);
}

unsafe extern "system" fn on_draw_instanced(this: Ptr, count: u32, instances: u32, start: u32, first: u32) {
    before_draw(this, count, instances);
    let old: DrawInstanced = std::mem::transmute(OLD_DRAW_INSTANCED.load(Relaxed));
    old(this, count, instances, start, first);
}

unsafe extern "system" fn on_draw_indexed_instanced(this: Ptr, count: u32, instances: u32, start: u32, base: i32, first: u32) {
    before_draw(this, count, instances);
    let old: DrawIndexedInstanced = std::mem::transmute(OLD_DRAW_INDEXED_INSTANCED.load(Relaxed));
    old(this, count, instances, start, base, first);
}

/// `ResizeBuffers` e `ResizeBuffers1`: a cadeia de verdade segue FP16 e preserva flags de Upgrade de Swapchain.
unsafe fn resize(this: Ptr, count: u32, format: DXGI_FORMAT, flags: u32, call: impl FnOnce(u32, DXGI_FORMAT, u32) -> HRESULT) -> HRESULT {
    crate::pace::invalidate_chain(this);
    let extra_flags = UPGRADED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|u| u.chain == this as usize)
        .map_or(0, |u| u.added_flags);
    let mut clean_flags = (flags & !GDI_COMPATIBLE) | extra_flags;
    if fse_promote_wanted() {
        clean_flags &= !(DXGI_SWAP_CHAIN_FLAG_ALLOW_MODE_SWITCH.0 as u32);
    }
    let mut list = proxies();
    let Some(p) = list.iter_mut().find(|p| !INSIDE.get() && p.chain == this as usize) else {
        drop(list);
        if INSIDE.get() {
            return call(count, format, flags);
        }
        if hdr12::has(this) {
            return hdr12::resize(this, count, format, clean_flags, call);
        }
        if extra_flags != 0 {
            let c = if count == 0 { 0 } else { count.max(2) };
            return call(c, format, (flags & !GDI_COMPATIBLE) | extra_flags);
        }
        return call(count, format, flags);
    };
    p.drop_buffers();
    let hr = passthrough(|| call(if count == 0 { 0 } else { count.max(2) }, DXGI_FORMAT_R16G16B16A16_FLOAT, clean_flags));
    if format != DXGI_FORMAT_UNKNOWN {
        p.want.format = format;
    }
    if hr.is_err() {
        note(hr);
    }
    if let Err(e) = passthrough(|| p.rebuild(this)) {
        note(e.code());
    }
    hr
}

unsafe extern "system" fn on_resize(this: Ptr, count: u32, w: u32, h: u32, format: DXGI_FORMAT, flags: u32) -> HRESULT {
    let old: Resize = std::mem::transmute(OLD_RESIZE.load(Relaxed));
    resize(this, count, format, flags, |c, f, fl| old(this, c, w, h, f, fl))
}

unsafe extern "system" fn on_resize1(this: Ptr, count: u32, w: u32, h: u32, format: DXGI_FORMAT, flags: u32, mask: *const u32, queues: *const Ptr) -> HRESULT {
    let old: Resize1 = std::mem::transmute(OLD_RESIZE1.load(Relaxed));
    resize(this, count, format, flags, |c, f, fl| old(this, c, w, h, f, fl, mask, queues))
}

unsafe fn view<D: Copy>(old: &AtomicUsize, this: Ptr, res: Ptr, desc: *const c_void, out: *mut Ptr, make: impl FnOnce(Want) -> D) -> HRESULT {
    let old: CreateView = std::mem::transmute(old.load(Relaxed));
    let want = || proxies().iter().find(|p| p.tex.as_ref().is_some_and(|t| t.as_raw() == res)).map(|p| p.want);
    match view_desc(desc, want, make) {
        Some(d) => old(this, res, &d as *const D as *const c_void, out),
        None => old(this, res, desc, out),
    }
}

unsafe extern "system" fn on_create_srv(this: Ptr, res: Ptr, desc: *const c_void, out: *mut Ptr) -> HRESULT {
    let hr = view(&OLD_CREATE_SRV, this, res, desc, out, |w| srv_desc(w.format, w.samples > 1));
    if hr.is_ok() && !out.is_null() {
        evict_srv_cache(*out as usize);
    }
    hr
}

unsafe extern "system" fn on_create_rtv(this: Ptr, res: Ptr, desc: *const c_void, out: *mut Ptr) -> HRESULT {
    let hr = view(&OLD_CREATE_RTV, this, res, desc, out, |w| D3D11_RENDER_TARGET_VIEW_DESC {
        Format: w.format,
        ViewDimension: if w.samples > 1 { D3D11_RTV_DIMENSION_TEXTURE2DMS } else { D3D11_RTV_DIMENSION_TEXTURE2D },
        ..Default::default()
    });
    if hr.is_ok() && !out.is_null() && !INSIDE.get() {
        let rtv = *out as usize;
        evict_rtv_caches(rtv);
        let tex = TEX.load(Relaxed);
        if tex != 0 && res as usize == tex {
            cache_bb_rtv(rtv);
        }
    }
    hr
}

unsafe extern "system" fn on_create_uav(this: Ptr, res: Ptr, desc: *const c_void, out: *mut Ptr) -> HRESULT {
    view(&OLD_CREATE_UAV, this, res, desc, out, |w| D3D11_UNORDERED_ACCESS_VIEW_DESC { Format: w.format, ViewDimension: D3D11_UAV_DIMENSION_TEXTURE2D, ..Default::default() })
}

fn table(obj: Ptr) -> *mut usize {
    unsafe { *(obj as *const *mut usize) }
}

pub unsafe fn hook_chain(chain: Ptr) -> bool {
    let t = table(chain);
    let done = crate::hook_present(chain)
        & patch(t, SLOT_GET_BUFFER, on_get_buffer as *const () as usize, &OLD_GET_BUFFER)
        & patch(t, SLOT_SET_FULLSCREEN, on_set_fullscreen as *const () as usize, &OLD_SET_FULLSCREEN)
        & patch(t, SLOT_GET_DESC, on_get_desc as *const () as usize, &OLD_GET_DESC)
        & patch(t, SLOT_RESIZE, on_resize as *const () as usize, &OLD_RESIZE);
    let Some(c) = IDXGISwapChain::from_raw_borrowed(&chain) else { return done };
    if let Ok(c1) = c.cast::<IDXGISwapChain1>() {
        patch(table(c1.as_raw()), SLOT_GET_DESC1, on_get_desc1 as *const () as usize, &OLD_GET_DESC1);
    }
    if let Ok(c3) = c.cast::<IDXGISwapChain3>() {
        let t3 = table(c3.as_raw());
        patch(t3, SLOT_CHECK_COLOR_SPACE, on_check_color_space as *const () as usize, &OLD_CHECK_COLOR_SPACE);
        patch(t3, SLOT_SET_COLOR_SPACE, on_set_color_space as *const () as usize, &OLD_SET_COLOR_SPACE);
        patch(t3, SLOT_RESIZE1, on_resize1 as *const () as usize, &OLD_RESIZE1);
    }
    done
}

/// shortcut: só as vistas do D3D11.0; as `...1` do D3D11.3 com descrição nula falham no buffer sem
/// tipo. Ligar se aparecer jogo que use.
unsafe fn hook_device(device: &ID3D11Device) {
    let t = table(device.as_raw());
    patch(t, SLOT_CREATE_SRV, on_create_srv as *const () as usize, &OLD_CREATE_SRV);
    patch(t, SLOT_CREATE_UAV, on_create_uav as *const () as usize, &OLD_CREATE_UAV);
    patch(t, SLOT_CREATE_RTV, on_create_rtv as *const () as usize, &OLD_CREATE_RTV);
}

pub unsafe fn rehook() {
    let ctx = CTX.load(Relaxed);
    if ctx != 0 {
        hook_context(ctx as Ptr);
    }
}

/// shortcut: a interface só é vista pelos `Draw*` comuns do contexto imediato; contexto adiado,
/// `DrawAuto` e os indiretos não contam. Ligar se aparecer jogo que desenhe a interface assim.
unsafe fn hook_context(ctx: Ptr) {
    let t = table(ctx);
    patch(t, SLOT_PS_SET_SRV, on_ps_set_srv as *const () as usize, &OLD_PS_SET_SRV);
    patch(t, SLOT_DRAW_INDEXED, on_draw_indexed as *const () as usize, &OLD_DRAW_INDEXED);
    patch(t, SLOT_DRAW, on_draw as *const () as usize, &OLD_DRAW);
    patch(t, SLOT_DRAW_INDEXED_INSTANCED, on_draw_indexed_instanced as *const () as usize, &OLD_DRAW_INDEXED_INSTANCED);
    patch(t, SLOT_DRAW_INSTANCED, on_draw_instanced as *const () as usize, &OLD_DRAW_INSTANCED);
    patch(t, SLOT_OM_SET, on_om_set as *const () as usize, &OLD_OM_SET);
    patch(t, SLOT_OM_SET_UAV, on_om_set_uav as *const () as usize, &OLD_OM_SET_UAV);
    patch(t, SLOT_RS_SET_VIEWPORTS, on_rs_set_viewports as *const () as usize, &OLD_RS_SET_VIEWPORTS);
}

pub unsafe fn install() -> bool {
    let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else { return false };
    let mut done = patch(table(factory.as_raw()), SLOT_CREATE, on_create as *const () as usize, &OLD_CREATE);
    if let Ok(f2) = factory.cast::<IDXGIFactory2>() {
        done &= patch(table(f2.as_raw()), SLOT_CREATE_HWND, on_create_hwnd as *const () as usize, &OLD_CREATE_HWND);
    }
    done
}

// shortcut: se o jogo criar a cadeia antes disto, o overlay fica de fora nesta abertura.
pub unsafe fn let_steam_in() {
    let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else { return };
    let t = table(factory.as_raw());
    let t2 = factory.cast::<IDXGIFactory2>().ok().map(|f| table(f.as_raw()));
    unpatch(t, SLOT_CREATE, on_create as *const () as usize, &OLD_CREATE);
    if let Some(t2) = t2 {
        unpatch(t2, SLOT_CREATE_HWND, on_create_hwnd as *const () as usize, &OLD_CREATE_HWND);
    }
    drop(CreateDXGIFactory1::<IDXGIFactory1>());
    patch(t, SLOT_CREATE, on_create as *const () as usize, &OLD_CREATE);
    if let Some(t2) = t2 {
        patch(t2, SLOT_CREATE_HWND, on_create_hwnd as *const () as usize, &OLD_CREATE_HWND);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mul3(m: [[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
        [
            m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
            m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
            m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
        ]
    }

    fn rgb709_to_oklab_cpu(nits709: [f64; 3]) -> [f64; 3] {
        const RGB709_TO_LMS: [[f64; 3]; 3] = [
            [0.4122214708, 0.5363325363, 0.0514459929],
            [0.2119034982, 0.6806995451, 0.1073969566],
            [0.0883024619, 0.2817188376, 0.6299787005],
        ];
        const LMS_TO_OKLAB: [[f64; 3]; 3] = [
            [0.2104542553, 0.7936177850, -0.0040720468],
            [1.9779984951, -2.4285922050, 0.4505937099],
            [0.0259040371, 0.7827717662, -0.8086757660],
        ];
        let lms = mul3(RGB709_TO_LMS, [nits709[0] * 0.01, nits709[1] * 0.01, nits709[2] * 0.01]);
        let c = lms.map(|x| x.cbrt());
        mul3(LMS_TO_OKLAB, c)
    }

    fn oklab_to_rgb709_cpu(lab: [f64; 3]) -> [f64; 3] {
        const OKLAB_TO_LMS: [[f64; 3]; 3] = [
            [1.0, 0.3963377774, 0.2158037573],
            [1.0, -0.1055613458, -0.0638541728],
            [1.0, -0.0894841775, -1.2914855480],
        ];
        const LMS_TO_RGB709: [[f64; 3]; 3] = [
            [4.0767416621, -3.3077115913, 0.2309699292],
            [-1.2684380046, 2.6097574011, -0.3413193965],
            [-0.0041960863, -0.7034186147, 1.7076147010],
        ];
        let c = mul3(OKLAB_TO_LMS, lab);
        let lms = [c[0] * c[0] * c[0], c[1] * c[1] * c[1], c[2] * c[2] * c[2]];
        let rgb = mul3(LMS_TO_RGB709, lms);
        [rgb[0] * 100.0, rgb[1] * 100.0, rgb[2] * 100.0]
    }

    fn compress_bt2020_peak_cpu(nits709: [f64; 3], peak: f64) -> [f64; 3] {
        const BT709_TO_2020: [[f64; 3]; 3] = [
            [0.6274039, 0.3292830, 0.0433131],
            [0.0690973, 0.9195404, 0.0113623],
            [0.0163914, 0.0880133, 0.8955953],
        ];
        const BT2020_TO_709: [[f64; 3]; 3] = [
            [1.6604910, -0.5876411, -0.0728499],
            [-0.1245505, 1.1328999, -0.0083494],
            [-0.0181508, -0.1005789, 1.1187297],
        ];
        let mut c20 = mul3(BT709_TO_2020, nits709);
        let y20 = (0.2627 * c20[0] + 0.6780 * c20[1] + 0.0593 * c20[2]).max(0.0);
        let min20 = c20[0].min(c20[1]).min(c20[2]);
        if min20 < 0.0 {
            let t = (y20 / (y20 - min20).max(1e-6)).clamp(0.0, 1.0);
            c20 = [y20 + (c20[0] - y20) * t, y20 + (c20[1] - y20) * t, y20 + (c20[2] - y20) * t];
        }
        let max20 = c20[0].max(c20[1]).max(c20[2]);
        if max20 > peak && peak > 1e-3 {
            let s = peak / max20;
            c20 = [c20[0] * s, c20[1] * s, c20[2] * s];
        }
        c20 = [c20[0].clamp(0.0, peak), c20[1].clamp(0.0, peak), c20[2].clamp(0.0, peak)];
        mul3(BT2020_TO_709, c20)
    }

    fn sdr_fallback_cpu(nits709: [f64; 3], src_paper: f64) -> [f64; 3] {
        let p = src_paper.max(80.0);
        let mut sdr = [nits709[0].max(0.0) / p, nits709[1].max(0.0) / p, nits709[2].max(0.0) / p];
        let y = (0.2126 * sdr[0] + 0.7152 * sdr[1] + 0.0722 * sdr[2]).max(0.0);
        let y_tm = if y <= 0.65 { y } else { 0.65 + 0.35 * ((y - 0.65) / (0.35 + (y - 0.65))) };
        if y > 1e-6 {
            let k = y_tm / y;
            sdr = [sdr[0] * k, sdr[1] * k, sdr[2] * k];
        }
        let m = sdr[0].max(sdr[1]).max(sdr[2]);
        if m > 1.0 {
            let t = (1.0 - y_tm) / (m - y_tm).max(1e-6);
            sdr = [y_tm + (sdr[0] - y_tm) * t, y_tm + (sdr[1] - y_tm) * t, y_tm + (sdr[2] - y_tm) * t];
        }
        [sdr[0].clamp(0.0, 1.0), sdr[1].clamp(0.0, 1.0), sdr[2].clamp(0.0, 1.0)]
    }

    fn black_floor_toe_cpu(y: f64, toe: f64) -> f64 {
        if toe <= 1e-5 || y <= 0.0 {
            return y.max(0.0);
        }
        let d = y + toe;
        let soft = (y * y * y) / (d * d);
        let t = (y / (12.0 * toe)).clamp(0.0, 1.0);
        let w = t * t * (3.0 - 2.0 * t);
        soft + (y - soft) * w
    }

    #[test]
    fn precompiled_dxbc_blobs_and_params_match() {
        for (name, blob) in [("vs", VS_DXBC), ("ps", PS_DXBC), ("cs", CS_DXBC), ("rs", RS_DXBC)] {
            assert!(blob.len() >= 32, "{name} DXBC too small: {}", blob.len());
            assert_eq!(&blob[..4], b"DXBC", "{name} missing DXBC magic");
        }
        // cbuffer C: 20 números de 4 bytes (as 20 constantes da raiz do D3D12 / 80 B push constants Vulkan).
        assert_eq!(std::mem::size_of::<Params>(), 80);
    }

    /// A curva de contraste do `SHADER`, conta por conta.
    fn contrasted(c: f32, contrast: f32) -> f32 {
        let p = 1.0 + contrast;
        if c < 0.5 { 0.5 * (2.0 * c).powf(p) } else { 1.0 - 0.5 * (2.0 - 2.0 * c).powf(p) }
    }

    #[test]
    fn contrast_neutral_and_monotonic() {
        assert!(SHADER.contains("float p = 1 + contrast;\n    return c < 0.5 ? 0.5 * pow(2 * c, p) : 1 - 0.5 * pow(2 - 2 * c, p);")
            || SHADER.contains("float p = 1 + contrast;\r\n    return c < 0.5 ? 0.5 * pow(2 * c, p) : 1 - 0.5 * pow(2 - 2 * c, p);"));
        for k in [-0.5f32, -0.2, 0.0, 0.3, 0.5] {
            let mut last = -1.0;
            for i in 0..=1000 {
                let c = i as f32 / 1000.0;
                let v = contrasted(c, k);
                if k == 0.0 {
                    assert!((v - c).abs() < 1e-6, "neutro em {c}: {v}");
                }
                assert!(v >= last, "{k} desce em {c}");
                last = v;
            }
            assert_eq!((contrasted(0.0, k), contrasted(0.5, k), contrasted(1.0, k)), (0.0, 0.5, 1.0));
        }
        assert!(contrasted(0.25, 0.3) < 0.25 && contrasted(0.75, 0.3) > 0.75);
    }

    #[test]
    fn lazy_scene_copy_zero_on_hudless_and_one_before_first_ui() {
        // Caso 1: 5 passes de tela cheia consecutivos (TAA->Bloom->Vignette->Tonemap->FXAA) + 0 draws de UI = 0 cópias!
        let mut phase = PHASE_NONE;
        let mut copies = 0u32;
        for _ in 0..5 {
            let (next, snap) = step(phase, true);
            if snap {
                copies += 1;
            }
            phase = next;
        }
        assert_eq!(phase, PHASE_SCENE);
        assert_eq!(copies, 0, "5 fullscreen passes with 0 UI draws must perform 0 copies");

        // Caso 2: 5 passes de tela cheia + 3 draws de UI = EXATAMENTE 1 cópia (imediatamente antes do 1º draw de UI)!
        let mut phase = PHASE_NONE;
        let mut copies = 0u32;
        let mut copy_at_draw = None;
        for d in 0..8 {
            let full = d < 5;
            let (next, snap) = step(phase, full);
            if snap {
                copies += 1;
                copy_at_draw = Some(d);
            }
            phase = next;
        }
        assert_eq!(phase, PHASE_UI);
        assert_eq!(copies, 1, "5 fullscreen passes + 3 UI draws must perform exactly 1 copy");
        assert_eq!(copy_at_draw, Some(5), "single copy must happen right before the first UI draw");

        // Caso 3: passe de tela cheia depois da interface invalida a separação sem copiar de novo.
        assert_eq!(step(PHASE_UI, true), (PHASE_LATE, false));
        assert_eq!(step(PHASE_LATE, false), (PHASE_LATE, false));
        assert_eq!(step(PHASE_LATE, true), (PHASE_LATE, false));
        assert_eq!(step(PHASE_NONE, false), (PHASE_NONE, false));
    }

    #[test]
    fn oklab_hue_preservation_and_monotonicity_up_to_4000_nits() {
        // Cores críticas que o clipping linear RGB entorta (fogo, pele, pôr do sol, céu, esmeralda).
        let samples = [
            ("fire", [1.0, 0.32, 0.05]),
            ("skin", [0.85, 0.58, 0.42]),
            ("sunset", [1.0, 0.18, 0.12]),
            ("sky", [0.18, 0.48, 0.96]),
            ("emerald", [0.10, 0.85, 0.35]),
        ];
        let peak = 4000.0;
        for (name, base) in samples {
            let lab0 = rgb709_to_oklab_cpu([base[0] * 100.0, base[1] * 100.0, base[2] * 100.0]);
            let hue0 = lab0[2].atan2(lab0[1]);
            let mut prev_l = -1.0f64;
            for step_i in 1..=80 {
                let target_nits = step_i as f64 * 50.0; // 50 até 4000 nits
                let mut lab = rgb709_to_oklab_cpu([base[0] * 100.0, base[1] * 100.0, base[2] * 100.0]);
                lab[1] *= 1.15;
                lab[2] *= 1.15;
                let s = (target_nits / 100.0).cbrt();
                lab = [lab[0] * s, lab[1] * s, lab[2] * s];
                let out709 = compress_bt2020_peak_cpu(oklab_to_rgb709_cpu(lab), peak);
                let out_lab = rgb709_to_oklab_cpu(out709);
                let hue = out_lab[2].atan2(out_lab[1]);
                let mut dh = (hue - hue0).abs().to_degrees();
                if dh > 180.0 {
                    dh = 360.0 - dh;
                }
                assert!(dh < 0.5, "{name} drifted {dh:.3} deg at {target_nits} nits");
                assert!(out_lab[0] >= prev_l - 1e-6, "{name} non-monotonic L at {target_nits} nits");
                prev_l = out_lab[0];
            }
        }
    }

    #[test]
    fn black_floor_toe_monotonic_no_crush_and_exact_midtones() {
        let toe = 1.5;
        assert_eq!(black_floor_toe_cpu(0.0, toe), 0.0);
        // Sombra elevada (0.5 * toe) cai drasticamente sem zerar (sem esmagar detalhe).
        let dark = black_floor_toe_cpu(0.5 * toe, toe);
        assert!(dark > 0.0 && dark < 0.25 * toe, "dark={dark}");
        // Estritamente monotônica em toda a curva.
        let mut prev = 0.0;
        for i in 1..=2000 {
            let y = i as f64 * 0.02;
            let out = black_floor_toe_cpu(y, toe);
            assert!(out > prev, "non-monotonic at y={y}: {out} <= {prev}");
            prev = out;
        }
        // Meios-tons (>= 12 * toe) ficam 100% intactos.
        assert!((black_floor_toe_cpu(25.0, toe) - 25.0).abs() < 1e-9);
        assert!((black_floor_toe_cpu(203.0, toe) - 203.0).abs() < 1e-9);
    }

    #[test]
    fn views_without_format_get_the_game_format() {
        let w = Want::new(1920, 1080, DXGI_FORMAT_B8G8R8A8_UNORM, 1, 0);
        let make = |w: Want| D3D11_RENDER_TARGET_VIEW_DESC { Format: w.format, ..Default::default() };
        let ask = |format| D3D11_RENDER_TARGET_VIEW_DESC { Format: format, ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2DARRAY, ..Default::default() };
        let run = |d: Option<&D3D11_RENDER_TARGET_VIEW_DESC>| unsafe { view_desc(d.map_or(std::ptr::null(), |d| d as *const _ as *const c_void), || Some(w), make) };
        assert_eq!(run(None).map(|d| d.Format), Some(DXGI_FORMAT_B8G8R8A8_UNORM));
        for f in [DXGI_FORMAT_UNKNOWN, typeless(w.format)] {
            let d = run(Some(&ask(f))).unwrap();
            assert_eq!((d.Format, d.ViewDimension), (DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_RTV_DIMENSION_TEXTURE2DARRAY));
        }
        assert!(run(Some(&ask(DXGI_FORMAT_B8G8R8A8_UNORM_SRGB))).is_none());
        assert_eq!(typeless(DXGI_FORMAT_R10G10B10A2_UNORM), DXGI_FORMAT_R10G10B10A2_UNORM);
    }

    #[test]
    fn color_space_by_format() {
        let mut w = Want::new(1920, 1080, DXGI_FORMAT_R10G10B10A2_UNORM, 1, 0);
        assert!(w.untold());
        assert_eq!((w.mode(false), w.mode(true)), (MODE_SDR, MODE_HDR10));
        assert!(takes(w.format, DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020));
        w.space = Some(DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
        assert!(!w.untold());
        assert_eq!(w.mode(true), MODE_SDR);
        w.space = Some(DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020);
        assert_eq!(w.mode(false), MODE_HDR10);
        assert!(!takes(DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020));
        assert!(takes(DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709));
        let f = Want::new(1920, 1080, DXGI_FORMAT_R16G16B16A16_FLOAT, 1, 0);
        assert!(!f.untold());
        assert_eq!(f.mode(false), MODE_SCRGB);
        assert!(takes(f.format, DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709));
    }

    #[test]
    fn swap_upgrade_skips_native_flip_waitable() {
        assert!(!needs_swap_upgrade(DXGI_SWAP_EFFECT_FLIP_DISCARD, 2, 0));
        assert!(!needs_swap_upgrade(DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, 3, 0));
        assert!(needs_swap_upgrade(DXGI_SWAP_EFFECT_DISCARD, 2, 0));
        assert!(needs_swap_upgrade(DXGI_SWAP_EFFECT_FLIP_DISCARD, 1, 0));
        assert!(needs_swap_upgrade(DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, 2, DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING.0 as u32));
        assert_eq!(upgrade_swap_effect(DXGI_SWAP_EFFECT_DISCARD), DXGI_SWAP_EFFECT_FLIP_DISCARD);
        assert_eq!(upgrade_swap_effect(DXGI_SWAP_EFFECT_SEQUENTIAL), DXGI_SWAP_EFFECT_FLIP_DISCARD);
        assert_eq!(upgrade_swap_effect(DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL), DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL);
    }

    #[test]
    fn compress_bt2020_preserves_exact_calibrated_peak_and_sdr_fallback_never_clips() {
        // Branco calibrado em 1000 nits numa tela de 1000 nits sai 1000.0 nits exatos (zero perda de 14%).
        let w = compress_bt2020_peak_cpu([1000.0, 1000.0, 1000.0], 1000.0);
        for ch in w {
            assert!((ch - 1000.0).abs() < 1e-3, "peak lost: {ch}");
        }
        // Fallback `!win_hdr` em HDR nativo: sombras 1:1, paper white nítido e monotônico até 10.000 nits sem clip.
        let mut prev = -1.0f64;
        for nits in [0.0, 40.0, 100.0, 203.0, 400.0, 1000.0, 4000.0, 10000.0] {
            let out = sdr_fallback_cpu([nits, nits, nits], 203.0);
            assert!(out[0] > prev, "non-monotonic at {nits} nits: {} <= {prev}", out[0]);
            assert!(out[0] < 1.0, "hard-clipped at {nits} nits: {}", out[0]);
            prev = out[0];
        }
        // 40 nits (< 0.65 * 203) preserva linearidade exata.
        let shadow = sdr_fallback_cpu([40.0, 40.0, 40.0], 203.0);
        assert!((shadow[0] - 40.0 / 203.0).abs() < 1e-6);
    }

    #[test]
    fn srv_state_bitmask_handles_partial_slots_and_u32_overflow() {
        let st = update_srv_state(0, 1, 2, 0b0010);
        assert_eq!(st, (0b0110 << 4) | 0b0010);
        let st = update_srv_state(st, 0, u32::MAX, 0b1000);
        assert_eq!(st, (0b1111 << 4) | 0b1000);
        let st = update_srv_state(st, 3, 1, 0);
        assert_eq!(st, (0b1111 << 4) | 0b0000);
        // Fora de 0..4 não altera o estado.
        assert_eq!(update_srv_state(st, 4, 2, 0b1111), st);
    }

    #[test]
    fn hdr_capability_decoders_and_deband_format_gating() {
        assert!(!decode_hdr_cap_v2(0x00));
        assert!(!decode_hdr_cap_v2(0x40 | 0x80)); // ACM / WCG somente SDR
        assert!(decode_hdr_cap_v2(0x10)); // HDR suportado (mesmo desligado)
        assert!(!decode_hdr_cap_legacy(0x00));
        assert!(!decode_hdr_cap_legacy(0x01 | 0x04)); // WCG forçado (sem HDR)
        assert!(decode_hdr_cap_legacy(0x01)); // HDR suportado legado
        assert_eq!(unorm_view(DXGI_FORMAT_B8G8R8A8_UNORM_SRGB), DXGI_FORMAT_B8G8R8A8_UNORM);
        assert_eq!(unorm_view(DXGI_FORMAT_R10G10B10A2_UNORM), DXGI_FORMAT_R10G10B10A2_UNORM);
        assert!(is_8bit_format(DXGI_FORMAT_R8G8B8A8_UNORM_SRGB));
        assert!(!is_8bit_format(DXGI_FORMAT_R10G10B10A2_UNORM));
        assert!(!is_8bit_format(DXGI_FORMAT_R16G16B16A16_FLOAT));
        // Deband desligado em SDR 10-bit mesmo quando HDR_FLAG_DEBAND está ativo em Shared.
        let s: Shared = unsafe { std::mem::zeroed() };
        s.hdr_peak.store(1000.0f32.to_bits(), Relaxed);
        s.hdr_paper.store(200.0f32.to_bits(), Relaxed);
        s.hdr_flags.store(crate::HDR_FLAG_DEBAND, Relaxed);
        assert_eq!(params(&s, false, true, MODE_SDR, false, true).flags & crate::HDR_FLAG_DEBAND, crate::HDR_FLAG_DEBAND);
        assert_eq!(params(&s, false, false, MODE_SDR, false, true).flags & crate::HDR_FLAG_DEBAND, 0);
    }
}

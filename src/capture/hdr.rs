//! Conversão de cor na GPU quando o monitor está em HDR.
//! SDR: mesma curva da foto, em shader. HDR10: leva para BT.2020 e PQ.

use windows::core::*;
use windows::Win32::Foundation::E_INVALIDARG;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;

pub(crate) use prisma_shader::{compile, VS};

const PS_SDR: &str = r#"
Texture2D tex : register(t0);
SamplerState smp : register(s0);
cbuffer C : register(b0) { float scale; };
float roll(float l) {
    const float k = 0.8;
    return l <= k ? l : k + (1 - k) * (1 - exp(-(l - k) / (1 - k)));
}
float srgb(float v) {
    v = saturate(v);
    return v <= 0.0031308 ? 12.92 * v : 1.055 * pow(v, 1 / 2.4) - 0.055;
}
float4 main(float4 p : SV_Position, float2 t : T) : SV_Target {
    float3 c = max(tex.Sample(smp, t).rgb, 0) * scale;
    float l = dot(c, float3(0.2126, 0.7152, 0.0722));
    if (l > 0) c *= roll(l) / l;
    return float4(srgb(c.r), srgb(c.g), srgb(c.b), 1);
}
"#;

const PS_HDR10: &str = r#"
Texture2D tex : register(t0);
SamplerState smp : register(s0);
cbuffer C : register(b0) { float scale; };
float3 pq(float3 v) {
    const float m1 = 0.1593017578125, m2 = 78.84375, c1 = 0.8359375, c2 = 18.8515625, c3 = 18.6875;
    float3 p = pow(max(v, 0), m1);
    return pow((c1 + c2 * p) / (1 + c3 * p), m2);
}
float4 main(float4 p : SV_Position, float2 t : T) : SV_Target {
    float3 c = tex.Sample(smp, t).rgb;
    float3x3 m = float3x3(0.6274, 0.3293, 0.0433, 0.0691, 0.9195, 0.0114, 0.0164, 0.0880, 0.8956);
    c = mul(m, c) * 80.0 / 10000.0;
    return float4(pq(c), 1);
}
"#;

/// RGB para YUV 4:4:4 (BT.709, faixa limitada), gravado como AYUV: na memória V, U, Y e A.
const PS_AYUV: &str = r#"
Texture2D tex : register(t0);
SamplerState smp : register(s0);
float4 main(float4 p : SV_Position, float2 t : T) : SV_Target {
    float3 c = tex.Sample(smp, t).rgb;
    float y = dot(c, float3(0.2126, 0.7152, 0.0722));
    float u = (c.b - y) / 1.8556;
    float v = (c.r - y) / 1.5748;
    return float4((128 + 224 * v) / 255, (128 + 224 * u) / 255, (16 + 219 * y) / 255, 1);
}
"#;

/// Prepara o quadro do 4:4:4: escala e converte a cor num shader, porque o processador de vídeo do
/// Windows não grava AYUV e o NVENC, recebendo RGB, gasta uns 10 ms convertendo um quadro 4K.
pub struct ToAyuv {
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    smp: ID3D11SamplerState,
    srv: ID3D11ShaderResourceView,
    outs: Vec<(ID3D11Texture2D, ID3D11RenderTargetView)>,
    next: usize,
    w: u32,
    h: u32,
}

impl ToAyuv {
    pub fn new(dev: &ID3D11Device, src: &ID3D11Texture2D, w: u32, h: u32) -> Result<Self> {
        unsafe {
            let vb = compile(VS, s!("vs_5_0"))?;
            let pb = compile(PS_AYUV, s!("ps_5_0"))?;
            let (mut vs, mut ps) = (None, None);
            dev.CreateVertexShader(&vb, None, Some(&mut vs))?;
            dev.CreatePixelShader(&pb, None, Some(&mut ps))?;
            let sd = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            let mut smp = None;
            dev.CreateSamplerState(&sd, Some(&mut smp))?;
            let mut srv = None;
            dev.CreateShaderResourceView(src, None, Some(&mut srv))?;
            let mut outs = Vec::new();
            // Vários na roda: o NVENC ainda pode estar lendo o anterior.
            for _ in 0..16 {
                let td = D3D11_TEXTURE2D_DESC {
                    Width: w,
                    Height: h,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_AYUV,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                    ..Default::default()
                };
                let mut t = None;
                dev.CreateTexture2D(&td, None, Some(&mut t))?;
                let t = t.unwrap();
                let rd = D3D11_RENDER_TARGET_VIEW_DESC {
                    Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                    ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_RENDER_TARGET_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_RTV { MipSlice: 0 } },
                };
                let mut rtv = None;
                dev.CreateRenderTargetView(&t, Some(&rd), Some(&mut rtv))?;
                outs.push((t, rtv.unwrap()));
            }
            Ok(Self { vs: vs.unwrap(), ps: ps.unwrap(), smp: smp.unwrap(), srv: srv.unwrap(), outs, next: 0, w, h })
        }
    }

    pub fn convert(&mut self, ctx: &ID3D11DeviceContext) -> Result<ID3D11Texture2D> {
        let (tex, rtv) = &self.outs[self.next];
        self.next = (self.next + 1) % self.outs.len();
        unsafe {
            ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
            let vp = D3D11_VIEWPORT { Width: self.w as f32, Height: self.h as f32, MaxDepth: 1.0, ..Default::default() };
            ctx.RSSetViewports(Some(&[vp]));
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.IASetInputLayout(None);
            ctx.VSSetShader(&self.vs, None);
            ctx.PSSetShader(&self.ps, None);
            ctx.PSSetShaderResources(0, Some(&[Some(self.srv.clone())]));
            ctx.PSSetSamplers(0, Some(&[Some(self.smp.clone())]));
            ctx.Draw(3, 0);
            ctx.PSSetShaderResources(0, Some(&[None]));
            ctx.OMSetRenderTargets(None, None);
        }
        Ok(tex.clone())
    }
}

pub struct ToneMap {
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    rtv: ID3D11RenderTargetView,
    smp: ID3D11SamplerState,
    cb: ID3D11Buffer,
    /// Uma vista por textura da captura: o pool gira por até 3, e criar a vista a cada quadro custa.
    cached: std::cell::RefCell<Vec<(*mut std::ffi::c_void, ID3D11ShaderResourceView)>>,
}

impl ToneMap {
    pub fn new(dev: &ID3D11Device, target: &ID3D11Texture2D, hdr10: bool, white_nits: f32) -> Result<Self> {
        unsafe {
            let vb = compile(VS, s!("vs_5_0"))?;
            let pb = compile(if hdr10 { PS_HDR10 } else { PS_SDR }, s!("ps_5_0"))?;
            let (mut vs, mut ps) = (None, None);
            dev.CreateVertexShader(&vb, None, Some(&mut vs))?;
            dev.CreatePixelShader(&pb, None, Some(&mut ps))?;
            let mut rtv = None;
            dev.CreateRenderTargetView(target, None, Some(&mut rtv))?;
            let sd = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_POINT,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            let mut smp = None;
            dev.CreateSamplerState(&sd, Some(&mut smp))?;
            let data = [80.0 / white_nits.max(80.0), 0.0, 0.0, 0.0f32];
            let bd = D3D11_BUFFER_DESC {
                ByteWidth: 16,
                Usage: D3D11_USAGE_IMMUTABLE,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            };
            let init = D3D11_SUBRESOURCE_DATA { pSysMem: data.as_ptr() as *const _, ..Default::default() };
            let mut cb = None;
            dev.CreateBuffer(&bd, Some(&init), Some(&mut cb))?;
            Ok(Self {
                vs: vs.unwrap(),
                ps: ps.unwrap(),
                rtv: rtv.unwrap(),
                smp: smp.unwrap(),
                cb: cb.unwrap(),
                cached: std::cell::RefCell::new(Vec::new()),
            })
        }
    }

    pub fn draw(&self, ctx: &ID3D11DeviceContext, dev: &ID3D11Device, src: &ID3D11Texture2D, w: u32, h: u32) -> Result<()> {
        self.draw_at(ctx, dev, src, w, h, 0, 0)
    }

    /// Como `draw`, com o ponto (`x`, `y`) do quadro `w` × `h` no canto do alvo: corta o que fica antes.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_at(&self, ctx: &ID3D11DeviceContext, dev: &ID3D11Device, src: &ID3D11Texture2D, w: u32, h: u32, x: u32, y: u32) -> Result<()> {
        unsafe {
            let mut cache = self.cached.borrow_mut();
            let key = src.as_raw();
            // A vista segura a textura: o endereço não é reaproveitado enquanto ela está aqui.
            let hit = cache.iter().find(|c| c.0 == key).map(|c| c.1.clone());
            let srv = match hit {
                Some(s) => s,
                None => {
                    let mut s = None;
                    dev.CreateShaderResourceView(src, None, Some(&mut s))?;
                    let s = s.unwrap();
                    if cache.len() >= 3 {
                        cache.remove(0);
                    }
                    cache.push((key, s.clone()));
                    s
                }
            };
            ctx.OMSetRenderTargets(Some(&[Some(self.rtv.clone())]), None);
            let vp = D3D11_VIEWPORT { TopLeftX: -(x as f32), TopLeftY: -(y as f32), Width: w as f32, Height: h as f32, MaxDepth: 1.0, ..Default::default() };
            ctx.RSSetViewports(Some(&[vp]));
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.IASetInputLayout(None);
            ctx.VSSetShader(&self.vs, None);
            ctx.PSSetShader(&self.ps, None);
            ctx.PSSetShaderResources(0, Some(&[Some(srv)]));
            ctx.PSSetSamplers(0, Some(&[Some(self.smp.clone())]));
            ctx.PSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));
            ctx.Draw(3, 0);
            ctx.PSSetShaderResources(0, Some(&[None]));
            ctx.OMSetRenderTargets(None, None);
            Ok(())
        }
    }
}

fn lanczos2_ps(horiz: bool, clamp_out: bool) -> String {
    let axis = if horiz { "pos.x" } else { "pos.y" };
    let sample = if horiz {
        "src.Load(int3(clamp(idx, 0, int(src_n) - 1), int(pos.y), 0))"
    } else {
        "src.Load(int3(int(pos.x), clamp(idx, 0, int(src_n) - 1), 0))"
    };
    let finish = if clamp_out { "saturate(acc / wsum)" } else { "acc / wsum" };
    format!(
        r#"
Texture2D src : register(t0);
cbuffer C : register(b0) {{ float4 dim; }};
float lanczos2(float x) {{
    float ax = abs(x);
    if (ax >= 2.0) return 0.0;
    if (ax < 1e-5) return 1.0;
    float px = 3.14159265 * x;
    return (2.0 * sin(px) * sin(px * 0.5)) / (px * px);
}}
float4 main(float4 pos : SV_Position) : SV_Target {{
    float src_n = dim.x;
    float out_n = dim.y;
    float ratio = src_n / out_n;
    float inv_r = min(1.0, out_n / src_n);
    float center = ({axis}) * ratio - 0.5;
    float support = 2.0 / inv_r;
    int start = int(ceil(center - support));
    int stop = int(floor(center + support));
    float3 acc = 0.0;
    float wsum = 0.0;
    [loop]
    for (int idx = start; idx <= stop; idx++) {{
        float w = lanczos2((float(idx) - center) * inv_r);
        acc += ({sample}).rgb * w;
        wsum += w;
    }}
    wsum = max(wsum, 1e-6);
    return float4({finish}, 1.0);
}}
"#
    )
}

unsafe fn make_pass(
    dev: &ID3D11Device,
    ps_src: &str,
    src_n: u32,
    out_n: u32,
) -> Result<(ID3D11PixelShader, ID3D11Buffer)> {
    let pb = compile(ps_src, s!("ps_5_0"))?;
    let mut ps = None;
    dev.CreatePixelShader(&pb, None, Some(&mut ps))?;
    let data = [src_n as f32, out_n as f32, 0.0, 0.0];
    let bd = D3D11_BUFFER_DESC {
        ByteWidth: 16,
        Usage: D3D11_USAGE_IMMUTABLE,
        BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
        ..Default::default()
    };
    let init = D3D11_SUBRESOURCE_DATA { pSysMem: data.as_ptr() as *const _, ..Default::default() };
    let mut cb = None;
    dev.CreateBuffer(&bd, Some(&init), Some(&mut cb))?;
    Ok((ps.unwrap(), cb.unwrap()))
}

struct ScaleStage {
    srv: ID3D11ShaderResourceView,
    rtv: ID3D11RenderTargetView,
    ps: ID3D11PixelShader,
    cb: ID3D11Buffer,
    w: u32,
    h: u32,
}

/// Redução de resolução separável em Lanczos2 (2 lóbulos, H → intermediário FP16 → V).
/// Preserva texto fino e bordas quando o host tem mais resolução que quem assiste, inclusive em HDR10.
pub struct Downscale {
    vs: ID3D11VertexShader,
    stages: Vec<ScaleStage>,
    out: ID3D11Texture2D,
}

impl Downscale {
    /// Cria uma textura própria de saída (`out_w` × `out_h`) em `fmt` com `BindFlags` para codificar.
    pub fn new(dev: &ID3D11Device, src: &ID3D11Texture2D, src_w: u32, src_h: u32, out_w: u32, out_h: u32, fmt: DXGI_FORMAT) -> Result<Self> {
        let out = unsafe { crate::capture::engine::bgra_texture(dev, out_w, out_h, fmt)? };
        Self::new_into(dev, src, &out, src_w, src_h, out_w, out_h)
    }

    /// Escreve o resultado direto em `out` (ex.: a textura compartilhada do PyroWave).
    pub fn new_into(
        dev: &ID3D11Device,
        src: &ID3D11Texture2D,
        out: &ID3D11Texture2D,
        src_w: u32,
        src_h: u32,
        out_w: u32,
        out_h: u32,
    ) -> Result<Self> {
        if src_w == 0 || src_h == 0 || out_w == 0 || out_h == 0 || (src_w == out_w && src_h == out_h) {
            return Err(Error::from(E_INVALIDARG));
        }
        unsafe {
            let vb = compile(VS, s!("vs_5_0"))?;
            let mut vs = None;
            dev.CreateVertexShader(&vb, None, Some(&mut vs))?;
            let vs = vs.unwrap();

            let mut src_srv = None;
            dev.CreateShaderResourceView(src, None, Some(&mut src_srv))?;
            let src_srv = src_srv.unwrap();
            let mut dst_rtv = None;
            dev.CreateRenderTargetView(out, None, Some(&mut dst_rtv))?;
            let dst_rtv = dst_rtv.unwrap();

            let mut stages = Vec::with_capacity(2);
            match (src_w != out_w, src_h != out_h) {
                (true, true) => {
                    // Intermediário em ponto flutuante: não corta os lóbulos negativos do passe horizontal.
                    let md = D3D11_TEXTURE2D_DESC {
                        Width: out_w,
                        Height: src_h,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Usage: D3D11_USAGE_DEFAULT,
                        BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
                        ..Default::default()
                    };
                    let mut mid = None;
                    dev.CreateTexture2D(&md, None, Some(&mut mid))?;
                    let mid = mid.unwrap();
                    let mut mid_rtv = None;
                    dev.CreateRenderTargetView(&mid, None, Some(&mut mid_rtv))?;
                    let mut mid_srv = None;
                    dev.CreateShaderResourceView(&mid, None, Some(&mut mid_srv))?;

                    let (ps_h, cb_h) = make_pass(dev, &lanczos2_ps(true, false), src_w, out_w)?;
                    let (ps_v, cb_v) = make_pass(dev, &lanczos2_ps(false, true), src_h, out_h)?;
                    stages.push(ScaleStage { srv: src_srv, rtv: mid_rtv.unwrap(), ps: ps_h, cb: cb_h, w: out_w, h: src_h });
                    stages.push(ScaleStage { srv: mid_srv.unwrap(), rtv: dst_rtv, ps: ps_v, cb: cb_v, w: out_w, h: out_h });
                }
                (true, false) => {
                    let (ps_h, cb_h) = make_pass(dev, &lanczos2_ps(true, true), src_w, out_w)?;
                    stages.push(ScaleStage { srv: src_srv, rtv: dst_rtv, ps: ps_h, cb: cb_h, w: out_w, h: out_h });
                }
                (false, true) => {
                    let (ps_v, cb_v) = make_pass(dev, &lanczos2_ps(false, true), src_h, out_h)?;
                    stages.push(ScaleStage { srv: src_srv, rtv: dst_rtv, ps: ps_v, cb: cb_v, w: out_w, h: out_h });
                }
                (false, false) => {}
            }
            Ok(Self { vs, stages, out: out.clone() })
        }
    }

    pub fn output(&self) -> &ID3D11Texture2D {
        &self.out
    }

    pub fn draw(&self, ctx: &ID3D11DeviceContext) {
        unsafe {
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.IASetInputLayout(None);
            ctx.VSSetShader(&self.vs, None);
            for s in &self.stages {
                let vp = D3D11_VIEWPORT { Width: s.w as f32, Height: s.h as f32, MaxDepth: 1.0, ..Default::default() };
                ctx.OMSetRenderTargets(Some(&[Some(s.rtv.clone())]), None);
                ctx.RSSetViewports(Some(&[vp]));
                ctx.PSSetShader(&s.ps, None);
                ctx.PSSetShaderResources(0, Some(&[Some(s.srv.clone())]));
                ctx.PSSetConstantBuffers(0, Some(&[Some(s.cb.clone())]));
                ctx.Draw(3, 0);
                ctx.PSSetShaderResources(0, Some(&[None]));
                ctx.OMSetRenderTargets(None, None);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lanczos2_cpu(x: f64) -> f64 {
        let ax = x.abs();
        if ax >= 2.0 {
            return 0.0;
        }
        if ax < 1e-5 {
            return 1.0;
        }
        let px = std::f64::consts::PI * x;
        (2.0 * px.sin() * (px * 0.5).sin()) / (px * px)
    }

    #[test]
    fn lanczos2_weights_conserve_dc() {
        for (src_n, out_n) in [(3840u32, 1920u32), (3840, 1280), (2560, 1920), (3440, 1920)] {
            let ratio = src_n as f64 / out_n as f64;
            let inv_r = (out_n as f64 / src_n as f64).min(1.0);
            let support = 2.0 / inv_r;
            for out_idx in [0, 1, out_n / 2, out_n - 1] {
                let center = (out_idx as f64 + 0.5) * ratio - 0.5;
                let start = (center - support).ceil() as i32;
                let stop = (center + support).floor() as i32;
                let sum: f64 = (start..=stop).map(|i| lanczos2_cpu((i as f64 - center) * inv_r)).sum();
                let expected = 1.0 / inv_r;
                assert!((sum - expected).abs() < 0.05 * expected, "weight integral drifted for {src_n}->{out_n} at {out_idx}: {sum} vs {expected}");
            }
        }
    }

    #[test]
    fn lanczos2_gpu_beats_bilinear_on_text_and_hairlines() {
        let Ok(d) = crate::capture::d3d() else { return };
        unsafe {
            let (sw, sh, dw, dh) = (1920u32, 1080u32, 960u32, 540u32);
            let mut src_px = vec![0u8; (sw * sh * 4) as usize];
            for y in 0..sh {
                for x in 0..sw {
                    let i = ((y * sw + x) * 4) as usize;
                    let on = x % 4 == 0 || y % 4 == 0 || (x < sw / 2 && ((x / 2) ^ (y / 2)) & 1 == 1);
                    let v = if on { 235 } else { 25 };
                    src_px[i] = v;
                    src_px[i + 1] = v;
                    src_px[i + 2] = v;
                    src_px[i + 3] = 255;
                }
            }
            let desc = D3D11_TEXTURE2D_DESC {
                Width: sw,
                Height: sh,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                ..Default::default()
            };
            let init = D3D11_SUBRESOURCE_DATA { pSysMem: src_px.as_ptr() as *const _, SysMemPitch: sw * 4, SysMemSlicePitch: 0 };
            let mut src_tex = None;
            d.dev.CreateTexture2D(&desc, Some(&init), Some(&mut src_tex)).unwrap();
            let src_tex = src_tex.unwrap();

            let ds = Downscale::new(&d.dev, &src_tex, sw, sh, dw, dh, DXGI_FORMAT_B8G8R8A8_UNORM).unwrap();
            ds.draw(&d.ctx);

            // Bilinear baseline via ToAyuv-like linear sampler shader
            let bil_out = crate::capture::engine::bgra_texture(&d.dev, dw, dh, DXGI_FORMAT_B8G8R8A8_UNORM).unwrap();
            let vb = compile(VS, s!("vs_5_0")).unwrap();
            let pb = compile("Texture2D s:register(t0); SamplerState smp:register(s0); float4 main(float4 p:SV_Position,float2 t:T):SV_Target{return s.SampleLevel(smp,t,0);}", s!("ps_5_0")).unwrap();
            let (mut vs, mut ps, mut smp, mut srv, mut rtv) = (None, None, None, None, None);
            d.dev.CreateVertexShader(&vb, None, Some(&mut vs)).unwrap();
            d.dev.CreatePixelShader(&pb, None, Some(&mut ps)).unwrap();
            d.dev.CreateSamplerState(&D3D11_SAMPLER_DESC { Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR, AddressU: D3D11_TEXTURE_ADDRESS_CLAMP, AddressV: D3D11_TEXTURE_ADDRESS_CLAMP, AddressW: D3D11_TEXTURE_ADDRESS_CLAMP, MaxLOD: f32::MAX, ..Default::default() }, Some(&mut smp)).unwrap();
            d.dev.CreateShaderResourceView(&src_tex, None, Some(&mut srv)).unwrap();
            d.dev.CreateRenderTargetView(&bil_out, None, Some(&mut rtv)).unwrap();
            d.ctx.OMSetRenderTargets(Some(&[Some(rtv.unwrap())]), None);
            d.ctx.RSSetViewports(Some(&[D3D11_VIEWPORT { Width: dw as f32, Height: dh as f32, MaxDepth: 1.0, ..Default::default() }]));
            d.ctx.VSSetShader(&vs.unwrap(), None);
            d.ctx.PSSetShader(&ps.unwrap(), None);
            d.ctx.PSSetShaderResources(0, Some(&[Some(srv.unwrap())]));
            d.ctx.PSSetSamplers(0, Some(&[Some(smp.unwrap())]));
            d.ctx.Draw(3, 0);
            d.ctx.PSSetShaderResources(0, Some(&[None]));
            d.ctx.OMSetRenderTargets(None, None);

            let read = |t: &ID3D11Texture2D, rw: u32, rh: u32, fmt: DXGI_FORMAT| -> Vec<u8> {
                let sd = D3D11_TEXTURE2D_DESC { Width: rw, Height: rh, MipLevels: 1, ArraySize: 1, Format: fmt, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_STAGING, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, ..Default::default() };
                let mut st = None;
                d.dev.CreateTexture2D(&sd, None, Some(&mut st)).unwrap();
                let st = st.unwrap();
                d.ctx.CopyResource(&st, t);
                let mut map = D3D11_MAPPED_SUBRESOURCE::default();
                d.ctx.Map(&st, 0, D3D11_MAP_READ, 0, Some(&mut map)).unwrap();
                let mut out = vec![0u8; (rw * rh * 4) as usize];
                for y in 0..rh {
                    let row = (map.pData as *const u8).add((y * map.RowPitch) as usize);
                    std::ptr::copy_nonoverlapping(row, out.as_mut_ptr().add((y * rw * 4) as usize), (rw * 4) as usize);
                }
                d.ctx.Unmap(&st, 0);
                out
            };
            let got_l2 = read(ds.output(), dw, dh, DXGI_FORMAT_B8G8R8A8_UNORM);
            let got_bil = read(&bil_out, dw, dh, DXGI_FORMAT_B8G8R8A8_UNORM);

            // Reference CPU Lanczos2
            let mut mid_ref = vec![0.0f64; (dw * sh) as usize];
            for y in 0..sh {
                for x in 0..dw {
                    let c = (x as f64 + 0.5) * 2.0 - 0.5;
                    let (mut acc, mut ws) = (0.0, 0.0);
                    for ix in (c - 4.0).ceil() as i32..=(c + 4.0).floor() as i32 {
                        let w = lanczos2_cpu((ix as f64 - c) * 0.5);
                        acc += src_px[((y * sw + ix.clamp(0, sw as i32 - 1) as u32) * 4) as usize] as f64 * w;
                        ws += w;
                    }
                    mid_ref[(y * dw + x) as usize] = acc / ws;
                }
            }
            let psnr = |img: &[u8]| -> f64 {
                let mut sse = 0.0;
                for y in 0..dh {
                    let c = (y as f64 + 0.5) * 2.0 - 0.5;
                    for x in 0..dw {
                        let (mut acc, mut ws) = (0.0, 0.0);
                        for iy in (c - 4.0).ceil() as i32..=(c + 4.0).floor() as i32 {
                            let w = lanczos2_cpu((iy as f64 - c) * 0.5);
                            acc += mid_ref[(iy.clamp(0, sh as i32 - 1) as u32 * dw + x) as usize] * w;
                            ws += w;
                        }
                        let ref_v = (acc / ws).round().clamp(0.0, 255.0);
                        let d = img[((y * dw + x) * 4) as usize] as f64 - ref_v;
                        sse += d * d;
                    }
                }
                let mse = sse / (dw * dh) as f64;
                if mse > 0.0 { 10.0 * (255.0 * 255.0 / mse).log10() } else { 99.0 }
            };
            let p_l2 = psnr(&got_l2);
            let p_bil = psnr(&got_bil);
            assert!(p_l2 > 45.0, "GPU Lanczos2 diverged from CPU ref: {p_l2:.2} dB");
            assert!(p_l2 - p_bil > 12.0, "expected >12 dB gain over bilinear: L2={p_l2:.2} vs Bil={p_bil:.2}");

            // Guard invalid args (zero dims and no-op 1:1).
            assert!(Downscale::new_into(&d.dev, &src_tex, &bil_out, 0, sh, dw, dh).is_err());
            assert!(Downscale::new_into(&d.dev, &src_tex, &bil_out, sw, sh, sw, sh).is_err());

            // Single-axis branches: horizontal-only and vertical-only.
            let ds_h = Downscale::new(&d.dev, &src_tex, sw, sh, dw, sh, DXGI_FORMAT_B8G8R8A8_UNORM).unwrap();
            ds_h.draw(&d.ctx);
            let got_h = read(ds_h.output(), dw, sh, DXGI_FORMAT_B8G8R8A8_UNORM);
            let mse_h: f64 = mid_ref.iter().enumerate().map(|(i, &r)| {
                let d = got_h[i * 4] as f64 - r.round().clamp(0.0, 255.0);
                d * d
            }).sum::<f64>() / (dw * sh) as f64;
            assert!(mse_h < 2.0, "horizontal-only Lanczos2 mse too high: {mse_h:.3}");

            let ds_v = Downscale::new(&d.dev, &src_tex, sw, sh, sw, dh, DXGI_FORMAT_B8G8R8A8_UNORM).unwrap();
            ds_v.draw(&d.ctx);
            let got_v = read(ds_v.output(), sw, dh, DXGI_FORMAT_B8G8R8A8_UNORM);
            let (mut min_v, mut max_v) = (255u8, 0u8);
            for ch in got_v.chunks_exact(4) {
                min_v = min_v.min(ch[0]);
                max_v = max_v.max(ch[0]);
            }
            assert!(min_v < 120 && max_v > 180, "vertical-only range unexpected: {min_v}..{max_v}");

            // Also verify 10-bit PQ HDR10 texture format (DXGI_FORMAT_R10G10B10A2_UNORM) output pixels.
            let mut ten_px = vec![0u32; (sw * sh) as usize];
            for (dst, ch) in ten_px.iter_mut().zip(src_px.chunks_exact(4)) {
                let (b, g, r) = ((ch[0] as u32) << 2, (ch[1] as u32) << 2, (ch[2] as u32) << 2);
                *dst = r | (g << 10) | (b << 20) | (3 << 30);
            }
            let mut ten_desc = desc;
            ten_desc.Format = DXGI_FORMAT_R10G10B10A2_UNORM;
            let ten_init = D3D11_SUBRESOURCE_DATA { pSysMem: ten_px.as_ptr() as *const _, SysMemPitch: sw * 4, SysMemSlicePitch: 0 };
            let mut ten_tex = None;
            d.dev.CreateTexture2D(&ten_desc, Some(&ten_init), Some(&mut ten_tex)).unwrap();
            let ds10 = Downscale::new(&d.dev, &ten_tex.unwrap(), sw, sh, dw, dh, DXGI_FORMAT_R10G10B10A2_UNORM).unwrap();
            ds10.draw(&d.ctx);
            let got10 = read(ds10.output(), dw, dh, DXGI_FORMAT_R10G10B10A2_UNORM);
            let (mut min10, mut max10) = (1023u32, 0u32);
            for ch in got10.chunks_exact(4) {
                let v = u32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]]);
                let r = v & 0x3FF;
                let g = (v >> 10) & 0x3FF;
                assert_eq!(r, g, "10-bit grayscale channels diverged: {r} vs {g}");
                min10 = min10.min(r);
                max10 = max10.max(r);
            }
            assert!(min10 < 200 && max10 > 800, "10-bit output range unexpected: {min10}..{max10}");
        }
    }
}

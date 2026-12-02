//! Codificador NVENC direto, para transmitir (fase de testes, `--features stream`).
//!
//! O Media Foundation recusa "baixa latência" e "sem quadros B" no codificador da NVIDIA e solta um
//! quadro-chave enorme a cada 2 segundos. Aqui o NVENC é chamado direto, pela DLL que vem com o
//! driver (`nvEncodeAPI64.dll`, ligações da `mini-nvcodec`, MIT ou Apache-2.0):
//! - preset P1 com ajuste de latência ultrabaixa, taxa constante e buffer de um quadro;
//! - sem quadro B e sem quadro-chave periódico: a imagem se renova aos poucos (intra refresh);
//! - quando quem assiste perde um quadro, o codificador para de usá-lo como referência
//!   (invalidação), em vez de mandar um quadro-chave inteiro.
//!
//! A textura NV12 do conversor entra direto, sem cópia, e cada pacote sai na hora (modo síncrono).

use std::cell::Cell;
use std::ffi::c_void;

use mini_nvcodec::guids::*;
use mini_nvcodec::nvenc_sys::*;
use mini_nvcodec::{require_nvenc, NvencApi, NvencApiVersion, API_VERSION_LADDER};
use windows::core::{Error, Interface, Result};
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Graphics::Direct3D11::*;

use super::live_enc::VideoFmt;
use super::mux::{Codec, Pkt};

/// Liga a descrição de cor no fluxo (H.264 e HEVC).
fn vui(v: &mut NV_ENC_CONFIG_H264_VUI_PARAMETERS, prim: i32, transfer: i32, matrix: i32) {
    v.videoSignalTypePresentFlag = 1;
    v.videoFormat = NV_ENC_VUI_VIDEO_FORMAT(5);
    v.videoFullRangeFlag = 0;
    v.colourDescriptionPresentFlag = 1;
    v.colourPrimaries = NV_ENC_VUI_COLOR_PRIMARIES(prim);
    v.transferCharacteristics = NV_ENC_VUI_TRANSFER_CHARACTERISTIC(transfer);
    v.colourMatrix = NV_ENC_VUI_MATRIX_COEFFS(matrix);
}

pub struct Nvenc {
    api: &'static NvencApi,
    ver: NvencApiVersion,
    enc: *mut c_void,
    out: NV_ENC_OUTPUT_PTR,
    /// Texturas já registradas: endereço da textura e o registro no NVENC.
    regs: Vec<(usize, NV_ENC_REGISTERED_PTR, ID3D11Texture2D)>,
    w: u32,
    h: u32,
    fmt: VideoFmt,
    idx: u32,
    force: Cell<bool>,
    ready: Vec<Pkt>,
    /// Nome do codificador e recursos ativos, para o registro da transmissão.
    pub name: String,
    /// Renova a imagem aos poucos, sem quadro-chave periódico.
    pub intra_refresh: bool,
    /// Sabe deixar de usar um quadro perdido como referência.
    pub can_invalidate: bool,
    /// Parâmetros do início, guardados para trocar a taxa sem reabrir (`set_bitrate`).
    ip: NV_ENC_INITIALIZE_PARAMS,
    cfg: Box<NV_ENC_CONFIG>,
    fps: u32,
}

fn fail(what: &str, st: NVENCSTATUS) -> Error {
    Error::new(E_FAIL, format!("NVENC: {what} falhou ({})", st.0))
}

fn ok(what: &str, st: NVENCSTATUS) -> Result<()> {
    if st == NVENCSTATUS::SUCCESS {
        Ok(())
    } else {
        Err(fail(what, st))
    }
}

impl Nvenc {
    pub unsafe fn new(dev: &ID3D11Device, codec: Codec, w: u32, h: u32, fps: u32, bitrate: u32, fmt: VideoFmt) -> Result<Self> {
        let api = require_nvenc().map_err(|e| Error::new(E_FAIL, format!("sem NVENC: {e}")))?;
        // Abre a sessão na versão mais nova da API que o driver aceita.
        let mut enc: *mut c_void = std::ptr::null_mut();
        let mut ver = None;
        for rung in API_VERSION_LADDER.iter().copied().filter(|r| *r <= api.created_with) {
            let mut p: NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS = std::mem::zeroed();
            p.version = rung.open_encode_session_ex_params_ver();
            p.deviceType = NV_ENC_DEVICE_TYPE::DIRECTX;
            p.device = dev.as_raw();
            p.apiVersion = rung.nvencapi_version();
            let st = (api.nvEncOpenEncodeSessionEx)(&mut p, &mut enc);
            if st == NVENCSTATUS::ERR_INVALID_VERSION {
                continue;
            }
            ok("abrir a sessão", st)?;
            ver = Some(rung);
            break;
        }
        let Some(ver) = ver else {
            return Err(Error::new(E_FAIL, "NVENC: o driver não aceita nenhuma versão conhecida da API"));
        };
        let mut me = Nvenc {
            api,
            ver,
            enc,
            out: std::ptr::null_mut(),
            regs: Vec::new(),
            w,
            h,
            fmt,
            idx: 0,
            force: Cell::new(false),
            ready: Vec::new(),
            name: String::new(),
            intra_refresh: false,
            can_invalidate: false,
            ip: std::mem::zeroed(),
            cfg: Box::new(std::mem::zeroed()),
            fps,
        };
        // Daqui em diante, um erro fecha a sessão pelo Drop.
        me.init(codec, fps, bitrate)?;
        let (maj, min) = ver.major_minor();
        me.name = format!(
            "NVENC direto (API {maj}.{min}{}{}{})",
            if fmt.hdr10 { ", HDR10" } else if fmt.yuv444 { ", 4:4:4" } else if fmt.deep { ", 10 bits" } else { "" },
            if me.intra_refresh { ", renovação gradual" } else { "" },
            if me.can_invalidate { ", invalida referência perdida" } else { "" }
        );
        Ok(me)
    }

    unsafe fn cap(&self, guid: GUID, c: NV_ENC_CAPS) -> i32 {
        let mut p: NV_ENC_CAPS_PARAM = std::mem::zeroed();
        p.version = self.ver.caps_param_ver();
        p.capsToQuery = c;
        let mut v = 0;
        if (self.api.nvEncGetEncodeCaps)(self.enc, guid, &mut p, &mut v) == NVENCSTATUS::SUCCESS {
            v
        } else {
            0
        }
    }

    unsafe fn init(&mut self, codec: Codec, fps: u32, bitrate: u32) -> Result<()> {
        let guid = match codec {
            Codec::H264 => NV_ENC_CODEC_H264_GUID,
            Codec::Hevc => NV_ENC_CODEC_HEVC_GUID,
            Codec::Av1 => NV_ENC_CODEC_AV1_GUID,
        };
        if self.fmt.yuv444 && (codec == Codec::Av1 || self.cap(guid, NV_ENC_CAPS::SUPPORT_YUV444_ENCODE) == 0) {
            return Err(Error::new(E_FAIL, "NVENC: esta placa não codifica 4:4:4 neste codec"));
        }
        if (self.fmt.hdr10 || self.fmt.deep) && self.cap(guid, NV_ENC_CAPS::SUPPORT_10BIT_ENCODE) == 0 {
            return Err(Error::new(E_FAIL, "NVENC: esta placa não codifica 10 bits neste codec"));
        }
        self.intra_refresh = self.cap(guid, NV_ENC_CAPS::SUPPORT_INTRA_REFRESH) != 0;
        self.can_invalidate = self.cap(guid, NV_ENC_CAPS::SUPPORT_REF_PIC_INVALIDATION) != 0;

        let tuning = NV_ENC_TUNING_INFO::ULTRA_LOW_LATENCY;
        let mut pc: NV_ENC_PRESET_CONFIG = std::mem::zeroed();
        pc.version = self.ver.preset_config_ver();
        pc.presetCfg.version = self.ver.config_ver();
        ok("ler o preset", (self.api.nvEncGetEncodePresetConfigEx)(self.enc, guid, NV_ENC_PRESET_P1_GUID, tuning, &mut pc))?;

        let mut ip: NV_ENC_INITIALIZE_PARAMS = std::mem::zeroed();
        ip.version = self.ver.initialize_params_ver();
        ip.encodeGUID = guid;
        ip.presetGUID = NV_ENC_PRESET_P1_GUID;
        ip.encodeWidth = self.w;
        ip.encodeHeight = self.h;
        ip.darWidth = self.w;
        ip.darHeight = self.h;
        ip.frameRateNum = fps;
        ip.frameRateDen = 1;
        ip.enableEncodeAsync = 0;
        ip.enablePTD = 1;
        ip.tuningInfo = tuning;
        // Alguma placa recusa a renovação gradual com estes ajustes: aí tenta sem ela.
        for ir in [self.intra_refresh, false] {
            let mut cfg = Box::new(self.config(&pc.presetCfg, codec, fps, bitrate, ir));
            ip.encodeConfig = &mut *cfg;
            let st = (self.api.nvEncInitializeEncoder)(self.enc, &mut ip);
            if st == NVENCSTATUS::SUCCESS {
                self.intra_refresh = ir;
                // O Box não muda de endereço ao entrar na struct: o ponteiro em `ip` segue válido.
                self.cfg = cfg;
                self.ip = ip;
                break;
            }
            if !ir {
                return Err(fail("iniciar o codificador", st));
            }
        }

        let mut bb: NV_ENC_CREATE_BITSTREAM_BUFFER = std::mem::zeroed();
        bb.version = self.ver.create_bitstream_buffer_ver();
        ok("criar a saída", (self.api.nvEncCreateBitstreamBuffer)(self.enc, &mut bb))?;
        self.out = bb.bitstreamBuffer;
        Ok(())
    }

    /// Ajustes de transmissão em cima do preset.
    unsafe fn config(&self, preset: &NV_ENC_CONFIG, codec: Codec, fps: u32, bitrate: u32, ir: bool) -> NV_ENC_CONFIG {
        let mut cfg = *preset;
        cfg.version = self.ver.config_ver();
        cfg.gopLength = NVENC_INFINITE_GOPLENGTH;
        cfg.frameIntervalP = 1;
        let rc = &mut cfg.rcParams;
        rc.rateControlMode = NV_ENC_PARAMS_RC_MODE::CBR;
        rc.averageBitRate = bitrate;
        rc.maxBitRate = bitrate;
        // Um quadro de buffer: nenhum quadro fica muito maior que a média.
        rc.vbvBufferSize = bitrate / fps.max(1);
        rc.vbvInitialDelay = rc.vbvBufferSize;
        rc.set_enableLookahead(0);
        rc.lookaheadDepth = 0;
        // A 2ª passagem em 1/4 da resolução estabiliza o CBR com buffer de 1 quadro ao sair de tela parada (sem ela, estoura rajadas >5x).
        rc.multiPass = NV_ENC_MULTI_PASS::TWO_PASS_QUARTER_RESOLUTION;
        rc.set_zeroReorderDelay(1);
        // AQ espacial, desligado como no Sunshine: `PRISMA_AQ=1..15` liga com essa força, para a bancada
        // medir texto parado em 10 e 40 Mbit. Pode deixar o texto mais nítido e escurecer sombras.
        if let Some(s) = std::env::var("PRISMA_AQ").ok().and_then(|v| v.parse::<u32>().ok()).filter(|s| (1..=15).contains(s)) {
            rc.set_enableAQ(1);
            rc.set_aqStrength(s);
        }

        // Uma volta de renovação a cada 2 segundos, espalhada por um quarto de segundo.
        let period = fps * 2;
        let cnt = (fps / 4).max(4);
        let (ten, full) = (self.fmt.hdr10 || self.fmt.deep, self.fmt.yuv444);
        // Bit de profundidade em campo próprio desde a API 12.2; antes, num pedaço do campo de bits.
        let new_depth = self.ver >= NvencApiVersion::V12_2;
        // Cor: BT.2020 com PQ no HDR10, BT.709 no resto (quem assiste converte de volta com a mesma).
        let (prim, transfer, matrix) = if self.fmt.hdr10 { (9, 16, 9) } else { (1, 1, 1) };
        if full {
            cfg.profileGUID = if codec == Codec::H264 { NV_ENC_H264_PROFILE_HIGH_444_GUID } else { NV_ENC_HEVC_PROFILE_FREXT_GUID };
        } else if ten && codec == Codec::Hevc {
            cfg.profileGUID = NV_ENC_HEVC_PROFILE_MAIN10_GUID;
        }
        match codec {
            Codec::H264 => {
                let c = &mut cfg.encodeCodecConfig.h264Config;
                c.idrPeriod = NVENC_INFINITE_GOPLENGTH;
                c.set_repeatSPSPPS(1);
                if ir {
                    c.set_enableIntraRefresh(1);
                    c.intraRefreshPeriod = period;
                    c.intraRefreshCnt = cnt;
                }
                if full {
                    c.chromaFormatIDC = 3;
                }
                vui(&mut c.h264VUIParameters, prim, transfer, matrix);
            }
            Codec::Hevc => {
                let c = &mut cfg.encodeCodecConfig.hevcConfig;
                c.idrPeriod = NVENC_INFINITE_GOPLENGTH;
                c.set_repeatSPSPPS(1);
                if ir {
                    c.set_enableIntraRefresh(1);
                    c.intraRefreshPeriod = period;
                    c.intraRefreshCnt = cnt;
                }
                if full {
                    c.set_chromaFormatIDC(3);
                }
                if ten {
                    if new_depth {
                        c.inputBitDepth = NV_ENC_BIT_DEPTH::DEPTH_10;
                        c.outputBitDepth = NV_ENC_BIT_DEPTH::DEPTH_10;
                    } else {
                        c.set_pixelBitDepthMinus8(2);
                    }
                }
                vui(&mut c.hevcVUIParameters, prim, transfer, matrix);
            }
            Codec::Av1 => {
                let c = &mut cfg.encodeCodecConfig.av1Config;
                c.idrPeriod = NVENC_INFINITE_GOPLENGTH;
                c.set_repeatSeqHdr(1);
                if ir {
                    c.set_enableIntraRefresh(1);
                    c.intraRefreshPeriod = period;
                    c.intraRefreshCnt = cnt;
                }
                if ten {
                    if new_depth {
                        c.inputBitDepth = NV_ENC_BIT_DEPTH::DEPTH_10;
                        c.outputBitDepth = NV_ENC_BIT_DEPTH::DEPTH_10;
                    } else {
                        c.set_inputPixelBitDepthMinus8_12x(2);
                        c.set_pixelBitDepthMinus8_12x(2);
                    }
                }
                c.colorPrimaries = NV_ENC_VUI_COLOR_PRIMARIES(prim);
                c.transferCharacteristics = NV_ENC_VUI_TRANSFER_CHARACTERISTIC(transfer);
                c.matrixCoefficients = NV_ENC_VUI_MATRIX_COEFFS(matrix);
                c.colorRange = 0;
            }
        }
        cfg
    }

    /// Formato da textura que entra: NV12, P010 (HDR10 ou 10 bits SDR) ou AYUV (4:4:4).
    fn buffer_format(&self) -> NV_ENC_BUFFER_FORMAT {
        if self.fmt.yuv444 {
            NV_ENC_BUFFER_FORMAT::AYUV
        } else if self.fmt.hdr10 || self.fmt.deep {
            NV_ENC_BUFFER_FORMAT::YUV420_10BIT
        } else {
            NV_ENC_BUFFER_FORMAT::NV12
        }
    }

    unsafe fn registered(&mut self, tex: &ID3D11Texture2D) -> Result<NV_ENC_REGISTERED_PTR> {
        let key = tex.as_raw() as usize;
        if let Some(r) = self.regs.iter().find(|r| r.0 == key) {
            return Ok(r.1);
        }
        let mut r: NV_ENC_REGISTER_RESOURCE = std::mem::zeroed();
        r.version = self.ver.register_resource_ver();
        r.resourceType = NV_ENC_INPUT_RESOURCE_TYPE::DIRECTX;
        r.width = self.w;
        r.height = self.h;
        r.resourceToRegister = tex.as_raw();
        r.bufferFormat = self.buffer_format();
        r.bufferUsage = NV_ENC_BUFFER_USAGE::INPUT_IMAGE;
        ok("registrar a textura", (self.api.nvEncRegisterResource)(self.enc, &mut r))?;
        // Guarda a textura junto, para ela não sumir enquanto está registrada.
        self.regs.push((key, r.registeredResource, tex.clone()));
        Ok(r.registeredResource)
    }

    /// Codifica um quadro (NV12, P010 ou AYUV) do tamanho combinado. O pacote sai em `pump`.
    pub unsafe fn feed(&mut self, tex: &ID3D11Texture2D, pts: i64) -> Result<()> {
        let reg = self.registered(tex)?;
        let mut m: NV_ENC_MAP_INPUT_RESOURCE = std::mem::zeroed();
        m.version = self.ver.map_input_resource_ver();
        m.registeredResource = reg;
        ok("mapear a textura", (self.api.nvEncMapInputResource)(self.enc, &mut m))?;
        let r = self.encode(m.mappedResource, m.mappedBufferFmt, pts);
        let _ = (self.api.nvEncUnmapInputResource)(self.enc, m.mappedResource);
        r
    }

    unsafe fn encode(&mut self, input: NV_ENC_INPUT_PTR, fmt: NV_ENC_BUFFER_FORMAT, pts: i64) -> Result<()> {
        let mut p: NV_ENC_PIC_PARAMS = std::mem::zeroed();
        p.version = self.ver.pic_params_ver();
        p.inputWidth = self.w;
        p.inputHeight = self.h;
        p.inputPitch = self.w;
        if self.force.replace(false) {
            p.encodePicFlags = NV_ENC_PIC_FLAG_FORCEIDR | NV_ENC_PIC_FLAG_OUTPUT_SPSPPS;
        }
        p.frameIdx = self.idx;
        self.idx = self.idx.wrapping_add(1);
        p.inputTimeStamp = pts as u64;
        p.inputBuffer = input;
        p.outputBitstream = self.out;
        p.bufferFmt = fmt;
        p.pictureStruct = NV_ENC_PIC_STRUCT::FRAME;
        let st = (self.api.nvEncEncodePicture)(self.enc, &mut p);
        if st == NVENCSTATUS::ERR_NEED_MORE_INPUT {
            return Ok(());
        }
        ok("codificar", st)?;

        let mut l: NV_ENC_LOCK_BITSTREAM = std::mem::zeroed();
        l.version = self.ver.lock_bitstream_ver();
        l.outputBitstream = self.out;
        ok("ler o pacote", (self.api.nvEncLockBitstream)(self.enc, &mut l))?;
        let data = if l.bitstreamBufferPtr.is_null() || l.bitstreamSizeInBytes == 0 {
            Vec::new()
        } else {
            std::slice::from_raw_parts(l.bitstreamBufferPtr as *const u8, l.bitstreamSizeInBytes as usize).to_vec()
        };
        let key = l.pictureType == NV_ENC_PIC_TYPE::IDR || l.pictureType == NV_ENC_PIC_TYPE::I;
        let pts = l.outputTimeStamp as i64;
        let _ = (self.api.nvEncUnlockBitstream)(self.enc, self.out);
        self.ready.push(Pkt { data, pts, key });
        Ok(())
    }

    pub fn pump(&mut self, out: &mut Vec<Pkt>) {
        out.append(&mut self.ready);
    }

    /// O próximo quadro sai como quadro-chave.
    pub fn force_key(&self) {
        self.force.set(true);
    }

    /// Troca a taxa sem quadro-chave nem reabrir a sessão. Falso se o NVENC recusou.
    pub unsafe fn set_bitrate(&mut self, bitrate: u32) -> bool {
        let prev = self.cfg.rcParams;
        let rc = &mut self.cfg.rcParams;
        rc.averageBitRate = bitrate;
        rc.maxBitRate = bitrate;
        rc.vbvBufferSize = bitrate / self.fps.max(1);
        rc.vbvInitialDelay = rc.vbvBufferSize;
        self.ip.encodeConfig = &mut *self.cfg;
        let mut p: NV_ENC_RECONFIGURE_PARAMS = std::mem::zeroed();
        p.version = self.ver.reconfigure_params_ver();
        p.reInitEncodeParams = self.ip;
        // resetEncoder e forceIDR ficam em 0: só a taxa muda, a imagem segue sem quadro-chave.
        p.bit_fields = 0;
        let ok = (self.api.nvEncReconfigureEncoder)(self.enc, &mut p) == NVENCSTATUS::SUCCESS;
        if !ok {
            self.cfg.rcParams = prev;
        }
        ok
    }

    /// Deixa de usar como referência o quadro com esta hora. Falso se o NVENC não aceitou.
    ///
    /// Bancada com perda (`reports/fase4-nvenc-perda.txt`): o H.264 "decodificou 706/706" porque o
    /// MFT dele mostra, remendados, os quadros que dependiam do perdido, e a invalidação virou 14
    /// quadros I (14,9 Mbit/s); o HEVC (664/706, 0 quadros-chave, 5,3 Mbit/s) descarta esses ~3
    /// quadros por perda no decodificador e recupera por uma referência mais velha. Invalidação,
    /// renovação gradual e croma são iguais nos dois aqui. Hipótese a medir: o H.264 do P1 guarda
    /// uma só referência (`maxNumRefFrames`), então invalidar não deixa nenhuma e sai quadro I.
    pub unsafe fn invalidate(&self, pts: i64) -> bool {
        self.can_invalidate && (self.api.nvEncInvalidateRefFrames)(self.enc, pts as u64) == NVENCSTATUS::SUCCESS
    }
}

impl Drop for Nvenc {
    fn drop(&mut self) {
        unsafe {
            for (_, r, _) in self.regs.drain(..) {
                let _ = (self.api.nvEncUnregisterResource)(self.enc, r);
            }
            if !self.out.is_null() {
                let _ = (self.api.nvEncDestroyBitstreamBuffer)(self.enc, self.out);
            }
            if !self.enc.is_null() {
                let _ = (self.api.nvEncDestroyEncoder)(self.enc);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_session_keeps_two_pass_quarter_res_cbr() {
        let Ok(d) = crate::capture::d3d() else { return };
        if require_nvenc().is_err() {
            return;
        }
        unsafe {
            let Some(mut enc) = [Codec::Av1, Codec::Hevc, Codec::H264]
                .into_iter()
                .find_map(|c| Nvenc::new(&d.dev, c, 1920, 1080, 60, 12_000_000, VideoFmt::default()).ok())
            else {
                return;
            };
            assert_eq!(enc.cfg.rcParams.multiPass, NV_ENC_MULTI_PASS::TWO_PASS_QUARTER_RESOLUTION);
            assert_eq!(enc.cfg.rcParams.rateControlMode, NV_ENC_PARAMS_RC_MODE::CBR);
            assert!(enc.set_bitrate(6_000_000));
            assert_eq!(enc.cfg.rcParams.multiPass, NV_ENC_MULTI_PASS::TWO_PASS_QUARTER_RESOLUTION);
        }
    }

    #[test]
    fn static_to_motion_cbr_stays_bounded() {
        use crate::capture::engine::{bgra_texture, ConvOut, Prep};
        use windows::core::s;
        use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
        use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

        let Ok(d) = crate::capture::d3d() else { return };
        if require_nvenc().is_err() {
            return;
        }
        let cases = [
            // No shader de ruído 100% em tela cheia, `TWO_PASS_QUARTER_RESOLUTION` mede 1,92x em AV1 (vs ~6,8x em `DISABLED`).
            (Codec::Av1, VideoFmt::default(), ConvOut::Nv12, 29_000_000u32, 22usize, 10usize),
            (Codec::Hevc, VideoFmt::default(), ConvOut::Nv12, 29_000_000u32, 20, 10),
            (Codec::H264, VideoFmt::default(), ConvOut::Nv12, 29_000_000u32, 20, 10),
            (Codec::Hevc, VideoFmt { yuv444: true, ..Default::default() }, ConvOut::Ayuv, 56_500_000u32, 15, 10),
        ];
        unsafe {
            let ps_src = r#"
cbuffer C : register(b0) { float4 p; };
float4 main(float4 pos : SV_Position) : SV_Target {
    int ph = int(p.x);
    int st = int(p.y);
    int px = int(pos.x) + (st == 0 ? ph * 17 : 0);
    int py = int(pos.y) + (st == 0 ? ph * 7 : 0);
    float bar = ((px / 32 + py / 32) & 1) ? 0.85 : 0.15;
    uint hsh = uint(px * 73856093) ^ uint(py * 19349663) ^ uint((st == 0 ? ph : 0) * 83492791);
    float grain = float(((hsh ^ (hsh >> 13)) * 1274126177u >> 24) & 255u) / 255.0;
    return float4(saturate(bar * 0.7 + grain * 0.3), saturate((1.0 - bar) * 0.6 + grain * 0.4), saturate(frac(float(px + py) / 257.0)), 1.0);
}
"#;
            let vb = crate::capture::hdr::compile(crate::capture::hdr::VS, s!("vs_5_0")).unwrap();
            let pb = crate::capture::hdr::compile(ps_src, s!("ps_5_0")).unwrap();
            let (mut vs, mut ps, mut cb) = (None, None, None);
            d.dev.CreateVertexShader(&vb, None, Some(&mut vs)).unwrap();
            d.dev.CreatePixelShader(&pb, None, Some(&mut ps)).unwrap();
            let bd = D3D11_BUFFER_DESC { ByteWidth: 16, Usage: D3D11_USAGE_DYNAMIC, BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32, CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32, ..Default::default() };
            d.dev.CreateBuffer(&bd, None, Some(&mut cb)).unwrap();
            let (vs, ps, cb) = (vs.unwrap(), ps.unwrap(), cb.unwrap());
            let mid = bgra_texture(&d.dev, 1920, 1080, DXGI_FORMAT_B8G8R8A8_UNORM).unwrap();
            let mut rtv = None;
            d.dev.CreateRenderTargetView(&mid, None, Some(&mut rtv)).unwrap();
            let rtv = rtv.unwrap();

            let mut tested = 0usize;
            let mut fails = Vec::new();
            for (codec, vf, conv_out, bits, lim_num, lim_den) in cases {
                let Ok(mut enc) = Nvenc::new(&d.dev, codec, 1920, 1080, 60, bits, vf) else { continue };
                tested += 1;
                let mut conv = Prep::new(&d.dev, &d.ctx, &mid, 1920, 1080, 1920, 1080, 60, conv_out).unwrap();
                let mut pkts = Vec::new();
                let mut max_bytes = 0usize;
                for i in 0..60u32 {
                    let is_static = (15..35).contains(&i);
                    let mut m = D3D11_MAPPED_SUBRESOURCE::default();
                    d.ctx.Map(&cb, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut m)).unwrap();
                    *(m.pData as *mut [f32; 4]) = [i as f32, if is_static { 1.0 } else { 0.0 }, 0.0, 0.0];
                    d.ctx.Unmap(&cb, 0);
                    let vp = D3D11_VIEWPORT { Width: 1920.0, Height: 1080.0, MaxDepth: 1.0, ..Default::default() };
                    d.ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
                    d.ctx.RSSetViewports(Some(&[vp]));
                    d.ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                    d.ctx.VSSetShader(&vs, None);
                    d.ctx.PSSetShader(&ps, None);
                    d.ctx.PSSetConstantBuffers(0, Some(&[Some(cb.clone())]));
                    d.ctx.Draw(3, 0);
                    d.ctx.OMSetRenderTargets(None, None);
                    let out_t = conv.convert(&d.ctx).unwrap();
                    enc.feed(&out_t, i as i64 * 166_667).unwrap();
                    enc.pump(&mut pkts);
                    if i >= 5 {
                        for p in &pkts {
                            max_bytes = max_bytes.max(p.data.len());
                        }
                    }
                    pkts.clear();
                }
                let target = (bits as usize) / 60 / 8;
                let ratio = max_bytes as f64 / target as f64;
                if max_bytes * lim_den > target * lim_num {
                    let max_r = lim_num as f64 / lim_den as f64;
                    fails.push(format!("{codec:?} {vf:?}: {max_bytes} B ({ratio:.2}x) > {max_r:.2}x {target} B"));
                }
            }
            assert!(tested > 0);
            assert!(fails.is_empty(), "{}", fails.join("\n"));
        }
    }
}

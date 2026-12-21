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

use super::live_enc::{RoiFocus, VideoFmt};
use super::mux::{Codec, Pkt};

/// Preenche o mapa de delta QP por macrobloco/CTU do NVENC (zero alocações após o primeiro quadro).
///
/// - Zona focal ao redor do cursor (raio normalizado `0.08`): `-6` QP (texto e ponteiro muito nítidos).
/// - Halo intermediário (`0.16`): `-3` QP.
/// - Com `hud_boost`: centro/mira (`±0.04`) recebe até `-5` QP e faixas HUD (10% topo/rodapé) até `-2` QP.
/// - Periferia distante: `+1` QP para conservar orçamento CBR VBV a favor do foco e da HUD.
pub fn build_qp_delta_map(w: u32, h: u32, block_size: u32, focus: RoiFocus, out: &mut Vec<i8>) {
    let blk = block_size.max(16);
    let cols = w.div_ceil(blk) as usize;
    let rows = h.div_ceil(blk) as usize;
    let total = cols * rows;
    out.clear();
    out.resize(total, 1);
    if total == 0 {
        return;
    }
    let fx = focus.x.clamp(0.0, 1.0);
    let fy = focus.y.clamp(0.0, 1.0);
    let inv_cols = 1.0 / cols as f32;
    let inv_rows = 1.0 / rows as f32;

    for r in 0..rows {
        let cy = (r as f32 + 0.5) * inv_rows;
        let dy = cy - fy;
        let dy2 = dy * dy;
        let hud_strip = focus.hud_boost && (cy <= 0.10 || cy >= 0.90);
        let center_y = focus.hud_boost && (cy - 0.5).abs() <= 0.045;
        let row_off = r * cols;
        for c in 0..cols {
            let cx = (c as f32 + 0.5) * inv_cols;
            let dx = cx - fx;
            let d2 = dx * dx + dy2;
            let mut delta: i8 = if d2 <= 0.08 * 0.08 {
                -6
            } else if d2 <= 0.16 * 0.16 {
                -3
            } else {
                1
            };
            if hud_strip {
                delta = delta.min(-2);
            }
            if center_y && (cx - 0.5).abs() <= 0.045 {
                delta = delta.min(-5);
            }
            out[row_off + c] = delta;
        }
    }
}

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
    codec: Codec,
    min_qp: bool,
    high_frames: u8,
    /// Suporte do driver a mapa de delta QP (ROI).
    can_qp_map: bool,
    /// `qpMapMode = DELTA` ativo na sessão atual.
    roi_active: bool,
    /// Foco ROI atual (cursor + HUD).
    roi: Option<RoiFocus>,
    /// Buffer reutilizado do mapa de delta QP (sem alocação por quadro).
    qp_map: Vec<i8>,
    /// Pool de buffers de bitstream reciclados pelo host para evitar alocação por quadro.
    pkt_pool: Vec<Vec<u8>>,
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
            codec,
            min_qp: false,
            high_frames: 0,
            can_qp_map: false,
            roi_active: false,
            roi: None,
            qp_map: Vec::new(),
            pkt_pool: Vec::with_capacity(4),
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
        // `SUPPORT_EMPHASIS_LEVEL_MAP` é específico de H.264 na API NVENC e devolve 0 em HEVC/AV1,
        // mas `NV_ENC_QP_MAP_MODE::DELTA` funciona em H.264/HEVC/AV1; sondamos no 1º `set_roi`.
        self.can_qp_map = true;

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
        // Em 4:2:0 a 2ª passagem em resolução cheia roda no HW VideoEncode (sem CUDA no motor 3D); em 4:4:4 o driver ainda usa CUDA e 1/4 poupa carga.
        rc.multiPass = if self.fmt.yuv444 {
            NV_ENC_MULTI_PASS::TWO_PASS_QUARTER_RESOLUTION
        } else {
            NV_ENC_MULTI_PASS::TWO_PASS_FULL_RESOLUTION
        };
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

    /// Formato da textura que entra: NV12, P010 (HDR10 ou 10 bits SDR), AYUV (4:4:4 8 bits) ou YUV444_10BIT.
    fn buffer_format(&self) -> NV_ENC_BUFFER_FORMAT {
        if self.fmt.yuv444 {
            if self.fmt.hdr10 || self.fmt.deep {
                NV_ENC_BUFFER_FORMAT::YUV444_10BIT
            } else {
                NV_ENC_BUFFER_FORMAT::AYUV
            }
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
        if let Ok(Some((len, avg_qp))) = r {
            self.adapt_min_qp(len, avg_qp);
        }
        r.map(|_| ())
    }

    unsafe fn encode(&mut self, input: NV_ENC_INPUT_PTR, fmt: NV_ENC_BUFFER_FORMAT, pts: i64) -> Result<Option<(usize, u32)>> {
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
        if self.roi_active {
            if let Some(focus) = self.roi {
                let blk = match self.codec {
                    Codec::H264 => 16,
                    Codec::Hevc => 32,
                    Codec::Av1 => 64,
                };
                build_qp_delta_map(self.w, self.h, blk, focus, &mut self.qp_map);
                if !self.qp_map.is_empty() {
                    p.qpDeltaMap = self.qp_map.as_mut_ptr();
                    p.qpDeltaMapSize = self.qp_map.len() as u32;
                }
            }
        }
        let st = (self.api.nvEncEncodePicture)(self.enc, &mut p);
        if st == NVENCSTATUS::ERR_NEED_MORE_INPUT {
            return Ok(None);
        }
        ok("codificar", st)?;

        let mut l: NV_ENC_LOCK_BITSTREAM = std::mem::zeroed();
        l.version = self.ver.lock_bitstream_ver();
        l.outputBitstream = self.out;
        l.set_getRCStats(1);
        ok("ler o pacote", (self.api.nvEncLockBitstream)(self.enc, &mut l))?;
        let mut data = self.pkt_pool.pop().unwrap_or_default();
        data.clear();
        if !l.bitstreamBufferPtr.is_null() && l.bitstreamSizeInBytes > 0 {
            data.extend_from_slice(std::slice::from_raw_parts(l.bitstreamBufferPtr as *const u8, l.bitstreamSizeInBytes as usize));
        }
        let len = data.len();
        let avg_qp = l.frameAvgQP;
        let key = l.pictureType == NV_ENC_PIC_TYPE::IDR || l.pictureType == NV_ENC_PIC_TYPE::I;
        let pts = l.outputTimeStamp as i64;
        let _ = (self.api.nvEncUnlockBitstream)(self.enc, self.out);
        self.ready.push(Pkt { data, pts, key });
        Ok(Some((len, avg_qp)))
    }

    pub fn pump(&mut self, out: &mut Vec<Pkt>) {
        out.append(&mut self.ready);
    }

    /// O próximo quadro sai como quadro-chave.
    pub fn force_key(&self) {
        self.force.set(true);
    }

    unsafe fn reconfigure(&mut self, f: impl FnOnce(&mut NV_ENC_RC_PARAMS)) -> bool {
        let prev = self.cfg.rcParams;
        f(&mut self.cfg.rcParams);
        self.ip.encodeConfig = &mut *self.cfg;
        let mut p: NV_ENC_RECONFIGURE_PARAMS = std::mem::zeroed();
        p.version = self.ver.reconfigure_params_ver();
        p.reInitEncodeParams = self.ip;
        // resetEncoder e forceIDR ficam em 0: só os parâmetros de taxa mudam, sem quadro-chave.
        p.bit_fields = 0;
        let ok = (self.api.nvEncReconfigureEncoder)(self.enc, &mut p) == NVENCSTATUS::SUCCESS;
        if !ok {
            self.cfg.rcParams = prev;
        }
        ok
    }

    /// Troca a taxa sem quadro-chave nem reabrir a sessão. Falso se o NVENC recusou.
    pub unsafe fn set_bitrate(&mut self, bitrate: u32) -> bool {
        let vbv = bitrate / self.fps.max(1);
        self.reconfigure(|rc| {
            rc.averageBitRate = bitrate;
            rc.maxBitRate = bitrate;
            rc.vbvBufferSize = vbv;
            rc.vbvInitialDelay = vbv;
        })
    }

    /// Em 4:2:0, evita estourar rajadas na saída de tela parada sem travar o refinamento estático.
    unsafe fn adapt_min_qp(&mut self, len: usize, avg_qp: u32) {
        if self.fmt.yuv444 {
            return;
        }
        let target = (self.cfg.rcParams.averageBitRate as usize) / (self.fps.max(1) as usize) / 8;
        if target == 0 {
            return;
        }
        if !self.min_qp {
            let quiet = len < target / 4 || (self.codec == Codec::Av1 && len <= target / 2 && avg_qp < 48);
            if quiet {
                let q = if self.codec == Codec::Av1 { 96 } else { 24 };
                if self.reconfigure(|rc| {
                    rc.set_enableMinQP(1);
                    rc.minQP = NV_ENC_QP { qpInterP: q, qpInterB: q, qpIntra: q };
                }) {
                    self.min_qp = true;
                    self.high_frames = 0;
                }
            }
        } else if len > target / 2 {
            self.high_frames = self.high_frames.saturating_add(1);
            if self.high_frames >= 2
                && self.reconfigure(|rc| {
                    rc.set_enableMinQP(0);
                    rc.minQP = NV_ENC_QP::default();
                })
            {
                self.min_qp = false;
                self.high_frames = 0;
            }
        } else {
            self.high_frames = 0;
        }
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

    /// Liga/atualiza ou desliga a região de interesse (delta QP por bloco ao redor do cursor/HUD).
    pub unsafe fn set_roi(&mut self, focus: Option<RoiFocus>) {
        self.roi = focus;
        if focus.is_some() && !self.roi_active && self.can_qp_map {
            if self.reconfigure(|rc| {
                rc.qpMapMode = NV_ENC_QP_MAP_MODE::DELTA;
            }) {
                self.roi_active = true;
            } else {
                self.can_qp_map = false;
            }
        } else if focus.is_none() && self.roi_active {
            if self.reconfigure(|rc| {
                rc.qpMapMode = NV_ENC_QP_MAP_MODE::DISABLED;
            }) {
                self.roi_active = false;
            }
        }
    }

    /// Recicla o buffer de bitstream de `Pkt::data` para evitar alocações de heap por quadro.
    pub fn recycle_buf(&mut self, mut buf: Vec<u8>) {
        if self.pkt_pool.len() < 4 && buf.capacity() <= 2 * 1024 * 1024 {
            buf.clear();
            self.pkt_pool.push(buf);
        }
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
            let mut checked = 0usize;
            for c in [Codec::Av1, Codec::Hevc, Codec::H264] {
                let Ok(mut enc) = Nvenc::new(&d.dev, c, 1920, 1080, 60, 12_000_000, VideoFmt::default()) else { continue };
                checked += 1;
                assert_eq!(enc.cfg.rcParams.multiPass, NV_ENC_MULTI_PASS::TWO_PASS_FULL_RESOLUTION);
                assert_eq!(enc.cfg.rcParams.rateControlMode, NV_ENC_PARAMS_RC_MODE::CBR);
                assert_eq!(enc.cfg.rcParams.lowDelayKeyFrameScale, 1);
                assert!(enc.set_bitrate(6_000_000));
                assert_eq!(enc.cfg.rcParams.multiPass, NV_ENC_MULTI_PASS::TWO_PASS_FULL_RESOLUTION);
                // Guarda dinâmica minQP em 4:2:0 arma em quadro quieto, preserva-se em set_bitrate e desarma 2 quadros após > alvo/2.
                let target = (6_000_000usize) / 60 / 8;
                enc.adapt_min_qp(target / 5, 30);
                assert!(enc.min_qp);
                assert_eq!(enc.cfg.rcParams.enableMinQP(), 1);
                assert_eq!(enc.cfg.rcParams.minQP.qpInterP, if c == Codec::Av1 { 96 } else { 24 });
                assert!(enc.set_bitrate(8_000_000));
                assert_eq!(enc.cfg.rcParams.enableMinQP(), 1);
                enc.adapt_min_qp(8_000_000 / 60 / 8, 120);
                assert!(enc.min_qp);
                enc.adapt_min_qp(8_000_000 / 60 / 8, 120);
                assert!(!enc.min_qp);
                assert_eq!(enc.cfg.rcParams.enableMinQP(), 0);
            }
            if let Ok(mut enc444) = Nvenc::new(&d.dev, Codec::Hevc, 1920, 1080, 60, 18_000_000, VideoFmt { yuv444: true, ..Default::default() }) {
                checked += 1;
                assert_eq!(enc444.cfg.rcParams.multiPass, NV_ENC_MULTI_PASS::TWO_PASS_QUARTER_RESOLUTION);
                assert_eq!(enc444.cfg.rcParams.rateControlMode, NV_ENC_PARAMS_RC_MODE::CBR);
                assert_eq!(enc444.cfg.rcParams.lowDelayKeyFrameScale, 1);
                assert!(enc444.set_bitrate(9_000_000));
                assert_eq!(enc444.cfg.rcParams.multiPass, NV_ENC_MULTI_PASS::TWO_PASS_QUARTER_RESOLUTION);
                enc444.adapt_min_qp(100, 10);
                assert!(!enc444.min_qp);
                assert_eq!(enc444.cfg.rcParams.enableMinQP(), 0);
            }
            assert!(checked > 0);
        }
    }

    #[test]
    fn static_to_motion_cbr_stays_bounded() {
        use crate::capture::engine::{bgra_texture, ConvOut, Prep};
        use crate::sys::perf::Counters;
        use windows::core::s;
        use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
        use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

        let Ok(d) = crate::capture::d3d() else { return };
        if require_nvenc().is_err() {
            return;
        }
        let cases = [
            (Codec::Av1, VideoFmt::default(), ConvOut::Nv12, 29_000_000u32, 15usize, 10usize),
            (Codec::Hevc, VideoFmt::default(), ConvOut::Nv12, 29_000_000u32, 15, 10),
            (Codec::H264, VideoFmt::default(), ConvOut::Nv12, 29_000_000u32, 15, 10),
            (Codec::Hevc, VideoFmt { yuv444: true, ..Default::default() }, ConvOut::Ayuv, 56_500_000u32, 15, 10),
        ];
        unsafe {
            let ps_noise = r#"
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
            let ps_ui = r#"
cbuffer C : register(b0) { float4 p; };
float4 main(float4 pos : SV_Position) : SV_Target {
    int mode = int(p.y);
    int ph = int(p.x);
    int scroll = int(p.z);
    int max_x = int(p.w) > 0 ? int(p.w) : 1860;
    int x = int(pos.x);
    int y = int(pos.y) + scroll;
    float3 col = float3(0.08, 0.09, 0.11);
    if (x < 240) {
        col = float3(0.11, 0.12, 0.15);
        if ((y % 20) == 5 && x >= 16 && x <= 210) col = float3(0.75, 0.78, 0.85);
    } else if (x >= 260 && x <= max_x) {
        int row = y / 16;
        int ry = y % 16;
        int cx = (x - 260) / 7;
        int rx = (x - 260) % 7;
        uint h = uint((row * 131 + cx * 37) ^ 0x9e3779b9u);
        if (ry >= 2 && ry <= 12 && rx >= 1 && rx <= 5 && (h & 3u) != 0u) {
            bool stroke = (ry == 2 || ry == 7 || ry == 12 || rx == 1 || ((h & 1u) != 0u && rx == 5));
            if (stroke) {
                col = ((row & 3) == 0) ? float3(0.45, 0.78, 0.98) : float3(0.88, 0.90, 0.92);
            }
        }
    }
    if (mode == 4) {
        int wx = 320 + ph * 28;
        int wy = 140 + ph * 14;
        if (x >= wx && x < wx + 560 && int(pos.y) >= wy && int(pos.y) < wy + 340) {
            col = (((x ^ int(pos.y)) & 8) != 0) ? float3(0.28, 0.34, 0.44) : float3(0.16, 0.20, 0.28);
            if (x == wx || x == wx + 559 || int(pos.y) == wy || int(pos.y) == wy + 339) col = float3(0.4, 0.75, 1.0);
        }
    }
    return float4(col, 1.0);
}
"#;
            let vb = crate::capture::hdr::compile(crate::capture::hdr::VS, s!("vs_5_0")).unwrap();
            let pb_noise = crate::capture::hdr::compile(ps_noise, s!("ps_5_0")).unwrap();
            let pb_ui = crate::capture::hdr::compile(ps_ui, s!("ps_5_0")).unwrap();
            let (mut vs, mut ps_n, mut ps_u, mut cb) = (None, None, None, None);
            d.dev.CreateVertexShader(&vb, None, Some(&mut vs)).unwrap();
            d.dev.CreatePixelShader(&pb_noise, None, Some(&mut ps_n)).unwrap();
            d.dev.CreatePixelShader(&pb_ui, None, Some(&mut ps_u)).unwrap();
            let bd = D3D11_BUFFER_DESC { ByteWidth: 16, Usage: D3D11_USAGE_DYNAMIC, BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32, CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32, ..Default::default() };
            d.dev.CreateBuffer(&bd, None, Some(&mut cb)).unwrap();
            let (vs, ps_n, ps_u, cb) = (vs.unwrap(), ps_n.unwrap(), ps_u.unwrap(), cb.unwrap());
            let draw = |ps: &ID3D11PixelShader, rtv: &ID3D11RenderTargetView, w: u32, h: u32, args: [f32; 4]| {
                let mut m = D3D11_MAPPED_SUBRESOURCE::default();
                d.ctx.Map(&cb, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut m)).unwrap();
                *(m.pData as *mut [f32; 4]) = args;
                d.ctx.Unmap(&cb, 0);
                let vp = D3D11_VIEWPORT { Width: w as f32, Height: h as f32, MaxDepth: 1.0, ..Default::default() };
                d.ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
                d.ctx.RSSetViewports(Some(&[vp]));
                d.ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                d.ctx.VSSetShader(&vs, None);
                d.ctx.PSSetShader(ps, None);
                d.ctx.PSSetConstantBuffers(0, Some(&[Some(cb.clone())]));
                d.ctx.Draw(3, 0);
                d.ctx.OMSetRenderTargets(None, None);
            };
            let mid = bgra_texture(&d.dev, 1920, 1080, DXGI_FORMAT_B8G8R8A8_UNORM).unwrap();
            let mut rtv = None;
            d.dev.CreateRenderTargetView(&mid, None, Some(&mut rtv)).unwrap();
            let rtv = rtv.unwrap();

            let mut tested = 0usize;
            let mut fails = Vec::new();
            for (codec, vf, conv_out, bits, lim_num, lim_den) in cases {
                let target = (bits as usize) / 60 / 8;
                // 1) Ruído S1: movimento -> parado -> movimento.
                let Ok(mut enc) = Nvenc::new(&d.dev, codec, 1920, 1080, 60, bits, vf) else { continue };
                tested += 1;
                let mut conv = Prep::new(&d.dev, &d.ctx, &mid, 1920, 1080, 1920, 1080, 60, conv_out).unwrap();
                let mut pkts = Vec::new();
                let mut max_bytes = 0usize;
                for i in 0..60u32 {
                    let is_static = (15..35).contains(&i);
                    draw(&ps_n, &rtv, 1920, 1080, [i as f32, if is_static { 1.0 } else { 0.0 }, 0.0, 0.0]);
                    let out_t = conv.convert(&d.ctx).unwrap();
                    enc.feed(&out_t, i as i64 * 166_667).unwrap();
                    enc.pump(&mut pkts);
                    if i >= 5 {
                        for p in &pkts {
                            assert!(!p.key, "{codec:?} {vf:?}: quadro-chave inesperado em S1 ({i})");
                            max_bytes = max_bytes.max(p.data.len());
                        }
                    }
                    pkts.clear();
                }
                if max_bytes * lim_den > target * lim_num {
                    let max_r = lim_num as f64 / lim_den as f64;
                    fails.push(format!("S1 {codec:?} {vf:?}: {max_bytes} B ({:.2}x) > {max_r:.2}x {target} B", max_bytes as f64 / target as f64));
                }
                drop((enc, conv));

                // 2) Transição UI estático -> movimento (S2 UI: scroll -> parado -> scroll -> janela móvel, sem quadro-chave nem estouro).
                let mut enc_ui = Nvenc::new(&d.dev, codec, 1920, 1080, 60, bits, vf).expect("segunda sessão NVENC após fechar a primeira");
                let mut conv_ui = Prep::new(&d.dev, &d.ctx, &mid, 1920, 1080, 1920, 1080, 60, conv_out).unwrap();
                let mut max_ui = 0usize;
                let mut max_ui_i = 0u32;
                let mut ui_trace = String::new();
                let mut scroll = 0i32;
                for i in 0..95u32 {
                    let (mode, ph) = if i < 20 {
                        scroll += 5;
                        (1.0, i as f32)
                    } else if i < 50 {
                        (2.0, 0.0)
                    } else if i < 75 {
                        scroll += 5;
                        (3.0, (i - 50) as f32)
                    } else {
                        (4.0, (i - 75) as f32)
                    };
                    draw(&ps_u, &rtv, 1920, 1080, [ph, mode, scroll as f32, 0.0]);
                    let out_t = conv_ui.convert(&d.ctx).unwrap();
                    let mq0 = enc_ui.min_qp;
                    enc_ui.feed(&out_t, i as i64 * 166_667).unwrap();
                    enc_ui.pump(&mut pkts);
                    if i >= 5 {
                        for p in &pkts {
                            assert!(!p.key, "{codec:?} {vf:?}: quadro-chave inesperado em UI->mov ({i})");
                            if p.data.len() > max_ui {
                                max_ui = p.data.len();
                                max_ui_i = i;
                            }
                            if p.data.len() * lim_den > target * lim_num {
                                ui_trace += &format!("f{i}:{}:{}->{}; ", p.data.len(), mq0 as u8, enc_ui.min_qp as u8);
                            }
                        }
                    }
                    pkts.clear();
                }
                if max_ui * lim_den > target * lim_num {
                    let max_r = lim_num as f64 / lim_den as f64;
                    fails.push(format!("UI {codec:?} {vf:?}: {max_ui} B@{max_ui_i} ({:.2}x) > {max_r:.2}x {target} B ({ui_trace})", max_ui as f64 / target as f64));
                }
            }

            // 3) Checagem de VideoEncode em 4K60 4:2:0 (`TWO_PASS_FULL_RESOLUTION` dentro do orçamento de 16,67 ms/q e sem saturar VEnc).
            let mid4k = bgra_texture(&d.dev, 3840, 2160, DXGI_FORMAT_B8G8R8A8_UNORM).unwrap();
            let mut rtv4k = None;
            d.dev.CreateRenderTargetView(&mid4k, None, Some(&mut rtv4k)).unwrap();
            let rtv4k = rtv4k.unwrap();
            let mut pdh = Counters::new().filter(|c| c.has_gpu());
            let pid = std::process::id();
            for (codec, bits) in [(Codec::Av1, 60_000_000u32), (Codec::Hevc, 78_000_000)] {
                let Ok(mut enc) = Nvenc::new(&d.dev, codec, 3840, 2160, 60, bits, VideoFmt::default()) else { continue };
                let mut conv = Prep::new(&d.dev, &d.ctx, &mid4k, 3840, 2160, 3840, 2160, 60, ConvOut::Nv12).unwrap();
                let mut pkts = Vec::new();
                for i in 0..10u32 {
                    draw(&ps_u, &rtv4k, 3840, 2160, [0.0, 0.0, (i * 5) as f32, 3780.0]);
                    let out_t = conv.convert(&d.ctx).unwrap();
                    enc.feed(&out_t, i as i64 * 166_667).unwrap();
                    enc.pump(&mut pkts);
                    pkts.clear();
                }
                if let Some(c) = &mut pdh {
                    let _ = c.read();
                }
                let t0 = std::time::Instant::now();
                let mut times_us = Vec::with_capacity(60);
                let mut max_4k = 0usize;
                for i in 0..60u32 {
                    let target_t = std::time::Duration::from_secs_f64((i + 1) as f64 / 60.0);
                    let f0 = std::time::Instant::now();
                    draw(&ps_u, &rtv4k, 3840, 2160, [0.0, 0.0, ((i + 10) * 5) as f32, 3780.0]);
                    let out_t = conv.convert(&d.ctx).unwrap();
                    enc.feed(&out_t, (i + 10) as i64 * 166_667).unwrap();
                    enc.pump(&mut pkts);
                    times_us.push(f0.elapsed().as_micros() as u64);
                    for p in &pkts {
                        max_4k = max_4k.max(p.data.len());
                    }
                    pkts.clear();
                    let el = t0.elapsed();
                    if el < target_t {
                        std::thread::sleep(target_t - el);
                    }
                }
                times_us.sort_unstable();
                let med_ms = times_us[times_us.len() / 2] as f64 / 1000.0;
                if med_ms >= 16.67 {
                    fails.push(format!("4K60 {codec:?}: mediana {med_ms:.2} ms >= 16.67 ms"));
                }
                let target4k = bits as usize / 60 / 8;
                if max_4k * 10 > target4k * 15 {
                    fails.push(format!("4K60 {codec:?}: {max_4k} B ({:.2}x) > 1.50x", max_4k as f64 / target4k as f64));
                }
                if let Some(c) = &mut pdh {
                    let r = c.read();
                    let venc = r.pid_eng.get(&pid).map_or(0.0, |e| e[2]);
                    if venc >= 85.0 {
                        fails.push(format!("4K60 {codec:?}: VEnc {venc:.1}% >= 85%"));
                    }
                }
            }
            assert!(tested > 0);
            assert!(fails.is_empty(), "{}", fails.join("\n"));
        }
    }

    #[test]
    fn roi_qp_delta_map_boosts_cursor_crosshair_and_hud() {
        let mut map = Vec::new();
        // 1920x1080 HEVC (CTU 32x32 => 60x34 = 2040 blocos).
        build_qp_delta_map(1920, 1080, 32, RoiFocus { x: 0.25, y: 0.5, hud_boost: true }, &mut map);
        assert_eq!(map.len(), 60 * 34);
        let at = |m: &[i8], c: usize, r: usize| m[r * 60 + c];
        // Cursor em (0.25, 0.5) => col ~15, row ~17 deve ter boost máximo (-6).
        assert_eq!(at(&map, 15, 17), -6);
        // Centro / mira (0.5, 0.5) => col 30, row ~17 deve ter boost de mira (-5).
        assert_eq!(at(&map, 30, 17), -5);
        // Faixa HUD superior (row 0) deve ter boost de HUD (-2).
        assert_eq!(at(&map, 55, 0), -2);
        // Periferia distante (canto direito médio) cede +1 QP para manter o CBR.
        assert_eq!(at(&map, 58, 17), 1);

        // Rechamada reutiliza a mesma capacidade sem realocar.
        let ptr_before = map.as_ptr();
        build_qp_delta_map(1920, 1080, 32, RoiFocus { x: 0.75, y: 0.5, hud_boost: false }, &mut map);
        assert_eq!(map.as_ptr(), ptr_before);
        assert_eq!(at(&map, 45, 17), -6);
        assert_eq!(at(&map, 55, 0), 1);
    }
}

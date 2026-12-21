//! Decodificador HEVC/AV1 4:4:4 (8 bits e 10 bits HDR10) pelo NVDEC em placas NVIDIA.
//!
//! O quadro vai para uma textura R8 (8 bits) ou R16 (10 bits) com os três planos empilhados
//! (Y, U e V, cada um com a altura do vídeo), e um shader converte para RGB (BT.709 ou BT.2020 PQ)
//! ao desenhar. Com a janela na mesma placa, uma stream CUDA dedicada não-bloqueante + `CUevent`
//! copia o quadro diretamente para a textura compartilhada sem travar o stream padrão (`null`).

use std::cell::RefCell;
use std::ffi::c_void;
use std::os::raw::{c_int, c_ulong};

use mini_cuda::{
    require_driver, CUDA_ARRAY3D_DESCRIPTOR_st, CUDA_EXTERNAL_MEMORY_HANDLE_DESC_st, CUDA_EXTERNAL_MEMORY_HANDLE_DESC_st__bindgen_ty_1,
    CUDA_EXTERNAL_MEMORY_HANDLE_DESC_st__bindgen_ty_1__bindgen_ty_1, CUDA_EXTERNAL_MEMORY_MIPMAPPED_ARRAY_DESC_st, CUDA_MEMCPY2D_st, CUarray,
    CUarray_format, CUcontext, CUevent, CUexternalMemory, CUexternalMemoryHandleType, CUmemorytype, CUmipmappedArray, CUresult, CUstream,
    ContextScope, CU_EVENT_DISABLE_TIMING, CU_STREAM_NON_BLOCKING,
};
use mini_nvcodec::cuvid_sys::*;
use mini_nvcodec::{require_cuvid, CuvidApi};
use windows::core::*;
use windows::Win32::Foundation::{CloseHandle, E_FAIL, RECT};
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};

use super::hdr::{compile, VS};
use super::mux::Codec;

fn cuda_err(what: &str, e: impl std::fmt::Display) -> Error {
    Error::new(E_FAIL, format!("NVDEC: {what}: {e}"))
}

fn ok(what: &str, r: CUresult) -> Result<()> {
    if r == CUresult::CUDA_SUCCESS {
        Ok(())
    } else {
        Err(Error::new(E_FAIL, format!("NVDEC: {what} falhou ({})", r.0)))
    }
}

fn cuvid_codec(codec: Codec) -> cudaVideoCodec {
    match codec {
        Codec::H264 => cudaVideoCodec::H264,
        Codec::Hevc => cudaVideoCodec::HEVC,
        Codec::Av1 => cudaVideoCodec::AV1,
    }
}

/// Consulta se esta placa decodifica 4:4:4 para o codec e profundidade (8 ou 10 bits) informados.
pub fn can_444_codec(codec: Codec, ten_bit: bool) -> bool {
    let Ok(api) = require_cuvid() else { return false };
    let Ok(_scope) = ContextScope::primary(0) else { return false };
    unsafe {
        let mut caps: CUVIDDECODECAPS = std::mem::zeroed();
        caps.eCodecType = cuvid_codec(codec);
        caps.eChromaFormat = cudaVideoChromaFormat::YUV444;
        caps.nBitDepthMinus8 = if ten_bit { 2 } else { 0 };
        let wanted = if ten_bit { cudaVideoSurfaceFormat::YUV444_16BIT.0 } else { cudaVideoSurfaceFormat::YUV444.0 };
        (api.cuvidGetDecoderCaps)(&mut caps) == CUresult::CUDA_SUCCESS
            && caps.bIsSupported != 0
            && caps.nOutputFormatMask & (1 << wanted) != 0
    }
}

/// Esta placa decodifica HEVC 4:4:4 de 8 bits.
pub fn can_444() -> bool {
    can_444_codec(Codec::Hevc, false)
}

/// Esta placa decodifica HEVC ou AV1 4:4:4 de 10 bits (HDR10 / PQ).
pub fn can_444_10bit() -> bool {
    can_444_codec(Codec::Hevc, true) || can_444_codec(Codec::Av1, true)
}

// ---------- Analisador puro-Rust de cabeçalhos HEVC SPS / AV1 Sequence Header ----------

/// Metadados essenciais de formato extraídos do fluxo antes/durante a decodificação.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BitstreamInfo {
    pub bit_depth: u8,
    pub chroma_444: bool,
    pub hdr_pq: bool,
}

#[allow(dead_code)]
struct BitReader<'a> {
    data: &'a [u8],
    bit_pos: usize,
}

#[allow(dead_code)]
impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, bit_pos: 0 }
    }

    fn read_bits(&mut self, n: usize) -> Option<u32> {
        if n == 0 {
            return Some(0);
        }
        if n > 32 || self.bit_pos + n > self.data.len() * 8 {
            return None;
        }
        let mut val = 0u32;
        for _ in 0..n {
            let byte = self.data[self.bit_pos / 8];
            let bit = (byte >> (7 - (self.bit_pos % 8))) & 1;
            val = (val << 1) | bit as u32;
            self.bit_pos += 1;
        }
        Some(val)
    }

    fn read_bit(&mut self) -> Option<bool> {
        self.read_bits(1).map(|v| v != 0)
    }

    fn skip_bits(&mut self, n: usize) -> Option<()> {
        if self.bit_pos + n > self.data.len() * 8 {
            return None;
        }
        self.bit_pos += n;
        Some(())
    }

    /// Exp-Golomb sem sinal `ue(v)`.
    fn read_ue(&mut self) -> Option<u32> {
        let mut zeros = 0usize;
        while !self.read_bit()? {
            zeros += 1;
            if zeros > 30 {
                return None;
            }
        }
        if zeros == 0 {
            return Some(0);
        }
        let suffix = self.read_bits(zeros)?;
        Some(((1u32 << zeros) - 1).saturating_add(suffix))
    }

    /// AV1 unsigned variable-length integer `uvlc()` (AV1 Spec §4.10.3).
    fn read_uvlc(&mut self) -> Option<u32> {
        let mut zeros = 0usize;
        loop {
            if self.read_bit()? {
                break;
            }
            zeros += 1;
            if zeros >= 32 {
                return Some(u32::MAX);
            }
        }
        if zeros == 0 {
            return Some(0);
        }
        let val = self.read_bits(zeros)?;
        Some(val.saturating_add((1u32 << zeros) - 1))
    }
}

#[allow(dead_code)]
fn strip_emulation_prevention(nal: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(nal.len());
    let mut zeros = 0u8;
    for &b in nal {
        if zeros == 2 && b == 0x03 {
            zeros = 0;
            continue;
        }
        out.push(b);
        zeros = if b == 0 { zeros.saturating_add(1).min(2) } else { 0 };
    }
    out
}

/// Analisa um bitstream Annex-B HEVC procurando o SPS (NAL unit type 33) para extrair profundidade
/// de cor (`8`/`10`/`12`), croma `4:4:4` (`chroma_format_idc == 3`) e sinalização PQ/HDR10.
#[allow(dead_code)]
pub fn parse_hevc_sps_info(data: &[u8]) -> Option<BitstreamInfo> {
    let mut i = 0usize;
    while i + 4 < data.len() {
        let start = if data[i..].starts_with(&[0, 0, 0, 1]) {
            i + 4
        } else if data[i..].starts_with(&[0, 0, 1]) {
            i + 3
        } else {
            i += 1;
            continue;
        };
        let mut end = start;
        while end < data.len() {
            if data[end..].starts_with(&[0, 0, 1]) || data[end..].starts_with(&[0, 0, 0, 1]) {
                break;
            }
            end += 1;
        }
        if start + 2 <= end {
            let nal_type = (data[start] >> 1) & 0x3F;
            if nal_type == 33 {
                let rbsp = strip_emulation_prevention(&data[start + 2..end]);
                if let Some(info) = parse_hevc_sps_rbsp(&rbsp) {
                    return Some(info);
                }
            }
        }
        i = end;
    }
    None
}

#[allow(dead_code)]
fn parse_hevc_sps_rbsp(rbsp: &[u8]) -> Option<BitstreamInfo> {
    let mut br = BitReader::new(rbsp);
    let _vps_id = br.read_bits(4)?;
    let max_sub_layers_m1 = br.read_bits(3)? as usize;
    let _temporal_nesting = br.read_bit()?;

    // profile_tier_level(1, max_sub_layers_m1)
    br.skip_bits(2 + 1 + 5 + 32 + 4 + 44 + 8)?; // general profile + level (12 bytes = 96 bits)
    let mut sub_prof = [false; 8];
    let mut sub_lvl = [false; 8];
    for i in 0..max_sub_layers_m1.min(8) {
        sub_prof[i] = br.read_bit()?;
        sub_lvl[i] = br.read_bit()?;
    }
    if max_sub_layers_m1 > 0 {
        for _ in max_sub_layers_m1..8 {
            br.skip_bits(2)?;
        }
    }
    for i in 0..max_sub_layers_m1.min(8) {
        if sub_prof[i] {
            br.skip_bits(88)?;
        }
        if sub_lvl[i] {
            br.skip_bits(8)?;
        }
    }

    let _sps_id = br.read_ue()?;
    let chroma_format_idc = br.read_ue()?;
    if chroma_format_idc == 3 {
        let _separate_colour_plane = br.read_bit()?;
    }
    let _pic_w = br.read_ue()?;
    let _pic_h = br.read_ue()?;
    if br.read_bit()? {
        // conformance_window
        let _ = (br.read_ue()?, br.read_ue()?, br.read_ue()?, br.read_ue()?);
    }
    let bit_depth_luma_m8 = br.read_ue()?;
    let _bit_depth_chroma_m8 = br.read_ue()?;
    let bit_depth = (8 + bit_depth_luma_m8).min(16) as u8;
    // Detecta sinalização VUI HDR10 (colour_description_present_flag=1, primaries=9 BT.2020,
    // transfer=16 PQ ST.2084, matrix=9 BT.2020 NCL) em qualquer alinhamento de bit no restante do RBSP.
    let mut hdr_pq = false;
    if bit_depth >= 10 {
        let target: u32 = (1 << 24) | (9 << 16) | (16 << 8) | 9;
        let total_bits = rbsp.len() * 8;
        if br.bit_pos + 25 <= total_bits {
            let mut win = 0u32;
            let mut have = 0usize;
            for pos in br.bit_pos..total_bits {
                let bit = ((rbsp[pos / 8] >> (7 - (pos % 8))) & 1) as u32;
                win = ((win << 1) | bit) & 0x01FF_FFFF;
                have += 1;
                if have >= 25 && win == target {
                    hdr_pq = true;
                    break;
                }
            }
        }
    }
    Some(BitstreamInfo {
        bit_depth,
        chroma_444: chroma_format_idc == 3,
        hdr_pq,
    })
}

/// Analisa um fluxo OBU AV1 procurando `OBU_SEQUENCE_HEADER` (tipo 1) para extrair profundidade
/// de cor (`8`/`10`/`12`), croma `4:4:4` e sinalização PQ/HDR10.
#[allow(dead_code)]
pub fn parse_av1_seq_hdr_info(data: &[u8]) -> Option<BitstreamInfo> {
    let mut i = 0usize;
    while i < data.len() {
        let hdr = data[i];
        let obu_type = (hdr >> 3) & 0x0F;
        let has_ext = (hdr & 0x04) != 0;
        let has_size = (hdr & 0x02) != 0;
        i += 1;
        if has_ext {
            i = i.checked_add(1)?;
        }
        let payload_len = if has_size {
            let mut val = 0usize;
            let mut shift = 0u32;
            loop {
                let b = *data.get(i)?;
                i += 1;
                val |= ((b & 0x7F) as usize) << shift;
                if (b & 0x80) == 0 || shift >= 28 {
                    break;
                }
                shift += 7;
            }
            val
        } else {
            data.len().saturating_sub(i)
        };
        let end = i.checked_add(payload_len)?.min(data.len());
        if obu_type == 1 {
            return parse_av1_seq_payload(&data[i..end]);
        }
        i = end;
    }
    None
}

#[allow(dead_code)]
fn parse_av1_seq_payload(payload: &[u8]) -> Option<BitstreamInfo> {
    let mut br = BitReader::new(payload);
    let seq_profile = br.read_bits(3)?;
    let _still_picture = br.read_bit()?;
    let reduced_still = br.read_bit()?;
    if reduced_still {
        br.skip_bits(5)?; // seq_level_idx[0]
    } else {
        let timing = br.read_bit()?;
        let mut dec_model = false;
        let mut buf_delay_len = 0usize;
        if timing {
            br.skip_bits(32 + 32)?; // num_units_in_display_tick + time_scale
            if br.read_bit()? {
                let _ = br.read_uvlc()?; // equal_picture_interval -> num_ticks_per_picture_minus_1 (AV1 §5.5.3)
            }
            if br.read_bit()? {
                // decoder_model_info() (AV1 §5.5.4)
                dec_model = true;
                buf_delay_len = br.read_bits(5)? as usize + 1;
                br.skip_bits(32 + 5 + 5)?;
            }
        }
        let init_disp = br.read_bit()?;
        let op_cnt_m1 = br.read_bits(5)? as usize;
        for _ in 0..=op_cnt_m1 {
            br.skip_bits(12)?; // operating_point_idc
            let lvl = br.read_bits(5)?;
            if lvl > 7 {
                let _tier = br.read_bit()?;
            }
            if dec_model && br.read_bit()? {
                // operating_parameters_info(): decoder_buffer_delay + encoder_buffer_delay + low_delay_mode_flag
                br.skip_bits(2 * buf_delay_len + 1)?;
            }
            if init_disp && br.read_bit()? {
                br.skip_bits(4)?;
            }
        }
    }
    let fw_bits = br.read_bits(4)? as usize + 1;
    let fh_bits = br.read_bits(4)? as usize + 1;
    br.skip_bits(fw_bits + fh_bits)?;
    if !reduced_still && br.read_bit()? {
        // frame_id_numbers_present_flag
        br.skip_bits(4 + 3)?;
    }
    let _use_128x128 = br.read_bit()?;
    let _enable_filter_intra = br.read_bit()?;
    let _enable_intra_edge = br.read_bit()?;
    if !reduced_still {
        br.skip_bits(4)?;
        let order_hint = br.read_bit()?;
        if order_hint {
            br.skip_bits(2)?;
        }
        let screen_tools = if br.read_bit()? { true } else { br.read_bit()? };
        if screen_tools && !br.read_bit()? {
            let _ = br.read_bit()?;
        }
        if order_hint {
            br.skip_bits(3)?;
        }
    }
    br.skip_bits(3)?; // superres, cdef, restoration
    // color_config()
    let high_bitdepth = br.read_bit()?;
    let bit_depth = if seq_profile == 2 && high_bitdepth {
        if br.read_bit()? { 12 } else { 10 }
    } else if high_bitdepth {
        10
    } else {
        8
    };
    let mono = if seq_profile == 1 { false } else { br.read_bit()? };
    let mut hdr_pq = false;
    if br.read_bit()? {
        let cp = br.read_bits(8)?;
        let tc = br.read_bits(8)?;
        let _mc = br.read_bits(8)?;
        hdr_pq = cp == 9 && tc == 16;
    }
    let chroma_444 = if mono {
        false
    } else if seq_profile == 1 {
        true
    } else if seq_profile == 0 {
        false
    } else {
        // Profile 2: subsampling_x / subsampling_y
        let _color_range = br.read_bit()?;
        let (sx, sy) = if bit_depth == 12 {
            let x = br.read_bit()?;
            let y = if x { br.read_bit()? } else { false };
            (x, y)
        } else {
            (true, false)
        };
        !sx && !sy
    };
    Some(BitstreamInfo { bit_depth, chroma_444, hdr_pq })
}

type HostRegister = unsafe extern "system" fn(*mut c_void, usize, u32) -> CUresult;
type HostUnregister = unsafe extern "system" fn(*mut c_void) -> CUresult;

/// Memória do quadro na CPU, travada para o CUDA quando dá: a cópia da placa chega bem mais rápido
/// do que em memória comum. `cuMemHostRegister` vem direto do `nvcuda.dll`, que já está carregado.
struct Host {
    ptr: *mut u8,
    len: usize,
    unreg: Option<HostUnregister>,
}

impl Host {
    const EMPTY: Host = Host { ptr: std::ptr::null_mut(), len: 0, unreg: None };

    fn layout(len: usize) -> std::alloc::Layout {
        std::alloc::Layout::from_size_align(len.max(1), 4096).unwrap()
    }

    /// Garante `len` bytes (só realoca se o tamanho mudar). Chamar com o contexto do CUDA ativo.
    unsafe fn ensure(&mut self, len: usize) -> bool {
        if self.len == len && !self.ptr.is_null() {
            return true;
        }
        self.free();
        let ptr = std::alloc::alloc_zeroed(Self::layout(len));
        if ptr.is_null() {
            return false;
        }
        self.ptr = ptr;
        self.len = len;
        let m = GetModuleHandleW(w!("nvcuda.dll")).ok();
        let reg = m.and_then(|m| GetProcAddress(m, s!("cuMemHostRegister_v2")));
        let unreg = m.and_then(|m| GetProcAddress(m, s!("cuMemHostUnregister")));
        if let (Some(r), Some(u)) = (reg, unreg) {
            let r = std::mem::transmute::<unsafe extern "system" fn() -> isize, HostRegister>(r);
            if r(ptr as *mut c_void, len, 0) == CUresult::CUDA_SUCCESS {
                self.unreg = Some(std::mem::transmute::<unsafe extern "system" fn() -> isize, HostUnregister>(u));
            }
        }
        true
    }

    unsafe fn free(&mut self) {
        if self.ptr.is_null() {
            return;
        }
        if let Some(u) = self.unreg.take() {
            let _ = u(self.ptr as *mut c_void);
        }
        std::alloc::dealloc(self.ptr, Self::layout(self.len));
        *self = Host::EMPTY;
    }
}

/// O que os retornos do analisador mexem. Fica numa caixa: o endereço vai para o NVDEC.
struct State {
    api: &'static CuvidApi,
    dec: CUvideodecoder,
    w: u32,
    h: u32,
    ten_bit: bool,
    bytes_per_sample: u32,
    frame: Host,
    pitch: u32,
    fresh: bool,
    failed: Option<String>,
    /// Stream dedicada não-bloqueante + evento leve para sincronizar cópias sem travar o stream padrão.
    stream: CUstream,
    event: CUevent,
    /// Texturas que o CUDA escreve direto, alternadas (a janela ainda pode estar lendo a anterior).
    /// Vazio: o quadro passa pela memória.
    gpu: Vec<CUarray>,
    /// A textura do quadro mais novo.
    shown: usize,
}

unsafe extern "C" fn on_sequence(user: *mut c_void, f: *mut CUVIDEOFORMAT) -> c_int {
    let s = &mut *(user as *mut State);
    let f = &*f;
    let n = (f.min_num_decode_surfaces as c_ulong).max(1) + 3;
    if !s.dec.is_null() {
        return n as c_int;
    }
    let expected_depth_m8 = if s.ten_bit { 2 } else { 0 };
    if f.chroma_format != cudaVideoChromaFormat::YUV444 || f.bit_depth_luma_minus8 != expected_depth_m8 {
        s.failed = Some(format!(
            "o vídeo não é 4:4:4 de {} bits (recebido {} bits)",
            if s.ten_bit { 10 } else { 8 },
            8 + f.bit_depth_luma_minus8
        ));
        return 0;
    }
    let mut ci: CUVIDDECODECREATEINFO = std::mem::zeroed();
    ci.ulWidth = f.coded_width as c_ulong;
    ci.ulHeight = f.coded_height as c_ulong;
    ci.ulNumDecodeSurfaces = n;
    ci.CodecType = f.codec;
    ci.ChromaFormat = cudaVideoChromaFormat::YUV444;
    ci.bitDepthMinus8 = f.bit_depth_luma_minus8 as c_ulong;
    ci.ulCreationFlags = cudaVideoCreate_PreferCUVID;
    ci.ulMaxWidth = f.coded_width as c_ulong;
    ci.ulMaxHeight = f.coded_height as c_ulong;
    let a = &f.display_area;
    ci.display_area = CUVIDRECT { left: a.left as i16, top: a.top as i16, right: a.right as i16, bottom: a.bottom as i16 };
    ci.OutputFormat = if s.ten_bit { cudaVideoSurfaceFormat::YUV444_16BIT } else { cudaVideoSurfaceFormat::YUV444 };
    ci.DeinterlaceMode = cudaVideoDeinterlaceMode::WEAVE;
    ci.ulTargetWidth = s.w as c_ulong;
    ci.ulTargetHeight = s.h as c_ulong;
    ci.ulNumOutputSurfaces = 2;
    let r = (s.api.cuvidCreateDecoder)(&mut s.dec, &mut ci);
    if r != CUresult::CUDA_SUCCESS {
        s.failed = Some(format!("criar o decodificador falhou ({})", r.0));
        return 0;
    }
    n as c_int
}

unsafe extern "C" fn on_decode(user: *mut c_void, pic: *mut CUVIDPICPARAMS) -> c_int {
    let s = &mut *(user as *mut State);
    let r = (s.api.cuvidDecodePicture)(s.dec, pic);
    if r != CUresult::CUDA_SUCCESS {
        s.failed = Some(format!("decodificar falhou ({})", r.0));
        return 0;
    }
    1
}

unsafe extern "C" fn on_display(user: *mut c_void, d: *mut CUVIDPARSERDISPINFO) -> c_int {
    let s = &mut *(user as *mut State);
    let mut vpp: CUVIDPROCPARAMS = std::mem::zeroed();
    vpp.progressive_frame = 1;
    vpp.output_stream = s.stream;
    let (mut ptr, mut pitch) = (0u64, 0u32);
    let r = (s.api.cuvidMapVideoFrame64)(s.dec, (*d).picture_index, &mut ptr, &mut pitch, &mut vpp);
    if r != CUresult::CUDA_SUCCESS {
        s.failed = Some(format!("ler o quadro falhou ({})", r.0));
        return 0;
    }
    // Os três planos vêm em seguida, cada um com a altura do vídeo.
    if !s.gpu.is_empty() {
        let next = (s.shown + 1) % s.gpu.len();
        let row_bytes = s.w * s.bytes_per_sample;
        let copied = copy_to_array_async(ptr, pitch, s.gpu[next], row_bytes, s.h * 3, s.stream, s.event);
        let _ = (s.api.cuvidUnmapVideoFrame64)(s.dec, ptr);
        if let Err(e) = copied {
            s.failed = Some(e);
            return 0;
        }
        s.shown = next;
        s.fresh = true;
        return 1;
    }
    let bytes = pitch as usize * s.h as usize * 3;
    let copied = if s.frame.ensure(bytes) {
        copy_to_host_async(ptr, pitch, s.frame.ptr, s.h * 3, s.stream, s.event)
    } else {
        Err("sem memória".to_string())
    };
    let _ = (s.api.cuvidUnmapVideoFrame64)(s.dec, ptr);
    if let Err(e) = copied {
        s.failed = Some(format!("copiar o quadro falhou ({e})"));
        return 0;
    }
    s.pitch = pitch;
    s.fresh = true;
    1
}

/// Sincroniza a stream dedicada via `CUevent` leve (evita `cuStreamSynchronize(null)`).
unsafe fn sync_cuda_stream(stream: CUstream, event: CUevent) -> std::result::Result<(), String> {
    let drv = require_driver().map_err(|e| e.to_string())?;
    if !event.is_null() {
        let r = (drv.cuEventRecord)(event, stream);
        if r != CUresult::CUDA_SUCCESS {
            return Err(format!("registrar evento CUDA falhou ({})", r.0));
        }
        let r = (drv.cuEventSynchronize)(event);
        if r != CUresult::CUDA_SUCCESS {
            return Err(format!("esperar evento CUDA falhou ({})", r.0));
        }
    } else {
        let r = (drv.cuStreamSynchronize)(stream);
        if r != CUresult::CUDA_SUCCESS {
            return Err(format!("esperar a cópia falhou ({})", r.0));
        }
    }
    Ok(())
}

/// Cópia assíncrona GPU → memória fixada da CPU na mesma stream dedicada de `cuvidMapVideoFrame64`.
unsafe fn copy_to_host_async(
    src: u64,
    pitch: u32,
    dst: *mut u8,
    rows: u32,
    stream: CUstream,
    event: CUevent,
) -> std::result::Result<(), String> {
    let drv = require_driver().map_err(|e| e.to_string())?;
    let cp = CUDA_MEMCPY2D_st {
        srcXInBytes: 0,
        srcY: 0,
        srcMemoryType: CUmemorytype::CU_MEMORYTYPE_DEVICE,
        srcHost: std::ptr::null(),
        srcDevice: src,
        srcArray: std::ptr::null_mut(),
        srcPitch: pitch as usize,
        dstXInBytes: 0,
        dstY: 0,
        dstMemoryType: CUmemorytype::CU_MEMORYTYPE_HOST,
        dstHost: dst as *mut c_void,
        dstDevice: 0,
        dstArray: std::ptr::null_mut(),
        dstPitch: pitch as usize,
        WidthInBytes: pitch as usize,
        Height: rows as usize,
    };
    let r = (drv.cuMemcpy2DAsync_v2)(&cp, stream);
    if r != CUresult::CUDA_SUCCESS {
        return Err(format!("copiar para a memória falhou ({})", r.0));
    }
    sync_cuda_stream(stream, event)
}

/// Cópia dentro da placa numa stream dedicada não-bloqueante, sincronizada via `CUevent` leve
/// (evita `cuStreamSynchronize(null)` que bloqueia todo o contexto CUDA).
unsafe fn copy_to_array_async(
    src: u64,
    pitch: u32,
    dst: CUarray,
    width_bytes: u32,
    rows: u32,
    stream: CUstream,
    event: CUevent,
) -> std::result::Result<(), String> {
    let drv = require_driver().map_err(|e| e.to_string())?;
    let cp = CUDA_MEMCPY2D_st {
        srcXInBytes: 0,
        srcY: 0,
        srcMemoryType: CUmemorytype::CU_MEMORYTYPE_DEVICE,
        srcHost: std::ptr::null(),
        srcDevice: src,
        srcArray: std::ptr::null_mut(),
        srcPitch: pitch as usize,
        dstXInBytes: 0,
        dstY: 0,
        dstMemoryType: CUmemorytype::CU_MEMORYTYPE_ARRAY,
        dstHost: std::ptr::null_mut(),
        dstDevice: 0,
        dstArray: dst,
        dstPitch: 0,
        WidthInBytes: width_bytes as usize,
        Height: rows as usize,
    };
    let r = (drv.cuMemcpy2DAsync_v2)(&cp, stream);
    if r != CUresult::CUDA_SUCCESS {
        return Err(format!("copiar para a textura falhou ({})", r.0));
    }
    sync_cuda_stream(stream, event)
}

/// O CUDA da placa 0 é a placa desta janela.
unsafe fn same_gpu(dev: &ID3D11Device) -> bool {
    let Ok(drv) = require_driver() else { return false };
    let Ok(desc) = dev.cast::<IDXGIDevice>().and_then(|d| d.GetAdapter()).and_then(|a| a.GetDesc()) else {
        return false;
    };
    let (mut luid, mut mask) = ([0u8; 8], 0u32);
    if (drv.cuDeviceGetLuid)(luid.as_mut_ptr(), &mut mask, 0) != CUresult::CUDA_SUCCESS {
        return false;
    }
    luid[..4] == desc.AdapterLuid.LowPart.to_le_bytes() && luid[4..] == desc.AdapterLuid.HighPart.to_le_bytes()
}

/// Textura que o CUDA também enxerga.
struct Shared {
    ext: CUexternalMemory,
    mip: CUmipmappedArray,
    arr: CUarray,
}

unsafe fn share(tex: &ID3D11Texture2D, w: u32, rows: u32, ten_bit: bool) -> std::result::Result<Shared, String> {
    let drv = require_driver().map_err(|e| e.to_string())?;
    let handle = tex
        .cast::<IDXGIResource1>()
        .and_then(|r| r.CreateSharedHandle(None, (DXGI_SHARED_RESOURCE_READ | DXGI_SHARED_RESOURCE_WRITE).0, PCWSTR::null()))
        .map_err(|e| format!("compartilhar a textura: {}", e.message()))?;
    let bpp = if ten_bit { 2u64 } else { 1u64 };
    let hd = CUDA_EXTERNAL_MEMORY_HANDLE_DESC_st {
        type_: CUexternalMemoryHandleType::CU_EXTERNAL_MEMORY_HANDLE_TYPE_D3D11_RESOURCE,
        handle: CUDA_EXTERNAL_MEMORY_HANDLE_DESC_st__bindgen_ty_1 {
            win32: CUDA_EXTERNAL_MEMORY_HANDLE_DESC_st__bindgen_ty_1__bindgen_ty_1 { handle: handle.0, name: std::ptr::null() },
        },
        size: w as u64 * rows as u64 * bpp,
        // CUDA_EXTERNAL_MEMORY_DEDICATED: obrigatório para recurso do D3D11.
        flags: 1,
        reserved: [0; 16],
    };
    let mut ext: CUexternalMemory = std::ptr::null_mut();
    let r = (drv.cuImportExternalMemory)(&mut ext, &hd);
    let _ = CloseHandle(handle);
    if r != CUresult::CUDA_SUCCESS {
        return Err(format!("o CUDA não abriu a textura ({})", r.0));
    }
    let md = CUDA_EXTERNAL_MEMORY_MIPMAPPED_ARRAY_DESC_st {
        offset: 0,
        arrayDesc: CUDA_ARRAY3D_DESCRIPTOR_st {
            Width: w as usize,
            Height: rows as usize,
            Depth: 0,
            Format: if ten_bit { CUarray_format::CU_AD_FORMAT_UNSIGNED_INT16 } else { CUarray_format::CU_AD_FORMAT_UNSIGNED_INT8 },
            NumChannels: 1,
            Flags: 0,
        },
        numLevels: 1,
        reserved: [0; 16],
    };
    let mut mip: CUmipmappedArray = std::ptr::null_mut();
    let r = (drv.cuExternalMemoryGetMappedMipmappedArray)(&mut mip, ext, &md);
    if r != CUresult::CUDA_SUCCESS {
        let _ = (drv.cuDestroyExternalMemory)(ext);
        return Err(format!("o CUDA não mapeou a textura ({})", r.0));
    }
    let mut arr: CUarray = std::ptr::null_mut();
    let r = (drv.cuMipmappedArrayGetLevel)(&mut arr, mip, 0);
    if r != CUresult::CUDA_SUCCESS {
        let _ = (drv.cuMipmappedArrayDestroy)(mip);
        let _ = (drv.cuDestroyExternalMemory)(ext);
        return Err(format!("o CUDA não achou a textura ({})", r.0));
    }
    Ok(Shared { ext, mip, arr })
}

unsafe fn unshare(s: &Shared) {
    if let Ok(drv) = require_driver() {
        let _ = (drv.cuMipmappedArrayDestroy)(s.mip);
        let _ = (drv.cuDestroyExternalMemory)(s.ext);
    }
}

unsafe fn plane_texture(dev: &ID3D11Device, w: u32, rows: u32, ten_bit: bool, shared: bool) -> Result<(ID3D11Texture2D, ID3D11ShaderResourceView)> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: rows,
        MipLevels: 1,
        ArraySize: 1,
        Format: if ten_bit { DXGI_FORMAT_R16_UNORM } else { DXGI_FORMAT_R8_UNORM },
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
        MiscFlags: if shared { (D3D11_RESOURCE_MISC_SHARED.0 | D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0) as u32 } else { 0 },
        ..Default::default()
    };
    let mut tex = None;
    dev.CreateTexture2D(&desc, None, Some(&mut tex))?;
    let tex = tex.unwrap();
    let mut srv = None;
    dev.CreateShaderResourceView(&tex, None, Some(&mut srv))?;
    Ok((tex, srv.unwrap()))
}

pub struct Nvdec {
    api: &'static CuvidApi,
    ctx: CUcontext,
    parser: CUvideoparser,
    st: Box<State>,
    texs: Vec<(ID3D11Texture2D, ID3D11ShaderResourceView)>,
    shared: Vec<Shared>,
    pub w: u32,
    pub h: u32,
    /// O quadro vai direto da decodificação para a textura, sem passar pela CPU.
    pub direct: bool,
    /// Verdadeiro para decodificação 10 bits (`YUV444_16BIT` / `R16_UNORM`).
    pub ten_bit: bool,
}

impl Nvdec {
    /// Abre NVDEC para HEVC 4:4:4 de 8 bits (assinatura compatível com `capture/live.rs`).
    pub fn new(dev: &ID3D11Device, w: u32, h: u32) -> Result<Self> {
        Self::new_ex(dev, w, h, Codec::Hevc, false)
    }

    /// Abre NVDEC para HEVC ou AV1 4:4:4 em 8 bits ou 10 bits HDR10, com stream CUDA assíncrona dedicada.
    pub fn new_ex(dev: &ID3D11Device, w: u32, h: u32, codec: Codec, ten_bit: bool) -> Result<Self> {
        let api = require_cuvid().map_err(|e| cuda_err("abrir nvcuvid.dll", e))?;
        let drv = require_driver().map_err(|e| cuda_err("abrir nvcuda.dll", e))?;
        let scope = ContextScope::primary(0).map_err(|e| cuda_err("abrir a placa", e))?;
        let ctx = scope.context();

        // Cria stream dedicada não-bloqueante + evento leve sem temporização.
        let mut stream: CUstream = std::ptr::null_mut();
        let mut event: CUevent = std::ptr::null_mut();
        unsafe {
            if (drv.cuStreamCreate)(&mut stream, CU_STREAM_NON_BLOCKING) != CUresult::CUDA_SUCCESS {
                stream = std::ptr::null_mut();
            }
            if !stream.is_null() && (drv.cuEventCreate)(&mut event, CU_EVENT_DISABLE_TIMING) != CUresult::CUDA_SUCCESS {
                event = std::ptr::null_mut();
            }
        }

        let mut st = Box::new(State {
            api,
            dec: std::ptr::null_mut(),
            w,
            h,
            ten_bit,
            bytes_per_sample: if ten_bit { 2 } else { 1 },
            frame: Host::EMPTY,
            pitch: 0,
            fresh: false,
            failed: None,
            stream,
            event,
            gpu: Vec::new(),
            shown: 0,
        });
        unsafe {
            let mut pp: CUVIDPARSERPARAMS = std::mem::zeroed();
            pp.CodecType = cuvid_codec(codec);
            pp.ulMaxNumDecodeSurfaces = 1;
            pp.ulClockRate = 10_000_000;
            // Sem fila de exibição: o quadro sai na mesma chamada que o recebe.
            pp.ulMaxDisplayDelay = 0;
            pp.pUserData = &mut *st as *mut State as *mut c_void;
            pp.pfnSequenceCallback = Some(on_sequence);
            pp.pfnDecodePicture = Some(on_decode);
            pp.pfnDisplayPicture = Some(on_display);
            let mut parser: CUvideoparser = std::ptr::null_mut();
            if let Err(e) = ok("criar o analisador", (api.cuvidCreateVideoParser)(&mut parser, &mut pp)) {
                if !event.is_null() {
                    let _ = (drv.cuEventDestroy_v2)(event);
                }
                if !stream.is_null() {
                    let _ = (drv.cuStreamDestroy_v2)(stream);
                }
                return Err(e);
            }

            // Direto pela placa quando a janela está nela e o CUDA aceita a textura; senão, pela memória.
            let (mut texs, mut shared) = (Vec::new(), Vec::new());
            if same_gpu(dev) && std::env::var("PRISMA_NVDEC_CPU").as_deref() != Ok("1") {
                for _ in 0..2 {
                    let Ok((t, v)) = plane_texture(dev, w, h * 3, ten_bit, true) else { break };
                    match share(&t, w, h * 3, ten_bit) {
                        Ok(s) => {
                            texs.push((t, v));
                            shared.push(s);
                        }
                        Err(e) => {
                            eprintln!("4:4:4: {e}; o quadro passa pela memória");
                            break;
                        }
                    }
                }
                if shared.len() < 2 {
                    shared.iter().for_each(|s| unshare(s));
                    shared.clear();
                    texs.clear();
                }
            }
            if texs.is_empty() {
                match plane_texture(dev, w, h * 3, ten_bit, false) {
                    Ok(x) => texs.push(x),
                    Err(e) => {
                        let _ = (api.cuvidDestroyVideoParser)(parser);
                        if !event.is_null() {
                            let _ = (drv.cuEventDestroy_v2)(event);
                        }
                        if !stream.is_null() {
                            let _ = (drv.cuStreamDestroy_v2)(stream);
                        }
                        return Err(e);
                    }
                }
            }
            let direct = !shared.is_empty();
            st.gpu = shared.iter().map(|s| s.arr).collect();
            Ok(Self { api, ctx, parser, st, texs, shared, w, h, direct, ten_bit })
        }
    }

    /// Entrega um quadro do fluxo. `true` quando saiu uma imagem nova na textura.
    pub fn decode(&mut self, ctx: &ID3D11DeviceContext, data: &[u8], pts: i64) -> Result<bool> {
        let _scope = ContextScope::push(self.ctx).map_err(|e| cuda_err("usar a placa", e))?;
        unsafe {
            let mut pkt = CUVIDSOURCEDATAPACKET {
                flags: CUVID_PKT_ENDOFPICTURE | CUVID_PKT_TIMESTAMP,
                payload_size: data.len() as c_ulong,
                payload: data.as_ptr(),
                timestamp: pts,
            };
            ok("analisar", (self.api.cuvidParseVideoData)(self.parser, &mut pkt))?;
            if let Some(e) = self.st.failed.take() {
                return Err(Error::new(E_FAIL, format!("NVDEC: {e}")));
            }
            if !std::mem::take(&mut self.st.fresh) {
                return Ok(false);
            }
            if !self.direct {
                ctx.UpdateSubresource(&self.texs[0].0, 0, None, self.st.frame.ptr as *const c_void, self.st.pitch, 0);
            }
            Ok(true)
        }
    }
}

impl Nvdec {
    /// A textura com o quadro mais novo.
    pub fn srv(&self) -> &ID3D11ShaderResourceView {
        &self.texs[if self.direct { self.st.shown } else { 0 }].1
    }

    /// Y, U e V do último quadro neste ponto, lidos de volta da textura (para a bancada conferir a cor).
    #[cfg_attr(not(debug_assertions), allow(dead_code))]
    pub fn yuv_at(&self, dev: &ID3D11Device, ctx: &ID3D11DeviceContext, x: u32, y: u32) -> Result<[u8; 3]> {
        let tex = &self.texs[if self.direct { self.st.shown } else { 0 }].0;
        unsafe {
            let td = D3D11_TEXTURE2D_DESC {
                Width: 1,
                Height: 1,
                MipLevels: 1,
                ArraySize: 1,
                Format: if self.ten_bit { DXGI_FORMAT_R16_UNORM } else { DXGI_FORMAT_R8_UNORM },
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_STAGING,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                ..Default::default()
            };
            let mut out = [0u8; 3];
            for (k, o) in out.iter_mut().enumerate() {
                let mut st = None;
                dev.CreateTexture2D(&td, None, Some(&mut st))?;
                let st = st.unwrap();
                let row = y + k as u32 * self.h;
                let bx = D3D11_BOX { left: x, top: row, front: 0, right: x + 1, bottom: row + 1, back: 1 };
                ctx.CopySubresourceRegion(&st, 0, 0, 0, 0, tex, 0, Some(&bx));
                let mut m = D3D11_MAPPED_SUBRESOURCE::default();
                ctx.Map(&st, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
                *o = if self.ten_bit { (*(m.pData as *const u16) >> 8) as u8 } else { *(m.pData as *const u8) };
                ctx.Unmap(&st, 0);
            }
            Ok(out)
        }
    }
}

impl Drop for Nvdec {
    fn drop(&mut self) {
        let _scope = ContextScope::push(self.ctx);
        unsafe {
            let _ = (self.api.cuvidDestroyVideoParser)(self.parser);
            if !self.st.dec.is_null() {
                let _ = (self.api.cuvidDestroyDecoder)(self.st.dec);
            }
            if let Ok(drv) = require_driver() {
                if !self.st.event.is_null() {
                    let _ = (drv.cuEventDestroy_v2)(self.st.event);
                }
                if !self.st.stream.is_null() {
                    let _ = (drv.cuStreamDestroy_v2)(self.st.stream);
                }
            }
            self.st.frame.free();
            self.shared.iter().for_each(|s| unshare(s));
        }
    }
}

/// 8 bits BT.709 (faixa limitada) para RGB.
const PS_444: &str = r#"
Texture2D tex : register(t0);
SamplerState smp : register(s0);
cbuffer C : register(b0) { float h; };
float plane(float2 t, float k) {
    float v = clamp(t.y, 0.5 / h, 1 - 0.5 / h);
    return tex.Sample(smp, float2(t.x, (k + v) / 3)).r;
}
float4 main(float4 p : SV_Position, float2 t : T) : SV_Target {
    float y = (plane(t, 0) * 255 - 16) / 219;
    float u = (plane(t, 1) * 255 - 128) / 224;
    float v = (plane(t, 2) * 255 - 128) / 224;
    return float4(saturate(float3(y + 1.5748 * v, y - 0.1873 * u - 0.4681 * v, y + 1.8556 * u)), 1);
}
"#;

/// 10 bits SDR BT.709 (faixa limitada em `R16_UNORM` MSB-alinhado pelo NVDEC) para RGB.
const PS_444_10: &str = r#"
Texture2D tex : register(t0);
SamplerState smp : register(s0);
cbuffer C : register(b0) { float h; };
float plane(float2 t, float k) {
    float v = clamp(t.y, 0.5 / h, 1 - 0.5 / h);
    return tex.Sample(smp, float2(t.x, (k + v) / 3)).r * (65535.0 / 64.0);
}
float4 main(float4 p : SV_Position, float2 t : T) : SV_Target {
    float y = (plane(t, 0) - 64.0) / 876.0;
    float u = (plane(t, 1) - 512.0) / 896.0;
    float v = (plane(t, 2) - 512.0) / 896.0;
    return float4(saturate(float3(y + 1.5748 * v, y - 0.1873 * u - 0.4681 * v, y + 1.8556 * u)), 1);
}
"#;

/// 10 bits HDR10 BT.2020 não-constante (PQ em faixa limitada, `R16_UNORM` MSB-alinhado) para R'G'B' PQ.
const PS_444_HDR10: &str = r#"
Texture2D tex : register(t0);
SamplerState smp : register(s0);
cbuffer C : register(b0) { float h; };
float plane(float2 t, float k) {
    float v = clamp(t.y, 0.5 / h, 1 - 0.5 / h);
    return tex.Sample(smp, float2(t.x, (k + v) / 3)).r * (65535.0 / 64.0);
}
float4 main(float4 p : SV_Position, float2 t : T) : SV_Target {
    float y = (plane(t, 0) - 64.0) / 876.0;
    float u = (plane(t, 1) - 512.0) / 896.0;
    float v = (plane(t, 2) - 512.0) / 896.0;
    return float4(saturate(float3(y + 1.4746 * v, y - 0.164553 * u - 0.571353 * v, y + 1.8814 * u)), 1);
}
"#;

/// Desenha o quadro 4:4:4 (8 bits ou 10 bits HDR10) na janela, encaixado com faixas pretas e cache de RTV.
pub struct Draw444 {
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    smp: ID3D11SamplerState,
    cb: ID3D11Buffer,
    rtv_cache: RefCell<Option<(usize, ID3D11RenderTargetView)>>,
}

impl Draw444 {
    /// Construtor completo: suporta 8 bits SDR, 10 bits SDR BT.709 e 10 bits HDR10 BT.2020 PQ.
    pub fn new_ex(dev: &ID3D11Device, h: u32, hdr10: bool, ten_bit: bool) -> Result<Self> {
        unsafe {
            let shader = match (hdr10, ten_bit) {
                (true, _) => PS_444_HDR10,
                (false, true) => PS_444_10,
                (false, false) => PS_444,
            };
            let vb = compile(VS, s!("vs_5_0"))?;
            let pb = compile(shader, s!("ps_5_0"))?;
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
            let data = [h as f32, 0.0, 0.0, 0.0f32];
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
                smp: smp.unwrap(),
                cb: cb.unwrap(),
                rtv_cache: RefCell::new(None),
            })
        }
    }

    /// Solta o RTV em cache (obrigatório antes de `IDXGISwapChain::ResizeBuffers`).
    pub fn clear_rtv_cache(&self) {
        *self.rtv_cache.borrow_mut() = None;
    }

    pub fn draw(&self, dev: &ID3D11Device, ctx: &ID3D11DeviceContext, src: &Nvdec, target: &ID3D11Texture2D, ow: u32, oh: u32) -> Result<()> {
        unsafe {
            let key = target.as_raw() as usize;
            let rtv = {
                let mut cache = self.rtv_cache.borrow_mut();
                match &*cache {
                    Some((k, v)) if *k == key => v.clone(),
                    _ => {
                        let mut v = None;
                        dev.CreateRenderTargetView(target, None, Some(&mut v))?;
                        let v = v.unwrap();
                        *cache = Some((key, v.clone()));
                        v
                    }
                }
            };
            ctx.ClearRenderTargetView(&rtv, &[0.0, 0.0, 0.0, 1.0]);
            let r = fit(src.w, src.h, ow, oh);
            let vp = D3D11_VIEWPORT {
                TopLeftX: r.left as f32,
                TopLeftY: r.top as f32,
                Width: (r.right - r.left) as f32,
                Height: (r.bottom - r.top) as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };
            ctx.OMSetRenderTargets(Some(&[Some(rtv)]), None);
            ctx.RSSetViewports(Some(&[vp]));
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.IASetInputLayout(None);
            ctx.VSSetShader(&self.vs, None);
            ctx.PSSetShader(&self.ps, None);
            ctx.PSSetShaderResources(0, Some(&[Some(src.srv().clone())]));
            ctx.PSSetSamplers(0, Some(&[Some(self.smp.clone())]));
            ctx.PSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));
            ctx.Draw(3, 0);
            ctx.PSSetShaderResources(0, Some(&[None]));
            ctx.OMSetRenderTargets(None, None);
            Ok(())
        }
    }
}

/// Retângulo do vídeo `iw`×`ih` encaixado em `ow`×`oh`, centralizado.
pub fn fit(iw: u32, ih: u32, ow: u32, oh: u32) -> RECT {
    let scale = (ow as f64 / iw as f64).min(oh as f64 / ih as f64);
    let (dw, dh) = ((iw as f64 * scale).round() as i32, (ih as f64 * scale).round() as i32);
    let (x, y) = ((ow as i32 - dw) / 2, (oh as i32 - dh) / 2);
    RECT { left: x, top: y, right: x + dw, bottom: y + dh }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Monta um SPS HEVC sintético mínimo (Annex-B) com `chroma_format_idc` e `bit_depth` dados.
    fn synthetic_hevc_sps(chroma_idc: u32, bit_depth: u8, hdr_pq: bool) -> Vec<u8> {
        struct BitWriter {
            bytes: Vec<u8>,
            cur: u8,
            bits: u8,
        }
        impl BitWriter {
            fn push_bits(&mut self, val: u32, n: usize) {
                for i in (0..n).rev() {
                    self.cur = (self.cur << 1) | (((val >> i) & 1) as u8);
                    self.bits += 1;
                    if self.bits == 8 {
                        self.bytes.push(self.cur);
                        self.cur = 0;
                        self.bits = 0;
                    }
                }
            }
            fn push_ue(&mut self, val: u32) {
                let v = val + 1;
                let len = 32 - v.leading_zeros() as usize;
                for _ in 0..(len - 1) {
                    self.push_bits(0, 1);
                }
                self.push_bits(v, len);
            }
            fn finish(mut self) -> Vec<u8> {
                if self.bits > 0 {
                    self.bytes.push(self.cur << (8 - self.bits));
                }
                self.bytes
            }
        }
        let mut bw = BitWriter { bytes: Vec::new(), cur: 0, bits: 0 };
        bw.push_bits(0, 4); // vps_id
        bw.push_bits(0, 3); // max_sub_layers_m1
        bw.push_bits(1, 1); // temporal_nesting
        // 12 bytes of profile_tier_level (96 bits)
        for _ in 0..12 {
            bw.push_bits(0, 8);
        }
        bw.push_ue(0); // sps_id
        bw.push_ue(chroma_idc);
        if chroma_idc == 3 {
            bw.push_bits(0, 1); // separate_colour_plane_flag
        }
        bw.push_ue(1920);
        bw.push_ue(1080);
        bw.push_bits(0, 1); // conformance_window_flag
        bw.push_ue((bit_depth - 8) as u32);
        bw.push_ue((bit_depth - 8) as u32);
        if hdr_pq {
            // Desloca 3 bits para provar que a detecção VUI funciona fora de fronteira de byte.
            bw.push_bits(0b010, 3);
            bw.push_bits(1, 1); // colour_description_present_flag
            bw.push_bits(9, 8); // BT.2020 primaries
            bw.push_bits(16, 8); // PQ ST.2084 transfer
            bw.push_bits(9, 8); // BT.2020 NCL matrix
        }
        let rbsp = bw.finish();
        let mut nal = vec![0, 0, 0, 1, 33 << 1, 1];
        nal.extend_from_slice(&rbsp);
        nal
    }

    #[test]
    fn parses_hevc_sps_10bit_444_hdr_and_8bit_420() {
        let sps_hdr444 = synthetic_hevc_sps(3, 10, true);
        let info = parse_hevc_sps_info(&sps_hdr444).expect("deve ler SPS HEVC 10-bit 4:4:4");
        assert_eq!(info, BitstreamInfo { bit_depth: 10, chroma_444: true, hdr_pq: true });

        let sps_sdr420 = synthetic_hevc_sps(1, 8, false);
        let info2 = parse_hevc_sps_info(&sps_sdr420).expect("deve ler SPS HEVC 8-bit 4:2:0");
        assert_eq!(info2, BitstreamInfo { bit_depth: 8, chroma_444: false, hdr_pq: false });
    }

    #[test]
    fn parses_av1_seq_hdr_10bit_444_hdr_and_8bit_420() {
        // Monta OBU_SEQUENCE_HEADER (tipo 1, has_size=1) mínimo com reduced_still_picture_header=1.
        fn synth_av1_obu(profile: u32, high_bd: bool, hdr_pq: bool) -> Vec<u8> {
            let mut bits = Vec::new();
            let push = |v: &mut Vec<u8>, val: u32, n: usize| {
                for i in (0..n).rev() {
                    v.push(((val >> i) & 1) as u8);
                }
            };
            push(&mut bits, profile, 3);
            push(&mut bits, 1, 1); // still_picture
            push(&mut bits, 1, 1); // reduced_still_picture_header
            push(&mut bits, 8, 5); // seq_level_idx[0]
            push(&mut bits, 10, 4); // frame_width_bits_minus_1 = 10 -> 11 bits
            push(&mut bits, 10, 4); // frame_height_bits_minus_1 = 10 -> 11 bits
            push(&mut bits, 1919, 11);
            push(&mut bits, 1079, 11);
            push(&mut bits, 0, 3); // use_128x128, filter_intra, intra_edge
            push(&mut bits, 0, 3); // superres, cdef, restoration
            // color_config()
            push(&mut bits, u32::from(high_bd), 1);
            if profile != 1 {
                push(&mut bits, 0, 1); // mono_chrome
            }
            push(&mut bits, u32::from(hdr_pq), 1); // color_description_present_flag
            if hdr_pq {
                push(&mut bits, 9, 8); // BT.2020
                push(&mut bits, 16, 8); // SMPTE ST 2084 PQ
                push(&mut bits, 9, 8); // BT.2020 NCL
            }
            while bits.len() % 8 != 0 {
                bits.push(0);
            }
            let payload: Vec<u8> = bits.chunks(8).map(|c| c.iter().fold(0u8, |a, &b| (a << 1) | b)).collect();
            let mut obu = vec![(1u8 << 3) | 0x02, payload.len() as u8];
            obu.extend_from_slice(&payload);
            obu
        }

        let hdr444 = synth_av1_obu(1, true, true);
        assert_eq!(
            parse_av1_seq_hdr_info(&hdr444),
            Some(BitstreamInfo { bit_depth: 10, chroma_444: true, hdr_pq: true })
        );

        let sdr420 = synth_av1_obu(0, false, false);
        assert_eq!(
            parse_av1_seq_hdr_info(&sdr420),
            Some(BitstreamInfo { bit_depth: 8, chroma_444: false, hdr_pq: false })
        );

        // Fluxo live real (`reduced_still_picture_header=0`) com `timing_info` + `uvlc()` + `decoder_model_info`.
        let mut bits = Vec::new();
        let push = |v: &mut Vec<u8>, val: u32, n: usize| {
            for i in (0..n).rev() {
                v.push(((val >> i) & 1) as u8);
            }
        };
        push(&mut bits, 1, 3); // profile 1 (4:4:4)
        push(&mut bits, 0, 1); // still_picture = 0
        push(&mut bits, 0, 1); // reduced_still_picture_header = 0
        push(&mut bits, 1, 1); // timing_info_present_flag = 1
        push(&mut bits, 1, 32); // num_units_in_display_tick
        push(&mut bits, 60, 32); // time_scale
        push(&mut bits, 1, 1); // equal_picture_interval = 1
        push(&mut bits, 0b010, 3); // uvlc(1) -> 1 zero + 1 + 0
        push(&mut bits, 1, 1); // decoder_model_info_present_flag = 1
        push(&mut bits, 9, 5); // buffer_delay_length_minus_1 = 9 -> 10 bits
        push(&mut bits, 1, 32); // num_units_in_decoding_tick
        push(&mut bits, 0, 5); // buffer_removal_time_length_minus_1
        push(&mut bits, 0, 5); // frame_presentation_time_length_minus_1
        push(&mut bits, 0, 1); // initial_display_delay_present_flag = 0
        push(&mut bits, 0, 5); // operating_points_cnt_minus_1 = 0 (1 op)
        push(&mut bits, 0, 12); // operating_point_idc
        push(&mut bits, 8, 5); // seq_level_idx > 7
        push(&mut bits, 0, 1); // seq_tier
        push(&mut bits, 1, 1); // decoder_model_present_for_this_op[0] = 1
        push(&mut bits, 0, 21); // operating_parameters_info: 2*10 + 1 bits
        push(&mut bits, 10, 4); // fw_bits_m1
        push(&mut bits, 10, 4); // fh_bits_m1
        push(&mut bits, 1919, 11);
        push(&mut bits, 1079, 11);
        push(&mut bits, 0, 1); // frame_id_numbers_present_flag = 0
        push(&mut bits, 0, 3); // use_128x128, filter_intra, intra_edge
        push(&mut bits, 0, 4); // inter_intra, masked_compound, warped, dual_filter
        push(&mut bits, 0, 1); // enable_order_hint = 0
        push(&mut bits, 1, 1); // seq_choose_screen_content_tools = 1
        push(&mut bits, 1, 1); // seq_choose_integer_mv = 1
        push(&mut bits, 0, 3); // superres, cdef, restoration
        // color_config()
        push(&mut bits, 1, 1); // high_bitdepth = 1 -> 10-bit
        push(&mut bits, 1, 1); // color_description_present_flag = 1
        push(&mut bits, 9, 8); // BT.2020
        push(&mut bits, 16, 8); // PQ
        push(&mut bits, 9, 8); // BT.2020 NCL
        while bits.len() % 8 != 0 {
            bits.push(0);
        }
        let payload: Vec<u8> = bits.chunks(8).map(|c| c.iter().fold(0u8, |a, &b| (a << 1) | b)).collect();
        let mut live_obu = vec![(1u8 << 3) | 0x02, payload.len() as u8];
        live_obu.extend_from_slice(&payload);
        assert_eq!(
            parse_av1_seq_hdr_info(&live_obu),
            Some(BitstreamInfo { bit_depth: 10, chroma_444: true, hdr_pq: true })
        );
    }
}

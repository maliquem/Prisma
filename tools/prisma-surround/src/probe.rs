//! Strictly silent, read-only live hardware probe (`--probe`):
//! 1. Active WASAPI Render & Capture endpoints (mix format, device format, default/min periods)
//! 2. Dedicated VB-CABLE detection & channel/sample-rate audit (`CABLE Input` / `CABLE Output`)
//! 3. CTA-861 EDID Short Audio Descriptors & Speaker Allocation from `HKLM\...\Enum\DISPLAY`
//! 4. `ffmpeg.exe` & encoder (`dca`, `eac3`, `ac3`) discovery
//! 5. WASAPI Exclusive `IsFormatSupported` + silent `Initialize` (never `Start()`!) buffer-latency matrix
//!    handling `AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED` (0x88890019) via the official MSDN alignment dance.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use windows::Win32::Devices::FunctionDiscovery::{
    PKEY_Device_EnumeratorName, PKEY_Device_FriendlyName,
};
use windows::Win32::Foundation::{ERROR_NO_MORE_ITEMS, PROPERTYKEY};
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::KernelStreaming::WAVE_FORMAT_EXTENSIBLE;
use windows::Win32::System::Com::*;
use windows::Win32::System::Registry::*;
use windows::core::{GUID, HSTRING, HRESULT, PCWSTR, PWSTR};

use crate::ffmpeg_enc;

pub const SUBTYPE_PCM: GUID =
    GUID::from_values(0x00000001, 0x0000, 0x0010, [0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71]);
pub const SUBTYPE_IEEE_FLOAT: GUID =
    GUID::from_values(0x00000003, 0x0000, 0x0010, [0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71]);
pub const SUBTYPE_IEC61937_AC3: GUID =
    GUID::from_values(0x00000092, 0x0000, 0x0010, [0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71]);
pub const SUBTYPE_IEC61937_DTS: GUID =
    GUID::from_values(0x00000008, 0x0000, 0x0010, [0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71]);
pub const SUBTYPE_IEC61937_EAC3: GUID =
    GUID::from_values(0x0000000a, 0x0cea, 0x0010, [0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71]);
pub const SUBTYPE_IEC61937_DTS_HD: GUID =
    GUID::from_values(0x0000000b, 0x0cea, 0x0010, [0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71]);
pub const SUBTYPE_IEC61937_DOLBY_MLP: GUID =
    GUID::from_values(0x0000000c, 0x0cea, 0x0010, [0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71]);

const MMDEV_RENDER_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render";
const MMDEV_CAPTURE_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Capture";

/// Construct an exact `WAVEFORMATEXTENSIBLE` (`cbSize = 22`).
pub fn make_wfext(
    channels: u16,
    sample_rate: u32,
    bits_per_sample: u16,
    valid_bits: u16,
    channel_mask: u32,
    subformat: GUID,
) -> WAVEFORMATEXTENSIBLE {
    let block_align = channels * (bits_per_sample / 8);
    let avg_bytes_per_sec = sample_rate * block_align as u32;
    WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_EXTENSIBLE as u16,
            nChannels: channels,
            nSamplesPerSec: sample_rate,
            nAvgBytesPerSec: avg_bytes_per_sec,
            nBlockAlign: block_align,
            wBitsPerSample: bits_per_sample,
            cbSize: 22,
        },
        Samples: WAVEFORMATEXTENSIBLE_0 {
            wValidBitsPerSample: valid_bits,
        },
        dwChannelMask: channel_mask,
        SubFormat: subformat,
    }
}

pub fn subformat_name(guid: &GUID) -> &'static str {
    if *guid == SUBTYPE_PCM {
        "PCM"
    } else if *guid == SUBTYPE_IEEE_FLOAT {
        "IEEE_FLOAT"
    } else if *guid == SUBTYPE_IEC61937_AC3 {
        "IEC61937_DOLBY_DIGITAL (AC-3)"
    } else if *guid == SUBTYPE_IEC61937_DTS {
        "IEC61937_DTS"
    } else if *guid == SUBTYPE_IEC61937_EAC3 {
        "IEC61937_DOLBY_DIGITAL_PLUS (E-AC-3)"
    } else if *guid == SUBTYPE_IEC61937_DTS_HD {
        "IEC61937_DTS_HD"
    } else if *guid == SUBTYPE_IEC61937_DOLBY_MLP {
        "IEC61937_DOLBY_MLP (TrueHD/MAT)"
    } else {
        "OTHER"
    }
}

pub fn format_guid(g: &GUID) -> String {
    format!(
        "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        g.data1,
        g.data2,
        g.data3,
        g.data4[0],
        g.data4[1],
        g.data4[2],
        g.data4[3],
        g.data4[4],
        g.data4[5],
        g.data4[6],
        g.data4[7],
    )
}

#[derive(Debug, Clone)]
pub struct MixFormatInfo {
    pub channels: u16,
    pub sample_rate: u32,
    pub bits_per_sample: u16,
    pub valid_bits: u16,
    pub channel_mask: u32,
    pub subformat_label: String,
}

#[derive(Debug, Clone)]
pub struct EndpointSummary {
    pub id: String,
    pub name: String,
    pub bus: String,
    pub is_default_console: bool,
    pub is_default_multimedia: bool,
    pub mix: Option<MixFormatInfo>,
    pub device_fmt: Option<String>,
    pub default_period_ms: f64,
    pub min_period_ms: f64,
}

#[derive(Debug, Clone)]
struct ProbeCase {
    label: &'static str,
    channels: u16,
    sample_rate: u32,
    bits: u16,
    valid_bits: u16,
    mask: u32,
    subformat: GUID,
}

#[derive(Debug, Clone)]
pub struct FormatProbeResult {
    pub label: &'static str,
    pub supported: bool,
    pub support_hr: HRESULT,
    pub init_ok: bool,
    pub aligned_retry: bool,
    pub init_hr: Option<HRESULT>,
    pub buffer_frames: Option<u32>,
    pub buffer_ms: Option<f64>,
    pub stream_latency_ms: Option<f64>,
}

fn probe_matrix() -> Vec<ProbeCase> {
    vec![
        // IEC 61937 AC-3
        ProbeCase {
            label: "IEC61937_AC3        2ch 48kHz  16b mask=0x003",
            channels: 2,
            sample_rate: 48_000,
            bits: 16,
            valid_bits: 16,
            mask: 0x0003,
            subformat: SUBTYPE_IEC61937_AC3,
        },
        ProbeCase {
            label: "IEC61937_AC3        2ch 48kHz  16b mask=0x03F",
            channels: 2,
            sample_rate: 48_000,
            bits: 16,
            valid_bits: 16,
            mask: 0x003F,
            subformat: SUBTYPE_IEC61937_AC3,
        },
        // IEC 61937 DTS
        ProbeCase {
            label: "IEC61937_DTS        2ch 48kHz  16b mask=0x003",
            channels: 2,
            sample_rate: 48_000,
            bits: 16,
            valid_bits: 16,
            mask: 0x0003,
            subformat: SUBTYPE_IEC61937_DTS,
        },
        ProbeCase {
            label: "IEC61937_DTS        2ch 48kHz  16b mask=0x03F",
            channels: 2,
            sample_rate: 48_000,
            bits: 16,
            valid_bits: 16,
            mask: 0x003F,
            subformat: SUBTYPE_IEC61937_DTS,
        },
        // IEC 61937 E-AC-3 (192 kHz HBR + 48 kHz variant)
        ProbeCase {
            label: "IEC61937_EAC3_HBR   2ch 192kHz 16b mask=0x003",
            channels: 2,
            sample_rate: 192_000,
            bits: 16,
            valid_bits: 16,
            mask: 0x0003,
            subformat: SUBTYPE_IEC61937_EAC3,
        },
        ProbeCase {
            label: "IEC61937_EAC3_HBR   2ch 192kHz 16b mask=0x03F",
            channels: 2,
            sample_rate: 192_000,
            bits: 16,
            valid_bits: 16,
            mask: 0x003F,
            subformat: SUBTYPE_IEC61937_EAC3,
        },
        ProbeCase {
            label: "IEC61937_EAC3_48K   2ch 48kHz  16b mask=0x003",
            channels: 2,
            sample_rate: 48_000,
            bits: 16,
            valid_bits: 16,
            mask: 0x0003,
            subformat: SUBTYPE_IEC61937_EAC3,
        },
        // IEC 61937 Dolby MLP (TrueHD / MAT)
        ProbeCase {
            label: "IEC61937_DOLBY_MLP  8ch 192kHz 16b mask=0x63F",
            channels: 8,
            sample_rate: 192_000,
            bits: 16,
            valid_bits: 16,
            mask: 0x063F,
            subformat: SUBTYPE_IEC61937_DOLBY_MLP,
        },
        // IEC 61937 DTS-HD
        ProbeCase {
            label: "IEC61937_DTS_HD     8ch 192kHz 16b mask=0x63F",
            channels: 8,
            sample_rate: 192_000,
            bits: 16,
            valid_bits: 16,
            mask: 0x063F,
            subformat: SUBTYPE_IEC61937_DTS_HD,
        },
        ProbeCase {
            label: "IEC61937_DTS_HD     2ch 192kHz 16b mask=0x003",
            channels: 2,
            sample_rate: 192_000,
            bits: 16,
            valid_bits: 16,
            mask: 0x0003,
            subformat: SUBTYPE_IEC61937_DTS_HD,
        },
        // Raw LPCM 2ch / 6ch / 8ch @ 48 kHz (16-bit & 24-in-32)
        ProbeCase {
            label: "LPCM_PCM            2ch 48kHz  16b mask=0x003",
            channels: 2,
            sample_rate: 48_000,
            bits: 16,
            valid_bits: 16,
            mask: 0x0003,
            subformat: SUBTYPE_PCM,
        },
        ProbeCase {
            label: "LPCM_PCM            2ch 48kHz  24/32 mask=0x003",
            channels: 2,
            sample_rate: 48_000,
            bits: 32,
            valid_bits: 24,
            mask: 0x0003,
            subformat: SUBTYPE_PCM,
        },
        ProbeCase {
            label: "LPCM_PCM            6ch 48kHz  16b mask=0x03F",
            channels: 6,
            sample_rate: 48_000,
            bits: 16,
            valid_bits: 16,
            mask: 0x003F,
            subformat: SUBTYPE_PCM,
        },
        ProbeCase {
            label: "LPCM_PCM            6ch 48kHz  24/32 mask=0x03F",
            channels: 6,
            sample_rate: 48_000,
            bits: 32,
            valid_bits: 24,
            mask: 0x003F,
            subformat: SUBTYPE_PCM,
        },
        ProbeCase {
            label: "LPCM_PCM            8ch 48kHz  16b mask=0x63F",
            channels: 8,
            sample_rate: 48_000,
            bits: 16,
            valid_bits: 16,
            mask: 0x063F,
            subformat: SUBTYPE_PCM,
        },
        ProbeCase {
            label: "LPCM_PCM            8ch 48kHz  24/32 mask=0x63F",
            channels: 8,
            sample_rate: 48_000,
            bits: 32,
            valid_bits: 24,
            mask: 0x063F,
            subformat: SUBTYPE_PCM,
        },
    ]
}

unsafe fn device_id(dev: &IMMDevice) -> Option<String> {
    let raw = unsafe { dev.GetId() }.ok()?;
    let s = unsafe { raw.to_string() }.ok();
    unsafe { CoTaskMemFree(Some(raw.0 as *const _)) };
    s
}

unsafe fn device_prop(dev: &IMMDevice, key: &PROPERTYKEY) -> String {
    unsafe { dev.OpenPropertyStore(STGM_READ) }
        .and_then(|store| unsafe { store.GetValue(key) })
        .map(|val| val.to_string())
        .unwrap_or_default()
}

pub unsafe fn device_friendly_name(dev: &IMMDevice) -> String {
    unsafe { device_prop(dev, &PKEY_Device_FriendlyName) }
}

unsafe fn device_bus(dev: &IMMDevice) -> String {
    unsafe { device_prop(dev, &PKEY_Device_EnumeratorName) }
}

fn reg_get_bytes(root: HKEY, subkey: &str, value_name: &str) -> Option<Vec<u8>> {
    let key_h = HSTRING::from(subkey);
    let val_h = HSTRING::from(value_name);
    let val_ptr = if value_name.is_empty() {
        PCWSTR::null()
    } else {
        PCWSTR(val_h.as_ptr())
    };
    let mut ty = REG_VALUE_TYPE(0);
    let mut len = 0u32;
    unsafe {
        if RegGetValueW(
            root,
            &key_h,
            val_ptr,
            RRF_RT_ANY,
            Some(&mut ty),
            None,
            Some(&mut len),
        )
        .is_err()
            || len == 0
        {
            return None;
        }
        let mut buf = vec![0u8; len as usize];
        RegGetValueW(
            root,
            &key_h,
            val_ptr,
            RRF_RT_ANY,
            Some(&mut ty),
            Some(buf.as_mut_ptr() as *mut _),
            Some(&mut len),
        )
        .ok()
        .ok()?;
        buf.truncate(len as usize);
        Some(buf)
    }
}

fn reg_enum_subkeys(root: HKEY, subkey: &str) -> Vec<String> {
    let key_h = HSTRING::from(subkey);
    let mut hkey = HKEY::default();
    if unsafe { RegOpenKeyExW(root, &key_h, Some(0), KEY_READ, &mut hkey) }.is_err() {
        return Vec::new();
    }
    let mut result = Vec::new();
    let mut idx = 0u32;
    let mut name_buf = [0u16; 260];
    loop {
        let mut name_len = name_buf.len() as u32;
        let err = unsafe {
            RegEnumKeyExW(
                hkey,
                idx,
                Some(PWSTR(name_buf.as_mut_ptr())),
                &mut name_len,
                None,
                None,
                None,
                None,
            )
        };
        if err == ERROR_NO_MORE_ITEMS {
            break;
        }
        if err.is_ok() {
            result.push(String::from_utf16_lossy(&name_buf[..name_len as usize]));
        } else {
            break;
        }
        idx += 1;
    }
    let _ = unsafe { RegCloseKey(hkey) };
    result
}

fn endpoint_guid_tail(id: &str) -> &str {
    id.rsplit('.').next().unwrap_or(id)
}

/// Read `PKEY_AudioEngine_DeviceFormat` (`{f19f064d-082c-4e27-bc73-6882a1bb8e4c},0`) from registry.
fn read_registry_device_format(id: &str, is_render: bool) -> Option<String> {
    let base = if is_render {
        MMDEV_RENDER_KEY
    } else {
        MMDEV_CAPTURE_KEY
    };
    let path = format!(r"{base}\{}\Properties", endpoint_guid_tail(id));
    let b = reg_get_bytes(
        HKEY_LOCAL_MACHINE,
        &path,
        "{f19f064d-082c-4e27-bc73-6882a1bb8e4c},0",
    )?;
    let w = b.get(8..)?;
    if w.len() < 16 {
        return None;
    }
    let u16at = |o: usize| u16::from_le_bytes([w[o], w[o + 1]]);
    let tag = u16at(0);
    let ch = u16at(2);
    let rate = u32::from_le_bytes(w[4..8].try_into().ok()?);
    let bits = u16at(14);
    let (mask, label) = if tag == 0xFFFE && w.len() >= 40 {
        let mask = u32::from_le_bytes(w[20..24].try_into().ok()?);
        let d1 = u32::from_le_bytes(w[24..28].try_into().ok()?);
        let d2 = u16::from_le_bytes(w[28..30].try_into().ok()?);
        let d3 = u16::from_le_bytes(w[30..32].try_into().ok()?);
        let d4: [u8; 8] = w[32..40].try_into().ok()?;
        let g = GUID::from_values(d1, d2, d3, d4);
        let n = subformat_name(&g);
        let lbl = if n == "OTHER" {
            format!("GUID({})", format_guid(&g))
        } else {
            n.to_string()
        };
        (Some(mask), lbl)
    } else {
        let lbl = match tag {
            1 => "PCM".to_string(),
            3 => "IEEE_FLOAT".to_string(),
            t => format!("tag=0x{t:04X}"),
        };
        (None, lbl)
    };
    match mask {
        Some(m) => Some(format!("{label}, {ch}ch, {rate} Hz, {bits}-bit, mask=0x{m:X}")),
        None => Some(format!("{label}, {ch}ch, {rate} Hz, {bits}-bit")),
    }
}

unsafe fn parse_mix_format(ptr: *const WAVEFORMATEX) -> MixFormatInfo {
    let wf = unsafe { *ptr };
    if wf.wFormatTag as u32 == WAVE_FORMAT_EXTENSIBLE && wf.cbSize >= 22 {
        let ext = unsafe { *(ptr as *const WAVEFORMATEXTENSIBLE) };
        let valid = unsafe { ext.Samples.wValidBitsPerSample };
        let g = ext.SubFormat;
        let lbl = subformat_name(&g);
        let subformat_label = if lbl == "OTHER" {
            format_guid(&g)
        } else {
            lbl.to_string()
        };
        MixFormatInfo {
            channels: wf.nChannels,
            sample_rate: wf.nSamplesPerSec,
            bits_per_sample: wf.wBitsPerSample,
            valid_bits: valid,
            channel_mask: ext.dwChannelMask,
            subformat_label,
        }
    } else {
        let subformat_label = match wf.wFormatTag {
            1 => "PCM".to_string(),
            3 => "IEEE_FLOAT".to_string(),
            t => format!("tag=0x{t:04X}"),
        };
        MixFormatInfo {
            channels: wf.nChannels,
            sample_rate: wf.nSamplesPerSec,
            bits_per_sample: wf.wBitsPerSample,
            valid_bits: wf.wBitsPerSample,
            channel_mask: 0,
            subformat_label,
        }
    }
}

unsafe fn enumerate_endpoints(
    en: &IMMDeviceEnumerator,
    flow: EDataFlow,
) -> windows::core::Result<Vec<(IMMDevice, EndpointSummary)>> {
    let is_render = flow == eRender;
    let def_console = unsafe { en.GetDefaultAudioEndpoint(flow, eConsole) }
        .ok()
        .and_then(|d| unsafe { device_id(&d) });
    let def_media = unsafe { en.GetDefaultAudioEndpoint(flow, eMultimedia) }
        .ok()
        .and_then(|d| unsafe { device_id(&d) });

    let coll = unsafe { en.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) }?;
    let count = unsafe { coll.GetCount() }?;
    let mut out = Vec::with_capacity(count as usize);

    for i in 0..count {
        let dev = unsafe { coll.Item(i) }?;
        let id = unsafe { device_id(&dev) }.unwrap_or_default();
        let name = unsafe { device_friendly_name(&dev) };
        let bus = unsafe { device_bus(&dev) };

        let (mix, default_period_ms, min_period_ms) =
            match unsafe { dev.Activate::<IAudioClient>(CLSCTX_ALL, None) } {
                Ok(client) => {
                    let mix = unsafe { client.GetMixFormat() }.ok().map(|ptr| {
                        let info = unsafe { parse_mix_format(ptr) };
                        unsafe { CoTaskMemFree(Some(ptr as *const _)) };
                        info
                    });
                    let (mut def_hns, mut min_hns) = (0i64, 0i64);
                    let _ = unsafe { client.GetDevicePeriod(Some(&mut def_hns), Some(&mut min_hns)) };
                    (mix, def_hns as f64 / 10_000.0, min_hns as f64 / 10_000.0)
                }
                Err(_) => (None, 0.0, 0.0),
            };

        let device_fmt = read_registry_device_format(&id, is_render);
        let summary = EndpointSummary {
            is_default_console: def_console.as_deref() == Some(id.as_str()),
            is_default_multimedia: def_media.as_deref() == Some(id.as_str()),
            id,
            name,
            bus,
            mix,
            device_fmt,
            default_period_ms,
            min_period_ms,
        };
        out.push((dev, summary));
    }
    Ok(out)
}

/// Strictly SILENT exclusive format probe (`IsFormatSupported` + `Initialize` WITHOUT `Start()`).
unsafe fn probe_exclusive_matrix(dev: &IMMDevice) -> Vec<FormatProbeResult> {
    let matrix = probe_matrix();
    let mut results = Vec::with_capacity(matrix.len());

    let min_period_hns = match unsafe { dev.Activate::<IAudioClient>(CLSCTX_ALL, None) } {
        Ok(c) => {
            let (mut def_hns, mut min_hns) = (0i64, 0i64);
            let _ = unsafe { c.GetDevicePeriod(Some(&mut def_hns), Some(&mut min_hns)) };
            if min_hns > 0 { min_hns } else if def_hns > 0 { def_hns } else { 100_000 }
        }
        Err(_) => 100_000,
    };

    for case in &matrix {
        let wf = make_wfext(
            case.channels,
            case.sample_rate,
            case.bits,
            case.valid_bits,
            case.mask,
            case.subformat,
        );
        let wf_ptr = &wf.Format as *const WAVEFORMATEX;

        let client: IAudioClient = match unsafe { dev.Activate(CLSCTX_ALL, None) } {
            Ok(c) => c,
            Err(e) => {
                results.push(FormatProbeResult {
                    label: case.label,
                    supported: false,
                    support_hr: e.code(),
                    init_ok: false,
                    aligned_retry: false,
                    init_hr: None,
                    buffer_frames: None,
                    buffer_ms: None,
                    stream_latency_ms: None,
                });
                continue;
            }
        };

        let hr = unsafe { client.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, wf_ptr, None) };
        let supported = hr.is_ok() && hr.0 == 0; // S_OK only in exclusive mode

        if !supported {
            results.push(FormatProbeResult {
                label: case.label,
                supported: false,
                support_hr: hr,
                init_ok: false,
                aligned_retry: false,
                init_hr: None,
                buffer_frames: None,
                buffer_ms: None,
                stream_latency_ms: None,
            });
            continue;
        }

        // Silent `Initialize` (EVENTCALLBACK, exclusive) to query exact negotiated hardware DMA buffer.
        // NEVER call `Start()` here!
        let mut aligned_retry = false;
        let init_res = unsafe {
            client.Initialize(
                AUDCLNT_SHAREMODE_EXCLUSIVE,
                AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                min_period_hns,
                min_period_hns,
                wf_ptr,
                None,
            )
        };

        let active_client = match init_res {
            Ok(()) => Ok(client),
            Err(e) if e.code() == AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED => {
                aligned_retry = true;
                match unsafe { client.GetBufferSize() } {
                    Ok(aligned_frames) if aligned_frames > 0 => {
                        let aligned_hns = ((10_000_000.0 * aligned_frames as f64
                            / case.sample_rate as f64)
                            + 0.5) as i64;
                        drop(client);
                        match unsafe { dev.Activate::<IAudioClient>(CLSCTX_ALL, None) } {
                            Ok(c2) => match unsafe {
                                c2.Initialize(
                                    AUDCLNT_SHAREMODE_EXCLUSIVE,
                                    AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                                    aligned_hns,
                                    aligned_hns,
                                    wf_ptr,
                                    None,
                                )
                            } {
                                Ok(()) => Ok(c2),
                                Err(e2) => Err(e2.code()),
                            },
                            Err(e2) => Err(e2.code()),
                        }
                    }
                    Ok(_) => Err(e.code()),
                    Err(e2) => Err(e2.code()),
                }
            }
            Err(e) => Err(e.code()),
        };

        match active_client {
            Ok(c) => {
                let buf_frames = unsafe { c.GetBufferSize() }.ok();
                let buf_ms = buf_frames.map(|f| f as f64 * 1000.0 / case.sample_rate as f64);
                let lat_ms = unsafe { c.GetStreamLatency() }
                    .ok()
                    .map(|h| h as f64 / 10_000.0);
                // Explicitly drop without ever calling `Start()`.
                drop(c);
                results.push(FormatProbeResult {
                    label: case.label,
                    supported: true,
                    support_hr: hr,
                    init_ok: true,
                    aligned_retry,
                    init_hr: Some(HRESULT(0)),
                    buffer_frames: buf_frames,
                    buffer_ms: buf_ms,
                    stream_latency_ms: lat_ms,
                });
            }
            Err(err_hr) => {
                results.push(FormatProbeResult {
                    label: case.label,
                    supported: true,
                    support_hr: hr,
                    init_ok: false,
                    aligned_retry,
                    init_hr: Some(err_hr),
                    buffer_frames: None,
                    buffer_ms: None,
                    stream_latency_ms: None,
                });
            }
        }
    }

    results
}

/// Decoded CTA-861 Short Audio Descriptor (3 bytes).
#[derive(Debug, Clone)]
pub struct ShortAudioDescriptor {
    pub format_code: u8,
    pub format_name: &'static str,
    pub max_channels: u8,
    pub sample_rates_khz: Vec<&'static str>,
    pub detail: String,
}

#[derive(Debug, Clone)]
pub struct EdidAudioReport {
    pub reg_path: String,
    pub manufacturer: String,
    pub monitor_name: String,
    pub is_override: bool,
    pub sads: Vec<ShortAudioDescriptor>,
    pub speakers: Vec<&'static str>,
}

/// Parse raw EDID bytes (base 128-byte block + CTA-861 extension blocks).
pub fn parse_edid_audio(
    reg_path: String,
    edid: &[u8],
    is_override: bool,
) -> Option<EdidAudioReport> {
    if edid.len() < 128 {
        return None;
    }
    const EDID_HEADER: [u8; 8] = [0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00];
    if edid[0..8] != EDID_HEADER {
        return None;
    }
    let mfg_raw = u16::from_be_bytes([edid[8], edid[9]]);
    let c1 = (((mfg_raw >> 10) & 0x1F) as u8).saturating_add(b'@') as char;
    let c2 = (((mfg_raw >> 5) & 0x1F) as u8).saturating_add(b'@') as char;
    let c3 = ((mfg_raw & 0x1F) as u8).saturating_add(b'@') as char;
    let manufacturer = format!("{c1}{c2}{c3}");

    // Extract Monitor Name descriptor (tag 0xFC) from the 4 x 18-byte descriptor slots at bytes 54..126.
    let mut monitor_name = String::new();
    for slot in 0..4 {
        let off = 54 + slot * 18;
        let d = &edid[off..off + 18];
        if d[0] == 0x00 && d[1] == 0x00 && d[2] == 0x00 && d[3] == 0xFC {
            let txt = String::from_utf8_lossy(&d[5..18]);
            monitor_name = txt.trim_matches(|c: char| c == '\n' || c == '\r' || c == ' ' || c == '\0').to_string();
            break;
        }
    }
    if monitor_name.is_empty() {
        monitor_name = "(unnamed)".to_string();
    }

    let mut sads = Vec::new();
    let mut speakers = Vec::new();
    let ext_blocks = (edid[126] as usize).min((edid.len() - 128) / 128);

    for blk in 0..ext_blocks {
        let ext = &edid[128 + blk * 128..128 + (blk + 1) * 128];
        if ext[0] != 0x02 {
            // Not a CTA-861 / CEA-861 extension block.
            continue;
        }
        let dtd_offset = (ext[2] as usize).min(127);
        if dtd_offset <= 4 {
            continue;
        }
        let mut pos = 4usize;
        while pos < dtd_offset {
            let hdr = ext[pos];
            let tag = (hdr >> 5) & 0x07;
            let len = (hdr & 0x1F) as usize;
            pos += 1;
            if pos + len > dtd_offset {
                break;
            }
            let payload = &ext[pos..pos + len];
            match tag {
                1 => {
                    // Audio Data Block: groups of 3-byte SADs.
                    for chunk in payload.chunks_exact(3) {
                        let b0 = chunk[0];
                        let b1 = chunk[1];
                        let b2 = chunk[2];
                        let code = (b0 >> 3) & 0x0F;
                        let max_ch = (b0 & 0x07) + 1;
                        let format_name = match code {
                            1 => "LPCM",
                            2 => "AC-3",
                            3 => "MPEG-1",
                            4 => "MP3",
                            5 => "MPEG-2",
                            6 => "AAC-LC",
                            7 => "DTS",
                            8 => "ATRAC",
                            9 => "One-Bit/DSD",
                            10 => "E-AC-3 (DD+)",
                            11 => "DTS-HD",
                            12 => "MLP (TrueHD)",
                            13 => "DST",
                            14 => "WMA Pro",
                            15 => "Extended",
                            _ => "Reserved",
                        };
                        let mut rates = Vec::new();
                        const RATE_LABELS: [(u8, &str); 7] = [
                            (0, "32"),
                            (1, "44.1"),
                            (2, "48"),
                            (3, "88.2"),
                            (4, "96"),
                            (5, "176.4"),
                            (6, "192"),
                        ];
                        for &(bit, lbl) in &RATE_LABELS {
                            if (b1 & (1 << bit)) != 0 {
                                rates.push(lbl);
                            }
                        }
                        let detail = match code {
                            1 => {
                                let mut depths = Vec::new();
                                if (b2 & 0x01) != 0 { depths.push("16-bit"); }
                                if (b2 & 0x02) != 0 { depths.push("20-bit"); }
                                if (b2 & 0x04) != 0 { depths.push("24-bit"); }
                                format!("depths=[{}]", depths.join(","))
                            }
                            2..=8 => format!("max_bitrate={} kbps", b2 as u32 * 8),
                            10 => {
                                if (b2 & 0x01) != 0 {
                                    format!("JOC/Atmos=YES (byte3=0x{b2:02X})")
                                } else {
                                    format!("JOC/Atmos=no (byte3=0x{b2:02X})")
                                }
                            }
                            11 => format!("DTS-HD flags=0x{b2:02X}"),
                            12 => {
                                if (b2 & 0x01) != 0 {
                                    format!("MAT/Atmos=YES (byte3=0x{b2:02X})")
                                } else {
                                    format!("MAT/Atmos=no (byte3=0x{b2:02X})")
                                }
                            }
                            _ => format!("byte3=0x{b2:02X}"),
                        };
                        sads.push(ShortAudioDescriptor {
                            format_code: code,
                            format_name,
                            max_channels: max_ch,
                            sample_rates_khz: rates,
                            detail,
                        });
                    }
                }
                4 => {
                    // Speaker Allocation Data Block (3 bytes).
                    if !payload.is_empty() {
                        let s0 = payload[0];
                        const SPK0: [(u8, &str); 8] = [
                            (0, "FL/FR"),
                            (1, "LFE"),
                            (2, "FC"),
                            (3, "BL/BR"),
                            (4, "BC"),
                            (5, "FLC/FRC"),
                            (6, "RLC/RRC"),
                            (7, "FLW/FRW"),
                        ];
                        for &(bit, lbl) in &SPK0 {
                            if (s0 & (1 << bit)) != 0 {
                                speakers.push(lbl);
                            }
                        }
                    }
                    if payload.len() >= 2 {
                        let s1 = payload[1];
                        const SPK1: [(u8, &str); 3] = [
                            (0, "FLH/FRH"),
                            (1, "TC"),
                            (2, "FCH"),
                        ];
                        for &(bit, lbl) in &SPK1 {
                            if (s1 & (1 << bit)) != 0 {
                                speakers.push(lbl);
                            }
                        }
                    }
                }
                _ => {}
            }
            pos += len;
        }
    }

    Some(EdidAudioReport {
        reg_path,
        manufacturer,
        monitor_name,
        is_override,
        sads,
        speakers,
    })
}

fn scan_registry_edid() -> Vec<EdidAudioReport> {
    let base = r"SYSTEM\CurrentControlSet\Enum\DISPLAY";
    let mut reports = Vec::new();
    for mon_id in reg_enum_subkeys(HKEY_LOCAL_MACHINE, base) {
        let mon_path = format!(r"{base}\{mon_id}");
        for inst in reg_enum_subkeys(HKEY_LOCAL_MACHINE, &mon_path) {
            let dp = format!(r"{mon_path}\{inst}\Device Parameters");
            if let Some(bytes) = reg_get_bytes(HKEY_LOCAL_MACHINE, &dp, "EDID")
                && let Some(r) = parse_edid_audio(format!(r"{mon_id}\{inst}"), &bytes, false)
            {
                reports.push(r);
            }
            let ov_dir = format!(r"{dp}\EDID_OVERRIDE");
            if let Some(mut bytes) = reg_get_bytes(HKEY_LOCAL_MACHINE, &ov_dir, "0") {
                // Windows EDID_OVERRIDE stores CTA-861 extension blocks under values "1", "2", ...
                let ext_count = bytes.get(126).copied().unwrap_or(0).min(4);
                for blk in 1..=ext_count {
                    if let Some(ext) = reg_get_bytes(HKEY_LOCAL_MACHINE, &ov_dir, &blk.to_string()) {
                        bytes.extend_from_slice(&ext);
                    } else {
                        break;
                    }
                }
                if let Some(r) =
                    parse_edid_audio(format!(r"{mon_id}\{inst} [OVERRIDE]"), &bytes, true)
                {
                    reports.push(r);
                }
            }
        }
    }
    reports
}

fn is_digital_or_hdmi_endpoint(ep: &EndpointSummary) -> bool {
    let n = ep.name.to_ascii_lowercase();
    let b = ep.bus.to_ascii_lowercase();
    n.contains("hdmi")
        || n.contains("beyond tv")
        || n.contains("tv")
        || n.contains("nvidia")
        || n.contains("display")
        || n.contains("spdif")
        || n.contains("s/pdif")
        || n.contains("optical")
        || n.contains("digital")
        || n.contains("soundbar")
        || n.contains("q990")
        || b.contains("hdaudio")
}

fn format_hr(hr: HRESULT) -> String {
    let code = hr.0 as u32;
    let tag = match code {
        0x00000000 => "S_OK",
        0x00000001 => "S_FALSE (closest match only)",
        0x88890008 => "AUDCLNT_E_UNSUPPORTED_FORMAT",
        0x8889000A => "AUDCLNT_E_DEVICE_IN_USE",
        0x8889000E => "AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED",
        0x88890019 => "AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED",
        0x8889001D => "AUDCLNT_E_CPUUSAGE_EXCEEDED",
        0x88890020 => "AUDCLNT_E_RESOURCES_INVALIDATED",
        0x80070057 => "E_INVALIDARG",
        0x80070005 => "E_ACCESSDENIED",
        _ => "HRESULT",
    };
    format!("0x{code:08X} ({tag})")
}

/// Probe `ffmpeg.exe` and inspect `dca`, `eac3`, `ac3` encoder availability.
fn probe_ffmpeg() -> (Option<PathBuf>, Vec<PathBuf>, Vec<(&'static str, bool)>) {
    let found = ffmpeg_enc::discover_ffmpeg(None);
    let dlls = discover_ffmpeg_dlls(found.as_deref());
    let mut encoders = vec![("dca", false), ("eac3", false), ("ac3", false)];
    if let Some(ref exe) = found {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        if let Ok(output) = Command::new(exe)
            .args(["-hide_banner", "-encoders"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        {
            let text = String::from_utf8_lossy(&output.stdout);
            for line in text.lines() {
                let parts: Vec<&str> = line.split_whitespace().collect();
                if parts.len() >= 2 && parts[0].starts_with('A') {
                    for (name, avail) in &mut encoders {
                        if parts[1] == *name {
                            *avail = true;
                        }
                    }
                }
            }
        }
    }
    (found, dlls, encoders)
}

fn discover_ffmpeg_dlls(exe: Option<&Path>) -> Vec<PathBuf> {
    let mut dlls = Vec::new();
    let mut seen_dirs = Vec::new();
    let mut push_dir = |d: PathBuf| {
        if d.is_dir() && !seen_dirs.iter().any(|x: &PathBuf| x == &d) {
            seen_dirs.push(d);
        }
    };
    if let Some(p) = exe.and_then(|e| e.parent()) {
        push_dir(p.to_path_buf());
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        push_dir(PathBuf::from(&local).join("Prisma"));
        push_dir(PathBuf::from(&local).join("Prisma").join("bin"));
        let winget = PathBuf::from(&local).join("Microsoft").join("WinGet").join("Packages");
        if let Ok(rd) = std::fs::read_dir(&winget) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir()
                    && p.file_name()
                        .and_then(|s| s.to_str())
                        .is_some_and(|n| n.to_ascii_lowercase().contains("ffmpeg"))
                {
                    push_dir(p.clone());
                    if let Ok(rd2) = std::fs::read_dir(&p) {
                        for e2 in rd2.flatten() {
                            let bin = e2.path().join("bin");
                            push_dir(bin);
                        }
                    }
                }
            }
        }
    }
    if let Ok(profile) = std::env::var("USERPROFILE") {
        push_dir(
            PathBuf::from(&profile)
                .join("scoop")
                .join("apps")
                .join("ffmpeg")
                .join("current")
                .join("bin"),
        );
    }
    push_dir(PathBuf::from(r"C:\ProgramData\chocolatey\bin"));
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            push_dir(dir);
        }
    }
    for dir in seen_dirs {
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                    let low = name.to_ascii_lowercase();
                    if (low.starts_with("avcodec")
                        || low.starts_with("avformat")
                        || low.starts_with("avutil"))
                        && low.ends_with(".dll")
                    {
                        dlls.push(p);
                    }
                }
            }
        }
    }
    dlls
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn write_endpoints_json(out: &mut String, eps: &[(IMMDevice, EndpointSummary)]) {
    out.push('[');
    for (idx, (_, ep)) in eps.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        let mix_json = match ep.mix {
            Some(ref m) => format!(
                "{{\"channels\":{},\"sample_rate_hz\":{},\"bits_per_sample\":{},\"valid_bits\":{},\"channel_mask\":\"0x{:X}\",\"subformat\":{}}}",
                m.channels,
                m.sample_rate,
                m.bits_per_sample,
                m.valid_bits,
                m.channel_mask,
                json_escape(&m.subformat_label)
            ),
            None => "null".to_string(),
        };
        let dev_fmt_json = match ep.device_fmt {
            Some(ref d) => json_escape(d),
            None => "null".to_string(),
        };
        let _ = write!(
            out,
            "{{\"name\":{},\"id\":{},\"bus\":{},\"default_console\":{},\"default_multimedia\":{},\"default_period_ms\":{:.3},\"min_period_ms\":{:.3},\"mix\":{},\"device_fmt\":{}}}",
            json_escape(&ep.name),
            json_escape(&ep.id),
            json_escape(&ep.bus),
            ep.is_default_console,
            ep.is_default_multimedia,
            ep.default_period_ms,
            ep.min_period_ms,
            mix_json,
            dev_fmt_json
        );
    }
    out.push(']');
}

/// Run the full strictly silent hardware probe and print the complete report to stdout.
pub fn run_probe(device_filter: Option<&str>, all_endpoints: bool, json: bool) -> Result<(), String> {
    let mut out = String::with_capacity(8192);
    if !json {
        writeln!(out, "=== prisma-surround --probe (STRICTLY SILENT / READ-ONLY) ===").unwrap();
    }

    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED)
            .ok()
            .map_err(|e| format!("CoInitializeEx failed: {e}"))?;
    }
    struct ComUninit;
    impl Drop for ComUninit {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }
    let _com = ComUninit;

    let en: IMMDeviceEnumerator =
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
            .map_err(|e| format!("CoCreateInstance(MMDeviceEnumerator) failed: {e}"))?;

    let renders = unsafe { enumerate_endpoints(&en, eRender) }
        .map_err(|e| format!("EnumAudioEndpoints(eRender) failed: {e}"))?;
    let captures = unsafe { enumerate_endpoints(&en, eCapture) }
        .map_err(|e| format!("EnumAudioEndpoints(eCapture) failed: {e}"))?;

    // 1. Active Render & Capture Endpoints
    writeln!(out, "\n[1] ACTIVE WASAPI RENDER ENDPOINTS ({}):", renders.len()).unwrap();
    for (_, ep) in &renders {
        let mut tags = Vec::new();
        if ep.is_default_console { tags.push("DEFAULT_CONSOLE"); }
        if ep.is_default_multimedia { tags.push("DEFAULT_MULTIMEDIA"); }
        let tag_str = if tags.is_empty() {
            String::new()
        } else {
            format!(" [{}]", tags.join(", "))
        };
        writeln!(out, "  - {}{tag_str}", ep.name).unwrap();
        writeln!(out, "      id={} | bus={}", ep.id, ep.bus).unwrap();
        if let Some(ref m) = ep.mix {
            writeln!(
                out,
                "      mix: {}ch {} Hz {}-bit (valid {}) mask=0x{:X} subformat={}",
                m.channels, m.sample_rate, m.bits_per_sample, m.valid_bits, m.channel_mask, m.subformat_label
            )
            .unwrap();
        }
        if let Some(ref df) = ep.device_fmt {
            writeln!(out, "      device_fmt(reg): {df}").unwrap();
        }
        writeln!(
            out,
            "      device_period: default={:.2} ms | min={:.2} ms",
            ep.default_period_ms, ep.min_period_ms
        )
        .unwrap();
    }

    writeln!(out, "\n[2] ACTIVE WASAPI CAPTURE ENDPOINTS ({}):", captures.len()).unwrap();
    for (_, ep) in &captures {
        let mut tags = Vec::new();
        if ep.is_default_console { tags.push("DEFAULT_CONSOLE"); }
        if ep.is_default_multimedia { tags.push("DEFAULT_MULTIMEDIA"); }
        let tag_str = if tags.is_empty() {
            String::new()
        } else {
            format!(" [{}]", tags.join(", "))
        };
        writeln!(out, "  - {}{tag_str}", ep.name).unwrap();
        writeln!(out, "      id={} | bus={}", ep.id, ep.bus).unwrap();
        if let Some(ref m) = ep.mix {
            writeln!(
                out,
                "      mix: {}ch {} Hz {}-bit (valid {}) mask=0x{:X} subformat={}",
                m.channels, m.sample_rate, m.bits_per_sample, m.valid_bits, m.channel_mask, m.subformat_label
            )
            .unwrap();
        }
        if let Some(ref df) = ep.device_fmt {
            writeln!(out, "      device_fmt(reg): {df}").unwrap();
        }
        writeln!(
            out,
            "      device_period: default={:.2} ms | min={:.2} ms",
            ep.default_period_ms, ep.min_period_ms
        )
        .unwrap();
    }

    // 3. Dedicated VB-CABLE Status
    writeln!(out, "\n[3] VB-CABLE VIRTUAL AUDIO STATUS:").unwrap();
    let vb_in = renders
        .iter()
        .find(|(_, e)| e.name.to_ascii_lowercase().contains("cable input") || e.name.to_ascii_lowercase().contains("vb-audio"));
    let vb_out = captures
        .iter()
        .find(|(_, e)| e.name.to_ascii_lowercase().contains("cable output") || e.name.to_ascii_lowercase().contains("vb-audio"));
    match (vb_in, vb_out) {
        (None, None) => {
            writeln!(out, "  VB-CABLE: NOT DETECTED among active endpoints.").unwrap();
        }
        _ => {
            if let Some((_, ep)) = vb_in {
                let (ch, rate, mask) = ep
                    .mix
                    .as_ref()
                    .map(|m| (m.channels, m.sample_rate, m.channel_mask))
                    .unwrap_or((0, 0, 0));
                let layout = match ch {
                    8 => "7.1 (8ch) - READY FOR 7.1 GAMES",
                    6 => "5.1 (6ch) - READY FOR 5.1 GAMES",
                    2 => "2.0 STEREO (needs Windows speaker config -> 7.1 or 5.1)",
                    _ => "OTHER",
                };
                writeln!(
                    out,
                    "  CABLE Input  (Render) : {} | {}ch {} Hz mask=0x{:X} -> {} | 48kHz={}",
                    ep.name,
                    ch,
                    rate,
                    mask,
                    layout,
                    if rate == 48_000 { "YES" } else { "NO" }
                )
                .unwrap();
                if let Some(ref df) = ep.device_fmt {
                    writeln!(out, "      registry DeviceFormat: {df}").unwrap();
                }
            } else {
                writeln!(out, "  CABLE Input  (Render) : NOT FOUND").unwrap();
            }
            if let Some((_, ep)) = vb_out {
                let (ch, rate, mask) = ep
                    .mix
                    .as_ref()
                    .map(|m| (m.channels, m.sample_rate, m.channel_mask))
                    .unwrap_or((0, 0, 0));
                writeln!(
                    out,
                    "  CABLE Output (Capture): {} | {}ch {} Hz mask=0x{:X} | 48kHz={}",
                    ep.name,
                    ch,
                    rate,
                    mask,
                    if rate == 48_000 { "YES" } else { "NO" }
                )
                .unwrap();
                if let Some(ref df) = ep.device_fmt {
                    writeln!(out, "      registry DeviceFormat: {df}").unwrap();
                }
            } else {
                writeln!(out, "  CABLE Output (Capture): NOT FOUND").unwrap();
            }
        }
    }

    // 4. CTA-861 EDID Audio Descriptors
    let edids = scan_registry_edid();
    writeln!(out, "\n[4] CTA-861 EDID SHORT AUDIO DESCRIPTORS ({} EDID blocks found):", edids.len()).unwrap();
    if edids.is_empty() {
        writeln!(out, "  (none found in HKLM\\SYSTEM\\CurrentControlSet\\Enum\\DISPLAY)").unwrap();
    } else {
        for e in &edids {
            writeln!(
                out,
                "  - {} [mfg={}] ({}){}",
                e.monitor_name,
                e.manufacturer,
                e.reg_path,
                if e.is_override { " [EDID_OVERRIDE]" } else { "" }
            )
            .unwrap();
            if e.speakers.is_empty() {
                writeln!(out, "      Speakers: (none declared)").unwrap();
            } else {
                writeln!(out, "      Speakers: {}", e.speakers.join(", ")).unwrap();
            }
            if e.sads.is_empty() {
                writeln!(out, "      Audio SADs: (none)").unwrap();
            } else {
                for sad in &e.sads {
                    writeln!(
                        out,
                        "      SAD[code={:2}] {:14} max_ch={} rates=[{} kHz] {}",
                        sad.format_code,
                        sad.format_name,
                        sad.max_channels,
                        sad.sample_rates_khz.join(","),
                        sad.detail
                    )
                    .unwrap();
                }
            }
        }
    }

    // 5. FFmpeg Discovery
    let (ff_exe, ff_dlls, ff_encs) = probe_ffmpeg();
    writeln!(out, "\n[5] FFMPEG AVAILABILITY:").unwrap();
    match ff_exe {
        Some(ref p) => {
            writeln!(out, "  ffmpeg.exe : {}", p.display()).unwrap();
            let enc_line: Vec<String> = ff_encs
                .iter()
                .map(|(n, ok)| format!("{n}={}", if *ok { "YES" } else { "NO" }))
                .collect();
            writeln!(out, "  encoders   : {}", enc_line.join(" | ")).unwrap();
        }
        None => {
            writeln!(out, "  ffmpeg.exe : NOT FOUND (pure-Rust DTS encoder still works standalone)").unwrap();
        }
    }
    if ff_dlls.is_empty() {
        writeln!(out, "  ffmpeg DLLs: none detected alongside ffmpeg/Prisma").unwrap();
    } else {
        writeln!(
            out,
            "  ffmpeg DLLs: {}",
            ff_dlls
                .iter()
                .map(|p| p.file_name().unwrap_or_default().to_string_lossy().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        )
        .unwrap();
    }

    // 6. WASAPI Exclusive IEC 61937 + LPCM Matrix (Strictly Silent!)
    writeln!(out, "\n[6] WASAPI EXCLUSIVE IEC 61937 & LPCM MATRIX (SILENT — NO Start()):").unwrap();
    let targets: Vec<&(IMMDevice, EndpointSummary)> = renders
        .iter()
        .filter(|(_, ep)| {
            if let Some(flt) = device_filter {
                ep.name.to_ascii_lowercase().contains(&flt.to_ascii_lowercase())
            } else if all_endpoints {
                true
            } else {
                is_digital_or_hdmi_endpoint(ep)
            }
        })
        .collect();

    if targets.is_empty() {
        writeln!(out, "  No matching HDMI/Digital render endpoints found (use --all-endpoints to test all).").unwrap();
    }

    let mut probed_endpoints: Vec<(&EndpointSummary, Vec<FormatProbeResult>)> = Vec::new();
    for (dev, ep) in targets {
        let results = unsafe { probe_exclusive_matrix(dev) };
        if !json {
            writeln!(
                out,
                "\n  >> Endpoint: {} (bus={}, min_period={:.2} ms)",
                ep.name, ep.bus, ep.min_period_ms
            )
            .unwrap();
            let mut best_iec: Option<(&FormatProbeResult, f64)> = None;
            for r in &results {
                if !r.supported {
                    writeln!(out, "     [NO ] {}  -> {}", r.label, format_hr(r.support_hr)).unwrap();
                } else if r.init_ok {
                    let bf = r.buffer_frames.unwrap_or(0);
                    let bms = r.buffer_ms.unwrap_or(0.0);
                    let lms = r.stream_latency_ms.unwrap_or(0.0);
                    let retry = if r.aligned_retry { " [aligned-retry]" } else { "" };
                    writeln!(
                        out,
                        "     [YES] {}  -> Init OK: buf={} frames ({:.2} ms), stream_lat={:.2} ms{retry}",
                        r.label, bf, bms, lms
                    )
                    .unwrap();
                    if r.label.starts_with("IEC61937_") {
                        let frame_ms = if r.label.contains("DTS ") || r.label.starts_with("IEC61937_DTS ") {
                            10.67
                        } else if r.label.contains("EAC3") || r.label.contains("AC3") {
                            32.0
                        } else {
                            40.0
                        };
                        let est = frame_ms + bms;
                        if best_iec.is_none() || est < best_iec.unwrap().1 {
                            best_iec = Some((r, est));
                        }
                    }
                } else {
                    let hr = r.init_hr.unwrap_or(HRESULT(0));
                    writeln!(
                        out,
                        "     [SUP] {}  -> IsFormatSupported=S_OK, Silent Init FAILED: {}",
                        r.label,
                        format_hr(hr)
                    )
                    .unwrap();
                }
            }
            if let Some((best, est)) = best_iec {
                writeln!(
                    out,
                    "     => Lowest-latency IEC candidate: {} (est. frame+DMA ~{:.2} ms before TV/soundbar)",
                    best.label.trim(),
                    est
                )
                .unwrap();
            }
        }
        probed_endpoints.push((ep, results));
    }

    if json {
        let mut js = String::with_capacity(8192);
        js.push_str("{\"render_endpoints\":");
        write_endpoints_json(&mut js, &renders);
        js.push_str(",\"capture_endpoints\":");
        write_endpoints_json(&mut js, &captures);
        let _ = write!(
            js,
            ",\"vb_cable\":{{\"detected\":{},\"cable_input\":{},\"cable_output\":{}}}",
            vb_in.is_some() || vb_out.is_some(),
            vb_in.map(|(_, e)| json_escape(&e.name)).unwrap_or_else(|| "null".to_string()),
            vb_out.map(|(_, e)| json_escape(&e.name)).unwrap_or_else(|| "null".to_string()),
        );
        js.push_str(",\"edid\":[");
        for (i, e) in edids.iter().enumerate() {
            if i > 0 {
                js.push(',');
            }
            let spk: Vec<String> = e.speakers.iter().map(|s| json_escape(s)).collect();
            let _ = write!(
                js,
                "{{\"monitor_name\":{},\"manufacturer\":{},\"reg_path\":{},\"is_override\":{},\"speakers\":[{}],\"sads\":[",
                json_escape(&e.monitor_name),
                json_escape(&e.manufacturer),
                json_escape(&e.reg_path),
                e.is_override,
                spk.join(",")
            );
            for (j, s) in e.sads.iter().enumerate() {
                if j > 0 {
                    js.push(',');
                }
                let rates: Vec<String> = s.sample_rates_khz.iter().map(|r| json_escape(r)).collect();
                let _ = write!(
                    js,
                    "{{\"format_code\":{},\"format_name\":{},\"max_channels\":{},\"sample_rates_khz\":[{}],\"detail\":{}}}",
                    s.format_code,
                    json_escape(&s.format_name),
                    s.max_channels,
                    rates.join(","),
                    json_escape(&s.detail)
                );
            }
            js.push_str("]}");
        }
        js.push_str("],\"ffmpeg\":{\"path\":");
        match ff_exe {
            Some(ref p) => js.push_str(&json_escape(&p.display().to_string())),
            None => js.push_str("null"),
        }
        js.push_str(",\"encoders\":{");
        for (i, (name, ok)) in ff_encs.iter().enumerate() {
            if i > 0 {
                js.push(',');
            }
            let _ = write!(js, "{}:{}", json_escape(name), ok);
        }
        js.push_str("}},\"exclusive_matrix\":[");
        for (i, (ep, results)) in probed_endpoints.iter().enumerate() {
            if i > 0 {
                js.push(',');
            }
            let _ = write!(
                js,
                "{{\"endpoint\":{},\"bus\":{},\"min_period_ms\":{:.3},\"formats\":[",
                json_escape(&ep.name),
                json_escape(&ep.bus),
                ep.min_period_ms
            );
            for (j, r) in results.iter().enumerate() {
                if j > 0 {
                    js.push(',');
                }
                let bf = r.buffer_frames.map(|v| v.to_string()).unwrap_or_else(|| "null".into());
                let bms = r.buffer_ms.map(|v| format!("{v:.3}")).unwrap_or_else(|| "null".into());
                let lms = r.stream_latency_ms.map(|v| format!("{v:.3}")).unwrap_or_else(|| "null".into());
                let _ = write!(
                    js,
                    "{{\"label\":{},\"supported\":{},\"init_ok\":{},\"aligned_retry\":{},\"buffer_frames\":{},\"buffer_ms\":{},\"stream_latency_ms\":{},\"support_hr\":{}}}",
                    json_escape(r.label.trim()),
                    r.supported,
                    r.init_ok,
                    r.aligned_retry,
                    bf,
                    bms,
                    lms,
                    json_escape(&format_hr(r.support_hr))
                );
            }
            js.push_str("]}");
        }
        js.push_str("]}");
        println!("{js}");
        return Ok(());
    }

    print!("{out}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edid_parser_decodes_sad_and_speakers() {
        let mut edid = vec![0u8; 256];
        edid[0..8].copy_from_slice(&[0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00]);
        // Manufacturer "TCL" -> T=20, C=3, L=12
        let mfg: u16 = (20 << 10) | (3 << 5) | 12;
        edid[8..10].copy_from_slice(&mfg.to_be_bytes());
        // Monitor name descriptor at byte 54
        edid[54..58].copy_from_slice(&[0x00, 0x00, 0x00, 0xFC]);
        edid[59..68].copy_from_slice(b"Beyond TV");
        edid[126] = 1; // 1 extension block

        // CEA-861 extension at offset 128
        edid[128] = 0x02;
        edid[129] = 0x03;
        edid[130] = 21; // DTD offset -> 17 bytes of data blocks (bytes 4..21)
        // Audio Data Block (tag=1, len=12 -> 4 SADs) at byte 4
        edid[132] = (1 << 5) | 12;
        // SAD 1: LPCM 2ch, 48kHz, 16/24-bit
        edid[133..136].copy_from_slice(&[(1 << 3) | 1, 0x04, 0x05]);
        // SAD 2: AC-3 6ch, 48kHz, 640 kbps (80*8)
        edid[136..139].copy_from_slice(&[(2 << 3) | 5, 0x04, 80]);
        // SAD 3: DTS 6ch, 48kHz, 1536 kbps (192*8)
        edid[139..142].copy_from_slice(&[(7 << 3) | 5, 0x04, 192]);
        // SAD 4: E-AC-3 8ch, 48kHz, JOC=1
        edid[142..145].copy_from_slice(&[(10 << 3) | 7, 0x04, 0x01]);
        // Speaker Allocation Data Block (tag=4, len=3) at byte 17
        edid[145] = (4 << 5) | 3;
        edid[146..149].copy_from_slice(&[0x0F, 0x00, 0x00]); // FL/FR, LFE, FC, BL/BR

        let rep = parse_edid_audio("TEST".into(), &edid, false).unwrap();
        assert_eq!(rep.manufacturer, "TCL");
        assert_eq!(rep.monitor_name, "Beyond TV");
        assert_eq!(rep.sads.len(), 4);
        assert_eq!(rep.sads[0].format_name, "LPCM");
        assert_eq!(rep.sads[0].max_channels, 2);
        assert_eq!(rep.sads[1].format_name, "AC-3");
        assert_eq!(rep.sads[1].detail, "max_bitrate=640 kbps");
        assert_eq!(rep.sads[2].format_name, "DTS");
        assert_eq!(rep.sads[2].detail, "max_bitrate=1536 kbps");
        assert_eq!(rep.sads[3].format_name, "E-AC-3 (DD+)");
        assert!(rep.sads[3].detail.contains("JOC/Atmos=YES"));
        assert_eq!(rep.speakers, vec!["FL/FR", "LFE", "FC", "BL/BR"]);
    }

    #[test]
    fn json_escape_handles_special_chars() {
        assert_eq!(json_escape("Beyond \"TV\"\\1\n"), "\"Beyond \\\"TV\\\"\\\\1\\n\"");
        assert_eq!(json_escape("ok"), "\"ok\"");
    }
}

//! Ferramenta independente de linha de comando para sondar saídas HDMI/eARC IEC 61937
//! (`--probe [--json]` com SADs CTA-861 EDID + WASAPI Exclusive `DTS`, `DTS-HD`, `AC-3`,
//! `E-AC-3`, `TrueHD/MAT` e `LPCM`), medir latência multi-codec (`--bench`, comparando
//! `DTS Core` em Rust puro contra FFmpeg `E-AC-3`/`AC-3`) e testar caixas e sincronia
//! (`--test-sync`, além de `--test-channels` e `--run`).
//!
//! Uso:
//! - `cargo run --release -- --probe`
//! - `cargo run --release -- --bench`
//! - `cargo run --release -- --test-sync --codec dts`
//!
//! Nota: o motor de produção `DTS Core 5.1` em Rust puro (`10,67 ms` / `1509,75 kbps`) com
//! `prisma-eq` em 6 canais e restauração de saída padrão em 5 camadas integrado ao `Prisma.exe`
//! mora em `src/sys/surround/` (`src/pages/volume.rs` na aba Surround).

mod dca_enc;
mod dsp;
mod ffmpeg_enc;
mod probe;
mod spdif;
mod wasapi_io;

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Console::{
    FOCUS_EVENT, FlushConsoleInputBuffer, GetNumberOfConsoleInputEvents, GetStdHandle,
    INPUT_RECORD, KEY_EVENT, LEFT_ALT_PRESSED, LEFT_CTRL_PRESSED, RIGHT_ALT_PRESSED,
    RIGHT_CTRL_PRESSED, ReadConsoleInputW, STD_INPUT_HANDLE, SetConsoleCtrlHandler,
};
use windows::core::BOOL;

use dca_enc::{DcaEncoder, DtsBitrate, DtsFrameSamples};
use dsp::{
    DriftController, K_REAR, TARGET_SAMPLE_RATE, fold_71_to_51_slice, iec_fifo, pcm_ring,
    soft_limit,
};
use ffmpeg_enc::{FfmpegCodec, FfmpegEncoder, FfmpegPacer, discover_ffmpeg, pack_ffmpeg_frame};
use spdif::{BurstInfo, Eac3Packetizer, IecCodec, pack_dts_into, push_iec_bytes_to_fifo};
use wasapi_io::{
    IoStats, MmcssGuard, WakeEvent, run_exclusive_iec_renderer, run_wasapi_capture,
    silent_init_check_exclusive_iec, silent_probe_bench_periods,
};

static GLOBAL_STOP: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn console_ctrl_handler(_ctrl_type: u32) -> BOOL {
    GLOBAL_STOP.store(true, Ordering::SeqCst);
    BOOL(1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CliCodec {
    Dts512,
    Dts1024,
    Ac3,
    Eac3,
    FfmpegDts,
}

impl CliCodec {
    fn parse(s: &str) -> Result<Self, String> {
        match s.to_ascii_lowercase().as_str() {
            "dts" | "dts512" | "dts-512" => Ok(Self::Dts512),
            "dts1024" | "dts-1024" => Ok(Self::Dts1024),
            "ac3" | "ac-3" => Ok(Self::Ac3),
            "eac3" | "e-ac-3" | "ddp" | "dd+" => Ok(Self::Eac3),
            "ffmpeg-dts" | "ff-dts" => Ok(Self::FfmpegDts),
            other => Err(format!(
                "unknown codec '{other}' (expected: dts, dts1024, ac3, eac3, ffmpeg-dts)"
            )),
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Dts512 => "dts (pure-Rust DCA 512-sample / 10.67 ms @ 1509.75 kbps, 2012 B)",
            Self::Dts1024 => "dts1024 (pure-Rust DCA 1024-sample / 21.33 ms @ 754.5 kbps, 2012 B; Type II may be filtered by some TV eARC bridges)",
            Self::Ac3 => "ac3 (FFmpeg AC-3 1536-sample / 32.00 ms)",
            Self::Eac3 => "eac3 (FFmpeg E-AC-3 192kHz HBR, 1536-sample / 32.00 ms)",
            Self::FfmpegDts => "ffmpeg-dts (FFmpeg DCA 512-sample / 10.67 ms @ 1509 kbps, 2012 B)",
        }
    }

    fn describe(self, bitrate_kbps: Option<u32>, eac3_low_block_burst: bool) -> String {
        match self {
            Self::Dts512 if bitrate_kbps.is_some_and(|b| b <= 1000) => {
                "dts (pure-Rust DCA 512-sample / 10.67 ms @ 754.5 kbps, 1006 B)".to_string()
            }
            Self::Eac3 if eac3_low_block_burst => {
                "eac3 (FFmpeg E-AC-3 192kHz HBR, low-block burst 5.33/10.67/16.00/32.00 ms)"
                    .to_string()
            }
            Self::FfmpegDts if bitrate_kbps.is_some() => {
                let eff_br = bitrate_kbps.unwrap_or(1509).min(1509);
                format!("ffmpeg-dts (FFmpeg DCA 512-sample / 10.67 ms @ {eff_br} kbps)")
            }
            _ => self.label().to_string(),
        }
    }

    const fn iec_codec(self) -> IecCodec {
        match self {
            Self::Dts512 | Self::Dts1024 | Self::FfmpegDts => IecCodec::Dts,
            Self::Ac3 => IecCodec::Ac3,
            Self::Eac3 => IecCodec::Eac3,
        }
    }

    const fn block_samples(self) -> usize {
        match self {
            Self::Dts512 | Self::FfmpegDts => 512,
            Self::Dts1024 => 1024,
            Self::Ac3 | Self::Eac3 => 1536,
        }
    }
}

fn print_latency_summary(codec_frame_ms: f64, dma_ms: f64) {
    println!(
        "  Latency summary (after one-time eARC lock): codec_frame = {:.2} ms | hdmi_dma = {:.2} ms | steady_state_out = {:.2} ms",
        codec_frame_ms,
        dma_ms,
        codec_frame_ms + dma_ms
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Help,
    Probe,
    Bench,
    TestChannels,
    TestSync,
    Run,
}

struct CliArgs {
    mode: Mode,
    codec: CliCodec,
    dts_framesize: Option<usize>,
    json: bool,
    device: Option<String>,
    all_endpoints: bool,
    in_device: Option<String>,
    out_device: Option<String>,
    loopback: bool,
    bitrate_kbps: Option<u32>,
    target_ms: Option<f64>,
    period_ms: Option<f64>,
    eac3_low_block_burst: bool,
    ffmpeg_path: Option<PathBuf>,
    dry_run: bool,
    bench_frames: usize,
    duration_ms: u64,
    warmup_ms: Option<u64>,
    save_raw: Option<PathBuf>,
    stats_interval_ms: u64,
}

impl Default for CliArgs {
    fn default() -> Self {
        Self {
            mode: Mode::Help,
            codec: CliCodec::Dts512,
            dts_framesize: None,
            json: false,
            device: None,
            all_endpoints: false,
            in_device: None,
            out_device: None,
            loopback: false,
            bitrate_kbps: None,
            target_ms: None,
            period_ms: None,
            eac3_low_block_burst: false,
            ffmpeg_path: None,
            dry_run: false,
            bench_frames: 1000,
            duration_ms: 900,
            warmup_ms: None,
            save_raw: None,
            stats_interval_ms: 1000,
        }
    }
}

fn print_usage() {
    println!(
        "prisma-surround — HDMI/eARC IEC 61937 Hardware Probe & Low-Latency 7.1/5.1 Surround Bridge\n\
         \n\
         MODES:\n\
           --probe [--json] [--device <substr>] [--all-endpoints]\n\
               Strictly silent, read-only probe of WASAPI endpoints, VB-CABLE, EDID SADs, FFmpeg,\n\
               and WASAPI Exclusive IEC 61937 / LPCM buffer latency matrix.\n\
           --bench [--codec dts|dts1024|ac3|eac3|ffmpeg-dts] [--dts-framesize 512|1024] [--frames <N>] [--bitrate <kbps>]\n\
               Strictly silent DSP + encoder + IEC 61937 packetizer latency benchmark (default 1000 frames).\n\
           --test-channels [--dry-run] [--codec ...] [--dts-framesize 512|1024] [--out <substr>]\n\
                           [--duration-ms <ms>] [--warmup-ms <ms>] [--eac3-low-block-burst] [--save-raw <path>]\n\
               Generate a 6-channel discrete sweep (FL, FC, FR, SR, SL, LFE) with silent bitstream\n\
               HDMI/eARC warmup lead-in (default 2200 ms live, 900 ms/slot). Use --dry-run for\n\
               strictly silent encode/packetize/decode + WASAPI silent Init/GetBufferSize verification.\n\
           --test-sync [--dry-run] [--codec dts|dts1024|ffmpeg-dts|eac3|ac3] [--dts-framesize 512|1024]\n\
                       [--out <substr>] [--warmup-ms <ms>] [--period-ms <ms>] [--eac3-low-block-burst]\n\
               Interactive locked-stream latency & speaker tester: keeps HDMI/eARC continuously locked\n\
               with silent syncframes; SPACE/ENTER fires an instant 25 ms transient click, 1..6 fire\n\
               discrete channels, A runs a locked 6-channel sweep, Q/ESC quits.\n\
           --run [--codec dts|dts1024|ac3|eac3|ffmpeg-dts] [--dts-framesize 512|1024] [--in <substr>] [--out <substr>]\n\
                 [--loopback] [--bitrate <kbps>] [--target-ms <ms>] [--period-ms <ms>]\n\
                 [--eac3-low-block-burst] [--ffmpeg <path>] [--stats-interval-ms <ms>]\n\
               Start the real-time 7.1/5.1 -> IEC 61937 WASAPI Exclusive HDMI surround bridge.\n\
         \n\
         NOTE:\n\
           dts (512-sample Type I) is the primary DTS mode; dts1024 (Type II) may be filtered by some TV eARC bridges."
    );
}

fn parse_args() -> Result<CliArgs, String> {
    let mut cfg = CliArgs::default();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        return Ok(cfg);
    }
    let mut i = 0usize;
    while i < args.len() {
        let a = args[i].as_str();
        let next = |i: &mut usize, flag: &str| -> Result<String, String> {
            *i += 1;
            args.get(*i)
                .cloned()
                .ok_or_else(|| format!("missing value for {flag}"))
        };
        match a {
            "-h" | "--help" => cfg.mode = Mode::Help,
            "--probe" => cfg.mode = Mode::Probe,
            "--bench" => cfg.mode = Mode::Bench,
            "--test-channels" => cfg.mode = Mode::TestChannels,
            "--test-sync" => cfg.mode = Mode::TestSync,
            "--run" => cfg.mode = Mode::Run,
            "--dry-run" => cfg.dry_run = true,
            "--json" => cfg.json = true,
            "--all-endpoints" => cfg.all_endpoints = true,
            "--loopback" => cfg.loopback = true,
            "--eac3-low-block-burst" => cfg.eac3_low_block_burst = true,
            "--codec" => cfg.codec = CliCodec::parse(&next(&mut i, "--codec")?)?,
            "--dts-framesize" => {
                let v = next(&mut i, "--dts-framesize")?
                    .parse::<usize>()
                    .map_err(|_| "invalid --dts-framesize (expected 512 or 1024)")?;
                if v != 512 && v != 1024 {
                    return Err("--dts-framesize must be 512 or 1024".into());
                }
                cfg.dts_framesize = Some(v);
            }
            "--device" => cfg.device = Some(next(&mut i, "--device")?),
            "--in" => cfg.in_device = Some(next(&mut i, "--in")?),
            "--out" => cfg.out_device = Some(next(&mut i, "--out")?),
            "--ffmpeg" => cfg.ffmpeg_path = Some(PathBuf::from(next(&mut i, "--ffmpeg")?)),
            "--save-raw" => cfg.save_raw = Some(PathBuf::from(next(&mut i, "--save-raw")?)),
            "--bitrate" => {
                let v = next(&mut i, "--bitrate")?
                    .parse::<u32>()
                    .map_err(|_| "invalid --bitrate")?;
                if v == 0 {
                    return Err("--bitrate must be > 0".into());
                }
                cfg.bitrate_kbps = Some(v);
            }
            "--frames" => {
                let v = next(&mut i, "--frames")?
                    .parse::<usize>()
                    .map_err(|_| "invalid --frames")?;
                if !(10..=1_000_000).contains(&v) {
                    return Err("--frames must be within [10, 1000000]".into());
                }
                cfg.bench_frames = v;
            }
            "--target-ms" => {
                let v = next(&mut i, "--target-ms")?
                    .parse::<f64>()
                    .map_err(|_| "invalid --target-ms")?;
                if !v.is_finite() || v <= 0.0 || v > 200.0 {
                    return Err("--target-ms must be finite and within (0, 200] ms".into());
                }
                cfg.target_ms = Some(v);
            }
            "--period-ms" => {
                let v = next(&mut i, "--period-ms")?
                    .parse::<f64>()
                    .map_err(|_| "invalid --period-ms")?;
                if !v.is_finite() || !(0.5..=50.0).contains(&v) {
                    return Err("--period-ms must be finite and within [0.5, 50.0] ms".into());
                }
                cfg.period_ms = Some(v);
            }
            "--duration-ms" => {
                let v = next(&mut i, "--duration-ms")?
                    .parse::<u64>()
                    .map_err(|_| "invalid --duration-ms")?;
                if !(100..=30_000).contains(&v) {
                    return Err("--duration-ms must be within [100, 30000] ms".into());
                }
                cfg.duration_ms = v;
            }
            "--warmup-ms" => {
                let v = next(&mut i, "--warmup-ms")?
                    .parse::<u64>()
                    .map_err(|_| "invalid --warmup-ms")?;
                if v > 10_000 {
                    return Err("--warmup-ms must be within [0, 10000] ms".into());
                }
                cfg.warmup_ms = Some(v);
            }
            "--stats-interval-ms" => {
                cfg.stats_interval_ms = next(&mut i, "--stats-interval-ms")?
                    .parse::<u64>()
                    .map_err(|_| "invalid --stats-interval-ms")?
                    .max(250);
            }
            other => return Err(format!("unknown argument '{other}' (use --help)")),
        }
        i += 1;
    }
    if let Some(fs) = cfg.dts_framesize {
        if matches!(cfg.codec, CliCodec::Dts512 | CliCodec::Dts1024) {
            cfg.codec = if fs == 1024 {
                CliCodec::Dts1024
            } else {
                CliCodec::Dts512
            };
        }
    }
    Ok(cfg)
}

fn percentile_us(sorted_us: &[f64], p: f64) -> f64 {
    if sorted_us.is_empty() {
        return 0.0;
    }
    let idx = ((sorted_us.len() - 1) as f64 * p).round() as usize;
    sorted_us[idx.min(sorted_us.len() - 1)]
}

/// Strictly silent benchmark (`--bench`): measures 7.1->5.1 DSP fold-down, pure-Rust DCA 512/1024
/// encoding + IEC 61937 packetization, and FFmpeg backend throughput when installed.
fn run_bench(cfg: &CliArgs) -> Result<(), String> {
    println!("=== prisma-surround --bench (STRICTLY SILENT / ZERO HARDWARE I/O) ===");
    println!("  frames_per_codec = {}", cfg.bench_frames);

    // 1. 7.1 -> 5.1 equal-power fold-down + SPSC ring benchmark
    let fold_block = 512usize;
    let src71: Vec<[f32; 8]> = (0..fold_block)
        .map(|i| {
            let t = i as f32 / TARGET_SAMPLE_RATE as f32;
            let s = (2.0 * std::f32::consts::PI * 440.0 * t).sin();
            [s * 0.4, s * 0.3, s * 0.2, s * 0.5, s * 0.6, s * 0.6, s * 0.6, s * 0.6]
        })
        .collect();
    let mut dst51 = vec![[0.0f32; 6]; fold_block];
    let (mut prod, mut cons) = pcm_ring(4096);
    let mut ring_out = vec![[0.0f32; 6]; fold_block];
    let fold_iters = 2000usize;
    let t0 = Instant::now();
    for _ in 0..fold_iters {
        fold_71_to_51_slice(&src71, &mut dst51);
        prod.push_slice(&dst51);
        cons.pop_slice(&mut ring_out);
    }
    let fold_el = t0.elapsed();
    let fold_us_per_512 = fold_el.as_secs_f64() * 1e6 / fold_iters as f64;
    let fold_mframes_s = (fold_iters * fold_block) as f64 / fold_el.as_secs_f64() / 1e6;
    println!(
        "\n[1] 7.1 -> 5.1 Equal-Power Fold-Down (K_REAR={:.6}) + SPSC Ring:",
        K_REAR
    );
    println!(
        "    512-frame block: {:.2} us/block ({:.2} Mframes/s) | peak_guard_sample={:.4}",
        fold_us_per_512, fold_mframes_s, ring_out[128][4]
    );

    // 2. Pure-Rust DCA Encoder (512-sample DTS Type I & 1024-sample DTS Type II)
    let bitrate = cfg
        .bitrate_kbps
        .map(DtsBitrate::from_kbps)
        .unwrap_or(DtsBitrate::Kbps1509);
    println!("\n[2] Pure-Rust ETSI TS 102 114 DCA Encoder + IEC 61937 Packetizer:");
    for mode in [DtsFrameSamples::Samples512, DtsFrameSamples::Samples1024] {
        let mut enc = DcaEncoder::new(mode, bitrate);
        let n_samples = mode.samples();
        let pcm: Vec<[f32; 6]> = (0..n_samples)
            .map(|i| {
                let t = i as f32 / 48_000.0;
                [
                    (2.0 * std::f32::consts::PI * 440.0 * t).sin() * 0.4,
                    (2.0 * std::f32::consts::PI * 660.0 * t).sin() * 0.4,
                    (2.0 * std::f32::consts::PI * 880.0 * t).sin() * 0.35,
                    (2.0 * std::f32::consts::PI * 60.0 * t).sin() * 0.5,
                    (2.0 * std::f32::consts::PI * 1100.0 * t).sin() * 0.35,
                    (2.0 * std::f32::consts::PI * 1320.0 * t).sin() * 0.35,
                ]
            })
            .collect();
        let mut dts_buf = Vec::with_capacity(enc.frame_bytes());
        let mut iec_buf = Vec::with_capacity(mode.iec_burst_bytes());

        // Warmup
        for _ in 0..16 {
            enc.encode_frame(&pcm, &mut dts_buf);
            pack_dts_into(&dts_buf, n_samples, &mut iec_buf).map_err(|e| e.to_string())?;
        }

        let mut samples_us = Vec::with_capacity(cfg.bench_frames);
        let wall_start = Instant::now();
        for _ in 0..cfg.bench_frames {
            let s = Instant::now();
            enc.encode_frame(&pcm, &mut dts_buf);
            pack_dts_into(&dts_buf, n_samples, &mut iec_buf).map_err(|e| e.to_string())?;
            samples_us.push(s.elapsed().as_secs_f64() * 1e6);
        }
        let wall_s = wall_start.elapsed().as_secs_f64();
        samples_us.sort_by(|a, b| a.total_cmp(b));
        let frame_dur_ms = n_samples as f64 * 1000.0 / 48_000.0;
        let audio_s = (cfg.bench_frames * n_samples) as f64 / 48_000.0;
        let rtf = audio_s / wall_s;
        println!(
            "    DTS {:4}-sample ({:.2} ms, {} B / {} B IEC): min={:.1} us | p50={:.1} us | p95={:.1} us | p99={:.1} us | max={:.1} us | speed={:.1}x RT",
            n_samples,
            frame_dur_ms,
            dts_buf.len(),
            iec_buf.len(),
            samples_us[0],
            percentile_us(&samples_us, 0.50),
            percentile_us(&samples_us, 0.95),
            percentile_us(&samples_us, 0.99),
            samples_us[samples_us.len() - 1],
            rtf
        );
    }

    // 3. FFmpeg backend benchmark (if installed)
    println!("\n[3] FFmpeg Unbuffered Elementary-Stream Backend:");
    if let Some(ff) = discover_ffmpeg(cfg.ffmpeg_path.as_deref()) {
        println!("    ffmpeg = {}", ff.display());
        for codec in [FfmpegCodec::Eac3, FfmpegCodec::Ac3, FfmpegCodec::Dts] {
            let blk = codec.block_samples();
            let n_blocks = 32usize;
            let pcm: Vec<[f32; 6]> = (0..blk)
                .map(|i| {
                    let t = i as f32 / 48_000.0;
                    let s = (2.0 * std::f32::consts::PI * 500.0 * t).sin() * 0.35;
                    [s, s, s * 0.5, (2.0 * std::f32::consts::PI * 60.0 * t).sin() * 0.4, s * 0.5, s * 0.5]
                })
                .collect();
            let t0 = Instant::now();
            match FfmpegEncoder::spawn(&ff, codec, None) {
                Ok(enc) => {
                    let mut rx_frames = 0usize;
                    let mut first_frame_ms = None;
                    let mut frame_bytes = 0usize;
                    for _ in 0..n_blocks {
                        let _ = enc.push_pcm_block(&pcm);
                        while let Ok(Some(fr)) = enc.try_recv_frame() {
                            if first_frame_ms.is_none() {
                                first_frame_ms = Some(t0.elapsed().as_secs_f64() * 1000.0);
                            }
                            frame_bytes = fr.bytes.len();
                            rx_frames += 1;
                        }
                    }
                    let tail = enc.finish_and_drain();
                    for fr in tail {
                        frame_bytes = fr.bytes.len();
                        rx_frames += 1;
                    }
                    let total_ms = t0.elapsed().as_secs_f64() * 1000.0;
                    let audio_ms = (n_blocks * blk) as f64 * 1000.0 / 48_000.0;
                    println!(
                        "    {:4?}: blocks_in={} frames_out={} frame_bytes={} | first_frame={:.1} ms | total={:.1} ms for {:.0} ms audio ({:.1}x RT)",
                        codec,
                        n_blocks,
                        rx_frames,
                        frame_bytes,
                        first_frame_ms.unwrap_or(total_ms),
                        total_ms,
                        audio_ms,
                        audio_ms / total_ms.max(0.01)
                    );
                }
                Err(e) => println!("    {codec:?}: spawn error: {e}"),
            }
        }
    } else {
        println!("    ffmpeg.exe not found (skipping FFmpeg pipe benchmark).");
    }

    // 4. Calculated PC-side pipeline latency using real host hardware periods (strictly silent,
    // single COM apartment to avoid AudioSes.dll MTA teardown races).
    println!("\n[4] Calculated PC-Side Pipeline Latency (Real Host Hardware Periods — Silent):");
    let (cap_probe, hdmi_probes) = silent_probe_bench_periods(
        cfg.in_device.as_deref(),
        cfg.out_device.as_deref(),
        cfg.period_ms,
    );
    let (cap_name, cap_period_ms) = match cap_probe {
        Some((name, shared_ms, _def_ms)) if shared_ms > 0.0 => (name, shared_ms),
        Some((name, _, def_ms)) if def_ms > 0.0 => (name, def_ms),
        _ => ("default/virtual capture (est.)".to_string(), 10.0),
    };
    let ring_margin_ms = cfg.target_ms.unwrap_or(2.0);
    println!(
        "    capture_period = {:.2} ms ({}) | ring_margin = {:.2} ms",
        cap_period_ms, cap_name, ring_margin_ms
    );
    let latency_rows: [(&str, IecCodec, f64); 4] = [
        ("DTS-512  (Type I,  48 kHz)", IecCodec::Dts, 512.0 * 1000.0 / 48_000.0),
        ("DTS-1024 (Type II, 48 kHz)", IecCodec::Dts, 1024.0 * 1000.0 / 48_000.0),
        ("E-AC-3   (6-blk,  192 kHz)", IecCodec::Eac3, 1536.0 * 1000.0 / 48_000.0),
        ("AC-3     (6-blk,   48 kHz)", IecCodec::Ac3, 1536.0 * 1000.0 / 48_000.0),
    ];
    for (label, iec, codec_ms) in latency_rows {
        let entry = hdmi_probes.iter().find(|(c, _)| *c == iec);
        match entry {
            Some((_, Ok(hw))) => {
                let total_ms = cap_period_ms + ring_margin_ms + codec_ms + hw.buffer_ms;
                println!(
                    "    {}: cap({:.2}) + margin({:.2}) + codec({:.2}) + hdmi_excl({:.2}) = {:.2} ms [{} @ {} Hz, {} frames]",
                    label,
                    cap_period_ms,
                    ring_margin_ms,
                    codec_ms,
                    hw.buffer_ms,
                    total_ms,
                    hw.endpoint_name,
                    hw.carrier_rate_hz,
                    hw.buffer_frames
                );
            }
            Some((_, Err(e))) => {
                println!("    {}: silent HDMI exclusive check skipped ({e})", label);
            }
            None => {
                println!("    {}: silent HDMI exclusive check unavailable", label);
            }
        }
    }

    Ok(())
}

/// Discrete 5.1 channel sweep definition: `(canonical_ch_idx, short_name, callout_label, freq_hz)`.
const SWEEP_CHANNELS: [(usize, &str, &str, f64); 6] = [
    (0, "FL ", "Front Left (FL - 440 Hz)", 440.0),
    (2, "FC ", "Front Center (FC - 587 Hz)", 587.33),
    (1, "FR ", "Front Right (FR - 659 Hz)", 659.25),
    (5, "SR ", "Surround Right (SR - 784 Hz)", 783.99),
    (4, "SL ", "Surround Left (SL - 880 Hz)", 880.0),
    (3, "LFE", "Subwoofer (LFE - 60 Hz)", 60.0),
];

/// Generate a 6-channel discrete verification sweep (`FL -> FC -> FR -> SR -> SL -> LFE`)
/// preceded by `warmup_ms` of exact digital silence (rounded up to a codec block boundary so
/// encoded silent syncframes lock HDMI/eARC before Slot 1 plays). Each slot plays 80% smooth
/// cosine-tapered tone (`720 ms` at default `900 ms`) followed by a 20% silent gap (`180 ms`).
///
/// Returns `(pcm, warmup_samples, seg_samples, tone_samples)`.
fn generate_channel_sweep(
    per_channel_ms: u64,
    warmup_ms: u64,
    block_samples: usize,
) -> (Vec<[f32; 6]>, usize, usize, usize) {
    let raw_warmup = (warmup_ms as usize * TARGET_SAMPLE_RATE as usize) / 1000;
    let warmup_samples = if raw_warmup == 0 {
        0
    } else {
        raw_warmup.div_ceil(block_samples) * block_samples
    };
    let seg_samples = ((per_channel_ms as usize * TARGET_SAMPLE_RATE as usize) / 1000).max(512);
    let tone_samples = ((seg_samples * 4) / 5).max(256);
    let fade = (tone_samples / 12).min(480);
    let mut pcm = Vec::with_capacity(
        warmup_samples + seg_samples * SWEEP_CHANNELS.len() + block_samples * 2,
    );

    pcm.resize(warmup_samples, [0.0f32; 6]);

    for &(ch, _, _, freq) in &SWEEP_CHANNELS {
        for i in 0..seg_samples {
            let mut frame = [0.0f32; 6];
            if i < tone_samples {
                let env = if i < fade {
                    0.5 * (1.0 - (std::f64::consts::PI * i as f64 / fade as f64).cos())
                } else if i >= tone_samples - fade {
                    let r = tone_samples - 1 - i;
                    0.5 * (1.0 - (std::f64::consts::PI * r as f64 / fade as f64).cos())
                } else {
                    1.0
                };
                let t = i as f64 / TARGET_SAMPLE_RATE as f64;
                frame[ch] = ((2.0 * std::f64::consts::PI * freq * t).sin() * 0.45 * env) as f32;
            }
            pcm.push(frame);
        }
    }
    // Pad to exact multiple of `block_samples` plus 1 trailing flush block.
    let rem = pcm.len() % block_samples;
    if rem != 0 {
        pcm.resize(pcm.len() + (block_samples - rem), [0.0; 6]);
    }
    pcm.resize(pcm.len() + block_samples, [0.0; 6]);
    (pcm, warmup_samples, seg_samples, tone_samples)
}

/// `--test-channels`: encodes the 6-channel sweep (with silent bitstream warmup lead-in for live
/// HDMI/eARC handshake); with `--dry-run` verifies strictly silently without calling `Start()`.
fn run_test_channels(cfg: &CliArgs) -> Result<(), String> {
    let block = cfg.codec.block_samples();
    let effective_warmup_ms = cfg.warmup_ms.unwrap_or(if cfg.dry_run { 0 } else { 2200 });
    let (pcm, warmup_samples, seg_samples, tone_samples) =
        generate_channel_sweep(cfg.duration_ms, effective_warmup_ms, block);
    let n_blocks = pcm.len() / block;
    let codec_desc = cfg
        .codec
        .describe(cfg.bitrate_kbps, cfg.eac3_low_block_burst);

    println!(
        "=== prisma-surround --test-channels{} ===",
        if cfg.dry_run { " --dry-run (STRICTLY SILENT)" } else { " (LIVE HDMI OUTPUT)" }
    );
    println!(
        "  codec={} | warmup={} ms ({} samp) | slot={} ms ({} ms tone + {} ms gap) | total={} frames ({:.2} s, {} blocks of {} samples)",
        codec_desc,
        effective_warmup_ms,
        warmup_samples,
        cfg.duration_ms,
        (tone_samples as u64 * 1000) / TARGET_SAMPLE_RATE as u64,
        ((seg_samples - tone_samples) as u64 * 1000) / TARGET_SAMPLE_RATE as u64,
        pcm.len(),
        pcm.len() as f64 / TARGET_SAMPLE_RATE as f64,
        n_blocks,
        block
    );

    let mut raw_stream = Vec::new();
    let mut iec_bursts: Vec<Vec<u8>> = Vec::with_capacity(n_blocks);
    let mut last_burst_info = None;

    match cfg.codec {
        CliCodec::Dts512 | CliCodec::Dts1024 => {
            let mode = if cfg.codec == CliCodec::Dts512 {
                DtsFrameSamples::Samples512
            } else {
                DtsFrameSamples::Samples1024
            };
            let br = cfg
                .bitrate_kbps
                .map(DtsBitrate::from_kbps)
                .unwrap_or(DtsBitrate::Kbps1509);
            let mut enc = DcaEncoder::new(mode, br);
            let mut frame = Vec::with_capacity(enc.frame_bytes());
            for b in 0..n_blocks {
                enc.encode_frame(&pcm[b * block..(b + 1) * block], &mut frame);
                raw_stream.extend_from_slice(&frame);
                let mut burst = Vec::new();
                let info = pack_dts_into(&frame, block, &mut burst).map_err(|e| e.to_string())?;
                last_burst_info = Some(info);
                iec_bursts.push(burst);
            }
        }
        CliCodec::Ac3 | CliCodec::Eac3 | CliCodec::FfmpegDts => {
            let ff = discover_ffmpeg(cfg.ffmpeg_path.as_deref())
                .ok_or_else(|| "ffmpeg.exe not found (required for ac3/eac3/ffmpeg-dts)".to_string())?;
            let fc = match cfg.codec {
                CliCodec::Ac3 => FfmpegCodec::Ac3,
                CliCodec::Eac3 => FfmpegCodec::Eac3,
                CliCodec::FfmpegDts => FfmpegCodec::Dts,
                _ => unreachable!(),
            };
            let enc = FfmpegEncoder::spawn(&ff, fc, cfg.bitrate_kbps)?;
            let mut frames = Vec::with_capacity(n_blocks + 4);
            for b in 0..n_blocks {
                enc.push_pcm_block(&pcm[b * block..(b + 1) * block])?;
                while let Ok(Some(fr)) = enc.try_recv_frame() {
                    frames.push(fr);
                }
            }
            frames.extend(enc.finish_and_drain());
            let mut eac3_pkt = Eac3Packetizer::new(cfg.eac3_low_block_burst);
            for fr in frames {
                raw_stream.extend_from_slice(&fr.bytes);
                let mut burst = Vec::new();
                if let Some(info) =
                    pack_ffmpeg_frame(fc, &fr, &mut eac3_pkt, &mut burst).map_err(|e| e.to_string())?
                {
                    last_burst_info = Some(info);
                    iec_bursts.push(burst);
                }
            }
        }
    }

    if let Some(ref path) = cfg.save_raw {
        std::fs::write(path, &raw_stream)
            .map_err(|e| format!("failed to write {}: {e}", path.display()))?;
        println!("  saved raw bitstream: {} ({} bytes)", path.display(), raw_stream.len());
    }

    let info = last_burst_info.ok_or_else(|| "encoder produced 0 IEC bursts".to_string())?;
    let codec_frame_ms = info.stereo_frames as f64 * 1000.0 / info.carrier_rate_hz as f64;
    println!(
        "  IEC 61937 verified: bursts={} | Pc=0x{:04X} | Pd={} | burst_bytes={} ({} stereo frames @ {} Hz = {:.2} ms) | raw_bytes={}",
        iec_bursts.len(),
        info.pc,
        info.pd,
        info.burst_bytes,
        info.stereo_frames,
        info.carrier_rate_hz,
        codec_frame_ms,
        raw_stream.len()
    );

    if cfg.dry_run {
        // Verify round-trip decode & per-channel isolation via ffmpeg if installed (still 100% silent!).
        if let Some(ff) = discover_ffmpeg(cfg.ffmpeg_path.as_deref()) {
            let fmt_in = match cfg.codec.iec_codec() {
                IecCodec::Dts => "dts",
                IecCodec::Ac3 => "ac3",
                IecCodec::Eac3 => "eac3",
            };
            use std::os::windows::process::CommandExt;
            let mut child = Command::new(&ff)
                .args([
                    "-hide_banner",
                    "-v",
                    "error",
                    "-f",
                    fmt_in,
                    "-i",
                    "pipe:0",
                    "-f",
                    "f32le",
                    "-ac",
                    "6",
                    "-ar",
                    "48000",
                    "pipe:1",
                ])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .creation_flags(0x0800_0000)
                .spawn()
                .map_err(|e| format!("ffmpeg verify spawn failed: {e}"))?;
            let writer = child.stdin.take().map(|mut stdin| {
                let data = raw_stream.clone();
                thread::spawn(move || {
                    let _ = stdin.write_all(&data);
                })
            });
            let out = child
                .wait_with_output()
                .map_err(|e| format!("ffmpeg verify wait failed: {e}"))?;
            if let Some(w) = writer {
                let _ = w.join();
            }
            let stderr = String::from_utf8_lossy(&out.stderr);
            if !out.status.success() || !stderr.trim().is_empty() {
                return Err(format!("FFmpeg round-trip decode error: {stderr}"));
            }
            let samples: Vec<f32> = out
                .stdout
                .chunks_exact(4)
                .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                .collect();
            let frames = samples.len() / 6;
            println!(
                "  FFmpeg round-trip decode: PASS (0 errors, {} decoded 5.1 frames)",
                frames
            );
            println!("  Discrete channel sweep RMS matrix (dBFS) [FL, FR, FC, LFE, SL, SR]:");
            for (slot, &(target_ch, name, _, _)) in SWEEP_CHANNELS.iter().enumerate() {
                let slot_base = warmup_samples + slot * seg_samples;
                let s0 = (slot_base + tone_samples / 4).min(frames);
                let s1 = (slot_base + (tone_samples * 3) / 4).min(frames);
                if s1 <= s0 {
                    continue;
                }
                let mut rms_db = [0.0f64; 6];
                for c in 0..6 {
                    let mut sum = 0.0f64;
                    for i in s0..s1 {
                        let v = samples[i * 6 + c] as f64;
                        sum += v * v;
                    }
                    let rms = (sum / (s1 - s0) as f64).sqrt();
                    rms_db[c] = if rms > 1e-9 { 20.0 * rms.log10() } else { -180.0 };
                }
                let mut max_other = -180.0f64;
                for c in 0..6 {
                    if c != target_ch && rms_db[c] > max_other {
                        max_other = rms_db[c];
                    }
                }
                let iso = rms_db[target_ch] - max_other;
                println!(
                    "    Slot {} ({}): [{:6.1}, {:6.1}, {:6.1}, {:6.1}, {:6.1}, {:6.1}] dBFS | isolation={:.1} dB",
                    slot + 1,
                    name,
                    rms_db[0],
                    rms_db[1],
                    rms_db[2],
                    rms_db[3],
                    rms_db[4],
                    rms_db[5],
                    iso
                );
            }
        }
        // Strictly silent WASAPI Exclusive Initialize/GetBufferSize verification (NEVER calls Start()).
        match silent_init_check_exclusive_iec(
            cfg.out_device.as_deref(),
            cfg.codec.iec_codec(),
            cfg.period_ms,
        ) {
            Ok(hw) => {
                println!(
                    "  WASAPI Exclusive silent Init/GetBufferSize: PASS ({} | {} Hz mask=0x{:X} | buf={} frames = {:.2} ms | Start() NOT called)",
                    hw.endpoint_name,
                    hw.carrier_rate_hz,
                    hw.channel_mask,
                    hw.buffer_frames,
                    hw.buffer_ms
                );
                print_latency_summary(codec_frame_ms, hw.buffer_ms);
            }
            Err(e) => {
                println!("  WASAPI Exclusive silent Init/GetBufferSize: WARN ({e})");
            }
        }
        println!("  DRY-RUN COMPLETE (0 bytes sent to audio hardware).");
        return Ok(());
    }

    // Live hardware streaming path (only when user explicitly runs without --dry-run)
    GLOBAL_STOP.store(false, Ordering::SeqCst);
    let _ = unsafe { SetConsoleCtrlHandler(Some(console_ctrl_handler), true) };

    let stop = Arc::new(AtomicBool::new(false));
    let stats = Arc::new(IoStats::default());
    let (mut iec_tx, iec_rx) = iec_fifo(65_536);
    let wake_enc = Arc::new(WakeEvent::new()?);
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let out_flt = cfg.out_device.clone();
    let iec_codec = cfg.codec.iec_codec();
    let period_ms = cfg.period_ms;
    let stop_r = Arc::clone(&stop);
    let stats_r = Arc::clone(&stats);
    let wake_r = Arc::clone(&wake_enc);

    let render_thread = thread::Builder::new()
        .name("wasapi-iec-out".into())
        .spawn(move || {
            run_exclusive_iec_renderer(
                out_flt.as_deref(),
                iec_codec,
                period_ms,
                info.stereo_frames,
                iec_rx,
                Some(wake_r),
                stop_r,
                stats_r,
                ready_tx,
            );
        })
        .map_err(|e| format!("spawn render thread failed: {e}"))?;

    let info_out = match ready_rx.recv() {
        Ok(Ok(info_out)) => info_out,
        Ok(Err(e)) => {
            stop.store(true, Ordering::SeqCst);
            let _ = render_thread.join();
            return Err(e);
        }
        Err(_) => {
            stop.store(true, Ordering::SeqCst);
            let _ = render_thread.join();
            return Err("render thread exited unexpectedly".to_string());
        }
    };
    println!(
        "  Opened WASAPI Exclusive: {} ({} Hz, mask=0x{:X}, DMA={} frames / {:.2} ms)",
        info_out.endpoint_name,
        info_out.carrier_rate_hz,
        info_out.channel_mask,
        info_out.buffer_frames,
        info_out.buffer_ms
    );
    print_latency_summary(codec_frame_ms, info_out.buffer_ms);

    if warmup_samples > 0 {
        println!(
            "  [warmup] Locking HDMI/eARC bitstream ({} ms silent syncframes)...",
            effective_warmup_ms
        );
        let _ = std::io::stdout().flush();
    }

    let dma_frames = (info_out.buffer_frames as usize).max(1);
    let pace_high_water = (info.stereo_frames * 2).max(dma_frames * 2);
    let mut slot_start_stereo = [0u64; 6];
    for (slot, dst) in slot_start_stereo.iter_mut().enumerate() {
        let pcm_pos = (warmup_samples + slot * seg_samples) as u64;
        *dst = (pcm_pos * info_out.carrier_rate_hz as u64) / TARGET_SAMPLE_RATE as u64;
    }
    let mut next_callout = 0usize;
    let mut pushed_burst_stereo = 0u64;
    let mut total_pushed_stereo = 0u64;

    let report_callouts = |total_pushed: u64, queued: usize, next_idx: &mut usize| {
        let emitted = total_pushed.saturating_sub(queued as u64);
        while *next_idx < SWEEP_CHANNELS.len() && emitted >= slot_start_stereo[*next_idx] {
            println!("  [{}/6] {}", *next_idx + 1, SWEEP_CHANNELS[*next_idx].2);
            let _ = std::io::stdout().flush();
            *next_idx += 1;
        }
    };

    for burst in &iec_bursts {
        loop {
            let queued = iec_tx.capacity() - iec_tx.free_space();
            report_callouts(total_pushed_stereo, queued, &mut next_callout);
            if GLOBAL_STOP.load(Ordering::Relaxed) || stop.load(Ordering::Relaxed) {
                break;
            }
            if queued < pace_high_water && push_iec_bytes_to_fifo(burst, &mut iec_tx) {
                let n = (burst.len() / 4) as u64;
                pushed_burst_stereo += n;
                total_pushed_stereo += n;
                break;
            }
            wake_enc.wait_ms(10);
        }
        if GLOBAL_STOP.load(Ordering::Relaxed) || stop.load(Ordering::Relaxed) {
            break;
        }
    }

    // Pad trailing silent stereo frames up to the next DMA `buffer_frames` multiple plus one full
    // silent DMA period so the final IEC burst always pops cleanly without stranding a remainder.
    let rem = (pushed_burst_stereo as usize) % dma_frames;
    let pad_frames = (if rem == 0 { 0 } else { dma_frames - rem }) + dma_frames;
    let pad_zeros = vec![0u8; pad_frames * 4];
    for chunk in pad_zeros.chunks(dma_frames * 4) {
        while !push_iec_bytes_to_fifo(chunk, &mut iec_tx) {
            let queued = iec_tx.capacity() - iec_tx.free_space();
            report_callouts(total_pushed_stereo, queued, &mut next_callout);
            if GLOBAL_STOP.load(Ordering::Relaxed) || stop.load(Ordering::Relaxed) {
                break;
            }
            wake_enc.wait_ms(10);
        }
        if GLOBAL_STOP.load(Ordering::Relaxed) || stop.load(Ordering::Relaxed) {
            break;
        }
        total_pushed_stereo += (chunk.len() / 4) as u64;
    }

    // Wait until fewer than one full DMA period remains in the FIFO (or interrupted/device lost).
    while !GLOBAL_STOP.load(Ordering::Relaxed) && !stop.load(Ordering::Relaxed) {
        let queued = iec_tx.capacity() - iec_tx.free_space();
        report_callouts(total_pushed_stereo, queued, &mut next_callout);
        if queued < dma_frames {
            break;
        }
        wake_enc.wait_ms(10);
    }
    if !stop.load(Ordering::Relaxed) {
        thread::sleep(Duration::from_millis(60));
    }
    stop.store(true, Ordering::SeqCst);
    let _ = render_thread.join();
    if stats.io_error.load(Ordering::Relaxed) {
        return Err("WASAPI Exclusive render device was lost during channel sweep".into());
    }
    println!(
        "  Sweep finished: callbacks={} | underruns={}",
        stats.out_callbacks.load(Ordering::Relaxed),
        stats.out_underruns.load(Ordering::Relaxed)
    );
    Ok(())
}

/// Interactive command parsed from raw Windows console key-down events (`--test-sync`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SyncCommand {
    Click,
    Channel(usize),
    SweepAll,
    Quit,
}

/// Immediate non-blocking Windows console raw key-down reader (`ReadConsoleInputW`, zero
/// Enter-buffering, zero heap allocations, auto-repeat filtered via per-VK held state).
struct ConsoleKeyReader {
    handle: Option<HANDLE>,
    held_vk: [bool; 256],
}

impl ConsoleKeyReader {
    fn new() -> Self {
        let handle = unsafe { GetStdHandle(STD_INPUT_HANDLE) }.ok().filter(|h| !h.is_invalid());
        if let Some(h) = handle {
            let _ = unsafe { FlushConsoleInputBuffer(h) };
        }
        Self {
            handle,
            held_vk: [false; 256],
        }
    }

    fn poll(&mut self) -> Option<SyncCommand> {
        const MODIFIER_MASK: u32 =
            LEFT_ALT_PRESSED | RIGHT_ALT_PRESSED | LEFT_CTRL_PRESSED | RIGHT_CTRL_PRESSED;
        let h = self.handle?;
        let mut records = [INPUT_RECORD::default(); 16];
        let mut cmd = None;
        for _ in 0..4 {
            let mut pending = 0u32;
            if unsafe { GetNumberOfConsoleInputEvents(h, &mut pending) }.is_err() || pending == 0 {
                break;
            }
            let to_read = (pending as usize).min(records.len());
            let mut read = 0u32;
            if unsafe { ReadConsoleInputW(h, &mut records[..to_read], &mut read) }.is_err()
                || read == 0
            {
                break;
            }
            for rec in &records[..read as usize] {
                if rec.EventType == FOCUS_EVENT as u16 {
                    let fe = unsafe { rec.Event.FocusEvent };
                    if !fe.bSetFocus.as_bool() {
                        self.held_vk.fill(false);
                    }
                    continue;
                }
                if rec.EventType != KEY_EVENT as u16 {
                    continue;
                }
                let ke = unsafe { rec.Event.KeyEvent };
                let vk = ke.wVirtualKeyCode as usize;
                let down = ke.bKeyDown.as_bool();
                if vk < self.held_vk.len() {
                    if !down {
                        self.held_vk[vk] = false;
                        continue;
                    }
                    if self.held_vk[vk] {
                        // Ignore OS key-repeat while key remains held; fresh taps fire immediately.
                        continue;
                    }
                    self.held_vk[vk] = true;
                } else if !down {
                    continue;
                }
                if (ke.dwControlKeyState & MODIFIER_MASK) != 0 {
                    continue;
                }
                let mapped = match ke.wVirtualKeyCode {
                    0x20 | 0x0D => Some(SyncCommand::Click),       // SPACE or ENTER
                    0x31..=0x36 => Some(SyncCommand::Channel((ke.wVirtualKeyCode - 0x31) as usize)),
                    0x61..=0x66 => Some(SyncCommand::Channel((ke.wVirtualKeyCode - 0x61) as usize)),
                    0x41 => Some(SyncCommand::SweepAll),           // 'A'
                    0x51 | 0x1B => Some(SyncCommand::Quit),        // 'Q' or ESC
                    _ => None,
                };
                if mapped.is_some() {
                    cmd = mapped;
                    if matches!(cmd, Some(SyncCommand::Quit)) {
                        return cmd;
                    }
                }
            }
            if cmd.is_some() {
                break;
            }
        }
        cmd
    }
}

/// Zero-allocation real-time transient click & discrete speaker synthesizer for `--test-sync`.
struct SyncEventSynth {
    click_pos: usize,
    click_len: usize,
    tone_slot: usize,
    tone_pos: usize,
    tone_len: usize,
    tone_gap_len: usize,
    tone_active: bool,
    sweep_remaining: usize,
    pending_callout: Option<usize>,
}

impl SyncEventSynth {
    const CLICK_SAMPLES: usize = (25 * TARGET_SAMPLE_RATE as usize) / 1000; // 25 ms = 1200 samples
    const CLICK_ATTACK_SAMPLES: usize = (2 * TARGET_SAMPLE_RATE as usize) / 1000; // 2 ms = 96 samples
    const TONE_SAMPLES: usize = (450 * TARGET_SAMPLE_RATE as usize) / 1000; // 450 ms = 21600 samples
    const SWEEP_GAP_SAMPLES: usize = (150 * TARGET_SAMPLE_RATE as usize) / 1000; // 150 ms = 7200 samples

    const fn new() -> Self {
        Self {
            click_pos: 0,
            click_len: 0,
            tone_slot: 0,
            tone_pos: 0,
            tone_len: 0,
            tone_gap_len: 0,
            tone_active: false,
            sweep_remaining: 0,
            pending_callout: None,
        }
    }

    /// Fire a sharp 25 ms percussive transient click + 880 Hz pip across `FL + FC + FR`.
    fn trigger_click(&mut self) {
        self.click_pos = 0;
        self.click_len = Self::CLICK_SAMPLES;
    }

    /// Fire a discrete 450 ms tone burst on channel slot `0..6` (`FL, FC, FR, SR, SL, LFE`).
    fn trigger_channel(&mut self, slot: usize) {
        if slot >= SWEEP_CHANNELS.len() {
            return;
        }
        self.tone_slot = slot;
        self.tone_pos = 0;
        self.tone_len = Self::TONE_SAMPLES;
        self.tone_gap_len = 0;
        self.tone_active = true;
        self.sweep_remaining = 0;
        self.pending_callout = None;
    }

    /// Trigger a full 6-channel `FL -> FC -> FR -> SR -> SL -> LFE` sweep on the locked stream.
    fn trigger_all_sweep(&mut self) {
        self.tone_slot = 0;
        self.tone_pos = 0;
        self.tone_len = Self::TONE_SAMPLES;
        self.tone_gap_len = Self::SWEEP_GAP_SAMPLES;
        self.tone_active = true;
        self.sweep_remaining = SWEEP_CHANNELS.len() - 1;
        self.pending_callout = Some(0);
    }

    /// Fill `out` in-place (zero allocations). Returns `Some(slot)` when a new sweep channel starts.
    fn fill_block(&mut self, out: &mut [[f32; 6]]) -> Option<usize> {
        let mut announced = self.pending_callout.take();
        let fade = 480usize.min(Self::TONE_SAMPLES / 10);

        for frame in out.iter_mut() {
            *frame = [0.0f32; 6];

            if self.click_pos < self.click_len {
                let i = self.click_pos;
                let t = i as f64 / TARGET_SAMPLE_RATE as f64;
                let t_decay = (t - 0.002).max(0.0);
                let attack = if i < Self::CLICK_ATTACK_SAMPLES {
                    0.5 * (1.0
                        - (std::f64::consts::PI * i as f64 / Self::CLICK_ATTACK_SAMPLES as f64)
                            .cos())
                } else {
                    1.0
                };
                let tail_fade = if i >= self.click_len.saturating_sub(48) {
                    let rem = self.click_len - 1 - i;
                    0.5 * (1.0 - (std::f64::consts::PI * rem as f64 / 48.0).cos())
                } else {
                    1.0
                };
                let decay = (-t_decay / 0.0065).exp();
                let transient =
                    (2.0 * std::f64::consts::PI * 2640.0 * t).sin() * (-t_decay / 0.0025).exp();
                let pip = (2.0 * std::f64::consts::PI * 880.0 * t).sin();
                let s = ((0.40 * transient + 0.60 * pip) * 0.55 * attack * decay * tail_fade)
                    as f32;
                // Route across FL (0), FR (1), FC (2).
                frame[0] = s;
                frame[1] = s;
                frame[2] = s;
                self.click_pos += 1;
            }

            if self.tone_active {
                let total_slot = self.tone_len + self.tone_gap_len;
                if self.tone_pos < self.tone_len {
                    let i = self.tone_pos;
                    let env = if i < fade {
                        0.5 * (1.0 - (std::f64::consts::PI * i as f64 / fade as f64).cos())
                    } else if i >= self.tone_len - fade {
                        let r = self.tone_len - 1 - i;
                        0.5 * (1.0 - (std::f64::consts::PI * r as f64 / fade as f64).cos())
                    } else {
                        1.0
                    };
                    let (ch, _, _, freq) = SWEEP_CHANNELS[self.tone_slot];
                    let t = i as f64 / TARGET_SAMPLE_RATE as f64;
                    let s = ((2.0 * std::f64::consts::PI * freq * t).sin() * 0.45 * env) as f32;
                    frame[ch] = soft_limit(frame[ch] + s);
                }
                self.tone_pos += 1;
                if self.tone_pos >= total_slot {
                    if self.sweep_remaining > 0 {
                        self.tone_slot += 1;
                        self.tone_pos = 0;
                        self.sweep_remaining -= 1;
                        if announced.is_none() {
                            announced = Some(self.tone_slot);
                        } else {
                            self.pending_callout = Some(self.tone_slot);
                        }
                    } else {
                        self.tone_active = false;
                    }
                }
            }
        }

        announced
    }
}

/// Drain all completed FFmpeg elementary frames, update `FfmpegPacer` residency/baseline,
/// and push packed IEC 61937 bursts into `iec_tx`. Shared by `--test-sync` and `--run`.
#[allow(clippy::too_many_arguments)]
fn drain_ffmpeg_to_fifo(
    ff: &FfmpegEncoder,
    pacer: &mut FfmpegPacer,
    carrier_mult: usize,
    dma_floor: usize,
    eac3_low_block_burst: bool,
    eac3_pkt: &mut Eac3Packetizer,
    iec_buf: &mut Vec<u8>,
    iec_tx: &mut dsp::IecProducer,
    pack_errors: &mut u64,
) -> Result<Option<BurstInfo>, String> {
    let mut got_any = false;
    let mut last_binfo = None;
    loop {
        match ff.try_recv_frame() {
            Ok(Some(fr)) => {
                got_any = true;
                pacer.on_frame_drained(fr.pcm_samples * carrier_mult);
                match pack_ffmpeg_frame(ff.codec, &fr, eac3_pkt, iec_buf) {
                    Ok(Some(binfo)) => {
                        if ff.codec == FfmpegCodec::Eac3 && eac3_low_block_burst {
                            pacer.set_burst_stereo(binfo.stereo_frames, dma_floor);
                        }
                        if !push_iec_bytes_to_fifo(iec_buf, iec_tx) {
                            *pack_errors += 1;
                        }
                        last_binfo = Some(binfo);
                    }
                    Ok(None) => {}
                    Err(e) => {
                        if *pack_errors == 0 {
                            eprintln!("[spdif] IEC 61937 packetize error: {e}");
                        }
                        *pack_errors += 1;
                    }
                }
            }
            Ok(None) => break,
            Err(()) => {
                return Err("ffmpeg encoder subprocess exited unexpectedly".into());
            }
        }
    }
    pacer.after_drain_batch(got_any);
    Ok(last_binfo)
}

/// `--test-sync`: interactive real-time locked-stream latency & speaker tester (plus 100% silent
/// `--dry-run` verification path that exercises 16 frames of encoding + click/channel injection +
/// silent WASAPI Init/GetBufferSize without ever calling `IAudioClient::Start()`).
fn run_test_sync(cfg: &CliArgs) -> Result<(), String> {
    let block_samples = cfg.codec.block_samples();
    let codec_desc = cfg
        .codec
        .describe(cfg.bitrate_kbps, cfg.eac3_low_block_burst);

    println!(
        "=== prisma-surround --test-sync{} ===",
        if cfg.dry_run {
            " --dry-run (STRICTLY SILENT)"
        } else {
            " (INTERACTIVE LOCKED-STREAM LATENCY TESTER)"
        }
    );
    println!("  codec = {codec_desc}");

    let mut dca_enc = match cfg.codec {
        CliCodec::Dts512 => Some(DcaEncoder::new(
            DtsFrameSamples::Samples512,
            cfg.bitrate_kbps
                .map(DtsBitrate::from_kbps)
                .unwrap_or(DtsBitrate::Kbps1509),
        )),
        CliCodec::Dts1024 => Some(DcaEncoder::new(
            DtsFrameSamples::Samples1024,
            cfg.bitrate_kbps
                .map(DtsBitrate::from_kbps)
                .unwrap_or(DtsBitrate::Kbps1509),
        )),
        _ => None,
    };

    let mut ff_enc = match cfg.codec {
        CliCodec::Ac3 | CliCodec::Eac3 | CliCodec::FfmpegDts => {
            let ff = discover_ffmpeg(cfg.ffmpeg_path.as_deref())
                .ok_or_else(|| "ffmpeg.exe not found (required for ac3/eac3/ffmpeg-dts)".to_string())?;
            let fc = match cfg.codec {
                CliCodec::Ac3 => FfmpegCodec::Ac3,
                CliCodec::Eac3 => FfmpegCodec::Eac3,
                CliCodec::FfmpegDts => FfmpegCodec::Dts,
                _ => unreachable!(),
            };
            Some(FfmpegEncoder::spawn(&ff, fc, cfg.bitrate_kbps)?)
        }
        _ => None,
    };

    // FFmpeg `-c:a eac3` always emits 6-block (1536-sample = 6144 stereo frames @ 192 kHz) frames,
    // so initialize burst framing and startup latency to 6144 (updated dynamically if sub-block frames arrive).
    let initial_burst_stereo = match cfg.codec {
        CliCodec::Dts512 | CliCodec::FfmpegDts => 512,
        CliCodec::Dts1024 => 1024,
        CliCodec::Ac3 => 1536,
        CliCodec::Eac3 => 6144,
    };

    let mut synth = SyncEventSynth::new();
    let mut pcm_block = vec![[0.0f32; 6]; block_samples];
    let mut dts_buf = Vec::with_capacity(2048);
    let mut iec_buf = Vec::with_capacity(24_576);
    let mut eac3_pkt = Eac3Packetizer::new(cfg.eac3_low_block_burst);

    if cfg.dry_run {
        let mut bursts_emitted = 0usize;
        let mut last_binfo = None;
        let mut click_peak_front = 0.0f32;
        let mut click_peak_other = 0.0f32;

        for f in 0..16usize {
            if f == 4 {
                synth.trigger_click();
            } else if f == 8 {
                synth.trigger_channel(0); // FL
            } else if f == 12 {
                synth.trigger_channel(5); // LFE
            }
            let _ = synth.fill_block(&mut pcm_block);
            if f == 4 {
                for s in &pcm_block {
                    click_peak_front = click_peak_front.max(s[0].abs()).max(s[1].abs()).max(s[2].abs());
                    click_peak_other = click_peak_other.max(s[3].abs()).max(s[4].abs()).max(s[5].abs());
                }
            }
            if let Some(ref mut enc) = dca_enc {
                enc.encode_frame(&pcm_block, &mut dts_buf);
                let info = pack_dts_into(&dts_buf, block_samples, &mut iec_buf)
                    .map_err(|e| e.to_string())?;
                last_binfo = Some(info);
                bursts_emitted += 1;
            } else if let Some(ref ff) = ff_enc {
                ff.push_pcm_block(&pcm_block)?;
                while let Ok(Some(fr)) = ff.try_recv_frame() {
                    let packed = pack_ffmpeg_frame(ff.codec, &fr, &mut eac3_pkt, &mut iec_buf)
                        .map_err(|e| e.to_string())?;
                    if let Some(binfo) = packed {
                        last_binfo = Some(binfo);
                        bursts_emitted += 1;
                    }
                }
            }
        }
        if let Some(ff) = ff_enc.take() {
            let fc = ff.codec;
            for fr in ff.finish_and_drain() {
                let packed = pack_ffmpeg_frame(fc, &fr, &mut eac3_pkt, &mut iec_buf)
                    .map_err(|e| e.to_string())?;
                if let Some(binfo) = packed {
                    last_binfo = Some(binfo);
                    bursts_emitted += 1;
                }
            }
        }
        let info = last_binfo.ok_or_else(|| "--test-sync --dry-run emitted 0 IEC bursts".to_string())?;
        if click_peak_front < 0.20 || click_peak_other > 1e-6 {
            return Err(format!(
                "click injection check failed: front_peak={click_peak_front:.4}, other_peak={click_peak_other:.4}"
            ));
        }
        let codec_frame_ms = info.stereo_frames as f64 * 1000.0 / info.carrier_rate_hz as f64;
        println!(
            "  Encoded 16 sync frames: bursts={} | Pc=0x{:04X} | Pd={} | burst={} B ({:.2} ms) | click_front_peak={:.3}",
            bursts_emitted, info.pc, info.pd, info.burst_bytes, codec_frame_ms, click_peak_front
        );
        match silent_init_check_exclusive_iec(
            cfg.out_device.as_deref(),
            cfg.codec.iec_codec(),
            cfg.period_ms,
        ) {
            Ok(hw) => {
                println!(
                    "  WASAPI Exclusive silent Init/GetBufferSize: PASS ({} | {} Hz mask=0x{:X} | buf={} frames = {:.2} ms | Start() NOT called)",
                    hw.endpoint_name,
                    hw.carrier_rate_hz,
                    hw.channel_mask,
                    hw.buffer_frames,
                    hw.buffer_ms
                );
                print_latency_summary(codec_frame_ms, hw.buffer_ms);
            }
            Err(e) => {
                println!("  WASAPI Exclusive silent Init/GetBufferSize: WARN ({e})");
            }
        }
        println!("  DRY-RUN COMPLETE (0 bytes sent to audio hardware).");
        return Ok(());
    }

    // Live interactive locked-stream path
    GLOBAL_STOP.store(false, Ordering::SeqCst);
    let _ = unsafe { SetConsoleCtrlHandler(Some(console_ctrl_handler), true) };

    let (mut iec_tx, iec_rx) = iec_fifo(65_536);
    let wake_enc = Arc::new(WakeEvent::new()?);
    let stop = Arc::new(AtomicBool::new(false));
    let stats = Arc::new(IoStats::default());
    let (out_ready_tx, out_ready_rx) = std::sync::mpsc::channel();
    let out_flt = cfg.out_device.clone();
    let iec_codec = cfg.codec.iec_codec();
    let period_ms = cfg.period_ms;
    let stop_out = Arc::clone(&stop);
    let stats_out = Arc::clone(&stats);
    let wake_out = Arc::clone(&wake_enc);

    let out_thread = thread::Builder::new()
        .name("wasapi-iec-sync".into())
        .spawn(move || {
            run_exclusive_iec_renderer(
                out_flt.as_deref(),
                iec_codec,
                period_ms,
                initial_burst_stereo,
                iec_rx,
                Some(wake_out),
                stop_out,
                stats_out,
                out_ready_tx,
            );
        })
        .map_err(|e| format!("spawn sync output thread failed: {e}"))?;

    let out_info = match out_ready_rx
        .recv()
        .map_err(|_| "sync output thread terminated during startup".to_string())?
    {
        Ok(info) => info,
        Err(e) => {
            stop.store(true, Ordering::SeqCst);
            let _ = out_thread.join();
            return Err(e);
        }
    };

    let mut codec_frame_ms =
        initial_burst_stereo as f64 * 1000.0 / out_info.carrier_rate_hz as f64;
    println!(
        "  Opened WASAPI Exclusive: {} ({} Hz, mask=0x{:X}, DMA={} frames / {:.2} ms)",
        out_info.endpoint_name,
        out_info.carrier_rate_hz,
        out_info.channel_mask,
        out_info.buffer_frames,
        out_info.buffer_ms
    );
    print_latency_summary(codec_frame_ms, out_info.buffer_ms);

    let lock_ms = cfg.warmup_ms.unwrap_or(2000);
    let lock_stereo_frames = (lock_ms * out_info.carrier_rate_hz as u64) / 1000;
    let mut locked = lock_ms == 0;
    if !locked {
        println!(
            "  [warmup] Locking HDMI/eARC bitstream ({lock_ms} ms silent syncframes)..."
        );
        let _ = std::io::stdout().flush();
    }

    let _mmcss = MmcssGuard::enter_pro_audio();
    let mut key_reader = ConsoleKeyReader::new();
    let carrier_mult = if cfg.codec == CliCodec::Eac3 { 4usize } else { 1usize };
    let block_stereo_frames = block_samples * carrier_mult;
    let dma_floor = (out_info.buffer_frames as usize).saturating_mul(2);
    // Synchronous pure-Rust DCA (<0.5 ms encode) only needs `dma_floor` (2 DMA periods) queued for
    // minimum trigger-to-HDMI latency; FFmpeg uses self-calibrating `FfmpegPacer`.
    let mut ff_pacer = ff_enc
        .as_ref()
        .map(|_| FfmpegPacer::new(block_stereo_frames, initial_burst_stereo, dma_floor));
    let mut pack_errors = 0u64;
    let mut ffmpeg_err: Option<String> = None;

    if locked {
        println!("  [LOCKED] Ready — SPACE/ENTER: click | 1-6: speaker | A: 6ch sweep | Q/ESC: quit");
        let _ = std::io::stdout().flush();
    }

    'sync_loop: while !GLOBAL_STOP.load(Ordering::Relaxed) && !stop.load(Ordering::Relaxed) {
        if !locked && stats.out_stereo_frames.load(Ordering::Relaxed) >= lock_stereo_frames {
            locked = true;
            println!(
                "  [LOCKED] Stream continuously locked on HDMI/eARC (zero re-handshake delay)."
            );
            println!("  Controls: SPACE/ENTER = 25 ms click (FL+FC+FR) | 1..6 = FL,FC,FR,SR,SL,LFE | A = full sweep | Q/ESC = quit");
            let _ = std::io::stdout().flush();
        }

        // Drain completed FFmpeg frames first before checking watermark.
        if let (Some(ff), Some(pacer)) = (ff_enc.as_ref(), ff_pacer.as_mut()) {
            match drain_ffmpeg_to_fifo(
                ff,
                pacer,
                carrier_mult,
                dma_floor,
                cfg.eac3_low_block_burst,
                &mut eac3_pkt,
                &mut iec_buf,
                &mut iec_tx,
                &mut pack_errors,
            ) {
                Ok(Some(binfo)) => {
                    codec_frame_ms =
                        binfo.stereo_frames as f64 * 1000.0 / binfo.carrier_rate_hz as f64;
                }
                Ok(None) => {}
                Err(e) => {
                    ffmpeg_err = Some(e);
                    break 'sync_loop;
                }
            }
        }

        // Poll raw Windows console key-down events immediately (zero Enter-buffering!).
        if let Some(cmd) = key_reader.poll() {
            let iec_queued = iec_tx.capacity() - iec_tx.free_space();
            let in_flight = ff_pacer.as_ref().map_or(0, |p| p.in_flight_stereo());
            let queued_iec_ms = (iec_queued + in_flight) as f64 * 1000.0
                / out_info.carrier_rate_hz as f64;
            let total_est_ms = queued_iec_ms + codec_frame_ms + out_info.buffer_ms;
            match cmd {
                SyncCommand::Quit => break 'sync_loop,
                SyncCommand::Click => {
                    synth.trigger_click();
                    println!(
                        "  [CLICK!] FL+FC+FR 25 ms transient | queued={:.2} ms + codec={:.2} ms + dma={:.2} ms -> est_pc_to_hdmi={:.2} ms",
                        queued_iec_ms, codec_frame_ms, out_info.buffer_ms, total_est_ms
                    );
                    let _ = std::io::stdout().flush();
                }
                SyncCommand::Channel(slot) => {
                    synth.trigger_channel(slot);
                    println!(
                        "  [CH {}/6] {} (450 ms) | queued={:.2} ms + codec={:.2} ms + dma={:.2} ms -> est_pc_to_hdmi={:.2} ms",
                        slot + 1,
                        SWEEP_CHANNELS[slot].2,
                        queued_iec_ms,
                        codec_frame_ms,
                        out_info.buffer_ms,
                        total_est_ms
                    );
                    let _ = std::io::stdout().flush();
                }
                SyncCommand::SweepAll => {
                    synth.trigger_all_sweep();
                    println!(
                        "  [SWEEP] Starting locked 6-channel sweep (queued={:.2} ms + codec={:.2} ms + dma={:.2} ms -> est={:.2} ms)",
                        queued_iec_ms, codec_frame_ms, out_info.buffer_ms, total_est_ms
                    );
                    let _ = std::io::stdout().flush();
                }
            }
        }

        let iec_queued = iec_tx.capacity() - iec_tx.free_space();
        let throttled = match ff_pacer.as_mut() {
            Some(pacer) => pacer.should_throttle(iec_queued),
            None => iec_queued >= dma_floor,
        };
        if throttled {
            wake_enc.wait_ms(4);
            continue;
        }

        if let Some(slot) = synth.fill_block(&mut pcm_block) {
            println!("  [{}/6] {}", slot + 1, SWEEP_CHANNELS[slot].2);
            let _ = std::io::stdout().flush();
        }

        if let Some(ref mut enc) = dca_enc {
            enc.encode_frame(&pcm_block, &mut dts_buf);
            match pack_dts_into(&dts_buf, block_samples, &mut iec_buf) {
                Ok(_) => {
                    if !push_iec_bytes_to_fifo(&iec_buf, &mut iec_tx) {
                        pack_errors += 1;
                    }
                }
                Err(e) => {
                    if pack_errors == 0 {
                        eprintln!("[spdif] DTS packetize error: {e}");
                    }
                    pack_errors += 1;
                }
            }
        } else if let Some(ref ff) = ff_enc {
            if let Err(e) = ff.push_pcm_block(&pcm_block) {
                ffmpeg_err = Some(format!("ffmpeg encoder stdin error: {e}"));
                break 'sync_loop;
            }
            if let Some(ref mut pacer) = ff_pacer {
                pacer.on_block_pushed();
            }
        }
    }

    println!("\nStopping --test-sync...");
    stop.store(true, Ordering::SeqCst);
    let ffmpeg_stderr = ff_enc
        .take()
        .map(FfmpegEncoder::shutdown_and_collect_stderr)
        .unwrap_or_default();
    let _ = out_thread.join();
    if let Some(err_reason) = ffmpeg_err {
        if ffmpeg_stderr.is_empty() {
            return Err(err_reason);
        }
        return Err(format!("{err_reason} | ffmpeg stderr: {ffmpeg_stderr}"));
    }
    if stats.io_error.load(Ordering::Relaxed) {
        return Err("WASAPI Exclusive render device was lost during --test-sync".into());
    }
    println!(
        "  --test-sync finished cleanly: callbacks={} | underruns={} | pack_err={}",
        stats.out_callbacks.load(Ordering::Relaxed),
        stats.out_underruns.load(Ordering::Relaxed),
        pack_errors
    );
    Ok(())
}

/// Real-time 7.1/5.1 capture -> fold-down -> encode -> IEC 61937 -> WASAPI Exclusive HDMI bridge (`--run`).
fn run_bridge(cfg: &CliArgs) -> Result<(), String> {
    GLOBAL_STOP.store(false, Ordering::SeqCst);
    let _ = unsafe { SetConsoleCtrlHandler(Some(console_ctrl_handler), true) };

    println!("=== prisma-surround --run (REAL-TIME LOW-LATENCY SURROUND BRIDGE) ===");
    println!(
        "  codec = {}",
        cfg.codec.describe(cfg.bitrate_kbps, cfg.eac3_low_block_burst)
    );

    let block_samples = cfg.codec.block_samples();
    let margin_frames = cfg
        .target_ms
        .map(|ms| ((ms * TARGET_SAMPLE_RATE as f64 / 1000.0).round() as usize).clamp(64, 9600))
        .unwrap_or_else(|| (block_samples / 2).max(256));

    // Validate and initialize encoder BEFORE opening hardware WASAPI threads so init failures
    // never leak detached capture/render threads.
    let mut dca_enc = match cfg.codec {
        CliCodec::Dts512 => Some(DcaEncoder::new(
            DtsFrameSamples::Samples512,
            cfg.bitrate_kbps
                .map(DtsBitrate::from_kbps)
                .unwrap_or(DtsBitrate::Kbps1509),
        )),
        CliCodec::Dts1024 => Some(DcaEncoder::new(
            DtsFrameSamples::Samples1024,
            cfg.bitrate_kbps
                .map(DtsBitrate::from_kbps)
                .unwrap_or(DtsBitrate::Kbps1509),
        )),
        _ => None,
    };

    let mut ff_enc = match cfg.codec {
        CliCodec::Ac3 | CliCodec::Eac3 | CliCodec::FfmpegDts => {
            let ff = discover_ffmpeg(cfg.ffmpeg_path.as_deref())
                .ok_or_else(|| "ffmpeg.exe not found".to_string())?;
            let fc = match cfg.codec {
                CliCodec::Ac3 => FfmpegCodec::Ac3,
                CliCodec::Eac3 => FfmpegCodec::Eac3,
                CliCodec::FfmpegDts => FfmpegCodec::Dts,
                _ => unreachable!(),
            };
            Some(FfmpegEncoder::spawn(&ff, fc, cfg.bitrate_kbps)?)
        }
        _ => None,
    };

    // FFmpeg `-c:a eac3` always emits 6-block (1536-sample = 6144 stereo frames @ 192 kHz) frames,
    // so initialize burst framing and startup latency to 6144 (updated dynamically if sub-block frames arrive).
    let initial_burst_stereo = match cfg.codec {
        CliCodec::Dts512 | CliCodec::FfmpegDts => 512,
        CliCodec::Dts1024 => 1024,
        CliCodec::Ac3 => 1536,
        CliCodec::Eac3 => 6144,
    };

    let (pcm_tx, mut pcm_rx) = pcm_ring(16_384);
    let (mut iec_tx, iec_rx) = iec_fifo(65_536);
    let wake_enc = Arc::new(WakeEvent::new()?);
    let stop = Arc::new(AtomicBool::new(false));
    let stats = Arc::new(IoStats::default());

    // 1. Start WASAPI Exclusive HDMI Output Thread
    let (out_ready_tx, out_ready_rx) = std::sync::mpsc::channel();
    let out_flt = cfg.out_device.clone();
    let iec_codec = cfg.codec.iec_codec();
    let period_ms = cfg.period_ms;
    let stop_out = Arc::clone(&stop);
    let stats_out = Arc::clone(&stats);
    let wake_out = Arc::clone(&wake_enc);
    let out_thread = thread::Builder::new()
        .name("wasapi-iec-out".into())
        .spawn(move || {
            run_exclusive_iec_renderer(
                out_flt.as_deref(),
                iec_codec,
                period_ms,
                initial_burst_stereo,
                iec_rx,
                Some(wake_out),
                stop_out,
                stats_out,
                out_ready_tx,
            );
        })
        .map_err(|e| format!("spawn output thread failed: {e}"))?;

    let out_info = match out_ready_rx
        .recv()
        .map_err(|_| "output thread terminated during startup".to_string())?
    {
        Ok(info) => info,
        Err(e) => {
            stop.store(true, Ordering::SeqCst);
            let _ = out_thread.join();
            return Err(e);
        }
    };
    println!(
        "  OUT (Exclusive IEC): {} | {} Hz | mask=0x{:X} | DMA={} frames ({:.2} ms)",
        out_info.endpoint_name,
        out_info.carrier_rate_hz,
        out_info.channel_mask,
        out_info.buffer_frames,
        out_info.buffer_ms
    );
    let bridge_codec_ms = initial_burst_stereo as f64 * 1000.0 / out_info.carrier_rate_hz as f64;
    print_latency_summary(bridge_codec_ms, out_info.buffer_ms);

    // 2. Start WASAPI Capture Thread
    let (cap_ready_tx, cap_ready_rx) = std::sync::mpsc::channel();
    let in_flt = cfg.in_device.clone();
    let loopback = cfg.loopback;
    let stop_cap = Arc::clone(&stop);
    let stats_cap = Arc::clone(&stats);
    let cap_thread = match thread::Builder::new()
        .name("wasapi-cap-in".into())
        .spawn(move || {
            run_wasapi_capture(
                in_flt.as_deref(),
                loopback,
                pcm_tx,
                stop_cap,
                stats_cap,
                cap_ready_tx,
            );
        }) {
        Ok(h) => h,
        Err(e) => {
            stop.store(true, Ordering::SeqCst);
            let _ = out_thread.join();
            return Err(format!("spawn capture thread failed: {e}"));
        }
    };

    let cap_info = match cap_ready_rx
        .recv()
        .map_err(|_| "capture thread terminated during startup".to_string())?
    {
        Ok(ci) => ci,
        Err(e) => {
            stop.store(true, Ordering::SeqCst);
            let _ = out_thread.join();
            let _ = cap_thread.join();
            return Err(e);
        }
    };
    println!(
        "  IN  ({}): {} | {}ch {} Hz mask=0x{:X} fmt={:?}",
        if cap_info.loopback { "Loopback" } else { "Capture" },
        cap_info.endpoint_name,
        cap_info.channels,
        cap_info.sample_rate,
        cap_info.channel_mask,
        cap_info.format
    );
    println!("  Press Ctrl+C to stop cleanly.\n");

    // 3. Real-time Encoder + Drift Control + IEC 61937 Packetizer Loop on main thread (MMCSS Pro Audio)
    let _mmcss = MmcssGuard::enter_pro_audio();
    let mut drift = DriftController::new(block_samples, margin_frames);
    let mut pcm_block = vec![[0.0f32; 6]; block_samples];
    let mut iec_buf = Vec::with_capacity(24_576);
    let mut dts_buf = Vec::with_capacity(4096);
    let mut eac3_pkt = Eac3Packetizer::new(cfg.eac3_low_block_burst);

    // Output-clock-master pacing driven by `wake_enc` (signaled by WASAPI Exclusive DMA callbacks).
    // Synchronous pure-Rust DCA (<0.5 ms encode) uses tight `dma_floor` (`buffer_frames * 2`) so
    // FIFO backlog stays minimal; FFmpeg uses self-calibrating `FfmpegPacer` so `pcm_rx` is never
    // burst-drained into underruns and steady-state encoding never deadlocks after Frame #1.
    let carrier_mult = if cfg.codec == CliCodec::Eac3 { 4usize } else { 1usize };
    let block_stereo_frames = block_samples * carrier_mult;
    let dma_floor = (out_info.buffer_frames as usize).saturating_mul(2);
    let mut ff_pacer = ff_enc
        .as_ref()
        .map(|_| FfmpegPacer::new(block_stereo_frames, initial_burst_stereo, dma_floor));
    let stats_interval = Duration::from_millis(cfg.stats_interval_ms);
    let mut last_stats = Instant::now();
    let mut enc_us_accum = 0.0f64;
    let mut enc_count = 0u64;
    let mut pack_errors = 0u64;
    let mut ffmpeg_err: Option<String> = None;

    'bridge: while !GLOBAL_STOP.load(Ordering::Relaxed) && !stop.load(Ordering::Relaxed) {
        // Always drain completed FFmpeg frames first before checking submission watermark.
        if let (Some(ff), Some(pacer)) = (ff_enc.as_ref(), ff_pacer.as_mut())
            && let Err(e) = drain_ffmpeg_to_fifo(
                ff,
                pacer,
                carrier_mult,
                dma_floor,
                cfg.eac3_low_block_burst,
                &mut eac3_pkt,
                &mut iec_buf,
                &mut iec_tx,
                &mut pack_errors,
            )
        {
            ffmpeg_err = Some(e);
            break 'bridge;
        }

        let iec_queued = iec_tx.capacity() - iec_tx.free_space();
        let throttled = match ff_pacer.as_mut() {
            Some(pacer) => pacer.should_throttle(iec_queued),
            None => iec_queued >= dma_floor,
        };
        if throttled {
            wake_enc.wait_ms(5);
            continue;
        }
        // Yield briefly instead of fabricating silent `in_underrun` blocks when capture is 1.0x
        // real-time and the output IEC FIFO still holds >= 2 DMA periods (`dma_floor`).
        if ff_pacer
            .as_ref()
            .is_some_and(|p| p.baseline_in_flight().is_some())
            && iec_queued >= dma_floor
            && pcm_rx.available() < block_samples
        {
            wake_enc.wait_ms(2);
            continue;
        }

        let _status = drift.pop_block(&mut pcm_rx, &mut pcm_block);
        let t_enc = Instant::now();

        if let Some(ref mut enc) = dca_enc {
            enc.encode_frame(&pcm_block, &mut dts_buf);
            match pack_dts_into(&dts_buf, block_samples, &mut iec_buf) {
                Ok(_) => {
                    if !push_iec_bytes_to_fifo(&iec_buf, &mut iec_tx) {
                        pack_errors += 1;
                    }
                }
                Err(e) => {
                    if pack_errors == 0 {
                        eprintln!("[spdif] DTS packetize error: {e}");
                    }
                    pack_errors += 1;
                }
            }
        } else if let Some(ref ff) = ff_enc {
            if let Err(e) = ff.push_pcm_block(&pcm_block) {
                ffmpeg_err = Some(format!("ffmpeg encoder stdin error: {e}"));
                break 'bridge;
            }
            if let Some(ref mut pacer) = ff_pacer {
                pacer.on_block_pushed();
            }
        }

        enc_us_accum += t_enc.elapsed().as_secs_f64() * 1e6;
        enc_count += 1;

        if last_stats.elapsed() >= stats_interval {
            let avg_enc_us = if enc_count > 0 {
                enc_us_accum / enc_count as f64
            } else {
                0.0
            };
            let fill_ms = drift.ema_fill_frames() * 1000.0 / TARGET_SAMPLE_RATE as f64;
            let tgt_ms = drift.target_frames() * 1000.0 / TARGET_SAMPLE_RATE as f64;
            println!(
                "[stats] fill={:.1}/{:.1} ms | enc={:.0} us | trim={} pad={} | in_underrun={} out_underrun={} | cap_drop={} pack_err={}",
                fill_ms,
                tgt_ms,
                avg_enc_us,
                drift.trim_count,
                drift.pad_count,
                drift.underrun_count,
                stats.out_underruns.load(Ordering::Relaxed),
                stats.cap_frames_dropped.load(Ordering::Relaxed),
                pack_errors
            );
            enc_us_accum = 0.0;
            enc_count = 0;
            last_stats = Instant::now();
        }
    }

    println!("\nShutting down prisma-surround...");
    stop.store(true, Ordering::SeqCst);
    let ffmpeg_stderr = ff_enc
        .take()
        .map(FfmpegEncoder::shutdown_and_collect_stderr)
        .unwrap_or_default();
    let _ = cap_thread.join();
    let _ = out_thread.join();
    if let Some(err_reason) = ffmpeg_err {
        if ffmpeg_stderr.is_empty() {
            return Err(err_reason);
        }
        return Err(format!("{err_reason} | ffmpeg stderr: {ffmpeg_stderr}"));
    }
    if stats.io_error.load(Ordering::Relaxed) {
        return Err("WASAPI capture or render endpoint was lost/invalidated".into());
    }
    println!("Stopped cleanly.");
    Ok(())
}

fn main() {
    let cfg = match parse_args() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(2);
        }
    };

    let res = match cfg.mode {
        Mode::Help => {
            print_usage();
            Ok(())
        }
        Mode::Probe => probe::run_probe(cfg.device.as_deref(), cfg.all_endpoints, cfg.json),
        Mode::Bench => run_bench(&cfg),
        Mode::TestChannels => run_test_channels(&cfg),
        Mode::TestSync => run_test_sync(&cfg),
        Mode::Run => run_bridge(&cfg),
    };

    if let Err(e) = res {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_codec_labels_include_frame_ms_for_all_codecs() {
        assert!(CliCodec::Dts512.label().contains("10.67 ms"));
        assert!(CliCodec::Dts512.label().contains("2012 B"));
        assert!(CliCodec::Dts1024.label().contains("21.33 ms"));
        assert!(CliCodec::Dts1024.label().contains("754.5 kbps"));
        assert!(CliCodec::Dts1024.label().contains("2012 B"));
        assert!(CliCodec::Ac3.label().contains("32.00 ms"));
        assert!(CliCodec::Eac3.label().contains("32.00 ms"));
        assert!(CliCodec::FfmpegDts.label().contains("10.67 ms"));
        assert!(CliCodec::Eac3.describe(None, true).contains("5.33/10.67/16.00/32.00 ms"));
        assert!(CliCodec::Dts512.describe(Some(754), false).contains("1006 B"));
        assert!(CliCodec::FfmpegDts.describe(Some(768), false).contains("768 kbps"));
        assert!(CliCodec::FfmpegDts.describe(Some(768), false).contains("10.67 ms"));
    }

    #[test]
    fn channel_sweep_warmup_generates_valid_silent_iec_syncframes() {
        for (mode, block, expected_pc) in [
            (DtsFrameSamples::Samples512, 512usize, spdif::PC_DTS_TYPE_I),
            (DtsFrameSamples::Samples1024, 1024usize, spdif::PC_DTS_TYPE_II),
        ] {
            let (pcm, warmup_samples, seg_samples, tone_samples) =
                generate_channel_sweep(900, 500, block);
            assert!(warmup_samples >= 24_000 && warmup_samples % block == 0);
            assert_eq!(seg_samples, 43_200);
            assert_eq!(tone_samples, 34_560); // 720 ms tone + 180 ms gap
            // Warmup region must be exact silence before Slot 1 (FL).
            assert!(pcm[..warmup_samples].iter().all(|f| *f == [0.0; 6]));
            // Slot 1 active tone region has energy on FL (0) only; gap region is exact silence.
            let fl_peak = pcm[warmup_samples..warmup_samples + tone_samples]
                .iter()
                .map(|f| f[0].abs())
                .fold(0.0f32, f32::max);
            assert!(fl_peak > 0.40);
            assert!(
                pcm[warmup_samples + tone_samples..warmup_samples + seg_samples]
                    .iter()
                    .all(|f| *f == [0.0; 6])
            );

            // Warmup blocks must encode into valid IEC 61937 Pa/Pb + swapped 0x7FFE8001 bursts!
            let mut enc = DcaEncoder::new(mode, DtsBitrate::Kbps1509);
            let mut frame = Vec::new();
            let mut burst = Vec::new();
            let warmup_blocks = warmup_samples / block;
            assert!(warmup_blocks >= 24);
            for b in 0..warmup_blocks {
                enc.encode_frame(&pcm[b * block..(b + 1) * block], &mut frame);
                assert_eq!(frame.len(), 2012);
                let info = pack_dts_into(&frame, block, &mut burst).unwrap();
                assert_eq!(info.pc, expected_pc);
                assert_eq!(info.pd, (2012 * 8) as u16);
                assert_eq!(&burst[0..2], &spdif::IEC_PA.to_le_bytes());
                assert_eq!(&burst[2..4], &spdif::IEC_PB.to_le_bytes());
                assert_eq!(&burst[8..12], &[0xFE, 0x7F, 0x01, 0x80]);
            }
        }
    }

    #[test]
    fn sync_event_synth_click_channels_and_sweep() {
        let mut synth = SyncEventSynth::new();
        let mut blk = vec![[0.0f32; 6]; 512];

        // 1. Click fires across FL + FR + FC only, lasting exact 25 ms (1200 samples -> 3 blocks).
        synth.trigger_click();
        assert!(synth.fill_block(&mut blk).is_none());
        let front_pk = blk.iter().map(|f| f[0].abs().max(f[1].abs()).max(f[2].abs())).fold(0.0f32, f32::max);
        let rear_pk = blk.iter().map(|f| f[3].abs().max(f[4].abs()).max(f[5].abs())).fold(0.0f32, f32::max);
        assert!(front_pk > 0.30, "click front peak too low: {front_pk}");
        assert_eq!(rear_pk, 0.0, "click leaked into LFE/SL/SR");
        let _ = synth.fill_block(&mut blk); // samples 512..1024
        let _ = synth.fill_block(&mut blk); // samples 1024..1536 (ends at 1200)
        assert!(blk[200..].iter().all(|f| *f == [0.0; 6]));

        // 2. Discrete channel triggers isolate each exact speaker.
        for (slot, &(target_ch, _, _, _)) in SWEEP_CHANNELS.iter().enumerate() {
            synth.trigger_channel(slot);
            let _ = synth.fill_block(&mut blk);
            let target_pk = blk.iter().map(|f| f[target_ch].abs()).fold(0.0f32, f32::max);
            let mut other_pk = 0.0f32;
            for f in &blk {
                for (c, &v) in f.iter().enumerate() {
                    if c != target_ch {
                        other_pk = other_pk.max(v.abs());
                    }
                }
            }
            assert!(target_pk > 0.20, "slot {slot} target_ch {target_ch} silent");
            assert_eq!(other_pk, 0.0, "slot {slot} leaked to other channels");
        }

        // 3. Full 6-channel sweep announces slots 0..6 in order and returns cleanly to silence.
        synth.trigger_all_sweep();
        let mut seen = Vec::new();
        for _ in 0..400 {
            if let Some(s) = synth.fill_block(&mut blk) {
                seen.push(s);
            }
        }
        assert_eq!(seen, vec![0, 1, 2, 3, 4, 5]);
        let _ = synth.fill_block(&mut blk);
        assert!(blk.iter().all(|f| *f == [0.0; 6]));
    }
}

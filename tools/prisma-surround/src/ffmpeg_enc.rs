//! Low-latency unbuffered FFmpeg elementary-stream encoder backend (`eac3`, `ac3`, `ffmpeg-dts`)
//! with exact elementary syncframe parsing (`0x0B77` AC-3/E-AC-3 and `0x7FFE8001` DTS Core).

use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread::{self, JoinHandle};

use crate::spdif::{BurstInfo, Eac3Packetizer, SpdifError, pack_ac3_into, pack_dts_into};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Codec variants executed via `ffmpeg.exe`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FfmpegCodec {
    Eac3,
    Ac3,
    Dts,
}

impl FfmpegCodec {
    pub const fn default_bitrate_kbps(self) -> u32 {
        match self {
            Self::Eac3 => 640,
            Self::Ac3 => 640,
            Self::Dts => 1509,
        }
    }

    pub const fn block_samples(self) -> usize {
        match self {
            Self::Eac3 | Self::Ac3 => 1536,
            Self::Dts => 512,
        }
    }
}

/// Discover `ffmpeg.exe` across explicit override, `PATH`, WinGet, Prisma AppData, Scoop, and Chocolatey.
pub fn discover_ffmpeg(override_path: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = override_path
        && p.is_file()
    {
        return Some(p.to_path_buf());
    }

    // 1. PATH
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let cand = dir.join("ffmpeg.exe");
            if cand.is_file() {
                return Some(cand);
            }
        }
    }

    // 2. Direct known locations
    let mut direct = Vec::new();
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        direct.push(PathBuf::from(&local).join("Prisma").join("ffmpeg.exe"));
        direct.push(PathBuf::from(&local).join("Prisma").join("bin").join("ffmpeg.exe"));
    }
    if let Ok(profile) = std::env::var("USERPROFILE") {
        direct.push(
            PathBuf::from(&profile)
                .join("scoop")
                .join("apps")
                .join("ffmpeg")
                .join("current")
                .join("bin")
                .join("ffmpeg.exe"),
        );
    }
    direct.push(PathBuf::from(r"C:\ProgramData\chocolatey\bin\ffmpeg.exe"));
    for cand in direct {
        if cand.is_file() {
            return Some(cand);
        }
    }

    // 3. Bounded recursive scan of WinGet Packages (depth <= 4)
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let winget = PathBuf::from(local).join("Microsoft").join("WinGet").join("Packages");
        if let Some(found) = find_file_bounded(&winget, "ffmpeg.exe", 4) {
            return Some(found);
        }
    }

    None
}

fn find_file_bounded(root: &Path, filename: &str, max_depth: usize) -> Option<PathBuf> {
    if !root.is_dir() {
        return None;
    }
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_file() {
                if p.file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(|n| n.eq_ignore_ascii_case(filename))
                {
                    return Some(p);
                }
            } else if p.is_dir() && depth < max_depth {
                // In WinGet Packages root, only descend into FFmpeg-related directories to stay instant.
                if depth == 0 {
                    let name = p
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    if !name.contains("ffmpeg") {
                        continue;
                    }
                }
                stack.push((p, depth + 1));
            }
        }
    }
    None
}

/// ETSI TS 102 366 Table 5.18: AC-3 frame size in 16-bit words indexed by `[fscod][frmsizecod]`.
const AC3_FRAME_WORDS: [[u16; 38]; 3] = [
    // fscod = 0 (48 kHz)
    [
        64, 64, 80, 80, 96, 96, 112, 112, 128, 128, 160, 160, 192, 192, 224, 224, 256, 256, 320,
        320, 384, 384, 448, 448, 512, 512, 640, 640, 768, 768, 896, 896, 1024, 1024, 1152, 1152,
        1280, 1280,
    ],
    // fscod = 1 (44.1 kHz)
    [
        69, 70, 87, 88, 104, 105, 121, 122, 139, 140, 174, 175, 208, 209, 243, 244, 278, 279, 348,
        349, 417, 418, 487, 488, 557, 558, 696, 697, 835, 836, 975, 976, 1114, 1115, 1253, 1254,
        1393, 1394,
    ],
    // fscod = 2 (32 kHz)
    [
        96, 96, 120, 120, 144, 144, 168, 168, 192, 192, 240, 240, 288, 288, 336, 336, 384, 384,
        480, 480, 576, 576, 672, 672, 768, 768, 960, 960, 1152, 1152, 1344, 1344, 1536, 1536, 1728,
        1728, 1920, 1920,
    ],
];

/// Parsed elementary-stream frame emitted by `SyncFrameParser`.
#[derive(Debug, Clone)]
pub struct ParsedFrame {
    pub bytes: Vec<u8>,
    /// PCM samples represented by this frame (512/1024/2048 for DTS, 1536 for AC-3, 256*N for E-AC-3).
    pub pcm_samples: usize,
}

/// Exact streaming syncframe parser for raw AC-3 (`0x0B77`), E-AC-3 (`0x0B77`, bsid>10),
/// and DTS Core (`0x7FFE8001`). Resyncs cleanly if arbitrary leading bytes occur.
pub struct SyncFrameParser {
    codec: FfmpegCodec,
    buf: Vec<u8>,
}

impl SyncFrameParser {
    pub fn new(codec: FfmpegCodec) -> Self {
        Self {
            codec,
            buf: Vec::with_capacity(16_384),
        }
    }

    pub fn push_bytes(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
    }

    /// Extract the next complete elementary syncframe if available.
    pub fn next_frame(&mut self) -> Option<ParsedFrame> {
        match self.codec {
            FfmpegCodec::Ac3 | FfmpegCodec::Eac3 => self.next_ac3_family_frame(),
            FfmpegCodec::Dts => self.next_dts_frame(),
        }
    }

    fn next_ac3_family_frame(&mut self) -> Option<ParsedFrame> {
        loop {
            let Some(pos) = self.buf.windows(2).position(|w| w[0] == 0x0B && w[1] == 0x77) else {
                // Discard non-matching garbage while keeping final byte in case it is 0x0B.
                if self.buf.len() > 1 {
                    let keep = self.buf[self.buf.len() - 1];
                    self.buf.clear();
                    self.buf.push(keep);
                }
                return None;
            };
            if pos > 0 {
                self.buf.drain(0..pos);
            }
            if self.buf.len() < 6 {
                return None;
            }
            let bsid = (self.buf[5] >> 3) & 0x1F;
            if bsid > 16 {
                // Invalid BSID (not AC-3 <=10 and not E-AC-3 11..16): skip false syncword.
                self.buf.drain(0..2);
                continue;
            }
            let (frame_bytes, pcm_samples) = if bsid > 10 {
                // E-AC-3 (ETSI TS 102 366 Annex E): frmsiz is 11-bit word count minus 1 in bytes 2..4.
                let frmsiz = (((self.buf[2] & 0x07) as usize) << 8) | (self.buf[3] as usize);
                let bytes = (frmsiz + 1) * 2;
                let blocks = crate::spdif::parse_eac3_num_blocks(&self.buf) as usize;
                (bytes, blocks * 256)
            } else {
                // Classic AC-3 (bsid <= 10)
                let fscod = ((self.buf[4] >> 6) & 0x03) as usize;
                let frmsizecod = (self.buf[4] & 0x3F) as usize;
                if fscod >= 3 || frmsizecod >= 38 {
                    // False syncword — skip past 0x0B77 and continue scanning.
                    self.buf.drain(0..2);
                    continue;
                }
                let bytes = AC3_FRAME_WORDS[fscod][frmsizecod] as usize * 2;
                (bytes, 1536)
            };
            if frame_bytes < 8 {
                self.buf.drain(0..2);
                continue;
            }
            if self.buf.len() < frame_bytes {
                return None;
            }
            let frame = self.buf.drain(0..frame_bytes).collect();
            return Some(ParsedFrame {
                bytes: frame,
                pcm_samples,
            });
        }
    }

    fn next_dts_frame(&mut self) -> Option<ParsedFrame> {
        loop {
            let Some(pos) = self
                .buf
                .windows(4)
                .position(|w| w == [0x7F, 0xFE, 0x80, 0x01])
            else {
                // Discard non-matching garbage while retaining trailing up to 3 bytes for split syncword.
                if self.buf.len() > 3 {
                    let tail_start = self.buf.len() - 3;
                    self.buf.drain(0..tail_start);
                }
                return None;
            };
            if pos > 0 {
                self.buf.drain(0..pos);
            }
            if self.buf.len() < 10 {
                return None;
            }
            let nblks = (((self.buf[4] & 0x01) as usize) << 6) | ((self.buf[5] >> 2) as usize);
            let fsize = (((self.buf[5] & 0x03) as usize) << 12)
                | ((self.buf[6] as usize) << 4)
                | ((self.buf[7] >> 4) as usize);
            let frame_bytes = fsize + 1;
            let pcm_samples = (nblks + 1) * 32;
            if frame_bytes < 96 || !(512..=4096).contains(&pcm_samples) {
                self.buf.drain(0..4);
                continue;
            }
            if self.buf.len() < frame_bytes {
                return None;
            }
            let frame = self.buf.drain(0..frame_bytes).collect();
            return Some(ParsedFrame {
                bytes: frame,
                pcm_samples,
            });
        }
    }
}

/// Real-time unbuffered `ffmpeg.exe` surround encoder process with dedicated writer & reader threads
/// and zero-allocation steady-state buffer recycling.
pub struct FfmpegEncoder {
    child: Child,
    pcm_tx: Option<SyncSender<Vec<u8>>>,
    pool_rx: Receiver<Vec<u8>>,
    frame_rx: Option<Receiver<ParsedFrame>>,
    writer_handle: Option<JoinHandle<()>>,
    reader_handle: Option<JoinHandle<()>>,
    stderr_handle: Option<JoinHandle<String>>,
    pub codec: FfmpegCodec,
}

impl FfmpegEncoder {
    pub fn spawn(
        ffmpeg_path: &Path,
        codec: FfmpegCodec,
        bitrate_kbps: Option<u32>,
    ) -> Result<Self, String> {
        let mut br = bitrate_kbps.unwrap_or_else(|| codec.default_bitrate_kbps());
        if br == 0 {
            return Err("bitrate must be > 0 kbps".into());
        }
        // Cap ffmpeg-dts bitrate to 1509 kbps so 512-sample frames stay <= 2012 bytes (IEC Type I ceiling = 2040 bytes).
        if codec == FfmpegCodec::Dts && br > 1509 {
            br = 1509;
        }
        let br_arg = format!("{br}k");

        let mut args: Vec<String> = vec![
            "-hide_banner".into(),
            "-loglevel".into(),
            "error".into(),
            "-avioflags".into(),
            "direct".into(),
            "-fflags".into(),
            "nobuffer".into(),
            "-flags".into(),
            "low_delay".into(),
            "-probesize".into(),
            "32".into(),
            "-analyzeduration".into(),
            "0".into(),
            "-f".into(),
            "f32le".into(),
            "-ar".into(),
            "48000".into(),
            "-ac".into(),
            "6".into(),
            "-channel_layout".into(),
            "5.1(side)".into(),
            "-i".into(),
            "pipe:0".into(),
        ];

        let out_fmt = match codec {
            FfmpegCodec::Eac3 => {
                args.extend(["-c:a".into(), "eac3".into()]);
                "eac3"
            }
            FfmpegCodec::Ac3 => {
                args.extend(["-c:a".into(), "ac3".into()]);
                "ac3"
            }
            FfmpegCodec::Dts => {
                args.extend(["-c:a".into(), "dca".into(), "-strict".into(), "-2".into()]);
                "dts"
            }
        };
        args.extend([
            "-b:a".into(),
            br_arg,
            "-avioflags".into(),
            "direct".into(),
            "-flush_packets".into(),
            "1".into(),
            "-f".into(),
            out_fmt.into(),
            "pipe:1".into(),
        ]);

        let mut child = Command::new(ffmpeg_path)
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("failed to spawn {}: {e}", ffmpeg_path.display()))?;

        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| "ffmpeg stdin unavailable".to_string())?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| "ffmpeg stdout unavailable".to_string())?;
        let mut stderr_pipe = child.stderr.take();

        let (pcm_tx, pcm_rx) = mpsc::sync_channel::<Vec<u8>>(8);
        let (pool_tx, pool_rx) = mpsc::sync_channel::<Vec<u8>>(10);
        let blk_bytes = codec.block_samples() * 24;
        for _ in 0..8 {
            let _ = pool_tx.try_send(Vec::with_capacity(blk_bytes));
        }
        let (frame_tx, frame_rx) = mpsc::sync_channel::<ParsedFrame>(256);

        let writer_handle = match thread::Builder::new()
            .name("ffmpeg-writer".into())
            .spawn(move || {
                while let Ok(mut chunk) = pcm_rx.recv() {
                    let err = stdin.write_all(&chunk).is_err() || stdin.flush().is_err();
                    chunk.clear();
                    let _ = pool_tx.try_send(chunk);
                    if err {
                        break;
                    }
                }
            }) {
            Ok(h) => h,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("spawn ffmpeg-writer failed: {e}"));
            }
        };

        let reader_handle = match thread::Builder::new()
            .name("ffmpeg-reader".into())
            .spawn(move || {
                let mut parser = SyncFrameParser::new(codec);
                let mut tmp = [0u8; 4096];
                loop {
                    match stdout.read(&mut tmp) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            parser.push_bytes(&tmp[..n]);
                            while let Some(frame) = parser.next_frame() {
                                if frame_tx.send(frame).is_err() {
                                    return;
                                }
                            }
                        }
                    }
                }
            }) {
            Ok(h) => h,
            Err(e) => {
                drop(pcm_tx);
                let _ = child.kill();
                let _ = child.wait();
                let _ = writer_handle.join();
                return Err(format!("spawn ffmpeg-reader failed: {e}"));
            }
        };

        let stderr_handle = thread::Builder::new()
            .name("ffmpeg-stderr".into())
            .spawn(move || {
                let mut captured = Vec::new();
                if let Some(ref mut s) = stderr_pipe {
                    let mut buf = [0u8; 512];
                    while let Ok(n) = s.read(&mut buf) {
                        if n == 0 {
                            break;
                        }
                        if captured.len() < 4096 {
                            let take = n.min(4096 - captured.len());
                            captured.extend_from_slice(&buf[..take]);
                        }
                    }
                }
                String::from_utf8_lossy(&captured).trim().to_string()
            })
            .ok();

        Ok(Self {
            child,
            pcm_tx: Some(pcm_tx),
            pool_rx,
            frame_rx: Some(frame_rx),
            writer_handle: Some(writer_handle),
            reader_handle: Some(reader_handle),
            stderr_handle,
            codec,
        })
    }

    /// Submit one 5.1 `[FL, FR, FC, LFE, SL, SR]` f32 PCM block to FFmpeg (zero steady-state allocs).
    pub fn push_pcm_block(&self, frames: &[[f32; 6]]) -> Result<(), String> {
        let Some(ref tx) = self.pcm_tx else {
            return Err("ffmpeg encoder already closed".into());
        };
        let need = frames.len() * 24;
        let mut bytes = self
            .pool_rx
            .try_recv()
            .unwrap_or_else(|_| Vec::with_capacity(need));
        bytes.clear();
        if bytes.capacity() < need {
            bytes.reserve(need - bytes.len());
        }
        for f in frames {
            for &s in f {
                bytes.extend_from_slice(&s.to_le_bytes());
            }
        }
        tx.send(bytes)
            .map_err(|_| "ffmpeg writer channel closed".to_string())
    }

    /// Non-blocking drain of any completed elementary frames currently ready.
    ///
    /// Returns `Ok(Some(frame))` when a frame is ready, `Ok(None)` when the queue is empty,
    /// or `Err(())` if the FFmpeg reader thread disconnected (subprocess exited/crashed).
    pub fn try_recv_frame(&self) -> Result<Option<ParsedFrame>, ()> {
        let Some(ref rx) = self.frame_rx else {
            return Err(());
        };
        match rx.try_recv() {
            Ok(f) => Ok(Some(f)),
            Err(mpsc::TryRecvError::Empty) => Ok(None),
            Err(mpsc::TryRecvError::Disconnected) => Err(()),
        }
    }

    /// Terminate the FFmpeg subprocess cleanly, reap all worker threads, and return any captured stderr.
    pub fn shutdown_and_collect_stderr(mut self) -> String {
        // Close stdin and kill child BEFORE dropping `frame_rx` so FFmpeg never hits a broken stdout pipe
        // while still alive and logs zero spurious pipe errors; `frame_rx` drop then unblocks `reader_handle`.
        self.pcm_tx.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.frame_rx.take();
        if let Some(h) = self.writer_handle.take() {
            let _ = h.join();
        }
        if let Some(h) = self.reader_handle.take() {
            let _ = h.join();
        }
        if let Some(h) = self.stderr_handle.take()
            && let Ok(msg) = h.join()
        {
            return msg.trim().to_string();
        }
        String::new()
    }

    /// Close stdin so FFmpeg flushes remaining frames, drain `frame_rx` to EOF FIRST
    /// (preventing pipe deadlocks), then cleanly reap threads, child process, and stderr.
    pub fn finish_and_drain_with_stderr(mut self) -> (Vec<ParsedFrame>, String) {
        // Close stdin by dropping pcm_tx; writer_handle finishes naturally as we drain stdout.
        self.pcm_tx.take();
        let mut frames = Vec::new();
        if let Some(rx) = self.frame_rx.take() {
            while let Ok(f) = rx.recv() {
                frames.push(f);
            }
        }
        if let Some(h) = self.writer_handle.take() {
            let _ = h.join();
        }
        if let Some(h) = self.reader_handle.take() {
            let _ = h.join();
        }
        let _ = self.child.wait();
        let stderr = if let Some(h) = self.stderr_handle.take()
            && let Ok(msg) = h.join()
        {
            msg.trim().to_string()
        } else {
            String::new()
        };
        (frames, stderr)
    }

    /// Close stdin so FFmpeg flushes remaining frames, drain `frame_rx` to EOF FIRST
    /// (preventing pipe deadlocks), then cleanly reap threads and child process.
    pub fn finish_and_drain(self) -> Vec<ParsedFrame> {
        let (frames, msg) = self.finish_and_drain_with_stderr();
        if !msg.is_empty() {
            eprintln!("[ffmpeg stderr] {msg}");
        }
        frames
    }
}

impl Drop for FfmpegEncoder {
    fn drop(&mut self) {
        // Drop stdin and kill child BEFORE dropping `frame_rx` so neither worker blocks on `send()`
        // and FFmpeg exits cleanly without writing broken-pipe errors to stderr.
        self.pcm_tx.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.frame_rx.take();
        if let Some(h) = self.writer_handle.take() {
            let _ = h.join();
        }
        if let Some(h) = self.reader_handle.take() {
            let _ = h.join();
        }
        if let Some(h) = self.stderr_handle.take() {
            let _ = h.join();
        }
    }
}

/// Packetize one parsed FFmpeg elementary frame into `iec_buf` using the codec's IEC 61937 framing.
pub fn pack_ffmpeg_frame(
    codec: FfmpegCodec,
    fr: &ParsedFrame,
    eac3_pkt: &mut Eac3Packetizer,
    iec_buf: &mut Vec<u8>,
) -> Result<Option<BurstInfo>, SpdifError> {
    match codec {
        FfmpegCodec::Ac3 => pack_ac3_into(&fr.bytes, iec_buf).map(Some),
        FfmpegCodec::Dts => pack_dts_into(&fr.bytes, fr.pcm_samples, iec_buf).map(Some),
        FfmpegCodec::Eac3 => eac3_pkt.push_frame(&fr.bytes, iec_buf),
    }
}

/// Self-calibrating FFmpeg pipe residency pacer shared by `--test-sync` and `--run`.
///
/// Measures FFmpeg's steady-state internal buffering (`baseline_in_flight`) once Frame #1 emerges
/// instead of assuming zero residency, preventing post-Frame-1 deadlocks while bounding in-transit
/// blocks above baseline (`1` block normal, `2` blocks when `iec_queued < burst_stereo_frames`)
/// and buffering up to `2` bursts (`(initial_burst_stereo * 2).max(dma_floor)`) against 3 ms DMA drains.
pub struct FfmpegPacer {
    block_stereo_frames: usize,
    burst_stereo_frames: usize,
    iec_high_water: usize,
    in_flight_stereo: usize,
    baseline_in_flight: Option<usize>,
    starve_waits: u32,
    just_pushed: bool,
}

impl FfmpegPacer {
    #[inline]
    fn compute_high_water(
        block_stereo_frames: usize,
        burst_stereo_frames: usize,
        dma_floor: usize,
    ) -> usize {
        // `Eac3` (6144) and `Ac3` (1536) already give >= 64 ms at `2 * burst`; 512-sample `FfmpegDts`
        // (10.67 ms/burst) needs >= 4096 frames to cover FFmpeg's 98 KB (`f32le` pipe:0) batch quantum.
        let min_pipe_quantum = if block_stereo_frames < 1536 { 4096 } else { 0 };
        burst_stereo_frames
            .saturating_mul(2)
            .max(dma_floor)
            .max(min_pipe_quantum)
    }

    pub fn new(
        block_stereo_frames: usize,
        initial_burst_stereo: usize,
        dma_floor: usize,
    ) -> Self {
        let block_stereo_frames = block_stereo_frames.max(1);
        let burst_stereo_frames = initial_burst_stereo.max(1);
        let iec_high_water =
            Self::compute_high_water(block_stereo_frames, burst_stereo_frames, dma_floor);
        Self {
            block_stereo_frames,
            burst_stereo_frames,
            iec_high_water,
            in_flight_stereo: 0,
            baseline_in_flight: None,
            starve_waits: 0,
            just_pushed: false,
        }
    }

    #[inline]
    pub fn on_frame_drained(&mut self, produced_stereo: usize) {
        self.in_flight_stereo = self.in_flight_stereo.saturating_sub(produced_stereo);
        self.starve_waits = 0;
        self.just_pushed = false;
    }

    #[inline]
    pub fn after_drain_batch(&mut self, got_any_in_batch: bool) {
        if !got_any_in_batch {
            return;
        }
        match self.baseline_in_flight {
            None => {
                self.baseline_in_flight = Some(self.in_flight_stereo);
            }
            Some(base) if self.in_flight_stereo < base => {
                self.baseline_in_flight = Some(self.in_flight_stereo);
            }
            Some(_) => {}
        }
    }

    #[inline]
    pub fn set_burst_stereo(&mut self, burst_stereo_frames: usize, dma_floor: usize) {
        self.burst_stereo_frames = burst_stereo_frames.max(1);
        self.iec_high_water = Self::compute_high_water(
            self.block_stereo_frames,
            self.burst_stereo_frames,
            dma_floor,
        );
    }

    #[inline]
    pub fn should_throttle(&mut self, iec_queued: usize) -> bool {
        if iec_queued >= self.iec_high_water {
            self.just_pushed = false;
            return true;
        }
        match self.baseline_in_flight {
            None => {
                let prime_limit = ((self.starve_waits as usize / 2) + 2)
                    .min(8)
                    .saturating_mul(self.block_stereo_frames);
                if self.in_flight_stereo >= prime_limit {
                    if self.just_pushed {
                        self.just_pushed = false;
                        return true;
                    }
                    self.starve_waits = self.starve_waits.saturating_add(1);
                    true
                } else {
                    false
                }
            }
            Some(base) => {
                let transit_allowance = if iec_queued < self.burst_stereo_frames {
                    self.block_stereo_frames.saturating_mul(2)
                } else {
                    self.block_stereo_frames
                };
                let max_in_flight = base.saturating_add(transit_allowance);
                if self.in_flight_stereo >= max_in_flight {
                    if self.just_pushed {
                        self.just_pushed = false;
                        return true;
                    }
                    let sub_block_batch = self.block_stereo_frames < 1536;
                    let low_fifo = if sub_block_batch {
                        iec_queued < self.iec_high_water
                    } else {
                        iec_queued < self.burst_stereo_frames
                    };
                    let heal_waits = if sub_block_batch { 2 } else { 4 };
                    if low_fifo {
                        self.starve_waits = self.starve_waits.saturating_add(1);
                        if self.starve_waits >= heal_waits {
                            self.baseline_in_flight = Some(
                                base.saturating_add(self.block_stereo_frames)
                                    .min(self.block_stereo_frames.saturating_mul(8)),
                            );
                            self.starve_waits = 0;
                            return false;
                        }
                    }
                    return true;
                }
                self.starve_waits = 0;
                false
            }
        }
    }

    #[inline]
    pub fn on_block_pushed(&mut self) {
        self.in_flight_stereo = self.in_flight_stereo.saturating_add(self.block_stereo_frames);
        self.just_pushed = true;
    }

    #[inline]
    pub fn in_flight_stereo(&self) -> usize {
        self.in_flight_stereo
    }

    #[inline]
    pub fn baseline_in_flight(&self) -> Option<usize> {
        self.baseline_in_flight
    }

    #[inline]
    #[allow(dead_code)]
    pub fn iec_high_water(&self) -> usize {
        self.iec_high_water
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn syncframe_parser_splits_ac3_and_eac3_and_dts() {
        // AC-3 48kHz 640kbps: fscod=0, frmsizecod=36 -> 1280 words = 2560 bytes
        let mut ac3 = vec![0xAAu8; 2560];
        ac3[0] = 0x0B;
        ac3[1] = 0x77;
        ac3[4] = 36; // fscod=0, frmsizecod=36
        ac3[5] = 8 << 3; // bsid=8
        let mut stream = vec![0x00, 0xFF]; // leading garbage
        stream.extend_from_slice(&ac3);
        stream.extend_from_slice(&ac3);
        let mut p = SyncFrameParser::new(FfmpegCodec::Ac3);
        p.push_bytes(&stream[..1000]);
        assert!(p.next_frame().is_none());
        p.push_bytes(&stream[1000..]);
        let f1 = p.next_frame().unwrap();
        let f2 = p.next_frame().unwrap();
        assert!(p.next_frame().is_none());
        assert_eq!(f1.bytes.len(), 2560);
        assert_eq!(f1.pcm_samples, 1536);
        assert_eq!(f2.bytes.len(), 2560);

        // E-AC-3: bsid=16, frmsiz=255 -> 512 bytes, 2 blocks (512 PCM samples)
        let mut eac3 = vec![0x55u8; 512];
        eac3[0] = 0x0B;
        eac3[1] = 0x77;
        eac3[2] = 0x00;
        eac3[3] = 0xFF; // frmsiz=255 -> (255+1)*2 = 512 bytes
        eac3[4] = 0x10; // fscod=0, numblkscod=1 -> 2 blocks
        eac3[5] = 16 << 3; // bsid=16
        let mut pe = SyncFrameParser::new(FfmpegCodec::Eac3);
        pe.push_bytes(&eac3);
        let fe = pe.next_frame().unwrap();
        assert_eq!(fe.bytes.len(), 512);
        assert_eq!(fe.pcm_samples, 512);

        // DTS Core: 512 samples (nblks=15), fsize=2011 -> 2012 bytes
        let mut dts = vec![0u8; 2012];
        dts[0..4].copy_from_slice(&[0x7F, 0xFE, 0x80, 0x01]);
        // ftype=1 (bit7), short=31 (bits 6..2), cpf=0 (bit1), nblks[6]=0 (bit0) -> 0xFC
        dts[4] = 0xFC;
        // nblks[5..0]=15 (001111 << 2 = 0x3C), fsize[13..12] = (2011 >> 12) = 0 -> 0x3C
        let fsize = 2011usize;
        dts[5] = ((15 & 0x3F) << 2) as u8 | ((fsize >> 12) & 0x03) as u8;
        dts[6] = ((fsize >> 4) & 0xFF) as u8;
        dts[7] = ((fsize & 0x0F) << 4) as u8;
        let mut pd = SyncFrameParser::new(FfmpegCodec::Dts);
        pd.push_bytes(&dts);
        let fd = pd.next_frame().unwrap();
        assert_eq!(fd.bytes.len(), 2012);
        assert_eq!(fd.pcm_samples, 512);
    }

    #[test]
    fn ffmpeg_encoder_roundtrip_eac3_ac3_and_dts_without_deadlock() {
        let Some(ff) = discover_ffmpeg(None) else {
            return;
        };
        for codec in [FfmpegCodec::Eac3, FfmpegCodec::Ac3, FfmpegCodec::Dts] {
            let blk = codec.block_samples();
            let pcm: Vec<[f32; 6]> = (0..blk)
                .map(|i| {
                    let t = i as f32 / 48_000.0;
                    let s = (2.0 * std::f32::consts::PI * 440.0 * t).sin() * 0.3;
                    [s, 0.0, 0.0, 0.0, 0.0, 0.0]
                })
                .collect();
            let enc = FfmpegEncoder::spawn(&ff, codec, None).expect("spawn ffmpeg encoder");
            let mut frames = Vec::new();
            for _ in 0..32 {
                enc.push_pcm_block(&pcm).expect("push_pcm_block");
                while let Ok(Some(fr)) = enc.try_recv_frame() {
                    frames.push(fr);
                }
            }
            let (tail_frames, stderr) = enc.finish_and_drain_with_stderr();
            assert!(
                stderr.is_empty(),
                "{codec:?} emitted unexpected ffmpeg stderr (check -avioflags direct): {stderr}"
            );
            frames.extend(tail_frames);
            assert!(
                frames.len() >= 30,
                "{codec:?} produced too few frames: {}",
                frames.len()
            );
            match codec {
                FfmpegCodec::Eac3 | FfmpegCodec::Ac3 => {
                    assert!(frames
                        .iter()
                        .all(|f| f.bytes.len() >= 6 && f.bytes[0] == 0x0B && f.bytes[1] == 0x77));
                }
                FfmpegCodec::Dts => {
                    assert!(frames.iter().all(|f| {
                        f.bytes.len() == 2012
                            && f.pcm_samples == 512
                            && f.bytes[0..4] == [0x7F, 0xFE, 0x80, 0x01]
                    }));
                }
            }
        }
    }

    #[test]
    fn ffmpeg_pacer_self_calibrates_and_heals_without_deadlock() {
        let block = 6144usize;
        let mut pacer = FfmpegPacer::new(block, block, 1152);
        assert_eq!(pacer.iec_high_water(), block * 2);
        assert_eq!(pacer.baseline_in_flight(), None);

        // Priming: allows 2 blocks initially; immediate post-push check clears `just_pushed` without incrementing `starve_waits`.
        assert!(!pacer.should_throttle(0));
        pacer.on_block_pushed();
        assert!(!pacer.should_throttle(0));
        pacer.on_block_pushed();
        assert!(pacer.should_throttle(0)); // clears just_pushed (starve_waits = 0)
        assert!(pacer.should_throttle(0)); // starve_waits = 1
        assert!(pacer.should_throttle(0)); // starve_waits = 2 -> prime_limit = 3*block
        assert!(!pacer.should_throttle(0));
        pacer.on_block_pushed();
        assert_eq!(pacer.in_flight_stereo(), block * 3);

        // Frame #1 arrives: 2 blocks remain resident inside FFmpeg -> baseline = 2*block.
        pacer.on_frame_drained(block);
        pacer.after_drain_batch(true);
        assert_eq!(pacer.baseline_in_flight(), Some(block * 2));
        assert_eq!(pacer.in_flight_stereo(), block * 2);

        // Even if iec_queued drops to 0, steady state must NOT deadlock: allows 2 blocks above base.
        assert!(!pacer.should_throttle(0));
        pacer.on_block_pushed();
        assert!(!pacer.should_throttle(0));
        pacer.on_block_pushed();
        assert!(pacer.should_throttle(0)); // clears just_pushed

        // Self-heal after 4 starved ticks while iec_queued < burst_stereo_frames.
        assert!(pacer.should_throttle(0)); // 1
        assert!(pacer.should_throttle(0)); // 2
        assert!(pacer.should_throttle(0)); // 3
        assert!(!pacer.should_throttle(0)); // 4 -> baseline bumps to 3*block
        assert_eq!(pacer.baseline_in_flight(), Some(block * 3));

        // Lower baseline automatically when FFmpeg drains deeper than base.
        pacer.on_frame_drained(block * 2);
        pacer.after_drain_batch(true);
        assert_eq!(pacer.baseline_in_flight(), Some(block * 2));

        // High-water guard throttles regardless of in-flight residency.
        assert!(pacer.should_throttle(block * 2));

        // 512-sample FFmpeg DCA sets 4096-frame high-water and faster 2-wait self-heal.
        let mut dts_pacer = FfmpegPacer::new(512, 512, 320);
        assert_eq!(dts_pacer.iec_high_water(), 4096);
        assert!(!dts_pacer.should_throttle(0));
        dts_pacer.on_block_pushed();
        assert!(!dts_pacer.should_throttle(0));
        dts_pacer.on_block_pushed();
        dts_pacer.on_frame_drained(512);
        dts_pacer.after_drain_batch(true);
        assert_eq!(dts_pacer.baseline_in_flight(), Some(512));
        dts_pacer.on_block_pushed();
        dts_pacer.on_block_pushed();
        assert!(dts_pacer.should_throttle(1024)); // clears just_pushed
        assert!(dts_pacer.should_throttle(1024)); // wait 1 (< iec_high_water)
        assert!(!dts_pacer.should_throttle(1024)); // wait 2 -> heals baseline to 1024
        assert_eq!(dts_pacer.baseline_in_flight(), Some(1024));

        // Dynamic burst update (eac3 low-block mode) and clamped zero burst guard.
        pacer.set_burst_stereo(2048, 1152);
        assert_eq!(pacer.iec_high_water(), 4096);
        let mut zero_pacer = FfmpegPacer::new(1536, 0, 0);
        assert_eq!(zero_pacer.iec_high_water(), 2);
        zero_pacer.set_burst_stereo(0, 0);
        assert_eq!(zero_pacer.iec_high_water(), 2);
    }

    #[test]
    fn ffmpeg_pacer_streams_80_continuous_frames_without_deadlock_or_underrun() {
        use std::time::{Duration, Instant};
        use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};

        use crate::dsp::iec_fifo;
        use crate::spdif::push_iec_bytes_to_fifo;

        struct Timer1ms(bool);
        impl Drop for Timer1ms {
            fn drop(&mut self) {
                if self.0 {
                    // SAFETY: Balanced with `timeBeginPeriod(1)` when `self.0` succeeded in `new`.
                    let _ = unsafe { timeEndPeriod(1) };
                }
            }
        }
        // SAFETY: WinMM `timeBeginPeriod(1)` is process-wide, thread-safe, and paired by `Timer1ms::drop`.
        let _timer = Timer1ms(unsafe { timeBeginPeriod(1) } == 0);

        let Some(ff_path) = discover_ffmpeg(None) else {
            return;
        };

        for (codec, tick_frames, carrier_mult, burst_stereo) in [
            (FfmpegCodec::Eac3, 576usize, 4usize, 6144usize),
            (FfmpegCodec::Ac3, 160usize, 1usize, 1536usize),
            (FfmpegCodec::Dts, 160usize, 1usize, 512usize),
        ] {
            let blk_samples = codec.block_samples();
            let block_stereo_frames = blk_samples * carrier_mult;
            let dma_floor = tick_frames * 2;

            let pcm: Vec<[f32; 6]> = (0..blk_samples)
                .map(|i| {
                    let t = i as f32 / 48_000.0;
                    let s = (2.0 * std::f32::consts::PI * 440.0 * t).sin() * 0.25;
                    [s, s * 0.5, 0.0, 0.0, 0.0, 0.0]
                })
                .collect();

            let enc = FfmpegEncoder::spawn(&ff_path, codec, None).expect("spawn ffmpeg encoder");
            let mut pacer = FfmpegPacer::new(block_stereo_frames, burst_stereo, dma_floor);
            let mut eac3_pkt = Eac3Packetizer::new(false);
            let (mut iec_tx, mut iec_rx) = iec_fifo(65_536);
            let mut iec_buf = Vec::with_capacity(24_576);
            let mut pop_scratch = vec![0u32; tick_frames];

            let min_burst = burst_stereo.max(tick_frames);
            let mut primed = false;
            let mut burst_offset = 0usize;
            let mut skip_orphan = 0usize;
            let mut out_underruns = 0u64;
            let mut popped_stereo = 0usize;
            let target_stereo = burst_stereo * 80;

            let start = Instant::now();
            let tick_dur = Duration::from_millis(3);
            let mut tick_idx = 0u64;

            while popped_stereo < target_stereo {
                assert!(
                    start.elapsed() < Duration::from_secs(5),
                    "{codec:?} deadlocked or exceeded 5s budget (popped={popped_stereo}/{target_stereo}, in_flight={}, baseline={:?}, iec_avail={})",
                    pacer.in_flight_stereo(),
                    pacer.baseline_in_flight(),
                    iec_rx.available()
                );

                // 1. Drain completed FFmpeg frames and push packed IEC bursts to FIFO.
                let mut got_any = false;
                loop {
                    match enc.try_recv_frame() {
                        Ok(Some(fr)) => {
                            got_any = true;
                            pacer.on_frame_drained(fr.pcm_samples * carrier_mult);
                            if let Some(_binfo) =
                                pack_ffmpeg_frame(codec, &fr, &mut eac3_pkt, &mut iec_buf)
                                    .expect("pack_ffmpeg_frame")
                            {
                                assert!(
                                    push_iec_bytes_to_fifo(&iec_buf, &mut iec_tx),
                                    "{codec:?} iec_fifo overflow"
                                );
                            }
                        }
                        Ok(None) => break,
                        Err(()) => panic!("{codec:?} ffmpeg subprocess exited unexpectedly"),
                    }
                }
                pacer.after_drain_batch(got_any);

                // 2. Push PCM blocks permitted by FfmpegPacer.
                let was_calibrated = pacer.baseline_in_flight().is_some();
                let mut blocks_pushed_this_tick = 0usize;
                loop {
                    let iec_queued = iec_tx.capacity() - iec_tx.free_space();
                    if pacer.should_throttle(iec_queued) {
                        break;
                    }
                    enc.push_pcm_block(&pcm).expect("push_pcm_block");
                    pacer.on_block_pushed();
                    blocks_pushed_this_tick += 1;
                    if blocks_pushed_this_tick > 16 {
                        panic!("{codec:?} runaway block push in single tick");
                    }
                }
                if was_calibrated {
                    assert!(
                        blocks_pushed_this_tick <= 2,
                        "{codec:?} burst-dumped {blocks_pushed_this_tick} blocks in a single tick after calibration"
                    );
                }

                // 3. Simulated 3 ms WASAPI Exclusive DMA callback.
                if skip_orphan > 0 {
                    let skipped = iec_rx.skip(skip_orphan);
                    skip_orphan -= skipped;
                }
                if !primed && skip_orphan == 0 && iec_rx.available() >= min_burst {
                    primed = true;
                    burst_offset = 0;
                }
                if primed {
                    if iec_rx.available() >= tick_frames {
                        let got = iec_rx.pop_slice(&mut pop_scratch);
                        assert_eq!(got, tick_frames);
                        burst_offset = (burst_offset + tick_frames) % burst_stereo;
                        popped_stereo += tick_frames;
                    } else {
                        let orphan = if burst_offset == 0 {
                            0
                        } else {
                            burst_stereo - burst_offset
                        };
                        if orphan > 0 {
                            let skipped = iec_rx.skip(orphan);
                            skip_orphan = orphan - skipped;
                        }
                        burst_offset = 0;
                        primed = false;
                        out_underruns += 1;
                    }
                }

                tick_idx += 1;
                let next_deadline = start + tick_dur * (tick_idx as u32);
                let now = Instant::now();
                if now < next_deadline {
                    thread::sleep(next_deadline - now);
                }
            }

            assert!(
                pacer.baseline_in_flight().is_some(),
                "{codec:?} never calibrated baseline_in_flight"
            );
            assert_eq!(
                out_underruns, 0,
                "{codec:?} experienced {out_underruns} steady-state underruns over 80 bursts"
            );
            let stderr = enc.shutdown_and_collect_stderr();
            assert!(
                stderr.is_empty(),
                "{codec:?} emitted unexpected ffmpeg stderr during 80-frame stream: {stderr}"
            );
        }
    }

    #[test]
    fn capture_paced_run_bridge_loop_has_zero_post_prime_in_and_out_underruns() {
        use std::time::{Duration, Instant};
        use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};

        use crate::dsp::{DriftController, PopStatus, iec_fifo, pcm_ring};
        use crate::spdif::push_iec_bytes_to_fifo;

        struct Timer1ms(bool);
        impl Drop for Timer1ms {
            fn drop(&mut self) {
                if self.0 {
                    // SAFETY: Balanced with `timeBeginPeriod(1)` when `self.0` succeeded.
                    let _ = unsafe { timeEndPeriod(1) };
                }
            }
        }
        // SAFETY: WinMM `timeBeginPeriod(1)` is process-wide, thread-safe, and paired by `Timer1ms::drop`.
        let _timer = Timer1ms(unsafe { timeBeginPeriod(1) } == 0);

        let Some(ff_path) = discover_ffmpeg(None) else {
            return;
        };

        for (codec, out_tick_frames, carrier_mult, burst_stereo) in [
            (FfmpegCodec::Eac3, 576usize, 4usize, 6144usize),
            (FfmpegCodec::Ac3, 144usize, 1usize, 1536usize),
            (FfmpegCodec::Dts, 144usize, 1usize, 512usize),
        ] {
            let blk_samples = codec.block_samples();
            let block_stereo_frames = blk_samples * carrier_mult;
            let dma_floor = out_tick_frames * 2;
            let margin_frames = (blk_samples / 2).max(256);

            let (mut pcm_tx, mut pcm_rx) = pcm_ring(16_384);
            let mut drift = DriftController::new(blk_samples, margin_frames);
            // Pre-fill capture ring at DriftController target fill (exact `--run` steady-state entry).
            let target_fill = drift.target_frames().round() as usize;
            let cap_tick_frames = 144usize; // 3.00 ms @ 48 kHz 1.0x real-time capture
            let cap_chunk = vec![[0.1f32, -0.1, 0.0, 0.0, 0.05, -0.05]; cap_tick_frames];
            let prefill_chunk = vec![[0.1f32, -0.1, 0.0, 0.0, 0.05, -0.05]; target_fill];
            assert_eq!(pcm_tx.push_slice(&prefill_chunk), target_fill);

            let enc = FfmpegEncoder::spawn(&ff_path, codec, None).expect("spawn ffmpeg encoder");
            let mut pacer = FfmpegPacer::new(block_stereo_frames, burst_stereo, dma_floor);
            let mut eac3_pkt = Eac3Packetizer::new(false);
            let (mut iec_tx, mut iec_rx) = iec_fifo(65_536);
            let mut iec_buf = Vec::with_capacity(24_576);
            let mut pcm_block = vec![[0.0f32; 6]; blk_samples];
            let mut pop_scratch = vec![0u32; out_tick_frames];

            let min_burst = burst_stereo.max(out_tick_frames);
            let mut out_primed = false;
            let mut burst_offset = 0usize;
            let mut skip_orphan = 0usize;
            let mut out_underruns = 0u64;
            let mut post_prime_in_underruns = 0u64;
            let mut popped_stereo = 0usize;
            let target_stereo = burst_stereo * 40;

            let start = Instant::now();
            let tick_dur = Duration::from_millis(3);
            let mut tick_idx = 0u64;

            while popped_stereo < target_stereo {
                assert!(
                    start.elapsed() < Duration::from_secs(5),
                    "{codec:?} capture-paced bridge timed out (popped={popped_stereo}/{target_stereo}, in_flight={}, baseline={:?})",
                    pacer.in_flight_stereo(),
                    pacer.baseline_in_flight()
                );

                // 1.0x real-time capture producer (144 samples per 3 ms @ 48 kHz).
                let _ = pcm_tx.push_slice(&cap_chunk);

                // Drain FFmpeg outputs.
                let mut got_any = false;
                loop {
                    match enc.try_recv_frame() {
                        Ok(Some(fr)) => {
                            got_any = true;
                            pacer.on_frame_drained(fr.pcm_samples * carrier_mult);
                            if let Some(_binfo) =
                                pack_ffmpeg_frame(codec, &fr, &mut eac3_pkt, &mut iec_buf)
                                    .expect("pack_ffmpeg_frame")
                            {
                                assert!(push_iec_bytes_to_fifo(&iec_buf, &mut iec_tx));
                            }
                        }
                        Ok(None) => break,
                        Err(()) => panic!("{codec:?} ffmpeg exited unexpectedly"),
                    }
                }
                pacer.after_drain_batch(got_any);

                // Mirror `run_bridge` pacing + capture-yield guard.
                loop {
                    let iec_queued = iec_tx.capacity() - iec_tx.free_space();
                    if pacer.should_throttle(iec_queued) {
                        break;
                    }
                    if pacer.baseline_in_flight().is_some()
                        && iec_queued >= dma_floor
                        && pcm_rx.available() < blk_samples
                    {
                        break;
                    }
                    let status = drift.pop_block(&mut pcm_rx, &mut pcm_block);
                    if pacer.baseline_in_flight().is_some() && status == PopStatus::Underrun {
                        post_prime_in_underruns += 1;
                    }
                    enc.push_pcm_block(&pcm_block).expect("push_pcm_block");
                    pacer.on_block_pushed();
                }

                // Simulated 3 ms WASAPI Exclusive DMA callback.
                if skip_orphan > 0 {
                    let skipped = iec_rx.skip(skip_orphan);
                    skip_orphan -= skipped;
                }
                if !out_primed && skip_orphan == 0 && iec_rx.available() >= min_burst {
                    out_primed = true;
                    burst_offset = 0;
                }
                if out_primed {
                    if iec_rx.available() >= out_tick_frames {
                        let _ = iec_rx.pop_slice(&mut pop_scratch);
                        burst_offset = (burst_offset + out_tick_frames) % burst_stereo;
                        popped_stereo += out_tick_frames;
                    } else {
                        let orphan = if burst_offset == 0 {
                            0
                        } else {
                            burst_stereo - burst_offset
                        };
                        if orphan > 0 {
                            let skipped = iec_rx.skip(orphan);
                            skip_orphan = orphan - skipped;
                        }
                        burst_offset = 0;
                        out_primed = false;
                        out_underruns += 1;
                    }
                }

                tick_idx += 1;
                let next_deadline = start + tick_dur * (tick_idx as u32);
                let now = Instant::now();
                if now < next_deadline {
                    thread::sleep(next_deadline - now);
                }
            }

            assert!(pacer.baseline_in_flight().is_some());
            assert_eq!(
                post_prime_in_underruns, 0,
                "{codec:?} suffered {post_prime_in_underruns} post-prime capture in_underrun dropouts"
            );
            assert_eq!(
                out_underruns, 0,
                "{codec:?} suffered {out_underruns} output underruns under 1.0x capture"
            );
            let stderr = enc.shutdown_and_collect_stderr();
            assert!(stderr.is_empty(), "{codec:?} unexpected stderr: {stderr}");
        }
    }
}

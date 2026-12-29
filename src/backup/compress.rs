//! Pure-Rust multi-threaded LZ4 Frame v1.9 (`0x184D_2204`) + POSIX USTAR/PAX `.tar.lz4` engine
//! and granular backup compression rule/state primitives.
//!
//! Shared by both `src/backup/*` (granular folder/subfolder/file `.tar.lz4` backup packaging)
//! and `src/files/*` (smart 1-click extraction & archiving).

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use windows::core::HSTRING;
use windows::Win32::Foundation::{FILETIME, HANDLE};
use windows::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, SetFileTime, FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
};

use super::index::atomic_replace;
use super::plan::{eq_fold, inside};
use super::snapshots::has_reparse_point as snapshots_has_reparse_point;
use crate::files::archive::sanitize_archive_rel_path;

// ============================================================================
// Constants
// ============================================================================

pub const LZ4_FRAME_MAGIC: u32 = 0x184D_2204;
pub const LZ4_SKIPPABLE_MAGIC_LOW: u32 = 0x184D_2A50;
pub const LZ4_SKIPPABLE_MAGIC_HIGH: u32 = 0x184D_2A5F;

/// Official LZ4 Frame v1.9 FLG byte:
/// Version = 01 (bits 7..6), B.Indep = 1 (bit 5), B.Checksum = 0 (bit 4),
/// C.Size = 0 (bit 3), C.Checksum = 1 (bit 2), Reserved = 0 (bit 1), DictID = 0 (bit 0).
pub const LZ4_FLG_DEFAULT: u8 = 0x64;

/// Official LZ4 Frame v1.9 BD byte: Block MaxSize = 4 MiB (`7 << 4`).
pub const LZ4_BD_4MIB: u8 = 0x70;

pub const LZ4_BLOCK_SIZE_4MIB: usize = 4 * 1024 * 1024;
const LZ4_PROBE_LEN: usize = 64 * 1024;
const LZ4_HASH_LOG: usize = 14;
const LZ4_HASH_SIZE: usize = 1 << LZ4_HASH_LOG; // 16384 * 4 = 64 KiB
const LZ4_MIN_MATCH: usize = 4;
const LZ4_LAST_LITERALS: usize = 5;
const LZ4_MF_LIMIT: usize = 12;
const LZ4_MAX_DISTANCE: usize = 65_535;
const LZ4_DICT_WINDOW: usize = 65_536;

const STREAM_IO_BUF: usize = 256 * 1024;
const TAR_BLOCK: usize = 512;
const TAR_MAX_OCTAL_SIZE: u64 = 0o7777_7777_777; // 8 GiB - 1

pub const MAX_ARCHIVE_ENTRIES: usize = 500_000;
pub const MAX_SINGLE_FILE_BYTES: u64 = 128 * 1024 * 1024 * 1024; // 128 GiB
pub const MAX_TOTAL_EXTRACT_BYTES: u64 = 512 * 1024 * 1024 * 1024; // 512 GiB
const MAX_UNKNOWN_TAR_PAYLOAD_BYTES: u64 = 64 * 1024 * 1024; // 64 MiB
const MAX_LZ4_WORKERS: usize = 6; // <= 6 * (4 MiB in + 4 MiB out) + 4 MiB current <= 53 MiB (< 64 MiB cap)

const WINDOWS_EPOCH_DIFF_SECS: u64 = 11_644_473_600;
const FILETIME_TICKS_PER_SEC: u64 = 10_000_000;

// ============================================================================
// Pure-Rust XXH32 (Official Specification)
// ============================================================================

const XXH_PRIME32_1: u32 = 0x9E37_79B1;
const XXH_PRIME32_2: u32 = 0x85EB_CA77;
const XXH_PRIME32_3: u32 = 0xC2B2_AE3D;
const XXH_PRIME32_4: u32 = 0x27D4_EB2F;
const XXH_PRIME32_5: u32 = 0x1656_67B1;

#[inline]
fn xxh32_round(acc: u32, lane: u32) -> u32 {
    acc.wrapping_add(lane.wrapping_mul(XXH_PRIME32_2))
        .rotate_left(13)
        .wrapping_mul(XXH_PRIME32_1)
}

#[inline]
fn read_le_u32(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

/// Streaming XXH32 hasher matching the official xxHash32 specification.
#[derive(Clone, Debug)]
pub struct Xxh32State {
    total_len: u64,
    large_len: bool,
    v1: u32,
    v2: u32,
    v3: u32,
    v4: u32,
    mem: [u8; 16],
    mem_size: usize,
}

impl Xxh32State {
    pub fn new(seed: u32) -> Self {
        Self {
            total_len: 0,
            large_len: false,
            v1: seed.wrapping_add(XXH_PRIME32_1).wrapping_add(XXH_PRIME32_2),
            v2: seed.wrapping_add(XXH_PRIME32_2),
            v3: seed,
            v4: seed.wrapping_sub(XXH_PRIME32_1),
            mem: [0u8; 16],
            mem_size: 0,
        }
    }

    pub fn update(&mut self, mut input: &[u8]) {
        if input.is_empty() {
            return;
        }
        self.total_len = self.total_len.wrapping_add(input.len() as u64);
        if self.total_len >= 16 {
            self.large_len = true;
        }

        if self.mem_size + input.len() < 16 {
            self.mem[self.mem_size..self.mem_size + input.len()].copy_from_slice(input);
            self.mem_size += input.len();
            return;
        }

        if self.mem_size > 0 {
            let need = 16 - self.mem_size;
            self.mem[self.mem_size..16].copy_from_slice(&input[..need]);
            self.v1 = xxh32_round(self.v1, read_le_u32(&self.mem, 0));
            self.v2 = xxh32_round(self.v2, read_le_u32(&self.mem, 4));
            self.v3 = xxh32_round(self.v3, read_le_u32(&self.mem, 8));
            self.v4 = xxh32_round(self.v4, read_le_u32(&self.mem, 12));
            input = &input[need..];
            self.mem_size = 0;
        }

        let mut v1 = self.v1;
        let mut v2 = self.v2;
        let mut v3 = self.v3;
        let mut v4 = self.v4;
        let mut i = 0usize;
        while i + 16 <= input.len() {
            v1 = xxh32_round(v1, read_le_u32(input, i));
            v2 = xxh32_round(v2, read_le_u32(input, i + 4));
            v3 = xxh32_round(v3, read_le_u32(input, i + 8));
            v4 = xxh32_round(v4, read_le_u32(input, i + 12));
            i += 16;
        }
        self.v1 = v1;
        self.v2 = v2;
        self.v3 = v3;
        self.v4 = v4;

        let rem = &input[i..];
        if !rem.is_empty() {
            self.mem[..rem.len()].copy_from_slice(rem);
            self.mem_size = rem.len();
        }
    }

    pub fn digest(&self) -> u32 {
        let mut h32 = if self.large_len {
            self.v1
                .rotate_left(1)
                .wrapping_add(self.v2.rotate_left(7))
                .wrapping_add(self.v3.rotate_left(12))
                .wrapping_add(self.v4.rotate_left(18))
        } else {
            self.v3.wrapping_add(XXH_PRIME32_5)
        };

        h32 = h32.wrapping_add(self.total_len as u32);

        let mut i = 0usize;
        while i + 4 <= self.mem_size {
            h32 = h32
                .wrapping_add(read_le_u32(&self.mem, i).wrapping_mul(XXH_PRIME32_3))
                .rotate_left(17)
                .wrapping_mul(XXH_PRIME32_4);
            i += 4;
        }
        while i < self.mem_size {
            h32 = h32
                .wrapping_add((self.mem[i] as u32).wrapping_mul(XXH_PRIME32_5))
                .rotate_left(11)
                .wrapping_mul(XXH_PRIME32_1);
            i += 1;
        }

        h32 ^= h32 >> 15;
        h32 = h32.wrapping_mul(XXH_PRIME32_2);
        h32 ^= h32 >> 13;
        h32 = h32.wrapping_mul(XXH_PRIME32_3);
        h32 ^= h32 >> 16;
        h32
    }
}

/// One-shot XXH32 checksum over `data` with `seed`.
pub fn xxh32(data: &[u8], seed: u32) -> u32 {
    let mut state = Xxh32State::new(seed);
    state.update(data);
    state.digest()
}

// ============================================================================
// Pure-Rust Fast LZ4 Block Compressor & Safe Decompressor
// ============================================================================

/// Returns `true` for already-compressed media, images, audio, and archive formats
/// where running LZ4 compression wastes CPU with negligible savings.
pub fn is_precompressed_ext(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "mp4"
            | "mkv"
            | "webm"
            | "avi"
            | "mov"
            | "m4v"
            | "jpg"
            | "jpeg"
            | "png"
            | "webp"
            | "avif"
            | "jxl"
            | "heic"
            | "mp3"
            | "aac"
            | "m4a"
            | "ogg"
            | "opus"
            | "flac"
            | "zip"
            | "7z"
            | "rar"
            | "gz"
            | "tgz"
            | "xz"
            | "txz"
            | "zst"
            | "tzst"
            | "bz2"
            | "tbz2"
            | "lz4"
            | "tlz4"
            | "br"
            | "cab"
            | "pak"
    )
}

#[inline]
fn lz4_hash4(v: u32) -> usize {
    (v.wrapping_mul(2_654_435_761) >> (32 - LZ4_HASH_LOG)) as usize
}

#[inline]
fn write_len_ext(out: &mut Vec<u8>, mut extra: usize) {
    while extra >= 255 {
        out.push(255);
        extra -= 255;
    }
    out.push(extra as u8);
}

#[inline]
fn count_match_len(src: &[u8], mut a: usize, mut b: usize, limit: usize) -> usize {
    let start = b;
    while b + 8 <= limit {
        let va = u64::from_le_bytes([
            src[a],
            src[a + 1],
            src[a + 2],
            src[a + 3],
            src[a + 4],
            src[a + 5],
            src[a + 6],
            src[a + 7],
        ]);
        let vb = u64::from_le_bytes([
            src[b],
            src[b + 1],
            src[b + 2],
            src[b + 3],
            src[b + 4],
            src[b + 5],
            src[b + 6],
            src[b + 7],
        ]);
        let diff = va ^ vb;
        if diff != 0 {
            return (b - start) + (diff.trailing_zeros() as usize >> 3);
        }
        a += 8;
        b += 8;
    }
    while b < limit && src[a] == src[b] {
        a += 1;
        b += 1;
    }
    b - start
}

/// Compresses an LZ4 block using a reusable 64 KiB hash table (`table.len() == 16384`).
/// Clears `out` before writing. If `max_out` is reached or exceeded, aborts immediately and
/// returns `None` so callers emit a raw uncompressed block without wasting CPU or memory.
pub fn compress_lz4_block_with_table(
    input: &[u8],
    table: &mut [u32; LZ4_HASH_SIZE],
    out: &mut Vec<u8>,
    max_out: usize,
) -> Option<usize> {
    out.clear();
    let len = input.len();
    if len == 0 {
        return Some(0);
    }

    // Input shorter than MFLIMIT cannot contain any match per official LZ4 block spec.
    if len < LZ4_MF_LIMIT {
        if !emit_last_literals_bounded(input, 0, out, max_out) {
            out.clear();
            return None;
        }
        return Some(out.len());
    }

    table.fill(0);
    let mflimit = len - LZ4_MF_LIMIT;
    let match_limit = len - LZ4_LAST_LITERALS;

    let mut anchor = 0usize;
    let mut ip = 0usize;

    // Seed position 0 in hash table and advance ip to 1.
    table[lz4_hash4(read_le_u32(input, 0))] = 1;
    ip += 1;

    while ip <= mflimit {
        let mut forward_ip = ip;
        let mut step = 1usize;
        let mut search_match_nb: usize = 1 << 6;
        let mut ref_pos = 0usize;
        let mut found = false;

        loop {
            ip = forward_ip;
            forward_ip = ip.saturating_add(step);
            if ip > mflimit {
                break;
            }
            step = search_match_nb >> 6;
            search_match_nb = search_match_nb.saturating_add(1);

            let v = read_le_u32(input, ip);
            let h = lz4_hash4(v);
            let prev = table[h];
            table[h] = (ip + 1) as u32;

            if prev != 0 {
                let cand = (prev - 1) as usize;
                let dist = ip - cand;
                if dist > 0 && dist <= LZ4_MAX_DISTANCE && read_le_u32(input, cand) == v {
                    ref_pos = cand;
                    found = true;
                    break;
                }
            }
        }

        if !found {
            break;
        }

        // Extend match backwards while safe.
        while ip > anchor && ref_pos > 0 && input[ip - 1] == input[ref_pos - 1] {
            ip -= 1;
            ref_pos -= 1;
        }

        let lit_len = ip - anchor;
        let offset = (ip - ref_pos) as u16;
        let extra_match = count_match_len(
            input,
            ref_pos + LZ4_MIN_MATCH,
            ip + LZ4_MIN_MATCH,
            match_limit,
        );

        let lit_ext_bytes = if lit_len >= 15 { (lit_len - 15) / 255 + 1 } else { 0 };
        let mat_ext_bytes = if extra_match >= 15 { (extra_match - 15) / 255 + 1 } else { 0 };
        let seq_bytes = 1 + lit_ext_bytes + lit_len + 2 + mat_ext_bytes;
        if out.len().saturating_add(seq_bytes) >= max_out {
            out.clear();
            return None;
        }

        // Emit sequence: token + ext lit len + literals + offset + ext match len.
        let lit_tok = lit_len.min(15) as u8;
        let mat_tok = extra_match.min(15) as u8;
        out.push((lit_tok << 4) | mat_tok);
        if lit_len >= 15 {
            write_len_ext(out, lit_len - 15);
        }
        out.extend_from_slice(&input[anchor..ip]);
        out.extend_from_slice(&offset.to_le_bytes());
        if extra_match >= 15 {
            write_len_ext(out, extra_match - 15);
        }

        ip += LZ4_MIN_MATCH + extra_match;
        anchor = ip;

        if ip <= mflimit {
            // Update hash at ip - 2 for better match density (standard LZ4 fast heuristic).
            let h_prev = lz4_hash4(read_le_u32(input, ip - 2));
            table[h_prev] = (ip - 1) as u32;
        }
    }

    if !emit_last_literals_bounded(input, anchor, out, max_out) {
        out.clear();
        return None;
    }
    Some(out.len())
}

fn emit_last_literals_bounded(
    input: &[u8],
    anchor: usize,
    out: &mut Vec<u8>,
    max_out: usize,
) -> bool {
    let lit_len = input.len() - anchor;
    let ext_bytes = if lit_len >= 15 { (lit_len - 15) / 255 + 1 } else { 0 };
    if out.len().saturating_add(1 + ext_bytes + lit_len) > max_out {
        return false;
    }
    let lit_tok = lit_len.min(15) as u8;
    out.push(lit_tok << 4);
    if lit_len >= 15 {
        write_len_ext(out, lit_len - 15);
    }
    out.extend_from_slice(&input[anchor..]);
    true
}

/// Convenience one-shot LZ4 block compressor.
pub fn compress_lz4_block(input: &[u8]) -> Vec<u8> {
    let mut table = Box::new([0u32; LZ4_HASH_SIZE]);
    let cap = input.len() + (input.len() / 255) + 16;
    let mut out = Vec::with_capacity(cap);
    let _ = compress_lz4_block_with_table(input, &mut table, &mut out, cap + 1);
    out
}

/// Smart block compression with incompressible early-abort bypass:
/// - If `precompressed_hint` is `true`, returns `false` immediately (caller emits raw block).
/// - If `raw.len() > 64 KiB`, probes the first `64 KiB` slice with a strict `< 97%` output cap;
///   if incompressible, aborts immediately and returns `false` (raw uncompressed block).
/// - Otherwise compresses the full block with strict `max_out = raw.len()` early-abort so
///   output never expands past `4 MiB`, returning `true` iff `out.len() < raw.len()`.
pub fn compress_lz4_block_smart(
    raw: &[u8],
    precompressed_hint: bool,
    table: &mut [u32; LZ4_HASH_SIZE],
    out: &mut Vec<u8>,
) -> bool {
    if raw.is_empty() || precompressed_hint {
        out.clear();
        return false;
    }
    if raw.len() > LZ4_PROBE_LEN {
        let probe_in = &raw[..LZ4_PROBE_LEN];
        let probe_cap = (LZ4_PROBE_LEN * 97) / 100;
        if compress_lz4_block_with_table(probe_in, table, out, probe_cap).is_none() {
            out.clear();
            return false;
        }
    }
    match compress_lz4_block_with_table(raw, table, out, raw.len()) {
        Some(comp_len) if comp_len < raw.len() => true,
        _ => {
            out.clear();
            false
        }
    }
}

/// Strictly bounds-checked safe LZ4 block decompressor (zero `unsafe`).
/// Supports an optional prefix dictionary `dict` (up to 64 KiB) for dependent LZ4 frames.
pub fn decompress_lz4_block_with_dict(
    src: &[u8],
    dict: &[u8],
    max_output_size: usize,
    out: &mut Vec<u8>,
) -> Result<usize, String> {
    out.clear();
    let mut ip = 0usize;
    let src_len = src.len();

    while ip < src_len {
        let token = src[ip];
        ip += 1;

        let mut lit_len = (token >> 4) as usize;
        if lit_len == 15 {
            loop {
                if ip >= src_len {
                    return Err("LZ4 block truncated in literal length".into());
                }
                let b = src[ip] as usize;
                ip += 1;
                lit_len = lit_len
                    .checked_add(b)
                    .ok_or_else(|| "LZ4 literal length overflow".to_string())?;
                if lit_len > max_output_size {
                    return Err("LZ4 literal length exceeds max block size".into());
                }
                if b != 255 {
                    break;
                }
            }
        }

        let lit_end = ip
            .checked_add(lit_len)
            .ok_or_else(|| "LZ4 literal end overflow".to_string())?;
        if lit_end > src_len {
            return Err("LZ4 block truncated in literals".into());
        }
        if out.len().saturating_add(lit_len) > max_output_size {
            return Err("LZ4 block output exceeds max block size".into());
        }
        out.extend_from_slice(&src[ip..lit_end]);
        ip = lit_end;

        // End of block: last sequence contains literals only (no offset/match).
        if ip == src_len {
            break;
        }

        if ip + 2 > src_len {
            return Err("LZ4 block truncated in match offset".into());
        }
        let offset = u16::from_le_bytes([src[ip], src[ip + 1]]) as usize;
        ip += 2;
        if offset == 0 {
            return Err("LZ4 block contains invalid zero match offset".into());
        }
        let total_avail = dict.len().saturating_add(out.len());
        if offset > total_avail {
            return Err("LZ4 match offset points before start of decoded history".into());
        }

        let mut match_len = ((token & 0x0F) as usize) + LZ4_MIN_MATCH;
        if (token & 0x0F) == 15 {
            loop {
                if ip >= src_len {
                    return Err("LZ4 block truncated in match length".into());
                }
                let b = src[ip] as usize;
                ip += 1;
                match_len = match_len
                    .checked_add(b)
                    .ok_or_else(|| "LZ4 match length overflow".to_string())?;
                if match_len > max_output_size {
                    return Err("LZ4 match length exceeds max block size".into());
                }
                if b != 255 {
                    break;
                }
            }
        }

        if out.len().saturating_add(match_len) > max_output_size {
            return Err("LZ4 match output exceeds max block size".into());
        }

        let mut remaining = match_len;
        if offset > out.len() {
            // Part (or all) of the match comes from the prefix dictionary.
            let from_dict_dist = offset - out.len();
            let dict_start = dict.len() - from_dict_dist;
            let dict_copy = remaining.min(from_dict_dist);
            out.extend_from_slice(&dict[dict_start..dict_start + dict_copy]);
            remaining -= dict_copy;
        }

        if remaining > 0 {
            if offset >= remaining {
                let start = out.len() - offset;
                out.extend_from_within(start..start + remaining);
            } else {
                // Overlapping RLE / periodic copy: double copied run each step.
                let start = out.len() - offset;
                let mut copied = 0usize;
                while copied < remaining {
                    let step = (out.len() - start).min(remaining - copied);
                    out.extend_from_within(start..start + step);
                    copied += step;
                }
            }
        }
    }

    Ok(out.len())
}

/// Safe standalone LZ4 block decompressor (independent block, no prefix dictionary).
pub fn decompress_lz4_block(src: &[u8], max_output_size: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(src.len().min(max_output_size));
    decompress_lz4_block_with_dict(src, &[], max_output_size, &mut out)?;
    Ok(out)
}

// ============================================================================
// Multi-Threaded Official LZ4 Frame v1.9 Writer (`0x184D_2204`)
// ============================================================================

struct PendingBlock {
    data: Vec<u8>,
    precompressed_bytes: usize,
}

struct WorkerTask {
    seq: usize,
    raw: Vec<u8>,
    out: Vec<u8>,
    precompressed_hint: bool,
}

struct WorkerResult {
    seq: usize,
    raw: Vec<u8>,
    out: Vec<u8>,
    is_comp: bool,
}

/// Persistent worker pool owned by `Lz4FrameWriter`: keeps per-thread 64 KiB hash tables alive
/// across all batches (zero per-batch thread spawn or allocator churn).
struct Lz4WorkerPool {
    task_tx: Option<mpsc::Sender<WorkerTask>>,
    res_rx: mpsc::Receiver<WorkerResult>,
    handles: Vec<JoinHandle<()>>,
}

impl Lz4WorkerPool {
    fn new(threads: usize) -> Self {
        let (task_tx, task_rx) = mpsc::channel::<WorkerTask>();
        let (res_tx, res_rx) = mpsc::channel::<WorkerResult>();
        let shared_rx = Arc::new(Mutex::new(task_rx));
        let mut handles = Vec::with_capacity(threads);
        for _ in 0..threads {
            let rx = Arc::clone(&shared_rx);
            let tx = res_tx.clone();
            if let Ok(h) = std::thread::Builder::new()
                .name("prisma-lz4".into())
                .spawn(move || {
                    let mut table = Box::new([0u32; LZ4_HASH_SIZE]);
                    loop {
                        let task = {
                            let guard = rx.lock().unwrap();
                            guard.recv()
                        };
                        let Ok(mut task) = task else {
                            break;
                        };
                        let is_comp = compress_lz4_block_smart(
                            &task.raw,
                            task.precompressed_hint,
                            &mut table,
                            &mut task.out,
                        );
                        if tx
                            .send(WorkerResult {
                                seq: task.seq,
                                raw: task.raw,
                                out: task.out,
                                is_comp,
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                })
            {
                handles.push(h);
            }
        }
        Self {
            task_tx: Some(task_tx),
            res_rx,
            handles,
        }
    }

    fn shutdown(&mut self) {
        self.task_tx.take();
        for h in self.handles.drain(..) {
            let _ = h.join();
        }
    }
}

impl Drop for Lz4WorkerPool {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Official LZ4 Frame v1.9 streaming encoder with bounded multi-threaded block compression.
///
/// Memory invariant: capped at `<= 6` concurrent 4 MiB blocks with early-abort output bounds
/// (`<= 4 MiB` per output buffer) and reusable buffer pools, keeping RAM strictly `<= 64 MiB`
/// even on multi-hundred-GB archives.
pub struct Lz4FrameWriter<W: Write> {
    writer: W,
    threads: usize,
    content_xxh32: Xxh32State,
    current: Vec<u8>,
    current_precompressed_bytes: usize,
    precompressed_hint: bool,
    pending: Vec<PendingBlock>,
    in_pool: Vec<Vec<u8>>,
    out_pool: Vec<Vec<u8>>,
    inline_table: Option<Box<[u32; LZ4_HASH_SIZE]>>,
    pool: Option<Lz4WorkerPool>,
    header_written: bool,
    finished: bool,
    raw_bytes_total: u64,
    compressed_blocks: u64,
    uncompressed_blocks: u64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Lz4FrameStats {
    pub raw_bytes: u64,
    pub compressed_blocks: u64,
    pub uncompressed_blocks: u64,
}

impl<W: Write> Lz4FrameWriter<W> {
    pub fn new(writer: W) -> Self {
        let threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .clamp(1, MAX_LZ4_WORKERS);
        Self::with_threads(writer, threads)
    }

    pub fn with_threads(writer: W, threads: usize) -> Self {
        let threads = threads.clamp(1, MAX_LZ4_WORKERS);
        Self {
            writer,
            threads,
            content_xxh32: Xxh32State::new(0),
            current: Vec::with_capacity(256 * 1024),
            current_precompressed_bytes: 0,
            precompressed_hint: false,
            pending: Vec::with_capacity(threads),
            in_pool: Vec::with_capacity(threads),
            out_pool: Vec::with_capacity(threads),
            inline_table: None,
            pool: None,
            header_written: false,
            finished: false,
            raw_bytes_total: 0,
            compressed_blocks: 0,
            uncompressed_blocks: 0,
        }
    }

    /// Sets whether incoming bytes belong to an already-compressed file payload.
    /// A block takes the zero-probe fast bypass whenever `>= 95%` of its bytes came from
    /// pre-compressed payloads (allowing 512-byte TAR headers + padding on `< 4 MiB` media files).
    pub fn set_precompressed_hint(&mut self, hint: bool) {
        self.precompressed_hint = hint;
    }

    fn take_in_buf(&mut self) -> Vec<u8> {
        if let Some(mut v) = self.in_pool.pop() {
            v.clear();
            v
        } else {
            Vec::with_capacity(256 * 1024)
        }
    }

    fn take_out_buf(&mut self, cap_hint: usize) -> Vec<u8> {
        if let Some(mut v) = self.out_pool.pop() {
            v.clear();
            v
        } else {
            Vec::with_capacity(cap_hint.min(LZ4_BLOCK_SIZE_4MIB))
        }
    }

    fn ensure_header(&mut self) -> io::Result<()> {
        if self.header_written {
            return Ok(());
        }
        let desc = [LZ4_FLG_DEFAULT, LZ4_BD_4MIB];
        let hc = ((xxh32(&desc, 0) >> 8) & 0xFF) as u8;
        let mut hdr = [0u8; 7];
        hdr[0..4].copy_from_slice(&LZ4_FRAME_MAGIC.to_le_bytes());
        hdr[4] = desc[0];
        hdr[5] = desc[1];
        hdr[6] = hc;
        self.writer.write_all(&hdr)?;
        self.header_written = true;
        Ok(())
    }

    fn write_block_result(&mut self, res: WorkerResult) -> io::Result<()> {
        if res.is_comp && res.out.len() < res.raw.len() {
            let sz = res.out.len() as u32;
            self.writer.write_all(&sz.to_le_bytes())?;
            self.writer.write_all(&res.out)?;
            self.compressed_blocks += 1;
        } else {
            let sz = (res.raw.len() as u32) | 0x8000_0000;
            self.writer.write_all(&sz.to_le_bytes())?;
            self.writer.write_all(&res.raw)?;
            self.uncompressed_blocks += 1;
        }
        if self.in_pool.len() < self.threads + 1 {
            self.in_pool.push(res.raw);
        }
        if self.out_pool.len() < self.threads {
            self.out_pool.push(res.out);
        }
        Ok(())
    }

    fn flush_pending_batch(&mut self) -> io::Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        self.ensure_header()?;

        let batch = std::mem::take(&mut self.pending);
        let count = batch.len();

        // Update deterministic content XXH32 in block order.
        for blk in &batch {
            self.content_xxh32.update(&blk.data);
        }

        if count == 1 || self.threads <= 1 {
            let mut table = self
                .inline_table
                .take()
                .unwrap_or_else(|| Box::new([0u32; LZ4_HASH_SIZE]));
            let mut write_res = Ok(());
            for (seq, blk) in batch.into_iter().enumerate() {
                let precomp = blk.precompressed_bytes.saturating_mul(100)
                    >= blk.data.len().saturating_mul(95);
                let mut out = self.take_out_buf(blk.data.len());
                let is_comp = compress_lz4_block_smart(&blk.data, precomp, &mut table, &mut out);
                if write_res.is_ok() {
                    write_res = self.write_block_result(WorkerResult {
                        seq,
                        raw: blk.data,
                        out,
                        is_comp,
                    });
                }
            }
            self.inline_table = Some(table);
            return write_res;
        }

        if self.pool.is_none() {
            self.pool = Some(Lz4WorkerPool::new(self.threads));
        }

        // Dispatch all blocks in the bounded batch to the persistent worker pool.
        let mut dispatched = 0usize;
        for (seq, blk) in batch.into_iter().enumerate() {
            let precomp = blk.precompressed_bytes.saturating_mul(100)
                >= blk.data.len().saturating_mul(95);
            let out = self.take_out_buf(blk.data.len());
            let sent = self
                .pool
                .as_ref()
                .and_then(|p| p.task_tx.as_ref())
                .is_some_and(|tx| {
                    tx.send(WorkerTask {
                        seq,
                        raw: blk.data,
                        out,
                        precompressed_hint: precomp,
                    })
                    .is_ok()
                });
            if !sent {
                return Err(io::Error::other("LZ4 worker pool disconnected"));
            }
            dispatched += 1;
        }

        // Collect all results and write them strictly in deterministic sequence order.
        let mut ordered: Vec<Option<WorkerResult>> = (0..dispatched).map(|_| None).collect();
        for _ in 0..dispatched {
            let res = self
                .pool
                .as_ref()
                .ok_or_else(|| io::Error::other("LZ4 worker pool missing"))?
                .res_rx
                .recv()
                .map_err(|_| io::Error::other("LZ4 worker thread terminated unexpectedly"))?;
            let seq = res.seq;
            ordered[seq] = Some(res);
        }
        for slot in ordered {
            if let Some(res) = slot {
                self.write_block_result(res)?;
            }
        }
        Ok(())
    }

    fn push_current_block(&mut self) -> io::Result<()> {
        if self.current.is_empty() {
            return Ok(());
        }
        let replacement = self.take_in_buf();
        let data = std::mem::replace(&mut self.current, replacement);
        let precompressed_bytes = self.current_precompressed_bytes;
        self.current_precompressed_bytes = 0;
        self.pending.push(PendingBlock {
            data,
            precompressed_bytes,
        });
        if self.pending.len() >= self.threads {
            self.flush_pending_batch()?;
        }
        Ok(())
    }

    pub fn finish(mut self) -> io::Result<(W, Lz4FrameStats)> {
        self.ensure_header()?;
        self.push_current_block()?;
        self.flush_pending_batch()?;
        if let Some(mut pool) = self.pool.take() {
            pool.shutdown();
        }
        // EndMark (0x0000_0000) + trailing 4-byte LE Content Checksum (XXH32).
        self.writer.write_all(&0u32.to_le_bytes())?;
        let csum = self.content_xxh32.digest();
        self.writer.write_all(&csum.to_le_bytes())?;
        self.writer.flush()?;
        self.finished = true;
        let stats = Lz4FrameStats {
            raw_bytes: self.raw_bytes_total,
            compressed_blocks: self.compressed_blocks,
            uncompressed_blocks: self.uncompressed_blocks,
        };
        Ok((self.writer, stats))
    }
}

impl<W: Write> Write for Lz4FrameWriter<W> {
    fn write(&mut self, mut buf: &[u8]) -> io::Result<usize> {
        if self.finished {
            return Err(io::Error::other("Lz4FrameWriter already finished"));
        }
        let total = buf.len();
        self.raw_bytes_total = self.raw_bytes_total.saturating_add(total as u64);
        while !buf.is_empty() {
            let space = LZ4_BLOCK_SIZE_4MIB - self.current.len();
            let take = buf.len().min(space);
            if self.precompressed_hint {
                self.current_precompressed_bytes += take;
            }
            self.current.extend_from_slice(&buf[..take]);
            buf = &buf[take..];
            if self.current.len() == LZ4_BLOCK_SIZE_4MIB {
                self.push_current_block()?;
            }
        }
        Ok(total)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.writer.flush()
    }
}

// ============================================================================
// Official LZ4 Frame v1.9 Streaming Decoder (`Lz4FrameReader`)
// ============================================================================

struct ActiveFrame {
    block_indep: bool,
    block_checksum: bool,
    content_checksum: bool,
    expected_content_size: Option<u64>,
    max_block_size: usize,
    decoded_bytes: u64,
    xxh: Xxh32State,
    dict: Vec<u8>,
}

/// Streaming decoder for official LZ4 Frame Format v1.9 (`0x184D_2204`), supporting
/// independent and dependent blocks, optional block/content checksums, optional
/// content size verification, concatenated frames, and skippable frames (`0x184D_2A50..=0x184D_2A5F`).
pub struct Lz4FrameReader<R: Read> {
    reader: R,
    frame: Option<ActiveFrame>,
    saw_any_frame: bool,
    eof: bool,
    block_in: Vec<u8>,
    decoded: Vec<u8>,
    pos: usize,
}

impl<R: Read> Lz4FrameReader<R> {
    pub fn new(reader: R) -> Self {
        Self {
            reader,
            frame: None,
            saw_any_frame: false,
            eof: false,
            block_in: Vec::new(),
            decoded: Vec::new(),
            pos: 0,
        }
    }

    fn read_exact_or_eof(&mut self, buf: &mut [u8]) -> io::Result<bool> {
        let mut read = 0usize;
        while read < buf.len() {
            match self.reader.read(&mut buf[read..])? {
                0 if read == 0 => return Ok(false),
                0 => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "LZ4 frame truncated",
                    ));
                }
                n => read += n,
            }
        }
        Ok(true)
    }

    fn start_next_frame(&mut self) -> io::Result<bool> {
        loop {
            let mut magic_b = [0u8; 4];
            if !self.read_exact_or_eof(&mut magic_b)? {
                if !self.saw_any_frame {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "empty LZ4 frame stream",
                    ));
                }
                self.eof = true;
                return Ok(false);
            }
            let magic = u32::from_le_bytes(magic_b);

            if (LZ4_SKIPPABLE_MAGIC_LOW..=LZ4_SKIPPABLE_MAGIC_HIGH).contains(&magic) {
                let mut len_b = [0u8; 4];
                self.reader.read_exact(&mut len_b)?;
                let mut skip = u32::from_le_bytes(len_b) as u64;
                let mut scratch = [0u8; 8192];
                while skip > 0 {
                    let take = (skip as usize).min(scratch.len());
                    self.reader.read_exact(&mut scratch[..take])?;
                    skip -= take as u64;
                }
                self.saw_any_frame = true;
                continue;
            }

            if magic != LZ4_FRAME_MAGIC {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("invalid LZ4 frame magic: 0x{magic:08X}"),
                ));
            }

            let mut flg_bd = [0u8; 2];
            self.reader.read_exact(&mut flg_bd)?;
            let flg = flg_bd[0];
            let bd = flg_bd[1];

            let version = (flg >> 6) & 0x03;
            if version != 0b01 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unsupported LZ4 frame version {version}"),
                ));
            }
            if (flg & 0x02) != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "LZ4 frame FLG reserved bit must be 0",
                ));
            }
            if (bd & 0x8F) != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "LZ4 frame BD reserved bits must be 0",
                ));
            }

            let block_indep = (flg & 0x20) != 0;
            let block_checksum = (flg & 0x10) != 0;
            let has_content_size = (flg & 0x08) != 0;
            let content_checksum = (flg & 0x04) != 0;
            let has_dict_id = (flg & 0x01) != 0;
            if has_dict_id {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "LZ4 preset dictionary frames are not supported",
                ));
            }

            let max_block_size = match (bd >> 4) & 0x07 {
                4 => 64 * 1024,
                5 => 256 * 1024,
                6 => 1024 * 1024,
                7 => 4 * 1024 * 1024,
                code => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("invalid LZ4 BD max block size code {code}"),
                    ));
                }
            };

            let mut desc = Vec::with_capacity(14);
            desc.push(flg);
            desc.push(bd);

            let expected_content_size = if has_content_size {
                let mut sz_b = [0u8; 8];
                self.reader.read_exact(&mut sz_b)?;
                desc.extend_from_slice(&sz_b);
                Some(u64::from_le_bytes(sz_b))
            } else {
                None
            };

            let mut hc_b = [0u8; 1];
            self.reader.read_exact(&mut hc_b)?;
            let expected_hc = ((xxh32(&desc, 0) >> 8) & 0xFF) as u8;
            if hc_b[0] != expected_hc {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "LZ4 header checksum mismatch (got 0x{:02X}, expected 0x{:02X})",
                        hc_b[0], expected_hc
                    ),
                ));
            }

            self.saw_any_frame = true;
            self.frame = Some(ActiveFrame {
                block_indep,
                block_checksum,
                content_checksum,
                expected_content_size,
                max_block_size,
                decoded_bytes: 0,
                xxh: Xxh32State::new(0),
                dict: Vec::new(),
            });
            return Ok(true);
        }
    }

    fn refill(&mut self) -> io::Result<bool> {
        loop {
            if self.eof {
                return Ok(false);
            }
            if self.frame.is_none() && !self.start_next_frame()? {
                return Ok(false);
            }

            let mut blk_hdr = [0u8; 4];
            self.reader.read_exact(&mut blk_hdr)?;
            let raw_hdr = u32::from_le_bytes(blk_hdr);

            if raw_hdr == 0 {
                // EndMark: validate optional ContentChecksum and ContentSize.
                let frame = self.frame.take().unwrap();
                if frame.content_checksum {
                    let mut csum_b = [0u8; 4];
                    self.reader.read_exact(&mut csum_b)?;
                    let got = u32::from_le_bytes(csum_b);
                    let exp = frame.xxh.digest();
                    if got != exp {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!(
                                "LZ4 content checksum mismatch (got 0x{got:08X}, expected 0x{exp:08X})"
                            ),
                        ));
                    }
                }
                if let Some(exp_sz) = frame.expected_content_size {
                    if frame.decoded_bytes != exp_sz {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!(
                                "LZ4 content size mismatch (decoded {}, expected {exp_sz})",
                                frame.decoded_bytes
                            ),
                        ));
                    }
                }
                continue;
            }

            let uncompressed = (raw_hdr & 0x8000_0000) != 0;
            let blk_len = (raw_hdr & 0x7FFF_FFFF) as usize;
            let max_blk = self.frame.as_ref().unwrap().max_block_size;
            if blk_len > max_blk {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("LZ4 block size {blk_len} exceeds frame max {max_blk}"),
                ));
            }

            self.block_in.resize(blk_len, 0);
            self.reader.read_exact(&mut self.block_in)?;

            let frame = self.frame.as_mut().unwrap();
            if frame.block_checksum {
                let mut bsum_b = [0u8; 4];
                self.reader.read_exact(&mut bsum_b)?;
                let got = u32::from_le_bytes(bsum_b);
                let exp = xxh32(&self.block_in, 0);
                if got != exp {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!(
                            "LZ4 block checksum mismatch (got 0x{got:08X}, expected 0x{exp:08X})"
                        ),
                    ));
                }
            }

            if uncompressed {
                std::mem::swap(&mut self.decoded, &mut self.block_in);
            } else {
                let dict = if frame.block_indep {
                    &[][..]
                } else {
                    frame.dict.as_slice()
                };
                decompress_lz4_block_with_dict(
                    &self.block_in,
                    dict,
                    frame.max_block_size,
                    &mut self.decoded,
                )
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            }

            if !frame.block_indep {
                if self.decoded.len() >= LZ4_DICT_WINDOW {
                    frame.dict.clear();
                    frame
                        .dict
                        .extend_from_slice(&self.decoded[self.decoded.len() - LZ4_DICT_WINDOW..]);
                } else {
                    let combined = frame.dict.len() + self.decoded.len();
                    if combined > LZ4_DICT_WINDOW {
                        let drop_n = combined - LZ4_DICT_WINDOW;
                        frame.dict.drain(0..drop_n);
                    }
                    frame.dict.extend_from_slice(&self.decoded);
                }
            }

            frame.decoded_bytes = frame
                .decoded_bytes
                .saturating_add(self.decoded.len() as u64);
            if frame.content_checksum {
                frame.xxh.update(&self.decoded);
            }

            self.pos = 0;
            if !self.decoded.is_empty() {
                return Ok(true);
            }
        }
    }
}

impl<R: Read> Read for Lz4FrameReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.pos >= self.decoded.len() && !self.refill()? {
            return Ok(0);
        }
        let avail = self.decoded.len() - self.pos;
        let n = avail.min(buf.len());
        buf[..n].copy_from_slice(&self.decoded[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

// ============================================================================
// POSIX USTAR + PAX `.tar` Streaming Packer & Unpacker + Smart 1-Click Extract
// ============================================================================

/// Cleanly strips compound and single archive extensions (`Backup.tar.lz4` -> `"Backup"`).
pub fn archive_stem_clean(path: &Path) -> String {
    let fname = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    if fname.is_empty() {
        return String::new();
    }
    const SUFFIXES: &[&str] = &[
        ".tar.lz4",
        ".tar.zst",
        ".tar.gz",
        ".tar.xz",
        ".tar.bz2",
        ".tlz4",
        ".tzst",
        ".tgz",
        ".txz",
        ".tbz2",
        ".lz4",
        ".zip",
        ".7z",
        ".rar",
        ".tar",
    ];
    let lower = fname.to_ascii_lowercase();
    for sfx in SUFFIXES {
        if lower.ends_with(sfx) && fname.len() > sfx.len() {
            return fname[..fname.len() - sfx.len()].to_string();
        }
    }
    path.file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(fname)
        .to_string()
}

/// Entry metadata returned by streaming `.tar.lz4` listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TarLz4Entry {
    pub path: String,
    pub size: u64,
    pub mtime_unix: u64,
    pub is_dir: bool,
}

/// Summary returned by `.tar.lz4` packing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PackStats {
    pub files: usize,
    pub dirs: usize,
    pub raw_bytes: u64,
    pub archive_bytes: u64,
    pub compressed_blocks: u64,
    pub uncompressed_blocks: u64,
}

/// Summary returned by `.tar.lz4` extraction (`extract_tar_lz4_to_dir` / `extract_tar_lz4_smart`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtractOutcome {
    pub extracted_root: PathBuf,
    pub files: usize,
    pub dirs: usize,
    pub bytes: u64,
    pub created_wrapper_dir: bool,
    pub remapped_root: Option<String>,
}

/// Source entry fed to [`pack_entries_to_tar_lz4`].
#[derive(Clone, Debug)]
pub struct PackSource {
    /// Forward-slash relative path inside the archive (sanitized before packing).
    pub archive_rel: String,
    /// Local path on disk to read (file or directory).
    pub disk_path: PathBuf,
    pub is_dir: bool,
    pub size: u64,
    pub mtime_unix: u64,
}

fn system_time_to_unix(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

pub fn filetime_to_unix(ft: u64) -> u64 {
    let secs = ft / FILETIME_TICKS_PER_SEC;
    secs.saturating_sub(WINDOWS_EPOCH_DIFF_SECS)
}

pub fn unix_to_filetime(unix_secs: u64) -> u64 {
    unix_secs
        .saturating_add(WINDOWS_EPOCH_DIFF_SECS)
        .saturating_mul(FILETIME_TICKS_PER_SEC)
}

fn is_reparse_or_cloud_placeholder(path: &Path, meta: &fs::Metadata) -> bool {
    let attr = meta.file_attributes();
    let is_dir = (attr & FILE_ATTRIBUTE_DIRECTORY.0) != 0;
    if !is_dir
        && (attr & (FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0 | FILE_ATTRIBUTE_RECALL_ON_OPEN.0)) != 0
    {
        return true;
    }
    // Allows non-surrogate Windows 11 OneDrive / CloudFilter reparse points when locally hydrated,
    // while strictly rejecting symlinks and NTFS mount-point junctions.
    snapshots_has_reparse_point(path)
}

fn path_has_reparse_point(path: &Path) -> bool {
    snapshots_has_reparse_point(path)
}

fn set_open_file_mtime(file: &File, ft: u64) {
    if ft == 0 {
        return;
    }
    let ft_win = FILETIME {
        dwLowDateTime: ft as u32,
        dwHighDateTime: (ft >> 32) as u32,
    };
    let h = HANDLE(file.as_raw_handle() as *mut std::ffi::c_void);
    // SAFETY: `h` is a live writable file handle owned by `file`.
    unsafe {
        let _ = SetFileTime(h, None, None, Some(&ft_win));
    }
}

fn check_available_disk_space(target_dir: &Path, needed_bytes: u64) -> Result<(), String> {
    if needed_bytes == 0 {
        return Ok(());
    }
    let mut probe = target_dir.to_path_buf();
    while !probe.exists() {
        let Some(p) = probe.parent() else { break };
        probe = p.to_path_buf();
    }
    let wpath = HSTRING::from(probe.as_os_str());
    let mut free_avail = 0u64;
    // SAFETY: `wpath` is a valid NUL-terminated UTF-16 `HSTRING` and `free_avail` is a live `u64` out-pointer.
    let ok = unsafe { GetDiskFreeSpaceExW(&wpath, Some(&mut free_avail), None, None) }.is_ok();
    if ok && needed_bytes > free_avail {
        return Err(format!(
            "Espaço em disco insuficiente para extrair ({} bytes necessários, {} bytes livres)",
            needed_bytes, free_avail
        ));
    }
    Ok(())
}

fn encode_pax_record(key: &str, value: &str) -> Vec<u8> {
    // PAX record: "<len> <key>=<value>\n" where <len> includes its own decimal digits.
    let body_len = 1 + key.len() + 1 + value.len() + 1; // space + key + '=' + value + '\n'
    let mut digits = 1usize;
    loop {
        let total = digits + body_len;
        let actual_digits = total.to_string().len();
        if actual_digits == digits {
            return format!("{total} {key}={value}\n").into_bytes();
        }
        digits = actual_digits;
    }
}

fn write_octal(field: &mut [u8], val: u64) {
    let width = field.len() - 1;
    let s = format!("{val:0width$o}");
    let bytes = s.as_bytes();
    let copy = bytes.len().min(width);
    let src_off = bytes.len() - copy;
    field[..copy].copy_from_slice(&bytes[src_off..]);
    field[width] = 0;
}

fn build_ustar_header(
    name: &str,
    size: u64,
    mtime_unix: u64,
    typeflag: u8,
) -> [u8; TAR_BLOCK] {
    let mut hdr = [0u8; TAR_BLOCK];
    let name_bytes = name.as_bytes();
    let n_copy = name_bytes.len().min(100);
    hdr[..n_copy].copy_from_slice(&name_bytes[..n_copy]);

    let mode = if typeflag == b'5' { 0o755 } else { 0o644 };
    write_octal(&mut hdr[100..108], mode);
    write_octal(&mut hdr[108..116], 0);
    write_octal(&mut hdr[116..124], 0);
    write_octal(&mut hdr[124..136], size.min(TAR_MAX_OCTAL_SIZE));
    write_octal(&mut hdr[136..148], mtime_unix.min(TAR_MAX_OCTAL_SIZE));
    hdr[148..156].fill(b' ');
    hdr[156] = typeflag;
    hdr[257..263].copy_from_slice(b"ustar\0");
    hdr[263..265].copy_from_slice(b"00");

    let chksum: u32 = hdr.iter().map(|&b| b as u32).sum();
    let chk_s = format!("{chksum:06o}\0 ");
    hdr[148..156].copy_from_slice(chk_s.as_bytes());
    hdr
}

fn write_tar_padded<W: Write>(w: &mut W, data: &[u8]) -> io::Result<()> {
    w.write_all(data)?;
    let rem = data.len() % TAR_BLOCK;
    if rem != 0 {
        let pad = [0u8; TAR_BLOCK];
        w.write_all(&pad[..TAR_BLOCK - rem])?;
    }
    Ok(())
}

fn write_tar_entry_header<W: Write>(
    w: &mut Lz4FrameWriter<W>,
    rel_path: &str,
    size: u64,
    mtime_unix: u64,
    is_dir: bool,
) -> io::Result<()> {
    w.set_precompressed_hint(false);
    let tar_name = if is_dir && !rel_path.ends_with('/') {
        format!("{rel_path}/")
    } else {
        rel_path.to_string()
    };

    let needs_pax = tar_name.len() > 100
        || !tar_name.is_ascii()
        || size > TAR_MAX_OCTAL_SIZE
        || mtime_unix > TAR_MAX_OCTAL_SIZE;

    if needs_pax {
        let mut pax = Vec::new();
        pax.extend_from_slice(&encode_pax_record("path", &tar_name));
        if size > TAR_MAX_OCTAL_SIZE {
            pax.extend_from_slice(&encode_pax_record("size", &size.to_string()));
        }
        if mtime_unix > TAR_MAX_OCTAL_SIZE {
            pax.extend_from_slice(&encode_pax_record("mtime", &mtime_unix.to_string()));
        }
        let pax_hdr = build_ustar_header("PaxHeaders.0/entry", pax.len() as u64, 0, b'x');
        w.write_all(&pax_hdr)?;
        write_tar_padded(w, &pax)?;
    }

    // Fallback ASCII-safe USTAR short name when PAX carries the real UTF-8 / >100B path.
    let short_name: String = if needs_pax {
        tar_name
            .chars()
            .map(|c| if c.is_ascii() { c } else { '_' })
            .take(99)
            .collect()
    } else {
        tar_name
    };
    let ustar_size = if size > TAR_MAX_OCTAL_SIZE { 0 } else { size };
    let ustar_mtime = if mtime_unix > TAR_MAX_OCTAL_SIZE {
        0
    } else {
        mtime_unix
    };
    let typeflag = if is_dir { b'5' } else { b'0' };
    let hdr = build_ustar_header(&short_name, ustar_size, ustar_mtime, typeflag);
    w.write_all(&hdr)?;
    Ok(())
}

/// Packs an explicit list of entries deterministically into a `.tar.lz4` archive file.
/// Every `archive_rel` is validated through `sanitize_archive_rel_path`.
pub fn pack_entries_to_tar_lz4(
    entries: &[PackSource],
    dest_archive: &Path,
) -> Result<PackStats, String> {
    let mut normalized: Vec<PackSource> = Vec::with_capacity(entries.len());
    let mut seen_dirs: BTreeSet<String> = BTreeSet::new();
    let mut seen_files: BTreeSet<String> = BTreeSet::new();

    for src in entries {
        let clean = sanitize_archive_rel_path(&src.archive_rel)?;
        if src.is_dir {
            if seen_dirs.insert(clean.clone()) {
                normalized.push(PackSource {
                    archive_rel: clean,
                    disk_path: src.disk_path.clone(),
                    is_dir: true,
                    size: 0,
                    mtime_unix: src.mtime_unix,
                });
            }
        } else if seen_files.insert(clean.clone()) {
            // Ensure parent directory entries exist deterministically in the archive.
            let mut cur = String::new();
            let parts: Vec<&str> = clean.split('/').collect();
            for &seg in &parts[..parts.len().saturating_sub(1)] {
                if !cur.is_empty() {
                    cur.push('/');
                }
                cur.push_str(seg);
                if seen_dirs.insert(cur.clone()) {
                    normalized.push(PackSource {
                        archive_rel: cur.clone(),
                        disk_path: PathBuf::new(),
                        is_dir: true,
                        size: 0,
                        mtime_unix: src.mtime_unix,
                    });
                }
            }
            normalized.push(PackSource {
                archive_rel: clean,
                disk_path: src.disk_path.clone(),
                is_dir: false,
                size: src.size,
                mtime_unix: src.mtime_unix,
            });
        }
    }

    // Deterministic order: lexicographic by archive_rel (directories before children naturally).
    normalized.sort_by(|a, b| {
        a.archive_rel
            .cmp(&b.archive_rel)
            .then_with(|| b.is_dir.cmp(&a.is_dir))
    });

    if let Some(parent) = dest_archive.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("criar pasta do arquivo: {e}"))?;
    }
    let out_file = File::create(dest_archive).map_err(|e| format!("criar arquivo .tar.lz4: {e}"))?;
    let mut lz4 = Lz4FrameWriter::new(BufWriter::with_capacity(STREAM_IO_BUF, out_file));
    let mut io_buf = vec![0u8; STREAM_IO_BUF];
    let mut stats = PackStats::default();

    for item in &normalized {
        if item.is_dir {
            write_tar_entry_header(&mut lz4, &item.archive_rel, 0, item.mtime_unix, true)
                .map_err(|e| format!("gravar cabeçalho de pasta: {e}"))?;
            stats.dirs += 1;
            continue;
        }

        // Re-validate reparse/cloud status before opening. For ordinary files, open with
        // FILE_FLAG_OPEN_REPARSE_POINT and verify the open handle's own attributes to close
        // TOCTOU symlink swaps. For verified benign non-surrogate reparse files (e.g., Windows
        // CompactOS/WOF or locally hydrated CloudFilter), open without FILE_FLAG_OPEN_REPARSE_POINT
        // so the filter driver serves real file bytes instead of a 0-byte raw stream.
        let meta = fs::symlink_metadata(&item.disk_path)
            .map_err(|e| format!("stat {}: {e}", item.disk_path.display()))?;
        if is_reparse_or_cloud_placeholder(&item.disk_path, &meta) {
            continue;
        }
        let benign_reparse = (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0;
        let mut opts = OpenOptions::new();
        opts.read(true).share_mode(7);
        if !benign_reparse {
            opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0);
        }
        let mut f = opts
            .open(&item.disk_path)
            .map_err(|e| format!("abrir {}: {e}", item.disk_path.display()))?;
        let live_meta = f
            .metadata()
            .map_err(|e| format!("metadata {}: {e}", item.disk_path.display()))?;
        let live_attr = live_meta.file_attributes();
        let unsafe_live = live_meta.is_dir()
            || (live_attr & (FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0 | FILE_ATTRIBUTE_RECALL_ON_OPEN.0)) != 0
            || if benign_reparse {
                snapshots_has_reparse_point(&item.disk_path)
            } else {
                (live_attr & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0
            };
        if unsafe_live {
            continue;
        }
        let file_size = live_meta.len();
        let mtime_unix = live_meta
            .modified()
            .map(system_time_to_unix)
            .unwrap_or(item.mtime_unix);

        write_tar_entry_header(&mut lz4, &item.archive_rel, file_size, mtime_unix, false)
            .map_err(|e| format!("gravar cabeçalho de arquivo: {e}"))?;

        let precomp = is_precompressed_ext(&item.disk_path);
        lz4.set_precompressed_hint(precomp);

        let mut remaining = file_size;
        while remaining > 0 {
            let want = (remaining as usize).min(io_buf.len());
            let n = f
                .read(&mut io_buf[..want])
                .map_err(|e| format!("ler {}: {e}", item.disk_path.display()))?;
            if n == 0 {
                return Err(format!(
                    "arquivo '{}' truncado durante compactação (esperado {file_size} bytes)",
                    item.archive_rel
                ));
            }
            lz4.write_all(&io_buf[..n])
                .map_err(|e| format!("compactar {}: {e}", item.archive_rel))?;
            remaining -= n as u64;
        }

        // Pad TAR entry to 512-byte boundary.
        lz4.set_precompressed_hint(false);
        let rem = (file_size % TAR_BLOCK as u64) as usize;
        if rem != 0 {
            let pad = [0u8; TAR_BLOCK];
            lz4.write_all(&pad[..TAR_BLOCK - rem])
                .map_err(|e| format!("padding tar: {e}"))?;
        }
        stats.files += 1;
        stats.raw_bytes = stats.raw_bytes.saturating_add(file_size);
    }

    // Standard POSIX TAR end-of-archive: two 512-byte zero blocks.
    lz4.set_precompressed_hint(false);
    let eof_blocks = [0u8; TAR_BLOCK * 2];
    lz4.write_all(&eof_blocks)
        .map_err(|e| format!("gravar fim do tar: {e}"))?;

    let (mut bw, lz4_stats) = lz4
        .finish()
        .map_err(|e| format!("finalizar frame LZ4: {e}"))?;
    bw.flush().map_err(|e| format!("flush .tar.lz4: {e}"))?;
    drop(bw);

    stats.archive_bytes = fs::metadata(dest_archive).map(|m| m.len()).unwrap_or(0);
    stats.compressed_blocks = lz4_stats.compressed_blocks;
    stats.uncompressed_blocks = lz4_stats.uncompressed_blocks;
    Ok(stats)
}

/// Walks a local directory (skipping symlinks/reparse points and cloud-only placeholders)
/// and packs it into a `.tar.lz4` archive. If `include_root_name` is true, entries are
/// rooted under `<dir_name>/...` so 1-click extraction restores the folder directly.
pub fn pack_dir_to_tar_lz4(
    src_dir: &Path,
    dest_archive: &Path,
    include_root_name: bool,
) -> Result<PackStats, String> {
    let root_meta = fs::symlink_metadata(src_dir)
        .map_err(|e| format!("pasta não encontrada '{}': {e}", src_dir.display()))?;
    if !root_meta.is_dir() || is_reparse_or_cloud_placeholder(src_dir, &root_meta) {
        return Err("origem inválida ou link simbólico/junção".into());
    }
    let root_prefix = if include_root_name {
        src_dir
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    } else {
        None
    };

    let mut sources = Vec::new();
    if let Some(ref pref) = root_prefix {
        sources.push(PackSource {
            archive_rel: pref.clone(),
            disk_path: src_dir.to_path_buf(),
            is_dir: true,
            size: 0,
            mtime_unix: root_meta.modified().map(system_time_to_unix).unwrap_or(0),
        });
    }

    let mut stack = vec![(src_dir.to_path_buf(), root_prefix.unwrap_or_default())];
    while let Some((dir_path, rel_prefix)) = stack.pop() {
        let rd = fs::read_dir(&dir_path)
            .map_err(|e| format!("ler pasta '{}': {e}", dir_path.display()))?;
        for entry in rd.flatten() {
            let p = entry.path();
            let Ok(meta) = fs::symlink_metadata(&p) else {
                continue;
            };
            if is_reparse_or_cloud_placeholder(&p, &meta) {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let archive_rel = if rel_prefix.is_empty() {
                name
            } else {
                format!("{rel_prefix}/{name}")
            };
            let mtime_unix = meta.modified().map(system_time_to_unix).unwrap_or(0);
            if meta.is_dir() {
                sources.push(PackSource {
                    archive_rel: archive_rel.clone(),
                    disk_path: p.clone(),
                    is_dir: true,
                    size: 0,
                    mtime_unix,
                });
                stack.push((p, archive_rel));
            } else {
                sources.push(PackSource {
                    archive_rel,
                    disk_path: p,
                    is_dir: false,
                    size: meta.len(),
                    mtime_unix,
                });
            }
        }
    }

    pack_entries_to_tar_lz4(&sources, dest_archive)
}

/// Packs a single local file into a `.tar.lz4` archive containing its basename.
pub fn pack_file_to_tar_lz4(src_file: &Path, dest_archive: &Path) -> Result<PackStats, String> {
    let meta = fs::symlink_metadata(src_file)
        .map_err(|e| format!("arquivo não encontrado '{}': {e}", src_file.display()))?;
    if meta.is_dir() || is_reparse_or_cloud_placeholder(src_file, &meta) {
        return Err("origem não é um arquivo regular local".into());
    }
    let name = src_file
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "nome de arquivo inválido".to_string())?;
    let src = PackSource {
        archive_rel: name.to_string(),
        disk_path: src_file.to_path_buf(),
        is_dir: false,
        size: meta.len(),
        mtime_unix: meta.modified().map(system_time_to_unix).unwrap_or(0),
    };
    pack_entries_to_tar_lz4(&[src], dest_archive)
}

// ---- TAR Streaming Parser ----

fn parse_tar_octal(field: &[u8]) -> Result<u64, String> {
    // Support GNU base-256 extension (high bit set on first byte) as well as standard octal.
    if !field.is_empty() && (field[0] & 0x80) != 0 {
        if (field[0] & 0x40) != 0 {
            return Err("negative TAR base-256 numeric field rejected".into());
        }
        let mut val = (field[0] & 0x7F) as u64;
        for &b in &field[1..] {
            if val > (u64::MAX >> 8) {
                return Err("TAR base-256 numeric overflow".into());
            }
            val = (val << 8) | (b as u64);
        }
        return Ok(val);
    }
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    let s = std::str::from_utf8(&field[..end])
        .map_err(|_| "invalid UTF-8 in TAR octal header field".to_string())?
        .trim();
    if s.is_empty() {
        return Ok(0);
    }
    u64::from_str_radix(s, 8).map_err(|_| format!("invalid octal TAR header field: '{s}'"))
}

fn verify_tar_checksum(hdr: &[u8; TAR_BLOCK]) -> Result<(), String> {
    let expected = parse_tar_octal(&hdr[148..156])?;
    let mut unsigned_sum = 0u64;
    let mut signed_sum = 0i64;
    for (i, &b) in hdr.iter().enumerate() {
        let v = if (148..156).contains(&i) { b' ' } else { b };
        unsigned_sum += v as u64;
        signed_sum += (v as i8) as i64;
    }
    if expected == unsigned_sum || (signed_sum >= 0 && expected == signed_sum as u64) {
        Ok(())
    } else {
        Err(format!(
            "TAR header checksum mismatch (expected {expected}, computed {unsigned_sum})"
        ))
    }
}

fn decode_cstr(field: &[u8]) -> Result<String, String> {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    std::str::from_utf8(&field[..end])
        .map(str::to_string)
        .map_err(|_| "non-UTF-8 filename in TAR header".to_string())
}

#[derive(Default, Clone)]
struct PaxAttrs {
    path: Option<String>,
    size: Option<u64>,
    mtime: Option<u64>,
}

fn parse_pax_payload(data: &[u8], out: &mut PaxAttrs) -> Result<(), String> {
    let mut pos = 0usize;
    while pos < data.len() {
        let sp = data[pos..]
            .iter()
            .position(|&b| b == b' ')
            .ok_or_else(|| "malformed PAX extended header (missing space)".to_string())?;
        let len_str = std::str::from_utf8(&data[pos..pos + sp])
            .map_err(|_| "invalid UTF-8 in PAX length".to_string())?;
        let rec_len: usize = len_str
            .parse()
            .map_err(|_| format!("invalid PAX record length '{len_str}'"))?;
        if rec_len < sp + 2 || pos + rec_len > data.len() {
            return Err("PAX record length out of bounds".into());
        }
        let rec = &data[pos + sp + 1..pos + rec_len];
        let trimmed = rec.strip_suffix(b"\n").unwrap_or(rec);
        if let Some(eq) = trimmed.iter().position(|&b| b == b'=') {
            let key = std::str::from_utf8(&trimmed[..eq]).unwrap_or_default();
            let val_bytes = &trimmed[eq + 1..];
            match key {
                "path" => {
                    let v = std::str::from_utf8(val_bytes)
                        .map_err(|_| "non-UTF-8 PAX path".to_string())?;
                    out.path = Some(v.to_string());
                }
                "size" => {
                    let v = std::str::from_utf8(val_bytes)
                        .map_err(|_| "invalid PAX size".to_string())?;
                    out.size = Some(
                        v.trim()
                            .parse::<u64>()
                            .map_err(|_| format!("invalid PAX size '{v}'"))?,
                    );
                }
                "mtime" => {
                    let v = std::str::from_utf8(val_bytes)
                        .map_err(|_| "invalid PAX mtime".to_string())?;
                    let secs_part = v.trim().split('.').next().unwrap_or("0");
                    if let Ok(sec) = secs_part.parse::<u64>() {
                        out.mtime = Some(sec);
                    }
                }
                _ => {}
            }
        }
        pos += rec_len;
    }
    Ok(())
}

fn read_exact_or_zero<R: Read>(r: &mut R, buf: &mut [u8]) -> io::Result<bool> {
    let mut got = 0usize;
    while got < buf.len() {
        match r.read(&mut buf[got..])? {
            0 if got == 0 => return Ok(false),
            0 => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "truncated TAR stream",
                ));
            }
            n => got += n,
        }
    }
    Ok(true)
}

fn skip_exact<R: Read>(r: &mut R, mut bytes: u64, scratch: &mut [u8]) -> io::Result<()> {
    while bytes > 0 {
        let take = (bytes as usize).min(scratch.len());
        r.read_exact(&mut scratch[..take])?;
        bytes -= take as u64;
    }
    Ok(())
}

/// Streams through a `.tar.lz4` archive calling `on_entry` for every validated file/directory entry.
fn stream_tar_lz4<R: Read, F>(reader: R, mut on_entry: F) -> Result<(), String>
where
    F: FnMut(&TarLz4Entry, &mut dyn Read) -> Result<(), String>,
{
    let mut lz4 = Lz4FrameReader::new(reader);
    let mut hdr = [0u8; TAR_BLOCK];
    let mut scratch = vec![0u8; STREAM_IO_BUF];
    let mut global_pax = PaxAttrs::default();
    let mut next_pax = PaxAttrs::default();
    let mut next_gnu_long_name: Option<String> = None;
    let mut entries_seen = 0usize;
    let mut total_bytes = 0u64;

    loop {
        let got = read_exact_or_zero(&mut lz4, &mut hdr)
            .map_err(|e| format!("ler cabeçalho TAR: {e}"))?;
        if !got {
            break;
        }
        if hdr.iter().all(|&b| b == 0) {
            // Standard TAR end-of-archive zero block; consume remaining bytes (bounded) to verify LZ4 content XXH32!
            const MAX_TAR_EOF_TRAIL_BYTES: u64 = 16 * 1024 * 1024;
            let mut drain = [0u8; 8192];
            let mut trailed = 0u64;
            loop {
                let n = lz4
                    .read(&mut drain)
                    .map_err(|e| format!("validar checksum final LZ4: {e}"))?;
                if n == 0 {
                    break;
                }
                trailed = trailed.saturating_add(n as u64);
                if trailed > MAX_TAR_EOF_TRAIL_BYTES {
                    return Err("arquivo .tar.lz4 excede o limite de padding após EOF".into());
                }
            }
            break;
        }

        verify_tar_checksum(&hdr)?;
        let raw_size = parse_tar_octal(&hdr[124..136])?;
        let raw_mtime = parse_tar_octal(&hdr[136..148])?;
        let typeflag = hdr[156];
        let padded = |sz: u64| -> u64 {
            let rem = sz % TAR_BLOCK as u64;
            if rem == 0 {
                0
            } else {
                TAR_BLOCK as u64 - rem
            }
        };

        // PAX per-entry ('x') or global ('g') extended headers.
        if typeflag == b'x' || typeflag == b'g' {
            if raw_size > 1024 * 1024 {
                return Err("PAX extended header exceeds 1 MiB safety limit".into());
            }
            let mut payload = vec![0u8; raw_size as usize];
            lz4.read_exact(&mut payload)
                .map_err(|e| format!("ler cabeçalho PAX: {e}"))?;
            skip_exact(&mut lz4, padded(raw_size), &mut scratch)
                .map_err(|e| format!("alinhar cabeçalho PAX: {e}"))?;
            if typeflag == b'x' {
                parse_pax_payload(&payload, &mut next_pax)?;
            } else {
                parse_pax_payload(&payload, &mut global_pax)?;
            }
            continue;
        }

        // GNU LongName ('L') interoperability.
        if typeflag == b'L' {
            if raw_size > 64 * 1024 {
                return Err("GNU LongName exceeds 64 KiB safety limit".into());
            }
            let mut payload = vec![0u8; raw_size as usize];
            lz4.read_exact(&mut payload)
                .map_err(|e| format!("ler GNU LongName: {e}"))?;
            skip_exact(&mut lz4, padded(raw_size), &mut scratch)
                .map_err(|e| format!("alinhar GNU LongName: {e}"))?;
            let end = payload
                .iter()
                .position(|&b| b == 0)
                .unwrap_or(payload.len());
            let s = std::str::from_utf8(&payload[..end])
                .map_err(|_| "non-UTF-8 GNU LongName".to_string())?;
            next_gnu_long_name = Some(s.to_string());
            continue;
        }

        // Reject symlinks, hardlinks, device nodes, and FIFOs unconditionally.
        if matches!(typeflag, b'1' | b'2' | b'3' | b'4' | b'6') {
            return Err(format!(
                "entrada TAR insegura rejeitada (typeflag '{}')",
                typeflag as char
            ));
        }

        let pax_cur = std::mem::take(&mut next_pax);
        let gnu_name = next_gnu_long_name.take();

        let size = pax_cur
            .size
            .or(global_pax.size)
            .unwrap_or(raw_size);
        let mtime_unix = pax_cur
            .mtime
            .or(global_pax.mtime)
            .unwrap_or(raw_mtime);

        let raw_path = if let Some(p) = pax_cur.path.or(gnu_name).or_else(|| global_pax.path.clone()) {
            p
        } else {
            let name = decode_cstr(&hdr[0..100])?;
            let prefix = decode_cstr(&hdr[345..500])?;
            if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            }
        };

        let is_dir = typeflag == b'5' || raw_path.ends_with('/');
        let is_regular = typeflag == b'0' || typeflag == 0;
        if is_dir && size != 0 {
            return Err("entrada de pasta TAR com payload não-zero rejeitada".into());
        }
        if !is_dir && !is_regular {
            // Cap unknown benign metadata blocks and count them against total_bytes (checked arithmetic).
            if size > MAX_UNKNOWN_TAR_PAYLOAD_BYTES {
                return Err("bloco de metadados TAR desconhecido excede limite de segurança".into());
            }
            total_bytes = total_bytes
                .checked_add(size)
                .ok_or_else(|| "estouro no tamanho total do arquivo".to_string())?;
            if total_bytes > MAX_TOTAL_EXTRACT_BYTES {
                return Err("tamanho total descomprimido excede limite de segurança".into());
            }
            let skip_len = size
                .checked_add(padded(size))
                .ok_or_else(|| "estouro ao alinhar bloco TAR".to_string())?;
            skip_exact(&mut lz4, skip_len, &mut scratch)
                .map_err(|e| format!("pular bloco TAR: {e}"))?;
            continue;
        }

        entries_seen += 1;
        if entries_seen > MAX_ARCHIVE_ENTRIES {
            return Err(format!(
                "arquivo excede limite de segurança de {MAX_ARCHIVE_ENTRIES} entradas"
            ));
        }
        if !is_dir && size > MAX_SINGLE_FILE_BYTES {
            return Err(format!(
                "entrada excede limite de segurança por arquivo ({size} bytes)"
            ));
        }
        if !is_dir {
            total_bytes = total_bytes
                .checked_add(size)
                .ok_or_else(|| "estouro no tamanho total do arquivo".to_string())?;
            if total_bytes > MAX_TOTAL_EXTRACT_BYTES {
                return Err("tamanho total descomprimido excede limite de segurança".into());
            }
        }

        // Ignore root "." directory entry if emitted by external tar tools.
        let trimmed_raw = raw_path.trim_end_matches('/');
        if is_dir && (trimmed_raw.is_empty() || trimmed_raw == ".") {
            continue;
        }

        let clean_path = sanitize_archive_rel_path(&raw_path)?;
        let entry = TarLz4Entry {
            path: clean_path,
            size: if is_dir { 0 } else { size },
            mtime_unix,
            is_dir,
        };

        let mut limited = (&mut lz4).take(size);
        on_entry(&entry, &mut limited)?;
        let unread = limited.limit();
        if unread > 0 {
            skip_exact(&mut lz4, unread, &mut scratch)
                .map_err(|e| format!("consumir restante da entrada TAR: {e}"))?;
        }
        let pad = padded(size);
        if pad > 0 {
            skip_exact(&mut lz4, pad, &mut scratch)
                .map_err(|e| format!("alinhar entrada TAR: {e}"))?;
        }
    }

    Ok(())
}

/// Lists all validated entries in a `.tar.lz4` archive without buffering the archive in RAM.
pub fn list_tar_lz4_entries(archive_path: &Path) -> Result<Vec<TarLz4Entry>, String> {
    let f = File::open(archive_path).map_err(|e| format!("abrir arquivo .tar.lz4: {e}"))?;
    let reader = BufReader::with_capacity(STREAM_IO_BUF, f);
    let mut entries = Vec::new();
    stream_tar_lz4(reader, |entry, _body| {
        entries.push(entry.clone());
        Ok(())
    })?;
    Ok(entries)
}

fn ensure_safe_dir_chain(root: &Path, rel_dir: &str) -> Result<PathBuf, String> {
    if path_has_reparse_point(root) {
        return Err("pasta de destino é link simbólico ou junção".into());
    }
    let mut cur = root.to_path_buf();
    for seg in rel_dir.split('/').filter(|s| !s.is_empty()) {
        cur.push(seg);
        if let Ok(meta) = fs::symlink_metadata(&cur) {
            if path_has_reparse_point(&cur) {
                return Err(format!(
                    "subpasta '{}' é link simbólico ou junção",
                    cur.display()
                ));
            }
            if !meta.is_dir() {
                return Err(format!(
                    "conflito ao criar pasta '{}': já existe arquivo com esse nome",
                    cur.display()
                ));
            }
        } else {
            fs::create_dir(&cur).map_err(|e| format!("criar pasta '{}': {e}", cur.display()))?;
        }
    }
    Ok(cur)
}

pub(crate) fn non_colliding_segment(parent_dir: &Path, name: &str, is_file: bool) -> Result<String, String> {
    if fs::symlink_metadata(parent_dir.join(name)).is_err() {
        return Ok(name.to_string());
    }
    let (stem, ext) = if is_file {
        match name.rsplit_once('.') {
            Some((s, e)) if !s.is_empty() => (s, Some(e)),
            _ => (name, None),
        }
    } else {
        (name, None)
    };
    for n in 2..10_000 {
        let cand = match ext {
            Some(e) => format!("{stem} ({n}).{e}"),
            None => format!("{stem} ({n})"),
        };
        if fs::symlink_metadata(parent_dir.join(&cand)).is_err() {
            return Ok(cand);
        }
    }
    Err(format!("muitas colisões de nome para '{name}'"))
}

pub(crate) struct TempDirGuard {
    path: Option<PathBuf>,
}

impl TempDirGuard {
    pub(crate) fn create_under(parent_dir: &Path) -> Result<Self, String> {
        static SEQ: AtomicU32 = AtomicU32::new(0);
        for _ in 0..64 {
            let n = SEQ.fetch_add(1, Relaxed);
            let p = parent_dir.join(format!(".prisma-extract-{}-{n}", std::process::id()));
            if fs::create_dir(&p).is_ok() {
                return Ok(Self { path: Some(p) });
            }
        }
        Err("não foi possível criar pasta temporária de extração".into())
    }

    pub(crate) fn path(&self) -> &Path {
        self.path.as_deref().unwrap_or_else(|| Path::new(""))
    }

    pub(crate) fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        if let Some(p) = self.path.take() {
            let _ = fs::remove_dir_all(p);
        }
    }
}

struct StreamExtractSummary {
    files: usize,
    dirs: usize,
    bytes: u64,
    top_segments: BTreeMap<String, String>,
    single_file_only: Option<String>,
    total_entries: usize,
}

fn extract_tar_lz4_single_pass(
    archive_path: &Path,
    dest_dir: &Path,
    allow_overwrite: bool,
) -> Result<StreamExtractSummary, String> {
    if path_has_reparse_point(dest_dir) {
        return Err("pasta de destino é link simbólico ou junção".into());
    }
    if fs::symlink_metadata(dest_dir).is_err() {
        fs::create_dir_all(dest_dir).map_err(|e| format!("criar pasta de destino: {e}"))?;
    } else if !dest_dir.is_dir() {
        return Err("destino de extração não é uma pasta".into());
    }

    let f = File::open(archive_path).map_err(|e| format!("abrir arquivo .tar.lz4: {e}"))?;
    let reader = BufReader::with_capacity(STREAM_IO_BUF, f);
    let mut io_buf = vec![0u8; STREAM_IO_BUF];
    let mut summary = StreamExtractSummary {
        files: 0,
        dirs: 0,
        bytes: 0,
        top_segments: BTreeMap::new(),
        single_file_only: None,
        total_entries: 0,
    };
    let mut next_space_check = 0u64;

    stream_tar_lz4(reader, |entry, body| {
        let clean = sanitize_archive_rel_path(&entry.path)?;
        if let Some(first) = clean.split('/').next() {
            if !first.is_empty() {
                summary
                    .top_segments
                    .entry(first.to_lowercase())
                    .or_insert_with(|| first.to_string());
            }
        }
        summary.total_entries += 1;
        if summary.total_entries == 1 && !entry.is_dir && !clean.contains('/') {
            summary.single_file_only = Some(clean.clone());
        } else {
            summary.single_file_only = None;
        }

        if entry.is_dir {
            ensure_safe_dir_chain(dest_dir, &clean)?;
            summary.dirs += 1;
            return Ok(());
        }

        if entry.size >= 16 * 1024 * 1024 || summary.bytes >= next_space_check {
            check_available_disk_space(dest_dir, entry.size.max(1024 * 1024))?;
            next_space_check = summary.bytes.saturating_add(64 * 1024 * 1024);
        }

        let (parent_rel, file_name) = match clean.rsplit_once('/') {
            Some((p, n)) => (p, n),
            None => ("", clean.as_str()),
        };
        let parent_dir = ensure_safe_dir_chain(dest_dir, parent_rel)?;
        let target_path = parent_dir.join(file_name);
        if path_has_reparse_point(&target_path) {
            return Err(format!(
                "destino '{}' é link simbólico ou junção",
                target_path.display()
            ));
        }

        let out_file = if allow_overwrite {
            OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(&target_path)
        } else {
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&target_path)
        }
        .map_err(|e| format!("criar '{}': {e}", target_path.display()))?;

        let mut bw = BufWriter::with_capacity(STREAM_IO_BUF, out_file);
        let mut written = 0u64;
        loop {
            let n = body
                .read(&mut io_buf)
                .map_err(|e| format!("descomprimir '{}': {e}", clean))?;
            if n == 0 {
                break;
            }
            bw.write_all(&io_buf[..n])
                .map_err(|e| format!("gravar '{}': {e}", target_path.display()))?;
            written += n as u64;
        }
        bw.flush()
            .map_err(|e| format!("flush '{}': {e}", target_path.display()))?;
        if entry.mtime_unix != 0 {
            // Apply mtime directly on the open handle (zero TOCTOU swap window, zero extra open syscall).
            set_open_file_mtime(bw.get_ref(), unix_to_filetime(entry.mtime_unix));
        }
        drop(bw);

        summary.files += 1;
        summary.bytes = summary.bytes.saturating_add(written);
        Ok(())
    })?;

    Ok(summary)
}

/// Extracts a single file entry from `archive_path` directly into `dest_file` in one streaming pass.
pub fn extract_tar_lz4_single_entry(
    archive_path: &Path,
    inner_rel: &str,
    dest_file: &Path,
) -> Result<(), String> {
    let clean_target = sanitize_archive_rel_path(inner_rel)?;
    let f = File::open(archive_path).map_err(|e| format!("abrir arquivo .tar.lz4: {e}"))?;
    let reader = BufReader::with_capacity(STREAM_IO_BUF, f);
    let mut io_buf = vec![0u8; STREAM_IO_BUF];
    let mut found = false;

    stream_tar_lz4(reader, |entry, body| {
        let clean = sanitize_archive_rel_path(&entry.path)?;
        if found || entry.is_dir || !eq_fold(&clean, &clean_target) {
            return Ok(());
        }
        if let Some(parent) = dest_file.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("criar pasta de prévia: {e}"))?;
        }
        let out_file =
            File::create(dest_file).map_err(|e| format!("criar '{}': {e}", dest_file.display()))?;
        let mut bw = BufWriter::with_capacity(STREAM_IO_BUF, out_file);
        loop {
            let n = body
                .read(&mut io_buf)
                .map_err(|e| format!("descomprimir '{}': {e}", clean))?;
            if n == 0 {
                break;
            }
            bw.write_all(&io_buf[..n])
                .map_err(|e| format!("gravar '{}': {e}", dest_file.display()))?;
        }
        bw.flush()
            .map_err(|e| format!("flush '{}': {e}", dest_file.display()))?;
        found = true;
        Ok(())
    })?;

    if !found {
        return Err(format!("Entry '{clean_target}' not found in .tar.lz4"));
    }
    Ok(())
}

/// Extracts all validated entries from `archive_path` directly into `dest_dir` in a single
/// streaming pass without overwriting existing files (`CREATE_NEW`).
pub fn extract_tar_lz4_to_dir(
    archive_path: &Path,
    dest_dir: &Path,
) -> Result<ExtractOutcome, String> {
    let summary = extract_tar_lz4_single_pass(archive_path, dest_dir, false)?;
    Ok(ExtractOutcome {
        extracted_root: dest_dir.to_path_buf(),
        files: summary.files,
        dirs: summary.dirs,
        bytes: summary.bytes,
        created_wrapper_dir: false,
        remapped_root: None,
    })
}

/// Single-pass smart 1-click `.tar.lz4` extraction:
/// - Streams into a same-volume sibling staging directory (RAII auto-cleaned on any error or
///   corrupt LZ4 XXH32 checksum) so the archive is decompressed **only once**.
/// - **1 top-level root segment** (single folder `Projeto/...` or single file `relatorio.pdf`):
///   O(1) renames directly into `parent_dir` (zero double `Projeto\Projeto\` nesting), using a
///   collision-safe name (`Projeto (2)` / `relatorio (2).pdf`) if `parent_dir.join(root_seg)` exists.
/// - **`>= 2` distinct top-level segments** (loose archive): O(1) renames the staging folder to
///   a collision-safe subfolder `parent_dir.join(clean_stem)` (`<Stem>` or `<Stem> (2)`).
pub fn extract_tar_lz4_smart(
    archive_path: &Path,
    parent_dir: &Path,
) -> Result<ExtractOutcome, String> {
    if path_has_reparse_point(parent_dir) {
        return Err("pasta de destino é link simbólico ou junção".into());
    }
    if fs::symlink_metadata(parent_dir).is_err() {
        fs::create_dir_all(parent_dir).map_err(|e| format!("criar pasta de destino: {e}"))?;
    } else if !parent_dir.is_dir() {
        return Err("destino de extração não é uma pasta".into());
    }

    let mut staging = TempDirGuard::create_under(parent_dir)?;
    let summary = extract_tar_lz4_single_pass(archive_path, staging.path(), false)?;
    if summary.total_entries == 0 || summary.top_segments.is_empty() {
        return Ok(ExtractOutcome {
            extracted_root: parent_dir.to_path_buf(),
            files: 0,
            dirs: 0,
            bytes: 0,
            created_wrapper_dir: false,
            remapped_root: None,
        });
    }

    if summary.top_segments.len() == 1 {
        let root_seg = summary.top_segments.into_values().next().unwrap();
        let is_single_file = summary.single_file_only.as_deref() == Some(root_seg.as_str());
        let src = staging.path().join(&root_seg);
        let mut final_seg = non_colliding_segment(parent_dir, &root_seg, is_single_file)?;
        for attempt in 0..32 {
            let dst = parent_dir.join(&final_seg);
            match fs::rename(&src, &dst) {
                Ok(()) => {
                    let remapped_root = (final_seg != root_seg).then_some(final_seg.clone());
                    return Ok(ExtractOutcome {
                        extracted_root: dst,
                        files: summary.files,
                        dirs: summary.dirs,
                        bytes: summary.bytes,
                        created_wrapper_dir: false,
                        remapped_root,
                    });
                }
                Err(e)
                    if attempt < 31
                        && matches!(
                            e.kind(),
                            io::ErrorKind::AlreadyExists | io::ErrorKind::PermissionDenied
                        ) =>
                {
                    final_seg = non_colliding_segment(parent_dir, &root_seg, is_single_file)?;
                }
                Err(e) => {
                    return Err(format!(
                        "mover '{}' para '{}': {e}",
                        src.display(),
                        dst.display()
                    ));
                }
            }
        }
        Err(format!("muitas colisões ao mover '{}'", root_seg))
    } else {
        let raw_stem = archive_stem_clean(archive_path);
        let safe_stem = sanitize_archive_rel_path(&raw_stem)
            .ok()
            .filter(|s| !s.contains('/'))
            .unwrap_or_else(|| "Arquivo".into());
        let mut folder_name = non_colliding_segment(parent_dir, &safe_stem, false)?;
        for attempt in 0..32 {
            let target_sub = parent_dir.join(&folder_name);
            match fs::rename(staging.path(), &target_sub) {
                Ok(()) => {
                    staging.disarm();
                    return Ok(ExtractOutcome {
                        extracted_root: target_sub,
                        files: summary.files,
                        dirs: summary.dirs,
                        bytes: summary.bytes,
                        created_wrapper_dir: true,
                        remapped_root: (folder_name != safe_stem).then_some(folder_name),
                    });
                }
                Err(e)
                    if attempt < 31
                        && matches!(
                            e.kind(),
                            io::ErrorKind::AlreadyExists | io::ErrorKind::PermissionDenied
                        ) =>
                {
                    folder_name = non_colliding_segment(parent_dir, &safe_stem, false)?;
                }
                Err(e) => {
                    return Err(format!(
                        "mover pasta extraída para '{}': {e}",
                        target_sub.display()
                    ));
                }
            }
        }
        Err(format!("muitas colisões ao mover '{}'", safe_stem))
    }
}

/// Extracts a `.tar.lz4` archive directly into an already-existing empty `target_dir` in a single
/// streaming pass: when the archive has a single top-level directory segment (e.g. `Fotos/...`),
/// strips that wrapper segment so contents land directly inside `target_dir` without creating
/// `Fotos/Fotos` or `Fotos (2)`.
pub fn extract_tar_lz4_into_empty_dir(
    archive_path: &Path,
    target_dir: &Path,
) -> Result<ExtractOutcome, String> {
    if path_has_reparse_point(target_dir) {
        return Err("pasta de destino é link simbólico ou junção".into());
    }
    if fs::symlink_metadata(target_dir).is_err() {
        fs::create_dir_all(target_dir).map_err(|e| format!("criar pasta de destino: {e}"))?;
    } else if !target_dir.is_dir() {
        return Err("destino de extração não é uma pasta".into());
    }

    let staging = TempDirGuard::create_under(target_dir)?;
    let summary = extract_tar_lz4_single_pass(archive_path, staging.path(), false)?;
    if summary.total_entries == 0 || summary.top_segments.is_empty() {
        return Ok(ExtractOutcome {
            extracted_root: target_dir.to_path_buf(),
            files: 0,
            dirs: 0,
            bytes: 0,
            created_wrapper_dir: false,
            remapped_root: None,
        });
    }

    let move_from = if summary.top_segments.len() == 1 && summary.single_file_only.is_none() {
        let root_seg = summary.top_segments.values().next().unwrap();
        let inner = staging.path().join(root_seg);
        if inner.is_dir() {
            inner
        } else {
            staging.path().to_path_buf()
        }
    } else {
        staging.path().to_path_buf()
    };

    for entry in fs::read_dir(&move_from)
        .map_err(|e| format!("ler staging '{}': {e}", move_from.display()))?
        .flatten()
    {
        let src = entry.path();
        let dst = target_dir.join(entry.file_name());
        if fs::symlink_metadata(&dst).is_ok() {
            return Err(format!("destino já existe: '{}'", dst.display()));
        }
        fs::rename(&src, &dst)
            .map_err(|e| format!("mover '{}' para '{}': {e}", src.display(), dst.display()))?;
    }

    Ok(ExtractOutcome {
        extracted_root: target_dir.to_path_buf(),
        files: summary.files,
        dirs: summary.dirs,
        bytes: summary.bytes,
        created_wrapper_dir: false,
        remapped_root: None,
    })
}

// ============================================================================
// Private Temp File Helper (User-SID Protected DACL + RAII Cleanup Guard)
// ============================================================================

/// RAII guard that removes a temporary file on drop unless disarmed.
pub struct TempFileGuard {
    path: Option<PathBuf>,
}

impl TempFileGuard {
    pub fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    pub fn path(&self) -> &Path {
        self.path.as_deref().unwrap_or_else(|| Path::new(""))
    }

    pub fn disarm(mut self) -> PathBuf {
        self.path.take().unwrap_or_default()
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(p) = self.path.take() {
            let _ = fs::remove_file(p);
        }
    }
}

/// Creates a unique empty temporary file inside `dir` with a protected current-user-only SID DACL
/// (`CREATE_NEW`, zero TOCTOU exposure).
pub fn create_private_temp_file(dir: &Path, prefix: &str, ext: &str) -> Result<TempFileGuard, String> {
    use windows::Win32::Foundation::GENERIC_WRITE;
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_NONE,
    };

    static SEQ: AtomicU32 = AtomicU32::new(0);
    fs::create_dir_all(dir).map_err(|e| format!("criar pasta temporária: {e}"))?;
    let _ = crate::sys::restrict_path_to_current_user(dir);

    let sec = crate::sys::UserOnlySecurity::current_user()
        .ok_or_else(|| "não foi possível construir DACL exclusiva do usuário atual".to_string())?;
    let sa = sec.attributes();

    for _ in 0..64 {
        let n = SEQ.fetch_add(1, Relaxed);
        let name = format!("~$prisma-{prefix}-{}-{n}.{ext}", std::process::id());
        let path = dir.join(name);
        let wpath = HSTRING::from(path.as_os_str());
        // SAFETY: `wpath` is a valid NUL-terminated UTF-16 `HSTRING` and `sa` points to a live `SECURITY_ATTRIBUTES`.
        let handle = unsafe {
            CreateFileW(
                &wpath,
                GENERIC_WRITE.0,
                FILE_SHARE_NONE,
                Some(&sa),
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        };
        if let Ok(h) = handle {
            // SAFETY: `h` is a valid non-null Win32 file handle returned by `CreateFileW` above.
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(h);
            }
            let _ = crate::sys::restrict_path_to_current_user(&path);
            return Ok(TempFileGuard::new(path));
        }
    }
    Err("não foi possível criar arquivo temporário privado".into())
}

// ============================================================================
// Granular Backup Compression Model, Rules, Merkle Fingerprint & State Store
// ============================================================================

/// How a compressed backup unit updates on Google Drive when its contents change.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CompressUpdateMode {
    /// Uploads `<UnitArchiveName>.tar.lz4` updating the existing Drive `fileId` in-place.
    ReplaceLatest,
    /// Uploads `<UnitArchiveName>_YYYY-MM-DD_HHMMSS.tar.lz4` on each change; if `keep_last > 0`,
    /// moves excess older revisions to Drive trash only after the new upload passes SHA-256 verification.
    DatedHistory { keep_last: u16 },
}

impl Default for CompressUpdateMode {
    fn default() -> Self {
        Self::ReplaceLatest
    }
}

/// Granular compression rule scoped to a relative path inside a backup `Folder::root`:
/// - `""`: entire root folder compressed into one `.tar.lz4`
/// - `"Sub\\Pasta"`: that subfolder and everything inside it
/// - `"dados.db"`: that individual file
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompressRule {
    pub rel: String,
    #[serde(default)]
    pub mode: CompressUpdateMode,
}

/// Normalizes a backup compression rule relative path (`/` -> `\`, trims leading/trailing `\`).
pub fn normalize_compress_rel(raw: &str) -> String {
    let replaced = raw.replace('/', "\\");
    let mut parts = Vec::new();
    for seg in replaced.split('\\') {
        let s = seg.trim();
        if s.is_empty() || s == "." {
            continue;
        }
        parts.push(s);
    }
    parts.join("\\")
}

/// Validates, normalizes, deduplicates (case-insensitive), and orders compression rules
/// so ancestor rules precede descendants.
pub fn sanitize_compress_rules(rules: Vec<CompressRule>) -> Vec<CompressRule> {
    let mut out: Vec<CompressRule> = Vec::with_capacity(rules.len());
    for mut r in rules {
        if r.rel.contains(['\t', '\n', '\r', '\0']) {
            continue;
        }
        r.rel = normalize_compress_rel(&r.rel);
        if r.rel.split('\\').any(|seg| seg == "..") {
            continue;
        }
        if let Some(existing) = out
            .iter_mut()
            .find(|x| eq_fold(&x.rel, &r.rel))
        {
            existing.mode = r.mode;
        } else {
            out.push(r);
        }
    }
    out.sort_by(|a, b| {
        a.rel
            .len()
            .cmp(&b.rel.len())
            .then_with(|| a.rel.to_ascii_lowercase().cmp(&b.rel.to_ascii_lowercase()))
    });
    out
}

/// Parses compact single-line JSON stored in `folders.tsv` column `rest[2]`.
pub fn parse_compress_rules_json(raw: &str) -> Vec<CompressRule> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "[]" {
        return Vec::new();
    }
    serde_json::from_str::<Vec<CompressRule>>(trimmed)
        .map(sanitize_compress_rules)
        .unwrap_or_default()
}

/// Serializes `compress_rules` into compact single-line JSON safe for `folders.tsv` (no tabs/newlines).
pub fn encode_compress_rules_json(rules: &[CompressRule]) -> String {
    if rules.is_empty() {
        return String::new();
    }
    serde_json::to_string(rules)
        .unwrap_or_default()
        .replace(['\t', '\r', '\n'], " ")
}

/// Returns the highest ancestor `CompressRule` owning `rel`, paired with `inherited_from_ancestor`:
/// - `("", rel="a.txt")` -> `Some((root_rule, true))`
/// - `("", rel="")` -> `Some((root_rule, false))`
/// - `("Sub", rel="Sub")` -> `Some((sub_rule, false))`
/// - `("Sub", rel="Sub\\a.txt")` -> `Some((sub_rule, true))`
///
/// Always prefers the highest ancestor (shortest `rule.rel`) so any ancestor rule automatically
/// owns its entire subtree and suppresses redundant child rules.
pub fn effective_compress_owner<'a>(
    rules: &'a [CompressRule],
    rel: &str,
) -> Option<(&'a CompressRule, bool)> {
    let norm = normalize_compress_rel(rel);
    let mut best: Option<(&'a CompressRule, bool)> = None;
    for rule in rules {
        let r_rel = rule.rel.as_str();
        let covers = if r_rel.is_empty() {
            true
        } else if norm.is_empty() {
            false
        } else {
            eq_fold(&norm, r_rel) || inside(&norm, r_rel)
        };
        if !covers {
            continue;
        }
        let inherited = if r_rel.is_empty() {
            !norm.is_empty()
        } else {
            !eq_fold(&norm, r_rel)
        };
        match best {
            None => best = Some((rule, inherited)),
            Some((prev, _)) if r_rel.len() < prev.rel.len() => best = Some((rule, inherited)),
            _ => {}
        }
    }
    best
}

/// Returns active top-level compression units after collapsing any child rules already
/// covered by an ancestor rule.
pub fn active_compress_units(rules: &[CompressRule]) -> Vec<CompressRule> {
    let clean = sanitize_compress_rules(rules.to_vec());
    let mut active: Vec<CompressRule> = Vec::with_capacity(clean.len());
    for rule in clean {
        let covered_by_ancestor = active.iter().any(|anc| {
            anc.rel.is_empty()
                || (!eq_fold(&rule.rel, &anc.rel) && inside(&rule.rel, &anc.rel))
        });
        if !covered_by_ancestor {
            active.push(rule);
        }
    }
    active
}

/// Computes the base archive name (without `.tar.lz4`) and parent Drive relative directory
/// for a compressed unit inside `folder_name`.
///
/// Examples:
/// - `unit_rel == ""` -> `parent_rel = ""`, `base = folder_name` (uploaded inside folder root as `<folder_name>.tar.lz4`)
/// - `unit_rel == "Sub\\Fotos"` -> `parent_rel = "Sub"`, `base = "Fotos"` (uploaded as `Sub\Fotos.tar.lz4`)
/// - `unit_rel == "dados.db"` -> `parent_rel = ""`, `base = "dados.db"` (uploaded as `dados.db.tar.lz4`)
pub fn unit_remote_parent_and_base(folder_name: &str, unit_rel: &str) -> (String, String) {
    let norm = normalize_compress_rel(unit_rel);
    if norm.is_empty() {
        (String::new(), folder_name.to_string())
    } else if let Some((dir, name)) = norm.rsplit_once('\\') {
        (dir.to_string(), name.to_string())
    } else {
        (String::new(), norm)
    }
}

/// Builds the remote `.tar.lz4` filename for a unit given its update mode and UTC timestamp.
pub fn format_unit_archive_name(
    base_name: &str,
    mode: CompressUpdateMode,
    unix_secs: u64,
) -> String {
    match mode {
        CompressUpdateMode::ReplaceLatest => format!("{base_name}.tar.lz4"),
        CompressUpdateMode::DatedHistory { .. } => {
            let (y, mo, d, hh, mm, ss) = unix_to_utc_ymdhms(unix_secs);
            format!("{base_name}_{y:04}-{mo:02}-{d:02}_{hh:02}{mm:02}{ss:02}.tar.lz4")
        }
    }
}

/// Returns `true` if a remote filename looks like a `.tar.lz4` archive (case-insensitive).
pub fn is_tar_lz4_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".tar.lz4") || lower.ends_with(".tlz4")
}

/// Civil UTC breakdown (Howard Hinnant algorithm) for deterministic dated archive filenames.
pub fn unix_to_utc_ymdhms(unix_secs: u64) -> (i32, u32, u32, u32, u32, u32) {
    let days = (unix_secs / 86_400) as i64;
    let sod = (unix_secs % 86_400) as u32;
    let hh = sod / 3600;
    let mm = (sod % 3600) / 60;
    let ss = sod % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64 + era * 400) as i32;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d, hh, mm, ss)
}

/// Computes a deterministic 256-bit Merkle manifest digest (`64`-char lowercase hex SHA-256)
/// over sorted `(rel_inside_unit, size, mtime)` + `encrypted` flag in `< 0.5 ms` with
/// **zero file content reads**.
pub fn compute_unit_merkle_digest(
    unit_rel: &str,
    files: &[(&str, u64, u64)],
    encrypted: bool,
) -> String {
    let mut sorted: Vec<(String, u64, u64)> = files
        .iter()
        .map(|&(rel, sz, mt)| (rel.replace('\\', "/"), sz, mt))
        .collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)).then_with(|| a.2.cmp(&b.2)));

    let mut payload = Vec::with_capacity(64 + sorted.len() * 48);
    payload.extend_from_slice(b"PRISMA-LZ4-UNIT-V1\0");
    payload.extend_from_slice(normalize_compress_rel(unit_rel).as_bytes());
    payload.push(0);
    payload.push(u8::from(encrypted));
    payload.extend_from_slice(&(sorted.len() as u64).to_le_bytes());

    for (rel, sz, mt) in &sorted {
        payload.extend_from_slice(&(rel.len() as u32).to_le_bytes());
        payload.extend_from_slice(rel.as_bytes());
        payload.extend_from_slice(&sz.to_le_bytes());
        payload.extend_from_slice(&mt.to_le_bytes());
    }

    if let Some(digest) = crate::sys::Sha::digest(&payload) {
        hex_lower(&digest)
    } else {
        // Fallback deterministic 64-bit xxh32 pair if CNG were ever unavailable.
        let a = xxh32(&payload, 0);
        let b = xxh32(&payload, 0x9E37_79B1);
        format!("{a:08x}{b:08x}")
    }
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0F) as usize] as char);
    }
    out
}

/// Historical Drive upload record for `CompressUpdateMode::DatedHistory`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompressedRevisionRecord {
    pub drive_id: String,
    pub remote_name: String,
    pub sha256: String,
    pub size: u64,
    pub merkle_hex: String,
    pub created_at: u64,
}

/// Persistent tracking state for one compressed unit inside a backup `Folder`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompressedUnitState {
    pub unit_rel: String,
    pub merkle_hex: String,
    #[serde(default)]
    pub mode: CompressUpdateMode,
    pub latest_drive_id: String,
    pub latest_remote_name: String,
    pub latest_sha256: String,
    pub latest_size: u64,
    pub file_count: usize,
    pub total_plain_bytes: u64,
    pub updated_at: u64,
    #[serde(default)]
    pub encrypted: bool,
    #[serde(default)]
    pub gone: bool,
    #[serde(default)]
    pub history: Vec<CompressedRevisionRecord>,
}

/// Per-folder persistent state file (`<data_dir>/backup/idx/<id>.lz4units.json`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompressedUnitsStore {
    #[serde(default = "default_store_version")]
    pub version: u32,
    #[serde(default)]
    pub units: BTreeMap<String, CompressedUnitState>,
}

fn default_store_version() -> u32 {
    1
}

impl CompressedUnitsStore {
    pub fn store_path(idx_path: &Path) -> PathBuf {
        idx_path.with_extension("lz4units.json")
    }

    pub fn load(idx_path: &Path) -> Self {
        let p = Self::store_path(idx_path);
        let Ok(raw) = fs::read_to_string(&p) else {
            return Self {
                version: 1,
                units: BTreeMap::new(),
            };
        };
        serde_json::from_str::<Self>(&raw).unwrap_or_else(|_| Self {
            version: 1,
            units: BTreeMap::new(),
        })
    }

    pub fn save(&self, idx_path: &Path) -> io::Result<()> {
        let p = Self::store_path(idx_path);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| io::Error::other(format!("serialize lz4units: {e}")))?;
        let tmp = p.with_extension("json.new");
        fs::write(&tmp, json.as_bytes())?;
        if let Err(e) = atomic_replace(&tmp, &p) {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        Ok(())
    }

    /// Looks up a unit state case-insensitively by normalized `unit_rel`.
    pub fn get_ci(&self, unit_rel: &str) -> Option<&CompressedUnitState> {
        let norm = normalize_compress_rel(unit_rel);
        self.units.get(&norm).or_else(|| {
            self.units
                .iter()
                .find(|(k, _)| eq_fold(k, &norm))
                .map(|(_, v)| v)
        })
    }

    /// Removes a unit state case-insensitively and returns it if present.
    pub fn remove_ci(&mut self, unit_rel: &str) -> Option<CompressedUnitState> {
        let norm = normalize_compress_rel(unit_rel);
        let key = if self.units.contains_key(&norm) {
            Some(norm)
        } else {
            self.units
                .keys()
                .find(|k| eq_fold(k, &norm))
                .cloned()
        };
        key.and_then(|k| self.units.remove(&k))
    }

    /// Retains only units matching an active rule in `active_rules`. Returns `true` if any stale unit was removed.
    pub fn retain_active(&mut self, active_rules: &[CompressRule]) -> bool {
        let before = self.units.len();
        self.units.retain(|k, _| {
            active_rules.iter().any(|r| eq_fold(&r.rel, k))
        });
        self.units.len() != before
    }

    pub fn upsert(&mut self, state: CompressedUnitState) {
        let norm = normalize_compress_rel(&state.unit_rel);
        let _ = self.remove_ci(&norm);
        self.units.insert(norm, state);
    }

    /// Returns Drive IDs of older revisions exceeding `keep_last` (oldest first),
    /// without mutating `history` until the caller confirms trash succeeded.
    pub fn excess_history_ids(state: &CompressedUnitState, keep_last: u16) -> Vec<String> {
        if keep_last == 0 {
            return Vec::new();
        }
        let keep = keep_last as usize;
        if state.history.len() <= keep {
            return Vec::new();
        }
        let excess = state.history.len() - keep;
        state.history[..excess]
            .iter()
            .filter(|r| !r.drive_id.is_empty() && r.drive_id != state.latest_drive_id)
            .map(|r| r.drive_id.clone())
            .collect()
    }
}

/// Checks whether a file on disk begins with the official LZ4 Frame magic `0x184D_2204`.
pub fn is_lz4_frame_file(path: &Path) -> bool {
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 4];
    f.read_exact(&mut magic).is_ok() && u32::from_le_bytes(magic) == LZ4_FRAME_MAGIC
}

// ============================================================================
// Unit & Boundary Regression Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn temp_test_dir(tag: &str) -> PathBuf {
        static SEQ: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "prisma_compress_test_{tag}_{}_{}",
            std::process::id(),
            SEQ.fetch_add(1, Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn xxh32_official_vectors_and_streaming_equivalence() {
        // Official Yann Collet XXH32 reference test vectors.
        assert_eq!(xxh32(b"", 0), 0x02CC_5D05);
        assert_eq!(xxh32(b"", 0x9E37_79B1), 0x36B7_8AE7);
        assert_eq!(xxh32(b"a", 0), 0x550D_7456);
        assert_eq!(xxh32(b"abc", 0), 0x32D1_53FF);
        assert_eq!(xxh32(b"abcdefghijklmnopqrstuvwxyz", 0), 0x63A1_4D5F);

        // Verify streaming with irregular chunk splits matches one-shot exactly.
        let mut data = Vec::with_capacity(4096);
        for i in 0..4096u32 {
            data.push(((i.wrapping_mul(31) ^ (i >> 3)) & 0xFF) as u8);
        }
        let oneshot = xxh32(&data, 0);
        let mut st = Xxh32State::new(0);
        let splits = [1usize, 3, 7, 15, 16, 17, 63, 128, 513];
        let mut off = 0usize;
        let mut idx = 0usize;
        while off < data.len() {
            let take = splits[idx % splits.len()].min(data.len() - off);
            st.update(&data[off..off + take]);
            off += take;
            idx += 1;
        }
        assert_eq!(st.digest(), oneshot);

        // Verify official LZ4 Frame v1.9 header checksum for FLG=0x64, BD=0x70.
        let hc = ((xxh32(&[LZ4_FLG_DEFAULT, LZ4_BD_4MIB], 0) >> 8) & 0xFF) as u8;
        assert_eq!(hc, 0xB9);
    }

    #[test]
    fn lz4_block_roundtrip_and_malformed_rejection() {
        // Highly repetitive RLE + mixed text.
        let mut input = Vec::new();
        input.extend_from_slice(&[b'A'; 4096]);
        for i in 0..300 {
            input.extend_from_slice(format!("linha-{i:04}: Prisma .tar.lz4 engine!\n").as_bytes());
        }
        let comp = compress_lz4_block(&input);
        assert!(comp.len() < input.len() / 3, "expected strong compression ratio");
        let dec = decompress_lz4_block(&comp, input.len() + 64).unwrap();
        assert_eq!(dec, input);

        // Short inputs (< MFLIMIT).
        for sz in 0..=16 {
            let small: Vec<u8> = (0..sz).map(|i| (i * 7) as u8).collect();
            let c = compress_lz4_block(&small);
            let d = decompress_lz4_block(&c, 64).unwrap();
            assert_eq!(d, small);
        }

        // Malformed offset == 0 rejected.
        let bad_zero_off = [0x10u8, b'X', 0x00, 0x00];
        assert!(decompress_lz4_block(&bad_zero_off, 1024).is_err());

        // Malformed offset > output len rejected.
        let bad_oob_off = [0x10u8, b'X', 0x05, 0x00];
        assert!(decompress_lz4_block(&bad_oob_off, 1024).is_err());

        // Truncated literals rejected.
        let bad_trunc = [0x50u8, b'A', b'B'];
        assert!(decompress_lz4_block(&bad_trunc, 1024).is_err());

        // Zip-bomb max_output_size cap enforced.
        assert!(decompress_lz4_block(&comp, 128).is_err());
    }

    #[test]
    fn lz4_frame_v19_interop_multi_block_skippable_and_dependent_dict() {
        // 1) Multi-block parallel compression (> 9 MiB -> 3 x 4 MiB blocks) + header/checksum verification.
        let mut payload = Vec::with_capacity(9 * 1024 * 1024 + 1234);
        let pattern = b"The quick brown fox jumps over the lazy dog. Prisma LZ4 Frame v1.9! ";
        while payload.len() < 9 * 1024 * 1024 + 1234 {
            payload.extend_from_slice(pattern);
        }
        payload.truncate(9 * 1024 * 1024 + 1234);

        let mut encoded = Vec::new();
        let mut enc = Lz4FrameWriter::with_threads(&mut encoded, 4);
        enc.write_all(&payload).unwrap();
        let (_, stats) = enc.finish().unwrap();
        assert_eq!(stats.compressed_blocks, 3);
        assert_eq!(stats.uncompressed_blocks, 0);

        // Verify exact official header bytes.
        assert_eq!(&encoded[0..4], &LZ4_FRAME_MAGIC.to_le_bytes());
        assert_eq!(encoded[4], LZ4_FLG_DEFAULT);
        assert_eq!(encoded[5], LZ4_BD_4MIB);
        assert_eq!(encoded[6], 0xB9);

        // Prepend a skippable frame (0x184D_2A55) to test decoder spec compliance.
        let mut with_skip = Vec::new();
        with_skip.extend_from_slice(&0x184D_2A55u32.to_le_bytes());
        with_skip.extend_from_slice(&5u32.to_le_bytes());
        with_skip.extend_from_slice(b"HELLO");
        with_skip.extend_from_slice(&encoded);

        let mut dec = Vec::new();
        Lz4FrameReader::new(Cursor::new(&with_skip))
            .read_to_end(&mut dec)
            .unwrap();
        assert_eq!(dec, payload);

        // Corrupt trailing XXH32 checksum -> decoder MUST reject!
        let mut corrupted = encoded.clone();
        let last = corrupted.len() - 1;
        corrupted[last] ^= 0xFF;
        let mut sink = Vec::new();
        assert!(Lz4FrameReader::new(Cursor::new(&corrupted))
            .read_to_end(&mut sink)
            .is_err());

        // 2) Dependent-block frame (B.Indep = 0, BlockChecksum = 1, ContentSize = 1) interop check.
        let mut dep_frame = Vec::new();
        dep_frame.extend_from_slice(&LZ4_FRAME_MAGIC.to_le_bytes());
        let flg = 0x40 | 0x10 | 0x08 | 0x04; // Ver=01, Indep=0, B.Csum=1, C.Size=1, C.Csum=1
        let bd = 0x40; // 64 KiB max block
        let blk1 = b"ABCDEFGH12345678";
        let blk2_expected = b"ABCDEFGH12345678";
        let total_sz = (blk1.len() + blk2_expected.len()) as u64;
        let mut desc = vec![flg, bd];
        desc.extend_from_slice(&total_sz.to_le_bytes());
        let hc = ((xxh32(&desc, 0) >> 8) & 0xFF) as u8;
        dep_frame.extend_from_slice(&desc);
        dep_frame.push(hc);

        // Block 1: uncompressed 16 bytes + block checksum.
        dep_frame.extend_from_slice(&((blk1.len() as u32) | 0x8000_0000).to_le_bytes());
        dep_frame.extend_from_slice(blk1);
        dep_frame.extend_from_slice(&xxh32(blk1, 0).to_le_bytes());

        // Block 2: compressed match referencing 16 bytes back into block 1's dict!
        // token = 0x0C (0 literals, match len = 12 + 4 = 16), offset = 16 (0x0010 LE).
        let blk2_comp = [0x0Cu8, 16, 0];
        dep_frame.extend_from_slice(&(blk2_comp.len() as u32).to_le_bytes());
        dep_frame.extend_from_slice(&blk2_comp);
        dep_frame.extend_from_slice(&xxh32(&blk2_comp, 0).to_le_bytes());

        // EndMark + ContentChecksum.
        dep_frame.extend_from_slice(&0u32.to_le_bytes());
        let mut full = Vec::new();
        full.extend_from_slice(blk1);
        full.extend_from_slice(blk2_expected);
        dep_frame.extend_from_slice(&xxh32(&full, 0).to_le_bytes());

        let mut dep_out = Vec::new();
        Lz4FrameReader::new(Cursor::new(&dep_frame))
            .read_to_end(&mut dep_out)
            .unwrap();
        assert_eq!(dep_out, full);
    }

    #[test]
    fn incompressible_early_abort_and_precompressed_extensions() {
        assert!(is_precompressed_ext(Path::new("video.MP4")));
        assert!(is_precompressed_ext(Path::new("foto.webp")));
        assert!(is_precompressed_ext(Path::new("backup.tar.lz4")));
        assert!(is_precompressed_ext(Path::new("archive.tlz4")));
        assert!(!is_precompressed_ext(Path::new("codigo.rs")));
        assert!(!is_precompressed_ext(Path::new("save.sav")));

        // Deterministic PRNG pseudo-random high-entropy 512 KiB buffer (incompressible).
        let mut rnd = vec![0u8; 512 * 1024];
        let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
        for b in &mut rnd {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            *b = (state >> 56) as u8;
        }

        let mut encoded = Vec::new();
        let mut enc = Lz4FrameWriter::with_threads(&mut encoded, 2);
        enc.write_all(&rnd).unwrap();
        let (_, stats) = enc.finish().unwrap();
        assert_eq!(stats.compressed_blocks, 0);
        assert_eq!(stats.uncompressed_blocks, 1);

        // Verify raw block flag (high bit 0x8000_0000) is set in the frame!
        let blk_hdr = u32::from_le_bytes([encoded[7], encoded[8], encoded[9], encoded[10]]);
        assert_ne!(blk_hdr & 0x8000_0000, 0);
        assert_eq!((blk_hdr & 0x7FFF_FFFF) as usize, rnd.len());

        let mut decoded = Vec::new();
        Lz4FrameReader::new(Cursor::new(&encoded))
            .read_to_end(&mut decoded)
            .unwrap();
        assert_eq!(decoded, rnd);
    }

    #[test]
    fn archive_stem_clean_handles_compound_and_single_suffixes() {
        assert_eq!(archive_stem_clean(Path::new("Backup.tar.lz4")), "Backup");
        assert_eq!(archive_stem_clean(Path::new("Fotos.TAR.LZ4")), "Fotos");
        assert_eq!(archive_stem_clean(Path::new("Projeto.tlz4")), "Projeto");
        assert_eq!(archive_stem_clean(Path::new("a.b.tar.gz")), "a.b");
        assert_eq!(archive_stem_clean(Path::new("docs.tar.zst")), "docs");
        assert_eq!(archive_stem_clean(Path::new("jogo.7z")), "jogo");
        assert_eq!(archive_stem_clean(Path::new("relatorio.zip")), "relatorio");
        assert_eq!(archive_stem_clean(Path::new("sem_ext")), "sem_ext");
    }

    #[test]
    fn pax_long_utf8_paths_and_smart_extraction_single_vs_multi_root() {
        let root = temp_test_dir("pax_smart");

        // 1) Single-root archive with >100-byte UTF-8 accented path.
        let src_single = root.join("src_single").join("Projeto_Ação");
        let deep = src_single
            .join("subpasta_com_nome_muito_comprido_para_exceder_cem_bytes_no_cabecalho_ustar_padrao")
            .join("documentação_técnica_coração");
        fs::create_dir_all(&deep).unwrap();
        let long_file = deep.join("relatório_final_2026_ação_çãõ.txt");
        let content = b"Conteudo UTF-8 com acentos e caminho > 100 bytes!\n".repeat(120);
        fs::write(&long_file, &content).unwrap();

        let arch_single = root.join("Projeto_Ação.tar.lz4");
        let pack_stats = pack_dir_to_tar_lz4(&src_single, &arch_single, true).unwrap();
        assert_eq!(pack_stats.files, 1);

        let listed = list_tar_lz4_entries(&arch_single).unwrap();
        assert!(listed.iter().any(|e| !e.is_dir && e.path.len() > 100 && e.path.contains("relatório_final_2026_ação_çãõ.txt")));

        // First smart extract: extracts directly as <parent>/Projeto_Ação (no double nesting!).
        let extract_parent = root.join("extract_single");
        let out1 = extract_tar_lz4_smart(&arch_single, &extract_parent).unwrap();
        assert!(!out1.created_wrapper_dir);
        assert_eq!(out1.extracted_root, extract_parent.join("Projeto_Ação"));
        assert!(out1.remapped_root.is_none());
        let restored1 = out1
            .extracted_root
            .join("subpasta_com_nome_muito_comprido_para_exceder_cem_bytes_no_cabecalho_ustar_padrao")
            .join("documentação_técnica_coração")
            .join("relatório_final_2026_ação_çãõ.txt");
        assert_eq!(fs::read(&restored1).unwrap(), content);

        // Second smart extract into same parent: remaps to `Projeto_Ação (2)` without overwriting!
        let out2 = extract_tar_lz4_smart(&arch_single, &extract_parent).unwrap();
        assert!(!out2.created_wrapper_dir);
        assert_eq!(out2.extracted_root, extract_parent.join("Projeto_Ação (2)"));
        assert_eq!(out2.remapped_root.as_deref(), Some("Projeto_Ação (2)"));
        assert_eq!(fs::read(&restored1).unwrap(), content);

        // 2) Multi-root archive (loose files at root): creates clean stem subfolder `<Stem>/`.
        let src_multi = root.join("src_multi");
        fs::create_dir_all(&src_multi).unwrap();
        fs::write(src_multi.join("alpha.txt"), b"alpha").unwrap();
        fs::write(src_multi.join("beta.txt"), b"beta").unwrap();
        let arch_multi = root.join("Fotos.tar.lz4");
        pack_dir_to_tar_lz4(&src_multi, &arch_multi, false).unwrap();

        let extract_multi = root.join("extract_multi");
        let m1 = extract_tar_lz4_smart(&arch_multi, &extract_multi).unwrap();
        assert!(m1.created_wrapper_dir);
        assert_eq!(m1.extracted_root, extract_multi.join("Fotos"));
        assert_eq!(fs::read(m1.extracted_root.join("alpha.txt")).unwrap(), b"alpha");
        assert_eq!(fs::read(m1.extracted_root.join("beta.txt")).unwrap(), b"beta");

        // Second extract into same parent creates `Fotos (2)/` cleanly.
        let m2 = extract_tar_lz4_smart(&arch_multi, &extract_multi).unwrap();
        assert!(m2.created_wrapper_dir);
        assert_eq!(m2.extracted_root, extract_multi.join("Fotos (2)"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn zip_slip_symlink_and_reserved_name_rejection() {
        let root = temp_test_dir("security");

        // Helper to wrap raw TAR header + optional body into a valid LZ4 frame file.
        let write_raw_tar_lz4 = |name: &str, typeflag: u8, file_name: &str| -> PathBuf {
            let p = root.join(file_name);
            let f = File::create(&p).unwrap();
            let mut lz4 = Lz4FrameWriter::with_threads(f, 1);
            let hdr = build_ustar_header(name, 0, 0, typeflag);
            lz4.write_all(&hdr).unwrap();
            lz4.write_all(&[0u8; TAR_BLOCK * 2]).unwrap();
            lz4.finish().unwrap();
            p
        };

        let evil_traversal = write_raw_tar_lz4("../escape.txt", b'0', "evil_dotdot.tar.lz4");
        assert!(list_tar_lz4_entries(&evil_traversal).is_err());

        let evil_symlink = write_raw_tar_lz4("link.txt", b'2', "evil_symlink.tar.lz4");
        assert!(list_tar_lz4_entries(&evil_symlink).is_err());

        let evil_reserved = write_raw_tar_lz4("sub/CON.txt", b'0', "evil_con.tar.lz4");
        assert!(list_tar_lz4_entries(&evil_reserved).is_err());

        let evil_ads = write_raw_tar_lz4("a.txt:hidden", b'0', "evil_ads.tar.lz4");
        assert!(list_tar_lz4_entries(&evil_ads).is_err());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn compress_rules_inheritance_merkle_and_retention() {
        let rules = sanitize_compress_rules(vec![
            CompressRule {
                rel: "Sub/Pasta/Filho".into(),
                mode: CompressUpdateMode::DatedHistory { keep_last: 3 },
            },
            CompressRule {
                rel: "Sub\\Pasta".into(),
                mode: CompressUpdateMode::ReplaceLatest,
            },
            CompressRule {
                rel: "dados.db".into(),
                mode: CompressUpdateMode::DatedHistory { keep_last: 5 },
            },
        ]);

        // Ancestor `Sub\Pasta` wins over redundant child `Sub\Pasta\Filho`.
        let (owner, inherited) = effective_compress_owner(&rules, r"Sub\Pasta\Filho\a.txt").unwrap();
        assert_eq!(owner.rel, r"Sub\Pasta");
        assert!(inherited);

        let (exact, inherited_exact) = effective_compress_owner(&rules, "dados.db").unwrap();
        assert_eq!(exact.rel, "dados.db");
        assert!(!inherited_exact);

        assert!(effective_compress_owner(&rules, "solto.txt").is_none());

        let active = active_compress_units(&rules);
        assert_eq!(active.len(), 2);
        assert_eq!(active[0].rel, "dados.db");
        assert_eq!(active[1].rel, r"Sub\Pasta");

        // Zero-read Merkle fingerprint detects any path, size, mtime, or encryption change.
        let m1 = compute_unit_merkle_digest("Sub", &[("a.txt", 10, 100), ("b.txt", 20, 200)], false);
        let m2 = compute_unit_merkle_digest("Sub", &[("b.txt", 20, 200), ("a.txt", 10, 100)], false);
        assert_eq!(m1, m2, "order-independent deterministic merkle");
        let m_mtime = compute_unit_merkle_digest("Sub", &[("a.txt", 10, 101), ("b.txt", 20, 200)], false);
        let m_size = compute_unit_merkle_digest("Sub", &[("a.txt", 11, 100), ("b.txt", 20, 200)], false);
        let m_enc = compute_unit_merkle_digest("Sub", &[("a.txt", 10, 100), ("b.txt", 20, 200)], true);
        assert_ne!(m1, m_mtime);
        assert_ne!(m1, m_size);
        assert_ne!(m1, m_enc);

        // Retention excess calculation preserves latest and keeps `keep_last`.
        let st = CompressedUnitState {
            unit_rel: "Sub".into(),
            latest_drive_id: "id4".into(),
            history: vec![
                CompressedRevisionRecord { drive_id: "id1".into(), remote_name: "Sub_1.tar.lz4".into(), sha256: "a".into(), size: 1, merkle_hex: "1".into(), created_at: 1 },
                CompressedRevisionRecord { drive_id: "id2".into(), remote_name: "Sub_2.tar.lz4".into(), sha256: "b".into(), size: 2, merkle_hex: "2".into(), created_at: 2 },
                CompressedRevisionRecord { drive_id: "id3".into(), remote_name: "Sub_3.tar.lz4".into(), sha256: "c".into(), size: 3, merkle_hex: "3".into(), created_at: 3 },
                CompressedRevisionRecord { drive_id: "id4".into(), remote_name: "Sub_4.tar.lz4".into(), sha256: "d".into(), size: 4, merkle_hex: "4".into(), created_at: 4 },
            ],
            ..Default::default()
        };
        assert_eq!(CompressedUnitsStore::excess_history_ids(&st, 2), vec!["id1", "id2"]);
        assert!(CompressedUnitsStore::excess_history_ids(&st, 0).is_empty());
    }

    #[test]
    fn tar_base256_overflow_dir_nonzero_and_small_precompressed_bypass() {
        // 1) Base-256 overflow (> u64::MAX) MUST be rejected.
        let mut overflow_field = [0xFFu8; 12];
        overflow_field[0] = 0x80; // positive base-256 with 11 non-zero payload bytes
        assert!(parse_tar_octal(&overflow_field).is_err());

        // 2) Directory entry with non-zero payload MUST be rejected.
        let root = temp_test_dir("tar_edge");
        let bad_dir = root.join("bad_dir.tar.lz4");
        {
            let f = File::create(&bad_dir).unwrap();
            let mut lz4 = Lz4FrameWriter::with_threads(f, 1);
            let hdr = build_ustar_header("dir/", 16, 0, b'5');
            lz4.write_all(&hdr).unwrap();
            lz4.write_all(&[0u8; TAR_BLOCK * 3]).unwrap();
            lz4.finish().unwrap();
        }
        assert!(list_tar_lz4_entries(&bad_dir).is_err());

        // 3) Multiple small (< 4 MiB) pre-compressed `.jpg` files trigger fast raw bypass (>= 95% threshold).
        let pics = root.join("Pics");
        fs::create_dir_all(&pics).unwrap();
        let mut state: u64 = 0x1234_5678_9ABC_DEF0;
        for i in 0..8 {
            let mut buf = vec![0u8; 128 * 1024];
            for b in &mut buf {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                *b = (state >> 56) as u8;
            }
            fs::write(pics.join(format!("img_{i}.jpg")), &buf).unwrap();
        }
        let arch = root.join("Pics.tar.lz4");
        let stats = pack_dir_to_tar_lz4(&pics, &arch, true).unwrap();
        assert_eq!(stats.files, 8);
        assert_eq!(stats.compressed_blocks, 0);
        assert_eq!(stats.uncompressed_blocks, 1);

        // 4) `extract_tar_lz4_into_empty_dir` strips single root folder cleanly without `Pics/Pics` or `Pics (2)`.
        let empty_dst = root.join("EmptyTarget");
        fs::create_dir_all(&empty_dst).unwrap();
        let out = extract_tar_lz4_into_empty_dir(&arch, &empty_dst).unwrap();
        assert_eq!(out.files, 8);
        assert!(empty_dst.join("img_0.jpg").exists());
        assert!(!empty_dst.join("Pics").exists());

        // 5) Corrupt trailing checksum in single-pass `extract_tar_lz4_smart` cleans up staging dir (0 leftover files).
        let mut raw = fs::read(&arch).unwrap();
        let last = raw.len() - 1;
        raw[last] ^= 0xFF;
        let corrupt = root.join("Corrupt.tar.lz4");
        fs::write(&corrupt, &raw).unwrap();
        let clean_dst = root.join("CleanParent");
        fs::create_dir_all(&clean_dst).unwrap();
        assert!(extract_tar_lz4_smart(&corrupt, &clean_dst).is_err());
        assert_eq!(fs::read_dir(&clean_dst).unwrap().count(), 0);

        let _ = fs::remove_dir_all(&root);
    }
}

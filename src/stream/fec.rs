//! FEC do vídeo: cada quadro leva pacotes de paridade Reed-Solomon (10 a 20%, conforme a perda que
//! quem assiste mede), e quem assiste refaz os pedaços que se perderam antes de pedir socorro ao
//! host (o `Nack`, que custa uma invalidação ou um quadro-chave).
//!
//! Zero-allocation hot path:
//! - [`PacketSlab`] stores all packets of a frame in a single contiguous byte buffer + `(offset, len)`
//!   index table and is recycled via [`SlabPool`] between encoder, FEC, and [`super::pace::Pacer`].
//! - [`TxArena`] reuses a single [`reed_solomon_simd::ReedSolomonEncoder`] and flat shard scratch
//!   buffer across frames.
//! - [`Rx`] pre-allocates [`KEEP`] reusable flat [`FrameSlot`] arenas and a persistent
//!   [`reed_solomon_simd::ReedSolomonDecoder`], eliminating per-datagram `Vec<u8>` heap churn.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reed_solomon_simd::{ReedSolomonDecoder, ReedSolomonEncoder};

use super::{write, Msg};

/// Bytes a menos em cada pedaço de vídeo quando a paridade vai junto: o fragmento de paridade leva
/// o tamanho (2) e um byte para ficar par, e o pacote dele tem o mesmo cabeçalho do vídeo.
pub const EXTRA: usize = 4;
/// Quadros guardados para refazer: um pedaço atrasado de um quadro mais velho já não serve.
const KEEP: usize = 8;
/// Janela da medida de perda.
const WINDOW: Duration = Duration::from_secs(1);

/// Contiguous reusable packet arena for one frame (zero per-packet heap allocations).
#[derive(Default)]
pub struct PacketSlab {
    buf: Vec<u8>,
    /// `(offset, len)` of each packet in `buf`.
    spans: Vec<(u32, u16)>,
}

impl PacketSlab {
    pub fn with_capacity(bytes: usize, packets: usize) -> Self {
        Self { buf: Vec::with_capacity(bytes), spans: Vec::with_capacity(packets) }
    }

    pub fn clear(&mut self) {
        self.buf.clear();
        self.spans.clear();
    }

    pub fn len(&self) -> usize {
        self.spans.len()
    }

    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }

    pub fn push_slice(&mut self, pkt: &[u8]) {
        debug_assert!(pkt.len() <= u16::MAX as usize);
        let off = self.buf.len() as u32;
        self.buf.extend_from_slice(pkt);
        self.spans.push((off, pkt.len() as u16));
    }

    /// Appends a packet formed by concatenating `hdr` and `payload` directly into the flat arena.
    pub fn push_header_payload(&mut self, hdr: &[u8], payload: &[u8]) {
        let len = hdr.len() + payload.len();
        debug_assert!(len <= u16::MAX as usize);
        let off = self.buf.len() as u32;
        self.buf.extend_from_slice(hdr);
        self.buf.extend_from_slice(payload);
        self.spans.push((off, len as u16));
    }

    /// Duplicates an existing packet inside the arena (zero extra heap allocation).
    pub fn dup_packet(&mut self, idx: usize) {
        if let Some(&(off, len)) = self.spans.get(idx) {
            let start = self.buf.len() as u32;
            let s = off as usize;
            let l = len as usize;
            self.buf.reserve(l);
            self.buf.extend_from_within(s..s + l);
            self.spans.push((start, len));
        }
    }

    /// Serializes `msg` directly into the contiguous arena using `scratch` (no allocation).
    pub fn push_msg(&mut self, scratch: &mut Vec<u8>, msg: &Msg) {
        write(scratch, msg);
        self.push_slice(scratch);
    }

    #[inline]
    pub fn get(&self, idx: usize) -> Option<&[u8]> {
        let &(off, len) = self.spans.get(idx)?;
        let s = off as usize;
        Some(&self.buf[s..s + len as usize])
    }

    #[cfg(test)]
    pub fn iter(&self) -> impl Iterator<Item = &[u8]> {
        self.spans.iter().map(|&(off, len)| {
            let s = off as usize;
            &self.buf[s..s + len as usize]
        })
    }

    #[cfg(test)]
    pub fn into_vecs(self) -> Vec<Vec<u8>> {
        self.iter().map(<[u8]>::to_vec).collect()
    }
}

/// Thread-safe recycle pool for [`PacketSlab`] instances shared between host and [`super::pace::Pacer`].
#[derive(Clone, Default)]
pub struct SlabPool(Arc<Mutex<Vec<PacketSlab>>>);

impl SlabPool {
    pub fn new(prealloc: usize, bytes: usize, packets: usize) -> Self {
        let mut v = Vec::with_capacity(prealloc);
        for _ in 0..prealloc {
            v.push(PacketSlab::with_capacity(bytes, packets));
        }
        Self(Arc::new(Mutex::new(v)))
    }

    pub fn take(&self) -> PacketSlab {
        let mut s = self
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pop()
            .unwrap_or_else(|| PacketSlab::with_capacity(128 * 1024, 128));
        s.clear();
        s
    }

    pub fn recycle(&self, mut slab: PacketSlab) {
        slab.clear();
        let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if g.len() < 16 {
            g.push(slab);
        }
    }
}

/// Porcentagem de paridade para uma perda medida (em milésimos): 10% sem perda, 20% a partir de 5%.
pub fn percent(loss_permille: u16) -> usize {
    (10 + loss_permille as usize / 5).min(20)
}

/// Pacotes de paridade para um quadro de `n` pedaços: ao menos um.
pub fn recovery_count(n: usize, pct: usize) -> usize {
    (n * pct).div_ceil(100).max(1)
}

fn shard_size(max_chunk: usize) -> usize {
    (max_chunk + 2).next_multiple_of(2)
}

#[inline]
fn fill_shard(dst: &mut [u8], chunk: &[u8]) {
    dst[..2].copy_from_slice(&(chunk.len() as u16).to_le_bytes());
    dst[2..2 + chunk.len()].copy_from_slice(chunk);
    dst[2 + chunk.len()..].fill(0);
}

/// Reusable zero-allocation FEC transmitter arena (keeps Reed-Solomon SIMD tables and scratch warm).
#[derive(Default)]
pub struct TxArena {
    enc: Option<ReedSolomonEncoder>,
    shard_buf: Vec<u8>,
    pkt_scratch: Vec<u8>,
}

impl TxArena {
    /// Generates Reed-Solomon parity packets for `chunks` directly into `out_slab` without per-shard
    /// heap allocations.
    pub fn encode_slices_into<'a, I>(
        &mut self,
        chunks: I,
        count: usize,
        max_len: usize,
        frame: u32,
        pts: i64,
        key: bool,
        pct: usize,
        out_slab: &mut PacketSlab,
    ) where
        I: Iterator<Item = &'a [u8]>,
    {
        if count == 0 || count > u16::MAX as usize || max_len + 2 > u16::MAX as usize {
            return;
        }
        let size = shard_size(max_len);
        let rec = recovery_count(count, pct);
        if !ReedSolomonEncoder::supports(count, rec) {
            return;
        }
        let enc = match &mut self.enc {
            Some(e) => {
                if e.reset(count, rec, size).is_err() {
                    return;
                }
                e
            }
            None => match ReedSolomonEncoder::new(count, rec, size) {
                Ok(e) => self.enc.insert(e),
                Err(_) => return,
            },
        };
        if self.shard_buf.len() < size {
            self.shard_buf.resize(size, 0);
        }
        let scratch_shard = &mut self.shard_buf[..size];
        let mut added = 0usize;
        for c in chunks {
            if c.len() + 2 > size {
                return;
            }
            fill_shard(scratch_shard, c);
            if enc.add_original_shard(&*scratch_shard).is_err() {
                return;
            }
            added += 1;
        }
        if added != count {
            return;
        }
        let Ok(res) = enc.encode() else { return };
        if self.pkt_scratch.capacity() < size + super::VIDEO_HEAD {
            self.pkt_scratch.reserve(size + super::VIDEO_HEAD);
        }
        for (i, p) in res.recovery_iter().enumerate() {
            out_slab.push_msg(
                &mut self.pkt_scratch,
                &Msg::Fec {
                    frame,
                    pts,
                    key,
                    count: count as u16,
                    idx: i as u16,
                    rec: rec as u16,
                    data: p,
                },
            );
        }
    }

    /// Packs a contiguous encoded frame `data` into `Msg::Video` packets + optional Reed-Solomon
    /// parity packets directly inside `out_slab` (zero per-packet heap allocations).
    /// Returns `parity_from` (index of the first FEC parity packet in `out_slab`).
    #[allow(clippy::too_many_arguments)]
    pub fn pack_frame_into(
        &mut self,
        out_slab: &mut PacketSlab,
        data: &[u8],
        space: usize,
        frame: u32,
        pts: i64,
        key: bool,
        fec_pct: usize,
    ) -> usize {
        out_slab.clear();
        if space == 0 {
            return 0;
        }
        let count = data.len().div_ceil(space).max(1);
        if count > u16::MAX as usize {
            return 0;
        }
        if data.is_empty() {
            let hdr = super::video_head_ex(key, false, 0, 1, frame, pts);
            out_slab.push_header_payload(&hdr, &[]);
            return out_slab.len();
        }
        let mut max_len = 0usize;
        for (idx, chunk) in data.chunks(space).enumerate() {
            let hdr = super::video_head_ex(key, false, idx as u16, count as u16, frame, pts);
            out_slab.push_header_payload(&hdr, chunk);
            max_len = max_len.max(chunk.len());
        }
        let parity_from = out_slab.len();
        if fec_pct > 0 {
            self.encode_slices_into(data.chunks(space), count, max_len, frame, pts, key, fec_pct, out_slab);
        }
        parity_from
    }

    /// Convenience wrapper for `&[Vec<u8>]` slices writing into `out_slab`.
    #[cfg(test)]
    pub fn encode_into(
        &mut self,
        chunks: &[Vec<u8>],
        frame: u32,
        pts: i64,
        key: bool,
        pct: usize,
        out_slab: &mut PacketSlab,
    ) {
        let Some(max) = chunks.iter().map(Vec::len).max() else { return };
        self.encode_slices_into(
            chunks.iter().map(Vec::as_slice),
            chunks.len(),
            max,
            frame,
            pts,
            key,
            pct,
            out_slab,
        );
    }
}

/// Os pacotes de paridade de um quadro já cortado em `chunks`, prontos para a rede.
#[cfg(test)]
pub fn packets(chunks: &[Vec<u8>], frame: u32, pts: i64, key: bool, pct: usize) -> Vec<Vec<u8>> {
    let mut arena = TxArena::default();
    let mut slab = PacketSlab::with_capacity(chunks.len() * 256, chunks.len() / 5 + 2);
    arena.encode_into(chunks, frame, pts, key, pct, &mut slab);
    slab.into_vecs()
}

/// Pre-allocated flat frame arena inside [`Rx`] (reused across frames with zero per-datagram alloc).
#[derive(Default)]
struct FrameSlot {
    active: bool,
    frame: u32,
    count: u16,
    key: bool,
    pts: i64,
    /// Flat contiguous storage for received data chunks (each slot reserves `stride` bytes).
    data_buf: Vec<u8>,
    /// Length of chunk `i`, or `u16::MAX` when not yet received.
    data_len: Vec<u16>,
    data_stride: usize,
    /// Pedaços que chegaram pela rede (sem contar os refeitos), para a medida de perda.
    arrived: u16,
    /// Total data shards currently present (arrived + rebuilt).
    have: u16,
    rec: u16,
    /// Flat contiguous storage for received parity shards.
    parity_buf: Vec<u8>,
    parity_idx: Vec<usize>,
    parity_stride: usize,
    done: bool,
}

const MISSING: u16 = u16::MAX;

impl FrameSlot {
    fn reset(&mut self, frame: u32, count: u16, key: bool, pts: i64) {
        self.active = true;
        self.frame = frame;
        self.count = count;
        self.key = key;
        self.pts = pts;
        self.data_len.clear();
        self.data_len.resize(count as usize, MISSING);
        self.data_stride = 0;
        self.arrived = 0;
        self.have = 0;
        self.rec = 0;
        self.parity_idx.clear();
        self.parity_stride = 0;
        self.done = false;
    }

    fn ensure_data_stride(&mut self, need: usize) {
        let stride = need.max(super::MTU);
        if stride <= self.data_stride && self.data_buf.len() >= self.count as usize * self.data_stride {
            return;
        }
        let old_stride = self.data_stride;
        let new_stride = stride.max(self.data_stride);
        let new_total = self.count as usize * new_stride;
        if old_stride == 0 {
            if self.data_buf.len() < new_total {
                self.data_buf.resize(new_total, 0);
            }
            self.data_stride = new_stride;
            return;
        }
        // Rare path: stride grew mid-frame; migrate existing chunks in-place from back to front.
        if self.data_buf.len() < new_total {
            self.data_buf.resize(new_total, 0);
        }
        for i in (0..self.count as usize).rev() {
            let l = self.data_len[i];
            if l != MISSING {
                let src = i * old_stride;
                let dst = i * new_stride;
                self.data_buf.copy_within(src..src + l as usize, dst);
            }
        }
        self.data_stride = new_stride;
    }

    fn store_data(&mut self, idx: usize, chunk: &[u8], count_arrival: bool) -> bool {
        if idx >= self.count as usize || chunk.len() >= MISSING as usize {
            return false;
        }
        if self.data_len[idx] != MISSING {
            return false;
        }
        self.ensure_data_stride(chunk.len());
        let off = idx * self.data_stride;
        self.data_buf[off..off + chunk.len()].copy_from_slice(chunk);
        self.data_len[idx] = chunk.len() as u16;
        self.have += 1;
        if count_arrival {
            self.arrived += 1;
        }
        true
    }

    #[inline]
    fn get_data(&self, idx: usize) -> Option<&[u8]> {
        let len = *self.data_len.get(idx)?;
        if len == MISSING {
            return None;
        }
        let off = idx * self.data_stride;
        Some(&self.data_buf[off..off + len as usize])
    }

    fn store_parity(&mut self, idx: usize, shard: &[u8]) {
        if self.parity_idx.contains(&idx) {
            return;
        }
        if self.parity_stride == 0 {
            self.parity_stride = shard.len();
        } else if self.parity_stride != shard.len() {
            // Keep mismatch visible to rebuild validation by storing nothing extra? No: store mismatch flag.
            self.done = true;
            return;
        }
        let pos = self.parity_idx.len();
        let need = (pos + 1) * self.parity_stride;
        if self.parity_buf.len() < need {
            self.parity_buf.resize(need, 0);
        }
        let off = pos * self.parity_stride;
        self.parity_buf[off..off + shard.len()].copy_from_slice(shard);
        self.parity_idx.push(idx);
    }

    #[inline]
    fn get_parity(&self, pos: usize) -> (usize, &[u8]) {
        let off = pos * self.parity_stride;
        (self.parity_idx[pos], &self.parity_buf[off..off + self.parity_stride])
    }
}

/// O lado de quem assiste: guarda os pedaços e a paridade dos últimos quadros e mede a perda.
/// Uses pre-allocated flat slot arenas and a reusable SIMD Reed-Solomon decoder.
pub struct Rx {
    frames: Vec<FrameSlot>,
    /// Chronological ring order (indices into `frames`, up to `KEEP`).
    order: [usize; KEEP],
    order_len: usize,
    dec: Option<ReedSolomonDecoder>,
    shard_scratch: Vec<u8>,
    pkt_scratch: Vec<u8>,
    seen: u64,
    missed: u64,
    since: Instant,
    loss: u16,
}

impl Default for Rx {
    fn default() -> Self {
        let mut frames = Vec::with_capacity(KEEP);
        for _ in 0..KEEP {
            frames.push(FrameSlot::default());
        }
        Rx {
            frames,
            order: [0; KEEP],
            order_len: 0,
            dec: None,
            shard_scratch: Vec::with_capacity(super::MTU + EXTRA),
            pkt_scratch: Vec::with_capacity(super::MTU + EXTRA),
            seen: 0,
            missed: 0,
            since: Instant::now(),
            loss: 0,
        }
    }
}

fn newer(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) > 0
}

impl Rx {
    /// Perda de pacotes de vídeo da última janela (1 s), em milésimos, antes do FEC refazer. Quadro
    /// que não mandou nenhum pedaço não entra na conta.
    #[cfg(test)]
    pub fn loss_permille(&self) -> u16 {
        self.loss
    }

    /// Fecha a janela da medida quando ela passou: devolve a perda nova, para avisar o host.
    pub fn tick(&mut self, now: Instant) -> Option<u16> {
        if now.duration_since(self.since) < WINDOW {
            return None;
        }
        self.since = now;
        if self.seen > 0 {
            self.loss = (self.missed * 1000 / self.seen).min(1000) as u16;
        }
        self.seen = 0;
        self.missed = 0;
        Some(self.loss)
    }

    fn find_or_alloc(&mut self, frame: u32, count: u16, key: bool, pts: i64) -> Option<usize> {
        if count == 0 {
            return None;
        }
        for k in 0..self.order_len {
            let slot_i = self.order[k];
            if self.frames[slot_i].frame == frame {
                return (self.frames[slot_i].count == count).then_some(slot_i);
            }
        }
        if self.order_len >= KEEP {
            let oldest_i = self.order[0];
            if !newer(frame, self.frames[oldest_i].frame) {
                return None;
            }
            let f = &self.frames[oldest_i];
            self.seen += f.count as u64;
            self.missed += (f.count - f.arrived) as u64;
            // Rotate order left and reuse `oldest_i` slot in-place (zero allocation).
            for k in 0..KEEP - 1 {
                self.order[k] = self.order[k + 1];
            }
            self.order[KEEP - 1] = oldest_i;
            self.frames[oldest_i].reset(frame, count, key, pts);
            return Some(oldest_i);
        }
        let slot_i = self.order_len;
        self.order[self.order_len] = slot_i;
        self.order_len += 1;
        self.frames[slot_i].reset(frame, count, key, pts);
        Some(slot_i)
    }

    /// Zero-allocation receive path: writes any reconstructed `Msg::Video` packets into `out_slab`.
    pub fn data_into(
        &mut self,
        frame: u32,
        count: u16,
        idx: u16,
        key: bool,
        pts: i64,
        chunk: &[u8],
        out_slab: &mut PacketSlab,
    ) {
        let Some(slot_i) = self.find_or_alloc(frame, count, key, pts) else { return };
        self.frames[slot_i].store_data(idx as usize, chunk, true);
        self.rebuild_into(slot_i, out_slab);
    }

    /// Zero-allocation parity receive path: writes any reconstructed `Msg::Video` packets into `out_slab`.
    #[allow(clippy::too_many_arguments)]
    pub fn parity_into(
        &mut self,
        frame: u32,
        count: u16,
        idx: u16,
        rec: u16,
        key: bool,
        pts: i64,
        shard: &[u8],
        out_slab: &mut PacketSlab,
    ) {
        let Some(slot_i) = self.find_or_alloc(frame, count, key, pts) else { return };
        let f = &mut self.frames[slot_i];
        // Mais paridade que pedaços nenhum host manda (até 20%): sem o teto, um host hostil faria
        // guardar 65535 pedaços de paridade por quadro.
        if rec == 0 || rec > count || idx >= rec || (f.rec != 0 && f.rec != rec) || shard.is_empty() || shard.len() % 2 != 0 {
            return;
        }
        f.rec = rec;
        f.store_parity(idx as usize, shard);
        self.rebuild_into(slot_i, out_slab);
    }

    /// Um pedaço de vídeo chegou. Devolve os pacotes de vídeo que a paridade já guardada refez.
    #[cfg(test)]
    pub fn data(&mut self, frame: u32, count: u16, idx: u16, key: bool, pts: i64, chunk: &[u8]) -> Vec<Vec<u8>> {
        let mut slab = PacketSlab::default();
        self.data_into(frame, count, idx, key, pts, chunk, &mut slab);
        slab.into_vecs()
    }

    /// Um pedaço de paridade chegou. Devolve os pacotes de vídeo refeitos, se já dá.
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub fn parity(&mut self, frame: u32, count: u16, idx: u16, rec: u16, key: bool, pts: i64, shard: &[u8]) -> Vec<Vec<u8>> {
        let mut slab = PacketSlab::default();
        self.parity_into(frame, count, idx, rec, key, pts, shard, &mut slab);
        slab.into_vecs()
    }

    fn rebuild_into(&mut self, slot_i: usize, out_slab: &mut PacketSlab) {
        let f = &mut self.frames[slot_i];
        let count = f.count as usize;
        let have = f.have as usize;
        if f.done || have == count {
            f.done |= have == count;
            return;
        }
        if f.parity_idx.is_empty() || have + f.parity_idx.len() < count {
            return;
        }
        f.done = true;
        let size = f.parity_stride;
        if size < 2 || size % 2 != 0 {
            return;
        }
        for i in 0..count {
            if let Some(d) = f.get_data(i) {
                if d.len() + 2 > size {
                    return;
                }
            }
        }
        let rec = f.rec as usize;
        if !ReedSolomonDecoder::supports(count, rec) {
            return;
        }
        let dec = match &mut self.dec {
            Some(d) => {
                if d.reset(count, rec, size).is_err() {
                    return;
                }
                d
            }
            None => match ReedSolomonDecoder::new(count, rec, size) {
                Ok(d) => self.dec.insert(d),
                Err(_) => return,
            },
        };
        if self.shard_scratch.len() < size {
            self.shard_scratch.resize(size, 0);
        }
        let scratch = &mut self.shard_scratch[..size];
        for i in 0..count {
            if let Some(d) = f.get_data(i) {
                fill_shard(scratch, d);
                if dec.add_original_shard(i, &*scratch).is_err() {
                    return;
                }
            }
        }
        for p in 0..f.parity_idx.len() {
            let (pi, ps) = f.get_parity(p);
            if dec.add_recovery_shard(pi, ps).is_err() {
                return;
            }
        }
        let Ok(res) = dec.decode() else { return };
        let (frame_id, pts, key, count_u16) = (f.frame, f.pts, f.key, f.count);
        for (i, s) in res.restored_original_iter() {
            if s.len() < 2 {
                continue;
            }
            let len = u16::from_le_bytes([s[0], s[1]]) as usize;
            let Some(chunk) = s.get(2..2 + len) else { continue };
            if f.store_data(i, chunk, false) {
                out_slab.push_msg(
                    &mut self.pkt_scratch,
                    &Msg::Video {
                        key,
                        more: false,
                        idx: i as u16,
                        count: count_u16,
                        frame: frame_id,
                        pts,
                        data: chunk,
                    },
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream::read;

    fn chunks(n: usize) -> Vec<Vec<u8>> {
        // Tamanhos diferentes, como o último pedaço de um quadro.
        (0..n).map(|i| (0..(1100 - i * 7)).map(|b| (b * 31 + i) as u8).collect()).collect()
    }

    #[test]
    fn percent_follows_loss() {
        assert_eq!(percent(0), 10);
        assert_eq!(percent(25), 15);
        assert_eq!(percent(50), 20);
        assert_eq!(percent(1000), 20);
        assert_eq!(recovery_count(1, 10), 1);
        assert_eq!(recovery_count(100, 10), 10);
        assert_eq!(recovery_count(101, 20), 21);
    }

    #[test]
    fn lost_pieces_come_back() {
        let c = chunks(30);
        let par = packets(&c, 77, 123, true, 20);
        assert_eq!(par.len(), 6);
        // Cabe no MTU: o pedaço de vídeo já sai com EXTRA a menos.
        assert!(par.iter().all(|p| p.len() <= 1100 + super::super::VIDEO_HEAD + EXTRA));
        let mut rx = Rx::default();
        let lost = [0usize, 5, 13, 29, 2, 7];
        let mut back = Vec::new();
        for (i, d) in c.iter().enumerate() {
            if !lost.contains(&i) {
                back.extend(rx.data(77, 30, i as u16, true, 123, d));
            }
        }
        assert!(back.is_empty());
        // Perde também um de paridade: os 5 que sobram não bastam para 6 pedaços.
        for p in &par[1..] {
            let Some(Msg::Fec { frame, pts, key, count, idx, rec, data }) = read(p) else { panic!() };
            back.extend(rx.parity(frame, count, idx, rec, key, pts, data));
        }
        assert!(back.is_empty(), "refez sem paridade suficiente");
        // Com os 6, volta tudo, uma vez só.
        let Some(Msg::Fec { frame, pts, key, count, idx, rec, data }) = read(&par[0]) else { panic!() };
        back.extend(rx.parity(frame, count, idx, rec, key, pts, data));
        back.extend(rx.parity(frame, count, idx, rec, key, pts, data));
        assert_eq!(back.len(), lost.len());
        for b in &back {
            let Some(Msg::Video { key, more, idx, count, frame, pts, data }) = read(b) else { panic!() };
            assert!(key && !more && count == 30 && frame == 77 && pts == 123);
            assert_eq!(data, &c[idx as usize][..]);
        }
    }

    #[test]
    fn zero_alloc_arena_reuses_buffers_across_many_frames() {
        let pool = SlabPool::new(2, 64 * 1024, 64);
        let mut tx = TxArena::default();
        let mut rx = Rx::default();
        let mut out_slab = PacketSlab::with_capacity(16 * 1024, 16);
        let c = chunks(20);
        for f in 1..=25u32 {
            let mut par_slab = pool.take();
            tx.encode_into(&c, f, f as i64 * 166_667, f == 1, 20, &mut par_slab);
            assert_eq!(par_slab.len(), 4);
            out_slab.clear();
            let lost = [1usize, 9, 14, 19];
            for (i, d) in c.iter().enumerate() {
                if !lost.contains(&i) {
                    rx.data_into(f, 20, i as u16, f == 1, f as i64 * 166_667, d, &mut out_slab);
                }
            }
            for p in par_slab.iter() {
                let Some(Msg::Fec { frame, pts, key, count, idx, rec, data }) = read(p) else { panic!() };
                rx.parity_into(frame, count, idx, rec, key, pts, data, &mut out_slab);
            }
            assert_eq!(out_slab.len(), lost.len());
            for b in out_slab.iter() {
                let Some(Msg::Video { idx, frame, data, .. }) = read(b) else { panic!() };
                assert_eq!(frame, f);
                assert_eq!(data, &c[idx as usize][..]);
            }
            pool.recycle(par_slab);
        }
    }

    #[test]
    fn parity_first_then_data_and_loss_measured() {
        let c = chunks(10);
        let par = packets(&c, 5, 0, false, 10);
        assert_eq!(par.len(), 1);
        let mut rx = Rx::default();
        let Some(Msg::Fec { frame, pts, key, count, idx, rec, data }) = read(&par[0]) else { panic!() };
        assert!(rx.parity(frame, count, idx, rec, key, pts, data).is_empty());
        let mut back = Vec::new();
        for (i, d) in c.iter().enumerate().skip(1) {
            back.extend(rx.data(5, 10, i as u16, false, 0, d));
        }
        assert_eq!(back.len(), 1);
        // 1 de 10 perdido, contado quando o quadro sai da janela.
        for f in 6..6 + KEEP as u32 {
            rx.data(f, 10, 0, false, 0, &c[0]);
        }
        let t = Instant::now() + WINDOW;
        assert_eq!(rx.tick(t), Some(100));
        assert_eq!(rx.loss_permille(), 100);
        assert_eq!(rx.tick(t), None);
    }

    #[test]
    fn garbage_is_ignored() {
        let mut rx = Rx::default();
        assert!(rx.parity(1, 3, 5, 2, false, 0, &[1, 2]).is_empty());
        assert!(rx.parity(1, 3, 0, 1, false, 0, &[1, 2, 3]).is_empty());
        assert!(rx.data(1, 0, 0, false, 0, &[1]).is_empty());
        assert!(rx.data(1, 3, 9, false, 0, &[1]).is_empty());
        // Mais paridade que pedaços: nem guarda.
        assert!(rx.parity(3, 2, 2, 3, false, 0, &[1, 2]).is_empty());
        assert!(rx.frames.iter().find(|f| f.active && f.frame == 3).is_some_and(|f| f.parity_idx.is_empty()));
        // Paridade que não confere com os pedaços: nada de pânico, nada refeito.
        rx.data(2, 2, 0, false, 0, &[9; 40]);
        assert!(rx.parity(2, 2, 0, 1, false, 0, &[0; 8]).is_empty());
    }
}

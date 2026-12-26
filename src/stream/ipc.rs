//! Lock-free shared-memory telemetry and control IPC (`Local\PrismaStream-*`) with Win32 wakeup
//! events, replacing per-frame / per-second SSD polling of 9 `.txt`/`.log` files between
//! `pages/share.rs`, `host`, `view`, and `net`.
//!
//! Layout is `#[repr(C, align(64))]` with SeqLock snapshots (torn-read free) for telemetry, room
//! roster, virtual pads, network status, and invite state, plus fixed-slot atomic ring buffers for
//! live room commands and user notices. Falls back cleanly to `Global\` under SYSTEM service or
//! file-based IPC whenever cross-session isolation prevents shared-memory mapping.

use std::cell::UnsafeCell;
use std::ptr::NonNull;
use std::sync::atomic::{fence, AtomicU32, AtomicU64, Ordering};
use std::sync::OnceLock;

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, FILE_MAP_ALL_ACCESS,
    MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE,
};
use windows::Win32::System::Threading::{
    CreateEventW, OpenEventW, SetEvent, EVENT_MODIFY_STATE, SYNCHRONIZATION_SYNCHRONIZE,
};

const MAGIC: u32 = 0x5052_5348; // "PRSH"
const VERSION: u32 = 1;

const ROOM_CAP: usize = 4096;
const PADS_CAP: usize = 2048;
const NET_CAP: usize = 1024;
const INVITE_CAP: usize = 1024;
const RING_SLOTS: usize = 16;
const RING_MSG_CAP: usize = 256;

const SHM_NAME_LOCAL: &str = "Local\\PrismaStream-V1";
const SHM_NAME_GLOBAL: &str = "Global\\PrismaStream-V1";
const CMD_EV_LOCAL: &str = "Local\\PrismaStream-CmdEv-V1";
const CMD_EV_GLOBAL: &str = "Global\\PrismaStream-CmdEv-V1";
const TEL_EV_LOCAL: &str = "Local\\PrismaStream-TelEv-V1";
const TEL_EV_GLOBAL: &str = "Global\\PrismaStream-TelEv-V1";

/// Live 60 Hz host & viewer telemetry snapshot exchanged through shared memory.
#[repr(C)]
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Telemetry {
    /// Host encode rate in 0.1 FPS units (e.g. 600 = 60.0 FPS).
    pub host_fps_x10: u32,
    /// Host applied bitrate in kbps.
    pub host_bitrate_kbps: u32,
    /// Host max/median guest RTT in microseconds.
    pub host_rtt_us: u32,
    /// Host max guest loss in permille (0..=1000).
    pub host_loss_pm: u16,
    /// Connected guest count.
    pub guest_count: u8,
    /// Guests currently isolated in secondary co-op slow tier.
    pub tier_slow_count: u8,
    /// Viewer rendered FPS in 0.1 FPS units.
    pub view_fps_x10: u32,
    /// Viewer median end-to-end latency in microseconds.
    pub view_e2e_us: u32,
    /// Viewer RTT in microseconds.
    pub view_rtt_us: u32,
    /// Viewer receive throughput in 0.1 Mbps units.
    pub view_mbps_x10: u32,
    /// Viewer cumulative lost frames.
    pub view_lost: u32,
    /// Active codec id (0=H264, 1=HEVC, 2=AV1, 3=Wave, 255=none).
    pub view_codec: u8,
    /// 1 while fast session reconnect is in progress.
    pub view_reconnecting: u8,
    pub _pad: [u8; 2],
}

/// Host-written slice of telemetry (isolated SeqLock so host & viewer never contend).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct HostTelemetry {
    host_fps_x10: u32,
    host_bitrate_kbps: u32,
    host_rtt_us: u32,
    host_loss_pm: u16,
    guest_count: u8,
    tier_slow_count: u8,
}

/// Viewer-written slice of telemetry (isolated SeqLock so host & viewer never contend).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ViewTelemetry {
    view_fps_x10: u32,
    view_e2e_us: u32,
    view_rtt_us: u32,
    view_mbps_x10: u32,
    view_lost: u32,
    view_codec: u8,
    view_reconnecting: u8,
    _pad: [u8; 2],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RingPayload {
    len: u32,
    _pad: u32,
    ts_ms: u64,
    data: [u8; RING_MSG_CAP],
}

/// Fixed-size slot in an atomic SPSC/MPSC ring buffer.
#[repr(C, align(64))]
struct RingSlot {
    /// Sequence/commit stamp: 0 = empty, odd = writing, even > 0 = ready with `len` bytes.
    state: AtomicU64,
    payload: UnsafeCell<RingPayload>,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct BlobPayload<const N: usize> {
    len: u32,
    _pad: u32,
    data: [u8; N],
}

/// Lock-free SeqLock blob for variable-length UTF-8 state (room roster, pads, net, invite).
#[repr(C, align(64))]
struct SeqBlob<const N: usize> {
    /// Even = consistent, odd = writer in progress.
    seq: AtomicU64,
    payload: UnsafeCell<BlobPayload<N>>,
}

/// Complete shared-memory block layout mapped across Prisma processes.
#[repr(C, align(64))]
pub struct ShmLayout {
    magic: AtomicU32,
    version: AtomicU32,
    host_pid: AtomicU32,
    view_pid: AtomicU32,
    host_heartbeat_ms: AtomicU64,
    view_heartbeat_ms: AtomicU64,
    /// Epoch ms until which a virtual pad is being plugged in (replaces `plugando.txt`).
    plugging_until_ms: AtomicU64,

    // Independent Host & Viewer Telemetry SeqLocks (zero cross-process writer contention)
    host_tel_seq: AtomicU64,
    host_tel: UnsafeCell<HostTelemetry>,
    view_tel_seq: AtomicU64,
    view_tel: UnsafeCell<ViewTelemetry>,

    // Room roster (`sala.txt` equivalent)
    room: SeqBlob<ROOM_CAP>,
    // Virtual pads (`controles.txt` equivalent)
    pads: SeqBlob<PADS_CAP>,
    // Network status (`rede.txt` equivalent)
    net: SeqBlob<NET_CAP>,
    // Live invite state (`convite.log` equivalent)
    invite: SeqBlob<INVITE_CAP>,

    // Live command ring (`comandos.txt` replacement)
    cmd_write: AtomicU64,
    cmd_read: AtomicU64,
    cmds: [RingSlot; RING_SLOTS],

    // Live notice ring (`avisos.txt` replacement)
    notice_write: AtomicU64,
    notice_read: AtomicU64,
    notices: [RingSlot; RING_SLOTS],
}

fn epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

#[inline]
unsafe fn volatile_copy_to_shm(src: &[u8], dst: *mut u8) {
    for (i, &b) in src.iter().enumerate() {
        std::ptr::write_volatile(dst.add(i), b);
    }
}

#[inline]
unsafe fn volatile_copy_from_shm(src: *const u8, dst: &mut [u8]) {
    for (i, b) in dst.iter_mut().enumerate() {
        *b = std::ptr::read_volatile(src.add(i));
    }
}

/// Acquires a SeqLock writer slot (transitions an even sequence to odd) via CAS so even accidental
/// concurrent writers never interleave odd/even transitions.
#[inline]
fn seqlock_begin(seq: &AtomicU64) -> u64 {
    let start = std::time::Instant::now();
    let mut spins = 0u32;
    loop {
        let cur = seq.load(Ordering::Acquire);
        if cur & 1 == 0 {
            let odd = cur.wrapping_add(1);
            if seq.compare_exchange_weak(cur, odd, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
                return odd;
            }
        } else if start.elapsed() >= std::time::Duration::from_millis(5) {
            // Recovery if a writer process crashed mid-write while holding an odd sequence:
            // advance to the next distinct odd generation via CAS so concurrent recoverers never collide.
            let next_odd = cur.wrapping_add(2);
            if seq.compare_exchange(cur, next_odd, Ordering::AcqRel, Ordering::Acquire).is_ok() {
                fence(Ordering::SeqCst);
                return next_odd;
            }
        }
        spins = spins.wrapping_add(1);
        if spins & 63 == 0 {
            std::thread::yield_now();
        } else {
            std::hint::spin_loop();
        }
    }
}

impl<const N: usize> SeqBlob<N> {
    fn write_bytes(&self, bytes: &[u8]) {
        let clamped = bytes.len().min(N);
        let odd = seqlock_begin(&self.seq);
        unsafe {
            let p = self.payload.get();
            std::ptr::write_volatile(&mut (*p).len, clamped as u32);
            if clamped > 0 {
                volatile_copy_to_shm(&bytes[..clamped], (*p).data.as_mut_ptr());
            }
        }
        fence(Ordering::Release);
        self.seq.store(odd.wrapping_add(1), Ordering::Release);
    }

    fn read_string(&self) -> Option<(u64, String)> {
        let mut scratch = [0u8; 4096];
        debug_assert!(N <= scratch.len());
        for _ in 0..8 {
            let s1 = self.seq.load(Ordering::Acquire);
            if s1 == 0 {
                return None;
            }
            if s1 & 1 != 0 {
                std::hint::spin_loop();
                continue;
            }
            fence(Ordering::Acquire);
            let len = unsafe { std::ptr::read_volatile(&(*self.payload.get()).len) as usize }.min(N);
            if len > 0 {
                unsafe {
                    volatile_copy_from_shm((*self.payload.get()).data.as_ptr(), &mut scratch[..len]);
                }
            }
            fence(Ordering::Acquire);
            let s2 = self.seq.load(Ordering::Acquire);
            if s1 == s2 {
                return Some((s1, String::from_utf8_lossy(&scratch[..len]).into_owned()));
            }
        }
        None
    }
}

fn ring_push(write_idx: &AtomicU64, slots: &[RingSlot; RING_SLOTS], msg: &[u8], ts_ms: u64) -> bool {
    let clamped = msg.len().min(RING_MSG_CAP);
    let ticket = write_idx.fetch_add(1, Ordering::AcqRel);
    let slot = &slots[(ticket as usize) % RING_SLOTS];
    // Odd generation derived from monotonic u64 ticket (never collides with 0).
    let gen = ticket.wrapping_mul(2).wrapping_add(1);
    slot.state.store(gen, Ordering::Release);
    fence(Ordering::SeqCst);
    unsafe {
        let p = slot.payload.get();
        std::ptr::write_volatile(&mut (*p).len, clamped as u32);
        std::ptr::write_volatile(&mut (*p).ts_ms, ts_ms);
        if clamped > 0 {
            volatile_copy_to_shm(&msg[..clamped], (*p).data.as_mut_ptr());
        }
    }
    fence(Ordering::Release);
    slot.state.store(gen.wrapping_add(1), Ordering::Release);
    true
}

fn ring_pop_all(
    write_idx: &AtomicU64,
    read_idx: &AtomicU64,
    slots: &[RingSlot; RING_SLOTS],
) -> Vec<(u64, String)> {
    let mut out = Vec::new();
    let w = write_idx.load(Ordering::Acquire);
    let mut r = read_idx.load(Ordering::Acquire);
    // If producer lapped the ring, jump to the oldest surviving slot.
    if w.wrapping_sub(r) as usize > RING_SLOTS {
        r = w.wrapping_sub(RING_SLOTS as u64);
    }
    let mut buf = [0u8; RING_MSG_CAP];
    while r != w {
        let slot = &slots[(r as usize) % RING_SLOTS];
        let want_gen = r.wrapping_mul(2).wrapping_add(2);
        let st1 = slot.state.load(Ordering::Acquire);
        if st1 != want_gen {
            // Writer still committing (odd) or has claimed `write_idx` but not yet stored `slot.state`
            // (`st1 < want_gen`, including initial 0 or prior-lap even): stop without advancing `read_idx`
            // so the next poll reads the message cleanly instead of dropping it.
            if (st1 & 1 != 0) || (st1.wrapping_sub(want_gen) as i64) < 0 {
                break;
            }
            // Producer lapped this slot (`st1 > want_gen`): skip to the next slot.
            r = r.wrapping_add(1);
            continue;
        }
        fence(Ordering::Acquire);
        let (len, ts) = unsafe {
            let p = slot.payload.get();
            (
                (std::ptr::read_volatile(&(*p).len) as usize).min(RING_MSG_CAP),
                std::ptr::read_volatile(&(*p).ts_ms),
            )
        };
        if len > 0 {
            unsafe {
                volatile_copy_from_shm((*slot.payload.get()).data.as_ptr(), &mut buf[..len]);
            }
        }
        fence(Ordering::Acquire);
        let st2 = slot.state.load(Ordering::Acquire);
        if st1 == st2 {
            out.push((ts, String::from_utf8_lossy(&buf[..len]).into_owned()));
        }
        r = r.wrapping_add(1);
    }
    read_idx.store(r, Ordering::Release);
    out
}

/// Owned handle to a mapped shared-memory IPC channel and its Win32 wakeup events.
pub struct ShmChannel {
    mapping: HANDLE,
    view: NonNull<ShmLayout>,
    cmd_ev: Option<HANDLE>,
    tel_ev: Option<HANDLE>,
}

// SAFETY: ShmLayout uses atomic SeqLocks and atomic ring indices for lock-free cross-thread and
// cross-process access; Win32 HANDLEs are process-wide kernel object handles.
unsafe impl Send for ShmChannel {}
unsafe impl Sync for ShmChannel {}

impl ShmChannel {
    /// Opens or creates a named shared-memory mapping and associated Win32 wakeup events,
    /// restricting newly created kernel objects to the current user SID (`D:P(A;;GA;;;{sid})`).
    pub fn open_named(shm_name: &str, cmd_ev_name: &str, tel_ev_name: &str) -> Option<Self> {
        unsafe {
            let sec = crate::sys::UserOnlySecurity::current_user();
            let sa = sec.as_ref().map(|s| s.attributes());
            let sa_ptr = sa.as_ref().map(|a| a as *const _);
            let size = std::mem::size_of::<ShmLayout>();
            let wname = HSTRING::from(shm_name);
            let mapping = match CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                sa_ptr,
                PAGE_READWRITE,
                (size >> 32) as u32,
                size as u32,
                PCWSTR(wname.as_ptr()),
            ) {
                Ok(h) if !h.is_invalid() => h,
                _ => OpenFileMappingW(FILE_MAP_ALL_ACCESS.0, false, PCWSTR(wname.as_ptr())).ok()?,
            };
            let mapped = MapViewOfFile(mapping, FILE_MAP_ALL_ACCESS, 0, 0, size);
            if mapped.Value.is_null() {
                let _ = CloseHandle(mapping);
                return None;
            }
            let view = NonNull::new(mapped.Value as *mut ShmLayout)?;
            let layout = view.as_ref();
            if layout.magic.load(Ordering::Acquire) != MAGIC
                || layout.version.load(Ordering::Acquire) != VERSION
            {
                // First creator initializes header atomically (OS zero-fills fresh pagefile mappings).
                layout.version.store(VERSION, Ordering::Release);
                layout.magic.store(MAGIC, Ordering::Release);
            }
            let open_ev = |name: &str| -> Option<HANDLE> {
                let wn = HSTRING::from(name);
                CreateEventW(sa_ptr, false, false, PCWSTR(wn.as_ptr()))
                    .ok()
                    .filter(|h| !h.is_invalid())
                    .or_else(|| {
                        OpenEventW(EVENT_MODIFY_STATE | SYNCHRONIZATION_SYNCHRONIZE, false, PCWSTR(wn.as_ptr()))
                            .ok()
                            .filter(|h| !h.is_invalid())
                    })
            };
            let cmd_ev = open_ev(cmd_ev_name);
            let tel_ev = open_ev(tel_ev_name);
            Some(Self { mapping, view, cmd_ev, tel_ev })
        }
    }

    fn layout(&self) -> &ShmLayout {
        unsafe { self.view.as_ref() }
    }

    /// Raw Win32 event handle pulsed whenever a live control command is pushed.
    pub fn cmd_event(&self) -> Option<HANDLE> {
        self.cmd_ev
    }

    pub fn mark_host_alive(&self) {
        let l = self.layout();
        l.host_pid.store(std::process::id(), Ordering::Release);
        l.host_heartbeat_ms.store(epoch_ms(), Ordering::Release);
    }

    pub fn clear_host(&self) {
        let l = self.layout();
        l.room.write_bytes(b"");
        l.pads.write_bytes(b"");
        l.plugging_until_ms.store(0, Ordering::Release);
        l.host_pid.store(0, Ordering::Release);
        l.host_heartbeat_ms.store(0, Ordering::Release);
    }

    pub fn host_is_fresh(&self, max_age_ms: u64) -> bool {
        let l = self.layout();
        let pid = l.host_pid.load(Ordering::Acquire);
        if pid == 0 {
            return false;
        }
        let hb = l.host_heartbeat_ms.load(Ordering::Acquire);
        epoch_ms().saturating_sub(hb) <= max_age_ms
    }

    pub fn write_room(&self, tsv: &str) {
        self.mark_host_alive();
        self.layout().room.write_bytes(tsv.as_bytes());
        if let Some(ev) = self.tel_ev {
            unsafe {
                let _ = SetEvent(ev);
            }
        }
    }

    pub fn read_room(&self) -> Option<String> {
        if !self.host_is_fresh(5_000) {
            return None;
        }
        self.layout().room.read_string().map(|(_, s)| s)
    }

    pub fn write_pads(&self, tsv: &str) {
        self.mark_host_alive();
        self.layout().pads.write_bytes(tsv.as_bytes());
    }

    pub fn read_pads(&self) -> Option<String> {
        if !self.host_is_fresh(5_000) {
            return None;
        }
        self.layout().pads.read_string().map(|(_, s)| s)
    }

    pub fn set_plugging(&self, active: bool) {
        let until = if active { epoch_ms().saturating_add(3_000) } else { 0 };
        self.layout().plugging_until_ms.store(until, Ordering::Release);
    }

    pub fn is_plugging(&self) -> bool {
        let until = self.layout().plugging_until_ms.load(Ordering::Acquire);
        until > epoch_ms()
    }

    #[cfg_attr(not(feature = "stream"), allow(dead_code))]
    pub fn write_net(&self, text: &str) {
        self.layout().net.write_bytes(text.as_bytes());
    }

    #[cfg_attr(not(feature = "stream"), allow(dead_code))]
    pub fn read_net(&self) -> Option<String> {
        self.layout().net.read_string().map(|(_, s)| s)
    }

    #[cfg_attr(not(feature = "stream"), allow(dead_code))]
    pub fn write_invite(&self, code: &str, long: Option<&str>, published: Option<bool>, until: u64) {
        let pub_s = match published {
            None => "?",
            Some(true) => "1",
            Some(false) => "0",
        };
        let line = format!("{code}\t{until}\t{pub_s}\t{}", long.unwrap_or(""));
        self.layout().invite.write_bytes(line.as_bytes());
    }

    #[cfg_attr(not(feature = "stream"), allow(dead_code))]
    pub fn read_invite(&self) -> Option<(String, Option<String>, Option<bool>, u64)> {
        let (_, text) = self.layout().invite.read_string()?;
        let mut f = text.splitn(4, '\t');
        let code = f.next()?.trim().to_string();
        if code.is_empty() {
            return None;
        }
        let until = f.next()?.trim().parse::<u64>().ok()?;
        let published = match f.next()?.trim() {
            "1" => Some(true),
            "0" => Some(false),
            _ => None,
        };
        let long = f.next().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
        Some((code, long, published, until))
    }

    pub fn write_host_telemetry(&self, fps_x10: u32, bitrate_kbps: u32, rtt_us: u32, loss_pm: u16, guests: u8, slow_tier: u8) {
        self.mark_host_alive();
        let l = self.layout();
        let val = HostTelemetry {
            host_fps_x10: fps_x10,
            host_bitrate_kbps: bitrate_kbps,
            host_rtt_us: rtt_us,
            host_loss_pm: loss_pm,
            guest_count: guests,
            tier_slow_count: slow_tier,
        };
        let odd = seqlock_begin(&l.host_tel_seq);
        unsafe {
            std::ptr::write_volatile(l.host_tel.get(), val);
        }
        fence(Ordering::Release);
        l.host_tel_seq.store(odd.wrapping_add(1), Ordering::Release);
        if let Some(ev) = self.tel_ev {
            unsafe {
                let _ = SetEvent(ev);
            }
        }
    }

    pub fn write_view_telemetry(&self, fps_x10: u32, e2e_us: u32, rtt_us: u32, mbps_x10: u32, lost: u32, codec: u8, reconnecting: bool) {
        let l = self.layout();
        l.view_pid.store(std::process::id(), Ordering::Release);
        l.view_heartbeat_ms.store(epoch_ms(), Ordering::Release);
        let val = ViewTelemetry {
            view_fps_x10: fps_x10,
            view_e2e_us: e2e_us,
            view_rtt_us: rtt_us,
            view_mbps_x10: mbps_x10,
            view_lost: lost,
            view_codec: codec,
            view_reconnecting: u8::from(reconnecting),
            _pad: [0; 2],
        };
        let odd = seqlock_begin(&l.view_tel_seq);
        unsafe {
            std::ptr::write_volatile(l.view_tel.get(), val);
        }
        fence(Ordering::Release);
        l.view_tel_seq.store(odd.wrapping_add(1), Ordering::Release);
        if let Some(ev) = self.tel_ev {
            unsafe {
                let _ = SetEvent(ev);
            }
        }
    }

    #[allow(dead_code)]
    fn read_seqlock<T: Copy>(seq: &AtomicU64, cell: &UnsafeCell<T>) -> Option<T> {
        for _ in 0..8 {
            let s1 = seq.load(Ordering::Acquire);
            if s1 == 0 {
                return None;
            }
            if s1 & 1 != 0 {
                std::hint::spin_loop();
                continue;
            }
            fence(Ordering::Acquire);
            let v = unsafe { std::ptr::read_volatile(cell.get()) };
            fence(Ordering::Acquire);
            let s2 = seq.load(Ordering::Acquire);
            if s1 == s2 {
                return Some(v);
            }
        }
        None
    }

    #[allow(dead_code)]
    pub fn read_telemetry(&self) -> Option<Telemetry> {
        let l = self.layout();
        let h = Self::read_seqlock(&l.host_tel_seq, &l.host_tel);
        let v = Self::read_seqlock(&l.view_tel_seq, &l.view_tel);
        if h.is_none() && v.is_none() {
            return None;
        }
        let h = h.unwrap_or_default();
        let v = v.unwrap_or_default();
        Some(Telemetry {
            host_fps_x10: h.host_fps_x10,
            host_bitrate_kbps: h.host_bitrate_kbps,
            host_rtt_us: h.host_rtt_us,
            host_loss_pm: h.host_loss_pm,
            guest_count: h.guest_count,
            tier_slow_count: h.tier_slow_count,
            view_fps_x10: v.view_fps_x10,
            view_e2e_us: v.view_e2e_us,
            view_rtt_us: v.view_rtt_us,
            view_mbps_x10: v.view_mbps_x10,
            view_lost: v.view_lost,
            view_codec: v.view_codec,
            view_reconnecting: v.view_reconnecting,
            _pad: [0; 2],
        })
    }

    /// Pushes a live command (`desconectar <key>` or `acesso <key> <perms>`) and wakes the host.
    pub fn push_command(&self, cmd: &str) -> bool {
        let l = self.layout();
        let ok = ring_push(&l.cmd_write, &l.cmds, cmd.as_bytes(), epoch_ms());
        if ok {
            if let Some(ev) = self.cmd_ev {
                unsafe {
                    let _ = SetEvent(ev);
                }
            }
        }
        ok
    }

    /// Drains all unread live control commands.
    pub fn pop_commands(&self) -> Vec<String> {
        let l = self.layout();
        ring_pop_all(&l.cmd_write, &l.cmd_read, &l.cmds)
            .into_iter()
            .map(|(_, s)| s)
            .collect()
    }

    /// Pushes a notice (`key\targ`) into the shared-memory notice ring.
    pub fn push_notice(&self, key: &str, arg: &str) -> bool {
        let l = self.layout();
        let msg = format!("{key}\t{arg}");
        ring_push(&l.notice_write, &l.notices, msg.as_bytes(), epoch_ms())
    }

    /// Pops notices newer than `since_ms`, updating `since_ms` without dropping same-millisecond bursts.
    pub fn pop_notices(&self, since_ms: &mut u128) -> Vec<(u128, String, String)> {
        let l = self.layout();
        let prev = *since_ms;
        let mut max_ts = prev;
        let mut out = Vec::new();
        for (ts, line) in ring_pop_all(&l.notice_write, &l.notice_read, &l.notices) {
            let ts = ts as u128;
            if ts > prev {
                let mut f = line.splitn(2, '\t');
                let key = f.next().unwrap_or("").to_string();
                let arg = f.next().unwrap_or("").to_string();
                if !key.is_empty() {
                    max_ts = max_ts.max(ts);
                    out.push((ts, key, arg));
                }
            }
        }
        *since_ms = max_ts;
        out
    }
}

impl Drop for ShmChannel {
    fn drop(&mut self) {
        unsafe {
            let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.view.as_ptr() as *mut _,
            });
            let _ = CloseHandle(self.mapping);
            if let Some(ev) = self.cmd_ev {
                let _ = CloseHandle(ev);
            }
            if let Some(ev) = self.tel_ev {
                let _ = CloseHandle(ev);
            }
        }
    }
}

/// Process-wide singleton shared-memory channel (`Local\PrismaStream-V1`, or
/// `Global\PrismaStream-V1` when running as SYSTEM service with fallback to `Local\`).
pub fn global() -> Option<&'static ShmChannel> {
    static CHAN: OnceLock<Option<ShmChannel>> = OnceLock::new();
    CHAN.get_or_init(|| {
        let is_service = super::SERVICE.load(Ordering::Relaxed);
        if is_service {
            ShmChannel::open_named(SHM_NAME_GLOBAL, CMD_EV_GLOBAL, TEL_EV_GLOBAL)
                .or_else(|| ShmChannel::open_named(SHM_NAME_LOCAL, CMD_EV_LOCAL, TEL_EV_LOCAL))
        } else {
            ShmChannel::open_named(SHM_NAME_LOCAL, CMD_EV_LOCAL, TEL_EV_LOCAL)
        }
    })
    .as_ref()
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Threading::WaitForSingleObject;

    fn test_channel(tag: &str) -> ShmChannel {
        let pid = std::process::id();
        ShmChannel::open_named(
            &format!("Local\\PrismaStream-Test-{tag}-{pid}"),
            &format!("Local\\PrismaStream-Cmd-{tag}-{pid}"),
            &format!("Local\\PrismaStream-Tel-{tag}-{pid}"),
        )
        .expect("named shm mapping")
    }

    #[test]
    fn shm_telemetry_room_pads_invite_round_trip() {
        let a = test_channel("rt");
        let b = test_channel("rt");

        a.write_host_telemetry(600, 45_000, 3_200, 12, 3, 1);
        b.write_view_telemetry(599, 14_500, 3_100, 448, 2, 1, false);
        let t = b.read_telemetry().expect("telemetry");
        assert_eq!(t.host_fps_x10, 600);
        assert_eq!(t.host_bitrate_kbps, 45_000);
        assert_eq!(t.guest_count, 3);
        assert_eq!(t.tier_slow_count, 1);
        assert_eq!(t.view_fps_x10, 599);
        assert_eq!(t.view_e2e_us, 14_500);
        assert_eq!(t.view_reconnecting, 0);

        a.write_room("abc\t3\tdireto\tNotebook\n");
        assert_eq!(b.read_room().as_deref(), Some("abc\t3\tdireto\tNotebook\n"));

        a.write_pads("Notebook\t1\t1\t0\t0\t1\n");
        assert_eq!(b.read_pads().as_deref(), Some("Notebook\t1\t1\t0\t0\t1\n"));

        a.write_net("porta=47600\nupnp=1\n");
        assert_eq!(b.read_net().as_deref(), Some("porta=47600\nupnp=1\n"));

        a.write_invite("K7M2-QX9P", Some("PRISMA-LONG"), Some(true), 123456);
        assert_eq!(
            b.read_invite(),
            Some(("K7M2-QX9P".into(), Some("PRISMA-LONG".into()), Some(true), 123456))
        );

        a.set_plugging(true);
        assert!(b.is_plugging());
        a.set_plugging(false);
        assert!(!b.is_plugging());
    }

    #[test]
    fn shm_command_ring_and_wakeup_event() {
        let host = test_channel("cmd");
        let ui = test_channel("cmd");
        let ev = host.cmd_event().expect("cmd event");

        assert!(ui.push_command("acesso peer1 15"));
        assert!(ui.push_command("desconectar peer2"));
        // Event must be signaled immediately when command is pushed.
        let wait = unsafe { WaitForSingleObject(ev, 50) };
        assert_eq!(wait.0, 0);

        let cmds = host.pop_commands();
        assert_eq!(cmds, vec!["acesso peer1 15", "desconectar peer2"]);
        assert!(host.pop_commands().is_empty());

        // Overflow wrap-around (> RING_SLOTS) keeps the most recent RING_SLOTS commands without panic.
        for i in 0..24 {
            assert!(ui.push_command(&format!("cmd-{i}")));
        }
        let latest = host.pop_commands();
        assert_eq!(latest.len(), RING_SLOTS);
        assert_eq!(latest.first().map(String::as_str), Some("cmd-8"));
        assert_eq!(latest.last().map(String::as_str), Some("cmd-23"));
    }

    #[test]
    fn shm_notice_ring_filters_by_timestamp() {
        let w = test_channel("not");
        let r = test_channel("not");
        assert!(w.push_notice("Acesso de «{}» mudou na hora", "PC"));
        let mut since = 0u128;
        let got = r.pop_notices(&mut since);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].1, "Acesso de «{}» mudou na hora");
        assert_eq!(got[0].2, "PC");
        assert!(since > 0);
        assert!(r.pop_notices(&mut since).is_empty());
    }

    #[test]
    fn shm_concurrent_host_and_viewer_telemetry_never_clobbers() {
        let host = std::sync::Arc::new(test_channel("conc"));
        let view = std::sync::Arc::new(test_channel("conc"));
        let reader = std::sync::Arc::new(test_channel("conc"));
        let h_done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));

        let h1 = host.clone();
        let t_host = std::thread::spawn(move || {
            for i in 1..=2000u32 {
                h1.write_host_telemetry(i, i * 10, i * 2, (i % 100) as u16, 2, 1);
            }
        });
        let v1 = view.clone();
        let t_view = std::thread::spawn(move || {
            for i in 1..=2000u32 {
                v1.write_view_telemetry(i, i * 3, i * 4, i * 5, i, 1, false);
            }
        });
        let r1 = reader.clone();
        let d1 = h_done.clone();
        let t_read = std::thread::spawn(move || {
            while !d1.load(Ordering::Relaxed) {
                if let Some(t) = r1.read_telemetry() {
                    if t.host_fps_x10 > 0 {
                        assert_eq!(t.host_bitrate_kbps, t.host_fps_x10 * 10);
                        assert_eq!(t.host_rtt_us, t.host_fps_x10 * 2);
                    }
                    if t.view_fps_x10 > 0 {
                        assert_eq!(t.view_e2e_us, t.view_fps_x10 * 3);
                        assert_eq!(t.view_rtt_us, t.view_fps_x10 * 4);
                    }
                }
            }
        });
        t_host.join().unwrap();
        t_view.join().unwrap();
        h_done.store(true, Ordering::Relaxed);
        t_read.join().unwrap();
        let final_t = reader.read_telemetry().expect("final telemetry");
        assert_eq!(final_t.host_fps_x10, 2000);
        assert_eq!(final_t.view_fps_x10, 2000);
    }

    #[test]
    fn shm_ring_does_not_skip_uncommitted_slot_and_keeps_same_ms_notices() {
        let ch = test_channel("race");
        let l = ch.layout();
        // Simulate producer having claimed ticket 0 (`write_idx == 1`) before writing `slot.state`.
        l.cmd_write.store(1, Ordering::Release);
        assert!(ch.pop_commands().is_empty());
        // `cmd_read` must NOT have advanced past uncommitted slot 0!
        assert_eq!(l.cmd_read.load(Ordering::Acquire), 0);
        // Now producer finishes committing slot 0.
        let slot = &l.cmds[0];
        unsafe {
            let p = slot.payload.get();
            std::ptr::write_volatile(&mut (*p).len, 4);
            std::ptr::write_volatile(&mut (*p).ts_ms, 100);
            volatile_copy_to_shm(b"ping", (*p).data.as_mut_ptr());
        }
        slot.state.store(2, Ordering::Release);
        assert_eq!(ch.pop_commands(), vec!["ping"]);

        // Two notices pushed within the exact same millisecond must both be returned.
        let ts = 55_555u64;
        assert!(ring_push(&l.notice_write, &l.notices, b"k1\ta1", ts));
        assert!(ring_push(&l.notice_write, &l.notices, b"k2\ta2", ts));
        let mut since = 100u128;
        let got = ch.pop_notices(&mut since);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].1, "k1");
        assert_eq!(got[1].1, "k2");
        assert_eq!(since, ts as u128);
    }

    #[test]
    fn shm_and_events_carry_current_user_protected_dacl() {
        use windows::core::PWSTR;
        use windows::Win32::Foundation::{LocalFree, ERROR_SUCCESS, HLOCAL};
        use windows::Win32::Security::Authorization::{
            ConvertSecurityDescriptorToStringSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1,
            SE_KERNEL_OBJECT,
        };
        use windows::Win32::Security::{DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};

        let ch = test_channel("dacl");
        let sid = crate::sys::current_user_sid().expect("current user SID");

        let check_handle = |h: HANDLE, label: &str| {
            let mut sd = PSECURITY_DESCRIPTOR::default();
            let err = unsafe {
                GetSecurityInfo(
                    h,
                    SE_KERNEL_OBJECT,
                    DACL_SECURITY_INFORMATION,
                    None,
                    None,
                    None,
                    None,
                    Some(&mut sd),
                )
            };
            assert_eq!(err, ERROR_SUCCESS, "{label}");
            let mut sddl = PWSTR::null();
            unsafe {
                ConvertSecurityDescriptorToStringSecurityDescriptorW(
                    sd,
                    SDDL_REVISION_1,
                    DACL_SECURITY_INFORMATION,
                    &mut sddl,
                    None,
                )
                .unwrap();
            }
            let text = unsafe { sddl.to_string().unwrap() };
            unsafe {
                LocalFree(Some(HLOCAL(sddl.0.cast())));
                LocalFree(Some(HLOCAL(sd.0)));
            }
            assert!(text.starts_with("D:P"), "{label}: {text}");
            assert!(text.contains(&sid), "{label}: {text}");
            assert!(!text.contains(";;;WD)") && !text.contains(";;;BU)"), "{label}: {text}");
        };

        check_handle(ch.mapping, "shm mapping");
        check_handle(ch.cmd_ev.expect("cmd_ev"), "cmd_ev");
        check_handle(ch.tel_ev.expect("tel_ev"), "tel_ev");
    }
}

//! Rede e disco por programa com o rastreamento de eventos do Windows (trilha lock-free).
//! Precisa de administrador e só roda com a janela aberta; sem isso, ninguém paga o custo.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering::*};

use windows::core::*;
use windows::Win32::System::Diagnostics::Etw::*;

const TCPIP: GUID = GUID::from_u128(0x9a280ac0_c8e0_11d1_84e2_00c04fb998a2);
const UDPIP: GUID = GUID::from_u128(0xbf3a50c5_a9c9_4988_a005_2df0b7c80f80);
const DISKIO: GUID = GUID::from_u128(0x3d6fa8d4_fe05_11d0_9dda_00c04fd7ba7c);
const SESSION_GUID: GUID = GUID::from_u128(0x7c1e4d52_9b3a_4f61_8e2d_5a6f0c3b9d10);

const NAME: PCWSTR = w!("PrismaTrace");

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Io {
    pub net: u64,
    pub disk: u64,
}

// =========================================================================
// Tabela lock-free de PID -> (net, disk) + via rápida atômica para TARGET_PID
// =========================================================================

const PID_SLOTS: usize = 2048;
const PID_MASK: usize = PID_SLOTS - 1;
const PID_MAX_PROBE: usize = 64;

struct PidSlot {
    pid: AtomicU32,
    net: AtomicU64,
    disk: AtomicU64,
}

impl PidSlot {
    const fn new() -> Self {
        Self {
            pid: AtomicU32::new(0),
            net: AtomicU64::new(0),
            disk: AtomicU64::new(0),
        }
    }
}

#[allow(clippy::declare_interior_mutable_const)]
const EMPTY_PID_SLOT: PidSlot = PidSlot::new();

static TARGET_PID: AtomicU32 = AtomicU32::new(0);
static TARGET_NET: AtomicU64 = AtomicU64::new(0);
static TARGET_DISK: AtomicU64 = AtomicU64::new(0);
static PID_BANKS: [[PidSlot; PID_SLOTS]; 2] = [[EMPTY_PID_SLOT; PID_SLOTS], [EMPTY_PID_SLOT; PID_SLOTS]];
static ACTIVE_PID_BANK: AtomicUsize = AtomicUsize::new(0);
static PID_IN_FLIGHT: [AtomicU32; 2] = [AtomicU32::new(0), AtomicU32::new(0)];

struct BankGuard(usize);

impl BankGuard {
    #[inline]
    fn enter() -> Self {
        loop {
            let idx = ACTIVE_PID_BANK.load(SeqCst) & 1;
            PID_IN_FLIGHT[idx].fetch_add(1, SeqCst);
            if (ACTIVE_PID_BANK.load(SeqCst) & 1) == idx {
                return Self(idx);
            }
            PID_IN_FLIGHT[idx].fetch_sub(1, SeqCst);
        }
    }
}

impl Drop for BankGuard {
    #[inline]
    fn drop(&mut self) {
        PID_IN_FLIGHT[self.0].fetch_sub(1, SeqCst);
    }
}

// =========================================================================
// Tabela lock-free double-buffered de TID -> PID (sem Mutex em on_event)
// Cada entrada empacota `(tid << 32) | pid` (0 = slot vazio).
// =========================================================================

const TID_SLOTS: usize = 16384;
const TID_MASK: usize = TID_SLOTS - 1;
const TID_MAX_PROBE: usize = 48;

#[allow(clippy::declare_interior_mutable_const)]
const ZERO_U64: AtomicU64 = AtomicU64::new(0);

static TID_BANKS: [[AtomicU64; TID_SLOTS]; 2] = [[ZERO_U64; TID_SLOTS], [ZERO_U64; TID_SLOTS]];
static ACTIVE_TID_BANK: AtomicUsize = AtomicUsize::new(0);

#[inline]
fn hash_u32(v: u32, shift: u32, mask: usize) -> usize {
    ((v.wrapping_mul(2_654_435_761)) >> shift) as usize & mask
}

/// Registra o PID do jogo monitorado para acumulação em via rápida atômica sem sondagem de tabela.
pub fn set_target_pid(pid: u32) {
    let prev = TARGET_PID.swap(pid, AcqRel);
    if prev != pid {
        TARGET_NET.store(0, Relaxed);
        TARGET_DISK.store(0, Relaxed);
    }
}

#[inline]
fn record_io(pid: u32, net: u64, disk: u64) {
    if pid == 0 {
        return;
    }
    if pid == TARGET_PID.load(Relaxed) {
        if net != 0 {
            TARGET_NET.fetch_add(net, Relaxed);
        }
        if disk != 0 {
            TARGET_DISK.fetch_add(disk, Relaxed);
        }
        return;
    }
    let guard = BankGuard::enter();
    let table = &PID_BANKS[guard.0];
    let start = hash_u32(pid, 21, PID_MASK);
    for step in 0..PID_MAX_PROBE {
        let slot = &table[(start + step) & PID_MASK];
        let cur = slot.pid.load(Acquire);
        if cur == pid {
            if net != 0 {
                slot.net.fetch_add(net, Relaxed);
            }
            if disk != 0 {
                slot.disk.fetch_add(disk, Relaxed);
            }
            return;
        }
        if cur == 0 {
            match slot.pid.compare_exchange(0, pid, AcqRel, Acquire) {
                Ok(_) => {
                    if net != 0 {
                        slot.net.fetch_add(net, Relaxed);
                    }
                    if disk != 0 {
                        slot.disk.fetch_add(disk, Relaxed);
                    }
                    return;
                }
                Err(existing) if existing == pid => {
                    if net != 0 {
                        slot.net.fetch_add(net, Relaxed);
                    }
                    if disk != 0 {
                        slot.disk.fetch_add(disk, Relaxed);
                    }
                    return;
                }
                Err(_) => continue,
            }
        }
    }
}

#[inline]
fn lookup_tid(tid: u32) -> u32 {
    if tid == 0 {
        return 0;
    }
    let bank = &TID_BANKS[ACTIVE_TID_BANK.load(Acquire) & 1];
    let start = hash_u32(tid, 18, TID_MASK);
    for step in 0..TID_MAX_PROBE {
        let entry = bank[(start + step) & TID_MASK].load(Relaxed);
        if entry == 0 {
            return 0;
        }
        if (entry >> 32) as u32 == tid {
            return entry as u32;
        }
    }
    0
}

fn clear_all_tables() {
    TARGET_NET.store(0, Relaxed);
    TARGET_DISK.store(0, Relaxed);
    for bank in &PID_BANKS {
        for slot in bank {
            slot.net.store(0, Relaxed);
            slot.disk.store(0, Relaxed);
            slot.pid.store(0, Release);
        }
    }
    ACTIVE_PID_BANK.store(0, SeqCst);
    for bank in &TID_BANKS {
        for cell in bank {
            cell.store(0, Relaxed);
        }
    }
    ACTIVE_TID_BANK.store(0, Release);
}

/// Tabela de thread para processo: eventos de disco só trazem a thread.
/// Escreve no banco inativo e alterna atomicamente — zero locks em `on_event`.
pub fn set_threads(map: HashMap<u32, u32>) {
    let cur = ACTIVE_TID_BANK.load(Relaxed) & 1;
    let next = cur ^ 1;
    let bank = &TID_BANKS[next];
    for cell in bank {
        cell.store(0, Relaxed);
    }
    for (tid, pid) in map {
        if tid == 0 || pid == 0 {
            continue;
        }
        let packed = ((tid as u64) << 32) | (pid as u64);
        let start = hash_u32(tid, 18, TID_MASK);
        for step in 0..TID_MAX_PROBE {
            let cell = &bank[(start + step) & TID_MASK];
            if cell.load(Relaxed) == 0 {
                cell.store(packed, Relaxed);
                break;
            }
        }
    }
    ACTIVE_TID_BANK.store(next, Release);
}

/// Devolve o acumulado desde a última chamada (troca de banco atômica sem bloquear `on_event`,
/// sem corrida de evicção nem quebra de cadeia de linear probing).
pub fn take() -> HashMap<u32, Io> {
    let mut out = HashMap::new();
    let tpid = TARGET_PID.load(Acquire);
    let tnet = TARGET_NET.swap(0, AcqRel);
    let tdisk = TARGET_DISK.swap(0, AcqRel);
    if tpid != 0 && (tnet != 0 || tdisk != 0) {
        out.insert(tpid, Io { net: tnet, disk: tdisk });
    }
    // Alterna para o outro banco; aguarda eventuais escritores já dentro do banco antigo saírem.
    let old = ACTIVE_PID_BANK.fetch_xor(1, SeqCst) & 1;
    while PID_IN_FLIGHT[old].load(SeqCst) != 0 {
        std::hint::spin_loop();
    }
    for slot in &PID_BANKS[old] {
        let pid = slot.pid.load(Relaxed);
        if pid == 0 {
            continue;
        }
        let net = slot.net.swap(0, Relaxed);
        let disk = slot.disk.swap(0, Relaxed);
        slot.pid.store(0, Relaxed);
        if net != 0 || disk != 0 {
            let e = out.entry(pid).or_insert_with(Io::default);
            e.net += net;
            e.disk += disk;
        }
    }
    out
}

unsafe extern "system" fn on_event(r: *mut EVENT_RECORD) {
    if r.is_null() {
        return;
    }
    let r = &*r;
    let h = &r.EventHeader;
    let g = h.ProviderId;
    let op = h.EventDescriptor.Opcode;
    if r.UserData.is_null() {
        return;
    }
    let d = std::slice::from_raw_parts(r.UserData as *const u8, r.UserDataLength as usize);
    let u32_at = |o: usize| d.get(o..o + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
    if g == TCPIP || g == UDPIP {
        if !matches!(op, 10 | 11 | 26 | 27) {
            return;
        }
        let (Some(pid), Some(size)) = (u32_at(0), u32_at(4)) else { return };
        record_io(pid, size as u64, 0);
    } else if g == DISKIO {
        if !matches!(op, 10 | 11) {
            return;
        }
        let Some(size) = u32_at(8) else { return };
        let tid = u32_at(48).unwrap_or(0);
        let mut pid = lookup_tid(tid);
        if pid == 0 && h.ProcessId != u32::MAX {
            pid = h.ProcessId;
        }
        if pid != 0 {
            record_io(pid, 0, size as u64);
        }
    }
}

#[repr(C)]
struct Props {
    p: EVENT_TRACE_PROPERTIES,
    name: [u16; 64],
}

fn props() -> Box<Props> {
    let mut b: Box<Props> = Box::new(unsafe { std::mem::zeroed() });
    b.p.Wnode.BufferSize = std::mem::size_of::<Props>() as u32;
    b.p.Wnode.Flags = WNODE_FLAG_TRACED_GUID;
    b.p.Wnode.ClientContext = 1;
    b.p.Wnode.Guid = SESSION_GUID;
    b.p.LoggerNameOffset = std::mem::size_of::<EVENT_TRACE_PROPERTIES>() as u32;
    b
}

fn stop_session() {
    let mut p = props();
    unsafe {
        let _ = ControlTraceW(CONTROLTRACE_HANDLE::default(), NAME, &mut p.p, EVENT_TRACE_CONTROL_STOP);
    }
}

pub struct Trace {
    handle: CONTROLTRACE_HANDLE,
    consumer: PROCESSTRACE_HANDLE,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Trace {
    /// Sem administrador devolve None, e o Monitor segue sem a coluna de rede.
    pub fn start() -> Option<Self> {
        unsafe {
            // Uma queda anterior pode ter deixado a sessão aberta.
            stop_session();
            clear_all_tables();
            let mut p = props();
            p.p.LogFileMode = EVENT_TRACE_REAL_TIME_MODE | EVENT_TRACE_SYSTEM_LOGGER_MODE;
            p.p.BufferSize = 64;
            p.p.MinimumBuffers = 4;
            p.p.MaximumBuffers = 16;
            p.p.FlushTimer = 1;
            p.p.EnableFlags = EVENT_TRACE_FLAG_NETWORK_TCPIP | EVENT_TRACE_FLAG_DISK_IO;
            let mut handle = CONTROLTRACE_HANDLE::default();
            if StartTraceW(&mut handle, NAME, &mut p.p).is_err() {
                return None;
            }
            let mut log = EVENT_TRACE_LOGFILEW::default();
            log.LoggerName = PWSTR(NAME.as_ptr() as *mut u16);
            log.Anonymous1.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
            log.Anonymous2.EventRecordCallback = Some(on_event);
            let consumer = OpenTraceW(&mut log);
            if consumer.Value == u64::MAX {
                stop_session();
                return None;
            }
            let c = consumer.Value;
            let thread = std::thread::Builder::new()
                .name("etw".into())
                .spawn(move || {
                    let _ = ProcessTrace(&[PROCESSTRACE_HANDLE { Value: c }], None, None);
                })
                .ok();
            Some(Self { handle, consumer, thread })
        }
    }
}

impl Drop for Trace {
    fn drop(&mut self) {
        unsafe {
            let mut p = props();
            let _ = ControlTraceW(self.handle, PCWSTR::null(), &mut p.p, EVENT_TRACE_CONTROL_STOP);
            let _ = CloseTrace(self.consumer);
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        clear_all_tables();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_free_io_table_and_tid_lookup_work_without_locks() {
        clear_all_tables();
        set_target_pid(4242);
        let mut map = HashMap::new();
        map.insert(101, 4242);
        map.insert(202, 7777);
        set_threads(map);
        assert_eq!(lookup_tid(101), 4242);
        assert_eq!(lookup_tid(202), 7777);
        assert_eq!(lookup_tid(999), 0);

        record_io(4242, 1024, 4096);
        record_io(7777, 512, 2048);
        record_io(4242, 1024, 0);

        let snap = take();
        assert_eq!(snap.get(&4242), Some(&Io { net: 2048, disk: 4096 }));
        assert_eq!(snap.get(&7777), Some(&Io { net: 512, disk: 2048 }));
        // Segunda chamada sem novos eventos volta vazia.
        assert!(take().is_empty());

        // Stress de alta ocupação (>1600 PIDs distintos + cadeias de colisão + 2 rodadas limpas).
        for pid in 10_000..11_700u32 {
            record_io(pid, 100, 200);
        }
        let batch1 = take();
        assert!(batch1.len() >= 1500, "expected high-occupancy batch, got {}", batch1.len());
        assert_eq!(batch1.get(&10_500), Some(&Io { net: 100, disk: 200 }));
        // Após dreno com troca de banco, tabela antiga foi zerada por inteiro sem quebrar probing.
        for pid in 20_000..21_000u32 {
            record_io(pid, 33, 44);
        }
        let batch2 = take();
        assert_eq!(batch2.get(&20_500), Some(&Io { net: 33, disk: 44 }));
        assert!(!batch2.contains_key(&10_500));
        clear_all_tables();
    }
}

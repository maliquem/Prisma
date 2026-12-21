//! Rede e disco por programa com o rastreamento de eventos do Windows (trilha lock-free).
//! Precisa de administrador e só roda com a janela aberta; sem isso, ninguém paga o custo.

use std::collections::HashMap;
use std::sync::atomic::{compiler_fence, AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::*;
use windows::Win32::System::Diagnostics::Etw::*;
use windows::Win32::System::Threading::FlushProcessWriteBuffers;

const TCPIP: GUID = GUID::from_u128(0x9a280ac0_c8e0_11d1_84e2_00c04fb998a2);
const UDPIP: GUID = GUID::from_u128(0xbf3a50c5_a9c9_4988_a005_2df0b7c80f80);
const DISKIO: GUID = GUID::from_u128(0x3d6fa8d4_fe05_11d0_9dda_00c04fd7ba7c);
const SESSION_GUID: GUID = GUID::from_u128(0x7c1e4d52_9b3a_4f61_8e2d_5a6f0c3b9d10);

const NAME: PCWSTR = w!("PrismaTrace");

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Io {
    pub net: u64,
    pub disk: u64,
    pub net_rx: u64,
    pub net_tx: u64,
}

// =========================================================================
// Tabela lock-free de PID -> (net_rx, net_tx, disk) + via rápida atômica para TARGET_PID
// =========================================================================

const PID_SLOTS: usize = 2048;
const PID_MASK: usize = PID_SLOTS - 1;
const PID_MAX_PROBE: usize = 64;

struct PidSlot {
    pid: AtomicU32,
    rx: AtomicU64,
    tx: AtomicU64,
    disk: AtomicU64,
}

impl PidSlot {
    const fn new() -> Self {
        Self {
            pid: AtomicU32::new(0),
            rx: AtomicU64::new(0),
            tx: AtomicU64::new(0),
            disk: AtomicU64::new(0),
        }
    }
}

#[allow(clippy::declare_interior_mutable_const)]
const EMPTY_PID_SLOT: PidSlot = PidSlot::new();

static TARGET_PID: AtomicU32 = AtomicU32::new(0);
static TARGET_RX: AtomicU64 = AtomicU64::new(0);
static TARGET_TX: AtomicU64 = AtomicU64::new(0);
static TARGET_DISK: AtomicU64 = AtomicU64::new(0);
static PID_BANKS: [[PidSlot; PID_SLOTS]; 2] = [[EMPTY_PID_SLOT; PID_SLOTS], [EMPTY_PID_SLOT; PID_SLOTS]];
static ACTIVE_PID_BANK: AtomicUsize = AtomicUsize::new(0);
/// Barreira assimétrica de produtor único (`ProcessTrace` invoca `on_event` sequencialmente na
/// thread `"etw"`): `0` = ocioso, `1` = banco 0 em uso, `2` = banco 1 em uso.
/// Zero instruções `lock` por pacote no `BankGuard`; `take()` (1 Hz) chama
/// `FlushProcessWriteBuffers()` após alternar `ACTIVE_PID_BANK` e então lê `WRITER_BANK` com `Acquire`.
static WRITER_BANK: AtomicUsize = AtomicUsize::new(0);

/// Última foto 1 Hz de `(rx_bps, tx_bps)` por PID publicada por `take()` para a aba Redes.
static LATEST_NET_RATES: Mutex<Option<(Instant, HashMap<u32, (u64, u64)>)>> = Mutex::new(None);
static LAST_TAKE_AT: Mutex<Option<Instant>> = Mutex::new(None);

/// Coordenação entre o `Trace` do Monitor (`detail = true`) e a sessão sob demanda de `Redes -> Conexões`.
static MONITOR_TRACE_ACTIVE: AtomicBool = AtomicBool::new(false);
static NET_WATCH_RUNNING: AtomicBool = AtomicBool::new(false);
static NET_WATCH_LAST: Mutex<Option<Instant>> = Mutex::new(None);
static NET_WATCH_FAIL_AT: Mutex<Option<Instant>> = Mutex::new(None);
static ON_DEMAND_TRACE: Mutex<Option<RawTrace>> = Mutex::new(None);

struct BankGuard;

impl BankGuard {
    #[inline]
    fn enter() -> (Self, usize) {
        loop {
            let idx = ACTIVE_PID_BANK.load(Acquire) & 1;
            WRITER_BANK.store(idx + 1, Release);
            compiler_fence(SeqCst);
            if (ACTIVE_PID_BANK.load(Acquire) & 1) == idx {
                return (Self, idx);
            }
            WRITER_BANK.store(0, Release);
        }
    }
}

impl Drop for BankGuard {
    #[inline]
    fn drop(&mut self) {
        WRITER_BANK.store(0, Release);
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
        TARGET_RX.store(0, Relaxed);
        TARGET_TX.store(0, Relaxed);
        TARGET_DISK.store(0, Relaxed);
    }
}

#[inline]
fn record_io(pid: u32, net_rx: u64, net_tx: u64, disk: u64) {
    if pid == 0 {
        return;
    }
    if pid == TARGET_PID.load(Relaxed) {
        if net_rx != 0 {
            TARGET_RX.fetch_add(net_rx, Relaxed);
        }
        if net_tx != 0 {
            TARGET_TX.fetch_add(net_tx, Relaxed);
        }
        if disk != 0 {
            TARGET_DISK.fetch_add(disk, Relaxed);
        }
        return;
    }
    let (_guard, bank_idx) = BankGuard::enter();
    let table = &PID_BANKS[bank_idx];
    let start = hash_u32(pid, 21, PID_MASK);
    for step in 0..PID_MAX_PROBE {
        let slot = &table[(start + step) & PID_MASK];
        let cur = slot.pid.load(Relaxed);
        if cur == pid {
            if net_rx != 0 {
                slot.rx.store(slot.rx.load(Relaxed).saturating_add(net_rx), Relaxed);
            }
            if net_tx != 0 {
                slot.tx.store(slot.tx.load(Relaxed).saturating_add(net_tx), Relaxed);
            }
            if disk != 0 {
                slot.disk.store(slot.disk.load(Relaxed).saturating_add(disk), Relaxed);
            }
            return;
        }
        if cur == 0 {
            slot.pid.store(pid, Release);
            if net_rx != 0 {
                slot.rx.store(slot.rx.load(Relaxed).saturating_add(net_rx), Relaxed);
            }
            if net_tx != 0 {
                slot.tx.store(slot.tx.load(Relaxed).saturating_add(net_tx), Relaxed);
            }
            if disk != 0 {
                slot.disk.store(slot.disk.load(Relaxed).saturating_add(disk), Relaxed);
            }
            return;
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
    TARGET_RX.store(0, Relaxed);
    TARGET_TX.store(0, Relaxed);
    TARGET_DISK.store(0, Relaxed);
    WRITER_BANK.store(0, Release);
    for bank in &PID_BANKS {
        for slot in bank {
            slot.rx.store(0, Relaxed);
            slot.tx.store(0, Relaxed);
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
    *LATEST_NET_RATES.lock().unwrap_or_else(|e| e.into_inner()) = None;
    *LAST_TAKE_AT.lock().unwrap_or_else(|e| e.into_inner()) = None;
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

/// Última taxa 1 Hz `(rx_bps, tx_bps)` por PID publicada pelo consumidor ETW.
/// Devolve vazio se não houver medição recente (< 4 s) ou sem sessão ETW ativa.
pub fn latest_net_rates() -> HashMap<u32, (u64, u64)> {
    let guard = LATEST_NET_RATES.lock().unwrap_or_else(|e| e.into_inner());
    match guard.as_ref() {
        Some((ts, map)) if ts.elapsed() < Duration::from_secs(4) => map.clone(),
        _ => HashMap::new(),
    }
}

/// Devolve o acumulado desde a última chamada (troca de banco atômica sem bloquear `on_event`,
/// sem corrida de evicção nem quebra de cadeia de linear probing) e atualiza `latest_net_rates()`.
pub fn take() -> HashMap<u32, Io> {
    let now = Instant::now();
    let dt = {
        let mut prev = LAST_TAKE_AT.lock().unwrap_or_else(|e| e.into_inner());
        let elapsed = prev.map_or(1.0, |t| now.saturating_duration_since(t).as_secs_f64().clamp(0.2, 5.0));
        *prev = Some(now);
        elapsed
    };

    let mut out = HashMap::new();
    let tpid = TARGET_PID.load(Acquire);
    let trx = TARGET_RX.swap(0, AcqRel);
    let ttx = TARGET_TX.swap(0, AcqRel);
    let tdisk = TARGET_DISK.swap(0, AcqRel);
    let tnet = trx.saturating_add(ttx);
    if tpid != 0 && (tnet != 0 || tdisk != 0) {
        out.insert(tpid, Io { net: tnet, disk: tdisk, net_rx: trx, net_tx: ttx });
    }

    // Alterna o banco ativo e dispara uma barreira assimétrica (IPI entre núcleos) antes de ler
    // `WRITER_BANK`, permitindo zero instruções `lock` em `BankGuard::enter`/`Drop` no callback.
    let old = ACTIVE_PID_BANK.fetch_xor(1, SeqCst) & 1;
    unsafe {
        FlushProcessWriteBuffers();
    }
    while WRITER_BANK.load(Acquire) == old + 1 {
        std::hint::spin_loop();
    }
    for slot in &PID_BANKS[old] {
        let pid = slot.pid.load(Relaxed);
        if pid == 0 {
            continue;
        }
        let rx = slot.rx.swap(0, Relaxed);
        let tx = slot.tx.swap(0, Relaxed);
        let disk = slot.disk.swap(0, Relaxed);
        slot.pid.store(0, Relaxed);
        if rx != 0 || tx != 0 || disk != 0 {
            let e = out.entry(pid).or_insert_with(Io::default);
            e.net_rx = e.net_rx.saturating_add(rx);
            e.net_tx = e.net_tx.saturating_add(tx);
            e.net = e.net_rx.saturating_add(e.net_tx);
            e.disk = e.disk.saturating_add(disk);
        }
    }

    let mut rates = HashMap::new();
    for (&pid, io) in &out {
        if io.net_rx != 0 || io.net_tx != 0 {
            let rx_bps = (io.net_rx as f64 / dt) as u64;
            let tx_bps = (io.net_tx as f64 / dt) as u64;
            rates.insert(pid, (rx_bps, tx_bps));
        }
    }
    *LATEST_NET_RATES.lock().unwrap_or_else(|e| e.into_inner()) = Some((now, rates));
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
        let is_rx = op == 11 || op == 27;
        let is_tx = op == 10 || op == 26;
        if !is_rx && !is_tx {
            return;
        }
        let (Some(pid), Some(size)) = (u32_at(0), u32_at(4)) else { return };
        if is_rx {
            record_io(pid, size as u64, 0, 0);
        } else {
            record_io(pid, 0, size as u64, 0);
        }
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
            record_io(pid, 0, 0, size as u64);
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

struct RawTrace {
    handle: CONTROLTRACE_HANDLE,
    consumer: PROCESSTRACE_HANDLE,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl RawTrace {
    fn start_flags(enable_flags: EVENT_TRACE_FLAG) -> Option<Self> {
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
            p.p.EnableFlags = enable_flags;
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
            let Ok(thread) = std::thread::Builder::new()
                .name("etw".into())
                .spawn(move || {
                    let _ = ProcessTrace(&[PROCESSTRACE_HANDLE { Value: c }], None, None);
                })
            else {
                let mut sp = props();
                let _ = ControlTraceW(handle, PCWSTR::null(), &mut sp.p, EVENT_TRACE_CONTROL_STOP);
                let _ = CloseTrace(consumer);
                return None;
            };
            Some(Self { handle, consumer, thread: Some(thread) })
        }
    }
}

impl Drop for RawTrace {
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

/// Mantém uma sessão ETW leve (apenas `NETWORK_TCPIP`) e consumidor 1 Hz ativos sob demanda
/// enquanto `Redes -> Conexões` estiver aberta (quando o Monitor não mantém `Trace` ativo).
/// Encerra automaticamente após 3 s ocioso para manter 0% de custo fora da aba.
pub fn keep_net_rates_alive() {
    *NET_WATCH_LAST.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
    if MONITOR_TRACE_ACTIVE.load(Acquire) || NET_WATCH_RUNNING.load(Acquire) {
        return;
    }
    if let Some(t) = *NET_WATCH_FAIL_AT.lock().unwrap_or_else(|e| e.into_inner()) {
        if t.elapsed() < Duration::from_secs(15) {
            return;
        }
    }
    if NET_WATCH_RUNNING.swap(true, AcqRel) {
        return;
    }
    if std::thread::Builder::new()
        .name("etw-net".into())
        .spawn(net_watch_loop)
        .is_err()
    {
        NET_WATCH_RUNNING.store(false, Release);
    }
}

fn net_watch_loop() {
    // Inicia sessão leve de rede apenas se o Monitor ainda não assumiu a sessão ETW.
    {
        let mut slot = ON_DEMAND_TRACE.lock().unwrap_or_else(|e| e.into_inner());
        if MONITOR_TRACE_ACTIVE.load(Acquire) {
            NET_WATCH_RUNNING.store(false, Release);
            return;
        }
        if slot.is_none() {
            match RawTrace::start_flags(EVENT_TRACE_FLAG_NETWORK_TCPIP) {
                Some(rt) => *slot = Some(rt),
                None => {
                    *NET_WATCH_FAIL_AT.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
                    NET_WATCH_RUNNING.store(false, Release);
                    return;
                }
            }
        }
    }

    loop {
        for _ in 0..5 {
            std::thread::sleep(Duration::from_millis(200));
            if MONITOR_TRACE_ACTIVE.load(Acquire) {
                break;
            }
            let idle = NET_WATCH_LAST
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .map_or(true, |t| t.elapsed() > Duration::from_secs(3));
            if idle {
                break;
            }
        }
        if MONITOR_TRACE_ACTIVE.load(Acquire) {
            break;
        }
        let idle = NET_WATCH_LAST
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .map_or(true, |t| t.elapsed() > Duration::from_secs(3));
        if idle {
            break;
        }
        let slot = ON_DEMAND_TRACE.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() || MONITOR_TRACE_ACTIVE.load(Acquire) {
            break;
        }
        let _ = take();
    }

    // Para a sessão sob demanda se ela ainda pertence ao watcher (nunca toca na sessão do Monitor).
    let _ = ON_DEMAND_TRACE.lock().unwrap_or_else(|e| e.into_inner()).take();
    NET_WATCH_RUNNING.store(false, Release);
}

pub struct Trace {
    raw: Option<RawTrace>,
}

impl Trace {
    /// Sem administrador devolve None, e o Monitor segue sem a coluna de rede.
    pub fn start() -> Option<Self> {
        MONITOR_TRACE_ACTIVE.store(true, Release);
        // Encerra eventual sessão sob demanda da aba Redes antes de abrir a sessão completa do Monitor.
        let _ = ON_DEMAND_TRACE.lock().unwrap_or_else(|e| e.into_inner()).take();
        match RawTrace::start_flags(EVENT_TRACE_FLAG_NETWORK_TCPIP | EVENT_TRACE_FLAG_DISK_IO) {
            Some(raw) => Some(Self { raw: Some(raw) }),
            None => {
                MONITOR_TRACE_ACTIVE.store(false, Release);
                None
            }
        }
    }
}

impl Drop for Trace {
    fn drop(&mut self) {
        // Para o trace do Monitor e aguarda a thread "etw" encerrar ANTES de liberar `MONITOR_TRACE_ACTIVE`.
        self.raw = None;
        MONITOR_TRACE_ACTIVE.store(false, Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn lock_free_io_table_and_tid_lookup_work_without_locks() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        clear_all_tables();
        set_target_pid(4242);
        let mut map = HashMap::new();
        map.insert(101, 4242);
        map.insert(202, 7777);
        set_threads(map);
        assert_eq!(lookup_tid(101), 4242);
        assert_eq!(lookup_tid(202), 7777);
        assert_eq!(lookup_tid(999), 0);

        record_io(4242, 1024, 256, 4096);
        record_io(7777, 512, 128, 2048);
        record_io(4242, 768, 0, 0);

        let snap = take();
        assert_eq!(
            snap.get(&4242),
            Some(&Io { net: 2048, disk: 4096, net_rx: 1792, net_tx: 256 })
        );
        assert_eq!(
            snap.get(&7777),
            Some(&Io { net: 640, disk: 2048, net_rx: 512, net_tx: 128 })
        );
        let rates = latest_net_rates();
        assert_eq!(rates.get(&4242), Some(&(1792, 256)));
        assert_eq!(rates.get(&7777), Some(&(512, 128)));
        // Segunda chamada sem novos eventos volta vazia.
        assert!(take().is_empty());

        // Stress de alta ocupação (>1600 PIDs distintos + cadeias de colisão + 2 rodadas limpas).
        for pid in 10_000..11_700u32 {
            record_io(pid, 70, 30, 200);
        }
        let batch1 = take();
        assert!(batch1.len() >= 1500, "expected high-occupancy batch, got {}", batch1.len());
        assert_eq!(
            batch1.get(&10_500),
            Some(&Io { net: 100, disk: 200, net_rx: 70, net_tx: 30 })
        );
        // Após dreno com troca de banco, tabela antiga foi zerada por inteiro sem quebrar probing.
        for pid in 20_000..21_000u32 {
            record_io(pid, 20, 13, 44);
        }
        let batch2 = take();
        assert_eq!(
            batch2.get(&20_500),
            Some(&Io { net: 33, disk: 44, net_rx: 20, net_tx: 13 })
        );
        assert!(!batch2.contains_key(&10_500));
        set_target_pid(0);
        clear_all_tables();
    }

    #[test]
    fn target_pid_switch_and_rx_tx_parity_across_bank_swaps() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        clear_all_tables();
        set_target_pid(500);
        record_io(500, 10_000, 2_500, 512);
        record_io(501, 4_000, 1_000, 0);
        let s1 = take();
        let io500 = s1.get(&500).copied().unwrap();
        assert_eq!(io500.net, io500.net_rx + io500.net_tx);
        assert_eq!(io500, Io { net: 12_500, disk: 512, net_rx: 10_000, net_tx: 2_500 });
        let io501 = s1.get(&501).copied().unwrap();
        assert_eq!(io501.net, io501.net_rx + io501.net_tx);

        // Trocar TARGET_PID zera acumuladores anteriores do alvo sem contaminar o novo.
        record_io(500, 999, 111, 0);
        set_target_pid(600);
        record_io(600, 300, 700, 100);
        let s2 = take();
        assert!(!s2.contains_key(&500));
        assert_eq!(s2.get(&600), Some(&Io { net: 1_000, disk: 100, net_rx: 300, net_tx: 700 }));

        // PID 0 é ignorado silenciosamente.
        record_io(0, 5000, 5000, 5000);
        assert!(take().is_empty());
        set_target_pid(0);
        clear_all_tables();
    }
}

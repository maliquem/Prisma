//! Ritmo de envio do vídeo: um quadro grande (o quadro-chave em 4K tem centenas de pacotes) sai
//! espalhado em 65% do intervalo do quadro, e não numa rajada só, que estoura a fila do roteador
//! Wi-Fi e perde vários pacotes de uma vez. Quadro pequeno sai na hora.
//!
//! Uses `CreateWaitableTimerExW(CREATE_WAITABLE_TIMER_HIGH_RESOLUTION)` + micro-burst token pacing
//! for sub-0.4 ms packet dispersion (replacing 500 µs `thread::sleep` with ~1.5 ms OS jitter) and
//! recycles contiguous [`PacketSlab`] arenas via [`SlabPool`] for zero per-packet heap churn.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Threading::{
    CreateWaitableTimerExW, SetWaitableTimer, WaitForSingleObject,
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS,
};

use super::fec::{PacketSlab, SlabPool};
use super::link::Link;

/// Pacotes que saem juntos sem espera: uma rajada desse tamanho (uns 18 KB) cabe em qualquer fila.
const BURST: usize = 16;
/// Micro-burst token quantum after the initial burst: keeps dispersion under 0.4 ms without
/// busy-spinning CPU cores.
const MICRO_BURST: usize = 4;
/// Parte do intervalo do quadro usada para espalhar o resto.
const SPREAD_PCT: u32 = 65;
/// Cauda curta para drenar o resto do quadro atual sem despejar tudo junto quando o seguinte já chegou.
const CATCHUP_TAIL: Duration = Duration::from_millis(2);
/// Final sub-80 µs spin window for exact high-resolution pacing wakeups.
const SPIN_TAIL: Duration = Duration::from_micros(80);

/// High-resolution Win32 waitable timer (`CREATE_WAITABLE_TIMER_HIGH_RESOLUTION`), falling back
/// gracefully to standard sleep only if the OS denies creation.
struct HiResTimer {
    handle: Option<HANDLE>,
}

impl HiResTimer {
    fn new() -> Self {
        let handle = unsafe {
            CreateWaitableTimerExW(
                None,
                PCWSTR::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )
            .ok()
            .filter(|h| !h.is_invalid())
        };
        Self { handle }
    }

    fn sleep_until(&self, deadline: Instant, stop: &AtomicBool) {
        let now = Instant::now();
        if deadline <= now || stop.load(Ordering::Relaxed) {
            return;
        }
        let rem = deadline.duration_since(now);
        if rem > SPIN_TAIL {
            let wait = rem - SPIN_TAIL;
            if let Some(h) = self.handle {
                // Negative 100 ns units = relative due time.
                let due_100ns = -((wait.as_nanos() / 100).max(1) as i64);
                unsafe {
                    if SetWaitableTimer(h, &due_100ns, 0, None, None, false).is_ok() {
                        let _ = WaitForSingleObject(h, (wait.as_millis() as u32).saturating_add(5));
                    }
                }
            } else {
                std::thread::sleep(wait.min(Duration::from_micros(500)));
            }
        }
        while Instant::now() < deadline && !stop.load(Ordering::Relaxed) {
            std::hint::spin_loop();
        }
    }
}

impl Drop for HiResTimer {
    fn drop(&mut self) {
        if let Some(h) = self.handle.take() {
            unsafe {
                let _ = CloseHandle(h);
            }
        }
    }
}

/// Destination link descriptor inside a paced frame batch.
pub struct Dest {
    pub link: Arc<dyn Link>,
    pub fec: bool,
    /// Optional cap on non-parity packets sent to this guest (used by PyroWave base-tier slow-guest
    /// isolation; `usize::MAX` = send all packets).
    pub max_data_pkts: usize,
}

enum Packets {
    Slab(PacketSlab),
    Vecs(Vec<Vec<u8>>),
}

impl Packets {
    fn len(&self) -> usize {
        match self {
            Packets::Slab(s) => s.len(),
            Packets::Vecs(v) => v.len(),
        }
    }

    fn get(&self, i: usize) -> &[u8] {
        match self {
            Packets::Slab(s) => s.get(i).unwrap_or(&[]),
            Packets::Vecs(v) => &v[i],
        }
    }
}

/// Um quadro já cortado em pacotes, para estas pessoas. Os pacotes a partir de `parity_from` são
/// a paridade do FEC, só para quem tem `fec == true`.
struct Batch {
    dests: Vec<Dest>,
    packets: Packets,
    parity_from: usize,
    span: Duration,
}

/// A linha que manda os pacotes no ritmo. Fecha e aguarda a thread terminar no `Drop`.
pub struct Pacer {
    tx: Option<mpsc::Sender<Batch>>,
    stop: Arc<AtomicBool>,
    pool: SlabPool,
    thread: Option<JoinHandle<()>>,
}

/// Quantos pacotes de `n` já deviam ter saído depois de `elapsed`, espalhando em `span`.
pub fn due(n: usize, elapsed: Duration, span: Duration) -> usize {
    if n <= BURST || span.is_zero() || elapsed >= span {
        return n;
    }
    BURST + ((n - BURST) as u128 * elapsed.as_nanos() / span.as_nanos()) as usize
}

/// Computes the exact next micro-burst wakeup deadline given `sent` of `total` packets across `span`.
pub fn next_deadline(t0: Instant, sent: usize, total: usize, span: Duration) -> Instant {
    if total <= BURST || sent >= total || span.is_zero() {
        return Instant::now();
    }
    let next_target = (sent + MICRO_BURST).min(total);
    let rem_total = (total - BURST).max(1) as u128;
    let progressed = next_target.saturating_sub(BURST) as u128;
    let target_ns = (span.as_nanos() * progressed / rem_total).min(span.as_nanos());
    // Cap per-step sleep to 350 µs so newly queued frames and `stop` are noticed rapidly.
    let step_deadline = t0 + Duration::from_nanos(target_ns as u64);
    let max_wait = Instant::now() + Duration::from_micros(350);
    step_deadline.min(max_wait)
}

impl Pacer {
    #[cfg(test)]
    pub fn new() -> Self {
        Self::with_pool(SlabPool::new(4, 128 * 1024, 128))
    }

    pub fn with_pool(pool: SlabPool) -> Self {
        let (tx, rx) = mpsc::channel::<Batch>();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_t = stop.clone();
        let pool_t = pool.clone();
        let thread = std::thread::Builder::new()
            .name("compartilhar-pacer".into())
            .spawn(move || {
                let timer = HiResTimer::new();
                let mut queued: VecDeque<Batch> = VecDeque::new();
                while !stop_t.load(Ordering::Relaxed) {
                    let Some(b) = queued.pop_front().or_else(|| rx.recv().ok()) else { break };
                    let t0 = Instant::now();
                    let total = b.packets.len();
                    let mut sent = 0;
                    let mut tail: Option<(Instant, usize, Duration)> = None;
                    while sent < total && !stop_t.load(Ordering::Relaxed) {
                        while let Ok(x) = rx.try_recv() {
                            queued.push_back(x);
                        }
                        let upto = if queued.len() >= 2 {
                            // Atraso de 2+ quadros: esvazia o atual já para alcançar o tempo real.
                            total
                        } else if queued.len() == 1 {
                            // Um quadro já espera: escoa o resto deste numa cauda curta para a paridade do FEC
                            // não colidir em rajada única com o começo do quadro seguinte.
                            let (at, base, rem) = *tail.get_or_insert_with(|| {
                                (Instant::now(), sent, b.span.saturating_sub(t0.elapsed()).min(CATCHUP_TAIL))
                            });
                            if rem.is_zero() || at.elapsed() >= rem {
                                total
                            } else {
                                base + ((total - base) as u128 * at.elapsed().as_nanos() / rem.as_nanos()) as usize
                            }
                        } else {
                            due(total, t0.elapsed(), b.span)
                        };
                        for i in sent..upto {
                            let p = b.packets.get(i);
                            for d in &b.dests {
                                if i < b.parity_from {
                                    if i < d.max_data_pkts {
                                        d.link.send(p);
                                    }
                                } else if d.fec {
                                    d.link.send(p);
                                }
                            }
                        }
                        sent = upto.max(sent);
                        if sent < total && !stop_t.load(Ordering::Relaxed) {
                            let deadline = if let Some((at, base, rem)) = tail {
                                let rem_pkts = (total - base).max(1) as u128;
                                let next_p = (sent + MICRO_BURST).min(total).saturating_sub(base) as u128;
                                (at + Duration::from_nanos((rem.as_nanos() * next_p / rem_pkts) as u64))
                                    .min(Instant::now() + Duration::from_micros(250))
                            } else {
                                next_deadline(t0, sent, total, b.span)
                            };
                            timer.sleep_until(deadline, &stop_t);
                        }
                    }
                    if let Packets::Slab(slab) = b.packets {
                        pool_t.recycle(slab);
                    }
                }
                // Recycle any queued slabs on shutdown.
                for b in queued {
                    if let Packets::Slab(slab) = b.packets {
                        pool_t.recycle(slab);
                    }
                }
            })
            .expect("pacer thread");
        Pacer { tx: Some(tx), stop, pool, thread: Some(thread) }
    }

    /// Borrows a pre-allocated [`PacketSlab`] from the pacer's recycle pool.
    pub fn take_slab(&self) -> PacketSlab {
        self.pool.take()
    }

    /// Zero-allocation frame dispatch using a recycled [`PacketSlab`] and per-destination caps.
    pub fn frame_slab(&self, dests: Vec<Dest>, slab: PacketSlab, parity_from: usize, interval: Duration) {
        let span = interval * SPREAD_PCT / 100;
        if let Some(tx) = &self.tx {
            if tx.send(Batch { dests, packets: Packets::Slab(slab), parity_from, span }).is_err() {
                // Channel closed during shutdown.
            }
        }
    }

    /// Manda um quadro inteiro; `interval` é o intervalo entre quadros. Com os dois lados no mesmo
    /// PC (sem roteador no meio), passe `interval` zero para sair tudo de uma vez.
    #[allow(dead_code)]
    pub fn frame(&self, links: Vec<(Arc<dyn Link>, bool)>, packets: Vec<Vec<u8>>, parity_from: usize, interval: Duration) {
        let span = interval * SPREAD_PCT / 100;
        let dests = links
            .into_iter()
            .map(|(link, fec)| Dest { link, fec, max_data_pkts: usize::MAX })
            .collect();
        if let Some(tx) = &self.tx {
            let _ = tx.send(Batch { dests, packets: Packets::Vecs(packets), parity_from, span });
        }
    }
}

impl Drop for Pacer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.tx.take();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn small_frames_go_at_once_big_ones_spread() {
        let span = Duration::from_millis(10);
        assert_eq!(due(5, Duration::ZERO, span), 5);
        assert_eq!(due(116, Duration::ZERO, span), BURST);
        assert_eq!(due(116, Duration::from_millis(5), span), BURST + 50);
        assert_eq!(due(116, span, span), 116);
        assert_eq!(due(116, Duration::from_millis(50), span), 116);
        assert_eq!(due(116, Duration::from_millis(1), Duration::ZERO), 116);
    }

    struct Count(Mutex<Vec<(u8, Instant)>>);
    impl Link for Count {
        fn send(&self, b: &[u8]) {
            self.0.lock().unwrap().push((b[0], Instant::now()));
        }
        fn recv(&self, _: &mut [u8], _: Duration) -> super::super::link::Poll {
            super::super::link::Poll::Empty
        }
    }

    #[test]
    fn every_packet_arrives_in_order_and_spread() {
        let c = Arc::new(Count(Mutex::new(Vec::new())));
        let old = Arc::new(Count(Mutex::new(Vec::new())));
        let p = Pacer::new();
        let pk: Vec<Vec<u8>> = (0..100u8).map(|i| vec![i]).collect();
        let t0 = Instant::now();
        p.frame(vec![(c.clone(), true), (old.clone(), false)], pk, 90, Duration::from_millis(20));
        // Espera até chegar tudo (com folga para a máquina ocupada rodando os outros testes), no lugar de um sono fixo.
        let end = Instant::now() + Duration::from_secs(2);
        while c.0.lock().unwrap().len() < 100 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
        let got = c.0.lock().unwrap();
        assert_eq!(got.iter().map(|g| g.0).collect::<Vec<_>>(), (0..100u8).collect::<Vec<_>>());
        // Quem não pediu o FEC fica sem a paridade.
        assert_eq!(old.0.lock().unwrap().len(), 90);
        // O último sai perto de 65% de 20 ms, e não na hora.
        let last = got[99].1 - t0;
        assert!(last >= Duration::from_millis(10), "{last:?}");
    }

    #[test]
    fn slab_pacing_respects_per_dest_data_cap_and_recycles() {
        let fast = Arc::new(Count(Mutex::new(Vec::new())));
        let slow = Arc::new(Count(Mutex::new(Vec::new())));
        let p = Pacer::new();
        let mut slab = p.take_slab();
        for i in 0..60u8 {
            slab.push_slice(&[i]);
        }
        p.frame_slab(
            vec![
                Dest { link: fast.clone(), fec: true, max_data_pkts: usize::MAX },
                Dest { link: slow.clone(), fec: false, max_data_pkts: 20 },
            ],
            slab,
            50,
            Duration::from_millis(12),
        );
        let end = Instant::now() + Duration::from_secs(2);
        while fast.0.lock().unwrap().len() < 60 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(fast.0.lock().unwrap().len(), 60);
        assert_eq!(slow.0.lock().unwrap().len(), 20);
    }

    #[test]
    fn drop_stops_inflight_frame_before_returning() {
        let c = Arc::new(Count(Mutex::new(Vec::new())));
        let p = Pacer::new();
        let pk: Vec<Vec<u8>> = (0..100u8).map(|i| vec![i]).collect();
        p.frame(vec![(c.clone(), true)], pk, 90, Duration::from_millis(200));
        let deadline = Instant::now() + Duration::from_secs(1);
        while c.0.lock().unwrap().len() < BURST && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        let drop_t0 = Instant::now();
        drop(p);
        assert!(drop_t0.elapsed() < Duration::from_millis(100));
        let sent_at_drop = c.0.lock().unwrap().len();
        assert!(sent_at_drop < 100, "terminou antes do drop: {sent_at_drop}");
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(c.0.lock().unwrap().len(), sent_at_drop);
    }

    #[test]
    fn single_queued_next_frame_drains_tail_instead_of_dumping() {
        let c = Arc::new(Count(Mutex::new(Vec::new())));
        let p = Pacer::new();
        let f1: Vec<Vec<u8>> = (0..100u8).map(|i| vec![i]).collect();
        let f2: Vec<Vec<u8>> = (100..120u8).map(|i| vec![i]).collect();
        // Intervalo largo (400 ms -> span 260 ms) torna inequívoca a diferença entre drenar na cauda curta
        // (`CATCHUP_TAIL = 2 ms`) vs. seguir o span completo (260 ms), mesmo sob carga intensa de `cargo test`.
        p.frame(vec![(c.clone(), true)], f1, 90, Duration::from_millis(400));
        // Aguarda a thread do pacer acordar e enviar a rajada inicial para eliminar jitter de startup da thread.
        let wake_end = Instant::now() + Duration::from_secs(2);
        while c.0.lock().unwrap().len() < BURST && Instant::now() < wake_end {
            std::thread::sleep(Duration::from_millis(1));
        }
        let t_queued = Instant::now();
        p.frame(vec![(c.clone(), true)], f2, 20, Duration::ZERO);
        let end = Instant::now() + Duration::from_secs(2);
        while c.0.lock().unwrap().len() < 120 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(2));
        }
        let got = c.0.lock().unwrap();
        assert_eq!(got.len(), 120);
        assert_eq!(got.iter().map(|g| g.0).collect::<Vec<_>>(), (0..120u8).collect::<Vec<_>>());
        let tail_elapsed = got[99].1.saturating_duration_since(t_queued);
        assert!(
            tail_elapsed >= Duration::from_millis(1) && tail_elapsed < Duration::from_millis(150),
            "tail_elapsed={tail_elapsed:?}"
        );
    }
}

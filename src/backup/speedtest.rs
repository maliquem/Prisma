//! Teste de velocidade de upload para o Google Drive, 100% em RAM (zeros em fluxo via `Http::send`),
//! testando combinações de `(threads, chunk_mb)` e cancelando/limpando qualquer artefato remoto ao concluir.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::gdrive::Drive;
use super::http::RateLimiter;
use super::oauth;
use super::provider::Provider;

/// Fluxo de zeros em RAM: não lê nem grava disco.
#[derive(Clone, Debug)]
pub struct ZeroStream {
    total: u64,
    sent: u64,
}

impl ZeroStream {
    pub fn new(total: u64) -> Self {
        Self { total, sent: 0 }
    }

    pub fn remaining(&self) -> u64 {
        self.total.saturating_sub(self.sent)
    }

    pub fn sent(&self) -> u64 {
        self.sent
    }

    /// Preenche `buf` com até `remaining()` bytes zero e devolve quantos bytes foram entregues.
    pub fn read(&mut self, buf: &mut [u8]) -> usize {
        let n = buf.len().min(self.remaining() as usize);
        buf[..n].fill(0);
        self.sent += n as u64;
        n
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Combo {
    pub threads: usize,
    pub chunk_mb: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ComboResult {
    pub threads: usize,
    pub chunk_mb: u64,
    pub bps: f64,
    pub bytes: u64,
    pub secs: f64,
    pub errors: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Recommendation {
    pub threads: usize,
    pub chunk_mb: u64,
    pub bps: f64,
}

#[derive(Clone, Debug, Default)]
pub struct SpeedTestSnapshot {
    pub running: bool,
    pub cancelling: bool,
    pub step: usize,
    pub total_steps: usize,
    pub current_threads: usize,
    pub current_chunk_mb: u64,
    pub live_bps: f64,
    pub results: Vec<ComboResult>,
    pub recommendation: Option<Recommendation>,
    pub error: Option<String>,
}

/// Combinações de `(threads, chunk_mb)` adaptadas à velocidade estimada da sonda inicial.
pub fn candidates(probe_bps: Option<f64>, current: (usize, u64)) -> Vec<Combo> {
    let base: &[(usize, u64)] = match probe_bps {
        Some(bps) if bps < (3 << 20) as f64 => &[(1, 4), (2, 4), (2, 8), (4, 8), (4, 16)],
        Some(bps) if bps < (20 << 20) as f64 => &[(2, 8), (4, 16), (6, 16), (6, 32), (8, 32), (8, 64)],
        Some(_) => &[(4, 32), (6, 32), (8, 64), (10, 64), (12, 128)],
        None => &[(2, 8), (4, 16), (6, 32), (8, 32), (8, 64)],
    };
    let mut out: Vec<Combo> = base.iter().map(|&(threads, chunk_mb)| Combo { threads, chunk_mb }).collect();
    let cur = Combo { threads: current.0.clamp(1, 16), chunk_mb: current.1.clamp(4, 256) };
    let fast_enough = probe_bps.is_none_or(|bps| ((cur.chunk_mb << 20) as f64 / bps.max(1.0)) <= 20.0);
    if fast_enough && !out.contains(&cur) {
        out.push(cur);
    }
    out
}

/// Escolhe a melhor combinação: evita rodadas com erros e, dentro de 5% da maior taxa medida, prefere
/// menos RAM e menos conexões (`threads * chunk_mb`).
pub fn recommend(results: &[ComboResult]) -> Option<Recommendation> {
    let valid: Vec<&ComboResult> = results.iter().filter(|r| r.bytes > 0 && r.secs > 0.0 && r.bps > 0.0).collect();
    if valid.is_empty() {
        return None;
    }
    let clean: Vec<&ComboResult> = valid.iter().copied().filter(|r| r.errors == 0).collect();
    let pool = if clean.is_empty() { &valid } else { &clean };
    let max_bps = pool.iter().map(|r| r.bps).fold(0.0f64, f64::max);
    let best = pool
        .iter()
        .filter(|r| r.bps >= max_bps * 0.95)
        .min_by_key(|r| (r.threads as u64 * r.chunk_mb, r.threads))?;
    Some(Recommendation { threads: best.threads, chunk_mb: best.chunk_mb, bps: best.bps })
}

pub struct Runner {
    state: Mutex<SpeedTestSnapshot>,
    cancel: Arc<AtomicBool>,
}

impl Default for Runner {
    fn default() -> Self {
        Self::new()
    }
}

impl Runner {
    pub fn new() -> Self {
        Self { state: Mutex::default(), cancel: Arc::new(AtomicBool::new(false)) }
    }

    pub fn snapshot(&self) -> SpeedTestSnapshot {
        self.state.lock().unwrap().clone()
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Relaxed);
        let mut st = self.state.lock().unwrap();
        if st.running {
            st.cancelling = true;
        }
    }

    pub fn start(self: &Arc<Self>, top: String, current: (usize, u64)) {
        {
            let mut st = self.state.lock().unwrap();
            if st.running {
                return;
            }
            *st = SpeedTestSnapshot { running: true, ..Default::default() };
        }
        self.cancel.store(false, Relaxed);
        let me = self.clone();
        let _ = std::thread::Builder::new().name("backup-speedtest".into()).spawn(move || {
            me.run(&top, current);
        });
    }

    fn set_error(&self, msg: String) {
        let mut st = self.state.lock().unwrap();
        st.running = false;
        st.cancelling = false;
        st.live_bps = 0.0;
        st.error = Some(msg);
    }

    fn run(&self, top: &str, current: (usize, u64)) {
        if !oauth::has_client() {
            return self.set_error("falta importar o cliente do Google".into());
        }
        if !oauth::logged_in() {
            return self.set_error(oauth::NEED_LOGIN.into());
        }
        // O teste usa limitador zerado para medir a capacidade real do link mesmo com limite ativo.
        let Some(drive) = Drive::with_limiter(4 << 20, 1, Arc::new(RateLimiter::new(0))) else {
            return self.set_error("rede: WinHTTP não abriu".into());
        };
        let parent = match drive.mkdir(drive.root(), top) {
            Ok(id) => id,
            Err(e) => return self.set_error(e),
        };
        let probe_bps = self.probe(&drive, &parent);
        if self.cancel.load(Relaxed) {
            let mut st = self.state.lock().unwrap();
            st.running = false;
            st.cancelling = false;
            st.live_bps = 0.0;
            return;
        }
        let combos = candidates(probe_bps, current);
        {
            let mut st = self.state.lock().unwrap();
            st.total_steps = combos.len();
        }
        let mut results = Vec::with_capacity(combos.len());
        for (idx, combo) in combos.iter().enumerate() {
            if self.cancel.load(Relaxed) {
                break;
            }
            {
                let mut st = self.state.lock().unwrap();
                st.step = idx + 1;
                st.current_threads = combo.threads;
                st.current_chunk_mb = combo.chunk_mb;
                st.live_bps = 0.0;
            }
            let r = self.measure_combo(&drive, &parent, *combo);
            if self.cancel.load(Relaxed) {
                break;
            }
            results.push(r);
            let rec = recommend(&results);
            let mut st = self.state.lock().unwrap();
            st.results = results.clone();
            st.recommendation = rec;
        }
        let mut st = self.state.lock().unwrap();
        st.running = false;
        st.cancelling = false;
        st.live_bps = 0.0;
        st.recommendation = recommend(&st.results);
    }

    fn temp_name() -> String {
        static SEQ: AtomicU32 = AtomicU32::new(0);
        format!(".prisma-speedtest-{}-{}.bin", std::process::id(), SEQ.fetch_add(1, Relaxed))
    }

    fn probe(&self, drive: &Drive, parent: &str) -> Option<f64> {
        let chunk = 4u64 << 20;
        let total = chunk * 2;
        let url = drive.raw_session(&Self::temp_name(), Some(parent), total).ok()?;
        let t0 = Instant::now();
        let res = self.send_zero_chunk(drive, &url, 0, chunk, total, None);
        drive.cancel_session(&url);
        match res {
            Ok(Some(id)) => drive.remove_temp(&id),
            Ok(None) => {}
            Err(_) => return None,
        }
        let dt = t0.elapsed().as_secs_f64();
        (dt > 0.0).then(|| chunk as f64 / dt)
    }

    fn measure_combo(&self, drive: &Drive, parent: &str, combo: Combo) -> ComboResult {
        let chunk = combo.chunk_mb << 20;
        let session_total = chunk.saturating_mul(8);
        let target = Duration::from_secs(5);
        let hard = Duration::from_secs(14);
        let t0 = Instant::now();
        let acked = AtomicU64::new(0);
        let live = AtomicU64::new(0);
        let last_ui_ms = AtomicU64::new(0);
        let errors = AtomicU32::new(0);

        std::thread::scope(|s| {
            for _ in 0..combo.threads {
                s.spawn(|| {
                    let mut url: Option<String> = None;
                    let mut pos = 0u64;
                    let mut got_one = false;
                    while !self.cancel.load(Relaxed) {
                        let el = t0.elapsed();
                        if el >= hard || (got_one && el >= target) {
                            break;
                        }
                        if url.is_none() {
                            match drive.raw_session(&Self::temp_name(), Some(parent), session_total) {
                                Ok(u) => {
                                    url = Some(u);
                                    pos = 0;
                                }
                                Err(_) => {
                                    errors.fetch_add(1, Relaxed);
                                    break;
                                }
                            }
                        }
                        let Some(u) = url.as_deref() else { break };
                        let end = (pos + chunk).min(session_total);
                        match self.send_zero_chunk(drive, u, pos, end - pos, session_total, Some((&live, t0, &last_ui_ms))) {
                            Ok(Some(id)) => {
                                acked.fetch_add(end - pos, Relaxed);
                                drive.remove_temp(&id);
                                url = None;
                                got_one = true;
                            }
                            Ok(None) => {
                                acked.fetch_add(end - pos, Relaxed);
                                pos = end;
                                got_one = true;
                                if pos >= session_total {
                                    drive.cancel_session(u);
                                    url = None;
                                }
                            }
                            Err(_) => {
                                if !self.cancel.load(Relaxed) {
                                    errors.fetch_add(1, Relaxed);
                                }
                                break;
                            }
                        }
                        let dt = t0.elapsed().as_secs_f64();
                        if !self.cancel.load(Relaxed) && dt > 0.2 {
                            self.state.lock().unwrap().live_bps = live.load(Relaxed) as f64 / dt;
                        }
                    }
                    if let Some(u) = url {
                        drive.cancel_session(&u);
                    }
                });
            }
        });

        let secs = t0.elapsed().as_secs_f64();
        let bytes = acked.load(Relaxed);
        let bps = if secs > 0.0 && bytes > 0 { bytes as f64 / secs } else { 0.0 };
        ComboResult { threads: combo.threads, chunk_mb: combo.chunk_mb, bps, bytes, secs, errors: errors.load(Relaxed) as usize }
    }

    fn send_zero_chunk(
        &self,
        drive: &Drive,
        url: &str,
        pos: u64,
        len: u64,
        total: u64,
        live: Option<(&AtomicU64, Instant, &AtomicU64)>,
    ) -> Result<Option<String>, String> {
        let mut last = String::new();
        for n in 0..2u32 {
            if self.cancel.load(Relaxed) {
                return Err("cancelado".into());
            }
            let h = format!("{}Content-Range: bytes {pos}-{}/{total}\r\n", drive.auth()?, (pos + len).max(1) - 1);
            let mut stream = ZeroStream::new(len);
            let res = drive.http().send_cancel(
                "PUT",
                url,
                &h,
                len,
                &mut |buf| {
                    if self.cancel.load(Relaxed) {
                        return Err(std::io::Error::other("cancelado"));
                    }
                    let k = stream.read(buf);
                    if k > 0 {
                        if let Some((live_bytes, start, last_ms)) = live {
                            let tot = live_bytes.fetch_add(k as u64, Relaxed) + k as u64;
                            let ms = start.elapsed().as_millis() as u64;
                            let prev = last_ms.load(Relaxed);
                            if ms >= 200
                                && ms.saturating_sub(prev) >= 200
                                && last_ms.compare_exchange(prev, ms, Relaxed, Relaxed).is_ok()
                            {
                                if let Ok(mut st) = self.state.try_lock() {
                                    st.live_bps = tot as f64 / (ms as f64 / 1000.0);
                                }
                            }
                        }
                    }
                    Ok(k)
                },
                Some(&self.cancel),
            );
            match res {
                Ok(r) if r.status == 200 || r.status == 201 => return Ok(Some(Drive::remote_of(&r).id)),
                Ok(r) if r.status == 308 => return Ok(None),
                Ok(r) if r.status == 401 && n == 0 => oauth::forget(),
                Ok(r) if Drive::should_retry(&r) => last = Drive::reply_reason(&r),
                Ok(r) => return Err(Drive::reply_reason(&r)),
                Err(e) => last = e,
            }
            if self.cancel.load(Relaxed) {
                return Err("cancelado".into());
            }
        }
        Err(last)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fluxo_de_zeros_em_ram() {
        let mut s = ZeroStream::new(5000);
        let mut buf = [0xAAu8; 2048];
        let a = s.read(&mut buf);
        assert_eq!(a, 2048);
        assert!(buf.iter().all(|&b| b == 0));
        let b = s.read(&mut buf);
        assert_eq!(b, 2048);
        let c = s.read(&mut buf);
        assert_eq!(c, 904);
        assert!(buf[..c].iter().all(|&x| x == 0));
        assert_eq!(s.sent(), 5000);
        assert_eq!(s.remaining(), 0);
        assert_eq!(s.read(&mut buf), 0);
    }

    #[test]
    fn recomendacao_prefere_limpo_e_menor_ram_no_empate() {
        let mb = |m: f64| m * (1u64 << 20) as f64;
        let res = vec![
            ComboResult { threads: 4, chunk_mb: 16, bps: mb(30.0), bytes: 120 << 20, secs: 4.0, errors: 0 },
            ComboResult { threads: 6, chunk_mb: 32, bps: mb(48.5), bytes: 194 << 20, secs: 4.0, errors: 0 },
            ComboResult { threads: 12, chunk_mb: 128, bps: mb(49.2), bytes: 197 << 20, secs: 4.0, errors: 0 },
            ComboResult { threads: 16, chunk_mb: 64, bps: mb(60.0), bytes: 240 << 20, secs: 4.0, errors: 2 },
        ];
        // (16, 64) teve erros, então fica fora; entre (6, 32) e (12, 128) dentro de 5%, vence o menor custo em RAM.
        let rec = recommend(&res).unwrap();
        assert_eq!((rec.threads, rec.chunk_mb), (6, 32));
    }

    #[test]
    fn candidatos_adaptam_a_velocidade() {
        let slow = candidates(Some((1 << 20) as f64), (12, 256));
        assert!(slow.iter().all(|c| c.chunk_mb <= 16));
        let fast = candidates(Some((40 << 20) as f64), (6, 32));
        assert!(fast.contains(&Combo { threads: 6, chunk_mb: 32 }));
        assert!(fast.iter().any(|c| c.chunk_mb >= 64));
    }
}

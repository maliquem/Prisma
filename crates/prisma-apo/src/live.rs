//! Troca do perfil ao vivo: lê o estado binário versionado (`estado.shm` / `estado.bin`)
//! via cache compartilhado no processo (zero parsing de texto e checagem por geração), com fallback
//! transparente para `jogo-<guid>.txt` / `perfil-<guid>.txt` / `perfil.txt`.
//! O tempo real pega com `try_lock` e aplica crossfade cosseno elevado (20 ms) sem alocar.
//! Também publica os fluxos SFX ativos em `streams.bin` para correlação de EQ por aplicativo.

use std::ffi::c_void;
use std::fs::OpenOptions;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use prisma_eq::{
    Chain, Profile, SHARED_STATE_FILE, SHARED_STATE_SIZE, STATE_HEADER_LEN, StateSnapshot, StreamSlot, StreamTable, channel_names, guid_hash,
    peek_generation,
};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Memory::{CreateFileMappingW, FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, PAGE_READONLY, UnmapViewOfFile};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

use crate::{log, logging_enabled};

/// Tempo da mistura entre o perfil velho e o novo (cosseno elevado 20 ms).
const FADE_MS: f32 = 20.0;
/// Intervalo da thread de acompanhamento (em modo binário só compara um `u64` de geração).
const POLL: Duration = Duration::from_millis(120);

#[derive(Clone)]
pub struct Params {
    pub id: u32,
    pub dir: PathBuf,
    /// GUID do aparelho (vazio: só o perfil geral).
    pub device: String,
    pub mask: u32,
    pub ch: u32,
    pub rate: f32,
}

/// Curva de crossfade cosseno elevado (`0.5 * (1 - cos(pi * u))`): derivada zero nas bordas (sem estalo).
#[inline(always)]
fn raised_cosine(step: usize, len: usize) -> f32 {
    let u = (step as f32 / len.max(1) as f32).min(1.0);
    0.5 * (1.0 - (std::f32::consts::PI * u).cos())
}

fn qpc_ms() -> u64 {
    let (mut c, mut f) = (0i64, 0i64);
    unsafe {
        let _ = QueryPerformanceCounter(&mut c);
        let _ = QueryPerformanceFrequency(&mut f);
    }
    if f <= 0 {
        return 0;
    }
    ((c.max(0) as u128 * 1000) / (f as u128)) as u64
}

// ---------------------------------------------------------------------------------------------
// Tabela de fluxos SFX ativos (`streams.bin`)

static STREAMS: Mutex<StreamTable> = Mutex::new(StreamTable {
    seq: 0,
    slots: [StreamSlot { instance_id: 0, active: false, device_guid_hash: 0, lock_qpc_ms: 0, pid_hint: 0, sample_rate: 0 };
        prisma_eq::MAX_STREAM_SLOTS],
});

fn write_streams_file(dir: &Path, seq: u64, bytes: &[u8]) {
    if dir.as_os_str().is_empty() {
        return;
    }
    let path = dir.join("streams.bin");
    let tmp = dir.join(format!("streams-{}-{seq}.tmp", std::process::id()));
    if std::fs::write(&tmp, bytes).is_ok() {
        if std::fs::rename(&tmp, &path).is_err() {
            let _ = std::fs::write(&path, bytes);
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

fn publish_stream_start(p: &Params) {
    if let Ok(mut t) = STREAMS.lock() {
        t.upsert(StreamSlot {
            instance_id: p.id,
            active: true,
            device_guid_hash: guid_hash(&p.device),
            lock_qpc_ms: qpc_ms(),
            pid_hint: 0,
            sample_rate: p.rate.round() as u32,
        });
        let seq = t.seq;
        let bytes = t.encode();
        write_streams_file(&p.dir, seq, &bytes);
    }
}

fn publish_stream_stop(dir: &Path, id: u32) {
    if let Ok(mut t) = STREAMS.lock() {
        t.deactivate(id);
        let seq = t.seq;
        let bytes = t.encode();
        write_streams_file(dir, seq, &bytes);
    }
}

// ---------------------------------------------------------------------------------------------
// Leitura binária compartilhada (`estado.shm` mapeado por arquivo + `estado.bin`) com cache no processo

struct ShmemView {
    dir: PathBuf,
    handle: HANDLE,
    ptr: *const u8,
}

unsafe impl Send for ShmemView {}

impl Drop for ShmemView {
    fn drop(&mut self) {
        unsafe {
            if !self.ptr.is_null() {
                let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: self.ptr as *mut c_void });
            }
            if !self.handle.is_invalid() {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

impl ShmemView {
    /// Mapeia `<dir>\estado.shm` somente leitura (funciona entre Sessão 1 e Sessão 0 do `audiodg.exe`).
    fn open(dir: &Path) -> Option<Self> {
        let path = dir.join(SHARED_STATE_FILE);
        // FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE = 7
        let file = OpenOptions::new().read(true).share_mode(7).open(&path).ok()?;
        if file.metadata().ok()?.len() < SHARED_STATE_SIZE as u64 {
            return None;
        }
        unsafe {
            let handle = CreateFileMappingW(HANDLE(file.as_raw_handle()), None, PAGE_READONLY, 0, SHARED_STATE_SIZE as u32, None).ok()?;
            let view = MapViewOfFile(handle, FILE_MAP_READ, 0, 0, SHARED_STATE_SIZE);
            if view.Value.is_null() {
                let _ = CloseHandle(handle);
                return None;
            }
            Some(ShmemView { dir: dir.to_path_buf(), handle, ptr: view.Value as *const u8 })
        }
    }

    fn read_generation(&self) -> u64 {
        // Offset 8..16 é `generation: u64` alinhado a 8 bytes (seqlock par/ímpar).
        unsafe { (*(self.ptr.add(8) as *const AtomicU64)).load(Ordering::Acquire) }
    }

    fn try_decode(&self) -> Option<StateSnapshot> {
        for _ in 0..8 {
            let g0 = self.read_generation();
            if g0 == 0 || (g0 & 1) != 0 {
                std::hint::spin_loop();
                continue;
            }
            let mut hdr = [0u8; STATE_HEADER_LEN];
            unsafe { std::ptr::copy_nonoverlapping(self.ptr, hdr.as_mut_ptr(), STATE_HEADER_LEN) };
            let Some((gen_hdr, total)) = peek_generation(&hdr) else {
                std::hint::spin_loop();
                continue;
            };
            if gen_hdr != g0 || total > SHARED_STATE_SIZE {
                std::hint::spin_loop();
                continue;
            }
            let mut copy = vec![0u8; total];
            unsafe { std::ptr::copy_nonoverlapping(self.ptr, copy.as_mut_ptr(), total) };
            std::sync::atomic::fence(Ordering::Acquire);
            let g1 = self.read_generation();
            if g0 == g1
                && let Ok(snap) = StateSnapshot::decode(&copy)
            {
                return Some(snap);
            }
            std::hint::spin_loop();
        }
        None
    }
}

#[derive(Default)]
struct SharedBinCache {
    shmem: Option<ShmemView>,
    shmem_checked_at: Option<Instant>,
    last_dir: PathBuf,
    last_meta: Option<(Option<SystemTime>, u64)>,
    last_gen: u64,
    snapshot: Option<Arc<StateSnapshot>>,
    last_poll: Option<Instant>,
}

static BIN_CACHE: Mutex<Option<SharedBinCache>> = Mutex::new(None);

/// Tenta obter o snapshot binário mais recente (`estado.shm` mapeado por arquivo, depois `estado.bin`).
fn read_binary_snapshot(dir: &Path) -> Option<Arc<StateSnapshot>> {
    let Ok(mut slot) = BIN_CACHE.lock() else { return None };
    let cache = slot.get_or_insert_with(SharedBinCache::default);
    let now = Instant::now();

    if cache.shmem.as_ref().is_some_and(|v| v.dir != dir) {
        cache.shmem = None;
        cache.shmem_checked_at = None;
        cache.last_gen = 0;
        cache.snapshot = None;
    }
    if cache.shmem.is_none()
        && cache.shmem_checked_at.is_none_or(|t| now.duration_since(t) >= Duration::from_secs(2))
    {
        cache.shmem = ShmemView::open(dir);
        cache.shmem_checked_at = Some(now);
    }
    if let Some(view) = &cache.shmem {
        let generation = view.read_generation();
        if generation != 0 && (generation & 1) == 0 {
            if generation == cache.last_gen && cache.snapshot.is_some() {
                return cache.snapshot.clone();
            }
            if let Some(snap) = view.try_decode() {
                cache.last_gen = snap.generation;
                let arc = Arc::new(snap);
                cache.snapshot = Some(arc.clone());
                return Some(arc);
            }
        }
    }

    // Fallback/cross-session (audiodg roda em Session 0): checa 1 stat em `estado.bin`.
    if cache.last_dir != dir {
        cache.last_dir = dir.to_path_buf();
        cache.last_meta = None;
        cache.snapshot = None;
        cache.last_poll = None;
    } else if cache.last_poll.is_some_and(|t| now.duration_since(t) < Duration::from_millis(40)) && cache.snapshot.is_some() {
        return cache.snapshot.clone();
    }
    cache.last_poll = Some(now);

    let bin_path = dir.join("estado.bin");
    let Ok(meta) = std::fs::metadata(&bin_path) else {
        cache.last_meta = None;
        cache.snapshot = None;
        return None;
    };
    let stamp = (meta.modified().ok(), meta.len());
    if cache.last_meta == Some(stamp) && cache.snapshot.is_some() {
        return cache.snapshot.clone();
    }
    match std::fs::read(&bin_path) {
        Ok(bytes) => match StateSnapshot::decode(&bytes) {
            Ok(snap) => {
                cache.last_meta = Some(stamp);
                cache.last_gen = snap.generation;
                let arc = Arc::new(snap);
                cache.snapshot = Some(arc.clone());
                Some(arc)
            }
            Err(e) => {
                if logging_enabled() {
                    log(&format!("estado.bin corrompido ({e}): usando fallback .txt"));
                }
                cache.last_meta = None;
                cache.snapshot = None;
                None
            }
        },
        Err(_) => {
            cache.last_meta = None;
            cache.snapshot = None;
            None
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Fallback de texto (.txt) + detecção de mudança unificada

/// Perfil do jogo aberto (o Prisma põe e tira), senão o do aparelho, senão o geral.
fn profile_path(p: &Params) -> Option<PathBuf> {
    let dev = |name: &str| (!p.device.is_empty()).then(|| p.dir.join(format!("{name}-{}.txt", p.device)));
    let candidates = [dev("jogo"), dev("perfil"), Some(p.dir.join("perfil.txt"))];
    candidates.into_iter().flatten().find(|f| f.exists())
}

#[derive(Clone, PartialEq)]
enum Stamp {
    Binary(u64),
    Text(Option<(PathBuf, Option<SystemTime>, u64)>),
}

fn check_state(p: &Params) -> (Stamp, Option<Arc<StateSnapshot>>) {
    if let Some(snap) = read_binary_snapshot(&p.dir) {
        return (Stamp::Binary(snap.generation), Some(snap));
    }
    let text_stamp = profile_path(p).map(|path| {
        let meta = std::fs::metadata(&path).ok();
        (path, meta.as_ref().and_then(|m| m.modified().ok()), meta.map_or(0, |m| m.len()))
    });
    (Stamp::Text(text_stamp), None)
}

/// Corrente do perfil; `None` = passar o som sem mexer (sem perfil, perfil plano ou com erro).
fn build(p: &Params, stamp: &Stamp, bin: Option<&StateSnapshot>) -> Option<Chain> {
    if let (Stamp::Binary(generation), Some(snap)) = (stamp, bin) {
        let Some(profile) = snap.resolve(p.id, &p.device) else {
            if logging_enabled() {
                log(&format!("instância {} estado binário gen={generation} sem perfil: passa o som sem mexer", p.id));
            }
            return None;
        };
        if logging_enabled() {
            log(&format!(
                "instância {} estado binário gen={generation} ({} filtros, canais {:?})",
                p.id,
                profile.filters.len(),
                channel_names(p.mask, p.ch as usize)
            ));
        }
        return Some(Chain::new(profile, p.mask, p.ch as usize, p.rate as f64)).filter(|c| !c.is_flat());
    }

    let path = match stamp {
        Stamp::Text(Some((path, _, _))) => Some(path.as_path()),
        _ => None,
    };
    let Some(path) = path else {
        if logging_enabled() {
            log(&format!("instância {} sem perfil: passa o som sem mexer", p.id));
        }
        return None;
    };
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => {
            log(&format!("instância {} não li {}: {e}", p.id, path.display()));
            return None;
        }
    };
    // Aceita também o config.txt do Equalizer APO e os arquivos do AutoEQ; o que não serve vira aviso.
    let (profile, warnings) = Profile::import(&text);
    if logging_enabled() {
        for w in &warnings {
            log(&format!("instância {} perfil {} com aviso, ficou de fora: {w}", p.id, path.display()));
        }
        log(&format!("instância {} perfil {} ({} filtros, canais {:?})", p.id, path.display(), profile.filters.len(), channel_names(p.mask, p.ch as usize)));
    }
    Some(Chain::new(&profile, p.mask, p.ch as usize, p.rate as f64)).filter(|c| !c.is_flat())
}

// ---------------------------------------------------------------------------------------------
// Troca ao vivo (tempo real lock-free via try_lock + crossfade cosseno elevado)

/// Entre a thread e o tempo real. `fresh`: corrente nova para usar; senão, `chain` é a velha que
/// o tempo real devolveu, para a thread liberar.
#[derive(Default)]
struct Slot {
    fresh: bool,
    chain: Option<Chain>,
}

#[derive(Default)]
struct Rt {
    cur: Option<Chain>,
    old: Option<Chain>,
    fading: bool,
    fade: usize,
    fade_len: usize,
    ch: usize,
    scratch: Vec<f32>,
}

#[derive(Default)]
pub struct Live {
    rt: Mutex<Rt>,
    slot: Arc<Mutex<Slot>>,
    watcher: Mutex<Option<(Arc<AtomicBool>, JoinHandle<()>, PathBuf, u32)>>,
}

impl Live {
    /// `LockForProcess`: publica fluxo SFX, monta o perfil atual e liga a thread de acompanhamento.
    pub fn start(&self, p: Params, max_frames: u32) {
        self.stop();
        publish_stream_start(&p);
        let (first_stamp, first_bin) = check_state(&p);
        let chain = build(&p, &first_stamp, first_bin.as_deref());
        if let Ok(mut rt) = self.rt.lock() {
            *rt = Rt {
                cur: chain,
                ch: p.ch as usize,
                fade_len: ((FADE_MS / 1000.0 * p.rate) as usize).max(1),
                scratch: vec![0.0; max_frames as usize * p.ch as usize],
                ..Rt::default()
            };
        }
        let stop = Arc::new(AtomicBool::new(false));
        let (slot, quit) = (self.slot.clone(), stop.clone());
        let dir_for_stop = p.dir.clone();
        let id_for_stop = p.id;
        let thread = std::thread::Builder::new().name("prisma-eq".into()).spawn(move || {
            let mut last = first_stamp;
            while !quit.load(Ordering::Relaxed) {
                std::thread::park_timeout(POLL);
                if quit.load(Ordering::Relaxed) {
                    break;
                }
                let (now_stamp, now_bin) = check_state(&p);
                let retired = if now_stamp != last {
                    last = now_stamp;
                    let chain = build(&p, &last, now_bin.as_deref());
                    slot.lock().ok().map(|mut s| std::mem::replace(&mut *s, Slot { fresh: true, chain }))
                } else {
                    // Libera aqui a corrente velha que o tempo real devolveu.
                    slot.lock().ok().filter(|s| !s.fresh && s.chain.is_some()).map(|mut s| std::mem::take(&mut *s))
                };
                drop(retired);
            }
        });
        if let (Ok(t), Ok(mut w)) = (thread, self.watcher.lock()) {
            *w = Some((stop, t, dir_for_stop, id_for_stop));
        }
    }

    /// `UnlockForProcess` e fim da instância: para a thread, desativa o fluxo SFX e esvazia tudo.
    pub fn stop(&self) {
        if let Some((stop, t, dir, id)) = self.watcher.lock().ok().and_then(|mut w| w.take()) {
            stop.store(true, Ordering::Relaxed);
            t.thread().unpark();
            let _ = t.join();
            publish_stream_stop(&dir, id);
        }
        if let Ok(mut rt) = self.rt.lock() {
            *rt = Rt::default();
        }
        if let Ok(mut s) = self.slot.lock() {
            *s = Slot::default();
        }
    }

    /// Tempo real: quadros intercalados, no lugar. Trava ocupada: passa o som sem mexer.
    pub fn process(&self, data: &mut [f32]) {
        let Ok(mut guard) = self.rt.try_lock() else { return };
        let Rt { cur, old, fading, fade, fade_len, ch, scratch } = &mut *guard;
        if *ch == 0 {
            return;
        }
        // Corrente nova pronta: começa a mistura. Uma velha que ainda não voltou vai no lugar dela.
        if !*fading
            && let Ok(mut s) = self.slot.try_lock()
            && s.fresh
        {
            let new = s.chain.take();
            s.chain = old.take();
            s.fresh = false;
            *old = std::mem::replace(cur, new);
            (*fading, *fade) = (true, 0);
        }
        if *fading && data.len() <= scratch.len() {
            let dry = &mut scratch[..data.len()];
            dry.copy_from_slice(data);
            if let Some(o) = old.as_mut() {
                o.process(dry);
            }
            if let Some(c) = cur.as_mut() {
                c.process(data);
            }
            for (i, (frame, prev)) in data.chunks_exact_mut(*ch).zip(dry.chunks_exact(*ch)).enumerate() {
                let t = raised_cosine(*fade + i, *fade_len);
                for (v, p) in frame.iter_mut().zip(prev) {
                    *v = p + (*v - p) * t;
                }
            }
            *fade += data.len() / *ch;
            *fading = *fade < *fade_len;
        } else {
            // Bloco maior que o previsto no LockForProcess: pula a mistura.
            *fading = false;
            if let Some(c) = cur.as_mut() {
                c.process(data);
            }
        }
        // Mistura acabou: devolve a velha para a thread liberar.
        if !*fading
            && old.is_some()
            && let Ok(mut s) = self.slot.try_lock()
            && !s.fresh
            && s.chain.is_none()
        {
            s.chain = old.take();
        }
    }

    /// Tempo real (`BUFFER_SILENT`): drena linhas de atraso/filtros sem alocar nem travar.
    /// Devolve `true` se escreveu cauda válida em `data`; `false` se o buffer pode seguir `BUFFER_SILENT`.
    pub fn process_silent(&self, data: &mut [f32]) -> bool {
        let Ok(mut guard) = self.rt.try_lock() else { return false };
        let Rt { cur, old, fading, fade, fade_len, ch, scratch } = &mut *guard;
        if *ch == 0 {
            return false;
        }
        if !*fading
            && let Ok(mut s) = self.slot.try_lock()
            && s.fresh
        {
            let new = s.chain.take();
            s.chain = old.take();
            s.fresh = false;
            *old = std::mem::replace(cur, new);
            (*fading, *fade) = (old.as_ref().is_some_and(|o| o.has_tail()), 0);
        }
        let active = if *fading && data.len() <= scratch.len() {
            data.fill(0.0);
            let dry = &mut scratch[..data.len()];
            dry.fill(0.0);
            let mut any = false;
            if let Some(o) = old.as_mut() {
                any |= o.process_silent(dry);
            }
            if let Some(c) = cur.as_mut() {
                any |= c.process_silent(data);
            }
            if any {
                for (i, (frame, prev)) in data.chunks_exact_mut(*ch).zip(dry.chunks_exact(*ch)).enumerate() {
                    let t = raised_cosine(*fade + i, *fade_len);
                    for (v, p) in frame.iter_mut().zip(prev) {
                        *v = p + (*v - p) * t;
                    }
                }
            }
            *fade += data.len() / *ch;
            *fading = any && *fade < *fade_len;
            any
        } else {
            *fading = false;
            cur.as_mut().is_some_and(|c| c.process_silent(data))
        };
        if !*fading
            && old.is_some()
            && let Ok(mut s) = self.slot.try_lock()
            && !s.fresh
            && s.chain.is_none()
        {
            s.chain = old.take();
        }
        active
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use prisma_eq::DeviceSlot;

    #[test]
    fn crossfade_cosseno_elevado_suave_nas_bordas() {
        assert_eq!(raised_cosine(0, 960), 0.0);
        assert!((raised_cosine(480, 960) - 0.5).abs() < 1e-6);
        assert!((raised_cosine(960, 960) - 1.0).abs() < 1e-6);
        // Derivada quase zero nas pontas (muito menor que rampa linear 1/960 ≈ 0.00104).
        assert!(raised_cosine(1, 960) < 1e-5);
        assert!(1.0 - raised_cosine(959, 960) < 1e-5);
    }

    #[test]
    fn fallback_quando_estado_bin_esta_corrompido() {
        let dir = std::env::temp_dir().join(format!("prisma-apo-corrupt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("perfil.txt"), "preamp=-6.0206\n").unwrap();
        // Grava estado.bin válido primeiro.
        let p_bin = Profile::parse("preamp=-12.0412\n").unwrap();
        let snap = StateSnapshot {
            generation: 5,
            devices: vec![DeviceSlot { guid: String::new(), game_profile: None, device_profile: Some(p_bin) }],
            stream_overrides: Vec::new(),
        };
        std::fs::write(dir.join("estado.bin"), snap.encode()).unwrap();

        let params = Params { id: 10, dir: dir.clone(), device: String::new(), mask: 0x3, ch: 2, rate: 48_000.0 };
        let (st, bin) = check_state(&params);
        assert!(matches!(st, Stamp::Binary(5)));
        let mut c = build(&params, &st, bin.as_deref()).unwrap();
        let mut buf = [1.0f32, 1.0];
        c.process(&mut buf);
        assert!((buf[0] - 0.25).abs() < 1e-4, "binário -12 dB: {}", buf[0]);

        // Corrompe estado.bin -> volta automaticamente para perfil.txt (-6 dB).
        std::fs::write(dir.join("estado.bin"), b"PEQ1corrupted_garbage_bytes_here_12345").unwrap();
        if let Ok(mut slot) = BIN_CACHE.lock() {
            *slot = None;
        }
        let (st2, bin2) = check_state(&params);
        assert!(matches!(st2, Stamp::Text(Some(_))));
        let mut c2 = build(&params, &st2, bin2.as_deref()).unwrap();
        let mut buf2 = [1.0f32, 1.0];
        c2.process(&mut buf2);
        assert!((buf2[0] - 0.5).abs() < 1e-4, "fallback txt -6 dB: {}", buf2[0]);

        let _ = std::fs::remove_dir_all(&dir);
    }
}

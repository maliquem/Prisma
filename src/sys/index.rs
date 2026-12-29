//! Pesquisa de arquivos pelo nome em todos os discos. Em NTFS com administrador, o índice sai
//! da tabela de arquivos do volume em segundos e fica em dia pelo diário de mudanças do
//! Windows (USN), sem varrer nada de novo. Sem NTFS ou sem administrador, percorre as pastas e
//! refaz de tempos em tempos. O índice fica salvo para a pesquisa responder logo ao abrir.

use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::c_void;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use super::mft;
use super::{from_wide, u16_at, u32_at, u64_at};

const USED: u8 = 1;
const DIR: u8 = 2;
/// Raiz da tabela do NTFS.
const NTFS_ROOT: u32 = 5;
/// Pasta das tabelas internas do NTFS ($Extend): nada dela aparece.
const NTFS_EXTEND: u32 = 11;

const QUERY_USN: u32 = 0x0009_00f4;
const READ_USN: u32 = 0x0009_00bb;
const R_DATA: u32 = 0x1 | 0x2 | 0x4;
const R_CREATE: u32 = 0x100;
const R_DELETE: u32 = 0x200;
const R_RENAME_OLD: u32 = 0x1000;
const R_RENAME_NEW: u32 = 0x2000;
const R_BASIC: u32 = 0x8000;
const R_CLOSE: u32 = 0x8000_0000;

/// Sem o diário, o índice do disco é refeito nesse intervalo.
const RESCAN: Duration = Duration::from_secs(15 * 60);
/// Gravar o índice inteiro custa escrita no SSD: ao sair já grava, e o diário cobre o resto.
const SAVE_EVERY: Duration = Duration::from_secs(6 * 3600);
/// Sem pesquisa por este tempo, o índice sai da memória e fica só no disco.
const IDLE: Duration = Duration::from_secs(10 * 60);
const POLL: Duration = Duration::from_secs(2);
/// Resultados guardados por pesquisa. O total encontrado continua contado.
pub const CAP: usize = 200_000;
/// Tamanhos lidos de novo por volta do diário. O resto fica para a próxima.
const REFRESH_MAX: usize = 4000;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Entry {
    parent: u32,
    name_off: u32,
    name_len: u16,
    flags: u8,
    _pad: u8,
    /// Modificado em, segundos desde 1970.
    mtime: u32,
    size: u64,
}

struct Vol {
    letter: char,
    /// Os números são os registros da tabela do NTFS, e o diário mantém tudo em dia.
    ntfs: bool,
    entries: Vec<Entry>,
    /// Pré-filtro de 64 bits por entrada (letras a..=z, dígitos 0..=9, pontuação e bigramas) em paralelo com `entries`.
    masks: Vec<u64>,
    names: Vec<u8>,
    root: u32,
    serial: u32,
    journal: u64,
    next_usn: i64,
    /// Última leitura completa, em segundos desde 1970.
    built: u64,
    garbage: usize,
    dirty: bool,
    files: u32,
    /// O diário está sendo lido nesta sessão.
    live: bool,
}

impl Vol {
    fn rebuild_masks(&mut self) {
        self.masks.clear();
        self.masks.resize(self.entries.len(), 0);
        for (i, e) in self.entries.iter().enumerate() {
            if e.flags & USED != 0 && e.name_len > 0 {
                let off = e.name_off as usize;
                let len = e.name_len as usize;
                if let Some(b) = self.names.get(off..off + len) {
                    if let Ok(s) = std::str::from_utf8(b) {
                        self.masks[i] = name_mask(s);
                    }
                }
            }
        }
    }

    fn name(&self, i: u32) -> &str {
        let e = &self.entries[i as usize];
        let b = self.names.get(e.name_off as usize..e.name_off as usize + e.name_len as usize).unwrap_or(&[]);
        std::str::from_utf8(b).unwrap_or("")
    }

    fn live_entry(&self, i: u32) -> bool {
        i != self.root && self.entries.get(i as usize).is_some_and(|e| e.flags & USED != 0)
    }

    fn set_name(&mut self, i: u32, s: &str) {
        let e = &mut self.entries[i as usize];
        self.garbage += e.name_len as usize;
        e.name_off = self.names.len() as u32;
        e.name_len = s.len().min(u16::MAX as usize) as u16;
        // Folga fixa: crescer dobrando deixaria centenas de MB reservados à toa.
        if self.names.capacity() - self.names.len() < e.name_len as usize {
            self.names.reserve_exact(1 << 20);
        }
        self.names.extend_from_slice(&s.as_bytes()[..e.name_len as usize]);
        if !self.masks.is_empty() {
            if self.masks.len() <= i as usize {
                self.masks.resize(i as usize + 1, 0);
            }
            self.masks[i as usize] = name_mask(s);
        }
    }

    fn path(&self, i: u32) -> String {
        let mut parts = Vec::new();
        let mut c = i;
        while c != self.root && parts.len() < 400 {
            let Some(e) = self.entries.get(c as usize) else { break };
            parts.push(self.name(c));
            c = e.parent;
        }
        let mut s = format!("{}:", self.letter);
        if parts.is_empty() {
            s.push('\\');
        }
        for p in parts.iter().rev() {
            s.push('\\');
            s.push_str(p);
        }
        s
    }

    /// Junta os nomes vivos de novo: renomear e apagar deixam sobras no meio.
    fn compact(&mut self) {
        let mut names = Vec::with_capacity(self.names.len() - self.garbage.min(self.names.len()));
        for e in self.entries.iter_mut() {
            if e.flags & USED == 0 {
                e.name_len = 0;
                e.name_off = 0;
                continue;
            }
            let (o, l) = (e.name_off as usize, e.name_len as usize);
            e.name_off = names.len() as u32;
            names.extend_from_slice(self.names.get(o..o + l).unwrap_or(&[]));
        }
        self.names = names;
        self.garbage = 0;
    }

    /// Tira as sobras de nomes (o nome curto 8.3 que o longo substituiu, renomeados, apagados)
    /// e devolve a folga das listas.
    fn tidy(&mut self) {
        let live: usize = self.entries.iter().filter(|e| e.flags & USED != 0).map(|e| e.name_len as usize).sum();
        if self.names.len() > live + live / 10 {
            self.compact();
        }
        self.entries.shrink_to_fit();
        self.masks.shrink_to_fit();
        self.names.shrink_to_fit();
    }

    fn memory(&self) -> usize {
        self.entries.capacity() * std::mem::size_of::<Entry>()
            + self.masks.capacity() * std::mem::size_of::<u64>()
            + self.names.capacity()
    }
}

/// Poda incrementalmente entradas vivas cuja cadeia de pais foi quebrada (ex.: pasta apagada pelo USN),
/// atualizando `masks`, `garbage`, `files` e `refresh`.
fn prune_live(v: &mut Vol, refresh: &mut HashMap<u32, u64>) -> usize {
    let n = v.entries.len();
    let mut state = vec![0u8; n];
    let mut chain = Vec::new();
    for i in 0..n {
        if v.entries[i].flags & USED == 0 || state[i] != 0 {
            continue;
        }
        chain.clear();
        let mut c = i as u32;
        let ok = loop {
            if c == v.root {
                break 1;
            }
            let Some(e) = v.entries.get(c as usize) else { break 2 };
            if state[c as usize] != 0 {
                break state[c as usize];
            }
            if e.flags & USED == 0 || chain.len() > 400 {
                break 2;
            }
            chain.push(c);
            c = e.parent;
        };
        for &x in &chain {
            state[x as usize] = ok;
        }
    }
    let mut removed = 0usize;
    for i in 0..n {
        if state[i] == 2 && v.entries[i].flags & USED != 0 {
            v.garbage += v.entries[i].name_len as usize;
            v.entries[i].flags = 0;
            if let Some(m) = v.masks.get_mut(i) {
                *m = 0;
            }
            v.files = v.files.saturating_sub(1);
            refresh.remove(&(i as u32));
            removed += 1;
        }
    }
    removed
}

/// Apaga o que não tem caminho até a raiz: tabelas internas e restos de pastas apagadas.
fn prune(entries: &mut [Entry], root: u32) {
    let mut state = vec![0u8; entries.len()];
    let mut chain = Vec::new();
    for i in 0..entries.len() {
        if entries[i].flags & USED == 0 || state[i] != 0 {
            continue;
        }
        chain.clear();
        let mut c = i as u32;
        let ok = loop {
            if c == root {
                break 1;
            }
            let Some(e) = entries.get(c as usize) else { break 2 };
            if state[c as usize] != 0 {
                break state[c as usize];
            }
            if e.flags & USED == 0 || chain.len() > 400 {
                break 2;
            }
            chain.push(c);
            c = e.parent;
        };
        for &x in &chain {
            state[x as usize] = ok;
        }
    }
    for (i, e) in entries.iter_mut().enumerate() {
        if state[i] == 2 {
            e.flags = 0;
        }
    }
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn from_table(letter: char, t: mft::Table, serial: u32, journal: u64, next_usn: i64) -> Vol {
    // Consumir a tabela deixa a lista nova nascer na memória dela, sem as duas juntas no pico.
    let mut entries: Vec<Entry> = t
        .nodes
        .into_iter()
        .enumerate()
        .map(|(i, n)| {
            let used = n.used() && n.name_len > 0;
            Entry {
                parent: n.parent,
                name_off: n.name_off,
                name_len: n.name_len,
                flags: if used { USED | (n.flags & mft::DIR) } else { 0 },
                _pad: 0,
                mtime: t.times.get(i).copied().unwrap_or(0),
                size: if n.is_dir() { 0 } else { n.size },
            }
        })
        .collect();
    for (i, e) in entries.iter_mut().enumerate().take(24) {
        if i as u32 != NTFS_ROOT {
            e.flags = 0;
        }
    }
    if let Some(r) = entries.get_mut(NTFS_ROOT as usize) {
        *r = Entry { parent: NTFS_ROOT, flags: USED | DIR, ..Default::default() };
    }
    if let Some(x) = entries.get_mut(NTFS_EXTEND as usize) {
        x.flags = 0;
    }
    prune(&mut entries, NTFS_ROOT);
    let files = entries.iter().filter(|e| e.flags & USED != 0).count() as u32;
    let mut v = Vol {
        letter,
        ntfs: true,
        entries,
        masks: Vec::new(),
        names: t.names,
        root: NTFS_ROOT,
        serial,
        journal,
        next_usn,
        built: now_secs(),
        garbage: 0,
        dirty: true,
        files,
        live: journal != 0,
    };
    v.tidy();
    v.rebuild_masks();
    v
}

/// Caminho sem admin / não-NTFS: varredura paralela (4–8 threads) via `FindFirstFileExW`
/// com `FindExInfoBasic` e `FIND_FIRST_EX_LARGE_FETCH`, sem seguir junções/symlinks.
fn walk(letter: char, serial: u32, p: &mft::Progress) -> Option<Vol> {
    struct Shared {
        queue: VecDeque<(u32, PathBuf)>,
        in_flight: usize,
        entries: Vec<Entry>,
        masks: Vec<u64>,
        names: Vec<u8>,
        aborted: bool,
    }

    let mut q = VecDeque::new();
    q.push_back((0u32, PathBuf::from(format!("{letter}:\\"))));
    let state = Mutex::new(Shared {
        queue: q,
        in_flight: 1,
        entries: vec![Entry { flags: USED | DIR, ..Default::default() }],
        masks: vec![0u64],
        names: Vec::with_capacity(64 * 1024),
        aborted: false,
    });
    let cv = Condvar::new();
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(4, 8);

    struct InFlightGuard<'a> {
        state: &'a Mutex<Shared>,
        cv: &'a Condvar,
    }
    impl Drop for InFlightGuard<'_> {
        fn drop(&mut self) {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.in_flight = st.in_flight.saturating_sub(1);
            if st.in_flight == 0 || st.aborted {
                self.cv.notify_all();
            }
        }
    }

    std::thread::scope(|sc| {
        for _ in 0..threads {
            sc.spawn(|| loop {
                let task = {
                    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                    loop {
                        if st.aborted || p.cancel.load(Ordering::Relaxed) || !active() {
                            st.aborted = true;
                            let cleared = st.queue.len();
                            st.queue.clear();
                            st.in_flight = st.in_flight.saturating_sub(cleared);
                            cv.notify_all();
                            return;
                        }
                        if let Some(item) = st.queue.pop_back() {
                            break item;
                        }
                        if st.in_flight == 0 {
                            return;
                        }
                        st = cv.wait(st).unwrap_or_else(|e| e.into_inner());
                    }
                };

                let _guard = InFlightGuard { state: &state, cv: &cv };
                let (id, dir) = task;
                let listing = mft::read_dir_win32(&dir, false).map(|(entries, local_names)| {
                    let local_masks: Vec<u64> = entries
                        .iter()
                        .map(|e| {
                            let off = e.name_off as usize;
                            let len = e.name_len as usize;
                            std::str::from_utf8(&local_names[off..off + len]).map_or(0, name_mask)
                        })
                        .collect();
                    (entries, local_names, local_masks)
                });

                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                if st.aborted || p.cancel.load(Ordering::Relaxed) || !active() {
                    st.aborted = true;
                    let cleared = st.queue.len();
                    st.queue.clear();
                    st.in_flight = st.in_flight.saturating_sub(cleared);
                } else if let Some((entries, local_names, local_masks)) = listing {
                    let st = &mut *st;
                    let base_off = st.names.len() as u32;
                    st.names.extend_from_slice(&local_names);
                    let count = entries.len() as u64;
                    let mut added_dirs = 0usize;
                    for (e, m) in entries.into_iter().zip(local_masks) {
                        let child_id = st.entries.len() as u32;
                        let name_off = base_off + e.name_off;
                        let flags = USED | if e.is_dir { DIR } else { 0 };
                        st.entries.push(Entry {
                            parent: id,
                            name_off,
                            name_len: e.name_len,
                            flags,
                            _pad: 0,
                            mtime: e.mtime,
                            size: if e.is_dir { 0 } else { e.size },
                        });
                        st.masks.push(m);
                        if e.is_dir && !e.is_surrogate {
                            let lo = e.name_off as usize;
                            let hi = lo + e.name_len as usize;
                            if let Ok(name_str) = std::str::from_utf8(&local_names[lo..hi]) {
                                st.queue.push_back((child_id, dir.join(name_str)));
                                added_dirs += 1;
                            }
                        }
                    }
                    if added_dirs > 0 {
                        st.in_flight += added_dirs;
                        if added_dirs == 1 {
                            cv.notify_one();
                        } else {
                            cv.notify_all();
                        }
                    }
                    if count > 0 {
                        p.done.fetch_add(count, Ordering::Relaxed);
                    }
                }
            });
        }
    });

    let st = state.into_inner().unwrap_or_else(|e| e.into_inner());
    if st.aborted {
        return None;
    }
    let files = st.entries.len().saturating_sub(1) as u32;
    let mut v = Vol {
        letter,
        ntfs: false,
        entries: st.entries,
        masks: st.masks,
        names: st.names,
        root: 0,
        serial,
        journal: 0,
        next_usn: 0,
        built: now_secs(),
        garbage: 0,
        dirty: true,
        files,
        live: false,
    };
    v.tidy();
    Some(v)
}

struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn open_volume(letter: char) -> Option<Handle> {
    unsafe {
        CreateFileW(
            &HSTRING::from(format!("\\\\.\\{letter}:")),
            GENERIC_READ.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
        .ok()
        .map(Handle)
    }
}

/// Número de série e se o sistema de arquivos é NTFS.
fn volume_info(letter: char) -> Option<(u32, bool)> {
    let mut serial = 0u32;
    let mut fs = [0u16; 32];
    unsafe { GetVolumeInformationW(&HSTRING::from(format!("{letter}:\\")), None, Some(&mut serial), None, None, Some(&mut fs)).ok()? };
    Some((serial, from_wide(&fs).eq_ignore_ascii_case("NTFS")))
}

/// Identificador do diário e o próximo número dele.
fn query_journal(h: &Handle) -> Option<(u64, i64)> {
    let mut out = [0u64; 10];
    let mut got = 0u32;
    unsafe { DeviceIoControl(h.0, QUERY_USN, None, 0, Some(out.as_mut_ptr() as *mut c_void), (out.len() * 8) as u32, Some(&mut got), None).ok()? };
    if got < 24 {
        return None;
    }
    Some((out[0], out[2] as i64))
}

/// Entrada de `FSCTL_READ_USN_JOURNAL` (`READ_USN_JOURNAL_DATA_V1`, 48 bytes alinhados a 8 bytes).
#[repr(C)]
#[allow(dead_code)]
struct ReadUsnV1 {
    start_usn: i64,
    reason_mask: u32,
    return_only_on_close: u32,
    timeout: u64,
    bytes_to_wait_for: u64,
    journal_id: u64,
    min_major: u16,
    max_major: u16,
    _pad: u32,
}

/// Tudo o que mudou desde `from`, entregue a `each` um bloco de 64 KB por vez. Erro quer dizer que
/// o diário foi refeito ou já esqueceu: lê de novo.
fn read_journal(h: &Handle, journal: u64, mut from: i64, mut each: impl FnMut(&[u8])) -> std::result::Result<i64, ()> {
    let mut buf = vec![0u64; 1 << 13];
    let buf_bytes = buf.len() * 8;
    let mut use_v1 = true;
    for _ in 0..4096 {
        let input = ReadUsnV1 {
            start_usn: from,
            reason_mask: u32::MAX,
            return_only_on_close: 0,
            timeout: 0,
            bytes_to_wait_for: 0,
            journal_id: journal,
            min_major: 2,
            max_major: 3,
            _pad: 0,
        };
        let mut got = 0u32;
        let in_len = if use_v1 { std::mem::size_of::<ReadUsnV1>() as u32 } else { 40 };
        let mut ok = unsafe {
            DeviceIoControl(
                h.0,
                READ_USN,
                Some(&input as *const ReadUsnV1 as *const c_void),
                in_len,
                Some(buf.as_mut_ptr() as *mut c_void),
                buf_bytes as u32,
                Some(&mut got),
                None,
            )
        };
        if ok.is_err() && use_v1 {
            use_v1 = false;
            got = 0;
            ok = unsafe {
                DeviceIoControl(
                    h.0,
                    READ_USN,
                    Some(&input as *const ReadUsnV1 as *const c_void),
                    40,
                    Some(buf.as_mut_ptr() as *mut c_void),
                    buf_bytes as u32,
                    Some(&mut got),
                    None,
                )
            };
        }
        if ok.is_err() || got < 8 || got as usize > buf_bytes {
            return Err(());
        }
        let next = buf[0] as i64;
        if got == 8 || next == from {
            return Ok(next);
        }
        let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, got as usize) };
        each(&bytes[8..]);
        from = next;
    }
    Ok(from)
}

#[derive(Default)]
struct UsnPruneState {
    deleted_dirs: HashSet<u32>,
    orphan_check: bool,
}

/// Aplica um bloco de registros do diário (`USN_RECORD_V2` e `USN_RECORD_V3`) sem alocar no heap por registro,
/// acumulando pastas removidas em `prune_st` para podar órfãos em uma única passada ao fim do lote.
fn apply_chunk(v: &mut Vol, data: &[u8], refresh: &mut HashMap<u32, u64>, prune_st: &mut UsnPruneState) -> bool {
    let mut changed = false;
    let mut o = 0usize;
    let mut name_stack = [0u8; 1024];
    let mut name_heap = Vec::new();

    while o + 8 <= data.len() {
        let len = u32_at(data, o) as usize;
        if len < 8 || o + len > data.len() {
            break;
        }
        let r = &data[o..o + len];
        o += len;

        let major = u16_at(r, 4);
        let (frn, parent_frn, ts, reason, attr, nl, no, min_hdr) = match major {
            2 => {
                if r.len() < 60 {
                    continue;
                }
                (
                    u64_at(r, 8),
                    u64_at(r, 16),
                    u64_at(r, 32),
                    u32_at(r, 40),
                    u32_at(r, 52),
                    u16_at(r, 56) as usize,
                    u16_at(r, 58) as usize,
                    60usize,
                )
            }
            3 => {
                if r.len() < 76 {
                    continue;
                }
                // FILE_ID_128: low-64 em 8..16 / 24..32; high-64 em 16..24 / 32..40.
                // NTFS padrão guarda o FRN de 64 bits na metade baixa e 0 na metade alta;
                // IDs não representáveis em 64 bits são ignorados sem perder o cursor.
                let frn_hi = u64_at(r, 16);
                let parent_hi = u64_at(r, 32);
                if frn_hi != 0 || parent_hi != 0 {
                    continue;
                }
                (
                    u64_at(r, 8),
                    u64_at(r, 24),
                    u64_at(r, 48),
                    u32_at(r, 56),
                    u32_at(r, 68),
                    u16_at(r, 72) as usize,
                    u16_at(r, 74) as usize,
                    76usize,
                )
            }
            _ => continue,
        };

        if no < min_hdr || no + nl > r.len() {
            continue;
        }
        let frn_idx = frn & 0x0000_FFFF_FFFF_FFFF;
        let parent_idx = parent_frn & 0x0000_FFFF_FFFF_FFFF;
        if frn_idx < 24 || frn_idx >= (1u64 << 28) || parent_idx >= (1u64 << 28) {
            continue;
        }
        let idx = frn_idx as u32;
        let parent = parent_idx as u32;

        if idx as usize >= v.entries.len() {
            if idx as usize >= v.entries.capacity() {
                v.entries.reserve_exact(idx as usize + 1 - v.entries.len() + 4096);
            }
            v.entries.resize(idx as usize + 1, Entry::default());
            if !v.masks.is_empty() {
                v.masks.resize(idx as usize + 1, 0);
            }
        }
        let was = v.entries[idx as usize].flags & USED != 0;
        if reason & R_DELETE != 0 {
            if reason & R_CLOSE != 0 && was {
                let was_dir = (v.entries[idx as usize].flags & DIR != 0) || (attr & 0x10 != 0);
                v.entries[idx as usize].flags = 0;
                if let Some(m) = v.masks.get_mut(idx as usize) {
                    *m = 0;
                }
                v.garbage += v.entries[idx as usize].name_len as usize;
                v.files = v.files.saturating_sub(1);
                refresh.remove(&idx);
                if was_dir {
                    prune_st.deleted_dirs.insert(idx);
                }
                changed = true;
            }
            continue;
        }
        if reason & R_RENAME_OLD != 0 && reason & R_RENAME_NEW == 0 {
            continue;
        }
        let name = mft::decode_utf16le_buf(&r[no..no + nl], &mut name_stack, &mut name_heap);
        let dir = attr & 0x10 != 0;
        let e = v.entries[idx as usize];
        if !was || e.parent != parent || v.name(idx) != name {
            v.set_name(idx, name);
            let e = &mut v.entries[idx as usize];
            e.parent = parent;
            e.flags = USED | if dir { DIR } else { 0 };
            prune_st.deleted_dirs.remove(&idx);
            if !was {
                e.size = 0;
                e.mtime = mft::unix_secs(ts);
                v.files += 1;
            }
            if parent != v.root && !v.live_entry(parent) {
                prune_st.orphan_check = true;
            }
            changed = true;
        }
        if !dir && reason & (R_DATA | R_CREATE | R_BASIC) != 0 {
            v.entries[idx as usize].mtime = mft::unix_secs(ts);
            if reason & R_CLOSE != 0 && (attr & mft::CLOUD_ATTR_MASK) == 0 {
                refresh.insert(idx, frn);
            }
            changed = true;
        }
    }

    if changed {
        v.dirty = true;
    }
    changed
}

/// Executa a poda de subárvores órfãs em O(N) uma única vez após aplicar um lote de blocos USN.
fn finish_prune(v: &mut Vol, refresh: &mut HashMap<u32, u64>, prune_st: &UsnPruneState) -> bool {
    if prune_st.deleted_dirs.is_empty() && !prune_st.orphan_check {
        return false;
    }
    let has_orphan_child = prune_st.orphan_check
        || v.entries.iter().any(|e| e.flags & USED != 0 && prune_st.deleted_dirs.contains(&e.parent));
    if has_orphan_child && prune_live(v, refresh) > 0 {
        v.dirty = true;
        return true;
    }
    false
}

/// Aplica um bloco isolado do diário e poda órfãos imediatamente (usado em testes e lotes simples).
#[cfg(test)]
fn apply(v: &mut Vol, data: &[u8], refresh: &mut HashMap<u32, u64>) -> bool {
    let mut prune_st = UsnPruneState::default();
    let mut changed = apply_chunk(v, data, refresh, &mut prune_st);
    changed |= finish_prune(v, refresh, &prune_st);
    changed
}

/// Tamanho e data de um arquivo pelo número dele na tabela, sem precisar do caminho.
fn file_info(vol: &Handle, frn: u64) -> Option<(u64, u32)> {
    unsafe {
        let d = FILE_ID_DESCRIPTOR { dwSize: std::mem::size_of::<FILE_ID_DESCRIPTOR>() as u32, Type: FileIdType, Anonymous: FILE_ID_DESCRIPTOR_0 { FileId: frn as i64 } };
        let h = Handle(OpenFileById(vol.0, &d, FILE_READ_ATTRIBUTES.0, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, None, FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_NO_RECALL).ok()?);
        let mut bi = BY_HANDLE_FILE_INFORMATION::default();
        GetFileInformationByHandle(h.0, &mut bi).ok()?;
        let ft = ((bi.ftLastWriteTime.dwHighDateTime as u64) << 32) | bi.ftLastWriteTime.dwLowDateTime as u64;
        Some((((bi.nFileSizeHigh as u64) << 32) | bi.nFileSizeLow as u64, mft::unix_secs(ft)))
    }
}

// ---------- Gravação em disco ----------

const MAGIC_V1: &[u8; 4] = b"PRX1";
const MAGIC_V2: &[u8; 4] = b"PRX2";
const MASK_VER: u32 = 1;
const HEADER: usize = 56;

fn store_dir() -> PathBuf {
    let base = if crate::startup::is_installed() {
        crate::sys::known_folder(&windows::Win32::UI::Shell::FOLDERID_LocalAppData).join("Prisma")
    } else {
        crate::config::data_dir()
    };
    base.join("indice")
}

fn file_for(dir: &Path, letter: char) -> PathBuf {
    dir.join(format!("{letter}.idx"))
}

fn save(dir: &Path, v: &Vol) -> bool {
    // Sair do Prisma (flush) e a thread do índice podem gravar ao mesmo tempo no mesmo .tmp.
    static SAVING: Mutex<()> = Mutex::new(());
    let _one = SAVING.lock().unwrap_or_else(|e| e.into_inner());
    let _ = std::fs::create_dir_all(dir);
    let tmp = dir.join(format!("{}.tmp", v.letter));
    let ok = (|| -> std::io::Result<()> {
        let mut f = std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(&tmp)?);
        f.write_all(MAGIC_V2)?;
        f.write_all(&[v.letter as u8, v.ntfs as u8, 0, 0])?;
        f.write_all(&v.root.to_le_bytes())?;
        f.write_all(&v.serial.to_le_bytes())?;
        f.write_all(&v.journal.to_le_bytes())?;
        f.write_all(&v.next_usn.to_le_bytes())?;
        f.write_all(&v.built.to_le_bytes())?;
        f.write_all(&v.files.to_le_bytes())?;
        f.write_all(&(v.entries.len() as u32).to_le_bytes())?;
        f.write_all(&(v.names.len() as u32).to_le_bytes())?;
        f.write_all(&MASK_VER.to_le_bytes())?;
        // Entry é repr(C) sem ponteiros: os bytes dela são o formato do arquivo.
        let raw = unsafe { std::slice::from_raw_parts(v.entries.as_ptr() as *const u8, v.entries.len() * std::mem::size_of::<Entry>()) };
        f.write_all(raw)?;
        if v.masks.len() == v.entries.len() {
            let raw_masks = unsafe { std::slice::from_raw_parts(v.masks.as_ptr() as *const u8, v.masks.len() * std::mem::size_of::<u64>()) };
            f.write_all(raw_masks)?;
        } else {
            let mut tmp_masks = vec![0u64; v.entries.len()];
            for (i, e) in v.entries.iter().enumerate() {
                if e.flags & USED != 0 && e.name_len > 0 {
                    tmp_masks[i] = name_mask(v.name(i as u32));
                }
            }
            let raw_masks = unsafe { std::slice::from_raw_parts(tmp_masks.as_ptr() as *const u8, tmp_masks.len() * std::mem::size_of::<u64>()) };
            f.write_all(raw_masks)?;
        }
        f.write_all(&v.names)?;
        f.flush()?;
        Ok(())
    })()
    .is_ok();
    ok && std::fs::rename(&tmp, file_for(dir, v.letter)).is_ok()
}

fn load(dir: &Path, letter: char) -> Option<Vol> {
    use std::io::Read;
    let mut f = std::fs::File::open(file_for(dir, letter)).ok()?;
    let mut b = [0u8; HEADER];
    f.read_exact(&mut b).ok()?;
    let is_v2 = match &b[0..4] {
        m if m == MAGIC_V2 => true,
        m if m == MAGIC_V1 => false,
        _ => return None,
    };
    if b[4] != letter as u8 {
        return None;
    }
    let n = u32_at(&b, 44) as usize;
    let nl = u32_at(&b, 48) as usize;
    let es = std::mem::size_of::<Entry>();
    let root = u32_at(&b, 8);
    let entries_bytes = n.checked_mul(es)?;
    let masks_bytes = if is_v2 { n.checked_mul(std::mem::size_of::<u64>())? } else { 0 };
    let expected = (HEADER as u64)
        .checked_add(entries_bytes as u64)?
        .checked_add(masks_bytes as u64)?
        .checked_add(nl as u64)?;
    if n == 0 || f.metadata().ok()?.len() != expected || root as usize >= n {
        return None;
    }
    // Direto do arquivo para as listas, sem uma cópia inteira no meio.
    let mut entries = vec![Entry::default(); n];
    f.read_exact(unsafe { std::slice::from_raw_parts_mut(entries.as_mut_ptr() as *mut u8, entries_bytes) }).ok()?;
    let mut masks = if is_v2 {
        let mut m = vec![0u64; n];
        f.read_exact(unsafe { std::slice::from_raw_parts_mut(m.as_mut_ptr() as *mut u8, masks_bytes) }).ok()?;
        m
    } else {
        Vec::new()
    };
    let mut names = vec![0u8; nl];
    f.read_exact(&mut names).ok()?;
    let need_rebuild = !is_v2 || u32_at(&b, 52) != MASK_VER;
    if need_rebuild {
        masks.clear();
    }
    let mut v = Vol {
        letter,
        ntfs: b[5] != 0,
        entries,
        masks,
        names,
        root,
        serial: u32_at(&b, 12),
        journal: u64_at(&b, 16),
        next_usn: u64_at(&b, 24) as i64,
        built: u64_at(&b, 32),
        garbage: 0,
        dirty: need_rebuild,
        files: u32_at(&b, 40),
        live: false,
    };
    if need_rebuild {
        v.rebuild_masks();
    }
    Some(v)
}

// ---------- Estado compartilhado ----------

#[derive(Clone, Copy, PartialEq)]
pub enum State {
    /// Na fila, esperando outro disco terminar.
    Waiting,
    Reading,
    Ready,
}

#[derive(Clone)]
pub struct Drive {
    pub letter: char,
    pub state: State,
    pub files: u32,
    /// Atualiza na hora pelo diário. Sem ele, refaz a cada 15 minutos.
    pub live: bool,
    pub done: u64,
    pub total: u64,
}

struct Index {
    vols: RwLock<Vec<Vol>>,
    /// Ligado e as letras escolhidas.
    wanted: Mutex<(bool, Vec<char>)>,
    version: AtomicU64,
    progress: mft::Progress,
    building: Mutex<Option<char>>,
    building_letter: AtomicU8,
    refresh: AtomicBool,
    /// Ao desligar, apaga o índice salvo em vez de gravar.
    wipe: AtomicBool,
    thread: Mutex<Option<std::thread::Thread>>,
    /// Hora (now_secs) da última pesquisa.
    used: AtomicU64,
    /// Discos como estavam ao sair da memória; vazio quando o índice está carregado.
    asleep: Mutex<Vec<Drive>>,
}

static IX: LazyLock<Index> = LazyLock::new(|| Index {
    vols: RwLock::new(Vec::new()),
    wanted: Mutex::new((false, Vec::new())),
    version: AtomicU64::new(1),
    progress: mft::Progress::default(),
    building: Mutex::new(None),
    building_letter: AtomicU8::new(0),
    refresh: AtomicBool::new(false),
    wipe: AtomicBool::new(false),
    thread: Mutex::new(None),
    used: AtomicU64::new(0),
    asleep: Mutex::new(Vec::new()),
});

/// Snapshot leve e cacheado por versão do estado do índice para pintura a 60–240 Hz sem clonar vetores.
#[derive(Clone, Default)]
pub struct StatusSnap {
    pub drives: Vec<Drive>,
    pub memory: usize,
    pub busy: bool,
    pub all_unready: bool,
}

static STATUS_CACHE: LazyLock<RwLock<((u64, u64, u64), Arc<StatusSnap>)>> =
    LazyLock::new(|| RwLock::new(((0, 0, 0), Arc::new(StatusSnap::default()))));

/// Carimbo 100% lock-free (leituras atômicas com Acquire) que muda apenas quando o estado ou progresso altera.
pub fn progress_stamp() -> (u64, u64, u64) {
    let ver = IX.version.load(Ordering::Acquire);
    let bld = IX.building_letter.load(Ordering::Acquire);
    let (done, total) = if bld != 0 {
        (IX.progress.done.load(Ordering::Relaxed), IX.progress.total.load(Ordering::Relaxed))
    } else {
        (0, 0)
    };
    ((ver << 8) | bld as u64, done, total)
}

fn active() -> bool {
    IX.wanted.lock().unwrap().0
}

fn bump() {
    IX.version.fetch_add(1, Ordering::Release);
}

fn wake() {
    if let Some(t) = IX.thread.lock().unwrap().as_ref() {
        t.unpark();
    }
}

/// Alguém quer o índice: se saiu da memória, volta.
fn touch() {
    IX.used.store(now_secs(), Ordering::Relaxed);
    if !std::mem::take(&mut *IX.asleep.lock().unwrap()).is_empty() {
        bump();
        wake();
    }
}

/// Liga ou desliga e diz quais discos entram. Desligar libera a memória.
pub fn set(on: bool, drives: Vec<char>) {
    {
        let mut w = IX.wanted.lock().unwrap();
        if w.0 == on && w.1 == drives {
            return;
        }
        *w = (on, drives);
    }
    bump();
    touch();
    if on {
        IX.wipe.store(false, Ordering::Relaxed);
        let mut t = IX.thread.lock().unwrap();
        if t.is_none() {
            if let Ok(h) = std::thread::Builder::new().name("indice".into()).spawn(run) {
                *t = Some(h.thread().clone());
            }
        }
    } else {
        IX.progress.cancel.store(true, Ordering::Relaxed);
    }
    wake();
}

/// Desliga e apaga o índice salvo.
pub fn turn_off() {
    IX.wipe.store(true, Ordering::Relaxed);
    set(false, Vec::new());
}

/// Lê todos os discos de novo.
pub fn refresh() {
    IX.refresh.store(true, Ordering::Relaxed);
    touch();
    wake();
}

/// Grava o que mudou. Chamado ao sair do Prisma.
pub fn flush() {
    for v in IX.vols.read().unwrap().iter() {
        if v.dirty {
            save(&store_dir(), v);
        }
    }
}

pub fn version() -> u64 {
    IX.version.load(Ordering::Relaxed)
}

#[cfg(debug_assertions)]
pub fn memory() -> usize {
    IX.vols.read().unwrap().iter().map(|v| v.memory()).sum()
}

fn build_status_snap() -> StatusSnap {
    let (on, wanted) = IX.wanted.lock().unwrap().clone();
    if !on {
        return StatusSnap { drives: Vec::new(), memory: 0, busy: false, all_unready: true };
    }
    let asleep = IX.asleep.lock().unwrap().clone();
    if !asleep.is_empty() {
        let busy = asleep.iter().any(|d| d.state != State::Ready);
        let all_unready = asleep.iter().all(|d| d.state != State::Ready);
        return StatusSnap { drives: asleep, memory: 0, busy, all_unready };
    }
    let vols = IX.vols.read().unwrap();
    let mem = vols.iter().map(|v| v.memory()).sum();
    let building = *IX.building.lock().unwrap();
    let drives: Vec<Drive> = wanted
        .iter()
        .map(|&l| match vols.iter().find(|v| v.letter == l) {
            Some(v) => Drive { letter: l, state: State::Ready, files: v.files, live: v.live, done: 0, total: 0 },
            None if building == Some(l) => Drive {
                letter: l,
                state: State::Reading,
                files: 0,
                live: false,
                done: IX.progress.done.load(Ordering::Relaxed),
                total: IX.progress.total.load(Ordering::Relaxed),
            },
            None => Drive { letter: l, state: State::Waiting, files: 0, live: false, done: 0, total: 0 },
        })
        .collect();
    let busy = drives.is_empty() || drives.iter().any(|d| d.state != State::Ready);
    let all_unready = drives.iter().all(|d| d.state != State::Ready);
    StatusSnap { drives, memory: mem, busy, all_unready }
}

/// Snapshot versionado de estado + memória, evitando clonar `wanted`/`asleep` em quadros de pintura repetidos.
pub fn status_snapshot() -> Arc<StatusSnap> {
    let stamp = progress_stamp();
    {
        let cache = STATUS_CACHE.read().unwrap_or_else(|e| e.into_inner());
        if cache.0 == stamp {
            return cache.1.clone();
        }
    }
    let snap = Arc::new(build_status_snap());
    let mut cache = STATUS_CACHE.write().unwrap_or_else(|e| e.into_inner());
    cache.0 = stamp;
    cache.1 = snap.clone();
    snap
}

pub fn status() -> Vec<Drive> {
    status_snapshot().drives.clone()
}

fn present(letter: char) -> bool {
    let mask = unsafe { GetLogicalDrives() };
    let i = (letter as u8).wrapping_sub(b'A');
    i < 26 && mask & (1 << i) != 0
}

/// Lê o disco inteiro. Com administrador e NTFS, pela tabela; senão, pasta por pasta.
fn build(letter: char) -> Option<Vol> {
    let (serial, ntfs) = volume_info(letter)?;
    let p = &IX.progress;
    p.done.store(0, Ordering::Relaxed);
    p.total.store(0, Ordering::Relaxed);
    p.cancel.store(false, Ordering::Relaxed);
    *IX.building.lock().unwrap() = Some(letter);
    IX.building_letter.store(letter as u8, Ordering::Release);
    bump();
    let mut out = None;
    if ntfs && crate::startup::is_elevated() {
        // O diário antes da tabela: o que mudar durante a leitura chega pela próxima volta.
        let j = open_volume(letter).and_then(|h| query_journal(&h)).unwrap_or((0, 0));
        if let Some(t) = mft::read_table(letter, p, true) {
            out = Some(from_table(letter, t, serial, j.0, j.1));
        }
    }
    if out.is_none() && !p.cancel.load(Ordering::Relaxed) {
        out = walk(letter, serial, p);
    }
    *IX.building.lock().unwrap() = None;
    IX.building_letter.store(0, Ordering::Release);
    bump();
    out
}

/// Índice salvo, conferido e posto em dia pelo diário. Nada disso serve: None.
fn restore(letter: char) -> Option<Vol> {
    let mut v = load(&store_dir(), letter)?;
    let (serial, _) = volume_info(letter)?;
    if v.serial != serial {
        return None;
    }
    v.tidy();
    if v.ntfs && crate::startup::is_elevated() {
        let h = open_volume(letter)?;
        let (id, _) = query_journal(&h)?;
        if id != v.journal || id == 0 {
            return None;
        }
        let mut refresh = HashMap::new();
        let mut prune_st = UsnPruneState::default();
        let (journal, from) = (v.journal, v.next_usn);
        let next = read_journal(&h, journal, from, |d| {
            apply_chunk(&mut v, d, &mut refresh, &mut prune_st);
        });
        v.next_usn = next.ok()?;
        finish_prune(&mut v, &mut refresh, &prune_st);
        for (idx, frn) in refresh.into_iter().take(REFRESH_MAX * 4) {
            if let Some((size, mtime)) = file_info(&h, frn) {
                let e = &mut v.entries[idx as usize];
                e.size = size;
                e.mtime = mtime;
            }
        }
        v.live = true;
        v.dirty = true;
    }
    Some(v)
}

fn insert(v: Vol) {
    let mut vols = IX.vols.write().unwrap();
    vols.retain(|x| x.letter != v.letter);
    vols.push(v);
    vols.sort_by_key(|x| x.letter);
    drop(vols);
    bump();
}

/// Uma volta do diário em cada disco NTFS.
fn poll() {
    let list: Vec<(char, u64, i64)> = IX.vols.read().unwrap().iter().filter(|v| v.live).map(|v| (v.letter, v.journal, v.next_usn)).collect();
    for (letter, journal, from) in list {
        let Some(h) = open_volume(letter) else { continue };
        let mut refresh = HashMap::new();
        let mut prune_st = UsnPruneState::default();
        let mut changed = false;
        // A trava de escrita só por bloco: a pesquisa não espera o diário inteiro de uma vez.
        let next = read_journal(&h, journal, from, |d| {
            if let Some(v) = IX.vols.write().unwrap().iter_mut().find(|v| v.letter == letter) {
                changed |= apply_chunk(v, d, &mut refresh, &mut prune_st);
            }
        });
        {
            let mut vols = IX.vols.write().unwrap();
            let Some(v) = vols.iter_mut().find(|v| v.letter == letter) else { continue };
            changed |= finish_prune(v, &mut refresh, &prune_st);
            match next {
                Ok(n) => {
                    if n != v.next_usn {
                        v.next_usn = n;
                        v.dirty = true;
                    }
                }
                // O diário esqueceu o que faltava: a tabela é lida de novo.
                Err(()) => {
                    v.live = false;
                    v.built = 0;
                    changed = true;
                }
            }
        }
        if refresh.is_empty() {
            if changed {
                bump();
            }
            continue;
        }
        let got: Vec<(u32, u64, u32)> =
            refresh.into_iter().take(REFRESH_MAX).filter_map(|(idx, frn)| file_info(&h, frn).map(|(s, m)| (idx, s, m))).collect();
        let mut vols = IX.vols.write().unwrap();
        if let Some(v) = vols.iter_mut().find(|v| v.letter == letter) {
            for (idx, size, mtime) in got {
                if let Some(e) = v.entries.get_mut(idx as usize) {
                    e.size = size;
                    e.mtime = mtime;
                }
            }
        }
        drop(vols);
        bump();
    }
}

/// Só a thread do índice escreve em `vols`: gravar com a trava de leitura deixa a pesquisa rodar
/// e nada muda entre gravar e marcar como gravado.
fn save_dirty() {
    for v in IX.vols.write().unwrap().iter_mut().filter(|v| v.dirty) {
        v.tidy();
    }
    let dir = store_dir();
    let saved: Vec<char> = IX.vols.read().unwrap().iter().filter(|v| v.dirty && save(&dir, v)).map(|v| v.letter).collect();
    for v in IX.vols.write().unwrap().iter_mut().filter(|v| saved.contains(&v.letter)) {
        v.dirty = false;
    }
}

fn run() {
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
    let mut last_poll = Instant::now();
    let mut last_save = Instant::now();
    // Leitor de cartão sem cartão também tem letra: não insiste nele a cada volta.
    let mut failed: HashMap<char, Instant> = HashMap::new();
    // Desde quando o índice está fora da memória por falta de pesquisa.
    let mut slept: Option<Instant> = None;
    loop {
        std::thread::park_timeout(Duration::from_millis(500));
        let (on, wanted) = IX.wanted.lock().unwrap().clone();
        if !on {
            slept = None;
            if IX.wipe.swap(false, Ordering::Relaxed) {
                IX.vols.write().unwrap().clear();
                if let Ok(rd) = std::fs::read_dir(store_dir()) {
                    for e in rd.flatten() {
                        if e.path().extension().is_some_and(|x| x == "idx" || x == "tmp") {
                            let _ = std::fs::remove_file(e.path());
                        }
                    }
                }
                bump();
            } else if !IX.vols.read().unwrap().is_empty() {
                save_dirty();
                IX.vols.write().unwrap().clear();
                bump();
            }
            continue;
        }
        let idle = now_secs().saturating_sub(IX.used.load(Ordering::Relaxed)) >= IDLE.as_secs();
        if let Some(t) = slept {
            // Sem pesquisa, só volta para pôr o diário em dia antes que ele esqueça o que mudou.
            if idle && t.elapsed() < SAVE_EVERY {
                continue;
            }
            slept = None;
            IX.asleep.lock().unwrap().clear();
            bump();
        }
        // Disco tirado da lista: sai da memória e do disco. Disco que sumiu: só da memória.
        let gone: Vec<(char, bool)> =
            IX.vols.read().unwrap().iter().filter(|v| !wanted.contains(&v.letter) || !present(v.letter)).map(|v| (v.letter, wanted.contains(&v.letter))).collect();
        for (l, keep) in gone {
            let mut vols = IX.vols.write().unwrap();
            if let Some(i) = vols.iter().position(|v| v.letter == l) {
                let v = vols.remove(i);
                if keep && v.dirty {
                    save(&store_dir(), &v);
                } else if !keep {
                    let _ = std::fs::remove_file(file_for(&store_dir(), l));
                }
            }
            drop(vols);
            bump();
        }
        if IX.refresh.swap(false, Ordering::Relaxed) {
            for v in IX.vols.write().unwrap().iter_mut() {
                v.built = 0;
                v.live = false;
            }
            bump();
        }
        // Um disco por volta, para os outros continuarem em dia.
        let have: Vec<char> = IX.vols.read().unwrap().iter().map(|v| v.letter).collect();
        let retry = |l: &char| failed.get(l).is_none_or(|t| t.elapsed() > Duration::from_secs(60));
        if let Some(&l) = wanted.iter().find(|l| !have.contains(l) && present(**l) && retry(l)) {
            // Só o que foi lido do zero é gravado já; o restaurado espera a próxima gravação.
            let v = restore(l).map(|v| (v, false)).or_else(|| build(l).map(|v| (v, true)));
            match v {
                Some((v, fresh)) => {
                    insert(v);
                    if fresh {
                        save_dirty();
                    }
                }
                None => {
                    failed.insert(l, Instant::now());
                }
            }
            continue;
        }
        if idle {
            save_dirty();
            let snap = status();
            IX.vols.write().unwrap().clear();
            *IX.asleep.lock().unwrap() = snap;
            slept = Some(Instant::now());
            last_save = Instant::now();
            bump();
            continue;
        }
        if last_poll.elapsed() >= POLL {
            poll();
            last_poll = Instant::now();
        }
        // Sem o diário: lê de novo quando ficar velho.
        let stale = IX.vols.read().unwrap().iter().find(|v| !v.live && now_secs().saturating_sub(v.built) >= RESCAN.as_secs()).map(|v| v.letter);
        if let Some(l) = stale {
            if let Some(v) = build(l) {
                insert(v);
                save_dirty();
            } else {
                // Não deu para ler agora: tenta de novo depois do intervalo.
                if let Some(v) = IX.vols.write().unwrap().iter_mut().find(|v| v.letter == l) {
                    v.built = now_secs();
                }
            }
            continue;
        }
        if last_save.elapsed() >= SAVE_EVERY {
            save_dirty();
            last_save = Instant::now();
        }
    }
}

// ---------- Pesquisa ----------

#[inline]
fn fold_ch(c: char) -> Option<&'static str> {
    Some(match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => "a",
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => "c",
        'ď' | 'đ' => "d",
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => "e",
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => "g",
        'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => "i",
        'ł' | 'ĺ' | 'ľ' => "l",
        'ñ' | 'ń' | 'ņ' | 'ň' => "n",
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => "o",
        'ŕ' | 'ř' => "r",
        'ś' | 'ŝ' | 'ş' | 'š' => "s",
        'ţ' | 'ť' => "t",
        'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => "u",
        'ý' | 'ÿ' => "y",
        'ź' | 'ż' | 'ž' => "z",
        'ß' => "ss",
        'æ' => "ae",
        'œ' => "oe",
        _ => return None,
    })
}

/// Minúsculas e sem acento, para "relatorio" achar "Relatório".
pub fn fold(s: &str, out: &mut Vec<u8>) {
    for ch in s.chars() {
        if ch.is_ascii() {
            out.push((ch as u8).to_ascii_lowercase());
            continue;
        }
        for c in ch.to_lowercase() {
            if let Some(plain) = fold_ch(c) {
                out.extend_from_slice(plain.as_bytes());
            } else {
                let mut b = [0u8; 4];
                out.extend_from_slice(c.encode_utf8(&mut b).as_bytes());
            }
        }
    }
}

/// Iterador zero-alloc que produz exatamente os mesmos bytes de [`fold`].
struct FoldBytes<'a> {
    chars: std::str::Chars<'a>,
    buf: [u8; 16],
    pos: u8,
    len: u8,
}

impl<'a> FoldBytes<'a> {
    #[inline]
    fn new(s: &'a str) -> Self {
        Self { chars: s.chars(), buf: [0u8; 16], pos: 0, len: 0 }
    }
}

impl Iterator for FoldBytes<'_> {
    type Item = u8;

    #[inline]
    fn next(&mut self) -> Option<u8> {
        if self.pos < self.len {
            let b = self.buf[self.pos as usize];
            self.pos += 1;
            return Some(b);
        }
        let ch = self.chars.next()?;
        if ch.is_ascii() {
            return Some((ch as u8).to_ascii_lowercase());
        }
        self.pos = 0;
        self.len = 0;
        let mut tmp = [0u8; 4];
        for c in ch.to_lowercase() {
            let bytes = if let Some(plain) = fold_ch(c) {
                plain.as_bytes()
            } else {
                c.encode_utf8(&mut tmp).as_bytes()
            };
            let end = self.len as usize + bytes.len();
            if end <= self.buf.len() {
                self.buf[self.len as usize..end].copy_from_slice(bytes);
                self.len = end as u8;
            }
        }
        if self.len == 0 {
            return None;
        }
        let b = self.buf[0];
        self.pos = 1;
        Some(b)
    }
}

/// Compara dois nomes diretamente na arena sem alocar `Vec<u8>`, equivalente a comparar seus bytes dobrados.
#[inline]
fn cmp_folded_str(a: &str, b: &str) -> std::cmp::Ordering {
    if a.is_ascii() && b.is_ascii() {
        for (&x, &y) in a.as_bytes().iter().zip(b.as_bytes()) {
            let ord = x.to_ascii_lowercase().cmp(&y.to_ascii_lowercase());
            if ord != std::cmp::Ordering::Equal {
                return ord;
            }
        }
        return a.len().cmp(&b.len());
    }
    FoldBytes::new(a).cmp(FoldBytes::new(b))
}

#[inline]
fn byte_bit(b: u8) -> u64 {
    match b {
        b'a'..=b'z' => 1u64 << (b - b'a'),
        b'0'..=b'9' => 1u64 << (26 + (b - b'0')),
        b'.' => 1u64 << 36,
        b'_' => 1u64 << 37,
        b'-' => 1u64 << 38,
        b' ' => 1u64 << 39,
        b'(' => 1u64 << 40,
        b')' => 1u64 << 41,
        b'[' => 1u64 << 42,
        b']' => 1u64 << 43,
        _ => 1u64 << 44,
    }
}

#[inline]
fn bigram_bit(a: u8, b: u8) -> u64 {
    let h = ((a as u32).wrapping_mul(31) ^ (b as u32)) % 19;
    1u64 << (45 + h)
}

/// Máscara de presença de 64 bits (unigramas + filtro bloom de bigramas de 19 bits):
/// `a..=z` -> bits `0..25`, `0..=9` -> bits `26..35`, pontuação -> `36..44`, bigramas -> `45..63`.
pub(crate) fn name_mask(s: &str) -> u64 {
    let mut m = 0u64;
    let mut prev = 0u8;
    let mut has_prev = false;
    if s.is_ascii() {
        for b in s.bytes() {
            let lb = b.to_ascii_lowercase();
            m |= byte_bit(lb);
            if has_prev {
                m |= bigram_bit(prev, lb);
            }
            prev = lb;
            has_prev = true;
        }
        return m;
    }
    for lb in FoldBytes::new(s) {
        m |= byte_bit(lb);
        if has_prev {
            m |= bigram_bit(prev, lb);
        }
        prev = lb;
        has_prev = true;
    }
    m
}

fn mask_bytes(b: &[u8]) -> u64 {
    let mut m = 0u64;
    let mut prev = 0u8;
    let mut has_prev = false;
    for &x in b {
        m |= byte_bit(x);
        if has_prev {
            m |= bigram_bit(prev, x);
        }
        prev = x;
        has_prev = true;
    }
    m
}

fn glob_mask(b: &[u8]) -> u64 {
    let mut m = 0u64;
    let mut prev = 0u8;
    let mut has_prev = false;
    for &x in b {
        if x == b'*' || x == b'?' {
            has_prev = false;
            continue;
        }
        m |= byte_bit(x);
        if has_prev {
            m |= bigram_bit(prev, x);
        }
        prev = x;
        has_prev = true;
    }
    m
}

fn has_ascii_ci(h: &[u8], n: &[u8]) -> bool {
    if n.is_empty() {
        return true;
    }
    if n.len() > h.len() {
        return false;
    }
    let f = n[0];
    (0..=h.len() - n.len()).any(|i| h[i].to_ascii_lowercase() == f && h[i..i + n.len()].iter().zip(n).all(|(a, b)| a.to_ascii_lowercase() == *b))
}

fn has(h: &[u8], n: &[u8]) -> bool {
    n.is_empty() || (n.len() <= h.len() && h.windows(n.len()).any(|w| w == n))
}

/// `*` vale qualquer trecho e `?` um caractere, no nome inteiro.
fn glob(p: &[u8], s: &[u8]) -> bool {
    let (mut pi, mut si) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while si < s.len() {
        if pi < p.len() && (p[pi] == b'?' || p[pi] == s[si]) {
            pi += 1;
            si += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star = Some(pi);
            mark = si;
            pi += 1;
        } else if let Some(sp) = star {
            pi = sp + 1;
            mark += 1;
            si = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Name,
    Glob,
    Path,
    /// Glob com barra: vale para o caminho inteiro.
    PathGlob,
}

struct Term {
    not: bool,
    kind: Kind,
    text: Vec<u8>,
    /// Alternativas OR separadas por `|` (vazio para termo simples).
    alts: Vec<(Kind, Vec<u8>)>,
}

struct ExtFilter {
    not: bool,
    exts: Vec<Vec<u8>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SizeFilter {
    not: bool,
    min: Option<u64>,
    max: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DateFilter {
    not: bool,
    min: Option<u32>,
    max: Option<u32>,
}

#[derive(Default)]
struct Query {
    terms: Vec<Term>,
    exts: Vec<Vec<u8>>,
    ext_groups: Vec<ExtFilter>,
    sizes: Vec<SizeFilter>,
    dates: Vec<DateFilter>,
    req_mask: u64,
    /// 1: só arquivos. 2: só pastas.
    only: u8,
    /// Agrupa candidatos duplicados com mesmo `(size > 0, folded_name)`.
    dupes: bool,
}

fn category_exts(cat: &str) -> Option<&'static [&'static str]> {
    let mut folded = Vec::new();
    fold(cat.trim(), &mut folded);
    match std::str::from_utf8(&folded).ok()? {
        "video" | "videos" => Some(&["mp4", "mkv", "avi", "mov", "wmv", "webm", "flv", "m4v", "mpg", "mpeg", "ts", "m2ts", "3gp", "ogv"]),
        "imagem" | "imagens" | "image" | "images" | "img" | "foto" | "fotos" => {
            Some(&["png", "jpg", "jpeg", "webp", "gif", "bmp", "svg", "ico", "tif", "tiff", "heic", "heif", "avif", "psd", "raw", "cr2", "nef", "dds", "tga"])
        }
        "audio" | "som" | "musica" | "musicas" => Some(&["mp3", "wav", "flac", "ogg", "opus", "aac", "m4a", "wma", "aiff", "mid", "midi"]),
        "doc" | "docs" | "documento" | "documentos" | "document" | "documents" => {
            Some(&["pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt", "ods", "odp", "rtf", "txt", "md", "csv", "epub"])
        }
        "codigo" | "code" | "dev" | "src" => Some(&[
            "rs", "c", "h", "cpp", "hpp", "cc", "cxx", "cs", "java", "kt", "py", "js", "jsx", "ts", "tsx", "go", "rb", "php", "swift", "lua", "sh", "ps1", "bat", "cmd", "sql",
            "html", "css", "scss", "json", "toml", "yaml", "yml", "xml", "ini", "zig",
        ]),
        "compactado" | "compactados" | "archive" | "archives" | "zip" => {
            Some(&["zip", "7z", "rar", "tar", "gz", "bz2", "xz", "zst", "tgz", "iso", "cab", "img"])
        }
        "exe" | "app" | "apps" | "programa" | "programas" => Some(&["exe", "msi", "msix", "appx", "bat", "cmd", "com", "scr", "lnk", "ps1"]),
        _ => None,
    }
}

fn compute_local_utc_offset() -> i64 {
    let now = now_secs();
    let ft = (now + 11_644_473_600) * 10_000_000;
    let utc = FILETIME { dwLowDateTime: ft as u32, dwHighDateTime: (ft >> 32) as u32 };
    let mut loc = FILETIME::default();
    if unsafe { FileTimeToLocalFileTime(&utc, &mut loc) }.is_err() {
        return 0;
    }
    let l = ((loc.dwHighDateTime as u64) << 32) | loc.dwLowDateTime as u64;
    (l as i64 - ft as i64) / 10_000_000
}

/// Deslocamento do fuso local em segundos, cacheado por janela atômica de 60 s (zero syscalls por quadro).
pub(crate) fn cached_local_utc_offset() -> i64 {
    static TZ_EPOCH: LazyLock<Instant> = LazyLock::new(Instant::now);
    static TZ_OFFSET_SECS: AtomicI64 = AtomicI64::new(0);
    static TZ_CACHED_MS: AtomicU64 = AtomicU64::new(0);
    let now_ms = TZ_EPOCH.elapsed().as_millis() as u64 + 1;
    let prev_ms = TZ_CACHED_MS.load(Ordering::Acquire);
    if prev_ms != 0 && now_ms.saturating_sub(prev_ms) < 60_000 {
        return TZ_OFFSET_SECS.load(Ordering::Relaxed);
    }
    let off = compute_local_utc_offset();
    TZ_OFFSET_SECS.store(off, Ordering::Relaxed);
    TZ_CACHED_MS.store(now_ms, Ordering::Release);
    off
}

fn local_utc_offset() -> i64 {
    cached_local_utc_offset()
}

fn parse_size_bytes(raw: &str) -> Option<u64> {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }
    let num_end = s
        .bytes()
        .position(|b| !(b.is_ascii_digit() || b == b'.' || b == b','))
        .unwrap_or(s.len());
    if num_end == 0 {
        return None;
    }
    let num_str = s[..num_end].replace(',', ".");
    let val: f64 = num_str.parse().ok()?;
    if !val.is_finite() || val < 0.0 {
        return None;
    }
    let mult: f64 = match s[num_end..].trim() {
        "" | "b" => 1.0,
        "k" | "kb" | "kib" => 1024.0,
        "m" | "mb" | "mib" => (1u64 << 20) as f64,
        "g" | "gb" | "gib" => (1u64 << 30) as f64,
        "t" | "tb" | "tib" => (1u64 << 40) as f64,
        _ => return None,
    };
    let prod = val * mult;
    if prod >= u64::MAX as f64 {
        Some(u64::MAX)
    } else {
        Some(prod.round() as u64)
    }
}

fn parse_size_filter(raw: &str, not: bool) -> Option<SizeFilter> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Some((lo, hi)) = s.split_once("..") {
        let min = if lo.trim().is_empty() { None } else { Some(parse_size_bytes(lo)?) };
        let max = if hi.trim().is_empty() { None } else { Some(parse_size_bytes(hi)?) };
        if min.is_none() && max.is_none() {
            return None;
        }
        return Some(SizeFilter { not, min, max });
    }
    if let Some(r) = s.strip_prefix(">=") {
        return Some(SizeFilter { not, min: Some(parse_size_bytes(r)?), max: None });
    }
    if let Some(r) = s.strip_prefix('>') {
        let v = parse_size_bytes(r)?;
        return Some(SizeFilter { not, min: Some(v.saturating_add(1)), max: None });
    }
    if let Some(r) = s.strip_prefix("<=") {
        return Some(SizeFilter { not, min: None, max: Some(parse_size_bytes(r)?) });
    }
    if let Some(r) = s.strip_prefix('<') {
        let v = parse_size_bytes(r)?;
        return if v == 0 {
            Some(SizeFilter { not, min: Some(1), max: Some(0) })
        } else {
            Some(SizeFilter { not, min: None, max: Some(v - 1) })
        };
    }
    let r = s.strip_prefix('=').unwrap_or(s);
    let v = parse_size_bytes(r)?;
    Some(SizeFilter { not, min: Some(v), max: Some(v) })
}

fn is_leap_year(y: i32) -> bool {
    (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0)
}

fn days_in_month(y: i32, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => if is_leap_year(y) { 29 } else { 28 },
        _ => 0,
    }
}

fn civil_to_unix(y: i32, m: u32, d: u32) -> Option<i64> {
    if !(1970..=2100).contains(&y) || !(1..=12).contains(&m) {
        return None;
    }
    let dim = days_in_month(y, m);
    if d == 0 || d > dim {
        return None;
    }
    let yy = y - i32::from(m <= 2);
    let era = yy.div_euclid(400);
    let yoe = (yy - era * 400) as u32;
    let mm = m as i32 + if m > 2 { -3 } else { 9 };
    let doy = (153 * mm as u32 + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era as i64 * 146_097 + doe as i64 - 719_468;
    Some(days * 86_400)
}

fn parse_calendar_bounds(spec: &str, local_off: i64) -> Option<(u32, u32)> {
    let parts: Vec<&str> = spec.trim().split('-').collect();
    let (start_local, end_local) = match parts.as_slice() {
        [ys] if ys.len() == 4 => {
            let y: i32 = ys.parse().ok()?;
            let s = civil_to_unix(y, 1, 1)?;
            let e = civil_to_unix(y, 12, 31)? + 86_399;
            (s, e)
        }
        [ys, ms] if ys.len() == 4 && (1..=2).contains(&ms.len()) => {
            let y: i32 = ys.parse().ok()?;
            let m: u32 = ms.parse().ok()?;
            let s = civil_to_unix(y, m, 1)?;
            let e = civil_to_unix(y, m, days_in_month(y, m))? + 86_399;
            (s, e)
        }
        [ys, ms, ds] if ys.len() == 4 && (1..=2).contains(&ms.len()) && (1..=2).contains(&ds.len()) => {
            let y: i32 = ys.parse().ok()?;
            let m: u32 = ms.parse().ok()?;
            let d: u32 = ds.parse().ok()?;
            let s = civil_to_unix(y, m, d)?;
            (s, s + 86_399)
        }
        _ => return None,
    };
    let s = (start_local - local_off).clamp(0, u32::MAX as i64) as u32;
    let e = (end_local - local_off).clamp(0, u32::MAX as i64) as u32;
    Some((s, e))
}

fn parse_rel_duration(spec: &str) -> Option<u64> {
    if spec.len() < 2 {
        return None;
    }
    let unit = *spec.as_bytes().last()?;
    let n: u64 = spec[..spec.len() - 1].parse().ok()?;
    let mult = match unit {
        b'm' => 60,
        b'h' => 3600,
        b'd' => 86_400,
        b'w' => 7 * 86_400,
        _ => return None,
    };
    Some(n.saturating_mul(mult))
}

fn parse_date_filter(raw: &str, not: bool, now: u64, local_off: i64) -> Option<DateFilter> {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }
    let local_now = now as i64 + local_off;
    let local_day = local_now.div_euclid(86_400) * 86_400;
    let today_start = (local_day - local_off).clamp(0, u32::MAX as i64) as u32;
    let yesterday_start = (local_day - 86_400 - local_off).clamp(0, u32::MAX as i64) as u32;

    if matches!(s.as_str(), "today" | "hoje") {
        return Some(DateFilter { not, min: Some(today_start), max: None });
    }
    if matches!(s.as_str(), "yesterday" | "ontem") {
        return Some(DateFilter { not, min: Some(yesterday_start), max: Some(today_start.saturating_sub(1)) });
    }
    if let Some((lo, hi)) = s.split_once("..") {
        let min = if lo.trim().is_empty() { None } else { Some(parse_calendar_bounds(lo, local_off)?.0) };
        let max = if hi.trim().is_empty() { None } else { Some(parse_calendar_bounds(hi, local_off)?.1) };
        if min.is_none() && max.is_none() {
            return None;
        }
        return Some(DateFilter { not, min, max });
    }
    let (op, body) = if let Some(r) = s.strip_prefix(">=") {
        (">=", r)
    } else if let Some(r) = s.strip_prefix('>') {
        (">", r)
    } else if let Some(r) = s.strip_prefix("<=") {
        ("<=", r)
    } else if let Some(r) = s.strip_prefix('<') {
        ("<", r)
    } else if let Some(r) = s.strip_prefix('=') {
        ("=", r)
    } else {
        ("", s.as_str())
    };
    if let Some(secs) = parse_rel_duration(body) {
        let cutoff = now.saturating_sub(secs).min(u32::MAX as u64) as u32;
        return match op {
            ">" | ">=" => Some(DateFilter { not, min: None, max: Some(cutoff) }),
            _ => Some(DateFilter { not, min: Some(cutoff), max: None }),
        };
    }
    let (start, end) = parse_calendar_bounds(body, local_off)?;
    match op {
        ">" => Some(DateFilter { not, min: Some(end.saturating_add(1)), max: None }),
        ">=" => Some(DateFilter { not, min: Some(start), max: None }),
        "<" => {
            if start == 0 {
                Some(DateFilter { not, min: Some(1), max: Some(0) })
            } else {
                Some(DateFilter { not, min: None, max: Some(start - 1) })
            }
        }
        "<=" => Some(DateFilter { not, min: None, max: Some(end) }),
        _ => Some(DateFilter { not, min: Some(start), max: Some(end) }),
    }
}

fn parse_term_atom(raw: &str) -> (Kind, Vec<u8>) {
    let mut text = Vec::new();
    fold(&raw.replace('/', "\\"), &mut text);
    let wild = text.contains(&b'*') || text.contains(&b'?');
    let kind = match (wild, text.contains(&b'\\')) {
        (true, false) => Kind::Glob,
        (true, true) => {
            // Sem a letra do disco, o padrão casa com o fim do caminho: `downloads\*.pdf`.
            if text.get(1) != Some(&b':') {
                if text.first() != Some(&b'\\') {
                    text.insert(0, b'\\');
                }
                text.insert(0, b'*');
            }
            Kind::PathGlob
        }
        (false, true) => Kind::Path,
        (false, false) => Kind::Name,
    };
    (kind, text)
}

#[inline]
fn atom_mask(kind: Kind, text: &[u8]) -> u64 {
    match kind {
        Kind::Name => mask_bytes(text),
        Kind::Glob => glob_mask(text),
        Kind::Path | Kind::PathGlob => 0,
    }
}

/// Retira prefixo ASCII sem distinguir caixa diretamente de `s` (evita pânico UTF-8 quando `to_lowercase` muda bytes).
#[inline]
fn strip_ascii_prefix<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    s.get(..prefix.len()).filter(|p| p.eq_ignore_ascii_case(prefix)).map(|_| &s[prefix.len()..])
}

impl Query {
    #[cfg(test)]
    fn parse(q: &str) -> Query {
        Self::parse_at(q, now_secs(), local_utc_offset())
    }

    fn parse_at(q: &str, now: u64, local_off: i64) -> Query {
        let mut out = Query::default();
        let mut toks = Vec::new();
        let mut cur = String::new();
        let mut quoted = false;
        for c in q.chars() {
            match c {
                '"' => quoted = !quoted,
                c if c.is_whitespace() && !quoted => {
                    if !cur.is_empty() {
                        toks.push(std::mem::take(&mut cur));
                    }
                }
                c => cur.push(c),
            }
        }
        if !cur.is_empty() {
            toks.push(cur);
        }
        for t in toks {
            let (mut not, t) = match t.strip_prefix('!') {
                Some(r) => (true, r.to_string()),
                None => (false, t),
            };
            let mut rest = t.as_str();
            for (pre, only) in [("pasta:", 2u8), ("folder:", 2), ("arquivo:", 1), ("file:", 1)] {
                if let Some(after) = strip_ascii_prefix(rest, pre) {
                    out.only = only;
                    rest = after;
                }
            }
            if let Some(after) = strip_ascii_prefix(rest, "vazio:").or_else(|| strip_ascii_prefix(rest, "empty:")) {
                out.sizes.push(SizeFilter { not, min: Some(0), max: Some(0) });
                rest = after;
                not = false;
                if rest.is_empty() {
                    continue;
                }
            }
            if let Some(after) = strip_ascii_prefix(rest, "duplicados:").or_else(|| strip_ascii_prefix(rest, "dupe:")) {
                out.dupes = true;
                out.only = 1;
                rest = after;
                not = false;
                if rest.is_empty() {
                    continue;
                }
            }
            if let Some(arg) = strip_ascii_prefix(rest, "tipo:").or_else(|| strip_ascii_prefix(rest, "type:")) {
                let mut exts = Vec::new();
                for cat in arg.split([';', ',', '|']) {
                    if let Some(list) = category_exts(cat) {
                        for &e in list {
                            let eb = e.as_bytes().to_vec();
                            if !exts.contains(&eb) {
                                exts.push(eb);
                            }
                        }
                    }
                }
                if !exts.is_empty() {
                    out.ext_groups.push(ExtFilter { not, exts });
                }
                continue;
            }
            if let Some(arg) = strip_ascii_prefix(rest, "ext:") {
                let mut exts = Vec::new();
                for e in arg.split([';', ',', '|']) {
                    let mut f = Vec::new();
                    fold(e.trim_start_matches('.'), &mut f);
                    if !f.is_empty() {
                        exts.push(f);
                    }
                }
                if !exts.is_empty() {
                    if not {
                        out.ext_groups.push(ExtFilter { not: true, exts });
                    } else {
                        out.exts.extend(exts);
                    }
                }
                continue;
            }
            if let Some(arg) = strip_ascii_prefix(rest, "size:").or_else(|| strip_ascii_prefix(rest, "tamanho:")) {
                if let Some(sf) = parse_size_filter(arg, not) {
                    out.sizes.push(sf);
                }
                continue;
            }
            if let Some(arg) = strip_ascii_prefix(rest, "dm:").or_else(|| strip_ascii_prefix(rest, "data:")) {
                if let Some(df) = parse_date_filter(arg, not, now, local_off) {
                    out.dates.push(df);
                }
                continue;
            }
            if rest.is_empty() {
                continue;
            }
            if rest.contains('|') {
                let pieces: Vec<&str> = rest.split('|').filter(|p| !p.is_empty()).collect();
                if pieces.len() >= 2 {
                    let alts: Vec<(Kind, Vec<u8>)> = pieces.into_iter().map(parse_term_atom).collect();
                    if !not {
                        let inter = alts.iter().fold(u64::MAX, |acc, (k, tx)| acc & atom_mask(*k, tx));
                        out.req_mask |= inter;
                    }
                    out.terms.push(Term { not, kind: alts[0].0, text: Vec::new(), alts });
                    continue;
                }
                if let Some(&single) = pieces.first() {
                    rest = single;
                } else {
                    continue;
                }
            }
            let (kind, text) = parse_term_atom(rest);
            if !not {
                out.req_mask |= atom_mask(kind, &text);
            }
            out.terms.push(Term { not, kind, text, alts: Vec::new() });
        }
        out
    }

    fn empty(&self) -> bool {
        self.terms.is_empty()
            && self.exts.is_empty()
            && self.ext_groups.is_empty()
            && self.sizes.is_empty()
            && self.dates.is_empty()
            && !self.dupes
    }

    fn rank_term(&self) -> Option<&[u8]> {
        self.terms.iter().find(|t| !t.not && t.alts.is_empty() && t.kind == Kind::Name).map(|t| t.text.as_slice())
    }
}

/// Caminho da pasta já em minúsculas, guardado por pasta durante uma pesquisa.
fn dir_key<'m>(v: &Vol, d: u32, memo: &'m mut HashMap<u32, Vec<u8>>) -> &'m [u8] {
    if !memo.contains_key(&d) {
        let mut chain = Vec::new();
        let mut c = d;
        while c != v.root && !memo.contains_key(&c) && chain.len() < 400 {
            chain.push(c);
            c = v.entries.get(c as usize).map_or(v.root, |e| e.parent);
        }
        let mut base = match memo.get(&c) {
            Some(b) if c != v.root => b.clone(),
            _ => vec![(v.letter as u8).to_ascii_lowercase(), b':'],
        };
        if chain.is_empty() {
            memo.insert(d, base);
        } else {
            for &x in chain.iter().rev() {
                base.push(b'\\');
                fold(v.name(x), &mut base);
                memo.insert(x, base.clone());
            }
        }
    }
    &memo[&d]
}

struct Scratch {
    folded: Vec<u8>,
    path: Vec<u8>,
    memo: HashMap<u32, Vec<u8>>,
    depth_memo: HashMap<u32, u8>,
}

impl Scratch {
    fn new() -> Self {
        Self { folded: Vec::new(), path: Vec::new(), memo: HashMap::new(), depth_memo: HashMap::new() }
    }
}

/// Profundidade da pasta em relação à raiz do volume (memoizada por pasta durante a busca).
fn dir_depth(v: &Vol, d: u32, memo: &mut HashMap<u32, u8>) -> u8 {
    if d == v.root {
        return 0;
    }
    if let Some(&dep) = memo.get(&d) {
        return dep;
    }
    let mut chain = Vec::new();
    let mut c = d;
    let base = loop {
        if c == v.root {
            break 0u8;
        }
        if let Some(&dep) = memo.get(&c) {
            break dep;
        }
        if chain.len() >= 255 {
            break 255u8;
        }
        let Some(e) = v.entries.get(c as usize) else { break 255u8 };
        chain.push(c);
        c = e.parent;
    };
    let mut cur = base;
    for &x in chain.iter().rev() {
        cur = cur.saturating_add(1);
        memo.insert(x, cur);
    }
    cur
}

#[inline]
fn is_sep_byte(b: u8) -> bool {
    matches!(b, b'_' | b'-' | b'.' | b' ' | b'(' | b')' | b'[' | b']' | b'/' | b'\\')
}

#[inline]
fn is_digit_alpha_boundary(prev: u8, cur: u8) -> bool {
    prev.is_ascii_alphanumeric() && cur.is_ascii_alphanumeric() && (prev.is_ascii_digit() != cur.is_ascii_digit())
}

#[inline]
fn is_word_boundary_before(orig: &[u8], pos: usize) -> bool {
    if pos == 0 {
        return true;
    }
    let prev = orig[pos - 1];
    let cur = orig[pos];
    is_sep_byte(prev)
        || (prev.is_ascii_lowercase() && cur.is_ascii_uppercase())
        || is_digit_alpha_boundary(prev, cur)
}

#[inline]
fn is_word_boundary_after(orig: &[u8], end: usize) -> bool {
    if end >= orig.len() {
        return true;
    }
    let prev = orig[end - 1];
    let next = orig[end];
    is_sep_byte(next)
        || (prev.is_ascii_lowercase() && next.is_ascii_uppercase())
        || is_digit_alpha_boundary(prev, next)
}

/// Faixa de relevância (menor é melhor):
/// 0 = nome exato · 1 = stem exato · 2 = prefixo inicial em fronteira de palavra ·
/// 3 = prefixo em fronteira interna (`_`, `-`, `.`, espaço, camelCase, dígito) ·
/// 4 = prefixo geral · 5 = substring.
fn rank_tier(orig: &str, folded: &[u8], r: &[u8]) -> u8 {
    if r.is_empty() || folded == r {
        return 0;
    }
    if let Some(dot) = folded.iter().rposition(|&b| b == b'.') {
        if dot > 0 && &folded[..dot] == r {
            return 1;
        }
    }
    let orig_bytes = orig.as_bytes();
    let ascii_map = orig_bytes.len() == folded.len() && orig_bytes.is_ascii();
    let starts = folded.starts_with(r);
    if starts {
        let end = r.len();
        let after_ok = if ascii_map {
            is_word_boundary_after(orig_bytes, end)
        } else {
            folded.get(end).is_none_or(|&b| is_sep_byte(b) || is_digit_alpha_boundary(folded[end - 1], b))
        };
        if after_ok {
            return 2;
        }
    }
    if r.len() <= folded.len() {
        let mut pos = 1usize;
        while pos + r.len() <= folded.len() {
            if &folded[pos..pos + r.len()] == r {
                let boundary = if ascii_map {
                    is_word_boundary_before(orig_bytes, pos)
                } else {
                    is_sep_byte(folded[pos - 1]) || is_digit_alpha_boundary(folded[pos - 1], folded[pos])
                };
                if boundary {
                    return 3;
                }
            }
            pos += 1;
        }
    }
    if starts {
        4
    } else {
        5
    }
}

#[inline]
fn ext_matches(nb: &[u8], exts: &[Vec<u8>]) -> bool {
    let Some(dot) = nb.iter().rposition(|&c| c == b'.') else { return false };
    let ext = &nb[dot + 1..];
    exts.iter().any(|x| x.len() == ext.len() && ext.iter().zip(x).all(|(a, b)| a.to_ascii_lowercase() == *b))
}

fn match_atom(
    v: &Vol,
    i: u32,
    parent: u32,
    nb: &[u8],
    ascii: bool,
    kind: Kind,
    text: &[u8],
    folded: &mut bool,
    s: &mut Scratch,
) -> bool {
    match kind {
        Kind::Name if ascii => has_ascii_ci(nb, text),
        Kind::Name | Kind::Glob => {
            if !*folded {
                s.folded.clear();
                fold(v.name(i), &mut s.folded);
                *folded = true;
            }
            if kind == Kind::Glob {
                glob(text, &s.folded)
            } else {
                has(&s.folded, text)
            }
        }
        Kind::Path | Kind::PathGlob => {
            s.path.clear();
            s.path.extend_from_slice(dir_key(v, parent, &mut s.memo));
            s.path.push(b'\\');
            fold(v.name(i), &mut s.path);
            if kind == Kind::Path {
                has(&s.path, text)
            } else {
                glob(text, &s.path)
            }
        }
    }
}

/// Nota de relevância empacotada em `u64` (menor é melhor), ou None se não serve.
fn matches(v: &Vol, i: u32, q: &Query, rank: Option<&[u8]>, need_score: bool, s: &mut Scratch) -> Option<u64> {
    let e = &v.entries[i as usize];
    if e.flags & USED == 0 || i == v.root {
        return None;
    }
    let dir = e.flags & DIR != 0;
    if (q.only == 1 && dir) || (q.only == 2 && !dir) {
        return None;
    }
    if q.dupes && (dir || e.size == 0) {
        return None;
    }
    // Filtros numéricos O(1) em tamanho e data antes de tocar nomes ou máscaras.
    for sf in &q.sizes {
        let hit = !dir && sf.min.is_none_or(|lo| e.size >= lo) && sf.max.is_none_or(|hi| e.size <= hi);
        if hit == sf.not {
            return None;
        }
    }
    for df in &q.dates {
        let hit = e.mtime > 0 && df.min.is_none_or(|lo| e.mtime >= lo) && df.max.is_none_or(|hi| e.mtime <= hi);
        if hit == df.not {
            return None;
        }
    }
    // Pré-filtro bloom de 64 bits (unigramas + bigramas) em 2 instruções antes de tocar `v.names` ou `fold`.
    if q.req_mask != 0 {
        let m = v.masks.get(i as usize).copied().unwrap_or(u64::MAX);
        if (m & q.req_mask) != q.req_mask {
            return None;
        }
    }
    let name_str = v.name(i);
    let nb = name_str.as_bytes();
    if !q.exts.is_empty() && (dir || !ext_matches(nb, &q.exts)) {
        return None;
    }
    for eg in &q.ext_groups {
        let hit = !dir && ext_matches(nb, &eg.exts);
        if hit == eg.not {
            return None;
        }
    }
    let ascii = nb.is_ascii();
    let mut folded = false;
    for t in &q.terms {
        let hit = if t.alts.is_empty() {
            match_atom(v, i, e.parent, nb, ascii, t.kind, &t.text, &mut folded, s)
        } else {
            t.alts.iter().any(|(k, tx)| match_atom(v, i, e.parent, nb, ascii, *k, tx, &mut folded, s))
        };
        if hit == t.not {
            return None;
        }
    }
    if !need_score {
        return Some(0);
    }
    let tier = if let Some(r) = rank {
        if !folded {
            s.folded.clear();
            fold(name_str, &mut s.folded);
        }
        rank_tier(name_str, &s.folded, r)
    } else {
        0
    };
    let depth = dir_depth(v, e.parent, &mut s.depth_memo);
    let len = nb.len().min(u16::MAX as usize) as u16;
    let recency = u32::MAX - e.mtime;
    Some(((tier as u64) << 56) | ((depth as u64) << 48) | ((len as u64) << 32) | recency as u64)
}

#[derive(Clone, Copy, PartialEq, Default)]
pub enum Sort {
    #[default]
    Best,
    Name,
    Folder,
    Size,
    Date,
}

pub struct Results {
    pub query: String,
    pub hits: Vec<u64>,
    pub total: usize,
    pub ms: u32,
}

pub fn key(letter: char, i: u32) -> u64 {
    (letter as u64) << 32 | i as u64
}

#[derive(Clone, Copy)]
struct RawHit {
    score: u64,
    idx: u32,
    vi: u8,
}

/// Mantém apenas os `cap` primeiros elementos segundo `cmp` em tempo linear O(N), sem pré-ordenação.
fn keep_first_by<T, F: FnMut(&T, &T) -> std::cmp::Ordering>(v: &mut Vec<T>, cap: usize, mut cmp: F) {
    if v.len() > cap {
        v.select_nth_unstable_by(cap, &mut cmp);
        v.truncate(cap);
    }
}

fn search_vols_cap(
    vols: &[Vol],
    q: &str,
    sort: Sort,
    desc: bool,
    gen: &AtomicU64,
    my: u64,
    now: u64,
    local_off: i64,
    cap: usize,
) -> Option<Results> {
    let t0 = Instant::now();
    let query = Query::parse_at(q, now, local_off);
    if query.empty() {
        return Some(Results { query: q.to_string(), hits: Vec::new(), total: 0, ms: 0 });
    }
    const CHUNK: usize = 1 << 15;
    let chunks: Vec<(usize, usize)> = vols
        .iter()
        .enumerate()
        .take(u8::MAX as usize)
        .flat_map(|(vi, v)| (0..v.entries.len()).step_by(CHUNK).map(move |s| (vi, s)))
        .collect();
    let next = AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 8);
    let need_score = sort == Sort::Best && !query.dupes;
    let rank = if need_score { query.rank_term() } else { None };
    let parts: Vec<Vec<RawHit>> = std::thread::scope(|sc| {
        let hs: Vec<_> = (0..threads)
            .map(|_| {
                sc.spawn(|| {
                    let mut out = Vec::new();
                    let mut s = Scratch::new();
                    let mut memo_vol = usize::MAX;
                    loop {
                        let c = next.fetch_add(1, Ordering::Relaxed);
                        if c >= chunks.len() || gen.load(Ordering::Relaxed) != my {
                            break;
                        }
                        let (vi, start) = chunks[c];
                        let v = &vols[vi];
                        if memo_vol != vi {
                            s.memo.clear();
                            s.depth_memo.clear();
                            memo_vol = vi;
                        }
                        let end = (start + CHUNK).min(v.entries.len());
                        for i in start as u32..end as u32 {
                            if let Some(score) = matches(v, i, &query, rank, need_score, &mut s) {
                                out.push(RawHit { score, idx: i, vi: vi as u8 });
                            }
                        }
                    }
                    out
                })
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap_or_default()).collect()
    });
    if gen.load(Ordering::Relaxed) != my {
        return None;
    }
    let mut all: Vec<RawHit> = parts.into_iter().flatten().collect();

    // Agrupamento rápido em memória para `duplicados:` / `dupe:` em 2 passos com zero alocação de strings:
    // Passo 1 descarta tamanhos únicos; Passo 2 ordena in-place por `(size, folded_name)` e mantém runs >= 2.
    if query.dupes {
        let mut size_counts: HashMap<u64, u32> = HashMap::with_capacity(all.len().min(65_536));
        for h in &all {
            let sz = vols[h.vi as usize].entries[h.idx as usize].size;
            if sz > 0 {
                *size_counts.entry(sz).or_insert(0) += 1;
            }
        }
        if gen.load(Ordering::Relaxed) != my {
            return None;
        }
        all.retain(|h| {
            let sz = vols[h.vi as usize].entries[h.idx as usize].size;
            size_counts.get(&sz).copied().unwrap_or(0) >= 2
        });
        drop(size_counts);
        if gen.load(Ordering::Relaxed) != my {
            return None;
        }
        all.sort_unstable_by(|a, b| {
            let va = &vols[a.vi as usize];
            let vb = &vols[b.vi as usize];
            va.entries[a.idx as usize]
                .size
                .cmp(&vb.entries[b.idx as usize].size)
                .then_with(|| cmp_folded_str(va.name(a.idx), vb.name(b.idx)))
                .then_with(|| (a.vi, a.idx).cmp(&(b.vi, b.idx)))
        });
        if gen.load(Ordering::Relaxed) != my {
            return None;
        }
        let mut write = 0usize;
        let mut i = 0usize;
        while i < all.len() {
            let sz = vols[all[i].vi as usize].entries[all[i].idx as usize].size;
            let name_i = vols[all[i].vi as usize].name(all[i].idx);
            let mut j = i + 1;
            while j < all.len() {
                let vj = &vols[all[j].vi as usize];
                if vj.entries[all[j].idx as usize].size != sz || cmp_folded_str(name_i, vj.name(all[j].idx)) != std::cmp::Ordering::Equal {
                    break;
                }
                j += 1;
            }
            if j - i >= 2 {
                for k in i..j {
                    let mut h = all[k];
                    if sort == Sort::Best {
                        h.score = u64::MAX - sz;
                    }
                    all[write] = h;
                    write += 1;
                }
            }
            i = j;
        }
        all.truncate(write);
    }

    let total = all.len();
    match sort {
        Sort::Best => {
            let dupes = query.dupes;
            let cmp = |a: &RawHit, b: &RawHit| {
                let ord = if dupes {
                    a.score
                        .cmp(&b.score)
                        .then_with(|| cmp_folded_str(vols[a.vi as usize].name(a.idx), vols[b.vi as usize].name(b.idx)))
                        .then_with(|| (a.vi, a.idx).cmp(&(b.vi, b.idx)))
                } else {
                    a.score.cmp(&b.score).then_with(|| (a.vi, a.idx).cmp(&(b.vi, b.idx)))
                };
                if desc { ord.reverse() } else { ord }
            };
            keep_first_by(&mut all, cap, cmp);
            all.sort_unstable_by(cmp);
        }
        Sort::Size | Sort::Date => {
            for h in &mut all {
                let e = &vols[h.vi as usize].entries[h.idx as usize];
                h.score = if sort == Sort::Size { e.size } else { e.mtime as u64 };
            }
            let cmp = |a: &RawHit, b: &RawHit| {
                let ord = a
                    .score
                    .cmp(&b.score)
                    .then_with(|| cmp_folded_str(vols[a.vi as usize].name(a.idx), vols[b.vi as usize].name(b.idx)))
                    .then_with(|| (a.vi, a.idx).cmp(&(b.vi, b.idx)));
                if desc { ord.reverse() } else { ord }
            };
            keep_first_by(&mut all, cap, cmp);
            all.sort_unstable_by(cmp);
        }
        Sort::Name => {
            // Compara nomes dobrados direto na arena contígua de cada volume sem alocar `Vec<u8>`,
            // mantendo o top `cap` exato na ordem alfabética (sem truncar antes por `Sort::Best`).
            let cmp = |a: &RawHit, b: &RawHit| {
                let ord = cmp_folded_str(vols[a.vi as usize].name(a.idx), vols[b.vi as usize].name(b.idx))
                    .then_with(|| (a.vi, a.idx).cmp(&(b.vi, b.idx)));
                if desc { ord.reverse() } else { ord }
            };
            keep_first_by(&mut all, cap, cmp);
            all.sort_unstable_by(cmp);
        }
        Sort::Folder => {
            // Deduplica apenas pastas únicas numa única arena contígua e atribui rank ordinal denso `u32`,
            // evitando centenas de milhares de alocações `Vec<u8>` e sem truncar antes por `Sort::Best`.
            if gen.load(Ordering::Relaxed) != my {
                return None;
            }
            let mut dir_arena: Vec<u8> = Vec::new();
            let mut seen_dirs: HashSet<(u8, u32)> = HashSet::new();
            let mut unique_dirs: Vec<(u8, u32, usize, usize)> = Vec::new();
            let mut per_vol_memo: Vec<HashMap<u32, Vec<u8>>> = (0..vols.len()).map(|_| HashMap::new()).collect();
            for h in &all {
                let parent = vols[h.vi as usize].entries[h.idx as usize].parent;
                if seen_dirs.insert((h.vi, parent)) {
                    let bytes = dir_key(&vols[h.vi as usize], parent, &mut per_vol_memo[h.vi as usize]);
                    let off = dir_arena.len();
                    let len = bytes.len();
                    dir_arena.extend_from_slice(bytes);
                    unique_dirs.push((h.vi, parent, off, len));
                }
            }
            drop(per_vol_memo);
            drop(seen_dirs);
            if gen.load(Ordering::Relaxed) != my {
                return None;
            }
            unique_dirs.sort_unstable_by(|a, b| {
                dir_arena[a.2..a.2 + a.3]
                    .cmp(&dir_arena[b.2..b.2 + b.3])
                    .then_with(|| (a.0, a.1).cmp(&(b.0, b.1)))
            });
            let mut dir_rank: HashMap<(u8, u32), u32> = HashMap::with_capacity(unique_dirs.len());
            for (rank, &(vi, parent, _, _)) in unique_dirs.iter().enumerate() {
                dir_rank.insert((vi, parent), rank as u32);
            }
            for h in &mut all {
                let parent = vols[h.vi as usize].entries[h.idx as usize].parent;
                h.score = dir_rank.get(&(h.vi, parent)).copied().unwrap_or(u32::MAX) as u64;
            }
            let cmp = |a: &RawHit, b: &RawHit| {
                let ord = a
                    .score
                    .cmp(&b.score)
                    .then_with(|| cmp_folded_str(vols[a.vi as usize].name(a.idx), vols[b.vi as usize].name(b.idx)))
                    .then_with(|| (a.vi, a.idx).cmp(&(b.vi, b.idx)));
                if desc { ord.reverse() } else { ord }
            };
            keep_first_by(&mut all, cap, cmp);
            all.sort_unstable_by(cmp);
        }
    }
    let hits: Vec<u64> = all.into_iter().map(|h| key(vols[h.vi as usize].letter, h.idx)).collect();
    Some(Results { query: q.to_string(), hits, total, ms: t0.elapsed().as_millis() as u32 })
}

fn search(q: &str, sort: Sort, desc: bool, gen: &AtomicU64, my: u64) -> Option<Results> {
    touch();
    let vols = IX.vols.read().unwrap();
    search_vols_cap(&vols, q, sort, desc, gen, my, now_secs(), local_utc_offset(), CAP)
}

struct SearchJob {
    gen: u64,
    query: String,
    sort: Sort,
    desc: bool,
    notify: isize,
    msg: u32,
    tag: usize,
}

struct WorkerSlot {
    job: Option<SearchJob>,
    stop: bool,
}

struct WorkerShared {
    gen: AtomicU64,
    pending: Mutex<WorkerSlot>,
    cv: Condvar,
}

struct WorkerGuard {
    shared: Arc<WorkerShared>,
    handle: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl Drop for WorkerGuard {
    fn drop(&mut self) {
        self.shared.gen.fetch_add(1, Ordering::Relaxed);
        {
            let mut slot = self.shared.pending.lock().unwrap_or_else(|e| e.into_inner());
            slot.job = None;
            slot.stop = true;
        }
        self.shared.cv.notify_all();
        if let Some(h) = self.handle.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = h.join();
        }
    }
}

fn worker_loop(shared: Arc<WorkerShared>, out: Arc<Mutex<Option<Results>>>) {
    loop {
        let job = {
            let mut slot = shared.pending.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if slot.stop {
                    return;
                }
                if let Some(j) = slot.job.take() {
                    break j;
                }
                slot = shared.cv.wait(slot).unwrap_or_else(|e| e.into_inner());
            }
        };
        if shared.gen.load(Ordering::Acquire) != job.gen {
            continue;
        }
        if let Some(r) = search(&job.query, job.sort, job.desc, &shared.gen, job.gen) {
            let published = {
                let mut guard = out.lock().unwrap_or_else(|e| e.into_inner());
                if shared.gen.load(Ordering::Acquire) == job.gen {
                    *guard = Some(r);
                    true
                } else {
                    false
                }
            };
            if published && job.notify != 0 {
                unsafe {
                    let _ = PostMessageW(Some(HWND(job.notify as *mut c_void)), job.msg, WPARAM(job.tag), LPARAM(0));
                }
            }
        }
    }
}

/// Uma pesquisa por vez em worker persistente estacionado (coalescência de teclas sem spawn por tecla).
#[derive(Clone)]
pub struct Searcher {
    worker: Arc<WorkerGuard>,
    pub out: Arc<Mutex<Option<Results>>>,
}

impl Default for Searcher {
    fn default() -> Self {
        let shared = Arc::new(WorkerShared {
            gen: AtomicU64::new(0),
            pending: Mutex::new(WorkerSlot { job: None, stop: false }),
            cv: Condvar::new(),
        });
        Self {
            worker: Arc::new(WorkerGuard { shared, handle: Mutex::new(None) }),
            out: Arc::new(Mutex::new(None)),
        }
    }
}

impl Searcher {
    /// O resultado chega em `out`, e `msg` avisa a janela `notify` com `tag`.
    pub fn run(&self, q: &str, sort: Sort, desc: bool, notify: isize, msg: u32, tag: usize) {
        {
            let mut slot = self.worker.shared.pending.lock().unwrap_or_else(|e| e.into_inner());
            let my = self.worker.shared.gen.fetch_add(1, Ordering::Release) + 1;
            slot.job = Some(SearchJob {
                gen: my,
                query: q.to_string(),
                sort,
                desc,
                notify,
                msg,
                tag,
            });
        }
        {
            let mut handle = self.worker.handle.lock().unwrap_or_else(|e| e.into_inner());
            if handle.is_none() {
                let shared = self.worker.shared.clone();
                let out = self.out.clone();
                if let Ok(h) = std::thread::Builder::new().name("pesquisa".into()).spawn(move || worker_loop(shared, out)) {
                    *handle = Some(h);
                }
            }
        }
        self.worker.shared.cv.notify_one();
    }

    pub fn clear(&self) {
        {
            let mut slot = self.worker.shared.pending.lock().unwrap_or_else(|e| e.into_inner());
            self.worker.shared.gen.fetch_add(1, Ordering::Release);
            slot.job = None;
        }
        let mut guard = self.out.lock().unwrap_or_else(|e| e.into_inner());
        self.worker.shared.gen.fetch_add(1, Ordering::Release);
        *guard = None;
    }
}

/// Os .exe dentro de `dir` com o tamanho, direto do índice. None quando o disco não está no
/// índice em memória (desligado, lendo ou fora da memória); quem chama anda pelas pastas.
pub fn exes_under(dir: &Path) -> Option<Vec<(PathBuf, u64)>> {
    let letter = dir.to_str()?.chars().next()?.to_ascii_uppercase();
    touch();
    if !active() || !IX.vols.read().unwrap().iter().any(|v| v.letter.to_ascii_uppercase() == letter) {
        return None;
    }
    let folder = dir.to_str()?.trim_end_matches('\\');
    let r = search(&format!("\"{folder}\\\" ext:exe"), Sort::Best, false, &AtomicU64::new(0), 0)?;
    Some(items(&r.hits).into_iter().flatten().map(|i| (PathBuf::from(i.path()), i.size)).collect())
}

/// Non-blocking `< 5 ms` synchronous query directly over the in-memory MFT+USN volume index.
/// Wakes an idle/sleeping index asynchronously via `touch()` and uses `try_read()` so Start Menu /
/// Global Search never stalls on a concurrent USN write lock.
/// Returns `None` when the index is off, warming up/waking, or momentarily write-locked.
pub fn search_instant(q: &str, sort: Sort, desc: bool, cap: usize) -> Option<(Vec<Item>, usize, u32)> {
    let cap = cap.clamp(1, CAP);
    if !active() {
        return None;
    }
    touch();
    let vols = IX.vols.try_read().ok()?;
    if vols.is_empty() {
        return None;
    }
    let r = search_vols_cap(
        &vols,
        q,
        sort,
        desc,
        &AtomicU64::new(0),
        0,
        now_secs(),
        local_utc_offset(),
        cap,
    )?;
    let resolved: Vec<Item> = r
        .hits
        .iter()
        .filter_map(|&k| {
            let l = (k >> 32) as u8 as char;
            let i = k as u32;
            let v = vols.iter().find(|v| v.letter == l)?;
            if !v.live_entry(i) {
                return None;
            }
            let e = &v.entries[i as usize];
            Some(Item {
                name: v.name(i).to_string(),
                folder: v.path(e.parent),
                size: e.size,
                mtime: e.mtime,
                dir: e.flags & DIR != 0,
            })
        })
        .collect();
    Some((resolved, r.total, r.ms))
}

/// O que a lista mostra de cada resultado.
pub struct Item {
    pub name: String,
    pub folder: String,
    pub size: u64,
    pub mtime: u32,
    pub dir: bool,
}

impl Item {
    pub fn path(&self) -> String {
        if self.folder.ends_with('\\') {
            format!("{}{}", self.folder, self.name)
        } else {
            format!("{}\\{}", self.folder, self.name)
        }
    }
}

/// Os resultados pedidos, na mesma ordem. O que sumiu do disco desde a pesquisa fica None.
pub fn items(keys: &[u64]) -> Vec<Option<Item>> {
    touch();
    let vols = IX.vols.read().unwrap();
    keys.iter()
        .map(|&k| {
            let l = (k >> 32) as u8 as char;
            let i = k as u32;
            let v = vols.iter().find(|v| v.letter == l)?;
            if !v.live_entry(i) {
                return None;
            }
            let e = &v.entries[i as usize];
            Some(Item { name: v.name(i).to_string(), folder: v.path(e.parent), size: e.size, mtime: e.mtime, dir: e.flags & DIR != 0 })
        })
        .collect()
}

// ---------- Read-only PRX2 directory size table for 0 ms Prisma Files folder sizes ----------

/// Recursive byte size and file count for a single directory.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DirSizeStats {
    pub total_bytes: u64,
    pub file_count: u64,
}

#[derive(Clone, Copy, Debug)]
struct DirSizeRecord {
    key: u128,
    bytes: u64,
    files: u64,
}

/// Compact read-only `0 ms` directory-size lookup table built bottom-up from a persisted `PRX2`
/// volume index (plus optional USN journal catch-up when elevated). Retains ONLY directory
/// aggregates (`32 B/dir`, dropping all file-name arenas immediately to stay well under `18 MB`).
#[derive(Clone, Debug)]
#[allow(dead_code)]
pub struct DirSizeTable {
    letter: char,
    records: Vec<DirSizeRecord>,
    built_unix: u64,
    usn_caught_up: bool,
}

#[inline]
fn hash_step_128(mut h1: u64, mut h2: u64, b: u8) -> (u64, u64) {
    h1 ^= b as u64;
    h1 = h1.wrapping_mul(0x0000_0100_0000_01b3);
    h2 ^= (b as u64).wrapping_add(0x9e);
    h2 = h2.wrapping_mul(0xd6e8_feb8_6659_fd93);
    h2 ^= h2 >> 32;
    (h1, h2)
}

#[inline]
fn hash_extend_lower(mut h1: u64, mut h2: u64, text: &str) -> (u64, u64) {
    let mut utf8 = [0u8; 4];
    for ch in text.chars() {
        let mapped = if ch == '/' { '\\' } else { ch };
        if mapped.is_ascii() {
            (h1, h2) = hash_step_128(h1, h2, (mapped as u8).to_ascii_lowercase());
        } else {
            for lc in mapped.to_lowercase() {
                for &b in lc.encode_utf8(&mut utf8).as_bytes() {
                    (h1, h2) = hash_step_128(h1, h2, b);
                }
            }
        }
    }
    (h1, h2)
}

#[inline]
fn hash_init_128() -> (u64, u64) {
    (0xcbf2_9ce4_8422_2325, 0x9e37_79b9_7f4a_7c15)
}

#[inline]
fn pack_128(h1: u64, h2: u64) -> u128 {
    ((h1 as u128) << 64) | (h2 as u128)
}

/// Computes a case-folded 128-bit path key matching `DirSizeTable` (`C:\foo\bar\` == `c:\FOO\BAR`).
pub fn dir_path_hash(path: &str) -> u128 {
    let mut s = path.trim();
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        if let Some(unc) = rest.strip_prefix("UNC\\") {
            let (mut h1, mut h2) = hash_init_128();
            (h1, h2) = hash_extend_lower(h1, h2, r"\\");
            let trimmed = unc.trim_end_matches(['\\', '/']);
            (h1, h2) = hash_extend_lower(h1, h2, trimmed);
            return pack_128(h1, h2);
        }
        s = rest;
    }
    let trimmed = s.trim_end_matches(['\\', '/']);
    let (h1, h2) = hash_init_128();
    let (h1, h2) = hash_extend_lower(h1, h2, trimmed);
    pack_128(h1, h2)
}

impl DirSizeTable {
    #[allow(dead_code)]
    #[inline]
    pub fn letter(&self) -> char {
        self.letter
    }

    #[allow(dead_code)]
    #[inline]
    pub fn dir_count(&self) -> usize {
        self.records.len()
    }

    #[inline]
    pub fn approx_bytes(&self) -> usize {
        self.records.capacity() * std::mem::size_of::<DirSizeRecord>()
    }

    #[allow(dead_code)]
    #[inline]
    pub fn built_unix(&self) -> u64 {
        self.built_unix
    }

    #[allow(dead_code)]
    #[inline]
    pub fn usn_caught_up(&self) -> bool {
        self.usn_caught_up
    }

    /// `0 ms` (`O(log D)`) recursive folder size and file count lookup.
    pub fn lookup(&self, path: &Path) -> Option<DirSizeStats> {
        let key = dir_path_hash(&path.to_string_lossy());
        let idx = self.records.binary_search_by_key(&key, |r| r.key).ok()?;
        let rec = self.records[idx];
        Some(DirSizeStats {
            total_bytes: rec.bytes,
            file_count: rec.files,
        })
    }
}

/// Returns the default directory where Prisma persists `PRX2` `<letter>.idx` files.
#[allow(dead_code)]
pub fn index_store_dir() -> PathBuf {
    store_dir()
}

fn load_without_masks(dir: &Path, letter: char) -> Option<Vol> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(file_for(dir, letter)).ok()?;
    let mut b = [0u8; HEADER];
    f.read_exact(&mut b).ok()?;
    let is_v2 = match &b[0..4] {
        m if m == MAGIC_V2 => true,
        m if m == MAGIC_V1 => false,
        _ => return None,
    };
    if !(b[4] as char).eq_ignore_ascii_case(&letter) {
        return None;
    }
    let n = u32_at(&b, 44) as usize;
    let nl = u32_at(&b, 48) as usize;
    let es = std::mem::size_of::<Entry>();
    let root = u32_at(&b, 8);
    let entries_bytes = n.checked_mul(es)?;
    let masks_bytes = if is_v2 { n.checked_mul(std::mem::size_of::<u64>())? } else { 0 };
    let expected = (HEADER as u64)
        .checked_add(entries_bytes as u64)?
        .checked_add(masks_bytes as u64)?
        .checked_add(nl as u64)?;
    if n == 0 || f.metadata().ok()?.len() != expected || root as usize >= n {
        return None;
    }
    let mut entries = vec![Entry::default(); n];
    f.read_exact(unsafe { std::slice::from_raw_parts_mut(entries.as_mut_ptr() as *mut u8, entries_bytes) }).ok()?;
    if masks_bytes > 0 {
        f.seek(SeekFrom::Current(masks_bytes as i64)).ok()?;
    }
    let mut names = vec![0u8; nl];
    f.read_exact(&mut names).ok()?;
    Some(Vol {
        letter: letter.to_ascii_uppercase(),
        ntfs: b[5] != 0,
        entries,
        masks: Vec::new(),
        names,
        root,
        serial: u32_at(&b, 12),
        journal: u64_at(&b, 16),
        next_usn: u64_at(&b, 24) as i64,
        built: u64_at(&b, 32),
        garbage: 0,
        dirty: false,
        files: u32_at(&b, 40),
        live: false,
    })
}

fn build_dir_size_table(v: &Vol, usn_caught_up: bool) -> DirSizeTable {
    let n = v.entries.len();
    let root = v.root as usize;

    // 1. Assign dense indices `0..D` ONLY to live directories (typically 5-10% of MFT entries),
    // cutting transient RAM by ~8x compared to allocating per-file tables.
    const NO_DIR: u32 = u32::MAX;
    let mut dir_slot = vec![NO_DIR; n];
    let mut dir_mft: Vec<usize> = Vec::new();
    for (i, e) in v.entries.iter().enumerate() {
        if (e.flags & (USED | DIR)) == (USED | DIR) {
            dir_slot[i] = dir_mft.len() as u32;
            dir_mft.push(i);
        }
    }
    let d_count = dir_mft.len();
    let mut in_deg = vec![0u32; d_count];
    let mut totals = vec![(0u64, 0u64); d_count];

    // 2. Direct file contributions and child-directory in-degree count.
    for (i, e) in v.entries.iter().enumerate() {
        if e.flags & USED == 0 || i == root {
            continue;
        }
        let p = e.parent as usize;
        if p >= n || p == i {
            continue;
        }
        let ps = dir_slot[p];
        if ps == NO_DIR {
            continue;
        }
        let ps = ps as usize;
        if e.flags & DIR != 0 {
            in_deg[ps] = in_deg[ps].saturating_add(1);
        } else {
            totals[ps].0 = totals[ps].0.saturating_add(e.size);
            totals[ps].1 = totals[ps].1.saturating_add(1);
        }
    }

    // 3. Bottom-up topological accumulation over directories only (zero recursion stack risk).
    let mut queue = VecDeque::new();
    for d in 0..d_count {
        if in_deg[d] == 0 {
            queue.push_back(d);
        }
    }
    while let Some(ds) = queue.pop_front() {
        let mft_idx = dir_mft[ds];
        if mft_idx == root {
            continue;
        }
        let p = v.entries[mft_idx].parent as usize;
        if p >= n || p == mft_idx {
            continue;
        }
        let ps = dir_slot[p];
        if ps == NO_DIR {
            continue;
        }
        let ps = ps as usize;
        totals[ps].0 = totals[ps].0.saturating_add(totals[ds].0);
        totals[ps].1 = totals[ps].1.saturating_add(totals[ds].1);
        if in_deg[ps] > 0 {
            in_deg[ps] -= 1;
            if in_deg[ps] == 0 {
                queue.push_back(ps);
            }
        }
    }
    drop(in_deg);

    // 4. Memoized top-down 128-bit path hashing for live directories only (zero String allocations).
    let mut hashes: Vec<Option<(u64, u64)>> = vec![None; d_count];
    let root_prefix = format!("{}:", v.letter.to_ascii_lowercase());
    let (rh1, rh2) = hash_init_128();
    let root_hash = hash_extend_lower(rh1, rh2, &root_prefix);
    if root < n && dir_slot[root] != NO_DIR {
        hashes[dir_slot[root] as usize] = Some(root_hash);
    }

    let mut chain: Vec<usize> = Vec::with_capacity(64);
    let mut records: Vec<DirSizeRecord> = Vec::with_capacity(d_count);
    for ds in 0..d_count {
        if hashes[ds].is_none() {
            chain.clear();
            let mut cur_s = ds;
            let mut base = None;
            while chain.len() < 400 {
                if let Some(h) = hashes[cur_s] {
                    base = Some(h);
                    break;
                }
                chain.push(cur_s);
                let mft_idx = dir_mft[cur_s];
                let p = v.entries[mft_idx].parent as usize;
                if p >= n || p == mft_idx {
                    break;
                }
                let ps = dir_slot[p];
                if ps == NO_DIR {
                    break;
                }
                cur_s = ps as usize;
            }
            if let Some(mut acc) = base {
                for &node_s in chain.iter().rev() {
                    let (h1, h2) = hash_step_128(acc.0, acc.1, b'\\');
                    acc = hash_extend_lower(h1, h2, v.name(dir_mft[node_s] as u32));
                    hashes[node_s] = Some(acc);
                }
            }
        }
        if let Some((h1, h2)) = hashes[ds] {
            let (bytes, files) = totals[ds];
            records.push(DirSizeRecord {
                key: pack_128(h1, h2),
                bytes,
                files,
            });
        }
    }

    records.sort_unstable_by_key(|r| r.key);
    records.dedup_by_key(|r| r.key);
    records.shrink_to_fit();

    DirSizeTable {
        letter: v.letter,
        records,
        built_unix: v.built,
        usn_caught_up,
    }
}

/// Loads a read-only `DirSizeTable` for `letter` from persisted `PRX2`/`PRX1` index in `dir`.
/// When `catch_up_usn` is true and the process has volume-read permission (e.g. elevated), applies
/// live USN journal deltas before aggregating bottom-up recursive folder sizes and immediately drops
/// the file-name arena so resident memory stays compact (`32 B/dir`).
pub fn load_dir_size_table_from(dir: &Path, letter: char, catch_up_usn: bool) -> Option<DirSizeTable> {
    let letter = letter.to_ascii_uppercase();
    let mut v = load_without_masks(dir, letter)?;
    let mut caught_up = false;

    if catch_up_usn && v.ntfs && v.journal != 0 {
        if let Some((serial, true)) = volume_info(letter) {
            if serial == v.serial {
                if let Some(vol_h) = open_volume(letter) {
                    if let Some((jid, _)) = query_journal(&vol_h) {
                        if jid == v.journal {
                            let mut refresh: HashMap<u32, u64> = HashMap::new();
                            let mut prune_st = UsnPruneState::default();
                            if let Ok(next) = read_journal(&vol_h, v.journal, v.next_usn, |chunk| {
                                apply_chunk(&mut v, chunk, &mut refresh, &mut prune_st);
                            }) {
                                finish_prune(&mut v, &mut refresh, &prune_st);
                                for (idx, frn) in refresh.into_iter().take(REFRESH_MAX) {
                                    if let Some((sz, mt)) = file_info(&vol_h, frn) {
                                        if let Some(e) = v.entries.get_mut(idx as usize) {
                                            e.size = sz;
                                            e.mtime = mt;
                                        }
                                    }
                                }
                                v.next_usn = next;
                                caught_up = true;
                            }
                        }
                    }
                }
            }
        }
    }

    let table = build_dir_size_table(&v, caught_up);
    drop(v);
    Some(table)
}

/// Loads a read-only `DirSizeTable` for `letter` from Prisma's default `PRX2` index directories.
pub fn load_dir_size_table(letter: char, catch_up_usn: bool) -> Option<DirSizeTable> {
    let primary = store_dir();
    if let Some(t) = load_dir_size_table_from(&primary, letter, catch_up_usn) {
        return Some(t);
    }
    let fallback = crate::config::data_dir().join("indice");
    if fallback != primary {
        return load_dir_size_table_from(&fallback, letter, catch_up_usn);
    }
    None
}

/// Test helper: writes a genuine binary `PRX2` `.idx` file into `dir` from `(id, parent, name, is_dir, size)`.
#[cfg(test)]
pub fn write_prx2_for_test(dir: &Path, letter: char, items: &[(u32, u32, &str, bool, u64)]) -> bool {
    let max_id = items
        .iter()
        .map(|(id, parent, _, _, _)| (*id).max(*parent))
        .max()
        .unwrap_or(NTFS_ROOT)
        .max(NTFS_ROOT);
    let mut entries = vec![Entry::default(); max_id as usize + 1];
    entries[NTFS_ROOT as usize] = Entry {
        parent: NTFS_ROOT,
        flags: USED | DIR,
        ..Default::default()
    };
    let mut names = Vec::new();
    let mut files = 0u32;
    for &(id, parent, name, is_dir, size) in items {
        let off = names.len() as u32;
        names.extend_from_slice(name.as_bytes());
        entries[id as usize] = Entry {
            parent,
            name_off: off,
            name_len: name.len() as u16,
            flags: USED | if is_dir { DIR } else { 0 },
            _pad: 0,
            mtime: 1_700_000_000,
            size: if is_dir { 0 } else { size },
        };
        files += 1;
    }
    let mut v = Vol {
        letter: letter.to_ascii_uppercase(),
        ntfs: true,
        entries,
        masks: Vec::new(),
        names,
        root: NTFS_ROOT,
        serial: 0x1234_5678,
        journal: 0,
        next_usn: 0,
        built: 1_700_000_000,
        garbage: 0,
        dirty: false,
        files,
        live: false,
    };
    v.rebuild_masks();
    save(dir, &v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folds_accents() {
        let mut o = Vec::new();
        fold("Relatório Ação ÉÇ", &mut o);
        assert_eq!(o, b"relatorio acao ec");
    }

    #[test]
    fn globs() {
        assert!(glob(b"*.pdf", b"nota.pdf"));
        assert!(glob(b"a?c*", b"abcde"));
        assert!(!glob(b"*.pdf", b"nota.pdfx"));
        assert!(glob(b"*", b""));
    }

    #[test]
    fn parses() {
        let q = Query::parse("\"meu arquivo\" ext:pdf;JPG !velho pasta: docs\\rel");
        assert_eq!(q.terms.len(), 3);
        assert_eq!(q.terms[0].text, b"meu arquivo");
        assert!(q.terms[1].not);
        assert!(q.terms[2].kind == Kind::Path);
        assert_eq!(q.exts, vec![b"pdf".to_vec(), b"jpg".to_vec()]);
        assert_eq!(q.only, 2);
    }

    #[test]
    fn ascii_ci() {
        assert!(has_ascii_ci(b"MeuArquivo.TXT", b"arquivo.t"));
        assert!(!has_ascii_ci(b"abc", b"abcd"));
    }

    #[test]
    fn saves_and_loads() {
        let dir = std::env::temp_dir().join(format!("prisma-idx-{}", std::process::id()));
        let mut v = Vol {
            letter: 'Q',
            ntfs: true,
            entries: vec![Entry::default(); 3],
            masks: vec![0u64; 3],
            names: Vec::new(),
            root: 0,
            serial: 0xABCD,
            journal: 7,
            next_usn: -5,
            built: 99,
            garbage: 0,
            dirty: true,
            files: 2,
            live: true,
        };
        v.entries[1] = Entry { parent: 0, flags: USED, mtime: 12, size: 1 << 40, ..Default::default() };
        v.entries[2] = Entry { parent: 1, flags: USED, mtime: 34, size: 5, ..Default::default() };
        v.set_name(1, "pasta");
        v.set_name(2, "ação.txt");
        assert!(save(&dir, &v));
        // Verifica cabeçalho PRX2 e máscaras de 64 bits persistidas.
        let raw = std::fs::read(file_for(&dir, 'Q')).unwrap();
        assert_eq!(&raw[0..4], MAGIC_V2);
        let w = load(&dir, 'Q').expect("lê o que gravou");
        assert!(load(&dir, 'R').is_none());
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!((w.ntfs, w.root, w.serial, w.journal, w.next_usn, w.built, w.files), (true, 0, 0xABCD, 7, -5, 99, 2));
        assert_eq!(w.path(2), r"Q:\pasta\ação.txt");
        assert_eq!((w.entries[1].size, w.entries[2].mtime, w.entries[2].parent), (1 << 40, 34, 1));
        assert_eq!(w.masks, v.masks);
        assert!(!w.dirty && !w.live);
    }

    #[test]
    fn loads_legacy_prx1_and_rebuilds_64bit_masks() {
        let dir = std::env::temp_dir().join(format!("prisma-idx-v1-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let mut v = Vol {
            letter: 'P',
            ntfs: true,
            entries: vec![Entry::default(); 3],
            masks: vec![0u64; 3],
            names: Vec::new(),
            root: 0,
            serial: 0x1234,
            journal: 9,
            next_usn: 42,
            built: 500,
            garbage: 0,
            dirty: false,
            files: 2,
            live: false,
        };
        v.entries[1] = Entry { parent: 0, flags: USED | DIR, mtime: 10, size: 0, ..Default::default() };
        v.entries[2] = Entry { parent: 1, flags: USED, mtime: 20, size: 99, ..Default::default() };
        v.set_name(1, "Docs");
        v.set_name(2, "Relatório.pdf");

        // Serializa manualmente no formato legado PRX1 (sem vetor de máscaras).
        let mut bytes = Vec::new();
        bytes.extend_from_slice(MAGIC_V1);
        bytes.extend_from_slice(&[b'P', 1, 0, 0]);
        bytes.extend_from_slice(&v.root.to_le_bytes());
        bytes.extend_from_slice(&v.serial.to_le_bytes());
        bytes.extend_from_slice(&v.journal.to_le_bytes());
        bytes.extend_from_slice(&v.next_usn.to_le_bytes());
        bytes.extend_from_slice(&v.built.to_le_bytes());
        bytes.extend_from_slice(&v.files.to_le_bytes());
        bytes.extend_from_slice(&(v.entries.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&(v.names.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&[0u8; 4]);
        let raw_entries = unsafe { std::slice::from_raw_parts(v.entries.as_ptr() as *const u8, v.entries.len() * std::mem::size_of::<Entry>()) };
        bytes.extend_from_slice(raw_entries);
        bytes.extend_from_slice(&v.names);
        std::fs::write(file_for(&dir, 'P'), &bytes).unwrap();

        let w = load(&dir, 'P').expect("carrega PRX1 legado");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(w.path(2), r"P:\Docs\Relatório.pdf");
        assert_eq!(w.masks[2], name_mask("Relatório.pdf"));
        assert!(w.dirty, "PRX1 carregado deve marcar dirty para upgrade para PRX2");
    }

    /// Disco Q: com a raiz do NTFS (5) e espaço até o registro 40.
    fn vol() -> Vol {
        let mut v = Vol {
            letter: 'Q',
            ntfs: true,
            entries: vec![Entry::default(); 40],
            masks: vec![0u64; 40],
            names: Vec::new(),
            root: NTFS_ROOT,
            serial: 0,
            journal: 1,
            next_usn: 0,
            built: 0,
            garbage: 0,
            dirty: false,
            files: 0,
            live: true,
        };
        v.entries[NTFS_ROOT as usize] = Entry { parent: NTFS_ROOT, flags: USED | DIR, ..Default::default() };
        v
    }

    fn put(v: &mut Vol, i: u32, parent: u32, name: &str, dir: bool) {
        if i as usize >= v.entries.len() {
            v.entries.resize(i as usize + 1, Entry::default());
            v.masks.resize(i as usize + 1, 0);
        }
        v.entries[i as usize] = Entry { parent, flags: USED | if dir { DIR } else { 0 }, ..Default::default() };
        v.set_name(i, name);
    }

    /// Registro USN V2 como o Windows entrega.
    fn usn(frn: u32, parent: u32, reason: u32, dir: bool, name: &str) -> Vec<u8> {
        let w: Vec<u8> = name.encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
        let len = (60 + w.len() + 7) & !7;
        let mut r = vec![0u8; len];
        r[0..4].copy_from_slice(&(len as u32).to_le_bytes());
        r[4..6].copy_from_slice(&2u16.to_le_bytes());
        r[8..16].copy_from_slice(&(frn as u64 | 3 << 48).to_le_bytes());
        r[16..24].copy_from_slice(&(parent as u64 | 1 << 48).to_le_bytes());
        r[32..40].copy_from_slice(&((11_644_473_600u64 + 1000) * 10_000_000).to_le_bytes());
        r[40..44].copy_from_slice(&reason.to_le_bytes());
        r[52..56].copy_from_slice(&(if dir { 0x10u32 } else { 0x20 }).to_le_bytes());
        r[56..58].copy_from_slice(&(w.len() as u16).to_le_bytes());
        r[58..60].copy_from_slice(&60u16.to_le_bytes());
        r[60..60 + w.len()].copy_from_slice(&w);
        r
    }

    /// Registro USN V3 (128-bit FileId) como o Windows 8+/11 entrega.
    fn usn_v3(frn_lo: u64, frn_hi: u64, parent_lo: u64, parent_hi: u64, reason: u32, dir: bool, name: &str) -> Vec<u8> {
        let w: Vec<u8> = name.encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
        let len = (76 + w.len() + 7) & !7;
        let mut r = vec![0u8; len];
        r[0..4].copy_from_slice(&(len as u32).to_le_bytes());
        r[4..6].copy_from_slice(&3u16.to_le_bytes());
        r[8..16].copy_from_slice(&frn_lo.to_le_bytes());
        r[16..24].copy_from_slice(&frn_hi.to_le_bytes());
        r[24..32].copy_from_slice(&parent_lo.to_le_bytes());
        r[32..40].copy_from_slice(&parent_hi.to_le_bytes());
        r[48..56].copy_from_slice(&((11_644_473_600u64 + 2000) * 10_000_000).to_le_bytes());
        r[56..60].copy_from_slice(&reason.to_le_bytes());
        r[68..72].copy_from_slice(&(if dir { 0x10u32 } else { 0x20 }).to_le_bytes());
        r[72..74].copy_from_slice(&(w.len() as u16).to_le_bytes());
        r[74..76].copy_from_slice(&76u16.to_le_bytes());
        r[76..76 + w.len()].copy_from_slice(&w);
        r
    }

    #[test]
    fn journal_creates_renames_and_deletes() {
        let mut v = vol();
        let mut refresh = HashMap::new();
        let data = [usn(30, 5, R_CREATE | R_CLOSE, true, "docs"), usn(31, 30, R_CREATE | R_DATA | R_CLOSE, false, "a.txt")].concat();
        assert!(apply(&mut v, &data, &mut refresh));
        assert_eq!(v.path(31), r"Q:\docs\a.txt");
        assert_eq!((v.files, v.entries[31].mtime, v.dirty), (2, 1000, true));
        assert_eq!(refresh.get(&31), Some(&(31 | 3 << 48)));

        let data = [usn(31, 30, R_RENAME_OLD, false, "a.txt"), usn(31, 5, R_RENAME_NEW, false, "b.txt")].concat();
        apply(&mut v, &data, &mut refresh);
        assert_eq!(v.path(31), r"Q:\b.txt");
        assert_eq!(v.files, 2);

        apply(&mut v, &usn(31, 5, R_DELETE | R_CLOSE, false, "b.txt"), &mut refresh);
        assert!(!v.live_entry(31) && !refresh.contains_key(&31));
        assert_eq!(v.files, 1);

        // Número além da lista faz a lista crescer; registro cortado no fim para sem quebrar.
        let mut data = usn(100, 30, R_CREATE | R_CLOSE, false, "novo.txt");
        data.extend_from_slice(&usn(101, 30, R_CREATE, false, "cortado.txt")[..70]);
        apply(&mut v, &data, &mut refresh);
        assert_eq!(v.path(100), r"Q:\docs\novo.txt");
        assert!(!v.live_entry(101));
    }

    #[test]
    fn usn_v3_and_deleted_directory_subtree_pruning() {
        assert_eq!(std::mem::size_of::<ReadUsnV1>(), 48);
        let mut v = vol();
        let mut refresh = HashMap::new();
        // Mistura V3 válido (high-64 == 0), V3 com high-64 != 0 (ignorado sem perder cursor) e acentos/emoji.
        let batch = [
            usn_v3(30 | (2 << 48), 0, 5, 0, R_CREATE | R_CLOSE, true, "Projeto_🚀"),
            usn_v3(99, 1, 5, 0, R_CREATE | R_CLOSE, false, "ignorado_128bit.bin"),
            usn_v3(31 | (2 << 48), 0, 30, 0, R_CREATE | R_CLOSE, true, "Subpasta"),
            usn_v3(32 | (2 << 48), 0, 31, 0, R_CREATE | R_DATA | R_CLOSE, false, "Relatório_Final.pdf"),
            usn_v3(33 | (2 << 48), 0, 5, 0, R_CREATE | R_CLOSE, false, "raiz.txt"),
        ]
        .concat();
        assert!(apply(&mut v, &batch, &mut refresh));
        assert_eq!(v.path(32), r"Q:\Projeto_🚀\Subpasta\Relatório_Final.pdf");
        assert_eq!(v.path(33), r"Q:\raiz.txt");
        assert!(!v.live_entry(99), "ID 128-bit com metade alta != 0 deve ser pulado");
        assert_eq!(v.files, 4);
        assert!(refresh.contains_key(&32));

        // Apagar a pasta raiz da subárvore (30) deve podar 31 e 32 imediatamente.
        assert!(apply(&mut v, &usn_v3(30, 0, 5, 0, R_DELETE | R_CLOSE, true, "Projeto_🚀"), &mut refresh));
        assert!(!v.live_entry(30));
        assert!(!v.live_entry(31));
        assert!(!v.live_entry(32));
        assert!(!refresh.contains_key(&32));
        assert!(v.live_entry(33));
        assert_eq!(v.files, 1);
    }

    fn hits(v: &Vol, q: &str) -> Vec<u32> {
        let q = Query::parse(q);
        let mut s = Scratch::new();
        (0..v.entries.len() as u32).filter(|&i| matches(v, i, &q, q.rank_term(), true, &mut s).is_some()).collect()
    }

    #[test]
    fn filters_and_path_globs() {
        let mut v = vol();
        put(&mut v, 30, 5, "Docs", true);
        put(&mut v, 31, 30, "Relatório.PDF", false);
        put(&mut v, 32, 5, "Downloads", true);
        put(&mut v, 33, 32, "x.pdf", false);
        put(&mut v, 34, 32, "sub", true);
        put(&mut v, 35, 34, "y.pdf", false);
        put(&mut v, 36, 32, "nota.txt", false);
        assert_eq!(hits(&v, "*.pdf"), vec![31, 33, 35]);
        assert_eq!(hits(&v, r"downloads\*.pdf"), vec![33, 35]);
        assert_eq!(hits(&v, r"q:\downloads\*.pdf"), vec![33, 35]);
        assert_eq!(hits(&v, r"\sub\*"), vec![35]);
        assert!(hits(&v, r"d:\downloads\*.pdf").is_empty());
        assert_eq!(hits(&v, r"downloads\sub"), vec![34, 35]);
        assert_eq!(hits(&v, "relatorio ext:pdf"), vec![31]);
        assert_eq!(hits(&v, "pasta: d"), vec![30, 32]);
        assert_eq!(hits(&v, "ext:pdf !y"), vec![31, 33]);
    }

    #[test]
    fn prune_drops_what_has_no_way_to_the_root() {
        let mut v = vol();
        put(&mut v, 30, 5, "ok", true);
        put(&mut v, 31, 30, "f", false);
        put(&mut v, 32, 33, "laço", true);
        put(&mut v, 33, 32, "laço2", true);
        put(&mut v, 34, 39, "órfão", false);
        prune(&mut v.entries, NTFS_ROOT);
        assert!(v.live_entry(30) && v.live_entry(31));
        assert!(!v.live_entry(32) && !v.live_entry(33) && !v.live_entry(34));
    }

    #[test]
    fn cap_keeps_the_right_end() {
        let mut v: Vec<u64> = (0..CAP as u64 + 5).collect();
        keep_first_by(&mut v, CAP, |a, b| b.cmp(a));
        assert_eq!((v.len(), v.iter().min()), (CAP, Some(&5)));
        let mut v: Vec<u64> = (0..CAP as u64 + 5).rev().collect();
        keep_first_by(&mut v, CAP, |a, b| a.cmp(b));
        assert_eq!(v.iter().max(), Some(&(CAP as u64 - 1)));
    }

    #[test]
    fn bloom_mask_prefilters_accented_and_glob_names() {
        let m_rel = name_mask("Relatório_2026.PDF");
        let q = Query::parse("relatorio");
        assert_ne!(q.req_mask, 0);
        assert_eq!(m_rel & q.req_mask, q.req_mask);
        // Palavra com letra ausente ('z') é rejeitada só pela máscara de 64 bits.
        let q_miss = Query::parse("zebra");
        assert_ne!(m_rel & q_miss.req_mask, q_miss.req_mask);
        // Bigramas rejeitam combinações de letras existentes fora de ordem ("cat" vs "tac").
        let m_cat = name_mask("cat");
        let q_tac = Query::parse("tac");
        assert_ne!(m_cat & q_tac.req_mask, q_tac.req_mask);
        // Glob ignora '*' e '?' ao calcular bits obrigatórios.
        let q_glob = Query::parse("*.pdf");
        assert_eq!(m_rel & q_glob.req_mask, q_glob.req_mask);
        let q_glob_miss = Query::parse("*.mkv");
        assert_ne!(m_rel & q_glob_miss.req_mask, q_glob_miss.req_mask);
    }

    #[test]
    fn size_and_date_operators_filter_entries() {
        let mut v = vol();
        put(&mut v, 30, 5, "pequeno.txt", false);
        v.entries[30].size = 20 * 1024; // 20 KB
        v.entries[30].mtime = civil_to_unix(2024, 5, 10).unwrap() as u32 + 3600;

        put(&mut v, 31, 5, "medio.bin", false);
        v.entries[31].size = 150 * (1 << 20); // 150 MB
        v.entries[31].mtime = civil_to_unix(2026, 6, 14).unwrap() as u32 + 3600; // yesterday

        put(&mut v, 32, 5, "gigante.iso", false);
        v.entries[32].size = 2 * (1 << 30); // 2 GB
        v.entries[32].mtime = civil_to_unix(2026, 6, 15).unwrap() as u32 + 7200; // today

        let now = (civil_to_unix(2026, 6, 15).unwrap() + 12 * 3600) as u64;
        let run_at = |q: &str| -> Vec<u32> {
            let parsed = Query::parse_at(q, now, 0);
            let mut s = Scratch::new();
            (0..v.entries.len() as u32).filter(|&i| matches(&v, i, &parsed, parsed.rank_term(), true, &mut s).is_some()).collect()
        };

        assert_eq!(run_at("size:>100mb"), vec![31, 32]);
        assert_eq!(run_at("tamanho:>=1gb"), vec![32]);
        assert_eq!(run_at("size:<50kb"), vec![30]);
        assert_eq!(run_at("size:10mb..500mb"), vec![31]);
        assert_eq!(run_at("dm:hoje"), vec![32]);
        assert_eq!(run_at("dm:ontem"), vec![31]);
        assert_eq!(run_at("dm:7d"), vec![31, 32]);
        assert_eq!(run_at("data:2024"), vec![30]);
        assert_eq!(run_at("dm:2026-06"), vec![31, 32]);
        assert_eq!(run_at("dm:>2026-06-14"), vec![32]);
        assert_eq!(run_at("size:>100mb dm:hoje .iso"), vec![32]);
    }

    #[test]
    fn rich_query_filters_tipo_or_vazio_and_duplicados() {
        let mut v1 = vol();
        put(&mut v1, 30, 5, "clipe.mp4", false);
        v1.entries[30].size = 5000;
        put(&mut v1, 31, 5, "foto.WEBP", false);
        v1.entries[31].size = 2000;
        put(&mut v1, 32, 5, "musica.flac", false);
        v1.entries[32].size = 8000;
        put(&mut v1, 33, 5, "contrato.docx", false);
        v1.entries[33].size = 1500;
        put(&mut v1, 34, 5, "main.rs", false);
        v1.entries[34].size = 900;
        put(&mut v1, 35, 5, "backup.7z", false);
        v1.entries[35].size = 9000;
        put(&mut v1, 36, 5, "app.exe", false);
        v1.entries[36].size = 4000;
        put(&mut v1, 37, 5, "zerado.log", false);
        v1.entries[37].size = 0;
        put(&mut v1, 38, 5, "pasta_vazia", true);
        v1.entries[38].size = 0;

        assert_eq!(hits(&v1, "tipo:video"), vec![30]);
        assert_eq!(hits(&v1, "type:image"), vec![31]);
        assert_eq!(hits(&v1, "tipo:som"), vec![32]);
        assert_eq!(hits(&v1, "tipo:doc"), vec![33]);
        assert_eq!(hits(&v1, "tipo:codigo"), vec![34]);
        assert_eq!(hits(&v1, "type:archive"), vec![35]);
        assert_eq!(hits(&v1, "tipo:exe"), vec![36]);
        assert_eq!(hits(&v1, "tipo:video|audio"), vec![30, 32]);
        assert_eq!(hits(&v1, "ext:mp4|webp"), vec![30, 31]);
        assert_eq!(hits(&v1, "clipe|contrato|backup"), vec![30, 33, 35]);
        assert_eq!(hits(&v1, "vazio:"), vec![37]);
        assert_eq!(hits(&v1, "empty:"), vec![37]);
        // Unicode que altera tamanho em bytes ao dobrar para minúsculas não pode gerar pânico.
        let _ = Query::parse("vazio:ẞ duplicados:İİİİİİİ tipo:video");

        // Segundo volume com um duplicado exato (mesmo nome dobrado e mesmo tamanho > 0) e um de tamanho diferente.
        let mut v2 = vol();
        v2.letter = 'R';
        put(&mut v2, 30, 5, "CLIPE.MP4", false);
        v2.entries[30].size = 5000;
        put(&mut v2, 31, 5, "foto.webp", false);
        v2.entries[31].size = 9999; // tamanho diferente: não é duplicado
        put(&mut v2, 32, 5, "zerado.log", false);
        v2.entries[32].size = 0; // size == 0: ignorado em duplicados

        let gen = AtomicU64::new(0);
        let r = search_vols_cap(&[v1, v2], "duplicados:", Sort::Best, false, &gen, 0, 1000, 0, CAP).unwrap();
        assert_eq!(r.total, 2);
        assert_eq!(r.hits, vec![key('Q', 30), key('R', 30)]);
    }

    #[test]
    fn relevance_ranking_prefers_exact_stem_word_boundary_depth_and_recency() {
        let mut v = vol();
        put(&mut v, 30, 5, "a", true);
        put(&mut v, 31, 30, "b", true);
        put(&mut v, 32, 31, "c", true);

        // Tier 0: nome exato
        put(&mut v, 40, 5, "note", false);
        v.entries[40].mtime = 100;
        // Tier 1: stem exato (mais raso vs mais fundo)
        put(&mut v, 41, 5, "note.txt", false);
        v.entries[41].mtime = 100;
        put(&mut v, 42, 32, "note.txt", false);
        v.entries[42].mtime = 900;
        // Tier 2: prefixo inicial com fronteira
        put(&mut v, 43, 5, "note_2026.txt", false);
        v.entries[43].mtime = 100;
        // Tier 3: fronteira interna camelCase / separador
        put(&mut v, 44, 5, "myNote.txt", false);
        v.entries[44].mtime = 200;
        put(&mut v, 45, 5, "myNote.txt", false);
        v.entries[45].mtime = 800; // mais recente vence desempate
        // Tier 4: prefixo geral sem fronteira
        put(&mut v, 46, 5, "notebook.txt", false);
        v.entries[46].mtime = 900;
        // Tier 5: substring no meio
        put(&mut v, 47, 5, "denote.txt", false);
        v.entries[47].mtime = 999;

        let gen = AtomicU64::new(0);
        let r = search_vols_cap(&[v], "note", Sort::Best, false, &gen, 0, 1000, 0, CAP).unwrap();
        let got: Vec<u32> = r.hits.into_iter().map(|k| k as u32).collect();
        assert_eq!(got, vec![40, 41, 42, 43, 45, 44, 46, 47]);
    }

    #[test]
    fn arena_sorting_handles_over_200_items_without_premature_truncation() {
        let mut v = vol();
        put(&mut v, 30, 5, "z_dir", true);
        put(&mut v, 31, 5, "a_dir", true);
        // Cria 260 arquivos: os alfabeticamente primeiros têm pior score Sort::Best (substring longa em pasta funda).
        for i in 0..260u32 {
            let id = 40 + i;
            let parent = if i % 2 == 0 { 30 } else { 31 };
            let name = if i == 255 {
                "aaa_best_alpha_item.dat".to_string()
            } else if i == 256 {
                "áab_accent_item.dat".to_string()
            } else {
                format!("item_{i:03}.dat")
            };
            put(&mut v, id, parent, &name, false);
            v.entries[id as usize].size = (i as u64 + 1) * 10;
            v.entries[id as usize].mtime = 1000 + i;
        }

        let gen = AtomicU64::new(0);
        // Com cap=5 sobre 260 itens, Sort::Name ainda devolve os 5 verdadeiros primeiros alfabeticamente!
        let by_name = search_vols_cap(&[v], "item", Sort::Name, false, &gen, 0, 2000, 0, 5).unwrap();
        assert_eq!(by_name.total, 260);
        assert_eq!(by_name.hits.len(), 5);
        assert_eq!(by_name.hits[0] as u32, 40 + 255); // aaa_best_alpha_item.dat
        assert_eq!(by_name.hits[1] as u32, 40 + 256); // áab_accent_item.dat
        assert_eq!(by_name.hits[2] as u32, 40); // item_000.dat
    }

    #[test]
    fn folder_sort_orders_by_folder_path_then_name_without_truncation() {
        let mut v = vol();
        put(&mut v, 30, 5, "zeta", true);
        put(&mut v, 31, 5, "alpha", true);
        for i in 0..220u32 {
            put(&mut v, 40 + i, 30, &format!("doc_{i:03}.txt"), false);
        }
        // Único item na pasta `alpha` (deve vir primeiro em Sort::Folder mesmo com cap=3).
        put(&mut v, 300, 31, "zzz_doc.txt", false);

        let gen = AtomicU64::new(0);
        let r = search_vols_cap(&[v], "doc", Sort::Folder, false, &gen, 0, 2000, 0, 3).unwrap();
        assert_eq!(r.total, 221);
        assert_eq!(r.hits.len(), 3);
        assert_eq!(r.hits[0] as u32, 300);
        assert_eq!(r.hits[1] as u32, 40);
        assert_eq!(r.hits[2] as u32, 41);
    }

    #[test]
    fn persistent_searcher_coalesces_and_drops_cleanly() {
        let s = Searcher::default();
        // Várias chamadas rápidas com notify = 0: worker único estacionado coalesce para a última consulta.
        for q in ["a", "ab", "abc", "abcd", "final_q"] {
            s.run(q, Sort::Best, false, 0, 0, 0);
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        let res = loop {
            if let Some(r) = s.out.lock().unwrap().take() {
                if r.query == "final_q" {
                    break Some(r);
                }
            }
            if Instant::now() >= deadline {
                break None;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(res.map(|r| r.query), Some("final_q".to_string()));
        drop(s);
    }
}

/// Teste de ponta a ponta num disco: monta o índice, cria, muda, renomeia e apaga um arquivo em
/// `dir` e confere se a pesquisa acompanha. Com administrador, testa a tabela e o diário.
#[cfg(debug_assertions)]
pub fn self_test(letter: char, dir: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let had = file_for(&store_dir(), letter).exists();
    let _ = writeln!(out, "administrador: {} · índice salvo antes: {had}", crate::startup::is_elevated());
    let t = Instant::now();
    set(true, vec![letter]);
    while !status().iter().any(|d| d.state == State::Ready) {
        if t.elapsed() > Duration::from_secs(900) {
            let _ = writeln!(out, "não ficou pronto em 15 minutos");
            return out;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let d = status().into_iter().next().unwrap();
    let _ = writeln!(out, "pronto em {} ms · {} itens · ao vivo: {} · memória {} MB", t.elapsed().as_millis(), d.files, d.live, memory() >> 20);
    let find = |q: &str| search(q, Sort::Best, false, &AtomicU64::new(0), 0).unwrap();
    for q in ["readme", "a", "ext:dll", "*.json", r"windows\system32\drivers\etc"] {
        let r = find(q);
        let _ = writeln!(out, "pesquisa {q:?}: {} em {} ms", r.total, r.ms);
    }
    let wait = || std::thread::sleep(Duration::from_secs(6));
    let name = format!("prisma_teste_{}.txt", now_secs());
    let path = PathBuf::from(dir).join(&name);
    let _ = std::fs::write(&path, b"abc");
    wait();
    let r = find(&name);
    let it = items(&r.hits).into_iter().flatten().next();
    let _ = writeln!(out, "criado: {} achado(s) · pasta {:?} · tamanho {:?}", r.total, it.as_ref().map(|i| i.folder.clone()), it.as_ref().map(|i| i.size));
    let _ = std::fs::write(&path, vec![b'x'; 50_000]);
    wait();
    let r = find(&name);
    let it = items(&r.hits).into_iter().flatten().next();
    let _ = writeln!(out, "aumentado para 50000: tamanho {:?}", it.map(|i| i.size));
    let renamed = PathBuf::from(dir).join(format!("renomeado_{name}"));
    let _ = std::fs::rename(&path, &renamed);
    wait();
    let _ = writeln!(out, "renomeado: nome velho {} · nome novo {}", find(&format!("\"{name}\" !renomeado")).total, find(&format!("renomeado_{name}")).total);
    let _ = std::fs::remove_file(&renamed);
    wait();
    let _ = writeln!(out, "apagado: {} achado(s)", find(&format!("renomeado_{name}")).total);
    let t = Instant::now();
    flush();
    let size = std::fs::metadata(file_for(&store_dir(), letter)).map_or(0, |m| m.len());
    let _ = writeln!(out, "gravado em {} ms · arquivo {} MB", t.elapsed().as_millis(), size >> 20);
    out
}

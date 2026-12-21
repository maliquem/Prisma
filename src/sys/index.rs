//! Pesquisa de arquivos pelo nome em todos os discos. Em NTFS com administrador, o índice sai
//! da tabela de arquivos do volume em segundos e fica em dia pelo diário de mudanças do
//! Windows (USN), sem varrer nada de novo. Sem NTFS ou sem administrador, percorre as pastas e
//! refaz de tempos em tempos. O índice fica salvo para a pesquisa responder logo ao abrir.

use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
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
    /// Pré-filtro de 32 bits por entrada (letras a..=z, dígitos 0..=9, pontuação/outros) em paralelo com `entries`.
    masks: Vec<u32>,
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
        if self.masks.len() <= i as usize {
            self.masks.resize(i as usize + 1, 0);
        }
        self.masks[i as usize] = name_mask(s);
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
            + self.masks.capacity() * std::mem::size_of::<u32>()
            + self.names.capacity()
    }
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
        masks: Vec<u32>,
        names: Vec<u8>,
        aborted: bool,
    }

    let mut q = VecDeque::new();
    q.push_back((0u32, PathBuf::from(format!("{letter}:\\"))));
    let state = Mutex::new(Shared {
        queue: q,
        in_flight: 1,
        entries: vec![Entry { flags: USED | DIR, ..Default::default() }],
        masks: vec![0u32],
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
                    let local_masks: Vec<u32> = entries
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
    let mut out = [0u8; 80];
    let mut got = 0u32;
    unsafe { DeviceIoControl(h.0, QUERY_USN, None, 0, Some(out.as_mut_ptr() as *mut c_void), 80, Some(&mut got), None).ok()? };
    Some((u64::from_le_bytes(out[0..8].try_into().unwrap()), i64::from_le_bytes(out[16..24].try_into().unwrap())))
}

/// Tudo o que mudou desde `from`, entregue a `each` um bloco de 64 KB por vez. Erro quer dizer que
/// o diário foi refeito ou já esqueceu: lê de novo.
fn read_journal(h: &Handle, journal: u64, mut from: i64, mut each: impl FnMut(&[u8])) -> std::result::Result<i64, ()> {
    let mut buf = vec![0u8; 1 << 16];
    for _ in 0..4096 {
        let mut input = [0u8; 40];
        input[0..8].copy_from_slice(&from.to_le_bytes());
        input[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        input[32..40].copy_from_slice(&journal.to_le_bytes());
        let mut got = 0u32;
        let ok = unsafe { DeviceIoControl(h.0, READ_USN, Some(input.as_ptr() as *const c_void), 40, Some(buf.as_mut_ptr() as *mut c_void), buf.len() as u32, Some(&mut got), None) };
        if ok.is_err() || got < 8 {
            return Err(());
        }
        let next = i64::from_le_bytes(buf[0..8].try_into().unwrap());
        if got == 8 || next == from {
            return Ok(next);
        }
        each(&buf[8..got as usize]);
        from = next;
    }
    Ok(from)
}

/// Aplica os registros do diário. Devolve os arquivos que precisam ter o tamanho lido de novo.
fn apply(v: &mut Vol, data: &[u8], refresh: &mut HashMap<u32, u64>) -> bool {
    let mut changed = false;
    let mut o = 0;
    while o + 60 <= data.len() {
        let len = u32_at(data, o) as usize;
        if len < 60 || o + len > data.len() {
            break;
        }
        let r = &data[o..o + len];
        o += len;
        if u16_at(r, 4) != 2 {
            continue;
        }
        let frn = u64_at(r, 8);
        let idx = frn as u32;
        let parent = u64_at(r, 16) as u32;
        let ts = u64_at(r, 32);
        let reason = u32_at(r, 40);
        let attr = u32_at(r, 52);
        let (nl, no) = (u16_at(r, 56) as usize, u16_at(r, 58) as usize);
        if no + nl > r.len() || idx < 24 || idx >= 1 << 28 {
            continue;
        }
        if idx as usize >= v.entries.len() {
            if idx as usize >= v.entries.capacity() {
                v.entries.reserve_exact(idx as usize + 1 - v.entries.len() + 4096);
            }
            v.entries.resize(idx as usize + 1, Entry::default());
            v.masks.resize(idx as usize + 1, 0);
        }
        let was = v.entries[idx as usize].flags & USED != 0;
        if reason & R_DELETE != 0 {
            if reason & R_CLOSE != 0 && was {
                v.entries[idx as usize].flags = 0;
                if let Some(m) = v.masks.get_mut(idx as usize) {
                    *m = 0;
                }
                v.garbage += v.entries[idx as usize].name_len as usize;
                v.files = v.files.saturating_sub(1);
                refresh.remove(&idx);
                changed = true;
            }
            continue;
        }
        if reason & R_RENAME_OLD != 0 && reason & R_RENAME_NEW == 0 {
            continue;
        }
        let w: Vec<u16> = r[no..no + nl].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        let name = String::from_utf16_lossy(&w);
        let dir = attr & 0x10 != 0;
        let e = v.entries[idx as usize];
        if !was || e.parent != parent || v.name(idx) != name {
            v.set_name(idx, &name);
            let e = &mut v.entries[idx as usize];
            e.parent = parent;
            e.flags = USED | if dir { DIR } else { 0 };
            if !was {
                e.size = 0;
                e.mtime = mft::unix_secs(ts);
                v.files += 1;
            }
            changed = true;
        }
        if !dir && reason & (R_DATA | R_CREATE | R_BASIC) != 0 {
            v.entries[idx as usize].mtime = mft::unix_secs(ts);
            if reason & R_CLOSE != 0 {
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

/// Tamanho e data de um arquivo pelo número dele na tabela, sem precisar do caminho.
fn file_info(vol: &Handle, frn: u64) -> Option<(u64, u32)> {
    unsafe {
        let d = FILE_ID_DESCRIPTOR { dwSize: std::mem::size_of::<FILE_ID_DESCRIPTOR>() as u32, Type: FileIdType, Anonymous: FILE_ID_DESCRIPTOR_0 { FileId: frn as i64 } };
        let h = Handle(OpenFileById(vol.0, &d, FILE_READ_ATTRIBUTES.0, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, None, FILE_FLAG_BACKUP_SEMANTICS).ok()?);
        let mut bi = BY_HANDLE_FILE_INFORMATION::default();
        GetFileInformationByHandle(h.0, &mut bi).ok()?;
        let ft = ((bi.ftLastWriteTime.dwHighDateTime as u64) << 32) | bi.ftLastWriteTime.dwLowDateTime as u64;
        Some((((bi.nFileSizeHigh as u64) << 32) | bi.nFileSizeLow as u64, mft::unix_secs(ft)))
    }
}

// ---------- Gravação em disco ----------

const MAGIC: &[u8; 4] = b"PRX1";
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
        f.write_all(MAGIC)?;
        f.write_all(&[v.letter as u8, v.ntfs as u8, 0, 0])?;
        f.write_all(&v.root.to_le_bytes())?;
        f.write_all(&v.serial.to_le_bytes())?;
        f.write_all(&v.journal.to_le_bytes())?;
        f.write_all(&v.next_usn.to_le_bytes())?;
        f.write_all(&v.built.to_le_bytes())?;
        f.write_all(&v.files.to_le_bytes())?;
        f.write_all(&(v.entries.len() as u32).to_le_bytes())?;
        f.write_all(&(v.names.len() as u32).to_le_bytes())?;
        f.write_all(&[0u8; 4])?;
        // Entry é repr(C) sem ponteiros: os bytes dela são o formato do arquivo.
        let raw = unsafe { std::slice::from_raw_parts(v.entries.as_ptr() as *const u8, v.entries.len() * std::mem::size_of::<Entry>()) };
        f.write_all(raw)?;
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
    if &b[0..4] != MAGIC || b[4] != letter as u8 {
        return None;
    }
    let n = u32_at(&b, 44) as usize;
    let nl = u32_at(&b, 48) as usize;
    let es = std::mem::size_of::<Entry>();
    let root = u32_at(&b, 8);
    if f.metadata().ok()?.len() != (HEADER + n * es + nl) as u64 || root as usize >= n {
        return None;
    }
    // Direto do arquivo para as listas, sem uma cópia inteira no meio.
    let mut entries = vec![Entry::default(); n];
    f.read_exact(unsafe { std::slice::from_raw_parts_mut(entries.as_mut_ptr() as *mut u8, n * es) }).ok()?;
    let mut names = vec![0u8; nl];
    f.read_exact(&mut names).ok()?;
    let mut v = Vol {
        letter,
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
    };
    v.rebuild_masks();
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
    refresh: AtomicBool::new(false),
    wipe: AtomicBool::new(false),
    thread: Mutex::new(None),
    used: AtomicU64::new(0),
    asleep: Mutex::new(Vec::new()),
});

fn active() -> bool {
    IX.wanted.lock().unwrap().0
}

fn bump() {
    IX.version.fetch_add(1, Ordering::Relaxed);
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

pub fn memory() -> usize {
    IX.vols.read().unwrap().iter().map(|v| v.memory()).sum()
}

pub fn status() -> Vec<Drive> {
    let (on, wanted) = IX.wanted.lock().unwrap().clone();
    if !on {
        return Vec::new();
    }
    let asleep = IX.asleep.lock().unwrap().clone();
    if !asleep.is_empty() {
        return asleep;
    }
    let vols = IX.vols.read().unwrap();
    let building = *IX.building.lock().unwrap();
    wanted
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
        .collect()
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
        let (journal, from) = (v.journal, v.next_usn);
        let next = read_journal(&h, journal, from, |d| {
            apply(&mut v, d, &mut refresh);
        });
        v.next_usn = next.ok()?;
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
        let mut changed = false;
        // A trava de escrita só por bloco: a pesquisa não espera o diário inteiro de uma vez.
        let next = read_journal(&h, journal, from, |d| {
            if let Some(v) = IX.vols.write().unwrap().iter_mut().find(|v| v.letter == letter) {
                changed |= apply(v, d, &mut refresh);
            }
        });
        {
            let mut vols = IX.vols.write().unwrap();
            let Some(v) = vols.iter_mut().find(|v| v.letter == letter) else { continue };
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

#[inline]
fn byte_bit(b: u8) -> u32 {
    match b {
        b'a'..=b'z' => 1u32 << (b - b'a'),
        b'0'..=b'9' => 1u32 << (26 + ((b - b'0') >> 1)),
        _ => 1u32 << 31,
    }
}

/// Máscara de presença de caracteres dobrados (32 bits):
/// `a..=z` -> bits `0..25`, `0..=9` -> bits `26..30`, pontuação/outros -> bit `31`.
pub(crate) fn name_mask(s: &str) -> u32 {
    if s.is_ascii() {
        return s.bytes().fold(0u32, |m, b| m | byte_bit(b.to_ascii_lowercase()));
    }
    let mut m = 0u32;
    for ch in s.chars() {
        if ch.is_ascii() {
            m |= byte_bit((ch as u8).to_ascii_lowercase());
            continue;
        }
        for c in ch.to_lowercase() {
            if c.is_ascii() {
                m |= byte_bit(c as u8);
            } else if let Some(plain) = fold_ch(c) {
                for b in plain.bytes() {
                    m |= byte_bit(b);
                }
            } else {
                m |= 1u32 << 31;
            }
        }
    }
    m
}

fn mask_bytes(b: &[u8]) -> u32 {
    b.iter().copied().fold(0u32, |m, x| m | byte_bit(x))
}

fn glob_mask(b: &[u8]) -> u32 {
    b.iter().copied().filter(|&x| x != b'*' && x != b'?').fold(0u32, |m, x| m | byte_bit(x))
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
    sizes: Vec<SizeFilter>,
    dates: Vec<DateFilter>,
    req_mask: u32,
    /// 1: só arquivos. 2: só pastas.
    only: u8,
}

fn local_utc_offset() -> i64 {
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

impl Query {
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
            let (not, t) = match t.strip_prefix('!') {
                Some(r) => (true, r.to_string()),
                None => (false, t),
            };
            let low = t.to_lowercase();
            let mut rest = t.as_str();
            for (pre, only) in [("pasta:", 2u8), ("folder:", 2), ("arquivo:", 1), ("file:", 1)] {
                if low.starts_with(pre) {
                    out.only = only;
                    rest = &t[pre.len()..];
                }
            }
            if low.starts_with("ext:") {
                for e in t[4..].split([';', ',']) {
                    let mut f = Vec::new();
                    fold(e.trim_start_matches('.'), &mut f);
                    if !f.is_empty() {
                        out.exts.push(f);
                    }
                }
                continue;
            }
            if let Some(arg) = low.strip_prefix("size:").or_else(|| low.strip_prefix("tamanho:")) {
                if let Some(sf) = parse_size_filter(arg, not) {
                    out.sizes.push(sf);
                }
                continue;
            }
            if let Some(arg) = low.strip_prefix("dm:").or_else(|| low.strip_prefix("data:")) {
                if let Some(df) = parse_date_filter(arg, not, now, local_off) {
                    out.dates.push(df);
                }
                continue;
            }
            if rest.is_empty() {
                continue;
            }
            let mut text = Vec::new();
            fold(&rest.replace('/', "\\"), &mut text);
            let wild = text.contains(&b'*') || text.contains(&b'?');
            let kind = match (wild, text.contains(&b'\\')) {
                (true, false) => Kind::Glob,
                (true, true) => {
                    // Sem a letra do disco, o padrão casa com o fim do caminho: `downloads\*.pdf`.
                    if text.get(1) != Some(&b':') {
                        if text[0] != b'\\' {
                            text.insert(0, b'\\');
                        }
                        text.insert(0, b'*');
                    }
                    Kind::PathGlob
                }
                (false, true) => Kind::Path,
                (false, false) => Kind::Name,
            };
            let req_mask = if !not {
                match kind {
                    Kind::Name => mask_bytes(&text),
                    Kind::Glob => glob_mask(&text),
                    Kind::Path | Kind::PathGlob => 0,
                }
            } else {
                0
            };
            out.req_mask |= req_mask;
            out.terms.push(Term { not, kind, text });
        }
        out
    }

    fn empty(&self) -> bool {
        self.terms.is_empty() && self.exts.is_empty() && self.sizes.is_empty() && self.dates.is_empty()
    }

    fn rank_term(&self) -> Option<&[u8]> {
        self.terms.iter().find(|t| !t.not && t.kind == Kind::Name).map(|t| t.text.as_slice())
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
}

/// Nota de relevância (menor é melhor), ou None se não serve.
fn matches(v: &Vol, i: u32, q: &Query, rank: Option<&[u8]>, s: &mut Scratch) -> Option<u32> {
    let e = &v.entries[i as usize];
    if e.flags & USED == 0 || i == v.root {
        return None;
    }
    let dir = e.flags & DIR != 0;
    if (q.only == 1 && dir) || (q.only == 2 && !dir) {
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
    // Pré-filtro bloom de 32 bits em 2 instruções antes de tocar `v.names` ou `fold`.
    if q.req_mask != 0 {
        let m = v.masks.get(i as usize).copied().unwrap_or(u32::MAX);
        if (m & q.req_mask) != q.req_mask {
            return None;
        }
    }
    let nb = v.name(i).as_bytes();
    if !q.exts.is_empty() {
        if dir {
            return None;
        }
        let dot = nb.iter().rposition(|&c| c == b'.')?;
        let ext = &nb[dot + 1..];
        if !q.exts.iter().any(|x| x.len() == ext.len() && ext.iter().zip(x).all(|(a, b)| a.to_ascii_lowercase() == *b)) {
            return None;
        }
    }
    let ascii = nb.is_ascii();
    let mut folded = false;
    for t in &q.terms {
        let hit = match t.kind {
            Kind::Name if ascii => has_ascii_ci(nb, &t.text),
            Kind::Name | Kind::Glob => {
                if !folded {
                    s.folded.clear();
                    fold(v.name(i), &mut s.folded);
                    folded = true;
                }
                if t.kind == Kind::Glob {
                    glob(&t.text, &s.folded)
                } else {
                    has(&s.folded, &t.text)
                }
            }
            Kind::Path | Kind::PathGlob => {
                s.path.clear();
                s.path.extend_from_slice(dir_key(v, e.parent, &mut s.memo));
                s.path.push(b'\\');
                fold(v.name(i), &mut s.path);
                if t.kind == Kind::Path {
                    has(&s.path, &t.text)
                } else {
                    glob(&t.text, &s.path)
                }
            }
        };
        if hit == t.not {
            return None;
        }
    }
    let len = (nb.len() as u32).min(0xFFFF);
    let Some(r) = rank else { return Some(len) };
    if !folded {
        s.folded.clear();
        fold(v.name(i), &mut s.folded);
    }
    let score = if s.folded == r {
        0
    } else if s.folded.starts_with(r) {
        1
    } else {
        2
    };
    Some(score << 16 | len)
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

/// Só os CAP primeiros na ordem pedida (os últimos, com `desc`), ainda fora de ordem entre si.
fn keep_first<T: Ord>(v: &mut Vec<T>, desc: bool) {
    if v.len() > CAP {
        if desc {
            v.select_nth_unstable_by(CAP, |a, b| b.cmp(a));
        } else {
            v.select_nth_unstable(CAP);
        }
        v.truncate(CAP);
    }
}

fn search(q: &str, sort: Sort, desc: bool, gen: &AtomicU64, my: u64) -> Option<Results> {
    let t0 = Instant::now();
    let query = Query::parse(q);
    if query.empty() {
        return Some(Results { query: q.to_string(), hits: Vec::new(), total: 0, ms: 0 });
    }
    touch();
    let vols = IX.vols.read().unwrap();
    const CHUNK: usize = 1 << 15;
    let chunks: Vec<(usize, usize)> = vols.iter().enumerate().flat_map(|(vi, v)| (0..v.entries.len()).step_by(CHUNK).map(move |s| (vi, s))).collect();
    let next = AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 8);
    let rank = query.rank_term();
    let parts: Vec<Vec<(u32, u64)>> = std::thread::scope(|sc| {
        let hs: Vec<_> = (0..threads)
            .map(|_| {
                sc.spawn(|| {
                    let mut out = Vec::new();
                    let mut s = Scratch { folded: Vec::new(), path: Vec::new(), memo: HashMap::new() };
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
                            memo_vol = vi;
                        }
                        let end = (start + CHUNK).min(v.entries.len());
                        for i in start as u32..end as u32 {
                            if let Some(score) = matches(v, i, &query, rank, &mut s) {
                                out.push((score, key(v.letter, i)));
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
    let mut all: Vec<(u32, u64)> = parts.into_iter().flatten().collect();
    let total = all.len();
    // shortcut: Nome e Pasta com mais de CAP acertos cortam pela nota antes de ordenar (a chave de
    // texto de milhões de acertos custaria centenas de MB); trocar se pedirem "todos por nome".
    if !matches!(sort, Sort::Size | Sort::Date) {
        keep_first(&mut all, false);
    }
    let find = |k: u64| -> Option<(&Vol, u32)> {
        let l = (k >> 32) as u8 as char;
        vols.iter().find(|v| v.letter == l).map(|v| (v, k as u32))
    };
    let mut hits: Vec<u64> = match sort {
        Sort::Best => {
            all.sort_unstable();
            all.into_iter().map(|(_, k)| k).collect()
        }
        Sort::Size | Sort::Date => {
            let mut v: Vec<(u64, u64)> = all
                .into_iter()
                .map(|(_, k)| {
                    let x = find(k).map_or(0, |(v, i)| {
                        let e = &v.entries[i as usize];
                        if sort == Sort::Size {
                            e.size
                        } else {
                            e.mtime as u64
                        }
                    });
                    (x, k)
                })
                .collect();
            // O corte vem depois da chave: cortar pela nota deixaria de fora os maiores ou os mais novos.
            keep_first(&mut v, desc);
            v.sort_unstable();
            v.into_iter().map(|(_, k)| k).collect()
        }
        Sort::Name | Sort::Folder => {
            let mut memo = HashMap::new();
            let mut v: Vec<(Vec<u8>, u64)> = all
                .into_iter()
                .map(|(_, k)| {
                    let mut s = Vec::new();
                    if let Some((v, i)) = find(k) {
                        if sort == Sort::Folder {
                            if memo.len() > 200_000 {
                                memo.clear();
                            }
                            s.extend_from_slice(dir_key(v, v.entries[i as usize].parent, &mut memo));
                            s.push(0);
                        }
                        fold(v.name(i), &mut s);
                    }
                    (s, k)
                })
                .collect();
            v.sort_unstable();
            v.into_iter().map(|(_, k)| k).collect()
        }
    };
    if desc {
        hits.reverse();
    }
    Some(Results { query: q.to_string(), hits, total, ms: t0.elapsed().as_millis() as u32 })
}

/// Uma pesquisa por vez: a nova cancela a anterior no meio.
#[derive(Clone, Default)]
pub struct Searcher {
    gen: Arc<AtomicU64>,
    pub out: Arc<Mutex<Option<Results>>>,
}

impl Searcher {
    /// O resultado chega em `out`, e `msg` avisa a janela `notify` com `tag`.
    pub fn run(&self, q: &str, sort: Sort, desc: bool, notify: isize, msg: u32, tag: usize) {
        let my = self.gen.fetch_add(1, Ordering::Relaxed) + 1;
        let (gen, out, q) = (self.gen.clone(), self.out.clone(), q.to_string());
        let _ = std::thread::Builder::new().name("pesquisa".into()).spawn(move || {
            if let Some(r) = search(&q, sort, desc, &gen, my) {
                if gen.load(Ordering::Relaxed) == my {
                    *out.lock().unwrap() = Some(r);
                    unsafe {
                        let _ = PostMessageW(Some(HWND(notify as *mut c_void)), msg, WPARAM(tag), LPARAM(0));
                    }
                }
            }
        });
    }

    pub fn clear(&self) {
        self.gen.fetch_add(1, Ordering::Relaxed);
        *self.out.lock().unwrap() = None;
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
            masks: vec![0u32; 3],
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
        let w = load(&dir, 'Q').expect("lê o que gravou");
        assert!(load(&dir, 'R').is_none());
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!((w.ntfs, w.root, w.serial, w.journal, w.next_usn, w.built, w.files), (true, 0, 0xABCD, 7, -5, 99, 2));
        assert_eq!(w.path(2), r"Q:\pasta\ação.txt");
        assert_eq!((w.entries[1].size, w.entries[2].mtime, w.entries[2].parent), (1 << 40, 34, 1));
        assert!(!w.dirty && !w.live);
    }

    /// Disco Q: com a raiz do NTFS (5) e espaço até o registro 40.
    fn vol() -> Vol {
        let mut v = Vol {
            letter: 'Q',
            ntfs: true,
            entries: vec![Entry::default(); 40],
            masks: vec![0u32; 40],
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

    fn hits(v: &Vol, q: &str) -> Vec<u32> {
        let q = Query::parse(q);
        let mut s = Scratch { folded: Vec::new(), path: Vec::new(), memo: HashMap::new() };
        (0..v.entries.len() as u32).filter(|&i| matches(v, i, &q, q.rank_term(), &mut s).is_some()).collect()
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
        keep_first(&mut v, true);
        assert_eq!((v.len(), v.iter().min()), (CAP, Some(&5)));
        let mut v: Vec<u64> = (0..CAP as u64 + 5).rev().collect();
        keep_first(&mut v, false);
        assert_eq!(v.iter().max(), Some(&(CAP as u64 - 1)));
    }

    #[test]
    fn bloom_mask_prefilters_accented_and_glob_names() {
        let m_rel = name_mask("Relatório_2026.PDF");
        let q = Query::parse("relatorio");
        assert_ne!(q.req_mask, 0);
        assert_eq!(m_rel & q.req_mask, q.req_mask);
        // Palavra com letra ausente ('z') é rejeitada só pela máscara de 32 bits.
        let q_miss = Query::parse("zebra");
        assert_ne!(m_rel & q_miss.req_mask, q_miss.req_mask);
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
            let mut s = Scratch { folded: Vec::new(), path: Vec::new(), memo: HashMap::new() };
            (0..v.entries.len() as u32).filter(|&i| matches(&v, i, &parsed, parsed.rank_term(), &mut s).is_some()).collect()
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

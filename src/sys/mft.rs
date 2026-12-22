//! Analisador de disco. Em NTFS, lê direto a tabela de arquivos do volume em vez de
//! visitar pasta por pasta, que é o que torna a análise rápida. Precisa de administrador.
//! Fora disso, percorre as pastas do jeito normal.

use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::IO::DeviceIoControl;

use super::{u16_at, u32_at, u64_at};

const NTFS_VOLUME_DATA: u32 = 0x90064;
const VOLUME_EXTENTS: u32 = 0x560000;
const CHUNK: usize = 8 << 20;
const ROOT: u32 = 5;

#[derive(Clone, Copy, Default)]
pub struct Node {
    pub parent: u32,
    pub(crate) name_off: u32,
    pub(crate) name_len: u16,
    pub(crate) flags: u8,
    pub size: u64,
    pub alloc: u64,
    pub files: u32,
}

pub(crate) const USED: u8 = 1;
pub(crate) const DIR: u8 = 2;
const DOS_NAME: u8 = 4;
pub(crate) const CLOUD: u8 = 8;

pub(crate) const CLOUD_ATTR_MASK: u32 = FILE_ATTRIBUTE_OFFLINE.0 | FILE_ATTRIBUTE_RECALL_ON_OPEN.0 | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0;
pub(crate) const REPARSE_SURROGATE_BIT: u32 = 0x2000_0000;

impl Node {
    pub fn is_dir(&self) -> bool {
        self.flags & DIR != 0
    }
    pub fn is_cloud(&self) -> bool {
        self.flags & CLOUD != 0
    }
    pub(crate) fn used(&self) -> bool {
        self.flags & USED != 0
    }
}

#[inline]
pub(crate) fn is_cloud_reparse_tag(tag: u32) -> bool {
    (tag & 0xFFFF_0FFF) == 0x9000_001A
}

#[inline]
pub(crate) fn is_cloud_placeholder(attr: u32, _reparse_tag: u32) -> bool {
    (attr & CLOUD_ATTR_MASK) != 0
}

/// Caminho com prefixo `\\?\` para suportar caminhos > 260 caracteres nas APIs Win32.
pub(crate) fn long_path_str(p: &Path) -> String {
    let s = p.to_string_lossy().replace('/', "\\");
    if s.starts_with(r"\\?\") {
        s
    } else if let Some(unc) = s.strip_prefix(r"\\") {
        format!(r"\\?\UNC\{unc}")
    } else {
        format!(r"\\?\{s}")
    }
}

/// RAII wrapper para `HANDLE` de `FindFirstFileExW`, fechando sempre via `FindClose`.
pub(crate) struct FindHandle(pub(crate) HANDLE);

impl Drop for FindHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = FindClose(self.0);
        }
    }
}

/// Confere atributos sem abrir o conteúdo do arquivo, evitando hidratar placeholders em nuvem.
/// Falha fechado (`true`) se os atributos não puderem ser lidos para evitar hidratação acidental.
pub(crate) fn path_is_cloud_placeholder(path: &Path) -> bool {
    let wide = HSTRING::from(long_path_str(path));
    let attr = unsafe { GetFileAttributesW(&wide) };
    if attr == INVALID_FILE_ATTRIBUTES {
        return true;
    }
    (attr & CLOUD_ATTR_MASK) != 0
}

/// Decodifica UTF-16LE direto para UTF-8 no buffer `out` sem alocação intermediária.
/// Fast-path ASCII + tratamento completo de pares substitutos UTF-16 e `U+FFFD` para inválidos.
pub(crate) fn push_utf16le_to_utf8(bytes: &[u8], out: &mut Vec<u8>) -> usize {
    let start = out.len();
    let len = bytes.len() & !1;
    out.reserve(len / 2);
    let mut i = 0usize;
    let mut tmp = [0u8; 4];
    while i < len {
        let u = u16::from_le_bytes([bytes[i], bytes[i + 1]]);
        if u < 0x80 {
            out.push(u as u8);
            i += 2;
        } else if (0xD800..=0xDBFF).contains(&u) {
            if i + 3 < len {
                let u2 = u16::from_le_bytes([bytes[i + 2], bytes[i + 3]]);
                if (0xDC00..=0xDFFF).contains(&u2) {
                    let cp = 0x10000 + (((u as u32 - 0xD800) << 10) | (u2 as u32 - 0xDC00));
                    let ch = char::from_u32(cp).unwrap_or('\u{FFFD}');
                    out.extend_from_slice(ch.encode_utf8(&mut tmp).as_bytes());
                    i += 4;
                    continue;
                }
            }
            out.extend_from_slice("\u{FFFD}".as_bytes());
            i += 2;
        } else if (0xDC00..=0xDFFF).contains(&u) {
            out.extend_from_slice("\u{FFFD}".as_bytes());
            i += 2;
        } else {
            let ch = char::from_u32(u as u32).unwrap_or('\u{FFFD}');
            out.extend_from_slice(ch.encode_utf8(&mut tmp).as_bytes());
            i += 2;
        }
    }
    out.len() - start
}

/// Decodifica UTF-16LE direto para um slice UTF-8 na stack sem alocar heap.
/// Devolve `None` se a saída exceder `buf.len()`.
pub(crate) fn decode_utf16le_utf8(bytes: &[u8], buf: &mut [u8]) -> Option<usize> {
    let len = bytes.len() & !1;
    let mut i = 0usize;
    let mut w = 0usize;
    let mut tmp = [0u8; 4];
    while i < len {
        let u = u16::from_le_bytes([bytes[i], bytes[i + 1]]);
        if u < 0x80 {
            if w >= buf.len() {
                return None;
            }
            buf[w] = u as u8;
            w += 1;
            i += 2;
        } else if (0xD800..=0xDBFF).contains(&u) {
            let (ch, step) = if i + 3 < len {
                let u2 = u16::from_le_bytes([bytes[i + 2], bytes[i + 3]]);
                if (0xDC00..=0xDFFF).contains(&u2) {
                    let cp = 0x10000 + (((u as u32 - 0xD800) << 10) | (u2 as u32 - 0xDC00));
                    (char::from_u32(cp).unwrap_or('\u{FFFD}'), 4)
                } else {
                    ('\u{FFFD}', 2)
                }
            } else {
                ('\u{FFFD}', 2)
            };
            let enc = ch.encode_utf8(&mut tmp).as_bytes();
            if w + enc.len() > buf.len() {
                return None;
            }
            buf[w..w + enc.len()].copy_from_slice(enc);
            w += enc.len();
            i += step;
        } else if (0xDC00..=0xDFFF).contains(&u) {
            let enc = "\u{FFFD}".as_bytes();
            if w + enc.len() > buf.len() {
                return None;
            }
            buf[w..w + enc.len()].copy_from_slice(enc);
            w += enc.len();
            i += 2;
        } else {
            let ch = char::from_u32(u as u32).unwrap_or('\u{FFFD}');
            let enc = ch.encode_utf8(&mut tmp).as_bytes();
            if w + enc.len() > buf.len() {
                return None;
            }
            buf[w..w + enc.len()].copy_from_slice(enc);
            w += enc.len();
            i += 2;
        }
    }
    Some(w)
}

/// Decodifica UTF-16LE para `&str` usando buffer na stack para nomes até 256 unidades UTF-16
/// (100% dos nomes NTFS válidos) e recorre ao `heap` somente para entradas excepcionalmente longas.
pub(crate) fn decode_utf16le_buf<'a>(bytes: &[u8], stack: &'a mut [u8; 1024], heap: &'a mut Vec<u8>) -> &'a str {
    if bytes.len() <= 512 {
        if let Some(n) = decode_utf16le_utf8(bytes, stack) {
            return std::str::from_utf8(&stack[..n]).unwrap_or("");
        }
    }
    heap.clear();
    push_utf16le_to_utf8(bytes, heap);
    std::str::from_utf8(heap).unwrap_or("")
}

/// Decodifica slice UTF-16 nativo direto para UTF-8 em `out` sem alocação intermediária.
pub(crate) fn push_utf16_to_utf8(units: &[u16], out: &mut Vec<u8>) -> usize {
    let start = out.len();
    out.reserve(units.len());
    let mut i = 0usize;
    let mut tmp = [0u8; 4];
    while i < units.len() {
        let u = units[i];
        if u < 0x80 {
            out.push(u as u8);
            i += 1;
        } else if (0xD800..=0xDBFF).contains(&u) {
            if i + 1 < units.len() {
                let u2 = units[i + 1];
                if (0xDC00..=0xDFFF).contains(&u2) {
                    let cp = 0x10000 + (((u as u32 - 0xD800) << 10) | (u2 as u32 - 0xDC00));
                    let ch = char::from_u32(cp).unwrap_or('\u{FFFD}');
                    out.extend_from_slice(ch.encode_utf8(&mut tmp).as_bytes());
                    i += 2;
                    continue;
                }
            }
            out.extend_from_slice("\u{FFFD}".as_bytes());
            i += 1;
        } else if (0xDC00..=0xDFFF).contains(&u) {
            out.extend_from_slice("\u{FFFD}".as_bytes());
            i += 1;
        } else {
            let ch = char::from_u32(u as u32).unwrap_or('\u{FFFD}');
            out.extend_from_slice(ch.encode_utf8(&mut tmp).as_bytes());
            i += 1;
        }
    }
    out.len() - start
}

pub struct TypeStat {
    pub ext: String,
    pub size: u64,
    pub files: u32,
}

pub struct Scan {
    pub drive: char,
    pub nodes: Vec<Node>,
    pub root: u32,
    names: Vec<u8>,
    first: Vec<u32>,
    list: Vec<u32>,
    pub types: Vec<TypeStat>,
    pub files: u64,
    pub elapsed: Duration,
    pub used_mft: bool,
    /// Maiores arquivos do disco, do maior para o menor.
    pub largest: Vec<u32>,
    /// Muda quando uma pasta é lida de novo ou a análise é outra: listas guardadas fora ficam velhas.
    pub version: u32,
}

static VERSION: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

fn next_version() -> u32 {
    VERSION.fetch_add(1, Ordering::Relaxed)
}

/// Extensão como a lista de tipos agrupa (sem o ponto); vazia quando não tem ou é longa demais.
fn ext(name: &str) -> &str {
    name.rsplit_once('.').map(|e| e.1).filter(|e| e.len() <= 12).unwrap_or("")
}

/// Pastas e arquivos lidos do disco, com a pasta lida no índice 0.
pub(crate) struct Walked {
    nodes: Vec<Node>,
    names: Vec<u8>,
    /// Pastas que não abriram (sem permissão ou apagadas no meio da leitura).
    denied: Vec<u32>,
}

impl Scan {
    pub fn name(&self, i: u32) -> &str {
        let n = &self.nodes[i as usize];
        let s = n.name_off as usize;
        std::str::from_utf8(&self.names[s..s + n.name_len as usize]).unwrap_or("?")
    }

    pub fn children(&self, i: u32) -> &[u32] {
        let (a, b) = (self.first[i as usize] as usize, self.first[i as usize + 1] as usize);
        &self.list[a..b]
    }

    pub fn path(&self, mut i: u32) -> String {
        let mut parts = Vec::new();
        for _ in 0..512 {
            if i == self.root {
                break;
            }
            parts.push(self.name(i).to_string());
            i = self.nodes[i as usize].parent;
        }
        parts.reverse();
        format!("{}:\\{}", self.drive, parts.join("\\"))
    }

    /// Pasta pelo caminho completo, sem diferença de maiúsculas, se ela está neste disco.
    pub fn find(&self, path: &str) -> Option<u32> {
        let (letter, rest) = path.split_once(':')?;
        if !letter.eq_ignore_ascii_case(&self.drive.to_string()) {
            return None;
        }
        let mut cur = self.root;
        for part in rest.split('\\').filter(|p| !p.is_empty()) {
            let part = part.to_lowercase();
            cur = *self.children(cur).iter().find(|&&k| self.exists(k) && self.nodes[k as usize].is_dir() && self.name(k).to_lowercase() == part)?;
        }
        Some(cur)
    }

    /// Soma tudo pelas pastas e monta os índices depois de ler os arquivos.
    fn finish(&mut self) {
        let n = self.nodes.len();
        for i in 0..n {
            let nd = self.nodes[i];
            if !nd.used() {
                continue;
            }
            if i as u32 != self.root && !self.nodes[nd.parent as usize].used() {
                self.nodes[i].parent = self.root;
            }
            if nd.is_dir() {
                continue;
            }
            let mut p = self.nodes[i].parent;
            for _ in 0..512 {
                let d = &mut self.nodes[p as usize];
                d.size += nd.size;
                d.alloc += nd.alloc;
                d.files += 1;
                if p == self.root {
                    break;
                }
                p = d.parent;
            }
        }
        self.index();
        self.count_types();
        self.top_files();
    }

    /// Conta os arquivos e soma os tipos (os 100 maiores) usando chave fixa na stack,
    /// alocando `String` apenas para os 100 resultados finais.
    fn count_types(&mut self) {
        let mut types: HashMap<[u8; 12], (u8, u64, u32)> = HashMap::with_capacity(256);
        self.files = 0;
        for i in 0..self.nodes.len() as u32 {
            let nd = self.nodes[i as usize];
            if !nd.used() || nd.is_dir() {
                continue;
            }
            self.files += 1;
            let raw_ext = ext(self.name(i)).as_bytes();
            let mut key = [0u8; 12];
            let len = raw_ext.len().min(12);
            for j in 0..len {
                key[j] = raw_ext[j].to_ascii_lowercase();
            }
            let e = types.entry(key).or_insert((len as u8, 0, 0));
            e.1 += nd.size;
            e.2 += 1;
        }
        let mut entries: Vec<([u8; 12], u8, u64, u32)> = types.into_iter().map(|(k, (len, sz, cnt))| (k, len, sz, cnt)).collect();
        if entries.len() > 100 {
            entries.select_nth_unstable_by_key(99, |s| std::cmp::Reverse(s.2));
            entries.truncate(100);
        }
        entries.sort_unstable_by_key(|s| std::cmp::Reverse(s.2));
        self.types = entries
            .into_iter()
            .map(|(k, len, size, files)| TypeStat {
                ext: String::from_utf8_lossy(&k[..len as usize]).into_owned(),
                size,
                files,
            })
            .collect();
    }

    /// Filhos de cada pasta, do maior para o menor.
    fn index(&mut self) {
        let n = self.nodes.len();
        let mut count = vec![0u32; n + 1];
        for (i, nd) in self.nodes.iter().enumerate() {
            if nd.used() && i as u32 != self.root {
                count[nd.parent as usize] += 1;
            }
        }
        let mut first = vec![0u32; n + 1];
        for i in 0..n {
            first[i + 1] = first[i] + count[i];
        }
        let mut list = vec![0u32; first[n] as usize];
        let mut pos = first.clone();
        for (i, nd) in self.nodes.iter().enumerate() {
            if nd.used() && i as u32 != self.root {
                list[pos[nd.parent as usize] as usize] = i as u32;
                pos[nd.parent as usize] += 1;
            }
        }
        let nodes = &self.nodes;
        for i in 0..n {
            let (a, b) = (first[i] as usize, first[i + 1] as usize);
            if b - a > 1 {
                list[a..b].sort_unstable_by_key(|c| std::cmp::Reverse(nodes[*c as usize].size));
            }
        }
        self.first = first;
        self.list = list;
    }

    /// Os 500 maiores arquivos.
    fn top_files(&mut self) {
        let nodes = &self.nodes;
        let mut files: Vec<u32> = (0..nodes.len() as u32).filter(|i| nodes[*i as usize].used() && !nodes[*i as usize].is_dir()).collect();
        let key = |i: &u32| std::cmp::Reverse(nodes[*i as usize].size);
        if files.len() > 500 {
            files.select_nth_unstable_by_key(499, key);
            files.truncate(500);
        }
        files.sort_unstable_by_key(key);
        self.largest = files;
    }

    pub fn exists(&self, i: u32) -> bool {
        self.nodes[i as usize].used()
    }

    /// Tira um item da análise depois de apagado, sem refazer a leitura.
    pub fn forget(&mut self, i: u32) {
        if (i as usize) >= self.nodes.len() {
            return;
        }
        let n = self.nodes[i as usize];
        if !n.used() {
            return;
        }
        let count = if n.is_dir() { n.files } else { 1 };
        let mut p = n.parent;
        for _ in 0..512 {
            let d = &mut self.nodes[p as usize];
            d.size = d.size.saturating_sub(n.size);
            d.alloc = d.alloc.saturating_sub(n.alloc);
            d.files = d.files.saturating_sub(count);
            if p == self.root {
                break;
            }
            p = d.parent;
        }
        self.files = self.files.saturating_sub(count as u64);
        self.unmark(i, &[]);
        self.sort_types();
        let nodes = &self.nodes;
        self.largest.retain(|f| nodes[*f as usize].used());
        self.version = next_version();
    }

    /// Desmarca o item e tudo dentro dele (menos `keep`), tirando os arquivos da lista de tipos.
    fn unmark(&mut self, i: u32, keep: &[u32]) {
        let mut stack = vec![i];
        while let Some(c) = stack.pop() {
            if keep.contains(&c) {
                continue;
            }
            let n = self.nodes[c as usize];
            self.nodes[c as usize].flags &= !USED;
            if n.is_dir() {
                stack.extend_from_slice(self.children(c));
            } else if n.used() {
                let e = ext(self.name(c)).to_ascii_lowercase();
                if let Some(t) = self.types.iter_mut().find(|t| t.ext == e) {
                    t.size = t.size.saturating_sub(n.size);
                    t.files = t.files.saturating_sub(1);
                }
            }
        }
    }

    fn sort_types(&mut self) {
        self.types.retain(|t| t.files > 0);
        self.types.sort_unstable_by_key(|s| std::cmp::Reverse(s.size));
    }

    /// Troca o conteúdo da pasta `dir` pelo que foi lido de novo do disco. A diferença de
    /// tamanho sobe pelas pastas acima até a raiz; o resto da análise fica como estava.
    /// shortcut: a leitura por pastas conta cada hard link e usa o tamanho lógico; numa análise pela
    /// tabela do NTFS a pasta pode mudar um pouco de tamanho. Analisar o disco de novo acerta.
    pub(crate) fn replace(&mut self, dir: u32, w: Walked) {
        if w.denied.contains(&0) {
            return; // a própria pasta não abriu: fica como estava
        }
        let base = self.nodes.len() as u32;
        // Subpastas que não abriram agora (sem permissão) ficam com o que a análise já tinha.
        let here = self.path(dir);
        let twins: Vec<(u32, u32)> = w
            .denied
            .iter()
            .filter_map(|&l| {
                let mut rel = Vec::new();
                let mut i = l;
                while i != 0 {
                    let n = w.nodes[i as usize];
                    rel.push(std::str::from_utf8(&w.names[n.name_off as usize..][..n.name_len as usize]).unwrap_or("?"));
                    i = n.parent;
                }
                rel.reverse();
                self.find(&format!("{here}\\{}", rel.join("\\"))).map(|o| (base + l - 1, o))
            })
            .collect();
        let keep: Vec<u32> = twins.iter().flat_map(|t| self.children(t.1).iter().copied()).collect();
        for k in self.children(dir).to_vec() {
            self.unmark(k, &keep);
        }
        let old = self.nodes[dir as usize];
        let off = self.names.len() as u32;
        self.names.extend_from_slice(&w.names);
        for mut n in w.nodes.into_iter().skip(1) {
            n.parent = if n.parent == 0 { dir } else { base + n.parent - 1 };
            n.name_off += off;
            self.nodes.push(n);
        }
        for &(n, o) in &twins {
            for c in self.children(o).to_vec() {
                self.nodes[c as usize].parent = n;
            }
            let od = self.nodes[o as usize];
            let d = &mut self.nodes[n as usize];
            (d.size, d.alloc, d.files) = (od.size, od.alloc, od.files);
        }
        let d = &mut self.nodes[dir as usize];
        (d.size, d.alloc, d.files) = (0, 0, 0);
        // Na leitura, cada filho vem depois da pasta dele: de trás para frente, as somas fecham.
        for i in (base as usize..self.nodes.len()).rev() {
            let n = self.nodes[i];
            let p = &mut self.nodes[n.parent as usize];
            p.size += n.size;
            p.alloc += n.alloc;
            p.files += if n.is_dir() { n.files } else { 1 };
        }
        let new = self.nodes[dir as usize];
        let mut p = dir;
        for _ in 0..512 {
            if p == self.root {
                break;
            }
            p = self.nodes[p as usize].parent;
            let a = &mut self.nodes[p as usize];
            a.size = a.size.saturating_sub(old.size) + new.size;
            a.alloc = a.alloc.saturating_sub(old.alloc) + new.alloc;
            a.files = a.files.saturating_sub(old.files) + new.files;
        }
        self.index();
        self.count_types();
        self.top_files();
        self.version = next_version();
    }

    /// Arquivos com a extensão `e` (como em `types`), do maior para o menor.
    pub fn files_of(&self, e: &str) -> Vec<u32> {
        let nodes = &self.nodes;
        let mut v: Vec<u32> = (0..nodes.len() as u32)
            .filter(|&i| nodes[i as usize].used() && !nodes[i as usize].is_dir() && ext(self.name(i)).eq_ignore_ascii_case(e))
            .collect();
        v.sort_unstable_by_key(|i| std::cmp::Reverse(nodes[*i as usize].size));
        v
    }
}

/// Itens que o Windows precisa: o Prisma não oferece apagar.
pub fn protected(path: &str) -> bool {
    let low = path.to_ascii_lowercase();
    let tail = low.get(3..).unwrap_or("");
    let first = tail.split('\\').next().unwrap_or("");
    tail.is_empty()
        || first.starts_with('$')
        || matches!(first, "windows" | "program files" | "program files (x86)" | "programdata" | "users" | "system volume information" | "recovery" | "boot" | "efi")
            && !tail.contains('\\')
        || tail.starts_with("windows\\")
        || matches!(first, "pagefile.sys" | "hiberfil.sys" | "swapfile.sys" | "bootmgr")
}

/// Arquivo que o Prisma não apaga para sempre: os protegidos e tudo dentro das pastas de programas.
pub fn system_file(path: &str) -> bool {
    let low = path.to_ascii_lowercase();
    let first = low.get(3..).unwrap_or("").split('\\').next().unwrap_or("");
    protected(path) || matches!(first, "program files" | "program files (x86)" | "programdata")
}

/// Leitura crua de um volume. Alguns volumes recusam leitura direta; nesses,
/// o mesmo conteúdo é lido pelo disco físico, somando o início da partição.
struct Raw {
    h: HANDLE,
    base: u64,
}

impl Raw {
    fn read(&self, off: u64, buf: &mut [u8]) -> bool {
        unsafe {
            if SetFilePointerEx(self.h, (self.base + off) as i64, None, FILE_BEGIN).is_err() {
                return false;
            }
            let mut got = 0;
            ReadFile(self.h, Some(buf), Some(&mut got), None).is_ok() && got as usize == buf.len()
        }
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.h);
        }
    }
}

fn open_raw(path: &str) -> Option<HANDLE> {
    unsafe {
        CreateFileW(
            &HSTRING::from(path),
            GENERIC_READ.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_NO_BUFFERING | FILE_FLAG_SEQUENTIAL_SCAN,
            None,
        )
        .ok()
    }
}

fn open_physical(volume: HANDLE) -> Option<Raw> {
    unsafe {
        let mut b = [0u8; 256];
        let mut got = 0;
        DeviceIoControl(volume, VOLUME_EXTENTS, None, 0, Some(b.as_mut_ptr() as *mut c_void), 256, Some(&mut got), None).ok()?;
        if u32_at(&b, 0) != 1 {
            return None;
        }
        let h = open_raw(&format!("\\\\.\\PhysicalDrive{}", u32_at(&b, 8)))?;
        Some(Raw { h, base: u64_at(&b, 16) })
    }
}

/// Buffer alinhado, exigência da leitura direta de volume.
struct Aligned {
    raw: Vec<u8>,
    off: usize,
}

impl Aligned {
    fn new(n: usize) -> Self {
        let raw = vec![0u8; n + 4096];
        let off = (4096 - raw.as_ptr() as usize % 4096) % 4096;
        Self { raw, off }
    }
    fn get(&mut self, n: usize) -> &mut [u8] {
        &mut self.raw[self.off..self.off + n]
    }
}

fn fixup(r: &mut [u8]) -> bool {
    if r.len() < 48 || &r[..4] != b"FILE" {
        return false;
    }
    let off = u16_at(r, 4) as usize;
    let count = u16_at(r, 6) as usize;
    if count == 0 || off + count * 2 > r.len() {
        return false;
    }
    for i in 1..count {
        let end = i * 512;
        if end > r.len() {
            break;
        }
        // Setor que não termina com o número da gravação: registro lido no meio de uma escrita.
        if r[end - 2..end] != r[off..off + 2] {
            return false;
        }
        r[end - 2] = r[off + i * 2];
        r[end - 1] = r[off + i * 2 + 1];
    }
    true
}

/// Atributos do registro: (tipo, início, comprimento).
fn attrs(r: &[u8]) -> Vec<(u32, usize, usize)> {
    let mut out = Vec::with_capacity(8);
    let mut o = u16_at(r, 20) as usize;
    while o + 16 <= r.len() {
        let t = u32_at(r, o);
        if t == 0xFFFF_FFFF {
            break;
        }
        let len = u32_at(r, o + 4) as usize;
        // Cabeçalho inteiro ou nada: residente tem 24 bytes, não residente 64.
        let min = if r[o + 8] == 0 { 24 } else { 64 };
        if len < min || o + len > r.len() {
            break;
        }
        out.push((t, o, len));
        o += len;
    }
    out
}

/// `n` bytes a partir de `at`: a leitura direta só aceita blocos alinhados de 4 KB.
fn read_span(raw: &Raw, buf: &mut Aligned, at: u64, n: usize) -> Option<Vec<u8>> {
    let cap = buf.raw.len() - 4096;
    let (low, skip) = (at & !4095, (at & 4095) as usize);
    if n > cap {
        return None;
    }
    let len = (skip + n + 4095) & !4095;
    if len > cap || !raw.read(low, buf.get(len)) {
        return None;
    }
    Some(buf.get(len)[skip..skip + n].to_vec())
}

/// Onde fica no volume o byte `pos` da tabela, pelos pedaços dela.
fn locate(runs: &[(i64, u64)], mut pos: u64, cluster: u64) -> Option<u64> {
    for &(lcn, clusters) in runs {
        let bytes = clusters.saturating_mul(cluster);
        if pos < bytes {
            return (lcn >= 0).then(|| (lcn as u64).saturating_mul(cluster) + pos);
        }
        pos -= bytes;
    }
    None
}

/// Pedaços dos dados da tabela depois do VCN 0, pela lista de atributos: (registro, VCN inicial).
/// Um registro pode ter mais de um pedaço, e cada um aparece na lista.
fn list_extents(l: &[u8]) -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 26 <= l.len() {
        let rl = u16_at(l, i + 4) as usize;
        if rl == 0 {
            break;
        }
        let vcn = u64_at(l, i + 8);
        if u32_at(l, i) == 0x80 && vcn != 0 {
            out.push((u64_at(l, i + 16) & 0xFFFF_FFFF_FFFF, vcn));
        }
        i += rl;
    }
    out
}

fn decode_runs(a: &[u8], out: &mut Vec<(i64, u64)>) {
    let mut o = u16_at(a, 32) as usize;
    let mut lcn = 0i64;
    while o < a.len() && a[o] != 0 {
        let (l, f) = ((a[o] & 15) as usize, (a[o] >> 4) as usize);
        o += 1;
        if o + l + f > a.len() || l > 8 || f > 8 {
            return;
        }
        let mut len = 0u64;
        for i in 0..l {
            len |= (a[o + i] as u64) << (i * 8);
        }
        o += l;
        if f == 0 {
            out.push((-1, len));
        } else {
            let mut d = 0i64;
            for i in 0..f {
                d |= (a[o + i] as i64) << (i * 8);
            }
            if a[o + f - 1] & 0x80 != 0 && f < 8 {
                d |= -1i64 << (f * 8);
            }
            lcn += d;
            out.push((lcn, len));
        }
        o += f;
    }
}

struct Parser {
    nodes: Vec<Node>,
    names: Vec<u8>,
    /// Data de modificação em segundos desde 1970, só quando quem pediu precisa.
    times: Vec<u32>,
}

/// FILETIME em segundos desde 1970.
pub(crate) fn unix_secs(ft: u64) -> u32 {
    (ft / 10_000_000).saturating_sub(11_644_473_600).min(u32::MAX as u64) as u32
}

impl Parser {
    fn record(&mut self, idx: u32, r: &[u8]) {
        let flags = u16_at(r, 22);
        if flags & 1 == 0 {
            return;
        }
        let base = (u64_at(r, 32) & 0xFFFF_FFFF_FFFF) as usize;
        let id = if base != 0 { base } else { idx as usize };
        if id >= self.nodes.len() {
            return;
        }
        let node = &mut self.nodes[id];
        if base == 0 {
            node.flags |= USED;
            if flags & 2 != 0 {
                node.flags |= DIR;
            }
        }
        for (t, o, len) in attrs(r) {
            let a = &r[o..o + len];
            match t {
                0x10 if a[8] == 0 => {
                    let v = u16_at(a, 20) as usize;
                    if !self.times.is_empty() && v + 16 <= a.len() {
                        self.times[id] = unix_secs(u64_at(a, v + 8));
                    }
                    if v + 36 <= a.len() {
                        let file_attrs = u32_at(a, v + 32);
                        if (file_attrs & CLOUD_ATTR_MASK) != 0 && !self.nodes[id].is_dir() {
                            self.nodes[id].flags |= CLOUD;
                            self.nodes[id].alloc = 0;
                        }
                    }
                }
                0x30 if a[8] == 0 => {
                    let v = u16_at(a, 20) as usize;
                    let vl = u32_at(a, 16) as usize;
                    if vl < 66 || v + vl > a.len() {
                        continue;
                    }
                    let d = &a[v..v + vl];
                    let nl = d[64] as usize;
                    let ns = d[65];
                    if 66 + nl * 2 > d.len() {
                        continue;
                    }
                    let node = &mut self.nodes[id];
                    let replace = node.name_len == 0 || (node.flags & DOS_NAME != 0 && ns != 2);
                    if !replace {
                        continue;
                    }
                    node.parent = (u64_at(d, 0) & 0xFFFF_FFFF) as u32;
                    if ns == 2 {
                        node.flags |= DOS_NAME;
                    } else {
                        node.flags &= !DOS_NAME;
                    }
                    node.name_off = self.names.len() as u32;
                    let written = push_utf16le_to_utf8(&d[66..66 + nl * 2], &mut self.names);
                    let clamped = written.min(u16::MAX as usize);
                    if written > clamped {
                        self.names.truncate(node.name_off as usize + clamped);
                    }
                    node.name_len = clamped as u16;
                }
                0x80 if a[9] == 0 => {
                    let node = &mut self.nodes[id];
                    let is_cloud = node.flags & CLOUD != 0;
                    if a[8] == 0 {
                        let v = u32_at(a, 16) as u64;
                        node.size = v;
                        node.alloc = if is_cloud { 0 } else { v };
                    } else if u64_at(a, 16) == 0 && a.len() >= 64 {
                        node.size = u64_at(a, 48);
                        if is_cloud {
                            node.alloc = 0;
                        } else {
                            let compressed = u16_at(a, 12) & 0x8001 != 0 && a.len() >= 72;
                            node.alloc = if compressed { u64_at(a, 64) } else { u64_at(a, 40) };
                        }
                    }
                }
                0xC0 if a[8] == 0 => {
                    let v = u16_at(a, 20) as usize;
                    let vl = u32_at(a, 16) as usize;
                    if vl >= 4 && v + 4 <= a.len() && is_cloud_reparse_tag(u32_at(a, v)) {
                        let node = &mut self.nodes[id];
                        // Arquivos OneDrive/CfAPI hidratados mantêm IO_REPARSE_TAG_CLOUD mas têm alocação real em disco.
                        if !node.is_dir() && node.alloc == 0 && node.size > 0 {
                            node.flags |= CLOUD;
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

#[derive(Default)]
pub struct Progress {
    pub done: AtomicU64,
    pub total: AtomicU64,
    pub running: AtomicBool,
    pub cancel: AtomicBool,
}

/// A tabela crua do volume, sem as somas da análise.
pub(crate) struct Table {
    pub nodes: Vec<Node>,
    pub names: Vec<u8>,
    pub times: Vec<u32>,
}

fn scan_mft(drive: char, p: &Progress) -> Option<Scan> {
    let t0 = Instant::now();
    let t = read_table(drive, p, false)?;
    let mut s = Scan {
        drive,
        nodes: t.nodes,
        root: ROOT,
        names: t.names,
        first: Vec::new(),
        list: Vec::new(),
        types: Vec::new(),
        files: 0,
        elapsed: Duration::ZERO,
        used_mft: true,
        largest: Vec::new(),
        version: next_version(),
    };
    s.nodes[ROOT as usize].flags |= USED | DIR;
    s.nodes[ROOT as usize].parent = ROOT;
    s.finish();
    s.elapsed = t0.elapsed();
    Some(s)
}

pub(crate) fn read_table(drive: char, p: &Progress, with_times: bool) -> Option<Table> {
    unsafe {
        let vol = Raw { h: open_raw(&format!("\\\\.\\{drive}:"))?, base: 0 };
        let mut info = [0u8; 128];
        let mut got = 0;
        DeviceIoControl(vol.h, NTFS_VOLUME_DATA, None, 0, Some(info.as_mut_ptr() as *mut c_void), 128, Some(&mut got), None).ok()?;
        let cluster = u32_at(&info, 44) as u64;
        let rec = u32_at(&info, 48) as usize;
        let mft_len = u64_at(&info, 56);
        let mft_lcn = u64_at(&info, 64);
        if rec < 48 || rec > CHUNK || !rec.is_power_of_two() || cluster == 0 {
            return None;
        }
        let mut buf = Aligned::new(CHUNK.max(rec * 8));
        let first_len = rec.max(4096);
        let start = mft_lcn * cluster;
        let mut direct = vol.read(start, buf.get(first_len));
        let physical = if direct { None } else { open_physical(vol.h) };
        if let Some(r) = &physical {
            direct = r.read(start, buf.get(first_len));
        }
        if !direct {
            return None;
        }
        let raw = physical.as_ref().unwrap_or(&vol);
        let mut first = buf.get(rec).to_vec();
        if !fixup(&mut first) {
            return None;
        }
        let mut runs: Vec<(i64, u64)> = Vec::new();
        let mut list_attr = None;
        for (t, o, len) in attrs(&first) {
            let a = &first[o..o + len];
            if t == 0x80 && a[8] != 0 && a[9] == 0 {
                decode_runs(a, &mut runs);
            } else if t == 0x20 {
                list_attr = Some((o, len));
            }
        }
        // Tabela muito fragmentada continua em registros de extensão, listados no atributo 0x20.
        if let Some((o, len)) = list_attr {
            let a = &first[o..o + len];
            let list = if a[8] == 0 {
                let v = (u16_at(a, 20) as usize).min(a.len());
                a[v..(v + u32_at(a, 16) as usize).min(a.len())].to_vec()
            } else {
                // Lista grande demais para o registro: fica nos pedaços dela no disco.
                let mut lr = Vec::new();
                decode_runs(a, &mut lr);
                let mut l = Vec::new();
                for (lcn, clusters) in lr {
                    if lcn < 0 {
                        return None;
                    }
                    l.extend(read_span(raw, &mut buf, (lcn as u64).saturating_mul(cluster), clusters.saturating_mul(cluster) as usize)?);
                }
                l.truncate(u64_at(a, 48) as usize);
                l
            };
            for (number, vcn) in list_extents(&list) {
                // Extensão ilegível deixaria a tabela pela metade sem aviso: o caminho lento cobre.
                let mut r = read_span(raw, &mut buf, locate(&runs, number * rec as u64, cluster)?, rec)?;
                if !fixup(&mut r) {
                    return None;
                }
                // Só o pedaço que a entrada aponta: ler o registro inteiro repetiria os outros.
                for (t, o, l) in attrs(&r) {
                    if t == 0x80 && r[o + 8] != 0 && u64_at(&r, o + 16) == vcn {
                        decode_runs(&r[o..o + l], &mut runs);
                    }
                }
            }
        }
        if runs.iter().fold(0u64, |s, r| s.saturating_add(r.1)).saturating_mul(cluster) < mft_len {
            return None;
        }

        let total = (mft_len / rec as u64) as usize;
        if total <= ROOT as usize {
            return None;
        }
        p.total.store(total as u64, Ordering::Relaxed);
        let times = if with_times { vec![0u32; total + 1] } else { Vec::new() };
        let parser = Parser { nodes: vec![Node::default(); total + 1], names: Vec::with_capacity(total * 24), times };
        let step = (CHUNK / rec) * rec;
        let buf_cap = CHUNK.max(rec * 8);
        let buf1 = Aligned::new(buf_cap);

        // Pipeline duplo de 8 MiB: a thread leitora faz prefetch do bloco N+1 enquanto o parser
        // executa fixup + decodificação zero-alloc no bloco N.
        let (empty_tx, empty_rx) = mpsc::sync_channel::<Aligned>(2);
        let (filled_tx, filled_rx) = mpsc::sync_channel::<(Aligned, usize, u32)>(2);
        let _ = empty_tx.send(buf);
        let _ = empty_tx.send(buf1);

        let mut cancelled = false;
        let parser = std::thread::scope(|sc| {
            let worker = sc.spawn(move || {
                let mut parser = parser;
                while let Ok((mut b, n, mut ridx)) = filled_rx.recv() {
                    if !p.cancel.load(Ordering::Relaxed) {
                        for r in b.get(n).chunks_exact_mut(rec) {
                            if (ridx as usize) < total && fixup(r) {
                                parser.record(ridx, r);
                            }
                            ridx += 1;
                        }
                        p.done.store(ridx as u64, Ordering::Relaxed);
                    }
                    let _ = empty_tx.send(b);
                }
                parser
            });

            let mut idx = 0u32;
            let mut spare: Option<Aligned> = None;
            'runs: for &(lcn, clusters) in &runs {
                let mut off = 0u64;
                let bytes = clusters.saturating_mul(cluster);
                while off < bytes && (idx as usize) < total {
                    if p.cancel.load(Ordering::Relaxed) {
                        cancelled = true;
                        break 'runs;
                    }
                    let n = ((bytes - off) as usize).min(step);
                    if lcn < 0 {
                        idx += (n / rec) as u32;
                        off += n as u64;
                        continue;
                    }
                    let mut b = match spare.take() {
                        Some(buf) => buf,
                        None => match empty_rx.recv() {
                            Ok(buf) => buf,
                            Err(_) => {
                                cancelled = true;
                                break 'runs;
                            }
                        },
                    };
                    // Setor defeituoso não derruba a análise: reaproveita o buffer localmente, pula o trecho e segue.
                    if !raw.read((lcn as u64).saturating_mul(cluster).saturating_add(off), b.get(n)) {
                        spare = Some(b);
                        idx += (n / rec) as u32;
                        off += n as u64;
                        continue;
                    }
                    if filled_tx.send((b, n, idx)).is_err() {
                        cancelled = true;
                        break 'runs;
                    }
                    idx += (n / rec) as u32;
                    off += n as u64;
                }
            }
            drop(filled_tx);
            worker.join().ok()
        })?;
        if cancelled || p.cancel.load(Ordering::Relaxed) {
            return None;
        }
        Some(Table { nodes: parser.nodes, names: parser.names, times: parser.times })
    }
}

/// Entrada crua de diretório lida direto de `WIN32_FIND_DATAW` sem abrir cada arquivo.
pub(crate) struct WalkEntry {
    pub name_off: u32,
    pub name_len: u16,
    pub is_dir: bool,
    pub is_surrogate: bool,
    pub is_cloud: bool,
    pub size: u64,
    pub alloc: u64,
    pub mtime: u32,
}

fn compressed_file_size(path: &Path) -> Option<u64> {
    let wide = HSTRING::from(long_path_str(path));
    let mut hi = 0u32;
    let lo = unsafe { GetCompressedFileSizeW(&wide, Some(&mut hi)) };
    if lo == INVALID_FILE_SIZE && unsafe { GetLastError() } != NO_ERROR {
        return None;
    }
    Some(((hi as u64) << 32) | (lo as u64))
}

/// Enumera uma pasta via `FindFirstFileExW(FindExInfoBasic, FIND_FIRST_EX_LARGE_FETCH)` + `FindNextFileW`
/// sem abrir cada arquivo, gravando os nomes UTF-8 num único buffer local contíguo.
pub(crate) fn read_dir_win32(dir: &Path, query_compressed: bool) -> Option<(Vec<WalkEntry>, Vec<u8>)> {
    let lp = long_path_str(dir);
    let pat = if lp.ends_with('\\') { format!("{lp}*") } else { format!("{lp}\\*") };
    let hpat = HSTRING::from(pat);
    let mut d = WIN32_FIND_DATAW::default();
    let h = match unsafe {
        FindFirstFileExW(
            &hpat,
            FindExInfoBasic,
            &mut d as *mut _ as *mut c_void,
            FindExSearchNameMatch,
            None,
            FIND_FIRST_EX_LARGE_FETCH,
        )
    } {
        Ok(h) => h,
        Err(_) => {
            let err = unsafe { GetLastError() };
            if err == ERROR_FILE_NOT_FOUND || err == ERROR_NO_MORE_FILES {
                return Some((Vec::new(), Vec::new()));
            }
            return None;
        }
    };
    let fh = FindHandle(h);
    let mut entries = Vec::with_capacity(32);
    let mut names = Vec::with_capacity(512);
    loop {
        let wlen = d.cFileName.iter().position(|&c| c == 0).unwrap_or(d.cFileName.len());
        let wslice = &d.cFileName[..wlen];
        let is_dots = wslice == [b'.' as u16] || wslice == [b'.' as u16, b'.' as u16];
        if !is_dots && !wslice.is_empty() {
            let name_off = names.len() as u32;
            let written = push_utf16_to_utf8(wslice, &mut names);
            let clamped = written.min(u16::MAX as usize);
            if written > clamped {
                names.truncate(name_off as usize + clamped);
            }
            let attr = d.dwFileAttributes;
            let is_dir = (attr & FILE_ATTRIBUTE_DIRECTORY.0) != 0;
            let is_reparse = (attr & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0;
            let is_surrogate = is_reparse && (d.dwReserved0 & REPARSE_SURROGATE_BIT) != 0;
            let is_cloud = !is_dir && is_cloud_placeholder(attr, d.dwReserved0);
            let size = if is_dir {
                0
            } else {
                ((d.nFileSizeHigh as u64) << 32) | (d.nFileSizeLow as u64)
            };
            let alloc = if is_dir || is_cloud {
                0
            } else if query_compressed && (attr & (FILE_ATTRIBUTE_COMPRESSED.0 | FILE_ATTRIBUTE_SPARSE_FILE.0)) != 0 {
                let name_str = std::str::from_utf8(&names[name_off as usize..name_off as usize + clamped]).unwrap_or("");
                compressed_file_size(&dir.join(name_str)).unwrap_or(size)
            } else {
                size
            };
            let ft = ((d.ftLastWriteTime.dwHighDateTime as u64) << 32) | (d.ftLastWriteTime.dwLowDateTime as u64);
            let mtime = unix_secs(ft);
            entries.push(WalkEntry {
                name_off,
                name_len: clamped as u16,
                is_dir,
                is_surrogate,
                is_cloud,
                size,
                alloc,
                mtime,
            });
        }
        if unsafe { FindNextFileW(fh.0, &mut d) }.is_err() {
            break;
        }
    }
    Some((entries, names))
}

/// Lê a pasta `root` e tudo dentro dela em paralelo (4–8 threads) via `FindFirstFileExW`.
/// Garante que todo filho recebe índice > índice do pai (invariante exigido por `Scan::replace`).
fn walk(root: PathBuf, p: &Progress) -> Walked {
    struct Shared {
        queue: VecDeque<(u32, PathBuf)>,
        in_flight: usize,
        nodes: Vec<Node>,
        names: Vec<u8>,
        denied: Vec<u32>,
    }

    let mut q = VecDeque::new();
    q.push_back((0u32, root));
    let state = Mutex::new(Shared {
        queue: q,
        in_flight: 1,
        nodes: vec![Node { flags: USED | DIR, ..Default::default() }],
        names: Vec::with_capacity(64 * 1024),
        denied: Vec::new(),
    });
    let cv = Condvar::new();
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(4, 8);

    struct InFlightGuard<'a> {
        state: &'a Mutex<Shared>,
        cv: &'a Condvar,
        cancel: &'a AtomicBool,
    }
    impl Drop for InFlightGuard<'_> {
        fn drop(&mut self) {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.in_flight = st.in_flight.saturating_sub(1);
            if st.in_flight == 0 || self.cancel.load(Ordering::Relaxed) {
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
                        if p.cancel.load(Ordering::Relaxed) {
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

                let _guard = InFlightGuard { state: &state, cv: &cv, cancel: &p.cancel };
                let (id, dir) = task;
                let listing = read_dir_win32(&dir, true);

                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                match listing {
                    None => {
                        st.denied.push(id);
                    }
                    Some((entries, local_names)) => {
                        let st = &mut *st;
                        let base_off = st.names.len() as u32;
                        st.names.extend_from_slice(&local_names);
                        let count = entries.len() as u64;
                        let mut added_dirs = 0usize;
                        for e in entries {
                            let child_id = st.nodes.len() as u32;
                            let mut flags = USED;
                            if e.is_dir {
                                flags |= DIR;
                            }
                            if e.is_cloud {
                                flags |= CLOUD;
                            }
                            let name_off = base_off + e.name_off;
                            st.nodes.push(Node {
                                parent: id,
                                name_off,
                                name_len: e.name_len,
                                flags,
                                size: e.size,
                                alloc: e.alloc,
                                files: 0,
                            });
                            if e.is_dir && !e.is_surrogate && !p.cancel.load(Ordering::Relaxed) {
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
                }
            });
        }
    });

    let st = state.into_inner().unwrap_or_else(|e| e.into_inner());
    Walked { nodes: st.nodes, names: st.names, denied: st.denied }
}

/// Caminho lento: para discos que não são NTFS ou sem administrador.
fn scan_walk(drive: char, p: &Progress) -> Scan {
    let t0 = Instant::now();
    let Walked { nodes, names, .. } = walk(std::path::PathBuf::from(format!("{drive}:\\")), p);
    let mut s = Scan {
        drive,
        nodes,
        root: 0,
        names,
        first: Vec::new(),
        list: Vec::new(),
        types: Vec::new(),
        files: 0,
        elapsed: Duration::ZERO,
        used_mft: false,
        largest: Vec::new(),
        version: next_version(),
    };
    s.finish();
    s.elapsed = t0.elapsed();
    s
}

#[cfg(test)]
pub fn scan_dir_for_test(root: &std::path::Path) -> Scan {
    let p = Progress::default();
    let Walked { nodes, names, .. } = walk(root.to_path_buf(), &p);
    let mut s = Scan {
        drive: 'C',
        nodes,
        root: 0,
        names,
        first: Vec::new(),
        list: Vec::new(),
        types: Vec::new(),
        files: 0,
        elapsed: Duration::ZERO,
        used_mft: false,
        largest: Vec::new(),
        version: next_version(),
    };
    s.finish();
    s
}

/// Igual a `scan_dir_for_test`, mas monta a cadeia real de ancestrais desde a raiz do disco
/// para que `Scan::path(id)` resolva o caminho absoluto verdadeiro no disco.
#[cfg(test)]
pub(crate) fn scan_dir_rooted_for_test(root: &std::path::Path) -> Scan {
    let full = root.to_string_lossy().replace('/', "\\");
    let drive = full.chars().next().unwrap_or('C').to_ascii_uppercase();
    let tail = full.get(3..).unwrap_or("").trim_matches('\\');
    let parts: Vec<&str> = tail.split('\\').filter(|s| !s.is_empty()).collect();

    let mut nodes = vec![Node { flags: USED | DIR, ..Default::default() }];
    let mut names = Vec::new();
    let mut cur = 0u32;
    for part in parts {
        let id = nodes.len() as u32;
        let off = names.len() as u32;
        names.extend_from_slice(part.as_bytes());
        nodes.push(Node {
            parent: cur,
            name_off: off,
            name_len: part.len() as u16,
            flags: USED | DIR,
            ..Default::default()
        });
        cur = id;
    }
    let w = walk(root.to_path_buf(), &Progress::default());
    let base = nodes.len() as u32;
    let name_base = names.len() as u32;
    names.extend_from_slice(&w.names);
    for mut n in w.nodes.into_iter().skip(1) {
        n.parent = if n.parent == 0 { cur } else { base + n.parent - 1 };
        n.name_off += name_base;
        nodes.push(n);
    }
    let mut s = Scan {
        drive,
        nodes,
        root: 0,
        names,
        first: Vec::new(),
        list: Vec::new(),
        types: Vec::new(),
        files: 0,
        elapsed: Duration::ZERO,
        used_mft: false,
        largest: Vec::new(),
        version: next_version(),
    };
    s.finish();
    s
}

pub type Slot = Arc<Mutex<Option<Scan>>>;

pub fn start(drive: char, p: Arc<Progress>, slot: Slot) {
    p.done.store(0, Ordering::Relaxed);
    p.total.store(0, Ordering::Relaxed);
    p.cancel.store(false, Ordering::Relaxed);
    p.running.store(true, Ordering::Relaxed);
    let _ = std::thread::Builder::new().name("analise".into()).spawn(move || {
        let s = scan_mft(drive, &p).unwrap_or_else(|| scan_walk(drive, &p));
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(s);
        p.running.store(false, Ordering::Relaxed);
    });
}

/// Lê de novo só a pasta `path` (o item `dir` da análise) e troca o conteúdo dela no `slot`,
/// sem analisar o disco todo. Vale também para uma análise feita pela tabela do NTFS.
pub fn refresh(path: String, dir: u32, p: Arc<Progress>, slot: Slot) {
    p.done.store(0, Ordering::Relaxed);
    p.total.store(0, Ordering::Relaxed);
    p.cancel.store(false, Ordering::Relaxed);
    p.running.store(true, Ordering::Relaxed);
    let _ = std::thread::Builder::new().name("analise-pasta".into()).spawn(move || {
        let w = walk(std::path::PathBuf::from(&path), &p);
        if !p.cancel.load(Ordering::Relaxed) {
            // Outra análise pode ter chegado no meio: só troca se a pasta ainda é a mesma.
            if let Some(s) = slot.lock().unwrap_or_else(|e| e.into_inner()).as_mut().filter(|s| s.find(&path) == Some(dir)) {
                s.replace(dir, w);
            }
        }
        p.running.store(false, Ordering::Relaxed);
    });
}

/// Unidades fixas e removíveis com letra.
pub fn drives() -> Vec<char> {
    let mask = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|i| mask & (1 << i) != 0)
        .map(|i| (b'A' + i) as char)
        .filter(|l| {
            let root = HSTRING::from(format!("{l}:\\"));
            let k = unsafe { GetDriveTypeW(&root) };
            k == 2 || k == 3
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::{Path, PathBuf};

    /// Pasta temporária só do teste, apagada no fim.
    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("prisma-mft-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn put(dir: &Path, name: &str, len: usize) {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join(name), vec![0u8; len]).unwrap();
    }

    fn scan_of(root: &Path) -> Scan {
        let Walked { nodes, names, .. } = walk(root.to_path_buf(), &Progress::default());
        let mut s = Scan {
            drive: 'X',
            nodes,
            root: 0,
            names,
            first: Vec::new(),
            list: Vec::new(),
            types: Vec::new(),
            files: 0,
            elapsed: Duration::ZERO,
            used_mft: false,
            largest: Vec::new(),
            version: next_version(),
        };
        s.finish();
        s
    }

    fn child(s: &Scan, parent: u32, name: &str) -> u32 {
        *s.children(parent).iter().find(|k| s.exists(**k) && s.name(**k) == name).unwrap()
    }

    fn ty(s: &Scan, e: &str) -> (u64, u32) {
        s.types.iter().find(|t| t.ext == e).map_or((0, 0), |t| (t.size, t.files))
    }

    #[test]
    fn refresh_moves_the_difference_up_to_the_root() {
        let root = temp("refresh");
        put(&root, "top.bin", 1000);
        put(&root.join("a"), "a.bin", 200);
        put(&root.join("a").join("b"), "old.log", 10);
        put(&root.join("a").join("b"), "keep.log", 5);
        let mut s = scan_of(&root);
        let a = child(&s, s.root, "a");
        let b = child(&s, a, "b");
        assert_eq!(s.nodes[s.root as usize].size, 1215);
        let v = s.version;

        let bp = root.join("a").join("b");
        fs::remove_file(bp.join("old.log")).unwrap();
        put(&bp.join("c"), "new.log", 100);
        put(&bp, "new.iso", 3000);
        s.replace(b, walk(bp.clone(), &Progress::default()));

        assert_eq!(s.nodes[b as usize].size, 3105);
        assert_eq!(s.nodes[b as usize].files, 3);
        assert_eq!(s.nodes[a as usize].size, 3305);
        assert_eq!(s.nodes[a as usize].files, 4);
        assert_eq!(s.nodes[s.root as usize].size, 4305);
        assert_eq!(s.nodes[s.root as usize].files, 5);
        assert_eq!(ty(&s, "log"), (105, 2));
        assert_eq!(ty(&s, "iso"), (3000, 1));
        assert_eq!(s.largest.first().map(|f| s.name(*f)), Some("new.iso"));
        assert_ne!(s.version, v);
        assert_eq!(s.files, 5);
        // A pasta nova entra na árvore, com os filhos dela.
        let c = child(&s, b, "c");
        assert_eq!(s.name(child(&s, c, "new.log")), "new.log");
        assert_eq!(s.children(b).first().map(|k| s.name(*k)), Some("new.iso"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn refresh_keeps_folders_that_did_not_open() {
        let root = temp("denied");
        put(&root, "a.log", 5);
        put(&root.join("sub"), "x.iso", 3000);
        let mut s = scan_of(&root);
        put(&root, "b.log", 7);
        // Simula "sem permissão" em sub: a leitura nova não tem nada dentro dela.
        let mut w = walk(root.clone(), &Progress::default());
        let sub = w.nodes.iter().skip(1).position(|n| n.is_dir()).unwrap() as u32 + 1;
        let kept = w.nodes.iter().filter(|n| n.parent == 0).count();
        w.nodes.truncate(kept);
        w.denied = vec![sub];
        s.replace(s.root, w);
        assert_eq!(s.nodes[s.root as usize].size, 3012);
        assert_eq!(s.files, 3);
        assert_eq!(ty(&s, "iso"), (3000, 1));
        let sub = child(&s, s.root, "sub");
        assert_eq!(s.nodes[sub as usize].size, 3000);
        assert_eq!(s.name(child(&s, sub, "x.iso")), "x.iso");
        // A própria pasta não abriu: nada muda.
        let v = s.version;
        s.replace(s.root, walk(root.join("nao-existe"), &Progress::default()));
        assert_eq!((s.version, s.nodes[s.root as usize].size), (v, 3012));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn files_of_a_type_from_largest_and_forget_updates_types() {
        let root = temp("types");
        put(&root, "x.log", 30);
        put(&root, "y.LOG", 50);
        put(&root, "z.txt", 99);
        put(&root.join("sub"), "w.log", 40);
        put(&root.join("sub"), "noext", 7);
        let mut s = scan_of(&root);
        let logs = s.files_of("log");
        let sizes: Vec<u64> = logs.iter().map(|i| s.nodes[*i as usize].size).collect();
        assert_eq!(sizes, [50, 40, 30]);
        assert_eq!(s.files_of("").iter().map(|i| s.name(*i)).collect::<Vec<_>>(), ["noext"]);
        assert_eq!(ty(&s, "log"), (120, 3));

        s.forget(logs[0]);
        assert_eq!(ty(&s, "log"), (70, 2));
        assert_eq!(s.files_of("log").len(), 2);
        // Apagar a pasta tira os arquivos de dentro dos tipos também.
        s.forget(child(&s, s.root, "sub"));
        assert_eq!(ty(&s, "log"), (30, 1));
        assert_eq!(ty(&s, ""), (0, 0));
        assert_eq!(s.nodes[s.root as usize].size, 129);
        assert_eq!(s.files, 2);
        assert!(s.largest.iter().all(|f| s.exists(*f)));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn system_files_are_not_deleted() {
        for p in [
            r"C:\Windows\System32\kernel32.dll",
            r"C:\pagefile.sys",
            r"C:\hiberfil.sys",
            r"C:\swapfile.sys",
            r"C:\Program Files\App\app.exe",
            r"D:\Program Files (x86)\Jogo\data.pak",
            r"C:\ProgramData\x\y.db",
            r"C:\$Recycle.Bin\a",
        ] {
            assert!(system_file(p), "{p}");
        }
        for p in [r"K:\src\build\a.obj", r"C:\Users\eu\Downloads\big.iso", r"D:\Jogos\Windows\x.bin"] {
            assert!(!system_file(p), "{p}");
        }
    }

    /// Registro FILE de 1024 bytes como o NTFS grava: números da gravação no fim de cada setor.
    fn record_with(attrs: &[Vec<u8>]) -> Vec<u8> {
        let mut r = vec![0u8; 1024];
        r[..4].copy_from_slice(b"FILE");
        r[4..6].copy_from_slice(&48u16.to_le_bytes());
        r[6..8].copy_from_slice(&3u16.to_le_bytes());
        r[20..22].copy_from_slice(&56u16.to_le_bytes());
        r[22..24].copy_from_slice(&1u16.to_le_bytes());
        let mut o = 56;
        for a in attrs {
            r[o..o + a.len()].copy_from_slice(a);
            o += a.len();
        }
        r[o..o + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        // O fim de cada setor vai para a lista e dá lugar ao número 0xABCD.
        for (i, end) in [512usize, 1024].into_iter().enumerate() {
            let (a, b) = (r[end - 2], r[end - 1]);
            r[50 + i * 2] = a;
            r[51 + i * 2] = b;
            r[end - 2..end].copy_from_slice(&[0xCD, 0xAB]);
        }
        r[48..50].copy_from_slice(&[0xCD, 0xAB]);
        r
    }

    fn resident(t: u32, value: &[u8]) -> Vec<u8> {
        let len = (24 + value.len() + 7) & !7;
        let mut a = vec![0u8; len];
        a[..4].copy_from_slice(&t.to_le_bytes());
        a[4..8].copy_from_slice(&(len as u32).to_le_bytes());
        a[16..20].copy_from_slice(&(value.len() as u32).to_le_bytes());
        a[20..22].copy_from_slice(&24u16.to_le_bytes());
        a[24..24 + value.len()].copy_from_slice(value);
        a
    }

    fn file_name(parent: u64, ns: u8, name: &str) -> Vec<u8> {
        let w: Vec<u16> = name.encode_utf16().collect();
        let mut d = vec![0u8; 66];
        d[..8].copy_from_slice(&parent.to_le_bytes());
        d[64] = w.len() as u8;
        d[65] = ns;
        d.extend(w.iter().flat_map(|c| c.to_le_bytes()));
        resident(0x30, &d)
    }

    /// $DATA fora do registro: um pedaço de 0x10 clusters no cluster 0x20.
    fn data_runs(size: u64) -> Vec<u8> {
        let mut a = vec![0u8; 72];
        a[..4].copy_from_slice(&0x80u32.to_le_bytes());
        a[4..8].copy_from_slice(&72u32.to_le_bytes());
        a[8] = 1;
        a[32..34].copy_from_slice(&64u16.to_le_bytes());
        a[40..48].copy_from_slice(&8192u64.to_le_bytes());
        a[48..56].copy_from_slice(&size.to_le_bytes());
        a[64..67].copy_from_slice(&[0x11, 0x10, 0x20]);
        a
    }

    fn parse(r: &mut [u8]) -> Option<(String, Node)> {
        if !fixup(r) {
            return None;
        }
        let mut p = Parser { nodes: vec![Node::default(); 8], names: Vec::new(), times: Vec::new() };
        p.record(3, r);
        let n = p.nodes[3];
        Some((String::from_utf8(p.names[n.name_off as usize..][..n.name_len as usize].to_vec()).unwrap(), n))
    }

    #[test]
    fn reads_a_file_record() {
        let mut r = record_with(&[file_name(5, 2, "PROGRA~1.TXT"), file_name(5, 1, "Programas.txt"), data_runs(5000)]);
        // O que o setor tinha no fim antes de dar lugar ao número da gravação.
        r[50..52].copy_from_slice(&[0x11, 0x22]);
        let (name, n) = parse(&mut r).expect("registro bom");
        // O nome longo vence o 8.3, e o fim dos setores volta ao que era.
        assert_eq!(name, "Programas.txt");
        assert_eq!((n.parent, n.size, n.alloc, n.used()), (5, 5000, 8192, true));
        assert_eq!(&r[510..512], &[0x11, 0x22]);
        let mut runs = Vec::new();
        decode_runs(&data_runs(0), &mut runs);
        assert_eq!(runs, vec![(0x20, 0x10)]);
    }

    #[test]
    fn torn_record_is_skipped() {
        let mut r = record_with(&[file_name(5, 1, "a.txt")]);
        // O segundo setor ainda é da gravação anterior.
        r[1022] = 0x01;
        assert!(parse(&mut r).is_none());
        let mut r = record_with(&[]);
        r[6..8].copy_from_slice(&600u16.to_le_bytes());
        assert!(!fixup(&mut r));
    }

    #[test]
    fn short_attributes_do_not_panic() {
        // 0x30 residente com 16 bytes e 0x80 não residente com 24: cabeçalhos cortados.
        let mut short = file_name(5, 1, "a.txt");
        short[4..8].copy_from_slice(&16u32.to_le_bytes());
        let mut r = record_with(&[short[..16].to_vec()]);
        assert_eq!(parse(&mut r).unwrap().0, "");
        let mut d = data_runs(1);
        d[4..8].copy_from_slice(&24u32.to_le_bytes());
        let mut r = record_with(&[d[..24].to_vec()]);
        assert_eq!(parse(&mut r).unwrap().1.size, 0);
        // Valor apontando para fora do atributo.
        let mut far = file_name(5, 1, "a.txt");
        far[20..22].copy_from_slice(&900u16.to_le_bytes());
        let mut r = record_with(&[far]);
        assert_eq!(parse(&mut r).unwrap().0, "");
    }

    #[test]
    fn attribute_list_points_to_extents() {
        let entry = |t: u32, vcn: u64, rec: u64| {
            let mut e = vec![0u8; 32];
            e[..4].copy_from_slice(&t.to_le_bytes());
            e[4..6].copy_from_slice(&32u16.to_le_bytes());
            e[8..16].copy_from_slice(&vcn.to_le_bytes());
            e[16..24].copy_from_slice(&(rec | 7 << 48).to_le_bytes());
            e
        };
        let l: Vec<u8> = [entry(0x10, 0, 0), entry(0x80, 0, 0), entry(0x80, 900, 17), entry(0x80, 5000, 18)].concat();
        assert_eq!(list_extents(&l), vec![(17, 900), (18, 5000)]);
        assert!(list_extents(&l[..40]).is_empty());
        // Byte 5000 da tabela: segundo pedaço (depois de 1 cluster de 4096), cluster 100.
        let runs = [(10, 1), (-1, 1), (100, 2)];
        assert_eq!(locate(&runs, 100, 4096), Some(10 * 4096 + 100));
        assert_eq!(locate(&runs, 5000, 4096), None);
        assert_eq!(locate(&runs, 8192 + 5, 4096), Some(100 * 4096 + 5));
        assert_eq!(locate(&runs, 1 << 30, 4096), None);
    }

    #[test]
    fn utf16le_decoder_handles_ascii_unicode_surrogates_and_invalid() {
        let mut out = Vec::new();
        let sample = "Relatório_2026_🚀_日本語.txt";
        let bytes: Vec<u8> = sample.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        let n = push_utf16le_to_utf8(&bytes, &mut out);
        assert_eq!(n, sample.len());
        assert_eq!(std::str::from_utf8(&out).unwrap(), sample);

        // Unpaired high surrogate followed by ASCII + unpaired low surrogate at end -> U+FFFD.
        let mut out2 = Vec::new();
        let bad: Vec<u8> = [0xD800u16, b'A' as u16, 0xDC00u16].iter().flat_map(|u| u.to_le_bytes()).collect();
        let n2 = push_utf16le_to_utf8(&bad, &mut out2);
        assert_eq!(n2, out2.len());
        assert_eq!(std::str::from_utf8(&out2).unwrap(), "\u{FFFD}A\u{FFFD}");
    }

    #[test]
    fn utf16le_stack_decoder_zero_alloc_and_heap_fallback() {
        let mut stack = [0u8; 1024];
        let mut heap = Vec::new();

        // ASCII + acentos PT-BR + pares substitutos (emoji): zero alocação no heap.
        for sample in ["README.md", "Relatório_Ação_ÉÇ_2026.pdf", "jogo_🚀_🎮.bin"] {
            let raw: Vec<u8> = sample.encode_utf16().flat_map(u16::to_le_bytes).collect();
            let decoded = decode_utf16le_buf(&raw, &mut stack, &mut heap);
            assert_eq!(decoded, sample);
            assert!(heap.is_empty(), "não deve alocar heap para nome <= 256 unidades UTF-16");
        }

        // Substitutos órfãos e byte ímpar sobrando no fim.
        let mut odd_bad: Vec<u8> = [0xD800u16, b'A' as u16, 0xDC00u16].iter().flat_map(|u| u.to_le_bytes()).collect();
        odd_bad.push(0xFF);
        let decoded_bad = decode_utf16le_buf(&odd_bad, &mut stack, &mut heap);
        assert_eq!(decoded_bad, "\u{FFFD}A\u{FFFD}");
        assert!(heap.is_empty());

        // Estouro de buffer pequeno devolve None sem pânico.
        let mut tiny = [0u8; 3];
        let raw_four: Vec<u8> = "abcd".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(decode_utf16le_utf8(&raw_four, &mut tiny), None);

        // Nome excepcionalmente longo (> 256 unidades UTF-16) usa fallback no heap.
        let long_name = "á".repeat(300);
        let raw_long: Vec<u8> = long_name.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let decoded_long = decode_utf16le_buf(&raw_long, &mut stack, &mut heap);
        assert_eq!(decoded_long, long_name);
        assert!(!heap.is_empty());
    }

    #[test]
    fn cloud_placeholder_sets_zero_alloc_in_mft_and_helpers() {
        // $STANDARD_INFORMATION com FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS (0x400000) em offset 32.
        let mut si = vec![0u8; 48];
        si[32..36].copy_from_slice(&FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0.to_le_bytes());
        let mut r = record_with(&[resident(0x10, &si), file_name(5, 1, "nuvem.mp4"), data_runs(50_000)]);
        let (name, n) = parse(&mut r).expect("cloud MFT record");
        assert_eq!(name, "nuvem.mp4");
        assert_eq!(n.size, 50_000);
        assert_eq!(n.alloc, 0);
        assert!(n.is_cloud());

        // $REPARSE_POINT (0xC0) com IO_REPARSE_TAG_CLOUD_6 (0x9000_601A):
        // hidratado (alloc > 0) mantém alloc real (8192 no helper `data_runs`) e NÃO vira nuvem;
        // desidratado (alloc == 0, size > 0) marca CLOUD.
        let mut rp = vec![0u8; 8];
        rp[..4].copy_from_slice(&0x9000_601Au32.to_le_bytes());
        let mut r2 = record_with(&[file_name(5, 1, "onedrive.iso"), data_runs(100_000), resident(0xC0, &rp)]);
        let (_, n2) = parse(&mut r2).expect("hydrated cloud reparse MFT record");
        assert_eq!(n2.size, 100_000);
        assert_eq!(n2.alloc, 8192);
        assert!(!n2.is_cloud());

        let mut d_sparse = data_runs(100_000);
        d_sparse[40..48].copy_from_slice(&0u64.to_le_bytes());
        let mut r3 = record_with(&[file_name(5, 1, "onedrive_stub.iso"), d_sparse, resident(0xC0, &rp)]);
        let (_, n3) = parse(&mut r3).expect("dehydrated cloud reparse MFT record");
        assert_eq!(n3.size, 100_000);
        assert_eq!(n3.alloc, 0);
        assert!(n3.is_cloud());

        assert!(is_cloud_placeholder(FILE_ATTRIBUTE_OFFLINE.0, 0));
        assert!(is_cloud_placeholder(FILE_ATTRIBUTE_RECALL_ON_OPEN.0, 0));
        assert!(is_cloud_placeholder(FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0, 0x9000_101A));
        assert!(!is_cloud_placeholder(FILE_ATTRIBUTE_REPARSE_POINT.0, 0x9000_101A));
        assert!(!is_cloud_placeholder(FILE_ATTRIBUTE_ARCHIVE.0, 0));
        assert!(!is_cloud_placeholder(FILE_ATTRIBUTE_REPARSE_POINT.0, 0xA000_0003));
    }

    #[test]
    fn parallel_findfirst_walk_scans_tree_and_skips_junctions() {
        let root = temp("parwalk");
        let outside = temp("parwalk_outside");
        put(&outside, "secret.bin", 9999);
        for d in 0..6 {
            put(&root.join(format!("dir_{d}")).join("nested"), &format!("f_{d}.dat"), 1000 + d * 100);
        }
        put(&root, "top.TXT", 250);
        // Cria junção apontando para fora: o walker paralelo NÃO pode segui-la.
        let link = root.join("juncao");
        let ok = std::process::Command::new(crate::sys::system_tool("cmd"))
            .args(["/c", "mklink", "/J"])
            .arg(&link)
            .arg(&outside)
            .stdout(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        assert!(ok, "mklink /J falhou");

        let s = scan_of(&root);
        // 6 arquivos nested + 1 top.TXT = 7 arquivos (secret.bin fora da junção NÃO entra).
        assert_eq!(s.files, 7);
        let expected_size: u64 = 250 + (0..6u64).map(|d| 1000 + d * 100).sum::<u64>();
        assert_eq!(s.nodes[s.root as usize].size, expected_size);
        assert_eq!(ty(&s, "dat"), (expected_size - 250, 6));
        assert_eq!(ty(&s, "txt"), (250, 1));
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }
}

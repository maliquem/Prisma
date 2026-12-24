//! Se o Prisma cair, guarda um relatório local que mostra onde foi. Só um resumo sai daqui, em Reportar bug.

use std::path::PathBuf;
use std::sync::OnceLock;

use windows::core::HSTRING;
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Diagnostics::Debug::*;
use windows::Win32::System::Threading::*;

// Caminho pronto de antemão: depois da queda, alocar memória pode travar.
static DUMP: OnceLock<HSTRING> = OnceLock::new();

fn dump_path() -> PathBuf {
    crate::config::data_dir().join("ultima_falha.dmp")
}

unsafe extern "system" fn on_crash(info: *const EXCEPTION_POINTERS) -> i32 {
    let _ = windows::Win32::UI::WindowsAndMessaging::ClipCursor(None);
    if let Some(path) = DUMP.get() {
        if let Ok(f) = CreateFileW(path, FILE_GENERIC_WRITE.0, FILE_SHARE_NONE, None, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, None) {
            let e = MINIDUMP_EXCEPTION_INFORMATION {
                ThreadId: GetCurrentThreadId(),
                ExceptionPointers: info as *mut _,
                ClientPointers: false.into(),
            };
            let _ = MiniDumpWriteDump(GetCurrentProcess(), GetCurrentProcessId(), f, MINIDUMP_TYPE(MiniDumpNormal.0 | MiniDumpWithThreadInfo.0), Some(&e), None, None);
            let _ = CloseHandle(f);
        }
    }
    0
}

pub fn install() {
    let _ = std::fs::create_dir_all(crate::config::data_dir());
    let _ = DUMP.set(HSTRING::from(dump_path().as_path()));
    unsafe {
        SetUnhandledExceptionFilter(Some(on_crash));
    }
    std::panic::set_hook(Box::new(|p| {
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::ClipCursor(None);
        }
        use std::io::Write;
        let path = crate::config::data_dir().join("acoes.log");
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(f, "{} erro interno: {}", crate::sys::tools::now_stamp(), p.to_string().replace('\n', " "));
        }
    }));
}

/// Nome legível para códigos de exceção comuns do Windows.
pub fn exception_name(code: u32) -> Option<&'static str> {
    match code {
        0xC000_0005 => Some("ACCESS_VIOLATION"),
        0xC000_00FD => Some("STACK_OVERFLOW"),
        0xC000_0409 => Some("STACK_BUFFER_OVERRUN"),
        0xC000_0374 => Some("HEAP_CORRUPTION"),
        0xC000_001D => Some("ILLEGAL_INSTRUCTION"),
        0xC000_0094 => Some("INT_DIVIDE_BY_ZERO"),
        0xE06D_7363 => Some("CPP_EXCEPTION"),
        _ => None,
    }
}

/// Interpreta um minidump Windows (`MDMP`) com checagem estrita de limites,
/// devolvendo código de exceção legível, thread e `<módulo>+<offset>` quando disponível.
pub fn parse_minidump(d: &[u8], days: u64) -> Option<String> {
    if d.len() < 32 || d.get(0..4)? != b"MDMP" {
        return None;
    }
    let u32at = |o: usize| -> Option<u32> {
        let end = o.checked_add(4)?;
        Some(u32::from_le_bytes(d.get(o..end)?.try_into().ok()?))
    };
    let u64at = |o: usize| -> Option<u64> {
        let end = o.checked_add(8)?;
        Some(u64::from_le_bytes(d.get(o..end)?.try_into().ok()?))
    };

    let raw_streams = u32at(8)? as usize;
    let stream_count = raw_streams.min(256);
    if stream_count == 0 {
        return None;
    }
    let dir = u32at(12)? as usize;
    let dir_bytes = stream_count.checked_mul(12)?;
    let dir_end = dir.checked_add(dir_bytes)?;
    d.get(dir..dir_end)?;

    let find_stream = |kind: u32| -> Option<(usize, usize)> {
        for i in 0..stream_count {
            let entry = dir.checked_add(i.checked_mul(12)?)?;
            if u32at(entry)? == kind {
                let size = u32at(entry.checked_add(4)?)? as usize;
                let rva = u32at(entry.checked_add(8)?)? as usize;
                let end = rva.checked_add(size)?;
                if end <= d.len() {
                    return Some((rva, size));
                }
                return None;
            }
        }
        None
    };

    // Stream 6 (ExceptionStream): thread_id em +0, exception_code em +8, exception_address em +24.
    let (ex, ex_size) = find_stream(6)?;
    if ex_size < 32 {
        return None;
    }
    let thread_id = u32at(ex)?;
    let code = u32at(ex.checked_add(8)?)?;
    let addr = u64at(ex.checked_add(24)?)?;

    // Stream 4 (ModuleListStream): resolve `<modulo>+<offset>` se válido e dentro dos limites.
    let place = find_stream(4).and_then(|(list, list_size)| {
        if list_size < 4 {
            return None;
        }
        let raw_mods = u32at(list)? as usize;
        let max_in_stream = (list_size - 4) / 108;
        let mod_count = raw_mods.min(2048).min(max_in_stream);
        let mods_base = list.checked_add(4)?;
        for i in 0..mod_count {
            let m = mods_base.checked_add(i.checked_mul(108)?)?;
            let base = u64at(m)?;
            let size = u32at(m.checked_add(8)?)? as u64;
            let Some(end) = base.checked_add(size) else { continue };
            if addr < base || addr >= end {
                continue;
            }
            let name_rva = u32at(m.checked_add(20)?)? as usize;
            let Some(name_len_u32) = u32at(name_rva) else { continue };
            let name_len = name_len_u32 as usize;
            if name_len == 0 || name_len > 4096 || (name_len & 1) != 0 {
                continue;
            }
            let Some(ns) = name_rva.checked_add(4) else { continue };
            let Some(ne) = ns.checked_add(name_len) else { continue };
            let Some(bytes) = d.get(ns..ne) else { continue };
            let wide: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            let full = String::from_utf16_lossy(&wide);
            let clean_full = full.split('\0').next().unwrap_or("");
            let file: String = clean_full
                .rsplit(['\\', '/'])
                .next()
                .unwrap_or("")
                .chars()
                .filter(|c| !c.is_control())
                .collect();
            if !file.is_empty() {
                return Some(format!("{file}+{:#x}", addr - base));
            }
        }
        None
    });

    let loc = place.unwrap_or_else(|| format!("{addr:#x}"));
    Some(match exception_name(code) {
        Some(tag) => format!("{days} day(s) ago, code {code:#x} ({tag}) tid {thread_id} at {loc}"),
        None => format!("{days} day(s) ago, code {code:#x} tid {thread_id} at {loc}"),
    })
}

/// Resume a última queda a partir do relatório local: código do erro e ponto do programa.
/// Resultado cacheado por `(mtime, len, days)` para nunca travar a UI relendo dumps grandes.
pub fn last() -> Option<String> {
    use std::sync::Mutex;
    type CacheEntry = ((std::time::SystemTime, u64, u64), Option<String>);
    static LAST_CACHE: Mutex<Option<CacheEntry>> = Mutex::new(None);

    const MAX_DUMP_BYTES: u64 = 64 * 1024 * 1024;
    let path = dump_path().with_file_name("falha_anterior.dmp");
    let meta = std::fs::metadata(&path).ok()?;
    let len = meta.len();
    if len > MAX_DUMP_BYTES {
        return None;
    }
    let when = meta.modified().ok()?;
    let days = when.elapsed().map_or(0, |e| e.as_secs() / 86400);
    if days > 14 {
        return None;
    }
    let key = (when, len, days);
    if let Some((cached_key, cached_val)) = LAST_CACHE.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        if *cached_key == key {
            return cached_val.clone();
        }
    }
    let d = std::fs::read(&path).ok()?;
    let parsed = parse_minidump(&d, days);
    *LAST_CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some((key, parsed.clone()));
    parsed
}

/// Há um relatório novo da última execução? Guarda com outro nome para avisar uma vez só.
pub fn pending() -> bool {
    let p = dump_path();
    p.exists() && std::fs::rename(&p, p.with_file_name("falha_anterior.dmp")).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_u32(buf: &mut Vec<u8>, v: u32) {
        buf.extend_from_slice(&v.to_le_bytes());
    }

    fn push_u64(buf: &mut Vec<u8>, v: u64) {
        buf.extend_from_slice(&v.to_le_bytes());
    }

    fn build_minidump(thread_id: u32, code: u32, addr: u64, module: Option<(u64, u32, &str)>) -> Vec<u8> {
        let mut d = Vec::new();
        let stream_count: u32 = if module.is_some() { 2 } else { 1 };
        let dir_rva: u32 = 32;
        let ex_rva: u32 = dir_rva + stream_count * 12;
        let ex_size: u32 = 32;
        let mod_rva: u32 = ex_rva + ex_size;
        let mod_size: u32 = 4 + 108;
        let name_rva: u32 = mod_rva + mod_size;

        // Header (32 bytes)
        d.extend_from_slice(b"MDMP");
        push_u32(&mut d, 0x0000_A793); // version
        push_u32(&mut d, stream_count);
        push_u32(&mut d, dir_rva);
        push_u32(&mut d, 0); // checksum
        push_u32(&mut d, 0); // time_date_stamp
        push_u64(&mut d, 0); // flags

        // Directory: ExceptionStream (6)
        push_u32(&mut d, 6);
        push_u32(&mut d, ex_size);
        push_u32(&mut d, ex_rva);
        if module.is_some() {
            // Directory: ModuleListStream (4)
            push_u32(&mut d, 4);
            push_u32(&mut d, mod_size);
            push_u32(&mut d, mod_rva);
        }

        // ExceptionStream (32 bytes)
        assert_eq!(d.len(), ex_rva as usize);
        push_u32(&mut d, thread_id);
        push_u32(&mut d, 0); // alignment
        push_u32(&mut d, code);
        push_u32(&mut d, 0); // flags
        push_u64(&mut d, 0); // inner record
        push_u64(&mut d, addr);

        if let Some((base, size, name)) = module {
            assert_eq!(d.len(), mod_rva as usize);
            push_u32(&mut d, 1); // module count
            push_u64(&mut d, base);
            push_u32(&mut d, size);
            push_u32(&mut d, 0); // checksum
            push_u32(&mut d, 0); // timestamp
            push_u32(&mut d, name_rva);
            d.resize((mod_rva + mod_size) as usize, 0);
            assert_eq!(d.len(), name_rva as usize);
            let wide: Vec<u16> = name.encode_utf16().collect();
            push_u32(&mut d, (wide.len() * 2) as u32);
            for w in wide {
                d.extend_from_slice(&w.to_le_bytes());
            }
        }
        d
    }

    #[test]
    fn parses_valid_minidump_with_module_and_exception_name() {
        let d = build_minidump(4242, 0xC000_0005, 0x7FF6_0001_1234, Some((0x7FF6_0001_0000, 0x20_000, "C:\\Program Files\\Prisma\\prisma.exe")));
        let out = parse_minidump(&d, 2).expect("valid dump");
        assert_eq!(out, "2 day(s) ago, code 0xc0000005 (ACCESS_VIOLATION) tid 4242 at prisma.exe+0x1234");
    }

    #[test]
    fn parses_valid_minidump_without_module_stream() {
        let d = build_minidump(99, 0xDEAD_BEEF, 0x1234_5678, None);
        let out = parse_minidump(&d, 0).expect("valid dump without modules");
        assert_eq!(out, "0 day(s) ago, code 0xdeadbeef tid 99 at 0x12345678");
    }

    #[test]
    fn exception_names_cover_common_win32_codes() {
        assert_eq!(exception_name(0xC000_0005), Some("ACCESS_VIOLATION"));
        assert_eq!(exception_name(0xC000_00FD), Some("STACK_OVERFLOW"));
        assert_eq!(exception_name(0xC000_0409), Some("STACK_BUFFER_OVERRUN"));
        assert_eq!(exception_name(0xC000_0374), Some("HEAP_CORRUPTION"));
        assert_eq!(exception_name(0xC000_001D), Some("ILLEGAL_INSTRUCTION"));
        assert_eq!(exception_name(0xC000_0094), Some("INT_DIVIDE_BY_ZERO"));
        assert_eq!(exception_name(0xE06D_7363), Some("CPP_EXCEPTION"));
        assert_eq!(exception_name(0x1234_5678), None);
    }

    #[test]
    fn rejects_invalid_magic_and_truncated_headers() {
        assert_eq!(parse_minidump(b"", 0), None);
        assert_eq!(parse_minidump(b"MDMP", 0), None);
        let mut bad_magic = build_minidump(1, 0xC000_0005, 0x1000, None);
        bad_magic[0..4].copy_from_slice(b"NOPE");
        assert_eq!(parse_minidump(&bad_magic, 0), None);
    }

    #[test]
    fn rejects_overflow_and_corrupted_stream_bounds_without_panic() {
        // stream_count = u32::MAX, dir_rva = u32::MAX
        let mut d = vec![0u8; 64];
        d[0..4].copy_from_slice(b"MDMP");
        d[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        d[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(parse_minidump(&d, 1), None);

        // ExceptionStream menor que 32 bytes
        let mut short_ex = build_minidump(1, 0xC000_0005, 0x1000, None);
        short_ex[36..40].copy_from_slice(&16u32.to_le_bytes());
        assert_eq!(parse_minidump(&short_ex, 1), None);

        // base+size com overflow u64 -> cai limpo para endereço cru
        let bad_mod = build_minidump(7, 0xC000_00FD, u64::MAX - 4, Some((u64::MAX - 8, 64, "a.dll")));
        assert_eq!(
            parse_minidump(&bad_mod, 3).as_deref(),
            Some("3 day(s) ago, code 0xc00000fd (STACK_OVERFLOW) tid 7 at 0xfffffffffffffffb")
        );

        // Comprimento de nome UTF-16 ímpar ignorado sem pânico
        let mut odd_name = build_minidump(9, 0xC000_0005, 0x1000_0010, Some((0x1000_0000, 0x1000, "x.dll")));
        let odd_off = odd_name.len() - 14;
        odd_name[odd_off..odd_off + 4].copy_from_slice(&9u32.to_le_bytes());
        assert_eq!(
            parse_minidump(&odd_name, 0).as_deref(),
            Some("0 day(s) ago, code 0xc0000005 (ACCESS_VIOLATION) tid 9 at 0x10000010")
        );

        // Comprimento de nome > 512 bytes ignorado sem pânico
        let mut long_name = build_minidump(8, 0xC000_0005, 0x1000_0010, Some((0x1000_0000, 0x1000, "x.dll")));
        let name_off = long_name.len() - 14; // 4 bytes len + 10 bytes utf16
        long_name[name_off..name_off + 4].copy_from_slice(&1024u32.to_le_bytes());
        assert_eq!(
            parse_minidump(&long_name, 0).as_deref(),
            Some("0 day(s) ago, code 0xc0000005 (ACCESS_VIOLATION) tid 8 at 0x10000010")
        );
    }
}

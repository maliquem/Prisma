//! Custo do shader do Prisma no jogo, para o medidor (`prisma_shader::link::Cost`): o motor de shader escreve
//! (nos dois modos) e o app lê.

use std::path::Path;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Mutex;

use prisma_shader::link::{cost_name, Cost};
use windows::core::HSTRING;
use windows::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows::Win32::System::Memory::*;
use windows::Win32::System::SystemInformation::GetTickCount64;

pub struct CostMap {
    map: HANDLE,
    view: *const Cost,
    /// Quem escreve: ao fechar, zera o sinal de vida e o medidor tira a linha na hora.
    owner: bool,
    /// Último pedido de menu já atendido.
    menu: u32,
}

impl CostMap {
    fn map(pid: u32, owner: bool) -> Option<Self> {
        let name = HSTRING::from(cost_name(pid));
        unsafe {
            let map = if owner {
                CreateFileMappingW(INVALID_HANDLE_VALUE, None, PAGE_READWRITE, 0, std::mem::size_of::<Cost>() as u32, &name).ok()?
            } else {
                OpenFileMappingW(FILE_MAP_ALL_ACCESS.0, false, &name).ok()?
            };
            let view = MapViewOfFile(map, FILE_MAP_ALL_ACCESS, 0, 0, 0);
            if view.Value.is_null() {
                let _ = CloseHandle(map);
                return None;
            }
            let view = view.Value as *const Cost;
            Some(Self { map, view, owner, menu: (*view).menu.load(Relaxed) })
        }
    }

    /// O motor do jogo `pid` cria a memória e passa a escrever nela.
    pub fn create(pid: u32) -> Option<Self> {
        Self::map(pid, true)
    }

    fn c(&self) -> &Cost {
        unsafe { &*self.view }
    }

    /// Chamado de tempos em tempos pelo motor: publica o custo e diz se o app pediu o menu desde a última vez.
    pub fn tick(&mut self, on: bool, gpu_ms: f64, frame_ms: f64, profile: &Path) -> bool {
        let name = profile.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        self.c().publish(now(), on, gpu_ms, frame_ms, &name);
        let asked = self.c().menu.load(Relaxed);
        std::mem::replace(&mut self.menu, asked) != asked
    }
}

impl Drop for CostMap {
    fn drop(&mut self) {
        if self.owner {
            self.c().beat.store(0, Relaxed);
        }
        unsafe {
            let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: self.view as *mut _ });
            let _ = CloseHandle(self.map);
        }
    }
}

/// Mapeamento somente leitura mantido aberto para o `pid` em foco: evita `OpenFileMappingW`/`MapViewOfFile`/
/// `UnmapViewOfFile`/`CloseHandle` em todo tick do medidor.
struct CachedReader {
    pid: u32,
    map: HANDLE,
    view: *const Cost,
}

// SAFETY: HANDLE de seção do Windows e ponteiro de mapeamento somente leitura sobre `Cost` (só atômicos)
// são válidos em todo o processo e protegidos por `Mutex`.
unsafe impl Send for CachedReader {}

impl CachedReader {
    fn open(pid: u32) -> Option<Self> {
        if pid == 0 {
            return None;
        }
        let name = HSTRING::from(cost_name(pid));
        unsafe {
            let map = OpenFileMappingW(FILE_MAP_READ.0, false, &name).ok()?;
            let view = MapViewOfFile(map, FILE_MAP_READ, 0, 0, std::mem::size_of::<Cost>());
            if view.Value.is_null() {
                let _ = CloseHandle(map);
                return None;
            }
            Some(Self { pid, map, view: view.Value as *const Cost })
        }
    }

    fn c(&self) -> &Cost {
        unsafe { &*self.view }
    }
}

impl Drop for CachedReader {
    fn drop(&mut self) {
        unsafe {
            let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: self.view as *mut _ });
            let _ = CloseHandle(self.map);
        }
    }
}

static READER: Mutex<Option<CachedReader>> = Mutex::new(None);

fn now() -> u64 {
    unsafe { GetTickCount64() }
}

/// (perfil, ms de GPU, ms do quadro) do shader no jogo `pid`, com ele na tela.
pub fn read(pid: u32) -> Option<(String, f64, f64)> {
    let mut g = READER.lock().unwrap_or_else(|e| e.into_inner());
    if pid == 0 {
        *g = None;
        return None;
    }
    if g.as_ref().is_some_and(|r| r.pid != pid) {
        *g = None;
    }
    if g.is_none() {
        *g = CachedReader::open(pid);
    }
    let now_ms = now();
    let out = g.as_ref().and_then(|r| r.c().read(now_ms));
    // Se o motor encerrou (`beat == 0`) ou ficou obsoleto, fecha o handle para não segurar a seção do kernel.
    if let Some(r) = g.as_ref() {
        let beat = r.c().beat.load(Relaxed);
        if beat == 0 || now_ms.saturating_sub(beat) > prisma_shader::link::COST_STALE_MS {
            *g = None;
        }
    }
    out
}

/// Pede ao motor de shader do jogo `pid` que abra ou feche o menu. Falso sem motor escrevendo.
pub fn ask_menu(pid: u32) -> bool {
    let Some(m) = CostMap::map(pid, false) else { return false };
    let alive = now().saturating_sub(m.c().beat.load(Relaxed)) <= prisma_shader::link::COST_STALE_MS;
    if alive {
        m.c().menu.fetch_add(1, Relaxed);
    }
    alive
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_reader_reads_reuses_and_cleans_up() {
        let pid = std::process::id().wrapping_add(0x4100_0000);
        assert_eq!(read(0), None);
        assert_eq!(read(pid), None);

        let mut writer = CostMap::create(pid).expect("create cost map");
        assert!(!writer.tick(true, 1.25, 16.5, Path::new(r"C:\perfis\crt-lottes.txt")));

        let first = read(pid).expect("first read");
        assert_eq!(first.0, "crt-lottes");
        assert!((first.1 - 1.25).abs() < 0.01);
        assert!((first.2 - 16.5).abs() < 0.01);

        // Segunda leitura reutiliza o mapeamento em cache para o mesmo pid.
        {
            let g = READER.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(g.as_ref().map(|r| r.pid), Some(pid));
        }
        assert!(ask_menu(pid));
        assert!(writer.tick(true, 2.0, 16.5, Path::new("crt-lottes.txt")));
        let second = read(pid).expect("second read");
        assert!((second.1 - 2.0).abs() < 0.01);

        // pid == 0 limpa o cache explicitamente.
        assert_eq!(read(0), None);
        assert!(READER.lock().unwrap_or_else(|e| e.into_inner()).is_none());

        // Após `drop(writer)`, `beat` vai a 0 e `read` fecha o handle em cache.
        assert!(read(pid).is_some());
        drop(writer);
        assert_eq!(read(pid), None);
        assert!(READER.lock().unwrap_or_else(|e| e.into_inner()).is_none());
    }
}

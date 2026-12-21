//! Perfil de equalizador por jogo/app e publicação binária atômica para o APO.
//!
//! Os perfis de cada aparelho ficam em `C:\ProgramData\Prisma\eq\perfis\<guid>\<nome>.txt`.
//! Além dos `.txt` retrocompatíveis (`perfil-<guid>.txt`, `jogo-<guid>.txt`), o Prisma publica um
//! instantâneo binário versionado com CRC32 em `estado.bin` e na memória compartilhada
//! `Local\PrismaEqState`, e correlaciona fluxos SFX ativos (`streams.bin`) com PIDs de aplicativos
//! para aplicar EQ por fluxo quando não há ambiguidade (com fallback transparente por aparelho).

use std::collections::HashMap;
use std::ffi::c_void;
use std::fs::OpenOptions;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use prisma_eq::{
    DeviceSlot, Profile, SHARED_STATE_FILE, SHARED_STATE_SIZE, STATE_HEADER_LEN, StateSnapshot, StreamOverride, StreamSlot, StreamTable, guid_hash,
    peek_generation,
};

pub fn dir() -> PathBuf {
    let base = std::env::var_os("ProgramData").map_or_else(|| PathBuf::from(r"C:\ProgramData"), PathBuf::from);
    base.join(r"Prisma\eq")
}

/// GUID do aparelho como o APO usa: `{0.0.0.00000000}.{GUID}` → `guid`.
pub fn guid_of(endpoint: &str) -> String {
    endpoint.rsplit_once('.').map_or("", |(_, g)| g).trim_matches(['{', '}']).to_ascii_lowercase()
}

/// Nomes dos perfis guardados para o aparelho, em ordem.
pub fn profiles_in(base: &Path, guid: &str) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(base.join("perfis").join(guid)) else { return Vec::new() };
    let mut v: Vec<String> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("txt")))
        .filter_map(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
        .collect();
    v.sort_by_key(|s| s.to_lowercase());
    v
}

pub fn profiles(guid: &str) -> Vec<String> {
    if guid.is_empty() { Vec::new() } else { profiles_in(&dir(), guid) }
}

// ---------------------------------------------------------------------------------------------
// Publicação binária atômica (`estado.bin` + `Local\PrismaEqState`)

static BINARY_GEN: AtomicU64 = AtomicU64::new(0);
static ACTIVE_OVERRIDES: Mutex<Vec<StreamOverride>> = Mutex::new(Vec::new());

struct ShmemWriter {
    handle: windows::Win32::Foundation::HANDLE,
    ptr: *mut u8,
}

// SAFETY: Protegido exclusivamente pelo Mutex `SHMEM_WRITER`.
unsafe impl Send for ShmemWriter {}

impl Drop for ShmemWriter {
    fn drop(&mut self) {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Memory::{UnmapViewOfFile, MEMORY_MAPPED_VIEW_ADDRESS};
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

impl ShmemWriter {
    /// Mapeamento apoiado em arquivo (`<base>\estado.shm`) compartilhável entre Sessão 1 e Sessão 0.
    fn open_or_create(base: &Path) -> Option<Self> {
        use windows::Win32::Foundation::{CloseHandle, HANDLE};
        use windows::Win32::System::Memory::{CreateFileMappingW, MapViewOfFile, FILE_MAP_ALL_ACCESS, PAGE_READWRITE};
        let path = base.join(SHARED_STATE_FILE);
        let file = OpenOptions::new().read(true).write(true).create(true).share_mode(7).open(&path).ok()?;
        if file.metadata().ok().is_none_or(|m| m.len() < SHARED_STATE_SIZE as u64) {
            file.set_len(SHARED_STATE_SIZE as u64).ok()?;
        }
        unsafe {
            let handle = CreateFileMappingW(HANDLE(file.as_raw_handle()), None, PAGE_READWRITE, 0, SHARED_STATE_SIZE as u32, None).ok()?;
            let view = MapViewOfFile(handle, FILE_MAP_ALL_ACCESS, 0, 0, SHARED_STATE_SIZE);
            if view.Value.is_null() {
                let _ = CloseHandle(handle);
                return None;
            }
            Some(ShmemWriter { handle, ptr: view.Value as *mut u8 })
        }
    }

    /// Seqlock par/ímpar: publica geração ímpar antes de mutar e geração par ao concluir.
    fn write_snapshot(&mut self, bytes: &[u8], generation: u64) {
        if bytes.len() < STATE_HEADER_LEN || bytes.len() > SHARED_STATE_SIZE {
            return;
        }
        let even_gen = if generation == 0 { 2 } else { (generation + 1) & !1 };
        unsafe {
            let seq = &*(self.ptr.add(8) as *const AtomicU64);
            let prev = seq.load(Ordering::Relaxed);
            let writing = (prev & !1).wrapping_add(1);
            seq.store(writing, Ordering::Release);
            std::sync::atomic::fence(Ordering::Release);
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), self.ptr, 8);
            std::ptr::copy_nonoverlapping(bytes.as_ptr().add(16), self.ptr.add(16), bytes.len() - 16);
            std::sync::atomic::fence(Ordering::Release);
            seq.store(even_gen, Ordering::Release);
        }
    }
}

static SHMEM_WRITER: Mutex<Option<ShmemWriter>> = Mutex::new(None);

fn next_generation(base: &Path) -> u64 {
    let cur = BINARY_GEN.load(Ordering::Relaxed);
    if cur == 0 {
        let on_disk = std::fs::read(base.join("estado.bin"))
            .ok()
            .and_then(|b| peek_generation(&b).map(|(g, _)| g))
            .unwrap_or(0);
        let aligned = (on_disk + 1) & !1;
        let _ = BINARY_GEN.compare_exchange(0, aligned, Ordering::AcqRel, Ordering::Relaxed);
    }
    // Sempre devolve geração par não nula (2, 4, 6...) para o seqlock em `estado.shm`.
    (BINARY_GEN.fetch_add(2, Ordering::AcqRel) + 2) & !1
}

/// Reconstrói e grava `estado.bin` atomicamente a partir dos arquivos do diretório `base` +
/// overrides por fluxo ativos. Quando `base` é o diretório oficial, também atualiza `Local\PrismaEqState`.
pub fn publish_binary_in(base: &Path, overrides: &[StreamOverride]) -> Result<u64, String> {
    let mut by_guid: HashMap<String, DeviceSlot> = HashMap::new();
    if let Ok(rd) = std::fs::read_dir(base) {
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.ends_with(".txt") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(entry.path()) else { continue };
            let prof = if text.trim().is_empty() { Profile::default() } else { Profile::import(&text).0 };
            if name.eq_ignore_ascii_case("perfil.txt") {
                let slot = by_guid.entry(String::new()).or_insert_with(|| DeviceSlot {
                    guid: String::new(),
                    game_profile: None,
                    device_profile: None,
                });
                slot.device_profile = Some(prof);
            } else if let Some(rest) = name.strip_prefix("perfil-") {
                let g = rest.trim_end_matches(".txt").to_ascii_lowercase();
                let slot = by_guid.entry(g.clone()).or_insert_with(|| DeviceSlot {
                    guid: g,
                    game_profile: None,
                    device_profile: None,
                });
                slot.device_profile = Some(prof);
            } else if let Some(rest) = name.strip_prefix("jogo-") {
                let g = rest.trim_end_matches(".txt").to_ascii_lowercase();
                let slot = by_guid.entry(g.clone()).or_insert_with(|| DeviceSlot {
                    guid: g,
                    game_profile: None,
                    device_profile: None,
                });
                slot.game_profile = Some(prof);
            }
        }
    }
    let mut devices: Vec<DeviceSlot> = by_guid.into_values().collect();
    devices.sort_by(|a, b| a.guid.cmp(&b.guid));

    let generation = next_generation(base);
    let snap = StateSnapshot { generation, devices, stream_overrides: overrides.to_vec() };
    let bytes = snap.encode();
    std::fs::create_dir_all(base).map_err(|e| format!("pasta {}: {e}", base.display()))?;
    write_whole(&base.join("estado.bin"), &bytes).map_err(|e| format!("não gravei estado.bin: {e}"))?;

    if base == dir() {
        if let Ok(mut w) = SHMEM_WRITER.lock() {
            if w.is_none() {
                *w = ShmemWriter::open_or_create(base);
            }
            if let Some(writer) = w.as_mut() {
                writer.write_snapshot(&bytes, generation);
            }
        }
    }
    Ok(generation)
}

fn current_overrides(base: &Path) -> Vec<StreamOverride> {
    if base == dir() {
        ACTIVE_OVERRIDES.lock().map(|v| v.clone()).unwrap_or_default()
    } else {
        Vec::new()
    }
}

/// Deixa no lugar só o perfil de jogo pedido (`Some((guid, nome))`) ou nenhum. Devolve o erro para o log.
pub fn apply_in(base: &Path, want: Option<(&str, &str)>) -> Result<(), String> {
    let keep = want.map(|(g, _)| format!("jogo-{g}.txt"));
    let mut changed = false;
    if let Ok(rd) = std::fs::read_dir(base) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with("jogo-") && name.ends_with(".txt") && Some(&name) != keep.as_ref() {
                std::fs::remove_file(e.path()).map_err(|err| format!("não apaguei {name}: {err}"))?;
                changed = true;
            }
        }
    }
    if let (Some((guid, profile)), Some(keep)) = (want, keep) {
        let text = std::fs::read(base.join("perfis").join(guid).join(format!("{profile}.txt"))).map_err(|e| format!("não li o perfil {profile}: {e}"))?;
        let dest = base.join(keep);
        // Só grava se mudou: o APO troca o som a cada gravação.
        if std::fs::read(&dest).ok().as_deref() != Some(&text[..]) {
            write_whole(&dest, &text).map_err(|e| format!("não gravei {}: {e}", dest.display()))?;
            changed = true;
        }
    }
    if changed || !base.join("estado.bin").exists() {
        let ov = current_overrides(base);
        let _ = publish_binary_in(base, &ov);
    }
    Ok(())
}

pub fn apply(want: Option<(&str, &str)>) -> Result<(), String> {
    apply_in(&dir(), want)
}

/// Acompanha o perfil de EQ ativo do jogo em execução e reaplica quando muda o jogo,
/// o perfil ou o dispositivo de saída (inclusive troca da saída padrão do Windows).
#[derive(Default, Debug)]
pub struct GameEq {
    last: Option<Option<(String, String)>>,
    last_seq: u64,
    cached_default_guid: String,
}

impl GameEq {
    pub fn invalidate(&mut self) {
        self.last = None;
        self.last_seq = 0;
    }

    pub fn sync_in(
        &mut self,
        base: &Path,
        active: Option<(&str, &str)>,
        default_seq: u64,
        watched: bool,
        read_default_id: impl FnOnce() -> Option<String>,
    ) -> Result<bool, String> {
        let want = match active {
            None => None,
            Some((chosen_out, profile)) => {
                let guid = if !chosen_out.is_empty() {
                    guid_of(chosen_out)
                } else {
                    if !watched || self.last_seq != default_seq || self.last.is_none() {
                        self.cached_default_guid = read_default_id().map(|id| guid_of(&id)).unwrap_or_default();
                        self.last_seq = default_seq;
                    }
                    self.cached_default_guid.clone()
                };
                Some((guid, profile.to_string()))
            }
        };
        if self.last.as_ref() == Some(&want) {
            return Ok(false);
        }
        let res = apply_in(base, want.as_ref().filter(|(g, _)| !g.is_empty()).map(|(g, p)| (g.as_str(), p.as_str())));
        self.last = Some(want);
        res.map(|()| true)
    }

    pub fn sync(
        &mut self,
        active: Option<(&str, &str)>,
        default_seq: u64,
        watched: bool,
        read_default_id: impl FnOnce() -> Option<String>,
    ) -> Result<bool, String> {
        self.sync_in(&dir(), active, default_seq, watched, read_default_id)
    }
}

// ---------------------------------------------------------------------------------------------
// Correlação SFX por aplicativo (`streams.bin` ↔ `IAudioSessionControl2` PIDs via timestamp QPC)

/// Lê os fluxos SFX ativos publicados pelo APO em `streams.bin`.
pub fn read_streams_in(base: &Path) -> Vec<StreamSlot> {
    let Ok(bytes) = std::fs::read(base.join("streams.bin")) else { return Vec::new() };
    StreamTable::decode(&bytes).map(|t| t.active_slots()).unwrap_or_default()
}

/// Estado do correlacionador de fluxos SFX com sessões de áudio de programas.
#[derive(Default)]
pub struct StreamCorrelator {
    /// `pid -> (exe_lower, first_seen_qpc_ms)`
    seen_pids: HashMap<u32, (String, u64)>,
    /// `instance_id -> (pid, device_guid, profile_name)`
    assigned: HashMap<u32, (u32, String, String)>,
}

impl StreamCorrelator {
    /// Atualiza correlações entre sessões `(pid, exe, device_guid)` e `slots` do APO.
    /// Só vincula um fluxo SFX quando há correspondência temporal única (`<= 1500 ms`) no mesmo
    /// aparelho; fluxos já abertos antes ou ambíguos caem automaticamente no fallback por aparelho.
    pub fn update(
        &mut self,
        now_qpc_ms: u64,
        sessions: &[(u32, String, String)],
        eq_apps: &[(String, String)],
        slots: &[StreamSlot],
    ) -> Vec<(u32, String, String)> {
        // Registra primeira aparição de cada PID ativo.
        let mut live_pids = HashMap::new();
        for (pid, exe, dev_guid) in sessions {
            let exe_low = exe.to_ascii_lowercase();
            let first = self.seen_pids.entry(*pid).or_insert_with(|| (exe_low.clone(), now_qpc_ms));
            if first.0 != exe_low {
                *first = (exe_low.clone(), now_qpc_ms);
            }
            live_pids.insert(*pid, (exe_low, dev_guid.clone(), first.1));
        }
        self.seen_pids.retain(|pid, _| live_pids.contains_key(pid));

        // Remove correlações de fluxos encerrados ou PIDs fechados ou regras apagadas.
        let active_ids: Vec<u32> = slots.iter().filter(|s| s.active).map(|s| s.instance_id).collect();
        self.assigned.retain(|inst, (pid, _, prof)| {
            if !active_ids.contains(inst) {
                return false;
            }
            let Some((exe_low, _, _)) = live_pids.get(pid) else { return false };
            eq_apps.iter().any(|(e, p)| e.eq_ignore_ascii_case(exe_low) && p == prof)
        });

        // Tenta correlacionar novos PIDs com regra de EQ a slots SFX ainda livres.
        const WINDOW_MS: u64 = 1500;
        for (&pid, (exe_low, dev_guid, seen_ms)) in &live_pids {
            let Some((_, prof_name)) = eq_apps.iter().find(|(e, _)| e.eq_ignore_ascii_case(exe_low)) else { continue };
            if self.assigned.values().any(|(p, _, _)| *p == pid) {
                continue;
            }
            let target_hash = guid_hash(dev_guid);
            let candidates: Vec<&StreamSlot> = slots
                .iter()
                .filter(|s| {
                    s.active
                        && !self.assigned.contains_key(&s.instance_id)
                        && (s.device_guid_hash == target_hash || dev_guid.is_empty())
                        && s.lock_qpc_ms.abs_diff(*seen_ms) <= WINDOW_MS
                })
                .collect();
            if candidates.len() == 1 {
                self.assigned.insert(candidates[0].instance_id, (pid, dev_guid.clone(), prof_name.clone()));
            }
        }

        let mut out: Vec<(u32, String, String)> = self
            .assigned
            .iter()
            .map(|(&inst, (_, g, p))| (inst, g.clone(), p.clone()))
            .collect();
        out.sort_by_key(|(inst, _, _)| *inst);
        out
    }
}

static CORRELATOR: Mutex<Option<(Instant, StreamCorrelator)>> = Mutex::new(None);

/// Executa correlação periódica (<= 1 Hz) de fluxos SFX com sessões de áudio e publica overrides
/// em `estado.bin` / `Local\PrismaEqState` quando houver mudança.
pub fn sync_stream_correlations(
    sessions: &[super::audio::Session],
    eq_apps: &[(String, String)],
    snd_apps: &[crate::config::SndApp],
) {
    if eq_apps.is_empty() {
        let need_clear = ACTIVE_OVERRIDES.lock().map(|v| !v.is_empty()).unwrap_or(false);
        if need_clear {
            if let Ok(mut v) = ACTIVE_OVERRIDES.lock() {
                v.clear();
            }
            let _ = publish_binary_in(&dir(), &[]);
        }
        return;
    }
    let now = Instant::now();
    let Ok(mut guard) = CORRELATOR.lock() else { return };
    if let Some((last, _)) = guard.as_ref() {
        if now.duration_since(*last) < Duration::from_secs(1) {
            return;
        }
    }
    let (_, corr) = guard.get_or_insert_with(|| (now, StreamCorrelator::default()));
    let default_guid = super::audio::default_id(false).map(|id| guid_of(&id)).unwrap_or_default();
    let sess_tuples: Vec<(u32, String, String)> = sessions
        .iter()
        .filter(|s| s.active)
        .map(|s| {
            let chosen = snd_apps
                .iter()
                .find(|a| a.exe.eq_ignore_ascii_case(&s.exe))
                .map(|a| a.output.as_str())
                .unwrap_or("");
            let g = if chosen.is_empty() { default_guid.clone() } else { guid_of(chosen) };
            (s.pid, s.exe.clone(), g)
        })
        .collect();
    let base = dir();
    let slots = read_streams_in(&base);
    let matches = corr.update(super::audio::qpc_ms(), &sess_tuples, eq_apps, &slots);
    if let Some((last, _)) = guard.as_mut() {
        *last = now;
    }
    drop(guard);

    let mut overrides = Vec::new();
    for (inst_id, dev_guid, prof_name) in matches {
        if let Some(p) = load_in(&base, &dev_guid, &prof_name) {
            overrides.push(StreamOverride { instance_id: inst_id, profile: p });
        }
    }
    let changed = if let Ok(mut active) = ACTIVE_OVERRIDES.lock() {
        if *active != overrides {
            *active = overrides.clone();
            true
        } else {
            false
        }
    } else {
        false
    };
    if changed {
        let _ = publish_binary_in(&base, &overrides);
    }
}

/// Nome que serve de arquivo: sem os caracteres que o Windows recusa, até 60 letras.
pub fn clean_name(s: &str) -> String {
    s.chars().filter(|c| !c.is_control() && !r#"<>:"/\|?*"#.contains(*c)).take(60).collect::<String>().trim().trim_end_matches('.').to_string()
}

fn file_in(base: &Path, guid: &str, name: &str) -> PathBuf {
    base.join("perfis").join(guid).join(format!("{name}.txt"))
}

/// Perfil guardado (Prisma ou Equalizer APO). Linhas que não deu para ler ficam de fora.
pub fn load_in(base: &Path, guid: &str, name: &str) -> Option<prisma_eq::Profile> {
    std::fs::read_to_string(file_in(base, guid, name)).ok().map(|t| prisma_eq::Profile::import(&t).0)
}

pub fn save_in(base: &Path, guid: &str, name: &str, p: &prisma_eq::Profile) -> Result<(), String> {
    let f = file_in(base, guid, name);
    if let Some(d) = f.parent() {
        std::fs::create_dir_all(d).map_err(|e| format!("pasta {}: {e}", d.display()))?;
    }
    write_if_changed(&f, &p.to_text())
}

fn write_if_changed(f: &Path, text: &str) -> Result<(), String> {
    // O APO troca o som a cada gravação: só grava o que mudou.
    if std::fs::read_to_string(f).ok().as_deref() == Some(text) {
        return Ok(());
    }
    write_whole(f, text.as_bytes()).map_err(|e| format!("não gravei {}: {e}", f.display()))
}

/// O APO lê o arquivo a qualquer hora: grava ao lado e troca de uma vez, para ele nunca ver meio perfil.
fn write_whole(f: &Path, b: &[u8]) -> std::io::Result<()> {
    let tmp = f.with_extension("tmp");
    std::fs::write(&tmp, b)?;
    std::fs::rename(&tmp, f).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

pub fn rename_in(base: &Path, guid: &str, old: &str, new: &str) -> Result<(), String> {
    std::fs::rename(file_in(base, guid, old), file_in(base, guid, new)).map_err(|e| format!("não renomeei {old}: {e}"))
}

pub fn remove_in(base: &Path, guid: &str, name: &str) -> Result<(), String> {
    std::fs::remove_file(file_in(base, guid, name)).map_err(|e| format!("não apaguei {name}: {e}"))
}

/// O que o aparelho toca fora dos jogos: `perfil-<guid>.txt` + snapshot binário `estado.bin`.
/// `None` é o plano (arquivo vazio, para não cair no `perfil.txt` geral).
pub fn set_device_in(base: &Path, guid: &str, p: Option<&prisma_eq::Profile>) -> Result<(), String> {
    std::fs::create_dir_all(base).map_err(|e| format!("pasta {}: {e}", base.display()))?;
    let path = base.join(format!("perfil-{guid}.txt"));
    let text = p.map(|p| p.to_text()).unwrap_or_default();
    let changed = std::fs::read_to_string(&path).ok().as_deref() != Some(text.as_str());
    if changed {
        write_whole(&path, text.as_bytes()).map_err(|e| format!("não gravei {}: {e}", path.display()))?;
    }
    if changed || !base.join("estado.bin").exists() {
        let ov = current_overrides(base);
        publish_binary_in(base, &ov)?;
    }
    Ok(())
}

pub fn load(guid: &str, name: &str) -> Option<prisma_eq::Profile> {
    load_in(&dir(), guid, name)
}
pub fn save(guid: &str, name: &str, p: &prisma_eq::Profile) -> Result<(), String> {
    save_in(&dir(), guid, name, p)
}
pub fn rename(guid: &str, old: &str, new: &str) -> Result<(), String> {
    rename_in(&dir(), guid, old, new)
}
pub fn remove(guid: &str, name: &str) -> Result<(), String> {
    remove_in(&dir(), guid, name)
}
pub fn set_device(guid: &str, p: Option<&prisma_eq::Profile>) -> Result<(), String> {
    set_device_in(&dir(), guid, p)
}

/// Lê um arquivo para importar (até 256 KB): o perfil e as linhas que ficaram de fora.
pub fn import_file(path: &Path) -> Result<(prisma_eq::Profile, Vec<String>), String> {
    let len = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if len > 256 * 1024 {
        return Err("arquivo grande demais".into());
    }
    let text = std::fs::read(path).map_err(|e| e.to_string())?;
    Ok(prisma_eq::Profile::import(&String::from_utf8_lossy(&text)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guid_do_aparelho() {
        assert_eq!(guid_of("{0.0.0.00000000}.{AB12-CD}"), "ab12-cd");
        assert_eq!(guid_of(""), "");
    }

    #[test]
    fn perfil_do_jogo_entra_e_sai() {
        let base = std::env::temp_dir().join(format!("prisma-eq-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join(r"perfis\g1")).unwrap();
        std::fs::write(base.join(r"perfis\g1\FPS.txt"), "preamp=3").unwrap();
        std::fs::write(base.join(r"perfis\g1\jogos.txt"), "preamp=1").unwrap();
        std::fs::write(base.join(r"perfis\g1\nota.md"), "").unwrap();
        assert_eq!(profiles_in(&base, "g1"), ["FPS", "jogos"]);
        assert!(profiles_in(&base, "outro").is_empty());

        std::fs::write(base.join("jogo-velho.txt"), "x").unwrap();
        apply_in(&base, Some(("g1", "FPS"))).unwrap();
        assert_eq!(std::fs::read_to_string(base.join("jogo-g1.txt")).unwrap(), "preamp=3");
        assert!(!base.join("jogo-velho.txt").exists());
        // estado.bin foi publicado junto com o perfil do jogo.
        let snap = StateSnapshot::decode(&std::fs::read(base.join("estado.bin")).unwrap()).unwrap();
        assert_eq!(snap.resolve(99, "g1").map(|p| p.preamp_db), Some(3.0));

        assert!(apply_in(&base, Some(("g1", "sumiu"))).is_err());
        apply_in(&base, None).unwrap();
        assert!(!base.join("jogo-g1.txt").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn biblioteca_de_perfis() {
        assert_eq!(clean_name(" Fone: <bom>? "), "Fone bom");
        assert_eq!(clean_name("a.."), "a");
        let base = std::env::temp_dir().join(format!("prisma-eq-lib-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let p = prisma_eq::Profile::parse("preamp=-3\nFilter 1: ON PK Fc 100 Hz Gain 2 dB Q 1").unwrap();
        save_in(&base, "g", "Fone", &p).unwrap();
        assert_eq!(load_in(&base, "g", "Fone"), Some(p.clone()));
        rename_in(&base, "g", "Fone", "Fone 2").unwrap();
        assert_eq!(profiles_in(&base, "g"), ["Fone 2"]);
        set_device_in(&base, "g", Some(&p)).unwrap();
        assert_eq!(std::fs::read_to_string(base.join("perfil-g.txt")).unwrap(), p.to_text());
        let snap = StateSnapshot::decode(&std::fs::read(base.join("estado.bin")).unwrap()).unwrap();
        assert_eq!(snap.resolve(1, "g"), Some(&p));
        set_device_in(&base, "g", None).unwrap();
        assert_eq!(std::fs::read_to_string(base.join("perfil-g.txt")).unwrap(), "");
        remove_in(&base, "g", "Fone 2").unwrap();
        assert!(profiles_in(&base, "g").is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn correlacao_sfx_unica_e_ambigua() {
        let mut corr = StreamCorrelator::default();
        let eq_apps = vec![("game.exe".to_string(), "FPS".to_string())];
        let dev_hash = guid_hash("g1");
        let slots = vec![StreamSlot {
            instance_id: 42,
            active: true,
            device_guid_hash: dev_hash,
            lock_qpc_ms: 10_000,
            pid_hint: 0,
            sample_rate: 48_000,
        }];
        let sessions = vec![(777u32, "game.exe".to_string(), "g1".to_string())];
        // Correspondência temporal única (delta 200 ms <= 1500 ms) vincula o slot 42.
        let m = corr.update(10_200, &sessions, &eq_apps, &slots);
        assert_eq!(m, vec![(42, "g1".to_string(), "FPS".to_string())]);

        // Novo app com dois slots simultâneos no mesmo aparelho -> ambíguo, não vincula errado.
        let eq_apps2 = vec![("game.exe".to_string(), "FPS".to_string()), ("music.exe".to_string(), "Musica".to_string())];
        let slots2 = vec![
            slots[0],
            StreamSlot { instance_id: 43, active: true, device_guid_hash: dev_hash, lock_qpc_ms: 20_000, pid_hint: 0, sample_rate: 48_000 },
            StreamSlot { instance_id: 44, active: true, device_guid_hash: dev_hash, lock_qpc_ms: 20_050, pid_hint: 0, sample_rate: 48_000 },
        ];
        let sessions2 = vec![
            (777u32, "game.exe".to_string(), "g1".to_string()),
            (888u32, "music.exe".to_string(), "g1".to_string()),
        ];
        let m2 = corr.update(20_100, &sessions2, &eq_apps2, &slots2);
        assert_eq!(m2, vec![(42, "g1".to_string(), "FPS".to_string())]);

        // Quando o slot fecha, a vinculação sai automaticamente.
        let m3 = corr.update(25_000, &sessions2, &eq_apps2, &[]);
        assert!(m3.is_empty());
    }

    #[test]
    fn reaplica_ao_trocar_saida_com_jogo_aberto() {
        let base = std::env::temp_dir().join(format!("prisma-eq-switch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join(r"perfis\g1")).unwrap();
        std::fs::create_dir_all(base.join(r"perfis\g2")).unwrap();
        std::fs::write(base.join(r"perfis\g1\FPS.txt"), "preamp=-2").unwrap();
        std::fs::write(base.join(r"perfis\g2\FPS.txt"), "preamp=4").unwrap();

        let mut eq = GameEq::default();
        let mut reads = 0usize;
        let d1 = || {
            reads += 1;
            Some("{0.0.0.00000000}.{g1}".to_string())
        };
        // 1. Jogo abre usando a saída padrão g1.
        assert!(eq.sync_in(&base, Some(("", "FPS")), 1, true, d1).unwrap());
        assert_eq!(reads, 1);
        assert_eq!(std::fs::read_to_string(base.join("jogo-g1.txt")).unwrap(), "preamp=-2");

        // 2. Mesma seq com watcher ativo: não consulta COM de novo nem reaplica.
        assert!(!eq.sync_in(&base, Some(("", "FPS")), 1, true, || {
            reads += 1;
            Some("{0.0.0.00000000}.{g1}".to_string())
        }).unwrap());
        assert_eq!(reads, 1);

        // 3. Saída padrão muda para g2 com jogo ainda aberto: remove jogo-g1.txt e grava jogo-g2.txt.
        assert!(eq.sync_in(&base, Some(("", "FPS")), 2, true, || {
            reads += 1;
            Some("{0.0.0.00000000}.{g2}".to_string())
        }).unwrap());
        assert_eq!(reads, 2);
        assert!(!base.join("jogo-g1.txt").exists());
        assert_eq!(std::fs::read_to_string(base.join("jogo-g2.txt")).unwrap(), "preamp=4");

        // 4. Troca para g3 que não tem o perfil "FPS": limpa o anterior e retorna erro.
        assert!(eq.sync_in(&base, Some(("", "FPS")), 3, true, || Some("{0.0.0.00000000}.{g3}".into())).is_err());
        assert!(!base.join("jogo-g2.txt").exists());
        assert!(!base.join("jogo-g3.txt").exists());

        // 5. Volta para g1 (ou escolha explícita em snd_apps): reaplica normalmente.
        assert!(eq.sync_in(&base, Some(("{0.0.0.00000000}.{g1}", "FPS")), 3, true, || None).unwrap());
        assert_eq!(std::fs::read_to_string(base.join("jogo-g1.txt")).unwrap(), "preamp=-2");

        // 6. Jogo fecha: limpa tudo.
        assert!(eq.sync_in(&base, None, 3, true, || None).unwrap());
        assert!(!base.join("jogo-g1.txt").exists());
        let _ = std::fs::remove_dir_all(&base);
    }
}

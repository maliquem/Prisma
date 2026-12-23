//! Edição completa de um plano de energia: tudo o que o Windows registra, inclusive o oculto.

use std::os::windows::process::CommandExt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use windows::core::GUID;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::InvalidateRect;
use windows::Win32::System::Power::*;

use super::power::parse_guid;

/// Opções do Windows que não pertencem a nenhum grupo.
const NO_GROUP: GUID = GUID::from_u128(0xfea3413e_7e05_4911_9a71_700331f1c294);
const HIDDEN: u32 = 1;
const NO_WINDOW: u32 = 0x0800_0000;
/// Teto seguro de alocação para strings UTF-16 das APIs de energia (4096 code units).
const MAX_STR_BYTES: u32 = 8192;

#[derive(Clone, Debug)]
pub enum Kind {
    Options(Vec<(String, u32)>),
    Range { min: u32, max: u32, step: u32, unit: String },
}

#[derive(Clone, Debug)]
pub struct Setting {
    pub group: String,
    pub sub: GUID,
    pub id: GUID,
    pub name: String,
    pub desc: String,
    pub hidden: bool,
    pub kind: Kind,
    pub ac: u32,
    pub dc: u32,
}

/// `None` enquanto a lista é montada.
pub type Shared = Arc<Mutex<Option<Vec<Setting>>>>;

fn text(buf: &[u16]) -> String {
    let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// Lê string UTF-16 de APIs `PowerRead*` com retry único em `ERROR_MORE_DATA` (até `MAX_STR_BYTES`).
fn read_wide_retry<F>(initial_bytes: u32, mut call: F) -> Option<String>
where
    F: FnMut(*mut u8, &mut u32) -> WIN32_ERROR,
{
    let init = initial_bytes.clamp(2, MAX_STR_BYTES);
    let mut buf = vec![0u16; (init as usize + 1) / 2];
    let mut size = (buf.len() * 2) as u32;
    let r = call(buf.as_mut_ptr() as *mut u8, &mut size);
    if r == ERROR_SUCCESS {
        let used = (size as usize / 2).min(buf.len());
        return Some(text(&buf[..used]));
    }
    if r == ERROR_MORE_DATA && size > 0 && size <= MAX_STR_BYTES {
        let units = (size as usize + 1) / 2 + 1;
        buf.resize(units, 0);
        let mut retry_size = (buf.len() * 2) as u32;
        if call(buf.as_mut_ptr() as *mut u8, &mut retry_size) == ERROR_SUCCESS {
            let used = (retry_size as usize / 2).min(buf.len());
            return Some(text(&buf[..used]));
        }
    }
    None
}

fn name_of(sub: Option<&GUID>, setting: Option<&GUID>) -> String {
    read_wide_retry(512, |ptr, size| unsafe {
        PowerReadFriendlyName(
            None,
            None,
            sub.map(|g| g as *const _),
            setting.map(|g| g as *const _),
            Some(ptr),
            size,
        )
    })
    .unwrap_or_default()
}

fn desc_of(sub: Option<&GUID>, setting: Option<&GUID>) -> String {
    read_wide_retry(1024, |ptr, size| unsafe {
        PowerReadDescription(
            None,
            None,
            sub.map(|g| g as *const _),
            setting.map(|g| g as *const _),
            Some(ptr),
            size,
        )
    })
    .unwrap_or_default()
}

fn guids(sub: Option<&GUID>, access: POWER_DATA_ACCESSOR) -> Vec<GUID> {
    let mut out = Vec::new();
    unsafe {
        for i in 0.. {
            let mut g = GUID::zeroed();
            let mut size = std::mem::size_of::<GUID>() as u32;
            let r = PowerEnumerate(None, None, sub.map(|g| g as *const _), access, i, Some(&mut g as *mut GUID as *mut u8), &mut size);
            if r.0 != 0 {
                break;
            }
            out.push(g);
        }
    }
    out
}

/// Alguns drivers dão só o nome de cada opção: aí o valor é a própria posição.
fn options(sub: &GUID, id: &GUID) -> Vec<(String, u32)> {
    let mut out = Vec::new();
    for i in 0..256u32 {
        let Some(label) = read_wide_retry(512, |ptr, len| unsafe {
            PowerReadPossibleFriendlyName(None, Some(sub), Some(id), i, Some(ptr), len)
        }) else {
            break;
        };
        let (mut value, mut size) = (i, 4u32);
        unsafe {
            let _ = PowerReadPossibleValue(None, Some(sub), Some(id), None, i, Some(&mut value as *mut u32 as *mut u8), &mut size);
        }
        out.push((label, value));
    }
    out
}

/// Faixa de valores. Quem não tem máximo é opção de lista.
fn range(sub: &GUID, id: &GUID) -> Option<Kind> {
    let (mut min, mut max, mut step) = (0u32, 0u32, 1u32);
    unsafe {
        if PowerReadValueMax(None, Some(sub), Some(id), &mut max).0 != 0 {
            return None;
        }
        let _ = PowerReadValueMin(None, Some(sub), Some(id), &mut min);
        let _ = PowerReadValueIncrement(None, Some(sub), Some(id), &mut step);
    }
    let unit = read_wide_retry(256, |ptr, size| unsafe {
        PowerReadValueUnitsSpecifier(None, Some(sub), Some(id), Some(ptr), size)
    })
    .unwrap_or_default();
    Some(Kind::Range { min, max: max.max(min), step: step.max(1), unit: if unit.is_empty() { unit } else { format!(" {unit}") } })
}

pub fn read(scheme: &GUID) -> Vec<Setting> {
    let mut out = Vec::new();
    let mut groups = guids(None, ACCESS_SUBGROUP);
    groups.push(NO_GROUP);
    for sub in groups {
        let group = if sub == NO_GROUP { crate::i18n::tr("Geral").into_owned() } else { name_of(Some(&sub), None) };
        for id in guids(Some(&sub), ACCESS_INDIVIDUAL_SETTING) {
            let hidden = unsafe { PowerReadSettingAttributes(Some(&sub), Some(&id)) } & HIDDEN != 0;
            let kind = range(&sub, &id).unwrap_or_else(|| Kind::Options(options(&sub, &id)));
            let (mut ac, mut dc) = (0u32, 0u32);
            unsafe {
                let _ = PowerReadACValueIndex(None, Some(scheme), Some(&sub), Some(&id), &mut ac);
                let _ = PowerReadDCValueIndex(None, Some(scheme), Some(&sub), Some(&id), &mut dc);
            }
            let name = name_of(Some(&sub), Some(&id));
            if !name.is_empty() {
                let desc = desc_of(Some(&sub), Some(&id));
                out.push(Setting { group: group.clone(), sub, id, name, desc, hidden, kind, ac, dc });
            }
        }
    }
    out
}

static LOAD_GEN: AtomicU64 = AtomicU64::new(0);
static LOAD_REQ: AtomicU64 = AtomicU64::new(0);

/// Contador monotônico incrementado a cada conclusão de `load()` (impede ABA no cache de visualização).
pub fn generation() -> u64 {
    LOAD_GEN.load(Ordering::Acquire)
}

pub fn load(shared: Shared, scheme: GUID, window: isize) {
    let req = LOAD_REQ.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
    *shared.lock().unwrap_or_else(|e| e.into_inner()) = None;
    let _ = std::thread::Builder::new().name("plano".into()).spawn(move || {
        let list = read(&scheme);
        if LOAD_REQ.load(Ordering::Acquire) != req {
            return;
        }
        *shared.lock().unwrap_or_else(|e| e.into_inner()) = Some(list);
        LOAD_GEN.fetch_add(1, Ordering::Release);
        if window != 0 {
            unsafe {
                let _ = InvalidateRect(Some(HWND(window as *mut _)), None, false);
            }
        }
    });
}

/// Grava um valor. No plano ativo, o Windows só aplica ao ativar de novo.
pub fn write(scheme: &GUID, s: &Setting, dc: bool, value: u32, active: bool) -> bool {
    unsafe {
        let done = if dc {
            PowerWriteDCValueIndex(None, scheme, Some(&s.sub), Some(&s.id), value) == 0
        } else {
            PowerWriteACValueIndex(None, scheme, Some(&s.sub), Some(&s.id), value).0 == 0
        };
        if !done {
            return false;
        }
        if active {
            let _ = PowerSetActiveScheme(None, Some(scheme));
        }
        true
    }
}

pub fn has_battery() -> bool {
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    const NO_BATTERY: u8 = 128;
    let mut s = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut s) }.is_ok() && s.BatteryFlag & NO_BATTERY == 0
}

fn powercfg(args: &[&str]) -> Option<String> {
    let tool = super::system_tool("powercfg");
    let out = std::process::Command::new(tool).args(args).creation_flags(NO_WINDOW).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).to_string())
}

/// Exportar exige administrador. Sem isso o Windows deixa um arquivo vazio, que aqui não fica.
pub fn export(path: &str, id: &str) -> bool {
    let done = powercfg(&["/export", path, id]).is_some() && std::fs::metadata(path).is_ok_and(|m| m.len() > 0);
    if !done {
        let _ = std::fs::remove_file(path);
    }
    done
}

/// Devolve o id do plano novo.
pub fn import(path: &str) -> Option<String> {
    if std::fs::metadata(path).map_or(true, |m| m.len() == 0) {
        return None;
    }
    let out = powercfg(&["/import", path])?;
    out.split(|c: char| !c.is_ascii_hexdigit() && c != '-').find(|p| p.len() == 36 && parse_guid(p).is_some()).map(str::to_ascii_lowercase)
}

/// Caminho do backup `.pow` de um plano antes da primeira edição.
pub fn backup_path(dir: &std::path::Path, id: &str) -> std::path::PathBuf {
    dir.join(format!("{id}.pow"))
}

/// Guarda o plano como ele estava antes da primeira edição.
pub fn backup(dir: &std::path::Path, id: &str) {
    let path = backup_path(dir, id);
    if !path.exists() && std::fs::create_dir_all(dir).is_ok() {
        export(&path.display().to_string(), id);
    }
}

/// Restaura o backup `.pow` sobre o mesmo GUID do plano sem risco de perder o plano caso o arquivo falhe.
pub fn restore_backup(dir: &std::path::Path, id: &str, active: bool) -> bool {
    let Some(target_guid) = parse_guid(id) else {
        return false;
    };
    let path = backup_path(dir, id);
    if std::fs::metadata(&path).map_or(true, |m| !m.is_file() || m.len() == 0) {
        return false;
    }
    let path_str = path.to_string_lossy().to_string();

    // Se o esquema ainda não existir, importa direto para o GUID original.
    if powercfg(&["/import", &path_str, id]).is_some() {
        if active {
            unsafe {
                let _ = PowerSetActiveScheme(None, Some(&target_guid));
            }
        }
        return true;
    }

    // Valida o .pow importando num GUID temporário ANTES de remover o esquema atual.
    let Some(temp_id) = import(&path_str) else {
        return false;
    };
    let Some(temp_guid) = parse_guid(&temp_id) else {
        let _ = powercfg(&["/delete", &temp_id]);
        return false;
    };

    let was_active = active
        || super::power::active().is_some_and(|a| a.eq_ignore_ascii_case(id));
    if was_active {
        // O Windows recusa apagar o esquema ativo: troca temporariamente para o esquema já restaurado.
        if unsafe { PowerSetActiveScheme(None, Some(&temp_guid)) }.0 != 0 {
            let _ = powercfg(&["/delete", &temp_id]);
            return false;
        }
    }

    if powercfg(&["/delete", id]).is_none() {
        if was_active {
            unsafe {
                let _ = PowerSetActiveScheme(None, Some(&target_guid));
            }
        }
        let _ = powercfg(&["/delete", &temp_id]);
        return false;
    }

    let restored = powercfg(&["/import", &path_str, id]).is_some();
    if restored {
        if was_active {
            unsafe {
                let _ = PowerSetActiveScheme(None, Some(&target_guid));
            }
        }
        let _ = powercfg(&["/delete", &temp_id]);
    }
    restored
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_wide_retry_grows_on_error_more_data_and_caps_oversize() {
        let long_text: String = "A".repeat(400);
        let wide: Vec<u16> = long_text.encode_utf16().chain(std::iter::once(0)).collect();
        let needed_bytes = (wide.len() * 2) as u32;
        let mut calls = 0u32;

        let got = read_wide_retry(64, |ptr, size| {
            calls += 1;
            if *size < needed_bytes {
                *size = needed_bytes;
                return ERROR_MORE_DATA;
            }
            unsafe {
                std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, ptr, needed_bytes as usize);
            }
            *size = needed_bytes;
            ERROR_SUCCESS
        });
        assert_eq!(calls, 2);
        assert_eq!(got.as_deref(), Some(long_text.as_str()));

        // Tamanho acima do teto seguro (8192 bytes) é descartado sem realocar descontroladamente.
        let mut cap_calls = 0u32;
        let capped = read_wide_retry(64, |_ptr, size| {
            cap_calls += 1;
            *size = MAX_STR_BYTES + 2;
            ERROR_MORE_DATA
        });
        assert_eq!(cap_calls, 1);
        assert_eq!(capped, None);

        // Erro diferente de ERROR_MORE_DATA encerra na primeira chamada.
        let err = read_wide_retry(64, |_ptr, _size| ERROR_NO_MORE_ITEMS);
        assert_eq!(err, None);
    }

    #[test]
    fn backup_path_appends_pow_extension() {
        let dir = std::path::Path::new(r"C:\Temp\planos");
        assert_eq!(
            backup_path(dir, "381b4222-f694-41f0-9685-ff5bb260df2e"),
            dir.join("381b4222-f694-41f0-9685-ff5bb260df2e.pow")
        );
    }
}

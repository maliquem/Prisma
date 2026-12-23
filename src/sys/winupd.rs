//! Windows Update pela API do próprio Windows (WUA): listar as pendentes roda como usuário comum;
//! esconder, mostrar, instalar e a política "avisar antes de baixar" rodam numa cópia de
//! administrador (`--wu=`), com o pedido do UAC a cada ação.

use super::reg::{delete, dword, write_dword, Hive};
use serde::{Deserialize, Serialize};
use windows::core::{Interface, BSTR};
use windows::Win32::Foundation::{DECIMAL, S_FALSE, S_OK, VARIANT_BOOL};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::System::UpdateAgent::*;

#[derive(Serialize, Deserialize, Clone, Default, Debug, PartialEq)]
pub struct WinUpd {
    pub id: String,
    pub title: String,
    pub kb: String,
    pub category: String,
    /// "Critical", "Important"... (vazio fora das de segurança).
    pub severity: String,
    pub hidden: bool,
    /// Definições do Defender: saem várias vezes por dia e não contam como novidade.
    pub definition: bool,
    #[serde(default)]
    pub max_bytes: u64,
    #[serde(default)]
    pub reboot_hint: bool,
    #[serde(default)]
    pub is_driver: bool,
    #[serde(default)]
    pub is_optional: bool,
}

const DEFINITIONS: &str = "e0789628-ce08-4437-be74-2495b842f43b";
const ALL: &str = "IsInstalled=0 and IsHidden=0 or IsInstalled=0 and IsHidden=1";

struct ComGuard(bool);

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

/// Devolve `(session, guard)` nesta ordem para que `IUpdateSession` seja liberada ANTES de `CoUninitialize`.
fn session() -> windows::core::Result<(IUpdateSession, ComGuard)> {
    unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        let guard = ComGuard(hr == S_OK || hr == S_FALSE);
        let s: IUpdateSession = CoCreateInstance(&UpdateSession, None, CLSCTX_INPROC_SERVER)?;
        let _ = s.SetClientApplicationID(&BSTR::from("Prisma"));
        Ok((s, guard))
    }
}

fn search_with(s: &IUpdateSession, online: bool) -> windows::core::Result<IUpdateCollection> {
    unsafe {
        let searcher = s.CreateUpdateSearcher()?;
        searcher.SetOnline(VARIANT_BOOL::from(online))?;
        searcher.Search(&BSTR::from(ALL))?.Updates()
    }
}

fn decimal_bytes(d: DECIMAL) -> u64 {
    unsafe {
        if (d.Anonymous1.Anonymous.sign & 0x80) != 0 {
            return 0;
        }
        let mut val = ((d.Hi32 as u128) << 64) | (d.Anonymous2.Lo64 as u128);
        let scale = d.Anonymous1.Anonymous.scale;
        if scale > 0 {
            let Some(div) = 10u128.checked_pow(scale as u32) else {
                return 0;
            };
            val /= div;
        }
        val.min(u64::MAX as u128) as u64
    }
}

fn info(u: &IUpdate) -> windows::core::Result<WinUpd> {
    unsafe {
        let kbs = u.KBArticleIDs()?;
        let kb = if kbs.Count()? > 0 { format!("KB{}", kbs.get_Item(0)?) } else { String::new() };
        let cats = u.Categories()?;
        let (mut category, mut definition) = (String::new(), false);
        for i in 0..cats.Count()? {
            let c = cats.get_Item(i)?;
            if category.is_empty() {
                category = c.Name()?.to_string();
            }
            definition |= c.CategoryID()?.to_string().eq_ignore_ascii_case(DEFINITIONS);
        }
        let mut max_bytes = u.MaxDownloadSize().map(decimal_bytes).unwrap_or(0);
        if max_bytes == 0 {
            max_bytes = u.MinDownloadSize().map(decimal_bytes).unwrap_or(0);
        }
        let reboot_hint = u
            .InstallationBehavior()
            .ok()
            .and_then(|b| b.RebootBehavior().ok())
            .is_some_and(|rb| rb == irbAlwaysRequiresReboot || rb == irbCanRequestReboot);
        let is_driver = u.Type().ok().is_some_and(|t| t == utDriver);
        let browse_only = u.cast::<IUpdate3>().ok().and_then(|u3| u3.BrowseOnly().ok()).is_some_and(|b| b.as_bool());
        let mandatory = u.IsMandatory().ok().is_some_and(|b| b.as_bool());
        let auto_select = u.AutoSelectOnWebSites().ok().is_some_and(|b| b.as_bool());
        let is_optional = !definition && (browse_only || (!mandatory && !auto_select));
        Ok(WinUpd {
            id: u.Identity()?.UpdateID()?.to_string(),
            title: u.Title()?.to_string(),
            kb,
            category,
            severity: u.MsrcSeverity().map(|s| s.to_string()).unwrap_or_default(),
            hidden: u.IsHidden()?.as_bool(),
            definition,
            max_bytes,
            reboot_hint,
            is_driver,
            is_optional,
        })
    }
}

/// As atualizações que faltam instalar, as escondidas também. Demora (o Windows consulta o servidor).
pub fn pending() -> Result<Vec<WinUpd>, String> {
    let list = (|| -> windows::core::Result<Vec<WinUpd>> {
        let (s, _com) = session()?;
        let all = search_with(&s, true)?;
        let mut out = Vec::new();
        for i in 0..unsafe { all.Count()? } {
            out.push(info(&unsafe { all.get_Item(i)? })?);
        }
        Ok(out)
    })();
    list.map_err(|e| format!("{:#010x}", e.code().0))
}

fn collect_matches(all: &IUpdateCollection, ids: &[&str]) -> windows::core::Result<Vec<(IUpdate, String)>> {
    let mut out = Vec::new();
    for i in 0..unsafe { all.Count()? } {
        let u = unsafe { all.get_Item(i)? };
        let id = unsafe { u.Identity()?.UpdateID()? }.to_string();
        if ids.iter().any(|x| x.eq_ignore_ascii_case(&id)) {
            out.push((u, id));
        }
    }
    Ok(out)
}

/// As atualizações de `ids`: consulta primeiro o cache offline da WUA (< 200 ms) e só cai na
/// busca online quando algum UpdateID pedido falta no cache local.
fn pick(s: &IUpdateSession, ids: &[&str]) -> windows::core::Result<Vec<IUpdate>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    if let Ok(all) = search_with(s, false) {
        if let Ok(found) = collect_matches(&all, ids) {
            if ids.iter().all(|want| found.iter().any(|(_, id)| id.eq_ignore_ascii_case(want))) {
                return Ok(found.into_iter().map(|(u, _)| u).collect());
            }
        }
    }
    let all = search_with(s, true)?;
    Ok(collect_matches(&all, ids)?.into_iter().map(|(u, _)| u).collect())
}

fn set_hidden(ids: &[&str], hide: bool) -> windows::core::Result<u32> {
    let (s, _com) = session()?;
    for u in pick(&s, ids)? {
        unsafe { u.SetIsHidden(VARIANT_BOOL::from(hide))? };
    }
    Ok(0)
}

/// Baixa e instala. 0 instalou, 2 instalou e pede reiniciar, 3 falhou.
fn install(ids: &[&str]) -> windows::core::Result<u32> {
    let (s, _com) = session()?;
    let ups = pick(&s, ids)?;
    if ups.is_empty() {
        return Ok(3);
    }
    unsafe {
        let col: IUpdateCollection = CoCreateInstance(&UpdateCollection, None, CLSCTX_INPROC_SERVER)?;
        for u in &ups {
            if !u.EulaAccepted()?.as_bool() {
                u.AcceptEula()?;
            }
            col.Add(u)?;
        }
        let d = s.CreateUpdateDownloader()?;
        d.SetUpdates(&col)?;
        d.Download()?;
        let inst = s.CreateUpdateInstaller()?;
        inst.SetUpdates(&col)?;
        let r = inst.Install()?;
        let ok = matches!(r.ResultCode()?, x if x == orcSucceeded || x == orcSucceededWithErrors);
        Ok(match (ok, r.RebootRequired()?.as_bool()) {
            (false, _) => 3,
            (true, true) => 2,
            (true, false) => 0,
        })
    }
}

const WU: &str = r"SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate";
const AU: &str = r"SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate\AU";

/// "Avisar antes de baixar" ligado, com os drivers fora das atualizações de qualidade.
pub fn policy_on() -> bool {
    dword(Hive::Machine, AU, "AUOptions") == Some(2) && dword(Hive::Machine, WU, "ExcludeWUDriversInQualityUpdate") == Some(1)
}

/// Nunca mexe no serviço `wuauserv`: o Windows o religa e os Ajustes acusam como problema.
fn set_policy(on: bool) -> bool {
    if on {
        write_dword(Hive::Machine, AU, "NoAutoUpdate", 0) && write_dword(Hive::Machine, AU, "AUOptions", 2) && write_dword(Hive::Machine, WU, "ExcludeWUDriversInQualityUpdate", 1)
    } else {
        // delete devolve false quando o valor já não existe: o que importa é ele não estar lá.
        for (k, n) in [(AU, "NoAutoUpdate"), (AU, "AUOptions"), (WU, "ExcludeWUDriversInQualityUpdate")] {
            delete(Hive::Machine, k, n);
        }
        !policy_on()
    }
}

/// Abre a cópia de administrador e espera. `op`: `hide:<ids>`, `show:<ids>`, `install:<ids>` ou `policy:1|0`.
/// None quando o pedido do UAC foi recusado; 259 quando passou de 10 minutos.
pub fn run_elevated(op: &str) -> Option<u32> {
    crate::startup::run_elevated_wait(&format!("--wu={op}"))
}

/// UpdateID da WUA: um GUID, "xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx".
fn is_guid(s: &str) -> bool {
    s.len() == 36 && s.bytes().enumerate().all(|(i, b)| if matches!(i, 8 | 13 | 18 | 23) { b == b'-' } else { b.is_ascii_hexdigit() })
}

/// O pedido da cópia de administrador, validado: só os comandos conhecidos, ids que são GUIDs e
/// `policy:0|1`. Qualquer outra coisa é recusada (roda como administrador).
fn parse(op: &str) -> Option<(&str, Vec<&str>)> {
    let (cmd, rest) = op.split_once(':')?;
    match cmd {
        "policy" => matches!(rest, "0" | "1").then(|| (cmd, vec![rest])),
        "hide" | "show" | "install" => {
            let ids: Vec<&str> = rest.split(',').collect();
            ids.iter().all(|i| is_guid(i)).then_some((cmd, ids))
        }
        _ => None,
    }
}

/// Cópia de administrador: lê `--wu=` e sai.
pub fn run_arg() -> Option<i32> {
    let op = std::env::args().find_map(|a| a.strip_prefix("--wu=").map(str::to_string))?;
    let Some((cmd, ids)) = parse(&op) else {
        crate::config::log("Windows Update: pedido inválido recusado");
        return Some(3);
    };
    let r = match cmd {
        "hide" => set_hidden(&ids, true),
        "show" => set_hidden(&ids, false),
        "install" => install(&ids),
        _ => Ok(if set_policy(ids[0] == "1") { 0 } else { 3 }),
    };
    let code = r.unwrap_or_else(|e| {
        crate::config::log(&format!("Windows Update ({cmd}): falhou {:#010x}", e.code().0));
        3
    });
    crate::config::log(&format!("Windows Update ({cmd}, {} itens): {code}", ids.len()));
    Some(code as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pedido_de_administrador_so_aceita_o_esperado() {
        let g = "3b4d2c1a-0f9e-4d8c-a7b6-112233445566";
        assert_eq!(parse(&format!("hide:{g}")), Some(("hide", vec![g])));
        assert_eq!(parse(&format!("install:{g},{g}")).map(|p| p.1.len()), Some(2));
        assert_eq!(parse("policy:1"), Some(("policy", vec!["1"])));
        for bad in ["policy:2", "policy:", "hide:", "hide:abc", "install:3b4d2c1a-0f9e-4d8c-a7b6-11223344556\"", "del:x", "hide", ""] {
            assert!(parse(bad).is_none(), "{bad}");
        }
        assert!(parse(&format!("show:{g},")).is_none());
        assert!(parse(&format!("show:{g} & calc")).is_none());
    }

    #[test]
    fn decimal_e_compatibilidade_winupd() {
        let mut d = DECIMAL::default();
        d.Anonymous2.Lo64 = 524_288_000;
        assert_eq!(decimal_bytes(d), 524_288_000);

        d.Anonymous1.Anonymous.scale = 2;
        d.Anonymous2.Lo64 = 123_450;
        assert_eq!(decimal_bytes(d), 1234);

        d.Anonymous1.Anonymous.sign = 0x80;
        assert_eq!(decimal_bytes(d), 0);

        let old_json = r#"{"id":"g1","title":"KB500","kb":"KB500","category":"Security","severity":"Important","hidden":false,"definition":false}"#;
        let u: WinUpd = serde_json::from_str(old_json).unwrap();
        assert_eq!((u.max_bytes, u.reboot_hint, u.is_driver, u.is_optional), (0, false, false, false));
    }
}

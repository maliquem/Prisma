//! Perfil de equalizador por jogo. Os perfis de cada aparelho ficam em
//! `C:\ProgramData\Prisma\eq\perfis\<guid>\<nome>.txt`. Com o jogo aberto, o Prisma copia o perfil
//! escolhido para `jogo-<guid>.txt`, que o APO prefere ao `perfil-<guid>.txt` (troca ao vivo, com
//! mistura); o jogo fechou, o arquivo sai e o aparelho volta ao perfil dele.
// shortcut: o perfil vale para o aparelho inteiro enquanto o jogo está aberto (não só para o jogo);
// trocar quando o APO souber de qual programa vem cada fluxo.

use std::path::{Path, PathBuf};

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

/// Deixa no lugar só o perfil de jogo pedido (`Some((guid, nome))`) ou nenhum. Devolve o erro para o log.
pub fn apply_in(base: &Path, want: Option<(&str, &str)>) -> Result<(), String> {
    let keep = want.map(|(g, _)| format!("jogo-{g}.txt"));
    if let Ok(rd) = std::fs::read_dir(base) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with("jogo-") && name.ends_with(".txt") && Some(&name) != keep.as_ref() {
                std::fs::remove_file(e.path()).map_err(|err| format!("não apaguei {name}: {err}"))?;
            }
        }
    }
    let (Some((guid, profile)), Some(keep)) = (want, keep) else { return Ok(()) };
    let text = std::fs::read(base.join("perfis").join(guid).join(format!("{profile}.txt"))).map_err(|e| format!("não li o perfil {profile}: {e}"))?;
    let dest = base.join(keep);
    // Só grava se mudou: o APO troca o som a cada gravação.
    if std::fs::read(&dest).ok().as_deref() != Some(&text[..]) {
        write_whole(&dest, &text).map_err(|e| format!("não gravei {}: {e}", dest.display()))?;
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

/// O que o aparelho toca fora dos jogos: `perfil-<guid>.txt`. `None` é o plano (arquivo vazio, para
/// não cair no `perfil.txt` geral).
pub fn set_device_in(base: &Path, guid: &str, p: Option<&prisma_eq::Profile>) -> Result<(), String> {
    std::fs::create_dir_all(base).map_err(|e| format!("pasta {}: {e}", base.display()))?;
    write_if_changed(&base.join(format!("perfil-{guid}.txt")), &p.map(|p| p.to_text()).unwrap_or_default())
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
        let p = prisma_eq::Profile::parse("preamp=-3
Filter 1: ON PK Fc 100 Hz Gain 2 dB Q 1").unwrap();
        save_in(&base, "g", "Fone", &p).unwrap();
        assert_eq!(load_in(&base, "g", "Fone"), Some(p.clone()));
        rename_in(&base, "g", "Fone", "Fone 2").unwrap();
        assert_eq!(profiles_in(&base, "g"), ["Fone 2"]);
        set_device_in(&base, "g", Some(&p)).unwrap();
        assert_eq!(std::fs::read_to_string(base.join("perfil-g.txt")).unwrap(), p.to_text());
        set_device_in(&base, "g", None).unwrap();
        assert_eq!(std::fs::read_to_string(base.join("perfil-g.txt")).unwrap(), "");
        remove_in(&base, "g", "Fone 2").unwrap();
        assert!(profiles_in(&base, "g").is_empty());
        let _ = std::fs::remove_dir_all(&base);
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

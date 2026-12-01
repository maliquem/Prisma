//! Menu do botão direito do Explorer (o clássico, em "Mostrar mais opções" no Windows 11):
//! "Pesquisar aqui" e "Espaço em disco" numa pasta, no fundo de uma pasta e numa unidade.
//! Só chaves em HKCU\Software\Classes, sem administrador; desligar apaga as chaves.

use windows::core::*;
use windows::Win32::System::Registry::*;

const BASES: [&str; 3] = ["Directory", "Directory\\Background", "Drive"];
/// Verbo, flag da linha de comando e texto do menu.
const VERBS: [(&str, &str, &str); 2] = [
    ("PrismaSearch", "--search=", "Pesquisar aqui com o Prisma"),
    ("PrismaSpace", "--space=", "Ver o espaço em disco com o Prisma"),
];
const SHARE_BASES: [&str; 2] = ["*", "Directory"];
const SHARE_VERB: (&str, &str, &str) = ("PrismaShareFile", "--share-file=", "Compartilhar no Prisma");

/// O que o menu pede: abrir Pesquisar, Espaço em disco ou Compartilhar arquivos neste caminho.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Open {
    Search = 1,
    Space = 2,
    ShareFile = 3,
}

impl Open {
    pub fn flag(self) -> &'static str {
        match self {
            Open::Search => VERBS[0].1,
            Open::Space => VERBS[1].1,
            Open::ShareFile => SHARE_VERB.1,
        }
    }
    pub fn from(n: usize) -> Option<Open> {
        match n {
            1 => Some(Open::Search),
            2 => Some(Open::Space),
            3 => Some(Open::ShareFile),
            _ => None,
        }
    }
}

/// Chave (sob HKCU), nome do valor ("" é o padrão) e texto de cada valor gravado.
fn entries(exe: &str, label: impl Fn(&str) -> String) -> Vec<(String, &'static str, String)> {
    let mut out = Vec::new();
    for base in BASES {
        for (verb, flag, text) in VERBS {
            let key = format!("Software\\Classes\\{base}\\shell\\{verb}");
            out.push((key.clone(), "", label(text)));
            out.push((key.clone(), "Icon", format!("\"{exe}\",0")));
            out.push((format!("{key}\\command"), "", format!("\"{exe}\" {flag}\"%V\"")));
        }
    }
    if cfg!(feature = "stream") {
        let (verb, flag, text) = SHARE_VERB;
        for base in SHARE_BASES {
            let key = format!("Software\\Classes\\{base}\\shell\\{verb}");
            out.push((key.clone(), "", label(text)));
            out.push((key.clone(), "Icon", format!("\"{exe}\",0")));
            out.push((format!("{key}\\command"), "", format!("\"{exe}\" {flag}\"%1\"")));
        }
    }
    out
}

fn verb_keys() -> impl Iterator<Item = String> {
    let base = BASES.into_iter().flat_map(|b| VERBS.into_iter().map(move |(v, _, _)| format!("Software\\Classes\\{b}\\shell\\{v}")));
    let share = SHARE_BASES.into_iter().map(|b| format!("Software\\Classes\\{b}\\shell\\{}", SHARE_VERB.0));
    base.chain(share)
}

/// Grava (no idioma atual e com o caminho deste .exe) ou apaga as entradas.
pub fn set(on: bool) -> bool {
    for k in verb_keys() {
        let w = HSTRING::from(k);
        unsafe {
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &w);
        }
    }
    if !on {
        return true;
    }
    let Ok(exe) = std::env::current_exe() else { return false };
    let label = |t: &str| crate::i18n::tr(t).into_owned();
    entries(&exe.display().to_string(), label).iter().all(|(k, n, v)| {
        let data: Vec<u8> = v.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
        super::reg::write(super::reg::Hive::User, k, n, REG_SZ.0, &data)
    })
}

/// A pasta ou item pedido pelo menu, se a linha de comando trouxe uma.
pub fn from_args(args: &[String]) -> Option<(Open, String)> {
    args.iter().find_map(|a| {
        if let Some(rest) = a.strip_prefix("--share-file=") {
            if rest.chars().any(|c| c.is_control()) {
                return None;
            }
            let clean = rest.trim().trim_matches('"').trim_end_matches(['\\', '/']);
            if clean.is_empty() || clean.contains('"') || clean.chars().any(|c| c.is_control()) {
                return None;
            }
            let b = clean.as_bytes();
            let drive_root = b.len() == 2 && b[0].is_ascii_alphabetic() && b[1] == b':';
            if drive_root {
                return None;
            }
            let drive_item = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/');
            let unc_item = clean.starts_with("\\\\") && clean[2..].split('\\').filter(|s| !s.is_empty()).count() >= 3;
            if (!drive_item && !unc_item) || !std::path::Path::new(clean).exists() {
                return None;
            }
            return Some((Open::ShareFile, clean.to_string()));
        }
        let (kind, rest) = if let Some(r) = a.strip_prefix("--search=") {
            (Open::Search, r)
        } else {
            (Open::Space, a.strip_prefix("--space=")?)
        };
        // `"C:\"` chega como `C:"`: a barra antes da aspa vira aspa na linha de comando.
        let mut dir = rest.trim().trim_matches('"').trim_end_matches('\\').to_string();
        let b = dir.as_bytes();
        let ok = (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':') || dir.starts_with("\\\\");
        if !ok || dir.contains(['"', '\n', '\r']) {
            return None;
        }
        dir.push('\\');
        Some((kind, dir))
    })
}

/// O texto da pesquisa que limita à pasta: o caminho com a barra no fim, entre aspas.
pub fn search_query(dir: &str) -> String {
    format!("\"{dir}\" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(a: &str) -> Vec<String> {
        vec!["prisma.exe".into(), a.into()]
    }

    #[test]
    fn reads_the_folder() {
        assert_eq!(from_args(&args(r"--search=C:\Users\Ana\Meus docs")), Some((Open::Search, r"C:\Users\Ana\Meus docs\".into())));
        assert_eq!(from_args(&args("--space=D:\"")), Some((Open::Space, r"D:\".into())));
        assert_eq!(from_args(&args(r"--space=\\nas\fotos\")), Some((Open::Space, r"\\nas\fotos\".into())));
        assert_eq!(from_args(&args("--search=relativo")), None);
        assert_eq!(from_args(&args("--background")), None);
        assert_eq!(search_query(r"C:\a b\"), "\"C:\\a b\\\" ");
    }

    #[test]
    fn builds_the_keys() {
        let e = entries(r"C:\Program Files\Prisma\prisma.exe", |t| t.to_string());
        let expected_len = if cfg!(feature = "stream") { 24 } else { 18 };
        assert_eq!(e.len(), expected_len);
        assert!(e.iter().any(|(k, n, v)| k == r"Software\Classes\Drive\shell\PrismaSpace\command"
            && n.is_empty()
            && v == r#""C:\Program Files\Prisma\prisma.exe" --space="%V""#));
        assert!(e.iter().any(|(k, n, v)| k == r"Software\Classes\Directory\Background\shell\PrismaSearch" && n.is_empty() && v == "Pesquisar aqui com o Prisma"));
        if cfg!(feature = "stream") {
            assert!(e.iter().any(|(k, n, v)| k == r"Software\Classes\*\shell\PrismaShareFile\command"
                && n.is_empty()
                && v == r#""C:\Program Files\Prisma\prisma.exe" --share-file="%1""#));
            assert!(e.iter().any(|(k, n, v)| k == r"Software\Classes\Directory\shell\PrismaShareFile" && n.is_empty() && v == "Compartilhar no Prisma"));
            assert!(!e.iter().any(|(k, _, _)| k.contains("Drive\\shell\\PrismaShareFile") || k.contains("Background\\shell\\PrismaShareFile")));
        }
        assert_eq!(verb_keys().count(), 8);
    }

    #[test]
    fn reads_share_file() {
        let dir = std::env::temp_dir().join(format!("prisma-shellmenu-{}", std::process::id()));
        let sub = dir.join("pasta");
        let file = dir.join("foto.png");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(&file, b"ok").unwrap();

        assert_eq!(from_args(&args(&format!("--share-file={}", file.display()))), Some((Open::ShareFile, file.display().to_string())));
        assert_eq!(from_args(&args(&format!("--share-file={}\\", sub.display()))), Some((Open::ShareFile, sub.display().to_string())));
        assert_eq!(from_args(&args("--share-file=")), None);
        assert_eq!(from_args(&args("--share-file=C:\\")), None);
        assert_eq!(from_args(&args("--share-file=D:\"")), None);
        assert_eq!(from_args(&args(&format!("--share-file={}\x07", file.display()))), None);
        assert_eq!(from_args(&args(&format!("--share-file={}", dir.join("nao_existe.bin").display()))), None);

        let _ = std::fs::remove_dir_all(&dir);
    }
}

//! Índice de uma pasta: o que o Prisma já enviou. Uma linha por item em `<dados>\backup\<id>.idx`:
//! `f<TAB>caminho<TAB>tamanho<TAB>data<TAB>sha256<TAB>id remoto` e `d<TAB>caminho<TAB>id remoto` (pastas;
//! caminho vazio = a raiz da pasta no Drive). Nome de arquivo no Windows não tem TAB nem quebra de linha.

use std::collections::BTreeMap;
use std::path::Path;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entry {
    pub size: u64,
    /// FILETIME da última escrita quando foi enviado. 0 = conferir pelo hash na próxima rodada.
    pub mtime: u64,
    pub sha: String,
    pub id: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Index {
    /// Caminho relativo (com `\`) → arquivo no Drive.
    pub files: BTreeMap<String, Entry>,
    /// Caminho relativo da pasta → id dela no Drive.
    pub dirs: BTreeMap<String, String>,
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

impl Index {
    pub fn parse(text: &str) -> Index {
        let mut ix = Index::default();
        for line in text.lines() {
            let f: Vec<&str> = line.split('\t').collect();
            match f.as_slice() {
                ["f", rel, size, mtime, sha, id] => {
                    ix.files.insert(rel.to_string(), Entry { size: size.parse().unwrap_or(0), mtime: mtime.parse().unwrap_or(0), sha: sha.to_string(), id: id.to_string() });
                }
                ["d", rel, id] => {
                    ix.dirs.insert(rel.to_string(), id.to_string());
                }
                _ => {}
            }
        }
        ix
    }

    pub fn load(path: &Path) -> Index {
        std::fs::read_to_string(path).map(|t| Index::parse(&t)).unwrap_or_default()
    }

    pub fn text(&self) -> String {
        let mut out = String::new();
        for (rel, id) in &self.dirs {
            out += &format!("d\t{rel}\t{id}\n");
        }
        for (rel, e) in &self.files {
            out += &format!("f\t{rel}\t{}\t{}\t{}\t{}\n", e.size, e.mtime, e.sha, e.id);
        }
        out
    }

    /// Grava num arquivo ao lado e troca: uma queda no meio não deixa o índice pela metade.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let tmp = path.with_extension("idx.new");
        std::fs::write(&tmp, self.text())?;
        std::fs::rename(&tmp, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grava_e_le_igual() {
        let mut ix = Index::default();
        ix.dirs.insert(String::new(), "raiz".into());
        ix.dirs.insert("Fotos 2024".into(), "d1".into());
        ix.files.insert("Fotos 2024\\a b.jpg".into(), Entry { size: 12, mtime: 133_000_000_000_000_000, sha: "ab".repeat(32), id: "x1".into() });
        ix.files.insert("ç.txt".into(), Entry { size: 0, mtime: 0, sha: String::new(), id: "x2".into() });
        assert_eq!(Index::parse(&ix.text()), ix);
        let p = std::env::temp_dir().join(format!("prisma-backup-ix-{}.idx", std::process::id()));
        ix.save(&p).unwrap();
        assert_eq!(Index::load(&p), ix);
        let _ = std::fs::remove_file(&p);
        assert_eq!(hex(&[0, 255, 16]), "00ff10");
    }
}

//! Índice de uma pasta: o que o Prisma já enviou. Uma linha por item em `<dados>\backup\<id>.idx`:
//! `f<TAB>caminho<TAB>tamanho<TAB>data<TAB>sha256<TAB>id remoto<TAB>no Drive` e `d<TAB>caminho<TAB>id remoto`
//! (pastas; caminho vazio = a raiz da pasta no Drive). "No Drive" (fase 2): vazio = igual ao enviado, `-` = foi
//! para a lixeira ou sumiu de lá, `<sha256>/<tamanho>` = mudou lá. Índice da fase 1 (6 colunas) lê igual.
//! Nome de arquivo no Windows não tem TAB nem quebra de linha. O caminho é o do PC: nome do Drive inválido no
//! Windows entra trocado (`plan::fix_name`) e o id liga os dois.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use super::plan;
use super::provider::Change;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entry {
    pub size: u64,
    /// FILETIME da última escrita quando foi enviado. 0 = conferir pelo hash na próxima rodada.
    pub mtime: u64,
    pub sha: String,
    pub id: String,
    /// Foi para a lixeira do Drive ou sumiu de lá (fase 2).
    pub gone: bool,
    /// Mudou no Drive desde o envio: o SHA-256 e o tamanho novos de lá (vazio = não mudou).
    pub rsha: String,
    pub rsize: u64,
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
                ["f", rel, size, mtime, sha, id, rest @ ..] => {
                    let st = rest.first().copied().unwrap_or_default();
                    let (rsha, rsize) = st.split_once('/').map_or(("", 0), |(s, n)| (s, n.parse().unwrap_or(0)));
                    let e = Entry { size: size.parse().unwrap_or(0), mtime: mtime.parse().unwrap_or(0), sha: sha.to_string(), id: id.to_string(), gone: st == "-", rsha: rsha.into(), rsize };
                    ix.files.insert(rel.to_string(), e);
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

    /// Id remoto → caminho, dos arquivos.
    pub fn by_id(&self) -> HashMap<String, String> {
        self.files.iter().filter(|(_, e)| !e.id.is_empty()).map(|(r, e)| (e.id.clone(), r.clone())).collect()
    }

    /// Aplica mudanças do Drive (`Provider::changes`). Só conta o que o índice conhece: arquivo dele que foi
    /// para a lixeira ou mudou de conteúdo, pasta dele que foi para a lixeira (tudo abaixo também), e item novo
    /// numa pasta dele (entra com data 0, nome via `plan::fix_name`). Nome ou pasta trocados lá não contam: vale
    /// o caminho do PC e o id segue o mesmo. Devolve se mudou algo.
    pub fn apply(&mut self, ch: &[Change]) -> bool {
        self.apply_for(ch, None)
    }

    /// Como [`Index::apply`], mas quando `only_file` é `Some(nome)` (item único), ignora criação de
    /// subpastas e de outros arquivos fora de `nome` na raiz da pasta `<PC>`.
    pub fn apply_for(&mut self, ch: &[Change], only_file: Option<&str>) -> bool {
        let by_id = self.by_id();
        let mut dir_of: HashMap<String, String> = self.dirs.iter().map(|(r, id)| (id.clone(), r.clone())).collect();
        let mut hit = false;
        // Pastas antes dos arquivos, e de novo até parar: a filha pode vir antes da mãe na lista.
        loop {
            let mut more = false;
            for c in ch {
                if !c.item.dir && !dir_of.contains_key(&c.id) {
                    continue;
                }
                match dir_of.get(&c.id).cloned() {
                    Some(rel) if c.gone => {
                        let under = |r: &str| rel.is_empty() || plan::inside(r, &rel);
                        self.files.iter_mut().filter(|(r, _)| under(r)).for_each(|(_, e)| e.gone = true);
                        self.dirs.retain(|r, _| !under(r));
                        dir_of.retain(|_, r| !under(r));
                        more = true;
                    }
                    Some(_) => {}
                    None if c.gone || only_file.is_some() => {}
                    None => {
                        if let Some(p) = c.parents.iter().find_map(|p| dir_of.get(p)).cloned() {
                            let rel = plan::join(&p, &plan::fix_name(&c.item.name));
                            if !self.dirs.contains_key(&rel) {
                                self.dirs.insert(rel.clone(), c.id.clone());
                                dir_of.insert(c.id.clone(), rel);
                                more = true;
                            }
                        }
                    }
                }
            }
            hit |= more;
            if !more {
                break;
            }
        }
        // Arquivos do índice que outro PC tirou do lugar (o conflito renomeia o do Drive): o novo no mesmo caminho
        // é o daquele PC.
        let away: HashMap<&str, &Change> = ch
            .iter()
            .filter(|c| !c.gone && !c.item.dir)
            .filter(|c| by_id.get(&c.id).is_some_and(|r| c.parents.iter().find_map(|p| dir_of.get(p)).is_some_and(|p| plan::join(p, &plan::fix_name(&c.item.name)) != *r)))
            .map(|c| (c.id.as_str(), c))
            .collect();
        for c in ch.iter().filter(|c| !c.item.dir && !dir_of.contains_key(&c.id)) {
            if let Some(e) = by_id.get(&c.id).and_then(|r| self.files.get_mut(r)).filter(|e| e.id == c.id) {
                if c.gone {
                    hit |= !e.gone;
                    e.gone = true;
                } else if !c.item.sha256.is_empty() && !e.sha.is_empty() {
                    let (rsha, rsize) = if c.item.sha256 == e.sha { (String::new(), 0) } else { (c.item.sha256.clone(), c.item.size) };
                    if e.gone || e.rsha != rsha {
                        (e.gone, e.rsha, e.rsize) = (false, rsha, rsize);
                        hit = true;
                    }
                }
            } else if !c.gone && !by_id.contains_key(&c.id) {
                if let Some(p) = c.parents.iter().find_map(|p| dir_of.get(p)) {
                    let fixed = plan::fix_name(&c.item.name);
                    let rel = if let Some(name) = only_file {
                        if !p.is_empty() || !fixed.eq_ignore_ascii_case(name) {
                            continue;
                        }
                        name.to_string()
                    } else {
                        plan::join(p, &fixed)
                    };
                    match self.files.get(&rel) {
                        None => {}
                        Some(e) if e.gone => {}
                        // Conflito feito por outro PC: o daqui foi renomeado lá e este é o daquele PC. O renomeado entra
                        // com o novo nome (data 0: baixa) e este fica no caminho como "mudou no Drive" (baixa por cima
                        // se o do PC não mudou; se mudou, novo conflito).
                        Some(e) if !c.item.sha256.is_empty() && away.contains_key(e.id.as_str()) => {
                            let x = away[e.id.as_str()];
                            let xrel = x.parents.iter().find_map(|p| dir_of.get(p)).map(|p| plan::join(p, &plan::fix_name(&x.item.name))).unwrap_or_default();
                            if xrel.is_empty() || self.files.get(&xrel).is_some_and(|e| !e.gone) {
                                continue;
                            }
                            let sha = if x.item.sha256.is_empty() { e.sha.clone() } else { x.item.sha256.clone() };
                            let copy = Entry { size: x.item.size, sha, id: e.id.clone(), ..Default::default() };
                            self.files.insert(xrel, copy);
                            let e = self.files.get_mut(&rel).unwrap();
                            (e.id, e.gone, e.rsha, e.rsize) = (c.id.clone(), false, c.item.sha256.clone(), c.item.size);
                            hit = true;
                            continue;
                        }
                        Some(_) => continue,
                    }
                    self.files.insert(rel, Entry { size: c.item.size, sha: c.item.sha256.clone(), id: c.id.clone(), ..Default::default() });
                    hit = true;
                }
            }
        }
        hit
    }

    pub fn text(&self) -> String {
        let mut out = String::new();
        for (rel, id) in &self.dirs {
            out += &format!("d\t{rel}\t{id}\n");
        }
        for (rel, e) in &self.files {
            // Sem estado do Drive, 6 colunas: a build da fase 1 lê igual.
            let st = if e.gone { "\t-".into() } else if e.rsha.is_empty() { String::new() } else { format!("\t{}/{}", e.rsha, e.rsize) };
            out += &format!("f\t{rel}\t{}\t{}\t{}\t{}{st}\n", e.size, e.mtime, e.sha, e.id);
        }
        out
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
        ix.files.insert("Fotos 2024\\a b.jpg".into(), Entry { size: 12, mtime: 133_000_000_000_000_000, sha: "ab".repeat(32), id: "x1".into(), ..Default::default() });
        ix.files.insert("ç.txt".into(), Entry { size: 0, mtime: 0, sha: String::new(), id: "x2".into(), gone: true, ..Default::default() });
        ix.files.insert("mudou.txt".into(), Entry { size: 3, mtime: 9, sha: "aa".into(), id: "x3".into(), rsha: "bb".into(), rsize: 7, ..Default::default() });
        assert_eq!(Index::parse(&ix.text()), ix);
        // Índice da fase 1, sem a coluna do Drive.
        assert_eq!(Index::parse("f\ta.txt\t1\t2\tcc\tx9\n").files["a.txt"], Entry { size: 1, mtime: 2, sha: "cc".into(), id: "x9".into(), ..Default::default() });
        assert_eq!(Index::load(Path::new("nao existe.idx")), Index::default());
        assert_eq!(hex(&[0, 255, 16]), "00ff10");
    }

    #[test]
    fn aplica_mudancas() {
        use super::super::provider::Remote;
        let file = |id: &str, parent: &str, name: &str, sha: &str, gone| Change { id: id.into(), gone, parents: vec![parent.into()], item: Remote { id: id.into(), name: name.into(), size: sha.len() as u64, sha256: sha.into(), ..Default::default() } };
        let mut base = Index::default();
        base.dirs.insert(String::new(), "r".into());
        base.dirs.insert("sub".into(), "s".into());
        base.files.insert("e.txt".into(), Entry { size: 2, mtime: 5, sha: "aa".into(), id: "X".into(), ..Default::default() });
        base.files.insert("sub\\f.txt".into(), Entry { size: 2, mtime: 5, sha: "ff".into(), id: "F".into(), ..Default::default() });
        // Mudou lá, foi para a lixeira, apareceu outro numa pasta conhecida, e a pasta inteira sumiu.
        let mut ix = base.clone();
        assert!(ix.apply(&[file("X", "r", "e.txt", "bbb", false), file("N", "r", "novo:.txt", "cc", false)]));
        assert_eq!((ix.files["e.txt"].rsha.as_str(), ix.files["e.txt"].rsize), ("bbb", 3));
        assert_eq!(ix.files["novo_.txt"], Entry { size: 2, sha: "cc".into(), id: "N".into(), ..Default::default() });
        assert!(!ix.apply(&[file("X", "r", "e.txt", "bbb", false)]), "a mesma mudança de novo não muda nada");
        assert!(ix.apply(&[Change { id: "s".into(), gone: true, ..Default::default() }]));
        assert!(ix.files["sub\\f.txt"].gone && !ix.dirs.contains_key("sub"));
        // Conflito feito por outro PC, nas duas ordens: o daqui vira a cópia (baixa) e o de lá fica no caminho.
        let away = file("X", "r", "e (conflito 2026-11-29).txt", "aa", false);
        let theirs = file("Y", "r", "e.txt", "yyy", false);
        for ch in [[away.clone(), theirs.clone()], [theirs, away]] {
            let mut ix = base.clone();
            assert!(ix.apply(&ch));
            assert_eq!(ix.files["e.txt"], Entry { size: 2, mtime: 5, sha: "aa".into(), id: "Y".into(), rsha: "yyy".into(), rsize: 3, ..Default::default() });
            assert_eq!(ix.files["e (conflito 2026-11-29).txt"], Entry { size: 2, sha: "aa".into(), id: "X".into(), ..Default::default() });
        }
        // Dois PCs com o mesmo nome novo, sem renomear o daqui: o de lá não toma o lugar.
        let mut ix = base.clone();
        assert!(!ix.apply(&[file("Z", "r", "e.txt", "zz", false)]));
        assert_eq!(ix.files["e.txt"].id, "X");
    }

    #[test]
    fn aplica_mudancas_só_do_arquivo_único() {
        use super::super::provider::Remote;
        let dir = |id: &str, parent: &str, name: &str| Change { id: id.into(), gone: false, parents: vec![parent.into()], item: Remote { id: id.into(), name: name.into(), dir: true, ..Default::default() } };
        let file = |id: &str, parent: &str, name: &str, sha: &str| Change { id: id.into(), gone: false, parents: vec![parent.into()], item: Remote { id: id.into(), name: name.into(), size: sha.len() as u64, sha256: sha.into(), ..Default::default() } };
        let mut ix = Index::default();
        ix.dirs.insert(String::new(), "pc".into());
        ix.files.insert("contrato.pdf".into(), Entry { size: 2, mtime: 5, sha: "aa".into(), id: "C1".into(), ..Default::default() });
        // Subpasta irmã e outro arquivo em <PC> não entram no índice; edição em contrato.pdf entra.
        assert!(ix.apply_for(&[dir("D9", "pc", "OutraPasta"), file("F9", "pc", "outro.txt", "zz"), file("C1", "pc", "contrato.pdf", "bbb")], Some("contrato.pdf")));
        assert!(!ix.dirs.contains_key("OutraPasta"));
        assert!(!ix.files.contains_key("outro.txt"));
        assert_eq!(ix.files["contrato.pdf"].rsha, "bbb");

        // Diferença de maiúsculas no Drive grava pela capitalização local (`name`) sem duplicar.
        let mut fresh = Index::default();
        fresh.dirs.insert(String::new(), "pc".into());
        assert!(fresh.apply_for(&[file("C2", "pc", "CONTRATO.PDF", "cc")], Some("contrato.pdf")));
        assert!(fresh.files.contains_key("contrato.pdf") && !fresh.files.contains_key("CONTRATO.PDF"));
    }
}

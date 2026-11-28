//! Diferença entre índice e disco → o que enviar e o estado de cada arquivo, filtrado pelas regras da pasta
//! e pelas proteções. Sem rede e sem disco: tudo testado aqui.

use std::collections::HashSet;

use super::index::Index;
use super::scan::Local;

/// Regras por pasta. Fase 1 só age com `new` e `changed`; as outras três ficam guardadas para a fase 2.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rules {
    /// Enviar o que é novo no PC.
    pub new: bool,
    /// Enviar o que mudou no PC.
    pub changed: bool,
    /// Apagou no PC → lixeira do Drive (fase 2).
    pub del_remote: bool,
    /// Apagou no Drive → Lixeira do Windows (fase 2).
    pub del_local: bool,
    /// Baixar o que só está no Drive (fase 2).
    pub download: bool,
}

impl Default for Rules {
    fn default() -> Rules {
        Rules { new: true, changed: true, del_remote: false, del_local: false, download: false }
    }
}

impl Rules {
    /// "11000": novo, mudou, apagou no PC, apagou no Drive, baixar.
    pub fn text(&self) -> String {
        [self.new, self.changed, self.del_remote, self.del_local, self.download].iter().map(|&b| if b { '1' } else { '0' }).collect()
    }

    pub fn parse(s: &str) -> Rules {
        let b: Vec<bool> = s.chars().map(|c| c == '1').chain(std::iter::repeat(false)).take(5).collect();
        Rules { new: b[0], changed: b[1], del_remote: b[2], del_local: b[3], download: b[4] }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// No PC e no Drive (um arquivo mudado com "enviar mudou" desligado também conta aqui).
    Both,
    /// Só no PC: novo e "enviar novo" desligado.
    LocalOnly,
    /// Só no Drive: enviado antes e não está mais no PC (ou a pasta está ausente).
    RemoteOnly,
    /// Vai ser enviado.
    Pending,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub rel: String,
    pub size: u64,
    pub status: Status,
}

/// Um envio. `id`: troca o conteúdo do arquivo que já está no Drive. `check`: mesmo tamanho e data diferente,
/// então confere o hash antes (pode nem ter mudado).
#[derive(Clone, Debug, PartialEq)]
pub struct Send {
    pub rel: String,
    pub size: u64,
    pub mtime: u64,
    pub id: Option<String>,
    pub check: bool,
}

#[derive(Debug, Default)]
pub struct Plan {
    /// Pasta ou disco ausente: nada acontece com ela.
    pub absent: bool,
    pub items: Vec<Item>,
    pub sends: Vec<Send>,
}

/// Exclusões padrão de uma pasta nova.
pub const DEFAULT_EXCL: [&str; 4] = ["Thumbs.db", "desktop.ini", "~$*", "*.tmp"];

/// Varredura com 0 arquivos onde o índice tinha pelo menos isto conta como pasta ausente (disco trocado,
/// pasta esvaziada por engano), nunca como "tudo apagado".
pub const MANY: usize = 10;

/// `*` e `?`, sem diferença de maiúsculas.
pub(super) fn glob(p: &str, s: &str) -> bool {
    let (p, s): (Vec<char>, Vec<char>) = (p.to_lowercase().chars().collect(), s.to_lowercase().chars().collect());
    let (mut i, mut j, mut star, mut mark) = (0, 0, None, 0);
    while j < s.len() {
        if i < p.len() && (p[i] == '?' || p[i] == s[j]) {
            i += 1;
            j += 1;
        } else if i < p.len() && p[i] == '*' {
            star = Some(i);
            mark = j;
            i += 1;
        } else if let Some(st) = star {
            i = st + 1;
            mark += 1;
            j = mark;
        } else {
            return false;
        }
    }
    p[i..].iter().all(|&c| c == '*')
}

/// Um padrão vale para o nome de qualquer parte do caminho: `node_modules` tira a pasta inteira.
pub fn excluded(rel: &str, excl: &[String]) -> bool {
    rel.split('\\').any(|part| excl.iter().any(|p| glob(p, part)))
}

pub fn plan(ix: &Index, disk: Option<&[Local]>, rules: Rules, excl: &[String]) -> Plan {
    let mut p = Plan::default();
    let known = ix.files.iter().filter(|(r, _)| !excluded(r, excl));
    let missing = disk.is_none();
    let disk: Vec<&Local> = disk.map(|d| d.iter().filter(|l| !excluded(&l.rel, excl)).collect()).unwrap_or_default();
    p.absent = missing || disk.is_empty() && known.clone().count() >= MANY;
    if p.absent {
        p.items = known.map(|(r, e)| Item { rel: r.clone(), size: e.size, status: Status::RemoteOnly }).collect();
        return p;
    }
    let here: HashSet<&str> = disk.iter().map(|l| l.rel.as_str()).collect();
    for l in &disk {
        let (status, send) = match ix.files.get(&l.rel) {
            None if rules.new => (Status::Pending, Some(None)),
            None => (Status::LocalOnly, None),
            Some(e) if e.size == l.size && e.mtime == l.mtime => (Status::Both, None),
            Some(e) if rules.changed => (Status::Pending, Some(Some(e))),
            Some(_) => (Status::Both, None),
        };
        if let Some(e) = send {
            p.sends.push(Send { rel: l.rel.clone(), size: l.size, mtime: l.mtime, id: e.map(|e| e.id.clone()), check: e.is_some_and(|e| e.size == l.size && !e.sha.is_empty()) });
        }
        p.items.push(Item { rel: l.rel.clone(), size: l.size, status });
    }
    for (r, e) in known.filter(|(r, _)| !here.contains(r.as_str())) {
        p.items.push(Item { rel: r.clone(), size: e.size, status: Status::RemoteOnly });
    }
    p
}

#[cfg(test)]
mod tests {
    use super::super::index::Entry;
    use super::*;

    fn local(rel: &str, size: u64, mtime: u64) -> Local {
        Local { rel: rel.into(), size, mtime }
    }

    fn sent(rel: &str, size: u64, mtime: u64) -> Entry {
        Entry { size, mtime, sha: format!("sha-{rel}"), id: format!("id-{rel}") }
    }

    fn ix(files: &[(&str, Entry)]) -> Index {
        Index { files: files.iter().map(|(r, e)| (r.to_string(), e.clone())).collect(), dirs: Default::default() }
    }

    fn excl() -> Vec<String> {
        DEFAULT_EXCL.iter().map(|s| s.to_string()).collect()
    }

    fn status(p: &Plan, rel: &str) -> Status {
        p.items.iter().find(|i| i.rel == rel).unwrap().status
    }

    const ALL: Rules = Rules { new: true, changed: true, del_remote: true, del_local: true, download: true };
    const NONE: Rules = Rules { new: false, changed: false, del_remote: false, del_local: false, download: false };

    #[test]
    fn novo_ligado_e_desligado() {
        let d = [local("a.txt", 3, 1)];
        let p = plan(&Index::default(), Some(&d), Rules::default(), &[]);
        assert_eq!(p.sends, [Send { rel: "a.txt".into(), size: 3, mtime: 1, id: None, check: false }]);
        assert_eq!(status(&p, "a.txt"), Status::Pending);
        let p = plan(&Index::default(), Some(&d), Rules { new: false, ..Rules::default() }, &[]);
        assert!(p.sends.is_empty());
        assert_eq!(status(&p, "a.txt"), Status::LocalOnly);
    }

    #[test]
    fn mudou_ligado_e_desligado() {
        let i = ix(&[("tam.txt", sent("tam.txt", 3, 1)), ("data.txt", sent("data.txt", 5, 1)), ("igual.txt", sent("igual.txt", 7, 1))]);
        let d = [local("tam.txt", 4, 2), local("data.txt", 5, 9), local("igual.txt", 7, 1)];
        let p = plan(&i, Some(&d), Rules::default(), &[]);
        // Tamanho diferente: envia sem conferir; só a data: confere o hash antes.
        assert_eq!(p.sends.len(), 2);
        assert_eq!(p.sends[0], Send { rel: "tam.txt".into(), size: 4, mtime: 2, id: Some("id-tam.txt".into()), check: false });
        assert_eq!(p.sends[1], Send { rel: "data.txt".into(), size: 5, mtime: 9, id: Some("id-data.txt".into()), check: true });
        assert_eq!(status(&p, "igual.txt"), Status::Both);
        assert_eq!(status(&p, "tam.txt"), Status::Pending);
        let p = plan(&i, Some(&d), Rules { changed: false, ..Rules::default() }, &[]);
        assert!(p.sends.is_empty());
        assert_eq!(status(&p, "tam.txt"), Status::Both);
    }

    #[test]
    fn regras_da_fase_2_nao_agem() {
        // Apagou no PC com "apagar no Drive" ligado e só no Drive com "baixar": a fase 1 só mostra.
        let i = ix(&[("foi.txt", sent("foi.txt", 1, 1))]);
        let d = [local("fica.txt", 1, 1)];
        let p = plan(&i, Some(&d), Rules { new: false, changed: false, ..ALL }, &[]);
        assert!(p.sends.is_empty());
        assert_eq!(status(&p, "foi.txt"), Status::RemoteOnly);
        let p = plan(&i, Some(&d), NONE, &[]);
        assert!(p.sends.is_empty());
        assert_eq!(status(&p, "fica.txt"), Status::LocalOnly);
    }

    #[test]
    fn exclusoes() {
        let d = [local("Thumbs.db", 1, 1), local("sub\\DESKTOP.INI", 1, 1), local("~$doc.docx", 1, 1), local("x.TMP", 1, 1), local("node_modules\\a.js", 1, 1), local("ok.txt", 1, 1)];
        let mut e = excl();
        e.push("node_modules".into());
        let p = plan(&Index::default(), Some(&d), Rules::default(), &e);
        assert_eq!(p.sends.iter().map(|s| s.rel.as_str()).collect::<Vec<_>>(), ["ok.txt"]);
        assert_eq!(p.items.len(), 1);
        // O que já foi enviado e passou a ser excluído some da lista, sem virar "só no Drive".
        let i = ix(&[("velho.tmp", sent("velho.tmp", 1, 1))]);
        assert!(plan(&i, Some(&[]), Rules::default(), &e).items.is_empty());
        assert!(glob("a?c*", "ABCdef") && !glob("a?c", "abcd") && glob("*", "") && glob("*.tmp", "a.b.tmp") && !glob("~$*", "a~$b"));
    }

    #[test]
    fn pasta_ausente() {
        let many: Vec<(String, Entry)> = (0..MANY).map(|n| (format!("f{n}"), sent("f", 1, 1))).collect();
        let many = Index { files: many.into_iter().collect(), dirs: Default::default() };
        // Raiz não existe: ausente, nada a enviar, o que estava no Drive aparece como só no Drive.
        let p = plan(&many, None, ALL, &[]);
        assert!(p.absent && p.sends.is_empty() && p.items.len() == MANY);
        assert!(plan(&Index::default(), None, ALL, &[]).absent);
        // 0 itens onde havia muitos: ausente.
        assert!(plan(&many, Some(&[]), ALL, &[]).absent);
        // 0 itens onde havia poucos: a pasta foi esvaziada de verdade.
        let few = ix(&[("a", sent("a", 1, 1))]);
        let p = plan(&few, Some(&[]), ALL, &[]);
        assert!(!p.absent);
        assert_eq!(status(&p, "a"), Status::RemoteOnly);
        // Pasta nova e vazia não é ausente.
        assert!(!plan(&Index::default(), Some(&[]), ALL, &[]).absent);
    }

    #[test]
    fn regras_em_texto() {
        assert_eq!(Rules::default().text(), "11000");
        assert_eq!(Rules::parse("10101"), Rules { new: true, changed: false, del_remote: true, del_local: false, download: true });
        assert_eq!(Rules::parse("1"), Rules { new: true, ..NONE });
    }
}

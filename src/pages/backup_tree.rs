//! Árvore de seleção de uma pasta do backup (plano 5.2.1 e 5.2.2): o que está desmarcado vira entrada
//! ancorada em `excl` (`\Sub\arq.txt`). Só se grava o que fica de fora, então item novo em pasta marcada
//! entra sozinho. Os padrões de nome (sem `\` na frente) passam intactos.

use std::collections::{HashMap, HashSet};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, TryRecvError};

use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN};

use super::*;
use crate::i18n::tr;
use crate::paste::size_text;
use crate::ui::a11y::Role;

const ROW: f32 = 32.0;
const STEP: f32 = 22.0;
const ICON_OPEN: Icon = &[&[(5., 9.), (12., 16.), (19., 9.)]];
const ICON_SHUT: Icon = &[&[(9., 5.), (16., 12.), (9., 19.)]];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mark {
    On,
    Off,
    /// Pasta marcada com algo desmarcado dentro.
    Part,
}

#[derive(Clone)]
struct Entry {
    name: String,
    dir: bool,
    size: u64,
}

enum Kids {
    Loading(Receiver<Option<Vec<Entry>>>),
    Ready(Vec<Entry>),
    Failed,
}

/// A árvore aberta. Nada vai para o motor antes do botão de confirmar.
pub struct Tree {
    /// A pasta que já está no backup; None: a que está sendo adicionada.
    pub id: Option<u32>,
    pub root: PathBuf,
    /// As exclusões da pasta como estão ficando: padrões e entradas `\`.
    pub excl: Vec<String>,
    /// Subpastas abertas, pelo caminho relativo.
    open: HashSet<String>,
    /// O que já foi lido, pelo caminho relativo ("" é a raiz).
    dirs: HashMap<String, Kids>,
    /// Acabou de abrir: a rolagem volta ao topo.
    fresh: bool,
}

/// Uma linha à vista: um item, ou o aviso de uma pasta (lendo, vazia, sem acesso).
enum Row<'a> {
    Item(usize, String, &'a Entry),
    Note(usize, &'static str),
}

fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_string()
    } else {
        format!("{dir}\\{name}")
    }
}

/// `a` é `b` ou está dentro dele (os dois já em minúsculas).
fn within(a: &str, b: &str) -> bool {
    a.strip_prefix(b).is_some_and(|rest| rest.is_empty() || rest.starts_with('\\'))
}

/// A entrada ancorada em minúsculas, sem a `\` da frente; None: é um padrão de nome.
fn anchored(e: &str) -> Option<String> {
    e.strip_prefix('\\').map(str::to_lowercase)
}

pub fn mark(excl: &[String], rel: &str) -> Mark {
    let rel = rel.to_lowercase();
    let mut part = false;
    for e in excl.iter().filter_map(|e| anchored(e)) {
        if within(&rel, &e) {
            return Mark::Off;
        }
        part |= within(&e, &rel);
    }
    if part {
        Mark::Part
    } else {
        Mark::On
    }
}

/// Entradas ancoradas de `new` que `old` ainda não deixava de fora por inteiro: o que acabou de ser desmarcado.
pub fn newly_out(old: &[String], new: &[String]) -> Vec<String> {
    new.iter().filter(|e| e.strip_prefix('\\').is_some_and(|rel| mark(old, rel) != Mark::Off)).cloned().collect()
}

/// Quantos itens a seleção deixa de fora.
pub fn unchecked(excl: &[String]) -> usize {
    excl.iter().filter(|e| e.starts_with('\\')).count()
}

/// A contagem para a tela, já traduzida.
pub fn count_text(excl: &[String]) -> String {
    match unchecked(excl) {
        0 => tr("Tudo marcado").into_owned(),
        1 => tr("1 item desmarcado").into_owned(),
        n => tr(&format!("{n} itens desmarcados")).into_owned(),
    }
}

/// Tira as entradas de `rel` e de tudo dentro dele.
fn clear_under(excl: &mut Vec<String>, rel: &str) {
    let rel = rel.to_lowercase();
    excl.retain(|e| !anchored(e).is_some_and(|e| within(&e, &rel)));
}

/// Clique na caixa de `rel`. `names` dá o que há numa pasta já lida (só é chamada nas de cima de `rel`).
/// Marcar um item de dentro de uma pasta desmarcada marca a pasta em parte: os irmãos dele, em cada nível,
/// ganham a própria entrada.
fn toggle(excl: &mut Vec<String>, rel: &str, names: impl Fn(&str) -> Vec<String>) {
    match mark(excl, rel) {
        Mark::On => excl.push(format!("\\{rel}")),
        Mark::Part => clear_under(excl, rel),
        Mark::Off => {
            let low = rel.to_lowercase();
            // A pasta desmarcada mais alta acima de `rel` (None: a entrada é do próprio item).
            let top = excl.iter().filter_map(|e| anchored(e)).filter(|e| *e != low && within(&low, e)).map(|e| e.matches('\\').count() + 1).min();
            clear_under(excl, rel);
            let Some(top) = top else { return };
            excl.retain(|e| !anchored(e).is_some_and(|e| within(&low, &e)));
            let parts: Vec<&str> = rel.split('\\').collect();
            for depth in top..parts.len() {
                let dir = parts[..depth].join("\\");
                for name in names(&dir) {
                    if name.to_lowercase() != parts[depth].to_lowercase() {
                        let sib = join(&dir, &name);
                        clear_under(excl, &sib);
                        excl.push(format!("\\{sib}"));
                    }
                }
            }
        }
    }
}

/// O que há numa pasta: pastas primeiro, por nome. Como a varredura do motor (`backup/scan.rs`), junção,
/// link e arquivo "só online" ficam fora.
fn read(dir: &Path) -> Option<Vec<Entry>> {
    let online = FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0 | FILE_ATTRIBUTE_RECALL_ON_OPEN.0;
    let mut out: Vec<Entry> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            if m.file_type().is_symlink() || !m.is_dir() && m.file_attributes() & online != 0 {
                return None;
            }
            Some(Entry { name: e.file_name().to_string_lossy().into_owned(), dir: m.is_dir(), size: m.len() })
        })
        .collect();
    out.sort_by_cached_key(|e| (!e.dir, e.name.to_lowercase()));
    Some(out)
}

impl Tree {
    fn empty(id: Option<u32>, root: PathBuf, excl: Vec<String>) -> Tree {
        Tree { id, root, excl, open: HashSet::new(), dirs: HashMap::new(), fresh: true }
    }

    pub fn new(id: Option<u32>, root: PathBuf, excl: Vec<String>) -> Tree {
        let mut t = Tree::empty(id, root, excl);
        t.load(String::new());
        t
    }

    /// Lê uma pasta em segundo plano: um disco dormindo ou de rede não trava a janela.
    fn load(&mut self, rel: String) {
        let (tx, rx) = channel();
        let dir = self.root.join(&rel);
        std::thread::spawn(move || {
            let _ = tx.send(read(&dir));
        });
        self.dirs.insert(rel, Kids::Loading(rx));
    }

    /// Recolhe o que as leituras trouxeram. true: ainda há alguma em curso.
    fn poll(&mut self) -> bool {
        let mut busy = false;
        for k in self.dirs.values_mut() {
            if let Kids::Loading(rx) = k {
                match rx.try_recv() {
                    Ok(Some(list)) => *k = Kids::Ready(list),
                    Ok(None) | Err(TryRecvError::Disconnected) => *k = Kids::Failed,
                    Err(TryRecvError::Empty) => busy = true,
                }
            }
        }
        busy
    }

    fn rows<'a>(&'a self, dir: &str, depth: usize, out: &mut Vec<Row<'a>>) {
        match self.dirs.get(dir) {
            Some(Kids::Ready(list)) if list.is_empty() => out.push(Row::Note(depth, "Pasta vazia")),
            Some(Kids::Ready(list)) => {
                for e in list {
                    let rel = join(dir, &e.name);
                    let inside = e.dir && self.open.contains(&rel);
                    out.push(Row::Item(depth, rel.clone(), e));
                    if inside {
                        self.rows(&rel, depth + 1, out);
                    }
                }
            }
            Some(Kids::Failed) => out.push(Row::Note(depth, "Não deu para abrir esta pasta")),
            _ => out.push(Row::Note(depth, "Lendo a pasta…")),
        }
    }

    fn click(&mut self, rel: &str) {
        let dirs = &self.dirs;
        toggle(&mut self.excl, rel, |dir| match dirs.get(dir) {
            Some(Kids::Ready(list)) => list.iter().map(|e| e.name.clone()).collect(),
            _ => Vec::new(),
        });
    }

    /// Abre ou fecha uma subpasta; abrir lê o disco de novo.
    fn expand(&mut self, rel: String) {
        if !self.open.remove(&rel) {
            self.open.insert(rel.clone());
            self.load(rel);
        }
    }
}

fn checkbox(ui: &Ui, r: Rect, m: Mark) {
    let b = rect(r.x + (r.w - 18.0) / 2.0, r.y + (r.h - 18.0) / 2.0, 18.0, 18.0);
    if m == Mark::Off {
        ui.c.round_line(b, 4.0, BORDER2, 1.0);
        return;
    }
    ui.c.round(b, 4.0, ACCENT);
    let line: Icon = if m == Mark::On { &[&[(6.0, 12.5), (10.0, 16.5), (18.0, 7.5)]] } else { &[&[(7.0, 12.0), (17.0, 12.0)]] };
    ui.c.icon(b.x, b.y, 18.0, line, ON_ACCENT);
}

/// Desenha a árvore em `a`. Some(true): confirmar; Some(false): cancelar.
pub fn draw(ui: &mut Ui, t: &mut Tree, a: Rect) -> Option<bool> {
    if t.poll() {
        ui.s.needs_redraw = true;
    }
    if std::mem::take(&mut t.fresh) {
        ui.reset_scroll("bk-tree");
    }
    ui.card(a);
    let x = a.x + 20.0;
    let w = a.w - 40.0;
    ui.title(rect(x, a.y + 14.0, w, 20.0), "O que entra no backup");
    ui.c.text_raw(rect(x, a.y + 40.0, w, 20.0), &t.root.display().to_string(), 13.0, TEXT2, Align::Left, Weight::Regular);
    ui.c.text_wrap(rect(x, a.y + 64.0, w, 36.0), "Desmarque o que não deve ir. O que aparecer depois numa pasta marcada entra sozinho. Os nomes de “Não enviar” continuam de fora.", 12.0, MUTED, Weight::Regular);

    let list = rect(a.x + 8.0, a.y + 108.0, a.w - 16.0, a.h - 108.0 - 68.0);
    let (mut flip, mut grow) = (None, None);
    let mut rows = Vec::new();
    t.rows("", 0, &mut rows);
    ui.begin_rows("bk-tree", list, rows.len() as f32 * ROW);
    let first = (ui.scroll_y() / ROW).max(0.0) as usize;
    let shown = (list.h / ROW) as usize + 2;
    for (n, row) in rows.iter().enumerate().skip(first).take(shown) {
        let r = rect(list.x, list.y + n as f32 * ROW, list.w, ROW - 2.0);
        match row {
            Row::Note(depth, why) => {
                let nx = r.x + 60.0 + *depth as f32 * STEP;
                ui.c.text_raw(rect(nx, r.y, r.right() - nx - 8.0, r.h), &tr(why), 13.0, MUTED, Align::Left, Weight::Regular);
            }
            Row::Item(depth, rel, e) => {
                if ui.is_hover(r) {
                    ui.c.round(r, 6.0, CARD2);
                }
                // Funduras além da metade da largura ficam alinhadas: o nome não some.
                let cx = r.x + 4.0 + (*depth as f32 * STEP).min(r.w / 2.0);
                let m = mark(&t.excl, rel);
                let arrow = rect(cx, r.y, 26.0, r.h);
                if e.dir {
                    let isopen = t.open.contains(rel);
                    ui.c.icon(arrow.x + 5.0, arrow.y + 7.0, 16.0, if isopen { ICON_OPEN } else { ICON_SHUT }, if ui.is_hover(arrow) { ACCENT } else { MUTED });
                    if ui.hit_as(&format!("bk-to{rel}"), arrow, &e.name, Role::Button, Some(isopen)) {
                        grow = Some(rel.clone());
                    }
                }
                let bx = rect(cx + 26.0, r.y, 28.0, r.h);
                checkbox(ui, bx, m);
                if ui.hit_as(&format!("bk-tc{rel}"), bx, &e.name, Role::Check, Some(m == Mark::On)) {
                    flip = Some(rel.clone());
                }
                // O nome abre a pasta, ou marca o arquivo.
                let name = rect(bx.right() + 4.0, r.y, r.right() - bx.right() - 4.0, r.h);
                if ui.hit(&format!("bk-tn{rel}"), name) {
                    if e.dir {
                        grow = Some(rel.clone());
                    } else {
                        flip = Some(rel.clone());
                    }
                }
                let size_w = if e.dir { 0.0 } else { 96.0 };
                let color = if m == Mark::Off { MUTED } else { TEXT };
                ui.c.text_raw(rect(name.x, r.y, name.w - size_w - 8.0, r.h), &e.name, 13.0, color, Align::Left, Weight::Regular);
                if !e.dir {
                    ui.c.text_raw(rect(r.right() - 8.0 - size_w, r.y, size_w, r.h), &size_text(e.size), 12.0, TEXT2, Align::Right, Weight::Regular);
                }
                ui.tip(name, rel);
            }
        }
    }
    ui.end_scroll();
    drop(rows);
    if let Some(rel) = flip {
        t.click(&rel);
        ui.s.needs_redraw = true;
    }
    if let Some(rel) = grow {
        t.expand(rel);
        ui.s.needs_redraw = true;
    }

    let by = a.bottom() - 54.0;
    let main = if t.id.is_some() { "Salvar" } else { "Adicionar ao backup" };
    ui.c.text_raw(rect(x, by, w - 360.0, 40.0), &count_text(&t.excl), 13.0, TEXT2, Align::Left, Weight::Regular);
    let mut out = None;
    if ui.button("bk-tree-ok", rect(a.right() - 216.0, by, 200.0, 40.0), main, true) {
        out = Some(true);
    }
    if ui.button("bk-tree-no", rect(a.right() - 356.0, by, 130.0, 40.0), "Cancelar", false) {
        out = Some(false);
    }
    out
}

/// Foto de teste (`--test-page=backup-tree`, `backup-tree-add`): árvore inventada, sem ler disco.
/// `adding`: pasta ainda fora do backup, com uma subpasta sendo lida.
#[cfg(debug_assertions)]
pub fn test_tree(adding: bool, patterns: Vec<String>) -> Tree {
    let dir = |name: &str| Entry { name: name.into(), dir: true, size: 0 };
    let file = |name: &str, size| Entry { name: name.into(), dir: false, size };
    let mut excl = patterns;
    if !adding {
        excl.extend([r"\Contratos\Antigos", r"\Contratos\2026\rascunho.docx", r"\instalador.iso"].map(String::from));
    }
    let mut t = Tree::empty((!adding).then_some(1), r"C:\Users\a\Documents".into(), excl);
    let mut put = |rel: &str, k: Kids| {
        if !rel.is_empty() {
            t.open.insert(rel.into());
        }
        t.dirs.insert(rel.into(), k);
    };
    put("", Kids::Ready(vec![dir("Contratos"), dir("Fotos"), dir("Notas"), dir("Sem acesso"), dir("Videos com um nome de pasta bem comprido para ver onde o texto termina na linha da árvore"), file("instalador.iso", 4_700_000_000), file("lista.txt", 1_200)]));
    put("Contratos", Kids::Ready(vec![dir("2026"), dir("Antigos"), file("modelo.docx", 48_000)]));
    put(r"Contratos\2026", Kids::Ready(vec![file("contrato de aluguel assinado pelas duas partes, versão final revisada.pdf", 2_400_000), file("rascunho.docx", 51_000)]));
    if adding {
        // O remetente fica vivo: a leitura segue "em curso" na foto.
        let (tx, rx) = channel();
        std::mem::forget(tx);
        put("Fotos", Kids::Loading(rx));
    } else {
        put("Fotos", Kids::Ready(Vec::new()));
    }
    put("Sem acesso", Kids::Failed);
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn marca_e_desmarca() {
        let kids = |dir: &str| match dir {
            "A" => v(&["B", "x.txt"]),
            r"A\B" => v(&["C", "y.txt", "z.txt"]),
            _ => Vec::new(),
        };
        let mut e = v(&["*.tmp", r"\A\B\y.txt"]);
        assert_eq!(mark(&e, "A"), Mark::Part);
        assert_eq!(mark(&e, r"a\b\Y.TXT"), Mark::Off);
        assert_eq!(mark(&e, r"A\x.txt"), Mark::On);
        // Prefixo de nome não é estar dentro.
        assert_eq!(mark(&e, r"A\B\y.txt2"), Mark::On);
        toggle(&mut e, "A", kids);
        assert_eq!(e, v(&["*.tmp"]), "parcial vira marcada");
        // Desmarcar a pasta grava só ela; os padrões ficam.
        toggle(&mut e, "A", kids);
        assert_eq!(e, v(&["*.tmp", r"\A"]));
        assert_eq!(mark(&e, r"A\B\C"), Mark::Off);
        // Marcar um item fundo dentro de uma pasta desmarcada: só o caminho até ele volta.
        toggle(&mut e, r"A\B\z.txt", kids);
        assert_eq!(e, v(&["*.tmp", r"\A\x.txt", r"\A\B\C", r"\A\B\y.txt"]));
        assert_eq!(mark(&e, "A"), Mark::Part);
        assert_eq!(mark(&e, r"A\B\z.txt"), Mark::On);
        assert_eq!(unchecked(&e), 3);
        // Marcar de novo tira a entrada, sem diferenciar maiúsculas.
        toggle(&mut e, r"a\X.TXT", kids);
        assert_eq!(e, v(&["*.tmp", r"\A\B\C", r"\A\B\y.txt"]));
        toggle(&mut e, "A", kids);
        assert_eq!(e, v(&["*.tmp"]));
    }

    #[test]
    fn so_o_que_acabou_de_sair() {
        let old = v(&["*.tmp", r"\A\y.txt", r"\B"]);
        // Dentro do que já estava fora não conta; a pasta com um pedaço fora conta; padrão de nome não conta.
        let new = v(&["*.iso", r"\A", r"\B\x.txt", r"\C\d.txt"]);
        assert_eq!(newly_out(&old, &new), v(&[r"\A", r"\C\d.txt"]));
    }

    #[test]
    fn le_a_pasta() {
        let root = std::env::temp_dir().join(format!("prisma-backup-tree-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("zeta\\dentro")).unwrap();
        std::fs::write(root.join("b.txt"), "abc").unwrap();
        std::fs::write(root.join("A.txt"), "").unwrap();
        let got: Vec<(String, bool, u64)> = read(&root).unwrap().into_iter().map(|e| (e.name, e.dir, if e.dir { 0 } else { e.size })).collect();
        assert_eq!(got, [("zeta".to_string(), true, 0), ("A.txt".to_string(), false, 0), ("b.txt".to_string(), false, 3)]);
        assert!(read(&root.join("nao existe")).is_none());
        // Ler ao abrir: a raiz vem sozinha, a subpasta só quando aberta.
        let mut t = Tree::new(None, root.clone(), Vec::new());
        let wait = |t: &mut Tree| {
            for _ in 0..500 {
                if !t.poll() {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("a leitura não terminou");
        };
        wait(&mut t);
        assert_eq!(t.dirs.len(), 1);
        t.expand("zeta".into());
        wait(&mut t);
        let mut rows = Vec::new();
        t.rows("", 0, &mut rows);
        assert_eq!(rows.len(), 4);
        let _ = std::fs::remove_dir_all(&root);
    }
}

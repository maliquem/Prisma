//! Árvore de seleção de uma pasta do backup (plano 5.2.1 e 5.2.2): o que está desmarcado vira entrada
//! ancorada em `excl` (`\Sub\arq.txt`). Só se grava o que fica de fora, então item novo em pasta marcada
//! entra sozinho. Os padrões de nome (sem `\` na frente) passam intactos.

use std::collections::{HashMap, HashSet};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, TryRecvError};

use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN};

use super::*;
use crate::backup::{
    effective_compress_owner, eq_fold, inside, join, normalize_compress_rel, sanitize_compress_rules,
    CompressRule, CompressUpdateMode,
};
use crate::i18n::tr;
use crate::paste::size_text;
use crate::ui::a11y::Role;

const ROW: f32 = 34.0;
const STEP: f32 = 22.0;
const ICON_OPEN: Icon = &[&[(5., 9.), (12., 16.), (19., 9.)]];
const ICON_SHUT: Icon = &[&[(9., 5.), (16., 12.), (9., 19.)]];
const ICON_DIR: Icon = &[&[(3., 6.), (9., 6.), (11., 8.), (21., 8.), (21., 19.), (3., 19.), (3., 6.)]];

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
    /// Regras granulares de compactação `.tar.lz4` (raiz `""`, subpasta ou arquivo).
    pub compress_rules: Vec<CompressRule>,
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
    Note(usize, &'static str, bool),
}

/// A entrada ancorada em minúsculas, sem a `\` da frente; None: é um padrão de nome.
fn anchored(e: &str) -> Option<String> {
    e.strip_prefix('\\').map(str::to_lowercase)
}

pub fn mark(excl: &[String], rel: &str) -> Mark {
    let rel = rel.to_lowercase();
    let mut part = false;
    for e in excl.iter().filter_map(|e| anchored(e)) {
        if inside(&rel, &e) {
            return Mark::Off;
        }
        part |= inside(&e, &rel);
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
    excl.retain(|e| !anchored(e).is_some_and(|e| inside(&e, &rel)));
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
            let top = excl.iter().filter_map(|e| anchored(e)).filter(|e| *e != low && inside(&low, e)).map(|e| e.matches('\\').count() + 1).min();
            clear_under(excl, rel);
            let Some(top) = top else { return };
            excl.retain(|e| !anchored(e).is_some_and(|e| inside(&low, &e)));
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
    fn empty(
        id: Option<u32>,
        root: PathBuf,
        excl: Vec<String>,
        compress_rules: Vec<CompressRule>,
    ) -> Tree {
        Tree {
            id,
            root,
            excl,
            compress_rules: sanitize_compress_rules(compress_rules),
            open: HashSet::new(),
            dirs: HashMap::new(),
            fresh: true,
        }
    }

    pub fn new(
        id: Option<u32>,
        root: PathBuf,
        excl: Vec<String>,
        compress_rules: Vec<CompressRule>,
    ) -> Tree {
        let mut t = Tree::empty(id, root, excl, compress_rules);
        t.load(String::new());
        t
    }

    pub fn root_compress_rule(&self) -> Option<&CompressRule> {
        self.compress_rules.iter().find(|r| r.rel.is_empty())
    }

    pub fn toggle_compress_rule(&mut self, rel: &str) {
        let norm = normalize_compress_rel(rel);
        if let Some(pos) = self
            .compress_rules
            .iter()
            .position(|r| eq_fold(&r.rel, &norm))
        {
            self.compress_rules.remove(pos);
        } else {
            self.compress_rules.push(CompressRule {
                rel: norm,
                mode: CompressUpdateMode::ReplaceLatest,
            });
            self.compress_rules =
                sanitize_compress_rules(std::mem::take(&mut self.compress_rules));
        }
    }

    pub fn toggle_compress_mode(&mut self, rel: &str) {
        let norm = normalize_compress_rel(rel);
        if let Some(rule) = self
            .compress_rules
            .iter_mut()
            .find(|r| eq_fold(&r.rel, &norm))
        {
            rule.mode = match rule.mode {
                CompressUpdateMode::ReplaceLatest => {
                    CompressUpdateMode::DatedHistory { keep_last: 5 }
                }
                CompressUpdateMode::DatedHistory { .. } => CompressUpdateMode::ReplaceLatest,
            };
        }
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
            Some(Kids::Ready(list)) if list.is_empty() => out.push(Row::Note(depth, "Pasta vazia", false)),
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
            Some(Kids::Failed) => out.push(Row::Note(depth, "Não deu para abrir esta pasta", true)),
            _ => out.push(Row::Note(depth, "Lendo a pasta…", false)),
        }
    }

    fn click(&mut self, rel: &str) {
        let dirs = &self.dirs;
        toggle(&mut self.excl, rel, |dir| match dirs.get(dir) {
            Some(Kids::Ready(list)) => list.iter().map(|e| e.name.clone()).collect(),
            _ => Vec::new(),
        });
        if mark(&self.excl, rel) == Mark::Off {
            self.compress_rules
                .retain(|r| r.rel.is_empty() || !inside(&r.rel, rel));
        }
    }

    /// Abre ou fecha uma subpasta; abrir lê o disco de novo.
    fn expand(&mut self, rel: String) {
        if !self.open.remove(&rel) {
            self.open.insert(rel.clone());
            self.load(rel);
        }
    }
}

fn checkbox(ui: &Ui, r: Rect, m: Mark, hover: bool) {
    let b = rect(r.x + (r.w - 18.0) / 2.0, r.y + (r.h - 18.0) / 2.0, 18.0, 18.0);
    if m == Mark::Off {
        ui.c.round(b, 5.0, BG);
        ui.c.round_line(b, 5.0, if hover { ACCENT.alpha(0.75) } else { BORDER2 }, 1.2);
        return;
    }
    ui.c.round(b, 5.0, ACCENT);
    let line: Icon = if m == Mark::On {
        &[&[(6.0, 12.5), (10.0, 16.5), (18.0, 7.5)]]
    } else {
        &[&[(7.0, 12.0), (17.0, 12.0)]]
    };
    ui.c.icon(b.x, b.y, 18.0, line, ON_ACCENT);
}

/// Desenha a árvore em `a` no estilo obsidian. Some(true): confirmar; Some(false): cancelar.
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
    let mut out = None;

    ui.title(rect(x, a.y + 14.0, (w - 40.0).max(120.0), 22.0), "O que entra no backup");
    let close_r = rect(a.right() - 48.0, a.y + 12.0, 28.0, 28.0);
    let close_hov = ui.is_hover(close_r);
    ui.c.round(close_r, 7.0, if close_hov { CARD2 } else { BG });
    ui.c.round_line(close_r, 7.0, if close_hov { BORDER2 } else { BORDER }, 1.0);
    ui.c.icon(close_r.x + 6.0, close_r.y + 6.0, 16.0, ICON_X, if close_hov { TEXT } else { MUTED });
    ui.tip(close_r, "Cancelar");
    if ui.hit_as("bk-tree-x", close_r, "Cancelar", Role::Button, None) {
        out = Some(false);
    }

    let root_s = t.root.display().to_string();
    let root_r = rect(x, a.y + 40.0, w, 19.0);
    ui.c.text_raw(root_r, &root_s, 12.5, TEXT2, Align::Left, Weight::Regular);
    ui.tip(root_r, &root_s);

    let sub = "Desmarque o que não deve ir. O que aparecer depois numa pasta marcada entra sozinho. Os nomes de “Não enviar” continuam de fora.";
    let sub_h = measure(sub, 12.0, Weight::Regular, Some(w.max(120.0))).1.ceil().max(18.0);
    ui.c.text_wrap(rect(x, a.y + 63.0, w, sub_h + 2.0), sub, 12.0, MUTED, Weight::Regular);

    // Barra compacta de 1 linha acima da árvore para compactar a pasta inteira em `.tar.lz4`.
    let bar_y = a.y + 70.0 + sub_h;
    let bar_r = rect(x, bar_y, w, 32.0);
    let root_rule = t.root_compress_rule().cloned();
    let whole_on = root_rule.is_some();
    ui.c.round(bar_r, 8.0, if whole_on { ACCENT.alpha(0.08) } else { BG });
    ui.c.round_line(
        bar_r,
        8.0,
        if whole_on { ACCENT.alpha(0.38) } else { BORDER },
        1.0,
    );
    let root_lbl = "Comprimir pasta inteira em .tar.lz4";
    let mode_reserve = if let Some(ref rule) = root_rule {
        let mode_lbl = match rule.mode {
            CompressUpdateMode::ReplaceLatest => "Substituir",
            CompressUpdateMode::DatedHistory { .. } => "Com data",
        };
        (measure(mode_lbl, 12.0, Weight::Semibold, None).0 + 22.0).max(76.0) + 18.0
    } else {
        12.0
    };
    let root_pill_w =
        (measure(root_lbl, 12.0, Weight::Semibold, None).0 + 28.0).min((w - mode_reserve).max(120.0));
    let root_pill_r = rect(bar_r.x + 6.0, bar_r.y + 4.0, root_pill_w.max(120.0), 24.0);
    if ui.pill_chip("bk-tree-root-lz4", root_pill_r, root_lbl, whole_on, ACCENT) {
        t.toggle_compress_rule("");
        ui.s.needs_redraw = true;
    }
    ui.tip(
        root_pill_r,
        "Empacota toda a pasta selecionada em um único arquivo .tar.lz4 antes de enviar para o Drive",
    );
    if let Some(rule) = root_rule {
        let mode_lbl = match rule.mode {
            CompressUpdateMode::ReplaceLatest => "Substituir",
            CompressUpdateMode::DatedHistory { .. } => "Com data",
        };
        let mode_w = (measure(mode_lbl, 12.0, Weight::Semibold, None).0 + 22.0).max(76.0);
        let mode_r = rect(root_pill_r.right() + 6.0, bar_r.y + 4.0, mode_w, 24.0);
        let mode_col = match rule.mode {
            CompressUpdateMode::ReplaceLatest => TEXT2,
            CompressUpdateMode::DatedHistory { .. } => OK,
        };
        if ui.pill_chip("bk-tree-root-mode", mode_r, mode_lbl, true, mode_col) {
            t.toggle_compress_mode("");
            ui.s.needs_redraw = true;
        }
        ui.tip(
            mode_r,
            "Substituir atualiza o mesmo .tar.lz4 no Drive; Com data envia um novo arquivo com data e hora",
        );
        let hint_x = mode_r.right() + 10.0;
        if bar_r.right() - hint_x >= 90.0 {
            ui.c.text_fit(
                rect(hint_x, bar_r.y, bar_r.right() - hint_x - 8.0, bar_r.h),
                "Itens marcados abaixo entram nesse .tar.lz4",
                11.5,
                MUTED,
                Align::Left,
                Weight::Regular,
            );
        }
    }

    let box_y = bar_y + 38.0;
    let foot_h = 62.0;
    let box_r = rect(x, box_y, w, (a.bottom() - box_y - foot_h - 8.0).max(100.0));
    ui.c.round(box_r, 10.0, BG);
    ui.c.round_line(box_r, 10.0, BORDER, 1.0);

    let list = rect(box_r.x + 6.0, box_r.y + 6.0, box_r.w - 16.0, (box_r.h - 12.0).max(40.0));
    let (mut flip, mut grow, mut comp_toggle, mut mode_toggle) = (None, None, None, None);
    let mut rows = Vec::new();
    t.rows("", 0, &mut rows);
    ui.begin_rows("bk-tree", list, rows.len() as f32 * ROW);
    let first = (ui.scroll_y() / ROW).max(0.0) as usize;
    let shown = (list.h / ROW) as usize + 2;
    for (n, row) in rows.iter().enumerate().skip(first).take(shown) {
        let r = rect(list.x, list.y + n as f32 * ROW, list.w, ROW - 2.0);
        match row {
            Row::Note(depth, why, is_warn) => {
                let nx = r.x + 60.0 + (*depth as f32 * STEP).min(r.w / 2.0);
                ui.c.text_raw(rect(nx, r.y, (r.right() - nx - 8.0).max(40.0), r.h), &tr(why), 12.5, if *is_warn { WARN } else { MUTED }, Align::Left, Weight::Regular);
            }
            Row::Item(depth, rel, e) => {
                let hov = ui.is_hover(r);
                if hov {
                    ui.c.round(r, 7.0, CARD2);
                    ui.c.round_line(r, 7.0, BORDER.alpha(0.75), 1.0);
                }
                // Funduras além da metade da largura ficam alinhadas: o nome não some.
                let cx = r.x + 6.0 + (*depth as f32 * STEP).min(r.w / 2.0);
                let m = mark(&t.excl, rel);
                let arrow = rect(cx, r.y, 24.0, r.h);
                if e.dir {
                    let isopen = t.open.contains(rel);
                    ui.c.icon(arrow.x + 4.0, arrow.y + 8.0, 16.0, if isopen { ICON_OPEN } else { ICON_SHUT }, if ui.is_hover(arrow) { ACCENT } else { MUTED });
                    if ui.hit_as(&format!("bk-to{rel}"), arrow, &e.name, Role::Button, Some(isopen)) {
                        grow = Some(rel.clone());
                    }
                }
                let bx = rect(cx + 24.0, r.y, 28.0, r.h);
                checkbox(ui, bx, m, ui.is_hover(bx) || hov);
                if ui.hit_as(&format!("bk-tc{rel}"), bx, &e.name, Role::Check, Some(m == Mark::On)) {
                    flip = Some(rel.clone());
                }

                // Pílulas de compactação `.tar.lz4` na direita da linha (antes do tamanho do arquivo).
                let size_w = if e.dir { 0.0 } else { 84.0 };
                let right_edge = r.right() - 10.0 - size_w - if e.dir { 0.0 } else { 8.0 };
                let mut pills_left = right_edge;
                if m != Mark::Off {
                    let owner = effective_compress_owner(&t.compress_rules, rel);
                    match owner {
                        Some((_, true)) => {
                            let lbl = tr("No .tar.lz4");
                            let pw = (measure_raw(&lbl, 11.0, Weight::Semibold) + 16.0).max(66.0);
                            let pr = rect(right_edge - pw, r.y + (r.h - 22.0) / 2.0, pw, 22.0);
                            if pr.x > bx.right() + 60.0 {
                                ui.c.round(pr, 11.0, ACCENT.alpha(0.10));
                                ui.c.round_line(pr, 11.0, ACCENT.alpha(0.28), 1.0);
                                ui.c.text_raw(pr, &lbl, 11.0, TEXT2, Align::Center, Weight::Semibold);
                                ui.tip(pr, "Incluído automaticamente no .tar.lz4 da pasta-mãe");
                                pills_left = pr.x - 6.0;
                            }
                        }
                        Some((rule, false)) => {
                            let mode_lbl = match rule.mode {
                                CompressUpdateMode::ReplaceLatest => tr("Substituir"),
                                CompressUpdateMode::DatedHistory { .. } => tr("Com data"),
                            };
                            let mw = (measure_raw(&mode_lbl, 11.0, Weight::Semibold) + 16.0).max(68.0);
                            let mr = rect(right_edge - mw, r.y + (r.h - 22.0) / 2.0, mw, 22.0);
                            let lw = (measure_raw(".tar.lz4", 11.0, Weight::Semibold) + 16.0).max(58.0);
                            let lr = rect(mr.x - 4.0 - lw, mr.y, lw, 22.0);
                            if lr.x > bx.right() + 60.0 {
                                let mode_col = match rule.mode {
                                    CompressUpdateMode::ReplaceLatest => TEXT2,
                                    CompressUpdateMode::DatedHistory { .. } => OK,
                                };
                                let lz_hov = ui.is_hover(lr);
                                ui.c.round(lr, 11.0, ACCENT.alpha(if lz_hov { 0.24 } else { 0.16 }));
                                ui.c.round_line(lr, 11.0, ACCENT.alpha(0.55), 1.0);
                                ui.c.text_raw(lr, ".tar.lz4", 11.0, ACCENT, Align::Center, Weight::Semibold);
                                ui.tip(lr, "Desativar compactação .tar.lz4 neste item");
                                if ui.hit_as(&format!("bk-tlz{rel}"), lr, ".tar.lz4", Role::Button, Some(true)) {
                                    comp_toggle = Some(rel.clone());
                                }

                                let m_hov = ui.is_hover(mr);
                                ui.c.round(mr, 11.0, mode_col.alpha(if m_hov { 0.22 } else { 0.12 }));
                                ui.c.round_line(mr, 11.0, mode_col.alpha(0.45), 1.0);
                                ui.c.text_raw(mr, &mode_lbl, 11.0, mode_col, Align::Center, Weight::Semibold);
                                ui.tip(mr, "Alternar entre Substituir e Com data");
                                if ui.hit_as(&format!("bk-tmd{rel}"), mr, &mode_lbl, Role::Button, None) {
                                    mode_toggle = Some(rel.clone());
                                }
                                pills_left = lr.x - 6.0;
                            }
                        }
                        None if e.dir || hov => {
                            let lw = (measure_raw(".tar.lz4", 11.0, Weight::Regular) + 16.0).max(58.0);
                            let lr = rect(right_edge - lw, r.y + (r.h - 22.0) / 2.0, lw, 22.0);
                            if lr.x > bx.right() + 60.0 {
                                let lz_hov = ui.is_hover(lr);
                                ui.c.round(lr, 11.0, if lz_hov { CARD } else { BG });
                                ui.c.round_line(lr, 11.0, if lz_hov { ACCENT.alpha(0.75) } else { BORDER2 }, 1.0);
                                ui.c.text_raw(lr, ".tar.lz4", 11.0, if lz_hov { ACCENT } else { MUTED }, Align::Center, Weight::Regular);
                                ui.tip(lr, "Empacotar este item em .tar.lz4 antes de enviar");
                                if ui.hit_as(&format!("bk-tlz{rel}"), lr, ".tar.lz4", Role::Button, Some(false)) {
                                    comp_toggle = Some(rel.clone());
                                }
                                pills_left = lr.x - 6.0;
                            }
                        }
                        None => {}
                    }
                }

                // O nome abre a pasta, ou marca o arquivo (para antes das pílulas).
                let name = rect(bx.right() + 4.0, r.y, (pills_left - bx.right() - 4.0).max(40.0), r.h);
                if ui.hit(&format!("bk-tn{rel}"), name) {
                    if e.dir {
                        grow = Some(rel.clone());
                    } else {
                        flip = Some(rel.clone());
                    }
                }
                let icon_pad = if e.dir {
                    ui.c.icon(name.x + 2.0, r.y + (r.h - 16.0) / 2.0, 16.0, ICON_DIR, if m == Mark::Off { MUTED } else { ACCENT.alpha(0.85) });
                    22.0
                } else {
                    0.0
                };
                let color = if m == Mark::Off { MUTED } else { TEXT };
                let tx = name.x + icon_pad;
                let tw = (name.w - icon_pad - 4.0).max(40.0);
                ui.c.text_raw(rect(tx, r.y, tw, r.h), &e.name, 13.0, color, Align::Left, if e.dir && m != Mark::Off { Weight::Semibold } else { Weight::Regular });
                if !e.dir {
                    ui.c.text_raw(rect(r.right() - 10.0 - size_w, r.y, size_w, r.h), &size_text(e.size), 12.0, TEXT2, Align::Right, Weight::Regular);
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
    if let Some(rel) = comp_toggle {
        t.toggle_compress_rule(&rel);
        ui.s.needs_redraw = true;
    }
    if let Some(rel) = mode_toggle {
        t.toggle_compress_mode(&rel);
        ui.s.needs_redraw = true;
    }

    let fy = a.bottom() - 52.0;
    ui.c.line(x, fy - 10.0, a.right() - 20.0, fy - 10.0, LINE, 1.0);
    let main = if t.id.is_some() { "Salvar" } else { "Adicionar ao backup" };
    let cnt_txt = count_text(&t.excl);
    let cnt_col = if unchecked(&t.excl) > 0 { ACCENT } else { TEXT2 };
    ui.badge_raw(x, fy + 8.0, 22.0, &cnt_txt, cnt_col);

    let ok_w = (measure(main, 13.5, Weight::Semibold, None).0 + 36.0).clamp(132.0, 210.0);
    let no_w = 118.0;
    if ui.button("bk-tree-no", rect(a.right() - 20.0 - ok_w - 8.0 - no_w, fy, no_w, 38.0), "Cancelar", false) {
        out = Some(false);
    }
    if ui.button_prism("bk-tree-ok", rect(a.right() - 20.0 - ok_w, fy, ok_w, 38.0), main, true) {
        out = Some(true);
    }
    out
}

/// Prompt obsidian ao desmarcar arquivos que já estão no Drive: `Some(true)` envia à lixeira do Drive,
/// `Some(false)` mantém no Drive.
pub fn draw_purge_modal(ui: &mut Ui, files: u64, bytes: u64) -> Option<bool> {
    let size = size_text(bytes);
    let body = if files == 1 {
        tr(&format!("1 arquivo desmarcado já está no Drive ({size}). Mandar para a lixeira do Drive remove só da nuvem; o do PC fica intacto.")).into_owned()
    } else {
        tr(&format!("{files} arquivos desmarcados já estão no Drive ({size}). Mandar para a lixeira do Drive remove só da nuvem; os do PC ficam intactos.")).into_owned()
    };
    let mw = 520.0;
    let bh = Ui::banner_h(mw - 40.0, "", &body);
    let mh = 56.0 + bh + 66.0;
    let b = ui.sheet(mw, mh);
    let x = b.x + 20.0;
    let w = b.w - 40.0;

    let badge_w = (measure("Atenção", 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
    ui.badge(x, b.y + 18.0, 22.0, "Atenção", WARN);
    ui.c.text_fit(rect(x + badge_w + 10.0, b.y + 16.0, (w - badge_w - 10.0).max(80.0), 26.0), "Quer apagar do Drive o que já está lá?", 15.5, TEXT, Align::Left, Weight::Semibold);
    ui.banner(rect(x, b.y + 52.0, w, bh), "", &body, WARN);

    let by = b.bottom() - 52.0;
    let yes_w = (measure("Mandar para lixeira do Drive", 13.5, Weight::Semibold, None).0 + 28.0).clamp(190.0, 250.0);
    let no_w = (measure("Manter no Drive", 13.5, Weight::Regular, None).0 + 28.0).clamp(132.0, 176.0);
    let mut out = None;
    if ui.button("bk-purge-no", rect(b.right() - 20.0 - yes_w - 8.0 - no_w, by, no_w, 36.0), "Manter no Drive", false) {
        out = Some(false);
    }
    if ui.button_tone("bk-purge-yes", rect(b.right() - 20.0 - yes_w, by, yes_w, 36.0), "Mandar para lixeira do Drive", WARN, true) {
        out = Some(true);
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
    let compress_rules = if !adding {
        vec![CompressRule {
            rel: "Contratos".into(),
            mode: CompressUpdateMode::DatedHistory { keep_last: 5 },
        }]
    } else {
        Vec::new()
    };
    let mut t = Tree::empty((!adding).then_some(1), r"C:\Users\a\Documents".into(), excl, compress_rules);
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
        let mut t = Tree::new(None, root.clone(), Vec::new(), Vec::new());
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

        // Regras .tar.lz4: alternar raiz/subpasta, herança nos filhos e alternância de modo.
        assert!(t.root_compress_rule().is_none());
        t.toggle_compress_rule("zeta");
        assert!(effective_compress_owner(&t.compress_rules, "zeta").is_some_and(|(_, inh)| !inh));
        assert!(effective_compress_owner(&t.compress_rules, r"zeta\dentro").is_some_and(|(_, inh)| inh));
        t.toggle_compress_mode("zeta");
        assert_eq!(
            t.compress_rules.iter().find(|r| r.rel == "zeta").unwrap().mode,
            CompressUpdateMode::DatedHistory { keep_last: 5 }
        );
        t.toggle_compress_rule("");
        assert!(t.root_compress_rule().is_some());
        assert!(effective_compress_owner(&t.compress_rules, "b.txt").is_some_and(|(_, inh)| inh));
        t.toggle_compress_mode("");
        assert_eq!(
            t.root_compress_rule().unwrap().mode,
            CompressUpdateMode::DatedHistory { keep_last: 5 }
        );
        t.toggle_compress_rule("");
        assert!(t.root_compress_rule().is_none());

        // Unicode case-folding + poda automática ao desmarcar item na árvore.
        t.toggle_compress_rule("Ação");
        t.toggle_compress_mode("AÇÃO");
        assert_eq!(
            t.compress_rules.iter().find(|r| eq_fold(&r.rel, "Ação")).unwrap().mode,
            CompressUpdateMode::DatedHistory { keep_last: 5 }
        );
        t.toggle_compress_rule("AÇÃO");
        assert!(t.compress_rules.iter().all(|r| !eq_fold(&r.rel, "Ação")));
        t.toggle_compress_rule(r"zeta\dentro");
        t.click("zeta");
        assert!(t.compress_rules.is_empty());

        let _ = std::fs::remove_dir_all(&root);
    }
}

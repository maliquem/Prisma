//! Aba "Torrent" da página Backup: esteira "Torrent → Drive" controlando o qBittorrent local
//! dentro de uma cota de disco, com árvore de seleção virtualizada para torrents gigantes.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use super::backup::TAB_ACCOUNT;
use super::*;
use crate::backup::qbt::{TorrentFile, TorrentInfo};
use crate::backup::torrent::{self, ItemState, JobItem, JobSummary, Settings, Snapshot};
use crate::i18n::tr;
use crate::paste::size_text;
use crate::ui::a11y::Role;

const ROW: f32 = 34.0;
const TREE_ROW: f32 = 34.0;
const STEP: f32 = 22.0;
const ICON_OPEN: Icon = &[&[(5., 9.), (12., 16.), (19., 9.)]];
const ICON_SHUT: Icon = &[&[(9., 5.), (16., 12.), (9., 19.)]];

const FILTERS: [(&str, Option<ItemState>, Color); 6] = [
    ("Todos", None, ACCENT),
    ("Na fila", Some(ItemState::Queued), MUTED),
    ("Baixando", Some(ItemState::Downloading), VIOLET),
    ("Enviando", Some(ItemState::Uploading), ACCENT),
    ("No Drive", Some(ItemState::Done), OK),
    ("Com erro", Some(ItemState::Failed), REC),
];

#[derive(Clone, Copy, PartialEq)]
enum Mark {
    On,
    Off,
    Part,
}

#[derive(Clone)]
struct DirNode {
    name: String,
    rel: String,
    subdirs: Vec<String>,
    files: Vec<usize>,
    all_indices: Vec<u32>,
    total_bytes: u64,
}

/// Árvore de arquivos de um torrent em memória (O(1) por linha visível mesmo com 50k+ arquivos).
struct FileTree {
    torrent: TorrentInfo,
    files: Vec<TorrentFile>,
    /// Mapa `index -> posição em files` para atualização incremental O(1).
    idx_to_pos: HashMap<u32, usize>,
    /// Cadeia de pastas ancestrais (chaves de `dirs`) de cada posição em `files`.
    file_dirs: Vec<Vec<String>>,
    dirs: HashMap<String, DirNode>,
    /// Quantos arquivos selecionados existem em cada pasta (atualizado só ao marcar/desmarcar).
    dir_sel: HashMap<String, usize>,
    open: HashSet<String>,
    selected: HashSet<u32>,
    sel_count: usize,
    sel_bytes: u64,
    search: String,
    /// Cache de linhas visíveis para evitar reconstruir toda a árvore a cada quadro.
    rows: Vec<TreeRow>,
    dirty: bool,
}

#[derive(Clone)]
enum TreeRow {
    Dir { depth: usize, rel: String, name: String, count: usize, bytes: u64 },
    File { depth: usize, file_pos: usize },
}

impl FileTree {
    fn build(torrent: TorrentInfo, files: Vec<TorrentFile>, preselected: HashSet<u32>) -> Self {
        let mut children_dirs: HashMap<String, BTreeMap<String, String>> = HashMap::new();
        let mut children_files: HashMap<String, Vec<usize>> = HashMap::new();
        let mut dir_indices: HashMap<String, Vec<u32>> = HashMap::new();
        let mut dir_bytes: HashMap<String, u64> = HashMap::new();
        let mut dir_sel: HashMap<String, usize> = HashMap::new();
        let mut idx_to_pos: HashMap<u32, usize> = HashMap::with_capacity(files.len());
        let mut file_dirs: Vec<Vec<String>> = vec![Vec::new(); files.len()];
        let mut sel_count = 0usize;
        let mut sel_bytes = 0u64;

        for (pos, f) in files.iter().enumerate() {
            idx_to_pos.insert(f.index, pos);
            let is_sel = preselected.contains(&f.index);
            if is_sel {
                sel_count += 1;
                sel_bytes = sel_bytes.saturating_add(f.size);
            }
            let mut parent = String::new();
            let parts: Vec<&str> = f.name.split('\\').filter(|s| !s.is_empty()).collect();
            if parts.is_empty() {
                continue;
            }
            let mut chain = Vec::with_capacity(parts.len().saturating_sub(1));
            for dir_seg in &parts[..parts.len() - 1] {
                let low = dir_seg.to_lowercase();
                let next = children_dirs
                    .entry(parent.clone())
                    .or_default()
                    .entry(low)
                    .or_insert_with(|| if parent.is_empty() { (*dir_seg).to_string() } else { format!("{parent}\\{dir_seg}") })
                    .clone();
                dir_indices.entry(next.clone()).or_default().push(f.index);
                *dir_bytes.entry(next.clone()).or_default() += f.size;
                if is_sel {
                    *dir_sel.entry(next.clone()).or_default() += 1;
                }
                chain.push(next.clone());
                parent = next;
            }
            file_dirs[pos] = chain;
            children_files.entry(parent).or_default().push(pos);
        }

        let mut dirs = HashMap::new();
        let all_dir_keys: HashSet<String> = children_dirs.keys().cloned().chain(children_files.keys().cloned()).chain(dir_indices.keys().cloned()).collect();
        for key in all_dir_keys {
            let name = key.rsplit_once('\\').map_or_else(|| key.clone(), |(_, n)| n.to_string());
            let subdirs: Vec<String> = children_dirs.remove(&key).map(|m| m.into_values().collect()).unwrap_or_default();
            let mut fls = children_files.remove(&key).unwrap_or_default();
            fls.sort_by(|&a, &b| files[a].name.to_lowercase().cmp(&files[b].name.to_lowercase()));
            let all_indices = dir_indices.remove(&key).unwrap_or_default();
            let total_bytes = dir_bytes.remove(&key).unwrap_or(0);
            dirs.insert(key.clone(), DirNode { name, rel: key, subdirs, files: fls, all_indices, total_bytes });
        }

        let mut open = HashSet::new();
        open.insert(String::new());
        // Se houver apenas uma pasta raiz única (comum em torrents multi-arquivo), já abre ela.
        if let Some(root) = dirs.get("") {
            if root.subdirs.len() == 1 && root.files.is_empty() {
                open.insert(root.subdirs[0].clone());
            }
        }

        let mut t = Self {
            torrent,
            files,
            idx_to_pos,
            file_dirs,
            dirs,
            dir_sel,
            open,
            selected: preselected,
            sel_count,
            sel_bytes,
            search: String::new(),
            rows: Vec::new(),
            dirty: true,
        };
        t.rebuild_rows();
        t
    }

    fn rebuild_rows(&mut self) {
        self.rows.clear();
        let q = self.search.trim().to_lowercase();
        if q.is_empty() {
            self.push_dir("", 0);
        } else {
            // Modo busca: lista direta dos arquivos que batem com o filtro.
            for (pos, f) in self.files.iter().enumerate() {
                if f.name.to_lowercase().contains(&q) {
                    self.rows.push(TreeRow::File { depth: 0, file_pos: pos });
                }
            }
        }
        self.dirty = false;
    }

    fn push_dir(&mut self, rel: &str, depth: usize) {
        let Some(node) = self.dirs.get(rel).cloned() else { return };
        for sub in &node.subdirs {
            if let Some(sn) = self.dirs.get(sub) {
                self.rows.push(TreeRow::Dir {
                    depth,
                    rel: sn.rel.clone(),
                    name: sn.name.clone(),
                    count: sn.all_indices.len(),
                    bytes: sn.total_bytes,
                });
                if self.open.contains(sub) {
                    self.push_dir(sub, depth + 1);
                }
            }
        }
        for &pos in &node.files {
            self.rows.push(TreeRow::File { depth, file_pos: pos });
        }
    }

    fn dir_mark(&self, rel: &str) -> Mark {
        let Some(node) = self.dirs.get(rel) else { return Mark::Off };
        if node.all_indices.is_empty() {
            return Mark::Off;
        }
        let on = self.dir_sel.get(rel).copied().unwrap_or(0);
        if on == 0 {
            Mark::Off
        } else if on >= node.all_indices.len() {
            Mark::On
        } else {
            Mark::Part
        }
    }

    fn set_file_selected(&mut self, index: u32, want: bool) {
        let Some(&pos) = self.idx_to_pos.get(&index) else { return };
        let changed = if want { self.selected.insert(index) } else { self.selected.remove(&index) };
        if !changed {
            return;
        }
        let sz = self.files[pos].size;
        if want {
            self.sel_count += 1;
            self.sel_bytes = self.sel_bytes.saturating_add(sz);
            for d in &self.file_dirs[pos] {
                *self.dir_sel.entry(d.clone()).or_default() += 1;
            }
        } else {
            self.sel_count = self.sel_count.saturating_sub(1);
            self.sel_bytes = self.sel_bytes.saturating_sub(sz);
            for d in &self.file_dirs[pos] {
                if let Some(c) = self.dir_sel.get_mut(d) {
                    *c = c.saturating_sub(1);
                }
            }
        }
    }

    fn toggle_dir(&mut self, rel: &str) {
        let want = self.dir_mark(rel) != Mark::On;
        let ids = match self.dirs.get(rel) {
            Some(node) => node.all_indices.clone(),
            None => return,
        };
        for id in ids {
            self.set_file_selected(id, want);
        }
    }

    fn select_all(&mut self) {
        let ids: Vec<u32> = self.files.iter().map(|f| f.index).collect();
        for id in ids {
            self.set_file_selected(id, true);
        }
    }

    fn clear_all(&mut self) {
        self.selected.clear();
        self.dir_sel.clear();
        self.sel_count = 0;
        self.sel_bytes = 0;
    }

    fn selected_stats(&self) -> (usize, u64) {
        (self.sel_count, self.sel_bytes)
    }
}

#[derive(Default)]
pub struct State {
    snap: Option<Snapshot>,
    read: Option<Instant>,
    sel_hash: String,
    host: String,
    port: String,
    user: String,
    pass: String,
    quota_gb: u32,
    auto_resume: bool,
    cfg_loaded: bool,
    filter: usize,
    search: String,
    items: Vec<JobItem>,
    items_key: (String, u64),
    shown_idx: Vec<usize>,
    shown_key: (String, u64, usize, String),
    tree: Option<FileTree>,
    fetching: Option<(TorrentInfo, Receiver<Result<Vec<TorrentFile>, String>>)>,
    test: bool,
}

impl State {
    fn refresh(&mut self) {
        if self.test || self.read.is_some_and(|t| t.elapsed() < Duration::from_millis(500)) {
            return;
        }
        self.read = Some(Instant::now());
        let snap = torrent::snapshot();
        if !self.cfg_loaded {
            let (h, p) = torrent::split_url_port(&snap.settings.url);
            self.host = h;
            self.port = p;
            self.user = snap.settings.user.clone();
            self.quota_gb = snap.settings.quota_gb;
            self.auto_resume = snap.settings.auto_resume;
            self.cfg_loaded = true;
        }
        self.snap = Some(snap);
    }

    fn stale(&mut self) {
        self.read = None;
    }

    fn poll_fetch(&mut self) -> (bool, Option<String>) {
        let Some((_, rx)) = &self.fetching else { return (false, None) };
        match rx.try_recv() {
            Ok(Ok(files)) => {
                let (t, _) = self.fetching.take().unwrap();
                let pre: HashSet<u32> = torrent::job_items(&t.hash).into_iter().map(|i| i.index).collect();
                self.tree = Some(FileTree::build(t, files, pre));
                (true, None)
            }
            Ok(Err(e)) => {
                self.fetching = None;
                (true, Some(e))
            }
            Err(TryRecvError::Disconnected) => {
                self.fetching = None;
                (true, None)
            }
            Err(TryRecvError::Empty) => (false, None),
        }
    }

    fn save_cfg(&mut self) {
        let pass_opt = if self.pass.is_empty() { None } else { Some(self.pass.as_str()) };
        let cur = self.snap.as_ref().map(|s| s.settings.clone()).unwrap_or_default();
        let next = Settings {
            url: torrent::join_url_port(&self.host, &self.port),
            user: self.user.clone(),
            quota_gb: self.quota_gb,
            drive_root: cur.drive_root,
            upload_threads: cur.upload_threads,
            auto_resume: self.auto_resume,
            resume_hash: cur.resume_hash,
        };
        torrent::save_settings(next, pass_opt);
        self.pass.clear();
        self.stale();
    }
}

pub fn draw(ui: &mut Ui, app: &mut App, logged_in: bool, a: Rect) {
    app.bk.torrent.refresh();
    let (changed, fetch_err) = app.bk.torrent.poll_fetch();
    if let Some(e) = fetch_err {
        app.toast.info(&tr(&e));
    }
    if changed {
        ui.s.needs_redraw = true;
    }

    if app.bk.torrent.tree.is_some() {
        draw_tree(ui, app, a);
        return;
    }

    let Some(s) = app.bk.torrent.snap.clone() else { return };

    // 1. Cartão superior: conexão WebUI do qBittorrent + cota local + switch auto-resume.
    let narrow = a.w < 920.0;
    let top_h = if narrow { 164.0 } else { 126.0 };
    draw_config_bar(ui, app, &s, rect(a.x, a.y, a.w, top_h), narrow);

    let mut body_y = a.y + top_h + 12.0;
    if !logged_in {
        let msg = "Entre na conta do Google para arquivar torrents no Drive.";
        let btn_w = 136.0;
        let bh = Ui::banner_h((a.w - btn_w - 10.0).max(160.0), "", msg).max(44.0);
        ui.banner(rect(a.x, body_y, (a.w - btn_w - 8.0).max(160.0), bh), "", msg, WARN);
        if ui.button_tone("bkt-go-acc", rect(a.right() - btn_w, body_y + (bh - 34.0) / 2.0, btn_w, 34.0), "Ir para Conta", WARN, true) {
            app.bk.tab = TAB_ACCOUNT;
            ui.s.needs_redraw = true;
        }
        body_y += bh + 12.0;
    }

    let body = rect(a.x, body_y, a.w, (a.bottom() - body_y).max(160.0));
    let lw = (body.w * 0.27).clamp(236.0, 274.0);
    draw_torrent_list(ui, &mut app.bk.torrent, &s, rect(body.x, body.y, lw, body.h));
    let r = rect(body.x + lw + 12.0, body.y, body.w - lw - 12.0, body.h);
    ui.card(r);
    draw_detail(ui, app, &s, logged_in, r);
}

fn draw_config_bar(ui: &mut Ui, app: &mut App, s: &Snapshot, a: Rect, narrow: bool) {
    ui.card(a);
    let d = &mut app.bk.torrent;
    let x = a.x + 16.0;
    let y1 = a.y + 12.0;
    let btn_w = 152.0;
    let port_w = 84.0;
    let gap = 8.0;
    let label = if s.qbt_busy { "Testando…" } else { "Testar conexão" };
    let conn_prism = s.qbt_version.is_none();

    if !narrow {
        let avail = a.w - 32.0 - btn_w - port_w - gap * 4.0;
        let host_w = (avail * 0.42).clamp(150.0, 240.0);
        let usr_w = (avail * 0.29).clamp(100.0, 170.0);
        let pwd_w = (avail - host_w - usr_w).max(100.0);
        ui.search("bkt-host", rect(x, y1, host_w, 34.0), &mut d.host, "http://127.0.0.1");
        ui.search("bkt-port", rect(x + host_w + gap, y1, port_w, 34.0), &mut d.port, "8080");
        ui.tip(rect(x + host_w + gap, y1, port_w, 34.0), "Porta da Web UI do qBittorrent (ex.: 8080 ou 8081).");
        ui.search("bkt-user", rect(x + host_w + port_w + gap * 2.0, y1, usr_w, 34.0), &mut d.user, "Usuário (opcional)");
        let pwd_ph = if s.has_pass { "Senha salva (trocar)" } else { "Senha (opcional)" };
        ui.search("bkt-pass", rect(x + host_w + port_w + usr_w + gap * 3.0, y1, pwd_w, 34.0), &mut d.pass, pwd_ph);
        let br = rect(a.right() - 16.0 - btn_w, y1, btn_w, 34.0);
        let hit = if conn_prism {
            ui.button_prism("bkt-conn", br, label, !s.qbt_busy)
        } else {
            ui.button_ex("bkt-conn", br, label, false, !s.qbt_busy)
        };
        if hit {
            d.save_cfg();
            torrent::refresh_qbt();
            ui.s.needs_redraw = true;
        }
    } else {
        let host_w = (a.w - 32.0 - btn_w - port_w - gap * 2.0).max(120.0);
        ui.search("bkt-host", rect(x, y1, host_w, 34.0), &mut d.host, "http://127.0.0.1");
        ui.search("bkt-port", rect(x + host_w + gap, y1, port_w, 34.0), &mut d.port, "8080");
        ui.tip(rect(x + host_w + gap, y1, port_w, 34.0), "Porta da Web UI do qBittorrent (ex.: 8080 ou 8081).");
        let br = rect(a.right() - 16.0 - btn_w, y1, btn_w, 34.0);
        let hit = if conn_prism {
            ui.button_prism("bkt-conn", br, label, !s.qbt_busy)
        } else {
            ui.button_ex("bkt-conn", br, label, false, !s.qbt_busy)
        };
        if hit {
            d.save_cfg();
            torrent::refresh_qbt();
            ui.s.needs_redraw = true;
        }
        let y_mid = y1 + 40.0;
        let half = ((a.w - 32.0 - gap) / 2.0).max(110.0);
        ui.search("bkt-user", rect(x, y_mid, half, 32.0), &mut d.user, "Usuário (opcional)");
        let pwd_ph = if s.has_pass { "Senha salva (trocar)" } else { "Senha (opcional)" };
        ui.search("bkt-pass", rect(x + half + gap, y_mid, half, 32.0), &mut d.pass, pwd_ph);
    }

    // Linha de cota + switch pílula auto-resume.
    let y2 = if narrow { y1 + 78.0 } else { y1 + 44.0 };
    ui.c.text(rect(x, y2, 108.0, 32.0), "Cota no disco:", 12.5, TEXT2, Align::Left, Weight::Regular);
    if ui.stepper("bkt-quota", rect(x + 110.0, y2, 146.0, 32.0), &mut d.quota_gb, (25, 2000), 25, " GB") {
        d.save_cfg();
    }
    ui.tip(rect(x, y2, 260.0, 32.0), "Limite máximo ocupado no seu HD enquanto o Prisma baixa, envia pro Drive e apaga.");

    let ax = x + 272.0;
    let aw = (a.right() - 16.0 - ax).max(180.0);
    if ui.switch("bkt-autoresume", rect(ax, y2, aw, 32.0), "Retomar sozinho se o PC reiniciar", &mut d.auto_resume) {
        d.save_cfg();
    }

    // Linha de status da conexão.
    let y3 = a.bottom() - 28.0;
    let (status_txt, status_col) = if s.auto_resuming {
        (tr("Retomando automaticamente (aguardando o qBittorrent abrir)…").into_owned(), ACCENT)
    } else if let Some(err) = &s.qbt_error {
        (tr(err).into_owned(), WARN)
    } else if let Some(ver) = &s.qbt_version {
        let n = s.torrents.len();
        (format!("{}: qBittorrent {ver} ({}) · {n} {}", tr("Conectado"), s.settings.url, tr(if n == 1 { "torrent" } else { "torrents" })), ACCENT)
    } else {
        (tr("Ative Opções → Web UI no qBittorrent, ajuste a porta se precisar e clique em Testar conexão.").into_owned(), MUTED)
    };
    let sr = rect(x, y3, a.w - 32.0, 20.0);
    ui.c.text_raw(sr, &status_txt, 12.0, status_col, Align::Left, Weight::Regular);
    ui.tip(sr, &status_txt);
}

struct ListRow {
    hash: String,
    name: String,
    size: u64,
    note: String,
    color: Color,
}

fn build_torrent_rows(s: &Snapshot) -> Vec<ListRow> {
    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    let job_map: HashMap<&str, &JobSummary> = s.jobs.iter().map(|j| (j.hash.as_str(), j)).collect();

    for t in &s.torrents {
        seen.insert(t.hash.clone());
        let (note, color) = row_badge(s, job_map.get(t.hash.as_str()).copied(), t.size);
        rows.push(ListRow { hash: t.hash.clone(), name: t.name.clone(), size: t.size, note, color });
    }
    for j in &s.jobs {
        if seen.insert(j.hash.clone()) {
            let (note, color) = row_badge(s, Some(j), j.total_bytes);
            rows.push(ListRow { hash: j.hash.clone(), name: j.name.clone(), size: j.total_bytes, note, color });
        }
    }
    rows
}

fn row_badge(s: &Snapshot, job: Option<&JobSummary>, total_size: u64) -> (String, Color) {
    let Some(j) = job else {
        return (format!("{} · {}", size_text(total_size), tr("Sem seleção")), MUTED);
    };
    let active = s.running && s.active_hash.as_deref() == Some(j.hash.as_str());
    if active && s.quota_wait_secs.is_some() {
        return (tr("Cota diária do Drive (750 GB)").into_owned(), WARN);
    }
    if active {
        return (format!("{} ({}/{})", tr("Em andamento"), j.done_files, j.total_files), ACCENT);
    }
    if j.total_files > 0 && j.done_files == j.total_files {
        return (format!("{} ({})", tr("Concluído"), size_text(j.done_bytes)), OK);
    }
    if j.failed > 0 {
        return (format!("{}/{} · {} {}", j.done_files, j.total_files, j.failed, tr("com erro")), WARN);
    }
    (format!("{}/{} · {}", j.done_files, j.total_files, size_text(j.total_bytes)), TEXT2)
}

fn draw_torrent_list(ui: &mut Ui, d: &mut State, s: &Snapshot, l: Rect) {
    ui.card(l);
    let rows = build_torrent_rows(s);
    if !rows.iter().any(|r| r.hash == d.sel_hash) {
        d.sel_hash = rows.first().map_or_else(String::new, |r| r.hash.clone());
    }
    let head = format!("{} ({})", tr("Torrents"), rows.len());
    ui.c.text_fit_raw(rect(l.x + 14.0, l.y + 10.0, l.w - 28.0, 20.0), &head, 12.0, MUTED, Align::Left, Weight::Semibold);

    let list = rect(l.x + 8.0, l.y + 34.0, l.w - 16.0, (l.h - 42.0).max(40.0));
    if rows.is_empty() {
        ui.c.text_wrap(
            rect(list.x + 8.0, list.y + 8.0, (list.w - 16.0).max(80.0), 90.0),
            "Nenhum torrent listado ainda. Adicione o torrent pausado no qBittorrent e clique em Testar conexão.",
            13.0,
            MUTED,
            Weight::Regular,
        );
        return;
    }
    ui.begin_scroll("bkt-list", list, rows.len() as f32 * 56.0);
    for (i, row) in rows.iter().enumerate() {
        let r = rect(list.x, list.y + i as f32 * 56.0, list.w, 52.0);
        let sel = d.sel_hash == row.hash;
        if sel {
            ui.c.round(r, 8.0, CARD2);
            ui.c.round_line(r, 8.0, ACCENT.alpha(0.38), 1.0);
            ui.c.round(rect(r.x + 2.0, r.y + 10.0, 3.0, r.h - 20.0), 1.5, ACCENT);
        } else if ui.is_hover(r) {
            ui.c.round(r, 8.0, CARD2);
            ui.c.round_line(r, 8.0, BORDER2.alpha(0.65), 1.0);
        }
        if ui.hit(&format!("bkt-t{}", i), r) {
            d.sel_hash = row.hash.clone();
            d.search.clear();
            d.filter = 0;
        }
        ui.c.text_fit_raw(rect(r.x + 12.0, r.y + 7.0, r.w - 24.0, 20.0), &row.name, 13.0, TEXT, Align::Left, if sel { Weight::Semibold } else { Weight::Regular });
        ui.c.text_fit_raw(rect(r.x + 12.0, r.y + 27.0, r.w - 24.0, 17.0), &row.note, 11.5, row.color, Align::Left, Weight::Regular);
        ui.tip(r, &format!("{} ({})", row.name, size_text(row.size)));
    }
    ui.end_scroll();
}

fn draw_detail(ui: &mut Ui, app: &mut App, s: &Snapshot, logged_in: bool, r: Rect) {
    let x = r.x + 18.0;
    let w = r.w - 36.0;
    let sel_hash = app.bk.torrent.sel_hash.clone();
    if sel_hash.is_empty() {
        ui.c.text_wrap(
            rect(x, r.y + 20.0, w, 90.0),
            "Conecte ao qBittorrent para escolher um torrent. Você poderá selecionar apenas as pastas ou arquivos que quer arquivar no Google Drive.",
            13.5,
            MUTED,
            Weight::Regular,
        );
        return;
    }

    let qbt_info = s.torrents.iter().find(|t| t.hash == sel_hash).cloned();
    let job = s.jobs.iter().find(|j| j.hash == sel_hash).cloned();
    let title = qbt_info.as_ref().map(|t| t.name.as_str()).or_else(|| job.as_ref().map(|j| j.name.as_str())).unwrap_or("");
    ui.c.text_fit_raw(rect(x, r.y + 14.0, w, 22.0), title, 15.0, TEXT, Align::Left, Weight::Semibold);
    let drive_sub = format!("{} › {title}", s.settings.drive_root);
    let sub_r = rect(x, r.y + 38.0, w, 18.0);
    ui.c.text_raw(sub_r, &drive_sub, 12.0, MUTED, Align::Left, Weight::Regular);
    ui.tip(sub_r, &drive_sub);

    let fetching = app.bk.torrent.fetching.is_some();
    let connected = s.qbt_version.is_some();

    let Some(j) = job else {
        let msg = "Este torrent ainda não tem arquivos selecionados. Escolha as pastas ou arquivos que deseja enviar — o Prisma baixa dentro da cota de disco, sobe cada arquivo pronto para o Drive e apaga do PC.";
        let mh = measure(msg, 13.5, Weight::Regular, Some(w.max(120.0))).1.ceil().max(40.0);
        ui.c.text_wrap(rect(x, r.y + 68.0, w, mh + 4.0), msg, 13.5, TEXT2, Weight::Regular);
        let can_pick = qbt_info.is_some() && !fetching;
        let lbl = if fetching { "Carregando arquivos…" } else { "Selecionar arquivos…" };
        let br = rect(x, r.y + 82.0 + mh, 204.0, 38.0);
        let hit = if connected {
            ui.button_prism("bkt-pick-new", br, lbl, can_pick)
        } else {
            ui.button_ex("bkt-pick-new", br, lbl, false, can_pick)
        };
        if hit {
            if let Some(t) = qbt_info {
                app.bk.torrent.fetching = Some((t.clone(), torrent::fetch_files(t.hash)));
                ui.s.needs_redraw = true;
            }
        }
        return;
    };

    // Progresso geral + uso da cota local.
    let active = s.running && s.active_hash.as_deref() == Some(j.hash.as_str());
    let pct = if j.total_bytes > 0 { (j.done_bytes as f32 / j.total_bytes as f32).clamp(0.0, 1.0) } else { 0.0 };
    let quota_bytes = (s.settings.quota_gb as u64) << 30;
    let disk_frac = if quota_bytes > 0 { (j.in_disk_bytes as f32 / quota_bytes as f32).clamp(0.0, 1.0) } else { 0.0 };

    let part1 = format!("{}/{} {} · {} / {}", j.done_files, j.total_files, tr("no Drive"), size_text(j.done_bytes), size_text(j.total_bytes));
    let mut part2 = format!("{}: {} / {}", tr("Em disco"), size_text(j.in_disk_bytes), size_text(quota_bytes));
    if active && s.upload_rate > 1024.0 && s.quota_wait_secs.is_none() {
        part2.push_str(&format!(" · {}", fmt_rate(s.upload_rate as u64)));
    }
    let full_stat = format!("{part1} · {part2}");
    let mut y = r.y + 62.0;
    if w >= 540.0 {
        let p2w = (measure_raw(&part2, 12.0, Weight::Regular) + 12.0).min(w * 0.52);
        ui.c.text_fit_raw(rect(x, y, (w - p2w - 10.0).max(120.0), 18.0), &part1, 12.5, TEXT2, Align::Left, Weight::Regular);
        ui.c.text_fit_raw(rect(x + w - p2w, y, p2w, 18.0), &part2, 12.0, TEXT2, Align::Right, Weight::Semibold);
        ui.tip(rect(x, y, w, 18.0), &full_stat);
        y += 22.0;
    } else {
        ui.c.text_raw(rect(x, y, w, 18.0), &part1, 12.5, TEXT2, Align::Left, Weight::Regular);
        ui.c.text_raw(rect(x, y + 18.0, w, 18.0), &part2, 12.0, MUTED, Align::Left, Weight::Regular);
        ui.tip(rect(x, y, w, 36.0), &full_stat);
        y += 40.0;
    }

    ui.progress_bar(rect(x, y, w, 8.0), pct, if j.done_files == j.total_files && j.total_files > 0 { OK } else { ACCENT });
    y += 14.0;

    // Barra da cota local.
    let q_lbl = tr(&format!("Uso da cota local ({:.0}%)", disk_frac * 100.0)).into_owned();
    let q_lw = (measure_raw(&q_lbl, 11.5, Weight::Regular) + 10.0).min(w * 0.55);
    ui.c.text_fit_raw(rect(x, y, q_lw, 16.0), &q_lbl, 11.5, MUTED, Align::Left, Weight::Regular);
    ui.progress_bar(rect(x + q_lw + 6.0, y + 5.0, (w - q_lw - 6.0).max(60.0), 5.0), disk_frac, if disk_frac > 0.85 { WARN } else { ACCENT });
    y += 22.0;

    // Banner de cota diária 750 GB / erro / upload ativo.
    if active {
        if let Some(secs) = s.quota_wait_secs {
            let mins = secs.div_ceil(60);
            let msg = tr(&format!("Limite diário do Drive (750 GB) atingido — retomando automaticamente em {mins} min.")).into_owned();
            let bh = Ui::banner_h(w, "", &msg);
            ui.banner(rect(x, y, w, bh), "", &msg, WARN);
            y += bh + 8.0;
        } else if !s.active_uploads.is_empty() {
            let cur = format!("{}: {}", tr("Enviando agora"), s.active_uploads.join(", "));
            ui.c.text_raw(rect(x, y, w, 18.0), &cur, 12.0, ACCENT, Align::Left, Weight::Regular);
            ui.tip(rect(x, y, w, 18.0), &cur);
            y += 22.0;
        }
    } else if let Some(err) = &s.last_error {
        if s.active_hash.as_deref() == Some(j.hash.as_str()) {
            let msg = tr(err).into_owned();
            let bh = Ui::banner_h(w, "", &msg);
            ui.banner(rect(x, y, w, bh), "", &msg, WARN);
            y += bh + 8.0;
        }
    }

    // Linha de ações com quebra responsiva.
    let gap = 8.0;
    let bh = 32.0;
    let mut bx = x;
    let mut by = y + 2.0;
    let mut place = |bw: f32| -> Rect {
        if bx > x && bx + bw > x + w {
            bx = x;
            by += bh + gap;
        }
        let out = rect(bx, by, bw, bh);
        bx += bw + gap;
        out
    };

    if active {
        let br = place(108.0);
        let hit = if connected {
            ui.button_prism("bkt-pause", br, "Pausar", true)
        } else {
            ui.button("bkt-pause", br, "Pausar", false)
        };
        if hit {
            torrent::pause_job();
            app.bk.torrent.stale();
        }
    } else {
        let can_start = logged_in && !s.running && !fetching && qbt_info.is_some() && j.done_files < j.total_files;
        let br = place(108.0);
        let hit = if connected {
            ui.button_prism("bkt-start", br, "Iniciar", can_start)
        } else {
            ui.button_ex("bkt-start", br, "Iniciar", false, can_start)
        };
        if hit {
            match torrent::start_job(&j.hash) {
                Ok(()) => app.bk.torrent.stale(),
                Err(e) => app.toast.info(&tr(&e)),
            }
        }
    }

    let can_pick = qbt_info.is_some() && !fetching && !active;
    let pick_lbl = if fetching { "Carregando…" } else { "Selecionar arquivos…" };
    if ui.button_ex("bkt-pick", place(168.0), pick_lbl, false, can_pick) {
        if let Some(t) = qbt_info {
            app.bk.torrent.fetching = Some((t.clone(), torrent::fetch_files(t.hash)));
            ui.s.needs_redraw = true;
        }
    }
    if j.failed > 0 {
        let lbl = format!("{} ({})", tr("Tentar falhas"), j.failed);
        let rw_btn = (measure_raw(&lbl, 13.5, Weight::Semibold) + 24.0).clamp(124.0, 168.0);
        if ui.button_tone("bkt-retry", place(rw_btn), &lbl, WARN, true) {
            torrent::retry_failed(&j.hash);
            app.bk.torrent.stale();
        }
    }
    if !active && ui.button_tone("bkt-del", place(102.0), "Remover", REC, true) {
        torrent::remove_job(&j.hash);
        app.bk.torrent.stale();
        ui.s.needs_redraw = true;
        return;
    }

    // 6 pílulas de filtro (`ui.pill_chip_raw`) + busca + lista virtual de arquivos.
    let ftop = by + bh + 12.0;
    let mut cx = x;
    let mut cy = ftop;
    let counts = [j.total_files, j.queued, j.downloading, j.uploading, j.done_files, j.failed];
    for (i, &(name, _, col)) in FILTERS.iter().enumerate() {
        let label = format!("{} ({})", tr(name), counts[i]);
        let cw = Ui::pill_chip_raw_w(&label);
        if cx > x && cx + cw > x + w {
            cx = x;
            cy += 34.0;
        }
        if ui.pill_chip_raw(&format!("bkt-flt{i}"), rect(cx, cy, cw.min(w), 28.0), &label, app.bk.torrent.filter == i, col) {
            app.bk.torrent.filter = i;
        }
        cx += cw + 6.0;
    }

    let sy = cy + 36.0;
    ui.search("bkt-search", rect(x, sy, w, 32.0), &mut app.bk.torrent.search, "Procurar arquivo…");

    // Atualiza cache de itens e índices filtrados apenas quando muda o job, geração, filtro ou busca.
    let key = (j.hash.clone(), s.gen);
    if !app.bk.torrent.test && app.bk.torrent.items_key != key {
        app.bk.torrent.items = torrent::job_items(&j.hash);
        app.bk.torrent.items_key = key;
    }

    let skey = (j.hash.clone(), s.gen, app.bk.torrent.filter, app.bk.torrent.search.clone());
    if app.bk.torrent.shown_key != skey {
        let q = app.bk.torrent.search.trim().to_lowercase();
        let want_state = FILTERS[app.bk.torrent.filter].1;
        app.bk.torrent.shown_idx = app
            .bk
            .torrent
            .items
            .iter()
            .enumerate()
            .filter(|(_, it)| want_state.is_none_or(|st| it.state == st) && (q.is_empty() || it.rel.to_lowercase().contains(&q)))
            .map(|(i, _)| i)
            .collect();
        app.bk.torrent.shown_key = skey;
    }

    let list_y = sy + 40.0;
    let list = rect(r.x + 10.0, list_y, r.w - 20.0, (r.bottom() - list_y - 8.0).max(56.0));
    if app.bk.torrent.shown_idx.is_empty() {
        ui.c.text_wrap(rect(x, list.y + 8.0, w, 36.0), "Nenhum arquivo neste filtro.", 13.0, MUTED, Weight::Regular);
        return;
    }
    ui.begin_rows("bkt-items", list, app.bk.torrent.shown_idx.len() as f32 * ROW);
    let first = (ui.scroll_y() / ROW).max(0.0) as usize;
    let visible = (list.h / ROW) as usize + 2;
    for (n, &idx) in app.bk.torrent.shown_idx.iter().enumerate().skip(first).take(visible) {
        let it = &app.bk.torrent.items[idx];
        let row = rect(list.x, list.y + n as f32 * ROW, list.w, ROW - 2.0);
        if ui.is_hover(row) {
            ui.c.round(row, 7.0, CARD2);
            ui.c.round_line(row, 7.0, BORDER2.alpha(0.55), 1.0);
        }
        let (st_txt, st_col) = match it.state {
            ItemState::Queued => ("Na fila", MUTED),
            ItemState::Downloading => ("Baixando", VIOLET),
            ItemState::Uploading => ("Enviando", ACCENT),
            ItemState::Done => ("No Drive", OK),
            ItemState::Failed => ("Erro", REC),
        };
        let pw = (measure(st_txt, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
        let name_w = (row.w - 10.0 - 84.0 - pw - 22.0).max(80.0);
        ui.c.text_raw(rect(row.x + 10.0, row.y, name_w, row.h), &it.rel, 12.5, TEXT2, Align::Left, Weight::Regular);
        ui.c.text_raw(rect(row.x + 10.0 + name_w, row.y, 84.0, row.h), &size_text(it.size), 11.5, MUTED, Align::Right, Weight::Regular);
        ui.badge(row.right() - pw - 8.0, row.y + (row.h - 20.0) / 2.0, 20.0, st_txt, st_col);
        if !it.error.is_empty() {
            ui.tip(row, &format!("{}\n{}", it.rel, it.error));
        } else {
            ui.tip(row, &it.rel);
        }
    }
    ui.end_scroll();
}

/// Modal obsidian de seleção de pastas/arquivos de um torrent (virtualizada para dezenas de milhares de itens).
fn draw_tree(ui: &mut Ui, app: &mut App, a: Rect) {
    ui.card(a);
    let x = a.x + 20.0;
    let w = a.w - 40.0;
    let mut action: Option<bool> = None; // Some(true) = salvar, Some(false) = cancelar

    {
        let Some(t) = &mut app.bk.torrent.tree else { return };
        ui.c.text_fit_raw(rect(x, a.y + 14.0, (w - 40.0).max(120.0), 22.0), &t.torrent.name, 15.0, TEXT, Align::Left, Weight::Semibold);
        let close_r = rect(a.right() - 48.0, a.y + 12.0, 28.0, 28.0);
        let close_hov = ui.is_hover(close_r);
        ui.c.round(close_r, 7.0, if close_hov { CARD2 } else { BG });
        ui.c.round_line(close_r, 7.0, if close_hov { BORDER2 } else { BORDER }, 1.0);
        ui.c.icon(close_r.x + 6.0, close_r.y + 6.0, 16.0, ICON_X, if close_hov { TEXT } else { MUTED });
        ui.tip(close_r, "Cancelar");
        if ui.hit_as("bkt-tree-x", close_r, "Cancelar", Role::Button, None) {
            action = Some(false);
        }

        let (sel_n, sel_b) = t.selected_stats();
        let sub = format!("{} / {} {} · {}", sel_n, t.files.len(), tr("arquivos selecionados"), size_text(sel_b));
        ui.c.text_fit_raw(rect(x, a.y + 40.0, w, 18.0), &sub, 12.5, ACCENT, Align::Left, Weight::Semibold);

        let prev_q = t.search.clone();
        ui.search("bkt-tree-q", rect(x, a.y + 66.0, (w - 248.0).max(150.0), 34.0), &mut t.search, "Filtrar arquivos do torrent…");
        if t.search != prev_q {
            t.dirty = true;
        }
        if ui.button("bkt-tree-all", rect(a.right() - 256.0, a.y + 66.0, 114.0, 34.0), "Marcar tudo", false) {
            t.select_all();
        }
        if ui.button("bkt-tree-none", rect(a.right() - 134.0, a.y + 66.0, 114.0, 34.0), "Limpar tudo", false) {
            t.clear_all();
        }
        if t.dirty {
            t.rebuild_rows();
        }

        let box_r = rect(x, a.y + 110.0, w, (a.h - 110.0 - 66.0).max(80.0));
        ui.c.round(box_r, 10.0, BG);
        ui.c.round_line(box_r, 10.0, BORDER, 1.0);

        let list = rect(box_r.x + 6.0, box_r.y + 6.0, box_r.w - 16.0, (box_r.h - 12.0).max(40.0));
        ui.begin_rows("bkt-tree-rows", list, t.rows.len() as f32 * TREE_ROW);
        let first = (ui.scroll_y() / TREE_ROW).max(0.0) as usize;
        let visible = (list.h / TREE_ROW) as usize + 2;
        let mut toggle_open: Option<String> = None;
        let mut toggle_dir: Option<String> = None;
        let mut toggle_file: Option<u32> = None;

        for (n, row_item) in t.rows.iter().enumerate().skip(first).take(visible) {
            let row = rect(list.x, list.y + n as f32 * TREE_ROW, list.w, TREE_ROW - 2.0);
            let hov = ui.is_hover(row);
            if hov {
                ui.c.round(row, 7.0, CARD2);
                ui.c.round_line(row, 7.0, BORDER.alpha(0.7), 1.0);
            }
            match row_item {
                TreeRow::Dir { depth, rel, name, count, bytes } => {
                    let ix = row.x + 8.0 + (*depth as f32 * STEP).min(row.w / 2.0);
                    let arrow = rect(ix, row.y + 5.0, 22.0, 22.0);
                    let opened = t.open.contains(rel);
                    ui.c.icon(arrow.x + 3.0, arrow.y + 3.0, 16.0, if opened { ICON_OPEN } else { ICON_SHUT }, if ui.is_hover(arrow) { ACCENT } else { MUTED });
                    if ui.hit_as(&format!("bkt-o{n}"), arrow, name, Role::Button, Some(opened)) {
                        toggle_open = Some(rel.clone());
                    }
                    let cbox = rect(ix + 24.0, row.y + 7.0, 18.0, 18.0);
                    let mk = t.dir_mark(rel);
                    draw_mark(ui, cbox, mk, hov);
                    if ui.hit_as(&format!("bkt-d{n}"), rect(ix + 22.0, row.y, (row.right() - (ix + 22.0)).max(24.0), row.h), name, Role::Check, Some(mk == Mark::On)) {
                        toggle_dir = Some(rel.clone());
                    }
                    ui.c.text_raw(rect(ix + 50.0, row.y, (row.right() - (ix + 50.0) - 160.0).max(40.0), row.h), name, 13.0, TEXT, Align::Left, Weight::Semibold);
                    let info = format!("{count} · {}", size_text(*bytes));
                    ui.c.text_raw(rect(row.right() - 156.0, row.y, 146.0, row.h), &info, 12.0, MUTED, Align::Right, Weight::Regular);
                }
                TreeRow::File { depth, file_pos } => {
                    let f = &t.files[*file_pos];
                    let ix = row.x + 8.0 + (*depth as f32 * STEP).min(row.w / 2.0) + 24.0;
                    let cbox = rect(ix, row.y + 7.0, 18.0, 18.0);
                    let on = t.selected.contains(&f.index);
                    draw_mark(ui, cbox, if on { Mark::On } else { Mark::Off }, hov);
                    let label = if t.search.trim().is_empty() {
                        f.name.rsplit_once('\\').map_or(f.name.as_str(), |(_, n)| n)
                    } else {
                        f.name.as_str()
                    };
                    if ui.hit_as(&format!("bkt-f{n}"), rect(ix - 2.0, row.y, (row.right() - ix).max(24.0), row.h), label, Role::Check, Some(on)) {
                        toggle_file = Some(f.index);
                    }
                    ui.c.text_raw(rect(ix + 26.0, row.y, (row.right() - (ix + 26.0) - 96.0).max(40.0), row.h), label, 12.5, if on { TEXT } else { TEXT2 }, Align::Left, Weight::Regular);
                    ui.c.text_raw(rect(row.right() - 92.0, row.y, 82.0, row.h), &size_text(f.size), 12.0, MUTED, Align::Right, Weight::Regular);
                }
            }
        }
        ui.end_scroll();

        if let Some(rel) = toggle_open {
            if !t.open.remove(&rel) {
                t.open.insert(rel);
            }
            t.dirty = true;
            ui.s.needs_redraw = true;
        }
        if let Some(rel) = toggle_dir {
            t.toggle_dir(&rel);
            ui.s.needs_redraw = true;
        }
        if let Some(idx) = toggle_file {
            let want = !t.selected.contains(&idx);
            t.set_file_selected(idx, want);
            ui.s.needs_redraw = true;
        }

        let by = a.bottom() - 50.0;
        ui.c.line(x, by - 9.0, a.right() - 20.0, by - 9.0, LINE, 1.0);
        if ui.button("bkt-tree-cancel", rect(a.right() - 322.0, by, 118.0, 36.0), "Cancelar", false) {
            action = Some(false);
        }
        if ui.button_prism("bkt-tree-ok", rect(a.right() - 196.0, by, 176.0, 36.0), "Salvar seleção", sel_n > 0) {
            action = Some(true);
        }
    }

    if let Some(save) = action {
        if save {
            if let Some(t) = app.bk.torrent.tree.take() {
                match torrent::configure_job(t.torrent, &t.files, &t.selected) {
                    Ok(()) => {
                        app.bk.torrent.stale();
                        app.toast.info("Seleção salva — clique em Iniciar para começar.");
                    }
                    Err(e) => {
                        app.toast.info(&e);
                    }
                }
            }
        } else {
            app.bk.torrent.tree = None;
        }
        ui.s.needs_redraw = true;
    }
}

fn draw_mark(ui: &mut Ui, r: Rect, m: Mark, hover: bool) {
    match m {
        Mark::On => {
            ui.c.round(r, 5.0, ACCENT);
            ui.c.icon(r.x, r.y, r.w, &[&[(6.0, 12.5), (10.0, 16.5), (18.0, 7.5)]], ON_ACCENT);
        }
        Mark::Part => {
            ui.c.round(r, 5.0, ACCENT);
            ui.c.icon(r.x, r.y, r.w, &[&[(7.0, 12.0), (17.0, 12.0)]], ON_ACCENT);
        }
        Mark::Off => {
            ui.c.round(r, 5.0, BG);
            ui.c.round_line(r, 5.0, if hover { ACCENT.alpha(0.75) } else { BORDER2 }, 1.2);
        }
    }
}

/// Estado fictício para `--test-page=backup-torrent` e `backup-torrent-tree`.
#[cfg(debug_assertions)]
pub fn test_fill(d: &mut State, page: &str) {
    if !page.starts_with("backup-torrent") {
        return;
    }
    d.test = true;
    d.cfg_loaded = true;
    d.host = "http://127.0.0.1".into();
    d.port = "8081".into();
    d.user = "admin".into();
    d.quota_gb = 100;
    d.auto_resume = true;
    let t1 = TorrentInfo {
        hash: "a1b2c3".into(),
        name: "Biblioteca Retro Completa (PS1 / PS2 / GameCube / Saturn)".into(),
        save_path: r"D:\Torrents".into(),
        size: 14_800_000_000_000,
        state: "downloading".into(),
        progress: 0.04,
        dlspeed: 28_500_000,
    };
    let t2 = TorrentInfo {
        hash: "d4e5f6".into(),
        name: "Documentarios 4K Remux".into(),
        save_path: r"D:\Torrents".into(),
        size: 1_240_000_000_000,
        state: "stoppedDL".into(),
        progress: 0.0,
        dlspeed: 0,
    };
    let items = vec![
        JobItem { index: 0, rel: "PS1\\Castlevania - Symphony of the Night (USA).chd".into(), size: 420_000_000, state: ItemState::Done, drive_id: "id1".into(), error: String::new() },
        JobItem { index: 1, rel: "PS1\\Final Fantasy VII (USA) (Disc 1).chd".into(), size: 510_000_000, state: ItemState::Done, drive_id: "id2".into(), error: String::new() },
        JobItem { index: 2, rel: "PS2\\Shadow of the Colossus (USA).iso".into(), size: 2_850_000_000, state: ItemState::Uploading, drive_id: String::new(), error: String::new() },
        JobItem { index: 3, rel: "PS2\\God of War II (USA).iso".into(), size: 4_620_000_000, state: ItemState::Downloading, drive_id: String::new(), error: String::new() },
        JobItem { index: 4, rel: "GameCube\\Metroid Prime (USA).rvz".into(), size: 1_380_000_000, state: ItemState::Queued, drive_id: String::new(), error: String::new() },
        JobItem { index: 5, rel: "Saturn\\Panzer Dragoon Saga (USA) (Disc 1).chd".into(), size: 490_000_000, state: ItemState::Failed, drive_id: String::new(), error: "conexão interrompida".into() },
    ];
    let summary = JobSummary {
        hash: "a1b2c3".into(),
        name: t1.name.clone(),
        total_files: 2_480,
        total_bytes: 9_800_000_000_000,
        done_files: 312,
        done_bytes: 1_180_000_000_000,
        queued: 2_142,
        downloading: 22,
        uploading: 2,
        failed: 2,
        in_disk_bytes: 68_400_000_000,
    };
    d.sel_hash = "a1b2c3".into();
    d.items = items;
    d.items_key = ("a1b2c3".into(), 1);
    d.snap = Some(Snapshot {
        settings: Settings { url: "http://127.0.0.1:8081".into(), user: d.user.clone(), quota_gb: 100, auto_resume: true, ..Default::default() },
        has_pass: true,
        qbt_version: Some("v5.0.3".into()),
        qbt_error: None,
        qbt_busy: false,
        torrents: vec![t1.clone(), t2],
        jobs: vec![summary],
        active_hash: Some("a1b2c3".into()),
        running: true,
        auto_resuming: false,
        quota_wait_secs: None,
        last_error: None,
        upload_rate: 44_200_000.0,
        active_uploads: vec!["PS2\\Shadow of the Colossus (USA).iso".into()],
        gen: 1,
    });
    if page == "backup-torrent-tree" {
        let files = vec![
            TorrentFile { index: 0, name: "PS1\\Castlevania - Symphony of the Night.chd".into(), size: 420_000_000, progress: 0.0, priority: 0 },
            TorrentFile { index: 1, name: "PS1\\Final Fantasy VII (Disc 1).chd".into(), size: 510_000_000, progress: 0.0, priority: 0 },
            TorrentFile { index: 2, name: "PS2\\Shadow of the Colossus.iso".into(), size: 2_850_000_000, progress: 0.0, priority: 0 },
            TorrentFile { index: 3, name: "GameCube\\Metroid Prime.rvz".into(), size: 1_380_000_000, progress: 0.0, priority: 0 },
            TorrentFile { index: 4, name: "Xbox 360\\Halo 3.iso".into(), size: 6_800_000_000, progress: 0.0, priority: 0 },
        ];
        // Abre PS1 com apenas 1 de 2 arquivos marcados para verificar visualmente `ICON_OPEN`, filhos e `Mark::Part`.
        let mut tree = FileTree::build(t1, files, HashSet::from([0, 2]));
        tree.open.insert("PS1".into());
        tree.rebuild_rows();
        d.tree = Some(tree);
    }
}

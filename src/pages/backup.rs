//! Backup: envia as pastas escolhidas para o Google Drive. O motor é `crate::backup`, nas threads dele;
//! a página só mostra o estado e pede mudanças.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use super::backup_drivefs;
use super::backup_saves;
use super::backup_torrent;
use super::backup_tree::{self, Tree};
use super::*;
use crate::backup::snapshots::{RestoreSummary, SnapshotMeta};
use crate::backup::stream::StreamStatus;
use crate::backup::{
    self, join, unit_remote_parent_and_base, AuditReport, CompressRule, CompressUpdateMode,
    CompressedUnitState, ExtractOutcome, Folder, FolderView, Item, Rules, Schedule, Sim, Skipped,
    Snapshot, SpeedTestSnapshot, Status, DEFAULT_EXCL,
};
use crate::i18n::tr;
use crate::paste::size_text;
use crate::sys::copylist;

/// O que a janela de escolher traz (WPARAM de `WM_PICK_BACKUP`).
pub const PICK_FOLDER: usize = 0;
pub const PICK_CLIENT: usize = 1;
/// A pasta para onde baixar um slot de save.
pub const PICK_SAVE_DEST: usize = 2;
pub const PICK_FILE: usize = 3;
/// Pasta local para montar o Prisma Drive (cfapi streaming sob demanda).
pub const PICK_STREAM_DIR: usize = 4;
/// Pasta de destino para restaurar um snapshot temporal (sem sobrescrever o vivo).
pub const PICK_SNAPSHOT_DEST: usize = 5;
/// Pasta onde exportar a chave de recuperação do cofre E2EE.
pub const PICK_RECOVERY_DIR: usize = 6;
/// Arquivo `.txt` de chave de recuperação do cofre E2EE para importar.
pub const PICK_RECOVERY_FILE: usize = 7;
/// Pasta de destino para extrair uma unidade compactada `.tar.lz4`.
pub const PICK_COMPRESSED_RESTORE: usize = 8;

const TAB_SAVES: usize = 2;
const TAB_DRIVEFS: usize = 3;
const TAB_TORRENT: usize = 4;
pub(super) const TAB_ACCOUNT: usize = 5;

const DAYS: [&str; 7] = ["Dom", "Seg", "Ter", "Qua", "Qui", "Sex", "Sáb"];
const KINDS: [&str; 6] = ["Sempre que tiver algo novo", "A cada algumas horas", "Todo dia", "Dias da semana", "Todo mês", "Só quando eu mandar"];
/// Filtros da lista; o primeiro é o total.
const FILTERS: [(&str, Option<Status>); 5] = [
    ("Todos", None),
    ("No PC e no Drive", Some(Status::Both)),
    ("Só no PC", Some(Status::LocalOnly)),
    ("Só no Drive", Some(Status::RemoteOnly)),
    ("Pendente", Some(Status::Pending)),
];
const CHUNKS: [u64; 7] = [4, 8, 16, 32, 64, 128, 256];
const ROW: f32 = 34.0;

thread_local! {
    /// Altura medida da aba Regras e agenda no quadro anterior.
    static RULES_H: Cell<f32> = const { Cell::new(780.0) };
    /// Altura medida da coluna esquerda da aba Conta no quadro anterior.
    static ACC_LEFT_H: Cell<f32> = const { Cell::new(640.0) };
}

/// Do que a lista guardada foi feita: mudou, pede outra ao motor.
#[derive(PartialEq)]
struct ListKey {
    id: u32,
    filter: usize,
    search: String,
    counts: [usize; 4],
    view_gen: u64,
    last: Option<SystemTime>,
}

/// A lista do que vai para a lixeira, antes do Sim: de uma regra que vai ser ligada, ou da rodada parada.
struct Removal {
    id: u32,
    /// Some: as regras a ligar (a simulação chega por `rx`). None: a rodada parada no limite (`Data::waiting`).
    rules: Option<Rules>,
    rx: Option<Receiver<Sim>>,
    sim: Option<Sim>,
}

/// O que acabou de ser desmarcado e já está no Drive: falta o Sim ou Não.
struct Purge {
    id: u32,
    rels: Vec<String>,
    files: u64,
    bytes: u64,
}

/// O que a página guarda entre um quadro e outro.
#[derive(Default)]
pub struct Data {
    pub(super) tab: usize,
    /// Id da pasta escolhida (0: nenhuma).
    sel: u32,
    snap: Option<Snapshot>,
    folders: Vec<Folder>,
    read: Option<Instant>,
    filter: usize,
    search: String,
    pattern: String,
    items: Vec<Item>,
    key: Option<ListKey>,
    /// A árvore de seleção aberta; enquanto houver, ela é a página.
    tree: Option<Tree>,
    /// A lista do que sai; também toma a página.
    removal: Option<Removal>,
    purge: Option<Purge>,
    /// Limite de apagar por rodada: arquivos e % da pasta.
    limit: (u32, u8),
    /// Perguntar ao passar do limite.
    ask_limit: bool,
    /// Pastas paradas no limite, com o que sairia.
    waiting: Vec<(u32, Sim)>,
    /// Foto de teste: estado inventado, sem tocar no motor nem no Gerenciador de Credenciais.
    test: bool,
    /// Resultado do teste de velocidade de upload.
    speedtest: Option<SpeedTestSnapshot>,
    /// Auditoria zero-download no Drive (por pasta selecionada).
    audit_rx: Option<Receiver<AuditReport>>,
    audit_report: Option<AuditReport>,
    /// Painel de snapshots temporais da pasta selecionada.
    show_snapshots: bool,
    snapshots_cache: Vec<SnapshotMeta>,
    snapshots_folder: u32,
    pending_snapshot_restore: Option<PathBuf>,
    snapshot_restore_rx: Option<Receiver<Result<RestoreSummary, String>>>,
    /// Unidades compactadas `.tar.lz4` restauráveis da pasta selecionada.
    compressed_units: Vec<CompressedUnitState>,
    compressed_units_folder: u32,
    pending_compressed_restore: Option<(u32, String)>,
    compressed_restore_rx: Option<Receiver<Result<ExtractOutcome, String>>>,
    /// Estado do Prisma Drive (cfapi streaming) e chave do cofre E2EE.
    stream_status: StreamStatus,
    stream_op_rx: Option<Receiver<Result<String, String>>>,
    vault_has_key: bool,
    /// A aba Saves.
    pub(super) saves: backup_saves::State,
    /// A aba App do Drive (`DriveFS`).
    pub(super) dfs: backup_drivefs::State,
    /// A aba Torrent → Drive.
    pub(super) torrent: backup_torrent::State,
}

impl Data {
    /// Relê o motor no máximo duas vezes por segundo: contar os arquivos de cada pasta custa.
    fn refresh(&mut self) {
        if self.test || self.read.is_some_and(|t| t.elapsed() < Duration::from_millis(500)) {
            return;
        }
        self.read = Some(Instant::now());
        self.snap = Some(backup::snapshot());
        self.folders = backup::folders();
        self.limit = backup::delete_limit();
        self.ask_limit = backup::delete_ask();
        self.waiting = self.folders.iter().filter_map(|f| Some((f.id, backup::waiting(f.id)?))).collect();
        self.speedtest = Some(backup::speed_test_snapshot());
        self.stream_status = backup::stream::status();
        self.vault_has_key = backup::crypto::has_vault_key();
        if self.sel != 0 {
            self.compressed_units = backup::list_compressed_units(self.sel);
            self.compressed_units_folder = self.sel;
        } else {
            self.compressed_units.clear();
            self.compressed_units_folder = 0;
        }
        self.saves.refresh();
    }

    /// Quantos arquivos a pasta tem esperando o Sim para apagar.
    fn held(&self, id: u32) -> Option<usize> {
        self.waiting.iter().find(|w| w.0 == id).map(|w| w.1.trash_drive.len() + w.1.trash_pc.len())
    }

    /// Depois de mudar algo no motor: o próximo quadro relê.
    fn stale(&mut self) {
        self.read = None;
    }
}

/// Ao entrar na página.
pub fn enter(app: &mut App) {
    let d = &mut app.bk;
    d.stale();
    d.saves.stale();
    d.key = None;
    d.refresh();
    // Sem conta ainda, começa por onde se resolve isso.
    if d.snap.as_ref().is_some_and(|s| !s.logged_in) {
        d.tab = TAB_ACCOUNT;
    }
}

/// O que veio da janela de escolher.
pub fn picked(app: &mut App, kind: usize, path: &str) {
    if kind == PICK_SAVE_DEST {
        backup_saves::picked(app, path);
        return;
    }
    if kind == PICK_STREAM_DIR {
        let dir = PathBuf::from(path);
        let (tx, rx) = channel();
        let _ = std::thread::Builder::new().name("prisma-drive-en".into()).spawn(move || {
            let msg = backup::stream::enable(dir).map(|()| "Prisma Drive ativado e pronto no Explorador.".to_string());
            let _ = tx.send(msg);
        });
        app.bk.stream_op_rx = Some(rx);
        app.toast.info("Ativando Prisma Drive…");
        app.bk.stale();
        return;
    }
    if kind == PICK_SNAPSHOT_DEST {
        if let Some(snap_path) = app.bk.pending_snapshot_restore.take() {
            let dest = PathBuf::from(path);
            let (tx, rx) = channel();
            let _ = std::thread::Builder::new().name("backup-snap-restore".into()).spawn(move || {
                let _ = tx.send(backup::restore_snapshot(snap_path, dest));
            });
            app.bk.snapshot_restore_rx = Some(rx);
            app.toast.info("Restaurando versão na pasta escolhida…");
        }
        app.bk.stale();
        return;
    }
    if kind == PICK_COMPRESSED_RESTORE {
        if let Some((fid, unit_rel)) = app.bk.pending_compressed_restore.take() {
            let dest = PathBuf::from(path);
            let (tx, rx) = channel();
            let _ = std::thread::Builder::new().name("backup-lz4-restore".into()).spawn(move || {
                let _ = tx.send(backup::restore_compressed_unit(fid, &unit_rel, dest));
            });
            app.bk.compressed_restore_rx = Some(rx);
            app.toast.info("Restaurando .tar.lz4 na pasta escolhida…");
        }
        app.bk.stale();
        return;
    }
    if kind == PICK_RECOVERY_DIR {
        match backup::crypto::export_recovery_key(Path::new(path)) {
            Ok(p) => app.toast.info(&format!("{} {}", tr("Chave salva em"), p.display())),
            Err(e) => app.toast.info(&e),
        }
        app.bk.stale();
        return;
    }
    if kind == PICK_RECOVERY_FILE {
        match backup::crypto::import_recovery_key(Path::new(path)) {
            Ok(_) => {
                app.bk.vault_has_key = true;
                app.toast.info("Chave de recuperação importada no Cofre do Windows");
            }
            Err(e) => app.toast.info(&e),
        }
        app.bk.stale();
        return;
    }
    let path = Path::new(path);
    if kind == PICK_CLIENT {
        match backup::import_client(path) {
            Ok(()) => app.toast.info("Cliente importado"),
            Err(why) => app.toast.info(why),
        }
    } else if let Some(hit) = backup::folders().into_iter().find(|f| backup::same_or_inside(&f.root, path)) {
        // A mesma recusa de `backup::add`, antes de a pessoa escolher na árvore à toa.
        app.toast.info(if hit.is_file {
            "já existe um arquivo dessa pasta no backup"
        } else {
            "essa pasta já está no backup, ou dentro de outra que está"
        });
    } else {
        let excl = DEFAULT_EXCL.iter().map(|s| s.to_string()).collect();
        app.bk.tree = Some(Tree::new(None, path.to_path_buf(), excl, Vec::new()));
    }
    app.bk.stale();
}

/// Arquivos escolhidos dentro do Prisma (`Adicionar arquivo`).
pub fn picked_files(app: &mut App, paths: &[String]) {
    let mut last_id = None;
    let mut first_err = None;
    for p in paths {
        match backup::add_file(Path::new(p)) {
            Ok(id) => last_id = Some(id),
            Err(why) => {
                first_err.get_or_insert(why);
            }
        }
    }
    if let Some(id) = last_id {
        app.bk.sel = id;
        app.bk.tree = None;
        app.bk.removal = None;
        app.bk.tab = 0;
        if let Some(why) = first_err {
            app.toast.info(why);
        } else if !backup::logged_in() {
            app.toast.info("Arquivo adicionado ao backup. Entre na conta do Google para enviar.");
        }
    } else if let Some(why) = first_err {
        app.toast.info(why);
    }
    app.bk.stale();
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum ExplorerHit {
    RunFile(u32),
    RunFolder(u32),
    ConflictFile(u32),
    None,
}

fn classify_explorer(folders: &[Folder], path: &Path, is_dir: bool) -> ExplorerHit {
    for f in folders {
        if backup::inside_path(path, &f.root) {
            return if f.is_file { ExplorerHit::RunFile(f.id) } else { ExplorerHit::RunFolder(f.id) };
        }
        if is_dir && f.is_file && backup::inside_path(&f.root, path) {
            return ExplorerHit::ConflictFile(f.id);
        }
    }
    ExplorerHit::None
}

/// Chamado pelo menu do botão direito do Explorer ("Subir para o Drive") em arquivo ou pasta.
pub fn open_from_explorer(app: &mut App, raw: &str) {
    app.bk.tree = None;
    app.bk.removal = None;
    app.bk.tab = 0;
    let path = Path::new(raw);
    match classify_explorer(&backup::folders(), path, path.is_dir()) {
        ExplorerHit::RunFile(id) => {
            app.bk.sel = id;
            backup::run_folder(id);
            app.toast.info("Este arquivo já está no backup — enviando agora");
        }
        ExplorerHit::RunFolder(id) => {
            app.bk.sel = id;
            backup::run_folder(id);
            app.toast.info("Este item já está no backup — conferindo agora");
        }
        ExplorerHit::ConflictFile(id) => {
            app.bk.sel = id;
            app.toast.info("Já existe um arquivo dessa pasta no backup");
        }
        ExplorerHit::None if path.is_file() => match backup::add_file(path) {
            Ok(id) => {
                app.bk.sel = id;
                app.toast.info(if backup::logged_in() {
                    "Arquivo adicionado ao backup — enviando para o Drive"
                } else {
                    "Arquivo adicionado ao backup. Entre na conta do Google para enviar."
                });
            }
            Err(why) => app.toast.info(why),
        },
        ExplorerHit::None => match backup::add(path) {
            Ok(id) => {
                app.bk.sel = id;
                app.toast.info(if backup::logged_in() {
                    "Pasta adicionada ao backup — enviando para o Drive"
                } else {
                    "Pasta adicionada ao backup. Entre na conta do Google para enviar."
                });
            }
            Err(why) => app.toast.info(why),
        },
    }
    app.bk.stale();
}

/// Grava o que a árvore deixou marcado; pasta nova entra no backup agora.
fn confirm(app: &mut App) {
    let Some(t) = &app.bk.tree else { return };
    let (t_id, t_root, t_excl, mut t_compress) = (
        t.id,
        t.root.clone(),
        t.excl.clone(),
        t.compress_rules.clone(),
    );
    t_compress.retain(|r| {
        r.rel.is_empty() || backup_tree::mark(&t_excl, &r.rel) != backup_tree::Mark::Off
    });
    match t_id {
        None => match backup::add_with_full(&t_root, t_excl, t_compress) {
            Ok(id) => {
                app.bk.sel = id;
                app.bk.tab = 1;
                app.toast.info("Pasta adicionada. Ajuste as regras e clique em “Só esta pasta” ou “Fazer agora” quando quiser enviar.");
            }
            Err(why) => {
                app.toast.info(why);
                return;
            }
        },
        Some(id) => {
            if let Some(f) = backup::folders().into_iter().find(|f| f.id == id) {
                if f.excl != t_excl {
                    let rels = backup_tree::newly_out(&f.excl, &t_excl);
                    // A exclusão primeiro: a rodada que apaga já não envia de novo.
                    backup::set_excl(id, t_excl);
                    let (files, bytes) = backup::remote_under(id, &rels);
                    app.bk.purge = (files > 0).then_some(Purge { id, rels, files, bytes });
                }
                if f.compress_rules != t_compress {
                    backup::set_compress_rules(id, t_compress);
                }
            }
        }
    }
    app.bk.tree = None;
}

/// Ligar uma regra de apagar: primeiro a lista do que sairia, calculada fora da thread da tela.
fn simulate(d: &mut Data, id: u32, rules: Rules) {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let _ = tx.send(backup::simulate(id, rules));
    });
    d.removal = Some(Removal { id, rules: Some(rules), rx: Some(rx), sim: None });
}

/// A lista do que vai para a lixeira, com o Sim de quem decide.
fn removal(ui: &mut Ui, app: &mut App, a: Rect) {
    let d = &mut app.bk;
    let Some(m) = &mut d.removal else { return };
    if let Some(rx) = &m.rx {
        match rx.try_recv() {
            Ok(s) => (m.sim, m.rx) = (Some(s), None),
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => m.rx = None,
        }
        ui.s.needs_redraw = true;
    }
    let (id, rules, busy) = (m.id, m.rules, m.rx.is_some());
    // A rodada parada vem sempre do motor: o Sim vale para a lista que está na tela.
    let sim = match rules {
        Some(_) => m.sim.as_ref(),
        None => d.waiting.iter().find(|w| w.0 == id).map(|w| &w.1),
    };
    let folder = d.snap.as_ref().and_then(|s| s.folders.iter().find(|f| f.id == id));
    let (Some(folder), true) = (folder, rules.is_some() || sim.is_some()) else {
        d.removal = None;
        ui.s.needs_redraw = true;
        return;
    };

    ui.card(a);
    let x = a.x + 20.0;
    let w = a.w - 40.0;
    let asks = d.ask_limit && d.limit != (0, 0);
    let (title, badge_lbl, badge_col, why) = if rules.is_some() {
        let why = if asks {
            "Com a regra ligada, a próxima rodada manda isto para a lixeira. Acima do limite por rodada, o Prisma ainda pergunta antes."
        } else {
            "Com a regra ligada, a próxima rodada manda isto para a lixeira sem perguntar de novo: não há limite por rodada."
        };
        ("Antes de ligar a regra", "Simulação", ACCENT, why)
    } else {
        (
            "Apagar parou no limite da rodada",
            "Limite atingido",
            WARN,
            "Nada foi apagado. “Não apagar” deixa estes arquivos onde estão e não pergunta de novo sobre eles.",
        )
    };

    let tw = measure(title, 15.0, Weight::Semibold, None).0;
    ui.title(rect(x, a.y + 14.0, (w - 140.0).max(120.0), 22.0), title);
    ui.badge(x + tw.min(w - 150.0) + 10.0, a.y + 14.0, 22.0, badge_lbl, badge_col);
    ui.c.text_raw(rect(x, a.y + 40.0, w, 19.0), &folder.root.display().to_string(), 12.5, TEXT2, Align::Left, Weight::Regular);

    let bh = Ui::banner_h(w, "", why);
    ui.banner(rect(x, a.y + 64.0, w, bh), "", why, badge_col);

    let box_y = a.y + 74.0 + bh;
    let box_r = rect(x, box_y, w, (a.bottom() - box_y - 68.0).max(90.0));
    ui.c.round(box_r, 10.0, BG);
    ui.c.round_line(box_r, 10.0, BORDER, 1.0);

    let list = rect(box_r.x + 6.0, box_r.y + 6.0, box_r.w - 16.0, (box_r.h - 12.0).max(40.0));
    let empty: [Vec<String>; 2] = Default::default();
    let (drive, pc) = sim.map_or((&empty[0], &empty[1]), |s| (&s.trash_drive, &s.trash_pc));
    let note = if folder.absent {
        Some(if folder.is_file {
            "O arquivo ou o disco não está aqui. Nada é feito com ele até voltar."
        } else {
            "A pasta ou o disco não está aqui. Nada é feito com ela até voltar."
        })
    } else if busy {
        Some("Simulando…")
    } else if sim.is_none() {
        Some("Não deu para simular.")
    } else if drive.is_empty() && pc.is_empty() {
        Some("Nada sairia agora. A regra passa a valer nas próximas rodadas.")
    } else {
        None
    };
    if let Some(note) = note {
        ui.c.text_wrap(rect(list.x + 10.0, list.y + 10.0, (list.w - 20.0).max(80.0), 60.0), note, 13.5, MUTED, Weight::Regular);
    }
    let groups = [
        (format!("Para a lixeira do Drive: {}", drive.len()), drive),
        (format!("Para a Lixeira do Windows: {}", pc.len()), pc),
    ];
    let total: usize = groups.iter().filter(|g| !g.1.is_empty()).map(|g| g.1.len() + 1).sum();
    ui.begin_rows("bk-removal", list, total as f32 * ROW);
    let first = (ui.scroll_y() / ROW).max(0.0) as usize;
    let shown = (list.h / ROW) as usize + 2;
    let rows = groups
        .iter()
        .filter(|g| !g.1.is_empty())
        .flat_map(|(head, files)| std::iter::once((true, head)).chain(files.iter().map(|f| (false, f))));
    for (n, (head, text)) in rows.enumerate().skip(first).take(shown) {
        let row = rect(list.x, list.y + n as f32 * ROW, list.w, ROW - 2.0);
        if head {
            ui.c.text(rect(row.x + 10.0, row.y, row.w - 20.0, row.h), text, 13.0, TEXT, Align::Left, Weight::Semibold);
        } else {
            if ui.is_hover(row) {
                ui.c.round(row, 6.0, CARD2);
            }
            ui.c.text_raw(rect(row.x + 24.0, row.y, (row.w - 32.0).max(40.0), row.h), text, 12.5, TEXT2, Align::Left, Weight::Regular);
            ui.tip(row, text);
        }
    }
    ui.end_scroll();

    let by = a.bottom() - 52.0;
    ui.c.line(x, by - 10.0, a.right() - 20.0, by - 10.0, LINE, 1.0);
    let ready = sim.is_some() && !folder.absent;
    // Some(true): sim. Some(false): "Não apagar". `close` sai sem decidir.
    let (mut answer, mut close) = (None, false);
    if let Some(ru) = rules {
        if ui.button_tone("bk-rm-ok", rect(a.right() - 200.0, by, 180.0, 38.0), "Ligar a regra", WARN, ready) {
            backup::set_rules(id, ru);
            close = true;
        }
        close |= ui.button("bk-rm-back", rect(a.right() - 332.0, by, 124.0, 38.0), "Cancelar", false);
    } else {
        if ui.button_tone("bk-rm-yes", rect(a.right() - 152.0, by, 132.0, 38.0), "Apagar", WARN, ready) {
            answer = Some(true);
        }
        if ui.button_ex("bk-rm-no", rect(a.right() - 294.0, by, 134.0, 38.0), "Não apagar", false, ready) {
            answer = Some(false);
        }
        close |= ui.button("bk-rm-back", rect(a.right() - 422.0, by, 120.0, 38.0), "Voltar", false);
    }
    if let Some(yes) = answer {
        backup::confirm_deletes(id, yes);
        close = true;
    }
    if close {
        d.removal = None;
        d.stale();
        ui.s.needs_redraw = true;
    }
}

pub(super) fn pick(app: &App, kind: usize) {
    unsafe {
        let _ = PostMessageW(Some(app.hub), crate::app::WM_PICK_BACKUP, WPARAM(kind), LPARAM(0));
    }
}

/// Data e hora de um horário em minutos locais.
pub(super) fn date(t: i64) -> String {
    let (y, m, d, h, mi) = copylist::civil(t);
    if crate::i18n::is_english() {
        format!("{y}-{m:02}-{d:02} {h:02}:{mi:02}")
    } else {
        format!("{d:02}/{m:02}/{y} {h:02}:{mi:02}")
    }
}

/// `t` do relógio do sistema em minutos locais.
pub(super) fn local(t: SystemTime) -> i64 {
    // Em minutos cheios dos dois lados: a hora mostrada não anda conforme os segundos de agora.
    let min = |t: SystemTime| (t.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() / 60) as i64;
    copylist::now() - (min(SystemTime::now()) - min(t))
}

fn left(secs: u64) -> String {
    if secs >= 3600 {
        format!("Faltam {} h {} min", secs / 3600, secs / 60 % 60)
    } else if secs >= 60 {
        format!("Faltam {} min {} s", secs / 60, secs % 60)
    } else {
        format!("Faltam {secs} s")
    }
}

/// Quando a pasta envia de novo.
fn next_text(f: &Folder, next: Option<i64>) -> String {
    match (f.sched, next) {
        (Schedule::OnChange, _) => tr("Envia 10 segundos depois de uma mudança, e ao abrir o Prisma.").into_owned(),
        (Schedule::Manual, _) => tr("Envia só pelo botão Fazer agora.").into_owned(),
        (_, Some(t)) if t > copylist::now() => tr(&format!("Próximo envio: {}", date(t))).into_owned(),
        _ => tr("Próximo envio: assim que der").into_owned(),
    }
}

/// Resumo curto dos itens ignorados na varredura para mostrar na tela.
pub(super) fn skipped_text(sk: Skipped) -> String {
    let mut parts = Vec::new();
    if sk.excluded > 0 {
        let s = if sk.excluded == 1 { "1 excluído".into() } else { format!("{} excluídos", sk.excluded) };
        parts.push(tr(&s).into_owned());
    }
    if sk.links > 0 {
        let s = if sk.links == 1 { "1 link".into() } else { format!("{} links", sk.links) };
        parts.push(tr(&s).into_owned());
    }
    if sk.online > 0 {
        let s = if sk.online == 1 { "1 só online".into() } else { format!("{} só online", sk.online) };
        parts.push(tr(&s).into_owned());
    }
    if sk.inaccessible > 0 {
        let s = if sk.inaccessible == 1 { "1 pasta sem acesso".into() } else { format!("{} pastas sem acesso", sk.inaccessible) };
        parts.push(tr(&s).into_owned());
    }
    let head = if sk.total() == 1 {
        tr("1 item ignorado na varredura").into_owned()
    } else {
        tr(&format!("{} itens ignorados na varredura", sk.total())).into_owned()
    };
    if parts.is_empty() { head } else { format!("{head} ({})", parts.join(" · ")) }
}

pub(super) fn skipped_tip(sk: Skipped) -> String {
    format!("{}\n{}", tr("Junções, links simbólicos, arquivos só online, regras de Não enviar e pastas sem acesso ficam de fora."), skipped_text(sk))
}

fn draw_header_badge(ui: &Ui, a: Rect, logged_in: bool, room: f32) {
    let title_w = measure("Backup", 24.0, Weight::Semibold, None).0;
    let bx = a.x + 28.0 + title_w + 12.0;
    let (lbl, col) = if logged_in { ("Google Drive conectado", OK) } else { ("Desconectado", WARN) };
    let bw = (measure(lbl, 11.5, Weight::Semibold, None).0 + 28.0).max(38.0);
    if bx + bw <= a.right() - room {
        ui.badge_dot(bx, 27.0, 22.0, lbl, col);
    }
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    app.bk.refresh();
    backup_saves::tick(app);
    backup_saves::ask(ui, app);

    // Drena resultados assíncronos da auditoria no Drive, restauração de snapshot e Prisma Drive.
    if let Some(rx) = &app.bk.audit_rx {
        match rx.try_recv() {
            Ok(rep) => {
                app.bk.audit_report = Some(rep);
                app.bk.audit_rx = None;
                ui.s.needs_redraw = true;
            }
            Err(TryRecvError::Disconnected) => app.bk.audit_rx = None,
            Err(TryRecvError::Empty) => {}
        }
    }
    if let Some(rx) = &app.bk.snapshot_restore_rx {
        match rx.try_recv() {
            Ok(Ok(sum)) => {
                app.bk.snapshot_restore_rx = None;
                let mut msg = if sum.errors.is_empty() {
                    format!("{} {} {} ({})", tr("Versão restaurada:"), sum.restored, tr("arquivos"), size_text(sum.bytes))
                } else {
                    format!("{} {} {} · {} {}", tr("Restaurados"), sum.restored, tr("arquivos"), sum.errors.len(), tr("erro(s)"))
                };
                if !sum.fallback_revisions.is_empty() {
                    msg.push_str(&format!(" · {} {}", sum.fallback_revisions.len(), tr("sem revisão exata (usada a mais recente)")));
                }
                app.toast.info(&msg);
                ui.s.needs_redraw = true;
            }
            Ok(Err(e)) => {
                app.bk.snapshot_restore_rx = None;
                app.toast.info(&e);
                ui.s.needs_redraw = true;
            }
            Err(TryRecvError::Disconnected) => app.bk.snapshot_restore_rx = None,
            Err(TryRecvError::Empty) => {}
        }
    }
    if let Some(rx) = &app.bk.compressed_restore_rx {
        match rx.try_recv() {
            Ok(Ok(out)) => {
                app.bk.compressed_restore_rx = None;
                let msg = format!(
                    "{} {} {} ({})",
                    tr("Unidade .tar.lz4 restaurada:"),
                    out.files,
                    tr("arquivos"),
                    size_text(out.bytes)
                );
                app.toast.info(&msg);
                ui.s.needs_redraw = true;
            }
            Ok(Err(e)) => {
                app.bk.compressed_restore_rx = None;
                app.toast.info(&e);
                ui.s.needs_redraw = true;
            }
            Err(TryRecvError::Disconnected) => app.bk.compressed_restore_rx = None,
            Err(TryRecvError::Empty) => {}
        }
    }
    if let Some(rx) = &app.bk.stream_op_rx {
        match rx.try_recv() {
            Ok(Ok(msg)) => {
                app.bk.stream_op_rx = None;
                app.bk.stale();
                app.toast.info(&msg);
                ui.s.needs_redraw = true;
            }
            Ok(Err(e)) => {
                app.bk.stream_op_rx = None;
                app.bk.stale();
                app.toast.info(&e);
                ui.s.needs_redraw = true;
            }
            Err(TryRecvError::Disconnected) => app.bk.stream_op_rx = None,
            Err(TryRecvError::Empty) => {}
        }
    }

    let has_purge = app.bk.purge.is_some();
    if has_purge {
        ui.block();
    }

    if app.bk.removal.is_some() {
        header_room(ui, a, "Backup", "Envia as pastas e arquivos que você escolher para o seu Google Drive.", 28.0);
        if let Some(s) = &app.bk.snap {
            draw_header_badge(ui, a, s.logged_in, 28.0);
        }
        removal(ui, app, rect(a.x + 28.0, 88.0, a.w - 56.0, a.h - 108.0));
        draw_purge_if_open(ui, app);
        return;
    }
    if let Some(t) = &mut app.bk.tree {
        header_room(ui, a, "Backup", "Envia as pastas e arquivos que você escolher para o seu Google Drive.", 28.0);
        if let Some(s) = &app.bk.snap {
            draw_header_badge(ui, a, s.logged_in, 28.0);
        }
        if let Some(save) = backup_tree::draw(ui, t, rect(a.x + 28.0, 88.0, a.w - 56.0, a.h - 108.0)) {
            if save {
                confirm(app);
            } else {
                app.bk.tree = None;
            }
            app.bk.stale();
            ui.s.needs_redraw = true;
        }
        draw_purge_if_open(ui, app);
        return;
    }

    let Some(s) = app.bk.snap.clone() else { return };
    if !s.folders.iter().any(|f| f.id == app.bk.sel) {
        app.bk.sel = s.folders.first().map_or(0, |f| f.id);
    }
    // Saves, App do Drive e Torrent usam toda a altura, sem os botões nem o rodapé das pastas do Prisma.
    let own_layout = matches!(app.bk.tab, TAB_SAVES | TAB_DRIVEFS | TAB_TORRENT);
    let room = if own_layout { 28.0 } else { 332.0 };
    header_room(ui, a, "Backup", "Envia as pastas e arquivos que você escolher para o seu Google Drive.", room);
    draw_header_badge(ui, a, s.logged_in, room);

    let any = !s.folders.is_empty();
    if !own_layout {
        // No máximo 1 `button_prism` por visão: na aba Conta o CTA principal fica dentro da aba.
        let run_r = rect(a.right() - 168.0, 24.0, 140.0, 44.0);
        let run_hit = if app.bk.tab != TAB_ACCOUNT && !has_purge {
            ui.button_prism("bk-run", run_r, "Fazer agora", any)
        } else {
            ui.button_ex("bk-run", run_r, "Fazer agora", false, any)
        };
        if run_hit {
            backup::run_now();
            app.bk.stale();
        }
        let chk_r = rect(a.right() - 318.0, 24.0, 140.0, 44.0);
        if ui.button_ex("bk-check", chk_r, "Conferir", false, any && s.logged_in) {
            backup::check();
            app.bk.stale();
            app.toast.info("Conferindo pelo Drive");
        }
        ui.tip(chk_r, "Olha no Drive o que está lá de verdade e envia o que falta.");
    }

    let x = a.x + 28.0;
    ui.tabs("bk-tab", x, 88.0, &["Estado", "Regras e agenda", "Saves", "App do Drive", "Torrent", "Conta"].map(tr), &mut app.bk.tab, true, None);
    if app.bk.tab == TAB_SAVES {
        backup_saves::draw(ui, app, s.logged_in, rect(x, 136.0, a.w - 56.0, a.h - 136.0 - 20.0));
        ui.s.needs_redraw |= !own_layout;
        draw_purge_if_open(ui, app);
        return;
    }
    if app.bk.tab == TAB_DRIVEFS {
        backup_drivefs::draw(ui, app, rect(x, 136.0, a.w - 56.0, a.h - 136.0 - 20.0));
        ui.s.needs_redraw |= !own_layout;
        draw_purge_if_open(ui, app);
        return;
    }
    if app.bk.tab == TAB_TORRENT {
        backup_torrent::draw(ui, app, s.logged_in, rect(x, 136.0, a.w - 56.0, a.h - 136.0 - 20.0));
        ui.s.needs_redraw |= !own_layout;
        draw_purge_if_open(ui, app);
        return;
    }
    ui.s.needs_redraw |= own_layout;

    let foot_h = 92.0;
    let body = rect(x, 136.0, a.w - 56.0, (a.h - 136.0 - 20.0 - foot_h - 12.0).max(200.0));
    if app.bk.tab == TAB_ACCOUNT {
        account(ui, app, &s, body);
    } else {
        let lw = (body.w * 0.27).clamp(236.0, 274.0);
        folder_list(ui, app, &s, rect(body.x, body.y, lw, body.h));
        let r = rect(body.x + lw + 12.0, body.y, body.w - lw - 12.0, body.h);
        ui.card(r);
        match s.folders.iter().find(|f| f.id == app.bk.sel) {
            Some(v) if app.bk.tab == 0 => state(ui, app, v, r),
            Some(v) => rules(ui, app, v, r),
            None => ui.c.text_wrap(
                rect(r.x + 20.0, r.y + 20.0, r.w - 40.0, 80.0),
                "Adicione uma pasta ou arquivo para começar. Eles vão para a pasta Prisma Backup do seu Drive.",
                14.0,
                MUTED,
                Weight::Regular,
            ),
        }
    }
    progress(ui, app, &s, rect(x, body.bottom() + 12.0, body.w, foot_h));
    draw_purge_if_open(ui, app);
}

fn draw_purge_if_open(ui: &mut Ui, app: &mut App) {
    let Some((id, rels, files, bytes)) = app.bk.purge.as_ref().map(|p| (p.id, p.rels.clone(), p.files, p.bytes)) else {
        return;
    };
    if let Some(yes) = backup_tree::draw_purge_modal(ui, files, bytes) {
        if yes {
            backup::trash_remote(id, &rels);
            app.bk.stale();
        }
        app.bk.purge = None;
        ui.s.needs_redraw = true;
    }
}

fn folder_list(ui: &mut Ui, app: &mut App, s: &Snapshot, l: Rect) {
    ui.card(l);
    let head = format!("{} ({})", tr("Pastas e arquivos"), s.folders.len());
    ui.c.text_fit_raw(rect(l.x + 14.0, l.y + 10.0, l.w - 28.0, 20.0), &head, 12.0, MUTED, Align::Left, Weight::Semibold);

    let list = rect(l.x + 8.0, l.y + 34.0, l.w - 16.0, (l.h - 34.0 - 94.0).max(40.0));
    if s.folders.is_empty() {
        ui.c.text_wrap(rect(list.x + 8.0, list.y + 8.0, (list.w - 16.0).max(80.0), 60.0), "Nenhuma pasta ou arquivo no backup ainda.", 13.0, MUTED, Weight::Regular);
    }
    ui.begin_scroll("bk-folders", list, s.folders.len() as f32 * 54.0);
    for (i, f) in s.folders.iter().enumerate() {
        let r = rect(list.x, list.y + i as f32 * 54.0, list.w, 50.0);
        let sel = app.bk.sel == f.id;
        if sel {
            ui.c.round(r, 8.0, CARD2);
            ui.c.round_line(r, 8.0, ACCENT.alpha(0.38), 1.0);
            ui.c.round(rect(r.x + 2.0, r.y + 9.0, 3.0, r.h - 18.0), 1.5, ACCENT);
        } else if ui.is_hover(r) {
            ui.c.round(r, 8.0, CARD2);
            ui.c.round_line(r, 8.0, BORDER2.alpha(0.65), 1.0);
        }
        if ui.hit(&format!("bk-f{}", f.id), r) {
            app.bk.sel = f.id;
            app.bk.pattern.clear();
            app.bk.show_snapshots = false;
            app.bk.stale();
        }
        let name_txt = if f.encrypted { format!("{} · E2EE", f.name) } else { f.name.clone() };
        ui.c.text_fit_raw(rect(r.x + 12.0, r.y + 6.0, r.w - 24.0, 19.0), &name_txt, 13.5, TEXT, Align::Left, if sel { Weight::Semibold } else { Weight::Regular });
        let (note, color) = if f.absent {
            (tr(if f.is_file { "Arquivo ou disco ausente" } else { "Pasta ou disco ausente" }).into_owned(), WARN)
        } else if app.bk.held(f.id).is_some() {
            (tr("Esperando a sua resposta").into_owned(), WARN)
        } else if !f.scanned {
            (tr(if f.is_file { "Ainda não conferido" } else { "Ainda não conferida" }).into_owned(), MUTED)
        } else if f.pending > 0 {
            (tr(&format!("Pendentes: {}", f.pending)).into_owned(), ACCENT)
        } else {
            (tr("Nada pendente").into_owned(), OK)
        };
        let mut sub = if f.is_file { format!("{} · {note}", tr("Arquivo")) } else { note };
        if f.compressed_units > 0 {
            sub.push_str(" · .tar.lz4");
        }
        ui.c.text_fit_raw(rect(r.x + 12.0, r.y + 26.0, r.w - 24.0, 17.0), &sub, 11.5, color, Align::Left, Weight::Regular);
        ui.tip(r, &f.root.display().to_string());
    }
    ui.end_scroll();

    ui.c.line(l.x + 12.0, l.bottom() - 88.0, l.right() - 12.0, l.bottom() - 88.0, LINE, 1.0);
    if ui.button("bk-add", rect(l.x + 12.0, l.bottom() - 80.0, l.w - 24.0, 34.0), "+ Adicionar pasta", false) {
        pick(app, PICK_FOLDER);
    }
    if ui.button("bk-add-file", rect(l.x + 12.0, l.bottom() - 42.0, l.w - 24.0, 34.0), "+ Adicionar arquivo", false) {
        pick(app, PICK_FILE);
    }
}

/// Contagens da pasta (5 pílulas de filtro), busca e lista virtualizada.
fn state(ui: &mut Ui, app: &mut App, f: &FolderView, r: Rect) {
    let x = r.x + 16.0;
    let w = r.w - 32.0;
    let root_s = f.root.display().to_string();
    let busy = !app.bk.test && backup::rescanning(f.id);
    let audit_busy = app.bk.audit_rx.is_some();
    let logged_in = app.bk.snap.as_ref().is_some_and(|s| s.logged_in);
    let scan_lbl = if busy { "Atualizando…" } else { "Atualizar lista" };
    let audit_lbl = if audit_busy { "Auditando…" } else { "Auditar Drive" };
    let snaps_lbl = if app.bk.show_snapshots { "Ver arquivos" } else { "Versões" };
    let (run_lbl, run_tip) = if f.is_file {
        ("Só este arquivo", "Fazer agora, só este arquivo")
    } else {
        ("Só esta pasta", "Fazer agora, só nesta pasta")
    };

    let b1_w = (measure(scan_lbl, 13.5, Weight::Regular, None).0 + 20.0).clamp(104.0, 136.0);
    let b2_w = if f.is_file { 0.0 } else { (measure("Escolher arquivos", 13.5, Weight::Regular, None).0 + 20.0).clamp(118.0, 148.0) };
    let b_aud_w = (measure(audit_lbl, 13.5, Weight::Regular, None).0 + 20.0).clamp(104.0, 132.0);
    let b_snp_w = (measure(snaps_lbl, 13.5, Weight::Regular, None).0 + 20.0).clamp(80.0, 118.0);
    let b3_w = (measure(run_lbl, 13.5, Weight::Regular, None).0 + 20.0).clamp(108.0, 144.0);

    let mut top = r.y + 12.0;
    let pr = rect(x, top, w, 20.0);
    ui.c.text_raw(pr, &root_s, 12.5, TEXT2, Align::Left, Weight::Regular);
    ui.tip(pr, &root_s);
    top += 24.0;
    let mut bx = x;
    let mut place = |bw: f32| {
        if bx > x && bx + bw > x + w {
            bx = x;
            top += 38.0;
        }
        let out = rect(bx, top, bw.min(w), 32.0);
        bx += bw + 6.0;
        out
    };
    let scan_r = place(b1_w);
    if ui.button_ex("bk-rescan", scan_r, scan_lbl, false, !busy) {
        backup::rescan_folder(f.id);
        app.bk.stale();
        ui.s.needs_redraw = true;
    }
    ui.tip(scan_r, "Revarre a pasta no PC e atualiza a lista e as contagens, sem enviar nada para o Drive");
    if !f.is_file {
        let files_r = place(b2_w);
        if ui.button_ex("bk-files", files_r, "Escolher arquivos", false, !f.absent) {
            open_tree(app, f.id);
        }
        ui.tip(files_r, "Marcar ou desmarcar o que desta pasta vai para o Drive");
    }
    let aud_r = place(b_aud_w);
    if ui.button_ex("bk-audit", aud_r, audit_lbl, false, logged_in && !audit_busy) {
        let fid = f.id;
        let (tx, rx) = channel();
        let _ = std::thread::Builder::new().name("backup-audit".into()).spawn(move || {
            let _ = tx.send(backup::audit_integrity(fid));
        });
        app.bk.audit_rx = Some(rx);
        app.bk.audit_report = None;
        ui.s.needs_redraw = true;
    }
    ui.tip(aud_r, "Confere os SHA-256 de todos os arquivos desta pasta no Google Drive sem baixar nenhum byte.");
    let snp_r = place(b_snp_w);
    if ui.button_ex("bk-snaps", snp_r, snaps_lbl, app.bk.show_snapshots, true) {
        app.bk.show_snapshots = !app.bk.show_snapshots;
        if app.bk.show_snapshots && !app.bk.test {
            app.bk.snapshots_cache = backup::list_snapshots(f.id);
            app.bk.snapshots_folder = f.id;
        }
        ui.s.needs_redraw = true;
    }
    ui.tip(snp_r, "Ver snapshots temporais salvos e restaurar versões anteriores em outra pasta.");
    let run_r = place(b3_w);
    if ui.button_ex("bk-run1", run_r, run_lbl, false, !f.absent) {
        backup::run_folder(f.id);
        app.bk.stale();
    }
    ui.tip(run_r, run_tip);
    top += 40.0;

    // Resultado da auditoria zero-download desta pasta.
    if let Some(rep) = app.bk.audit_report.as_ref().filter(|rep| rep.folder_id == f.id) {
        let (msg, col) = if let Some(err) = &rep.error {
            (format!("{} {err}", tr("Auditoria no Drive falhou:")), WARN)
        } else if rep.missing.is_empty() && rep.mismatched.is_empty() {
            (format!("{} {}/{} {}", tr("Auditoria no Drive:"), rep.verified, rep.total_indexed, tr("arquivos 100% verificados sem download.")), OK)
        } else {
            (
                format!(
                    "{} {}/{} {} · {} {} · {} {}.",
                    tr("Auditoria no Drive:"),
                    rep.verified,
                    rep.total_indexed,
                    tr("íntegros"),
                    rep.missing.len(),
                    tr("ausente(s)"),
                    rep.mismatched.len(),
                    tr("divergente(s)")
                ),
                WARN,
            )
        };
        let bh = Ui::banner_h(w, "", &msg);
        let br = rect(x, top, w, bh);
        ui.banner(br, "", &msg, col);
        if !rep.missing.is_empty() || !rep.mismatched.is_empty() {
            let mut tip = Vec::new();
            for m in rep.missing.iter().take(8) {
                tip.push(format!("Ausente: {m}"));
            }
            for mm in rep.mismatched.iter().take(8) {
                tip.push(format!("Hash diferente: {mm}"));
            }
            ui.tip(br, &tip.join("\n"));
        }
        top += bh + 8.0;
    }

    // Painel de snapshots temporais (restauração de versão anterior para pasta separada).
    if app.bk.show_snapshots {
        if !app.bk.test && app.bk.snapshots_folder != f.id {
            app.bk.snapshots_cache = backup::list_snapshots(f.id);
            app.bk.snapshots_folder = f.id;
        }
        let info = "Cada rodada grava um ponto no tempo. Restaurar extrai para uma pasta de recuperação escolhida, sem sobrescrever seus arquivos atuais.";
        let ih = Ui::banner_h(w, "Snapshots temporais", info);
        ui.banner(rect(x, top, w, ih), "Snapshots temporais", info, ACCENT);
        top += ih + 10.0;
        let list = rect(r.x + 8.0, top, r.w - 16.0, (r.bottom() - top - 8.0).max(60.0));
        if app.bk.snapshots_cache.is_empty() {
            ui.c.text_wrap(rect(x, list.y + 8.0, w, 50.0), "Nenhum snapshot gravado ainda para esta pasta. Rode o backup ao menos uma vez.", 13.0, MUTED, Weight::Regular);
            return;
        }
        let snaps = app.bk.snapshots_cache.clone();
        let row_h = 48.0;
        ui.begin_rows("bk-snaps-list", list, snaps.len() as f32 * row_h);
        let restoring = app.bk.snapshot_restore_rx.is_some();
        for (i, sm) in snaps.iter().enumerate() {
            let row = rect(list.x, list.y + i as f32 * row_h, list.w, row_h - 4.0);
            ui.c.round(row, 8.0, if ui.is_hover(row) { CARD2 } else { BG.alpha(0.5) });
            ui.c.round_line(row, 8.0, BORDER, 1.0);
            let when_s = if sm.unix_secs > 0 {
                date(local(UNIX_EPOCH + Duration::from_secs(sm.unix_secs)))
            } else {
                sm.stamp.clone()
            };
            let sub = format!("{} arquivos · {}", sm.file_count, size_text(sm.total_bytes));
            let btn_w = 168.0;
            ui.c.text_fit_raw(rect(row.x + 12.0, row.y + 5.0, (row.w - btn_w - 28.0).max(80.0), 19.0), &when_s, 13.0, TEXT, Align::Left, Weight::Semibold);
            ui.c.text_fit_raw(rect(row.x + 12.0, row.y + 24.0, (row.w - btn_w - 28.0).max(80.0), 16.0), &sub, 11.5, MUTED, Align::Left, Weight::Regular);
            if ui.button_ex(&format!("bk-snp-go{i}"), rect(row.right() - btn_w - 8.0, row.y + 7.0, btn_w, 30.0), "Restaurar em pasta…", false, logged_in && !restoring) {
                app.bk.pending_snapshot_restore = Some(sm.path.clone());
                pick(app, PICK_SNAPSHOT_DEST);
            }
        }
        ui.end_scroll();
        return;
    }

    // Faixa `ui.banner` (`WARN`) de parada no limite de exclusão.
    if let Some(n) = app.bk.held(f.id) {
        let text = if n == 1 {
            tr("1 arquivo espera a sua resposta para ser apagado (limite da rodada).").into_owned()
        } else {
            tr(&format!("{n} arquivos esperam a sua resposta para serem apagados (limite da rodada).")).into_owned()
        };
        let ver_w = 78.0;
        let bh = Ui::banner_h((w - ver_w - 10.0).max(120.0), "", &text).max(42.0);
        ui.banner(rect(x, top, (w - ver_w - 8.0).max(120.0), bh), "", &text, WARN);
        if ui.button_tone("bk-held", rect(x + w - ver_w, top + (bh - 32.0) / 2.0, ver_w, 32.0), "Ver", WARN, true) {
            ui.reset_scroll("bk-removal");
            app.bk.removal = Some(Removal { id: f.id, rules: None, rx: None, sim: None });
            ui.s.needs_redraw = true;
        }
        top += bh + 10.0;
    }

    // 5 pílulas de filtro (`ui.pill_chip_raw`) com contadores.
    let counts = [f.both + f.local_only + f.remote_only + f.pending, f.both, f.local_only, f.remote_only, f.pending];
    let chip_cols = [ACCENT, OK, VIOLET, WARN, ACCENT];
    let mut cx = x;
    let mut cy = top;
    for (i, (name, _)) in FILTERS.iter().enumerate() {
        let cnt = if f.scanned { counts[i].to_string() } else { "—".into() };
        let label = format!("{} ({cnt})", tr(name));
        let cw = Ui::pill_chip_raw_w(&label);
        if cx > x && cx + cw > x + w {
            cx = x;
            cy += 34.0;
        }
        if ui.pill_chip_raw(&format!("bk-n{i}"), rect(cx, cy, cw.min(w), 28.0), &label, app.bk.filter == i, chip_cols[i]) {
            app.bk.filter = i;
        }
        cx += cw + 6.0;
    }
    top = cy + 36.0;

    if f.scanned && !f.absent && f.skipped.total() > 0 {
        let sr = rect(x, top, w, 20.0);
        ui.c.circle(x + 5.0, top + 10.0, 3.5, WARN);
        ui.c.text_raw(rect(x + 15.0, top, (w - 15.0).max(60.0), 20.0), &skipped_text(f.skipped), 12.0, WARN, Align::Left, Weight::Regular);
        ui.tip(sr, &skipped_tip(f.skipped));
        top += 24.0;
    }

    ui.search("bk-search", rect(x, top, w, 34.0), &mut app.bk.search, "Procurar arquivo…");
    top += 42.0;

    let d = &mut app.bk;
    let key = ListKey {
        id: f.id,
        filter: d.filter,
        search: d.search.clone(),
        counts: [f.both, f.local_only, f.remote_only, f.pending],
        view_gen: d.snap.as_ref().map_or(0, |s| s.view_gen),
        last: d.snap.as_ref().and_then(|s| s.progress.last),
    };
    if !d.test && d.key.as_ref() != Some(&key) {
        if d.key.as_ref().is_none_or(|k| (k.id, k.filter, &k.search) != (key.id, key.filter, &key.search)) {
            ui.reset_scroll("bk-items");
        }
        d.items = backup::items(f.id, FILTERS[d.filter].1, &d.search);
        d.compressed_units = backup::list_compressed_units(f.id);
        d.compressed_units_folder = f.id;
        d.key = Some(key);
    } else if !d.test && d.compressed_units_folder != f.id {
        d.compressed_units = backup::list_compressed_units(f.id);
        d.compressed_units_folder = f.id;
    }

    let list = rect(r.x + 8.0, top, r.w - 16.0, (r.bottom() - top - 8.0).max(40.0));
    if d.items.is_empty() {
        let why = if f.absent {
            if f.is_file {
                "O arquivo ou o disco não está aqui. Nada é feito com ele até voltar."
            } else {
                "A pasta ou o disco não está aqui. Nada é feito com ela até voltar."
            }
        } else if !f.scanned {
            if f.is_file {
                "O estado aparece depois da primeira conferência do arquivo."
            } else {
                "O estado aparece depois da primeira conferência da pasta."
            }
        } else {
            "Nenhum arquivo neste filtro."
        };
        ui.c.text_wrap(rect(x, list.y + 8.0, w, 60.0), why, 13.5, MUTED, Weight::Regular);
    }
    let mut restore_unit_req: Option<String> = None;
    let restoring_unit = d.compressed_restore_rx.is_some();
    let unit_lookup: Vec<(String, String)> = if d.compressed_units_folder == f.id {
        d.compressed_units
            .iter()
            .map(|u| {
                let (parent_rel, _) = unit_remote_parent_and_base(&f.name, &u.unit_rel);
                (join(&parent_rel, &u.latest_remote_name), u.unit_rel.clone())
            })
            .collect()
    } else {
        Vec::new()
    };
    ui.begin_rows("bk-items", list, d.items.len() as f32 * ROW);
    let first = (ui.scroll_y() / ROW).max(0.0) as usize;
    let shown = (list.h / ROW) as usize + 2;
    for (n, it) in d.items.iter().enumerate().skip(first).take(shown) {
        let row = rect(list.x, list.y + n as f32 * ROW, list.w, ROW - 2.0);
        if ui.is_hover(row) {
            ui.c.round(row, 7.0, CARD2);
            ui.c.round_line(row, 7.0, BORDER2.alpha(0.55), 1.0);
        }
        let (label, color) = match it.status {
            Status::Both => ("No PC e no Drive", OK),
            Status::LocalOnly => ("Só no PC", VIOLET),
            Status::RemoteOnly => ("Só no Drive", WARN),
            Status::Pending => ("Pendente", ACCENT),
        };
        let unit_rel = unit_lookup
            .iter()
            .find(|(disp, _)| crate::backup::eq_fold(disp, &it.rel))
            .map(|(_, ur)| ur.as_str());
        let rst_lbl = "Restaurar…";
        let rst_w = if unit_rel.is_some() {
            (measure(rst_lbl, 13.5, Weight::Regular, None).0 + 22.0).clamp(88.0, 128.0)
        } else {
            0.0
        };
        let rst_gap = if unit_rel.is_some() { 6.0 } else { 0.0 };
        let pw = (measure(label, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
        let badge_x = row.right() - pw - 8.0;
        let rst_x = badge_x - rst_gap - rst_w;
        let size_x = rst_x - 86.0 - 8.0;
        let name_w = (size_x - (row.x + 10.0) - 6.0).max(60.0);
        ui.c.text_raw(rect(row.x + 10.0, row.y, name_w, row.h), &it.rel, 13.0, TEXT, Align::Left, Weight::Regular);
        ui.c.text_raw(rect(size_x, row.y, 86.0, row.h), &size_text(it.size), 12.0, TEXT2, Align::Right, Weight::Regular);
        if let Some(ur) = unit_rel {
            if ui.button_ex(
                &format!("bk-rst-lz4-{n}"),
                rect(rst_x, row.y + (row.h - 24.0) / 2.0, rst_w, 24.0),
                rst_lbl,
                false,
                logged_in && !restoring_unit,
            ) {
                restore_unit_req = Some(ur.to_string());
            }
        }
        ui.badge(badge_x, row.y + (row.h - 20.0) / 2.0, 20.0, label, color);
        ui.tip(row, &it.rel);
    }
    ui.end_scroll();
    if let Some(ur) = restore_unit_req {
        app.bk.pending_compressed_restore = Some((f.id, ur));
        pick(app, PICK_COMPRESSED_RESTORE);
    }
}

/// Abre a árvore de uma pasta que já está no backup.
fn open_tree(app: &mut App, id: u32) {
    if let Some(f) = app.bk.folders.iter().find(|f| f.id == id) {
        app.bk.tree = Some(Tree::new(Some(id), f.root.clone(), f.excl.clone(), f.compress_rules.clone()));
    }
}

/// A agenda da posição `kind` em `KINDS`, aproveitando o horário que `old` já tinha.
fn schedule(kind: usize, old: Schedule) -> Schedule {
    let at = match old {
        Schedule::Daily(m) | Schedule::Weekly(_, m) | Schedule::Monthly(_, m) => m,
        _ => 20 * 60,
    };
    match kind {
        0 => Schedule::OnChange,
        1 => Schedule::Hours(6),
        2 => Schedule::Daily(at),
        3 => Schedule::Weekly(0b0111110, at),
        4 => Schedule::Monthly(1, at),
        _ => Schedule::Manual,
    }
}

fn kind(s: Schedule) -> usize {
    match s {
        Schedule::OnChange => 0,
        Schedule::Hours(_) => 1,
        Schedule::Daily(_) => 2,
        Schedule::Weekly(..) => 3,
        Schedule::Monthly(..) => 4,
        Schedule::Manual => 5,
    }
}

/// Um padrão novo de exclusão, ou o motivo de não servir.
fn pattern(text: &str, have: &[String]) -> Result<String, &'static str> {
    let p = text.trim();
    if p.is_empty() {
        Err("Escreva um nome ou padrão")
    } else if p.contains(['\\', '/', '|', '\t']) {
        Err("Use só o nome, sem barras nem |")
    } else if have.iter().any(|h| h.eq_ignore_ascii_case(p)) {
        Err("Esse já está na lista")
    } else {
        Ok(p.to_string())
    }
}

/// Linha de regra em cartão obsidian com switch pílula à direita.
fn rule_switch_row(ui: &mut Ui, key: &str, r: Rect, label: &str, val: &mut bool) -> bool {
    let hov = ui.is_hover(r);
    ui.c.round(r, 9.0, if hov { CARD2 } else { BG.alpha(0.65) });
    ui.c.round_line(r, 9.0, if *val { ACCENT.alpha(0.32) } else if hov { BORDER2 } else { BORDER }, 1.0);
    ui.switch_right(key, r.inset_xy(12.0, 0.0), label, val)
}

/// Regras, agenda e exclusões da pasta. Cada mudança vale na hora; ligar uma regra de apagar mostra antes a lista.
fn rules(ui: &mut Ui, app: &mut App, v: &FolderView, r: Rect) {
    let Some(f) = app.bk.folders.iter().find(|f| f.id == v.id).cloned() else { return };
    let x = r.x + 18.0;
    let w = r.w - 36.0;
    let area = rect(r.x, r.y + 6.0, r.w, (r.h - 68.0).max(80.0));
    let prev_h = RULES_H.with(Cell::get);
    ui.begin_scroll("bk-rules", area, prev_h);

    let mut y = area.y + 10.0;
    let root_s = f.root.display().to_string();
    ui.c.text_raw(rect(x, y, w, 19.0), &root_s, 12.5, TEXT2, Align::Left, Weight::Regular);
    ui.tip(rect(x, y, w, 19.0), &root_s);
    y += 28.0;

    // 1. O que fazer (5 switches pílula).
    ui.title(rect(x, y, w, 22.0), "O que fazer");
    y += 28.0;
    let mut ru: Rules = f.rules;
    let boxes = [
        ("bk-new", "Enviar o que é novo no PC", &mut ru.new),
        ("bk-chg", "Enviar o que mudou no PC", &mut ru.changed),
        ("bk-delr", "Apagou no PC: apagar também no Drive", &mut ru.del_remote),
        ("bk-dell", "Apagou no Drive: apagar também no PC", &mut ru.del_local),
        ("bk-down", "Baixar o que só está no Drive ou mudou lá", &mut ru.download),
    ];
    let mut changed = false;
    for (key, label, on) in boxes {
        changed |= rule_switch_row(ui, key, rect(x, y, w, 38.0), label, on);
        y += 44.0;
    }
    if changed {
        if (ru.del_remote && !f.rules.del_remote) || (ru.del_local && !f.rules.del_local) {
            ui.reset_scroll("bk-removal");
            simulate(&mut app.bk, f.id, ru);
            ui.s.needs_redraw = true;
        } else {
            backup::set_rules(f.id, ru);
            app.bk.stale();
        }
    }
    ui.c.text_fit(rect(x, y, w, 18.0), "O que é apagado vai para a lixeira do Drive ou do Windows.", 12.0, MUTED, Align::Left, Weight::Regular);
    y += 26.0;

    // 1b. Criptografia ponta a ponta (E2EE AES-256-GCM opcional por pasta).
    let mut enc = f.encrypted;
    if ui.switch_tile(
        "bk-e2ee",
        rect(x, y, w, 58.0),
        "Criptografia ponta a ponta (AES-256-GCM)",
        "Cifra cada arquivo localmente antes de enviar; a chave fica só no Cofre do Windows",
        &mut enc,
    ) {
        match backup::set_encrypted(f.id, enc) {
            Ok(()) => {
                app.bk.stale();
                app.toast.info(if enc { "Criptografia E2EE ativada nesta pasta" } else { "Criptografia E2EE desligada nesta pasta" });
            }
            Err(e) => app.toast.info(&e),
        }
    }
    y += 68.0;

    // 1c. Compactação automática `.tar.lz4` (pasta inteira, modo e retenção).
    let mut open_tree_from_rules = false;
    if !f.is_file {
        ui.c.line(x, y, x + w, y, LINE, 1.0);
        y += 12.0;
        ui.title(rect(x, y, w, 22.0), "Compactação .tar.lz4");
        y += 28.0;

        let root_rule = f.compress_rules.iter().find(|r| r.rel.is_empty()).cloned();
        let mut whole_lz4 = root_rule.is_some();
        if ui.switch_tile(
            "bk-lz4-whole",
            rect(x, y, w, 58.0),
            "Comprimir pasta inteira em .tar.lz4",
            "Empacota todos os arquivos marcados em um único .tar.lz4 rápido antes de enviar",
            &mut whole_lz4,
        ) {
            let mut next = f.compress_rules.clone();
            next.retain(|r| !r.rel.is_empty());
            if whole_lz4 {
                next.insert(
                    0,
                    CompressRule {
                        rel: String::new(),
                        mode: CompressUpdateMode::ReplaceLatest,
                    },
                );
            }
            backup::set_compress_rules(f.id, next);
            app.bk.stale();
        }
        y += 66.0;

        if let Some(rule) = root_rule {
            let mut cur_mode = rule.mode;
            let is_dated = matches!(cur_mode, CompressUpdateMode::DatedHistory { .. });
            let keep_cur = match cur_mode {
                CompressUpdateMode::DatedHistory { keep_last } => keep_last,
                CompressUpdateMode::ReplaceLatest => 5,
            };

            let mut mx = x;
            let m1_w = Ui::pill_chip_w("Substituir");
            let m2_w = Ui::pill_chip_w("Com data");
            if ui.pill_chip("bk-lz4-rep", rect(mx, y, m1_w, 28.0), "Substituir", !is_dated, ACCENT) && is_dated {
                cur_mode = CompressUpdateMode::ReplaceLatest;
            }
            mx += m1_w + 6.0;
            if ui.pill_chip("bk-lz4-dated", rect(mx, y, m2_w, 28.0), "Com data", is_dated, OK) && !is_dated {
                cur_mode = CompressUpdateMode::DatedHistory { keep_last: keep_cur };
            }
            y += 36.0;

            if let CompressUpdateMode::DatedHistory { keep_last } = cur_mode {
                let ret_lbl_w = (measure("Retenção:", 12.0, Weight::Regular, None).0 + 10.0).max(76.0);
                ui.label(rect(x, y + 4.0, ret_lbl_w, 20.0), "Retenção:", MUTED);
                let mut rx = x + ret_lbl_w;
                let mut ry = y;
                for (lbl, k) in [("Todos", 0u16), ("Últimos 3", 3), ("Últimos 5", 5), ("Últimos 10", 10)] {
                    let cw = Ui::pill_chip_w(lbl);
                    if rx > x && rx + cw > x + w {
                        rx = x;
                        ry += 32.0;
                    }
                    if ui.pill_chip(&format!("bk-lz4-ret-{k}"), rect(rx, ry, cw, 26.0), lbl, keep_last == k, ACCENT) && keep_last != k {
                        cur_mode = CompressUpdateMode::DatedHistory { keep_last: k };
                    }
                    rx += cw + 6.0;
                }
                y = ry + 34.0;
            }

            if cur_mode != rule.mode {
                let mut next = f.compress_rules.clone();
                if let Some(r) = next.iter_mut().find(|r| r.rel.is_empty()) {
                    r.mode = cur_mode;
                }
                backup::set_compress_rules(f.id, next);
                app.bk.stale();
            }
        } else if !f.compress_rules.is_empty() {
            let n_sub = f.compress_rules.len();
            let sub_msg = if n_sub == 1 {
                tr("1 item ou subpasta configurada em .tar.lz4").into_owned()
            } else {
                tr(&format!("{n_sub} itens ou subpastas configurados em .tar.lz4")).into_owned()
            };
            let btn_w = (measure("Gerenciar na árvore", 12.5, Weight::Regular, None).0 + 22.0).clamp(138.0, 190.0);
            ui.c.text_fit_raw(rect(x, y + 4.0, (w - btn_w - 10.0).max(80.0), 22.0), &sub_msg, 12.0, TEXT2, Align::Left, Weight::Regular);
            if ui.button_ex("bk-lz4-tree", rect(x + w - btn_w, y, btn_w, 30.0), "Gerenciar na árvore", false, !v.absent) {
                open_tree_from_rules = true;
            }
            y += 38.0;
        }
    }

    // 2. Proteção contra exclusões em massa.
    ui.c.line(x, y, x + w, y, LINE, 1.0);
    y += 12.0;
    let mut ask_on = app.bk.ask_limit;
    if ui.switch_tile(
        "bk-lim",
        rect(x, y, w, 56.0),
        "Perguntar antes de apagar muitos arquivos",
        "Proteção global contra exclusões acidentais em massa",
        &mut ask_on,
    ) {
        backup::set_delete_ask(ask_on);
        app.bk.stale();
        ui.s.needs_redraw = true;
    }
    y += 66.0;
    if app.bk.ask_limit {
        let (mut files, mut pct) = (app.bk.limit.0, app.bk.limit.1 as u32);
        ui.label(rect(x, y, 150.0, 18.0), "Mais que (arquivos)", MUTED);
        let mut moved = ui.stepper("bk-lim-n", rect(x, y + 20.0, 136.0, 32.0), &mut files, (0, 10_000), 10, "");
        ui.label(rect(x + 152.0, y, 140.0, 18.0), "Ou % da pasta", MUTED);
        moved |= ui.stepper("bk-lim-p", rect(x + 152.0, y + 20.0, 136.0, 32.0), &mut pct, (0, 100), 5, "%");
        if moved {
            backup::set_delete_limit(files, pct as u8);
            app.bk.stale();
        }
        let hint = "0 desliga essa parte. Vale para todas as pastas.";
        if w >= 520.0 {
            ui.c.text_fit(rect(x + 302.0, y + 20.0, w - 302.0, 32.0), hint, 12.0, MUTED, Align::Left, Weight::Regular);
            y += 62.0;
        } else {
            ui.c.text_fit(rect(x, y + 58.0, w, 18.0), hint, 12.0, MUTED, Align::Left, Weight::Regular);
            y += 84.0;
        }
    } else {
        let warn_msg = "Sem limite: a próxima rodada manda o apagado direto para a lixeira, também o que espera a sua resposta. Vale para todas as pastas.";
        let bh = Ui::banner_h(w, "", warn_msg);
        ui.banner(rect(x, y, w, bh), "", warn_msg, WARN);
        y += bh + 12.0;
    }

    // 3. Quando enviar.
    ui.c.line(x, y, x + w, y, LINE, 1.0);
    y += 12.0;
    ui.title(rect(x, y, w, 22.0), "Quando enviar");
    y += 28.0;

    let mut sched = f.sched;
    let mut cx = x;
    let mut cy = y;
    for (i, t) in KINDS.iter().enumerate() {
        let cw = Ui::pill_chip_w(t);
        if cx > x && cx + cw > x + w {
            cx = x;
            cy += 34.0;
        }
        if ui.pill_chip(&format!("bk-k{i}"), rect(cx, cy, cw.min(w), 28.0), t, kind(sched) == i, ACCENT) && kind(sched) != i {
            sched = schedule(i, sched);
        }
        cx += cw + 6.0;
    }
    y = cy + 38.0;

    if let Schedule::Weekly(days, m) = sched {
        let mut dx = x;
        let mut dy = y;
        for (i, d) in DAYS.iter().enumerate() {
            let on = days & (1 << i) != 0;
            let cw = Ui::pill_chip_w(d).max(48.0);
            if dx > x && dx + cw > x + w {
                dx = x;
                dy += 34.0;
            }
            // Sem nenhum dia a agenda não vale: o último não desmarca.
            if ui.pill_chip(&format!("bk-d{i}"), rect(dx, dy, cw, 28.0), d, on, ACCENT) && days ^ (1 << i) != 0 {
                sched = Schedule::Weekly(days ^ (1 << i), m);
            }
            dx += cw + 6.0;
        }
        y = dy + 38.0;
    }

    let mut sx = x;
    let mut sy = y;
    let mut field = |ui: &mut Ui, key: &str, label: &str, v: &mut u32, range: (u32, u32), unit: &str| {
        if sx > x && sx + 120.0 > x + w {
            sx = x;
            sy += 60.0;
        }
        ui.label(rect(sx, sy, 120.0, 18.0), label, MUTED);
        let hit = ui.stepper(key, rect(sx, sy + 20.0, 120.0, 32.0), v, range, 1, unit);
        sx += 130.0;
        hit
    };
    match &mut sched {
        Schedule::Hours(n) => {
            field(ui, "bk-hours", "A cada (horas)", n, (1, 744), " h");
        }
        Schedule::Daily(m) | Schedule::Weekly(_, m) => {
            let (mut h, mut mi) = (*m / 60, *m % 60);
            field(ui, "bk-hour", "Hora", &mut h, (0, 23), "");
            field(ui, "bk-min", "Minuto", &mut mi, (0, 59), "");
            *m = h * 60 + mi;
        }
        Schedule::Monthly(day, m) => {
            let (mut h, mut mi) = (*m / 60, *m % 60);
            field(ui, "bk-mday", "Dia", day, (1, 31), "");
            field(ui, "bk-hour", "Hora", &mut h, (0, 23), "");
            field(ui, "bk-min", "Minuto", &mut mi, (0, 59), "");
            *m = h * 60 + mi;
        }
        Schedule::OnChange | Schedule::Manual => {}
    }
    if !matches!(sched, Schedule::OnChange | Schedule::Manual) {
        y = sy + 62.0;
    }
    if sched != f.sched {
        backup::set_schedule(f.id, sched);
        // A vigia só reage à próxima mudança: o que já espera vai agora.
        if sched == Schedule::OnChange {
            backup::run_folder(f.id);
        }
        app.bk.stale();
    }
    ui.c.text_fit_raw(rect(x, y, w, 20.0), &next_text(&f, v.next), 12.5, TEXT2, Align::Left, Weight::Regular);
    y += 30.0;

    // 4. Não enviar (somente pastas).
    let mut drop_idx = None;
    if !f.is_file {
        ui.c.line(x, y, x + w, y, LINE, 1.0);
        y += 12.0;
        ui.title(rect(x, y, w, 22.0), "Não enviar");
        y += 28.0;

        let pick_w = (measure("Escolher arquivos e pastas", 13.5, Weight::Regular, None).0 + 28.0).clamp(186.0, 240.0);
        if ui.button_ex("bk-files2", rect(x, y, pick_w, 34.0), "Escolher arquivos e pastas", false, !v.absent) {
            open_tree(app, f.id);
        }
        let cnt_txt = backup_tree::count_text(&f.excl);
        ui.badge_raw(x + pick_w + 10.0, y + 6.0, 22.0, &cnt_txt, if backup_tree::unchecked(&f.excl) > 0 { ACCENT } else { MUTED });
        y += 44.0;

        let mut ign_build = f.ignore_build;
        if ui.switch_tile(
            "bk-ign-build",
            rect(x, y, w, 58.0),
            "Ignorar pastas de build, dependências e cache",
            "node_modules, target, build, dist, .venv, __pycache__, .gradle e artefatos",
            &mut ign_build,
        ) {
            backup::set_ignore_build(f.id, ign_build);
            app.bk.stale();
        }
        y += 68.0;

        ui.c.text_fit(rect(x, y, w, 18.0), "Nomes de arquivo ou pasta (* e ? valem qualquer coisa):", 12.0, MUTED, Align::Left, Weight::Regular);
        y += 24.0;

        // Padrões glob como pílulas removíveis.
        let mut px = x;
        let mut py = y;
        let mut any_pat = false;
        for (i, p) in f.excl.iter().enumerate().filter(|(_, p)| !p.starts_with('\\')) {
            any_pat = true;
            let tw = measure_raw(p, 12.0, Weight::Regular);
            let cw = (tw + 38.0).clamp(56.0, w);
            if px > x && px + cw > x + w {
                px = x;
                py += 32.0;
            }
            let cr = rect(px, py, cw, 26.0);
            ui.c.round(cr, 13.0, CARD2);
            ui.c.round_line(cr, 13.0, BORDER, 1.0);
            ui.c.text_raw(rect(cr.x + 10.0, cr.y, (cr.w - 32.0).max(16.0), cr.h), p, 12.0, TEXT2, Align::Left, Weight::Regular);
            let xr = rect(cr.right() - 22.0, cr.y + 3.0, 20.0, 20.0);
            ui.c.icon(xr.x + 3.0, xr.y + 3.0, 14.0, ICON_X, if ui.is_hover(xr) { WARN } else { MUTED });
            ui.tip(xr, "Tirar da lista");
            if ui.hit(&format!("bk-x{i}"), xr) {
                drop_idx = Some(i);
            }
            px += cw + 6.0;
        }
        if any_pat {
            y = py + 34.0;
        }

        let add_w = 104.0;
        let def_w = (measure("Voltar ao padrão", 13.5, Weight::Regular, None).0 + 24.0).clamp(132.0, 168.0);
        if w >= 480.0 {
            let in_w = (w - add_w - def_w - 16.0).clamp(160.0, 280.0);
            ui.search("bk-pat", rect(x, y, in_w, 34.0), &mut app.bk.pattern, "Ex.: node_modules ou *.iso");
            if ui.button("bk-pat-add", rect(x + in_w + 8.0, y, add_w, 34.0), "Adicionar", false) {
                add_pattern(app, &f);
            }
            if ui.button("bk-defaults", rect(x + in_w + add_w + 16.0, y, def_w, 34.0), "Voltar ao padrão", false) {
                reset_patterns(app, &f);
            }
            y += 46.0;
        } else {
            let in_w = (w - add_w - 8.0).max(120.0);
            ui.search("bk-pat", rect(x, y, in_w, 34.0), &mut app.bk.pattern, "Ex.: node_modules ou *.iso");
            if ui.button("bk-pat-add", rect(x + in_w + 8.0, y, add_w, 34.0), "Adicionar", false) {
                add_pattern(app, &f);
            }
            y += 42.0;
            if ui.button("bk-defaults", rect(x, y, def_w, 34.0), "Voltar ao padrão", false) {
                reset_patterns(app, &f);
            }
            y += 44.0;
        }
    }

    let used = (y - area.y + 8.0).max(120.0);
    if (used - prev_h).abs() > 1.0 {
        RULES_H.with(|h| h.set(used));
        ui.s.needs_redraw = true;
    }
    ui.end_scroll();

    if let Some(i) = drop_idx {
        let mut list = f.excl.clone();
        list.remove(i);
        backup::set_excl(f.id, list);
        app.bk.stale();
    }
    if open_tree_from_rules {
        open_tree(app, f.id);
    }

    let by = r.bottom() - 52.0;
    ui.c.line(x, by - 10.0, r.right() - 18.0, by - 10.0, LINE, 1.0);
    let ask = format!("bk-del{}", f.id);
    if ui.button_tone("bk-del", rect(x, by, 168.0, 38.0), "Tirar do backup", REC, true) {
        let (ask_t, ask_b) = if f.is_file {
            ("Tirar este arquivo do backup?", "O Prisma para de enviar o arquivo. O que já está no Drive fica lá, e nada muda no PC.")
        } else {
            ("Tirar esta pasta do backup?", "O Prisma para de enviar a pasta. O que já está no Drive fica lá, e nada muda no PC.")
        };
        ui.ask(&ask, ask_t, ask_b);
    }
    if ui.answered(&ask) {
        backup::remove(f.id);
        app.bk.stale();
    }
}

fn add_pattern(app: &mut App, f: &Folder) {
    match pattern(&app.bk.pattern, &f.excl) {
        Ok(p) => {
            let mut list = f.excl.clone();
            list.push(p);
            backup::set_excl(f.id, list);
            app.bk.pattern.clear();
            app.bk.stale();
        }
        Err(why) => app.toast.info(why),
    }
}

fn reset_patterns(app: &mut App, f: &Folder) {
    // O padrão volta só nos nomes: o que a árvore desmarcou fica.
    let ticks = f.excl.iter().filter(|e| e.starts_with('\\')).cloned();
    backup::set_excl(f.id, DEFAULT_EXCL.iter().map(|s| s.to_string()).chain(ticks).collect());
    app.bk.stale();
}

fn account(ui: &mut Ui, app: &mut App, s: &Snapshot, b: Rect) {
    let st = app.bk.speedtest.clone().unwrap_or_default();
    let left_w = ((b.w - 12.0) * 0.48).round().clamp(384.0, (b.w - 340.0).max(384.0));
    let left_area = rect(b.x, b.y, left_w, b.h);
    let prev_lh = ACC_LEFT_H.with(Cell::get);
    ui.begin_scroll("bk-acc-left", left_area, prev_lh);

    let cw = left_w - 8.0;
    let mut ly = left_area.y;

    // Cartão 1: Conta do Google.
    let top_h = 206.0;
    let top = rect(left_area.x, ly, cw, top_h);
    if s.logged_in {
        ui.card_on(top);
    } else {
        ui.card(top);
    }
    let x = top.x + 18.0;
    let w = top.w - 36.0;
    let link_lbl = "Abrir Google Cloud Console";
    let link_w = (measure(link_lbl, 12.0, Weight::Semibold, None).0 + 22.0).min(w * 0.58);
    ui.title(rect(x, top.y + 13.0, (w - link_w - 8.0).max(100.0), 22.0), "Conta do Google");
    let link_r = rect(top.right() - 18.0 - link_w, top.y + 11.0, link_w, 26.0);
    let link_hov = ui.is_hover(link_r);
    ui.c.round(link_r, 7.0, if link_hov { CARD2 } else { BG });
    ui.c.round_line(link_r, 7.0, if link_hov { ACCENT.alpha(0.55) } else { BORDER }, 1.0);
    ui.c.text_fit(link_r.inset_xy(8.0, 0.0), link_lbl, 12.0, if link_hov { TEXT } else { ACCENT }, Align::Center, Weight::Semibold);
    ui.tip(link_r, "Crie um projeto → ative a Google Drive API → Tela de consentimento (Em produção + escopo drive.file) → ID do cliente OAuth (App para computador) → baixe o JSON.");
    if ui.hit_as("bk-console-link", link_r, link_lbl, crate::ui::a11y::Role::Button, None) {
        crate::report::open_url("https://console.cloud.google.com/apis/credentials");
    }

    let mut cy = top.y + 44.0;
    if !s.has_client {
        ui.badge(x, cy, 22.0, "Falta importar o cliente OAuth JSON", WARN);
    } else if s.login_busy {
        ui.badge_dot(x, cy, 22.0, "Esperando o login no navegador…", ACCENT);
    } else if s.logged_in {
        ui.badge_dot(x, cy, 22.0, "Conectado", OK);
    } else {
        ui.badge(x, cy, 22.0, "Desconectada", MUTED);
    }
    cy += 30.0;

    if let Some(e) = &s.login_error {
        let eh = Ui::banner_h(w, "", e).min(46.0);
        ui.banner(rect(x, cy, w, eh), "", e, WARN);
        cy += eh + 8.0;
    }

    let b1 = (w * 0.40).floor().clamp(128.0, 174.0);
    let b2 = (w * 0.24).floor().clamp(84.0, 124.0);
    let b3 = (w - b1 - b2 - 16.0).clamp(108.0, 146.0);
    let imp_r = rect(x, cy, b1, 34.0);
    let imp_hit = if !s.has_client {
        ui.button_prism("bk-client", imp_r, "Importar cliente", true)
    } else {
        ui.button("bk-client", imp_r, "Importar cliente", false)
    };
    if imp_hit {
        pick(app, PICK_CLIENT);
    }
    let login_r = rect(x + b1 + 8.0, cy, b2, 34.0);
    let login_on = s.has_client && !s.logged_in && !s.login_busy;
    let login_hit = if s.has_client && !s.logged_in {
        ui.button_prism("bk-login", login_r, "Entrar", login_on)
    } else {
        ui.button_ex("bk-login", login_r, "Entrar", false, login_on)
    };
    if login_hit {
        backup::login();
        app.bk.stale();
    }
    if ui.button_tone("bk-logout", rect(x + b1 + b2 + 16.0, cy, b3, 34.0), "Sair da conta", REC, s.logged_in) {
        ui.ask("bk-logout-ask", "Sair da conta do Google?", "O backup para até você entrar de novo. O que está no Drive fica lá.");
    }
    if ui.answered("bk-logout-ask") {
        backup::logout();
        app.bk.stale();
    }
    let foot_y = cy + 42.0;
    if top.bottom() - foot_y >= 20.0 {
        ui.c.text_wrap(
            rect(x, foot_y, w, (top.bottom() - foot_y - 6.0).max(20.0)),
            "O Prisma só enxerga no Drive os arquivos que ele mesmo enviou, na pasta Prisma Backup. Cada app precisa de um cliente OAuth próprio para abrir o login no navegador.",
            11.5,
            MUTED,
            Weight::Regular,
        );
    }
    ly = top.bottom() + 12.0;

    // Cartão 2: Avançado.
    let adv_h = 166.0;
    let adv = rect(left_area.x, ly, cw, adv_h);
    ui.card(adv);
    ui.title(rect(x, adv.y + 12.0, w, 20.0), "Avançado");
    let col2 = (w * 0.52).round().max(176.0);
    ui.label(rect(x, adv.y + 38.0, col2 - 8.0, 18.0), "Arquivos ao mesmo tempo", MUTED);
    let mut threads = s.threads as u32;
    if ui.stepper("bk-threads", rect(x, adv.y + 58.0, 120.0, 30.0), &mut threads, (1, 16), 1, "") {
        backup::set_threads(threads as usize);
        app.bk.stale();
    }
    ui.label(rect(x + col2, adv.y + 38.0, w - col2, 18.0), "Tamanho do pedaço", MUTED);
    let names: Vec<String> = CHUNKS.iter().map(|c| format!("{c} {}", tr("MB"))).collect();
    let mut chunk = CHUNKS.iter().position(|&c| c >= s.chunk_mb).unwrap_or(CHUNKS.len() - 1);
    let chunk_r = rect(x + col2, adv.y + 58.0, (w - col2).min(170.0), 30.0);
    if ui.select("bk-chunk", chunk_r, &names, &mut chunk) {
        backup::set_chunk_mb(CHUNKS[chunk]);
        app.bk.stale();
    }
    ui.tip(chunk_r, "Arquivos grandes sobem em pedaços. Maior é mais rápido numa rede boa e gasta mais memória.");

    ui.label(rect(x, adv.y + 98.0, w, 18.0), "Limite de envio (0 = ilimitado)", MUTED);
    let mut rate = s.rate_limit_mb;
    let rate_max = rate.max(500);
    let rate_r = rect(x, adv.y + 118.0, 148.0, 30.0);
    if ui.stepper("bk-rate", rate_r, &mut rate, (0, rate_max), 1, " MB/s") {
        backup::set_rate_limit_mb(rate);
        app.bk.stale();
    }
    ui.tip(rate_r, "Limita a taxa total de upload do backup em MB/s (0 = ilimitado).");
    let rate_note = if s.rate_limit_mb == 0 { "Ilimitado" } else { "Aplicado no envio normal" };
    ui.c.text_fit(rect(x + 158.0, adv.y + 118.0, (w - 158.0).max(40.0), 30.0), rate_note, 12.0, MUTED, Align::Left, Weight::Regular);
    ly = adv.bottom() + 12.0;

    // Cartão 3: Prisma Drive (Streaming sob demanda via Windows Cloud Files API).
    let ss = app.bk.stream_status.clone();
    let stream_busy = ss.busy || app.bk.stream_op_rx.is_some();
    let stream_note = "Arquivos só na nuvem abrem sob demanda enquanto o Prisma estiver aberto na bandeja. Não escolha uma pasta dentro do OneDrive.";
    let sn_h = Ui::banner_h(w, "", stream_note);
    let stream_h = 136.0 + sn_h + if ss.error.is_some() { 26.0 } else { 0.0 };
    let sc = rect(left_area.x, ly, cw, stream_h);
    if ss.connected {
        ui.card_on(sc);
    } else {
        ui.card(sc);
    }
    ui.title(rect(x, sc.y + 12.0, w - 110.0, 22.0), "Prisma Drive (Streaming)");
    let (slbl, scol) = if stream_busy {
        ("Aguarde…", ACCENT)
    } else if ss.connected {
        ("Conectado", OK)
    } else if ss.enabled {
        ("Reconectando", WARN)
    } else {
        ("Desligado", MUTED)
    };
    let sbw = (measure(slbl, 11.5, Weight::Semibold, None).0 + 26.0).max(60.0);
    ui.badge_dot(sc.right() - 18.0 - sbw, sc.y + 12.0, 22.0, slbl, scol);

    let mut sy = sc.y + 40.0;
    ui.banner(rect(x, sy, w, sn_h), "", stream_note, if ss.connected { OK } else { ACCENT });
    sy += sn_h + 8.0;

    let path_info = if !ss.root.as_os_str().is_empty() {
        format!("{} · {} atalhos", ss.root.display(), ss.placeholders)
    } else {
        "Nenhuma pasta montada ainda.".into()
    };
    ui.c.text_fit_raw(rect(x, sy, w, 18.0), &path_info, 12.0, TEXT2, Align::Left, Weight::Regular);
    sy += 22.0;

    if let Some(err) = &ss.error {
        ui.c.text_fit_raw(rect(x, sy, w, 18.0), err, 11.5, WARN, Align::Left, Weight::Regular);
        sy += 24.0;
    }

    let sb1 = (w * 0.38).floor().clamp(116.0, 152.0);
    let sb2 = (w * 0.30).floor().clamp(94.0, 124.0);
    let sb3 = (w - sb1 - sb2 - 12.0).max(88.0);
    if ss.enabled || ss.connected {
        if ui.button_tone("bk-str-off", rect(x, sy, sb1, 32.0), "Desligar", WARN, !stream_busy) {
            ui.ask("bk-str-off-ask", "Desligar o Prisma Drive?", "Arquivos já baixados ficam como arquivos comuns no PC. Placeholders só na nuvem somem desta pasta (mas continuam seguros no Google Drive).");
        }
        if ui.answered("bk-str-off-ask") {
            let (tx, rx) = channel();
            let _ = std::thread::Builder::new().name("prisma-drive-off".into()).spawn(move || {
                let _ = tx.send(backup::stream::disable().map(|()| "Prisma Drive desligado.".to_string()));
            });
            app.bk.stream_op_rx = Some(rx);
            app.bk.stale();
        }
        if ui.button_ex("bk-str-sync", rect(x + sb1 + 6.0, sy, sb2, 32.0), "Sincronizar", false, ss.connected && !stream_busy) {
            let (tx, rx) = channel();
            let _ = std::thread::Builder::new().name("prisma-drive-sync".into()).spawn(move || {
                let _ = tx.send(backup::stream::sync_placeholders().map(|n| format!("Prisma Drive atualizado ({n} itens).")));
            });
            app.bk.stream_op_rx = Some(rx);
        }
        if ui.button_ex("bk-str-free", rect(x + sb1 + sb2 + 12.0, sy, sb3, 32.0), "Liberar espaço", false, ss.connected && !stream_busy) {
            let (tx, rx) = channel();
            let _ = std::thread::Builder::new().name("prisma-drive-free".into()).spawn(move || {
                let _ = tx.send(backup::stream::dehydrate_all().map(|n| format!("Espaço liberado em {n} arquivo(s).")));
            });
            app.bk.stream_op_rx = Some(rx);
        }
    } else {
        if ui.button_ex("bk-str-on", rect(x, sy, (w * 0.56).clamp(168.0, 224.0), 32.0), "Escolher pasta e ativar…", false, s.logged_in && !stream_busy) {
            pick(app, PICK_STREAM_DIR);
        }
    }
    ly = sc.bottom() + 12.0;

    // Cartão 4: Cofre de Criptografia E2EE (AES-256-GCM).
    let vc_h = 104.0;
    let vc = rect(left_area.x, ly, cw, vc_h);
    ui.card(vc);
    ui.title(rect(x, vc.y + 12.0, w - 110.0, 20.0), "Cofre E2EE (AES-256-GCM)");
    let (vlbl, vcol) = if app.bk.vault_has_key { ("Chave ativa", OK) } else { ("Sem chave", MUTED) };
    let vbw = (measure(vlbl, 11.5, Weight::Semibold, None).0 + 24.0).max(58.0);
    ui.badge_dot(vc.right() - 18.0 - vbw, vc.y + 12.0, 22.0, vlbl, vcol);
    ui.c.text_fit(rect(x, vc.y + 38.0, w, 18.0), "Guarde uma cópia de recuperação: sem a chave ninguém abre pastas cifradas.", 11.5, MUTED, Align::Left, Weight::Regular);
    let vb1 = ((w - 12.0) / 3.0).floor();
    let vb2 = ((w - 12.0) / 3.0).floor();
    let vb3 = (w - vb1 - vb2 - 12.0).max(70.0);
    if ui.button_ex("bk-vault-gen", rect(x, vc.y + 62.0, vb1, 30.0), if app.bk.vault_has_key { "Chave pronta" } else { "Gerar chave" }, false, !app.bk.vault_has_key) {
        match backup::crypto::ensure_vault_key() {
            Ok(_) => {
                app.bk.vault_has_key = true;
                app.toast.info("Chave AES-256 gerada no Cofre do Windows");
            }
            Err(e) => app.toast.info(&e),
        }
    }
    if ui.button_ex("bk-vault-imp", rect(x + vb1 + 6.0, vc.y + 62.0, vb2, 30.0), "Importar…", false, true) {
        pick(app, PICK_RECOVERY_FILE);
    }
    if ui.button_ex("bk-vault-exp", rect(x + vb1 + vb2 + 12.0, vc.y + 62.0, vb3, 30.0), "Exportar…", false, app.bk.vault_has_key) {
        pick(app, PICK_RECOVERY_DIR);
    }
    ly = vc.bottom() + 8.0;

    let used_lh = (ly - left_area.y).max(200.0);
    if (used_lh - prev_lh).abs() > 1.0 {
        ACC_LEFT_H.with(|h| h.set(used_lh));
        ui.s.needs_redraw = true;
    }
    ui.end_scroll();

    // Cartão 3 (coluna direita): Teste de velocidade de upload.
    let sp = rect(b.x + left_w + 12.0, b.y, b.w - left_w - 12.0, b.h);
    ui.card(sp);
    let rx = sp.x + 18.0;
    let rw = sp.w - 36.0;
    let mut y = sp.y + 14.0;
    let btn_label = if st.cancelling {
        "Cancelando…"
    } else if st.running {
        "Cancelar teste"
    } else {
        "Testar velocidade"
    };
    let btn_w = (measure(btn_label, 13.5, Weight::Semibold, None).0 + 28.0).clamp(142.0, 178.0);
    ui.c.text_fit(rect(rx, y, (rw - btn_w - 10.0).max(100.0), 30.0), "Teste de velocidade de upload", 15.0, TEXT, Align::Left, Weight::Semibold);
    let btn_r = rect(sp.right() - 18.0 - btn_w, sp.y + 12.0, btn_w, 34.0);
    let speed_hit = if st.running {
        ui.button_tone("bk-speed-go", btn_r, btn_label, WARN, s.logged_in && !st.cancelling)
    } else if s.logged_in {
        ui.button_prism("bk-speed-go", btn_r, btn_label, !st.cancelling)
    } else {
        ui.button_ex("bk-speed-go", btn_r, btn_label, false, false)
    };
    if speed_hit {
        if st.running {
            backup::cancel_speed_test();
        } else {
            backup::start_speed_test();
        }
        app.bk.stale();
    }
    if !s.logged_in {
        ui.tip(btn_r, "Entre na conta do Google antes de testar.");
    }
    y += 40.0;

    let sub = if s.rate_limit_mb > 0 {
        "Envia zeros em memória para achar a melhor combinação de arquivos e tamanho de pedaço, sem gravar no disco nem deixar arquivos no Drive. O limite de envio não se aplica durante o teste."
    } else {
        "Envia zeros em memória para achar a melhor combinação de arquivos e tamanho de pedaço, sem gravar no disco nem deixar arquivos no Drive."
    };
    let sub_h = measure(sub, 12.5, Weight::Regular, Some(rw.max(120.0))).1.ceil().max(24.0);
    ui.c.text_wrap(rect(rx, y, rw, sub_h + 2.0), sub, 12.5, MUTED, Weight::Regular);
    y += sub_h + 10.0;

    if let Some(err) = &st.error {
        let eh = Ui::banner_h(rw, "", err);
        ui.banner(rect(rx, y, rw, eh), "", err, WARN);
        y += eh + 10.0;
    }

    if st.running {
        let info = if st.total_steps > 0 && st.step > 0 {
            format!("Testando {} de {}: {} arquivos · {} MB · {}", st.step, st.total_steps, st.current_threads, st.current_chunk_mb, fmt_rate(st.live_bps as u64))
        } else {
            tr("Medindo a conexão…").into_owned()
        };
        ui.c.text_fit_raw(rect(rx, y, rw, 20.0), &info, 13.0, TEXT, Align::Left, Weight::Semibold);
        let frac = if st.total_steps > 0 {
            (st.step as f32 / st.total_steps as f32).clamp(0.05, 1.0)
        } else {
            0.08
        };
        ui.progress_bar(rect(rx, y + 25.0, rw, 8.0), frac, ACCENT);
        y += 42.0;
    }

    if let Some(rec) = st.recommendation {
        let band = rect(rx, y, rw, 54.0);
        ui.card_hero(band);
        let apply_w = (measure("Aplicar recomendação", 13.5, Weight::Semibold, None).0 + 26.0).clamp(158.0, 196.0);
        let msg = tr(&format!("Recomendado: {} arquivos · {} MB ({})", rec.threads, rec.chunk_mb, fmt_rate(rec.bps as u64))).into_owned();
        ui.c.text_wrap_raw(rect(band.x + 14.0, band.y + 8.0, (band.w - apply_w - 28.0).max(80.0), 38.0), &msg, 12.5, TEXT, Weight::Semibold);
        if ui.button_tone("bk-speed-apply", rect(band.right() - apply_w - 10.0, band.y + 10.0, apply_w, 34.0), "Aplicar recomendação", OK, true) {
            backup::set_threads(rec.threads);
            backup::set_chunk_mb(rec.chunk_mb);
            app.bk.stale();
            app.toast.info("Configuração recomendada aplicada");
        }
        y += 64.0;
    }

    if !st.results.is_empty() {
        let list = rect(sp.x + 12.0, y, sp.w - 24.0, (sp.bottom() - y - 10.0).max(0.0));
        ui.begin_rows("bk-speed-rows", list, st.results.len() as f32 * 30.0);
        for (i, r) in st.results.iter().enumerate() {
            let row = rect(list.x + 6.0, list.y + i as f32 * 30.0, (list.w - 12.0).max(80.0), 28.0);
            let is_rec = st.recommendation.is_some_and(|rec| rec.threads == r.threads && rec.chunk_mb == r.chunk_mb);
            let left_txt = tr(&format!("{} arquivos · {} MB", r.threads, r.chunk_mb)).into_owned();
            let right_txt = if r.errors > 0 {
                format!("{} · {}", fmt_rate(r.bps as u64), tr(&format!("{} erros", r.errors)))
            } else if is_rec {
                format!("{} · {}", fmt_rate(r.bps as u64), tr("Melhor"))
            } else {
                fmt_rate(r.bps as u64)
            };
            let color = if r.errors > 0 { WARN } else if is_rec { OK } else { TEXT2 };
            ui.kv_row(row, &left_txt, &right_txt, color);
        }
        ui.end_scroll();
    }
}

/// Rodapé: o que o motor está fazendo, a velocidade, os erros, barra tonal e o Pausar.
fn progress(ui: &mut Ui, app: &mut App, s: &Snapshot, r: Rect) {
    let p = &s.progress;
    if p.paused {
        ui.card(r);
        ui.c.round_line(r, 12.0, WARN.alpha(0.45), 1.0);
    } else if p.running {
        ui.card_on(r);
    } else {
        ui.card(r);
    }

    let x = r.x + 16.0;
    let w = r.w - 32.0;
    let pause_w = 118.0;
    let pause_r = rect(r.right() - 16.0 - pause_w, r.y + 10.0, pause_w, 32.0);
    let pause_hit = if p.paused {
        ui.button_tone("bk-pause", pause_r, "Continuar", OK, true)
    } else {
        ui.button("bk-pause", pause_r, "Pausar", false)
    };
    if pause_hit {
        backup::pause(!p.paused);
        app.bk.stale();
    }

    let (st_lbl, st_col) = if p.paused {
        ("Pausado", WARN)
    } else if p.running && p.files_total == 0 {
        ("Conferindo", ACCENT)
    } else if p.running {
        ("Enviando", ACCENT)
    } else if p.problem.is_some() || !p.errors.is_empty() {
        ("Atenção", WARN)
    } else if p.last.is_some() {
        ("Sincronizado", OK)
    } else {
        ("Pronto", OK)
    };
    let bw = ui.badge_dot(x, r.y + 14.0, 22.0, st_lbl, st_col);
    let head = if p.paused {
        tr("Pausado").into_owned()
    } else if p.running && p.files_total > 0 {
        tr(&format!("Sincronizando: {} de {} arquivos", p.files_done, p.files_total)).into_owned()
    } else if p.running {
        tr("Conferindo as pastas…").into_owned()
    } else {
        match p.last {
            Some(t) => tr(&format!("Em espera. Última rodada: {}", date(local(t)))).into_owned(),
            None => tr("Em espera.").into_owned(),
        }
    };
    ui.c.text_fit_raw(rect(x + bw + 10.0, r.y + 14.0, (w - pause_w - bw - 20.0).max(80.0), 22.0), &head, 13.5, TEXT, Align::Left, Weight::Semibold);

    let mut line = Vec::new();
    if p.running && p.bytes_total > 0 {
        line.push(tr(&format!("{} de {} transferidos", size_text(p.bytes_done), size_text(p.bytes_total))).into_owned());
        if !p.paused {
            line.push(fmt_rate(p.rate as u64));
            if let Some(eta) = p.eta {
                line.push(tr(&left(eta)).into_owned());
            }
        }
    } else if !p.running {
        if let Some(sum) = &s.last_summary {
            if sum.files > 0 {
                line.push(format!("↑ {} {}", sum.files, tr("enviados")));
            }
            if sum.downloaded > 0 {
                line.push(format!("↓ {} {}", sum.downloaded, tr("baixados")));
            }
            if sum.moved > 0 {
                line.push(format!("⇄ {} {}", sum.moved, tr("movidos")));
            }
            if sum.conflicts > 0 {
                line.push(format!("{} {}", sum.conflicts, tr("conflitos")));
            }
            let trashed = sum.trashed_drive + sum.trashed_pc;
            if trashed > 0 {
                line.push(format!("{} {}", trashed, tr("lixeira")));
            }
            if sum.resumed_bytes > 0 {
                line.push(format!("{} {}", size_text(sum.resumed_bytes), tr("retomados")));
            }
        }
    }
    if s.rate_limit_mb > 0 {
        line.push(tr(&format!("Limite: {} MB/s", s.rate_limit_mb)).into_owned());
    }
    let detail_s = if line.is_empty() {
        tr("Nenhuma transferência ativa.").into_owned()
    } else {
        line.join(" · ")
    };
    let err_s = if let Some(why) = &p.problem {
        Some(tr(why).into_owned())
    } else if let Some((path, why)) = p.errors.first() {
        let cnt = if p.errors.len() == 1 { tr("1 erro").into_owned() } else { tr(&format!("{} erros", p.errors.len())).into_owned() };
        Some(format!("{cnt}: {path} — {}", tr(why)))
    } else {
        None
    };

    let lr = rect(x, r.y + 46.0, w, 19.0);
    if let Some(err) = err_s {
        let ew = (measure_raw(&err, 12.0, Weight::Regular) + 8.0).min(w * 0.55);
        ui.c.text_raw(rect(lr.x, lr.y, (w - ew - 12.0).max(80.0), lr.h), &detail_s, 12.0, TEXT2, Align::Left, Weight::Regular);
        let er = rect(lr.right() - ew, lr.y, ew, lr.h);
        ui.c.text_raw(er, &err, 12.0, WARN, Align::Right, Weight::Regular);
        if !p.errors.is_empty() {
            let mut tip: Vec<String> = p.errors.iter().take(12).map(|(path, why)| format!("{path} — {}", tr(why))).collect();
            if p.errors.len() > 12 {
                tip.push(tr(&format!("e mais {}", p.errors.len() - 12)).into_owned());
            }
            ui.tip(er, &tip.join("\n"));
        }
    } else {
        ui.c.text_raw(lr, &detail_s, 12.0, TEXT2, Align::Left, Weight::Regular);
    }

    let frac = if p.running && p.bytes_total > 0 {
        (p.bytes_done as f64 / p.bytes_total as f64).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    ui.progress_bar(rect(x, r.y + 72.0, w, 8.0), frac, if p.paused { WARN } else { ACCENT });
}

/// Foto de teste (`--test-page=backup`, `backup-rules`, `backup-account`, `backup-speedtest`,
/// `backup-speedtest-running`, `backup-drivefs`, `backup-drivefs-files`, `backup-drivefs-empty`,
/// `backup-tree`, `backup-tree-add`, `backup-rules-off`, `backup-rules-max`, `backup-held`, `backup-wait`,
/// `backup-sim`, `backup-sim-off`, `backup-sim-empty`, `backup-purge`, `backup-saves*`): estado inventado.
#[cfg(debug_assertions)]
pub fn test_fill(d: &mut Data, page: &str) {
    use crate::backup::{ComboResult, Recommendation};

    let folder = |id, name: &str, root: &str, sched| Folder { id, root: root.into(), name: name.into(), rules: Rules::default(), excl: DEFAULT_EXCL.iter().map(|s| s.to_string()).collect(), sched, last: copylist::now(), is_file: false, ignore_build: true, encrypted: false, compress_rules: Vec::new() };
    d.folders = if page == "backup-empty" {
        Vec::new()
    } else {
        vec![
            folder(1, "Documentos", r"C:\Users\a\Documents", Schedule::Weekly(0b0111110, 20 * 60 + 30)),
            folder(2, "Fotos da viagem com um nome bem comprido", r"D:\Fotos\Fotos da viagem com um nome bem comprido", Schedule::OnChange),
            folder(3, "Projetos", r"E:\Projetos", Schedule::Manual),
            Folder { id: 4, root: r"C:\Users\a\Desktop\contrato-2026.pdf".into(), name: "contrato-2026.pdf".into(), rules: Rules::default(), excl: Vec::new(), sched: Schedule::OnChange, last: copylist::now(), is_file: true, ignore_build: false, encrypted: false, compress_rules: Vec::new() },
        ]
    };
    let tree = backup_tree::test_tree(page == "backup-tree-add", d.folders.first().map(|f| f.excl.clone()).unwrap_or_default());
    if tree.id.is_some() && !d.folders.is_empty() {
        d.folders[0].excl = tree.excl.clone();
        d.folders[0].compress_rules = tree.compress_rules.clone();
    }
    let view = |f: &Folder, absent, n: [usize; 4], skipped| FolderView { id: f.id, name: f.name.clone(), root: f.root.clone(), is_file: f.is_file, absent, both: n[0], local_only: n[1], remote_only: n[2], pending: n[3], skipped, scanned: true, sched: f.sched, next: f.sched.next(f.last), encrypted: f.encrypted, compressed_units: f.compress_rules.len(), };
    let views = if d.folders.is_empty() {
        Vec::new()
    } else {
        vec![
            view(&d.folders[0], false, [12_480, 3, 27, 214], Skipped { links: 1, online: 2, excluded: 14, inaccessible: 0 }),
            view(&d.folders[1], false, [840, 0, 0, 0], Skipped::default()),
            view(&d.folders[2], true, [0, 0, 112, 0], Skipped::default()),
            view(&d.folders[3], false, [1, 0, 0, 0], Skipped::default()),
        ]
    };
    d.items = if matches!(page, "backup-file" | "backup-file-rules") {
        vec![Item { rel: "contrato-2026.pdf".into(), size: 2_400_000, status: Status::Both }]
    } else {
        [
            ("Contratos\\2026\\contrato de aluguel assinado.pdf", 2_400_000, Status::Pending),
            ("Notas\\lista.txt", 1_200, Status::Both),
            ("Videos\\gravação da reunião de planejamento do trimestre com a equipe inteira, versão final.mkv", 3_800_000_000, Status::Pending),
            ("Notas\\rascunho.docx", 48_000, Status::LocalOnly),
            ("Antigos\\relatorio-2019.xlsx", 310_000, Status::RemoteOnly),
        ]
        .into_iter()
        .map(|(rel, size, status)| Item { rel: rel.into(), size, status })
        .collect()
    };
    let progress = backup::Progress {
        running: true,
        files_done: 96,
        files_total: 214,
        bytes_done: 1_730_000_000,
        bytes_total: 4_950_000_000,
        rate: 11_400_000.0,
        eta: Some(282),
        errors: vec![("Videos\\aberto.mkv".into(), "o arquivo não para de mudar".into())],
        ..Default::default()
    };
    let rate_limit_mb = if matches!(page, "backup-account" | "backup-speedtest" | "backup") { 15 } else { 0 };
    d.snap = Some(Snapshot { folders: views, progress, last_summary: None, has_client: true, logged_in: true, login_busy: false, login_error: None, threads: 6, chunk_mb: 32, rate_limit_mb, view_gen: 0 });
    d.sel = if matches!(page, "backup-file" | "backup-file-rules") { 4 } else { 1 };
    d.tab = match page {
        "backup-file-rules" => 1,
        p if p.starts_with("backup-rules") => 1,
        "backup-account" | "backup-no-client" | "backup-speedtest" | "backup-speedtest-running" => TAB_ACCOUNT,
        p if p.starts_with("backup-drivefs") => TAB_DRIVEFS,
        p if p.starts_with("backup-torrent") => TAB_TORRENT,
        p if p.starts_with("backup-saves") => TAB_SAVES,
        _ => 0,
    };
    let mb = |v: f64| v * (1u64 << 20) as f64;
    d.speedtest = match page {
        "backup-speedtest" => Some(SpeedTestSnapshot {
            results: vec![
                ComboResult { threads: 2, chunk_mb: 8, bps: mb(24.2), bytes: 120 << 20, secs: 5.0, errors: 0 },
                ComboResult { threads: 4, chunk_mb: 16, bps: mb(41.8), bytes: 209 << 20, secs: 5.0, errors: 0 },
                ComboResult { threads: 6, chunk_mb: 32, bps: mb(52.4), bytes: 262 << 20, secs: 5.0, errors: 0 },
                ComboResult { threads: 8, chunk_mb: 64, bps: mb(53.0), bytes: 265 << 20, secs: 5.0, errors: 0 },
            ],
            recommendation: Some(Recommendation { threads: 6, chunk_mb: 32, bps: mb(52.4) }),
            ..Default::default()
        }),
        "backup-speedtest-running" => Some(SpeedTestSnapshot {
            running: true,
            step: 3,
            total_steps: 5,
            current_threads: 6,
            current_chunk_mb: 32,
            live_bps: mb(48.6),
            results: vec![
                ComboResult { threads: 2, chunk_mb: 8, bps: mb(24.2), bytes: 120 << 20, secs: 5.0, errors: 0 },
                ComboResult { threads: 4, chunk_mb: 16, bps: mb(41.8), bytes: 209 << 20, secs: 5.0, errors: 0 },
            ],
            ..Default::default()
        }),
        _ => Some(SpeedTestSnapshot::default()),
    };
    backup_drivefs::test_fill(&mut d.dfs, page);
    backup_saves::test_fill(&mut d.saves, page);
    backup_torrent::test_fill(&mut d.torrent, page);
    if page == "backup-saves-login" || page == "backup-no-client" {
        if let Some(s) = &mut d.snap {
            s.logged_in = false;
            if page == "backup-no-client" {
                s.has_client = false;
            }
        }
    }
    d.tree = page.starts_with("backup-tree").then_some(tree);
    d.limit = if page == "backup-rules-max" { (10_000, 100) } else { (50, 10) };
    d.ask_limit = !page.ends_with("-off");
    let list = |dir: &str, n: u32| (1..=n).map(|i| format!("{dir}\\foto {i:03}.jpg")).collect::<Vec<_>>();
    let mut held = Sim { trash_drive: list("Viagem", 64), trash_pc: list("Antigos", 3), download: Vec::new() };
    held.trash_drive.insert(0, "Contratos\\2026\\um nome de arquivo bem comprido para ver onde ele é cortado na lista, versão final assinada.pdf".into());
    if page == "backup-held" || page == "backup-wait" {
        d.waiting = vec![(1, held.clone())];
    }
    d.removal = match page {
        "backup-wait" => Some(Removal { id: 1, rules: None, rx: None, sim: None }),
        "backup-sim" | "backup-sim-off" => Some(Removal { id: 1, rules: Some(Rules { del_remote: true, ..Rules::default() }), rx: None, sim: Some(held) }),
        "backup-sim-empty" => Some(Removal { id: 1, rules: Some(Rules { del_local: true, ..Rules::default() }), rx: None, sim: Some(Sim::default()) }),
        _ => None,
    };
    d.purge = (page == "backup-purge").then(|| Purge { id: 1, rels: Vec::new(), files: 1_284, bytes: 3_400_000_000 });
    d.test = true;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agenda_e_padrao() {
        for k in 0..KINDS.len() {
            assert_eq!(kind(schedule(k, Schedule::OnChange)), k);
        }
        // Trocar de tipo guarda o horário.
        assert_eq!(schedule(4, Schedule::Daily(510)), Schedule::Monthly(1, 510));
        assert_eq!(pattern("  *.iso ", &[]), Ok("*.iso".into()));
        assert!(pattern("a\\b", &[]).is_err() && pattern(" ", &[]).is_err());
        assert!(pattern("Thumbs.DB", &["thumbs.db".into()]).is_err());
    }

    #[test]
    fn classifica_caminho_do_explorer() {
        let f = |id, root: &str, is_file| Folder {
            id,
            root: root.into(),
            name: String::new(),
            rules: Rules::default(),
            excl: vec![],
            sched: Schedule::OnChange,
            last: 0,
            is_file,
            ignore_build: !is_file,
            encrypted: false,
            compress_rules: Vec::new(),
        };
        let list = vec![
            f(1, r"C:\Users\Ana\Docs\Sub", false),
            f(2, r"D:\Notas\recibo.pdf", true),
        ];
        assert_eq!(classify_explorer(&list, Path::new(r"C:\Users\Ana\Docs\Sub"), true), ExplorerHit::RunFolder(1));
        assert_eq!(classify_explorer(&list, Path::new(r"C:\Users\Ana\Docs\Sub\a.txt"), false), ExplorerHit::RunFolder(1));
        assert_eq!(classify_explorer(&list, Path::new(r"D:\Notas\recibo.pdf"), false), ExplorerHit::RunFile(2));
        // Clicar na pasta-mãe de uma subpasta no backup não roda a subpasta nem finge que a pasta inteira está protegida.
        assert_eq!(classify_explorer(&list, Path::new(r"C:\Users\Ana\Docs"), true), ExplorerHit::None);
        // Pasta-mãe de um arquivo avulso avisa o conflito nele.
        assert_eq!(classify_explorer(&list, Path::new(r"D:\Notas"), true), ExplorerHit::ConflictFile(2));
    }
}

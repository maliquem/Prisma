//! Backup: envia as pastas escolhidas para o Google Drive. O motor é `crate::backup`, nas threads dele;
//! a página só mostra o estado e pede mudanças.

use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use super::*;
use crate::backup::{self, Folder, FolderView, Item, Rules, Schedule, Snapshot, Status, DEFAULT_EXCL};
use crate::i18n::tr;
use crate::paste::size_text;
use crate::sys::copylist;
use super::backup_tree::{self, Tree};

/// O que a janela de escolher traz (WPARAM de `WM_PICK_BACKUP`).
pub const PICK_FOLDER: usize = 0;
pub const PICK_CLIENT: usize = 1;

const DAYS: [&str; 7] = ["Dom", "Seg", "Ter", "Qua", "Qui", "Sex", "Sáb"];
const KINDS: [&str; 6] = ["Sempre que tiver algo novo", "A cada algumas horas", "Todo dia", "Dias da semana", "Todo mês", "Só quando eu mandar"];
/// Filtros da lista; o primeiro é o total.
const FILTERS: [(&str, Option<Status>); 5] = [
    ("Todos", None),
    ("No PC e no Drive", Some(Status::Both)),
    ("Só no PC", Some(Status::LocalOnly)),
    ("Só no Drive", Some(Status::RemoteOnly)),
    ("Para enviar", Some(Status::Pending)),
];
const CHUNKS: [u64; 7] = [4, 8, 16, 32, 64, 128, 256];
const ROW: f32 = 30.0;

/// Do que a lista guardada foi feita: mudou, pede outra ao motor.
#[derive(PartialEq)]
struct ListKey {
    id: u32,
    filter: usize,
    search: String,
    counts: [usize; 4],
    last: Option<SystemTime>,
}

/// O que a página guarda entre um quadro e outro.
#[derive(Default)]
pub struct Data {
    tab: usize,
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
    /// Foto de teste: estado inventado, sem tocar no motor nem no Gerenciador de Credenciais.
    test: bool,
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
    d.key = None;
    d.refresh();
    // Sem conta ainda, começa por onde se resolve isso.
    if d.snap.as_ref().is_some_and(|s| !s.logged_in) {
        d.tab = 2;
    }
}

/// O que veio da janela de escolher.
pub fn picked(app: &mut App, kind: usize, path: &str) {
    let path = Path::new(path);
    if kind == PICK_CLIENT {
        match backup::import_client(path) {
            Ok(()) => app.toast.info("Cliente importado"),
            Err(why) => app.toast.info(why),
        }
    } else if backup::folders().iter().any(|f| overlaps(&f.root, path)) {
        // A mesma recusa de `backup::add`, antes de a pessoa escolher na árvore à toa.
        app.toast.info("essa pasta já está no backup, ou dentro de outra que está");
    } else {
        let excl = DEFAULT_EXCL.iter().map(|s| s.to_string()).collect();
        app.bk.tree = Some(Tree::new(None, path.to_path_buf(), excl));
    }
    app.bk.stale();
}

/// Uma é a outra, ou está dentro dela.
fn overlaps(a: &Path, b: &Path) -> bool {
    let low = |p: &Path| p.components().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect::<Vec<_>>();
    let (a, b) = (low(a), low(b));
    a.starts_with(&b) || b.starts_with(&a)
}

/// Grava o que a árvore deixou marcado; pasta nova entra no backup agora.
fn confirm(app: &mut App) {
    let Some(t) = &app.bk.tree else { return };
    let id = match t.id {
        Some(id) => id,
        None => match backup::add(&t.root) {
            Ok(id) => {
                app.bk.sel = id;
                app.bk.tab = 1;
                id
            }
            Err(why) => {
                app.toast.info(why);
                return;
            }
        },
    };
    if backup::folders().iter().any(|f| f.id == id && f.excl != t.excl) {
        // Parte 2: se o que acabou de ser desmarcado já está no Drive (`backup::remote_under`), perguntar
        // "Quer apagar do Drive o que já está lá?" e só com o Sim chamar `backup::trash_remote`.
        // shortcut: numa pasta nova, a rodada que `add` pede pode começar com tudo marcado; sai quando o motor
        // aceitar a seleção junto do `add`.
        backup::set_excl(id, t.excl.clone());
    }
    app.bk.tree = None;
}

fn pick(app: &App, kind: usize) {
    unsafe {
        let _ = PostMessageW(Some(app.hub), crate::app::WM_PICK_BACKUP, WPARAM(kind), LPARAM(0));
    }
}

/// Data e hora de um horário em minutos locais.
fn date(t: i64) -> String {
    let (y, m, d, h, mi) = copylist::civil(t);
    if crate::i18n::is_english() {
        format!("{y}-{m:02}-{d:02} {h:02}:{mi:02}")
    } else {
        format!("{d:02}/{m:02}/{y} {h:02}:{mi:02}")
    }
}

/// `t` do relógio do sistema em minutos locais.
fn local(t: SystemTime) -> i64 {
    let ago = SystemTime::now().duration_since(t).unwrap_or_default().as_secs() as i64;
    copylist::now() - ago / 60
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

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    app.bk.refresh();
    if let Some(t) = &mut app.bk.tree {
        header_room(ui, a, "Backup", "Envia as pastas que você escolher para o seu Google Drive.", 28.0);
        if let Some(save) = backup_tree::draw(ui, t, rect(a.x + 28.0, 88.0, a.w - 56.0, a.h - 108.0)) {
            if save {
                confirm(app);
            } else {
                app.bk.tree = None;
            }
            app.bk.stale();
            ui.s.needs_redraw = true;
        }
        return;
    }
    let Some(s) = app.bk.snap.clone() else { return };
    if !s.folders.iter().any(|f| f.id == app.bk.sel) {
        app.bk.sel = s.folders.first().map_or(0, |f| f.id);
    }
    header_room(ui, a, "Backup", "Envia as pastas que você escolher para o seu Google Drive.", 340.0);
    let any = !s.folders.is_empty();
    if ui.button_ex("bk-run", rect(a.right() - 168.0, 24.0, 140.0, 44.0), "Fazer agora", true, any) {
        backup::run_now();
        app.bk.stale();
    }
    if ui.button_ex("bk-check", rect(a.right() - 318.0, 24.0, 140.0, 44.0), "Conferir", false, any && s.logged_in) {
        backup::check();
        app.bk.stale();
        app.toast.info("Conferindo pelo Drive");
    }
    ui.tip(rect(a.right() - 318.0, 24.0, 140.0, 44.0), "Olha no Drive o que está lá de verdade e envia o que falta.");

    let x = a.x + 28.0;
    ui.tabs("bk-tab", x, 88.0, &["Estado", "Regras e agenda", "Conta"].map(tr), &mut app.bk.tab, true, None);
    let body = rect(x, 136.0, a.w - 56.0, a.h - 136.0 - 20.0 - 96.0);
    if app.bk.tab == 2 {
        account(ui, app, &s, body);
    } else {
        let lw = 260.0;
        folder_list(ui, app, &s, rect(body.x, body.y, lw, body.h));
        let r = rect(body.x + lw + 12.0, body.y, body.w - lw - 12.0, body.h);
        ui.card(r);
        match s.folders.iter().find(|f| f.id == app.bk.sel) {
            Some(v) if app.bk.tab == 0 => state(ui, app, v, r),
            Some(v) => rules(ui, app, v, r),
            None => ui.c.text_wrap(rect(r.x + 20.0, r.y + 20.0, r.w - 40.0, 80.0), "Adicione uma pasta para começar. Ela vai para a pasta Prisma Backup do seu Drive.", 14.0, MUTED, Weight::Regular),
        }
    }
    progress(ui, app, &s, rect(x, body.bottom() + 12.0, body.w, 84.0));
}

fn folder_list(ui: &mut Ui, app: &mut App, s: &Snapshot, l: Rect) {
    ui.card(l);
    let list = rect(l.x + 8.0, l.y + 8.0, l.w - 16.0, l.h - 68.0);
    if s.folders.is_empty() {
        ui.c.text_wrap(rect(l.x + 16.0, l.y + 16.0, l.w - 32.0, 60.0), "Nenhuma pasta no backup ainda.", 13.0, MUTED, Weight::Regular);
    }
    ui.begin_scroll("bk-folders", list, s.folders.len() as f32 * 54.0);
    for (i, f) in s.folders.iter().enumerate() {
        let r = rect(list.x, list.y + i as f32 * 54.0, list.w, 52.0);
        if app.bk.sel == f.id {
            ui.c.round(r, 8.0, CARD2);
        }
        if ui.hit(&format!("bk-f{}", f.id), r) {
            app.bk.sel = f.id;
            app.bk.pattern.clear();
        }
        ui.c.text_raw(rect(r.x + 12.0, r.y + 7.0, r.w - 24.0, 20.0), &f.name, 14.0, TEXT, Align::Left, Weight::Regular);
        let (note, color) = if f.absent {
            (tr("Pasta ou disco ausente").into_owned(), WARN)
        } else if !f.scanned {
            (tr("Ainda não conferida").into_owned(), MUTED)
        } else if f.pending > 0 {
            (tr(&format!("{} para enviar", f.pending)).into_owned(), ACCENT)
        } else {
            (tr("Nada para enviar").into_owned(), MUTED)
        };
        ui.c.text_raw(rect(r.x + 12.0, r.y + 27.0, r.w - 24.0, 18.0), &note, 12.0, color, Align::Left, Weight::Regular);
        ui.tip(r, &f.root.display().to_string());
    }
    ui.end_scroll();
    if ui.button("bk-add", rect(l.x + 12.0, l.bottom() - 52.0, l.w - 24.0, 40.0), "Adicionar pasta", false) {
        pick(app, PICK_FOLDER);
    }
}

/// Contagens da pasta e a lista filtrada por elas.
fn state(ui: &mut Ui, app: &mut App, f: &FolderView, r: Rect) {
    let x = r.x + 16.0;
    let w = r.w - 32.0;
    ui.c.text_raw(rect(x, r.y + 14.0, w - 330.0, 36.0), &f.root.display().to_string(), 13.0, TEXT2, Align::Left, Weight::Regular);
    let files = rect(r.right() - 326.0, r.y + 14.0, 150.0, 36.0);
    if ui.button_ex("bk-files", files, "Escolher arquivos", false, !f.absent) {
        open_tree(app, f.id);
    }
    ui.tip(files, "Marcar ou desmarcar o que desta pasta vai para o Drive");
    if ui.button_ex("bk-run1", rect(r.right() - 166.0, r.y + 14.0, 150.0, 36.0), "Só esta pasta", false, !f.absent) {
        backup::run_folder(f.id);
        app.bk.stale();
    }
    ui.tip(rect(r.right() - 166.0, r.y + 14.0, 150.0, 36.0), "Fazer agora, só nesta pasta");

    let counts = [f.both + f.local_only + f.remote_only + f.pending, f.both, f.local_only, f.remote_only, f.pending];
    let tw = ((w - 4.0 * 8.0) / 5.0).floor();
    for (i, (name, _)) in FILTERS.iter().enumerate() {
        let t = rect(x + i as f32 * (tw + 8.0), r.y + 60.0, tw, 60.0);
        let on = app.bk.filter == i;
        ui.c.round(t, 8.0, if on { CARD2 } else { SIDE });
        ui.c.round_line(t, 8.0, if on { ACCENT } else { BORDER }, 1.0);
        let n = if f.scanned { counts[i].to_string() } else { "–".into() };
        ui.c.text_raw(rect(t.x, t.y + 8.0, t.w, 24.0), &n, 18.0, TEXT, Align::Center, Weight::Semibold);
        ui.c.text_fit(rect(t.x + 4.0, t.y + 34.0, t.w - 8.0, 18.0), name, 12.0, if on { TEXT } else { MUTED }, Align::Center, Weight::Regular);
        if ui.hit(&format!("bk-n{i}"), t) {
            app.bk.filter = i;
        }
    }
    ui.search("bk-search", rect(x, r.y + 132.0, w, 34.0), &mut app.bk.search, "Procurar arquivo");

    let d = &mut app.bk;
    let key = ListKey { id: f.id, filter: d.filter, search: d.search.clone(), counts: [f.both, f.local_only, f.remote_only, f.pending], last: d.snap.as_ref().and_then(|s| s.progress.last) };
    if !d.test && d.key.as_ref() != Some(&key) {
        if d.key.as_ref().is_none_or(|k| (k.id, k.filter, &k.search) != (key.id, key.filter, &key.search)) {
            ui.reset_scroll("bk-items");
        }
        d.items = backup::items(f.id, FILTERS[d.filter].1, &d.search);
        d.key = Some(key);
    }

    let list = rect(r.x + 8.0, r.y + 176.0, r.w - 16.0, r.h - 184.0);
    if d.items.is_empty() {
        let why = if f.absent {
            "A pasta ou o disco não está aqui. Nada é feito com ela até voltar."
        } else if !f.scanned {
            "O estado aparece depois da primeira conferência da pasta."
        } else {
            "Nenhum arquivo aqui."
        };
        ui.c.text_wrap(rect(x, list.y + 6.0, w, 60.0), why, 14.0, MUTED, Weight::Regular);
    }
    ui.begin_rows("bk-items", list, d.items.len() as f32 * ROW);
    let first = (ui.scroll_y() / ROW).max(0.0) as usize;
    let shown = (list.h / ROW) as usize + 2;
    for (n, it) in d.items.iter().enumerate().skip(first).take(shown) {
        let row = rect(list.x, list.y + n as f32 * ROW, list.w, ROW - 2.0);
        if ui.is_hover(row) {
            ui.c.round(row, 6.0, CARD2);
        }
        let name_w = row.w - 8.0 - 90.0 - 130.0 - 8.0;
        ui.c.text_raw(rect(row.x + 8.0, row.y, name_w, row.h), &it.rel, 13.0, TEXT, Align::Left, Weight::Regular);
        ui.c.text_raw(rect(row.x + 8.0 + name_w, row.y, 90.0, row.h), &size_text(it.size), 12.0, TEXT2, Align::Right, Weight::Regular);
        let (label, color) = match it.status {
            Status::Both => ("No PC e no Drive", MUTED),
            Status::LocalOnly => ("Só no PC", TEXT2),
            Status::RemoteOnly => ("Só no Drive", WARN),
            Status::Pending => ("Para enviar", ACCENT),
        };
        ui.c.text_fit(rect(row.right() - 126.0, row.y, 120.0, row.h), label, 12.0, color, Align::Right, Weight::Regular);
        ui.tip(row, &it.rel);
    }
    ui.end_scroll();
}

/// Abre a árvore de uma pasta que já está no backup.
fn open_tree(app: &mut App, id: u32) {
    if let Some(f) = app.bk.folders.iter().find(|f| f.id == id) {
        app.bk.tree = Some(Tree::new(Some(id), f.root.clone(), f.excl.clone()));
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

/// Regras, agenda e exclusões da pasta. Cada mudança vale na hora.
fn rules(ui: &mut Ui, app: &mut App, v: &FolderView, r: Rect) {
    let Some(f) = app.bk.folders.iter().find(|f| f.id == v.id).cloned() else { return };
    let x = r.x + 20.0;
    let w = r.w - 40.0;
    let area = rect(r.x, r.y + 8.0, r.w, r.h - 72.0);
    // Chips da agenda em quantas linhas couberem.
    let mut chips = Vec::new();
    let (mut cx, mut cy) = (0.0, 0.0);
    for t in KINDS {
        let cw = measure(t, 14.0, Weight::Semibold, None).0 + 28.0;
        if cx > 0.0 && cx + cw > w {
            (cx, cy) = (0.0, cy + 42.0);
        }
        chips.push((cx, cy, cw));
        cx += cw + 6.0;
    }
    let chips_h = cy + 46.0;
    // A rolagem pede a altura antes de desenhar: é a soma dos `y +=` abaixo, e os campos dependem da agenda.
    let fields = match f.sched {
        Schedule::Weekly(..) => 110.0,
        Schedule::OnChange | Schedule::Manual => 0.0,
        _ => 66.0,
    };
    ui.begin_scroll("bk-rules", area, 420.0 + chips_h + fields + (f.excl.len() - backup_tree::unchecked(&f.excl)) as f32 * 30.0);
    let mut y = area.y + 8.0;
    ui.c.text_raw(rect(x, y, w, 20.0), &f.root.display().to_string(), 13.0, TEXT2, Align::Left, Weight::Regular);
    y += 32.0;

    ui.title(rect(x, y, w, 20.0), "O que fazer");
    y += 26.0;
    let mut ru: Rules = f.rules;
    let mut changed = ui.check("bk-new", rect(x, y, w, 30.0), "Enviar o que é novo no PC", &mut ru.new);
    changed |= ui.check("bk-chg", rect(x, y + 32.0, w, 30.0), "Enviar o que mudou no PC", &mut ru.changed);
    if changed {
        backup::set_rules(f.id, ru);
        app.bk.stale();
    }
    y += 68.0;
    ui.c.text(rect(x, y, w, 18.0), "Só envia: nada é apagado no PC nem no Drive.", 12.0, MUTED, Align::Left, Weight::Regular);
    y += 34.0;

    ui.title(rect(x, y, w, 20.0), "Quando enviar");
    y += 28.0;
    let mut sched = f.sched;
    for (i, (t, (cx, cy, cw))) in KINDS.iter().zip(&chips).enumerate() {
        if ui.button_ex(&format!("bk-k{i}"), rect(x + cx, y + cy, *cw, 36.0), t, kind(sched) == i, true) && kind(sched) != i {
            sched = schedule(i, sched);
        }
    }
    y += chips_h;
    if let Schedule::Weekly(days, m) = sched {
        for (i, d) in DAYS.iter().enumerate() {
            let on = days & (1 << i) != 0;
            // Sem nenhum dia a agenda não vale: o último não desmarca.
            if ui.button_ex(&format!("bk-d{i}"), rect(x + i as f32 * 58.0, y, 52.0, 34.0), d, on, true) && days ^ (1 << i) != 0 {
                sched = Schedule::Weekly(days ^ (1 << i), m);
            }
        }
        y += 44.0;
    }
    let mut sx = x;
    let mut field = |ui: &mut Ui, key: &str, label: &str, v: &mut u32, range: (u32, u32)| {
        ui.label(rect(sx, y, 130.0, 18.0), label, MUTED);
        let hit = ui.stepper(key, rect(sx, y + 20.0, 120.0, 34.0), v, range, 1, "");
        sx += 130.0;
        hit
    };
    match &mut sched {
        Schedule::Hours(n) => {
            field(ui, "bk-hours", "Horas", n, (1, 744));
        }
        Schedule::Daily(m) | Schedule::Weekly(_, m) => {
            let (mut h, mut mi) = (*m / 60, *m % 60);
            field(ui, "bk-hour", "Hora", &mut h, (0, 23));
            field(ui, "bk-min", "Minuto", &mut mi, (0, 59));
            *m = h * 60 + mi;
        }
        Schedule::Monthly(day, m) => {
            let (mut h, mut mi) = (*m / 60, *m % 60);
            field(ui, "bk-mday", "Dia", day, (1, 31));
            field(ui, "bk-hour", "Hora", &mut h, (0, 23));
            field(ui, "bk-min", "Minuto", &mut mi, (0, 59));
            *m = h * 60 + mi;
        }
        Schedule::OnChange | Schedule::Manual => {}
    }
    if !matches!(sched, Schedule::OnChange | Schedule::Manual) {
        y += 66.0;
    }
    if sched != f.sched {
        backup::set_schedule(f.id, sched);
        // A vigia só reage à próxima mudança: o que já espera vai agora.
        if sched == Schedule::OnChange {
            backup::run_folder(f.id);
        }
        app.bk.stale();
    }
    ui.c.text_raw(rect(x, y, w, 20.0), &next_text(&f, v.next), 13.0, TEXT2, Align::Left, Weight::Regular);
    y += 36.0;

    ui.title(rect(x, y, w, 20.0), "Não enviar");
    y += 28.0;
    if ui.button_ex("bk-files2", rect(x, y, 260.0, 34.0), "Escolher arquivos e pastas", false, !v.absent) {
        open_tree(app, f.id);
    }
    ui.c.text_raw(rect(x + 274.0, y, w - 274.0, 34.0), &backup_tree::count_text(&f.excl), 13.0, TEXT2, Align::Left, Weight::Regular);
    y += 46.0;
    ui.c.text(rect(x, y, w, 18.0), "Nomes de arquivo ou pasta; * e ? valem qualquer coisa.", 12.0, MUTED, Align::Left, Weight::Regular);
    y += 26.0;
    let mut drop = None;
    // As entradas com `\` são o que a árvore desmarcou: aqui ficam só os nomes.
    for (i, p) in f.excl.iter().enumerate().filter(|(_, p)| !p.starts_with('\\')) {
        ui.c.text_raw(rect(x + 8.0, y, w.min(420.0) - 48.0, 28.0), p, 13.0, TEXT2, Align::Left, Weight::Regular);
        let xr = rect(x + w.min(420.0) - 30.0, y + 2.0, 24.0, 24.0);
        let hov = ui.is_hover(xr);
        ui.c.icon(xr.x + 4.0, xr.y + 4.0, 16.0, ICON_X, if hov { WARN } else { MUTED });
        ui.tip(xr, "Tirar da lista");
        if ui.hit(&format!("bk-x{i}"), xr) {
            drop = Some(i);
        }
        y += 30.0;
    }
    ui.search("bk-pat", rect(x, y + 4.0, 280.0, 36.0), &mut app.bk.pattern, "Ex.: node_modules ou *.iso");
    if ui.button("bk-pat-add", rect(x + 290.0, y + 4.0, 130.0, 36.0), "Adicionar", false) {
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
    y += 48.0;
    if ui.button("bk-defaults", rect(x, y, 200.0, 34.0), "Voltar ao padrão", false) {
        // O padrão volta só nos nomes: o que a árvore desmarcou fica.
        let ticks = f.excl.iter().filter(|e| e.starts_with('\\')).cloned();
        backup::set_excl(f.id, DEFAULT_EXCL.iter().map(|s| s.to_string()).chain(ticks).collect());
        app.bk.stale();
    }
    ui.end_scroll();
    if let Some(i) = drop {
        let mut list = f.excl.clone();
        list.remove(i);
        backup::set_excl(f.id, list);
        app.bk.stale();
    }

    let ask = format!("bk-del{}", f.id);
    if ui.button("bk-del", rect(x, r.bottom() - 52.0, 200.0, 40.0), "Tirar do backup", false) {
        ui.ask(&ask, "Tirar esta pasta do backup?", "O Prisma para de enviar a pasta. O que já está no Drive fica lá, e nada muda no PC.");
    }
    if ui.answered(&ask) {
        backup::remove(f.id);
        app.bk.stale();
    }
}

fn account(ui: &mut Ui, app: &mut App, s: &Snapshot, b: Rect) {
    let top = rect(b.x, b.y, b.w, 214.0);
    ui.card(top);
    let x = top.x + 20.0;
    let w = top.w - 40.0;
    ui.title(rect(x, top.y + 16.0, w, 20.0), "Conta do Google");
    let (text, color) = if !s.has_client {
        ("Falta importar o cliente do Google: o arquivo JSON do app para computador.", WARN)
    } else if s.login_busy {
        ("Esperando o login no navegador…", ACCENT)
    } else if s.logged_in {
        ("Conectada.", ACCENT)
    } else {
        ("Desconectada. Entre para o Prisma poder enviar.", TEXT2)
    };
    ui.c.text_wrap(rect(x, top.y + 44.0, w, 40.0), text, 14.0, color, Weight::Regular);
    if let Some(e) = &s.login_error {
        ui.c.text_fit(rect(x, top.y + 84.0, w, 20.0), e, 13.0, WARN, Align::Left, Weight::Regular);
    }
    let by = top.y + 112.0;
    if ui.button("bk-client", rect(x, by, 190.0, 40.0), "Importar cliente", !s.has_client) {
        pick(app, PICK_CLIENT);
    }
    if ui.button_ex("bk-login", rect(x + 200.0, by, 150.0, 40.0), "Entrar", s.has_client && !s.logged_in, s.has_client && !s.logged_in && !s.login_busy) {
        backup::login();
        app.bk.stale();
    }
    if ui.button_ex("bk-logout", rect(x + 360.0, by, 150.0, 40.0), "Sair da conta", false, s.logged_in) {
        ui.ask("bk-logout-ask", "Sair da conta do Google?", "O backup para até você entrar de novo. O que está no Drive fica lá.");
    }
    if ui.answered("bk-logout-ask") {
        backup::logout();
        app.bk.stale();
    }
    ui.c.text_wrap(rect(x, by + 52.0, w, 40.0), "O Prisma só enxerga no Drive os arquivos que ele mesmo enviou, na pasta Prisma Backup.", 12.0, MUTED, Weight::Regular);

    let adv = rect(b.x, top.bottom() + 12.0, b.w, (b.bottom() - top.bottom() - 12.0).min(130.0));
    ui.card(adv);
    ui.title(rect(x, adv.y + 14.0, w, 20.0), "Avançado");
    ui.label(rect(x, adv.y + 44.0, 240.0, 18.0), "Arquivos ao mesmo tempo", MUTED);
    let mut threads = s.threads as u32;
    if ui.stepper("bk-threads", rect(x, adv.y + 66.0, 120.0, 34.0), &mut threads, (1, 16), 1, "") {
        backup::set_threads(threads as usize);
        app.bk.stale();
    }
    ui.label(rect(x + 270.0, adv.y + 44.0, 240.0, 18.0), "Tamanho do pedaço", MUTED);
    let names: Vec<String> = CHUNKS.iter().map(|c| format!("{c} {}", tr("MB"))).collect();
    let mut chunk = CHUNKS.iter().position(|&c| c >= s.chunk_mb).unwrap_or(CHUNKS.len() - 1);
    if ui.select("bk-chunk", rect(x + 270.0, adv.y + 66.0, 160.0, 34.0), &names, &mut chunk) {
        backup::set_chunk_mb(CHUNKS[chunk]);
        app.bk.stale();
    }
    ui.tip(rect(x + 270.0, adv.y + 66.0, 160.0, 34.0), "Arquivos grandes sobem em pedaços. Maior é mais rápido numa rede boa e gasta mais memória.");
}

/// Rodapé: o que o motor está fazendo, a velocidade, os erros e o Pausar.
fn progress(ui: &mut Ui, app: &mut App, s: &Snapshot, r: Rect) {
    let p = &s.progress;
    ui.card(r);
    let x = r.x + 16.0;
    let w = r.w - 32.0 - 150.0;
    if ui.button("bk-pause", rect(r.right() - 146.0, r.y + 12.0, 130.0, 36.0), if p.paused { "Continuar" } else { "Pausar" }, p.paused) {
        backup::pause(!p.paused);
        app.bk.stale();
    }
    let head = if p.paused {
        tr("Pausado").into_owned()
    } else if p.running && p.files_total > 0 {
        tr(&format!("Enviando: {} de {} arquivos", p.files_done, p.files_total)).into_owned()
    } else if p.running {
        tr("Conferindo as pastas…").into_owned()
    } else {
        match p.last {
            Some(t) => tr(&format!("Em espera. Última rodada: {}", date(local(t)))).into_owned(),
            None => tr("Em espera.").into_owned(),
        }
    };
    ui.c.text_raw(rect(x, r.y + 10.0, w, 20.0), &head, 14.0, TEXT, Align::Left, Weight::Semibold);

    let mut line = Vec::new();
    if p.running && p.bytes_total > 0 {
        line.push(tr(&format!("{} de {} enviados", size_text(p.bytes_done), size_text(p.bytes_total))).into_owned());
        if !p.paused {
            line.push(fmt_rate(p.rate as u64));
            if let Some(eta) = p.eta {
                line.push(tr(&left(eta)).into_owned());
            }
        }
    }
    let errors = match p.errors.len() {
        0 => None,
        1 => Some(tr("1 erro").into_owned()),
        n => Some(tr(&format!("{n} erros")).into_owned()),
    };
    // O que impediu a rodada vem antes dos números; os erros de arquivo vão no fim, com a lista na dica.
    let (text, color) = if let Some(why) = &p.problem {
        (tr(why).into_owned(), WARN)
    } else if let (Some(n), Some((path, why))) = (&errors, p.errors.first()) {
        line.push(format!("{n}: {path} — {}", tr(why)));
        (line.join(" · "), WARN)
    } else {
        (line.join(" · "), TEXT2)
    };
    let lr = rect(x, r.y + 34.0, w, 20.0);
    ui.c.text_raw(lr, &text, 13.0, color, Align::Left, Weight::Regular);
    if !p.errors.is_empty() {
        let mut tip: Vec<String> = p.errors.iter().take(12).map(|(path, why)| format!("{path} — {}", tr(why))).collect();
        if p.errors.len() > 12 {
            tip.push(tr(&format!("e mais {}", p.errors.len() - 12)).into_owned());
        }
        ui.tip(lr, &tip.join("\n"));
    }

    let bar = rect(x, r.y + 64.0, r.w - 32.0, 6.0);
    ui.c.round(bar, 3.0, SIDE);
    if p.running && p.bytes_total > 0 {
        let k = (p.bytes_done as f64 / p.bytes_total as f64).clamp(0.0, 1.0) as f32;
        ui.c.round(rect(bar.x, bar.y, bar.w * k, bar.h), 3.0, if p.paused { MUTED } else { ACCENT });
    }
}

/// Foto de teste (`--test-page=backup`, `backup-rules`, `backup-account`, `backup-tree`, `backup-tree-add`):
/// estado inventado.
#[cfg(debug_assertions)]
pub fn test_fill(d: &mut Data, page: &str) {
    let folder = |id, name: &str, root: &str, sched| Folder { id, root: root.into(), name: name.into(), rules: Rules::default(), excl: DEFAULT_EXCL.iter().map(|s| s.to_string()).collect(), sched, last: copylist::now() };
    d.folders = vec![
        folder(1, "Documentos", r"C:\Users\a\Documents", Schedule::Weekly(0b0111110, 20 * 60 + 30)),
        folder(2, "Fotos da viagem com um nome bem comprido", r"D:\Fotos\Fotos da viagem com um nome bem comprido", Schedule::OnChange),
        folder(3, "Projetos", r"E:\Projetos", Schedule::Manual),
    ];
    let tree = backup_tree::test_tree(page == "backup-tree-add", d.folders[0].excl.clone());
    if tree.id.is_some() {
        d.folders[0].excl = tree.excl.clone();
    }
    let view = |f: &Folder, absent, n: [usize; 4]| FolderView { id: f.id, name: f.name.clone(), root: f.root.clone(), absent, both: n[0], local_only: n[1], remote_only: n[2], pending: n[3], scanned: true, sched: f.sched, next: f.sched.next(f.last) };
    let views = vec![view(&d.folders[0], false, [12_480, 3, 27, 214]), view(&d.folders[1], false, [840, 0, 0, 0]), view(&d.folders[2], true, [0, 0, 112, 0])];
    d.items = [
        ("Contratos\\2026\\contrato de aluguel assinado.pdf", 2_400_000, Status::Pending),
        ("Notas\\lista.txt", 1_200, Status::Both),
        ("Videos\\gravação da reunião de planejamento do trimestre com a equipe inteira, versão final.mkv", 3_800_000_000, Status::Pending),
        ("Notas\\rascunho.docx", 48_000, Status::LocalOnly),
        ("Antigos\\relatorio-2019.xlsx", 310_000, Status::RemoteOnly),
    ]
    .into_iter()
    .map(|(rel, size, status)| Item { rel: rel.into(), size, status })
    .collect();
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
    d.snap = Some(Snapshot { folders: views, progress, has_client: true, logged_in: true, login_busy: false, login_error: None, threads: 6, chunk_mb: 32 });
    d.sel = 1;
    d.tab = match page {
        "backup-rules" => 1,
        "backup-account" => 2,
        _ => 0,
    };
    d.tree = page.starts_with("backup-tree").then_some(tree);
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
}

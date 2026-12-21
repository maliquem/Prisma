//! Aba Saves da página Backup (plano 5.5). Tudo passa por `saves::answer`, o mesmo caminho dos pedidos do
//! launcher; só `SaveSlots` espera a rede, e vai em outra thread.

use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::time::{Duration, Instant, UNIX_EPOCH};

use prisma_link::{fail, Reply, Request, SaveEmulator, SaveGame, SaveSlot, SaveState, SaveTarget, SteamMode};

use super::backup::{date, local, pick, PICK_SAVE_DEST, TAB_ACCOUNT};
use super::*;
use crate::backup::saves::{self, Overview, Row, SlotDiff, LABEL_MAX};
use crate::i18n::tr;
use crate::paste::size_text;
use crate::ui::gfx::measure;

/// Espera depois do último clique no número antes de mandar o N ao Drive (já gravado localmente na hora).
const KEEP_WAIT: Duration = Duration::from_millis(700);
const SLOT_H: f32 = 54.0;
const RESTORE: &str = "bk-sv-restore";
const BACK: &str = "bk-sv-back";

#[derive(Clone, Debug, PartialEq)]
enum Sel {
    General,
    Game(String),
    Emu(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Backup,
    EmuBackup,
    Restore,
    Edit,
    Download,
    /// N, modo da Steam, ligar e desligar.
    Config,
}

/// Um trabalho do motor que a tela espera. `name` é o jogo ou emulador (vazio: o geral).
#[derive(Clone)]
struct Task {
    job: u64,
    name: String,
    kind: Kind,
}

struct Slots {
    game: String,
    /// `Row::last` de quando a lista foi pedida: mudou, pede de novo.
    last: u64,
    stale: bool,
    rx: Option<Receiver<Reply>>,
    list: Option<Vec<SaveSlot>>,
    /// Código da falha.
    error: Option<String>,
}

/// O N que está sendo escolhido (`value` 0: o jogo volta ao geral).
struct KeepEdit {
    game: Option<SaveGame>,
    value: u32,
    at: Instant,
    job: Option<u64>,
}

struct Restore {
    game: SaveGame,
    slot: SaveSlot,
    asked: bool,
}

/// A nuvem da Steam vai trazer arquivos de volta (`steam_back`).
struct Back {
    /// `None`: veio de uma mudança no geral.
    game: Option<SaveGame>,
    /// Oferecer o modo "só o backup do Prisma"; com o backup do jogo desligado ele não seguraria a nuvem.
    offer: bool,
    files: Vec<String>,
    asked: bool,
}

#[derive(Default)]
pub struct State {
    over: Overview,
    sel: Option<Sel>,
    slots: Option<Slots>,
    /// Slot marcado na lista.
    slot: String,
    /// O nome que está sendo digitado para o slot marcado.
    naming: Option<String>,
    tasks: Vec<Task>,
    keep: Option<KeepEdit>,
    confirm: Option<Restore>,
    /// Jogo e slot esperando a pasta de destino.
    download: Option<(String, String)>,
    back: Option<Back>,
    /// Prévia de diferenças entre um slot e o save local atual.
    diff_slot: String,
    diff_rx: Option<Receiver<Result<SlotDiff, String>>>,
    diff_res: Option<Result<SlotDiff, String>>,
    /// Foto de teste: estado inventado, sem tocar no motor.
    test: bool,
}

/// O texto de um trabalho que falhou.
fn why(kind: Kind, code: &str) -> &'static str {
    match code {
        fail::NO_LOGIN => "Entre na conta do Google na aba Conta.",
        fail::DRIVE => "Não consegui falar com o Drive. Confira a internet e tente de novo.",
        fail::NOT_FOUND if matches!(kind, Kind::Backup | Kind::EmuBackup | Kind::Config) => "Nenhum arquivo de save achado neste PC.",
        fail::NOT_FOUND => "Esse backup não está mais no Drive.",
        fail::STEAM_OPEN if kind == Kind::Restore => "Feche a Steam e restaure de novo.",
        fail::STEAM_OPEN => "A nuvem da Steam só muda com a Steam fechada. O Prisma tenta de novo no próximo backup.",
        fail::INVALID => "Pedido recusado: confira o nome ou a pasta.",
        _ => "Não deu para concluir. O detalhe está no log do Prisma.",
    }
}

fn busy_text(kind: Kind) -> &'static str {
    match kind {
        Kind::Backup | Kind::EmuBackup => "Fazendo backup…",
        Kind::Restore => "Restaurando…",
        Kind::Download => "Baixando…",
        Kind::Edit | Kind::Config => "Salvando…",
    }
}

fn when(unix: u64) -> String {
    date(local(UNIX_EPOCH + Duration::from_secs(unix)))
}

/// Corpo do aviso de `steam_back`, já traduzido.
fn back_body(files: &[String], ask: &str) -> String {
    let mut list: Vec<String> = files.iter().take(8).cloned().collect();
    if files.len() > 8 {
        list.push(tr(&format!("e mais {}", files.len() - 8)).into_owned());
    }
    let head = tr("A Steam guarda na nuvem arquivos que não estão mais neste PC e vai trazê-los de volta:");
    format!("{head}\n{}\n\n{}", list.join("\n"), tr(ask))
}

impl State {
    pub fn refresh(&mut self) {
        if !self.test {
            self.over = saves::overview();
        }
    }

    /// Ao entrar na página: a lista do Drive é pedida de novo.
    pub fn stale(&mut self) {
        if let Some(s) = &mut self.slots {
            s.stale = true;
        }
    }

    fn game(&self, name: &str) -> Option<&Row> {
        self.over.games.iter().find(|r| r.target.name() == name)
    }

    fn stored(&self, name: &str) -> Option<SaveGame> {
        match &self.game(name)?.target {
            SaveTarget::Game(g) => Some(g.clone()),
            SaveTarget::Emulator(_) => None,
        }
    }

    fn busy(&self, name: &str) -> Option<Kind> {
        self.tasks.iter().find(|t| t.name == name).map(|t| t.kind)
    }

    /// Pede ao motor. Devolve o texto da recusa imediata. Em teste, nada.
    fn send(&mut self, name: &str, kind: Kind, req: Request) -> Option<&'static str> {
        if self.test {
            return None;
        }
        match saves::answer(&req)? {
            Reply::SaveJob { job, .. } => self.tasks.push(Task { job, name: name.into(), kind }),
            Reply::SaveConfig { job, steam_back, .. } => {
                if job != 0 {
                    self.tasks.push(Task { job, name: name.into(), kind });
                }
                self.over = saves::overview();
                if !steam_back.is_empty() {
                    let row = self.game(name);
                    let (game, offer) = match row {
                        Some(r) => (self.stored(name), r.on),
                        None => (None, true),
                    };
                    self.back = Some(Back { game, offer, files: steam_back, asked: false });
                }
            }
            Reply::Failed { code, .. } => return Some(why(kind, &code)),
            _ => {}
        }
        None
    }

    fn config(&mut self, target: Option<SaveTarget>, on: Option<bool>, steam_mode: Option<SteamMode>) -> Option<&'static str> {
        let name = target.as_ref().map_or(String::new(), |t| t.name().to_string());
        self.send(&name, Kind::Config, Request::SaveConfig { target, on, keep: None, steam_mode, pc: None })
    }

    /// O N escolhido para este alvo, ainda a caminho do Drive.
    fn keep_edit(&self, game: Option<&str>) -> Option<u32> {
        self.keep.as_ref().filter(|k| k.game.as_ref().map(|g| g.name.as_str()) == game).map(|k| k.value)
    }

    fn set_keep(&mut self, game: Option<SaveGame>, value: u32) {
        // Persiste imediatamente no disco local para nunca perder a escolha se o Prisma fechar antes de 700 ms.
        if !self.test {
            saves::set_pending_keep(game.as_ref().map(|g| g.name.as_str()), value);
            self.over = saves::overview();
        }
        // Trocou de alvo antes de o anterior sair: ele sai agora.
        if self.keep.as_ref().is_some_and(|k| k.job.is_none() && k.game != game) {
            self.flush_keep();
        }
        self.keep = Some(KeepEdit { game, value, at: Instant::now(), job: None });
    }

    fn flush_keep(&mut self) {
        let Some(k) = self.keep.take() else { return };
        let name = k.game.as_ref().map_or(String::new(), |g| g.name.clone());
        let before = self.tasks.len();
        let req = Request::SaveConfig { target: k.game.clone().map(SaveTarget::Game), on: None, keep: Some(k.value), steam_mode: None, pc: None };
        self.send(&name, Kind::Config, req);
        // Até o Drive responder, a tela mostra o escolhido (a leitura de lá passa pelo valor antigo).
        if self.tasks.len() > before {
            self.keep = Some(KeepEdit { job: self.tasks.last().map(|t| t.job), ..k });
        }
    }

    /// Um trabalho terminou: o aviso a mostrar.
    fn finish(&mut self, t: Task, state: SaveState) -> Option<String> {
        if self.keep.as_ref().is_some_and(|k| k.job == Some(t.job)) {
            self.keep = None;
        }
        self.over = saves::overview();
        if t.kind != Kind::Download {
            self.stale();
        }
        match state {
            SaveState::Done { slot, files, path, steam_back, .. } => match t.kind {
                Kind::Backup if slot.is_some() => Some(tr("Backup feito").into_owned()),
                Kind::Backup => Some(tr("O save não mudou desde o último backup").into_owned()),
                Kind::EmuBackup if files == 0 => Some(tr("Nada novo para enviar").into_owned()),
                Kind::EmuBackup if files == 1 => Some(tr("Backup feito: 1 arquivo").into_owned()),
                Kind::EmuBackup => Some(tr(&format!("Backup feito: {files} arquivos")).into_owned()),
                Kind::Restore if steam_back.is_empty() => Some(tr("Save restaurado").into_owned()),
                Kind::Restore => {
                    let offer = self.game(&t.name).is_some_and(|r| r.on);
                    self.back = Some(Back { game: self.stored(&t.name), offer, files: steam_back, asked: false });
                    Some(tr("Save restaurado. Veja o aviso da Steam na página Backup.").into_owned())
                }
                Kind::Download => path.map(|p| tr(&format!("Baixado: {p}")).into_owned()),
                Kind::Edit | Kind::Config => None,
            },
            SaveState::Failed { code, .. } => Some(tr(why(t.kind, &code)).into_owned()),
            _ => None,
        }
    }
}

/// A cada segundo, com a janela em qualquer página: manda o N escolhido e vê os trabalhos.
pub fn tick(app: &mut App) {
    let d = &mut app.bk.saves;
    if d.test {
        return;
    }
    if d.keep.as_ref().is_some_and(|k| k.job.is_none() && k.at.elapsed() >= KEEP_WAIT) {
        d.flush_keep();
    }
    let mut done = Vec::new();
    d.tasks.retain(|t| match saves::answer(&Request::SaveStatus { job: t.job }) {
        Some(Reply::SaveJob { state: SaveState::Busy, .. }) => true,
        Some(Reply::SaveJob { state, .. }) => {
            done.push((t.clone(), state));
            false
        }
        _ => false,
    });
    let mut say = None;
    for (t, state) in done {
        say = d.finish(t, state).or(say);
    }
    if let Some(text) = say {
        app.toast.info(&text);
    }
}

/// A pasta escolhida para baixar o slot.
pub fn picked(app: &mut App, path: &str) {
    let d = &mut app.bk.saves;
    let Some((game, slot)) = d.download.take() else { return };
    let req = Request::SaveDownload { game: game.clone(), slot, dest: path.into() };
    if let Some(why) = d.send(&game, Kind::Download, req) {
        app.toast.info(why);
    }
}

/// As perguntas desta aba: confirmar a restauração e o aviso da nuvem da Steam.
pub fn ask(ui: &mut Ui, app: &mut App) {
    let d = &mut app.bk.saves;
    let mut say = None;
    if let Some(r) = &mut d.confirm {
        if !r.asked {
            if !ui.asking() {
                r.asked = true;
                let text = format!("O save de {} neste PC vira o de {} ({}).", r.game.name, when(r.slot.taken_at), r.slot.pc);
                let body = tr(&text);
                let tail = tr("O save de agora fica guardado no Drive antes da troca. Feche o jogo antes.");
                ui.ask(RESTORE, "Restaurar este backup?", &format!("{body}\n\n{tail}"));
            }
        } else if ui.answered(RESTORE) {
            let (game, slot) = (r.game.clone(), r.slot.name.clone());
            d.confirm = None;
            let name = game.name.clone();
            say = d.send(&name, Kind::Restore, Request::SaveRestore { game, slot });
        } else if !ui.asking() {
            d.confirm = None;
        }
    } else if let Some(b) = &mut d.back {
        if !b.asked {
            if !ui.asking() {
                b.asked = true;
                let title = "A nuvem da Steam vai trazer arquivos de volta";
                if b.offer {
                    let question = if b.game.is_some() {
                        "Usar só o backup do Prisma neste jogo? A nuvem da Steam dele fica desligada e os arquivos não voltam. Responda antes de abrir a Steam."
                    } else {
                        "Usar só o backup do Prisma em todos que seguem o geral? A nuvem da Steam deles fica desligada e os arquivos não voltam. Responda antes de abrir a Steam."
                    };
                    ui.ask(BACK, title, &back_body(&b.files, question));
                } else {
                    let how = "Para ficar sem eles, ligue o backup deste jogo no modo \"Só o backup do Prisma\" antes de abrir a Steam.";
                    ui.notice(title, &back_body(&b.files, how));
                    d.back = None;
                }
            }
        } else if ui.answered(BACK) {
            let target = b.game.clone().map(SaveTarget::Game);
            d.back = None;
            say = d.config(target, None, Some(SteamMode::LauncherOnly));
        } else if !ui.asking() {
            d.back = None;
        }
    }
    if let Some(why) = say {
        app.toast.info(why);
    }
}

pub fn draw(ui: &mut Ui, app: &mut App, logged_in: bool, b: Rect) {
    if !logged_in {
        ui.card(b);
        ui.title(rect(b.x + 20.0, b.y + 18.0, b.w - 40.0, 22.0), "Saves dos jogos");
        let msg = "Entre na conta do Google para ver e guardar os saves.";
        let bh = Ui::banner_h((b.w - 40.0).min(520.0), "", msg);
        ui.banner(rect(b.x + 20.0, b.y + 50.0, (b.w - 40.0).min(520.0), bh), "", msg, WARN);
        if ui.button_prism("bk-sv-account", rect(b.x + 20.0, b.y + 62.0 + bh, 196.0, 38.0), "Abrir a aba Conta", true) {
            app.bk.tab = TAB_ACCOUNT;
            ui.s.needs_redraw = true;
        }
        return;
    }
    let d = &mut app.bk.saves;
    let known = match &d.sel {
        Some(Sel::General) => true,
        Some(Sel::Game(n)) => d.game(n).is_some(),
        Some(Sel::Emu(n)) => d.over.emus.iter().any(|r| r.target.name() == n),
        None => false,
    };
    if !known {
        let first = d.over.games.first().map(|r| Sel::Game(r.target.name().into()));
        let first = first.or_else(|| d.over.emus.first().map(|r| Sel::Emu(r.target.name().into())));
        d.sel = Some(first.unwrap_or(Sel::General));
    }
    let lw = (b.w * 0.27).clamp(236.0, 274.0);
    list(ui, d, rect(b.x, b.y, lw, b.h));
    let r = rect(b.x + lw + 12.0, b.y, b.w - lw - 12.0, b.h);
    ui.card(r);
    let say = match d.sel.clone() {
        Some(Sel::Game(n)) => game(ui, app, &n, r),
        Some(Sel::Emu(n)) => emulator(ui, d, &n, r),
        _ => general(ui, d, r),
    };
    if let Some(why) = say {
        app.toast.info(why);
    }
}

/// A coluna da esquerda: Geral, Jogos de PC e Emuladores.
fn list(ui: &mut Ui, d: &mut State, l: Rect) {
    ui.card(l);
    let a = rect(l.x + 8.0, l.y + 8.0, l.w - 16.0, l.h - 16.0);
    let none = d.over.games.is_empty() && d.over.emus.is_empty();
    let groups = [("Jogos de PC", &d.over.games, false), ("Emuladores", &d.over.emus, true)];
    let h: f32 = 42.0
        + groups.iter().filter(|g| !g.1.is_empty()).map(|g| 28.0 + g.1.len() as f32 * 50.0).sum::<f32>()
        + if none { 96.0 } else { 0.0 };
    ui.begin_scroll("bk-sv-list", a, h);
    let mut pick_sel = None;

    let general_r = rect(a.x, a.y, a.w, 36.0);
    let gen_sel = d.sel == Some(Sel::General);
    if gen_sel {
        ui.c.round(general_r, 8.0, CARD2);
        ui.c.round_line(general_r, 8.0, ACCENT.alpha(0.38), 1.0);
        ui.c.round(rect(general_r.x + 2.0, general_r.y + 7.0, 3.0, general_r.h - 14.0), 1.5, ACCENT);
    } else if ui.is_hover(general_r) {
        ui.c.round(general_r, 8.0, CARD2);
        ui.c.round_line(general_r, 8.0, BORDER2.alpha(0.65), 1.0);
    }
    if ui.hit("bk-sv-general", general_r) {
        pick_sel = Some(Sel::General);
    }
    ui.c.text_fit(rect(general_r.x + 12.0, general_r.y, general_r.w - 24.0, general_r.h), "Geral", 13.5, TEXT, Align::Left, Weight::Semibold);

    let mut y = a.y + 42.0;
    for (head, rows, emu) in groups {
        if rows.is_empty() {
            continue;
        }
        ui.c.text(rect(a.x + 10.0, y + 4.0, a.w - 20.0, 18.0), head, 11.5, MUTED, Align::Left, Weight::Semibold);
        y += 26.0;
        for (i, row) in rows.iter().enumerate() {
            let name = row.target.name();
            let sel = if emu { Sel::Emu(name.into()) } else { Sel::Game(name.into()) };
            let r = rect(a.x, y, a.w, 46.0);
            let is_sel = d.sel.as_ref() == Some(&sel);
            if is_sel {
                ui.c.round(r, 8.0, CARD2);
                ui.c.round_line(r, 8.0, ACCENT.alpha(0.38), 1.0);
                ui.c.round(rect(r.x + 2.0, r.y + 8.0, 3.0, r.h - 16.0), 1.5, ACCENT);
            } else if ui.is_hover(r) {
                ui.c.round(r, 8.0, CARD2);
                ui.c.round_line(r, 8.0, BORDER2.alpha(0.65), 1.0);
            }
            if ui.hit(&format!("bk-sv-{emu}{i}"), r) {
                pick_sel = Some(sel);
            }
            ui.c.text_fit_raw(rect(r.x + 12.0, r.y + 5.0, r.w - 24.0, 19.0), name, 13.0, TEXT, Align::Left, if is_sel { Weight::Semibold } else { Weight::Regular });
            let last = if row.last == 0 { tr("sem backup").into_owned() } else { when(row.last) };
            let note = format!("{} · {last}", tr(if row.on { "Ligado" } else { "Desligado" }));
            ui.c.text_fit_raw(rect(r.x + 12.0, r.y + 24.0, r.w - 24.0, 17.0), &note, 11.5, if row.on { OK } else { MUTED }, Align::Left, Weight::Regular);
            ui.tip(r, name);
            y += 50.0;
        }
    }
    if none {
        ui.c.text_wrap(rect(a.x + 12.0, y + 8.0, a.w - 24.0, 80.0), "Nenhum jogo ainda. Ligue o backup de saves no Prisma Launcher: o jogo aparece aqui.", 13.0, MUTED, Weight::Regular);
    }
    ui.end_scroll();
    if let Some(s) = pick_sel {
        if d.sel.as_ref() != Some(&s) {
            d.sel = Some(s);
            d.slot.clear();
            d.naming = None;
            d.diff_slot.clear();
            d.diff_rx = None;
            d.diff_res = None;
            ui.reset_scroll("bk-sv-slots");
            ui.s.needs_redraw = true;
        }
    }
}

/// Linha de interruptor pílula em cartão obsidian.
fn switch_card(ui: &mut Ui, key: &str, r: Rect, label: &str, val: &mut bool) -> bool {
    let hov = ui.is_hover(r);
    ui.c.round(r, 9.0, if hov { CARD2 } else { BG.alpha(0.65) });
    ui.c.round_line(r, 9.0, if *val { ACCENT.alpha(0.32) } else if hov { BORDER2 } else { BORDER }, 1.0);
    ui.switch_right(key, r.inset_xy(12.0, 0.0), label, val)
}

/// Título, subtítulo do último backup, "Fazer backup agora" (`button_prism`) e switch pílula de ligar.
/// Devolve `(backup_agora, novo_ligado, next_y)`.
fn head(ui: &mut Ui, r: Rect, row: &Row, busy: Option<Kind>, check: &str) -> (bool, Option<bool>, f32) {
    let x = r.x + 18.0;
    let w = r.w - 36.0;
    let btn_w = (measure("Fazer backup agora", 13.5, Weight::Semibold, None).0 + 28.0).clamp(152.0, 186.0);
    let title_w = (w - btn_w - 12.0).max(120.0);
    let title_r = rect(x, r.y + 14.0, title_w, 22.0);
    ui.c.text_fit_raw(title_r, row.target.name(), 15.5, TEXT, Align::Left, Weight::Semibold);
    ui.tip(title_r, row.target.name());

    let (line, color) = match busy {
        Some(k) => (tr(busy_text(k)).into_owned(), ACCENT),
        None if row.last == 0 => (tr("Ainda sem backup neste PC").into_owned(), MUTED),
        None => (tr(&format!("Último backup neste PC: {}", when(row.last))).into_owned(), MUTED),
    };
    ui.c.text_fit_raw(rect(x, r.y + 38.0, title_w, 18.0), &line, 12.0, color, Align::Left, Weight::Regular);

    let now = ui.button_prism("bk-sv-now", rect(r.right() - 18.0 - btn_w, r.y + 16.0, btn_w, 36.0), "Fazer backup agora", busy.is_none());

    let mut on = row.on;
    let toggled = switch_card(ui, "bk-sv-on", rect(x, r.y + 64.0, w, 38.0), check, &mut on);
    (now, toggled.then_some(on), r.y + 112.0)
}

fn game(ui: &mut Ui, app: &mut App, name: &str, r: Rect) -> Option<&'static str> {
    let d = &mut app.bk.saves;
    let row = d.game(name)?.clone();
    let stored = d.stored(name)?;
    let busy = d.busy(name);
    let target = SaveTarget::Game(stored.clone());
    let mut say = None;
    let (now, toggled, mut y) = head(ui, r, &row, busy, "Fazer backup dos saves deste jogo");
    if now {
        say = say.or(d.send(name, Kind::Backup, Request::SaveBackup { target: target.clone() }));
        ui.s.needs_redraw = true;
    }
    if let Some(on) = toggled {
        say = say.or(d.config(Some(target.clone()), Some(on), None));
        ui.s.needs_redraw = true;
    }

    let x = r.x + 18.0;
    let w = r.w - 36.0;

    // Banner de conflito / estado pendente da nuvem da Steam.
    let only = row.steam_mode.unwrap_or(d.over.steam_mode) == SteamMode::LauncherOnly;
    let conflict_n = d
        .back
        .as_ref()
        .filter(|b| b.game.as_ref().is_none_or(|g| g.name == name))
        .map_or(0, |b| b.files.len());
    if conflict_n > 0 {
        let msg = if conflict_n == 1 {
            tr("1 arquivo pode ser restaurado pela Steam ao abrir o jogo.").into_owned()
        } else {
            tr(&format!("{conflict_n} arquivos podem ser restaurados pela Steam ao abrir o jogo.")).into_owned()
        };
        let bh = Ui::banner_h(w, "Conflito da nuvem da Steam", &msg);
        ui.banner(rect(x, y, w, bh), "Conflito da nuvem da Steam", &msg, WARN);
        y += bh + 10.0;
    } else if stored.steam_appid != 0 && ((row.steam_off && !(row.on && only)) || (row.on && !row.steam_off && only)) {
        let msg = if row.steam_off {
            "A nuvem da Steam deste jogo religa quando a Steam estiver fechada."
        } else {
            "A nuvem da Steam deste jogo desliga quando a Steam estiver fechada."
        };
        let bh = Ui::banner_h(w, "", msg);
        ui.banner(rect(x, y, w, bh), "", msg, WARN);
        y += bh + 10.0;
    }

    // Grade de 2 cartões: Slots no Drive + Nuvem da Steam.
    let own = d.keep_edit(Some(name)).unwrap_or(row.keep.unwrap_or(0));
    let default = d.keep_edit(None).filter(|&k| k > 0).unwrap_or(d.over.keep);
    let side_by_side = w >= 480.0;
    let card_h = 94.0;
    let (left_r, right_r) = if side_by_side {
        let hw = ((w - 10.0) / 2.0).floor();
        (rect(x, y, hw, card_h), rect(x + hw + 10.0, y, w - hw - 10.0, card_h))
    } else {
        (rect(x, y, w, card_h), rect(x, y + card_h + 8.0, w, card_h))
    };

    // Cartão esquerdo: Slots no Drive (stepper + switch pílula "Usar o geral").
    ui.c.round(left_r, 10.0, BG);
    ui.c.round_line(left_r, 10.0, BORDER, 1.0);
    ui.c.text_fit(rect(left_r.x + 12.0, left_r.y + 8.0, left_r.w - 24.0, 16.0), "Slots no Drive", 12.0, MUTED, Align::Left, Weight::Semibold);
    let mut n = if own == 0 { default } else { own };
    if ui.stepper("bk-sv-keep", rect(left_r.x + 12.0, left_r.y + 28.0, 118.0, 32.0), &mut n, (1, 1000), 1, "") {
        d.set_keep(Some(stored.clone()), n);
        ui.s.needs_redraw = true;
    }
    let mut general = own == 0;
    let use_gen_lbl = format!("{} ({default})", tr("Usar o geral"));
    let sw_r = if left_r.w >= 310.0 {
        rect(left_r.x + 140.0, left_r.y + 28.0, left_r.w - 152.0, 32.0)
    } else {
        rect(left_r.x + 12.0, left_r.y + 64.0, left_r.w - 24.0, 24.0)
    };
    if ui.switch("bk-sv-keep-general", sw_r, &use_gen_lbl, &mut general) {
        d.set_keep(Some(stored.clone()), if general { 0 } else { default });
        ui.s.needs_redraw = true;
    }

    // Cartão direito: Nuvem da Steam.
    ui.c.round(right_r, 10.0, BG);
    ui.c.round_line(right_r, 10.0, BORDER, 1.0);
    if stored.steam_appid != 0 {
        let cap = format!("{} (AppID {})", tr("Nuvem da Steam"), stored.steam_appid);
        ui.c.text_fit_raw(rect(right_r.x + 12.0, right_r.y + 8.0, right_r.w - 24.0, 16.0), &cap, 12.0, MUTED, Align::Left, Weight::Semibold);
        let modes = [SteamMode::General, SteamMode::Together, SteamMode::LauncherOnly];
        let names: Vec<String> = ["Igual ao geral", "Junto com a nuvem da Steam", "Só o backup do Prisma"].iter().map(|s| tr(s).into_owned()).collect();
        let mut sel = modes.iter().position(|&m| Some(m) == row.steam_mode).unwrap_or(0);
        if ui.select("bk-sv-steam", rect(right_r.x + 12.0, right_r.y + 28.0, (right_r.w - 24.0).min(280.0), 32.0), &names, &mut sel) {
            say = say.or(d.config(Some(target.clone()), None, Some(modes[sel])));
            ui.s.needs_redraw = true;
        }
        let note = if !only {
            "A Steam continua sincronizando. Para restaurar, feche a Steam."
        } else {
            "Com o backup ligado, a nuvem da Steam deste jogo fica desligada."
        };
        ui.c.text_fit(rect(right_r.x + 12.0, right_r.y + 64.0, right_r.w - 24.0, 22.0), note, 11.5, MUTED, Align::Left, Weight::Regular);
    } else {
        ui.c.text_fit(rect(right_r.x + 12.0, right_r.y + 8.0, right_r.w - 24.0, 16.0), "Nuvem da Steam", 12.0, MUTED, Align::Left, Weight::Semibold);
        ui.c.text_wrap(
            rect(right_r.x + 12.0, right_r.y + 30.0, right_r.w - 24.0, right_r.h - 36.0),
            "Jogo fora da Steam — sincronização gerenciada diretamente pelo Prisma no Google Drive.",
            12.0,
            MUTED,
            Weight::Regular,
        );
    }

    let slots_y = right_r.bottom() + 14.0;
    slots(ui, app, &stored, &row, busy, r, slots_y).or(say)
}

/// A lista dos slots no Drive com badges semânticos e botões de ação.
fn slots(ui: &mut Ui, app: &mut App, game: &SaveGame, row: &Row, busy: Option<Kind>, r: Rect, y: f32) -> Option<&'static str> {
    let d = &mut app.bk.saves;
    let name = game.name.as_str();
    if d.slots.as_ref().is_none_or(|s| s.game != name) {
        d.slots = Some(Slots { game: name.into(), last: row.last, stale: true, rx: None, list: None, error: None });
    }
    let test = d.test;
    let Some(s) = &mut d.slots else { return None };
    if let Some(rx) = &s.rx {
        match rx.try_recv() {
            Ok(Reply::SaveSlots { slots }) => {
                (s.list, s.error, s.rx) = (Some(slots), None, None);
                // A leitura do Drive traz o N que outro PC possa ter mudado.
                d.over = saves::overview();
                ui.s.needs_redraw = true;
            }
            Ok(Reply::Failed { code, .. }) => (s.error, s.rx) = (Some(code), None),
            Ok(_) | Err(TryRecvError::Disconnected) => (s.error, s.rx) = (Some(fail::FAILED.into()), None),
            Err(TryRecvError::Empty) => {}
        }
    }
    let Some(s) = &mut d.slots else { return None };
    if !test && s.rx.is_none() && (s.stale || s.last != row.last) {
        let (tx, rx) = channel();
        let game = name.to_string();
        std::thread::spawn(move || {
            if let Some(reply) = saves::answer(&Request::SaveSlots { game }) {
                let _ = tx.send(reply);
            }
        });
        (s.rx, s.stale, s.last, s.error) = (Some(rx), false, row.last, None);
    }
    let loading = s.rx.is_some();

    let x = r.x + 18.0;
    let w = r.w - 36.0;
    if let Some(rx) = &d.diff_rx {
        match rx.try_recv() {
            Ok(res) => {
                d.diff_res = Some(res);
                d.diff_rx = None;
                ui.s.needs_redraw = true;
            }
            Err(TryRecvError::Disconnected) => {
                d.diff_rx = None;
            }
            Err(TryRecvError::Empty) => {}
        }
    }
    let show_diff = !d.slot.is_empty() && d.diff_slot == d.slot && (d.diff_rx.is_some() || d.diff_res.is_some());
    let diff_h = if show_diff { 46.0 } else { 0.0 };
    let slots = s.list.clone().unwrap_or_default();
    let heading = if s.list.is_some() {
        format!("{} ({})", tr("Backups no Drive"), slots.len())
    } else {
        tr("Backups no Drive").into_owned()
    };
    ui.c.text_fit_raw(rect(x, y, (w - 146.0).max(100.0), 26.0), &heading, 14.0, TEXT, Align::Left, Weight::Semibold);
    if ui.button_ex("bk-sv-reload", rect(r.right() - 18.0 - 132.0, y - 2.0, 132.0, 28.0), "Atualizar lista", false, !loading) {
        s.stale = true;
        ui.s.needs_redraw = true;
    }

    let list = rect(r.x + 10.0, y + 34.0, r.w - 20.0, (r.bottom() - y - 34.0 - 62.0 - diff_h).max(56.0));
    let note = if let Some(code) = &s.error {
        Some((why(Kind::Edit, code), WARN))
    } else if s.list.is_none() {
        Some(("Lendo o Drive…", MUTED))
    } else if slots.is_empty() {
        Some(("Nenhum backup deste jogo no Drive ainda.", MUTED))
    } else {
        None
    };
    if let Some((text, color)) = note {
        ui.c.text_wrap(rect(x, list.y + 8.0, w, 40.0), text, 13.5, color, Weight::Regular);
    } else {
        ui.begin_rows("bk-sv-slots", list, slots.len() as f32 * SLOT_H);
        let first = (ui.scroll_y() / SLOT_H).max(0.0) as usize;
        let visible = (list.h / SLOT_H) as usize + 2;
        for (i, slot) in slots.iter().enumerate().skip(first).take(visible) {
            let q = rect(list.x, list.y + i as f32 * SLOT_H, list.w, SLOT_H - 4.0);
            let sel = d.slot == slot.name;
            if sel {
                ui.c.round(q, 8.0, CARD2);
                ui.c.round_line(q, 8.0, ACCENT.alpha(0.38), 1.0);
                ui.c.round(rect(q.x + 2.0, q.y + 9.0, 3.0, q.h - 18.0), 1.5, ACCENT);
            } else if ui.is_hover(q) {
                ui.c.round(q, 8.0, CARD2);
                ui.c.round_line(q, 8.0, BORDER2.alpha(0.6), 1.0);
            } else {
                ui.c.round(q, 8.0, BG.alpha(0.45));
                ui.c.round_line(q, 8.0, BORDER.alpha(0.55), 1.0);
            }
            if ui.hit(&format!("bk-sv-s{i}"), q) && d.slot != slot.name {
                d.slot = slot.name.clone();
                d.naming = None;
                ui.s.needs_redraw = true;
            }

            // Badges individuais alinhados à direita.
            let mut tags: Vec<(&str, Color, f32)> = Vec::new();
            for (flag, lbl, col) in [
                (slot.pinned, "Fixado", ACCENT),
                (slot.before_restore, "Antes de restaurar", WARN),
                (slot.same_as_local, "Igual a este PC", OK),
            ] {
                if flag {
                    let bw = (measure(lbl, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
                    tags.push((lbl, col, bw));
                }
            }
            let tags_total: f32 = if tags.is_empty() {
                0.0
            } else {
                tags.iter().map(|t| t.2).sum::<f32>() + (tags.len() as f32 - 1.0) * 6.0 + 10.0
            };

            let taken = when(slot.taken_at);
            let title = slot.label.as_deref().unwrap_or(&taken);
            let title_w = (q.w - 24.0 - tags_total).max(80.0);
            ui.c.text_fit_raw(rect(q.x + 12.0, q.y + 6.0, title_w, 20.0), title, 13.5, TEXT, Align::Left, Weight::Semibold);

            let mut bx = q.right() - 10.0;
            for &(lbl, col, bw) in tags.iter().rev() {
                bx -= bw;
                if bx > q.x + 92.0 {
                    ui.badge(bx, q.y + 15.0, 20.0, lbl, col);
                }
                bx -= 6.0;
            }

            let mut sub = format!("{} · {}", slot.pc, size_text(slot.size));
            if slot.label.is_some() {
                sub = format!("{taken} · {sub}");
            }
            ui.c.text_fit_raw(rect(q.x + 12.0, q.y + 27.0, title_w, 17.0), &sub, 11.5, MUTED, Align::Left, Weight::Regular);
            if slot.label.is_some() {
                ui.tip(q, title);
            }
        }
        ui.end_scroll();
    }

    if show_diff {
        let dy = r.bottom() - 50.0 - 9.0 - diff_h + 2.0;
        let dr = rect(x, dy, w, 38.0);
        if d.diff_rx.is_some() {
            ui.banner(dr, "", "Comparando slot com o save local…", ACCENT);
        } else if let Some(res) = &d.diff_res {
            match res {
                Ok(df) => {
                    let mut txt = format!(
                        "+{} {} · ~{} {} · -{} {} · {} {}",
                        df.added.len(),
                        tr("novos"),
                        df.modified.len(),
                        tr("modificados"),
                        df.removed.len(),
                        tr("removidos"),
                        df.unchanged,
                        tr("iguais")
                    );
                    if df.registry_keys > 0 {
                        txt.push_str(&format!(" · {} {}", df.registry_keys, tr("chave(s) HKCU")));
                    }
                    let col = if df.added.is_empty() && df.modified.is_empty() && df.removed.is_empty() { OK } else { ACCENT };
                    ui.banner(dr, "", &txt, col);
                    let mut tip_lines = Vec::new();
                    for a in df.added.iter().take(6) {
                        tip_lines.push(format!("+ {a}"));
                    }
                    for m in df.modified.iter().take(6) {
                        tip_lines.push(format!("~ {m}"));
                    }
                    for rm in df.removed.iter().take(6) {
                        tip_lines.push(format!("- {rm}"));
                    }
                    if !tip_lines.is_empty() {
                        ui.tip(dr, &tip_lines.join("\n"));
                    }
                }
                Err(e) => {
                    ui.banner(dr, "", e, WARN);
                }
            }
        }
    }

    let by = r.bottom() - 50.0;
    ui.c.line(x, by - 9.0, r.right() - 18.0, by - 9.0, LINE, 1.0);
    let marked = slots.iter().find(|s| s.name == d.slot).cloned();
    let mut say = None;
    if let (Some(slot), Some(text)) = (&marked, &mut d.naming) {
        let ok_w = 118.0;
        let no_w = 104.0;
        let field = rect(x, by, (w - ok_w - no_w - 16.0).max(120.0), 36.0);
        ui.search("bk-sv-label", field, text, "Nome deste backup (vazio tira o nome)");
        if let Some((at, _)) = text.char_indices().nth(LABEL_MAX) {
            text.truncate(at);
        }
        let label = text.clone();
        if ui.button_tone("bk-sv-label-ok", rect(r.right() - 18.0 - no_w - 8.0 - ok_w, by, ok_w, 36.0), "Salvar nome", OK, busy.is_none()) {
            d.naming = None;
            say = d.send(name, Kind::Edit, Request::SaveSlotEdit { game: name.into(), slot: slot.name.clone(), label: Some(label), pinned: None });
            ui.s.needs_redraw = true;
        }
        if ui.button("bk-sv-label-no", rect(r.right() - 18.0 - no_w, by, no_w, 36.0), "Cancelar", false) {
            d.naming = None;
            ui.s.needs_redraw = true;
        }
        return say;
    }

    let bw = ((w - 32.0) / 5.0).floor();
    let at = |i: usize| rect(x + i as f32 * (bw + 8.0), by, bw, 36.0);
    let free = marked.is_some() && busy.is_none();
    let pinned = marked.as_ref().is_some_and(|s| s.pinned);
    let restore = ui.button_tone("bk-sv-restore-go", at(0), "Restaurar", OK, free);
    let compare = ui.button_ex("bk-sv-diff", at(1), "Comparar", false, free && d.diff_rx.is_none());
    ui.tip(at(1), "Mostra arquivos novos, modificados e removidos em relação ao save local atual.");
    let download = ui.button_ex("bk-sv-download", at(2), "Baixar", false, free);
    let rename = ui.button_ex("bk-sv-rename", at(3), "Dar nome", false, free);
    let pin = ui.button_ex("bk-sv-pin", at(4), if pinned { "Desafixar" } else { "Fixar" }, false, free);
    ui.tip(at(4), "Backup fixo nunca é apagado e não conta no número de slots.");

    let slot = marked?;
    if restore {
        d.confirm = Some(Restore { game: game.clone(), slot: slot.clone(), asked: false });
        ui.s.needs_redraw = true;
    }
    if compare && !d.test {
        d.diff_slot = slot.name.clone();
        d.diff_res = None;
        d.diff_rx = Some(saves::preview_slot_diff(game.clone(), slot.name.clone()));
        ui.s.needs_redraw = true;
    }
    if rename {
        d.naming = Some(slot.label.clone().unwrap_or_default());
        crate::ui::focus_on(&mut ui.s, "bk-sv-label");
        ui.s.needs_redraw = true;
    }
    if pin {
        say = d.send(name, Kind::Edit, Request::SaveSlotEdit { game: name.into(), slot: slot.name.clone(), label: None, pinned: Some(!pinned) });
        ui.s.needs_redraw = true;
    }
    if download {
        d.download = Some((name.into(), slot.name));
        pick(app, PICK_SAVE_DEST);
    }
    say
}

fn emulator(ui: &mut Ui, d: &mut State, name: &str, r: Rect) -> Option<&'static str> {
    let row = d.over.emus.iter().find(|r| r.target.name() == name)?.clone();
    let SaveTarget::Emulator(emu) = &row.target else { return None };
    let SaveEmulator { saves: dir, states, .. } = emu;
    let mut say = None;
    let (now, toggled, mut y) = head(ui, r, &row, d.busy(name), "Fazer backup dos saves deste emulador");
    if now {
        say = d.send(name, Kind::EmuBackup, Request::SaveBackup { target: row.target.clone() });
        ui.s.needs_redraw = true;
    }
    if let Some(on) = toggled {
        say = say.or(d.config(Some(row.target.clone()), Some(on), None));
        ui.s.needs_redraw = true;
    }

    let x = r.x + 18.0;
    let w = r.w - 36.0;
    for (label, path) in [("Pasta dos saves", dir), ("Pasta dos save states", states)] {
        if path.is_empty() {
            continue;
        }
        ui.label(rect(x, y, w, 18.0), label, MUTED);
        let pr = rect(x, y + 20.0, w, 34.0);
        ui.c.round(pr, 8.0, BG);
        ui.c.round_line(pr, 8.0, BORDER, 1.0);
        ui.c.text_raw(pr.inset_xy(10.0, 0.0), path, 12.5, TEXT2, Align::Left, Weight::Regular);
        ui.tip(pr, path);
        y += 64.0;
    }
    ui.c.text_wrap(
        rect(x, y + 4.0, w, 56.0),
        "Emuladores não têm slots: sobe o que é novo ou mais novo que o do Drive, e o arquivo de lá é substituído.",
        12.5,
        MUTED,
        Weight::Regular,
    );
    say
}

fn general(ui: &mut Ui, d: &mut State, r: Rect) -> Option<&'static str> {
    let x = r.x + 18.0;
    let w = r.w - 36.0;
    let mut say = None;
    ui.title(rect(x, r.y + 16.0, w, 24.0), "Geral (Saves no Drive)");

    let box1 = rect(x, r.y + 52.0, w, 96.0);
    ui.c.round(box1, 10.0, BG);
    ui.c.round_line(box1, 10.0, BORDER, 1.0);
    ui.label(rect(box1.x + 14.0, box1.y + 10.0, box1.w - 28.0, 18.0), "Slots por jogo no Drive", MUTED);
    let mut n = d.keep_edit(None).unwrap_or(d.over.keep);
    if ui.stepper("bk-sv-keep-all", rect(box1.x + 14.0, box1.y + 32.0, 128.0, 32.0), &mut n, (1, 1000), 1, "") {
        d.set_keep(None, n);
        ui.s.needs_redraw = true;
    }
    ui.c.text_fit(rect(box1.x + 14.0, box1.y + 70.0, box1.w - 28.0, 18.0), "Vale em todos os PCs. Cada jogo pode ter o próprio número.", 12.0, MUTED, Align::Left, Weight::Regular);

    let modes = [SteamMode::Together, SteamMode::LauncherOnly];
    let names: Vec<String> = ["Junto com a nuvem da Steam", "Só o backup do Prisma"].iter().map(|s| tr(s).into_owned()).collect();
    let mut sel = usize::from(d.over.steam_mode == SteamMode::LauncherOnly);
    let note = if sel == 0 {
        "A Steam sincroniza entre os PCs e o Prisma só guarda os backups. Restaurar desliga a nuvem do jogo até a Steam fechar."
    } else {
        "A nuvem da Steam dos jogos com backup fica desligada, e o Prisma sincroniza o save antes de o jogo abrir."
    };
    let nh = measure(note, 12.0, Weight::Regular, Some((w - 28.0).max(120.0))).1.ceil().max(24.0);
    let box2 = rect(x, box1.bottom() + 12.0, w, 82.0 + nh);
    ui.c.round(box2, 10.0, BG);
    ui.c.round_line(box2, 10.0, BORDER, 1.0);
    ui.label(rect(box2.x + 14.0, box2.y + 10.0, box2.w - 28.0, 18.0), "Nuvem da Steam", MUTED);
    if ui.select("bk-sv-steam-all", rect(box2.x + 14.0, box2.y + 32.0, (box2.w - 28.0).min(300.0), 34.0), &names, &mut sel) {
        say = d.config(None, None, Some(modes[sel]));
        ui.s.needs_redraw = true;
    }
    ui.c.text_wrap(rect(box2.x + 14.0, box2.y + 72.0, box2.w - 28.0, nh + 4.0), note, 12.0, MUTED, Weight::Regular);
    say
}

/// Fotos de teste (`--test-page=backup-saves`, `-empty`, `-login`, `-restoring`, `-ask`, `-back`, `-emu`,
/// `-general`, `-naming`, `-loading`, `-error`, `-long`): estado inventado.
#[cfg(debug_assertions)]
pub fn test_fill(d: &mut State, page: &str) {
    let page = page.strip_prefix("backup-saves").unwrap_or_default();
    let long = "The Witcher 3: Wild Hunt – Complete Edition com um nome de jogo bem comprido de verdade";
    let now = std::time::SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let row = |target, on, last, keep, steam_mode| Row { target, on, last, keep, steam_mode, steam_off: false };
    let game = |name: &str, appid| SaveTarget::Game(SaveGame { name: name.into(), steam_appid: appid, ..Default::default() });
    let emu = |name: &str| SaveTarget::Emulator(SaveEmulator { name: name.into(), saves: format!(r"D:\Emuladores\{name}\memcards"), states: format!(r"D:\Emuladores\{name}\uma pasta de save states com um caminho bem comprido para ver o corte\sstates"), ..Default::default() });
    d.over = Overview {
        keep: 10,
        steam_mode: SteamMode::Together,
        games: vec![
            row(game(long, 292030), true, now - 3_600, Some(25), Some(SteamMode::LauncherOnly)),
            row(game("Hollow Knight", 367520), true, now - 86_400, None, None),
            row(game("Celeste", 0), false, 0, None, None),
        ],
        emus: vec![row(emu("DuckStation"), true, now - 7_200, None, None), row(emu("PCSX2"), false, 0, None, None)],
    };
    let slot = |i: u64, label: Option<&str>, pinned, before_restore, same_as_local| SaveSlot {
        name: format!("slot {i}"),
        taken_at: now - i * 90_000,
        pc: if i % 3 == 0 { "NOTEBOOK-DA-SALA".into() } else { "DESKTOP".into() },
        size: 1_200_000 + i * 310_000,
        before_restore,
        same_as_local,
        label: label.map(str::to_string),
        pinned,
    };
    let mut list = vec![
        slot(0, None, false, false, true),
        slot(1, Some("Antes do chefe final, com a espada de prata e tudo"), true, false, false),
        slot(2, None, false, true, false),
        slot(3, Some("um nome de sessenta letras para ver onde o corte acontece!!"), true, true, true),
    ];
    list.extend((4..14).map(|i| slot(i, None, false, false, false)));
    d.sel = Some(match page {
        "-emu" => Sel::Emu("DuckStation".into()),
        "-general" | "-empty" => Sel::General,
        _ => Sel::Game(long.into()),
    });
    if page == "-empty" {
        d.over.games.clear();
        d.over.emus.clear();
    }
    let loaded = !matches!(page, "-loading" | "-error");
    d.slots = Some(Slots { game: long.into(), last: now - 3_600, stale: false, rx: None, list: loaded.then_some(list.clone()), error: (page == "-error").then(|| fail::DRIVE.into()) });
    if matches!(page, "-restoring" | "-ask" | "-naming" | "-long") {
        d.slot = "slot 1".into();
    }
    if page == "-restoring" {
        d.tasks = vec![Task { job: 1, name: long.into(), kind: Kind::Restore }];
    }
    if page == "-naming" {
        d.naming = list[1].label.clone();
    }
    let stored = d.stored(long);
    if page == "-ask" {
        d.confirm = stored.clone().map(|game| Restore { game, slot: list[1].clone(), asked: false });
    }
    if page == "-back" {
        let files = (1..=11).map(|i| format!("gamesaves\\um_save_com_nome_comprido_para_a_caixa_de_aviso_{i:02}.sav")).collect();
        d.back = Some(Back { game: stored, offer: true, files, asked: false });
    }
    d.test = true;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn avisos() {
        assert_ne!(why(Kind::Backup, fail::NOT_FOUND), why(Kind::Restore, fail::NOT_FOUND));
        assert_ne!(why(Kind::Restore, fail::STEAM_OPEN), why(Kind::Config, fail::STEAM_OPEN));
        let files: Vec<String> = (0..11).map(|i| format!("{i}.sav")).collect();
        let body = back_body(&files, "?");
        assert!(body.contains("7.sav") && !body.contains("8.sav") && body.contains('3'));
    }

    #[test]
    fn numero_escolhido_vale_so_para_o_alvo() {
        let mut d = State { test: true, ..Default::default() };
        d.set_keep(Some(SaveGame { name: "A".into(), ..Default::default() }), 3);
        assert_eq!((d.keep_edit(Some("A")), d.keep_edit(Some("B")), d.keep_edit(None)), (Some(3), None, None));
        d.set_keep(None, 20);
        assert_eq!((d.keep_edit(Some("A")), d.keep_edit(None)), (None, Some(20)));
    }
}

//! Motor: a rodada (varre, planeja, envia com N threads) e o laço que decide quando rodar (ao abrir, "Fazer
//! agora", "Conferir" e 10 s depois da última mudança acusada pela vigia).

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime};

use super::gdrive::{Drive, SMALL};
use super::index::{hex, Entry, Index};
use super::oauth;
use super::plan::{self, Item, Plan, Send};
use super::provider::{Ctl, Provider, Remote, Source, Up, CHANGED};
use super::scan::{self, Local};
use super::schedule::Schedule;
use super::Folder;
use crate::sys::copylist;

pub const DEFAULT_THREADS: usize = 6;
pub const DEFAULT_CHUNK: u64 = 32 << 20;
const QUANTUM: u64 = 256 << 10;
/// Espera depois da última mudança acusada pela vigia.
const SETTLE: Duration = Duration::from_secs(10);
/// Vezes que um arquivo que muda durante o envio volta para a fila.
const RETRIES: u8 = 3;

/// Pedaço válido: múltiplo de 256 KiB, entre 256 KiB e 1 GiB.
pub fn fit_chunk(bytes: u64) -> u64 {
    (bytes / QUANTUM * QUANTUM).clamp(QUANTUM, 1 << 30)
}

/// Estado de uma pasta para a tela, do último plano.
/// shortcut: varredura, índice e esta lista ficam inteiros na memória, O(arquivos) (+20 MB medidos com 5.000);
/// passar para um índice ordenado em disco se uma pasta passar de ~200 mil arquivos.
#[derive(Clone, Default)]
pub struct View {
    pub absent: bool,
    pub items: Vec<Item>,
}

#[derive(Clone, Default, Debug)]
pub struct Progress {
    pub running: bool,
    pub paused: bool,
    pub files_done: u64,
    pub files_total: u64,
    pub bytes_done: u64,
    pub bytes_total: u64,
    /// Bytes por segundo nos últimos ~5 s.
    pub rate: f64,
    /// Segundos que faltam, quando dá para saber.
    pub eta: Option<u64>,
    /// Caminho e motivo, desta rodada.
    pub errors: Vec<(String, String)>,
    /// O que impediu a rodada de enviar (sem login, sem rede).
    pub problem: Option<String>,
    pub last: Option<SystemTime>,
}

/// Resumo de uma rodada (relatório do `--test-backup`).
#[derive(Clone, Default, Debug)]
pub struct Summary {
    pub files: u64,
    pub bytes: u64,
    pub small: u64,
    pub secs: f64,
    /// Envios em que o SHA-256 já veio na resposta, e em que não veio.
    pub hash_now: u64,
    pub hash_missing: u64,
    /// "Conferir": arquivos vistos no Drive e quantos com hash ou tamanho diferente do índice.
    pub checked: u64,
    pub check_bad: u64,
    pub errors: Vec<(String, String)>,
    pub problem: Option<String>,
}

#[derive(Default)]
struct Wake {
    /// "Fazer agora" e "Conferir": todas as pastas.
    all: bool,
    check: bool,
    /// Pastas pedidas uma a uma (pasta nova).
    ids: HashSet<u32>,
    /// Última mudança acusada pela vigia, por pasta.
    dirty: HashMap<u32, Instant>,
}

/// `rel` é `dir` ou fica dentro dele (caminhos relativos com `\`, sem diferença de maiúsculas).
fn inside(rel: &str, dir: &str) -> bool {
    let (rel, dir) = (rel.to_lowercase(), dir.to_lowercase());
    rel == dir || rel.starts_with(&format!("{dir}\\"))
}

pub struct Engine {
    pub dir: PathBuf,
    top: String,
    pub folders: Mutex<Vec<Folder>>,
    pub threads: AtomicUsize,
    pub chunk: AtomicU64,
    pub paused: AtomicBool,
    /// Próximo id de pasta. Nunca reaproveita: uma rodada ou vigia da pasta tirada não pega a nova.
    pub next_id: AtomicU32,
    views: Mutex<HashMap<u32, View>>,
    running: AtomicBool,
    stop: AtomicBool,
    sent: AtomicI64,
    total: AtomicU64,
    done: AtomicU64,
    files: AtomicU64,
    errors: Mutex<Vec<(String, String)>>,
    problem: Mutex<Option<String>>,
    last: Mutex<Option<SystemTime>>,
    samples: Mutex<VecDeque<(Instant, i64)>>,
    stats: Mutex<Summary>,
    wake: Mutex<Wake>,
    cv: Condvar,
    watched: Mutex<HashSet<u32>>,
    drive: Mutex<Option<Arc<Drive>>>,
}

/// Uma pasta durante a rodada.
struct Work {
    f: Folder,
    ix: Mutex<Index>,
    disk: Option<Vec<Local>>,
    /// Uma pasta criada no Drive por vez: duas threads não criam a mesma.
    mk: Mutex<()>,
    saved: Mutex<Instant>,
}

impl Engine {
    pub fn new(dir: PathBuf, top: &str) -> Engine {
        Engine {
            dir,
            top: top.into(),
            folders: Mutex::default(),
            threads: AtomicUsize::new(DEFAULT_THREADS),
            chunk: AtomicU64::new(DEFAULT_CHUNK),
            paused: AtomicBool::new(false),
            next_id: AtomicU32::new(1),
            views: Mutex::default(),
            running: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            sent: AtomicI64::new(0),
            total: AtomicU64::new(0),
            done: AtomicU64::new(0),
            files: AtomicU64::new(0),
            errors: Mutex::default(),
            problem: Mutex::default(),
            last: Mutex::default(),
            samples: Mutex::default(),
            stats: Mutex::default(),
            wake: Mutex::default(),
            cv: Condvar::new(),
            watched: Mutex::default(),
            drive: Mutex::default(),
        }
    }

    pub fn idx_path(&self, id: u32) -> PathBuf {
        self.dir.join(format!("{id}.idx"))
    }

    pub fn view(&self, id: u32) -> Option<View> {
        self.views.lock().unwrap().get(&id).cloned()
    }

    /// (ausente, contagens por estado na ordem de `Status`) sem copiar a lista: a tela chama isto toda hora.
    pub fn counts(&self, id: u32) -> Option<(bool, [usize; 4])> {
        let views = self.views.lock().unwrap();
        let v = views.get(&id)?;
        let mut n = [0; 4];
        for i in &v.items {
            n[i.status as usize] += 1;
        }
        Some((v.absent, n))
    }

    pub fn forget_view(&self, id: u32) {
        self.views.lock().unwrap().remove(&id);
    }

    /// O Drive, criado na primeira vez (uma sessão WinHTTP para o motor todo).
    pub fn drive(&self) -> Option<Arc<Drive>> {
        let mut d = self.drive.lock().unwrap();
        if d.is_none() {
            *d = Drive::new(self.chunk.load(Relaxed)).map(Arc::new);
        }
        let d = d.clone()?;
        d.chunk.store(self.chunk.load(Relaxed), Relaxed);
        Some(d)
    }

    pub fn progress(&self) -> Progress {
        let done = self.sent.load(Relaxed).max(0);
        let now = Instant::now();
        let rate = {
            let mut s = self.samples.lock().unwrap();
            s.push_back((now, done));
            while s.len() > 2 && now.duration_since(s[0].0) > Duration::from_secs(5) {
                s.pop_front();
            }
            let (t0, b0) = s[0];
            let dt = now.duration_since(t0).as_secs_f64();
            if dt > 0.5 {
                (done - b0).max(0) as f64 / dt
            } else {
                0.0
            }
        };
        let total = self.total.load(Relaxed);
        let running = self.running.load(Relaxed);
        Progress {
            running,
            paused: self.paused.load(Relaxed),
            files_done: self.done.load(Relaxed),
            files_total: self.files.load(Relaxed),
            bytes_done: done as u64,
            bytes_total: total,
            rate,
            eta: (running && rate > 1.0).then(|| (total.saturating_sub(done as u64) as f64 / rate) as u64),
            errors: self.errors.lock().unwrap().clone(),
            problem: self.problem.lock().unwrap().clone(),
            last: *self.last.lock().unwrap(),
        }
    }

    /// Pede uma rodada de todas as pastas; `check` refaz o índice pelo Drive antes ("Conferir").
    pub fn kick(&self, check: bool) {
        let mut w = self.wake.lock().unwrap();
        w.all = true;
        w.check |= check;
        self.cv.notify_all();
    }

    /// Pede uma rodada só desta pasta.
    pub fn kick_one(&self, id: u32) {
        self.wake.lock().unwrap().ids.insert(id);
        self.cv.notify_all();
    }

    fn dirty(&self, id: u32) {
        self.wake.lock().unwrap().dirty.insert(id, Instant::now());
        self.cv.notify_all();
    }

    /// `folders.tsv`: `opts<TAB>threads<TAB>chunk<TAB>próximo id` e uma linha por pasta,
    /// `folder<TAB>id<TAB>raiz<TAB>nome<TAB>regras<TAB>agenda<TAB>última rodada<TAB>exclusões com |`.
    pub fn load_folders(&self) {
        let text = std::fs::read_to_string(self.dir.join("folders.tsv")).unwrap_or_default();
        let mut out = Vec::new();
        for line in text.lines() {
            let f: Vec<&str> = line.split('\t').collect();
            match f.as_slice() {
                ["opts", t, c, n @ ..] => {
                    self.threads.store(t.parse().unwrap_or(DEFAULT_THREADS).clamp(1, 16), Relaxed);
                    self.chunk.store(fit_chunk(c.parse().unwrap_or(DEFAULT_CHUNK)), Relaxed);
                    self.next_id.fetch_max(n.first().and_then(|n| n.parse().ok()).unwrap_or(1), Relaxed);
                }
                ["folder", id, root, name, rules, sched, last, excl] => {
                    let Ok(id) = id.parse() else { continue };
                    let excl = excl.split('|').filter(|e| !e.is_empty()).map(str::to_string).collect();
                    out.push(Folder { id, root: root.into(), name: name.to_string(), rules: plan::Rules::parse(rules), excl, sched: Schedule::parse(sched), last: last.parse().unwrap_or(0) });
                }
                _ => {}
            }
        }
        self.next_id.fetch_max(out.iter().map(|f| f.id + 1).max().unwrap_or(1), Relaxed);
        *self.folders.lock().unwrap() = out;
    }

    pub fn save_folders(&self) {
        let mut out = format!("opts\t{}\t{}\t{}\n", self.threads.load(Relaxed), self.chunk.load(Relaxed), self.next_id.load(Relaxed));
        for f in self.folders.lock().unwrap().iter() {
            out += &format!("folder\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n", f.id, f.root.display(), f.name, f.rules.text(), f.sched.text(), f.last, f.excl.join("|"));
        }
        let _ = std::fs::create_dir_all(&self.dir);
        let path = self.dir.join("folders.tsv");
        let tmp = path.with_extension("tsv.new");
        if std::fs::write(&tmp, out).and_then(|_| std::fs::rename(&tmp, &path)).is_err() {
            crate::config::log("backup: não consegui gravar folders.tsv");
        }
    }

    /// Segura enquanto está em pausa.
    fn hold(&self) {
        while self.paused.load(Relaxed) && !self.stop.load(Relaxed) {
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    /// Pastas que já devem rodar, tirando os pedidos atendidos de `w`. `opening`: primeira vez desde que o
    /// Prisma abriu (as de "sempre que tiver algo novo" rodam).
    fn due(&self, w: &mut Wake, opening: bool, now: i64) -> HashSet<u32> {
        let folders = self.folders.lock().unwrap();
        let mut due: HashSet<u32> = std::mem::take(&mut w.ids);
        for f in folders.iter() {
            let settled = w.dirty.get(&f.id).is_some_and(|t| t.elapsed() >= SETTLE);
            let auto = f.sched == Schedule::OnChange;
            if w.all || (auto && (opening || settled)) || f.sched.due(f.last, now) {
                due.insert(f.id);
            }
            if w.all || settled || !auto {
                w.dirty.remove(&f.id);
            }
        }
        w.all = false;
        due.retain(|id| folders.iter().any(|f| f.id == *id));
        due
    }

    /// Laço do motor: espera um motivo e roda. Não volta.
    pub fn serve(self: Arc<Self>) {
        let mut opening = true;
        // Depois de uma rodada que não conseguiu enviar (sem login, sem rede), só um pedido dela roda antes disto.
        let mut quiet: Option<Instant> = None;
        // Pastas da rodada que caiu (rede, Drive): voltam quando o silêncio acaba, mesmo sem mudança nova.
        let mut retry: HashSet<u32> = HashSet::new();
        loop {
            let (due, check) = {
                let mut w = self.wake.lock().unwrap();
                loop {
                    if quiet.is_some_and(|t| Instant::now() >= t) {
                        quiet = None;
                        w.ids.extend(retry.drain());
                    }
                    let asked = w.all || !w.ids.is_empty();
                    if asked || quiet.is_none_or(|t| Instant::now() >= t) {
                        let due = self.due(&mut w, opening, copylist::now());
                        if !due.is_empty() || opening {
                            let check = std::mem::take(&mut w.check);
                            break (due, check);
                        }
                    }
                    w = self.cv.wait_timeout(w, Duration::from_secs(20)).unwrap().0;
                }
            };
            opening = false;
            self.watch_all();
            let drive = if oauth::has_client() && oauth::logged_in() { self.drive() } else { None };
            let s = self.round(drive.as_deref().map(|d| d as &dyn Provider), check, Some(&due));
            quiet = s.problem.is_some().then(|| Instant::now() + Duration::from_secs(300));
            // Sem login não adianta tentar de novo sozinho: espera o login ou um pedido.
            retry = if s.problem.is_some() && drive.is_some() { due.clone() } else { HashSet::new() };
            if s.problem.is_none() && drive.is_some() {
                let now = copylist::now();
                self.folders.lock().unwrap().iter_mut().filter(|f| due.contains(&f.id)).for_each(|f| f.last = now);
                self.save_folders();
            }
        }
    }

    /// Uma vigia por pasta da lista que ainda não tem.
    pub fn watch_all(self: &Arc<Self>) {
        for f in self.folders.lock().unwrap().clone() {
            if !self.watched.lock().unwrap().insert(f.id) {
                continue;
            }
            let me = self.clone();
            let _ = std::thread::Builder::new().name("backup-vigia".into()).spawn(move || {
                let alive = || me.folders.lock().unwrap().iter().any(|g| g.id == f.id && g.root == f.root);
                let own = me.dir.strip_prefix(&f.root).ok().map(|p| p.display().to_string());
                let skip = |rel: &str| own.as_deref().is_some_and(|o| inside(rel, o));
                scan::watch(f.root.clone(), alive, skip, || me.dirty(f.id));
                me.watched.lock().unwrap().remove(&f.id);
            });
        }
    }

    /// Uma rodada das pastas `only` (None: todas); as outras só são varridas se a tela ainda não tem o estado
    /// delas. Sem provedor (sem login): só varre e mostra o estado.
    pub fn round(&self, pv: Option<&dyn Provider>, check: bool, only: Option<&HashSet<u32>>) -> Summary {
        let start = Instant::now();
        self.running.store(true, Relaxed);
        self.stop.store(false, Relaxed);
        for a in [&self.total, &self.done, &self.files] {
            a.store(0, Relaxed);
        }
        self.sent.store(0, Relaxed);
        self.samples.lock().unwrap().clear();
        self.errors.lock().unwrap().clear();
        *self.problem.lock().unwrap() = None;
        *self.stats.lock().unwrap() = Summary::default();
        let folders = self.folders.lock().unwrap().clone();
        let views = self.views.lock().unwrap().keys().copied().collect::<HashSet<u32>>();
        let wanted = |id: u32| only.is_none_or(|o| o.contains(&id));
        let folders = folders.into_iter().filter(|f| wanted(f.id) || !views.contains(&f.id));
        let mut works: Vec<Work> = folders.map(|f| self.load(f)).collect();
        for w in &works {
            self.show(w, &self.replan(w));
        }
        works.retain(|w| wanted(w.f.id));
        match pv {
            Some(pv) => self.send_all(pv, &mut works, check),
            None if !works.is_empty() => *self.problem.lock().unwrap() = Some(if oauth::has_client() { oauth::NEED_LOGIN } else { "falta importar o cliente do Google" }.into()),
            None => {}
        }
        for w in &works {
            self.save(w);
            self.show(w, &self.replan(w));
        }
        self.running.store(false, Relaxed);
        *self.last.lock().unwrap() = Some(SystemTime::now());
        let mut s = self.stats.lock().unwrap().clone();
        s.secs = start.elapsed().as_secs_f64();
        s.errors = self.errors.lock().unwrap().clone();
        s.problem = self.problem.lock().unwrap().clone();
        s
    }

    fn load(&self, f: Folder) -> Work {
        let ix = Index::load(&self.idx_path(f.id));
        // A pasta de dados do Prisma dentro de uma pasta do backup: o índice mudaria a cada rodada.
        let own = self.dir.strip_prefix(&f.root).ok().map(|p| p.display().to_string());
        let skip = |rel: &str| plan::excluded(rel, &f.excl) || own.as_deref().is_some_and(|o| inside(rel, o));
        let disk = scan::scan(&f.root, &skip);
        Work { f, ix: Mutex::new(ix), disk, mk: Mutex::new(()), saved: Mutex::new(Instant::now()) }
    }

    fn replan(&self, w: &Work) -> Plan {
        plan::plan(&w.ix.lock().unwrap(), w.disk.as_deref(), w.f.rules, &w.f.excl)
    }

    fn show(&self, w: &Work, p: &Plan) {
        // Pasta tirada da lista no meio da rodada não volta para a tela.
        if self.folders.lock().unwrap().iter().any(|f| f.id == w.f.id) {
            self.views.lock().unwrap().insert(w.f.id, View { absent: p.absent, items: p.items.clone() });
        }
    }

    fn save(&self, w: &Work) {
        if !self.folders.lock().unwrap().iter().any(|f| f.id == w.f.id) {
            return;
        }
        // Segura `saved` até o fim: duas threads no mesmo `.idx.new` fazem a troca falhar.
        let mut saved = w.saved.lock().unwrap();
        let text = w.ix.lock().unwrap().text();
        let path = self.idx_path(w.f.id);
        let tmp = path.with_extension("idx.new");
        if std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, &path)).is_err() {
            self.error(&path.display().to_string(), "não consegui gravar o índice");
        }
        *saved = Instant::now();
    }

    fn error(&self, what: &str, why: &str) {
        let mut e = self.errors.lock().unwrap();
        if e.len() < 500 {
            e.push((what.into(), why.into()));
        }
    }

    fn fail(&self, why: &str) {
        *self.problem.lock().unwrap() = Some(why.into());
        self.stop.store(true, Relaxed);
    }

    fn send_all(&self, pv: &dyn Provider, works: &mut [Work], check: bool) {
        let pc = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "PC".into());
        let base = match pv.mkdir(pv.root(), &self.top).and_then(|t| pv.mkdir(&t, &pc)) {
            Ok(b) => b,
            Err(e) => return self.fail(&e),
        };
        let mut queue = VecDeque::new();
        for (i, w) in works.iter().enumerate() {
            if w.disk.is_none() {
                continue;
            }
            let fresh = !w.ix.lock().unwrap().dirs.contains_key("");
            if check || fresh {
                if let Err(e) = self.reconcile(pv, w, &base) {
                    return self.fail(&e);
                }
            }
            let p = self.replan(w);
            self.show(w, &p);
            if p.absent {
                continue;
            }
            queue.extend(p.sends.into_iter().map(|s| (i, s, 0u8)));
        }
        self.files.store(queue.len() as u64, Relaxed);
        self.total.store(queue.iter().map(|q| q.1.size).sum(), Relaxed);
        let queue = Mutex::new(queue);
        let n = self.threads.load(Relaxed).clamp(1, 16);
        let works = &*works;
        std::thread::scope(|s| {
            for _ in 0..n {
                s.spawn(|| loop {
                    self.hold();
                    if self.stop.load(Relaxed) {
                        return;
                    }
                    let Some((i, job, tries)) = queue.lock().unwrap().pop_front() else { return };
                    if let Some(again) = self.one(pv, &works[i], job, tries) {
                        queue.lock().unwrap().push_back((i, again, tries + 1));
                    }
                    if works[i].saved.lock().unwrap().elapsed() > Duration::from_secs(30) {
                        self.save(&works[i]);
                    }
                });
            }
        });
    }

    /// Refaz o índice da pasta pelo que está no Drive: o que sumiu de lá sai do índice (volta a ser enviado),
    /// o que está lá e não no índice entra com data 0 (a próxima conferência compara o hash) e hash diferente
    /// também zera a data.
    fn reconcile(&self, pv: &dyn Provider, w: &Work, base: &str) -> Result<(), String> {
        let root = pv.mkdir(base, &w.f.name)?;
        let mut dirs = BTreeMap::from([(String::new(), root.clone())]);
        let mut remote: HashMap<String, Remote> = HashMap::new();
        let mut stack = vec![(String::new(), root)];
        while let Some((rel, id)) = stack.pop() {
            for r in pv.list(&id)? {
                let path = if rel.is_empty() { r.name.clone() } else { format!("{rel}\\{}", r.name) };
                if r.dir {
                    dirs.insert(path.clone(), r.id.clone());
                    stack.push((path, r.id));
                } else {
                    remote.insert(path, r);
                }
            }
        }
        let mut ix = w.ix.lock().unwrap();
        let mut st = self.stats.lock().unwrap();
        ix.dirs = dirs;
        ix.files.retain(|rel, _| remote.contains_key(rel));
        for (rel, r) in remote {
            st.checked += 1;
            let e = ix.files.entry(rel).or_default();
            if e.id != r.id || e.sha != r.sha256 || e.size != r.size {
                st.check_bad += !e.id.is_empty() as u64;
                *e = Entry { size: r.size, mtime: 0, sha: r.sha256, id: r.id };
            }
        }
        Ok(())
    }

    /// Id da pasta `rel` no Drive, criando o que faltar.
    fn ensure_dir(&self, pv: &dyn Provider, w: &Work, rel: &str) -> Result<String, String> {
        if let Some(id) = w.ix.lock().unwrap().dirs.get(rel) {
            return Ok(id.clone());
        }
        let _one = w.mk.lock().unwrap();
        let mut id = w.ix.lock().unwrap().dirs.get("").cloned().ok_or("pasta da raiz sem id")?;
        let mut cur = String::new();
        for seg in rel.split('\\') {
            cur = if cur.is_empty() { seg.into() } else { format!("{cur}\\{seg}") };
            let known = w.ix.lock().unwrap().dirs.get(&cur).cloned();
            id = match known {
                Some(k) => k,
                None => {
                    let k = pv.mkdir(&id, seg)?;
                    w.ix.lock().unwrap().dirs.insert(cur.clone(), k.clone());
                    k
                }
            };
        }
        Ok(id)
    }

    /// Envia um arquivo. Devolve o envio para pôr de volta na fila quando o arquivo mudou no meio.
    fn one(&self, pv: &dyn Provider, w: &Work, s: Send, tries: u8) -> Option<Send> {
        let path = w.f.root.join(&s.rel);
        let shown = format!("{}\\{}", w.f.name, s.rel);
        let drop_total = |n: u64| {
            let _ = self.total.try_update(Relaxed, Relaxed, |t| Some(t.saturating_sub(n)));
        };
        let finish = |size: u64| {
            self.done.fetch_add(1, Relaxed);
            drop_total(s.size);
            self.total.fetch_add(size, Relaxed);
        };
        let Some((size, mtime)) = scan::stat(&path) else {
            // Sumiu desde a varredura.
            finish(0);
            return None;
        };
        if s.check {
            let old = w.ix.lock().unwrap().files.get(&s.rel).map(|e| e.sha.clone());
            if let Ok(h) = Source::hash(&path, size) {
                if old.as_deref() == Some(hex(&h).as_str()) {
                    // Só a data mudou: nada a enviar.
                    w.ix.lock().unwrap().files.insert(s.rel.clone(), Entry { size, mtime, sha: hex(&h), id: s.id.clone().unwrap_or_default() });
                    finish(0);
                    return None;
                }
            }
        }
        let (dir, name) = s.rel.rsplit_once('\\').unwrap_or(("", &s.rel));
        let parent = match self.ensure_dir(pv, w, dir) {
            Ok(p) => p,
            Err(e) => {
                self.trouble(w, &shown, &e);
                finish(0);
                return None;
            }
        };
        let mine = AtomicI64::new(0);
        let sent = |n: i64| {
            mine.fetch_add(n, Relaxed);
            self.sent.fetch_add(n, Relaxed);
        };
        let hold = || self.hold();
        let up = Up { path: &path, name, parent: &parent, id: s.id.as_deref(), size, mtime, digest: None };
        let res = pv.upload(&up, &Ctl { sent: &sent, hold: &hold });
        let undo = || {
            self.sent.fetch_sub(mine.load(Relaxed), Relaxed);
        };
        match res {
            Ok((r, sha)) => {
                {
                    let mut st = self.stats.lock().unwrap();
                    st.files += 1;
                    st.bytes += size;
                    st.small += (size <= SMALL) as u64;
                    if r.sha256.is_empty() {
                        st.hash_missing += 1;
                    } else {
                        st.hash_now += 1;
                    }
                }
                let now = scan::stat(&path);
                if now != Some((size, mtime)) && tries < RETRIES {
                    // Mudou durante o envio: o Drive tem uma versão misturada. O id fica no índice (o próximo
                    // envio troca o conteúdo, sem duplicar) e a data 0 garante que ele vai de novo.
                    w.ix.lock().unwrap().files.insert(s.rel.clone(), Entry { size: 0, mtime: 0, sha: String::new(), id: r.id.clone() });
                    undo();
                    let (size, mtime) = now.unwrap_or((s.size, s.mtime));
                    return Some(Send { rel: s.rel, size, mtime, id: Some(r.id), check: false });
                }
                w.ix.lock().unwrap().files.insert(s.rel.clone(), Entry { size, mtime, sha: hex(&sha), id: r.id });
                finish(size);
                None
            }
            Err(e) if e == CHANGED && tries < RETRIES => {
                undo();
                Some(s)
            }
            Err(e) => {
                undo();
                self.trouble(w, &shown, if e == CHANGED { "o arquivo não para de mudar" } else { &e });
                finish(0);
                None
            }
        }
    }

    /// Erro de um arquivo. Sem login, sem rede ou item sumido no Drive param a rodada (o `serve` tenta de novo);
    /// o resto fica na lista de erros e a rodada segue.
    fn trouble(&self, w: &Work, shown: &str, e: &str) {
        if e.starts_with("Drive 404") {
            // Pasta ou arquivo apagado de vez no Drive: a próxima rodada refaz os ids pelo Drive (`reconcile`).
            w.ix.lock().unwrap().dirs.remove("");
        }
        if e == oauth::NEED_LOGIN || e.starts_with("rede") || e.starts_with("a rede caiu") || e.starts_with("Drive 404") {
            self.fail(e);
        } else {
            self.error(shown, e);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::plan::{Rules, Status, DEFAULT_EXCL};
    use super::*;
    use std::sync::atomic::AtomicU32;

    /// Drive de mentira na memória.
    #[derive(Default)]
    struct Fake {
        items: Mutex<Vec<(String, Remote, Vec<u8>)>>,
        next: AtomicU32,
        uploads: AtomicU32,
        /// Escreve no arquivo durante o próximo envio dele (uma vez).
        poke: Mutex<Option<PathBuf>>,
    }

    impl Provider for Fake {
        fn root(&self) -> &str {
            "root"
        }
        fn mkdir(&self, parent: &str, name: &str) -> Result<String, String> {
            let mut it = self.items.lock().unwrap();
            if let Some(f) = it.iter().find(|i| i.0 == parent && i.1.name == name && i.1.dir) {
                return Ok(f.1.id.clone());
            }
            let id = format!("d{}", self.next.fetch_add(1, Relaxed));
            it.push((parent.into(), Remote { id: id.clone(), name: name.into(), dir: true, ..Default::default() }, vec![]));
            Ok(id)
        }
        fn list(&self, parent: &str) -> Result<Vec<Remote>, String> {
            Ok(self.items.lock().unwrap().iter().filter(|i| i.0 == parent).map(|i| i.1.clone()).collect())
        }
        fn upload(&self, up: &Up, ctl: &Ctl) -> Result<(Remote, [u8; 32]), String> {
            self.uploads.fetch_add(1, Relaxed);
            let data = std::fs::read(up.path).map_err(|e| e.to_string())?;
            if let Some(p) = self.poke.lock().unwrap().take_if(|p| p == up.path) {
                std::thread::sleep(Duration::from_millis(20));
                std::fs::write(&p, b"mudou no meio do envio").unwrap();
            }
            (ctl.sent)(data.len() as i64);
            let sha = crate::sys::Sha::digest(&data).unwrap();
            let mut it = self.items.lock().unwrap();
            let id = up.id.map(str::to_string).unwrap_or_else(|| format!("f{}", self.next.fetch_add(1, Relaxed)));
            it.retain(|i| i.1.id != id);
            let r = Remote { id, name: up.name.into(), dir: false, size: data.len() as u64, sha256: hex(&sha), ..Default::default() };
            it.push((up.parent.into(), r.clone(), data));
            Ok((r, sha))
        }
        fn trash(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
    }

    fn setup(name: &str) -> (PathBuf, Engine) {
        let base = std::env::temp_dir().join(format!("prisma-backup-run-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("Pasta");
        std::fs::create_dir_all(root.join("sub\\fundo")).unwrap();
        std::fs::create_dir_all(base.join("dados")).unwrap();
        for i in 0..20 {
            std::fs::write(root.join(format!("sub\\{i}.txt")), format!("arquivo {i}")).unwrap();
        }
        std::fs::write(root.join("sub\\fundo\\grande.bin"), vec![7u8; 300_000]).unwrap();
        std::fs::write(root.join("Thumbs.db"), "x").unwrap();
        let e = Engine::new(base.join("dados"), "Prisma Backup Teste");
        e.threads.store(4, Relaxed);
        let excl = DEFAULT_EXCL.iter().map(|s| s.to_string()).collect();
        e.folders.lock().unwrap().push(Folder { id: 1, root: root.clone(), name: "Pasta".into(), rules: Rules::default(), excl, sched: Schedule::OnChange, last: 0 });
        (base, e)
    }

    #[test]
    fn quem_roda() {
        let e = Engine::new(std::env::temp_dir().join("prisma-backup-due"), "T");
        let f = |id, sched, last| Folder { id, root: PathBuf::new(), name: String::new(), rules: Rules::default(), excl: vec![], sched, last };
        let (now, old) = (1 + 10 * 1440, Instant::now().checked_sub(SETTLE + Duration::from_secs(1)).unwrap());
        *e.folders.lock().unwrap() = vec![f(1, Schedule::OnChange, 0), f(2, Schedule::Manual, 0), f(3, Schedule::Daily(0), 1), f(4, Schedule::OnChange, 0)];
        let sorted = |s: HashSet<u32>| {
            let mut v: Vec<_> = s.into_iter().collect();
            v.sort();
            v
        };
        // Mudança assentada roda a de "sempre que mudar"; a manual nunca roda sozinha; a diária atrasada roda.
        let mut w = Wake { dirty: HashMap::from([(1, old), (2, old), (4, Instant::now())]), ..Default::default() };
        assert_eq!(sorted(e.due(&mut w, false, now)), [1, 3]);
        assert_eq!(w.dirty.keys().collect::<Vec<_>>(), [&4]);
        // Ao abrir: todas as de "sempre que mudar".
        assert_eq!(sorted(e.due(&mut Wake::default(), true, now)), [1, 3, 4]);
        // "Fazer agora": todas; pedido de pasta que já saiu da lista some.
        let mut w = Wake { all: true, ids: HashSet::from([2, 99]), ..Default::default() };
        assert_eq!(sorted(e.due(&mut w, false, 2)), [1, 2, 3, 4]);
        assert!(!w.all && w.ids.is_empty());
        assert_eq!(sorted(e.due(&mut Wake { ids: HashSet::from([2]), ..Default::default() }, false, 2)), [2]);
    }

    fn count(e: &Engine, st: Status) -> usize {
        e.view(1).unwrap().items.iter().filter(|i| i.status == st).count()
    }

    #[test]
    fn rodadas_com_drive_falso() {
        let (base, e) = setup("rodadas");
        let fake = Fake::default();
        let s = e.round(Some(&fake), false, None);
        assert!(s.errors.is_empty() && s.problem.is_none(), "{s:?}");
        assert_eq!((s.files, fake.uploads.load(Relaxed)), (21, 21));
        assert_eq!(count(&e, Status::Both), 21);
        let p = e.progress();
        assert_eq!((p.files_done, p.files_total, p.bytes_done, p.bytes_total), (21, 21, p.bytes_total, 300_000 + (0..20).map(|i| format!("arquivo {i}").len() as u64).sum::<u64>()));
        // Pastas no Drive: Prisma Backup Teste / PC / Pasta / sub / fundo, uma de cada.
        assert_eq!(fake.items.lock().unwrap().iter().filter(|i| i.1.dir).count(), 5);
        // Segunda rodada sem mudança: nada vai.
        let s = e.round(Some(&fake), false, None);
        assert_eq!((s.files, fake.uploads.load(Relaxed)), (0, 21));
        // Só a data muda: confere o hash e não envia.
        let one = base.join("Pasta\\sub\\3.txt");
        let f = std::fs::OpenOptions::new().write(true).open(&one).unwrap();
        f.set_modified(SystemTime::now() + Duration::from_secs(60)).unwrap();
        drop(f);
        e.round(Some(&fake), false, None);
        assert_eq!(fake.uploads.load(Relaxed), 21);
        // Conteúdo muda: envia trocando o mesmo id.
        std::fs::write(&one, "outro conteúdo").unwrap();
        let id = Index::load(&e.idx_path(1)).files["sub\\3.txt"].id.clone();
        e.round(Some(&fake), false, None);
        assert_eq!(fake.uploads.load(Relaxed), 22);
        assert_eq!(Index::load(&e.idx_path(1)).files["sub\\3.txt"].id, id);
        // Índice perdido: Conferir adota o que já está no Drive em vez de duplicar.
        std::fs::remove_file(e.idx_path(1)).unwrap();
        let s = e.round(Some(&fake), true, None);
        assert_eq!((s.checked, s.files, fake.uploads.load(Relaxed)), (21, 0, 22));
        assert_eq!(count(&e, Status::Both), 21);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn mudou_durante_o_envio_volta_para_a_fila() {
        let (base, e) = setup("mudou");
        let fake = Fake::default();
        let one = base.join("Pasta\\sub\\5.txt");
        *fake.poke.lock().unwrap() = Some(one.clone());
        let s = e.round(Some(&fake), false, None);
        assert!(s.errors.is_empty(), "{s:?}");
        assert_eq!(fake.uploads.load(Relaxed), 22);
        let ix = Index::load(&e.idx_path(1));
        let it = fake.items.lock().unwrap();
        let r = it.iter().find(|i| i.1.id == ix.files["sub\\5.txt"].id).unwrap();
        assert_eq!(r.2, b"mudou no meio do envio");
        assert_eq!(it.iter().filter(|i| i.1.name == "5.txt").count(), 1, "não duplicou");
        drop(it);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn sem_login_so_mostra() {
        let (base, e) = setup("semlogin");
        let s = e.round(None, false, None);
        assert_eq!(s.files, 0);
        assert_eq!(count(&e, Status::Pending), 21);
        assert!(e.progress().problem.is_some());
        // Pasta ausente: nada pendente, nenhuma ação.
        std::fs::rename(base.join("Pasta"), base.join("Outra")).unwrap();
        let fake = Fake::default();
        e.round(Some(&fake), false, None);
        assert!(e.view(1).unwrap().absent);
        assert_eq!(fake.uploads.load(Relaxed), 0);
        let _ = std::fs::remove_dir_all(&base);
        assert_eq!(fit_chunk(1), QUANTUM);
        assert_eq!(fit_chunk((32 << 20) + 5), 32 << 20);
    }
}

//! Cópias: o histórico do que foi copiado de onde para onde, listas de cópia com agenda,
//! registro do Shift+Del e fila ativa com telemetria e conferência SHA-256.
//! A agenda roda aqui, com o Prisma aberto (`tick`), sem nada registrado no Windows.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::{Acquire, Relaxed}};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use super::*;
use crate::i18n::tr;
use crate::paste::size_text;
use crate::sys::copy::{self, DryRun, State as CopyState};
use crate::sys::copylist::{self, Job, Record, When};
use crate::sys::monitor::{self, CpuTimes, DiskBusy};

const WHEN: [&str; 4] = ["Só quando eu mandar", "Uma vez", "Todo dia", "Dias da semana"];
const DAYS: [&str; 7] = ["Dom", "Seg", "Ter", "Qua", "Qui", "Sex", "Sáb"];
const POLICIES: [(&str, u8); 4] = [
    ("Pular", copy::SKIP),
    ("Só alterados / mais novos", copy::NEWER_OR_DIFF),
    ("Substituir", copy::REPLACE),
    ("Manter os dois", copy::KEEP_BOTH),
];
const BW_PRESETS: [(&str, u64); 4] = [
    ("Sem limite", 0),
    ("50 MB/s", 50 << 20),
    ("150 MB/s", 150 << 20),
    ("300 MB/s", 300 << 20),
];
const ROW: f32 = 60.0;
const SPEED_SAMPLES: usize = 60;

/// O que a página guarda entre um quadro e outro.
#[derive(Default)]
pub struct Data {
    pub tab: usize,
    pub history: Vec<Record>,
    stamp: Option<std::time::SystemTime>,
    /// O que o Shift+Del do Prisma apagou, só para ler.
    pub erased: Vec<crate::sys::erase::Erased>,
    erased_stamp: Option<std::time::SystemTime>,
    pub search: String,
    pub jobs: Vec<Job>,
    loaded: bool,
    pub sel: Option<usize>,
    pub edit: Option<Edit>,
    /// Minuto da última olhada na agenda.
    checked: i64,
}

/// A lista aberta no editor, com o horário em campos soltos até salvar.
pub struct Edit {
    pub job: Job,
    pub kind: usize,
    pub day: u32,
    pub month: u32,
    pub hour: u32,
    pub minute: u32,
    pub days: u8,
}

impl Edit {
    fn new(job: Job) -> Edit {
        let (_, month, day, h, m) = copylist::civil(copylist::now());
        let mut e = Edit { job, kind: 0, day, month, hour: (h + 1) % 24, minute: m, days: 0b0111110 };
        match e.job.when {
            When::Manual => {}
            When::Once(t) => {
                let (_, mo, d, h, mi) = copylist::civil(t);
                (e.kind, e.month, e.day, e.hour, e.minute) = (1, mo, d, h, mi);
            }
            When::Daily(mi) => (e.kind, e.hour, e.minute) = (2, mi as u32 / 60, mi as u32 % 60),
            When::Weekly(d, mi) => (e.kind, e.days, e.hour, e.minute) = (3, d, mi as u32 / 60, mi as u32 % 60),
        }
        e
    }

    fn when(&self, now: i64) -> When {
        let min = (self.hour * 60 + self.minute) as u16;
        match self.kind {
            1 => When::Once(copylist::once_at(now, self.month, self.day, min)),
            2 => When::Daily(min),
            3 => When::Weekly(self.days, min),
            _ => When::Manual,
        }
    }

    /// A lista como vai para o arquivo, ou o motivo de ainda não dar.
    fn job(&self, now: i64) -> Result<Job, &'static str> {
        if self.job.items.is_empty() || self.job.dest.as_os_str().is_empty() {
            return Err("Escolha o que copiar e para onde");
        }
        if self.kind == 3 && self.days == 0 {
            return Err("Escolha pelo menos um dia");
        }
        Ok(Job { when: self.when(now), ..self.job.clone() })
    }
}

/// Cópia em execução na aba "Fila ativa" (usada quando o Prisma roda com o token do usuário).
struct ActiveCopy {
    job: Job,
    st: Arc<CopyState>,
    worker: Option<std::thread::JoinHandle<()>>,
    from: String,
    dest_name: String,
    dest_path: String,
    speed: f64,
    peak: f32,
    samples: VecDeque<f32>,
    spark_vals: Vec<f32>,
    cached_error_rev: usize,
    cached_errors: Vec<(String, String)>,
    last_sample: (Instant, u64),
    started: Instant,
    done_at: Option<Instant>,
    seen_phase: u8,
    close_done: bool,
    cpu_prev: Vec<CpuTimes>,
    cpu_threads: Vec<f32>,
    cpu: Option<f32>,
    disk: Option<DiskBusy>,
    drives: (Option<String>, Option<String>),
    disks: Vec<(&'static str, String, f32)>,
    meter_at: Instant,
}

impl Drop for ActiveCopy {
    fn drop(&mut self) {
        self.st.cancel.store(true, Relaxed);
        if let Some(t) = self.worker.take() {
            let _ = t.join();
        }
    }
}

impl ActiveCopy {
    fn start(job: Job) -> Self {
        let st = Arc::new(CopyState::default());
        st.policy.store(job.policy, Relaxed);
        st.verify.store(job.verify, Relaxed);
        st.skip_cloud.store(job.skip_cloud, Relaxed);
        st.write_manifest.store(job.write_manifest, Relaxed);
        st.bw_limit.store(job.bw_limit, Relaxed);
        let from = from_text(&job.items);
        let dest_path = job.dest.display().to_string();
        let dest_name = job.dest.file_name().map_or_else(|| dest_path.clone(), |n| n.to_string_lossy().into_owned());
        let drives = (job.items.first().and_then(|p| copy::drive(p)), copy::drive(&job.dest));
        let mut cpu_prev = Vec::new();
        let mut cpu_threads = Vec::new();
        monitor::read_cpu(&mut cpu_prev, &mut cpu_threads);

        let pairs: Vec<(PathBuf, PathBuf)> = job.items.iter().map(|i| (i.clone(), job.dest.clone())).collect();
        let mv = job.mv;
        let rec_base = Record {
            name: job.name.clone(),
            dest: dest_path.clone(),
            items: job.items.iter().map(|p| p.display().to_string()).collect(),
            ..Default::default()
        };
        let worker = spawn_worker(st.clone(), pairs, mv, rec_base);
        let now = Instant::now();
        Self {
            job,
            st,
            worker: Some(worker),
            from,
            dest_name,
            dest_path,
            speed: 0.0,
            peak: 0.0,
            samples: VecDeque::with_capacity(SPEED_SAMPLES),
            spark_vals: Vec::with_capacity(SPEED_SAMPLES),
            cached_error_rev: 0,
            cached_errors: Vec::new(),
            last_sample: (now, 0),
            started: now,
            done_at: None,
            seen_phase: copy::PREPARING,
            close_done: false,
            cpu_prev,
            cpu_threads,
            cpu: None,
            disk: DiskBusy::new(),
            drives,
            disks: Vec::new(),
            meter_at: now,
        }
    }

    fn running(&self) -> bool {
        self.worker.as_ref().is_some_and(|t| !t.is_finished())
    }

    fn sync_errors(&mut self) {
        let rev = self.st.error_rev.load(Acquire);
        if rev != self.cached_error_rev {
            self.cached_errors = self.st.errors.lock().unwrap_or_else(|e| e.into_inner()).clone();
            self.cached_error_rev = rev;
        }
    }

    fn poll(&mut self) -> bool {
        self.sync_errors();
        let now = Instant::now();
        let phase = self.st.phase.load(Relaxed);
        let done = if phase == copy::VERIFYING { self.st.checked.load(Relaxed) } else { self.st.done.load(Relaxed) };
        if phase != self.seen_phase {
            self.seen_phase = phase;
            self.speed = 0.0;
            self.last_sample = (now, done);
        }
        let dt = now.duration_since(self.last_sample.0).as_secs_f64();
        if dt >= 0.45 {
            let rate = done.saturating_sub(self.last_sample.1) as f64 / dt;
            self.speed = if self.speed == 0.0 { rate } else { self.speed * 0.65 + rate * 0.35 };
            self.last_sample = (now, done);
            if self.running() && matches!(phase, copy::COPYING | copy::VERIFYING) && !self.st.paused.load(Relaxed) {
                let r = rate as f32;
                self.peak = self.peak.max(r);
                if self.samples.len() >= SPEED_SAMPLES {
                    self.samples.pop_front();
                }
                self.samples.push_back(r);
            }
        }
        if now.duration_since(self.meter_at).as_millis() >= 900 {
            self.meter_at = now;
            self.cpu = Some(monitor::read_cpu(&mut self.cpu_prev, &mut self.cpu_threads));
            if let Some(d) = self.disk.as_mut() {
                let all = d.read();
                let find = |l: &Option<String>| l.as_ref().and_then(|l| monitor::disk_of(&all, l).map(|i| (l.clone(), all[i].1, i)));
                self.disks = match (find(&self.drives.0), find(&self.drives.1)) {
                    (Some(a), Some(b)) if a.2 == b.2 => vec![("Disco", a.0, a.1)],
                    (a, b) => [("Origem", a), ("Destino", b)].into_iter().filter_map(|(k, x)| x.map(|(l, p, _)| (k, l, p))).collect(),
                };
            }
        }
        let finished = !self.running();
        if finished {
            if let Some(h) = self.worker.take() {
                let _ = h.join();
            }
            self.sync_errors();
            self.done_at.get_or_insert(now);
            return true;
        }
        false
    }

    fn retry_errors(&mut self) {
        if self.running() {
            return;
        }
        self.sync_errors();
        let pairs = copy::retry_pairs(&self.job.items, &self.job.dest, &self.cached_errors);
        if pairs.is_empty() {
            return;
        }
        let st = Arc::new(CopyState::default());
        st.policy.store(copy::retry_policy(self.st.policy.load(Relaxed)), Relaxed);
        st.verify.store(self.st.verify.load(Relaxed), Relaxed);
        st.skip_cloud.store(self.st.skip_cloud.load(Relaxed), Relaxed);
        st.write_manifest.store(self.st.write_manifest.load(Relaxed), Relaxed);
        st.bw_limit.store(self.st.bw_limit.load(Relaxed), Relaxed);
        let rec_base = Record {
            name: self.job.name.clone(),
            dest: self.dest_path.clone(),
            items: self.job.items.iter().map(|p| p.display().to_string()).collect(),
            ..Default::default()
        };
        let now = Instant::now();
        self.st = st.clone();
        self.cached_error_rev = 0;
        self.cached_errors.clear();
        self.samples.clear();
        self.speed = 0.0;
        self.peak = 0.0;
        self.last_sample = (now, 0);
        self.done_at = None;
        self.started = now;
        self.seen_phase = copy::PREPARING;
        self.worker = Some(spawn_worker(st, pairs, self.job.mv, rec_base));
    }

    fn elapsed_secs(&self) -> u64 {
        self.done_at.unwrap_or_else(Instant::now).duration_since(self.started).as_secs()
    }
}

struct SimRun {
    cancel: Arc<AtomicBool>,
    result: Arc<Mutex<Option<DryRun>>>,
    worker: Option<std::thread::JoinHandle<()>>,
}

#[derive(Default)]
struct UiLocal {
    active: Option<ActiveCopy>,
    queue: VecDeque<Job>,
    /// Altura medida do editor de listas no quadro anterior.
    editor_h: f32,
    /// Altura medida do cartão esquerdo da fila ativa no quadro anterior.
    active_h: f32,
    /// Marca que a lista aberta no editor foi preenchida pela área de transferência.
    from_clip: bool,
    /// Simulação (dry-run) em andamento e último resultado da lista aberta.
    sim: Option<SimRun>,
    sim_result: Option<DryRun>,
}

fn reset_sim(l: &mut UiLocal) {
    if let Some(s) = l.sim.take() {
        s.cancel.store(true, Relaxed);
    }
    l.sim_result = None;
}

fn start_sim(job: Job) {
    LOCAL.with(|cell| {
        let mut l = cell.borrow_mut();
        reset_sim(&mut l);
        let cancel = Arc::new(AtomicBool::new(false));
        let result = Arc::new(Mutex::new(None));
        let c_bg = cancel.clone();
        let r_bg = result.clone();
        let worker = std::thread::spawn(move || {
            let dr = copylist::simulate(&job, &c_bg);
            if !c_bg.load(Relaxed) {
                *r_bg.lock().unwrap_or_else(|e| e.into_inner()) = Some(dr);
            }
        });
        l.sim = Some(SimRun { cancel, result, worker: Some(worker) });
    });
}

thread_local! {
    static LOCAL: RefCell<UiLocal> = RefCell::new(UiLocal::default());
}

fn spawn_worker(st: Arc<CopyState>, pairs: Vec<(PathBuf, PathBuf)>, mv: bool, rec: Record) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        copy::run_to(&pairs, mv, &st, copy::free_space);
        let errors = st.errors.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let result = match st.phase.load(Relaxed) {
            copy::NO_SPACE => copylist::NO_SPACE,
            copy::CANCELED => copylist::CANCELED,
            _ if !errors.is_empty() => copylist::ERRORS,
            _ if st.verify.load(Relaxed) => copylist::VERIFIED,
            _ => copylist::OK,
        };
        if mv && matches!(result, copylist::OK | copylist::VERIFIED) {
            copy::clear_clipboard(&pairs.iter().map(|p| p.0.clone()).collect::<Vec<_>>());
        }
        let rec = Record {
            at: copylist::now(),
            mv,
            result,
            bytes: st.ok_bytes.load(Relaxed),
            files: st.ok_files.load(Relaxed),
            errors,
            ..rec
        };
        let _ = copylist::append(&copylist::history_path(), &rec);
    })
}

fn from_text(items: &[PathBuf]) -> String {
    let mut s = items.first().map(|p| p.display().to_string()).unwrap_or_default();
    for p in items.iter().skip(1) {
        s.push_str(", ");
        s.push_str(&p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned()));
    }
    s
}

fn fmt_clock(s: u64) -> String {
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

fn blank() -> Job {
    Job {
        id: 0,
        name: String::new(),
        items: Vec::new(),
        dest: PathBuf::new(),
        when: When::Manual,
        policy: copy::SKIP,
        verify: false,
        mv: false,
        last: 0,
        skip_cloud: true,
        write_manifest: false,
        bw_limit: 0,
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

/// Abre a janela de cópia com a lista, num prisma.exe à parte. `quiet`: agendada, sem roubar o foco.
/// Com o Prisma como administrador, a janela abre com a permissão da pessoa (token do Explorer): a
/// lista vem de arquivos que qualquer programa da conta altera e não pode copiar como administrador.
/// Sem o token, nada abre (a agendada tenta no minuto seguinte); nunca cai para o administrador.
/// O arquivo temporário também é gravado e apagado com a permissão da pessoa: o %TEMP% é dela.
pub fn launch(job: &Job, quiet: bool) -> bool {
    use crate::sys::quick::as_user;
    use windows::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, ASFW_ANY};
    let elevated = crate::startup::is_elevated();
    let spec = if elevated { as_user(|| copylist::spec_file(job)).and_then(Result::ok) } else { copylist::spec_file(job).ok() };
    let Some(spec) = spec else { return false };
    let exe = std::env::current_exe().unwrap_or_default();
    let args = copy_args(&spec, quiet);
    let pid = if elevated {
        // A janela nasce pelo serviço de logon, não por nós: só ASFW_ANY a deixa vir para a frente.
        let dir = crate::sys::windows_dir().display().to_string();
        crate::sys::quick::run_as_user(&exe.display().to_string(), &args, &dir, Default::default()).then_some(ASFW_ANY)
    } else {
        use std::os::windows::process::CommandExt;
        std::process::Command::new(&exe).raw_arg(&args).spawn().ok().map(|ch| ch.id())
    };
    let Some(pid) = pid else {
        let rm = || drop(std::fs::remove_file(&spec));
        if elevated { as_user(rm); } else { rm(); }
        return false;
    };
    // Deixa a janela nova vir para a frente (a página está em foco; a agendada não rouba o foco).
    if !quiet {
        let _ = unsafe { AllowSetForegroundWindow(pid) };
    }
    true
}

/// Dispara uma cópia pedida na tela: com permissão comum roda na aba Fila ativa (com fila sequencial);
/// como administrador mantém o isolamento obrigatório abrindo `prisma.exe` com o token do Explorer.
fn start_copy(app: &mut App, job: Job) {
    if crate::startup::is_elevated() {
        if launch(&job, false) {
            app.toast.info("Janela de cópia aberta");
        } else {
            app.toast.info("Não deu para abrir a janela de cópia");
        }
        return;
    }
    LOCAL.with(|cell| {
        let mut l = cell.borrow_mut();
        if l.active.as_ref().is_some_and(ActiveCopy::running) {
            l.queue.push_back(job);
            app.toast.info("Adicionado à fila ativa");
        } else {
            l.active = Some(ActiveCopy::start(job));
        }
    });
    app.cp.tab = 3;
    app.invalidate();
}

/// Os argumentos do prisma.exe que roda a lista (lidos em `paste::run_args`).
fn copy_args(spec: &std::path::Path, quiet: bool) -> String {
    format!("\"--copy-file={}\"{}", spec.display(), if quiet { " --quiet" } else { "" })
}

fn load_history(d: &mut Data) {
    let path = copylist::history_path();
    let stamp = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
    // Enquanto uma cópia grava, o arquivo está trancado: fica a lista de antes e tenta de novo.
    if stamp != d.stamp || d.history.is_empty() {
        if let Some(v) = copylist::load_history(&path) {
            d.stamp = stamp;
            d.history = v;
        }
    }
    // Enquanto uma exclusão grava, o arquivo está trancado: fica a lista de antes e tenta de novo.
    let path = crate::sys::erase::history_path();
    let stamp = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
    if stamp != d.erased_stamp {
        if let Some(v) = crate::sys::erase::load(&path) {
            d.erased = v;
            d.erased_stamp = stamp;
        }
    }
}

/// Foto de teste (`--test-page=copies-erased`): a aba Excluídos com três exclusões de exemplo.
#[cfg(debug_assertions)]
pub fn test_erased(d: &mut Data) {
    use crate::sys::erase::Erased;
    let path = crate::sys::erase::history_path();
    d.erased_stamp = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
    d.tab = 2;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |t| t.as_secs() as i64);
    let item = |s: &str| s.to_string();
    d.erased = vec![
        Erased { at: now - 60, files: 12_344, bytes: 3_650_000_000, pending: 1, errors: 0, plan_b: true, items: vec![item(r"D:\Programas\WindowsApps antigo")] },
        Erased { at: now - 3_600, files: 3, bytes: 52_000_000, pending: 0, errors: 2, plan_b: false, items: vec![item(r"C:\Users\a\Downloads\video.mkv"), item(r"C:\Users\a\Downloads\b.zip"), item(r"C:\Users\a\Downloads\c.iso")] },
        Erased { at: now - 90_000, files: 45_210, bytes: 18_400_000_000, pending: 0, errors: 0, plan_b: false, items: vec![item(r"E:\Jogos\Jogo velho com nome bem comprido para ver o corte")] },
    ];
}

/// Sem conseguir ler o arquivo, `loaded` fica falso: tenta de novo no próximo segundo e nada grava
/// por cima das listas que estão lá.
fn load_jobs(d: &mut Data) {
    if !d.loaded {
        if let Ok(jobs) = copylist::load_jobs(&copylist::jobs_path()) {
            d.jobs = jobs;
            d.loaded = true;
        }
    }
}

/// Ao entrar na página.
pub fn enter(app: &mut App) {
    load_jobs(&mut app.cp);
    load_history(&mut app.cp);
}

/// Avança a fila ativa, recolhe simulação concluída e telemetria. Devolve `(ha_ativa, mudou_algo)`.
fn poll_queue() -> (bool, bool) {
    LOCAL.with(|cell| {
        let mut l = cell.borrow_mut();
        let mut changed = false;
        let mut advance = false;
        let mut clear_active = false;
        let mut running = false;
        let has_queued = !l.queue.is_empty();
        if let Some(a) = l.active.as_mut() {
            let was_running = a.running();
            let just_finished = a.poll();
            running = a.running();
            changed = was_running || just_finished;
            if !running {
                let phase = a.st.phase.load(Relaxed);
                let ok = phase == copy::DONE && a.cached_errors.is_empty() && a.st.error_rev.load(Acquire) == 0;
                if has_queued && (ok || phase == copy::CANCELED) {
                    advance = true;
                } else if ok && a.close_done && a.done_at.is_some_and(|t| t.elapsed().as_millis() >= 1200) {
                    clear_active = true;
                }
            }
        }
        if advance {
            if let Some(next) = l.queue.pop_front() {
                l.active = Some(ActiveCopy::start(next));
                running = true;
                changed = true;
            }
        } else if clear_active {
            l.active = None;
            changed = true;
        }
        let sim_done = l.sim.as_ref().is_some_and(|s| s.worker.as_ref().is_some_and(|w| w.is_finished()));
        if sim_done {
            if let Some(mut s) = l.sim.take() {
                if let Some(w) = s.worker.take() {
                    let _ = w.join();
                }
                if !s.cancel.load(Relaxed) {
                    l.sim_result = s.result.lock().unwrap_or_else(|e| e.into_inner()).take();
                }
                changed = true;
            }
        }
        (running || l.sim.is_some(), changed)
    })
}

/// A cada segundo: roda as listas cuja hora chegou, atualiza a fila ativa e relê o histórico.
pub fn tick(app: &mut App) {
    load_jobs(&mut app.cp);
    let now = copylist::now();
    if now != app.cp.checked {
        app.cp.checked = now;
        let (mut ran, mut failed) = (Vec::new(), Vec::new());
        // Só marca como feita a lista que abriu: a que falhou tenta de novo no próximo minuto.
        for j in app.cp.jobs.iter_mut().filter(|j| copylist::due(j, now)) {
            if launch(j, true) {
                j.last = now;
                ran.push(j.name.clone());
            } else {
                failed.push(j.name.clone());
            }
        }
        if !failed.is_empty() {
            app.log(&format!("cópia agendada não abriu: {}", failed.join(", ")));
        }
        if !ran.is_empty() {
            let _ = copylist::save_jobs(&copylist::jobs_path(), &app.cp.jobs);
            app.log(&format!("cópia agendada: {}", ran.join(", ")));
        }
    }
    let (active_running, queue_changed) = poll_queue();
    if app.page == Page::Copies {
        let before = (app.cp.stamp, app.cp.erased_stamp);
        load_history(&mut app.cp);
        if (app.cp.stamp, app.cp.erased_stamp) != before || active_running || queue_changed {
            app.invalidate();
        }
    }
}

/// O que veio da janela de escolher: 0 arquivos, 1 pastas (o que copiar), 2 destino.
pub fn picked(app: &mut App, kind: usize, paths: Vec<String>) {
    let Some(e) = app.cp.edit.as_mut() else { return };
    if kind == 2 {
        if let Some(p) = paths.into_iter().next() {
            e.job.dest = p.into();
            LOCAL.with(|c| reset_sim(&mut c.borrow_mut()));
        }
        return;
    }
    let mut added = false;
    for p in paths.into_iter().map(PathBuf::from) {
        if !e.job.items.contains(&p) {
            e.job.items.push(p);
            added = true;
        }
    }
    if added {
        LOCAL.with(|c| reset_sim(&mut c.borrow_mut()));
    }
}

/// "Nova cópia": uma lista nova, já com os arquivos copiados no Explorer, se houver.
fn new_list(app: &mut App) {
    let mut job = blank();
    let mut clip = false;
    if let Some((items, cut)) = copy::clipboard() {
        clip = !items.is_empty();
        job.items = items;
        job.mv = cut;
    }
    LOCAL.with(|c| {
        let mut l = c.borrow_mut();
        l.from_clip = clip;
        reset_sim(&mut l);
    });
    app.cp.tab = 1;
    app.cp.sel = None;
    app.cp.edit = Some(Edit::new(job));
}

fn active_status() -> (bool, bool, usize) {
    LOCAL.with(|c| {
        let l = c.borrow();
        let running = l.active.as_ref().is_some_and(ActiveCopy::running);
        let paused = running && l.active.as_ref().is_some_and(|a| a.st.paused.load(Relaxed));
        let count = usize::from(running) + l.queue.len();
        (running, paused, count)
    })
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    let (active_running, active_paused, active_count) = active_status();
    let pending_reboot: u64 = app.cp.erased.iter().map(|r| r.pending).sum();

    header_room(
        ui,
        a,
        "Cópias",
        "Histórico, listas agendadas, registro do Shift+Del e fila ativa com SHA-256.",
        196.0,
    );
    if active_running {
        let title_w = measure("Cópias", 24.0, Weight::Semibold, None).0;
        let bx = a.x + 28.0 + title_w + 12.0;
        let lbl = if active_paused { "1 cópia pausada" } else { "1 cópia ativa" };
        let col = if active_paused { WARN } else { ACCENT };
        if bx + 150.0 < a.right() - 180.0 {
            ui.badge_dot(bx, 27.0, 22.0, lbl, col);
        }
    }

    // No máximo 1 `button_prism` por visão: nas abas com CTA próprio (editor de lista ou fila com ação), o cabeçalho fica secundário.
    let active_has_cta = LOCAL.with(|c| {
        let l = c.borrow();
        l.active.is_some() || !app.cp.history.is_empty()
    });
    let header_prism = match app.cp.tab {
        0 | 2 => true,
        1 => app.cp.edit.is_none(),
        _ => !active_has_cta,
    };
    let new_r = rect(a.right() - 168.0, 24.0, 140.0, 44.0);
    let new_hit = if header_prism {
        ui.button_prism("cp-new", new_r, "Nova cópia", true)
    } else {
        ui.button("cp-new", new_r, "Nova cópia", false)
    };
    if new_hit {
        new_list(app);
    }

    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let tab_labels = [
        if app.cp.history.is_empty() { tr("Histórico").into_owned() } else { format!("{} ({})", tr("Histórico"), app.cp.history.len()) },
        if app.cp.jobs.is_empty() { tr("Listas de cópia").into_owned() } else { format!("{} ({})", tr("Listas de cópia"), app.cp.jobs.len()) },
        if pending_reboot > 0 {
            format!("{} ({})", tr("Excluídos"), tr(&format!("{pending_reboot} no reinício")))
        } else if app.cp.erased.is_empty() {
            tr("Excluídos").into_owned()
        } else {
            format!("{} ({})", tr("Excluídos"), app.cp.erased.len())
        },
        if active_count > 0 {
            format!("{} ({active_count})", tr("Fila ativa"))
        } else {
            tr("Fila ativa").into_owned()
        },
    ];
    ui.tabs("cp-tab", x, 88.0, &tab_labels, &mut app.cp.tab, true, (pending_reboot > 0).then_some(2));

    let foot_h = 56.0;
    let body = rect(x, 134.0, w, (a.h - 134.0 - foot_h - 24.0).max(220.0));
    match app.cp.tab {
        0 => history(ui, app, body),
        1 => lists(ui, app, body),
        2 => erased(ui, app, body, pending_reboot),
        _ => active_queue(ui, app, body),
    }

    let fy = body.bottom() + 10.0;
    let half = ((w - 10.0) / 2.0).floor();
    paste_key_toggle(ui, app, rect(x, fy, half, foot_h));
    del_key_toggle(ui, app, rect(x + half + 10.0, fy, w - half - 10.0, foot_h));
}

fn paste_key_toggle(ui: &mut Ui, app: &mut App, r: Rect) {
    let mut key_on = app.cfg.paste_key;
    if ui.switch_tile(
        "paste-key",
        r,
        "Ctrl+V nas pastas do Explorer cola pelo Prisma",
        "Arrastar com o mouse e Colar do menu continuam com o Windows",
        &mut key_on,
    ) {
        if key_on {
            ui.ask(
                "paste-key-on",
                "Substituir a cópia do Windows?",
                "Com o Prisma aberto, o Ctrl+V nas pastas do Explorer cola pela janela de cópia do Prisma. Arrastar com o mouse e o Colar do menu continuam com o Windows. Dá para desligar em Configurações ou em Cópias a qualquer hora.",
            );
        } else {
            app.set_paste_key(false);
        }
    }
    if ui.answered("paste-key-on") {
        app.set_paste_key(true);
    }
}

fn del_key_toggle(ui: &mut Ui, app: &mut App, r: Rect) {
    let mut key_on = app.cfg.del_key;
    if ui.switch_tile(
        "del-key",
        r,
        "Shift+Del nas pastas do Explorer apaga pelo Prisma",
        "Mais rápido, sem Lixeira, pede confirmação antes · Del comum intacto",
        &mut key_on,
    ) {
        if key_on {
            ui.ask(
                "del-key-on",
                "Apagar para sempre com o Shift+Del?",
                "Com o Prisma aberto, o Shift+Del nas pastas do Explorer e na Área de Trabalho apaga pelo Prisma, mais rápido que o Windows. Não passa pela Lixeira e não tem como recuperar. Como administrador, passa por cima das permissões, até em pastas como WindowsApps. Cada Shift+Del pede confirmação antes. O Del comum continua mandando para a Lixeira. Dá para desligar em Configurações ou em Cópias a qualquer hora.",
            );
        } else {
            app.set_del_key(false);
        }
    }
    if ui.answered("del-key-on") {
        app.set_del_key(true);
    }
}

fn result_chip(r: &Record) -> (String, Color) {
    match r.result {
        copylist::VERIFIED => (tr("Conferido").into_owned(), OK),
        copylist::ERRORS if r.errors.len() == 1 => (tr("1 erro").into_owned(), WARN),
        copylist::ERRORS => (tr(&format!("{} erros", r.errors.len())).into_owned(), WARN),
        copylist::CANCELED => (tr("Cancelado").into_owned(), MUTED),
        copylist::NO_SPACE => (tr("Sem espaço").into_owned(), REC),
        _ => (tr("Pronto").into_owned(), OK),
    }
}

fn history(ui: &mut Ui, app: &mut App, b: Rect) {
    ui.card(b);
    let ix = b.x + 16.0;
    let iw = b.w - 32.0;
    let ty = b.y + 12.0;

    let q = app.cp.search.to_lowercase();
    let shown: Vec<usize> = (0..app.cp.history.len())
        .filter(|&i| {
            let r = &app.cp.history[i];
            q.is_empty()
                || r.name.to_lowercase().contains(&q)
                || r.dest.to_lowercase().contains(&q)
                || r.items.iter().any(|s| s.to_lowercase().contains(&q))
        })
        .collect();

    let clear_w = (measure("Limpar histórico", 13.5, Weight::Semibold, None).0 + 28.0).clamp(136.0, 180.0);
    let count_s = tr(&format!("{} de {} registros", shown.len(), app.cp.history.len())).into_owned();
    let count_w = measure_raw(&count_s, 12.0, Weight::Regular).min(160.0) + 12.0;
    let sw = (iw - clear_w - count_w - 18.0).clamp(180.0, 360.0);
    let clear_x_w = if app.cp.search.is_empty() { 0.0 } else { 28.0 };
    ui.search("cp-search", rect(ix, ty, sw - clear_x_w, 34.0), &mut app.cp.search, "Procurar no histórico…");
    if !app.cp.search.is_empty() {
        let xr = rect(ix + sw - 26.0, ty + 4.0, 26.0, 26.0);
        if ui.is_hover(xr) {
            ui.c.round(xr, 6.0, CARD2);
        }
        ui.c.icon(xr.x + 5.0, xr.y + 5.0, 16.0, ICON_X, MUTED);
        if ui.hit("cp-search-x", xr) {
            app.cp.search.clear();
        }
    }
    ui.c.text_fit_raw(rect(b.right() - 16.0 - clear_w - count_w - 6.0, ty, count_w, 34.0), &count_s, 12.0, MUTED, Align::Right, Weight::Regular);
    if ui.button_ex("cp-clear", rect(b.right() - 16.0 - clear_w, ty, clear_w, 34.0), "Limpar histórico", false, !app.cp.history.is_empty()) {
        ui.ask("cp-clear-ask", "Limpar o histórico?", "As cópias somem desta lista. Os arquivos copiados não mudam.");
    }
    if ui.answered("cp-clear-ask") {
        let _ = copylist::clear_history(&copylist::history_path());
        app.cp.history.clear();
        app.cp.stamp = None;
    }

    let foot_y = b.bottom() - 34.0;
    let list = rect(b.x + 10.0, ty + 44.0, b.w - 20.0, (foot_y - (ty + 44.0) - 8.0).max(60.0));
    if shown.is_empty() {
        let msg = if app.cp.history.is_empty() {
            "Nenhuma cópia ainda. As cópias feitas pela janela do Prisma aparecem aqui."
        } else {
            "Nenhuma cópia encontrada para essa busca."
        };
        ui.c.text_wrap(rect(list.x + 10.0, list.y + 12.0, (list.w - 20.0).max(120.0), 48.0), msg, 13.5, MUTED, Weight::Regular);
    }

    ui.begin_rows("cp-hist", list, shown.len() as f32 * ROW);
    let first = (ui.scroll_y() / ROW).max(0.0) as usize;
    let visible = (list.h / ROW) as usize + 2;
    let (mut open, mut again) = (None, None);
    let act_dest_w = 74.0;
    let act_again_w = 78.0;
    let acts_w = act_dest_w + act_again_w + 6.0;
    let date_w = 122.0;
    let size_w = 98.0;
    let chip_col_w = 104.0;
    let mid_w = (list.w - date_w - size_w - chip_col_w - acts_w - 44.0).max(120.0);

    for (n, &i) in shown.iter().enumerate().skip(first).take(visible) {
        let y = list.y + n as f32 * ROW;
        let rec = &app.cp.history[i];
        let r = rect(list.x, y, list.w, ROW - 4.0);
        let hov = ui.is_hover(r);
        ui.c.round(r, 8.0, if hov { CARD2 } else { BG.alpha(0.55) });
        ui.c.round_line(r, 8.0, if hov { BORDER2 } else { BORDER.alpha(0.65) }, 1.0);

        ui.c.text_fit_raw(rect(r.x + 12.0, y + 8.0, date_w, 19.0), &date(rec.at), 12.5, TEXT2, Align::Left, Weight::Regular);
        ui.c.text_fit(rect(r.x + 12.0, y + 29.0, date_w, 17.0), if rec.mv { "Movido" } else { "Copiado" }, 11.5, MUTED, Align::Left, Weight::Regular);

        let from = if !rec.name.is_empty() {
            rec.name.clone()
        } else {
            let first_item = rec.items.first().map_or(String::new(), |s| std::path::Path::new(s).file_name().map_or(s.clone(), |n| n.to_string_lossy().into_owned()));
            if rec.items.len() > 1 { tr(&format!("{} e mais {}", first_item, rec.items.len() - 1)).into_owned() } else { first_item }
        };
        let fx = r.x + 12.0 + date_w + 8.0;
        let has_err = !rec.errors.is_empty();
        if has_err {
            ui.c.text_fit_raw(rect(fx, y + 5.0, mid_w, 18.0), &from, 13.0, TEXT, Align::Left, Weight::Semibold);
            ui.c.text_fit_raw(rect(fx, y + 22.0, mid_w, 15.0), &format!("→ {}", rec.dest), 11.5, MUTED, Align::Left, Weight::Regular);
            let why: Vec<String> = rec
                .errors
                .iter()
                .take(4)
                .map(|(p, w)| format!("{} — {}", std::path::Path::new(p).file_name().map_or(p.clone(), |n| n.to_string_lossy().into_owned()), tr(w)))
                .collect();
            let err_line = why.join(" · ");
            ui.c.text_raw(rect(fx, y + 37.0, mid_w, 15.0), &err_line, 11.0, WARN, Align::Left, Weight::Regular);
            ui.tip(rect(fx, y, mid_w, r.h), &why.join("\n"));
        } else {
            ui.c.text_fit_raw(rect(fx, y + 8.0, mid_w, 19.0), &from, 13.5, TEXT, Align::Left, Weight::Semibold);
            ui.c.text_raw(rect(fx, y + 29.0, mid_w, 17.0), &format!("→ {}", rec.dest), 12.0, MUTED, Align::Left, Weight::Regular);
            ui.tip(rect(fx, y, mid_w, r.h), &format!("{from}\n→ {}", rec.dest));
        }

        let sx = fx + mid_w + 8.0;
        ui.c.text_fit_raw(rect(sx, y + 8.0, size_w, 19.0), &size_text(rec.bytes), 12.5, TEXT2, Align::Right, Weight::Semibold);
        ui.c.text_fit_raw(rect(sx, y + 29.0, size_w, 17.0), &tr(&format!("{} arquivos", rec.files)), 11.5, MUTED, Align::Right, Weight::Regular);

        let (label, col) = result_chip(rec);
        let cw = (measure_raw(&label, 11.5, Weight::Semibold) + 18.0).clamp(28.0, chip_col_w);
        let cx = sx + size_w + 8.0 + (chip_col_w - cw) / 2.0;
        let chip_r = rect(cx, y + (r.h - 22.0) / 2.0, cw, 22.0);
        ui.c.round(chip_r, 11.0, col.alpha(0.14));
        ui.c.round_line(chip_r, 11.0, col.alpha(0.36), 1.0);
        ui.c.text_fit_raw(chip_r.inset_xy(6.0, 0.0), &label, 11.5, col, Align::Center, Weight::Semibold);

        let bx = r.right() - acts_w - 8.0;
        let bd = rect(bx, y + (r.h - 28.0) / 2.0, act_dest_w, 28.0);
        let ba = rect(bd.right() + 6.0, bd.y, act_again_w, 28.0);
        ui.tip(bd, "Abrir o destino");
        if ui.button(&format!("cp-h0-{i}"), bd, "Destino", false) {
            open = Some(i);
        }
        ui.tip(ba, "Copiar de novo");
        if ui.button(&format!("cp-h1-{i}"), ba, "De novo", false) {
            again = Some(i);
        }
    }
    ui.end_scroll();

    if let Some(i) = open {
        let dest = app.cp.history[i].dest.clone();
        let _ = std::process::Command::new(crate::sys::system_tool("explorer")).arg(dest).spawn();
    }
    if let Some(i) = again {
        let rec = &app.cp.history[i];
        let job = Job { name: rec.name.clone(), items: rec.items.iter().map(PathBuf::from).collect(), dest: rec.dest.clone().into(), mv: rec.mv, ..blank() };
        start_copy(app, job);
    }

    ui.c.line(ix, foot_y, b.right() - 16.0, foot_y, LINE, 1.0);
    ui.c.text_fit(
        rect(ix, foot_y + 7.0, iw, 20.0),
        "Guarda as últimas 500 cópias: caminhos, tamanhos e resultado, na pasta de dados do Prisma.",
        12.0,
        MUTED,
        Align::Left,
        Weight::Regular,
    );
}

/// O que o Shift+Del do Prisma apagou: só o registro, sem desfazer (não tem volta).
fn erased(ui: &mut Ui, app: &mut App, b: Rect, pending_reboot: u64) {
    ui.card(b);
    let ix = b.x + 16.0;
    let iw = b.w - 32.0;
    let mut top = b.y + 12.0;

    if pending_reboot > 0 {
        let msg = if pending_reboot == 1 {
            "1 item pendente para o próximo reinício: arquivos travados pelo sistema foram agendados para exclusão no boot (MoveFileEx).".to_string()
        } else {
            format!("{pending_reboot} itens pendentes para o próximo reinício: arquivos travados pelo sistema foram agendados para exclusão no boot (MoveFileEx).")
        };
        let bh = Ui::banner_h(iw, "", &msg);
        ui.banner(rect(ix, top, iw, bh), "", &msg, WARN);
        top += bh + 10.0;
    }

    let foot_y = b.bottom() - 34.0;
    let list = rect(b.x + 10.0, top, b.w - 20.0, (foot_y - top - 8.0).max(60.0));
    if app.cp.erased.is_empty() {
        ui.c.text_wrap(rect(list.x + 10.0, list.y + 12.0, (list.w - 20.0).max(120.0), 48.0), "Nada apagado pelo Shift+Del do Prisma ainda.", 13.5, MUTED, Weight::Regular);
    }

    ui.begin_rows("cp-erased", list, app.cp.erased.len() as f32 * ROW);
    let first = (ui.scroll_y() / ROW).max(0.0) as usize;
    let visible = (list.h / ROW) as usize + 2;
    let date_w = 126.0;
    let size_w = 104.0;
    let chip_col_w = 128.0;
    let mid_w = (list.w - date_w - size_w - chip_col_w - 42.0).max(120.0);

    for (n, rec) in app.cp.erased.iter().enumerate().skip(first).take(visible) {
        let y = list.y + n as f32 * ROW;
        let r = rect(list.x, y, list.w, ROW - 4.0);
        let hov = ui.is_hover(r);
        ui.c.round(r, 8.0, if hov { CARD2 } else { BG.alpha(0.55) });
        ui.c.round_line(r, 8.0, if hov { BORDER2 } else { BORDER.alpha(0.65) }, 1.0);

        ui.c.text_fit_raw(rect(r.x + 12.0, y + 8.0, date_w, 19.0), &date(rec.at), 12.5, TEXT2, Align::Left, Weight::Regular);
        ui.c.text_fit(rect(r.x + 12.0, y + 29.0, date_w, 17.0), "Apagado para sempre", 11.5, MUTED, Align::Left, Weight::Regular);

        let first_p = rec.items.first().map(std::path::Path::new);
        let name = first_p.and_then(|p| p.file_name()).map_or(String::new(), |n| n.to_string_lossy().into_owned());
        let name = if rec.items.len() > 1 { tr(&format!("{} e mais {}", name, rec.items.len() - 1)).into_owned() } else { name };
        let parent = first_p.and_then(|p| p.parent()).map_or(String::new(), |p| p.display().to_string());
        let fx = r.x + 12.0 + date_w + 8.0;

        if rec.plan_b {
            let plan_lbl = "Plano B · takeown/icacls";
            let pbw = (measure(plan_lbl, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
            if mid_w > pbw + 110.0 {
                let nw = measure_raw(&name, 13.5, Weight::Semibold).min(mid_w - pbw - 8.0);
                ui.c.text_fit_raw(rect(fx, y + 8.0, nw + 2.0, 19.0), &name, 13.5, TEXT, Align::Left, Weight::Semibold);
                ui.badge(fx + nw + 8.0, y + 8.0, 19.0, plan_lbl, ACCENT);
            } else {
                ui.c.text_fit_raw(rect(fx, y + 8.0, mid_w, 19.0), &name, 13.5, TEXT, Align::Left, Weight::Semibold);
            }
        } else {
            ui.c.text_fit_raw(rect(fx, y + 8.0, mid_w, 19.0), &name, 13.5, TEXT, Align::Left, Weight::Semibold);
        }
        ui.c.text_raw(rect(fx, y + 29.0, mid_w, 17.0), &parent, 12.0, MUTED, Align::Left, Weight::Regular);

        let sx = fx + mid_w + 8.0;
        ui.c.text_fit_raw(rect(sx, y + 8.0, size_w, 19.0), &size_text(rec.bytes), 12.5, TEXT2, Align::Right, Weight::Semibold);
        ui.c.text_fit_raw(rect(sx, y + 29.0, size_w, 17.0), &tr(&format!("{} arquivos", rec.files)), 11.5, MUTED, Align::Right, Weight::Regular);

        let (label, col) = if rec.pending > 0 {
            (tr(&format!("{} no reinício", rec.pending)).into_owned(), WARN)
        } else if rec.errors == 1 {
            (tr("1 erro").into_owned(), WARN)
        } else if rec.errors > 1 {
            (tr(&format!("{} erros", rec.errors)).into_owned(), WARN)
        } else {
            (tr("Apagado").into_owned(), OK)
        };
        let cw = (measure_raw(&label, 11.5, Weight::Semibold) + 18.0).clamp(28.0, chip_col_w);
        let chip = rect(r.right() - cw - 10.0, y + (r.h - 22.0) / 2.0, cw, 22.0);
        ui.c.round(chip, 11.0, col.alpha(0.14));
        ui.c.round_line(chip, 11.0, col.alpha(0.36), 1.0);
        ui.c.text_fit_raw(chip.inset_xy(6.0, 0.0), &label, 11.5, col, Align::Center, Weight::Semibold);

        let mut tip: Vec<String> = rec.items.iter().take(8).cloned().collect();
        if rec.items.len() > 8 {
            tip.push(tr(&format!("e mais {}", rec.items.len() - 8)).into_owned());
        }
        if rec.pending > 0 {
            tip.push(tr(&format!("{} itens ficaram para o próximo reinício", rec.pending)).into_owned());
        }
        if rec.plan_b {
            tip.push(tr("Usou o plano B (takeown e icacls)").into_owned());
        }
        ui.tip(r, &tip.join("\n"));
    }
    ui.end_scroll();

    ui.c.line(ix, foot_y, b.right() - 16.0, foot_y, LINE, 1.0);
    ui.c.text_fit(
        rect(ix, foot_y + 7.0, iw, 20.0),
        "Só o registro do que o Shift+Del do Prisma apagou: não passa pela Lixeira e não tem volta. Guarda as últimas 500.",
        12.0,
        MUTED,
        Align::Left,
        Weight::Regular,
    );
}

/// Quando a lista roda, em poucas palavras.
fn when_text(j: &Job) -> String {
    match copylist::next_slot(j.when, copylist::now()) {
        _ if j.when == When::Manual => tr("Só quando eu mandar").into_owned(),
        Some(t) => tr(&format!("Próxima: {}", date(t))).into_owned(),
        None => tr("Já rodou").into_owned(),
    }
}

fn lists(ui: &mut Ui, app: &mut App, b: Rect) {
    let lw = (b.w * 0.30).clamp(248.0, 304.0);
    let l = rect(b.x, b.y, lw, b.h);
    ui.card(l);

    let head_lbl = format!("{} ({})", tr("Listas salvas"), app.cp.jobs.len());
    ui.c.text_fit_raw(rect(l.x + 14.0, l.y + 12.0, lw - 126.0, 26.0), &head_lbl, 12.5, TEXT2, Align::Left, Weight::Semibold);
    if ui.button("cp-add", rect(l.right() - 108.0, l.y + 10.0, 96.0, 28.0), "+ Nova lista", false) {
        LOCAL.with(|c| {
            let mut loc = c.borrow_mut();
            loc.from_clip = false;
            reset_sim(&mut loc);
        });
        app.cp.sel = None;
        app.cp.edit = Some(Edit::new(blank()));
    }

    let list = rect(l.x + 8.0, l.y + 46.0, l.w - 16.0, (l.h - 54.0).max(40.0));
    if app.cp.jobs.is_empty() {
        ui.c.text_wrap(
            rect(list.x + 8.0, list.y + 8.0, (list.w - 16.0).max(80.0), 80.0),
            "Nenhuma lista ainda. Uma lista junta arquivos e pastas de vários lugares para copiar juntos.",
            13.0,
            MUTED,
            Weight::Regular,
        );
    }
    ui.begin_scroll("cp-jobs", list, app.cp.jobs.len() as f32 * 58.0);
    let mut pick = None;
    for (i, j) in app.cp.jobs.iter().enumerate() {
        let y = list.y + i as f32 * 58.0;
        let r = rect(list.x, y, list.w, 54.0);
        let sel = app.cp.sel == Some(i);
        if sel {
            ui.c.round(r, 8.0, CARD2);
            ui.c.round_line(r, 8.0, ACCENT.alpha(0.38), 1.0);
            ui.c.round(rect(r.x + 2.0, r.y + 10.0, 3.0, r.h - 20.0), 1.5, ACCENT);
        } else if ui.is_hover(r) {
            ui.c.round(r, 8.0, CARD2);
            ui.c.round_line(r, 8.0, BORDER2.alpha(0.65), 1.0);
        }
        if ui.hit(&format!("cp-j{i}"), r) {
            pick = Some(i);
        }
        let scheduled = j.when != When::Manual && copylist::next_slot(j.when, copylist::now()).is_some();
        let (st_lbl, st_col) = if j.when == When::Manual {
            ("Manual", MUTED)
        } else if scheduled {
            ("Agendado", ACCENT)
        } else {
            ("Já rodou", OK)
        };
        let pw = (measure(st_lbl, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
        let name = if j.name.is_empty() { tr("Lista sem nome").into_owned() } else { j.name.clone() };
        ui.c.text_fit_raw(rect(r.x + 12.0, y + 7.0, (r.w - 28.0 - pw).max(60.0), 20.0), &name, 13.5, TEXT, Align::Left, Weight::Semibold);
        ui.badge(r.right() - pw - 8.0, y + 7.0, 20.0, st_lbl, st_col);
        ui.c.text_fit_raw(rect(r.x + 12.0, y + 30.0, r.w - 24.0, 18.0), &when_text(j), 12.0, if scheduled { ACCENT } else { MUTED }, Align::Left, Weight::Regular);
    }
    ui.end_scroll();
    if let Some(i) = pick {
        LOCAL.with(|c| {
            let mut loc = c.borrow_mut();
            loc.from_clip = false;
            reset_sim(&mut loc);
        });
        app.cp.sel = Some(i);
        app.cp.edit = Some(Edit::new(app.cp.jobs[i].clone()));
    }

    let r = rect(l.right() + 12.0, b.y, b.w - lw - 12.0, b.h);
    ui.card(r);
    if app.cp.edit.is_none() {
        ui.c.text_wrap(rect(r.x + 20.0, r.y + 20.0, r.w - 40.0, 60.0), "Escolha uma lista para ver e mudar, ou crie uma nova.", 14.0, MUTED, Weight::Regular);
        return;
    }
    editor(ui, app, r);
}

fn editor(ui: &mut Ui, app: &mut App, r: Rect) {
    let _ = poll_queue();
    let host = app.hub;
    let saved = app.cp.sel.is_some();
    let (from_clip, prev_h, sim_running, sim_result) = LOCAL.with(|c| {
        let l = c.borrow();
        (l.from_clip, l.editor_h, l.sim.is_some(), l.sim_result.clone())
    });
    let Some(e) = app.cp.edit.as_mut() else { return };

    let x = r.x + 18.0;
    let w = r.w - 36.0;
    let area = rect(r.x, r.y + 6.0, r.w, (r.h - 68.0).max(80.0));
    let est_h = prev_h.max(520.0 + e.job.items.len() as f32 * 34.0);
    ui.begin_scroll("cp-edit", area, est_h);
    let mut y = area.y + 10.0;

    // Cabeçalho do editor.
    let head = if saved { "Editar lista de cópia" } else { "Nova lista de cópia" };
    if !saved && from_clip && !e.job.items.is_empty() {
        let b_lbl = "Preenchido da área de transferência";
        let bw = (measure(b_lbl, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
        ui.title(rect(x, y, (w - bw - 10.0).max(120.0), 22.0), head);
        if w > bw + 140.0 {
            ui.badge(x + w - bw, y + 1.0, 20.0, b_lbl, ACCENT);
        }
    } else {
        ui.title(rect(x, y, w, 22.0), head);
    }
    y += 32.0;

    // Nome.
    ui.label(rect(x, y, w, 18.0), "Nome", MUTED);
    ui.search("cp-name", rect(x, y + 20.0, w.min(420.0), 34.0), &mut e.job.name, "Ex.: Backup das fotos");
    y += 66.0;

    // O que copiar + botões inline.
    let post = |kind: usize| unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
            Some(host),
            crate::app::WM_PICK_COPY,
            windows::Win32::Foundation::WPARAM(kind),
            windows::Win32::Foundation::LPARAM(0),
        );
    };
    let what_lbl = format!("{} ({})", tr("O que copiar"), e.job.items.len());
    let bf_w = 162.0;
    let bd_w = 142.0;
    ui.c.text_fit_raw(rect(x, y, (w - bf_w - bd_w - 16.0).max(120.0), 28.0), &what_lbl, 12.5, MUTED, Align::Left, Weight::Regular);
    if w >= 450.0 {
        if ui.button("cp-files", rect(x + w - bf_w - bd_w - 6.0, y, bf_w, 28.0), "+ Adicionar arquivos", false) {
            post(0);
        }
        if ui.button("cp-folder", rect(x + w - bd_w, y, bd_w, 28.0), "+ Adicionar pasta", false) {
            post(1);
        }
        y += 34.0;
    } else {
        y += 24.0;
        if ui.button("cp-files", rect(x, y, bf_w, 28.0), "+ Adicionar arquivos", false) {
            post(0);
        }
        if ui.button("cp-folder", rect(x + bf_w + 6.0, y, bd_w, 28.0), "+ Adicionar pasta", false) {
            post(1);
        }
        y += 34.0;
    }

    let mut drop_idx = None;
    if e.job.items.is_empty() {
        ui.c.text(rect(x, y, w, 26.0), "Nada ainda.", 13.0, MUTED, Align::Left, Weight::Regular);
        y += 28.0;
    } else {
        for (i, p) in e.job.items.iter().enumerate() {
            let row = rect(x, y, w, 30.0);
            ui.c.round(row, 7.0, BG);
            ui.c.round_line(row, 7.0, BORDER, 1.0);
            let ps = p.display().to_string();
            ui.c.text_raw(rect(x + 10.0, y, (w - 46.0).max(40.0), 30.0), &ps, 12.5, TEXT2, Align::Left, Weight::Regular);
            ui.tip(rect(x + 10.0, y, (w - 46.0).max(40.0), 30.0), &ps);
            let xr = rect(row.right() - 28.0, y + 3.0, 24.0, 24.0);
            let hov = ui.is_hover(xr);
            if hov {
                ui.c.round(xr, 5.0, CARD2);
            }
            ui.c.icon(xr.x + 4.0, xr.y + 4.0, 16.0, ICON_X, if hov { WARN } else { MUTED });
            ui.tip(xr, "Tirar da lista");
            if ui.hit(&format!("cp-x{i}"), xr) {
                drop_idx = Some(i);
            }
            y += 35.0;
        }
    }
    if let Some(i) = drop_idx {
        e.job.items.remove(i);
        LOCAL.with(|c| reset_sim(&mut c.borrow_mut()));
    }
    y += 10.0;

    // Para onde.
    ui.label(rect(x, y, w, 18.0), "Para onde", MUTED);
    let pick_w = 112.0;
    let dr = rect(x, y + 20.0, (w - pick_w - 8.0).max(120.0), 34.0);
    ui.c.round(dr, 8.0, BG);
    ui.c.round_line(dr, 8.0, BORDER, 1.0);
    let dest = e.job.dest.display().to_string();
    if dest.is_empty() {
        ui.c.text(dr.inset_xy(10.0, 0.0), "Nenhuma pasta escolhida", 13.0, MUTED, Align::Left, Weight::Regular);
    } else {
        ui.c.text_raw(dr.inset_xy(10.0, 0.0), &dest, 13.0, TEXT, Align::Left, Weight::Regular);
        ui.tip(dr, &dest);
    }
    if ui.button("cp-dest", rect(dr.right() + 8.0, dr.y, pick_w, 34.0), "Escolher", false) {
        post(2);
    }
    y += 66.0;

    // Quando (segmentado se couber; pílulas responsivas se estreito).
    ui.label(rect(x, y, w, 18.0), "Quando", MUTED);
    y += 22.0;
    if Ui::segment_width(&WHEN) + 6.0 <= w {
        ui.segment("cp-when", x + 3.0, y + 2.0, 32.0, &WHEN, &mut e.kind);
        y += 44.0;
    } else {
        let (mut cx, mut cy) = (x, y);
        for (i, t) in WHEN.iter().enumerate() {
            let cw = Ui::pill_chip_w(t);
            if cx > x && cx + cw > x + w {
                cx = x;
                cy += 34.0;
            }
            if ui.pill_chip(&format!("cp-w{i}"), rect(cx, cy, cw, 28.0), t, e.kind == i, ACCENT) {
                e.kind = i;
            }
            cx += cw + 6.0;
        }
        y = cy + 38.0;
    }

    if e.kind == 3 {
        let (mut cx, mut cy) = (x, y);
        for (i, d) in DAYS.iter().enumerate() {
            let on = e.days & (1 << i) != 0;
            let cw = Ui::pill_chip_w(d).max(48.0);
            if cx > x && cx + cw > x + w {
                cx = x;
                cy += 34.0;
            }
            if ui.pill_chip(&format!("cp-d{i}"), rect(cx, cy, cw, 28.0), d, on, ACCENT) {
                e.days ^= 1 << i;
            }
            cx += cw + 6.0;
        }
        y = cy + 38.0;
    }

    if e.kind > 0 {
        let mut sx = x;
        let mut sy = y;
        let mut field = |ui: &mut Ui, key: &str, label: &str, v: &mut u32, range: (u32, u32)| {
            if sx > x && sx + 116.0 > x + w {
                sx = x;
                sy += 60.0;
            }
            ui.label(rect(sx, sy, 116.0, 18.0), label, MUTED);
            ui.stepper(key, rect(sx, sy + 20.0, 116.0, 32.0), v, range, 1, "");
            sx += 126.0;
        };
        if e.kind == 1 {
            field(ui, "cp-day", "Dia", &mut e.day, (1, 31));
            field(ui, "cp-month", "Mês", &mut e.month, (1, 12));
        }
        field(ui, "cp-hour", "Hora", &mut e.hour, (0, 23));
        field(ui, "cp-min", "Minuto", &mut e.minute, (0, 59));
        y = sy + 64.0;
    }

    // Política de conflito.
    ui.label(rect(x, y, w, 18.0), "Se o arquivo já existir no destino", MUTED);
    y += 22.0;
    let pol_names = [POLICIES[0].0, POLICIES[1].0, POLICIES[2].0, POLICIES[3].0];
    let mut pol_idx = POLICIES.iter().position(|&(_, p)| p == e.job.policy).unwrap_or(0);
    let prev_policy = e.job.policy;
    if Ui::segment_width(&pol_names) + 6.0 <= w {
        if ui.segment("cp-pol", x + 3.0, y + 2.0, 32.0, &pol_names, &mut pol_idx) {
            e.job.policy = POLICIES[pol_idx].1;
        }
        y += 46.0;
    } else {
        let (mut cx, mut cy) = (x, y);
        for (i, &(lbl, p)) in POLICIES.iter().enumerate() {
            let cw = Ui::pill_chip_w(lbl);
            if cx > x && cx + cw > x + w {
                cx = x;
                cy += 34.0;
            }
            if ui.pill_chip(&format!("cp-p{i}"), rect(cx, cy, cw, 28.0), lbl, e.job.policy == p, ACCENT) {
                e.job.policy = p;
            }
            cx += cw + 6.0;
        }
        y = cy + 38.0;
    }
    if e.job.policy != prev_policy {
        LOCAL.with(|c| reset_sim(&mut c.borrow_mut()));
    }

    // Switches pílula: SHA-256, Mover, Proteção Nuvem e Manifesto .sha256.
    let prev_verify = e.job.verify;
    let prev_cloud = e.job.skip_cloud;
    let prev_manifest = e.job.write_manifest;
    if w >= 480.0 {
        let hw = ((w - 10.0) / 2.0).floor();
        ui.switch_tile("cp-verify", rect(x, y, hw, 56.0), "Conferir com hash (SHA-256)", "Relê o destino e valida integridade", &mut e.job.verify);
        ui.switch_tile("cp-mv", rect(x + hw + 10.0, y, w - hw - 10.0, 56.0), "Mover em vez de copiar", "Remove da origem só após confirmar", &mut e.job.mv);
        y += 64.0;
        ui.switch_tile("cp-cloud", rect(x, y, hw, 56.0), "Pular só na nuvem (OneDrive)", "Evita baixar placeholders desidratados", &mut e.job.skip_cloud);
        ui.switch_tile("cp-manifest", rect(x + hw + 10.0, y, w - hw - 10.0, 56.0), "Exportar manifesto .sha256", "Grava prisma-checksums.sha256 no destino", &mut e.job.write_manifest);
        y += 68.0;
    } else {
        ui.switch_tile("cp-verify", rect(x, y, w, 56.0), "Conferir com hash (SHA-256)", "Relê o destino e valida integridade", &mut e.job.verify);
        ui.switch_tile("cp-mv", rect(x, y + 64.0, w, 56.0), "Mover em vez de copiar", "Remove da origem só após confirmar", &mut e.job.mv);
        ui.switch_tile("cp-cloud", rect(x, y + 128.0, w, 56.0), "Pular só na nuvem (OneDrive)", "Evita baixar placeholders desidratados", &mut e.job.skip_cloud);
        ui.switch_tile("cp-manifest", rect(x, y + 192.0, w, 56.0), "Exportar manifesto .sha256", "Grava prisma-checksums.sha256 no destino", &mut e.job.write_manifest);
        y += 260.0;
    }
    if e.job.skip_cloud != prev_cloud {
        LOCAL.with(|c| reset_sim(&mut c.borrow_mut()));
    }
    if e.job.write_manifest && !prev_manifest {
        e.job.verify = true;
    } else if !e.job.verify && prev_verify {
        e.job.write_manifest = false;
    }

    // Resumo da simulação (dry-run) sem tocar no disco.
    if sim_running {
        let body = "Analisando arquivos no destino sem copiar nem baixar arquivos da nuvem…";
        let bh = Ui::banner_h(w, "Simulando lista…", body);
        ui.banner(rect(x, y, w, bh), "Simulando lista…", body, ACCENT);
        y += bh + 12.0;
    } else if let Some(dr) = sim_result {
        let mut parts = vec![tr(&format!("{} arquivos ({}) a copiar", dr.files_to_copy, size_text(dr.bytes_to_copy))).into_owned()];
        if dr.files_skipped_up_to_date > 0 {
            parts.push(tr(&format!("{} já atualizados ({}, pulados)", dr.files_skipped_up_to_date, size_text(dr.bytes_skipped))).into_owned());
        }
        if dr.cloud_placeholders_skipped > 0 {
            parts.push(tr(&format!("{} só na nuvem (pulados)", dr.cloud_placeholders_skipped)).into_owned());
        }
        if dr.missing_sources > 0 {
            parts.push(tr(&format!("{} origens ausentes", dr.missing_sources)).into_owned());
        }
        if dr.errors > 0 {
            parts.push(tr(&format!("{} erros de leitura", dr.errors)).into_owned());
        }
        let body = parts.join(" · ");
        let tone = if dr.missing_sources > 0 || dr.errors > 0 { WARN } else { OK };
        let bh = Ui::banner_h(w, "Resultado da simulação (sem alterar o disco)", &body);
        ui.banner(rect(x, y, w, bh), "Resultado da simulação (sem alterar o disco)", &body, tone);
        y += bh + 12.0;
    }

    let note = "A cópia agendada roda com o Prisma aberto na bandeja. Se o PC estiver desligado na hora, ela roda assim que o Prisma abrir.";
    let nh = measure(note, 12.0, Weight::Regular, Some(w.max(120.0))).1.ceil().max(20.0);
    ui.c.text_wrap(rect(x, y, w, nh + 4.0), note, 12.0, MUTED, Weight::Regular);
    y += nh + 16.0;

    let used = y - area.y;
    if (used - prev_h).abs() > 1.0 {
        LOCAL.with(|c| c.borrow_mut().editor_h = used);
        ui.s.needs_redraw = true;
    }
    ui.end_scroll();

    // Botões fixos embaixo.
    let bar_y = r.bottom() - 56.0;
    ui.c.line(x, bar_y - 8.0, r.right() - 18.0, bar_y - 8.0, LINE, 1.0);
    let del_w = 112.0;
    if ui.button_tone("cp-del", rect(x, bar_y, del_w, 38.0), "Apagar lista", REC, saved) {
        ui.ask("cp-del-ask", "Apagar esta lista?", "A lista e a agenda dela somem. Os arquivos não mudam.");
    }

    let now = copylist::now();
    let mut sim_job: Option<Result<Job, &'static str>> = None;
    let mut run_job: Option<Result<Job, &'static str>> = None;
    let mut save_job: Option<Result<Job, &'static str>> = None;
    let save_w = 104.0;
    let run_w = 122.0;
    let sim_w = 112.0;
    let rx = r.right() - 18.0;
    if ui.button_ex("cp-sim", rect(rx - save_w - run_w - sim_w - 16.0, bar_y, sim_w, 38.0), if sim_running { "Simulando…" } else { "Testar lista" }, false, !sim_running) {
        sim_job = Some(e.job(now));
    }
    if ui.button("cp-run", rect(rx - save_w - run_w - 8.0, bar_y, run_w, 38.0), "Copiar agora", false) {
        run_job = Some(e.job(now));
    }
    if ui.button_prism("cp-save", rect(rx - save_w, bar_y, save_w, 38.0), "Salvar", true) {
        save_job = Some(e.job(now));
    }

    if let Some(res) = sim_job {
        match res {
            Ok(j) => {
                start_sim(j);
                ui.s.needs_redraw = true;
            }
            Err(why) => app.toast.info(why),
        }
    }
    if let Some(res) = run_job {
        match res {
            Ok(j) => start_copy(app, j),
            Err(why) => app.toast.info(why),
        }
    }
    if let Some(res) = save_job {
        match res {
            Ok(_) if !app.cp.loaded => app.toast.info("Não deu para salvar a lista"),
            Ok(mut j) => {
                // Salvar conta como a última vez: um horário que já passou hoje não roda na hora.
                j.last = now;
                let d = &mut app.cp;
                match d.sel {
                    Some(i) if i < d.jobs.len() => d.jobs[i] = j.clone(),
                    _ => {
                        j.id = d.jobs.iter().map(|o| o.id).max().unwrap_or(0) + 1;
                        d.jobs.push(j.clone());
                        d.sel = Some(d.jobs.len() - 1);
                    }
                }
                LOCAL.with(|c| c.borrow_mut().from_clip = false);
                d.edit = Some(Edit::new(j));
                if copylist::save_jobs(&copylist::jobs_path(), &d.jobs).is_ok() {
                    app.toast.info("Lista salva");
                } else {
                    app.toast.info("Não deu para salvar a lista");
                }
            }
            Err(why) => app.toast.info(why),
        }
    }
    if ui.answered("cp-del-ask") {
        let d = &mut app.cp;
        if let Some(i) = d.sel.filter(|&i| i < d.jobs.len()) {
            d.jobs.remove(i);
            let _ = copylist::save_jobs(&copylist::jobs_path(), &d.jobs);
        }
        d.sel = None;
        d.edit = None;
        LOCAL.with(|c| reset_sim(&mut c.borrow_mut()));
    }
}

/// Aba "Fila ativa": barra tonal azul única, telemetria, gráfico de velocidade e controles reais.
fn active_queue(ui: &mut Ui, app: &mut App, b: Rect) {
    let _ = poll_queue();
    let rw = (b.w * 0.31).clamp(240.0, 320.0);
    let lw = (b.w - rw - 12.0).max(360.0);
    let left = rect(b.x, b.y, lw, b.h);
    let right = rect(left.right() + 12.0, b.y, b.w - lw - 12.0, b.h);

    let mut restart_job: Option<Job> = None;
    let mut open_lists = false;

    LOCAL.with(|cell| {
        let mut l = cell.borrow_mut();
        let prev_act_h = l.active_h;
        let mut new_act_h: Option<f32> = None;

        // --- Cartão esquerdo: cópia ativa ou resumo pronto ---
        if let Some(a) = l.active.as_mut() {
            a.sync_errors();
            let phase = a.st.phase.load(Relaxed);
            let paused = a.st.paused.load(Relaxed);
            let running = a.running();
            let verify = a.st.verify.load(Relaxed);
            let policy = a.st.policy.load(Relaxed);
            let asking = a.st.asking.load(Relaxed);
            let bw_limit = a.st.bw_limit.load(Relaxed);
            let write_manifest = a.st.write_manifest.load(Relaxed);
            let cloud_skipped = a.st.cloud_skipped.load(Relaxed);
            let up_to_date_skipped = a.st.up_to_date_skipped.load(Relaxed);
            let done_b = a.st.done.load(Relaxed);
            let total_b = a.st.total.load(Relaxed);
            let checked_b = a.st.checked.load(Relaxed);
            let check_tot = a.st.check_total.load(Relaxed);
            let files_done = a.st.files_done.load(Relaxed);
            let files_tot = a.st.files.load(Relaxed);
            let need_b = a.st.need.load(Relaxed);
            let free_b = a.st.free.load(Relaxed);
            let current = a.st.current.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let err_count = a.cached_errors.len();

            let (cur_b, all_b) = if phase == copy::VERIFYING { (checked_b, check_tot) } else { (done_b, total_b) };
            let frac = if all_b == 0 {
                if phase == copy::DONE { 1.0 } else { 0.0 }
            } else {
                (cur_b as f64 / all_b as f64).clamp(0.0, 1.0) as f32
            };
            let live = running && matches!(phase, copy::COPYING | copy::VERIFYING) && !paused;

            let (title, b_lbl, b_col, bar_col) = match phase {
                copy::PREPARING => (tr("Preparando a lista de arquivos…").into_owned(), "Preparando", ACCENT, ACCENT),
                copy::NO_SPACE => (tr("Falta espaço no destino").into_owned(), "Sem espaço", REC, REC),
                copy::CANCELED => (tr("Cancelado").into_owned(), "Cancelado", MUTED, WARN),
                copy::DONE if err_count == 0 && check_tot > 0 => (tr("Pronto, tudo conferido").into_owned(), "Concluído", OK, OK),
                copy::DONE if err_count == 0 => (tr("Pronto").into_owned(), "Concluído", OK, OK),
                copy::DONE => (tr(&format!("Pronto, com {} erros", err_count)).into_owned(), "Com erros", WARN, WARN),
                _ if paused => (tr("Pausado").into_owned(), "Pausado", WARN, WARN),
                copy::VERIFYING => (tr("Conferindo as cópias (SHA-256)…").into_owned(), "Conferindo hash", ACCENT, ACCENT),
                _ if a.job.mv => (tr(&format!("Movendo para {}", a.dest_name)).into_owned(), "Em andamento", ACCENT, ACCENT),
                _ => (tr(&format!("Copiando para {}", a.dest_name)).into_owned(), "Em andamento", ACCENT, ACCENT),
            };

            if running && !paused {
                ui.card_on(left);
            } else {
                ui.card(left);
                if paused {
                    ui.c.round_line(left, 12.0, WARN.alpha(0.42), 1.0);
                }
            }

            let ix = left.x + 18.0;
            let iw = left.w - 36.0;
            let foot_bar_h = 52.0;
            let scroll_r = rect(left.x, left.y + 4.0, left.w, (left.h - foot_bar_h - 4.0).max(120.0));
            ui.begin_scroll("cp-act-scroll", scroll_r, prev_act_h.max(540.0));
            let mut y = scroll_r.y + 12.0;

            let pct_txt = format!("{:.1}%", frac * 100.0).replace('.', crate::i18n::comma());
            ui.c.text_fit_raw(rect(ix + iw - 96.0, y - 2.0, 96.0, 30.0), &pct_txt, 24.0, bar_col, Align::Right, Weight::Semibold);
            let bw = (measure(b_lbl, 11.5, Weight::Semibold, None).0 + 28.0).max(38.0);
            let title_max = (iw - 104.0 - bw - 8.0).max(110.0);
            let tw = measure_raw(&title, 15.0, Weight::Semibold).min(title_max);
            ui.c.text_fit_raw(rect(ix, y, tw + 2.0, 22.0), &title, 15.0, TEXT, Align::Left, Weight::Semibold);
            ui.badge_dot(ix + tw + 8.0, y, 22.0, b_lbl, b_col);
            y += 28.0;

            let lbl_w = measure_raw(&tr("De:"), 12.0, Weight::Regular).max(measure_raw(&tr("Para:"), 12.0, Weight::Regular)) + 8.0;
            ui.c.text(rect(ix, y, lbl_w, 17.0), "De:", 12.0, MUTED, Align::Left, Weight::Regular);
            ui.c.text_raw(rect(ix + lbl_w, y, (iw - lbl_w).max(60.0), 17.0), &a.from, 12.0, TEXT2, Align::Left, Weight::Regular);
            ui.tip(rect(ix, y, iw, 17.0), &a.from);
            y += 18.0;
            ui.c.text(rect(ix, y, lbl_w, 17.0), "Para:", 12.0, MUTED, Align::Left, Weight::Regular);
            ui.c.text_raw(rect(ix + lbl_w, y, (iw - lbl_w).max(60.0), 17.0), &a.dest_path, 12.0, TEXT2, Align::Left, Weight::Regular);
            ui.tip(rect(ix, y, iw, 17.0), &a.dest_path);
            y += 24.0;

            // Barra de progresso tonal única.
            ui.progress_bar(rect(ix, y, iw, 9.0), frac, bar_col);
            y += 19.0;

            // Grade de KPIs / telemetria (2x4).
            let eta = if live && a.speed > 1.0 {
                fmt_clock((all_b.saturating_sub(cur_b) as f64 / a.speed) as u64)
            } else {
                "—".into()
            };
            let spd = if live && a.speed > 1.0 { fmt_rate(a.speed as u64) } else { "—".into() };
            let d0 = a.disks.first().map_or_else(|| ("Origem", "—".to_string()), |d| (d.0, format!("{} {:.0}%", d.1, d.2)));
            let d1 = a.disks.get(1).map_or_else(|| ("Destino", "—".to_string()), |d| (d.0, format!("{} {:.0}%", d.1, d.2)));
            let kpis = [
                ("Copiado", format!("{} / {}", size_text(done_b), size_text(total_b))),
                ("Arquivos", format!("{files_done} / {files_tot}")),
                ("Velocidade", spd),
                ("Tempo restante", eta),
                ("CPU", a.cpu.map_or_else(|| "—".into(), |p| format!("{p:.0}%"))),
                d0,
                d1,
                ("Tempo decorrido", fmt_clock(a.elapsed_secs())),
            ];
            let cols = if iw < 440.0 { 2 } else { 4 };
            let kw = ((iw - (cols - 1) as f32 * 8.0) / cols as f32).floor();
            let kh = 46.0;
            for (idx, (k, v)) in kpis.iter().enumerate() {
                let col_i = idx % cols;
                let row_i = idx / cols;
                let kr = rect(ix + col_i as f32 * (kw + 8.0), y + row_i as f32 * (kh + 6.0), kw, kh);
                ui.c.round(kr, 8.0, BG);
                ui.c.round_line(kr, 8.0, BORDER, 1.0);
                ui.c.text_fit(rect(kr.x + 10.0, kr.y + 6.0, kr.w - 20.0, 14.0), k, 11.0, MUTED, Align::Left, Weight::Regular);
                ui.c.text_fit_raw(rect(kr.x + 10.0, kr.y + 22.0, kr.w - 20.0, 18.0), v, 13.0, TEXT, Align::Left, Weight::Semibold);
            }
            let kpi_rows = kpis.len().div_ceil(cols);
            y += kpi_rows as f32 * (kh + 6.0) + 6.0;

            // Sparkline de velocidade.
            let gr = rect(ix, y, iw, 74.0);
            ui.c.round(gr, 9.0, BG);
            ui.c.round_line(gr, 9.0, BORDER, 1.0);
            ui.c.text_fit(rect(gr.x + 10.0, gr.y + 6.0, gr.w - 150.0, 16.0), "Velocidade em tempo real", 11.5, MUTED, Align::Left, Weight::Regular);
            let peak_txt = if a.peak > 1.0 {
                format!("{}: {}", tr("Pico"), fmt_rate(a.peak as u64))
            } else {
                format!("{}: —", tr("Pico"))
            };
            ui.c.text_fit_raw(rect(gr.right() - 144.0, gr.y + 6.0, 134.0, 16.0), &peak_txt, 11.5, TEXT2, Align::Right, Weight::Regular);
            let plot = rect(gr.x + 10.0, gr.y + 24.0, gr.w - 20.0, 42.0);
            if a.samples.len() >= 2 && a.peak > 0.0 {
                let top = a.peak * 1.15;
                a.spark_vals.clear();
                a.spark_vals.extend(a.samples.iter().map(|s| (s / top * 100.0).clamp(0.0, 100.0)));
                ui.c.sparkline(plot, &a.spark_vals, if paused { WARN } else { ACCENT }, 1.8);
            } else {
                ui.c.line(plot.x, plot.bottom() - 2.0, plot.right(), plot.bottom() - 2.0, LINE, 1.0);
            }
            y += 82.0;

            // Arquivo atual ou aviso de espaço.
            let cur_r = rect(ix, y, iw, 28.0);
            ui.c.round(cur_r, 7.0, BG);
            ui.c.round_line(cur_r, 7.0, if phase == copy::NO_SPACE { WARN.alpha(0.5) } else { BORDER }, 1.0);
            let cur_txt = if phase == copy::NO_SPACE {
                tr(&format!("Precisa de {} e há {} livres. Nada foi copiado.", size_text(need_b), size_text(free_b))).into_owned()
            } else if current.is_empty() {
                tr(if running { "Aguardando…" } else { "Fila concluída" }).into_owned()
            } else {
                current.clone()
            };
            ui.c.text_raw(cur_r.inset_xy(10.0, 0.0), &cur_txt, 11.5, if phase == copy::NO_SPACE { WARN } else { TEXT2 }, Align::Left, Weight::Regular);
            ui.tip(cur_r, &cur_txt);
            y += 34.0;

            if cloud_skipped > 0 || up_to_date_skipped > 0 {
                let mut notes = Vec::new();
                if up_to_date_skipped > 0 {
                    notes.push(tr(&format!("{up_to_date_skipped} já atualizados pulados")).into_owned());
                }
                if cloud_skipped > 0 {
                    notes.push(tr(&format!("{cloud_skipped} só na nuvem pulados")).into_owned());
                }
                ui.c.text_fit_raw(rect(ix, y, iw, 16.0), &notes.join(" · "), 11.5, MUTED, Align::Left, Weight::Regular);
                y += 20.0;
            }

            // Conflito (quando não está na conferência).
            if phase != copy::VERIFYING {
                let clbl = if asking {
                    "Já existe um arquivo com esse nome. Escolha para todos:"
                } else {
                    "Arquivos que já existem no destino"
                };
                ui.c.text_fit(rect(ix, y, iw, 18.0), clbl, 12.0, if asking { WARN } else { MUTED }, Align::Left, Weight::Regular);
                y += 22.0;
                let pol_names = [POLICIES[0].0, POLICIES[1].0, POLICIES[2].0, POLICIES[3].0];
                let mut pol_idx = POLICIES.iter().position(|&(_, p)| p == policy).unwrap_or(0);
                if Ui::segment_width(&pol_names) + 6.0 <= iw {
                    if ui.segment("cp-act-pol", ix + 3.0, y + 2.0, 30.0, &pol_names, &mut pol_idx) {
                        a.st.policy.store(POLICIES[pol_idx].1, Relaxed);
                    }
                    y += 42.0;
                } else {
                    let (mut cx, mut cy) = (ix, y);
                    for (i, &(lbl, p)) in POLICIES.iter().enumerate() {
                        let cw = Ui::pill_chip_w(lbl);
                        if cx > ix && cx + cw > ix + iw {
                            cx = ix;
                            cy += 34.0;
                        }
                        if ui.pill_chip(&format!("cp-act-p{i}"), rect(cx, cy, cw, 28.0), lbl, policy == p, ACCENT) {
                            a.st.policy.store(p, Relaxed);
                        }
                        cx += cw + 6.0;
                    }
                    y = cy + 36.0;
                }
            }

            // Limite de velocidade ajustável ao vivo (MB/s).
            ui.c.text_fit(rect(ix, y, iw, 18.0), "Limite de velocidade", 12.0, MUTED, Align::Left, Weight::Regular);
            y += 22.0;
            let (mut bx, mut by) = (ix, y);
            for (i, &(lbl, bps)) in BW_PRESETS.iter().enumerate() {
                let cw = Ui::pill_chip_w(lbl);
                if bx > ix && bx + cw > ix + iw {
                    bx = ix;
                    by += 32.0;
                }
                if ui.pill_chip(&format!("cp-act-bw{i}"), rect(bx, by, cw, 26.0), lbl, bw_limit == bps, ACCENT) {
                    a.st.bw_limit.store(bps, Relaxed);
                }
                bx += cw + 6.0;
            }
            y = by + 34.0;

            // Switches pílula SHA-256, Manifesto .sha256 e Limpar ao terminar.
            let mut ver_on = verify;
            let mut man_on = write_manifest;
            let hw = ((iw - 10.0) / 2.0).floor();
            if iw >= 430.0 {
                if ui.switch_tile("cp-act-ver", rect(ix, y, hw, 48.0), "Conferir com hash (SHA-256)", "", &mut ver_on) {
                    a.st.verify.store(ver_on, Relaxed);
                    if !ver_on {
                        a.st.write_manifest.store(false, Relaxed);
                    }
                }
                ui.switch_tile("cp-act-close", rect(ix + hw + 10.0, y, iw - hw - 10.0, 48.0), "Limpar ao terminar", "", &mut a.close_done);
                y += 54.0;
                if ui.switch_tile("cp-act-man", rect(ix, y, iw, 46.0), "Exportar manifesto .sha256", "Grava prisma-checksums.sha256 ao finalizar a conferência", &mut man_on) {
                    a.st.write_manifest.store(man_on, Relaxed);
                    if man_on {
                        a.st.verify.store(true, Relaxed);
                    }
                }
                y += 54.0;
            } else {
                if ui.switch_tile("cp-act-ver", rect(ix, y, iw, 46.0), "Conferir com hash (SHA-256)", "", &mut ver_on) {
                    a.st.verify.store(ver_on, Relaxed);
                    if !ver_on {
                        a.st.write_manifest.store(false, Relaxed);
                    }
                }
                ui.switch_tile("cp-act-close", rect(ix, y + 52.0, iw, 46.0), "Limpar ao terminar", "", &mut a.close_done);
                if ui.switch_tile("cp-act-man", rect(ix, y + 104.0, iw, 46.0), "Exportar manifesto .sha256", "", &mut man_on) {
                    a.st.write_manifest.store(man_on, Relaxed);
                    if man_on {
                        a.st.verify.store(true, Relaxed);
                    }
                }
                y += 158.0;
            }
            new_act_h = Some(y - scroll_r.y + 8.0);
            ui.end_scroll();

            // Barra de ações fixa no rodapé do cartão esquerdo.
            let ay = left.bottom() - 44.0;
            ui.c.line(ix, ay - 8.0, left.right() - 18.0, ay - 8.0, LINE, 1.0);
            if running {
                let mut rx = left.right() - 18.0;
                let cancel_w = 104.0;
                rx -= cancel_w;
                if ui.button_tone("cp-act-cancel", rect(rx, ay, cancel_w, 34.0), "Cancelar", REC, true) {
                    a.st.cancel.store(true, Relaxed);
                }
                let pause_w = 112.0;
                rx -= pause_w + 8.0;
                if ui.button_prism("cp-act-pause", rect(rx, ay, pause_w, 34.0), if paused { "Retomar" } else { "Pausar" }, true) {
                    a.st.paused.store(!paused, Relaxed);
                }
                let ver_lbl = if phase == copy::VERIFYING {
                    "Conferindo…"
                } else if verify {
                    "SHA-256 ligado"
                } else {
                    "Conferir"
                };
                let ver_w = (measure(ver_lbl, 13.5, Weight::Semibold, None).0 + 28.0).clamp(100.0, 148.0);
                rx -= ver_w + 8.0;
                if ui.button_ex("cp-act-verify-go", rect(rx, ay, ver_w, 34.0), ver_lbl, false, phase != copy::VERIFYING && !verify) {
                    a.st.verify.store(true, Relaxed);
                }
            } else {
                let mut rx = left.right() - 18.0;
                let again_w = 156.0;
                rx -= again_w;
                if ui.button_prism("cp-act-restart", rect(rx, ay, again_w, 34.0), "Copiar novamente", true) {
                    restart_job = Some(a.job.clone());
                }
                if err_count > 0 {
                    let retry_w = 132.0;
                    rx -= retry_w + 8.0;
                    if ui.button_tone("cp-act-retry", rect(rx, ay, retry_w, 34.0), "Tentar erros", WARN, true) {
                        a.retry_errors();
                    }
                }
            }
        } else {
            // Estado ocioso estruturado: mostra resumo da última cópia + estrutura da fila pronta.
            ui.card(left);
            let ix = left.x + 18.0;
            let iw = left.w - 36.0;
            let mut y = left.y + 16.0;

            let title = "Fila ativa";
            let tw = measure(title, 15.0, Weight::Semibold, None).0;
            ui.title(rect(ix, y, tw + 4.0, 22.0), title);
            ui.badge_dot(ix + tw + 12.0, y, 22.0, "Em espera", MUTED);
            ui.c.text_raw(rect(ix + iw - 84.0, y - 2.0, 84.0, 28.0), "0,0%", 22.0, MUTED, Align::Right, Weight::Semibold);
            y += 32.0;

            ui.progress_bar(rect(ix, y, iw, 9.0), 0.0, ACCENT);
            y += 20.0;

            let last = app.cp.history.first();
            let kpis = [
                ("Última cópia", last.map_or_else(|| "—".into(), |r| size_text(r.bytes))),
                ("Arquivos", last.map_or_else(|| "—".into(), |r| r.files.to_string())),
                ("Velocidade", "—".into()),
                ("Tempo restante", "—".into()),
            ];
            let kw = ((iw - 24.0) / 4.0).floor();
            for (i, (k, v)) in kpis.iter().enumerate() {
                let kr = rect(ix + i as f32 * (kw + 8.0), y, kw, 48.0);
                ui.c.round(kr, 8.0, BG);
                ui.c.round_line(kr, 8.0, BORDER, 1.0);
                ui.c.text_fit(rect(kr.x + 10.0, kr.y + 6.0, kr.w - 20.0, 14.0), k, 11.0, MUTED, Align::Left, Weight::Regular);
                ui.c.text_fit_raw(rect(kr.x + 10.0, kr.y + 23.0, kr.w - 20.0, 18.0), v, 13.0, TEXT, Align::Left, Weight::Semibold);
            }
            y += 60.0;

            let gr = rect(ix, y, iw, 74.0);
            ui.c.round(gr, 9.0, BG);
            ui.c.round_line(gr, 9.0, BORDER, 1.0);
            ui.c.text_fit(rect(gr.x + 10.0, gr.y + 6.0, gr.w - 20.0, 16.0), "Velocidade em tempo real", 11.5, MUTED, Align::Left, Weight::Regular);
            ui.c.line(gr.x + 12.0, gr.bottom() - 12.0, gr.right() - 12.0, gr.bottom() - 12.0, LINE, 1.0);
            y += 86.0;

            let hint = if crate::startup::is_elevated() {
                "Nenhuma cópia em andamento aqui. Como o Prisma está como administrador, cópias iniciadas abrem na janela dedicada com a permissão do usuário."
            } else {
                "Nenhuma cópia em andamento. Inicie uma lista em Listas de cópia ou repita uma cópia do Histórico para acompanhar progresso, velocidade e SHA-256 aqui."
            };
            let hh = measure(hint, 13.0, Weight::Regular, Some(iw.max(120.0))).1.ceil().max(24.0);
            ui.c.text_wrap(rect(ix, y, iw, hh + 4.0), hint, 13.0, MUTED, Weight::Regular);

            let ay = left.bottom() - 46.0;
            ui.c.line(ix, ay - 8.0, left.right() - 18.0, ay - 8.0, LINE, 1.0);
            if let Some(rec) = app.cp.history.first() {
                let rw_btn = 188.0;
                if ui.button_prism("cp-idle-again", rect(left.right() - 18.0 - rw_btn, ay, rw_btn, 36.0), "Copiar última novamente", true) {
                    restart_job = Some(Job {
                        name: rec.name.clone(),
                        items: rec.items.iter().map(PathBuf::from).collect(),
                        dest: rec.dest.clone().into(),
                        mv: rec.mv,
                        ..blank()
                    });
                }
                if ui.button("cp-idle-lists", rect(left.right() - 18.0 - rw_btn - 148.0, ay, 140.0, 36.0), "Listas de cópia", false) {
                    open_lists = true;
                }
            } else if ui.button("cp-idle-lists", rect(left.right() - 18.0 - 150.0, ay, 150.0, 36.0), "Listas de cópia", false) {
                open_lists = true;
            }
        }

        if let Some(h) = new_act_h {
            if (h - prev_act_h).abs() > 1.0 {
                l.active_h = h;
                ui.s.needs_redraw = true;
            }
        }

        // --- Cartão direito: Próximas na fila ---
        ui.card(right);
        let rx = right.x + 16.0;
        let rw_in = right.w - 32.0;
        let q_cnt = l.queue.len().to_string();
        let q_bw = (measure_raw(&q_cnt, 11.5, Weight::Semibold) + 18.0).max(28.0);
        ui.title(rect(rx, right.y + 14.0, (rw_in - q_bw - 8.0).max(80.0), 22.0), "Próximas na fila");
        ui.badge_raw(right.right() - 16.0 - q_bw, right.y + 14.0, 20.0, &q_cnt, if l.queue.is_empty() { MUTED } else { ACCENT });

        let q_foot_h = 56.0;
        let q_list = rect(right.x + 10.0, right.y + 44.0, right.w - 20.0, (right.h - 44.0 - q_foot_h - 6.0).max(60.0));
        let mut drop_q: Option<usize> = None;

        if !l.queue.is_empty() {
            ui.begin_scroll("cp-q-list", q_list, l.queue.len() as f32 * 66.0);
            for (i, qj) in l.queue.iter().enumerate() {
                let qr = rect(q_list.x, q_list.y + i as f32 * 66.0, q_list.w, 60.0);
                ui.c.round(qr, 8.0, BG);
                ui.c.round_line(qr, 8.0, BORDER, 1.0);
                let nm = if qj.name.is_empty() { tr("Cópia avulsa").into_owned() } else { qj.name.clone() };
                ui.c.text_fit_raw(rect(qr.x + 10.0, qr.y + 6.0, (qr.w - 44.0).max(60.0), 18.0), &nm, 13.0, TEXT, Align::Left, Weight::Semibold);
                let xr = rect(qr.right() - 26.0, qr.y + 4.0, 22.0, 22.0);
                ui.c.icon(xr.x + 3.0, xr.y + 3.0, 16.0, ICON_X, if ui.is_hover(xr) { WARN } else { MUTED });
                if ui.hit(&format!("cp-qx-{i}"), xr) {
                    drop_q = Some(i);
                }
                ui.c.text_raw(rect(qr.x + 10.0, qr.y + 24.0, qr.w - 20.0, 15.0), &format!("→ {}", qj.dest.display()), 11.5, MUTED, Align::Left, Weight::Regular);
                let meta = tr(&format!("{} itens", qj.items.len())).into_owned();
                ui.c.text_fit_raw(rect(qr.x + 10.0, qr.y + 40.0, qr.w - 92.0, 15.0), &meta, 11.0, TEXT2, Align::Left, Weight::Regular);
                if qj.verify {
                    let sw = (measure("SHA-256", 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
                    ui.badge(qr.right() - sw - 8.0, qr.y + 38.0, 18.0, "SHA-256", OK);
                }
            }
            ui.end_scroll();
        } else {
            let now = copylist::now();
            let mut upcoming: Vec<(&Job, i64)> = app
                .cp
                .jobs
                .iter()
                .filter_map(|j| copylist::next_slot(j.when, now).map(|t| (j, t)))
                .collect();
            upcoming.sort_by_key(|(_, t)| *t);
            if upcoming.is_empty() {
                ui.c.text_wrap(
                    rect(q_list.x + 6.0, q_list.y + 4.0, (q_list.w - 12.0).max(80.0), 60.0),
                    "Nenhuma outra cópia aguardando.",
                    12.5,
                    MUTED,
                    Weight::Regular,
                );
            } else {
                ui.begin_scroll("cp-q-sched", q_list, upcoming.len() as f32 * 64.0 + 22.0);
                ui.c.text(rect(q_list.x + 4.0, q_list.y, q_list.w - 8.0, 18.0), "Agendadas a seguir", 11.5, MUTED, Align::Left, Weight::Semibold);
                for (i, (j, t)) in upcoming.iter().enumerate() {
                    let qr = rect(q_list.x, q_list.y + 22.0 + i as f32 * 64.0, q_list.w, 58.0);
                    ui.c.round(qr, 8.0, BG);
                    ui.c.round_line(qr, 8.0, BORDER, 1.0);
                    let nm = if j.name.is_empty() { tr("Lista sem nome").into_owned() } else { j.name.clone() };
                    ui.c.text_fit_raw(rect(qr.x + 10.0, qr.y + 6.0, qr.w - 20.0, 18.0), &nm, 12.5, TEXT, Align::Left, Weight::Semibold);
                    ui.c.text_raw(rect(qr.x + 10.0, qr.y + 24.0, qr.w - 20.0, 15.0), &format!("→ {}", j.dest.display()), 11.0, MUTED, Align::Left, Weight::Regular);
                    ui.c.text_fit_raw(rect(qr.x + 10.0, qr.y + 40.0, qr.w - 88.0, 14.0), &date(*t), 11.0, ACCENT, Align::Left, Weight::Regular);
                    if j.verify {
                        let sw = (measure("SHA-256", 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
                        ui.badge(qr.right() - sw - 8.0, qr.y + 37.0, 18.0, "SHA-256", OK);
                    }
                }
                ui.end_scroll();
            }
        }
        if let Some(i) = drop_q {
            l.queue.remove(i);
        }

        let qfy = right.bottom() - q_foot_h;
        ui.c.line(rx, qfy, right.right() - 16.0, qfy, LINE, 1.0);
        ui.c.text_wrap(
            rect(rx, qfy + 8.0, rw_in, q_foot_h - 12.0),
            "Cada cópia roda com o token do usuário (sem elevar permissões da fila).",
            11.5,
            MUTED,
            Weight::Regular,
        );
    });

    if let Some(job) = restart_job {
        start_copy(app, job);
    }
    if open_lists {
        app.cp.tab = 1;
        ui.s.needs_redraw = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// O pedido chega inteiro ao prisma.exe sem administrador, mesmo com espaço no caminho.
    #[test]
    fn copy_args_survive_the_command_line() {
        let spec = std::path::Path::new(r"C:\Users\Ana Maria\AppData\Local\Temp\prisma_copia_1_2.txt");
        for quiet in [false, true] {
            let line = windows::core::HSTRING::from(format!(r#""C:\Prisma\prisma.exe" {}"#, copy_args(spec, quiet)));
            let mut n = 0;
            let argv = unsafe { windows::Win32::UI::Shell::CommandLineToArgvW(windows::core::PCWSTR(line.as_ptr()), &mut n) };
            let args: Vec<String> = (0..n as usize).map(|i| unsafe { (*argv.add(i)).to_string().unwrap() }).collect();
            let _ = unsafe { windows::Win32::Foundation::LocalFree(Some(windows::Win32::Foundation::HLOCAL(argv as _))) };
            let file = args.iter().find_map(|a| a.strip_prefix("--copy-file=")).unwrap();
            assert_eq!(std::path::Path::new(file), spec);
            assert_eq!(args.iter().any(|a| a == "--quiet"), quiet);
            assert_eq!(args.len(), 2 + quiet as usize);
        }
    }
}

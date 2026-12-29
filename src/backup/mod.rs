//! Backup em nuvem (Google Drive; fase 1 envia, fase 2 também apaga e baixa). Plano: `docs/PLANO_BACKUP.md`.
//!
//! API para a tela (`pages/backup.rs`). Tudo é rápido e não bloqueia: o motor roda em threads próprias.
//! - Conta: `has_client()`, `import_client(caminho do JSON do Google)`, `logged_in()`, `login()` (abre o
//!   navegador numa thread; `snapshot().login_busy`/`login_error`), `logout()`.
//! - Pastas: `folders()`, `add(raiz)`, `add_with(raiz, excl)`, `remove(id)`, `set_rules(id, Rules)`, `set_excl(id, padrões)`,
//!   `set_schedule(id, Schedule)`, `next_run(id)` (próximo horário em minutos locais, como
//!   `sys::copylist::now`; `sys::copylist::civil` dá data e hora).
//! - Estado: `snapshot()` (contagem por pasta: no PC e no Drive / só no PC / só no Drive / pendente, e o
//!   progresso: MB/s, arquivos, ETA, erros com motivo), `items(id, filtro, texto)` para a lista filtrável.
//! - Ações: `run_now()` ("Fazer agora"), `run_folder(id)` (só uma pasta), `check()` ("Conferir": refaz o índice pelo Drive), `pause(bool)`,
//!   `set_threads(1..=16)`, `set_chunk_mb(n)` (vira múltiplo de 256 KiB).
//! - Seleção (árvore, plano 5.2.2): entradas de `set_excl` que começam com `\` são caminhos ancorados na raiz
//!   (`\Sub\Pasta`, sem diferença de maiúsculas; tiram o item e tudo abaixo). `remote_under(id, caminhos)` →
//!   (arquivos, bytes) que já estão no Drive sob eles; `trash_remote(id, caminhos)` manda esses para a lixeira do
//!   Drive, arquivo por arquivo, na próxima rodada (o do PC fica).
//! - Fase 2 (regras `del_remote`, `del_local`, `download`): `simulate(id, Rules)` → `Sim` (o que iria para a
//!   lixeira do Drive, para a Lixeira do Windows e o que baixaria; lê o disco, chamar fora da thread da tela).
//!   Limite por rodada: `set_delete_limit(arquivos, %)` / `delete_limit()` (padrão 50 e 10%; 0 = sem esse);
//!   `set_delete_ask(false)` / `delete_ask()` desliga a pergunta e guarda os números;
//!   a pasta que passa dele não apaga nada e fica em `waiting(id)` (`Some(Sim)`) até `confirm_deletes(id, sim)`
//!   (não = esses saem do índice e ficam onde estão). Renomear ou mover no PC troca o nome lá sem reenviar;
//!   mudou dos dois lados: fica o do PC e o do Drive vira "nome (conflito AAAA-MM-DD).ext" (e baixa).
//!
//! O motor começa com `start()` (no `app::start`): roda ao abrir, quando a agenda de uma pasta manda e, nas
//! pastas com "sempre que tiver algo novo", 10 s depois da última mudança.
//! Linha de comando: `--backup-client=<json>`, `--backup-login`, e no debug `--test-backup=<pasta>`
//! (uma rodada para `Prisma Backup Teste/` no Drive, relatório em `<dados>\backup\teste\relatorio.txt`;
//! `--backup-threads=N`, `--backup-check`, `--backup-rules=11111`, `--backup-limit=<arquivos>,<%>`; índice por caminho da pasta, então duas pastas
//! de mesmo nome fazem dois "PCs" na mesma pasta do Drive) e `--test-backup-clean` (manda a pasta de teste para a lixeira).
//!
//! Saves de jogos (`saves`, plano 5.5): o Prisma Launcher pede pelo `prisma-link` (`saves::answer`); no debug
//! `--test-saves=<ação>` com `--saves-dir=` e `--saves-pc=` (ver `saves::run_test`).

// A página usa snapshot(); has_client, logged_in, next_run e COUNTING ficam na API sem chamador.
#![allow(dead_code)]

pub mod compress;
pub mod crypto;
pub mod drivefs;
pub(crate) mod gdrive;
pub(crate) mod http;
mod index;
pub(crate) mod oauth;
mod plan;
pub(crate) mod provider;
pub mod qbt;
mod run;
pub mod saves;
mod scan;
mod schedule;
pub mod snapshots;
mod speedtest;
pub mod stream;
pub mod torrent;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};

#[allow(unused_imports)]
pub use compress::{
    active_compress_units, archive_stem_clean, compute_unit_merkle_digest,
    effective_compress_owner, extract_tar_lz4_smart, extract_tar_lz4_to_dir, is_precompressed_ext,
    is_tar_lz4_name, list_tar_lz4_entries, normalize_compress_rel, pack_dir_to_tar_lz4,
    pack_entries_to_tar_lz4, pack_file_to_tar_lz4, sanitize_compress_rules,
    unit_remote_parent_and_base, CompressRule, CompressUpdateMode, CompressedRevisionRecord,
    CompressedUnitState, CompressedUnitsStore, ExtractOutcome, PackSource, PackStats, TarLz4Entry,
};
pub use plan::{eq_fold, inside, join, Item, Rules, Sim, Status, DEFAULT_EXCL};
pub use provider::Revision;
pub use run::{AuditReport, Progress, Summary};
pub use scan::Skipped;
pub use schedule::Schedule;
pub use speedtest::SpeedTestSnapshot;
#[cfg(debug_assertions)]
pub use speedtest::{ComboResult, Recommendation};

use run::Engine;

/// Uma pasta ou arquivo avulso do backup. `name` é o nome dele no Drive (único entre os itens).
#[derive(Clone, Debug, PartialEq)]
pub struct Folder {
    pub id: u32,
    pub root: PathBuf,
    pub name: String,
    pub rules: Rules,
    pub excl: Vec<String>,
    pub sched: Schedule,
    /// Última rodada que enviou, em minutos locais (0 = nunca).
    pub last: i64,
    /// Item único em vez de pasta (enviado direto para `Prisma Backup/<PC>/<name>`).
    pub is_file: bool,
    /// Pula automaticamente pastas de build, dependências e cache (ex.: `node_modules`, `target`, `.venv`).
    pub ignore_build: bool,
    /// Criptografia ponta a ponta (AES-256-GCM) antes de enviar ao Google Drive.
    pub encrypted: bool,
    /// Regras granulares de empacotamento `.tar.lz4` (raiz `""`, subpasta `"Sub\\Pasta"`, ou arquivo).
    pub compress_rules: Vec<CompressRule>,
}

impl Folder {
    /// Caminho real no disco para um `rel` do índice. Em arquivo único, `self.name` aponta para `self.root`
    /// e outros nomes relativos (ex.: cópia de conflito) ficam na pasta-mãe dele.
    pub fn local_path(&self, rel: &str) -> PathBuf {
        if !self.is_file {
            self.root.join(rel)
        } else if rel.eq_ignore_ascii_case(&self.name) {
            self.root.clone()
        } else {
            self.root.parent().unwrap_or(Path::new("")).join(rel)
        }
    }

    /// Pasta raiz do item presente no disco (ou pasta-mãe montada, em arquivo único).
    pub fn parent_present(&self) -> bool {
        if self.is_file {
            self.root.parent().is_some_and(Path::is_dir)
        } else {
            self.root.is_dir()
        }
    }

    pub fn shown(&self, rel: &str) -> String {
        if self.is_file { rel.to_string() } else { format!("{}\\{rel}", self.name) }
    }
}

#[derive(Clone, Debug)]
pub struct FolderView {
    pub id: u32,
    pub name: String,
    pub root: PathBuf,
    pub is_file: bool,
    /// Pasta ou disco ausente: nada acontece com ela.
    pub absent: bool,
    pub both: usize,
    pub local_only: usize,
    pub remote_only: usize,
    pub pending: usize,
    pub skipped: Skipped,
    /// Já foi varrida desde que o Prisma abriu (senão as contagens ainda são 0).
    pub scanned: bool,
    pub sched: Schedule,
    pub next: Option<i64>,
    pub encrypted: bool,
    /// Quantidade de unidades ativas de compactação `.tar.lz4` nesta pasta.
    pub compressed_units: usize,
}

#[derive(Clone, Debug)]
pub struct Snapshot {
    pub folders: Vec<FolderView>,
    pub progress: Progress,
    pub last_summary: Option<Summary>,
    pub has_client: bool,
    pub logged_in: bool,
    pub login_busy: bool,
    pub login_error: Option<String>,
    pub threads: usize,
    pub chunk_mb: u64,
    pub rate_limit_mb: u32,
    pub view_gen: u64,
}

static ENGINE: OnceLock<Arc<Engine>> = OnceLock::new();
static SPEEDTEST: OnceLock<Arc<speedtest::Runner>> = OnceLock::new();
static STARTED: AtomicBool = AtomicBool::new(false);
static LOGIN_BUSY: AtomicBool = AtomicBool::new(false);
static LOGIN_ERROR: Mutex<Option<String>> = Mutex::new(None);

fn engine() -> &'static Arc<Engine> {
    ENGINE.get_or_init(|| {
        let e = Engine::new_shared(crate::config::data_dir().join("backup"), "Prisma Backup", http::shared_limiter().clone());
        e.load_folders();
        Arc::new(e)
    })
}

fn speedtest() -> &'static Arc<speedtest::Runner> {
    SPEEDTEST.get_or_init(|| Arc::new(speedtest::Runner::new()))
}

/// Liga o motor (uma vez).
pub fn start() {
    if STARTED.swap(true, Relaxed) {
        return;
    }
    let e = engine().clone();
    let _ = std::thread::Builder::new().name("backup".into()).spawn(move || e.serve());
    torrent::start();
    stream::start_if_enabled();
    saves::flush_pending_keeps();
}

pub fn folders() -> Vec<Folder> {
    engine().folders.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn reload_folders() {
    engine().load_folders();
}

/// `child` é `parent` ou fica dentro dela (sem diferença de maiúsculas).
pub fn inside_path(child: &Path, parent: &Path) -> bool {
    let low = |p: &Path| p.components().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect::<Vec<_>>();
    low(child).starts_with(&low(parent))
}

/// Uma é a outra, ou está dentro dela (a tela recusa antes de abrir a árvore).
pub fn same_or_inside(a: &Path, b: &Path) -> bool {
    inside_path(a, b) || inside_path(b, a)
}

fn unique_name(list: &[Folder], root: &Path, is_file: bool) -> String {
    let base = root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| format!("Disco {}", root.display().to_string().trim_end_matches(['\\', ':'])));
    let taken = |cand: &str| list.iter().any(|f| f.name.eq_ignore_ascii_case(cand));
    if !taken(&base) {
        return base;
    }
    let split = is_file.then(|| base.rfind('.').filter(|&i| i > 0)).flatten();
    for n in 2.. {
        let cand = match split {
            Some(i) => format!("{} ({n}){}", &base[..i], &base[i..]),
            None => format!("{base} ({n})"),
        };
        if !taken(&cand) {
            return cand;
        }
    }
    base
}

fn bad_path(p: &Path) -> bool {
    p.display().to_string().contains(['\t', '\n', '\r'])
}

/// Põe uma pasta no backup (ex.: menu do Explorer) e pede a primeira rodada imediatamente.
pub fn add(root: &Path) -> Result<u32, &'static str> {
    add_inner(root, DEFAULT_EXCL.iter().map(|s| s.to_string()).collect(), Vec::new(), Schedule::default(), true)
}

/// `add` pela árvore da tela: entra em `Manual` e só varre localmente (sem enviar antes de ela ajustar
/// regras e exclusões em "Regras e agenda").
pub fn add_with(root: &Path, excl: Vec<String>) -> Result<u32, &'static str> {
    add_inner(root, excl, Vec::new(), Schedule::Manual, false)
}

/// `add_with` com regras granulares de compactação `.tar.lz4`.
pub fn add_with_full(
    root: &Path,
    excl: Vec<String>,
    compress_rules: Vec<CompressRule>,
) -> Result<u32, &'static str> {
    add_inner(root, excl, compress_rules, Schedule::Manual, false)
}

fn add_inner(
    root: &Path,
    excl: Vec<String>,
    compress_rules: Vec<CompressRule>,
    sched: Schedule,
    start_now: bool,
) -> Result<u32, &'static str> {
    if !root.is_absolute() || !root.is_dir() || bad_path(root) {
        return Err("pasta não encontrada");
    }
    let e = engine();
    let id = {
        let mut list = e.folders.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(hit) = list.iter().find(|f| same_or_inside(&f.root, root)) {
            return Err(if hit.is_file { "já existe um arquivo dessa pasta no backup" } else { "essa pasta já está no backup, ou dentro de outra que está" });
        }
        let name = unique_name(&list, root, false);
        let id = e.next_id.fetch_add(1, Relaxed);
        let excl = clean(excl);
        let compress_rules = compress::sanitize_compress_rules(compress_rules);
        list.push(Folder { id, root: root.to_path_buf(), name, rules: Rules::default(), excl, sched, last: 0, is_file: false, ignore_build: true, encrypted: false, compress_rules });
        id
    };
    e.save_folders();
    let idx = e.idx_path(id);
    let _ = std::fs::remove_file(&idx);
    let _ = std::fs::remove_file(index::wal_path(&idx));
    let _ = std::fs::remove_file(CompressedUnitsStore::store_path(&idx));
    if start_now {
        e.kick_one(id);
    } else {
        e.rescan_one(id);
    }
    Ok(id)
}

/// Põe um arquivo único no backup (enviado direto para `Prisma Backup/<PC>/<nome>`) e pede a primeira rodada.
pub fn add_file(path: &Path) -> Result<u32, &'static str> {
    if !path.is_absolute() || !path.is_file() || bad_path(path) {
        return Err("arquivo não encontrado");
    }
    let e = engine();
    let id = {
        let mut list = e.folders.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(hit) = list.iter().find(|f| same_or_inside(&f.root, path)) {
            return Err(if hit.is_file { "esse arquivo já está no backup" } else { "esse arquivo já está dentro de uma pasta do backup" });
        }
        let name = unique_name(&list, path, true);
        let id = e.next_id.fetch_add(1, Relaxed);
        list.push(Folder { id, root: path.to_path_buf(), name, rules: Rules::default(), excl: Vec::new(), sched: Schedule::default(), last: 0, is_file: true, ignore_build: false, encrypted: false, compress_rules: Vec::new() });
        id
    };
    e.save_folders();
    let idx = e.idx_path(id);
    let _ = std::fs::remove_file(&idx);
    let _ = std::fs::remove_file(index::wal_path(&idx));
    let _ = std::fs::remove_file(CompressedUnitsStore::store_path(&idx));
    e.kick_one(id);
    Ok(id)
}

/// Tira a pasta do backup. O que já está no Drive fica lá.
pub fn remove(id: u32) {
    let e = engine();
    e.folders.lock().unwrap_or_else(|e| e.into_inner()).retain(|f| f.id != id);
    e.save_folders();
    e.forget_view(id);
    let idx = e.idx_path(id);
    let _ = std::fs::remove_file(&idx);
    let _ = std::fs::remove_file(index::wal_path(&idx));
    let _ = std::fs::remove_file(CompressedUnitsStore::store_path(&idx));
}

fn change(id: u32, f: impl FnOnce(&mut Folder)) {
    let e = engine();
    if let Some(x) = e.folders.lock().unwrap_or_else(|e| e.into_inner()).iter_mut().find(|x| x.id == id) {
        f(x);
    }
    e.save_folders();
    // Agendada ou "só manual": a mudança vale na próxima rodada dela, sem enviar agora.
    if e.folders.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|x| x.id == id && x.sched == Schedule::OnChange) {
        e.kick_one(id);
    }
}

pub fn set_rules(id: u32, rules: Rules) {
    let e = engine();
    let on_change = {
        let mut list = e.folders.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(x) = list.iter_mut().find(|x| x.id == id) {
            x.rules = rules;
            x.sched == Schedule::OnChange
        } else {
            false
        }
    };
    e.save_folders();
    if on_change {
        e.kick_one(id);
    } else {
        e.rescan_one(id);
    }
}

pub fn set_excl(id: u32, excl: Vec<String>) {
    change_excl(id, |f| f.excl = clean(excl));
}

pub fn set_ignore_build(id: u32, on: bool) {
    change_excl(id, |f| f.ignore_build = on);
}

/// Atualiza as regras granulares de compactação `.tar.lz4` desta pasta (normalizadas e deduplicadas).
pub fn set_compress_rules(id: u32, rules: Vec<CompressRule>) {
    let clean_rules = compress::sanitize_compress_rules(rules);
    // Retém entradas de unidades cuja regra ainda existe em `clean_rules` (preservando histórico de
    // subpastas temporariamente sombreadas pela regra raiz `""`).
    engine().prune_inactive_units(id, &clean_rules);
    change_excl(id, |f| f.compress_rules = clean_rules);
}

/// Baixa, verifica SHA-256, descriptografa (se necessário) e extrai com segurança uma unidade compactada `.tar.lz4`.
pub fn restore_compressed_unit(
    folder_id: u32,
    unit_rel: &str,
    dest_dir: PathBuf,
) -> Result<ExtractOutcome, String> {
    if !oauth::logged_in() {
        return Err(oauth::NEED_LOGIN.into());
    }
    let e = engine();
    let drive = e.drive().ok_or("rede: WinHTTP não abriu")?;
    let key = crypto::read_vault_key();
    e.restore_compressed_unit_with(&*drive, folder_id, unit_rel, &dest_dir, key.as_ref())
}

/// Lista as unidades `.tar.lz4` já enviadas e restauráveis para a pasta informada.
pub fn list_compressed_units(folder_id: u32) -> Vec<CompressedUnitState> {
    let store = CompressedUnitsStore::load(&engine().idx_path(folder_id));
    store
        .units
        .into_values()
        .filter(|u| !u.gone && !u.latest_drive_id.is_empty())
        .collect()
}

/// Liga ou desliga criptografia ponta a ponta (AES-256-GCM) para esta pasta; ao ligar, garante a chave no Cofre do Windows.
pub fn set_encrypted(id: u32, on: bool) -> Result<(), String> {
    if on {
        crypto::ensure_vault_key()?;
    }
    change(id, |f| f.encrypted = on);
    Ok(())
}

/// Audita a integridade no Drive sem baixar o corpo dos arquivos (compara metadados + `sha256Checksum`).
pub fn audit_integrity(folder_id: u32) -> AuditReport {
    if !oauth::logged_in() {
        return AuditReport { folder_id, error: Some(oauth::NEED_LOGIN.into()), ..Default::default() };
    }
    let e = engine();
    let Some(drive) = e.drive() else {
        return AuditReport { folder_id, error: Some("rede: WinHTTP não abriu".into()), ..Default::default() };
    };
    e.audit_integrity_with(&*drive, folder_id)
}

/// Snapshots temporais gravados localmente para uma pasta (mais recente primeiro).
pub fn list_snapshots(folder_id: u32) -> Vec<snapshots::SnapshotMeta> {
    snapshots::list_snapshots(&engine().dir, folder_id)
}

/// Restaura um snapshot temporal para uma pasta de recuperação escolhida pela usuária (sem sobrescrever o vivo).
pub fn restore_snapshot(snapshot_path: PathBuf, dest_dir: PathBuf) -> Result<snapshots::RestoreSummary, String> {
    if !oauth::logged_in() {
        return Err(oauth::NEED_LOGIN.into());
    }
    let drive = engine().drive().ok_or("rede: WinHTTP não abriu")?;
    let key = crypto::read_vault_key();
    snapshots::restore_snapshot_to(&*drive, &snapshot_path, &dest_dir, key.as_ref())
}

/// Lista as revisões no Drive de um arquivo específico rastreado pelo índice da pasta.
pub fn list_file_revisions(folder_id: u32, rel: &str) -> Result<Vec<Revision>, String> {
    if !oauth::logged_in() {
        return Err(oauth::NEED_LOGIN.into());
    }
    let e = engine();
    let ix = index::Index::load(&e.idx_path(folder_id));
    let entry = ix.files.get(rel).filter(|x| !x.id.is_empty()).ok_or("arquivo não encontrado no índice")?;
    let drive = e.drive().ok_or("rede: WinHTTP não abriu")?;
    use provider::Provider;
    drive.list_revisions(&entry.id)
}

fn change_excl(id: u32, f: impl FnOnce(&mut Folder)) {
    let e = engine();
    let on_change = {
        let mut list = e.folders.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(x) = list.iter_mut().find(|x| x.id == id) {
            f(x);
            x.sched == Schedule::OnChange
        } else {
            false
        }
    };
    e.save_folders();
    e.clear_waiting(id);
    e.prune_view(id);
    if on_change {
        e.kick_one(id);
    } else {
        e.rescan_one(id);
    }
}

/// Atualiza a lista e as contagens da pasta no PC sem enviar nada ao Drive.
pub fn rescan_folder(id: u32) {
    engine().rescan_one(id);
}

pub fn rescanning(id: u32) -> bool {
    engine().is_rescanning(id)
}

fn clean(excl: Vec<String>) -> Vec<String> {
    // TAB, quebra de linha e `|` quebrariam a linha da pasta em `folders.tsv`.
    excl.into_iter().filter(|x| !x.is_empty() && !x.contains(['\t', '\n', '\r', '|'])).collect()
}

/// Troca a agenda; o próximo horário conta a partir de agora.
pub fn set_schedule(id: u32, sched: Schedule) {
    let e = engine();
    if let Some(x) = e.folders.lock().unwrap_or_else(|e| e.into_inner()).iter_mut().find(|x| x.id == id) {
        x.sched = sched;
        x.last = crate::sys::copylist::now();
    }
    e.save_folders();
}

pub fn next_run(id: u32) -> Option<i64> {
    engine().folders.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|f| f.id == id).and_then(|f| f.sched.next(f.last))
}

pub fn snapshot() -> Snapshot {
    let e = engine();
    let folders = folders()
        .into_iter()
        .map(|f| {
            let v = e.counts(f.id);
            let [both, local_only, remote_only, pending] = v.map_or([0; 4], |v| v.1);
            FolderView {
                id: f.id,
                is_file: f.is_file,
                absent: v.is_some_and(|v| v.0),
                both,
                local_only,
                remote_only,
                pending,
                skipped: v.map_or_else(Skipped::default, |v| v.2),
                scanned: v.is_some(),
                next: f.sched.next(f.last),
                sched: f.sched,
                encrypted: f.encrypted,
                compressed_units: active_compress_units(&f.compress_rules).len(),
                name: f.name,
                root: f.root,
            }
        })
        .collect();
    Snapshot {
        folders,
        progress: e.progress(),
        last_summary: e.last_summary(),
        has_client: oauth::has_client(),
        logged_in: oauth::logged_in(),
        login_busy: LOGIN_BUSY.load(Relaxed),
        login_error: LOGIN_ERROR.lock().unwrap_or_else(|e| e.into_inner()).clone(),
        threads: e.threads.load(Relaxed),
        chunk_mb: e.chunk.load(Relaxed) >> 20,
        rate_limit_mb: e.rate_mb.load(Relaxed),
        view_gen: e.view_gen(),
    }
}

#[inline]
fn contains_ascii_icase(haystack: &[u8], needle_lower: &[u8]) -> bool {
    let n = needle_lower.len();
    if n == 0 {
        return true;
    }
    if haystack.len() < n {
        return false;
    }
    let first = needle_lower[0];
    let end = haystack.len() - n;
    let mut i = 0;
    while i <= end {
        if haystack[i].to_ascii_lowercase() == first {
            let mut ok = true;
            for j in 1..n {
                if haystack[i + j].to_ascii_lowercase() != needle_lower[j] {
                    ok = false;
                    break;
                }
            }
            if ok {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// Lista da pasta, filtrada por estado e por um trecho do caminho (sem diferença de maiúsculas).
pub fn items(id: u32, filter: Option<Status>, text: &str) -> Vec<Item> {
    let Some(v) = engine().view(id) else { return Vec::new() };
    if text.is_empty() {
        return match filter {
            None => (*v.items).clone(),
            Some(s) => v.items.iter().filter(|i| i.status == s).cloned().collect(),
        };
    }
    if text.is_ascii() {
        let needle_str = text.to_ascii_lowercase();
        let needle = needle_str.as_bytes();
        return v
            .items
            .iter()
            .filter(|i| {
                filter.is_none_or(|s| i.status == s)
                    && if i.rel.is_ascii() {
                        contains_ascii_icase(i.rel.as_bytes(), needle)
                    } else {
                        i.rel.to_lowercase().contains(&needle_str)
                    }
            })
            .cloned()
            .collect();
    }
    let text_lower = text.to_lowercase();
    v.items
        .iter()
        .filter(|i| filter.is_none_or(|s| i.status == s) && i.rel.to_lowercase().contains(&text_lower))
        .cloned()
        .collect()
}

pub fn run_now() {
    engine().kick(false);
}

/// "Fazer agora" de uma pasta só.
pub fn run_folder(id: u32) {
    engine().kick_one(id);
}

pub fn check() {
    engine().kick(true);
}

pub fn pause(on: bool) {
    let e = engine();
    e.paused.store(on, Relaxed);
    if !on {
        e.cv.notify_all();
    }
}

pub fn set_threads(n: usize) {
    let e = engine();
    e.set_threads(n);
    e.save_folders();
}

pub fn set_chunk_mb(mb: u64) {
    let e = engine();
    e.chunk.store(run::fit_chunk(mb << 20), Relaxed);
    e.save_folders();
}

pub(crate) fn chunk_bytes() -> u64 {
    engine().chunk.load(Relaxed)
}

/// Limite global de upload em MB/s (`0` = ilimitado).
pub fn set_rate_limit_mb(mb: u32) {
    let e = engine();
    e.set_rate_mb(mb);
    e.save_folders();
}

pub fn start_speed_test() {
    let e = engine();
    let cur = (e.threads.load(Relaxed), e.chunk.load(Relaxed) >> 20);
    speedtest().start("Prisma Backup".into(), cur);
}

pub fn cancel_speed_test() {
    speedtest().cancel();
}

pub fn speed_test_snapshot() -> SpeedTestSnapshot {
    speedtest().snapshot()
}

/// Caminhos da tela (`\Sub\Pasta` ou `Sub\Pasta`) no formato do índice (`Sub\Pasta`; vazio = a pasta toda).
fn rels(list: &[String]) -> Vec<String> {
    list.iter().map(|r| r.trim_matches('\\').to_string()).collect()
}

/// Arquivos e bytes que o Prisma já enviou (e seguem no Drive) sob esses caminhos, pelo índice.
pub fn remote_under(id: u32, list: &[String]) -> (u64, u64) {
    let rels = rels(list);
    let ix = index::Index::load(&engine().idx_path(id));
    ix.files.iter().filter(|(r, e)| !e.gone && !e.id.is_empty() && rels.iter().any(|d| d.is_empty() || plan::inside(r, d))).fold((0, 0), |(n, b), (_, e)| (n + 1, b + e.size))
}

/// Manda para a lixeira do Drive, arquivo por arquivo, o que o Prisma enviou sob esses caminhos (na próxima
/// rodada da pasta, que já é pedida). O do PC fica.
pub fn trash_remote(id: u32, list: &[String]) {
    engine().trash_remote(id, rels(list));
}

/// O que a próxima rodada faria com essas regras, sem fazer nada (lê o disco: chamar fora da thread da tela).
pub fn simulate(id: u32, rules: Rules) -> Sim {
    engine().simulate(id, rules).unwrap_or_default()
}

/// Limite de apagar por rodada: mais que `files` arquivos ou mais que `pct`% da pasta para e pergunta (0 = sem
/// esse limite).
pub fn set_delete_limit(files: u32, pct: u8) {
    let e = engine();
    e.lim_files.store(files, Relaxed);
    e.lim_pct.store(pct.min(100) as u32, Relaxed);
    e.save_folders();
}

pub fn delete_limit() -> (u32, u8) {
    let e = engine();
    (e.lim_files.load(Relaxed), e.lim_pct.load(Relaxed) as u8)
}

/// Liga ou desliga a pergunta do limite; desligada, a rodada apaga sem perguntar (também o que esperava).
pub fn set_delete_ask(on: bool) {
    engine().set_delete_ask(on);
}

pub fn delete_ask() -> bool {
    engine().lim_on.load(Relaxed)
}

/// Pasta parada no limite: o que sairia (Some = esperando `confirm_deletes`).
pub fn waiting(id: u32) -> Option<Sim> {
    engine().waiting(id)
}

/// Resposta ao limite: sim apaga o que esperava; não tira esses arquivos do índice (ficam onde estão e não
/// perguntam de novo). Pede a rodada da pasta.
pub fn confirm_deletes(id: u32, yes: bool) {
    engine().confirm(id, yes);
}

pub fn has_client() -> bool {
    oauth::has_client()
}

pub fn logged_in() -> bool {
    oauth::logged_in()
}

pub fn import_client(path: &Path) -> Result<(), &'static str> {
    oauth::import_client(path)
}

/// Abre o login do Google no navegador; o resultado aparece no `snapshot()`.
pub fn login() {
    if LOGIN_BUSY.swap(true, Relaxed) {
        return;
    }
    *LOGIN_ERROR.lock().unwrap_or_else(|e| e.into_inner()) = None;
    std::thread::spawn(|| {
        // O navegador abre por ShellExecute, que pede COM na thread.
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
        }
        let res = match engine().drive() {
            Some(d) => oauth::login(d.http(), crate::report::open_url),
            None => Err("rede: WinHTTP não abriu".into()),
        };
        match res {
            Ok(()) => engine().kick(false),
            Err(e) => *LOGIN_ERROR.lock().unwrap_or_else(|e| e.into_inner()) = Some(e),
        }
        LOGIN_BUSY.store(false, Relaxed);
    });
}

pub fn logout() {
    match engine().drive() {
        Some(d) => oauth::logout(d.http()),
        None => oauth::forget(),
    }
}

/// Linha de comando. Some(código de saída) quando um argumento do backup foi atendido.
pub fn run_args() -> Option<i32> {
    let arg = |name: &str| std::env::args().find_map(|a| a.strip_prefix(name).map(str::to_string));
    if let Some(p) = arg("--backup-client=") {
        let r = oauth::import_client(Path::new(&p));
        crate::config::log(&format!("backup: importar cliente: {}", r.err().unwrap_or("ok")));
        return Some(r.is_err() as i32);
    }
    if std::env::args().any(|a| a == "--backup-login") {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
        }
        let r = http::Http::new().ok_or_else(|| "rede: WinHTTP não abriu".to_string()).and_then(|h| oauth::login(&h, crate::report::open_url));
        crate::config::log(&format!("backup: login: {}", r.as_ref().err().map_or("ok", |e| e.as_str())));
        return Some(r.is_err() as i32);
    }
    #[cfg(debug_assertions)]
    if let Some(p) = arg("--test-backup=") {
        return Some(test::backup(Path::new(&p)));
    }
    #[cfg(debug_assertions)]
    if let Some(a) = arg("--test-saves=") {
        return Some(saves::run_test(&a));
    }
    #[cfg(debug_assertions)]
    if std::env::args().any(|a| a == "--test-backup-clean") {
        return Some(test::clean());
    }
    None
}

#[cfg(debug_assertions)]
mod test {
    use super::*;
    use provider::Provider;
    use std::io::Write;

    const TOP: &str = "Prisma Backup Teste";

    fn dir() -> PathBuf {
        crate::config::data_dir().join("backup").join("teste")
    }

    /// (working set agora, pico) em MB.
    fn ram() -> (f64, f64) {
        use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
        use windows::Win32::System::Threading::GetCurrentProcess;
        let mut c = PROCESS_MEMORY_COUNTERS { cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32, ..Default::default() };
        unsafe {
            let _ = GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb);
        }
        (c.WorkingSetSize as f64 / 1048576.0, c.PeakWorkingSetSize as f64 / 1048576.0)
    }

    /// Uma rodada de `root` para `Prisma Backup Teste/<PC>/<nome>` e o relatório. Índice e cursor por caminho da
    /// pasta: duas pastas de mesmo nome são dois "PCs" na mesma pasta do Drive (teste de ida e volta da fase 2).
    pub fn backup(root: &Path) -> i32 {
        let (rest, _) = ram();
        let name = root.file_name().map_or("raiz".into(), |n| n.to_string_lossy().into_owned());
        let key: String = root.display().to_string().chars().map(|c| if c.is_alphanumeric() { c } else { '_' }).collect();
        let e = Engine::new(dir().join(key), TOP);
        let _ = std::fs::create_dir_all(&e.dir);
        let threads = std::env::args().find_map(|a| a.strip_prefix("--backup-threads=").and_then(|n| n.parse().ok())).unwrap_or(run::DEFAULT_THREADS);
        e.threads.store(threads, Relaxed);
        let excl = DEFAULT_EXCL.iter().map(|s| s.to_string()).collect();
        let rules = std::env::args().find_map(|a| a.strip_prefix("--backup-rules=").map(Rules::parse)).unwrap_or_default();
        if let Some((f, p)) = std::env::args().find_map(|a| a.strip_prefix("--backup-limit=").and_then(|l| Some((l.split_once(',')?.0.parse().ok()?, l.split_once(',')?.1.parse().ok()?)))) {
            e.lim_files.store(f, Relaxed);
            e.lim_pct.store(p, Relaxed);
        }
        *e.folders.lock().unwrap() = vec![Folder { id: 1, root: root.into(), name, rules, excl, sched: Schedule::Manual, last: 0, is_file: false, ignore_build: true, encrypted: false, compress_rules: Vec::new() }];
        let Some(drive) = e.drive() else { return 2 };
        let check = std::env::args().any(|a| a == "--backup-check");
        let s = e.round(Some(&*drive as &dyn Provider), check, None);
        let (_, peak) = ram();
        let mb = s.bytes as f64 / 1048576.0;
        let mut out = format!(
            "pasta={} threads={threads} check={check} arquivos={} pequenos={} MB={mb:.1} s={:.1} MB/s={:.1} arquivos/s={:.1} hash_na_resposta={} hash_faltou={} conferidos={} diferentes={} regras={} mudancas={} baixados={} renomeados={} conflitos={} lixeira_drive={} lixeira_pc={} limite={} erros={} ram_repouso_MB={rest:.0} ram_pico_MB={peak:.0} problema={}\n",
            root.display(),
            s.files,
            s.small,
            s.secs,
            mb / s.secs.max(0.001),
            s.files as f64 / s.secs.max(0.001),
            s.hash_now,
            s.hash_missing,
            s.checked,
            s.check_bad,
            rules.text(),
            s.changes,
            s.downloaded,
            s.moved,
            s.conflicts,
            s.trashed_drive,
            s.trashed_pc,
            s.held,
            s.errors.len(),
            s.problem.as_deref().unwrap_or("-"),
        );
        for (p, why) in s.errors.iter().take(20) {
            out += &format!("  erro: {p}: {why}\n");
        }
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir().join("relatorio.txt")) {
            let _ = f.write_all(out.as_bytes());
        }
        (s.problem.is_some() || !s.errors.is_empty()) as i32
    }

    /// Com `drive.file`, o Drive recusa (403) mandar uma pasta para a lixeira de uma vez; aí vão os filhos antes.
    fn trash_tree(d: &gdrive::Drive, id: &str, path: &str) -> Result<(), String> {
        if d.trash(id).is_ok() {
            return Ok(());
        }
        // Segue nos irmãos depois de um erro; devolve o primeiro.
        let kids = d.list(id)?;
        let mut first = Ok(());
        for c in &kids {
            let r = if c.dir { trash_tree(d, &c.id, &format!("{path}/{}", c.name)) } else { d.trash(&c.id) };
            if first.is_ok() {
                first = r;
            }
        }
        first.and(d.trash(id).map_err(|e| format!("{path} ({} filhos visíveis): {e}", kids.len())))
    }

    /// Manda a pasta de teste do Drive para a lixeira (só o que o teste criou) e apaga os índices de teste.
    pub fn clean() -> i32 {
        let Some(d) = gdrive::Drive::new(run::DEFAULT_CHUNK) else { return 2 };
        let r = d.find(d.root(), TOP).and_then(|id| id.map_or(Ok(()), |id| trash_tree(&d, &id, TOP)));
        for e in std::fs::read_dir(dir()).into_iter().flatten().flatten() {
            if e.path().is_dir() {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
        if let Err(e) = &r {
            let line = format!("limpeza: {e}\n");
            let _ = std::fs::OpenOptions::new().create(true).append(true).open(dir().join("relatorio.txt")).and_then(|mut f| f.write_all(line.as_bytes()));
        }
        r.is_err() as i32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arquivo_unico_nome_e_caminhos() {
        let f = |id, root: &str, name: &str, is_file| Folder {
            id,
            root: PathBuf::from(root),
            name: name.into(),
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
            f(1, r"C:\A\relatorio.pdf", "relatorio.pdf", true),
            f(2, r"C:\A\README", "README", true),
            f(3, r"C:\A\.env", ".env", true),
            f(4, r"D:\Dados", "Dados", false),
        ];
        assert_eq!(unique_name(&list, Path::new(r"E:\B\relatorio.pdf"), true), "relatorio (2).pdf");
        assert_eq!(unique_name(&list, Path::new(r"E:\B\README"), true), "README (2)");
        assert_eq!(unique_name(&list, Path::new(r"E:\B\.env"), true), ".env (2)");
        assert_eq!(list[0].local_path("relatorio.pdf"), PathBuf::from(r"C:\A\relatorio.pdf"));
        assert_eq!(list[0].local_path("relatorio (conflito 2026-12-02).pdf"), PathBuf::from(r"C:\A\relatorio (conflito 2026-12-02).pdf"));
        // Dois arquivos na mesma pasta não colidem entre si; dentro de uma pasta no backup colide.
        assert!(!same_or_inside(Path::new(r"C:\A\relatorio.pdf"), Path::new(r"C:\A\outro.pdf")));
        assert!(same_or_inside(Path::new(r"D:\Dados"), Path::new(r"D:\Dados\sub\foto.png")));
    }

    #[test]
    fn ascii_icase_substring_matcher() {
        assert!(contains_ascii_icase(b"Sub\\Relatorio_Final.PDF", b"relatorio"));
        assert!(contains_ascii_icase(b"AbC", b"abc"));
        assert!(contains_ascii_icase(b"AbC", b""));
        assert!(!contains_ascii_icase(b"Ab", b"abc"));
        assert!(!contains_ascii_icase(b"Sub\\Arquivo.txt", b"pdf"));
    }
}

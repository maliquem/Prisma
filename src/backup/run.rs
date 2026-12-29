//! Motor: a rodada (varre, planeja, envia com N threads) e o laço que decide quando rodar (ao abrir, "Fazer
//! agora", "Conferir" e 10 s depois da última mudança acusada pela vigia).
//! Fase 2, antes dos envios: puxa as mudanças do Drive desde o cursor (`changes.txt`) para todos os índices,
//! renomeia no Drive o que foi renomeado no PC, separa conflitos, para no limite de apagar por rodada e manda
//! para a Lixeira do Windows. Depois a fila (N threads) envia, baixa e manda para a lixeira do Drive.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::compress::{
    self, CompressUpdateMode, CompressedRevisionRecord, CompressedUnitState, CompressedUnitsStore,
    ExtractOutcome, PackSource,
};
use super::crypto;
use super::gdrive::{self, Drive, SMALL};
use super::http::RateLimiter;
use super::index::{hex, shared_hash_cache, Entry, Index, WalOp};
use super::oauth;
use super::plan::{self, inside, join, ExclusionMatcher, Get, Item, Move, Plan, Send, Sim, Status};
use super::provider::{Change, Ctl, Provider, Remote, Source, Up, CHANGED};
use super::scan::{self, Local, Skipped};
use super::schedule::Schedule;
use super::snapshots;
use super::Folder;
use crate::sys::copylist;

pub const DEFAULT_THREADS: usize = 6;
pub const DEFAULT_CHUNK: u64 = 32 << 20;
const QUANTUM: u64 = 256 << 10;
/// Limiar da fila de faixa rápida (Dual-Lane): arquivos `< 1 MiB` não esperam envios gigantes.
const FAST_LANE_MAX: u64 = 1 << 20;
/// Tamanho máximo de lote para `batch_trash` no Drive v3.
const TRASH_BATCH: usize = 50;
/// Espera depois da última mudança acusada pela vigia.
const SETTLE: Duration = Duration::from_secs(10);
/// Vezes que um arquivo que muda durante o envio volta para a fila.
const RETRIES: u8 = 3;
/// Cursor de mudanças do Drive (um para a conta), em `dir`.
const CURSOR: &str = "changes.txt";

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
    pub items: Arc<Vec<Item>>,
    pub skipped: Skipped,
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
    /// Fase 2: mudanças vindas do Drive, baixados, renomeados sem reenviar, conflitos, para a lixeira do Drive
    /// e para a Lixeira do Windows, e pastas paradas no limite.
    pub changes: u64,
    pub downloaded: u64,
    pub moved: u64,
    pub conflicts: u64,
    pub trashed_drive: u64,
    pub trashed_pc: u64,
    pub held: u64,
    /// Bytes reaproveitados de sessões resumíveis persistentes (sem reenviar do byte 0).
    pub resumed_bytes: u64,
    pub errors: Vec<(String, String)>,
    pub problem: Option<String>,
}

/// Resultado da auditoria de integridade no Drive sem baixar o conteúdo dos arquivos.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AuditReport {
    pub folder_id: u32,
    pub total_indexed: usize,
    pub verified: usize,
    pub missing: Vec<String>,
    pub mismatched: Vec<String>,
    pub unhashed_remote: usize,
    pub error: Option<String>,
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

/// Um trabalho da fila. `Trash.purge`: pedido da tela (`trash_remote`), vai mesmo com o arquivo no PC.
enum Job {
    Up(Send),
    Get(Get),
    Trash { rel: String, purge: bool },
}

impl Job {
    fn size(&self) -> u64 {
        match self {
            Job::Up(s) => s.size,
            Job::Get(g) => g.size,
            Job::Trash { .. } => 0,
        }
    }
}

/// Pasta e nome de um caminho relativo.
fn split(rel: &str) -> (&str, &str) {
    rel.rsplit_once('\\').unwrap_or(("", rel))
}

/// Renomeados de verdade entre os candidatos do plano: o hash do novo bate com o de um que sumiu do PC.
/// Usa o cache persistente `(caminho, tamanho, mtime) -> sha256` para não re-hashear arquivos grandes inalterados.
/// (renomeado, de onde veio, sha256).
fn matched(ix: &Index, f: &Folder, moves: &[Move]) -> Vec<(Move, String, String)> {
    let mut used = HashSet::new();
    let mut out = Vec::new();
    let cache = shared_hash_cache();
    for m in moves {
        let Ok(h) = cache.hash_cached(&f.local_path(&m.rel), m.size, m.mtime) else { continue };
        let h = hex(&h);
        if let Some(from) = m.from.iter().find(|f| !used.contains(*f) && ix.files.get(*f).is_some_and(|e| e.sha == h)) {
            used.insert(from.clone());
            out.push((m.clone(), from.clone(), h));
        }
    }
    out
}

/// Nome de arquivo temporário de download, único no processo (casa com a exclusão padrão `~$*`).
/// O conflito feito por outro PC chega em duas mudanças (o daqui renomeado, o daquele no caminho) e o `changes`
/// pode trazer uma numa rodada e a outra só na seguinte. Arquivo novo num caminho ocupado traz junto o ocupante
/// como está agora no Drive, se o nome mudou (na mesma pasta: o conflito não muda de pasta).
fn occupants(pv: &dyn Provider, ix: &Index, ch: &[Change]) -> Vec<Change> {
    let by_id = ix.by_id();
    let dir_of: HashMap<&str, &str> = ix.dirs.iter().map(|(r, id)| (id.as_str(), r.as_str())).collect();
    let mut more: Vec<Change> = Vec::new();
    for c in ch.iter().filter(|c| !c.gone && !c.item.dir && !by_id.contains_key(&c.id)) {
        let Some(p) = c.parents.iter().find_map(|p| dir_of.get(p.as_str())) else { continue };
        let Some(e) = ix.files.get(&plan::join(p, &plan::fix_name(&c.item.name))).filter(|e| !e.gone && !e.id.is_empty()) else { continue };
        if ch.iter().chain(&more).any(|x| x.id == e.id) {
            continue;
        }
        match pv.current(&e.id) {
            Ok(Some(r)) if r.name != c.item.name => more.push(Change { id: e.id.clone(), gone: false, parents: c.parents.clone(), item: r }),
            _ => {}
        }
    }
    more
}

fn temp_name() -> String {
    static N: AtomicU32 = AtomicU32::new(0);
    format!("~$prisma-{}-{}.tmp", std::process::id(), N.fetch_add(1, Relaxed))
}

pub struct Engine {
    pub dir: PathBuf,
    top: String,
    pub folders: Mutex<Vec<Folder>>,
    pub threads: AtomicUsize,
    pub chunk: AtomicU64,
    pub rate_mb: AtomicU32,
    limiter: Arc<RateLimiter>,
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
    last_summary: Mutex<Option<Summary>>,
    wake: Mutex<Wake>,
    pub cv: Condvar,
    watched: Mutex<HashSet<u32>>,
    drive: Mutex<Option<Arc<Drive>>>,
    /// Limite de apagar por rodada (`plan::over_limit`; 0 desliga cada parte).
    pub lim_files: AtomicU32,
    pub lim_pct: AtomicU32,
    /// Perguntar ao passar do limite; desligado não segura nada e guarda os dois números.
    pub lim_on: AtomicBool,
    /// Pastas paradas no limite: o que espera ela confirmar.
    waiting: Mutex<HashMap<u32, Sim>>,
    /// Resposta dela (`confirm`), usada na próxima rodada da pasta.
    decided: Mutex<HashMap<u32, (bool, Sim)>>,
    /// Caminhos que a tela mandou tirar do Drive (`trash_remote`).
    purge: Mutex<HashMap<u32, Vec<String>>>,
    /// Pastas com revarredura local da lista em andamento (`true` = rodar mais uma vez ao terminar).
    rescanning: Mutex<HashMap<u32, bool>>,
    /// Sobe em toda atualização de `views` (`show`/`prune_view`) para a tela recarregar a lista.
    view_gen: AtomicU64,
    /// Sobe quando `round()` atualiza o estado das pastas, evitando que `rescan_one` velho sobrescreva.
    round_gen: AtomicU64,
    #[cfg(test)]
    pub(crate) test_vault_key: Mutex<Option<[u8; 32]>>,
}

/// Uma pasta durante a rodada.
struct Work {
    f: Folder,
    ix: Mutex<Index>,
    lz4_units: Mutex<CompressedUnitsStore>,
    disk: Option<Vec<Local>>,
    skipped: Skipped,
    matcher: ExclusionMatcher,
    own_rel: Option<String>,
    build_cache: scan::BuildCache,
    /// Deduplicação em voo por caminho de subpasta: threads em caminhos diferentes criam pastas em paralelo.
    dir_flight: (Mutex<HashSet<String>>, Condvar),
    /// Serializa appends no `.idx.wal` e compactação no `.idx` desta pasta.
    wal_lock: Mutex<()>,
    /// Marca atividade real nesta pasta (envio, download, renomeação ou lixeira) para gravar snapshot apenas quando mudou.
    dirty: AtomicBool,
    /// Marca pasta ausente/desconectada nesta rodada (`p.absent`), bloqueando ações de unidade compactada.
    absent: AtomicBool,
}

impl Engine {
    pub fn new(dir: PathBuf, top: &str) -> Engine {
        Self::new_shared(dir, top, Arc::new(RateLimiter::new(0)))
    }

    pub fn new_shared(dir: PathBuf, top: &str, limiter: Arc<RateLimiter>) -> Engine {
        Engine {
            dir,
            top: top.into(),
            folders: Mutex::default(),
            threads: AtomicUsize::new(DEFAULT_THREADS),
            chunk: AtomicU64::new(DEFAULT_CHUNK),
            rate_mb: AtomicU32::new(0),
            limiter,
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
            last_summary: Mutex::default(),
            wake: Mutex::default(),
            cv: Condvar::new(),
            watched: Mutex::default(),
            drive: Mutex::default(),
            lim_files: AtomicU32::new(plan::LIMIT_FILES),
            lim_pct: AtomicU32::new(plan::LIMIT_PCT as u32),
            lim_on: AtomicBool::new(true),
            waiting: Mutex::default(),
            decided: Mutex::default(),
            purge: Mutex::default(),
            rescanning: Mutex::default(),
            view_gen: AtomicU64::new(0),
            round_gen: AtomicU64::new(0),
            #[cfg(test)]
            test_vault_key: Mutex::new(None),
        }
    }

    fn resolve_vault_key(&self) -> Option<[u8; 32]> {
        #[cfg(test)]
        if let Some(k) = *self.test_vault_key.lock().unwrap() {
            return Some(k);
        }
        crypto::read_vault_key()
    }

    pub fn last_summary(&self) -> Option<Summary> {
        self.last_summary.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Auditoria zero-download: pagina metadados + `sha256Checksum` no Drive e cruza com o índice local.
    pub fn audit_integrity_with(&self, pv: &dyn Provider, id: u32) -> AuditReport {
        let Some(f) = self.folders.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|f| f.id == id).cloned() else {
            return AuditReport { folder_id: id, error: Some("pasta não encontrada".into()), ..Default::default() };
        };
        let ix = Index::load(&self.idx_path(id));
        let root_id = if let Some(rid) = ix.dirs.get("").cloned() {
            rid
        } else {
            let pc = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "PC".into());
            let base = match pv.mkdir(pv.root(), &self.top).and_then(|t| pv.mkdir(&t, &pc)) {
                Ok(b) => b,
                Err(e) => return AuditReport { folder_id: id, error: Some(e), ..Default::default() },
            };
            if f.is_file {
                base
            } else {
                match pv.list(&base) {
                    Ok(kids) => match kids.into_iter().find(|r| r.dir && r.name == f.name) {
                        Some(r) => r.id,
                        None => return AuditReport { folder_id: id, error: Some("pasta ainda não existe no Drive".into()), ..Default::default() },
                    },
                    Err(e) => return AuditReport { folder_id: id, error: Some(e), ..Default::default() },
                }
            }
        };

        let mut remote_by_id: HashMap<String, Remote> = HashMap::new();
        if f.is_file {
            match pv.list(&root_id) {
                Ok(kids) => {
                    for r in kids {
                        if !r.dir {
                            remote_by_id.insert(r.id.clone(), r);
                        }
                    }
                }
                Err(e) => return AuditReport { folder_id: id, error: Some(e), ..Default::default() },
            }
        } else {
            let mut stack = vec![root_id];
            while let Some(did) = stack.pop() {
                match pv.list(&did) {
                    Ok(kids) => {
                        for r in kids {
                            if r.dir {
                                stack.push(r.id);
                            } else {
                                remote_by_id.insert(r.id.clone(), r);
                            }
                        }
                    }
                    Err(e) => return AuditReport { folder_id: id, error: Some(e), ..Default::default() },
                }
            }
        }

        let mut rep = AuditReport { folder_id: id, ..Default::default() };
        for (rel, e) in &ix.files {
            if e.gone || e.id.is_empty() {
                continue;
            }
            rep.total_indexed += 1;
            let Some(r) = remote_by_id.get(&e.id) else {
                rep.missing.push(rel.clone());
                continue;
            };
            if !r.sha256.is_empty() && !e.sha.is_empty() {
                if r.sha256.eq_ignore_ascii_case(&e.sha) {
                    rep.verified += 1;
                } else {
                    rep.mismatched.push(rel.clone());
                }
            } else {
                rep.unhashed_remote += 1;
                if !f.encrypted && r.size != e.size {
                    rep.mismatched.push(rel.clone());
                } else {
                    rep.verified += 1;
                }
            }
        }
        let active_units = compress::active_compress_units(&f.compress_rules);
        let units = CompressedUnitsStore::load(&self.idx_path(id));
        for u in units.units.values() {
            if u.gone || u.latest_drive_id.is_empty() {
                continue;
            }
            if !active_units.iter().any(|r| plan::eq_fold(&r.rel, &u.unit_rel)) {
                continue;
            }
            rep.total_indexed += 1;
            let Some(r) = remote_by_id.get(&u.latest_drive_id) else {
                rep.missing.push(u.latest_remote_name.clone());
                continue;
            };
            if !r.sha256.is_empty() && !u.latest_sha256.is_empty() {
                if r.sha256.eq_ignore_ascii_case(&u.latest_sha256) {
                    rep.verified += 1;
                } else {
                    rep.mismatched.push(u.latest_remote_name.clone());
                }
            } else {
                rep.unhashed_remote += 1;
                if r.size != u.latest_size {
                    rep.mismatched.push(u.latest_remote_name.clone());
                } else {
                    rep.verified += 1;
                }
            }
        }
        rep
    }

    /// Remove unidades compactadas obsoletas do estado persistido `<id>.lz4units.json` após mudança nas regras.
    pub fn prune_inactive_units(&self, id: u32, active_rules: &[compress::CompressRule]) {
        let idx_p = self.idx_path(id);
        let mut store = CompressedUnitsStore::load(&idx_p);
        if store.retain_active(active_rules) {
            let _ = store.save(&idx_p);
        }
    }

    /// Baixa, verifica SHA-256, descriptografa (quando cifrado) e extrai com segurança uma unidade compactada `.tar.lz4`.
    pub fn restore_compressed_unit_with(
        &self,
        pv: &dyn Provider,
        folder_id: u32,
        unit_rel: &str,
        dest_dir: &Path,
        vault_key: Option<&[u8; 32]>,
    ) -> Result<ExtractOutcome, String> {
        let store = CompressedUnitsStore::load(&self.idx_path(folder_id));
        let state = store
            .get_ci(unit_rel)
            .filter(|u| !u.latest_drive_id.is_empty())
            .ok_or_else(|| "unidade compactada não encontrada no índice".to_string())?;
        let resolved_key = vault_key.copied().or_else(|| self.resolve_vault_key());
        self.download_and_extract_unit(pv, state, dest_dir, resolved_key.as_ref(), false)
    }

    /// O que espera confirmação nesta pasta (rodada parada no limite).
    pub fn waiting(&self, id: u32) -> Option<Sim> {
        self.waiting.lock().unwrap().get(&id).cloned()
    }

    /// Resposta ao limite: sim manda para as lixeiras o que estava na lista; não tira esses arquivos do índice
    /// (o do Drive fica lá sem o Prisma cuidar; o do PC sobe de novo como novo). Roda a pasta já.
    pub fn confirm(&self, id: u32, yes: bool) {
        if let Some(s) = self.waiting.lock().unwrap().remove(&id) {
            self.decided.lock().unwrap().insert(id, (yes, s));
            self.kick_one(id);
        }
    }

    /// Manda para a lixeira do Drive, na próxima rodada da pasta (já), o que o índice tem sob `rels`.
    pub fn trash_remote(&self, id: u32, rels: Vec<String>) {
        self.purge.lock().unwrap().entry(id).or_default().extend(rels);
        self.kick_one(id);
    }

    /// Liga ou desliga a pergunta do limite global; ao desligar, libera imediatamente pastas paradas
    /// em `waiting`, incrementa `view_gen` e acorda o motor para executar a rodada pendente.
    pub fn set_delete_ask(&self, on: bool) {
        self.lim_on.store(on, Relaxed);
        self.save_folders();
        if !on {
            let held_ids: Vec<u32> = {
                let mut w = self.waiting.lock().unwrap_or_else(|e| e.into_inner());
                w.drain().map(|(id, _)| id).collect()
            };
            if !held_ids.is_empty() {
                {
                    let mut wake = self.wake.lock().unwrap_or_else(|e| e.into_inner());
                    for id in held_ids {
                        wake.ids.insert(id);
                    }
                }
                self.view_gen.fetch_add(1, Relaxed);
                self.cv.notify_all();
            }
        }
    }

    /// O que uma rodada com `rules` apagaria agora (sem rede e sem varrer a pasta inteira: agrupa os
    /// caminhos indexados por diretório-pai e sonda em paralelo via `FindFirstFileExW` / `GetFileAttributesExW`
    /// + `plan::simulate_prescanned` sem alocar `Vec<Item>`/`Send`/`Move`).
    /// shortcut: sem varrer arquivos novos fora do índice, um renomeado ainda aparece como apagado aqui e só é
    /// reconhecido como renomeado na rodada real (mais seguro para a confirmação).
    pub fn simulate(&self, id: u32, rules: plan::Rules) -> Option<Sim> {
        let f = self.folders.lock().unwrap().iter().find(|f| f.id == id)?.clone();
        let ix = Index::load(&self.idx_path(f.id));
        let matcher = ExclusionMatcher::new(&f.excl);
        let active_units = compress::active_compress_units(&f.compress_rules);
        if f.is_file {
            let disk = scan::scan_file(&f.root, &f.name).map(|s| s.files);
            let skip_cmp = |rel: &str| {
                !active_units.is_empty() && compress::effective_compress_owner(&active_units, rel).is_some()
            };
            let p = plan::plan_with_matcher(&ix, disk.as_deref(), rules, &matcher, &skip_cmp, false);
            return Some(p.sim());
        }
        if std::fs::read_dir(&f.root).is_err() {
            return Some(Sim::default());
        }
        let own = self.dir.strip_prefix(&f.root).ok().map(|p| p.display().to_string());
        let build_on = f.ignore_build;
        let cache = scan::BuildCache::for_root(f.root.clone());

        // 1) Filtra exclusões baratas (matcher, `own`, unidades compactadas e pastas de build) sem syscalls.
        let mut pre_entries: Vec<(&String, &Entry)> = Vec::with_capacity(ix.files.len());
        let mut pre_rels: Vec<&str> = Vec::with_capacity(ix.files.len());
        for (rel, e) in &ix.files {
            if matcher.is_excluded(rel)
                || own.as_deref().is_some_and(|o| inside(rel, o))
                || (!active_units.is_empty() && compress::effective_compress_owner(&active_units, rel).is_some())
            {
                continue;
            }
            if build_on {
                let (dir_part, file_name) = rel.rsplit_once('\\').unwrap_or(("", rel.as_str()));
                if plan::is_build_file_name(file_name)
                    || (!dir_part.is_empty() && dir_part.split('\\').any(plan::is_build_dir_name))
                {
                    continue;
                }
            }
            pre_entries.push((rel, e));
            pre_rels.push(rel.as_str());
        }

        // 2) Sonda o disco em paralelo agrupado por diretório-pai (também pré-popula marcadores de build).
        let probed = scan::probe_indexed_parallel(&f.root, build_on, &pre_rels, &cache);

        // 3) Se `build_on`, aplica marcadores de build dependentes de contexto já aquecidos em `cache`.
        let (known, disk_state): (Vec<(&String, &Entry)>, Vec<Option<(u64, u64)>>) = if build_on {
            let mut k = Vec::with_capacity(pre_entries.len());
            let mut d = Vec::with_capacity(probed.len());
            for (pair, st) in pre_entries.into_iter().zip(probed) {
                if !cache.is_build_file(&f.root, pair.0) {
                    k.push(pair);
                    d.push(st);
                }
            }
            (k, d)
        } else {
            (pre_entries, probed)
        };

        // 4) Se todos os arquivos do índice sumiram e há muitos, só considera ausente se a pasta estiver vazia.
        let present_count = disk_state.iter().filter(|s| s.is_some()).count();
        let mut has_other_local_file = false;
        if present_count == 0 && known.len() >= plan::MANY {
            let skip = |rel: &str| matcher.is_excluded(rel) || own.as_deref().is_some_and(|o| inside(rel, o));
            match scan::has_any_file(&f.root, build_on, &skip) {
                None => return Some(Sim::default()),
                Some(true) => has_other_local_file = true,
                Some(false) => {}
            }
        }

        Some(plan::simulate_prescanned(&known, &disk_state, false, has_other_local_file, rules))
    }

    pub fn idx_path(&self, id: u32) -> PathBuf {
        self.dir.join(format!("{id}.idx"))
    }

    pub fn view(&self, id: u32) -> Option<View> {
        self.views.lock().unwrap().get(&id).cloned()
    }

    /// (ausente, contagens por estado na ordem de `Status`, ignorados) sem copiar a lista: a tela chama isto toda hora.
    pub fn counts(&self, id: u32) -> Option<(bool, [usize; 4], Skipped)> {
        let views = self.views.lock().unwrap();
        let v = views.get(&id)?;
        let mut n = [0; 4];
        for i in v.items.iter() {
            n[i.status as usize] += 1;
        }
        Some((v.absent, n, v.skipped))
    }

    pub fn forget_view(&self, id: u32) {
        self.views.lock().unwrap().remove(&id);
    }

    pub fn view_gen(&self) -> u64 {
        self.view_gen.load(Relaxed)
    }

    pub fn clear_waiting(&self, id: u32) {
        self.waiting.lock().unwrap().remove(&id);
        self.decided.lock().unwrap().remove(&id);
    }

    /// Filtra na hora o `View` já carregado na tela contra as exclusões atuais da pasta (sem esperar a varredura).
    pub fn prune_view(&self, id: u32) {
        let Some(f) = self.folders.lock().unwrap().iter().find(|f| f.id == id).cloned() else { return };
        if f.is_file {
            return;
        }
        let own = self.dir.strip_prefix(&f.root).ok().map(|p| p.display().to_string());
        let cache = scan::BuildCache::for_root(f.root.clone());
        let matcher = ExclusionMatcher::new(&f.excl);
        let mut views = self.views.lock().unwrap();
        if let Some(v) = views.get_mut(&id) {
            Arc::make_mut(&mut v.items).retain(|it| {
                !matcher.is_excluded(&it.rel)
                    && !own.as_deref().is_some_and(|o| inside(&it.rel, o))
                    && !(f.ignore_build && cache.is_build_file(&f.root, &it.rel))
            });
            self.view_gen.fetch_add(1, Relaxed);
        }
    }

    /// Revarre a pasta localmente em segundo plano e atualiza lista e contagens sem enviar nada ao Drive.
    /// Chamadas repetidas para a mesma pasta se fundem numa única revarredura extra ao terminar.
    pub fn rescan_one(self: &Arc<Self>, id: u32) {
        {
            let mut r = self.rescanning.lock().unwrap();
            if let Some(again) = r.get_mut(&id) {
                *again = true;
                return;
            }
            r.insert(id, false);
        }
        let me = self.clone();
        let res = std::thread::Builder::new().name("backup-lista".into()).spawn(move || loop {
            let gen0 = me.round_gen.load(Relaxed);
            let f = me.folders.lock().unwrap().iter().find(|f| f.id == id).cloned();
            let done = f.map(|f| {
                let w = me.load(f);
                let p = me.replan(&w);
                (w, p)
            });
            let again = {
                let mut r = me.rescanning.lock().unwrap();
                if r.get(&id).copied().unwrap_or(false) {
                    r.insert(id, false);
                    true
                } else {
                    r.remove(&id);
                    false
                }
            };
            if again {
                continue;
            }
            if let Some((w, mut p)) = done {
                if me.round_gen.load(Relaxed) == gen0 {
                    me.show(&w, &mut p);
                }
            }
            break;
        });
        if res.is_err() {
            self.rescanning.lock().unwrap().remove(&id);
        }
    }

    pub fn is_rescanning(&self, id: u32) -> bool {
        self.rescanning.lock().unwrap().contains_key(&id)
    }

    pub fn set_rate_mb(&self, mb: u32) {
        let mb = mb.min(10_000);
        self.rate_mb.store(mb, Relaxed);
        self.limiter.set_mb_s(mb);
    }

    pub fn set_threads(&self, n: usize) {
        let n = n.clamp(1, 16);
        self.threads.store(n, Relaxed);
        if let Some(d) = self.drive.lock().unwrap().as_ref() {
            d.threads.store(n, Relaxed);
        }
    }

    /// O Drive, criado na primeira vez (uma sessão WinHTTP para o motor todo).
    pub fn drive(&self) -> Option<Arc<Drive>> {
        let mut d = self.drive.lock().unwrap();
        if d.is_none() {
            *d = Drive::with_limiter(self.chunk.load(Relaxed), self.threads.load(Relaxed), self.limiter.clone()).map(Arc::new);
        }
        let d = d.clone()?;
        d.chunk.store(self.chunk.load(Relaxed), Relaxed);
        d.threads.store(self.threads.load(Relaxed), Relaxed);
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

    /// `folders.tsv`: `opts<TAB>threads<TAB>chunk<TAB>próximo id<TAB>limite em arquivos<TAB>limite em %<TAB>pergunta<TAB>limite MB/s` e uma linha por pasta,
    /// `folder<TAB>id<TAB>raiz<TAB>nome<TAB>regras<TAB>agenda<TAB>última rodada<TAB>exclusões com |<TAB>ignore_build (1/0)`.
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
                    if let [_, lf, lp, on @ ..] = n {
                        self.lim_on.store(on.first() != Some(&"0"), Relaxed);
                        self.lim_files.store(lf.parse().unwrap_or(plan::LIMIT_FILES), Relaxed);
                        self.lim_pct.store(lp.parse::<u32>().unwrap_or(plan::LIMIT_PCT as u32).min(100), Relaxed);
                        if let Some(mb) = on.get(1).and_then(|v| v.parse().ok()) {
                            self.set_rate_mb(mb);
                        }
                    }
                }
                [kind @ ("folder" | "file"), id, root, name, rules, sched, last, excl, rest @ ..] => {
                    let Ok(id) = id.parse() else { continue };
                    let excl = excl.split('|').filter(|e| !e.is_empty()).map(str::to_string).collect();
                    let is_file = *kind == "file";
                    out.push(Folder {
                        id,
                        root: root.into(),
                        name: name.to_string(),
                        rules: plan::Rules::parse(rules),
                        excl,
                        sched: Schedule::parse(sched),
                        last: last.parse().unwrap_or(0),
                        is_file,
                        ignore_build: !is_file && rest.first() != Some(&"0"),
                        encrypted: rest.get(1) == Some(&"1"),
                        compress_rules: rest
                            .get(2)
                            .map(|s| compress::parse_compress_rules_json(s))
                            .unwrap_or_default(),
                    });
                }
                _ => {}
            }
        }
        self.next_id.fetch_max(out.iter().map(|f| f.id + 1).max().unwrap_or(1), Relaxed);
        *self.folders.lock().unwrap() = out;
    }

    pub fn save_folders(&self) {
        let (lf, lp) = (self.lim_files.load(Relaxed), self.lim_pct.load(Relaxed));
        let on = u8::from(self.lim_on.load(Relaxed));
        let rate = self.rate_mb.load(Relaxed);
        let mut out = format!("opts\t{}\t{}\t{}\t{lf}\t{lp}\t{on}\t{rate}\n", self.threads.load(Relaxed), self.chunk.load(Relaxed), self.next_id.load(Relaxed));
        for f in self.folders.lock().unwrap().iter() {
            let kind = if f.is_file { "file" } else { "folder" };
            let ign = u8::from(f.ignore_build);
            let enc = u8::from(f.encrypted);
            let cmp = compress::encode_compress_rules_json(&f.compress_rules);
            if cmp.is_empty() {
                out += &format!("{kind}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{ign}\t{enc}\n", f.id, f.root.display(), f.name, f.rules.text(), f.sched.text(), f.last, f.excl.join("|"));
            } else {
                out += &format!("{kind}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{ign}\t{enc}\t{cmp}\n", f.id, f.root.display(), f.name, f.rules.text(), f.sched.text(), f.last, f.excl.join("|"));
            }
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
                    if !self.paused.load(Relaxed) {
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
            let (root, recursive, watch_file) = if f.is_file {
                let Some(parent) = f.root.parent().map(Path::to_path_buf) else {
                    self.watched.lock().unwrap().remove(&f.id);
                    continue;
                };
                let fname = f.root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                (parent, false, Some(fname))
            } else {
                (f.root.clone(), true, None)
            };
            let me = self.clone();
            let _ = std::thread::Builder::new().name("backup-vigia".into()).spawn(move || {
                let alive = || me.folders.lock().unwrap().iter().any(|g| g.id == f.id && g.root == f.root);
                let own = me.dir.strip_prefix(&root).ok().map(|p| p.display().to_string());
                let skip = |rel: &str| match &watch_file {
                    Some(name) => !rel.eq_ignore_ascii_case(name),
                    None => {
                        let ign = me.folders.lock().unwrap().iter().find(|g| g.id == f.id).is_some_and(|g| g.ignore_build);
                        own.as_deref().is_some_and(|o| inside(rel, o)) || (ign && scan::BuildCache::default().is_build_watch(&f.root, rel))
                    }
                };
                scan::watch_dir(root, recursive, alive, skip, || me.dirty(f.id));
                me.watched.lock().unwrap().remove(&f.id);
            });
        }
    }

    /// Uma rodada das pastas `only` (None: todas); as outras só são varridas se a tela ainda não tem o estado
    /// delas. Sem provedor (sem login): só varre e mostra o estado.
    pub fn round(&self, pv: Option<&dyn Provider>, check: bool, only: Option<&HashSet<u32>>) -> Summary {
        let start = Instant::now();
        self.round_gen.fetch_add(1, Relaxed);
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
        let folders: Vec<Folder> = folders.into_iter().filter(|f| wanted(f.id) || !views.contains(&f.id)).collect();
        let mut works: Vec<Work> = if folders.len() <= 1 {
            folders.into_iter().map(|f| self.load(f)).collect()
        } else {
            let next = AtomicUsize::new(0);
            let slots: Mutex<Vec<Option<Work>>> = Mutex::new((0..folders.len()).map(|_| None).collect());
            let loaders = folders.len().min(4);
            let total_budget = std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(8)
                .clamp(4, 16);
            let per_loader = (total_budget / loaders.max(1)).max(2);
            std::thread::scope(|s| {
                for _ in 0..loaders {
                    s.spawn(|| loop {
                        let i = next.fetch_add(1, Relaxed);
                        if i >= folders.len() {
                            break;
                        }
                        let w = self.load_with_budget(folders[i].clone(), per_loader);
                        slots.lock().unwrap()[i] = Some(w);
                    });
                }
            });
            slots.into_inner().unwrap().into_iter().flatten().collect()
        };
        for w in &works {
            let mut p = self.replan(w);
            self.show(w, &mut p);
        }
        works.retain(|w| wanted(w.f.id));
        match pv {
            Some(pv) => self.send_all(pv, &mut works, check),
            None if !works.is_empty() => *self.problem.lock().unwrap() = Some(if oauth::has_client() { oauth::NEED_LOGIN } else { "falta importar o cliente do Google" }.into()),
            None => {}
        }
        let now_unix = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        for w in &works {
            self.save(w);
            let mut p = self.replan(w);
            self.show(w, &mut p);
            // Grava snapshot temporal leve somente quando esta pasta teve atividade real ou ainda não tem snapshot.
            if pv.is_some() && !self.stop.load(Relaxed) {
                let ix = w.ix.lock().unwrap();
                let units = w.lz4_units.lock().unwrap();
                let active_units = compress::active_compress_units(&w.f.compress_rules);
                let has_files = ix.files.values().any(|e| !e.gone && !e.id.is_empty())
                    || units.units.values().any(|u| {
                        !u.gone
                            && !u.latest_drive_id.is_empty()
                            && active_units.iter().any(|r| plan::eq_fold(&r.rel, &u.unit_rel))
                    });
                if has_files && (w.dirty.load(Relaxed) || snapshots::list_snapshots(&self.dir, w.f.id).is_empty()) {
                    let _ = snapshots::save_snapshot_with_units(
                        &self.dir,
                        w.f.id,
                        &w.f.name,
                        &ix,
                        Some(&units),
                        Some(&active_units),
                        now_unix,
                    );
                }
            }
        }
        shared_hash_cache().flush();
        self.running.store(false, Relaxed);
        *self.last.lock().unwrap() = Some(SystemTime::now());
        let mut s = self.stats.lock().unwrap().clone();
        if let Some(pv) = pv {
            s.resumed_bytes = s.resumed_bytes.saturating_add(pv.take_resumed_bytes());
        }
        s.secs = start.elapsed().as_secs_f64();
        s.errors = self.errors.lock().unwrap().clone();
        s.problem = self.problem.lock().unwrap().clone();
        *self.last_summary.lock().unwrap() = Some(s.clone());
        s
    }

    fn load(&self, f: Folder) -> Work {
        self.load_with_budget(f, 0)
    }

    fn load_with_budget(&self, f: Folder, max_workers: usize) -> Work {
        // A pasta de dados do Prisma dentro de uma pasta do backup: o índice mudaria a cada rodada.
        let own_rel = (!f.is_file)
            .then(|| self.dir.strip_prefix(&f.root).ok().map(|p| p.display().to_string()))
            .flatten();
        let matcher = ExclusionMatcher::new(&f.excl);
        let build_cache = scan::BuildCache::for_root(f.root.clone());
        let idx_path = self.idx_path(f.id);
        let (ix, lz4_units, (disk, skipped)) = std::thread::scope(|s| {
            let ix_handle = s.spawn(|| (Index::load(&idx_path), CompressedUnitsStore::load(&idx_path)));
            let scan_res = if f.is_file {
                match scan::scan_file(&f.root, &f.name) {
                    Some(sc) => (Some(sc.files), sc.skipped),
                    None => (None, Skipped::default()),
                }
            } else {
                match scan::scan_parallel_with_matcher_max(
                    &f.root,
                    f.ignore_build,
                    &matcher,
                    own_rel.as_deref(),
                    f.ignore_build.then_some(&build_cache),
                    max_workers,
                ) {
                    Some(sc) => (Some(sc.files), sc.skipped),
                    None => (None, Skipped::default()),
                }
            };
            let (ix, units) = ix_handle.join().unwrap_or_default();
            (ix, units, scan_res)
        });
        Work {
            f,
            ix: Mutex::new(ix),
            lz4_units: Mutex::new(lz4_units),
            disk,
            skipped,
            matcher,
            own_rel,
            build_cache,
            dir_flight: (Mutex::default(), Condvar::new()),
            wal_lock: Mutex::new(()),
            dirty: AtomicBool::new(false),
            absent: AtomicBool::new(false),
        }
    }

    fn replan(&self, w: &Work) -> Plan {
        let build_on = !w.f.is_file && w.f.ignore_build;
        let own = w.own_rel.as_deref();
        let active_units = compress::active_compress_units(&w.f.compress_rules);
        let ix = w.ix.lock().unwrap();
        let ix_skip = |rel: &str| {
            own.is_some_and(|o| inside(rel, o))
                || (build_on && w.build_cache.is_build_file(&w.f.root, rel))
                || (!active_units.is_empty() && compress::effective_compress_owner(&active_units, rel).is_some())
        };
        if active_units.is_empty() {
            return if w.f.is_file {
                plan::plan_with_matcher(&ix, w.disk.as_deref(), w.f.rules, &w.matcher, &ix_skip, false)
            } else {
                plan::plan_prescanned(&ix, w.disk.as_deref(), w.f.rules, &w.matcher, &ix_skip)
            };
        }

        let has_any_local = w.disk.as_ref().is_some_and(|d| !d.is_empty());
        let loose_owned: Option<Vec<Local>> = w.disk.as_deref().map(|d| {
            d.iter()
                .filter(|l| compress::effective_compress_owner(&active_units, &l.rel).is_none())
                .cloned()
                .collect()
        });
        let mut p = plan::plan_with_matcher_ex(
            &ix,
            loose_owned.as_deref(),
            w.f.rules,
            &w.matcher,
            &ix_skip,
            !w.f.is_file,
            has_any_local,
        );
        drop(ix);

        if let Some(disk_all) = w.disk.as_deref() {
            let (grouped, _) = plan::partition_compressed_local(disk_all, &active_units);
            let units_store = w.lz4_units.lock().unwrap();
            for rule in &active_units {
                let files = grouped.get(&rule.rel).map(Vec::as_slice).unwrap_or(&[]);
                let (parent_rel, base_name) = compress::unit_remote_parent_and_base(&w.f.name, &rule.rel);
                let display_name = match units_store.get_ci(&rule.rel) {
                    Some(st) if !st.latest_remote_name.is_empty() => join(&parent_rel, &st.latest_remote_name),
                    _ => join(&parent_rel, &format!("{base_name}.tar.lz4")),
                };
                if files.is_empty() {
                    if let Some(st) = units_store.get_ci(&rule.rel) {
                        if !st.gone && !st.latest_drive_id.is_empty() {
                            let status = if w.f.rules.download && !w.f.rules.del_remote {
                                Status::Pending
                            } else {
                                Status::RemoteOnly
                            };
                            p.items.push(Item { rel: display_name, size: st.total_plain_bytes.max(st.latest_size), status });
                        }
                    }
                    continue;
                }
                let plain_bytes: u64 = files.iter().map(|l| l.size).sum();
                let merkle_pairs: Vec<(String, u64, u64)> = files
                    .iter()
                    .map(|l| (Self::rel_inside_unit(&rule.rel, &l.rel), l.size, l.mtime))
                    .collect();
                let refs: Vec<(&str, u64, u64)> = merkle_pairs
                    .iter()
                    .map(|(r, sz, mt)| (r.as_str(), *sz, *mt))
                    .collect();
                let merkle = compress::compute_unit_merkle_digest(&rule.rel, &refs, w.f.encrypted);
                let status = match units_store.get_ci(&rule.rel) {
                    Some(st) if !st.gone && !st.latest_drive_id.is_empty() => {
                        if st.merkle_hex == merkle && st.encrypted == w.f.encrypted {
                            Status::Both
                        } else if w.f.rules.changed {
                            Status::Pending
                        } else {
                            Status::Both
                        }
                    }
                    _ => {
                        if w.f.rules.new {
                            Status::Pending
                        } else {
                            Status::LocalOnly
                        }
                    }
                };
                p.items.push(Item { rel: display_name, size: plain_bytes, status });
            }
        }
        p
    }

    fn rel_inside_unit(unit_rel: &str, file_rel: &str) -> String {
        if unit_rel.is_empty() {
            file_rel.replace('\\', "/")
        } else if plan::eq_fold(file_rel, unit_rel) {
            file_rel
                .rsplit_once('\\')
                .map_or(file_rel, |(_, n)| n)
                .to_string()
        } else if let Some(rest) = plan::strip_inside_prefix(file_rel, unit_rel) {
            rest.replace('\\', "/")
        } else {
            file_rel.replace('\\', "/")
        }
    }

    fn show(&self, w: &Work, p: &mut Plan) {
        // Pasta tirada da lista no meio da rodada não volta para a tela.
        if self.folders.lock().unwrap().iter().any(|f| f.id == w.f.id) {
            let skipped = if p.absent { Skipped::default() } else { w.skipped };
            let items = Arc::new(std::mem::take(&mut p.items));
            self.views.lock().unwrap().insert(w.f.id, View { absent: p.absent, items, skipped });
            self.view_gen.fetch_add(1, Relaxed);
        }
    }

    fn append_wal(&self, w: &Work, op: &WalOp) {
        if !self.folders.lock().unwrap().iter().any(|f| f.id == w.f.id) {
            return;
        }
        let _g = w.wal_lock.lock().unwrap();
        let _ = Index::append_wal(&self.idx_path(w.f.id), op);
    }

    fn save(&self, w: &Work) {
        if !self.folders.lock().unwrap().iter().any(|f| f.id == w.f.id) {
            return;
        }
        // Compacta atomicamente para `<id>.idx` e remove `<id>.idx.wal`.
        let _g = w.wal_lock.lock().unwrap();
        let path = self.idx_path(w.f.id);
        let ix = w.ix.lock().unwrap();
        if ix.compact(&path).is_err() {
            self.error(&path.display().to_string(), "não consegui gravar o índice");
        }
        drop(ix);
        let units = w.lz4_units.lock().unwrap();
        if !w.f.compress_rules.is_empty() || !units.units.is_empty() {
            if units.save(&path).is_err() {
                self.error(&CompressedUnitsStore::store_path(&path).display().to_string(), "não consegui gravar o índice de pacotes .tar.lz4");
            }
        }
    }

    fn write_idx(&self, id: u32, ix: &Index) {
        let path = self.idx_path(id);
        if ix.compact(&path).is_err() {
            self.error(&path.display().to_string(), "não consegui gravar o índice");
        }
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
        let (cursor, first) = match self.pull(pv, works) {
            Ok(c) => c,
            Err(e) => return self.fail(&e),
        };
        let mut fast_queue = VecDeque::new();
        let mut bulk_queue = VecDeque::new();
        let mut trash_jobs: Vec<(usize, String, bool)> = Vec::new();
        let mut purged = Vec::new();
        let mut needed_dirs: Vec<(usize, HashSet<String>)> = Vec::new();
        for (i, w) in works.iter().enumerate() {
            let fresh = !w.ix.lock().unwrap().dirs.contains_key("");
            // Sem cursor (primeira rodada da fase 2, ou cursor recusado): refaz pelo Drive o que não se sabe; as
            // pastas que não refazem agora perderam a raiz no `pull` e refazem na rodada delas.
            if w.disk.is_some() && (check || fresh || first) {
                if let Err(e) = self.reconcile(pv, w, &base) {
                    return self.fail(&e);
                }
            }
            // Só sai do pedido depois da fila: rodada que cai no meio tenta de novo na próxima.
            if let Some(rels) = self.purge.lock().unwrap().get(&w.f.id).cloned() {
                let ix = w.ix.lock().unwrap();
                let under = |r: &str| rels.iter().any(|d| d.is_empty() || inside(r, d));
                trash_jobs.extend(ix.files.iter().filter(|(r, e)| !e.gone && under(r)).map(|(r, _)| (i, r.clone(), true)));
                drop(ix);
                purged.push((i, rels));
            }
            if w.disk.is_none() || self.stop.load(Relaxed) {
                continue;
            }
            let mut p = self.replan(w);
            w.absent.store(p.absent, Relaxed);
            if p.absent {
                self.show(w, &mut p);
                continue;
            }
            let mut p = self.prepare(pv, w, p);
            self.show(w, &mut p);
            let mut dirs_for_w = HashSet::new();
            for s in p.sends {
                if !w.f.is_file {
                    let (dir, _) = split(&s.rel);
                    if !dir.is_empty() {
                        dirs_for_w.insert(dir.to_string());
                    }
                }
                if s.size < FAST_LANE_MAX {
                    fast_queue.push_back((i, Job::Up(s), 0u8));
                } else {
                    bulk_queue.push_back((i, Job::Up(s), 0u8));
                }
            }
            if !dirs_for_w.is_empty() {
                needed_dirs.push((i, dirs_for_w));
            }
            for g in p.gets {
                if g.size < FAST_LANE_MAX {
                    fast_queue.push_back((i, Job::Get(g), 0u8));
                } else {
                    bulk_queue.push_back((i, Job::Get(g), 0u8));
                }
            }
            trash_jobs.extend(p.trash_drive.into_iter().map(|rel| (i, rel, false)));
        }
        if self.stop.load(Relaxed) {
            return;
        }
        // O cursor só anda depois que os índices com as mudanças estão gravados.
        works.iter().for_each(|w| self.save(w));
        if std::fs::write(self.dir.join(CURSOR), &cursor).is_err() {
            self.error(CURSOR, "não consegui gravar o cursor de mudanças");
        }
        let n = self.threads.load(Relaxed).clamp(1, 16);
        // Criação paralela de subpastas por nível (sem gargalo serial por pasta).
        for (i, dirs) in needed_dirs {
            if self.stop.load(Relaxed) {
                return;
            }
            self.ensure_dirs_level_parallel(pv, &works[i], &dirs, n);
        }

        let total_jobs = fast_queue.len() + bulk_queue.len() + trash_jobs.len();
        let total_bytes: u64 = fast_queue.iter().chain(&bulk_queue).map(|q| q.1.size()).sum();
        self.files.store(total_jobs as u64, Relaxed);
        self.total.store(total_bytes, Relaxed);

        // Executa remoções no Drive em lotes `multipart/mixed` de até 50 itens.
        if !trash_jobs.is_empty() && !self.stop.load(Relaxed) {
            self.trash_batch(pv, works, &trash_jobs);
        }

        // Agendador Dual-Lane: reserva threads dedicadas à faixa rápida (< 1 MiB) enquanto grandes
        // streams resumíveis saturam a banda em paralelo, com roubo de trabalho quando uma faixa esvazia.
        struct DualQueue {
            fast: VecDeque<(usize, Job, u8)>,
            bulk: VecDeque<(usize, Job, u8)>,
        }
        let queues = Mutex::new(DualQueue { fast: fast_queue, bulk: bulk_queue });
        let fast_workers = if n >= 2 { (n / 3).clamp(1, 4) } else { 0 };
        let works = &*works;
        std::thread::scope(|s| {
            for wid in 0..n {
                let prefer_fast = wid < fast_workers;
                let queues = &queues;
                s.spawn(move || loop {
                    self.hold();
                    if self.stop.load(Relaxed) {
                        return;
                    }
                    let next = {
                        let mut q = queues.lock().unwrap();
                        if prefer_fast {
                            q.fast.pop_front().or_else(|| q.bulk.pop_front())
                        } else {
                            q.bulk.pop_front().or_else(|| q.fast.pop_front())
                        }
                    };
                    let Some((i, job, tries)) = next else { return };
                    let again = match job {
                        Job::Up(s) => self.one(pv, &works[i], s, tries).map(Job::Up),
                        Job::Get(g) => {
                            self.fetch(pv, &works[i], g);
                            None
                        }
                        Job::Trash { rel, purge } => {
                            self.trash_one(pv, &works[i], &rel, purge);
                            None
                        }
                    };
                    if let Some(again) = again {
                        let mut q = queues.lock().unwrap();
                        if again.size() < FAST_LANE_MAX {
                            q.fast.push_back((i, again, tries + 1));
                        } else {
                            q.bulk.push_back((i, again, tries + 1));
                        }
                    }
                });
            }
        });
        // Executa empacotamento e envio/restauração das unidades `.tar.lz4` (granular por pasta/subpasta/arquivo).
        if !self.stop.load(Relaxed) {
            self.sync_compressed_units(pv, works);
        }

        if self.stop.load(Relaxed) {
            return;
        }
        for (i, rels) in purged {
            let w = &works[i];
            if let std::collections::hash_map::Entry::Occupied(mut o) = self.purge.lock().unwrap().entry(w.f.id) {
                o.get_mut().retain(|r| !rels.contains(r));
                if o.get().is_empty() {
                    o.remove();
                }
            }
            for d in rels.iter().filter(|d| !d.is_empty()) {
                let id = w.ix.lock().unwrap().dirs.get(d.as_str()).cloned();
                if id.is_some_and(|id| pv.trash(&id).is_ok()) {
                    w.ix.lock().unwrap().dirs.retain(|r, _| !inside(r, d));
                }
            }
        }
    }

    /// Mudanças do Drive desde o cursor, em todos os índices (os de fora da rodada são gravados aqui).
    /// Devolve o cursor novo e se não havia cursor (aí nada é aplicado e as pastas da rodada refazem pelo Drive).
    fn pull(&self, pv: &dyn Provider, works: &mut [Work]) -> Result<(String, bool), String> {
        let saved = std::fs::read_to_string(self.dir.join(CURSOR)).unwrap_or_default().trim().to_string();
        let got = match saved.is_empty() {
            true => None,
            false => match pv.changes(&saved) {
                Ok(c) => Some(c),
                // Cursor de outra conta ou vencido (403 e 429 são cota: o `call` já tentou, a rodada cai).
                Err(e) if ["Drive 400", "Drive 404", "Drive 410"].iter().any(|c| e.starts_with(c)) => None,
                Err(e) => return Err(e),
            },
        };
        let rest: Vec<(u32, Option<String>)> = self
            .folders
            .lock()
            .unwrap()
            .iter()
            .filter(|f| !works.iter().any(|w| w.f.id == f.id))
            .map(|f| (f.id, f.is_file.then(|| f.name.clone())))
            .collect();
        let Some((mut ch, next)) = got else {
            // Sem saber o que mudou: as pastas que não conferem nesta rodada perdem a raiz e conferem na delas.
            let cursor = pv.cursor()?;
            works.iter().filter(|w| w.disk.is_none()).for_each(|w| drop(w.ix.lock().unwrap().dirs.remove("")));
            for (id, _) in &rest {
                let mut ix = Index::load(&self.idx_path(*id));
                if ix.dirs.remove("").is_some() {
                    self.write_idx(*id, &ix);
                }
            }
            return Ok((cursor, true));
        };
        if ch.is_empty() {
            return Ok((next, false));
        }
        self.stats.lock().unwrap().changes += ch.len() as u64;
        // Arquivo que acabou de subir pode vir sem o SHA-256 (o Drive ainda calculando) e sem ele a mudança não
        // conta: lê de novo pelo id.
        for c in ch.iter_mut().filter(|c| !c.gone && !c.item.dir && c.item.sha256.is_empty()) {
            if let Ok(Some(r)) = pv.current(&c.id) {
                (c.item.sha256, c.item.size, c.item.modified) = (r.sha256, r.size, r.modified);
            }
        }
        for w in works.iter_mut() {
            let mut ix = w.ix.lock().unwrap();
            let tracked_unit_ids: HashSet<String> = {
                let mut units = w.lz4_units.lock().unwrap();
                let mut ids = HashSet::new();
                for u in units.units.values_mut() {
                    if !u.latest_drive_id.is_empty() {
                        ids.insert(u.latest_drive_id.clone());
                    }
                    for h in &u.history {
                        if !h.drive_id.is_empty() {
                            ids.insert(h.drive_id.clone());
                        }
                    }
                }
                for c in &ch {
                    for u in units.units.values_mut() {
                        if !u.latest_drive_id.is_empty() && u.latest_drive_id == c.id && u.gone != c.gone {
                            u.gone = c.gone;
                            w.dirty.store(true, Relaxed);
                        }
                    }
                }
                ids
            };
            let all_raw = [ch.as_slice(), &occupants(pv, &ix, &ch)].concat();
            let all: Vec<Change> = if tracked_unit_ids.is_empty() {
                all_raw
            } else {
                all_raw
                    .into_iter()
                    .filter(|c| !tracked_unit_ids.contains(&c.id))
                    .collect()
            };
            if ix.apply_for_folder(&all, w.f.is_file.then_some(w.f.name.as_str()), w.f.encrypted) {
                w.dirty.store(true, Relaxed);
            }
            // Propaga renomeações feitas no Drive com segurança (sem conflito e sem sobrescrever nada).
            if !w.f.is_file && w.f.rules.download && w.f.parent_present() {
                self.propagate_remote_renames(&mut ix, &mut w.disk, &w.f, &w.matcher, w.own_rel.as_deref(), &w.build_cache, &all);
            }
        }
        let enc_by_id: HashMap<u32, bool> = self.folders.lock().unwrap().iter().map(|f| (f.id, f.encrypted)).collect();
        for (id, only) in &rest {
            let idx_p = self.idx_path(*id);
            let mut ix = Index::load(&idx_p);
            let mut units = CompressedUnitsStore::load(&idx_p);
            let mut tracked_unit_ids = HashSet::new();
            let mut units_dirty = false;
            for u in units.units.values_mut() {
                if !u.latest_drive_id.is_empty() {
                    tracked_unit_ids.insert(u.latest_drive_id.clone());
                }
                for h in &u.history {
                    if !h.drive_id.is_empty() {
                        tracked_unit_ids.insert(h.drive_id.clone());
                    }
                }
            }
            if !tracked_unit_ids.is_empty() {
                for c in &ch {
                    for u in units.units.values_mut() {
                        if !u.latest_drive_id.is_empty() && u.latest_drive_id == c.id && u.gone != c.gone {
                            u.gone = c.gone;
                            units_dirty = true;
                        }
                    }
                }
                if units_dirty {
                    let _ = units.save(&idx_p);
                }
            }
            let all_raw = [ch.as_slice(), &occupants(pv, &ix, &ch)].concat();
            let all: Vec<Change> = if tracked_unit_ids.is_empty() {
                all_raw
            } else {
                all_raw
                    .into_iter()
                    .filter(|c| !tracked_unit_ids.contains(&c.id))
                    .collect()
            };
            let enc = enc_by_id.get(id).copied().unwrap_or(false);
            if ix.apply_for_folder(&all, only.as_deref(), enc) {
                self.write_idx(*id, &ix);
            }
        }
        Ok((next, false))
    }

    /// Propaga renomeações/movimentações feitas no Google Drive quando o `id` bate com um arquivo já rastreado,
    /// o destino não existe no índice nem no disco, não é uma cópia de conflito e o arquivo local está inalterado.
    #[allow(clippy::too_many_arguments)]
    fn propagate_remote_renames(
        &self,
        ix: &mut Index,
        disk: &mut Option<Vec<Local>>,
        f: &Folder,
        matcher: &ExclusionMatcher,
        own_rel: Option<&str>,
        build_cache: &scan::BuildCache,
        ch: &[Change],
    ) {
        let dir_of: HashMap<String, String> = ix.dirs.iter().map(|(r, id)| (id.clone(), r.clone())).collect();
        let by_id = ix.by_id();
        for c in ch.iter().filter(|c| !c.gone && !c.item.dir) {
            if c.item.name.contains(" (conflito") {
                continue;
            }
            let Some(old_rel) = by_id.get(&c.id) else { continue };
            let Some(parent_rel) = c.parents.iter().find_map(|p| dir_of.get(p)) else { continue };
            let new_rel = join(parent_rel, &plan::fix_name(&c.item.name));
            if new_rel.eq_ignore_ascii_case(old_rel) || ix.files.contains_key(&new_rel) {
                continue;
            }
            // Se outro item na mesma leva ocupou `old_rel`, trata-se de conflito já resolvido pelo `apply_for`.
            if ch.iter().any(|o| o.id != c.id && !o.gone && !o.item.dir && o.parents.iter().find_map(|p| dir_of.get(p)).is_some_and(|p| join(p, &plan::fix_name(&o.item.name)).eq_ignore_ascii_case(old_rel))) {
                continue;
            }
            let Some(e) = ix.files.get(old_rel).cloned() else { continue };
            if e.gone || !e.rsha.is_empty() || e.mtime == 0 {
                continue;
            }
            let old_path = f.local_path(old_rel);
            let new_path = f.local_path(&new_rel);
            if new_path.exists() || scan::stat(&old_path) != Some((e.size, e.mtime)) {
                continue;
            }
            if let Some(p) = new_path.parent() {
                if std::fs::create_dir_all(p).is_err() {
                    continue;
                }
            }
            if std::fs::rename(&old_path, &new_path).is_ok() {
                ix.files.remove(old_rel);
                ix.files.insert(new_rel.clone(), e);
                if let Some(list) = disk.as_mut() {
                    let excluded_new = matcher.is_excluded(&new_rel)
                        || own_rel.is_some_and(|o| inside(&new_rel, o))
                        || (f.ignore_build && build_cache.is_build_file(&f.root, &new_rel));
                    if let Some(pos) = list.iter().position(|l| l.rel.eq_ignore_ascii_case(old_rel)) {
                        if excluded_new {
                            list.swap_remove(pos);
                        } else {
                            list[pos].rel = new_rel.clone();
                        }
                    }
                }
                self.stats.lock().unwrap().moved += 1;
            }
        }
    }

    /// Antes da fila: renomeia no Drive o que foi renomeado no PC, separa os conflitos, tira do índice o que
    /// sumiu dos dois lados, aplica o limite de apagar e manda para a Lixeira do Windows. Devolve o plano novo.
    fn prepare(&self, pv: &dyn Provider, w: &Work, p: Plan) -> Plan {
        let shown = |rel: &str| w.f.shown(rel);
        let found = matched(&w.ix.lock().unwrap(), &w.f, &p.moves);
        for (m, from, sha) in found {
            let Some(e) = w.ix.lock().unwrap().files.get(&from).cloned() else { continue };
            let old = w.ix.lock().unwrap().dirs.get(split(&from).0).cloned();
            let (dir, name) = split(&m.rel);
            let res = old.ok_or_else(|| "pasta de origem sem id".to_string()).and_then(|old| {
                let new = self.ensure_dir(pv, w, dir)?;
                pv.rename(&e.id, &old, &new, name)
            });
            match res {
                Ok(()) => {
                    let mut ix = w.ix.lock().unwrap();
                    ix.files.remove(&from);
                    ix.files.insert(m.rel.clone(), Entry { size: m.size, mtime: m.mtime, sha, id: e.id, ..Default::default() });
                    self.stats.lock().unwrap().moved += 1;
                }
                Err(e) => self.trouble(w, &shown(&m.rel), &e),
            }
        }
        let (y, mo, d, ..) = copylist::civil(copylist::now());
        for rel in &p.conflicts {
            let Some(e) = w.ix.lock().unwrap().files.get(rel).cloned() else { continue };
            let (dir, name) = split(rel);
            // Segundo conflito do mesmo arquivo no mesmo dia: "(conflito 2026-11-29 2)".
            let free = |n: u32| {
                let date = if n == 1 { format!("{y:04}-{mo:02}-{d:02}") } else { format!("{y:04}-{mo:02}-{d:02} {n}") };
                let rel = join(dir, &plan::conflict_name(name, &date));
                (!w.ix.lock().unwrap().files.contains_key(&rel) && !w.f.local_path(&rel).exists()).then_some(rel)
            };
            let Some(new) = (1..100).find_map(free) else { continue };
            let parent = w.ix.lock().unwrap().dirs.get(dir).cloned();
            match parent.ok_or_else(|| "pasta sem id".to_string()).and_then(|parent| pv.rename(&e.id, &parent, &parent, split(&new).1)) {
                Ok(()) => {
                    let mut ix = w.ix.lock().unwrap();
                    ix.files.remove(rel);
                    ix.files.insert(new, Entry { size: e.rsize, sha: e.rsha, id: e.id, ..Default::default() });
                    self.stats.lock().unwrap().conflicts += 1;
                }
                Err(e) => self.trouble(w, &shown(rel), &e),
            }
        }
        {
            let mut ix = w.ix.lock().unwrap();
            p.forget.iter().for_each(|r| drop(ix.files.remove(r)));
            // Ela disse não ao limite: esses saem do índice e a lista não volta a perguntar.
            if let Some((false, no)) = self.decided.lock().unwrap().get(&w.f.id) {
                no.trash_drive.iter().chain(&no.trash_pc).for_each(|r| drop(ix.files.remove(r)));
            }
        }
        let mut p = self.replan(w);
        let ok = match self.decided.lock().unwrap().remove(&w.f.id) {
            Some((true, ok)) => ok,
            _ => Sim::default(),
        };
        let build_on = !w.f.is_file && w.f.ignore_build;
        let own = w.own_rel.as_deref();
        let total = w
            .ix
            .lock()
            .unwrap()
            .files
            .keys()
            .filter(|r| {
                !w.matcher.is_excluded(r)
                    && !own.is_some_and(|o| inside(r, o))
                    && !(build_on && w.build_cache.is_build_file(&w.f.root, r))
            })
            .count();
        let ok_drive: HashSet<&str> = ok.trash_drive.iter().map(String::as_str).collect();
        let ok_pc: HashSet<&str> = ok.trash_pc.iter().map(String::as_str).collect();
        let rest = if ok_drive.is_empty() && ok_pc.is_empty() {
            p.trash_drive.len() + p.trash_pc.len()
        } else {
            p.trash_drive.iter().filter(|r| !ok_drive.contains(r.as_str())).count()
                + p.trash_pc.iter().filter(|r| !ok_pc.contains(r.as_str())).count()
        };
        if self.lim_on.load(Relaxed) && plan::over_limit(rest, total, self.lim_files.load(Relaxed), self.lim_pct.load(Relaxed) as u8) {
            let (go_d, held_d): (Vec<_>, Vec<_>) = std::mem::take(&mut p.trash_drive).into_iter().partition(|r| ok_drive.contains(r.as_str()));
            let (go_p, held_p): (Vec<_>, Vec<_>) = std::mem::take(&mut p.trash_pc).into_iter().partition(|r| ok_pc.contains(r.as_str()));
            (p.trash_drive, p.trash_pc) = (go_d, go_p);
            self.waiting.lock().unwrap().insert(w.f.id, Sim { trash_drive: held_d, trash_pc: held_p, download: vec![] });
            self.stats.lock().unwrap().held += 1;
        } else {
            self.waiting.lock().unwrap().remove(&w.f.id);
        }
        let trash_pc_list = std::mem::take(&mut p.trash_pc);
        if !trash_pc_list.is_empty() && w.f.parent_present() {
            let expected: Vec<(String, PathBuf, Option<(u64, u64)>)> = {
                let ix = w.ix.lock().unwrap();
                trash_pc_list
                    .into_iter()
                    .map(|rel| {
                        let path = w.f.local_path(&rel);
                        let was = ix.files.get(&rel).map(|e| (e.size, e.mtime));
                        (rel, path, was)
                    })
                    .collect()
            };
            let mut valid_rels = Vec::with_capacity(expected.len());
            let mut valid_paths = Vec::with_capacity(expected.len());
            for (rel, path, was) in expected {
                // Disco tirado no meio, ou o arquivo mudou desde a varredura: fica para a próxima rodada.
                if w.f.parent_present() && scan::stat(&path) == was {
                    valid_rels.push(rel);
                    valid_paths.push(path);
                }
            }
            if !valid_paths.is_empty() {
                let outcomes = crate::sys::uninstall::to_recycle_batch(&valid_paths);
                let mut trashed = 0u64;
                let mut failed = Vec::new();
                {
                    let mut ix = w.ix.lock().unwrap();
                    for (rel, ok) in valid_rels.into_iter().zip(outcomes) {
                        if ok {
                            ix.files.remove(&rel);
                            trashed += 1;
                        } else {
                            failed.push(rel);
                        }
                    }
                }
                if trashed > 0 {
                    self.stats.lock().unwrap().trashed_pc += trashed;
                    w.dirty.store(true, Relaxed);
                }
                for rel in failed {
                    self.error(&shown(&rel), "não consegui mandar para a Lixeira do Windows");
                }
            }
        }
        p
    }

    /// Refaz o índice da pasta pelo que está no Drive, pelo id: o que sumiu de lá fica marcado (`gone`), o que
    /// mudou lá ganha o hash novo (`rsha`), e o que está lá e não no índice entra com data 0 (a próxima rodada
    /// compara o hash; com o índice perdido, não duplica). Drive vazio marca tudo como sumido: o `plan` vê a pasta toda fora do Drive e reenvia.
    fn reconcile(&self, pv: &dyn Provider, w: &Work, base: &str) -> Result<(), String> {
        let mut dirs = BTreeMap::new();
        let mut remote: HashMap<String, (String, Remote)> = HashMap::new();
        if w.f.is_file {
            let mut known_ids: HashSet<String> = w.ix.lock().unwrap().files.values().filter(|e| !e.id.is_empty()).map(|e| e.id.clone()).collect();
            {
                let units = w.lz4_units.lock().unwrap();
                for u in units.units.values() {
                    if !u.latest_drive_id.is_empty() {
                        known_ids.insert(u.latest_drive_id.clone());
                    }
                    for h in &u.history {
                        if !h.drive_id.is_empty() {
                            known_ids.insert(h.drive_id.clone());
                        }
                    }
                }
            }
            dirs.insert(String::new(), base.to_string());
            for r in pv.list(base)? {
                if !r.dir {
                    let path = plan::fix_name(&r.name);
                    if path.eq_ignore_ascii_case(&w.f.name) {
                        remote.insert(r.id.clone(), (w.f.name.clone(), r));
                    } else if known_ids.contains(&r.id) {
                        remote.insert(r.id.clone(), (path, r));
                    }
                }
            }
        } else {
            let root = pv.mkdir(base, &w.f.name)?;
            dirs.insert(String::new(), root.clone());
            let mut stack = vec![(String::new(), root)];
            while let Some((rel, id)) = stack.pop() {
                for r in pv.list(&id)? {
                    let path = join(&rel, &plan::fix_name(&r.name));
                    if r.dir {
                        dirs.entry(path.clone()).or_insert(r.id.clone());
                        stack.push((path, r.id));
                    } else {
                        remote.insert(r.id.clone(), (path, r));
                    }
                }
            }
        }
        let mut ix = w.ix.lock().unwrap();
        let mut st = self.stats.lock().unwrap();
        ix.dirs = dirs;
        // Reconcilia unidades compactadas `.tar.lz4` e remove seus IDs de `remote` para não duplicar no índice solto.
        {
            let mut units = w.lz4_units.lock().unwrap();
            for u in units.units.values_mut() {
                for h in &u.history {
                    if !h.drive_id.is_empty() && h.drive_id != u.latest_drive_id {
                        remote.remove(&h.drive_id);
                    }
                }
                if u.latest_drive_id.is_empty() {
                    u.gone = true;
                    continue;
                }
                if let Some((_, r)) = remote.remove(&u.latest_drive_id) {
                    st.checked += 1;
                    u.gone = false;
                    if u.latest_sha256.is_empty() && !r.sha256.is_empty() {
                        u.latest_sha256 = r.sha256;
                    }
                } else {
                    u.gone = true;
                }
            }
        }
        for e in ix.files.values_mut() {
            let Some((_, r)) = remote.remove(&e.id) else {
                e.gone = true;
                continue;
            };
            st.checked += 1;
            e.gone = false;
            let rmtime = gdrive::parse_rfc3339_to_ft(&r.modified).unwrap_or(0);
            let remote_plain_size = if w.f.encrypted {
                crypto::plain_size_from_cipher_size(r.size, crypto::DEFAULT_CHUNK_SIZE).unwrap_or(r.size)
            } else {
                r.size
            };
            let differs = if r.sha256.is_empty() { !w.f.encrypted && r.size != e.size } else { r.sha256 != e.sha };
            if !differs {
                (e.rsha, e.rsize, e.rmtime) = (String::new(), 0, rmtime);
            } else if e.sha.is_empty() || e.mtime == 0 || r.sha256.is_empty() {
                st.check_bad += 1;
                *e = Entry { size: remote_plain_size, sha: r.sha256, id: r.id, rmtime, ..Default::default() };
            } else {
                st.check_bad += 1;
                (e.rsha, e.rsize, e.rmtime) = (r.sha256, r.size, rmtime);
            }
        }
        for (id, (path, r)) in remote {
            st.checked += 1;
            if ix.files.get(&path).is_none_or(|e| e.gone) {
                let rmtime = gdrive::parse_rfc3339_to_ft(&r.modified).unwrap_or(0);
                let remote_plain_size = if w.f.encrypted {
                    crypto::plain_size_from_cipher_size(r.size, crypto::DEFAULT_CHUNK_SIZE).unwrap_or(r.size)
                } else {
                    r.size
                };
                ix.files.insert(path, Entry { size: remote_plain_size, sha: r.sha256, id, rmtime, ..Default::default() });
            }
        }
        Ok(())
    }

    /// Baixa um arquivo: para um temporário na mesma pasta, confere o SHA-256 do Drive e troca. O do PC tem que
    /// estar como o plano viu (igual ao enviado, ou não existir); se mudou, a próxima rodada decide (conflito).
    fn fetch(&self, pv: &dyn Provider, w: &Work, g: Get) {
        let path = w.f.local_path(&g.rel);
        let shown = w.f.shown(&g.rel);
        let was = w.ix.lock().unwrap().files.get(&g.rel).map(|e| (e.size, e.mtime));
        let as_seen = || match scan::stat(&path) {
            None => !path.exists(),
            Some(now) => was.is_some_and(|b| b.1 != 0 && b == now),
        };
        let finish = |got: u64| {
            self.done.fetch_add(1, Relaxed);
            self.sent.fetch_add(got as i64, Relaxed);
            let _ = self.total.try_update(Relaxed, Relaxed, |t| Some(t.saturating_sub(g.size) + got));
        };
        if !w.f.parent_present() || !as_seen() {
            return finish(0);
        }
        let Some(dir) = path.parent() else { return finish(0) };
        let tmp = dir.join(temp_name());
        let dec_tmp = dir.join(temp_name());
        let res = std::fs::create_dir_all(dir).map_err(|e| format!("gravação: {e}")).and_then(|_| pv.download(&g.id, &tmp)).and_then(|_| {
            let dl_size = std::fs::metadata(&tmp).map_err(|e| format!("gravação: {e}"))?.len();
            let dl_sha = hex(&Source::hash(&tmp, dl_size).map_err(|e| format!("leitura: {e}"))?);
            if !g.sha.is_empty() && dl_sha != g.sha {
                return Err("o arquivo baixado não confere com o hash do Drive".into());
            }
            let (ready_src, final_size) = if crypto::is_encrypted_file(&tmp) {
                let key = self.resolve_vault_key().ok_or_else(|| "arquivo cifrado: chave do cofre ausente".to_string())?;
                let plain_len = crypto::decrypt_file(&tmp, &dec_tmp, &key)?;
                let _ = std::fs::remove_file(&tmp);
                (dec_tmp.as_path(), plain_len)
            } else {
                (tmp.as_path(), dl_size)
            };
            // Aplica a data `modifiedTime` do Drive antes da troca atômica.
            let target_ft = if g.rmtime != 0 {
                g.rmtime
            } else {
                pv.current(&g.id).ok().flatten().and_then(|r| gdrive::parse_rfc3339_to_ft(&r.modified)).unwrap_or(0)
            };
            if target_ft != 0 {
                gdrive::set_file_mtime(ready_src, target_ft);
            }
            atomic_replace_checked(ready_src, &path, was)?;
            Ok((final_size, dl_sha))
        });
        match res {
            Ok((size, sha)) => {
                if w.f.is_file && !g.rel.eq_ignore_ascii_case(&w.f.name) {
                    // Cópia de conflito já salva na pasta-mãe: não entra como rastreada por `scan_file`.
                    w.ix.lock().unwrap().files.remove(&g.rel);
                    self.append_wal(w, &WalOp::RemoveFile(g.rel.clone()));
                } else {
                    let mtime = scan::stat(&path).map_or(0, |s| s.1);
                    let entry = Entry { size, mtime, sha, id: g.id.clone(), ..Default::default() };
                    w.ix.lock().unwrap().files.insert(g.rel.clone(), entry.clone());
                    self.append_wal(w, &WalOp::UpsertFile(g.rel.clone(), entry));
                }
                self.stats.lock().unwrap().downloaded += 1;
                w.dirty.store(true, Relaxed);
                finish(size);
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                let _ = std::fs::remove_file(&dec_tmp);
                if !e.is_empty() {
                    self.trouble(w, &shown, &e);
                }
                finish(0);
            }
        }
    }

    /// Manda arquivos para a lixeira do Drive em lotes (`batch_trash` de até 50 por pedido HTTP).
    fn trash_batch(&self, pv: &dyn Provider, works: &[Work], jobs: &[(usize, String, bool)]) {
        let mut eligible: Vec<(usize, String, String)> = Vec::new();
        for &(i, ref rel, purge) in jobs {
            let w = &works[i];
            let path = w.f.local_path(rel);
            let Some(id) = w.ix.lock().unwrap().files.get(rel).map(|e| e.id.clone()) else {
                self.done.fetch_add(1, Relaxed);
                continue;
            };
            if !purge && (!w.f.parent_present() || path.exists()) {
                self.done.fetch_add(1, Relaxed);
                continue;
            }
            eligible.push((i, rel.clone(), id));
        }
        for chunk in eligible.chunks(TRASH_BATCH) {
            self.hold();
            if self.stop.load(Relaxed) {
                return;
            }
            let ids: Vec<String> = chunk.iter().map(|(_, _, id)| id.clone()).collect();
            let results = pv.batch_trash(&ids);
            for ((i, rel, _), res) in chunk.iter().zip(results) {
                self.done.fetch_add(1, Relaxed);
                let w = &works[*i];
                match res {
                    Err(e) if !e.starts_with("Drive 404") => self.trouble(w, &w.f.shown(rel), &e),
                    _ => {
                        w.ix.lock().unwrap().files.remove(rel);
                        self.append_wal(w, &WalOp::RemoveFile(rel.clone()));
                        self.stats.lock().unwrap().trashed_drive += 1;
                        w.dirty.store(true, Relaxed);
                    }
                }
            }
        }
    }

    /// Manda um arquivo para a lixeira do Drive. Sem `purge`, só se continua fora do PC.
    fn trash_one(&self, pv: &dyn Provider, w: &Work, rel: &str, purge: bool) {
        self.done.fetch_add(1, Relaxed);
        let path = w.f.local_path(rel);
        let Some(id) = w.ix.lock().unwrap().files.get(rel).map(|e| e.id.clone()) else { return };
        if !purge && (!w.f.parent_present() || path.exists()) {
            return;
        }
        match pv.trash(&id) {
            // 404: já não está lá.
            Err(e) if !e.starts_with("Drive 404") => self.trouble(w, &w.f.shown(rel), &e),
            _ => {
                w.ix.lock().unwrap().files.remove(rel);
                self.append_wal(w, &WalOp::RemoveFile(rel.to_string()));
                self.stats.lock().unwrap().trashed_drive += 1;
                w.dirty.store(true, Relaxed);
            }
        }
    }

    /// Cria todas as subpastas ausentes em `dirs` ordenadas por profundidade, criando pastas irmãs
    /// no mesmo nível em paralelo entre até `n` threads (sem mutex global serial).
    fn ensure_dirs_level_parallel(&self, pv: &dyn Provider, w: &Work, dirs: &HashSet<String>, n: usize) {
        let mut by_depth: BTreeMap<usize, Vec<String>> = BTreeMap::new();
        let existing: HashSet<String> = w.ix.lock().unwrap().dirs.keys().cloned().collect();
        let mut seen = HashSet::new();
        for d in dirs {
            let mut acc = String::new();
            for (depth, seg) in d.split('\\').filter(|s| !s.is_empty()).enumerate() {
                if !acc.is_empty() {
                    acc.push('\\');
                }
                acc.push_str(seg);
                if !existing.contains(&acc) && seen.insert(acc.clone()) {
                    by_depth.entry(depth).or_default().push(acc.clone());
                }
            }
        }
        for (_, level) in by_depth {
            if self.stop.load(Relaxed) || level.is_empty() {
                break;
            }
            let q = Mutex::new(VecDeque::from(level));
            let workers = n.min(8).max(1);
            std::thread::scope(|s| {
                for _ in 0..workers {
                    s.spawn(|| loop {
                        if self.stop.load(Relaxed) {
                            return;
                        }
                        let Some(rel) = q.lock().unwrap().pop_front() else { return };
                        let (parent_rel, seg) = split(&rel);
                        let parent_id = w.ix.lock().unwrap().dirs.get(parent_rel).cloned();
                        if let Some(pid) = parent_id {
                            if let Ok(new_id) = pv.mkdir(&pid, seg) {
                                w.ix.lock().unwrap().dirs.insert(rel.clone(), new_id.clone());
                                self.append_wal(w, &WalOp::UpsertDir(rel, new_id));
                            }
                        }
                    });
                }
            });
        }
    }

    /// Id da pasta `rel` no Drive, criando o que faltar com deduplicação em voo por caminho
    /// (caminhos distintos não se bloqueiam mutuamente).
    fn ensure_dir(&self, pv: &dyn Provider, w: &Work, rel: &str) -> Result<String, String> {
        if let Some(id) = w.ix.lock().unwrap().dirs.get(rel) {
            return Ok(id.clone());
        }
        let mut id = w.ix.lock().unwrap().dirs.get("").cloned().ok_or("pasta da raiz sem id")?;
        let mut cur = String::new();
        for seg in rel.split('\\').filter(|s| !s.is_empty()) {
            cur = if cur.is_empty() { seg.into() } else { format!("{cur}\\{seg}") };
            loop {
                if let Some(k) = w.ix.lock().unwrap().dirs.get(&cur).cloned() {
                    id = k;
                    break;
                }
                let mut inflight = w.dir_flight.0.lock().unwrap();
                if inflight.contains(&cur) {
                    drop(w.dir_flight.1.wait(inflight).unwrap());
                    continue;
                }
                if let Some(k) = w.ix.lock().unwrap().dirs.get(&cur).cloned() {
                    id = k;
                    break;
                }
                inflight.insert(cur.clone());
                drop(inflight);
                let created = pv.mkdir(&id, seg);
                if let Ok(ref k) = created {
                    w.ix.lock().unwrap().dirs.insert(cur.clone(), k.clone());
                    self.append_wal(w, &WalOp::UpsertDir(cur.clone(), k.clone()));
                }
                w.dir_flight.0.lock().unwrap().remove(&cur);
                w.dir_flight.1.notify_all();
                id = created?;
                break;
            }
        }
        Ok(id)
    }

    /// Envia um arquivo. Devolve o envio para pôr de volta na fila quando o arquivo mudou no meio.
    fn one(&self, pv: &dyn Provider, w: &Work, s: Send, tries: u8) -> Option<Send> {
        let path = w.f.local_path(&s.rel);
        let shown = w.f.shown(&s.rel);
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
        if s.check && !w.f.encrypted {
            let old = w.ix.lock().unwrap().files.get(&s.rel).map(|e| e.sha.clone());
            if let Ok(h) = shared_hash_cache().hash_cached(&path, size, mtime) {
                if old.as_deref() == Some(hex(&h).as_str()) {
                    // Só a data mudou: nada a enviar.
                    let entry = Entry { size, mtime, sha: hex(&h), id: s.id.clone().unwrap_or_default(), ..Default::default() };
                    w.ix.lock().unwrap().files.insert(s.rel.clone(), entry.clone());
                    self.append_wal(w, &WalOp::UpsertFile(s.rel.clone(), entry));
                    finish(0);
                    return None;
                }
            }
        }
        // Antes de trocar o conteúdo lá: o `changes` do Drive chega com segundos de atraso, então outro PC pode ter
        // mudado o arquivo sem o índice saber. Mudou → não envia; a próxima rodada vê o conflito. Sumiu → vai como novo.
        let mut id = s.id.clone();
        if let Some(old) = id.as_deref() {
            let known = w.ix.lock().unwrap().files.get(&s.rel).map(|e| (e.sha.clone(), e.size)).unwrap_or_default();
            match pv.current(old) {
                Ok(None) => id = None,
                // shortcut: sem o SHA-256 lá (o Drive ainda calculando), só o tamanho diz (fora E2EE); mesmo tamanho envia.
                Ok(Some(r)) if !known.0.is_empty() && (if r.sha256.is_empty() { !w.f.encrypted && r.size != known.1 } else { r.sha256 != known.0 }) => {
                    if let Some(e) = w.ix.lock().unwrap().files.get_mut(&s.rel).filter(|_| !r.sha256.is_empty()) {
                        (e.rsha, e.rsize) = (r.sha256, r.size);
                    }
                    self.kick_one(w.f.id);
                    finish(0);
                    return None;
                }
                _ => {}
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
        let mut enc_tmp: Option<PathBuf> = None;
        let (up_path, up_size) = if w.f.encrypted {
            let key = match self.resolve_vault_key() {
                Some(k) => k,
                None => {
                    self.trouble(w, &shown, "pasta cifrada sem chave no Cofre do Windows");
                    finish(0);
                    return None;
                }
            };
            let tmp_dir = self.dir.join("tmp");
            let _ = std::fs::create_dir_all(&tmp_dir);
            let tmp = tmp_dir.join(format!("enc-{}", temp_name()));
            match crypto::encrypt_file(&path, &tmp, &key) {
                Ok(n) => {
                    enc_tmp = Some(tmp.clone());
                    (tmp, n)
                }
                Err(e) => {
                    let _ = std::fs::remove_file(&tmp);
                    self.trouble(w, &shown, &e);
                    finish(0);
                    return None;
                }
            }
        } else {
            (path.clone(), size)
        };
        let up = Up { path: &up_path, name, parent: &parent, id: id.as_deref(), size: up_size, mtime, digest: None };
        let res = pv.upload(&up, &Ctl { sent: &sent, hold: &hold });
        if let Some(tmp) = enc_tmp {
            let _ = std::fs::remove_file(tmp);
        }
        let undo = || {
            self.sent.fetch_sub(mine.load(Relaxed), Relaxed);
        };
        match res {
            Ok((r, sha)) => {
                {
                    let mut st = self.stats.lock().unwrap();
                    st.files += 1;
                    st.bytes += up_size;
                    st.small += (up_size <= SMALL) as u64;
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
                    let entry = Entry { size: 0, mtime: 0, sha: String::new(), id: r.id.clone(), ..Default::default() };
                    w.ix.lock().unwrap().files.insert(s.rel.clone(), entry.clone());
                    self.append_wal(w, &WalOp::UpsertFile(s.rel.clone(), entry));
                    undo();
                    let (size, mtime) = now.unwrap_or((s.size, s.mtime));
                    return Some(Send { rel: s.rel, size, mtime, id: Some(r.id), check: false });
                }
                let entry = Entry { size, mtime, sha: hex(&sha), id: r.id, ..Default::default() };
                w.ix.lock().unwrap().files.insert(s.rel.clone(), entry.clone());
                self.append_wal(w, &WalOp::UpsertFile(s.rel.clone(), entry));
                w.dirty.store(true, Relaxed);
                finish(up_size);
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

    /// Empacota, envia e/ou restaura unidades `.tar.lz4` configuradas em `Folder::compress_rules`.
    fn sync_compressed_units(&self, pv: &dyn Provider, works: &[Work]) {
        for w in works {
            if self.stop.load(Relaxed) {
                return;
            }
            if w.absent.load(Relaxed) {
                continue;
            }
            let active = compress::active_compress_units(&w.f.compress_rules);
            if w.lz4_units.lock().unwrap().retain_active(&active) {
                w.dirty.store(true, Relaxed);
            }
            if active.is_empty() {
                continue;
            }
            let Some(disk_all) = w.disk.as_deref() else {
                continue;
            };
            let (grouped, _) = plan::partition_compressed_local(disk_all, &active);

            for rule in &active {
                self.hold();
                if self.stop.load(Relaxed) {
                    return;
                }
                let files = grouped.get(&rule.rel).map(Vec::as_slice).unwrap_or(&[]);
                let (parent_rel, base_name) = compress::unit_remote_parent_and_base(&w.f.name, &rule.rel);
                let prev = w.lz4_units.lock().unwrap().get_ci(&rule.rel).cloned();

                // Caso A: unidade ausente no disco local, presente no Drive e regra `download` ligada -> restaurar.
                if files.is_empty() {
                    if let Some(st) = prev.filter(|p| !p.gone && !p.latest_drive_id.is_empty()) {
                        if w.f.rules.download && !w.f.rules.del_remote && w.f.parent_present() {
                            let (dest_target, into_empty_dir) = if rule.rel.is_empty() {
                                if w.f.is_file {
                                    (w.f.root.parent().unwrap_or_else(|| Path::new("")).to_path_buf(), false)
                                } else {
                                    (w.f.root.clone(), true)
                                }
                            } else {
                                let unit_path = w.f.root.join(&rule.rel);
                                if unit_path.is_dir() {
                                    (unit_path, true)
                                } else {
                                    let pdir = if parent_rel.is_empty() {
                                        w.f.root.clone()
                                    } else {
                                        w.f.root.join(&parent_rel)
                                    };
                                    (pdir, false)
                                }
                            };
                            let key = self.resolve_vault_key();
                            self.files.fetch_add(1, Relaxed);
                            match self.download_and_extract_unit(pv, &st, &dest_target, key.as_ref(), into_empty_dir) {
                                Ok(_) => {
                                    self.stats.lock().unwrap().downloaded += 1;
                                    self.done.fetch_add(1, Relaxed);
                                    w.dirty.store(true, Relaxed);
                                }
                                Err(e) => {
                                    self.trouble(w, &w.f.shown(&st.latest_remote_name), &e);
                                    self.done.fetch_add(1, Relaxed);
                                }
                            }
                        }
                    }
                    continue;
                }

                // Caso B: `< 0.5 ms` Merkle manifest digest sem ler nenhum conteúdo de arquivo.
                let plain_bytes: u64 = files.iter().map(|l| l.size).sum();
                let merkle_pairs: Vec<(String, u64, u64)> = files
                    .iter()
                    .map(|l| (Self::rel_inside_unit(&rule.rel, &l.rel), l.size, l.mtime))
                    .collect();
                let merkle_refs: Vec<(&str, u64, u64)> = merkle_pairs
                    .iter()
                    .map(|(r, sz, mt)| (r.as_str(), *sz, *mt))
                    .collect();
                let merkle_hex = compress::compute_unit_merkle_digest(&rule.rel, &merkle_refs, w.f.encrypted);

                let is_existing_remote = prev
                    .as_ref()
                    .is_some_and(|p| !p.gone && !p.latest_drive_id.is_empty());
                if is_existing_remote {
                    let p = prev.as_ref().unwrap();
                    if p.merkle_hex == merkle_hex && p.encrypted == w.f.encrypted {
                        // Zero-read skip: 0 leituras de disco, 0 envios!
                        continue;
                    }
                    if !w.f.rules.changed {
                        continue;
                    }
                } else if !w.f.rules.new {
                    continue;
                }

                // Monta lista determinística de fontes preservando 1 raiz limpa dentro do `.tar.lz4`.
                let is_single_file_unit = files.len() == 1
                    && ((w.f.is_file && rule.rel.is_empty())
                        || (!rule.rel.is_empty() && plan::eq_fold(&files[0].rel, &rule.rel)));
                let mut pack_sources = Vec::with_capacity(files.len());
                for (l, (inside_rel, _, _)) in files.iter().zip(&merkle_pairs) {
                    let archive_rel = if is_single_file_unit {
                        base_name.clone()
                    } else {
                        format!("{base_name}/{inside_rel}")
                    };
                    pack_sources.push(PackSource {
                        archive_rel,
                        disk_path: w.f.local_path(&l.rel),
                        is_dir: false,
                        size: l.size,
                        mtime_unix: compress::filetime_to_unix(l.mtime),
                    });
                }

                let shown_label = w.f.shown(&join(&parent_rel, &format!("{base_name}.tar.lz4")));
                let parent_id = match self.ensure_dir(pv, w, &parent_rel) {
                    Ok(pid) => pid,
                    Err(e) => {
                        self.trouble(w, &shown_label, &e);
                        continue;
                    }
                };

                let tmp_dir = self.dir.join("tmp");
                let tar_guard = match compress::create_private_temp_file(&tmp_dir, "lz4", "tar.lz4") {
                    Ok(g) => g,
                    Err(e) => {
                        self.trouble(w, &shown_label, &e);
                        continue;
                    }
                };
                if let Err(e) = compress::pack_entries_to_tar_lz4(&pack_sources, tar_guard.path()) {
                    self.trouble(w, &shown_label, &e);
                    continue;
                }

                let (enc_guard, up_path, up_size) = if w.f.encrypted {
                    let Some(key) = self.resolve_vault_key() else {
                        self.trouble(w, &shown_label, "pasta cifrada sem chave no Cofre do Windows");
                        continue;
                    };
                    let eg = match compress::create_private_temp_file(&tmp_dir, "lz4enc", "tmp") {
                        Ok(g) => g,
                        Err(e) => {
                            self.trouble(w, &shown_label, &e);
                            continue;
                        }
                    };
                    match crypto::encrypt_file(tar_guard.path(), eg.path(), &key) {
                        Ok(n) => {
                            let p = eg.path().to_path_buf();
                            drop(tar_guard); // Apaga o `.tar.lz4` em claro imediatamente após cifrar!
                            (eg, p, n)
                        }
                        Err(e) => {
                            self.trouble(w, &shown_label, &e);
                            continue;
                        }
                    }
                } else {
                    let sz = std::fs::metadata(tar_guard.path()).map(|m| m.len()).unwrap_or(0);
                    let p = tar_guard.path().to_path_buf();
                    (tar_guard, p, sz)
                };

                let mut now_unix = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs();
                let (remote_name, update_id) = match rule.mode {
                    CompressUpdateMode::ReplaceLatest => {
                        let name = compress::format_unit_archive_name(&base_name, rule.mode, now_unix);
                        let mut existing_id = prev
                            .as_ref()
                            .filter(|p| {
                                !p.gone
                                    && !p.latest_drive_id.is_empty()
                                    && p.latest_remote_name.eq_ignore_ascii_case(&name)
                            })
                            .map(|p| p.latest_drive_id.clone());
                        if let Some(ref oid) = existing_id {
                            if let Ok(None) = pv.current(oid) {
                                existing_id = None;
                            }
                        }
                        (name, existing_id)
                    }
                    CompressUpdateMode::DatedHistory { .. } => {
                        let mut cand = compress::format_unit_archive_name(&base_name, rule.mode, now_unix);
                        if let Some(ref p) = prev {
                            while p.latest_remote_name.eq_ignore_ascii_case(&cand)
                                || p.history.iter().any(|h| h.remote_name.eq_ignore_ascii_case(&cand))
                            {
                                now_unix = now_unix.saturating_add(1);
                                cand = compress::format_unit_archive_name(&base_name, rule.mode, now_unix);
                            }
                        }
                        (cand, None)
                    }
                };

                self.files.fetch_add(1, Relaxed);
                self.total.fetch_add(up_size, Relaxed);
                let mine = AtomicI64::new(0);
                let sent_cb = |n: i64| {
                    mine.fetch_add(n, Relaxed);
                    self.sent.fetch_add(n, Relaxed);
                };
                let hold_cb = || self.hold();
                let up = Up {
                    path: &up_path,
                    name: &remote_name,
                    parent: &parent_id,
                    id: update_id.as_deref(),
                    size: up_size,
                    mtime: compress::unix_to_filetime(now_unix),
                    digest: Some(&merkle_hex),
                };
                let res = pv.upload(&up, &Ctl { sent: &sent_cb, hold: &hold_cb });
                drop(enc_guard); // Garante limpeza imediata do arquivo temporário após upload.

                match res {
                    Ok((r, sha)) => {
                        let local_sha = hex(&sha);
                        if !r.sha256.is_empty() && !r.sha256.eq_ignore_ascii_case(&local_sha) {
                            self.sent.fetch_sub(mine.load(Relaxed), Relaxed);
                            self.done.fetch_add(1, Relaxed);
                            self.trouble(w, &shown_label, "verificação SHA-256 pós-envio do pacote .tar.lz4 falhou");
                            continue;
                        }
                        {
                            let mut st = self.stats.lock().unwrap();
                            st.files += 1;
                            st.bytes += up_size;
                            st.small += (up_size <= SMALL) as u64;
                            if r.sha256.is_empty() {
                                st.hash_missing += 1;
                            } else {
                                st.hash_now += 1;
                            }
                        }

                        let mut new_state = prev.unwrap_or_default();
                        new_state.unit_rel = rule.rel.clone();
                        new_state.merkle_hex = merkle_hex.clone();
                        new_state.mode = rule.mode;
                        new_state.latest_drive_id = r.id.clone();
                        new_state.latest_remote_name = remote_name.clone();
                        new_state.latest_sha256 = local_sha.clone();
                        new_state.latest_size = up_size;
                        new_state.file_count = files.len();
                        new_state.total_plain_bytes = plain_bytes;
                        new_state.updated_at = now_unix;
                        new_state.encrypted = w.f.encrypted;
                        new_state.gone = false;

                        if let CompressUpdateMode::DatedHistory { keep_last } = rule.mode {
                            new_state.history.push(CompressedRevisionRecord {
                                drive_id: r.id.clone(),
                                remote_name,
                                sha256: local_sha,
                                size: up_size,
                                merkle_hex,
                                created_at: now_unix,
                            });
                            let excess_ids = CompressedUnitsStore::excess_history_ids(&new_state, keep_last);
                            if !excess_ids.is_empty() {
                                let trash_results = pv.batch_trash(&excess_ids);
                                let mut removed_ids: HashSet<String> = HashSet::new();
                                for (id, tr) in excess_ids.into_iter().zip(trash_results) {
                                    match tr {
                                        Ok(()) => {
                                            removed_ids.insert(id);
                                            self.stats.lock().unwrap().trashed_drive += 1;
                                        }
                                        Err(e) if e.starts_with("Drive 404") => {
                                            removed_ids.insert(id);
                                        }
                                        Err(e) => {
                                            self.trouble(w, &shown_label, &e);
                                        }
                                    }
                                }
                                new_state.history.retain(|h| !removed_ids.contains(&h.drive_id));
                            }
                        }

                        w.lz4_units.lock().unwrap().upsert(new_state);
                        w.dirty.store(true, Relaxed);
                        self.done.fetch_add(1, Relaxed);
                    }
                    Err(e) => {
                        self.sent.fetch_sub(mine.load(Relaxed), Relaxed);
                        self.done.fetch_add(1, Relaxed);
                        self.trouble(w, &shown_label, &e);
                    }
                }
            }
        }
    }

    fn download_and_extract_unit(
        &self,
        pv: &dyn Provider,
        state: &CompressedUnitState,
        dest_target: &Path,
        vault_key: Option<&[u8; 32]>,
        into_empty_dir: bool,
    ) -> Result<ExtractOutcome, String> {
        let tmp_dir = self.dir.join("tmp");
        let dl_guard = compress::create_private_temp_file(&tmp_dir, "dl-lz4", "tmp")?;
        pv.download(&state.latest_drive_id, dl_guard.path())?;
        // Reaplica DACL restrita ao usuário atual caso o provedor tenha substituído via `.part` + `rename`.
        let _ = crate::sys::restrict_path_to_current_user(dl_guard.path());
        let dl_size = std::fs::metadata(dl_guard.path())
            .map_err(|e| format!("gravação: {e}"))?
            .len();
        if !state.latest_sha256.is_empty() {
            let dl_sha = hex(&Source::hash(dl_guard.path(), dl_size).map_err(|e| format!("leitura: {e}"))?);
            if !dl_sha.eq_ignore_ascii_case(&state.latest_sha256) {
                return Err("verificação SHA-256 falhou para o pacote .tar.lz4 baixado".into());
            }
        }
        let _dec_guard;
        let archive_path = if crypto::is_encrypted_file(dl_guard.path()) || state.encrypted {
            let key = vault_key
                .copied()
                .ok_or_else(|| "pacote cifrado: chave do cofre ausente".to_string())?;
            let dec = compress::create_private_temp_file(&tmp_dir, "dec-lz4", "tar.lz4")?;
            crypto::decrypt_file(dl_guard.path(), dec.path(), &key)?;
            let p = dec.path().to_path_buf();
            _dec_guard = Some(dec);
            p
        } else {
            _dec_guard = None;
            dl_guard.path().to_path_buf()
        };
        if !compress::is_lz4_frame_file(&archive_path) {
            return Err("arquivo baixado não é um pacote .tar.lz4 válido".into());
        }
        if into_empty_dir {
            compress::extract_tar_lz4_into_empty_dir(&archive_path, dest_target)
        } else {
            compress::extract_tar_lz4_smart(&archive_path, dest_target)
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

/// Fecha a janela TOCTOU antes de substituir `dst` por `tmp`:
/// - Se `dst` existe: abre com `FILE_SHARE_READ` (sem escrita concorrente), reconfere `(size, mtime)`
///   pelo handle aberto (`GetFileInformationByHandle`), e troca via `ReplaceFileW` com backup temporário.
/// - Se `dst` não existia: move via `MoveFileExW` sem `REPLACE_EXISTING` (falha se o usuário criou um arquivo no intervalo).
fn atomic_replace_checked(tmp: &Path, dst: &Path, expected: Option<(u64, u64)>) -> Result<(), String> {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, GetFileInformationByHandle, MoveFileExW, ReplaceFileW, BY_HANDLE_FILE_INFORMATION,
        FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_SHARE_READ, MOVE_FILE_FLAGS, MOVEFILE_REPLACE_EXISTING,
        OPEN_EXISTING, REPLACEFILE_IGNORE_MERGE_ERRORS,
    };
    if dst.exists() {
        let Some((exp_size, exp_mtime)) = expected.filter(|b| b.1 != 0) else {
            return Err(String::new());
        };
        let h = unsafe {
            CreateFileW(
                &HSTRING::from(dst.as_os_str()),
                FILE_GENERIC_READ.0,
                FILE_SHARE_READ,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        }
        .map_err(|_| String::new())?;
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        let ok = unsafe { GetFileInformationByHandle(h, &mut info) }.is_ok();
        unsafe {
            let _ = CloseHandle(h);
        }
        if !ok {
            return Err(String::new());
        }
        let cur_size = ((info.nFileSizeHigh as u64) << 32) | (info.nFileSizeLow as u64);
        let cur_mtime = ((info.ftLastWriteTime.dwHighDateTime as u64) << 32) | (info.ftLastWriteTime.dwLowDateTime as u64);
        if cur_size != exp_size || cur_mtime != exp_mtime {
            return Err(String::new());
        }
        let rep = unsafe {
            ReplaceFileW(
                &HSTRING::from(dst.as_os_str()),
                &HSTRING::from(tmp.as_os_str()),
                PCWSTR::null(),
                REPLACEFILE_IGNORE_MERGE_ERRORS,
                None,
                None,
            )
        };
        if rep.is_ok() {
            return Ok(());
        }
        let mv = unsafe { MoveFileExW(&HSTRING::from(tmp.as_os_str()), &HSTRING::from(dst.as_os_str()), MOVEFILE_REPLACE_EXISTING) };
        if mv.is_ok() {
            return Ok(());
        }
        std::fs::rename(tmp, dst).map_err(|e| format!("gravação: {e}"))
    } else {
        // Sem `REPLACE_EXISTING`: se um arquivo local surgiu no meio tempo, não sobrescreve.
        let mv = unsafe { MoveFileExW(&HSTRING::from(tmp.as_os_str()), &HSTRING::from(dst.as_os_str()), MOVE_FILE_FLAGS(0)) };
        match mv {
            Ok(()) => Ok(()),
            Err(_) if dst.exists() => Err(String::new()),
            Err(e) => Err(format!("gravação: {e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::plan::{Rules, Status, DEFAULT_EXCL};
    use super::super::provider::Change;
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
        /// Mudanças, na ordem; o cursor é a posição.
        log: Mutex<Vec<Change>>,
        /// As mudanças saem sem o SHA-256 (o Drive ainda calculando).
        unhashed: AtomicBool,
    }

    impl Fake {
        fn note(&self, parent: &str, r: &Remote, gone: bool) {
            self.log.lock().unwrap().push(Change { id: r.id.clone(), gone, parents: vec![parent.into()], item: r.clone() });
        }

        /// Outro aparelho mudou o arquivo no Drive.
        fn edit(&self, name: &str, data: &[u8]) {
            let mut it = self.items.lock().unwrap();
            let i = it.iter_mut().find(|i| i.1.name == name && !i.1.dir).unwrap();
            (i.1.size, i.1.sha256, i.2) = (data.len() as u64, hex(&crate::sys::Sha::digest(data).unwrap()), data.to_vec());
            let (parent, r) = (i.0.clone(), i.1.clone());
            drop(it);
            self.note(&parent, &r, false);
        }

        /// Arquivo novo no Drive, dentro da pasta `dir` (pelo nome).
        fn add(&self, dir: &str, name: &str, data: &[u8]) {
            let parent = self.find(dir).id;
            let r = Remote { id: format!("f{}", self.next.fetch_add(1, Relaxed)), name: name.into(), size: data.len() as u64, sha256: hex(&crate::sys::Sha::digest(data).unwrap()), ..Default::default() };
            self.items.lock().unwrap().push((parent.clone(), r.clone(), data.to_vec()));
            self.note(&parent, &r, false);
        }

        fn find(&self, name: &str) -> Remote {
            self.items.lock().unwrap().iter().find(|i| i.1.name == name).map(|i| i.1.clone()).unwrap()
        }

        fn has(&self, name: &str) -> bool {
            self.items.lock().unwrap().iter().any(|i| i.1.name == name)
        }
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
            let r = Remote { id: id.clone(), name: name.into(), dir: true, ..Default::default() };
            it.push((parent.into(), r.clone(), vec![]));
            drop(it);
            self.note(parent, &r, false);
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
            drop(it);
            self.note(up.parent, &r, false);
            Ok((r, sha))
        }
        fn trash(&self, id: &str) -> Result<(), String> {
            let mut it = self.items.lock().unwrap();
            let Some(n) = it.iter().position(|i| i.1.id == id) else { return Err("Drive 404: sumiu".into()) };
            let (parent, r, _) = it.remove(n);
            drop(it);
            self.note(&parent, &r, true);
            Ok(())
        }
        fn download(&self, id: &str, dest: &Path) -> Result<(), String> {
            let data = self.items.lock().unwrap().iter().find(|i| i.1.id == id).map(|i| i.2.clone()).ok_or("Drive 404: sumiu")?;
            // O arquivo do PC muda enquanto baixa (o `poke` vale para o próximo download na mesma pasta).
            if let Some(p) = self.poke.lock().unwrap().take_if(|p| p.parent() == dest.parent()) {
                std::fs::write(&p, b"mudou no meio do download").unwrap();
            }
            std::fs::write(dest, data).map_err(|e| format!("gravação: {e}"))
        }
        fn cursor(&self) -> Result<String, String> {
            Ok(self.log.lock().unwrap().len().to_string())
        }
        fn changes(&self, cursor: &str) -> Result<(Vec<Change>, String), String> {
            let log = self.log.lock().unwrap();
            let mut ch = log[cursor.parse::<usize>().unwrap()..].to_vec();
            if self.unhashed.load(Relaxed) {
                ch.iter_mut().for_each(|c| c.item.sha256.clear());
            }
            Ok((ch, log.len().to_string()))
        }
        fn current(&self, id: &str) -> Result<Option<Remote>, String> {
            Ok(self.items.lock().unwrap().iter().find(|i| i.1.id == id).map(|i| i.1.clone()))
        }
        fn rename(&self, id: &str, from: &str, to: &str, name: &str) -> Result<(), String> {
            let mut it = self.items.lock().unwrap();
            let i = it.iter_mut().find(|i| i.1.id == id && i.0 == from).ok_or("Drive 404: sumiu")?;
            (i.0, i.1.name) = (to.into(), name.into());
            let (parent, r) = (i.0.clone(), i.1.clone());
            drop(it);
            self.note(&parent, &r, false);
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
        e.folders.lock().unwrap().push(Folder { id: 1, root: root.clone(), name: "Pasta".into(), rules: Rules::default(), excl, sched: Schedule::OnChange, last: 0, is_file: false, ignore_build: true, encrypted: false, compress_rules: Vec::new() });
        (base, e)
    }

    #[test]
    fn quem_roda() {
        let e = Engine::new(std::env::temp_dir().join("prisma-backup-due"), "T");
        let f = |id, sched, last| Folder { id, root: PathBuf::new(), name: String::new(), rules: Rules::default(), excl: vec![], sched, last, is_file: false, ignore_build: true, encrypted: false, compress_rules: Vec::new() };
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
        assert_eq!(e.counts(1).unwrap().2.excluded, 1);
        assert!(e.progress().problem.is_some());
        // Limite de taxa persiste em folders.tsv e atualiza o limitador.
        e.set_rate_mb(12);
        e.save_folders();
        e.set_rate_mb(0);
        e.load_folders();
        assert_eq!(e.rate_mb.load(Relaxed), 12);
        assert_eq!(e.limiter.mb_s(), 12);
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

    #[test]
    fn fase_2_com_drive_falso() {
        let (base, e) = setup("fase2");
        let root = base.join("Pasta");
        let all = Rules { new: true, changed: true, del_remote: true, del_local: true, download: true };
        e.folders.lock().unwrap()[0].rules = all;
        let fake = Fake::default();
        let ok = |s: &Summary| assert!(s.errors.is_empty() && s.problem.is_none(), "{s:?}");
        let s = e.round(Some(&fake), false, None);
        ok(&s);
        assert_eq!(s.files, 21);
        // Rodada sem mudança: as mudanças que o próprio Prisma fez no Drive não viram ação.
        let s = e.round(Some(&fake), false, None);
        ok(&s);
        assert_eq!((s.files, s.downloaded, s.trashed_drive, s.trashed_pc), (0, 0, 0, 0));
        assert!(s.changes > 0);

        // Apagou no PC → lixeira do Drive; mudou no Drive → baixa; novo no Drive → baixa; renomeado no PC → só
        // troca o nome lá; mudou dos dois lados → conflito.
        std::fs::remove_file(root.join("sub\\0.txt")).unwrap();
        fake.edit("1.txt", b"novo no Drive");
        fake.add("sub", "do drive.txt", b"veio de outro PC");
        std::fs::rename(root.join("sub\\3.txt"), root.join("sub\\fundo\\tres.txt")).unwrap();
        fake.edit("4.txt", b"lado do Drive");
        std::fs::write(root.join("sub\\4.txt"), "lado do PC, maior").unwrap();
        let ups = fake.uploads.load(Relaxed);
        let s = e.round(Some(&fake), false, None);
        ok(&s);
        assert_eq!((s.trashed_drive, s.downloaded, s.moved, s.conflicts), (1, 3, 1, 1), "{s:?}");
        assert!(!fake.has("0.txt") && !fake.has("3.txt") && fake.has("tres.txt"));
        assert_eq!(std::fs::read(root.join("sub\\1.txt")).unwrap(), b"novo no Drive");
        assert_eq!(std::fs::read(root.join("sub\\do drive.txt")).unwrap(), b"veio de outro PC");
        let date = { let (y, m, d, ..) = copylist::civil(copylist::now()); format!("{y:04}-{m:02}-{d:02}") };
        let copy = format!("4 (conflito {date}).txt");
        assert_eq!(std::fs::read(root.join("sub").join(&copy)).unwrap(), b"lado do Drive");
        assert_eq!(fake.uploads.load(Relaxed), ups + 1, "só o 4.txt do PC sobe (como novo)");
        assert_ne!(fake.find("4.txt").id, fake.find(&copy).id);
        let s = e.round(Some(&fake), false, None);
        ok(&s);
        assert_eq!((s.files, s.downloaded, s.trashed_drive, s.trashed_pc, s.moved), (0, 0, 0, 0, 0), "{s:?}");

        // Limite: 3 apagados com limite de 1 esperam; sim → vão.
        e.lim_files.store(1, Relaxed);
        e.lim_pct.store(0, Relaxed);
        for i in 5..8 {
            std::fs::remove_file(root.join(format!("sub\\{i}.txt"))).unwrap();
        }
        let s = e.round(Some(&fake), false, None);
        assert_eq!((s.held, s.trashed_drive), (1, 0));
        let held = e.waiting(1).unwrap();
        assert_eq!(held.trash_drive.len(), 3);
        assert_eq!(e.simulate(1, all).unwrap().trash_drive, held.trash_drive);
        // Pasta ausente: simulate devolve lista vazia sem travar nem apagar nada.
        let away = base.join("Pasta-fora");
        std::fs::rename(&root, &away).unwrap();
        let sim_ghost = e.simulate(1, all).unwrap();
        assert!(sim_ghost.trash_drive.is_empty() && sim_ghost.trash_pc.is_empty());
        std::fs::rename(&away, &root).unwrap();
        e.confirm(1, true);
        assert!(e.waiting(1).is_none());
        let s = e.round(Some(&fake), false, None);
        assert_eq!((s.held, s.trashed_drive), (0, 3), "{s:?}");
        // Não: sai do índice, fica no Drive e não pergunta de novo.
        std::fs::remove_file(root.join("sub\\8.txt")).unwrap();
        std::fs::remove_file(root.join("sub\\9.txt")).unwrap();
        e.round(Some(&fake), false, None);
        e.confirm(1, false);
        let s = e.round(Some(&fake), false, None);
        assert_eq!((s.held, s.trashed_drive), (0, 0));
        assert!(fake.has("8.txt") && e.waiting(1).is_none());
        // Pergunta desligada: fica gravada sem perder os números, e acima do limite vai direto.
        e.lim_on.store(false, Relaxed);
        e.save_folders();
        e.lim_on.store(true, Relaxed);
        e.load_folders();
        assert!(!e.lim_on.load(Relaxed) && e.lim_files.load(Relaxed) == 1);
        std::fs::remove_file(root.join("sub\\16.txt")).unwrap();
        std::fs::remove_file(root.join("sub\\17.txt")).unwrap();
        let s = e.round(Some(&fake), false, None);
        assert_eq!((s.held, s.trashed_drive), (0, 2), "{s:?}");
        e.lim_on.store(true, Relaxed);

        // Outro PC mudou e o `changes` ainda não trouxe: não envia por cima; quando chega, vira conflito.
        fake.edit("11.txt", b"outro PC");
        let late = fake.log.lock().unwrap().pop().unwrap();
        std::fs::write(root.join("sub\\11.txt"), "este PC").unwrap();
        let ups = fake.uploads.load(Relaxed);
        let s = e.round(Some(&fake), false, None);
        assert_eq!((s.files, fake.uploads.load(Relaxed)), (0, ups));
        fake.log.lock().unwrap().push(late);
        let s = e.round(Some(&fake), false, None);
        assert_eq!((s.conflicts, s.downloaded, s.files), (1, 1, 1), "{s:?}");
        assert_eq!(std::fs::read(root.join("sub").join(format!("11 (conflito {date}).txt"))).unwrap(), b"outro PC");
        // Apagado no Drive e mudado no PC: sobe como novo.
        fake.trash(&fake.find("12.txt").id).unwrap();
        fake.log.lock().unwrap().pop();
        std::fs::write(root.join("sub\\12.txt"), "mudou aqui").unwrap();
        let s = e.round(Some(&fake), false, None);
        assert!(s.errors.is_empty() && s.files == 1 && fake.has("12.txt"), "{s:?}");
        e.lim_files.store(plan::LIMIT_FILES, Relaxed);

        // Apagou no Drive → Lixeira do Windows.
        fake.trash(&fake.find("10.txt").id).unwrap();
        let s = e.round(Some(&fake), false, None);
        assert_eq!(s.trashed_pc, 1);
        assert!(!root.join("sub\\10.txt").exists());

        // Desmarcou na árvore e pediu para tirar do Drive.
        e.folders.lock().unwrap()[0].excl.push("\\sub\\fundo".into());
        assert!(fake.has("grande.bin"));
        e.trash_remote(1, vec!["sub\\fundo".into()]);
        let s = e.round(Some(&fake), false, None);
        ok(&s);
        assert!(!fake.has("grande.bin") && !fake.has("tres.txt") && !fake.has("fundo"));
        assert!(root.join("sub\\fundo\\grande.bin").exists(), "o do PC fica");
        assert!(e.purge.lock().unwrap().is_empty(), "pedido cumprido sai da lista");
        // Conflito de outro PC em duas rodadas do `changes`: primeiro o daqui renomeado lá, depois o novo no caminho.
        let x = fake.find("15.txt").id;
        let sub = fake.find("sub").id;
        fake.rename(&x, &sub, &sub, "15 (conflito).txt").unwrap();
        let s = e.round(Some(&fake), false, None);
        assert_eq!(s.downloaded, 0, "{s:?}");
        fake.add("sub", "15.txt", b"do outro PC");
        let s = e.round(Some(&fake), false, None);
        assert_eq!(s.downloaded, 2, "{s:?}");
        assert_eq!(std::fs::read(root.join("sub\\15.txt")).unwrap(), b"do outro PC");
        assert_eq!(std::fs::read(root.join("sub\\15 (conflito).txt")).unwrap(), b"arquivo 15");
        // Mudança sem o SHA-256 ainda: lê pelo id e baixa.
        fake.unhashed.store(true, Relaxed);
        fake.edit("14.txt", b"sem hash no changes");
        let s = e.round(Some(&fake), false, None);
        fake.unhashed.store(false, Relaxed);
        assert_eq!(s.downloaded, 1, "{s:?}");
        assert_eq!(std::fs::read(root.join("sub\\14.txt")).unwrap(), b"sem hash no changes");

        // Mudou no Drive e o PC mexeu no arquivo durante o download: não pisa; a próxima rodada faz o conflito.
        fake.edit("13.txt", b"do Drive");
        *fake.poke.lock().unwrap() = Some(root.join("sub\\13.txt"));
        let s = e.round(Some(&fake), false, None);
        assert_eq!(s.downloaded, 0, "{s:?}");
        assert_eq!(std::fs::read(root.join("sub\\13.txt")).unwrap(), b"mudou no meio do download");
        let s = e.round(Some(&fake), false, None);
        assert_eq!(s.conflicts, 1, "{s:?}");

        // Drive vazio (outra conta, pasta apagada lá) no "Conferir": nada vai para a Lixeira do Windows, tudo sobe.
        fake.items.lock().unwrap().clear();
        let s = e.round(Some(&fake), true, None);
        ok(&s);
        assert_eq!(s.trashed_pc, 0);
        assert!(s.files >= plan::MANY as u64 && count(&e, Status::Both) as u64 == s.files, "{s:?}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn arquivo_unico_no_drive_falso() {
        let base = std::env::temp_dir().join(format!("prisma-backup-file-run-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let pasta = base.join("Pasta");
        let avulsos = base.join("Avulsos");
        std::fs::create_dir_all(&pasta).unwrap();
        std::fs::create_dir_all(&avulsos).unwrap();
        std::fs::create_dir_all(base.join("dados")).unwrap();
        std::fs::write(pasta.join("a.txt"), b"na pasta").unwrap();
        let f1 = avulsos.join("unico.txt");
        let f2 = avulsos.join("irmao.txt");
        std::fs::write(&f1, b"v1").unwrap();
        std::fs::write(&f2, b"irmao").unwrap();

        let e = Engine::new(base.join("dados"), "Prisma Backup Teste");
        *e.folders.lock().unwrap() = vec![
            Folder { id: 1, root: pasta, name: "Pasta".into(), rules: Rules::default(), excl: vec![], sched: Schedule::OnChange, last: 0, is_file: false, ignore_build: true, encrypted: false, compress_rules: Vec::new() },
            Folder { id: 2, root: f1.clone(), name: "unico.txt".into(), rules: Rules::default(), excl: vec![], sched: Schedule::OnChange, last: 0, is_file: true, ignore_build: false, encrypted: false, compress_rules: Vec::new() },
            Folder { id: 3, root: f2.clone(), name: "irmao.txt".into(), rules: Rules::default(), excl: vec![], sched: Schedule::OnChange, last: 0, is_file: true, ignore_build: false, encrypted: false, compress_rules: Vec::new() },
        ];
        e.save_folders();
        let e2 = Engine::new(base.join("dados"), "Prisma Backup Teste");
        e2.load_folders();
        let loaded = e2.folders.lock().unwrap().clone();
        assert_eq!(loaded.len(), 3);
        assert!(!loaded[0].is_file && loaded[1].is_file && loaded[2].is_file);

        let fake = Fake::default();
        let s = e.round(Some(&fake), false, None);
        assert!(s.problem.is_none() && s.errors.is_empty() && s.files == 3, "{s:?}");
        // Arquivo único vai direto em `<PC>/unico.txt`, sem subpasta com o nome dele.
        let pc = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "PC".into());
        let pc_id = fake.find(&pc).id;
        assert!(fake.list(&pc_id).unwrap().iter().any(|r| !r.dir && r.name == "unico.txt"));
        assert!(!fake.list(&pc_id).unwrap().iter().any(|r| r.dir && r.name == "unico.txt"));
        let drive_id = fake.find("unico.txt").id;

        // Índice do arquivo único não foi contaminado pela pasta nem pelo irmão.
        let view2 = e.view(2).unwrap();
        assert_eq!(view2.items.len(), 1);
        assert_eq!(view2.items[0].rel, "unico.txt");

        // Editar o arquivo único envia atualização para o mesmo id no Drive; `pull` em rodada parcial não contamina.
        std::fs::write(&f1, b"v2 maior").unwrap();
        let only = HashSet::from([2u32]);
        let s = e.round(Some(&fake), false, Some(&only));
        assert_eq!(s.files, 1);
        assert_eq!(fake.find("unico.txt").id, drive_id);
        let stored = fake.items.lock().unwrap().iter().find(|i| i.1.id == drive_id).unwrap().2.clone();
        assert_eq!(stored, b"v2 maior");

        // Fase 2 em arquivo único: conflito baixa a cópia na pasta-mãe e NÃO entra em laço nas rodadas seguintes.
        {
            let mut list = e.folders.lock().unwrap();
            list[1].rules = Rules { new: true, changed: true, del_remote: true, del_local: false, download: true };
        }
        fake.edit("unico.txt", b"versao do drive");
        std::fs::write(&f1, b"versao local em conflito").unwrap();
        let s = e.round(Some(&fake), false, Some(&only));
        assert_eq!((s.conflicts, s.downloaded, s.files), (1, 1, 1), "{s:?}");
        assert!(std::fs::read_dir(&avulsos).unwrap().flatten().any(|d| d.file_name().to_string_lossy().contains("(conflito")));
        let s = e.round(Some(&fake), false, Some(&only));
        assert_eq!((s.downloaded, s.trashed_drive, s.files), (0, 0, 0), "{s:?}");

        // `reconcile` com diferença de maiúsculas no Drive adota a chave local sem duplicar envio.
        {
            let mut it = fake.items.lock().unwrap();
            let entry = it.iter_mut().find(|i| !i.1.dir && i.1.name == "unico.txt").unwrap();
            entry.1.name = "UNICO.TXT".into();
            entry.2 = b"versao local em conflito".to_vec();
            entry.1.size = entry.2.len() as u64;
            entry.1.sha256 = hex(&crate::sys::Sha::digest(&entry.2).unwrap());
        }
        let _ = std::fs::remove_file(e.idx_path(2));
        let _ = std::fs::remove_file(e.dir.join(CURSOR));
        let s = e.round(Some(&fake), true, Some(&only));
        assert_eq!((s.files, s.errors.len()), (0, 0), "{s:?}");
        let view2 = e.view(2).unwrap();
        assert_eq!(view2.items.len(), 1);
        assert_eq!(view2.items[0].rel, "unico.txt");
        assert_eq!(view2.items[0].status, Status::Both);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn ignore_build_e_simulate_bordas() {
        let base = std::env::temp_dir().join(format!("prisma-backup-ignbuild-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("Pasta");
        std::fs::create_dir_all(root.join("node_modules\\pkg")).unwrap();
        for i in 0..12 {
            std::fs::write(root.join(format!("a{i}.txt")), format!("x{i}")).unwrap();
        }
        std::fs::write(root.join("node_modules\\pkg\\dep.js"), "dep").unwrap();

        let e = Engine::new(base.join("dados"), "Prisma Backup Teste");
        // 1) Round-trip de folders.tsv (9 colunas com 0/1) + retrocompatibilidade com 8 colunas.
        *e.folders.lock().unwrap() = vec![Folder {
            id: 1,
            root: root.clone(),
            name: "Pasta".into(),
            rules: Rules::default(),
            excl: vec![],
            sched: Schedule::Manual,
            last: 0,
            is_file: false,
            ignore_build: false,
            encrypted: false,
            compress_rules: Vec::new(),
        }];
        e.save_folders();
        let e2 = Engine::new(base.join("dados"), "Prisma Backup Teste");
        e2.load_folders();
        assert!(!e2.folders.lock().unwrap()[0].ignore_build);
        std::fs::write(e.dir.join("folders.tsv"), format!("folder\t1\t{}\tPasta\t11000\tmanual\t0\tThumbs.db\n", root.display())).unwrap();
        e2.load_folders();
        assert!(e2.folders.lock().unwrap()[0].ignore_build, "arquivo antigo de 8 colunas deve ligar ignore_build por padrão");

        // 2) Envia tudo (incluindo node_modules) com ignore_build = false; depois liga ignore_build:
        // o arquivo já indexado sob node_modules NÃO entra em trash_drive no simulate nem no round.
        let fake = Fake::default();
        let s = e.round(Some(&fake), false, None);
        assert_eq!(s.files, 13, "{s:?}");
        e.folders.lock().unwrap()[0].ignore_build = true;
        let del = Rules { del_remote: true, ..Rules::default() };
        assert!(e.simulate(1, del).unwrap().trash_drive.is_empty());

        // 3) Todos os 12 indexados sumiram, mas a pasta tem outro arquivo não indexado -> NÃO é ausente.
        for i in 0..12 {
            std::fs::remove_file(root.join(format!("a{i}.txt"))).unwrap();
        }
        // Só sobra node_modules (ignorado) -> pasta conta como vazia/ausente (proteção MANY).
        assert!(e.simulate(1, del).unwrap().trash_drive.is_empty());
        // Com um arquivo válido novo na pasta -> não é ausente e lista os 12 para a lixeira do Drive.
        std::fs::write(root.join("novo.txt"), "ok").unwrap();
        assert_eq!(e.simulate(1, del).unwrap().trash_drive.len(), 12);

        // 4) `prune_view` remove imediatamente itens recém-excluídos e `rescan_one` reconta sem enviar nada.
        let e = Arc::new(e);
        e.rescan_one(1);
        for _ in 0..100 {
            if !e.is_rescanning(1) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(e.view(1).unwrap().items.iter().any(|i| i.rel == "novo.txt"));
        e.folders.lock().unwrap()[0].excl.push("*.txt".into());
        e.prune_view(1);
        assert!(e.view(1).unwrap().items.is_empty());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn remote_rename_audit_integrity_e_mtime_fidelity() {
        let (base, e) = setup("meta10x");
        let root = base.join("Pasta");
        e.folders.lock().unwrap()[0].rules = Rules { new: true, changed: true, del_remote: true, del_local: true, download: true };
        let fake = Fake::default();
        let s = e.round(Some(&fake), false, None);
        assert!(s.errors.is_empty() && s.files == 21, "{s:?}");

        // 1) Auditoria zero-download no Drive: 100% verificado inicialmente.
        let rep1 = e.audit_integrity_with(&fake, 1);
        assert!(rep1.error.is_none());
        assert_eq!(rep1.total_indexed, 21);
        assert_eq!(rep1.verified, 21);
        assert!(rep1.missing.is_empty() && rep1.mismatched.is_empty());

        // 2) Renomeação feita no Drive (sem conflito) propaga no PC sem baixar de novo.
        let id2 = fake.find("2.txt").id;
        let sub_id = fake.find("sub").id;
        fake.rename(&id2, &sub_id, &sub_id, "dois_renomeado.txt").unwrap();
        let s = e.round(Some(&fake), false, None);
        assert_eq!(s.moved, 1, "{s:?}");
        assert_eq!(s.downloaded, 0, "{s:?}");
        assert!(!root.join("sub\\2.txt").exists());
        assert!(root.join("sub\\dois_renomeado.txt").exists());

        // 3) Arquivo corrompido ou ausente no Drive é detectado pela auditoria sem baixar o corpo.
        fake.edit("6.txt", b"corrompido no drive");
        fake.trash(&fake.find("7.txt").id).unwrap();
        let rep2 = e.audit_integrity_with(&fake, 1);
        assert_eq!(rep2.missing, vec!["sub\\7.txt"]);
        assert_eq!(rep2.mismatched, vec!["sub\\6.txt"]);
        assert_eq!(rep2.verified, 19);

        // 4) Download aplica `modifiedTime` do Drive no arquivo local.
        let target_ft = 133_500_000_000_000_000u64;
        {
            let mut it = fake.items.lock().unwrap();
            let sub = it.iter().find(|i| i.1.name == "sub").unwrap().1.id.clone();
            let r = Remote {
                id: "f_mtime".into(),
                name: "datado.txt".into(),
                size: 5,
                sha256: hex(&crate::sys::Sha::digest(b"hello").unwrap()),
                modified: gdrive::rfc3339(target_ft),
                ..Default::default()
            };
            it.push((sub.clone(), r.clone(), b"hello".to_vec()));
            drop(it);
            fake.note(&sub, &r, false);
        }
        let s = e.round(Some(&fake), false, None);
        assert!(s.downloaded >= 1);
        let (_, got_mtime) = scan::stat(&root.join("sub\\datado.txt")).unwrap();
        assert_eq!(got_mtime, target_ft);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn set_delete_ask_false_wakes_waiting_folders_and_batches_recycle() {
        let (base, e) = setup("askwake");
        let root = base.join("Pasta");
        let all = Rules { new: true, changed: true, del_remote: true, del_local: true, download: true };
        e.folders.lock().unwrap()[0].rules = all;
        let fake = Fake::default();
        let s = e.round(Some(&fake), false, None);
        assert!(s.errors.is_empty() && s.files == 21);

        // Segura 3 exclusões remotas + 3 exclusões locais (Lixeira em lote) no limite de 1 arquivo.
        e.lim_files.store(1, Relaxed);
        e.lim_pct.store(0, Relaxed);
        for i in 0..3 {
            std::fs::remove_file(root.join(format!("sub\\{i}.txt"))).unwrap();
        }
        for i in 10..13 {
            fake.trash(&fake.find(&format!("{i}.txt")).id).unwrap();
        }
        let s = e.round(Some(&fake), false, None);
        assert_eq!((s.held, s.trashed_drive, s.trashed_pc), (1, 0, 0));
        let held = e.waiting(1).expect("pasta deve estar pausada em waiting");
        assert_eq!(held.trash_drive.len(), 3);
        assert_eq!(held.trash_pc.len(), 3);

        // Desligar a pergunta deve drenar `waiting`, incrementar `view_gen`, enfileirar wake e liberar a rodada.
        let gen_before = e.view_gen();
        e.set_delete_ask(false);
        assert!(e.waiting(1).is_none());
        assert!(e.view_gen() > gen_before);
        assert!(e.wake.lock().unwrap().ids.contains(&1));

        let s = e.round(Some(&fake), false, None);
        assert_eq!((s.held, s.trashed_drive, s.trashed_pc), (0, 3, 3), "{s:?}");
        for i in 10..13 {
            assert!(!root.join(format!("sub\\{i}.txt")).exists());
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn simulate_parity_with_plan_ex_across_rules_build_exclusions_and_links() {
        let base = std::env::temp_dir().join(format!("prisma-backup-simpar-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("Pasta");
        std::fs::create_dir_all(root.join("dense")).unwrap();
        std::fs::create_dir_all(root.join("sparse_a")).unwrap();
        std::fs::create_dir_all(root.join("sparse_b")).unwrap();
        std::fs::create_dir_all(root.join("rust_proj\\target\\debug")).unwrap();
        std::fs::create_dir_all(root.join("dotnet_proj\\bin\\Release")).unwrap();
        std::fs::create_dir_all(root.join("docs\\target")).unwrap();
        std::fs::create_dir_all(root.join("web\\node_modules\\pkg")).unwrap();
        std::fs::create_dir_all(base.join("dados")).unwrap();

        std::fs::write(root.join("rust_proj\\Cargo.toml"), "[package]").unwrap();
        std::fs::write(root.join("rust_proj\\target\\debug\\a.exe"), "bin").unwrap();
        std::fs::write(root.join("dotnet_proj\\App.csproj"), "<Project/>").unwrap();
        std::fs::write(root.join("dotnet_proj\\bin\\Release\\a.dll"), "dll").unwrap();
        std::fs::write(root.join("docs\\target\\notes.txt"), "keep").unwrap();
        std::fs::write(root.join("web\\node_modules\\pkg\\x.js"), "dep").unwrap();
        std::fs::write(root.join("dense\\skip.tmp"), "tmp").unwrap();
        std::fs::write(root.join("sparse_a\\one.txt"), "one").unwrap();
        std::fs::write(root.join("sparse_b\\two.txt"), "two").unwrap();
        for i in 0..8 {
            std::fs::write(root.join(format!("dense\\f{i}.txt")), format!("data{i}")).unwrap();
        }

        let mut ix = Index::default();
        for rel in [
            "dense\\f0.txt",
            "dense\\f1.txt",
            "dense\\f2.txt",
            "dense\\f3.txt",
            "dense\\f4.txt",
            "dense\\f5.txt",
            "dense\\f6.txt",
            "dense\\f7.txt",
            "dense\\missing_pc.txt",
            "dense\\skip.tmp",
            "sparse_a\\one.txt",
            "sparse_b\\two.txt",
            "sparse_b\\missing_sparse.txt",
            "rust_proj\\Cargo.toml",
            "rust_proj\\target\\debug\\a.exe",
            "dotnet_proj\\App.csproj",
            "dotnet_proj\\bin\\Release\\a.dll",
            "docs\\target\\notes.txt",
            "web\\node_modules\\pkg\\x.js",
        ] {
            let (sz, mt) = scan::stat_local(&root.join(rel)).unwrap_or((11, 999));
            let mut e = Entry { size: sz, mtime: mt, sha: format!("sha-{rel}"), id: format!("id-{rel}"), ..Default::default() };
            if rel == "dense\\f1.txt" || rel == "sparse_a\\one.txt" {
                e.gone = true;
            } else if rel == "dense\\f2.txt" {
                e.rsha = "remote-updated".into();
                e.rsize = 99;
            } else if rel == "dense\\f3.txt" {
                e.rsha = "conflict".into();
                e.size = sz + 1;
            } else if rel == "dense\\f4.txt" {
                e.mtime = 0;
            }
            ix.files.insert(rel.into(), e);
        }

        let e = Engine::new(base.join("dados"), "Prisma Backup Teste");
        let excl: Vec<String> = DEFAULT_EXCL.iter().map(|s| (*s).to_string()).chain(["\\sparse_b\\two.txt".into()]).collect();
        e.folders.lock().unwrap().push(Folder {
            id: 1,
            root: root.clone(),
            name: "Pasta".into(),
            rules: Rules::default(),
            excl: excl.clone(),
            sched: Schedule::Manual,
            last: 0,
            is_file: false,
            ignore_build: true,
            encrypted: false,
            compress_rules: Vec::new(),
        });
        ix.compact(&e.idx_path(1)).unwrap();

        let legacy_simulate = |ignore_build: bool, rules: Rules| -> Sim {
            let cache = scan::BuildCache::default();
            let matcher = ExclusionMatcher::new(&excl);
            let build_skip = |rel: &str| ignore_build && cache.is_build_file(&root, rel);
            let mut here = Vec::new();
            for rel in ix.files.keys() {
                if matcher.is_excluded(rel) || build_skip(rel) {
                    continue;
                }
                if let Some((size, mtime)) = scan::stat_local(&root.join(rel)) {
                    here.push(scan::Local { rel: rel.clone(), size, mtime });
                }
            }
            plan::plan_ex(&ix, Some(&here), rules, &excl, &build_skip).sim()
        };

        let all = Rules { new: true, changed: true, del_remote: true, del_local: true, download: true };
        for ignore_build in [true, false] {
            e.folders.lock().unwrap()[0].ignore_build = ignore_build;
            for rules in [
                all,
                Rules { del_remote: true, del_local: false, download: false, ..Rules::default() },
                Rules { del_remote: false, del_local: true, download: false, ..Rules::default() },
                Rules { del_remote: false, del_local: false, download: true, ..Rules::default() },
            ] {
                assert_eq!(
                    e.simulate(1, rules).unwrap(),
                    legacy_simulate(ignore_build, rules),
                    "divergência ignore_build={ignore_build} rules={rules:?}"
                );
            }
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Réplica fiel do caminho pré-backup legado do v4.0.0 (`a2f83ae`) para calibração do benchmark.
    mod v4_baseline {
        use super::super::super::index::{wal_path, Entry, Index};
        use super::super::super::plan::{self, Get, Item, Move, Plan, Rules, Send, Status, MANY};
        use super::super::super::scan::{Local, Scan, Skipped};
        use std::cell::RefCell;
        use std::collections::{HashMap, HashSet, VecDeque};
        use std::path::{Path, PathBuf};
        use std::sync::{Condvar, Mutex};
        use windows::core::HSTRING;
        use windows::Win32::Storage::FileSystem::{
            FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW, FindNextFileW,
            FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
            FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_REPARSE_POINT, FIND_FIRST_EX_LARGE_FETCH,
            WIN32_FIND_DATAW,
        };

        const MOUNT_POINT: u32 = 0xA000_0003;
        const SYMLINK: u32 = 0xA000_000C;

        pub fn v4_glob(p: &str, s: &str) -> bool {
            let (p, s): (Vec<char>, Vec<char>) =
                (p.to_lowercase().chars().collect(), s.to_lowercase().chars().collect());
            let (mut i, mut j, mut star, mut mark) = (0usize, 0usize, None::<usize>, 0usize);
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

        pub fn v4_inside(rel: &str, dir: &str) -> bool {
            let (r, d) = (rel.to_lowercase(), dir.to_lowercase());
            r == d || (r.starts_with(&d) && r.as_bytes().get(d.len()) == Some(&b'\\'))
        }

        pub fn v4_excluded(rel: &str, excl: &[String]) -> bool {
            let mut has_segment_rule = false;
            for p in excl {
                if let Some(a) = p.strip_prefix('\\').map(|a| a.trim_end_matches('\\')) {
                    if !a.is_empty() && v4_inside(rel, a) {
                        return true;
                    }
                } else {
                    has_segment_rule = true;
                }
            }
            if !has_segment_rule {
                return false;
            }
            for part in rel.split('\\') {
                for p in excl {
                    if !p.starts_with('\\') && v4_glob(p, part) {
                        return true;
                    }
                }
            }
            false
        }

        fn v4_apply_lines(ix: &mut Index, text: &str, require_newline: bool) {
            for raw in text.split_inclusive('\n') {
                if require_newline && !raw.ends_with('\n') {
                    continue;
                }
                let line = raw.trim_end_matches(['\r', '\n']);
                let f: Vec<&str> = line.split('\t').collect();
                match f.as_slice() {
                    ["f", rel, size, mtime, sha, id, rest @ ..] => {
                        let st = rest.first().copied().unwrap_or_default();
                        let (rsha, rsize) =
                            st.split_once('/').map_or(("", 0), |(s, n)| (s, n.parse().unwrap_or(0)));
                        let e = Entry {
                            size: size.parse().unwrap_or(0),
                            mtime: mtime.parse().unwrap_or(0),
                            sha: sha.to_string(),
                            id: id.to_string(),
                            gone: st == "-",
                            rsha: rsha.into(),
                            rsize,
                            rmtime: 0,
                        };
                        ix.files.insert((*rel).to_string(), e);
                    }
                    ["d", rel, id] => {
                        ix.dirs.insert((*rel).to_string(), (*id).to_string());
                    }
                    ["x", rel] => {
                        ix.files.remove(*rel);
                    }
                    ["r", rel] => {
                        ix.dirs.remove(*rel);
                    }
                    _ => {}
                }
            }
        }

        pub fn v4_index_load(path: &Path) -> Index {
            let mut ix = std::fs::read_to_string(path)
                .map(|t| {
                    let mut parsed = Index::default();
                    v4_apply_lines(&mut parsed, &t, false);
                    parsed
                })
                .unwrap_or_default();
            let wal = wal_path(path);
            if let Ok(wal_bytes) = std::fs::read(&wal) {
                if let Some(end) = wal_bytes.iter().rposition(|&b| b == b'\n') {
                    for raw_line in wal_bytes[..end].split(|&b| b == b'\n') {
                        if let Ok(line) = std::str::from_utf8(raw_line) {
                            let mut single = String::with_capacity(line.len() + 1);
                            single.push_str(line);
                            single.push('\n');
                            v4_apply_lines(&mut ix, &single, true);
                        }
                    }
                }
            }
            ix
        }

        fn v4_long(p: &Path) -> String {
            let s = p.display().to_string();
            if s.starts_with(r"\\?\") {
                s
            } else if let Some(unc) = s.strip_prefix(r"\\") {
                format!(r"\\?\UNC\{unc}")
            } else {
                format!(r"\\?\{s}")
            }
        }

        fn v4_dir_markers(dir: &Path) -> u8 {
            let Ok(rd) = std::fs::read_dir(v4_long(dir)) else { return 0 };
            let mut m = 0u8;
            for e in rd.flatten() {
                if e.file_type().is_ok_and(|t| !t.is_dir()) {
                    m |= plan::marker_flags(&e.file_name().to_string_lossy());
                }
            }
            m
        }

        #[derive(Default)]
        struct V4BuildCache(RefCell<HashMap<PathBuf, u8>>);

        impl V4BuildCache {
            fn markers(&self, dir: &Path) -> u8 {
                let mut map = self.0.borrow_mut();
                if let Some(&m) = map.get(dir) {
                    return m;
                }
                let m = v4_dir_markers(dir);
                map.insert(dir.to_path_buf(), m);
                m
            }

            fn is_build_file(&self, root: &Path, rel: &str) -> bool {
                let parts: Vec<&str> = rel.split('\\').filter(|p| !p.is_empty()).collect();
                if parts.is_empty() {
                    return false;
                }
                let last = parts.len() - 1;
                if plan::is_build_file_name(parts[last]) {
                    return true;
                }
                let mut cur = root.to_path_buf();
                for &part in &parts[..last] {
                    if plan::is_build_dir_name(part) {
                        return true;
                    }
                    if plan::is_maybe_context_build_dir(part)
                        && plan::is_context_build_dir(part, self.markers(&cur))
                    {
                        return true;
                    }
                    cur.push(part);
                }
                false
            }
        }

        struct V4RawEntry {
            name: String,
            is_dir: bool,
            size: u64,
            mtime: u64,
        }

        fn v4_read_dir_entries(
            root: &Path,
            dir: &str,
            ignore_build: bool,
            skipped: &mut Skipped,
        ) -> Option<(Vec<V4RawEntry>, u8)> {
            let pat = HSTRING::from(v4_long(&root.join(dir).join("*")));
            let mut d = WIN32_FIND_DATAW::default();
            let h = unsafe {
                FindFirstFileExW(
                    &pat,
                    FindExInfoBasic,
                    &mut d as *mut _ as *mut _,
                    FindExSearchNameMatch,
                    None,
                    FIND_FIRST_EX_LARGE_FETCH,
                )
            }
            .ok()?;
            let mut entries = Vec::new();
            let mut markers = 0u8;
            loop {
                let len = d.cFileName.iter().position(|&c| c == 0).unwrap_or(d.cFileName.len());
                let name = String::from_utf16_lossy(&d.cFileName[..len]);
                let attr = d.dwFileAttributes;
                let is_dir = attr & FILE_ATTRIBUTE_DIRECTORY.0 != 0;
                let link = attr & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
                    && matches!(d.dwReserved0, MOUNT_POINT | SYMLINK);
                let online = !is_dir
                    && attr & (FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0 | FILE_ATTRIBUTE_RECALL_ON_OPEN.0) != 0;
                if name != "." && name != ".." {
                    if link {
                        skipped.links += 1;
                    } else if online {
                        skipped.online += 1;
                    } else {
                        if ignore_build && !is_dir {
                            markers |= plan::marker_flags(&name);
                        }
                        let size = (d.nFileSizeHigh as u64) << 32 | d.nFileSizeLow as u64;
                        let mtime =
                            (d.ftLastWriteTime.dwHighDateTime as u64) << 32 | d.ftLastWriteTime.dwLowDateTime as u64;
                        entries.push(V4RawEntry { name, is_dir, size, mtime });
                    }
                }
                if unsafe { FindNextFileW(h, &mut d) }.is_err() {
                    break;
                }
            }
            unsafe {
                let _ = FindClose(h);
            }
            Some((entries, markers))
        }

        pub fn v4_scan_parallel(root: &Path, excl: &[String]) -> Option<Scan> {
            if !root.is_dir() {
                return None;
            }
            let ignore_build = true;
            let mut root_skipped = Skipped::default();
            let (entries, markers) = v4_read_dir_entries(root, "", ignore_build, &mut root_skipped)?;
            let mut root_files = Vec::new();
            let mut subdirs = VecDeque::new();
            for e in entries {
                let rel = e.name.clone();
                let build = if e.is_dir {
                    plan::is_build_dir_name(&e.name) || plan::is_context_build_dir(&e.name, markers)
                } else {
                    plan::is_build_file_name(&e.name)
                };
                if build || v4_excluded(&rel, excl) {
                    root_skipped.excluded += 1;
                } else if e.is_dir {
                    subdirs.push_back(rel);
                } else {
                    root_files.push(Local { rel, size: e.size, mtime: e.mtime });
                }
            }
            if subdirs.len() <= 1 {
                while let Some(dir) = subdirs.pop_front() {
                    let Some((entries, markers)) = v4_read_dir_entries(root, &dir, ignore_build, &mut root_skipped) else {
                        root_skipped.inaccessible += 1;
                        continue;
                    };
                    for e in entries {
                        let rel = format!("{dir}\\{}", e.name);
                        let build = if e.is_dir {
                            plan::is_build_dir_name(&e.name) || plan::is_context_build_dir(&e.name, markers)
                        } else {
                            plan::is_build_file_name(&e.name)
                        };
                        if build || v4_excluded(&rel, excl) {
                            root_skipped.excluded += 1;
                        } else if e.is_dir {
                            subdirs.push_back(rel);
                        } else {
                            root_files.push(Local { rel, size: e.size, mtime: e.mtime });
                        }
                    }
                }
                root_files.sort_by(|a, b| a.rel.cmp(&b.rel));
                return Some(Scan { files: root_files, skipped: root_skipped });
            }

            let workers = subdirs.len().min(4);
            let state = (Mutex::new((subdirs, 0usize)), Condvar::new());
            let merged: Mutex<(Vec<Local>, Skipped)> = Mutex::new((root_files, root_skipped));
            std::thread::scope(|s| {
                for _ in 0..workers {
                    s.spawn(|| {
                        let mut local_files = Vec::new();
                        let mut local_skipped = Skipped::default();
                        loop {
                            let dir = {
                                let mut g = state.0.lock().unwrap_or_else(|e| e.into_inner());
                                loop {
                                    if let Some(d) = g.0.pop_front() {
                                        g.1 += 1;
                                        break Some(d);
                                    }
                                    if g.1 == 0 {
                                        break None;
                                    }
                                    g = state.1.wait(g).unwrap_or_else(|e| e.into_inner());
                                }
                            };
                            let Some(dir) = dir else { break };
                            let mut discovered = Vec::new();
                            match v4_read_dir_entries(root, &dir, ignore_build, &mut local_skipped) {
                                None => local_skipped.inaccessible += 1,
                                Some((entries, markers)) => {
                                    for e in entries {
                                        let rel = format!("{dir}\\{}", e.name);
                                        let build = if e.is_dir {
                                            plan::is_build_dir_name(&e.name)
                                                || plan::is_context_build_dir(&e.name, markers)
                                        } else {
                                            plan::is_build_file_name(&e.name)
                                        };
                                        if build || v4_excluded(&rel, excl) {
                                            local_skipped.excluded += 1;
                                        } else if e.is_dir {
                                            discovered.push(rel);
                                        } else {
                                            local_files.push(Local { rel, size: e.size, mtime: e.mtime });
                                        }
                                    }
                                }
                            }
                            let mut g = state.0.lock().unwrap_or_else(|e| e.into_inner());
                            g.1 = g.1.saturating_sub(1);
                            let pushed = !discovered.is_empty();
                            g.0.extend(discovered);
                            if pushed || (g.0.is_empty() && g.1 == 0) {
                                state.1.notify_all();
                            }
                        }
                        let mut m = merged.lock().unwrap_or_else(|e| e.into_inner());
                        m.0.extend(local_files);
                        m.1.links += local_skipped.links;
                        m.1.online += local_skipped.online;
                        m.1.excluded += local_skipped.excluded;
                        m.1.inaccessible += local_skipped.inaccessible;
                    });
                }
            });
            let (mut files, skipped) = merged.into_inner().unwrap_or_else(|e| e.into_inner());
            files.sort_by(|a, b| a.rel.cmp(&b.rel));
            Some(Scan { files, skipped })
        }

        fn v4_plan_ex(
            ix: &Index,
            disk: Option<&[Local]>,
            rules: Rules,
            excl: &[String],
            extra_skip: &dyn Fn(&str) -> bool,
        ) -> Plan {
            let mut p = Plan::default();
            let known: Vec<(&String, &Entry)> =
                ix.files.iter().filter(|(r, _)| !v4_excluded(r, excl) && !extra_skip(r)).collect();
            let missing = disk.is_none();
            let disk: Vec<&Local> = disk
                .map(|d| d.iter().filter(|l| !v4_excluded(&l.rel, excl) && !extra_skip(&l.rel)).collect())
                .unwrap_or_default();
            let count = known.len();
            p.absent = missing || disk.is_empty() && count >= MANY;
            if p.absent {
                p.items = known
                    .iter()
                    .filter(|(_, e)| !e.gone)
                    .map(|(r, e)| Item { rel: (*r).clone(), size: e.size, status: Status::RemoteOnly })
                    .collect();
                return p;
            }
            let drive_gone = count >= MANY && known.iter().all(|(_, e)| e.gone);
            let here: HashSet<&str> = disk.iter().map(|l| l.rel.as_str()).collect();
            let mut vanished: HashMap<u64, Vec<String>> = HashMap::new();
            for &(r, e) in known.iter().filter(|(r, _)| !here.contains(r.as_str())) {
                if !e.gone && e.rsha.is_empty() && !e.sha.is_empty() && e.mtime != 0 && e.size > 0 {
                    vanished.entry(e.size).or_default().push(r.clone());
                }
            }
            for l in &disk {
                let mut status = Status::Pending;
                let new = Send { rel: l.rel.clone(), size: l.size, mtime: l.mtime, id: None, check: false };
                match ix.files.get(&l.rel) {
                    None if rules.new => {
                        if let Some(from) = vanished.get(&l.size) {
                            p.moves.push(Move {
                                rel: l.rel.clone(),
                                size: l.size,
                                mtime: l.mtime,
                                from: from.clone(),
                            });
                        }
                        p.sends.push(new);
                    }
                    None => status = Status::LocalOnly,
                    Some(e) => {
                        let same = e.size == l.size && e.mtime == l.mtime;
                        if e.gone {
                            if same && rules.del_local && !drive_gone {
                                p.trash_pc.push(l.rel.clone());
                            } else if rules.new {
                                p.sends.push(new);
                            } else {
                                status = Status::LocalOnly;
                            }
                        } else if !e.rsha.is_empty() {
                            if same && rules.download {
                                p.gets.push(Get {
                                    rel: l.rel.clone(),
                                    size: e.rsize,
                                    id: e.id.clone(),
                                    sha: e.rsha.clone(),
                                    rmtime: e.rmtime,
                                });
                            } else if !same && rules.changed && rules.new {
                                p.conflicts.push(l.rel.clone());
                            } else {
                                status = Status::Both;
                            }
                        } else if same || !rules.changed {
                            status = Status::Both;
                        } else {
                            p.sends.push(Send {
                                id: Some(e.id.clone()),
                                check: e.size == l.size && !e.sha.is_empty(),
                                ..new
                            });
                        }
                    }
                }
                p.items.push(Item { rel: l.rel.clone(), size: l.size, status });
            }
            for &(r, e) in known.iter().filter(|(r, _)| !here.contains(r.as_str())) {
                let mut status = Status::Pending;
                if e.gone {
                    p.forget.push(r.clone());
                    continue;
                } else if e.sha.is_empty() {
                    status = Status::RemoteOnly;
                } else if rules.del_remote && e.rsha.is_empty() && e.mtime != 0 {
                    p.trash_drive.push(r.clone());
                } else if rules.download {
                    let (size, sha) = if e.rsha.is_empty() { (e.size, &e.sha) } else { (e.rsize, &e.rsha) };
                    p.gets.push(Get {
                        rel: r.clone(),
                        size,
                        id: e.id.clone(),
                        sha: sha.clone(),
                        rmtime: e.rmtime,
                    });
                } else {
                    status = Status::RemoteOnly;
                }
                p.items.push(Item { rel: r.clone(), size: e.size, status });
            }
            p
        }

        pub fn plan_and_prepare(
            root: &Path,
            idx_path: &Path,
            rules: Rules,
            excl: &[String],
        ) -> (usize, usize, usize) {
            let base_ix = v4_index_load(idx_path);
            let base_disk = v4_scan_parallel(root, excl).unwrap().files;
            let mut base_items_len = 0usize;
            for _ in 0..4 {
                let cold = V4BuildCache::default();
                let p = v4_plan_ex(&base_ix, Some(&base_disk), rules, excl, &|rel| cold.is_build_file(root, rel));
                base_items_len = p.items.len();
            }
            let cold_prep = V4BuildCache::default();
            let base_total = base_ix
                .files
                .keys()
                .filter(|r| !v4_excluded(r, excl) && !cold_prep.is_build_file(root, r))
                .count();
            (base_disk.len(), base_items_len, base_total)
        }
    }

    /// Benchmark automatizado de pré-backup (scan + Index::load + 4x replan + prepare total) e
    /// simulação (`Engine::simulate`) sobre árvore real de 20.000+ arquivos (subpasta única de topo +
    /// 200 subpastas), comparando a arquitetura legada contra a otimizada e validando paridade exata.
    #[test]
    fn bench_prebackup_scan_plan_and_simulate_20k_files() {
        let base = std::env::temp_dir().join(format!("prisma-backup-bench20k-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("Pasta");
        std::fs::create_dir_all(base.join("dados")).unwrap();

        // 200 pastas x 100 arquivos = 20.000 arquivos sob UMA única subpasta de topo (`workspace`),
        // mais pastas de build (`target`, `node_modules`) e 200 arquivos `*.tmp` excluídos.
        const DIRS: usize = 200;
        const PER_DIR: usize = 100;
        let next = AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| loop {
                    let d = next.fetch_add(1, Relaxed);
                    if d >= DIRS {
                        break;
                    }
                    let dir = root.join(format!("workspace\\pkg_{d:03}"));
                    std::fs::create_dir_all(&dir).unwrap();
                    for f in 0..PER_DIR {
                        let _ = std::fs::File::create(dir.join(format!("f_{f:02}.txt")));
                    }
                    let _ = std::fs::File::create(dir.join("temp.tmp"));
                });
            }
        });
        std::fs::create_dir_all(root.join("workspace\\pkg_000\\target\\debug")).unwrap();
        std::fs::write(root.join("workspace\\pkg_000\\Cargo.toml"), "[package]").unwrap();
        for j in 0..20 {
            let _ = std::fs::File::create(root.join(format!("workspace\\pkg_000\\target\\debug\\obj_{j}.pdb")));
        }
        std::fs::create_dir_all(root.join("workspace\\pkg_001\\node_modules\\dep")).unwrap();
        let _ = std::fs::File::create(root.join("workspace\\pkg_001\\node_modules\\dep\\index.js"));

        let excl: Vec<String> = DEFAULT_EXCL.iter().map(|s| (*s).to_string()).collect();
        let rules = Rules { new: true, changed: true, del_remote: true, del_local: true, download: true };
        let e = Engine::new(base.join("dados"), "Prisma Backup Bench");
        let folder = Folder {
            id: 1,
            root: root.clone(),
            name: "Pasta".into(),
            rules,
            excl: excl.clone(),
            sched: Schedule::Manual,
            last: 0,
            is_file: false,
            ignore_build: true,
            encrypted: false,
            compress_rules: Vec::new(),
        };
        e.folders.lock().unwrap().push(folder.clone());

        // Monta índice realista com os 20.001 arquivos + 50 apagados no PC + 20 apagados no Drive.
        let initial_work = e.load(folder.clone());
        let initial_disk = initial_work.disk.as_ref().unwrap();
        assert_eq!(initial_disk.len(), DIRS * PER_DIR + 1); // + Cargo.toml
        let mut ix = Index::default();
        for (i, l) in initial_disk.iter().enumerate() {
            let mut ent = Entry {
                size: l.size,
                mtime: l.mtime,
                sha: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".into(),
                id: format!("id{i}"),
                ..Default::default()
            };
            if i < 20 {
                ent.gone = true;
            }
            ix.files.insert(l.rel.clone(), ent);
        }
        for k in 0..50 {
            ix.files.insert(
                format!("workspace\\pkg_{:03}\\deleted_{k}.txt", k % DIRS),
                Entry {
                    size: 42,
                    mtime: 123_456,
                    sha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
                    id: format!("del{k}"),
                    ..Default::default()
                },
            );
        }
        ix.compact(&e.idx_path(1)).unwrap();

        // --- Benchmark 1: Pre-backup (load + 4x replan + prepare total count) ---
        // Aquecimento justo do cache do sistema de arquivos.
        let _ = e.load(folder.clone());

        // Baseline legado fiel ao v4.0.0 (`a2f83ae`): `Index::load` sequencial (`split('\t').collect()` +
        // `BTreeMap::insert`), `scan_parallel` de 1 subpasta (1 thread `FindFirstFileExW` + `PathBuf`/`HSTRING`/
        // `String::from_utf16_lossy` + `v4_excluded`), 4x `plan_ex` com `V4BuildCache` frio e `v4_excluded`
        // (`to_lowercase().chars().collect::<Vec<_>>()`), mais laço `prepare` com `v4_excluded` + `V4BuildCache` frio.
        let t_base1 = Instant::now();
        let (base_disk_len, base_items_len, base_total) =
            v4_baseline::plan_and_prepare(&root, &e.idx_path(1), rules, &excl);
        let base1_ms = t_base1.elapsed().as_secs_f64() * 1000.0;

        // Otimizado: Engine::load (Index::load || scan_parallel_with_matcher multi-profundidade + BuildCache aquecido)
        // + 4x Engine::replan (plan_prescanned) + prepare total com w.matcher + w.build_cache.
        let t_opt1 = Instant::now();
        let opt_w = e.load(folder.clone());
        let mut opt_items_len = 0usize;
        for _ in 0..4 {
            let p = e.replan(&opt_w);
            opt_items_len = p.items.len();
        }
        let opt_total = opt_w
            .ix
            .lock()
            .unwrap()
            .files
            .keys()
            .filter(|r| !opt_w.matcher.is_excluded(r) && !opt_w.build_cache.is_build_file(&opt_w.f.root, r))
            .count();
        let opt1_ms = t_opt1.elapsed().as_secs_f64() * 1000.0;

        assert_eq!(opt_w.disk.as_ref().unwrap().len(), base_disk_len);
        assert_eq!(opt_items_len, base_items_len);
        assert_eq!(opt_total, base_total);
        let speedup1 = base1_ms / opt1_ms.max(0.001);
        let files_per_sec1 = (base_disk_len as f64) / (opt1_ms / 1000.0).max(0.0001);
        eprintln!(
            "[BENCH-PREBACKUP 20k] baseline={base1_ms:.2}ms optimized={opt1_ms:.2}ms speedup={speedup1:.2}x throughput={files_per_sec1:.0} files/s"
        );

        // --- Benchmark 2: Engine::simulate em 20.051 entradas indexadas ---
        let t_base2 = Instant::now();
        let sim_ix = Index::load(&e.idx_path(1));
        let sim_cache = scan::BuildCache::default();
        let sim_matcher = ExclusionMatcher::new(&excl);
        let sim_build_skip = |rel: &str| sim_cache.is_build_file(&root, rel);
        let mut here = Vec::new();
        for rel in sim_ix.files.keys() {
            if sim_matcher.is_excluded(rel) || sim_build_skip(rel) {
                continue;
            }
            if let Some((size, mtime)) = scan::stat_local(&root.join(rel)) {
                here.push(scan::Local { rel: rel.clone(), size, mtime });
            }
        }
        let base_sim = plan::plan_ex(&sim_ix, Some(&here), rules, &excl, &sim_build_skip).sim();
        let base2_ms = t_base2.elapsed().as_secs_f64() * 1000.0;

        let t_opt2 = Instant::now();
        let opt_sim = e.simulate(1, rules).unwrap();
        let opt2_ms = t_opt2.elapsed().as_secs_f64() * 1000.0;

        assert_eq!(opt_sim, base_sim);
        assert_eq!(opt_sim.trash_drive.len(), 50);
        assert_eq!(opt_sim.trash_pc.len(), 20);
        let speedup2 = base2_ms / opt2_ms.max(0.001);
        let entries_per_sec2 = (sim_ix.files.len() as f64) / (opt2_ms / 1000.0).max(0.0001);
        eprintln!(
            "[BENCH-SIMULATE 20k] baseline={base2_ms:.2}ms optimized={opt2_ms:.2}ms speedup={speedup2:.2}x throughput={entries_per_sec2:.0} entries/s"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn granular_tar_lz4_persistence_merkle_replace_dated_and_encrypted_restore() {
        use super::compress::{CompressRule, CompressUpdateMode, CompressedUnitsStore};

        let base = std::env::temp_dir().join(format!(
            "prisma-backup-lz4-e2e-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("MeuProjeto");
        std::fs::create_dir_all(root.join("Fotos\\Viagem")).unwrap();
        std::fs::create_dir_all(root.join("Logs")).unwrap();
        std::fs::write(root.join("solto.txt"), b"arquivo solto normal").unwrap();
        std::fs::write(root.join("Fotos\\a.txt"), b"foto meta A".repeat(80)).unwrap();
        std::fs::write(root.join("Fotos\\Viagem\\b.txt"), b"foto meta B".repeat(80)).unwrap();
        std::fs::write(root.join("Logs\\app.log"), b"log line 1\n".repeat(120)).unwrap();
        std::fs::write(root.join("dados.db"), b"sqlite-mock-payload-v1".repeat(60)).unwrap();

        let e = Engine::new(base.join("dados"), "Prisma Backup Teste");
        let rules = vec![
            CompressRule {
                rel: "Fotos".into(),
                mode: CompressUpdateMode::ReplaceLatest,
            },
            // Regra redundante filha sob Fotos: deve ser absorvida pela ancestral `Fotos`.
            CompressRule {
                rel: r"Fotos\Viagem".into(),
                mode: CompressUpdateMode::DatedHistory { keep_last: 2 },
            },
            CompressRule {
                rel: "Logs".into(),
                mode: CompressUpdateMode::DatedHistory { keep_last: 2 },
            },
            CompressRule {
                rel: "dados.db".into(),
                mode: CompressUpdateMode::ReplaceLatest,
            },
        ];
        *e.folders.lock().unwrap() = vec![Folder {
            id: 1,
            root: root.clone(),
            name: "MeuProjeto".into(),
            rules: Rules::default(),
            excl: vec![],
            sched: Schedule::Manual,
            last: 0,
            is_file: false,
            ignore_build: true,
            encrypted: false,
            compress_rules: rules.clone(),
        }];

        // 1) Persistência em `folders.tsv` (rest[2] JSON) + retrocompatibilidade com 8/9/10 colunas.
        e.save_folders();
        let e_reloaded = Engine::new(base.join("dados"), "Prisma Backup Teste");
        e_reloaded.load_folders();
        let loaded_rules = &e_reloaded.folders.lock().unwrap()[0].compress_rules;
        assert_eq!(loaded_rules.len(), 4);
        assert!(loaded_rules.iter().any(|r| r.rel == "Fotos" && r.mode == CompressUpdateMode::ReplaceLatest));
        assert!(loaded_rules.iter().any(|r| r.rel == "Logs" && r.mode == CompressUpdateMode::DatedHistory { keep_last: 2 }));

        // 2) Rodada 1: `solto.txt` sobe solto; `Fotos`, `Logs` e `dados.db` sobem como `.tar.lz4` (3 unidades).
        let fake = Fake::default();
        let s1 = e.round(Some(&fake), false, None);
        assert!(s1.errors.is_empty(), "errors: {:?}", s1.errors);
        assert_eq!(s1.files, 4, "1 loose + 3 compressed units expected: {s1:?}");

        let remote_names: Vec<String> = fake
            .items
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, r, _)| !r.dir)
            .map(|(_, r, _)| r.name.clone())
            .collect();
        assert!(remote_names.iter().any(|n| n == "solto.txt"));
        assert!(remote_names.iter().any(|n| n == "Fotos.tar.lz4"));
        assert!(remote_names.iter().any(|n| n == "dados.db.tar.lz4"));
        assert!(remote_names.iter().any(|n| n.starts_with("Logs_") && n.ends_with(".tar.lz4")));
        // Arquivos internos de unidades compactadas NÃO podem subir soltos!
        assert!(!remote_names.iter().any(|n| n == "a.txt" || n == "b.txt" || n == "app.log" || n == "dados.db"));

        let store1 = CompressedUnitsStore::load(&e.idx_path(1));
        let fotos_id_v1 = store1.get_ci("Fotos").unwrap().latest_drive_id.clone();
        let logs_id_v1 = store1.get_ci("Logs").unwrap().latest_drive_id.clone();

        // 3) Rodada 2 sem mudanças: 0 envios (Merkle zero-read skip)!
        let s2 = e.round(Some(&fake), false, None);
        assert!(s2.errors.is_empty());
        assert_eq!(s2.files, 0, "unchanged units must upload 0 files: {s2:?}");

        // 4) Altera `Fotos\a.txt` -> `ReplaceLatest` atualiza o MESMO Drive fileId in-place!
        std::fs::write(root.join("Fotos\\a.txt"), b"foto meta A - revisao 2".repeat(90)).unwrap();
        let s3 = e.round(Some(&fake), false, None);
        assert!(s3.errors.is_empty());
        assert_eq!(s3.files, 1);
        let store3 = CompressedUnitsStore::load(&e.idx_path(1));
        assert_eq!(store3.get_ci("Fotos").unwrap().latest_drive_id, fotos_id_v1);

        // 5) Altera `Logs\app.log` 2x seguidas -> `DatedHistory { keep_last: 2 }` cria v2 e v3 e manda v1 para a lixeira!
        std::fs::write(root.join("Logs\\app.log"), b"log line 2\n".repeat(130)).unwrap();
        let s4 = e.round(Some(&fake), false, None);
        assert_eq!(s4.files, 1);
        assert_eq!(s4.trashed_drive, 0);

        std::fs::write(root.join("Logs\\app.log"), b"log line 3\n".repeat(140)).unwrap();
        let s5 = e.round(Some(&fake), false, None);
        assert_eq!(s5.files, 1);
        assert_eq!(s5.trashed_drive, 1, "oldest excess dated archive must be trashed after upload");
        let store5 = CompressedUnitsStore::load(&e.idx_path(1));
        let logs_st = store5.get_ci("Logs").unwrap();
        assert_eq!(logs_st.history.len(), 2);
        assert!(!logs_st.history.iter().any(|h| h.drive_id == logs_id_v1));

        // 6) Restauração de unidade compactada + auditoria de integridade.
        let restore_dir = base.join("Restaurado");
        let out = e
            .restore_compressed_unit_with(&fake, 1, "Fotos", &restore_dir, None)
            .unwrap();
        assert_eq!(out.extracted_root, restore_dir.join("Fotos"));
        assert_eq!(
            std::fs::read(restore_dir.join("Fotos\\a.txt")).unwrap(),
            b"foto meta A - revisao 2".repeat(90)
        );
        assert_eq!(
            std::fs::read(restore_dir.join("Fotos\\Viagem\\b.txt")).unwrap(),
            b"foto meta B".repeat(80)
        );

        let audit = e.audit_integrity_with(&fake, 1);
        assert!(audit.error.is_none());
        assert!(audit.missing.is_empty());
        assert!(audit.mismatched.is_empty());
        assert_eq!(audit.verified, 4);

        // 7) Round-trip cifrado AES-256-GCM (`folder.encrypted = true`) + restauração de snapshot temporal!
        let enc_key = [0x5Au8; 32];
        *e.test_vault_key.lock().unwrap() = Some(enc_key);
        e.folders.lock().unwrap()[0].encrypted = true;
        let s6 = e.round(Some(&fake), false, None);
        assert!(s6.errors.is_empty(), "encrypted round errors: {:?}", s6.errors);
        let store6 = CompressedUnitsStore::load(&e.idx_path(1));
        assert!(store6.get_ci("Fotos").unwrap().encrypted);

        // Confirma que o blob armazenado no Drive começa com cabeçalho E2EE `PRISMAE1`!
        let enc_fotos_id = store6.get_ci("Fotos").unwrap().latest_drive_id.clone();
        let raw_blob = fake
            .items
            .lock()
            .unwrap()
            .iter()
            .find(|(_, r, _)| r.id == enc_fotos_id)
            .unwrap()
            .2
            .clone();
        assert_eq!(&raw_blob[..8], &crypto::MAGIC);

        let restore_enc = base.join("RestauradoEnc");
        let out_enc = e
            .restore_compressed_unit_with(&fake, 1, "Fotos", &restore_enc, Some(&enc_key))
            .unwrap();
        assert_eq!(out_enc.files, 2);
        assert_eq!(
            std::fs::read(restore_enc.join("Fotos\\a.txt")).unwrap(),
            b"foto meta A - revisao 2".repeat(90)
        );

        // Restaura pelo snapshot temporal: deve descriptografar e descompactar automaticamente!
        let snaps = snapshots::list_snapshots(&e.dir, 1);
        assert!(!snaps.is_empty());
        let snap_restore = base.join("SnapRestore");
        let snap_sum = snapshots::restore_snapshot_to(&fake, &snaps[0].path, &snap_restore, Some(&enc_key)).unwrap();
        assert!(snap_sum.errors.is_empty(), "snap errors: {:?}", snap_sum.errors);
        assert!(snap_restore.join("Fotos\\a.txt").exists());
        assert!(snap_restore.join("solto.txt").exists());

        // 8) Auto-restauração de pasta vazia (sem loop `(2)`), Unicode `Ação`/`AÇÃO`, `simulate`, e poda de regras removidas.
        assert_eq!(Engine::rel_inside_unit("Ação", r"AÇÃO\rel.txt"), "rel.txt");
        // `İ` (U+0130, 2 bytes UTF-8) expande para 3 bytes em `to_lowercase()` e não equivale a `i` no NTFS.
        assert_eq!(Engine::rel_inside_unit("İ", "İ\\doc.txt"), "doc.txt");
        assert_eq!(Engine::rel_inside_unit("İ", "i\\doc.txt"), "i/doc.txt");

        // Esvazia `root\Fotos` mantendo a pasta vazia no disco, liga `download` e roda 2x:
        // rodada 1 restaura direto dentro de `root\Fotos` (sem `Fotos (2)`), rodada 2 faz 0 downloads!
        std::fs::remove_dir_all(root.join("Fotos")).unwrap();
        std::fs::create_dir_all(root.join("Fotos")).unwrap();
        e.folders.lock().unwrap()[0].rules.download = true;
        let s_auto1 = e.round(Some(&fake), false, None);
        assert!(s_auto1.errors.is_empty(), "auto-restore errors: {:?}", s_auto1.errors);
        assert_eq!(s_auto1.downloaded, 1);
        assert!(root.join("Fotos\\a.txt").exists());
        assert!(!root.join("Fotos (2)").exists());
        let s_auto2 = e.round(Some(&fake), false, None);
        assert_eq!(s_auto2.downloaded, 0, "second round after auto-restore must not loop");

        // `simulate()` ignora arquivos cobertos por `compress_rules` e não reporta deleção falsa.
        let del_rules = Rules { del_remote: true, ..Rules::default() };
        let sim = e.simulate(1, del_rules).unwrap();
        assert!(!sim.trash_drive.iter().any(|r| r.starts_with("Fotos\\")));

        // Remover a regra `Logs` poda `Logs` de `.lz4units.json` e da auditoria.
        e.folders.lock().unwrap()[0].compress_rules.retain(|r| r.rel != "Logs");
        let active_now = compress::active_compress_units(&e.folders.lock().unwrap()[0].compress_rules);
        e.prune_inactive_units(1, &active_now);
        let store_pruned = CompressedUnitsStore::load(&e.idx_path(1));
        assert!(store_pruned.get_ci("Logs").is_none());

        let _ = std::fs::remove_dir_all(&base);
    }
}

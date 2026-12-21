//! Espaço em disco: pastas, tipos de arquivo, mapa visual, limpeza segura e duplicados.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use super::*;
use crate::sys::cleaner::{self, CleanCategory, CleanProgress, CleanReport, DupProgress, DuplicateGroup};
use crate::sys::mft::{self, Scan};

const DUP_MIN_SIZES: [u64; 3] = [1 << 20, 10 << 20, 100 << 20];
const DUP_MIN_LABELS: [&str; 3] = ["≥ 1 MB", "≥ 10 MB", "≥ 100 MB"];

struct AnalyzeUi {
    /// 0: Espaço em disco, 1: Limpeza, 2: Duplicados.
    mode: usize,
    /// Filtro local instantâneo para a lista atual.
    filter: String,
    /// Cache de lista filtrada por `(scan.version, cur, tab, filter_low, type_ext)`.
    list_key: (u32, u32, u8, String, Option<String>),
    kids: Vec<u32>,
    /// Cache de caminhos/badges das linhas visíveis por `(scan.version, tab)` — zero `s.path(k)` por quadro.
    path_key: (u32, u8),
    row_meta: HashMap<u32, (String, String, bool)>,
    /// Cache do caminho atual e breadcrumb por `(scan.version, cur)`.
    cur_key: (u32, u32),
    cur_path: String,
    breadcrumbs: Vec<(u32, String)>,
    /// Itens pendentes de envio em lote para a Lixeira (Maiores arquivos / Duplicados).
    pending_recycle: Option<(u32, Vec<(u32, String, u64)>)>,
    /// Limpeza segura categorizada.
    clean_cats: Vec<CleanCategory>,
    clean_scanned: bool,
    /// 0: parado, 1: analisando, 2: limpando.
    clean_busy: u8,
    clean_prog: Arc<CleanProgress>,
    clean_scan_out: Arc<Mutex<Option<Vec<CleanCategory>>>>,
    clean_run_out: Arc<Mutex<Option<CleanReport>>>,
    clean_last: Option<CleanReport>,
    /// Localizador de duplicados em 3 etapas.
    dup_min_idx: usize,
    dup_scan_ver: u32,
    dup_groups: Arc<Vec<DuplicateGroup>>,
    dup_picked: HashSet<u32>,
    dup_prog: Arc<DupProgress>,
    dup_out: Arc<Mutex<Option<(u32, Vec<DuplicateGroup>)>>>,
    dup_searched: bool,
}

impl Default for AnalyzeUi {
    fn default() -> Self {
        Self {
            mode: 0,
            filter: String::new(),
            list_key: (0, 0, u8::MAX, String::new(), None),
            kids: Vec::new(),
            path_key: (0, u8::MAX),
            row_meta: HashMap::new(),
            cur_key: (0, u32::MAX),
            cur_path: String::new(),
            breadcrumbs: Vec::new(),
            pending_recycle: None,
            clean_cats: Vec::new(),
            clean_scanned: false,
            clean_busy: 0,
            clean_prog: Arc::new(CleanProgress::default()),
            clean_scan_out: Arc::new(Mutex::new(None)),
            clean_run_out: Arc::new(Mutex::new(None)),
            clean_last: None,
            dup_min_idx: 0,
            dup_scan_ver: 0,
            dup_groups: Arc::new(Vec::new()),
            dup_picked: HashSet::new(),
            dup_prog: Arc::new(DupProgress::default()),
            dup_out: Arc::new(Mutex::new(None)),
            dup_searched: false,
        }
    }
}

thread_local! {
    static ST: RefCell<AnalyzeUi> = RefCell::new(AnalyzeUi::default());
}

fn alloc_differs(size: u64, alloc: u64) -> bool {
    size > 0 && alloc != size && (alloc == 0 || size.abs_diff(alloc) > (size / 20).max(65_536))
}

#[derive(Default)]
pub struct DeleteShared {
    pub running: AtomicBool,
    pub done: AtomicUsize,
    pub total: AtomicUsize,
    pub recycle: AtomicBool,
    pub result: Mutex<Option<DeleteDone>>,
    pub pending_fails: Mutex<Vec<String>>,
}

pub struct DeleteDone {
    pub recycle: bool,
    pub scan_version: u32,
    pub removed_ids: Vec<u32>,
    pub freed: u64,
    pub logs: Vec<String>,
    pub fails: Vec<String>,
}

fn post_analyze_wake(hub: isize, progress_only: bool) {
    if hub != 0 {
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                Some(windows::Win32::Foundation::HWND(hub as *mut _)),
                crate::app::WM_ANALYZE_DONE,
                windows::Win32::Foundation::WPARAM(usize::from(progress_only)),
                windows::Win32::Foundation::LPARAM(0),
            );
        }
    }
}

fn run_delete_sync(
    items: Vec<(u32, String, u64)>,
    recycle: bool,
    scan_version: u32,
    shared: &DeleteShared,
    hub: isize,
    deleter: &dyn Fn(&str, bool) -> Result<(), String>,
) {
    let mut removed_ids = Vec::with_capacity(items.len());
    let mut logs = Vec::new();
    let mut fails = Vec::new();
    let mut freed = 0u64;
    let total = items.len();
    for (id, path, size) in items {
        match deleter(&path, recycle) {
            Ok(()) => {
                freed += size;
                removed_ids.push(id);
                logs.push(if recycle { format!("apagou para a Lixeira {path}") } else { format!("apagou para sempre {path}") });
            }
            Err(e) => {
                fails.push(if recycle { path } else { format!("{path}: {e}") });
            }
        }
        let n = shared.done.fetch_add(1, Ordering::Relaxed) + 1;
        if n == total || n % 16 == 0 {
            post_analyze_wake(hub, true);
        }
    }
    *shared.result.lock().unwrap_or_else(|e| e.into_inner()) = Some(DeleteDone {
        recycle,
        scan_version,
        removed_ids,
        freed,
        logs,
        fails,
    });
    shared.running.store(false, Ordering::Release);
    post_analyze_wake(hub, false);
}

fn start_delete_with(
    items: Vec<(u32, String, u64)>,
    recycle: bool,
    scan_version: u32,
    shared: Arc<DeleteShared>,
    hub: isize,
    deleter: impl Fn(&str, bool) -> Result<(), String> + Send + Sync + 'static,
) -> bool {
    if items.is_empty() || shared.running.swap(true, Ordering::AcqRel) {
        return false;
    }
    shared.done.store(0, Ordering::Relaxed);
    shared.total.store(items.len(), Ordering::Relaxed);
    shared.recycle.store(recycle, Ordering::Relaxed);
    let slot = shared.clone();
    if std::thread::Builder::new()
        .name("analisar-apagar".into())
        .spawn(move || {
            run_delete_sync(items, recycle, scan_version, &slot, hub, &deleter);
        })
        .is_err()
    {
        shared.running.store(false, Ordering::Release);
        return false;
    }
    true
}

fn os_delete(path: &str, recycle: bool) -> Result<(), String> {
    let blocked = if recycle { mft::protected(path) } else { mft::system_file(path) };
    if blocked {
        return Err("Arquivo ou pasta protegida do sistema".into());
    }
    if recycle {
        if crate::sys::uninstall::to_recycle(path) {
            Ok(())
        } else {
            Err("Lixeira recusou".into())
        }
    } else if std::path::Path::new(path).is_dir() {
        std::fs::remove_dir_all(path).map_err(|e| e.to_string())
    } else {
        std::fs::remove_file(path).map_err(|e| e.to_string())
    }
}

fn apply_delete_to_state(scan: &mut Option<Scan>, scan_sel: &mut Option<u32>, scan_pick: &mut Vec<u32>, scan_anchor: &mut usize, res: &DeleteDone) {
    if let Some(s) = scan.as_mut() {
        if s.version == res.scan_version {
            for &id in &res.removed_ids {
                s.forget(id);
            }
            if res.recycle || scan_sel.is_some_and(|sel| !s.exists(sel)) {
                *scan_sel = None;
            }
            scan_pick.retain(|id| s.exists(*id));
            if scan_pick.is_empty() {
                *scan_anchor = 0;
            } else {
                *scan_anchor = (*scan_anchor).min(scan_pick.len() - 1);
            }
        }
    }
}

fn apply_delete_result(app: &mut App, res: DeleteDone) -> Vec<String> {
    {
        let mut g = app.scan.lock().unwrap_or_else(|e| e.into_inner());
        apply_delete_to_state(&mut g, &mut app.scan_sel, &mut app.scan_pick, &mut app.scan_anchor, &res);
    }
    for line in &res.logs {
        app.log(line);
    }
    if !res.removed_ids.is_empty() {
        let new_ver = app.scan.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map_or(0, |s| s.version);
        ST.with(|st| {
            let mut st = st.borrow_mut();
            let removed: HashSet<u32> = res.removed_ids.iter().copied().collect();
            let groups = Arc::make_mut(&mut st.dup_groups);
            for g in groups.iter_mut() {
                g.files.retain(|f| !removed.contains(&f.node_id));
            }
            groups.retain(|g| g.files.len() >= 2);
            st.dup_picked.retain(|id| !removed.contains(id));
            if st.dup_scan_ver == res.scan_version && new_ver != 0 {
                st.dup_scan_ver = new_ver;
            }
        });
    }
    if res.recycle {
        app.toast.info(if res.removed_ids.is_empty() {
            "Não consegui apagar"
        } else if res.removed_ids.len() == 1 {
            "Enviado para a Lixeira"
        } else {
            "Itens enviados para a Lixeira"
        });
        Vec::new()
    } else {
        if !res.removed_ids.is_empty() {
            app.toast.info(&format!("{} arquivos apagados, {} liberados", res.removed_ids.len(), fmt_size(res.freed)));
        }
        res.fails
    }
}

/// Quando uma exclusão em segundo plano termina com o usuário em outra aba, atualiza a árvore e
/// guarda falhas para mostrar o aviso assim que voltar para Espaço em disco.
pub fn drain_finished_bg(app: &mut App) {
    let taken = app.scan_del.result.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(res) = taken {
        let fails = apply_delete_result(app, res);
        if !fails.is_empty() {
            app.scan_del.pending_fails.lock().unwrap_or_else(|e| e.into_inner()).extend(fails);
        }
    }
}

fn show_fails(ui: &mut Ui, fails: &[String]) {
    if fails.is_empty() {
        return;
    }
    let mut body = fails.iter().take(12).cloned().collect::<Vec<_>>().join("\n");
    if fails.len() > 12 {
        body += &format!("\n{}", crate::i18n::tr(&format!("e mais {}", fails.len() - 12)));
    }
    ui.notice("Alguns arquivos não foram apagados", &body);
}

/// Paleta tonal coesa obsidiana/azul para o mapa visual (ZERO arco-íris).
const PALETTE: [u32; 8] = [0x2a527a, 0x214263, 0x336291, 0x1b3652, 0x26496d, 0x3b6d9e, 0x1e3c59, 0x2f5a84];

fn tint(s: &str) -> Color {
    let h = s.bytes().fold(7u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32));
    rgb(PALETTE[(h % 8) as usize])
}

fn fmt_size(b: u64) -> String {
    if b == 0 {
        "0 B".to_string()
    } else if b >= 1 << 30 {
        format!("{:.1} GB", b as f64 / (1u64 << 30) as f64).replace('.', crate::i18n::comma())
    } else if b >= 1 << 20 {
        format!("{} MB", b >> 20)
    } else if b >= 1 << 10 {
        format!("{} KB", b >> 10)
    } else {
        format!("{b} B")
    }
}

/// Caminho da raiz até `cur` como pares `(id, rótulo)` para o breadcrumb clicável.
fn breadcrumb_chain(s: &Scan, mut cur: u32) -> Vec<(u32, String)> {
    let mut parts = Vec::new();
    for _ in 0..128 {
        if cur == s.root {
            break;
        }
        parts.push((cur, s.name(cur).to_string()));
        let parent = s.nodes[cur as usize].parent;
        if parent == cur {
            break;
        }
        cur = parent;
    }
    parts.push((s.root, format!("{}:\\", s.drive)));
    parts.reverse();
    parts
}

/// Mapa em retângulos: fatias alternadas pelo lado maior, com proporção boa.
fn squarify(items: &[(u32, f64)], r: Rect, out: &mut Vec<(u32, Rect)>) {
    let total: f64 = items.iter().map(|i| i.1).sum();
    if items.is_empty() || total <= 0.0 || r.w < 2.0 || r.h < 2.0 {
        return;
    }
    let area = r.w as f64 * r.h as f64;
    let scale = area / total;
    let side = r.w.min(r.h) as f64;
    let mut n = 0;
    let mut sum = 0.0;
    let mut best = f64::MAX;
    while n < items.len() {
        let v = items[n].1 * scale;
        let s = sum + v;
        let (hi, lo) = (items[0].1 * scale, v.max(1e-9));
        let worst = (side * side * hi / (s * s)).max(s * s / (side * side * lo));
        if worst > best && n > 0 {
            break;
        }
        best = worst;
        sum = s;
        n += 1;
    }
    let thick = (sum / side) as f32;
    let mut pos = 0.0f32;
    for (id, v) in &items[..n] {
        let len = (*v * scale / thick as f64) as f32;
        let c = if r.w >= r.h { rect(r.x, r.y + pos, thick, len) } else { rect(r.x + pos, r.y, len, thick) };
        out.push((*id, c));
        pos += len;
    }
    let rest = if r.w >= r.h {
        rect(r.x + thick, r.y, r.w - thick, r.h)
    } else {
        rect(r.x, r.y + thick, r.w, r.h - thick)
    };
    squarify(&items[n..], rest, out);
}

fn open_in_explorer(path: &str, select: bool) {
    let arg = if select { format!("/select,\"{path}\"") } else { format!("\"{path}\"") };
    let _ = std::process::Command::new(crate::sys::system_tool("explorer")).raw_arg(arg).spawn();
}

fn type_name(ext: &str) -> String {
    if ext.is_empty() { "Sem extensão".to_string() } else { format!(".{ext}") }
}

/// Clique numa linha da lista do tipo: Ctrl junta ou tira, Shift pega do último clique até aqui.
fn pick(app: &mut App, kids: &[u32], row: usize) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VIRTUAL_KEY, VK_CONTROL, VK_SHIFT};
    let held = |k: VIRTUAL_KEY| unsafe { GetKeyState(k.0 as i32) } < 0;
    let k = kids[row];
    if held(VK_SHIFT) {
        let a = app.scan_anchor.min(kids.len() - 1);
        app.scan_pick = kids[a.min(row)..=a.max(row)].to_vec();
    } else if held(VK_CONTROL) {
        match app.scan_pick.iter().position(|x| *x == k) {
            Some(p) => drop(app.scan_pick.remove(p)),
            None => app.scan_pick.push(k),
        }
        app.scan_anchor = row;
    } else {
        (app.scan_pick, app.scan_anchor) = (vec![k], row);
    }
}

/// Escolhidos que podem ser apagados para sempre, e quantos ficam de fora por serem do sistema.
fn deletable(app: &App, s: &Scan) -> (Vec<u32>, usize) {
    let ok: Vec<u32> = app.scan_pick.iter().copied().filter(|i| s.exists(*i) && !mft::system_file(&s.path(*i))).collect();
    let skip = app.scan_pick.len() - ok.len();
    (ok, skip)
}

fn ask_purge(ui: &mut Ui, app: &App, s: &Scan) {
    let (ok, skip) = deletable(app, s);
    if ok.is_empty() {
        ui.notice("Arquivos do sistema", "O Prisma não apaga arquivos do Windows, das pastas de programas nem os de paginação e hibernação.");
        return;
    }
    let size = fmt_size(ok.iter().map(|i| s.nodes[*i as usize].size).sum());
    let body = if skip == 0 {
        format!("{} arquivos, {size} no total, serão apagados para sempre. Eles não vão para a Lixeira e não dá para recuperar.", ok.len())
    } else {
        format!("{} arquivos, {size} no total, serão apagados para sempre. Eles não vão para a Lixeira e não dá para recuperar. {skip} arquivos do sistema ficam de fora.", ok.len())
    };
    ui.ask("scan-purge", "Excluir para sempre?", &body);
}

trait RawArg {
    fn raw_arg(&mut self, a: String) -> &mut Self;
}

impl RawArg for std::process::Command {
    fn raw_arg(&mut self, a: String) -> &mut Self {
        std::os::windows::process::CommandExt::raw_arg(self, a)
    }
}

fn start_clean_scan(hub: isize) {
    ST.with(|st| {
        let mut st = st.borrow_mut();
        if st.clean_busy != 0 {
            return;
        }
        st.clean_busy = 1;
        st.clean_prog.cancel.store(false, Ordering::Relaxed);
        st.clean_prog.running.store(true, Ordering::Relaxed);
        st.clean_prog.done.store(0, Ordering::Relaxed);
        st.clean_prog.total.store(5, Ordering::Relaxed);
        let prog = st.clean_prog.clone();
        let out = st.clean_scan_out.clone();
        let _ = std::thread::Builder::new().name("limpeza-scan".into()).spawn(move || {
            let cats = cleaner::scan_cleanable(&prog.cancel, Some(&prog));
            *out.lock().unwrap_or_else(|e| e.into_inner()) = Some(cats);
            prog.running.store(false, Ordering::Release);
            post_analyze_wake(hub, false);
        });
    });
}

fn start_clean_exec(hub: isize) {
    ST.with(|st| {
        let mut st = st.borrow_mut();
        if st.clean_busy != 0 {
            return;
        }
        let cats = st.clean_cats.clone();
        if !cats.iter().any(|c| c.checked && (c.bytes > 0 || c.files > 0)) {
            return;
        }
        st.clean_busy = 2;
        st.clean_prog.cancel.store(false, Ordering::Relaxed);
        st.clean_prog.running.store(true, Ordering::Relaxed);
        let prog = st.clean_prog.clone();
        let out = st.clean_run_out.clone();
        let _ = std::thread::Builder::new().name("limpeza-exec".into()).spawn(move || {
            let rep = cleaner::execute_clean(&cats, &prog.cancel, Some(&prog));
            *out.lock().unwrap_or_else(|e| e.into_inner()) = Some(rep);
            prog.running.store(false, Ordering::Release);
            post_analyze_wake(hub, false);
        });
    });
}

fn start_dup_scan(slot: mft::Slot, hub: isize) {
    ST.with(|st| {
        let st = st.borrow_mut();
        if st.dup_prog.running.load(Ordering::Acquire) {
            return;
        }
        let min_size = DUP_MIN_SIZES[st.dup_min_idx.min(DUP_MIN_SIZES.len() - 1)];
        st.dup_prog.cancel.store(false, Ordering::Relaxed);
        st.dup_prog.running.store(true, Ordering::Release);
        st.dup_prog.stage.store(1, Ordering::Relaxed);
        st.dup_prog.done.store(0, Ordering::Relaxed);
        st.dup_prog.total.store(0, Ordering::Relaxed);
        let prog = st.dup_prog.clone();
        let out = st.dup_out.clone();
        let _ = std::thread::Builder::new().name("duplicados".into()).spawn(move || {
            if let Some(res) = cleaner::find_duplicates_from_slot(&slot, min_size, &prog.cancel, Some(&prog)) {
                *out.lock().unwrap_or_else(|e| e.into_inner()) = Some(res);
            }
            prog.running.store(false, Ordering::Release);
            post_analyze_wake(hub, false);
        });
    });
}

fn drain_aux_jobs(ui: &mut Ui, app: &mut App) {
    let hub = app.hub.0 as isize;
    let mut trigger_rescan = false;
    let mut toast_msg: Option<String> = None;
    let mut clean_errs: Vec<String> = Vec::new();
    ST.with(|st| {
        let mut st = st.borrow_mut();
        let scan_done = st.clean_scan_out.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(cats) = scan_done {
            st.clean_cats = cats;
            st.clean_scanned = true;
            st.clean_busy = 0;
        }
        let exec_done = st.clean_run_out.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(rep) = exec_done {
            let msg = if rep.skipped_locked > 0 {
                format!(
                    "Limpeza: {} liberados ({} itens; {} em uso pulados)",
                    fmt_size(rep.freed_bytes),
                    rep.removed_items,
                    rep.skipped_locked
                )
            } else {
                format!("Limpeza: {} liberados ({} itens)", fmt_size(rep.freed_bytes), rep.removed_items)
            };
            toast_msg = Some(msg);
            clean_errs = rep.errors.clone();
            st.clean_last = Some(rep);
            st.clean_busy = 0;
            trigger_rescan = true;
        }
        let dup_done = st.dup_out.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some((ver, groups)) = dup_done {
            let cur_ver = app.scan.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map_or(0, |s| s.version);
            if cur_ver != 0 && ver == cur_ver {
                st.dup_scan_ver = ver;
                st.dup_groups = Arc::new(groups);
                st.dup_picked.clear();
                st.dup_searched = true;
            }
        }
    });
    if let Some(m) = toast_msg {
        app.log(&m);
        app.toast.info(&m);
    }
    if !clean_errs.is_empty() {
        show_fails(ui, &clean_errs);
    }
    if trigger_rescan {
        start_clean_scan(hub);
    }
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    let taken = app.scan_del.result.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(res) = taken {
        let fails = apply_delete_result(app, res);
        show_fails(ui, &fails);
    }
    let pending = std::mem::take(&mut *app.scan_del.pending_fails.lock().unwrap_or_else(|e| e.into_inner()));
    show_fails(ui, &pending);
    drain_aux_jobs(ui, app);

    let sub = match app.scan.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        Some(s) => {
            let how = if s.used_mft { "lendo a tabela do NTFS" } else { "percorrendo as pastas" };
            format!("{} arquivos em {:.1} s, {how}", s.files, s.elapsed.as_secs_f32()).replace('.', crate::i18n::comma())
        }
        None => "Mostra o que ocupa espaço, limpa caches seguros e encontra duplicados.".to_string(),
    };
    header_room(ui, a, "Espaço em disco", &sub, 304.0);

    let drives = mft::drives();
    let opts: Vec<String> = drives.iter().map(|d| format!("Disco {d}:")).collect();
    let sel = rect(a.right() - 294.0, 26.0, 144.0, 38.0);
    let running = app.scan_progress.running.load(Ordering::Relaxed);
    let deleting = app.scan_del.running.load(Ordering::Acquire);
    let label = if running { "Analisando…" } else { "Analisar" };
    if ui.button_prism("scan", rect(a.right() - 140.0, 26.0, 112.0, 38.0), label, !running && !deleting) {
        if let Some(d) = drives.get(app.scan_drive) {
            *app.scan.lock().unwrap_or_else(|e| e.into_inner()) = None;
            app.scan_at = None;
            app.scan_sel = None;
            app.scan_pick.clear();
            ST.with(|st| {
                let mut st = st.borrow_mut();
                st.dup_prog.cancel.store(true, Ordering::Relaxed);
                *st.dup_out.lock().unwrap_or_else(|e| e.into_inner()) = None;
                st.dup_scan_ver = 0;
                st.dup_groups = Arc::new(Vec::new());
                st.dup_picked.clear();
                st.dup_searched = false;
            });
            mft::start(*d, app.scan_progress.clone(), app.scan.clone());
        }
    }

    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let mut mode = ST.with(|st| st.borrow().mode);
    if ui.segment("an-mode", x, 82.0, 32.0, &["Espaço em disco", "Limpeza", "Duplicados"], &mut mode) {
        ST.with(|st| st.borrow_mut().mode = mode);
        if mode == 1 && ST.with(|st| !st.borrow().clean_scanned && st.borrow().clean_busy == 0) {
            start_clean_scan(app.hub.0 as isize);
        }
    }

    let top = 122.0;
    let h = (a.h - top - 20.0).max(200.0);
    let body_r = rect(x, top, w, h);

    if mode == 1 {
        draw_cleaner(ui, app, body_r);
    } else {
        let guard = app.scan.clone();
        let lock = guard.lock().unwrap_or_else(|e| e.into_inner());
        // A pasta pedida pelo menu do Explorer espera a análise terminar.
        if let Some(s) = lock.as_ref().filter(|_| app.scan_goto.is_some()) {
            if let Some(i) = app.scan_goto.take().and_then(|d| s.find(&d)) {
                app.scan_at = Some(i);
                app.scan_sel = None;
                app.scan_tab = 0;
                ST.with(|st| st.borrow_mut().mode = 0);
                ui.reset_scroll("tree");
            }
        }
        if mode == 2 {
            draw_duplicates(ui, app, lock.as_ref(), body_r);
        } else {
            match lock.as_ref() {
                None => {
                    ui.card(body_r);
                    let p = &app.scan_progress;
                    let (done, total) = (p.done.load(Ordering::Relaxed), p.total.load(Ordering::Relaxed));
                    let msg = if running {
                        if total > 0 { format!("Lendo {done} de {total} registros") } else { format!("{done} itens lidos") }
                    } else {
                        "Escolha um disco e clique em Analisar.".to_string()
                    };
                    ui.c.text(rect(body_r.x + 20.0, body_r.y + body_r.h / 2.0 - 38.0, body_r.w - 40.0, 24.0), &msg, 15.0, TEXT2, Align::Center, Weight::Semibold);
                    if running && total > 0 {
                        let frac = (done as f32 / total as f32).clamp(0.0, 1.0);
                        let bw = 360.0f32.min(body_r.w - 64.0);
                        ui.progress_bar(rect(body_r.x + (body_r.w - bw) / 2.0, body_r.y + body_r.h / 2.0 - 4.0, bw, 8.0), frac, ACCENT);
                        ui.c.text_raw(
                            rect(body_r.x + 20.0, body_r.y + body_r.h / 2.0 + 14.0, body_r.w - 40.0, 18.0),
                            &format!("{:.0}% {}", frac * 100.0, crate::i18n::tr("concluído")),
                            12.0,
                            MUTED,
                            Align::Center,
                            Weight::Regular,
                        );
                    } else if !running {
                        ui.c.text(
                            rect(body_r.x + 20.0, body_r.y + body_r.h / 2.0 - 8.0, body_r.w - 40.0, 20.0),
                            "Em discos NTFS com permissão, o Prisma lê a tabela MFT em poucos segundos.",
                            12.5,
                            MUTED,
                            Align::Center,
                            Weight::Regular,
                        );
                    }
                }
                Some(s) => draw_result(ui, app, s, body_r),
            }
        }
        drop(lock);
        let hub = app.hub.0 as isize;
        if let Some(i) = app.scan_delete.take() {
            let item = {
                let g = guard.lock().unwrap_or_else(|e| e.into_inner());
                g.as_ref().and_then(|s| {
                    let path = s.path(i);
                    (s.exists(i) && !mft::protected(&path)).then(|| (s.version, vec![(i, path, s.nodes[i as usize].size)]))
                })
            };
            if let Some((ver, items)) = item.filter(|(_, l)| !l.is_empty()) {
                if !start_delete_with(items, true, ver, app.scan_del.clone(), hub, os_delete) {
                    app.toast.info("Não consegui apagar");
                }
            } else {
                app.toast.info("Não consegui apagar");
            }
        }
        let multi_rec = ST.with(|st| st.borrow_mut().pending_recycle.take());
        if let Some((ver, items)) = multi_rec {
            if !items.is_empty() && !start_delete_with(items, true, ver, app.scan_del.clone(), hub, os_delete) {
                app.toast.info("Não consegui apagar");
            }
        }
        let purge = std::mem::take(&mut app.scan_purge);
        if !purge.is_empty() {
            let batch = {
                let g = guard.lock().unwrap_or_else(|e| e.into_inner());
                g.as_ref().map(|s| {
                    let list: Vec<(u32, String, u64)> = purge
                        .into_iter()
                        .filter(|&i| s.exists(i))
                        .filter_map(|i| {
                            let path = s.path(i);
                            (!mft::system_file(&path)).then(|| (i, path, s.nodes[i as usize].size))
                        })
                        .collect();
                    (s.version, list)
                })
            };
            if let Some((ver, items)) = batch.filter(|(_, l)| !l.is_empty()) {
                if !start_delete_with(items, false, ver, app.scan_del.clone(), hub, os_delete) {
                    app.toast.info("Não consegui apagar");
                }
            }
        }
    }

    let mut d = app.scan_drive;
    if ui.select("drv", sel, &opts, &mut d) {
        app.scan_drive = d;
    }
}

fn draw_result(ui: &mut Ui, app: &mut App, s: &Scan, area: Rect) {
    // Pasta aberta que sumiu (apagada ou lida de novo): fica na mais próxima acima que ainda existe.
    let mut cur = app.scan_at.filter(|c| (*c as usize) < s.nodes.len()).unwrap_or(s.root);
    for _ in 0..512 {
        if s.exists(cur) || cur == s.root {
            break;
        }
        cur = s.nodes[cur as usize].parent;
    }

    // Faixa superior de KPIs de espaço em disco (com alocação real em disco vs tamanho lógico)
    let kpi_h = 72.0;
    let kw = (area.w - 36.0) / 4.0;
    let cur_node = s.nodes[cur as usize];
    let root_node = s.nodes[s.root as usize];
    let cur_size = cur_node.size;
    let root_size = root_node.size.max(1);
    let cur_label = if cur == s.root { format!("{}:\\", s.drive) } else { s.name(cur).to_string() };
    let cur_sub = if alloc_differs(cur_node.size, cur_node.alloc) {
        format!("{cur_label} · {}", crate::i18n::tr(&format!("{} em disco", fmt_size(cur_node.alloc))))
    } else {
        cur_label
    };
    let root_sub = if alloc_differs(root_node.size, root_node.alloc) {
        format!(
            "{} {} · {}",
            s.files,
            crate::i18n::tr("arquivos"),
            crate::i18n::tr(&format!("{} em disco", fmt_size(root_node.alloc)))
        )
    } else {
        format!("{} {}", s.files, crate::i18n::tr("arquivos"))
    };
    let top_kid = s.children(cur).iter().copied().find(|k| s.exists(*k));
    let (big_val, big_sub) = match top_kid {
        Some(k) => (fmt_size(s.nodes[k as usize].size), s.name(k).to_string()),
        None => ("—".into(), String::new()),
    };
    let (ty_val, ty_sub) = match s.types.first() {
        Some(ty) => (type_name(&ty.ext), format!("{} · {}", fmt_size(ty.size), s.types.len())),
        None => ("—".into(), String::new()),
    };
    let kpis = [
        ("Pasta atual", fmt_size(cur_size), cur_sub, ACCENT),
        ("Total analisado", fmt_size(root_size), root_sub, ACCENT),
        ("Maior item aqui", big_val, big_sub, WARN),
        ("Principal tipo", ty_val, ty_sub, OK),
    ];
    for (i, (lbl, val, sub, col)) in kpis.iter().enumerate() {
        ui.kpi_card(rect(area.x + i as f32 * (kw + 12.0), area.y, kw, kpi_h), lbl, val, sub, *col);
    }

    let body = rect(area.x, area.y + kpi_h + 12.0, area.w, (area.h - kpi_h - 12.0).max(200.0));
    let lw = (body.w * 0.47).floor();
    let l = rect(body.x, body.y, lw, body.h);
    ui.card(l);
    let mut next = None;

    // Cache do caminho atual + breadcrumbs por `(scan.version, cur)`.
    let (path, chain) = ST.with(|st| {
        let mut st = st.borrow_mut();
        if st.cur_key != (s.version, cur) {
            st.cur_key = (s.version, cur);
            st.cur_path = s.path(cur);
            st.breadcrumbs = breadcrumb_chain(s, cur);
        }
        (st.cur_path.clone(), st.breadcrumbs.clone())
    });

    // A lista do tipo aberto é refeita quando uma pasta foi lida de novo ou a análise é outra.
    if let Some(t) = app.scan_type.as_mut().filter(|t| t.1 != s.version) {
        t.2 = s.files_of(&t.0);
        t.1 = s.version;
        app.scan_pick.clear();
    }
    if app.scan_type.is_none() && app.scan_tab == 2 {
        app.scan_tab = 0;
    }
    let mut tabs = vec!["Pastas".to_string(), "Maiores arquivos".to_string()];
    tabs.extend(app.scan_type.as_ref().map(|t| type_name(&t.0)));
    let tabs: Vec<&str> = tabs.iter().map(|t| t.as_str()).collect();
    let mut tab = app.scan_tab as usize;
    if ui.segment("scan-tab", l.x + 12.0, l.y + 10.0, 32.0, &tabs, &mut tab) {
        app.scan_tab = tab as u8;
        app.scan_pick.clear();
        app.scan_anchor = 0;
        ui.reset_scroll("tree");
    }

    // Caixa de filtro local instantâneo (em todas as abas do analisador).
    let mut filter_text = ST.with(|st| st.borrow().filter.clone());
    let has_filter = !filter_text.is_empty();
    let fclr_w = if has_filter { 60.0 } else { 0.0 };
    let filter_r = rect(l.x + 12.0, l.y + 84.0, (l.w - 24.0 - fclr_w - if has_filter { 6.0 } else { 0.0 }).max(120.0), 30.0);
    if ui.search("an-filter", filter_r, &mut filter_text, "Filtrar nesta lista…") {
        ST.with(|st| st.borrow_mut().filter = filter_text.clone());
        ui.reset_scroll("tree");
    }
    if has_filter && ui.button("an-fclr", rect(filter_r.right() + 6.0, l.y + 84.0, fclr_w, 30.0), "Limpar", false) {
        ST.with(|st| st.borrow_mut().filter.clear());
        filter_text.clear();
        ui.reset_scroll("tree");
    }

    let foot = 96.0;
    let list = rect(l.x + 8.0, l.y + 120.0, l.w - 16.0, (l.h - 128.0 - foot).max(60.0));
    let mut sel = app.scan_sel.filter(|i| (*i as usize) < s.nodes.len() && s.exists(*i));
    let multi = app.scan_tab == 1 || app.scan_tab == 2;
    let typed = app.scan_tab == 2;

    if app.scan_tab == 0 {
        let up_r = rect(l.x + 12.0, l.y + 48.0, 36.0, 30.0);
        if ui.button_ex("up", up_r, "←", false, cur != s.root) {
            next = Some(s.nodes[cur as usize].parent);
        }
        // Lê de novo só esta pasta: a diferença de tamanho sobe até a raiz.
        let busy = app.scan_progress.running.load(Ordering::Relaxed) || app.scan_del.running.load(Ordering::Acquire);
        let re_w = 96.0;
        if ui.button_ex("scan-re", rect(l.right() - 12.0 - re_w, l.y + 48.0, re_w, 30.0), if busy { "Atualizando…" } else { "Atualizar" }, false, !busy) {
            mft::refresh(path.clone(), cur, app.scan_progress.clone(), app.scan.clone());
        }
        // Breadcrumb clicável da raiz até a pasta aberta
        let bc_x0 = up_r.right() + 8.0;
        let bc_max = l.right() - 12.0 - re_w - 8.0;
        let mut bx = bc_x0;
        let shown_chain: Vec<(Option<u32>, String)> = if chain.len() > 3 {
            vec![
                (Some(chain[0].0), chain[0].1.clone()),
                (None, "…".into()),
                (Some(chain[chain.len() - 2].0), chain[chain.len() - 2].1.clone()),
                (Some(chain[chain.len() - 1].0), chain[chain.len() - 1].1.clone()),
            ]
        } else {
            chain.into_iter().map(|(id, n)| (Some(id), n)).collect()
        };
        let last_idx = shown_chain.len().saturating_sub(1);
        for (idx, (node_id, seg)) in shown_chain.iter().enumerate() {
            if bx >= bc_max - 16.0 {
                break;
            }
            if idx > 0 {
                ui.c.text_raw(rect(bx, l.y + 48.0, 12.0, 30.0), "›", 12.5, MUTED, Align::Center, Weight::Regular);
                bx += 12.0;
            }
            let avail = (bc_max - bx).max(0.0);
            let is_last = idx == last_idx;
            let need = (measure_raw(seg, 12.5, if is_last { Weight::Semibold } else { Weight::Regular }) + 10.0).min(avail);
            let sr = rect(bx, l.y + 50.0, need, 26.0);
            let hov = node_id.is_some() && !is_last && ui.is_hover(sr);
            if hov {
                ui.c.round(sr, 5.0, CARD2);
            }
            let col = if is_last { TEXT } else if hov { ACCENT } else { TEXT2 };
            ui.c.text_fit_raw(sr.inset_xy(3.0, 0.0), seg, 12.5, col, Align::Left, if is_last { Weight::Semibold } else { Weight::Regular });
            if let Some(id) = *node_id {
                if !is_last && ui.hit(&format!("bc-{id}"), sr) {
                    next = Some(id);
                }
            }
            bx += need;
        }
    } else {
        let has_pick = !app.scan_pick.is_empty();
        let clr_w = if has_pick { 72.0 } else { 0.0 };
        let t = if !has_pick {
            if app.scan_tab == 1 {
                format!("Os {} maiores arquivos. Ctrl e Shift escolhem vários.", s.largest.len())
            } else {
                let n = app.scan_type.as_ref().map_or(0, |t| t.2.len());
                format!("{n} arquivos, do maior para o menor. Ctrl e Shift escolhem vários.")
            }
        } else {
            let size: u64 = app.scan_pick.iter().filter(|i| s.exists(**i)).map(|i| s.nodes[*i as usize].size).sum();
            format!("{} escolhidos, {}", app.scan_pick.len(), fmt_size(size))
        };
        ui.c.text_fit(rect(l.x + 14.0, l.y + 48.0, (l.w - 28.0 - clr_w).max(80.0), 30.0), &t, 12.5, TEXT2, Align::Left, Weight::Regular);
        if has_pick && ui.button("an-clr-pick", rect(l.right() - 12.0 - 66.0, l.y + 50.0, 66.0, 26.0), "Limpar", false) {
            app.scan_pick.clear();
            app.scan_anchor = 0;
        }
    }

    let total = s.nodes[cur as usize].size.max(1);
    let big = s.largest.first().map_or(1, |f| s.nodes[*f as usize].size).max(1);
    let filter_low = filter_text.trim().to_ascii_lowercase();
    let type_ext = app.scan_type.as_ref().map(|t| t.0.clone());

    // Cache da lista de itens por `(scan.version, cur, tab, filter, type_ext)` — zero rebuild por quadro.
    let kids: Vec<u32> = ST.with(|st| {
        let mut st = st.borrow_mut();
        let key = (s.version, cur, app.scan_tab, filter_low.clone(), type_ext);
        if st.list_key != key {
            let raw: Vec<u32> = match app.scan_tab {
                0 => s.children(cur).iter().copied().filter(|k| s.exists(*k)).collect(),
                1 => s.largest.iter().copied().filter(|k| s.exists(*k)).collect(),
                _ => app.scan_type.as_ref().map_or(Vec::new(), |t| t.2.iter().copied().filter(|k| s.exists(*k)).collect()),
            };
            st.kids = if filter_low.is_empty() {
                raw
            } else {
                raw.into_iter()
                    .filter(|&k| s.name(k).to_ascii_lowercase().contains(&filter_low))
                    .collect()
            };
            st.list_key = key;
        }
        if st.path_key != (s.version, app.scan_tab) {
            st.path_key = (s.version, app.scan_tab);
            st.row_meta.clear();
        }
        st.kids.clone()
    });

    let deleting = app.scan_del.running.load(Ordering::Acquire);
    let del_done = app.scan_del.done.load(Ordering::Relaxed);
    let del_total = app.scan_del.total.load(Ordering::Relaxed);
    let del_recycle = app.scan_del.recycle.load(Ordering::Relaxed);
    let del_status = deleting.then(|| {
        if del_total <= 1 {
            crate::i18n::tr("Apagando…").into_owned()
        } else {
            format!(
                "{} {del_done}/{del_total}…",
                crate::i18n::tr(if del_recycle { "Lixeira" } else { "Apagando" })
            )
        }
    });

    ui.begin_rows("tree", list, kids.len() as f32 * 40.0);
    let first = (ui.scroll_y() / 40.0) as usize;
    let last = first + (list.h / 40.0) as usize + 2;
    let mut open_ctx = false;
    for (row, &k) in kids.iter().enumerate().take(last).skip(first) {
        let n = &s.nodes[k as usize];
        let y = list.y + row as f32 * 40.0;
        let r = rect(list.x, y, list.w, 38.0);
        let is_sel = if multi { app.scan_pick.contains(&k) } else { sel == Some(k) };
        if is_sel {
            ui.c.round(r, 8.0, CARD2);
            ui.c.round_line(r, 8.0, ACCENT.alpha(0.38), 1.0);
        } else if ui.is_hover(r) {
            ui.c.round(r, 8.0, CARD2);
            ui.c.round_line(r, 8.0, BORDER2.alpha(0.65), 1.0);
        }

        let go = rect(r.right() - 32.0, y + 5.0, 26.0, 26.0);
        let mut entered = false;
        if n.is_dir() {
            if ui.is_hover(go) {
                ui.c.round(go, 5.0, BORDER);
            }
            ui.c.icon(go.x + 4.0, go.y + 4.0, 18.0, &[&[(9., 5.), (16., 12.), (9., 19.)]], if ui.is_hover(go) { ACCENT } else { MUTED });
            if ui.hit(&format!("g{k}"), go) {
                next = Some(k);
                entered = true;
            }
        } else if multi {
            let hov = ui.is_hover(go);
            if hov || is_sel {
                ui.c.round(go, 5.0, if hov { BORDER } else { CARD });
                ui.c.round_line(go, 5.0, if hov { BORDER2 } else { LINE }, 1.0);
            }
            ui.c.text_raw(go, "⋯", 13.0, if hov { TEXT } else { MUTED }, Align::Center, Weight::Semibold);
            if ui.hit(&format!("ctx{k}"), go) {
                if !app.scan_pick.contains(&k) {
                    (app.scan_pick, app.scan_anchor) = (vec![k], row);
                }
                open_ctx = true;
                entered = true;
            }
        }

        if multi {
            let bx = rect(r.x + 10.0, y + 11.0, 16.0, 16.0);
            if is_sel {
                ui.c.round(bx, 4.0, ACCENT);
                ui.c.icon(bx.x, bx.y, 16.0, &[&[(6.0, 12.5), (10.0, 16.5), (18.0, 7.5)]], ON_ACCENT);
            } else {
                ui.c.round(bx, 4.0, BG);
                ui.c.round_line(bx, 4.0, BORDER2, 1.1);
            }
            if !entered && ui.hit(&format!("n{k}"), rect(r.x, r.y, r.w - 36.0, r.h)) {
                pick(app, &kids, row);
            }
            if ui.right_hit(r) {
                if !app.scan_pick.contains(&k) {
                    (app.scan_pick, app.scan_anchor) = (vec![k], row);
                }
                open_ctx = true;
            }
        } else if !entered && ui.hit(&format!("n{k}"), rect(r.x, r.y, r.w - 36.0, r.h)) {
            sel = Some(k);
        }

        let name = s.name(k);
        // Caminho, pasta-pai e badge de proteção cacheados por linha visível (zero `s.path(k)` por quadro!).
        let (parent_path, is_prot) = ST.with(|st| {
            let mut st = st.borrow_mut();
            let entry = st.row_meta.entry(k).or_insert_with(|| {
                let item_path = s.path(k);
                let pp = if multi { s.path(n.parent) } else { String::new() };
                let prot = if typed { mft::system_file(&item_path) } else { mft::protected(&item_path) };
                (item_path, pp, prot)
            });
            (entry.1.clone(), entry.2)
        });

        let color = if n.is_dir() { ACCENT } else { TEXT };
        let tx = if multi { r.x + 34.0 } else { r.x + 10.0 };
        let show_alloc = !n.is_dir() && alloc_differs(n.size, n.alloc);
        let size_txt = if show_alloc {
            format!("{} ({})", fmt_size(n.size), fmt_size(n.alloc))
        } else {
            fmt_size(n.size)
        };
        let sz_col_w = if show_alloc { 122.0 } else { 84.0 };
        let size_x = r.right() - 38.0 - sz_col_w;
        let prot_w = if is_prot { (measure("Sistema", 11.5, Weight::Semibold, None).0 + 22.0).max(52.0) } else { 0.0 };
        let cloud_w = if n.is_cloud() { (measure("Nuvem", 11.5, Weight::Semibold, None).0 + 22.0).max(50.0) } else { 0.0 };
        let name_max_w = (size_x - tx - prot_w - cloud_w - 8.0).max(40.0);
        ui.c.text_fit_raw(rect(tx, y + 2.0, name_max_w, 20.0), name, 13.5, color, Align::Left, if is_sel { Weight::Semibold } else { Weight::Regular });
        let mut bx = tx + measure_raw(name, 13.5, if is_sel { Weight::Semibold } else { Weight::Regular }).min(name_max_w) + 6.0;
        if is_prot {
            bx += ui.badge(bx, y + 3.0, 18.0, "Sistema", WARN) + 4.0;
        }
        if n.is_cloud() {
            ui.badge(bx, y + 3.0, 18.0, "Nuvem", ACCENT);
        }
        ui.c.text_fit_raw(rect(size_x, y + 2.0, sz_col_w, 20.0), &size_txt, 12.0, TEXT, Align::Right, Weight::Semibold);
        if typed {
            ui.c.text_fit_raw(rect(tx, y + 21.0, (r.right() - tx - 38.0).max(40.0), 15.0), &parent_path, 11.0, MUTED, Align::Left, Weight::Regular);
            continue;
        }
        let frac = (n.size as f32 / if app.scan_tab == 0 { total as f32 } else { big as f32 }).clamp(0.0, 1.0);
        let bar_col = if frac >= 0.55 { REC } else if frac >= 0.25 { WARN } else { ACCENT };
        ui.progress_bar(rect(tx, y + 27.0, (r.right() - tx - 40.0).max(40.0), 4.0), frac, bar_col);
    }
    ui.end_scroll();
    app.scan_sel = sel;

    if open_ctx {
        ui.menu(
            "scan-file",
            &[
                ("Abrir no Explorador", true),
                ("Enviar para a Lixeira", !deleting),
                ("Excluir para sempre", !deleting),
            ],
        );
    }
    match ui.menu_pick("scan-file") {
        Some(0) => {
            if let Some(f) = app.scan_pick.first() {
                open_in_explorer(&s.path(*f), true);
            }
        }
        Some(1) => {
            let ok: Vec<u32> = app.scan_pick.iter().copied().filter(|i| s.exists(*i) && !mft::protected(&s.path(*i))).collect();
            if ok.is_empty() {
                ui.notice("Arquivos do sistema", "Os itens selecionados são protegidos pelo Windows.");
            } else {
                let sz: u64 = ok.iter().map(|i| s.nodes[*i as usize].size).sum();
                ui.ask("scan-del-multi", "Enviar para a Lixeira?", &format!("{} itens ({}) serão enviados para a Lixeira.", ok.len(), fmt_size(sz)));
            }
        }
        Some(_) => ask_purge(ui, app, s),
        None => {}
    }

    // Rodapé de ações reais: Abrir no Explorador, Copiar caminho e Apagar/Lixeira/Excluir para sempre
    let f = rect(l.x + 12.0, l.bottom() - foot, l.w - 24.0, foot - 8.0);
    let draw_del_bar = |ui: &Ui| {
        if deleting && del_total > 0 {
            ui.progress_bar(rect(f.x, f.y + 30.0, f.w, 5.0), del_done as f32 / del_total as f32, ACCENT);
        }
    };
    ui.c.line(f.x, f.y, f.right(), f.y, LINE, 1.0);
    let copy_w = 76.0;
    let rem_w = (f.w - copy_w - 16.0).max(160.0);
    let exp_w = (rem_w * 0.52).floor();
    let del_w = rem_w - exp_w;
    let btn_y = f.y + 40.0;
    let btn_h = 38.0;

    if multi {
        let first = app.scan_pick.first().map(|i| s.path(*i));
        let tp = del_status.clone().or_else(|| first.clone()).unwrap_or_else(|| crate::i18n::tr("Clique num arquivo para escolher; Ctrl/Shift selecionam vários.").into_owned());
        ui.c.text_fit_raw(rect(f.x, f.y + 6.0, f.w, 22.0), &tp, 12.0, if deleting { ACCENT } else { TEXT2 }, Align::Left, Weight::Regular);
        draw_del_bar(ui);
        if ui.button_ex("exp-f", rect(f.x, btn_y, exp_w, btn_h), "Abrir no Explorador", false, first.is_some()) {
            open_in_explorer(first.as_deref().unwrap_or_default(), true);
        }
        if ui.button_ex("cpy-f", rect(f.x + exp_w + 8.0, btn_y, copy_w, btn_h), "Copiar", false, first.is_some()) {
            if let Some(p) = first.as_deref() {
                if crate::capture::copy_text(app.hub, p) {
                    app.toast.info("Caminho copiado");
                }
            }
        }
        if typed {
            let del_label = if deleting { "Apagando…" } else { "Excluir para sempre" };
            if ui.button_tone("del-f", rect(f.x + exp_w + copy_w + 16.0, btn_y, del_w, btn_h), del_label, REC, first.is_some() && !deleting) {
                ask_purge(ui, app, s);
            }
        } else {
            // Aba "Maiores arquivos": Lixeira liberada inclusive sem administrador para itens não protegidos!
            let rec_ok: Vec<u32> = app.scan_pick.iter().copied().filter(|i| s.exists(*i) && !mft::protected(&s.path(*i))).collect();
            let del_label = if deleting { "Apagando…" } else { "Apagar (Lixeira)" };
            if ui.button_tone("del-f", rect(f.x + exp_w + copy_w + 16.0, btn_y, del_w, btn_h), del_label, REC, !rec_ok.is_empty() && !deleting) {
                let sz: u64 = rec_ok.iter().map(|i| s.nodes[*i as usize].size).sum();
                ui.ask("scan-del-multi", "Enviar para a Lixeira?", &format!("{} itens ({}) serão enviados para a Lixeira.", rec_ok.len(), fmt_size(sz)));
            }
        }
    } else {
        let target = sel.unwrap_or(cur);
        let tp = if target == cur {
            path.clone()
        } else {
            ST.with(|st| {
                let st = st.borrow();
                st.row_meta.get(&target).map(|e| e.0.clone()).unwrap_or_else(|| s.path(target))
            })
        };
        let tn = s.nodes[target as usize];
        let info_line = if let Some(ds) = del_status.as_deref() {
            ds.to_string()
        } else if alloc_differs(tn.size, tn.alloc) {
            format!("{tp} · {}", crate::i18n::tr(&format!("{} lógico / {} em disco", fmt_size(tn.size), fmt_size(tn.alloc))))
        } else {
            tp.clone()
        };
        ui.c.text_fit_raw(rect(f.x, f.y + 6.0, f.w, 22.0), &info_line, 12.0, if deleting { ACCENT } else { TEXT2 }, Align::Left, Weight::Regular);
        draw_del_bar(ui);
        if ui.button("exp", rect(f.x, btn_y, exp_w, btn_h), "Abrir no Explorador", false) {
            open_in_explorer(&tp, target != s.root);
        }
        if ui.button("cpy", rect(f.x + exp_w + 8.0, btn_y, copy_w, btn_h), "Copiar", false) && crate::capture::copy_text(app.hub, &tp) {
            app.toast.info("Caminho copiado");
        }
        // Envio à Lixeira liberado para usuários comuns (sem exigir elevação) em itens não protegidos!
        let can = sel.is_some() && !mft::protected(&tp) && !deleting;
        let label = if deleting { "Apagando…" } else { "Apagar" };
        if ui.button_tone("del", rect(f.x + exp_w + copy_w + 16.0, btn_y, del_w, btn_h), label, REC, can) {
            ui.ask("scan-del", "Enviar para a Lixeira?", &tp);
        }
    }
    if ui.answered("scan-purge") && !deleting {
        app.scan_purge = deletable(app, s).0;
    }
    if ui.answered("scan-del") && !deleting {
        app.scan_delete = sel;
    }
    if ui.answered("scan-del-multi") && !deleting {
        let items: Vec<(u32, String, u64)> = app
            .scan_pick
            .iter()
            .copied()
            .filter(|&i| s.exists(i))
            .filter_map(|i| {
                let p = s.path(i);
                (!mft::protected(&p)).then(|| (i, p, s.nodes[i as usize].size))
            })
            .collect();
        if !items.is_empty() {
            ST.with(|st| st.borrow_mut().pending_recycle = Some((s.version, items)));
        }
    }

    // Painel direito: Treemap tonal (obsidiana/azul, sem arco-íris) + Tipos de arquivo
    let rx = l.right() + 12.0;
    let rw = (body.right() - rx).max(200.0);
    let mh = (body.h * 0.56).floor();
    let m = rect(rx, body.y, rw, mh);
    ui.card(m);
    let tm_box = m.inset(10.0);
    ui.c.round(tm_box, 7.0, BG);
    let shown = s.children(cur);
    let items: Vec<(u32, f64)> = shown.iter().filter(|k| s.exists(**k)).take(200).map(|k| (*k, s.nodes[*k as usize].size as f64)).filter(|i| i.1 > 0.0).collect();
    let mut cells = Vec::with_capacity(items.len());
    squarify(&items, tm_box.inset(2.0), &mut cells);
    for (id, c) in &cells {
        let name = s.name(*id);
        let color = tint(name);
        let hover = ui.is_hover(*c);
        let is_dir = s.nodes[*id as usize].is_dir();
        let r = c.inset(1.5);
        ui.c.round(r, 5.0, if hover { color.lerp(ACCENT, 0.22) } else { color });
        ui.c.round_line(r, 5.0, if hover { ACCENT.alpha(0.8) } else { WHITE.alpha(0.14) }, 1.0);
        if r.w > 54.0 && r.h > 22.0 {
            ui.c.text_fit_raw(rect(r.x + 6.0, r.y + 3.0, r.w - 10.0, 18.0), name, 12.0, TEXT, Align::Left, Weight::Semibold);
            if r.h > 40.0 {
                ui.c.text_fit_raw(rect(r.x + 6.0, r.y + 20.0, r.w - 10.0, 15.0), &fmt_size(s.nodes[*id as usize].size), 11.0, TEXT.alpha(0.82), Align::Left, Weight::Regular);
            }
        }
        if is_dir && ui.hit(&format!("c{id}"), *c) {
            next = Some(*id);
        }
    }

    let t = rect(rx, m.bottom() + 12.0, rw, (body.h - mh - 12.0).max(100.0));
    ui.card(t);
    ui.title(rect(t.x + 14.0, t.y + 10.0, t.w - 28.0, 22.0), "Tipos de arquivo");
    let list = rect(t.x + 8.0, t.y + 36.0, t.w - 16.0, (t.h - 44.0).max(40.0));
    let vol = s.nodes[s.root as usize].size.max(1);
    ui.begin_scroll("types", list, s.types.len() as f32 * 30.0);
    let mut open = None;
    for (i, ty) in s.types.iter().enumerate() {
        let y = list.y + i as f32 * 30.0;
        let row = rect(list.x, y, list.w, 28.0);
        if typed && app.scan_type.as_ref().is_some_and(|t| t.0 == ty.ext) {
            ui.c.round(row, 7.0, CARD2);
            ui.c.round_line(row, 7.0, ACCENT.alpha(0.38), 1.0);
        } else if ui.is_hover(row) {
            ui.c.round(row, 7.0, CARD2);
            ui.c.round_line(row, 7.0, BORDER2.alpha(0.6), 1.0);
        }
        // Clique no tipo: lista os arquivos dele, do maior para o menor.
        if ui.hit(&format!("ty{i}"), row) {
            open = Some(ty.ext.clone());
        }
        let name = type_name(&ty.ext);
        ui.c.round(rect(row.x + 8.0, row.y + 8.0, 11.0, 11.0), 3.0, tint(&ty.ext));
        let ext_w = 104.0f32.min(row.w * 0.28);
        let pct_w = 54.0;
        let sz_w = 72.0;
        ui.c.text_fit_raw(rect(row.x + 26.0, row.y, ext_w, row.h), &name, 13.0, TEXT, Align::Left, Weight::Semibold);
        let info_x = row.x + 26.0 + ext_w + 6.0;
        let info_w = (row.right() - pct_w - sz_w - 18.0 - info_x).max(20.0);
        let info = format!("{} arquivos", ty.files);
        ui.c.text_fit(rect(info_x, row.y, info_w, row.h), &info, 12.0, MUTED, Align::Left, Weight::Regular);
        let pct = format!("{:.1}%", ty.size as f32 / vol as f32 * 100.0).replace('.', crate::i18n::comma());
        ui.c.text_fit_raw(rect(row.right() - pct_w - sz_w - 12.0, row.y, sz_w, row.h), &fmt_size(ty.size), 12.5, TEXT, Align::Right, Weight::Semibold);
        ui.c.text_fit_raw(rect(row.right() - pct_w - 6.0, row.y, pct_w, row.h), &pct, 12.0, MUTED, Align::Right, Weight::Regular);
    }
    ui.end_scroll();
    if let Some(e) = open {
        // Versão 0 nunca é de uma análise: a lista é montada no próximo desenho.
        app.scan_type = Some((e, 0, Vec::new()));
        (app.scan_pick, app.scan_anchor, app.scan_tab) = (Vec::new(), 0, 2);
        ui.reset_scroll("tree");
        ui.s.needs_redraw = true;
    }

    if let Some(n) = next {
        app.scan_at = Some(n);
        app.scan_sel = None;
        ui.reset_scroll("tree");
        ui.s.needs_redraw = true;
    }
}

fn draw_cleaner(ui: &mut Ui, app: &mut App, area: Rect) {
    struct CatSummary {
        id: cleaner::CategoryId,
        name: String,
        desc: String,
        bytes: u64,
        files: u64,
        checked: bool,
        needs_admin: bool,
    }
    let hub = app.hub.0 as isize;
    let (busy, scanned, done, total, cats, last) = ST.with(|st| {
        let st = st.borrow();
        let active_busy = if st.clean_prog.running.load(Ordering::Acquire) { st.clean_busy } else { 0 };
        let summaries: Vec<CatSummary> = st
            .clean_cats
            .iter()
            .map(|c| CatSummary {
                id: c.id,
                name: c.name.clone(),
                desc: c.desc.clone(),
                bytes: c.bytes,
                files: c.files,
                checked: c.checked,
                needs_admin: c.needs_admin,
            })
            .collect();
        (
            active_busy,
            st.clean_scanned,
            st.clean_prog.done.load(Ordering::Relaxed),
            st.clean_prog.total.load(Ordering::Relaxed),
            summaries,
            st.clean_last.clone(),
        )
    });

    let total_bytes: u64 = cats.iter().map(|c| c.bytes).sum();
    let sel_bytes: u64 = cats.iter().filter(|c| c.checked).map(|c| c.bytes).sum();
    let sel_items: u64 = cats.iter().filter(|c| c.checked).map(|c| c.files).sum();
    let last_val = last.as_ref().map_or("—".to_string(), |r| fmt_size(r.freed_bytes));
    let last_sub = last.as_ref().map_or_else(
        || crate::i18n::tr("Nenhuma limpeza nesta sessão").into_owned(),
        |r| crate::i18n::tr(&format!("{} itens removidos", r.removed_items)).into_owned(),
    );

    let kpi_h = 72.0;
    let kw = (area.w - 36.0) / 4.0;
    let kpis = [
        ("Total recuperável", fmt_size(total_bytes), crate::i18n::tr(&format!("{} categorias", cats.len())).into_owned(), ACCENT),
        ("Selecionado", fmt_size(sel_bytes), crate::i18n::tr(&format!("{sel_items} itens")).into_owned(), if sel_bytes > 0 { OK } else { MUTED }),
        ("Segurança", "100%".into(), crate::i18n::tr("Sem links · respeita sistema").into_owned(), OK),
        ("Última limpeza", last_val, last_sub, ACCENT),
    ];
    for (i, (lbl, val, sub, col)) in kpis.iter().enumerate() {
        ui.kpi_card(rect(area.x + i as f32 * (kw + 12.0), area.y, kw, kpi_h), lbl, val, sub, *col);
    }

    let card = rect(area.x, area.y + kpi_h + 12.0, area.w, (area.h - kpi_h - 12.0).max(200.0));
    ui.card(card);

    let bar_y = card.y + 12.0;
    let scan_lbl = if busy == 1 { "Analisando…" } else { "Analisar limpeza" };
    if ui.button_ex("cln-scan", rect(card.x + 14.0, bar_y, 152.0, 34.0), scan_lbl, false, busy == 0) {
        start_clean_scan(hub);
    }
    let exec_lbl = if busy == 2 { "Limpando…" } else { "Limpar selecionados" };
    let can_clean = busy == 0 && scanned && sel_bytes > 0;
    if ui.button_prism("cln-go", rect(card.x + 174.0, bar_y, 176.0, 34.0), exec_lbl, can_clean) {
        ui.ask(
            "an-clean-go",
            "Executar limpeza segura?",
            &format!(
                "Serão limpos {} ({sel_items} itens) nas categorias marcadas. Arquivos em uso são pulados com segurança.",
                fmt_size(sel_bytes)
            ),
        );
    }
    if busy != 0 && ui.button("cln-stop", rect(card.x + 358.0, bar_y, 92.0, 34.0), "Cancelar", false) {
        ST.with(|st| st.borrow().clean_prog.cancel.store(true, Ordering::Relaxed));
    }

    if busy != 0 {
        let frac = if total > 0 { (done as f32 / total as f32).clamp(0.0, 1.0) } else { 0.15 };
        let px = card.x + 462.0;
        let pw = (card.right() - 16.0 - px).max(80.0);
        ui.progress_bar(rect(px, bar_y + 13.0, pw, 8.0), frac, ACCENT);
    }

    let list = rect(card.x + 12.0, card.y + 58.0, card.w - 24.0, (card.h - 70.0).max(80.0));
    if !scanned && busy == 0 {
        ui.c.text(list, "Clique em Analisar limpeza para calcular temporários, caches de shader, Lixeira e artefatos dev.", 13.5, MUTED, Align::Center, Weight::Regular);
    } else {
        let row_h = 74.0;
        ui.begin_scroll("cln-list", list, cats.len() as f32 * (row_h + 8.0));
        let mut toggle: Option<usize> = None;
        for (i, c) in cats.iter().enumerate() {
            let r = rect(list.x, list.y + i as f32 * (row_h + 8.0), list.w, row_h);
            let hov = ui.is_hover(r);
            ui.c.round(r, 9.0, if c.checked { CARD2 } else if hov { CARD2.alpha(0.7) } else { BG });
            ui.c.round_line(r, 9.0, if c.checked { ACCENT.alpha(0.38) } else { BORDER }, 1.0);

            let bx = rect(r.x + 14.0, r.y + (r.h - 18.0) / 2.0, 18.0, 18.0);
            if c.checked {
                ui.c.round(bx, 4.0, ACCENT);
                ui.c.icon(bx.x + 1.0, bx.y + 1.0, 16.0, &[&[(6.0, 12.5), (10.0, 16.5), (18.0, 7.5)]], ON_ACCENT);
            } else {
                ui.c.round(bx, 4.0, BG);
                ui.c.round_line(bx, 4.0, BORDER2, 1.2);
            }
            if ui.hit(&format!("cln-c{i}"), r) && busy == 0 {
                toggle = Some(i);
            }

            let tx = r.x + 44.0;
            let right_w = 156.0;
            let tw = (r.w - 58.0 - right_w).max(120.0);
            let is_optin = c.id == cleaner::CategoryId::DevArtifacts;
            let badge_w = if is_optin { (measure("Opt-in", 11.0, Weight::Semibold, None).0 + 22.0).max(56.0) } else { 0.0 };
            ui.c.text_fit(rect(tx, r.y + 10.0, (tw - badge_w).max(80.0), 22.0), &c.name, 14.0, TEXT, Align::Left, Weight::Semibold);
            if is_optin {
                let nw = measure(&c.name, 14.0, Weight::Semibold, None).0.min((tw - badge_w).max(80.0));
                ui.badge(tx + nw + 8.0, r.y + 11.0, 19.0, "Opt-in", WARN);
            }
            ui.c.text_fit(rect(tx, r.y + 34.0, tw, 30.0), &c.desc, 12.0, MUTED, Align::Left, Weight::Regular);

            let rx = r.right() - right_w - 14.0;
            ui.c.text_fit_raw(rect(rx, r.y + 14.0, right_w, 22.0), &fmt_size(c.bytes), 15.0, if c.bytes > 0 { TEXT } else { MUTED }, Align::Right, Weight::Semibold);
            let sub_cnt = if c.needs_admin && !app.elevated {
                format!("{} itens · admin parcial", c.files)
            } else {
                format!("{} itens", c.files)
            };
            ui.c.text_fit(rect(rx, r.y + 38.0, right_w, 18.0), &sub_cnt, 11.5, MUTED, Align::Right, Weight::Regular);
        }
        ui.end_scroll();
        if let Some(i) = toggle {
            ST.with(|st| {
                if let Some(c) = st.borrow_mut().clean_cats.get_mut(i) {
                    c.checked = !c.checked;
                }
            });
        }
    }

    if ui.answered("an-clean-go") {
        start_clean_exec(hub);
    }
}

fn draw_duplicates(ui: &mut Ui, app: &mut App, scan: Option<&Scan>, area: Rect) {
    let Some(s) = scan else {
        ui.card(area);
        ui.c.text(
            rect(area.x + 20.0, area.y + area.h / 2.0 - 20.0, area.w - 40.0, 24.0),
            "Analise um disco primeiro para procurar arquivos duplicados.",
            14.5,
            TEXT2,
            Align::Center,
            Weight::Semibold,
        );
        ui.c.text(
            rect(area.x + 20.0, area.y + area.h / 2.0 + 8.0, area.w - 40.0, 20.0),
            "O localizador em 3 etapas pula arquivos na nuvem (0 B em disco) sem hidratar nada.",
            12.5,
            MUTED,
            Align::Center,
            Weight::Regular,
        );
        return;
    };

    let hub = app.hub.0 as isize;
    let deleting = app.scan_del.running.load(Ordering::Acquire);
    let (running, stage, done, total, mut min_idx, groups, picked, searched) = ST.with(|st| {
        let mut st = st.borrow_mut();
        if st.dup_searched && st.dup_scan_ver != s.version {
            st.dup_scan_ver = 0;
            st.dup_groups = Arc::new(Vec::new());
            st.dup_picked.clear();
            st.dup_searched = false;
        }
        (
            st.dup_prog.running.load(Ordering::Acquire),
            st.dup_prog.stage.load(Ordering::Relaxed),
            st.dup_prog.done.load(Ordering::Relaxed),
            st.dup_prog.total.load(Ordering::Relaxed),
            st.dup_min_idx,
            Arc::clone(&st.dup_groups),
            st.dup_picked.clone(),
            st.dup_searched,
        )
    });

    let total_reclaim: u64 = groups.iter().map(|g| g.reclaimable()).sum();
    let picked_bytes: u64 = groups
        .iter()
        .flat_map(|g| g.files.iter().map(move |f| (f.node_id, g.size)))
        .filter(|(id, _)| picked.contains(id))
        .map(|(_, sz)| sz)
        .sum();

    let kpi_h = 72.0;
    let kw = (area.w - 36.0) / 4.0;
    let stage_lbl = match stage {
        1 => "Etapa 1/3 · Tamanho",
        2 => "Etapa 2/3 · 2×4 KiB",
        3 => "Etapa 3/3 · SHA-256",
        _ => "Pronto",
    };
    let kpis = [
        ("Grupos duplicados", groups.len().to_string(), crate::i18n::tr(&format!("Disco {}:", s.drive)).into_owned(), ACCENT),
        ("Espaço recuperável", fmt_size(total_reclaim), crate::i18n::tr("Mantendo 1 cópia por grupo").into_owned(), WARN),
        ("Selecionados", picked.len().to_string(), fmt_size(picked_bytes), if !picked.is_empty() { REC } else { MUTED }),
        ("Motor 3 etapas", if running { crate::i18n::tr(stage_lbl).into_owned() } else { "SHA-256 CNG".to_string() }, crate::i18n::tr("Pula nuvem automaticamente").into_owned(), OK),
    ];
    for (i, (lbl, val, sub, col)) in kpis.iter().enumerate() {
        ui.kpi_card(rect(area.x + i as f32 * (kw + 12.0), area.y, kw, kpi_h), lbl, val, sub, *col);
    }

    let card = rect(area.x, area.y + kpi_h + 12.0, area.w, (area.h - kpi_h - 12.0).max(200.0));
    ui.card(card);

    // Barra superior de busca + barra secundária de seleção (evita qualquer sobreposição em janelas estreitas).
    let bar_y = card.y + 12.0;
    if ui.segment("dup-min", card.x + 14.0, bar_y, 32.0, &DUP_MIN_LABELS, &mut min_idx) && !running {
        ST.with(|st| st.borrow_mut().dup_min_idx = min_idx);
    }
    let seg_w = Ui::segment_width(&DUP_MIN_LABELS);
    let mut bx = card.x + 14.0 + seg_w + 10.0;
    if running {
        if ui.button_tone("dup-cancel", rect(bx, bar_y, 118.0, 32.0), "Cancelar", REC, true) {
            ST.with(|st| st.borrow().dup_prog.cancel.store(true, Ordering::Relaxed));
        }
        bx += 126.0;
        let frac = if total > 0 { (done as f32 / total as f32).clamp(0.0, 1.0) } else { 0.1 };
        let pw = (card.right() - 16.0 - bx).max(80.0);
        ui.progress_bar(rect(bx, bar_y + 12.0, pw, 8.0), frac, ACCENT);
    } else {
        if ui.button_prism("dup-go", rect(bx, bar_y, 168.0, 32.0), "Procurar duplicados", !deleting) {
            start_dup_scan(app.scan.clone(), hub);
        }
        let del_w = 152.0;
        let del_lbl = if deleting {
            "Apagando…".to_string()
        } else {
            format!("Lixeira ({})", picked.len())
        };
        if ui.button_tone("dup-del", rect(card.right() - 14.0 - del_w, bar_y, del_w, 32.0), &del_lbl, REC, !picked.is_empty() && !deleting) {
            ui.ask(
                "an-dup-del",
                "Enviar duplicados para a Lixeira?",
                &format!("{} arquivos selecionados ({}) serão enviados para a Lixeira.", picked.len(), fmt_size(picked_bytes)),
            );
        }
    }

    let has_actions = !running && !groups.is_empty();
    let list_y = if has_actions {
        let row2_y = bar_y + 40.0;
        let mut ax = card.x + 14.0;
        if ui.button("dup-new", rect(ax, row2_y, 152.0, 30.0), "Manter mais recente", false) {
            let pick_ids: HashSet<u32> = cleaner::select_keep_newest(&groups).into_iter().map(|(id, _, _)| id).collect();
            ST.with(|st| st.borrow_mut().dup_picked = pick_ids);
        }
        ax += 160.0;
        if ui.button("dup-old", rect(ax, row2_y, 146.0, 30.0), "Manter mais antigo", false) {
            let pick_ids: HashSet<u32> = cleaner::select_keep_oldest(&groups).into_iter().map(|(id, _, _)| id).collect();
            ST.with(|st| st.borrow_mut().dup_picked = pick_ids);
        }
        ax += 154.0;
        if !picked.is_empty() && ui.button("dup-clr", rect(ax, row2_y, 118.0, 30.0), "Limpar seleção", false) {
            ST.with(|st| st.borrow_mut().dup_picked.clear());
        }
        row2_y + 38.0
    } else {
        card.y + 56.0
    };

    let list = rect(card.x + 12.0, list_y, card.w - 24.0, (card.bottom() - 12.0 - list_y).max(80.0));
    if groups.is_empty() {
        let msg = if running {
            format!("{stage_lbl} ({done}/{total})")
        } else if searched {
            "Nenhum arquivo duplicado encontrado acima do tamanho mínimo escolhido.".to_string()
        } else {
            "Escolha o tamanho mínimo e clique em Procurar duplicados.".to_string()
        };
        ui.c.text(list, &msg, 13.5, MUTED, Align::Center, Weight::Regular);
    } else {
        // Achata cabeçalhos de grupo + linhas de arquivo para scroll virtual rápido.
        enum DupRow {
            Group(usize),
            File(usize, usize),
        }
        let mut rows = Vec::new();
        for (gi, g) in groups.iter().enumerate() {
            rows.push(DupRow::Group(gi));
            for fi in 0..g.files.len() {
                rows.push(DupRow::File(gi, fi));
            }
        }
        const DR_H: f32 = 34.0;
        ui.begin_rows("dup-list", list, rows.len() as f32 * DR_H);
        let first = (ui.scroll_y() / DR_H) as usize;
        let last = (first + (list.h / DR_H) as usize + 2).min(rows.len());
        let mut toggle_id: Option<u32> = None;
        for (idx, row) in rows.iter().enumerate().take(last).skip(first) {
            let y = list.y + idx as f32 * DR_H;
            let r = rect(list.x, y, list.w, DR_H - 2.0);
            match *row {
                DupRow::Group(gi) => {
                    let g = &groups[gi];
                    ui.c.round(r, 6.0, BG);
                    ui.c.round_line(r, 6.0, BORDER, 1.0);
                    let hash_hex = format!("{:02x}{:02x}{:02x}{:02x}", g.hash[0], g.hash[1], g.hash[2], g.hash[3]);
                    let title = format!(
                        "{} cópias · {} cada · {} recuperáveis · SHA-256 {hash_hex}…",
                        g.files.len(),
                        fmt_size(g.size),
                        fmt_size(g.reclaimable())
                    );
                    ui.c.text_fit(r.inset_xy(10.0, 0.0), &title, 12.5, ACCENT, Align::Left, Weight::Semibold);
                }
                DupRow::File(gi, fi) => {
                    let g = &groups[gi];
                    let f = &g.files[fi];
                    let is_sel = picked.contains(&f.node_id);
                    if is_sel {
                        ui.c.round(r, 6.0, REC.alpha(0.14));
                        ui.c.round_line(r, 6.0, REC.alpha(0.45), 1.0);
                    } else if ui.is_hover(r) {
                        ui.c.round(r, 6.0, CARD2);
                    }
                    let bx = rect(r.x + 12.0, r.y + 8.0, 16.0, 16.0);
                    if is_sel {
                        ui.c.round(bx, 4.0, REC);
                        ui.c.icon(bx.x, bx.y, 16.0, &[&[(6.0, 12.5), (10.0, 16.5), (18.0, 7.5)]], ON_ACCENT);
                    } else {
                        ui.c.round(bx, 4.0, BG);
                        ui.c.round_line(bx, 4.0, BORDER2, 1.1);
                    }
                    let exp_r = rect(r.right() - 88.0, r.y + 4.0, 80.0, 24.0);
                    let mut exp_hit = false;
                    if ui.button(&format!("dup-exp-{gi}-{fi}"), exp_r, "Abrir", false) {
                        open_in_explorer(&f.path, true);
                        exp_hit = true;
                    }
                    if !exp_hit && ui.hit(&format!("dup-f-{gi}-{fi}"), rect(r.x, r.y, r.w - 94.0, r.h)) {
                        toggle_id = Some(f.node_id);
                    }
                    let line = if fi == 0 {
                        format!("{} · {}", f.path, crate::i18n::tr("mais recente"))
                    } else {
                        f.path.clone()
                    };
                    ui.c.text_fit_raw(rect(r.x + 36.0, r.y, (r.w - 134.0).max(80.0), r.h), &line, 12.5, if is_sel { TEXT } else { TEXT2 }, Align::Left, Weight::Regular);
                }
            }
        }
        ui.end_scroll();
        if let Some(id) = toggle_id {
            ST.with(|st| {
                let mut st = st.borrow_mut();
                if !st.dup_picked.remove(&id) {
                    st.dup_picked.insert(id);
                }
            });
        }
    }

    if ui.answered("an-dup-del") && !deleting {
        let items: Vec<(u32, String, u64)> = groups
            .iter()
            .flat_map(|g| g.files.iter().map(move |f| (f.node_id, f.path.clone(), g.size)))
            .filter(|(id, p, _)| picked.contains(id) && !mft::protected(p))
            .collect();
        if !items.is_empty() {
            ST.with(|st| st.borrow_mut().pending_recycle = Some((s.version, items)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_delete_updates_scan_and_selection() {
        let dir = std::env::temp_dir().join(format!("prisma-analyze-del-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f1 = dir.join("a.bin");
        let f2 = dir.join("b.bin");
        let f3 = dir.join("c.bin");
        std::fs::write(&f1, vec![1u8; 200]).unwrap();
        std::fs::write(&f2, vec![2u8; 300]).unwrap();
        std::fs::write(&f3, vec![3u8; 400]).unwrap();

        let scan = mft::scan_dir_for_test(&dir);
        let ver = scan.version;
        let find_file = |name: &str| scan.children(scan.root).iter().copied().find(|&id| scan.name(id) == name).unwrap();
        let id1 = find_file("a.bin");
        let id2 = find_file("b.bin");
        let id3 = find_file("c.bin");
        let missing_id = 9999u32;

        let shared = Arc::new(DeleteShared::default());
        let items = vec![
            (id1, f1.to_string_lossy().into_owned(), 200),
            (missing_id, dir.join("nao_existe.bin").to_string_lossy().into_owned(), 50),
            (id2, f2.to_string_lossy().into_owned(), 300),
        ];
        assert!(start_delete_with(items, false, ver, shared.clone(), 0, os_delete));
        // Segunda tentativa concorrente é ignorada enquanto roda.
        assert!(!start_delete_with(vec![(id3, f3.to_string_lossy().into_owned(), 400)], false, ver, shared.clone(), 0, os_delete));

        for _ in 0..200 {
            if !shared.running.load(Ordering::Acquire) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!shared.running.load(Ordering::Acquire));
        assert_eq!(shared.done.load(Ordering::Relaxed), 3);
        assert_eq!(shared.total.load(Ordering::Relaxed), 3);

        let res = shared.result.lock().unwrap().take().unwrap();
        assert_eq!(res.removed_ids, vec![id1, id2]);
        assert_eq!(res.freed, 500);
        assert_eq!(res.fails.len(), 1);
        assert!(!f1.exists() && !f2.exists() && f3.exists());

        // Atualiza a árvore e limpa a seleção dos arquivos apagados pelo caminho real de produção.
        let mut scan_opt = Some(scan);
        let mut pick = vec![id1, id2, id3];
        let mut sel = Some(id1);
        let mut anchor = 2usize;
        apply_delete_to_state(&mut scan_opt, &mut sel, &mut pick, &mut anchor, &res);
        let scan = scan_opt.unwrap();

        assert!(!scan.exists(id1));
        assert!(!scan.exists(id2));
        assert!(scan.exists(id3));
        assert_eq!(scan.nodes[scan.root as usize].size, 400);
        assert_eq!(sel, None);
        assert_eq!(pick, vec![id3]);
        assert_eq!(anchor, 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn breadcrumb_chain_walks_nested_folders_from_root() {
        let dir = std::env::temp_dir().join(format!("prisma-analyze-bc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let sub = dir.join("Jogos").join("Recomp");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("dados.bin"), vec![0u8; 64]).unwrap();

        let scan = mft::scan_dir_for_test(&dir);
        let jogos = scan.children(scan.root).iter().copied().find(|&id| scan.name(id) == "Jogos").unwrap();
        let recomp = scan.children(jogos).iter().copied().find(|&id| scan.name(id) == "Recomp").unwrap();
        let chain = breadcrumb_chain(&scan, recomp);
        assert_eq!(chain.len(), 3);
        assert_eq!(chain[0].0, scan.root);
        assert_eq!(chain[1], (jogos, "Jogos".to_string()));
        assert_eq!(chain[2], (recomp, "Recomp".to_string()));

        let _ = std::fs::remove_dir_all(&dir);
    }
}

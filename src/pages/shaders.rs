//! Shaders: filtros do RetroArch (.slangp) por cima dos jogos, um perfil por jogo. O motor é outro processo
//! (`--shader-profile=`, `--shader-preview=`); esta página edita o perfil, baixa a biblioteca e liga e desliga.
//! Contrato com o motor: research_notes/Shaders/implementacao.md.

use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use super::picker::Target;
use super::*;
use crate::shader_profile::{self as sp, params, Keys, Param, Pass, Profile, ShadersExtConfig};

const ZIP_URL: &str = "https://github.com/libretro/slang-shaders/archive/refs/heads/master.zip";
const KEY_NAMES: [&str; 4] = ["Liga / desliga", "Menu no jogo", "Próximo perfil", "Comparar (segurar)"];
const INPUTS: [(&str, &str); 8] = [("auto", "Automática"), ("full", "Original"), ("240", "240 linhas"), ("480", "480 linhas"), ("720", "720 linhas"), ("d2", "÷2"), ("d3", "÷3"), ("d4", "÷4")];
/// Pedidos ao `WM_PICK_SHADER` (janelas do Windows, fora do desenho).
pub const PICK_EXE: usize = 0;
pub const PICK_IMAGE: usize = 1;
pub const PICK_IMPORT: usize = 2;

static PACK_GEN: AtomicU64 = AtomicU64::new(1);

fn pack_gen() -> u64 {
    PACK_GEN.load(Ordering::Acquire)
}

fn bump_pack_gen() {
    PACK_GEN.fetch_add(1, Ordering::AcqRel);
}

struct QuickPack {
    id: &'static str,
    label: &'static str,
    candidates: &'static [&'static str],
}

const QUICK_PACKS: [QuickPack; 4] = [
    QuickPack {
        id: "crt",
        label: "CRT Clássico",
        candidates: &[
            "crt\\crt-lottes.slangp",
            "crt\\crt-geom.slangp",
            "crt\\crt-easymode.slangp",
            "crt\\crt-pi.slangp",
        ],
    },
    QuickPack {
        id: "pixel",
        label: "Pixel Art Nítido",
        candidates: &[
            "pixel-art-scaling\\sharp-bilinear-simple.slangp",
            "pixel-art-scaling\\sharp-bilinear.slangp",
            "pixel-art-scaling\\pixellate.slangp",
            "interpolation\\sharp-bilinear-simple.slangp",
        ],
    },
    QuickPack {
        id: "sharp3d",
        label: "Nitidez 3D",
        candidates: &[
            "edge-smoothing\\fsr\\fsr.slangp",
            "sharpen\\adaptive-sharpen.slangp",
            "sharpen\\fast-sharpen.slangp",
            "edge-smoothing\\nis\\nis.slangp",
        ],
    },
    QuickPack {
        id: "vhs",
        label: "VHS / NTSC",
        candidates: &[
            "vhs\\vhs.slangp",
            "ntsc\\ntsc-adaptive.slangp",
            "crt\\crt-royale-ntsc-composite.slangp",
            "ntsc\\ntsc-320px-svideo.slangp",
        ],
    },
];

/// Normalização em minúsculas sem acentos para busca rápida sem alocações por quadro.
fn fold_search(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars().flat_map(char::to_lowercase) {
        let mapped = match ch {
            'á' | 'à' | 'â' | 'ã' | 'ä' | 'å' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            'ý' | 'ÿ' => 'y',
            other => other,
        };
        out.push(mapped);
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BrowseFilter {
    All,
    Favorites,
    Recents,
}

struct BrowseEntry {
    rel: String,
    short: String,
    dir: String,
    search_key: String,
    is_slangp: bool,
}

struct Browse {
    /// Carregar preset: troca todos os passes pelo escolhido.
    replace: bool,
    dir: usize,
    file: Option<String>,
    q: String,
    filter: BrowseFilter,
    cached_pack_gen: u64,
    entries: Vec<BrowseEntry>,
    dirs: Vec<(String, usize)>,
    filtered_key: (u64, u8, usize, String, u64),
    filtered: Vec<usize>,
}

impl Browse {
    fn new(replace: bool) -> Self {
        Self {
            replace,
            dir: 0,
            file: None,
            q: String::new(),
            filter: BrowseFilter::All,
            cached_pack_gen: 0,
            entries: Vec::new(),
            dirs: Vec::new(),
            filtered_key: (u64::MAX, u8::MAX, usize::MAX, String::new(), u64::MAX),
            filtered: Vec::new(),
        }
    }

    fn rebuild_catalog(&mut self, lib_list: &[String], user_list: Vec<String>, pgen: u64) {
        self.entries.clear();
        self.entries.reserve(lib_list.len() + user_list.len());
        let mut push_one = |rel: String| {
            let dir = top_dir(&rel).to_string();
            let short = rel.split_once('\\').map_or_else(|| rel.clone(), |x| x.1.to_string());
            let search_key = fold_search(&rel);
            let is_slangp = search_key.ends_with(".slangp");
            self.entries.push(BrowseEntry { rel, short, dir, search_key, is_slangp });
        };
        for f in lib_list {
            push_one(f.clone());
        }
        for f in user_list {
            push_one(f);
        }
        let mut dirs: Vec<(String, usize)> = Vec::new();
        for e in &self.entries {
            match dirs.last_mut() {
                Some(l) if l.0 == e.dir => l.1 += 1,
                _ => dirs.push((e.dir.clone(), 1)),
            }
        }
        dirs.sort_by_key(|d| d.0.to_lowercase());
        dirs.dedup_by(|a, b| {
            let same = a.0 == b.0;
            if same {
                b.1 += a.1;
            }
            same
        });
        self.dirs = dirs;
        if self.dir >= self.dirs.len() {
            self.dir = 0;
        }
        self.cached_pack_gen = pgen;
        self.filtered_key.0 = u64::MAX;
    }

    fn ensure_filtered(&mut self, pgen: u64, favs_gen: u64, ext: &ShadersExtConfig) {
        let q_trim = self.q.trim();
        let mode = self.filter as u8;
        if self.filtered_key.0 == pgen
            && self.filtered_key.1 == mode
            && self.filtered_key.2 == self.dir
            && self.filtered_key.4 == favs_gen
            && self.filtered_key.3 == q_trim
        {
            return;
        }
        let q_fold = fold_search(q_trim);
        let searching = !q_fold.is_empty();
        self.filtered.clear();
        match self.filter {
            BrowseFilter::All => {
                if searching {
                    for (i, e) in self.entries.iter().enumerate() {
                        if e.search_key.contains(&q_fold) {
                            self.filtered.push(i);
                        }
                    }
                } else {
                    let cur = self.dirs.get(self.dir).map(|d| d.0.as_str()).unwrap_or("");
                    for (i, e) in self.entries.iter().enumerate() {
                        if e.dir == cur {
                            self.filtered.push(i);
                        }
                    }
                }
            }
            BrowseFilter::Favorites => {
                for (i, e) in self.entries.iter().enumerate() {
                    if ext.is_favorite(&e.rel) && (!searching || e.search_key.contains(&q_fold)) {
                        self.filtered.push(i);
                    }
                }
            }
            BrowseFilter::Recents => {
                for rec in &ext.recents {
                    if let Some(i) = self.entries.iter().position(|e| e.rel.eq_ignore_ascii_case(rec)) {
                        if !searching || self.entries[i].search_key.contains(&q_fold) {
                            self.filtered.push(i);
                        }
                    }
                }
            }
        }
        self.filtered_key.0 = pgen;
        self.filtered_key.1 = mode;
        self.filtered_key.2 = self.dir;
        self.filtered_key.3.clear();
        self.filtered_key.3.push_str(q_trim);
        self.filtered_key.4 = favs_gen;
    }
}

#[derive(Default)]
struct St {
    /// 0 = Perfis de jogos, 1 = Editor, 2 = Biblioteca & Atalhos.
    tab: usize,
    /// Busca e filtro rápido da aba Perfis de jogos (0 Todos, 1 Ligados, 2 Injeção, 3 Por cima, 4 Anti-cheat).
    game_q: String,
    game_filter: usize,
    profiles: Vec<(PathBuf, Profile)>,
    /// Cache de `meter::anti_cheat` paralelo a `profiles` (evita I/O de disco a cada quadro).
    anti_cheats: Vec<bool>,
    sel: usize,
    /// Como estava ao abrir ou no último Salvar perfil: Descartar volta a ele.
    saved: Option<Profile>,
    /// Mudança ainda não gravada (deslizante): grava um pouco depois, não a cada passo do arraste.
    save_at: Option<Instant>,
    /// Data do arquivo no último gravar ou ler: outra data é o menu do jogo mexendo.
    mtime: Option<std::time::SystemTime>,
    params: Vec<Param>,
    params_of: Vec<Pass>,
    pass: usize,
    q: String,
    only_changed: bool,
    browse: Option<Browse>,
    /// Salvar como preset: o nome sendo escrito.
    naming: Option<String>,
    /// Presets da biblioteca, caminhos relativos com `\`.
    lib: Option<Vec<String>>,
    /// Favoritos e recentes persistidos em `<data_dir>\shaders_ext.json`.
    ext: ShadersExtConfig,
    ext_mtime: Option<std::time::SystemTime>,
    favs_gen: u64,
    /// Caminho do perfil de origem quando "Clonar para outro jogo…" está aguardando escolha de destino.
    clone_from: Option<PathBuf>,
    /// Resolução em cache dos 4 presets curados de início rápido (keyed por `PACK_GEN`).
    quick_resolved: Option<(u64, [Option<String>; 4])>,
    /// Arquivos que o último preset importado pede e não existem.
    missing: Vec<String>,
    anti_cheat: bool,
    hdr: bool,
    loaded: bool,
    left_h: f32,
}

static ST: Mutex<Option<St>> = Mutex::new(None);

#[derive(Default)]
struct Dl {
    on: bool,
    got: usize,
    total: usize,
    extracting: bool,
    extracted_done: bool,
    err: bool,
    /// Motivo da falha, no download do modo Injeção.
    why: &'static str,
}
static DL: Mutex<Dl> = Mutex::new(Dl { on: false, got: 0, total: 0, extracting: false, extracted_done: false, err: false, why: "" });
/// Download do modo Injeção (`shader::files`).
static INJ: Mutex<Dl> = Mutex::new(Dl { on: false, got: 0, total: 0, extracting: false, extracted_done: false, err: false, why: "" });

/// Motores rodando: perfil, processo e se já terminou com o jogo ainda aberto (não volta a iniciar até o
/// jogo fechar).
struct Run {
    profile: PathBuf,
    /// Sem processo: anti-cheat, não inicia (e não lê a pasta do jogo de novo) até ele fechar.
    child: Option<Child>,
    ended: bool,
}
static RUNS: Mutex<Vec<Run>> = Mutex::new(Vec::new());
static PREVIEW: Mutex<Option<Child>> = Mutex::new(None);
static JOB: Mutex<isize> = Mutex::new(0);

fn st() -> std::sync::MutexGuard<'static, Option<St>> {
    ST.lock().unwrap_or_else(|e| e.into_inner())
}

fn mtime(p: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

impl St {
    fn cur(&mut self) -> Option<&mut Profile> {
        self.profiles.get_mut(self.sel).map(|p| &mut p.1)
    }

    /// Sincroniza `shaders_ext.json` caso o menu no jogo (outro processo) tenha gravado recentes.
    fn sync_ext(&mut self) {
        let p = sp::ext_config_path();
        let cur = mtime(&p);
        if cur != self.ext_mtime {
            self.ext = ShadersExtConfig::load_from(&p);
            self.ext_mtime = cur;
            self.favs_gen = self.favs_gen.wrapping_add(1);
        }
    }

    fn record_recent(&mut self, rel: &str) {
        self.sync_ext();
        self.ext.record_recent(rel);
        self.favs_gen = self.favs_gen.wrapping_add(1);
        let p = sp::ext_config_path();
        if self.ext.save_to(&p).is_ok() {
            self.ext_mtime = mtime(&p);
        }
    }

    fn select(&mut self, i: usize) {
        self.flush();
        self.clone_from = None;
        self.sel = i.min(self.profiles.len().saturating_sub(1));
        let (path, p) = match self.profiles.get(self.sel) {
            Some((path, p)) => (path.clone(), p.clone()),
            None => return,
        };
        self.anti_cheat = self
            .anti_cheats
            .get(self.sel)
            .copied()
            .unwrap_or_else(|| crate::meter::anti_cheat(&p.exe.to_string_lossy()));
        self.mtime = mtime(&path);
        self.pass = p.passes.len().saturating_sub(1);
        self.missing.clear();
        self.naming = None;
        self.saved = Some(p);
    }

    fn changed(&mut self) {
        self.save_at.get_or_insert_with(Instant::now);
    }

    /// Grava já o que estiver pendente.
    fn flush(&mut self) {
        if self.save_at.take().is_some() {
            if let Some((path, p)) = self.profiles.get(self.sel) {
                if sp::save_game(p, path).is_ok() {
                    self.mtime = mtime(path);
                }
            }
        }
    }
}

/// Lê de novo os perfis, mantendo o escolhido pelo arquivo.
fn reload(st: &mut St, pick: Option<&Path>) {
    st.flush();
    let keep = pick.map(Path::to_path_buf).or_else(|| st.profiles.get(st.sel).map(|p| p.0.clone()));
    st.profiles = sp::load_all_cached().to_vec();
    st.anti_cheats = st
        .profiles
        .iter()
        .map(|(_, p)| crate::meter::anti_cheat(&p.exe.to_string_lossy()))
        .collect();
    let i = keep.and_then(|k| st.profiles.iter().position(|p| p.0 == k)).unwrap_or(0);
    st.select(i);
}

fn monitor_hdr() -> bool {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTOPRIMARY};
    crate::capture::monitor_color(unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) }).hdr
}

/// `teclas.txt`, que o motor lê: o mesmo `mods,vk` do config.
fn write_keys(app: &App) {
    let [toggle, menu, next, compare] = app.cfg.hk_shader;
    let _ = Keys { toggle, menu, next, compare }.save(&sp::keys_path());
}

/// Algum perfil existe: só então o atalho liga/desliga ocupa a combinação no Windows.
pub fn in_use() -> bool {
    !sp::load_all_cached().is_empty()
}

/// Jogo escolhido na lista de programas ou pelo .exe: cria o perfil (se não houver) e abre.
/// Quando `clone_from` está armado ("Clonar para outro jogo…"), clona passes e parâmetros do perfil de origem.
pub fn add_game(app: &mut App, path: &str) {
    let exe = Path::new(path);
    let file = sp::path_for(exe);
    let clone_src = st().as_mut().and_then(|s| {
        let src = s.clone_from.take();
        (app.page == Page::Shaders).then_some(src).flatten()
    });
    if let Some(src) = clone_src {
        if src == file {
            app.toast.info("Escolha um jogo diferente do perfil atual");
            return;
        }
        let name = app_name(&crate::sys::procs::exe_name(path)).to_string();
        if sp::clone_profile(&src, &file, exe, &name).is_err() {
            app.toast.info("Não deu para clonar o perfil");
            return;
        }
        if !sp::keys_path().exists() {
            write_keys(app);
        }
        app.register_hotkeys();
        let mut g = st();
        let s = g.get_or_insert_with(St::default);
        reload(s, Some(&file));
        s.tab = 1;
        app.toast.info(&crate::i18n::tr("Perfil clonado para {}").replace("{}", &name));
        return;
    }
    if !file.exists() {
        let name = app_name(&crate::sys::procs::exe_name(path)).to_string();
        let p = Profile { name, exe: exe.to_path_buf(), ..Profile::default() };
        if sp::save_game(&p, &file).is_err() {
            app.toast.info("Não deu para gravar o perfil");
            return;
        }
        if !sp::keys_path().exists() {
            write_keys(app);
        }
        app.register_hotkeys();
    }
    let mut g = st();
    let s = g.get_or_insert_with(St::default);
    reload(s, Some(&file));
    s.tab = 1;
}

/// Atalho liga/desliga: alterna o perfil do jogo em foco.
pub fn toggle_focused(app: &mut App) {
    let Some((_, _, exe)) = app.fg_info() else { return };
    let path = sp::path_for(Path::new(&exe));
    let Ok(mut p) = Profile::load(&path) else {
        let key = app.cfg.hk_shader[1].label();
        app.toast.info(&crate::i18n::tr("Este jogo não tem perfil de shader: {} abre o menu e cria um").replace("{}", &key));
        return;
    };
    p.on = !p.on;
    if sp::save_game(&p, &path).is_err() {
        return;
    }
    app.toast.info(if p.on { "Shader ligado" } else { "Shader desligado" });
    if let Some(s) = st().as_mut() {
        if let Some(e) = s.profiles.iter_mut().find(|e| e.0 == path) {
            e.1.on = p.on;
        }
        if s.profiles.get(s.sel).is_some_and(|e| e.0 == path) {
            s.mtime = mtime(&path);
        }
    }
    app.invalidate();
}

/// Atalho do menu num jogo sem perfil (ou com ele desligado): cria o perfil ligado, no modo padrão, com o nome do
/// catálogo ou o título da janela, e abre o motor já com o menu. Com o motor rodando, quem abre o menu é ele.
pub fn menu_focused(app: &mut App) {
    let Some((hwnd, pid, exe)) = app.fg_info() else { return };
    // Nem o Windows (Explorer incluído) nem o Prisma (este ou outra cópia, como o motor de outro perfil).
    let me = std::env::current_exe().ok().and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or_default();
    if pid == std::process::id() || exe.eq_ignore_ascii_case(&me) || crate::optimizer::is_system(&exe) {
        return;
    }
    let Some(full) = crate::sys::procs::image_path(pid) else { return };
    let path = sp::path_for(Path::new(&full));
    if running(&path) {
        if crate::app::uses_hook_only(app.cfg.hk_shader[1]) {
            let _ = crate::shader::cost::ask_menu(pid);
        }
        return;
    }
    if crate::meter::anti_cheat(&full) {
        app.toast.info("Jogo com anti-cheat: o shader não entra nele");
        return;
    }
    let new = !path.exists();
    let mut p = if new {
        let low = full.to_lowercase();
        let title = crate::sys::procs::window_title(hwnd);
        let name = crate::sys::stores::games().into_iter().find(|e| e.path.to_lowercase() == low).map(|e| e.name).or_else(|| (!title.trim().is_empty()).then(|| title.trim().to_string()));
        Profile { name: name.unwrap_or_else(|| app_name(&exe).to_string()), exe: full.clone().into(), ..Profile::default() }
    } else {
        match Profile::load(&path) {
            Ok(p) => p,
            Err(_) => return,
        }
    };
    p.on = true;
    if sp::save_game(&p, &path).is_err() {
        app.toast.info("Não deu para gravar o perfil");
        return;
    }
    if !sp::keys_path().exists() {
        write_keys(app);
    }
    if new {
        // O liga/desliga passa a valer: agora há perfil.
        app.register_hotkeys();
        app.toast.info(&crate::i18n::tr("Perfil de shader criado: {}").replace("{}", &p.name));
    }
    let log = format!("{}.log", path.file_stem().unwrap_or_default().to_string_lossy());
    let mut runs = RUNS.lock().unwrap_or_else(|e| e.into_inner());
    for r in runs.iter_mut().filter(|r| r.profile == path) {
        if let Some(c) = r.child.take() {
            stop(c);
        }
    }
    runs.retain(|r| r.profile != path);
    if let Some(child) = spawn(&[format!("--shader-profile={}", path.display()), "--shader-menu".into()], &log) {
        runs.push(Run { profile: path.clone(), child: Some(child), ended: false });
    }
    drop(runs);
    if let Some(s) = st().as_mut() {
        reload(s, Some(&path));
    }
    app.invalidate();
}

/// Resposta das janelas do Windows (`WM_PICK_SHADER`).
pub fn picked(app: &mut App, kind: usize, path: String) {
    match kind {
        PICK_EXE => add_game(app, &path),
        PICK_IMAGE => {
            if let Some(s) = st().as_mut() {
                preview(s, &path);
            }
        }
        _ => import(app, Path::new(&path)),
    }
}

/// Importar preset: copia para `shaders\` com os caminhos na biblioteca e troca os passes por ele, como o
/// Carregar preset.
fn import(app: &mut App, from: &Path) {
    let (to, missing) = match sp::import(from, &sp::root()) {
        Ok(x) => x,
        Err(e) => {
            crate::config::log(&format!("shader: importar {}: {e}", from.display()));
            app.toast.info("Não deu para importar o preset");
            return;
        }
    };
    let mut g = st();
    let Some(s) = g.as_mut() else { return };
    let rel_recent = sp::preset_rel_key(&to);
    let Some(c) = s.cur() else { return };
    c.passes.clear();
    c.params.clear();
    sp::add_pass(c, to);
    s.pass = 0;
    s.missing = missing;
    s.lib = None;
    bump_pack_gen();
    if let Some(rel) = rel_recent {
        s.record_recent(&rel);
    }
    s.changed();
    s.flush();
    app.toast.info("Preset importado");
}

fn job() -> windows::Win32::Foundation::HANDLE {
    use windows::Win32::System::JobObjects::*;
    let mut j = JOB.lock().unwrap_or_else(|e| e.into_inner());
    if *j == 0 {
        unsafe {
            if let Ok(h) = CreateJobObjectW(None, None) {
                let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                // O motor fecha junto com o Prisma.
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let _ = SetInformationJobObject(h, JobObjectExtendedLimitInformation, &info as *const _ as *const _, std::mem::size_of_val(&info) as u32);
                *j = h.0 as isize;
            }
        }
    }
    windows::Win32::Foundation::HANDLE(*j as *mut _)
}

/// Inicia o próprio Prisma com `args`, sem console; o que ele diz vai para `shaders\logs\<log>`.
fn spawn(args: &[String], log: &str) -> Option<Child> {
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    let dir = sp::root().join("logs");
    std::fs::create_dir_all(&dir).ok()?;
    let out = std::fs::File::create(dir.join(log)).ok()?;
    let err = out.try_clone().ok()?;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let child = std::process::Command::new(std::env::current_exe().ok()?).args(args).stdin(std::process::Stdio::null()).stdout(out).stderr(err).creation_flags(CREATE_NO_WINDOW).spawn().ok()?;
    unsafe {
        let _ = windows::Win32::System::JobObjects::AssignProcessToJobObject(job(), windows::Win32::Foundation::HANDLE(child.as_raw_handle()));
    }
    Some(child)
}

fn stop(mut c: Child) {
    let _ = c.kill();
    let _ = c.wait();
}

/// Testar com imagem: janela do motor com `scene`, `bars` ou o caminho de uma imagem. Recebe o `St` de quem
/// chama: o desenho já segura o `ST`, e travar de novo na mesma thread congelava a janela.
fn preview_ex(s: &mut St, img: &str, split: bool) {
    s.flush();
    let Some((path, _)) = s.profiles.get(s.sel) else { return };
    if let Some(old) = PREVIEW.lock().unwrap_or_else(|e| e.into_inner()).take() {
        stop(old);
    }
    let mut args = vec![format!("--shader-preview={},{img}", path.display())];
    if split {
        args.push("--shader-split".into());
    }
    let c = spawn(&args, "preview.log");
    *PREVIEW.lock().unwrap_or_else(|e| e.into_inner()) = c;
}

fn preview(s: &mut St, img: &str) {
    preview_ex(s, img, false);
}

/// Ciclo de vida, a cada leitura do monitor: um motor por perfil ligado cujo jogo está aberto e sem
/// anti-cheat. Com `on=0` depois de iniciado, o motor esconde e espera sozinho.
pub fn tick(app: &mut App) {
    let all = sp::load_all_cached();
    let mut runs = RUNS.lock().unwrap_or_else(|e| e.into_inner());
    if !all.is_empty() || !runs.is_empty() {
        let open: std::collections::HashSet<String> = app.snap.groups.iter().map(|g| g.exe.to_lowercase()).collect();
        let mut i = 0;
        while i < runs.len() {
            let r = &mut runs[i];
            let prof = all.iter().find(|p| p.0 == r.profile);
            let up = prof.is_some_and(|p| open.contains(&exe_of(&p.1)));
            if !up {
                if let Some(c) = runs.remove(i).child {
                    stop(c);
                }
                continue;
            }
            if !r.ended {
                if let Some(code) = r.child.as_mut().and_then(|c| c.try_wait().ok().flatten()) {
                    r.ended = true;
                    if !code.success() {
                        crate::config::log(&format!("shader: o motor de {} saiu com erro ({}); veja shaders/logs", r.profile.display(), code.code().unwrap_or(-1)));
                    }
                }
            }
            i += 1;
        }
        for (path, p) in all.iter() {
            if starts(path, p, &open) && !runs.iter().any(|r| &r.profile == path) {
                if crate::meter::anti_cheat(&p.exe.to_string_lossy()) {
                    runs.push(Run { profile: path.clone(), child: None, ended: true });
                    continue;
                }
                let log = format!("{}.log", path.file_stem().unwrap_or_default().to_string_lossy());
                if let Some(child) = spawn(&[format!("--shader-profile={}", path.display())], &log) {
                    runs.push(Run { profile: path.clone(), child: Some(child), ended: false });
                }
            }
        }
    }
    drop(runs);
    let preview_err = {
        let mut pg = PREVIEW.lock().unwrap_or_else(|e| e.into_inner());
        let exited = pg.as_mut().and_then(|c| c.try_wait().ok().flatten());
        if let Some(code) = exited {
            *pg = None;
            (!code.success()).then(|| code.code().unwrap_or(-1))
        } else {
            None
        }
    };
    if let Some(code) = preview_err {
        crate::config::log(&format!("shader: prévia saiu com erro ({code}); veja shaders/logs/preview.log"));
        app.toast.info("Não consegui abrir a prévia dessa imagem");
    }
    // Depois de uma atualização do Prisma, quem já tinha baixado a Injeção recebe a desta versão sozinho.
    static STALE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !STALE.swap(true, std::sync::atomic::Ordering::Relaxed) && crate::shader::files::stale() {
        download_inject();
    }
    if app.page != Page::Shaders || app.main.is_none() {
        return;
    }
    // O menu do jogo grava no perfil e em shaders_ext.json: a página mostra na hora.
    if let Some(s) = st().as_mut() {
        s.sync_ext();
        if let Some((path, _)) = s.profiles.get(s.sel) {
            let path = path.clone();
            if s.save_at.is_none() && mtime(&path) != s.mtime {
                if let Ok(p) = Profile::load(&path) {
                    let exe = exe_of(&p);
                    s.profiles[s.sel].1 = p;
                    s.mtime = mtime(&path);
                    sp::bump_gen();
                    crate::link::options_changed(&exe);
                }
            }
        }
    }
    app.invalidate();
}

/// Só o perfil principal (`<exe>.txt`) inicia o motor; os `<exe>*.txt` são do `next`, dentro dele.
fn starts(path: &Path, p: &Profile, open: &std::collections::HashSet<String>) -> bool {
    p.on && path == sp::path_for(&p.exe) && open.contains(&exe_of(p))
}

/// O motor lê `teclas.txt` só ao abrir: fecha os que rodam e o próximo `tick` abre de novo
/// (com a função Shaders desligada, o `tick` não roda e eles ficam fechados).
pub fn restart() {
    for c in RUNS.lock().unwrap_or_else(|e| e.into_inner()).drain(..).filter_map(|r| r.child) {
        stop(c);
    }
}

/// Recarrega perfis e `shaders_ext.json` do disco após import/undo, descartando gravações pendentes.
pub(crate) fn reload_from_disk() {
    sp::bump_gen();
    if let Some(s) = st().as_mut() {
        s.save_at = None;
        let p = sp::ext_config_path();
        s.ext = ShadersExtConfig::load_from(&p);
        s.ext_mtime = mtime(&p);
        s.favs_gen = s.favs_gen.wrapping_add(1);
        reload(s, None);
    }
}

fn exe_of(p: &Profile) -> String {
    p.exe.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default()
}

fn running(profile: &Path) -> bool {
    RUNS.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|r| r.profile == profile && !r.ended)
}

/// Baixa o zip do GitHub, extrai ao lado da biblioteca e troca só as pastas que vieram nele: o que o jogador pôs
/// lá dentro fica.
fn download(lib: PathBuf) {
    {
        let mut d = DL.lock().unwrap_or_else(|e| e.into_inner());
        if d.on {
            return;
        }
        *d = Dl { on: true, ..Dl::default() };
    }
    std::thread::spawn(move || {
        let ok = fetch(&lib).is_some();
        // Solta o DL antes do ST: o desenho pega os dois na ordem contrária.
        {
            let mut d = DL.lock().unwrap_or_else(|e| e.into_inner());
            d.on = false;
            d.extracting = false;
            d.extracted_done = false;
            d.err = !ok;
        }
        *LIB_SCAN.lock().unwrap_or_else(|e| e.into_inner()) = None;
        bump_pack_gen();
        if let Some(s) = st().as_mut() {
            s.lib = None;
            s.quick_resolved = None;
        }
    });
}

/// Baixa a biblioteca de fora da página Shaders: os filtros de upscale do Fullscreenizer vêm dela.
/// Abre a página com este perfil escolhido (botão Ajustar do Fullscreenizer).
pub fn open_profile(app: &mut App, path: &Path) {
    let mut g = st();
    let s = g.get_or_insert_with(St::default);
    if !s.loaded {
        s.loaded = true;
        s.hdr = monitor_hdr();
        let ep = sp::ext_config_path();
        s.ext = ShadersExtConfig::load_from(&ep);
        s.ext_mtime = mtime(&ep);
    }
    reload(s, Some(path));
    s.tab = 1;
    app.page = Page::Shaders;
}

pub fn download_lib() {
    download(sp::lib_dir());
}

/// Download da biblioteca: `None` parado, `Some(fração)` baixando (0..0.5) e extraindo (0.5..1.0); `Err` quando falhou.
pub fn lib_progress() -> Result<Option<f32>, ()> {
    let d = DL.lock().unwrap_or_else(|e| e.into_inner());
    match (d.on, d.err) {
        (true, _) => {
            let f = if d.extracting {
                let pct = if d.extracted_done { 100 } else { crate::shader::files::extract_progress().unwrap_or(0) };
                0.5 + 0.5 * (pct as f32 / 100.0)
            } else if d.total > 0 {
                0.5 * (d.got as f32 / d.total as f32)
            } else {
                0.0
            };
            Ok(Some(f.clamp(0.0, 1.0)))
        }
        (false, true) => Err(()),
        _ => Ok(None),
    }
}

fn fetch(lib: &Path) -> Option<()> {
    let parent = lib.parent()?;
    let tmp = parent.join(format!("prisma-shaders-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).ok()?;
    std::fs::create_dir_all(lib).ok()?;
    let zip = tmp.join("master.zip");
    let got = crate::sys::update::download_to(ZIP_URL, &zip, |got, total| {
        let mut d = DL.lock().unwrap_or_else(|e| e.into_inner());
        d.got = got;
        d.total = total;
    });
    let out = tmp.join("x");
    let res = got.ok().and_then(|_| {
        DL.lock().unwrap_or_else(|e| e.into_inner()).extracting = true;
        if let Err(e) = crate::shader::files::extract_zip(&zip, &out) {
            crate::config::log(&format!("shader: extração ZIP da biblioteca falhou: {e}"));
            return None;
        }
        DL.lock().unwrap_or_else(|e| e.into_inner()).extracted_done = true;
        let src = std::fs::read_dir(&out).ok()?.flatten().map(|e| e.path()).find(|p| p.is_dir())?;
        for e in std::fs::read_dir(&src).ok()?.flatten() {
            let to = lib.join(e.file_name());
            if to.is_dir() {
                std::fs::remove_dir_all(&to).ok()?;
            } else if to.exists() {
                std::fs::remove_file(&to).ok()?;
            }
            std::fs::rename(e.path(), &to).ok()?;
        }
        Some(())
    });
    let _ = std::fs::remove_dir_all(&tmp);
    res
}

/// Baixa o modo Injeção desta versão e reabre os motores, que escolhem o modo ao abrir.
fn download_inject() {
    {
        let mut d = INJ.lock().unwrap_or_else(|e| e.into_inner());
        if d.on {
            return;
        }
        *d = Dl { on: true, ..Dl::default() };
    }
    std::thread::spawn(|| {
        let r = crate::shader::files::download(|got, total| {
            let mut d = INJ.lock().unwrap_or_else(|e| e.into_inner());
            d.got = got;
            d.total = total;
        });
        if let Err(e) = r {
            crate::config::log(&format!("shader: download do modo Injeção falhou: {e}"));
        }
        {
            let mut d = INJ.lock().unwrap_or_else(|e| e.into_inner());
            d.on = false;
            d.err = r.is_err();
            d.why = r.err().unwrap_or("");
        }
        if r.is_ok() {
            restart();
        }
    });
}

/// Presets da biblioteca: os .slangp e os .slang fora das pastas `shaders\` (que são as passadas dos presets).
fn scan(lib: &Path) -> Vec<String> {
    fn walk(dir: &Path, base: &Path, out: &mut Vec<String>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                if !e.file_name().eq_ignore_ascii_case("shaders") {
                    walk(&p, base, out);
                }
            } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("slangp") || x.eq_ignore_ascii_case("slang")) {
                if let Ok(r) = p.strip_prefix(base) {
                    out.push(r.to_string_lossy().into_owned());
                }
            }
        }
    }
    let mut out = Vec::new();
    walk(lib, lib, &mut out);
    out.sort_by_key(|s| s.to_lowercase());
    out
}

fn top_dir(rel: &str) -> &str {
    rel.split_once('\\').map_or("", |d| d.0)
}

/// Presets do jogador (importados ou salvos), em `shaders\`, como `..\nome.slangp` relativo à biblioteca: na lista
/// eles formam a pasta "..", mostrada como Meus presets.
fn mine() -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(sp::root())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("slangp")))
        .map(|e| format!("..\\{}", e.file_name().to_string_lossy()))
        .collect();
    v.sort_by_key(|s| s.to_lowercase());
    v
}

/// Presets que o jogador escolhe na barra do launcher: os dele e os .slangp da biblioteca, no formato da lista
/// do Carregar preset (`..\nome.slangp` e `crt\nome.slangp`).
fn presets(lib: Vec<String>) -> impl Iterator<Item = String> {
    mine().into_iter().chain(lib.into_iter().filter(|p| p.to_lowercase().ends_with(".slangp")))
}

/// A biblioteca lida há pouco: o launcher pergunta o tempo todo e a pasta tem milhares de arquivos.
static LIB_SCAN: Mutex<Option<(Instant, Vec<String>)>> = Mutex::new(None);

fn lib_cached() -> Vec<String> {
    let mut g = LIB_SCAN.lock().unwrap_or_else(|e| e.into_inner());
    match &*g {
        Some((at, v)) if at.elapsed().as_secs() < 30 => v.clone(),
        _ => {
            let v = scan(&sp::lib_dir());
            *g = Some((Instant::now(), v.clone()));
            v
        }
    }
}

/// `presets` para o `Reply::Options`, só até onde cabe no quadro do pipe (`MAX_FRAME` é de 64 KB).
/// shortcut: o que passa do limite não aparece no launcher; a página Shaders mostra todos.
pub fn offered() -> Vec<String> {
    fit(presets(lib_cached()), 40_000)
}

fn fit(list: impl Iterator<Item = String>, budget: usize) -> Vec<String> {
    let mut used = 0;
    // 6 bytes por item: as aspas, a vírgula e as barras que o JSON dobra.
    list.take_while(|p| {
        used += p.len() + 6;
        used <= budget
    })
    .collect()
}

/// O arquivo do preset `name`, se é um dos de `presets` (o launcher não escolhe caminho).
pub fn preset_file(name: &str) -> Option<PathBuf> {
    presets(lib_cached()).any(|p| p == name).then(|| name.strip_prefix("..\\").map_or_else(|| sp::lib_dir().join(name), |m| sp::root().join(m)))
}

/// O preset do perfil na forma de `presets`: vazio sem passes ou com uma cadeia de vários.
pub fn preset_of(p: &Profile) -> String {
    let [pass] = p.passes.as_slice() else { return String::new() };
    let rel = match pass.path.strip_prefix(sp::lib_dir()) {
        Ok(r) => r.to_path_buf(),
        Err(_) => match pass.path.strip_prefix(sp::root()) {
            Ok(r) => Path::new("..").join(r),
            Err(_) => return String::new(),
        },
    };
    rel.to_string_lossy().replace('/', "\\")
}

/// Barra do launcher: muda o perfil de shader do jogo `path` (o .exe inteiro), criando o perfil se não houver;
/// o perfil novo nasce com `on`. O motor lê o arquivo, como quando a página grava.
pub fn edit_game(app: &mut App, path: &str, on: bool, f: impl FnOnce(&mut Profile)) -> Result<(), &'static str> {
    // Antes de ler: um ajuste da página ainda sem gravar não pode cair por cima do que o launcher grava.
    if let Some(s) = st().as_mut() {
        s.flush();
    }
    let file = sp::path_for(Path::new(path));
    let new = !file.exists();
    let mut p = if new {
        Profile { name: app_name(&crate::sys::procs::exe_name(path)).to_string(), exe: path.into(), on, ..Profile::default() }
    } else {
        Profile::load(&file).map_err(|_| "Não deu para gravar o perfil")?
    };
    f(&mut p);
    sp::save_game(&p, &file).map_err(|_| "Não deu para gravar o perfil")?;
    if new {
        if !sp::keys_path().exists() {
            write_keys(app);
        }
        app.register_hotkeys();
    }
    if let Some(s) = st().as_mut() {
        reload(s, None);
    }
    Ok(())
}

/// Nome de arquivo do preset: o que não é letra, número ou ` -_.()` vira `_`.
fn preset_name(name: &str) -> String {
    name.chars().map(|c| if c.is_alphanumeric() || " -_.()".contains(c) { c } else { '_' }).collect::<String>().trim().to_string()
}

/// Nome sugerido ao salvar como preset: o do perfil, sem repetir um que já existe.
fn suggest(p: &Profile) -> String {
    let name = preset_name(&p.name);
    let to = sp::free_name(&sp::root(), if name.is_empty() { "preset" } else { &name });
    to.file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

/// Salvar como preset: a cadeia ligada, juntada pelo motor, em `shaders\<name>.slangp` com caminhos relativos,
/// que funciona também na pasta `shaders\` do RetroArch.
fn export(app: &mut App, s: &mut St, name: &str) {
    let Some(p) = s.cur().cloned() else { return };
    let root = sp::root();
    let to = root.join(format!("{name}.slangp"));
    match crate::shader::slangp(&p, &root) {
        Ok(text) if crate::config::write_safe(&to, &text).is_ok() => {
            s.lib = None;
            *LIB_SCAN.lock().unwrap_or_else(|e| e.into_inner()) = None;
            bump_pack_gen();
            crate::link::options_changed("");
            app.toast.info(&crate::i18n::tr("Preset salvo em shaders\\{}").replace("{}", &to.file_name().unwrap_or_default().to_string_lossy()));
        }
        Ok(_) => app.toast.info("Não deu para gravar o preset"),
        Err(e) => {
            crate::config::log(&format!("shader: exportar {}: {e}", p.name));
            app.toast.info("Não deu para juntar os passes num preset");
        }
    }
}

fn pick(app: &App, kind: usize) {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(Some(app.hub), crate::app::WM_PICK_SHADER, WPARAM(kind), LPARAM(0));
    }
}

/// Valor no passo do parâmetro, dentro do mínimo e do máximo.
fn snap(p: &Param, v: f32) -> f32 {
    let v = if p.step > 0.0 { p.min + ((v - p.min) / p.step).round() * p.step } else { v };
    v.clamp(p.min.min(p.max), p.max.max(p.min))
}

fn decimals(step: f32) -> usize {
    format!("{step}").split_once('.').map_or(0, |d| d.1.len().min(4))
}

fn fmt(v: f32, step: f32) -> String {
    format!("{v:.*}", decimals(step)).replace('.', crate::i18n::comma())
}

fn test_tab() -> usize {
    if !cfg!(debug_assertions) {
        return 0;
    }
    std::env::args()
        .find_map(|a| a.strip_prefix("--test-tab=").and_then(|n| n.parse().ok()))
        .unwrap_or(0)
        .min(2)
}

fn pass_summary(p: &Profile) -> String {
    if p.passes.is_empty() {
        return crate::i18n::tr("Sem passes configurados").into_owned();
    }
    p.passes
        .iter()
        .map(|x| x.path.file_stem().unwrap_or_default().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join(" → ")
}

fn profile_matches(p: &Profile, anti_cheat: bool, filter: usize, q: &str) -> bool {
    let can_inject = !anti_cheat && (p.api.is_empty() || prisma_shader::link::api_supported(&p.api));
    let is_inject = can_inject && p.inject;
    match filter {
        1 if !(p.on && !anti_cheat) => return false,
        2 if !is_inject => return false,
        3 if anti_cheat || is_inject => return false,
        4 if !anti_cheat => return false,
        _ => {}
    }
    if q.is_empty() {
        return true;
    }
    let exe = p.exe.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    p.name.to_lowercase().contains(q)
        || exe.contains(q)
        || p.api.to_lowercase().contains(q)
        || p.passes.iter().any(|x| x.path.to_string_lossy().to_lowercase().contains(q))
}

fn open_add_game_menu(ui: &mut Ui, app: &mut App, s: &mut St, clicked: bool) {
    if clicked {
        s.clone_from = None;
        ui.menu("add-shader-menu", &[("Da lista de programas", true), ("Escolher arquivo .exe", true)]);
    }
    match ui.menu_pick("add-shader-menu") {
        Some(0) => app.open_picker(Target::ShaderGame),
        Some(_) => app.pick_exe_for(Target::ShaderGame),
        None => {}
    }
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    let mut g = st();
    let s = g.get_or_insert_with(St::default);
    if !s.loaded {
        s.loaded = true;
        s.tab = test_tab();
        s.hdr = monitor_hdr();
        let ep = sp::ext_config_path();
        s.ext = ShadersExtConfig::load_from(&ep);
        s.ext_mtime = mtime(&ep);
        reload(s, None);
    }
    if s.save_at.is_some_and(|t| t.elapsed().as_millis() > 200) {
        s.flush();
    }
    if s.browse.is_some() {
        ui.block();
    }

    let lib = sp::lib_dir();
    let have_lib = lib.join("crt").is_dir();
    let (dl_on, dl_got, dl_total, dl_ext, dl_err) = {
        let d = DL.lock().unwrap_or_else(|e| e.into_inner());
        (d.on, d.got, d.total, d.extracting, d.err)
    };
    let lib_count = if have_lib {
        s.lib.get_or_insert_with(|| scan(&lib)).len()
    } else {
        0
    };
    let inj_ready = crate::shader::files::ready();

    // ---------- Cabeçalho ----------
    let lib_badge = if dl_on {
        crate::i18n::tr("Baixando…").into_owned()
    } else if have_lib {
        format!("{lib_count} {}", crate::i18n::tr("presets"))
    } else {
        crate::i18n::tr("Biblioteca ausente").into_owned()
    };
    let lib_badge_col = if dl_on { ACCENT } else if have_lib { OK } else { WARN };
    let lib_bw = (crate::ui::gfx::measure_raw(&lib_badge, 11.5, Weight::Semibold) + 18.0).max(28.0);
    let add_w = (crate::ui::gfx::measure("+ Adicionar jogo", 13.5, Weight::Semibold, None).0 + 28.0).clamp(136.0, 186.0);
    let right_room = add_w + 10.0 + lib_bw + 36.0;
    header_room(
        ui,
        a,
        "Shaders",
        "Filtros do RetroArch (.slang) por cima de qualquer jogo: CRT, scanlines, NTSC, nitidez. Um perfil por jogo.",
        right_room,
    );

    // Badge ao vivo quando algum jogo está recebendo shader agora.
    let running_name = s
        .profiles
        .iter()
        .enumerate()
        .find(|(i, (path, _))| !s.anti_cheats.get(*i).copied().unwrap_or(false) && running(path))
        .map(|(_, (_, p))| p.name.clone());
    let right_start = a.right() - 28.0 - add_w - 10.0 - lib_bw;
    if let Some(rname) = running_name {
        let title_w = crate::ui::gfx::measure("Shaders", 24.0, Weight::Semibold, None).0;
        let run_lbl = format!("{} · {rname}", crate::i18n::tr("Aplicando agora"));
        let rbw = (crate::ui::gfx::measure_raw(&run_lbl, 11.5, Weight::Semibold) + 28.0).max(38.0);
        if a.x + 28.0 + title_w + 12.0 + rbw <= right_start - 10.0 {
            ui.badge_dot_raw(a.x + 28.0 + title_w + 12.0, 28.0, 22.0, &run_lbl, OK);
        }
    }

    // Badge da biblioteca + botão "+ Adicionar jogo" (1 único `button_prism` por aba).
    ui.badge_raw(a.right() - 28.0 - add_w - 10.0 - lib_bw, 35.0, 22.0, &lib_badge, lib_badge_col);
    let add_r = rect(a.right() - 28.0 - add_w, 28.0, add_w, 36.0);
    let add_is_prism = s.tab == 0 || (s.tab == 2 && have_lib && inj_ready);
    let add_clicked = if add_is_prism {
        ui.button_prism("add-shader", add_r, "+ Adicionar jogo", true)
    } else {
        ui.button("add-shader", add_r, "+ Adicionar jogo", false)
    };
    open_add_game_menu(ui, app, s, add_clicked);

    // ---------- Abas internas limpas ----------
    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let cur_name = s.profiles.get(s.sel).map(|(_, p)| p.name.as_str());
    let editor_lbl = match cur_name {
        Some(n) => {
            let short = if n.chars().count() > 24 {
                format!("{}…", n.chars().take(23).collect::<String>())
            } else {
                n.to_string()
            };
            format!("{} · {short}", crate::i18n::tr("Editor"))
        }
        None => crate::i18n::tr("Editor · Cadeia & Parâmetros").into_owned(),
    };
    let lib_tab_lbl = format!(
        "{}{}",
        crate::i18n::tr("Biblioteca & Atalhos"),
        if dl_on || !have_lib { " (!)" } else { "" }
    );
    let tab_names = [
        format!("{} ({})", crate::i18n::tr("Perfis de jogos"), s.profiles.len()),
        editor_lbl,
        lib_tab_lbl,
    ];
    let warn_tab = if dl_on || !have_lib { Some(2) } else { None };
    ui.tabs("shd-tab", x, 84.0, &tab_names, &mut s.tab, true, warn_tab);

    let top = 128.0;
    let h = (a.h - top - 20.0).max(220.0);

    match s.tab {
        0 => profiles_tab(ui, app, s, rect(x, top, w, h)),
        1 => editor_tab(ui, app, s, rect(x, top, w, h)),
        _ => lib_keys_tab(ui, app, s, rect(x, top, w, h), &lib, have_lib, lib_count, (dl_on, dl_got, dl_total, dl_ext, dl_err), inj_ready),
    }

    if s.browse.is_some() {
        browse_sheet(ui, app, s);
    }
}

/// Aba 0: Perfis de jogos escalável com busca ao vivo e pílulas de filtro rápido.
fn profiles_tab(ui: &mut Ui, app: &mut App, s: &mut St, r: Rect) {
    ui.card(r);
    let ix = r.x + 16.0;
    let iw = r.w - 32.0;
    let mut y = r.y + 14.0;

    // Campo de busca ao vivo.
    ui.search("shd-game-q", rect(ix, y, iw, 36.0), &mut s.game_q, "Buscar jogo, .exe ou preset (ex.: crt, chrono, vulkan)…");
    y += 46.0;

    // Contadores para as pílulas de filtro rápido.
    let total = s.profiles.len();
    let mut cnt_on = 0usize;
    let mut cnt_inj = 0usize;
    let mut cnt_ovl = 0usize;
    let mut cnt_ac = 0usize;
    for (i, (_, p)) in s.profiles.iter().enumerate() {
        let ac = s.anti_cheats.get(i).copied().unwrap_or(false);
        if ac {
            cnt_ac += 1;
        } else {
            if p.on {
                cnt_on += 1;
            }
            let can = p.api.is_empty() || prisma_shader::link::api_supported(&p.api);
            if can && p.inject {
                cnt_inj += 1;
            } else {
                cnt_ovl += 1;
            }
        }
    }

    let q = s.game_q.trim().to_lowercase();
    let filtered: Vec<usize> = s
        .profiles
        .iter()
        .enumerate()
        .filter(|(i, (_, p))| profile_matches(p, s.anti_cheats.get(*i).copied().unwrap_or(false), s.game_filter, &q))
        .map(|(i, _)| i)
        .collect();

    let filters: [(usize, String, Color); 5] = [
        (0, format!("{} ({total})", crate::i18n::tr("Todos")), ACCENT),
        (1, format!("{} ({cnt_on})", crate::i18n::tr("Ligados")), OK),
        (2, format!("{} ({cnt_inj})", crate::i18n::tr("Injeção")), VIOLET),
        (3, format!("{} ({cnt_ovl})", crate::i18n::tr("Por cima")), ACCENT),
        (4, format!("{} ({cnt_ac})", crate::i18n::tr("Anti-cheat")), WARN),
    ];

    let count_txt = crate::i18n::tr("Mostrando {} de {} perfis")
        .replacen("{}", &filtered.len().to_string(), 1)
        .replacen("{}", &total.to_string(), 1);
    let count_w = crate::ui::gfx::measure_raw(&count_txt, 12.0, Weight::Regular) + 8.0;

    let mut cx = ix;
    let chip_h = 28.0;
    for (fid, lbl, col) in &filters {
        let cw = Ui::pill_chip_raw_w(lbl);
        if cx + cw > ix + iw && cx > ix {
            cx = ix;
            y += chip_h + 6.0;
        }
        if ui.pill_chip_raw(&format!("shd-gflt-{fid}"), rect(cx, y, cw, chip_h), lbl, s.game_filter == *fid, *col) {
            s.game_filter = *fid;
        }
        cx += cw + 6.0;
    }
    if cx + count_w <= ix + iw {
        ui.c.text_fit_raw(rect(ix + iw - count_w, y, count_w, chip_h), &count_txt, 12.0, MUTED, Align::Right, Weight::Regular);
    } else {
        y += chip_h + 6.0;
        ui.c.text_fit_raw(rect(ix, y, iw, 18.0), &count_txt, 12.0, MUTED, Align::Left, Weight::Regular);
    }
    y += chip_h + 10.0;
    ui.c.line(ix, y, ix + iw, y, LINE, 1.0);
    y += 10.0;

    let list_r = rect(ix, y, iw - crate::ui::BAR_W - 2.0, (r.bottom() - y - 12.0).max(80.0));
    if s.profiles.is_empty() {
        ui.c.text_wrap_center(
            rect(ix + 24.0, y + 36.0, (iw - 48.0).max(120.0), 42.0),
            "Nenhum jogo configurado ainda. Escolha o .exe para criar o primeiro perfil de shader.",
            13.5,
            MUTED,
            Weight::Regular,
        );
        let bw = (crate::ui::gfx::measure("Adicionar jogo", 13.5, Weight::Regular, None).0 + 28.0).clamp(132.0, 180.0);
        if ui.button("shd-add-empty", rect(ix + (iw - bw) / 2.0, y + 88.0, bw, 36.0), "Adicionar jogo", false) {
            s.clone_from = None;
            ui.menu("add-shader-menu", &[("Da lista de programas", true), ("Escolher arquivo .exe", true)]);
        }
        return;
    }

    if filtered.is_empty() {
        let clear_w = (crate::ui::gfx::measure("Limpar filtros", 13.5, Weight::Regular, None).0 + 24.0).clamp(112.0, 160.0);
        ui.c.text_fit(
            rect(ix, y + 16.0, (iw - clear_w - 16.0).max(100.0), 32.0),
            "Nenhum perfil encontrado com o filtro atual.",
            13.5,
            MUTED,
            Align::Left,
            Weight::Regular,
        );
        if ui.button("shd-clear-gflt", rect(ix + iw - clear_w, y + 16.0, clear_w, 32.0), "Limpar filtros", false) {
            s.game_q.clear();
            s.game_filter = 0;
        }
        return;
    }

    const ROW: f32 = 68.0;
    let edit_w = (crate::ui::gfx::measure("Editar perfil →", 13.0, Weight::Semibold, None).0 + 24.0).clamp(116.0, 164.0);
    let mut toggle_idx: Option<(usize, bool)> = None;
    let mut select_idx: Option<(usize, bool)> = None;

    ui.begin_rows("shd-games", list_r, (filtered.len() as f32 * ROW).max(1.0));
    let first = (ui.scroll_y() / ROW) as usize;
    let last = (first + (list_r.h / ROW) as usize + 2).min(filtered.len());
    for (vis_i, &idx) in filtered.iter().enumerate().take(last).skip(first) {
        let (path, p) = &s.profiles[idx];
        let ac = s.anti_cheats.get(idx).copied().unwrap_or(false);
        let is_run = !ac && running(path);
        let sel = idx == s.sel;
        let row = rect(list_r.x, list_r.y + vis_i as f32 * ROW, list_r.w, ROW - 6.0);
        if sel {
            ui.card_on(row);
            ui.c.round_line(row, 10.0, ACCENT.alpha(0.45), 1.0);
        } else if ui.is_hover(row) {
            ui.c.round(row, 10.0, CARD2);
            ui.c.round_line(row, 10.0, BORDER2, 1.0);
        } else {
            ui.c.round(row, 10.0, BG);
            ui.c.round_line(row, 10.0, BORDER, 1.0);
        }

        // Ícone do jogo.
        let ico_r = rect(row.x + 12.0, row.y + (row.h - 36.0) / 2.0, 36.0, 36.0);
        ui.file_icon(&p.exe.to_string_lossy(), &p.name, ico_r);

        // Controles alinhados à direita (Editar perfil → + switch inline + badges).
        let edit_r = rect(row.right() - 12.0 - edit_w, row.y + (row.h - 32.0) / 2.0, edit_w, 32.0);
        let sw_r = rect(edit_r.x - 12.0 - 38.0, row.y + (row.h - 24.0) / 2.0, 38.0, 24.0);
        let mut bx = sw_r.x - 10.0;
        let left_x = ico_r.right() + 12.0;
        let min_bx = left_x + 190.0;

        if !ac {
            let active_passes = p.passes.iter().filter(|x| x.on).count();
            let p_txt = if active_passes == 1 {
                crate::i18n::tr("1 passe").into_owned()
            } else {
                crate::i18n::tr("{} passes").replace("{}", &active_passes.to_string())
            };
            let pbw = (crate::ui::gfx::measure_raw(&p_txt, 11.5, Weight::Semibold) + 18.0).max(28.0);
            if bx - pbw >= min_bx {
                bx -= pbw;
                ui.badge_raw(bx, row.y + (row.h - 22.0) / 2.0, 22.0, &p_txt, VIOLET);
                bx -= 6.0;
            }
            let can = p.api.is_empty() || prisma_shader::link::api_supported(&p.api);
            let (mlbl, mcol) = if can && p.inject { ("Injeção", VIOLET) } else { ("Por cima", MUTED) };
            let mbw = (crate::ui::gfx::measure(mlbl, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
            if bx - mbw >= min_bx {
                bx -= mbw;
                ui.badge(bx, row.y + (row.h - 22.0) / 2.0, 22.0, mlbl, mcol);
                bx -= 6.0;
            }
        }
        let (slbl, scol, sdot) = if ac {
            ("Anti-cheat", WARN, false)
        } else if is_run {
            ("Aplicando agora", OK, true)
        } else if p.on {
            ("Ligado", ACCENT, false)
        } else {
            ("Desligado", MUTED, false)
        };
        let sbw = (crate::ui::gfx::measure(slbl, 11.5, Weight::Semibold, None).0 + if sdot { 28.0 } else { 18.0 }).max(28.0);
        if bx - sbw >= min_bx {
            bx -= sbw;
            if sdot {
                ui.badge_dot(bx, row.y + (row.h - 22.0) / 2.0, 22.0, slbl, scol);
            } else {
                ui.badge(bx, row.y + (row.h - 22.0) / 2.0, 22.0, slbl, scol);
            }
            bx -= 8.0;
        }

        // Nome do jogo + badge opcional da API + sublinha (.exe · cadeia de passes).
        let text_w = (bx - left_x).max(90.0);
        let api_w = if p.api.is_empty() {
            0.0
        } else {
            (crate::ui::gfx::measure_raw(&p.api, 11.0, Weight::Semibold) + 14.0).max(28.0)
        };
        let show_api = !p.api.is_empty() && text_w > api_w + 90.0;
        let name_need = crate::ui::gfx::measure_raw(&p.name, 13.5, Weight::Semibold);
        let name_w = name_need.min(if show_api { text_w - api_w - 8.0 } else { text_w });
        ui.c.text_fit_raw(rect(left_x, row.y + 10.0, name_w, 20.0), &p.name, 13.5, TEXT, Align::Left, Weight::Semibold);
        if show_api {
            ui.badge_raw(left_x + name_w + 8.0, row.y + 10.0, 19.0, &p.api, MUTED);
        }
        let exe = p.exe.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let sub = format!("{exe} · {}", pass_summary(p));
        ui.c.text_fit_raw(rect(left_x, row.y + 33.0, text_w, 18.0), &sub, 11.5, MUTED, Align::Left, Weight::Regular);

        // Clique na linha antes dos controles interativos: seleciona (ou abre Editor se já selecionado).
        let row_hit_r = rect(row.x, row.y, (sw_r.x - row.x - 4.0).max(40.0), row.h);
        if ui.hit(&format!("shd-grow-{idx}"), row_hit_r) {
            select_idx = Some((idx, sel));
        }

        let mut on = p.on && !ac;
        if ui.switch(&format!("shd-ron-{idx}"), sw_r, "", &mut on) {
            toggle_idx = Some((idx, on));
        }
        ui.tip(sw_r, "Ligar/desligar shader deste jogo");

        let edit_hit = if sel {
            ui.button_tone(&format!("shd-edit-{idx}"), edit_r, "Editar perfil →", ACCENT, true)
        } else {
            ui.button(&format!("shd-edit-{idx}"), edit_r, "Editar perfil →", false)
        };
        if edit_hit {
            select_idx = Some((idx, true));
        }
    }
    ui.end_scroll();

    if let Some((idx, open_editor)) = select_idx {
        s.select(idx);
        if open_editor {
            s.tab = 1;
        }
        ui.s.needs_redraw = true;
    }
    if let Some((idx, new_on)) = toggle_idx {
        let ac = s.anti_cheats.get(idx).copied().unwrap_or(false);
        if ac {
            app.toast.info("Anti-cheat: o shader não entra neste jogo");
        } else if let Some((path, p)) = s.profiles.get_mut(idx) {
            p.on = new_on;
            let path_c = path.clone();
            let exe = exe_of(p);
            if sp::save_game(p, &path_c).is_ok() {
                if idx == s.sel {
                    s.mtime = mtime(&path_c);
                    if let Some(sv) = s.saved.as_mut() {
                        sv.on = new_on;
                    }
                }
                crate::link::options_changed(&exe);
            }
        }
    }
}

/// Aba 1: Editor do jogo escolhido (faixa do jogo + Cadeia de passes & Como aplicar + Parâmetros).
fn editor_tab(ui: &mut Ui, app: &mut App, s: &mut St, r: Rect) {
    if s.profiles.is_empty() {
        ui.card(r);
        ui.c.text_wrap_center(
            rect(r.x + 28.0, r.y + 44.0, (r.w - 56.0).max(120.0), 42.0),
            "Nenhum jogo selecionado. Adicione ou escolha um perfil na aba Perfis de jogos.",
            13.5,
            MUTED,
            Weight::Regular,
        );
        let bw = (crate::ui::gfx::measure("Ir para Perfis de jogos", 13.5, Weight::Semibold, None).0 + 28.0).clamp(160.0, 220.0);
        if ui.button_prism("shd-back-games", rect(r.x + (r.w - bw) / 2.0, r.y + 98.0, bw, 36.0), "Ir para Perfis de jogos", true) {
            s.tab = 0;
        }
        return;
    }

    // ---------- Faixa superior do jogo selecionado ----------
    let strip = rect(r.x, r.y, r.w, 70.0);
    let (cur_on, cur_run) = s
        .profiles
        .get(s.sel)
        .map_or((false, false), |(path, p)| (p.on, !s.anti_cheat && running(path)));
    if cur_run || (cur_on && !s.anti_cheat) {
        ui.card_hero(strip);
        if cur_run {
            ui.c.round_line(strip, 14.0, OK.alpha(0.38), 1.0);
        }
    } else {
        ui.card(strip);
        if s.anti_cheat {
            ui.c.round_line(strip, 12.0, WARN.alpha(0.45), 1.0);
        }
    }

    let back_w = (crate::ui::gfx::measure("← Trocar jogo", 13.0, Weight::Regular, None).0 + 24.0).clamp(112.0, 156.0);
    let sw_w = (crate::ui::gfx::measure("Ligado", 13.5, Weight::Regular, None).0 + 50.0).clamp(96.0, 134.0);
    let back_r = rect(strip.right() - 16.0 - back_w, strip.y + 18.0, back_w, 34.0);
    let sw_r = rect(back_r.x - 12.0 - sw_w, strip.y + 21.0, sw_w, 28.0);
    if ui.button("shd-back-games", back_r, "← Trocar jogo", false) {
        s.tab = 0;
    }
    let mut on_toggled = None;
    if let Some((_, p)) = s.profiles.get(s.sel) {
        let mut on = p.on && !s.anti_cheat;
        if ui.switch("shd-on", sw_r, "Ligado", &mut on) {
            on_toggled = Some(on);
        }
    }
    if let Some(new_on) = on_toggled {
        if s.anti_cheat {
            app.toast.info("Anti-cheat: o shader não entra neste jogo");
        } else if let Some(p) = s.cur() {
            p.on = new_on;
            s.changed();
        }
    }

    if let Some((path, p)) = s.profiles.get(s.sel) {
        let ico_r = rect(strip.x + 16.0, strip.y + 17.0, 36.0, 36.0);
        ui.file_icon(&p.exe.to_string_lossy(), &p.name, ico_r);
        let lx = ico_r.right() + 12.0;
        let max_lx = sw_r.x - 14.0;
        let avail_w = (max_lx - lx).max(100.0);

        let name_need = crate::ui::gfx::measure_raw(&p.name, 15.0, Weight::Semibold);
        let name_w = name_need.min((avail_w * 0.65).max(120.0).min(avail_w));
        ui.c.text_fit_raw(rect(lx, strip.y + 11.0, name_w, 22.0), &p.name, 15.0, TEXT, Align::Left, Weight::Semibold);

        let mut bx = lx + name_w + 8.0;
        let (slbl, scol, sdot) = if s.anti_cheat {
            ("Anti-cheat", WARN, false)
        } else if running(path) {
            ("Aplicando agora", OK, true)
        } else if p.on {
            ("Ligado", ACCENT, false)
        } else {
            ("Desligado", MUTED, false)
        };
        let sbw = (crate::ui::gfx::measure(slbl, 11.5, Weight::Semibold, None).0 + if sdot { 28.0 } else { 18.0 }).max(28.0);
        if bx + sbw <= max_lx {
            bx += if sdot {
                ui.badge_dot(bx, strip.y + 12.0, 21.0, slbl, scol)
            } else {
                ui.badge(bx, strip.y + 12.0, 21.0, slbl, scol)
            } + 6.0;
        }
        if !s.anti_cheat {
            let can = p.api.is_empty() || prisma_shader::link::api_supported(&p.api);
            let (mlbl, mcol) = if can && p.inject { ("Injeção", VIOLET) } else { ("Por cima", MUTED) };
            let mbw = (crate::ui::gfx::measure(mlbl, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
            if bx + mbw <= max_lx {
                bx += ui.badge(bx, strip.y + 12.0, 21.0, mlbl, mcol) + 6.0;
            }
            let active_passes = p.passes.iter().filter(|x| x.on).count();
            let p_txt = if active_passes == 1 {
                crate::i18n::tr("1 passe").into_owned()
            } else {
                crate::i18n::tr("{} passes").replace("{}", &active_passes.to_string())
            };
            let pbw = (crate::ui::gfx::measure_raw(&p_txt, 11.5, Weight::Semibold) + 18.0).max(28.0);
            if bx + pbw <= max_lx {
                ui.badge_raw(bx, strip.y + 12.0, 21.0, &p_txt, VIOLET);
            }
        }

        let exe = p.exe.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let state_txt = if s.anti_cheat {
            crate::i18n::tr("Anti-cheat: o shader não entra neste jogo").into_owned()
        } else if running(path) {
            crate::i18n::tr("Aplicando agora").into_owned()
        } else if p.on {
            crate::i18n::tr("Ligado: entra quando o jogo abrir").into_owned()
        } else {
            crate::i18n::tr("Desligado").into_owned()
        };
        let meta = if p.api.is_empty() {
            format!("{exe} · {state_txt}")
        } else {
            format!("{exe} · {} · {state_txt}", p.api)
        };
        ui.c.text_fit_raw(rect(lx, strip.y + 38.0, avail_w, 18.0), &meta, 12.0, MUTED, Align::Left, Weight::Regular);
    }

    // Os parâmetros dependem dos passes: lê de novo só quando eles mudam.
    let passes = s.cur().map(|p| p.passes.clone()).unwrap_or_default();
    if passes != s.params_of {
        s.params = s.cur().map(|p| params(p)).unwrap_or_default();
        s.params_of = passes;
    }

    let body_y = strip.bottom() + 12.0;
    let body_h = (r.bottom() - body_y).max(200.0);
    let lw = ((r.w - 12.0) * 0.54).floor();
    left_card(ui, app, s, rect(r.x, body_y, lw, body_h));
    params_card(ui, s, rect(r.x + lw + 12.0, body_y, r.w - lw - 12.0, body_h));
}

/// Aba 2: Biblioteca oficial libretro/slang-shaders, Modo Injeção e os 4 atalhos reais.
#[allow(clippy::too_many_arguments)]
fn lib_keys_tab(
    ui: &mut Ui,
    app: &mut App,
    s: &mut St,
    r: Rect,
    lib: &Path,
    have_lib: bool,
    lib_count: usize,
    dl: (bool, usize, usize, bool, bool),
    inj_ready: bool,
) {
    let (dl_on, dl_got, dl_total, dl_ext, dl_err) = dl;
    let lw = ((r.w - 12.0) / 2.0).floor();
    let rw = r.w - lw - 12.0;

    // ---------- Coluna esquerda: Biblioteca + Modo Injeção ----------
    let ext_done = DL.lock().unwrap_or_else(|e| e.into_inner()).extracted_done;
    let ext_pct = if ext_done { Some(100) } else { crate::shader::files::extract_progress() };
    if dl_on {
        ui.s.animating = true;
    }
    let lib_status = if dl_on && dl_ext {
        match ext_pct {
            Some(p) => crate::i18n::tr("Extraindo biblioteca: {}%").replace("{}", &p.to_string()),
            None => crate::i18n::tr("Extraindo biblioteca…").into_owned(),
        }
    } else if dl_on {
        crate::i18n::tr("Baixando de github.com/libretro/slang-shaders: {} MB").replace("{}", &(dl_got >> 20).to_string())
    } else if dl_err {
        crate::i18n::tr("O download falhou. Tente de novo.").into_owned()
    } else if have_lib {
        crate::i18n::tr("Instalada: {} presets.").replace("{}", &lib_count.to_string())
    } else {
        crate::i18n::tr("Não baixada. Não vem com o Prisma por causa das licenças.").into_owned()
    };
    let lib_iw = (lw - 32.0).max(160.0);
    let lib_st_h = crate::ui::gfx::measure(&lib_status, 13.0, Weight::Regular, Some(lib_iw)).1.ceil();
    let dl_lbl = if have_lib { "Atualizar biblioteca" } else { "Baixar biblioteca" };
    let dl_bw = (crate::ui::gfx::measure(dl_lbl, 13.5, Weight::Semibold, None).0 + 26.0).clamp(138.0, 190.0);
    let open_bw = (crate::ui::gfx::measure("Abrir pasta", 13.5, Weight::Regular, None).0 + 24.0).clamp(96.0, 136.0);
    let br_bw = (crate::ui::gfx::measure("Explorar presets…", 13.5, Weight::Regular, None).0 + 24.0).clamp(130.0, 176.0);
    let br_wrap = dl_bw + 8.0 + open_bw + 8.0 + br_bw > lib_iw;
    let lib_card_h = 56.0 + lib_st_h + if dl_on { 18.0 } else { 0.0 } + 12.0 + 34.0 + if br_wrap { 40.0 } else { 0.0 } + 12.0 + 34.0 + 16.0;
    let c_lib = rect(r.x, r.y, lw, lib_card_h);
    ui.card(c_lib);
    if have_lib && !dl_on {
        ui.c.round_line(c_lib, 12.0, OK.alpha(0.36), 1.0);
    }
    let lx = c_lib.x + 16.0;
    let (lb_lbl, lb_col) = if dl_on && dl_ext {
        (ext_pct.map_or_else(|| crate::i18n::tr("Extraindo…").into_owned(), |p| format!("{p}%")), ACCENT)
    } else if dl_on {
        (crate::i18n::tr("Baixando…").into_owned(), ACCENT)
    } else if have_lib {
        (crate::i18n::tr("Instalada").into_owned(), OK)
    } else {
        (crate::i18n::tr("Não baixada").into_owned(), WARN)
    };
    let lbw = (crate::ui::gfx::measure_raw(&lb_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
    ui.badge_raw(c_lib.right() - 16.0 - lbw, c_lib.y + 13.0, 22.0, &lb_lbl, lb_col);
    ui.title(rect(lx, c_lib.y + 12.0, (lib_iw - lbw - 8.0).max(100.0), 22.0), "Biblioteca de shaders");
    ui.c.text_fit(rect(lx, c_lib.y + 34.0, lib_iw, 18.0), "Repositório oficial libretro/slang-shaders", 12.0, MUTED, Align::Left, Weight::Regular);
    let mut y = c_lib.y + 56.0;
    ui.c.text_wrap_raw(rect(lx, y, lib_iw, lib_st_h + 4.0), &lib_status, 13.0, if dl_err { WARN } else { TEXT2 }, Weight::Regular);
    y += lib_st_h + 10.0;
    if dl_on {
        let f = if dl_ext {
            ext_pct.map_or(0.0, |p| p as f32 / 100.0)
        } else if dl_total > 0 {
            dl_got as f32 / dl_total as f32
        } else {
            0.35
        };
        ui.progress_bar(rect(lx, y, lib_iw, 6.0), f, ACCENT);
        y += 16.0;
    }
    let dl_hit = if !have_lib {
        ui.button_prism("shd-dl", rect(lx, y, dl_bw, 34.0), dl_lbl, !dl_on)
    } else {
        ui.button_ex("shd-dl", rect(lx, y, dl_bw, 34.0), dl_lbl, false, !dl_on)
    };
    if dl_hit {
        download(lib.to_path_buf());
    }
    if ui.button("shd-lib-open", rect(lx + dl_bw + 8.0, y, open_bw, 34.0), "Abrir pasta", false) {
        let _ = std::fs::create_dir_all(lib);
        let _ = std::process::Command::new("explorer").arg(lib).spawn();
    }
    let (br_x, br_y) = if br_wrap {
        (lx, y + 40.0)
    } else {
        (lx + dl_bw + 8.0 + open_bw + 8.0, y)
    };
    if ui.button_ex("shd-lib-browse", rect(br_x, br_y, br_bw.min(lib_iw), 34.0), "Explorar presets…", false, have_lib) {
        if s.profiles.is_empty() {
            app.toast.info("Adicione um jogo primeiro para carregar um preset.");
        } else {
            s.sync_ext();
            s.browse = Some(Browse::new(true));
        }
    }
    y = br_y + 44.0;
    let path_r = rect(lx, y, lib_iw, 34.0);
    ui.c.round(path_r, 8.0, BG);
    ui.c.round_line(path_r, 8.0, BORDER, 1.0);
    let lib_s = lib.to_string_lossy();
    ui.c.text_fit_raw(path_r.inset_xy(10.0, 0.0), &lib_s, 12.0, TEXT2, Align::Left, Weight::Regular);
    ui.tip(path_r, &lib_s);

    // Cartão Modo Injeção
    let (inj_on, inj_got, inj_total, inj_err, inj_why) = {
        let d = INJ.lock().unwrap_or_else(|e| e.into_inner());
        (d.on, d.got, d.total, d.err, d.why)
    };
    let inj_desc = if inj_on {
        crate::i18n::tr("Baixando o modo Injeção: {} MB").replace("{}", &format!("{:.1}", inj_got as f32 / 1_048_576.0))
    } else if inj_err {
        crate::i18n::tr(inj_why).into_owned()
    } else if inj_ready {
        crate::i18n::tr("Os arquivos do modo Injeção estão prontos para esta versão do Prisma. Jogos marcados como Injeção aplicam o shader direto no quadro.").into_owned()
    } else {
        crate::i18n::tr("O modo Injeção não vem embutido no executável: jogos em Injeção usam Por cima até você baixar este pacote.").into_owned()
    };
    let inj_dh = crate::ui::gfx::measure(&inj_desc, 12.5, Weight::Regular, Some(lib_iw)).1.ceil();
    let inj_h = 56.0 + inj_dh + if inj_on { 18.0 } else { 0.0 } + if !inj_ready { 46.0 } else { 14.0 };
    let c_inj = rect(r.x, c_lib.bottom() + 12.0, lw, inj_h);
    ui.card(c_inj);
    if !inj_ready {
        ui.c.round_line(c_inj, 12.0, WARN.alpha(0.38), 1.0);
    }
    let (ib_lbl, ib_col) = if inj_on {
        ("Baixando…", ACCENT)
    } else if inj_ready {
        ("Pronto", OK)
    } else {
        ("Não baixado", WARN)
    };
    let ibw = (crate::ui::gfx::measure(ib_lbl, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
    ui.badge(c_inj.right() - 16.0 - ibw, c_inj.y + 13.0, 22.0, ib_lbl, ib_col);
    ui.title(rect(lx, c_inj.y + 12.0, (lib_iw - ibw - 8.0).max(100.0), 22.0), "Modo Injeção (módulo auxiliar)");
    ui.c.text_fit(rect(lx, c_inj.y + 34.0, lib_iw, 18.0), "Menor latência em DirectX 9–12, OpenGL e Vulkan", 12.0, MUTED, Align::Left, Weight::Regular);
    let mut iy = c_inj.y + 56.0;
    ui.c.text_wrap_raw(rect(lx, iy, lib_iw, inj_dh + 4.0), &inj_desc, 12.5, if inj_err { WARN } else { TEXT2 }, Weight::Regular);
    iy += inj_dh + 10.0;
    if inj_on {
        ui.s.animating = true;
        let f = if inj_total > 0 { inj_got as f32 / inj_total as f32 } else { 0.4 };
        ui.progress_bar(rect(lx, iy, lib_iw, 6.0), f, ACCENT);
        iy += 16.0;
    }
    if !inj_ready {
        let ib_btn_w = (crate::ui::gfx::measure("Baixar o modo Injeção", 13.5, Weight::Semibold, None).0 + 28.0).clamp(168.0, 220.0);
        let hit = if have_lib {
            ui.button_prism("shd-inj-dl", rect(lx, iy, ib_btn_w, 34.0), "Baixar o modo Injeção", !inj_on)
        } else {
            ui.button_tone("shd-inj-dl", rect(lx, iy, ib_btn_w, 34.0), "Baixar o modo Injeção", ACCENT, !inj_on)
        };
        if hit {
            download_inject();
        }
    }

    // ---------- Coluna direita: Atalhos dos shaders ----------
    let c_keys = rect(r.x + lw + 12.0, r.y, rw, (c_inj.bottom() - r.y).max(310.0));
    ui.card(c_keys);
    let kx = c_keys.x + 16.0;
    let kw = c_keys.w - 32.0;
    ui.title(rect(kx, c_keys.y + 12.0, kw, 22.0), "Atalhos dos shaders");
    ui.c.text_fit(rect(kx, c_keys.y + 34.0, kw, 18.0), "Clique num atalho para trocar · valem dentro do jogo", 12.0, MUTED, Align::Left, Weight::Regular);

    let fw = (kw * 0.48).clamp(144.0, 196.0);
    let mut changed = false;
    let mut ky = c_keys.y + 62.0;
    for (i, name) in KEY_NAMES.iter().enumerate() {
        ui.c.text_fit(rect(kx, ky, (kw - fw - 12.0).max(80.0), 34.0), name, 13.5, TEXT, Align::Left, Weight::Regular);
        let mut hk = app.cfg.hk_shader[i];
        if ui.hotkey(&format!("shd-k{i}"), rect(kx + kw - fw, ky, fw, 34.0), &mut hk) {
            app.cfg.hk_shader[i] = hk;
            changed = true;
        }
        ui.c.line(kx, ky + 38.0, kx + kw, ky + 38.0, LINE.alpha(0.55), 1.0);
        ky += 44.0;
    }
    if changed {
        app.cfg.save();
        write_keys(app);
        app.register_hotkeys();
        restart();
    }
    if let Some(e) = app.hk_errors.iter().find(|e| e.starts_with("Shader liga / desliga")) {
        let msg = crate::app::hk_in_use_msg(e);
        let bh = Ui::banner_h(kw, "", &msg);
        ui.banner(rect(kx, ky + 4.0, kw, bh), "", &msg, WARN);
        ky += bh + 12.0;
    }
    let foot = "O atalho Liga / desliga funciona globalmente pelo Prisma; os outros três (Menu no jogo, Próximo perfil e Comparar) são registrados pelo motor de shader ao abrir o jogo.";
    ui.c.text_wrap(rect(kx, ky + 4.0, kw, (c_keys.bottom() - ky - 14.0).max(36.0)), foot, 12.0, MUTED, Weight::Regular);
}

fn left_card(ui: &mut Ui, app: &mut App, s: &mut St, r: Rect) {
    ui.card(r);
    let ix = r.x + 16.0;
    let iw = r.w - 32.0 - crate::ui::BAR_W;
    let inner = rect(r.x, r.y + 4.0, r.w - crate::ui::BAR_W - 2.0, r.h - 8.0);
    if s.naming.is_some() {
        // A caixa de nome fica no fim do cartão: rolado até o fim, o aviso embaixo dela fica à vista.
        ui.stick_bottom("shd-left");
    }
    ui.begin_scroll("shd-left", inner, s.left_h.max(1.0));
    let mut y = inner.y + 8.0;
    ui.title(rect(ix, y, iw, 22.0), "Cadeia de passes");
    y += 24.0;
    let Some(p) = s.profiles.get(s.sel).map(|p| p.1.clone()) else {
        ui.end_scroll();
        return;
    };
    let names: Vec<String> = p.passes.iter().filter(|x| x.on).map(|x| x.path.file_stem().unwrap_or_default().to_string_lossy().into_owned()).collect();
    let flow = format!(
        "{} → {} → {}",
        crate::i18n::tr("Imagem do jogo"),
        if names.is_empty() { crate::i18n::tr("nada").into_owned() } else { names.join(" → ") },
        crate::i18n::tr("Tela")
    );
    ui.c.text_fit_raw(rect(ix, y, iw, 18.0), &flow, 12.0, MUTED, Align::Left, Weight::Regular);
    y += 24.0;

    let bw = ((iw - 16.0) / 3.0).floor();
    if ui.button("shd-test", rect(ix, y, bw, 32.0), "Testar com imagem ▾", false) {
        ui.menu(
            "shd-test-m",
            &[
                ("Cena 2D (320×240)", true),
                ("Comparar A/B (Cena 2D)", true),
                ("Barras de cor e grade", true),
                ("Abrir imagem ou captura…", true),
            ],
        );
    }
    match ui.menu_pick("shd-test-m") {
        Some(0) => preview_ex(s, "scene", false),
        Some(1) => preview_ex(s, "scene", true),
        Some(2) => preview_ex(s, "bars", false),
        Some(_) => pick(app, PICK_IMAGE),
        None => {}
    }
    for (i, (key, label, replace)) in [("shd-add", "+ Passe", false), ("shd-load", "Carregar preset", true)].into_iter().enumerate() {
        if ui.button(key, rect(ix + (bw + 8.0) * (i + 1) as f32, y, bw, 32.0), label, false) {
            s.sync_ext();
            s.browse = Some(Browse::new(replace));
        }
    }
    y += 42.0;

    // 4 pacotes curados de início rápido quando a biblioteca RetroArch está instalada.
    let lib_dir = sp::lib_dir();
    let pgen = pack_gen();
    let quick_hits = if lib_dir.join("crt").is_dir() {
        let resolved = match &s.quick_resolved {
            Some((g, arr)) if *g == pgen => arr.clone(),
            _ => {
                let arr: [Option<String>; 4] = std::array::from_fn(|qi| {
                    QUICK_PACKS[qi]
                        .candidates
                        .iter()
                        .find(|rel| lib_dir.join(rel).is_file())
                        .map(|rel| (*rel).to_string())
                });
                s.quick_resolved = Some((pgen, arr.clone()));
                arr
            }
        };
        Some(resolved)
    } else {
        None
    };
    if let Some(resolved) = quick_hits {
        if resolved.iter().any(|x| x.is_some()) {
            let cur_rel = preset_of(&p);
            ui.c.text_fit(rect(ix, y, iw, 16.0), "Início rápido (1 clique)", 11.5, MUTED, Align::Left, Weight::Regular);
            y += 20.0;
            let mut qx = ix;
            let chip_h = 26.0;
            let mut apply_quick: Option<(&'static str, String)> = None;
            for (qi, qp) in QUICK_PACKS.iter().enumerate() {
                let Some(rel) = resolved[qi].as_deref() else { continue };
                let lbl = crate::i18n::tr(qp.label);
                let cw = Ui::pill_chip_raw_w(&lbl);
                if qx + cw > ix + iw && qx > ix {
                    qx = ix;
                    y += chip_h + 6.0;
                }
                let active = !cur_rel.is_empty() && cur_rel.eq_ignore_ascii_case(rel);
                if ui.pill_chip_raw(&format!("shd-qp-{}", qp.id), rect(qx, y, cw, chip_h), &lbl, active, ACCENT) {
                    apply_quick = Some((qp.label, rel.to_string()));
                }
                qx += cw + 6.0;
            }
            y += chip_h + 10.0;
            if let Some((lbl, rel)) = apply_quick {
                if let Some(c) = s.cur() {
                    c.passes.clear();
                    c.params.clear();
                    sp::add_pass(c, lib_dir.join(&rel));
                }
                s.pass = 0;
                s.record_recent(&rel);
                s.changed();
                s.flush();
                ui.s.needs_redraw = true;
                app.toast.info(&crate::i18n::tr("Preset aplicado: {}").replace("{}", &crate::i18n::tr(lbl)));
            }
        }
    }

    if p.passes.is_empty() {
        let emp = rect(ix, y, iw, 44.0);
        ui.c.round(emp, 9.0, BG);
        ui.c.round_line(emp, 9.0, BORDER, 1.0);
        ui.c.text_fit(emp.inset_xy(12.0, 0.0), "Nenhum passe. Use + Passe ou Carregar preset (.slangp).", 12.5, MUTED, Align::Left, Weight::Regular);
        y += 52.0;
    }
    let (root, lib) = (sp::root(), sp::lib_dir());
    let mut act: Option<(usize, i8)> = None;
    let n = p.passes.len();
    for (i, pass) in p.passes.iter().enumerate() {
        let row = rect(ix, y, iw, 48.0);
        if i == s.pass {
            ui.card_on(row);
            ui.c.round_line(row, 9.0, if pass.on { VIOLET.alpha(0.45) } else { ACCENT.alpha(0.42) }, 1.0);
            ui.c.round(rect(row.x + 2.0, row.y + 7.0, 3.0, row.h - 14.0), 1.5, if pass.on { VIOLET } else { ACCENT });
        } else if ui.is_hover(row) {
            ui.c.round(row, 9.0, CARD2);
            ui.c.round_line(row, 9.0, BORDER2, 1.0);
        } else {
            ui.c.round(row, 9.0, BG);
            ui.c.round_line(row, 9.0, BORDER, 1.0);
        }
        let bx = row.right() - 142.0;
        if ui.hit(&format!("shd-row{i}"), rect(row.x, row.y, (bx - row.x - 4.0).max(40.0), row.h)) {
            s.pass = i;
        }
        let color = if pass.on { TEXT } else { MUTED };
        let num_r = rect(row.x + 10.0, y + 12.0, 24.0, 24.0);
        ui.c.round(num_r, 6.0, if pass.on { VIOLET.alpha(0.18) } else { LINE });
        ui.c.round_line(num_r, 6.0, if pass.on { VIOLET.alpha(0.55) } else { BORDER }, 1.0);
        ui.c.text_raw(num_r, &format!("{}", i + 1), 12.0, if pass.on { VIOLET } else { MUTED }, Align::Center, Weight::Semibold);
        let name = pass.path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let rel = pass.path.strip_prefix(&lib).or_else(|_| pass.path.strip_prefix(&root)).unwrap_or(&pass.path).to_string_lossy().into_owned();
        let np = s.params.iter().filter(|x| x.pass == i).count();
        let mut tw = (bx - (num_r.right() + 10.0) - 8.0).max(60.0);
        let (plbl, pcol) = if !pass.on {
            (Some("Desligado"), MUTED)
        } else if i == s.pass {
            (Some("Ativo"), VIOLET)
        } else {
            (None, MUTED)
        };
        if let Some(lbl) = plbl {
            let pbw = (crate::ui::gfx::measure_raw(&crate::i18n::tr(lbl), 11.5, Weight::Semibold) + 18.0).max(28.0);
            if tw - pbw - 8.0 >= 80.0 {
                ui.badge(bx - 6.0 - pbw, y + 14.0, 20.0, lbl, pcol);
                tw -= pbw + 10.0;
            }
        }
        ui.c.text_fit_raw(rect(num_r.right() + 10.0, y + 5.0, tw, 20.0), &name, 13.5, color, Align::Left, Weight::Semibold);
        let sub = crate::i18n::tr("{} · {} parâmetros").replacen("{}", &rel, 1).replacen("{}", &np.to_string(), 1);
        ui.c.text_fit_raw(rect(num_r.right() + 10.0, y + 25.0, tw, 17.0), &sub, 11.0, MUTED, Align::Left, Weight::Regular);
        if ui.button_ex(&format!("shd-up{i}"), rect(bx, y + 10.0, 28.0, 28.0), "▲", false, i > 0) {
            act = Some((i, -1));
        }
        if ui.button_ex(&format!("shd-dn{i}"), rect(bx + 32.0, y + 10.0, 28.0, 28.0), "▼", false, i + 1 < n) {
            act = Some((i, 1));
        }
        let mut on = pass.on;
        let sw_r = rect(bx + 66.0, y + 12.0, 38.0, 24.0);
        if ui.switch(&format!("shd-po{i}"), sw_r, "", &mut on) {
            act = Some((i, 2));
        }
        ui.tip(sw_r, "Ligar ou desligar só este passe");
        if ui.button(&format!("shd-x{i}"), rect(bx + 108.0, y + 10.0, 28.0, 28.0), "✕", false) {
            act = Some((i, 3));
        }
        y += 54.0;
    }
    let mut pass = s.pass;
    if let (Some((i, op)), Some(cur)) = (act, s.cur()) {
        match op {
            -1 | 1 => {
                let j = (i as isize + op as isize) as usize;
                cur.passes.swap(i, j);
                pass = j;
            }
            2 => cur.passes[i].on = !cur.passes[i].on,
            _ => {
                sp::remove_pass(cur, i);
                pass = pass.min(cur.passes.len().saturating_sub(1));
            }
        }
        s.pass = pass;
        s.changed();
    }
    let chain_hint = "O nº 1 roda primeiro, sobre a imagem do jogo; o último fica por cima. Cada linha pode ser um preset inteiro (.slangp) ou um .slang avulso.";
    let ch_h = crate::ui::gfx::measure(chain_hint, 11.5, Weight::Regular, Some(iw)).1.ceil();
    ui.c.text_wrap(rect(ix, y, iw, ch_h + 2.0), chain_hint, 11.5, MUTED, Weight::Regular);
    y += ch_h + 12.0;

    ui.c.line(ix, y, ix + iw, y, LINE, 1.0);
    y += 12.0;
    ui.title(rect(ix, y, iw, 22.0), "Como aplicar");
    y += 30.0;
    let lw = 160.0f32.min(iw * 0.36);
    ui.c.text_fit(rect(ix, y, lw, 32.0), "Modo", 13.5, TEXT2, Align::Left, Weight::Regular);
    // `api=` vem do motor (módulos do jogo e primeiro Present): vazio é jogo ainda não aberto, ainda pode.
    let can = !s.anti_cheat && (p.api.is_empty() || prisma_shader::link::api_supported(&p.api));
    let mode_names: &[&str] = if can { &["Por cima", "Injeção"] } else { &["Por cima"] };
    let mut m = usize::from(can && p.inject);
    if ui.segment("shd-mode", ix + lw, y, 32.0, mode_names, &mut m) {
        if let Some(c) = s.cur() {
            c.inject = m == 1;
            c.fallback.clear();
        }
        s.changed();
        s.flush();
        // O motor escolhe o modo ao abrir; a DLL já no jogo para sozinha ao ler mode=overlay.
        restart();
    }
    if !can {
        let inj = rect(ix + lw + Ui::segment_width(mode_names) + 8.0, y, 108.0, 32.0);
        ui.button_ex("shd-inj", inj, "Injeção", false, false);
        ui.tip(
            inj,
            if s.anti_cheat {
                "Bloqueado: este jogo tem anti-cheat"
            } else {
                "Não suportado neste jogo: a injeção cobre DX9 a 12, OpenGL e Vulkan"
            },
        );
    }
    y += 38.0;
    let how = if can && p.inject {
        "Dentro do jogo, ao mostrar o quadro: atraso menor. Não pega em todo jogo (só DX9 a 12, OpenGL e Vulkan) nem com anti-cheat; HDR fica sem efeito."
    } else {
        "Janela por cima do jogo, capturando a imagem: pega em qualquer janela. A Injeção tem atraso menor, mas não pega em todo jogo nem com anti-cheat."
    };
    let how_h = crate::ui::gfx::measure(how, 11.5, Weight::Regular, Some(iw)).1.ceil();
    ui.c.text_wrap(rect(ix, y, iw, how_h + 2.0), how, 11.5, MUTED, Weight::Regular);
    y += how_h + 10.0;

    // A Injeção não vem no exe: sem os arquivos desta versão o motor fica Por cima, e aqui se baixa.
    if can && p.inject && !crate::shader::files::ready() {
        let (on, got, total, err, why) = {
            let d = INJ.lock().unwrap_or_else(|e| e.into_inner());
            (d.on, d.got, d.total, d.err, d.why)
        };
        let dl_bw = 186.0;
        let text = if on {
            crate::i18n::tr("Baixando o modo Injeção: {} MB").replace("{}", &format!("{:.1}", got as f32 / 1_048_576.0))
        } else if err {
            crate::i18n::tr(why).into_owned()
        } else {
            crate::i18n::tr("O modo Injeção não está baixado: este jogo usa Por cima até baixar.").into_owned()
        };
        let bh = Ui::banner_h((iw - dl_bw - 12.0).max(120.0), "", &text) + if on { 12.0 } else { 0.0 };
        let br = rect(ix, y, iw, bh);
        ui.banner(br, "", "", WARN);
        ui.c.text_wrap_raw(rect(br.x + 14.0, br.y + 9.0, (br.w - dl_bw - 32.0).max(90.0), bh - 16.0), &text, 12.0, TEXT2, Weight::Regular);
        if ui.button_tone("shd-inj-dl", rect(br.right() - 10.0 - dl_bw, br.y + 8.0, dl_bw, 30.0), "Baixar o modo Injeção", WARN, !on) {
            download_inject();
        }
        if on {
            let f = if total > 0 { got as f32 / total as f32 } else { 0.4 };
            ui.progress_bar(rect(br.x + 14.0, br.bottom() - 12.0, br.w - 28.0, 5.0), f, ACCENT);
        }
        y = br.bottom() + 10.0;
    }

    ui.c.text_fit(rect(ix, y, lw, 34.0), "Resolução de entrada", 13.5, TEXT2, Align::Left, Weight::Regular);
    let mut opts: Vec<String> = INPUTS.iter().map(|o| crate::i18n::tr(o.1).into_owned()).collect();
    // Tamanho exato (`LxA`, do Fullscreenizer) aparece como mais uma opção, a última.
    if !INPUTS.iter().any(|o| o.0 == p.input) {
        opts.push(p.input.replace('x', " × "));
    }
    let mut i = INPUTS.iter().position(|o| o.0 == p.input).unwrap_or(INPUTS.len());
    let inp_w = 196.0f32.min(iw - lw);
    if ui.select("shd-input", rect(ix + iw - inp_w, y, inp_w, 34.0), &opts, &mut i) && i < INPUTS.len() {
        if let Some(c) = s.cur() {
            c.input = INPUTS[i].0.to_string();
        }
        s.changed();
    }
    y += 38.0;
    let inp_hint = "Automática acha o tamanho do pixel do jogo e entrega ao filtro a resolução original.";
    let ih_h = crate::ui::gfx::measure(inp_hint, 11.5, Weight::Regular, Some(iw)).1.ceil();
    ui.c.text_wrap(rect(ix, y, iw, ih_h + 2.0), inp_hint, 11.5, MUTED, Weight::Regular);
    y += ih_h + 10.0;

    let mut rec = p.record;
    let rec_lbl = "Gravar e transmitir com o shader";
    let rec_th = crate::ui::gfx::measure(rec_lbl, 13.5, Weight::Regular, Some((iw - 44.0).max(80.0))).1.ceil();
    let rec_h = if rec_th > 22.0 { (rec_th + 8.0).max(30.0) } else { 28.0 };
    let rec_toggled = if rec_th > 22.0 {
        ui.switch_wrap("shd-rec", rect(ix, y, iw, rec_h), rec_lbl, &mut rec)
    } else {
        ui.switch("shd-rec", rect(ix, y, iw, rec_h), rec_lbl, &mut rec)
    };
    if rec_toggled {
        if let Some(c) = s.cur() {
            c.record = rec;
        }
        s.changed();
    }
    y += rec_h + 2.0;
    ui.c.text_fit(rect(ix + 44.0, y, (iw - 44.0).max(80.0), 18.0), "Captura e Compartilhar tela usam a imagem já filtrada", 11.5, MUTED, Align::Left, Weight::Regular);
    y += 24.0;

    // Avisos em faixas tonais (`ui.banner` + `Ui::banner_h`).
    let exe = p.exe.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let warn_banner = |ui: &mut Ui, y: &mut f32, text: &str, button: Option<&str>| -> bool {
        let btn_w = if button.is_some() { 164.0 } else { 0.0 };
        let bh = Ui::banner_h((iw - if btn_w > 0.0 { btn_w + 14.0 } else { 0.0 }).max(120.0), "", text);
        let br = rect(ix, *y, iw, bh);
        ui.banner(br, "", "", WARN);
        let tw = br.w - 28.0 - if btn_w > 0.0 { btn_w + 10.0 } else { 0.0 };
        ui.c.text_wrap(rect(br.x + 14.0, br.y + 9.0, tw.max(90.0), (br.h - 14.0).max(16.0)), text, 12.0, TEXT2, Weight::Regular);
        let hit = button.is_some_and(|b| ui.button_tone("shd-fs", rect(br.right() - 10.0 - btn_w, br.y + (br.h - 30.0) / 2.0, btn_w, 30.0), b, WARN, true));
        *y += bh + 8.0;
        hit
    };
    if s.anti_cheat {
        warn_banner(ui, &mut y, "Anti-cheat detectado: o Prisma não aplica shader neste jogo, nem por cima.", None);
    }
    if !exe.is_empty()
        && !app.cfg.fs_auto(&exe)
        && warn_banner(ui, &mut y, "Em tela cheia exclusiva o filtro some. Use janela sem borda ou ligue o Fullscreenizer para este jogo.", Some("Ligar Fullscreenizer"))
    {
        app.cfg.fs_note(&exe, &p.exe.to_string_lossy());
        if let Some(f) = app.cfg.fs_apps.iter_mut().find(|f| f.exe.eq_ignore_ascii_case(&exe)) {
            f.auto = true;
        }
        app.cfg.save();
    }
    if !s.missing.is_empty() {
        let mtxt = crate::i18n::tr("Faltam arquivos do preset importado (baixe a biblioteca ou copie para ela): {}").replace("{}", &s.missing.join(", "));
        warn_banner(ui, &mut y, &mtxt, None);
    }
    let why = match p.fallback.as_str() {
        "api" => Some(crate::i18n::tr("A Injeção não cobre a API deste jogo ({}); voltou para Por cima.").replace("{}", &p.api)),
        "dll" => Some(crate::i18n::tr("A DLL da Injeção não entrou no jogo; voltou para Por cima.").into_owned()),
        "frames" => Some(crate::i18n::tr("Nenhum quadro do jogo passou pela Injeção; voltou para Por cima.").into_owned()),
        "crash" => Some(crate::i18n::tr("O jogo fechou com erro durante a Injeção; voltou para Por cima.").into_owned()),
        _ => None,
    };
    if let Some(w) = why.filter(|_| !p.inject) {
        warn_banner(ui, &mut y, &w, None);
    }
    if s.hdr {
        warn_banner(ui, &mut y, "Monitor em HDR: a imagem é convertida para SDR antes do filtro (brilho acima do branco é cortado).", None);
    }

    if s.clone_from.is_some() {
        let ctext = "Escolha o jogo de destino para clonar este perfil.";
        let cancel_w = 104.0;
        let bh = Ui::banner_h((iw - cancel_w - 14.0).max(120.0), "", ctext);
        let br = rect(ix, y, iw, bh);
        ui.banner(br, "", "", ACCENT);
        ui.c.text_wrap(rect(br.x + 14.0, br.y + 9.0, (br.w - cancel_w - 32.0).max(90.0), (br.h - 14.0).max(16.0)), ctext, 12.0, TEXT2, Weight::Regular);
        if ui.button("shd-clone-cancel", rect(br.right() - 10.0 - cancel_w, br.y + (br.h - 30.0) / 2.0, cancel_w, 30.0), "Cancelar", false) {
            s.clone_from = None;
        }
        y += bh + 8.0;
    }

    y += 4.0;
    ui.c.line(ix, y, ix + iw, y, LINE, 1.0);
    y += 12.0;

    let clone_w = (crate::ui::gfx::measure("Clonar para outro jogo…", 13.0, Weight::Regular, None).0 + 26.0).clamp(176.0, iw);
    if ui.button("shd-clone", rect(ix, y, clone_w, 32.0), "Clonar para outro jogo…", false) {
        ui.menu("clone-shader-menu", &[("Da lista de programas", true), ("Escolher arquivo .exe", true)]);
    }
    ui.tip(rect(ix, y, clone_w, 32.0), "Copia passes e parâmetros atuais para outro jogo em 1 clique");
    match ui.menu_pick("clone-shader-menu") {
        Some(0) => {
            s.flush();
            s.clone_from = s.profiles.get(s.sel).map(|(path, _)| path.clone());
            app.open_picker(Target::ShaderGame);
        }
        Some(_) => {
            s.flush();
            s.clone_from = s.profiles.get(s.sel).map(|(path, _)| path.clone());
            app.pick_exe_for(Target::ShaderGame);
        }
        None => {}
    }
    y += 40.0;

    let fbw = ((iw - 16.0) / 3.0).floor().min(150.0);
    if let Some(mut text) = s.naming.take() {
        ui.search("shd-pname", rect(ix, y, (iw - 2.0 * fbw - 16.0).max(100.0), 34.0), &mut text, "Nome do preset");
        let name = preset_name(&text);
        let taken = sp::root().join(format!("{name}.slangp")).exists();
        if taken {
            ui.c.text_fit(rect(ix, y + 38.0, (iw - 2.0 * fbw - 16.0).max(100.0), 18.0), "Esse nome já existe", 12.0, WARN, Align::Left, Weight::Regular);
        }
        let ok = !name.is_empty() && !taken;
        let key = |vk| ui.focused("shd-pname") && ui.s.nav.iter().any(|&(k, _)| k == vk);
        let (enter, esc) = (key(0x0D), key(0x1B));
        let mut done = ui.button("shd-pname-no", rect(ix + iw - 2.0 * fbw - 8.0, y, fbw, 34.0), "Cancelar", false) || esc;
        if ui.button_prism("shd-pname-ok", rect(ix + iw - fbw, y, fbw, 34.0), "Salvar", ok) || (enter && ok) {
            s.flush();
            export(app, s, &name);
            done = true;
        }
        if !done {
            s.naming = Some(text);
        }
        y += 64.0;
        ui.s.needs_redraw |= s.left_h != y - inner.y;
        s.left_h = y - inner.y;
        ui.end_scroll();
        return;
    }
    if ui.button_prism("shd-save", rect(ix + iw - fbw, y, fbw, 34.0), "Salvar perfil", true) {
        s.flush();
        s.saved = s.cur().cloned();
        app.toast.info("Perfil salvo para este jogo");
    }
    if ui.button("shd-export", rect(ix + iw - 2.0 * fbw - 8.0, y, fbw, 34.0), "Salvar como preset", false) {
        s.naming = s.profiles.get(s.sel).map(|p| suggest(&p.1));
        crate::ui::focus_on(ui.s, "shd-pname");
    }
    let dirty = s.saved.as_ref() != s.profiles.get(s.sel).map(|p| &p.1);
    if ui.button_ex("shd-undo", rect(ix + iw - 3.0 * fbw - 16.0, y, fbw, 34.0), "Descartar", false, dirty) {
        if let (Some(old), Some(cur)) = (s.saved.clone(), s.cur()) {
            *cur = old;
            s.changed();
            s.flush();
            app.toast.info("Voltou ao último salvo");
        }
    }
    y += 46.0;
    s.left_h = y - inner.y;
    ui.end_scroll();
}

fn params_card(ui: &mut Ui, s: &mut St, r: Rect) {
    ui.card(r);
    let ix = r.x + 16.0;
    let iw = r.w - 32.0;
    let pass = s.pass;
    let title = s
        .profiles
        .get(s.sel)
        .and_then(|p| p.1.passes.get(pass))
        .map(|x| x.path.file_stem().unwrap_or_default().to_string_lossy().into_owned());
    let reset_w = (crate::ui::gfx::measure("Restaurar padrão", 13.0, Weight::Regular, None).0 + 24.0).clamp(132.0, 174.0);
    match &title {
        Some(t) => ui.c.text_fit_raw(rect(ix, r.y + 11.0, (iw - reset_w - 10.0).max(80.0), 22.0), t, 15.0, TEXT, Align::Left, Weight::Semibold),
        None => ui.title(rect(ix, r.y + 11.0, (iw - reset_w - 10.0).max(80.0), 22.0), "Parâmetros"),
    }
    ui.c.text_fit(rect(ix, r.y + 33.0, (iw - reset_w - 10.0).max(80.0), 17.0), "Ajustes ao vivo · laranja = diferente do padrão", 11.5, MUTED, Align::Left, Weight::Regular);
    let mine: Vec<Param> = s.params.iter().filter(|x| x.pass == pass).cloned().collect();
    if ui.button_ex("shd-reset", rect(r.right() - 16.0 - reset_w, r.y + 12.0, reset_w, 32.0), "Restaurar padrão", false, !mine.is_empty()) {
        if let Some(c) = s.cur() {
            for m in &mine {
                c.set_param(&m.name, None);
            }
        }
        s.changed();
    }

    let sw_w = (crate::ui::gfx::measure("Só os alterados", 13.5, Weight::Regular, None).0 + 50.0).clamp(132.0, 186.0);
    let mut y = r.y + 56.0;
    let mut only = s.only_changed;
    if iw >= sw_w + 170.0 {
        ui.search("shd-q", rect(ix, y, iw - sw_w - 10.0, 32.0), &mut s.q, "Buscar parâmetro (ex.: mask, scan, gamma)");
        if ui.switch("shd-only", rect(ix + iw - sw_w, y + 2.0, sw_w, 28.0), "Só os alterados", &mut only) {
            s.only_changed = only;
        }
        y += 42.0;
    } else {
        ui.search("shd-q", rect(ix, y, iw, 32.0), &mut s.q, "Buscar parâmetro (ex.: mask, scan, gamma)");
        y += 38.0;
        if ui.switch("shd-only", rect(ix, y, iw, 26.0), "Só os alterados", &mut only) {
            s.only_changed = only;
        }
        y += 32.0;
    }

    let Some(cur) = s.profiles.get(s.sel).map(|p| p.1.clone()) else { return };
    let q = s.q.to_lowercase();
    let rows: Vec<&Param> = mine
        .iter()
        .filter(|m| q.is_empty() || m.name.to_lowercase().contains(&q) || m.desc.to_lowercase().contains(&q))
        .filter(|m| !s.only_changed || cur.param(&m.name).is_some())
        .collect();
    let foot_h = 42.0;
    let list = rect(ix, y, iw - crate::ui::BAR_W - 2.0, (r.bottom() - y - foot_h - 6.0).max(60.0));
    if rows.is_empty() {
        let msg = if title.is_none() {
            "Nenhum passe selecionado."
        } else if mine.is_empty() {
            "Este passe não tem parâmetros."
        } else {
            "Nenhum parâmetro corresponde ao filtro."
        };
        ui.c.text(rect(ix, list.y + 6.0, iw, 24.0), msg, 13.0, MUTED, Align::Left, Weight::Regular);
    }
    let set = param_list(ui, "shd", list, &rows, &cur);
    if let Some((name, v)) = set {
        if let Some(c) = s.cur() {
            c.set_param(&name, v);
        }
        s.changed();
    }
    ui.c.line(ix, r.bottom() - foot_h - 2.0, ix + iw, r.bottom() - foot_h - 2.0, LINE, 1.0);
    ui.c.text_wrap(
        rect(ix, r.bottom() - foot_h + 4.0, iw, foot_h - 6.0),
        "Mínimo, máximo e passo vêm do próprio shader. A mudança aparece no jogo na hora; laranja é diferente do padrão. Clique em ↺ ou botão direito para voltar.",
        11.0,
        MUTED,
        Weight::Regular,
    );
}

/// Lista de parâmetros com deslizantes (página Shaders e ajustes do Fullscreenizer): devolve o que mudou neste
/// quadro, `None` no valor quando ele volta ao padrão.
pub fn param_list(ui: &mut Ui, id: &str, list: Rect, rows: &[&Param], cur: &Profile) -> Option<(String, Option<f32>)> {
    const ROW: f32 = 74.0;
    ui.begin_scroll(&format!("{id}-params"), list, (rows.len() as f32 * ROW).max(1.0));
    let first = (ui.scroll_y() / ROW) as usize;
    let last = first + (list.h / ROW) as usize + 2;
    let mut set: Option<(String, Option<f32>)> = None;
    for (i, m) in rows.iter().enumerate().take(last).skip(first) {
        let y = list.y + i as f32 * ROW;
        let card = rect(list.x, y, list.w, ROW - 6.0);
        let v = cur.param(&m.name).unwrap_or(m.default);
        let changed = cur.param(&m.name).is_some();
        ui.c.round(card, 8.0, BG);
        ui.c.round_line(card, 8.0, if changed { WARN.alpha(0.45) } else { LINE }, 1.0);
        let x = card.x + 10.0;
        let w = (card.w - 20.0).max(60.0);
        let rst_w = if changed { 24.0 } else { 0.0 };
        let val_w = 68.0;
        let desc_w = (w - val_w - rst_w - if changed { 10.0 } else { 6.0 }).max(60.0);
        ui.c.text_fit(rect(x, card.y + 6.0, desc_w, 20.0), &m.desc, 12.5, TEXT, Align::Left, Weight::Regular);
        let val_x = card.right() - 10.0 - rst_w - if changed { 6.0 } else { 0.0 } - val_w;
        ui.c.text_raw(rect(val_x, card.y + 6.0, val_w, 20.0), &fmt(v, m.step), 12.5, if changed { WARN } else { TEXT2 }, Align::Right, Weight::Semibold);
        if changed {
            let rr = rect(card.right() - 10.0 - rst_w, card.y + 6.0, rst_w, 20.0);
            if ui.button(&format!("{id}-pr-{}", m.name), rr, "↺", false) {
                set = Some((m.name.clone(), None));
            }
            ui.tip(rr, "Voltar ao padrão");
        }
        let span = m.max - m.min;
        let mut t = if span > 0.0 { (v - m.min) / span } else { 0.0 };
        if ui.slider(&format!("{id}-p-{}", m.name), rect(x + 4.0, card.y + 27.0, w - 8.0, 20.0), &mut t) {
            let nv = snap(m, m.min + t * span);
            set = Some((m.name.clone(), ((nv - m.default).abs() > m.step.abs() * 0.01 + f32::EPSILON).then_some(nv)));
        }
        ui.c.text_raw(rect(x, card.y + 47.0, 56.0, 16.0), &fmt(m.min, m.step), 10.5, MUTED, Align::Left, Weight::Regular);
        let mid = format!("{} · {} {}", m.name, crate::i18n::tr("padrão"), fmt(m.default, m.step));
        ui.c.text_fit_raw(rect(x + 56.0, card.y + 47.0, (w - 112.0).max(40.0), 16.0), &mid, 10.5, MUTED, Align::Center, Weight::Regular);
        ui.c.text_raw(rect(x + w - 56.0, card.y + 47.0, 56.0, 16.0), &fmt(m.max, m.step), 10.5, MUTED, Align::Right, Weight::Regular);
        // Botão direito volta o valor ao padrão.
        if ui.right_hit(card) && changed {
            set = Some((m.name.clone(), None));
        }
    }
    ui.end_scroll();
    set
}

/// Navegador da biblioteca: pastas à esquerda, presets à direita, busca com cache sem cópias por quadro,
/// botão ★ de favoritos e pílulas Todos / Favoritos / Recentes.
fn browse_sheet(ui: &mut Ui, app: &mut App, s: &mut St) {
    let lib = sp::lib_dir();
    let pgen = pack_gen();
    let need_catalog = s.browse.as_ref().is_some_and(|b| b.cached_pack_gen != pgen);
    if need_catalog {
        let lib_list = s.lib.get_or_insert_with(|| scan(&lib));
        let user_list = mine();
        if let Some(b) = s.browse.as_mut() {
            b.rebuild_catalog(lib_list, user_list, pgen);
        }
    }
    let ext = &mut s.ext;
    let ext_mtime = &mut s.ext_mtime;
    let favs_gen_ref = &mut s.favs_gen;
    let Some(b) = s.browse.as_mut() else { return };

    let r = ui.sheet(760.0, 560.0);
    let ix = r.x + 20.0;
    let iw = r.w - 40.0;
    let title = if b.replace { "Carregar preset (substitui os passes)" } else { "Adicionar passe" };
    ui.c.text_fit(rect(ix, r.y + 16.0, iw - 42.0, 26.0), title, 16.5, TEXT, Align::Left, Weight::Semibold);
    let mut close = ui.button("shd-bx", rect(r.right() - 20.0 - 30.0, r.y + 14.0, 30.0, 30.0), "✕", false);
    let hint = crate::i18n::tr("Buscar em {} presets (ex.: lottes, ntsc, vhs)").replace("{}", &b.entries.len().to_string());
    ui.search("shd-bq", rect(ix, r.y + 52.0, iw, 34.0), &mut b.q, &hint);

    // Pílulas de filtro: Todos / ★ Favoritos / Recentes.
    let pill_y = r.y + 94.0;
    let pill_h = 26.0;
    let pills: [(BrowseFilter, String, Color); 3] = [
        (BrowseFilter::All, format!("{} ({})", crate::i18n::tr("Todos"), b.entries.len()), ACCENT),
        (BrowseFilter::Favorites, format!("★ {} ({})", crate::i18n::tr("Favoritos"), ext.favorites.len()), WARN),
        (BrowseFilter::Recents, format!("{} ({})", crate::i18n::tr("Recentes"), ext.recents.len()), VIOLET),
    ];
    let mut px = ix;
    for (mode, lbl, col) in &pills {
        let pw = Ui::pill_chip_raw_w(lbl);
        if ui.pill_chip_raw(&format!("shd-bflt-{}", *mode as u8), rect(px, pill_y, pw, pill_h), lbl, b.filter == *mode, *col) {
            b.filter = *mode;
        }
        px += pw + 6.0;
    }

    let body = rect(ix, r.y + 128.0, iw, r.h - 128.0 - 66.0);
    let dw = 200.0;
    let dl_box = rect(body.x, body.y, dw, body.h);
    ui.c.round(dl_box, 9.0, BG);
    ui.c.round_line(dl_box, 9.0, BORDER, 1.0);
    let fl_box = rect(body.x + dw + 12.0, body.y, body.w - dw - 12.0, body.h);
    ui.c.round(fl_box, 9.0, BG);
    ui.c.round_line(fl_box, 9.0, BORDER, 1.0);

    let dl = rect(dl_box.x + 6.0, dl_box.y + 6.0, dl_box.w - 12.0 - crate::ui::BAR_W, dl_box.h - 12.0);
    let searching = !b.q.trim().is_empty();
    ui.begin_scroll("shd-bdirs", dl, (b.dirs.len() as f32 * 30.0).max(1.0));
    for (i, (d, n)) in b.dirs.iter().enumerate() {
        let row = rect(dl.x, dl.y + i as f32 * 30.0, dl.w, 28.0);
        let on = b.filter == BrowseFilter::All && i == b.dir && !searching;
        if on {
            ui.card_on(row);
        } else if ui.is_hover(row) {
            ui.c.round(row, 6.0, CARD);
        }
        let label = match d.as_str() {
            "" => ".",
            ".." => "Meus presets",
            d => d,
        };
        ui.c.text_fit(rect(row.x + 10.0, row.y, row.w - 48.0, 28.0), label, 13.0, if on { TEXT } else { TEXT2 }, Align::Left, if on { Weight::Semibold } else { Weight::Regular });
        ui.c.text_raw(rect(row.right() - 42.0, row.y, 34.0, 28.0), &n.to_string(), 11.5, MUTED, Align::Right, Weight::Regular);
        if ui.hit(&format!("shd-bd{i}"), row) {
            b.filter = BrowseFilter::All;
            b.dir = i;
            b.q.clear();
        }
    }
    ui.end_scroll();

    b.ensure_filtered(pgen, *favs_gen_ref, ext);
    let fl = rect(fl_box.x + 6.0, fl_box.y + 6.0, fl_box.w - 12.0 - crate::ui::BAR_W, fl_box.h - 12.0);
    if b.entries.is_empty() {
        ui.c.text_wrap(rect(fl.x + 8.0, fl.y + 8.0, fl.w - 16.0, 40.0), "A biblioteca está vazia. Baixe na aba Biblioteca & Atalhos ou importe um preset.", 13.0, MUTED, Weight::Regular);
    } else if b.filtered.is_empty() {
        let msg = match b.filter {
            BrowseFilter::Favorites => "Nenhum favorito salvo. Clique na ★ de um preset para favoritar.",
            BrowseFilter::Recents => "Nenhum preset usado recentemente ainda.",
            BrowseFilter::All => "Nenhum preset encontrado.",
        };
        ui.c.text_wrap(rect(fl.x + 8.0, fl.y + 8.0, fl.w - 16.0, 36.0), msg, 13.0, MUTED, Weight::Regular);
    }
    ui.begin_rows("shd-bfiles", fl, (b.filtered.len() as f32 * 30.0).max(1.0));
    let first = (ui.scroll_y() / 30.0) as usize;
    let last = (first + (fl.h / 30.0) as usize + 2).min(b.filtered.len());
    let mut add = None;
    let mut toggle_fav: Option<String> = None;
    let show_full = !b.q.trim().is_empty() || b.filter != BrowseFilter::All;
    for (vis_i, &entry_idx) in b.filtered.iter().enumerate().take(last).skip(first) {
        let entry = &b.entries[entry_idx];
        let row = rect(fl.x, fl.y + vis_i as f32 * 30.0, fl.w, 28.0);
        let on = b.file.as_deref() == Some(entry.rel.as_str());
        if on {
            ui.card_on(row);
        } else if ui.is_hover(row) {
            ui.c.round(row, 6.0, CARD);
        }
        let ext_lbl = if entry.is_slangp { ".slangp" } else { ".slang" };
        let ebw = (crate::ui::gfx::measure_raw(ext_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
        let star_w = 28.0;
        let star_r = rect(row.right() - 6.0 - star_w, row.y + 2.0, star_w, 24.0);
        let badge_x = star_r.x - 6.0 - ebw;
        ui.badge_raw(badge_x, row.y + 4.0, 20.0, ext_lbl, if entry.is_slangp { ACCENT } else { MUTED });

        let is_fav = ext.is_favorite(&entry.rel);
        if ui.button_tone(&format!("shd-bfav{vis_i}"), star_r, if is_fav { "★" } else { "☆" }, if is_fav { WARN } else { MUTED }, true) {
            toggle_fav = Some(entry.rel.clone());
        }
        ui.tip(star_r, if is_fav { "Remover dos favoritos" } else { "Adicionar aos favoritos" });

        let shown = if show_full { entry.rel.as_str() } else { entry.short.as_str() };
        ui.c.text_fit_raw(rect(row.x + 10.0, row.y, (badge_x - row.x - 14.0).max(60.0), 28.0), shown, 13.0, if on { TEXT } else { TEXT2 }, Align::Left, Weight::Regular);
        // Segundo clique no escolhido adiciona, como um clique duplo.
        let hit_r = rect(row.x, row.y, (star_r.x - row.x - 4.0).max(40.0), row.h);
        if ui.hit(&format!("shd-bf{vis_i}"), hit_r) {
            if on {
                add = Some(entry.rel.clone());
            }
            b.file = Some(entry.rel.clone());
        }
    }
    ui.end_scroll();

    if let Some(rel) = toggle_fav {
        let ep = sp::ext_config_path();
        let cur_m = mtime(&ep);
        if cur_m != *ext_mtime {
            *ext = ShadersExtConfig::load_from(&ep);
            *ext_mtime = cur_m;
        }
        ext.toggle_favorite(&rel);
        *favs_gen_ref = favs_gen_ref.wrapping_add(1);
        if ext.save_to(&ep).is_ok() {
            *ext_mtime = mtime(&ep);
        }
        ui.s.needs_redraw = true;
    }

    let fy = r.bottom() - 50.0;
    ui.c.line(ix, fy - 10.0, ix + iw, fy - 10.0, LINE, 1.0);
    if b.replace {
        // Um .slangp de qualquer lugar, do RetroArch inclusive: vai para Meus presets com os caminhos na biblioteca.
        if ui.button("shd-bimport", rect(ix, fy, 166.0, 34.0), "Importar preset…", false) {
            pick(app, PICK_IMPORT);
            close = true;
        }
    } else {
        ui.c.text_wrap(rect(ix, fy, iw - 320.0, 34.0), "Preset (.slangp) entra como um passe com todas as passadas dele; .slang entra como uma passada só.", 11.0, MUTED, Weight::Regular);
    }
    if ui.button("shd-bcancel", rect(r.right() - 310.0, fy, 122.0, 34.0), "Cancelar", false) {
        close = true;
    }
    let label = if b.replace { "Carregar" } else { "Adicionar ao fim" };
    if ui.button_prism("shd-bok", rect(r.right() - 180.0, fy, 160.0, 34.0), label, b.file.is_some()) {
        add = b.file.clone();
    }
    let replace = b.replace;
    if let Some(f) = add {
        if let Some(c) = s.cur() {
            if replace {
                c.passes.clear();
                c.params.clear();
            }
            sp::add_pass(c, f.strip_prefix("..\\").map_or_else(|| lib.join(&f), |m| sp::root().join(m)));
            let n = c.passes.len();
            s.pass = n - 1;
            s.tab = 1;
            s.record_recent(&f);
            s.changed();
            s.flush();
        }
        close = true;
    }
    if close {
        s.browse = None;
        ui.s.needs_redraw = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(min: f32, max: f32, step: f32) -> Param {
        Param { name: "x".into(), desc: String::new(), default: 0.0, min, max, step, pass: 0 }
    }

    #[test]
    fn nome_do_preset_vira_nome_de_arquivo() {
        assert_eq!(preset_name("  CRT: Mega/Drive (2)  "), "CRT_ Mega_Drive (2)");
        assert_eq!(preset_name("   "), "");
    }

    #[test]
    fn valor_no_passo_e_nos_limites() {
        assert_eq!(snap(&p(-20.0, 0.0, 1.0), -13.6), -14.0);
        assert_eq!(snap(&p(0.0, 2.0, 0.1), 5.0), 2.0);
        assert!((snap(&p(0.0, 0.125, 0.01), 0.0312) - 0.03).abs() < 1e-6);
        assert_eq!(decimals(0.05), 2);
        assert_eq!(decimals(1.0), 0);
    }

    #[test]
    fn biblioteca_lista_presets_e_pula_as_passadas() {
        let d = std::env::temp_dir().join(format!("prisma-shd-scan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for f in ["crt\\crt-lottes.slangp", "crt\\shaders\\lottes.slang", "meus\\a.slang", "leia.txt"] {
            let p = d.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "").unwrap();
        }
        assert_eq!(scan(&d), vec!["crt\\crt-lottes.slangp".to_string(), "meus\\a.slang".to_string()]);
        assert_eq!(top_dir("crt\\crt-lottes.slangp"), "crt");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn preset_do_perfil_e_a_lista_do_launcher() {
        let pass = |path: PathBuf| Pass { on: true, path };
        let one = |path: PathBuf| Profile { passes: vec![pass(path)], ..Profile::default() };
        assert_eq!(preset_of(&one(sp::lib_dir().join("crt").join("crt-lottes.slangp"))), "crt\\crt-lottes.slangp");
        assert_eq!(preset_of(&one(sp::root().join("meu.slangp"))), "..\\meu.slangp");
        assert_eq!(preset_of(&one(PathBuf::from(r"C:\fora\x.slangp"))), "");
        assert_eq!(preset_of(&Profile::default()), "");
        let two = Profile { passes: vec![pass(sp::root().join("a.slangp")), pass(sp::root().join("b.slangp"))], ..Profile::default() };
        assert_eq!(preset_of(&two), "");
        // O quadro do pipe é de 64 KB: a lista para quando o orçamento acaba, sem cortar um item no meio.
        let list = ["a".repeat(10), "b".repeat(10), "c".repeat(10)];
        assert_eq!(fit(list.iter().cloned(), 32), vec![list[0].clone(), list[1].clone()]);
        assert!(fit(list.iter().cloned(), 0).is_empty());
    }

    #[test]
    fn so_o_perfil_principal_inicia_o_motor() {
        let open: std::collections::HashSet<String> = ["game.exe".to_string()].into();
        let p = Profile { exe: PathBuf::from(r"C:\Jogos\Game.exe"), ..Profile::default() };
        assert!(starts(&sp::path_for(&p.exe), &p, &open));
        assert!(!starts(&sp::profiles_dir().join("game-crt.txt"), &p, &open));
        assert!(!starts(&sp::path_for(&p.exe), &Profile { on: false, ..p.clone() }, &open));
        assert!(!starts(&sp::path_for(&p.exe), &p, &Default::default()));
    }

    #[test]
    fn filtro_de_perfis_de_jogos() {
        let mk = |name: &str, exe: &str, on: bool, inject: bool, pass: &str| Profile {
            name: name.into(),
            exe: PathBuf::from(exe),
            on,
            inject,
            passes: if pass.is_empty() { Vec::new() } else { vec![Pass { on: true, path: PathBuf::from(pass) }] },
            ..Profile::default()
        };
        let cv = mk("Castlevania", r"C:\Games\cv.exe", true, true, r"crt\crt-lottes.slangp");
        let sh = mk("Shadow Hearts", r"C:\Games\sh.exe", false, false, "");
        assert!(profile_matches(&cv, false, 0, ""));
        assert!(profile_matches(&cv, false, 1, "lottes"));
        assert!(profile_matches(&cv, false, 2, "cv"));
        assert!(!profile_matches(&cv, false, 3, ""));
        assert!(!profile_matches(&cv, true, 1, ""));
        assert!(profile_matches(&cv, true, 4, "castle"));
        assert!(profile_matches(&sh, false, 3, "shadow"));
        assert!(!profile_matches(&sh, false, 1, ""));
    }

    #[test]
    fn browse_cache_filters_accents_favorites_and_recents() {
        assert_eq!(fold_search("Clássico Nítido Çãõ"), "classico nitido cao");
        let lib = vec![
            "crt\\crt-lottes.slangp".to_string(),
            "crt\\crt-clássico.slangp".to_string(),
            "vhs\\vhs.slangp".to_string(),
        ];
        let mine = vec!["..\\meu-preset.slangp".to_string()];
        let mut ext = ShadersExtConfig::default();
        ext.toggle_favorite("vhs\\vhs.slangp");
        ext.record_recent("crt\\crt-lottes.slangp");
        ext.record_recent("..\\meu-preset.slangp");

        let mut b = Browse::new(true);
        b.rebuild_catalog(&lib, mine, 1);
        assert_eq!(b.entries.len(), 4);
        assert_eq!(b.dirs.len(), 3);

        // Busca insensível a acentos.
        b.q = "classico".into();
        b.ensure_filtered(1, 1, &ext);
        assert_eq!(b.filtered.len(), 1);
        assert_eq!(b.entries[b.filtered[0]].rel, "crt\\crt-clássico.slangp");

        // Filtro Favoritos.
        b.q.clear();
        b.filter = BrowseFilter::Favorites;
        b.ensure_filtered(1, 1, &ext);
        assert_eq!(b.filtered.len(), 1);
        assert_eq!(b.entries[b.filtered[0]].rel, "vhs\\vhs.slangp");

        // Filtro Recentes preserva ordem mais recente primeiro.
        b.filter = BrowseFilter::Recents;
        b.ensure_filtered(1, 1, &ext);
        assert_eq!(b.filtered.len(), 2);
        assert_eq!(b.entries[b.filtered[0]].rel, "..\\meu-preset.slangp");
        assert_eq!(b.entries[b.filtered[1]].rel, "crt\\crt-lottes.slangp");
    }

    /// Download de verdade (uns 50 MB): `PRISMA_SHD_LIB=<pasta> cargo test baixa -- --ignored`.
    #[test]
    #[ignore]
    fn baixa_biblioteca() {
        let lib = PathBuf::from(std::env::var("PRISMA_SHD_LIB").expect("PRISMA_SHD_LIB"));
        assert!(fetch(&lib).is_some());
        assert!(lib.join("crt").is_dir());
        assert!(scan(&lib).iter().any(|f| f.ends_with("crt-lottes.slangp")));
    }
}

//! Atalhos da pesquisa: programas do menu Iniciar, perguntas na internet ou a uma IA e comandos
//! do PowerShell e do CMD, abertos sem herdar o administrador do Prisma quando não se pede.

use std::collections::HashMap;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::sys::catalog::StartApp;
use crate::sys::index::fold;

// ---------- Programas ----------

#[derive(Default)]
struct Apps {
    list: Vec<StartApp>,
    folded: Vec<Vec<u8>>,
    at: Option<Instant>,
    loading: bool,
}

static APPS: LazyLock<Mutex<Apps>> = LazyLock::new(Default::default);
static APPS_VER: AtomicU64 = AtomicU64::new(0);

/// O menu Iniciar é lido de novo quando a lista passa disso.
const FRESH: Duration = Duration::from_secs(300);

/// Muda sempre que a lista de programas muda.
pub fn apps_version() -> u64 {
    APPS_VER.load(Ordering::Relaxed)
}

fn wake(notify: isize) {
    unsafe {
        let h = Some(HWND(notify as *mut _));
        let _ = PostMessageW(h, crate::app::WM_FIND_DONE, WPARAM(0), LPARAM(0));
        let _ = PostMessageW(h, crate::app::WM_FIND_DONE, WPARAM(1), LPARAM(0));
    }
}

/// Lê o menu Iniciar em segundo plano, se a lista não for recente.
pub fn refresh_apps(notify: isize) {
    {
        let mut a = APPS.lock().unwrap();
        if a.loading || a.at.is_some_and(|t| t.elapsed() < FRESH) {
            return;
        }
        a.loading = true;
    }
    let _ = std::thread::Builder::new().name("menu-iniciar".into()).spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let mut list = crate::sys::catalog::start_apps();
        CoUninitialize();
        let mut seen = std::collections::HashSet::new();
        list.retain(|a| seen.insert(a.name.to_lowercase()));
        let folded = list
            .iter()
            .map(|a| {
                let mut v = Vec::new();
                fold(&a.name, &mut v);
                v
            })
            .collect();
        let mut a = APPS.lock().unwrap();
        a.list = list;
        a.folded = folded;
        a.at = Some(Instant::now());
        a.loading = false;
        drop(a);
        APPS_VER.fetch_add(1, Ordering::Relaxed);
        wake(notify);
    });
}

fn find_sub(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Programas cujo nome tem todas as palavras digitadas. O nome exato vem primeiro, depois o que
/// começa assim, depois palavra que começa assim e por fim o que só contém.
pub fn find_apps(q: &str, max: usize) -> Vec<StartApp> {
    let mut fq = Vec::new();
    fold(q.trim(), &mut fq);
    if fq.len() < 2 {
        return Vec::new();
    }
    let words: Vec<&[u8]> = fq.split(|&b| b == b' ').filter(|w| !w.is_empty()).collect();
    let a = APPS.lock().unwrap();
    let mut hits: Vec<(u8, usize, usize)> = Vec::new();
    for (i, name) in a.folded.iter().enumerate() {
        let mut word_start = true;
        let mut ok = true;
        for w in &words {
            match find_sub(name, w) {
                None => {
                    ok = false;
                    break;
                }
                Some(p) => {
                    let starts = p == 0 || !name[p - 1].is_ascii_alphanumeric();
                    word_start &= starts;
                }
            }
        }
        if !ok {
            continue;
        }
        let rank = if *name == fq {
            0
        } else if name.starts_with(&fq) {
            1
        } else if word_start {
            2
        } else {
            3
        };
        hits.push((rank, name.len(), i));
    }
    hits.sort();
    hits.iter().take(max).map(|&(_, _, i)| a.list[i].clone()).collect()
}

/// Programa do menu Iniciar com este nome, sem diferença de maiúsculas.
fn installed(names: &[&str]) -> Option<StartApp> {
    let a = APPS.lock().unwrap();
    a.list.iter().find(|p| names.iter().any(|n| p.name.eq_ignore_ascii_case(n))).cloned()
}

/// Abre como o menu Iniciar abriria. Como administrador só programas comuns: os da Loja não
/// aceitam e abrem normalmente.
pub fn launch_app(a: &StartApp, admin: bool, elevated: bool) -> bool {
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
    let low = a.path.to_ascii_lowercase();
    if admin && low.ends_with(".exe") && !low.contains("\\windowsapps\\") {
        let dir = std::path::Path::new(&a.path).parent().map(|p| p.display().to_string()).unwrap_or_default();
        return if elevated { std::process::Command::new(&a.path).current_dir(&dir).spawn().is_ok() } else { run_admin(&a.path, "", &dir) };
    }
    std::process::Command::new(crate::sys::system_tool("explorer")).raw_arg(format!("\"shell:AppsFolder\\{}\"", a.id)).spawn().is_ok()
}

// ---------- Internet e IAs ----------

pub struct Engine {
    pub key: &'static str,
    pub name: &'static str,
    pub ai: bool,
    url: &'static str,
    /// O site aceita a pergunta no endereço.
    prefill: bool,
    /// Nomes do aplicativo no menu Iniciar.
    apps: &'static [&'static str],
}

pub const ENGINES: &[Engine] = &[
    Engine { key: "google", name: "Google", ai: false, url: "https://www.google.com/search?q=", prefill: true, apps: &[] },
    Engine { key: "bing", name: "Bing", ai: false, url: "https://www.bing.com/search?q=", prefill: true, apps: &[] },
    Engine { key: "duckduckgo", name: "DuckDuckGo", ai: false, url: "https://duckduckgo.com/?q=", prefill: true, apps: &[] },
    Engine { key: "brave", name: "Brave Search", ai: false, url: "https://search.brave.com/search?q=", prefill: true, apps: &[] },
    Engine { key: "claude", name: "Claude", ai: true, url: "https://claude.ai/new?q=", prefill: true, apps: &["Claude"] },
    Engine { key: "chatgpt", name: "ChatGPT", ai: true, url: "https://chatgpt.com/?q=", prefill: true, apps: &["ChatGPT"] },
    Engine { key: "gemini", name: "Gemini", ai: true, url: "https://gemini.google.com/app", prefill: false, apps: &["Gemini", "Google Gemini"] },
    Engine { key: "copilot", name: "Copilot", ai: true, url: "https://copilot.microsoft.com/?q=", prefill: true, apps: &["Copilot", "Microsoft Copilot"] },
    Engine { key: "perplexity", name: "Perplexity", ai: true, url: "https://www.perplexity.ai/search?q=", prefill: true, apps: &["Perplexity"] },
    Engine { key: "grok", name: "Grok", ai: true, url: "https://grok.com/?q=", prefill: true, apps: &["Grok"] },
    Engine { key: "deepseek", name: "DeepSeek", ai: true, url: "https://chat.deepseek.com/", prefill: false, apps: &["DeepSeek"] },
];

/// Aplicativo instalado deste buscador ou IA.
pub fn engine_app(i: usize) -> Option<StartApp> {
    let e = ENGINES.get(i)?;
    if e.apps.is_empty() {
        return None;
    }
    installed(e.apps)
}

/// Escolhidos nas opções. Sem escolha: o Google e as IAs instaladas.
pub fn chosen(cfg: &str) -> Vec<usize> {
    match cfg {
        "" => (0..ENGINES.len()).filter(|&i| i == 0 || (ENGINES[i].ai && engine_app(i).is_some())).collect(),
        "-" => Vec::new(),
        s => {
            let keys: Vec<&str> = s.split(',').map(str::trim).collect();
            (0..ENGINES.len()).filter(|&i| keys.contains(&ENGINES[i].key)).collect()
        }
    }
}

/// A pergunta não chega pronta e vai pela área de transferência.
pub fn needs_paste(i: usize) -> bool {
    engine_app(i).is_some() || !ENGINES[i].prefill
}

fn encode(q: &str) -> String {
    let mut out = String::new();
    for b in q.trim().bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Abre o buscador ou a IA. Devolve true quando a pergunta tem de ir copiada para colar.
pub fn ask(i: usize, q: &str) -> bool {
    let Some(e) = ENGINES.get(i) else { return false };
    if let Some(a) = engine_app(i) {
        launch_app(&a, false, false);
        return true;
    }
    let url = if e.prefill { format!("{}{}", e.url, encode(q)) } else { e.url.to_string() };
    crate::pages::search::open(&url);
    !e.prefill
}

/// Parece pergunta: termina com "?" ou começa com palavra de pergunta.
pub fn is_question(q: &str) -> bool {
    let t = q.trim();
    if t.ends_with('?') {
        return t.chars().count() > 3;
    }
    let mut f = Vec::new();
    fold(t, &mut f);
    let f = String::from_utf8_lossy(&f).to_string();
    let first = f.split_whitespace().next().unwrap_or_default();
    let words = f.split_whitespace().count();
    const ASK: &[&str] = &[
        "como", "qual", "quais", "quando", "onde", "quem", "quanto", "quantos", "quantas", "porque", "por", "o", "pra", "para", "what", "how", "why", "when", "where", "who", "which", "whats", "is", "are", "can", "does", "do", "should",
    ];
    words >= 3 && ASK.contains(&first) && (first != "o" || f.starts_with("o que ")) && (first != "por" || f.starts_with("por que ")) && (!matches!(first, "pra" | "para") || f.contains(" que "))
}

// ---------- Comandos ----------

/// PowerShell 7 se instalado, senão o do Windows.
pub fn powershell() -> PathBuf {
    let seven = crate::sys::known_folder(&windows::Win32::UI::Shell::FOLDERID_ProgramFiles).join("PowerShell\\7\\pwsh.exe");
    if seven.is_file() {
        seven
    } else {
        crate::sys::system_tool("powershell")
    }
}

pub(crate) fn utf16_b64(s: &str) -> String {
    let bytes: Vec<u8> = s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    b64(&bytes)
}

pub(crate) fn b64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for k in 0..4 {
            out.push(if k <= c.len() { T[(n >> (18 - 6 * k) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

/// O PowerShell também trata as aspas simples tipográficas (U+2018 a U+201B) como aspas.
pub(crate) fn ps_quote(s: &str) -> String {
    let mut out = String::from("'");
    for c in s.chars() {
        out.push(c);
        if matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}') {
            out.push(c);
        }
    }
    out.push('\'');
    out
}

/// Pasta do usuário: o terminal abre nela, como o Terminal do Windows.
pub fn home() -> PathBuf {
    crate::sys::known_folder(&windows::Win32::UI::Shell::FOLDERID_Profile)
}

/// Roda o comando numa janela nova, que fica aberta. Normal roda sem administrador mesmo com o
/// Prisma como administrador.
pub fn run_command(ps: bool, cmd: &str, admin: bool, elevated: bool) -> bool {
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
    let (exe, args) = if ps {
        let script = format!("Write-Host -ForegroundColor DarkGray {}\n{}", ps_quote(&format!("> {cmd}")), cmd);
        (powershell(), format!("-NoLogo -NoExit -EncodedCommand {}", utf16_b64(&script)))
    } else {
        (crate::sys::system_tool("cmd"), format!("/s /k \"{cmd}\""))
    };
    let dir = home().display().to_string();
    let file = exe.display().to_string();
    if admin && !elevated {
        return run_admin(&file, &args, &dir);
    }
    if !admin && elevated {
        return run_as_user(&file, &args, &dir, CREATE_NEW_CONSOLE);
    }
    std::process::Command::new(&exe).raw_arg(&args).current_dir(&dir).creation_flags(CREATE_NEW_CONSOLE.0).spawn().is_ok()
}

fn shell_exec_show(verb: PCWSTR, file: &str, args: &str, dir: &str, show: SHOW_WINDOW_CMD) -> (bool, Option<u32>) {
    use windows::Win32::UI::Shell::*;
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
    let (f, a, d) = (HSTRING::from(file), HSTRING::from(args), HSTRING::from(dir));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC | SEE_MASK_NOCLOSEPROCESS,
        lpVerb: verb,
        lpFile: PCWSTR(f.as_ptr()),
        lpParameters: if args.is_empty() { PCWSTR::null() } else { PCWSTR(a.as_ptr()) },
        lpDirectory: if dir.is_empty() { PCWSTR::null() } else { PCWSTR(d.as_ptr()) },
        nShow: show.0,
        ..Default::default()
    };
    unsafe {
        if ShellExecuteExW(&mut info).is_err() {
            return (false, None);
        }
        let pid = if !info.hProcess.is_invalid() {
            let id = GetProcessId(info.hProcess);
            let _ = CloseHandle(info.hProcess);
            (id != 0).then_some(id)
        } else {
            None
        };
        (true, pid)
    }
}

fn shell_exec(verb: PCWSTR, file: &str, args: &str, dir: &str) -> (bool, Option<u32>) {
    shell_exec_show(verb, file, args, dir, SW_SHOWNORMAL)
}

/// Pede o administrador ao Windows. Se a pessoa recusar, nada abre.
pub fn run_admin(file: &str, args: &str, dir: &str) -> bool {
    shell_exec(windows::core::w!("runas"), file, args, dir).0
}

fn run_admin_asking_ex(file: &str, args: &str, dir: &str, mode: u8) -> bool {
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
    if !crate::startup::is_elevated() {
        return shell_exec_show(windows::core::w!("runas"), file, args, dir, window_mode_show_cmd(mode)).0;
    }
    let mut script = format!("Start-Process -Verb RunAs -FilePath {}", ps_quote(file));
    if !args.is_empty() {
        script.push_str(" -ArgumentList ");
        script.push_str(&ps_quote(args));
    }
    if !dir.is_empty() {
        script.push_str(" -WorkingDirectory ");
        script.push_str(&ps_quote(dir));
    }
    match mode {
        WIN_MODE_MAX => script.push_str(" -WindowStyle Maximized"),
        WIN_MODE_MIN => script.push_str(" -WindowStyle Minimized"),
        _ => {}
    }
    let ps_args = format!("-NoLogo -NoProfile -WindowStyle Hidden -EncodedCommand {}", utf16_b64(&script));
    let ps_dir = crate::sys::windows_dir().display().to_string();
    run_as_user(&powershell().display().to_string(), &ps_args, &ps_dir, CREATE_NO_WINDOW)
}

/// Como `run_admin`, mas com o Prisma já como administrador a pergunta do Windows aparece: um
/// PowerShell escondido, aberto com a permissão da pessoa, pede o administrador.
pub fn run_admin_asking(file: &str) -> bool {
    run_admin_asking_ex(file, "", "", WIN_MODE_NORMAL)
}

fn open_as_user_pid_ex(path: &str, args: &str, custom_dir: &str, show: SHOW_WINDOW_CMD) -> (bool, Option<u32>) {
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
    let p = std::path::Path::new(path);
    let is_exe = path.to_ascii_lowercase().ends_with(".exe") && p.is_file();
    let dir = if !custom_dir.is_empty() && std::path::Path::new(custom_dir).is_dir() {
        custom_dir.to_string()
    } else {
        is_exe.then(|| p.parent().map(|d| d.display().to_string())).flatten().unwrap_or_default()
    };
    if crate::startup::is_elevated() {
        if is_exe {
            if let Some(pid) = run_as_user_pid_show(path, args, &dir, Default::default(), show) {
                return (true, Some(pid));
            }
        }
        let explorer = crate::sys::system_tool("explorer").display().to_string();
        let wdir = crate::sys::windows_dir().display().to_string();
        // Não devolve o PID do explorer: ele só repassa o pedido ao shell e fecha logo.
        return (run_as_user(&explorer, &format!("\"{path}\""), &wdir, CREATE_NEW_CONSOLE), None);
    }
    shell_exec_show(windows::core::w!("open"), path, args, &dir, show)
}

fn open_as_user_pid(path: &str) -> (bool, Option<u32>) {
    open_as_user_pid_ex(path, "", "", SW_SHOWNORMAL)
}

/// Abre um programa, arquivo ou link de um perfil ou do radial. Com o Prisma como administrador, abre
/// com a permissão da pessoa (direto quando é `.exe`, ou pelo Explorer nos demais casos): o caminho
/// vem de arquivos que qualquer programa da conta altera, e não pode abrir como administrador.
pub fn open_as_user(path: &str) -> bool {
    open_as_user_pid(path).0
}

static FRONT_SEQ: AtomicU64 = AtomicU64::new(0);

fn target_exe_name(path: &str) -> Option<String> {
    let exe = crate::sys::procs::exe_name(path).trim().to_ascii_lowercase();
    exe.ends_with(".exe").then_some(exe)
}

fn is_ignored_front_exe(exe: &str) -> bool {
    exe.eq_ignore_ascii_case("consent.exe")
        || exe.eq_ignore_ascii_case("credentialuibroker.exe")
        || exe.eq_ignore_ascii_case("searchhost.exe")
}

fn is_shell_window(h: HWND) -> bool {
    matches!(
        crate::sys::procs::class_of(h).as_str(),
        "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
    )
}

fn real_window_info(h: HWND) -> (u32, String) {
    let mut pid = crate::sys::procs::window_pid(h);
    let mut exe = crate::sys::procs::image_path(pid).map(|p| crate::sys::procs::exe_name(&p)).unwrap_or_default();
    if exe.eq_ignore_ascii_case("ApplicationFrameHost.exe") {
        let real = crate::sys::procs::app_pid(h, pid);
        if real != pid {
            pid = real;
            exe = crate::sys::procs::image_path(pid).map(|p| crate::sys::procs::exe_name(&p)).unwrap_or_default();
        }
    }
    (pid, exe)
}

unsafe fn bring_window_to_front(h: HWND) {
    if !IsWindow(Some(h)).as_bool() {
        return;
    }
    if IsIconic(h).as_bool() {
        let _ = ShowWindow(h, SW_RESTORE);
    }
    let fg = GetForegroundWindow();
    if fg == h {
        return;
    }
    let fg_thread = if !fg.is_invalid() { GetWindowThreadProcessId(fg, None) } else { 0 };
    let me = GetCurrentThreadId();
    let hung = !fg.is_invalid() && IsHungAppWindow(fg).as_bool();
    let attached = !hung && fg_thread != 0 && fg_thread != me && AttachThreadInput(me, fg_thread, true).as_bool();
    let _ = AllowSetForegroundWindow(ASFW_ANY);
    // Só alterna TOPMOST/NOTOPMOST quando a janela não é topmost de origem.
    let was_topmost = (GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0) != 0;
    if !was_topmost {
        let _ = SetWindowPos(h, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
        let _ = SetWindowPos(h, Some(HWND_NOTOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
    }
    let _ = BringWindowToTop(h);
    let _ = SetForegroundWindow(h);
    if attached {
        let _ = AttachThreadInput(me, fg_thread, false);
    }
}

fn find_new_front_window(
    top: &[HWND],
    before: &std::collections::HashSet<isize>,
    pid: Option<u32>,
    target_exe: Option<&str>,
    my_pid: u32,
    allow_any: bool,
) -> Option<HWND> {
    if !top.iter().any(|h| !before.contains(&(h.0 as isize))) {
        return None;
    }
    let parents = pid.map(|_| crate::sys::procs::parent_map());
    let mut any_new = None;
    for &h in top {
        if before.contains(&(h.0 as isize)) || is_shell_window(h) {
            continue;
        }
        let (wpid, exe) = real_window_info(h);
        if wpid == 0 || wpid == my_pid || is_ignored_front_exe(&exe) {
            continue;
        }
        let pid_match = pid.is_some_and(|p| wpid == p || parents.as_ref().is_some_and(|m| crate::sys::procs::is_descendant(m, wpid, p)));
        let exe_match = target_exe.is_some_and(|t| exe.eq_ignore_ascii_case(t));
        if pid_match || exe_match {
            return Some(h);
        }
        if allow_any && any_new.is_none() {
            any_new = Some(h);
        }
    }
    any_new
}

fn find_existing_exe_window(top: &[HWND], want: &str, my_pid: u32) -> Option<HWND> {
    top.iter().copied().find(|&h| {
        if is_shell_window(h) {
            return false;
        }
        let (wpid, exe) = real_window_info(h);
        wpid != 0 && wpid != my_pid && exe.eq_ignore_ascii_case(want)
    })
}

fn same_real_app(fg: HWND, h: HWND) -> bool {
    if fg == h {
        return true;
    }
    if fg.is_invalid() {
        return false;
    }
    let (fg_pid, _) = real_window_info(fg);
    let (h_pid, _) = real_window_info(h);
    fg_pid != 0 && fg_pid == h_pid
}

fn spawn_to_front(path: String, pid: Option<u32>, before: std::collections::HashSet<isize>, fg_before: isize, uac_wait: bool) {
    let seq = FRONT_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
    let _ = std::thread::Builder::new().name("run-front".into()).spawn(move || {
        let target_exe = target_exe_name(&path);
        let my_pid = std::process::id();
        let timeout = Duration::from_millis(if uac_wait { 15000 } else { 4000 });
        let start = Instant::now();
        let mut chosen: Option<HWND> = None;
        let mut attempts = 0u8;
        let mut dead_since: Option<Instant> = None;

        while start.elapsed() < timeout {
            std::thread::sleep(Duration::from_millis(50));
            if FRONT_SEQ.load(Ordering::Relaxed) != seq {
                return;
            }
            let fg = unsafe { GetForegroundWindow() };
            let fg_raw = fg.0 as isize;
            if let Some(h) = chosen {
                if !unsafe { IsWindow(Some(h)).as_bool() } {
                    chosen = None;
                } else if same_real_app(fg, h) {
                    return;
                } else if attempts < 3 && (fg_raw == fg_before || fg_raw == 0) {
                    unsafe { bring_window_to_front(h) };
                    attempts += 1;
                    continue;
                } else {
                    return;
                }
            }

            let elapsed = start.elapsed();
            let dead = pid.is_some_and(|p| !crate::sys::procs::is_alive(p));
            if dead && dead_since.is_none() {
                dead_since = Some(Instant::now());
            }
            let allow_any = (pid.is_none() || dead) && (target_exe.is_none() || elapsed >= Duration::from_millis(400));

            let top = crate::sys::procs::top_windows();
            if let Some(h) = find_new_front_window(&top, &before, pid, target_exe.as_deref(), my_pid, allow_any) {
                if same_real_app(fg, h) {
                    return;
                }
                unsafe { bring_window_to_front(h) };
                if unsafe { GetForegroundWindow() } == h {
                    return;
                }
                chosen = Some(h);
                attempts = 1;
                continue;
            }

            if fg_raw != fg_before {
                continue;
            }
            // Só recorre à janela existente após o processo inicial sair (instância única) ou
            // quando não há PID direto (sem UAC pendente) e nenhuma janela nova abriu.
            let try_existing = if pid.is_some() {
                dead_since.is_some_and(|d| d.elapsed() >= Duration::from_millis(350))
            } else {
                !uac_wait && elapsed >= Duration::from_millis(1200)
            };
            if try_existing {
                if let Some(h) = target_exe.as_deref().and_then(|want| find_existing_exe_window(&top, want, my_pid)) {
                    unsafe { bring_window_to_front(h) };
                    return;
                }
                if dead_since.is_some_and(|d| d.elapsed() >= Duration::from_millis(2500)) {
                    return;
                }
            }
        }
    });
}

/// Modo Quake: se o `.exe` já tiver janela visível, minimiza quando está em foco ou restaura e
/// traz para a frente quando está em segundo plano/minimizado. Devolve `false` se precisa abrir.
fn try_quake_toggle(path: &str, mode: u8) -> bool {
    let Some(want) = target_exe_name(path) else { return false };
    let top = crate::sys::procs::top_windows();
    let me = std::process::id();
    let existing = find_existing_exe_window(&top, &want, me).or_else(|| {
        // `wt.exe` é o launcher de alias do Windows Terminal (`WindowsTerminal.exe`).
        if want.eq_ignore_ascii_case("wt.exe") {
            find_existing_exe_window(&top, "windowsterminal.exe", me)
        } else {
            None
        }
    });
    let Some(h) = existing else { return false };
    unsafe {
        let fg = GetForegroundWindow();
        if !IsIconic(h).as_bool() && same_real_app(fg, h) {
            let target = if !fg.is_invalid() && !IsIconic(fg).as_bool() { fg } else { h };
            let _ = ShowWindow(target, SW_MINIMIZE);
        } else {
            bring_window_to_front(h);
            if mode == WIN_MODE_MAX && !IsZoomed(h).as_bool() {
                let _ = ShowWindow(h, SW_SHOWMAXIMIZED);
            }
        }
    }
    true
}

/// Abre o programa do atalho ou radial (normal ou administrador) e traz a janela dele para a frente
/// das outras telas, inclusive quando disparado pelo gancho em segundo plano.
pub fn launch_to_front(path: &str, admin: bool, ask_uac: bool) -> bool {
    launch_to_front_slot(None, path, admin, ask_uac)
}

/// Variante com índice de slot (`run_keys[slot]`) para preservar argumentos/Quake independentes
/// quando dois slots apontam para o mesmo executável (ex.: dois perfis de `wt.exe`).
pub fn launch_to_front_slot(slot: Option<usize>, path: &str, admin: bool, ask_uac: bool) -> bool {
    let ext = run_ext_for_slot_or_path(slot, path);
    let mode = ext.normalized_window_mode();
    if ext.quake_toggle && try_quake_toggle(path, mode) {
        return true;
    }
    let args = sanitize_cli_args(&ext.args);
    let custom_dir = ext.working_dir.trim();
    let has_custom_dir = !custom_dir.is_empty() && std::path::Path::new(custom_dir).is_dir();
    let dir = if has_custom_dir {
        custom_dir.to_string()
    } else {
        std::path::Path::new(path).parent().map(|d| d.display().to_string()).unwrap_or_default()
    };
    let show = window_mode_show_cmd(mode);
    let before: std::collections::HashSet<isize> = crate::sys::procs::top_windows().into_iter().map(|h| h.0 as isize).collect();
    let fg_before = unsafe { GetForegroundWindow() }.0 as isize;
    let (ok, pid) = match (admin, ask_uac) {
        (true, true) => {
            if !crate::startup::is_elevated() {
                shell_exec_show(windows::core::w!("runas"), path, &args, &dir, show)
            } else if args.is_empty() && !has_custom_dir && mode == WIN_MODE_NORMAL {
                (run_admin_asking(path), None)
            } else {
                (run_admin_asking_ex(path, &args, if has_custom_dir { custom_dir } else { "" }, mode), None)
            }
        }
        (true, false) => shell_exec_show(windows::core::w!("runas"), path, &args, &dir, show),
        (false, _) => open_as_user_pid_ex(path, &args, &dir, show),
    };
    if ok && mode != WIN_MODE_MIN {
        let uac_wait = admin && (ask_uac || !crate::startup::is_elevated());
        spawn_to_front(path.to_string(), pid, before, fg_before, uac_wait);
    }
    ok
}

/// Com o Prisma como administrador: roda `f` nesta thread com a permissão do Explorer, a da pessoa.
/// Para gravar ou apagar em pastas dela (como o %TEMP%) sem que um link posto ali leve o
/// administrador a um arquivo do sistema. None sem o token.
pub(crate) fn as_user<T>(f: impl FnOnce() -> T) -> Option<T> {
    use windows::Win32::Security::{ImpersonateLoggedOnUser, RevertToSelf};
    let token = crate::sys::procs::shell_pid().and_then(crate::sys::procs::shell_token)?;
    unsafe {
        let on = ImpersonateLoggedOnUser(token).is_ok();
        let r = on.then(f);
        // Sem voltar, o resto desta thread seguiria como a pessoa achando que é administrador.
        if on && RevertToSelf().is_err() {
            std::process::abort();
        }
        let _ = CloseHandle(token);
        r
    }
}

fn run_as_user_pid_show(file: &str, args: &str, dir: &str, window: PROCESS_CREATION_FLAGS, show: SHOW_WINDOW_CMD) -> Option<u32> {
    let Some(token) = crate::sys::procs::shell_pid().and_then(crate::sys::procs::shell_token) else { return None };
    let mut line: Vec<u16> = if args.is_empty() {
        format!("\"{file}\"")
    } else {
        format!("\"{file}\" {args}")
    }
    .encode_utf16()
    .chain([0])
    .collect();
    let app = HSTRING::from(file);
    let cwd = (!dir.is_empty()).then(|| HSTRING::from(dir));
    let cwd_ptr = cwd.as_ref().map_or(PCWSTR::null(), |s| PCWSTR(s.as_ptr()));
    let mut si = STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, ..Default::default() };
    if !window.contains(CREATE_NO_WINDOW) {
        si.dwFlags = STARTF_USESHOWWINDOW;
        si.wShowWindow = show.0 as u16;
    }
    let mut pi = PROCESS_INFORMATION::default();
    unsafe {
        let ok = CreateProcessWithTokenW(token, LOGON_WITH_PROFILE, &app, Some(PWSTR(line.as_mut_ptr())), window | CREATE_UNICODE_ENVIRONMENT, None, cwd_ptr, &si, &mut pi).is_ok();
        let _ = CloseHandle(token);
        if ok {
            let pid = pi.dwProcessId;
            let _ = CloseHandle(pi.hThread);
            let _ = CloseHandle(pi.hProcess);
            Some(pid)
        } else {
            None
        }
    }
}

/// Com o Prisma como administrador: abre com a permissão do Explorer, a da pessoa.
pub(crate) fn run_as_user(file: &str, args: &str, dir: &str, window: PROCESS_CREATION_FLAGS) -> bool {
    run_as_user_pid_show(file, args, dir, window, SW_SHOWNORMAL).is_some()
}

// ---------- Metadados estendidos de Atalhos (`shortcuts_ext.json`) & Snippets Seguros ----------

pub const MAX_SNIPPETS: usize = 16;
pub const MAX_SNIPPET_CHARS: usize = 2048;
pub const SNIPPET_RATE_LIMIT_MS: u64 = 250;
pub const SNIPPET_MARK: usize = 0x5052_534E;

pub const WIN_MODE_NORMAL: u8 = 0;
pub const WIN_MODE_MAX: u8 = 1;
pub const WIN_MODE_MIN: u8 = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredHotkey {
    pub mods: u32,
    pub vk: u32,
}

impl StoredHotkey {
    pub fn from_hotkey(hk: crate::config::Hotkey) -> Self {
        Self { mods: hk.mods, vk: hk.vk }
    }

    pub fn to_hotkey(self) -> crate::config::Hotkey {
        crate::config::Hotkey::new(self.mods, self.vk)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RunExt {
    pub args: String,
    pub working_dir: String,
    /// 0 = Normal, 1 = Maximizado, 2 = Minimizado.
    pub window_mode: u8,
    pub quake_toggle: bool,
}

impl RunExt {
    pub fn normalized_window_mode(&self) -> u8 {
        if self.window_mode <= WIN_MODE_MIN { self.window_mode } else { WIN_MODE_NORMAL }
    }

    pub fn is_default(&self) -> bool {
        self.args.trim().is_empty()
            && self.working_dir.trim().is_empty()
            && self.normalized_window_mode() == WIN_MODE_NORMAL
            && !self.quake_toggle
    }

    pub fn window_mode_label(mode: u8) -> &'static str {
        match mode {
            WIN_MODE_MAX => "Maximizado",
            WIN_MODE_MIN => "Minimizado",
            _ => "Normal",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TextSnippet {
    pub name: String,
    pub text: String,
    pub key: StoredHotkey,
    /// `true`: cola via área de transferência (Ctrl+V); `false`: digita via `KEYEVENTF_UNICODE`.
    pub use_clipboard: bool,
    pub enabled: bool,
}

impl Default for TextSnippet {
    fn default() -> Self {
        Self { name: String::new(), text: String::new(), key: StoredHotkey::default(), use_clipboard: false, enabled: true }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShortcutsExt {
    pub version: u32,
    pub last_tab: usize,
    pub paused_run: HashMap<usize, StoredHotkey>,
    pub paused_act: HashMap<u8, StoredHotkey>,
    pub run_opts: HashMap<String, RunExt>,
    pub run_slot_opts: HashMap<usize, RunExt>,
    pub snippets: Vec<TextSnippet>,
    pub win_key_guard: bool,
}

impl ShortcutsExt {
    pub fn sanitize(&mut self) {
        self.version = 1;
        if self.last_tab > 2 {
            self.last_tab = 0;
        }
        self.paused_run.retain(|_, v| v.vk != 0);
        self.paused_act.retain(|_, v| v.vk != 0);
        for opt in self.run_opts.values_mut() {
            opt.args = strip_unsafe_cli_chars(&opt.args);
            opt.working_dir = opt.working_dir.chars().filter(|c| !c.is_control()).collect();
            opt.window_mode = opt.normalized_window_mode();
        }
        for opt in self.run_slot_opts.values_mut() {
            opt.args = strip_unsafe_cli_chars(&opt.args);
            opt.working_dir = opt.working_dir.chars().filter(|c| !c.is_control()).collect();
            opt.window_mode = opt.normalized_window_mode();
        }
        self.run_opts.retain(|k, v| !k.is_empty() && !v.is_default());
        self.run_slot_opts.retain(|_, v| !v.is_default());
        self.snippets.truncate(MAX_SNIPPETS);
        for s in &mut self.snippets {
            s.name = s.name.chars().filter(|c| !c.is_control()).take(64).collect();
            s.text = s.text.chars().take(MAX_SNIPPET_CHARS).collect();
        }
    }
}

static EXT_CACHE: LazyLock<Mutex<Option<ShortcutsExt>>> = LazyLock::new(Default::default);
static LAST_SNIPPET_AT: Mutex<Option<Instant>> = Mutex::new(None);
static SNIPPET_RUN_LOCK: Mutex<()> = Mutex::new(());

pub fn shortcuts_ext_path() -> PathBuf {
    crate::config::data_dir().join("shortcuts_ext.json")
}

pub fn normalize_run_key_path(path: &str) -> String {
    path.trim().replace('/', "\\").to_ascii_lowercase()
}

pub fn strip_unsafe_cli_chars(raw: &str) -> String {
    raw.chars().filter(|c| !matches!(*c, '\0' | '\r' | '\n')).collect()
}

pub fn sanitize_cli_args(raw: &str) -> String {
    strip_unsafe_cli_chars(raw).trim().to_string()
}

pub fn window_mode_show_cmd(mode: u8) -> SHOW_WINDOW_CMD {
    match mode {
        WIN_MODE_MAX => SW_SHOWMAXIMIZED,
        WIN_MODE_MIN => SW_SHOWMINNOACTIVE,
        _ => SW_SHOWNORMAL,
    }
}

#[cfg(test)]
pub fn parse_shortcuts_ext(raw: &str) -> ShortcutsExt {
    let clean = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let mut ext: ShortcutsExt = serde_json::from_str(clean).unwrap_or_default();
    ext.sanitize();
    ext
}

pub fn serialize_shortcuts_ext(ext: &ShortcutsExt) -> String {
    let mut clean = ext.clone();
    clean.sanitize();
    serde_json::to_string_pretty(&clean).unwrap_or_else(|_| "{}".to_string())
}

pub fn load_shortcuts_ext() -> ShortcutsExt {
    {
        let g = EXT_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cached) = g.as_ref() {
            return cached.clone();
        }
    }
    let path = shortcuts_ext_path();
    let parsed = match std::fs::read_to_string(&path) {
        Ok(raw) => {
            let clean = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
            match serde_json::from_str::<ShortcutsExt>(clean) {
                Ok(mut ext) => {
                    ext.sanitize();
                    ext
                }
                Err(err) => {
                    if !cfg!(test) {
                        crate::config::log(&format!("shortcuts_ext.json inválido ({err}); usando padrões sem sobrescrever"));
                    }
                    let mut d = ShortcutsExt::default();
                    d.sanitize();
                    d
                }
            }
        }
        Err(_) => {
            let mut d = ShortcutsExt::default();
            d.sanitize();
            d
        }
    };
    *EXT_CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some(parsed.clone());
    parsed
}

pub fn save_shortcuts_ext(ext: &ShortcutsExt) -> bool {
    let mut clean = ext.clone();
    clean.sanitize();
    *EXT_CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some(clean.clone());
    let path = shortcuts_ext_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let json = serialize_shortcuts_ext(&clean);
    crate::config::write_safe(&path, json.as_bytes()).is_ok()
}

fn run_ext_for_slot_or_path(slot: Option<usize>, path: &str) -> RunExt {
    let ext = load_shortcuts_ext();
    if let Some(i) = slot {
        if let Some(opt) = ext.run_slot_opts.get(&i) {
            return opt.clone();
        }
    }
    let key = normalize_run_key_path(path);
    if key.is_empty() {
        return RunExt::default();
    }
    ext.run_opts.get(&key).cloned().unwrap_or_default()
}

/// Expande tokens dinâmicos (`{{data}}`, `{{hora}}`, `{{area_transferencia}}`), remove caracteres de
/// controle perigosos e aplica o teto rígido de 2048 caracteres.
pub fn expand_snippet_tokens(template: &str, date: &str, time: &str, clipboard: &str) -> String {
    let expanded = template
        .replace("{{data}}", date)
        .replace("{{hora}}", time)
        .replace("{{area_transferencia}}", clipboard)
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    expanded
        .chars()
        .filter(|&c| !c.is_control() || c == '\n' || c == '\t')
        .take(MAX_SNIPPET_CHARS)
        .collect()
}

/// Constrói a sequência de `INPUT` (`KEYEVENTF_UNICODE`) preservando pares substitutos UTF-16, `\n` e `\t`.
pub fn build_unicode_inputs(text: &str) -> Vec<windows::Win32::UI::Input::KeyboardAndMouse::INPUT> {
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    let mut out = Vec::with_capacity(text.len().saturating_mul(2));
    for ch in text.chars() {
        if ch == '\n' || ch == '\t' {
            let vk = if ch == '\n' { VK_RETURN } else { VK_TAB };
            for f in [KEYBD_EVENT_FLAGS(0), KEYEVENTF_KEYUP] {
                out.push(INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: vk,
                            wScan: 0,
                            dwFlags: f,
                            dwExtraInfo: SNIPPET_MARK,
                            ..Default::default()
                        },
                    },
                });
            }
            continue;
        }
        let mut units = [0u16; 2];
        for &mut u in ch.encode_utf16(&mut units) {
            for f in [KEYEVENTF_UNICODE, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP] {
                out.push(INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: VIRTUAL_KEY(0),
                            wScan: u,
                            dwFlags: f,
                            dwExtraInfo: SNIPPET_MARK,
                            ..Default::default()
                        },
                    },
                });
            }
        }
    }
    out
}

unsafe fn open_clipboard_retry() -> bool {
    use windows::Win32::System::DataExchange::OpenClipboard;
    for attempt in 0..5 {
        if OpenClipboard(None).is_ok() {
            return true;
        }
        if attempt < 4 {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    false
}

/// Lê texto Unicode da área de transferência. Retorna `None` se indisponível ou se exceder `max_units`
/// (evitando truncar silenciosamente clipboards > 2 MB na restauração).
fn read_clipboard_multiline(max_units: usize) -> Option<String> {
    use windows::Win32::System::DataExchange::*;
    use windows::Win32::System::Memory::*;
    const CF_UNICODETEXT: u32 = 13;
    unsafe {
        if !open_clipboard_retry() {
            return None;
        }
        let out = (|| {
            let h = GetClipboardData(CF_UNICODETEXT).ok()?;
            let mem = HGLOBAL(h.0);
            let alloc_units = GlobalSize(mem) / 2;
            if alloc_units == 0 || alloc_units > max_units {
                return None;
            }
            let p = GlobalLock(mem) as *const u16;
            if p.is_null() {
                return None;
            }
            let mut n = 0usize;
            while n < alloc_units && *p.add(n) != 0 {
                n += 1;
            }
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
            let _ = GlobalUnlock(mem);
            Some(s)
        })();
        let _ = CloseClipboard();
        out
    }
}

fn write_clipboard_text(text: &str) -> bool {
    use windows::Win32::System::DataExchange::*;
    use windows::Win32::System::Memory::*;
    const CF_UNICODETEXT: u32 = 13;
    unsafe {
        let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
        let Ok(mem) = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2) else { return false };
        let p = GlobalLock(mem) as *mut u16;
        if p.is_null() {
            let _ = GlobalFree(Some(mem));
            return false;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
        let _ = GlobalUnlock(mem);
        if !open_clipboard_retry() {
            let _ = GlobalFree(Some(mem));
            return false;
        }
        let _ = EmptyClipboard();
        let ok = SetClipboardData(CF_UNICODETEXT, Some(HANDLE(mem.0))).is_ok();
        let _ = CloseClipboard();
        if !ok {
            let _ = GlobalFree(Some(mem));
        }
        ok
    }
}

fn wait_mods_released(max: Duration) {
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    let end = Instant::now() + max;
    let down = |k: VIRTUAL_KEY| unsafe { GetAsyncKeyState(k.0 as i32) as u16 & 0x8000 != 0 };
    while Instant::now() < end {
        let any = down(VK_CONTROL)
            || down(VK_LCONTROL)
            || down(VK_RCONTROL)
            || down(VK_MENU)
            || down(VK_LMENU)
            || down(VK_RMENU)
            || down(VK_SHIFT)
            || down(VK_LSHIFT)
            || down(VK_RSHIFT)
            || down(VK_LWIN)
            || down(VK_RWIN);
        if !any {
            break;
        }
        std::thread::sleep(Duration::from_millis(8));
    }
}

fn check_snippet_gate(text: &str, anticheat: Option<&str>, elapsed_ms: u64) -> Result<(), String> {
    if let Some(ac) = anticheat {
        return Err(crate::i18n::tr("Snippet bloqueado: anti-cheat ativo ({})").replace("{}", ac));
    }
    if elapsed_ms < SNIPPET_RATE_LIMIT_MS {
        return Err(crate::i18n::tr("Aguarde um instante antes de disparar outro snippet").into_owned());
    }
    if text.trim().is_empty() {
        return Err(crate::i18n::tr("Snippet vazio").into_owned());
    }
    Ok(())
}

fn expand_snippet_now(template: &str) -> String {
    let st = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    let date = format!("{:04}-{:02}-{:02}", st.wYear, st.wMonth, st.wDay);
    let time = format!("{:02}:{:02}", st.wHour, st.wMinute);
    let clip = if template.contains("{{area_transferencia}}") {
        read_clipboard_multiline(MAX_SNIPPET_CHARS * 2).unwrap_or_default()
    } else {
        String::new()
    };
    expand_snippet_tokens(template, &date, &time, &clip)
}

/// Ação de 1 clique da UI: expande os tokens e copia para a área de transferência sem congelar a UI nem digitar no próprio Prisma.
pub fn copy_expanded_snippet(snippet: &TextSnippet) -> Result<usize, String> {
    if let Some(ac) = super::macros::running_anticheat() {
        return Err(crate::i18n::tr("Snippet bloqueado: anti-cheat ativo ({})").replace("{}", ac));
    }
    if snippet.text.trim().is_empty() {
        return Err(crate::i18n::tr("Snippet vazio").into_owned());
    }
    let expanded = expand_snippet_now(&snippet.text);
    if expanded.is_empty() {
        return Err(crate::i18n::tr("Snippet vazio após expansão").into_owned());
    }
    if !write_clipboard_text(&expanded) {
        return Err(crate::i18n::tr("Não foi possível acessar a área de transferência").into_owned());
    }
    Ok(expanded.chars().count())
}

/// Executa um snippet seguro com serialização, bloqueio fail-closed contra anti-cheat, limite de taxa e teto de 2048 chars.
pub fn run_snippet(snippet: &TextSnippet, from_hotkey: bool) -> Result<usize, String> {
    let _serial = SNIPPET_RUN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ac = super::macros::running_anticheat();
    {
        let mut last = LAST_SNIPPET_AT.lock().unwrap_or_else(|e| e.into_inner());
        let elapsed_ms = last.map_or(u64::MAX, |t| t.elapsed().as_millis() as u64);
        check_snippet_gate(&snippet.text, ac, elapsed_ms)?;
        *last = Some(Instant::now());
    }

    let expanded = expand_snippet_now(&snippet.text);
    if expanded.is_empty() {
        return Err(crate::i18n::tr("Snippet vazio após expansão").into_owned());
    }

    if from_hotkey {
        wait_mods_released(Duration::from_millis(400));
    }
    if let Some(ac2) = super::macros::running_anticheat() {
        return Err(crate::i18n::tr("Snippet bloqueado: anti-cheat ativo ({})").replace("{}", ac2));
    }

    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    if snippet.use_clipboard {
        const RESTORE_CAP_UNITS: usize = 1_048_576;
        let prev = read_clipboard_multiline(RESTORE_CAP_UNITS);
        if !write_clipboard_text(&expanded) {
            return Err(crate::i18n::tr("Não foi possível acessar a área de transferência").into_owned());
        }
        std::thread::sleep(Duration::from_millis(15));
        let paste = [
            INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VK_CONTROL, dwFlags: KEYBD_EVENT_FLAGS(0), dwExtraInfo: SNIPPET_MARK, ..Default::default() } } },
            INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VK_V, dwFlags: KEYBD_EVENT_FLAGS(0), dwExtraInfo: SNIPPET_MARK, ..Default::default() } } },
            INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VK_V, dwFlags: KEYEVENTF_KEYUP, dwExtraInfo: SNIPPET_MARK, ..Default::default() } } },
            INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VK_CONTROL, dwFlags: KEYEVENTF_KEYUP, dwExtraInfo: SNIPPET_MARK, ..Default::default() } } },
        ];
        unsafe {
            SendInput(&paste, std::mem::size_of::<INPUT>() as i32);
        }
        if let Some(prev_txt) = prev.filter(|s| !s.is_empty()) {
            std::thread::sleep(Duration::from_millis(180));
            let _ = write_clipboard_text(&prev_txt);
        }
    } else {
        // Fatia por caracteres inteiros (máx. 64 chars/lote) para nunca partir um par substituto UTF-16 entre dois SendInput.
        let mut iter = expanded.chars().peekable();
        let mut chunk_str = String::with_capacity(256);
        while iter.peek().is_some() {
            if super::macros::running_anticheat().is_some() {
                return Err(crate::i18n::tr("Snippet interrompido: anti-cheat detectado").into_owned());
            }
            chunk_str.clear();
            for _ in 0..64 {
                let Some(c) = iter.next() else { break };
                chunk_str.push(c);
            }
            let batch = build_unicode_inputs(&chunk_str);
            if !batch.is_empty() {
                unsafe {
                    SendInput(&batch, std::mem::size_of::<INPUT>() as i32);
                }
            }
        }
    }
    Ok(expanded.chars().count())
}

/// Callback disparado em thread separada pela thread de atalhos globais ao acionar um snippet.
pub fn trigger_snippet_by_index(idx: usize) {
    let ext = load_shortcuts_ext();
    let Some(s) = ext.snippets.get(idx).filter(|s| s.enabled) else { return };
    if let Err(err) = run_snippet(s, true) {
        if !cfg!(test) {
            crate::config::log(&format!("snippet[{idx}]: {err}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Com o Explorer aberto, `as_user` roda com a permissão dele e devolve a thread como estava.
    #[test]
    fn as_user_runs_and_reverts() {
        if crate::sys::procs::shell_pid().is_none() {
            return;
        }
        assert_eq!(as_user(|| 7), Some(7));
        assert_eq!(as_user(|| std::fs::write(std::env::temp_dir().join(format!("prisma_as_user_{}", std::process::id())), "x").is_ok()), Some(true));
        let _ = std::fs::remove_file(std::env::temp_dir().join(format!("prisma_as_user_{}", std::process::id())));
    }

    #[test]
    fn ps_quote_doubles_every_kind_of_single_quote() {
        assert_eq!(ps_quote("o'neil"), "'o''neil'");
        assert_eq!(ps_quote("D\u{2019}Angelo"), "'D\u{2019}\u{2019}Angelo'");
        assert_eq!(ps_quote("\u{2018}a\u{201A}b\u{201B}"), "'\u{2018}\u{2018}a\u{201A}\u{201A}b\u{201B}\u{201B}'");
    }

    #[test]
    fn questions() {
        assert!(is_question("Como rodar Phantom Blade Zero melhor no PC?"));
        assert!(is_question("como rodar phantom blade zero"));
        assert!(is_question("what is a pagefile"));
        assert!(is_question("o que é DLSS"));
        assert!(!is_question("prisma"));
        assert!(!is_question("relatorio 2024 final"));
        assert!(!is_question("o relatorio final"));
        assert!(!is_question("a?"));
    }

    #[test]
    fn encodes() {
        assert_eq!(encode("a b?"), "a%20b%3F");
        assert_eq!(encode("ção"), "%C3%A7%C3%A3o");
        assert_eq!(b64(b"ab"), "YWI=");
        assert_eq!(b64(b"abc"), "YWJj");
        assert_eq!(b64(b"a"), "YQ==");
    }

    #[test]
    fn target_exe_extracts_only_exe_names() {
        assert_eq!(target_exe_name(r"C:\Windows\System32\Notepad.EXE").as_deref(), Some("notepad.exe"));
        assert_eq!(target_exe_name(r"C:\Users\Jael\Desktop\App.lnk"), None);
        assert_eq!(target_exe_name("https://example.com"), None);
        assert!(is_ignored_front_exe("Consent.exe"));
        assert!(!is_ignored_front_exe("notepad.exe"));
    }

    #[test]
    fn shortcuts_ext_json_round_trips_and_sanitizes_invalid_values() {
        let mut ext = ShortcutsExt {
            version: 0,
            last_tab: 2,
            win_key_guard: true,
            ..Default::default()
        };
        ext.paused_run.insert(0, StoredHotkey { mods: 3, vk: 0x54 });
        ext.paused_act.insert(7, StoredHotkey { mods: 2, vk: 0x46 });
        ext.run_opts.insert(
            normalize_run_key_path(r"C:/Tools/wt.exe"),
            RunExt { args: "--profile \"Work\"\r\n".into(), working_dir: r"C:\Work".into(), window_mode: 99, quake_toggle: true },
        );
        ext.snippets.push(TextSnippet {
            name: "Assinatura".into(),
            text: "Hoje {{data}} às {{hora}}".into(),
            key: StoredHotkey { mods: 3, vk: 0x31 },
            use_clipboard: false,
            enabled: true,
        });

        let json = serialize_shortcuts_ext(&ext);
        let back = parse_shortcuts_ext(&json);
        assert_eq!(back.version, 1);
        assert_eq!(back.last_tab, 2);
        assert!(back.win_key_guard);
        assert_eq!(back.paused_run.get(&0), Some(&StoredHotkey { mods: 3, vk: 0x54 }));
        assert_eq!(back.paused_act.get(&7), Some(&StoredHotkey { mods: 2, vk: 0x46 }));
        let opt = back.run_opts.get(r"c:\tools\wt.exe").unwrap();
        assert_eq!(opt.args, "--profile \"Work\"");
        assert_eq!(opt.working_dir, r"C:\Work");
        assert_eq!(opt.window_mode, WIN_MODE_NORMAL);
        assert!(opt.quake_toggle);
        assert_eq!(back.snippets.len(), 1);
        assert_eq!(back.snippets[0].name, "Assinatura");

        // Migração tolerante de JSON parcial, BOM UTF-8 ou inválido.
        let partial = parse_shortcuts_ext("\u{feff}{\"win_key_guard\":true,\"last_tab\":9}");
        assert!(partial.win_key_guard);
        assert_eq!(partial.last_tab, 0);
        assert_eq!(parse_shortcuts_ext("not-json").version, 1);
    }

    #[test]
    fn cli_args_sanitization_and_window_modes_are_safe() {
        // `strip_unsafe_cli_chars` preserva espaços durante digitação e remove NUL/CR/LF.
        assert_eq!(strip_unsafe_cli_chars("--profile \"My Work\" \0\r\n"), "--profile \"My Work\" ");
        // `sanitize_cli_args` limpa pontas no momento do lançamento.
        assert_eq!(sanitize_cli_args("  --profile \"My Work\"\r\n  "), "--profile \"My Work\"");
        assert_eq!(window_mode_show_cmd(WIN_MODE_NORMAL), SW_SHOWNORMAL);
        assert_eq!(window_mode_show_cmd(WIN_MODE_MAX), SW_SHOWMAXIMIZED);
        assert_eq!(window_mode_show_cmd(WIN_MODE_MIN), SW_SHOWMINNOACTIVE);
        assert_eq!(window_mode_show_cmd(255), SW_SHOWNORMAL);
        assert_eq!(RunExt { window_mode: 42, ..Default::default() }.normalized_window_mode(), WIN_MODE_NORMAL);
    }

    #[test]
    fn snippet_tokens_length_cap_surrogate_pairs_and_anticheat_gate() {
        let _lock = super::super::macros::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let out = expand_snippet_tokens("Data: {{data}} | Hora: {{hora}} | Clip: {{area_transferencia}}\x07\r\nOK", "2026-12-24", "06:15", "Olá");
        assert_eq!(out, "Data: 2026-12-24 | Hora: 06:15 | Clip: Olá\nOK");

        // Teto rígido de 2048 caracteres mesmo após expansão de clipboard gigante.
        let huge = "x".repeat(5000);
        let capped = expand_snippet_tokens("{{area_transferencia}}", "2026-12-24", "06:15", &huge);
        assert_eq!(capped.chars().count(), MAX_SNIPPET_CHARS);

        // Par substituto UTF-16 (emoji 🚀 = 2 code units -> 4 eventos KEYEVENTF_UNICODE) + \t (VK_TAB) + \n (VK_RETURN).
        let inputs = build_unicode_inputs("A🚀\t\n");
        assert_eq!(inputs.len(), 2 + 4 + 2 + 2);
        unsafe {
            assert_eq!(inputs[0].Anonymous.ki.wScan, 'A' as u16);
            assert_eq!(inputs[2].Anonymous.ki.wScan, 0xD83D);
            assert_eq!(inputs[4].Anonymous.ki.wScan, 0xDE80);
            assert_eq!(inputs[6].Anonymous.ki.wVk, windows::Win32::UI::Input::KeyboardAndMouse::VK_TAB);
            assert_eq!(inputs[8].Anonymous.ki.wVk, windows::Win32::UI::Input::KeyboardAndMouse::VK_RETURN);
            assert_eq!(inputs[0].Anonymous.ki.dwExtraInfo, SNIPPET_MARK);
        }

        // Gate fail-closed: anti-cheat e limite de taxa.
        assert!(check_snippet_gate("oi", Some("Vanguard"), 1000).unwrap_err().contains("Vanguard"));
        assert!(check_snippet_gate("oi", None, 50).is_err());
        assert!(check_snippet_gate("   ", None, 1000).is_err());
        assert!(check_snippet_gate("oi", None, 1000).is_ok());

        // Integração com override de anti-cheat no run_snippet e copy_expanded_snippet.
        super::super::macros::set_test_anticheat(Some(Some("BattlEye")));
        let snip = TextSnippet { name: "T".into(), text: "abc".into(), ..Default::default() };
        assert!(run_snippet(&snip, false).unwrap_err().contains("BattlEye"));
        assert!(copy_expanded_snippet(&snip).unwrap_err().contains("BattlEye"));
        super::super::macros::set_test_anticheat(None);
    }
}

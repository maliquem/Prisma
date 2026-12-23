//! Consultas de processos usadas por várias funções.

use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use windows::core::PWSTR;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// Caminho completo do executável, ou None quando o processo não deixa abrir.
pub fn image_path(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let r = QueryFullProcessImageNameW(
            h,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(h);
        r.ok()?;
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

/// O processo ainda está rodando? Sem permissão para abrir, assume que sim.
pub fn is_alive(pid: u32) -> bool {
    unsafe {
        let h = match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(h) => h,
            Err(e) => return e.code() == windows::Win32::Foundation::E_ACCESSDENIED.into(),
        };
        let mut code = 0u32;
        let ok = GetExitCodeProcess(h, &mut code).is_ok();
        let _ = CloseHandle(h);
        !ok || code == 259 // STILL_ACTIVE
    }
}

pub fn exe_name(path: &str) -> String {
    path.rsplit('\\').next().unwrap_or(path).to_string()
}

/// Cada processo de um instantâneo do sistema.
fn each_process(mut f: impl FnMut(&PROCESSENTRY32W)) {
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return };
        let mut e = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snap, &mut e).is_ok() {
            loop {
                f(&e);
                if Process32NextW(snap, &mut e).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
}

/// Mapa de pai para filhos, tirado de um instantâneo do sistema.
pub fn parent_map() -> HashMap<u32, u32> {
    let mut map = HashMap::new();
    each_process(|e| {
        map.insert(e.th32ProcessID, e.th32ParentProcessID);
    });
    map
}

/// Nomes dos executáveis rodando agora, em minúsculas.
pub fn running_exes() -> std::collections::HashSet<String> {
    let mut set = std::collections::HashSet::new();
    each_process(|e| {
        let n = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
        set.insert(String::from_utf16_lossy(&e.szExeFile[..n]).to_lowercase());
    });
    set
}

/// True quando `pid` é `root` ou descende dele.
pub fn is_descendant(parents: &HashMap<u32, u32>, pid: u32, root: u32) -> bool {
    let mut cur = pid;
    for _ in 0..32 {
        if cur == root {
            return true;
        }
        match parents.get(&cur) {
            Some(&p) if p != 0 && p != cur => cur = p,
            _ => return false,
        }
    }
    false
}

pub fn window_pid(hwnd: HWND) -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid
}

pub fn window_title(hwnd: HWND) -> String {
    unsafe {
        let mut buf = [0u16; 256];
        let n = GetWindowTextW(hwnd, &mut buf);
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }
}

/// Janelas de programas visíveis, de cima para baixo.
pub fn top_windows() -> Vec<HWND> {
    unsafe extern "system" fn cb(h: HWND, l: LPARAM) -> windows::core::BOOL {
        let out = &mut *(l.0 as *mut Vec<HWND>);
        if IsWindowVisible(h).as_bool()
            && GetWindowTextLengthW(h) > 0
            && GetWindow(h, GW_OWNER).map_or(true, |o| o.is_invalid())
        {
            let ex = WINDOW_EX_STYLE(GetWindowLongW(h, GWL_EXSTYLE) as u32);
            let mut cloaked = 0u32;
            let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut _, 4);
            if !ex.contains(WS_EX_TOOLWINDOW) && cloaked == 0 {
                out.push(h);
            }
        }
        true.into()
    }
    let mut out: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut out as *mut _ as isize));
    }
    out
}

/// Janela principal do processo ou de um filho dele (o launcher abre o jogo, que às vezes abre
/// outro processo): a de cima entre as visíveis.
pub fn main_window(pid: u32) -> Option<HWND> {
    if pid == 0 {
        return None;
    }
    let parents = parent_map();
    top_windows().into_iter().find(|h| {
        let p = window_pid(*h);
        p == pid || is_descendant(&parents, p, pid)
    })
}

/// Todas as janelas de primeiro nível, inclusive as escondidas.
pub fn all_windows() -> Vec<HWND> {
    unsafe extern "system" fn cb(h: HWND, l: LPARAM) -> windows::core::BOOL {
        (&mut *(l.0 as *mut Vec<HWND>)).push(h);
        true.into()
    }
    let mut out: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut out as *mut _ as isize));
    }
    out
}

/// Mostra o arquivo selecionado no Explorador.
pub fn reveal(path: &str) {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new(crate::sys::system_tool("explorer")).raw_arg(format!("/select,\"{path}\"")).spawn();
}

/// Abre a janela de propriedades do próprio Windows para o arquivo.
pub fn file_properties(path: &str) {
    use windows::core::{w, HSTRING};
    use windows::Win32::UI::Shell::*;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOW;
    let file = HSTRING::from(path);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_INVOKEIDLIST,
        lpVerb: w!("properties"),
        lpFile: windows::core::PCWSTR(file.as_ptr()),
        nShow: SW_SHOW.0,
        ..Default::default()
    };
    unsafe {
        let _ = ShellExecuteExW(&mut info);
    }
}

/// Pesquisa o nome do programa no navegador padrão.
pub fn search_online(exe: &str) {
    use windows::core::{w, HSTRING};
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let mut q = String::new();
    for b in exe.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_') {
            q.push(b as char);
        } else {
            q.push_str(&format!("%{b:02X}"));
        }
    }
    let url = format!("https://www.google.com/search?q={q}");
    unsafe {
        ShellExecuteW(None, w!("open"), &HSTRING::from(url), None, None, SW_SHOWNORMAL);
    }
}

pub enum Forced {
    /// Processo encerrado: nome do programa.
    Killed(String),
    /// Janela do sistema: recebeu o fechamento normal, como o Alt+F4 do Windows.
    Closed,
    /// O Windows recusou encerrar: nome do programa.
    Denied(String),
    Nothing,
}

pub(crate) fn class_of(h: HWND) -> String {
    let mut b = [0u16; 64];
    let n = unsafe { GetClassNameW(h, &mut b) };
    String::from_utf16_lossy(&b[..n.max(0) as usize])
}

/// Janela congelada vira um fantasma do Windows: o que interessa é a janela real por trás.
fn real_window(h: HWND) -> HWND {
    use windows::core::{s, w};
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    if class_of(h) != "Ghost" {
        return h;
    }
    type Ghost = unsafe extern "system" fn(HWND) -> HWND;
    static FN: OnceLock<Option<usize>> = OnceLock::new();
    let ptr = *FN.get_or_init(|| unsafe {
        let Ok(user) = GetModuleHandleW(w!("user32.dll")) else { return None };
        GetProcAddress(user, s!("HungWindowFromGhostWindow")).map(|f| f as usize)
    });
    let Some(addr) = ptr else { return h };
    unsafe {
        let f: Ghost = std::mem::transmute(addr);
        let real = f(h);
        if real.is_invalid() {
            h
        } else {
            real
        }
    }
}

/// Apps da Loja rodam dentro do ApplicationFrameHost: encerrar ele fecharia todos.
pub fn app_pid(h: HWND, host: u32) -> u32 {
    unsafe extern "system" fn found(c: HWND, l: LPARAM) -> windows::core::BOOL {
        let (host, out) = &mut *(l.0 as *mut (u32, u32));
        let pid = window_pid(c);
        if pid != *host {
            *out = pid;
            return false.into();
        }
        true.into()
    }
    let mut state = (host, host);
    unsafe {
        let _ = EnumChildWindows(Some(h), Some(found), LPARAM(&mut state as *mut _ as isize));
    }
    state.1
}

/// Encerra o programa da janela pelo PID, sem pedir a ele: funciona mesmo travado.
pub fn force_close(h: HWND) -> Forced {
    use windows::Win32::Foundation::*;
    use windows::Win32::System::Threading::*;
    if h.is_invalid() {
        return Forced::Nothing;
    }
    let w = real_window(h);
    if matches!(class_of(w).as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd") {
        // Na área de trabalho, o Alt+F4 normal abre a caixa de desligar.
        unsafe {
            let _ = PostMessageW(Some(GetShellWindow()), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        return Forced::Closed;
    }
    let mut pid = window_pid(w);
    let host = image_path(pid).map(|p| exe_name(&p)).unwrap_or_default();
    if host.eq_ignore_ascii_case("ApplicationFrameHost.exe") {
        pid = app_pid(w, pid);
    }
    let exe = image_path(pid).map(|p| exe_name(&p)).unwrap_or_default();
    if pid == std::process::id() || crate::optimizer::is_system(&exe) {
        unsafe {
            let _ = PostMessageW(Some(w), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        return Forced::Closed;
    }
    let name = if exe.is_empty() { format!("PID {pid}") } else { exe };
    unsafe {
        let Ok(p) = OpenProcess(PROCESS_TERMINATE, false, pid) else { return Forced::Denied(name) };
        let done = TerminateProcess(p, 1).is_ok();
        let _ = CloseHandle(p);
        if done {
            Forced::Killed(name)
        } else {
            Forced::Denied(name)
        }
    }
}

fn tray_pid() -> u32 {
    use windows::core::w;
    unsafe { FindWindowW(w!("Shell_TrayWnd"), None) }.map(window_pid).unwrap_or(0)
}

/// PID do Explorer que desenha a barra de tarefas e a área de trabalho, conferido pelo arquivo:
/// tem de ser o explorer.exe da pasta do Windows, e não outro programa com o mesmo nome.
pub fn shell_pid() -> Option<u32> {
    let pid = match unsafe { GetShellWindow() } {
        h if !h.is_invalid() => window_pid(h),
        _ => tray_pid(),
    };
    let want = crate::sys::system_tool("explorer");
    let path = image_path(pid)?;
    path.eq_ignore_ascii_case(&want.to_string_lossy()).then_some(pid)
}

/// Cópia da permissão do Explorer em uso. Com ela, o Prisma como administrador abre o novo
/// Explorer como o antigo era, sem administrador.
pub(crate) fn shell_token(pid: u32) -> Option<HANDLE> {
    use windows::Win32::Security::*;
    unsafe {
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut t = HANDLE::default();
        let opened = OpenProcessToken(p, TOKEN_DUPLICATE | TOKEN_QUERY, &mut t);
        let _ = CloseHandle(p);
        opened.ok()?;
        let mut dup = HANDLE::default();
        let access = TOKEN_ASSIGN_PRIMARY | TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ADJUST_DEFAULT | TOKEN_ADJUST_SESSIONID;
        let made = DuplicateTokenEx(t, access, None, SecurityImpersonation, TokenPrimary, &mut dup);
        let _ = CloseHandle(t);
        made.ok()?;
        Some(dup)
    }
}

/// Abre o Explorer na pasta do Windows, para ele não prender a pasta do Prisma.
pub(crate) fn start_explorer(token: Option<HANDLE>) -> bool {
    let exe = crate::sys::system_tool("explorer");
    let dir = crate::sys::windows_dir();
    if let Some(t) = token {
        let app = windows::core::HSTRING::from(exe.as_os_str());
        let cwd = windows::core::HSTRING::from(dir.as_os_str());
        let si = STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, ..Default::default() };
        let mut pi = PROCESS_INFORMATION::default();
        // Só funciona como administrador: sem isso, o Prisma já tem a permissão do Explorer.
        let ok = unsafe { CreateProcessWithTokenW(t, CREATE_PROCESS_LOGON_FLAGS(0), &app, None, PROCESS_CREATION_FLAGS(0), None, &cwd, &si, &mut pi) }.is_ok();
        unsafe {
            let _ = CloseHandle(t);
            if ok {
                let _ = CloseHandle(pi.hThread);
                let _ = CloseHandle(pi.hProcess);
                return true;
            }
        }
    }
    std::process::Command::new(exe).current_dir(dir).spawn().is_ok()
}

/// Fecha o Explorer da barra de tarefas, mesmo travado, e abre outro.
/// Bloqueia por alguns segundos: chame fora da janela.
pub fn restart_explorer() -> bool {
    let running = tray_pid() != 0 || !unsafe { GetShellWindow() }.is_invalid();
    let old = shell_pid();
    if running && old.is_none() {
        return false;
    }
    let token = old.and_then(shell_token);
    if let Some(pid) = old {
        unsafe {
            let Ok(p) = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, false, pid) else { return false };
            let done = TerminateProcess(p, 1).is_ok();
            if done {
                let _ = WaitForSingleObject(p, 5_000);
            }
            let _ = CloseHandle(p);
            if !done {
                if let Some(t) = token {
                    let _ = CloseHandle(t);
                }
                return false;
            }
        }
    }
    // Com o reinício automático do Windows ligado, a barra volta sozinha; abrir um segundo
    // Explorer por cima viraria uma janela de pasta. Fechado assim ele costuma não voltar: 2 s bastam.
    for _ in 0..20 {
        let now = tray_pid();
        if now != 0 && Some(now) != old {
            if let Some(t) = token {
                unsafe {
                    let _ = CloseHandle(t);
                }
            }
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    start_explorer(token)
}

// ---------------------------------------------------------------------------
// 1 Hz Unified Window / Process Tree / Hung Snapshot
// ---------------------------------------------------------------------------

/// Instantâneo unificado (atualizado no máximo a 1 Hz) de janelas visíveis, minimizadas,
/// travadas (`IsHungAppWindow` / `HungWindowFromGhostWindow`), janela em foco e árvore de PIDs.
#[derive(Clone, Default)]
pub struct UiWindowSnap {
    pub visible_pids: HashSet<u32>,
    pub minimized_pids: HashSet<u32>,
    pub hung_pids: HashSet<u32>,
    pub fg_pid: u32,
    pub parents: HashMap<u32, u32>,
    pub generation: u64,
}

static UI_WIN_CACHE: Mutex<Option<(Arc<UiWindowSnap>, Instant)>> = Mutex::new(None);
static UI_WIN_GEN: AtomicU64 = AtomicU64::new(1);

fn collect_ui_window_snap() -> UiWindowSnap {
    struct Scan {
        visible_pids: HashSet<u32>,
        unminimized_pids: HashSet<u32>,
        hung_pids: HashSet<u32>,
    }

    unsafe extern "system" fn cb(h: HWND, l: LPARAM) -> windows::core::BOOL {
        let out = &mut *(l.0 as *mut Scan);
        if !IsWindowVisible(h).as_bool() {
            return true.into();
        }
        if !GetWindow(h, GW_OWNER).map_or(true, |o| o.is_invalid()) {
            return true.into();
        }
        let cls = class_of(h);
        if cls == "Ghost" {
            let real = real_window(h);
            let mut pid = window_pid(real);
            if let Some(p) = image_path(pid) {
                if exe_name(&p).eq_ignore_ascii_case("ApplicationFrameHost.exe") {
                    pid = app_pid(real, pid);
                }
            }
            if pid != 0 {
                out.visible_pids.insert(pid);
                if !IsIconic(h).as_bool() {
                    out.unminimized_pids.insert(pid);
                }
                out.hung_pids.insert(pid);
            }
            return true.into();
        }
        if GetWindowTextLengthW(h) <= 0 {
            return true.into();
        }
        let ex = WINDOW_EX_STYLE(GetWindowLongW(h, GWL_EXSTYLE) as u32);
        if ex.contains(WS_EX_TOOLWINDOW) {
            return true.into();
        }
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut _, 4);
        if cloaked != 0 {
            return true.into();
        }
        let mut pid = window_pid(h);
        if cls == "ApplicationFrameWindow" && pid != 0 {
            pid = app_pid(h, pid);
        }
        if pid != 0 {
            out.visible_pids.insert(pid);
            if !IsIconic(h).as_bool() {
                out.unminimized_pids.insert(pid);
            }
            if IsHungAppWindow(h).as_bool() {
                out.hung_pids.insert(pid);
            }
        }
        true.into()
    }

    let mut scan = Scan {
        visible_pids: HashSet::new(),
        unminimized_pids: HashSet::new(),
        hung_pids: HashSet::new(),
    };
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut scan as *mut _ as isize));
    }
    let minimized_pids: HashSet<u32> = scan
        .visible_pids
        .difference(&scan.unminimized_pids)
        .copied()
        .collect();

    let fg_hwnd = unsafe { GetForegroundWindow() };
    let fg_pid = if fg_hwnd.is_invalid() {
        0
    } else {
        let real = real_window(fg_hwnd);
        let mut pid = window_pid(real);
        if pid != 0 {
            if let Some(p) = image_path(pid) {
                if exe_name(&p).eq_ignore_ascii_case("ApplicationFrameHost.exe") {
                    pid = app_pid(real, pid);
                }
            }
        }
        pid
    };

    let parents = parent_map();
    let generation = UI_WIN_GEN.fetch_add(1, Ordering::Relaxed);
    UiWindowSnap {
        visible_pids: scan.visible_pids,
        minimized_pids,
        hung_pids: scan.hung_pids,
        fg_pid,
        parents,
        generation,
    }
}

/// Retorna o `UiWindowSnap` cacheado, atualizando no máximo 1 vez por segundo.
pub fn ui_window_snap() -> Arc<UiWindowSnap> {
    let mut cache = UI_WIN_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let fresh = cache
        .as_ref()
        .is_some_and(|(_, t)| t.elapsed().as_millis() < 1000);
    if !fresh {
        let snap = Arc::new(collect_ui_window_snap());
        *cache = Some((Arc::clone(&snap), Instant::now()));
        return snap;
    }
    Arc::clone(&cache.as_ref().unwrap().0)
}

/// Retorna o `UiWindowSnap` já cacheado sem executar `EnumWindows` (seguro em `WM_PAINT` a 60 FPS).
pub fn cached_ui_window_snap() -> Arc<UiWindowSnap> {
    let cache = UI_WIN_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache
        .as_ref()
        .map(|(snap, _)| Arc::clone(snap))
        .unwrap_or_else(|| Arc::new(UiWindowSnap::default()))
}

/// Força a renovação do `UiWindowSnap` na próxima leitura (ex.: após encerrar árvore).
pub fn invalidate_ui_window_snap() {
    if let Ok(mut cache) = UI_WIN_CACHE.lock() {
        *cache = None;
    }
}

// ---------------------------------------------------------------------------
// Prioridade, EcoQoS e Finalização em Árvore
// ---------------------------------------------------------------------------

/// Classes de prioridade seguras expostas pela interface (nunca oferece `Realtime`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PrioClass {
    Idle,
    BelowNormal,
    Normal,
    AboveNormal,
    High,
}

impl PrioClass {
    pub const ALL: [PrioClass; 5] = [
        PrioClass::Idle,
        PrioClass::BelowNormal,
        PrioClass::Normal,
        PrioClass::AboveNormal,
        PrioClass::High,
    ];

    pub fn from_win32(raw: u32) -> Option<Self> {
        if raw == IDLE_PRIORITY_CLASS.0 {
            Some(Self::Idle)
        } else if raw == BELOW_NORMAL_PRIORITY_CLASS.0 {
            Some(Self::BelowNormal)
        } else if raw == NORMAL_PRIORITY_CLASS.0 {
            Some(Self::Normal)
        } else if raw == ABOVE_NORMAL_PRIORITY_CLASS.0 {
            Some(Self::AboveNormal)
        } else if raw == HIGH_PRIORITY_CLASS.0 {
            Some(Self::High)
        } else {
            None
        }
    }

    pub fn to_win32(self) -> PROCESS_CREATION_FLAGS {
        match self {
            Self::Idle => IDLE_PRIORITY_CLASS,
            Self::BelowNormal => BELOW_NORMAL_PRIORITY_CLASS,
            Self::Normal => NORMAL_PRIORITY_CLASS,
            Self::AboveNormal => ABOVE_NORMAL_PRIORITY_CLASS,
            Self::High => HIGH_PRIORITY_CLASS,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Idle => "Baixa",
            Self::BelowNormal => "Abaixo do normal",
            Self::Normal => "Normal",
            Self::AboveNormal => "Acima do normal",
            Self::High => "Alta",
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::BelowNormal => "below",
            Self::Normal => "normal",
            Self::AboveNormal => "above",
            Self::High => "high",
        }
    }

    pub fn from_code(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "idle" | "low" | "baixa" => Some(Self::Idle),
            "below" | "below_normal" => Some(Self::BelowNormal),
            "normal" => Some(Self::Normal),
            "above" | "above_normal" => Some(Self::AboveNormal),
            "high" | "alta" => Some(Self::High),
            _ => None,
        }
    }

    pub fn index(self) -> usize {
        match self {
            Self::Idle => 0,
            Self::BelowNormal => 1,
            Self::Normal => 2,
            Self::AboveNormal => 3,
            Self::High => 4,
        }
    }

    pub fn from_index(idx: usize) -> Option<Self> {
        Self::ALL.get(idx).copied()
    }
}

/// Executáveis críticos de áudio, compositor, VR, captura, voz e anti-cheat que nunca devem sofrer
/// contenção automática pelo ProBalance ou EcoQoS acidental.
const CRITICAL_NO_THROTTLE: &[&str] = &[
    "audiodg.exe",
    "dwm.exe",
    "csrss.exe",
    "explorer.exe",
    "prisma.exe",
    "steamvr.exe",
    "vrserver.exe",
    "vrmonitor.exe",
    "vrcompositor.exe",
    "obs64.exe",
    "obs32.exe",
    "discord.exe",
    "easyanticheat.exe",
    "easyanticheat_eos.exe",
    "beservice.exe",
    "vgtray.exe",
    "vgc.exe",
    "rtss.exe",
    "presentmon.exe",
];

/// True quando o executável é protegido pelo sistema ou pertence à lista crítica de áudio/VR/compositor/anti-cheat.
pub fn is_probalance_protected_exe(exe: &str) -> bool {
    if crate::optimizer::is_system(exe) {
        return true;
    }
    let low = exe.to_ascii_lowercase();
    CRITICAL_NO_THROTTLE.contains(&low.as_str())
}

pub(crate) fn is_protected_pid(pid: u32) -> bool {
    if pid == 0 || pid == 4 || pid == std::process::id() {
        return true;
    }
    image_path(pid).is_some_and(|p| crate::optimizer::is_system(&exe_name(&p)))
}

fn is_eco_protected_pid(pid: u32) -> bool {
    if pid == 0 || pid == 4 || pid == std::process::id() {
        return true;
    }
    image_path(pid).is_some_and(|p| is_probalance_protected_exe(&exe_name(&p)))
}

/// Lê a classe de prioridade Win32 crua (`GetPriorityClass`), ou `None` quando o handle não abre.
pub fn get_priority_raw(pid: u32) -> Option<u32> {
    if pid == 0 {
        return None;
    }
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return None;
        };
        let raw = GetPriorityClass(h);
        let _ = CloseHandle(h);
        if raw == 0 { None } else { Some(raw) }
    }
}

/// Lê a classe de prioridade do processo (excluindo `Realtime`).
pub fn get_priority(pid: u32) -> Option<PrioClass> {
    get_priority_raw(pid).and_then(PrioClass::from_win32)
}

/// Altera a classe de prioridade do processo, recusando processos do sistema e o próprio Prisma.
pub fn set_priority(pid: u32, prio: PrioClass) -> bool {
    if is_protected_pid(pid) {
        return false;
    }
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_SET_INFORMATION, false, pid) else {
            return false;
        };
        let ok = SetPriorityClass(h, prio.to_win32()).is_ok();
        let _ = CloseHandle(h);
        ok
    }
}

/// Aplica prioridade a vários PIDs e devolve quantos aceitaram a alteração.
pub fn set_priority_pids(pids: &[u32], prio: PrioClass) -> usize {
    pids.iter().filter(|&&pid| set_priority(pid, prio)).count()
}

static ECO_ORIG_PRIO: Mutex<Option<HashMap<u32, (Option<u64>, u32)>>> = Mutex::new(None);

/// Consulta se o processo está em Modo Eficiência (EcoQoS `EXECUTION_SPEED`).
pub fn is_eco_qos(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let mut state = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: 0,
            StateMask: 0,
        };
        let ok = GetProcessInformation(
            h,
            ProcessPowerThrottling,
            &mut state as *mut _ as *mut c_void,
            std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
        .is_ok();
        let _ = CloseHandle(h);
        ok && (state.ControlMask & PROCESS_POWER_THROTTLING_EXECUTION_SPEED) != 0
            && (state.StateMask & PROCESS_POWER_THROTTLING_EXECUTION_SPEED) != 0
    }
}

/// Ativa ou desativa o Modo Eficiência (EcoQoS) via `SetProcessInformation(ProcessPowerThrottling)`
/// pareando `IDLE_PRIORITY_CLASS` ao ativar e restaurando a prioridade original (ou `NORMAL`) ao desativar.
pub fn set_eco_qos(pid: u32, enable: bool) -> bool {
    if is_eco_protected_pid(pid) {
        return false;
    }
    unsafe {
        let h = match OpenProcess(PROCESS_SET_INFORMATION | PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(h) => h,
            Err(_) => match OpenProcess(PROCESS_SET_INFORMATION, false, pid) {
                Ok(h) => h,
                Err(_) => return false,
            },
        };
        let cur_prio = GetPriorityClass(h);
        let state = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
            StateMask: if enable { PROCESS_POWER_THROTTLING_EXECUTION_SPEED } else { 0 },
        };
        let ok = SetProcessInformation(
            h,
            ProcessPowerThrottling,
            &state as *const _ as *const c_void,
            std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
        .is_ok();
        if ok {
            let ct = process_creation_time(pid);
            if enable {
                if cur_prio != 0 && cur_prio != IDLE_PRIORITY_CLASS.0 && cur_prio != REALTIME_PRIORITY_CLASS.0 {
                    if let Ok(mut guard) = ECO_ORIG_PRIO.lock() {
                        let map = guard.get_or_insert_with(HashMap::new);
                        if map.len() > 256 {
                            map.retain(|&k, _| is_alive(k));
                        }
                        match map.get_mut(&pid) {
                            Some((saved_ct, saved_prio)) if *saved_ct != ct => {
                                *saved_ct = ct;
                                *saved_prio = cur_prio;
                            }
                            None => {
                                map.insert(pid, (ct, cur_prio));
                            }
                            _ => {}
                        }
                    }
                }
                let _ = SetPriorityClass(h, IDLE_PRIORITY_CLASS);
            } else {
                let saved = ECO_ORIG_PRIO
                    .lock()
                    .ok()
                    .and_then(|mut g| g.as_mut().and_then(|m| m.remove(&pid)));
                let matched_orig = saved.and_then(|(saved_ct, orig)| {
                    if saved_ct.is_some() && saved_ct == ct {
                        PrioClass::from_win32(orig)
                    } else {
                        None
                    }
                });
                if let Some(orig) = matched_orig {
                    let _ = SetPriorityClass(h, orig.to_win32());
                } else if cur_prio == IDLE_PRIORITY_CLASS.0 {
                    let _ = SetPriorityClass(h, NORMAL_PRIORITY_CLASS);
                }
            }
        }
        let _ = CloseHandle(h);
        ok
    }
}

/// Aplica Modo Eficiência (EcoQoS) a uma lista de PIDs e devolve quantos foram atualizados.
#[allow(dead_code)]
pub fn set_eco_qos_pids(pids: &[u32], enable: bool) -> usize {
    pids.iter().filter(|&&pid| set_eco_qos(pid, enable)).count()
}

/// Coleta recursivamente todos os PIDs de `roots` e seus descendentes a partir de `parents` (`child -> parent`),
/// resistente a ciclos (`A -> A` ou `A -> B -> A`), excluindo `exclude_pids` (e subárvores deles) e devolvendo
/// filhos antes dos pais para encerramento limpo sem respawn de watchdogs.
pub fn collect_tree_pids(parents: &HashMap<u32, u32>, roots: &[u32], exclude_pids: &[u32]) -> Vec<u32> {
    let excluded: HashSet<u32> = exclude_pids.iter().copied().chain([0u32, 4u32]).collect();
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for (&child, &parent) in parents {
        if child == 0 || child == parent || excluded.contains(&child) {
            continue;
        }
        children.entry(parent).or_default().push(child);
    }
    for kids in children.values_mut() {
        kids.sort_unstable();
        kids.dedup();
    }

    let mut visited: HashSet<u32> = HashSet::new();
    let mut queue: VecDeque<u32> = VecDeque::new();
    let mut bfs_order: Vec<u32> = Vec::new();
    for &r in roots {
        if excluded.contains(&r) || !visited.insert(r) {
            continue;
        }
        queue.push_back(r);
    }
    while let Some(cur) = queue.pop_front() {
        bfs_order.push(cur);
        if let Some(kids) = children.get(&cur) {
            for &kid in kids {
                if !excluded.contains(&kid) && visited.insert(kid) {
                    queue.push_back(kid);
                }
            }
        }
    }
    // Filhos primeiro, raízes por último (evita processo pai relançar filhos durante o encerramento).
    bfs_order.reverse();
    bfs_order
}

fn process_creation_time(pid: u32) -> Option<u64> {
    if pid == 0 {
        return None;
    }
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return None;
        };
        let mut creation = FILETIME::default();
        let mut exit = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        let ok = GetProcessTimes(h, &mut creation, &mut exit, &mut kernel, &mut user).is_ok();
        let _ = CloseHandle(h);
        if ok {
            Some(((creation.dwHighDateTime as u64) << 32) | (creation.dwLowDateTime as u64))
        } else {
            None
        }
    }
}

/// Filtra arestas `(filho -> pai)` cujo filho foi criado ANTES do pai atual (reuso de PID no Windows).
fn filter_reused_parent_edges<F>(parents: &HashMap<u32, u32>, candidates: &[u32], mut created_at: F) -> HashMap<u32, u32>
where
    F: FnMut(u32) -> Option<u64>,
{
    let mut times: HashMap<u32, Option<u64>> = HashMap::new();
    let mut get_time = |pid: u32| -> Option<u64> {
        *times.entry(pid).or_insert_with(|| created_at(pid))
    };
    let mut verified = HashMap::with_capacity(candidates.len());
    for &child in candidates {
        if let Some(&parent) = parents.get(&child) {
            let valid = match (get_time(child), get_time(parent)) {
                (Some(tc), Some(tp)) => tc >= tp,
                _ => true,
            };
            if valid {
                verified.insert(child, parent);
            }
        }
    }
    verified
}

/// Encerra os processos raízes e toda a sua árvore de descendentes, protegendo o Prisma, o Explorer,
/// processos do sistema e falsos descendentes causados por reuso de PID no Windows.
pub fn terminate_tree(roots: &[u32]) -> usize {
    let parents = parent_map();
    let mut exclude = vec![0u32, 4u32, std::process::id()];
    if let Some(sp) = shell_pid() {
        exclude.push(sp);
    }
    let initial = collect_tree_pids(&parents, roots, &exclude);
    let verified_parents = filter_reused_parent_edges(&parents, &initial, process_creation_time);
    let targets = collect_tree_pids(&verified_parents, roots, &exclude);
    let mut killed = 0usize;
    for pid in targets {
        if image_path(pid).is_some_and(|p| crate::optimizer::is_system(&exe_name(&p))) {
            continue;
        }
        unsafe {
            if let Ok(h) = OpenProcess(PROCESS_TERMINATE, false, pid) {
                if TerminateProcess(h, 1).is_ok() {
                    killed += 1;
                }
                let _ = CloseHandle(h);
            }
        }
    }
    invalidate_ui_window_snap();
    killed
}

// ---------------------------------------------------------------------------
// Regras Persistentes por Executável (`proc_rules.ini`)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProcRule {
    pub prio: Option<PrioClass>,
    pub eco_qos: bool,
    pub cpu_sets: u8,
}

impl ProcRule {
    pub fn is_empty(&self) -> bool {
        self.prio.is_none() && !self.eco_qos && self.cpu_sets == crate::sys::cpusets::MODE_DEFAULT
    }
}

#[derive(Default)]
pub struct ProcRulesStore {
    pub probalance_on: bool,
    rules: HashMap<String, ProcRule>,
    applied_pid_gen: HashMap<u32, (Option<u64>, ProcRule)>,
    dirty: bool,
}

impl ProcRulesStore {
    fn path() -> PathBuf {
        crate::config::data_dir().join("proc_rules.ini")
    }

    pub fn parse_ini(text: &str) -> Self {
        let mut store = Self::default();
        let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            if let Some(v) = line.strip_prefix("probalance=") {
                store.probalance_on = matches!(v.trim(), "1" | "true" | "on");
                continue;
            }
            if let Some(rest) = line.strip_prefix("rule=") {
                let parts: Vec<&str> = rest.split('|').collect();
                if parts.len() == 4 {
                    let exe = parts[0].trim().to_ascii_lowercase();
                    if exe.is_empty() {
                        continue;
                    }
                    let prio = if parts[1].trim().is_empty() {
                        None
                    } else {
                        PrioClass::from_code(parts[1])
                    };
                    let eco_qos = matches!(parts[2].trim(), "1" | "true");
                    let cpu_sets = parts[3].trim().parse::<u8>().unwrap_or(crate::sys::cpusets::MODE_DEFAULT);
                    let rule = ProcRule { prio, eco_qos, cpu_sets };
                    store.set(&exe, rule);
                }
            }
        }
        store.dirty = false;
        store
    }

    pub fn serialize_ini(&self) -> String {
        let mut out = String::new();
        out.push_str(if self.probalance_on { "probalance=1\n" } else { "probalance=0\n" });
        let mut keys: Vec<&String> = self.rules.keys().collect();
        keys.sort();
        for k in keys {
            if k.contains('|') || k.contains('\n') || k.contains('\r') {
                continue;
            }
            let r = self.rules[k];
            if r.is_empty() {
                continue;
            }
            let prio_s = r.prio.map_or("", PrioClass::code);
            let eco_s = if r.eco_qos { "1" } else { "0" };
            out.push_str(&format!("rule={k}|{prio_s}|{eco_s}|{}\n", r.cpu_sets));
        }
        out
    }

    pub fn load() -> Self {
        match std::fs::read_to_string(Self::path()) {
            Ok(txt) => Self::parse_ini(&txt),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&mut self) {
        if !self.dirty {
            return;
        }
        let dir = crate::config::data_dir();
        let _ = std::fs::create_dir_all(&dir);
        let dest = Self::path();
        let tmp = dir.join("proc_rules.ini.tmp");
        let data = self.serialize_ini();
        let wrote = if std::fs::write(&tmp, &data).is_ok() {
            if std::fs::rename(&tmp, &dest).is_ok() {
                true
            } else {
                let _ = std::fs::remove_file(&tmp);
                std::fs::write(&dest, &data).is_ok()
            }
        } else {
            std::fs::write(&dest, &data).is_ok()
        };
        if wrote {
            self.dirty = false;
        }
    }

    pub fn get(&self, exe: &str) -> Option<ProcRule> {
        self.rules.get(&exe.to_ascii_lowercase()).copied()
    }

    pub fn has_rule(&self, exe: &str) -> bool {
        self.rules.contains_key(&exe.to_ascii_lowercase())
    }

    pub fn set(&mut self, exe: &str, mut rule: ProcRule) {
        let key = exe.to_ascii_lowercase();
        if key.is_empty() || crate::optimizer::is_system(&key) {
            return;
        }
        if rule.cpu_sets > crate::sys::cpusets::MODE_EFFICIENCY {
            rule.cpu_sets = crate::sys::cpusets::MODE_DEFAULT;
        }
        if is_probalance_protected_exe(&key) {
            rule.eco_qos = false;
        }
        if rule.eco_qos {
            rule.prio = Some(PrioClass::Idle);
        }
        if rule.is_empty() {
            if self.rules.remove(&key).is_some() {
                self.dirty = true;
            }
        } else if self.rules.get(&key).copied() != Some(rule) {
            self.rules.insert(key, rule);
            self.dirty = true;
        }
    }

    pub fn remove(&mut self, exe: &str) -> bool {
        let key = exe.to_ascii_lowercase();
        if self.rules.remove(&key).is_some() {
            self.dirty = true;
            true
        } else {
            false
        }
    }

    pub fn set_probalance(&mut self, on: bool) {
        if self.probalance_on != on {
            self.probalance_on = on;
            self.dirty = true;
        }
    }

    /// Aplica regras salvas apenas a PIDs novos ou cuja regra mudou (zero handle-churn por tick).
    pub fn apply_to_snapshot(&mut self, procs: &[crate::sys::monitor::ProcRow]) {
        if !self.applied_pid_gen.is_empty() {
            let live: HashSet<u32> = procs.iter().map(|p| p.pid).collect();
            self.applied_pid_gen.retain(|pid, _| live.contains(pid));
        }
        if self.rules.is_empty() {
            return;
        }
        for p in procs {
            let key = p.exe.to_ascii_lowercase();
            let Some(&rule) = self.rules.get(&key) else { continue };
            let ct = process_creation_time(p.pid);
            let prev = self.applied_pid_gen.get(&p.pid).copied();
            if prev.is_some_and(|(saved_ct, saved_rule)| saved_ct == ct && saved_rule == rule) {
                continue;
            }
            if let Some((saved_ct, old)) = prev {
                if saved_ct == ct {
                    if old.eco_qos && !rule.eco_qos {
                        let _ = set_eco_qos(p.pid, false);
                    }
                    if old.cpu_sets != crate::sys::cpusets::MODE_DEFAULT
                        && rule.cpu_sets == crate::sys::cpusets::MODE_DEFAULT
                    {
                        let _ = crate::sys::cpusets::apply_or_reset(p.pid, crate::sys::cpusets::MODE_DEFAULT);
                    }
                }
            }
            apply_rule_to_pid(p.pid, rule);
            self.applied_pid_gen.insert(p.pid, (ct, rule));
        }
    }
}

fn apply_rule_to_pid(pid: u32, rule: ProcRule) {
    if rule.eco_qos {
        let _ = set_eco_qos(pid, true);
    } else if let Some(prio) = rule.prio {
        let _ = set_priority(pid, prio);
    }
    if rule.cpu_sets != crate::sys::cpusets::MODE_DEFAULT {
        let _ = crate::sys::cpusets::apply_or_reset(pid, rule.cpu_sets);
    }
}

// ---------------------------------------------------------------------------
// ProBalance Inteligente do Prisma (núcleo determinístico puro + executor)
// ---------------------------------------------------------------------------

pub const PROBALANCE_SYS_CPU_TRIGGER: f32 = 65.0;
pub const PROBALANCE_PROC_CPU_TRIGGER: f32 = 20.0;
pub const PROBALANCE_TRIGGER_TICKS: u8 = 3;
pub const PROBALANCE_RECOVER_CPU: f32 = 8.0;
pub const PROBALANCE_RECOVER_TICKS: u8 = 4;

#[derive(Clone, Copy, Debug)]
pub struct ProBalanceSample<'a> {
    pub pid: u32,
    pub exe: &'a str,
    pub cpu: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RestrainedProc {
    pub orig_prio: PrioClass,
    pub used_e_cores: bool,
    pub low_streak: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProBalanceAction {
    Restrain {
        pid: u32,
        orig_prio: PrioClass,
        use_e_cores: bool,
    },
    Restore {
        pid: u32,
        orig_prio: PrioClass,
        reset_cpu_sets: bool,
    },
}

fn in_fg_lineage(parents: &HashMap<u32, u32>, pid: u32, fg_pid: u32) -> bool {
    if fg_pid == 0 || pid == 0 {
        return false;
    }
    pid == fg_pid || is_descendant(parents, pid, fg_pid) || is_descendant(parents, fg_pid, pid)
}

#[derive(Default)]
pub struct ProBalanceEngine {
    high_streak: HashMap<u32, u8>,
    restrained: HashMap<u32, RestrainedProc>,
    pub total_containments: u64,
}

impl ProBalanceEngine {
    pub fn active_count(&self) -> usize {
        self.restrained.len()
    }

    pub fn contained_pids(&self) -> HashSet<u32> {
        self.restrained.keys().copied().collect()
    }

    /// Cancela uma contenção registrada (ex.: quando o Windows recusou `SetPriorityClass` ou o usuário assumiu o controle).
    pub fn forget_restrained(&mut self, pid: u32, rollback_count: bool) -> Option<RestrainedProc> {
        self.high_streak.remove(&pid);
        let removed = self.restrained.remove(&pid);
        if rollback_count && removed.is_some() {
            self.total_containments = self.total_containments.saturating_sub(1);
        }
        removed
    }

    /// Avalia um ciclo de 1 segundo e devolve as ações determinísticas a executar.
    #[allow(clippy::too_many_arguments)]
    pub fn evaluate<F, Q>(
        &mut self,
        enabled: bool,
        total_cpu: f32,
        samples: &[ProBalanceSample<'_>],
        fg_pid: u32,
        visible_pids: &HashSet<u32>,
        minimized_pids: &HashSet<u32>,
        parents: &HashMap<u32, u32>,
        has_user_rule: F,
        self_pid: u32,
        has_e_cores: bool,
        mut query_prio_raw: Q,
    ) -> Vec<ProBalanceAction>
    where
        F: Fn(&str) -> bool,
        Q: FnMut(u32) -> Option<u32>,
    {
        let mut actions = Vec::new();
        if !enabled {
            let mut pids: Vec<u32> = self.restrained.keys().copied().collect();
            pids.sort_unstable();
            for pid in pids {
                if let Some(st) = self.restrained.remove(&pid) {
                    actions.push(ProBalanceAction::Restore {
                        pid,
                        orig_prio: st.orig_prio,
                        reset_cpu_sets: st.used_e_cores,
                    });
                }
            }
            self.high_streak.clear();
            return actions;
        }

        let live: HashMap<u32, (&str, f32)> = samples.iter().map(|s| (s.pid, (s.exe, s.cpu))).collect();
        self.restrained.retain(|pid, _| live.contains_key(pid));
        self.high_streak.retain(|pid, _| live.contains_key(pid));

        // 1) Recuperação imediata de processos já contidos.
        let mut to_restore: Vec<(u32, RestrainedProc)> = Vec::new();
        for (&pid, st) in &mut self.restrained {
            let Some(&(exe, cpu)) = live.get(&pid) else { continue };
            let immediate = pid == self_pid
                || in_fg_lineage(parents, pid, fg_pid)
                || is_probalance_protected_exe(exe)
                || has_user_rule(exe);
            if immediate {
                to_restore.push((pid, *st));
                continue;
            }
            if cpu < PROBALANCE_RECOVER_CPU {
                st.low_streak = st.low_streak.saturating_add(1);
                if st.low_streak >= PROBALANCE_RECOVER_TICKS {
                    to_restore.push((pid, *st));
                }
            } else {
                st.low_streak = 0;
            }
        }
        to_restore.sort_unstable_by_key(|(pid, _)| *pid);
        for (pid, st) in to_restore {
            self.restrained.remove(&pid);
            actions.push(ProBalanceAction::Restore {
                pid,
                orig_prio: st.orig_prio,
                reset_cpu_sets: st.used_e_cores,
            });
        }

        // 2) Avaliação de candidatos sob carga alta do sistema.
        if !total_cpu.is_finite() || total_cpu < PROBALANCE_SYS_CPU_TRIGGER {
            self.high_streak.clear();
            return actions;
        }

        for s in samples {
            if self.restrained.contains_key(&s.pid) {
                continue;
            }
            let visible_unminimized = visible_pids.contains(&s.pid) && !minimized_pids.contains(&s.pid);
            let excluded = s.pid == 0
                || s.pid == 4
                || s.pid == self_pid
                || is_probalance_protected_exe(s.exe)
                || has_user_rule(s.exe)
                || in_fg_lineage(parents, s.pid, fg_pid)
                || (visible_unminimized && total_cpu < 80.0);

            if excluded || !s.cpu.is_finite() || s.cpu < PROBALANCE_PROC_CPU_TRIGGER {
                self.high_streak.remove(&s.pid);
                continue;
            }

            let streak = self.high_streak.entry(s.pid).or_insert(0);
            *streak = streak.saturating_add(1);
            if *streak < PROBALANCE_TRIGGER_TICKS {
                continue;
            }
            self.high_streak.remove(&s.pid);

            let Some(raw) = query_prio_raw(s.pid) else { continue };
            // Nunca mexe em quem já está em Baixa/Abaixo do normal ou elevado intencionalmente (Alta/Tempo real).
            if raw != NORMAL_PRIORITY_CLASS.0 && raw != ABOVE_NORMAL_PRIORITY_CLASS.0 {
                continue;
            }
            let Some(orig_prio) = PrioClass::from_win32(raw) else { continue };
            self.restrained.insert(
                s.pid,
                RestrainedProc {
                    orig_prio,
                    used_e_cores: has_e_cores,
                    low_streak: 0,
                },
            );
            self.total_containments = self.total_containments.saturating_add(1);
            actions.push(ProBalanceAction::Restrain {
                pid: s.pid,
                orig_prio,
                use_e_cores: has_e_cores,
            });
        }

        actions
    }
}

// ---------------------------------------------------------------------------
// Controlador sincronizado para Monitor (regras + ProBalance + estado de UI)
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
pub struct ManagerUiState {
    pub generation: u64,
    pub probalance_on: bool,
    pub active_contained: usize,
    pub total_containments: u64,
    pub contained_pids: HashSet<u32>,
    pub manual_eco_pids: HashSet<u32>,
    pub rules: HashMap<String, ProcRule>,
}

struct ProcManager {
    rules: ProcRulesStore,
    probalance: ProBalanceEngine,
    restrained_ct: HashMap<u32, Option<u64>>,
    manual_eco_pids: HashSet<u32>,
    manual_cpu_modes: HashMap<String, u8>,
    last_eval: Option<Instant>,
    ui_state: Arc<ManagerUiState>,
    gen: u64,
}

impl ProcManager {
    fn new() -> Self {
        let rules = ProcRulesStore::load();
        let ui_state = Arc::new(ManagerUiState {
            generation: 1,
            probalance_on: rules.probalance_on,
            active_contained: 0,
            total_containments: 0,
            contained_pids: HashSet::new(),
            manual_eco_pids: HashSet::new(),
            rules: rules.rules.clone(),
        });
        Self {
            rules,
            probalance: ProBalanceEngine::default(),
            restrained_ct: HashMap::new(),
            manual_eco_pids: HashSet::new(),
            manual_cpu_modes: HashMap::new(),
            last_eval: None,
            ui_state,
            gen: 1,
        }
    }

    fn restore_pid(&mut self, pid: u32, orig_prio: PrioClass, reset_cpu_sets: bool) {
        let saved_ct = self.restrained_ct.remove(&pid).flatten();
        let cur_ct = process_creation_time(pid);
        // Evita alterar outro processo se o Windows reusou o PID antes da restauração.
        if saved_ct.is_some() && cur_ct != saved_ct {
            return;
        }
        let _ = set_priority(pid, orig_prio);
        if reset_cpu_sets {
            let _ = crate::sys::cpusets::apply_or_reset(pid, crate::sys::cpusets::MODE_DEFAULT);
        }
    }

    fn restore_all_restrained(&mut self) -> bool {
        let empty_set = HashSet::new();
        let empty_map = HashMap::new();
        let actions = self.probalance.evaluate(
            false,
            0.0,
            &[],
            0,
            &empty_set,
            &empty_set,
            &empty_map,
            |_| false,
            std::process::id(),
            false,
            |_| None,
        );
        let mut changed = false;
        for act in actions {
            if let ProBalanceAction::Restore { pid, orig_prio, reset_cpu_sets } = act {
                self.restore_pid(pid, orig_prio, reset_cpu_sets);
                changed = true;
            }
        }
        self.restrained_ct.clear();
        changed
    }

    fn rebuild_ui_state(&mut self) {
        self.gen = self.gen.wrapping_add(1).max(1);
        self.ui_state = Arc::new(ManagerUiState {
            generation: self.gen,
            probalance_on: self.rules.probalance_on,
            active_contained: self.probalance.active_count(),
            total_containments: self.probalance.total_containments,
            contained_pids: self.probalance.contained_pids(),
            manual_eco_pids: self.manual_eco_pids.clone(),
            rules: self.rules.rules.clone(),
        });
    }

    fn run_eval(&mut self, snap: &crate::sys::monitor::Snapshot, win: &UiWindowSnap) {
        // Quando ProBalance está desligado, restaura todos os processos imediatamente mesmo com snapshot vazio.
        if !self.rules.probalance_on && self.probalance.active_count() > 0 {
            if self.restore_all_restrained() {
                self.rebuild_ui_state();
            }
        }
        // Nunca poda `restrained`/`manual_eco_pids`/`applied_pid_gen` com lista de processos ainda vazia.
        if snap.procs.is_empty() {
            self.rules.save();
            self.last_eval = Some(Instant::now());
            return;
        }

        let live: HashSet<u32> = snap.procs.iter().map(|p| p.pid).collect();
        let eco_before = self.manual_eco_pids.len();
        self.manual_eco_pids.retain(|pid| live.contains(pid));
        let mut changed = self.manual_eco_pids.len() != eco_before;
        if !self.manual_cpu_modes.is_empty() {
            let live_exes: HashSet<String> = snap.procs.iter().map(|p| p.exe.to_ascii_lowercase()).collect();
            self.manual_cpu_modes.retain(|exe, _| live_exes.contains(exe));
        }
        self.restrained_ct.retain(|pid, _| live.contains(pid));

        // 1) Avalia e aplica ProBalance ANTES das regras persistentes: se uma regra do usuário
        // acabou de ser criada para o exe, o Restore do ProBalance devolve o estado limpo primeiro
        // e a regra do usuário vence logo em seguida sem ser sobrescrita.
        let active_before = self.probalance.active_count();
        let samples: Vec<ProBalanceSample<'_>> = snap
            .procs
            .iter()
            .map(|p| ProBalanceSample {
                pid: p.pid,
                exe: p.exe.as_str(),
                cpu: p.cpu,
            })
            .collect();
        let topo = crate::sys::cpusets::topology();
        let has_e_cores = topo.kind == crate::sys::cpusets::TopologyKind::Hybrid && !topo.e_core_ids.is_empty();
        let actions = self.probalance.evaluate(
            self.rules.probalance_on,
            snap.cpu,
            &samples,
            win.fg_pid,
            &win.visible_pids,
            &win.minimized_pids,
            &win.parents,
            |exe| self.rules.has_rule(exe),
            std::process::id(),
            has_e_cores,
            get_priority_raw,
        );

        for act in actions {
            match act {
                ProBalanceAction::Restrain { pid, orig_prio, use_e_cores } => {
                    let ct = process_creation_time(pid);
                    if set_priority(pid, PrioClass::BelowNormal) {
                        self.restrained_ct.insert(pid, ct);
                        if use_e_cores {
                            let _ = crate::sys::cpusets::apply_or_reset(pid, crate::sys::cpusets::MODE_EFFICIENCY);
                        }
                        crate::config::log(&format!(
                            "probalance: contido pid {pid} ({} -> Abaixo do normal{})",
                            orig_prio.label(),
                            if use_e_cores { " + E-cores" } else { "" }
                        ));
                        changed = true;
                    } else {
                        self.probalance.forget_restrained(pid, true);
                        self.restrained_ct.remove(&pid);
                    }
                }
                ProBalanceAction::Restore { pid, orig_prio, reset_cpu_sets } => {
                    self.restore_pid(pid, orig_prio, reset_cpu_sets);
                    changed = true;
                }
            }
        }
        changed |= self.probalance.active_count() != active_before;

        // 2) Aplica regras salvas a PIDs novos ou cuja regra mudou (zero handle-churn por tick).
        self.rules.apply_to_snapshot(&snap.procs);

        self.rules.save();
        self.last_eval = Some(Instant::now());
        if changed {
            self.rebuild_ui_state();
        }
    }
}

static PROC_MGR: OnceLock<Mutex<ProcManager>> = OnceLock::new();

fn mgr() -> &'static Mutex<ProcManager> {
    PROC_MGR.get_or_init(|| Mutex::new(ProcManager::new()))
}

/// True quando o ProBalance está ativo, há processos contidos ou existem regras persistentes salvas.
pub fn manager_active() -> bool {
    let m = mgr().lock().unwrap_or_else(|e| e.into_inner());
    m.rules.probalance_on || !m.rules.rules.is_empty() || m.probalance.active_count() > 0
}

/// Devolve o estado leve cacheado para a UI sem rodar avaliação/I/O em `WM_PAINT`.
pub fn cached_manager_state() -> Arc<ManagerUiState> {
    let m = mgr().lock().unwrap_or_else(|e| e.into_inner());
    Arc::clone(&m.ui_state)
}

/// Restaura todos os processos contidos pelo ProBalance e grava regras pendentes ao fechar o Prisma.
pub fn shutdown() {
    if let Some(lock) = PROC_MGR.get() {
        let mut m = lock.lock().unwrap_or_else(|e| e.into_inner());
        let _ = m.restore_all_restrained();
        m.rules.save();
        m.rebuild_ui_state();
    }
}

/// Atualiza regras automáticas e ProBalance no máximo 1 vez por segundo e devolve o estado leve para a UI.
pub fn tick_manager(snap: &crate::sys::monitor::Snapshot, win: &UiWindowSnap) -> Arc<ManagerUiState> {
    let mut m = mgr().lock().unwrap_or_else(|e| e.into_inner());
    let due = m.last_eval.is_none_or(|t| t.elapsed().as_millis() >= 1000);
    if due {
        m.run_eval(snap, win);
    }
    Arc::clone(&m.ui_state)
}

/// Liga ou desliga o ProBalance, salvando em `proc_rules.ini` e restaurando imediatamente ao desligar.
pub fn toggle_probalance(snap: &crate::sys::monitor::Snapshot, win: &UiWindowSnap) -> bool {
    let mut m = mgr().lock().unwrap_or_else(|e| e.into_inner());
    let next = !m.rules.probalance_on;
    m.rules.set_probalance(next);
    m.rules.save();
    m.run_eval(snap, win);
    m.rebuild_ui_state();
    next
}

pub fn get_rule(exe: &str) -> Option<ProcRule> {
    let m = mgr().lock().unwrap_or_else(|e| e.into_inner());
    m.rules.get(exe)
}

pub fn effective_cpu_mode(exe: &str) -> u8 {
    let m = mgr().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(r) = m.rules.get(exe) {
        return r.cpu_sets;
    }
    m.manual_cpu_modes
        .get(&exe.to_ascii_lowercase())
        .copied()
        .unwrap_or(crate::sys::cpusets::MODE_DEFAULT)
}

pub fn apply_priority_for_exe(exe: &str, pids: &[u32], prio: PrioClass) -> usize {
    let mut m = mgr().lock().unwrap_or_else(|e| e.into_inner());
    let had_eco_rule = m.rules.get(exe).is_some_and(|r| r.eco_qos);
    for &pid in pids {
        m.probalance.forget_restrained(pid, false);
        m.restrained_ct.remove(&pid);
        if prio != PrioClass::Idle && (m.manual_eco_pids.remove(&pid) || had_eco_rule || is_eco_qos(pid)) {
            let _ = set_eco_qos(pid, false);
        }
    }
    let ok = set_priority_pids(pids, prio);
    if let Some(mut r) = m.rules.get(exe) {
        r.prio = Some(prio);
        if prio != PrioClass::Idle {
            r.eco_qos = false;
        }
        m.rules.set(exe, r);
        if let Some(norm) = m.rules.get(exe) {
            for &pid in pids {
                m.rules.applied_pid_gen.insert(pid, (process_creation_time(pid), norm));
            }
        } else {
            for &pid in pids {
                m.rules.applied_pid_gen.remove(&pid);
            }
        }
        m.rules.save();
    }
    m.rebuild_ui_state();
    ok
}

pub fn apply_eco_for_exe(exe: &str, pids: &[u32], enable: bool) -> usize {
    let mut m = mgr().lock().unwrap_or_else(|e| e.into_inner());
    let mut ok = 0usize;
    for &pid in pids {
        m.probalance.forget_restrained(pid, false);
        m.restrained_ct.remove(&pid);
        if set_eco_qos(pid, enable) {
            ok += 1;
            if enable {
                m.manual_eco_pids.insert(pid);
            } else {
                m.manual_eco_pids.remove(&pid);
            }
        }
    }
    if let Some(mut r) = m.rules.get(exe) {
        r.eco_qos = enable;
        if enable {
            r.prio = Some(PrioClass::Idle);
        } else if r.prio == Some(PrioClass::Idle) {
            r.prio = None;
        }
        m.rules.set(exe, r);
        if let Some(norm) = m.rules.get(exe) {
            for &pid in pids {
                m.rules.applied_pid_gen.insert(pid, (process_creation_time(pid), norm));
            }
        } else {
            for &pid in pids {
                m.rules.applied_pid_gen.remove(&pid);
            }
        }
        m.rules.save();
    }
    m.rebuild_ui_state();
    ok
}

pub fn apply_cpusets_for_exe(exe: &str, pids: &[u32], mode: u8) -> usize {
    let mut m = mgr().lock().unwrap_or_else(|e| e.into_inner());
    let mut ok = 0usize;
    for &pid in pids {
        if is_protected_pid(pid) {
            continue;
        }
        m.probalance.forget_restrained(pid, false);
        m.restrained_ct.remove(&pid);
        if crate::sys::cpusets::apply_or_reset(pid, mode) {
            ok += 1;
        }
    }
    let key = exe.to_ascii_lowercase();
    if mode == crate::sys::cpusets::MODE_DEFAULT {
        m.manual_cpu_modes.remove(&key);
    } else if ok > 0 {
        m.manual_cpu_modes.insert(key, mode);
    }
    if let Some(mut r) = m.rules.get(exe) {
        r.cpu_sets = mode;
        m.rules.set(exe, r);
        if let Some(norm) = m.rules.get(exe) {
            for &pid in pids {
                m.rules.applied_pid_gen.insert(pid, (process_creation_time(pid), norm));
            }
        } else {
            for &pid in pids {
                m.rules.applied_pid_gen.remove(&pid);
            }
        }
        m.rules.save();
    }
    m.rebuild_ui_state();
    ok
}

pub fn save_rule_for_exe(exe: &str, pids: &[u32], rule: ProcRule) {
    let mut m = mgr().lock().unwrap_or_else(|e| e.into_inner());
    let prev_rule = m.rules.get(exe);
    for &pid in pids {
        m.probalance.forget_restrained(pid, false);
        m.restrained_ct.remove(&pid);
    }
    m.rules.set(exe, rule);
    if let Some(norm) = m.rules.get(exe) {
        for &pid in pids {
            if prev_rule.is_some_and(|old| old.eco_qos) && !norm.eco_qos {
                let _ = set_eco_qos(pid, false);
                m.manual_eco_pids.remove(&pid);
            }
            if prev_rule.is_some_and(|old| old.cpu_sets != crate::sys::cpusets::MODE_DEFAULT)
                && norm.cpu_sets == crate::sys::cpusets::MODE_DEFAULT
            {
                let _ = crate::sys::cpusets::apply_or_reset(pid, crate::sys::cpusets::MODE_DEFAULT);
            }
            apply_rule_to_pid(pid, norm);
            m.rules.applied_pid_gen.insert(pid, (process_creation_time(pid), norm));
            if norm.eco_qos {
                m.manual_eco_pids.insert(pid);
            }
        }
    }
    m.rules.save();
    m.rebuild_ui_state();
}

pub fn clear_rule_for_exe(exe: &str) {
    let mut m = mgr().lock().unwrap_or_else(|e| e.into_inner());
    m.rules.remove(exe);
    m.rules.save();
    m.rebuild_ui_state();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collect_tree_pids_handles_cycles_and_excludes_protected_subtrees() {
        // Árvore normal + auto-loop + ciclo mútuo + filho protegido com neto
        let mut parents = HashMap::new();
        parents.insert(10, 1);
        parents.insert(20, 10);
        parents.insert(21, 10);
        parents.insert(30, 20);
        // Auto-ciclo
        parents.insert(40, 40);
        // Ciclo mútuo conectado à árvore (50 <-> 51 sob 21)
        parents.insert(50, 21);
        parents.insert(51, 50);
        parents.insert(21, 51); // sobrescreve pai de 21 para testar ciclo a partir de raiz 21
        // Reinsere 21 sob 10 e cria ciclo 50 -> 51 -> 50 com 50 filho de 21
        parents.insert(21, 10);
        parents.insert(50, 21);
        parents.insert(51, 50);
        parents.insert(52, 51);
        // Ramo protegido (99 -> 100) sob raiz 10 não deve entrar nem arrastar o neto 100
        parents.insert(99, 10);
        parents.insert(100, 99);

        let tree = collect_tree_pids(&parents, &[10, 40], &[99]);
        assert!(tree.contains(&10));
        assert!(tree.contains(&20));
        assert!(tree.contains(&21));
        assert!(tree.contains(&30));
        assert!(tree.contains(&40));
        assert!(tree.contains(&50));
        assert!(tree.contains(&51));
        assert!(tree.contains(&52));
        assert!(!tree.contains(&99));
        assert!(!tree.contains(&100));
        // Filhos vêm antes dos pais (30 antes de 20, 20 antes de 10)
        let pos = |p: u32| tree.iter().position(|&x| x == p).unwrap();
        assert!(pos(30) < pos(20));
        assert!(pos(20) < pos(10));

        // Ciclo puro sem escape (70 -> 71 -> 70) termina sem travar
        let mut loop_map = HashMap::new();
        loop_map.insert(70, 71);
        loop_map.insert(71, 70);
        let loop_tree = collect_tree_pids(&loop_map, &[70], &[]);
        assert_eq!(loop_tree.len(), 2);
        assert!(loop_tree.contains(&70) && loop_tree.contains(&71));
    }

    #[test]
    fn proc_rules_store_ini_roundtrip() {
        let mut store = ProcRulesStore::default();
        store.set_probalance(true);
        store.set(
            "Chrome.exe",
            ProcRule {
                prio: Some(PrioClass::BelowNormal),
                eco_qos: false,
                cpu_sets: crate::sys::cpusets::MODE_EFFICIENCY,
            },
        );
        store.set(
            "blender.exe",
            ProcRule {
                prio: Some(PrioClass::Idle),
                eco_qos: true,
                cpu_sets: crate::sys::cpusets::MODE_DEFAULT,
            },
        );
        // Processo do sistema é recusado
        store.set(
            "csrss.exe",
            ProcRule {
                prio: Some(PrioClass::Idle),
                eco_qos: true,
                cpu_sets: 0,
            },
        );

        let ini = store.serialize_ini();
        let parsed = ProcRulesStore::parse_ini(&format!("# comentário\n\n{ini}\nlinha_quebrada\nrule=invalido|x\n"));
        assert!(parsed.probalance_on);
        assert_eq!(
            parsed.get("chrome.exe"),
            Some(ProcRule {
                prio: Some(PrioClass::BelowNormal),
                eco_qos: false,
                cpu_sets: crate::sys::cpusets::MODE_EFFICIENCY,
            })
        );
        assert_eq!(
            parsed.get("BLENDER.EXE"),
            Some(ProcRule {
                prio: Some(PrioClass::Idle),
                eco_qos: true,
                cpu_sets: crate::sys::cpusets::MODE_DEFAULT,
            })
        );
        assert!(parsed.get("csrss.exe").is_none());
    }

    #[test]
    fn probalance_hysteresis_lineage_immunity_and_instant_recovery() {
        let mut pb = ProBalanceEngine::default();
        let mut parents = HashMap::new();
        parents.insert(100, 1);   // pai do app em foco (launcher)
        parents.insert(200, 100); // app em foco (fg_pid)
        parents.insert(201, 200); // filho do app em foco
        parents.insert(300, 1);   // background hog elegível
        parents.insert(301, 1);   // background hog com regra do usuário
        parents.insert(302, 1);   // processo crítico (obs64.exe)
        parents.insert(303, 1);   // já em High priority -> nunca tocar

        let vis = HashSet::from([200u32]);
        let min = HashSet::new();
        let samples = [
            ProBalanceSample { pid: 100, exe: "launcher.exe", cpu: 30.0 },
            ProBalanceSample { pid: 200, exe: "game.exe", cpu: 35.0 },
            ProBalanceSample { pid: 201, exe: "game_helper.exe", cpu: 28.0 },
            ProBalanceSample { pid: 300, exe: "indexer.exe", cpu: 32.0 },
            ProBalanceSample { pid: 301, exe: "custom.exe", cpu: 32.0 },
            ProBalanceSample { pid: 302, exe: "obs64.exe", cpu: 32.0 },
            ProBalanceSample { pid: 303, exe: "daw.exe", cpu: 32.0 },
        ];
        let query = |pid: u32| -> Option<u32> {
            if pid == 303 {
                Some(HIGH_PRIORITY_CLASS.0)
            } else {
                Some(NORMAL_PRIORITY_CLASS.0)
            }
        };
        let has_rule = |exe: &str| exe.eq_ignore_ascii_case("custom.exe");

        // 2 ticks sob carga >= 65% ainda não disparam (histerese = 3)
        for _ in 0..2 {
            let acts = pb.evaluate(true, 75.0, &samples, 200, &vis, &min, &parents, has_rule, 999, true, query);
            assert!(acts.is_empty());
        }
        // 3º tick dispara APENAS para pid 300 (linhagem fg 100/200/201, regra 301, obs64 302, High 303 ficam intactos)
        let acts = pb.evaluate(true, 75.0, &samples, 200, &vis, &min, &parents, has_rule, 999, true, query);
        assert_eq!(
            acts,
            vec![ProBalanceAction::Restrain {
                pid: 300,
                orig_prio: PrioClass::Normal,
                use_e_cores: true,
            }]
        );
        assert_eq!(pb.active_count(), 1);
        assert_eq!(pb.total_containments, 1);

        // Foco imediato no pid 300 restaura no tick seguinte!
        let acts_focus = pb.evaluate(true, 75.0, &samples, 300, &vis, &min, &parents, has_rule, 999, true, query);
        assert_eq!(
            acts_focus,
            vec![ProBalanceAction::Restore {
                pid: 300,
                orig_prio: PrioClass::Normal,
                reset_cpu_sets: true,
            }]
        );
        assert_eq!(pb.active_count(), 0);
    }

    #[test]
    fn probalance_recovers_on_low_cpu_and_on_disable() {
        let mut pb = ProBalanceEngine::default();
        let parents = HashMap::new();
        let vis = HashSet::new();
        let min = HashSet::new();
        let high_samples = [ProBalanceSample { pid: 500, exe: "encode.exe", cpu: 40.0 }];
        let query = |_: u32| Some(NORMAL_PRIORITY_CLASS.0);

        for _ in 0..3 {
            let _ = pb.evaluate(true, 80.0, &high_samples, 10, &vis, &min, &parents, |_| false, 999, false, query);
        }
        assert_eq!(pb.active_count(), 1);

        // 3 ticks abaixo de 8% ainda mantém; 4º tick restaura
        let low_samples = [ProBalanceSample { pid: 500, exe: "encode.exe", cpu: 3.0 }];
        for _ in 0..3 {
            let acts = pb.evaluate(true, 40.0, &low_samples, 10, &vis, &min, &parents, |_| false, 999, false, query);
            assert!(acts.is_empty());
        }
        let acts = pb.evaluate(true, 40.0, &low_samples, 10, &vis, &min, &parents, |_| false, 999, false, query);
        assert_eq!(
            acts,
            vec![ProBalanceAction::Restore {
                pid: 500,
                orig_prio: PrioClass::Normal,
                reset_cpu_sets: false,
            }]
        );

        // Re-contém e desliga o ProBalance -> restaura imediatamente
        for _ in 0..3 {
            let _ = pb.evaluate(true, 85.0, &high_samples, 10, &vis, &min, &parents, |_| false, 999, true, query);
        }
        assert_eq!(pb.active_count(), 1);
        let acts_off = pb.evaluate(false, 85.0, &high_samples, 10, &vis, &min, &parents, |_| false, 999, true, query);
        assert_eq!(
            acts_off,
            vec![ProBalanceAction::Restore {
                pid: 500,
                orig_prio: PrioClass::Normal,
                reset_cpu_sets: true,
            }]
        );
        assert_eq!(pb.active_count(), 0);
    }

    #[test]
    fn filter_reused_parent_edges_drops_older_false_descendants() {
        // PID 10 (pai) criado em t=500; PID 20 (filho real) criado em t=600;
        // PID 30 (processo antigo cujo pai morto tinha PID 10) criado em t=100; PID 31 filho de 30 criado em t=200.
        let mut parents = HashMap::new();
        parents.insert(20, 10);
        parents.insert(30, 10);
        parents.insert(31, 30);
        let initial = collect_tree_pids(&parents, &[10], &[]);
        let verified = filter_reused_parent_edges(&parents, &initial, |pid| match pid {
            10 => Some(500),
            20 => Some(600),
            30 => Some(100),
            31 => Some(200),
            _ => None,
        });
        let safe_tree = collect_tree_pids(&verified, &[10], &[]);
        assert_eq!(safe_tree, vec![20, 10]);
    }

    #[test]
    fn parse_ini_validates_system_cpu_sets_and_normalizes_eco_qos() {
        let ini = "\
probalance=0
rule=csrss.exe|idle|1|1
rule=obs64.exe|normal|1|99
rule=worker.exe|normal|1|3
";
        let parsed = ProcRulesStore::parse_ini(ini);
        assert!(parsed.get("csrss.exe").is_none());
        assert_eq!(
            parsed.get("obs64.exe"),
            Some(ProcRule {
                prio: Some(PrioClass::Normal),
                eco_qos: false,
                cpu_sets: crate::sys::cpusets::MODE_DEFAULT,
            })
        );
        assert_eq!(
            parsed.get("worker.exe"),
            Some(ProcRule {
                prio: Some(PrioClass::Idle),
                eco_qos: true,
                cpu_sets: crate::sys::cpusets::MODE_EFFICIENCY,
            })
        );
    }
}

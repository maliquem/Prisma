//! Início com o Windows por tarefa agendada, e a instalação escolhida nas boas-vindas.

use std::os::windows::process::CommandExt;
use std::process::Command;

const NO_WINDOW: u32 = 0x0800_0000;
const TASK: &str = "Prisma";
/// Tarefa sem horário: é assim que abrir pelo atalho vira administrador sem perguntar.
const TASK_OPEN: &str = "PrismaOpen";

pub fn is_enabled() -> bool {
    Command::new(crate::sys::system_tool("schtasks"))
        .args(["/Query", "/TN", TASK])
        .creation_flags(NO_WINDOW)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Precisa rodar como administrador. Devolve false quando o Windows recusa.
/// Só a versão instalada ganha a tarefa: veja `create_task`.
pub fn set_enabled(on: bool, admin: bool) -> bool {
    if on {
        return create_task(TASK, &std::env::current_exe().unwrap_or_default(), "--background", true, admin);
    }
    delete_task(TASK)
}

fn delete_task(name: &str) -> bool {
    let cmd = Command::new(crate::sys::system_tool("schtasks")).args(["/Delete", "/F", "/TN", name]).creation_flags(NO_WINDOW).output();
    cmd.map(|o| o.status.success()).unwrap_or(false)
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// O padrão do Windows para tarefas não serve aqui: não abre na bateria, fecha o programa
/// depois de 72 horas e o deixa com prioridade baixa. Só o XML troca essas três coisas.
fn task_xml(exe: &std::path::Path, args: &str, logon: bool, admin: bool) -> String {
    let user = xml_escape(&user_name());
    let trigger = if logon { format!("<LogonTrigger><UserId>{user}</UserId></LogonTrigger>") } else { String::new() };
    let level = if admin { "HighestAvailable" } else { "LeastPrivilege" };
    let command = xml_escape(&exe.display().to_string());
    let args = xml_escape(args);
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n\
<Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\r\n\
<Triggers>{trigger}</Triggers>\r\n\
<Principals><Principal id=\"Author\"><UserId>{user}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>{level}</RunLevel></Principal></Principals>\r\n\
<Settings><MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy><DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries><StopIfGoingOnBatteries>false</StopIfGoingOnBatteries><ExecutionTimeLimit>PT0S</ExecutionTimeLimit><Priority>5</Priority></Settings>\r\n\
<Actions Context=\"Author\"><Exec><Command>{command}</Command><Arguments>{args}</Arguments></Exec></Actions>\r\n\
</Task>\r\n"
    )
}

/// Conta pelo Windows, como `PC\nome`. `%USERNAME%` é texto que qualquer programa troca.
fn user_name() -> String {
    use windows::Win32::Security::Authentication::Identity::*;
    let mut buf = [0u16; 512];
    let mut len = buf.len() as u32;
    if unsafe { GetUserNameExW(NameSamCompatible, Some(windows::core::PWSTR(buf.as_mut_ptr())), &mut len) } {
        String::from_utf16_lossy(&buf[..len as usize])
    } else {
        String::new()
    }
}

/// Só para a cópia em Arquivos de Programas. Em qualquer outra pasta, um programa comum troca o
/// arquivo, ou o XML entre gravar e o Windows ler, e a tarefa passaria a abrir o que ele quiser.
/// O XML fica ao lado do programa, onde só administrador escreve.
pub fn create_task(name: &str, exe: &std::path::Path, args: &str, logon: bool, admin: bool) -> bool {
    // A versão de desenvolvimento testa tarefas comuns a partir da própria pasta.
    if !in_install_dir(exe) && !cfg!(debug_assertions) {
        return false;
    }
    let admin = admin && in_install_dir(exe);
    let file = exe.with_file_name(format!("{name}.xml"));
    let mut bytes = vec![0xff, 0xfe];
    bytes.extend(task_xml(exe, args, logon, admin).encode_utf16().flat_map(u16::to_le_bytes));
    if std::fs::write(&file, bytes).is_err() {
        return false;
    }
    let cmd = Command::new(crate::sys::system_tool("schtasks")).args(["/Create", "/F", "/TN", name, "/XML"]).arg(&file).creation_flags(NO_WINDOW).output();
    let _ = std::fs::remove_file(&file);
    cmd.map(|o| o.status.success()).unwrap_or(false)
}

/// Ajusta o nível das tarefas da versão instalada. Precisa rodar como administrador.
pub fn sync_admin(on: bool) -> bool {
    let exe = install_dir().join("prisma.exe");
    let ok = if on {
        create_task(TASK_OPEN, &exe, "", false, true)
    } else {
        delete_task(TASK_OPEN);
        true
    };
    if is_enabled() {
        return create_task(TASK, &exe, "--background", true, on) && ok;
    }
    ok
}

/// Abre a cópia de administrador. Instalado, a tarefa abre sem perguntar; portátil, a confirmação
/// do Windows é o único caminho seguro, porque qualquer programa pode trocar um arquivo fora de
/// Arquivos de Programas.
pub fn open_as_admin() -> bool {
    if is_installed() {
        let run = Command::new(crate::sys::system_tool("schtasks")).args(["/Run", "/TN", TASK_OPEN]).creation_flags(NO_WINDOW).output();
        if run.map(|o| o.status.success()).unwrap_or(false) {
            return true;
        }
    }
    run_elevated("")
}

pub fn is_elevated() -> bool {
    use windows::Win32::Foundation::*;
    use windows::Win32::Security::*;
    use windows::Win32::System::Threading::*;
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut e = TOKEN_ELEVATION::default();
        let mut len = 0;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut e as *mut _ as *mut _),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        );
        let _ = CloseHandle(token);
        ok.is_ok() && e.TokenIsElevated != 0
    }
}

/// Roda uma cópia com a confirmação do Windows. Devolve false se a pessoa recusar.
pub fn run_elevated(args: &str) -> bool {
    use windows::core::*;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let exe = std::env::current_exe().unwrap_or_default();
    let r = unsafe { ShellExecuteW(None, w!("runas"), &HSTRING::from(exe.as_os_str()), &HSTRING::from(args), None, SW_SHOWNORMAL) };
    r.0 as isize > 32
}

/// Mesma confirmação, esperando a cópia terminar. Devolve o código de saída, ou None se a pessoa recusar.
pub fn run_elevated_wait(args: &str) -> Option<u32> {
    run_file_elevated_wait(&std::env::current_exe().unwrap_or_default(), args, false)
}

/// Código de saída de um instalador: `Some(reinício pedido)` quando deu certo. 3010 e 1641 são
/// sucesso com o Windows pedindo (ou já começando) o reinício para terminar.
pub fn install_ok(code: u32) -> Option<bool> {
    match code {
        0 => Some(false),
        3010 | 1641 => Some(true),
        _ => None,
    }
}

#[test]
fn install_exit_codes() {
    assert_eq!(install_ok(0), Some(false));
    assert_eq!(install_ok(3010), Some(true));
    assert_eq!(install_ok(1641), Some(true));
    assert_eq!(install_ok(1), None);
    assert_eq!(install_ok(1603), None);
}

/// O mesmo para outro programa (o instalador do HidHide, com a janela dele à vista). Espera até 10 minutos.
pub fn run_file_elevated_wait(file: &std::path::Path, args: &str, show: bool) -> Option<u32> {
    use windows::core::*;
    use windows::Win32::Foundation::*;
    use windows::Win32::System::Threading::*;
    use windows::Win32::UI::Shell::*;
    use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOWNORMAL};
    let exe = HSTRING::from(file.as_os_str());
    let params = HSTRING::from(args);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(exe.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        nShow: if show { SW_SHOWNORMAL.0 } else { SW_HIDE.0 },
        ..Default::default()
    };
    unsafe {
        ShellExecuteExW(&mut info).ok()?;
        let mut code = 1;
        let _ = WaitForSingleObject(info.hProcess, 600_000);
        let _ = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
        Some(code)
    }
}

/// Abre uma cópia com a confirmação do Windows e fecha esta. Devolve false se a pessoa recusar.
/// A cópia nova espera esta sair: com as duas abertas, ela só avisaria a outra e sairia.
pub fn relaunch_elevated(extra: &str) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::PostQuitMessage;
    let ok = run_elevated(format!("--wait={} {extra}", std::process::id()).trim_end());
    if ok {
        unsafe { PostQuitMessage(0) };
    }
    ok
}
const IFEO: &str = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Image File Execution Options\\taskmgr.exe";

/// True quando Ctrl+Shift+Esc já abre o Prisma.
pub fn replaces_taskmgr() -> bool {
    use crate::sys::reg;
    reg::text(reg::Hive::Machine, IFEO, "Debugger").is_some_and(|v| v.to_ascii_lowercase().contains("prisma"))
}

/// Mesmo mecanismo do Process Explorer. Desligar devolve o Gerenciador de Tarefas.
pub fn set_replace_taskmgr(on: bool) -> bool {
    replace_taskmgr_with(&std::env::current_exe().unwrap_or_default(), on)
}

/// Ligar só aponta para a cópia instalada. A chave vale para todos os usuários do PC, e um arquivo
/// fora de Arquivos de Programas qualquer programa troca antes de alguém apertar o atalho.
fn replace_taskmgr_with(exe: &std::path::Path, on: bool) -> bool {
    if on && !in_install_dir(exe) {
        return false;
    }
    use crate::sys::reg;
    // Direto pela API do Windows: um reg.exe gravando Debugger nessa chave é o que antivírus
    // procuram, e a recusa vinha sem aviso nenhum.
    let done = if on {
        let run = format!("\"{}\" --taskmgr", exe.display());
        let data: Vec<u8> = run.encode_utf16().chain(std::iter::once(0)).flat_map(u16::to_le_bytes).collect();
        reg::write(reg::Hive::Machine, IFEO, "Debugger", windows::Win32::System::Registry::REG_SZ.0, &data)
    } else {
        reg::delete(reg::Hive::Machine, IFEO, "Debugger")
    };
    // Confere lendo de volta: um antivírus pode aceitar a gravação e desfazer logo depois.
    done && replaces_taskmgr() == on
}

const UNINSTALL_KEY: &str = "HKLM\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Prisma";

/// Pela pasta conhecida do Windows: com `%ProgramFiles%` trocado, uma pasta comum passaria por
/// instalada e ganharia a tarefa que abre como administrador sem perguntar.
fn install_dir() -> std::path::PathBuf {
    let base = crate::sys::known_folder(&windows::Win32::UI::Shell::FOLDERID_ProgramFiles);
    let base = if base.as_os_str().is_empty() { std::path::PathBuf::from("C:\\Program Files") } else { base };
    base.join("Prisma")
}

fn shortcut() -> std::path::PathBuf {
    crate::sys::known_folder(&windows::Win32::UI::Shell::FOLDERID_CommonPrograms).join("Prisma.lnk")
}

fn in_install_dir(exe: &std::path::Path) -> bool {
    let exe = exe.display().to_string().to_ascii_lowercase();
    exe.starts_with(&format!("{}\\", install_dir().display().to_string().to_ascii_lowercase()))
}

/// Rodando de Arquivos de Programas é a versão instalada; de qualquer outro lugar, portátil.
pub fn is_installed() -> bool {
    in_install_dir(&std::env::current_exe().unwrap_or_default())
}

fn make_shortcut(target: &str, lnk: &str) -> bool {
    use windows::core::*;
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Shell::*;
    unsafe {
        // A instalação roda antes do resto do programa, sem o COM iniciado.
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let Ok(l) = CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER) else { return false };
        let _ = l.SetPath(&HSTRING::from(target));
        let _ = l.SetDescription(w!("Prisma"));
        let Ok(f) = l.cast::<IPersistFile>() else { return false };
        f.Save(&HSTRING::from(lnk), true).is_ok()
    }
}

fn reg_add(name: &str, ty: &str, value: &str) {
    let _ = Command::new(crate::sys::system_tool("reg"))
        .args(["add", UNINSTALL_KEY, "/v", name, "/t", ty, "/d", value, "/f"])
        .creation_flags(NO_WINDOW)
        .output();
}

/// Copia a pasta inteira, com as subpastas (perfis, backups, planos...). O que falhar vai para o log.
fn copy_tree(from: &std::path::Path, to: &std::path::Path) {
    let _ = std::fs::create_dir_all(to);
    let Ok(rd) = std::fs::read_dir(from) else { return };
    for e in rd.flatten() {
        let dst = to.join(e.file_name());
        let Ok(ft) = e.file_type() else { continue };
        // Junções e atalhos ficam de fora: um que aponte para a própria pasta faria a cópia não parar.
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            copy_tree(&e.path(), &dst);
        } else if let Err(err) = std::fs::copy(e.path(), &dst) {
            crate::config::log(&format!("instalação: não copiou {} ({err})", e.path().display()));
        }
    }
}

fn append_always_admin(ini_path: &std::path::Path, admin: bool) {
    use std::io::{Read, Seek, SeekFrom, Write};
    let Ok(mut f) = std::fs::OpenOptions::new().read(true).append(true).open(ini_path) else { return };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let need_nl = if len > 0 {
        let mut last = [0u8; 1];
        f.seek(SeekFrom::Start(len - 1)).is_ok() && f.read_exact(&mut last).is_ok() && last[0] != b'\n'
    } else {
        false
    };
    let _ = f.seek(SeekFrom::End(0));
    if need_nl {
        let _ = writeln!(f, "\nalways_admin={}", admin as u8);
    } else {
        let _ = writeln!(f, "always_admin={}", admin as u8);
    }
}

/// Copia para Arquivos de Programas, registra no Windows e leva as configurações junto.
/// Lá dentro só administrador escreve, então abrir como administrador sem pedir é seguro.
pub fn install(admin: bool) -> bool {
    let dir = install_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return false;
    }
    let exe = std::env::current_exe().unwrap_or_default();
    let dest = dir.join("prisma.exe");
    if std::fs::copy(&exe, &dest).is_err() {
        return false;
    }
    let d = dest.display().to_string();
    // Sem o atalho, a pesquisa do Windows não encontra o programa.
    if !make_shortcut(&d, &shortcut().display().to_string()) {
        return false;
    }
    // Instalar já liga o início com o Windows; quem não quiser desliga em Configurações.
    create_task(TASK, &dest, "--background", true, admin);
    if admin {
        create_task(TASK_OPEN, &dest, "", false, true);
    }
    reg_add("DisplayName", "REG_SZ", "Prisma");
    reg_add("DisplayVersion", "REG_SZ", env!("CARGO_PKG_VERSION"));
    reg_add("DisplayIcon", "REG_SZ", &d);
    reg_add("InstallLocation", "REG_SZ", &dir.display().to_string());
    reg_add("UninstallString", "REG_SZ", &format!("\"{d}\" --uninstall"));
    reg_add("NoModify", "REG_DWORD", "1");
    reg_add("NoRepair", "REG_DWORD", "1");
    let size = std::fs::metadata(&dest).map(|m| m.len() / 1024).unwrap_or(0);
    reg_add("EstimatedSize", "REG_DWORD", &size.to_string());

    let portable = exe.parent().map(|p| p.join("PrismaData"));
    let target = crate::sys::known_folder(&windows::Win32::UI::Shell::FOLDERID_RoamingAppData).join("Prisma");
    if let Some(p) = portable {
        if p.is_dir() && !target.join("config.ini").exists() {
            let _ = std::fs::create_dir_all(&target);
            copy_tree(&p, &target);
        }
    }
    // Numa reinstalação a pasta já existe: a escolha de agora vale mais que a guardada.
    append_always_admin(&target.join("config.ini"), admin);
    true
}

/// As escolhas das boas-vindas, feitas de uma vez para o Windows perguntar uma vez só.
#[derive(Clone, Copy, Default)]
pub struct Plan {
    pub install: bool,
    pub admin: bool,
    pub taskmgr: bool,
    /// Esta cópia precisa dar lugar a uma de administrador.
    pub restart: bool,
}

impl Plan {
    pub fn args(&self) -> String {
        let bit = |b: bool| if b { '1' } else { '0' };
        format!("--setup={}{}{}{}:{}", bit(self.install), bit(self.admin), bit(self.taskmgr), bit(self.restart), std::process::id())
    }
}

pub const SETUP_NO_INSTALL: u32 = 1;
pub const SETUP_NO_TASKMGR: u32 = 2;

/// Roda na cópia de administrador. Quem recebe a permissão é a cópia que ela abre no fim.
pub fn setup(arg: &str) -> u32 {
    let (flags, pid) = arg.split_once(':').unwrap_or((arg, ""));
    let bit = |i: usize| flags.as_bytes().get(i) == Some(&b'1');
    let plan = Plan { install: bit(0), admin: bit(1), taskmgr: bit(2), restart: bit(3) };
    let mut exe = std::env::current_exe().unwrap_or_default();
    if plan.install {
        if !install(plan.admin) {
            return SETUP_NO_INSTALL;
        }
        exe = install_dir().join("prisma.exe");
    } else if is_installed() {
        sync_admin(plan.admin);
    }
    // Recusada a troca, o resto continua: o Prisma pega o atalho ele mesmo.
    let tm_ok = !plan.taskmgr || replace_taskmgr_with(&exe, true);
    if plan.restart {
        let _ = Command::new(&exe).arg(format!("--wait={pid}")).spawn();
    }
    if tm_ok { 0 } else { SETUP_NO_TASKMGR }
}

/// A cópia comum abre a instalada, sem a permissão de administrador. Ela espera esta fechar.
pub fn open_installed() -> bool {
    Command::new(install_dir().join("prisma.exe")).arg(format!("--wait={}", std::process::id())).spawn().is_ok()
}

/// Desfaz tudo. As configurações ficam, para uma reinstalação.
/// Desinstalar pela lista de programas do Windows: ele abre o Prisma sem administrador, e cada passo
/// falharia calado. Reabre como administrador; devolve false se o pedido foi recusado.
pub fn uninstall_as_admin() -> bool {
    run_elevated("--uninstall")
}

pub fn uninstall() {
    delete_task(TASK);
    delete_task(TASK_OPEN);
    if replaces_taskmgr() {
        set_replace_taskmgr(false);
    }
    crate::sys::autohdr::clear_all();
    crate::sys::hidhide::uninstall();
    crate::sys::eqapo::uninstall();
    let _ = crate::backup::stream::disable();
    crate::sys::shellmenu::set(false);
    crate::sys::copy::set_menu(false);
    let cfg = crate::config::Config::load();
    if cfg.pad_guide {
        crate::sys::radial::gamebar_restore(cfg.pad_gamebar_prev);
    }
    #[cfg(feature = "stream")]
    crate::stream::weblink::unregister();
    let _ = std::fs::remove_file(shortcut());
    let _ = Command::new(crate::sys::system_tool("reg")).args(["delete", UNINSTALL_KEY, "/f"]).creation_flags(NO_WINDOW).output();
    // O arquivo em uso só pode sair depois que este processo fechar.
    let line = format!("/c ping -n 3 127.0.0.1 >nul & rmdir /s /q \"{}\"", install_dir().display());
    let _ = Command::new(crate::sys::system_tool("cmd")).raw_arg(line).creation_flags(NO_WINDOW).spawn();
}

/// Depois de atualizar: a lista de programas mostra a versão nova e o atalho volta se faltar.
pub fn refresh_version(admin: bool) {
    if is_installed() {
        reg_add("DisplayVersion", "REG_SZ", env!("CARGO_PKG_VERSION"));
        // Quem veio de uma versão antiga ainda tem as tarefas no padrão do Windows.
        sync_admin(admin);
        if !shortcut().exists() {
            let exe = install_dir().join("prisma.exe").display().to_string();
            make_shortcut(&exe, &shortcut().display().to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn copy_tree_keeps_subfolders() {
        let d = std::env::temp_dir().join(format!("prisma_inst_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join(r"src\perfis\jogo")).unwrap();
        std::fs::write(d.join(r"src\config.ini"), b"a").unwrap();
        std::fs::write(d.join(r"src\perfis\jogo\p.ini"), b"b").unwrap();
        super::copy_tree(&d.join("src"), &d.join("dst"));
        assert_eq!(std::fs::read(d.join(r"dst\config.ini")).unwrap(), b"a");
        assert_eq!(std::fs::read(d.join(r"dst\perfis\jogo\p.ini")).unwrap(), b"b");
        // Uma junção de volta para a origem fica de fora (antes, recursão sem fim).
        let out = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(d.join(r"src\volta"))
            .arg(d.join("src"))
            .output()
            .unwrap();
        assert!(out.status.success());
        super::copy_tree(&d.join("src"), &d.join("dst2"));
        assert!(d.join(r"dst2\perfis\jogo\p.ini").exists());
        assert!(!d.join(r"dst2\volta").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn xml_escape_escapes_all_five_xml_entities() {
        assert_eq!(
            super::xml_escape(r#"A&B <"tag"> 'x'"#),
            "A&amp;B &lt;&quot;tag&quot;&gt; &apos;x&apos;"
        );
        assert_eq!(super::xml_escape(r"C:\Program Files\Prisma\prisma.exe"), r"C:\Program Files\Prisma\prisma.exe");
    }

    #[test]
    fn append_always_admin_preserves_line_boundary() {
        let d = std::env::temp_dir().join(format!("prisma_adm_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();

        let missing = d.join("nao_existe.ini");
        super::append_always_admin(&missing, true);
        assert!(!missing.exists());

        let empty = d.join("vazio.ini");
        std::fs::write(&empty, b"").unwrap();
        super::append_always_admin(&empty, true);
        assert_eq!(std::fs::read_to_string(&empty).unwrap(), "always_admin=1\n");

        let with_nl = d.join("com_nl.ini");
        std::fs::write(&with_nl, b"lang=1\n").unwrap();
        super::append_always_admin(&with_nl, false);
        assert_eq!(std::fs::read_to_string(&with_nl).unwrap(), "lang=1\nalways_admin=0\n");

        let no_nl = d.join("sem_nl.ini");
        std::fs::write(&no_nl, b"lang=1").unwrap();
        super::append_always_admin(&no_nl, true);
        assert_eq!(std::fs::read_to_string(&no_nl).unwrap(), "lang=1\nalways_admin=1\n");

        let _ = std::fs::remove_dir_all(&d);
    }
}

//! Shift+Del do Prisma: apaga para sempre, sem a Lixeira, em várias threads. A janela fica em
//! `src/erase.rs`, num prisma.exe à parte; aqui ficam o motor, a recusa das pastas do sistema e o histórico.
//!
//! Nada segue junção nem link: cada item é aberto pelo nome dentro da pasta mãe já aberta
//! (`NtCreateFile` com `RootDirectory` e `FILE_OPEN_REPARSE_POINT`). Uma junção é apagada como link,
//! e trocar uma pasta por junção no meio do trabalho não leva a exclusão para outro lugar.
//! Contas e grupos vão sempre por SID, e nada depende do texto do Windows: funciona em qualquer idioma.

use std::ffi::c_void;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering::{Relaxed, Release}};
use std::sync::{Arc, Condvar, Mutex};

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::*;

pub const COUNTING: u8 = 0;
pub const DELETING: u8 = 1;
pub const DONE: u8 = 2;
pub const CANCELED: u8 = 3;
/// Sem administrador, algo ficou por permissão: a janela pede a cópia de administrador.
pub const NEED_ADMIN: u8 = 4;
/// A cópia de administrador continuou o trabalho.
pub const HANDED: u8 = 5;

/// O que está sendo feito num item que o Windows negou (`State::step`).
pub const STEP_OWNER: u8 = 1;
pub const STEP_GRANT: u8 = 2;
pub const STEP_PLAN_B: u8 = 3;

/// O que a janela lê enquanto o trabalho anda.
#[derive(Default)]
pub struct State {
    pub phase: AtomicU8,
    /// Arquivos e bytes achados na contagem; `counted` quando ela termina.
    pub files: AtomicU64,
    pub bytes: AtomicU64,
    pub counted: AtomicBool,
    /// Arquivos e bytes apagados.
    pub done: AtomicU64,
    pub freed: AtomicU64,
    /// Itens marcados para apagar no próximo reinício.
    pub pending: AtomicU64,
    /// Precisou do `takeown` e do `icacls`.
    pub plan_b: AtomicBool,
    /// Passo atual num item sem permissão (`STEP_*`, 0 = nenhum) e o nome dele.
    pub step: AtomicU8,
    pub current: Mutex<String>,
    pub cancel: AtomicBool,
    /// Revisão monotônica de `errors` para a janela só clonar quando houver erro novo.
    pub error_rev: AtomicUsize,
    /// (caminho, motivo).
    pub errors: Mutex<Vec<(String, String)>>,
    /// Itens escolhidos com algo que ficou por permissão ou em uso (só sem administrador).
    pub denied: Mutex<Vec<PathBuf>>,
}

impl State {
    fn error(&self, p: &Path, why: &str) {
        self.push_error(p.display().to_string(), why.to_string());
    }

    pub fn push_error(&self, path: String, why: String) {
        self.errors.lock().unwrap_or_else(|e| e.into_inner()).push((path, why));
        self.error_rev.fetch_add(1, Release);
    }
}

// --- recusa ---

/// Pastas que o Shift+Del do Prisma nunca apaga, já em minúsculas e sem `\` no fim.
pub struct Protected {
    /// Não apaga a pasta nem nada dentro dela.
    pub inside: Vec<String>,
    /// Não apaga a pasta nem uma pasta acima dela.
    pub above: Vec<String>,
    /// A pasta dos perfis (C:\Users): nem ela nem um perfil inteiro.
    pub profiles: String,
}

fn norm(p: &Path) -> String {
    let s = p.to_string_lossy().replace('/', "\\");
    let s = if let Some(r) = s.strip_prefix(r"\\?\UNC\") { format!(r"\\{r}") } else { s.strip_prefix(r"\\?\").map_or(s.clone(), str::to_string) };
    s.trim_end_matches('\\').to_lowercase()
}

fn within(a: &str, b: &str) -> bool {
    !b.is_empty() && (a == b || a.strip_prefix(b).is_some_and(|r| r.starts_with('\\')))
}

/// As pastas do sistema pelo próprio Windows (`SHGetKnownFolderPath`), nunca pelo nome em português ou inglês.
pub fn protected() -> Protected {
    use windows::Win32::UI::Shell::*;
    let kf = |id| norm(&super::known_folder(id));
    let exe = std::env::current_exe().unwrap_or_default();
    let mut above = vec![kf(&FOLDERID_Profile), kf(&FOLDERID_ProgramFiles), kf(&FOLDERID_ProgramFilesX86), kf(&FOLDERID_ProgramData)];
    above.extend(exe.parent().map(norm));
    above.push(norm(&exe));
    // Instalado, os dados ficam no %APPDATA%: apagar o Roaming levaria a config e os históricos.
    above.push(norm(&crate::config::data_dir()));
    let mut inside = vec![kf(&FOLDERID_Windows), norm(&crate::config::data_dir())];
    inside.retain(|s| !s.is_empty());
    above.retain(|s| !s.is_empty());
    Protected { inside, above, profiles: kf(&FOLDERID_UserProfiles) }
}

/// Por que o Prisma não apaga este caminho, ou None.
pub fn refusal(p: &Path, pr: &Protected) -> Option<&'static str> {
    let s = norm(p);
    let path = Path::new(&s);
    if s.is_empty() || path.parent().is_none() || path.file_name().is_none() {
        return Some("Raiz de disco");
    }
    if pr.inside.iter().any(|w| within(&s, w)) {
        return Some("Pasta do Windows ou do Prisma");
    }
    let parent = path.parent().map(|q| q.to_string_lossy().into_owned()).unwrap_or_default();
    if within(&pr.profiles, &s) || (!pr.profiles.is_empty() && parent == pr.profiles) || pr.above.iter().any(|w| within(w, &s)) {
        return Some("Pasta do sistema");
    }
    None
}

// --- chamadas do NT ---

#[repr(C)]
struct UnicodeString {
    len: u16,
    max: u16,
    buf: *const u16,
}

#[repr(C)]
struct ObjectAttributes {
    length: u32,
    root: HANDLE,
    name: *const UnicodeString,
    attributes: u32,
    sd: *const c_void,
    qos: *const c_void,
}

#[repr(C)]
struct IoStatus {
    status: usize,
    info: usize,
}

#[link(name = "ntdll")]
extern "system" {
    fn NtCreateFile(h: *mut HANDLE, access: u32, oa: *const ObjectAttributes, io: *mut IoStatus, alloc: *const i64, attrs: u32, share: u32, disposition: u32, options: u32, ea: *const c_void, ea_len: u32) -> i32;
    fn RtlNtStatusToDosError(status: i32) -> u32;
}

const DELETE: u32 = 0x0001_0000;
const LIST: u32 = 0x0001;
const READ_ATTRS: u32 = 0x0080;
const SYNC: u32 = 0x0010_0000;
const WRITE_DAC: u32 = 0x0004_0000;
const WRITE_OWNER: u32 = 0x0008_0000;
const ERR_DENIED: u32 = 5;
const ERR_IN_USE: u32 = 32;
const ERR_LOCK_VIOLATION: u32 = 33;
const ERR_NOT_EMPTY: u32 = 145;

/// Abre `name` dentro da pasta `dir`, sem seguir link. Com os privilégios de backup ligados, a
/// intenção de backup passa por cima das permissões.
fn open_in(dir: HANDLE, name: &[u16], access: u32) -> Result<OwnedHandle, u32> {
    let us = UnicodeString { len: (name.len() * 2) as u16, max: (name.len() * 2) as u16, buf: name.as_ptr() };
    // OBJ_CASE_INSENSITIVE
    let oa = ObjectAttributes { length: std::mem::size_of::<ObjectAttributes>() as u32, root: dir, name: &us, attributes: 0x40, sd: std::ptr::null(), qos: std::ptr::null() };
    let mut io = IoStatus { status: 0, info: 0 };
    let mut h = HANDLE::default();
    // FILE_OPEN; FILE_OPEN_REPARSE_POINT | FILE_OPEN_FOR_BACKUP_INTENT | FILE_SYNCHRONOUS_IO_NONALERT
    let st = unsafe { NtCreateFile(&mut h, access | SYNC, &oa, &mut io, std::ptr::null(), 0, 7, 1, 0x0020_0000 | 0x4000 | 0x20, std::ptr::null(), 0) };
    if st < 0 {
        return Err(unsafe { RtlNtStatusToDosError(st) });
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(h.0) })
}

/// O caminho como o Windows aceita sem limite de tamanho.
fn long(p: &Path) -> Vec<u16> {
    let s = p.to_string_lossy();
    let s = if s.starts_with(r"\\?\") {
        s.into_owned()
    } else if let Some(unc) = s.strip_prefix(r"\\") {
        format!(r"\\?\UNC\{unc}")
    } else {
        format!(r"\\?\{s}")
    };
    super::wide(&s)
}

/// Abre um item escolhido pelo caminho, também sem seguir link.
fn open_path(p: &Path, access: u32) -> Result<OwnedHandle, u32> {
    let w = long(p);
    let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
    match unsafe { CreateFileW(windows::core::PCWSTR(w.as_ptr()), access | SYNC, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, None, OPEN_EXISTING, flags, None) } {
        Ok(h) => Ok(unsafe { OwnedHandle::from_raw_handle(h.0) }),
        Err(e) => Err(code(&e)),
    }
}

fn code(e: &windows::core::Error) -> u32 {
    (e.code().0 as u32) & 0xFFFF
}

fn raw(h: &OwnedHandle) -> HANDLE {
    HANDLE(h.as_raw_handle())
}

/// (atributos, marca do ponto de nova análise) pelo handle já aberto.
fn attrs(h: &OwnedHandle) -> Option<(u32, u32)> {
    let mut t = FILE_ATTRIBUTE_TAG_INFO::default();
    unsafe { GetFileInformationByHandleEx(raw(h), FileAttributeTagInfo, &mut t as *mut _ as *mut c_void, std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32) }.ok()?;
    Some((t.FileAttributes, t.ReparseTag))
}

/// Onde o handle está de verdade, com as junções do caminho resolvidas.
fn final_path(h: &OwnedHandle) -> Option<PathBuf> {
    let mut buf = vec![0u16; 32768];
    let n = unsafe { GetFinalPathNameByHandleW(raw(h), &mut buf, GETFINALPATHNAMEBYHANDLE_FLAGS(FILE_NAME_NORMALIZED.0 | VOLUME_NAME_DOS.0)) } as usize;
    (n > 0 && n < buf.len()).then(|| PathBuf::from(String::from_utf16_lossy(&buf[..n])))
}

/// Pasta para entrar. Junção e link (marca de nome substituto) não: sai só o link. As pastas do
/// OneDrive também têm marca, sem esse bit, e são pastas comuns.
fn is_dir(a: u32, tag: u32) -> bool {
    a & FILE_ATTRIBUTE_DIRECTORY.0 != 0 && (a & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0 || !surrogate(tag))
}

fn surrogate(tag: u32) -> bool {
    tag & 0x2000_0000 != 0
}

/// Junção ou link de verdade pelo caminho; sem conseguir olhar, conta como link.
fn is_link(p: &Path) -> bool {
    open_path(p, READ_ATTRS).ok().and_then(|h| attrs(&h)).is_none_or(|(a, t)| a & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 && surrogate(t))
}

/// Lista a pasta pelo handle: (nome, atributos, marca, tamanho), sem "." e "..".
fn list(h: &OwnedHandle, mut f: impl FnMut(&[u16], u32, u32, u64)) -> Result<(), u32> {
    let mut buf = vec![0u64; 8192];
    let mut class = FileFullDirectoryRestartInfo;
    loop {
        if let Err(e) = unsafe { GetFileInformationByHandleEx(raw(h), class, buf.as_mut_ptr() as *mut c_void, (buf.len() * 8) as u32) } {
            // ERROR_NO_MORE_FILES
            return if code(&e) == 18 { Ok(()) } else { Err(code(&e)) };
        }
        class = FileFullDirectoryInfo;
        let mut off = 0usize;
        loop {
            let e = unsafe { &*((buf.as_ptr() as *const u8).add(off) as *const FILE_FULL_DIR_INFO) };
            let name = unsafe { std::slice::from_raw_parts(e.FileName.as_ptr(), e.FileNameLength as usize / 2) };
            if name != [46] && name != [46, 46] {
                // Com o atributo de ponto de nova análise, o EaSize traz a marca.
                let tag = if e.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 { e.EaSize } else { 0 };
                f(name, e.FileAttributes, tag, e.EndOfFile.max(0) as u64);
            }
            if e.NextEntryOffset == 0 {
                break;
            }
            off += e.NextEntryOffset as usize;
        }
    }
}

/// Marca para apagar: some na hora do disco (POSIX), mesmo somente leitura. FAT e exFAT não têm o
/// jeito POSIX: lá o nome some quando o handle fecha.
fn unlink(h: &OwnedHandle) -> Result<(), u32> {
    let ex = FILE_DISPOSITION_INFO_EX { Flags: FILE_DISPOSITION_INFO_EX_FLAGS(FILE_DISPOSITION_FLAG_DELETE.0 | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS.0 | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE.0) };
    let Err(e) = (unsafe { SetFileInformationByHandle(raw(h), FileDispositionInfoEx, &ex as *const _ as *const c_void, 4) }) else { return Ok(()) };
    if !matches!(code(&e), 1 | 50 | 87) {
        return Err(code(&e));
    }
    // shortcut: no FAT, arquivo somente leitura dá erro; tirar o atributo pediria outro acesso.
    let d = FILE_DISPOSITION_INFO { DeleteFile: true };
    unsafe { SetFileInformationByHandle(raw(h), FileDispositionInfo, &d as *const _ as *const c_void, std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32) }.map_err(|e| code(&e))
}

// --- permissões (só administrador) ---

/// Backup, restauração e posse: abrir e apagar passa por cima das permissões de cada pasta.
pub fn enable_privileges() {
    use windows::core::w;
    use windows::Win32::Foundation::{CloseHandle, LUID};
    use windows::Win32::Security::*;
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut tok = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut tok).is_err() {
            return;
        }
        for name in [w!("SeBackupPrivilege"), w!("SeRestorePrivilege"), w!("SeTakeOwnershipPrivilege")] {
            let mut luid = LUID::default();
            if LookupPrivilegeValueW(None, name, &mut luid).is_ok() {
                let tp = TOKEN_PRIVILEGES { PrivilegeCount: 1, Privileges: [LUID_AND_ATTRIBUTES { Luid: luid, Attributes: SE_PRIVILEGE_ENABLED }] };
                let _ = AdjustTokenPrivileges(tok, false, Some(&tp), 0, None, None);
            }
        }
        let _ = CloseHandle(tok);
    }
}

/// O grupo Administradores pelo SID (S-1-5-32-544): o nome muda com o idioma do Windows.
fn admins_sid() -> [u8; 68] {
    use windows::Win32::Security::*;
    let mut sid = [0u8; 68];
    let mut n = sid.len() as u32;
    let _ = unsafe { CreateWellKnownSid(WinBuiltinAdministratorsSid, None, Some(PSID(sid.as_mut_ptr() as *mut c_void)), &mut n) };
    sid
}

/// Toma posse para os Administradores e dá controle total a eles, só neste item, pelo handle.
/// `SetKernelObjectSecurity` grava só nele: o `SetSecurityInfo` passaria a permissão herdável por
/// toda a árvore abaixo antes de apagar. Cada filho negado passa por aqui sozinho.
fn take_over(dir: HANDLE, name: &[u16], st: &State) -> bool {
    use windows::Win32::Security::*;
    let mut sid = admins_sid();
    let psid = PSID(sid.as_mut_ptr() as *mut c_void);
    let mut sd = SECURITY_DESCRIPTOR::default();
    let psd = PSECURITY_DESCRIPTOR(&mut sd as *mut _ as *mut c_void);
    st.step.store(STEP_OWNER, Relaxed);
    let Ok(h) = open_in(dir, name, WRITE_OWNER) else { return false };
    unsafe {
        if InitializeSecurityDescriptor(psd, 1).is_err() || SetSecurityDescriptorOwner(psd, Some(psid), false).is_err() || SetKernelObjectSecurity(raw(&h), OWNER_SECURITY_INFORMATION, psd).is_err() {
            return false;
        }
    }
    drop(h);
    st.step.store(STEP_GRANT, Relaxed);
    let Ok(h) = open_in(dir, name, WRITE_DAC) else { return false };
    let mut sd = SECURITY_DESCRIPTOR::default();
    let psd = PSECURITY_DESCRIPTOR(&mut sd as *mut _ as *mut c_void);
    let mut acl = [0u32; 32];
    let pacl = acl.as_mut_ptr() as *mut ACL;
    unsafe {
        InitializeSecurityDescriptor(psd, 1).is_ok()
            && InitializeAcl(pacl, 128, ACL_REVISION).is_ok()
            && AddAccessAllowedAce(pacl, ACL_REVISION, FILE_ALL_ACCESS.0, psid).is_ok()
            && SetSecurityDescriptorDacl(psd, true, Some(pacl), false).is_ok()
            && SetKernelObjectSecurity(raw(&h), DACL_SECURITY_INFORMATION, psd).is_ok()
    }
}

/// Plano B, o último recurso: os comandos do Windows, sem janela. Grupo pelo SID e sem o `/D`
/// do takeown, cuja letra muda com o idioma; o resultado se confere tentando de novo, nunca pelo texto.
pub fn plan_b_cmds(p: &Path) -> [(&'static str, Vec<String>); 2] {
    let p = p.display().to_string();
    [("takeown", vec!["/F".into(), p.clone(), "/A".into()]), ("icacls", vec![p, "/grant".into(), "*S-1-5-32-544:F".into(), "/C".into(), "/Q".into()])]
}

fn plan_b(p: &Path, st: &State) {
    use std::os::windows::process::CommandExt;
    st.step.store(STEP_PLAN_B, Relaxed);
    st.plan_b.store(true, Relaxed);
    for (tool, args) in plan_b_cmds(p) {
        let _ = std::process::Command::new(super::system_tool(tool))
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(0x0800_0000)
            .status();
    }
}

// --- o trabalho ---

struct Ctx {
    st: Arc<State>,
    delete: bool,
    admin: bool,
    items: Vec<PathBuf>,
    /// Item escolhido com algo já contado como erro ou para o reinício.
    trouble: Vec<AtomicBool>,
    pr: Protected,
}

impl Ctx {
    fn new(items: &[PathBuf], st: &Arc<State>, admin: bool, delete: bool) -> Arc<Ctx> {
        Arc::new(Ctx {
            st: st.clone(),
            delete,
            admin,
            items: items.to_vec(),
            trouble: items.iter().map(|_| AtomicBool::new(false)).collect(),
            pr: protected(),
        })
    }
}

/// Disco deste PC. Unidade de rede e `subst` não existem na sessão de administrador.
fn local(p: &Path) -> bool {
    use std::path::{Component, Prefix};
    use windows::core::PCWSTR;
    let Some(Component::Prefix(pre)) = p.components().next() else { return false };
    let (Prefix::Disk(l) | Prefix::VerbatimDisk(l)) = pre.kind() else { return false };
    let root = super::wide(&format!("{}:\\", l as char));
    // DRIVE_REMOVABLE, DRIVE_FIXED
    if !matches!(unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) }, 2 | 3) {
        return false;
    }
    // A unidade do `subst` aponta para uma pasta (\??\C:\...).
    let mut buf = [0u16; 1024];
    let n = unsafe { QueryDosDeviceW(PCWSTR(super::wide(&format!("{}:", l as char)).as_ptr()), Some(&mut buf)) } as usize;
    !String::from_utf16_lossy(&buf[..n.min(buf.len())]).starts_with(r"\??\")
}

impl Ctx {
    /// Sem administrador, o que ficou por permissão ou em uso vai para a cópia de administrador.
    fn denied(&self, top: usize) {
        if !local(&self.items[top]) {
            return;
        }
        let mut d = self.st.denied.lock().unwrap_or_else(|e| e.into_inner());
        if !d.contains(&self.items[top]) {
            d.push(self.items[top].clone());
        }
    }

    /// O que não saiu. Como administrador, `reboot` fica para o próximo reinício: arquivo, ou pasta
    /// cujo conteúdo já foi tratado. Pasta que nem abriu ou listou é erro: o que tem dentro não sairia.
    fn leftover(&self, p: &Path, err: u32, top: usize, count: bool, reboot: bool) {
        if count {
            self.trouble[top].store(true, Relaxed);
        }
        if self.admin {
            let w = long(p);
            if reboot && unsafe { MoveFileExW(windows::core::PCWSTR(w.as_ptr()), None, MOVEFILE_DELAY_UNTIL_REBOOT) }.is_ok() {
                if count {
                    self.st.pending.fetch_add(1, Relaxed);
                }
                return;
            }
        } else if matches!(err, ERR_DENIED | ERR_IN_USE | ERR_LOCK_VIOLATION) {
            self.denied(top);
        }
        if count {
            let io_e = std::io::Error::from_raw_os_error(err as i32);
            self.st.error(p, &super::copy::reason_for_path(p, &io_e));
        }
    }

    /// Abre um item dentro da pasta. Negado, como administrador: toma posse e dá permissão, e se ainda
    /// negar, o plano B; depois tenta de novo.
    fn open(&self, dir: &OwnedHandle, name: &[u16], path: &Path, access: u32) -> Result<OwnedHandle, u32> {
        let first = open_in(raw(dir), name, access);
        // Contando, nada muda no disco: as permissões só mudam depois da confirmação.
        if !self.admin || !self.delete || first.as_ref().err() != Some(&ERR_DENIED) {
            return first;
        }
        *self.st.current.lock().unwrap_or_else(|e| e.into_inner()) = path.display().to_string();
        let mut r = if take_over(raw(dir), name, &self.st) { open_in(raw(dir), name, access) } else { first };
        // O plano B vai pelo caminho em texto: só se a pasta mãe ainda está nele (ninguém trocou uma
        // pasta do caminho por junção) e o item não é link, para o takeown não sair do lugar.
        // shortcut: sobra a janela entre esta conferência e o comando; o plano B é o último recurso.
        let same = final_path(dir).is_some_and(|d| path.parent().is_some_and(|q| norm(&d) == norm(q)));
        if r.as_ref().err() == Some(&ERR_DENIED) && same && !is_link(path) {
            plan_b(path, &self.st);
            r = open_in(raw(dir), name, access);
        }
        self.st.step.store(0, Relaxed);
        r
    }
}

/// Uma pasta aberta. Quando a última referência some (tudo dentro já foi), ela mesma é apagada.
struct Node {
    h: OwnedHandle,
    /// Aberta sem o acesso de apagar (em uso como pasta atual de um programa).
    keep: bool,
    path: PathBuf,
    top: usize,
    ctx: Arc<Ctx>,
    _parent: Option<Arc<Node>>,
}

impl Drop for Node {
    fn drop(&mut self) {
        if !self.ctx.delete || self.ctx.st.cancel.load(Relaxed) {
            return;
        }
        let r = if self.keep { Err(ERR_IN_USE) } else { unlink(&self.h) };
        if let Err(e) = r {
            // Pasta que não esvaziou: o motivo já está no que ficou dentro dela.
            self.ctx.leftover(&self.path, e, self.top, e != ERR_NOT_EMPTY, true);
        }
    }
}

enum Job {
    Root(usize),
    Dir(Arc<Node>, Vec<u16>),
    Files(Arc<Node>, Vec<(Vec<u16>, u64)>),
}

#[derive(Default)]
struct Queue {
    jobs: Mutex<(Vec<Job>, usize)>,
    cv: Condvar,
}

impl Queue {
    fn push(&self, j: Job) {
        self.jobs.lock().unwrap_or_else(|e| e.into_inner()).0.push(j);
        self.cv.notify_one();
    }
}

const BATCH: usize = 64;

fn child(dir: &Node, name: &[u16]) -> PathBuf {
    dir.path.join(String::from_utf16_lossy(name))
}

/// Apaga um item que não é pasta (arquivo, link ou junção) dentro de `dir`.
fn delete_file(ctx: &Ctx, dir: &Node, name: &[u16], size: u64) {
    let path = child(dir, name);
    let r = ctx.open(&dir.h, name, &path, DELETE | READ_ATTRS).and_then(|h| unlink(&h));
    match r {
        Ok(()) => {
            ctx.st.done.fetch_add(1, Relaxed);
            ctx.st.freed.fetch_add(size, Relaxed);
        }
        Err(e) => ctx.leftover(&path, e, dir.top, true, true),
    }
}

/// Abre a pasta (já aberta em `h`) como nó e põe o que há dentro na fila.
fn enter(ctx: &Arc<Ctx>, q: &Queue, h: OwnedHandle, keep: bool, path: PathBuf, top: usize, parent: Option<Arc<Node>>) {
    let node = Arc::new(Node { h, keep, path, top, ctx: ctx.clone(), _parent: parent });
    let mut batch = Vec::new();
    let r = list(&node.h, |name, a, tag, size| {
        if is_dir(a, tag) {
            q.push(Job::Dir(node.clone(), name.to_vec()));
        } else if ctx.delete {
            batch.push((name.to_vec(), size));
            if batch.len() == BATCH {
                q.push(Job::Files(node.clone(), std::mem::take(&mut batch)));
            }
        } else {
            ctx.st.files.fetch_add(1, Relaxed);
            ctx.st.bytes.fetch_add(size, Relaxed);
        }
    });
    if !batch.is_empty() {
        q.push(Job::Files(node.clone(), batch));
    }
    if let Err(e) = r {
        if ctx.delete {
            ctx.leftover(&node.path, e, top, true, false);
        }
    }
}

/// Abre o que veio na fila: pasta vira nó, o resto é apagado como arquivo.
fn run(ctx: &Arc<Ctx>, q: &Queue, job: Job) {
    if ctx.st.cancel.load(Relaxed) {
        return;
    }
    let access = DELETE | LIST | READ_ATTRS;
    match job {
        Job::Files(dir, names) => {
            for (name, size) in names {
                if ctx.st.cancel.load(Relaxed) {
                    return;
                }
                delete_file(ctx, &dir, &name, size);
            }
        }
        Job::Dir(parent, name) => {
            let path = child(&parent, &name);
            let mut keep = false;
            let h = match ctx.open(&parent.h, &name, &path, access) {
                Err(ERR_IN_USE) => {
                    keep = true;
                    ctx.open(&parent.h, &name, &path, LIST | READ_ATTRS)
                }
                r => r,
            };
            match h {
                // Virou link ou arquivo depois de listada: apaga como arquivo, sem entrar.
                Ok(h) if !attrs(&h).is_some_and(|(a, t)| is_dir(a, t)) => {
                    drop(h);
                    if ctx.delete {
                        delete_file(ctx, &parent, &name, 0);
                    } else {
                        ctx.st.files.fetch_add(1, Relaxed);
                    }
                }
                Ok(h) => enter(ctx, q, h, keep, path, parent.top, Some(parent.clone())),
                Err(e) if ctx.delete => ctx.leftover(&path, e, parent.top, true, false),
                Err(_) => {}
            }
        }
        Job::Root(i) => root(ctx, q, i),
    }
}

/// Um item escolhido: abre pelo caminho, confere o caminho de verdade (com o handle já aberto) e segue.
fn root(ctx: &Arc<Ctx>, q: &Queue, i: usize) {
    let p = ctx.items[i].clone();
    let mut keep = false;
    let h = match open_path(&p, DELETE | LIST | READ_ATTRS) {
        Err(ERR_IN_USE) => {
            keep = true;
            open_path(&p, LIST | READ_ATTRS)
        }
        r => r,
    };
    let h = match h {
        Ok(h) => h,
        // Já não existe (a cópia de administrador recebe também o que a outra já apagou).
        Err(2 | 3) => return,
        Err(e) => {
            if ctx.delete {
                ctx.leftover(&p, e, i, true, !p.is_dir());
            }
            return;
        }
    };
    // O caminho final, pelo handle: unidade de `subst`, pasta mapeada e junção no caminho já resolvidas.
    let real = final_path(&h).unwrap_or_else(|| p.clone());
    if let Some(why) = refusal(&real, &ctx.pr).or_else(|| refusal(&p, &ctx.pr)) {
        if ctx.delete {
            ctx.trouble[i].store(true, Relaxed);
            ctx.st.error(&p, why);
        }
        return;
    }
    match attrs(&h) {
        Some((a, t)) if is_dir(a, t) => enter(ctx, q, h, keep, p, i, None),
        _ if !ctx.delete => {
            ctx.st.files.fetch_add(1, Relaxed);
            ctx.st.bytes.fetch_add(std::fs::symlink_metadata(&p).map_or(0, |m| m.len()), Relaxed);
        }
        _ => {
            let size = std::fs::symlink_metadata(&p).map_or(0, |m| m.len());
            match if keep { Err(ERR_IN_USE) } else { unlink(&h) } {
                Ok(()) => {
                    ctx.st.done.fetch_add(1, Relaxed);
                    ctx.st.freed.fetch_add(size, Relaxed);
                }
                Err(e) => {
                    drop(h);
                    ctx.leftover(&p, e, i, true, true);
                }
            }
        }
    }
}

/// Vários threads pegando da mesma fila; acaba quando a fila esvazia e ninguém mais trabalha.
fn walk(ctx: &Arc<Ctx>) {
    let q = Queue::default();
    for i in 0..ctx.items.len() {
        q.push(Job::Root(i));
    }
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(2, 8);
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| loop {
                let job = {
                    let mut g = q.jobs.lock().unwrap_or_else(|e| e.into_inner());
                    loop {
                        if let Some(j) = g.0.pop() {
                            g.1 += 1;
                            break j;
                        }
                        if g.1 == 0 {
                            q.cv.notify_all();
                            return;
                        }
                        g = q.cv.wait(g).unwrap_or_else(|e| e.into_inner());
                    }
                };
                // O nó solto aqui pode apagar a pasta dele (e as de cima): antes de dizer que terminou.
                run(ctx, &q, job);
                let mut g = q.jobs.lock().unwrap_or_else(|e| e.into_inner());
                g.1 -= 1;
                if g.1 == 0 && g.0.is_empty() {
                    q.cv.notify_all();
                }
            });
        }
    });
}

/// Conta arquivos e bytes, sem apagar nada (a janela mostra enquanto pergunta).
pub fn count(items: &[PathBuf], st: &Arc<State>, admin: bool) {
    walk(&Ctx::new(items, st, admin, false));
    // Parada no meio, a contagem não serve como total.
    st.counted.store(!st.cancel.load(Relaxed), Relaxed);
}

/// Apaga tudo. Como administrador (`admin`, com `enable_privileges` antes), toma posse do que negar
/// e marca o que está em uso para o próximo reinício.
pub fn erase(items: &[PathBuf], st: &Arc<State>, admin: bool) {
    st.phase.store(DELETING, Relaxed);
    let ctx = Ctx::new(items, st, admin, true);
    walk(&ctx);
    // Pasta que ainda está lá sem nenhum erro contado: alguém pôs um arquivo nela enquanto apagava.
    if !st.cancel.load(Relaxed) {
        for (p, t) in items.iter().zip(&ctx.trouble) {
            if !t.load(Relaxed) && std::fs::symlink_metadata(p).is_ok() {
                st.error(p, "Não saiu tudo");
            }
        }
    }
    let phase = if st.cancel.load(Relaxed) {
        CANCELED
    } else if !admin && !st.denied.lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
        NEED_ADMIN
    } else {
        DONE
    };
    st.phase.store(phase, Relaxed);
}

// --- pedido para a cópia de administrador ---

const MAX_ADMIN_FILE: u64 = 16 * 1024 * 1024;
static ADMIN_SEQ: AtomicU64 = AtomicU64::new(1);

fn valid_item_path(p: &Path) -> bool {
    let s = p.to_string_lossy();
    p.is_absolute()
        && !p.components().any(|c| matches!(c, std::path::Component::ParentDir))
        && !s.chars().any(|c| matches!(c, '"' | '<' | '>' | '*' | '?') || (c as u32) < 32)
}

/// Grava o pedido da cópia de administrador em arquivo UTF-8 único na pasta `dir` (sem limite
/// de 32 KB da linha de comando): linha 1 `<apagados>,<bytes>`, depois um caminho absoluto por linha.
pub fn write_admin_file_in(dir: &Path, done: u64, freed: u64, items: &[PathBuf]) -> std::io::Result<PathBuf> {
    use std::io::Write;
    if items.is_empty() || !items.iter().all(|p| valid_item_path(p)) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "lista inválida"));
    }
    std::fs::create_dir_all(dir)?;
    let mut body = format!("{done},{freed}\n");
    for p in items {
        body.push_str(&p.to_string_lossy());
        body.push('\n');
    }
    for _ in 0..32 {
        let seq = ADMIN_SEQ.fetch_add(1, Relaxed);
        let path = dir.join(format!("prisma_erase_admin_{}_{seq}.txt", std::process::id()));
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut f) => {
                f.write_all(body.as_bytes())?;
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "nome temporário ocupado"))
}

pub fn write_admin_file(done: u64, freed: u64, items: &[PathBuf]) -> std::io::Result<PathBuf> {
    write_admin_file_in(&std::env::temp_dir(), done, freed, items)
}

pub fn admin_file_arg(path: &Path) -> String {
    format!("--erase-admin-file=\"{}\"", path.display())
}

/// Lê e apaga o arquivo temporário criado para a cópia elevada, validando contra path traversal e reparse points.
pub fn read_admin_file_in(allowed_dir: &Path, raw: &str) -> Option<(u64, u64, Vec<PathBuf>)> {
    use std::io::Read;
    let raw = raw.trim().trim_matches('"');
    if raw.is_empty() || raw.starts_with("\\\\") || raw.chars().any(|c| matches!(c, '"' | '<' | '>' | '*' | '?') || (c as u32) < 32) {
        return None;
    }
    let p = Path::new(raw);
    if !p.is_absolute() || p.components().any(|c| matches!(c, std::path::Component::ParentDir | std::path::Component::CurDir)) {
        return None;
    }
    let parent = p.parent()?;
    if norm(parent) != norm(allowed_dir) {
        return None;
    }
    // Abre o próprio arquivo sem seguir reparse point/junção e confere pelo handle que o pai real bate com `allowed_dir`.
    let h = open_path(p, FILE_GENERIC_READ.0).ok()?;
    let (a, _) = attrs(&h)?;
    if a & (FILE_ATTRIBUTE_DIRECTORY.0 | FILE_ATTRIBUTE_REPARSE_POINT.0) != 0 {
        return None;
    }
    let real = final_path(&h)?;
    let allowed_real = std::fs::canonicalize(allowed_dir).unwrap_or_else(|_| allowed_dir.to_path_buf());
    let real_parent = real.parent()?;
    if norm(real_parent) != norm(&allowed_real) {
        return None;
    }
    let mut file = std::fs::File::from(h);
    let len = file.metadata().ok()?.len();
    if len == 0 || len > MAX_ADMIN_FILE {
        drop(file);
        let _ = std::fs::remove_file(p);
        return None;
    }
    let mut bytes = Vec::with_capacity(len as usize);
    let read_res = file.read_to_end(&mut bytes);
    drop(file);
    let _ = std::fs::remove_file(p);
    read_res.ok()?;
    let text = String::from_utf8(bytes).ok()?;
    let mut lines = text.lines();
    let (done, freed) = lines.next()?.split_once(',')?;
    let items: Vec<PathBuf> = lines.map(str::trim).filter(|l| !l.is_empty()).map(PathBuf::from).collect();
    if items.is_empty() || !items.iter().all(|item| valid_item_path(item)) {
        return None;
    }
    Some((done.parse().ok()?, freed.parse().ok()?, items))
}

/// shortcut: usa `%TEMP%` do processo atual (mesmo usuário no UAC split-token), pode recusar se elevar com outra conta admin.
pub fn read_admin_file(raw: &str) -> Option<(u64, u64, Vec<PathBuf>)> {
    read_admin_file_in(&std::env::temp_dir(), raw)
}

// --- histórico ---

const KEEP: usize = 500;

/// Uma exclusão, só para a página Cópias mostrar.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Erased {
    pub at: i64,
    pub files: u64,
    pub bytes: u64,
    pub pending: u64,
    pub errors: u32,
    pub plan_b: bool,
    pub items: Vec<String>,
}

impl Erased {
    pub fn line(&self) -> String {
        let items: Vec<String> = self.items.iter().map(|s| s.replace(['\t', '\n', '\r', '|'], " ")).collect();
        format!("{}\t{}\t{}\t{}\t{}\t{}\t{}", self.at, self.files, self.bytes, self.pending, self.errors, self.plan_b as u8, items.join("|"))
    }

    pub fn parse(line: &str) -> Option<Erased> {
        let [at, files, bytes, pending, errors, plan_b, items] = line.split('\t').collect::<Vec<_>>()[..] else { return None };
        Some(Erased {
            at: at.parse().ok()?,
            files: files.parse().ok()?,
            bytes: bytes.parse().ok()?,
            pending: pending.parse().ok()?,
            errors: errors.parse().ok()?,
            plan_b: plan_b == "1",
            items: items.split('|').filter(|s| !s.is_empty()).map(String::from).collect(),
        })
    }
}

pub fn history_path() -> PathBuf {
    crate::config::data_dir().join("exclusoes_historico.txt")
}

/// Abre o histórico só para esta cópia: duas exclusões que terminam juntas esperam a vez, e
/// nenhuma linha se perde (nem no corte das mais velhas).
fn locked(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    for _ in 0..250 {
        match std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).share_mode(0).open(path) {
            Err(e) if e.raw_os_error() == Some(ERR_IN_USE as i32) => std::thread::sleep(std::time::Duration::from_millis(20)),
            r => return r,
        }
    }
    Err(std::io::Error::from_raw_os_error(ERR_IN_USE as i32))
}

pub fn append(path: &Path, r: &Erased) -> std::io::Result<()> {
    append_line(path, &r.line(), KEEP)
}

/// Acrescenta uma linha a um histórico com o arquivo trancado (`locked`); passou de `keep + 100`
/// linhas, fica com as `keep` mais novas. Usado também pelo histórico das Cópias.
pub(crate) fn append_line(path: &Path, line: &str, keep: usize) -> std::io::Result<()> {
    use std::io::{Read, Seek, SeekFrom, Write};
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let mut f = locked(path)?;
    let mut bytes = Vec::new();
    f.read_to_end(&mut bytes)?;
    let mut text = String::from_utf8_lossy(&bytes).into_owned();
    text.push_str(line);
    text.push('\n');
    let n = text.lines().count();
    if n > keep + 100 {
        text = text.lines().skip(n - keep).map(|l| format!("{l}\n")).collect();
        // Grava antes de cortar o fim: uma falha no meio deixa linhas repetidas, não um arquivo vazio.
        f.seek(SeekFrom::Start(0))?;
        f.write_all(text.as_bytes())?;
        f.set_len(text.len() as u64)
    } else {
        f.write_all(format!("{line}\n").as_bytes())
    }
}

/// Da mais nova para a mais velha; None enquanto outra cópia grava (a página tenta de novo).
pub fn load(path: &Path) -> Option<Vec<Erased>> {
    let text = match std::fs::read(path) {
        Ok(t) => String::from_utf8_lossy(&t).into_owned(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(_) => return None,
    };
    let mut v: Vec<Erased> = text.lines().filter_map(Erased::parse).collect();
    v.reverse();
    Some(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pasta de teste no %TEMP%, nunca no disco F:.
    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("prisma_apagar_{name}_{}", std::process::id()));
        assert!(!d.to_string_lossy().to_uppercase().starts_with("F:"), "teste no disco F:");
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn run(items: &[PathBuf]) -> Arc<State> {
        let st = Arc::new(State::default());
        count(items, &st, false);
        erase(items, &st, false);
        st
    }

    #[test]
    fn apaga_arvore_grande() {
        let d = scratch("arvore");
        let top = d.join("muitos");
        for i in 0..40 {
            let sub = top.join(format!("p{i}")).join("dentro");
            std::fs::create_dir_all(&sub).unwrap();
            for j in 0..30 {
                std::fs::write(sub.join(format!("{j}.txt")), b"x").unwrap();
            }
        }
        let ro = top.join("somente_leitura.txt");
        std::fs::write(&ro, b"abc").unwrap();
        let mut perm = std::fs::metadata(&ro).unwrap().permissions();
        perm.set_readonly(true);
        std::fs::set_permissions(&ro, perm).unwrap();
        let st = Arc::new(State::default());
        count(std::slice::from_ref(&top), &st, false);
        assert_eq!(st.files.load(Relaxed), 40 * 30 + 1);
        assert_eq!(st.bytes.load(Relaxed), 40 * 30 + 3);
        erase(std::slice::from_ref(&top), &st, false);
        assert!(st.errors.lock().unwrap().is_empty(), "{:?}", st.errors.lock().unwrap());
        assert_eq!(st.done.load(Relaxed), 40 * 30 + 1);
        assert_eq!(st.phase.load(Relaxed), DONE);
        assert!(!top.exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn juncao_apaga_o_link_e_nao_o_alvo() {
        let d = scratch("juncao");
        let alvo = d.join("alvo");
        std::fs::create_dir_all(alvo.join("sub")).unwrap();
        std::fs::write(alvo.join("precisa_sobrar.txt"), b"fica").unwrap();
        std::fs::write(alvo.join("sub\\tambem.txt"), b"fica").unwrap();
        let top = d.join("apagar");
        std::fs::create_dir_all(&top).unwrap();
        std::fs::write(top.join("a.txt"), b"vai").unwrap();
        let link = top.join("link");
        let ok = std::process::Command::new(crate::sys::system_tool("cmd")).args(["/c", "mklink", "/J"]).arg(&link).arg(&alvo).stdout(std::process::Stdio::null()).status().unwrap().success();
        assert!(ok, "mklink /J falhou");
        // A junção solta, escolhida ela mesma, e a pasta com uma junção dentro.
        let solta = d.join("solta");
        assert!(std::process::Command::new(crate::sys::system_tool("cmd")).args(["/c", "mklink", "/J"]).arg(&solta).arg(&alvo).stdout(std::process::Stdio::null()).status().unwrap().success());
        let st = run(&[top.clone(), solta.clone()]);
        assert!(st.errors.lock().unwrap().is_empty(), "{:?}", st.errors.lock().unwrap());
        assert!(!top.exists() && std::fs::symlink_metadata(&solta).is_err());
        assert_eq!(std::fs::read(alvo.join("precisa_sobrar.txt")).unwrap(), b"fica");
        assert!(alvo.join("sub\\tambem.txt").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn arquivo_em_uso_fica_e_o_resto_sai() {
        use std::os::windows::fs::OpenOptionsExt;
        let d = scratch("em_uso");
        let top = d.join("pasta");
        std::fs::create_dir_all(top.join("sub")).unwrap();
        std::fs::write(top.join("sub\\livre.txt"), b"x").unwrap();
        let busy = top.join("travado.txt");
        std::fs::write(&busy, b"x").unwrap();
        // Aberto sem deixar apagar, como um programa com o arquivo aberto.
        let lock = std::fs::OpenOptions::new().read(true).share_mode(1).open(&busy).unwrap();
        let st = run(std::slice::from_ref(&top));
        assert!(!top.join("sub").exists());
        assert!(busy.exists());
        let errs = st.errors.lock().unwrap().clone();
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert_eq!(errs[0].1, "Em uso por outro programa");
        assert_eq!(st.error_rev.load(std::sync::atomic::Ordering::Acquire), 1);
        // Sem administrador, o que ficou vai para a cópia de administrador.
        assert_eq!(st.phase.load(Relaxed), NEED_ADMIN);
        assert_eq!(*st.denied.lock().unwrap(), vec![top.clone()]);
        drop(lock);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn arquivo_solto_e_cancelar() {
        let d = scratch("solto");
        let f = d.join("um.bin");
        std::fs::write(&f, vec![1u8; 5000]).unwrap();
        let st = run(std::slice::from_ref(&f));
        assert!(!f.exists());
        assert_eq!((st.done.load(Relaxed), st.freed.load(Relaxed)), (1, 5000));
        // Cancelado antes de começar: nada sai.
        let g = d.join("fica.txt");
        std::fs::write(&g, b"x").unwrap();
        let st = Arc::new(State::default());
        st.cancel.store(true, Relaxed);
        erase(std::slice::from_ref(&g), &st, false);
        assert!(g.exists());
        assert_eq!(st.phase.load(Relaxed), CANCELED);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn recusa_pastas_do_sistema() {
        let pr = Protected {
            inside: vec![r"c:\windows".into(), r"d:\prisma\prismadata".into()],
            above: vec![r"c:\users\ana\appdata\roaming\prisma".into(), r"c:\users\ana".into(), r"c:\program files".into(), r"c:\program files (x86)".into(), r"c:\programdata".into(), r"d:\prisma".into(), r"d:\prisma\prisma.exe".into()],
            profiles: r"c:\users".into(),
        };
        let no = |s: &str| refusal(Path::new(s), &pr);
        for bad in [
            r"C:\",
            r"C:",
            r"D:\",
            r"\\servidor\pasta",
            r"\\?\C:\",
            r"C:\Windows",
            r"c:\WINDOWS\System32",
            r"\\?\C:\Windows\WinSxS\x",
            r"C:\Users",
            r"C:\Users\Ana",
            r"C:\Users\Public",
            r"C:\Users\Outra\",
            r"C:\Program Files",
            r"C:\Program Files (x86)\",
            r"C:\ProgramData",
            r"D:\Prisma",
            r"D:\Prisma\prisma.exe",
            r"D:\Prisma\PrismaData\config.txt",
            r"C:\Users\Ana\AppData\Roaming",
            r"C:\Users\Ana\AppData",
        ] {
            assert!(no(bad).is_some(), "devia recusar {bad}");
        }
        for ok in [r"C:\Windows.old", r"C:\Program Files\WindowsApps\App_1.0", r"C:\ProgramData\Lixo", r"C:\Users\Ana\Downloads\x", r"D:\Prisma\outro", r"D:\Prismas", r"\\servidor\pasta\x", r"E:\Jogos"] {
            assert_eq!(no(ok), None, "não devia recusar {ok}");
        }
        // As pastas de verdade deste PC também.
        let real = protected();
        assert!(real.above.contains(&norm(&crate::config::data_dir())));
        assert!(refusal(&crate::sys::known_folder(&windows::Win32::UI::Shell::FOLDERID_Windows), &real).is_some());
        assert!(refusal(&crate::sys::known_folder(&windows::Win32::UI::Shell::FOLDERID_Profile), &real).is_some());
        assert_eq!(refusal(&std::env::temp_dir().join("x"), &real), None);
    }

    #[test]
    fn onedrive_e_pasta_e_juncao_e_link() {
        let dir = FILE_ATTRIBUTE_DIRECTORY.0 | FILE_ATTRIBUTE_REPARSE_POINT.0;
        // IO_REPARSE_TAG_CLOUD_6 (OneDrive) e IO_REPARSE_TAG_MOUNT_POINT (junção), IO_REPARSE_TAG_SYMLINK.
        assert!(is_dir(dir, 0x9000_601A));
        assert!(!is_dir(dir, 0xA000_0003));
        assert!(!is_dir(dir, 0xA000_000C));
        assert!(is_dir(FILE_ATTRIBUTE_DIRECTORY.0, 0));
        assert!(!is_dir(FILE_ATTRIBUTE_ARCHIVE.0, 0));
        // Só disco deste PC vai para a cópia de administrador.
        assert!(local(&std::env::temp_dir()));
        assert!(!local(Path::new(r"\\servidor\pasta\x")));
    }

    #[test]
    fn plano_b_nao_depende_do_idioma() {
        for (tool, args) in plan_b_cmds(Path::new(r"C:\Windows.old\x")) {
            assert!(matches!(tool, "takeown" | "icacls"));
            let line = args.join(" ").to_lowercase();
            assert!(!line.contains("/d"), "{line}");
            assert!(!line.contains("administrators") && !line.contains("administradores"), "{line}");
            assert!(!line.contains("/r") && !line.contains("/t"), "não passa por junções: {line}");
        }
        assert!(plan_b_cmds(Path::new("x"))[1].1.contains(&"*S-1-5-32-544:F".to_string()));
    }

    #[test]
    fn pedido_de_administrador() {
        let d = scratch("admin_file");
        let items: Vec<PathBuf> = (0..600).map(|i| PathBuf::from(format!(r"D:\Jogos\PastaMuitoLongaParaPassarDe32KB\Subpasta_{i:04}\arquivo_{i:04}.bin"))).collect();
        let total_chars: usize = items.iter().map(|p| p.to_string_lossy().len() + 1).sum();
        assert!(total_chars > 32_000, "deve passar de 32 KB: {total_chars}");

        let path = write_admin_file_in(&d, 12, 3400, &items).unwrap();
        let arg = admin_file_arg(&path);
        assert!(arg.len() < 512, "linha de comando continua curta: {}", arg.len());
        let v = arg.strip_prefix("--erase-admin-file=").unwrap();
        assert_eq!(read_admin_file_in(&d, v), Some((12, 3400, items.clone())));
        assert!(!path.exists(), "cópia elevada deve apagar o arquivo logo após ler");

        // Rejeita path traversal, caminhos fora de allowed_dir e conteúdo inválido.
        assert!(write_admin_file_in(&d, 0, 0, &[PathBuf::from(r"C:\ok\..\ruim")]).is_err());
        let traversal = d.join("sub").join("..").join("fora.txt");
        std::fs::create_dir_all(d.join("sub")).unwrap();
        std::fs::write(&traversal, "1,2\nC:\\a\n").unwrap();
        assert!(read_admin_file_in(&d, &traversal.to_string_lossy()).is_none());
        let bad_content = d.join("bad.txt");
        std::fs::write(&bad_content, "1,2\nC:\\a\\..\\b\n").unwrap();
        assert!(read_admin_file_in(&d, &bad_content.to_string_lossy()).is_none());

        // Rejeita junção (reparse point) redirecionando para fora de allowed_dir.
        let outside = d.join("outside");
        let link = d.join("linkdir");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), "1,2\nC:\\ok\n").unwrap();
        let ok = std::process::Command::new(crate::sys::system_tool("cmd")).args(["/c", "mklink", "/J"]).arg(&link).arg(&outside).stdout(std::process::Stdio::null()).status().unwrap().success();
        assert!(ok, "mklink /J falhou");
        assert!(read_admin_file_in(&d, &link.join("secret.txt").to_string_lossy()).is_none());
        assert!(outside.join("secret.txt").exists(), "não deve apagar arquivo fora da pasta");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn historico_nao_perde_linha() {
        let d = scratch("historico");
        let path = d.join("exclusoes.txt");
        let rec = |i: i64| Erased { at: i, files: 3, bytes: 99, pending: (i % 2) as u64, errors: 0, plan_b: i == 5, items: vec![format!("C:\\pasta {i}"), "D:\\b|c".into()] };
        std::thread::scope(|s| {
            for t in 0..4 {
                let path = &path;
                s.spawn(move || {
                    for i in 0..40 {
                        append(path, &rec(t * 1000 + i)).unwrap();
                    }
                });
            }
        });
        assert_eq!(load(&path).unwrap().len(), 160);
        // Passou de 600 linhas: ficam as 500 mais novas, nenhuma truncada.
        let old: String = (0..700).map(|i| format!("{}\n", rec(i).line())).collect();
        std::fs::write(&path, old).unwrap();
        append(&path, &rec(9999)).unwrap();
        let all = load(&path).unwrap();
        assert_eq!(all.len(), KEEP);
        assert_eq!(all[0].at, 9999);
        assert_eq!(all[KEEP - 1].at, 201);
        assert_eq!(Erased::parse(&rec(5).line()), Some(Erased { items: vec!["C:\\pasta 5".into(), "D:\\b c".into()], ..rec(5) }));
        let _ = std::fs::remove_dir_all(&d);
    }
}

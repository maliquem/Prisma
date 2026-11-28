//! Protótipo do estudo de streaming por cfapi (docs/estudo-streaming-cfapi.md).
//! O "remoto" é uma pasta local; FETCH_DATA copia os bytes dela.
//!
//! cfapi-proto reg <raiz> <remoto> [--cf]   registra (WinRT; --cf = CfRegisterSyncRoot) e cria placeholders
//! cfapi-proto serve <raiz> <remoto>        conecta e atende FETCH_DATA até existir <raiz>.stop
//! cfapi-proto unreg <raiz>                 desregistra (WinRT e Cf)
//! cfapi-proto list                         sync roots do usuário
//! PROTO_CONTA=<conta> muda a última parte do id (várias raízes WinRT ao mesmo tempo)
//! cfapi-proto pin|free|free2 <arquivo>     pin + hidratar / unpin + desidratar (CfDehydratePlaceholder;
//!                                        free2 = CfUpdatePlaceholder)
//!                                        (também como linhas "cmd caminho" em <raiz>.cmd, rodadas pelo serve)

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::os::windows::fs::MetadataExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows::Storage::Provider::*;
use windows::Storage::StorageFolder;
use windows::Win32::Foundation::{HANDLE, NTSTATUS};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
use windows::Win32::Storage::CloudFilters::*;
use windows::Win32::Storage::FileSystem::FILE_BASIC_INFO;
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

type Res<T = ()> = windows::core::Result<T>;

static REMOTE: OnceLock<PathBuf> = OnceLock::new();
const CHUNK: usize = 4 << 20;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let arg = |i: usize| a.get(i).map(String::as_str).unwrap_or_else(|| panic!("faltou argumento {i}"));
    let r = match arg(0) {
        "reg" => reg(Path::new(arg(1)), Path::new(arg(2)), a.iter().any(|s| s == "--cf")),
        "serve" => serve(Path::new(arg(1)), Path::new(arg(2))),
        "unreg" => unreg(Path::new(arg(1))),
        "list" => list(),
        c => file_cmd(c, arg(1)),
    };
    match r {
        Ok(()) => println!("ok"),
        Err(e) => {
            println!("erro {:#010x}: {}", e.code().0, e.message());
            std::process::exit(1);
        }
    }
}

/// Comandos sobre um arquivo; o `serve` também os aceita por <raiz>.cmd (o provedor é quem pode desidratar).
fn file_cmd(cmd: &str, path: &str) -> Res {
    match cmd {
        "pin" => with_handle(path, |h| unsafe {
            CfSetPinState(h, CF_PIN_STATE_PINNED, CF_SET_PIN_FLAG_NONE, None)?;
            println!("pin ok");
            CfHydratePlaceholder(h, 0, -1, CF_HYDRATE_FLAG_NONE, None)
        }),
        "free" => with_handle(path, |h| unsafe {
            CfSetPinState(h, CF_PIN_STATE_UNPINNED, CF_SET_PIN_FLAG_NONE, None)?;
            println!("pin ok");
            CfDehydratePlaceholder(h, 0, -1, CF_DEHYDRATE_FLAG_NONE, None)
        }),
        "free2" => with_handle(path, |h| unsafe {
            CfSetPinState(h, CF_PIN_STATE_UNPINNED, CF_SET_PIN_FLAG_NONE, None)?;
            println!("pin ok");
            CfUpdatePlaceholder(h, None, None, 0, None, CF_UPDATE_FLAG_DEHYDRATE | CF_UPDATE_FLAG_MARK_IN_SYNC, None, None)
        }),
        c => panic!("comando desconhecido: {c}"),
    }
}

fn sync_root_id() -> Res<HSTRING> {
    // Formato pedido pela documentação: provedor!SID!conta.
    unsafe {
        let mut tok = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok)?;
        let mut buf = vec![0u8; 256];
        let mut len = 0;
        GetTokenInformation(tok, TokenUser, Some(buf.as_mut_ptr().cast()), buf.len() as u32, &mut len)?;
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut s = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut s)?; // shortcut: vaza a string do LocalAlloc, protótipo
        let conta = std::env::var("PROTO_CONTA").unwrap_or("teste".into());
        Ok(HSTRING::from(format!("PrismaProto!{}!{conta}", s.to_string()?)))
    }
}

fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    s.encode_wide().chain([0]).collect()
}

fn reg(root: &Path, remote: &Path, cf: bool) -> Res {
    std::fs::create_dir_all(root).unwrap();
    let rootw = wide(root.as_os_str());
    if cf {
        let reg = CF_SYNC_REGISTRATION {
            StructSize: size_of::<CF_SYNC_REGISTRATION>() as u32,
            ProviderName: windows::core::w!("PrismaProto"),
            ProviderVersion: windows::core::w!("1.0"),
            ProviderId: windows::core::GUID::from_u128(0x5b1e3c7a_2f4d_4c55_9a10_7d2e8c4b9f01),
            ..Default::default()
        };
        let pol = CF_SYNC_POLICIES {
            StructSize: size_of::<CF_SYNC_POLICIES>() as u32,
            Hydration: CF_HYDRATION_POLICY { Primary: CF_HYDRATION_POLICY_FULL, ..Default::default() },
            Population: CF_POPULATION_POLICY { Primary: CF_POPULATION_POLICY_ALWAYS_FULL, ..Default::default() },
            ..Default::default()
        };
        unsafe { CfRegisterSyncRoot(PCWSTR(rootw.as_ptr()), &reg, &pol, CF_REGISTER_FLAG_NONE)? };
    } else {
        let info = StorageProviderSyncRootInfo::new()?;
        info.SetId(&sync_root_id()?)?;
        info.SetPath(&StorageFolder::GetFolderFromPathAsync(&HSTRING::from(root.as_os_str()))?.join()?)?;
        info.SetDisplayNameResource(&HSTRING::from("Prisma Proto"))?;
        info.SetIconResource(&HSTRING::from("%SystemRoot%\\system32\\imageres.dll,-1043"))?;
        info.SetHydrationPolicy(StorageProviderHydrationPolicy::Full)?;
        info.SetHydrationPolicyModifier(StorageProviderHydrationPolicyModifier::None)?;
        info.SetPopulationPolicy(StorageProviderPopulationPolicy::AlwaysFull)?;
        info.SetInSyncPolicy(StorageProviderInSyncPolicy::Default)?;
        info.SetHardlinkPolicy(StorageProviderHardlinkPolicy::None)?;
        info.SetVersion(&HSTRING::from("1.0"))?;
        info.SetAllowPinning(true)?;
        StorageProviderSyncRootManager::Register(&info)?;
    }
    // shortcut: só arquivos do primeiro nível do remoto; subpastas ficam para o app.
    let files: Vec<_> = std::fs::read_dir(remote)
        .unwrap()
        .flatten()
        // Nunca sobrescrever o que já está na raiz (SUPERSEDE trocaria arquivo local por placeholder vazio).
        .filter(|e| !root.join(e.file_name()).exists())
        .filter_map(|e| Some((wide(&e.file_name()), e.metadata().ok().filter(|m| m.is_file())?)))
        .collect();
    let mut infos = Vec::new();
    for (n, md) in &files {
        infos.push(CF_PLACEHOLDER_CREATE_INFO {
            RelativeFileName: PCWSTR(n.as_ptr()),
            FsMetadata: CF_FS_METADATA {
                BasicInfo: FILE_BASIC_INFO {
                    CreationTime: md.creation_time() as i64,
                    LastAccessTime: md.last_access_time() as i64,
                    LastWriteTime: md.last_write_time() as i64,
                    ChangeTime: md.last_write_time() as i64,
                    FileAttributes: md.file_attributes(),
                },
                FileSize: md.len() as i64,
            },
            // Identidade = nome (sem o nul); o FETCH_DATA usa para achar o remoto.
            FileIdentity: n.as_ptr().cast(),
            FileIdentityLength: ((n.len() - 1) * 2) as u32,
            Flags: CF_PLACEHOLDER_CREATE_FLAG_MARK_IN_SYNC,
            ..Default::default()
        });
    }
    let mut done = 0;
    unsafe { CfCreatePlaceholders(PCWSTR(rootw.as_ptr()), &mut infos, CF_CREATE_FLAG_NONE, Some(&mut done))? };
    println!("placeholders: {done}");
    Ok(())
}

fn serve(root: &Path, remote: &Path) -> Res {
    REMOTE.set(remote.to_path_buf()).unwrap();
    let table = [
        CF_CALLBACK_REGISTRATION { Type: CF_CALLBACK_TYPE_FETCH_DATA, Callback: Some(on_fetch) },
        CF_CALLBACK_REGISTRATION { Type: CF_CALLBACK_TYPE_NOTIFY_DEHYDRATE, Callback: Some(on_dehydrate) },
        CF_CALLBACK_REGISTRATION { Type: CF_CALLBACK_TYPE_NONE, Callback: None },
    ];
    let rootw = wide(root.as_os_str());
    let flags = CF_CONNECT_FLAG_REQUIRE_PROCESS_INFO | CF_CONNECT_FLAG_REQUIRE_FULL_FILE_PATH;
    let key = unsafe { CfConnectSyncRoot(PCWSTR(rootw.as_ptr()), table.as_ptr(), None, flags)? };
    println!("conectado (pid {})", std::process::id());
    let stop = root.with_extension("stop");
    let cmds = root.with_extension("cmd");
    while !stop.exists() {
        std::thread::sleep(Duration::from_millis(200));
        if let Ok(text) = std::fs::read_to_string(&cmds) {
            let _ = std::fs::remove_file(&cmds);
            for (c, p) in text.lines().filter_map(|l| l.split_once(' ')) {
                eprintln!("cmd {c} {p}: {:?}", file_cmd(c, p));
            }
        }
        // Verbos do Explorer só mudam atributos (P/U); quem hidrata e desidrata é o provedor.
        // shortcut: varre a raiz a cada 200 ms; o app usaria ReadDirectoryChangesW.
        for e in std::fs::read_dir(root).into_iter().flatten().flatten() {
            let Ok(md) = e.metadata() else { continue };
            let (attr, path) = (md.file_attributes(), e.path());
            let offline = attr & 0x1000 != 0; // FILE_ATTRIBUTE_OFFLINE
            let cmd = match (attr & 0x80000 != 0, attr & 0x100000 != 0) {
                (true, _) if offline => "pin",   // PINNED e ainda na nuvem
                (_, true) if !offline => "free2", // UNPINNED e ainda ocupando disco
                _ => continue,
            };
            eprintln!("auto {cmd} {}: {:?}", path.display(), file_cmd(cmd, path.to_str().unwrap()));
        }
    }
    let _ = std::fs::remove_file(&stop);
    unsafe { CfDisconnectSyncRoot(key) }
}

unsafe extern "system" fn on_fetch(info: *const CF_CALLBACK_INFO, params: *const CF_CALLBACK_PARAMETERS) {
    let info = &*info;
    let p = (*params).Anonymous.FetchData;
    let id = std::slice::from_raw_parts(info.FileIdentity as *const u16, info.FileIdentityLength as usize / 2);
    let name = String::from_utf16_lossy(id);
    let who = if info.ProcessInfo.is_null() { String::new() } else { (*info.ProcessInfo).ImagePath.to_string().unwrap_or_default() };
    eprintln!("FETCH_DATA {name} off={} len={} por {who}", p.RequiredFileOffset, p.RequiredLength);
    let t = Instant::now();
    let size = info.FileSize;
    let start = p.RequiredFileOffset;
    // Pedaços de 4 KiB alinhados, salvo o último que termina no fim do arquivo.
    let end = ((start + p.RequiredLength + 4095) & !4095).min(size);
    let r = (|| -> std::io::Result<()> {
        let mut f = File::open(REMOTE.get().unwrap().join(&name))?;
        f.seek(SeekFrom::Start(start as u64))?;
        let mut buf = vec![0u8; CHUNK];
        let mut off = start;
        while off < end {
            let n = ((end - off) as usize).min(CHUNK);
            f.read_exact(&mut buf[..n])?;
            transfer(info, buf.as_ptr().cast(), off, n as i64, NTSTATUS(0)).map_err(std::io::Error::other)?;
            off += n as i64;
        }
        Ok(())
    })();
    match r {
        Ok(()) => eprintln!("  entregue {} bytes em {:?}", end - start, t.elapsed()),
        Err(e) => {
            eprintln!("  falhou: {e}");
            let _ = transfer(info, std::ptr::null(), start, p.RequiredLength, NTSTATUS(0xC000_0001u32 as i32));
        }
    }
}

unsafe extern "system" fn on_dehydrate(info: *const CF_CALLBACK_INFO, params: *const CF_CALLBACK_PARAMETERS) {
    let info = &*info;
    let d = (*params).Anonymous.Dehydrate;
    eprintln!("NOTIFY_DEHYDRATE {} motivo={:?}", info.NormalizedPath.to_string().unwrap_or_default(), d.Reason);
    let op = CF_OPERATION_INFO {
        StructSize: size_of::<CF_OPERATION_INFO>() as u32,
        Type: CF_OPERATION_TYPE_ACK_DEHYDRATE,
        ConnectionKey: info.ConnectionKey,
        TransferKey: info.TransferKey,
        RequestKey: info.RequestKey,
        ..Default::default()
    };
    let mut p = CF_OPERATION_PARAMETERS {
        ParamSize: (std::mem::offset_of!(CF_OPERATION_PARAMETERS, Anonymous) + size_of::<CF_OPERATION_PARAMETERS_0_5>()) as u32,
        ..Default::default()
    };
    // Devolve a mesma identidade: o placeholder continua achando o remoto.
    p.Anonymous.AckDehydrate = CF_OPERATION_PARAMETERS_0_5 {
        Flags: CF_OPERATION_ACK_DEHYDRATE_FLAG_NONE,
        CompletionStatus: NTSTATUS(0),
        FileIdentity: info.FileIdentity,
        FileIdentityLength: info.FileIdentityLength,
    };
    if let Err(e) = CfExecute(&op, &mut p) {
        eprintln!("  ack falhou: {e}");
    }
}

unsafe fn transfer(info: &CF_CALLBACK_INFO, buf: *const core::ffi::c_void, off: i64, len: i64, st: NTSTATUS) -> Res {
    let op = CF_OPERATION_INFO {
        StructSize: size_of::<CF_OPERATION_INFO>() as u32,
        Type: CF_OPERATION_TYPE_TRANSFER_DATA,
        ConnectionKey: info.ConnectionKey,
        TransferKey: info.TransferKey,
        RequestKey: info.RequestKey,
        ..Default::default()
    };
    let mut p = CF_OPERATION_PARAMETERS {
        ParamSize: (std::mem::offset_of!(CF_OPERATION_PARAMETERS, Anonymous) + size_of::<CF_OPERATION_PARAMETERS_0_0>()) as u32,
        ..Default::default()
    };
    p.Anonymous.TransferData = CF_OPERATION_PARAMETERS_0_0 {
        Flags: CF_OPERATION_TRANSFER_DATA_FLAG_NONE,
        CompletionStatus: st,
        Buffer: buf,
        Offset: off,
        Length: len,
    };
    CfExecute(&op, &mut p)
}

fn unreg(root: &Path) -> Res {
    let w = StorageProviderSyncRootManager::Unregister(&sync_root_id()?);
    println!("WinRT Unregister: {w:?}");
    let rootw = wide(root.as_os_str());
    let c = unsafe { CfUnregisterSyncRoot(PCWSTR(rootw.as_ptr())) };
    println!("CfUnregisterSyncRoot: {c:?}");
    w.or(c)
}

fn list() -> Res {
    for r in StorageProviderSyncRootManager::GetCurrentSyncRoots()? {
        println!("{} -> {}", r.Id()?, r.Path()?.Path()?);
    }
    Ok(())
}

fn with_handle(path: &str, f: impl FnOnce(HANDLE) -> Res) -> Res {
    let t = Instant::now();
    let r = if std::env::var_os("PROTO_PLAIN").is_some() {
        let file = OpenOptions::new().write(true).open(path).map_err(windows::core::Error::from)?;
        f(HANDLE(file.as_raw_handle()))
    } else {
        // Abertura exclusiva com oplock: quebra quando outro processo abre o arquivo.
        let w = wide(std::ffi::OsStr::new(path));
        let ph = unsafe { CfOpenFileWithOplock(PCWSTR(w.as_ptr()), CF_OPEN_FILE_FLAG_EXCLUSIVE | CF_OPEN_FILE_FLAG_WRITE_ACCESS)? };
        let r = f(unsafe { CfGetWin32HandleFromProtectedHandle(ph) });
        unsafe { CfCloseHandle(ph) };
        r
    };
    println!("tempo {:?}", t.elapsed());
    r
}

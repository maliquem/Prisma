pub mod audio;
pub mod eq;
pub mod eqapo;
pub mod audit;
pub mod autohdr;
pub mod autostart;
pub mod avsync;
pub mod catalog;
pub mod cleaner;
pub mod cputemp;
pub mod cpusets;
pub mod diag;
pub mod stores;
pub mod disks;
pub mod drs;
pub mod nvset;
pub mod shadercache;
pub mod etw;
pub mod events;
pub mod fileinfo;
pub mod frames;
pub mod stutter;
pub mod fullscreen;
pub mod gamelog;
pub mod inject;
pub mod hdr;
pub mod hdrcal;
pub mod index;
pub mod keepalive;
pub mod gpuuse;
pub mod kmt;
pub mod mft;
pub mod monitor;
pub mod perf;
pub mod nets;
pub mod nvml;
pub mod nav;
pub mod osk;
pub mod macros;
pub mod keymap;
pub mod hotkeys;
pub mod pads;
pub mod pad_sound;
pub mod bt_audio;
pub mod audio_haptic;
pub mod dsx;
pub mod remap;
pub mod patterns;
pub mod power;
pub mod powerplan;
pub mod procs;
pub mod radial;
pub mod quick;
pub mod cmds;
pub mod copy;
pub mod copylist;
pub mod erase;
pub mod reg;
pub mod shellmenu;
pub mod services;
pub mod tools;
pub mod tweaks;
pub mod update;
pub mod safeupd;
pub mod winupd;
pub mod uninstall;
pub mod vbcable;
pub mod surround;
pub mod vdd;
pub mod xbridge;
pub mod hidhide;
pub mod nefarius;
pub mod engine_opt;

use std::path::PathBuf;

fn folder(get: unsafe fn(Option<&mut [u16]>) -> u32) -> PathBuf {
    let mut buf = [0u16; 260];
    let n = unsafe { get(Some(&mut buf)) } as usize;
    PathBuf::from(String::from_utf16_lossy(&buf[..n.min(buf.len())]))
}

/// System32 pelo Windows, e não por `%SystemRoot%`, que qualquer programa troca para o usuário.
pub fn system_dir() -> PathBuf {
    folder(windows::Win32::System::SystemInformation::GetSystemDirectoryW)
}

pub fn windows_dir() -> PathBuf {
    folder(windows::Win32::System::SystemInformation::GetWindowsDirectoryW)
}

/// Caminho completo de um programa ou console do Windows. Só pelo nome, o Rust procura antes na
/// pasta do Prisma, e na versão portátil qualquer download pode deixar lá um `reg.exe` falso.
pub fn system_tool(name: &str) -> PathBuf {
    let file = if name.contains('.') { name.to_string() } else { format!("{name}.exe") };
    match file.to_ascii_lowercase().as_str() {
        "explorer.exe" => windows_dir().join(file),
        "powershell.exe" => system_dir().join("WindowsPowerShell\\v1.0").join(file),
        // Atalho dos aplicativos da Loja, onde fica o winget.
        "winget.exe" => known_folder(&windows::Win32::UI::Shell::FOLDERID_LocalAppData).join("Microsoft\\WindowsApps").join(file),
        _ => system_dir().join(file),
    }
}

/// Pasta do Windows pelo próprio Windows. `%ProgramFiles%` e `%APPDATA%` são texto que qualquer
/// programa troca para o usuário, e a cópia de administrador herda a troca.
pub fn known_folder(id: &windows::core::GUID) -> PathBuf {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::*;
    let path = unsafe {
        SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok().and_then(|p| {
            let text = p.to_string().ok();
            CoTaskMemFree(Some(p.0 as *const _));
            text
        })
    };
    PathBuf::from(path.unwrap_or_default())
}

/// Junção ou atalho: o instalador, elevado, daria permissão e gravaria na pasta para onde ele aponta.
pub(crate) fn is_link(p: &std::path::Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    std::fs::symlink_metadata(p).is_ok_and(|m| m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0)
}

/// Texto do Windows: UTF-16 terminado em zero.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Texto de um buffer UTF-16 do Windows, até o primeiro zero.
pub fn from_wide(b: &[u16]) -> String {
    let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf16_lossy(&b[..n])
}

/// Números little-endian dentro de um bloco de bytes do Windows.
pub fn u16_at(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
pub fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
pub fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

/// Um SHA-256 do Windows (BCrypt) em andamento; solto ao sair.
pub(crate) struct Sha(windows::Win32::Security::Cryptography::BCRYPT_HASH_HANDLE);

impl Sha {
    pub(crate) fn new() -> std::io::Result<Self> {
        use windows::Win32::Security::Cryptography::*;
        let mut h = BCRYPT_HASH_HANDLE::default();
        unsafe { BCryptCreateHash(BCRYPT_SHA256_ALG_HANDLE, &mut h, None, None, 0) }.ok().map_err(|_| std::io::Error::other("BCrypt"))?;
        Ok(Sha(h))
    }

    pub(crate) fn add(&self, data: &[u8]) -> std::io::Result<()> {
        unsafe { windows::Win32::Security::Cryptography::BCryptHashData(self.0, data, 0) }.ok().map_err(|_| std::io::Error::other("BCrypt"))
    }

    pub(crate) fn finish(&self) -> std::io::Result<[u8; 32]> {
        let mut out = [0u8; 32];
        unsafe { windows::Win32::Security::Cryptography::BCryptFinishHash(self.0, &mut out, 0) }.ok().map_err(|_| std::io::Error::other("BCrypt"))?;
        Ok(out)
    }

    /// O SHA-256 de `data` de uma vez.
    pub(crate) fn digest(data: &[u8]) -> Option<[u8; 32]> {
        let s = Sha::new().ok()?;
        s.add(data).ok()?;
        s.finish().ok()
    }
}

impl Drop for Sha {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Security::Cryptography::BCryptDestroyHash(self.0);
        }
    }
}

/// SID do usuário do token do processo atual, como texto (`S-1-5-21-...`).
pub(crate) fn current_user_sid() -> Option<String> {
    prisma_link::current_user_sid().ok()
}

/// Descritor de segurança protegido e restrito ao usuário atual (`D:P(A;;GA;;;{sid})`), liberado com `LocalFree`.
pub(crate) struct UserOnlySecurity {
    sd: windows::Win32::Security::PSECURITY_DESCRIPTOR,
}

impl UserOnlySecurity {
    pub(crate) fn current_user() -> Option<Self> {
        use windows::core::HSTRING;
        use windows::Win32::Security::Authorization::{
            ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
        };
        use windows::Win32::Security::PSECURITY_DESCRIPTOR;

        let sid = current_user_sid()?;
        let sddl = format!("D:P(A;;GA;;;{sid})");
        let mut sd = PSECURITY_DESCRIPTOR::default();
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                &HSTRING::from(&sddl),
                SDDL_REVISION_1,
                &mut sd,
                None,
            )
            .ok()?;
        }
        if sd.0.is_null() {
            return None;
        }
        Some(Self { sd })
    }

    pub(crate) fn attributes(&self) -> windows::Win32::Security::SECURITY_ATTRIBUTES {
        windows::Win32::Security::SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<windows::Win32::Security::SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.sd.0,
            bInheritHandle: false.into(),
        }
    }

    fn dacl(&self) -> Option<*const windows::Win32::Security::ACL> {
        use windows::Win32::Security::{GetSecurityDescriptorDacl, ACL};
        let mut present = windows::core::BOOL(0);
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut defaulted = windows::core::BOOL(0);
        unsafe { GetSecurityDescriptorDacl(self.sd, &mut present, &mut dacl, &mut defaulted) }.ok()?;
        (present.as_bool() && !dacl.is_null()).then_some(dacl as *const ACL)
    }
}

impl Drop for UserOnlySecurity {
    fn drop(&mut self) {
        use windows::Win32::Foundation::{LocalFree, HLOCAL};
        if !self.sd.0.is_null() {
            unsafe {
                LocalFree(Some(HLOCAL(self.sd.0)));
            }
        }
    }
}

/// Aplica DACL protegida restrita ao usuário atual (`D:P(A;;GA;;;{sid})`) num arquivo existente.
pub(crate) fn restrict_path_to_current_user(path: &std::path::Path) -> bool {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::Security::Authorization::{SetNamedSecurityInfoW, SE_FILE_OBJECT};
    use windows::Win32::Security::{DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION};

    let Some(sec) = UserOnlySecurity::current_user() else {
        return false;
    };
    let Some(dacl) = sec.dacl() else {
        return false;
    };
    let wpath = HSTRING::from(path.as_os_str());
    let err = unsafe {
        SetNamedSecurityInfoW(
            &wpath,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(dacl),
            None,
        )
    };
    err == ERROR_SUCCESS
}

/// Grava um arquivo sensível em arquivo temporário `CREATE_NEW` com DACL protegida exclusiva do
/// usuário atual (sem herança) e move atomicamente para `path`. Falha fechado se não for possível
/// construir o descritor de segurança ou se `path` for link simbólico/junção.
fn write_private_file_inner(path: &std::path::Path, data: &[u8], replace: bool) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::windows::io::FromRawHandle;
    use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
    use windows::core::HSTRING;
    use windows::Win32::Foundation::GENERIC_WRITE;
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, MoveFileExW, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_NONE,
        MOVEFILE_REPLACE_EXISTING, MOVE_FILE_FLAGS,
    };
    static TMP_SEQ: AtomicU32 = AtomicU32::new(0);

    if is_link(path) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "destino é link simbólico ou junção",
        ));
    }
    let sec = UserOnlySecurity::current_user().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "não foi possível construir DACL exclusiva do usuário atual",
        )
    })?;
    let sa = sec.attributes();
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| std::path::Path::new("."));
    let seq = TMP_SEQ.fetch_add(1, Relaxed);
    let tmp = parent.join(format!(".prisma-priv-{}-{seq}.tmp", std::process::id()));
    let wtmp = HSTRING::from(tmp.as_os_str());
    // SAFETY: `wtmp` é NUL-terminado válido (`HSTRING`) e `sa` aponta para `SECURITY_ATTRIBUTES` válido até o fim da chamada.
    let h = unsafe {
        CreateFileW(
            &wtmp,
            GENERIC_WRITE.0,
            FILE_SHARE_NONE,
            Some(&sa as *const _),
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    }
    .map_err(|e| std::io::Error::other(e.to_string()))?;
    // SAFETY: `h` é um handle de arquivo válido e exclusivo recém-criado por `CreateFileW`.
    let mut f = unsafe { std::fs::File::from_raw_handle(h.0) };
    let write_res = f.write_all(data).and_then(|()| f.sync_all());
    drop(f);
    if let Err(e) = write_res {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    if is_link(path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "destino é link simbólico ou junção",
        ));
    }
    let flags = if replace { MOVEFILE_REPLACE_EXISTING } else { MOVE_FILE_FLAGS(0) };
    let wdst = HSTRING::from(path.as_os_str());
    // SAFETY: `wtmp` e `wdst` são `HSTRING`s NUL-terminados válidos.
    let mv = unsafe { MoveFileExW(&wtmp, &wdst, flags) };
    if let Err(e) = mv {
        let _ = std::fs::remove_file(&tmp);
        let code = (e.code().0 & 0xFFFF) as i32;
        return Err(if code == 80 || code == 183 {
            std::io::Error::new(std::io::ErrorKind::AlreadyExists, e.to_string())
        } else {
            std::io::Error::other(e.to_string())
        });
    }
    if !restrict_path_to_current_user(path) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "não foi possível confirmar DACL protegida no arquivo gravado",
        ));
    }
    Ok(())
}

/// Grava um arquivo sensível substituindo o destino atomicamente com DACL protegida do usuário atual.
pub(crate) fn write_private_file(path: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    write_private_file_inner(path, data, true)
}

/// Grava um arquivo sensível somente se `path` ainda não existir (sem sobrescrita, atômico).
pub(crate) fn write_private_file_new(path: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    write_private_file_inner(path, data, false)
}

#[cfg(test)]
mod security_tests {
    use super::*;

    fn file_sddl(path: &std::path::Path) -> String {
        use windows::core::{HSTRING, PWSTR};
        use windows::Win32::Foundation::{LocalFree, ERROR_SUCCESS, HLOCAL};
        use windows::Win32::Security::Authorization::{
            ConvertSecurityDescriptorToStringSecurityDescriptorW, GetNamedSecurityInfoW, SDDL_REVISION_1,
            SE_FILE_OBJECT,
        };
        use windows::Win32::Security::{DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};

        let mut sd = PSECURITY_DESCRIPTOR::default();
        let err = unsafe {
            GetNamedSecurityInfoW(
                &HSTRING::from(path.as_os_str()),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                None,
                None,
                &mut sd,
            )
        };
        assert_eq!(err, ERROR_SUCCESS);
        let mut sddl = PWSTR::null();
        unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                sd,
                SDDL_REVISION_1,
                DACL_SECURITY_INFORMATION,
                &mut sddl,
                None,
            )
            .unwrap();
        }
        let text = unsafe { sddl.to_string().unwrap() };
        unsafe {
            LocalFree(Some(HLOCAL(sddl.0.cast())));
            LocalFree(Some(HLOCAL(sd.0)));
        }
        text
    }

    #[test]
    fn user_only_security_and_private_file_enforce_protected_sid_dacl() {
        let sid = current_user_sid().expect("current user SID");
        assert!(sid.starts_with("S-1-"), "{sid}");
        let sec = UserOnlySecurity::current_user().expect("UserOnlySecurity");
        assert!(sec.dacl().is_some());

        let dir = std::env::temp_dir().join(format!("prisma-priv-acl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("secret.json");
        write_private_file(&file, br#"{"secret":"ok"}"#).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), br#"{"secret":"ok"}"#);

        let sddl = file_sddl(&file);
        assert!(sddl.starts_with("D:P"), "DACL deve ser protegida (sem herança): {sddl}");
        assert!(sddl.contains(&sid), "DACL deve permitir o SID atual ({sid}): {sddl}");
        assert!(!sddl.contains(";;;WD)") && !sddl.contains(";;;BU)"), "DACL não pode liberar Everyone/Users: {sddl}");

        // Sobrescrever arquivo existente continua mantendo a DACL protegida.
        write_private_file(&file, br#"{"secret":"v2"}"#).unwrap();
        let sddl2 = file_sddl(&file);
        assert!(sddl2.starts_with("D:P") && sddl2.contains(&sid), "{sddl2}");

        // `write_private_file_new` jamais sobrescreve arquivo já existente.
        let err = write_private_file_new(&file, br#"{"secret":"clobber"}"#).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&file).unwrap(), br#"{"secret":"v2"}"#);

        let _ = std::fs::remove_dir_all(&dir);
    }
}

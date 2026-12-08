//! Compartilhamento de arquivos P2P por QUIC (`prisma/arquivos/1`) com retomada `.part` e BLAKE3.

#[cfg_attr(not(feature = "stream"), allow(unused_imports))]
pub use prisma_link::{FileItem, FilePeer, FileTransfer, FileTransferState};

#[cfg_attr(not(feature = "stream"), allow(dead_code))]
pub const ALPN_FILES: &[u8] = b"prisma/arquivos/1";

#[cfg_attr(not(feature = "stream"), allow(dead_code))]
#[derive(Clone, Debug, Default)]
pub struct FilesSnapshot {
    pub active: bool,
    pub manual_active: bool,
    pub in_session: bool,
    pub peers: Vec<FilePeer>,
    pub transfers: Vec<FileTransfer>,
}

/// Novo arquivo ou pasta compartilhado por outro PC na sessão de tela.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SharedFileNotice {
    pub peer_id: String,
    pub peer_name: String,
    pub share_id: u64,
    pub name: String,
    pub is_dir: bool,
}

#[cfg_attr(not(feature = "stream"), allow(dead_code))]
pub fn set_wake_hwnd(hwnd: isize) {
    imp::set_wake_hwnd(hwnd);
}

#[cfg_attr(not(feature = "stream"), allow(dead_code))]
pub fn snapshot() -> FilesSnapshot {
    imp::snapshot()
}

#[cfg_attr(not(feature = "stream"), allow(dead_code))]
pub fn set_active(on: bool) -> Result<(), String> {
    imp::set_active(on)
}

pub fn add_paths(paths: &[String], activate: bool) -> Result<usize, String> {
    imp::add_paths(paths, activate)
}

#[cfg_attr(not(feature = "stream"), allow(dead_code))]
pub fn identity_info() -> Result<(String, String, Vec<String>), String> {
    imp::identity_info()
}

#[cfg_attr(not(feature = "stream"), allow(dead_code))]
pub fn add_paths_targeted(
    paths: &[String],
    allow_peers: &[String],
    exclusive: bool,
) -> Result<(String, String, Vec<String>, Vec<FileItem>), String> {
    imp::add_paths_targeted(paths, allow_peers, exclusive)
}

#[cfg_attr(not(feature = "stream"), allow(dead_code))]
pub fn start_download_from(
    peer_id: &str,
    files_id: Option<&str>,
    addrs: &[String],
    share_id: u64,
    dest: &str,
) -> Result<u64, String> {
    imp::start_download_from(peer_id, files_id, addrs, share_id, dest)
}

#[cfg_attr(not(feature = "stream"), allow(dead_code))]
pub fn remove_item(id: u64) -> Result<(), String> {
    imp::remove_item(id)
}

#[cfg_attr(not(feature = "stream"), allow(dead_code))]
pub fn start_download(peer_id: &str, share_id: u64, dest: &str) -> Result<u64, String> {
    imp::start_download(peer_id, share_id, dest)
}

#[cfg_attr(not(feature = "stream"), allow(dead_code))]
pub fn cancel_transfer(transfer_id: u64) -> Result<(), String> {
    imp::cancel_transfer(transfer_id)
}

#[cfg_attr(not(feature = "stream"), allow(dead_code))]
pub fn allow_peer(peer_id: &str) -> Result<(), String> {
    imp::allow_peer(peer_id)
}

#[cfg_attr(not(feature = "stream"), allow(dead_code))]
pub fn tick_session(hosting_alive: bool, main_busy: bool) {
    imp::tick_session(hosting_alive, main_busy);
}

/// Retira novos avisos de arquivos compartilhados por colegas da sessão de tela.
#[cfg_attr(not(feature = "stream"), allow(dead_code))]
pub fn take_notices() -> Vec<SharedFileNotice> {
    imp::take_notices()
}

#[cfg_attr(not(feature = "stream"), allow(dead_code))]
pub fn release_main_ep() {
    imp::release_main_ep();
}

#[cfg_attr(not(feature = "stream"), allow(dead_code))]
pub fn clear_temp_peers() {
    imp::clear_temp_peers();
}

#[cfg_attr(not(feature = "stream"), allow(dead_code))]
pub fn shutdown() {
    imp::shutdown();
}

#[cfg(feature = "stream")]
pub(super) fn my_files_id() -> Option<iroh::EndpointId> {
    imp::my_files_id()
}

#[cfg(all(test, feature = "stream"))]
pub(super) fn parse_presence_files_id(info: &[u8]) -> Option<iroh::EndpointId> {
    imp::parse_presence_files_id(info)
}

#[cfg(feature = "stream")]
pub(super) fn remember_presence_files_id(main_id: iroh::EndpointId, info: &[u8]) {
    imp::remember_presence_files_id(main_id, info);
}

#[cfg(feature = "stream")]
pub(super) async fn handle_redirect(conn: iroh::endpoint::Connection, local_ep: iroh::EndpointId) {
    imp::handle_redirect(conn, local_ep).await;
}

#[cfg(feature = "stream")]
pub(super) type ViewMarkGuard = imp::ViewMarkGuard;

#[cfg(feature = "stream")]
pub(super) fn mark_viewing_host(host_id: &iroh::EndpointId, name: &str, route: &str) -> ViewMarkGuard {
    imp::mark_viewing_host(host_id, name, route)
}

#[cfg(not(feature = "stream"))]
mod imp {
    use super::FilesSnapshot;

    pub fn set_wake_hwnd(_hwnd: isize) {}
    pub fn snapshot() -> FilesSnapshot {
        FilesSnapshot::default()
    }
    pub fn set_active(_on: bool) -> Result<(), String> {
        Err("Esta cópia do Prisma foi compilada sem o compartilhamento.".into())
    }
    pub fn add_paths(_paths: &[String], _activate: bool) -> Result<usize, String> {
        Err("Esta cópia do Prisma foi compilada sem o compartilhamento.".into())
    }
    pub fn identity_info() -> Result<(String, String, Vec<String>), String> {
        Err("Esta cópia do Prisma foi compilada sem o compartilhamento.".into())
    }
    pub fn add_paths_targeted(
        _paths: &[String],
        _allow_peers: &[String],
        _exclusive: bool,
    ) -> Result<(String, String, Vec<String>, Vec<super::FileItem>), String> {
        Err("Esta cópia do Prisma foi compilada sem o compartilhamento.".into())
    }
    pub fn start_download_from(
        _peer_id: &str,
        _files_id: Option<&str>,
        _addrs: &[String],
        _share_id: u64,
        _dest: &str,
    ) -> Result<u64, String> {
        Err("Esta cópia do Prisma foi compilada sem o compartilhamento.".into())
    }
    pub fn remove_item(_id: u64) -> Result<(), String> {
        Err("Esta cópia do Prisma foi compilada sem o compartilhamento.".into())
    }
    pub fn start_download(_peer_id: &str, _share_id: u64, _dest: &str) -> Result<u64, String> {
        Err("Esta cópia do Prisma foi compilada sem o compartilhamento.".into())
    }
    pub fn cancel_transfer(_transfer_id: u64) -> Result<(), String> {
        Err("Esta cópia do Prisma foi compilada sem o compartilhamento.".into())
    }
    pub fn allow_peer(_peer_id: &str) -> Result<(), String> {
        Err("Esta cópia do Prisma foi compilada sem o compartilhamento.".into())
    }
    pub fn tick_session(_hosting_alive: bool, _main_busy: bool) {}
    pub fn take_notices() -> Vec<super::SharedFileNotice> {
        Vec::new()
    }
    pub fn release_main_ep() {}
    pub fn clear_temp_peers() {}
    pub fn shutdown() {}
}

#[cfg(feature = "stream")]
mod imp {
    use std::collections::{HashMap, HashSet, VecDeque};
    use std::fs::{File, OpenOptions};
    use std::io::{self, Read, Seek, SeekFrom, Write};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::MetadataExt;
    use std::path::{Component, Path, PathBuf};
    use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
    use std::sync::{mpsc, Arc, Mutex, OnceLock};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use iroh::endpoint::{Connection, ReadExactError, RecvStream, SendStream};
    use iroh::{Endpoint, EndpointId, SecretKey, Signature};
    use serde::{de::DeserializeOwned, Deserialize, Serialize};
    use tokio::sync::{oneshot, Notify, Semaphore};
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS, HANDLE, HWND, STILL_ACTIVE};
    use windows::Win32::Storage::FileSystem::{MoveFileExW, FILE_ATTRIBUTE_REPARSE_POINT, MOVEFILE_COPY_ALLOWED};
    use windows::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

    use super::{FileItem, FilePeer, FileTransfer, FileTransferState, FilesSnapshot, SharedFileNotice, ALPN_FILES};
    use crate::stream::{host, net, route, user_dir, FILES};

    const KDF_CONTEXT: &str = "Prisma 2026-12 arquivos P2P v1";
    const HELLO_DOMAIN: &[u8] = b"Prisma 2026-12 arquivos hello v1";
    const TICKET_DOMAIN: &[u8] = b"Prisma 2026-12 arquivos ticket v1";
    const CONTROL_FRAME_MAX: usize = 256 * 1024;
    const DIR_CHUNK_TARGET_BYTES: usize = 128 * 1024;
    const CHUNK_SIZE: usize = 256 * 1024;
    const MAX_CONCURRENT_STREAMS: usize = 4;
    const MAX_DIR_DEPTH: usize = 32;
    const MAX_DIR_FILES: usize = 10_000;
    const MAX_CATALOG_ITEMS: usize = 2000;
    const TICKET_TTL_SECS: u64 = 12 * 3600;
    const DISCOVERY_INTERVAL: Duration = Duration::from_secs(20);
    const SESSION_POLL: Duration = Duration::from_millis(800);
    const MAX_HISTORY_TRANSFERS: usize = 100;
    const RESERVED_DOS: &[&str] = &[
        "CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "COM0", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9",
        "COM¹", "COM²", "COM³", "LPT0", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9", "LPT¹", "LPT²", "LPT³",
    ];

    // ---------- Validação de caminhos e operações atômicas no Windows ----------

    fn is_valid_segment(seg: &str) -> bool {
        if seg.is_empty() || seg == "." || seg == ".." || seg.len() > 255 {
            return false;
        }
        if seg.ends_with(' ') || seg.ends_with('.') {
            return false;
        }
        if seg.chars().any(|c| (c as u32) < 0x20 || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')) {
            return false;
        }
        let stem = seg.split('.').next().unwrap_or(seg);
        let upper = stem.to_ascii_uppercase();
        if RESERVED_DOS.iter().any(|r| *r == upper) {
            return false;
        }
        true
    }

    /// Nome único de arquivo ou pasta recebida pela rede (sem separadores, segmentos ou nomes reservados).
    pub(super) fn safe_single_name(name: &str) -> Option<&str> {
        if name.contains('/') || name.contains('\\') || !is_valid_segment(name) {
            return None;
        }
        Some(name)
    }

    /// Caminho relativo seguro dentro de uma pasta compartilhada.
    pub(super) fn safe_rel_path(rel: &str) -> Option<PathBuf> {
        if rel.is_empty() || rel.starts_with('/') || rel.starts_with('\\') || rel.ends_with('/') || rel.ends_with('\\') {
            return None;
        }
        if rel.chars().any(|c| (c as u32) < 0x20 || matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|')) {
            return None;
        }
        let mut out = PathBuf::new();
        for seg in rel.split(['/', '\\']) {
            if !is_valid_segment(seg) {
                return None;
            }
            out.push(seg);
        }
        (!out.as_os_str().is_empty()).then_some(out)
    }

    fn canonical_no_reparse(root: &Path) -> io::Result<PathBuf> {
        if crate::sys::is_link(root) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "atalhos e junções não são compartilhados"));
        }
        let canon = std::fs::canonicalize(root)?;
        if crate::sys::is_link(&canon) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "atalho bloqueado"));
        }
        Ok(canon)
    }

    fn safe_open_shared_file(root: &Path, is_dir: bool, rel_path: Option<&str>) -> io::Result<File> {
        let canon_root = canonical_no_reparse(root)?;
        let candidate = if !is_dir {
            if rel_path.is_some() {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "arquivo único não aceita subcaminho"));
            }
            canon_root.clone()
        } else {
            let rel_str = rel_path.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "caminho relativo ausente"))?;
            let rel = safe_rel_path(rel_str).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "caminho relativo inseguro"))?;
            let mut cur = canon_root.clone();
            for comp in rel.components() {
                let Component::Normal(seg) = comp else {
                    return Err(io::Error::new(io::ErrorKind::InvalidInput, "componente inválido"));
                };
                cur.push(seg);
                if crate::sys::is_link(&cur) {
                    return Err(io::Error::new(io::ErrorKind::PermissionDenied, "atalho/junção bloqueado"));
                }
            }
            cur
        };
        let meta = std::fs::symlink_metadata(&candidate)?;
        if meta.file_type().is_symlink() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0) || !meta.is_file() {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "apenas arquivos reais são permitidos"));
        }
        let canon_target = std::fs::canonicalize(&candidate)?;
        if (!is_dir && canon_target != canon_root) || (is_dir && !canon_target.starts_with(&canon_root)) {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "caminho fora da raiz compartilhada"));
        }
        File::open(&canon_target)
    }

    /// Garante que `dest_root` existe e todos os subdiretórios criados abaixo dela são pastas reais (sem junções).
    fn ensure_safe_dest_parent(dest_root: &Path, target: &Path) -> io::Result<()> {
        if crate::sys::is_link(dest_root) {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "pasta de destino é um atalho"));
        }
        std::fs::create_dir_all(dest_root)?;
        let parent = target.parent().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "destino sem pasta"))?;
        let rel = parent.strip_prefix(dest_root).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "destino fora da raiz"))?;
        let mut cur = dest_root.to_path_buf();
        for comp in rel.components() {
            cur.push(comp);
            if crate::sys::is_link(&cur) {
                return Err(io::Error::new(io::ErrorKind::PermissionDenied, "atalho na pasta de destino"));
            }
            if !cur.exists() {
                std::fs::create_dir(&cur)?;
            } else if !cur.is_dir() {
                return Err(io::Error::new(io::ErrorKind::AlreadyExists, "caminho intermediário é um arquivo"));
            }
        }
        Ok(())
    }

    fn wide_null(p: &Path) -> Vec<u16> {
        p.as_os_str().encode_wide().chain(Some(0)).collect()
    }

    fn atomic_move_no_replace(src: &Path, dst: &Path) -> io::Result<()> {
        let s = wide_null(src);
        let d = wide_null(dst);
        unsafe { MoveFileExW(PCWSTR(s.as_ptr()), PCWSTR(d.as_ptr()), MOVEFILE_COPY_ALLOWED) }.map_err(|_| io::Error::last_os_error())
    }

    fn with_copy_suffix(desired: &Path, n: usize) -> PathBuf {
        let Some(parent) = desired.parent() else {
            return desired.to_path_buf();
        };
        let stem = desired.file_stem().and_then(|s| s.to_str()).unwrap_or("arquivo");
        match desired.extension().and_then(|e| e.to_str()) {
            Some(ext) if !ext.is_empty() => parent.join(format!("{stem} ({n}).{ext}")),
            _ => parent.join(format!("{stem} ({n})")),
        }
    }

    fn rename_unique(part_path: &Path, desired_dest: &Path) -> io::Result<PathBuf> {
        let is_exists = |e: &io::Error| {
            e.kind() == io::ErrorKind::AlreadyExists
                || matches!(e.raw_os_error(), Some(x) if x == ERROR_ALREADY_EXISTS.0 as i32 || x == ERROR_FILE_EXISTS.0 as i32)
        };
        match atomic_move_no_replace(part_path, desired_dest) {
            Ok(()) => return Ok(desired_dest.to_path_buf()),
            Err(e) if is_exists(&e) => {}
            Err(e) => return Err(e),
        }
        for n in 2..=10_000 {
            let cand = with_copy_suffix(desired_dest, n);
            match atomic_move_no_replace(part_path, &cand) {
                Ok(()) => return Ok(cand),
                Err(e) if is_exists(&e) => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::new(io::ErrorKind::AlreadyExists, "muitos arquivos com o mesmo nome"))
    }

    fn modified_unix(m: &std::fs::Metadata) -> u64 {
        m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs())
    }

    fn unix_now() -> u64 {
        SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
    }

    fn part_paths(desired_dest: &Path) -> (PathBuf, PathBuf) {
        (PathBuf::from(format!("{}.prisma.part", desired_dest.display())), PathBuf::from(format!("{}.prisma.part.meta", desired_dest.display())))
    }

    fn scan_dir(root: &Path) -> Result<(u64, Vec<DirEntryInfo>), String> {
        let canon_root = canonical_no_reparse(root).map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        let mut total_bytes = 0u64;
        fn walk(root: &Path, dir: &Path, depth: usize, total_bytes: &mut u64, out: &mut Vec<DirEntryInfo>) -> Result<(), String> {
            if depth > MAX_DIR_DEPTH {
                return Err(format!("pasta ultrapassa {MAX_DIR_DEPTH} níveis"));
            }
            let rd = std::fs::read_dir(dir).map_err(|e| e.to_string())?;
            let mut entries: Vec<_> = rd.filter_map(Result::ok).collect();
            entries.sort_by_key(|e| e.file_name());
            for entry in entries {
                let path = entry.path();
                let Ok(meta) = std::fs::symlink_metadata(&path) else {
                    continue;
                };
                if meta.file_type().is_symlink() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0) {
                    continue;
                }
                let name = entry.file_name();
                let Some(name_str) = name.to_str() else {
                    continue;
                };
                if !is_valid_segment(name_str) || name_str.ends_with(".prisma.part") || name_str.ends_with(".prisma.part.meta") {
                    continue;
                }
                if meta.is_dir() {
                    walk(root, &path, depth + 1, total_bytes, out)?;
                } else if meta.is_file() {
                    if out.len() >= MAX_DIR_FILES {
                        return Err(format!("pasta ultrapassa o limite de {MAX_DIR_FILES} arquivos"));
                    }
                    let rel = path.strip_prefix(root).map_err(|e| e.to_string())?;
                    let rel_str = rel.to_string_lossy().replace('\\', "/");
                    if safe_rel_path(&rel_str).is_none() {
                        continue;
                    }
                    let sz = meta.len();
                    *total_bytes = total_bytes.saturating_add(sz);
                    out.push(DirEntryInfo { rel_path: rel_str, size: sz, modified_unix: modified_unix(&meta) });
                }
            }
            Ok(())
        }
        walk(&canon_root, &canon_root, 1, &mut total_bytes, &mut out)?;
        Ok((total_bytes, out))
    }

    // ---------- Identidade, assinatura, tíquete de sessão e protocolo ----------

    pub(super) fn derive_files_sk(main_sk: &SecretKey) -> SecretKey {
        SecretKey::from_bytes(&blake3::derive_key(KDF_CONTEXT, &main_sk.to_bytes()))
    }

    pub(super) fn my_files_id() -> Option<EndpointId> {
        net::identity().ok().map(|sk| derive_files_sk(&sk).public())
    }

    fn hello_payload(remote_ep: &EndpointId, local_ep: &EndpointId, nonce: &[u8; 16], ack_nonce: Option<&[u8; 16]>) -> Vec<u8> {
        let mut b = Vec::with_capacity(HELLO_DOMAIN.len() + 96);
        b.extend_from_slice(HELLO_DOMAIN);
        b.extend_from_slice(remote_ep.as_bytes());
        b.extend_from_slice(local_ep.as_bytes());
        b.extend_from_slice(nonce);
        if let Some(an) = ack_nonce {
            b.extend_from_slice(an);
        }
        b
    }

    fn ticket_payload(t: &SessionTicket) -> Vec<u8> {
        let mut b = Vec::with_capacity(TICKET_DOMAIN.len() + 256);
        b.extend_from_slice(TICKET_DOMAIN);
        for s in [&t.session_id, &t.host_main_id, &t.peer_main_id, &t.peer_files_id, &t.peer_name] {
            b.extend_from_slice(&(s.len() as u32).to_le_bytes());
            b.extend_from_slice(s.as_bytes());
        }
        b.extend_from_slice(&t.exp_unix.to_le_bytes());
        b
    }

    fn issue_ticket(host_sk: &SecretKey, session_id: &str, peer_main: &EndpointId, peer_files: &EndpointId, peer_name: &str, exp_unix: u64) -> SessionTicket {
        let mut t = SessionTicket {
            session_id: session_id.to_string(),
            host_main_id: net::hex(&host_sk.public()),
            peer_main_id: net::hex(peer_main),
            peer_files_id: net::hex(peer_files),
            peer_name: net::clean_name(peer_name),
            exp_unix,
            sig: String::new(),
        };
        let sig = host_sk.sign(&ticket_payload(&t));
        t.sig = data_encoding::HEXLOWER.encode(&sig.to_bytes());
        t
    }

    fn verify_ticket(t: &SessionTicket, expected_host: &EndpointId, expected_session_id: Option<&str>, now: u64) -> Option<(EndpointId, EndpointId)> {
        if now > t.exp_unix {
            return None;
        }
        if let Some(sid) = expected_session_id {
            if t.session_id != sid {
                return None;
            }
        }
        let host_id = net::id_from_hex(&t.host_main_id)?;
        if host_id != *expected_host {
            return None;
        }
        let peer_main = net::id_from_hex(&t.peer_main_id)?;
        let peer_files = net::id_from_hex(&t.peer_files_id)?;
        let sig_bytes = data_encoding::HEXLOWER_PERMISSIVE.decode(t.sig.as_bytes()).ok()?;
        let sig = Signature::from_bytes(sig_bytes.as_slice().try_into().ok()?);
        host_id.verify(&ticket_payload(t), &sig).ok()?;
        Some((peer_main, peer_files))
    }

    #[derive(Clone, Debug, Serialize, Deserialize)]
    struct WireShareItem {
        id: u64,
        name: String,
        is_dir: bool,
        bytes: u64,
        file_count: u32,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        pre_session: bool,
    }

    #[derive(Clone, Debug, Serialize, Deserialize)]
    struct DirEntryInfo {
        rel_path: String,
        size: u64,
        modified_unix: u64,
    }

    #[derive(Clone, Debug, Serialize, Deserialize)]
    struct RosterPeer {
        main_id: String,
        files_id: String,
        name: String,
        role: String,
    }

    #[derive(Clone, Debug, Serialize, Deserialize)]
    struct SessionTicket {
        session_id: String,
        host_main_id: String,
        peer_main_id: String,
        peer_files_id: String,
        peer_name: String,
        exp_unix: u64,
        sig: String,
    }

    #[derive(Debug, Serialize, Deserialize)]
    #[serde(tag = "op", rename_all = "snake_case")]
    enum StreamReq {
        Hello {
            proto: u32,
            main_id: String,
            name: String,
            nonce: String,
            sig: String,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            ticket: Option<SessionTicket>,
        },
        GetFile {
            share_id: u64,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            rel_path: Option<String>,
            offset: u64,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            prefix_hash: Option<[u8; 32]>,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            expected_size: Option<u64>,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            expected_modified_unix: Option<u64>,
        },
    }

    #[derive(Clone, Debug, Serialize, Deserialize)]
    #[serde(tag = "op", rename_all = "snake_case")]
    enum CtrlMsg {
        HelloAck {
            proto: u32,
            main_id: String,
            name: String,
            nonce: String,
            sig: String,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            ticket: Option<SessionTicket>,
        },
        Redirect {
            files_id: String,
        },
        Rejected {
            reason: String,
        },
        Catalog {
            rev: u64,
            items: Vec<WireShareItem>,
        },
        Roster {
            session_id: String,
            peers: Vec<RosterPeer>,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            your_ticket: Option<SessionTicket>,
        },
        ListDir {
            req_id: u64,
            share_id: u64,
        },
        DirManifest {
            req_id: u64,
            share_id: u64,
            total_bytes: u64,
            files: Vec<DirEntryInfo>,
            done: bool,
        },
        DirErr {
            req_id: u64,
            reason: String,
        },
    }

    #[derive(Debug, Serialize, Deserialize)]
    #[serde(tag = "op", rename_all = "snake_case")]
    enum DataResp {
        FileHead {
            size: u64,
            modified_unix: u64,
            offset: u64,
        },
        FileErr {
            reason: String,
        },
    }

    #[derive(Debug, Serialize, Deserialize)]
    #[serde(tag = "op", rename_all = "snake_case")]
    enum DataTail {
        FileTail { blake3: [u8; 32] },
    }

    #[derive(Debug, Serialize, Deserialize)]
    struct PartMeta {
        share_id: u64,
        rel_path: String,
        size: u64,
        modified_unix: u64,
        written: u64,
    }

    async fn write_ctrl_frame(send: &mut SendStream, msg: &impl Serialize) -> Result<(), String> {
        let body = serde_json::to_vec(msg).map_err(|e| e.to_string())?;
        if body.len() > CONTROL_FRAME_MAX {
            return Err("quadro maior que 256 KiB".into());
        }
        send.write_all(&(body.len() as u32).to_le_bytes()).await.map_err(|e| e.to_string())?;
        send.write_all(&body).await.map_err(|e| e.to_string())?;
        Ok(())
    }

    async fn read_ctrl_frame<T: DeserializeOwned>(recv: &mut RecvStream, max_len: usize) -> Result<Option<T>, String> {
        let mut hdr = [0u8; 4];
        match recv.read_exact(&mut hdr).await {
            Ok(()) => {}
            Err(ReadExactError::FinishedEarly(0)) => return Ok(None),
            Err(e) => return Err(e.to_string()),
        }
        let len = u32::from_le_bytes(hdr) as usize;
        if len == 0 || len > max_len {
            return Err("tamanho de quadro inválido".into());
        }
        let mut buf = vec![0u8; len];
        recv.read_exact(&mut buf).await.map_err(|e| e.to_string())?;
        serde_json::from_slice(&buf).map(Some).map_err(|e| e.to_string())
    }

    fn verify_hex_sig(id: &EndpointId, sig_hex: &str, payload: &[u8]) -> bool {
        let Ok(bytes) = data_encoding::HEXLOWER_PERMISSIVE.decode(sig_hex.as_bytes()) else {
            return false;
        };
        let Ok(arr) = <[u8; 64]>::try_from(bytes.as_slice()) else {
            return false;
        };
        id.verify(payload, &Signature::from_bytes(&arr)).is_ok()
    }

    fn decode_nonce(hex_s: &str) -> Option<[u8; 16]> {
        let b = data_encoding::HEXLOWER_PERMISSIVE.decode(hex_s.as_bytes()).ok()?;
        b.as_slice().try_into().ok()
    }

    fn short_route(full: &str) -> String {
        if full.is_empty() {
            return String::new();
        }
        let low = full.to_ascii_lowercase();
        if low.contains("relé") || low.contains("rele") {
            "relé".into()
        } else if !low.starts_with("direto") {
            "VPN".into()
        } else {
            "direto".into()
        }
    }

    // ---------- Cache em disco e marcas de sessão ----------

    fn cache_path() -> PathBuf {
        user_dir().join("arquivos-pares.tsv")
    }

    pub(super) fn parse_presence_files_id(info: &[u8]) -> Option<EndpointId> {
        let s = std::str::from_utf8(info).ok()?;
        for line in s.lines() {
            if let Some(v) = line.strip_prefix("arquivos=").or_else(|| line.strip_prefix("arquivos\t")) {
                if let Some(id) = net::id_from_hex(v.trim()) {
                    return Some(id);
                }
            }
        }
        None
    }

    fn load_peer_cache() -> HashMap<EndpointId, EndpointId> {
        let Ok(s) = std::fs::read_to_string(cache_path()) else {
            return HashMap::new();
        };
        let mut out = HashMap::new();
        for l in s.lines() {
            let Some((m, f)) = l.split_once('\t') else { continue };
            if let (Some(mid), Some(fid)) = (net::id_from_hex(m.trim()), net::id_from_hex(f.trim())) {
                out.insert(mid, fid);
            }
        }
        out
    }

    fn remember_peer_files_id(main_id: EndpointId, files_id: EndpointId) {
        static CACHE_LOCK: Mutex<()> = Mutex::new(());
        let _g = CACHE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut map = load_peer_cache();
        if map.get(&main_id) == Some(&files_id) {
            return;
        }
        map.insert(main_id, files_id);
        let mut out = String::new();
        for (m, f) in map {
            out += &format!("{}\t{}\n", net::hex(&m), net::hex(&f));
        }
        let _ = std::fs::create_dir_all(user_dir());
        let _ = crate::config::write_safe(&cache_path(), out);
    }

    static TEMP_PEERS: Mutex<Option<HashMap<EndpointId, u64>>> = Mutex::new(None);
    static DOWNLOAD_ONLY_PEERS: Mutex<Option<HashMap<EndpointId, u64>>> = Mutex::new(None);

    fn temp_file_peers_path() -> PathBuf {
        user_dir().join("arquivos-pares-temp.tsv")
    }

    fn load_temp_peers_map(slot: &mut Option<HashMap<EndpointId, u64>>, now: u64) -> &mut HashMap<EndpointId, u64> {
        let map = slot.get_or_insert_with(|| {
            let mut m = HashMap::new();
            if let Ok(s) = std::fs::read_to_string(temp_file_peers_path()) {
                for l in s.lines() {
                    let Some((h, e)) = l.split_once('\t') else { continue };
                    if let (Some(id), Ok(until)) = (net::id_from_hex(h.trim()), e.trim().parse::<u64>()) {
                        if until > now {
                            m.insert(id, until);
                        }
                    }
                }
            }
            m
        });
        map.retain(|_, &mut until| until > now);
        map
    }

    /// Autoriza temporariamente (24 h) pares de amigos do Launcher a baixar arquivos compartilhados.
    fn allow_temp_file_peers(peers: &[EndpointId]) {
        if peers.is_empty() {
            return;
        }
        let mut g = TEMP_PEERS.lock().unwrap_or_else(|e| e.into_inner());
        let now = unix_now();
        let exp = now.saturating_add(24 * 3600);
        let map = load_temp_peers_map(&mut g, now);
        for &p in peers {
            map.insert(p, exp);
        }
        let mut out = String::new();
        for (id, until) in map.iter() {
            out += &format!("{}\t{until}\n", net::hex(id));
        }
        let _ = std::fs::create_dir_all(user_dir());
        let _ = crate::config::write_safe(&temp_file_peers_path(), out);
    }

    /// Autoriza apenas conexão de saída para baixar arquivos de `peer` (sem expor nosso catálogo a ele).
    fn allow_download_only_peer(peer: EndpointId) {
        let mut g = DOWNLOAD_ONLY_PEERS.lock().unwrap_or_else(|e| e.into_inner());
        let now = unix_now();
        let map = g.get_or_insert_with(HashMap::new);
        map.retain(|_, &mut until| until > now);
        map.insert(peer, now.saturating_add(3600));
    }

    fn is_temp_file_peer(peer: &EndpointId) -> bool {
        let mut g = TEMP_PEERS.lock().unwrap_or_else(|e| e.into_inner());
        let now = unix_now();
        load_temp_peers_map(&mut g, now).contains_key(peer)
    }

    fn is_download_only_peer(peer: &EndpointId) -> bool {
        let mut g = DOWNLOAD_ONLY_PEERS.lock().unwrap_or_else(|e| e.into_inner());
        let now = unix_now();
        let Some(map) = g.as_mut() else { return false };
        map.retain(|_, &mut until| until > now);
        map.contains_key(peer)
    }

    pub fn clear_temp_peers() {
        *TEMP_PEERS.lock().unwrap_or_else(|e| e.into_inner()) = Some(HashMap::new());
        *DOWNLOAD_ONLY_PEERS.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let _ = std::fs::remove_file(temp_file_peers_path());
    }

    pub(super) fn remember_presence_files_id(main_id: EndpointId, info: &[u8]) {
        if let Some(fid) = parse_presence_files_id(info) {
            remember_peer_files_id(main_id, fid);
        }
    }

    fn viewing_mark_path() -> PathBuf {
        user_dir().join("assistindo.txt")
    }

    pub struct ViewMarkGuard {
        pid: u32,
        path: PathBuf,
    }

    impl Drop for ViewMarkGuard {
        fn drop(&mut self) {
            if let Ok(text) = std::fs::read_to_string(&self.path) {
                if text.starts_with(&format!("{}\t", self.pid)) {
                    let _ = std::fs::remove_file(&self.path);
                }
            }
        }
    }

    pub(super) fn mark_viewing_host(host_id: &EndpointId, name: &str, route_s: &str) -> ViewMarkGuard {
        let pid = std::process::id();
        let path = viewing_mark_path();
        let _ = std::fs::create_dir_all(user_dir());
        let line = format!("{pid}\t{}\t{}\t{}\n", net::hex(host_id), net::clean_name(name), route_s.replace(['\t', '\r', '\n'], " "));
        let _ = crate::config::write_safe(&path, line);
        ViewMarkGuard { pid, path }
    }

    fn pid_alive(pid: u32) -> bool {
        if pid == 0 {
            return false;
        }
        unsafe {
            let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
                return false;
            };
            let mut code = 0u32;
            let ok = GetExitCodeProcess(h, &mut code).is_ok() && code == STILL_ACTIVE.0 as u32;
            let _ = CloseHandle(HANDLE(h.0));
            ok
        }
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct ViewingHost {
        id: EndpointId,
        name: String,
    }

    fn read_viewing_host() -> Option<ViewingHost> {
        let p = viewing_mark_path();
        let s = std::fs::read_to_string(&p).ok()?;
        let mut parts = s.trim().splitn(4, '\t');
        let pid: u32 = parts.next()?.parse().ok()?;
        if !pid_alive(pid) {
            let _ = std::fs::remove_file(&p);
            return None;
        }
        let id = net::id_from_hex(parts.next()?)?;
        let name = net::clean_name(parts.next()?);
        Some(ViewingHost { id, name })
    }

    /// Handler de `ALPN_FILES` quando recebido no `main_ep` (`net::accept_loop` ou standalone).
    pub(super) async fn handle_redirect(conn: Connection, local_ep: EndpointId) {
        let remote_ep = conn.remote_id();
        let ok = async {
            let (mut send, mut recv) = conn.accept_bi().await.ok()?;
            let Some(StreamReq::Hello { proto: 1, main_id, nonce, sig, .. }) =
                tokio::time::timeout(Duration::from_secs(5), read_ctrl_frame(&mut recv, 8192)).await.ok()?.ok().flatten()
            else {
                return None;
            };
            let peer_id = net::id_from_hex(&main_id)?;
            let nonce_b = decode_nonce(&nonce)?;
            if !verify_hex_sig(&peer_id, &sig, &hello_payload(&remote_ep, &local_ep, &nonce_b, None)) {
                return None;
            }
            let list = net::load();
            if !net::files_allowed_in_list(&list, &peer_id) && !is_temp_file_peer(&peer_id) {
                let _ = write_ctrl_frame(&mut send, &CtrlMsg::Rejected { reason: "sem permissão para arquivos".into() }).await;
                let _ = send.finish();
                let _ = tokio::time::timeout(Duration::from_secs(2), conn.closed()).await;
                return Some(());
            }
            let fid = my_files_id()?;
            let _ = write_ctrl_frame(&mut send, &CtrlMsg::Redirect { files_id: net::hex(&fid) }).await;
            let _ = send.finish();
            let _ = tokio::time::timeout(Duration::from_secs(3), conn.closed()).await;
            Some(())
        }
        .await
        .is_some();
        if !ok {
            conn.close(1u32.into(), b"nao permitido");
        }
    }

    // ---------- Motor isolável de compartilhamento (produção + testes P2P) ----------

    #[derive(Clone)]
    struct SharedEntry {
        id: u64,
        name: String,
        root: PathBuf,
        is_dir: bool,
        bytes: u64,
        file_count: u32,
        pre_session: bool,
        /// `None` = todos os pares autorizados; `Some(ids)` = apenas estes pares (conversa/exclusivo).
        allowed_peers: Option<Vec<EndpointId>>,
    }

    impl SharedEntry {
        fn allows(&self, peer: &EndpointId) -> bool {
            self.allowed_peers.as_ref().is_none_or(|list| list.contains(peer))
        }
    }

    struct ActivePeer {
        main_id: EndpointId,
        files_id: EndpointId,
        conn: Connection,
        stable_id: usize,
        outbound: bool,
        name: String,
        role: String,
        route: String,
        in_session: bool,
        allowed: bool,
        ticket: Option<SessionTicket>,
        catalog: Vec<FileItem>,
        ctrl_tx: tokio::sync::mpsc::Sender<CtrlMsg>,
    }

    struct PendingDir {
        peer_main: EndpointId,
        total_bytes: u64,
        files: Vec<DirEntryInfo>,
        done_tx: Option<oneshot::Sender<Result<(u64, Vec<DirEntryInfo>), String>>>,
    }

    #[derive(Clone)]
    struct PeerAuthInfo {
        main_id: EndpointId,
        allowed: bool,
    }

    #[derive(Clone)]
    struct SessionContext {
        session_id: String,
        is_host: bool,
        host_main_id: Option<EndpointId>,
        guests: HashSet<EndpointId>,
        your_ticket: Option<SessionTicket>,
        roster_peers: Vec<RosterPeer>,
    }

    impl Default for SessionContext {
        fn default() -> Self {
            Self {
                session_id: String::new(),
                is_host: false,
                host_main_id: None,
                guests: HashSet::new(),
                your_ticket: None,
                roster_peers: Vec::new(),
            }
        }
    }

    struct NodeState {
        next_id: u64,
        catalog_rev: u64,
        shares: Vec<SharedEntry>,
        peers: HashMap<EndpointId, ActivePeer>,
        authed_conns: HashMap<usize, PeerAuthInfo>,
        transfers: Vec<FileTransfer>,
        cancels: HashMap<u64, (Arc<AtomicBool>, Arc<Notify>)>,
        pending_dirs: HashMap<u64, PendingDir>,
        session: SessionContext,
        /// Itens já vistos na sessão atual `(peer_main_id, share_id, nome)` para não repetir o aviso.
        prompted_items: HashSet<(EndpointId, u64, String)>,
        peer_catalog_revs: HashMap<EndpointId, u64>,
        incoming_notices: VecDeque<SharedFileNotice>,
    }

    impl NodeState {
        fn wire_items_for(&self, peer: Option<&EndpointId>) -> Vec<WireShareItem> {
            self.shares
                .iter()
                .filter(|s| peer.is_none_or(|p| s.allows(p)))
                .map(|s| WireShareItem {
                    id: s.id,
                    name: s.name.clone(),
                    is_dir: s.is_dir,
                    bytes: s.bytes,
                    file_count: s.file_count,
                    pre_session: s.pre_session,
                })
                .collect()
        }

        fn apply_peer_catalog(&mut self, peer_main: EndpointId, stable_id: usize, rev: u64, items: Vec<WireShareItem>) -> bool {
            let parsed: Vec<(FileItem, bool)> = items
                .into_iter()
                .filter_map(|i| {
                    let name = safe_single_name(&i.name)?.to_string();
                    Some((FileItem { id: i.id, name, is_dir: i.is_dir, bytes: i.bytes, file_count: i.file_count }, i.pre_session))
                })
                .collect();
            let catalog: Vec<FileItem> = parsed.iter().map(|(item, _)| item.clone()).collect();
            let session_active = self.session.is_host || self.session.host_main_id.is_some();
            let meta = self
                .peers
                .get_mut(&peer_main)
                .filter(|p| p.stable_id == stable_id)
                .map(|p| {
                    p.catalog = catalog;
                    (p.in_session, p.allowed, p.name.clone())
                });
            let Some((in_sess, allowed, pname)) = meta else {
                return false;
            };
            if !session_active || !in_sess || !allowed {
                return false;
            }
            if self.peer_catalog_revs.insert(peer_main, rev).is_some_and(|prev| rev < prev) {
                self.prompted_items.retain(|(id, _, _)| *id != peer_main);
            }
            let pid_hex = net::hex(&peer_main);
            let mut new_notice = false;
            for (item, pre_session) in &parsed {
                if !pre_session && self.prompted_items.insert((peer_main, item.id, item.name.clone())) {
                    self.incoming_notices.push_back(SharedFileNotice {
                        peer_id: pid_hex.clone(),
                        peer_name: pname.clone(),
                        share_id: item.id,
                        name: item.name.clone(),
                        is_dir: item.is_dir,
                    });
                    new_notice = true;
                }
            }
            new_notice
        }

        fn drain_pending_dirs(&mut self, peer_main: &EndpointId) -> Vec<oneshot::Sender<Result<(u64, Vec<DirEntryInfo>), String>>> {
            let keys: Vec<u64> = self
                .pending_dirs
                .iter()
                .filter_map(|(k, pd)| (pd.peer_main == *peer_main).then_some(*k))
                .collect();
            let mut failed = Vec::new();
            for k in keys {
                if let Some(mut pd) = self.pending_dirs.remove(&k) {
                    if let Some(tx) = pd.done_tx.take() {
                        failed.push(tx);
                    }
                }
            }
            failed
        }
    }

    type AuthHook = Arc<dyn Fn(&EndpointId, Option<&SessionTicket>, &SessionContext) -> Option<(String, bool, bool)> + Send + Sync>;
    type WakeHook = Arc<dyn Fn() + Send + Sync>;

    struct FilesNode {
        main_sk: SecretKey,
        files_sk: SecretKey,
        my_name: Arc<Mutex<String>>,
        auth: AuthHook,
        on_wake: WakeHook,
        roster_wake: AtomicBool,
        data_sem: Arc<Semaphore>,
        state: Mutex<NodeState>,
        #[cfg(test)]
        corrupt_next_tail: AtomicBool,
    }

    fn prune_transfers(list: &mut Vec<FileTransfer>) {
        let inactive = list.iter().filter(|t| !matches!(t.state, FileTransferState::Running | FileTransferState::Queued)).count();
        if inactive <= MAX_HISTORY_TRANSFERS {
            return;
        }
        let mut to_drop = inactive - MAX_HISTORY_TRANSFERS;
        list.retain(|t| {
            if to_drop > 0 && !matches!(t.state, FileTransferState::Running | FileTransferState::Queued) {
                to_drop -= 1;
                false
            } else {
                true
            }
        });
    }

    impl FilesNode {
        fn new(main_sk: SecretKey, name: String, auth: AuthHook, on_wake: WakeHook) -> Arc<Self> {
            let files_sk = derive_files_sk(&main_sk);
            Arc::new(Self {
                main_sk,
                files_sk,
                my_name: Arc::new(Mutex::new(net::clean_name(&name))),
                auth,
                on_wake,
                roster_wake: AtomicBool::new(false),
                data_sem: Arc::new(Semaphore::new(MAX_CONCURRENT_STREAMS)),
                state: Mutex::new(NodeState {
                    next_id: 1,
                    catalog_rev: 1,
                    shares: Vec::new(),
                    peers: HashMap::new(),
                    authed_conns: HashMap::new(),
                    transfers: Vec::new(),
                    cancels: HashMap::new(),
                    pending_dirs: HashMap::new(),
                    session: SessionContext::default(),
                    prompted_items: HashSet::new(),
                    peer_catalog_revs: HashMap::new(),
                    incoming_notices: VecDeque::new(),
                }),
                #[cfg(test)]
                corrupt_next_tail: AtomicBool::new(false),
            })
        }

        fn files_id(&self) -> EndpointId {
            self.files_sk.public()
        }

        fn main_id(&self) -> EndpointId {
            self.main_sk.public()
        }

        fn catalog_wire_for(&self, peer: Option<&EndpointId>) -> (u64, Vec<WireShareItem>) {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (st.catalog_rev, st.wire_items_for(peer))
        }

        fn add_paths(&self, paths: &[String]) -> Result<usize, String> {
            self.add_paths_with_peers(paths, None, false).map(|v| v.len())
        }

        fn add_paths_with_peers(&self, paths: &[String], allowed: Option<Vec<EndpointId>>, exclusive: bool) -> Result<Vec<FileItem>, String> {
            let mut added_entries = Vec::new();
            for raw in paths {
                let p = Path::new(raw);
                let meta = std::fs::symlink_metadata(p).map_err(|_| format!("não achei: {raw}"))?;
                if meta.file_type().is_symlink() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0) {
                    return Err("atalhos e junções não são permitidos".into());
                }
                let canon = canonical_no_reparse(p).map_err(|e| e.to_string())?;
                let is_dir = meta.is_dir();
                let name = p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .or_else(|| canon.file_name().and_then(|n| n.to_str()))
                    .and_then(safe_single_name)
                    .ok_or_else(|| "nome de arquivo ou pasta inválido".to_string())?
                    .to_string();
                let (bytes, file_count) = if is_dir {
                    let (b, files) = scan_dir(&canon)?;
                    (b, files.len() as u32)
                } else if meta.is_file() {
                    (meta.len(), 1)
                } else {
                    return Err("item inválido para compartilhar".into());
                };
                added_entries.push((name, canon, is_dir, bytes, file_count));
            }
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let mut changed = false;
            let mut out_items = Vec::new();
            let mut new_entries = Vec::new();
            for entry in added_entries {
                if let Some(existing) = st.shares.iter_mut().find(|s| s.root == entry.1) {
                    // Com `exclusive`, restringe ao conjunto pedido; senão, amplia os pares permitidos.
                    if exclusive {
                        if existing.allowed_peers != allowed {
                            existing.allowed_peers = allowed.clone();
                            changed = true;
                        }
                    } else {
                        match (&mut existing.allowed_peers, &allowed) {
                            (Some(_), None) => {
                                existing.allowed_peers = None;
                                changed = true;
                            }
                            (Some(cur), Some(extra)) => {
                                for id in extra {
                                    if !cur.contains(id) {
                                        cur.push(*id);
                                        changed = true;
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    out_items.push(FileItem {
                        id: existing.id,
                        name: existing.name.clone(),
                        is_dir: existing.is_dir,
                        bytes: existing.bytes,
                        file_count: existing.file_count,
                    });
                } else if !new_entries.iter().any(|n: &(_, PathBuf, _, _, _)| n.1 == entry.1) {
                    new_entries.push(entry);
                }
            }
            if st.shares.len() + new_entries.len() > MAX_CATALOG_ITEMS {
                return Err(format!("limite de {MAX_CATALOG_ITEMS} itens compartilhados"));
            }
            let pre_session = !(st.session.is_host || st.session.host_main_id.is_some());
            for (name, root, is_dir, bytes, file_count) in new_entries {
                let id = st.next_id;
                st.next_id += 1;
                out_items.push(FileItem { id, name: name.clone(), is_dir, bytes, file_count });
                st.shares.push(SharedEntry {
                    id,
                    name,
                    root,
                    is_dir,
                    bytes,
                    file_count,
                    pre_session,
                    allowed_peers: allowed.clone(),
                });
                changed = true;
            }
            if changed {
                st.catalog_rev += 1;
                self.broadcast_catalog_locked(&st);
                drop(st);
                (self.on_wake)();
            }
            Ok(out_items)
        }

        fn remove_item(&self, id: u64) -> Result<(), String> {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let before = st.shares.len();
            st.shares.retain(|s| s.id != id);
            if st.shares.len() == before {
                return Err("item não encontrado".into());
            }
            st.catalog_rev += 1;
            self.broadcast_catalog_locked(&st);
            drop(st);
            (self.on_wake)();
            Ok(())
        }

        fn clear_shares(&self) {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.shares.is_empty() {
                return;
            }
            st.shares.clear();
            st.catalog_rev += 1;
            self.broadcast_catalog_locked(&st);
            drop(st);
            (self.on_wake)();
        }

        fn broadcast_catalog_locked(&self, st: &NodeState) {
            for p in st.peers.values().filter(|p| p.allowed) {
                let msg = CtrlMsg::Catalog { rev: st.catalog_rev, items: st.wire_items_for(Some(&p.main_id)) };
                let _ = p.ctrl_tx.try_send(msg);
            }
        }

        fn broadcast_roster(&self) {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if !st.session.is_host {
                return;
            }
            if st.session.session_id.is_empty() {
                st.session.session_id = data_encoding::HEXLOWER.encode(&net::random::<16>());
            }
            let session_id = st.session.session_id.clone();
            let my_id = self.main_id();
            let my_fid = self.files_id();
            let my_name = self.my_name.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let mut peers = vec![RosterPeer {
                main_id: net::hex(&my_id),
                files_id: net::hex(&my_fid),
                name: my_name,
                role: "Host".into(),
            }];
            let mut targets = Vec::new();
            for p in st.peers.values() {
                if st.session.guests.contains(&p.main_id) && p.allowed {
                    peers.push(RosterPeer {
                        main_id: net::hex(&p.main_id),
                        files_id: net::hex(&p.files_id),
                        name: p.name.clone(),
                        role: "Visitante".into(),
                    });
                    targets.push((p.main_id, p.files_id, p.name.clone(), p.ctrl_tx.clone()));
                }
            }
            let exp = unix_now().saturating_add(TICKET_TTL_SECS);
            for (mid, fid, name, tx) in targets {
                let ticket = issue_ticket(&self.main_sk, &session_id, &mid, &fid, &name, exp);
                let _ = tx.try_send(CtrlMsg::Roster { session_id: session_id.clone(), peers: peers.clone(), your_ticket: Some(ticket) });
            }
        }

        fn cancel_transfer(&self, transfer_id: u64) -> Result<(), String> {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some((flag, notify)) = st.cancels.get(&transfer_id).cloned() else {
                if let Some(t) = st.transfers.iter().find(|t| t.id == transfer_id) {
                    if !matches!(t.state, FileTransferState::Running | FileTransferState::Queued) {
                        return Ok(());
                    }
                }
                return Err("transferência não encontrada".into());
            };
            drop(st);
            flag.store(true, Ordering::Release);
            notify.notify_waiters();
            Ok(())
        }

        fn disconnect_all_peers(&self) {
            let conns: Vec<Connection> = {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                for (_, (flag, notify)) in st.cancels.drain() {
                    flag.store(true, Ordering::Release);
                    notify.notify_waiters();
                }
                st.authed_conns.clear();
                st.peers.drain().map(|(_, p)| p.conn).collect()
            };
            for c in conns {
                c.close(0u32.into(), b"desligado");
            }
        }

        #[allow(clippy::too_many_arguments)]
        fn register_authed_peer(
            &self,
            conn: Connection,
            main_id: EndpointId,
            files_id: EndpointId,
            outbound: bool,
            name: String,
            role: String,
            in_session: bool,
            allowed: bool,
            ticket: Option<SessionTicket>,
            ctrl_tx: tokio::sync::mpsc::Sender<CtrlMsg>,
        ) -> bool {
            let stable_id = conn.stable_id();
            let route_s = short_route(&route::route_of(&conn));
            let old_conn = {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(prev) = st.peers.get(&main_id) {
                    if prev.stable_id != stable_id && prev.conn.close_reason().is_none() && prev.outbound != outbound {
                        // Desempate determinístico quando os dois PCs discam um para o outro ao mesmo tempo.
                        let keep_outbound = self.main_id() > main_id;
                        if outbound != keep_outbound {
                            return false;
                        }
                    }
                }
                st.authed_conns.insert(stable_id, PeerAuthInfo { main_id, allowed });
                let prev = st.peers.insert(
                    main_id,
                    ActivePeer {
                        main_id,
                        files_id,
                        conn,
                        stable_id,
                        outbound,
                        name,
                        role,
                        route: route_s,
                        in_session,
                        allowed,
                        ticket,
                        catalog: Vec::new(),
                        ctrl_tx,
                    },
                );
                prev.filter(|p| p.stable_id != stable_id).map(|p| p.conn)
            };
            if let Some(old) = old_conn {
                old.close(0u32.into(), b"substituida");
            }
            (self.on_wake)();
            true
        }

        fn unregister_peer(&self, main_id: &EndpointId, stable_id: usize) {
            let mut failed = Vec::new();
            {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                st.authed_conns.remove(&stable_id);
                if st.peers.get(main_id).is_some_and(|p| p.stable_id == stable_id) {
                    st.peers.remove(main_id);
                    failed = st.drain_pending_dirs(main_id);
                }
            }
            for tx in failed {
                let _ = tx.send(Err("computador desconectado".into()));
            }
            (self.on_wake)();
        }

        fn spawn_data_accept(self: &Arc<Self>, conn: Connection) -> tokio::task::JoinHandle<()> {
            let me = self.clone();
            tokio::spawn(async move {
                while let Ok((mut send, mut recv)) = conn.accept_bi().await {
                    let me2 = me.clone();
                    let c = conn.clone();
                    tokio::spawn(async move {
                        let Ok(Some(req)) = read_ctrl_frame::<StreamReq>(&mut recv, CONTROL_FRAME_MAX).await else {
                            return;
                        };
                        match req {
                            StreamReq::GetFile { share_id, rel_path, offset, prefix_hash, expected_size, expected_modified_unix } => {
                                me2.serve_get_file(c, send, recv, share_id, rel_path, offset, prefix_hash, expected_size, expected_modified_unix).await;
                            }
                            StreamReq::Hello { .. } => {
                                let _ = write_ctrl_frame(&mut send, &DataResp::FileErr { reason: "hello duplicado".into() }).await;
                                let _ = send.finish();
                            }
                        }
                    });
                }
            })
        }

        async fn connect_peer(self: Arc<Self>, ep: &Endpoint, target: impl Into<iroh::EndpointAddr>, expected_main: Option<EndpointId>) -> Result<(), String> {
            let addr: iroh::EndpointAddr = target.into();
            let target_files_id = addr.id;
            let conn = tokio::time::timeout(Duration::from_secs(12), ep.connect(addr, ALPN_FILES))
                .await
                .map_err(|_| "tempo esgotado ao conectar".to_string())?
                .map_err(|e| e.to_string())?;
            let (mut send, mut recv) = conn.open_bi().await.map_err(|e| e.to_string())?;
            let nonce = net::random::<16>();
            let my_ticket = self.state.lock().unwrap_or_else(|e| e.into_inner()).session.your_ticket.clone();
            let sig = self.main_sk.sign(&hello_payload(&ep.id(), &target_files_id, &nonce, None));
            let my_name = self.my_name.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let hello = StreamReq::Hello {
                proto: 1,
                main_id: net::hex(&self.main_id()),
                name: my_name,
                nonce: data_encoding::HEXLOWER.encode(&nonce),
                sig: data_encoding::HEXLOWER.encode(&sig.to_bytes()),
                ticket: my_ticket,
            };
            write_ctrl_frame(&mut send, &hello).await?;

            let Some(CtrlMsg::HelloAck { proto: 1, main_id, name, nonce: ack_nonce_hex, sig: ack_sig, ticket: peer_ticket }) =
                tokio::time::timeout(Duration::from_secs(10), read_ctrl_frame(&mut recv, CONTROL_FRAME_MAX)).await.map_err(|_| "sem resposta HelloAck".to_string())??
            else {
                conn.close(1u32.into(), b"hello invalido");
                return Err("resposta HelloAck inválida".into());
            };
            let peer_main = net::id_from_hex(&main_id).ok_or_else(|| "main_id inválido".to_string())?;
            if expected_main.is_some_and(|m| m != peer_main) {
                conn.close(1u32.into(), b"identidade divergente");
                return Err("identidade do par não confere".into());
            }
            let ack_nonce = decode_nonce(&ack_nonce_hex).ok_or_else(|| "nonce inválido".to_string())?;
            if !verify_hex_sig(&peer_main, &ack_sig, &hello_payload(&target_files_id, &ep.id(), &nonce, Some(&ack_nonce))) {
                conn.close(1u32.into(), b"assinatura invalida");
                return Err("assinatura HelloAck inválida".into());
            }
            let session_snap = self.state.lock().unwrap_or_else(|e| e.into_inner()).session.clone();
            let Some((role, in_session, allowed)) = (self.auth)(&peer_main, peer_ticket.as_ref(), &session_snap) else {
                conn.close(1u32.into(), b"nao autorizado");
                return Err("par não autorizado para arquivos".into());
            };
            let accept_task = self.spawn_data_accept(conn.clone());
            self.run_ctrl_loop(conn, send, recv, peer_main, target_files_id, true, net::clean_name(&name), role, in_session, allowed, peer_ticket).await;
            accept_task.abort();
            Ok(())
        }

        async fn handle_incoming(self: Arc<Self>, ep_id: EndpointId, conn: Connection) {
            let remote_ep = conn.remote_id();
            while let Ok((mut send, mut recv)) = conn.accept_bi().await {
                let me = self.clone();
                let c = conn.clone();
                tokio::spawn(async move {
                    let req = match read_ctrl_frame::<StreamReq>(&mut recv, CONTROL_FRAME_MAX).await {
                        Ok(Some(r)) => r,
                        _ => return,
                    };
                    match req {
                        StreamReq::Hello { proto: 1, main_id, name, nonce, sig, ticket } => {
                            let Some(peer_main) = net::id_from_hex(&main_id) else {
                                c.close(1u32.into(), b"id invalido");
                                return;
                            };
                            let Some(nonce_b) = decode_nonce(&nonce) else {
                                c.close(1u32.into(), b"nonce invalido");
                                return;
                            };
                            if !verify_hex_sig(&peer_main, &sig, &hello_payload(&remote_ep, &ep_id, &nonce_b, None)) {
                                c.close(1u32.into(), b"assinatura invalida");
                                return;
                            }
                            let session_snap = me.state.lock().unwrap_or_else(|e| e.into_inner()).session.clone();
                            let Some((role, in_session, allowed)) = (me.auth)(&peer_main, ticket.as_ref(), &session_snap) else {
                                let _ = write_ctrl_frame(&mut send, &CtrlMsg::Rejected { reason: "sem permissão para arquivos".into() }).await;
                                let _ = send.finish();
                                let _ = tokio::time::timeout(Duration::from_secs(2), c.closed()).await;
                                c.close(1u32.into(), b"nao autorizado");
                                return;
                            };
                            if !allowed {
                                let _ = write_ctrl_frame(&mut send, &CtrlMsg::Rejected { reason: "permissão Arquivos desativada no host".into() }).await;
                                let _ = send.finish();
                                let _ = tokio::time::timeout(Duration::from_secs(2), c.closed()).await;
                                c.close(1u32.into(), b"sem permissao");
                                return;
                            }
                            let ack_nonce = net::random::<16>();
                            let ack_sig = me.main_sk.sign(&hello_payload(&ep_id, &remote_ep, &nonce_b, Some(&ack_nonce)));
                            let my_name = me.my_name.lock().unwrap_or_else(|e| e.into_inner()).clone();
                            let my_ticket = session_snap.your_ticket;
                            let ack = CtrlMsg::HelloAck {
                                proto: 1,
                                main_id: net::hex(&me.main_id()),
                                name: my_name,
                                nonce: data_encoding::HEXLOWER.encode(&ack_nonce),
                                sig: data_encoding::HEXLOWER.encode(&ack_sig.to_bytes()),
                                ticket: my_ticket,
                            };
                            if write_ctrl_frame(&mut send, &ack).await.is_err() {
                                return;
                            }
                            me.run_ctrl_loop(c, send, recv, peer_main, remote_ep, false, net::clean_name(&name), role, in_session, allowed, ticket).await;
                        }
                        StreamReq::Hello { .. } => c.close(1u32.into(), b"proto desconhecido"),
                        StreamReq::GetFile { share_id, rel_path, offset, prefix_hash, expected_size, expected_modified_unix } => {
                            me.serve_get_file(c, send, recv, share_id, rel_path, offset, prefix_hash, expected_size, expected_modified_unix).await;
                        }
                    }
                });
            }
        }

        #[allow(clippy::too_many_arguments)]
        async fn run_ctrl_loop(
            self: Arc<Self>,
            conn: Connection,
            mut send: SendStream,
            mut recv: RecvStream,
            peer_main: EndpointId,
            peer_files: EndpointId,
            outbound: bool,
            peer_name: String,
            role: String,
            in_session: bool,
            allowed: bool,
            ticket: Option<SessionTicket>,
        ) {
            let (ctrl_tx, mut ctrl_rx) = tokio::sync::mpsc::channel::<CtrlMsg>(32);
            let stable_id = conn.stable_id();
            if !self.register_authed_peer(conn.clone(), peer_main, peer_files, outbound, peer_name.clone(), role, in_session, allowed, ticket, ctrl_tx.clone()) {
                conn.close(0u32.into(), b"duplicada");
                return;
            }

            if allowed {
                let (rev, items) = self.catalog_wire_for(Some(&peer_main));
                let _ = ctrl_tx.try_send(CtrlMsg::Catalog { rev, items });
            }
            self.broadcast_roster();

            let writer = tokio::spawn(async move {
                while let Some(msg) = ctrl_rx.recv().await {
                    if write_ctrl_frame(&mut send, &msg).await.is_err() {
                        break;
                    }
                }
            });

            loop {
                let msg = match read_ctrl_frame::<CtrlMsg>(&mut recv, CONTROL_FRAME_MAX).await {
                    Ok(Some(m)) => m,
                    _ => break,
                };
                match msg {
                    CtrlMsg::Catalog { rev, items } => {
                        let new_notice = self
                            .state
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .apply_peer_catalog(peer_main, stable_id, rev, items);
                        if new_notice {
                            emit_wake_ex(true);
                        }
                        (self.on_wake)();
                    }
                    CtrlMsg::Roster { session_id, peers, your_ticket } => {
                        let valid_ticket = your_ticket.filter(|t| {
                            let expected_host = self.state.lock().unwrap_or_else(|e| e.into_inner()).session.host_main_id;
                            expected_host.and_then(|h| verify_ticket(t, &h, Some(&session_id), unix_now())).is_some()
                        });
                        {
                            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                            if st.session.host_main_id == Some(peer_main) {
                                st.session.session_id = session_id;
                                st.session.roster_peers = peers;
                                st.session.your_ticket = valid_ticket;
                                let host_id = st.session.host_main_id;
                                let roster_ids: HashSet<String> = st.session.roster_peers.iter().map(|r| r.main_id.clone()).collect();
                                for p in st.peers.values_mut() {
                                    p.in_session = host_id == Some(p.main_id) || roster_ids.contains(&net::hex(&p.main_id));
                                }
                                self.roster_wake.store(true, Ordering::Release);
                            }
                        }
                        (self.on_wake)();
                    }
                    CtrlMsg::ListDir { req_id, share_id } => {
                        let is_allowed = self
                            .state
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .peers
                            .get(&peer_main)
                            .is_some_and(|p| p.stable_id == stable_id && p.allowed);
                        if !is_allowed {
                            let _ = ctrl_tx.try_send(CtrlMsg::DirErr { req_id, reason: "não autorizado".into() });
                            continue;
                        }
                        let entry = self
                            .state
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .shares
                            .iter()
                            .find(|s| s.id == share_id && s.is_dir && s.allows(&peer_main))
                            .cloned();
                        let tx = ctrl_tx.clone();
                        tokio::task::spawn_blocking(move || match entry {
                            None => {
                                let _ = tx.blocking_send(CtrlMsg::DirErr { req_id, reason: "pasta compartilhada não encontrada".into() });
                            }
                            Some(e) => match scan_dir(&e.root) {
                                Err(err) => {
                                    let _ = tx.blocking_send(CtrlMsg::DirErr { req_id, reason: err });
                                }
                                Ok((total_bytes, files)) => {
                                    if files.is_empty() {
                                        let _ = tx.blocking_send(CtrlMsg::DirManifest { req_id, share_id, total_bytes, files: Vec::new(), done: true });
                                        return;
                                    }
                                    let mut idx = 0usize;
                                    while idx < files.len() {
                                        let mut batch = Vec::new();
                                        let mut approx_bytes = 256usize;
                                        while idx < files.len() {
                                            let item_len = files[idx].rel_path.len() + 64;
                                            if !batch.is_empty() && approx_bytes + item_len > DIR_CHUNK_TARGET_BYTES {
                                                break;
                                            }
                                            approx_bytes += item_len;
                                            batch.push(files[idx].clone());
                                            idx += 1;
                                        }
                                        let done = idx >= files.len();
                                        if tx.blocking_send(CtrlMsg::DirManifest { req_id, share_id, total_bytes, files: batch, done }).is_err() {
                                            break;
                                        }
                                    }
                                }
                            },
                        });
                    }
                    CtrlMsg::DirManifest { req_id, total_bytes, mut files, done, .. } => {
                        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(p) = st.pending_dirs.get_mut(&req_id) {
                            if p.total_bytes == 0 {
                                p.total_bytes = total_bytes;
                            }
                            for f in files.drain(..) {
                                if safe_rel_path(&f.rel_path).is_some() && p.files.len() < MAX_DIR_FILES {
                                    p.files.push(f);
                                }
                            }
                            if done {
                                if let Some(mut pd) = st.pending_dirs.remove(&req_id) {
                                    if let Some(tx) = pd.done_tx.take() {
                                        let _ = tx.send(Ok((pd.total_bytes, pd.files)));
                                    }
                                }
                            }
                        }
                    }
                    CtrlMsg::DirErr { req_id, reason } => {
                        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(mut pd) = st.pending_dirs.remove(&req_id) {
                            if let Some(tx) = pd.done_tx.take() {
                                let _ = tx.send(Err(reason));
                            }
                        }
                    }
                    _ => {}
                }
            }

            writer.abort();
            self.unregister_peer(&peer_main, stable_id);
        }

        async fn serve_get_file(
            self: Arc<Self>,
            conn: Connection,
            mut send: SendStream,
            mut recv: RecvStream,
            share_id: u64,
            rel_path: Option<String>,
            offset: u64,
            prefix_hash: Option<[u8; 32]>,
            expected_size: Option<u64>,
            expected_modified_unix: Option<u64>,
        ) {
            let auth = self.state.lock().unwrap_or_else(|e| e.into_inner()).authed_conns.get(&conn.stable_id()).cloned();
            let Some(auth) = auth.filter(|a| a.allowed) else {
                let _ = write_ctrl_frame(&mut send, &DataResp::FileErr { reason: "não autorizado".into() }).await;
                let _ = send.finish();
                return;
            };
            let entry = self
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .shares
                .iter()
                .find(|s| s.id == share_id && s.allows(&auth.main_id))
                .cloned();
            let Some(entry) = entry else {
                let _ = write_ctrl_frame(&mut send, &DataResp::FileErr { reason: "item compartilhado não encontrado".into() }).await;
                let _ = send.finish();
                return;
            };
            let Ok(_permit) = self.data_sem.clone().acquire_owned().await else { return };

            let prep_root = entry.root.clone();
            let prep_is_dir = entry.is_dir;
            let prep_rel = rel_path.clone();
            let prep = tokio::task::spawn_blocking(move || -> Result<(File, u64, u64, u64, blake3::Hasher, Box<[u8]>), String> {
                let mut file = safe_open_shared_file(&prep_root, prep_is_dir, prep_rel.as_deref()).map_err(|e| e.to_string())?;
                let meta = file.metadata().map_err(|_| "erro ao ler arquivo".to_string())?;
                let size = meta.len();
                let mod_u = modified_unix(&meta);
                let mut full_hasher = blake3::Hasher::new();
                let mut buf = vec![0u8; CHUNK_SIZE].into_boxed_slice();
                let mut actual_offset = 0u64;

                if offset > 0 && offset <= size && prefix_hash.is_some() && expected_size.is_none_or(|s| s == size) && expected_modified_unix.is_none_or(|m| m == mod_u) {
                    let mut left = offset;
                    let mut ok_prefix = true;
                    while left > 0 {
                        let want = (left as usize).min(buf.len());
                        match file.read(&mut buf[..want]) {
                            Ok(0) | Err(_) => {
                                ok_prefix = false;
                                break;
                            }
                            Ok(n) => {
                                full_hasher.update(&buf[..n]);
                                left -= n as u64;
                            }
                        }
                    }
                    if ok_prefix && Some(*full_hasher.finalize().as_bytes()) == prefix_hash {
                        actual_offset = offset;
                    } else {
                        full_hasher = blake3::Hasher::new();
                        let _ = file.seek(SeekFrom::Start(0));
                    }
                }
                Ok((file, size, mod_u, actual_offset, full_hasher, buf))
            })
            .await;

            let (file, size, mod_u, actual_offset, full_hasher, buf) = match prep {
                Ok(Ok(v)) => v,
                Ok(Err(e)) => {
                    let _ = write_ctrl_frame(&mut send, &DataResp::FileErr { reason: e }).await;
                    let _ = send.finish();
                    return;
                }
                Err(e) => {
                    let _ = write_ctrl_frame(&mut send, &DataResp::FileErr { reason: e.to_string() }).await;
                    let _ = send.finish();
                    return;
                }
            };
            let mut io_state = Some((file, buf, full_hasher));

            if write_ctrl_frame(&mut send, &DataResp::FileHead { size, modified_unix: mod_u, offset: actual_offset }).await.is_err() {
                return;
            }

            let cancel_flag = Arc::new(AtomicBool::new(false));
            let cancel_notify = Arc::new(Notify::new());
            let tx_name = match &rel_path {
                Some(r) => format!("{}/{r}", entry.name),
                None => entry.name.clone(),
            };
            let tx_id = {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let id = st.next_id;
                st.next_id += 1;
                st.cancels.insert(id, (cancel_flag.clone(), cancel_notify.clone()));
                st.transfers.push(FileTransfer {
                    id,
                    peer_id: net::hex(&auth.main_id),
                    share_id,
                    name: tx_name,
                    upload: true,
                    state: FileTransferState::Running,
                    done_bytes: actual_offset,
                    total_bytes: size,
                    rate_bps: 0,
                    dest: None,
                    error: None,
                });
                prune_transfers(&mut st.transfers);
                id
            };
            (self.on_wake)();

            let mut remaining = size.saturating_sub(actual_offset);
            let mut done = actual_offset;
            let mut rate_t = Instant::now();
            let mut rate_b = 0u64;
            let mut final_err: Option<String> = None;

            while remaining > 0 {
                if cancel_flag.load(Ordering::Acquire) {
                    let _ = send.reset(1u32.into());
                    let _ = recv.stop(1u32.into());
                    final_err = Some("cancelado".into());
                    break;
                }
                let (mut f, mut b, mut h) = io_state.take().expect("io_state");
                let want = (remaining as usize).min(b.len());
                let read_res = tokio::task::spawn_blocking(move || {
                    let n = f.read(&mut b[..want]);
                    if let Ok(k) = &n {
                        if *k > 0 {
                            h.update(&b[..*k]);
                        }
                    }
                    (f, b, h, n)
                })
                .await;
                let n = match read_res {
                    Ok((f, b, h, Ok(0))) => {
                        io_state = Some((f, b, h));
                        let _ = send.reset(2u32.into());
                        final_err = Some("arquivo mudou durante envio".into());
                        break;
                    }
                    Ok((f, b, h, Ok(n))) => {
                        io_state = Some((f, b, h));
                        n
                    }
                    Ok((f, b, h, Err(e))) => {
                        io_state = Some((f, b, h));
                        let _ = send.reset(2u32.into());
                        final_err = Some(e.to_string());
                        break;
                    }
                    Err(e) => {
                        let _ = send.reset(2u32.into());
                        final_err = Some(e.to_string());
                        break;
                    }
                };
                let write_res = {
                    let buf_ref = &io_state.as_ref().expect("io_state").1;
                    tokio::select! {
                        r = send.write_all(&buf_ref[..n]) => Some(r),
                        _ = cancel_notify.notified() => None,
                    }
                };
                match write_res {
                    None => {
                        let _ = send.reset(1u32.into());
                        let _ = recv.stop(1u32.into());
                        final_err = Some("cancelado".into());
                        break;
                    }
                    Some(Err(e)) => {
                        final_err = Some(e.to_string());
                        break;
                    }
                    Some(Ok(())) => {}
                }
                remaining -= n as u64;
                done += n as u64;
                rate_b += n as u64;
                let elapsed = rate_t.elapsed();
                if elapsed >= Duration::from_millis(250) {
                    let bps = ((rate_b as f64) / elapsed.as_secs_f64()) as u64;
                    rate_t = Instant::now();
                    rate_b = 0;
                    let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(t) = st.transfers.iter_mut().find(|t| t.id == tx_id) {
                        t.done_bytes = done;
                        t.rate_bps = bps;
                    }
                    drop(st);
                    (self.on_wake)();
                }
            }
            let final_hasher = io_state.map(|(_f, _b, h)| h);

            if final_err.is_none() {
                if let Some(full_hasher) = final_hasher {
                    #[cfg_attr(not(test), allow(unused_mut))]
                    let mut hash = *full_hasher.finalize().as_bytes();
                    #[cfg(test)]
                    if self.corrupt_next_tail.swap(false, Ordering::AcqRel) {
                        hash[0] ^= 0xFF;
                    }
                    if let Err(e) = write_ctrl_frame(&mut send, &DataTail::FileTail { blake3: hash }).await {
                        final_err = Some(e);
                    } else {
                        let _ = send.finish();
                        let _ = tokio::time::timeout(Duration::from_secs(3), send.stopped()).await;
                    }
                }
            }

            {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                st.cancels.remove(&tx_id);
                if let Some(t) = st.transfers.iter_mut().find(|t| t.id == tx_id) {
                    match final_err {
                        None => {
                            t.done_bytes = size;
                            t.rate_bps = 0;
                            t.state = FileTransferState::Done;
                        }
                        Some(ref e) if e == "cancelado" => {
                            t.done_bytes = done;
                            t.rate_bps = 0;
                            t.state = FileTransferState::Canceled;
                        }
                        Some(e) => {
                            t.done_bytes = done;
                            t.rate_bps = 0;
                            t.state = FileTransferState::Failed;
                            t.error = Some(e);
                        }
                    }
                }
                prune_transfers(&mut st.transfers);
            }
            (self.on_wake)();
        }

        async fn list_remote_dir(self: &Arc<Self>, peer_main: &EndpointId, share_id: u64) -> Result<(u64, Vec<DirEntryInfo>), String> {
            let (ctrl_tx, req_id, rx) = {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let Some(peer) = st.peers.get(peer_main) else {
                    return Err("computador desconectado".into());
                };
                let ctrl_tx = peer.ctrl_tx.clone();
                let req_id = st.next_id;
                st.next_id += 1;
                let (done_tx, rx) = oneshot::channel();
                st.pending_dirs.insert(req_id, PendingDir { peer_main: *peer_main, total_bytes: 0, files: Vec::new(), done_tx: Some(done_tx) });
                (ctrl_tx, req_id, rx)
            };
            ctrl_tx.send(CtrlMsg::ListDir { req_id, share_id }).await.map_err(|_| "canal fechado".to_string())?;
            match tokio::time::timeout(Duration::from_secs(30), rx).await {
                Ok(Ok(r)) => r,
                Ok(Err(_)) => Err("listagem cancelada".into()),
                Err(_) => {
                    self.state.lock().unwrap_or_else(|e| e.into_inner()).pending_dirs.remove(&req_id);
                    Err("tempo esgotado listando pasta".into())
                }
            }
        }

        fn try_load_resume(part_path: &Path, meta_path: &Path, share_id: u64, rel_key: &str) -> Option<(u64, u64, u64, [u8; 32], blake3::Hasher)> {
            if crate::sys::is_link(part_path) || crate::sys::is_link(meta_path) {
                return None;
            }
            let raw = std::fs::read(meta_path).ok()?;
            let meta: PartMeta = serde_json::from_slice(&raw).ok()?;
            if meta.share_id != share_id || meta.rel_path != rel_key || meta.written == 0 || meta.written > meta.size {
                return None;
            }
            let part_meta = std::fs::symlink_metadata(part_path).ok()?;
            if part_meta.len() < meta.written {
                return None;
            }
            let mut f = File::open(part_path).ok()?;
            let mut hasher = blake3::Hasher::new();
            let mut buf = vec![0u8; CHUNK_SIZE].into_boxed_slice();
            let mut left = meta.written;
            while left > 0 {
                let want = (left as usize).min(buf.len());
                let n = f.read(&mut buf[..want]).ok()?;
                if n == 0 {
                    return None;
                }
                hasher.update(&buf[..n]);
                left -= n as u64;
            }
            let digest = *hasher.finalize().as_bytes();
            Some((meta.written, meta.size, meta.modified_unix, digest, hasher))
        }

        fn write_part_meta(meta_path: &Path, share_id: u64, rel_key: &str, size: u64, modified_unix: u64, written: u64) {
            let m = PartMeta { share_id, rel_path: rel_key.to_string(), size, modified_unix, written };
            if let Ok(bytes) = serde_json::to_vec(&m) {
                let _ = std::fs::write(meta_path, bytes);
            }
        }

        #[allow(clippy::too_many_arguments)]
        async fn download_one_file(
            self: Arc<Self>,
            conn: Connection,
            dest_root: PathBuf,
            desired_dest: PathBuf,
            share_id: u64,
            rel_path: Option<String>,
            cancel_flag: Arc<AtomicBool>,
            cancel_notify: Arc<Notify>,
            on_progress: impl Fn(u64, u64) + Send + Sync,
            last_resume_offset: Option<Arc<AtomicU64>>,
        ) -> Result<PathBuf, String> {
            let Ok(_permit) = self.data_sem.clone().acquire_owned().await else {
                return Err("semáforo fechado".into());
            };
            if cancel_flag.load(Ordering::Acquire) {
                return Err("cancelado".into());
            }
            let (part_path, meta_path) = part_paths(&desired_dest);
            let rel_key = rel_path.clone().unwrap_or_default();
            let (prep_root, prep_dest, prep_part, prep_meta, prep_key) = (dest_root.clone(), desired_dest.clone(), part_path.clone(), meta_path.clone(), rel_key.clone());
            let (req_offset, prefix_hash, exp_size, exp_mod, pre_hasher) = tokio::task::spawn_blocking(move || -> Result<_, String> {
                ensure_safe_dest_parent(&prep_root, &prep_dest).map_err(|e| e.to_string())?;
                if crate::sys::is_link(&prep_part) || crate::sys::is_link(&prep_meta) {
                    return Err("atalho bloqueado no arquivo parcial".into());
                }
                Ok(match Self::try_load_resume(&prep_part, &prep_meta, share_id, &prep_key) {
                    Some((off, sz, m, digest, h)) => (off, Some(digest), Some(sz), Some(m), Some(h)),
                    None => (0, None, None, None, None),
                })
            })
            .await
            .map_err(|e| e.to_string())??;

            let (mut send, mut recv) = conn.open_bi().await.map_err(|e| e.to_string())?;
            write_ctrl_frame(
                &mut send,
                &StreamReq::GetFile {
                    share_id,
                    rel_path,
                    offset: req_offset,
                    prefix_hash,
                    expected_size: exp_size,
                    expected_modified_unix: exp_mod,
                },
            )
            .await?;
            let _ = send.finish();

            let resp = tokio::select! {
                r = tokio::time::timeout(Duration::from_secs(20), read_ctrl_frame::<DataResp>(&mut recv, 64 * 1024)) => {
                    r.map_err(|_| "tempo esgotado aguardando resposta do arquivo".to_string())??
                }
                _ = cancel_notify.notified() => {
                    let _ = recv.stop(1u32.into());
                    let _ = send.reset(1u32.into());
                    return Err("cancelado".into());
                }
            };
            let DataResp::FileHead { size, modified_unix: mod_u, offset } = (match resp {
                Some(DataResp::FileErr { reason }) => return Err(reason),
                Some(h @ DataResp::FileHead { .. }) => h,
                None => return Err("remetente fechou o fluxo".into()),
            }) else {
                unreachable!();
            };

            if offset > size || (offset != 0 && offset != req_offset) {
                let _ = recv.stop(1u32.into());
                return Err("deslocamento inválido recebido".into());
            }
            if let Some(track) = last_resume_offset {
                track.store(offset, Ordering::Relaxed);
            }
            if offset > 0 {
                // Retomada avança o progresso visual, mas não infla a taxa de rede.
                on_progress(offset, 0);
            }

            let (op_part, op_meta, op_key) = (part_path.clone(), meta_path.clone(), rel_key.clone());
            let (mut file, mut full_hasher) = tokio::task::spawn_blocking(move || -> Result<(File, blake3::Hasher), String> {
                let pair = if offset > 0 {
                    let mut f = OpenOptions::new().write(true).open(&op_part).map_err(|e| e.to_string())?;
                    f.set_len(offset).map_err(|e| e.to_string())?;
                    f.seek(SeekFrom::Start(offset)).map_err(|e| e.to_string())?;
                    (f, pre_hasher.unwrap_or_default())
                } else {
                    let f = OpenOptions::new().create(true).write(true).truncate(true).open(&op_part).map_err(|e| e.to_string())?;
                    (f, blake3::Hasher::new())
                };
                Self::write_part_meta(&op_meta, share_id, &op_key, size, mod_u, offset);
                Ok(pair)
            })
            .await
            .map_err(|e| e.to_string())??;

            let mut buf = vec![0u8; CHUNK_SIZE].into_boxed_slice();
            let mut remaining = size.saturating_sub(offset);
            let mut written = offset;
            let mut unsaved_bytes = 0u64;

            while remaining > 0 {
                if cancel_flag.load(Ordering::Acquire) {
                    let _ = recv.stop(1u32.into());
                    let _ = send.reset(1u32.into());
                    let (pm, rk) = (meta_path.clone(), rel_key.clone());
                    let _ = tokio::task::spawn_blocking(move || {
                        let _ = file.flush();
                        Self::write_part_meta(&pm, share_id, &rk, size, mod_u, written);
                    })
                    .await;
                    return Err("cancelado".into());
                }
                let want = (remaining as usize).min(buf.len());
                let read_res = tokio::select! {
                    r = recv.read(&mut buf[..want]) => Some(r),
                    _ = cancel_notify.notified() => None,
                };
                let n = match read_res {
                    None => {
                        let _ = recv.stop(1u32.into());
                        let _ = send.reset(1u32.into());
                        let (pm, rk) = (meta_path.clone(), rel_key.clone());
                        let _ = tokio::task::spawn_blocking(move || {
                            let _ = file.flush();
                            Self::write_part_meta(&pm, share_id, &rk, size, mod_u, written);
                        })
                        .await;
                        return Err("cancelado".into());
                    }
                    Some(Ok(Some(0))) => continue,
                    Some(Ok(Some(n))) => n,
                    Some(Ok(None)) => {
                        let (pm, rk) = (meta_path.clone(), rel_key.clone());
                        let _ = tokio::task::spawn_blocking(move || {
                            let _ = file.flush();
                            Self::write_part_meta(&pm, share_id, &rk, size, mod_u, written);
                        })
                        .await;
                        return Err("transferência interrompida antes do fim".into());
                    }
                    Some(Err(e)) => {
                        let (pm, rk) = (meta_path.clone(), rel_key.clone());
                        let _ = tokio::task::spawn_blocking(move || {
                            let _ = file.flush();
                            Self::write_part_meta(&pm, share_id, &rk, size, mod_u, written);
                        })
                        .await;
                        return Err(e.to_string());
                    }
                };
                remaining -= n as u64;
                written += n as u64;
                unsaved_bytes += n as u64;
                let save_now = unsaved_bytes >= 1024 * 1024;
                if save_now {
                    unsaved_bytes = 0;
                }
                let (pm, rk) = (meta_path.clone(), rel_key.clone());
                let wres = tokio::task::spawn_blocking(move || {
                    let r = file.write_all(&buf[..n]);
                    if r.is_ok() {
                        full_hasher.update(&buf[..n]);
                        if save_now {
                            Self::write_part_meta(&pm, share_id, &rk, size, mod_u, written);
                        }
                    } else {
                        Self::write_part_meta(&pm, share_id, &rk, size, mod_u, written.saturating_sub(n as u64));
                    }
                    (file, buf, full_hasher, r)
                })
                .await
                .map_err(|e| e.to_string())?;
                file = wres.0;
                buf = wres.1;
                full_hasher = wres.2;
                if let Err(e) = wres.3 {
                    return Err(e.to_string());
                }
                on_progress(n as u64, n as u64);
            }

            let tail_res = tokio::select! {
                r = tokio::time::timeout(Duration::from_secs(20), read_ctrl_frame::<DataTail>(&mut recv, 4096)) => r,
                _ = cancel_notify.notified() => {
                    let _ = recv.stop(1u32.into());
                    let _ = send.reset(1u32.into());
                    let (pm, rk) = (meta_path.clone(), rel_key.clone());
                    let _ = tokio::task::spawn_blocking(move || {
                        let _ = file.flush();
                        Self::write_part_meta(&pm, share_id, &rk, size, mod_u, written);
                    })
                    .await;
                    return Err("cancelado".into());
                }
            };
            let DataTail::FileTail { blake3: expected } = match tail_res {
                Ok(Ok(Some(t))) => t,
                Ok(Ok(None)) => {
                    let (pm, rk) = (meta_path.clone(), rel_key.clone());
                    let _ = tokio::task::spawn_blocking(move || {
                        let _ = file.flush();
                        Self::write_part_meta(&pm, share_id, &rk, size, mod_u, written);
                    })
                    .await;
                    return Err("faltou assinatura final BLAKE3".into());
                }
                Ok(Err(e)) => {
                    let (pm, rk) = (meta_path.clone(), rel_key.clone());
                    let _ = tokio::task::spawn_blocking(move || {
                        let _ = file.flush();
                        Self::write_part_meta(&pm, share_id, &rk, size, mod_u, written);
                    })
                    .await;
                    return Err(e);
                }
                Err(_) => {
                    let (pm, rk) = (meta_path.clone(), rel_key.clone());
                    let _ = tokio::task::spawn_blocking(move || {
                        let _ = file.flush();
                        Self::write_part_meta(&pm, share_id, &rk, size, mod_u, written);
                    })
                    .await;
                    return Err("tempo esgotado aguardando assinatura final BLAKE3".into());
                }
            };

            tokio::task::spawn_blocking(move || -> Result<PathBuf, String> {
                file.flush().map_err(|e| e.to_string())?;
                drop(file);
                if *full_hasher.finalize().as_bytes() != expected {
                    let _ = std::fs::remove_file(&part_path);
                    let _ = std::fs::remove_file(&meta_path);
                    return Err("falha na verificação de integridade BLAKE3".into());
                }
                let final_path = rename_unique(&part_path, &desired_dest).map_err(|e| e.to_string())?;
                let _ = std::fs::remove_file(&meta_path);
                Ok(final_path)
            })
            .await
            .map_err(|e| e.to_string())?
        }

        fn progress_reporter(
            self: &Arc<Self>,
            tx_id: u64,
            done_atomic: Arc<AtomicU64>,
            rate_state: Arc<Mutex<(Instant, u64)>>,
        ) -> impl Fn(u64, u64) + Send + Sync + Clone {
            let me = self.clone();
            move |done_delta: u64, net_delta: u64| {
                let new_done = if done_delta > 0 {
                    done_atomic.fetch_add(done_delta, Ordering::Relaxed) + done_delta
                } else {
                    done_atomic.load(Ordering::Relaxed)
                };
                let mut rs = rate_state.lock().unwrap_or_else(|e| e.into_inner());
                rs.1 = rs.1.saturating_add(net_delta);
                let elapsed = rs.0.elapsed();
                if elapsed >= Duration::from_millis(250) {
                    let bps = ((rs.1 as f64) / elapsed.as_secs_f64()) as u64;
                    rs.0 = Instant::now();
                    rs.1 = 0;
                    drop(rs);
                    let mut st = me.state.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(t) = st.transfers.iter_mut().find(|t| t.id == tx_id) {
                        t.done_bytes = new_done.min(t.total_bytes.max(new_done));
                        t.rate_bps = bps;
                    }
                    drop(st);
                    (me.on_wake)();
                }
            }
        }

        fn spawn_download(
            self: &Arc<Self>,
            rt: &tokio::runtime::Handle,
            peer_id_hex: &str,
            share_id: u64,
            dest_dir: &str,
            #[cfg(test)] resume_track: Option<Arc<AtomicU64>>,
        ) -> Result<u64, String> {
            self.spawn_download_with_id(
                rt,
                peer_id_hex,
                share_id,
                dest_dir,
                None,
                #[cfg(test)]
                resume_track,
            )
        }

        fn spawn_download_with_id(
            self: &Arc<Self>,
            rt: &tokio::runtime::Handle,
            peer_id_hex: &str,
            share_id: u64,
            dest_dir: &str,
            reuse_tx_id: Option<u64>,
            #[cfg(test)] resume_track: Option<Arc<AtomicU64>>,
        ) -> Result<u64, String> {
            let peer_main = net::id_from_hex(peer_id_hex).ok_or_else(|| "id do computador inválido".to_string())?;
            let (conn, item) = {
                let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let Some(peer) = st.peers.get(&peer_main) else {
                    return Err("computador não está online".into());
                };
                let Some(item) = peer.catalog.iter().find(|i| i.id == share_id).cloned() else {
                    return Err("item não encontrado no computador remoto".into());
                };
                (peer.conn.clone(), item)
            };
            let clean_name = safe_single_name(&item.name).ok_or_else(|| "nome do item inválido".to_string())?.to_string();
            let dest_root = PathBuf::from(dest_dir.trim());
            if dest_root.as_os_str().is_empty() || !dest_root.is_absolute() || dest_dir.chars().any(|c| c.is_control()) {
                return Err("pasta de destino inválida".into());
            }

            let cancel_flag = Arc::new(AtomicBool::new(false));
            let cancel_notify = Arc::new(Notify::new());
            let tx_id = {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let id = match reuse_tx_id {
                    Some(existing) => {
                        st.transfers.retain(|t| t.id != existing);
                        existing
                    }
                    None => {
                        let id = st.next_id;
                        st.next_id += 1;
                        id
                    }
                };
                st.cancels.insert(id, (cancel_flag.clone(), cancel_notify.clone()));
                st.transfers.push(FileTransfer {
                    id,
                    peer_id: peer_id_hex.to_string(),
                    share_id,
                    name: clean_name.clone(),
                    upload: false,
                    state: FileTransferState::Running,
                    done_bytes: 0,
                    total_bytes: item.bytes,
                    rate_bps: 0,
                    dest: Some(dest_dir.to_string()),
                    error: None,
                });
                prune_transfers(&mut st.transfers);
                id
            };
            (self.on_wake)();

            let me = self.clone();
            rt.spawn(async move {
                let done_atomic = Arc::new(AtomicU64::new(0));
                let rate_state = Arc::new(Mutex::new((Instant::now(), 0u64)));
                let on_prog = me.progress_reporter(tx_id, done_atomic.clone(), rate_state);

                let res: Result<(), String> = if !item.is_dir {
                    let desired = dest_root.join(&clean_name);
                    #[cfg(test)]
                    let track = resume_track;
                    #[cfg(not(test))]
                    let track = None;
                    me.clone()
                        .download_one_file(conn, dest_root, desired, share_id, None, cancel_flag.clone(), cancel_notify.clone(), on_prog, track)
                        .await
                        .map(|_| ())
                } else {
                    let listed = tokio::select! {
                        r = me.list_remote_dir(&peer_main, share_id) => r,
                        _ = cancel_notify.notified() => Err("cancelado".into()),
                    };
                    match listed {
                        Err(e) => Err(e),
                        Ok((total_bytes, files)) => {
                            {
                                let mut st = me.state.lock().unwrap_or_else(|e| e.into_inner());
                                if let Some(t) = st.transfers.iter_mut().find(|t| t.id == tx_id) {
                                    t.total_bytes = total_bytes;
                                }
                            }
                            let base_dir = dest_root.join(&clean_name);
                            let prep = {
                                let (dr, bd) = (dest_root.clone(), base_dir.clone());
                                tokio::task::spawn_blocking(move || ensure_safe_dest_parent(&dr, &bd.join(".mark")).map_err(|e| e.to_string()))
                                    .await
                                    .map_err(|e| e.to_string())
                                    .and_then(|r| r)
                            };
                            if let Err(e) = prep {
                                Err(e)
                            } else if files.is_empty() {
                                Ok(())
                            } else {
                                let mut set = tokio::task::JoinSet::new();
                                let mut iter = files.into_iter();
                                let mut first_err: Option<String> = None;
                                let spawn_next = |set: &mut tokio::task::JoinSet<Result<(), String>>, entry: DirEntryInfo| -> Option<String> {
                                    let Some(rel) = safe_rel_path(&entry.rel_path) else {
                                        return Some("caminho relativo inseguro".into());
                                    };
                                    let desired = base_dir.join(rel);
                                    let (m, c, dr, cf, cn, prog) = (me.clone(), conn.clone(), dest_root.clone(), cancel_flag.clone(), cancel_notify.clone(), on_prog.clone());
                                    set.spawn(async move {
                                        m.download_one_file(c, dr, desired, share_id, Some(entry.rel_path), cf, cn, prog, None).await.map(|_| ())
                                    });
                                    None
                                };
                                for _ in 0..MAX_CONCURRENT_STREAMS {
                                    if let Some(entry) = iter.next() {
                                        if let Some(err) = spawn_next(&mut set, entry) {
                                            first_err = Some(err);
                                            break;
                                        }
                                    }
                                }
                                while let Some(joined) = set.join_next().await {
                                    match joined {
                                        Ok(Ok(())) => {}
                                        Ok(Err(e)) => {
                                            if first_err.is_none() {
                                                first_err = Some(e);
                                            }
                                            if cancel_flag.load(Ordering::Acquire) {
                                                set.abort_all();
                                                break;
                                            }
                                        }
                                        Err(e) => {
                                            if first_err.is_none() {
                                                first_err = Some(e.to_string());
                                            }
                                        }
                                    }
                                    if first_err.is_none() {
                                        if let Some(entry) = iter.next() {
                                            if let Some(err) = spawn_next(&mut set, entry) {
                                                first_err = Some(err);
                                            }
                                        }
                                    }
                                }
                                match first_err {
                                    None => Ok(()),
                                    Some(e) => Err(e),
                                }
                            }
                        }
                    }
                };

                {
                    let mut st = me.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.cancels.remove(&tx_id);
                    if let Some(t) = st.transfers.iter_mut().find(|t| t.id == tx_id) {
                        t.rate_bps = 0;
                        match res {
                            Ok(()) => {
                                t.done_bytes = t.total_bytes;
                                t.state = FileTransferState::Done;
                            }
                            Err(ref e) if e == "cancelado" || cancel_flag.load(Ordering::Acquire) => {
                                t.done_bytes = done_atomic.load(Ordering::Relaxed);
                                t.state = FileTransferState::Canceled;
                            }
                            Err(e) => {
                                t.done_bytes = done_atomic.load(Ordering::Relaxed);
                                t.state = FileTransferState::Failed;
                                t.error = Some(e);
                            }
                        }
                    }
                    prune_transfers(&mut st.transfers);
                }
                (me.on_wake)();
            });
            Ok(tx_id)
        }
    }

    // ---------- Orquestrador global de produção ----------

    enum Cmd {
        SetActive(bool),
        ReleaseMainEp(mpsc::SyncSender<()>),
        Shutdown(mpsc::SyncSender<()>),
        SessionTick,
    }

    struct Hub {
        node: Mutex<Option<Arc<FilesNode>>>,
        files_ep: Mutex<Option<Endpoint>>,
        cmd_tx: Mutex<Option<mpsc::Sender<Cmd>>>,
        manual_active: AtomicBool,
        host_process_alive: AtomicBool,
        main_busy: AtomicBool,
        in_session: AtomicBool,
        ep_active: AtomicBool,
        main_block_until: Mutex<Option<Instant>>,
        wake_hwnd: AtomicIsize,
        next_wake: Mutex<Instant>,
    }

    static HUB: OnceLock<Hub> = OnceLock::new();

    fn hub() -> &'static Hub {
        HUB.get_or_init(|| Hub {
            node: Mutex::new(None),
            files_ep: Mutex::new(None),
            cmd_tx: Mutex::new(None),
            manual_active: AtomicBool::new(false),
            host_process_alive: AtomicBool::new(false),
            main_busy: AtomicBool::new(false),
            in_session: AtomicBool::new(false),
            ep_active: AtomicBool::new(false),
            main_block_until: Mutex::new(None),
            wake_hwnd: AtomicIsize::new(0),
            next_wake: Mutex::new(Instant::now()),
        })
    }

    pub fn set_wake_hwnd(hwnd: isize) {
        hub().wake_hwnd.store(hwnd, Ordering::Release);
    }

    fn emit_wake() {
        emit_wake_ex(false);
    }

    fn emit_wake_ex(force: bool) {
        let hwnd = hub().wake_hwnd.load(Ordering::Acquire);
        if hwnd == 0 {
            return;
        }
        let mut last = hub().next_wake.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        if !force && now < *last {
            return;
        }
        *last = now + Duration::from_millis(80);
        drop(last);
        unsafe {
            let _ = PostMessageW(Some(HWND(hwnd as *mut _)), crate::app::WM_FILES_WAKE, Default::default(), Default::default());
        }
    }

    fn prod_auth(peer_main: &EndpointId, ticket: Option<&SessionTicket>, session: &SessionContext) -> Option<(String, bool, bool)> {
        let list = net::load();
        if let Some(d) = list.iter().find(|d| d.id == *peer_main) {
            let mut allowed = net::files_allowed_in_list(&list, peer_main) || is_temp_file_peer(peer_main);
            let role = if d.role == net::Role::Host { "Host" } else { "Visitante" }.to_string();
            let peer_hex = net::hex(peer_main);
            let in_sess = session.host_main_id == Some(*peer_main)
                || session.guests.contains(peer_main)
                || session.roster_peers.iter().any(|r| r.main_id == peer_hex);
            if !allowed {
                if let (Some(t), Some(host_id)) = (ticket, session.host_main_id) {
                    if let Some(sid) = (!session.session_id.is_empty()).then_some(session.session_id.as_str()) {
                        if verify_ticket(t, &host_id, Some(sid), unix_now()).is_some_and(|(t_main, _)| t_main == *peer_main) {
                            allowed = true;
                        }
                    }
                }
            }
            return Some((role, in_sess, allowed));
        }
        if let (Some(t), Some(host_id)) = (ticket, session.host_main_id) {
            let sid = (!session.session_id.is_empty()).then_some(session.session_id.as_str())?;
            if let Some((t_main, _)) = verify_ticket(t, &host_id, Some(sid), unix_now()) {
                if t_main == *peer_main {
                    return Some(("Sessão".into(), true, true));
                }
            }
        }
        if is_temp_file_peer(peer_main) {
            return Some(("Amigo".into(), false, true));
        }
        if is_download_only_peer(peer_main) {
            return Some(("Amigo".into(), false, false));
        }
        None
    }

    fn ensure_node() -> Result<Arc<FilesNode>, String> {
        let h = hub();
        let mut guard = h.node.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = guard.as_ref() {
            return Ok(n.clone());
        }
        let sk = net::identity().map_err(|e| e.to_string())?;
        let n = FilesNode::new(sk, net::my_name(), Arc::new(prod_auth), Arc::new(emit_wake));
        *guard = Some(n.clone());
        drop(guard);

        let mut tx_g = h.cmd_tx.lock().unwrap_or_else(|e| e.into_inner());
        if tx_g.is_none() {
            let (tx, rx) = mpsc::channel();
            *tx_g = Some(tx);
            let node_for_worker = n.clone();
            std::thread::Builder::new()
                .name("arquivos-p2p".into())
                .spawn(move || worker_main(node_for_worker, rx))
                .map_err(|e| e.to_string())?;
        }
        Ok(n)
    }

    fn send_cmd(cmd: Cmd) {
        if let Some(tx) = hub().cmd_tx.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            let _ = tx.send(cmd);
        }
    }

    fn detect_session() -> (Option<ViewingHost>, HashSet<EndpointId>) {
        let viewing = read_viewing_host();
        let host_alive = hub().host_process_alive.load(Ordering::Acquire) || crate::stream::service::installed();
        let guests: HashSet<EndpointId> = if host_alive {
            host::room().into_iter().filter_map(|p| net::id_from_hex(&p.key)).collect()
        } else {
            HashSet::new()
        };
        (viewing, guests)
    }

    async fn resolve_files_id(main_sk: &SecretKey, ep: &Endpoint, peer_main: EndpointId) -> Option<EndpointId> {
        let conn = tokio::time::timeout(Duration::from_secs(6), ep.connect(peer_main, ALPN_FILES)).await.ok()?.ok()?;
        let res = async {
            let (mut send, mut recv) = conn.open_bi().await.ok()?;
            let nonce = net::random::<16>();
            let sig = main_sk.sign(&hello_payload(&ep.id(), &peer_main, &nonce, None));
            let hello = StreamReq::Hello {
                proto: 1,
                main_id: net::hex(&main_sk.public()),
                name: net::my_name(),
                nonce: data_encoding::HEXLOWER.encode(&nonce),
                sig: data_encoding::HEXLOWER.encode(&sig.to_bytes()),
                ticket: None,
            };
            write_ctrl_frame(&mut send, &hello).await.ok()?;
            let _ = send.finish();
            match read_ctrl_frame::<CtrlMsg>(&mut recv, 8192).await.ok().flatten()? {
                CtrlMsg::Redirect { files_id } => net::id_from_hex(&files_id),
                _ => None,
            }
        }
        .await;
        conn.close(0u32.into(), b"ok");
        res
    }

    fn worker_main(node: Arc<FilesNode>, rx: mpsc::Receiver<Cmd>) {
        let rt = net::rt();
        let mut want_manual = hub().manual_active.load(Ordering::Acquire);
        let mut files_ep: Option<(Endpoint, tokio::task::JoinHandle<()>)> = None;
        let mut main_ep: Option<(Endpoint, tokio::task::JoinHandle<()>)> = None;
        let mut main_blocked = false;
        let mut last_discovery = Instant::now() - DISCOVERY_INTERVAL;
        let pending_dials: Arc<Mutex<HashSet<EndpointId>>> = Arc::new(Mutex::new(HashSet::new()));
        let mut prev_in_session = false;

        macro_rules! handle_cmd {
            ($cmd:expr) => {
                match $cmd {
                    Cmd::SetActive(on) => {
                        want_manual = on;
                        hub().manual_active.store(on, Ordering::Release);
                        if on {
                            main_blocked = false;
                            *hub().main_block_until.lock().unwrap_or_else(|e| e.into_inner()) = None;
                            last_discovery = Instant::now() - DISCOVERY_INTERVAL;
                        }
                    }
                    Cmd::ReleaseMainEp(done) => {
                        main_blocked = true;
                        *hub().main_block_until.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now() + Duration::from_secs(3));
                        if let Some((ep, task)) = main_ep.take() {
                            task.abort();
                            rt.block_on(ep.close());
                        }
                        let _ = done.send(());
                    }
                    Cmd::Shutdown(done) => {
                        if let Some((ep, task)) = main_ep.take() {
                            task.abort();
                            rt.block_on(ep.close());
                        }
                        node.disconnect_all_peers();
                        node.clear_shares();
                        if let Some((ep, task)) = files_ep.take() {
                            *hub().files_ep.lock().unwrap_or_else(|e| e.into_inner()) = None;
                            task.abort();
                            rt.block_on(ep.close());
                        }
                        hub().ep_active.store(false, Ordering::Release);
                        hub().in_session.store(false, Ordering::Release);
                        let _ = done.send(());
                        return;
                    }
                    Cmd::SessionTick => {}
                }
            };
        }

        loop {
            while let Ok(cmd) = rx.try_recv() {
                handle_cmd!(cmd);
            }

            let (viewing, guests) = detect_session();
            let in_session = viewing.is_some() || !guests.is_empty();
            let active = want_manual || in_session;
            hub().in_session.store(in_session, Ordering::Release);
            hub().ep_active.store(active, Ordering::Release);

            // Atualiza contexto de sessão no Node.
            {
                let mut st = node.state.lock().unwrap_or_else(|e| e.into_inner());
                let prev_guests = std::mem::replace(&mut st.session.guests, guests.clone());
                let prev_host = st.session.host_main_id;
                st.session.is_host = !guests.is_empty();
                st.session.host_main_id = viewing.as_ref().map(|v| v.id);
                if !in_session {
                    st.session.session_id.clear();
                    st.session.your_ticket = None;
                    st.session.roster_peers.clear();
                    if prev_in_session {
                        st.prompted_items.clear();
                        st.peer_catalog_revs.clear();
                        st.incoming_notices.clear();
                        for s in &mut st.shares {
                            s.pre_session = true;
                        }
                    }
                }
                let host_id = st.session.host_main_id;
                let roster_ids: HashSet<String> = st.session.roster_peers.iter().map(|r| r.main_id.clone()).collect();
                for p in st.peers.values_mut() {
                    p.in_session = in_session && (host_id == Some(p.main_id) || guests.contains(&p.main_id) || roster_ids.contains(&net::hex(&p.main_id)));
                }
                prev_in_session = in_session;
                let changed_sess = prev_guests != st.session.guests || prev_host != st.session.host_main_id;
                drop(st);
                if changed_sess {
                    if !guests.is_empty() {
                        node.broadcast_roster();
                    }
                    emit_wake();
                }
            }

            if !active {
                if let Some((ep, task)) = main_ep.take() {
                    task.abort();
                    rt.block_on(ep.close());
                }
                if files_ep.is_some() || !node.state.lock().unwrap_or_else(|e| e.into_inner()).peers.is_empty() {
                    node.disconnect_all_peers();
                    if let Some((ep, task)) = files_ep.take() {
                        *hub().files_ep.lock().unwrap_or_else(|e| e.into_inner()) = None;
                        task.abort();
                        rt.block_on(ep.close());
                    }
                    emit_wake();
                }
            } else {
                // Abre files_ep se fechado.
                if files_ep.is_none() {
                    let fsk = node.files_sk.clone();
                    if let Ok(ep) = rt.block_on(net::endpoint(fsk, vec![ALPN_FILES.to_vec()], false, route::Picker::host())) {
                        let ep_c = ep.clone();
                        let n_c = node.clone();
                        let task = rt.spawn(async move {
                            let my_fid = ep_c.id();
                            while let Some(inc) = ep_c.accept().await {
                                let n2 = n_c.clone();
                                tokio::spawn(async move {
                                    if let Ok(a) = inc.accept() {
                                        if let Ok(conn) = a.await {
                                            n2.handle_incoming(my_fid, conn).await;
                                        }
                                    }
                                });
                            }
                        });
                        *hub().files_ep.lock().unwrap_or_else(|e| e.into_inner()) = Some(ep.clone());
                        files_ep = Some((ep, task));
                        last_discovery = Instant::now() - DISCOVERY_INTERVAL;
                        emit_wake();
                    }
                }

                // Reabilita listener standalone quando host/viewer terminam e a janela de transição expira.
                if main_blocked && !in_session && !hub().main_busy.load(Ordering::Acquire) && !hub().host_process_alive.load(Ordering::Acquire) {
                    let expired = hub().main_block_until.lock().unwrap_or_else(|e| e.into_inner()).is_none_or(|t| Instant::now() >= t);
                    if expired {
                        main_blocked = false;
                        *hub().main_block_until.lock().unwrap_or_else(|e| e.into_inner()) = None;
                    }
                }

                // Standalone main_ep: somente fora de host/view/serviço e sem release_main_ep recente.
                let host_busy = in_session || main_blocked || hub().main_busy.load(Ordering::Acquire) || hub().host_process_alive.load(Ordering::Acquire) || crate::stream::service::installed();
                if host_busy {
                    if let Some((ep, task)) = main_ep.take() {
                        task.abort();
                        rt.block_on(ep.close());
                    }
                } else if main_ep.is_none() {
                    let msk = node.main_sk.clone();
                    if let Ok(ep) = rt.block_on(net::endpoint(msk, vec![ALPN_FILES.to_vec(), b"prisma/presenca/1".to_vec()], false, route::Picker::host())) {
                        let ep_c = ep.clone();
                        let task = rt.spawn(async move {
                            let me = ep_c.id();
                            while let Some(inc) = ep_c.accept().await {
                                tokio::spawn(async move {
                                    let Ok(a) = inc.accept() else { return };
                                    let Ok(conn) = a.await else { return };
                                    if conn.alpn() == ALPN_FILES {
                                        handle_redirect(conn, me).await;
                                    } else if conn.alpn() == b"prisma/presenca/1" {
                                        net::presence_host(conn).await;
                                    } else {
                                        conn.close(3u32.into(), b"protocolo desconhecido");
                                    }
                                });
                            }
                        });
                        main_ep = Some((ep, task));
                    }
                }

                // Desconecta pares cuja permissão foi revogada ou cujo tíquete perdeu validade.
                let (session_snap, peer_checks) = {
                    let st = node.state.lock().unwrap_or_else(|e| e.into_inner());
                    let list: Vec<(EndpointId, usize, Option<SessionTicket>, String, bool, bool)> = st
                        .peers
                        .values()
                        .map(|p| (p.main_id, p.stable_id, p.ticket.clone(), p.role.clone(), p.in_session, p.allowed))
                        .collect();
                    (st.session.clone(), list)
                };
                if !peer_checks.is_empty() {
                    let mut revoked = Vec::new();
                    let mut refreshed = Vec::new();
                    for (mid, sid, ticket, old_role, old_sess, old_allowed) in peer_checks {
                        match (node.auth)(&mid, ticket.as_ref(), &session_snap) {
                            Some((new_role, new_sess, true)) => {
                                if new_role != old_role || new_sess != old_sess || !old_allowed {
                                    refreshed.push((mid, sid, new_role, new_sess));
                                }
                            }
                            _ => revoked.push((mid, sid)),
                        }
                    }
                    if !revoked.is_empty() || !refreshed.is_empty() {
                        let mut closed_conns = Vec::new();
                        let mut failed_dirs = Vec::new();
                        {
                            let mut st = node.state.lock().unwrap_or_else(|e| e.into_inner());
                            for (mid, sid, new_role, new_sess) in refreshed {
                                if let Some(p) = st.peers.get_mut(&mid).filter(|p| p.stable_id == sid) {
                                    p.role = new_role;
                                    p.in_session = new_sess;
                                    p.allowed = true;
                                }
                            }
                            for (mid, sid) in &revoked {
                                st.authed_conns.remove(sid);
                                if st.peers.get(mid).is_some_and(|p| p.stable_id == *sid) {
                                    if let Some(p) = st.peers.remove(mid) {
                                        closed_conns.push(p.conn);
                                    }
                                    failed_dirs.extend(st.drain_pending_dirs(mid));
                                }
                            }
                        }
                        for c in closed_conns {
                            c.close(1u32.into(), b"permissao revogada");
                        }
                        for tx in failed_dirs {
                            let _ = tx.send(Err("permissão para arquivos revogada".into()));
                        }
                        if !revoked.is_empty() && session_snap.is_host {
                            node.broadcast_roster();
                        }
                        emit_wake();
                    }
                }

                // Descoberta P2P periódica (pares pareados + colegas do Roster da sessão).
                if node.roster_wake.swap(false, Ordering::AcqRel) {
                    last_discovery = Instant::now() - DISCOVERY_INTERVAL;
                }
                if last_discovery.elapsed() >= DISCOVERY_INTERVAL {
                    last_discovery = Instant::now();
                    if let Some((ep, _)) = &files_ep {
                        let mut targets: Vec<(EndpointId, Option<EndpointId>)> = Vec::new();
                        let cache = load_peer_cache();
                        let connected: HashSet<EndpointId> = node.state.lock().unwrap_or_else(|e| e.into_inner()).peers.keys().copied().collect();
                        let dialing: HashSet<EndpointId> = pending_dials.lock().unwrap_or_else(|e| e.into_inner()).clone();

                        for d in net::load() {
                            if !connected.contains(&d.id) && !dialing.contains(&d.id) && (d.role == net::Role::Host || (d.role == net::Role::Viewer && d.perms & FILES != 0)) {
                                targets.push((d.id, cache.get(&d.id).copied()));
                            }
                        }
                        if let Some(v) = &viewing {
                            if !connected.contains(&v.id) && !dialing.contains(&v.id) && !targets.iter().any(|t| t.0 == v.id) {
                                targets.push((v.id, cache.get(&v.id).copied()));
                            }
                        }
                        let roster = node.state.lock().unwrap_or_else(|e| e.into_inner()).session.roster_peers.clone();
                        for rp in roster {
                            if let (Some(mid), Some(fid)) = (net::id_from_hex(&rp.main_id), net::id_from_hex(&rp.files_id)) {
                                if mid != node.main_id() && !connected.contains(&mid) && !dialing.contains(&mid) && !targets.iter().any(|t| t.0 == mid) {
                                    targets.push((mid, Some(fid)));
                                }
                            }
                        }

                        if !targets.is_empty() {
                            let ep_c = ep.clone();
                            let n_c = node.clone();
                            let dials = pending_dials.clone();
                            rt.spawn(async move {
                                let mut set = tokio::task::JoinSet::new();
                                for (mid, cached_fid) in targets {
                                    if !dials.lock().unwrap_or_else(|e| e.into_inner()).insert(mid) {
                                        continue;
                                    }
                                    let ep2 = ep_c.clone();
                                    let n2 = n_c.clone();
                                    let dials2 = dials.clone();
                                    set.spawn(async move {
                                        let fid = match cached_fid {
                                            Some(f) => Some(f),
                                            None => resolve_files_id(&n2.main_sk, &ep2, mid).await,
                                        };
                                        if let Some(fid) = fid {
                                            remember_peer_files_id(mid, fid);
                                            if n2.clone().connect_peer(&ep2, fid, Some(mid)).await.is_err() && cached_fid.is_some() {
                                                if let Some(fresh_fid) = resolve_files_id(&n2.main_sk, &ep2, mid).await {
                                                    remember_peer_files_id(mid, fresh_fid);
                                                    let _ = n2.connect_peer(&ep2, fresh_fid, Some(mid)).await;
                                                }
                                            }
                                        }
                                        dials2.lock().unwrap_or_else(|e| e.into_inner()).remove(&mid);
                                    });
                                }
                                while set.join_next().await.is_some() {}
                            });
                        }
                    }
                }
            }

            match rx.recv_timeout(SESSION_POLL) {
                Ok(cmd) => handle_cmd!(cmd),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    pub fn snapshot() -> FilesSnapshot {
        let h = hub();
        let manual_active = h.manual_active.load(Ordering::Acquire);
        let in_session = h.in_session.load(Ordering::Acquire);
        let active = manual_active || in_session || h.ep_active.load(Ordering::Acquire);
        let my_name = net::my_name();

        let (local_items, online_peers, transfers) = {
            let guard = h.node.lock().unwrap_or_else(|e| e.into_inner());
            match guard.as_ref() {
                None => (Vec::new(), Vec::new(), Vec::new()),
                Some(n) => {
                    let st = n.state.lock().unwrap_or_else(|e| e.into_inner());
                    let local: Vec<FileItem> = st
                        .shares
                        .iter()
                        .map(|s| FileItem { id: s.id, name: s.name.clone(), is_dir: s.is_dir, bytes: s.bytes, file_count: s.file_count })
                        .collect();
                    let peers: Vec<FilePeer> = st
                        .peers
                        .values()
                        .map(|p| FilePeer {
                            id: net::hex(&p.main_id),
                            name: p.name.clone(),
                            online: true,
                            in_session: p.in_session,
                            role: p.role.clone(),
                            route: p.route.clone(),
                            allowed: p.allowed,
                            items: p.catalog.clone(),
                        })
                        .collect();
                    let txs = st.transfers.clone();
                    (local, peers, txs)
                }
            }
        };

        let mut peers = vec![FilePeer {
            id: "local".into(),
            name: my_name,
            online: true,
            in_session,
            role: "Este PC".into(),
            route: String::new(),
            allowed: true,
            items: local_items,
        }];
        let mut seen: HashSet<String> = online_peers.iter().map(|p| p.id.clone()).collect();
        let mut sorted_online = online_peers;
        sorted_online.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        peers.extend(sorted_online);

        // Convidados na sala de tela que ainda não estão na lista online.
        if h.host_process_alive.load(Ordering::Acquire) || crate::stream::service::installed() {
            for guest in host::room() {
                if !seen.contains(&guest.key) {
                    seen.insert(guest.key.clone());
                    peers.push(FilePeer {
                        id: guest.key,
                        name: guest.name,
                        online: false,
                        in_session: true,
                        role: "Visitante".into(),
                        route: short_route(&guest.route),
                        allowed: (guest.perms & FILES) != 0,
                        items: Vec::new(),
                    });
                }
            }
        }

        // PCs pareados offline por último em tom suave.
        let devs = net::load();
        let mut offline = Vec::new();
        for d in &devs {
            let id = net::hex(&d.id);
            if seen.insert(id.clone()) {
                let allowed = net::files_allowed_in_list(&devs, &d.id);
                offline.push(FilePeer {
                    id,
                    name: d.name.clone(),
                    online: false,
                    in_session: false,
                    role: if d.role == net::Role::Host { "Host" } else { "Visitante" }.into(),
                    route: String::new(),
                    allowed,
                    items: Vec::new(),
                });
            }
        }
        offline.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        peers.extend(offline);

        FilesSnapshot { active, manual_active, in_session, peers, transfers }
    }

    pub fn set_active(on: bool) -> Result<(), String> {
        let _ = ensure_node()?;
        hub().manual_active.store(on, Ordering::Release);
        send_cmd(Cmd::SetActive(on));
        emit_wake();
        Ok(())
    }

    fn current_files_addrs() -> Vec<String> {
        let ep = hub().files_ep.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let Some(ep) = ep else { return Vec::new() };
        let mut out = Vec::new();
        for a in ep.addr().addrs {
            match a {
                iroh::TransportAddr::Ip(sa) => out.push(sa.to_string()),
                iroh::TransportAddr::Relay(u) => out.push(format!("relay:{u}")),
                _ => {}
            }
        }
        out
    }

    fn ensure_active_ep() {
        if !hub().manual_active.load(Ordering::Acquire) {
            hub().manual_active.store(true, Ordering::Release);
            send_cmd(Cmd::SetActive(true));
        }
        let deadline = Instant::now() + Duration::from_millis(800);
        while hub().files_ep.lock().unwrap_or_else(|e| e.into_inner()).is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(40));
        }
    }

    pub fn identity_info() -> Result<(String, String, Vec<String>), String> {
        let n = ensure_node()?;
        ensure_active_ep();
        Ok((net::hex(&n.main_id()), net::hex(&n.files_id()), current_files_addrs()))
    }

    pub fn add_paths_targeted(
        paths: &[String],
        allow_peers: &[String],
        exclusive: bool,
    ) -> Result<(String, String, Vec<String>, Vec<FileItem>), String> {
        let n = ensure_node()?;
        let mut peer_ids = Vec::with_capacity(allow_peers.len());
        for hex_id in allow_peers {
            let id = net::id_from_hex(hex_id.trim()).ok_or_else(|| "id do amigo inválido".to_string())?;
            if !peer_ids.contains(&id) {
                peer_ids.push(id);
            }
        }
        if exclusive && peer_ids.is_empty() {
            return Err("selecione ao menos um destinatário".into());
        }
        allow_temp_file_peers(&peer_ids);
        let allowed = if exclusive || !peer_ids.is_empty() { Some(peer_ids) } else { None };
        let items = n.add_paths_with_peers(paths, allowed, exclusive)?;
        ensure_active_ep();
        Ok((net::hex(&n.main_id()), net::hex(&n.files_id()), current_files_addrs(), items))
    }

    pub fn start_download_from(
        peer_id: &str,
        files_id: Option<&str>,
        addrs: &[String],
        share_id: u64,
        dest: &str,
    ) -> Result<u64, String> {
        let peer_main = net::id_from_hex(peer_id.trim()).ok_or_else(|| "id do computador inválido".to_string())?;
        let peer_hex = net::hex(&peer_main);
        let dest_root = PathBuf::from(dest.trim());
        if dest_root.as_os_str().is_empty() || !dest_root.is_absolute() || dest.chars().any(|c| c.is_control()) {
            return Err("pasta de destino inválida".into());
        }
        let explicit_fid = match files_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(s) => Some(net::id_from_hex(s).ok_or_else(|| "files_id inválido".to_string())?),
            None => None,
        };
        let n = ensure_node()?;
        allow_download_only_peer(peer_main);
        if !hub().manual_active.load(Ordering::Acquire) {
            hub().manual_active.store(true, Ordering::Release);
            send_cmd(Cmd::SetActive(true));
        }
        if let Some(fid) = explicit_fid {
            remember_peer_files_id(peer_main, fid);
        }
        // Caminho rápido: peer já conectado e catálogo já recebido.
        if let Ok(tx_id) = n.spawn_download(
            net::rt().handle(),
            &peer_hex,
            share_id,
            dest,
            #[cfg(test)]
            None,
        ) {
            return Ok(tx_id);
        }

        // Conecta sob demanda ao peer informado pelo Launcher e inicia o download mantendo o mesmo tx_id.
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let cancel_notify = Arc::new(Notify::new());
        let tx_id = {
            let mut st = n.state.lock().unwrap_or_else(|e| e.into_inner());
            let id = st.next_id;
            st.next_id += 1;
            st.cancels.insert(id, (cancel_flag.clone(), cancel_notify.clone()));
            st.transfers.push(FileTransfer {
                id,
                peer_id: peer_hex.clone(),
                share_id,
                name: format!("Arquivo #{share_id}"),
                upload: false,
                state: FileTransferState::Queued,
                done_bytes: 0,
                total_bytes: 0,
                rate_bps: 0,
                dest: Some(dest.to_string()),
                error: None,
            });
            prune_transfers(&mut st.transfers);
            id
        };
        emit_wake();

        let dest_s = dest.to_string();
        let addrs_owned: Vec<String> = addrs.to_vec();
        net::rt().spawn(async move {
            let fail_tx = |msg: String| {
                let mut st = n.state.lock().unwrap_or_else(|e| e.into_inner());
                st.cancels.remove(&tx_id);
                if let Some(t) = st.transfers.iter_mut().find(|t| t.id == tx_id) {
                    t.state = if cancel_flag.load(Ordering::Acquire) { FileTransferState::Canceled } else { FileTransferState::Failed };
                    t.error = Some(msg);
                }
                emit_wake();
            };

            let ep = {
                let start = Instant::now();
                loop {
                    if cancel_flag.load(Ordering::Acquire) {
                        fail_tx("cancelado".into());
                        return;
                    }
                    if let Some(ep) = hub().files_ep.lock().unwrap_or_else(|e| e.into_inner()).clone() {
                        break ep;
                    }
                    if start.elapsed() > Duration::from_secs(6) {
                        fail_tx("serviço de arquivos indisponível".into());
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(80)).await;
                }
            };

            let mut conn_err_rx: Option<oneshot::Receiver<String>> = None;
            let already = n.state.lock().unwrap_or_else(|e| e.into_inner()).peers.contains_key(&peer_main);
            if !already {
                let fid = match explicit_fid {
                    Some(f) => Some(f),
                    None => resolve_files_id(&n.main_sk, &ep, peer_main).await,
                };
                let Some(fid) = fid else {
                    fail_tx("não consegui localizar o computador do amigo".into());
                    return;
                };
                let mut addr = iroh::EndpointAddr::new(fid);
                for raw in &addrs_owned {
                    if let Some(u) = raw.strip_prefix("relay:") {
                        if let Ok(url) = u.parse::<iroh::RelayUrl>() {
                            addr = addr.with_relay_url(url);
                        }
                    } else if let Ok(sa) = raw.parse::<std::net::SocketAddr>() {
                        addr = addr.with_ip_addr(sa);
                    }
                }
                let (err_tx, err_rx) = oneshot::channel();
                conn_err_rx = Some(err_rx);
                let n_conn = n.clone();
                let ep_conn = ep.clone();
                net::rt().spawn(async move {
                    if let Err(e) = n_conn.connect_peer(&ep_conn, addr, Some(peer_main)).await {
                        let _ = err_tx.send(e);
                    }
                });
            }

            let wait_start = Instant::now();
            loop {
                if cancel_flag.load(Ordering::Acquire) {
                    fail_tx("cancelado".into());
                    return;
                }
                if let Some(rx) = conn_err_rx.as_mut() {
                    if let Ok(e) = rx.try_recv() {
                        fail_tx(format!("não consegui conectar: {e}"));
                        return;
                    }
                }
                let ready = {
                    let st = n.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.peers.get(&peer_main).is_some_and(|p| p.catalog.iter().any(|i| i.id == share_id))
                };
                if ready {
                    break;
                }
                if wait_start.elapsed() > Duration::from_secs(15) {
                    fail_tx("o arquivo não apareceu no catálogo do amigo".into());
                    return;
                }
                tokio::time::sleep(Duration::from_millis(120)).await;
            }

            if cancel_flag.load(Ordering::Acquire) {
                fail_tx("cancelado".into());
                return;
            }
            if let Err(e) = n.spawn_download_with_id(
                net::rt().handle(),
                &peer_hex,
                share_id,
                &dest_s,
                Some(tx_id),
                #[cfg(test)]
                None,
            ) {
                fail_tx(e);
            }
        });
        Ok(tx_id)
    }

    pub fn add_paths(paths: &[String], activate: bool) -> Result<usize, String> {
        let n = ensure_node()?;
        if activate && !hub().manual_active.load(Ordering::Acquire) {
            hub().manual_active.store(true, Ordering::Release);
            send_cmd(Cmd::SetActive(true));
        }
        n.add_paths(paths)
    }

    pub fn remove_item(id: u64) -> Result<(), String> {
        let n = ensure_node()?;
        n.remove_item(id)
    }

    pub fn start_download(peer_id: &str, share_id: u64, dest: &str) -> Result<u64, String> {
        let n = ensure_node()?;
        n.spawn_download(
            net::rt().handle(),
            peer_id,
            share_id,
            dest,
            #[cfg(test)]
            None,
        )
    }

    pub fn cancel_transfer(transfer_id: u64) -> Result<(), String> {
        let n = ensure_node()?;
        n.cancel_transfer(transfer_id)
    }

    pub fn allow_peer(peer_id: &str) -> Result<(), String> {
        let target = net::id_from_hex(peer_id).ok_or_else(|| "id do aparelho inválido".to_string())?;
        let list = net::load();
        let Some(dev) = list.iter().find(|d| d.role == net::Role::Viewer && d.id == target) else {
            return Err("aparelho não encontrado na lista".into());
        };
        net::set_device(&net::hex(&dev.id), dev.perms | FILES, dev.ask).map_err(|e| e.to_string())?;
        if let Some(n) = hub().node.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            n.roster_wake.store(true, Ordering::Release);
        }
        send_cmd(Cmd::SessionTick);
        emit_wake();
        Ok(())
    }

    pub fn tick_session(hosting_alive: bool, main_busy: bool) {
        let prev_host = hub().host_process_alive.swap(hosting_alive, Ordering::AcqRel);
        let prev_busy = hub().main_busy.swap(main_busy, Ordering::AcqRel);
        let srv_room = crate::stream::service::installed() && !host::room().is_empty();
        if hosting_alive || srv_room || prev_host != hosting_alive || prev_busy != main_busy || read_viewing_host().is_some() {
            if hub().node.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
                send_cmd(Cmd::SessionTick);
            } else if hosting_alive || srv_room || read_viewing_host().is_some() {
                let _ = ensure_node();
                send_cmd(Cmd::SessionTick);
            }
        }
    }

    pub fn take_notices() -> Vec<SharedFileNotice> {
        let Some(node) = hub().node.lock().unwrap_or_else(|e| e.into_inner()).clone() else { return Vec::new() };
        let out = node.state.lock().unwrap_or_else(|e| e.into_inner()).incoming_notices.drain(..).collect();
        out
    }

    pub fn release_main_ep() {
        let Some(tx) = hub().cmd_tx.lock().unwrap_or_else(|e| e.into_inner()).clone() else { return };
        let (done_tx, done_rx) = mpsc::sync_channel(1);
        if tx.send(Cmd::ReleaseMainEp(done_tx)).is_ok() {
            let _ = done_rx.recv_timeout(Duration::from_secs(2));
        }
    }

    pub fn shutdown() {
        let Some(tx) = hub().cmd_tx.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
        let (done_tx, done_rx) = mpsc::sync_channel(1);
        if tx.send(Cmd::Shutdown(done_tx)).is_ok() {
            let _ = done_rx.recv_timeout(Duration::from_secs(3));
        }
        *hub().node.lock().unwrap_or_else(|e| e.into_inner()) = None;
        hub().manual_active.store(false, Ordering::Release);
        hub().host_process_alive.store(false, Ordering::Release);
        hub().main_busy.store(false, Ordering::Release);
        *hub().main_block_until.lock().unwrap_or_else(|e| e.into_inner()) = None;
        clear_temp_peers();
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use iroh::endpoint::presets;
        use std::sync::atomic::AtomicU64;

        fn temp_dir(tag: &str) -> PathBuf {
            let p = std::env::temp_dir().join(format!("prisma-files-{tag}-{}-{}", std::process::id(), unix_now()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            p
        }

        async fn loopback_ep(sk: SecretKey, alpns: Vec<Vec<u8>>) -> Endpoint {
            Endpoint::builder(presets::Minimal).secret_key(sk).relay_mode(iroh::RelayMode::Disabled).alpns(alpns).bind().await.unwrap()
        }

        fn spawn_accept(node: Arc<FilesNode>, ep: Endpoint) -> tokio::task::JoinHandle<()> {
            tokio::spawn(async move {
                let fid = ep.id();
                while let Some(inc) = ep.accept().await {
                    let n2 = node.clone();
                    tokio::spawn(async move {
                        if let Ok(a) = inc.accept() {
                            if let Ok(conn) = a.await {
                                n2.handle_incoming(fid, conn).await;
                            }
                        }
                    });
                }
            })
        }

        #[test]
        fn safe_rel_path_rejects_traversal_reserved_and_control() {
            assert_eq!(safe_rel_path("sub/arquivo.bin"), Some(PathBuf::from("sub").join("arquivo.bin")));
            assert_eq!(safe_rel_path("a\\b\\c.txt"), Some(PathBuf::from("a").join("b").join("c.txt")));
            for bad in [
                "",
                "/",
                "\\a",
                "a/",
                "../fora.txt",
                "sub/../../fora.txt",
                "sub\\..\\fora.txt",
                "C:\\Windows\\win.ini",
                "C:foo",
                "\\\\server\\share\\a",
                "CON",
                "sub/con.txt",
                "LPT1.bin",
                "COM3",
                "nul",
                "pasta.",
                "pasta ",
                "sub//a.txt",
                "a\x00b",
                "a:stream",
                "bad?name",
            ] {
                assert_eq!(safe_rel_path(bad), None, "deveria rejeitar {bad:?}");
            }
        }

        #[test]
        fn part_meta_round_trip() {
            let m = PartMeta { share_id: 7, rel_path: "sub/a.bin".into(), size: 1_048_576, modified_unix: 1_700_000_000, written: 524_288 };
            let raw = serde_json::to_vec(&m).unwrap();
            let back: PartMeta = serde_json::from_slice(&raw).unwrap();
            assert_eq!((back.share_id, back.rel_path, back.size, back.modified_unix, back.written), (7, "sub/a.bin".into(), 1_048_576, 1_700_000_000, 524_288));
        }

        #[test]
        fn atomic_rename_creates_suffixes_without_overwriting() {
            let dir = temp_dir("suffix");
            let orig = dir.join("foto.png");
            std::fs::write(&orig, b"v1").unwrap();
            let p2 = dir.join("p2.prisma.part");
            std::fs::write(&p2, b"v2").unwrap();
            let r2 = rename_unique(&p2, &orig).unwrap();
            assert_eq!(r2, dir.join("foto (2).png"));
            let p3 = dir.join("p3.prisma.part");
            std::fs::write(&p3, b"v3").unwrap();
            let r3 = rename_unique(&p3, &orig).unwrap();
            assert_eq!(r3, dir.join("foto (3).png"));
            assert_eq!(std::fs::read(&orig).unwrap(), b"v1");
            assert_eq!(std::fs::read(&r2).unwrap(), b"v2");
            assert_eq!(std::fs::read(&r3).unwrap(), b"v3");
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn scan_dir_enforces_depth_limit() {
            let dir = temp_dir("depth");
            let mut cur = dir.clone();
            for i in 0..33 {
                cur = cur.join(format!("d{i}"));
                std::fs::create_dir(&cur).unwrap();
            }
            std::fs::write(cur.join("f.txt"), b"x").unwrap();
            let err = scan_dir(&dir).unwrap_err();
            assert!(err.contains("32"));
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn p2p_file_dir_resume_corrupt_traversal_and_roster() {
            let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
            let dir = temp_dir("p2p");
            let src_dir = dir.join("src");
            let dst_dir = dir.join("dst");
            let folder_src = src_dir.join("pacote");
            std::fs::create_dir_all(folder_src.join("sub")).unwrap();
            std::fs::create_dir_all(&dst_dir).unwrap();

            // 1 MiB aleatório determinístico.
            let payload: Vec<u8> = (0..(1024 * 1024)).map(|i| ((i * 131 + 17) & 0xFF) as u8).collect();
            let src_file = src_dir.join("grande.bin");
            std::fs::write(&src_file, &payload).unwrap();
            let src_meta = std::fs::metadata(&src_file).unwrap();
            let src_mod = modified_unix(&src_meta);
            let outside_secret = dir.join("segredo.txt");
            std::fs::write(&outside_secret, b"nao pode vazar").unwrap();
            std::fs::write(folder_src.join("a.txt"), b"ola pasta").unwrap();
            std::fs::write(folder_src.join("sub").join("b.bin"), &[9u8; 4096]).unwrap();

            let host_sk = SecretKey::from_bytes(&[11; 32]);
            let peer_b_sk = SecretKey::from_bytes(&[22; 32]);
            let peer_c_sk = SecretKey::from_bytes(&[33; 32]);
            let stranger_sk = SecretKey::from_bytes(&[44; 32]);
            let (host_id, b_id, c_id) = (host_sk.public(), peer_b_sk.public(), peer_c_sk.public());

            let node_host = FilesNode::new(
                host_sk.clone(),
                "Host".into(),
                Arc::new(move |who, _, _| (*who == b_id || *who == c_id).then(|| ("Visitante".into(), true, true))),
                Arc::new(|| {}),
            );
            let node_b = FilesNode::new(
                peer_b_sk.clone(),
                "PC-B".into(),
                Arc::new(move |who, ticket, sess| {
                    if *who == host_id {
                        return Some(("Host".into(), true, true));
                    }
                    if let (Some(t), Some(h)) = (ticket, sess.host_main_id) {
                        if verify_ticket(t, &h, Some(&sess.session_id), unix_now()).is_some_and(|(m, _)| m == *who) {
                            return Some(("Sessão".into(), true, true));
                        }
                    }
                    None
                }),
                Arc::new(|| {}),
            );
            let node_c = FilesNode::new(
                peer_c_sk.clone(),
                "PC-C".into(),
                Arc::new(move |who, ticket, sess| {
                    if *who == host_id {
                        return Some(("Host".into(), true, true));
                    }
                    if let (Some(t), Some(h)) = (ticket, sess.host_main_id) {
                        if verify_ticket(t, &h, Some(&sess.session_id), unix_now()).is_some_and(|(m, _)| m == *who) {
                            return Some(("Sessão".into(), true, true));
                        }
                    }
                    None
                }),
                Arc::new(|| {}),
            );

            assert_eq!(node_host.add_paths(&[src_file.display().to_string(), folder_src.display().to_string()]).unwrap(), 2);
            node_b.add_paths(&[folder_src.join("a.txt").display().to_string()]).unwrap();
            {
                let mut hst = node_host.state.lock().unwrap();
                hst.session.is_host = true;
                hst.session.guests.insert(b_id);
                hst.session.guests.insert(c_id);
                drop(hst);
                node_b.state.lock().unwrap().session.host_main_id = Some(host_id);
                node_c.state.lock().unwrap().session.host_main_id = Some(host_id);
            }

            rt.block_on(async {
                let ep_h = loopback_ep(node_host.files_sk.clone(), vec![ALPN_FILES.to_vec()]).await;
                let ep_b = loopback_ep(node_b.files_sk.clone(), vec![ALPN_FILES.to_vec()]).await;
                let ep_c = loopback_ep(node_c.files_sk.clone(), vec![ALPN_FILES.to_vec()]).await;
                let ep_s = loopback_ep(derive_files_sk(&stranger_sk), vec![ALPN_FILES.to_vec()]).await;

                let ah = spawn_accept(node_host.clone(), ep_h.clone());
                let ab = spawn_accept(node_b.clone(), ep_b.clone());
                let ac = spawn_accept(node_c.clone(), ep_c.clone());

                let (nb, nc) = (node_b.clone(), node_c.clone());
                let (epb, epc) = (ep_b.clone(), ep_c.clone());
                let h_addr = ep_h.addr();
                let b_connect = tokio::spawn({
                    let ha = h_addr.clone();
                    async move { nb.connect_peer(&epb, ha, Some(host_id)).await }
                });
                let c_connect = tokio::spawn({
                    let ha = h_addr.clone();
                    async move { nc.connect_peer(&epc, ha, Some(host_id)).await }
                });

                // Espera B e C receberem catálogo do Host e Roster + SessionTicket.
                for _ in 0..80 {
                    let b_ok = {
                        let st = node_b.state.lock().unwrap();
                        st.peers.get(&host_id).is_some_and(|p| p.catalog.len() == 2) && st.session.your_ticket.is_some()
                    };
                    let c_ok = {
                        let st = node_c.state.lock().unwrap();
                        st.session.your_ticket.is_some() && st.session.roster_peers.len() >= 3
                    };
                    if b_ok && c_ok {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }

                // 1) Desconhecido sem pareamento nem tíquete é recusado.
                let bad_conn = ep_s.connect(ep_h.addr(), ALPN_FILES).await.unwrap();
                let (mut s_send, mut s_recv) = bad_conn.open_bi().await.unwrap();
                let n = [5u8; 16];
                let ssig = stranger_sk.sign(&hello_payload(&ep_s.id(), &ep_h.id(), &n, None));
                write_ctrl_frame(
                    &mut s_send,
                    &StreamReq::Hello {
                        proto: 1,
                        main_id: net::hex(&stranger_sk.public()),
                        name: "Intruso".into(),
                        nonce: data_encoding::HEXLOWER.encode(&n),
                        sig: data_encoding::HEXLOWER.encode(&ssig.to_bytes()),
                        ticket: None,
                    },
                )
                .await
                .unwrap();
                assert!(matches!(read_ctrl_frame::<CtrlMsg>(&mut s_recv, 4096).await, Ok(Some(CtrlMsg::Rejected { .. })) | Err(_)));

                // 2) Path traversal na pasta é recusado em GetFile.
                let h_conn_on_b = node_b.state.lock().unwrap().peers.get(&host_id).unwrap().conn.clone();
                let (mut tsend, mut trecv) = h_conn_on_b.open_bi().await.unwrap();
                write_ctrl_frame(
                    &mut tsend,
                    &StreamReq::GetFile {
                        share_id: 2,
                        rel_path: Some("../../segredo.txt".into()),
                        offset: 0,
                        prefix_hash: None,
                        expected_size: None,
                        expected_modified_unix: None,
                    },
                )
                .await
                .unwrap();
                let resp: DataResp = read_ctrl_frame(&mut trecv, 4096).await.unwrap().unwrap();
                assert!(matches!(resp, DataResp::FileErr { .. }));

                // 3) Retomada `.prisma.part`: prepara 512 KiB válidos e verifica offset == 524_288.
                let dest_grande = dst_dir.join("grande.bin");
                let (p_path, m_path) = part_paths(&dest_grande);
                std::fs::write(&p_path, &payload[..524_288]).unwrap();
                std::fs::write(
                    &m_path,
                    serde_json::to_vec(&PartMeta {
                        share_id: 1,
                        rel_path: String::new(),
                        size: payload.len() as u64,
                        modified_unix: src_mod,
                        written: 524_288,
                    })
                    .unwrap(),
                )
                .unwrap();
                let resume_seen = Arc::new(AtomicU64::new(0));
                let tx_id = node_b
                    .spawn_download(&tokio::runtime::Handle::current(), &net::hex(&host_id), 1, &dst_dir.display().to_string(), Some(resume_seen.clone()))
                    .unwrap();
                for _ in 0..80 {
                    let st = node_b.state.lock().unwrap();
                    if st.transfers.iter().find(|t| t.id == tx_id).is_some_and(|t| t.state == FileTransferState::Done) {
                        break;
                    }
                    drop(st);
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                assert_eq!(resume_seen.load(Ordering::Relaxed), 524_288);
                assert_eq!(std::fs::read(&dest_grande).unwrap(), payload);
                assert!(!p_path.exists() && !m_path.exists());

                // 4) Hash inválido: apaga .part e .meta sem deixar destino corrompido.
                let bad_dst = dir.join("dst-hash");
                std::fs::create_dir_all(&bad_dst).unwrap();
                node_host.corrupt_next_tail.store(true, Ordering::SeqCst);
                let bad_tx = node_b.spawn_download(&tokio::runtime::Handle::current(), &net::hex(&host_id), 1, &bad_dst.display().to_string(), None).unwrap();
                for _ in 0..80 {
                    let st = node_b.state.lock().unwrap();
                    if st.transfers.iter().find(|t| t.id == bad_tx).is_some_and(|t| matches!(t.state, FileTransferState::Failed)) {
                        break;
                    }
                    drop(st);
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                let (bp, bm) = part_paths(&bad_dst.join("grande.bin"));
                assert!(!bad_dst.join("grande.bin").exists());
                assert!(!bp.exists() && !bm.exists());

                // 5) Mudança na origem durante retomada reinicia do byte 0 e conclui.
                let changed_payload: Vec<u8> = (0..(1024 * 1024)).map(|i| ((i * 7 + 3) & 0xFF) as u8).collect();
                let mut f_chg = OpenOptions::new().write(true).open(&src_file).unwrap();
                f_chg.write_all(&changed_payload[..64]).unwrap();
                drop(f_chg);
                let mut expected_changed = payload.clone();
                expected_changed[..64].copy_from_slice(&changed_payload[..64]);
                let chg_dst = dir.join("dst-chg");
                std::fs::create_dir_all(&chg_dst).unwrap();
                let (cp, cm) = part_paths(&chg_dst.join("grande.bin"));
                std::fs::write(&cp, &payload[..524_288]).unwrap();
                std::fs::write(
                    &cm,
                    serde_json::to_vec(&PartMeta { share_id: 1, rel_path: String::new(), size: payload.len() as u64, modified_unix: src_mod, written: 524_288 }).unwrap(),
                )
                .unwrap();
                let chg_seen = Arc::new(AtomicU64::new(999));
                let chg_tx = node_b.spawn_download(&tokio::runtime::Handle::current(), &net::hex(&host_id), 1, &chg_dst.display().to_string(), Some(chg_seen.clone())).unwrap();
                for _ in 0..80 {
                    let st = node_b.state.lock().unwrap();
                    if st.transfers.iter().find(|t| t.id == chg_tx).is_some_and(|t| t.state == FileTransferState::Done) {
                        break;
                    }
                    drop(st);
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                assert_eq!(chg_seen.load(Ordering::Relaxed), 0);
                assert_eq!(std::fs::read(chg_dst.join("grande.bin")).unwrap(), expected_changed);

                // 6) Baixar pasta completa + colisão sem sobrescrever.
                let dir_tx = node_b.spawn_download(&tokio::runtime::Handle::current(), &net::hex(&host_id), 2, &dst_dir.display().to_string(), None).unwrap();
                for _ in 0..80 {
                    let st = node_b.state.lock().unwrap();
                    if st.transfers.iter().find(|t| t.id == dir_tx).is_some_and(|t| t.state == FileTransferState::Done) {
                        break;
                    }
                    drop(st);
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                assert_eq!(std::fs::read(dst_dir.join("pacote").join("a.txt")).unwrap(), b"ola pasta");
                assert_eq!(std::fs::read(dst_dir.join("pacote").join("sub").join("b.bin")).unwrap(), vec![9u8; 4096]);

                // 7) C conecta direto em B usando SessionTicket emitido pelo Host (sem passar pelo Host).
                let c_to_b = node_c.clone();
                let epc2 = ep_c.clone();
                let b_fid = ep_b.addr();
                let c_task = tokio::spawn(async move { c_to_b.connect_peer(&epc2, b_fid, Some(b_id)).await });
                for _ in 0..80 {
                    if node_c.state.lock().unwrap().peers.get(&b_id).is_some_and(|p| p.catalog.len() == 1) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                let direct_dst = dir.join("dst-c2b");
                std::fs::create_dir_all(&direct_dst).unwrap();
                let d_tx = node_c.spawn_download(&tokio::runtime::Handle::current(), &net::hex(&b_id), 1, &direct_dst.display().to_string(), None).unwrap();
                for _ in 0..80 {
                    let st = node_c.state.lock().unwrap();
                    if st.transfers.iter().find(|t| t.id == d_tx).is_some_and(|t| t.state == FileTransferState::Done) {
                        break;
                    }
                    drop(st);
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                assert_eq!(std::fs::read(direct_dst.join("a.txt")).unwrap(), b"ola pasta");

                // 8) Cancelamento em voo para arquivo grande via RESET_STREAM.
                let big_file = src_dir.join("muito_grande.bin");
                std::fs::write(&big_file, vec![0xABu8; 16 * 1024 * 1024]).unwrap();
                node_host.add_paths(&[big_file.display().to_string()]).unwrap();
                let big_id = node_host.state.lock().unwrap().shares.last().unwrap().id;
                for _ in 0..40 {
                    if node_b.state.lock().unwrap().peers.get(&host_id).is_some_and(|p| p.catalog.iter().any(|i| i.id == big_id)) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                // Avisos de sessão: pré-sessão não avisa; item compartilhado na sessão notifica B e C sem duplicar e sem avisar quem enviou.
                let drain_notices = |n: &FilesNode| -> Vec<SharedFileNotice> {
                    n.state.lock().unwrap().incoming_notices.drain(..).collect()
                };
                let b_notices = drain_notices(&node_b);
                let c_notices = drain_notices(&node_c);
                assert_eq!(b_notices.len(), 1, "pré-sessão não notifica; só o item da sessão: {b_notices:?}");
                assert_eq!(c_notices.len(), 1, "pré-sessão não notifica; só o item da sessão: {c_notices:?}");
                assert!(b_notices[0].share_id == big_id && b_notices[0].peer_id == net::hex(&host_id));
                assert!(c_notices[0].share_id == big_id && c_notices[0].peer_id == net::hex(&host_id));
                assert!(drain_notices(&node_host).is_empty());
                {
                    let st = node_host.state.lock().unwrap();
                    node_host.broadcast_catalog_locked(&st);
                }
                tokio::time::sleep(Duration::from_millis(80)).await;
                assert!(drain_notices(&node_b).is_empty(), "reenvio do mesmo catálogo não duplica aviso");
                let c_tx = node_b.spawn_download(&tokio::runtime::Handle::current(), &net::hex(&host_id), big_id, &dst_dir.display().to_string(), None).unwrap();
                node_b.cancel_transfer(c_tx).unwrap();
                for _ in 0..40 {
                    let st = node_b.state.lock().unwrap();
                    if st.transfers.iter().find(|t| t.id == c_tx).is_some_and(|t| t.state == FileTransferState::Canceled) {
                        break;
                    }
                    drop(st);
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
                assert_eq!(
                    node_b.state.lock().unwrap().transfers.iter().find(|t| t.id == c_tx).unwrap().state,
                    FileTransferState::Canceled
                );

                // 9) Host baixa share_id 1 do visitante B (upload pela conexão de saída de B) e rejeita destino relativo.
                assert!(node_b.spawn_download(&tokio::runtime::Handle::current(), &net::hex(&host_id), 1, "pasta_relativa", None).is_err());
                let host_dst = dir.join("dst-host");
                std::fs::create_dir_all(&host_dst).unwrap();
                for _ in 0..40 {
                    if node_host.state.lock().unwrap().peers.get(&b_id).is_some_and(|p| p.catalog.len() == 1) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                let h_tx = node_host.spawn_download(&tokio::runtime::Handle::current(), &net::hex(&b_id), 1, &host_dst.display().to_string(), None).unwrap();
                for _ in 0..80 {
                    let st = node_host.state.lock().unwrap();
                    if st.transfers.iter().find(|t| t.id == h_tx).is_some_and(|t| t.state == FileTransferState::Done) {
                        break;
                    }
                    drop(st);
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                assert_eq!(std::fs::read(host_dst.join("a.txt")).unwrap(), b"ola pasta");

                // 10) Visitante B compartilha item novo na sessão: Host e C recebem aviso, B não recebe.
                let notice_file = dir.join("aviso-b.txt");
                std::fs::write(&notice_file, b"aviso").unwrap();
                let b_new = node_b.add_paths(&[notice_file.display().to_string()]).unwrap();
                assert_eq!(b_new, 1);
                let b_share_id = node_b.state.lock().unwrap().shares.last().unwrap().id;
                for _ in 0..60 {
                    let h_ok = node_host.state.lock().unwrap().incoming_notices.iter().any(|n| n.share_id == b_share_id);
                    let c_ok = node_c.state.lock().unwrap().incoming_notices.iter().any(|n| n.share_id == b_share_id);
                    if h_ok && c_ok {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                assert!(node_host.state.lock().unwrap().incoming_notices.iter().any(|n| n.share_id == b_share_id && n.name == "aviso-b.txt"));
                assert!(node_c.state.lock().unwrap().incoming_notices.iter().any(|n| n.share_id == b_share_id && n.name == "aviso-b.txt"));
                assert!(node_b.state.lock().unwrap().incoming_notices.iter().all(|n| n.name != "aviso-b.txt"));

                // 11) Visitante B reinicia no meio da sessão (next_id volta para 1): novo item ainda gera aviso no Host.
                node_host.state.lock().unwrap().incoming_notices.clear();
                b_connect.abort();
                ab.abort();
                ep_b.close().await;
                let node_b2 = FilesNode::new(
                    peer_b_sk.clone(),
                    "PC-B".into(),
                    Arc::new(move |who, _, _| (*who == host_id).then(|| ("Host".into(), true, true))),
                    Arc::new(|| {}),
                );
                node_b2.state.lock().unwrap().session.host_main_id = Some(host_id);
                let ep_b2 = loopback_ep(node_b2.files_sk.clone(), vec![ALPN_FILES.to_vec()]).await;
                let b2_connect = tokio::spawn({
                    let nb2 = node_b2.clone();
                    let epb2 = ep_b2.clone();
                    let ha = h_addr.clone();
                    async move { nb2.connect_peer(&epb2, ha, Some(host_id)).await }
                });
                for _ in 0..60 {
                    if node_host.state.lock().unwrap().peers.get(&b_id).is_some_and(|p| p.catalog.is_empty()) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                assert_eq!(node_b2.add_paths(&[notice_file.display().to_string()]).unwrap(), 1);
                for _ in 0..60 {
                    if node_host.state.lock().unwrap().incoming_notices.iter().any(|n| n.share_id == 1 && n.name == "aviso-b.txt") {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                assert!(node_host.state.lock().unwrap().incoming_notices.iter().any(|n| n.share_id == 1 && n.name == "aviso-b.txt"));

                b2_connect.abort();
                c_connect.abort();
                c_task.abort();
                ah.abort();
                ac.abort();
                ep_h.close().await;
                ep_b2.close().await;
                ep_c.close().await;
                ep_s.close().await;
            });

            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn junction_and_symlink_blocked() {
            let dir = temp_dir("junction");
            let outside = dir.join("fora");
            let shared = dir.join("compartilhado");
            let junc_in_shared = shared.join("atalho");
            let top_junc = dir.join("atalho_raiz");
            std::fs::create_dir_all(&outside).unwrap();
            std::fs::create_dir_all(&shared).unwrap();
            std::fs::write(outside.join("secreto.txt"), b"sigilo").unwrap();
            std::fs::write(shared.join("normal.txt"), b"visivel").unwrap();

            let mk1 = std::process::Command::new("cmd")
                .args(["/c", "mklink", "/J", &junc_in_shared.display().to_string(), &outside.display().to_string()])
                .output()
                .unwrap();
            let mk2 = std::process::Command::new("cmd")
                .args(["/c", "mklink", "/J", &top_junc.display().to_string(), &outside.display().to_string()])
                .output()
                .unwrap();
            assert!(mk1.status.success() && mk2.status.success());

            let sk = SecretKey::from_bytes(&[55; 32]);
            let node = FilesNode::new(sk, "Teste".into(), Arc::new(|_, _, _| None), Arc::new(|| {}));
            assert!(node.add_paths(&[top_junc.display().to_string()]).is_err());

            let (bytes, entries) = scan_dir(&shared).unwrap();
            assert_eq!(bytes, 7);
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].rel_path, "normal.txt");

            let _ = std::fs::remove_dir(&junc_in_shared);
            let _ = std::fs::remove_dir(&top_junc);
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn exclusive_targeted_share_narrows_existing_entry() {
            let dir = temp_dir("exclusive");
            std::fs::create_dir_all(&dir).unwrap();
            let file = dir.join("doc.txt");
            std::fs::write(&file, b"conteudo").unwrap();
            let sk = SecretKey::from_bytes(&[61; 32]);
            let a = SecretKey::from_bytes(&[62; 32]).public();
            let b = SecretKey::from_bytes(&[63; 32]).public();
            let node = FilesNode::new(sk, "Teste".into(), Arc::new(|_, _, _| None), Arc::new(|| {}));
            // Compartilhado primeiro para todos (`allowed_peers = None`).
            node.add_paths(&[file.display().to_string()]).unwrap();
            assert_eq!(node.catalog_wire_for(Some(&b)).1.len(), 1);
            // Depois compartilhado com `exclusive = true` só para `a`: `b` deixa de ver.
            node.add_paths_with_peers(&[file.display().to_string()], Some(vec![a]), true).unwrap();
            assert_eq!(node.catalog_wire_for(Some(&a)).1.len(), 1);
            assert!(node.catalog_wire_for(Some(&b)).1.is_empty());
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

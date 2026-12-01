//! Sincronização P2P em tempo real dos lembretes via `iroh` entre PCs pareados.
//! Compila limpo também com `--no-default-features` (sem a feature `stream`).

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PeerInfo {
    pub id: String,
    pub name: String,
    pub online: bool,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct InviteInfo {
    pub code: String,
    pub until: u64,
    pub published: Option<bool>,
}

#[derive(Clone, Debug, Default)]
pub struct P2pSnapshot {
    pub available: bool,
    pub running: bool,
    pub my_name: String,
    pub my_id_short: String,
    pub peers: Vec<PeerInfo>,
    pub invite: Option<InviteInfo>,
    pub pair_busy: bool,
    pub pair_status: Option<(bool, String)>,
}

#[cfg(feature = "stream")]
mod imp {
    use std::collections::HashMap;
    use std::io;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::Duration;

    use iroh::endpoint::{presets, Connection};
    use iroh::{Endpoint, EndpointId, SecretKey};
    use tokio::sync::Notify;
    use windows::core::w;
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::*;

    use super::{InviteInfo, P2pSnapshot, PeerInfo};
    use crate::reminders::{apply_remote_doc, invalidate_ui, is_active, mark_sync_settled, my_pc_name, reminders_dir, sync_doc_copy, SyncDoc};
    use crate::stream::{code, unix_now};

    static PEERS_LOCK: Mutex<()> = Mutex::new(());

    const ALPN_SYNC: &[u8] = b"prisma/lembretes/1";
    const ALPN_PAIR: &[u8] = b"prisma/lembretes-pair/1";
    const MAX_SYNC_BYTES: usize = 2 << 20;
    const INVITE_SECS: u64 = 600;
    const SYNC_PERIOD: Duration = Duration::from_secs(30);

    #[derive(Clone)]
    struct Peer {
        id: EndpointId,
        name: String,
    }

    struct ActiveInvite {
        code: String,
        secret: [u8; 16],
        until: u64,
        published: Option<bool>,
        used: bool,
        tries: HashMap<EndpointId, usize>,
        total_tries: usize,
    }

    enum Cmd {
        KickSync,
        MakeInvite,
        PairCode(String),
        Stop,
    }

    struct State {
        running: bool,
        my_id_short: String,
        online: HashMap<EndpointId, bool>,
        invite: Option<ActiveInvite>,
        pair_busy: bool,
        pair_status: Option<(bool, String)>,
        cmds: Vec<Cmd>,
    }

    static STATE: OnceLock<Mutex<State>> = OnceLock::new();
    static WAKE: OnceLock<Arc<Notify>> = OnceLock::new();

    fn state() -> &'static Mutex<State> {
        STATE.get_or_init(|| {
            Mutex::new(State {
                running: false,
                my_id_short: String::new(),
                online: HashMap::new(),
                invite: None,
                pair_busy: false,
                pair_status: None,
                cmds: Vec::new(),
            })
        })
    }

    fn wake() -> &'static Arc<Notify> {
        WAKE.get_or_init(|| Arc::new(Notify::new()))
    }

    fn hex_id(id: &EndpointId) -> String {
        data_encoding::HEXLOWER.encode(id.as_bytes())
    }

    fn id_from_hex(s: &str) -> Option<EndpointId> {
        let b = data_encoding::HEXLOWER_PERMISSIVE.decode(s.as_bytes()).ok()?;
        EndpointId::from_bytes(b.as_slice().try_into().ok()?).ok()
    }

    fn clean_name(s: &str) -> String {
        let t: String = s.chars().filter(|c| !c.is_control()).take(40).collect();
        let t = t.trim();
        if t.is_empty() { "PC".into() } else { t.to_string() }
    }

    unsafe fn dpapi(data: &[u8], protect: bool) -> Option<Vec<u8>> {
        let entropy = b"Prisma lembretes p2p";
        let inp = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
        let ent = CRYPT_INTEGER_BLOB { cbData: entropy.len() as u32, pbData: entropy.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB::default();
        let ok = if protect {
            CryptProtectData(&inp, w!("Prisma"), Some(&ent), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        } else {
            CryptUnprotectData(&inp, None, Some(&ent), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        };
        ok.ok()?;
        if out.pbData.is_null() {
            return None;
        }
        let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(out.pbData as *mut _)));
        Some(v)
    }

    fn identity() -> io::Result<SecretKey> {
        let dir = reminders_dir();
        let p = dir.join("identidade.bin");
        if let Ok(blob) = std::fs::read(&p) {
            return match unsafe { dpapi(&blob, false) } {
                Some(b) if b.len() == 32 => Ok(SecretKey::from_bytes(b[..].try_into().unwrap())),
                _ => Err(io::Error::other("identidade dos lembretes ilegível")),
            };
        }
        let sk = SecretKey::generate();
        let blob = unsafe { dpapi(&sk.to_bytes(), true) }.ok_or_else(|| io::Error::other("DPAPI recusou proteger a chave"))?;
        std::fs::create_dir_all(&dir)?;
        crate::config::write_safe(&p, blob)?;
        Ok(sk)
    }

    fn peers_path() -> PathBuf {
        reminders_dir().join("pares.tsv")
    }

    fn load_peers_unlocked() -> Vec<Peer> {
        let Ok(txt) = std::fs::read_to_string(peers_path()) else {
            return Vec::new();
        };
        txt.lines()
            .filter_map(|l| {
                if l.starts_with('#') {
                    return None;
                }
                let (id, name) = l.split_once('\t')?;
                Some(Peer { id: id_from_hex(id.trim())?, name: clean_name(name) })
            })
            .collect()
    }

    fn load_peers() -> Vec<Peer> {
        let _g = PEERS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        load_peers_unlocked()
    }

    fn save_peers_unlocked(list: &[Peer]) -> io::Result<()> {
        let dir = reminders_dir();
        std::fs::create_dir_all(&dir)?;
        let mut s = String::from("# PCs pareados no Lembretes (id, nome)\n");
        for p in list {
            s.push_str(&format!("{}\t{}\n", hex_id(&p.id), clean_name(&p.name)));
        }
        crate::config::write_safe(&peers_path(), s)
    }

    fn remember_peer(id: EndpointId, name: &str) {
        {
            let _g = PEERS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let mut list = load_peers_unlocked();
            let name = clean_name(name);
            if let Some(p) = list.iter_mut().find(|p| p.id == id) {
                p.name = name;
            } else {
                list.push(Peer { id, name });
            }
            let _ = save_peers_unlocked(&list);
        }
        invalidate_ui();
    }

    pub fn start() {
        {
            let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
            g.cmds.retain(|c| !matches!(c, Cmd::Stop));
            if g.running {
                return;
            }
            g.running = true;
        }
        let _ = std::thread::Builder::new().name("lembretes-p2p".into()).spawn(worker);
    }

    pub fn stop() {
        let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
        if !g.running {
            return;
        }
        g.cmds.push(Cmd::Stop);
        drop(g);
        wake().notify_one();
    }

    pub fn kick() {
        let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
        if !g.running {
            return;
        }
        g.cmds.push(Cmd::KickSync);
        drop(g);
        wake().notify_one();
    }

    pub fn generate_invite() {
        start();
        let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
        g.cmds.push(Cmd::MakeInvite);
        drop(g);
        wake().notify_one();
    }

    pub fn pair_with_code(raw: &str) {
        start();
        let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
        g.pair_busy = true;
        g.pair_status = None;
        g.cmds.push(Cmd::PairCode(raw.to_string()));
        drop(g);
        wake().notify_one();
        invalidate_ui();
    }

    pub fn remove_peer(id_hex: &str) {
        if let Some(id) = id_from_hex(id_hex) {
            {
                let _g = PEERS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
                let mut list = load_peers_unlocked();
                list.retain(|p| p.id != id);
                let _ = save_peers_unlocked(&list);
            }
            state().lock().unwrap_or_else(|e| e.into_inner()).online.remove(&id);
            invalidate_ui();
        }
    }

    pub fn snapshot() -> P2pSnapshot {
        let g = state().lock().unwrap_or_else(|e| e.into_inner());
        let peers = load_peers()
            .into_iter()
            .map(|p| PeerInfo {
                online: g.online.get(&p.id).copied().unwrap_or(false),
                id: hex_id(&p.id),
                name: p.name,
            })
            .collect();
        let now = unix_now();
        let invite = g.invite.as_ref().filter(|i| !i.used && i.until > now).map(|i| InviteInfo {
            code: i.code.clone(),
            until: i.until,
            published: i.published,
        });
        let id_short = if !g.my_id_short.is_empty() {
            g.my_id_short.clone()
        } else {
            identity().map(|k| k.public().fmt_short().to_string()).unwrap_or_default()
        };
        P2pSnapshot {
            available: true,
            running: g.running,
            my_name: my_pc_name(),
            my_id_short: id_short,
            peers,
            invite,
            pair_busy: g.pair_busy,
            pair_status: g.pair_status.clone(),
        }
    }

    fn worker() {
        let Ok(sk) = identity() else {
            state().lock().unwrap_or_else(|e| e.into_inner()).running = false;
            return;
        };
        let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
            state().lock().unwrap_or_else(|e| e.into_inner()).running = false;
            return;
        };
        rt.block_on(async move {
            let ep = match Endpoint::builder(presets::N0)
                .secret_key(sk)
                .alpns(vec![ALPN_SYNC.to_vec(), ALPN_PAIR.to_vec()])
                .ca_tls_config(code::ca())
                .bind()
                .await
            {
                Ok(ep) => ep,
                Err(_) => {
                    state().lock().unwrap_or_else(|e| e.into_inner()).running = false;
                    return;
                }
            };
            {
                let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
                g.my_id_short = ep.id().fmt_short().to_string();
            }
            invalidate_ui();
            let _ = tokio::time::timeout(Duration::from_secs(6), ep.online()).await;

            let accept_ep = ep.clone();
            let accept_task = tokio::spawn(accept_loop(accept_ep));

            let mut next_sync = tokio::time::Instant::now() + Duration::from_secs(2);
            loop {
                if !is_active() {
                    break;
                }
                let cmds = {
                    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
                    std::mem::take(&mut g.cmds)
                };
                let mut stop_now = false;
                let mut kick_now = false;
                for cmd in cmds {
                    match cmd {
                        Cmd::Stop => stop_now = true,
                        Cmd::KickSync => kick_now = true,
                        Cmd::MakeInvite => {
                            let ep_c = ep.clone();
                            tokio::spawn(make_invite_async(ep_c));
                        }
                        Cmd::PairCode(raw) => {
                            let ep_c = ep.clone();
                            tokio::spawn(run_pair_client(ep_c, raw));
                        }
                    }
                }
                if stop_now || !is_active() {
                    break;
                }
                if kick_now {
                    // Agrupa alterações rápidas seguidas na UI antes de transmitir aos pares.
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    sync_all_peers(&ep).await;
                    next_sync = tokio::time::Instant::now() + SYNC_PERIOD;
                } else if tokio::time::Instant::now() >= next_sync {
                    sync_all_peers(&ep).await;
                    next_sync = tokio::time::Instant::now() + SYNC_PERIOD;
                }
                let sleep = tokio::time::sleep_until(next_sync);
                tokio::select! {
                    _ = sleep => {}
                    _ = wake().notified() => {}
                }
            }
            accept_task.abort();
            ep.close().await;
            let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
            g.running = false;
            g.online.clear();
        });
        invalidate_ui();
    }

    async fn make_invite_async(ep: Endpoint) {
        let shown = code::new_code();
        let norm = code::normalize(&shown).unwrap_or_default();
        let Ok(root) = tokio::task::spawn_blocking(move || code::stretch(&norm)).await else {
            return;
        };
        let secret = code::secret(&root);
        let until = unix_now() + INVITE_SECS;
        {
            let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
            g.invite = Some(ActiveInvite {
                code: shown,
                secret,
                until,
                published: None,
                used: false,
                tries: HashMap::new(),
                total_tries: 0,
            });
        }
        invalidate_ui();
        let addr = ep.addr();
        let n = code::publish(&root, &addr, until).await;
        let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(inv) = &mut g.invite {
            if inv.secret == secret {
                inv.published = Some(n > 0);
            }
        }
        drop(g);
        invalidate_ui();
    }

    async fn run_pair_client(ep: Endpoint, raw: String) {
        let res: Result<String, String> = async {
            let norm = code::normalize(&raw).ok_or_else(|| "Código inválido (use 8 letras/números, ex.: K7M2-QX9P)".to_string())?;
            let norm_c = norm.clone();
            let root = tokio::task::spawn_blocking(move || code::stretch(&norm_c)).await.map_err(|e| e.to_string())?;
            let addr = code::resolve(&root)
                .await
                .map_err(|e| crate::i18n::tr("Não achei o PC ({})").replace("{}", &e.to_string()))?;
            let secret = code::secret(&root);
            let host_id = addr.id;
            let conn = tokio::time::timeout(Duration::from_secs(20), ep.connect(addr, ALPN_PAIR))
                .await
                .map_err(|_| "O outro PC não respondeu".to_string())?
                .map_err(|e| e.to_string())?;
            let (mut send, mut recv) = conn.open_bi().await.map_err(|e| e.to_string())?;
            let mut msg = secret.to_vec();
            msg.extend_from_slice(my_pc_name().as_bytes());
            send.write_all(&msg).await.map_err(|e| e.to_string())?;
            send.finish().map_err(|e| e.to_string())?;
            let reply = recv.read_to_end(256).await.map_err(|e| e.to_string())?;
            conn.close(0u32.into(), b"ok");
            match reply.split_first() {
                Some((1, name_bytes)) => {
                    let name = clean_name(&String::from_utf8_lossy(name_bytes));
                    remember_peer(host_id, &name);
                    state().lock().unwrap_or_else(|e| e.into_inner()).online.insert(host_id, true);
                    Ok(name)
                }
                _ => Err("Pareamento recusado ou código vencido".into()),
            }
        }
        .await;

        let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
        g.pair_busy = false;
        match res {
            Ok(name) => {
                g.pair_status = Some((true, crate::i18n::tr("Pareado com «{}» ✓").replace("{}", &name)));
                g.cmds.push(Cmd::KickSync);
                drop(g);
                wake().notify_one();
            }
            Err(e) => {
                g.pair_status = Some((false, e));
            }
        }
        invalidate_ui();
    }

    async fn accept_loop(ep: Endpoint) {
        while let Some(incoming) = ep.accept().await {
            tokio::spawn(async move {
                let Ok(connecting) = incoming.accept() else { return };
                let Ok(conn) = connecting.await else { return };
                if conn.alpn() == ALPN_PAIR {
                    handle_pair(conn).await;
                } else if conn.alpn() == ALPN_SYNC {
                    handle_sync_server(conn).await;
                } else {
                    conn.close(3u32.into(), b"alpn");
                }
            });
        }
    }

    async fn handle_pair(conn: Connection) {
        let who = conn.remote_id();
        let run = async {
            let (mut send, mut recv) = conn.accept_bi().await.ok()?;
            let msg = recv.read_to_end(256).await.ok()?;
            if msg.len() < 16 {
                return None;
            }
            let (secret, name_bytes) = msg.split_at(16);
            let name = clean_name(&String::from_utf8_lossy(name_bytes));
            let now = unix_now();
            enum InviteOutcome {
                None,
                Accept,
                Reject,
            }
            let outcome = {
                let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
                if let Some(inv) = &mut g.invite {
                    if inv.used || inv.until <= now || inv.total_tries >= 50 {
                        InviteOutcome::Reject
                    } else {
                        let t = inv.tries.entry(who).or_insert(0);
                        *t += 1;
                        inv.total_tries += 1;
                        if *t <= 5 && inv.secret == secret {
                            inv.used = true;
                            InviteOutcome::Accept
                        } else {
                            InviteOutcome::Reject
                        }
                    }
                } else {
                    InviteOutcome::None
                }
            };
            let accepted = match outcome {
                InviteOutcome::None => {
                    let _ = send.write_all(&[0]).await;
                    let _ = send.finish();
                    return None;
                }
                InviteOutcome::Reject => false,
                InviteOutcome::Accept => true,
            };
            let mut reply = vec![accepted as u8];
            if accepted {
                remember_peer(who, &name);
                {
                    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
                    g.online.insert(who, true);
                    g.pair_status = Some((true, crate::i18n::tr("Pareado com «{}» ✓").replace("{}", &name)));
                    g.cmds.push(Cmd::KickSync);
                }
                wake().notify_one();
                reply.extend_from_slice(my_pc_name().as_bytes());
            }
            send.write_all(&reply).await.ok()?;
            send.finish().ok()?;
            let _ = tokio::time::timeout(Duration::from_secs(5), conn.closed()).await;
            Some(())
        };
        let _ = tokio::time::timeout(Duration::from_secs(10), run).await;
        invalidate_ui();
    }

    async fn handle_sync_server(conn: Connection) {
        let who = conn.remote_id();
        if !load_peers().iter().any(|p| p.id == who) {
            conn.close(1u32.into(), b"nao pareado");
            return;
        }
        state().lock().unwrap_or_else(|e| e.into_inner()).online.insert(who, true);
        let run = async {
            let (mut send, mut recv) = conn.accept_bi().await.ok()?;
            let raw = recv.read_to_end(MAX_SYNC_BYTES).await.ok()?;
            if let Ok(remote_doc) = serde_json::from_slice::<SyncDoc>(&raw) {
                apply_remote_doc(&remote_doc);
            }
            let (local_doc, _) = sync_doc_copy();
            if let Ok(out) = serde_json::to_vec(&local_doc) {
                if out.len() <= MAX_SYNC_BYTES {
                    let _ = send.write_all(&out).await;
                    let _ = send.finish();
                }
            }
            let _ = tokio::time::timeout(Duration::from_secs(5), conn.closed()).await;
            Some(())
        };
        let _ = tokio::time::timeout(Duration::from_secs(10), run).await;
        invalidate_ui();
    }

    async fn sync_all_peers(ep: &Endpoint) {
        let peers = load_peers();
        if peers.is_empty() {
            mark_sync_settled();
            return;
        }
        let (local_doc, _) = sync_doc_copy();
        let Ok(payload) = serde_json::to_vec(&local_doc) else { return };
        if payload.len() > MAX_SYNC_BYTES {
            return;
        }
        let payload = Arc::new(payload);
        let mut set = tokio::task::JoinSet::new();
        for p in peers {
            let ep = ep.clone();
            let payload = payload.clone();
            set.spawn(async move {
                let res = tokio::time::timeout(Duration::from_secs(6), async {
                    let conn = ep.connect(p.id, ALPN_SYNC).await.ok()?;
                    let (mut send, mut recv) = conn.open_bi().await.ok()?;
                    send.write_all(&payload).await.ok()?;
                    send.finish().ok()?;
                    let reply = recv.read_to_end(MAX_SYNC_BYTES).await.ok()?;
                    conn.close(0u32.into(), b"ok");
                    serde_json::from_slice::<SyncDoc>(&reply).ok()
                })
                .await
                .ok()
                .flatten();
                (p.id, res)
            });
        }
        let mut changed_status = false;
        while let Some(res) = set.join_next().await {
            let Ok((id, doc_opt)) = res else { continue };
            let online = doc_opt.is_some();
            if let Some(doc) = doc_opt {
                apply_remote_doc(&doc);
            }
            let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
            if g.online.insert(id, online) != Some(online) {
                changed_status = true;
            }
        }
        mark_sync_settled();
        if changed_status {
            invalidate_ui();
        }
    }
}

#[cfg(not(feature = "stream"))]
mod imp {
    use super::P2pSnapshot;

    pub fn start() {}
    pub fn stop() {}
    pub fn kick() {}
    pub fn generate_invite() {}
    pub fn pair_with_code(_raw: &str) {}
    pub fn remove_peer(_id_hex: &str) {}
    pub fn snapshot() -> P2pSnapshot {
        P2pSnapshot { available: false, ..Default::default() }
    }
}

pub use imp::{generate_invite, kick, pair_with_code, remove_peer, snapshot, start, stop};


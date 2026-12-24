//! Sincronização assíncrona dos lembretes pelo Google Drive (`Prisma Lembretes/reminders.json`).
//! Reaproveita OAuth (`drive.file`) e o cliente `Drive` do Backup sem alterar escopos.

use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::backup::gdrive::Drive;
use crate::backup::oauth;
use crate::backup::provider::{Ctl, Provider, Up};

use super::{apply_remote_doc, is_active, reminders_dir, set_drive_status, utc_now_secs, SyncDoc};

const DRIVE_FOLDER: &str = "Prisma Lembretes";
const DRIVE_FILE: &str = "reminders.json";
const PERIODIC_SECS: u64 = 120;

struct Control {
    running: bool,
    kicked: bool,
    stop: bool,
}

#[derive(Clone, PartialEq, Eq)]
struct LastDriveSync {
    local_gen: u64,
    remote_id: String,
    remote_size: u64,
    remote_sha256: String,
    remote_modified: String,
}

static CTL: OnceLock<(Mutex<Control>, Condvar)> = OnceLock::new();
static LAST_SYNC: OnceLock<Mutex<Option<LastDriveSync>>> = OnceLock::new();

fn last_sync() -> &'static Mutex<Option<LastDriveSync>> {
    LAST_SYNC.get_or_init(|| Mutex::new(None))
}

fn ctl() -> &'static (Mutex<Control>, Condvar) {
    CTL.get_or_init(|| (Mutex::new(Control { running: false, kicked: false, stop: false }), Condvar::new()))
}

pub fn start() {
    let (m, cv) = ctl();
    {
        let mut g = m.lock().unwrap_or_else(|e| e.into_inner());
        g.stop = false;
        g.kicked = true;
        if g.running {
            cv.notify_all();
            return;
        }
        g.running = true;
    }
    let _ = std::thread::Builder::new().name("lembretes-drive".into()).spawn(worker);
}

pub fn kick() {
    let (m, cv) = ctl();
    let mut g = m.lock().unwrap_or_else(|e| e.into_inner());
    g.kicked = true;
    cv.notify_all();
}

pub fn stop() {
    let (m, cv) = ctl();
    let mut g = m.lock().unwrap_or_else(|e| e.into_inner());
    g.stop = true;
    cv.notify_all();
}

fn worker() {
    let (m, cv) = ctl();
    let mut last_run = Instant::now() - Duration::from_secs(PERIODIC_SECS);
    loop {
        let should_run = {
            let mut g = m.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if g.stop || !is_active() {
                    g.running = false;
                    return;
                }
                if g.kicked || last_run.elapsed() >= Duration::from_secs(PERIODIC_SECS) {
                    g.kicked = false;
                    break true;
                }
                let wait = Duration::from_secs(PERIODIC_SECS).saturating_sub(last_run.elapsed()).min(Duration::from_secs(5));
                let (ng, _) = cv.wait_timeout(g, wait).unwrap_or_else(|e| e.into_inner());
                g = ng;
            }
        };
        if !should_run {
            continue;
        }
        // Pequeno agrupamento para evitar múltiplos uploads durante digitação/edição em sequência.
        std::thread::sleep(Duration::from_millis(600));
        if !is_active() || m.lock().unwrap_or_else(|e| e.into_inner()).stop {
            continue;
        }
        last_run = Instant::now();
        run_sync_round();
    }
}

pub fn run_sync_round() {
    if !oauth::has_client() || !oauth::logged_in() {
        super::mark_sync_settled();
        set_drive_status(false, None, None);
        return;
    }
    set_drive_status(true, None, None);
    match sync_once() {
        Ok((merged_opt, mutated_during)) => {
            if let Some(merged) = merged_opt {
                apply_remote_doc(&merged);
            }
            super::mark_sync_settled();
            set_drive_status(false, None, Some(utc_now_secs() as u64));
            if mutated_during {
                kick();
            }
        }
        Err(e) => {
            super::mark_sync_settled();
            set_drive_status(false, Some(e), None);
        }
    }
}

fn download_doc(pv: &Drive, file_id: &str, tmp: &std::path::Path) -> Result<SyncDoc, String> {
    pv.download(file_id, tmp)?;
    let parsed = std::fs::read(tmp).ok().and_then(|b| serde_json::from_slice::<SyncDoc>(&b).ok());
    let _ = std::fs::remove_file(tmp);
    parsed.ok_or_else(|| format!("{DRIVE_FILE} ilegível no Drive"))
}

fn sync_once() -> Result<(Option<SyncDoc>, bool), String> {
    let pv = Drive::new(1 << 20).ok_or_else(|| "WinHTTP indisponível".to_string())?;
    let folder = pv.mkdir(pv.root(), DRIVE_FOLDER)?;
    let existing = pv.list(&folder)?.into_iter().find(|r| !r.dir && r.name == DRIVE_FILE);
    let cur_gen = super::local_gen();

    // Se nem a revisão local nem os metadados remotos (id/tamanho/sha256/modified) mudaram, evita download e re-serialização.
    if let Some(ref r) = existing {
        if !r.sha256.is_empty() || !r.modified.is_empty() {
            let g = last_sync().lock().unwrap_or_else(|e| e.into_inner());
            if g.as_ref().is_some_and(|prev| {
                prev.local_gen == cur_gen
                    && prev.remote_id == r.id
                    && prev.remote_size == r.size
                    && prev.remote_sha256 == r.sha256
                    && prev.remote_modified == r.modified
            }) {
                return Ok((None, false));
            }
        }
    }

    let tmp_dir = reminders_dir().join("tmp");
    let _ = std::fs::create_dir_all(&tmp_dir);
    let tmp = tmp_dir.join(DRIVE_FILE);

    let (remote_meta, remote_doc) = match existing {
        Some(r) => {
            let doc = download_doc(&pv, &r.id, &tmp)?;
            (Some(r), Some(doc))
        }
        None => (None, None),
    };
    let remote_id = remote_meta.as_ref().map(|r| r.id.clone());

    // Pega o estado local mais recente DEPOIS do download remoto para não perder edições recentes da UI.
    let (mut merged, history_limit, gen_snap) = super::sync_doc_with_gen();
    let mut changed_local = match &remote_doc {
        Some(r) => super::merge_sync_doc(&mut merged, r, history_limit),
        None => false,
    };

    let need_upload = match &remote_doc {
        None => !merged.reminders.is_empty() || !merged.history.is_empty() || !merged.tombstones.is_empty(),
        Some(r) => *r != merged,
    };

    let mut synced_remote = remote_meta;
    if need_upload {
        let cached_bytes = if !changed_local { super::sync_doc_pretty_bytes_for_gen(gen_snap) } else { None };
        let owned_bytes;
        let bytes: &[u8] = if let Some(ref arc) = cached_bytes {
            arc.as_ref()
        } else {
            owned_bytes = serde_json::to_vec_pretty(&merged).map_err(|e| e.to_string())?;
            &owned_bytes
        };
        std::fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
        let ft = unsafe { windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime() };
        let mtime = ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64);
        let up = Up {
            path: &tmp,
            name: DRIVE_FILE,
            parent: &folder,
            id: remote_id.as_deref(),
            size: bytes.len() as u64,
            mtime,
            digest: None,
        };
        let res = pv.upload(&up, &Ctl { sent: &|_| {}, hold: &|| {} });
        let _ = std::fs::remove_file(&tmp);
        let (uploaded, _) = res?;
        synced_remote = Some(uploaded);

        // Se dois PCs criaram `reminders.json` ao mesmo tempo na 1ª sincronização, consolida e remove a duplicata.
        if remote_id.is_none() {
            let mut created: Vec<_> = pv.list(&folder)?.into_iter().filter(|r| !r.dir && r.name == DRIVE_FILE).collect();
            if created.len() > 1 {
                created.sort_by(|a, b| a.id.cmp(&b.id));
                let keeper = created.remove(0);
                let mut consolidated = merged.clone();
                for extra in created {
                    if let Ok(doc) = download_doc(&pv, &extra.id, &tmp) {
                        if super::merge_sync_doc(&mut consolidated, &doc, history_limit) {
                            changed_local = true;
                        }
                    }
                    let _ = pv.trash(&extra.id);
                }
                if consolidated != merged {
                    merged = consolidated;
                    let bytes2 = serde_json::to_vec_pretty(&merged).map_err(|e| e.to_string())?;
                    std::fs::write(&tmp, &bytes2).map_err(|e| e.to_string())?;
                    let up2 = Up { path: &tmp, name: DRIVE_FILE, parent: &folder, id: Some(&keeper.id), size: bytes2.len() as u64, mtime, digest: None };
                    let res2 = pv.upload(&up2, &Ctl { sent: &|_| {}, hold: &|| {} });
                    let _ = std::fs::remove_file(&tmp);
                    if let Ok((up_rem, _)) = res2 {
                        synced_remote = Some(up_rem);
                    }
                }
            }
        }
    }

    let mutated_during = super::local_gen() != gen_snap;
    if !changed_local && !mutated_during {
        if let Some(r) = synced_remote {
            *last_sync().lock().unwrap_or_else(|e| e.into_inner()) = Some(LastDriveSync {
                local_gen: gen_snap,
                remote_id: r.id,
                remote_size: r.size,
                remote_sha256: r.sha256,
                remote_modified: r.modified,
            });
        }
    } else {
        *last_sync().lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
    Ok((changed_local.then_some(merged), mutated_during))
}

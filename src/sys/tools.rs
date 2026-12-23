//! Ferramentas do Windows com saída ao vivo, cancelamento por JobObject e veredito em português.
//! Código de saída engana (sfc, defrag, pnputil), então cada fluxo decide pelo que realmente importa.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::{w, HSTRING, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_INVALID_SERVICE_CONTROL, ERROR_SERVICE_ALREADY_RUNNING,
    ERROR_SERVICE_DISABLED, ERROR_SERVICE_DOES_NOT_EXIST, ERROR_SERVICE_NOT_ACTIVE, HANDLE,
    LPARAM, WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::Globalization::*;
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::Services::{
    CloseServiceHandle, ControlService, OpenSCManagerW, OpenServiceW, QueryServiceStatus,
    StartServiceW, SC_HANDLE, SC_MANAGER_CONNECT, SERVICE_CONTROL_STOP, SERVICE_QUERY_STATUS,
    SERVICE_RUNNING, SERVICE_START, SERVICE_START_PENDING, SERVICE_STATUS, SERVICE_STOP,
    SERVICE_STOPPED, SERVICE_STOP_PENDING,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};
use windows::Win32::UI::Shell::FOLDERID_LocalAppData;
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW};

use super::disks::Level;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CBS_ADAPTIVE_WINDOWS: [u64; 4] = [
    4 * 1024 * 1024,
    8 * 1024 * 1024,
    16 * 1024 * 1024,
    32 * 1024 * 1024,
];

/// Medido no Windows 11, com a saída em cano: o netsh escreve em UTF-8, o chkdsk e o pnputil em ANSI
/// e o ipconfig em OEM. Ser de console não diz a página: medir antes de trocar.
#[derive(Clone, Copy, PartialEq)]
pub enum Enc {
    Oem,
    Ansi,
    Utf8,
    Utf16,
}

pub(crate) fn decode(cp: Enc, b: &[u8]) -> String {
    match cp {
        // O netsh escreve em UTF-8 no Windows novo e na página OEM no antigo.
        Enc::Utf8 => std::str::from_utf8(b).map_or_else(|_| decode(Enc::Oem, b), str::to_string),
        Enc::Utf16 => {
            let w: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            String::from_utf16_lossy(&w)
        }
        _ => unsafe {
            let page = if cp == Enc::Oem { GetOEMCP() } else { GetACP() };
            let n = MultiByteToWideChar(page, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), b, None);
            let mut w = vec![0u16; n.max(0) as usize];
            MultiByteToWideChar(page, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), b, Some(&mut w));
            String::from_utf16_lossy(&w)
        },
    }
}

pub type Call = Box<dyn FnOnce(&mut Vec<String>) -> bool + Send>;

pub enum Work {
    Cmd { exe: String, args: Vec<String>, enc: Enc },
    Native(Call),
}

pub struct Step {
    pub label: String,
    pub work: Work,
}

pub fn cmd(label: &str, exe: &str, args: &[&str], enc: Enc) -> Step {
    Step {
        label: label.to_string(),
        work: Work::Cmd { exe: exe.to_string(), args: args.iter().map(|s| s.to_string()).collect(), enc },
    }
}

pub fn native(label: &str, f: impl FnOnce(&mut Vec<String>) -> bool + Send + 'static) -> Step {
    Step { label: label.to_string(), work: Work::Native(Box::new(f)) }
}

#[derive(Clone, Copy)]
enum ActiveTarget {
    Job(isize),
    Process(isize),
}

/// Estado atômico de cancelamento + handle ativo protegido por mutex contra corrida
/// entre `TerminateJobObject` e `CloseHandle`.
#[derive(Default)]
struct CancelCtl {
    cancelled: AtomicBool,
    active: Mutex<Option<ActiveTarget>>,
}

impl CancelCtl {
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    fn trigger(&self) -> bool {
        self.cancelled.store(true, Ordering::Release);
        let guard = self.active.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(target) = *guard {
            unsafe {
                match target {
                    ActiveTarget::Job(raw) => {
                        let _ = TerminateJobObject(HANDLE(raw as *mut _), 1);
                    }
                    ActiveTarget::Process(raw) => {
                        let _ = TerminateProcess(HANDLE(raw as *mut _), 1);
                    }
                }
            }
        }
        true
    }

    /// Registra o alvo ativo sob mutex; se já foi cancelado antes do registro, encerra na hora.
    fn register_or_kill(&self, target: ActiveTarget) -> bool {
        let mut guard = self.active.lock().unwrap_or_else(|e| e.into_inner());
        if self.cancelled.load(Ordering::Acquire) {
            unsafe {
                match target {
                    ActiveTarget::Job(raw) => {
                        let _ = TerminateJobObject(HANDLE(raw as *mut _), 1);
                    }
                    ActiveTarget::Process(raw) => {
                        let _ = TerminateProcess(HANDLE(raw as *mut _), 1);
                    }
                }
            }
            return false;
        }
        *guard = Some(target);
        true
    }

    fn clear_active(&self) {
        let mut guard = self.active.lock().unwrap_or_else(|e| e.into_inner());
        *guard = None;
    }
}

/// Fecha o `JobObject` só depois de removê-lo do `CancelCtl` sob mutex (zero UAF de handle).
struct ActiveGuard {
    ctl: Arc<CancelCtl>,
    job: Option<HANDLE>,
}

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.ctl.clear_active();
        if let Some(h) = self.job.take() {
            unsafe {
                let _ = CloseHandle(h);
            }
        }
    }
}

struct HandleGuard(HANDLE);

impl Drop for HandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

struct ScHandleGuard(SC_HANDLE);

impl Drop for ScHandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseServiceHandle(self.0);
            }
        }
    }
}

fn create_kill_job() -> Option<HANDLE> {
    unsafe {
        let job = CreateJobObjectW(None, None).ok()?;
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const _,
            std::mem::size_of_val(&info) as u32,
        )
        .is_err()
        {
            let _ = CloseHandle(job);
            return None;
        }
        Some(job)
    }
}

#[derive(Clone, Default)]
pub struct Run {
    pub running: bool,
    pub step: String,
    pub lines: Vec<String>,
    pub verdict: Option<(Level, String)>,
    pub cancelled: bool,
    pub progress: Option<f32>,
    cancel: Arc<CancelCtl>,
}

pub type Shared = Arc<Mutex<Run>>;

/// Cancela a ferramenta em execução: marca cancelamento atômico, encerra toda a árvore do
/// `JobObject` ativo (incluindo netos como `DismHost.exe`) e impede as próximas etapas da fila.
pub fn cancel(shared: &Shared) -> bool {
    let ctl = {
        let mut r = shared.lock().unwrap_or_else(|e| e.into_inner());
        if !r.running {
            return false;
        }
        r.cancelled = true;
        r.cancel.clone()
    };
    ctl.trigger()
}

/// Retorna `true` se o usuário já solicitou interrupção da execução atual.
pub fn is_cancelled(shared: &Shared) -> bool {
    let ctl = shared.lock().unwrap_or_else(|e| e.into_inner()).cancel.clone();
    ctl.is_cancelled()
}

/// Extrai progresso percentual (`0.0..=100.0`) de saídas DISM, SFC, chkdsk e defrag.
/// Aceita decimais com ponto ou vírgula e espaços/NBSP antes de `%`; rejeita valores > 100 ou negativos.
pub fn extract_percent(line: &str) -> Option<f32> {
    let bytes = line.as_bytes();
    for (pct_pos, _) in line.rmatch_indices('%') {
        let mut s = &line[..pct_pos];
        for _ in 0..2 {
            if let Some(rest) = s.strip_suffix(' ').or_else(|| s.strip_suffix('\u{00A0}')) {
                s = rest;
            } else {
                break;
            }
        }
        let sb = s.as_bytes();
        let mut start = sb.len();
        while start > 0 {
            let b = sb[start - 1];
            if b.is_ascii_digit() || b == b'.' || b == b',' {
                start -= 1;
            } else {
                break;
            }
        }
        if start == sb.len() {
            continue;
        }
        let num_str = &s[start..];
        let nb = num_str.as_bytes();
        if !nb[0].is_ascii_digit() || !nb[nb.len() - 1].is_ascii_digit() {
            continue;
        }
        let sep_count = nb.iter().filter(|&&b| b == b'.' || b == b',').count();
        if sep_count > 1 {
            continue;
        }
        if let Some(prev) = s[..start].chars().next_back() {
            if prev == '-' || prev == '+' || prev.is_alphabetic() || prev == '.' || prev == ',' {
                continue;
            }
        }
        // Evita capturar parte de uma variável/literal como "50%%".
        if bytes.get(pct_pos + 1) == Some(&b'%') {
            continue;
        }
        let parsed = if num_str.contains(',') {
            num_str.replace(',', ".").parse::<f32>()
        } else {
            num_str.parse::<f32>()
        };
        if let Ok(v) = parsed {
            if v.is_finite() && (0.0..=100.0).contains(&v) {
                return Some(v.clamp(0.0, 100.0));
            }
        }
    }
    None
}

fn push(s: &Shared, line: &str) {
    let line = line.trim_end();
    if line.trim().is_empty() {
        return;
    }
    let pct = extract_percent(line);
    let mut r = s.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(p) = pct {
        r.progress = Some(p);
    }
    // Linhas de progresso se sobrescrevem em vez de encher a tela.
    if line.contains('%') {
        if let Some(l) = r.lines.last_mut() {
            let same_prefix = l.contains('%') && l.chars().take(8).eq(line.chars().take(8));
            let both_dism_bar = l.starts_with('[') && l.ends_with(']') && line.starts_with('[') && line.ends_with(']');
            if same_prefix || (both_dism_bar && pct.is_some()) {
                *l = line.to_string();
                return;
            }
        }
    }
    r.lines.push(line.to_string());
    let over = r.lines.len().saturating_sub(800);
    if over > 0 {
        r.lines.drain(..over);
    }
}

fn pump(mut o: impl Read, enc: Enc, out: &Shared) {
    let mut buf = [0u8; 4096];
    let mut pending: Vec<u8> = Vec::new();
    let mut text = String::new();
    while let Ok(n) = o.read(&mut buf) {
        if n == 0 {
            break;
        }
        pending.extend_from_slice(&buf[..n]);
        // Só linhas inteiras: a leitura corta no meio de um acento ou de um caractere de dois bytes.
        let take = if enc == Enc::Utf16 {
            pending.len() & !1
        } else {
            pending.iter().rposition(|&c| c == b'\n' || c == b'\r').map_or(0, |i| i + 1)
        };
        text.push_str(&decode(enc, &pending[..take]));
        pending.drain(..take);
        while let Some(i) = text.find(['\n', '\r']) {
            let line: String = text.drain(..=i).collect();
            push(out, &line);
        }
    }
    text.push_str(&decode(enc, &pending));
    push(out, &text);
}

fn spawn_managed<S: AsRef<std::ffi::OsStr>>(
    exe: &str,
    args: &[S],
    cancel: &Arc<CancelCtl>,
) -> Option<(std::process::Child, ActiveGuard)> {
    if cancel.is_cancelled() {
        return None;
    }
    let job = create_kill_job();
    let mut c = match Command::new(super::system_tool(exe))
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(_) => {
            if let Some(h) = job {
                unsafe {
                    let _ = CloseHandle(h);
                }
            }
            return None;
        }
    };

    let (target, owned_job) = match job {
        Some(j) => {
            let assigned = unsafe { AssignProcessToJobObject(j, HANDLE(c.as_raw_handle())).is_ok() };
            if assigned {
                (ActiveTarget::Job(j.0 as isize), Some(j))
            } else {
                unsafe {
                    let _ = CloseHandle(j);
                }
                (ActiveTarget::Process(c.as_raw_handle() as isize), None)
            }
        }
        None => (ActiveTarget::Process(c.as_raw_handle() as isize), None),
    };

    let guard = ActiveGuard { ctl: cancel.clone(), job: owned_job };
    if !cancel.register_or_kill(target) {
        let _ = c.wait();
        return None;
    }
    Some((c, guard))
}

fn run_cmd(exe: &str, args: &[String], enc: Enc, out: &Shared, cancel: &Arc<CancelCtl>) -> Option<i32> {
    let (mut c, _guard) = spawn_managed(exe, args, cancel)?;
    let (o, e) = (c.stdout.take()?, c.stderr.take()?);
    let errors = out.clone();
    let t = std::thread::Builder::new().name("tool-stderr".into()).spawn(move || pump(e, enc, &errors)).ok();
    pump(o, enc, out);
    if let Some(h) = t {
        let _ = h.join();
    }
    c.wait().ok()?.code()
}

/// Executa um comando auxiliar dentro de uma etapa nativa, preso ao mesmo `JobObject`/`CancelCtl`
/// da execução em curso para que `Parar` encerre imediatamente a árvore de processos.
pub(crate) fn run_cmd_capture(exe: &str, args: &[&str], enc: Enc, shared: &Shared) -> Option<(Option<i32>, String)> {
    let cancel = shared.lock().unwrap_or_else(|e| e.into_inner()).cancel.clone();
    let (mut c, _guard) = spawn_managed(exe, args, &cancel)?;
    let (mut o, mut e) = (c.stdout.take()?, c.stderr.take()?);
    let err_thread = std::thread::Builder::new()
        .name("tool-stderr".into())
        .spawn(move || {
            let mut buf = Vec::new();
            let _ = e.read_to_end(&mut buf);
            buf
        })
        .ok();
    let mut out_buf = Vec::new();
    let _ = o.read_to_end(&mut out_buf);
    let err_buf = err_thread.and_then(|h| h.join().ok()).unwrap_or_default();
    let code = c.wait().ok()?.code();
    if cancel.is_cancelled() {
        return None;
    }

    let mut text = decode(enc, &out_buf);
    let err_txt = decode(enc, &err_buf);
    if !err_txt.trim().is_empty() {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&err_txt);
    }
    Some((code, text))
}

/// Comando como seria digitado, para quem acompanha saber o que rodou.
fn shown(exe: &str, args: &[String]) -> String {
    let mut s = format!("  > {exe}");
    for a in args {
        if a.contains(' ') {
            s += &format!(" \"{a}\"");
        } else {
            s += &format!(" {a}");
        }
    }
    s
}

pub fn elapsed(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 60 {
        format!("{} min {} s", s / 60, s % 60)
    } else {
        format!("{:.1} s", d.as_secs_f32()).replace('.', crate::i18n::comma())
    }
}

/// Resultado de cada etapa, entregue ao veredito do fluxo.
pub struct Done {
    pub label: String,
    pub code: Option<i32>,
    pub ok: bool,
}

pub type Verdict = Box<dyn FnOnce(&[Done]) -> (Level, String) + Send>;

pub fn start(steps: Vec<Step>, verdict: Verdict, shared: Shared) {
    let cancel = Arc::new(CancelCtl::default());
    {
        let mut r = shared.lock().unwrap_or_else(|e| e.into_inner());
        *r = Run {
            running: true,
            cancel: cancel.clone(),
            ..Default::default()
        };
    }
    let shared_err = shared.clone();
    let spawn_res = std::thread::Builder::new().name("ferramenta".into()).spawn(move || {
        let mut done = Vec::new();
        let begin = Instant::now();
        for s in steps {
            if cancel.is_cancelled() {
                break;
            }
            {
                let mut r = shared.lock().unwrap_or_else(|e| e.into_inner());
                r.step = s.label.clone();
                r.progress = None;
            }
            push(&shared, &format!("▸ {}  {}", clock(), s.label));
            let t0 = Instant::now();
            let (code, ok) = match s.work {
                Work::Cmd { exe, args, enc } => {
                    push(&shared, &shown(&exe, &args));
                    let c = run_cmd(&exe, &args, enc, &shared, &cancel);
                    (c, c == Some(0))
                }
                Work::Native(f) => {
                    let mut lines = Vec::new();
                    let ok = f(&mut lines);
                    for l in lines {
                        push(&shared, &l);
                    }
                    (None, ok)
                }
            };
            if cancel.is_cancelled() {
                break;
            }
            let time = elapsed(t0.elapsed());
            // Vários programas devolvem código diferente de zero sem ter falhado: o veredito decide.
            push(&shared, &match (ok, code) {
                (true, _) => format!("  ✓ Etapa concluída em {time}"),
                (false, Some(c)) => format!("  Terminou com código {c} em {time}"),
                (false, None) => format!("  ✗ Não concluiu ({time})"),
            });
            done.push(Done { label: s.label, code, ok });
        }
        if cancel.is_cancelled() {
            push(&shared, "  ✗ Interrompido pelo usuário.");
            let mut r = shared.lock().unwrap_or_else(|e| e.into_inner());
            r.step.clear();
            r.progress = None;
            r.cancelled = true;
            r.verdict = Some((Level::Warn, "Execução interrompida pelo usuário.".to_string()));
            r.running = false;
            return;
        }
        push(&shared, &format!("▸ {}  Fim, em {}", clock(), elapsed(begin.elapsed())));
        let v = verdict(&done);
        let mut r = shared.lock().unwrap_or_else(|e| e.into_inner());
        r.step.clear();
        r.progress = None;
        r.verdict = Some(v);
        r.running = false;
    });
    if spawn_res.is_err() {
        let mut r = shared_err.lock().unwrap_or_else(|e| e.into_inner());
        r.running = false;
        r.step.clear();
        r.verdict = Some((Level::Risk, "Não foi possível iniciar a tarefa em segundo plano.".to_string()));
    }
}

pub fn simple(ok_text: &'static str, fail_text: &'static str) -> Verdict {
    Box::new(move |d: &[Done]| {
        if d.iter().all(|s| s.ok) {
            (Level::Good, ok_text.to_string())
        } else {
            let names: Vec<&str> = d.iter().filter(|s| !s.ok).map(|s| s.label.as_str()).collect();
            (Level::Warn, format!("{fail_text}: {}", names.join(", ")))
        }
    })
}

pub fn neutral(text: &'static str) -> Verdict {
    Box::new(move |_| (Level::Unknown, text.to_string()))
}

/// Hora atual, para as linhas do passo a passo.
pub fn clock() -> String {
    now_stamp().get(11..).unwrap_or_default().to_string()
}

pub fn now_stamp() -> String {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

/// O SFC devolve 0 mesmo com problema: o que vale é o que ele gravou no CBS.log.
pub fn sfc_verdict(since: &str, log: &str) -> (Level, String) {
    let (mut repaired, mut failed, mut seen) = (0, 0, false);
    for l in log.lines() {
        if !l.contains("[SR]") || l.get(..19).is_none_or(|t| t < since) {
            continue;
        }
        seen = true;
        if l.contains("Cannot repair") {
            failed += 1;
        } else if l.contains("Repairing") || l.contains("Repaired file") {
            repaired += 1;
        }
    }
    if !seen {
        (Level::Unknown, "Não achei o registro do SFC. Confira a saída acima.".to_string())
    } else if failed > 0 {
        (Level::Risk, format!("O SFC não conseguiu reparar {failed} arquivos. Veja CBS.log e rode o reparo de novo após reiniciar."))
    } else if repaired > 0 {
        (Level::Warn, format!("Reparou {repaired} arquivos. Reinicie e rode de novo para confirmar."))
    } else {
        (Level::Good, "Windows íntegro: nenhum arquivo corrompido.".to_string())
    }
}

fn line_timestamp(line: &str) -> Option<&str> {
    if line.len() < 19 || !line.is_char_boundary(19) {
        return None;
    }
    let b = line.as_bytes();
    if b[4] != b'-' || b[7] != b'-' || b[10] != b' ' || b[13] != b':' || b[16] != b':' {
        return None;
    }
    for &i in &[0, 1, 2, 3, 5, 6, 8, 9, 11, 12, 14, 15, 17, 18] {
        if !b[i].is_ascii_digit() {
            return None;
        }
    }
    Some(&line[..19])
}

fn tail_chunk_start(offset: u64, buf: &[u8]) -> usize {
    // Quando começamos no meio do arquivo, avança o índice além da primeira linha parcial (0x0A é sempre fronteira UTF-8).
    if offset > 0 {
        buf.iter().position(|&b| b == b'\n').map_or(buf.len(), |nl| nl + 1)
    } else if buf.starts_with(&[0xEF, 0xBB, 0xBF]) {
        3
    } else {
        0
    }
}

/// Leitura O(1) incremental do fim de um log tipo `CBS.log` a partir de `since` (`YYYY-MM-DD HH:MM:SS`),
/// expandindo de 4 MiB até no máximo 32 MiB sem reler blocos sobrepostos e decodificando UTF-8 uma única vez.
pub(crate) fn read_tail_since_path(path: &Path, since: &str) -> String {
    let Ok(mut file) = File::open(path) else {
        return String::new();
    };
    let file_len = file.metadata().map(|m| m.len()).unwrap_or(0);
    if file_len == 0 {
        return String::new();
    }
    let mut chunks: Vec<Vec<u8>> = Vec::with_capacity(CBS_ADAPTIVE_WINDOWS.len());
    let mut read_from = file_len;
    for (idx, &win) in CBS_ADAPTIVE_WINDOWS.iter().enumerate() {
        let want_from = file_len.saturating_sub(win);
        if want_from < read_from {
            let need = (read_from - want_from) as usize;
            if file.seek(SeekFrom::Start(want_from)).is_err() {
                return String::new();
            }
            let mut chunk = Vec::with_capacity(need);
            if file.by_ref().take(need as u64).read_to_end(&mut chunk).is_err() {
                return String::new();
            }
            read_from = want_from;
            chunks.push(chunk);
        }
        let is_last = idx + 1 == CBS_ADAPTIVE_WINDOWS.len();
        if read_from == 0 || since.is_empty() || is_last {
            break;
        }
        if let Some(oldest) = chunks.last() {
            let start = tail_chunk_start(read_from, oldest);
            let head_end = (start + 4096).min(oldest.len());
            let head = String::from_utf8_lossy(&oldest[start..head_end]);
            let earliest = head.lines().find_map(line_timestamp);
            if earliest.is_some_and(|ts| ts < since) {
                break;
            }
        }
    }
    if chunks.is_empty() {
        return String::new();
    }
    let first_start = tail_chunk_start(read_from, chunks.last().unwrap());
    if chunks.len() == 1 {
        return String::from_utf8_lossy(&chunks[0][first_start..]).into_owned();
    }
    let total_bytes: usize = chunks.iter().map(Vec::len).sum::<usize>().saturating_sub(first_start);
    let mut combined = Vec::with_capacity(total_bytes);
    for (i, chunk) in chunks.into_iter().rev().enumerate() {
        let s = if i == 0 { first_start } else { 0 };
        combined.extend_from_slice(&chunk[s..]);
    }
    String::from_utf8_lossy(&combined).into_owned()
}

/// Lê apenas o trecho final relevante de `CBS.log` desde `since`, evitando alocar 100–400 MB em RAM.
pub fn read_cbs_since(since: &str) -> String {
    let path = super::windows_dir().join("Logs\\CBS\\CBS.log");
    read_tail_since_path(&path, since)
}

// ---------------------------------------------------------------------------
// Vereditos inteligentes em português
// ---------------------------------------------------------------------------

fn is_meta_line(l: &str) -> bool {
    let t = l.trim_start();
    t.starts_with('▸')
        || t.starts_with('>')
        || t.starts_with('✓')
        || t.starts_with('✗')
        || t.starts_with("Terminou com código")
}

fn value_after_colon(line: &str) -> Option<&str> {
    let (_, rhs) = line.split_once(':')?;
    let v = rhs.trim();
    if v.is_empty() { None } else { Some(v) }
}

/// Analisa a saída de `dism /Online /Cleanup-Image /AnalyzeComponentStore`.
pub fn dism_store_verdict(lines: &[String]) -> (Level, String) {
    let mut recommended: Option<bool> = None;
    let mut backups: Option<String> = None;
    let mut reclaimable_pkgs: Option<u32> = None;
    let mut actual_size: Option<String> = None;
    let mut had_error = false;

    for raw in lines {
        if is_meta_line(raw) {
            continue;
        }
        let low = raw.trim().to_lowercase();
        if low.starts_with("error:") || low.starts_with("erro:") {
            had_error = true;
        }
        if low.contains("component store cleanup recommended")
            || low.contains("limpeza do repositório de componentes recomendada")
            || low.contains("limpeza do repositorio de componentes recomendada")
        {
            if let Some(v) = value_after_colon(raw) {
                let vl = v.to_lowercase();
                if vl.starts_with("yes") || vl.starts_with("sim") {
                    recommended = Some(true);
                } else if vl.starts_with("no") || vl.starts_with("não") || vl.starts_with("nao") {
                    recommended = Some(false);
                }
            }
        } else if low.contains("backups and disabled features")
            || low.contains("backups e recursos desabilitados")
        {
            if let Some(v) = value_after_colon(raw) {
                backups = Some(v.to_string());
            }
        } else if low.contains("reclaimable packages") || low.contains("pacotes recuper") {
            if let Some(v) = value_after_colon(raw) {
                reclaimable_pkgs = v.split_whitespace().next().and_then(|n| n.parse::<u32>().ok());
            }
        } else if low.contains("actual size of component store")
            || low.contains("tamanho real do repositório de componentes")
        {
            if let Some(v) = value_after_colon(raw) {
                actual_size = Some(v.to_string());
            }
        }
    }

    match recommended {
        Some(true) => {
            let mut details = Vec::new();
            if let Some(b) = backups {
                details.push(format!("{b} em backups/recursos recuperáveis"));
            }
            if let Some(n) = reclaimable_pkgs.filter(|&n| n > 0) {
                details.push(format!("{n} pacote(s) limpável(is)"));
            }
            if details.is_empty() {
                (Level::Warn, "Limpeza do WinSxS recomendada. Use 'Limpar cache de atualizações' para recuperar espaço.".to_string())
            } else {
                (Level::Warn, format!("Limpeza recomendada ({}). Use 'Limpar cache de atualizações'.", details.join(", ")))
            }
        }
        Some(false) => {
            if let Some(sz) = actual_size {
                (Level::Good, format!("Cache de atualizações (WinSxS: {sz}) enxuto — limpeza não é necessária agora."))
            } else {
                (Level::Good, "Cache de atualizações (WinSxS) enxuto — limpeza não é necessária agora.".to_string())
            }
        }
        None if had_error => (
            Level::Risk,
            "O DISM retornou erro ao analisar o WinSxS. Confira os detalhes acima.".to_string(),
        ),
        None => (
            Level::Unknown,
            "Não encontrei a recomendação na saída do DISM. Confira os detalhes acima.".to_string(),
        ),
    }
}

fn pnp_code_pt(code: u32) -> String {
    match code {
        1 => "código 1: dispositivo não configurado corretamente".to_string(),
        10 => "código 10: falhou ao iniciar".to_string(),
        12 => "código 12: sem recursos livres suficientes".to_string(),
        18 => "código 18: reinstale os drivers".to_string(),
        19 => "código 19: registro do driver corrompido".to_string(),
        22 => "código 22: dispositivo desativado".to_string(),
        28 => "código 28: sem driver instalado".to_string(),
        31 => "código 31: falha ao carregar o driver".to_string(),
        37 => "código 37: falha ao inicializar o driver".to_string(),
        39 => "código 39: driver corrompido ou ausente".to_string(),
        43 => "código 43: dispositivo reportou falha".to_string(),
        45 => "código 45: dispositivo desconectado".to_string(),
        52 => "código 52: assinatura digital inválida".to_string(),
        other => format!("código {other}"),
    }
}

/// Analisa a saída de `pnputil /enum-devices /problem` (EN/PT-BR/ES), contando dispositivos e
/// explicando códigos PnP frequentes em português.
pub fn drivers_verdict(lines: &[String]) -> (Level, String) {
    let mut instances = 0usize;
    let mut codes: Vec<u32> = Vec::new();
    let mut saw_output = false;
    let mut saw_no_devices = false;
    let mut access_err = false;

    for raw in lines {
        if is_meta_line(raw) {
            continue;
        }
        let t = raw.trim();
        if t.is_empty() {
            continue;
        }
        saw_output = true;
        let low = t.to_lowercase();
        if low.contains("access is denied") || low.contains("acesso negado") || low.contains("acceso denegado") {
            access_err = true;
        }
        if low.contains("no devices were found")
            || low.contains("nenhum dispositivo")
            || low.contains("no se encontraron dispositivos")
        {
            saw_no_devices = true;
        }
        if low.starts_with("instance id:")
            || low.starts_with("id da instância:")
            || low.starts_with("id da instancia:")
            || low.starts_with("id de instância:")
            || low.starts_with("id. de instancia:")
            || low.starts_with("id de instancia:")
        {
            instances += 1;
        } else if low.starts_with("problem code:")
            || low.starts_with("código do problema:")
            || low.starts_with("codigo do problema:")
            || low.starts_with("código de problema:")
            || low.starts_with("codigo de problema:")
        {
            if let Some(val) = value_after_colon(t) {
                let tok = val.split(|c: char| !c.is_ascii_digit()).find(|s| !s.is_empty());
                if let Some(num) = tok.and_then(|s| s.parse::<u32>().ok()) {
                    codes.push(num);
                }
            }
        }
    }

    if access_err && instances == 0 && codes.is_empty() {
        return (Level::Risk, "Sem permissão para consultar os dispositivos PnP.".to_string());
    }
    let total = instances.max(codes.len());
    if total == 0 {
        if saw_no_devices {
            return (Level::Good, "Nenhum driver ou dispositivo com problema encontrado.".to_string());
        }
        if saw_output {
            return (Level::Unknown, "Não consegui interpretar a saída do pnputil. Confira os detalhes acima.".to_string());
        }
        return (Level::Unknown, "Sem saída do pnputil para analisar.".to_string());
    }

    let severe = codes.iter().any(|c| matches!(c, 10 | 19 | 31 | 37 | 39 | 43 | 52));
    let mut unique: Vec<u32> = Vec::new();
    for c in codes {
        if !unique.contains(&c) {
            unique.push(c);
        }
    }
    let summary = if unique.is_empty() {
        format!("{total} dispositivo(s) com problema encontrado(s). Veja os detalhes acima.")
    } else {
        let notes: Vec<String> = unique.iter().take(3).map(|&c| pnp_code_pt(c)).collect();
        let extra = if unique.len() > 3 { format!(" (+{} outro(s))", unique.len() - 3) } else { String::new() };
        format!("{total} dispositivo(s) com problema — {}{extra}.", notes.join("; "))
    };
    (if severe { Level::Risk } else { Level::Warn }, summary)
}

/// Analisa `reagentc /info` (EN/PT-BR).
pub fn reagentc_verdict(lines: &[String]) -> (Level, String) {
    let mut failed = false;
    for raw in lines {
        if is_meta_line(raw) {
            continue;
        }
        let low = raw.to_lowercase();
        if low.contains("operation failed")
            || low.contains("falha na operação")
            || low.contains("falha na operacao")
            || low.contains("administrator")
            || low.contains("administrador")
            || low.contains("acesso negado")
        {
            failed = true;
        }
        let is_status_line = low.contains("windows re status")
            || low.contains("status do windows re")
            || low.contains("ambiente de recuperação do windows")
            || low.contains("ambiente de recuperacao do windows");
        if is_status_line {
            let rhs = value_after_colon(raw).unwrap_or(raw).to_lowercase();
            if rhs.contains("disabled") || rhs.contains("desabilitado") || rhs.contains("desativado") {
                return (Level::Warn, "Ambiente de recuperação (WinRE) está desativado.".to_string());
            }
            if rhs.contains("enabled") || rhs.contains("habilitado") || rhs.contains("ativado") {
                return (Level::Good, "Ambiente de recuperação (WinRE) ativo e pronto.".to_string());
            }
        }
    }
    if failed {
        (Level::Risk, "Não foi possível consultar o WinRE. Confira a permissão de Administrador e a saída acima.".to_string())
    } else {
        (Level::Unknown, "Não consegui identificar o estado do WinRE na saída acima.".to_string())
    }
}

/// Analisa `powercfg /lastwake`, `/a`, `/requests` e `/waketimers` (EN/PT-BR/ES).
pub fn wake_verdict(lines: &[String]) -> (Level, String) {
    let mut wake_count: Option<u32> = None;
    let mut wake_device: Option<String> = None;
    let mut requests = 0usize;
    let mut timers = 0usize;
    let mut admin_needed = false;
    let mut saw_output = false;

    for raw in lines {
        if is_meta_line(raw) {
            continue;
        }
        let t = raw.trim();
        if t.is_empty() {
            continue;
        }
        saw_output = true;
        let low = t.to_lowercase();
        if low.contains("requires administrator")
            || low.contains("privilégios de administrador")
            || low.contains("privilegios de administrador")
            || low.contains("acesso negado")
            || low.contains("acceso denegado")
        {
            admin_needed = true;
            continue;
        }
        if low.starts_with("wake history count")
            || low.starts_with("contagem de histórico de ativação")
            || low.starts_with("contagem do histórico de ativação")
            || low.starts_with("contagem de historico de ativacao")
            || low.starts_with("contagem do historico de ativacao")
            || low.starts_with("recuento del historial de reactivación")
            || low.starts_with("recuento del historial de reactivacion")
        {
            if let Some(v) = t.split(|c| c == '-' || c == ':').last() {
                wake_count = v.trim().parse::<u32>().ok();
            }
        } else if (low.starts_with("friendly name:") || low.starts_with("nome amigável:") || low.starts_with("nome amigavel:") || low.starts_with("nombre descriptivo:"))
            && wake_device.is_none()
        {
            if let Some(v) = value_after_colon(t) {
                wake_device = Some(v.to_string());
            }
        } else if (low.starts_with("description:") || low.starts_with("descrição:") || low.starts_with("descricao:") || low.starts_with("descripción:"))
            && wake_device.is_none()
        {
            if let Some(v) = value_after_colon(t) {
                wake_device = Some(v.to_string());
            }
        } else if t.starts_with("[DRIVER]")
            || t.starts_with("[PROCESS]")
            || t.starts_with("[SERVICE]")
            || t.starts_with("[FILE]")
            || t.starts_with("[LEGACY]")
            || t.starts_with("[PROCESSO]")
            || t.starts_with("[SERVIÇO]")
            || t.starts_with("[SERVICO]")
            || t.starts_with("[ARQUIVO]")
            || t.starts_with("[LEGADO]")
            || t.starts_with("[ARCHIVO]")
        {
            requests += 1;
        } else if low.starts_with("timer set by")
            || low.starts_with("temporizador definido por")
            || low.starts_with("temporizador establecido por")
        {
            timers += 1;
        }
    }

    if !saw_output {
        return (Level::Unknown, "Sem saída do powercfg para analisar.".to_string());
    }

    let wake_desc = match (&wake_device, wake_count) {
        (Some(dev), _) => format!("último despertar: {dev}"),
        (None, Some(0)) => "nenhum despertar recente registrado".to_string(),
        (None, Some(n)) => format!("{n} evento(s) de despertar no histórico"),
        (None, None) => "histórico de despertar listado acima".to_string(),
    };

    if requests > 0 || timers > 0 {
        let mut parts = vec![wake_desc];
        if requests > 0 {
            parts.push(format!("{requests} bloqueio(s) de sono ativo(s)"));
        }
        if timers > 0 {
            parts.push(format!("{timers} timer(s) agendado(s)"));
        }
        (Level::Warn, format!("{}.", parts.join("; ")))
    } else if admin_needed {
        (
            Level::Unknown,
            format!("{wake_desc}. Execute como Administrador para ver bloqueios (/requests) e timers."),
        )
    } else {
        (
            Level::Good,
            format!("Nenhum processo impedindo o sono agora ({wake_desc})."),
        )
    }
}

/// Analisa a saída de `defrag <drive> /L /U` (TRIM de SSD, EN/PT-BR).
pub fn retrim_verdict(lines: &[String]) -> (Level, String) {
    let mut err_line: Option<String> = None;
    let mut trimmed: Option<String> = None;
    let mut confirmed_ok = false;

    for raw in lines {
        if is_meta_line(raw) {
            continue;
        }
        let t = raw.trim();
        if t.is_empty() {
            continue;
        }
        let low = t.to_lowercase();
        if low.contains("not supported")
            || low.contains("não há suporte")
            || low.contains("nao ha suporte")
            || low.contains("não suportado")
            || low.contains("cannot be")
            || low.contains("não pode ser")
            || low.contains("access is denied")
            || low.contains("acesso negado")
            || low.contains("0x8900")
            || low.starts_with("error")
            || low.starts_with("erro")
        {
            if err_line.is_none() {
                err_line = Some(t.to_string());
            }
        }
        if low.contains("total space trimmed")
            || low.contains("espaço total recortado")
            || low.contains("espaco total recortado")
            || low.contains("espaço total otimizado")
        {
            if let Some(v) = value_after_colon(t) {
                trimmed = Some(v.to_string());
                confirmed_ok = true;
            }
        }
        if low.contains("successfully")
            || low.contains("com êxito")
            || low.contains("com exito")
            || low.contains("100% retrimmed")
            || low.contains("100% recortado")
            || low.contains("100% otimizado")
            || low.contains("concluída")
            || low.contains("concluida")
        {
            confirmed_ok = true;
        }
    }

    if let Some(e) = err_line {
        (Level::Risk, format!("O TRIM falhou neste volume: {e}"))
    } else if confirmed_ok {
        match trimmed {
            Some(sp) => (Level::Good, format!("TRIM concluído com sucesso no SSD ({sp} informados ao controlador).")),
            None => (Level::Good, "TRIM concluído com sucesso no SSD.".to_string()),
        }
    } else {
        (Level::Warn, "O defrag terminou sem confirmar o TRIM. Confira a saída acima.".to_string())
    }
}

// ---------------------------------------------------------------------------
// Controle nativo via Win32 SCM (Windows Update Reset endurecido)
// ---------------------------------------------------------------------------

/// Para serviços via Win32 SCM aguardando `SERVICE_STOPPED` (até `timeout` por serviço).
/// Serviços opcionais/PPL (`usosvc`, `dosvc`) que não existem ou negam parada registram aviso sem abortar.
pub fn scm_stop_services(names: &[&str], timeout: Duration, cancel: Option<&Shared>, lines: &mut Vec<String>) -> bool {
    let scm = match unsafe { OpenSCManagerW(None, None, SC_MANAGER_CONNECT) } {
        Ok(h) => ScHandleGuard(h),
        Err(e) => {
            lines.push(format!("  SCM: não foi possível abrir o gerenciador de serviços ({})", e.message()));
            return false;
        }
    };

    let mut all_ok = true;
    for &name in names {
        if cancel.is_some_and(is_cancelled) {
            return false;
        }
        let best_effort = name.eq_ignore_ascii_case("dosvc") || name.eq_ignore_ascii_case("usosvc");
        let svc = match unsafe { OpenServiceW(scm.0, &HSTRING::from(name), SERVICE_STOP | SERVICE_QUERY_STATUS) } {
            Ok(h) => ScHandleGuard(h),
            Err(e) => {
                if e.code() == ERROR_SERVICE_DOES_NOT_EXIST.to_hresult() {
                    lines.push(format!("  {name}: não instalado (ignorado)"));
                } else if best_effort && e.code() == ERROR_ACCESS_DENIED.to_hresult() {
                    lines.push(format!("  {name}: protegido pelo Windows (continuando)"));
                } else {
                    lines.push(format!("  {name}: falha ao abrir serviço ({})", e.message()));
                    if !best_effort {
                        all_ok = false;
                    }
                }
                continue;
            }
        };

        let mut st = SERVICE_STATUS::default();
        let initial_state = unsafe { QueryServiceStatus(svc.0, &mut st) }.ok().map(|()| st.dwCurrentState);
        if initial_state == Some(SERVICE_STOPPED) {
            lines.push(format!("  {name}: já estava parado"));
            continue;
        }

        if initial_state != Some(SERVICE_STOP_PENDING) {
            if let Err(e) = unsafe { ControlService(svc.0, SERVICE_CONTROL_STOP, &mut st) } {
                if e.code() == ERROR_SERVICE_NOT_ACTIVE.to_hresult() {
                    lines.push(format!("  {name}: já estava parado"));
                    continue;
                }
                let post_state = unsafe { QueryServiceStatus(svc.0, &mut st) }.ok().map(|()| st.dwCurrentState);
                if post_state == Some(SERVICE_STOPPED) {
                    lines.push(format!("  {name}: parado"));
                    continue;
                }
                if post_state != Some(SERVICE_STOP_PENDING) {
                    if best_effort
                        && (e.code() == ERROR_ACCESS_DENIED.to_hresult()
                            || e.code() == ERROR_INVALID_SERVICE_CONTROL.to_hresult())
                    {
                        lines.push(format!("  {name}: não aceitou parada externa (continuando)"));
                        continue;
                    }
                    lines.push(format!("  {name}: erro ao solicitar parada ({})", e.message()));
                    if !best_effort {
                        all_ok = false;
                    }
                    continue;
                }
            }
        }

        let t0 = Instant::now();
        let mut stopped = st.dwCurrentState == SERVICE_STOPPED;
        while !stopped && t0.elapsed() < timeout {
            if cancel.is_some_and(is_cancelled) {
                return false;
            }
            std::thread::sleep(Duration::from_millis(150));
            if unsafe { QueryServiceStatus(svc.0, &mut st) }.is_ok() && st.dwCurrentState == SERVICE_STOPPED {
                stopped = true;
                break;
            }
        }
        if stopped {
            lines.push(format!("  {name}: parado"));
        } else {
            lines.push(format!("  {name}: tempo esgotado aguardando parada (estado {})", st.dwCurrentState.0));
            if !best_effort {
                all_ok = false;
            }
        }
    }
    all_ok
}

/// Inicia serviços via Win32 SCM aguardando `SERVICE_RUNNING` (até `timeout` por serviço).
pub fn scm_start_services(names: &[&str], timeout: Duration, cancel: Option<&Shared>, lines: &mut Vec<String>) -> bool {
    let scm = match unsafe { OpenSCManagerW(None, None, SC_MANAGER_CONNECT) } {
        Ok(h) => ScHandleGuard(h),
        Err(e) => {
            lines.push(format!("  SCM: não foi possível abrir o gerenciador de serviços ({})", e.message()));
            return false;
        }
    };

    let mut all_ok = true;
    for &name in names {
        if cancel.is_some_and(is_cancelled) {
            return false;
        }
        let svc = match unsafe { OpenServiceW(scm.0, &HSTRING::from(name), SERVICE_START | SERVICE_QUERY_STATUS) } {
            Ok(h) => ScHandleGuard(h),
            Err(e) => {
                if e.code() == ERROR_SERVICE_DOES_NOT_EXIST.to_hresult() {
                    lines.push(format!("  {name}: não instalado (ignorado)"));
                } else {
                    lines.push(format!("  {name}: falha ao abrir serviço ({})", e.message()));
                    all_ok = false;
                }
                continue;
            }
        };

        let mut st = SERVICE_STATUS::default();
        let pre_state = unsafe { QueryServiceStatus(svc.0, &mut st) }.ok().map(|()| st.dwCurrentState);
        if pre_state == Some(SERVICE_RUNNING) {
            lines.push(format!("  {name}: já estava em execução"));
            continue;
        }
        if pre_state != Some(SERVICE_START_PENDING) {
            if let Err(e) = unsafe { StartServiceW(svc.0, None) } {
                if e.code() == ERROR_SERVICE_ALREADY_RUNNING.to_hresult() {
                    lines.push(format!("  {name}: já estava em execução"));
                    continue;
                }
                if e.code() == ERROR_SERVICE_DISABLED.to_hresult() {
                    lines.push(format!("  {name}: serviço está desativado"));
                    all_ok = false;
                    continue;
                }
                let post_state = unsafe { QueryServiceStatus(svc.0, &mut st) }.ok().map(|()| st.dwCurrentState);
                if post_state != Some(SERVICE_START_PENDING) && post_state != Some(SERVICE_RUNNING) {
                    lines.push(format!("  {name}: erro ao iniciar ({})", e.message()));
                    all_ok = false;
                    continue;
                }
            }
        }
        let t0 = Instant::now();
        let mut started = false;
        while t0.elapsed() < timeout {
            if cancel.is_some_and(is_cancelled) {
                return false;
            }
            if unsafe { QueryServiceStatus(svc.0, &mut st) }.is_ok() {
                if st.dwCurrentState == SERVICE_RUNNING {
                    started = true;
                    break;
                }
                if st.dwCurrentState == SERVICE_STOPPED {
                    started = st.dwWin32ExitCode == 0;
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(150));
        }
        if started {
            lines.push(format!("  {name}: iniciado"));
        } else {
            lines.push(format!("  {name}: não confirmou inicialização (estado {})", st.dwCurrentState.0));
            all_ok = false;
        }
    }
    all_ok
}

// ---------------------------------------------------------------------------
// Novas ferramentas nativas: Cache de Ícones, Bateria XML e WMI
// ---------------------------------------------------------------------------

fn pinned_explorer_handles() -> Vec<HandleGuard> {
    let want = super::windows_dir().join("explorer.exe").to_string_lossy().to_lowercase();
    let mut my_sess = 0u32;
    let check_sess = unsafe { ProcessIdToSessionId(std::process::id(), &mut my_sess).is_ok() };
    let mut out = Vec::new();
    for pid in super::procs::parent_map().into_keys() {
        let Ok(raw) = (unsafe {
            OpenProcess(
                PROCESS_TERMINATE | PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
                false,
                pid,
            )
        }) else {
            continue;
        };
        let guard = HandleGuard(raw);
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        if unsafe { QueryFullProcessImageNameW(guard.0, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len) }.is_err() {
            continue;
        }
        let img = String::from_utf16_lossy(&buf[..len as usize]).to_lowercase();
        if img != want {
            continue;
        }
        if check_sess {
            let mut ps = 0u32;
            if unsafe { ProcessIdToSessionId(pid, &mut ps) }.is_ok() && ps != my_sess {
                continue;
            }
        }
        out.push(guard);
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconCacheOutcome {
    MissingDir,
    Done { restarted: bool, deleted: usize, locked: usize },
}

/// Fecha o `explorer.exe` da sessão atual (primeiro educadamente via bandeja, depois via handles fixados),
/// remove `iconcache*.db` e `thumbcache*.db` em `%LocalAppData%\Microsoft\Windows\Explorer` e religa o Explorer.
pub fn rebuild_icon_cache(lines: &mut Vec<String>) -> IconCacheOutcome {
    let local = super::known_folder(&FOLDERID_LocalAppData);
    let cache_dir = local.join("Microsoft\\Windows\\Explorer");
    if local.as_os_str().is_empty() || !cache_dir.is_dir() || super::is_link(&cache_dir) {
        lines.push("Pasta de cache do Explorer não encontrada neste perfil.".to_string());
        return IconCacheOutcome::MissingDir;
    }

    // 1. Captura o token não-elevado do Explorer atual e fixa os handles antes de pedir saída limpa.
    let shell_tok = super::procs::shell_pid().and_then(super::procs::shell_token);
    let handles = pinned_explorer_handles();
    const WM_EXIT_EXPLORER: u32 = 0x05B4;
    if let Ok(tray) = unsafe { FindWindowW(w!("Shell_TrayWnd"), None) } {
        let _ = unsafe { PostMessageW(Some(tray), WM_EXIT_EXPLORER, WPARAM(0), LPARAM(0)) };
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    for h in &handles {
        let rem = deadline.saturating_duration_since(Instant::now()).as_millis().min(2000) as u32;
        if rem > 0 {
            let _ = unsafe { WaitForSingleObject(h.0, rem) };
        }
    }
    for h in &handles {
        if unsafe { WaitForSingleObject(h.0, 0) } != WAIT_OBJECT_0 {
            unsafe {
                let _ = TerminateProcess(h.0, 0);
                let _ = WaitForSingleObject(h.0, 3000);
            }
        }
    }
    drop(handles);
    std::thread::sleep(Duration::from_millis(250));
    lines.push("  Explorer encerrado temporariamente.".to_string());

    // 2. Remove os arquivos de cache de ícones e miniaturas.
    let mut deleted = 0usize;
    let mut locked = 0usize;
    if let Ok(rd) = std::fs::read_dir(&cache_dir) {
        for entry in rd.flatten() {
            let path = entry.path();
            if super::is_link(&path) || !path.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if (name.starts_with("iconcache") || name.starts_with("thumbcache")) && name.ends_with(".db") {
                match std::fs::remove_file(&path) {
                    Ok(_) => deleted += 1,
                    Err(_) => {
                        locked += 1;
                        lines.push(format!("  Em uso (ignorado): {name}"));
                    }
                }
            }
        }
    }
    // Cache legado na raiz do LocalAppData, se existir.
    let legacy = local.join("IconCache.db");
    if legacy.is_file() && !super::is_link(&legacy) && std::fs::remove_file(&legacy).is_ok() {
        deleted += 1;
    }
    lines.push(format!("  Removidos {deleted} arquivo(s) de cache ({locked} ainda em uso)."));

    // 3. Sempre religa o Explorer no nível de privilégio original (sem elevar) e sem duplicar se AutoRestartShell já religou.
    std::thread::sleep(Duration::from_millis(300));
    let restarted = if super::procs::shell_pid().is_some() {
        if let Some(tok) = shell_tok {
            unsafe {
                let _ = CloseHandle(tok);
            }
        }
        true
    } else {
        super::procs::start_explorer(shell_tok)
    };
    if restarted {
        lines.push("  Explorer reiniciado — os ícones serão recriados automaticamente.".to_string());
    } else {
        lines.push("  ✗ Não foi possível reiniciar o explorer.exe automaticamente.".to_string());
    }
    IconCacheOutcome::Done { restarted, deleted, locked }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatteryInfo {
    pub name: String,
    pub manufacturer: String,
    pub design_mwh: u64,
    pub full_charge_mwh: u64,
    pub cycle_count: Option<u32>,
}

/// Decodifica XML gerado pelo `powercfg /batteryreport /xml` (UTF-8 ou UTF-16 LE com BOM).
pub fn decode_xml_bytes(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xFF, 0xFE]) {
        decode(Enc::Utf16, &bytes[2..])
    } else if bytes.starts_with(&[0xFE, 0xFF]) {
        let w: Vec<u16> = bytes[2..].chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        String::from_utf16_lossy(&w)
    } else if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        String::from_utf8_lossy(&bytes[3..]).into_owned()
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    }
}

fn find_tag_block<'a>(xml: &'a str, tag: &str) -> Option<(&'a str, &'a str)> {
    let open_pat = format!("<{tag}");
    let close_pat = format!("</{tag}>");
    let low = xml.to_ascii_lowercase();
    let open_l = open_pat.to_ascii_lowercase();
    let close_l = close_pat.to_ascii_lowercase();

    let mut pos = 0usize;
    while let Some(rel) = low[pos..].find(&open_l) {
        let start = pos + rel;
        let after_name = start + open_l.len();
        let next = low.as_bytes().get(after_name).copied();
        if !matches!(next, Some(b'>') | Some(b' ') | Some(b'\t') | Some(b'\r') | Some(b'\n') | Some(b'/')) {
            pos = after_name;
            continue;
        }
        let Some(gt_rel) = low[after_name..].find('>') else {
            return None;
        };
        let gt = after_name + gt_rel;
        if low.as_bytes().get(gt.saturating_sub(1)) == Some(&b'/') {
            pos = gt + 1;
            continue;
        }
        let body_start = gt + 1;
        let Some(close_rel) = low[body_start..].find(&close_l) else {
            return None;
        };
        let body_end = body_start + close_rel;
        let rest_start = body_end + close_l.len();
        return Some((&xml[body_start..body_end], &xml[rest_start..]));
    }
    None
}

fn xml_tag_text(block: &str, tag: &str) -> Option<String> {
    let (inner, _) = find_tag_block(block, tag)?;
    let trimmed = inner.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(
        trimmed
            .replace("&amp;", "&")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&apos;", "'"),
    )
}

fn parse_battery_block(block: &str) -> Option<BatteryInfo> {
    let design_mwh = xml_tag_text(block, "DesignCapacity")?
        .replace(',', "")
        .parse::<u64>()
        .ok()?;
    let full_charge_mwh = xml_tag_text(block, "FullChargeCapacity")?
        .replace(',', "")
        .parse::<u64>()
        .ok()?;
    if design_mwh == 0 || full_charge_mwh == 0 {
        return None;
    }
    let name = xml_tag_text(block, "Id").unwrap_or_else(|| "Bateria".to_string());
    let manufacturer = xml_tag_text(block, "Manufacturer").unwrap_or_default();
    let cycle_count = xml_tag_text(block, "CycleCount").and_then(|s| s.replace(',', "").parse::<u32>().ok());
    Some(BatteryInfo { name, manufacturer, design_mwh, full_charge_mwh, cycle_count })
}

fn has_self_closing_tag(xml: &str, tag: &str) -> bool {
    let open_l = format!("<{}", tag.to_ascii_lowercase());
    let low = xml.to_ascii_lowercase();
    let mut pos = 0usize;
    while let Some(rel) = low[pos..].find(&open_l) {
        let start = pos + rel;
        let after_name = start + open_l.len();
        let next = low.as_bytes().get(after_name).copied();
        if !matches!(next, Some(b'>') | Some(b' ') | Some(b'\t') | Some(b'\r') | Some(b'\n') | Some(b'/')) {
            pos = after_name;
            continue;
        }
        let Some(gt_rel) = low[after_name..].find('>') else {
            return false;
        };
        let gt = after_name + gt_rel;
        if low.as_bytes().get(gt.saturating_sub(1)) == Some(&b'/') {
            return true;
        }
        pos = gt + 1;
    }
    false
}

/// Extrai as baterias instaladas do XML do `powercfg /batteryreport /xml`, priorizando o bloco `<Batteries>`.
pub fn parse_battery_xml(xml: &str) -> Vec<BatteryInfo> {
    let scope = match find_tag_block(xml, "Batteries") {
        Some((inner, _)) => inner,
        None if has_self_closing_tag(xml, "Batteries") => return Vec::new(),
        None => xml,
    };
    let mut out = Vec::new();
    let mut rest = scope;
    while let Some((block, after)) = find_tag_block(rest, "Battery") {
        if let Some(info) = parse_battery_block(block) {
            out.push(info);
        }
        rest = after;
    }
    if out.is_empty() && find_tag_block(xml, "Batteries").is_none() {
        if let Some(info) = parse_battery_block(scope) {
            out.push(info);
        }
    }
    out
}

/// Retorna `(saude_pct, desgaste_pct)` ambos em `0.0..=100.0`.
pub fn battery_health_pct(design_mwh: u64, full_charge_mwh: u64) -> (f64, f64) {
    if design_mwh == 0 {
        return (0.0, 100.0);
    }
    let health = ((full_charge_mwh as f64 / design_mwh as f64) * 100.0).clamp(0.0, 100.0);
    let wear = (100.0 - health).clamp(0.0, 100.0);
    (health, wear)
}

/// Constrói o veredito de saúde da bateria (ou confirma PC de mesa sem bateria).
pub fn battery_verdict(batteries: &[BatteryInfo], html_path: Option<&str>) -> (Level, String) {
    if batteries.is_empty() {
        return (
            Level::Unknown,
            "PC de mesa (sem bateria detectada). Confira o plano de energia e os estados de suspensão acima.".to_string(),
        );
    }
    let total_design: u64 = batteries.iter().map(|b| b.design_mwh).sum();
    let total_full: u64 = batteries.iter().map(|b| b.full_charge_mwh).sum();
    let (health, wear) = battery_health_pct(total_design, total_full);
    let cycles: u32 = batteries.iter().filter_map(|b| b.cycle_count).sum();
    let cycle_txt = if cycles > 0 { format!(", {cycles} ciclos") } else { String::new() };
    let html_txt = if html_path.is_some() { " Relatório HTML salvo na pasta de relatórios." } else { "" };
    let (level, label) = if health >= 80.0 {
        (Level::Good, "Bateria saudável")
    } else if health >= 60.0 {
        (Level::Warn, "Bateria com desgaste moderado")
    } else {
        (Level::Risk, "Bateria degradada")
    };
    let comma = crate::i18n::comma();
    let h_s = format!("{health:.1}").replace('.', comma);
    let w_s = format!("{wear:.1}").replace('.', comma);
    let msg = format!(
        "{label}: {h_s}% da capacidade original (desgaste de {w_s}%{cycle_txt}).{html_txt}"
    );
    (level, msg)
}

/// Verifica se a saída de `winmgmt /verifyrepository` indica explicitamente inconsistência (EN/PT-BR/ES).
pub fn wmi_is_inconsistent(output: &str) -> bool {
    let low = output.to_lowercase();
    low.contains("inconsistent")
        || low.contains("inconsistente")
        || low.contains("incoherente")
        || low.contains("not consistent")
        || low.contains("não é consistente")
        || low.contains("nao e consistente")
        || low.contains("no es coherente")
        || low.contains("no es consistente")
}

/// Verifica se a saída de `winmgmt /verifyrepository` confirma repositório WMI consistente (EN/PT-BR/ES).
pub fn wmi_is_consistent(output: &str) -> bool {
    if wmi_is_inconsistent(output) {
        return false;
    }
    let low = output.to_lowercase();
    low.contains("is consistent")
        || low.contains("é consistente")
        || low.contains("e consistente")
        || low.contains("es coherente")
        || low.contains("es consistente")
        || low.contains("consistente")
}

/// Veredito em português para verificação e reparo do repositório WMI.
pub fn wmi_verdict(verified_ok: bool, salvaged: Option<bool>, failed_err: bool) -> (Level, String) {
    if verified_ok {
        (Level::Good, "Repositório WMI consistente: nenhum reparo foi necessário.".to_string())
    } else if salvaged == Some(true) {
        (
            Level::Warn,
            "Repositório WMI estava inconsistente e foi reparado com sucesso (/salvagerepository). Reinicie se algum sensor continuar falhando.".to_string(),
        )
    } else if salvaged == Some(false) {
        (
            Level::Risk,
            "Repositório WMI inconsistente e o reparo automático falhou. Confira a saída acima.".to_string(),
        )
    } else if failed_err {
        (
            Level::Risk,
            "Não foi possível verificar o repositório WMI. Confira a permissão de Administrador e o serviço winmgmt.".to_string(),
        )
    } else {
        (Level::Unknown, "Verificação WMI terminou sem confirmação clara. Confira a saída acima.".to_string())
    }
}

/// Categorias da Limpeza de Disco que não apagam nada do usuário.
pub const CLEAN: &[&str] = &[
    "Temporary Files",
    "Thumbnail Cache",
    "Update Cleanup",
    "Windows Error Reporting Files",
    "Delivery Optimization Files",
    "Temporary Setup Files",
    "Downloaded Program Files",
    "Old ChkDsk Files",
    "Setup Log Files",
    "System error memory dump files",
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::atomic::AtomicUsize;

    /// Entrega um byte por leitura, como um cano que corta no meio de um acento.
    struct Drip<'a>(&'a [u8]);

    impl Read for Drip<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = self.0.len().min(1);
            buf[..n].copy_from_slice(&self.0[..n]);
            self.0 = &self.0[n..];
            Ok(n)
        }
    }

    #[test]
    fn accents_survive_split_reads_and_old_netsh() {
        let out: Shared = Default::default();
        pump(Drip("Configuração\r\nConexão".as_bytes()), Enc::Utf8, &out);
        assert_eq!(out.lock().unwrap().lines, ["Configuração", "Conexão"]);
        let oem = b"Configura\x87\xc6o";
        assert_eq!(decode(Enc::Utf8, oem), decode(Enc::Oem, oem));
    }

    #[test]
    fn extract_percent_handles_dism_sfc_locale_and_rejects_invalid() {
        assert_eq!(extract_percent("[=== 45.2% ===]"), Some(45.2));
        assert_eq!(extract_percent("[==========================100.0%==========================]"), Some(100.0));
        assert_eq!(extract_percent("Progresso: 12,5% concluído"), Some(12.5));
        assert_eq!(extract_percent("Verificação 88% concluída."), Some(88.0));
        assert_eq!(extract_percent("Verificação 74\u{00A0}% concluída."), Some(74.0));
        assert_eq!(extract_percent("Stage: 50%; Total: 25%"), Some(25.0));
        assert_eq!(extract_percent("0%"), Some(0.0));
        assert_eq!(extract_percent("150%"), None);
        assert_eq!(extract_percent("-10%"), None);
        assert_eq!(extract_percent("Version 1.2.3%"), None);
        assert_eq!(extract_percent("%SystemRoot%\\System32"), None);
        assert_eq!(extract_percent("Sem número de progresso"), None);
    }

    #[test]
    fn read_cbs_since_tail_seeks_large_log_cleanly() {
        let tmp = std::env::temp_dir().join(format!("prisma_cbs_tail_{}.log", std::process::id()));
        {
            let mut f = File::create(&tmp).unwrap();
            // 5.5 MiB de registros antigos com [SR] que devem ser ignorados após `since`.
            let old_line = "2026-01-01 08:00:00, Info CSI 00000001 [SR] Cannot repair old file padding_0123456789abcdef0123456789abcdef\n";
            let chunk = old_line.repeat(512);
            for _ in 0..105 {
                f.write_all(chunk.as_bytes()).unwrap();
            }
            // Registros novos após `since` no fim do arquivo.
            f.write_all(b"2026-11-04 12:00:01, Info CSI 00000002 [SR] Repairing 1 components\n").unwrap();
            f.write_all(b"2026-11-04 12:00:02, Info CSI 00000003 [SR] Cannot repair member file [l:5]a.dll\n").unwrap();
            f.write_all(b"2026-11-04 12:00:03, Info CSI 00000004 [SR] Verify complete\n").unwrap();
        }
        let log = read_tail_since_path(&tmp, "2026-11-04 12:00:00");
        let _ = std::fs::remove_file(&tmp);

        // Não pode ter lido os >5 MiB inteiros (a janela inicial de 4 MiB já alcançou antes de `since`).
        assert!(log.len() <= 4 * 1024 * 1024);
        assert!(
            log.lines().next().is_some_and(|l| l.starts_with("2026-01-01 08:00:00")),
            "primeira linha após o corte deve estar íntegra"
        );
        let (lv, msg) = sfc_verdict("2026-11-04 12:00:00", &log);
        assert_eq!(lv, Level::Risk);
        assert!(msg.contains("1 arquivos"), "esperava 1 falha recente, veio: {msg}");

        // Se `since` for depois do `Cannot repair`, só conta o `Verify complete` -> Good.
        let (lv2, _) = sfc_verdict("2026-11-04 12:00:03", &log);
        assert_eq!(lv2, Level::Good);

        // Quando os últimos 4 MiB são todos >= `since`, a busca deve expandir automaticamente para 8 MiB.
        let tmp2 = std::env::temp_dir().join(format!("prisma_cbs_expand_{}.log", std::process::id()));
        {
            let mut f = File::create(&tmp2).unwrap();
            f.write_all(b"2026-11-04 11:59:59, Info CSI 00000000 [SR] Old anchor line\n").unwrap();
            f.write_all(b"2026-11-04 12:00:01, Info CSI 00000001 [SR] Repairing 1 components\n").unwrap();
            let recent_pad = "2026-11-04 12:05:00, Info CBS filler_line_0123456789abcdef0123456789abcdef0123456789abcdef\n";
            let chunk = recent_pad.repeat(512);
            for _ in 0..100 {
                f.write_all(chunk.as_bytes()).unwrap();
            }
        }
        let log_exp = read_tail_since_path(&tmp2, "2026-11-04 12:00:00");
        let _ = std::fs::remove_file(&tmp2);
        let (lv_exp, msg_exp) = sfc_verdict("2026-11-04 12:00:00", &log_exp);
        assert_eq!(lv_exp, Level::Warn);
        assert!(msg_exp.contains("Reparou 1 arquivos"), "expansão para 8 MiB devia achar o reparo: {msg_exp}");
    }

    #[test]
    fn cancel_halts_multi_step_queue_before_step_two() {
        let shared: Shared = Default::default();
        let step1_entered = Arc::new(AtomicBool::new(false));
        let step2_count = Arc::new(AtomicUsize::new(0));

        let s1_flag = step1_entered.clone();
        let s1_shared = shared.clone();
        let s2_cnt = step2_count.clone();

        let steps = vec![
            native("Etapa 1", move |lines| {
                lines.push("Iniciou etapa 1".to_string());
                s1_flag.store(true, Ordering::Release);
                let t0 = Instant::now();
                while !is_cancelled(&s1_shared) && t0.elapsed() < Duration::from_secs(3) {
                    std::thread::sleep(Duration::from_millis(10));
                }
                true
            }),
            native("Etapa 2 (não deve rodar)", move |_| {
                s2_cnt.fetch_add(1, Ordering::SeqCst);
                true
            }),
        ];

        start(steps, simple("ok", "falhou"), shared.clone());
        let t0 = Instant::now();
        while !step1_entered.load(Ordering::Acquire) && t0.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(step1_entered.load(Ordering::Acquire));
        assert!(cancel(&shared));

        let t1 = Instant::now();
        while shared.lock().unwrap().running && t1.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(10));
        }

        let r = shared.lock().unwrap().clone();
        assert!(!r.running);
        assert!(r.cancelled);
        assert_eq!(step2_count.load(Ordering::SeqCst), 0);
        assert_eq!(r.verdict, Some((Level::Warn, "Execução interrompida pelo usuário.".to_string())));
        assert!(r.lines.iter().any(|l| l.contains("Interrompido pelo usuário")));
    }

    #[test]
    fn verdicts_parse_dism_drivers_reagentc_wake_retrim_and_wmi() {
        let dism_yes: Vec<String> = [
            "Actual Size of Component Store : 8.42 GB",
            "Backups and Disabled Features : 2.15 GB",
            "Component Store Cleanup Recommended : Yes",
            "Number of Reclaimable Packages : 4",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let (lv, msg) = dism_store_verdict(&dism_yes);
        assert_eq!(lv, Level::Warn);
        assert!(msg.contains("2.15 GB") && msg.contains("4 pacote"));

        let dism_no: Vec<String> = [
            "Actual Size of Component Store : 6.10 GB",
            "Component Store Cleanup Recommended : No",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        assert_eq!(dism_store_verdict(&dism_no).0, Level::Good);

        let drv_ok: Vec<String> = ["Microsoft PnP Utility", "No devices were found."].into_iter().map(String::from).collect();
        assert_eq!(drivers_verdict(&drv_ok).0, Level::Good);

        let drv_bad: Vec<String> = [
            "Instance ID: PCI\\VEN_10DE&DEV_0001",
            "Problem Code: 43 (0x2B)",
            "Instance ID: USB\\VID_045E&PID_02FF",
            "Problem Code: 28 (0x1C)",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let (dlv, dmsg) = drivers_verdict(&drv_bad);
        assert_eq!(dlv, Level::Risk);
        assert!(dmsg.contains("2 dispositivo") && dmsg.contains("código 43") && dmsg.contains("código 28"));

        assert_eq!(reagentc_verdict(&["Windows RE status: Enabled".to_string()]).0, Level::Good);
        assert_eq!(reagentc_verdict(&["Status do Ambiente de Recuperação do Windows: Desabilitado".to_string()]).0, Level::Warn);

        let wake_blocked: Vec<String> = [
            "Wake History Count - 1",
            "Friendly Name: Realtek PCIe GbE",
            "[PROCESS] \\Device\\HarddiskVolume3\\app.exe",
            "Timer set by [SERVICE] \\Device\\HarddiskVolume3\\svchost.exe",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let (wlv, wmsg) = wake_verdict(&wake_blocked);
        assert_eq!(wlv, Level::Warn);
        assert!(wmsg.contains("Realtek PCIe GbE") && wmsg.contains("1 bloqueio") && wmsg.contains("1 timer"));

        assert_eq!(retrim_verdict(&["Total space trimmed: 14.20 GB".to_string()]).0, Level::Good);
        assert_eq!(retrim_verdict(&["The operation is not supported on this volume.".to_string()]).0, Level::Risk);

        assert!(wmi_is_consistent("WMI repository is consistent"));
        assert!(wmi_is_consistent("O repositório WMI é consistente"));
        assert!(!wmi_is_consistent("WMI repository is inconsistent"));
        assert_eq!(wmi_verdict(true, None, false).0, Level::Good);
        assert_eq!(wmi_verdict(false, Some(true), false).0, Level::Warn);
        assert_eq!(wmi_verdict(false, Some(false), false).0, Level::Risk);
    }

    #[test]
    fn battery_xml_parser_computes_health_wear_and_desktop_fallback() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
        <BatteryReport>
          <Batteries>
            <Battery>
              <Id>LGC-56WH</Id>
              <Manufacturer>LGC</Manufacturer>
              <DesignCapacity>50000</DesignCapacity>
              <FullChargeCapacity>42500</FullChargeCapacity>
              <CycleCount>118</CycleCount>
            </Battery>
          </Batteries>
          <HistoryEntries>
            <HistoryEntry>
              <DesignCapacity>50000</DesignCapacity>
              <FullChargeCapacity>49900</FullChargeCapacity>
            </HistoryEntry>
          </HistoryEntries>
        </BatteryReport>"#;
        let list = parse_battery_xml(xml);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].design_mwh, 50_000);
        assert_eq!(list[0].full_charge_mwh, 42_500);
        assert_eq!(list[0].cycle_count, Some(118));
        let (health, wear) = battery_health_pct(list[0].design_mwh, list[0].full_charge_mwh);
        assert!((health - 85.0).abs() < 0.01);
        assert!((wear - 15.0).abs() < 0.01);
        let (lv, msg) = battery_verdict(&list, Some("C:\\relatorios\\bateria.html"));
        assert_eq!(lv, Level::Good);
        assert!(msg.contains("118 ciclos"));

        // Bateria degradada (< 60%)
        let degraded = vec![BatteryInfo {
            name: "BAT0".into(),
            manufacturer: "SMP".into(),
            design_mwh: 60_000,
            full_charge_mwh: 30_000,
            cycle_count: Some(500),
        }];
        assert_eq!(battery_verdict(&degraded, None).0, Level::Risk);

        // PC de mesa ou notebook sem bateria instalada (`<Batteries />` auto-fechada não cai em `<HistoryEntries>`)
        let no_bat_xml = r#"<BatteryReport><Batteries /><HistoryEntries><HistoryEntry><DesignCapacity>50000</DesignCapacity><FullChargeCapacity>49000</FullChargeCapacity></HistoryEntry></HistoryEntries></BatteryReport>"#;
        assert!(parse_battery_xml(no_bat_xml).is_empty());

        let (dlv, dmsg) = battery_verdict(&[], None);
        assert_eq!(dlv, Level::Unknown);
        assert!(dmsg.contains("PC de mesa"));
    }

    #[test]
    fn verdicts_edge_cases_non_en_and_empty_outputs() {
        // drivers_verdict: unrecognized non-empty error/locale output must NOT return Level::Good
        let drv_unrec: Vec<String> = ["Microsoft PnP Utility", "Failed to enumerate devices: 0x0000001F"]
            .into_iter()
            .map(String::from)
            .collect();
        assert_eq!(drivers_verdict(&drv_unrec).0, Level::Unknown);
        let drv_es: Vec<String> = ["Id. de instancia: PCI\\VEN_10DE&DEV_0001", "Código de problema: 43"]
            .into_iter()
            .map(String::from)
            .collect();
        assert_eq!(drivers_verdict(&drv_es).0, Level::Risk);

        // wake_verdict: empty -> Unknown; [FILE]/[LEGACY] counted; PT-BR "Contagem do Histórico de Ativação"
        assert_eq!(wake_verdict(&[]).0, Level::Unknown);
        let wake_pt: Vec<String> = [
            "Contagem do Histórico de Ativação - 0",
            "[FILE] \\Device\\HarddiskVolume3\\doc.txt",
            "[LEGACY] Kernel caller",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let (wlv, wmsg) = wake_verdict(&wake_pt);
        assert_eq!(wlv, Level::Warn);
        assert!(wmsg.contains("nenhum despertar") && wmsg.contains("2 bloqueio"));

        // wmi_is_consistent / wmi_is_inconsistent ES support
        assert!(wmi_is_consistent("El repositorio WMI es coherente"));
        assert!(!wmi_is_consistent("El repositorio WMI es incoherente"));
        assert!(wmi_is_inconsistent("El repositorio WMI es incoherente"));
        assert!(!wmi_is_consistent("El repositorio WMI no es coherente"));
        assert!(wmi_is_inconsistent("El repositorio WMI no es coherente"));
    }
}

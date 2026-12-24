//! Relatório de bug: junta o formulário, os dados do PC e o registro recente.
//! A página no GitHub é pública, então nada pessoal entra aqui sem a pessoa escrever.

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::core::{w, Interface, HSTRING};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::capture;
use crate::i18n::tr;
use crate::sys::monitor::Snapshot;
use crate::sys::reg::{self, Hive};
use crate::sys::update;
use crate::ui::edit::TextBox;

const REPO: &str = "maliquem/Prisma";
/// Deslogado, o GitHub reembala o endereço em `/login?return_to=` e dá erro 500 quando esse passa de ~7000
/// (medido em 2026-11-21: 6866 passa, 7541 não). Por isso a conta usa o endereço reembalado.
const URL_MAX: usize = 6500;
pub const TEXT_MAX: usize = 4000;
const LOG_LINES: usize = 30;
const THUMB_MAX_SIDE: u32 = 512;
const DRAFT_DEBOUNCE_MS: u64 = 1500;
/// GitHub App do Prisma com device flow. Vazio esconde o envio direto.
pub const CLIENT_ID: &str = "";

static NOTES: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());
static NEXT_PHOTO_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_READY_REV: AtomicU64 = AtomicU64::new(1);

/// Guarda em memória o que aconteceu há pouco, para explicar o bug depois.
pub fn note(text: &str) {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    if let Ok(mut n) = NOTES.lock() {
        if n.len() == LOG_LINES {
            n.pop_front();
        }
        n.push_back(format!("{:02}:{:02}:{:02} {text}", t.wHour, t.wMinute, t.wSecond));
    }
}

/// Redução por média de área (box filter) de 4 canais BGRA para manter textos de UI legíveis.
fn downsample_box_bgra(w: u32, h: u32, bgra: &[u8], max_side: u32) -> (u32, u32, Vec<u8>) {
    if w == 0 || h == 0 || max_side == 0 {
        return (0, 0, Vec::new());
    }
    let Some(expected) = (w as usize).checked_mul(h as usize).and_then(|n| n.checked_mul(4)) else {
        return (0, 0, Vec::new());
    };
    if bgra.len() < expected {
        return (0, 0, Vec::new());
    }
    if w <= max_side && h <= max_side {
        return (w, h, bgra[..expected].to_vec());
    }
    let (tw, th) = if w >= h {
        let th = ((h as u64 * max_side as u64 + (w as u64 / 2)) / w as u64).clamp(1, max_side as u64) as u32;
        (max_side, th)
    } else {
        let tw = ((w as u64 * max_side as u64 + (h as u64 / 2)) / h as u64).clamp(1, max_side as u64) as u32;
        (tw, max_side)
    };
    let (sw, sh, twu, thu) = (w as usize, h as usize, tw as usize, th as usize);
    let mut px = Vec::with_capacity(twu * thu * 4);
    for dy in 0..thu {
        let y0 = ((dy as u64) * (sh as u64) / (thu as u64)) as usize;
        let y1 = (((dy as u64 + 1) * (sh as u64) / (thu as u64)) as usize).max(y0 + 1).min(sh);
        for dx in 0..twu {
            let x0 = ((dx as u64) * (sw as u64) / (twu as u64)) as usize;
            let x1 = (((dx as u64 + 1) * (sw as u64) / (twu as u64)) as usize).max(x0 + 1).min(sw);
            let (mut sb, mut sg, mut sr, mut sa, mut count) = (0u64, 0u64, 0u64, 0u64, 0u64);
            for sy in y0..y1 {
                let row = sy * sw;
                for sx in x0..x1 {
                    let o = (row + sx) * 4;
                    sb += bgra[o] as u64;
                    sg += bgra[o + 1] as u64;
                    sr += bgra[o + 2] as u64;
                    sa += bgra[o + 3] as u64;
                    count += 1;
                }
            }
            let half = count / 2;
            px.push(((sb + half) / count) as u8);
            px.push(((sg + half) / count) as u8);
            px.push(((sr + half) / count) as u8);
            px.push(((sa + half) / count) as u8);
        }
    }
    (tw, th, px)
}

/// Aplica mosaico (blocos de 12..=16 px) diretamente sobre o retângulo `[x, y, rw, rh]`.
fn apply_mosaic_rect(bgra: &mut [u8], w: u32, h: u32, r: [u32; 4]) {
    if w == 0 || h == 0 {
        return;
    }
    let Some(expected) = (w as usize).checked_mul(h as usize).and_then(|n| n.checked_mul(4)) else {
        return;
    };
    if bgra.len() < expected {
        return;
    }
    let x0 = r[0].min(w) as usize;
    let y0 = r[1].min(h) as usize;
    let x1 = r[0].saturating_add(r[2]).min(w) as usize;
    let y1 = r[1].saturating_add(r[3]).min(h) as usize;
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let block = ((w.max(h) / 120).clamp(12, 16)) as usize;
    let sw = w as usize;
    let mut by = y0;
    while by < y1 {
        let ey = (by + block).min(y1);
        let mut bx = x0;
        while bx < x1 {
            let ex = (bx + block).min(x1);
            let (mut sb, mut sg, mut sr, mut sa, mut count) = (0u64, 0u64, 0u64, 0u64, 0u64);
            for y in by..ey {
                let row = y * sw;
                for x in bx..ex {
                    let o = (row + x) * 4;
                    sb += bgra[o] as u64;
                    sg += bgra[o + 1] as u64;
                    sr += bgra[o + 2] as u64;
                    sa += bgra[o + 3] as u64;
                    count += 1;
                }
            }
            let half = count / 2;
            let avg = [
                ((sb + half) / count) as u8,
                ((sg + half) / count) as u8,
                ((sr + half) / count) as u8,
                ((sa + half) / count) as u8,
            ];
            for y in by..ey {
                let row = y * sw;
                for x in bx..ex {
                    let o = (row + x) * 4;
                    bgra[o..o + 4].copy_from_slice(&avg);
                }
            }
            bx = ex;
        }
        by = ey;
    }
}

pub struct Photo {
    pub id: u64,
    pub rev: u64,
    pub w: u32,
    pub h: u32,
    /// Pixels BGRA atuais (sempre sincronizados com as tarjas de censura aplicadas).
    pub bgra: Vec<u8>,
    /// Miniatura pronta: o desenho não reduz a foto inteira a cada quadro.
    pub thumb: (u32, u32, Vec<u8>),
    /// Cópia original intacta alocada sob demanda na 1ª tarja para desfazer sem perda.
    orig_bgra: Option<Vec<u8>>,
    /// Tarjas aplicadas `[x, y, w, h]` em coordenadas da imagem original.
    pub redactions: Vec<[u32; 4]>,
}

impl Photo {
    pub fn new(w: u32, h: u32, bgra: Vec<u8>) -> Self {
        let thumb = downsample_box_bgra(w, h, &bgra, THUMB_MAX_SIDE);
        let id = NEXT_PHOTO_ID.fetch_add(1, Ordering::Relaxed);
        Self { id, rev: 0, w, h, bgra, thumb, orig_bgra: None, redactions: Vec::new() }
    }

    /// Adiciona uma tarja de mosaico não destrutiva e atualiza `bgra`, `thumb` e `rev`.
    pub fn add_redaction(&mut self, r: [u32; 4]) -> bool {
        if self.w == 0 || self.h == 0 {
            return false;
        }
        let x0 = r[0].min(self.w);
        let y0 = r[1].min(self.h);
        let x1 = r[0].saturating_add(r[2]).min(self.w);
        let y1 = r[1].saturating_add(r[3]).min(self.h);
        if x1 <= x0 || y1 <= y0 {
            return false;
        }
        if self.orig_bgra.is_none() {
            self.orig_bgra = Some(self.bgra.clone());
        }
        let clamped = [x0, y0, x1 - x0, y1 - y0];
        self.redactions.push(clamped);
        apply_mosaic_rect(&mut self.bgra, self.w, self.h, clamped);
        self.thumb = downsample_box_bgra(self.w, self.h, &self.bgra, THUMB_MAX_SIDE);
        self.rev = self.rev.wrapping_add(1);
        true
    }

    /// Remove a última tarja aplicada, reconstruindo `bgra` a partir do original intacto.
    pub fn undo_redaction(&mut self) -> bool {
        if self.redactions.pop().is_none() {
            return false;
        }
        if let Some(orig) = &self.orig_bgra {
            if self.bgra.len() == orig.len() {
                self.bgra.copy_from_slice(orig);
            } else {
                self.bgra = orig.clone();
            }
        }
        for &r in &self.redactions {
            apply_mosaic_rect(&mut self.bgra, self.w, self.h, r);
        }
        if self.redactions.is_empty() {
            self.orig_bgra = None;
        }
        self.thumb = downsample_box_bgra(self.w, self.h, &self.bgra, THUMB_MAX_SIDE);
        self.rev = self.rev.wrapping_add(1);
        true
    }

    pub fn redaction_count(&self) -> usize {
        self.redactions.len()
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum View {
    Form,
    Preview,
    Sent,
    Direct,
}

#[derive(Clone, Default)]
pub enum Direct {
    #[default]
    Idle,
    Asking,
    Code(String),
    Sending,
    Done,
    Failed(String),
}

pub struct Ready {
    pub title: String,
    pub full: String,
    pub url: String,
    /// O texto não coube no endereço e precisa ser colado à mão.
    pub short: bool,
    /// Revisão monotônica para o cache de quebra de linha na prévia.
    pub rev: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct SavedDraft {
    area: usize,
    level: usize,
    extras: bool,
    draft: String,
}

fn draft_path() -> PathBuf {
    crate::config::data_dir().join("report_draft.json")
}

fn load_draft_from(path: &Path) -> Option<SavedDraft> {
    let raw = std::fs::read_to_string(path).ok()?;
    let clean = raw.trim_start_matches('\u{feff}').trim();
    if clean.is_empty() {
        return None;
    }
    let mut d = serde_json::from_str::<SavedDraft>(clean).ok()?;
    d.level = d.level.min(LEVELS.len() - 1);
    if d.draft.chars().count() > TEXT_MAX {
        d.draft = d.draft.chars().take(TEXT_MAX).collect();
    }
    Some(d)
}

fn save_draft_to(path: &Path, d: &SavedDraft) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let json = serde_json::to_string_pretty(d).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    crate::config::write_safe(path, json.as_bytes())
}

fn remove_draft_at(path: &Path) {
    let _ = std::fs::remove_file(path);
}

struct DraftSync {
    saved_sig: (usize, usize, bool, String),
    edit_sig: (usize, usize, bool, String),
    deadline: Option<Instant>,
    pending: Option<SavedDraft>,
    worker_running: bool,
}

impl DraftSync {
    fn new(area: usize) -> Self {
        let sig = (area, 1, true, String::new());
        Self {
            saved_sig: sig.clone(),
            edit_sig: sig,
            deadline: None,
            pending: None,
            worker_running: false,
        }
    }
}

pub struct Form {
    pub area: usize,
    pub level: usize,
    pub extras: bool,
    pub draft: String,
    pub photo: Option<Photo>,
    pub view: View,
    pub ready: Option<Ready>,
    pub direct: Arc<Mutex<Direct>>,
    pub stop: Arc<AtomicBool>,
    pub text: Option<TextBox>,
    draft_loaded: bool,
    draft_sync: Arc<Mutex<DraftSync>>,
}

impl Default for Form {
    fn default() -> Self {
        Self {
            area: 0,
            level: 1,
            extras: true,
            draft: String::new(),
            photo: None,
            view: View::Form,
            ready: None,
            direct: Arc::default(),
            stop: Arc::default(),
            text: None,
            draft_loaded: false,
            draft_sync: Arc::new(Mutex::new(DraftSync::new(0))),
        }
    }
}

impl Form {
    fn draft_sig(&self) -> (usize, usize, bool, String) {
        (self.area, self.level.min(LEVELS.len() - 1), self.extras, self.draft.clone())
    }

    fn restore_draft_from_path(&mut self, path: &Path, max_areas: usize) {
        if self.draft_loaded {
            return;
        }
        self.draft_loaded = true;
        if self.draft.is_empty() {
            if let Some(saved) = load_draft_from(path) {
                if !saved.draft.trim().is_empty() {
                    if max_areas > 0 {
                        self.area = saved.area.min(max_areas - 1);
                    }
                    self.level = saved.level.min(LEVELS.len() - 1);
                    self.extras = saved.extras;
                    self.draft = saved.draft;
                    if let Some(t) = &self.text {
                        t.set_text(&self.draft);
                    }
                }
            }
        }
        let sig = self.draft_sig();
        let mut st = self.draft_sync.lock().unwrap_or_else(|e| e.into_inner());
        st.saved_sig = sig.clone();
        st.edit_sig = sig;
        st.deadline = None;
        st.pending = None;
    }

    fn flush_draft_to_path(&mut self, path: &Path) {
        let sig = self.draft_sig();
        let mut st = self.draft_sync.lock().unwrap_or_else(|e| e.into_inner());
        st.deadline = None;
        st.pending = None;
        st.edit_sig = sig.clone();
        if sig == st.saved_sig {
            return;
        }
        if self.draft.trim().is_empty() {
            remove_draft_at(path);
        } else {
            let payload = SavedDraft {
                area: self.area,
                level: self.level.min(LEVELS.len() - 1),
                extras: self.extras,
                draft: self.draft.clone(),
            };
            let _ = save_draft_to(path, &payload);
        }
        st.saved_sig = sig;
    }

    fn tick_draft_save_at(&mut self, path: PathBuf, now: Instant, spawn_worker: bool) {
        let sig = self.draft_sig();
        let mut should_spawn = false;
        {
            let mut st = self.draft_sync.lock().unwrap_or_else(|e| e.into_inner());
            if sig != st.edit_sig {
                let both_empty = self.draft.trim().is_empty() && st.saved_sig.3.trim().is_empty();
                st.edit_sig = sig;
                if both_empty {
                    st.saved_sig = st.edit_sig.clone();
                    st.deadline = None;
                    st.pending = None;
                } else {
                    st.deadline = Some(now + Duration::from_millis(DRAFT_DEBOUNCE_MS));
                    st.pending = Some(SavedDraft {
                        area: self.area,
                        level: self.level.min(LEVELS.len() - 1),
                        extras: self.extras,
                        draft: self.draft.clone(),
                    });
                    if spawn_worker && !st.worker_running {
                        st.worker_running = true;
                        should_spawn = true;
                    }
                }
            } else if !spawn_worker && st.edit_sig != st.saved_sig {
                if st.deadline.is_some_and(|d| now >= d) {
                    if let Some(payload) = st.pending.take() {
                        if payload.draft.trim().is_empty() {
                            remove_draft_at(&path);
                        } else {
                            let _ = save_draft_to(&path, &payload);
                        }
                    }
                    st.saved_sig = st.edit_sig.clone();
                    st.deadline = None;
                }
            }
        }
        if should_spawn {
            let sync = Arc::clone(&self.draft_sync);
            if std::thread::Builder::new()
                .name("report-draft-save".into())
                .spawn(move || loop {
                    let wait = {
                        let mut st = sync.lock().unwrap_or_else(|e| e.into_inner());
                        let Some(deadline) = st.deadline else {
                            st.worker_running = false;
                            break;
                        };
                        let now = Instant::now();
                        if now < deadline {
                            deadline.saturating_duration_since(now).min(Duration::from_millis(250))
                        } else {
                            if st.edit_sig != st.saved_sig {
                                if let Some(payload) = st.pending.take() {
                                    if payload.draft.trim().is_empty() {
                                        remove_draft_at(&path);
                                    } else {
                                        let _ = save_draft_to(&path, &payload);
                                    }
                                }
                                st.saved_sig = st.edit_sig.clone();
                            }
                            st.deadline = None;
                            st.worker_running = false;
                            break;
                        }
                    };
                    std::thread::sleep(wait);
                })
                .is_err()
            {
                let mut st = self.draft_sync.lock().unwrap_or_else(|e| e.into_inner());
                st.worker_running = false;
            }
        }
    }

    /// Restaura o rascunho não enviado uma única vez ao abrir o formulário.
    pub fn restore_draft_once(&mut self, max_areas: usize) {
        if cfg!(test) {
            self.draft_loaded = true;
            return;
        }
        let path = draft_path();
        self.restore_draft_from_path(&path, max_areas);
    }

    /// Agenda persistência do rascunho com debounce real (>= 1,5 s após parar de digitar,
    /// mesmo sem novos repaints da janela).
    pub fn tick_draft_save(&mut self) {
        if cfg!(test) {
            return;
        }
        self.tick_draft_save_at(draft_path(), Instant::now(), true);
    }

    /// A janela fechou para a bandeja: guarda o texto antes de a caixa sumir com ela.
    pub fn window_closed(&mut self) {
        if let Some(t) = self.text.take() {
            self.draft = t.text();
        }
        if !cfg!(test) {
            let path = draft_path();
            self.flush_draft_to_path(&path);
        }
    }

    pub fn reset(&mut self) {
        {
            let mut st = self.draft_sync.lock().unwrap_or_else(|e| e.into_inner());
            st.deadline = None;
            st.pending = None;
            if !cfg!(test) {
                remove_draft_at(&draft_path());
            }
        }
        let area = self.area;
        *self = Self {
            area,
            draft_loaded: true,
            draft_sync: Arc::new(Mutex::new(DraftSync::new(area))),
            ..Self::default()
        };
    }

    fn title(&self, area: &str) -> String {
        let first = self.draft.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
        let mut cut: String = first.chars().take(70).collect();
        if first.chars().count() > 70 {
            cut.push_str("...");
        }
        let lvl = LEVELS[self.level.min(LEVELS.len() - 1)];
        format!("[{}] {area}: {cut}", tr(lvl))
    }

    fn body(&self, area: &str, info: Option<(&str, &[String])>, cut: bool) -> String {
        self.body_with_photo(area, info, cut, self.photo.is_some())
    }

    fn body_with_photo(&self, area: &str, info: Option<(&str, &[String])>, cut: bool, has_photo: bool) -> String {
        let lvl = LEVELS[self.level.min(LEVELS.len() - 1)];
        let mut b = format!("| {} | {} | {} |\n| --- | --- | --- |\n| {area} | {} | {} |\n\n", tr("Função"), tr("Gravidade"), tr("Versão"), tr(lvl), update::current());
        b.push_str(&format!("### {}\n\n", tr("O que aconteceu")));
        if cut {
            b.push_str(tr("O texto não coube no endereço. Apague esta linha e cole o relatório completo (Ctrl+V).").as_ref());
        } else {
            b.push_str(self.draft.replace('\r', "").trim());
        }
        b.push_str("\n\n");
        if has_photo {
            b.push_str(&format!("### {}\n\n{}\n\n", tr("Foto"), tr("Apague esta linha e cole a foto aqui (Ctrl+V).")));
        }
        if let Some((pc, log)) = info {
            b.push_str(&format!("<details>\n<summary>{}</summary>\n\n```text\n{pc}", tr("Dados do PC e registro")));
            if !log.is_empty() {
                b.push_str(&format!("\n{}\n", log.join("\n")));
            }
            b.push_str("```\n\n</details>\n");
        }
        b
    }

    /// Monta o relatório. Usa estimador zero-alloc + busca binária O(log N) para cortar
    /// o registro antigo sem reconstruir a URL repetidamente.
    pub fn prepare(&mut self, area: &str, pc: &str, log: &[String]) {
        let title = self.title(area);
        let full = self.body(area, self.extras.then_some((pc, log)), false);
        let address = |body: &str| format!("https://github.com/{REPO}/issues/new?title={}&body={}", encode(&title), encode(body));
        let mut short = false;

        let url = if encoded_return_to_len(&title, &full) <= URL_MAX {
            address(&full)
        } else if self.extras {
            // Comprimento exato que o bloco `\n<log>\n` adiciona após dupla codificação.
            let n = log.len();
            let mut suffix = vec![0usize; n + 1];
            for i in (0..n).rev() {
                // Cada linha contribui com `double_encoded_len(line)` + 5 bytes pelo `\n` seguinte.
                suffix[i] = suffix[i + 1] + double_encoded_len(&log[i]) + 5;
            }
            let extra_for = |skip: usize| -> usize {
                if skip >= n {
                    0
                } else {
                    5 + suffix[skip]
                }
            };
            let full_len = encoded_return_to_len(&title, &full);
            let base_with_pc_len = full_len.saturating_sub(extra_for(0));

            if base_with_pc_len <= URL_MAX {
                let mut lo = 0usize;
                let mut hi = n;
                while lo < hi {
                    let mid = lo + (hi - lo) / 2;
                    if base_with_pc_len + extra_for(mid) <= URL_MAX {
                        hi = mid;
                    } else {
                        lo = mid + 1;
                    }
                }
                if lo == 0 {
                    address(&full)
                } else {
                    address(&self.body(area, Some((pc, &log[lo..])), false))
                }
            } else {
                let no_info = self.body(area, None, false);
                if encoded_return_to_len(&title, &no_info) <= URL_MAX {
                    address(&no_info)
                } else {
                    short = true;
                    address(&self.body(area, None, true))
                }
            }
        } else {
            short = true;
            address(&self.body(area, None, true))
        };

        let rev = NEXT_READY_REV.fetch_add(1, Ordering::Relaxed);
        self.ready = Some(Ready { title, full, url, short, rev });
    }

    /// Gera um pacote `.zip` local 100% sanitizado com `relatorio.md`, `sistema.txt` e `foto.png` (se houver).
    #[allow(dead_code)]
    pub fn build_diagnostic_zip(&self, area: &str, pc: &str, log: &[String]) -> Result<Vec<u8>, String> {
        let photo = self.photo.as_ref().map(|p| (p.w, p.h, p.bgra.as_slice()));
        build_diagnostic_zip_parts(area, self.level, self.extras, &self.draft, pc, log, photo)
    }
}

/// Constrói o pacote `.zip` diagnóstico a partir de snapshots de dados (seguro para thread worker).
pub fn build_diagnostic_zip_parts(
    area: &str,
    level: usize,
    extras: bool,
    draft: &str,
    pc: &str,
    log: &[String],
    photo: Option<(u32, u32, &[u8])>,
) -> Result<Vec<u8>, String> {
    let mut safe_pc = if extras {
        pc.lines().map(scrub).collect::<Vec<_>>().join("\n")
    } else {
        String::new()
    };
    if !safe_pc.is_empty() && !safe_pc.ends_with('\n') {
        safe_pc.push('\n');
    }
    let safe_log: Vec<String> = if extras {
        log.iter().map(|l| scrub(l)).collect()
    } else {
        Vec::new()
    };
    let f = Form {
        level: level.min(LEVELS.len() - 1),
        extras,
        draft: draft.to_string(),
        ..Form::default()
    };
    let has_photo = photo.is_some_and(|(w, h, _)| w > 0 && h > 0);
    let title = f.title(area);
    let body = f.body_with_photo(area, extras.then_some((safe_pc.as_str(), safe_log.as_slice())), false, has_photo);
    let md = format!("# {title}\n\n{body}");

    let sys_txt = if extras {
        let mut s = safe_pc;
        if !s.ends_with('\n') {
            s.push('\n');
        }
        if !safe_log.is_empty() {
            s.push_str("\n--- Log ---\n");
            s.push_str(&safe_log.join("\n"));
            s.push('\n');
        }
        Some(s)
    } else {
        None
    };

    let photo_png = match photo {
        Some((w, h, bgra)) if w > 0 && h > 0 => Some(encode_bgra_png(w, h, bgra)?),
        _ => None,
    };

    let mut entries: Vec<(&str, &[u8])> = vec![("relatorio.md", md.as_bytes())];
    if let Some(sys) = sys_txt.as_deref() {
        entries.push(("sistema.txt", sys.as_bytes()));
    }
    if let Some(png) = photo_png.as_deref() {
        entries.push(("foto.png", png));
    }
    zip_write(&entries)
}

#[inline]
fn is_unreserved(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~')
}

#[inline]
fn encoded_len(s: &str) -> usize {
    s.bytes().map(|b| if is_unreserved(b) { 1 } else { 3 }).sum()
}

#[inline]
fn double_encoded_len(s: &str) -> usize {
    s.bytes().map(|b| if is_unreserved(b) { 1 } else { 5 }).sum()
}

/// Comprimento exato em bytes do endereço final reembalado em `/login?return_to=`, sem alocar.
pub fn encoded_return_to_len(title: &str, body: &str) -> usize {
    const LOGIN_PREFIX: &str = "https://github.com/login?return_to=";
    const NEW_ISSUE_MID: &str = "&body=";
    LOGIN_PREFIX.len()
        + encoded_len("https://github.com/")
        + encoded_len(REPO)
        + encoded_len("/issues/new?title=")
        + double_encoded_len(title)
        + encoded_len(NEW_ISSUE_MID)
        + double_encoded_len(body)
}

/// Tamanho do endereço dentro do `return_to` do login do GitHub, que é o caso mais longo.
#[cfg(test)]
fn too_long(url: &str) -> bool {
    "https://github.com/login?return_to=".len() + encode(url).len() > URL_MAX
}

pub const LEVELS: [&str; 3] = ["Leve", "Moderado", "Grave"];

pub fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.bytes() {
        if is_unreserved(b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

const PLACEHOLDERS: [&str; 9] = ["<user>", "<pc>", "<name>", "<path>", "<secret>", "<email>", "<sid>", "<mac>", "<ip>"];

fn placeholder_len_at(t: &[char], k: usize) -> Option<usize> {
    if t.get(k) != Some(&'<') {
        return None;
    }
    for tag in PLACEHOLDERS {
        let len = tag.len();
        if k + len <= t.len() && t[k..k + len].iter().zip(tag.chars()).all(|(a, b)| *a == b) {
            return Some(len);
        }
    }
    None
}

/// Troca `word` em qualquer caixa, letra a letra (letras raras mudam de bytes em minúscula).
/// `whole`: só onde não há letra nem número dos dois lados. Preserva placeholders `<...>`.
fn replace_any_case(text: &str, word: &str, by: &str, whole: bool) -> String {
    let w: Vec<char> = word.chars().collect();
    if w.is_empty() {
        return text.to_string();
    }
    let t: Vec<char> = text.chars().collect();
    let free = |k: usize| !whole || !t.get(k).is_some_and(|c| c.is_alphanumeric());
    let (mut out, mut k) = (String::with_capacity(text.len()), 0);
    while k < t.len() {
        if let Some(plen) = placeholder_len_at(&t, k) {
            for &ch in &t[k..k + plen] {
                out.push(ch);
            }
            k += plen;
            continue;
        }
        let hit = k + w.len() <= t.len()
            && t[k..k + w.len()].iter().zip(&w).all(|(a, b)| a.to_lowercase().eq(b.to_lowercase()))
            && (k == 0 || free(k - 1))
            && free(k + w.len());
        if hit {
            out.push_str(by);
            k += w.len();
        } else {
            out.push(t[k]);
            k += 1;
        }
    }
    out
}

#[inline]
fn push_next_char(s: &str, i: usize, out: &mut String) -> usize {
    let b = s.as_bytes()[i];
    if b < 0x80 {
        out.push(b as char);
        i + 1
    } else {
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i + ch.len_utf8()
    }
}

fn scrub_secrets(s: &str) -> String {
    const QUERY_KEYS: [&[u8]; 10] = [
        b"access_token=",
        b"refresh_token=",
        b"client_secret=",
        b"id_token=",
        b"api_key=",
        b"apikey=",
        b"password=",
        b"secret=",
        b"token=",
        b"key=",
    ];
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < b.len() {
        // 0. Credenciais embutidas em URL (`https://user:pass@host` / `http://user:pass@127.0.0.1`)
        if is_http_url_at(b, i) && (i == 0 || !b[i - 1].is_ascii_alphanumeric()) {
            let scheme_end = if b[i..].len() >= 8 && b[i..i + 8].eq_ignore_ascii_case(b"https://") {
                i + 8
            } else {
                i + 7
            };
            let mut auth_end = scheme_end;
            let mut at_pos = None;
            while auth_end < b.len()
                && !matches!(b[auth_end], b'/' | b'?' | b'#' | b' ' | b'\t' | b'\r' | b'\n' | b'"' | b'\'' | b')' | b']' | b'>')
            {
                if b[auth_end] == b'@' {
                    at_pos = Some(auth_end);
                }
                auth_end += 1;
            }
            if let Some(at) = at_pos {
                let userinfo = &b[scheme_end..at];
                if !userinfo.is_empty() && userinfo != b"<secret>" {
                    out.push_str(&s[i..scheme_end]);
                    out.push_str("<secret>@");
                    i = at + 1;
                    continue;
                }
            }
        }

        // 1. Parâmetros sensíveis em query string ou fragmento de URL (?token=..., &access_token=..., #access_token=...)
        if matches!(b[i], b'?' | b'&' | b'#') {
            let after = &b[i + 1..];
            if let Some(k) = QUERY_KEYS.iter().find(|k| after.len() >= k.len() && after[..k.len()].eq_ignore_ascii_case(k)) {
                let val_start = i + 1 + k.len();
                // Idempotência: preserva `=<secret>` já higienizado sem duplicar `>`.
                if b[val_start..].starts_with(b"<secret>") {
                    out.push_str(&s[i..val_start + 8]);
                    i = val_start + 8;
                    continue;
                }
                let mut j = val_start;
                while j < b.len() && !matches!(b[j], b'&' | b' ' | b'\t' | b'\r' | b'\n' | b'"' | b'\'' | b')' | b']' | b'<' | b'>' | b'}' | b'#') {
                    j = if b[j] < 0x80 { j + 1 } else { j + s[j..].chars().next().map_or(1, char::len_utf8) };
                }
                if j > val_start {
                    out.push_str(&s[i..val_start]);
                    out.push_str("<secret>");
                    i = j;
                    continue;
                }
            }
        }

        // 2. Cabeçalho / credencial `Bearer <token>` ou `Authorization: Basic <b64>`
        let word_start = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
        if word_start && b.len().saturating_sub(i) >= 7 && b[i..i + 7].eq_ignore_ascii_case(b"bearer ") {
            let mut tok_start = i + 7;
            while tok_start < b.len() && matches!(b[tok_start], b' ' | b'\t') {
                tok_start += 1;
            }
            let mut j = tok_start;
            while j < b.len() && (b[j].is_ascii_alphanumeric() || matches!(b[j], b'.' | b'_' | b'~' | b'+' | b'/' | b'=' | b'-')) {
                j += 1;
            }
            let tok = &b[tok_start..j];
            let looks_like_token = tok.len() >= 6
                || (tok.len() >= 4 && tok.iter().any(|c| c.is_ascii_digit() || matches!(c, b'_' | b'-' | b'.' | b'+' | b'/' | b'=')));
            if looks_like_token {
                out.push_str(&s[i..tok_start]);
                out.push_str("<secret>");
                i = j;
                continue;
            }
        }
        if word_start && b.len().saturating_sub(i) >= 6 && b[i..i + 6].eq_ignore_ascii_case(b"basic ") {
            let after_auth = s[..i].trim_end().to_ascii_lowercase().ends_with("authorization:");
            let mut tok_start = i + 6;
            while tok_start < b.len() && matches!(b[tok_start], b' ' | b'\t') {
                tok_start += 1;
            }
            if b[tok_start..].starts_with(b"<secret>") {
                out.push_str(&s[i..tok_start + 8]);
                i = tok_start + 8;
                continue;
            }
            let mut j = tok_start;
            while j < b.len() && (b[j].is_ascii_alphanumeric() || matches!(b[j], b'+' | b'/' | b'=' | b'-' | b'_')) {
                j += 1;
            }
            let tok = &b[tok_start..j];
            let looks_like_b64 = (after_auth && tok.len() >= 4)
                || (tok.len() >= 8 && (tok.ends_with(b"=") || tok.iter().any(|c| c.is_ascii_digit() || matches!(c, b'+' | b'/'))));
            if looks_like_b64 {
                out.push_str(&s[i..tok_start]);
                out.push_str("<secret>");
                i = j;
                continue;
            }
        }

        // 3. Prefixos conhecidos de API/OAuth/PAT
        if word_start {
            // github_pat_[0-9A-Za-z_]{20,}
            if b[i..].starts_with(b"github_pat_") {
                let mut j = i + 11;
                while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_') {
                    j += 1;
                }
                if j - (i + 11) >= 20 {
                    out.push_str("<secret>");
                    i = j;
                    continue;
                }
            }
            // gh[pousr]_[0-9A-Za-z]{20,}
            if b.len().saturating_sub(i) >= 24
                && b[i] == b'g'
                && b[i + 1] == b'h'
                && matches!(b[i + 2], b'p' | b'o' | b'u' | b's' | b'r')
                && b[i + 3] == b'_'
            {
                let mut j = i + 4;
                while j < b.len() && b[j].is_ascii_alphanumeric() {
                    j += 1;
                }
                if j - (i + 4) >= 20 {
                    out.push_str("<secret>");
                    i = j;
                    continue;
                }
            }
            // AIza[0-9A-Za-z_-]{20,}
            if b[i..].starts_with(b"AIza") {
                let mut j = i + 4;
                while j < b.len() && (b[j].is_ascii_alphanumeric() || matches!(b[j], b'_' | b'-')) {
                    j += 1;
                }
                if j - (i + 4) >= 20 {
                    out.push_str("<secret>");
                    i = j;
                    continue;
                }
            }
            // sk-[0-9A-Za-z_-]{16,}
            if b[i..].starts_with(b"sk-") {
                let mut j = i + 3;
                while j < b.len() && (b[j].is_ascii_alphanumeric() || matches!(b[j], b'_' | b'-')) {
                    j += 1;
                }
                if j - (i + 3) >= 16 {
                    out.push_str("<secret>");
                    i = j;
                    continue;
                }
            }
            // Telegram bot token: \d{8,11}:[A-Za-z0-9_-]{25,}
            if b[i].is_ascii_digit() {
                let mut d_end = i;
                while d_end < b.len() && b[d_end].is_ascii_digit() {
                    d_end += 1;
                }
                let d_len = d_end - i;
                if (8..=11).contains(&d_len) && b.get(d_end) == Some(&b':') {
                    let mut j = d_end + 1;
                    while j < b.len() && (b[j].is_ascii_alphanumeric() || matches!(b[j], b'_' | b'-')) {
                        j += 1;
                    }
                    if j - (d_end + 1) >= 25 {
                        out.push_str("<secret>");
                        i = j;
                        continue;
                    }
                }
            }
        }

        i = push_next_char(s, i, &mut out);
    }
    out
}

fn is_drive_start(b: &[u8], i: usize) -> bool {
    i + 2 < b.len()
        && b[i].is_ascii_alphabetic()
        && b[i + 1] == b':'
        && matches!(b[i + 2], b'\\' | b'/')
        && (i == 0 || !b[i - 1].is_ascii_alphanumeric())
}

fn is_unc_start(b: &[u8], i: usize) -> bool {
    i + 2 < b.len()
        && b[i] == b'\\'
        && b[i + 1] == b'\\'
        && (b[i + 2].is_ascii_alphanumeric() || matches!(b[i + 2], b'_' | b'-' | b'.' | b'?'))
        && (i == 0 || !b[i - 1].is_ascii_alphanumeric())
}

fn env_path_prefix_len(b: &[u8], i: usize) -> Option<usize> {
    const VARS: [&[u8]; 10] = [
        b"%USERPROFILE%",
        b"%LOCALAPPDATA%",
        b"%APPDATA%",
        b"%PROGRAMFILES(X86)%",
        b"%PROGRAMFILES%",
        b"%PROGRAMDATA%",
        b"%HOMEPATH%",
        b"%ONEDRIVE%",
        b"%TEMP%",
        b"%TMP%",
    ];
    if i > 0 && b[i - 1].is_ascii_alphanumeric() {
        return None;
    }
    let rest = &b[i..];
    for v in VARS {
        if rest.len() >= v.len() && rest[..v.len()].eq_ignore_ascii_case(v) {
            let next = rest.get(v.len()).copied();
            if matches!(next, Some(b'\\' | b'/' | b'"' | b'\'' | b' ' | b'\t' | b'\r' | b'\n') | None) {
                return Some(v.len());
            }
        }
    }
    None
}

fn is_http_url_at(b: &[u8], i: usize) -> bool {
    let rest = &b[i..];
    (rest.len() >= 7 && rest[..7].eq_ignore_ascii_case(b"http://"))
        || (rest.len() >= 8 && rest[..8].eq_ignore_ascii_case(b"https://"))
}

fn starts_known_win_folder_tail(prev_seg: &str, rest: &str) -> Option<usize> {
    let p = prev_seg.to_ascii_lowercase();
    let candidates: &[(&str, &str)] = &[
        ("program", "files (x86)"),
        ("program files", "(x86)"),
        ("program", "files"),
        ("common", "files"),
        ("meus", "documentos"),
        ("meus", "jogos"),
        ("my", "documents"),
        ("my", "games"),
        ("saved", "games"),
        ("jogos", "salvos"),
        ("start", "menu"),
        ("menu", "iniciar"),
        ("application", "data"),
        ("local", "settings"),
    ];
    for &(head, tail) in candidates {
        if p == head && rest.len() >= tail.len() && rest.as_bytes()[..tail.len()].eq_ignore_ascii_case(tail.as_bytes()) {
            let after = rest.as_bytes().get(tail.len()).copied();
            if matches!(after, None | Some(b'\\' | b'/' | b' ' | b'\t' | b'\r' | b'\n' | b'"' | b'\'' | b')' | b',' | b';')) {
                return Some(tail.len());
            }
        }
    }
    None
}

fn ends_with_file_ext(seg: &str) -> bool {
    let Some((_, ext)) = seg.rsplit_once('.') else {
        return false;
    };
    let eb = ext.as_bytes();
    (1..=6).contains(&eb.len())
        && eb.iter().all(u8::is_ascii_alphanumeric)
        && eb.iter().any(u8::is_ascii_alphabetic)
}

/// Verifica se o espaço em `b[space_idx]` está dentro de um caminho Windows sem aspas
/// (ex.: `Program Files\...`, `Ana Maria Silva Costa\...`, `My Tax Return.pdf`), sem invadir códigos de erro.
fn space_continues_path(s: &str, path_start: usize, space_idx: usize, sep: u8) -> bool {
    let b = s.as_bytes();
    let after = space_idx + 1;
    if after >= b.len() {
        return false;
    }
    // Se a próxima palavra já inicia outro caminho ou URL, não cruza.
    if is_drive_start(b, after) || is_unc_start(b, after) || env_path_prefix_len(b, after).is_some() || is_http_url_at(b, after) {
        return false;
    }
    // Verifica pastas conhecidas do Windows mesmo quando não há `\` depois (ex.: `C:\Program Files`).
    let seg_before = s[path_start..space_idx].rsplit(['\\', '/']).next().unwrap_or("");
    if starts_known_win_folder_tail(seg_before, &s[after..]).is_some() {
        return true;
    }
    let allow_ext_tail = !ends_with_file_ext(seg_before);
    // Lookahead limitado: procura `sep` (ou extensão de arquivo final `.<ext>`) em até 4 espaços / 64 bytes.
    let limit = (after + 64).min(b.len());
    let mut k = after;
    let mut spaces = 0usize;
    while k < limit {
        let ch = b[k];
        if ch == sep {
            return true;
        }
        if allow_ext_tail && ch == b'.' && k > after && b[k - 1] != b' ' {
            let mut e = k + 1;
            while e < b.len() && b[e].is_ascii_alphanumeric() && e - (k + 1) <= 6 {
                e += 1;
            }
            let ext_len = e - (k + 1);
            let has_alpha = b[k + 1..e].iter().any(u8::is_ascii_alphabetic);
            let boundary_after = e == b.len() || matches!(b[e], b' ' | b'\t' | b'\r' | b'\n' | b'"' | b'\'' | b')' | b']' | b',' | b';' | b'>' | b':');
            if (1..=6).contains(&ext_len) && has_alpha && boundary_after {
                return true;
            }
        }
        if matches!(ch, b'\r' | b'\n' | b'"' | b'\'' | b';' | b',' | b'=' | b'<' | b'>' | b'|' | b'*' | b'?') {
            return false;
        }
        if ch == b'(' && b.get(k + 1..k + 3) == Some(b"0x") {
            return false;
        }
        if ch == b' ' {
            spaces += 1;
            if spaces > 4 {
                return false;
            }
            if k + 1 < b.len()
                && (is_drive_start(b, k + 1)
                    || is_unc_start(b, k + 1)
                    || env_path_prefix_len(b, k + 1).is_some()
                    || is_http_url_at(b, k + 1))
            {
                return false;
            }
        }
        k += 1;
    }
    false
}

/// Substitui caminhos locais, UNC e variáveis de ambiente in-place por `<path>`, preservando o resto da linha.
fn scrub_paths(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < b.len() {
        // Preserva URLs http(s):// intactas (tokens em query string já foram limpos em `scrub_secrets`).
        if is_http_url_at(b, i) && (i == 0 || !b[i - 1].is_ascii_alphanumeric()) {
            let mut j = i;
            while j < b.len() && !matches!(b[j], b' ' | b'\t' | b'\r' | b'\n' | b'"' | b'\'' | b')' | b']' | b'>') {
                j = if b[j] < 0x80 { j + 1 } else { j + s[j..].chars().next().map_or(1, char::len_utf8) };
            }
            out.push_str(&s[i..j]);
            i = j;
            continue;
        }

        // Caminho entre aspas: `"C:\Meus Jogos\a.exe"` ou `'\\srv\share\a.txt'`
        if matches!(b[i], b'"' | b'\'') && i + 1 < b.len() {
            let q = b[i];
            let inner = i + 1;
            if is_drive_start(b, inner) || is_unc_start(b, inner) || env_path_prefix_len(b, inner).is_some() {
                if let Some(rel) = s[inner..].find(|c| c == q as char || c == '\r' || c == '\n') {
                    if b[inner + rel] == q {
                        out.push_str("<path>");
                        i = inner + rel + 1;
                        continue;
                    }
                }
            }
        }

        // Caminho sem aspas: estendido `\\?\...`/`\\.\...`, drive `C:\...`/`C:/...`, UNC `\\srv\...`, ou `%USERPROFILE%...`
        let path_head = if (i == 0 || !b[i - 1].is_ascii_alphanumeric())
            && (b[i..].starts_with(b"\\\\?\\") || b[i..].starts_with(b"\\\\.\\"))
        {
            Some((i + 4, b'\\'))
        } else if is_drive_start(b, i) {
            Some((i + 3, b[i + 2]))
        } else if is_unc_start(b, i) {
            Some((i + 2, b'\\'))
        } else if let Some(elen) = env_path_prefix_len(b, i) {
            let sep = match b.get(i + elen).copied() {
                Some(b'/') => b'/',
                _ => b'\\',
            };
            Some((i + elen, sep))
        } else {
            None
        };

        if let Some((mut j, sep)) = path_head {
            let mut open_parens = 0u32;
            while j < b.len() {
                let c = b[j];
                if c < 0x20 || matches!(c, b'"' | b'\'' | b';' | b',' | b'<' | b'>' | b'|' | b'*' | b'?' | b'=') {
                    break;
                }
                if c == b'(' {
                    open_parens += 1;
                    j += 1;
                } else if c == b')' {
                    if open_parens > 0 {
                        open_parens -= 1;
                        j += 1;
                    } else {
                        break;
                    }
                } else if c == b' ' {
                    if space_continues_path(s, i, j, sep) {
                        j += 1;
                    } else {
                        break;
                    }
                } else if c < 0x80 {
                    j += 1;
                } else {
                    j += s[j..].chars().next().map_or(1, char::len_utf8);
                }
            }
            // Devolve pontuação final de frase (`.`, `:`, `]`, `}`) que não faz parte do caminho.
            while j > i + 3 && matches!(b[j - 1], b'.' | b':' | b']' | b'}') {
                j -= 1;
            }
            out.push_str("<path>");
            i = j;
            continue;
        }

        i = push_next_char(s, i, &mut out);
    }
    out
}

fn is_email_local(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'%' | b'+' | b'-')
}

fn scrub_emails(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < b.len() {
        if is_email_local(b[i]) && b[i] != b'.' && (i == 0 || !is_email_local(b[i - 1])) {
            let mut j = i;
            while j < b.len() && is_email_local(b[j]) {
                j += 1;
            }
            if j > i && b[j - 1] != b'.' && b.get(j) == Some(&b'@') {
                let dom_start = j + 1;
                let mut k = dom_start;
                while k < b.len() && (b[k].is_ascii_alphanumeric() || matches!(b[k], b'.' | b'-')) {
                    k += 1;
                }
                while k > dom_start && b[k - 1] == b'.' {
                    k -= 1;
                }
                let dom = &s[dom_start..k];
                let labels: Vec<&str> = dom.split('.').collect();
                let valid_dom = labels.len() >= 2
                    && labels.iter().all(|l| !l.is_empty() && !l.starts_with('-') && !l.ends_with('-'))
                    && labels.last().is_some_and(|tld| tld.len() >= 2 && tld.bytes().all(|c| c.is_ascii_alphabetic()));
                let after_ok = k == b.len() || !(b[k].is_ascii_alphanumeric() || b[k] == b'_');
                if valid_dom && after_ok {
                    out.push_str("<email>");
                    i = k;
                    continue;
                }
            }
        }
        i = push_next_char(s, i, &mut out);
    }
    out
}

fn scrub_sids(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < b.len() {
        if (i == 0 || !b[i - 1].is_ascii_alphanumeric())
            && b.len().saturating_sub(i) >= 4
            && matches!(b[i], b'S' | b's')
            && b[i + 1] == b'-'
            && b[i + 2] == b'1'
            && b[i + 3] == b'-'
        {
            let mut j = i + 4;
            let first_start = j;
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            if j > first_start {
                let mut groups = 0usize;
                loop {
                    if b.get(j) != Some(&b'-') {
                        break;
                    }
                    let mut g = j + 1;
                    while g < b.len() && b[g].is_ascii_digit() {
                        g += 1;
                    }
                    if g == j + 1 {
                        break;
                    }
                    groups += 1;
                    j = g;
                }
                let after_ok = j == b.len() || !(b[j].is_ascii_alphanumeric() || b[j] == b'-');
                if groups >= 2 && after_ok {
                    out.push_str("<sid>");
                    i = j;
                    continue;
                }
            }
        }
        i = push_next_char(s, i, &mut out);
    }
    out
}

fn scrub_macs(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < b.len() {
        if i + 17 <= b.len() && (i == 0 || !b[i - 1].is_ascii_alphanumeric()) {
            let sep = b[i + 2];
            if matches!(sep, b':' | b'-') {
                let mut ok = true;
                for pair in 0..6 {
                    let p = i + pair * 3;
                    if !b[p].is_ascii_hexdigit() || !b[p + 1].is_ascii_hexdigit() {
                        ok = false;
                        break;
                    }
                    if pair < 5 && b[p + 2] != sep {
                        ok = false;
                        break;
                    }
                }
                let after_ok = i + 17 == b.len() || (!b[i + 17].is_ascii_alphanumeric() && b[i + 17] != sep);
                if ok && after_ok {
                    out.push_str("<mac>");
                    i += 17;
                    continue;
                }
            }
        }
        i = push_next_char(s, i, &mut out);
    }
    out
}

fn is_version_prefix(prefix: &str) -> bool {
    let trimmed = prefix.trim_end_matches(|c: char| matches!(c, ' ' | '\t' | ':' | '='));
    let word: String = trimmed
        .chars()
        .rev()
        .take_while(|c| c.is_alphabetic() || *c == '_')
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    matches!(
        word.to_lowercase().as_str(),
        "driver" | "versão" | "versao" | "version" | "build" | "v" | "ver" | "rev" | "release" | "prisma"
    )
}

fn parse_ipv4_at(b: &[u8], start: usize) -> Option<usize> {
    let mut j = start;
    for oct in 0..4 {
        let d0 = j;
        let mut val: u16 = 0;
        while j < b.len() && b[j].is_ascii_digit() && j - d0 < 3 {
            val = val * 10 + (b[j] - b'0') as u16;
            j += 1;
        }
        if j == d0 || val > 255 {
            return None;
        }
        if oct < 3 {
            if b.get(j) != Some(&b'.') {
                return None;
            }
            j += 1;
        }
    }
    if j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'.') {
        return None;
    }
    Some(j)
}

fn scrub_ipv4(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < b.len() {
        let prev_ok = i == 0 || (!b[i - 1].is_ascii_alphanumeric() && b[i - 1] != b'.');
        if prev_ok && b[i].is_ascii_digit() {
            if let Some(end) = parse_ipv4_at(b, i) {
                if is_version_prefix(&s[..i]) {
                    out.push_str(&s[i..end]);
                } else {
                    out.push_str("<ip>");
                }
                i = end;
                continue;
            }
        }
        i = push_next_char(s, i, &mut out);
    }
    out
}

fn parse_ipv6_at(b: &[u8], start: usize) -> Option<usize> {
    let mut end = start;
    let mut zone_pct: Option<usize> = None;
    while end < b.len() {
        let c = b[end];
        if zone_pct.is_some() {
            if c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-') {
                end += 1;
                continue;
            }
            break;
        }
        if c == b'%' {
            zone_pct = Some(end);
            end += 1;
        } else if c.is_ascii_hexdigit() || c == b':' || c == b'.' {
            end += 1;
        } else {
            break;
        }
    }
    if end < b.len() && (b[end].is_ascii_alphanumeric() || b[end] == b':') {
        return None;
    }
    let core_end = zone_pct.unwrap_or(end);
    if let Some(pct) = zone_pct {
        if end <= pct + 1 {
            return None;
        }
    }
    let core = std::str::from_utf8(&b[start..core_end]).ok()?;
    let colons = core.bytes().filter(|&c| c == b':').count();
    if colons < 2 {
        return None;
    }
    let valid_hex = |g: &str| (1..=4).contains(&g.len()) && g.bytes().all(|c| c.is_ascii_hexdigit());
    let valid_v4 = |g: &str| parse_ipv4_at(g.as_bytes(), 0) == Some(g.len());
    if let Some((left, right)) = core.split_once("::") {
        // Apenas um `::` permitido em IPv6 válido; rejeita palavras hex puras tipo `dead::beef`.
        if right.contains("::") {
            return None;
        }
        if !left.is_empty() && !right.is_empty() && !core.bytes().any(|c| c.is_ascii_digit()) {
            return None;
        }
        let mut groups = 0usize;
        if !left.is_empty() {
            for g in left.split(':') {
                if !valid_hex(g) {
                    return None;
                }
                groups += 1;
            }
        }
        if !right.is_empty() {
            let parts: Vec<&str> = right.split(':').collect();
            for (idx, g) in parts.iter().enumerate() {
                if idx + 1 == parts.len() && g.contains('.') {
                    if !valid_v4(g) {
                        return None;
                    }
                    groups += 2;
                } else if valid_hex(g) {
                    groups += 1;
                } else {
                    return None;
                }
            }
        }
        if groups > 7 {
            return None;
        }
        return Some(end);
    }
    // Sem `::`: exige exatamente 8 grupos hex (ou 6 hex + IPv4), nunca confundindo `HH:MM:SS`.
    let parts: Vec<&str> = core.split(':').collect();
    if parts.len() == 8 && parts.iter().all(|g| valid_hex(g)) {
        return Some(end);
    }
    if parts.len() == 7 && parts[..6].iter().all(|g| valid_hex(g)) && valid_v4(parts[6]) {
        return Some(end);
    }
    None
}

fn scrub_ipv6(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < b.len() {
        let prev_ok = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b':');
        if prev_ok && (b[i].is_ascii_hexdigit() || b[i] == b':') {
            if let Some(end) = parse_ipv6_at(b, i) {
                out.push_str("<ip>");
                i = end;
                continue;
            }
        }
        i = push_next_char(s, i, &mut out);
    }
    out
}

/// Tira segredos, caminhos, e-mails, SIDs, MACs, IPs, nome de usuário e nome do PC in-place.
pub fn scrub(line: &str) -> String {
    scrub_names(line, &[])
}

/// Como `scrub`, e troca também `names` (perfis e aparelhos que a pessoa nomeou) e o nome entre «»,
/// que vem de outro aparelho, preservando códigos de erro após caminhos.
pub fn scrub_names(line: &str, names: &[String]) -> String {
    let mut s = scrub_secrets(line);
    s = scrub_paths(&s);
    s = scrub_emails(&s);
    s = scrub_sids(&s);
    s = scrub_macs(&s);
    s = scrub_ipv6(&s);
    s = scrub_ipv4(&s);

    let env = [("USERNAME", "<user>"), ("COMPUTERNAME", "<pc>")].map(|(v, tag)| (std::env::var(v).unwrap_or_default(), tag));
    for (name, tag) in env.iter().map(|(n, t)| (n.as_str(), *t)).chain(names.iter().map(|n| (n.as_str(), "<name>"))) {
        let name = name.trim();
        // Nome curto só como palavra inteira: "Al" não come pedaço de "Alt".
        s = replace_any_case(&s, name, tag, name.chars().count() < 3);
    }
    let mut parts = s.split('«');
    let mut q = parts.next().unwrap_or_default().to_string();
    for p in parts {
        match p.split_once('»') {
            Some((_, rest)) => q += &format!("«<name>»{rest}"),
            None => q += &format!("«{p}"),
        }
    }
    q.chars().take(200).collect()
}

// --- CRC32, PNG e ZIP em Rust puro (sem arquivos temporários) ---

fn crc_table() -> &'static [u32; 256] {
    static T: OnceLock<[u32; 256]> = OnceLock::new();
    T.get_or_init(|| {
        let mut t = [0u32; 256];
        for i in 0..256 {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
            t[i] = c;
        }
        t
    })
}

fn crc32_update(mut c: u32, data: &[u8]) -> u32 {
    let t = crc_table();
    for &b in data {
        c = t[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8);
    }
    c
}

fn crc32(data: &[u8]) -> u32 {
    !crc32_update(!0u32, data)
}

fn write_png_chunk(out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) -> Result<(), String> {
    let len = u32::try_from(data.len())
        .ok()
        .filter(|&n| n <= 0x7FFF_FFFF)
        .ok_or_else(|| "Imagem grande demais".to_string())?;
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(tag);
    out.extend_from_slice(data);
    let crc = !crc32_update(crc32_update(!0u32, tag), data);
    out.extend_from_slice(&crc.to_be_bytes());
    Ok(())
}

fn encode_bgra_png(w: u32, h: u32, bgra: &[u8]) -> Result<Vec<u8>, String> {
    if w == 0 || h == 0 || w > 0x7FFF_FFFF || h > 0x7FFF_FFFF {
        return Err("Dimensões de imagem inválidas".into());
    }
    let row_bytes = (w as usize).checked_mul(4).ok_or_else(|| "Largura inválida".to_string())?;
    let expected = row_bytes.checked_mul(h as usize).ok_or_else(|| "Imagem grande demais".to_string())?;
    if bgra.len() < expected {
        return Err("Buffer de imagem incompleto".into());
    }
    let raw_len = (h as usize)
        .checked_mul(row_bytes + 1)
        .ok_or_else(|| "Imagem grande demais".to_string())?;
    let mut raw = Vec::with_capacity(raw_len);
    for y in 0..h as usize {
        raw.push(0u8);
        let row = &bgra[y * row_bytes..(y + 1) * row_bytes];
        for px in row.chunks_exact(4) {
            raw.push(px[2]); // R
            raw.push(px[1]); // G
            raw.push(px[0]); // B
            raw.push(px[3]); // A
        }
    }
    let compressed = miniz_oxide::deflate::compress_to_vec_zlib(&raw, 6);
    let mut out = Vec::with_capacity(compressed.len() + 64);
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&w.to_be_bytes());
    ihdr[4..8].copy_from_slice(&h.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = 6; // RGBA
    write_png_chunk(&mut out, b"IHDR", &ihdr)?;
    write_png_chunk(&mut out, b"IDAT", &compressed)?;
    write_png_chunk(&mut out, b"IEND", &[])?;
    Ok(out)
}

fn zip_write(entries: &[(&str, &[u8])]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for &(name, data) in entries {
        let crc = crc32(data);
        let deflated = miniz_oxide::deflate::compress_to_vec(data, 6);
        // Usa Store (0) quando Deflate não reduz (ex.: PNG já comprimido).
        let (method, payload): (u16, &[u8]) = if deflated.len() < data.len() {
            (8, &deflated)
        } else {
            (0, data)
        };
        let off = u32::try_from(out.len()).map_err(|_| "Pacote grande demais".to_string())?;
        let nlen = u16::try_from(name.len()).map_err(|_| "Nome grande demais".to_string())?;
        let clen = u32::try_from(payload.len()).map_err(|_| "Entrada grande demais".to_string())?;
        let ulen = u32::try_from(data.len()).map_err(|_| "Entrada grande demais".to_string())?;

        // Local file header (flag bit 11 = UTF-8; data DOS mínima válida 1980-01-01 = 0x0021)
        const DOS_TIME_DATE: u32 = 0x0021_0000;
        out.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0x0800u16.to_le_bytes());
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&DOS_TIME_DATE.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&clen.to_le_bytes());
        out.extend_from_slice(&ulen.to_le_bytes());
        out.extend_from_slice(&nlen.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(payload);

        // Central directory header
        central.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0x0800u16.to_le_bytes());
        central.extend_from_slice(&method.to_le_bytes());
        central.extend_from_slice(&DOS_TIME_DATE.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&clen.to_le_bytes());
        central.extend_from_slice(&ulen.to_le_bytes());
        central.extend_from_slice(&nlen.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&off.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let cd_off = u32::try_from(out.len()).map_err(|_| "Pacote grande demais".to_string())?;
    let cd_len = u32::try_from(central.len()).map_err(|_| "Diretório grande demais".to_string())?;
    let count = u16::try_from(entries.len()).map_err(|_| "Muitas entradas".to_string())?;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_len.to_le_bytes());
    out.extend_from_slice(&cd_off.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    Ok(out)
}

// --- Autoteste rápido só de leitura (< 50 ms) ---

#[derive(Clone, Debug)]
pub struct HealthCheck {
    pub ok: bool,
    pub passed: usize,
    pub total: usize,
    pub elapsed_ms: u32,
    pub items: Vec<(&'static str, bool, String)>,
}

impl HealthCheck {
    /// Resumo sanitizado de 1 linha para gravar no log de notas do relatório.
    pub fn summary_line(&self) -> String {
        let parts: Vec<String> = self
            .items
            .iter()
            .map(|(k, ok, d)| format!("{k}={}({d})", if *ok { "ok" } else { "warn" }))
            .collect();
        scrub(&format!("{}/{} {}ms {}", self.passed, self.total, self.elapsed_ms, parts.join(" ")))
    }
}

fn i18n_parity() -> (bool, usize, usize) {
    static CACHE: OnceLock<(bool, usize, usize)> = OnceLock::new();
    *CACHE.get_or_init(|| {
        let parse = |src: &'static str| -> (HashSet<&'static str>, bool) {
            let mut keys = HashSet::new();
            let mut holes_ok = true;
            for line in src.lines() {
                if let Some((pt, to)) = line.split_once('\t') {
                    keys.insert(pt);
                    if pt.matches('{').count() != to.matches('{').count() {
                        holes_ok = false;
                    }
                }
            }
            (keys, holes_ok)
        };
        let (en, en_ok) = parse(include_str!("../res/en.tsv"));
        let (es, es_ok) = parse(include_str!("../res/es.tsv"));
        let (_, ru_ok) = parse(include_str!("../res/ru.tsv"));
        let (_, zh_ok) = parse(include_str!("../res/zh.tsv"));
        let same = en.len() == es.len() && en.iter().all(|k| es.contains(k));
        (same && en_ok && es_ok && ru_ok && zh_ok, en.len(), es.len())
    })
}

fn free_space_mb(path: &Path) -> Option<u64> {
    let mut cur = path;
    while !cur.exists() {
        cur = cur.parent()?;
    }
    let h = HSTRING::from(cur.as_os_str());
    let mut avail = 0u64;
    unsafe { GetDiskFreeSpaceExW(&h, Some(&mut avail), None, None) }
        .ok()
        .map(|()| avail / (1024 * 1024))
}

/// Verificação rápida e 100% somente leitura (< 50 ms): config, espaço em disco, i18n, DXGI e dumps.
pub fn quick_health_check() -> HealthCheck {
    let started = Instant::now();
    let mut items = Vec::with_capacity(5);

    // 1. Leitura de config.ini
    let cfg_path = crate::config::config_path();
    let (cfg_ok, cfg_msg) = match std::fs::read_to_string(&cfg_path) {
        Ok(_) => (true, "readable".to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (true, "default".to_string()),
        Err(_) => (false, "unreadable".to_string()),
    };
    items.push(("config", cfg_ok, cfg_msg));

    // 2. Espaço livre no volume de data_dir
    let (disk_ok, disk_msg) = match free_space_mb(&crate::config::data_dir()) {
        Some(mb) => (mb >= 256, format!("{mb}MB")),
        None => (false, "unknown".to_string()),
    };
    items.push(("disk", disk_ok, disk_msg));

    // 3. Paridade das tabelas de tradução
    let (i18n_ok, en_n, es_n) = i18n_parity();
    items.push(("i18n", i18n_ok, format!("en={en_n}/es={es_n}")));

    // 4. Adaptador DXGI principal
    let (dxgi_ok, dxgi_msg) = unsafe {
        match CreateDXGIFactory1::<IDXGIFactory1>()
            .and_then(|f| f.EnumAdapters1(0))
            .and_then(|a| a.GetDesc1())
        {
            Ok(desc) => {
                let end = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
                let name = String::from_utf16_lossy(&desc.Description[..end]);
                (true, scrub(name.trim()))
            }
            Err(_) => (false, "no-adapter".to_string()),
        }
    };
    items.push(("dxgi", dxgi_ok, dxgi_msg));

    // 5. Status de crash dump recente
    let (crash_ok, crash_msg) = match crate::crash::last() {
        Some(c) => (false, scrub(&c)),
        None => (true, "clean".to_string()),
    };
    items.push(("crash", crash_ok, crash_msg));

    let passed = items.iter().filter(|(_, ok, _)| *ok).count();
    let total = items.len();
    let elapsed_ms = started.elapsed().as_millis().min(u32::MAX as u128) as u32;
    HealthCheck { ok: passed == total, passed, total, elapsed_ms, items }
}

/// Nome e driver da primeira placa, que é a que desenha a tela principal.
fn gpu() -> Option<String> {
    unsafe {
        let f: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let a = f.EnumAdapters1(0).ok()?;
        let name = a.GetDesc1().ok()?.Description;
        let end = name.iter().position(|c| *c == 0).unwrap_or(name.len());
        let v = a.CheckInterfaceSupport(&IDXGIDevice::IID).ok()?;
        Some(format!("{} driver {}.{}.{}.{}", String::from_utf16_lossy(&name[..end]), v >> 48 & 0xffff, v >> 32 & 0xffff, v >> 16 & 0xffff, v & 0xffff))
    }
}

/// O que ajuda a repetir o bug: versões e aparelhos, sem nada que identifique a pessoa.
pub fn machine(snap: &Snapshot, scale: f32) -> String {
    let k = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion";
    let build: u32 = reg::text(Hive::Machine, k, "CurrentBuildNumber").and_then(|s| s.parse().ok()).unwrap_or(0);
    let release = reg::text(Hive::Machine, k, "DisplayVersion").unwrap_or_default();
    let cpu = reg::text(Hive::Machine, "HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0", "ProcessorNameString").unwrap_or_default();
    let (w, h, screens) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN), GetSystemMetrics(SM_CMONITORS)) };
    let hz = crate::app::native_fps(capture::cursor_monitor());
    let hdr = match crate::sys::hdr::hdr_output() {
        Some((_, _, true)) => "on",
        Some(_) => "off",
        None => "no",
    };
    let mut out = format!(
        "Prisma {} ({})\nWindows {} {release} build {build}\nCPU: {}\nGPU: {}\nRAM: {} GB\nScreen: {w}x{h} {hz:.0} Hz, HDR {hdr}, scale {:.0}%, {screens} monitor(s)\nAdmin: {}\nLanguage: {}\n",
        update::current(),
        if cfg!(debug_assertions) { "debug" } else { "release" },
        if build >= 22000 { 11 } else { 10 },
        cpu.trim(),
        gpu().unwrap_or_else(|| snap.gpu_name.clone()),
        (snap.ram_total as f64 / (1u64 << 30) as f64).round(),
        scale * 100.0,
        if crate::startup::is_elevated() { "yes" } else { "no" },
        match crate::i18n::lang() {
            crate::i18n::PT => "pt",
            crate::i18n::EN => "en",
            crate::i18n::ES => "es",
            crate::i18n::RU => "ru",
            crate::i18n::ZH => "zh",
            _ => "en",
        },
    );
    out = out.lines().map(scrub).collect::<Vec<_>>().join("\n");
    out.push('\n');
    out
}

/// Só linhas do registro de ações que dizem algo do Prisma, nunca nomes de arquivos ou programas.
const SAFE_LINES: [&str; 10] = ["erro interno", "o Prisma tinha caído", "plano ", "aplicou ajustes", "desfez ajustes", "desligou a hibernação", "ligou a hibernação", "resetou", "refez", "medidor:"];

/// `names`: perfis e aparelhos que a pessoa nomeou, trocados por <name>.
pub fn recent_log(names: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(c) = crate::crash::last() {
        out.push(scrub_names(&format!("Last crash: {c}"), names));
    }
    let file = std::fs::read_to_string(crate::config::data_dir().join("acoes.log")).unwrap_or_default();
    let mut kept: Vec<String> = file
        .lines()
        .filter(|l| l.split_once(' ').and_then(|r| r.1.split_once(' ')).is_some_and(|r| SAFE_LINES.iter().any(|s| r.1.starts_with(s))))
        .map(|l| scrub_names(l, names))
        .collect();
    let from = kept.len().saturating_sub(10);
    out.extend(kept.drain(from..));
    if let Ok(n) = NOTES.lock() {
        out.extend(n.iter().map(|l| scrub_names(l, names)));
    }
    out
}

pub fn open_url(url: &str) -> bool {
    #[cfg(debug_assertions)]
    if let Ok(path) = std::env::var("PRISMA_URL_OUT") {
        return std::fs::write(path, url).is_ok();
    }
    unsafe { ShellExecuteW(None, w!("open"), &HSTRING::from(url), None, None, SW_SHOWNORMAL).0 as isize > 32 }
}

fn json(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' | '\t' => out.push(' '),
            c if (c as u32) < 32 => {}
            c => out.push(c),
        }
    }
    out
}

fn number(text: &str, key: &str) -> Option<u64> {
    let at = text.find(&format!("\"{key}\":"))? + key.len() + 3;
    text[at..].chars().take_while(char::is_ascii_digit).collect::<String>().parse().ok()
}

const FORM: &str = "Accept: application/json\r\nContent-Type: application/x-www-form-urlencoded\r\n";

/// Pede a licença da pessoa, cria a página e joga a licença fora. Nada fica guardado.
fn send_direct(state: &Mutex<Direct>, stop: &AtomicBool, title: &str, body: &str) -> Result<String, String> {
    let set = |d: Direct| *state.lock().unwrap() = d;
    let failed = || tr("Não consegui falar com o GitHub.").into_owned();
    let (_, reply) = update::post("https://github.com/login/device/code", FORM, &format!("client_id={CLIENT_ID}")).map_err(|_| failed())?;
    let (Some(device), Some(code), Some(page)) = (update::json_text(&reply, "device_code"), update::json_text(&reply, "user_code"), update::json_text(&reply, "verification_uri")) else {
        return Err(failed());
    };
    let mut wait = number(&reply, "interval").unwrap_or(5);
    let end = Instant::now() + Duration::from_secs(number(&reply, "expires_in").unwrap_or(900));
    set(Direct::Code(code));
    open_url(&page);
    let ask = format!("client_id={CLIENT_ID}&device_code={device}&grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Adevice_code");
    let token = loop {
        for _ in 0..wait * 4 {
            if stop.load(Ordering::Relaxed) {
                return Err(String::new());
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        if Instant::now() > end {
            return Err(tr("O código expirou. Tente de novo.").into_owned());
        }
        let Ok((_, reply)) = update::post("https://github.com/login/oauth/access_token", FORM, &ask) else { continue };
        if let Some(t) = update::json_text(&reply, "access_token") {
            break t;
        }
        match update::json_text(&reply, "error").as_deref() {
            Some("authorization_pending") => {}
            Some("slow_down") => wait += 5,
            _ => return Err(tr("O GitHub recusou a autorização.").into_owned()),
        }
    };
    set(Direct::Sending);
    let head = format!("Accept: application/vnd.github+json\r\nContent-Type: application/json\r\nAuthorization: Bearer {token}\r\nX-GitHub-Api-Version: 2022-11-28\r\n");
    let data = format!("{{\"title\":\"{}\",\"body\":\"{}\"}}", json(title), json(body));
    let (status, reply) = update::post(&format!("https://api.github.com/repos/{REPO}/issues"), &head, &data).map_err(|_| failed())?;
    match update::json_text(&reply, "html_url") {
        Some(url) if status == 201 => Ok(url),
        _ => Err(format!("{} (HTTP {status})", failed())),
    }
}

pub fn start_direct(form: &Form, hub: isize, done: u32) {
    let Some(r) = &form.ready else { return };
    let (title, body) = (r.title.clone(), r.full.clone());
    let (state, stop) = (form.direct.clone(), form.stop.clone());
    stop.store(false, Ordering::Relaxed);
    *state.lock().unwrap() = Direct::Asking;
    std::thread::spawn(move || {
        let end = match send_direct(&state, &stop, &title, &body) {
            Ok(url) => {
                open_url(&url);
                Direct::Done
            }
            Err(e) if e.is_empty() => Direct::Idle,
            Err(e) => Direct::Failed(e),
        };
        *state.lock().unwrap() = end;
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(Some(HWND(hub as *mut _)), done, WPARAM(0), LPARAM(0));
        }
    });
}

#[cfg(debug_assertions)]
pub fn self_test(path: &str, snap: &Snapshot) {
    let user = std::env::var("USERNAME").unwrap_or_default();
    let mut out = String::new();
    for l in [format!("C:\\Users\\{user}\\Desktop\\x.txt falhou"), format!("oi {} tudo", user.to_uppercase()), "https://github.com/a/b ok".into(), "\\\\servidor\\pasta".into(), "12:34:56 normal".into()] {
        out.push_str(&format!("{}\n", scrub(&l)));
    }
    out.push_str(&format!("api sem licença: {:?}\n", update::post("https://api.github.com/repos/maliquem/Prisma/issues", "Accept: application/json\r\nContent-Type: application/json\r\n", "{\"title\":\"x\"}").map(|r| (r.0, r.1.chars().take(60).collect::<String>()))));
    out.push_str(&format!("código com id falso: {:?}\n", update::post("https://github.com/login/device/code", FORM, "client_id=Iv1.0000000000000000").map(|r| (r.0, r.1))));
    out.push_str(&format!("json: {}\n", json("a\"b\\c\nd")));
    out.push_str(&format!("{}\n---\n{:?}\n---\n", machine(snap, 2.0), recent_log(&[])));
    note("toast de teste");
    for (name, text) in [("curto", "O medidor sumiu"), ("longo", &"ação ".repeat(600)[..])] {
        for extras in [true, false] {
            let mut f = Form { draft: text.to_string(), extras, ..Form::default() };
            f.prepare("Medidor", &machine(snap, 2.0), &vec!["12:00:00 linha de registro".to_string(); 200]);
            let r = f.ready.unwrap();
            out.push_str(&format!("{name} extras={extras}: titulo {} url {} short {} full {}\n", r.title.len(), r.url.len(), r.short, r.full.len()));
        }
    }
    let _ = std::fs::write(path, out);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_short_words() {
        let names = vec!["Al".to_string(), "Perfil da Ana".to_string()];
        assert_eq!(scrub_names("Ctrl + Alt: al conectou", &names), "Ctrl + Alt: <name> conectou");
        assert_eq!(scrub_names("perfil da ana importado", &names), "<name> importado");
        assert_eq!(scrub_names("«PC-SALA» está pedindo", &names), "«<name>» está pedindo");
        assert_eq!(replace_any_case("İx MARIA", "maria", "<user>", false), "İx <user>");
    }

    #[test]
    fn url_limit_counts_login_wrap() {
        // 4000 caracteres de "%C3" viram ~6700 dentro do return_to: já não cabem.
        assert!(too_long(&"%C3".repeat(1334)));
        assert!(!too_long(&"%C3".repeat(1000)));
    }

    #[test]
    fn encoded_return_to_len_matches_actual_double_encoding() {
        let cases = [
            ("", ""),
            ("Simple title", "Simple body-with_unreserved.chars~123"),
            ("[Grave] Medidor: ação çãé 日本語 %20 & ? =", "linha 1\nlinha 2: C:\\x\\y\n🚀 fim!"),
            ("Título com espaços e barras / \\", &"ação ç ".repeat(120)),
        ];
        for (title, body) in cases {
            let address = format!("https://github.com/{REPO}/issues/new?title={}&body={}", encode(title), encode(body));
            let expected = "https://github.com/login?return_to=".len() + encode(&address).len();
            assert_eq!(encoded_return_to_len(title, body), expected, "mismatch for title={title:?}");
        }
    }

    #[test]
    fn prepare_binary_search_matches_linear_trimming() {
        let pc = "Prisma 3.1.2\nGPU: RTX 4070 driver 32.0.15.85\n";
        let log: Vec<String> = (0..180).map(|i| format!("12:00:{:02} ação número {i} com detalhe extra", i % 60)).collect();
        for (draft, extras) in [
            ("Curto", true),
            ("Curto", false),
            (&"ação ".repeat(220), true),
            (&"ação ".repeat(900), true),
            (&"ação ".repeat(900), false),
        ] {
            let mut f = Form { draft: draft.to_string(), extras, ..Form::default() };
            f.prepare("Medidor", pc, &log);
            let r = f.ready.as_ref().expect("ready");

            // Referência linear original
            let title = f.title("Medidor");
            let addr = |b: &str| format!("https://github.com/{REPO}/issues/new?title={}&body={}", encode(&title), encode(b));
            let info = |n: usize| extras.then_some((pc, &log[n.min(log.len())..]));
            let mut expected_url = addr(&f.body("Medidor", info(0), false));
            let mut expected_short = false;
            let mut skip = 0;
            while too_long(&expected_url) && extras && skip < log.len() {
                skip += 1;
                expected_url = addr(&f.body("Medidor", info(skip), false));
            }
            if too_long(&expected_url) {
                expected_url = addr(&f.body("Medidor", None, false));
            }
            if too_long(&expected_url) {
                expected_url = addr(&f.body("Medidor", None, true));
                expected_short = true;
            }
            assert_eq!(r.short, expected_short, "short mismatch for extras={extras}");
            assert_eq!(r.url, expected_url, "url mismatch for extras={extras}");
            assert!(!too_long(&r.url));
        }
    }

    #[test]
    fn scrub_paths_preserves_error_codes_and_urls() {
        assert_eq!(scrub("C:\\Users\\Ana\\x.txt falhou (0x80070005)"), "<path> falhou (0x80070005)");
        assert_eq!(scrub("\"C:\\Meus Jogos\\a.exe\" erro 5"), "<path> erro 5");
        assert_eq!(scrub("C:\\Program Files (x86)\\Steam\\steam.exe erro 2"), "<path> erro 2");
        assert_eq!(scrub("C:/Users/Ana/doc.txt erro 5"), "<path> erro 5");
        assert_eq!(scrub("\\\\servidor\\pasta\\x.bin falhou"), "<path> falhou");
        assert_eq!(scrub("\\\\?\\C:\\Users\\Ana\\a.txt falhou (0x80070005)"), "<path> falhou (0x80070005)");
        assert_eq!(scrub("\\\\?\\UNC\\server\\share\\secret.txt erro 5"), "<path> erro 5");
        assert_eq!(scrub("%USERPROFILE%\\AppData\\Local\\Prisma\\a.ini erro 3"), "<path> erro 3");
        assert_eq!(scrub("copiar C:\\a.txt para D:\\b.txt falhou"), "copiar <path> para <path> falhou");
        assert_eq!(scrub("https://github.com/maliquem/Prisma/issues ok"), "https://github.com/maliquem/Prisma/issues ok");
    }

    #[test]
    fn scrub_is_idempotent_across_second_pass() {
        let samples = [
            "https://api.example.com/v1?access_token=abc123XYZ&mode=1",
            "Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.abc.def",
            "C:\\Users\\Ana\\x.txt falhou (0x80070005)",
            "\\\\?\\UNC\\server\\share\\secret.txt erro 5",
            "NVIDIA GeForce RTX 4070 driver 32.0.15.85",
            "conectado a 192.168.1.42:8080 email a@b.com sid S-1-5-21-1-2-3 mac AA:BB:CC:DD:EE:FF",
        ];
        for s in samples {
            let once = scrub(s);
            let twice = scrub(&once);
            assert_eq!(twice, once, "não idempotente para {s:?}");
        }
    }

    #[test]
    fn scrub_secrets_emails_sids_macs_and_ips_with_driver_guard() {
        // Guarda crítica de versão de driver/software
        assert_eq!(scrub("NVIDIA GeForce RTX 4070 driver 32.0.15.85"), "NVIDIA GeForce RTX 4070 driver 32.0.15.85");
        assert_eq!(scrub("NVIDIA GeForce RTX 4070 driver 32.0.15.6094"), "NVIDIA GeForce RTX 4070 driver 32.0.15.6094");
        assert_eq!(scrub("versão 10.0.1.2 version 1.2.3.4 build 10.0.226.1 v1.2.3.4"), "versão 10.0.1.2 version 1.2.3.4 build 10.0.226.1 v1.2.3.4");
        assert_eq!(scrub("conectado a 192.168.1.42:8080"), "conectado a <ip>:8080");

        // Segredos & tokens
        assert_eq!(scrub("Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.abc.def"), "Authorization: Bearer <secret>");
        assert_eq!(scrub("google AIzaSyD1234567890abcdefghij1234567890 ok"), "google <secret> ok");
        assert_eq!(scrub("openai sk-proj1234567890abcdefgh ok"), "openai <secret> ok");
        assert_eq!(scrub("gh ghp_1234567890abcdefghij1234567890 ok"), "gh <secret> ok");
        assert_eq!(scrub("pat github_pat_1234567890_abcdefghij12345 ok"), "pat <secret> ok");
        assert_eq!(scrub("tg 123456789:ABCDEFGHIJKLMNOPQRSTUVWXYZ12345 ok"), "tg <secret> ok");
        assert_eq!(
            scrub("https://api.example.com/v1?access_token=abc123XYZ&mode=1"),
            "https://api.example.com/v1?access_token=<secret>&mode=1"
        );

        // E-mail, SID, MAC e preservação de timestamps
        assert_eq!(scrub("contato ana.silva+bug@exemplo.com.br erro"), "contato <email> erro");
        assert_eq!(scrub("sid S-1-5-21-3623811015-3361044348-30300820-1013 ok"), "sid <sid> ok");
        assert_eq!(scrub("mac AA:BB:CC:DD:EE:FF e 11-22-33-44-55-66"), "mac <mac> e <mac>");
        assert_eq!(scrub("12:34:56 normal"), "12:34:56 normal");
    }

    #[test]
    fn box_filter_downsample_averages_and_handles_edge_sizes() {
        // 0x0 ou buffer curto não entra em pânico
        assert_eq!(downsample_box_bgra(0, 10, &[], 512), (0, 0, Vec::new()));
        assert_eq!(downsample_box_bgra(10, 10, &[0u8; 4], 512), (0, 0, Vec::new()));

        // Imagem 1024x2 alternando preto (0) e branco (255) -> média 128 por célula 2x1 ao reduzir para 512x1
        let mut img = vec![0u8; 1024 * 2 * 4];
        for y in 0..2 {
            for x in 0..1024 {
                let v = if (x + y) % 2 == 0 { 0u8 } else { 255u8 };
                let o = (y * 1024 + x) * 4;
                img[o..o + 4].copy_from_slice(&[v, v, v, 255]);
            }
        }
        let (tw, th, px) = downsample_box_bgra(1024, 2, &img, 512);
        assert_eq!((tw, th), (512, 1));
        assert_eq!(px.len(), 512 * 4);
        assert_eq!(&px[0..4], &[128, 128, 128, 255]);
    }

    #[test]
    fn photo_redaction_is_non_destructive_and_syncs_bgra() {
        let (w, h) = (32u32, 32u32);
        let mut bgra = vec![0u8; (w * h * 4) as usize];
        for y in 0..h as usize {
            for x in 0..w as usize {
                let o = (y * w as usize + x) * 4;
                bgra[o] = (x * 7) as u8;
                bgra[o + 1] = (y * 7) as u8;
                bgra[o + 2] = ((x + y) * 3) as u8;
                bgra[o + 3] = 255;
            }
        }
        let orig = bgra.clone();
        let mut p = Photo::new(w, h, bgra);
        assert_eq!(p.rev, 0);
        assert!(p.add_redaction([0, 0, 16, 16]));
        assert_eq!(p.rev, 1);
        assert_eq!(p.redaction_count(), 1);
        // Região censurada mudou e virou uniforme no bloco 12x12; região fora ficou intacta
        assert_ne!(p.bgra[0..4], orig[0..4]);
        let outside = (24 * w as usize + 24) * 4;
        assert_eq!(p.bgra[outside..outside + 4], orig[outside..outside + 4]);
        // Desfazer restaura byte-a-byte o original
        assert!(p.undo_redaction());
        assert_eq!(p.rev, 2);
        assert_eq!(p.redaction_count(), 0);
        assert_eq!(p.bgra, orig);
    }

    #[test]
    fn draft_persistence_and_debounce_work_with_temp_file() {
        let dir = std::env::temp_dir().join(format!("prisma_draft_test_{}", std::process::id()));
        let path = dir.join("report_draft.json");
        remove_draft_at(&path);

        let mut f = Form::default();
        f.area = 2;
        f.level = 2;
        f.extras = false;
        f.draft = "Botão travou ao abrir".to_string();
        let t0 = Instant::now();
        f.tick_draft_save_at(path.clone(), t0, false);
        assert!(!path.exists(), "não deve gravar imediatamente ao digitar");
        f.tick_draft_save_at(path.clone(), t0 + Duration::from_millis(500), false);
        assert!(!path.exists(), "não deve gravar antes de 1,5 s");
        f.tick_draft_save_at(path.clone(), t0 + Duration::from_millis(1600), false);
        assert!(path.exists(), "deve gravar após 1,5 s");

        let mut f2 = Form::default();
        f2.restore_draft_from_path(&path, 10);
        assert_eq!(f2.area, 2);
        assert_eq!(f2.level, 2);
        assert!(!f2.extras);
        assert_eq!(f2.draft, "Botão travou ao abrir");

        // Reset preserva `area` e alinha `saved_sig` sem re-agendar gravação espúria.
        f2.reset();
        assert_eq!(f2.area, 2);
        let st = f2.draft_sync.lock().unwrap();
        assert_eq!(st.saved_sig.0, 2);
        assert_eq!(st.edit_sig, st.saved_sig);
        drop(st);

        // Worker de debounce grava sozinho após o prazo sem depender de novos repaints,
        // e `reset()` cancela qualquer worker pendente sem ressuscitar o arquivo.
        remove_draft_at(&path);
        let mut f3 = Form::default();
        f3.draft = "rascunho cancelado".to_string();
        f3.tick_draft_save_at(path.clone(), Instant::now(), true);
        f3.reset();
        std::thread::sleep(Duration::from_millis(80));
        assert!(!path.exists(), "reset deve cancelar worker pendente");

        remove_draft_at(&path);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn diagnostic_zip_contains_sanitized_markdown_system_and_redacted_png() {
        let mut f = Form::default();
        f.draft = "Erro ao abrir janela".to_string();
        let mut p = Photo::new(8, 8, vec![40u8; 8 * 8 * 4]);
        p.add_redaction([0, 0, 8, 8]);
        f.photo = Some(p);

        let pc = "GPU: NVIDIA RTX 4070 driver 32.0.15.85\nPath: C:\\Users\\Ana\\secret.txt erro 5\n";
        let log = vec!["12:00:00 token AIzaSyD1234567890abcdefghij1234567890 ok".to_string()];
        let zip = f.build_diagnostic_zip("Medidor", pc, &log).expect("zip");

        assert!(zip.starts_with(b"PK\x03\x04"));
        // Decodifica todas as entradas locais do ZIP, valida CRC32 e confere conteúdo descomprimido.
        let mut off = 0usize;
        let mut files: std::collections::HashMap<String, Vec<u8>> = std::collections::HashMap::new();
        while off + 30 <= zip.len() && &zip[off..off + 4] == b"PK\x03\x04" {
            let method = u16::from_le_bytes([zip[off + 8], zip[off + 9]]);
            let crc_decl = u32::from_le_bytes(zip[off + 14..off + 18].try_into().unwrap());
            let clen = u32::from_le_bytes(zip[off + 18..off + 22].try_into().unwrap()) as usize;
            let ulen = u32::from_le_bytes(zip[off + 22..off + 26].try_into().unwrap()) as usize;
            let nlen = u16::from_le_bytes([zip[off + 26], zip[off + 27]]) as usize;
            let xlen = u16::from_le_bytes([zip[off + 28], zip[off + 29]]) as usize;
            let name = std::str::from_utf8(&zip[off + 30..off + 30 + nlen]).unwrap().to_string();
            let data_start = off + 30 + nlen + xlen;
            let payload = &zip[data_start..data_start + clen];
            let raw = match method {
                0 => payload.to_vec(),
                8 => miniz_oxide::inflate::decompress_to_vec(payload).expect("inflate"),
                m => panic!("método ZIP inesperado: {m}"),
            };
            assert_eq!(raw.len(), ulen, "tamanho descomprimido de {name}");
            assert_eq!(crc32(&raw), crc_decl, "CRC32 de {name}");
            files.insert(name, raw);
            off = data_start + clen;
        }

        assert_eq!(files.len(), 3);
        let md = String::from_utf8(files.remove("relatorio.md").expect("relatorio.md")).unwrap();
        assert!(md.contains("Erro ao abrir janela"));
        assert!(md.contains("driver 32.0.15.85"));
        assert!(md.contains("<path> erro 5"));
        assert!(md.contains("<secret>"));
        assert!(!md.contains("AIzaSyD1234567890"));
        assert!(!md.contains("secret.txt"));

        let sys = String::from_utf8(files.remove("sistema.txt").expect("sistema.txt")).unwrap();
        assert!(sys.contains("driver 32.0.15.85"));
        assert!(sys.contains("<path> erro 5"));
        assert!(sys.contains("<secret>"));
        assert!(!sys.contains("AIzaSyD1234567890"));
        assert!(!sys.contains("secret.txt"));

        let png = files.remove("foto.png").expect("foto.png");
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(png.windows(4).any(|w| w == b"IHDR"));
        assert!(png.windows(4).any(|w| w == b"IDAT"));
        assert!(png.windows(4).any(|w| w == b"IEND"));
    }

    #[test]
    fn diagnostic_zip_respects_extras_false_and_empty_log_fence() {
        // extras=false não deve incluir sistema.txt no .zip.
        let zip_no_extras = build_diagnostic_zip_parts("Medidor", 1, false, "Bug sem extras", "GPU: RTX", &["log".into()], None).unwrap();
        assert!(!zip_no_extras.windows("sistema.txt".len()).any(|w| w == b"sistema.txt"));

        // extras=true com log vazio deve manter a crase de fechamento ``` na própria linha.
        let zip_empty_log = build_diagnostic_zip_parts("Medidor", 1, true, "Bug com log vazio", "Language: pt", &[], None).unwrap();
        let mut off = 0usize;
        let mut md = String::new();
        while off + 30 <= zip_empty_log.len() && &zip_empty_log[off..off + 4] == b"PK\x03\x04" {
            let method = u16::from_le_bytes([zip_empty_log[off + 8], zip_empty_log[off + 9]]);
            let clen = u32::from_le_bytes(zip_empty_log[off + 18..off + 22].try_into().unwrap()) as usize;
            let nlen = u16::from_le_bytes([zip_empty_log[off + 26], zip_empty_log[off + 27]]) as usize;
            let xlen = u16::from_le_bytes([zip_empty_log[off + 28], zip_empty_log[off + 29]]) as usize;
            let name = std::str::from_utf8(&zip_empty_log[off + 30..off + 30 + nlen]).unwrap();
            let ds = off + 30 + nlen + xlen;
            if name == "relatorio.md" {
                let raw = if method == 8 {
                    miniz_oxide::inflate::decompress_to_vec(&zip_empty_log[ds..ds + clen]).unwrap()
                } else {
                    zip_empty_log[ds..ds + clen].to_vec()
                };
                md = String::from_utf8(raw).unwrap();
            }
            off = ds + clen;
        }
        assert!(md.contains("Language: pt\n```\n"), "fence colado no pc: {md}");
    }

    #[test]
    fn scrub_hardened_ipv6_url_creds_fragments_and_spaced_paths() {
        assert_eq!(scrub("12:34:56 peer [2804:14c::9]:5000 ok"), "12:34:56 peer [<ip>]:5000 ok");
        assert_eq!(scrub("link fe80::1ff:fe23:4567:890a%12 up"), "link <ip> up");
        assert_eq!(scrub("full 2001:0db8:85a3:0000:0000:8a2e:0370:7334"), "full <ip>");
        assert_eq!(scrub("https://alice:s3cr3t@127.0.0.1:8080/cb#access_token=abc123&refresh_token=xyz9"), "https://<secret>@<ip>:8080/cb#access_token=<secret>&refresh_token=<secret>");
        assert_eq!(scrub("Authorization: Basic dXNlcjpwYXNz ok"), "Authorization: Basic <secret> ok");
        assert_eq!(scrub(r"C:\Users\Ana\My Tax Return.pdf erro 5"), "<path> erro 5");
        assert_eq!(scrub(r"C:\Users\Ana Maria Silva Costa\secret.txt erro 5"), "<path> erro 5");
        assert_eq!(scrub(r"C:\Users\Ana\app.exe failed to open other.log"), "<path> failed to open other.log");
    }
}

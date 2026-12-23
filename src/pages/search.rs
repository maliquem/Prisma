//! Pesquisar: acha arquivos e pastas pelo nome em todos os discos, enquanto você digita. A mesma
//! pesquisa abre numa janelinha pelo atalho, por cima de qualquer programa. Junto vêm programas
//! instalados, perguntas na internet ou a uma IA e comandos do PowerShell e do CMD depois de `>`.

use std::cell::RefCell;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use super::*;
use crate::sys::catalog::StartApp;
use crate::sys::cmds::{self, Kind, Sug};
use crate::sys::index::{self, Item, Searcher, Sort};
use crate::sys::quick::{self, ENGINES};

pub const SEARCH: &str = "find-q";
pub const POP_SEARCH: &str = "pop-q";
const ROW: f32 = 34.0;
const MENU: &str = "find-menu";

/// Janelinha do atalho: largura, altura da caixa, de cada linha e do rodapé.
pub const POP_W: f32 = 720.0;
pub const POP_TOP: f32 = 64.0;
pub const POP_ROW: f32 = 50.0;
pub const POP_FOOT: f32 = 36.0;
pub const POP_ROWS: usize = 8;

/// Fora de pergunta, a internet e as IAs vêm depois destes arquivos.
const POST_AT: usize = 5;

const ICON_GLOBE: Icon = &[
    &[(20., 12.), (18.9, 16.), (16., 18.9), (12., 20.), (8., 18.9), (5.1, 16.), (4., 12.), (5.1, 8.), (8., 5.1), (12., 4.), (16., 5.1), (18.9, 8.), (20., 12.)],
    &[(15.5, 12.), (15., 16.), (13.8, 18.9), (12., 20.), (10.2, 18.9), (9., 16.), (8.5, 12.), (9., 8.), (10.2, 5.1), (12., 4.), (13.8, 5.1), (15., 8.), (15.5, 12.)],
    &[(4., 12.), (20., 12.)],
];
const ICON_SPARK: Icon = &[&[(12., 3.), (13.8, 10.2), (21., 12.), (13.8, 13.8), (12., 21.), (10.2, 13.8), (3., 12.), (10.2, 10.2), (12., 3.)]];
const ICON_PROMPT: Icon = &[&[(5., 8.), (9., 12.), (5., 16.)], &[(11., 16.), (19., 16.)]];
const ICON_CALC: Icon = &[
    &[(5., 4.), (19., 4.), (19., 20.), (5., 20.), (5., 4.)],
    &[(8., 8.5), (16., 8.5)],
    &[(8., 13.5), (16., 13.5)],
    &[(8., 16.5), (16., 16.5)],
];

/// Resultado da calculadora/conversor inline exibido no topo da busca.
#[derive(Clone, Debug, PartialEq)]
pub struct CalcResult {
    pub display: String,
    pub copy_val: String,
    pub subtitle: String,
}

/// Estado do cálculo assíncrono de SHA-256 sob demanda do inspetor rápido.
struct HashJob {
    path: String,
    cancel: Arc<AtomicBool>,
    slot: Arc<Mutex<Option<(Result<String, String>, bool)>>>,
    done: Option<Result<String, String>>,
    auto_copy: bool,
}

impl Drop for HashJob {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// Linha que não é arquivo: calculadora, programa, internet ou IA, rodar comando ou sugestão de comando.
#[derive(Clone)]
pub enum Extra {
    Calc(CalcResult),
    App(StartApp),
    Web(usize),
    /// true: PowerShell. false: CMD.
    Run(bool),
    Sug(Sug),
}

/// O que está numa linha da lista.
#[derive(Clone, Copy, PartialEq)]
enum Row {
    Pre(usize),
    Post(usize),
    File(usize),
}

/// Uma pesquisa e a lista dela: a da página e a da janelinha são separadas.
#[derive(Default)]
pub struct Find {
    pub q: String,
    pub sort: Sort,
    pub desc: bool,
    pub sel: usize,
    sel_key: Option<u64>,
    res: Searcher,
    sent: Option<(String, Sort, bool)>,
    sent_ver: u64,
    pub hits: Vec<u64>,
    hits_query: String,
    pub total: usize,
    ms: u32,
    /// A seleção mudou pelo teclado: a lista rola até ela.
    follow: bool,
    /// Pesquisa nova: a lista volta ao topo.
    reset: bool,
    click: Option<(u64, Instant)>,
    menu_key: Option<u64>,
    /// Linhas antes dos arquivos e as que entram depois dos primeiros.
    pre: Vec<Extra>,
    post: Vec<Extra>,
    extras_key: String,
    extras_q: String,
    /// Começa com `>`: é comando, não arquivo.
    pub cmd: bool,
    /// Barra expansível de detalhes rápidos do item selecionado.
    inspector: bool,
    /// Cálculo assíncrono de SHA-256 em andamento ou concluído para o item selecionado.
    hash: Option<HashJob>,
}

/// O comando depois do `>`.
fn cmd_line(q: &str) -> String {
    q.trim_start().strip_prefix('>').unwrap_or_default().trim().to_string()
}

impl Find {
    fn post_at(&self) -> usize {
        self.hits.len().min(POST_AT)
    }

    pub fn rows(&self) -> usize {
        self.pre.len() + self.hits.len() + self.post.len()
    }

    fn row(&self, i: usize) -> Option<Row> {
        if i < self.pre.len() {
            return Some(Row::Pre(i));
        }
        let j = i - self.pre.len();
        let at = self.post_at();
        if j < at {
            Some(Row::File(j))
        } else if j < at + self.post.len() {
            Some(Row::Post(j - at))
        } else {
            (j - self.post.len() < self.hits.len()).then(|| Row::File(j - self.post.len()))
        }
    }

    fn row_of_file(&self, j: usize) -> usize {
        self.pre.len() + j + if j >= self.post_at() { self.post.len() } else { 0 }
    }

    fn extra(&self, r: Row) -> Option<&Extra> {
        match r {
            Row::Pre(i) => self.pre.get(i),
            Row::Post(i) => self.post.get(i),
            Row::File(_) => None,
        }
    }

    fn file_key(&self, i: usize) -> Option<u64> {
        match self.row(i)? {
            Row::File(j) => self.hits.get(j).copied(),
            _ => None,
        }
    }

    /// Pega o resultado que chegou. Na mesma pesquisa, a seleção continua no mesmo arquivo.
    pub fn take(&mut self) -> bool {
        let Some(r) = self.res.out.lock().unwrap().take() else { return false };
        let same = r.query == self.hits_query;
        self.hits = r.hits;
        self.total = r.total;
        self.ms = r.ms;
        self.hits_query = r.query;
        if same {
            if let Some(p) = self.sel_key.and_then(|k| self.hits.iter().position(|&h| h == k)) {
                self.sel = self.row_of_file(p);
            }
        } else {
            self.sel = 0;
            self.reset = true;
        }
        self.sel = self.sel.min(self.rows().saturating_sub(1));
        self.sel_key = self.file_key(self.sel);
        true
    }

    pub fn send(&mut self, notify: isize, tag: usize) {
        let q = if self.cmd { String::new() } else { self.q.clone() };
        let want = (q.clone(), self.sort, self.desc);
        if self.sent.as_ref() == Some(&want) {
            return;
        }
        self.sent = Some(want);
        if q.trim().is_empty() {
            self.res.clear();
            self.hits.clear();
            self.hits_query.clear();
            self.total = 0;
            self.sel = self.sel.min(self.rows().saturating_sub(1));
            self.sel_key = None;
            return;
        }
        self.sent_ver = index::version();
        self.res.run(&q, self.sort, self.desc, notify, crate::app::WM_FIND_DONE, tag);
    }

    /// O índice mudou desde a última pesquisa: roda de novo, sem perder a seleção.
    pub fn stale(&mut self, notify: isize, tag: usize) {
        if !self.cmd && !self.q.trim().is_empty() && self.sent.is_some() && index::version() != self.sent_ver {
            self.sent = None;
            self.send(notify, tag);
        }
    }

    pub fn clear(&mut self) {
        self.q.clear();
        self.sent = None;
        self.res.clear();
        self.hits.clear();
        self.hits_query.clear();
        self.total = 0;
        self.sel = 0;
        self.sel_key = None;
        self.pre.clear();
        self.post.clear();
        self.extras_key.clear();
        self.extras_q.clear();
        self.cmd = false;
        if let Some(h) = self.hash.take() {
            h.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// Monta as linhas extras para o texto de agora.
    pub fn extras(&mut self, cfg: &crate::config::Config, notify: isize) {
        let q = self.q.clone();
        let cmd = cfg.search_cmds && q.trim_start().starts_with('>');
        let line = if cmd { cmd_line(&q) } else { String::new() };
        if cfg.search_cmds {
            cmds::ensure(notify);
        }
        if cmd {
            if cfg.search_term && !line.is_empty() {
                cmds::term_ask(&line, notify);
            }
        } else if cfg.search_apps || cfg.search_web {
            quick::refresh_apps(notify);
        }
        let key = format!(
            "{q}\u{1}{}{}{}{}{}\u{1}{}\u{1}{}",
            cfg.search_apps as u8,
            cfg.search_web as u8,
            cfg.search_cmds as u8,
            cfg.search_term as u8,
            cfg.search_engines,
            quick::apps_version(),
            cmds::version()
        );
        if key == self.extras_key {
            return;
        }
        self.extras_key = key;
        if self.cmd != cmd {
            self.sent = None;
        }
        self.cmd = cmd;
        self.pre.clear();
        self.post.clear();
        if cmd {
            if !line.is_empty() {
                self.pre.push(Extra::Run(true));
                self.pre.push(Extra::Run(false));
                let mut sugs = if cfg.search_term {
                    let mut h = cmds::history(&line, 3);
                    for s in cmds::term_get(&line).unwrap_or_else(|| cmds::complete(&line, 8)) {
                        if !h.iter().any(|x| x.text == s.text) {
                            h.push(s);
                        }
                    }
                    h
                } else {
                    cmds::complete(&line, 8)
                };
                sugs.retain(|s| s.text != line);
                sugs.truncate(10);
                self.pre.extend(sugs.into_iter().map(Extra::Sug));
            }
        } else {
            let t = q.trim();
            if let Some(calc) = eval_calc(t) {
                self.pre.push(Extra::Calc(calc));
            }
            let plain = !t.contains(['\\', '*', '"', ':']) && !t.starts_with('!');
            let apps = if cfg.search_apps && plain { quick::find_apps(t.trim_end_matches('?'), 3) } else { Vec::new() };
            let web: Vec<usize> = if cfg.search_web && t.chars().count() >= 3 { quick::chosen(&cfg.search_engines) } else { Vec::new() };
            let apps = apps.into_iter().map(Extra::App);
            let web = web.into_iter().map(Extra::Web);
            if quick::is_question(t) {
                self.pre.extend(web);
                self.pre.extend(apps);
            } else {
                self.pre.extend(apps);
                self.post.extend(web);
            }
        }
        if self.extras_q != q {
            self.extras_q = q;
            self.sel = 0;
            self.sel_key = None;
            self.reset = true;
        }
        self.sel = self.sel.min(self.rows().saturating_sub(1));
    }

    fn select(&mut self, i: isize) {
        let n = self.rows();
        if n == 0 {
            return;
        }
        self.sel = i.clamp(0, n as isize - 1) as usize;
        self.sel_key = self.file_key(self.sel);
        self.follow = true;
    }

    fn selected(&self) -> Option<Item> {
        let k = self.file_key(self.sel)?;
        index::items(&[k]).pop().flatten()
    }

    /// A sugestão que o Tab aceita: a selecionada ou a primeira.
    fn tab_row(&self) -> Option<usize> {
        if matches!(self.row(self.sel).and_then(|r| self.extra(r)), Some(Extra::Sug(_))) {
            return Some(self.sel);
        }
        self.pre.iter().position(|e| matches!(e, Extra::Sug(_)))
    }
}

// ---------- Calculadora e conversor inline ----------

#[derive(Clone, Copy)]
enum Tok {
    Num(f64),
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Caret,
    LParen,
    RParen,
}

fn is_iso_date_like(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b[0..4].iter().all(u8::is_ascii_digit)
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[8..10].iter().all(u8::is_ascii_digit)
}

fn parse_radix_u64(s: &str, radix: u32) -> Option<u64> {
    let mut val = 0u64;
    let mut digits = 0usize;
    for b in s.bytes() {
        if b == b'_' {
            continue;
        }
        let d = (b as char).to_digit(radix)?;
        val = val.checked_mul(radix as u64)?.checked_add(d as u64)?;
        digits += 1;
    }
    (digits > 0).then_some(val)
}

fn tokenize_expr(s: &str) -> Option<(Vec<Tok>, bool, bool)> {
    let b = s.as_bytes();
    let mut i = 0usize;
    let mut toks = Vec::new();
    let mut has_op = false;
    let mut has_radix = false;
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        match c {
            b'+' => {
                toks.push(Tok::Plus);
                has_op = true;
                i += 1;
            }
            b'-' => {
                toks.push(Tok::Minus);
                has_op = true;
                i += 1;
            }
            b'*' => {
                toks.push(Tok::Star);
                has_op = true;
                i += 1;
            }
            b'/' => {
                toks.push(Tok::Slash);
                has_op = true;
                i += 1;
            }
            b'%' => {
                toks.push(Tok::Percent);
                has_op = true;
                i += 1;
            }
            b'^' => {
                toks.push(Tok::Caret);
                has_op = true;
                i += 1;
            }
            b'(' => {
                toks.push(Tok::LParen);
                i += 1;
            }
            b')' => {
                toks.push(Tok::RParen);
                i += 1;
            }
            b'0'..=b'9' | b'.' => {
                if c == b'0' && i + 1 < b.len() && matches!(b[i + 1], b'x' | b'X' | b'b' | b'B' | b'o' | b'O') {
                    let radix = match b[i + 1] {
                        b'x' | b'X' => 16,
                        b'b' | b'B' => 2,
                        _ => 8,
                    };
                    i += 2;
                    let start = i;
                    while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                        i += 1;
                    }
                    let u = parse_radix_u64(&s[start..i], radix)?;
                    toks.push(Tok::Num(u as f64));
                    has_radix = true;
                    continue;
                }
                let start = i;
                let mut sep_count = 0u8;
                let mut digits = 0usize;
                while i < b.len() {
                    let ch = b[i];
                    if ch.is_ascii_digit() {
                        digits += 1;
                        i += 1;
                    } else if ch == b'.' || ch == b',' {
                        sep_count += 1;
                        if sep_count > 1 {
                            return None;
                        }
                        i += 1;
                    } else if ch == b'_' {
                        i += 1;
                    } else {
                        break;
                    }
                }
                if digits == 0 {
                    return None;
                }
                // Evita falsos positivos como `win32-x64.exe` ou `10px`.
                if i < b.len() && b[i].is_ascii_alphabetic() {
                    return None;
                }
                let raw = &s[start..i];
                let norm = raw.replace(',', ".").replace('_', "");
                let val: f64 = norm.parse().ok()?;
                if !val.is_finite() {
                    return None;
                }
                toks.push(Tok::Num(val));
            }
            _ => return None,
        }
    }
    if toks.is_empty() {
        return None;
    }
    Some((toks, has_op, has_radix))
}

struct ExprParser<'a> {
    toks: &'a [Tok],
    pos: usize,
    depth: u8,
}

impl ExprParser<'_> {
    fn peek(&self) -> Option<Tok> {
        self.toks.get(self.pos).copied()
    }

    fn parse_expr(&mut self) -> Option<f64> {
        let mut lhs = self.parse_term()?;
        while let Some(tok) = self.peek() {
            match tok {
                Tok::Plus => {
                    self.pos += 1;
                    lhs += self.parse_term()?;
                }
                Tok::Minus => {
                    self.pos += 1;
                    lhs -= self.parse_term()?;
                }
                _ => break,
            }
            if !lhs.is_finite() {
                return None;
            }
        }
        Some(lhs)
    }

    fn parse_term(&mut self) -> Option<f64> {
        let mut lhs = self.parse_unary()?;
        while let Some(tok) = self.peek() {
            match tok {
                Tok::Star => {
                    self.pos += 1;
                    lhs *= self.parse_unary()?;
                }
                Tok::Slash => {
                    self.pos += 1;
                    let rhs = self.parse_unary()?;
                    if rhs == 0.0 {
                        return None;
                    }
                    lhs /= rhs;
                }
                Tok::Percent => {
                    self.pos += 1;
                    let rhs = self.parse_unary()?;
                    if rhs == 0.0 {
                        return None;
                    }
                    lhs %= rhs;
                }
                _ => break,
            }
            if !lhs.is_finite() {
                return None;
            }
        }
        Some(lhs)
    }

    fn parse_unary(&mut self) -> Option<f64> {
        if self.depth >= 64 {
            return None;
        }
        match self.peek()? {
            Tok::Plus => {
                self.pos += 1;
                self.depth += 1;
                let v = self.parse_unary();
                self.depth -= 1;
                v
            }
            Tok::Minus => {
                self.pos += 1;
                self.depth += 1;
                let v = self.parse_unary().map(|x| -x);
                self.depth -= 1;
                v
            }
            _ => self.parse_power(),
        }
    }

    fn parse_power(&mut self) -> Option<f64> {
        let base = self.parse_primary()?;
        if matches!(self.peek(), Some(Tok::Caret)) {
            self.pos += 1;
            if self.depth >= 64 {
                return None;
            }
            self.depth += 1;
            let exp = self.parse_unary()?;
            self.depth -= 1;
            let v = base.powf(exp);
            if !v.is_finite() {
                return None;
            }
            return Some(v);
        }
        Some(base)
    }

    fn parse_primary(&mut self) -> Option<f64> {
        match self.peek()? {
            Tok::Num(v) => {
                self.pos += 1;
                Some(v)
            }
            Tok::LParen => {
                if self.depth >= 64 {
                    return None;
                }
                self.pos += 1;
                self.depth += 1;
                let v = self.parse_expr()?;
                self.depth -= 1;
                if !matches!(self.peek(), Some(Tok::RParen)) {
                    return None;
                }
                self.pos += 1;
                Some(v)
            }
            _ => None,
        }
    }
}

fn eval_arith(s: &str, require_op_or_radix: bool) -> Option<(f64, bool)> {
    let trimmed = s.trim();
    if trimmed.is_empty() || is_iso_date_like(trimmed) {
        return None;
    }
    let (toks, has_op, has_radix) = tokenize_expr(trimmed)?;
    if require_op_or_radix && !has_op && !has_radix {
        return None;
    }
    let mut p = ExprParser { toks: &toks, pos: 0, depth: 0 };
    let val = p.parse_expr()?;
    if p.pos != toks.len() || !val.is_finite() {
        return None;
    }
    let val = if val == 0.0 { 0.0 } else { val };
    Some((val, has_radix))
}

fn format_calc_num(v: f64, max_dec: usize) -> String {
    let v = if v.abs() < 1e-12 { 0.0 } else { v };
    if v.abs() < 9_007_199_254_740_992.0 && (v - v.round()).abs() < 1e-9 {
        let iv = v.round() as i64;
        return iv.to_string();
    }
    let raw = format!("{v:.max_dec$}");
    let out = if raw.contains('.') {
        raw.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        raw
    };
    if out == "-0" { "0".to_string() } else { out }
}

/// Faz o parse exato em `u64` de um literal inteiro (`0x...`, `0b...`, `0o...` ou decimal puro)
/// sem perda de precisão acima de `2^53`.
fn parse_exact_u64(raw: &str) -> Option<(u64, bool)> {
    let s = raw.trim();
    if let Some(rest) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        return parse_radix_u64(rest, 16).map(|v| (v, true));
    }
    if let Some(rest) = s.strip_prefix("0b").or_else(|| s.strip_prefix("0B")) {
        return parse_radix_u64(rest, 2).map(|v| (v, true));
    }
    if let Some(rest) = s.strip_prefix("0o").or_else(|| s.strip_prefix("0O")) {
        return parse_radix_u64(rest, 8).map(|v| (v, true));
    }
    if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit() || b == b'_') {
        return parse_radix_u64(s, 10).map(|v| (v, false));
    }
    None
}

fn format_calc_display(v: f64, max_dec: usize) -> String {
    let plain = format_calc_num(v, max_dec);
    if let Some((int_part, frac_part)) = plain.split_once('.') {
        let neg = int_part.starts_with('-');
        let digits = int_part.trim_start_matches('-');
        let grouped = digits.parse::<u64>().map(group).unwrap_or_else(|_| digits.to_string());
        let sign = if neg { "-" } else { "" };
        format!("{sign}{grouped}{}{frac_part}", crate::i18n::comma())
    } else {
        let neg = plain.starts_with('-');
        let digits = plain.trim_start_matches('-');
        let grouped = digits.parse::<u64>().map(group).unwrap_or_else(|_| digits.to_string());
        if neg { format!("-{grouped}") } else { grouped }
    }
}

fn parse_storage_unit(raw: &str) -> Option<(&'static str, f64)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "bit" | "bits" => Some(("bit", 0.125)),
        "kbit" | "kbps" => Some(("kbit", 125.0)),
        "mbit" | "mbps" => Some(("Mbit", 125_000.0)),
        "gbit" | "gbps" => Some(("Gbit", 125_000_000.0)),
        "b" | "byte" | "bytes" => Some(("B", 1.0)),
        "kb" => Some(("KB", 1_000.0)),
        "mb" => Some(("MB", 1_000_000.0)),
        "gb" => Some(("GB", 1_000_000_000.0)),
        "tb" => Some(("TB", 1_000_000_000_000.0)),
        "pb" => Some(("PB", 1_000_000_000_000_000.0)),
        "kib" => Some(("KiB", 1024.0)),
        "mib" => Some(("MiB", 1_048_576.0)),
        "gib" => Some(("GiB", 1_073_741_824.0)),
        "tib" => Some(("TiB", 1_099_511_627_776.0)),
        "pib" => Some(("PiB", 1_125_899_906_842_624.0)),
        _ => None,
    }
}

fn split_conversion(raw: &str) -> Option<(&str, &str)> {
    for arrow in ["->", "=>"] {
        if let Some((l, r)) = raw.split_once(arrow) {
            let (l, r) = (l.trim(), r.trim());
            if !l.is_empty() && !r.is_empty() {
                return Some((l, r));
            }
        }
    }
    let low = raw.to_ascii_lowercase();
    for kw in [" in ", " to ", " em ", " para "] {
        if let Some(idx) = low.rfind(kw) {
            let l = raw[..idx].trim();
            let r = raw[idx + kw.len()..].trim();
            if !l.is_empty() && !r.is_empty() {
                return Some((l, r));
            }
        }
    }
    None
}

fn split_trailing_unit(lhs: &str) -> Option<(&str, &str)> {
    let s = lhs.trim();
    let unit_start = s.bytes().rposition(|b| !b.is_ascii_alphabetic()).map_or(0, |i| i + 1);
    if unit_start == 0 || unit_start >= s.len() {
        return None;
    }
    Some((s[..unit_start].trim(), &s[unit_start..]))
}

/// Detecta e avalia expressões aritméticas, literais `0x`/`0b`/`0o` e conversões de armazenamento/base
/// sem interferir em nomes de arquivos normais (ex.: `win32-x64.exe`, `2026-06-15`, `2026`).
fn eval_calc(raw: &str) -> Option<CalcResult> {
    let s = raw.trim();
    if s.is_empty() || s.starts_with('>') || s.contains(['\\', ':', '?', '"', '|', '!', ';', '<']) {
        return None;
    }
    if s.starts_with('*') {
        return None;
    }
    // 1. Conversão de base ou de unidades de armazenamento (`16 gb in mib`, `255 em hex`, `4096 mib to gb`).
    if let Some((lhs, rhs)) = split_conversion(s) {
        let target = rhs.to_lowercase();
        let base_target = match target.as_str() {
            "hex" | "hexadecimal" => Some(16u32),
            "bin" | "binary" | "binario" | "binário" => Some(2u32),
            "oct" | "octal" => Some(8u32),
            "dec" | "decimal" => Some(10u32),
            _ => None,
        };
        if let Some(radix) = base_target {
            const EXACT_F64_MAX: f64 = 9_007_199_254_740_992.0; // 2^53
            let u = if let Some((exact, _)) = parse_exact_u64(lhs) {
                exact
            } else {
                let (val, _) = eval_arith(lhs, false)?;
                if val < 0.0 || val >= EXACT_F64_MAX || (val - val.round()).abs() > 1e-9 {
                    return None;
                }
                val.round() as u64
            };
            let (copy_val, extra) = match radix {
                16 => (format!("0x{u:X}"), format!("Dec: {u} · Bin: 0b{u:b}")),
                2 => (format!("0b{u:b}"), format!("Dec: {u} · Hex: 0x{u:X}")),
                8 => (format!("0o{u:o}"), format!("Dec: {u} · Hex: 0x{u:X}")),
                _ => (u.to_string(), format!("Hex: 0x{u:X} · Bin: 0b{u:b}")),
            };
            return Some(CalcResult {
                display: format!("= {copy_val}"),
                copy_val,
                subtitle: format!("{lhs} · {extra}"),
            });
        }
        if let Some((to_label, to_bytes)) = parse_storage_unit(rhs) {
            let (num_expr, from_str) = split_trailing_unit(lhs)?;
            let (from_label, from_bytes) = parse_storage_unit(from_str)?;
            let (val, _) = eval_arith(num_expr, false)?;
            let out = val * from_bytes / to_bytes;
            if !out.is_finite() {
                return None;
            }
            let copy_num = format_calc_num(out, 4);
            let disp_num = format_calc_display(out, 4);
            let in_disp = format_calc_display(val, 4);
            return Some(CalcResult {
                display: format!("= {disp_num} {to_label}"),
                copy_val: format!("{copy_num} {to_label}"),
                subtitle: format!("{in_disp} {from_label} → {to_label}"),
            });
        }
        return None;
    }

    // 2. Literal isolado em base 16/2/8 com precisão exata de 64 bits (`0x1000000000000005`, `0b101010`).
    if let Some((u, true)) = parse_exact_u64(s) {
        let copy_val = u.to_string();
        let disp_val = group(u);
        let subtitle = if u <= 0xFFFF {
            format!("{s} · Hex: 0x{u:X} · Bin: 0b{u:b}")
        } else {
            format!("{s} · Hex: 0x{u:X}")
        };
        return Some(CalcResult {
            display: format!("= {disp_val}"),
            copy_val,
            subtitle,
        });
    }

    // 3. Expressão aritmética (`2+2*3`, `0b1010 + 6`).
    let (val, has_radix) = eval_arith(s, true)?;
    let copy_val = format_calc_num(val, 6);
    let disp_val = format_calc_display(val, 6);
    let mut subtitle = s.to_string();
    const EXACT_F64_MAX: f64 = 9_007_199_254_740_992.0; // 2^53
    if val >= 0.0 && val < EXACT_F64_MAX && (val - val.round()).abs() < 1e-9 {
        let u = val.round() as u64;
        if has_radix || u <= 0xFFFF {
            subtitle = format!("{s} · Hex: 0x{u:X} · Bin: 0b{u:b}");
        } else {
            subtitle = format!("{s} · Hex: 0x{u:X}");
        }
    }
    Some(CalcResult {
        display: format!("= {disp_val}"),
        copy_val,
        subtitle,
    })
}

/// Abre como o Explorador abriria: com o programa padrão e sem herdar o administrador.
pub fn open(path: &str) {
    let _ = std::process::Command::new(crate::sys::system_tool("explorer")).raw_arg(format!("\"{path}\"")).spawn();
}

fn copy(app: &App, path: &str) {
    crate::capture::copy_text(app.hub, path);
}

/// Monta o bloco binário `DROPFILES` (UTF-16LE, duplo zero final) para `CF_HDROP`.
fn build_hdrop_bytes(paths: &[&str]) -> Vec<u8> {
    let mut out: Vec<u8> = [20u32, 0, 0, 0, 1].iter().flat_map(|v| v.to_le_bytes()).collect();
    for p in paths {
        out.extend(p.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
    }
    out.extend([0u8, 0u8]);
    out
}

/// Copia o arquivo/pasta real para a área de transferência (`CF_HDROP`) para colar com Ctrl+V no Explorer/Discord/navegador.
fn copy_file_hdrop(owner: windows::Win32::Foundation::HWND, path: &str) -> bool {
    use windows::Win32::Foundation::{GlobalFree, HANDLE};
    use windows::Win32::System::DataExchange::*;
    use windows::Win32::System::Memory::*;
    const CF_HDROP: u32 = 15;
    let bytes = build_hdrop_bytes(&[path]);
    unsafe {
        let Ok(mem) = GlobalAlloc(GMEM_MOVEABLE, bytes.len()) else { return false };
        let p = GlobalLock(mem) as *mut u8;
        if p.is_null() {
            let _ = GlobalFree(Some(mem));
            return false;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        let _ = GlobalUnlock(mem);
        let mut opened = false;
        for _ in 0..5 {
            if OpenClipboard(Some(owner)).is_ok() {
                opened = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        if !opened {
            let _ = GlobalFree(Some(mem));
            return false;
        }
        let _ = EmptyClipboard();
        let ok = SetClipboardData(CF_HDROP, Some(HANDLE(mem.0))).is_ok();
        if !ok {
            let _ = GlobalFree(Some(mem));
        }
        let _ = CloseClipboard();
        ok
    }
}

/// Abre o Windows Terminal (`wt.exe`) na pasta alvo sem herdar administrador e sem injeção por `;`,
/// usando `-d .` com `current_dir(dir)` e fallback automático para PowerShell.
fn open_terminal_in(dir: &str, elevated: bool) -> bool {
    use windows::Win32::System::Threading::CREATE_NEW_CONSOLE;
    let wt = crate::sys::known_folder(&windows::Win32::UI::Shell::FOLDERID_LocalAppData)
        .join("Microsoft\\WindowsApps\\wt.exe");
    let ps = quick::powershell();
    if elevated {
        if wt.is_file() && quick::run_as_user(&wt.display().to_string(), "-d .", dir, Default::default()) {
            return true;
        }
        return quick::run_as_user(&ps.display().to_string(), "-NoLogo -NoExit", dir, CREATE_NEW_CONSOLE);
    }
    if wt.is_file() && std::process::Command::new(&wt).args(["-d", "."]).current_dir(dir).spawn().is_ok() {
        return true;
    }
    std::process::Command::new(&ps)
        .args(["-NoLogo", "-NoExit"])
        .current_dir(dir)
        .creation_flags(CREATE_NEW_CONSOLE.0)
        .spawn()
        .is_ok()
}

/// Inicia cálculo assíncrono de SHA-256 em streaming (64 KiB) via BCrypt, pulando placeholders em nuvem.
fn start_sha256(st: &mut Find, path: String, notify: isize, tag: usize, auto_copy: bool) {
    if let Some(prev) = st.hash.take() {
        prev.cancel.store(true, Ordering::Relaxed);
    }
    let cancel = Arc::new(AtomicBool::new(false));
    let slot: Arc<Mutex<Option<(Result<String, String>, bool)>>> = Arc::new(Mutex::new(None));
    st.hash = Some(HashJob {
        path: path.clone(),
        cancel: cancel.clone(),
        slot: slot.clone(),
        done: None,
        auto_copy,
    });
    let _ = std::thread::Builder::new().name("prisma-sha256".into()).spawn(move || {
        use std::io::Read;
        let res = (|| -> Result<String, String> {
            let p = Path::new(&path);
            if std::fs::symlink_metadata(p).is_err() {
                return Err(crate::i18n::tr("Arquivo não encontrado").into_owned());
            }
            if crate::sys::mft::path_is_cloud_placeholder(p) {
                return Err(crate::i18n::tr("Arquivo apenas na nuvem").into_owned());
            }
            let mut f = std::fs::File::open(p).map_err(|_| crate::i18n::tr("Não foi possível abrir o arquivo").into_owned())?;
            let sha = crate::sys::Sha::new().map_err(|_| crate::i18n::tr("Erro ao iniciar SHA-256").into_owned())?;
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                if cancel.load(Ordering::Relaxed) {
                    return Err(String::new());
                }
                let n = f.read(&mut buf).map_err(|_| crate::i18n::tr("Erro ao ler o arquivo").into_owned())?;
                if n == 0 {
                    break;
                }
                sha.add(&buf[..n]).map_err(|_| crate::i18n::tr("Erro ao calcular SHA-256").into_owned())?;
            }
            let digest = sha.finish().map_err(|_| crate::i18n::tr("Erro ao finalizar SHA-256").into_owned())?;
            let mut hex = String::with_capacity(64);
            for b in digest {
                use std::fmt::Write as _;
                let _ = write!(hex, "{b:02x}");
            }
            Ok(hex)
        })();
        if !cancel.load(Ordering::Relaxed) {
            let mut copied = false;
            if auto_copy {
                if let Ok(hex) = &res {
                    let owner = windows::Win32::Foundation::HWND(notify as *mut std::ffi::c_void);
                    copied = crate::capture::copy_text(owner, hex);
                }
            }
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some((res, copied));
            if notify != 0 {
                unsafe {
                    use windows::Win32::Foundation::*;
                    use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
                    let h = Some(HWND(notify as *mut std::ffi::c_void));
                    let _ = PostMessageW(h, crate::app::WM_FIND_DONE, WPARAM(tag), LPARAM(0));
                }
            }
        }
    });
}

/// Coleta resultado concluído do SHA-256 no fio da UI e garante cópia/toast quando pedido pelo menu.
fn poll_sha256(app: &mut App, pop: bool) {
    let mut to_copy: Option<String> = None;
    let mut already_copied = false;
    let mut err_msg: Option<String> = None;
    {
        let st = find_of(app, pop);
        if let Some(h) = st.hash.as_mut() {
            if h.done.is_none() {
                if let Some((res, copied)) = h.slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    if h.auto_copy {
                        match &res {
                            Ok(hex) => {
                                if copied {
                                    already_copied = true;
                                } else {
                                    to_copy = Some(hex.clone());
                                }
                            }
                            Err(e) if !e.is_empty() => err_msg = Some(e.clone()),
                            _ => {}
                        }
                    }
                    h.done = Some(res);
                }
            }
        }
    }
    if already_copied {
        app.toast.info("SHA-256 copiado");
    } else if let Some(hex) = to_copy {
        copy(app, &hex);
        app.toast.info("SHA-256 copiado");
    } else if let Some(msg) = err_msg {
        app.toast.info(&msg);
    }
}

/// Envia arquivo/pasta para o motor de cópia verificada do Prisma após escolher a pasta destino.
fn send_to_prisma_copy(path: String) {
    static COPY_SEQ: AtomicU64 = AtomicU64::new(1u64 << 62);
    let _ = std::thread::Builder::new().name("prisma-copy-pick".into()).spawn(move || {
        let com_ok = unsafe {
            windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED).is_ok()
        };
        let picked = crate::capture::choose_folder(windows::Win32::Foundation::HWND::default());
        if com_ok {
            unsafe {
                windows::Win32::System::Com::CoUninitialize();
            }
        }
        if let Some(dest) = picked {
            let id = COPY_SEQ.fetch_add(1, Ordering::Relaxed);
            let job = crate::sys::copylist::Job {
                id,
                name: String::new(),
                items: vec![PathBuf::from(path)],
                dest: PathBuf::from(dest),
                when: crate::sys::copylist::When::Manual,
                policy: crate::sys::copy::KEEP_BOTH,
                verify: false,
                mv: false,
                last: 0,
                skip_cloud: true,
                write_manifest: false,
                bw_limit: 0,
            };
            crate::pages::copies::launch(&job, false);
        }
    });
}

/// Abre a janela de exclusão segura (`--erase`) do Prisma para o item escolhido.
fn send_to_prisma_delete(path: &str) -> bool {
    use std::io::Write;
    use windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;
    let Ok(exe) = std::env::current_exe() else { return false };
    let Ok(mut ch) = std::process::Command::new(exe)
        .arg("--erase")
        .stdin(std::process::Stdio::piped())
        .spawn()
    else {
        return false;
    };
    let _ = unsafe { AllowSetForegroundWindow(ch.id()) };
    if let Some(mut pipe) = ch.stdin.take() {
        let _ = writeln!(pipe, "{path}");
    }
    true
}

fn act(app: &mut App, pop: bool, it: &Item, what: u8) {
    let p = it.path();
    match what {
        0 => open(&p),
        1 => crate::sys::procs::reveal(&p),
        2 => {
            if copy_file_hdrop(app.hub, &p) {
                app.toast.info("Arquivo copiado (cole com Ctrl+V)");
            } else {
                app.toast.info("Não foi possível copiar o arquivo");
            }
        }
        3 => {
            copy(app, &p);
            app.toast.info("Caminho copiado");
        }
        4 => {
            let dir = if it.dir { p.as_str() } else { it.folder.as_str() };
            if !open_terminal_in(dir, app.elevated) {
                app.toast.info("Não deu para abrir o terminal");
            }
        }
        5 => {
            if !it.dir {
                let notify = app.hub.0 as isize;
                let tag = usize::from(pop);
                let st = find_of(app, pop);
                if !pop {
                    st.inspector = true;
                }
                start_sha256(st, p, notify, tag, true);
                app.toast.info("Calculando SHA-256…");
            }
        }
        6 => send_to_prisma_copy(p),
        7 => {
            if !send_to_prisma_delete(&p) {
                app.toast.info("Não deu para abrir a exclusão do Prisma");
            }
        }
        _ => {
            copy(app, &p);
            app.toast.info("Caminho copiado");
        }
    }
}

fn find_of(app: &mut App, pop: bool) -> &mut Find {
    if pop {
        &mut app.pop
    } else {
        &mut app.find
    }
}

/// Faz o que a linha extra pede. Devolve true quando a janelinha deve fechar.
fn act_extra(app: &mut App, pop: bool, i: usize, admin: bool, reveal: bool) -> bool {
    let st = find_of(app, pop);
    let Some(e) = st.row(i).and_then(|r| st.extra(r)).cloned() else { return false };
    let q = st.q.trim().to_string();
    match e {
        Extra::Calc(c) => {
            copy(app, &c.copy_val);
            app.toast.info("Resultado copiado");
            true
        }
        Extra::App(a) => {
            if reveal && !a.path.is_empty() {
                crate::sys::procs::reveal(&a.path);
            } else {
                quick::launch_app(&a, admin, app.elevated);
            }
            true
        }
        Extra::Web(k) => {
            if quick::ask(k, &q) {
                copy(app, &q);
                app.toast.info("Pergunta copiada: cole com Ctrl+V");
            }
            true
        }
        Extra::Run(ps) => {
            let line = cmd_line(&q);
            if line.is_empty() {
                return false;
            }
            if !quick::run_command(ps, &line, admin, app.elevated) {
                app.toast.info(if admin { "O comando não abriu como administrador" } else { "Não deu para abrir o terminal" });
            }
            true
        }
        Extra::Sug(s) => {
            let st = find_of(app, pop);
            st.q = format!(">{}", s.text);
            false
        }
    }
}

/// Texto que o Ctrl+C copia numa linha extra.
fn extra_text(e: &Extra, q: &str) -> String {
    match e {
        Extra::Calc(c) => c.copy_val.clone(),
        Extra::App(a) => if a.path.is_empty() { a.name.clone() } else { a.path.clone() },
        Extra::Web(_) => q.trim().to_string(),
        Extra::Run(_) => cmd_line(q),
        Extra::Sug(s) => s.text.clone(),
    }
}

/// Ícone de uma linha extra.
enum Ico {
    File(String),
    /// Ícone do tipo: nome e se é pasta.
    Kind(String, bool),
    Glyph(Icon),
}

/// Como uma linha extra aparece: título, linha de baixo e se cada um passa pela tradução.
struct View {
    title: String,
    title_raw: bool,
    sub: String,
    sub_raw: bool,
    side: String,
    icon: Ico,
    letter: String,
}

fn view(e: &Extra, q: &str, tab: bool) -> View {
    match e {
        Extra::Calc(c) => View {
            title: c.display.clone(),
            title_raw: true,
            sub: c.subtitle.clone(),
            sub_raw: true,
            side: "Copiar".into(),
            icon: Ico::Glyph(ICON_CALC),
            letter: "=".into(),
        },
        Extra::App(a) => View {
            title: a.name.clone(),
            title_raw: true,
            sub: "Programa instalado".into(),
            sub_raw: false,
            side: "Programa".into(),
            icon: Ico::File(a.path.clone()),
            letter: a.name.clone(),
        },
        Extra::Web(k) => {
            let en = &ENGINES[*k];
            let title = if en.ai { format!("Perguntar ao {}", en.name) } else { format!("Pesquisar no {}", en.name) };
            let app = quick::engine_app(*k).filter(|a| !a.path.is_empty());
            View {
                title,
                title_raw: false,
                sub: format!("“{}”", q.trim()),
                sub_raw: true,
                side: if quick::needs_paste(*k) { "Copia a pergunta".into() } else { String::new() },
                icon: match app {
                    Some(a) => Ico::File(a.path),
                    None => Ico::Glyph(if en.ai { ICON_SPARK } else { ICON_GLOBE }),
                },
                letter: en.name.into(),
            }
        }
        Extra::Run(ps) => View {
            title: if *ps { "Rodar no PowerShell".into() } else { "Rodar no CMD".into() },
            title_raw: false,
            sub: cmd_line(q),
            sub_raw: true,
            side: String::new(),
            icon: Ico::File(if *ps { quick::powershell() } else { crate::sys::system_tool("cmd") }.display().to_string()),
            letter: ">".into(),
        },
        Extra::Sug(s) => {
            let (sub, raw) = match s.kind {
                Kind::Cmdlet => ("Cmdlet do PowerShell".to_string(), false),
                Kind::Function => ("Função do PowerShell".to_string(), false),
                Kind::Alias => (format!("Atalho para {}", s.note), false),
                Kind::Param => (format!("Parâmetro de {}", s.note), false),
                Kind::Folder => ("Pasta".to_string(), false),
                Kind::File => ("Arquivo".to_string(), false),
                Kind::History => ("Do histórico".to_string(), false),
                Kind::Cmd | Kind::Exe | Kind::Shell => (s.note.clone(), true),
            };
            let icon = match s.kind {
                Kind::Folder => Ico::Kind(String::new(), true),
                Kind::File => Ico::Kind(s.label.clone(), false),
                _ => Ico::Glyph(ICON_PROMPT),
            };
            View { title: s.label.clone(), title_raw: true, sub, sub_raw: raw, side: if tab { "Tab".into() } else { String::new() }, icon, letter: ">".into() }
        }
    }
}

fn draw_icon(ui: &mut Ui, v: &View, r: Rect) {
    match &v.icon {
        Ico::File(p) if !p.is_empty() => ui.file_icon(p, &v.letter, r),
        Ico::File(_) => ui.file_icon("", &v.letter, r),
        Ico::Kind(name, dir) => ui.kind_icon("", name, *dir, r),
        Ico::Glyph(g) => {
            ui.c.round(r, 6.0, CARD2);
            let s = r.w * 0.8;
            ui.c.icon(r.x + (r.w - s) / 2.0, r.y + (r.h - s) / 2.0, s, g, ACCENT);
        }
    }
}

fn label(ui: &Ui, r: Rect, s: &str, raw: bool, size: f32, c: Color, a: Align, w: Weight) {
    if raw {
        ui.c.text_raw(r, s, size, c, a, w);
    } else {
        ui.c.text(r, s, size, c, a, w);
    }
}

fn group(n: u64) -> String {
    let s = n.to_string();
    let sep = if crate::i18n::is_english() { ',' } else { '.' };
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(sep);
        }
        out.push(c);
    }
    out
}

fn fmt_size(b: u64) -> String {
    let one = |v: f64, u: &str| format!("{v:.1} {u}").replace('.', crate::i18n::comma());
    if b < 1 << 20 {
        format!("{} KB", b.div_ceil(1024))
    } else if b < 1 << 30 {
        one(b as f64 / (1u64 << 20) as f64, "MB")
    } else {
        one(b as f64 / (1u64 << 30) as f64, "GB")
    }
}

/// Deslocamento do horário local em segundos (cache atômico de 60 s, zero syscalls por quadro).
fn local_offset() -> i64 {
    index::cached_local_utc_offset()
}

fn fmt_date(t: u32, off: i64) -> String {
    if t == 0 {
        return String::new();
    }
    let s = t as i64 + off;
    let (days, rem) = (s.div_euclid(86_400), s.rem_euclid(86_400));
    // Dias desde 1970 em ano, mês e dia (calendário gregoriano).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    let (h, mi) = (rem / 3600, rem % 3600 / 60);
    if crate::i18n::is_english() {
        format!("{y}-{m:02}-{d:02} {h:02}:{mi:02}")
    } else {
        format!("{d:02}/{m:02}/{y} {h:02}:{mi:02}")
    }
}

#[derive(Clone, Default)]
struct CachedStatusView {
    stamp: (u64, u64, u64),
    empty_drives: bool,
    lang: u8,
    text: String,
    prog: Option<f32>,
    is_indexing: bool,
    busy: bool,
    all_unready: bool,
}

thread_local! {
    static STATUS_VIEW_CACHE: RefCell<CachedStatusView> = RefCell::new(CachedStatusView::default());
}

/// Andamento do índice cacheado por versão atômica (zero clones de `wanted`/`asleep` a 60–240 Hz).
fn status_view(app: &App) -> CachedStatusView {
    let stamp = index::progress_stamp();
    let empty_drives = app.cfg.search_drives.is_empty();
    let lang = crate::i18n::lang();
    STATUS_VIEW_CACHE.with(|cell| {
        {
            let cur = cell.borrow();
            if cur.stamp == stamp && cur.empty_drives == empty_drives && cur.lang == lang && !cur.text.is_empty() {
                return cur.clone();
            }
        }
        let snap = index::status_snapshot();
        let st = &snap.drives;
        let (text, prog, is_indexing) = if let Some(d) = st.iter().find(|d| d.state == index::State::Reading) {
            if d.total > 0 {
                let pct = (d.done * 100 / d.total.max(1)).min(100);
                let f = (d.done as f32 / d.total.max(1) as f32).clamp(0.0, 1.0);
                (format!("Lendo o disco {}: {}%", d.letter, pct), Some(f), true)
            } else {
                let f = ((d.done % 250_000) as f32 / 250_000.0).clamp(0.12, 0.92);
                (format!("Lendo o disco {}: {} itens", d.letter, group(d.done)), Some(f), true)
            }
        } else {
            let ready: Vec<&index::Drive> = st.iter().filter(|d| d.state == index::State::Ready).collect();
            if ready.is_empty() {
                let t = if st.is_empty() && empty_drives { "Conferindo a saúde dos discos…" } else { "Preparando o índice…" };
                (t.to_string(), Some(0.15), true)
            } else {
                let files: u64 = ready.iter().map(|d| d.files as u64).sum();
                let letters: Vec<String> = ready.iter().map(|d| format!("{}:", d.letter)).collect();
                let live = if ready.iter().all(|d| d.live) { "atualiza na hora" } else { "atualiza a cada 15 minutos" };
                (format!("{} itens em {} · {} de memória · {live}", group(files), letters.join(" "), fmt_mem(snap.memory as u64)), None, false)
            }
        };
        let next = CachedStatusView {
            stamp,
            empty_drives,
            lang,
            text,
            prog,
            is_indexing,
            busy: snap.busy,
            all_unready: snap.all_unready,
        };
        *cell.borrow_mut() = next.clone();
        next
    })
}

fn intro(ui: &mut Ui, app: &mut App, x: f32, w: f32) {
    let body = "O Prisma guarda os nomes de todos os arquivos dos seus discos num índice, e a pesquisa responde enquanto você digita. O índice usa memória: cerca de 70 MB a cada milhão de arquivos.";
    let admin = if app.elevated {
        "Com o Prisma como administrador, o índice fica pronto em segundos e se atualiza na hora em que um arquivo muda."
    } else {
        "Sem administrador, o Prisma percorre as pastas, o que demora mais, e atualiza o índice a cada 15 minutos."
    };
    let disks = "Discos com problema de saúde ficam de fora, para não forçar o disco. Dá para incluir em Opções.";
    let key = format!("Atalho: {} abre a pesquisa por cima de qualquer programa.", app.cfg.hk_find.label());
    let cw = w.min(860.0);
    let tw = (cw - 48.0).max(160.0);
    let paragraphs = [
        (body, TEXT2, Weight::Regular),
        (admin, TEXT2, Weight::Regular),
        (disks, TEXT2, Weight::Regular),
        (key.as_str(), TEXT, Weight::Semibold),
    ];
    let hs: Vec<f32> = paragraphs.iter().map(|(t, _, wt)| measure(t, 13.5, *wt, Some(tw)).1.ceil()).collect();
    let h = 58.0 + hs.iter().sum::<f32>() + 10.0 * (paragraphs.len().saturating_sub(1) as f32) + 76.0;
    let r = rect(x, 96.0, cw, h);
    ui.card_hero(r);
    ui.c.text_fit(rect(r.x + 24.0, r.y + 20.0, tw, 26.0), "Ligar a pesquisa", 16.5, TEXT, Align::Left, Weight::Semibold);
    let mut y = r.y + 56.0;
    for ((t, col, wt), th) in paragraphs.iter().zip(&hs) {
        ui.c.text_wrap(rect(r.x + 24.0, y, tw, th + 4.0), t, 13.5, *col, *wt);
        y += th + 10.0;
    }
    if ui.button_prism("find-on", rect(r.x + 24.0, r.bottom() - 60.0, 148.0, 40.0), "Ligar", true) {
        app.set_search(true);
    }
}

const ENGINE_NOTE: &str = "Com o aplicativo instalado, a IA abre nele. Quando não dá para levar a pergunta pronta, ela vai copiada: cole com Ctrl+V.";

/// Lugar de cada pílula de buscador e IA, a partir do canto da área.
fn chips(w: f32) -> Vec<Rect> {
    let (mut x, mut y) = (0.0, 0.0);
    let mut out = Vec::new();
    for e in ENGINES {
        let cw = Ui::pill_chip_raw_w(e.name).max(74.0);
        if x > 0.0 && x + cw > w {
            x = 0.0;
            y += 35.0;
        }
        out.push(rect(x, y, cw, 28.0));
        x += cw + 7.0;
    }
    out
}

/// Lugar de cada pílula de disco dentro da coluna esquerda de Opções.
fn drive_chips(drives: &[char], suspect: &[char], col_w: f32) -> (Vec<Rect>, f32) {
    let (mut x, mut y) = (0.0, 0.0);
    let mut out = Vec::new();
    for &l in drives {
        let bad = suspect.contains(&l);
        let lbl = if bad { format!("{l}: ⚠") } else { format!("{l}:") };
        let cw = (measure_raw(&lbl, 12.5, Weight::Semibold) + 24.0).max(54.0);
        if x > 0.0 && x + cw > col_w {
            x = 0.0;
            y += 36.0;
        }
        out.push(rect(x, y, cw, 30.0));
        x += cw + 8.0;
    }
    let h = out.last().map_or(30.0, |r| r.bottom());
    (out, h)
}

/// Layout dos controles da coluna esquerda (atalho + reler + desligar) conforme a largura disponível.
fn left_actions_h(col_w: f32) -> (f32, f32, f32, bool) {
    let again_w = (measure("Ler os discos de novo", 12.5, Weight::Regular, None).0 + 24.0).max(146.0);
    let off_w = (measure("Desligar", 12.5, Weight::Semibold, None).0 + 24.0).max(86.0);
    let hk_w = 170.0;
    let one_row = hk_w + 8.0 + again_w + 8.0 + off_w <= col_w;
    (hk_w, again_w, off_w, one_row)
}

/// Altura exata do painel de opções para a largura `w`.
fn options_h(app: &App, w: f32) -> f32 {
    let iw = (w - 32.0).max(240.0);
    let col_w = ((iw - 18.0) / 2.0).max(160.0);
    let suspect = app.suspect_letters();
    let (_, drv_h) = drive_chips(&app.find_drives, &suspect, col_w);
    let (_, _, _, one_row) = left_actions_h(col_w);
    let left_h = 22.0 + drv_h + 14.0 + 22.0 + if one_row { 34.0 } else { 76.0 };
    let right_h = 22.0 + 3.0 * 32.0 + if app.cfg.search_cmds { 30.0 + 20.0 } else { 0.0 };
    let mut h = 16.0 + left_h.max(right_h) + 14.0;
    if app.cfg.search_web {
        let c = chips(iw);
        h += 14.0 + 24.0 + c.last().map_or(0.0, |r| r.bottom()) + 10.0 + measure(ENGINE_NOTE, 12.0, Weight::Regular, Some(iw)).1.ceil() + 14.0;
    }
    h
}

fn options(ui: &mut Ui, app: &mut App, r: Rect) {
    ui.card(r);
    if app.find_drives.is_empty() {
        app.find_drives = crate::sys::mft::drives();
    }
    let x = r.x + 16.0;
    let iw = (r.w - 32.0).max(240.0);
    let col_w = ((iw - 18.0) / 2.0).max(160.0);
    let x2 = x + col_w + 18.0;
    let top_y = r.y + 14.0;

    // Coluna esquerda: Discos + Atalho + Reler / Desligar.
    ui.c.text(rect(x, top_y, col_w, 18.0), "Discos", 12.0, MUTED, Align::Left, Weight::Semibold);
    let suspect = app.suspect_letters();
    let chosen = app.search_letters();
    let drives = app.find_drives.clone();
    let (drv_rects, drv_h) = drive_chips(&drives, &suspect, col_w);
    let mut toggle = None;
    for (&l, dr) in drives.iter().zip(&drv_rects) {
        let on = chosen.contains(&l);
        let bad = suspect.contains(&l);
        let label = if bad { format!("{l}: ⚠") } else { format!("{l}:") };
        let c = rect(x + dr.x, top_y + 22.0 + dr.y, dr.w, dr.h);
        let hover = ui.is_hover(c);
        let (bg, rim, fg) = if on {
            let tone = if bad { WARN } else { OK };
            (tone.alpha(if hover { 0.24 } else { 0.16 }), tone.alpha(0.55), tone)
        } else if bad {
            (if hover { WARN.alpha(0.14) } else { BG }, WARN.alpha(0.55), WARN)
        } else {
            (if hover { CARD2 } else { BG }, if hover { BORDER2 } else { BORDER }, TEXT2)
        };
        ui.c.round(c, c.h / 2.0, bg);
        ui.c.round_line(c, c.h / 2.0, rim, 1.0);
        ui.c.text_raw(c, &label, 12.5, fg, Align::Center, if on { Weight::Semibold } else { Weight::Regular });
        if ui.hit_as(&format!("find-d{l}"), c, &format!("{l}:"), crate::ui::a11y::Role::Check, Some(on)) {
            toggle = Some(l);
        }
        if bad {
            ui.tip(c, "Disco com problema de saúde: ler ele inteiro força o disco");
        }
    }
    if let Some(l) = toggle {
        let mut set = chosen;
        if let Some(i) = set.iter().position(|&c| c == l) {
            set.remove(i);
        } else {
            set.push(l);
            set.sort();
        }
        app.cfg.search_drives = set.into_iter().collect();
        // Nenhum disco escolhido ainda guarda a escolha: sem ela, voltaria a ser todos.
        if app.cfg.search_drives.is_empty() {
            app.cfg.search_drives = "-".into();
        }
        app.cfg.save();
    }

    let ky = top_y + 22.0 + drv_h + 14.0;
    ui.c.text(rect(x, ky, col_w, 18.0), "Atalho da janelinha", 12.0, MUTED, Align::Left, Weight::Semibold);
    let (hk_w, again_w, off_w, one_row) = left_actions_h(col_w);
    let row1_y = ky + 22.0;
    let hk_rect = rect(x, row1_y, if one_row { hk_w } else { col_w.min(240.0) }, 34.0);
    if ui.hotkey("hk-find", hk_rect, &mut app.cfg.hk_find) {
        app.cfg.save();
        app.register_hotkeys();
    }
    let (again_r, off_r) = if one_row {
        (rect(hk_rect.right() + 8.0, row1_y, again_w, 34.0), rect(hk_rect.right() + 8.0 + again_w + 8.0, row1_y, off_w, 34.0))
    } else {
        let row2_y = row1_y + 42.0;
        let aw = again_w.min((col_w - off_w - 8.0).max(110.0));
        (rect(x, row2_y, aw, 34.0), rect(x + aw + 8.0, row2_y, off_w, 34.0))
    };
    if ui.button("find-again", again_r, "Ler os discos de novo", false) {
        index::refresh();
        if app.cfg.search_cmds {
            cmds::rebuild(app.hub.0 as isize);
        }
    }
    if ui.button_tone("find-off", off_r, "Desligar", REC, true) {
        ui.ask("find-off-ask", "Desligar a pesquisa?", "O índice sai da memória e do disco. Ao ligar de novo, os discos são lidos outra vez.");
    }
    if ui.answered("find-off-ask") {
        app.set_search(false);
    }

    // Coluna direita: switches pílula ("Na pesquisa também").
    ui.c.text(rect(x2, top_y, col_w, 18.0), "Na pesquisa também", 12.0, MUTED, Align::Left, Weight::Semibold);
    let mut ry = top_y + 22.0;
    let mut changed = false;
    let s1 = rect(x2, ry, col_w, 28.0);
    if ui.switch("find-apps", s1, "Programas instalados primeiro", &mut app.cfg.search_apps) {
        changed = true;
    }
    ui.tip(s1, "Programas do menu Iniciar que combinam com o texto aparecem no topo. Enter abre, Ctrl+Shift+Enter abre como administrador.");
    ry += 32.0;

    let s2 = rect(x2, ry, col_w, 28.0);
    if ui.switch("find-web", s2, "Pesquisar na internet e perguntar a IAs", &mut app.cfg.search_web) {
        changed = true;
    }
    ui.tip(s2, "O texto vira pesquisa no navegador padrão ou pergunta a uma IA. Perguntas vêm no topo; o resto, depois dos primeiros arquivos.");
    ry += 32.0;

    let s3 = rect(x2, ry, col_w, 28.0);
    if ui.switch("find-cmds", s3, "Comandos com > (PowerShell e CMD)", &mut app.cfg.search_cmds) {
        changed = true;
        if app.cfg.search_cmds {
            cmds::ensure(app.hub.0 as isize);
        } else {
            cmds::forget();
            cmds::term_stop();
        }
    }
    ui.tip(s3, "Comece com > para rodar um comando. Enter roda sem administrador, Ctrl+Shift+Enter como administrador, Tab completa.");
    ry += 32.0;

    if app.cfg.search_cmds {
        let s4 = rect(x2 + 14.0, ry, (col_w - 14.0).max(100.0), 26.0);
        if ui.switch("find-term", s4, "Completar como o terminal", &mut app.cfg.search_term) {
            changed = true;
            if !app.cfg.search_term {
                cmds::term_stop();
            }
        }
        ui.tip(s4, "Mantém um PowerShell escondido enquanto você digita um comando, para completar caminhos, parâmetros e o histórico como o terminal. Ele fecha sozinho depois de 2 minutos parado.");
        let st = match cmds::count() {
            Some(n) => format!("Lista de comandos: {}", group(n as u64)),
            None => "Lendo a lista de comandos…".to_string(),
        };
        ui.c.text_fit(rect(x2 + 14.0, ry + 28.0, (col_w - 14.0).max(100.0), 18.0), &st, 11.5, MUTED, Align::Left, Weight::Regular);
        ry += 50.0;
    }

    if app.cfg.search_web {
        let left_bottom = if one_row { row1_y + 34.0 } else { row1_y + 76.0 };
        let mut wy = left_bottom.max(ry) + 12.0;
        ui.c.fill(rect(x, wy, iw, 1.0), LINE);
        wy += 12.0;
        ui.c.text(rect(x, wy, iw, 18.0), "Buscadores e IAs", 12.0, MUTED, Align::Left, Weight::Semibold);
        wy += 24.0;
        let on = quick::chosen(&app.cfg.search_engines);
        let mut flip = None;
        let places = chips(iw);
        for (i, p) in places.iter().enumerate() {
            let c = rect(x + p.x, wy + p.y, p.w, p.h);
            let active = on.contains(&i);
            let col = if ENGINES[i].ai { VIOLET } else { ACCENT };
            if ui.pill_chip_raw(&format!("find-e{i}"), c, ENGINES[i].name, active, col) {
                flip = Some(i);
            }
            if quick::engine_app(i).is_some() {
                ui.tip(c, "Aplicativo instalado: abre nele");
            }
        }
        if let Some(i) = flip {
            let mut set = on;
            if let Some(p) = set.iter().position(|&k| k == i) {
                set.remove(p);
            } else {
                set.push(i);
                set.sort();
            }
            let keys: Vec<&str> = set.iter().map(|&k| ENGINES[k].key).collect();
            app.cfg.search_engines = if keys.is_empty() { "-".into() } else { keys.join(",") };
            changed = true;
        }
        wy += places.last().map_or(0.0, |p| p.bottom()) + 10.0;
        let nh = measure(ENGINE_NOTE, 12.0, Weight::Regular, Some(iw)).1.ceil();
        ui.c.text_wrap(rect(x, wy, iw, nh + 4.0), ENGINE_NOTE, 12.0, MUTED, Weight::Regular);
    }
    if changed {
        app.cfg.save();
        ui.s.needs_redraw = true;
    }
}

/// Teclas da lista. Devolve true se alguma mudou algo.
fn keys(ui: &mut Ui, app: &mut App, pop: bool, page: usize) -> bool {
    if !pop && (ui.s.modal || ui.asking()) {
        return false;
    }
    let nav = std::mem::take(&mut ui.s.nav);
    let mut any = false;
    for (vk, mods) in nav {
        let (ctrl, shift) = (mods & 1 != 0, mods & 2 != 0);
        let st = find_of(app, pop);
        let s = st.sel as isize;
        match vk {
            0x26 => st.select(s - 1),
            0x28 => st.select(s + 1),
            0x21 => st.select(s - page as isize),
            0x22 => st.select(s + page as isize),
            0x0D => match st.row(st.sel) {
                Some(Row::File(_)) => {
                    if let Some(it) = st.selected() {
                        act(app, pop, &it, if ctrl { 1 } else { 0 });
                        if pop {
                            app.close_find();
                        }
                    }
                }
                Some(_) => {
                    let i = st.sel;
                    if act_extra(app, pop, i, ctrl && shift, ctrl && !shift) && pop {
                        app.close_find();
                    }
                }
                None => {}
            },
            0x09 => {
                if let Some(i) = st.tab_row() {
                    act_extra(app, pop, i, false, false);
                }
            }
            0x43 if ctrl && shift => {
                if let Some(Row::File(_)) = st.row(st.sel) {
                    if let Some(it) = st.selected() {
                        act(app, pop, &it, 2);
                    }
                }
            }
            0x43 if ctrl => match st.row(st.sel) {
                Some(Row::File(_)) => {
                    if let Some(it) = st.selected() {
                        act(app, pop, &it, 3);
                    }
                }
                Some(r) => {
                    if let Some(t) = st.extra(r).map(|e| extra_text(e, &st.q)) {
                        let is_calc = matches!(st.extra(r), Some(Extra::Calc(_)));
                        copy(app, &t);
                        app.toast.info(if is_calc { "Resultado copiado" } else { "Texto copiado" });
                    }
                }
                None => {}
            },
            0x1B if !pop => st.clear(),
            _ => continue,
        }
        any = true;
    }
    any
}

fn menu(ui: &mut Ui, app: &mut App, pop: bool) {
    if let Some(i) = ui.menu_pick(MENU) {
        let st = find_of(app, pop);
        if let Some(it) = st.menu_key.take().and_then(|k| index::items(&[k]).pop().flatten()) {
            act(app, pop, &it, i as u8);
            if pop && matches!(i, 0 | 1 | 4 | 6 | 7) {
                app.close_find();
            }
        }
    }
}

fn open_menu(ui: &mut Ui, st: &mut Find, i: usize, k: u64, is_dir: bool) {
    st.sel = i;
    st.sel_key = Some(k);
    st.menu_key = Some(k);
    ui.menu(
        MENU,
        &[
            ("Abrir", true),
            ("Mostrar na pasta", true),
            ("Copiar arquivo", true),
            ("Copiar caminho", true),
            ("Abrir terminal aqui", true),
            ("Calcular SHA-256", !is_dir),
            ("Copiar com o Prisma", true),
            ("Apagar com o Prisma", true),
        ],
    );
}

fn empty_hint(ui: &Ui, r: Rect, app: &App, st: &Find, all_unready: bool) {
    let t = if st.cmd {
        if cmd_line(&st.q).is_empty() {
            "Digite um comando do PowerShell ou do CMD."
        } else {
            ""
        }
    } else if st.q.trim().is_empty() {
        if app.cfg.search_cmds {
            "Digite parte do nome ou cálculo. Dicas: ext:pdf|docx · tipo:video · pasta: · size:>100mb · dm:7d · vazio: · duplicados: · 16 gb in mib · > comando"
        } else {
            "Digite parte do nome ou cálculo. Dicas: ext:pdf|docx · tipo:video · pasta: · size:>100mb · dm:7d · vazio: · duplicados: · 16 gb in mib"
        }
    } else if all_unready {
        "O índice ainda está sendo preparado."
    } else if st.hits_query != st.q {
        ""
    } else {
        "Nada encontrado."
    };
    ui.c.text_wrap(r, t, 14.0, MUTED, Weight::Regular);
}

/// Insere ou alterna uma dica rápida de sintaxe no texto de busca.
fn apply_syntax_chip(q: &mut String, token: &str) {
    let trimmed = q.trim();
    if token == ">" {
        if trimmed.starts_with('>') {
            q.clear();
        } else {
            *q = "> ".to_string();
        }
        return;
    }
    if trimmed.is_empty() {
        *q = token.to_string();
    } else if trimmed == token {
        q.clear();
    } else if !q.ends_with(' ') {
        q.push(' ');
        q.push_str(token);
    } else {
        q.push_str(token);
    }
}

fn syntax_chip_active(q: &str, token: &str) -> bool {
    let t = q.trim_start();
    if token == ">" {
        return t.starts_with('>');
    }
    q.split_whitespace().any(|w| {
        let lw = w.to_ascii_lowercase();
        if token == "!" {
            lw.starts_with('!')
        } else if token == "*.mp4" {
            lw.contains('*')
        } else if token == "size:>100mb" {
            lw.starts_with("size:") || lw.starts_with("tamanho:")
        } else if token == "dm:7d" {
            lw.starts_with("dm:") || lw.starts_with("data:")
        } else if token == "tipo:video" {
            lw.starts_with("tipo:") || lw.starts_with("type:")
        } else if token == "vazio:" {
            lw.starts_with("vazio:") || lw.starts_with("empty:")
        } else if token == "duplicados:" {
            lw.starts_with("duplicados:") || lw.starts_with("dupe:")
        } else {
            lw.starts_with(token)
        }
    })
}

fn item_type_label(it: &Item) -> String {
    if it.dir {
        return crate::i18n::tr("Pasta").into_owned();
    }
    if let Some((_, ext)) = it.name.rsplit_once('.') {
        let ext = ext.trim();
        if !ext.is_empty() && ext.len() <= 10 {
            return format!("{} {}", crate::i18n::tr("Arquivo"), ext.to_ascii_uppercase());
        }
    }
    crate::i18n::tr("Arquivo").into_owned()
}

/// Barra expansível de detalhes rápidos do item selecionado (zero VRAM dedicada).
fn draw_inspector(ui: &mut Ui, app: &mut App, it: &Item, r: Rect, off: i64) {
    ui.card(r);
    let path = it.path();
    let pad = 12.0;
    let row1_y = r.y + 8.0;
    let row2_y = r.y + 42.0;

    // Linha 1: ícone + caminho completo + botões rápidos à direita.
    ui.kind_icon(&path, &it.name, it.dir, rect(r.x + pad, row1_y + 4.0, 20.0, 20.0));
    let close_w = 26.0;
    let sha_w = if it.dir { 0.0 } else { (measure("SHA-256", 13.5, Weight::Semibold, None).0 + 22.0).max(80.0) };
    let term_w = (measure("Terminal", 13.5, Weight::Regular, None).0 + 22.0).max(84.0);
    let cp_w = (measure("Copiar arquivo", 13.5, Weight::Regular, None).0 + 22.0).max(118.0);
    let mut rx = r.right() - pad - close_w;
    let close_r = rect(rx, row1_y, close_w, 26.0);
    if ui.button("insp-close", close_r, "×", false) {
        app.find.inspector = false;
        ui.s.needs_redraw = true;
    }
    ui.tip(close_r, "Fechar detalhes");

    if !it.dir {
        rx -= sha_w + 6.0;
        let sha_r = rect(rx, row1_y, sha_w, 26.0);
        let running_same = app.find.hash.as_ref().is_some_and(|h| h.path == path && h.done.is_none());
        if ui.button_tone("insp-sha", sha_r, "SHA-256", ACCENT, !running_same) {
            let notify = app.hub.0 as isize;
            start_sha256(&mut app.find, path.clone(), notify, 0, false);
            ui.s.needs_redraw = true;
        }
        ui.tip(sha_r, "Calcula o hash SHA-256 deste arquivo sob demanda");
    }

    rx -= term_w + 6.0;
    let term_r = rect(rx, row1_y, term_w, 26.0);
    if ui.button("insp-term", term_r, "Terminal", false) {
        let dir = if it.dir { path.as_str() } else { it.folder.as_str() };
        if !open_terminal_in(dir, app.elevated) {
            app.toast.info("Não deu para abrir o terminal");
        }
    }
    ui.tip(term_r, "Abre o terminal nesta pasta");

    rx -= cp_w + 6.0;
    let cp_r = rect(rx, row1_y, cp_w, 26.0);
    if ui.button("insp-cp", cp_r, "Copiar arquivo", false) {
        act(app, false, it, 2);
    }
    ui.tip(cp_r, "Copia o arquivo para colar com Ctrl+V no Explorer (Ctrl+Shift+C)");

    let path_w = (rx - (r.x + pad + 26.0) - 10.0).max(0.0);
    if path_w >= 24.0 {
        let path_r = rect(r.x + pad + 26.0, row1_y, path_w, 26.0);
        ui.c.text_fit_raw(path_r, &path, 12.5, TEXT, Align::Left, Weight::Semibold);
        ui.tip(path_r, &path);
        if ui.hit("insp-path", path_r) {
            copy(app, &path);
            app.toast.info("Caminho copiado");
        }
    }

    // Linha 2: tipo + tamanho (humano + bytes exatos) + data modificada + SHA-256 sob demanda.
    let kind_lbl = item_type_label(it);
    let size_part = if it.dir {
        String::new()
    } else {
        format!(" · {} ({} bytes)", fmt_size(it.size), group(it.size))
    };
    let date_s = fmt_date(it.mtime, off);
    let date_part = if date_s.is_empty() {
        String::new()
    } else {
        format!(" · {}: {date_s}", crate::i18n::tr("Modificado"))
    };
    let meta = format!("{kind_lbl}{size_part}{date_part}");

    // Verifica estado do SHA-256 para o arquivo atual.
    let hash_info = app.find.hash.as_ref().filter(|h| h.path == path).map(|h| match &h.done {
        None => (crate::i18n::tr("Calculando SHA-256…").into_owned(), None, ACCENT),
        Some(Ok(hex)) => (format!("SHA-256: {}…{}", &hex[..16], &hex[hex.len() - 8..]), Some(hex.clone()), OK),
        Some(Err(e)) => (e.clone(), None, WARN),
    });

    if let Some((htext, hex_opt, hcol)) = hash_info {
        let copy_hw = if hex_opt.is_some() { (measure("Copiar hash", 11.5, Weight::Semibold, None).0 + 18.0).max(86.0) } else { 0.0 };
        let h_tw = (measure_raw(&htext, 11.5, Weight::Semibold) + 12.0).min(240.0);
        let right_block = h_tw + if copy_hw > 0.0 { copy_hw + 6.0 } else { 0.0 };
        let meta_w = (r.w - pad * 2.0 - right_block - 12.0).max(120.0);
        ui.c.text_fit_raw(rect(r.x + pad, row2_y, meta_w, 24.0), &meta, 12.0, MUTED, Align::Left, Weight::Regular);
        let hx = r.right() - pad - copy_hw - if copy_hw > 0.0 { 6.0 } else { 0.0 } - h_tw;
        let hr = rect(hx, row2_y, h_tw, 24.0);
        ui.c.text_fit_raw(hr, &htext, 11.5, hcol, Align::Right, Weight::Semibold);
        if let Some(full_hex) = hex_opt {
            ui.tip(hr, &full_hex);
            let btn_r = rect(r.right() - pad - copy_hw, row2_y, copy_hw, 24.0);
            if ui.button_tone("insp-copy-sha", btn_r, "Copiar hash", OK, true) {
                copy(app, &full_hex);
                app.toast.info("SHA-256 copiado");
            }
        }
    } else {
        ui.c.text_fit_raw(rect(r.x + pad, row2_y, (r.w - pad * 2.0).max(120.0), 24.0), &meta, 12.0, MUTED, Align::Left, Weight::Regular);
    }
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    let x = a.x + 28.0;
    let w = (a.w - 56.0).max(320.0);
    if !app.cfg.search_on {
        header(ui, a, "Pesquisar arquivos", "Acha arquivos e pastas pelo nome em todos os discos, enquanto você digita.");
        intro(ui, app, x, w);
        return;
    }

    let opts_w = (measure("Opções", 13.5, Weight::Semibold, None).0 + 30.0).max(108.0);
    let opts_x = a.right() - 28.0 - opts_w;
    let det_w = (measure("Detalhes", 13.5, Weight::Semibold, None).0 + 28.0).max(98.0);
    let det_x = opts_x - 8.0 - det_w;
    let hk_lbl = app.cfg.hk_find.label();
    let hk_chip = if hk_lbl.is_empty() { String::new() } else { format!("{}: {hk_lbl}", crate::i18n::tr("Janelinha")) };
    let hk_w = if hk_chip.is_empty() { 0.0 } else { (measure_raw(&hk_chip, 12.0, Weight::Regular) + 22.0).max(110.0) };
    let head_right = if hk_w > 0.0 && a.w >= 860.0 { det_x - 8.0 - hk_w } else { det_x };
    let room = (a.right() - head_right + 16.0).max(160.0);
    header_room(ui, a, "Pesquisar arquivos", "Acha arquivos e pastas pelo nome em todos os discos, enquanto você digita.", room);

    if hk_w > 0.0 && a.w >= 860.0 {
        let hr = rect(det_x - 8.0 - hk_w, 33.0, hk_w, 30.0);
        ui.c.round(hr, 15.0, CARD);
        ui.c.round_line(hr, 15.0, BORDER, 1.0);
        ui.c.text_fit_raw(hr.inset_xy(10.0, 0.0), &hk_chip, 12.0, TEXT2, Align::Center, Weight::Regular);
        ui.tip(hr, "Atalho global que abre a pesquisa flutuante por cima de qualquer programa.");
    }
    let det_r = rect(det_x, 30.0, det_w, 36.0);
    let det_hit = if app.find.inspector {
        ui.button_tone("find-det", det_r, "Detalhes", ACCENT, true)
    } else {
        ui.button_ex("find-det", det_r, "Detalhes", false, true)
    };
    ui.tip(det_r, "Mostra caminho, tamanho em bytes, data e SHA-256 do item selecionado");
    if det_hit {
        app.find.inspector = !app.find.inspector;
        ui.s.needs_redraw = true;
    }

    let opts_r = rect(opts_x, 30.0, opts_w, 36.0);
    let opts_hit = if app.find_opts {
        ui.button_tone("find-opts", opts_r, "Opções", ACCENT, true)
    } else {
        ui.button_ex("find-opts", opts_r, "Opções", false, true)
    };
    if opts_hit {
        app.find_opts = !app.find_opts;
    }

    app.find.take();
    poll_sha256(app, false);
    if app.find_opts && app.find_drives.is_empty() {
        app.find_drives = crate::sys::mft::drives();
    }
    let top = 92.0;
    let mut y = top + 48.0;
    let opts_h = options_h(app, w);
    let table_y = y + 26.0 + 30.0 + if app.find_opts { opts_h + 12.0 } else { 0.0 };
    let show_insp = app.find.inspector && app.find.file_key(app.find.sel).is_some() && a.h >= 420.0;
    let insp_h = if show_insp { 78.0 } else { 0.0 };
    let table_bottom = a.bottom() - 18.0 - if show_insp { insp_h + 8.0 } else { 0.0 };
    let table_r = rect(x, table_y, w, (table_bottom - table_y).max(140.0));
    let list = rect(table_r.x + 8.0, table_r.y + 38.0, table_r.w - 16.0, (table_r.h - 46.0).max(64.0));
    let page = ((list.h / ROW) as usize).max(1);
    if keys(ui, app, false, page) {
        ui.s.needs_redraw = true;
    }

    // Campo de busca instantânea + botão Limpar quando há texto.
    let mut q = std::mem::take(&mut app.find.q);
    let has_q = !q.is_empty();
    let clear_w = if has_q { (measure("Limpar", 13.0, Weight::Regular, None).0 + 24.0).max(76.0) } else { 0.0 };
    let sb_w = if has_q { (w - clear_w - 8.0).max(180.0) } else { w };
    let sb = rect(x, top, sb_w, 40.0);
    if ui.focused(SEARCH) {
        ui.c.round(sb.inset(-2.0), 11.0, ACCENT.alpha(0.10));
    }
    ui.search(SEARCH, sb, &mut q, "Nome do arquivo, filtro ou cálculo");
    if has_q && ui.button("find-clear", rect(sb.right() + 8.0, top, clear_w, 40.0), "Limpar", false) {
        q.clear();
        app.find.clear();
        crate::ui::focus_on(ui.s, SEARCH);
        ui.s.needs_redraw = true;
    }
    app.find.q = q;
    if ui.s.capturing == 0 && !ui.s.covered() {
        crate::ui::focus_on(ui.s, SEARCH);
    }
    let notify = app.hub.0 as isize;
    app.find.extras(&app.cfg, notify);
    app.find.send(notify, 0);

    // Linha de status + barra de progresso tonal durante indexação + contador de resultados.
    let sv = status_view(app);
    let (status, prog, is_indexing) = (sv.text.as_str(), sv.prog, sv.is_indexing);
    let count = if app.find.cmd || app.find.q.trim().is_empty() || app.find.hits_query != app.find.q {
        String::new()
    } else {
        let shown = if app.find.total > app.find.hits.len() { format!(", mostrando {}", group(app.find.hits.len() as u64)) } else { String::new() };
        format!("{} encontrados{shown} · {} ms", group(app.find.total as u64), app.find.ms)
    };
    let tr_count = crate::i18n::tr(&count);
    let cw = if tr_count.is_empty() { 0.0 } else { (measure_raw(&tr_count, 11.5, Weight::Semibold) + 18.0).max(28.0) };
    let status_max_w = (w - cw - if prog.is_some() { 164.0 } else { 12.0 }).max(100.0);
    let status_tr = crate::i18n::tr(status);
    let status_tw = measure_raw(&status_tr, 12.5, Weight::Regular).min(status_max_w);
    ui.c.text_fit_raw(
        rect(x + 2.0, y, status_max_w, 22.0),
        &status_tr,
        12.5,
        if is_indexing { ACCENT } else { MUTED },
        Align::Left,
        if is_indexing { Weight::Semibold } else { Weight::Regular },
    );
    if let Some(frac) = prog {
        let bx = x + 2.0 + status_tw + 12.0;
        let max_bw = (x + w - cw - 12.0 - bx).min(150.0);
        if max_bw >= 60.0 {
            ui.progress_bar(rect(bx, y + 8.0, max_bw, 6.0), frac, ACCENT);
        }
    }
    if !tr_count.is_empty() {
        ui.badge_raw(x + w - cw, y, 22.0, &tr_count, ACCENT);
    }
    y += 26.0;

    // Pílulas rápidas de dicas de sintaxe (ext:, tipo:, pasta:, size:, dm:, vazio:, duplicados:, *.mp4, !, >).
    let mut sx = x;
    let hint_lbl = crate::i18n::tr("Sintaxe:");
    let hl_w = measure_raw(&hint_lbl, 11.5, Weight::Semibold) + 8.0;
    ui.c.text_raw(rect(sx, y + 1.0, hl_w, 24.0), &hint_lbl, 11.5, MUTED, Align::Left, Weight::Semibold);
    sx += hl_w;
    let mut chips_spec: Vec<(&str, &str, &str)> = vec![
        ("ext:", "ext:", "Filtra por extensão, ex.: ext:pdf|docx"),
        ("tipo:", "tipo:video", "Filtra por categoria: video, imagem, audio, doc, codigo, compactado, exe"),
        ("pasta:", "pasta:", "Mostra apenas pastas"),
        ("size:", "size:>100mb", "Filtra por tamanho, ex.: size:>100mb ou size:10mb..500mb"),
        ("dm:", "dm:7d", "Filtra por data, ex.: dm:hoje, dm:7d, dm:2026 ou dm:>2026-01-01"),
        ("vazio:", "vazio:", "Encontra arquivos vazios (0 bytes)"),
        ("duplicados:", "duplicados:", "Agrupa arquivos com mesmo nome e tamanho"),
        ("*.mp4", "*.mp4", "Busca com curinga no nome"),
        ("!", "!", "Exclui uma palavra, ex.: !temp"),
    ];
    if app.cfg.search_cmds {
        chips_spec.push((">", ">", "Executa comando no PowerShell ou CMD"));
    }
    for (lbl, tok, tip) in chips_spec {
        let pw = Ui::pill_chip_raw_w(lbl);
        if sx + pw > x + w {
            break;
        }
        let cr = rect(sx, y + 1.0, pw, 24.0);
        let active = syntax_chip_active(&app.find.q, tok);
        if ui.pill_chip_raw(&format!("find-syn-{tok}"), cr, lbl, active, ACCENT) {
            apply_syntax_chip(&mut app.find.q, tok);
            app.find.sel = 0;
            crate::ui::focus_on(ui.s, SEARCH);
            ui.s.needs_redraw = true;
        }
        ui.tip(cr, tip);
        sx += pw + 6.0;
    }
    y += 30.0;

    if app.find_opts {
        options(ui, app, rect(x, y, w, opts_h));
    }

    // Cartão da tabela de resultados.
    ui.card(table_r);
    let hdr_y = table_r.y + 6.0;
    let menu_col_w = 28.0;
    let size_w = 88.0;
    let date_w = 132.0;
    let inner_w = (table_r.w - 16.0).max(240.0);
    let name_w = ((inner_w - size_w - date_w - menu_col_w - 36.0) * 0.44).max(120.0);
    let folder_w = (inner_w - name_w - size_w - date_w - menu_col_w - 36.0).max(100.0);
    let cols = [
        (Sort::Name, "Nome", rect(table_r.x + 16.0, hdr_y, name_w, 28.0), false),
        (Sort::Folder, "Pasta", rect(table_r.x + 24.0 + name_w, hdr_y, folder_w, 28.0), false),
        (Sort::Size, "Tamanho", rect(table_r.right() - menu_col_w - date_w - size_w - 22.0, hdr_y, size_w, 28.0), true),
        (Sort::Date, "Modificado", rect(table_r.right() - menu_col_w - date_w - 12.0, hdr_y, date_w, 28.0), true),
    ];
    for (sort, label, r, right) in cols {
        let on = app.find.sort == sort;
        let text = if on { format!("{label} {}", if app.find.desc { "↓" } else { "↑" }) } else { label.to_string() };
        let hover = ui.is_hover(r);
        ui.c.text_fit(r, &text, 12.5, if on { ACCENT } else if hover { TEXT } else { MUTED }, if right { Align::Right } else { Align::Left }, Weight::Semibold);
        if ui.hit(&format!("find-col-{label}"), r) {
            let first_desc = matches!(sort, Sort::Size | Sort::Date);
            if !on {
                app.find.sort = sort;
                app.find.desc = first_desc;
            } else if app.find.desc == first_desc {
                app.find.desc = !first_desc;
            } else {
                app.find.sort = Sort::Best;
                app.find.desc = false;
            }
            ui.s.needs_redraw = true;
        }
    }
    ui.c.fill(rect(table_r.x + 8.0, table_r.y + 35.0, table_r.w - 16.0, 1.0), LINE);

    let n = app.find.rows();
    if n == 0 {
        empty_hint(ui, rect(list.x + 10.0, list.y + 10.0, (list.w - 20.0).max(120.0), (list.h - 20.0).max(40.0)), app, &app.find, sv.all_unready);
        menu(ui, app, false);
        return;
    }
    if std::mem::take(&mut app.find.reset) {
        ui.set_scroll("find-list", 0.0);
    }
    if std::mem::take(&mut app.find.follow) {
        let sy = ui.scroll_y_of("find-list");
        let ry = app.find.sel as f32 * ROW;
        if ry < sy {
            ui.set_scroll("find-list", ry);
        } else if ry + ROW > sy + list.h {
            ui.set_scroll("find-list", ry + ROW - list.h);
        }
    }
    ui.begin_rows("find-list", list, n as f32 * ROW);
    let first = (ui.scroll_y() / ROW) as usize;
    let last = (first + page + 2).min(n);
    let rows: Vec<Row> = (first..last).filter_map(|i| app.find.row(i)).collect();
    let keys_shown: Vec<u64> = rows.iter().filter_map(|r| if let Row::File(j) = r { app.find.hits.get(*j).copied() } else { None }).collect();
    let mut items = index::items(&keys_shown).into_iter().zip(keys_shown);
    let off = local_offset();
    let dbl = std::time::Duration::from_millis(unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime() } as u64);
    let tab = app.find.tab_row();
    let [c0, c1, c2, c3] = cols.map(|c| c.2);
    for (j, row) in rows.iter().enumerate() {
        let i = first + j;
        let r = rect(list.x, list.y + i as f32 * ROW, list.w, ROW - 2.0);
        let sel = i == app.find.sel;
        let hov = ui.is_hover(r);
        if sel {
            ui.c.round(r, 8.0, CARD2);
            ui.c.round_line(r, 8.0, ACCENT.alpha(0.38), 1.0);
            ui.c.round(rect(r.x + 1.0, r.y + 6.0, 3.0, r.h - 12.0), 1.5, ACCENT);
        } else if hov {
            ui.c.round(r, 8.0, CARD2.alpha(0.72));
            ui.c.round_line(r, 8.0, BORDER2.alpha(0.55), 1.0);
        }
        let Row::File(_) = row else {
            let Some(e) = app.find.extra(*row).cloned() else { continue };
            let v = view(&e, &app.find.q, tab == Some(i));
            draw_icon(ui, &v, rect(r.x + 10.0, r.y + (r.h - 20.0) / 2.0, 20.0, 20.0));
            label(ui, rect(c0.x + 26.0, r.y, (c0.w - 26.0).max(40.0), r.h), &v.title, v.title_raw, 13.5, if sel { WHITE } else { TEXT }, Align::Left, Weight::Semibold);
            label(ui, rect(c1.x, r.y, c1.w, r.h), &v.sub, v.sub_raw, 12.5, TEXT2, Align::Left, Weight::Regular);
            if !v.side.is_empty() {
                let sw = (measure(&v.side, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
                let sc = match e {
                    Extra::Calc(_) => OK,
                    Extra::Web(k) if ENGINES[k].ai => VIOLET,
                    _ => ACCENT,
                };
                ui.badge(r.right() - sw - 8.0, r.y + (r.h - 20.0) / 2.0, 20.0, &v.side, sc);
            }
            let k = u64::MAX - i as u64;
            if ui.hit(&format!("find-r{i}"), r) {
                if matches!(e, Extra::Calc(_)) || app.find.click.is_some_and(|(ck, t)| ck == k && t.elapsed() <= dbl) {
                    app.find.click = None;
                    act_extra(app, false, i, false, false);
                } else {
                    app.find.sel = i;
                    app.find.sel_key = None;
                    app.find.click = Some((k, Instant::now()));
                }
                ui.s.needs_redraw = true;
            }
            continue;
        };
        let Some((it, k)) = items.next() else { continue };
        let Some(it) = it else {
            ui.c.text(rect(r.x + 38.0, r.y, r.w - 48.0, r.h), "Apagado ou movido", 13.0, MUTED, Align::Left, Weight::Regular);
            continue;
        };
        let path = it.path();
        ui.kind_icon(&path, &it.name, it.dir, rect(r.x + 10.0, r.y + (r.h - 20.0) / 2.0, 20.0, 20.0));
        ui.c.text_raw(rect(c0.x + 26.0, r.y, (c0.w - 26.0).max(40.0), r.h), &it.name, 13.5, if sel { WHITE } else { TEXT }, Align::Left, if sel { Weight::Semibold } else { Weight::Regular });
        ui.c.text_raw(rect(c1.x, r.y, c1.w, r.h), &it.folder, 12.5, TEXT2, Align::Left, Weight::Regular);
        if it.dir {
            ui.c.text(rect(c2.x, r.y, c2.w, r.h), "Pasta", 12.5, MUTED, Align::Right, Weight::Regular);
        } else {
            ui.c.text_raw(rect(c2.x, r.y, c2.w, r.h), &fmt_size(it.size), 12.5, MUTED, Align::Right, Weight::Regular);
        }
        ui.c.text_raw(rect(c3.x, r.y, c3.w, r.h), &fmt_date(it.mtime, off), 12.5, MUTED, Align::Right, Weight::Regular);

        let mbtn = rect(r.right() - 26.0, r.y + (r.h - 24.0) / 2.0, 22.0, 24.0);
        let mhov = ui.is_hover(mbtn);
        if sel || hov || mhov {
            if mhov {
                ui.c.round(mbtn, 6.0, BORDER);
            }
            ui.c.text_raw(mbtn, "⋮", 13.5, if mhov { TEXT } else { MUTED }, Align::Center, Weight::Semibold);
        }
        let mut opened_menu = false;
        if ui.hit_as(&format!("find-m{i}"), mbtn, "Ações", crate::ui::a11y::Role::Button, None) {
            open_menu(ui, &mut app.find, i, k, it.dir);
            opened_menu = true;
        }
        let row_hit_r = rect(r.x, r.y, (mbtn.x - r.x - 2.0).max(40.0), r.h);
        if !opened_menu && ui.hit(&format!("find-r{i}"), row_hit_r) {
            let again = app.find.click.is_some_and(|(ck, t)| ck == k && t.elapsed() <= dbl);
            if again {
                app.find.click = None;
                open(&path);
            } else {
                app.find.sel = i;
                app.find.sel_key = Some(k);
                app.find.click = Some((k, Instant::now()));
            }
            ui.s.needs_redraw = true;
        }
        if ui.right_hit(r) {
            open_menu(ui, &mut app.find, i, k, it.dir);
        }
    }
    ui.end_scroll();
    if show_insp {
        if let Some(it) = app.find.selected() {
            draw_inspector(ui, app, &it, rect(x, table_r.bottom() + 8.0, w, insp_h), off);
        }
    }
    menu(ui, app, false);
}

/// Altura da janelinha para o que ela mostra agora.
pub fn pop_height(app: &App) -> f32 {
    let n = app.pop.rows();
    let rows = if app.pop.q.trim().is_empty() {
        0.0
    } else if n == 0 {
        1.0
    } else {
        n.min(POP_ROWS) as f32
    };
    POP_TOP + rows * POP_ROW + POP_FOOT + if rows > 0.0 { 6.0 } else { 0.0 }
}

pub fn draw_popup(ui: &mut Ui, app: &mut App, t: Rect) {
    app.pop.take();
    poll_sha256(app, true);
    if keys(ui, app, true, POP_ROWS) {
        ui.s.needs_redraw = true;
    }
    // Estética obsidiana alinhada à paleta Ctrl+K (sem gradiente arco-íris).
    ui.c.fill(t, rgb(0x141923));
    ui.c.round_line(t, 10.0, BORDER2, 1.0);
    ui.c.round_grad_h(
        rect(t.x + 14.0, t.y + 1.0, (t.w - 28.0).max(40.0), 2.0),
        1.0,
        &[(0.0, ACCENT_DEEP.alpha(0.20)), (0.5, ACCENT.alpha(0.78)), (1.0, ACCENT_DEEP.alpha(0.20))],
    );

    let esc_w = 46.0;
    let psb = rect(t.x + 14.0, t.y + 12.0, (t.w - 28.0 - esc_w - 8.0).max(160.0), 40.0);
    if ui.focused(POP_SEARCH) {
        ui.c.round(psb.inset(-2.0), 11.0, ACCENT.alpha(0.10));
    }
    let mut q = std::mem::take(&mut app.pop.q);
    ui.search(POP_SEARCH, psb, &mut q, "Pesquisar arquivos, pastas ou cálculos");
    app.pop.q = q;
    let esc_r = rect(psb.right() + 8.0, t.y + 16.0, esc_w, 32.0);
    if ui.button("pop-esc", esc_r, "Esc", false) {
        app.close_find();
        return;
    }
    if !ui.s.covered() {
        crate::ui::focus_on(ui.s, POP_SEARCH);
    }
    let notify = app.hub.0 as isize;
    app.pop.extras(&app.cfg, notify);
    app.pop.send(notify, 1);
    if ui.s.wheel != 0.0 {
        let s = app.pop.sel as isize - ui.s.wheel.signum() as isize;
        app.pop.select(s);
    }
    let foot = rect(t.x + 16.0, t.bottom() - POP_FOOT, t.w - 32.0, POP_FOOT - 6.0);
    let n = app.pop.rows();
    let sv = status_view(app);
    let busy = sv.busy;
    if !app.pop.q.trim().is_empty() && n == 0 {
        let msg = if app.pop.cmd {
            if cmd_line(&app.pop.q).is_empty() { "Digite um comando do PowerShell ou do CMD.".to_string() } else { String::new() }
        } else if busy && sv.all_unready {
            sv.text.clone()
        } else if app.pop.hits_query != app.pop.q {
            String::new()
        } else {
            "Nada encontrado.".to_string()
        };
        ui.c.text_fit(rect(t.x + 24.0, t.y + POP_TOP, t.w - 48.0, POP_ROW), &msg, 13.5, MUTED, Align::Left, Weight::Regular);
    }
    // A janela mostra até oito linhas e rola junto com a seleção.
    let first = app.pop.sel.saturating_sub(POP_ROWS - 1).min(n.saturating_sub(POP_ROWS));
    let last = (first + POP_ROWS).min(n);
    let rows: Vec<Row> = (first..last).filter_map(|i| app.pop.row(i)).collect();
    let keys_shown: Vec<u64> = rows.iter().filter_map(|r| if let Row::File(j) = r { app.pop.hits.get(*j).copied() } else { None }).collect();
    let mut items = index::items(&keys_shown).into_iter().zip(keys_shown);
    let off = local_offset();
    let tab = app.pop.tab_row();
    let mut pick = None;
    let mut pick_extra = None;
    let side = 150.0;
    for (j, row) in rows.iter().enumerate() {
        let i = first + j;
        let r = rect(t.x + 10.0, t.y + POP_TOP + j as f32 * POP_ROW, t.w - 20.0, POP_ROW - 4.0);
        let active = i == app.pop.sel;
        if active {
            ui.c.round(r, 9.0, CARD);
            ui.c.round_line(r, 9.0, ACCENT.alpha(0.45), 1.0);
            ui.c.round(rect(r.x + 1.0, r.y + 9.0, 3.0, r.h - 18.0), 1.5, ACCENT);
        } else if ui.is_hover(r) {
            ui.c.round(r, 9.0, CARD.alpha(0.75));
            ui.c.round_line(r, 9.0, BORDER.alpha(0.6), 1.0);
        }
        let ib = rect(r.x + 12.0, r.y + (r.h - 30.0) / 2.0, 30.0, 30.0);
        ui.c.round(ib, 7.0, if active { ACCENT.alpha(0.14) } else { BG });
        ui.c.round_line(ib, 7.0, if active { ACCENT.alpha(0.32) } else { BORDER }, 1.0);

        let Row::File(_) = row else {
            let Some(e) = app.pop.extra(*row).cloned() else { continue };
            let v = view(&e, &app.pop.q, tab == Some(i));
            draw_icon(ui, &v, rect(ib.x + 4.0, ib.y + 4.0, 22.0, 22.0));
            let badge_w = if v.side.is_empty() { 0.0 } else { (measure(&v.side, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0) + 12.0 };
            let tw = (r.w - 54.0 - badge_w - 14.0).max(80.0);
            label(ui, rect(r.x + 52.0, r.y + 5.0, tw, 20.0), &v.title, v.title_raw, 14.5, if active { WHITE } else { TEXT }, Align::Left, Weight::Semibold);
            label(ui, rect(r.x + 52.0, r.y + 25.0, tw, 17.0), &v.sub, v.sub_raw, 12.0, MUTED, Align::Left, Weight::Regular);
            if !v.side.is_empty() {
                let sw = (measure(&v.side, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
                let sc = match e {
                    Extra::Calc(_) => OK,
                    Extra::Web(k) if ENGINES[k].ai => VIOLET,
                    _ => ACCENT,
                };
                ui.badge(r.right() - sw - 10.0, r.y + (r.h - 22.0) / 2.0, 22.0, &v.side, sc);
            }
            if ui.hit(&format!("pop-r{i}"), r) {
                pick_extra = Some(i);
            }
            continue;
        };
        let Some((it, k)) = items.next() else { continue };
        let Some(it) = it else {
            ui.c.text(rect(r.x + 52.0, r.y, r.w - 68.0, r.h), "Apagado ou movido", 13.0, MUTED, Align::Left, Weight::Regular);
            continue;
        };
        let path = it.path();
        ui.kind_icon(&path, &it.name, it.dir, rect(ib.x + 4.0, ib.y + 4.0, 22.0, 22.0));
        let tw = (r.w - 52.0 - side - 14.0).max(80.0);
        ui.c.text_raw(rect(r.x + 52.0, r.y + 5.0, tw, 20.0), &it.name, 14.5, if active { WHITE } else { TEXT }, Align::Left, Weight::Semibold);
        ui.c.text_raw(rect(r.x + 52.0, r.y + 25.0, tw, 17.0), &it.folder, 12.0, MUTED, Align::Left, Weight::Regular);
        let info = if it.dir { "Pasta".to_string() } else { fmt_size(it.size) };
        ui.c.text(rect(r.right() - side - 12.0, r.y + 5.0, side, 20.0), &info, 12.0, TEXT2, Align::Right, Weight::Regular);
        ui.c.text_raw(rect(r.right() - side - 12.0, r.y + 25.0, side, 17.0), &fmt_date(it.mtime, off), 11.5, MUTED, Align::Right, Weight::Regular);
        if ui.hit(&format!("pop-r{i}"), r) {
            pick = Some(path.clone());
        }
        if ui.right_hit(r) {
            open_menu(ui, &mut app.pop, i, k, it.dir);
        }
    }
    ui.c.fill(rect(t.x + 12.0, foot.y - 4.0, t.w - 24.0, 1.0), LINE);
    let sel_row = app.pop.row(app.pop.sel);
    let hint = match sel_row.and_then(|r| app.pop.extra(r)) {
        _ if n == 0 && app.cfg.search_cmds && !app.pop.cmd => "> comando · tipo:video · ext:pdf|docx · size:>100mb · 16 gb in mib",
        _ if n == 0 => "tipo:video · ext:pdf|docx · size:>100mb · dm:7d · vazio: · 16 gb in mib",
        Some(Extra::Calc(_)) => "Enter ou clique copia o resultado",
        Some(Extra::App(_)) => "Enter abre · Ctrl+Shift+Enter como administrador · Ctrl+Enter mostra na pasta",
        Some(Extra::Web(_)) => "Enter abre · Ctrl+C copia o texto",
        Some(Extra::Run(_)) => "Enter roda · Ctrl+Shift+Enter como administrador · Tab completa",
        Some(Extra::Sug(_)) => "Enter ou Tab completa · Esc fecha",
        None => "Enter abre · Ctrl+Shift+C copia arquivo · Ctrl+Enter mostra na pasta · Ctrl+C caminho",
    };
    let count = if app.pop.cmd {
        if cmds::count().is_none() { "Lendo a lista de comandos…".to_string() } else { String::new() }
    } else if let Some(Row::File(j)) = sel_row {
        format!("{} / {}", group(j as u64 + 1), group(app.pop.total as u64))
    } else if app.pop.total > 0 {
        format!("{} arquivos", group(app.pop.total as u64))
    } else if busy {
        sv.text.clone()
    } else {
        String::new()
    };
    let count_wt = if !app.pop.cmd && app.pop.total > 0 { Weight::Semibold } else { Weight::Regular };
    let cw = if count.is_empty() { 0.0 } else { (measure(&crate::i18n::tr(&count), 12.0, count_wt, None).0 + 10.0).min(foot.w * 0.4) };
    ui.c.text_fit(rect(foot.x, foot.y, (foot.w - cw - 12.0).max(80.0), foot.h), hint, 12.0, MUTED, Align::Left, Weight::Regular);
    let count_col = if !app.pop.cmd && app.pop.total > 0 { ACCENT } else { MUTED };
    ui.c.text_fit(rect(foot.right() - cw, foot.y, cw, foot.h), &count, 12.0, count_col, Align::Right, count_wt);
    menu(ui, app, true);
    if let Some(i) = pick_extra {
        app.pop.sel = i;
        if act_extra(app, true, i, false, false) {
            app.close_find();
        }
        ui.s.needs_redraw = true;
    }
    if let Some(p) = pick {
        open(&p);
        app.close_find();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn syntax_chips_toggle_and_append_cleanly() {
        let mut q = String::new();
        apply_syntax_chip(&mut q, "ext:");
        assert_eq!(q, "ext:");
        assert!(syntax_chip_active(&q, "ext:"));

        apply_syntax_chip(&mut q, "ext:");
        assert!(q.is_empty());

        q = "prisma".into();
        apply_syntax_chip(&mut q, "!");
        assert_eq!(q, "prisma !");
        assert!(syntax_chip_active(&q, "!"));

        apply_syntax_chip(&mut q, ">");
        assert_eq!(q, "> ");
        assert!(syntax_chip_active(&q, ">"));
        apply_syntax_chip(&mut q, ">");
        assert!(q.is_empty());

        apply_syntax_chip(&mut q, "size:>100mb");
        assert_eq!(q, "size:>100mb");
        assert!(syntax_chip_active(&q, "size:>100mb"));
        apply_syntax_chip(&mut q, "dm:7d");
        assert_eq!(q, "size:>100mb dm:7d");
        assert!(syntax_chip_active(&q, "dm:7d"));

        apply_syntax_chip(&mut q, "tipo:video");
        assert!(syntax_chip_active(&q, "tipo:video"));
        apply_syntax_chip(&mut q, "vazio:");
        assert!(syntax_chip_active(&q, "vazio:"));
        apply_syntax_chip(&mut q, "duplicados:");
        assert!(syntax_chip_active(&q, "duplicados:"));
    }

    #[test]
    fn inline_calc_arithmetic_precedence_and_radix() {
        assert_eq!(eval_calc("2 + 3 * 4").unwrap().copy_val, "14");
        assert_eq!(eval_calc("(2 + 3) * 4").unwrap().copy_val, "20");
        assert_eq!(eval_calc("2^10").unwrap().copy_val, "1024");
        assert_eq!(eval_calc("2^3^2").unwrap().copy_val, "512");
        assert_eq!(eval_calc("10 % 3").unwrap().copy_val, "1");
        assert_eq!(eval_calc("-5 + 2").unwrap().copy_val, "-3");
        assert_eq!(eval_calc("3,5 * 2").unwrap().copy_val, "7");

        let hex = eval_calc("0xff").unwrap();
        assert_eq!(hex.copy_val, "255");
        assert!(hex.subtitle.contains("0xFF") && hex.subtitle.contains("0b11111111"));

        assert_eq!(eval_calc("0b1010 + 0x10").unwrap().copy_val, "26");
        assert_eq!(eval_calc("255 in hex").unwrap().copy_val, "0xFF");
        assert_eq!(eval_calc("255 em bin").unwrap().copy_val, "0b11111111");
        assert_eq!(eval_calc("255 EM BINÁRIO").unwrap().copy_val, "0b11111111");
        assert_eq!(eval_calc("0xff to dec").unwrap().copy_val, "255");
        // Precisão exata de 64 bits em literais e conversões de base (sem truncamento f64 > 2^53).
        assert_eq!(eval_calc("0x1000000000000005").unwrap().copy_val, "1152921504606846981");
        assert_eq!(eval_calc("0x1000000000000005 in dec").unwrap().copy_val, "1152921504606846981");
        assert_eq!(eval_calc("18446744073709551615 in hex").unwrap().copy_val, "0xFFFFFFFFFFFFFFFF");
        // 2^64 derivado de f64 excede precisão inteira de 53 bits e não deve saturar em u64::MAX.
        assert!(eval_calc("2^64 in hex").is_none());
        // Evita "-0" para negativos minúsculos arredondados para zero.
        assert_eq!(eval_calc("-0.0000001 + 0").unwrap().copy_val, "0");
    }

    #[test]
    fn inline_calc_storage_unit_conversions() {
        assert_eq!(eval_calc("1 gib in mib").unwrap().copy_val, "1024 MiB");
        assert_eq!(eval_calc("1 gb in mb").unwrap().copy_val, "1000 MB");
        assert_eq!(eval_calc("16 gb in mib").unwrap().copy_val, "15258.7891 MiB");
        assert_eq!(eval_calc("4096 mib to gb").unwrap().copy_val, "4.295 GB");
        assert_eq!(eval_calc("500 mb em gib").unwrap().copy_val, "0.4657 GiB");
        assert_eq!(eval_calc("2*1024 kib para mib").unwrap().copy_val, "2 MiB");
    }

    #[test]
    fn inline_calc_rejects_div_zero_overflow_and_normal_filenames() {
        assert!(eval_calc("1 / 0").is_none());
        assert!(eval_calc("10 % 0").is_none());
        assert!(eval_calc("10^400").is_none());
        assert!(eval_calc("2^2000").is_none());
        assert!(eval_calc("(2 + 3").is_none());
        assert!(eval_calc(&"(".repeat(80)).is_none());

        // Nomes de arquivos comuns, datas ISO, versões e filtros não podem disparar a calculadora.
        for non_calc in [
            "win32-x64.exe",
            "prisma-v3.1.2.zip",
            "2026-06-15",
            "2026",
            "1.2.3",
            "ext:pdf",
            "size:>100mb",
            "dm:7d",
            "*.mp4",
            "docs\\2+2.txt",
            "10px + 2",
        ] {
            assert!(eval_calc(non_calc).is_none(), "não deve disparar para {non_calc:?}");
        }
    }

    #[test]
    fn hdrop_payload_matches_windows_dropfiles_layout() {
        let raw = build_hdrop_bytes(&[r"C:\Temp\a.txt"]);
        // Cabeçalho DROPFILES de 20 bytes: pFiles=20, pt=(0,0), fNC=0, fWide=1.
        assert_eq!(u32::from_le_bytes(raw[0..4].try_into().unwrap()), 20);
        assert_eq!(u32::from_le_bytes(raw[16..20].try_into().unwrap()), 1);
        let units: Vec<u16> = raw[20..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        // Termina em duplo zero UTF-16 (\0\0).
        assert!(units.ends_with(&[0, 0]));
        let decoded = String::from_utf16(&units[..units.len() - 2]).unwrap();
        assert_eq!(decoded, r"C:\Temp\a.txt");
    }
}

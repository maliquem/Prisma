//! Discos e redes: tudo que está ligado no PC, com saúde dos discos e as ferramentas do Windows
//! (CHKDSK, formatar, partições e letra).

use super::*;
use crate::sys::disks::{self, Health, Job, Level, Volume, FILE_SYSTEMS};
use std::cell::RefCell;
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Repair,
    Format,
    Letter,
    Resize,
    Delete,
    Create,
}

/// Janela de confirmação aberta: o pedido e o que a pessoa preenche nela.
struct Sheet {
    kind: Kind,
    vol: Volume,
    disk: u32,
    disk_name: String,
    fs: usize,
    label: String,
    quick: bool,
    sectors: bool,
    /// GB digitados (Redimensionar e Criar partição).
    size: String,
    /// Letras livres para Trocar letra; a opção depois delas é "Sem letra".
    letters: Vec<char>,
    to: usize,
    /// A letra digitada para confirmar formatar e apagar.
    typed: String,
}

impl Sheet {
    /// O pedido do que está preenchido; None com tamanho que não é número.
    fn job(&self) -> Option<Job> {
        let letter = self.vol.letter;
        let size = self.size.trim();
        Some(match self.kind {
            Kind::Repair => Job::Repair { letter, sectors: self.sectors },
            Kind::Format => Job::Format { letter, fs: self.fs, label: self.label.trim().to_string(), quick: self.quick },
            Kind::Letter => Job::Letter { letter, to: self.letters.get(self.to).copied() },
            Kind::Resize => Job::Resize { letter, gb: size.parse().ok()? },
            Kind::Delete => Job::Delete(letter),
            Kind::Create => Job::Create { disk: self.disk, gb: if size.is_empty() { None } else { Some(size.parse().ok()?) }, fs: self.fs, label: self.label.trim().to_string() },
        })
    }

    /// Em português: a tradução vem ao desenhar.
    fn title(&self) -> String {
        let v = vol_name(&self.vol);
        match self.kind {
            Kind::Repair => format!("Reparar {v}"),
            Kind::Format => format!("Formatar {v}"),
            Kind::Letter => format!("Trocar a letra de {v}"),
            Kind::Resize => format!("Redimensionar {v}"),
            Kind::Delete => format!("Apagar a partição {v}"),
            Kind::Create => format!("Criar partição em {}", self.disk_name),
        }
    }
}

/// Um pedido rodando (ou terminado) no PowerShell como administrador.
struct Running {
    title: String,
    job: Job,
    log: PathBuf,
    /// Até onde o log já foi lido.
    pos: usize,
    p: disks::Progress,
    at: Instant,
    read: Instant,
}

#[derive(Default)]
struct St {
    /// 0 Saúde, 1 Ferramentas.
    view: usize,
    /// Volume escolhido no disco.
    vol: usize,
    sheet: Option<Sheet>,
    run: Option<Running>,
}

thread_local! {
    static ST: RefCell<St> = RefCell::new(St::default());
}

fn vol_name(v: &Volume) -> String {
    if v.label.is_empty() {
        format!("{}:", v.letter)
    } else {
        format!("{}: ({})", v.letter, v.label)
    }
}

/// A letra do Windows e as letras do disco onde ele está.
fn system_letters(list: &[disks::Disk]) -> (char, Vec<char>) {
    let win = crate::sys::windows_dir().to_string_lossy().chars().next().unwrap_or('C').to_ascii_uppercase();
    let sys = list.iter().find(|d| d.volumes.iter().any(|v| v.letter == win)).map_or(vec![win], |d| d.volumes.iter().map(|v| v.letter).collect());
    (win, sys)
}

/// O Prisma (o .exe ou a pasta de dados) está no volume.
fn prisma_on(letter: char) -> bool {
    [std::env::current_exe().unwrap_or_default(), crate::config::data_dir()].iter().any(|p| p.to_string_lossy().chars().next().is_some_and(|c| c.eq_ignore_ascii_case(&letter)))
}

fn level_color(l: Level) -> Color {
    match l {
        Level::Good => OK,
        Level::Warn => WARN,
        Level::Risk => REC,
        Level::Unknown => MUTED,
    }
}

fn temp_color(t: i32, nvme: bool) -> Color {
    let (warn, crit) = if nvme { (65, 75) } else { (50, 60) };
    if t >= crit {
        REC
    } else if t >= warn {
        WARN
    } else {
        ACCENT
    }
}

fn level_name(l: Level) -> &'static str {
    match l {
        Level::Good => "Bom",
        Level::Warn => "Atenção",
        Level::Risk => "Risco",
        Level::Unknown => "Sem dados",
    }
}

fn fmt_size(b: u64) -> String {
    if b >= 1_000_000_000_000 {
        format!("{:.1} TB", b as f64 / 1e12).replace('.', crate::i18n::comma())
    } else {
        format!("{} GB", b / 1_000_000_000)
    }
}

fn fmt_hours(h: u64) -> String {
    if h >= 24 * 365 {
        format!("{h} h ({:.1} anos)", h as f64 / (24.0 * 365.0)).replace('.', crate::i18n::comma())
    } else {
        format!("{h} h")
    }
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    if ST.with(|s| s.borrow().sheet.is_some()) {
        ui.block();
    }
    const TABS: [&str; 2] = ["Discos", "Redes"];
    let seg_w = Ui::segment_width(&TABS);
    header_room(ui, a, "Discos e redes", "Tudo que está ligado no PC, em tempo real.", seg_w + 44.0);
    let mut tab = app.store_tab as usize;
    if ui.segment("st-tab", a.right() - 28.0 - seg_w, 28.0, 34.0, &TABS, &mut tab) {
        app.store_tab = tab as u8;
    }
    // Só recolhe a leitura que o refresh disparou: sem disco nenhum, chamar sempre leria a cada quadro.
    if app.disk_load.is_some() {
        app.load_disks_bg();
    }
    if app.disk_load.is_some() {
        let card = rect(a.x + 28.0, 86.0, a.w - 56.0, 120.0);
        ui.card(card);
        ui.c.text(card, "Lendo os discos e as redes…", 14.5, MUTED, Align::Center, Weight::Regular);
        return;
    }
    if app.store_tab == 0 {
        draw_disks(ui, app, a);
    } else {
        draw_nets(ui, app, a);
    }
}

fn draw_disks(ui: &mut Ui, app: &mut App, a: Rect) {
    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let health = app.health.lock().unwrap().clone();

    // Faixa superior de KPIs de armazenamento e saúde SMART
    let kpi_y = 86.0;
    let kpi_h = 76.0;
    let ssd_n = app.disks.iter().filter(|d| d.ssd).count();
    let hd_n = app.disks.len().saturating_sub(ssd_n);
    let mut risk_n = 0usize;
    let mut warn_n = 0usize;
    let mut good_n = 0usize;
    let mut total_cap = 0u64;
    let mut total_free = 0u64;
    let mut sum_read = 0u64;
    let mut sum_write = 0u64;
    let mut max_active = 0.0f32;
    for d in &app.disks {
        match health.get(&d.number).map_or(Level::Unknown, |h| h.level) {
            Level::Risk => risk_n += 1,
            Level::Warn => warn_n += 1,
            Level::Good => good_n += 1,
            Level::Unknown => {}
        }
        for v in &d.volumes {
            total_cap += v.total;
            total_free += v.free;
        }
        sum_read += d.read;
        sum_write += d.write;
        max_active = max_active.max(d.active);
    }
    let (smart_val, smart_sub, smart_col) = if risk_n > 0 {
        (format!("{risk_n} {}", crate::i18n::tr("em risco")), crate::i18n::tr("Verifique a saúde SMART").into_owned(), REC)
    } else if warn_n > 0 {
        (format!("{warn_n} {}", crate::i18n::tr("em atenção")), crate::i18n::tr("Confira os atributos SMART").into_owned(), WARN)
    } else if good_n > 0 {
        (crate::i18n::tr("Íntegro").into_owned(), format!("{good_n} / {} {}", app.disks.len(), crate::i18n::tr("saudáveis")), OK)
    } else {
        (crate::i18n::tr("Sem dados").into_owned(), crate::i18n::tr("Aguardando leitura SMART").into_owned(), MUTED)
    };
    let used_ratio = if total_cap > 0 { 1.0 - total_free as f32 / total_cap as f32 } else { 0.0 };
    let cap_col = if used_ratio > 0.92 { REC } else if used_ratio > 0.80 { WARN } else { ACCENT };
    let kpi_w = (w - 36.0) / 4.0;
    let kpi_items = [
        ("Discos físicos", app.disks.len().to_string(), format!("{ssd_n} SSD · {hd_n} HD"), ACCENT),
        ("Saúde SMART", smart_val, smart_sub, smart_col),
        ("Espaço livre", fmt_size(total_free), format!("{} {}", crate::i18n::tr("de"), fmt_size(total_cap)), cap_col),
        ("Atividade ao vivo", format!("{} {:.0}%", crate::i18n::tr("Ativo"), max_active), format!("Ler {} · Gravar {}", fmt_rate(sum_read), fmt_rate(sum_write)), ACCENT),
    ];
    for (i, (lbl, val, sub, col)) in kpi_items.iter().enumerate() {
        ui.kpi_card(rect(x + i as f32 * (kpi_w + 12.0), kpi_y, kpi_w, kpi_h), lbl, val, sub, *col);
    }

    let top = kpi_y + kpi_h + 12.0;
    let h = (a.h - top - 20.0).max(220.0);
    let rw = if w < 900.0 { 304.0 } else { 334.0 };
    let lw = (w - rw - 12.0).max(360.0);

    let list = rect(x, top, lw, h);
    let row_h = 114.0;
    ui.begin_scroll("disks", list, app.disks.len() as f32 * (row_h + 10.0));
    let mut pick = None;
    for (i, d) in app.disks.iter().enumerate() {
        let r = rect(list.x, list.y + i as f32 * (row_h + 10.0), list.w, row_h);
        let sel = app.disk_sel == i;
        if sel || ui.is_hover(r) {
            ui.card_on(r);
        } else {
            ui.card(r);
        }
        if sel {
            ui.c.round(rect(r.x + 2.0, r.y + 14.0, 3.0, r.h - 28.0), 1.5, ACCENT);
        }
        if ui.hit(&format!("d{i}"), r) {
            pick = Some(i);
        }
        let hl = health.get(&d.number);
        let lvl = hl.map_or(Level::Unknown, |h| h.level);
        let tx = r.x + 16.0;
        let side = if r.w < 460.0 { 184.0 } else { 208.0 };
        let left_w = (r.w - side - 32.0).max(120.0);
        let name = if d.name.is_empty() { format!("Disco {}", d.number) } else { d.name.clone() };
        ui.c.text_fit_raw(rect(tx, r.y + 10.0, left_w, 22.0), &name, 14.5, TEXT, Align::Left, Weight::Semibold);
        let letters = if d.volumes.is_empty() {
            crate::i18n::tr("Sem letra").into_owned()
        } else {
            d.volumes.iter().map(|v| format!("{}:", v.letter)).collect::<Vec<_>>().join(" ")
        };
        let sub = format!("{} {} · {} · {}", d.kind(), d.bus_name(), fmt_size(d.size), letters);
        ui.c.text_fit_raw(rect(tx, r.y + 33.0, left_w, 18.0), &sub, 12.5, MUTED, Align::Left, Weight::Regular);

        // Espaço usado somando os volumes do disco (`ui.progress_bar` tonal único).
        let (total, free) = d.volumes.iter().fold((0, 0), |s, v| (s.0 + v.total, s.1 + v.free));
        if total > 0 {
            let used = (1.0 - free as f32 / total as f32).clamp(0.0, 1.0);
            let bar_col = if used > 0.92 { REC } else if used > 0.80 { WARN } else { ACCENT };
            ui.progress_bar(rect(tx, r.y + 62.0, left_w, 7.0), used, bar_col);
            let t = format!("{} {} {}", fmt_size(free), crate::i18n::tr("livres de"), fmt_size(total));
            ui.c.text_fit_raw(rect(tx, r.y + 76.0, left_w, 18.0), &t, 12.0, MUTED, Align::Left, Weight::Regular);
        } else {
            ui.c.text_fit(rect(tx, r.y + 66.0, left_w, 18.0), "Sem partição montada", 12.0, MUTED, Align::Left, Weight::Regular);
        }

        let sx = r.right() - side;
        let sw = side - 14.0;
        let color = level_color(lvl);
        let nvme = d.bus == crate::sys::disks::BUS_NVME || hl.is_some_and(|h| h.is_nvme);
        let lbl = if lvl == Level::Good {
            if let Some(life) = hl.and_then(|h| h.life_pct) {
                format!("{} · {life}%", crate::i18n::tr(level_name(lvl)))
            } else {
                crate::i18n::tr(level_name(lvl)).into_owned()
            }
        } else {
            crate::i18n::tr(level_name(lvl)).into_owned()
        };
        let bw = ui.badge_raw(sx, r.y + 10.0, 22.0, &lbl, color);
        if let Some(t) = hl.and_then(|h| h.temp) {
            let tc = temp_color(t, nvme);
            let ts = format!("{t} °C");
            let tw = (measure_raw(&ts, 11.5, Weight::Semibold) + 18.0).max(28.0);
            if sx + bw + 6.0 + tw <= r.right() - 14.0 {
                ui.badge_raw(r.right() - 14.0 - tw, r.y + 10.0, 22.0, &ts, tc);
            } else {
                ui.c.text_fit_raw(rect(sx + bw + 4.0, r.y + 10.0, (r.right() - 14.0 - sx - bw - 4.0).max(0.0), 22.0), &ts, 12.0, tc, Align::Right, Weight::Semibold);
            }
        }
        let line = format!("Ler {} · Gravar {}", fmt_rate(d.read), fmt_rate(d.write));
        ui.c.text_fit_raw(rect(sx, r.y + 36.0, sw, 18.0), &line, 11.5, TEXT2, Align::Left, Weight::Regular);
        ui.c.text_fit_raw(rect(sx, r.y + 54.0, sw, 16.0), &format!("{} {:.0}%", crate::i18n::tr("Ativo"), d.active), 11.5, MUTED, Align::Left, Weight::Regular);
        let sg = rect(sx, r.y + 74.0, sw, 28.0);
        ui.c.round(sg, 5.0, BG);
        ui.c.round_line(sg, 5.0, BORDER, 1.0);
        ui.c.sparkline(sg.inset(1.5), &d.hist, ACCENT, 1.6);
    }
    ui.end_scroll();
    if let Some(i) = pick {
        app.disk_sel = i;
    }

    let r = rect(list.right() + 12.0, top, rw, h);
    ui.card(r);
    ST.with(|s| {
        let mut s = s.borrow_mut();
        if pick.is_some() {
            s.vol = 0;
        }
        poll(app, &mut s);
        let mut view = s.view;
        if ui.segment("st-view", r.x + 12.0, r.y + 10.0, 32.0, &["Saúde", "Ferramentas"], &mut view) {
            s.view = view;
        }
        if s.view == 1 {
            draw_tools(ui, app, &mut s, r, &health);
        } else {
            draw_health(ui, app, r, &health);
        }
        if s.sheet.is_some() {
            draw_sheet(ui, app, &mut s);
        }
    });
}

fn draw_health(ui: &mut Ui, app: &mut App, r: Rect, health: &std::collections::HashMap<u32, Health>) {
    let Some(d) = app.disks.get(app.disk_sel) else { return };
    let empty = Health::default();
    let hl = health.get(&d.number);
    let lvl = hl.map_or(Level::Unknown, |h| h.level);
    let h0 = hl.unwrap_or(&empty);
    let x = r.x + 16.0;
    let w = r.w - 32.0;

    let nvme = d.bus == crate::sys::disks::BUS_NVME || h0.is_nvme;
    let lbl = if lvl == Level::Good {
        if let Some(life) = h0.life_pct {
            format!("{} · {life}%", crate::i18n::tr(level_name(lvl)))
        } else {
            crate::i18n::tr(level_name(lvl)).into_owned()
        }
    } else {
        crate::i18n::tr(level_name(lvl)).into_owned()
    };
    let badge_w = ui.badge_dot_raw(x, r.y + 52.0, 24.0, &lbl, level_color(lvl));
    if let Some(t) = h0.temp {
        ui.c.text_fit_raw(rect(x + badge_w + 8.0, r.y + 48.0, (w - badge_w - 8.0).max(40.0), 30.0), &format!("{t} °C"), 21.0, temp_color(t, nvme), Align::Right, Weight::Semibold);
    }

    let summary = hl.map_or("Lendo o disco…", |h| h.summary.as_str());
    let mut y = r.y + 84.0;
    if matches!(lvl, Level::Warn | Level::Risk) {
        let col = level_color(lvl);
        let title = if lvl == Level::Risk { "Alerta crítico SMART" } else { "Atenção no disco" };
        let bh = Ui::banner_h(w, title, summary);
        ui.banner(rect(x, y, w, bh), title, summary, col);
        y += bh + 10.0;
    } else {
        let sh = measure(summary, 12.5, Weight::Regular, Some(w)).1.ceil().max(20.0);
        ui.c.text_wrap(rect(x, y, w, sh + 4.0), summary, 12.5, TEXT2, Weight::Regular);
        y += sh + 10.0;
    }

    let mut rows: Vec<(String, String, Color)> = Vec::new();
    if let Some(t) = h0.temp {
        rows.push(("Temperatura".into(), format!("{t} °C"), temp_color(t, nvme)));
    }
    if let Some(v) = h0.hours {
        rows.push(("Tempo ligado".into(), fmt_hours(v), TEXT));
    }
    for (k, v) in &h0.details {
        let vc = if h0.temp_crit_min > 0 && k == "Tempo em temp. crítica" {
            REC
        } else if h0.temp_warn_min > 0 && k == "Tempo em temp. elevada" {
            WARN
        } else {
            TEXT
        };
        rows.push((k.clone(), v.clone(), vc));
    }
    rows.push(("Número de série".into(), d.serial.clone(), TEXT2));

    let kv_area = rect(x, y, w, (r.bottom() - 62.0 - y).max(40.0));
    const KV_H: f32 = 28.0;
    ui.begin_scroll("st-health-kv", kv_area, rows.len() as f32 * KV_H);
    for (i, (k, v, vc)) in rows.iter().enumerate() {
        ui.kv_row(rect(kv_area.x, kv_area.y + i as f32 * KV_H, kv_area.w, KV_H), k, v, *vc);
    }
    ui.end_scroll();

    if ui.button("hl", rect(x, r.bottom() - 52.0, w, 38.0), "Ler saúde de novo", false) {
        app.health.lock().unwrap().clear();
        disks::spawn_health(&app.disks, app.health.clone());
    }
}

/// Lê o log do pedido rodando; ao terminar uma mudança de partição, lê os discos de novo.
fn poll(app: &mut App, s: &mut St) {
    let Some(run) = s.run.as_mut() else { return };
    if run.p.done.is_some() || run.read.elapsed() < Duration::from_millis(500) {
        return;
    }
    run.read = Instant::now();
    // Só o trecho novo, até a última linha completa: num /r longo o log cresce a cada andamento.
    let Ok(bytes) = std::fs::read(&run.log) else { return };
    let Some(end) = bytes.get(run.pos..).and_then(|b| b.iter().rposition(|&c| c == b'\n')) else { return };
    let new = disks::parse_log(&String::from_utf8_lossy(&bytes[run.pos..run.pos + end + 1]));
    run.pos += end + 1;
    run.p.lines.extend(new.lines);
    let extra = run.p.lines.len().saturating_sub(200);
    run.p.lines.drain(..extra);
    run.p.range = new.range.or(run.p.range);
    run.p.done = new.done;
    if run.p.done.is_some() && !matches!(run.job, Job::Scan(_) | Job::Repair { .. } | Job::Optimize { .. }) {
        // A lista volta em outra ordem: fica no mesmo disco, se ele ainda existe.
        let number = app.disks.get(app.disk_sel).map(|d| d.number);
        app.disks = disks::list();
        app.disk_sel = app.disks.iter().position(|d| Some(d.number) == number).unwrap_or(0);
        s.vol = 0;
    }
}

/// Monta o comando e pede o administrador ao Windows. O log fica na pasta temporária.
fn start(app: &mut App, s: &mut St, job: Job, title: String) {
    // Outro disco pode ter pegado a mesma letra (ou o mesmo número) desde que a lista foi lida.
    let now = disks::list();
    if disks::target(&app.disks, &job).is_none() || disks::target(&app.disks, &job) != disks::target(&now, &job) {
        app.disks = now;
        app.disk_sel = app.disk_sel.min(app.disks.len().saturating_sub(1));
        s.vol = 0;
        s.sheet = None;
        return app.toast.info("Os discos mudaram desde que a lista foi lida. Confira e tente de novo.");
    }
    let (win, sys) = system_letters(&app.disks);
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    let log = std::env::temp_dir().join(format!("prisma-disco-{}-{stamp}.log", std::process::id()));
    let script = match disks::script(&job, win, &sys, &log.to_string_lossy()) {
        Ok(script) => script,
        Err(e) => return app.toast.info(e),
    };
    if !disks::run_job(&script) {
        return app.toast.info("O Windows não deu a permissão de administrador.");
    }
    s.run = Some(Running { title, job, log, pos: 0, p: Default::default(), at: Instant::now(), read: Instant::now() });
    s.sheet = None;
}

fn new_sheet(kind: Kind, vol: &Volume, d: &disks::Disk) -> Sheet {
    Sheet {
        kind,
        vol: vol.clone(),
        disk: d.number,
        disk_name: if d.name.is_empty() { format!("Disco {}", d.number) } else { d.name.clone() },
        fs: 0,
        label: if kind == Kind::Format { vol.label.clone() } else { String::new() },
        quick: true,
        sectors: false,
        size: String::new(),
        letters: disks::free_letters(),
        to: 0,
        typed: String::new(),
    }
}

fn draw_tools(ui: &mut Ui, app: &mut App, s: &mut St, r: Rect, health: &std::collections::HashMap<u32, Health>) {
    if s.run.is_some() {
        return draw_run(ui, app, s, r);
    }
    let Some(d) = app.disks.get(app.disk_sel).cloned() else { return };
    let (win, sys) = system_letters(&app.disks);
    let view = rect(r.x + 12.0, r.y + 52.0, r.w - 24.0, (r.h - 62.0).max(80.0));
    let x = view.x + 4.0;
    let w = (view.w - 8.0).max(120.0);
    let bw = (w - 8.0) / 2.0;

    let locked_msg = "Disco do Windows: formatar e apagar ficam bloqueados.";
    let chk_note = "Analisar só lê o disco. Reparar mexe nele: leia os riscos antes.";
    let locked_h = Ui::banner_h(w, "", locked_msg);
    let chk_note_h = measure(chk_note, 11.5, Weight::Regular, Some(w)).1.ceil().max(26.0);
    let has_vols = !d.volumes.is_empty();
    let sel_idx = if has_vols { s.vol.min(d.volumes.len() - 1) } else { 0 };
    let locked_now = has_vols && {
        let l = d.volumes[sel_idx].letter;
        l == win || sys.contains(&l)
    };
    let content_h = if has_vols {
        34.0 + 12.0 + 22.0 + 34.0 + 6.0 + chk_note_h + 12.0 + 42.0 + 22.0 + 34.0 + 8.0 + 34.0 + 10.0 + if locked_now { locked_h + 12.0 } else { 0.0 } + 10.0 + 22.0 + 36.0 + 10.0
    } else {
        44.0 + 22.0 + 36.0 + 10.0
    };

    ui.begin_scroll("st-tools", view, content_h);
    let mut y = view.y;
    let mut open = None;
    let mut vol = Volume::default();
    if d.volumes.is_empty() {
        ui.c.text_wrap(rect(x, y, w, 36.0), "Este disco não tem volume com letra.", 13.0, MUTED, Weight::Regular);
        y += 44.0;
    } else {
        let names: Vec<String> = d.volumes.iter().map(vol_name).collect();
        s.vol = s.vol.min(names.len() - 1);
        ui.select("st-vol", rect(x, y, w, 34.0), &names, &mut s.vol);
        y += 46.0;
        vol = d.volumes[s.vol].clone();
        let l = vol.letter;
        ui.c.text_fit(rect(x, y, w, 20.0), "Verificar e reparar (CHKDSK)", 12.5, TEXT2, Align::Left, Weight::Semibold);
        y += 22.0;
        if ui.button("st-scan", rect(x, y, bw, 34.0), "Analisar", false) {
            start(app, s, Job::Scan(l), format!("Analisar {}", vol_name(&vol)));
        }
        if ui.button("st-repair", rect(x + bw + 8.0, y, bw, 34.0), "Reparar…", false) {
            open = Some(Kind::Repair);
        }
        y += 40.0;
        ui.c.text_wrap(rect(x, y, w, chk_note_h + 4.0), chk_note, 11.5, MUTED, Weight::Regular);
        y += chk_note_h + 10.0;

        let is_ssd = d.ssd || health.get(&d.number).is_some_and(|h| h.is_nvme);
        let opt_lbl = if is_ssd { "Otimizar (TRIM)" } else { "Desfragmentar" };
        if ui.button("st-opt", rect(x, y, w, 34.0), opt_lbl, false) {
            let title = if is_ssd {
                format!("Otimizar (TRIM) {}", vol_name(&vol))
            } else {
                format!("Desfragmentar {}", vol_name(&vol))
            };
            start(app, s, Job::Optimize { letter: l, ssd: is_ssd }, title);
        }
        y += 42.0;

        ui.c.text_fit(rect(x, y, w, 20.0), "Volume", 12.5, TEXT2, Align::Left, Weight::Semibold);
        y += 22.0;
        let locked = l == win || sys.contains(&l);
        if ui.button_ex("st-fmt", rect(x, y, bw, 34.0), "Formatar…", false, !locked) {
            open = Some(Kind::Format);
        }
        if ui.button_ex("st-let", rect(x + bw + 8.0, y, bw, 34.0), "Trocar letra…", false, l != win) {
            open = Some(Kind::Letter);
        }
        y += 42.0;
        if ui.button("st-size", rect(x, y, bw, 34.0), "Redimensionar…", false) {
            open = Some(Kind::Resize);
        }
        if ui.button_tone("st-del", rect(x + bw + 8.0, y, bw, 34.0), "Apagar partição…", REC, !locked) {
            open = Some(Kind::Delete);
        }
        y += 44.0;
        if locked {
            ui.banner(rect(x, y, w, locked_h), "", locked_msg, WARN);
            y += locked_h + 12.0;
        }
    }
    ui.c.line(x, y, x + w, y, LINE, 1.0);
    y += 10.0;
    ui.c.text_fit(rect(x, y, w, 20.0), "Disco", 12.5, TEXT2, Align::Left, Weight::Semibold);
    y += 22.0;
    if ui.button("st-new", rect(x, y, w, 34.0), "Criar partição…", false) {
        open = Some(Kind::Create);
    }
    ui.end_scroll();

    if let Some(kind) = open {
        s.sheet = Some(new_sheet(kind, &vol, &d));
    }
}

/// O que o código de saída quer dizer. CHKDSK: 0 sem erro, 1 corrigiu, 2 limpeza, 3 erro sem correção;
/// na análise (sem /f), 1 a 3 querem dizer que há o que corrigir.
fn outcome(job: &Job, code: i32, win: char) -> (&'static str, Color) {
    match (job, code) {
        (_, -1) => ("O Windows não conseguiu. O motivo está abaixo.", REC),
        (Job::Repair { letter, .. }, _) if *letter == win => ("No volume do Windows, o reparo roda na próxima reinicialização. Veja abaixo o que o CHKDSK disse.", WARN),
        (Job::Scan(_) | Job::Repair { .. }, 0) => ("Nenhum problema encontrado.", OK),
        (Job::Repair { .. }, 1) => ("Erros encontrados e corrigidos.", OK),
        (Job::Repair { .. }, 2) => ("Limpeza feita, sem erros.", OK),
        (Job::Scan(_), _) => ("O CHKDSK achou problemas ou não conseguiu ler o volume. Veja abaixo; Reparar corrige.", WARN),
        (Job::Repair { .. }, _) => ("O reparo não terminou agora. Veja abaixo o que o CHKDSK disse.", WARN),
        (Job::Optimize { ssd: true, .. }, 0) => ("Otimização (TRIM) concluída.", OK),
        (Job::Optimize { ssd: false, .. }, 0) => ("Desfragmentação concluída.", OK),
        _ => ("Pronto.", OK),
    }
}

fn draw_run(ui: &mut Ui, app: &mut App, s: &mut St, r: Rect) {
    let (win, _) = system_letters(&app.disks);
    let Some(run) = s.run.as_ref() else { return };
    let x = r.x + 16.0;
    let w = r.w - 32.0;
    let mut y = r.y + 54.0;
    ui.c.text_fit(rect(x, y, w, 22.0), &run.title, 15.0, TEXT, Align::Left, Weight::Semibold);
    y += 28.0;
    let (status, color) = match run.p.done {
        None => {
            let t = run.at.elapsed().as_secs();
            (format!("Rodando há {}. Num HD grande pode levar horas; não desligue o PC no meio.", format!("{}:{:02}", t / 60, t % 60)), ACCENT)
        }
        Some(code) => {
            let (t, c) = outcome(&run.job, code, win);
            (t.to_string(), c)
        }
    };
    let bh = Ui::banner_h(w, "", &status);
    ui.banner(rect(x, y, w, bh), "", &status, color);
    y += bh + 10.0;
    if let Some((lo, hi)) = run.p.range {
        let rg = format!("O Windows aceita de {} a {}.", fmt_size(lo), fmt_size(hi));
        let rh = measure(&rg, 12.5, Weight::Regular, Some(w)).1.ceil().max(20.0);
        ui.c.text_wrap(rect(x, y, w, rh + 4.0), &rg, 12.5, TEXT2, Weight::Regular);
        y += rh + 8.0;
    }
    // Caixa escura de log com as últimas linhas que cabem, de baixo para cima.
    let box_r = rect(x, y, w, (r.bottom() - 62.0 - y).max(60.0));
    ui.c.round(box_r, 8.0, BG);
    ui.c.round_line(box_r, 8.0, BORDER, 1.0);
    let area = box_r.inset(10.0);
    let mut shown = String::new();
    for l in run.p.lines.iter().rev() {
        let t = if shown.is_empty() { l.clone() } else { format!("{l}\n{shown}") };
        if crate::ui::gfx::measure(&t, 12.0, Weight::Regular, Some(area.w)).1 > area.h {
            break;
        }
        shown = t;
    }
    ui.c.text_wrap_raw(area, &shown, 12.0, MUTED, Weight::Regular);
    // Rodando, o volume está em uso: fechar liberaria Formatar e Apagar nele no meio do CHKDSK.
    if ui.button_ex("st-close", rect(x, r.bottom() - 52.0, w, 38.0), "Fechar", false, run.p.done.is_some()) {
        if let Some(run) = s.run.take() {
            let _ = std::fs::remove_file(run.log);
        }
    }
}

fn draw_sheet(ui: &mut Ui, app: &mut App, s: &mut St) {
    let (win, sys) = system_letters(&app.disks);
    let Some(sh) = s.sheet.as_mut() else { return };
    let l = sh.vol.letter;
    let used = sh.vol.total.saturating_sub(sh.vol.free);
    let destroy = matches!(sh.kind, Kind::Format | Kind::Delete);
    let prisma_here = sh.kind != Kind::Create && prisma_on(l);
    let paras: Vec<(String, Color)> = match sh.kind {
        Kind::Repair => vec![
            ("Riscos do reparo:".into(), WARN),
            ("• Arquivos em partes corrompidas do disco podem ser apagados ou ir para a pasta FOUND.000.".into(), TEXT2),
            ("• O volume é desmontado: programas com arquivos abertos nele perdem o que não foi salvo.".into(), TEXT2),
            ("• No volume do Windows, o reparo só roda na próxima reinicialização.".into(), TEXT2),
            ("• Num HD grande pode levar horas. Não desligue o PC no meio.".into(), TEXT2),
        ],
        Kind::Format | Kind::Delete => vec![
            (format!("Tudo em {} será apagado: {} usados. Isso não tem volta.", vol_name(&sh.vol), fmt_size(used)), WARN),
            ("Programas com arquivos abertos nesse volume perdem o que não foi salvo.".into(), TEXT2),
        ],
        Kind::Letter => vec![(format!("Programas instalados, atalhos e bibliotecas de jogos que usam {l}: param de achar os arquivos até a letra voltar."), WARN)],
        Kind::Resize => vec![(
            "Diminuir libera espaço para outra partição; aumentar usa o espaço livre logo depois dela. O Windows não diminui além do que está em uso. Faça uma cópia do que importa antes.".into(),
            TEXT2,
        )],
        Kind::Create => vec![("Usa o espaço livre do disco, sem mexer nas partições que já existem. Disco novo, sem partições, é preparado como GPT.".into(), TEXT2)],
    };

    let sheet_w = 560.0f32.min(ui.s.view_w - 48.0);
    let inner_w = (sheet_w - 48.0).max(200.0);
    let mut need_h = 64.0;
    for (t, _) in &paras {
        need_h += measure(t, 13.0, Weight::Regular, Some(inner_w)).1.ceil() + 7.0;
    }
    let prisma_msg = "O Prisma está nesse volume: ele e as configurações dele podem parar de funcionar.";
    let prisma_h = if prisma_here { Ui::banner_h(inner_w, "", prisma_msg) + 10.0 } else { 0.0 };
    need_h += prisma_h + 10.0;
    need_h += match sh.kind {
        Kind::Repair => 44.0,
        Kind::Format => 44.0 + 44.0 + 48.0 + 44.0,
        Kind::Create => 44.0 * 3.0,
        Kind::Letter | Kind::Resize => 44.0,
        Kind::Delete => 44.0,
    };
    let job_preview = sh.job();
    let err_preview = match &job_preview {
        None => Some("Digite o tamanho em GB, só com números."),
        Some(j) => disks::refuse(j, win, &sys).err(),
    };
    let err_h = err_preview.map_or(0.0, |e| Ui::banner_h(inner_w, "", e) + 10.0);
    need_h += err_h + 72.0;

    let h = need_h.clamp(320.0, (ui.s.view_h - 48.0).max(320.0));
    let r = ui.sheet(560.0, h);
    let x = r.x + 24.0;
    let w = r.w - 48.0;
    let mut y = r.y + 20.0;
    ui.c.text_fit_raw(rect(x, y, w, 26.0), &sh.title(), 17.0, TEXT, Align::Left, Weight::Semibold);
    y += 38.0;

    for (t, c) in &paras {
        let ph = crate::ui::gfx::measure(t, 13.0, Weight::Regular, Some(w)).1.ceil();
        ui.c.text_wrap(rect(x, y, w, ph + 2.0), t, 13.0, *c, Weight::Regular);
        y += ph + 7.0;
    }
    if prisma_here {
        let bh = Ui::banner_h(w, "", prisma_msg);
        ui.banner(rect(x, y, w, bh), "", prisma_msg, REC);
        y += bh + 10.0;
    }
    y += 6.0;

    let lw = 176.0;
    let fw = (w - lw).max(120.0);
    let fs_names: Vec<String> = FILE_SYSTEMS.iter().map(|f| f.to_string()).collect();
    match sh.kind {
        Kind::Repair => {
            ui.switch("st-sec", rect(x, y, w, 32.0), "Procurar setores ruins (/r): bem mais lento", &mut sh.sectors);
            y += 42.0;
        }
        Kind::Format | Kind::Create => {
            if sh.kind == Kind::Create {
                ui.label(rect(x, y, lw, 34.0), "Tamanho (GB)", TEXT2);
                ui.search("st-gb", rect(x + lw, y, fw, 34.0), &mut sh.size, "Todo o espaço livre");
                y += 44.0;
            }
            ui.label(rect(x, y, lw, 34.0), "Sistema de arquivos", TEXT2);
            ui.select("st-fs", rect(x + lw, y, fw, 34.0), &fs_names, &mut sh.fs);
            y += 44.0;
            ui.label(rect(x, y, lw, 34.0), "Rótulo", TEXT2);
            ui.search("st-lbl", rect(x + lw, y, fw, 34.0), &mut sh.label, "Sem rótulo");
            y += 44.0;
            if sh.kind == Kind::Format {
                ui.switch_wrap("st-quick", rect(x, y, w, 40.0), "Formatação rápida (sem ela, o Windows lê o disco todo e demora)", &mut sh.quick);
                y += 46.0;
            }
        }
        Kind::Letter => {
            let mut names: Vec<String> = sh.letters.iter().map(|c| format!("{c}:")).collect();
            names.push("Sem letra".into());
            ui.label(rect(x, y, lw, 34.0), "Nova letra", TEXT2);
            ui.select("st-to", rect(x + lw, y, fw, 34.0), &names, &mut sh.to);
            y += 44.0;
        }
        Kind::Resize => {
            ui.label(rect(x, y, lw, 34.0), "Novo tamanho (GB)", TEXT2);
            ui.search("st-gb", rect(x + lw, y, fw, 34.0), &mut sh.size, "Em GB");
            y += 44.0;
        }
        Kind::Delete => {}
    }
    if destroy {
        ui.label(rect(x, y, lw, 34.0), "Para confirmar, digite", TEXT2);
        ui.search("st-typed", rect(x + lw, y, fw, 34.0), &mut sh.typed, &format!("A letra {l}"));
        y += 44.0;
    }

    let job = sh.job();
    let err = match &job {
        None => Some("Digite o tamanho em GB, só com números."),
        Some(j) => disks::refuse(j, win, &sys).err(),
    };
    if let Some(e) = err {
        let bh = Ui::banner_h(w, "", e);
        ui.banner(rect(x, y, w, bh), "", e, REC);
    }
    let typed = !destroy || sh.typed.trim().eq_ignore_ascii_case(&l.to_string());
    let can_go = err.is_none() && typed;
    let action = match sh.kind {
        Kind::Repair => "Reparar",
        Kind::Format => "Formatar",
        Kind::Letter => "Trocar",
        Kind::Resize => "Redimensionar",
        Kind::Delete => "Apagar",
        Kind::Create => "Criar",
    };
    let by = r.bottom() - 56.0;
    let go_r = rect(r.right() - 24.0 - 156.0, by, 156.0, 36.0);
    let go = if destroy {
        ui.button_tone("st-go", go_r, action, REC, can_go)
    } else {
        ui.button_prism("st-go", go_r, action, can_go)
    };
    let cancel = ui.button("st-cancel", rect(go_r.x - 10.0 - 114.0, by, 114.0, 36.0), "Cancelar", false);
    let title = sh.title();
    if cancel {
        s.sheet = None;
    } else if go {
        if let Some(job) = job {
            start(app, s, job, title);
        }
    }
}

struct NetActionOutcome {
    msg: Result<String, String>,
    refreshed_nets: Option<Vec<crate::sys::nets::Net>>,
    refresh_conns: bool,
    update_dns_note: bool,
}

struct ConnRefreshOut {
    entries: std::sync::Arc<[crate::sys::nets::AppNetEntry]>,
    fw_count: usize,
    qos_count: usize,
}

struct NetSt {
    /// 0 = Adaptadores & Ping, 1 = DNS & Benchmark, 2 = Conexões, Firewall & QoS.
    view: usize,
    /// Adaptador selecionado em `DNS & Benchmark` (índice dentre os ativos).
    dns_nic: usize,
    /// Ativar DoH nativo do Windows 11 ao aplicar DNS.
    dns_doh: bool,
    /// Resultado compartilhado do último benchmark paralelo de DNS.
    bench: Option<std::sync::Arc<std::sync::Mutex<crate::sys::nets::DnsBenchResult>>>,
    /// Ação assíncrona em curso (aplicar DNS, limpar cache, Firewall, QoS).
    action: Option<std::sync::Arc<std::sync::Mutex<Option<NetActionOutcome>>>>,
    /// Último aviso curto exibido na faixa de DNS.
    dns_note: Option<(String, bool)>,
    /// Filtro de texto na aba de Conexões, Firewall & QoS.
    query: String,
    /// Cache de conexões ativas por programa (`Arc<[AppNetEntry]>` evita clone profundo a 60 FPS).
    conns: std::sync::Arc<[crate::sys::nets::AppNetEntry]>,
    fw_count: usize,
    qos_count: usize,
    conn_last: Option<Instant>,
    conn_job: Option<std::sync::Arc<std::sync::Mutex<Option<ConnRefreshOut>>>>,
    /// Sequência do monitor ao vivo para disparar redesenho quando chega amostra nova.
    last_line_seq: u64,
}

impl Default for NetSt {
    fn default() -> Self {
        Self {
            view: 0,
            dns_nic: 0,
            dns_doh: true,
            bench: None,
            action: None,
            dns_note: None,
            query: String::new(),
            conns: std::sync::Arc::from([]),
            fw_count: 0,
            qos_count: 0,
            conn_last: None,
            conn_job: None,
            last_line_seq: 0,
        }
    }
}

thread_local! {
    static NET_ST: RefCell<NetSt> = RefCell::new(NetSt::default());
}

/// Normaliza uma série em ms ou Mbps para a faixa 0..=100 do `ui.c.sparkline` usando pico dinâmico.
fn normalize_sparkline(vals: &[f32], floor_peak: f32) -> Vec<f32> {
    let peak = vals
        .iter()
        .copied()
        .filter(|v| v.is_finite() && *v > 0.0)
        .fold(floor_peak.max(1.0), f32::max);
    vals.iter()
        .map(|&v| {
            if v.is_finite() && v > 0.0 {
                (v / peak * 100.0).clamp(0.0, 100.0)
            } else {
                0.0
            }
        })
        .collect()
}

fn stable_app_key(e: &crate::sys::nets::AppNetEntry) -> u32 {
    let key = if !e.exe_path.is_empty() { e.exe_path.as_str() } else { e.exe_name.as_str() };
    let mut h = 0x811c_9dc5u32;
    for b in key.bytes() {
        h ^= b.to_ascii_lowercase() as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

/// Larguras das colunas de um cartão de adaptador em `Redes -> Adaptadores & Ping`.
fn nets_adapters_cols(row_w: f32) -> (f32, f32, f32) {
    let tw = (row_w * 0.40).max(190.0);
    let spark_w = (row_w * 0.22).clamp(136.0, 210.0);
    let sw = (row_w - 32.0 - tw - 18.0 - spark_w - 14.0).max(120.0);
    (tw, sw, spark_w)
}

/// Larguras das colunas da tabela em `Redes -> DNS & Benchmark`.
fn nets_dns_cols(row_w: f32) -> (f32, f32, f32, f32, f32, f32) {
    let cw = (row_w - 16.0).max(220.0);
    let col_rank = 28.0;
    let col_max = 72.0;
    let col_rel = 68.0;
    let col_act = 82.0;
    let flex = (cw - col_rank - col_max - col_rel - col_act - 40.0).max(120.0);
    let col_name = (flex * 0.48).max(60.0);
    let col_bar = (flex - col_name).max(60.0);
    (col_rank, col_name, col_bar, col_max, col_rel, col_act)
}

/// Larguras das colunas de cada linha em `Redes -> Conexões, Firewall & QoS`.
fn nets_conn_cols(row_w: f32) -> (f32, f32, f32, f32, f32) {
    let fw_w = 114.0;
    let qos_w = 132.0;
    let left_avail = (row_w - 24.0 - fw_w - 8.0 - qos_w - 14.0).max(220.0);
    let rate_w = (left_avail * 0.25).clamp(112.0, 170.0);
    let sock_w = (left_avail * 0.25).clamp(112.0, 175.0);
    let name_w = (left_avail - rate_w - sock_w - 20.0).max(120.0);
    (name_w, sock_w, rate_w, qos_w, fw_w)
}

fn spawn_conn_refresh(ns: &mut NetSt, force_policy: bool) {
    if ns.conn_job.is_some() {
        return;
    }
    let slot: std::sync::Arc<std::sync::Mutex<Option<ConnRefreshOut>>> =
        std::sync::Arc::new(std::sync::Mutex::new(None));
    ns.conn_job = Some(slot.clone());
    if std::thread::Builder::new()
        .name("net-conns".into())
        .spawn(move || {
            let (fw, qos) = crate::sys::nets::cached_policy_sets(force_policy);
            let entries = std::sync::Arc::from(crate::sys::nets::snapshot_active_connections(&fw, &qos));
            let out = ConnRefreshOut {
                entries,
                fw_count: fw.len(),
                qos_count: qos.len(),
            };
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(out);
        })
        .is_err()
    {
        ns.conn_job = None;
    }
}

fn spawn_net_action(
    ns: &mut NetSt,
    work: impl FnOnce() -> NetActionOutcome + Send + 'static,
) {
    if ns.action.is_some() {
        return;
    }
    let slot: std::sync::Arc<std::sync::Mutex<Option<NetActionOutcome>>> =
        std::sync::Arc::new(std::sync::Mutex::new(None));
    ns.action = Some(slot.clone());
    if std::thread::Builder::new()
        .name("net-act".into())
        .spawn(move || {
            let res = work();
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(res);
        })
        .is_err()
    {
        ns.action = None;
    }
}

fn fmt_ms(v: f32) -> String {
    if v < 10.0 {
        format!("{v:.1} ms").replace('.', crate::i18n::comma())
    } else {
        format!("{:.0} ms", v.round())
    }
}

fn draw_nets(ui: &mut Ui, app: &mut App, a: Rect) {
    use crate::sys::nets;

    let x = a.x + 28.0;
    let w = (a.w - 56.0).max(320.0);

    // Recolhe resultados de ações assíncronas e da coleta de conexões sem travar a UI.
    NET_ST.with(|cell| {
        let mut ns = cell.borrow_mut();
        if let Some(slot) = &ns.action {
            let done = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(out) = done {
                ns.action = None;
                if let Some(new_nets) = out.refreshed_nets {
                    app.nets = new_nets;
                }
                match out.msg {
                    Ok(ok) => {
                        app.toast.info(&ok);
                        if out.update_dns_note {
                            ns.dns_note = Some((ok, true));
                        }
                    }
                    Err(err) => {
                        app.toast.info(&err);
                        if out.update_dns_note {
                            ns.dns_note = Some((err, false));
                        }
                    }
                }
                if out.refresh_conns {
                    ns.conn_last = None;
                    spawn_conn_refresh(&mut ns, true);
                }
                ui.s.needs_redraw = true;
            }
        }
        if let Some(slot) = &ns.conn_job {
            let done = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(out) = done {
                ns.conn_job = None;
                ns.conns = out.entries;
                ns.fw_count = out.fw_count;
                ns.qos_count = out.qos_count;
                ns.conn_last = Some(Instant::now());
                ui.s.needs_redraw = true;
            }
        }
        if ns.action.is_some() || ns.conn_job.is_some() {
            ui.s.animating = true;
        }
    });

    let sub_y = 82.0;
    const SUB_TABS: [&str; 3] = ["Adaptadores & Ping", "DNS & Benchmark", "Conexões, Firewall & QoS"];
    let mut view = NET_ST.with(|c| c.borrow().view);
    if ui.segment("net-sub", x, sub_y, 32.0, &SUB_TABS, &mut view) {
        NET_ST.with(|c| {
            let mut ns = c.borrow_mut();
            ns.view = view;
            if view == 2 {
                spawn_conn_refresh(&mut ns, true);
            }
        });
    }

    let content_top = sub_y + 42.0;
    match view {
        0 => {
            // Monitor ao vivo de Ping/Jitter/Perda/Bufferbloat: roda apenas na sub-aba "Adaptadores & Ping".
            let primary_nic = app
                .nets
                .iter()
                .find(|n| n.up && n.hardware)
                .or_else(|| app.nets.iter().find(|n| n.up));
            let gw_v4 = primary_nic.and_then(|n| n.gateway.parse::<std::net::Ipv4Addr>().ok());
            let (util_pct, active_mbps) = match primary_nic {
                Some(n) => {
                    let bps = (n.down_rate + n.up_rate) as f32 * 8.0;
                    let pct = if n.speed > 0 { (bps / n.speed as f32 * 100.0).min(100.0) } else { 0.0 };
                    (pct, bps / 1_000_000.0)
                }
                None => (0.0, 0.0),
            };
            let line_snap = nets::poll_line_monitor(gw_v4, util_pct, active_mbps);
            NET_ST.with(|c| {
                let mut ns = c.borrow_mut();
                if line_snap.seq != ns.last_line_seq {
                    ns.last_line_seq = line_snap.seq;
                    ui.s.needs_redraw = true;
                }
            });
            draw_nets_adapters(ui, app, x, content_top, w, a.h, &line_snap);
        }
        1 => draw_nets_dns(ui, app, x, content_top, w, a.h),
        _ => draw_nets_connections(ui, app, x, content_top, w, a.h),
    }

    // Confirmação modal para limpar todas as regras criadas pelo Prisma (Firewall + QoS).
    if ui.answered("net-clear-all") {
        app.log("limpou todas as regras de Firewall e QoS do Prisma");
        NET_ST.with(|c| {
            let mut ns = c.borrow_mut();
            spawn_net_action(&mut ns, || {
                let fw_res = nets::clear_all_prisma_firewall_rules();
                let qos_res = nets::clear_all_prisma_qos_policies();
                let msg = match (fw_res, qos_res) {
                    (Ok(f), Ok(q)) => Ok(format!("Removidas {f} regras de Firewall e {q} políticas QoS do Prisma.")),
                    (Err(e), _) | (_, Err(e)) => Err(e),
                };
                NetActionOutcome {
                    msg,
                    refreshed_nets: None,
                    refresh_conns: true,
                    update_dns_note: false,
                }
            });
        });
    }
}

fn draw_nets_adapters(
    ui: &mut Ui,
    app: &mut App,
    x: f32,
    top: f32,
    w: f32,
    area_h: f32,
    snap: &crate::sys::nets::LineSnapshot,
) {
    use crate::sys::nets::LineVerdictKind;

    let kpi_h = 74.0;
    let up_n = app.nets.iter().filter(|n| n.up).count();
    let down_sum: u64 = app.nets.iter().map(|n| n.down_rate).sum();
    let up_sum: u64 = app.nets.iter().map(|n| n.up_rate).sum();

    let (ping_val, ping_sub, ping_col) = match snap.internet.last_ms {
        Some(ms) => {
            let col = match snap.verdict.kind {
                LineVerdictKind::Stable => OK,
                LineVerdictKind::LocalWifi => REC,
                LineVerdictKind::IspRoute | LineVerdictKind::Bufferbloat => WARN,
                LineVerdictKind::Collecting => ACCENT,
            };
            (
                format!("{} · ±{}", fmt_ms(ms), fmt_ms(snap.internet.jitter_ms)),
                crate::i18n::tr(&format!("Perda {:.0}% · {}", snap.internet.loss_pct, snap.internet_label)).into_owned(),
                col,
            )
        }
        None => (
            crate::i18n::tr(if snap.internet.samples > 0 { "Sem resposta" } else { "Medindo…" }).into_owned(),
            crate::i18n::tr(&format!("Perda {:.0}% · {}", snap.internet.loss_pct, snap.internet_label)).into_owned(),
            if snap.internet.samples > 0 { REC } else { MUTED },
        ),
    };

    let kw = (w - 36.0) / 4.0;
    let net_kpis = [
        (
            "Adaptadores",
            format!("{up_n} {}", crate::i18n::tr("conectados")),
            format!("{} {}", crate::i18n::tr("de"), app.nets.len()),
            if up_n > 0 { OK } else { MUTED },
        ),
        ("Baixando", fmt_rate(down_sum), crate::i18n::tr("soma ao vivo").into_owned(), ACCENT),
        ("Enviando", fmt_rate(up_sum), crate::i18n::tr("soma ao vivo").into_owned(), ACCENT),
        ("Ping & Jitter", ping_val, ping_sub, ping_col),
    ];
    for (i, (lbl, val, sub, col)) in net_kpis.iter().enumerate() {
        ui.kpi_card(rect(x + i as f32 * (kw + 12.0), top, kw, kpi_h), lbl, val, sub, *col);
    }

    // Cartão de diagnóstico de rota & Bufferbloat ao vivo.
    let diag_y = top + kpi_h + 10.0;
    let diag_h = 82.0;
    let diag_r = rect(x, diag_y, w, diag_h);
    ui.card(diag_r);
    let v_col = match snap.verdict.kind {
        LineVerdictKind::Stable => OK,
        LineVerdictKind::LocalWifi => REC,
        LineVerdictKind::IspRoute | LineVerdictKind::Bufferbloat => WARN,
        LineVerdictKind::Collecting => ACCENT,
    };
    ui.c.round(rect(diag_r.x + 2.0, diag_r.y + 12.0, 3.0, diag_r.h - 24.0), 1.5, v_col);

    let spark_w = (w * 0.25).clamp(150.0, 240.0);
    let info_w = (w - spark_w - 44.0).max(200.0);
    let ix = diag_r.x + 16.0;
    let bw = ui.badge_dot(ix, diag_r.y + 11.0, 22.0, snap.verdict.title, v_col);
    let gw_txt = match (snap.gateway_ip, snap.gateway.last_ms) {
        (Some(ip), Some(ms)) => format!("Gateway ({ip}): {} · jitter {}", fmt_ms(ms), fmt_ms(snap.gateway.jitter_ms)),
        (Some(ip), None) => format!("Gateway ({ip}): sem resposta"),
        (None, _) => "Gateway local: indisponível".to_string(),
    };
    let inet_txt = match snap.internet.last_ms {
        Some(ms) => format!(
            "Internet ({}): {} (mín {}, máx {}, perda {:.0}%)",
            snap.internet_label,
            fmt_ms(ms),
            fmt_ms(snap.internet.min_ms),
            fmt_ms(snap.internet.max_ms),
            snap.internet.loss_pct
        ),
        None => format!("Internet ({}): aguardando resposta", snap.internet_label),
    };
    if info_w > bw + 80.0 {
        ui.c.text_fit(
            rect(ix + bw + 10.0, diag_r.y + 11.0, info_w - bw - 10.0, 22.0),
            &gw_txt,
            12.0,
            TEXT2,
            Align::Left,
            Weight::Regular,
        );
    }
    ui.c.text_fit(rect(ix, diag_r.y + 38.0, info_w, 18.0), &inet_txt, 12.5, TEXT, Align::Left, Weight::Semibold);
    ui.c.text_fit(rect(ix, diag_r.y + 57.0, info_w, 18.0), snap.verdict.detail, 11.5, MUTED, Align::Left, Weight::Regular);

    let g = rect(diag_r.right() - 14.0 - spark_w, diag_r.y + 13.0, spark_w, 56.0);
    ui.c.round(g, 6.0, BG);
    ui.c.round_line(g, 6.0, BORDER, 1.0);
    if snap.internet.history.len() >= 2 {
        let norm = normalize_sparkline(&snap.internet.history, 50.0);
        ui.c.sparkline(g.inset(3.0), &norm, v_col, 1.6);
    } else {
        ui.c.text(g, "RTT ao vivo", 11.5, MUTED, Align::Center, Weight::Regular);
    }

    // Lista rolável de adaptadores enriquecidos (Gateway, DNS, MTU, tipo, sparklines).
    let list_top = diag_y + diag_h + 10.0;
    let list = rect(x, list_top, w, (area_h - list_top - 16.0).max(120.0));
    let row_h = 122.0;
    ui.begin_scroll("nets", list, app.nets.len() as f32 * (row_h + 10.0));
    for (i, n) in app.nets.iter().enumerate() {
        let r = rect(list.x, list.y + i as f32 * (row_h + 10.0), list.w, row_h);
        if n.up || ui.is_hover(r) {
            ui.card_on(r);
        } else {
            ui.card(r);
        }
        if n.up {
            ui.c.round(rect(r.x + 2.0, r.y + 14.0, 3.0, r.h - 28.0), 1.5, OK);
        }

        let tx = r.x + 16.0;
        let (tw, sw, spark_w) = nets_adapters_cols(r.w);
        let med_col = if !n.hardware { VIOLET } else if n.medium == "Wi-Fi" { ACCENT } else { OK };
        let med_w = (measure(n.medium, 11.5, Weight::Semibold, None).0 + 18.0).max(38.0);
        ui.c.text_fit_raw(
            rect(tx, r.y + 11.0, (tw - med_w - 8.0).max(90.0), 22.0),
            &n.name,
            14.5,
            TEXT,
            Align::Left,
            Weight::Semibold,
        );
        ui.badge(tx + (tw - med_w).max(96.0), r.y + 12.0, 20.0, n.medium, med_col);
        ui.c.text_fit_raw(rect(tx, r.y + 35.0, tw, 18.0), &n.desc, 12.0, MUTED, Align::Left, Weight::Regular);

        let bw = ui.badge_dot(tx, r.y + 58.0, 22.0, if n.up { "Conectado" } else { "Desconectado" }, if n.up { OK } else { MUTED });
        if n.up {
            let speed = if n.speed >= 1_000_000_000 {
                format!("{} Gbps", n.speed / 1_000_000_000)
            } else {
                format!("{} Mbps", n.speed / 1_000_000)
            };
            let info = if n.ip.is_empty() { speed } else { format!("{speed} · {}", n.ip) };
            ui.c.text_fit_raw(
                rect(tx + bw + 8.0, r.y + 58.0, (tw - bw - 8.0).max(0.0), 22.0),
                &info,
                12.5,
                TEXT2,
                Align::Left,
                Weight::Regular,
            );
        }
        let mtu_txt = if n.mtu > 0 { format!("MTU {}", n.mtu) } else { "MTU —".to_string() };
        let gw_line = if n.gateway.is_empty() {
            format!("Gateway: — · {mtu_txt}")
        } else {
            format!("Gateway: {} · {mtu_txt}", n.gateway)
        };
        ui.c.text_fit_raw(rect(tx, r.y + 88.0, tw, 18.0), &gw_line, 11.5, MUTED, Align::Left, Weight::Regular);

        let sx = tx + tw + 18.0;
        ui.c.text_fit_raw(
            rect(sx, r.y + 13.0, sw, 20.0),
            &format!("↓ {}   ↑ {}", fmt_rate(n.down_rate), fmt_rate(n.up_rate)),
            13.0,
            TEXT,
            Align::Left,
            Weight::Semibold,
        );
        let t = format!("Total: {} ↓ · {} ↑", fmt_mem(n.total_down), fmt_mem(n.total_up));
        ui.c.text_fit_raw(rect(sx, r.y + 37.0, sw, 18.0), &t, 12.0, TEXT2, Align::Left, Weight::Regular);

        if n.dns_servers.is_empty() {
            ui.c.text_fit(rect(sx, r.y + 62.0, sw, 18.0), "DNS: automático / sem servidor", 12.0, MUTED, Align::Left, Weight::Regular);
        } else {
            let shown: Vec<&str> = n.dns_servers.iter().take(2).map(String::as_str).collect();
            let extra = n.dns_servers.len().saturating_sub(2);
            let dns_str = if extra > 0 {
                format!("DNS: {} (+{extra})", shown.join(", "))
            } else {
                format!("DNS: {}", shown.join(", "))
            };
            ui.c.text_fit_raw(rect(sx, r.y + 62.0, sw, 18.0), &dns_str, 12.0, MUTED, Align::Left, Weight::Regular);
        }
        if let Some(mac) = n.mac {
            let mac_s = format!("MAC: {:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}", mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]);
            ui.c.text_fit_raw(rect(sx, r.y + 86.0, sw, 18.0), &mac_s, 11.5, MUTED, Align::Left, Weight::Regular);
        }

        // Sparkline duplo normalizado para 0..=100 (Download + Upload; sem teto artificial em 100 Mbps).
        let g = rect(r.right() - 16.0 - spark_w, r.y + 18.0, spark_w, 84.0);
        ui.c.round(g, 6.0, BG);
        ui.c.round_line(g, 6.0, BORDER, 1.0);
        let top_g = rect(g.x + 2.0, g.y + 2.0, g.w - 4.0, (g.h - 6.0) / 2.0);
        let bot_g = rect(g.x + 2.0, top_g.bottom() + 2.0, g.w - 4.0, (g.h - 6.0) / 2.0);
        ui.c.line(g.x + 6.0, top_g.bottom() + 1.0, g.right() - 6.0, top_g.bottom() + 1.0, LINE.alpha(0.6), 1.0);
        if n.down_hist.len() >= 2 {
            let norm = normalize_sparkline(&n.down_hist, 10.0);
            ui.c.sparkline(top_g, &norm, if n.up { ACCENT } else { MUTED }, 1.5);
        }
        if n.up_hist.len() >= 2 {
            let norm = normalize_sparkline(&n.up_hist, 10.0);
            ui.c.sparkline(bot_g, &norm, if n.up { OK } else { MUTED }, 1.5);
        }
        ui.c.text_raw(rect(top_g.x + 4.0, top_g.y + 1.0, 20.0, 14.0), "↓", 10.5, ACCENT, Align::Left, Weight::Semibold);
        ui.c.text_raw(rect(bot_g.x + 4.0, bot_g.y + 1.0, 20.0, 14.0), "↑", 10.5, OK, Align::Left, Weight::Semibold);
    }
    ui.end_scroll();
}

fn draw_nets_dns(ui: &mut Ui, app: &mut App, x: f32, top: f32, w: f32, area_h: f32) {
    use crate::sys::nets::{self, DnsBenchResult, DNS_PRESETS};

    let active_nics: Vec<&nets::Net> = app.nets.iter().filter(|n| n.up).collect();
    let nic_names: Vec<String> = active_nics.iter().map(|n| n.name.clone()).collect();

    let (mut dns_nic, mut dns_doh, bench_arc, action_busy, dns_note) = NET_ST.with(|c| {
        let ns = c.borrow();
        (ns.dns_nic, ns.dns_doh, ns.bench.clone(), ns.action.is_some(), ns.dns_note.clone())
    });
    if !active_nics.is_empty() && dns_nic >= active_nics.len() {
        dns_nic = 0;
        NET_ST.with(|c| c.borrow_mut().dns_nic = 0);
    }
    let selected_nic = active_nics.get(dns_nic).copied();
    let current_dns_v4 = selected_nic.and_then(|n| {
        n.dns_servers
            .iter()
            .find_map(|s| s.parse::<std::net::Ipv4Addr>().ok())
    });

    let bench_snap: DnsBenchResult = bench_arc
        .as_ref()
        .map(|b| b.lock().unwrap_or_else(|e| e.into_inner()).clone())
        .unwrap_or_default();
    if bench_snap.running {
        ui.s.animating = true;
    }

    // Cartão de controle superior: seletor de adaptador, Benchmark, Aplicar vencedor, Flush e DoH.
    let ctrl_h = 104.0;
    let ctrl_r = rect(x, top, w, ctrl_h);
    ui.card(ctrl_r);
    let inner_x = ctrl_r.x + 14.0;
    let inner_w = (ctrl_r.w - 28.0).max(240.0);
    let row1_y = ctrl_r.y + 14.0;

    let gap = 8.0;
    let avail = (inner_w - 3.0 * gap).max(200.0);
    let nic_w = (avail * 0.22).clamp(112.0, 210.0);
    let flush_w = (avail * 0.16).clamp(92.0, 136.0);
    let test_w = (avail * 0.26).clamp(128.0, 196.0);
    let win_w = (avail - nic_w - flush_w - test_w).max(100.0);
    let nic_rect = rect(inner_x, row1_y, nic_w, 36.0);
    let test_rect = rect(nic_rect.right() + gap, row1_y, test_w, 36.0);
    let win_rect = rect(test_rect.right() + gap, row1_y, win_w, 36.0);
    let flush_rect = rect(win_rect.right() + gap, row1_y, flush_w, 36.0);

    let test_lbl = if bench_snap.running { "Testando…" } else { "Testar velocidade dos DNS" };
    if ui.button_prism("net-dns-bench", test_rect, test_lbl, !bench_snap.running) {
        let arc = nets::start_dns_benchmark(current_dns_v4);
        NET_ST.with(|c| c.borrow_mut().bench = Some(arc));
    }

    let winner_preset = bench_snap
        .rows
        .first()
        .filter(|r| r.ok_count > 0)
        .and_then(|r| r.preset_index);
    let can_apply_winner = app.elevated && !action_busy && !bench_snap.running && selected_nic.is_some() && winner_preset.is_some();
    if ui.button_tone("net-dns-win", win_rect, "Aplicar DNS vencedor (IPv4 + IPv6)", OK, can_apply_winner) {
        if let (Some(nic), Some(pidx)) = (selected_nic, winner_preset) {
            let nic_name = nic.name.clone();
            let doh = dns_doh;
            app.log(&format!("aplicou DNS vencedor ({}) em {nic_name}", DNS_PRESETS[pidx].name));
            NET_ST.with(|c| {
                let mut ns = c.borrow_mut();
                spawn_net_action(&mut ns, move || {
                    let msg = nets::apply_dns_preset(&nic_name, pidx, doh);
                    let refreshed_nets = if msg.is_ok() { Some(nets::list()) } else { None };
                    NetActionOutcome { msg, refreshed_nets, refresh_conns: false, update_dns_note: true }
                });
            });
        }
    }

    if ui.button_ex("net-dns-flush", flush_rect, "Limpar cache DNS", false, !action_busy) {
        NET_ST.with(|c| {
            let mut ns = c.borrow_mut();
            spawn_net_action(&mut ns, || NetActionOutcome {
                msg: nets::flush_dns_cache(),
                refreshed_nets: None,
                refresh_conns: false,
                update_dns_note: true,
            });
        });
    }

    let row2_y = ctrl_r.y + 62.0;
    let doh_w = (inner_w * 0.56).max(260.0);
    if ui.switch(
        "net-dns-doh",
        rect(inner_x, row2_y, doh_w, 28.0),
        "Ativar DNS criptografado (DoH nativo do Windows 11)",
        &mut dns_doh,
    ) {
        NET_ST.with(|c| c.borrow_mut().dns_doh = dns_doh);
    }

    let note_r = rect(inner_x + doh_w + 12.0, row2_y, (inner_w - doh_w - 12.0).max(120.0), 28.0);
    if !app.elevated {
        ui.c.text_fit(note_r, "Requer Administrador para aplicar DNS no adaptador.", 12.0, WARN, Align::Right, Weight::Regular);
    } else if let Some((msg, ok)) = &dns_note {
        ui.c.text_fit(note_r, msg, 12.0, if *ok { OK } else { REC }, Align::Right, Weight::Regular);
    } else if let Some(ip) = current_dns_v4 {
        ui.c.text_fit(note_r, &format!("DNS IPv4 atual: {ip}"), 12.0, MUTED, Align::Right, Weight::Regular);
    }

    // Tabela ranqueada dos 6 provedores DNS.
    let tbl_y = ctrl_r.bottom() + 10.0;
    let tbl_r = rect(x, tbl_y, w, (area_h - tbl_y - 16.0).max(160.0));
    ui.card(tbl_r);

    let list_r = rect(tbl_r.x + 8.0, tbl_r.y + 38.0, (tbl_r.w - 16.0).max(260.0), (tbl_r.bottom() - (tbl_r.y + 44.0)).max(60.0));
    let row_x = list_r.x + 4.0;
    let row_w = (list_r.w - 8.0).max(240.0);
    let col_x = row_x + 8.0;
    let hy = tbl_r.y + 10.0;
    let (col_rank, col_name, col_bar, col_max, col_rel, col_act) = nets_dns_cols(row_w);
    let x_name = col_x + col_rank + 6.0;
    let x_bar = x_name + col_name + 10.0;
    let x_max = x_bar + col_bar + 8.0;
    let x_rel = x_max + col_max + 8.0;
    let x_act = x_rel + col_rel + 8.0;

    ui.c.text(rect(col_x, hy, col_rank, 20.0), "#", 11.5, MUTED, Align::Left, Weight::Semibold);
    ui.c.text(rect(x_name, hy, col_name, 20.0), "Provedor DNS", 11.5, MUTED, Align::Left, Weight::Semibold);
    ui.c.text(rect(x_bar, hy, col_bar, 20.0), "Mediana (p50)", 11.5, MUTED, Align::Left, Weight::Semibold);
    ui.c.text(rect(x_max, hy, col_max, 20.0), "Pior (max)", 11.5, MUTED, Align::Right, Weight::Semibold);
    ui.c.text(rect(x_rel, hy, col_rel, 20.0), "Resposta", 11.5, MUTED, Align::Center, Weight::Semibold);
    ui.c.text(rect(x_act, hy, col_act, 20.0), "Aplicar", 11.5, MUTED, Align::Center, Weight::Semibold);
    ui.c.line(tbl_r.x + 12.0, hy + 24.0, tbl_r.right() - 12.0, hy + 24.0, LINE, 1.0);
    let rows_to_draw: Vec<nets::DnsBenchRow> = if !bench_snap.rows.is_empty() {
        bench_snap.rows.clone()
    } else {
        let mut preview = Vec::with_capacity(6);
        preview.push(nets::DnsBenchRow {
            name: "Roteador / Atual".to_string(),
            ip: current_dns_v4.map_or_else(|| "DHCP".to_string(), |ip| ip.to_string()),
            preset_index: Some(0),
            p50_ms: None,
            max_ms: None,
            ok_count: 0,
            total: 3,
        });
        for (idx, p) in DNS_PRESETS.iter().enumerate().skip(1) {
            preview.push(nets::DnsBenchRow {
                name: p.name.to_string(),
                ip: format!("{} / {}", p.v4_primary, p.v4_secondary),
                preset_index: Some(idx),
                p50_ms: None,
                max_ms: None,
                ok_count: 0,
                total: 3,
            });
        }
        preview
    };

    let worst_p50 = rows_to_draw
        .iter()
        .filter_map(|r| r.p50_ms)
        .fold(20.0f32, f32::max);
    let tested = !bench_snap.rows.is_empty();
    let row_h = 54.0;
    ui.begin_scroll("net-dns-rows", list_r, rows_to_draw.len() as f32 * (row_h + 6.0));
    for (i, row) in rows_to_draw.iter().enumerate() {
        let rr = rect(row_x, list_r.y + i as f32 * (row_h + 6.0), row_w, row_h);
        let is_winner = tested && i == 0 && row.ok_count > 0;
        if is_winner {
            ui.c.round(rr, 9.0, OK.alpha(0.08));
            ui.c.round_line(rr, 9.0, OK.alpha(0.38), 1.0);
            ui.c.round(rect(rr.x + 2.0, rr.y + 8.0, 3.0, rr.h - 16.0), 1.5, OK);
        } else if ui.is_hover(rr) {
            ui.c.round(rr, 9.0, CARD2);
            ui.c.round_line(rr, 9.0, BORDER2.alpha(0.55), 1.0);
        } else {
            ui.c.round(rr, 9.0, BG.alpha(0.65));
            ui.c.round_line(rr, 9.0, LINE, 1.0);
        }

        let rank_s = if tested { format!("#{}", i + 1) } else { "·".to_string() };
        ui.c.text_raw(
            rect(col_x, rr.y, col_rank, rr.h),
            &rank_s,
            13.5,
            if is_winner { OK } else { MUTED },
            Align::Left,
            Weight::Semibold,
        );

        ui.c.text_fit(rect(x_name, rr.y + 7.0, col_name, 20.0), &row.name, 13.5, TEXT, Align::Left, Weight::Semibold);
        let sub_ip = match row.preset_index.and_then(|idx| DNS_PRESETS.get(idx)) {
            Some(p) if !p.v6_primary.is_empty() => format!("{} · IPv6 + DoH", p.v4_primary),
            _ => crate::i18n::tr(&row.ip).into_owned(),
        };
        ui.c.text_fit_raw(rect(x_name, rr.y + 28.0, col_name, 16.0), &sub_ip, 11.5, MUTED, Align::Left, Weight::Regular);

        if let Some(p50) = row.p50_ms {
            let frac = (p50 / worst_p50).clamp(0.06, 1.0);
            let bar_col = if is_winner || p50 < 20.0 { OK } else if p50 < 50.0 { ACCENT } else { WARN };
            ui.c.text_fit_raw(rect(x_bar, rr.y + 7.0, col_bar, 18.0), &fmt_ms(p50), 13.0, bar_col, Align::Left, Weight::Semibold);
            ui.progress_bar(rect(x_bar, rr.y + 31.0, (col_bar - 4.0).max(32.0), 7.0), frac, bar_col);
        } else {
            let lbl = if bench_snap.running { "Medindo…" } else if tested { "Timeout" } else { "Pronto para testar" };
            ui.c.text_fit(rect(x_bar, rr.y, col_bar, rr.h), lbl, 12.0, MUTED, Align::Left, Weight::Regular);
        }

        let max_s = row.max_ms.map_or_else(|| "—".to_string(), fmt_ms);
        ui.c.text_raw(rect(x_max, rr.y, col_max, rr.h), &max_s, 12.5, TEXT2, Align::Right, Weight::Regular);

        if tested {
            let rel_s = format!("{}/{}", row.ok_count, row.total);
            let rel_col = if row.ok_count == row.total { OK } else if row.ok_count > 0 { WARN } else { REC };
            let rw = (measure_raw(&rel_s, 11.5, Weight::Semibold) + 18.0).max(38.0);
            ui.badge_raw(x_rel + ((col_rel - rw) / 2.0).max(0.0), rr.y + 16.0, 22.0, &rel_s, rel_col);
        } else {
            ui.c.text_raw(rect(x_rel, rr.y, col_rel, rr.h), "—", 12.5, MUTED, Align::Center, Weight::Regular);
        }

        let act_r = rect(x_act, rr.y + 11.0, col_act, 32.0);
        let can_row = app.elevated && !action_busy && selected_nic.is_some() && row.preset_index.is_some();
        let act_lbl = if row.preset_index == Some(0) { "DHCP" } else { "Aplicar" };
        if ui.button_tone(&format!("net-dns-apply-{i}"), act_r, act_lbl, if is_winner { OK } else { ACCENT }, can_row) {
            if let (Some(nic), Some(pidx)) = (selected_nic, row.preset_index) {
                let nic_name = nic.name.clone();
                let doh = dns_doh;
                app.log(&format!("aplicou DNS {} em {nic_name}", DNS_PRESETS[pidx].name));
                NET_ST.with(|c| {
                    let mut ns = c.borrow_mut();
                    spawn_net_action(&mut ns, move || {
                        let msg = nets::apply_dns_preset(&nic_name, pidx, doh);
                        let refreshed_nets = if msg.is_ok() { Some(nets::list()) } else { None };
                        NetActionOutcome { msg, refreshed_nets, refresh_conns: false, update_dns_note: true }
                    });
                });
            }
        }
    }
    ui.end_scroll();

    // Seletor de adaptador desenhado por último para que o dropdown abra acima de tudo.
    if nic_names.is_empty() {
        ui.c.round(nic_rect, 9.0, BG);
        ui.c.round_line(nic_rect, 9.0, BORDER, 1.0);
        ui.c.text_fit(nic_rect.inset_xy(10.0, 0.0), "Sem adaptador ativo", 12.5, MUTED, Align::Left, Weight::Regular);
    } else if ui.select("net-dns-nic", nic_rect, &nic_names, &mut dns_nic) {
        NET_ST.with(|c| c.borrow_mut().dns_nic = dns_nic);
    }
}

fn draw_nets_connections(ui: &mut Ui, app: &mut App, x: f32, top: f32, w: f32, area_h: f32) {
    use crate::sys::nets;

    // Mantém ETW leve de rede ativo sob demanda enquanto esta aba está aberta (como Admin).
    if app.elevated {
        crate::sys::etw::keep_net_rates_alive();
    }

    // Atualiza tabela automaticamente a cada 2 s enquanto esta aba está aberta (sem bloquear UI).
    let (mut query, conns, fw_count, qos_count, loading, mutating) = NET_ST.with(|c| {
        let mut ns = c.borrow_mut();
        let stale = ns.conn_last.map_or(true, |t| t.elapsed() >= Duration::from_secs(2));
        if stale && ns.conn_job.is_none() {
            spawn_conn_refresh(&mut ns, false);
        }
        (
            ns.query.clone(),
            std::sync::Arc::clone(&ns.conns),
            ns.fw_count,
            ns.qos_count,
            ns.conn_job.is_some(),
            ns.action.is_some(),
        )
    });

    // Barra superior: busca + contadores + Atualizar + Limpar regras Prisma.
    let bar_h = 36.0;
    let clear_w = 156.0;
    let ref_w = 92.0;
    let search_w = (w * 0.36).clamp(210.0, 340.0);
    let search_r = rect(x, top, search_w, bar_h);
    if ui.search("net-conn-q", search_r, &mut query, "Filtrar programa ou IP remoto…") {
        NET_ST.with(|c| c.borrow_mut().query = query.clone());
    }

    let clear_r = rect(x + w - clear_w, top, clear_w, bar_h);
    let ref_r = rect(clear_r.x - 8.0 - ref_w, top, ref_w, bar_h);
    let sum_r = rect(search_r.right() + 10.0, top, (ref_r.x - 10.0 - (search_r.right() + 10.0)).max(60.0), bar_h);

    let total_estab: u32 = conns.iter().map(|e| e.tcp_established).sum();
    let sum_txt = format!(
        "{} apps · {} TCP · {} Firewall · {} QoS",
        conns.len(),
        total_estab,
        fw_count,
        qos_count
    );
    ui.c.text_fit_raw(sum_r, &sum_txt, 12.0, TEXT2, Align::Left, Weight::Regular);

    if ui.button_ex("net-conn-ref", ref_r, if loading { "…" } else { "Atualizar" }, false, !loading) {
        NET_ST.with(|c| spawn_conn_refresh(&mut c.borrow_mut(), true));
    }

    let can_clear = app.elevated && !mutating && (fw_count > 0 || qos_count > 0);
    if ui.button_tone("net-conn-clear", clear_r, "Limpar regras Prisma", WARN, can_clear) {
        ui.ask(
            "net-clear-all",
            "Remover todas as regras do Prisma?",
            "Remove todos os bloqueios do grupo 'Prisma Firewall' e todas as políticas QoS DSCP 46 criadas pelo Prisma.",
        );
    }

    let mut y = top + bar_h + 10.0;
    if !app.elevated {
        let hint = "Conexões TCP/UDP ativas sem privilégios. Abra o Prisma como Administrador para alternar Firewall (Entrada+Saída), QoS Jogo (DSCP 46) e taxas ETW por app.";
        let bh = Ui::banner_h(w, "", hint);
        ui.banner(rect(x, y, w, bh), "", hint, WARN);
        y += bh + 10.0;
    }

    let q = query.trim().to_ascii_lowercase();
    let filtered: Vec<&nets::AppNetEntry> = conns
        .iter()
        .filter(|e| {
            if q.is_empty() {
                return true;
            }
            e.exe_name.to_ascii_lowercase().contains(&q)
                || e.sample_remote.to_ascii_lowercase().contains(&q)
                || e.exe_path.to_ascii_lowercase().contains(&q)
        })
        .collect();

    let list_r = rect(x, y, w, (area_h - y - 16.0).max(140.0));
    if filtered.is_empty() {
        ui.card(list_r);
        let msg = if loading && conns.is_empty() {
            "Lendo conexões ativas…"
        } else {
            "Nenhum programa encontrado com o filtro atual."
        };
        ui.c.text(list_r, msg, 13.5, MUTED, Align::Center, Weight::Regular);
        return;
    }

    let row_h = 62.0;
    let step_h = row_h + 6.0;
    ui.begin_scroll("net-conns", list_r, filtered.len() as f32 * step_h);
    let first = (ui.scroll_y() / step_h) as usize;
    let last = first + (list_r.h / step_h) as usize + 2;
    let (name_w, sock_w, rate_w, qos_w, fw_w) = nets_conn_cols(list_r.w);
    for (i, e) in filtered.iter().enumerate().take(last).skip(first) {
        let rr = rect(list_r.x, list_r.y + i as f32 * step_h, list_r.w, row_h);
        if e.fw_blocked {
            ui.c.round(rr, 10.0, REC.alpha(0.07));
            ui.c.round_line(rr, 10.0, REC.alpha(0.36), 1.0);
            ui.c.round(rect(rr.x + 2.0, rr.y + 10.0, 3.0, rr.h - 20.0), 1.5, REC);
        } else if e.qos_active {
            ui.c.round(rr, 10.0, OK.alpha(0.06));
            ui.c.round_line(rr, 10.0, OK.alpha(0.34), 1.0);
            ui.c.round(rect(rr.x + 2.0, rr.y + 10.0, 3.0, rr.h - 20.0), 1.5, OK);
        } else if ui.is_hover(rr) {
            ui.card_on(rr);
        } else {
            ui.card(rr);
        }

        // Botões à direita: QoS Jogo (DSCP 46) e Bloquear/Desbloquear no Firewall.
        let fw_r = rect(rr.right() - 12.0 - fw_w, rr.y + 15.0, fw_w, 32.0);
        let qos_r = rect(fw_r.x - 8.0 - qos_w, rr.y + 15.0, qos_w, 32.0);

        // Ícone + nome + endpoint remoto.
        let icon_r = rect(rr.x + 12.0, rr.y + 17.0, 28.0, 28.0);
        ui.file_icon(&e.exe_path, &e.exe_name, icon_r);
        let nx = icon_r.right() + 10.0;
        let nw = (name_w - 38.0).max(80.0);
        let title_str = if e.pids.len() > 1 {
            format!("{} ({})", app_name(&e.exe_name), e.pids.len())
        } else {
            app_name(&e.exe_name).to_string()
        };
        ui.c.text_fit_raw(rect(nx, rr.y + 10.0, nw, 20.0), &title_str, 13.5, TEXT, Align::Left, Weight::Semibold);
        if !e.sample_remote.is_empty() {
            ui.c.text_fit(rect(nx, rr.y + 33.0, nw, 18.0), &format!("Remoto: {}", e.sample_remote), 11.5, MUTED, Align::Left, Weight::Regular);
        } else {
            let sub_lbl = if e.system_protected {
                "Processo protegido do sistema"
            } else if e.tcp_listen > 0 {
                "Escutando conexões locais"
            } else if e.udp_endpoints > 0 {
                "Sockets UDP ativos"
            } else if e.rx_bps > 0 || e.tx_bps > 0 {
                "Tráfego recente (ETW)"
            } else if e.fw_blocked {
                "Regra de bloqueio ativa (sem sockets abertos)"
            } else if e.qos_active {
                "Política QoS ativa (sem sockets abertos)"
            } else {
                "Conexão TCP em encerramento / aguardando"
            };
            ui.c.text_fit(rect(nx, rr.y + 33.0, nw, 18.0), sub_lbl, 11.5, MUTED, Align::Left, Weight::Regular);
        }

        // Contagem TCP / Escuta / UDP.
        let sx = rr.x + 12.0 + name_w + 10.0;
        ui.c.text_fit(
            rect(sx, rr.y + 11.0, sock_w, 18.0),
            &format!("{} TCP ativas", e.tcp_established),
            12.5,
            if e.tcp_established > 0 { TEXT } else { MUTED },
            Align::Left,
            Weight::Semibold,
        );
        ui.c.text_fit(
            rect(sx, rr.y + 33.0, sock_w, 18.0),
            &format!("{} escuta · {} UDP", e.tcp_listen, e.udp_endpoints),
            11.5,
            MUTED,
            Align::Left,
            Weight::Regular,
        );

        // Taxas ao vivo Rx/Tx via ETW.
        let rx_x = sx + sock_w + 10.0;
        let has_io = e.rx_bps > 0 || e.tx_bps > 0;
        ui.c.text_fit_raw(
            rect(rx_x, rr.y + 11.0, rate_w, 18.0),
            &if has_io { format!("↓ {}", fmt_rate(e.rx_bps)) } else { "↓ —".to_string() },
            12.5,
            if e.rx_bps > 0 { ACCENT } else { MUTED },
            Align::Left,
            Weight::Semibold,
        );
        ui.c.text_fit_raw(
            rect(rx_x, rr.y + 33.0, rate_w, 18.0),
            &if has_io { format!("↑ {}", fmt_rate(e.tx_bps)) } else { "↑ —".to_string() },
            11.5,
            if e.tx_bps > 0 { OK } else { MUTED },
            Align::Left,
            Weight::Regular,
        );

        let app_key = stable_app_key(e);
        let can_qos = app.elevated && !mutating && !e.system_protected && e.exe_name.to_ascii_lowercase().ends_with(".exe");
        let qos_lbl = if e.qos_active { "QoS DSCP 46 ✓" } else { "QoS Jogo (46)" };
        if ui.button_tone(&format!("net-qos-{app_key:08x}"), qos_r, qos_lbl, if e.qos_active { OK } else { ACCENT }, can_qos) {
            let exe = e.exe_name.clone();
            let enable = !e.qos_active;
            app.log(&format!("{} QoS DSCP 46 para {exe}", if enable { "ativou" } else { "removeu" }));
            NET_ST.with(|c| {
                let mut ns = c.borrow_mut();
                spawn_net_action(&mut ns, move || {
                    let msg = nets::set_app_gaming_qos(&exe, enable).map(|()| {
                        if enable {
                            format!("QoS Jogo (DSCP 46) ativado para {exe}.")
                        } else {
                            format!("QoS Jogo removido de {exe}.")
                        }
                    });
                    NetActionOutcome { msg, refreshed_nets: None, refresh_conns: true, update_dns_note: false }
                });
            });
        }
        if e.system_protected {
            ui.tip(qos_r, "Processo do sistema protegido contra alteração.");
        }

        let can_fw = app.elevated && !mutating && !e.system_protected && !e.exe_path.is_empty();
        let fw_lbl = if e.fw_blocked { "Desbloquear" } else { "Bloquear" };
        if ui.button_tone(&format!("net-fw-{app_key:08x}"), fw_r, fw_lbl, if e.fw_blocked { OK } else { REC }, can_fw) {
            let path = e.exe_path.clone();
            let label = app_name(&e.exe_name).to_string();
            let block = !e.fw_blocked;
            app.log(&format!("{} no Firewall: {label}", if block { "bloqueou" } else { "desbloqueou" }));
            NET_ST.with(|c| {
                let mut ns = c.borrow_mut();
                spawn_net_action(&mut ns, move || {
                    let msg = nets::set_app_firewall_block(&path, &label, block).map(|()| {
                        if block {
                            format!("{label} bloqueado no Firewall do Windows (Entrada + Saída).")
                        } else {
                            format!("{label} desbloqueado no Firewall do Windows.")
                        }
                    });
                    NetActionOutcome { msg, refreshed_nets: None, refresh_conns: true, update_dns_note: false }
                });
            });
        }
        if e.system_protected {
            ui.tip(fw_r, "Processo do sistema/Prisma não pode ser bloqueado.");
        }
    }
    ui.end_scroll();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redes_three_view_columns_stay_bounded_across_1100_to_1600px() {
        // Largura útil = win_w - SIDE_W(216) - margens(56) = 828..1328px.
        for win_w in [1100.0f32, 1280.0, 1440.0, 1600.0] {
            let w = win_w - 216.0 - 56.0;

            // View 0: Adaptadores & Ping
            let (tw, sw, spark_w) = nets_adapters_cols(w);
            assert!(tw >= 190.0 && sw >= 120.0 && spark_w >= 136.0);
            assert!(16.0 + tw + 18.0 + sw + 14.0 + spark_w + 16.0 <= w + 0.5, "adapters overflow at win_w={win_w}");

            // View 1: DNS & Benchmark
            let dns_row_w = (w - 16.0 - 8.0).max(240.0);
            let (c_rank, c_name, c_bar, c_max, c_rel, c_act) = nets_dns_cols(dns_row_w);
            assert!(c_name >= 60.0 && c_bar >= 60.0);
            let dns_total = 8.0 + c_rank + 6.0 + c_name + 10.0 + c_bar + 8.0 + c_max + 8.0 + c_rel + 8.0 + c_act + 8.0;
            assert!(dns_total <= dns_row_w + 0.5, "dns cols ({dns_total}) overflow {dns_row_w} at win_w={win_w}");

            // View 2: Conexões, Firewall & QoS
            let (name_w, sock_w, rate_w, qos_w, fw_w) = nets_conn_cols(w);
            assert!(name_w >= 120.0 && sock_w >= 112.0 && rate_w >= 112.0);
            let conn_total = 12.0 + name_w + 10.0 + sock_w + 10.0 + rate_w + 14.0 + qos_w + 8.0 + fw_w + 12.0;
            assert!(conn_total <= w + 0.5, "conn cols ({conn_total}) overflow {w} at win_w={win_w}");
        }
    }

    #[test]
    fn sparkline_normalization_and_storage_helpers() {
        // RTT com pico > 100 ms (Bufferbloat) escala sem saturar plano em 100%.
        let rtt = normalize_sparkline(&[12.0, 20.0, 200.0, 50.0], 50.0);
        assert_eq!(rtt.len(), 4);
        assert!((rtt[0] - 6.0).abs() < 0.01);
        assert!((rtt[2] - 100.0).abs() < 0.01);
        assert!((rtt[3] - 25.0).abs() < 0.01);

        // Velocidade Gigabit > 100 Mbps escala para 0..=100.
        let mbps = normalize_sparkline(&[0.0, 500.0, 1000.0], 10.0);
        assert_eq!(mbps, vec![0.0, 50.0, 100.0]);

        // Helpers de volume, tamanho, horas, ms e vereditos de disco.
        let v_lbl = Volume { letter: 'D', label: "Jogos".into(), total: 0, free: 0 };
        let v_empty = Volume { letter: 'E', label: String::new(), total: 0, free: 0 };
        assert_eq!(vol_name(&v_lbl), "D: (Jogos)");
        assert_eq!(vol_name(&v_empty), "E:");
        assert_eq!(fmt_size(500_000_000_000), "500 GB");
        assert!(fmt_size(2_000_000_000_000).ends_with(" TB"));
        assert_eq!(fmt_hours(120), "120 h");
        assert!(fmt_hours(24 * 365 * 2).contains("anos"));
        assert!(fmt_ms(4.5).ends_with(" ms") && fmt_ms(24.6) == "25 ms");

        assert_eq!(outcome(&Job::Scan('D'), 0, 'C').1, OK);
        assert_eq!(outcome(&Job::Scan('D'), 2, 'C').1, WARN);
        assert_eq!(outcome(&Job::Repair { letter: 'C', sectors: false }, 0, 'C').1, WARN);
        assert_eq!(outcome(&Job::Optimize { letter: 'D', ssd: true }, 0, 'C').0, "Otimização (TRIM) concluída.");
        assert_eq!(outcome(&Job::Optimize { letter: 'D', ssd: false }, 0, 'C').0, "Desfragmentação concluída.");
        assert_eq!(outcome(&Job::Scan('D'), -1, 'C').1, REC);
    }
}

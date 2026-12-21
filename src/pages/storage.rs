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

fn draw_nets(ui: &mut Ui, app: &mut App, a: Rect) {
    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let kpi_y = 86.0;
    let kpi_h = 74.0;
    let up_n = app.nets.iter().filter(|n| n.up).count();
    let down_sum: u64 = app.nets.iter().map(|n| n.down_rate).sum();
    let up_sum: u64 = app.nets.iter().map(|n| n.up_rate).sum();
    let kw = (w - 24.0) / 3.0;
    let net_kpis = [
        ("Adaptadores", format!("{up_n} {}", crate::i18n::tr("conectados")), format!("{} {}", crate::i18n::tr("de"), app.nets.len()), if up_n > 0 { OK } else { MUTED }),
        ("Baixando", fmt_rate(down_sum), crate::i18n::tr("soma ao vivo").into_owned(), ACCENT),
        ("Enviando", fmt_rate(up_sum), crate::i18n::tr("soma ao vivo").into_owned(), ACCENT),
    ];
    for (i, (lbl, val, sub, col)) in net_kpis.iter().enumerate() {
        ui.kpi_card(rect(x + i as f32 * (kw + 12.0), kpi_y, kw, kpi_h), lbl, val, sub, *col);
    }

    let top = kpi_y + kpi_h + 12.0;
    let list = rect(x, top, w, (a.h - top - 20.0).max(120.0));
    let row_h = 104.0;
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
        let tw = (r.w * 0.40).max(180.0);
        ui.c.text_fit_raw(rect(tx, r.y + 12.0, tw, 22.0), &n.name, 14.5, TEXT, Align::Left, Weight::Semibold);
        ui.c.text_fit_raw(rect(tx, r.y + 35.0, tw, 18.0), &n.desc, 12.5, MUTED, Align::Left, Weight::Regular);
        let bw = ui.badge_dot(tx, r.y + 62.0, 22.0, if n.up { "Conectado" } else { "Desconectado" }, if n.up { OK } else { MUTED });
        if n.up {
            let speed = if n.speed >= 1_000_000_000 {
                format!("{} Gbps", n.speed / 1_000_000_000)
            } else {
                format!("{} Mbps", n.speed / 1_000_000)
            };
            let info = if n.ip.is_empty() { speed } else { format!("{speed} · {}", n.ip) };
            ui.c.text_fit_raw(rect(tx + bw + 8.0, r.y + 62.0, (tw - bw - 8.0).max(0.0), 22.0), &info, 12.5, TEXT2, Align::Left, Weight::Regular);
        }

        let sx = tx + tw + 20.0;
        let spark_w = (r.w * 0.24).clamp(140.0, 220.0);
        let sw = (r.right() - 16.0 - spark_w - 16.0 - sx).max(140.0);
        ui.c.text_fit_raw(rect(sx, r.y + 16.0, sw, 20.0), &format!("{} {}", crate::i18n::tr("Baixando"), fmt_rate(n.down_rate)), 13.0, TEXT, Align::Left, Weight::Semibold);
        ui.c.text_fit_raw(rect(sx, r.y + 38.0, sw, 20.0), &format!("{} {}", crate::i18n::tr("Enviando"), fmt_rate(n.up_rate)), 13.0, TEXT2, Align::Left, Weight::Regular);
        let t = format!("Total: {} recebidos, {} enviados", fmt_mem(n.total_down), fmt_mem(n.total_up));
        ui.c.text_fit_raw(rect(sx, r.y + 64.0, sw, 18.0), &t, 12.0, MUTED, Align::Left, Weight::Regular);

        let g = rect(r.right() - 16.0 - spark_w, r.y + 22.0, spark_w, 56.0);
        ui.c.round(g, 6.0, BG);
        ui.c.round_line(g, 6.0, BORDER, 1.0);
        ui.c.sparkline(g.inset(2.0), &n.hist, if n.up { OK } else { MUTED }, 1.6);
    }
    ui.end_scroll();
}

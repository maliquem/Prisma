//! Página Lembretes: lista filtrável/ordenável, histórico (10 a 200),
//! regras por importância e por tipo (estilo, som WASAPI, sempre no topo, FSE),
//! Telegram (WinHTTP + Cofre do Windows) e sincronização (Google Drive + P2P iroh).

use std::collections::HashSet;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use super::*;
use crate::i18n::tr;
use crate::reminders::notify::{self, NotifPayload};
use crate::reminders::p2p::{self, P2pSnapshot};
use crate::reminders::sound;
use crate::reminders::sync_drive;
use crate::reminders::telegram;
use crate::reminders::{
    self, days_in_month, fmt_datetime, fold_str, local_civil_to_utc, local_now_civil, new_id, parse_app_cmd,
    parse_quick_add, reminder_types, utc_to_local_civil, validate_trigger, validate_url, HistoryEntry, Importance,
    NotifPos, NotifRule, NotifStyle, Reminder, RemindersState, Repeat, SortBy, SoundKind, TelegramWhen, Trigger,
    TriggerKind, TriggerMode, TypeRule, HIST_MAX, HIST_MIN,
};
use crate::ui::a11y::Role;

const DAYS_SHORT: [&str; 7] = ["Dom", "Seg", "Ter", "Qua", "Qui", "Sex", "Sáb"];
const DURATIONS: [(u32, &str); 5] = [(5, "5 s"), (12, "12 s"), (30, "30 s"), (60, "60 s"), (0, "Até confirmar")];

#[derive(Default)]
struct ListCache {
    folded_rev: u64,
    folded_hay: Vec<Vec<u8>>,
    folded_kind: Vec<Vec<u8>>,
    folded_title: Vec<Vec<u8>>,
    types: Vec<String>,
    type_counts: Vec<usize>,
    next_up_idx: Option<usize>,

    key_rev: u64,
    key_search: String,
    key_filter: usize,
    key_sort: usize,
    key_tab: usize,
    indices: Vec<usize>,
    valid: bool,
}

#[derive(Default)]
pub struct Data {
    pub tab: usize,
    pub rev: u64,
    snap: RemindersState,
    p2p: P2pSnapshot,
    drive: (bool, Option<String>, u64),
    tg_hint: Option<String>,
    tg_hint_loaded: bool,
    tg_status: Option<(bool, String)>,
    read_at: Option<Instant>,
    search: String,
    quick_add: String,
    filter_type: usize,
    sort_by: usize,
    list_cache: ListCache,
    pair_input: String,
    new_rule_type: usize,
    custom_rule_type: String,
    token_modal: Option<String>,
    edit: Option<Editor>,
    test: bool,
    test_popup: bool,
    pub notifs_h: f32,
    pub sync_h: f32,
    pub tg_card_h: f32,
    pub sync_card_h: f32,
}

pub struct Editor {
    editing_id: Option<String>,
    title: String,
    kind_idx: usize,
    custom_kind: String,
    imp: usize,
    day: u32,
    month: u32,
    year: u32,
    hour: u32,
    minute: u32,
    repeat_kind: usize,
    repeat_days: u8,
    repeat_every: u32,
    body: String,
    trig_kind: usize,
    trig_mode: usize,
    trig_val: String,
    telegram: bool,
    fse: bool,
    err: Option<String>,
    scroll_h: f32,
}

impl Editor {
    fn new(r: Option<&Reminder>, types: &[String], snap: &RemindersState) -> Self {
        let (y, m, d, h, mi) = match r {
            Some(x) => utc_to_local_civil(x.effective_due()),
            None => {
                let (y, m, d, h, mi) = local_now_civil();
                (y, m, d, (h + 1) % 24, (mi / 5) * 5)
            }
        };
        let kind_idx = r
            .and_then(|x| types.iter().position(|t| t.eq_ignore_ascii_case(&x.kind)))
            .unwrap_or(if r.is_some() { types.len() } else { 0 });
        let custom_kind = if kind_idx >= types.len() {
            r.map(|x| x.kind.clone()).unwrap_or_default()
        } else {
            String::new()
        };
        let (rk, rdays, revery) = match r.map(|x| &x.repeat) {
            Some(Repeat::Daily) => (1, 0b0111110, 2),
            Some(Repeat::Weekly { days }) => (2, *days, 2),
            Some(Repeat::Monthly { .. }) => (3, 0b0111110, 2),
            Some(Repeat::EveryMinutes(n)) => (4, 0b0111110, (*n).max(1)),
            Some(Repeat::EveryHours(n)) => (5, 0b0111110, (*n).max(1)),
            _ => (0, 0b0111110, 2),
        };
        let imp = r.map_or(1, |x| x.importance as usize);
        Self {
            editing_id: r.map(|x| x.id.clone()),
            title: r.map_or_else(String::new, |x| x.title.clone()),
            kind_idx,
            custom_kind,
            imp,
            day: d,
            month: m,
            year: y.max(2024) as u32,
            hour: h,
            minute: mi,
            repeat_kind: rk,
            repeat_days: rdays,
            repeat_every: revery,
            body: r.map_or_else(String::new, |x| x.body.clone()),
            trig_kind: r.map_or(0, |x| x.trigger.kind as usize),
            trig_mode: r.map_or(0, |x| x.trigger.mode as usize),
            trig_val: r.map_or_else(String::new, |x| x.trigger.value.clone()),
            telegram: r.map_or_else(|| snap.imp_rules[imp].telegram, |x| x.telegram),
            fse: r.map_or_else(|| snap.imp_rules[imp].fse_priority, |x| snap.effective_fse(x)),
            err: None,
            scroll_h: 480.0,
        }
    }
}

impl Data {
    fn refresh(&mut self, force: bool) {
        if self.test {
            return;
        }
        if !self.tg_hint_loaded {
            self.refresh_tg_hint();
        }
        let rev = reminders::revision();
        if !force && self.rev == rev && self.read_at.is_some_and(|t| t.elapsed() < Duration::from_millis(750)) {
            return;
        }
        self.rev = rev;
        self.read_at = Some(Instant::now());
        self.snap = reminders::snapshot();
        self.p2p = p2p::snapshot();
        self.drive = reminders::drive_status();
        self.tg_status = reminders::telegram_status();
    }

    fn refresh_tg_hint(&mut self) {
        if self.test {
            return;
        }
        self.tg_hint = telegram::token_hint();
        self.tg_hint_loaded = true;
    }

    fn stale(&mut self) {
        if self.test {
            self.rev = self.rev.wrapping_add(1).max(1);
            self.list_cache.valid = false;
            return;
        }
        self.read_at = None;
        self.rev = 0;
        self.list_cache.valid = false;
    }

    /// Mantém lista filtrada/ordenada + chaves dobradas em cache por `(rev, search, filter_type, sort_by, tab)`.
    /// Em quadros estáveis a 60 FPS faz zero clones e zero chamadas a `fold_str`.
    fn ensure_list_cache(&mut self) {
        let rems = &self.snap.doc.reminders;
        let rev = self.rev;
        let need_fold = !self.list_cache.valid || self.list_cache.folded_rev != rev || self.list_cache.folded_hay.len() != rems.len();
        if need_fold {
            self.list_cache.folded_rev = rev;
            self.list_cache.folded_hay.clear();
            self.list_cache.folded_kind.clear();
            self.list_cache.folded_title.clear();
            self.list_cache.folded_hay.reserve(rems.len());
            self.list_cache.folded_kind.reserve(rems.len());
            self.list_cache.folded_title.reserve(rems.len());
            let mut next_up: Option<(usize, i64)> = None;
            for (i, r) in rems.iter().enumerate() {
                let ft = fold_str(&r.title);
                let mut hay = ft.clone();
                hay.push(b' ');
                hay.extend_from_slice(&fold_str(&r.body));
                hay.push(b' ');
                let fk = fold_str(&r.kind);
                hay.extend_from_slice(&fk);
                self.list_cache.folded_title.push(ft);
                self.list_cache.folded_kind.push(fk);
                self.list_cache.folded_hay.push(hay);
                if r.enabled {
                    let eff = r.effective_due();
                    if next_up.is_none_or(|(_, best)| eff < best) {
                        next_up = Some((i, eff));
                    }
                }
            }
            self.list_cache.types = reminder_types(rems);
            self.list_cache.type_counts.clear();
            self.list_cache.type_counts.push(rems.len());
            for t in &self.list_cache.types {
                self.list_cache.type_counts.push(rems.iter().filter(|r| r.kind.eq_ignore_ascii_case(t)).count());
            }
            self.list_cache.next_up_idx = next_up.map(|(i, _)| i);
            self.list_cache.valid = false;
        }

        let max_filter = self.list_cache.types.len();
        if self.filter_type > max_filter {
            self.filter_type = 0;
        }

        if self.list_cache.valid
            && self.list_cache.key_rev == rev
            && self.list_cache.key_filter == self.filter_type
            && self.list_cache.key_sort == self.sort_by
            && self.list_cache.key_tab == self.tab
            && self.list_cache.key_search == self.search
        {
            return;
        }

        let q = fold_str(&self.search);
        let filter_str = (self.filter_type > 0).then(|| self.list_cache.types[self.filter_type - 1].as_str());
        let sort = SortBy::ALL.get(self.sort_by).copied().unwrap_or(SortBy::Date);

        self.list_cache.indices.clear();
        for (i, r) in rems.iter().enumerate() {
            if let Some(ft) = filter_str {
                if !r.kind.eq_ignore_ascii_case(ft) {
                    continue;
                }
            }
            if !q.is_empty() {
                let hay = &self.list_cache.folded_hay[i];
                if !hay.windows(q.len()).any(|w| w == q.as_slice()) {
                    continue;
                }
            }
            self.list_cache.indices.push(i);
        }

        let folded_kind = &self.list_cache.folded_kind;
        let folded_title = &self.list_cache.folded_title;
        self.list_cache.indices.sort_by(|&ai, &bi| {
            let a = &rems[ai];
            let b = &rems[bi];
            match sort {
                SortBy::Date => b
                    .enabled
                    .cmp(&a.enabled)
                    .then_with(|| a.effective_due().cmp(&b.effective_due()))
                    .then_with(|| b.importance.cmp(&a.importance))
                    .then_with(|| a.id.cmp(&b.id)),
                SortBy::Importance => b
                    .importance
                    .cmp(&a.importance)
                    .then_with(|| a.effective_due().cmp(&b.effective_due()))
                    .then_with(|| a.id.cmp(&b.id)),
                SortBy::Type => folded_kind[ai]
                    .cmp(&folded_kind[bi])
                    .then_with(|| b.importance.cmp(&a.importance))
                    .then_with(|| a.effective_due().cmp(&b.effective_due()))
                    .then_with(|| a.id.cmp(&b.id)),
                SortBy::Title => folded_title[ai]
                    .cmp(&folded_title[bi])
                    .then_with(|| a.effective_due().cmp(&b.effective_due()))
                    .then_with(|| a.id.cmp(&b.id)),
            }
        });

        self.list_cache.key_rev = rev;
        self.list_cache.key_search.clear();
        self.list_cache.key_search.push_str(&self.search);
        self.list_cache.key_filter = self.filter_type;
        self.list_cache.key_sort = self.sort_by;
        self.list_cache.key_tab = self.tab;
        self.list_cache.valid = true;
    }
}

pub fn enter(app: &mut App) {
    app.rm.refresh_tg_hint();
    app.rm.refresh(true);
}

pub fn picked_exe(app: &mut App, path: &str) {
    if let Some(ed) = &mut app.rm.edit {
        ed.trig_kind = 2;
        ed.trig_val = path.to_string();
        ed.err = None;
    }
}

// ---------- Helpers visuais locais ----------

fn pill_width(text: &str) -> f32 {
    measure_raw(text, 11.5, Weight::Semibold) + 16.0
}

fn draw_pill(c: &Canvas, x: f32, y: f32, text: &str, col: Color, fill_alpha: f32) -> f32 {
    let w = pill_width(text);
    let r = rect(x, y, w, 22.0);
    c.round(r, 11.0, col.alpha(fill_alpha));
    c.round_line(r, 11.0, col.alpha(0.45), 1.0);
    c.text_raw(r, text, 11.5, col, Align::Center, Weight::Semibold);
    w
}

fn imp_color(imp: Importance) -> Color {
    match imp {
        Importance::Low => MUTED,
        Importance::Normal => ACCENT,
        Importance::High => WARN,
        Importance::Max => REC,
    }
}

/// Links clicáveis com acessibilidade e dica para criação/API de bots no Telegram.
fn draw_telegram_links(ui: &mut Ui, prefix: &str, x: f32, y: f32, w: f32, gap: f32) {
    let bf_lbl = "Abrir @BotFather";
    let doc_lbl = "Guia oficial de Bots";
    let bf_w = measure(bf_lbl, 12.0, Weight::Semibold, None).0 + 8.0;
    let doc_w = measure(doc_lbl, 12.0, Weight::Semibold, None).0 + 8.0;
    let bf_r = rect(x, y, bf_w.min(w * 0.48), 20.0);
    let doc_r = rect(bf_r.right() + gap, y, doc_w.min((w - bf_r.w - gap).max(40.0)), 20.0);
    ui.c.text_fit(bf_r, bf_lbl, 12.0, if ui.is_hover(bf_r) { TEXT } else { ACCENT }, Align::Left, Weight::Semibold);
    ui.tip(bf_r, "Crie o bot com /newbot no @BotFather e copie o token da API.");
    if ui.hit_as(&format!("{prefix}-botfather"), bf_r, bf_lbl, Role::Button, None) {
        crate::report::open_url("https://t.me/BotFather");
    }
    ui.c.text_fit(doc_r, doc_lbl, 12.0, if ui.is_hover(doc_r) { TEXT } else { ACCENT }, Align::Left, Weight::Semibold);
    ui.tip(doc_r, "Documentação oficial da Bot API do Telegram.");
    if ui.hit_as(&format!("{prefix}-docs"), doc_r, doc_lbl, Role::Button, None) {
        crate::report::open_url("https://core.telegram.org/bots/tutorial");
    }
}

fn clip_text(s: &str, size: f32, w: f32) -> String {
    clip_text_wt(s, size, Weight::Regular, w)
}

fn tr_action(raw: &str) -> String {
    let parts: Vec<String> = raw
        .split(" · ")
        .map(|part| {
            if let Some(rest) = part.strip_prefix("Adiado ") {
                if let Some(mins) = rest.strip_suffix(" min") {
                    if mins.trim().parse::<u32>().is_ok() {
                        return tr("Adiado {} min").replace("{}", mins.trim());
                    }
                }
            }
            tr(part).into_owned()
        })
        .collect();
    parts.join(" · ")
}

fn clip_text_wt(s: &str, size: f32, wt: Weight, w: f32) -> String {
    if w <= 12.0 || measure_raw(s, size, wt) <= w {
        return s.to_string();
    }
    let mut out = s.to_string();
    while !out.is_empty() && measure_raw(&format!("{out}…"), size, wt) > w {
        out.pop();
    }
    format!("{out}…")
}

// ---------- Desenho principal ----------

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    app.rm.refresh(false);

    if app.rm.test_popup {
        draw_popup_showcase(ui, a);
        return;
    }

    if app.rm.edit.is_some() || app.rm.token_modal.is_some() {
        ui.block();
    }

    // Cabeçalho com pílula de status de sincronização e botão "+ Novo lembrete".
    let new_lbl = tr("+ Novo lembrete");
    let new_w = (measure_raw(&new_lbl, 14.0, Weight::Semibold) + 28.0).max(150.0);
    let new_r = rect(a.right() - 28.0 - new_w, 26.0, new_w, 38.0);

    let (sync_text, sync_col) = sync_summary(&app.rm);
    let sync_active = app.rm.snap.drive_sync || (app.rm.snap.p2p_sync && app.rm.p2p.available);
    let sync_w = ((measure_raw(&sync_text, 11.5, Weight::Semibold) + if sync_active { 28.0 } else { 18.0 }).max(38.0)).min((a.w - 420.0).max(120.0));
    let sync_r = rect(new_r.x - 10.0 - sync_w, 34.0, sync_w, 22.0);
    let room = (a.right() - sync_r.x + 16.0).max(260.0);

    header_room(
        ui,
        a,
        "Lembretes",
        "Alertas com som, gatilhos, Telegram e sincronização.",
        room,
    );
    if sync_active {
        ui.badge_dot_raw(sync_r.x, sync_r.y, sync_r.h, &sync_text, sync_col);
    } else {
        ui.badge_raw(sync_r.x, sync_r.y, sync_r.h, &sync_text, sync_col);
    }
    if ui.button_prism("rem-new-btn", new_r, "+ Novo lembrete", true) {
        let types = reminder_types(&app.rm.snap.doc.reminders);
        app.rm.edit = Some(Editor::new(None, &types, &app.rm.snap));
    }

    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let active_count = app.rm.snap.doc.reminders.iter().filter(|r| r.enabled).count();
    let hist_len = app.rm.snap.doc.history.len();
    let hist_lim = app.rm.snap.history_limit;
    let peers_n = app.rm.p2p.peers.len();
    let tab_names = [
        format!("{} ({active_count})", tr("Lembretes")),
        format!("{} ({hist_len}/{hist_lim})", tr("Histórico")),
        tr("Notificações").into_owned(),
        if peers_n > 0 {
            format!("{} ({peers_n} PCs)", tr("Sincronização & Telegram"))
        } else {
            tr("Sincronização & Telegram").into_owned()
        },
    ];
    ui.tabs("rem-tabs", x, 86.0, &tab_names, &mut app.rm.tab, true, None);
    ui.c.line(x, 124.0, x + w, 124.0, LINE, 1.0);

    let body = rect(x, 134.0, w, (a.h - 150.0).max(160.0));
    match app.rm.tab {
        0 => draw_list(ui, app, body),
        1 => draw_history(ui, app, body),
        2 => draw_notifs(ui, app, body),
        _ => draw_sync(ui, app, body),
    }

    // Pergunta de confirmação de limpeza do histórico.
    if ui.answered("rem-hist-clear-ask") {
        if !app.rm.test {
            reminders::clear_history();
            app.rm.stale();
        } else {
            app.rm.snap.doc.history.clear();
        }
        app.toast.info("Histórico limpo");
    }

    if app.rm.edit.is_some() {
        draw_editor_modal(ui, app);
    } else if app.rm.token_modal.is_some() {
        draw_token_modal(ui, app);
    }
}

fn sync_summary(d: &Data) -> (String, Color) {
    let drive = d.snap.drive_sync;
    let p2p_on = d.snap.p2p_sync && d.p2p.available;
    let n = d.p2p.peers.len() + 1;
    match (drive, p2p_on) {
        (true, true) => (tr("Drive + P2P ativos ({} PCs)").replace("{}", &n.to_string()), OK),
        (true, false) => (tr("Drive ativo").into_owned(), OK),
        (false, true) => (tr("P2P ativo ({} PCs)").replace("{}", &n.to_string()), OK),
        (false, false) => (tr("Sincronização desligada").into_owned(), MUTED),
    }
}

fn snooze_item(app: &mut App, r: &Reminder) {
    let mins = app.rm.snap.snooze_mins.max(1);
    let now_s = reminders::utc_now_secs();
    let now_ms = reminders::utc_now_ms();
    let target = now_s + mins as i64 * 60;
    let note = format!("Adiado {mins} min");
    if !app.rm.test {
        let _ = reminders::snooze_reminder(&r.id, target, &note);
        app.rm.stale();
    } else {
        if let Some(it) = app.rm.snap.doc.reminders.iter_mut().find(|x| x.id == r.id) {
            it.enabled = true;
            it.snoozed_until_utc = Some(target);
            if !it.repeat.is_recurring() {
                it.due_utc = target;
            }
        }
        app.rm.snap.doc.history.insert(
            0,
            HistoryEntry {
                id: new_id(),
                reminder_id: r.id.clone(),
                fired_at_utc: r.effective_due(),
                ts_ms: now_ms,
                title: r.title.clone(),
                kind: r.kind.clone(),
                importance: r.importance,
                action: note,
                pc: reminders::my_pc_name(),
            },
        );
        app.rm.stale();
    }
    app.toast.info(&tr("Adiado por {} min").replace("{}", &mins.to_string()));
}

fn complete_item(app: &mut App, r: &Reminder) {
    let now_s = reminders::utc_now_secs();
    let now_ms = reminders::utc_now_ms();
    let eff = r.effective_due();
    if !app.rm.test {
        let id = r.id.clone();
        let pc = reminders::my_pc_name();
        reminders::mutate(|s| {
            let dev = s.device_id.clone();
            let lim = s.history_limit.clamp(HIST_MIN, HIST_MAX) as usize;
            if let Some(it) = s.doc.reminders.iter_mut().find(|x| x.id == id) {
                if !it.repeat.is_recurring() {
                    it.enabled = false;
                } else if let Some(next) = it.repeat.next_after(now_s, it.due_utc) {
                    it.due_utc = next;
                }
                it.snoozed_until_utc = None;
                it.last_ack_slot = Some(eff.max(it.last_ack_slot.unwrap_or(i64::MIN)));
                it.updated_at = now_ms;
                it.updated_by = dev;
                s.doc.history.insert(
                    0,
                    HistoryEntry {
                        id: new_id(),
                        reminder_id: it.id.clone(),
                        fired_at_utc: eff,
                        ts_ms: now_ms,
                        title: it.title.clone(),
                        kind: it.kind.clone(),
                        importance: it.importance,
                        action: "Concluído".into(),
                        pc,
                    },
                );
                s.doc.history.truncate(lim);
            }
        });
        notify::close_for(&r.id);
        app.rm.stale();
    } else {
        if let Some(it) = app.rm.snap.doc.reminders.iter_mut().find(|x| x.id == r.id) {
            if !it.repeat.is_recurring() {
                it.enabled = false;
            } else if let Some(next) = it.repeat.next_after(now_s, it.due_utc) {
                it.due_utc = next;
            }
            it.snoozed_until_utc = None;
        }
        app.rm.snap.doc.history.insert(
            0,
            HistoryEntry {
                id: new_id(),
                reminder_id: r.id.clone(),
                fired_at_utc: eff,
                ts_ms: now_ms,
                title: r.title.clone(),
                kind: r.kind.clone(),
                importance: r.importance,
                action: "Concluído".into(),
                pc: reminders::my_pc_name(),
            },
        );
        app.rm.stale();
    }
    app.toast.info("Lembrete concluído e registrado no histórico");
}

fn add_quick_reminder(app: &mut App, title: String, due_utc: i64, repeat: Repeat, importance: Importance, kind: &str) {
    let rule = &app.rm.snap.imp_rules[importance as usize];
    let item = Reminder {
        id: new_id(),
        enabled: true,
        title: title.clone(),
        kind: kind.into(),
        importance,
        body: String::new(),
        due_utc,
        snoozed_until_utc: None,
        last_fired_slot: None,
        last_ack_slot: None,
        repeat,
        trigger: Trigger::default(),
        telegram: rule.telegram,
        fse: rule.fse_priority,
        fse_override: None,
        updated_at: reminders::utc_now_ms(),
        updated_by: app.rm.snap.device_id.clone(),
    };
    if !app.rm.test {
        reminders::upsert_reminder(item);
        app.rm.refresh(true);
    } else {
        app.rm.snap.doc.reminders.insert(0, item);
        app.rm.stale();
    }
    app.toast.info(&format!("{}: {} ({})", tr("Criado"), title, fmt_datetime(due_utc)));
}

fn read_ics_file_bounded(path: &std::path::Path) -> Result<Option<String>, String> {
    use std::io::Read;
    let Ok(meta) = std::fs::metadata(path) else {
        return Ok(None);
    };
    if meta.len() as usize > reminders::MAX_ICS_BYTES {
        return Err("Arquivo .ics muito grande (limite de 2 MB)".into());
    }
    let Ok(f) = std::fs::File::open(path) else {
        return Ok(None);
    };
    let mut buf = Vec::with_capacity((meta.len() as usize).min(reminders::MAX_ICS_BYTES) + 1);
    let _ = f.take((reminders::MAX_ICS_BYTES + 1) as u64).read_to_end(&mut buf);
    if buf.len() > reminders::MAX_ICS_BYTES {
        return Err("Arquivo .ics muito grande (limite de 2 MB)".into());
    }
    String::from_utf8(buf).map(Some).map_err(|_| "Arquivo .ics com codificação inválida".into())
}

fn import_ics_action(app: &mut App) {
    let from_clip = crate::capture::clipboard_text(app.hub)
        .filter(|s| s.len() <= reminders::MAX_ICS_BYTES && s.to_ascii_uppercase().contains("BEGIN:VCALENDAR"));
    let text = match from_clip {
        Some(s) => s,
        None => match read_ics_file_bounded(&reminders::import_ics_default_path()) {
            Ok(Some(s)) => s,
            Ok(None) => {
                let p = reminders::import_ics_default_path();
                app.toast.info(
                    &tr("Copie um .ics ou salve em {}")
                        .replace("{}", &p.display().to_string()),
                );
                return;
            }
            Err(why) => {
                app.toast.info(&tr(&why));
                return;
            }
        },
    };
    match reminders::import_ics(&text) {
        Ok(list) => {
            let (added, skipped) = if !app.rm.test {
                let res = reminders::import_reminders_dedup(list);
                app.rm.refresh(true);
                res
            } else {
                let now_s = reminders::utc_now_secs();
                let mut added = 0usize;
                let mut skipped = 0usize;
                for mut r in list {
                    reminders::normalize_imported_past_due(&mut r, now_s);
                    if app.rm.snap.doc.reminders.iter().any(|c| c.id == r.id || (c.title.eq_ignore_ascii_case(&r.title) && c.due_utc == r.due_utc)) {
                        skipped += 1;
                    } else {
                        app.rm.snap.doc.reminders.push(r);
                        added += 1;
                    }
                }
                app.rm.stale();
                (added, skipped)
            };
            let msg = if skipped > 0 {
                tr("{} importados ({} duplicados ignorados)")
                    .replacen("{}", &added.to_string(), 1)
                    .replacen("{}", &skipped.to_string(), 1)
            } else {
                tr("{} lembretes importados (.ics)").replace("{}", &added.to_string())
            };
            app.toast.info(&msg);
        }
        Err(why) => app.toast.info(&tr(&why)),
    }
}

// ---------- Aba 1: Lembretes ----------

fn draw_list(ui: &mut Ui, app: &mut App, a: Rect) {
    app.rm.ensure_list_cache();

    // Linha 0: Barra de Adição Rápida em linguagem natural + botão "+ Criar".
    let qa_lbl = tr("+ Criar");
    let qa_bw = (measure_raw(&qa_lbl, 13.0, Weight::Semibold) + 22.0).max(86.0);
    let qa_in_w = (a.w - qa_bw - 8.0).max(180.0);
    ui.search(
        "rem-quick-add",
        rect(a.x, a.y, qa_in_w, 34.0),
        &mut app.rm.quick_add,
        "Adição rápida: em 15m tirar café · amanhã 09:30 boleto !alta · seg/qua/sex 19:00 treino",
    );
    let enter_qa = app.rm.edit.is_none()
        && app.rm.token_modal.is_none()
        && ui.focused("rem-quick-add")
        && ui.s.nav.iter().any(|&(vk, _)| vk == 0x0D);
    if enter_qa {
        ui.s.nav.retain(|&(vk, _)| vk != 0x0D);
    }
    let can_qa = !app.rm.quick_add.trim().is_empty();
    let click_qa = ui.button_tone("rem-quick-add-go", rect(a.x + qa_in_w + 8.0, a.y, qa_bw, 34.0), "+ Criar", ACCENT, can_qa);
    if (click_qa || enter_qa) && can_qa {
        let now_s = reminders::utc_now_secs();
        let (ny, nm, nd, nh, nmi) = local_now_civil();
        let raw_qa = app.rm.quick_add.clone();
        if let Some(spec) = parse_quick_add(&raw_qa, (ny as i32, nm, nd, nh, nmi)) {
            let due = if spec.is_relative {
                spec.due_utc.saturating_add(now_s.rem_euclid(60))
            } else {
                spec.due_utc
            };
            app.rm.quick_add.clear();
            add_quick_reminder(app, spec.title, due, spec.repeat, spec.importance, "Pessoal");
            app.rm.ensure_list_cache();
            ui.s.needs_redraw = true;
        } else {
            app.toast.info("Informe horário ou prazo (ex.: em 15m café, 18:45 tarefa, todo dia 08:00 standup)");
        }
    }

    // Linha 0b: Timers rápidos / Pomodoro + fila DND de jogos + Exportar/Importar .ics.
    let bar_y = a.y + 40.0;
    let presets: [(&str, &str, i64, &str); 4] = [
        ("5m", "+5m", 300, "Timer 5 min"),
        ("15m", "+15m", 900, "Timer 15 min"),
        ("25m", "+25m Pomodoro", 1500, "Pomodoro 25 min"),
        ("1h", "+1h", 3600, "Timer 1 hora"),
    ];
    let exp_lbl = tr("Exportar .ics");
    let imp_lbl = tr("Importar .ics");
    let exp_w = (measure_raw(&exp_lbl, 14.0, Weight::Regular) + 22.0).max(106.0);
    let imp_w = (measure_raw(&imp_lbl, 14.0, Weight::Regular) + 22.0).max(106.0);
    let mut right_x = a.right();
    let imp_r = rect(right_x - imp_w, bar_y, imp_w, 26.0);
    right_x = imp_r.x - 6.0;
    let exp_r = rect(right_x - exp_w, bar_y, exp_w, 26.0);
    right_x = exp_r.x - 6.0;

    if ui.button("rem-ics-export", exp_r, "Exportar .ics", false) {
        match reminders::export_ics_to_default_path(&app.rm.snap.doc.reminders) {
            Ok(path) => {
                let ps = path.display().to_string();
                crate::capture::copy_text(app.hub, &ps);
                crate::sys::procs::reveal(&ps);
                app.toast.info(&tr("Exportado em {} (caminho copiado)").replace("{}", &ps));
            }
            Err(why) => app.toast.info(&why),
        }
    }
    if ui.button("rem-ics-import", imp_r, "Importar .ics", false) {
        import_ics_action(app);
        app.rm.ensure_list_cache();
        ui.s.needs_redraw = true;
    }

    let dnd_n = reminders::deferred_dnd_count();
    if dnd_n > 0 {
        let dnd_lbl = tr("{} adiados (Jogo/DND)").replace("{}", &dnd_n.to_string());
        let dw = Ui::pill_chip_raw_w(&dnd_lbl);
        if right_x - dw >= a.x + 220.0 {
            let dr = rect(right_x - dw, bar_y, dw, 26.0);
            right_x = dr.x - 6.0;
            if ui.pill_chip_raw("rem-dnd-flush", dr, &dnd_lbl, true, WARN) {
                reminders::flush_deferred_dnd_now();
                app.toast.info("Alertas adiados pelo Modo Jogo exibidos");
            }
            ui.tip(dr, "Clique para exibir agora os alertas adiados durante o jogo em tela cheia.");
        }
    }

    let mut px = a.x;
    for (pk, plbl, secs, def_title) in presets {
        let lbl = tr(plbl);
        let pw = Ui::pill_chip_raw_w(&lbl);
        if px + pw > right_x {
            break;
        }
        if ui.pill_chip_raw(&format!("rem-timer-{pk}"), rect(px, bar_y, pw, 26.0), &lbl, false, VIOLET) {
            let custom = app.rm.quick_add.trim().to_string();
            let title = if !custom.is_empty() {
                app.rm.quick_add.clear();
                custom
            } else {
                tr(def_title).into_owned()
            };
            let due = reminders::utc_now_secs() + secs;
            let kind = if pk == "25m" { "Trabalho" } else { "Pessoal" };
            add_quick_reminder(app, title, due, Repeat::Once, Importance::Normal, kind);
            app.rm.ensure_list_cache();
            ui.s.needs_redraw = true;
        }
        px += pw + 6.0;
    }

    let search_y = bar_y + 34.0;
    let sort_opts: Vec<String> = SortBy::ALL.iter().map(|s| tr(s.label()).into_owned()).collect();

    // Linha 1: busca + ordenação.
    let sort_lbl = tr("Ordenar por");
    let sort_lw = measure_raw(&sort_lbl, 12.5, Weight::Regular) + 8.0;
    let sort_w = 160.0f32.min((a.w * 0.22).max(130.0));
    let search_w = (a.w - sort_lw - sort_w - 14.0).max(180.0);

    ui.search("rem-search", rect(a.x, search_y, search_w, 36.0), &mut app.rm.search, "Buscar por título, tipo ou detalhes...");
    let sx = a.x + search_w + 14.0;
    ui.c.text_raw(rect(sx, search_y, sort_lw, 36.0), &sort_lbl, 12.5, MUTED, Align::Left, Weight::Regular);
    ui.select("rem-sort", rect(sx + sort_lw, search_y, sort_w, 36.0), &sort_opts, &mut app.rm.sort_by);

    // Atualiza o cache se busca/ordenação mudaram neste quadro.
    app.rm.ensure_list_cache();

    // Linha 2: pílulas de filtro por tipo (`ui.pill_chip_raw`) usando contadores em cache.
    let total_filters = app.rm.list_cache.types.len() + 1;
    let mut chip_pos: Vec<(usize, String, Rect)> = Vec::with_capacity(total_filters);
    let (mut cx, mut cy) = (0.0f32, 0.0f32);
    for idx in 0..total_filters {
        let lbl = if idx == 0 {
            tr("Todos").into_owned()
        } else {
            tr(&app.rm.list_cache.types[idx - 1]).into_owned()
        };
        let cnt = app.rm.list_cache.type_counts.get(idx).copied().unwrap_or(0);
        let text = format!("{lbl} ({cnt})");
        let pw = Ui::pill_chip_raw_w(&text);
        if cx > 0.0 && cx + pw > a.w {
            cx = 0.0;
            cy += 32.0;
        }
        chip_pos.push((idx, text, rect(cx, cy, pw, 26.0)));
        cx += pw + 6.0;
    }
    let chips_y = search_y + 44.0;
    for (idx, text, cr) in &chip_pos {
        if ui.pill_chip_raw(&format!("rem-ft-{idx}"), rect(a.x + cr.x, chips_y + cr.y, cr.w, cr.h), text, app.rm.filter_type == *idx, ACCENT) {
            app.rm.filter_type = *idx;
        }
    }
    let chips_bottom = chips_y + chip_pos.last().map_or(26.0, |(_, _, cr)| cr.bottom()) + 10.0;

    app.rm.ensure_list_cache();
    let total_items = app.rm.list_cache.indices.len();
    let has_tg = app.rm.tg_hint.is_some() && !app.rm.snap.telegram_chat_id.trim().is_empty();

    if total_items == 0 {
        let list_area = rect(a.x, chips_bottom, a.w - 14.0, (a.bottom() - chips_bottom).max(120.0));
        ui.card_hero(rect(list_area.x, list_area.y, list_area.w, 134.0));
        let msg = if app.rm.snap.doc.reminders.is_empty() {
            "Nenhum lembrete agendado ainda."
        } else {
            "Nenhum lembrete encontrado neste filtro."
        };
        ui.c.text_fit(rect(list_area.x + 20.0, list_area.y + 20.0, list_area.w - 40.0, 24.0), msg, 15.0, TEXT, Align::Left, Weight::Semibold);
        ui.c.text_wrap(
            rect(list_area.x + 20.0, list_area.y + 46.0, list_area.w - 40.0, 30.0),
            "Crie um lembrete com alerta na tela, som WASAPI, gatilho de link/programa, Telegram e sincronização.",
            12.5,
            MUTED,
            Weight::Regular,
        );
        if ui.button("rem-empty-new", rect(list_area.x + 20.0, list_area.y + 84.0, 176.0, 34.0), "+ Novo lembrete", false) {
            let types = app.rm.list_cache.types.clone();
            app.rm.edit = Some(Editor::new(None, &types, &app.rm.snap));
        }
        if !app.rm.snap.doc.reminders.is_empty() && ui.button("rem-empty-clr", rect(list_area.x + 206.0, list_area.y + 84.0, 132.0, 34.0), "Limpar filtro", false) {
            app.rm.search.clear();
            app.rm.filter_type = 0;
        }
        return;
    }

    let snz_lbl = tr("Soneca");
    let done_lbl = tr("Concluir");
    let test_lbl = tr("Testar aviso");
    let edit_lbl = tr("Editar");
    let snz_w = (measure_raw(&snz_lbl, 12.5, Weight::Regular) + 20.0).max(74.0);
    let done_w = (measure_raw(&done_lbl, 12.5, Weight::Regular) + 20.0).max(80.0);
    let test_w = (measure_raw(&test_lbl, 12.5, Weight::Regular) + 20.0).max(98.0);
    let edit_w = (measure_raw(&edit_lbl, 12.5, Weight::Regular) + 20.0).max(70.0);
    let btns_w = snz_w + done_w + test_w + edit_w + 18.0;

    // Cartão Hero "Próximo lembrete" com canais conectados (índice em cache, zero clone).
    let list_top = if let Some(nxt_idx) = app.rm.list_cache.next_up_idx {
        let nxt = &app.rm.snap.doc.reminders[nxt_idx];
        let hero = rect(a.x, chips_bottom, a.w - 14.0, 82.0);
        ui.card_hero(hero);
        let hx = hero.x + 16.0;
        let hw = (hero.w - 32.0 - test_w - 14.0).max(160.0);
        let ey_w = ui.badge(hx, hero.y + 10.0, 20.0, "Próximo lembrete", ACCENT);
        let mut hpills: Vec<(String, Color)> = vec![(tr(nxt.importance.label()).into_owned(), imp_color(nxt.importance))];
        if nxt.repeat != Repeat::Once {
            hpills.push((nxt.repeat.label(), VIOLET));
        }
        if nxt.telegram {
            hpills.push(("Telegram".into(), if has_tg { OK } else { ACCENT }));
        }
        if app.rm.snap.drive_sync {
            hpills.push(("Drive".into(), OK));
        }
        if app.rm.snap.p2p_sync && app.rm.p2p.available {
            hpills.push(("P2P".into(), OK));
        }
        let mut px = hx + ey_w + 6.0;
        for (pt, pcol) in &hpills {
            let pw = pill_width(pt);
            if px + pw > hx + hw {
                break;
            }
            draw_pill(ui.c, px, hero.y + 10.0, pt, *pcol, 0.14);
            px += pw + 6.0;
        }
        let hshown = clip_text_wt(&nxt.title, 15.0, Weight::Semibold, hw);
        ui.c.text_raw(rect(hx, hero.y + 34.0, hw, 22.0), &hshown, 15.0, TEXT, Align::Left, Weight::Semibold);
        let hmeta = format!("⏱ {} · ↻ {} · {}", fmt_datetime(nxt.effective_due()), nxt.repeat.label(), tr(&nxt.kind));
        let hmeta_shown = clip_text(&hmeta, 12.0, hw);
        ui.c.text_raw(rect(hx, hero.y + 58.0, hw, 18.0), &hmeta_shown, 12.0, TEXT2, Align::Left, Weight::Regular);
        if ui.button("rem-hero-test", rect(hero.right() - 16.0 - test_w, hero.y + 24.0, test_w, 34.0), "Testar aviso", false) {
            let rule = app.rm.snap.rule_for(nxt);
            reminders::fire_preview(nxt, &rule, app.rm.snap.snooze_mins);
        }
        hero.bottom() + 10.0
    } else {
        chips_bottom
    };

    let list_area = rect(a.x, list_top, a.w - 14.0, (a.bottom() - list_top).max(80.0));
    let inline_actions = list_area.w >= 980.0;
    let row_h = if inline_actions { 104.0 } else { 134.0 };
    const GAP: f32 = 10.0;
    let step = row_h + GAP;
    let total_h = total_items as f32 * step;
    ui.begin_scroll("rem-list", list_area, total_h);

    enum ListAction {
        Toggle(String, bool),
        Snooze(usize),
        Complete(usize),
        Preview(usize),
        Edit(usize),
    }
    let mut action: Option<ListAction> = None;

    // Viewport row culling via `ui.scroll_y()`: pula layout e medição de texto de cartões fora da tela.
    let scroll_y = ui.scroll_y();
    let first = (scroll_y / step).floor().max(0.0) as usize;
    let last = (((scroll_y + list_area.h) / step).ceil().max(0.0) as usize + 1).min(total_items);

    for pos in first..last {
        let rem_idx = app.rm.list_cache.indices[pos];
        let r = &app.rm.snap.doc.reminders[rem_idx];
        let ry = list_area.y + pos as f32 * step;
        let card = rect(list_area.x, ry, list_area.w, row_h);
        if !r.enabled {
            ui.c.round(card, 12.0, CARD.alpha(0.55));
            ui.c.round_line(card, 12.0, BORDER, 1.0);
        } else if ui.is_hover(card) {
            ui.card_on(card);
        } else {
            ui.card(card);
            if r.importance == Importance::Max {
                ui.c.round_line(card, 12.0, REC.alpha(0.40), 1.0);
            }
        }

        // Switch pílula para ligar/desligar o lembrete.
        let mut on = r.enabled;
        if ui.switch(&format!("rem-tog-{pos}"), rect(card.x + 14.0, card.y + if inline_actions { (row_h - 28.0) / 2.0 } else { 22.0 }, 40.0, 28.0), "", &mut on) {
            action = Some(ListAction::Toggle(r.id.clone(), on));
        }

        let cx = card.x + 62.0;
        let cw = if inline_actions {
            (card.right() - 16.0 - btns_w - 14.0 - cx).max(160.0)
        } else {
            (card.right() - 16.0 - cx).max(160.0)
        };

        // Linha 1: título + pílulas.
        let mut pills: Vec<(String, Color)> = vec![
            (tr(&r.kind).into_owned(), TEXT2),
            (tr(r.importance.label()).into_owned(), imp_color(r.importance)),
        ];
        if r.repeat != Repeat::Once {
            pills.push((r.repeat.label(), VIOLET));
        }
        if app.rm.snap.effective_fse(r) {
            pills.push(("FSE".into(), REC));
        }
        if r.telegram {
            pills.push(("Telegram".into(), if has_tg { OK } else { ACCENT }));
        }
        if r.snoozed_until_utc.is_some() {
            pills.push((tr("Adiado").into_owned(), WARN));
        }
        let pills_w: f32 = pills.iter().map(|(t, _)| pill_width(t) + 6.0).sum();
        let max_title = (measure_raw(&r.title, 15.0, Weight::Semibold) + 4.0).min((cw - pills_w - 8.0).max(88.0));
        let title_col = if r.enabled { TEXT } else { MUTED };
        let tr_r = rect(cx, card.y + 12.0, max_title, 24.0);
        let t_shown = clip_text_wt(&r.title, 15.0, Weight::Semibold, max_title);
        ui.c.text_raw(tr_r, &t_shown, 15.0, title_col, Align::Left, Weight::Semibold);
        if t_shown != r.title {
            ui.tip(tr_r, &r.title);
        }
        let mut px = cx + max_title + 8.0;
        for (pt, pcol) in &pills {
            let pw = pill_width(pt);
            if px + pw > cx + cw {
                break;
            }
            draw_pill(ui.c, px, card.y + 13.0, pt, *pcol, 0.14);
            px += pw + 6.0;
        }

        // Linha 2: detalhes/corpo.
        let body_txt = if r.body.trim().is_empty() { tr("Sem detalhes adicionais.").into_owned() } else { r.body.trim().to_string() };
        let body_r = rect(cx, card.y + 40.0, cw, 20.0);
        let body_shown = clip_text(&body_txt, 13.0, cw);
        ui.c.text_raw(body_r, &body_shown, 13.0, if r.body.trim().is_empty() { MUTED } else { TEXT2 }, Align::Left, Weight::Regular);
        if body_shown != body_txt {
            ui.tip(body_r, &body_txt);
        }

        // Linha 3: data, repetição e gatilho.
        let mut meta = format!("⏱ {} · ↻ {}", fmt_datetime(r.effective_due()), r.repeat.label());
        if r.trigger.kind != TriggerKind::None && !r.trigger.value.trim().is_empty() {
            let m = if r.trigger.mode == TriggerMode::Auto { tr("automático") } else { tr("botão") };
            meta.push_str(&format!(" · {} ({m}): {}", tr("Gatilho"), r.trigger.value.trim()));
        }
        let meta_r = rect(cx, card.y + 66.0, cw, 20.0);
        let meta_shown = clip_text(&meta, 12.0, cw);
        ui.c.text_raw(meta_r, &meta_shown, 12.0, MUTED, Align::Left, Weight::Regular);
        if meta_shown != meta {
            ui.tip(meta_r, &meta);
        }

        // Ações: Soneca, Concluir, Testar aviso, Editar.
        let by = if inline_actions { card.y + (row_h - 32.0) / 2.0 } else { card.bottom() - 40.0 };
        let mut bx = card.right() - 16.0 - btns_w;
        if ui.button(&format!("rem-snz-{pos}"), rect(bx, by, snz_w, 32.0), "Soneca", false) {
            action = Some(ListAction::Snooze(rem_idx));
        }
        bx += snz_w + 6.0;
        if ui.button_tone(&format!("rem-done-{pos}"), rect(bx, by, done_w, 32.0), "Concluir", OK, r.enabled) {
            action = Some(ListAction::Complete(rem_idx));
        }
        bx += done_w + 6.0;
        if ui.button(&format!("rem-test-{pos}"), rect(bx, by, test_w, 32.0), "Testar aviso", false) {
            action = Some(ListAction::Preview(rem_idx));
        }
        bx += test_w + 6.0;
        if ui.button(&format!("rem-edit-{pos}"), rect(bx, by, edit_w, 32.0), "Editar", false) {
            action = Some(ListAction::Edit(rem_idx));
        }
    }
    ui.end_scroll();

    if let Some(act) = action {
        match act {
            ListAction::Toggle(id, on) => {
                if !app.rm.test {
                    reminders::toggle_reminder(&id);
                    app.rm.stale();
                } else if let Some(it) = app.rm.snap.doc.reminders.iter_mut().find(|x| x.id == id) {
                    it.enabled = on;
                    app.rm.stale();
                }
            }
            ListAction::Snooze(i) => {
                let r = app.rm.snap.doc.reminders[i].clone();
                snooze_item(app, &r);
            }
            ListAction::Complete(i) => {
                let r = app.rm.snap.doc.reminders[i].clone();
                complete_item(app, &r);
            }
            ListAction::Preview(i) => {
                let r = &app.rm.snap.doc.reminders[i];
                let rule = app.rm.snap.rule_for(r);
                reminders::fire_preview(r, &rule, app.rm.snap.snooze_mins);
            }
            ListAction::Edit(i) => {
                let types = app.rm.list_cache.types.clone();
                let r = &app.rm.snap.doc.reminders[i];
                app.rm.edit = Some(Editor::new(Some(r), &types, &app.rm.snap));
            }
        }
    }
}

// ---------- Aba 2: Histórico (10 a 200) ----------

fn draw_history(ui: &mut Ui, app: &mut App, a: Rect) {
    let top = rect(a.x, a.y, a.w - 14.0, 76.0);
    ui.card(top);

    let clear_lbl = tr("Limpar histórico");
    let clear_w = (measure_raw(&clear_lbl, 13.0, Weight::Regular) + 24.0).max(132.0);
    let clear_r = rect(top.right() - 16.0 - clear_w, top.y + 21.0, clear_w, 34.0);
    let step_r = rect(clear_r.x - 122.0, top.y + 21.0, 110.0, 34.0);
    let keep_lbl = tr("Guardar últimos:");
    let keep_w = measure_raw(&keep_lbl, 12.5, Weight::Regular) + 10.0;
    let text_w = (step_r.x - keep_w - 16.0 - (top.x + 18.0)).max(160.0);

    ui.title(rect(top.x + 18.0, top.y + 14.0, text_w, 22.0), "Histórico de disparos");
    ui.c.text_fit(
        rect(top.x + 18.0, top.y + 39.0, text_w, 20.0),
        "Guarda os últimos 10 a 200 lembretes disparados (sincronizado entre Prismas).",
        12.5,
        MUTED,
        Align::Left,
        Weight::Regular,
    );
    ui.c.text_raw(rect(step_r.x - keep_w, top.y + 21.0, keep_w, 34.0), &keep_lbl, 12.5, MUTED, Align::Left, Weight::Regular);

    let mut limit = app.rm.snap.history_limit;
    if ui.stepper("rem-hist-lim", step_r, &mut limit, (HIST_MIN, HIST_MAX), 10, "") {
        if !app.rm.test {
            reminders::mutate(|s| s.history_limit = limit);
            app.rm.stale();
        } else {
            app.rm.snap.history_limit = limit;
            app.rm.snap.doc.history.truncate(limit as usize);
        }
    }
    let has_hist = !app.rm.snap.doc.history.is_empty();
    if ui.button_tone("rem-hist-clear", clear_r, "Limpar histórico", REC, has_hist) {
        ui.ask("rem-hist-clear-ask", "Limpar histórico?", "Os registros anteriores somem também nos PCs sincronizados.");
    }

    let list_r = rect(a.x, top.bottom() + 12.0, a.w - 14.0, (a.bottom() - top.bottom() - 12.0).max(80.0));
    if !has_hist {
        ui.card(rect(list_r.x, list_r.y, list_r.w, 88.0));
        ui.c.text(rect(list_r.x + 18.0, list_r.y + 30.0, list_r.w - 36.0, 24.0), "Histórico vazio.", 14.0, MUTED, Align::Left, Weight::Regular);
        return;
    }

    const HROW: f32 = 68.0;
    const GAP: f32 = 8.0;
    let step = HROW + GAP;
    let hist_len = app.rm.snap.doc.history.len();
    ui.begin_scroll("rem-hist-scroll", list_r, hist_len as f32 * step);
    let resched_lbl = tr("Reagendar");
    let resched_w = (measure_raw(&resched_lbl, 13.0, Weight::Regular) + 24.0).max(106.0);

    // Viewport row culling no histórico (zero clone da lista de histórico por quadro).
    let scroll_y = ui.scroll_y();
    let first = (scroll_y / step).floor().max(0.0) as usize;
    let last = (((scroll_y + list_r.h) / step).ceil().max(0.0) as usize + 1).min(hist_len);
    let mut resched_idx: Option<usize> = None;

    for i in first..last {
        let h = &app.rm.snap.doc.history[i];
        let ry = list_r.y + i as f32 * step;
        let card = rect(list_r.x, ry, list_r.w, HROW);
        if ui.is_hover(card) {
            ui.card_on(card);
        } else {
            ui.card(card);
        }

        let imp_lbl = tr(h.importance.label());
        let iw = draw_pill(ui.c, card.x + 14.0, card.y + 23.0, &imp_lbl, imp_color(h.importance), 0.14);
        let cx = card.x + 14.0 + iw + 12.0;
        let cw = (card.right() - 16.0 - resched_w - 14.0 - cx).max(120.0);

        let type_lbl = tr(&h.kind);
        let tw = pill_width(&type_lbl);
        let title_w = (measure_raw(&h.title, 14.5, Weight::Semibold) + 4.0).min((cw - tw - 8.0).max(90.0));
        let h_shown = clip_text_wt(&h.title, 14.5, Weight::Semibold, title_w);
        ui.c.text_raw(rect(cx, card.y + 12.0, title_w, 22.0), &h_shown, 14.5, TEXT, Align::Left, Weight::Semibold);
        if cx + title_w + 8.0 + tw <= cx + cw {
            draw_pill(ui.c, cx + title_w + 8.0, card.y + 12.0, &type_lbl, TEXT2, 0.12);
        }

        let meta = format!("{} {} · {} · PC: {}", tr("Disparado em"), fmt_datetime(h.fired_at_utc), tr_action(&h.action), h.pc);
        let mr = rect(cx, card.y + 38.0, cw, 20.0);
        let ms = clip_text(&meta, 12.0, cw);
        ui.c.text_raw(mr, &ms, 12.0, MUTED, Align::Left, Weight::Regular);
        if ms != meta {
            ui.tip(mr, &meta);
        }

        if ui.button(&format!("rem-resched-{i}"), rect(card.right() - 16.0 - resched_w, card.y + 17.0, resched_w, 34.0), "Reagendar", false) {
            resched_idx = Some(i);
        }
    }
    ui.end_scroll();

    if let Some(i) = resched_idx {
        if !app.rm.test {
            let h = app.rm.snap.doc.history[i].clone();
            reminders::reschedule_from_history(&h, 3600);
            app.rm.stale();
        }
        app.toast.info("Reagendado para daqui a 1 hora");
    }
}

// ---------- Aba 3: Notificações ----------

fn draw_notifs(ui: &mut Ui, app: &mut App, a: Rect) {
    let view = rect(a.x, a.y, a.w - 14.0, a.h);
    let content_h = app.rm.notifs_h.max(600.0);
    ui.begin_scroll("rem-notifs-scroll", view, content_h);
    let w = view.w - 4.0;
    let mut y = view.y;

    let info_w = (w - 248.0).max(280.0);
    let info_body = "Cada nível de importância (ou regra própria por Tipo) escolhe o estilo visual, posição, som WASAPI e se pode tentar sobrepor jogos em Fullscreen Exclusivo (FSE).";
    let info_h = Ui::banner_h(info_w, "", info_body).max(58.0);
    let info = rect(view.x, y, info_w, info_h);
    ui.banner(info, "", info_body, ACCENT);
    let sn_card = rect(info.right() + 10.0, y, w - info_w - 10.0, info_h);
    ui.card(sn_card);
    ui.c.text_fit(rect(sn_card.x + 12.0, sn_card.y + (info_h - 30.0) / 2.0, sn_card.w - 126.0, 30.0), "Soneca padrão", 12.5, TEXT2, Align::Left, Weight::Regular);
    let mut sn_mins = app.rm.snap.snooze_mins.max(1);
    if ui.stepper("rem-snooze-def", rect(sn_card.right() - 108.0, sn_card.y + (info_h - 30.0) / 2.0, 96.0, 30.0), &mut sn_mins, (1, 120), 5, " min") {
        if !app.rm.test {
            reminders::mutate(|s| s.snooze_mins = sn_mins);
            app.rm.stale();
        } else {
            app.rm.snap.snooze_mins = sn_mins;
        }
    }
    y += info_h + 12.0;

    // Fila Não Perturbe (DND) durante jogos em tela cheia.
    let dnd_card = rect(view.x, y, w, 58.0);
    ui.card(dnd_card);
    let mut dnd_on = app.rm.snap.dnd_fullscreen_games;
    if ui.switch_right(
        "rem-dnd-games",
        rect(dnd_card.x + 14.0, dnd_card.y + 6.0, dnd_card.w - 28.0, 26.0),
        "Não perturbe em jogos tela cheia (DND)",
        &mut dnd_on,
    ) {
        if !app.rm.test {
            reminders::mutate(|s| s.dnd_fullscreen_games = dnd_on);
            app.rm.stale();
        } else {
            app.rm.snap.dnd_fullscreen_games = dnd_on;
        }
    }
    ui.c.text_fit(
        rect(dnd_card.x + 14.0, dnd_card.y + 34.0, dnd_card.w - 28.0, 18.0),
        "Adia alertas Baixa/Normal/Alta na fila enquanto um jogo está em tela cheia; Máxima e FSE continuam aparecendo.",
        11.5,
        MUTED,
        Align::Left,
        Weight::Regular,
    );
    y += 70.0;

    let cols = if w >= 820.0 { 2 } else { 1 };
    let col_w = if cols == 2 { (w - 14.0) / 2.0 } else { w };
    const CARD_H: f32 = 342.0;

    let mut rules = app.rm.snap.imp_rules.clone();
    let mut changed_imp = false;
    for (idx, imp) in Importance::ALL.iter().enumerate() {
        let col = idx % cols;
        let row = idx / cols;
        let cx = view.x + col as f32 * (col_w + 14.0);
        let cy = y + row as f32 * (CARD_H + 14.0);
        let card = rect(cx, cy, col_w, CARD_H);
        let title = format!("{}: {}", tr("Importância"), tr(imp.label()));
        if draw_rule_card(ui, app, &format!("imp-{idx}"), card, &title, imp_color(*imp), *imp, &mut rules[idx], None) {
            changed_imp = true;
        }
    }
    if changed_imp {
        if !app.rm.test {
            reminders::mutate(|s| s.imp_rules = rules);
            app.rm.stale();
        } else {
            app.rm.snap.imp_rules = rules;
        }
    }

    let rows_imp = Importance::ALL.len().div_ceil(cols);
    y += rows_imp as f32 * (CARD_H + 14.0) + 6.0;

    // Regras personalizadas por Tipo.
    let all_types = reminder_types(&app.rm.snap.doc.reminders);
    let existing: HashSet<String> = app.rm.snap.type_rules.iter().map(|t| t.kind.to_ascii_lowercase()).collect();
    let avail: Vec<String> = all_types.into_iter().filter(|t| !existing.contains(&t.to_ascii_lowercase())).collect();
    if app.rm.new_rule_type >= avail.len() {
        app.rm.new_rule_type = 0;
    }

    let tr_bar = rect(view.x, y, w, 58.0);
    ui.card(tr_bar);
    ui.title(rect(tr_bar.x + 14.0, tr_bar.y + 18.0, 260.0, 22.0), "Regras por tipo");
    let add_lbl = tr("+ Adicionar regra");
    let add_w = (measure_raw(&add_lbl, 13.0, Weight::Regular) + 24.0).max(142.0);
    let add_r = rect(tr_bar.right() - 14.0 - add_w, tr_bar.y + 12.0, add_w, 34.0);
    let sel_w = 148.0f32.min((w - 490.0).max(110.0));
    let sel_r = rect(add_r.x - 8.0 - sel_w, tr_bar.y + 12.0, sel_w, 34.0);
    let cust_w = 180.0f32;
    let cust_r = rect(sel_r.x - 8.0 - cust_w, tr_bar.y + 12.0, cust_w, 34.0);
    if !avail.is_empty() {
        ui.select("rem-tr-pick", sel_r, &avail.iter().map(|t| tr(t).into_owned()).collect::<Vec<_>>(), &mut app.rm.new_rule_type);
    }
    if cust_r.x > tr_bar.x + 230.0 {
        ui.search("rem-tr-custom", cust_r, &mut app.rm.custom_rule_type, "Ou digite o tipo…");
    }
    let can_add = !app.rm.custom_rule_type.trim().is_empty() || !avail.is_empty();
    if ui.button_ex("rem-tr-add", add_r, "+ Adicionar regra", false, can_add) {
        let kind = if !app.rm.custom_rule_type.trim().is_empty() {
            app.rm.custom_rule_type.trim().to_string()
        } else {
            avail[app.rm.new_rule_type].clone()
        };
        app.rm.custom_rule_type.clear();
        if !app.rm.snap.type_rules.iter().any(|t| t.kind.eq_ignore_ascii_case(&kind)) {
            let mut list = app.rm.snap.type_rules.clone();
            list.push(TypeRule { kind, rule: NotifRule::default_for(Importance::Normal) });
            if !app.rm.test {
                reminders::mutate(|s| s.type_rules = list);
                app.rm.stale();
            } else {
                app.rm.snap.type_rules = list;
            }
        }
    }
    y += 70.0;

    let mut type_rules = app.rm.snap.type_rules.clone();
    let mut changed_tr = false;
    let mut remove_idx = None;
    for (idx, tr_rule) in type_rules.iter_mut().enumerate() {
        let col = idx % cols;
        let row = idx / cols;
        let cx = view.x + col as f32 * (col_w + 14.0);
        let cy = y + row as f32 * (CARD_H + 14.0);
        let card = rect(cx, cy, col_w, CARD_H);
        let title = format!("{}: {}", tr("Tipo"), tr(&tr_rule.kind));
        let mut rm = false;
        if draw_rule_card(ui, app, &format!("type-{idx}"), card, &title, ACCENT, Importance::Normal, &mut tr_rule.rule, Some(&mut rm)) {
            changed_tr = true;
        }
        if rm {
            remove_idx = Some(idx);
        }
    }
    if let Some(idx) = remove_idx {
        type_rules.remove(idx);
        changed_tr = true;
    }
    if changed_tr {
        if !app.rm.test {
            reminders::mutate(|s| s.type_rules = type_rules);
            app.rm.stale();
        } else {
            app.rm.snap.type_rules = type_rules;
        }
    }
    if !app.rm.snap.type_rules.is_empty() {
        y += app.rm.snap.type_rules.len().div_ceil(cols) as f32 * (CARD_H + 14.0);
    }

    let warn_body = "Obs. sobre Fullscreen Exclusivo (FSE): a opção Prioridade máxima é opcional e desligada por padrão nos níveis Baixa/Normal/Alta. Quando ativa, tenta exibir a janela acima de borderless/DWM e, se o driver bloquear em FSE verdadeiro, pode alternar foco brevemente para garantir que o alerta apareça.";
    let warn_h = Ui::banner_h(w, "Fullscreen Exclusivo (FSE)", warn_body);
    ui.banner(rect(view.x, y, w, warn_h), "Fullscreen Exclusivo (FSE)", warn_body, WARN);
    y += warn_h + 12.0;

    let total = y - view.y;
    if (total - app.rm.notifs_h).abs() > 1.0 {
        app.rm.notifs_h = total;
        ui.s.needs_redraw = true;
    }
    ui.end_scroll();
}

#[allow(clippy::too_many_arguments)]
fn draw_rule_card(
    ui: &mut Ui,
    app: &App,
    key: &str,
    card: Rect,
    title: &str,
    accent: Color,
    imp: Importance,
    rule: &mut NotifRule,
    mut remove: Option<&mut bool>,
) -> bool {
    let mut changed = false;
    ui.card(card);
    if imp == Importance::Max {
        ui.c.round_line(card, 12.0, REC.alpha(0.35), 1.0);
    }
    let x = card.x + 16.0;
    let w = card.w - 32.0;

    let test_lbl = tr("Testar agora");
    let snd_lbl = tr("Testar som");
    let test_w = (measure_raw(&test_lbl, 12.0, Weight::Regular) + 18.0).max(96.0);
    let snd_w = (measure_raw(&snd_lbl, 12.0, Weight::Regular) + 18.0).max(86.0);
    let rm_w = if remove.is_some() { 30.0 } else { 0.0 };
    let rm_gap = if remove.is_some() { 6.0 } else { 0.0 };

    let title_w = (w - test_w - snd_w - rm_w - rm_gap - 16.0).max(100.0);
    ui.c.text_fit_raw(rect(x, card.y + 12.0, title_w, 26.0), title, 14.0, accent, Align::Left, Weight::Semibold);

    let mut bx = card.right() - 16.0 - rm_w;
    if let Some(rm) = remove.as_deref_mut() {
        if ui.button_tone(&format!("rem-rule-rm-{key}"), rect(bx, card.y + 10.0, rm_w, 28.0), "✕", REC, true) {
            *rm = true;
        }
        bx -= rm_gap;
    }
    let test_r = rect(bx - test_w, card.y + 10.0, test_w, 28.0);
    if ui.button(&format!("rem-rule-test-{key}"), test_r, "Testar agora", false) {
        let preview = Reminder {
            id: format!("preview-{key}"),
            enabled: true,
            title: title.to_string(),
            kind: if remove.is_some() { title.split(':').nth(1).unwrap_or("Tipo").trim().to_string() } else { "Prévia".into() },
            importance: imp,
            body: tr("Exemplo ao vivo com estilo, som e prioridade configurados.").into_owned(),
            due_utc: reminders::utc_now_secs(),
            snoozed_until_utc: None,
            last_fired_slot: None,
            last_ack_slot: None,
            repeat: Repeat::Once,
            trigger: Trigger::default(),
            telegram: rule.telegram,
            fse: rule.fse_priority,
            fse_override: None,
            updated_at: 0,
            updated_by: String::new(),
        };
        reminders::fire_preview(&preview, rule, app.rm.snap.snooze_mins);
    }
    let snd_r = rect(test_r.x - 6.0 - snd_w, card.y + 10.0, snd_w, 28.0);
    if ui.button(&format!("rem-rule-snd-{key}"), snd_r, "Testar som", false) {
        sound::play(rule.sound, rule.volume);
    }

    let mut y = card.y + 48.0;
    let lw = (w * 0.44).clamp(130.0, 200.0);
    let ctrl_w = w - lw;

    // 1. Estilo visual
    ui.c.text(rect(x, y, lw, 30.0), "Estilo visual", 13.0, TEXT2, Align::Left, Weight::Regular);
    let style_opts: Vec<String> = NotifStyle::ALL.iter().map(|s| tr(s.label()).into_owned()).collect();
    let mut s_idx = rule.style as usize;
    if ui.select(&format!("rem-st-{key}"), rect(x + lw, y, ctrl_w, 30.0), &style_opts, &mut s_idx) {
        rule.style = NotifStyle::ALL[s_idx];
        changed = true;
    }
    y += 38.0;

    // 2. Posição
    ui.c.text(rect(x, y, lw, 30.0), "Posição", 13.0, TEXT2, Align::Left, Weight::Regular);
    let pos_opts: Vec<String> = NotifPos::ALL.iter().map(|p| tr(p.label()).into_owned()).collect();
    let mut p_idx = rule.pos as usize;
    if ui.select(&format!("rem-pos-{key}"), rect(x + lw, y, ctrl_w, 30.0), &pos_opts, &mut p_idx) {
        rule.pos = NotifPos::ALL[p_idx];
        changed = true;
    }
    y += 38.0;

    // 3. Duração na tela
    ui.c.text(rect(x, y, lw, 30.0), "Duração na tela", 13.0, TEXT2, Align::Left, Weight::Regular);
    let dur_opts: Vec<String> = DURATIONS.iter().map(|(_, s)| tr(s).into_owned()).collect();
    let mut d_idx = DURATIONS.iter().position(|(s, _)| *s == rule.duration_secs).unwrap_or(1);
    if ui.select(&format!("rem-dur-{key}"), rect(x + lw, y, ctrl_w, 30.0), &dur_opts, &mut d_idx) {
        rule.duration_secs = DURATIONS[d_idx].0;
        changed = true;
    }
    y += 38.0;

    // 4. Som WASAPI + Volume
    ui.c.text(rect(x, y, lw, 30.0), "Som WASAPI", 13.0, TEXT2, Align::Left, Weight::Regular);
    let vol_w = 104.0f32.min(ctrl_w * 0.45);
    let snd_sel_w = (ctrl_w - vol_w - 8.0).max(80.0);
    let snd_opts: Vec<String> = SoundKind::ALL.iter().map(|s| tr(s.label()).into_owned()).collect();
    let mut snd_idx = rule.sound as usize;
    if ui.select(&format!("rem-snd-{key}"), rect(x + lw, y, snd_sel_w, 30.0), &snd_opts, &mut snd_idx) {
        rule.sound = SoundKind::ALL[snd_idx];
        changed = true;
    }
    let mut vol = rule.volume as u32;
    if ui.stepper(&format!("rem-vol-{key}"), rect(x + lw + snd_sel_w + 8.0, y, vol_w, 30.0), &mut vol, (0, 100), 5, "%") {
        rule.volume = vol as u8;
        changed = true;
    }
    y += 42.0;

    // 5..7 Interruptores
    let toggles = [
        ("top", "Sempre no topo (borderless)", &mut rule.always_on_top),
        ("fse", "Prioridade máxima (FSE)", &mut rule.fse_priority),
        ("tg", "Enviar no Telegram", &mut rule.telegram),
    ];
    for (tk, label, val) in toggles {
        ui.c.line(x, y, x + w, y, LINE, 1.0);
        if ui.switch_right(&format!("rem-tg-{key}-{tk}"), rect(x, y + 4.0, w, 30.0), label, val) {
            changed = true;
        }
        y += 38.0;
    }
    let _ = card;
    changed
}

// ---------- Aba 4: Sincronização & Telegram ----------

fn draw_sync(ui: &mut Ui, app: &mut App, a: Rect) {
    let view = rect(a.x, a.y, a.w - 14.0, a.h);
    ui.begin_scroll("rem-sync-scroll", view, app.rm.sync_h.max(480.0));
    let w = view.w - 4.0;
    let cols = if w >= 860.0 { 2 } else { 1 };
    let col_w = if cols == 2 { (w - 14.0) / 2.0 } else { w };
    let tg_h = app.rm.tg_card_h.max(365.0);
    let sync_h = app.rm.sync_card_h.max(365.0);
    let pair_h = tg_h.max(sync_h);

    // Cartão 1: Telegram
    let tg_card = rect(view.x, view.y, col_w, if cols == 2 { pair_h } else { tg_h });
    let tg_used = draw_telegram_card(ui, app, tg_card);

    // Cartão 2: Sincronização entre Prismas (Drive + P2P)
    let (sx, sy) = if cols == 2 { (view.x + col_w + 14.0, view.y) } else { (view.x, view.y + tg_h + 14.0) };
    let sync_card = rect(sx, sy, col_w, if cols == 2 { pair_h } else { sync_h });
    let sync_used = draw_prisma_sync_card(ui, app, sync_card);

    let total = if cols == 2 { tg_used.max(sync_used) } else { tg_used + 14.0 + sync_used } + 16.0;
    if (tg_used - app.rm.tg_card_h).abs() > 1.0 || (sync_used - app.rm.sync_card_h).abs() > 1.0 || (total - app.rm.sync_h).abs() > 1.0 {
        app.rm.tg_card_h = tg_used;
        app.rm.sync_card_h = sync_used;
        app.rm.sync_h = total;
        ui.s.needs_redraw = true;
    }
    ui.end_scroll();
}

fn draw_telegram_card(ui: &mut Ui, app: &mut App, card: Rect) -> f32 {
    let has_tok = app.rm.tg_hint.is_some();
    let has_chat = !app.rm.snap.telegram_chat_id.trim().is_empty();
    if has_tok && has_chat {
        ui.card_hero(card);
    } else {
        ui.card(card);
    }
    let x = card.x + 16.0;
    let w = card.w - 32.0;
    let mut y = card.y + 14.0;

    let (st_txt, st_col) = match (has_tok, has_chat) {
        (true, true) => (tr("Conectado").into_owned(), OK),
        (false, _) => (tr("Sem token").into_owned(), MUTED),
        (true, false) => (tr("Falta Chat ID").into_owned(), WARN),
    };
    let pw = pill_width(&st_txt);
    ui.title(rect(x, y, w - pw - 10.0, 24.0), "Bot do Telegram");
    draw_pill(ui.c, x + w - pw, y + 1.0, &st_txt, st_col, 0.14);
    y += 34.0;

    // Token (Cofre Windows)
    ui.c.line(x, y, x + w, y, LINE, 1.0);
    y += 10.0;
    ui.c.text(rect(x, y, w, 20.0), "Token do bot (Cofre do Windows)", 13.0, TEXT2, Align::Left, Weight::Regular);
    y += 22.0;
    draw_telegram_links(ui, "rem-tg", x, y, w, 10.0);
    y += 24.0;
    let hint = app.rm.tg_hint.clone().unwrap_or_else(|| tr("Não configurado").into_owned());
    let paste_lbl = tr("Colar token");
    let type_lbl = tr("Digitar");
    let del_lbl = tr("Remover");
    let pw_b = (measure_raw(&paste_lbl, 12.5, Weight::Regular) + 20.0).max(94.0);
    let tw_b = (measure_raw(&type_lbl, 12.5, Weight::Regular) + 20.0).max(70.0);
    let dw_b = (measure_raw(&del_lbl, 12.5, Weight::Regular) + 18.0).max(74.0);
    let hint_w = (w - pw_b - tw_b - dw_b - 18.0).max(90.0);
    ui.c.round(rect(x, y, hint_w, 32.0), 6.0, SIDE);
    let hint_shown = clip_text(&hint, 12.5, hint_w - 16.0);
    ui.c.text_raw(rect(x + 8.0, y, hint_w - 16.0, 32.0), &hint_shown, 12.5, if has_tok { TEXT } else { MUTED }, Align::Left, Weight::Regular);

    let mut bx = x + hint_w + 6.0;
    if ui.button("rem-tg-paste", rect(bx, y, pw_b, 32.0), "Colar token", false) {
        if let Some(clip) = crate::capture::clipboard_text(app.hub) {
            match telegram::save_token(&clip) {
                Ok(()) => {
                    app.rm.refresh_tg_hint();
                    app.rm.stale();
                    app.toast.info("Token salvo no Cofre do Windows");
                }
                Err(e) => app.toast.info(&tr(e)),
            }
        } else {
            app.toast.info("Copie o token do BotFather antes de colar");
        }
    }
    bx += pw_b + 6.0;
    if ui.button("rem-tg-edit", rect(bx, y, tw_b, 32.0), "Digitar", false) {
        app.rm.token_modal = Some(String::new());
    }
    bx += tw_b + 6.0;
    if ui.button_tone("rem-tg-del", rect(bx, y, dw_b, 32.0), "Remover", REC, has_tok) && !app.rm.test {
        telegram::delete_token();
        app.rm.refresh_tg_hint();
        app.rm.stale();
        app.toast.info("Token removido do Cofre");
    }
    y += 44.0;

    // Chat ID + 1-clique "Descobrir Chat ID" (getUpdates)
    ui.c.line(x, y, x + w, y, LINE, 1.0);
    y += 10.0;
    let lw = 150.0;
    let disc_busy = !app.rm.test && reminders::telegram_discover_busy();
    let disc_raw = if disc_busy { "Procurando…" } else { "Descobrir Chat ID" };
    let disc_lbl = tr(disc_raw);
    let disc_w = (measure_raw(&disc_lbl, 14.0, Weight::Regular) + 22.0).clamp(132.0, (w * 0.48).max(132.0));
    let mut chat = app.rm.snap.telegram_chat_id.clone();
    let (chat_r, disc_r) = if w < 480.0 {
        ui.c.text(rect(x, y, w, 20.0), "Chat ID de destino", 13.0, TEXT2, Align::Left, Weight::Regular);
        y += 22.0;
        let chat_in_w = (w - disc_w - 8.0).max(96.0);
        (rect(x, y, chat_in_w, 34.0), rect(x + chat_in_w + 8.0, y, w - chat_in_w - 8.0, 34.0))
    } else {
        ui.c.text(rect(x, y, lw, 34.0), "Chat ID de destino", 13.0, TEXT2, Align::Left, Weight::Regular);
        let chat_in_w = (w - lw - disc_w - 8.0).max(110.0);
        (rect(x + lw, y, chat_in_w, 34.0), rect(x + lw + chat_in_w + 8.0, y, w - lw - chat_in_w - 8.0, 34.0))
    };
    if ui.search("rem-tg-chat", chat_r, &mut chat, "Ex.: 1948273610 ou @canal") {
        if !app.rm.test {
            reminders::mutate(|s| s.telegram_chat_id = chat);
            app.rm.stale();
        } else {
            app.rm.snap.telegram_chat_id = chat;
        }
    }
    if ui.button_ex("rem-tg-discover", disc_r, disc_raw, false, has_tok && !disc_busy) {
        if app.rm.test {
            app.rm.tg_status = Some((true, tr("Chat ID 1948273610 encontrado (@usuario) ✓").into_owned()));
        } else {
            reminders::discover_telegram_chat_id();
            app.rm.stale();
        }
    }
    ui.tip(disc_r, "Consulta getUpdates do seu bot e preenche automaticamente o Chat ID da última mensagem enviada.");
    y += 44.0;

    // Quando enviar
    ui.c.line(x, y, x + w, y, LINE, 1.0);
    y += 10.0;
    ui.c.text(rect(x, y, lw, 34.0), "Quando enviar", 13.0, TEXT2, Align::Left, Weight::Regular);
    let when_opts: Vec<String> = TelegramWhen::ALL.iter().map(|x| tr(x.label()).into_owned()).collect();
    let mut w_idx = app.rm.snap.telegram_when as usize;
    if ui.select("rem-tg-when", rect(x + lw, y, w - lw, 34.0), &when_opts, &mut w_idx) {
        let val = TelegramWhen::ALL[w_idx];
        if !app.rm.test {
            reminders::mutate(|s| s.telegram_when = val);
            app.rm.stale();
        } else {
            app.rm.snap.telegram_when = val;
        }
    }
    y += 46.0;

    // Botão Testar envio + status
    let send_lbl = tr("Testar envio");
    let send_w = (measure_raw(&send_lbl, 14.0, Weight::Semibold) + 28.0).max(132.0);
    if ui.button_tone("rem-tg-test", rect(x, y, send_w, 36.0), "Testar envio", ACCENT, has_tok && has_chat) {
        if app.rm.test {
            app.rm.tg_status = Some((true, tr("Mensagem de teste enviada ✓").into_owned()));
        } else {
            reminders::set_telegram_status(true, tr("Enviando mensagem de teste…").into_owned());
            telegram::send_async(
                app.rm.snap.telegram_chat_id.clone(),
                telegram::format_test_message(),
                Some(reminders::set_telegram_status),
            );
        }
    }
    if let Some((ok, msg)) = &app.rm.tg_status {
        ui.c.text_fit_raw(
            rect(x + send_w + 12.0, y, w - send_w - 12.0, 36.0),
            msg,
            12.5,
            if *ok { OK } else { WARN },
            Align::Left,
            Weight::Regular,
        );
    }
    y += 48.0;
    ui.c.text_wrap(
        rect(x, y, w, 34.0),
        "Enviado de forma assíncrona via WinHTTP (api.telegram.org). O token nunca vai para config.ini nem para logs.",
        11.5,
        MUTED,
        Weight::Regular,
    );
    (y + 44.0 - card.y).max(360.0)
}

fn draw_prisma_sync_card(ui: &mut Ui, app: &mut App, card: Rect) -> f32 {
    let any_sync = app.rm.snap.drive_sync || (app.rm.snap.p2p_sync && app.rm.p2p.available);
    if any_sync {
        ui.card_on(card);
    } else {
        ui.card(card);
    }
    let x = card.x + 16.0;
    let w = card.w - 32.0;
    let mut y = card.y + 14.0;

    let (st_txt, st_col) = sync_summary(&app.rm);
    let pw = pill_width(&st_txt).min(w * 0.52);
    ui.title(rect(x, y, w - pw - 10.0, 24.0), "Sincronização entre Prismas");
    draw_pill(ui.c, x + w - pw, y + 1.0, &st_txt, st_col, 0.14);
    y += 34.0;

    // Google Drive
    ui.c.line(x, y, x + w, y, LINE, 1.0);
    y += 10.0;
    let mut d_on = app.rm.snap.drive_sync;
    if ui.switch_right("rem-drive-tog", rect(x, y - 2.0, w, 28.0), "Google Drive assíncrono (reminders.json)", &mut d_on) {
        if !app.rm.test {
            reminders::mutate(|s| s.drive_sync = d_on);
            app.rm.stale();
        } else {
            app.rm.snap.drive_sync = d_on;
        }
    }
    y += 30.0;
    let logged = app.rm.test || crate::backup::oauth::logged_in();
    let (busy, ref err, last) = app.rm.drive;
    let d_sub = if !d_on {
        tr("Desligado. Mescla por id e última edição (tombstones evitam duplicados).").into_owned()
    } else if !logged {
        tr("Conta Google desconectada. Entre na aba Backup → Conta para sincronizar.").into_owned()
    } else if busy {
        tr("Sincronizando reminders.json com o Google Drive…").into_owned()
    } else if let Some(e) = err {
        e.clone()
    } else if last > 0 {
        format!("{} {}", tr("Última sincronização:"), fmt_datetime(last as i64))
    } else {
        tr("Pronto para sincronizar (mesmo OAuth do Backup).").into_owned()
    };
    ui.c.text_fit_raw(rect(x, y + 2.0, w - 148.0, 24.0), &d_sub, 12.0, if err.is_some() { WARN } else { MUTED }, Align::Left, Weight::Regular);
    let sync_raw = if logged { "Sincronizar agora" } else { "Abrir Backup" };
    if ui.button_ex("rem-drive-go", rect(x + w - 138.0, y, 138.0, 28.0), sync_raw, false, !busy) {
        if !logged {
            app.bk.tab = super::backup::TAB_ACCOUNT;
            app.go(Page::Backup);
        } else if !app.rm.test {
            sync_drive::kick();
            app.toast.info("Sincronização com o Drive iniciada");
        }
    }
    y += 40.0;

    // P2P via iroh
    ui.c.line(x, y, x + w, y, LINE, 1.0);
    y += 10.0;
    let mut p_on = app.rm.snap.p2p_sync && app.rm.p2p.available;
    if ui.switch_right("rem-p2p-tog", rect(x, y - 2.0, w, 28.0), "P2P em tempo real (via iroh)", &mut p_on) {
        if app.rm.p2p.available {
            if !app.rm.test {
                reminders::mutate(|s| s.p2p_sync = p_on);
                app.rm.stale();
            } else {
                app.rm.snap.p2p_sync = p_on;
            }
        }
    }
    y += 28.0;

    if !app.rm.p2p.available {
        ui.c.text_wrap(
            rect(x, y, w, 34.0),
            "P2P indisponível nesta cópia (compilada sem a feature stream).",
            12.0,
            MUTED,
            Weight::Regular,
        );
        return (y + 44.0 - card.y).max(card.h);
    }

    let pc_line = if app.rm.p2p.running {
        format!("{}: {} ({}) · {}", tr("Este PC"), app.rm.p2p.my_name, app.rm.p2p.my_id_short, tr("ativo"))
    } else {
        format!("{}: {} ({})", tr("Este PC"), app.rm.p2p.my_name, app.rm.p2p.my_id_short)
    };
    ui.c.text_fit_raw(rect(x, y, w, 20.0), &pc_line, 12.0, MUTED, Align::Left, Weight::Regular);
    y += 26.0;

    // Pareamento: gerar código ou digitar código do outro PC.
    let gen_lbl = tr("Gerar código");
    let gen_w = (measure_raw(&gen_lbl, 12.5, Weight::Regular) + 20.0).max(110.0);
    let pair_lbl = tr("Parear");
    let pair_w = (measure_raw(&pair_lbl, 12.5, Weight::Semibold) + 20.0).max(76.0);
    let code_in_w = (w - gen_w - pair_w - 16.0).max(120.0);

    if ui.button_ex("rem-p2p-gen", rect(x, y, gen_w, 32.0), "Gerar código", false, p_on) && !app.rm.test {
        p2p::generate_invite();
        app.rm.stale();
    }
    ui.search("rem-p2p-code", rect(x + gen_w + 8.0, y, code_in_w, 32.0), &mut app.rm.pair_input, "Código (ex.: K7M2-QX9P)");
    let can_pair = p_on && !app.rm.p2p.pair_busy && !app.rm.pair_input.trim().is_empty();
    if ui.button_tone("rem-p2p-pair", rect(x + gen_w + 8.0 + code_in_w + 8.0, y, pair_w, 32.0), "Parear", ACCENT, can_pair) && !app.rm.test {
        let code = app.rm.pair_input.clone();
        p2p::pair_with_code(&code);
        app.rm.pair_input.clear();
        app.rm.stale();
    }
    y += 40.0;

    if let Some(inv) = &app.rm.p2p.invite {
        let box_r = rect(x, y, w, 36.0);
        ui.c.round(box_r, 6.0, SIDE);
        ui.c.round_line(box_r, 6.0, ACCENT.alpha(0.5), 1.0);
        let pub_st = match inv.published {
            Some(true) => tr("Publicado ✓"),
            Some(false) => tr("Sem relé"),
            None => tr("Publicando…"),
        };
        ui.c.text_raw(rect(x + 10.0, y, w - 108.0, 36.0), &format!("{} {} · {pub_st}", tr("Código:"), inv.code), 13.0, ACCENT, Align::Left, Weight::Semibold);
        if ui.button("rem-p2p-copy", rect(x + w - 94.0, y + 4.0, 86.0, 28.0), "Copiar", false) {
            crate::capture::copy_text(app.hub, &inv.code);
            app.toast.info("Código de pareamento P2P copiado");
        }
        y += 42.0;
    }

    if let Some((ok, msg)) = &app.rm.p2p.pair_status {
        ui.c.text_fit_raw(rect(x, y, w, 20.0), msg, 12.0, if *ok { OK } else { WARN }, Align::Left, Weight::Regular);
        y += 24.0;
    }

    // Lista de PCs pareados
    if app.rm.p2p.peers.is_empty() {
        ui.c.text(rect(x, y, w, 22.0), "Nenhum PC pareado ainda.", 12.5, MUTED, Align::Left, Weight::Regular);
        y += 26.0;
    } else {
        let peers = app.rm.p2p.peers.clone();
        for (i, p) in peers.iter().enumerate() {
            ui.c.line(x, y, x + w, y, LINE, 1.0);
            let st_t = if p.online { tr("Online") } else { tr("Offline") };
            let st_c = if p.online { OK } else { MUTED };
            let sw = (measure_raw(&st_t, 11.5, Weight::Semibold) + 28.0).max(38.0);
            let rm_lbl = tr("Remover");
            let rw = measure_raw(&rm_lbl, 12.0, Weight::Regular) + 18.0;
            let p_avail = (w - sw - rw - 20.0).max(80.0);
            let pn = clip_text(&p.name, 13.0, p_avail);
            ui.c.text_raw(rect(x, y + 6.0, p_avail, 24.0), &pn, 13.0, TEXT, Align::Left, Weight::Regular);
            ui.badge_dot_raw(x + w - rw - 8.0 - sw, y + 7.0, 21.0, &st_t, st_c);
            if ui.button_tone(&format!("rem-peer-rm-{i}"), rect(x + w - rw, y + 5.0, rw, 26.0), "Remover", REC, true) && !app.rm.test {
                p2p::remove_peer(&p.id);
                app.rm.stale();
            }
            y += 36.0;
        }
    }

    (y + 14.0 - card.y).max(365.0)
}

// ---------- Modais (Editor + Token Telegram) ----------

fn draw_token_modal(ui: &mut Ui, app: &mut App) {
    let b = ui.sheet(520.0, 236.0);
    let x = b.x + 24.0;
    let w = b.w - 48.0;
    ui.title(rect(x, b.y + 18.0, w - 40.0, 24.0), "Token do Bot do Telegram");
    ui.c.text(rect(x, b.y + 46.0, w, 20.0), "Salvo apenas no Gerenciador de Credenciais do Windows.", 12.5, MUTED, Align::Left, Weight::Regular);
    draw_telegram_links(ui, "rem-tok", x, b.y + 70.0, w, 12.0);
    if let Some(tok) = &mut app.rm.token_modal {
        ui.search("rem-tok-in", rect(x, b.y + 100.0, w, 36.0), tok, "Cole ou digite o token do @BotFather (ex.: 123456:AAH...)");
    }
    let cancel_r = rect(b.right() - 250.0, b.bottom() - 56.0, 108.0, 36.0);
    let save_r = rect(b.right() - 134.0, b.bottom() - 56.0, 110.0, 36.0);
    if ui.button("rem-tok-cancel", cancel_r, "Cancelar", false) {
        app.rm.token_modal = None;
        return;
    }
    if ui.button("rem-tok-save", save_r, "Salvar", true) {
        if let Some(tok) = app.rm.token_modal.take() {
            match telegram::save_token(&tok) {
                Ok(()) => {
                    app.rm.refresh_tg_hint();
                    app.rm.stale();
                    app.toast.info("Token salvo no Cofre do Windows");
                }
                Err(e) => app.toast.info(&tr(e)),
            }
        }
    }
}

fn draw_editor_modal(ui: &mut Ui, app: &mut App) {
    let vw = ui.s.view_w;
    let vh = ui.s.view_h;
    let mw = 640.0f32.min(vw - 40.0);
    let mh = 670.0f32.min(vh - 20.0);
    let b = ui.sheet(mw, mh);
    ui.c.line(b.x + 14.0, b.y + 1.0, b.right() - 14.0, b.y + 1.0, WHITE.alpha(0.12), 1.0);
    let x = b.x + 22.0;
    let w = b.w - 44.0;

    let types = reminder_types(&app.rm.snap.doc.reminders);
    let Some(ed) = &mut app.rm.edit else { return };
    let head = if ed.editing_id.is_some() { "Editar lembrete" } else { "Novo lembrete" };
    ui.title(rect(x, b.y + 16.0, w - 40.0, 26.0), head);
    if ui.button("rem-ed-x", rect(b.right() - 48.0, b.y + 14.0, 28.0, 28.0), "✕", false) {
        app.rm.edit = None;
        return;
    }
    ui.c.line(b.x + 16.0, b.y + 47.0, b.right() - 16.0, b.y + 47.0, LINE, 1.0);

    let foot_res = if ed.err.is_some() { 92.0 } else { 66.0 };
    let body_r = rect(x, b.y + 50.0, w - 12.0, mh - 50.0 - foot_res);
    ui.begin_scroll("rem-ed-scroll", body_r, ed.scroll_h);
    let fw = body_r.w - 4.0;
    let half = (fw - 12.0) / 2.0;
    let mut y = body_r.y;

    // Título
    ui.label(rect(x, y, fw, 18.0), "Título", MUTED);
    y += 19.0;
    ui.search("rem-ed-title", rect(x, y, fw, 32.0), &mut ed.title, "Ex.: Tomar remédio, Reunião semanal…");
    y += 39.0;

    // Tipo (com suporte a personalizado) + Importância
    ui.label(rect(x, y, half, 18.0), "Tipo", MUTED);
    ui.label(rect(x + half + 12.0, y, half, 18.0), "Importância", MUTED);
    y += 19.0;
    let mut type_opts: Vec<String> = types.iter().map(|t| tr(t).into_owned()).collect();
    type_opts.push(tr("Personalizado…").into_owned());
    if ed.kind_idx > types.len() {
        ed.kind_idx = types.len();
    }
    ui.select("rem-ed-type", rect(x, y, half, 32.0), &type_opts, &mut ed.kind_idx);

    let imp_opts: Vec<String> = Importance::ALL.iter().map(|i| tr(i.label()).into_owned()).collect();
    if ui.select("rem-ed-imp", rect(x + half + 12.0, y, half, 32.0), &imp_opts, &mut ed.imp) {
        let rule = &app.rm.snap.imp_rules[ed.imp];
        ed.telegram = rule.telegram;
        ed.fse = rule.fse_priority;
    }
    y += 39.0;

    if ed.kind_idx == types.len() {
        ui.search("rem-ed-cust-kind", rect(x, y, fw, 32.0), &mut ed.custom_kind, "Digite o nome do tipo personalizado");
        y += 39.0;
    }

    // Data e hora com steppers + atalhos rápidos alinhados na mesma linha do rótulo
    ui.label(rect(x, y + 2.0, 160.0, 20.0), "Data e hora", MUTED);
    let mut q_btns = [("15m", "+15 min", 900i64), ("1h", "+1 hora", 3600), ("1d", "Amanhã", 86400)];
    let q_widths: Vec<f32> = q_btns.iter().map(|(_, lbl, _)| measure_raw(&tr(lbl), 11.5, Weight::Regular) + 16.0).collect();
    let total_qw: f32 = q_widths.iter().sum::<f32>() + 12.0;
    let mut qx = x + fw - total_qw;
    for ((qk, qlbl, add_secs), qw) in q_btns.iter_mut().zip(q_widths) {
        if ui.button(&format!("rem-ed-q-{qk}"), rect(qx, y, qw, 22.0), qlbl, false) {
            let (ny, nm, nd, nh, nmi) = utc_to_local_civil(reminders::utc_now_secs() + *add_secs);
            (ed.year, ed.month, ed.day, ed.hour, ed.minute) = (ny as u32, nm, nd, nh, nmi);
        }
        qx += qw + 6.0;
    }
    y += 26.0;
    let sw = ((fw - 24.0) / 5.0).floor();
    let max_d = days_in_month(ed.year as i64, ed.month);
    ed.day = ed.day.clamp(1, max_d);
    ui.stepper("rem-ed-day", rect(x, y, sw, 32.0), &mut ed.day, (1, max_d), 1, "");
    ui.stepper("rem-ed-mon", rect(x + sw + 6.0, y, sw, 32.0), &mut ed.month, (1, 12), 1, "");
    ui.stepper("rem-ed-year", rect(x + (sw + 6.0) * 2.0, y, sw, 32.0), &mut ed.year, (2024, 2099), 1, "");
    ui.stepper("rem-ed-hour", rect(x + (sw + 6.0) * 3.0, y, sw, 32.0), &mut ed.hour, (0, 23), 1, "h");
    ui.stepper("rem-ed-min", rect(x + (sw + 6.0) * 4.0, y, sw, 32.0), &mut ed.minute, (0, 59), 5, "m");
    y += 39.0;

    // Repetição
    ui.label(rect(x, y, fw, 18.0), "Repetição", MUTED);
    y += 19.0;
    let rep_opts = [
        tr("Único").into_owned(),
        tr("Diário").into_owned(),
        tr("Semanal").into_owned(),
        tr("Mensal").into_owned(),
        tr("A cada N minutos").into_owned(),
        tr("A cada N horas").into_owned(),
    ];
    ui.select("rem-ed-rep", rect(x, y, half, 32.0), &rep_opts, &mut ed.repeat_kind);
    if ed.repeat_kind == 4 || ed.repeat_kind == 5 {
        let unit = if ed.repeat_kind == 4 { " min" } else { " h" };
        ui.stepper("rem-ed-revery", rect(x + half + 12.0, y, 150.0, 32.0), &mut ed.repeat_every, (1, 1440), 1, unit);
    }
    y += 39.0;

    if ed.repeat_kind == 2 {
        let dw = ((fw - 36.0) / 7.0).floor();
        for (di, dname) in DAYS_SHORT.iter().enumerate() {
            let on = ed.repeat_days & (1 << di) != 0;
            let dr = rect(x + di as f32 * (dw + 6.0), y, dw, 28.0);
            if ui.pill_chip(&format!("rem-ed-wd-{di}"), dr, dname, on, ACCENT) {
                ed.repeat_days ^= 1 << di;
            }
        }
        y += 34.0;
    }

    // Detalhes
    ui.label(rect(x, y, fw, 18.0), "Detalhes / corpo", MUTED);
    y += 19.0;
    ui.search("rem-ed-body", rect(x, y, fw, 32.0), &mut ed.body, "Observações mostradas na notificação e no Telegram…");
    y += 39.0;

    // Gatilho
    ui.label(rect(x, y, half, 18.0), "Gatilho ao ativar", MUTED);
    ui.label(rect(x + half + 12.0, y, half, 18.0), "Modo do gatilho", MUTED);
    y += 19.0;
    let trig_opts = [
        tr("Nenhum").into_owned(),
        tr("Abrir link da internet").into_owned(),
        tr("Abrir programa do PC").into_owned(),
    ];
    let mode_opts = [tr("Botão na notificação").into_owned(), tr("Abrir automaticamente ao disparar").into_owned()];
    ui.select("rem-ed-tkind", rect(x, y, half, 32.0), &trig_opts, &mut ed.trig_kind);
    ui.select("rem-ed-tmode", rect(x + half + 12.0, y, half, 32.0), &mode_opts, &mut ed.trig_mode);
    y += 39.0;

    if ed.trig_kind != 0 {
        ui.label(rect(x, y, fw, 18.0), if ed.trig_kind == 1 { "Link (http:// ou https://)" } else { "Caminho do programa local" }, MUTED);
        y += 19.0;
        let pick_w = if ed.trig_kind == 2 { 126.0 } else { 0.0 };
        let val_w = if pick_w > 0.0 { fw - pick_w - 8.0 } else { fw };
        let hint = if ed.trig_kind == 1 { "https://exemplo.com" } else { r"C:\Pasta\programa.exe" };
        ui.search("rem-ed-tval", rect(x, y, val_w, 32.0), &mut ed.trig_val, hint);
        if ed.trig_kind == 2 && ui.button("rem-ed-pick-exe", rect(x + val_w + 8.0, y, pick_w, 32.0), "Procurar…", false) {
            unsafe {
                let _ = PostMessageW(Some(app.hub), crate::app::WM_PICK_REMINDER, WPARAM(0), LPARAM(0));
            }
        }
        y += 35.0;
        let check = if ed.trig_kind == 1 { validate_url(&ed.trig_val).map(|_| ()) } else { parse_app_cmd(&ed.trig_val).map(|_| ()) };
        match check {
            Ok(()) => ui.c.text(rect(x, y, fw, 18.0), "Gatilho válido ✓", 12.0, OK, Align::Left, Weight::Regular),
            Err(why) => ui.c.text_fit(rect(x, y, fw, 18.0), why, 12.0, WARN, Align::Left, Weight::Regular),
        }
        y += 22.0;
    }

    // Interruptores pílula Telegram + FSE em cartão obsidian.
    let card_r = rect(x, y, fw, 96.0);
    ui.c.round(card_r, 10.0, BG);
    ui.c.round_line(card_r, 10.0, BORDER, 1.0);
    ui.switch_right("rem-ed-tg", rect(x + 12.0, y + 6.0, fw - 24.0, 28.0), "Enviar também no Telegram", &mut ed.telegram);
    ui.c.line(x + 12.0, y + 38.0, x + fw - 12.0, y + 38.0, LINE, 1.0);
    ui.switch_right("rem-ed-fse", rect(x + 12.0, y + 42.0, fw - 24.0, 28.0), "Prioridade máxima até em jogo Fullscreen Exclusivo (FSE)", &mut ed.fse);
    ui.c.text_fit(rect(x + 12.0, y + 72.0, fw - 24.0, 18.0), "Pode alternar foco se o driver bloquear sobreposição em FSE verdadeiro.", 11.5, MUTED, Align::Left, Weight::Regular);
    y += 102.0;

    let total_ed_h = y - body_r.y;
    if (total_ed_h - ed.scroll_h).abs() > 1.0 {
        ed.scroll_h = total_ed_h;
        ui.s.needs_redraw = true;
    }
    ui.end_scroll();

    if let Some(err) = &ed.err {
        ui.c.text_fit(rect(x, b.bottom() - 82.0, w, 20.0), err, 12.5, REC, Align::Left, Weight::Semibold);
    }

    ui.c.line(b.x + 16.0, b.bottom() - 62.0, b.right() - 16.0, b.bottom() - 62.0, LINE, 1.0);
    let by = b.bottom() - 52.0;
    if let Some(id) = ed.editing_id.clone() {
        if ui.button_tone("rem-ed-del", rect(x, by, 108.0, 36.0), "Excluir", REC, true) {
            if !app.rm.test {
                reminders::delete_reminder(&id);
                app.rm.stale();
            } else {
                app.rm.snap.doc.reminders.retain(|r| r.id != id);
                app.rm.stale();
            }
            app.rm.edit = None;
            return;
        }
    }
    if ui.button("rem-ed-cancel", rect(b.right() - 280.0, by, 114.0, 36.0), "Cancelar", false) {
        app.rm.edit = None;
        return;
    }
    if ui.button_prism("rem-ed-save", rect(b.right() - 158.0, by, 136.0, 36.0), "Salvar lembrete", true) {
        let Some(ed) = app.rm.edit.as_mut() else { return };
        let title = ed.title.trim().to_string();
        if title.is_empty() {
            ed.err = Some(tr("Informe um título para o lembrete").into_owned());
            return;
        }
        let kind = if ed.kind_idx < types.len() {
            types[ed.kind_idx].clone()
        } else {
            let ck = ed.custom_kind.trim();
            if ck.is_empty() { "Pessoal".into() } else { ck.to_string() }
        };
        let trigger = Trigger {
            kind: match ed.trig_kind {
                1 => TriggerKind::Url,
                2 => TriggerKind::App,
                _ => TriggerKind::None,
            },
            mode: if ed.trig_mode == 1 { TriggerMode::Auto } else { TriggerMode::Button },
            value: ed.trig_val.trim().to_string(),
        };
        if let Err(why) = validate_trigger(&trigger) {
            ed.err = Some(tr(why).into_owned());
            return;
        }
        let repeat = match ed.repeat_kind {
            1 => Repeat::Daily,
            2 => Repeat::Weekly { days: if ed.repeat_days == 0 { 0b0111110 } else { ed.repeat_days } },
            3 => Repeat::Monthly { day: ed.day as u8 },
            4 => Repeat::EveryMinutes(ed.repeat_every.max(1)),
            5 => Repeat::EveryHours(ed.repeat_every.max(1)),
            _ => Repeat::Once,
        };
        let due_utc = local_civil_to_utc(ed.year as i64, ed.month, ed.day, ed.hour, ed.minute);
        let mut item = Reminder {
            id: ed.editing_id.clone().unwrap_or_else(new_id),
            enabled: true,
            title,
            kind,
            importance: Importance::from_u8(ed.imp as u8),
            body: ed.body.trim().to_string(),
            due_utc,
            snoozed_until_utc: None,
            last_fired_slot: None,
            last_ack_slot: None,
            repeat,
            trigger,
            telegram: ed.telegram,
            fse: ed.fse,
            fse_override: None,
            updated_at: 0,
            updated_by: String::new(),
        };
        let rule_fse = app.rm.snap.rule_for(&item).fse_priority;
        if ed.fse != rule_fse {
            item.fse_override = Some(ed.fse);
        }
        if !app.rm.test {
            reminders::upsert_reminder(item);
            app.rm.stale();
        } else if let Some(pos) = app.rm.snap.doc.reminders.iter().position(|r| r.id == item.id) {
            app.rm.snap.doc.reminders[pos] = item;
            app.rm.stale();
        } else {
            app.rm.snap.doc.reminders.insert(0, item);
            app.rm.stale();
        }
        app.rm.edit = None;
    }
}

// ---------- Prévia visual dos 4 estilos de notificação (`--test-page=reminders-popup`) ----------

fn draw_popup_showcase(ui: &mut Ui, a: Rect) {
    header(ui, a, "Notificações — 4 estilos", "Prévia dos cartões flutuantes por nível de importância e prioridade FSE.");
    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let cols = if w >= 900.0 { 2 } else { 1 };
    let col_w = if cols == 2 { (w - 18.0) / 2.0 } else { w };

    let samples = [
        NotifPayload {
            reminder_id: "p0".into(),
            fired_slot: 0,
            title: tr("Backup mensal das fotos").into_owned(),
            kind: "Backup".into(),
            importance: Importance::Low,
            body: tr("Conferir arquivos na aba Backup e rodar verificação.").into_owned(),
            style: NotifStyle::Subtle,
            pos: NotifPos::BottomRight,
            duration_secs: 5,
            always_on_top: false,
            fse_priority: false,
            telegram_sent: false,
            trigger: Trigger { kind: TriggerKind::Url, mode: TriggerMode::Button, value: "https://drive.google.com".into() },
            snooze_mins: 30,
            preview_only: true,
        },
        NotifPayload {
            reminder_id: "p1".into(),
            fired_slot: 0,
            title: tr("Reunião semanal").into_owned(),
            kind: "Trabalho".into(),
            importance: Importance::Normal,
            body: tr("Link da chamada agendada às 16:30 com a equipe.").into_owned(),
            style: NotifStyle::Standard,
            pos: NotifPos::BottomRight,
            duration_secs: 12,
            always_on_top: true,
            fse_priority: false,
            telegram_sent: false,
            trigger: Trigger { kind: TriggerKind::Url, mode: TriggerMode::Button, value: "https://meet.exemplo.com/sala".into() },
            snooze_mins: 10,
            preview_only: true,
        },
        NotifPayload {
            reminder_id: "p2".into(),
            fired_slot: 0,
            title: tr("Comprar passagem de avião").into_owned(),
            kind: "Viagem".into(),
            importance: Importance::High,
            body: tr("Tarifa promocional até 18h · Voo GRU → LIS.").into_owned(),
            style: NotifStyle::Highlighted,
            pos: NotifPos::BottomRight,
            duration_secs: 30,
            always_on_top: true,
            fse_priority: false,
            telegram_sent: true,
            trigger: Trigger { kind: TriggerKind::Url, mode: TriggerMode::Button, value: "https://passagens.exemplo.com".into() },
            snooze_mins: 15,
            preview_only: true,
        },
        NotifPayload {
            reminder_id: "p3".into(),
            fired_slot: 0,
            title: tr("Tomar remédio").into_owned(),
            kind: "Saúde".into(),
            importance: Importance::Max,
            body: tr("Dose das 20:00 — exige confirmação manual para fechar (FSE ativo).").into_owned(),
            style: NotifStyle::Aggressive,
            pos: NotifPos::Center,
            duration_secs: 0,
            always_on_top: true,
            fse_priority: true,
            telegram_sent: true,
            trigger: Trigger::default(),
            snooze_mins: 5,
            preview_only: true,
        },
    ];

    for (i, p) in samples.iter().enumerate() {
        let col = i % cols;
        let row = i / cols;
        let bx = x + col as f32 * (col_w + 18.0);
        let by = 96.0 + row as f32 * 266.0;
        let box_r = rect(bx, by, col_w, 252.0);
        ui.card(box_r);
        ui.c.text_raw(rect(bx + 16.0, by + 12.0, col_w - 32.0, 20.0), &format!("{} — {}", tr(p.importance.label()), tr(p.style.label())), 13.0, MUTED, Align::Left, Weight::Semibold);
        let (cw, ch) = notify::card_size(p);
        let cw = cw.min(col_w - 32.0);
        let cr = rect(bx + (col_w - cw) / 2.0, by + 40.0 + ((200.0 - ch) / 2.0).max(0.0), cw, ch);
        let _ = notify::draw_card(ui.c, None, cr, p);
    }
}

/// Estados fictícios para captura em janela escondida (`--test-page=reminders*`).
#[cfg(debug_assertions)]
pub fn test_fill(d: &mut Data, page: &str) {
    d.test = true;
    d.rev = 1;
    d.tg_hint_loaded = true;
    d.test_popup = page == "reminders-popup";
    let base = reminders::local_civil_to_utc(2026, 12, 1, 17, 30);
    let mut st = RemindersState::default();
    st.history_limit = 50;
    st.telegram_chat_id = "1948273610".into();
    if page != "reminders-empty" {
        st.doc.reminders = vec![
            Reminder {
                id: "r1".into(),
                enabled: true,
                title: tr("Comprar passagem de avião").into_owned(),
                kind: "Viagem".into(),
                importance: Importance::High,
                body: tr("Tarifa promocional até 18h · Voo GRU → LIS · conferir milhas e datas de retorno com antecedência.").into_owned(),
                due_utc: base,
                snoozed_until_utc: None,
                last_fired_slot: None,
                last_ack_slot: None,
                repeat: Repeat::Once,
                trigger: Trigger { kind: TriggerKind::Url, mode: TriggerMode::Auto, value: "https://passagens.exemplo.com/gru-lis".into() },
                telegram: true,
                fse: false,
                fse_override: None,
                updated_at: 100,
                updated_by: "Desktop-Casa".into(),
            },
            Reminder {
                id: "r2".into(),
                enabled: true,
                title: tr("Tomar remédio").into_owned(),
                kind: "Saúde".into(),
                importance: Importance::Max,
                body: tr("Dose noturna com água — exige confirmação manual para fechar.").into_owned(),
                due_utc: base + 9000,
                snoozed_until_utc: None,
                last_fired_slot: None,
                last_ack_slot: None,
                repeat: Repeat::Daily,
                trigger: Trigger::default(),
                telegram: true,
                fse: true,
                fse_override: None,
                updated_at: 200,
                updated_by: "Desktop-Casa".into(),
            },
            Reminder {
                id: "r3".into(),
                enabled: true,
                title: tr("Reunião semanal com nome de projeto longo para testar quebra e corte").into_owned(),
                kind: "Trabalho".into(),
                importance: Importance::Normal,
                body: tr("Pauta: alinhamento das entregas da semana e revisão de arquitetura.").into_owned(),
                due_utc: base + 82800,
                snoozed_until_utc: Some(base + 83400),
                last_fired_slot: None,
                last_ack_slot: None,
                repeat: Repeat::Weekly { days: 0b0000100 },
                trigger: Trigger { kind: TriggerKind::Url, mode: TriggerMode::Button, value: "https://meet.exemplo.com/sala".into() },
                telegram: false,
                fse: false,
                fse_override: None,
                updated_at: 300,
                updated_by: "Notebook-Trabalho".into(),
            },
            Reminder {
                id: "r4".into(),
                enabled: false,
                title: tr("Backup mensal das fotos").into_owned(),
                kind: "Backup".into(),
                importance: Importance::Low,
                body: tr("Abrir utilitário local de catálogo após o envio.").into_owned(),
                due_utc: base + 4 * 86400,
                snoozed_until_utc: None,
                last_fired_slot: None,
                last_ack_slot: None,
                repeat: Repeat::Monthly { day: 5 },
                trigger: Trigger { kind: TriggerKind::App, mode: TriggerMode::Button, value: r"C:\Program Files\Prisma\prisma.exe --page=backup".into() },
                telegram: false,
                fse: false,
                fse_override: None,
                updated_at: 400,
                updated_by: "Desktop-Casa".into(),
            },
        ];
    }
    st.doc.history = vec![
        HistoryEntry {
            id: "h1".into(),
            reminder_id: "r3".into(),
            fired_at_utc: base - 12600,
            ts_ms: 400,
            title: tr("Pausa para alongar").into_owned(),
            kind: "Saúde".into(),
            importance: Importance::Normal,
            action: tr("Adiado 15 min").into_owned(),
            pc: "Desktop-Casa".into(),
        },
        HistoryEntry {
            id: "h2".into(),
            reminder_id: "r1".into(),
            fired_at_utc: base - 30600,
            ts_ms: 300,
            title: tr("Checar e-mails financeiros").into_owned(),
            kind: "Trabalho".into(),
            importance: Importance::High,
            action: tr("Link aberto · Telegram ✓").into_owned(),
            pc: "Notebook-Trabalho".into(),
        },
        HistoryEntry {
            id: "h3".into(),
            reminder_id: "r2".into(),
            fired_at_utc: base - 77400,
            ts_ms: 200,
            title: tr("Tomar remédio").into_owned(),
            kind: "Saúde".into(),
            importance: Importance::Max,
            action: tr("Confirmado (FSE)").into_owned(),
            pc: "Desktop-Casa".into(),
        },
        HistoryEntry {
            id: "h4".into(),
            reminder_id: "r4".into(),
            fired_at_utc: base - 170000,
            ts_ms: 100,
            title: tr("Atualizar drivers GPU").into_owned(),
            kind: "Pessoal".into(),
            importance: Importance::Low,
            action: tr("Concluído").into_owned(),
            pc: "Desktop-Casa".into(),
        },
    ];
    st.type_rules = vec![TypeRule {
        kind: "Saúde".into(),
        rule: NotifRule {
            style: NotifStyle::Highlighted,
            pos: NotifPos::TopRight,
            duration_secs: 0,
            sound: SoundKind::DoubleAlert,
            volume: 90,
            always_on_top: true,
            fse_priority: false,
            telegram: true,
        },
    }];
    st.drive_last_sync = (base - 60) as u64;
    d.snap = st;
    d.drive = (false, None, d.snap.drive_last_sync);
    d.tg_hint = Some("••••••PrismaBot".into());
    d.tg_status = Some((true, tr("Mensagem de teste enviada ✓").into_owned()));
    d.p2p = P2pSnapshot {
        available: cfg!(feature = "stream"),
        running: cfg!(feature = "stream"),
        my_name: "Desktop-Casa".into(),
        my_id_short: "a8f3d91c".into(),
        peers: vec![
            p2p::PeerInfo { id: "01".repeat(32), name: "Notebook-Trabalho".into(), online: true },
            p2p::PeerInfo { id: "02".repeat(32), name: "PC-Sala".into(), online: false },
        ],
        invite: Some(p2p::InviteInfo { code: "K7M2-QX9P".into(), until: 9999999999, published: Some(true) }),
        pair_busy: false,
        pair_status: None,
    };
    d.tab = match page {
        "reminders-history" => 1,
        "reminders-notifs" => 2,
        "reminders-sync" => 3,
        _ => 0,
    };
    if page == "reminders-edit" {
        let types = reminder_types(&d.snap.doc.reminders);
        let first = d.snap.doc.reminders.first().cloned();
        d.edit = Some(Editor::new(first.as_ref(), &types, &d.snap));
    }
}

//! Atualizações seguras: avisa quando sai driver da NVIDIA ou atualização do Windows e, depois de
//! esperar os relatos, diz se vale instalar. A conferência roda aqui, com o Prisma aberto ou na
//! bandeja (`tick`), sem tarefa no Windows; a lógica e as fontes ficam em `sys::safeupd`.

use std::borrow::Cow;
use std::sync::Mutex;

use super::*;
use crate::i18n::tr;
use crate::sys::safeupd::{self, Ai, AppUpd, Notice, Sev, State, Watch};
use crate::sys::winupd::{self, WinUpd};

/// Dias entre as conferências (0: desligado) e horas de espera pelos relatos.
const EVERY: [u32; 5] = [0, 1, 2, 3, 7];
const EVERY_NAMES: [&str; 5] = ["Desligado", "Todo dia", "A cada 2 dias", "A cada 3 dias", "Toda semana"];
const WAIT: [u32; 3] = [24, 72, 96];
const WAIT_NAMES: [&str; 3] = ["24 horas", "3 dias", "4 dias"];

fn keys(cfg: &crate::config::Config) -> Vec<(Ai, String)> {
    safeupd::keys_of(cfg)
}

#[derive(Default)]
pub struct Data {
    pub st: State,
    loaded: bool,
    running: bool,
    /// Ação de administrador em andamento.
    op: Option<&'static str>,
    /// Atualizações do Windows marcadas (UpdateID).
    sel: Vec<String>,
    /// Mostrar definições diárias do Defender na lista do Windows Update.
    show_defs: bool,
    /// Programas selecionados no cartão Winget (IDs).
    app_sel: Vec<String>,
    /// Ação do Winget em andamento (mensagem de progresso).
    winget_op: Option<String>,
    /// Reexecuta a conferência quando a atual terminar (após atualização via Winget).
    refresh_after_run: bool,
    /// IA com teste rápido de chave em andamento.
    testing_ai: Option<Ai>,
    policy: bool,
    /// Altura do conteúdo e de cada cartão no quadro anterior: o fundo vem antes do que ele mede.
    h: f32,
    cards: [f32; 4],
}

enum WingetDone {
    Upgrade { ok: usize, fail: usize, last_err: String },
    Pin { id: String, pinned: bool, ok: bool, err: String },
}

#[derive(Default)]
struct WingetPipe {
    status: Option<String>,
    done: Option<WingetDone>,
}

/// Resultado da conferência (o estado novo, os avisos e se foi pedida no botão).
static DONE: Mutex<Option<(State, Vec<Notice>, bool)>> = Mutex::new(None);
/// Resultado da cópia de administrador: a ação e o código de saída (None: UAC recusado).
static OP: Mutex<Option<(&'static str, Option<u32>)>> = Mutex::new(None);
/// Resultado do teste rápido de chave de IA (inclui a chave testada para ignorar resultados obsoletos).
static TEST_KEY: Mutex<Option<(Ai, String, Result<(), String>)>> = Mutex::new(None);
/// Estado sincronizado da operação Winget (evita corrida entre status e conclusão).
static WINGET_PIPE: Mutex<WingetPipe> = Mutex::new(WingetPipe { status: None, done: None });

fn load(app: &mut App) {
    if !app.su.loaded {
        app.su.st = safeupd::load();
        app.su.loaded = true;
    }
}

pub fn enter(app: &mut App) {
    load(app);
    app.su.policy = winupd::policy_on();
}

/// Confere numa thread: é rede e COM, e o Windows Update demora.
fn start(app: &mut App, force: bool, manual: bool) {
    if app.su.running {
        return;
    }
    app.su.running = true;
    let (st, keys, wait) = (app.su.st.clone(), keys(&app.cfg), app.cfg.safe_wait);
    std::thread::spawn(move || {
        // Sempre devolve um resultado: sem ele a página ficaria em "Procurando..." e a agenda pararia.
        let old = st.clone();
        let (st, notes) = std::panic::catch_unwind(|| safeupd::run(st, &keys, wait, force)).unwrap_or_else(|_| {
            crate::config::log("Atualizações seguras: a conferência falhou");
            (safeupd::State { checked: safeupd::now(), ..old }, Vec::new())
        });
        *DONE.lock().unwrap_or_else(|e| e.into_inner()) = Some((st, notes, manual));
    });
}

fn elevated(app: &mut App, name: &'static str, arg: String) {
    if app.su.op.is_some() {
        return;
    }
    app.su.op = Some(name);
    std::thread::spawn(move || {
        let code = winupd::run_elevated(&arg);
        *OP.lock().unwrap_or_else(|e| e.into_inner()) = Some((name, code));
    });
}

fn start_test_key(app: &mut App, ai: Ai, key: String) {
    if app.su.testing_ai.is_some() {
        return;
    }
    app.su.testing_ai = Some(ai);
    std::thread::spawn(move || {
        let res = safeupd::test_key(ai, &key);
        *TEST_KEY.lock().unwrap_or_else(|e| e.into_inner()) = Some((ai, key, res));
    });
}

fn start_winget_upgrade(app: &mut App, targets: Vec<(String, String, String)>) {
    if app.su.winget_op.is_some() || targets.is_empty() {
        return;
    }
    let total = targets.len();
    app.su.winget_op = Some(tr("Preparando atualização ({})...").replace("{}", &total.to_string()));
    {
        let mut p = WINGET_PIPE.lock().unwrap_or_else(|e| e.into_inner());
        p.status = None;
        p.done = None;
    }
    std::thread::spawn(move || {
        let (mut ok, mut fail, mut last_err) = (0usize, 0usize, String::new());
        for (idx, (id, name, source)) in targets.into_iter().enumerate() {
            let status = tr("Atualizando {name} ({cur}/{tot})...")
                .replace("{name}", &name)
                .replace("{cur}", &(idx + 1).to_string())
                .replace("{tot}", &total.to_string());
            WINGET_PIPE.lock().unwrap_or_else(|e| e.into_inner()).status = Some(status);
            match safeupd::winget_upgrade_app(&id, &source) {
                Ok(()) => ok += 1,
                Err(e) => {
                    fail += 1;
                    last_err = e;
                }
            }
        }
        let mut p = WINGET_PIPE.lock().unwrap_or_else(|e| e.into_inner());
        p.status = None;
        p.done = Some(WingetDone::Upgrade { ok, fail, last_err });
    });
}

fn start_winget_pin(app: &mut App, id: String, name: String, pin: bool) {
    if app.su.winget_op.is_some() {
        return;
    }
    let msg = if pin {
        tr("Fixando {}...").replace("{}", &name)
    } else {
        tr("Desafixando {}...").replace("{}", &name)
    };
    app.su.winget_op = Some(msg);
    {
        let mut p = WINGET_PIPE.lock().unwrap_or_else(|e| e.into_inner());
        p.status = None;
        p.done = None;
    }
    std::thread::spawn(move || {
        let res = safeupd::winget_set_pin(&id, pin);
        let mut p = WINGET_PIPE.lock().unwrap_or_else(|e| e.into_inner());
        p.status = None;
        p.done = Some(match res {
            Ok(()) => WingetDone::Pin { id, pinned: pin, ok: true, err: String::new() },
            Err(err) => WingetDone::Pin { id, pinned: !pin, ok: false, err },
        });
    });
}

fn prune_update_selection(sel: &mut Vec<String>, updates: &[WinUpd], show_defs: bool) {
    sel.retain(|id| updates.iter().any(|u| (show_defs || !u.definition) && &u.id == id));
}

fn prune_app_selection(app_sel: &mut Vec<String>, apps: &[AppUpd]) {
    app_sel.retain(|id| apps.iter().any(|a| !a.pinned && safeupd::valid_winget_id(&a.id) && &a.id == id));
}

fn toggle_select_all(sel: &mut Vec<String>, visible_ids: &[&str]) -> bool {
    let all_marked = !visible_ids.is_empty() && visible_ids.iter().all(|id| sel.iter().any(|s| s == id));
    if all_marked {
        sel.retain(|s| !visible_ids.iter().any(|v| v == s));
        false
    } else {
        for id in visible_ids {
            if !sel.iter().any(|s| s == id) {
                sel.push((*id).to_string());
            }
        }
        true
    }
}

fn selected_update_csv(updates: &[WinUpd], sel: &[String], show_defs: bool) -> String {
    updates
        .iter()
        .filter(|u| (show_defs || !u.definition) && sel.iter().any(|s| s == &u.id))
        .map(|u| u.id.as_str())
        .collect::<Vec<_>>()
        .join(",")
}

fn upgrade_targets(apps: &[AppUpd], app_sel: &[String]) -> Vec<(String, String, String)> {
    apps.iter()
        .filter(|a| !a.pinned && safeupd::valid_winget_id(&a.id) && app_sel.iter().any(|s| s == &a.id))
        .map(|a| (a.id.clone(), a.name.clone(), a.source.clone()))
        .collect()
}

fn apply_pin_result(apps: &mut [AppUpd], app_sel: &mut Vec<String>, id: &str, pinned: bool) {
    if let Some(a) = apps.iter_mut().find(|a| a.id == id) {
        a.pinned = pinned;
    }
    if pinned {
        app_sel.retain(|x| x != id);
    }
}

fn winget_error_msg(code: &str) -> String {
    match code {
        "timeout" => tr("O Winget demorou demais para responder; tente conferir novamente.").into_owned(),
        "winget_missing" => tr("Winget não encontrado neste Windows.").into_owned(),
        other => tr("Não consegui consultar o Winget ({}).").replace("{}", other),
    }
}

fn upgrade_toast_msg(ok: usize, fail: usize, last_err: &str) -> String {
    if fail == 0 {
        tr("{} programa(s) atualizado(s).").replace("{}", &ok.to_string())
    } else if ok > 0 {
        tr("{ok} atualizado(s), {fail} falhou.")
            .replace("{ok}", &ok.to_string())
            .replace("{fail}", &fail.to_string())
    } else {
        tr("Não foi possível atualizar ({}).").replace("{}", last_err)
    }
}

fn format_win_meta(u: &WinUpd) -> String {
    let sz = fmt_bytes(u.max_bytes);
    let info: Vec<&str> = [u.kb.as_str(), u.category.as_str(), u.severity.as_str(), sz.as_str()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect();
    info.join(" · ")
}

fn format_app_sub(a: &AppUpd) -> String {
    if a.current.is_empty() {
        format!("{} · → {}", a.id, a.available)
    } else {
        format!("{} · {} → {}", a.id, a.current, a.available)
    }
}

fn active_ais_summary(mask: u8, has_key: [bool; 4]) -> (usize, Option<Ai>) {
    let mut count = 0usize;
    let mut first = None;
    for (idx, ai) in safeupd::ALL.into_iter().enumerate() {
        if mask & ai.bit() != 0 && has_key[idx] {
            if first.is_none() {
                first = Some(ai);
            }
            count += 1;
        }
    }
    (count, first)
}

fn active_ais_of(cfg: &crate::config::Config) -> (usize, Option<Ai>) {
    active_ais_summary(
        cfg.safe_ais,
        [
            !cfg.safe_key.trim().is_empty(),
            !cfg.safe_ds_key.trim().is_empty(),
            !cfg.safe_claude_key.trim().is_empty(),
            !cfg.safe_gpt_key.trim().is_empty(),
        ],
    )
}

/// A cada segundo: recolhe o que as threads terminaram e começa a conferência quando chega a hora.
pub fn tick(app: &mut App) {
    load(app);
    let done = DONE.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some((st, notes, manual)) = done {
        app.su.running = false;
        safeupd::save(&st);
        app.su.st = st;
        prune_update_selection(&mut app.su.sel, &app.su.st.updates, app.su.show_defs);
        prune_app_selection(&mut app.su.app_sel, &app.su.st.apps);
        let msgs: Vec<String> = notes
            .iter()
            .map(|n| match n {
                Notice::NewDriver(v) => tr("Saiu o driver {} da NVIDIA. Aguardando relatos antes do veredito.").replace("{}", v),
                Notice::NewWindows(n) => tr("{} atualizações novas do Windows. Aguardando relatos antes do veredito.").replace("{}", &n.to_string()),
                Notice::Verdict(name) => tr("Veredito pronto: {}").replace("{}", name),
            })
            .collect();
        if !msgs.is_empty() {
            app.toast.info(&format!("{}\n{}", tr("Atualizações seguras"), msgs.join("\n")));
        } else if manual {
            app.toast.info(&tr("Nada novo"));
        }
        if std::mem::take(&mut app.su.refresh_after_run) {
            start(app, false, false);
        }
        app.invalidate();
    }
    let op = OP.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some((name, code)) = op {
        app.su.op = None;
        let msg = match code {
            None => "O Windows não deu a permissão de administrador",
            Some(0) => "Pronto",
            Some(2) => "Instalado. Reinicie o PC para terminar",
            Some(259) => "Ainda rodando depois de 10 minutos; confira no Windows Update",
            _ => "Não deu certo; veja o registro de ações",
        };
        app.toast.info(&tr(msg));
        if name == "policy" {
            app.su.policy = winupd::policy_on();
        } else if code.is_some() {
            if app.su.running {
                app.su.refresh_after_run = true;
            } else {
                start(app, false, false);
            }
        }
        app.invalidate();
    }
    if let Some((ai, tested_key, res)) = TEST_KEY.lock().unwrap_or_else(|e| e.into_inner()).take() {
        app.su.testing_ai = None;
        if key_mut(&mut app.cfg, ai).trim() == tested_key.trim() {
            match res {
                Ok(()) => app.toast.info(&tr("Chave válida ({})").replace("{}", ai.name())),
                Err(e) => app.toast.info(&why(ai.name(), &e)),
            }
        }
        app.invalidate();
    }
    let (wg_status, wg_done) = {
        let mut p = WINGET_PIPE.lock().unwrap_or_else(|e| e.into_inner());
        (p.status.take(), p.done.take())
    };
    if let Some(wdone) = wg_done {
        app.su.winget_op = None;
        match wdone {
            WingetDone::Upgrade { ok, fail, last_err } => {
                app.su.app_sel.clear();
                app.toast.info(&upgrade_toast_msg(ok, fail, &last_err));
                if app.su.running {
                    app.su.refresh_after_run = true;
                } else {
                    start(app, false, false);
                }
            }
            WingetDone::Pin { id, pinned, ok, err } => {
                if ok {
                    apply_pin_result(&mut app.su.st.apps, &mut app.su.app_sel, &id, pinned);
                    safeupd::save(&app.su.st);
                    if app.su.running {
                        app.su.refresh_after_run = true;
                    }
                    app.toast.info(&tr(if pinned { "Versão fixada" } else { "Versão desafixada" }));
                } else {
                    app.toast.info(&tr("Não foi possível alterar a fixação ({}).").replace("{}", &err));
                }
            }
        }
        app.invalidate();
    } else if let Some(status) = wg_status {
        if app.su.winget_op.is_some() {
            app.su.winget_op = Some(status);
            app.invalidate();
        }
    }
    if safeupd::due(&app.su.st, app.cfg.safe_every, app.cfg.safe_wait, safeupd::now()) {
        start(app, false, false);
    }
}

fn local_tz_offset_min() -> i64 {
    crate::sys::copylist::now() - safeupd::now() as i64 / 60
}

fn when_with_offset(t: u64, off: i64) -> String {
    let (y, m, d, h, mi) = crate::sys::copylist::civil(t as i64 / 60 + off);
    if crate::i18n::is_english() {
        format!("{y}-{m:02}-{d:02} {h:02}:{mi:02}")
    } else {
        format!("{d:02}/{m:02}/{y} {h:02}:{mi:02}")
    }
}

/// Data e hora locais de um horário Unix.
fn when(t: u64) -> String {
    when_with_offset(t, local_tz_offset_min())
}

fn wrap_h_raw(s: &str, size: f32, w: f32) -> f32 {
    measure_raw_box(s, size, Weight::Regular, Some(w.max(40.0))).1.ceil()
}

/// Texto traduzido quebrado em linhas; devolve a altura usada.
fn para(ui: &Ui, x: f32, y: f32, w: f32, s: &str, size: f32, c: Color) -> f32 {
    let t = tr(s);
    let h = wrap_h_raw(&t, size, w);
    ui.c.text_wrap_raw(rect(x, y, w, h + 2.0), &t, size, c, Weight::Regular);
    h
}

/// Texto cru quebrado em linhas; devolve a altura usada.
fn para_raw(ui: &Ui, x: f32, y: f32, w: f32, s: &str, size: f32, c: Color) -> f32 {
    let h = wrap_h_raw(s, size, w);
    ui.c.text_wrap_raw(rect(x, y, w, h + 2.0), s, size, c, Weight::Regular);
    h
}

/// Só página da web: `open_url` é o ShellExecute, que também abre arquivo e programa, e os links vêm
/// da IA (que lê páginas de qualquer um) e do site da NVIDIA.
fn web(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

fn host(url: &str) -> &str {
    let s = url.split("://").nth(1).unwrap_or(url);
    s.split('/').next().unwrap_or(s).trim_start_matches("www.")
}

/// O motivo da falha de uma IA ("chave", "limite"...), na língua da tela.
pub(crate) fn why(ai: &str, e: &str) -> String {
    let s = match e {
        "chave" => "a chave do {} foi recusada",
        "limite" => "o {} atingiu o limite de uso",
        "saldo" => "acabou o saldo da conta do {}",
        "rede" => "sem resposta da internet",
        "modelo" => "o modelo do {} não está disponível",
        _ if e.starts_with("http") => "o servidor do {} está ocupado ou fora do ar",
        _ => "a resposta veio num formato inesperado",
    };
    tr(s).replace("{}", ai)
}

/// `e` é "IA:motivo@horário"; os estados de antes do DeepSeek não têm a IA.
fn error_text(e: &str) -> String {
    let e = e.split('@').next().unwrap_or("");
    let (ai, e) = e.split_once(':').unwrap_or(("Gemini", e));
    tr("A pesquisa falhou ({}). Tenta de novo em uma hora.").replace("{}", &why(ai, e))
}

fn key_mut(cfg: &mut crate::config::Config, ai: Ai) -> &mut String {
    match ai {
        Ai::Gemini => &mut cfg.safe_key,
        Ai::DeepSeek => &mut cfg.safe_ds_key,
        Ai::Claude => &mut cfg.safe_claude_key,
        Ai::ChatGpt => &mut cfg.safe_gpt_key,
    }
}

/// Uma novidade: espera, problemas oficiais e veredito multi-IA com badges e fontes.
fn watch(ui: &mut Ui, wait: u32, has_keys: bool, running: bool, x: f32, y0: f32, w: f32, wt: &Watch, company: &str, key: &str) -> (f32, bool) {
    let mut y = y0;
    let mut search_now = false;
    ui.c.line(x, y, x + w, y, LINE, 1.0);
    y += 12.0;

    let show_search_now = wt.verdict.is_none() && (wt.judged == 0 || has_keys);
    if wt.judged == 0 || show_search_now {
        let btn_w = if show_search_now {
            (measure("Pesquisar agora", 13.5, Weight::Regular, None).0 + 28.0).clamp(138.0, 176.0)
        } else {
            0.0
        };
        let msg = if wt.judged == 0 {
            tr("Visto em {a}. Veredito depois de {b}, quando já houver relatos.")
                .replace("{a}", &when(wt.seen))
                .replace("{b}", &when(safeupd::verdict_at(wt, wait)))
        } else {
            tr("Veredito ainda não pesquisado com IA.").into_owned()
        };
        let tw = (w - btn_w - if show_search_now { 12.0 } else { 0.0 }).max(120.0);
        let mh = para_raw(ui, x, y + 6.0, tw, &msg, 12.5, TEXT2);
        if show_search_now {
            if ui.button_ex(&format!("su-now-{key}"), rect(x + w - btn_w, y, btn_w, 32.0), "Pesquisar agora", false, !running) {
                search_now = true;
                ui.s.needs_redraw = true;
            }
        }
        y += (mh + 10.0).max(38.0);
    }

    if wt.judged == 0 && !wt.error.is_empty() {
        let err = error_text(&wt.error);
        let bh = Ui::banner_h(w, "", &err);
        ui.banner(rect(x, y, w, bh), "", &err, WARN);
        y += bh + 10.0;
    }

    let title = tr("Problemas que a {} admite").replace("{}", company);
    ui.c.text_raw(rect(x, y, w, 19.0), &title, 12.0, MUTED, Align::Left, Weight::Semibold);
    y += 22.0;
    if wt.official.is_empty() {
        y += para(ui, x, y, w, "Nenhum listado.", 12.5, TEXT2) + 8.0;
    } else {
        for o in &wt.official {
            y += para_raw(ui, x + 10.0, y, (w - 10.0).max(80.0), &format!("• {o}"), 12.5, TEXT2) + 5.0;
        }
        y += 4.0;
    }

    let Some(v) = &wt.verdict else {
        if wt.judged != 0 {
            y += para(ui, x, y, w, "Sem chave de IA, o veredito usa só as fontes oficiais acima.", 12.5, MUTED) + 6.0;
        }
        return (y - y0, search_now);
    };

    // Cartão de veredito multi-IA (mede a altura exata antes de pintar o fundo).
    let has_high = v.bugs.iter().any(|b| b.sev == Sev::High);
    let (label, col) = if v.recommend {
        ("Recomendado instalar", OK)
    } else if has_high {
        ("Melhor esperar", REC)
    } else {
        ("Melhor esperar", WARN)
    };

    let ix = x + 14.0;
    let iw = (w - 28.0).max(120.0);
    let mut vh = 14.0 + 28.0; // topo + linha badge/%

    let views_lines: Vec<(Color, String)> = if v.views.len() > 1 {
        v.views
            .iter()
            .map(|vw| {
                let vc = if !vw.error.is_empty() { REC } else if vw.recommend { OK } else { WARN };
                let s = if !vw.error.is_empty() {
                    tr("{a}: falhou ({b})").replace("{b}", &why(vw.ai.name(), &vw.error))
                } else if vw.recommend {
                    tr("{a}: recomenda instalar, {b}% sem problemas").replace("{b}", &vw.ok_pct.to_string())
                } else {
                    tr("{a}: melhor esperar, {b}% sem problemas").replace("{b}", &vw.ok_pct.to_string())
                };
                (vc, s.replace("{a}", vw.ai.name()))
            })
            .collect()
    } else {
        Vec::new()
    };
    if !views_lines.is_empty() {
        vh += 6.0;
        for (_, s) in &views_lines {
            vh += wrap_h_raw(s, 12.5, (iw - 16.0).max(80.0)).max(17.0) + 4.0;
        }
        vh += 4.0;
    }

    let mut bug_rows: Vec<(&str, Color, f32, &str, f32)> = Vec::new();
    if v.bugs.is_empty() {
        vh += 24.0;
    } else {
        vh += 6.0;
        for b in &v.bugs {
            let (s, c) = match b.sev {
                Sev::High => ("Grave", REC),
                Sev::Medium => ("Médio", WARN),
                Sev::Low => ("Baixo", MUTED),
            };
            let bw = (measure(s, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
            let bh = wrap_h_raw(&b.text, 12.5, (iw - bw - 10.0).max(80.0)).max(20.0);
            bug_rows.push((s, c, bw, &b.text, bh));
            vh += bh + 6.0;
        }
    }

    let mut src_rows_h = 0.0f32;
    if !v.sources.is_empty() {
        let mut sx = 62.0f32;
        let mut lines = 1usize;
        for s in &v.sources {
            let tw = (measure_raw(host(s), 11.5, Weight::Semibold) + 18.0).max(40.0);
            if sx > 62.0 && sx + tw > iw {
                sx = 62.0;
                lines += 1;
            }
            sx += tw + 6.0;
        }
        src_rows_h = lines as f32 * 26.0 + 4.0;
        vh += src_rows_h + 4.0;
    }
    vh += 10.0;

    let vcard = rect(x, y, w, vh);
    ui.c.round(vcard, 10.0, col.alpha(0.06));
    ui.c.round_line(vcard, 10.0, col.alpha(0.36), 1.0);

    let mut vy = vcard.y + 12.0;
    let bw = ui.badge_dot(ix, vy, 22.0, label, col);
    let pct = tr("{}% sem problemas (estimativa)").replace("{}", &v.ok_pct.to_string());
    ui.c.text_fit_raw(rect(ix + bw + 10.0, vy, (iw - bw - 10.0).max(80.0), 22.0), &pct, 13.5, col, Align::Right, Weight::Semibold);
    vy += 30.0;

    if !views_lines.is_empty() {
        for (vc, s) in &views_lines {
            ui.c.circle(ix + 4.0, vy + 8.0, 3.5, *vc);
            let h = para_raw(ui, ix + 15.0, vy, (iw - 15.0).max(80.0), s, 12.5, TEXT2);
            vy += h.max(17.0) + 4.0;
        }
        vy += 4.0;
    }

    if bug_rows.is_empty() {
        ui.c.text_fit(rect(ix, vy, iw, 20.0), "Nenhum problema relatado nos fóruns.", 12.5, OK, Align::Left, Weight::Regular);
        vy += 24.0;
    } else {
        vy += 4.0;
        for (s, c, bw, text, bh) in bug_rows {
            ui.badge(ix, vy, 20.0, s, c);
            ui.c.text_wrap_raw(rect(ix + bw + 10.0, vy + 1.0, (iw - bw - 10.0).max(80.0), bh + 2.0), text, 12.5, TEXT2, Weight::Regular);
            vy += bh + 6.0;
        }
    }

    if !v.sources.is_empty() {
        vy += 4.0;
        ui.c.text(rect(ix, vy, 58.0, 22.0), "Fontes:", 12.0, MUTED, Align::Left, Weight::Regular);
        let mut sx = ix + 62.0;
        let mut sy = vy;
        for (i, s) in v.sources.iter().enumerate() {
            let name = host(s);
            let tw = (measure_raw(name, 11.5, Weight::Semibold) + 18.0).max(40.0);
            if sx > ix + 62.0 && sx + tw > ix + iw {
                sx = ix + 62.0;
                sy += 26.0;
            }
            let sr = rect(sx, sy, tw.min(iw - 62.0), 22.0);
            let hov = ui.is_hover(sr);
            ui.c.round(sr, 6.0, if hov { CARD2 } else { BG });
            ui.c.round_line(sr, 6.0, if hov { ACCENT.alpha(0.6) } else { BORDER }, 1.0);
            ui.c.text_fit_raw(sr.inset_xy(6.0, 0.0), name, 11.5, if hov { TEXT } else { ACCENT }, Align::Center, Weight::Semibold);
            ui.tip(sr, s);
            if ui.hit(&format!("su-src-{key}-{i}"), sr) && web(s) {
                crate::report::open_url(s);
            }
            sx += tw + 6.0;
        }
        let _ = src_rows_h;
    }

    y = vcard.bottom() + 4.0;
    (y - y0, search_now)
}

fn card_title(ui: &Ui, x: f32, y: f32, w: f32, s: &str) {
    ui.c.text_fit(rect(x, y, w, 24.0), s, 15.5, TEXT, Align::Left, Weight::Semibold);
}

/// Botão que abre um link com quebra automática de linha.
fn place_link(ui: &mut Ui, key: &str, x0: f32, w: f32, bx: &mut f32, by: &mut f32, label: &str, url: &str) {
    let bw = (measure(&tr(label), 13.5, Weight::Regular, None).0 + 26.0).clamp(84.0, w);
    if *bx > x0 && *bx + bw > x0 + w {
        *bx = x0;
        *by += 38.0;
    }
    if ui.button_ex(key, rect(*bx, *by, bw, 32.0), label, false, web(url)) {
        crate::report::open_url(url);
    }
    *bx += bw + 8.0;
}

fn fmt_bytes(b: u64) -> String {
    if b == 0 {
        return String::new();
    }
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * MB;
    if (b as f64) >= GB {
        format!("{:.2} GB", b as f64 / GB)
    } else if (b as f64) >= MB {
        format!("{:.1} MB", b as f64 / MB)
    } else {
        format!("{} KB", (b / 1024).max(1))
    }
}

fn nvidia(ui: &mut Ui, app: &mut App, x: f32, y0: f32, w: f32) -> f32 {
    let mut search_now = false;
    let wait = app.cfg.safe_wait;
    let has_keys = safeupd::has_keys(&app.cfg);
    let running = app.su.running;
    let used = {
        let st = &app.su.st;
        let mut y = y0;

        let (st_lbl, st_col) = if st.installed.is_empty() {
            if st.checked == 0 {
                ("Ainda não conferido", MUTED)
            } else if !st.alt_gpu_name.is_empty() {
                ("Driver local", OK)
            } else {
                ("Sem placa NVIDIA", MUTED)
            }
        } else if st.nv_error {
            ("Erro na consulta", WARN)
        } else if st.nv.is_none() && st.driver.is_some() {
            ("Você já está no driver mais novo", OK)
        } else if st.nv.is_some() {
            ("Nova versão disponível", ACCENT)
        } else {
            ("Conferido", MUTED)
        };
        let bw = (measure(st_lbl, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
        let title = if st.installed.is_empty() && !st.alt_gpu_name.is_empty() {
            "Driver de vídeo"
        } else {
            "Driver NVIDIA"
        };
        card_title(ui, x, y, (w - bw - 12.0).max(120.0), title);
        ui.badge(x + w - bw, y + 1.0, 22.0, st_lbl, st_col);
        y += 32.0;

        if st.installed.is_empty() {
            if st.checked != 0 && !st.alt_gpu_name.is_empty() {
                let kw = ((w - 10.0) / 2.0).floor();
                let alt_sub = tr("Sem placa NVIDIA ativa");
                ui.kpi_card(
                    rect(x, y, kw, 76.0),
                    "Placa detectada",
                    &st.alt_gpu_name,
                    &alt_sub,
                    MUTED,
                );
                let drv = if st.alt_gpu_driver.is_empty() { "—" } else { st.alt_gpu_driver.as_str() };
                ui.kpi_card(
                    rect(x + kw + 10.0, y, w - kw - 10.0, 76.0),
                    "Driver instalado",
                    drv,
                    "",
                    OK,
                );
                y += 86.0;
                let url = safeupd::alt_gpu_url(&st.alt_gpu_name);
                if web(url) {
                    let mut bx = x;
                    let mut by = y;
                    place_link(ui, "su-alt-gpu-get", x, w, &mut bx, &mut by, "Site de drivers", url);
                    y = by + 36.0;
                }
                y - y0
            } else {
                let s = if st.checked == 0 { "Ainda não conferido." } else { "Nenhuma placa NVIDIA neste PC." };
                y + para(ui, x, y, w, s, 13.0, MUTED) - y0
            }
        } else {
            // KPIs: Instalado x Mais novo.
            let up_to_date = st.nv.is_none() && st.driver.is_some();
            let newest_ver = st.driver.as_ref().map_or("—", |d| d.version.as_str());
            let newest_date = st.driver.as_ref().map_or("", |d| d.date.as_str());
            let kw = ((w - 10.0) / 2.0).floor();
            let inst_sub = tr(if up_to_date { "Atualizado" } else { "Versão atual neste PC" });
            ui.kpi_card(
                rect(x, y, kw, 76.0),
                "Instalado",
                &st.installed,
                &inst_sub,
                if up_to_date { OK } else { MUTED },
            );
            ui.kpi_card(
                rect(x + kw + 10.0, y, w - kw - 10.0, 76.0),
                "Mais novo",
                newest_ver,
                newest_date,
                if st.nv.is_some() { ACCENT } else { OK },
            );
            y += 86.0;

            if st.nv_error {
                let msg = "Não consegui consultar o site da NVIDIA. Tento de novo na próxima conferência.";
                let bh = Ui::banner_h(w, "", msg);
                ui.banner(rect(x, y, w, bh), "", msg, WARN);
                y += bh + 10.0;
            }

            let d_url = st.driver.as_ref().map_or("", |d| d.url.as_str());
            let d_notes = st.driver.as_ref().map_or("", |d| d.notes.as_str());
            let version = st.nv.as_ref().map_or(st.installed.as_str(), |w| w.name.as_str());
            let mut bx = x;
            let mut by = y;
            place_link(ui, "su-nv-get", x, w, &mut bx, &mut by, "Baixar", d_url);
            place_link(ui, "su-nv-notes", x, w, &mut bx, &mut by, "Notas da versão", d_notes);
            place_link(ui, "su-nv-reddit", x, w, &mut bx, &mut by, "Discussão no Reddit", &safeupd::reddit_nv(version));
            y = by + 42.0;

            if let Some(wt) = &st.nv {
                let (wh, sn) = watch(ui, wait, has_keys, running, x, y, w, wt, "NVIDIA", "nv");
                y += wh;
                search_now |= sn;
            }
            y - y0
        }
    };
    if search_now {
        start(app, true, true);
    }
    used
}

fn windows(ui: &mut Ui, app: &mut App, x: f32, y0: f32, w: f32) -> f32 {
    let mut search_now = false;
    let mut elev_op: Option<(&'static str, String)> = None;
    let wait = app.cfg.safe_wait;
    let has_keys = safeupd::has_keys(&app.cfg);
    let running = app.su.running;

    let used = {
        let st = &app.su.st;
        let sel = &mut app.su.sel;
        let show_defs = &mut app.su.show_defs;
        let op_active = app.su.op;
        let mut y = y0;

        let (st_lbl, st_col) = if !st.win_error.is_empty() {
            (tr("Erro na consulta").into_owned(), WARN)
        } else if st.updates.is_empty() {
            if st.checked == 0 {
                (tr("Ainda não conferido").into_owned(), MUTED)
            } else {
                (tr("Nenhuma atualização pendente").into_owned(), OK)
            }
        } else if st.updates.len() == 1 {
            (tr("1 pendente").into_owned(), ACCENT)
        } else {
            (tr(&format!("{} pendentes", st.updates.len())).into_owned(), ACCENT)
        };
        let bw = (measure_raw(&st_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
        card_title(ui, x, y, (w - bw - 12.0).max(120.0), "Windows Update");
        ui.badge_raw(x + w - bw, y + 1.0, 22.0, &st_lbl, st_col);
        y += 32.0;

        if !st.win_error.is_empty() {
            let s = format!("Não consegui consultar o Windows Update ({}).", st.win_error);
            let bh = Ui::banner_h(w, "", &s);
            ui.banner(rect(x, y, w, bh), "", &s, WARN);
            y += bh + 10.0;
        } else if st.updates.is_empty() {
            let s = if st.checked == 0 { "Ainda não conferido." } else { "Nenhuma atualização pendente no Windows Update." };
            y += para(ui, x, y, w, s, 13.0, if st.checked == 0 { TEXT2 } else { OK }) + 8.0;
        }

        if !st.updates.is_empty() {
            let main_count = st.updates.iter().filter(|u| !u.definition).count();
            let total_count = st.updates.len();
            let p1 = tr("Principais ({})").replace("{}", &main_count.to_string());
            let p2 = tr("Todas ({})").replace("{}", &total_count.to_string());
            let p1_w = Ui::pill_chip_raw_w(&p1);
            let p2_w = Ui::pill_chip_raw_w(&p2);
            if ui.pill_chip_raw("su-wf-main", rect(x, y, p1_w, 26.0), &p1, !*show_defs, ACCENT) {
                *show_defs = false;
                prune_update_selection(sel, &st.updates, false);
                ui.s.needs_redraw = true;
            }
            if ui.pill_chip_raw("su-wf-all", rect(x + p1_w + 6.0, y, p2_w, 26.0), &p2, *show_defs, ACCENT) {
                *show_defs = true;
                ui.s.needs_redraw = true;
            }
            let visible_ids: Vec<&str> = st.updates.iter().filter(|u| *show_defs || !u.definition).map(|u| u.id.as_str()).collect();
            let mut filter_h = 34.0f32;
            if !visible_ids.is_empty() {
                let all_marked = visible_ids.iter().all(|id| sel.iter().any(|s| s == id));
                let mark_lbl = if all_marked { "Desmarcar" } else { "Marcar todas" };
                let mw = (measure(mark_lbl, 12.0, Weight::Regular, None).0 + 20.0).clamp(88.0, 150.0);
                let fits_same_row = p1_w + 6.0 + p2_w + 8.0 + mw <= w;
                let (mx, my) = if fits_same_row {
                    (x + w - mw, y - 1.0)
                } else {
                    filter_h = 68.0;
                    (x, y + 33.0)
                };
                if ui.button_ex("su-w-all", rect(mx, my, mw, 28.0), mark_lbl, false, true) {
                    toggle_select_all(sel, &visible_ids);
                    ui.s.needs_redraw = true;
                }
            }
            y += filter_h;
        }

        let mut shown = 0usize;
        // Lista pendente: `.check` preservado apenas para seleção em lote.
        for (i, u) in st.updates.iter().enumerate() {
            if !*show_defs && u.definition {
                continue;
            }
            shown += 1;
            let row = rect(x, y, w, 48.0);
            let mut on = sel.contains(&u.id);
            if on {
                ui.c.round(row, 8.0, CARD2);
                ui.c.round_line(row, 8.0, ACCENT.alpha(0.38), 1.0);
            } else if ui.is_hover(row) {
                ui.c.round(row, 8.0, CARD2);
                ui.c.round_line(row, 8.0, BORDER2.alpha(0.6), 1.0);
            } else {
                ui.c.round(row, 8.0, BG.alpha(0.5));
                ui.c.round_line(row, 8.0, BORDER.alpha(0.6), 1.0);
            }
            let chk_r = rect(x + 8.0, y + 4.0, 26.0, 40.0);
            if ui.check(&format!("su-u{i}"), chk_r, "", &mut on) {
                sel.retain(|s| s != &u.id);
                if on {
                    sel.push(u.id.clone());
                }
                ui.s.needs_redraw = true;
            }
            ui.tip(chk_r, &u.title);

            let mut bx_right = row.right() - 10.0;
            let mut placed_w = 8.0f32;
            for (flag, lbl, col) in [
                (u.hidden, "Bloqueada", WARN),
                (u.reboot_hint, "Pede reinício", WARN),
                (u.is_driver, "Driver", ACCENT),
                (u.is_optional, "Opcional", MUTED),
            ] {
                if !flag {
                    continue;
                }
                let bw = (measure(lbl, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
                if bx_right - bw >= x + 160.0 {
                    bx_right -= bw;
                    ui.badge(bx_right, y + 14.0, 20.0, lbl, col);
                    bx_right -= 6.0;
                    placed_w += bw + 6.0;
                }
            }

            let tx = x + 38.0;
            let tw = (w - 38.0 - placed_w).max(80.0);
            ui.c.text_raw(rect(tx, y + 5.0, tw, 20.0), &u.title, 13.5, if u.hidden { MUTED } else { TEXT }, Align::Left, Weight::Regular);
            let meta = format_win_meta(u);
            ui.c.text_raw(rect(tx, y + 25.0, tw, 17.0), &meta, 11.5, MUTED, Align::Left, Weight::Regular);
            ui.tip(rect(tx, y, tw, 48.0), &u.title);
            y += 53.0;
        }
        if !st.updates.is_empty() && shown == 0 {
            let msg = tr("Apenas definições do Defender pendentes ({}).").replace("{}", &st.updates.len().to_string());
            y += para_raw(ui, x, y, w, &msg, 12.5, MUTED) + 6.0;
        } else if shown > 0 {
            y += 4.0;
        }

        let any = op_active.is_none()
            && st.updates.iter().any(|u| (*show_defs || !u.definition) && sel.iter().any(|s| s == &u.id));
        let mut bx = x;
        let mut by = y;
        for (k, label, op, tone_ok) in [
            ("su-hide", "Bloquear", "hide", false),
            ("su-show", "Desbloquear", "show", false),
            ("su-inst", "Instalar", "install", true),
        ] {
            let bw = (measure(label, 13.5, Weight::Semibold, None).0 + 26.0).clamp(88.0, w);
            if bx > x && bx + bw > x + w {
                bx = x;
                by += 38.0;
            }
            let br = rect(bx, by, bw, 32.0);
            let hit = if tone_ok {
                ui.button_tone(k, br, label, OK, any)
            } else {
                ui.button_ex(k, br, label, false, any)
            };
            if hit {
                let ids = selected_update_csv(&st.updates, sel, *show_defs);
                if !ids.is_empty() {
                    elev_op = Some((op, format!("{op}:{ids}")));
                    ui.s.needs_redraw = true;
                }
            }
            bx += bw + 8.0;
        }
        place_link(ui, "su-win-reddit", x, w, &mut bx, &mut by, "Discussão no Reddit", &safeupd::reddit_win());
        y = by + 40.0;

        // Banner UAC quando há ação elevada em andamento; nota discreta em repouso.
        let note = match op_active {
            Some("install") => "Baixando e instalando... o Windows pede a permissão de administrador (UAC).",
            Some(_) => "Aguardando a permissão de administrador (UAC)...",
            None => "Bloquear esconde a atualização no Windows Update até você desbloquear. Cada ação pede a permissão de administrador.",
        };
        if op_active.is_some() {
            let bh = Ui::banner_h(w, "UAC / Administrador", note);
            ui.banner(rect(x, y, w, bh), "UAC / Administrador", note, WARN);
            y += bh + 12.0;
        } else {
            y += para(ui, x, y, w, note, 12.0, MUTED) + 10.0;
        }

        if let Some(wt) = &st.win {
            let (wh, sn) = watch(ui, wait, has_keys, running, x, y, w, wt, "Microsoft", "win");
            y += wh;
            search_now |= sn;
        }
        y - y0
    };
    if let Some((op, arg)) = elev_op {
        elevated(app, op, arg);
    }
    if search_now {
        start(app, true, true);
    }
    used
}

fn programs(ui: &mut Ui, app: &mut App, x: f32, y0: f32, w: f32) -> f32 {
    let mut do_upgrade: Option<Vec<(String, String, String)>> = None;
    let mut do_pin: Option<(String, String, bool)> = None;

    let used = {
        let st = &app.su.st;
        let app_sel = &mut app.su.app_sel;
        let winget_op = app.su.winget_op.as_deref();
        let mut y = y0;

        let (st_lbl, st_col) = if !st.apps_error.is_empty() {
            (tr("Erro na consulta").into_owned(), WARN)
        } else if st.checked == 0 {
            (tr("Ainda não conferido").into_owned(), MUTED)
        } else if st.apps.is_empty() {
            (tr("Em dia").into_owned(), OK)
        } else if st.apps.len() == 1 {
            (tr("1 atualização").into_owned(), ACCENT)
        } else {
            (tr("{} atualizações").replace("{}", &st.apps.len().to_string()), ACCENT)
        };
        let bw = (measure_raw(&st_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
        card_title(ui, x, y, (w - bw - 12.0).max(120.0), "Programas instalados (Winget)");
        ui.badge_raw(x + w - bw, y + 1.0, 22.0, &st_lbl, st_col);
        y += 32.0;

        if !st.apps_error.is_empty() {
            let err_msg = winget_error_msg(&st.apps_error);
            let bh = Ui::banner_h(w, "", &err_msg);
            ui.banner(rect(x, y, w, bh), "", &err_msg, WARN);
            y += bh + 10.0;
        } else if st.apps.is_empty() {
            let s = if st.checked == 0 { "Ainda não conferido." } else { "Todos os programas estão atualizados." };
            y += para(ui, x, y, w, s, 13.0, if st.checked == 0 { TEXT2 } else { OK }) + 4.0;
        }

        if let Some(op_msg) = winget_op {
            let bh = Ui::banner_h(w, "Winget", op_msg);
            ui.banner(rect(x, y, w, bh), "Winget", op_msg, ACCENT);
            y += bh + 10.0;
        }

        if !st.apps.is_empty() {
            let busy = winget_op.is_some();
            for (i, a) in st.apps.iter().enumerate() {
                let row = rect(x, y, w, 50.0);
                let id_ok = safeupd::valid_winget_id(&a.id);
                let mut on = app_sel.contains(&a.id);
                if on {
                    ui.c.round(row, 8.0, CARD2);
                    ui.c.round_line(row, 8.0, ACCENT.alpha(0.38), 1.0);
                } else if ui.is_hover(row) {
                    ui.c.round(row, 8.0, CARD2);
                    ui.c.round_line(row, 8.0, BORDER2.alpha(0.6), 1.0);
                } else {
                    ui.c.round(row, 8.0, BG.alpha(0.5));
                    ui.c.round_line(row, 8.0, BORDER.alpha(0.6), 1.0);
                }
                let chk_r = rect(x + 8.0, y + 5.0, 26.0, 40.0);
                if !a.pinned && id_ok {
                    if ui.check(&format!("su-wg{i}"), chk_r, "", &mut on) {
                        app_sel.retain(|s| s != &a.id);
                        if on {
                            app_sel.push(a.id.clone());
                        }
                        ui.s.needs_redraw = true;
                    }
                    ui.tip(chk_r, &a.id);
                } else {
                    let bx = rect(chk_r.x + 4.0, chk_r.y + 11.0, 18.0, 18.0);
                    ui.c.round(bx, 5.0, SIDE);
                    ui.c.round_line(bx, 5.0, BORDER, 1.0);
                    ui.tip(chk_r, if a.pinned { "Desafixe antes de atualizar" } else { "ID truncado pelo Winget" });
                }

                let pin_lbl = if a.pinned { "Desafixar" } else { "Fixar" };
                let pin_w = (measure(pin_lbl, 12.0, Weight::Regular, None).0 + 20.0).clamp(64.0, 108.0);
                let pin_r = rect(row.right() - pin_w - 8.0, y + 11.0, pin_w, 28.0);
                if ui.button_ex(&format!("su-wg-pin{i}"), pin_r, pin_lbl, false, !busy && id_ok) {
                    do_pin = Some((a.id.clone(), a.name.clone(), !a.pinned));
                    ui.s.needs_redraw = true;
                }

                let mut right_used = pin_w + 16.0;
                if a.pinned {
                    let bw = (measure("Fixado", 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
                    if row.right() - right_used - bw >= x + 180.0 {
                        ui.badge(row.right() - right_used - bw, y + 15.0, 20.0, "Fixado", WARN);
                        right_used += bw + 6.0;
                    }
                }
                if !a.source.is_empty() {
                    let sw = (measure_raw(&a.source, 11.5, Weight::Semibold) + 18.0).max(28.0);
                    if row.right() - right_used - sw >= x + 200.0 {
                        ui.badge_raw(row.right() - right_used - sw, y + 15.0, 20.0, &a.source, MUTED);
                        right_used += sw + 6.0;
                    }
                }

                let tx = x + 38.0;
                let tw = (w - 38.0 - right_used).max(80.0);
                ui.c.text_raw(rect(tx, y + 6.0, tw, 20.0), &a.name, 13.5, if a.pinned { MUTED } else { TEXT }, Align::Left, Weight::Regular);
                let sub = format_app_sub(a);
                ui.c.text_raw(rect(tx, y + 26.0, tw, 17.0), &sub, 11.5, MUTED, Align::Left, Weight::Regular);
                ui.tip(rect(tx, y, tw, 50.0), &sub);
                y += 55.0;
            }
            y += 4.0;

            let toggle_pool: Vec<&str> = st.apps.iter().filter(|a| !a.pinned && safeupd::valid_winget_id(&a.id)).map(|a| a.id.as_str()).collect();
            let all_marked = !toggle_pool.is_empty() && toggle_pool.iter().all(|id| app_sel.iter().any(|s| s == id));
            let mark_lbl = if all_marked { "Desmarcar" } else { "Marcar todos" };
            let mw = (measure(mark_lbl, 13.5, Weight::Regular, None).0 + 24.0).clamp(108.0, 168.0);
            if ui.button_ex("su-wg-all", rect(x, y, mw, 32.0), mark_lbl, false, !busy && !toggle_pool.is_empty()) {
                if all_marked {
                    app_sel.clear();
                } else {
                    *app_sel = toggle_pool.into_iter().map(str::to_string).collect();
                }
                ui.s.needs_redraw = true;
            }
            let upg_w = (measure("Atualizar selecionados", 13.5, Weight::Semibold, None).0 + 26.0).clamp(160.0, (w - mw - 10.0).max(160.0));
            let upg_x = if mw + 8.0 + upg_w <= w { x + mw + 8.0 } else { x };
            let upg_y = if mw + 8.0 + upg_w <= w { y } else { y + 38.0 };
            if ui.button_tone("su-wg-go", rect(upg_x, upg_y, upg_w, 32.0), "Atualizar selecionados", OK, !app_sel.is_empty() && !busy) {
                let targets = upgrade_targets(&st.apps, app_sel);
                if !targets.is_empty() {
                    do_upgrade = Some(targets);
                    ui.s.needs_redraw = true;
                }
            }
            y = upg_y + 36.0;
        }
        y - y0
    };

    if let Some(targets) = do_upgrade {
        start_winget_upgrade(app, targets);
    }
    if let Some((id, name, pin)) = do_pin {
        start_winget_pin(app, id, name, pin);
    }
    used
}

fn draw_ai_card(ui: &mut Ui, app: &mut App, ai: Ai, r: Rect) {
    let (name, badge_lbl, badge_col, saved, get_lbl, page) = match ai {
        Ai::Gemini => ("Gemini", "Grátis · 500+/dia", OK, "Chave do Gemini guardada", "Pegar chave grátis", "https://aistudio.google.com/apikey"),
        Ai::DeepSeek => ("DeepSeek", "Saldo da conta", MUTED, "Chave do DeepSeek guardada", "Pegar chave", "https://platform.deepseek.com/api_keys"),
        Ai::Claude => ("Claude (Haiku)", "Saldo da conta", MUTED, "Chave do Claude guardada", "Pegar chave", "https://console.anthropic.com/settings/keys"),
        Ai::ChatGpt => ("ChatGPT", "Saldo da conta", MUTED, "Chave do ChatGPT guardada", "Pegar chave", "https://platform.openai.com/api-keys"),
    };
    let id = ai.name();
    let mut on = app.cfg.safe_ais & ai.bit() != 0;
    let has = !key_mut(&mut app.cfg, ai).trim().is_empty();

    ui.c.round(r, 10.0, if on { CARD2 } else { BG });
    ui.c.round_line(r, 10.0, if on { ACCENT.alpha(0.38) } else { BORDER }, 1.0);

    // Topo: nome + badge + switch pílula à direita.
    let top_r = rect(r.x + 12.0, r.y + 8.0, r.w - 24.0, 28.0);
    let sw_r = rect(top_r.right() - 40.0, top_r.y, 40.0, 28.0);
    let nw = measure_raw(name, 13.5, Weight::Semibold);
    let bw = (measure(badge_lbl, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
    let max_left = (top_r.w - 48.0).max(80.0);
    if nw + 8.0 + bw <= max_left {
        ui.c.text_raw(rect(top_r.x, top_r.y, nw + 2.0, 28.0), name, 13.5, TEXT, Align::Left, Weight::Semibold);
        ui.badge(top_r.x + nw + 8.0, top_r.y + 4.0, 20.0, badge_lbl, badge_col);
    } else {
        ui.c.text_fit_raw(rect(top_r.x, top_r.y, max_left, 28.0), name, 13.5, TEXT, Align::Left, Weight::Semibold);
    }
    if ui.switch_right(&format!("su-ai-{id}"), sw_r, "", &mut on) {
        app.cfg.safe_ais ^= ai.bit();
        app.cfg.save();
        ui.s.needs_redraw = true;
    }
    ui.tip(sw_r, name);

    // Linha do meio: status da chave + botão Testar.
    let mid_y = r.y + 40.0;
    let b_test_w = (measure("Testar", 12.0, Weight::Regular, None).0 + 18.0).clamp(64.0, 92.0);
    let status_w = (r.w - 24.0 - b_test_w - 8.0).max(60.0);
    let status_txt = if app.su.testing_ai == Some(ai) {
        "● Testando…"
    } else if has {
        "● Chave guardada"
    } else {
        "○ Sem chave"
    };
    let status_col = if app.su.testing_ai == Some(ai) { ACCENT } else if has { OK } else { MUTED };
    ui.c.text_fit(rect(r.x + 12.0, mid_y, status_w, 26.0), status_txt, 11.5, status_col, Align::Left, Weight::Regular);
    if ui.button_ex(&format!("su-key-test-{id}"), rect(r.right() - 12.0 - b_test_w, mid_y, b_test_w, 26.0), "Testar", false, has && app.su.testing_ai.is_none()) {
        let k = key_mut(&mut app.cfg, ai).clone();
        start_test_key(app, ai, k);
        ui.s.needs_redraw = true;
    }

    // Rodapé do cartão da IA: Colar / Apagar / Pegar chave (escala proporcionalmente em larguras estreitas).
    let by = r.y + 72.0;
    let mut b_get_w = (measure(get_lbl, 12.0, Weight::Semibold, None).0 + 18.0).clamp(86.0, 140.0);
    let mut b_del_w = (measure("Apagar", 12.5, Weight::Regular, None).0 + 18.0).clamp(62.0, 86.0);
    let mut b_paste_w = (measure("Colar chave", 12.5, Weight::Regular, None).0 + 18.0).clamp(84.0, 116.0);
    let avail_w = (r.w - 24.0).max(120.0);
    let raw_sum = b_paste_w + b_del_w + b_get_w;
    if raw_sum + 10.0 > avail_w {
        let scale = ((avail_w - 10.0).max(90.0)) / raw_sum;
        b_paste_w = (b_paste_w * scale).floor();
        b_del_w = (b_del_w * scale).floor();
        b_get_w = (avail_w - 10.0 - b_paste_w - b_del_w).max(40.0);
    }
    let btns_w = b_paste_w + b_del_w + b_get_w + 10.0;
    let is_testing_this = app.su.testing_ai == Some(ai);

    let mut bx = r.right() - 12.0 - btns_w;
    if ui.button_ex(&format!("su-key-{id}"), rect(bx, by, b_paste_w, 26.0), "Colar chave", false, !is_testing_this) {
        match crate::capture::clipboard_text(app.hub)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && !s.contains(char::is_whitespace))
        {
            Some(k) => {
                *key_mut(&mut app.cfg, ai) = k;
                app.cfg.safe_ais |= ai.bit();
                app.cfg.save();
                app.toast.info(&tr(saved));
            }
            None => app.toast.info(&tr("Copie a chave antes de colar")),
        }
        ui.s.needs_redraw = true;
    }
    bx += b_paste_w + 5.0;
    if ui.button_ex(&format!("su-key-del-{id}"), rect(bx, by, b_del_w, 26.0), "Apagar", false, has && !is_testing_this) {
        key_mut(&mut app.cfg, ai).clear();
        app.cfg.save();
        ui.s.needs_redraw = true;
    }
    bx += b_del_w + 5.0;
    let gr = rect(bx, by, b_get_w, 26.0);
    let ghov = ui.is_hover(gr);
    ui.c.round(gr, 7.0, if ghov { CARD2 } else { BG });
    ui.c.round_line(gr, 7.0, if ghov { ACCENT.alpha(0.55) } else { BORDER }, 1.0);
    ui.c.text_fit(gr.inset_xy(6.0, 0.0), get_lbl, 11.5, if ghov { TEXT } else { ACCENT }, Align::Center, Weight::Semibold);
    if ui.hit(&format!("su-key-get-{id}"), gr) && web(page) {
        crate::report::open_url(page);
    }
}

fn options(ui: &mut Ui, app: &mut App, x: f32, y0: f32, w: f32) -> f32 {
    let mut y = y0;
    card_title(ui, x, y, w, "Configurações & IAs");
    y += 32.0;

    let every_tr: Vec<String> = EVERY_NAMES.iter().map(|s| tr(s).into_owned()).collect();
    let every_refs: Vec<&str> = every_tr.iter().map(String::as_str).collect();
    let wait_tr: Vec<String> = WAIT_NAMES.iter().map(|s| tr(s).into_owned()).collect();
    let wait_refs: Vec<&str> = wait_tr.iter().map(String::as_str).collect();

    let every_w = Ui::segment_width(&every_refs) + 8.0;
    let wait_w = Ui::segment_width(&wait_refs) + 8.0;

    let mut sel_every = EVERY.iter().position(|&d| d == app.cfg.safe_every).unwrap_or(0);
    let mut sel_wait = WAIT.iter().position(|&h| h == app.cfg.safe_wait).unwrap_or(1);

    if every_w + wait_w + 24.0 <= w {
        ui.label(rect(x, y, every_w, 18.0), "Conferir automaticamente", MUTED);
        if ui.segment("su-every", x + 3.0, y + 22.0, 32.0, &every_refs, &mut sel_every) {
            app.cfg.safe_every = EVERY[sel_every];
            app.cfg.save();
            ui.s.needs_redraw = true;
        }
        let wx = x + every_w + 20.0;
        ui.label(rect(wx, y, (w - every_w - 20.0).max(120.0), 18.0), "Esperar relatos por", MUTED);
        if ui.segment("su-wait", wx + 3.0, y + 22.0, 32.0, &wait_refs, &mut sel_wait) {
            app.cfg.safe_wait = WAIT[sel_wait];
            app.cfg.save();
            ui.s.needs_redraw = true;
        }
        y += 66.0;
    } else {
        ui.label(rect(x, y, w, 18.0), "Conferir automaticamente", MUTED);
        y += 22.0;
        if every_w <= w {
            if ui.segment("su-every", x + 3.0, y + 2.0, 32.0, &every_refs, &mut sel_every) {
                app.cfg.safe_every = EVERY[sel_every];
                app.cfg.save();
                ui.s.needs_redraw = true;
            }
            y += 42.0;
        } else {
            let (mut cx, mut cy) = (x, y);
            for (i, t) in every_refs.iter().enumerate() {
                let cw = Ui::pill_chip_raw_w(t);
                if cx > x && cx + cw > x + w {
                    cx = x;
                    cy += 34.0;
                }
                if ui.pill_chip_raw(&format!("su-ev{i}"), rect(cx, cy, cw, 28.0), t, sel_every == i, ACCENT) {
                    app.cfg.safe_every = EVERY[i];
                    app.cfg.save();
                    ui.s.needs_redraw = true;
                }
                cx += cw + 6.0;
            }
            y = cy + 36.0;
        }

        ui.label(rect(x, y, w, 18.0), "Esperar relatos por", MUTED);
        y += 22.0;
        if ui.segment("su-wait", x + 3.0, y + 2.0, 32.0, &wait_refs, &mut sel_wait) {
            app.cfg.safe_wait = WAIT[sel_wait];
            app.cfg.save();
            ui.s.needs_redraw = true;
        }
        y += 44.0;
    }

    // Grade 2x2 dos cartões de IAs com switches pílula.
    ui.label(rect(x, y, w, 18.0), "Pesquisar relatos com IAs", MUTED);
    y += 24.0;
    let cols = if w < 780.0 { 1 } else { 2 };
    let cw = if cols == 1 { w } else { ((w - 10.0) / 2.0).floor() };
    let ch = 108.0;
    for (idx, ai) in safeupd::ALL.into_iter().enumerate() {
        let col_i = idx % cols;
        let row_i = idx / cols;
        let r = rect(x + col_i as f32 * (cw + 10.0), y + row_i as f32 * (ch + 10.0), cw, ch);
        draw_ai_card(ui, app, ai, r);
    }
    let ai_rows = safeupd::ALL.len().div_ceil(cols);
    y += ai_rows as f32 * (ch + 10.0);

    let (active_n, first_ai) = active_ais_of(&app.cfg);
    let s = match (active_n, first_ai) {
        (0, _) => tr("Sem chave, o veredito usa só as fontes oficiais: os problemas conhecidos da Microsoft e os da NVIDIA nas notas da versão.").into_owned(),
        (1, _) if app.cfg.safe_ais.count_ones() > 1 => tr("Só uma das IAs marcadas tem chave: a pesquisa usa só ela.").into_owned(),
        (1, Some(Ai::Gemini)) => tr("Chave guardada. O Gemini pesquisa os relatos com a busca do Google (megathreads do r/nvidia e do r/Windows11, fórum da NVIDIA, Guru3D e sites de notícias) e dá o veredito. A cota grátis passa de 500 pesquisas por dia.").into_owned(),
        (1, Some(ai)) => tr("Chave guardada. O {} pesquisa os relatos com a busca própria (megathreads do r/nvidia e do r/Windows11, fórum da NVIDIA, Guru3D e sites de notícias) e dá o veredito. Ele não tem cota grátis: cada pesquisa gasta um pouco do saldo da conta.").replace("{}", ai.name()),
        _ => tr("As IAs marcadas pesquisam ao mesmo tempo e o Prisma junta os resultados: os problemas de todas as listas sem repetir, a média da estimativa, e só recomenda instalar se todas recomendarem. Se uma falhar, valem as outras. Só o Gemini é grátis: as outras gastam um pouco do saldo da conta a cada pesquisa.").into_owned(),
    };
    y += para_raw(ui, x, y, w, &s, 12.0, MUTED) + 14.0;

    // Switch pílula da política do Windows Update (com quebra responsiva e sem `.check`).
    let mut on = app.su.policy;
    let pol_title = "Avisar antes de baixar atualizações do Windows e não trocar o driver de vídeo pelo Windows Update";
    let pol_sub = "Usa a política do próprio Windows (pede administrador / UAC) e desfaz ao desmarcar. O serviço do Windows Update continua ligado.";
    let tw = (w - 72.0).max(120.0);
    let th = measure(pol_title, 13.5, Weight::Regular, Some(tw)).1.ceil().max(22.0);
    let sh = measure(pol_sub, 12.0, Weight::Regular, Some(tw)).1.ceil().max(18.0);
    let tile_h = (th + sh + 24.0).max(60.0);
    let tile = rect(x, y, w, tile_h);
    let hov = ui.is_hover(tile);
    ui.c.round(tile, 10.0, if hov { CARD2 } else { BG.alpha(0.65) });
    ui.c.round_line(tile, 10.0, if on { ACCENT.alpha(0.35) } else if hov { BORDER2 } else { BORDER }, 1.0);
    if ui.switch_wrap("su-policy", rect(tile.x + 14.0, tile.y + 10.0, tile.w - 28.0, tile_h - 16.0), pol_title, &mut on) && app.su.op.is_none() {
        elevated(app, "policy", format!("policy:{}", on as u8));
        ui.s.needs_redraw = true;
    }
    ui.c.text_wrap(rect(tile.x + 58.0, tile.y + 14.0 + th, tw, sh + 4.0), pol_sub, 12.0, MUTED, Weight::Regular);
    y += tile_h + 12.0;

    y += para(ui, x, y, w, "A % sem problemas é uma estimativa da IA a partir das reclamações nos fóruns: não existe essa estatística oficial.", 12.0, MUTED);

    if !app.su.st.history.is_empty() {
        y += 14.0;
        ui.c.line(x, y, x + w, y, LINE, 1.0);
        y += 12.0;
        ui.c.text(rect(x, y, w, 20.0), "Histórico de vereditos", 13.0, TEXT, Align::Left, Weight::Semibold);
        y += 26.0;
        let tz_off = local_tz_offset_min();
        for item in &app.su.st.history {
            let (lbl, col) = if item.recommend { ("Recomendado", OK) } else { ("Melhor esperar", WARN) };
            let rr = rect(x, y, w, 48.0);
            ui.c.round(rr, 8.0, BG.alpha(0.5));
            ui.c.round_line(rr, 8.0, BORDER.alpha(0.6), 1.0);

            let pct = format!("{}%", item.ok_pct);
            let pw = (measure_raw(&pct, 11.5, Weight::Semibold) + 18.0).max(28.0);
            let bw = (measure(lbl, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
            ui.badge_raw(rr.right() - pw - 10.0, y + 7.0, 20.0, &pct, col);
            ui.badge(rr.right() - pw - bw - 16.0, y + 7.0, 20.0, lbl, col);

            let head = format!("{} · {}", item.target, when_with_offset(item.judged, tz_off));
            let tw = (w - pw - bw - 36.0).max(80.0);
            ui.c.text_fit_raw(rect(x + 12.0, y + 7.0, tw, 20.0), &head, 12.5, TEXT, Align::Left, Weight::Semibold);
            let summary: Cow<'_, str> = if item.summary.is_empty() {
                tr("Nenhum problema relatado")
            } else {
                Cow::Borrowed(&item.summary)
            };
            ui.c.text_fit_raw(rect(x + 12.0, y + 26.0, (w - 24.0).max(80.0), 17.0), &summary, 11.5, MUTED, Align::Left, Weight::Regular);
            y += 54.0;
        }
    }
    y + 4.0 - y0
}

fn header_badge_for(running: bool, st: &State) -> Option<(&'static str, Color)> {
    if running {
        return Some(("Procurando…", ACCENT));
    }
    if st.checked == 0 {
        return None;
    }
    let nv_up = st.nv.is_none() && (st.driver.is_some() || st.installed.is_empty());
    if nv_up && st.updates.is_empty() && st.apps.is_empty() && !st.nv_error && st.win_error.is_empty() && st.apps_error.is_empty() {
        return Some(("Tudo em dia", OK));
    }
    for wt in [&st.nv, &st.win].into_iter().flatten() {
        if let Some(v) = &wt.verdict {
            if !v.recommend {
                let high = v.bugs.iter().any(|b| b.sev == Sev::High);
                return Some(("Melhor esperar", if high { REC } else { WARN }));
            }
        }
    }
    if [&st.nv, &st.win].into_iter().flatten().any(|wt| wt.judged == 0) {
        return Some(("Aguardando relatos", WARN));
    }
    if [&st.nv, &st.win].into_iter().flatten().any(|wt| wt.verdict.is_some()) {
        return Some(("Veredito pronto", OK));
    }
    None
}

fn header_badge(app: &App) -> Option<(&'static str, Color)> {
    header_badge_for(app.su.running, &app.su.st)
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    load(app);
    header_room(
        ui,
        a,
        "Atualizações seguras",
        "Avisa quando sai driver da NVIDIA ou atualização do Windows e diz se vale instalar, pelos relatos de quem já instalou.",
        214.0,
    );
    if let Some((lbl, col)) = header_badge(app) {
        let title_w = measure("Atualizações seguras", 24.0, Weight::Semibold, None).0;
        let bx = a.x + 28.0 + title_w + 12.0;
        let bw = (measure(lbl, 11.5, Weight::Semibold, None).0 + 28.0).max(38.0);
        if bx + bw <= a.right() - 210.0 {
            ui.badge_dot(bx, 27.0, 22.0, lbl, col);
        }
    }

    // Único CTA `ui.button_prism` da página.
    let label = if app.su.running { "Procurando…" } else { "Conferir agora" };
    if ui.button_prism("su-check", rect(a.right() - 196.0, 24.0, 168.0, 44.0), label, !app.su.running) {
        start(app, false, true);
        ui.s.needs_redraw = true;
    }

    let x = a.x + 28.0;
    let view = rect(x, 90.0, a.w - 56.0, (a.h - 90.0 - 16.0).max(160.0));
    ui.begin_scroll("su-scroll", view, app.su.h);
    let w = view.w - 14.0;
    let mut y = view.y;
    let last = if app.su.st.checked == 0 {
        tr("Nunca conferido").into_owned()
    } else {
        tr("Última conferência: {}").replace("{}", &when(app.su.st.checked))
    };
    ui.c.text_raw(rect(x, y, w, 20.0), &last, 12.5, MUTED, Align::Left, Weight::Regular);
    y += 28.0;

    for part in 0..4 {
        let h = app.su.cards[part].max(160.0);
        let card = rect(x, y, w, h + 36.0);
        ui.card(card);
        let inner = card.inset_xy(18.0, 18.0);
        let used = match part {
            0 => nvidia(ui, app, inner.x, inner.y, inner.w),
            1 => windows(ui, app, inner.x, inner.y, inner.w),
            2 => programs(ui, app, inner.x, inner.y, inner.w),
            _ => options(ui, app, inner.x, inner.y, inner.w),
        };
        if (used - app.su.cards[part]).abs() > 0.5 {
            app.su.cards[part] = used;
            app.invalidate();
        }
        y += used + 36.0 + 14.0;
    }
    ui.end_scroll();

    let total = y - view.y;
    if (total - app.su.h).abs() > 0.5 {
        app.su.h = total;
        app.invalidate();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::safeupd::{Bug, Driver, Verdict};

    fn mk_upd(id: &str, def: bool) -> WinUpd {
        WinUpd {
            id: id.into(),
            title: format!("Title {id}"),
            kb: "KB500".into(),
            category: "Security".into(),
            severity: "Important".into(),
            definition: def,
            max_bytes: 1_500_000,
            ..Default::default()
        }
    }

    fn mk_app(id: &str, pinned: bool, current: &str, available: &str, source: &str) -> AppUpd {
        AppUpd {
            name: format!("App {id}"),
            id: id.into(),
            current: current.into(),
            available: available.into(),
            source: source.into(),
            pinned,
        }
    }

    #[test]
    fn fmt_bytes_web_host_and_error_helpers() {
        assert_eq!(fmt_bytes(0), "");
        assert_eq!(fmt_bytes(1), "1 KB");
        assert_eq!(fmt_bytes(1024), "1 KB");
        assert_eq!(fmt_bytes(1024 * 1024), "1.0 MB");
        assert_eq!(fmt_bytes(2 * 1024 * 1024 * 1024), "2.00 GB");

        assert!(web("https://www.nvidia.com/drivers"));
        assert!(web("http://example.com"));
        assert!(!web("file:///C:/Windows/cmd.exe"));
        assert!(!web("javascript:alert(1)"));
        assert!(!web(""));

        assert_eq!(host("https://www.reddit.com/r/nvidia"), "reddit.com");
        assert_eq!(host("https://learn.microsoft.com/en-us"), "learn.microsoft.com");
        assert_eq!(host("example.org/x"), "example.org");

        assert!(why("Gemini", "chave").contains("Gemini"));
        assert!(why("Claude", "http 503").contains("Claude"));
        assert!(error_text("DeepSeek:saldo@123").contains("DeepSeek"));
        assert!(error_text("rede@123").contains("internet"));
    }

    #[test]
    fn wua_filter_selection_and_meta_formatting() {
        let ups = vec![mk_upd("u-main", false), mk_upd("u-def", true), mk_upd("u-main2", false)];
        let mut sel = vec!["u-main".into(), "u-def".into(), "u-stale".into()];
        prune_update_selection(&mut sel, &ups, false);
        assert_eq!(sel, vec!["u-main"]);

        let vis: Vec<&str> = ups.iter().filter(|u| !u.definition).map(|u| u.id.as_str()).collect();
        assert!(toggle_select_all(&mut sel, &vis));
        assert_eq!(selected_update_csv(&ups, &sel, false), "u-main,u-main2");
        assert!(!toggle_select_all(&mut sel, &vis));
        assert!(sel.is_empty());

        let meta = format_win_meta(&ups[0]);
        assert!(meta.contains("KB500") && meta.contains("Security") && meta.contains("Important") && meta.contains("MB"));
    }

    #[test]
    fn winget_selection_pin_transitions_and_active_ais() {
        let mut apps = vec![
            mk_app("7zip.7zip", false, "24.08", "24.09", "winget"),
            mk_app("Acme.Pinned", true, "1.0", "2.0", "winget"),
            mk_app("Acme.Trunc…", false, "", "3.0", "msstore"),
        ];
        let mut app_sel = vec!["7zip.7zip".into(), "Acme.Pinned".into(), "Acme.Trunc…".into()];
        prune_app_selection(&mut app_sel, &apps);
        assert_eq!(app_sel, vec!["7zip.7zip"]);

        let targets = upgrade_targets(&apps, &app_sel);
        assert_eq!(targets, vec![("7zip.7zip".into(), "App 7zip.7zip".into(), "winget".into())]);

        apply_pin_result(&mut apps, &mut app_sel, "7zip.7zip", true);
        assert!(apps[0].pinned);
        assert!(app_sel.is_empty());

        assert_eq!(format_app_sub(&apps[0]), "7zip.7zip · 24.08 → 24.09");
        assert_eq!(format_app_sub(&apps[2]), "Acme.Trunc… · → 3.0");
        assert!(winget_error_msg("timeout").contains("Winget"));
        assert!(winget_error_msg("winget_missing").contains("Winget"));
        assert!(upgrade_toast_msg(2, 0, "").contains('2'));
        assert!(upgrade_toast_msg(1, 1, "x").contains('1'));
        assert!(upgrade_toast_msg(0, 1, "boom").contains("boom"));

        assert_eq!(active_ais_summary(0b1111, [false; 4]), (0, None));
        assert_eq!(active_ais_summary(Ai::Gemini.bit() | Ai::Claude.bit(), [false, false, true, false]), (1, Some(Ai::Claude)));
        assert_eq!(active_ais_summary(0b1111, [true, true, false, false]), (2, Some(Ai::Gemini)));
    }

    #[test]
    fn header_badge_priority_matrix() {
        let mut st = State::default();
        assert_eq!(header_badge_for(true, &st).map(|x| x.0), Some("Procurando…"));
        assert_eq!(header_badge_for(false, &st), None);

        st.checked = 100;
        st.driver = Some(Driver::default());
        assert_eq!(header_badge_for(false, &st).map(|x| x.0), Some("Tudo em dia"));

        st.nv = Some(Watch { name: "580.00".into(), ..Default::default() });
        assert_eq!(header_badge_for(false, &st).map(|x| x.0), Some("Aguardando relatos"));

        st.nv.as_mut().unwrap().judged = 200;
        st.nv.as_mut().unwrap().verdict = Some(Verdict { recommend: true, ..Default::default() });
        assert_eq!(header_badge_for(false, &st).map(|x| x.0), Some("Veredito pronto"));

        st.nv.as_mut().unwrap().verdict = Some(Verdict {
            recommend: false,
            bugs: vec![Bug { text: "BSOD".into(), sev: Sev::High }],
            ..Default::default()
        });
        assert_eq!(header_badge_for(false, &st), Some(("Melhor esperar", REC)));
    }
}

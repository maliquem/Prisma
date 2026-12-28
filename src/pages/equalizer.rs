//! Aba Equalizador da página Som: perfil de cada aparelho de saída, curva Direct2D em cache com
//! até 24 bandas e 10 tipos RBJ/1ª ordem, pré-amplificação com Auto-Preamp analítico, efeitos de
//! estúdio (Loudness ISO-226, Crossfeed binaural, Bass Management 5.1/7.1), canais com teste de
//! ruído rosa, leitura CTA-861 EDID e o motor (APO).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use prisma_eq::{Filter, Group, Kind, Profile};

use super::*;
use crate::i18n::tr;
use crate::sys::{audio, eq, eqapo};

const MAX_BANDS: usize = 24;
/// Altura do desenho: ±15 dB.
const DB: f64 = 15.0;
const CURVE_STEPS: usize = 160;
const KINDS: [(Kind, &str); 10] = [
    (Kind::Peak, "Pico"),
    (Kind::LowShelf, "Grave (12 dB/oit)"),
    (Kind::HighShelf, "Agudo (12 dB/oit)"),
    (Kind::LowShelf6dB, "Grave (6 dB/oit)"),
    (Kind::HighShelf6dB, "Agudo (6 dB/oit)"),
    (Kind::LowPass, "Passa-baixa"),
    (Kind::HighPass, "Passa-alta"),
    (Kind::Notch, "Entalhe (Notch)"),
    (Kind::BandPass, "Passa-faixa"),
    (Kind::AllPass, "Passa-tudo (fase)"),
];
const GRAPHIC: [usize; 3] = [10, 15, 31];
const BASS_HZ_OPTS: [f64; 4] = [60.0, 80.0, 100.0, 120.0];

/// Cache da curva de 161 pontos (x normalizado 0..=1, dB) + pico analítico.
/// Evita avaliar `sin`/`cos`/`log10` no Direct2D a cada quadro parado.
#[derive(Clone, Debug)]
struct CurveCache {
    gen: u64,
    channel: usize,
    rate_hz: u32,
    points: Vec<(f32, f64)>,
    peak_db: f64,
}

fn eval_curve_cache<'a>(
    cache: &'a mut Option<CurveCache>,
    prof: &Profile,
    gen: u64,
    channel_idx: usize,
    channel_name: &str,
    rate: f64,
) -> &'a CurveCache {
    let rate_hz = rate.round().max(1.0) as u32;
    let valid = match cache.as_ref() {
        Some(c) => c.gen == gen && c.channel == channel_idx && c.rate_hz == rate_hz && c.points.len() == CURVE_STEPS + 1,
        None => false,
    };
    if !valid {
        let mut freqs = Vec::with_capacity(CURVE_STEPS + 1);
        for i in 0..=CURVE_STEPS {
            let t = i as f64 / CURVE_STEPS as f64;
            freqs.push(20.0 * 1000f64.powf(t));
        }
        let dbs = prof.response_curve(channel_name, &freqs, rate);
        let mut points = Vec::with_capacity(CURVE_STEPS + 1);
        let mut peak_db = f64::MIN;
        for (i, db) in dbs.into_iter().enumerate() {
            peak_db = peak_db.max(db);
            points.push((i as f32 / CURVE_STEPS as f32, db));
        }
        // Considera também o pico analítico exato (captura picos estreitos entre pontos da grade).
        let eff_pre = prof.effective_preamp_db(rate);
        let ch_gain = prof.gain_delay_for_rate(channel_name, rate).0 - eff_pre;
        let anal_peak = prof.max_boost_db(rate) + eff_pre + ch_gain.max(0.0);
        if channel_name.is_empty() {
            peak_db = peak_db.max(anal_peak);
        }
        *cache = Some(CurveCache { gen, channel: channel_idx, rate_hz, points, peak_db });
    }
    cache.as_ref().unwrap()
}

#[derive(Default)]
pub struct State {
    /// Aba da página Som: 0 Programas, 1 Equalizador, 2 Atraso, 3 Microfone, 4 Surround.
    pub tab: usize,
    /// Aparelho aberto (id do Windows) e o formato dele, lido de vez em quando.
    pub(crate) dev: String,
    out: Option<(Instant, audio::Output)>,
    /// Perfis do aparelho, o aberto ("" é o plano) e o conteúdo.
    list: Vec<String>,
    pub(crate) name: String,
    pub(crate) prof: Profile,
    /// Geração monotônica do perfil para invalidar o cache da curva Direct2D.
    pub(crate) prof_gen: u64,
    curve: Option<CurveCache>,
    /// Cache da leitura CTA-861 EDID de áudio.
    edid: Option<(Instant, Vec<audio::EdidAudioInfo>)>,
    pub(crate) loaded: Option<String>,
    /// Mudou: grava um pouco depois (o motor troca o som a cada gravação).
    pub(crate) save_at: Option<Instant>,
    graphic: bool,
    sel: usize,
    last_press: Option<Instant>,
    /// Canal desenhado: 0 todos, depois os nomes do aparelho.
    channel: usize,
    /// Dando nome: 0 renomeia, 1 cria vazio, 2 duplica, 3 o importado.
    naming: Option<(u8, String)>,
    imported: Option<Profile>,
    bufs: HashMap<String, String>,
    pub(crate) compare: bool,
    /// Estado do motor: quando leu, registrado no Windows, ligado neste aparelho, precisa atualizar.
    apo: Option<(Instant, bool, bool, bool)>,
    busy: bool,
    pending: String,
    body_h: f32,
}

/// Perfil aberto para exportar: nome e conteúdo.
pub fn current(app: &App) -> Option<(String, Profile)> {
    (!app.eq.name.is_empty()).then(|| (app.eq.name.clone(), app.eq.prof.clone()))
}

/// Arquivo escolhido em Importar: pede o nome do perfil novo.
pub fn imported(app: &mut App, file: &str, p: Profile, skipped: usize) {
    let st = &mut app.eq;
    st.imported = Some(p);
    st.naming = Some((3, eq::clean_name(file)));
    if skipped > 0 {
        app.toast.info(&tr("{} linhas do arquivo ficaram de fora").replace("{}", &skipped.to_string()));
    }
}

/// A cópia de administrador terminou.
pub fn job_done(app: &mut App, ok: bool) {
    app.eq.busy = false;
    app.eq.apo = None;
    app.toast.info(if ok {
        "Pronto: o som do Windows reiniciou com o equalizador"
    } else {
        "O equalizador não mudou (permissão recusada ou erro; veja eq\\instalar.log)"
    });
}

/// Liga o perfil `name` no aparelho `g`, como escolher na página (para os atalhos de aparelho).
pub fn set_profile(app: &mut App, g: &str, name: &str) -> Result<(), String> {
    // Edição da página ainda por gravar: grava antes de ler o perfil de novo.
    let mut st = std::mem::take(&mut app.eq);
    if st.save_at.is_some() {
        flush(&mut st, app);
    }
    app.eq = st;
    let p = eq::load(g, name).ok_or_else(|| format!("perfil não encontrado: {name}"))?;
    app.cfg.eq_devs.retain(|(d, _)| *d != g);
    app.cfg.eq_devs.push((g.to_string(), name.to_string()));
    app.cfg.save();
    app.eq.loaded = None; // a página lê de novo
    eq::set_device(g, Some(&p))
}

fn guid(st: &State) -> String {
    eq::guid_of(&st.dev)
}

/// Lê de novo a lista e o perfil do aparelho escolhido.
fn load(st: &mut State, app_devs: &[(String, String)]) {
    let g = guid(st);
    st.list = eq::profiles(&g);
    st.name = app_devs.iter().find(|(d, _)| *d == g).map(|(_, n)| n.clone()).filter(|n| st.list.contains(n)).unwrap_or_default();
    st.prof = if st.name.is_empty() { Profile::default() } else { eq::load(&g, &st.name).unwrap_or_default() };
    st.prof_gen = st.prof_gen.wrapping_add(1);
    st.curve = None;
    st.graphic = !st.prof.graphic.is_empty();
    st.sel = 0;
    st.save_at = None;
    st.bufs.clear();
    st.loaded = Some(st.dev.clone());
}

/// Troca o perfil do aparelho e avisa o motor.
fn choose(st: &mut State, app: &mut App, name: &str) {
    let g = guid(st);
    app.cfg.eq_devs.retain(|(d, _)| *d != g);
    if !name.is_empty() {
        app.cfg.eq_devs.push((g.clone(), name.to_string()));
    }
    app.cfg.save();
    load(st, &app.cfg.eq_devs);
    st.compare = false;
    if let Err(e) = eq::set_device(&g, (!st.name.is_empty()).then_some(&st.prof)) {
        app.log(&format!("equalizador: {e}"));
    }
    crate::sys::surround::notify_eq_edit(
        &st.dev,
        app.cfg.surround_eq,
        &st.name,
        (!st.name.is_empty()).then_some(&st.prof),
    );
}

fn flush(st: &mut State, app: &mut App) {
    st.save_at = None;
    if st.name.is_empty() {
        return;
    }
    let g = guid(st);
    let mut r = eq::save(&g, &st.name, &st.prof);
    if !st.compare {
        r = r.and(eq::set_device(&g, Some(&st.prof)));
    }
    crate::sys::surround::notify_eq_edit(
        &st.dev,
        app.cfg.surround_eq,
        &st.name,
        (!st.compare).then_some(&st.prof),
    );
    if let Err(e) = r {
        app.log(&format!("equalizador: {e}"));
        app.toast.info("Não consegui gravar o perfil do equalizador");
    } else {
        app.eq_sync.invalidate();
    }
}

/// Campo de número: o texto fica do jeito que se digita e vale quando é um número.
fn num(ui: &mut Ui, bufs: &mut HashMap<String, String>, key: &str, r: Rect, val: &mut f64, lo: f64, hi: f64, dec: usize) -> bool {
    let shown = format!("{:.*}", dec, *val);
    let buf = bufs.entry(key.to_string()).or_insert_with(|| shown.clone());
    if !ui.focused(key) {
        *buf = shown;
    }
    if ui.search(key, r, buf, "") {
        if let Ok(v) = buf.trim().replace(',', ".").parse::<f64>() {
            if v.is_finite() {
                *val = v.clamp(lo, hi);
                return true;
            }
        }
    }
    false
}

fn fx(g: Rect, f: f64) -> f32 {
    g.x + g.w * ((f / 20.0).ln() / 1000f64.ln()) as f32
}
fn freq_at(g: Rect, x: f32) -> f64 {
    (20.0 * 1000f64.powf(((x - g.x) / g.w) as f64)).clamp(20.0, 20_000.0)
}
fn dy(g: Rect, db: f64) -> f32 {
    g.y + g.h * (0.5 - (db / (2.0 * DB)) as f32)
}
fn db_at(g: Rect, y: f32) -> f64 {
    (((0.5 - (y - g.y) / g.h) as f64) * 2.0 * DB).clamp(-DB, DB)
}

fn has_gain(k: Kind) -> bool {
    matches!(k, Kind::Peak | Kind::LowShelf | Kind::HighShelf | Kind::LowShelf6dB | Kind::HighShelf6dB)
}

fn has_q(k: Kind) -> bool {
    !matches!(k, Kind::LowShelf6dB | Kind::HighShelf6dB)
}

/// Grupo de um canal só: onde ficam o ganho e o atraso dele.
fn group_of<'a>(p: &'a mut Profile, ch: &str) -> &'a mut Group {
    let i = match p.groups.iter().position(|g| g.channels.len() == 1 && g.channels[0] == ch) {
        Some(i) => i,
        None => {
            p.groups.push(Group { channels: vec![ch.to_string()], ..Default::default() });
            p.groups.len() - 1
        }
    };
    &mut p.groups[i]
}

fn fmt_db(v: f64) -> String {
    let s = format!("{v:+.1} dB");
    s.replace('.', crate::i18n::comma())
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    let mut st = std::mem::take(&mut app.eq);
    draw_in(ui, app, &mut st, a);
    app.eq = st;
}

fn draw_in(ui: &mut Ui, app: &mut App, st: &mut State, a: Rect) {
    let outputs = audio::devices(false);
    if outputs.is_empty() {
        ui.card(rect(a.x, a.y, a.w, 84.0));
        ui.label(rect(a.x + 16.0, a.y + 32.0, a.w - 32.0, 20.0), "Nenhum aparelho de saída ligado.", MUTED);
        return;
    }
    if !outputs.iter().any(|d| d.id == st.dev) {
        st.dev = crate::sys::surround::active_hdmi_id()
            .filter(|id| outputs.iter().any(|d| d.id.eq_ignore_ascii_case(id)))
            .or_else(|| audio::default_id(false).filter(|id| outputs.iter().any(|d| d.id == *id)))
            .unwrap_or_else(|| outputs[0].id.clone());
    }
    if st.loaded.as_deref() != Some(st.dev.as_str()) {
        if st.save_at.is_some() {
            flush(st, app);
        }
        load(st, &app.cfg.eq_devs);
        st.out = None;
        st.apo = None;
        st.channel = 0;
    }
    let now = Instant::now();
    if st.out.as_ref().is_none_or(|(t, _)| now.duration_since(*t) > Duration::from_secs(3)) {
        st.out = Some((now, audio::output_of(&st.dev).unwrap_or_default()));
    }
    if st.edid.as_ref().is_none_or(|(t, _)| now.duration_since(*t) > Duration::from_secs(12)) {
        st.edid = Some((now, audio::read_display_edid_audio()));
    }
    let g = guid(st);
    if st.apo.is_none_or(|(t, _, _, _)| now.duration_since(t) > Duration::from_secs(3)) && !st.busy {
        st.apo = Some((now, eqapo::registered(), eqapo::active_on(&g), eqapo::needs_refresh()));
    }
    let out = st.out.as_ref().map(|o| o.1.clone()).unwrap_or_default();
    let edid_summary = st.edid.as_ref().and_then(|(_, list)| audio::edid_audio_summary(list, out.channels, &out.spatial));
    let (_, registered, active, needs_refresh) = st.apo.unwrap_or((now, false, false, false));
    let surround_eq_active = crate::sys::surround::is_eq_active_on(&st.dev, app.cfg.surround_eq);
    let rate = if surround_eq_active {
        48_000.0
    } else if out.rate > 0 {
        out.rate as f64
    } else {
        48_000.0
    };
    let names: Vec<&'static str> = if surround_eq_active {
        prisma_eq::channel_names(crate::sys::surround::engine::SURROUND_51_MASK, 6)
            .into_iter()
            .filter(|n| !n.is_empty())
            .collect()
    } else {
        prisma_eq::channel_names(out.mask, out.channels.max(2) as usize)
            .into_iter()
            .filter(|n| !n.is_empty())
            .collect()
    };
    let spatial = !out.spatial.is_empty() && !surround_eq_active;
    let warn_state = spatial || (!surround_eq_active && registered && needs_refresh);
    let editable = !st.name.is_empty();

    let prev_scroll = ui.scroll_y_of("eq-scroll");
    let mut wheel_used = false;
    let scroll_r = rect(a.x, a.y, a.w - 10.0, a.h);
    ui.begin_scroll("eq-scroll", scroll_r, st.body_h);
    let rw = scroll_r.w - 2.0;
    let mut y = a.y;

    // 1) Aparelho de saída + formato + perfil.
    let half = (rw - 48.0) / 2.0;
    let prof_btns: [&str; 5] = ["Duplicar", "Renomear", "Importar…", "Exportar…", "Apagar"];
    let prof_btn_ws: Vec<f32> = prof_btns.iter().map(|s| (measure(s, 13.0, Weight::Regular, None).0 + 18.0).max(60.0)).collect();
    let inline_btns = prof_btn_ws.iter().sum::<f32>() + 4.0 * 6.0 <= half;
    let show_top_edid = names.len() <= 2 && edid_summary.is_some();
    let top_edid_h = if show_top_edid {
        let txt = edid_summary.as_deref().unwrap_or("");
        measure(txt, 11.5, Weight::Regular, Some((rw - 32.0).max(120.0))).1.ceil() + 10.0
    } else {
        0.0
    };
    let top_card_h = (if inline_btns && st.naming.is_none() { 112.0 } else { 104.0 }) + top_edid_h;
    let c = rect(a.x, y, rw, top_card_h);
    ui.card(c);

    ui.c.text_fit(rect(c.x + 16.0, c.y + 10.0, half, 18.0), "Aparelho de saída", 12.5, TEXT2, Align::Left, Weight::Regular);
    let dev_names: Vec<String> = outputs.iter().map(|d| d.name.clone()).collect();
    let mut di = outputs.iter().position(|d| d.id == st.dev).unwrap_or(0);
    let dev_r = rect(c.x + 16.0, c.y + 32.0, half, 36.0);
    let ch = match out.channels {
        1 => tr("mono").into_owned(),
        2 => tr("estéreo").into_owned(),
        6 => "5.1".into(),
        8 => "7.1".into(),
        n => tr("{} canais").replace("{}", &n.to_string()),
    };
    let eq_st_lbl = if surround_eq_active {
        tr("Ativo na ponte Surround DTS (5.1)").into_owned()
    } else if active {
        format!("EQ · {}", tr("Ativo"))
    } else {
        format!("EQ · {}", tr("Desligado"))
    };
    let eq_st_w = ui.badge_dot_raw(c.x + 16.0, c.y + 75.0, 22.0, &eq_st_lbl, if surround_eq_active || active { OK } else { MUTED });
    let fmt = if surround_eq_active {
        "48 kHz · 5.1 DTS".into()
    } else {
        format!("{} kHz · {ch}", (out.rate / 1000).max(1))
    };
    let fmt_w = (measure_raw(&fmt, 11.5, Weight::Semibold) + 18.0).max(28.0);
    if c.x + 16.0 + eq_st_w + 8.0 + fmt_w <= c.x + 16.0 + half {
        ui.badge_raw(c.x + 16.0 + eq_st_w + 8.0, c.y + 75.0, 22.0, &fmt, ACCENT);
    } else {
        ui.c.text_fit_raw(rect(c.x + 24.0 + eq_st_w, c.y + 76.0, (half - eq_st_w - 8.0).max(40.0), 20.0), &fmt, 12.0, TEXT2, Align::Left, Weight::Regular);
    }

    let px = c.x + 32.0 + half;
    ui.c.text_fit(rect(px, c.y + 10.0, half, 18.0), "Perfil do aparelho", 12.5, TEXT2, Align::Left, Weight::Regular);
    let mut new_naming = None;
    if let Some((mode, mut text)) = st.naming.take() {
        let btn_w = 92.0f32.min((half * 0.25).max(74.0));
        ui.search("eq-name", rect(px, c.y + 32.0, (half - 2.0 * btn_w - 12.0).max(90.0), 36.0), &mut text, "Nome do perfil");
        let name = eq::clean_name(&text);
        let taken = st.list.iter().any(|n| n.eq_ignore_ascii_case(&name) && !(mode == 0 && *n == st.name));
        if taken {
            ui.c.text_fit(rect(px, c.y + 74.0, half, 18.0), &tr("Esse nome já existe"), 12.0, WARN, Align::Left, Weight::Regular);
        }
        let ok_r = rect(c.right() - 16.0 - 2.0 * btn_w - 6.0, c.y + 32.0, btn_w, 36.0);
        let mut done = ui.button("eq-name-no", rect(c.right() - 16.0 - btn_w, c.y + 32.0, btn_w, 36.0), "Cancelar", false);
        if ui.button_ex("eq-name-ok", ok_r, if mode == 0 { "Renomear" } else { "Criar" }, true, !name.is_empty() && !taken) {
            let r = match mode {
                0 => eq::rename(&g, &st.name, &name).map(|_| {
                    for e in app.cfg.eq_apps.iter_mut().filter(|e| e.1 == st.name) {
                        e.1 = name.clone();
                    }
                    for k in app.cfg.snd_keys.iter_mut().filter(|k| k.eq == st.name && eq::guid_of(&k.output) == g) {
                        k.eq = name.clone();
                    }
                }),
                1 => eq::save(&g, &name, &Profile::default()),
                2 => eq::save(&g, &name, &st.prof),
                _ => eq::save(&g, &name, &st.imported.take().unwrap_or_default()),
            };
            match r {
                Ok(()) => {
                    choose(st, app, &name);
                    crate::link::options_changed("");
                }
                Err(e) => {
                    app.log(&format!("equalizador: {e}"));
                    app.toast.info("Não consegui gravar o perfil do equalizador");
                }
            }
            done = true;
        }
        if !done {
            new_naming = Some((mode, text));
        }
    } else {
        let mut opts = st.list.clone();
        opts.push(tr("Plano (desligado)").into_owned());
        opts.push(tr("+ Novo perfil…").into_owned());
        let mut pi = st.list.iter().position(|n| *n == st.name).unwrap_or(st.list.len());
        let prof_r = if inline_btns {
            rect(px, c.y + 32.0, half, 36.0)
        } else {
            rect(px, c.y + 32.0, (half - 104.0).max(110.0), 36.0)
        };
        if ui.select("eq-prof", prof_r, &opts, &mut pi) {
            if st.save_at.is_some() {
                flush(st, app);
            }
            if pi == st.list.len() + 1 {
                new_naming = Some((1, String::new()));
            } else {
                let n = st.list.get(pi).cloned().unwrap_or_default();
                choose(st, app, &n);
            }
        }
        let has = !st.name.is_empty();
        if inline_btns {
            let mut bx = px;
            let by = c.y + 74.0;
            if ui.button_ex("eq-btn-dup", rect(bx, by, prof_btn_ws[0], 28.0), prof_btns[0], false, has) {
                new_naming = Some((2, format!("{} 2", st.name)));
            }
            bx += prof_btn_ws[0] + 6.0;
            if ui.button_ex("eq-btn-ren", rect(bx, by, prof_btn_ws[1], 28.0), prof_btns[1], false, has) {
                new_naming = Some((0, st.name.clone()));
            }
            bx += prof_btn_ws[1] + 6.0;
            if ui.button("eq-btn-imp", rect(bx, by, prof_btn_ws[2], 28.0), prof_btns[2], false) {
                app.eq_file(false);
            }
            bx += prof_btn_ws[2] + 6.0;
            if ui.button_ex("eq-btn-exp", rect(bx, by, prof_btn_ws[3], 28.0), prof_btns[3], false, has) {
                flush(st, app);
                app.eq_file(true);
            }
            bx += prof_btn_ws[3] + 6.0;
            if ui.button_tone("eq-btn-del", rect(bx, by, prof_btn_ws[4], 28.0), prof_btns[4], REC, has) {
                ui.ask("eq-del", &tr("Apagar o perfil {}?").replace("{}", &st.name), &tr("O aparelho volta ao plano. O arquivo do perfil sai do disco."));
            }
        } else {
            let more_r = rect(c.right() - 16.0 - 96.0, c.y + 32.0, 96.0, 36.0);
            if ui.button("eq-more", more_r, "Mais ▾", false) {
                let t: Vec<String> = ["Renomear", "Duplicar", "Importar…", "Exportar…", "Apagar"].iter().map(|s| tr(s).into_owned()).collect();
                let on = [has, has, true, has, has];
                let items: Vec<(&str, bool)> = t.iter().map(String::as_str).zip(on).collect();
                ui.menu("eq-more-menu", &items);
            }
            match ui.menu_pick("eq-more-menu") {
                Some(0) => new_naming = Some((0, st.name.clone())),
                Some(1) => new_naming = Some((2, format!("{} 2", st.name))),
                Some(2) => app.eq_file(false),
                Some(3) => {
                    flush(st, app);
                    app.eq_file(true);
                }
                Some(4) => ui.ask("eq-del", &tr("Apagar o perfil {}?").replace("{}", &st.name), &tr("O aparelho volta ao plano. O arquivo do perfil sai do disco.")),
                _ => {}
            }
        }
        if ui.answered("eq-del") {
            let _ = eq::remove(&g, &st.name);
            app.cfg.eq_apps.retain(|e| e.1 != st.name);
            for k in app.cfg.snd_keys.iter_mut().filter(|k| k.eq == st.name && eq::guid_of(&k.output) == g) {
                k.eq.clear();
            }
            choose(st, app, "");
            crate::link::options_changed("");
        }
    }
    st.naming = new_naming;
    if show_top_edid {
        if let Some(ref sum) = edid_summary {
            ui.c.text_wrap(rect(c.x + 16.0, c.bottom() - top_edid_h + 2.0, c.w - 32.0, top_edid_h), sum, 11.5, MUTED, Weight::Regular);
        }
    }
    // Por último no cartão, para a lista abrir por cima do resto.
    if ui.select("eq-dev", dev_r, &dev_names, &mut di) {
        if st.save_at.is_some() {
            flush(st, app);
        }
        st.dev = outputs[di].id.clone();
    }
    y = c.bottom() + 12.0;

    // 2) Motor do equalizador (APO) + banner de conflito de Som Espacial / atualização.
    let btn_w = 172.0f32.min((rw * 0.22).max(138.0));
    let has_b0 = registered;
    let btns_total = btn_w + if has_b0 { btn_w + 8.0 } else { 0.0 };
    let motor_text_w = (rw - 48.0 - btns_total).max(200.0);
    let (badge_txt, badge_col) = if surround_eq_active {
        (tr("Ativo na ponte Surround DTS (5.1)").into_owned(), OK)
    } else if st.busy {
        (tr("Atualizar").into_owned(), ACCENT)
    } else if spatial {
        (tr("Som espacial").into_owned(), WARN)
    } else if registered && needs_refresh {
        (tr("Atualizar").into_owned(), WARN)
    } else if active {
        (format!("EQ · {}", tr("Ativo")), OK)
    } else if registered {
        (tr("Desligado").into_owned(), MUTED)
    } else {
        (tr("Não instalado").into_owned(), MUTED)
    };
    let status_body = if surround_eq_active {
        tr("Ativo na ponte Surround DTS (5.1). Os 6 canais (L, R, C, LFE, SL, SR), graves e loudness são aplicados antes do DTS, mesmo com Som Espacial ou sem APO.").into_owned()
    } else if st.busy {
        tr("Esperando o Windows…").into_owned()
    } else if active {
        tr("Ligado neste aparelho. O som de todos os programas passa pelo perfil do aparelho.").into_owned()
    } else if registered {
        tr("Instalado, mas desligado neste aparelho.").into_owned()
    } else {
        tr("Não instalado. Os perfis podem ser montados agora; o som só muda com o motor ligado.").into_owned()
    };
    let banner_info = if spatial {
        Some((
            tr("Conflito com Som Espacial").into_owned(),
            tr("Com {} ligado, o Windows não passa o som deste aparelho pelo equalizador. Desligue o som espacial dele para usar.").replace("{}", &out.spatial),
        ))
    } else if !surround_eq_active && registered && needs_refresh {
        Some((
            tr("Atualização do motor disponível").into_owned(),
            tr("O motor do equalizador foi atualizado nesta versão do Prisma e precisa atualizar no Windows.").into_owned(),
        ))
    } else {
        None
    };
    let banner_h = banner_info.as_ref().map_or(0.0, |(t, b)| Ui::banner_h(rw - 32.0, t, b));
    let body_th = if banner_info.is_none() {
        measure(&status_body, 12.0, Weight::Regular, Some(motor_text_w)).1.ceil().max(18.0)
    } else {
        0.0
    };
    let mh = if banner_info.is_some() {
        56.0 + banner_h + 14.0
    } else {
        (42.0 + body_th + 14.0).max(76.0)
    };
    let m = rect(a.x, y, rw, mh);
    if (active || surround_eq_active) && !warn_state {
        ui.card_hero(m);
    } else {
        ui.card(m);
        if warn_state {
            ui.c.round_line(m, 12.0, WARN.alpha(0.45), 1.0);
        }
    }
    let b1 = rect(m.right() - 16.0 - btn_w, m.y + 12.0, btn_w, 34.0);
    let b0 = rect(b1.x - 8.0 - btn_w, b1.y, btn_w, 34.0);
    let m_tw = measure("Motor do equalizador", 15.0, Weight::Semibold, None).0;
    let title_limit = (if has_b0 { b0.x } else { b1.x } - m.x - 24.0).max(100.0);
    ui.title(rect(m.x + 16.0, m.y + 14.0, (m_tw + 6.0).min(title_limit), 22.0), "Motor do equalizador");
    let right_limit = (if has_b0 { b0.x } else { b1.x }) - 10.0;
    let mbw = (measure_raw(&badge_txt, 11.5, Weight::Semibold) + 18.0).max(28.0);
    let mbx = m.x + 16.0 + m_tw + 10.0;
    if mbx + mbw <= right_limit {
        ui.badge_raw(mbx, m.y + 14.0, 21.0, &badge_txt, badge_col);
    } else if surround_eq_active {
        let short_lbl = tr("Surround DTS (5.1)");
        let sw = (measure_raw(&short_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
        if mbx + sw <= right_limit {
            ui.badge_raw(mbx, m.y + 14.0, 21.0, &short_lbl, badge_col);
        }
    }
    if let Some((bt, bb)) = &banner_info {
        ui.banner(rect(m.x + 16.0, m.y + 52.0, m.w - 32.0, banner_h), bt, bb, WARN);
    } else {
        ui.c.text_wrap(rect(m.x + 16.0, m.y + 42.0, motor_text_w, body_th + 4.0), &status_body, 12.0, if st.busy { MUTED } else { TEXT2 }, Weight::Regular);
    }
    let motor_uses_prism = (!active && !spatial && !surround_eq_active) || (!surround_eq_active && registered && needs_refresh);
    if active {
        if ui.button_ex("eq-apo-off", b1, "Desligar aqui", false, !st.busy) {
            st.pending = format!("remove:{g}");
            ui.ask(
                "eq-apo",
                &tr("Desligar o equalizador neste aparelho?"),
                &tr("O Windows vai pedir administrador. A configuração original do aparelho volta e o som do Windows reinicia (alguns segundos de silêncio)."),
            );
        }
    } else {
        let on_lbl = if registered { "Ligar aqui" } else { "Ligar o equalizador…" };
        let on_hit = if surround_eq_active {
            ui.button_ex("eq-apo-on", b1, on_lbl, false, !st.busy && !spatial)
        } else {
            ui.button_prism("eq-apo-on", b1, on_lbl, !st.busy && !spatial)
        };
        if on_hit {
            st.pending = format!("install:{g}");
            ui.ask(
                "eq-apo",
                &tr("Ligar o equalizador neste aparelho?"),
                &tr("O Windows vai pedir administrador. O Prisma copia o motor para Arquivos de Programas, coloca no aparelho e reinicia o som do Windows (alguns segundos de silêncio). A configuração original do aparelho fica guardada para voltar igual ao remover. Nada é baixado.\n\nO motor ainda não é assinado: para o Windows carregar, a proteção do motor de áudio fica desligada (o Equalizer APO faz o mesmo). Conteúdo protegido, como alguns filmes em streaming, pode tocar em qualidade menor ou não tocar."),
            );
        }
    }
    if registered && needs_refresh {
        let upd_hit = if !active && !spatial {
            ui.button_tone("eq-apo-upd", b0, "Atualizar motor…", WARN, !st.busy)
        } else {
            ui.button_prism("eq-apo-upd", b0, "Atualizar motor…", !st.busy)
        };
        if upd_hit {
            st.pending = "refresh".into();
            ui.ask(
                "eq-apo",
                &tr("Atualizar o motor do equalizador?"),
                &tr("O Windows vai pedir administrador. O motor será atualizado e o som do Windows reinicia (alguns segundos de silêncio)."),
            );
        }
    } else if registered && ui.button_ex("eq-apo-rm", b0, "Remover de todos", false, !st.busy) {
        st.pending = "remove".into();
        ui.ask(
            "eq-apo",
            &tr("Remover o equalizador de todos os aparelhos?"),
            &tr("O Windows vai pedir administrador. Cada aparelho volta à configuração original, o motor sai do Windows e o som reinicia. Os perfis ficam guardados."),
        );
    }
    if ui.answered("eq-apo") {
        st.busy = true;
        let op = std::mem::take(&mut st.pending);
        let hub = app.hub.0 as isize;
        let _ = std::thread::Builder::new().name("equalizador".into()).spawn(move || {
            let ok = eqapo::run_elevated(&op);
            crate::app::post_eq_done(hub, ok);
        });
    }
    y = m.bottom() + 12.0;

    // 3) Curva Direct2D 20 Hz–20 kHz (cacheada) + pré-amp + efeitos de estúdio + até 24 bandas.
    let seg_w = Ui::segment_width(&["Paramétrico", "Gráfico"]);
    let eq_tw = measure("Equalizador", 15.0, Weight::Semibold, None).0;
    let cmp_w = (measure("Comparar sem EQ", 13.5, Weight::Semibold, None).0 + 24.0).max(144.0);
    let ch_w = 148.0;
    let header_two_rows = (16.0 + eq_tw + 14.0 + seg_w + 16.0 + ch_w + 8.0 + cmp_w + 16.0) > rw;
    let curve_head_h = if header_two_rows { 86.0 } else { 52.0 };

    let channel_idx = st.channel.min(names.len());
    let channel = if channel_idx == 0 { "" } else { names[channel_idx - 1] };
    let peak = eval_curve_cache(&mut st.curve, &st.prof, st.prof_gen, channel_idx, channel, rate).peak_db;
    let peak_warn_msg = if editable && peak > 0.5 {
        Some(if st.prof.limiter {
            (tr("Acima de 0 dB: o limitador segura os picos no volume cheio.").into_owned(), ACCENT)
        } else {
            (tr("Pode distorcer: baixe a pré-amplificação, ligue o Auto ou o limitador.").into_owned(), WARN)
        })
    } else {
        None
    };
    let peak_bh = peak_warn_msg.as_ref().map_or(0.0, |(msg, _)| Ui::banner_h(rw - 32.0, "", msg) + 10.0);

    let pre_block_h = 84.0 + peak_bh;
    let studio_h = 86.0;
    let table_h = if st.graphic { 60.0 } else { 36.0 + 42.0 * st.prof.filters.len() as f32 + 52.0 };
    let k = rect(a.x, y, rw, curve_head_h + 246.0 + 26.0 + pre_block_h + studio_h + 14.0 + table_h);
    ui.card(k);
    ui.title(rect(k.x + 16.0, k.y + 12.0, eq_tw + 8.0, 22.0), "Equalizador");

    let mut changed = false;
    let mut mode_idx = usize::from(st.graphic);
    if ui.segment("eq-mode", k.x + 16.0 + eq_tw + 14.0, k.y + 8.0, 32.0, &["Paramétrico", "Gráfico"], &mut mode_idx) {
        st.graphic = mode_idx == 1;
        if st.graphic && editable && st.prof.graphic.is_empty() {
            st.prof.graphic = vec![0.0; 10];
            changed = true;
        }
    }
    let ctrl_y = if header_two_rows { k.y + 48.0 } else { k.y + 8.0 };
    let cmp_r = rect(k.right() - 16.0 - cmp_w, ctrl_y, cmp_w, 32.0);
    let cmp_hit = if st.compare {
        ui.button_tone("eq-cmp", cmp_r, "Comparar sem EQ", WARN, editable)
    } else {
        ui.button_ex("eq-cmp", cmp_r, "Comparar sem EQ", false, editable)
    };
    if cmp_hit {
        st.compare = !st.compare;
        let _ = eq::set_device(&g, (!st.compare).then_some(&st.prof));
        crate::sys::surround::notify_eq_edit(
            &st.dev,
            app.cfg.surround_eq,
            &st.name,
            (!st.compare && !st.name.is_empty()).then_some(&st.prof),
        );
    }
    let mut ch_opts = vec![tr("Canal: todos").into_owned()];
    ch_opts.extend(names.iter().map(|n| tr("Canal: {}").replace("{}", n)));
    st.channel = st.channel.min(ch_opts.len() - 1);
    let ch_r = rect(cmp_r.x - 8.0 - ch_w, ctrl_y, ch_w, 32.0);

    // Gráfico 20 Hz–20 kHz (±15 dB) desenhado a partir do cache (0 sin/cos/log10 por quadro).
    let gr = rect(k.x + 56.0, k.y + curve_head_h + 6.0, k.w - 80.0, 222.0);
    let plot = rect(gr.x - 8.0, gr.y - 8.0, gr.w + 16.0, gr.h + 26.0);
    ui.c.round(plot, 10.0, BG);
    ui.c.round_grad_h(plot, 10.0, &[(0.0, ACCENT.alpha(0.05)), (1.0, ACCENT_DEEP.alpha(0.02))]);
    ui.c.round_line(plot, 10.0, BORDER, 1.0);
    for f in [50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10_000.0] {
        let x = fx(gr, f);
        ui.c.line(x, gr.y, x, gr.bottom(), LINE.alpha(0.75), 1.0);
        let t = if f >= 1000.0 { format!("{}k", f / 1000.0) } else { format!("{f}") };
        ui.c.text_raw(rect(x - 20.0, gr.bottom() + 4.0, 40.0, 14.0), &t, 11.0, MUTED, Align::Center, Weight::Regular);
    }
    for d in [-12.0, -6.0, 0.0, 6.0, 12.0] {
        let yy = dy(gr, d);
        ui.c.line(gr.x, yy, gr.right(), yy, if d == 0.0 { BORDER2 } else { LINE.alpha(0.75) }, if d == 0.0 { 1.2 } else { 1.0 });
        ui.c.text_raw(rect(gr.x - 48.0, yy - 7.0, 36.0, 14.0), &format!("{d:+}"), 11.0, MUTED, Align::Right, Weight::Regular);
    }
    let y0_db = dy(gr, 0.0);
    let step_w = gr.w / CURVE_STEPS as f32 + 0.6;
    let curve_col = |t: f32| {
        if st.compare {
            MUTED
        } else {
            ACCENT_LIGHT.lerp(ACCENT_DEEP, t)
        }
    };
    {
        let cached = eval_curve_cache(&mut st.curve, &st.prof, st.prof_gen, channel_idx, channel, rate);
        let mut last = None;
        for &(t, raw_db) in &cached.points {
            let x = gr.x + gr.w * t;
            let d = raw_db.clamp(-DB, DB);
            let p = (x, dy(gr, d));
            let col = curve_col(t);
            if (p.1 - y0_db).abs() > 1.0 {
                ui.c.line(p.0, y0_db, p.0, p.1, col.alpha(0.11), step_w);
            }
            if let Some((x0, y0)) = last {
                ui.c.line(x0, y0, p.0, p.1, col, 2.3);
            }
            last = Some(p);
        }
    }
    if !editable {
        ui.c.text_wrap_center(rect(gr.x, gr.y + gr.h / 2.0 - 26.0, gr.w, 28.0), &tr("Plano: escolha ou crie um perfil para editar a curva."), 13.0, TEXT2, Weight::Regular);
    }

    // Pontos interativos.
    let mut on_point = false;
    if editable && st.graphic {
        if let Some((freqs, _)) = prisma_eq::graphic_freqs(st.prof.graphic.len()) {
            let denom = (freqs.len().saturating_sub(1)).max(1) as f32;
            for (i, &f) in freqs.iter().enumerate() {
                let (x, yy) = (fx(gr, f), dy(gr, st.prof.graphic[i]));
                let key = format!("eq-g{i}");
                let bar_r = rect(x - 8.0, gr.y, 16.0, gr.h);
                let hover = ui.is_hover(bar_r);
                if ui.drag(&key, bar_r) {
                    st.prof.graphic[i] = (db_at(gr, ui.s.my) * 2.0).round() / 2.0;
                    changed = true;
                }
                let bcol = curve_col(i as f32 / denom);
                ui.c.line(x, y0_db, x, yy, bcol, if hover { 4.0 } else { 3.0 });
                if hover {
                    ui.c.circle(x, yy, 9.0, bcol.alpha(0.24));
                }
                ui.c.circle(x, yy, 5.2, WHITE);
                ui.c.circle_line(x, yy, 5.2, BG, 1.5);
            }
        }
    } else if editable {
        for i in 0..st.prof.filters.len() {
            let f = &st.prof.filters[i];
            let (x, yy) = (fx(gr, f.freq), dy(gr, if has_gain(f.kind) { f.gain_db } else { 0.0 }));
            let pr = rect(x - 10.0, yy - 10.0, 20.0, 20.0);
            let hover = ui.is_hover(pr);
            on_point |= hover;
            if hover && ui.s.wheel != 0.0 && has_q(f.kind) {
                let q = &mut st.prof.filters[i].q;
                *q = (*q * if ui.s.wheel > 0.0 { 1.12 } else { 1.0 / 1.12 }).clamp(0.1, 20.0);
                ui.s.wheel = 0.0;
                wheel_used = true;
                changed = true;
            }
            if ui.drag(&format!("eq-p{i}"), pr) {
                st.sel = i;
                on_point = true;
                let (mx, my) = (ui.s.mx, ui.s.my);
                let f = &mut st.prof.filters[i];
                f.freq = freq_at(gr, mx).round();
                if has_gain(f.kind) {
                    f.gain_db = (db_at(gr, my) * 10.0).round() / 10.0;
                }
                changed = true;
            }
            let f = &st.prof.filters[i];
            let pcol = if !f.on { MUTED } else { curve_col(((x - gr.x) / gr.w).clamp(0.0, 1.0)) };
            if i == st.sel || hover {
                ui.c.circle(x, yy, 11.0, pcol.alpha(0.24));
            }
            let r_pt = if i == st.sel { 7.0 } else { 5.5 };
            ui.c.circle(x, yy, r_pt, if !f.on { MUTED } else if i == st.sel { WHITE } else { pcol });
            ui.c.circle_line(x, yy, r_pt, BG, 1.5);
            ui.c.text_raw(rect(x - 10.0, yy - 24.0, 20.0, 14.0), &(i + 1).to_string(), 11.0, TEXT2, Align::Center, Weight::Semibold);
        }
        if ui.s.pressed && ui.is_hover(gr) && !on_point {
            let double = st.last_press.is_some_and(|t| now.duration_since(t) < Duration::from_millis(400));
            st.last_press = Some(now);
            if double && st.prof.filters.len() < MAX_BANDS {
                st.prof.filters.push(Filter {
                    on: true,
                    kind: Kind::Peak,
                    freq: freq_at(gr, ui.s.mx).round(),
                    gain_db: (db_at(gr, ui.s.my) * 10.0).round() / 10.0,
                    q: 1.0,
                });
                st.sel = st.prof.filters.len() - 1;
                st.last_press = None;
                changed = true;
            }
        }
    }

    // Pré-amplificação + Auto-Preamp analítico + switches (Limitador e Proteção).
    let mut gy = plot.bottom() + 14.0;
    let col_w = (k.w - 48.0) / 2.0;
    let auto_w = Ui::pill_chip_w("Auto");
    let pre_lbl_w = (col_w - auto_w - 118.0).max(90.0);
    ui.c.text_fit(rect(k.x + 16.0, gy, pre_lbl_w, 22.0), "Pré-amplificação (dB)", 12.5, TEXT2, Align::Left, Weight::Regular);
    let auto_r = rect(k.x + 16.0 + pre_lbl_w + 6.0, gy, auto_w, 22.0);
    if editable {
        ui.tip(auto_r, "Compensa automaticamente o pico máximo positivo dos filtros para evitar clipping");
        if ui.pill_chip("eq-auto-pre", auto_r, "Auto", st.prof.auto_preamp, ACCENT) {
            st.prof.auto_preamp = !st.prof.auto_preamp;
            changed = true;
        }
    }
    let pre_readout = if !editable {
        fmt_db(0.0)
    } else if st.prof.auto_preamp {
        format!("{} (Auto)", fmt_db(st.prof.effective_preamp_db(rate)))
    } else {
        fmt_db(st.prof.preamp_db)
    };
    ui.c.text_fit_raw(
        rect(auto_r.right() + 6.0, gy, (k.x + 16.0 + col_w - auto_r.right() - 6.0).max(74.0), 22.0),
        &pre_readout,
        12.5,
        if editable { ACCENT } else { MUTED },
        Align::Right,
        Weight::Semibold,
    );
    let pre_num_r = rect(k.x + 16.0, gy + 28.0, 74.0, 32.0);
    let pre_sld_r = rect(k.x + 100.0, gy + 30.0, (col_w - 84.0).max(80.0), 28.0);
    if editable {
        if num(ui, &mut st.bufs, "eq-pre", pre_num_r, &mut st.prof.preamp_db, -DB, DB, 1) {
            changed = true;
        }
        let mut v = ((st.prof.preamp_db + DB) / (2.0 * DB)) as f32;
        if ui.slider("eq-pre-s", pre_sld_r, &mut v) {
            st.prof.preamp_db = ((v as f64 * 2.0 - 1.0) * DB * 2.0).round() / 2.0;
            changed = true;
        }
    } else {
        ui.c.round(pre_num_r, 8.0, SIDE);
        ui.c.round_line(pre_num_r, 8.0, BORDER, 1.0);
        ui.c.text_raw(pre_num_r, "0.0", 13.0, MUTED, Align::Center, Weight::Regular);
        ui.c.round(rect(pre_sld_r.x, pre_sld_r.y + 11.0, pre_sld_r.w, 6.0), 3.0, LINE);
    }

    // Direita: Limitador + Proteção (switches pílula).
    let sx = k.x + 32.0 + col_w;
    let mut lim = st.prof.limiter;
    let mut prot = st.prof.protect;
    if editable {
        if ui.switch_right("eq-lim", rect(sx, gy + 2.0, col_w, 30.0), "Limitador", &mut lim) {
            st.prof.limiter = lim;
            changed = true;
        }
        if ui.switch_right("eq-prot", rect(sx, gy + 38.0, col_w, 30.0), "Proteção: corta abaixo de 20 Hz e acima de 20 kHz", &mut prot) {
            st.prof.protect = prot;
            changed = true;
        }
    } else {
        ui.c.text_fit(rect(sx, gy + 2.0, col_w, 30.0), "Limitador", 13.0, MUTED, Align::Left, Weight::Regular);
        ui.c.text_fit(rect(sx, gy + 38.0, col_w, 30.0), "Proteção: corta abaixo de 20 Hz e acima de 20 kHz", 13.0, MUTED, Align::Left, Weight::Regular);
    }
    gy += 78.0;

    if let Some((msg, col)) = &peak_warn_msg {
        let bh = Ui::banner_h(k.w - 32.0, "", msg);
        ui.banner(rect(k.x + 16.0, gy, k.w - 32.0, bh), "", msg, *col);
        gy += bh + 10.0;
    }

    // Estágios de estúdio: Loudness ISO-226, Crossfeed binaural (fones) e Bass Management 5.1/7.1.
    let st_col_w = (k.w - 32.0 - 24.0) / 3.0;
    let st_y = gy + 4.0;
    let bass_sel_rect;
    {
        // Coluna 1: Loudness ISO-226
        let c1 = rect(k.x + 16.0, st_y, st_col_w, 72.0);
        ui.c.round(c1, 8.0, BG.lerp(CARD, 0.55));
        ui.c.round_line(c1, 8.0, if st.prof.loudness > 0 { ACCENT.alpha(0.35) } else { LINE }, 1.0);
        let mut loud_on = st.prof.loudness > 0;
        if editable {
            if ui.switch_right("eq-loud-on", rect(c1.x + 10.0, c1.y + 6.0, c1.w - 20.0, 26.0), "Loudness ISO-226", &mut loud_on) {
                st.prof.loudness = if loud_on { 50 } else { 0 };
                changed = true;
            }
            let mut lv = st.prof.loudness as f32 / 100.0;
            if ui.slider("eq-loud-s", rect(c1.x + 10.0, c1.y + 38.0, (c1.w - 64.0).max(50.0), 24.0), &mut lv) {
                st.prof.loudness = (lv * 100.0).round().clamp(0.0, 100.0) as u8;
                changed = true;
            }
            ui.c.text_raw(rect(c1.right() - 48.0, c1.y + 38.0, 38.0, 24.0), &format!("{}%", st.prof.loudness), 12.0, if loud_on { ACCENT } else { MUTED }, Align::Right, Weight::Semibold);
        } else {
            ui.c.text_fit(rect(c1.x + 10.0, c1.y + 8.0, c1.w - 20.0, 24.0), "Loudness ISO-226", 12.5, MUTED, Align::Left, Weight::Regular);
            ui.c.text_fit(rect(c1.x + 10.0, c1.y + 38.0, c1.w - 20.0, 22.0), "Contorno para volume baixo", 11.5, MUTED, Align::Left, Weight::Regular);
        }

        // Coluna 2: Crossfeed binaural (fones estéreo)
        let c2 = rect(c1.right() + 12.0, st_y, st_col_w, 72.0);
        ui.c.round(c2, 8.0, BG.lerp(CARD, 0.55));
        ui.c.round_line(c2, 8.0, if st.prof.crossfeed > 0 { ACCENT.alpha(0.35) } else { LINE }, 1.0);
        let mut cf_on = st.prof.crossfeed > 0;
        if editable {
            if ui.switch_right("eq-cf-on", rect(c2.x + 10.0, c2.y + 6.0, c2.w - 20.0, 26.0), "Crossfeed (fones)", &mut cf_on) {
                st.prof.crossfeed = if cf_on { 50 } else { 0 };
                changed = true;
            }
            let mut cv = st.prof.crossfeed as f32 / 100.0;
            if ui.slider("eq-cf-s", rect(c2.x + 10.0, c2.y + 38.0, (c2.w - 64.0).max(50.0), 24.0), &mut cv) {
                st.prof.crossfeed = (cv * 100.0).round().clamp(0.0, 100.0) as u8;
                changed = true;
            }
            ui.c.text_raw(rect(c2.right() - 48.0, c2.y + 38.0, 38.0, 24.0), &format!("{}%", st.prof.crossfeed), 12.0, if cf_on { ACCENT } else { MUTED }, Align::Right, Weight::Semibold);
        } else {
            ui.c.text_fit(rect(c2.x + 10.0, c2.y + 8.0, c2.w - 20.0, 24.0), "Crossfeed (fones)", 12.5, MUTED, Align::Left, Weight::Regular);
            ui.c.text_fit(rect(c2.x + 10.0, c2.y + 38.0, c2.w - 20.0, 22.0), "Palco natural (ITD 280 µs)", 11.5, MUTED, Align::Left, Weight::Regular);
        }

        // Coluna 3: Bass Management 5.1/7.1 -> LFE
        let c3 = rect(c2.right() + 12.0, st_y, st_col_w, 72.0);
        ui.c.round(c3, 8.0, BG.lerp(CARD, 0.55));
        let bm_on_cur = st.prof.bass_mgmt_hz >= 20.0;
        ui.c.round_line(c3, 8.0, if bm_on_cur { ACCENT.alpha(0.35) } else { LINE }, 1.0);
        let mut bm_on = bm_on_cur;
        if editable {
            if ui.switch_right("eq-bm-on", rect(c3.x + 10.0, c3.y + 6.0, c3.w - 20.0, 26.0), "Bass Mgmt → LFE", &mut bm_on) {
                st.prof.bass_mgmt_hz = if bm_on { 80.0 } else { 0.0 };
                changed = true;
            }
        } else {
            ui.c.text_fit(rect(c3.x + 10.0, c3.y + 8.0, c3.w - 20.0, 24.0), "Bass Mgmt → LFE", 12.5, MUTED, Align::Left, Weight::Regular);
        }
        bass_sel_rect = rect(c3.x + 10.0, c3.y + 36.0, (c3.w - 20.0).max(80.0), 28.0);
        if !editable || !bm_on_cur {
            let sub = if names.contains(&"LFE") { "Crossover LR4 24 dB/oit" } else { "Ativo em 5.1 / 7.1 com LFE" };
            ui.c.text_fit(rect(c3.x + 10.0, c3.y + 40.0, c3.w - 20.0, 20.0), sub, 11.5, MUTED, Align::Left, Weight::Regular);
        }
    }
    gy += studio_h;

    // Divisória e seção de bandas.
    ui.c.line(k.x + 16.0, gy, k.right() - 16.0, gy, LINE, 1.0);
    let ty = gy + 12.0;
    if st.graphic {
        ui.c.text_fit(rect(k.x + 16.0, ty + 6.0, 64.0, 22.0), "Bandas", 13.0, TEXT2, Align::Left, Weight::Regular);
        let mut bi = GRAPHIC.iter().position(|n| *n == st.prof.graphic.len()).unwrap_or(0);
        let opts: Vec<String> = GRAPHIC.iter().map(|n| format!("{n} {}", tr("bandas"))).collect();
        if ui.button_ex("eq-g-zero", rect(k.x + 218.0, ty, 92.0, 34.0), "Zerar", false, editable) {
            st.prof.graphic.iter_mut().for_each(|v| *v = 0.0);
            changed = true;
        }
        ui.c.text_fit(
            rect(k.x + 322.0, ty, (k.w - 338.0).max(80.0), 34.0),
            &tr("Arraste as barras na curva ou ajuste o ganho por banda."),
            12.0,
            MUTED,
            Align::Left,
            Weight::Regular,
        );
        if editable && ui.select("eq-g-n", rect(k.x + 84.0, ty, 124.0, 34.0), &opts, &mut bi) {
            let old = prisma_eq::graphic_freqs(st.prof.graphic.len()).map(|(f, _)| f.to_vec()).unwrap_or_default();
            let (new, _) = prisma_eq::graphic_freqs(GRAPHIC[bi]).unwrap_or((&[], 1.0));
            st.prof.graphic = new
                .iter()
                .map(|f| old.iter().zip(&st.prof.graphic).min_by(|a, b| (a.0 / f).ln().abs().total_cmp(&(b.0 / f).ln().abs())).map_or(0.0, |(_, g)| *g))
                .collect();
            changed = true;
        }
    } else {
        // Colunas responsivas para 1100px..1600px.
        let inner_w = k.w - 32.0;
        let w_on = 50.0;
        let w_del = 32.0;
        let rem_w = (inner_w - w_on - w_del - 5.0 * 8.0).max(260.0);
        let w_kind = (rem_w * 0.34).clamp(130.0, 210.0);
        let w_freq = (rem_w * 0.24).clamp(90.0, 148.0);
        let w_gain = (rem_w * 0.22).clamp(80.0, 128.0);
        let w_q = (rem_w - w_kind - w_freq - w_gain).clamp(72.0, 112.0);
        let cols = [("Liga", w_on), ("Tipo", w_kind), ("Frequência (Hz)", w_freq), ("Ganho (dB)", w_gain), ("Q", w_q)];
        let mut cx = k.x + 16.0;
        for (t, cw) in cols {
            ui.c.text_fit(rect(cx, ty, cw, 18.0), t, 12.0, MUTED, Align::Left, Weight::Semibold);
            cx += cw + 8.0;
        }
        let mut drop = None;
        let mut kind_sel = Vec::new();
        for i in 0..st.prof.filters.len() {
            let ry = ty + 24.0 + i as f32 * 42.0;
            let row_r = rect(k.x + 12.0, ry - 2.0, k.w - 24.0, 40.0);
            if i == st.sel {
                ui.c.round(row_r, 8.0, CARD2);
                ui.c.round_line(row_r, 8.0, ACCENT.alpha(0.38), 1.0);
            } else if ui.is_hover(row_r) {
                ui.c.round(row_r, 8.0, CARD2.alpha(0.65));
            }
            if ui.s.pressed && ui.is_hover(row_r) {
                st.sel = i;
            }
            let f = &mut st.prof.filters[i];
            let mut rx = k.x + 16.0;
            if ui.switch(&format!("eq-on{i}"), rect(rx, ry, w_on, 36.0), "", &mut f.on) {
                changed = true;
            }
            rx += w_on + 8.0;
            kind_sel.push((i, rect(rx, ry + 2.0, w_kind, 32.0)));
            rx += w_kind + 8.0;
            changed |= num(ui, &mut st.bufs, &format!("eq-f{i}"), rect(rx, ry + 2.0, w_freq, 32.0), &mut f.freq, 20.0, 20_000.0, 0);
            rx += w_freq + 8.0;
            if has_gain(f.kind) {
                changed |= num(ui, &mut st.bufs, &format!("eq-gn{i}"), rect(rx, ry + 2.0, w_gain, 32.0), &mut f.gain_db, -DB, DB, 1);
            } else {
                ui.c.text_raw(rect(rx, ry + 2.0, w_gain, 32.0), "—", 13.0, MUTED, Align::Center, Weight::Regular);
            }
            rx += w_gain + 8.0;
            if has_q(f.kind) {
                changed |= num(ui, &mut st.bufs, &format!("eq-q{i}"), rect(rx, ry + 2.0, w_q, 32.0), &mut f.q, 0.1, 20.0, 2);
            } else {
                ui.c.text_raw(rect(rx, ry + 2.0, w_q, 32.0), "—", 13.0, MUTED, Align::Center, Weight::Regular);
            }
            let b = rect(row_r.right() - 30.0, ry + 6.0, 24.0, 24.0);
            let xhov = ui.is_hover(b);
            if xhov {
                ui.c.round(b, 6.0, REC.alpha(0.18));
            }
            ui.c.icon(b.x + 4.0, b.y + 4.0, 16.0, &[&[(6., 6.), (18., 18.)], &[(18., 6.), (6., 18.)]], if xhov { REC } else { MUTED });
            if ui.hit(&format!("eq-x{i}"), b) {
                drop = Some(i);
            }
        }
        let ay = ty + 24.0 + st.prof.filters.len() as f32 * 42.0 + 8.0;
        let can_add = editable && st.prof.filters.len() < MAX_BANDS;
        let add_bw = (measure("Adicionar banda", 13.5, Weight::Semibold, None).0 + 26.0).max(146.0);
        let add_hit = if !motor_uses_prism && can_add {
            ui.button_prism("eq-add", rect(k.x + 16.0, ay, add_bw, 34.0), "Adicionar banda", true)
        } else {
            ui.button_ex("eq-add", rect(k.x + 16.0, ay, add_bw, 34.0), "Adicionar banda", false, can_add)
        };
        if add_hit {
            let f = st.prof.filters.last().map_or(1000.0, |f| (f.freq * 2.0).min(16_000.0));
            st.prof.filters.push(Filter { on: true, kind: Kind::Peak, freq: f, gain_db: 0.0, q: 1.0 });
            st.sel = st.prof.filters.len() - 1;
            changed = true;
        }
        ui.c.text_fit(
            rect(k.x + 28.0 + add_bw, ay, (k.w - 44.0 - add_bw).max(100.0), 34.0),
            &tr("Até 24 bandas. Clique duplo na curva também cria uma; a roda do mouse num ponto muda o Q."),
            12.0,
            MUTED,
            Align::Left,
            Weight::Regular,
        );
        let kinds: Vec<String> = KINDS.iter().map(|(_, n)| tr(n).into_owned()).collect();
        for (i, r) in kind_sel {
            let mut ki = KINDS.iter().position(|(kk, _)| *kk == st.prof.filters[i].kind).unwrap_or(0);
            if ui.select(&format!("eq-k{i}"), r, &kinds, &mut ki) {
                st.prof.filters[i].kind = KINDS[ki].0;
                changed = true;
            }
        }
        if let Some(i) = drop {
            st.prof.filters.remove(i);
            st.sel = st.sel.min(st.prof.filters.len().saturating_sub(1));
            st.bufs.clear();
            changed = true;
        }
    }
    if editable && st.prof.bass_mgmt_hz >= 20.0 {
        let opts: Vec<String> = BASS_HZ_OPTS.iter().map(|hz| format!("Crossover: {} Hz", *hz as u32)).collect();
        let mut bi = BASS_HZ_OPTS
            .iter()
            .enumerate()
            .min_by(|a, b| (*a.1 - st.prof.bass_mgmt_hz).abs().total_cmp(&(*b.1 - st.prof.bass_mgmt_hz).abs()))
            .map_or(1, |(i, _)| i);
        if ui.select("eq-bm-hz", bass_sel_rect, &opts, &mut bi) {
            st.prof.bass_mgmt_hz = BASS_HZ_OPTS[bi];
            changed = true;
        }
    }
    let _ = ui.select("eq-ch", ch_r, &ch_opts, &mut st.channel);
    y = k.bottom() + 12.0;

    // 4) Canais: ganho, atraso e teste de ruído rosa (-18 dBFS) de cada caixa em 5.1 / 7.1 + EDID.
    if names.len() > 2 {
        let rows = names.len().div_ceil(2);
        let edid_h = edid_summary
            .as_deref()
            .map_or(0.0, |s| measure(s, 11.5, Weight::Regular, Some((rw - 32.0).max(120.0))).1.ceil() + 12.0);
        let n = rect(a.x, y, rw, 72.0 + rows as f32 * 48.0 + edid_h + 12.0);
        ui.card(n);
        let ch_tw = measure("Canais", 15.0, Weight::Semibold, None).0;
        let spk_lbl = "Alto-falantes do Windows";
        let spk_w = (measure(spk_lbl, 13.0, Weight::Regular, None).0 + 24.0).max(180.0);
        let spk_r = rect(n.right() - 16.0 - spk_w, n.y + 10.0, spk_w, 32.0);
        ui.title(rect(n.x + 16.0, n.y + 12.0, ch_tw + 8.0, 22.0), "Canais");
        let ch_tag = match names.len() {
            6 => "5.1".to_string(),
            8 => "7.1".to_string(),
            v => format!("{v} ch"),
        };
        let _ = ui.badge_raw(n.x + 16.0 + ch_tw + 10.0, n.y + 12.0, 21.0, &ch_tag, ACCENT);
        if ui.button("eq-spk", spk_r, spk_lbl, false) {
            let _ = std::process::Command::new(crate::sys::system_tool("control")).arg("mmsys.cpl").spawn();
        }
        ui.c.text_fit(
            rect(n.x + 16.0, n.y + 40.0, n.w - 32.0, 18.0),
            &tr("Ganho em dB, atraso em ms (1 ms ≈ 34 cm) e ruído rosa (-18 dBFS) isolado por caixa."),
            12.0,
            MUTED,
            Align::Left,
            Weight::Regular,
        );
        let cw = (n.w - 44.0) / 2.0;
        for (i, ch) in names.iter().enumerate() {
            let cx = n.x + 16.0 + (i % 2) as f32 * (cw + 12.0);
            let ry = n.y + 68.0 + (i / 2) as f32 * 48.0;
            let cell = rect(cx, ry, cw, 40.0);
            ui.c.round(cell, 8.0, BG.lerp(CARD, 0.55));
            ui.c.round_line(cell, 8.0, LINE, 1.0);
            ui.c.text_raw(rect(cell.x + 10.0, cell.y, 40.0, 40.0), ch, 13.5, TEXT, Align::Left, Weight::Semibold);
            let (mut gain, mut delay) = st
                .prof
                .groups
                .iter()
                .find(|gr| gr.channels.len() == 1 && gr.channels[0] == *ch)
                .map_or((0.0, 0.0), |gr| (gr.gain_db, gr.delay_ms));
            let gk = format!("eq-cg{ch}");
            let dk = format!("eq-cd{ch}");
            let test_w = 64.0;
            let num_w = ((cw - 160.0 - test_w - 14.0) / 2.0).clamp(50.0, 76.0);
            let gx = cell.x + 52.0;
            ui.c.text_fit(rect(gx, cell.y, 42.0, 40.0), "Ganho", 11.5, MUTED, Align::Left, Weight::Regular);
            let dx = gx + 44.0 + num_w + 8.0;
            ui.c.text_fit(rect(dx, cell.y, 42.0, 40.0), "Atraso", 11.5, MUTED, Align::Left, Weight::Regular);
            if editable {
                let g1 = num(ui, &mut st.bufs, &gk, rect(gx + 44.0, cell.y + 5.0, num_w, 30.0), &mut gain, -DB, DB, 1);
                let d1 = num(ui, &mut st.bufs, &dk, rect(dx + 44.0, cell.y + 5.0, num_w, 30.0), &mut delay, 0.0, prisma_eq::MAX_DELAY_MS, 1);
                if g1 || d1 {
                    let gp = group_of(&mut st.prof, ch);
                    gp.gain_db = gain;
                    gp.delay_ms = delay;
                    // Grupo zerado e sem filtros não precisa ficar no arquivo.
                    st.prof.groups.retain(|gr| gr.gain_db != 0.0 || gr.delay_ms != 0.0 || !gr.filters.is_empty());
                    changed = true;
                }
            } else {
                ui.c.text_raw(rect(gx + 44.0, cell.y, num_w, 40.0), &format!("{gain:.1}"), 12.5, MUTED, Align::Center, Weight::Regular);
                ui.c.text_raw(rect(dx + 44.0, cell.y, num_w, 40.0), &format!("{delay:.1}"), 12.5, MUTED, Align::Center, Weight::Regular);
            }
            let tst_r = rect(cell.right() - test_w - 6.0, cell.y + 6.0, test_w, 28.0);
            ui.tip(tst_r, "Tocar 900 ms de ruído rosa (-18 dBFS) apenas nesta caixa");
            if ui.button(&format!("eq-tst-{i}"), tst_r, "Testar", false) {
                let surround_owns_dev = crate::sys::surround::active_hdmi_id()
                    .is_some_and(|id| id.eq_ignore_ascii_case(&st.dev));
                if surround_eq_active || surround_owns_dev {
                    // Mapeia ["L", "R", "C", "LFE", "SL", "SR", "RL", "RR"] -> slot SWEEP_CHANNELS [FL=0, FC=1, FR=2, SR=3, SL=4, LFE=5]
                    let slot = match *ch {
                        "L" => Some(0),
                        "C" => Some(1),
                        "R" => Some(2),
                        "SR" | "RR" => Some(3),
                        "SL" | "RL" => Some(4),
                        "LFE" => Some(5),
                        _ => None,
                    };
                    if let Some(s) = slot {
                        let hwnd_raw = app.main.as_ref().map_or(0isize, |m| m.hwnd.0 as isize);
                        let _ = crate::sys::surround::trigger_test(
                            &st.dev,
                            crate::sys::surround::SurroundTestCmd::Channel(s),
                            hwnd_raw,
                        );
                    }
                } else {
                    let _ = audio::play_speaker_test(st.dev.clone(), i, out.channels, out.mask);
                }
            }
        }
        if let Some(ref sum) = edid_summary {
            ui.c.text_wrap(
                rect(n.x + 16.0, n.y + 68.0 + rows as f32 * 48.0 + 4.0, n.w - 32.0, edid_h),
                sum,
                11.5,
                MUTED,
                Weight::Regular,
            );
        }
        y = n.bottom() + 12.0;
    }

    st.body_h = y - a.y + 8.0;
    ui.end_scroll();
    if wheel_used {
        ui.set_scroll("eq-scroll", prev_scroll);
    }

    if changed && editable {
        st.prof_gen = st.prof_gen.wrapping_add(1);
        st.save_at.get_or_insert(now);
        crate::sys::surround::notify_eq_edit(
            &st.dev,
            app.cfg.surround_eq,
            &st.name,
            (!st.compare).then_some(&st.prof),
        );
    }
    if let Some(t) = st.save_at {
        if now.duration_since(t) > Duration::from_millis(250) {
            flush(st, app);
        } else {
            ui.s.needs_redraw = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curva_em_cache_reutiliza_e_invalida_por_chave() {
        let mut p = Profile::parse("Filter 1: ON PK Fc 1000 Hz Gain 6 dB Q 1.5\n").unwrap();
        let mut cache: Option<CurveCache> = None;
        let c1 = eval_curve_cache(&mut cache, &p, 1, 0, "", 48_000.0);
        assert_eq!(c1.points.len(), CURVE_STEPS + 1);
        assert!((c1.peak_db - 6.0).abs() < 0.15);

        // Mesma chave (gen=1, ch=0, rate=48000): mantém o cache intacto mesmo se `p` não mudou.
        let p_other = Profile::default();
        let c_hit = eval_curve_cache(&mut cache, &p_other, 1, 0, "", 48_000.0);
        assert!((c_hit.peak_db - 6.0).abs() < 0.15, "deveria reutilizar cache");

        // Mudou a geração -> recalcula.
        p.preamp_db = -3.0;
        let c2 = eval_curve_cache(&mut cache, &p, 2, 0, "", 48_000.0);
        assert!((c2.peak_db - 3.0).abs() < 0.15);

        // Mudou a taxa -> recalcula.
        let c3 = eval_curve_cache(&mut cache, &p, 2, 0, "", 96_000.0);
        assert_eq!(c3.rate_hz, 96_000);
    }

    #[test]
    fn bandas_e_tipos_rbj_completos() {
        assert_eq!(MAX_BANDS, 24);
        assert_eq!(KINDS.len(), 10);
        assert!(has_gain(Kind::Peak));
        assert!(has_gain(Kind::LowShelf6dB));
        assert!(has_gain(Kind::HighShelf6dB));
        assert!(!has_gain(Kind::Notch));
        assert!(!has_gain(Kind::BandPass));
        assert!(!has_gain(Kind::AllPass));
        assert!(!has_q(Kind::LowShelf6dB));
        assert!(!has_q(Kind::HighShelf6dB));
        assert!(has_q(Kind::Notch));
    }
}

use super::*;
use super::picker::{self, Target as Pick};
use crate::config::HdrProfile;
use crate::sys::autohdr::{self, ExtraConfig};
use crate::sys::hdr::{self as syshdr, Edid, Info, Light, Profile, Screen};
use crate::sys::hdrcal::{self, Phase, Spec, Start, Target};
use crate::sys::inject::{Hdr, Scan};
use crate::sys::patterns::{Measured, WINDOWS};

const ROW: f32 = 28.0;

static DUAL_NOTICE: std::sync::Mutex<Option<&'static str>> = std::sync::Mutex::new(None);

thread_local! {
    /// Sub-aba da página HDR: 0 HDR por jogo, 1 Calibração & Perfis, 2 Tela, EDID & Som.
    static TAB: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static PICK: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
    static EXTRA_CACHE: std::cell::RefCell<Option<(ExtraConfig, std::time::Instant)>> = const { std::cell::RefCell::new(None) };
    static EXTRA_PENDING: std::cell::RefCell<(Option<std::time::Instant>, Option<ExtraConfig>)> = const { std::cell::RefCell::new((None, None)) };
    static ICC_CACHE: std::cell::RefCell<Option<(Vec<String>, std::time::Instant)>> = const { std::cell::RefCell::new(None) };
}

fn cached_extra() -> ExtraConfig {
    if let Some(pending) = EXTRA_PENDING.with(|p| p.borrow().1.clone()) {
        return pending;
    }
    EXTRA_CACHE.with(|c| {
        let mut r = c.borrow_mut();
        if let Some((cfg, _)) = r.as_ref().filter(|(_, t)| t.elapsed().as_secs() < 2) {
            return cfg.clone();
        }
        let fresh = autohdr::load_extra();
        *r = Some((fresh.clone(), std::time::Instant::now()));
        fresh
    })
}

fn store_extra(cfg: ExtraConfig) {
    EXTRA_PENDING.with(|p| {
        let mut st = p.borrow_mut();
        st.1 = None;
        st.0 = Some(std::time::Instant::now());
    });
    autohdr::save_extra(&cfg);
    EXTRA_CACHE.with(|c| *c.borrow_mut() = Some((cfg, std::time::Instant::now())));
}

fn queue_extra_save(cfg: ExtraConfig) {
    EXTRA_CACHE.with(|c| *c.borrow_mut() = Some((cfg.clone(), std::time::Instant::now())));
    EXTRA_PENDING.with(|p| p.borrow_mut().1 = Some(cfg));
}

fn flush_extra_save(dragging: bool) {
    EXTRA_PENDING.with(|p| {
        let mut st = p.borrow_mut();
        let ready = st.0.is_none_or(|t| t.elapsed().as_millis() >= 250 || !dragging);
        if ready {
            if let Some(cfg) = st.1.take() {
                autohdr::save_extra(&cfg);
                st.0 = Some(std::time::Instant::now());
                EXTRA_CACHE.with(|c| *c.borrow_mut() = Some((cfg, std::time::Instant::now())));
            }
        }
    });
}

fn cached_icc_profiles() -> Vec<String> {
    ICC_CACHE.with(|c| {
        let mut r = c.borrow_mut();
        if let Some((list, _)) = r.as_ref().filter(|(_, t)| t.elapsed().as_secs() < 10) {
            return list.clone();
        }
        let fresh = syshdr::list_color_profiles();
        *r = Some((fresh.clone(), std::time::Instant::now()));
        fresh
    })
}

fn nits(v: f32) -> String {
    if v <= 0.0 {
        return "—".to_string();
    }
    let s = match v {
        v if v >= 10.0 => format!("{v:.0}"),
        v if v >= 0.1 => format!("{v:.2}"),
        v => format!("{v:.4}"),
    };
    s.replace('.', crate::i18n::comma())
}

fn kv(ui: &Ui, r: Rect, y: f32, label: &str, value: &str, color: Color) {
    ui.kv_row(rect(r.x + 16.0, y, r.w - 32.0, ROW), label, value, color);
}

fn kv_tr(ui: &Ui, r: Rect, y: f32, label: &str, value: &str, color: Color) {
    let val = crate::i18n::tr(value);
    ui.kv_row(rect(r.x + 16.0, y, r.w - 32.0, ROW), label, &val, color);
}

fn screen_peak_nits(s: &Screen) -> Option<f32> {
    s.windows
        .map(|l| l.peak)
        .filter(|&v| v > 0.0)
        .or_else(|| s.profile.as_ref().map(|p| p.light.peak).filter(|&v| v > 0.0))
        .or_else(|| (s.mode == 2 && s.sdr_white > 0.0).then_some(s.sdr_white))
}

fn screen_card(ui: &Ui, r: Rect, s: &Screen) {
    ui.card_hero(r);
    let mut bx = r.right() - 16.0;
    if s.overridden {
        let ew = (measure_raw("EDID", 11.5, Weight::Semibold) + 18.0).max(28.0);
        if bx - ew > r.x + 80.0 {
            bx -= ew;
            ui.badge_raw(bx, r.y + 11.0, 22.0, "EDID", WARN);
            bx -= 6.0;
        }
    }
    if let Some(pk) = screen_peak_nits(s) {
        let pt = crate::i18n::tr("{} nits").replace("{}", &nits(pk));
        let pw = (measure_raw(&pt, 11.5, Weight::Semibold) + 18.0).max(28.0);
        if bx - pw > r.x + 80.0 {
            bx -= pw;
            ui.badge_raw(bx, r.y + 11.0, 22.0, &pt, ACCENT);
            bx -= 6.0;
        }
    }
    if s.acm_active {
        let aw = (measure_raw("ACM", 11.5, Weight::Semibold) + 18.0).max(28.0);
        if bx - aw > r.x + 80.0 {
            bx -= aw;
            ui.badge_raw(bx, r.y + 11.0, 22.0, "ACM", ACCENT);
            bx -= 6.0;
        }
    }
    let (hdr_lbl, hdr_col) = match s.mode {
        2 => ("HDR ligado", OK),
        1 => ("ACM / Cor ampla", ACCENT),
        _ if s.hdr_support => ("HDR desligado", MUTED),
        _ => ("Sem suporte a HDR", WARN),
    };
    let hw = (measure_raw(&crate::i18n::tr(hdr_lbl), 11.5, Weight::Semibold) + 18.0).max(28.0);
    if bx - hw > r.x + 80.0 {
        bx -= hw;
        ui.badge(bx, r.y + 11.0, 22.0, hdr_lbl, hdr_col);
        bx -= 6.0;
    }
    ui.title(rect(r.x + 16.0, r.y + 12.0, (bx - (r.x + 16.0) - 8.0).max(50.0), 22.0), "Tela");
    let y = r.y + 44.0;
    let (mode, color) = match s.mode {
        2 => ("HDR ligado", OK),
        1 => ("ACM ativo (WCG / SDR gerenciado)", ACCENT),
        _ if s.hdr_support => ("HDR desligado", TEXT),
        _ => ("Sem suporte a HDR", MUTED),
    };
    kv_tr(ui, r, y, "Modo", mode, color);
    kv(ui, r, y + ROW, "Nome", &s.name, TEXT);
    let hz = format!("{:.2}", s.hz).replace('.', crate::i18n::comma());
    kv(ui, r, y + ROW * 2.0, "Imagem", &format!("{} × {} · {hz} Hz", s.size.0, s.size.1), TEXT);
    let bits_v = crate::i18n::tr("{} bits").replace("{}", &s.bits.to_string());
    kv(ui, r, y + ROW * 3.0, "Profundidade", &bits_v, TEXT);
    let (acm_txt, acm_col) = if s.acm_active {
        ("Ativo (Win11 24H2+ WCG)", ACCENT)
    } else if s.acm_supported {
        ("Disponível (desligado)", TEXT2)
    } else {
        ("Indisponível", MUTED)
    };
    kv_tr(ui, r, y + ROW * 4.0, "ACM (Win11)", acm_txt, acm_col);
    if s.mode == 2 {
        let sdr_v = crate::i18n::tr("{} nits").replace("{}", &nits(s.sdr_white));
        kv(ui, r, y + ROW * 5.0, "Brilho do SDR", &sdr_v, TEXT);
    }
}

fn close(a: [[f32; 2]; 3], b: [[f32; 2]; 3]) -> bool {
    a.iter().flatten().zip(b.iter().flatten()).all(|(x, y)| (x - y).abs() < 0.01)
}

fn profile_card(ui: &Ui, r: Rect, s: &Screen) {
    if s.profile.is_some() {
        ui.card_on(r);
    } else {
        ui.card(r);
    }
    let mut bx = r.right() - 16.0;
    let edid = s.hardware.as_ref().or(s.active.as_ref());
    if let Some(p) = &s.profile {
        if edid.is_some_and(|e| !close(p.primaries, e.primaries)) {
            let aw = (measure_raw(&crate::i18n::tr("Atenção"), 11.5, Weight::Semibold) + 18.0).max(28.0);
            if bx - aw > r.x + 140.0 {
                bx -= aw;
                ui.badge(bx, r.y + 11.0, 22.0, "Atenção", WARN);
                bx -= 6.0;
            }
        }
        let pt = crate::i18n::tr("{} nits").replace("{}", &nits(p.light.peak));
        let pw = (measure_raw(&pt, 11.5, Weight::Semibold) + 18.0).max(28.0);
        if bx - pw > r.x + 140.0 {
            bx -= pw;
            ui.badge_raw(bx, r.y + 11.0, 22.0, &pt, ACCENT);
            bx -= 6.0;
        }
    }
    ui.title(rect(r.x + 16.0, r.y + 12.0, (bx - (r.x + 16.0) - 8.0).max(80.0), 22.0), "Perfil de calibração");
    let y = r.y + 44.0;
    let Some(p) = &s.profile else {
        ui.c.text_wrap(rect(r.x + 16.0, y + 6.0, r.w - 32.0, 44.0), "Nenhum perfil de calibração ativo nesta tela.", 13.0, MUTED, Weight::Regular);
        return;
    };
    kv(ui, r, y, "Arquivo", &p.name, TEXT);
    kv(ui, r, y + ROW, "Data", &p.date, TEXT);
    let sat = match p.saturation {
        Some(v) if v < 0.01 => (crate::i18n::tr("Neutra").into_owned(), TEXT),
        Some(v) => (crate::i18n::tr("Reforço de {}%").replace("{}", &format!("{:.0}", v * 100.0)), WARN),
        None => (crate::i18n::tr("Matriz própria").into_owned(), TEXT),
    };
    kv(ui, r, y + ROW * 2.0, "Saturação", &sat.0, sat.1);
    kv_tr(ui, r, y + ROW * 3.0, "Curva", if p.neutral_curve { "Neutra" } else { "Corrigida" }, TEXT);
    let (text, color) = match edid {
        Some(e) if close(p.primaries, e.primaries) => ("Conferem com a tela", OK),
        Some(_) => ("Não conferem com a tela", WARN),
        None => ("Sem ficha para comparar", MUTED),
    };
    kv_tr(ui, r, y + ROW * 4.0, "Cores primárias", text, color);
}

fn light_row(ui: &Ui, r: Rect, y: f32, label: &str, l: Option<Light>, note: &str, highlight: bool) {
    let (x, w) = (r.x + 16.0, r.w - 32.0);
    let col = |i: f32| rect(x + w * 0.44 + i * w * 0.185, y, w * 0.175, ROW);
    let lbl_col = if highlight { ACCENT } else { TEXT2 };
    let val_wt = if highlight { Weight::Semibold } else { Weight::Regular };
    ui.c.text_fit(rect(x, y, w * 0.43, ROW), label, 12.5, lbl_col, Align::Left, val_wt);
    match l {
        Some(l) => {
            ui.c.text_fit_raw(col(0.0), &nits(l.peak), 12.5, TEXT, Align::Right, val_wt);
            ui.c.text_fit_raw(col(1.0), &nits(l.full), 12.5, TEXT, Align::Right, val_wt);
            ui.c.text_fit_raw(col(2.0), &nits(l.black), 12.5, TEXT, Align::Right, val_wt);
        }
        None => ui.c.text_fit(rect(x + w * 0.44, y, w * 0.56, ROW), note, 12.5, MUTED, Align::Left, Weight::Regular),
    }
    ui.c.line(x, y + ROW - 0.5, x + w, y + ROW - 0.5, LINE.alpha(0.55), 1.0);
}

fn light_card(ui: &Ui, r: Rect, s: &Screen) {
    ui.card(r);
    ui.title(rect(r.x + 16.0, r.y + 12.0, r.w - 32.0, 22.0), "Brilho declarado, em nits");
    let edid_meta = s.hardware.as_ref().or(s.active.as_ref());
    let eotf_note = match edid_meta.map(|e| (e.pq_eotf, e.hlg_eotf)) {
        Some((true, true)) => " · CTA-861.3: PQ (HDR10) + HLG",
        Some((true, false)) => " · CTA-861.3: PQ (HDR10)",
        Some((false, true)) => " · CTA-861.3: HLG",
        _ => "",
    };
    let sub = format!("Comparativo entre EDID físico (NVIDIA/AMD/Intel), perfil ICC/MHC2 e API do Windows{eotf_note}");
    ui.c.text_fit_raw(rect(r.x + 16.0, r.y + 34.0, r.w - 32.0, 18.0), &sub, 12.0, MUTED, Align::Left, Weight::Regular);
    let (x, w) = (r.x + 16.0, r.w - 32.0);
    let head_y = r.y + 56.0;
    ui.c.text_fit(rect(x, head_y, w * 0.43, 20.0), "Origem", 11.5, MUTED, Align::Left, Weight::Semibold);
    for (i, head) in ["Pico", "Tela cheia", "Preto"].iter().enumerate() {
        let c = rect(x + w * 0.44 + i as f32 * w * 0.185, head_y, w * 0.175, 20.0);
        ui.c.text_fit(c, head, 11.5, MUTED, Align::Right, Weight::Semibold);
    }
    ui.c.line(x, head_y + 21.0, x + w, head_y + 21.0, BORDER, 1.0);
    let y = head_y + 24.0;
    let hw_lbl = if s.edid_source.is_empty() { "Ficha física enviada pela tela" } else { s.edid_source };
    light_row(ui, r, y, hw_lbl, s.hardware.as_ref().and_then(|e| e.light), "Bloco HDR não declarado no EDID", false);
    let name = if s.overridden { "Override de EDID em uso" } else { "Ficha em uso no Windows" };
    light_row(ui, r, y + ROW, name, s.active.as_ref().and_then(|e| e.light), "Não informado", false);
    light_row(ui, r, y + ROW * 2.0, "Perfil de calibração", s.profile.as_ref().map(|p| p.light), "Sem perfil", false);
    let dv = s.hardware.as_ref().or(s.active.as_ref()).and_then(|e| e.dv.as_ref()).and_then(|d| d.light);
    light_row(ui, r, y + ROW * 3.0, "Bloco Dolby Vision", dv, "Não declarado", false);
    light_row(ui, r, y + ROW * 4.0, "O que o Windows informa aos jogos agora", s.windows, "Não informado", true);
}

fn dv_card(ui: &Ui, r: Rect, info: &Info, s: &Screen) {
    ui.card(r);
    ui.title(rect(r.x + 16.0, r.y + 12.0, r.w - 32.0, 22.0), "Dolby Vision");
    let y = r.y + 44.0;
    let dv = s.hardware.as_ref().or(s.active.as_ref()).and_then(|e| e.dv.as_ref());
    kv_tr(ui, r, y, "A tela declara", if dv.is_some() { "Sim" } else { "Não" }, TEXT);
    let modes = match dv.and_then(|d| d.interface) {
        Some(0) => "Guiado pela tela",
        Some(1) => "Baixa latência 4:2:2",
        Some(2) => "Guiado pela tela e baixa latência 4:2:2",
        Some(_) => "Guiado pela tela e baixa latência 4:4:4",
        None => "—",
    };
    kv_tr(ui, r, y + ROW, "Modos", modes, TEXT);
    let flavor = match s.hdr_flavor {
        Some(1) => "HDR10",
        Some(2) => "Dolby Vision",
        Some(_) => "Outro valor",
        None => "Sem valor salvo",
    };
    kv_tr(ui, r, y + ROW * 2.0, "HDR salvo no Windows", flavor, TEXT);
    kv_tr(ui, r, y + ROW * 3.0, "Extensão da Store", if info.dv_app { "Instalada" } else { "Não instalada" }, TEXT);
}

fn formats(e: &Edid) -> String {
    e.audio.iter().map(|(name, ch)| format!("{name} {ch}")).collect::<Vec<_>>().join(" · ")
}

fn sound_card(ui: &mut Ui, app: &App, r: Rect, info: &Info, s: &Screen) {
    ui.card(r);
    let (running, failed, measured) = {
        let st = app.sync.lock().unwrap();
        (st.running, st.failed, st.results.clone())
    };
    let btn_w = 132.0;
    ui.title(rect(r.x + 16.0, r.y + 12.0, (r.w - btn_w - 44.0).max(80.0), 22.0), "Som");
    let label = if running { "Medindo…" } else { "Medir atraso" };
    if ui.button_ex("hdr-sync", rect(r.right() - 16.0 - btn_w, r.y + 9.0, btn_w, 30.0), label, false, !running) {
        let format = match info.sound.as_ref().map(|o| o.spatial.as_str()) {
            Some("") | None => "Sem som espacial".to_string(),
            Some(v) => v.to_string(),
        };
        crate::sys::avsync::run(app.sync.clone(), s.gdi.clone(), format, s.hz, app.main.as_ref().map_or(0, |m| m.hwnd.0 as isize));
    }
    let mut y = r.y + 44.0;
    if failed {
        ui.c.text_fit(rect(r.x + 16.0, y, r.w - 32.0, 20.0), "Não consegui abrir o teste.", 12.0, WARN, Align::Left, Weight::Regular);
        y += 22.0;
    }
    match &info.sound {
        Some(o) => {
            kv(ui, r, y, "Saída padrão", &o.name, TEXT);
            let spatial = match o.spatial.as_str() {
                "" if o.spatial_support => crate::i18n::tr("Desligado").into_owned(),
                "" => crate::i18n::tr("Sem suporte").into_owned(),
                v => v.to_string(),
            };
            kv(ui, r, y + ROW, "Som espacial", &spatial, TEXT);
            let kind = crate::i18n::tr("{} canais · {} kHz")
                .replacen("{}", &o.channels.to_string(), 1)
                .replacen("{}", &(o.rate / 1000).to_string(), 1);
            kv(ui, r, y + ROW * 2.0, "Mistura do Windows", &kind, TEXT);
        }
        None => kv_tr(ui, r, y, "Saída padrão", "Não encontrada", MUTED),
    }
    kv_tr(ui, r, y + ROW * 3.0, "App Dolby Access", if info.dolby_app { "Instalado" } else { "Não instalado" }, TEXT);
    let list = s.hardware.as_ref().or(s.active.as_ref()).map(formats).unwrap_or_default();
    let text = if list.is_empty() { crate::i18n::tr("Não informado").into_owned() } else { list };
    kv(ui, r, y + ROW * 4.0, "Canais aceitos", &text, TEXT);
    for (i, (format, ms)) in measured.iter().enumerate() {
        kv(ui, r, y + ROW * 5.0 + i as f32 * ROW, "Atraso medido", &format!("{format}: {ms} ms"), ACCENT);
    }
}

fn profile_alerts(out: &mut Vec<String>, p: &Profile, e: Option<&Edid>) {
    if let Some(v) = p.saturation.filter(|v| *v >= 0.01) {
        out.push(format!("O perfil reforça a saturação em {:.0}% e isso vale para todo o conteúdo HDR, inclusive jogos com HDR próprio.", v * 100.0));
    }
    if e.is_some_and(|e| !close(p.primaries, e.primaries)) {
        out.push("As cores primárias do perfil não são as desta tela. Isso costuma vir de um perfil feito em outra tela, e os programas que leem esses dados recebem a informação errada.".to_string());
    }
}

fn alerts(info: &Info, s: &Screen) -> Vec<String> {
    let mut out = Vec::new();
    let edid = s.hardware.as_ref().or(s.active.as_ref());
    if s.acm_active {
        out.push("Gerenciamento Automático de Cores (ACM / WCG) do Windows 11 24H2+ está ativo em modo SDR. Ele garante precisão sRGB na área de trabalho, mas pode conflitar com perfis ICC externos ou limitar gama ampla; para calibrar ou jogar com pico HDR real, ative o HDR do Windows.".to_string());
    }
    if s.limited_by_policy {
        out.push("As configurações de HDR / Cor Avançada desta tela estão limitadas por política do Windows.".to_string());
    }
    if s.hdr_support && s.mode != 2 {
        out.push("O HDR está desligado. O perfil e o valor informado aos jogos mudam quando ele liga, então confira de novo com o HDR ligado.".to_string());
    }
    if let Some(p) = &s.profile {
        profile_alerts(&mut out, p, edid);
    }
    if s.overridden {
        let text = if s.hardware.is_some() {
            "Há um override de EDID nesta tela. O Windows usa os valores dele, não os que a tela envia."
        } else {
            "Há um override de EDID nesta tela, e esta placa não permite ler a ficha original."
        };
        out.push(text.to_string());
    }
    if edid.and_then(|e| e.dv.as_ref()).and_then(|d| d.interface).is_some_and(|i| i < 3) {
        out.push("A tela declara Dolby Vision, mas não o modo 4:4:4 de baixa latência. Segundo relatos, é isso que faz o Windows não mostrar a certificação Dolby Vision.".to_string());
    }
    let pcm = edid.map(|e| e.audio.iter().filter(|a| a.0 == "PCM").map(|a| a.1).max().unwrap_or(0)).unwrap_or(0);
    let spatial_off = info.sound.as_ref().is_some_and(|o| o.spatial.is_empty());
    if pcm == 2 && spatial_off {
        out.push("A tela só aceita PCM de 2 canais. Com o som espacial desligado, todo o som do PC sai em estéreo.".to_string());
    }
    out
}

const MODES: [(&str, &str); 6] = [("Jogo", "Jogo"), ("Filmmaker", "Filmmaker"), ("Cinema", "Cinema"), ("Padrão", "Padrao"), ("Vívido", "Vivido"), ("Outro", "Outro")];

fn target(s: &Screen) -> Target {
    Target { adapter: s.adapter, source: s.source }
}

fn start(app: &App, s: &Screen) {
    let active = s.profile.as_ref().map(|p| p.name.clone()).unwrap_or_default();
    let job = Start { gdi: s.gdi.clone(), active };
    hdrcal::begin(app.cal.clone(), job, app.main.as_ref().map_or(0, |m| m.hwnd.0 as isize));
}

const CAL_DESC: &str = "Você ajusta os padrões a olho e o Prisma grava o resultado como perfil de HDR. Antes de começar, deixe a TV no modo de imagem em que você joga, desligue o mapeamento dinâmico (use HGIG se houver), desligue a luz noturna do Windows e deixe a sala como quando você joga. Leva cerca de 5 minutos e abre em tela cheia.";

fn start_card(ui: &mut Ui, app: &mut App, r: Rect, s: &Screen, err: Option<&str>) {
    ui.card_hero(r);
    let (st_lbl, st_col) = if s.mode == 2 { ("HDR ligado", OK) } else { ("HDR desligado", WARN) };
    let sbw = (measure_raw(&crate::i18n::tr(st_lbl), 11.5, Weight::Semibold) + 18.0).max(28.0);
    let title_w = (r.w - 32.0 - sbw - 10.0).max(120.0);
    ui.title(rect(r.x + 16.0, r.y + 12.0, title_w, 22.0), "Calibração própria");
    let tx_end = r.x + 16.0 + measure("Calibração própria", 15.0, Weight::Semibold, None).0 + 10.0;
    if tx_end + sbw <= r.right() - 16.0 {
        ui.badge(tx_end, r.y + 11.0, 22.0, st_lbl, st_col);
    }
    let desc_h = measure(CAL_DESC, 13.0, Weight::Regular, Some(r.w - 32.0)).1.ceil().max(42.0);
    ui.c.text_wrap(rect(r.x + 16.0, r.y + 42.0, r.w - 32.0, desc_h + 4.0), CAL_DESC, 13.0, TEXT2, Weight::Regular);
    let mut y = r.y + 42.0 + desc_h + 12.0;
    if let Some(e) = err {
        let bh = Ui::banner_h(r.w - 32.0, "", e);
        ui.banner(rect(r.x + 16.0, y, r.w - 32.0, bh), "", e, WARN);
        y += bh + 10.0;
    }
    ui.c.text_fit(rect(r.x + 16.0, y, 152.0, 36.0), "Modo de imagem da TV", 13.0, MUTED, Align::Left, Weight::Regular);
    let names: Vec<String> = MODES.iter().map(|m| m.0.to_string()).collect();
    let mut sel = app.hdr_mode;
    if ui.select("hdr-mode", rect(r.x + 172.0, y, 196.0, 36.0), &names, &mut sel) {
        app.hdr_mode = sel;
    }
    if s.mode == 2 {
        if ui.button_prism("hdr-start", rect(r.right() - 216.0, y, 200.0, 36.0), "Começar calibração", true) {
            start(app, s);
        }
    } else {
        ui.c.text_fit(rect(r.x + 378.0, y, (r.right() - 16.0 - (r.x + 378.0)).max(120.0), 36.0), "Ligue o HDR para calibrar.", 13.0, WARN, Align::Right, Weight::Semibold);
    }
}

fn review_row(ui: &Ui, r: Rect, y: f32, label: &str, value: f32) {
    let val = crate::i18n::tr("{} nits").replace("{}", &nits(value));
    kv(ui, r, y, label, &val, TEXT);
}

fn review_card(ui: &mut Ui, app: &mut App, r: Rect, s: &Screen, m: Measured) {
    ui.card_hero(r);
    let (peak, full) = (m.windows[1], m.windows[4]);
    let honest = peak < hdrcal::HONEST_LIMIT && full < hdrcal::HONEST_LIMIT;
    let (b_lbl, b_col) = if honest { ("Corte nítido (HGIG)", OK) } else { ("Atenção", WARN) };
    let bw = (measure_raw(&crate::i18n::tr(b_lbl), 11.5, Weight::Semibold) + 18.0).max(28.0);
    ui.title(rect(r.x + 16.0, r.y + 12.0, (r.w - 40.0 - bw).max(120.0), 22.0), "Resultado da calibração");
    let mode_sub = crate::i18n::tr("Padrões PQ 10 bits medidos a olho · Modo {}").replace("{}", &crate::i18n::tr(MODES[app.hdr_mode].0));
    ui.c.text_fit_raw(rect(r.x + 16.0, r.y + 34.0, (r.w - 40.0 - bw).max(120.0), 18.0), &mode_sub, 12.0, MUTED, Align::Left, Weight::Regular);
    ui.badge(r.right() - 16.0 - bw, r.y + 13.0, 22.0, b_lbl, b_col);

    let half = rect(r.x, r.y, r.w / 2.0, r.h);
    let side = rect(r.x + r.w / 2.0, r.y, r.w / 2.0, r.h);
    let y = r.y + 60.0;
    review_row(ui, half, y, "Preto", m.black);
    for (i, w) in WINDOWS.iter().enumerate() {
        let lbl = crate::i18n::tr("Pico em {}% da tela").replace("{}", &w.to_string());
        review_row(ui, half, y + ROW * (i + 1) as f32, &lbl, m.windows[i]);
    }
    for (i, name) in ["Vermelho", "Verde", "Azul"].iter().enumerate() {
        review_row(ui, side, y + ROW * i as f32, name, m.channels[i]);
    }
    let current = s.profile.as_ref().and_then(|p| p.saturation).unwrap_or(0.0);
    let keep = current >= 0.01;
    let mut options = vec!["Saturação neutra".to_string()];
    if keep {
        options.push(format!("Manter reforço de {:.0}%", current * 100.0));
    }
    let mut sel = app.hdr_keep_sat.min(options.len() - 1);
    ui.c.text_fit(rect(side.x + 16.0, y + ROW * 3.0 + 10.0, side.w - 32.0, 18.0), "Saturação do perfil MHC2", 12.0, TEXT2, Align::Left, Weight::Regular);
    if ui.select("hdr-sat", rect(side.x + 16.0, y + ROW * 3.0 + 30.0, side.w - 32.0, 36.0), &options, &mut sel) {
        app.hdr_keep_sat = sel;
    }

    let foot_y = r.bottom() - 52.0;
    ui.c.line(r.x + 16.0, foot_y - 8.0, r.right() - 16.0, foot_y - 8.0, LINE, 1.0);
    if !honest {
        let text = "A forma não sumiu antes de 4000 nits: a TV está suavizando em vez de cortar, e o resultado não é confiável. Desligue o mapeamento dinâmico ou use HGIG e repita.";
        ui.banner(rect(r.x + 16.0, foot_y - 4.0, (r.w - 156.0).max(120.0), 46.0), "", text, WARN);
    } else if ui.button_prism("hdr-save", rect(r.right() - 336.0, foot_y, 196.0, 36.0), "Salvar e ativar", true) {
        let e = s.hardware.as_ref().or(s.active.as_ref());
        let spec = Spec {
            file: hdrcal::file_name(MODES[app.hdr_mode].1),
            light: Light { peak, full: full.min(peak), black: m.black },
            primaries: e.map(|e| e.primaries).unwrap_or_default(),
            saturation: if sel == 1 { current } else { 0.0 },
        };
        hdrcal::save(app.cal.clone(), spec, target(s), s.gdi.clone(), app.main.as_ref().map_or(0, |m| m.hwnd.0 as isize));
    }
    if ui.button("hdr-drop", rect(r.right() - 124.0, foot_y, 108.0, 36.0), "Descartar", false) {
        hdrcal::discard(&app.cal);
    }
}

fn saved_card(ui: &mut Ui, app: &mut App, r: Rect, s: &Screen, list: &[HdrProfile], previous: &str) {
    ui.card(r);
    ui.title(rect(r.x + 16.0, r.y + 12.0, r.w * 0.5, 22.0), "Perfis do Prisma");
    ui.c.text_fit_raw(rect(r.x + r.w * 0.5, r.y + 14.0, r.w * 0.5 - 16.0, 18.0), &s.name, 12.0, MUTED, Align::Right, Weight::Regular);
    let active = s.profile.as_ref().map_or("", |p| p.name.as_str());
    let old = !previous.is_empty() && !previous.eq_ignore_ascii_case(active);
    let mut y = r.y + 44.0;
    if list.is_empty() && !old {
        ui.c.text_fit(rect(r.x + 16.0, y, r.w - 32.0, 24.0), "Nenhuma calibração salva para esta tela ainda.", 13.0, MUTED, Align::Left, Weight::Regular);
        return;
    }
    let mut pick = None;
    for (i, p) in list.iter().enumerate() {
        let is_active = p.file.eq_ignore_ascii_case(active);
        let row_r = rect(r.x + 16.0, y, r.w - 32.0, 42.0);
        if is_active {
            ui.card_on(row_r);
        } else if ui.is_hover(row_r) {
            ui.c.round(row_r, 9.0, CARD2);
            ui.c.round_line(row_r, 9.0, BORDER2, 1.0);
        } else {
            ui.c.round(row_r, 9.0, BG);
            ui.c.round_line(row_r, 9.0, LINE, 1.0);
        }
        ui.c.text_fit(rect(row_r.x + 12.0, row_r.y, 140.0, row_r.h), &p.mode, 13.5, TEXT, Align::Left, Weight::Semibold);
        let text = format!("Pico {} · Tela cheia {} · Preto {}", nits(p.peak), nits(p.full), nits(p.black));
        ui.c.text_fit(rect(row_r.x + 156.0, row_r.y, (row_r.w - 280.0).max(80.0), row_r.h), &text, 12.5, TEXT2, Align::Left, Weight::Regular);
        if is_active {
            let bw = (measure_raw(&crate::i18n::tr("Ativo"), 11.5, Weight::Semibold) + 18.0).max(28.0);
            ui.badge(row_r.right() - 12.0 - bw, row_r.y + 10.0, 22.0, "Ativo", OK);
        } else if ui.button(&format!("hdr-use{i}"), rect(row_r.right() - 108.0, row_r.y + 5.0, 96.0, 32.0), "Ativar", false) {
            pick = Some(p.file.clone());
        }
        y += 48.0;
    }
    if old {
        ui.c.line(r.x + 16.0, y + 2.0, r.right() - 16.0, y + 2.0, LINE, 1.0);
        let fy = y + 10.0;
        ui.c.text_fit(rect(r.x + 16.0, fy, r.w - 150.0, 32.0), &format!("Perfil anterior: {previous}"), 12.5, MUTED, Align::Left, Weight::Regular);
        if ui.button("hdr-prev", rect(r.right() - 124.0, fy, 108.0, 32.0), "Voltar", false) {
            pick = Some(previous.to_string());
        }
    }
    if let Some(file) = pick {
        if !hdrcal::activate(target(s), &file) {
            app.toast.info("O Windows não aceitou o perfil.");
        }
        app.load_hdr();
    }
}

/// Cartão de Perfil Duplo ("Trabalho SDR Preciso <-> Jogo HDR Calibrado") persistido em `hdr_extra.ini`.
fn dual_profile_card(ui: &mut Ui, app: &mut App, r: Rect, s: &Screen) {
    ui.card(r);
    let mut extra = cached_extra();
    let mut dirty = false;
    let bw_lbl = if extra.dual_enabled { ("Automático", OK) } else { ("Manual", MUTED) };
    let bw = (measure_raw(&crate::i18n::tr(bw_lbl.0), 11.5, Weight::Semibold) + 18.0).max(28.0);
    ui.title(rect(r.x + 16.0, r.y + 12.0, (r.w - 40.0 - bw).max(120.0), 22.0), "Perfil Duplo (Trabalho SDR ↔ Jogo HDR)");
    ui.badge(r.right() - 16.0 - bw, r.y + 12.0, 22.0, bw_lbl.0, bw_lbl.1);
    ui.c.text_fit(
        rect(r.x + 16.0, r.y + 34.0, r.w - 32.0, 18.0),
        "Vincula um perfil SDR sRGB/P3 preciso para trabalho e um perfil HDR MHC2 calibrado para jogos.",
        12.0,
        MUTED,
        Align::Left,
        Weight::Regular,
    );

    let mut y = r.y + 58.0;
    let mut en = extra.dual_enabled;
    if ui.switch("hdr-dual-on", rect(r.x + 16.0, y, r.w - 32.0, 28.0), "Trocar automaticamente ao abrir e fechar jogos pelo Prisma", &mut en) {
        extra.dual_enabled = en;
        extra.dual_screen = s.name.clone();
        dirty = true;
    }
    y += 36.0;

    let mut profiles = vec!["(Manter atual)".to_string()];
    for p in &app.cfg.hdr_profiles {
        if !profiles.iter().any(|x| x.eq_ignore_ascii_case(&p.file)) {
            profiles.push(p.file.clone());
        }
    }
    for f in cached_icc_profiles() {
        if !profiles.iter().any(|x| x.eq_ignore_ascii_case(&f)) {
            profiles.push(f);
        }
    }
    if !extra.dual_sdr_profile.is_empty() && !profiles.iter().any(|x| x.eq_ignore_ascii_case(&extra.dual_sdr_profile)) {
        profiles.push(extra.dual_sdr_profile.clone());
    }
    if !extra.dual_hdr_profile.is_empty() && !profiles.iter().any(|x| x.eq_ignore_ascii_case(&extra.dual_hdr_profile)) {
        profiles.push(extra.dual_hdr_profile.clone());
    }

    let cw = (r.w - 44.0) / 2.0;
    ui.c.text_fit(rect(r.x + 16.0, y, cw, 18.0), "Trabalho SDR (.icc sRGB/P3)", 12.0, TEXT2, Align::Left, Weight::Regular);
    ui.c.text_fit(rect(r.x + 28.0 + cw, y, cw, 18.0), "Jogo HDR (MHC2 .icc calibrado)", 12.0, TEXT2, Align::Left, Weight::Regular);
    y += 20.0;

    let mut sdr_sel = if extra.dual_sdr_profile.is_empty() {
        0
    } else {
        profiles.iter().position(|p| p.eq_ignore_ascii_case(&extra.dual_sdr_profile)).unwrap_or(0)
    };
    if ui.select("hdr-dual-sdr", rect(r.x + 16.0, y, cw, 34.0), &profiles, &mut sdr_sel) {
        extra.dual_sdr_profile = if sdr_sel == 0 { String::new() } else { profiles[sdr_sel].clone() };
        extra.dual_screen = s.name.clone();
        dirty = true;
    }

    let mut hdr_sel = if extra.dual_hdr_profile.is_empty() {
        0
    } else {
        profiles.iter().position(|p| p.eq_ignore_ascii_case(&extra.dual_hdr_profile)).unwrap_or(0)
    };
    if ui.select("hdr-dual-hdr", rect(r.x + 28.0 + cw, y, cw, 34.0), &profiles, &mut hdr_sel) {
        extra.dual_hdr_profile = if hdr_sel == 0 { String::new() } else { profiles[hdr_sel].clone() };
        extra.dual_screen = s.name.clone();
        dirty = true;
    }
    y += 44.0;

    let sdr_active = s.sdr_profile.as_deref().unwrap_or("padrão do Windows");
    ui.c.text_fit_raw(
        rect(r.x + 16.0, y + 6.0, (r.w - 392.0).max(100.0), 22.0),
        &format!("Perfil SDR atual: {sdr_active}"),
        12.0,
        MUTED,
        Align::Left,
        Weight::Regular,
    );
    let mut trigger: Option<bool> = None;
    if ui.button("hdr-dual-go-sdr", rect(r.right() - 364.0, y, 168.0, 34.0), "Ativar Trabalho SDR", false) {
        trigger = Some(false);
    }
    if ui.button_prism("hdr-dual-go-hdr", rect(r.right() - 186.0, y, 170.0, 34.0), "Ativar Jogo HDR", true) {
        trigger = Some(true);
    }
    if dirty {
        store_extra(extra.clone());
    }
    if let Some(want_hdr) = trigger {
        let gdi = s.gdi.clone();
        let sdr_p = extra.dual_sdr_profile.clone();
        let hdr_p = extra.dual_hdr_profile.clone();
        let shared = app.hdr.clone();
        let hwnd = app.main.as_ref().map_or(0, |m| m.hwnd.0 as isize);
        app.toast.info(if want_hdr { "Ativando Jogo HDR Calibrado…" } else { "Ativando Trabalho SDR Preciso…" });
        std::thread::spawn(move || {
            let ok = hdrcal::apply_dual_mode(&gdi, want_hdr, &sdr_p, &hdr_p);
            if !ok {
                *DUAL_NOTICE.lock().unwrap_or_else(|e| e.into_inner()) = Some(if want_hdr {
                    "Não foi possível ativar o Jogo HDR / perfil escolhido nesta tela."
                } else {
                    "Não foi possível ativar o Trabalho SDR / perfil escolhido nesta tela."
                });
            }
            syshdr::load(shared, hwnd);
        });
    }
    if let Some(msg) = DUAL_NOTICE.lock().unwrap_or_else(|e| e.into_inner()).take() {
        app.toast.info(msg);
    }
}

/// Ajustes ao vivo: nome, mínimo e máximo. A posição é o número do ajuste fino gravado (`HdrGame::tune`):
/// ajuste novo entra no fim.
pub const KNOBS: [(&str, f32, f32); 8] = [("Pico", 200.0, 4000.0), ("Paper white", 80.0, 400.0), ("Gama", 1.8, 2.6), ("Saturação", 0.5, 1.5), ("Realce dos claros", 0.0, 2.0), ("Preto", 0.0, 1.0), ("Brilho da interface", 0.0, 400.0), ("Contraste", -0.5, 0.5)];

/// Jogo mostrado na lista suspensa: o último escolhido, ou o que acabou de entrar.
fn chosen(app: &App) -> Option<usize> {
    let n = app.cfg.hdr_games.len();
    let (i, seen) = PICK.get();
    let i = if n > seen { n - 1 } else { i.min(n.saturating_sub(1)) };
    PICK.set((i, n));
    (n > 0).then_some(i)
}

/// Anti-cheat e jogo da Steam lidos uma vez por jogo: as buscas olham pastas inteiras.
fn game_facts(path: &str) -> (bool, Option<String>) {
    thread_local!(static SEEN: std::cell::RefCell<std::collections::HashMap<String, (bool, Option<String>)>> = Default::default());
    SEEN.with(|m| m.borrow_mut().entry(path.to_string()).or_insert_with(|| (crate::meter::anti_cheat(path), crate::sys::stores::steam_app_id(std::path::Path::new(path)))).clone())
}

pub(crate) fn knob(h: &mut Hdr, i: usize) -> &mut f32 {
    match i {
        0 => &mut h.peak,
        1 => &mut h.paper,
        2 => &mut h.gamma,
        3 => &mut h.sat,
        4 => &mut h.boost,
        5 => &mut h.black,
        6 => &mut h.ui,
        _ => &mut h.contrast,
    }
}

/// O quanto o Automático saiu da base, com sinal.
fn delta_text(i: usize, d: f32) -> String {
    let a = d.abs();
    let v = match i {
        0 | 1 | 6 => format!("{a:.0}"),
        2 => format!("{a:.2}"),
        3 | 7 => format!("{:.0}%", a * 100.0),
        4 => format!("{a:.1}x"),
        _ => format!("{a:.2}"),
    };
    format!("{}{v}", if d > 0.0 { "+" } else { "−" })
}

/// Uma linha com o que o Analisar mediu (aba e menu dentro do jogo).
pub(crate) fn scan_text(s: &Scan) -> String {
    if s.mode == 0 {
        return format!("Análise do SDR do jogo: {:.0}% da cena em branco de papel ou acima", s.white * 100.0);
    }
    let base = format!("Análise do HDR do jogo: pico {} nits, preto {} nits", nits(s.peak), nits(s.black));
    if s.ui > 0.0 {
        format!("{base}, interface {} nits", nits(s.ui))
    } else {
        base
    }
}

fn knob_text(i: usize, v: f32) -> String {
    match i {
        0 | 1 => format!("{v:.0} nits"),
        2 => format!("{v:.2}"),
        3 => format!("{:.0}%", v * 100.0),
        4 => format!("{v:.1}x"),
        5 => format!("{v:.2} nits"),
        7 => format!("{:+.0}%", v * 100.0),
        // Abaixo de 1 nit a interface fica junto com a cena.
        _ if v < 1.0 => crate::i18n::tr("Junto").into_owned(),
        _ => format!("{v:.0} nits"),
    }
}

/// Os ajustes do HDR do Prisma em `cols` colunas, 48 de altura por linha (aba HDR e menu dentro do
/// jogo); com `base` (Automático), o quanto cada um saiu dela embaixo do valor. `true` quando algum mudou.
pub fn knobs(ui: &mut Ui, id: &str, p: Rect, cols: usize, h: &mut Hdr, base: Option<Hdr>) -> bool {
    let cw = (p.w - 24.0 * (cols - 1) as f32) / cols as f32;
    let mut moved = false;
    for (k, (name, lo, hi)) in KNOBS.into_iter().enumerate() {
        let kx = p.x + (k % cols) as f32 * (cw + 24.0);
        let ky = p.y + (k / cols) as f32 * 48.0;
        let lbl_w = 136.0f32.min(cw * 0.38);
        let val_w = 88.0;
        ui.c.text_fit(rect(kx, ky, lbl_w, 30.0), name, 13.0, TEXT2, Align::Left, Weight::Regular);
        let v = knob(h, k);
        let mut t = ((*v - lo) / (hi - lo)).clamp(0.0, 1.0);
        if ui.slider(&format!("{id}-{k}"), rect(kx + lbl_w + 6.0, ky + 3.0, (cw - lbl_w - val_w - 12.0).max(50.0), 24.0), &mut t) {
            *v = lo + t * (hi - lo);
            moved = true;
        }
        ui.c.text_fit_raw(rect(kx + cw - val_w, ky, val_w, 30.0), &knob_text(k, *v), 13.0, TEXT, Align::Right, Weight::Semibold);
        if let Some(mut b) = base {
            let d = *v - *knob(&mut b, k);
            if d.abs() > 1e-3 {
                ui.c.text_fit_raw(rect(kx + cw - val_w, ky + 26.0, val_w, 18.0), &delta_text(k, d), 11.0, MUTED, Align::Right, Weight::Regular);
            }
        }
    }
    moved
}

/// Os modos de HDR que o jogo pode usar. Com HDR próprio sobra deixar o do jogo ou melhorar com o Prisma;
/// sem ele, os HDR que criam um. A escolha de antes (`current`) fica à vista mesmo fora da lista.
pub(super) fn mode_options(native: u8, current: u8) -> Vec<(u8, &'static str)> {
    let all: Vec<(u8, &str)> = autohdr::MODES.iter().filter(|m| m.0 != autohdr::RTX || autohdr::nvidia()).map(|m| (m.0, m.1)).collect();
    let mut modes: Vec<(u8, &str)> = if autohdr::has_native(native) {
        vec![(autohdr::DEFAULT, "Deixar nativo"), (autohdr::PRISMA, "Melhorar com o Prisma")]
    } else if autohdr::lacks_native(native) {
        all.iter().copied().filter(|m| [autohdr::AUTO, autohdr::AUTO10, autohdr::RTX, autohdr::PRISMA].contains(&m.0)).collect()
    } else {
        all.clone()
    };
    if let Some(m) = all.iter().find(|m| m.0 == current).filter(|_| !modes.iter().any(|m| m.0 == current)) {
        modes.insert(0, *m);
    }
    modes
}

const OTHER_FMT_MSG: &str = "Sem o HDR do Prisma na última abertura: outro mod trocou o formato da imagem (no ERR, o ForceHDR do ERSS). Desligue o HDR dele para usar o do Prisma.";
const AC_BLOCK_MSG: &str = "Bloqueado: este jogo tem anti-cheat, e o HDR do Prisma precisa entrar no jogo. Escolha Auto HDR ou RTX HDR, ou marque abaixo se você abre o jogo sem o anti-cheat.";
const AC_SWITCH_LBL: &str = "Abro sem o anti-cheat (offline, mods); com ele rodando, o Prisma não entra";

fn prisma_panel_h(app: &App, i: usize, panel_w: f32) -> f32 {
    let g = &app.cfg.hdr_games[i];
    let (anti_cheat, steam) = game_facts(&g.path);
    let inner_w = (panel_w - 32.0).max(200.0);
    let mut h = 14.0;
    if anti_cheat {
        if !g.ac_off {
            h += Ui::banner_h(inner_w, "", AC_BLOCK_MSG) + 10.0;
        }
        let sw_h = measure(AC_SWITCH_LBL, 13.5, Weight::Regular, Some((inner_w - 46.0).max(100.0))).1.ceil().max(26.0) + 10.0;
        h += sw_h + 10.0;
        if !g.ac_off {
            return h + 8.0;
        }
    } else {
        let how = if steam.is_some() {
            "Jogo da Steam: o botão Abrir com HDR abre o jogo com o HDR. Para abrir pela biblioteca da Steam, cole a linha abaixo em Propriedades > Opções de inicialização."
        } else {
            "Abra o jogo pelo botão Abrir com HDR, ou use a linha abaixo nas opções de inicialização do launcher."
        };
        h += measure(how, 12.5, Weight::Regular, Some(inner_w)).1.ceil().max(24.0) + 10.0;
    }
    if app.hdr_other_format.eq_ignore_ascii_case(&g.exe) {
        h += Ui::banner_h(inner_w, "", OTHER_FMT_MSG) + 10.0;
    }
    // Linha de mods ou comando Steam + botões
    h += if !g.mods.is_empty() { 58.0 } else if inner_w >= 650.0 { 42.0 } else { 80.0 };
    h += 12.0;
    // Automático/Manual + resultado da análise
    h += 42.0 + 12.0;
    // 8 sliders (4 linhas × 48 px)
    h += 192.0 + 14.0;
    // Motor HDR 10x (título 22 + 2 linhas de switches 64 + 1 linha de 2 sliders 52 + folga 14)
    h += 152.0;
    // Rodapé (Voltar ao automático + Menu dentro do jogo)
    h += 44.0 + 10.0;
    h
}

fn games_height(app: &App, w: f32) -> f32 {
    let mut h = 68.0;
    if !autohdr::global_on() {
        h += Ui::banner_h(w - 32.0, "", "O Auto HDR está desligado nas configurações do Windows: ligue lá para ele valer.") + 10.0;
    }
    let Some(i) = chosen(app) else {
        return h + 44.0;
    };
    h += 46.0 + 56.0 + 12.0;
    if app.cfg.hdr_games[i].mode == autohdr::PRISMA {
        h += prisma_panel_h(app, i, w - 32.0) + 14.0;
    }
    h + 10.0
}

fn games_card(ui: &mut Ui, app: &mut App, r: Rect, s: &Screen) {
    ui.card(r);
    let mut bx = r.right() - 134.0;
    if !autohdr::global_on() {
        let bw = (measure_raw(&crate::i18n::tr("Auto HDR desligado"), 11.5, Weight::Semibold) + 18.0).max(28.0);
        if bx - bw > r.x + 130.0 {
            bx -= bw;
            ui.badge(bx, r.y + 12.0, 22.0, "Auto HDR desligado", WARN);
            bx -= 6.0;
        }
    }
    if let Some(i) = chosen(app) {
        let g = &app.cfg.hdr_games[i];
        let (ac, _) = game_facts(&g.path);
        if ac {
            let aw = (measure_raw(&crate::i18n::tr("Anti-cheat"), 11.5, Weight::Semibold) + 18.0).max(28.0);
            if bx - aw > r.x + 130.0 {
                bx -= aw;
                ui.badge(bx, r.y + 12.0, 22.0, "Anti-cheat", WARN);
                bx -= 6.0;
            }
        }
        if g.mode == autohdr::PRISMA {
            let pw = (measure_raw("Prisma HDR", 11.5, Weight::Semibold) + 18.0).max(28.0);
            if bx - pw > r.x + 130.0 {
                bx -= pw;
                ui.badge_raw(bx, r.y + 12.0, 22.0, "Prisma HDR", VIOLET);
                bx -= 6.0;
            }
        }
        if let Some(sc) = g.scan.filter(|sc| sc.mode != 0) {
            let st = crate::i18n::tr("{} nits").replace("{}", &nits(sc.peak));
            let sw = (measure_raw(&st, 11.5, Weight::Semibold) + 18.0).max(28.0);
            if bx - sw > r.x + 130.0 {
                bx -= sw;
                ui.badge_raw(bx, r.y + 12.0, 22.0, &st, ACCENT);
                bx -= 6.0;
            }
        }
    }
    ui.title(rect(r.x + 16.0, r.y + 12.0, (bx - (r.x + 16.0) - 8.0).max(100.0), 22.0), "HDR do jogo");
    ui.c.text_fit(
        rect(r.x + 16.0, r.y + 34.0, (r.w - 156.0).max(120.0), 18.0),
        "Um HDR por jogo. Vale a partir da próxima vez que o jogo abrir.",
        12.0,
        MUTED,
        Align::Left,
        Weight::Regular,
    );
    picker::add_button(ui, app, rect(r.right() - 124.0, r.y + 10.0, 108.0, 32.0), Pick::HdrGame);

    let mut y = r.y + 62.0;
    if !autohdr::global_on() {
        let msg = "O Auto HDR está desligado nas configurações do Windows: ligue lá para ele valer.";
        let bh = Ui::banner_h(r.w - 32.0, "", msg);
        ui.banner(rect(r.x + 16.0, y, r.w - 32.0, bh), "", msg, WARN);
        y += bh + 10.0;
    }

    let Some(i) = chosen(app) else {
        ui.c.text(rect(r.x + 16.0, y + 6.0, r.w - 32.0, 24.0), "Nenhum jogo na lista ainda. Clique em Adicionar.", 13.0, MUTED, Align::Left, Weight::Regular);
        return;
    };

    let calibrated = Hdr::from_profile(app.cfg.hdr_profiles.iter().rfind(|p| p.screen == s.name));
    let (mut change, mut remove, mut tuned, mut launch, mut hotkey_changed) = (None, None, false, None, false);
    let (mut mark, mut way, mut reset, mut ac_set, mut mods_off) = (None, None, None, None, None);

    {
        let g = &app.cfg.hdr_games[i];
        ui.file_icon(&g.path, &g.exe, rect(r.x + 16.0, y + 5.0, 26.0, 26.0));
        let mut order: Vec<usize> = (0..app.cfg.hdr_games.len()).collect();
        order.sort_by_cached_key(|&k| app_name(&app.cfg.hdr_games[k].exe).to_lowercase());
        let names: Vec<String> = order.iter().map(|&k| app_name(&app.cfg.hdr_games[k].exe).to_string()).collect();
        let mut at = order.iter().position(|&k| k == i).unwrap_or(0);
        let mode_w = 236.0f32.min(r.w * 0.34);
        let game_w = (r.w - 52.0 - mode_w - 58.0).max(140.0);
        if ui.select(&format!("hdr-game{i}"), rect(r.x + 52.0, y, game_w, 36.0), &names, &mut at) {
            PICK.set((order[at], app.cfg.hdr_games.len()));
        }
        let modes = mode_options(g.native, g.mode);
        let options: Vec<String> = modes.iter().map(|m| m.1.to_string()).collect();
        let mut sel = modes.iter().position(|m| m.0 == g.mode).unwrap_or(0);
        if ui.select(&format!("hdr-gmode{i}"), rect(r.right() - 52.0 - mode_w, y, mode_w, 36.0), &options, &mut sel) {
            change = Some((i, modes[sel].0));
        }
        let rm_b = rect(r.right() - 42.0, y + 6.0, 26.0, 26.0);
        if ui.is_hover(rm_b) {
            ui.c.round(rm_b, 6.0, BORDER);
        }
        ui.c.icon(rm_b.x + 5.0, rm_b.y + 5.0, 16.0, &[&[(6., 6.), (18., 18.)], &[(18., 6.), (6., 18.)]], MUTED);
        if ui.hit(&format!("hdr-gx{i}"), rm_b) {
            remove = Some(i);
        }
        y += 46.0;

        // Linha do HDR próprio em faixa rebaixada
        let nat_r = rect(r.x + 16.0, y, r.w - 32.0, 50.0);
        ui.c.round(nat_r, 9.0, BG);
        ui.c.round_line(nat_r, 9.0, LINE, 1.0);
        let (said, color) = match g.native {
            autohdr::NATIVE_SEEN => ("HDR próprio: sim, visto no jogo.", TEXT2),
            autohdr::NATIVE_NOT_SEEN => ("HDR próprio: não visto. O jogo só saiu em SDR com o HDR do Prisma.", TEXT2),
            autohdr::NATIVE_YES => ("HDR próprio: sim, marcado à mão.", TEXT2),
            autohdr::NATIVE_NO => ("HDR próprio: não, marcado à mão.", TEXT2),
            _ => ("HDR próprio: ainda não se sabe. Abrir o jogo uma vez com o HDR do Prisma descobre; até lá, todas as opções.", MUTED),
        };
        ui.c.text_wrap(rect(nat_r.x + 12.0, nat_r.y + 7.0, (nat_r.w - mode_w - 32.0).max(120.0), 38.0), said, 12.0, color, Weight::Regular);
        let marks = ["Detectar sozinho", "Tem HDR próprio", "Não tem HDR próprio"].map(String::from);
        let mut m = match g.native {
            autohdr::NATIVE_YES => 1,
            autohdr::NATIVE_NO => 2,
            _ => 0,
        };
        if ui.select(&format!("hdr-native{i}"), rect(nat_r.right() - 10.0 - mode_w, nat_r.y + 8.0, mode_w, 34.0), &marks, &mut m) {
            mark = Some((i, [autohdr::NATIVE_UNKNOWN, autohdr::NATIVE_YES, autohdr::NATIVE_NO][m]));
        }
        y += 62.0;

        if g.mode == autohdr::PRISMA {
            let (anti_cheat, steam) = game_facts(&g.path);
            let ph = prisma_panel_h(app, i, r.w - 32.0);
            let panel = rect(r.x + 16.0, y, r.w - 32.0, ph);
            ui.c.round(panel, 11.0, BG);
            ui.c.round_line(panel, 11.0, if anti_cheat && !g.ac_off { WARN.alpha(0.45) } else { ACCENT.alpha(0.36) }, 1.0);
            let px = panel.x + 16.0;
            let pw = panel.w - 32.0;
            let mut py = panel.y + 14.0;

            if anti_cheat {
                if !g.ac_off {
                    let bh = Ui::banner_h(pw, "", AC_BLOCK_MSG);
                    ui.banner(rect(px, py, pw, bh), "", AC_BLOCK_MSG, WARN);
                    py += bh + 10.0;
                }
                let mut off = g.ac_off;
                let sw_h = measure(AC_SWITCH_LBL, 13.5, Weight::Regular, Some((pw - 46.0).max(100.0))).1.ceil().max(26.0) + 10.0;
                if ui.switch_wrap(&format!("hdr-ac{i}"), rect(px, py, pw, sw_h), AC_SWITCH_LBL, &mut off) {
                    ac_set = Some((i, off));
                }
                py += sw_h + 10.0;
            } else {
                let how = if steam.is_some() {
                    "Jogo da Steam: o botão Abrir com HDR abre o jogo com o HDR. Para abrir pela biblioteca da Steam, cole a linha abaixo em Propriedades > Opções de inicialização."
                } else {
                    "Abra o jogo pelo botão Abrir com HDR, ou use a linha abaixo nas opções de inicialização do launcher."
                };
                let hh = measure(how, 12.5, Weight::Regular, Some(pw)).1.ceil().max(24.0);
                ui.c.text_wrap(rect(px, py, pw, hh + 4.0), how, 12.5, TEXT2, Weight::Regular);
                py += hh + 10.0;
            }

            if !anti_cheat || g.ac_off {
                let other = app.hdr_other_format.eq_ignore_ascii_case(&g.exe);
                if other {
                    let bh = Ui::banner_h(pw, "", OTHER_FMT_MSG);
                    ui.banner(rect(px, py, pw, bh), "", OTHER_FMT_MSG, WARN);
                    py += bh + 10.0;
                }
                if !g.mods.is_empty() {
                    let mr = rect(px, py, pw, 56.0);
                    ui.c.round(mr, 8.0, CARD);
                    ui.c.round_line(mr, 8.0, BORDER, 1.0);
                    ui.c.text_fit(rect(mr.x + 12.0, mr.y + 8.0, (mr.w - 170.0).max(80.0), 18.0), "Gancho na pasta de mods: abra o jogo pelo lançador dos mods, com o Prisma aberto.", 12.5, TEXT, Align::Left, Weight::Regular);
                    ui.c.text_fit_raw(rect(mr.x + 12.0, mr.y + 30.0, (mr.w - 170.0).max(80.0), 18.0), &g.mods, 11.5, MUTED, Align::Left, Weight::Regular);
                    if ui.button(&format!("hdr-mod-rm{i}"), rect(mr.right() - 146.0, mr.y + 11.0, 134.0, 34.0), "Tirar da pasta", false) {
                        if crate::sys::inject::take_native(&g.mods) {
                            mods_off = Some(i);
                        } else {
                            app.toast.info("Feche o jogo antes de tirar o gancho.");
                        }
                    }
                    py += 68.0;
                } else {
                    let line = autohdr::launch_option();
                    if pw >= 650.0 {
                        let btns_w = 132.0 + 8.0 + 112.0 + 8.0 + 144.0;
                        let code_r = rect(px, py, (pw - btns_w - 10.0).max(160.0), 34.0);
                        ui.c.round(code_r, 8.0, CARD);
                        ui.c.round_line(code_r, 8.0, LINE, 1.0);
                        ui.c.text_fit_raw(code_r.inset_xy(10.0, 0.0), &line, 12.0, TEXT2, Align::Left, Weight::Regular);
                        let at = rect(panel.right() - 16.0 - btns_w, py, 132.0, 34.0);
                        if ui.button(&format!("hdr-gm{i}"), at, "Pasta de mods", false) {
                            app.pick_mods(i);
                        }
                        ui.tip(at, "Para jogo aberto por um lançador de mods (me3 do ELDEN RING Reforged): escolha a pasta de DLLs dele (dll\\offline) e o gancho entra com o jogo, sem injeção.");
                        if ui.button(&format!("hdr-gc{i}"), rect(at.right() + 8.0, py, 112.0, 34.0), "Copiar linha", false) {
                            let ok = crate::capture::copy_text(app.paint_window.0, &line);
                            app.toast.info(if ok { "Linha copiada." } else { "Não consegui copiar." });
                        }
                        if ui.button_prism(&format!("hdr-go{i}"), rect(panel.right() - 16.0 - 144.0, py, 144.0, 34.0), "Abrir com HDR", true) {
                            launch = Some(g.path.clone());
                        }
                        py += 46.0;
                    } else {
                        let code_r = rect(px, py, pw, 34.0);
                        ui.c.round(code_r, 8.0, CARD);
                        ui.c.round_line(code_r, 8.0, LINE, 1.0);
                        ui.c.text_fit_raw(code_r.inset_xy(10.0, 0.0), &line, 12.0, TEXT2, Align::Left, Weight::Regular);
                        let by = py + 40.0;
                        let bw = (pw - 16.0) / 3.0;
                        let at = rect(px, by, bw, 34.0);
                        if ui.button(&format!("hdr-gm{i}"), at, "Pasta de mods", false) {
                            app.pick_mods(i);
                        }
                        ui.tip(at, "Para jogo aberto por um lançador de mods (me3 do ELDEN RING Reforged): escolha a pasta de DLLs dele (dll\\offline) e o gancho entra com o jogo, sem injeção.");
                        if ui.button(&format!("hdr-gc{i}"), rect(px + bw + 8.0, by, bw, 34.0), "Copiar linha", false) {
                            let ok = crate::capture::copy_text(app.paint_window.0, &line);
                            app.toast.info(if ok { "Linha copiada." } else { "Não consegui copiar." });
                        }
                        if ui.button_prism(&format!("hdr-go{i}"), rect(px + 2.0 * (bw + 8.0), by, bw, 34.0), "Abrir com HDR", true) {
                            launch = Some(g.path.clone());
                        }
                        py += 84.0;
                    }
                }

                // Automático / Manual + resultado da análise
                let auto = g.prisma.is_none();
                let base = autohdr::auto_base(calibrated, g);
                let mut h = autohdr::resolve(calibrated, g);
                let ways = ["Automático", "Manual"].map(String::from);
                let mut w_sel = usize::from(!auto);
                if ui.select(&format!("hdr-way{i}"), rect(px, py, 176.0, 34.0), &ways, &mut w_sel) {
                    way = Some((i, w_sel == 0, h));
                }
                let said_scan = g
                    .scan
                    .map_or_else(|| crate::i18n::tr("Sem análise ainda: use Analisar no menu do HDR dentro do jogo.").into_owned(), |sc| scan_text(&sc));
                ui.c.text_wrap_raw(rect(px + 188.0, py + 2.0, (pw - 188.0).max(120.0), 36.0), &said_scan, 12.0, TEXT2, Weight::Regular);
                py += 46.0;

                // 8 sliders ao vivo (2 colunas)
                let moved = knobs(ui, &format!("hdr-k{i}"), rect(px, py, pw, 192.0), 2, &mut h, auto.then_some(base));
                py += 200.0;

                // Motor HDR 10x: Deband+IGN, Auto-Knee Dinâmico, OLED Anti-ABL, Promoção FSE->Flip e Black Floor Toe (`hdr_extra.ini`).
                ui.c.line(px, py - 4.0, panel.right() - 16.0, py - 4.0, LINE, 1.0);
                py += 4.0;
                ui.c.text_fit(rect(px, py, pw, 20.0), "Motor HDR 10x · Oklab / BT.2020 · Recursos avançados", 12.5, ACCENT, Align::Left, Weight::Semibold);
                py += 24.0;
                let mut extra = cached_extra();
                let mut ge = extra.game(&g.exe);
                let mut extra_dirty = false;
                let col_w = (pw - 24.0) / 2.0;
                if ui.switch(&format!("hdr-x-deb{i}"), rect(px, py, col_w, 28.0), "Debanding 4-tap + IGN (SDR 8-bit)", &mut ge.deband) {
                    extra_dirty = true;
                }
                if ui.switch(&format!("hdr-x-ak{i}"), rect(px + col_w + 24.0, py, col_w, 28.0), "Auto-Knee Dinâmico (HDR Nativo)", &mut ge.auto_knee) {
                    extra_dirty = true;
                }
                py += 32.0;
                if ui.switch(&format!("hdr-x-abl{i}"), rect(px, py, col_w, 28.0), "OLED Anti-ABL (Estabilizador MaxFALL)", &mut ge.anti_abl) {
                    extra_dirty = true;
                }
                if ui.switch(&format!("hdr-x-fse{i}"), rect(px + col_w + 24.0, py, col_w, 28.0), "Promover Tela Cheia Exclusiva (FSE → Flip)", &mut ge.fse_promote) {
                    extra_dirty = true;
                }
                py += 34.0;

                // Sliders extras: Black Floor Toe (0..5 nits) e Limite Anti-ABL (80..600 nits)
                let lbl_w = 136.0f32.min(col_w * 0.40);
                let val_w = 78.0;
                ui.c.text_fit(rect(px, py, lbl_w, 30.0), "Piso de preto (Toe)", 13.0, TEXT2, Align::Left, Weight::Regular);
                let mut t_toe = (ge.black_toe / 5.0).clamp(0.0, 1.0);
                if ui.slider(&format!("hdr-x-toe{i}"), rect(px + lbl_w + 6.0, py + 3.0, (col_w - lbl_w - val_w - 12.0).max(40.0), 24.0), &mut t_toe) {
                    ge.black_toe = (t_toe * 5.0 * 20.0).round() / 20.0;
                    extra_dirty = true;
                }
                let toe_txt = if ge.black_toe < 0.01 { "Off".to_string() } else { format!("{:.2} nits", ge.black_toe) };
                ui.c.text_fit_raw(rect(px + col_w - val_w, py, val_w, 30.0), &toe_txt, 13.0, TEXT, Align::Right, Weight::Semibold);

                let rx = px + col_w + 24.0;
                ui.c.text_fit(rect(rx, py, lbl_w, 30.0), "Teto Anti-ABL", 13.0, TEXT2, Align::Left, Weight::Regular);
                let mut t_abl = ((ge.abl_limit - 80.0) / 520.0).clamp(0.0, 1.0);
                if ui.slider(&format!("hdr-x-abllim{i}"), rect(rx + lbl_w + 6.0, py + 3.0, (col_w - lbl_w - val_w - 12.0).max(40.0), 24.0), &mut t_abl) {
                    ge.abl_limit = (80.0 + t_abl * 520.0).round();
                    extra_dirty = true;
                }
                ui.c.text_fit_raw(rect(rx + col_w - val_w, py, val_w, 30.0), &format!("{:.0} nits", ge.abl_limit), 13.0, TEXT, Align::Right, Weight::Semibold);
                if extra_dirty {
                    extra.set_game(&g.exe, ge);
                    queue_extra_save(extra);
                }
                py += 46.0;

                // Rodapé: Voltar ao automático + atalho do menu dentro do jogo
                ui.c.line(px, py - 4.0, panel.right() - 16.0, py - 4.0, LINE, 1.0);
                let fy = py + 4.0;
                if ui.button(&format!("hdr-gr{i}"), rect(px, fy, 188.0, 34.0), "Voltar ao automático", false) {
                    reset = Some(i);
                }
                let hk_w = 196.0;
                let lbl_w = 154.0;
                if px + 200.0 + lbl_w + hk_w <= panel.right() - 16.0 {
                    ui.c.text_fit(rect(panel.right() - 16.0 - hk_w - lbl_w - 8.0, fy, lbl_w, 34.0), "Menu dentro do jogo", 12.5, TEXT2, Align::Right, Weight::Regular);
                }
                if ui.hotkey("hk-hdr-menu", rect(panel.right() - 16.0 - hk_w, fy, hk_w, 34.0), &mut app.cfg.hk_hdr_menu) {
                    hotkey_changed = true;
                }

                let g = &mut app.cfg.hdr_games[i];
                if moved && auto {
                    let t = autohdr::tune_of(base, h);
                    tuned |= g.tune != t;
                    g.tune = t;
                } else if moved && g.prisma != Some(h) {
                    g.prisma = Some(h);
                    tuned = true;
                }
            }
        }
    }

    // Ao vivo: quem abriu o jogo relê o config quando ele muda. No arraste, grava a cada 250 ms, e o
    // último valor grava ao soltar mesmo que o arraste tenha parado antes disso.
    thread_local!(static SAVED: std::cell::Cell<(Option<std::time::Instant>, bool)> = const { std::cell::Cell::new((None, false)) });
    let (last, pending) = SAVED.get();
    if (tuned || pending) && last.is_none_or(|t| t.elapsed().as_millis() >= 250 || !ui.s.down) {
        SAVED.set((Some(std::time::Instant::now()), false));
        app.cfg.save();
    } else if tuned {
        SAVED.set((last, true));
    }
    flush_extra_save(ui.s.down);
    if let Some((i, to_auto, h)) = way {
        // Manual começa do que o Automático dava.
        app.cfg.hdr_games[i].prisma = (!to_auto).then_some(h);
        app.cfg.save();
    }
    if let Some(i) = reset {
        let g = &mut app.cfg.hdr_games[i];
        (g.prisma, g.tune) = (None, [0.0; KNOBS.len()]);
        app.cfg.save();
    }
    if let Some((i, n)) = mark {
        app.cfg.hdr_games[i].native = n;
        app.cfg.save();
    }
    if let Some((i, off)) = ac_set {
        app.cfg.hdr_games[i].ac_off = off;
        app.cfg.save();
    }
    if let Some(i) = mods_off {
        app.cfg.hdr_games[i].mods.clear();
        app.cfg.save();
    }
    if hotkey_changed {
        app.cfg.save();
        app.register_hotkeys();
    }
    if let Some(path) = launch {
        // Sempre pelo Prisma: o `steam://rungameid` abre o exe direto, sem o HDR, se a linha não estiver nas
        // Opções de inicialização. O `Limiter::launch` já põe o SteamAppId no ambiente do jogo.
        if !autohdr::open(&path, &[], None) {
            app.toast.info("Não consegui abrir o jogo.");
        }
    }
    if let Some((i, mode)) = change {
        let g = &mut app.cfg.hdr_games[i];
        if autohdr::apply(&g.exe, mode) {
            g.mode = mode;
        } else {
            app.toast.info(autohdr::refusal(mode));
        }
        app.cfg.save();
    }
    if let Some(i) = remove {
        let g = app.cfg.hdr_games.remove(i);
        autohdr::apply(&g.exe, autohdr::DEFAULT);
        app.cfg.save();
    }
}

fn cal_height(phase: &Phase, w: f32) -> f32 {
    match phase {
        Phase::Review(_) => 300.0,
        Phase::Measuring | Phase::Saving => 112.0,
        Phase::Failed(e) => {
            let desc_h = measure(CAL_DESC, 13.0, Weight::Regular, Some(w - 32.0)).1.ceil().max(42.0);
            42.0 + desc_h + 12.0 + Ui::banner_h(w - 32.0, "", e) + 10.0 + 36.0 + 18.0
        }
        _ => {
            let desc_h = measure(CAL_DESC, 13.0, Weight::Regular, Some(w - 32.0)).1.ceil().max(42.0);
            42.0 + desc_h + 12.0 + 36.0 + 18.0
        }
    }
}

fn draw_kpi_strip(ui: &Ui, app: &App, s: &Screen, r: Rect) {
    let kw = (r.w - 3.0 * 10.0) / 4.0;
    let kh = r.h;

    // 1. Status HDR
    let (hdr_val, hdr_col) = match s.mode {
        2 => (crate::i18n::tr("HDR ligado").into_owned(), OK),
        1 => (crate::i18n::tr("Cor ampla").into_owned(), ACCENT),
        _ if s.hdr_support => (crate::i18n::tr("HDR desligado").into_owned(), WARN),
        _ => (crate::i18n::tr("Sem suporte").into_owned(), MUTED),
    };
    let hz = format!("{:.0}", s.hz);
    let screen_sub = format!("{} × {} · {hz} Hz · {} bits", s.size.0, s.size.1, s.bits);
    ui.kpi_card(rect(r.x, r.y, kw, kh), "Status HDR", &hdr_val, &screen_sub, hdr_col);

    // 2. Pico informado
    let light = s.windows.or_else(|| s.profile.as_ref().map(|p| p.light));
    let peak_val = light
        .map(|l| crate::i18n::tr("{} nits").replace("{}", &nits(l.peak)))
        .or_else(|| (s.mode == 2 && s.sdr_white > 0.0).then(|| crate::i18n::tr("{} nits").replace("{}", &nits(s.sdr_white))))
        .unwrap_or_else(|| "—".to_string());
    let peak_sub = light
        .map(|l| format!("{} {} · {} {}", crate::i18n::tr("Tela cheia"), nits(l.full), crate::i18n::tr("Preto"), nits(l.black)))
        .unwrap_or_else(|| crate::i18n::tr("Informado aos jogos").into_owned());
    ui.kpi_card(rect(r.x + kw + 10.0, r.y, kw, kh), "Pico informado", &peak_val, &peak_sub, ACCENT);

    // 3. Perfil ICC / MHC2
    let (prof_val, prof_sub, prof_col) = match &s.profile {
        Some(p) => {
            let sub = match p.saturation {
                Some(v) if v < 0.01 => crate::i18n::tr("Saturação neutra").into_owned(),
                Some(v) => crate::i18n::tr("Reforço de {}%").replace("{}", &format!("{:.0}", v * 100.0)),
                None => crate::i18n::tr("Matriz própria").into_owned(),
            };
            (p.name.clone(), sub, VIOLET)
        }
        None => (crate::i18n::tr("Nenhum").into_owned(), crate::i18n::tr("Sem perfil ativo").into_owned(), MUTED),
    };
    ui.kpi_card(rect(r.x + 2.0 * (kw + 10.0), r.y, kw, kh), "Perfil ICC / MHC2", &prof_val, &prof_sub, prof_col);

    // 4. Auto HDR do Windows / EDID
    let global_on = autohdr::global_on();
    let ah_val = crate::i18n::tr(if global_on { "Ligado" } else { "Desligado" }).into_owned();
    let ah_sub = if s.overridden {
        crate::i18n::tr("EDID override ativo").into_owned()
    } else {
        crate::i18n::tr("{} jogos configurados").replace("{}", &app.cfg.hdr_games.len().to_string())
    };
    ui.kpi_card(rect(r.x + 3.0 * (kw + 10.0), r.y, kw, kh), "Auto HDR do Windows", &ah_val, &ah_sub, if global_on { OK } else { WARN });
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let (info, asked) = {
        let s = app.hdr.lock().unwrap();
        (s.info.clone(), s.reading())
    };

    // Botão Ler de novo + seletor de monitor (quando há 2+ telas) no cabeçalho.
    let read_w = 116.0;
    if ui.button("hdr-read", rect(a.right() - 28.0 - read_w, 22.0, read_w, 34.0), if asked { "Lendo…" } else { "Ler de novo" }, false) {
        app.hdr.lock().unwrap().asked = true;
        app.load_hdr();
    }

    let Some(info) = info else {
        header(ui, a, "HDR", "O que a tela, o perfil e o Windows estão informando, calibração MHC2 e HDR por jogo.");
        ui.c.text(rect(x, 100.0, 400.0, 24.0), "Lendo a tela e o perfil…", 14.0, MUTED, Align::Left, Weight::Regular);
        return;
    };
    if info.screens.is_empty() {
        header(ui, a, "HDR", "O que a tela, o perfil e o Windows estão informando, calibração MHC2 e HDR por jogo.");
        ui.c.text(rect(x, 100.0, 400.0, 24.0), "Não consegui ler as telas.", 14.0, MUTED, Align::Left, Weight::Regular);
        return;
    }

    let mut head_right = a.right() - 28.0 - read_w - 10.0;
    if info.screens.len() > 1 {
        let sel_w = 216.0;
        head_right -= sel_w;
        let names: Vec<String> = info.screens.iter().map(|s| s.name.clone()).collect();
        let mut sel = app.hdr_screen.min(names.len() - 1);
        if ui.select("hdr-screen", rect(head_right, 22.0, sel_w, 34.0), &names, &mut sel) {
            app.hdr_screen = sel;
        }
        head_right -= 10.0;
    }

    let s = &info.screens[app.hdr_screen.min(info.screens.len() - 1)];

    // Título + badges ao vivo da tela
    let title_w = measure("HDR", 24.0, Weight::Semibold, None).0 + 8.0;
    ui.c.text(rect(x, 20.0, title_w, 32.0), "HDR", 24.0, TEXT, Align::Left, Weight::Semibold);
    let mut bx = x + title_w + 8.0;
    let (st_lbl, st_col) = match s.mode {
        2 => ("HDR ligado", OK),
        _ if s.hdr_support => ("HDR desligado", WARN),
        _ => ("Sem suporte a HDR", WARN),
    };
    let sw0 = (measure_raw(&crate::i18n::tr(st_lbl), 11.5, Weight::Semibold) + 18.0).max(28.0);
    if bx + sw0 <= head_right {
        bx += ui.badge(bx, 25.0, 22.0, st_lbl, st_col) + 6.0;
    }
    if let Some(pk) = screen_peak_nits(s) {
        let pt = crate::i18n::tr("{} nits").replace("{}", &nits(pk));
        let pw = (measure_raw(&pt, 11.5, Weight::Semibold) + 18.0).max(28.0);
        if bx + pw <= head_right {
            bx += ui.badge_raw(bx, 25.0, 22.0, &pt, ACCENT) + 6.0;
        }
    }
    if s.acm_active {
        let aw = (measure_raw("ACM ativo", 11.5, Weight::Semibold) + 18.0).max(28.0);
        if bx + aw <= head_right {
            bx += ui.badge_raw(bx, 25.0, 22.0, "ACM ativo", ACCENT) + 6.0;
        }
    }
    if s.overridden {
        let ew = (measure_raw("EDID override", 11.5, Weight::Semibold) + 18.0).max(28.0);
        if bx + ew <= head_right {
            ui.badge_raw(bx, 25.0, 22.0, "EDID override", WARN);
        }
    }
    ui.c.text_fit(
        rect(x, 54.0, w, 20.0),
        "O que a tela, o perfil e o Windows estão informando, calibração MHC2 e HDR por jogo.",
        13.5,
        MUTED,
        Align::Left,
        Weight::Regular,
    );

    // Processa conclusão de calibração antes de desenhar as abas.
    let (phase, previous) = {
        let st = app.cal.lock().unwrap();
        (st.phase.clone(), st.previous.clone())
    };
    if let Phase::Saved(spec, live) = &phase {
        app.cfg.hdr_profiles.retain(|p| p.screen != s.name || p.mode != MODES[app.hdr_mode].0);
        let l = spec.light;
        app.cfg.hdr_profiles.push(HdrProfile {
            screen: s.name.clone(),
            mode: MODES[app.hdr_mode].0.to_string(),
            file: spec.file.clone(),
            peak: l.peak,
            full: l.full,
            black: l.black,
        });
        app.cfg.save();
        app.cal.lock().unwrap().phase = Phase::Idle;
        let text = if *live {
            "Perfil salvo e ativado."
        } else {
            "Perfil ativado. O Windows ainda informa os valores antigos aos jogos."
        };
        app.toast.info(text);
        app.load_hdr();
    }

    // Faixa de KPIs de resumo do monitor/perfil/Windows.
    draw_kpi_strip(ui, app, s, rect(x, 82.0, w, 74.0));

    // Sub-abas da página HDR.
    let in_review = matches!(phase, Phase::Review(_));
    let tab_names = [
        crate::i18n::tr("HDR por jogo").into_owned(),
        if in_review {
            format!("{} · {}", crate::i18n::tr("Calibração & Perfis"), crate::i18n::tr("Revisão"))
        } else {
            crate::i18n::tr("Calibração & Perfis").into_owned()
        },
        crate::i18n::tr("Tela, EDID & Som").into_owned(),
    ];
    let mut tab = TAB.get().min(2);
    ui.tabs("hdr-tab", x, 166.0, &tab_names, &mut tab, true, in_review.then_some(1));
    TAB.set(tab);

    let top = 212.0;
    let view = rect(x, top, w, (a.h - top - 20.0).max(80.0));
    let notes: Vec<String> = alerts(&info, s).into_iter().map(|n| crate::i18n::tr(&n).into_owned()).collect();
    let joined_notes = notes.join("\n");
    let alert_h = if notes.is_empty() { 0.0 } else { Ui::banner_h(w, "Atenção", &joined_notes) + 12.0 };

    let scroll_key = match tab {
        0 => "hdr-0",
        1 => "hdr-1",
        _ => "hdr-2",
    };

    match tab {
        0 => {
            let gh = games_height(app, w);
            ui.begin_scroll(scroll_key, view, alert_h + gh + 14.0);
            let mut y = top;
            if !notes.is_empty() {
                let bh = alert_h - 12.0;
                ui.banner(rect(x, y, w, bh), "Atenção", &joined_notes, WARN);
                y += alert_h;
            }
            games_card(ui, app, rect(x, y, w, gh), s);
            ui.end_scroll();
        }
        1 => {
            let cal_h = cal_height(&phase, w);
            let saved: Vec<HdrProfile> = app.cfg.hdr_profiles.iter().filter(|p| p.screen == s.name).cloned().collect();
            let active_name = s.profile.as_ref().map_or("", |p| p.name.as_str());
            let has_prev = !previous.is_empty() && !previous.eq_ignore_ascii_case(active_name);
            let saved_h = if saved.is_empty() && !has_prev {
                82.0
            } else {
                54.0 + saved.len() as f32 * 48.0 + if has_prev { 48.0 } else { 0.0 } + 10.0
            };
            let dual_h = 206.0;
            ui.begin_scroll(scroll_key, view, alert_h + cal_h + 14.0 + saved_h + 14.0 + dual_h + 16.0);
            let mut y = top;
            if !notes.is_empty() {
                let bh = alert_h - 12.0;
                ui.banner(rect(x, y, w, bh), "Atenção", &joined_notes, WARN);
                y += alert_h;
            }
            let r = rect(x, y, w, cal_h);
            match phase {
                Phase::Review(m) => review_card(ui, app, r, s, m),
                Phase::Measuring => {
                    ui.card_hero(r);
                    ui.title(rect(r.x + 16.0, r.y + 12.0, r.w - 32.0, 22.0), "Calibração própria");
                    ui.banner(rect(r.x + 16.0, r.y + 44.0, r.w - 32.0, 50.0), "", "Os padrões estão abertos na tela.", ACCENT);
                }
                Phase::Saving => {
                    ui.card_hero(r);
                    ui.title(rect(r.x + 16.0, r.y + 12.0, r.w - 32.0, 22.0), "Calibração própria");
                    ui.banner(rect(r.x + 16.0, r.y + 44.0, r.w - 32.0, 50.0), "", "Gravando e conferindo o perfil…", ACCENT);
                }
                Phase::Failed(e) => start_card(ui, app, r, s, Some(&e)),
                _ => start_card(ui, app, r, s, None),
            }
            y += cal_h + 14.0;
            saved_card(ui, app, rect(x, y, w, saved_h), s, &saved, &previous);
            y += saved_h + 14.0;
            dual_profile_card(ui, app, rect(x, y, w, dual_h), s);
            ui.end_scroll();
        }
        _ => {
            let cw = (w - 12.0) / 2.0;
            let (tests, failed) = {
                let st = app.sync.lock().unwrap();
                (st.results.len(), st.failed)
            };
            let h1 = 226.0;
            let h2 = 232.0;
            let h3 = 200.0 + if failed { 22.0 } else { 0.0 } + tests as f32 * ROW;
            ui.begin_scroll(scroll_key, view, alert_h + h1 + 12.0 + h2 + 12.0 + h3 + 16.0);
            let mut y = top;
            if !notes.is_empty() {
                let bh = alert_h - 12.0;
                ui.banner(rect(x, y, w, bh), "Atenção", &joined_notes, WARN);
                y += alert_h;
            }
            screen_card(ui, rect(x, y, cw, h1), s);
            profile_card(ui, rect(x + cw + 12.0, y, cw, h1), s);
            y += h1 + 12.0;
            light_card(ui, rect(x, y, w, h2), s);
            y += h2 + 12.0;
            dv_card(ui, rect(x, y, cw, h3), &info, s);
            sound_card(ui, app, rect(x + cw + 12.0, y, cw, h3), &info, s);
            ui.end_scroll();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_follow_native_hdr() {
        let ids = |native, cur| mode_options(native, cur).iter().map(|m| m.0).collect::<Vec<_>>();
        // Com HDR próprio: só deixar nativo ou melhorar com o Prisma.
        assert_eq!(ids(autohdr::NATIVE_YES, autohdr::DEFAULT), [autohdr::DEFAULT, autohdr::PRISMA]);
        // A escolha de antes continua à vista, mesmo fora da lista.
        assert_eq!(ids(autohdr::NATIVE_YES, autohdr::AUTO)[0], autohdr::AUTO);
        // Sem HDR próprio, nunca "Deixar nativo".
        assert!(!ids(autohdr::NATIVE_NO, autohdr::PRISMA).contains(&autohdr::DEFAULT));
    }
}

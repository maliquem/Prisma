use std::time::Instant;

use super::*;
use crate::sys::power::{self, Mode, Plan, PlanValues, ThermalState};

fn plan_select(ui: &mut Ui, key: &str, r: Rect, app_plans: &[String], ids: &[String], cur: &mut String) -> bool {
    let mut sel = ids.iter().position(|i| i == cur).unwrap_or(0);
    if ui.select(key, r, app_plans, &mut sel) {
        *cur = ids[sel].clone();
        return true;
    }
    false
}

/// Cartão de destaque com lavagem tonal única da cor semântica (sem gradiente arco-íris).
fn tinted_card(ui: &Ui, r: Rect, tone: Color) {
    ui.c.round(r, 12.0, CARD);
    ui.c.round_grad_h(r, 12.0, &[(0.0, tone.alpha(0.11)), (0.72, tone.alpha(0.02)), (1.0, CARD.alpha(0.0))]);
    ui.c.round_line(r, 12.0, tone.alpha(0.35), 1.0);
    if r.w > 28.0 {
        ui.c.line(r.x + 12.0, r.y + 1.0, r.right() - 12.0, r.y + 1.0, WHITE.alpha(0.10), 1.0);
    }
}

/// Seta vetorial conectando os cartões de fluxo de energia.
fn flow_arrow(ui: &Ui, cx: f32, cy: f32) {
    ui.c.line(cx - 5.0, cy, cx + 5.0, cy, MUTED, 1.5);
    ui.c.line(cx + 1.5, cy - 3.5, cx + 5.0, cy, MUTED, 1.5);
    ui.c.line(cx + 1.5, cy + 3.5, cx + 5.0, cy, MUTED, 1.5);
}

fn fmt_dur(secs: f32) -> String {
    let m = (secs / 60.0).round() as u32;
    if m >= 60 {
        format!("{}h {:02}m", m / 60, m % 60)
    } else {
        format!("{m}m")
    }
}

/// Resumo real das especificações de um plano (EPP, mínimo, boost, núcleos).
fn plan_spec(plans: &[Plan], values: &[PlanValues], id: &str, fallback_first: bool) -> String {
    let idx = plans.iter().position(|p| p.id == id).or_else(|| (fallback_first && !plans.is_empty()).then_some(0));
    let Some(v) = idx.and_then(|i| values.get(i)) else {
        return String::new();
    };
    format!(
        "EPP {}% · {} {}% · {} · {} {}%",
        v.epp,
        crate::i18n::tr("Mín"),
        v.min,
        crate::i18n::tr(power::boost_name(v.boost)),
        crate::i18n::tr("Núcleos"),
        v.park
    )
}

/// Resumo compacto das regras ativas de gatilho de carga.
fn trigger_summary(c: &crate::config::Config) -> String {
    let mut parts: Vec<String> = Vec::new();
    if c.rule_fullscreen {
        parts.push(crate::i18n::tr("Tela cheia").into_owned());
    }
    if c.rule_gpu {
        parts.push(format!("GPU > {}% ({}s)", c.load_gpu_pct, c.load_gpu_secs));
    }
    if c.rule_cpu {
        parts.push(format!("CPU > {}% ({}s)", c.load_cpu_pct, c.load_cpu_secs));
    }
    if c.rule_library {
        parts.push(crate::i18n::tr("Lojas").into_owned());
    }
    if parts.is_empty() {
        crate::i18n::tr("Nenhum gatilho marcado").into_owned()
    } else {
        parts.join(" · ")
    }
}

/// Linha "Acima de X% por Y s".
fn load_row(ui: &mut Ui, key: &str, r: Rect, pct: &mut u32, secs: &mut u32, active: bool) -> bool {
    let fg = if active { TEXT2 } else { MUTED };
    let lbl_w = 56.0;
    let por_w = 24.0;
    let step_w = ((r.w - lbl_w - por_w) / 2.0).max(74.0);
    ui.c.text_fit(rect(r.x, r.y, lbl_w, r.h), "Acima de", 12.0, fg, Align::Left, Weight::Regular);
    let mut changed = ui.stepper(&format!("{key}p"), rect(r.x + lbl_w, r.y, step_w, r.h), pct, (5, 95), 5, "%");
    ui.c.text_fit(rect(r.x + lbl_w + step_w, r.y, por_w, r.h), "por", 12.0, fg, Align::Center, Weight::Regular);
    let step = if *secs < 10 { 1 } else { 5 };
    let sx = r.x + lbl_w + step_w + por_w;
    changed |= ui.stepper(&format!("{key}s"), rect(sx, r.y, (r.right() - sx).max(74.0), r.h), secs, (1, 120), step, " s");
    changed
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    if app.pw_edit.is_some() {
        return plan_edit::draw(ui, app, a);
    }

    // Alimenta o cache lock-free de temperaturas (CPU/GPU) para o Guardião Térmico.
    power::report_temps(
        app.snap.cpu_temp,
        (app.snap.gpu.temp > 0).then_some(app.snap.gpu.temp as f32),
    );
    if power::take_plan_dirty() {
        app.refresh_plans();
    }
    let mut ext = power::ext_config();
    let guard_st = power::guard_status();
    let has_bat = power::has_battery_cached();

    let sub = match app.detector.mode {
        Mode::Rest => "Em repouso".to_string(),
        Mode::Load => format!("Carga alta há {} min", app.detector.since.elapsed().as_secs() / 60),
        Mode::Game => format!(
            "Modo jogo há {} min · {} detectado",
            app.detector.since.elapsed().as_secs() / 60,
            app_name(&app.detector.game_exe)
        ),
    };

    let has_prisma = app.plans.iter().any(|p| power::is_prisma(&p.name, power::NAME_REST))
        && app.plans.iter().any(|p| power::is_prisma(&p.name, power::NAME_GAME));
    let mk_label = if has_prisma { "Refazer planos Prisma" } else { "Criar planos Prisma" };
    let mk_w = (measure(mk_label, 13.5, Weight::Semibold, None).0 + 28.0).clamp(164.0, 218.0);
    let sw_w = (44.0 + measure("Troca automática", 13.5, Weight::Regular, None).0 + 10.0).clamp(156.0, 210.0);
    let mk_x = a.right() - 28.0 - mk_w;
    let def_x = mk_x - 8.0 - 96.0;
    let sw_x = def_x - 12.0 - sw_w;
    let title_w = (sw_x - (a.x + 28.0) - 12.0).max(160.0);

    let hdr_str = crate::i18n::tr("Energia");
    let hdr_w = measure_raw(&hdr_str, 24.0, Weight::Semibold).min(title_w);
    ui.c.text_fit_raw(rect(a.x + 28.0, 22.0, hdr_w + 4.0, 32.0), &hdr_str, 24.0, TEXT, Align::Left, Weight::Semibold);
    if power::is_modern_standby() {
        let s0_lbl = "Modern Standby S0";
        let s0_w = (measure(s0_lbl, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
        let s0_x = a.x + 28.0 + hdr_w + 12.0;
        if s0_x + s0_w <= sw_x - 12.0 {
            let bw = ui.badge(s0_x, 27.0, 22.0, s0_lbl, ACCENT);
            ui.tip(
                rect(s0_x, 27.0, bw, 22.0),
                "Este PC usa Modern Standby (S0): o Windows oculta planos clássicos extras e gerencia estados de repouso dinamicamente. Os planos do Prisma funcionam normalmente a partir do Equilibrado.",
            );
        }
    }
    ui.c.text_fit_raw(rect(a.x + 28.0, 54.0, title_w, 20.0), &crate::i18n::tr(&sub), 13.5, MUTED, Align::Left, Weight::Regular);

    let mut auto = app.cfg.power_auto;
    if ui.switch("auto", rect(sw_x, 30.0, sw_w, 36.0), "Troca automática", &mut auto) {
        app.cfg.power_auto = auto;
        app.cfg.save();
        if !app.apply_power_choice() {
            crate::link::options_changed("");
        }
    }
    defaults_button(
        ui,
        app,
        def_x,
        crate::config::Defaults::Energy,
        "Volta os planos, a troca automática e o que conta como carga ao padrão.",
    );
    if ui.button_prism("mk", rect(mk_x, 30.0, mk_w, 36.0), mk_label, true) {
        app.apply_prisma_plans(!has_prisma);
    }

    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let names: Vec<String> = app.plans.iter().map(|p| p.name.clone()).collect();
    let ids: Vec<String> = app.plans.iter().map(|p| p.id.clone()).collect();
    let top = 84.0;
    let flow_h = 122.0;
    let auto = app.cfg.power_auto;

    let (sel_rest_r, sel_ongame_r, sel_game_r, sel_fixed_r) = if auto {
        let arrow_w = if w < 900.0 { 18.0 } else { 24.0 };
        let cw = ((w - 2.0 * arrow_w) / 3.0).floor();
        let r0 = rect(x, top, cw, flow_h);
        let r1 = rect(r0.right() + arrow_w, top, cw, flow_h);
        let r2 = rect(r1.right() + arrow_w, top, (x + w - (r1.right() + arrow_w)).max(cw), flow_h);
        let in_load = app.detector.mode != Mode::Rest;

        // 1) Repouso & Leve
        if !in_load {
            tinted_card(ui, r0, OK);
        } else {
            ui.card(r0);
        }
        let bw0 = if !in_load {
            ui.badge_dot(r0.x + 14.0, r0.y + 11.0, 22.0, "Em uso agora", OK)
        } else {
            ui.badge(r0.x + 14.0, r0.y + 11.0, 22.0, "Repouso & Leve", OK)
        };
        let m0x = r0.x + 14.0 + bw0 + 8.0;
        let m0w = r0.right() - 14.0 - m0x;
        if m0w >= 56.0 {
            ui.c.text_fit(rect(m0x, r0.y + 12.0, m0w, 20.0), "No resto do tempo", 11.5, MUTED, Align::Right, Weight::Regular);
        }
        let spec_rest = plan_spec(&app.plans, &app.plan_values, &app.cfg.plan_rest, true);
        if !spec_rest.is_empty() {
            ui.c.text_fit_raw(rect(r0.x + 14.0, r0.y + 86.0, r0.w - 28.0, 18.0), &spec_rest, 11.5, TEXT2, Align::Left, Weight::Regular);
        }

        flow_arrow(ui, r0.right() + arrow_w / 2.0, top + flow_h / 2.0);

        // 2) Gatilho automático
        if app.detector.mode == Mode::Load {
            tinted_card(ui, r1, ACCENT);
        } else {
            ui.card(r1);
        }
        let bw1 = ui.badge(r1.x + 14.0, r1.y + 11.0, 22.0, "Gatilho automático", ACCENT);
        let m1x = r1.x + 14.0 + bw1 + 8.0;
        let m1w = r1.right() - 14.0 - m1x;
        if m1w >= 56.0 {
            let lbl = if m1w >= 134.0 { "Ao entrar em modo jogo" } else { "Ao abrir jogo" };
            ui.c.text_fit(rect(m1x, r1.y + 12.0, m1w, 20.0), lbl, 11.5, MUTED, Align::Right, Weight::Regular);
        }
        let trig = trigger_summary(&app.cfg);
        ui.c.text_wrap_raw(rect(r1.x + 14.0, r1.y + 84.0, r1.w - 28.0, 32.0), &trig, 11.0, TEXT2, Weight::Regular);

        flow_arrow(ui, r1.right() + arrow_w / 2.0, top + flow_h / 2.0);

        // 3) Modo Jogo
        if in_load {
            tinted_card(ui, r2, WARN);
        } else {
            ui.card(r2);
        }
        let bw2 = if in_load {
            ui.badge_dot(r2.x + 14.0, r2.y + 11.0, 22.0, "Em uso agora", WARN)
        } else {
            ui.badge(r2.x + 14.0, r2.y + 11.0, 22.0, "Modo Jogo", WARN)
        };
        let m2x = r2.x + 14.0 + bw2 + 8.0;
        let m2w = r2.right() - 14.0 - m2x;
        if m2w >= 56.0 {
            if app.detector.mode == Mode::Game && !app.detector.game_exe.is_empty() {
                ui.c.text_fit_raw(rect(m2x, r2.y + 12.0, m2w, 20.0), app_name(&app.detector.game_exe), 11.5, WARN, Align::Right, Weight::Semibold);
            } else if app.detector.mode == Mode::Load {
                ui.c.text_fit(rect(m2x, r2.y + 12.0, m2w, 20.0), "Carga alta", 11.5, ACCENT, Align::Right, Weight::Semibold);
            } else {
                ui.c.text_fit(rect(m2x, r2.y + 12.0, m2w, 20.0), "Com jogo ou carga pesada", 11.5, MUTED, Align::Right, Weight::Regular);
            }
        }
        let spec_game = plan_spec(&app.plans, &app.plan_values, &app.cfg.plan_game, true);
        if !spec_game.is_empty() {
            ui.c.text_fit_raw(rect(r2.x + 14.0, r2.y + 86.0, r2.w - 28.0, 18.0), &spec_game, 11.5, TEXT2, Align::Left, Weight::Regular);
        }

        (
            Some(rect(r0.x + 14.0, r0.y + 41.0, r0.w - 28.0, 38.0)),
            rect(r1.x + 14.0, r1.y + 41.0, r1.w - 28.0, 38.0),
            Some(rect(r2.x + 14.0, r2.y + 41.0, r2.w - 28.0, 38.0)),
            None,
        )
    } else {
        // Troca desligada: plano fixo à esquerda + ação ao abrir jogo à direita.
        let cw = ((w - 14.0) / 3.0).floor();
        let f = rect(x, top, w - cw - 14.0, flow_h);
        let r2 = rect(f.right() + 14.0, top, cw, flow_h);
        tinted_card(ui, f, ACCENT);

        let left_w = ((f.w - 42.0) * 0.52).max(200.0);
        let bwf = ui.badge_dot(f.x + 14.0, f.y + 11.0, 22.0, "Plano fixo", ACCENT);
        let mfx = f.x + 14.0 + bwf + 8.0;
        let mfw = f.x + 14.0 + left_w - mfx;
        if mfw >= 60.0 {
            ui.c.text_fit(rect(mfx, f.y + 12.0, mfw, 20.0), "Troca automática desligada", 11.5, MUTED, Align::Right, Weight::Regular);
        }
        let fixed_spec = if app.cfg.plan_fixed.is_empty() {
            crate::i18n::tr("Plano atual do Windows").into_owned()
        } else {
            plan_spec(&app.plans, &app.plan_values, &app.cfg.plan_fixed, false)
        };
        if !fixed_spec.is_empty() {
            ui.c.text_fit_raw(rect(f.x + 14.0, f.y + 86.0, left_w, 18.0), &fixed_spec, 11.5, TEXT2, Align::Left, Weight::Regular);
        }
        let div_x = f.x + 14.0 + left_w + 14.0;
        ui.c.line(div_x, f.y + 16.0, div_x, f.bottom() - 16.0, LINE.alpha(0.7), 1.0);
        let note_r = rect(div_x + 14.0, f.y + 20.0, (f.right() - 14.0 - (div_x + 14.0)).max(80.0), f.h - 32.0);
        ui.c.text_wrap(
            note_r,
            "Fica ligado até a troca automática voltar, também depois de reiniciar. Sem plano fixo, o Prisma não muda o plano.",
            12.0,
            TEXT2,
            Weight::Regular,
        );

        ui.card(r2);
        let bwa = ui.badge(r2.x + 14.0, r2.y + 11.0, 22.0, "Ao abrir jogo", MUTED);
        let max_x = r2.x + 14.0 + bwa + 8.0;
        let maw = r2.right() - 14.0 - max_x;
        if maw >= 56.0 {
            ui.c.text_fit(rect(max_x, r2.y + 12.0, maw, 20.0), "Ao entrar em modo jogo", 11.5, MUTED, Align::Right, Weight::Regular);
        }
        ui.c.text_fit(rect(r2.x + 14.0, r2.y + 86.0, r2.w - 28.0, 18.0), "Vale mesmo com o plano fixo", 11.5, MUTED, Align::Left, Weight::Regular);

        (
            None,
            rect(r2.x + 14.0, r2.y + 41.0, r2.w - 28.0, 38.0),
            None,
            Some(rect(f.x + 14.0, f.y + 41.0, left_w, 38.0)),
        )
    };

    // Cartão "Últimas 2 horas": barra tonal arredondada + legenda colorida à direita.
    let tl_y = top + flow_h + 12.0;
    let tl_h = 74.0;
    let tl = rect(x, tl_y, w, tl_h);
    ui.card(tl);
    ui.c.text(rect(tl.x + 16.0, tl.y + 10.0, 220.0, 20.0), "Últimas 2 horas", 14.0, TEXT, Align::Left, Weight::Semibold);

    let now = Instant::now();
    let span = 2.0 * 3600.0;
    let (mut sec_rest, mut sec_load, mut sec_game) = (0.0f32, 0.0f32, 0.0f32);
    for s in &app.detector.timeline {
        let ago0 = (now - s.start).as_secs_f32().min(span);
        let ago1 = s.end.map_or(0.0, |e| (now - e).as_secs_f32());
        let dur = (ago0 - ago1).max(0.0);
        match s.mode {
            Mode::Rest => sec_rest += dur,
            Mode::Load => sec_load += dur,
            Mode::Game => sec_game += dur,
        }
    }

    let legend = [
        (WARN, format!("{} {}", fmt_dur(sec_game), crate::i18n::tr("Modo Jogo"))),
        (ACCENT, format!("{} {}", fmt_dur(sec_load), crate::i18n::tr("Carga alta"))),
        (MUTED, format!("{} {}", fmt_dur(sec_rest), crate::i18n::tr("Repouso"))),
    ];
    let mut lx = tl.right() - 16.0;
    let ly = tl.y + 20.0;
    for (col, txt) in &legend {
        let tw = measure_raw(txt, 12.0, Weight::Regular);
        let item_x = lx - tw - 12.0;
        if item_x < tl.x + 180.0 {
            break;
        }
        ui.c.circle(item_x + 3.5, ly, 3.5, *col);
        ui.c.text_raw(rect(item_x + 11.0, tl.y + 10.0, tw + 2.0, 20.0), txt, 12.0, TEXT2, Align::Left, Weight::Regular);
        lx = item_x - 14.0;
    }

    let bar = rect(tl.x + 16.0, tl.y + 36.0, tl.w - 32.0, 28.0);
    ui.c.round(bar, 8.0, BG);
    ui.c.round_line(bar, 8.0, BORDER, 1.0);
    let inner = bar.inset(3.0);
    ui.c.push_clip(inner);
    for s in &app.detector.timeline {
        let ago0 = (now - s.start).as_secs_f32().min(span);
        let ago1 = s.end.map_or(0.0, |e| (now - e).as_secs_f32());
        let dur = (ago0 - ago1).max(0.0);
        let x0 = inner.right() - ago0 / span * inner.w;
        let x1 = inner.right() - ago1 / span * inner.w;
        let raw_w = (x1 - x0).max(2.0);
        let pad = if raw_w > 8.0 { 1.0 } else { 0.0 };
        let r = rect(x0 + pad, inner.y, (raw_w - 2.0 * pad).max(2.0), inner.h);
        let fg = match s.mode {
            Mode::Rest => {
                ui.c.round(r, 5.0, rgb(0x232a37));
                TEXT2
            }
            Mode::Load => {
                ui.c.round_grad_h(r, 5.0, &[(0.0, ACCENT.alpha(0.34)), (1.0, ACCENT_DEEP.alpha(0.18))]);
                ui.c.round_line(r, 5.0, ACCENT.alpha(0.36), 1.0);
                TEXT
            }
            Mode::Game => {
                ui.c.round_grad_h(r, 5.0, &[(0.0, WARN.alpha(0.34)), (1.0, WARN.alpha(0.14))]);
                ui.c.round_line(r, 5.0, WARN.alpha(0.38), 1.0);
                TEXT
            }
        };
        if r.w > 64.0 {
            let lbl = if r.w > 128.0 {
                format!("{} · {}", crate::i18n::tr(&s.label), fmt_dur(dur))
            } else {
                crate::i18n::tr(&s.label).into_owned()
            };
            ui.c.text_fit_raw(r.inset_xy(8.0, 0.0), &lbl, 11.5, fg, Align::Left, Weight::Semibold);
        }
    }
    ui.c.pop_clip();

    // Seção inferior responsiva: Tabela de planos + Proteção térmica/portátil à esquerda, regras de carga à direita.
    let by = tl_y + tl_h + 12.0;
    let bh = (a.h - by - 16.0).max(280.0);
    let rules_w = if w < 900.0 { 300.0 } else { 318.0 };
    let left_w = w - rules_w - 14.0;
    let compact_prot = bh < 360.0;
    let prot_h = if compact_prot { 114.0 } else { 126.0 };
    let tbl_h = (bh - prot_h - 12.0).max(154.0);
    let t = rect(x, by, left_w, tbl_h);
    ui.card(t);

    let chosen = app.plans.iter().find(|p| p.id == app.pw_sel).map(|p| p.id.clone());
    let edit_w = (measure("Editar plano", 13.0, Weight::Semibold, None).0 + 22.0).clamp(96.0, 134.0);
    let imp_w = 80.0;
    let exp_w = 82.0;
    let btns_w = imp_w + 6.0 + exp_w + 6.0 + edit_w;
    let bx = t.right() - 16.0;
    let sub_tbl = "Clique para selecionar · botão direito para exportar ou editar";
    let sub_fits_inline = t.w - 32.0 - btns_w - 12.0 >= measure(sub_tbl, 11.5, Weight::Regular, None).0;

    ui.title(rect(t.x + 16.0, t.y + 11.0, (t.w - 32.0 - btns_w - 10.0).max(120.0), 22.0), "Seus planos na tomada");
    let hy = if sub_fits_inline {
        ui.c.text_fit(rect(t.x + 16.0, t.y + 33.0, t.w - 32.0 - btns_w - 12.0, 17.0), sub_tbl, 11.5, MUTED, Align::Left, Weight::Regular);
        t.y + 58.0
    } else {
        ui.c.text_fit(rect(t.x + 16.0, t.y + 44.0, t.w - 32.0, 17.0), sub_tbl, 11.5, MUTED, Align::Left, Weight::Regular);
        t.y + 66.0
    };

    if ui.button_tone("pw-edit", rect(bx - edit_w, t.y + 10.0, edit_w, 30.0), "Editar plano", ACCENT, true) {
        match &chosen {
            Some(id) => app.open_plan(id),
            None => app.toast.info("Selecione um plano primeiro"),
        }
    }
    if ui.button("pw-out", rect(bx - edit_w - 6.0 - exp_w, t.y + 10.0, exp_w, 30.0), "Exportar", false) {
        match &chosen {
            Some(id) => app.export_plan(id),
            None => app.toast.info("Selecione um plano primeiro"),
        }
    }
    if ui.button("pw-in", rect(bx - btns_w, t.y + 10.0, imp_w, 30.0), "Importar", false) {
        app.import_plan();
    }

    let state_w = 88.0;
    let all_cols = [("Mínimo", 58.0), ("EPP", 48.0), ("Boost", 96.0), ("Núcleos", 62.0)];
    let mut col_n = all_cols.len();
    while col_n > 1 {
        let used: f32 = all_cols[..col_n].iter().map(|c| c.1 + 8.0).sum::<f32>() + state_w;
        if t.w - 48.0 - used >= 156.0 {
            break;
        }
        col_n -= 1;
    }
    let cols = &all_cols[..col_n];
    let spec_total: f32 = cols.iter().map(|c| c.1 + 8.0).sum();
    let total = spec_total + state_w;

    ui.c.text_fit(rect(t.x + 18.0, hy, (t.w - total - 42.0).max(80.0), 20.0), "Plano do Windows", 12.0, MUTED, Align::Left, Weight::Semibold);
    let mut cx = t.right() - 16.0 - total;
    for (n, cw) in cols {
        ui.c.text_fit(rect(cx, hy, *cw, 20.0), n, 12.0, MUTED, Align::Left, Weight::Semibold);
        cx += cw + 8.0;
    }
    ui.c.text_fit(rect(t.right() - 16.0 - state_w, hy, state_w, 20.0), "Estado", 12.0, MUTED, Align::Right, Weight::Semibold);
    ui.c.line(t.x + 14.0, hy + 23.0, t.right() - 14.0, hy + 23.0, LINE, 1.0);

    let bad_plan = |i: usize, min: u32| app.plans[i].id.starts_with("a1841308") && min >= 100;
    let warn = app.plan_values.iter().enumerate().any(|(i, v)| bad_plan(i, v.min));
    let warn_msg = "Sua Economia de energia mantém a CPU em 100% mínimo, então quase não economiza.";
    let banner_h = if warn { Ui::banner_h(t.w - 28.0, "", warn_msg) } else { 0.0 };
    let warn_reserve = if warn { banner_h + 22.0 } else { 10.0 };

    const PLAN_ROW: f32 = 38.0;
    let list = rect(t.x + 8.0, hy + 26.0, t.w - 16.0, (t.bottom() - hy - 26.0 - warn_reserve).max(0.0));
    ui.begin_scroll("plans", list, app.plan_values.len() as f32 * PLAN_ROW);
    for (i, v) in app.plan_values.iter().enumerate() {
        let ry = list.y + i as f32 * PLAN_ROW;
        let r = rect(list.x, ry + 1.0, list.w, PLAN_ROW - 2.0);
        let selected = app.plans[i].id == app.pw_sel;
        let is_active = app.plans[i].id == app.active_plan;
        if selected {
            ui.c.round(r, 8.0, ACCENT.alpha(0.09));
            ui.c.round_line(r, 8.0, ACCENT.alpha(0.28), 1.0);
            ui.c.round(rect(r.x + 1.0, r.y + 5.0, 2.5, r.h - 10.0), 1.25, ACCENT);
        } else if ui.is_hover(r) {
            ui.c.round(r, 8.0, CARD2);
        }
        if i + 1 < app.plan_values.len() && !selected {
            ui.c.line(r.x + 8.0, ry + PLAN_ROW - 0.5, r.right() - 8.0, ry + PLAN_ROW - 0.5, LINE.alpha(0.5), 1.0);
        }
        if ui.hit(&format!("pl{i}"), r) {
            app.pw_sel = app.plans[i].id.clone();
        }
        if ui.right_hit(r) {
            app.pw_sel = app.plans[i].id.clone();
            ui.menu("pw-menu", &[("Exportar", true), ("Editar", true)]);
        }

        let name_w = (t.right() - 16.0 - total - (r.x + 12.0) - 8.0).max(60.0);
        let wt = if is_active || selected { Weight::Semibold } else { Weight::Regular };
        ui.c.text_fit_raw(rect(r.x + 12.0, r.y, name_w, r.h), &v.name, 13.5, TEXT, Align::Left, wt);

        let bad = bad_plan(i, v.min);
        let cells = [
            format!("{}%", v.min),
            format!("{}%", v.epp),
            crate::i18n::tr(power::boost_name(v.boost)).into_owned(),
            format!("{}%", v.park),
        ];
        let mut cx = t.right() - 16.0 - total;
        for (j, cell) in cells[..cols.len()].iter().enumerate() {
            let color = if bad && j == 0 { WARN } else { TEXT2 };
            let cwt = if bad && j == 0 { Weight::Semibold } else { Weight::Regular };
            ui.c.text_fit_raw(rect(cx, r.y, cols[j].1, r.h), cell, 13.0, color, Align::Left, cwt);
            cx += cols[j].1 + 8.0;
        }

        let badge_y = r.y + (r.h - 22.0) / 2.0;
        let is_prisma_plan = power::is_prisma(&v.name, power::NAME_REST) || power::is_prisma(&v.name, power::NAME_GAME);
        if is_active {
            let col = if app.detector.mode == Mode::Rest { OK } else { WARN };
            let lbl = crate::i18n::tr("Ativo");
            let bw = (measure_raw(&lbl, 11.5, Weight::Semibold) + 28.0).max(38.0);
            ui.badge_dot_raw(t.right() - 16.0 - bw, badge_y, 22.0, &lbl, col);
        } else if is_prisma_plan {
            let lbl = crate::i18n::tr("Ocioso");
            let bw = (measure_raw(&lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
            ui.badge_raw(t.right() - 16.0 - bw, badge_y, 22.0, &lbl, OK);
        } else {
            let lbl = crate::i18n::tr("Reserva");
            let bw = (measure_raw(&lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
            ui.badge_raw(t.right() - 16.0 - bw, badge_y, 22.0, &lbl, MUTED);
        }
    }
    ui.end_scroll();

    match ui.menu_pick("pw-menu") {
        Some(0) => app.export_plan(&app.pw_sel.clone()),
        Some(_) => {
            let id = app.pw_sel.clone();
            app.open_plan(&id);
            return;
        }
        None => {}
    }

    if warn {
        ui.banner(rect(t.x + 14.0, t.bottom() - banner_h - 10.0, t.w - 28.0, banner_h), "", warn_msg, WARN);
    }

    // Cartão "Proteção térmica & Modo portátil" abaixo da tabela de planos (cabe limpo de 1100px a 1600px).
    let pr = rect(x, t.bottom() + 12.0, left_w, prot_h);
    ui.card(pr);
    let (pill_txt, pill_col, pill_dot) = if !ext.thermal_guard_on {
        if let Some(tc) = guard_st.temp_c.or(app.snap.cpu_temp).or_else(|| (app.snap.gpu.temp > 0).then_some(app.snap.gpu.temp as f32)) {
            (format!("{} · {:.0} °C", crate::i18n::tr("Desligado"), tc), MUTED, false)
        } else {
            (crate::i18n::tr("Desligado").into_owned(), MUTED, false)
        }
    } else {
        match guard_st.thermal {
            ThermalState::Softening => {
                let txt = match guard_st.temp_c {
                    Some(tc) => format!("{} · {:.0} °C", crate::i18n::tr("Suavizando boost"), tc),
                    None => crate::i18n::tr("Suavizando boost").into_owned(),
                };
                (txt, WARN, true)
            }
            ThermalState::Severe => {
                let txt = match guard_st.temp_c {
                    Some(tc) => format!("{} · {:.0} °C", crate::i18n::tr("Boost desligado"), tc),
                    None => crate::i18n::tr("Boost desligado").into_owned(),
                };
                (txt, REC, true)
            }
            ThermalState::NoSensor => (crate::i18n::tr("Sem sensor PawnIO").into_owned(), WARN, false),
            ThermalState::Normal | ThermalState::Off => {
                let live_t = guard_st
                    .temp_c
                    .or(app.snap.cpu_temp)
                    .or_else(|| (app.snap.gpu.temp > 0).then_some(app.snap.gpu.temp as f32));
                if let Some(tc) = live_t {
                    (format!("{} · {:.0} °C", crate::i18n::tr("Normal"), tc), OK, true)
                } else if !guard_st.has_sensor && !crate::sys::cputemp::OPEN.load(std::sync::atomic::Ordering::Relaxed) {
                    (crate::i18n::tr("Sem sensor PawnIO").into_owned(), WARN, false)
                } else {
                    (crate::i18n::tr("Normal").into_owned(), OK, true)
                }
            }
        }
    };
    let pill_w = if pill_dot {
        (measure_raw(&pill_txt, 11.5, Weight::Semibold) + 28.0).max(38.0)
    } else {
        (measure_raw(&pill_txt, 11.5, Weight::Semibold) + 18.0).max(28.0)
    };
    let min_title_end = pr.x + 14.0 + 188.0;
    let mut pr_right = pr.right() - 14.0;
    if pr_right - pill_w > min_title_end {
        pr_right -= pill_w;
        if pill_dot {
            ui.badge_dot_raw(pr_right, pr.y + 10.0, 22.0, &pill_txt, pill_col);
        } else {
            ui.badge_raw(pr_right, pr.y + 10.0, 22.0, &pill_txt, pill_col);
        }
        pr_right -= 8.0;
    }
    if guard_st.battery_eco_active {
        let eco_lbl = crate::i18n::tr("Eco bateria");
        let eco_w = (measure_raw(&eco_lbl, 11.5, Weight::Semibold) + 28.0).max(38.0);
        if pr_right - eco_w > min_title_end {
            pr_right -= eco_w;
            ui.badge_dot_raw(pr_right, pr.y + 10.0, 22.0, &eco_lbl, OK);
            pr_right -= 8.0;
        }
    }
    let pr_title_w = (pr_right - (pr.x + 14.0)).max(120.0);
    let pr_title = if pr_title_w >= 230.0 {
        "Proteção térmica & Modo portátil"
    } else {
        "Proteção & Portátil"
    };
    ui.c.text_fit(
        rect(pr.x + 14.0, pr.y + 10.0, pr_title_w, 22.0),
        pr_title,
        15.0,
        TEXT,
        Align::Left,
        Weight::Semibold,
    );

    let mut ext_changed = false;
    let inner_x = pr.x + 14.0;
    let inner_w = (pr.w - 28.0).max(260.0);
    let step_w = 114.0;
    let right_col_w = if inner_w >= 680.0 {
        310.0
    } else if inner_w >= 540.0 {
        250.0
    } else {
        204.0
    };
    let left_col_w = (inner_w - right_col_w - 14.0).max(160.0);
    let right_col_x = inner_x + left_col_w + 14.0;

    // Linha 1: Guardião térmico suave + Stepper Teto (75..=95 °C).
    let row1_y = pr.y + if compact_prot { 36.0 } else { 42.0 };
    let th_r = rect(inner_x, row1_y, left_col_w, 32.0);
    ext_changed |= ui.switch("th-guard", th_r, "Guardião térmico suave", &mut ext.thermal_guard_on);
    ui.tip(
        th_r,
        "Se CPU ou GPU passar do teto por 4 s, reduz o boost para Eficiente (ou Desligado a +4 °C) e restaura automaticamente ao esfriar.",
    );
    let teto_lbl_w = (right_col_w - step_w - 8.0).max(36.0);
    ui.c.text_fit(
        rect(right_col_x, row1_y, teto_lbl_w, 32.0),
        "Teto",
        12.5,
        if ext.thermal_guard_on { TEXT2 } else { MUTED },
        Align::Right,
        Weight::Regular,
    );
    ext_changed |= ui.stepper(
        "th-limit",
        rect(right_col_x + teto_lbl_w + 8.0, row1_y + 1.0, step_w, 30.0),
        &mut ext.thermal_limit_c,
        (75, 95),
        1,
        " °C",
    );

    // Linha 2: Economia automática na bateria + Stepper Segurar Modo Jogo no Alt+Tab (15..=300 s).
    let row2_y = pr.y + if compact_prot { 74.0 } else { 82.0 };
    let bat_r = rect(inner_x, row2_y, left_col_w, 32.0);
    if has_bat {
        ext_changed |= ui.switch("bat-eco", bat_r, "Economia automática na bateria", &mut ext.battery_eco_on);
        ui.tip(
            bat_r,
            "Ao tirar da tomada em repouso, aplica modo econômico (EPP 80 e boost desligado na bateria) e restaura ao reconectar o carregador.",
        );
    } else {
        let desk_lbl = crate::i18n::tr("Desktop (sem bateria)");
        let desk_w = (measure_raw(&desk_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
        let lbl_w = (left_col_w - desk_w - 8.0).max(80.0);
        ui.c.text_fit(rect(inner_x, row2_y, lbl_w, 32.0), "Economia na bateria", 13.0, MUTED, Align::Left, Weight::Regular);
        if left_col_w >= desk_w + 84.0 {
            ui.badge_raw(inner_x + lbl_w + 8.0, row2_y + 5.0, 22.0, &desk_lbl, MUTED);
        }
    }

    let alt_lbl = if right_col_w >= 300.0 {
        "Segurar Modo Jogo no Alt+Tab"
    } else if right_col_w >= 240.0 {
        "Segurar no Alt+Tab"
    } else {
        "Alt+Tab"
    };
    let alt_lbl_w = (right_col_w - step_w - 8.0).max(48.0);
    let alt_lbl_r = rect(right_col_x, row2_y, alt_lbl_w, 32.0);
    ui.c.text_fit(alt_lbl_r, alt_lbl, 12.5, TEXT2, Align::Right, Weight::Regular);
    ui.tip(
        alt_lbl_r,
        "Segurar Modo Jogo no Alt+Tab enquanto o jogo continuar aberto; ao fechar o jogo, volta ao repouso em 15 s.",
    );
    ext_changed |= ui.stepper(
        "alt-hold",
        rect(right_col_x + alt_lbl_w + 8.0, row2_y + 1.0, step_w, 30.0),
        &mut ext.alt_tab_hold_secs,
        (15, 300),
        15,
        " s",
    );

    if ext_changed {
        power::set_ext_config(ext);
        if power::sync_guards(&app.cfg, app.detector.mode) {
            app.refresh_plans();
        }
    }

    // Cartão lateral: "O que conta como carga" usando switches pílula.
    let rr = rect(t.right() + 14.0, by, rules_w, bh);
    ui.card(rr);
    ui.title(rect(rr.x + 14.0, rr.y + 11.0, rr.w - 28.0, 22.0), "O que conta como carga");

    let rules_view = rect(rr.x + 10.0, rr.y + 38.0, rr.w - 20.0, (rr.h - 46.0).max(60.0));
    let rw = rules_view.w - 8.0;
    let full_h = measure("Jogo em tela cheia ou sem bordas", 13.5, Weight::Regular, Some((rw - 44.0).max(80.0)))
        .1
        .ceil()
        .max(24.0)
        + 6.0;
    let lib_h = measure("Steam, Epic, GOG e Xbox", 13.5, Weight::Regular, Some((rw - 44.0).max(80.0)))
        .1
        .ceil()
        .max(24.0)
        + 6.0;
    let note_txt = format!(
        "Sai em 15 s ao fechar o jogo, segura {} s no Alt+Tab e volta da carga em 60 s.",
        ext.alt_tab_hold_secs
    );
    let note_h = measure(&note_txt, 12.0, Weight::Regular, Some(rw.max(80.0))).1.ceil().max(18.0);
    let box_h = 72.0;
    let rules_content_h = full_h + 8.0 + box_h + 8.0 + box_h + 8.0 + lib_h + 12.0 + note_h + 6.0;

    ui.begin_scroll("energy-rules", rules_view, rules_content_h);
    let c = &mut app.cfg;
    let mut changed = false;
    let rx = rules_view.x + 4.0;
    let mut ry = rules_view.y + 2.0;

    changed |= ui.switch_wrap("r-full", rect(rx, ry, rw, full_h), "Jogo em tela cheia ou sem bordas", &mut c.rule_fullscreen);
    ry += full_h + 8.0;

    let gpu_box = rect(rx, ry, rw, box_h);
    ui.c.round(gpu_box, 9.0, BG);
    ui.c.round_line(gpu_box, 9.0, if c.rule_gpu { BORDER } else { LINE }, 1.0);
    changed |= ui.switch("r-gpu", rect(gpu_box.x + 9.0, gpu_box.y + 6.0, gpu_box.w - 18.0, 24.0), "GPU 3D", &mut c.rule_gpu);
    changed |= load_row(ui, "g", rect(gpu_box.x + 9.0, gpu_box.y + 35.0, gpu_box.w - 18.0, 30.0), &mut c.load_gpu_pct, &mut c.load_gpu_secs, c.rule_gpu);
    ry += box_h + 8.0;

    let cpu_box = rect(rx, ry, rw, box_h);
    ui.c.round(cpu_box, 9.0, BG);
    ui.c.round_line(cpu_box, 9.0, if c.rule_cpu { BORDER } else { LINE }, 1.0);
    changed |= ui.switch("r-cpu", rect(cpu_box.x + 9.0, cpu_box.y + 6.0, cpu_box.w - 18.0, 24.0), "CPU", &mut c.rule_cpu);
    changed |= load_row(ui, "c", rect(cpu_box.x + 9.0, cpu_box.y + 35.0, cpu_box.w - 18.0, 30.0), &mut c.load_cpu_pct, &mut c.load_cpu_secs, c.rule_cpu);
    ry += box_h + 8.0;

    changed |= ui.switch_wrap("r-lib", rect(rx, ry, rw, lib_h), "Steam, Epic, GOG e Xbox", &mut c.rule_library);
    ry += lib_h + 6.0;

    ui.c.line(rx, ry, rx + rw, ry, LINE, 1.0);
    ui.c.text_wrap(rect(rx, ry + 6.0, rw, note_h + 2.0), &note_txt, 12.0, MUTED, Weight::Regular);
    ui.end_scroll();

    // Por último, porque a lista aberta dos seletores fica por cima do resto.
    let mut on = app.cfg.on_game as usize;
    let opts = [
        "Perguntar se quero otimizar".to_string(),
        "Otimizar sem perguntar".to_string(),
        "Não perguntar".to_string(),
    ];
    if ui.select("ongame", sel_ongame_r, &opts, &mut on) {
        app.cfg.on_game = on as u8;
        changed = true;
    }
    if auto {
        if let Some(rr_rest) = sel_rest_r {
            changed |= plan_select(ui, "prest", rr_rest, &names, &ids, &mut app.cfg.plan_rest);
        }
        if let Some(rr_game) = sel_game_r {
            changed |= plan_select(ui, "pgame", rr_game, &names, &ids, &mut app.cfg.plan_game);
        }
    } else if let Some(rr_fixed) = sel_fixed_r {
        let fixed_names: Vec<String> = std::iter::once(crate::i18n::tr("Sem plano fixo").into_owned()).chain(names.iter().cloned()).collect();
        let fixed_ids: Vec<String> = std::iter::once(String::new()).chain(ids.iter().cloned()).collect();
        let prev = app.cfg.plan_fixed.clone();
        if plan_select(ui, "pfixed", rr_fixed, &fixed_names, &fixed_ids, &mut app.cfg.plan_fixed) {
            app.cfg.save();
            if !app.apply_power_choice() && !app.cfg.plan_fixed.eq_ignore_ascii_case(&prev) {
                crate::link::options_changed("");
            }
        }
    }
    if changed {
        app.cfg.save();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn energy_helpers_format_duration_triggers_and_specs() {
        assert_eq!(fmt_dur(0.0), "0m");
        assert_eq!(fmt_dur(34.0 * 60.0), "34m");
        assert_eq!(fmt_dur(74.0 * 60.0), "1h 14m");

        let mut cfg = crate::config::Config::default();
        cfg.rule_fullscreen = true;
        cfg.rule_gpu = true;
        cfg.load_gpu_pct = 35;
        cfg.load_gpu_secs = 20;
        cfg.rule_cpu = false;
        cfg.rule_library = true;
        assert_eq!(trigger_summary(&cfg), "Tela cheia · GPU > 35% (20s) · Lojas");

        cfg.rule_fullscreen = false;
        cfg.rule_gpu = false;
        cfg.rule_library = false;
        assert_eq!(trigger_summary(&cfg), "Nenhum gatilho marcado");
    }
}


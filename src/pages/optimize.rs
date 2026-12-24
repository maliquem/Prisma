use std::borrow::Cow;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::*;
use crate::optimizer::{self, Suggestion};

static LAST_PROBE: Mutex<Option<Instant>> = Mutex::new(None);
const PROBE_TTL: Duration = Duration::from_secs(2);

/// Calcula o intervalo `[first..last)` visível de uma lista de altura fixa (com margem de 1 item).
fn visible_range(scroll_y: f32, view_h: f32, row_h: f32, len: usize) -> (usize, usize) {
    if len == 0 || row_h <= 0.0 || view_h <= 0.0 {
        return (0, 0);
    }
    let sy = scroll_y.max(0.0);
    let first = ((sy / row_h).floor() as isize - 1).max(0) as usize;
    let vis_count = ((view_h / row_h).ceil() as usize).saturating_add(3);
    let last = first.saturating_add(vis_count).min(len);
    (first.min(last), last)
}

/// Traduz o template estático com sentinelas constantes (evita poluir cache de i18n e impede
/// `i18n::captures()` de quebrar nomes de programa com `" ("` ou `"{}"`) e substitui os argumentos numa passada.
/// Usar apenas em desenhos `_raw` (onde o widget não re-chama `i18n::tr`).
fn format_template_with<'a, F>(template: &str, args: &[&str], tr_fn: F) -> String
where
    F: FnOnce(&str) -> Cow<'a, str>,
{
    let mut probe = String::with_capacity(template.len() + args.len() * 4);
    let mut rest = template;
    let mut idx = 0usize;
    while let Some(pos) = rest.find("{}") {
        probe.push_str(&rest[..pos]);
        if idx < args.len() {
            probe.push('\u{E000}');
            probe.push_str(&idx.to_string());
            probe.push('\u{E001}');
            idx += 1;
        } else {
            probe.push_str("{}");
        }
        rest = &rest[pos + 2..];
    }
    probe.push_str(rest);

    let translated = tr_fn(&probe);
    let extra: usize = args.iter().map(|a| a.len()).sum();
    let mut out = String::with_capacity(translated.len() + extra);
    let mut s = translated.as_ref();
    while let Some(start) = s.find('\u{E000}') {
        out.push_str(&s[..start]);
        let after = &s[start + '\u{E000}'.len_utf8()..];
        if let Some(end) = after.find('\u{E001}') {
            if let Ok(arg_i) = after[..end].parse::<usize>() {
                if let Some(val) = args.get(arg_i) {
                    out.push_str(val);
                    s = &after[end + '\u{E001}'.len_utf8()..];
                    continue;
                }
            }
        }
        out.push('\u{E000}');
        s = after;
    }
    out.push_str(s);
    out
}

fn format_template(template: &str, args: &[&str]) -> String {
    format_template_with(template, args, |s| Cow::Owned(crate::i18n::tr(s).into_owned()))
}

fn format_suggestion_msg(hint: Option<&Suggestion>) -> String {
    match hint {
        None => crate::i18n::tr("Sem sugestões agora. O Prisma aprende com o que você usa.").into_owned(),
        Some(Suggestion::White(e, days)) => {
            let days_s = days.to_string();
            format_template(
                "{} ficou {} dias aberto sem você usar. Colocar na whitelist?",
                &[app_name(e), &days_s],
            )
        }
        Some(Suggestion::Black(e)) => {
            format_template("Você usa {} sempre. Colocar na blacklist?", &[app_name(e)])
        }
    }
}

fn sync_live_protections(app: &mut App) {
    // Coalesce por 2 s: 0 alocações e 0 clones em quadros intermediários a 60 FPS.
    let should_probe = {
        let mut lp = LAST_PROBE.lock().unwrap_or_else(|e| e.into_inner());
        match *lp {
            Some(t) if t.elapsed() < PROBE_TTL => false,
            _ => {
                *lp = Some(Instant::now());
                true
            }
        }
    };
    if !should_probe {
        return;
    }

    // Consulta sempre as sessões WASAPI ao vivo (evita `app.sessions` obsoleto de uma visita anterior à aba Volume).
    let active_audio: Vec<u32> = crate::sys::audio::sessions()
        .into_iter()
        .filter(|s| s.active && s.pid > 4)
        .map(|s| s.pid)
        .collect();
    let downloads_active = crate::downloads::manager()
        .snapshot()
        .iter()
        .any(|j| j.state.is_active());

    let audio_changed = optimizer::sync_active_audio_pids(&active_audio);
    let tasks_changed = optimizer::sync_prisma_tasks_active(app.is_recording(), downloads_active);
    if audio_changed || tasks_changed {
        app.refresh_candidates();
    }
}

fn list_card(ui: &mut Ui, app: &mut App, r: Rect, title: &str, sub: &str, badge_col: Color, key: &str, is_white: bool) -> bool {
    let mut items = if is_white {
        std::mem::take(&mut app.cfg.white)
    } else {
        std::mem::take(&mut app.cfg.black)
    };

    ui.card(r);
    let cnt = items.len().to_string();
    let cnt_w = (measure_raw(&cnt, 11.5, Weight::Semibold) + 18.0).max(28.0);
    ui.badge_raw(r.right() - 16.0 - cnt_w, r.y + 12.0, 22.0, &cnt, badge_col);
    let tw = (r.w - 38.0 - cnt_w).max(60.0);
    ui.c.text_fit(rect(r.x + 16.0, r.y + 10.0, tw, 20.0), title, 14.0, TEXT, Align::Left, Weight::Semibold);
    ui.c.text_fit(rect(r.x + 16.0, r.y + 30.0, tw, 18.0), sub, 12.0, MUTED, Align::Left, Weight::Regular);

    let list = rect(r.x + 10.0, r.y + 54.0, r.w - 20.0, (r.h - 64.0).max(36.0));
    let mut changed = false;
    if items.is_empty() {
        ui.c.text_fit(rect(list.x + 6.0, list.y + 6.0, (list.w - 12.0).max(40.0), 20.0), "Nenhum programa", 12.0, MUTED, Align::Left, Weight::Regular);
    } else {
        const ITEM_H: f32 = 36.0;
        ui.begin_scroll(key, list, items.len() as f32 * ITEM_H);
        let (first, last) = visible_range(ui.scroll_y(), list.h, ITEM_H, items.len());
        let mut remove = None;
        for (i, v) in items.iter().enumerate().take(last).skip(first) {
            let y = list.y + i as f32 * ITEM_H;
            let row = rect(list.x, y, list.w, ITEM_H - 4.0);
            let hov = ui.is_hover(row);
            ui.c.round(row, 7.0, if hov { CARD2 } else { BG });
            ui.c.round_line(row, 7.0, if hov { BORDER } else { LINE }, 1.0);
            let path = app.path_by_name(v);
            ui.file_icon(&path, v, rect(row.x + 7.0, row.y + 6.0, 20.0, 20.0));
            ui.c.text_fit_raw(rect(row.x + 34.0, row.y, (row.w - 66.0).max(40.0), row.h), app_name(v), 13.0, TEXT, Align::Left, Weight::Regular);
            let b = rect(row.right() - 28.0, row.y + 4.0, 24.0, 24.0);
            if ui.is_hover(b) {
                ui.c.round(b, 6.0, BORDER);
            }
            ui.c.icon(b.x + 4.0, b.y + 4.0, 16.0, &[&[(6., 6.), (18., 18.)], &[(18., 6.), (6., 18.)]], MUTED);
            if ui.hit(&format!("{key}-x-{v}"), b) {
                remove = Some(i);
            }
        }
        ui.end_scroll();
        if let Some(i) = remove {
            items.remove(i);
            changed = true;
        }
    }

    if is_white {
        app.cfg.white = items;
    } else {
        app.cfg.black = items;
    }
    changed
}

fn report_eco_outcome(app: &mut App, out: optimizer::EcoOutcome) {
    if out.blocked_by_anticheat {
        app.toast.info("Anti-cheat ativo: Modo Eficiência pausado por segurança");
    } else if out.applied > 0 {
        let msg = if out.trimmed > 0 {
            format!("Modo Eficiência aplicado em {} processos ({} com RAM enxugada)", out.applied, out.trimmed)
        } else {
            format!("Modo Eficiência aplicado em {} processos", out.applied)
        };
        app.toast.info(&msg);
    } else if out.skipped > 0 {
        app.toast.info("Nenhum processo elegível para Modo Eficiência agora");
    }
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    sync_live_protections(app);

    header(ui, a, "Otimizar", "Nada é fechado sem você confirmar.");
    defaults_button(
        ui,
        app,
        a.right() - 124.0,
        crate::config::Defaults::Optimize,
        "Esvazia as listas de nunca fechar e sempre fechar, e as sugestões recusadas. Essa ação não fecha nenhum programa.",
    );

    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let top = 86.0;
    let rw = if w < 900.0 { 286.0 } else { 306.0 };
    let lw = w - rw - 14.0;
    let h = (a.h - top - 18.0).max(240.0);

    let mut n = 0usize;
    let mut ram = 0u64;
    let mut vram = 0u64;
    let mut max_ram = 1u64;
    let mut eco_eligible = 0usize;
    for c in &app.cands {
        if c.ram > max_ram {
            max_ram = c.ram;
        }
        if !c.audio_active && !c.media_protected && optimizer::is_eco_eligible_exe(&c.exe) {
            eco_eligible += 1;
        }
        if c.on {
            n += 1;
            ram = ram.saturating_add(c.ram);
            vram = vram.saturating_add(c.vram);
        }
    }
    let total_cands = app.cands.len();
    let stats = optimizer::reclaimed_stats();
    let last_closed = optimizer::last_closed_summary(&app.snap.groups);
    let eco_active = optimizer::ecoqos_active_count();

    // Cartão Hero "Pode fechar"
    let hero = rect(x, top, lw, 96.0);
    ui.card_hero(hero);
    let cta_w = (measure("Otimizar agora", 13.5, Weight::Semibold, None).0 + 36.0).clamp(154.0, 192.0);
    let hero_left_w = (hero.w - cta_w - 40.0).max(140.0);

    ui.c.text_fit(rect(hero.x + 18.0, hero.y + 11.0, hero_left_w, 18.0), "Pode fechar", 12.0, MUTED, Align::Left, Weight::Semibold);
    if stats.session_apps > 0 || stats.lifetime_apps > 0 {
        let stats_txt = if stats.session_apps > 0 {
            format_template(
                "Sessão: {} ({}) · Total: {}",
                &[&fmt_mem(stats.session_bytes), &stats.session_apps.to_string(), &fmt_mem(stats.lifetime_bytes)],
            )
        } else {
            format_template(
                "Economizado no histórico: {} ({})",
                &[&fmt_mem(stats.lifetime_bytes), &stats.lifetime_apps.to_string()],
            )
        };
        let label_w = measure("Pode fechar", 12.0, Weight::Semibold, None).0 + 12.0;
        let sw = hero_left_w - label_w;
        if sw > 120.0 {
            ui.c.text_fit_raw(rect(hero.x + 18.0 + label_w, hero.y + 11.0, sw, 18.0), &stats_txt, 11.5, OK, Align::Right, Weight::Regular);
        }
    }

    let ram_txt = fmt_mem(ram);
    let ram_col = if ram > 0 { OK } else { ACCENT };
    ui.c.text_raw(rect(hero.x + 18.0, hero.y + 29.0, hero_left_w, 34.0), &ram_txt, 28.0, ram_col, Align::Left, Weight::Semibold);
    let ram_w = measure_raw(&ram_txt, 28.0, Weight::Semibold);
    let cnt_full = format!("{n} / {total_cands} {}", crate::i18n::tr("selecionados"));
    let cnt_short = format!("{n} / {total_cands}");
    let bx = hero.x + 28.0 + ram_w;
    let max_bx = hero.right() - cta_w - 22.0;
    let full_w = (measure_raw(&cnt_full, 11.5, Weight::Semibold) + 18.0).max(28.0);
    let short_w = (measure_raw(&cnt_short, 11.5, Weight::Semibold) + 18.0).max(28.0);
    if bx + full_w <= max_bx {
        ui.badge_raw(bx, hero.y + 35.0, 22.0, &cnt_full, if n > 0 { OK } else { MUTED });
    } else if bx + short_w <= max_bx {
        ui.badge_raw(bx, hero.y + 35.0, 22.0, &cnt_short, if n > 0 { OK } else { MUTED });
    }

    let freed_base = format_template("Libera {} de RAM", &[&ram_txt]);
    let summary = if vram > 0 {
        format!("{freed_base} · {} VRAM", fmt_mem(vram))
    } else {
        freed_base
    };
    ui.c.text_fit_raw(rect(hero.x + 18.0, hero.y + 67.0, hero_left_w, 18.0), &summary, 12.5, TEXT2, Align::Left, Weight::Regular);

    if ui.button_prism("close", rect(hero.right() - 16.0 - cta_w, hero.y + 26.0, cta_w, 44.0), "Otimizar agora", n > 0) {
        app.close_selected();
    }

    // Faixa de ações rápidas: EcoQoS (Windows 11) + Reabrir últimos fechados + Limpar histórico
    // Quebra automaticamente em 2 linhas em larguras estreitas para nunca cortar botões.
    const STRIP_ROW_H: f32 = 34.0;
    let strip_y = hero.bottom() + 8.0;
    let mut sx = x;
    let mut sy = strip_y;
    let max_sx = x + lw;

    let eco_lbl = "Modo Eficiência";
    let eco_w = (measure(eco_lbl, 12.5, Weight::Semibold, None).0 + 24.0).clamp(118.0, 168.0);
    let eco_r = rect(sx, sy, eco_w.min(lw.max(0.0)), STRIP_ROW_H);
    if eco_r.w >= 90.0 {
        if ui.button_tone("eco-batch", eco_r, eco_lbl, ACCENT, eco_eligible > 0) {
            let fg_pid = optimizer::foreground_pid();
            let out = optimizer::apply_ecoqos_batch(&app.cands, fg_pid, app.detector.game_pid, true);
            report_eco_outcome(app, out);
        }
        ui.tip(eco_r, "Ativa EcoQoS do Windows 11 e libera RAM ociosa sem fechar os programas.");
        sx = eco_r.right() + 8.0;
    }

    if eco_active > 0 {
        let compact = last_closed.total > 0 && lw < 660.0;
        let rest_eco_lbl = if !compact && max_sx - sx > 240.0 {
            "Restaurar desempenho normal"
        } else {
            "Restaurar normal"
        };
        let rew = (measure(rest_eco_lbl, 12.5, Weight::Semibold, None).0 + 24.0).clamp(124.0, 224.0);
        if sx + rew > max_sx && sx > x {
            sx = x;
            sy += STRIP_ROW_H + 6.0;
        }
        let r = rect(sx, sy, rew.min((max_sx - sx).max(0.0)), STRIP_ROW_H);
        if ui.button_tone("eco-restore-all", r, rest_eco_lbl, OK, true) {
            let count = optimizer::restore_all_ecoqos();
            app.toast.info(&format!("Desempenho normal restaurado em {} processos", count));
        }
        sx = r.right() + 8.0;
    }

    if last_closed.total > 0 {
        let reopen_lbl = format!("Reabrir últimos fechados ({})", last_closed.restorable);
        let clear_lbl = "Limpar histórico";
        let clear_w = (measure(clear_lbl, 12.0, Weight::Regular, None).0 + 20.0).clamp(102.0, 146.0);
        let reopen_w = (measure(&reopen_lbl, 12.5, Weight::Semibold, None).0 + 24.0).clamp(172.0, 250.0);
        if sx + reopen_w + 6.0 + clear_w > max_sx && sx > x {
            sx = x;
            sy += STRIP_ROW_H + 6.0;
        }
        let avail = (max_sx - sx).max(0.0);
        let rw_btn = if avail >= reopen_w + 6.0 + clear_w {
            reopen_w
        } else {
            (avail - clear_w - 6.0).max(120.0).min(avail)
        };
        let rb = rect(sx, sy, rw_btn, STRIP_ROW_H);
        if ui.button_tone("restore-last", rb, &reopen_lbl, OK, last_closed.restorable > 0) {
            let count = optimizer::restore_last_closed();
            app.toast.info(&format!("Reabertos {} programas", count));
        }
        if last_closed.ram > 0 {
            let tip = format!("Último lote: {} de RAM", fmt_mem(last_closed.ram));
            ui.tip(rb, &tip);
        }
        sx = rb.right() + 6.0;
        if sx + clear_w <= max_sx + 1.0 {
            let cb = rect(sx, sy, clear_w.min((max_sx - sx).max(0.0)), STRIP_ROW_H);
            if ui.button("clear-last", cb, clear_lbl, false) {
                optimizer::clear_last_closed();
            }
        }
    }

    let strip_bottom = sy + STRIP_ROW_H;
    let strip_total_h = strip_bottom - strip_y;

    // Lista de candidatos + barra de teimosos + nota permanente
    let l = rect(x, strip_bottom + 10.0, lw, (h - hero.h - strip_total_h - 18.0).max(140.0));
    ui.card(l);

    let note = "Pede para o programa fechar normalmente, então trabalho não salvo gera o aviso dele. Forçar é uma opção à parte.";
    let note_h = measure(note, 12.0, Weight::Regular, Some((l.w - 32.0).max(120.0))).1.ceil().max(18.0);
    let stub_msg = if app.stubborn.is_empty() {
        String::new()
    } else {
        let names: Vec<&str> = app.stubborn.iter().map(|s| app_name(&s.0)).collect();
        format!("Não fecharam: {}", names.join(", "))
    };
    let force_w = 88.0;
    let stub_h = if app.stubborn.is_empty() {
        0.0
    } else {
        Ui::banner_h((l.w - 32.0 - force_w - 8.0).max(120.0), "", &stub_msg).max(40.0)
    };
    let footer = note_h + 24.0 + if stub_h > 0.0 { stub_h + 10.0 } else { 0.0 };

    let list = rect(l.x + 10.0, l.y + 10.0, l.w - 20.0, (l.h - 16.0 - footer).max(60.0));

    let always_lbl = crate::i18n::tr("Sempre");
    let always_bw = (measure_raw(&always_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
    let audio_lbl = crate::i18n::tr("Áudio ativo");
    let audio_bw = (measure_raw(&audio_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
    let media_lbl = crate::i18n::tr("Mídia");
    let media_bw = (measure_raw(&media_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
    let eco_badge_lbl = crate::i18n::tr("Eco");
    let eco_badge_bw = (measure_raw(&eco_badge_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);

    const CAND_H: f32 = 66.0;
    let mut to_black = None;
    let mut to_white = None;
    let mut eco_toggle: Option<(String, Vec<u32>, bool)> = None;

    if app.cands.is_empty() {
        ui.c.text_wrap(
            rect(list.x + 8.0, list.y + 10.0, (list.w - 16.0).max(120.0), 40.0),
            "Nenhum programa parado consumindo memória agora.",
            13.0,
            MUTED,
            Weight::Regular,
        );
    } else {
        // Move para fora sem clonar o Vec/HashMap a cada quadro; restaura logo após `end_scroll`.
        let mut cands = std::mem::take(&mut app.cands);
        ui.begin_scroll("cands", list, cands.len() as f32 * CAND_H);
        let (first, last) = visible_range(ui.scroll_y(), list.h, CAND_H, cands.len());
        for i in first..last {
            let c = &mut cands[i];
            let y = list.y + i as f32 * CAND_H;
            let row = rect(list.x, y, list.w, CAND_H - 6.0);
            let is_eco = optimizer::is_group_ecoqos(&c.pids);
            if c.on {
                ui.c.round(row, 9.0, CARD2);
                ui.c.round_line(row, 9.0, ACCENT.alpha(0.36), 1.0);
            } else if is_eco {
                ui.c.round(row, 9.0, CARD2);
                ui.c.round_line(row, 9.0, OK.alpha(0.32), 1.0);
            } else if ui.is_hover(row) {
                ui.c.round(row, 9.0, CARD2);
                ui.c.round_line(row, 9.0, BORDER, 1.0);
            }
            let mut on = c.on;
            let chk = rect(row.x + 8.0, row.y, 28.0, row.h);
            if ui.check_box(&format!("c-{}", c.exe), chk, app_name(&c.exe), &mut on) {
                c.on = on;
                if on {
                    app.unchecked.remove(&c.exe);
                    app.checked.insert(c.exe.clone());
                } else {
                    app.checked.remove(&c.exe);
                    app.unchecked.insert(c.exe.clone());
                }
            }

            let ib = rect(row.x + 40.0, row.y + (row.h - 26.0) / 2.0, 26.0, 26.0);
            ui.c.round(ib, 6.0, CARD);
            ui.c.round_line(ib, 6.0, BORDER, 1.0);
            let pid0 = c.pids.first().copied().unwrap_or(0);
            let path = app.path_of(&c.exe, pid0).unwrap_or_default();
            ui.file_icon(&path, &c.exe, rect(ib.x + 3.0, ib.y + 3.0, 20.0, 20.0));

            let eco_w = 56.0;
            let prot_w = 70.0;
            let semp_w = 64.0;
            let btns_w = eco_w + 5.0 + prot_w + 5.0 + semp_w;
            let btn_x = row.right() - 10.0 - btns_w;
            let mem_w = if row.w < 580.0 { 96.0 } else { 122.0 };
            let mem_x = btn_x - 8.0 - mem_w;

            let mid_x = ib.right() + 10.0;
            let mid_w = (mem_x - mid_x - 8.0).max(0.0);
            if mid_w > 12.0 {
                let name = app_name(&c.exe);
                let name_w = measure_raw(name, 13.5, Weight::Semibold);
                let badge = if c.audio_active {
                    Some((audio_lbl.as_ref(), audio_bw, OK))
                } else if c.media_protected {
                    Some((media_lbl.as_ref(), media_bw, WARN))
                } else if is_eco {
                    Some((eco_badge_lbl.as_ref(), eco_badge_bw, OK))
                } else if c.white {
                    Some((always_lbl.as_ref(), always_bw, ACCENT))
                } else {
                    None
                };
                if let Some((blbl, bw, bcol)) = badge {
                    if mid_w > bw + 60.0 {
                        let nw = name_w.min(mid_w - bw - 8.0);
                        ui.c.text_fit_raw(rect(mid_x, row.y + 6.0, nw + 2.0, 19.0), name, 13.5, TEXT, Align::Left, Weight::Semibold);
                        ui.badge_raw(mid_x + nw + 8.0, row.y + 6.0, 18.0, blbl, bcol);
                    } else {
                        ui.c.text_fit_raw(rect(mid_x, row.y + 6.0, mid_w, 19.0), name, 13.5, TEXT, Align::Left, Weight::Semibold);
                    }
                } else {
                    ui.c.text_fit_raw(rect(mid_x, row.y + 6.0, mid_w, 19.0), name, 13.5, TEXT, Align::Left, Weight::Semibold);
                }
                ui.c.text_fit(rect(mid_x, row.y + 25.0, mid_w, 16.0), &c.why, 12.0, MUTED, Align::Left, Weight::Regular);

                let bar = rect(mid_x, row.y + 46.0, mid_w, 5.0);
                let frac = (c.ram as f32 / max_ram as f32).clamp(0.0, 1.0);
                let bar_col = if !c.on {
                    BORDER2
                } else if c.ram >= 2u64 << 30 {
                    WARN
                } else {
                    ACCENT
                };
                ui.progress_bar(bar, frac, bar_col);
            }

            let mut more = fmt_pct(c.cpu) + " CPU";
            if c.vram > 0 {
                more = format!("{more} · {} VRAM", fmt_mem(c.vram));
            }
            ui.c.text_fit_raw(rect(mem_x, row.y + 8.0, mem_w, 19.0), &fmt_mem(c.ram), 13.5, if c.on { OK } else { TEXT }, Align::Right, Weight::Semibold);
            ui.c.text_fit_raw(rect(mem_x, row.y + 28.0, mem_w, 16.0), &more, 11.5, MUTED, Align::Right, Weight::Regular);

            let eco_btn_r = rect(btn_x, row.y + 15.0, eco_w, 30.0);
            let eco_allowed = !c.audio_active && !c.media_protected && optimizer::is_eco_eligible_exe(&c.exe);
            let eco_btn_lbl = if is_eco { "Normal" } else { "Eco" };
            let eco_btn_tone = if is_eco { OK } else { ACCENT };
            if ui.button_tone(&format!("e-{}", c.exe), eco_btn_r, eco_btn_lbl, eco_btn_tone, eco_allowed || is_eco) {
                eco_toggle = Some((c.exe.clone(), c.pids.clone(), is_eco));
            }
            ui.tip(
                eco_btn_r,
                if is_eco {
                    "Restaurar desempenho normal deste programa."
                } else {
                    "Modo Eficiência (EcoQoS) + enxugar RAM sem fechar."
                },
            );

            if ui.button(&format!("b-{}", c.exe), rect(btn_x + eco_w + 5.0, row.y + 15.0, prot_w, 30.0), "Proteger", false) {
                to_black = Some(c.exe.clone());
            }
            if !c.white && ui.button(&format!("w-{}", c.exe), rect(btn_x + eco_w + 5.0 + prot_w + 5.0, row.y + 15.0, semp_w, 30.0), "Sempre", false) {
                to_white = Some(c.exe.clone());
            }
        }
        ui.end_scroll();
        app.cands = cands;
    }

    if let Some((exe, pids, was_eco)) = eco_toggle {
        if was_eco {
            let count = optimizer::restore_ecoqos_pids(&pids);
            app.toast.info(&format!("Desempenho normal restaurado em {} processos", count));
        } else {
            let fg_pid = optimizer::foreground_pid();
            let out = optimizer::apply_ecoqos_group(&exe, &pids, fg_pid, app.detector.game_pid, true);
            report_eco_outcome(app, out);
        }
    }
    if let Some(e) = to_black {
        app.cfg.white.retain(|v| !v.eq_ignore_ascii_case(&e));
        app.cfg.black.push(e);
        app.cfg.save();
        app.refresh_candidates();
    }
    if let Some(e) = to_white {
        app.cfg.white.push(e);
        app.cfg.save();
        app.refresh_candidates();
    }

    let mut fy = l.bottom() - footer + 4.0;
    if !app.stubborn.is_empty() {
        let bw = (l.w - 28.0 - force_w - 8.0).max(120.0);
        ui.banner(rect(l.x + 14.0, fy, bw, stub_h), "", &stub_msg, WARN);
        if ui.button_tone("force", rect(l.right() - 14.0 - force_w, fy + (stub_h - 32.0) / 2.0, force_w, 32.0), "Forçar", REC, true) {
            app.force_stubborn();
        }
        fy += stub_h + 10.0;
    }
    ui.c.line(l.x + 14.0, fy, l.right() - 14.0, fy, LINE, 1.0);
    ui.c.text_wrap(rect(l.x + 14.0, fy + 8.0, l.w - 28.0, note_h + 2.0), note, 12.0, MUTED, Weight::Regular);

    // Coluna direita: Blacklist, Whitelist e Detecção automática.
    let rx = l.right() + 14.0;
    let hint = app.usage.suggest(&app.cfg, &app.snap.groups);
    let hint_msg = format_suggestion_msg(hint.as_ref());
    let hint_action = match &hint {
        None => None,
        Some(Suggestion::White(e, _)) => Some((e.clone(), true)),
        Some(Suggestion::Black(e)) => Some((e.clone(), false)),
    };
    let msg_h = measure_raw_box(&hint_msg, 12.5, Weight::Regular, Some((rw - 32.0).max(100.0))).1.ceil().max(24.0);
    let detect_h = (42.0 + msg_h + if hint_action.is_some() { 50.0 } else { 18.0 }).max(106.0);
    let lh = ((h - detect_h - 24.0) / 2.0).max(96.0);

    let mut changed = false;
    changed |= list_card(ui, app, rect(rx, top, rw, lh), "Blacklist", "Nunca fechar", MUTED, "black", false);
    changed |= list_card(
        ui,
        app,
        rect(rx, top + lh + 12.0, rw, lh),
        "Whitelist",
        "Sempre fechar ao otimizar",
        ACCENT,
        "white",
        true,
    );
    if changed {
        app.cfg.save();
    }

    let d = rect(rx, top + 2.0 * lh + 24.0, rw, detect_h);
    ui.card_hero(d);
    let loc_lbl = crate::i18n::tr("Local");
    let loc_w = (measure_raw(&loc_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
    ui.badge_raw(d.right() - 16.0 - loc_w, d.y + 11.0, 22.0, &loc_lbl, ACCENT);
    ui.c.text_fit(rect(d.x + 16.0, d.y + 11.0, (d.w - 38.0 - loc_w).max(60.0), 22.0), "Detecção automática", 14.0, TEXT, Align::Left, Weight::Semibold);
    ui.c.text_wrap_raw(rect(d.x + 16.0, d.y + 38.0, d.w - 32.0, msg_h + 4.0), &hint_msg, 12.5, TEXT2, Weight::Regular);
    if let Some((exe, white_sug)) = hint_action {
        let bw = (d.w - 40.0) / 2.0;
        let by = d.bottom() - 44.0;
        if ui.button_tone("sug-y", rect(d.x + 16.0, by, bw, 32.0), "Sim", ACCENT, true) {
            if white_sug {
                app.cfg.white.push(exe);
            } else {
                app.cfg.black.push(exe);
            }
            app.cfg.save();
        } else if ui.button("sug-n", rect(d.x + 24.0 + bw, by, bw, 32.0), "Não", false) {
            app.cfg.ignored.push(exe);
            app.cfg.save();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_range_bounds_and_culling() {
        assert_eq!(visible_range(0.0, 200.0, 40.0, 0), (0, 0));
        assert_eq!(visible_range(0.0, 200.0, 40.0, 100), (0, 8));
        assert_eq!(visible_range(400.0, 200.0, 40.0, 100), (9, 17));
        assert_eq!(visible_range(4000.0, 200.0, 40.0, 100), (99, 100));
        assert_eq!(visible_range(-50.0, 200.0, 40.0, 5), (0, 5));
    }

    #[test]
    fn l10n_format_template_preserves_parens_and_placeholders() {
        // Tradutor puro injetado (sem mutar `i18n::LANG` global em testes paralelos).
        let en_tr = |probe: &str| -> Cow<'static, str> {
            match probe {
                "\u{E000}0\u{E001} ficou \u{E000}1\u{E001} dias aberto sem você usar. Colocar na whitelist?" => Cow::Borrowed(
                    "\u{E000}0\u{E001} stayed open for \u{E000}1\u{E001} days without being used. Add it to the always-close list?",
                ),
                "Você usa \u{E000}0\u{E001} sempre. Colocar na blacklist?" => {
                    Cow::Borrowed("You always use \u{E000}0\u{E001}. Add it to the never-close list?")
                }
                _ => Cow::Owned(probe.to_string()),
            }
        };

        let w = format_template_with(
            "{} ficou {} dias aberto sem você usar. Colocar na whitelist?",
            &[app_name("MyApp (Beta).exe"), "12"],
            en_tr,
        );
        assert_eq!(
            w,
            "MyApp (Beta) stayed open for 12 days without being used. Add it to the always-close list?"
        );

        let b = format_template_with(
            "Você usa {} sempre. Colocar na blacklist?",
            &[app_name("Discord (64-bit).exe")],
            en_tr,
        );
        assert_eq!(b, "You always use Discord (64-bit). Add it to the never-close list?");

        // Placeholder dentro do nome do programa nunca é reexpandido pelo 2º argumento.
        let tricky = format_template_with(
            "{} ficou {} dias aberto sem você usar. Colocar na whitelist?",
            &[app_name("Tool {} (x64).exe"), "9"],
            en_tr,
        );
        assert_eq!(
            tricky,
            "Tool {} (x64) stayed open for 9 days without being used. Add it to the always-close list?"
        );

        // Reordenação de argumentos (ex.: `{2}` antes de `{1}` em outro idioma).
        let reordered = format_template_with(
            "{} -> {}",
            &["App (1)", "7"],
            |_| Cow::Borrowed("Days: \u{E000}1\u{E001} for \u{E000}0\u{E001}"),
        );
        assert_eq!(reordered, "Days: 7 for App (1)");
    }
}

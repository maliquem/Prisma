//! Cartão "Esconder do jogo" da aba Controles (Fase 8): o HidHide esconde o controle físico
//! enquanto a ponte estiver ligada. O cartão Drivers instala, atualiza e remove o HidHide e o
//! ViGEmBus da fonte oficial e avisa quando o filtro do HidHide falta no Windows.

use super::*;
use crate::sys::hidhide;
use crate::sys::nefarius::{self, Kit};
use crate::sys::pads::Pad;

pub fn card(ui: &mut Ui, app: &mut App, list: &[Pad], at: Rect) -> f32 {
    if let Some(m) = hidhide::take_message() {
        app.toast.info(m);
    }
    let busy = hidhide::busy();
    if !hidhide::installed() {
        let note = crate::i18n::tr("O HidHide é um driver gratuito da Nefarius que esconde o controle físico do jogo, para ele ver só o controle da ponte. Ele se instala no cartão Drivers, logo abaixo.");
        let bh = Ui::banner_h(at.w - 32.0, "Driver opcional", &note);
        let r = rect(at.x, at.y, at.w, 56.0 + bh);
        ui.card(r);
        let bw = (measure("Não instalado", 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
        ui.title(rect(r.x + 16.0, r.y + 12.0, (r.w - 40.0 - bw).max(60.0), 22.0), "Esconder do jogo");
        ui.badge(r.right() - 16.0 - bw, r.y + 11.0, 21.0, "Não instalado", MUTED);
        ui.banner(rect(r.x + 16.0, r.y + 42.0, r.w - 32.0, bh), "Driver opcional", &note, ACCENT);
        return r.bottom() + 12.0;
    }
    // Só controles lidos pelo HID: o Xbox lido pelo XInput fica de fora.
    let pads: Vec<&Pad> = list.iter().filter(|p| !p.key.starts_with("xinput:")).collect();
    let lg = hidhide::ledger();
    let note = crate::i18n::tr("Enquanto a ponte estiver ligada, o jogo não vê os controles marcados. O Prisma continua lendo. Sem a ponte, eles voltam a aparecer.");
    let nh = crate::ui::gfx::measure(&note, 12.0, Weight::Regular, Some(at.w - 32.0)).1.ceil();
    let rows = pads.len().max(1) as f32;
    let r = rect(at.x, at.y, at.w, 102.0 + nh + rows * 46.0);
    if !lg.devs.is_empty() {
        ui.card_on(r);
    } else {
        ui.card(r);
    }
    let hbw = (measure_raw("HidHide", 11.5, Weight::Semibold) + 18.0).max(28.0);
    ui.title(rect(r.x + 16.0, r.y + 12.0, (r.w - 40.0 - hbw).max(60.0), 22.0), "Esconder do jogo");
    ui.badge_raw(r.right() - 16.0 - hbw, r.y + 11.0, 21.0, "HidHide", OK);
    ui.c.text_wrap(rect(r.x + 16.0, r.y + 40.0, r.w - 32.0, nh), &note, 12.0, TEXT2, Weight::Regular);
    let mut y = r.y + 48.0 + nh;
    if pads.is_empty() {
        let emp = rect(r.x + 14.0, y, r.w - 28.0, 38.0);
        ui.c.round(emp, 8.0, BG.lerp(CARD, 0.55));
        ui.c.round_line(emp, 8.0, LINE, 1.0);
        ui.c.text_fit(emp.inset_xy(10.0, 0.0), "Nenhum controle que dê para esconder", 12.0, MUTED, Align::Left, Weight::Regular);
        y += 46.0;
    }
    let show_w = 112.0_f32.min((r.w - 48.0) * 0.42);
    for p in pads {
        let hidden = !lg.devs.is_empty() && hidhide::hidden(&p.key);
        let row_r = rect(r.x + 14.0, y, r.w - 28.0, 38.0);
        let mut on = app.cfg.pad_hide.contains(&p.key);
        ui.c.round(row_r, 8.0, BG.lerp(CARD, 0.55));
        ui.c.round_line(row_r, 8.0, if hidden { OK.alpha(0.45) } else { LINE }, 1.0);
        let sw_w = if hidden { row_r.w - 20.0 - show_w - 8.0 } else { row_r.w - 20.0 };
        if ui.switch(&format!("pad-hh-{}", p.key), rect(row_r.x + 10.0, row_r.y + 4.0, sw_w.max(80.0), 30.0), &crate::i18n::tr(&p.name), &mut on) && !busy {
            app.cfg.pad_hide.retain(|k| *k != p.key);
            if on {
                app.cfg.pad_hide.push(p.key.clone());
            }
            app.cfg.save();
            let key = p.key.clone();
            // Ligar só esconde com a ponte ligada para este controle; desligar mostra na hora.
            hidhide::background(move || {
                let ok = if on { !hidhide::bridged(&key) || hidhide::set_hidden(&key, true) } else { hidhide::set_hidden(&key, false) };
                (!ok).then_some("O HidHide não aceitou a mudança")
            });
        }
        // Sempre à vista enquanto o controle estiver escondido.
        if hidden && ui.button_ex(&format!("pad-hh-show-{}", p.key), rect(row_r.right() - 8.0 - show_w, row_r.y + 5.0, show_w, 28.0), "Mostrar", false, !busy) {
            app.cfg.pad_hide.retain(|k| *k != p.key);
            app.cfg.save();
            let key = p.key.clone();
            hidhide::background(move || (!hidhide::set_hidden(&key, false)).then_some("O HidHide não aceitou a mudança"));
        }
        y += 46.0;
    }
    if ui.button_ex("pad-hh-undo", rect(r.x + 16.0, y + 6.0, r.w - 32.0, 34.0), "Desfazer tudo", false, !lg.clean() && !busy) {
        app.cfg.pad_hide.clear();
        app.cfg.save();
        hidhide::background(|| Some(if hidhide::limpar() { "As listas do HidHide voltaram a ser como antes" } else { "O HidHide não aceitou a mudança" }));
    }
    ui.tip(rect(r.x + 16.0, y + 6.0, r.w - 32.0, 34.0), "Tira das listas do HidHide só o que o Prisma acrescentou. O que já estava lá fica.");
    r.bottom() + 12.0
}

/// Cartão "Drivers": versão instalada e a mais nova no GitHub de cada driver, com instalar,
/// atualizar e remover. Tudo roda fora da janela, um de cada vez, pela fila do HidHide.
pub fn drivers(ui: &mut Ui, app: &mut App, at: Rect) -> f32 {
    let busy = hidhide::busy();
    let w = at.w - 32.0;
    let bw = 114.0_f32.min((w - 16.0) * 0.40);
    let kits: [(&'static Kit, &str); 2] = [
        (&nefarius::HIDHIDE, "Esconde o controle físico do jogo."),
        (&nefarius::VIGEMBUS, "Cria o controle de Xbox virtual da ponte."),
    ];
    let warn = nefarius::filter_missing();
    let warn_text = crate::i18n::tr("O HidHide está instalado, mas o filtro dele não está ativo no Windows, então esconder o controle não tem efeito. Reinstalar a versão mais nova costuma resolver; o Windows pode pedir para reiniciar.");
    // Cada driver: instalado, versão instalada, a do GitHub, atualização e o texto já medido.
    let rows: Vec<(bool, String, Option<Option<String>>, bool, String, f32)> = kits
        .iter()
        .map(|(k, what)| {
            let installed = k.installed();
            let mine = k.version().unwrap_or_default();
            let latest = nefarius::latest(k);
            let gh = match &latest {
                None => crate::i18n::tr("procurando…").into_owned(),
                Some(None) => crate::i18n::tr("não deu para ver").into_owned(),
                Some(Some(v)) => v.clone(),
            };
            let state = match (installed, mine.is_empty()) {
                (true, false) => crate::i18n::tr(&format!("Instalado: {mine}")).into_owned(),
                (true, true) => crate::i18n::tr("Instalado").into_owned(),
                (false, _) => crate::i18n::tr("Não instalado").into_owned(),
            };
            let update = matches!(&latest, Some(Some(v)) if !mine.is_empty() && nefarius::newer(v, &mine));
            let t = format!("{state}\n{}\n{}", crate::i18n::tr(&format!("No GitHub: {gh}")), crate::i18n::tr(what));
            let h = (30.0 + crate::ui::gfx::measure(&t, 12.0, Weight::Regular, Some((w - bw - 22.0).max(80.0))).1.ceil()).max(88.0);
            (installed, mine, latest, update, t, h)
        })
        .collect();

    let any_update = rows.iter().any(|r| r.3);
    let all_installed = rows.iter().all(|r| r.0);
    let (st_title, st_body, st_col) = if warn {
        ("Filtro do HidHide inativo", warn_text.as_ref(), WARN)
    } else if any_update {
        ("Atualização de driver disponível", "Há uma versão mais recente no GitHub oficial da Nefarius.", WARN)
    } else if all_installed {
        ("Drivers prontos", "HidHide e ViGEmBus instalados e atualizados.", OK)
    } else {
        ("Drivers oficiais da Nefarius", "Instalados apenas com sua permissão, direto do GitHub oficial.", ACCENT)
    };
    let status_bh = Ui::banner_h(w, st_title, st_body);
    let repair_h = if warn { 42.0 } else { 0.0 };
    let r = rect(at.x, at.y, at.w, 56.0 + status_bh + 10.0 + repair_h + rows.iter().map(|row| row.5 + 12.0).sum::<f32>());
    ui.card(r);
    ui.title(rect(r.x + 16.0, r.y + 12.0, w, 22.0), "Drivers");
    let mut y = r.y + 42.0;
    ui.banner(rect(r.x + 16.0, y, w, status_bh), st_title, st_body, st_col);
    y += status_bh + 10.0;
    if warn {
        if ui.button_tone("drv-fix-hidhide", rect(r.x + 16.0, y, w, 34.0), "Reparar o HidHide", WARN, !busy) {
            ui.ask("drv-fix-hidhide", "Reparar o HidHide?", "O Prisma baixa a versão mais nova do instalador oficial e abre o instalador, que tira a versão atual e instala de novo. O Windows pede permissão de administrador e pode pedir para reiniciar; depois do reinício, abra o instalador de novo se ele pedir.");
        }
        if ui.answered("drv-fix-hidhide") {
            run_install(&nefarius::HIDHIDE);
        }
        y += 42.0;
    }

    for ((k, _), (installed, _mine, _latest, update, t, h)) in kits.iter().zip(rows) {
        let k: &'static Kit = k;
        let sub_r = rect(r.x + 14.0, y, r.w - 28.0, h + 4.0);
        ui.c.round(sub_r, 9.0, BG.lerp(CARD, 0.55));
        ui.c.round_line(sub_r, 9.0, if update { WARN.alpha(0.45) } else { LINE }, 1.0);
        let text_w = (sub_r.w - bw - 26.0).max(80.0);
        let (st_lbl, st_col) = if !installed {
            ("Não instalado", MUTED)
        } else if update {
            ("Atualizar", WARN)
        } else {
            ("Instalado", OK)
        };
        let nw = measure_raw(k.name, 13.5, Weight::Semibold);
        ui.c.text_raw(rect(sub_r.x + 10.0, sub_r.y + 7.0, nw + 6.0, 20.0), k.name, 13.5, TEXT, Align::Left, Weight::Semibold);
        let sbw = (measure(st_lbl, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
        if sub_r.x + 10.0 + nw + 8.0 + sbw <= sub_r.x + 10.0 + text_w {
            ui.badge(sub_r.x + 10.0 + nw + 8.0, sub_r.y + 7.0, 19.0, st_lbl, st_col);
        }
        ui.c.text_wrap(rect(sub_r.x + 10.0, sub_r.y + 30.0, text_w, h - 24.0), &t, 12.0, TEXT2, Weight::Regular);
        let bx = sub_r.right() - 10.0 - bw;
        let id = k.name.to_ascii_lowercase();
        let action = if !installed { Some("Instalar") } else if update { Some("Atualizar") } else { None };
        if let Some(a) = action {
            if ui.button_tone(&format!("drv-inst-{id}"), rect(bx, sub_r.y + 8.0, bw, 32.0), a, if update { WARN } else { ACCENT }, !busy) {
                let body = if k.name == nefarius::HIDHIDE.name {
                    "O Prisma baixa o instalador oficial do GitHub da Nefarius, confere a assinatura e abre o instalador. O Windows pede permissão de administrador e pode pedir para reiniciar. Se foi o Prisma que instalou o HidHide, ele sai junto na desinstalação do Prisma."
                } else {
                    "O Prisma baixa o instalador oficial do GitHub da Nefarius, confere a assinatura e abre o instalador. O Windows pede permissão de administrador e pode pedir para reiniciar."
                };
                let title = if installed { format!("Atualizar o {}?", k.name) } else { format!("Instalar o {}?", k.name) };
                ui.ask(&format!("drv-inst-{id}"), &title, body);
            }
        }
        if ui.answered(&format!("drv-inst-{id}")) {
            run_install(k);
        }
        let rm_y = if action.is_some() { sub_r.y + 46.0 } else { sub_r.y + (sub_r.h - 32.0) / 2.0 };
        if installed && ui.button_tone(&format!("drv-rm-{id}"), rect(bx, rm_y, bw, 32.0), "Desinstalar", REC, !busy) {
            ui.ask(&format!("drv-rm-{id}"), &format!("Desinstalar o {}?", k.name), "O Prisma abre o desinstalador oficial do driver. O Windows pede permissão de administrador e pode pedir para reiniciar. Sem o HidHide, o jogo volta a ver os controles físicos; sem o ViGEmBus, a ponte e os controles de quem assiste param de funcionar.");
        }
        if ui.answered(&format!("drv-rm-{id}")) {
            let hh = k.name == nefarius::HIDHIDE.name;
            if hh {
                app.cfg.pad_hide.clear();
                app.cfg.save();
            }
            hidhide::background(move || {
                let r = if hh { hidhide::remove() } else { k.uninstall() };
                nefarius::forget();
                Some(match r {
                    Ok(false) => "Driver removido",
                    Ok(true) => "Driver removido. O Windows pede para reiniciar o PC para terminar.",
                    Err(e) => e,
                })
            });
        }
        y += h + 12.0;
    }
    r.bottom() + 12.0
}

fn run_install(k: &'static Kit) {
    let hh = k.name == nefarius::HIDHIDE.name;
    hidhide::background(move || {
        let r = if hh { hidhide::install() } else { k.install() };
        nefarius::forget();
        Some(match r {
            Ok(false) => "Driver instalado",
            Ok(true) => "Driver instalado. O Windows pede para reiniciar o PC para terminar.",
            Err(e) => e,
        })
    });
}

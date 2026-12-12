//! Aba "App do Drive" da página Backup: monitor somente-leitura de `Computadores -> Meu computador`
//! do Google Drive para computador (`backup::drivefs`), cruzado com o disco local.

use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Arc;

use super::backup::{skipped_text, skipped_tip};
use super::*;
use crate::backup::drivefs::{self, DfsFolder, DfsReport, DfsStatus};
use crate::i18n::tr;
use crate::paste::size_text;

const ROW: f32 = 34.0;
const ROW_SUB: f32 = 52.0;
const FOLD_H: f32 = 66.0;

const FILTERS: [&str; 4] = ["Todos", "Na nuvem", "Pendente / Só no PC", "Só na nuvem"];

#[derive(Default)]
pub struct State {
    report: Option<Arc<DfsReport>>,
    gen: u64,
    rx: Option<Receiver<DfsReport>>,
    sel: i64,
    filter: usize,
    view: usize,
    search: String,
    test: bool,
    cache_key: (u64, i64, usize, usize, String),
    idx: Vec<usize>,
}

impl State {
    pub fn refresh(&mut self) {
        if self.test || self.rx.is_some() {
            return;
        }
        let (tx, rx) = channel();
        std::thread::Builder::new()
            .name("backup-drivefs".into())
            .spawn(move || {
                let _ = tx.send(drivefs::scan_default());
            })
            .ok();
        self.rx = Some(rx);
    }

    fn poll(&mut self) -> bool {
        let Some(rx) = &self.rx else { return false };
        match rx.try_recv() {
            Ok(rep) => {
                if !rep.folders.iter().any(|f| f.id == self.sel) {
                    self.sel = rep.folders.first().map_or(0, |f| f.id);
                }
                self.report = Some(Arc::new(rep));
                self.gen = self.gen.wrapping_add(1).max(1);
                self.rx = None;
                true
            }
            Err(TryRecvError::Disconnected) => {
                self.rx = None;
                true
            }
            Err(TryRecvError::Empty) => false,
        }
    }
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    let d = &mut app.bk.dfs;
    if d.poll() {
        ui.s.needs_redraw = true;
    }
    if !d.test && d.report.is_none() && d.rx.is_none() {
        d.refresh();
    }

    let Some(rep) = d.report.clone() else {
        ui.card(a);
        ui.title(rect(a.x + 20.0, a.y + 18.0, a.w - 40.0, 22.0), "Google Drive para computador");
        ui.c.text_wrap(rect(a.x + 20.0, a.y + 48.0, a.w - 40.0, 40.0), "Lendo os dados do Google Drive para computador…", 14.0, MUTED, Weight::Regular);
        return;
    };

    if !rep.found || rep.folders.is_empty() || rep.error.is_some() {
        ui.card(a);
        let x = a.x + 20.0;
        let w = a.w - 40.0;
        ui.title(rect(x, a.y + 18.0, w, 22.0), "Google Drive para computador");
        let (msg, color) = if let Some(err) = &rep.error {
            (err.as_str(), WARN)
        } else if !rep.found {
            ("Google Drive para computador não encontrado neste PC (%LocalAppData%\\Google\\DriveFS).", MUTED)
        } else {
            ("Nenhuma pasta de Computadores -> Meu computador configurada no app do Google Drive.", MUTED)
        };
        let bh = Ui::banner_h(w.min(640.0), "", msg);
        ui.banner(rect(x, a.y + 50.0, w.min(640.0), bh), "", msg, if color == WARN { WARN } else { ACCENT });
        let busy = d.rx.is_some();
        if ui.button_ex("bk-dfs-reload0", rect(x, a.y + 62.0 + bh, 152.0, 36.0), if busy { "Atualizando…" } else { "Atualizar" }, false, !busy) {
            d.refresh();
            ui.s.needs_redraw = true;
        }
        return;
    }

    if !rep.folders.iter().any(|f| f.id == d.sel) {
        d.sel = rep.folders.first().map_or(0, |f| f.id);
    }

    let lw = (a.w * 0.27).clamp(236.0, 274.0);
    folder_list(ui, d, &rep.folders, rect(a.x, a.y, lw, a.h));
    let r = rect(a.x + lw + 12.0, a.y, a.w - lw - 12.0, a.h);
    ui.card(r);
    if let Some(f) = rep.folders.iter().find(|f| f.id == d.sel) {
        detail(ui, d, f, r);
    }
}

fn folder_list(ui: &mut Ui, d: &mut State, folders: &[DfsFolder], l: Rect) {
    ui.card(l);
    ui.c.text_fit(rect(l.x + 14.0, l.y + 10.0, l.w - 28.0, 20.0), "Google Drive para computador", 12.0, MUTED, Align::Left, Weight::Semibold);

    let list = rect(l.x + 8.0, l.y + 34.0, l.w - 16.0, (l.h - 34.0 - 58.0).max(40.0));
    ui.begin_scroll("bk-dfs-folders", list, folders.len() as f32 * FOLD_H);
    for (i, f) in folders.iter().enumerate() {
        let r = rect(list.x, list.y + i as f32 * FOLD_H, list.w, FOLD_H - 4.0);
        let sel = d.sel == f.id;
        if sel {
            ui.c.round(r, 8.0, CARD2);
            ui.c.round_line(r, 8.0, ACCENT.alpha(0.38), 1.0);
            ui.c.round(rect(r.x + 2.0, r.y + 10.0, 3.0, r.h - 20.0), 1.5, ACCENT);
        } else if ui.is_hover(r) {
            ui.c.round(r, 8.0, CARD2);
            ui.c.round_line(r, 8.0, BORDER2.alpha(0.65), 1.0);
        }
        if ui.hit(&format!("bk-dfsf{}", f.id), r) {
            d.sel = f.id;
            d.search.clear();
            ui.reset_scroll("bk-dfs-subs");
            ui.reset_scroll("bk-dfs-items");
        }
        ui.c.text_fit_raw(rect(r.x + 12.0, r.y + 6.0, r.w - 24.0, 20.0), &f.name, 13.5, TEXT, Align::Left, if sel { Weight::Semibold } else { Weight::Regular });
        let pct = fmt_pct(f.pct());
        let (note, color) = if f.absent {
            (tr("Pasta ou disco ausente").into_owned(), WARN)
        } else if f.pending_files > 0 {
            (format!("{pct} · {}", tr(&format!("Pendentes: {}", f.pending_files))), ACCENT)
        } else {
            (format!("{pct} · {}", tr("Na nuvem")), OK)
        };
        ui.c.text_fit_raw(rect(r.x + 12.0, r.y + 27.0, r.w - 24.0, 17.0), &note, 11.5, color, Align::Left, Weight::Regular);
        let frac = if f.absent { 0.0 } else { (f.pct() / 100.0).clamp(0.0, 1.0) };
        let bar_col = if f.absent { WARN } else if f.pending_files == 0 && frac >= 0.999 { OK } else { ACCENT };
        ui.progress_bar(rect(r.x + 12.0, r.y + 49.0, r.w - 24.0, 5.0), frac, bar_col);
        ui.tip(r, &f.root.display().to_string());
    }
    ui.end_scroll();

    ui.c.line(l.x + 12.0, l.bottom() - 52.0, l.right() - 12.0, l.bottom() - 52.0, LINE, 1.0);
    let busy = d.rx.is_some();
    if ui.button_ex("bk-dfs-reload", rect(l.x + 12.0, l.bottom() - 44.0, l.w - 24.0, 34.0), if busy { "Atualizando…" } else { "Atualizar" }, false, !busy) {
        d.refresh();
        ui.s.needs_redraw = true;
    }
}

fn detail(ui: &mut Ui, d: &mut State, f: &DfsFolder, r: Rect) {
    let x = r.x + 18.0;
    let w = r.w - 36.0;

    let (badge_txt, badge_col) = if f.absent {
        (tr("Pasta ou disco ausente").into_owned(), WARN)
    } else {
        let col = if f.pending_files == 0 && f.pct() >= 99.9 { OK } else { ACCENT };
        (tr(&format!("{} na nuvem", fmt_pct(f.pct()))).into_owned(), col)
    };
    let bw = (measure_raw(&badge_txt, 11.5, Weight::Semibold) + 18.0).max(28.0);
    let path_r = rect(x, r.y + 14.0, (w - bw - 12.0).max(100.0), 22.0);
    let path_s = f.root.display().to_string();
    ui.c.text_raw(path_r, &path_s, 12.5, TEXT2, Align::Left, Weight::Regular);
    ui.tip(path_r, &path_s);
    ui.badge_raw(x + w - bw, r.y + 14.0, 22.0, &badge_txt, badge_col);

    let summary = if f.absent {
        tr(&format!("{} arquivos só na nuvem ({})", f.cloud_only_files, size_text(f.cloud_only_bytes))).into_owned()
    } else {
        tr(&format!(
            "{} de {} arquivos · {} de {}",
            f.synced_files,
            f.total_local_files(),
            size_text(f.synced_bytes),
            size_text(f.total_local_bytes())
        ))
        .into_owned()
    };
    ui.c.text_fit_raw(rect(x, r.y + 40.0, w, 18.0), &summary, 12.5, TEXT2, Align::Left, Weight::Regular);

    let frac = if f.absent { 0.0 } else { (f.pct() / 100.0).clamp(0.0, 1.0) };
    ui.progress_bar(rect(x, r.y + 62.0, w, 8.0), frac, badge_col);

    let mut top = r.y + 78.0;
    if !f.absent && f.skipped.total() > 0 {
        let sr = rect(x, top, w, 19.0);
        ui.c.text_raw(sr, &skipped_text(f.skipped), 12.0, MUTED, Align::Left, Weight::Regular);
        ui.tip(sr, &skipped_tip(f.skipped));
        top += 24.0;
    }

    // 4 pílulas de filtro (`ui.pill_chip_raw`), com tamanho em bytes quando couber e sempre na dica.
    let total_files = f.total_local_files() + f.cloud_only_files;
    let total_bytes = f.total_local_bytes() + f.cloud_only_bytes;
    let stats = [
        (total_files, total_bytes, ACCENT),
        (f.synced_files, f.synced_bytes, OK),
        (f.pending_files, f.pending_bytes, ACCENT),
        (f.cloud_only_files, f.cloud_only_bytes, VIOLET),
    ];
    let wide_labels: Vec<String> = FILTERS
        .iter()
        .zip(stats)
        .map(|(lbl, (cnt, sz, _))| format!("{} ({cnt} · {})", tr(lbl), size_text(sz)))
        .collect();
    let wide_total: f32 = wide_labels.iter().map(|l| Ui::pill_chip_raw_w(l) + 6.0).sum::<f32>() - 6.0;
    let show_bytes = wide_total <= w;

    let mut cx = x;
    let mut cy = top;
    for (i, ((lbl, (cnt, _, col)), wide_lbl)) in FILTERS.iter().zip(stats).zip(&wide_labels).enumerate() {
        let text = if show_bytes {
            wide_lbl.clone()
        } else {
            format!("{} ({cnt})", tr(lbl))
        };
        let cw = Ui::pill_chip_raw_w(&text);
        if cx > x && cx + cw > x + w {
            cx = x;
            cy += 34.0;
        }
        let cr = rect(cx, cy, cw.min(w), 28.0);
        if ui.pill_chip_raw(&format!("bk-dfsc{i}"), cr, &text, d.filter == i, col) {
            d.filter = i;
            ui.reset_scroll("bk-dfs-subs");
            ui.reset_scroll("bk-dfs-items");
        }
        ui.tip(cr, wide_lbl);
        cx += cw + 6.0;
    }
    top = cy + 38.0;

    // Alternância Subpastas <-> Arquivos + busca.
    let seg_w = Ui::segment_width(&["Subpastas", "Arquivos"]);
    ui.segment("bk-dfs-view", x + 3.0, top + 2.0, 32.0, &["Subpastas", "Arquivos"], &mut d.view);
    ui.search(
        "bk-dfs-search",
        rect(x + seg_w + 16.0, top, (w - seg_w - 16.0).max(120.0), 34.0),
        &mut d.search,
        "Procurar arquivo ou subpasta…",
    );

    let list = rect(r.x + 10.0, top + 44.0, r.w - 20.0, (r.bottom() - top - 52.0).max(40.0));
    let root_label = tr("(Arquivos na raiz)");
    if d.cache_key.0 != d.gen || d.cache_key.1 != d.sel || d.cache_key.2 != d.filter || d.cache_key.3 != d.view || d.cache_key.4 != d.search {
        let q = d.search.to_lowercase();
        d.idx.clear();
        if d.view == 0 {
            for (i, s) in f.subfolders.iter().enumerate() {
                let ok_f = match d.filter {
                    1 => s.synced_files > 0,
                    2 => s.pending_files > 0,
                    3 => s.cloud_only_files > 0,
                    _ => true,
                };
                if !ok_f {
                    continue;
                }
                if !q.is_empty() {
                    let name = if s.name.is_empty() { root_label.as_ref() } else { s.name.as_str() };
                    if !name.to_lowercase().contains(&q) {
                        continue;
                    }
                }
                d.idx.push(i);
            }
        } else {
            for (i, it) in f.items.iter().enumerate() {
                let ok_f = match d.filter {
                    1 => it.status == DfsStatus::Synced,
                    2 => it.status == DfsStatus::Pending,
                    3 => it.status == DfsStatus::CloudOnly,
                    _ => true,
                };
                if ok_f && (q.is_empty() || it.rel.to_lowercase().contains(&q)) {
                    d.idx.push(i);
                }
            }
        }
        d.cache_key = (d.gen, d.sel, d.filter, d.view, d.search.clone());
    }

    if d.view == 0 {
        if d.idx.is_empty() {
            ui.c.text_wrap(rect(x, list.y + 8.0, w, 40.0), "Nenhuma subpasta neste filtro.", 13.5, MUTED, Weight::Regular);
            return;
        }
        ui.begin_rows("bk-dfs-subs", list, d.idx.len() as f32 * ROW_SUB);
        let first = (ui.scroll_y() / ROW_SUB).max(0.0) as usize;
        let shown = (list.h / ROW_SUB) as usize + 2;
        let mut clicked_sub: Option<String> = None;
        for (n, &idx) in d.idx.iter().enumerate().skip(first).take(shown) {
            let s = &f.subfolders[idx];
            let row = rect(list.x, list.y + n as f32 * ROW_SUB, list.w, ROW_SUB - 4.0);
            let hov = ui.is_hover(row);
            ui.c.round(row, 8.0, if hov { CARD2 } else { BG.alpha(0.45) });
            ui.c.round_line(row, 8.0, if hov { BORDER2 } else { BORDER.alpha(0.55) }, 1.0);

            let title = if s.name.is_empty() { root_label.as_ref() } else { s.name.as_str() };
            let meter_w = 186.0;
            let name_w = (row.w - meter_w - 32.0).max(80.0);
            ui.c.text_fit_raw(rect(row.x + 12.0, row.y + 6.0, name_w, 19.0), title, 13.0, TEXT, Align::Left, Weight::Semibold);
            let files_txt = tr(&format!("{} de {} arquivos", s.synced_files, s.total_local_files())).into_owned();
            let pend_txt = if s.pending_files == 1 {
                tr("1 pendente").into_owned()
            } else {
                tr(&format!("{} pendentes", s.pending_files)).into_owned()
            };
            let cloud_txt = if s.cloud_only_files == 1 {
                tr("1 só na nuvem").into_owned()
            } else {
                tr(&format!("{} só na nuvem", s.cloud_only_files)).into_owned()
            };
            let sub_info = format!("{files_txt} · {pend_txt} · {cloud_txt}");
            ui.c.text_raw(rect(row.x + 12.0, row.y + 26.0, name_w, 16.0), &sub_info, 11.5, MUTED, Align::Left, Weight::Regular);

            let mx = row.right() - meter_w - 12.0;
            ui.c.text_fit_raw(rect(mx, row.y + 6.0, 108.0, 18.0), &size_text(s.total_local_bytes()), 11.5, TEXT2, Align::Left, Weight::Regular);
            let p = s.pct();
            ui.c.text_fit_raw(rect(mx + 110.0, row.y + 6.0, meter_w - 110.0, 18.0), &fmt_pct(p), 12.0, if s.pending_files == 0 { OK } else { TEXT }, Align::Right, Weight::Semibold);
            ui.progress_bar(rect(mx, row.y + 31.0, meter_w, 5.0), (p / 100.0).clamp(0.0, 1.0), if s.pending_files == 0 { OK } else { ACCENT });

            if ui.hit(&format!("bk-dfs-sub{n}"), row) {
                clicked_sub = Some(if s.name.is_empty() { String::new() } else { format!("{}\\", s.name) });
            }
            ui.tip(row, title);
        }
        ui.end_scroll();
        if let Some(next_q) = clicked_sub {
            d.view = 1;
            d.search = next_q;
            ui.reset_scroll("bk-dfs-items");
            ui.s.needs_redraw = true;
        }
    } else {
        if d.idx.is_empty() {
            ui.c.text_wrap(rect(x, list.y + 8.0, w, 40.0), "Nenhum arquivo aqui.", 13.5, MUTED, Weight::Regular);
            return;
        }
        ui.begin_rows("bk-dfs-items", list, d.idx.len() as f32 * ROW);
        let first = (ui.scroll_y() / ROW).max(0.0) as usize;
        let shown = (list.h / ROW) as usize + 2;
        for (n, &idx) in d.idx.iter().enumerate().skip(first).take(shown) {
            let it = &f.items[idx];
            let row = rect(list.x, list.y + n as f32 * ROW, list.w, ROW - 2.0);
            if ui.is_hover(row) {
                ui.c.round(row, 7.0, CARD2);
                ui.c.round_line(row, 7.0, BORDER2.alpha(0.55), 1.0);
            }
            let (label, color) = match it.status {
                DfsStatus::Synced => ("Na nuvem", OK),
                DfsStatus::Pending => ("Pendente", ACCENT),
                DfsStatus::CloudOnly => ("Só na nuvem", WARN),
            };
            let pw = (measure(label, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
            let name_w = (row.w - 10.0 - 86.0 - pw - 22.0).max(80.0);
            ui.c.text_raw(rect(row.x + 10.0, row.y, name_w, row.h), &it.rel, 13.0, TEXT, Align::Left, Weight::Regular);
            ui.c.text_raw(rect(row.x + 10.0 + name_w, row.y, 86.0, row.h), &size_text(it.size), 12.0, TEXT2, Align::Right, Weight::Regular);
            ui.badge(row.right() - pw - 8.0, row.y + (row.h - 20.0) / 2.0, 20.0, label, color);
            ui.tip(row, &it.rel);
        }
        ui.end_scroll();
    }
}

#[cfg(debug_assertions)]
pub fn test_fill(d: &mut State, page: &str) {
    use std::path::PathBuf;
    use crate::backup::Skipped;
    use crate::backup::drivefs::DfsSubfolder;

    d.test = true;
    d.rx = None;
    d.filter = 0;
    d.search.clear();
    d.view = if page == "backup-drivefs-files" { 1 } else { 0 };
    if page == "backup-drivefs-empty" {
        d.report = Some(Arc::new(DfsReport { found: false, folders: Vec::new(), error: None }));
        d.gen = d.gen.wrapping_add(1).max(1);
        return;
    }

    let items1 = vec![
        drivefs::DfsItem { rel: "Contratos\\2026\\contrato de aluguel assinado pelas duas partes, versão final.pdf".into(), size: 2_400_000, status: DfsStatus::Synced },
        drivefs::DfsItem { rel: "Videos\\gravação completa da apresentação com nome bem longo para testar corte.mkv".into(), size: 1_800_000_000, status: DfsStatus::Pending },
        drivefs::DfsItem { rel: "Videos\\antigo.mp4".into(), size: 420_000_000, status: DfsStatus::CloudOnly },
        drivefs::DfsItem { rel: "Notas\\rascunho.docx".into(), size: 48_000, status: DfsStatus::Pending },
        drivefs::DfsItem { rel: "leia-me.txt".into(), size: 1_200, status: DfsStatus::Synced },
    ];
    let subs1 = vec![
        DfsSubfolder { name: "Videos".into(), synced_files: 12, pending_files: 3, cloud_only_files: 1, synced_bytes: 3_100_000_000, pending_bytes: 1_800_000_000, cloud_only_bytes: 420_000_000 },
        DfsSubfolder { name: "Notas com um nome comprido para ver onde termina o texto da subpasta".into(), synced_files: 40, pending_files: 1, cloud_only_files: 0, synced_bytes: 8_400_000, pending_bytes: 48_000, cloud_only_bytes: 0 },
        DfsSubfolder { name: "Contratos".into(), synced_files: 120, pending_files: 0, cloud_only_files: 0, synced_bytes: 94_000_000, pending_bytes: 0, cloud_only_bytes: 0 },
        DfsSubfolder { name: String::new(), synced_files: 4, pending_files: 0, cloud_only_files: 0, synced_bytes: 24_000, pending_bytes: 0, cloud_only_bytes: 0 },
    ];
    let f1 = DfsFolder {
        id: 1,
        name: "Documentos".into(),
        root: PathBuf::from(r"C:\Users\a\Documents"),
        absent: false,
        synced_files: 176,
        pending_files: 4,
        cloud_only_files: 1,
        synced_bytes: 3_202_424_000,
        pending_bytes: 1_800_048_000,
        cloud_only_bytes: 420_000_000,
        skipped: Skipped { links: 1, online: 2, excluded: 14, inaccessible: 0 },
        subfolders: subs1,
        items: items1,
    };
    let f2 = DfsFolder {
        id: 2,
        name: "Fotos da viagem com nome bem comprido".into(),
        root: PathBuf::from(r"D:\Fotos\Viagem 2026"),
        absent: false,
        synced_files: 840,
        pending_files: 0,
        cloud_only_files: 0,
        synced_bytes: 4_120_000_000,
        pending_bytes: 0,
        cloud_only_bytes: 0,
        skipped: Skipped::default(),
        subfolders: vec![],
        items: vec![],
    };
    let f3 = DfsFolder {
        id: 3,
        name: "Projetos".into(),
        root: PathBuf::from(r"E:\Projetos"),
        absent: true,
        synced_files: 0,
        pending_files: 0,
        cloud_only_files: 58,
        synced_bytes: 0,
        pending_bytes: 0,
        cloud_only_bytes: 210_000_000,
        skipped: Skipped::default(),
        subfolders: vec![],
        items: vec![],
    };
    d.report = Some(Arc::new(DfsReport { found: true, folders: vec![f1, f2, f3], error: None }));
    d.gen = d.gen.wrapping_add(1).max(1);
    d.sel = 1;
}

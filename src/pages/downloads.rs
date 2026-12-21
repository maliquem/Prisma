//! Página Downloads: motor multi-conexão/multi-mirror, HLS/yt-dlp, ponte para extensão
//! e benchmark comparativo 1× vs N× conexões.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use super::*;
use crate::downloads::{
    self,
    http_engine::BenchResult,
    media::{find_tool, tools_dir},
    BenchSnapshot, FileCategory, Job, JobKind, JobState, PostQueueAction, ToolInstallSnapshot,
    VideoQuality,
};
use crate::paste::size_text;

const CONNS: [u32; 5] = [1, 4, 8, 12, 16];
const LIMITS_MB: [u32; 5] = [0, 5, 10, 25, 50];
const CONCURRENCY: [u32; 5] = [1, 2, 4, 8, 0];
const FILTERS: [&str; 3] = ["Todos", "Ativos", "Concluídos"];
const ROW_H: f32 = 82.0;

#[derive(Default)]
pub struct Data {
    pub url: String,
    pub mirrors: String,
    pub filter: usize,
    pub cat_filter: Option<FileCategory>,
    pub rev: u64,
    read_at: Option<Instant>,
    pub snap: Vec<Job>,
    pub bench: BenchSnapshot,
    pub tool_install: ToolInstallSnapshot,
    pub default_dir: PathBuf,
    pub conns: u32,
    pub limit_mb: u32,
    pub max_concurrent: u32,
    pub post_action: PostQueueAction,
    pub speed_hist: Vec<f32>,
    pub quality: VideoQuality,
    pub convert_ts_mp4: bool,
    pub bridge_on: bool,
    pub notice: Option<(bool, String)>,
    pub test: bool,
    pub test_notif: bool,
}

impl Data {
    fn refresh(&mut self, force: bool) {
        if self.test {
            return;
        }
        let rev = downloads::revision();
        if !force && self.rev == rev && self.read_at.is_some_and(|t| t.elapsed() < Duration::from_millis(250)) {
            return;
        }
        let mgr = downloads::manager();
        self.rev = rev;
        self.read_at = Some(Instant::now());
        self.snap = mgr.snapshot();
        self.bench = mgr.bench_snapshot();
        self.tool_install = mgr.tool_install_snapshot();
        self.default_dir = mgr.default_dir();
        self.conns = mgr.default_conns();
        self.limit_mb = mgr.limit_mb_s();
        self.max_concurrent = mgr.max_concurrent();
        self.post_action = mgr.post_queue_action();
        self.speed_hist = mgr.speed_history();
        self.quality = mgr.video_quality();
        self.convert_ts_mp4 = mgr.convert_ts_to_mp4();
        self.bridge_on = mgr.bridge_running();
    }
}

pub fn enter(app: &mut App) {
    let mgr = downloads::manager();
    downloads::set_wake(app.hub, crate::app::WM_DOWNLOADS_WAKE);
    if app.on(Page::Downloads) && !mgr.bridge_running() {
        let _ = mgr.start_bridge();
    }
    app.dl.refresh(true);
}

pub fn tick(app: &mut App) {
    if !app.on(Page::Downloads) {
        let mgr = downloads::manager();
        if mgr.bridge_running() {
            mgr.stop_bridge();
        }
        return;
    }
    let mgr = downloads::manager();
    if !mgr.bridge_running() && !app.dl.test {
        let _ = mgr.start_bridge();
    }
}

pub fn folder_picked(app: &mut App, path: PathBuf) {
    downloads::manager().set_default_dir(path);
    app.dl.refresh(true);
    app.invalidate();
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    #[cfg(debug_assertions)]
    if app.dl.test_notif {
        draw_notif_showcase(ui, a);
        return;
    }
    app.dl.refresh(false);
    let x = a.x + 28.0;
    let w = (a.w - 56.0).max(200.0);

    header_room(
        ui,
        a,
        "Downloads",
        "Motor multi-conexão/multi-mirror, vídeos HLS/yt-dlp e captura pelo navegador.",
        290.0,
    );

    // Botões do topo à direita: Testar velocidade (1× vs N×) e Limpar concluídos.
    let bench_busy = app.dl.bench.running;
    let bench_lbl = if bench_busy { "Medindo…" } else { "Testar velocidade" };
    let clr_w = 136.0;
    let bnc_w = 140.0;
    let top_y = 28.0;
    let has_done = app.dl.snap.iter().any(|j| j.state == JobState::Done);
    if ui.button_ex("dl-clear", rect(x + w - clr_w, top_y, clr_w, 34.0), "Limpar concluídos", false, has_done && !app.dl.test) {
        downloads::manager().clear_finished();
        app.dl.refresh(true);
    }
    let bench_url_src = effective_bench_url(&app.dl.url);
    if ui.button_ex("dl-bench", rect(x + w - clr_w - bnc_w - 8.0, top_y, bnc_w, 34.0), bench_lbl, false, !bench_busy && !app.dl.test) {
        downloads::manager().start_bench(bench_url_src, app.dl.conns.max(4));
        app.dl.refresh(true);
    }

    let mut y = 88.0;

    // Cartão 1: Entrada de URL, mirrors, conexões, limite e pasta.
    let add_h = 132.0;
    ui.card(rect(x, y, w, add_h));
    let ix = x + 14.0;
    let iw = (w - 28.0).max(160.0);
    let mut r1_y = y + 12.0;

    let paste_w = 78.0;
    let go_w = 104.0;
    let url_w = (iw - paste_w - go_w - 16.0).max(120.0);
    ui.search("dl-url", rect(ix, r1_y, url_w, 34.0), &mut app.dl.url, "URL, lote [01-12], magnet:? ou caminho .torrent…");
    if ui.button("dl-paste", rect(ix + url_w + 8.0, r1_y, paste_w, 34.0), "Colar", false) {
        if let Some(txt) = crate::capture::clipboard_text(app.hub) {
            app.dl.url = txt.trim().to_string();
        }
    }
    let can_go = downloads::has_enqueueable_input(&app.dl.url);
    if ui.button_prism("dl-go", rect(ix + url_w + paste_w + 16.0, r1_y, go_w, 34.0), "Baixar", can_go && !app.dl.test) {
        let mirrors: Vec<String> = app
            .dl
            .mirrors
            .split(|c: char| c.is_whitespace() || c == ',' || c == '|')
            .map(str::trim)
            .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
            .map(str::to_string)
            .collect();
        match downloads::manager().enqueue_batch(&app.dl.url, mirrors, None) {
            Ok(ids) => {
                app.dl.url.clear();
                app.dl.mirrors.clear();
                app.dl.notice = if ids.len() > 1 {
                    Some((true, format!("{} downloads adicionados à fila.", ids.len())))
                } else {
                    None
                };
                app.dl.refresh(true);
            }
            Err(e) => app.dl.notice = Some((false, e)),
        }
    }

    r1_y += 42.0;
    let conn_w = 108.0;
    let lim_w = 106.0;
    let qual_w = 118.0;
    let conc_w = 108.0;
    let mir_w = (iw - conn_w - lim_w - qual_w - conc_w - 32.0).max(90.0);
    ui.search("dl-mirrors", rect(ix, r1_y, mir_w, 32.0), &mut app.dl.mirrors, "Mirrors extras (opcional)");

    let conn_opts: Vec<String> = CONNS.iter().map(|c| crate::i18n::tr(&format!("{c} conexões")).into_owned()).collect();
    let mut conn_sel = CONNS.iter().position(|&c| c == app.dl.conns).unwrap_or(2);
    if ui.select("dl-conns", rect(ix + mir_w + 8.0, r1_y, conn_w, 32.0), &conn_opts, &mut conn_sel) && !app.dl.test {
        downloads::manager().set_default_conns(CONNS[conn_sel]);
        app.dl.refresh(true);
    }

    let lim_opts: Vec<String> = LIMITS_MB
        .iter()
        .map(|&m| {
            if m == 0 {
                crate::i18n::tr("Sem limite").into_owned()
            } else {
                format!("{m} MB/s")
            }
        })
        .collect();
    let mut lim_sel = LIMITS_MB.iter().position(|&m| m == app.dl.limit_mb).unwrap_or(0);
    if ui.select("dl-limit", rect(ix + mir_w + conn_w + 16.0, r1_y, lim_w, 32.0), &lim_opts, &mut lim_sel) && !app.dl.test {
        downloads::manager().set_limit_mb_s(LIMITS_MB[lim_sel]);
        app.dl.refresh(true);
    }

    let qual_opts: Vec<String> = VideoQuality::ALL.iter().map(|q| crate::i18n::tr(q.label()).into_owned()).collect();
    let mut qual_sel = VideoQuality::ALL.iter().position(|&q| q == app.dl.quality).unwrap_or(0);
    if ui.select("dl-quality", rect(ix + mir_w + conn_w + lim_w + 24.0, r1_y, qual_w, 32.0), &qual_opts, &mut qual_sel) && !app.dl.test {
        downloads::manager().set_video_quality(VideoQuality::ALL[qual_sel]);
        app.dl.refresh(true);
    }

    let conc_opts: Vec<String> = CONCURRENCY
        .iter()
        .map(|&n| {
            if n == 0 {
                crate::i18n::tr("Ilimitado").into_owned()
            } else {
                crate::i18n::tr(&format!("Fila: {n}")).into_owned()
            }
        })
        .collect();
    let mut conc_sel = CONCURRENCY.iter().position(|&n| n == app.dl.max_concurrent).unwrap_or(2);
    if ui.select("dl-conc", rect(ix + mir_w + conn_w + lim_w + qual_w + 32.0, r1_y, conc_w, 32.0), &conc_opts, &mut conc_sel) && !app.dl.test {
        downloads::manager().set_max_concurrent(CONCURRENCY[conc_sel]);
        app.dl.refresh(true);
    }

    r1_y += 40.0;
    let pick_w = 118.0;
    let post_w = 166.0;
    let dir_txt = crate::i18n::tr(&format!("Salvar em: {}", app.dl.default_dir.display())).into_owned();
    ui.c.text_fit_raw(rect(ix, r1_y, (iw - pick_w - post_w - 18.0).max(80.0), 28.0), &dir_txt, 12.5, TEXT2, Align::Left, Weight::Regular);
    let post_opts: Vec<String> = PostQueueAction::ALL
        .iter()
        .map(|a| crate::i18n::tr(&format!("Ao concluir fila: {}", a.label())).into_owned())
        .collect();
    let mut post_sel = PostQueueAction::ALL.iter().position(|&a| a == app.dl.post_action).unwrap_or(0);
    if ui.select("dl-post-act", rect(ix + iw - pick_w - post_w - 8.0, r1_y, post_w, 28.0), &post_opts, &mut post_sel) && !app.dl.test {
        downloads::manager().set_post_queue_action(PostQueueAction::ALL[post_sel]);
        app.dl.refresh(true);
    }
    if ui.button("dl-dir", rect(ix + iw - pick_w, r1_y, pick_w, 28.0), "Trocar pasta…", false) && !app.dl.test {
        unsafe {
            let _ = PostMessageW(Some(app.hub), crate::app::WM_PICK_DOWNLOADS, WPARAM(0), LPARAM(0));
        }
    }

    y += add_h + 10.0;

    // Cartão 2: Ponte da extensão, instalação em 1 clique, ferramentas de vídeo e opção .ts → .mp4.
    let bar_h = 84.0;
    ui.card(rect(x, y, w, bar_h));
    let by = y + 10.0;
    let ext_w = 128.0;
    let (yt_ok, ff_ok) = if app.dl.test {
        (true, true)
    } else {
        (find_tool("yt-dlp.exe").is_some(), find_tool("ffmpeg.exe").is_some())
    };
    let yt_lbl = if yt_ok {
        if ff_ok { "yt-dlp + ffmpeg" } else { "yt-dlp pronto" }
    } else if app.dl.tool_install.running {
        "Baixando…"
    } else {
        "Instalar yt-dlp"
    };
    let yt_lbl_tr = crate::i18n::tr(yt_lbl);
    let yt_btn_w = if yt_ok {
        (measure_raw(&yt_lbl_tr, 11.5, Weight::Semibold) + 18.0).max(28.0)
    } else {
        130.0
    };

    let bridge_lbl = if app.dl.bridge_on {
        format!("Extensão: 127.0.0.1:{}", downloads::manager().bridge_port())
    } else {
        "Extensão: parada".into()
    };
    let bridge_col = if app.dl.bridge_on { OK } else { WARN };
    ui.badge(ix, by + 4.0, 22.0, &bridge_lbl, bridge_col);

    let mut rx = ix + iw;
    rx -= yt_btn_w;
    if yt_ok {
        ui.badge_raw(rx, by + 4.0, 22.0, &yt_lbl_tr, OK);
    } else if ui.button_ex("dl-ytdlp", rect(rx, by, yt_btn_w, 30.0), yt_lbl, false, !app.dl.tool_install.running && !app.dl.test) {
        downloads::manager().install_ytdlp();
        app.dl.refresh(true);
    }

    rx -= ext_w + 8.0;
    if ui.button("dl-ext-dir", rect(rx, by, ext_w, 30.0), "Pasta extensão", false) && !app.dl.test {
        let ext_dir = extension_folder();
        if ext_dir.exists() {
            let _ = crate::sys::quick::open_as_user(&ext_dir.to_string_lossy());
            app.dl.notice = Some((true, format!("Pasta da extensão aberta: {}", ext_dir.display())));
        } else {
            app.dl.notice = Some((false, format!("Pasta não encontrada: {}", ext_dir.display())));
        }
    }

    let by2 = y + 46.0;
    let chr_w = 166.0;
    let ff_w = 132.0;
    let sw_w = (iw - chr_w - ff_w - 22.0).max(160.0);
    let mut ts_mp4 = app.dl.convert_ts_mp4;
    if ui.switch("dl-ts-mp4", rect(ix, by2, sw_w, 28.0), "Converter .ts → .mp4 (áudio sincronizado)", &mut ts_mp4) && !app.dl.test {
        downloads::manager().set_convert_ts_to_mp4(ts_mp4);
        app.dl.refresh(true);
    }

    if ui.button_ex("dl-inst-ff", rect(ix + iw - chr_w - ff_w - 8.0, by2 - 1.0, ff_w, 30.0), "Instalar Firefox", false, !app.dl.test) {
        let mgr = downloads::manager();
        match downloads::ext_install::install_firefox(app.hub, mgr.bridge_port(), mgr.bridge_token()) {
            Ok(m) => app.dl.notice = Some((true, m)),
            Err(e) => app.dl.notice = Some((false, e)),
        }
    }
    if ui.button_ex("dl-inst-chr", rect(ix + iw - chr_w, by2 - 1.0, chr_w, 30.0), "Instalar Chrome/Edge", true, !app.dl.test) {
        let mgr = downloads::manager();
        match downloads::ext_install::install_chromium(app.hub, mgr.bridge_port(), mgr.bridge_token()) {
            Ok(m) => app.dl.notice = Some((true, m)),
            Err(e) => app.dl.notice = Some((false, e)),
        }
    }

    y += bar_h + 10.0;

    // Banners eventuais (benchmark, instalação yt-dlp ou aviso).
    if let Some(ref b_res) = app.dl.bench.result {
        let base_raw = format!(
            "1 conexão: {:.2} MB/s ({} ms)  |  {} conexões: {:.2} MB/s ({} ms)  →  {:.2}× mais rápido ({})",
            b_res.single_mbps,
            b_res.single_ms,
            b_res.conns,
            b_res.multi_mbps,
            b_res.multi_ms,
            b_res.speedup,
            size_text(b_res.bytes)
        );
        let base = crate::i18n::tr(&base_raw);
        let range_tag = crate::i18n::tr(if b_res.range_ok { "Range 206" } else { "Fluxo único" });
        let msg = format!("{base}  ·  {range_tag}");
        let bh = Ui::banner_h(w, "Resultado do benchmark de velocidade", &msg);
        ui.banner(rect(x, y, w, bh), "Resultado do benchmark de velocidade", &msg, OK);
        y += bh + 8.0;
    } else if let Some(ref err) = app.dl.bench.error {
        let bh = Ui::banner_h(w, "Benchmark indisponível", err);
        ui.banner(rect(x, y, w, bh), "Benchmark indisponível", err, WARN);
        y += bh + 8.0;
    }
    if let Some((ok, ref msg)) = app.dl.notice {
        let msg_tr = crate::i18n::tr(msg).into_owned();
        let bh = Ui::banner_h(w, "", &msg_tr);
        ui.banner(rect(x, y, w, bh), "", &msg_tr, if ok { ACCENT } else { WARN });
        y += bh + 8.0;
    } else if let Some(ref err) = app.dl.tool_install.error {
        let bh = Ui::banner_h(w, "Falha ao instalar yt-dlp", err);
        ui.banner(rect(x, y, w, bh), "Falha ao instalar yt-dlp", err, WARN);
        y += bh + 8.0;
    }

    // Pílulas de estado + velocidade agregada.
    let mut px = x;
    for (idx, lbl) in FILTERS.iter().enumerate() {
        let count = match idx {
            0 => app.dl.snap.len(),
            1 => app.dl.snap.iter().filter(|j| j.state.is_active() || j.state == JobState::Paused).count(),
            _ => app.dl.snap.iter().filter(|j| j.state == JobState::Done).count(),
        };
        let chip_txt = format!("{} ({count})", crate::i18n::tr(lbl));
        let cw = Ui::pill_chip_raw_w(&chip_txt);
        if ui.pill_chip_raw(&format!("dl-f-{idx}"), rect(px, y, cw, 28.0), &chip_txt, app.dl.filter == idx, ACCENT) {
            app.dl.filter = idx;
        }
        px += cw + 8.0;
    }
    let total_bps: u64 = app.dl.snap.iter().filter(|j| j.state == JobState::Downloading).map(|j| j.speed_bps as u64).sum();
    let has_spark = app.dl.speed_hist.len() >= 2 && app.dl.speed_hist.iter().any(|&v| v > 0.0);
    let spark_w = if has_spark { 116.0 } else { 0.0 };
    if has_spark && (x + w - px) >= spark_w + 16.0 {
        let sr = rect(x + w - spark_w, y + 1.0, spark_w, 26.0);
        ui.c.round(sr, 6.0, CARD2);
        ui.c.round_line(sr, 6.0, BORDER, 1.0);
        let peak = app.dl.speed_hist.iter().copied().fold(1.0f32, f32::max);
        let norm: Vec<f32> = app.dl.speed_hist.iter().map(|&v| (v / peak * 100.0).clamp(0.0, 100.0)).collect();
        ui.c.sparkline(rect(sr.x + 4.0, sr.y + 3.0, sr.w - 8.0, sr.h - 6.0), &norm, ACCENT, 1.8);
    }
    if total_bps > 0 {
        let right_reserve = if has_spark { spark_w + 10.0 } else { 0.0 };
        let avail_w = x + w - right_reserve - px - 8.0;
        if avail_w >= 40.0 {
            let spd_s = crate::i18n::tr(&format!("Velocidade total: {}", fmt_rate(total_bps))).into_owned();
            ui.c.text_fit_raw(rect(px + 8.0, y, avail_w, 28.0), &spd_s, 13.0, ACCENT, Align::Right, Weight::Semibold);
        }
    }

    y += 34.0;

    // Pílulas de categoria de arquivo (com quebra automática se a janela estiver estreita).
    let mut cx = x;
    let all_cat_txt = format!("{} ({})", crate::i18n::tr("Todos os tipos"), app.dl.snap.len());
    let all_w = Ui::pill_chip_raw_w(&all_cat_txt);
    if ui.pill_chip_raw("dl-cat-all", rect(cx, y, all_w, 26.0), &all_cat_txt, app.dl.cat_filter.is_none(), OK) {
        app.dl.cat_filter = None;
    }
    cx += all_w + 6.0;
    for (ci, cat) in FileCategory::ALL.iter().enumerate() {
        let count = app.dl.snap.iter().filter(|j| j.effective_category() == *cat).count();
        let chip_txt = format!("{} ({count})", crate::i18n::tr(cat.label()));
        let cw = Ui::pill_chip_raw_w(&chip_txt);
        if cx > x && cx + cw > x + w {
            cx = x;
            y += 32.0;
        }
        if ui.pill_chip_raw(&format!("dl-cat-{ci}"), rect(cx, y, cw, 26.0), &chip_txt, app.dl.cat_filter == Some(*cat), OK) {
            app.dl.cat_filter = Some(*cat);
        }
        cx += cw + 6.0;
    }

    y += 34.0;

    let visible: Vec<Job> = app
        .dl
        .snap
        .iter()
        .filter(|j| match app.dl.filter {
            1 => j.state.is_active() || j.state == JobState::Paused,
            2 => j.state == JobState::Done,
            _ => true,
        })
        .filter(|j| app.dl.cat_filter.is_none_or(|c| j.effective_category() == c))
        .cloned()
        .collect();

    let list_h = (a.bottom() - y - 16.0).max(120.0);
    let list_r = rect(x, y, (w - crate::ui::BAR_GAP - crate::ui::BAR_W).max(200.0), list_h);

    if visible.is_empty() {
        ui.card(list_r);
        ui.c.text(
            rect(list_r.x + 20.0, list_r.y + 36.0, list_r.w - 40.0, 22.0),
            "Nenhum download aqui ainda.",
            15.0,
            TEXT,
            Align::Center,
            Weight::Semibold,
        );
        ui.c.text(
            rect(list_r.x + 20.0, list_r.y + 64.0, list_r.w - 40.0, 20.0),
            "Cole uma URL acima ou instale a extensão do navegador em chrome://extensions.",
            13.0,
            MUTED,
            Align::Center,
            Weight::Regular,
        );
        return;
    }

    let content_h = visible.len() as f32 * ROW_H;
    ui.begin_rows("dl-rows", list_r, content_h);
    let first = (ui.scroll_y() / ROW_H) as usize;
    let last = first + (list_r.h / ROW_H) as usize + 2;
    for (idx, job) in visible.iter().enumerate().take(last).skip(first) {
        let row_r = rect(list_r.x, list_r.y + idx as f32 * ROW_H, list_r.w, ROW_H - 8.0);
        draw_job_row(ui, app, row_r, job);
    }
    ui.end_scroll();
}

fn draw_job_row(ui: &mut Ui, app: &mut App, r: Rect, job: &Job) {
    ui.card(r);
    let ix = r.x + 14.0;
    let btn_zone = 216.0;
    let info_w = (r.w - 28.0 - btn_zone - 12.0).max(160.0);

    // Linha superior: tipo + nome do arquivo + estado.
    let kind_txt = if job.kind == JobKind::Http && job.active_conns > 0 {
        format!("{} ×{}", job.kind.label(), job.active_conns)
    } else if job.kind == JobKind::Http && job.range_ok {
        format!("{} ×{}", job.kind.label(), job.connections)
    } else if job.kind == JobKind::Torrent && (job.seeds > 0 || job.peers > 0) {
        format!("{} · S:{} P:{}", job.kind.label(), job.seeds, job.peers)
    } else if job.video_quality != VideoQuality::Best && matches!(job.kind, JobKind::YtDlp | JobKind::Hls) {
        format!("{} · {}", job.kind.label(), crate::i18n::tr(job.video_quality.label()))
    } else {
        job.kind.label().to_string()
    };
    let kw = (measure_raw(&kind_txt, 11.5, Weight::Semibold) + 18.0).max(46.0);
    let kind_col = if job.kind == JobKind::Torrent { OK } else { ACCENT };
    ui.badge_raw(ix, r.y + 10.0, 20.0, &kind_txt, kind_col);

    let state_col = match job.state {
        JobState::Done => OK,
        JobState::Failed => WARN,
        JobState::Downloading | JobState::Merging => ACCENT,
        _ => TEXT2,
    };
    let st_tr = crate::i18n::tr(job.state.label());
    let sw = (measure_raw(&st_tr, 11.5, Weight::Semibold) + 18.0).max(66.0);
    let name_x = ix + kw + 8.0;
    let name_w = (info_w - kw - sw - 16.0).max(60.0);
    ui.c.text_fit_raw(rect(name_x, r.y + 10.0, name_w, 20.0), &job.filename, 13.5, TEXT, Align::Left, Weight::Semibold);
    ui.badge_raw(name_x + name_w + 8.0, r.y + 10.0, 20.0, &st_tr, state_col);

    // Linha inferior: barra de progresso + métricas ou erro.
    let frac = if job.state == JobState::Done {
        1.0
    } else if job.total_bytes > 0 {
        (job.done_bytes as f64 / job.total_bytes as f64).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    let bar_w = (info_w * 0.44).max(100.0);
    ui.progress_bar(rect(ix, r.y + 42.0, bar_w, 8.0), frac, state_col);

    let meta = if let Some(ref e) = job.error {
        e.clone()
    } else if job.state == JobState::Done {
        let mut s = crate::i18n::tr(&format!("{} · concluído", size_text(job.total_bytes.max(job.done_bytes)))).into_owned();
        if job.sha256_verified {
            s.push_str(" · SHA-256 ✓");
        }
        s
    } else {
        let mut s = if job.total_bytes > 0 {
            format!("{} / {} ({:.0}%)", size_text(job.done_bytes), size_text(job.total_bytes), frac * 100.0)
        } else {
            size_text(job.done_bytes)
        };
        if job.speed_bps >= 1.0 {
            s.push_str(&format!(" · {}", fmt_rate(job.speed_bps as u64)));
        }
        if job.kind == JobKind::Torrent && job.upspeed_bps >= 1.0 {
            s.push_str(&format!(" · ↑{}", fmt_rate(job.upspeed_bps as u64)));
        }
        if let Some(eta) = job.eta_secs {
            s.push_str(&format!(" · {}s", eta));
        }
        s
    };
    ui.c.text_fit_raw(
        rect(ix + bar_w + 10.0, r.y + 36.0, (info_w - bar_w - 10.0).max(60.0), 20.0),
        &meta,
        12.0,
        if job.error.is_some() { WARN } else { MUTED },
        Align::Left,
        Weight::Regular,
    );

    // Ações à direita.
    let by = r.y + (r.h - 30.0) / 2.0;
    let rx = r.right() - 14.0;
    let del_w = 34.0;
    let folder_w = 72.0;
    let act_w = 94.0;

    if ui.button_ex(&format!("dl-del-{}", job.id), rect(rx - del_w, by, del_w, 30.0), "×", false, !app.dl.test) {
        downloads::manager().remove(&job.id, false);
        app.dl.refresh(true);
    }
    if ui.button_ex(&format!("dl-open-{}", job.id), rect(rx - del_w - folder_w - 6.0, by, folder_w, 30.0), "Pasta", false, !app.dl.test) {
        let _ = crate::sys::quick::open_as_user(&job.dest_dir.to_string_lossy());
    }
    if job.state.is_active() {
        if ui.button_ex(&format!("dl-pause-{}", job.id), rect(rx - del_w - folder_w - act_w - 12.0, by, act_w, 30.0), "Pausar", false, !app.dl.test) {
            downloads::manager().pause(&job.id);
            app.dl.refresh(true);
        }
    } else if job.state == JobState::Done {
        let has_file = app.dl.test
            || job.final_path.is_file()
            || (job.kind == JobKind::Torrent && job.final_path.exists());
        if ui.button_ex(&format!("dl-file-{}", job.id), rect(rx - del_w - folder_w - act_w - 12.0, by, act_w, 30.0), "Abrir", true, has_file && !app.dl.test) {
            let _ = crate::sys::quick::open_as_user(&job.final_path.to_string_lossy());
        }
    } else if matches!(job.state, JobState::Paused | JobState::Failed) {
        let lbl = if job.state == JobState::Failed { "Tentar" } else { "Retomar" };
        if ui.button_ex(&format!("dl-res-{}", job.id), rect(rx - del_w - folder_w - act_w - 12.0, by, act_w, 30.0), lbl, true, !app.dl.test) {
            downloads::manager().resume(&job.id);
            app.dl.refresh(true);
        }
    }
}

fn extension_folder() -> PathBuf {
    let runtime = downloads::ext_install::extension_root();
    if runtime.exists() {
        return runtime;
    }
    let m = downloads::manager();
    if downloads::ext_install::prepare_packages_at(&runtime, downloads::bridge::DEFAULT_PORT, m.token(), false).is_ok()
        && runtime.exists()
    {
        return runtime;
    }
    if let Ok(exe) = std::env::current_exe() {
        for anc in exe.ancestors() {
            let cand = anc.join("extensions").join("prisma-dl");
            if cand.exists() {
                return cand;
            }
        }
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("extensions").join("prisma-dl")
}

fn effective_bench_url(input: &str) -> String {
    downloads::expand_url_patterns(input)
        .into_iter()
        .find(|u| u.starts_with("http://") || u.starts_with("https://"))
        .unwrap_or_else(|| downloads::YTDLP_RELEASE_URL.to_string())
}

#[cfg(debug_assertions)]
fn draw_notif_showcase(ui: &mut Ui, a: Rect) {
    use crate::downloads::notify::{card_size, draw_card, Kind, Payload};

    header(ui, a, "Downloads", "Prévia das notificações flutuantes (início, conclusão e erro).");
    let dir = PathBuf::from(r"C:\Users\raissa\Downloads");
    let samples = [
        Payload {
            id: "n1".into(),
            kind: Kind::Started,
            filename: "Ubuntu-24.04-desktop-amd64.iso".into(),
            detail: "HTTP".into(),
            dest_dir: dir.clone(),
            final_path: PathBuf::new(),
        },
        Payload {
            id: "n2".into(),
            kind: Kind::Done,
            filename: "Apresentacao-Engine-Rust.mp4".into(),
            detail: "141 MB".into(),
            dest_dir: dir.clone(),
            final_path: dir.join("Apresentacao-Engine-Rust.mp4"),
        },
        Payload {
            id: "n3".into(),
            kind: Kind::Failed,
            filename: "Kings Field - Additional I.7z".into(),
            detail: "servidor respondeu HTTP 503 (esperado 206)".into(),
            dest_dir: dir,
            final_path: PathBuf::new(),
        },
    ];
    let mut y = 96.0;
    for p in &samples {
        let (cw, ch) = card_size(p);
        let _ = draw_card(ui.c, None, rect(a.x + 28.0, y, cw, ch), p);
        y += ch + 14.0;
    }
}

#[cfg(debug_assertions)]
pub fn test_fill(d: &mut Data, target: &str) {
    d.test = true;
    d.test_notif = target == "downloads-notif";
    d.default_dir = PathBuf::from(r"C:\Users\raissa\Downloads\Prisma Downloads");
    d.conns = 8;
    d.limit_mb = 0;
    d.max_concurrent = 4;
    d.post_action = PostQueueAction::Notify;
    d.speed_hist = vec![
        12_000_000.0, 18_500_000.0, 26_000_000.0, 31_200_000.0, 38_400_000.0, 41_100_000.0,
        36_800_000.0, 42_500_000.0, 45_000_000.0, 43_200_000.0,
    ];
    d.quality = VideoQuality::P1080;
    d.convert_ts_mp4 = true;
    d.bridge_on = true;
    if target == "downloads" || d.test_notif {
        d.snap.clear();
        d.speed_hist.clear();
        d.bench = BenchSnapshot::default();
        return;
    }
    d.bench = BenchSnapshot {
        running: false,
        result: Some(BenchResult {
            url: "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe".into(),
            bytes: 16 << 20,
            range_ok: true,
            single_ms: 2150,
            multi_ms: 410,
            single_mbps: 7.44,
            multi_mbps: 39.02,
            conns: 8,
            speedup: 5.24,
        }),
        error: None,
    };
    d.snap = vec![
        Job {
            id: "t1".into(),
            url: "https://cdn.exemplo/imagem-grande.iso".into(),
            mirrors: vec!["https://mirror2.exemplo/imagem-grande.iso".into()],
            headers: vec![],
            filename: "Ubuntu-24.04-desktop-amd64.iso".into(),
            dest_dir: d.default_dir.clone(),
            part_path: d.default_dir.join("Ubuntu.iso.prisma-part"),
            final_path: d.default_dir.join("Ubuntu-24.04-desktop-amd64.iso"),
            kind: JobKind::Http,
            state: JobState::Downloading,
            total_bytes: 2_400_000_000,
            done_bytes: 1_120_000_000,
            speed_bps: 38_400_000.0,
            eta_secs: Some(33),
            connections: 8,
            active_conns: 8,
            range_ok: true,
            block_size: 4 << 20,
            done_blocks: vec![],
            video_quality: VideoQuality::Best,
            category: Some(FileCategory::Other),
            use_category_dir: true,
            expected_sha256: None,
            sha256_verified: false,
            torrent_hash: None,
            torrent_files: vec![],
            upspeed_bps: 0.0,
            seeds: 0,
            peers: 0,
            error: None,
            created_at: 1,
        },
        Job {
            id: "t_tor".into(),
            url: "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=ArchLinux.iso".into(),
            mirrors: vec![],
            headers: vec![],
            filename: "archlinux-2026.12-x86_64.iso".into(),
            dest_dir: d.default_dir.clone(),
            part_path: PathBuf::new(),
            final_path: d.default_dir.join("archlinux-2026.12-x86_64.iso"),
            kind: JobKind::Torrent,
            state: JobState::Downloading,
            total_bytes: 1_100_000_000,
            done_bytes: 640_000_000,
            speed_bps: 6_800_000.0,
            eta_secs: Some(67),
            connections: 8,
            active_conns: 0,
            range_ok: false,
            block_size: 1 << 20,
            done_blocks: vec![],
            video_quality: VideoQuality::Best,
            category: Some(FileCategory::Other),
            use_category_dir: true,
            expected_sha256: None,
            sha256_verified: false,
            torrent_hash: Some("0123456789abcdef0123456789abcdef01234567".into()),
            torrent_files: vec![],
            upspeed_bps: 420_000.0,
            seeds: 84,
            peers: 12,
            error: None,
            created_at: 2,
        },
        Job {
            id: "t2".into(),
            url: "https://cdn.exemplo/stream/master.m3u8".into(),
            mirrors: vec![],
            headers: vec![],
            filename: "aula-captura-hdr-1080p.mp4".into(),
            dest_dir: d.default_dir.join("Vídeos"),
            part_path: d.default_dir.join("Vídeos").join("aula.part"),
            final_path: d.default_dir.join("Vídeos").join("aula-captura-hdr-1080p.mp4"),
            kind: JobKind::Hls,
            state: JobState::Paused,
            total_bytes: 420_000_000,
            done_bytes: 185_000_000,
            speed_bps: 0.0,
            eta_secs: None,
            connections: 8,
            active_conns: 0,
            range_ok: false,
            block_size: 1 << 20,
            done_blocks: vec![],
            video_quality: VideoQuality::P1080,
            category: Some(FileCategory::Videos),
            use_category_dir: true,
            expected_sha256: None,
            sha256_verified: false,
            torrent_hash: None,
            torrent_files: vec![],
            upspeed_bps: 0.0,
            seeds: 0,
            peers: 0,
            error: None,
            created_at: 3,
        },
        Job {
            id: "t3".into(),
            url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ".into(),
            mirrors: vec![],
            headers: vec![],
            filename: "Apresentacao-Engine-Rust [dQw4w9WgXcQ].mp4".into(),
            dest_dir: d.default_dir.join("Vídeos"),
            part_path: d.default_dir.join("Vídeos").join("yt.part"),
            final_path: d.default_dir.join("Vídeos").join("Apresentacao-Engine-Rust [dQw4w9WgXcQ].mp4"),
            kind: JobKind::YtDlp,
            state: JobState::Done,
            total_bytes: 148_500_000,
            done_bytes: 148_500_000,
            speed_bps: 0.0,
            eta_secs: None,
            connections: 8,
            active_conns: 0,
            range_ok: false,
            block_size: 1 << 20,
            done_blocks: vec![],
            video_quality: VideoQuality::P720,
            category: Some(FileCategory::Videos),
            use_category_dir: true,
            expected_sha256: None,
            sha256_verified: false,
            torrent_hash: None,
            torrent_files: vec![],
            upspeed_bps: 0.0,
            seeds: 0,
            peers: 0,
            error: None,
            created_at: 4,
        },
        Job {
            id: "t4".into(),
            url: "https://cdn.exemplo/docs/Guia-Prisma.pdf".into(),
            mirrors: vec![],
            headers: vec![],
            filename: "Guia-Prisma.pdf".into(),
            dest_dir: d.default_dir.join("Documentos"),
            part_path: d.default_dir.join("Documentos").join("Guia-Prisma.pdf.part"),
            final_path: d.default_dir.join("Documentos").join("Guia-Prisma.pdf"),
            kind: JobKind::Http,
            state: JobState::Done,
            total_bytes: 12_400_000,
            done_bytes: 12_400_000,
            speed_bps: 0.0,
            eta_secs: None,
            connections: 4,
            active_conns: 0,
            range_ok: true,
            block_size: 1 << 20,
            done_blocks: vec![],
            video_quality: VideoQuality::Best,
            category: Some(FileCategory::Documents),
            use_category_dir: true,
            expected_sha256: Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into()),
            sha256_verified: true,
            torrent_hash: None,
            torrent_files: vec![],
            upspeed_bps: 0.0,
            seeds: 0,
            peers: 0,
            error: None,
            created_at: 5,
        },
    ];
    let _ = tools_dir();
}

//! Central do Prisma (Início): visão geral ao vivo, saúde do sistema, atalhos fixados,
//! interruptores rápidos e jogos recentes.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use super::*;
use crate::games as gm;
use crate::sys::power::Mode;

const HEALTH_POLL_INTERVAL: Duration = Duration::from_secs(2);
const GAMES_CACHE_TTL: Duration = Duration::from_secs(2);
const LOW_DISK_BYTES: u64 = 15 * (1u64 << 30);
const HIGH_TEMP_C: f32 = 85.0;

const DEFAULT_PINNED: [Page; 6] = [
    Page::Monitor,
    Page::Optimize,
    Page::Games,
    Page::Volume,
    Page::Reminders,
    Page::Search,
];

const PINNABLE_KEYS: &[(Page, &str)] = &[
    (Page::Monitor, "monitor"),
    (Page::Performance, "performance"),
    (Page::Storage, "storage"),
    (Page::Analyze, "analyze"),
    (Page::Startup, "startup"),
    (Page::Services, "services"),
    (Page::Uninstall, "uninstall"),
    (Page::Search, "search"),
    (Page::Diag, "diag"),
    (Page::Tweaks, "tweaks"),
    (Page::Tools, "tools"),
    (Page::Copies, "copies"),
    (Page::Downloads, "downloads"),
    (Page::Backup, "backup"),
    (Page::Updates, "updates"),
    (Page::Optimize, "optimize"),
    (Page::Energy, "energy"),
    (Page::Games, "games"),
    (Page::Meter, "meter"),
    (Page::Fullscreen, "fullscreen"),
    (Page::Hdr, "hdr"),
    (Page::Nvidia, "nvidia"),
    (Page::Capture, "capture"),
    (Page::Share, "share"),
    (Page::Shaders, "shaders"),
    (Page::Volume, "volume"),
    (Page::Controllers, "controllers"),
    (Page::Shortcuts, "shortcuts"),
    (Page::Shell, "shell"),
    (Page::Reminders, "reminders"),
    (Page::Widget, "widget"),
    (Page::Adjust, "adjust"),
];

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct HomeExt {
    pinned: Vec<String>,
}

impl Default for HomeExt {
    fn default() -> Self {
        Self {
            pinned: DEFAULT_PINNED
                .iter()
                .filter_map(|&p| page_key(p).map(str::to_string))
                .collect(),
        }
    }
}

#[derive(Clone)]
struct CachedTopGame {
    row: gm::Row,
    engine_badge: Option<String>,
}

struct TopGamesCache {
    games_on: bool,
    cfg_sig: u64,
    info_gen: u64,
    built_at: Instant,
    top: Rc<[CachedTopGame]>,
}

struct HealthPollCache {
    polled_at: Instant,
    sys_free_bytes: Option<u64>,
    auto_duck_count: usize,
    dnd_deferred_count: usize,
}

#[derive(Default)]
struct HomeLocal {
    ext: Option<Rc<HomeExt>>,
    customize_pins: bool,
    top_games: Option<TopGamesCache>,
    health: Option<HealthPollCache>,
}

const PIN_KEYS: [&str; 32] = [
    "home-pin-0", "home-pin-1", "home-pin-2", "home-pin-3", "home-pin-4", "home-pin-5", "home-pin-6", "home-pin-7",
    "home-pin-8", "home-pin-9", "home-pin-10", "home-pin-11", "home-pin-12", "home-pin-13", "home-pin-14", "home-pin-15",
    "home-pin-16", "home-pin-17", "home-pin-18", "home-pin-19", "home-pin-20", "home-pin-21", "home-pin-22", "home-pin-23",
    "home-pin-24", "home-pin-25", "home-pin-26", "home-pin-27", "home-pin-28", "home-pin-29", "home-pin-30", "home-pin-31",
];
const PICK_KEYS: [&str; 32] = [
    "home-pick-0", "home-pick-1", "home-pick-2", "home-pick-3", "home-pick-4", "home-pick-5", "home-pick-6", "home-pick-7",
    "home-pick-8", "home-pick-9", "home-pick-10", "home-pick-11", "home-pick-12", "home-pick-13", "home-pick-14", "home-pick-15",
    "home-pick-16", "home-pick-17", "home-pick-18", "home-pick-19", "home-pick-20", "home-pick-21", "home-pick-22", "home-pick-23",
    "home-pick-24", "home-pick-25", "home-pick-26", "home-pick-27", "home-pick-28", "home-pick-29", "home-pick-30", "home-pick-31",
];

thread_local! {
    static HOME_STATE: RefCell<HomeLocal> = const {
        RefCell::new(HomeLocal {
            ext: None,
            customize_pins: false,
            top_games: None,
            health: None,
        })
    };
}

pub(crate) fn reload_ext_cache() {
    HOME_STATE.with(|st| st.borrow_mut().ext = None);
}

fn ui_text(pt: &'static str, en: &'static str, es: &'static str) -> Cow<'static, str> {
    match crate::i18n::lang() {
        crate::i18n::PT => Cow::Borrowed(pt),
        crate::i18n::EN => Cow::Borrowed(en),
        crate::i18n::ES => Cow::Borrowed(es),
        _ => {
            let t = crate::i18n::tr(pt);
            if t.as_ref() != pt {
                t
            } else {
                Cow::Borrowed(en)
            }
        }
    }
}

pub(super) fn page_key(p: Page) -> Option<&'static str> {
    PINNABLE_KEYS.iter().find(|&&(pg, _)| pg == p).map(|&(_, k)| k)
}

pub(super) fn key_page(k: &str) -> Option<Page> {
    PINNABLE_KEYS.iter().find(|&&(_, key)| key.eq_ignore_ascii_case(k)).map(|&(pg, _)| pg)
}

fn sanitize_ext(ext: HomeExt) -> HomeExt {
    let mut seen = Vec::new();
    for k in ext.pinned {
        if let Some(p) = key_page(k.trim()) {
            if let Some(canon) = page_key(p) {
                if !seen.iter().any(|x: &String| x == canon) {
                    seen.push(canon.to_string());
                }
            }
        }
    }
    HomeExt { pinned: seen }
}

fn home_ext_path() -> PathBuf {
    crate::config::data_dir().join("home_ext.json")
}

fn load_home_ext_from(path: &Path) -> HomeExt {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return HomeExt::default();
    };
    let text = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    match serde_json::from_str::<HomeExt>(text) {
        Ok(ext) => sanitize_ext(ext),
        Err(_) => HomeExt::default(),
    }
}

fn save_home_ext_to(path: &Path, ext: &HomeExt) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(ext)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    crate::config::write_safe(path, json.as_bytes())
}

fn pinned_pages(ext: &HomeExt) -> Vec<Page> {
    ext.pinned.iter().filter_map(|k| key_page(k)).collect()
}

fn toggle_pinned_page(ext: &mut HomeExt, page: Page) -> bool {
    let Some(key) = page_key(page) else { return false };
    if let Some(pos) = ext.pinned.iter().position(|k| k == key) {
        ext.pinned.remove(pos);
        false
    } else {
        ext.pinned.push(key.to_string());
        true
    }
}

fn fill_spark(hist: &VecDeque<f32>, buf: &mut [f32; 64]) -> usize {
    let skip = hist.len().saturating_sub(buf.len());
    let mut n = 0usize;
    for &v in hist.iter().skip(skip) {
        buf[n] = v;
        n += 1;
    }
    n
}

fn active_games_mask(cfg: &crate::config::Config) -> u16 {
    const SECTIONS: [(u16, Page); 8] = [
        (gm::METER, Page::Meter),
        (gm::HDR, Page::Hdr),
        (gm::SOUND, Page::Volume),
        (gm::ENERGY, Page::Energy),
        (gm::PAD, Page::Controllers),
        (gm::SHADER, Page::Shaders),
        (gm::FULL, Page::Fullscreen),
        (gm::NVIDIA, Page::Nvidia),
    ];
    SECTIONS.iter().filter(|(_, p)| shown(cfg, *p)).fold(0u16, |m, (bit, _)| m | bit)
}

fn cfg_games_sig(cfg: &crate::config::Config) -> u64 {
    let mut h = DefaultHasher::new();
    active_games_mask(cfg).hash(&mut h);
    cfg.funcs_off.hash(&mut h);
    cfg.games.len().hash(&mut h);
    for g in &cfg.games {
        g.name.hash(&mut h);
        g.path.hash(&mut h);
        g.store.hash(&mut h);
    }
    cfg.meter_games.len().hash(&mut h);
    for g in &cfg.meter_games {
        g.exe.hash(&mut h);
        g.path.hash(&mut h);
        g.limit_mode.hash(&mut h);
        g.hdr.hash(&mut h);
        g.preset.hash(&mut h);
        g.show.hash(&mut h);
        g.pace_mode.hash(&mut h);
        g.swap_upgrade.hash(&mut h);
        g.power.hash(&mut h);
        g.cpu_sets.hash(&mut h);
    }
    cfg.hdr_games.len().hash(&mut h);
    for g in &cfg.hdr_games {
        g.exe.hash(&mut h);
        g.mode.hash(&mut h);
        g.native.hash(&mut h);
        g.prisma.is_some().hash(&mut h);
    }
    cfg.fs_apps.len().hash(&mut h);
    for a in &cfg.fs_apps {
        a.exe.hash(&mut h);
        a.auto.hash(&mut h);
        a.kind.hash(&mut h);
    }
    cfg.snd_apps.len().hash(&mut h);
    for a in &cfg.snd_apps {
        a.exe.hash(&mut h);
        a.pinned.hash(&mut h);
        a.output.hash(&mut h);
        a.input.hash(&mut h);
    }
    cfg.eq_apps.hash(&mut h);
    cfg.nv_games.hash(&mut h);
    h.finish()
}

fn get_top_games(app: &App, games_on: bool) -> Rc<[CachedTopGame]> {
    let sig = cfg_games_sig(&app.cfg);
    let info_gen = gm::info_gen();
    let hub = app.hub.0 as isize;

    HOME_STATE.with(|st| {
        let mut st = st.borrow_mut();
        if let Some(cache) = st.top_games.as_ref() {
            if cache.games_on == games_on
                && cache.cfg_sig == sig
                && cache.info_gen == info_gen
                && cache.built_at.elapsed() < GAMES_CACHE_TTL
            {
                return Rc::clone(&cache.top);
            }
        }

        let top: Rc<[CachedTopGame]> = if games_on {
            let mask = active_games_mask(&app.cfg);
            let extra = gm::extra();
            let mut rows = gm::rows(&app.cfg, &extra, mask);
            rows.sort_by(|a, b| (b.funcs.count_ones()).cmp(&a.funcs.count_ones()).then_with(|| a.name.cmp(&b.name)));
            rows.into_iter()
                .filter(|r| r.funcs != 0)
                .take(3)
                .map(|row| {
                    let engine_badge = gm::info(&row.path, hub)
                        .filter(|i| i.engine != gm::EngineKind::Unknown)
                        .map(|i| gm::engine_label(i.engine, i.engine_ver, false));
                    CachedTopGame { row, engine_badge }
                })
                .collect::<Vec<_>>()
                .into()
        } else {
            Rc::from([])
        };

        st.top_games = Some(TopGamesCache {
            games_on,
            cfg_sig: sig,
            info_gen,
            built_at: Instant::now(),
            top: Rc::clone(&top),
        });
        top
    })
}

fn poll_health_cached() -> (Option<u64>, usize, usize) {
    HOME_STATE.with(|st| {
        let mut st = st.borrow_mut();
        if let Some(h) = st.health.as_ref() {
            if h.polled_at.elapsed() < HEALTH_POLL_INTERVAL {
                return (h.sys_free_bytes, h.auto_duck_count, h.dnd_deferred_count);
            }
        }
        let sys_free_bytes = crate::sys::copy::free_space(&crate::sys::windows_dir());
        let auto_duck_count = crate::sys::audio::auto_duck_active_count();
        let dnd_deferred_count = crate::reminders::deferred_dnd_count();
        st.health = Some(HealthPollCache {
            polled_at: Instant::now(),
            sys_free_bytes,
            auto_duck_count,
            dnd_deferred_count,
        });
        (sys_free_bytes, auto_duck_count, dnd_deferred_count)
    })
}

#[derive(Clone)]
struct HealthAlert {
    label: String,
    color: Color,
    target: Page,
}

#[allow(clippy::too_many_arguments)]
fn collect_health_alerts(
    cfg: &crate::config::Config,
    cpu_temp: Option<f32>,
    gpu_temp: u32,
    sys_free_bytes: Option<u64>,
    game_exe: Option<&str>,
    auto_duck_count: usize,
    dnd_deferred_count: usize,
) -> Vec<HealthAlert> {
    let mut out = Vec::new();
    let temp_target = if shown(cfg, Page::Energy) { Page::Energy } else { Page::Monitor };

    if let Some(tc) = cpu_temp.filter(|t| t.is_finite() && *t >= HIGH_TEMP_C) {
        let prefix = ui_text("CPU quente", "Hot CPU", "CPU caliente");
        out.push(HealthAlert {
            label: format!("{prefix}: {:.0} °C", tc),
            color: REC,
            target: temp_target,
        });
    }
    if (gpu_temp as f32) >= HIGH_TEMP_C {
        let prefix = ui_text("GPU quente", "Hot GPU", "GPU caliente");
        out.push(HealthAlert {
            label: format!("{prefix}: {gpu_temp} °C"),
            color: REC,
            target: temp_target,
        });
    }
    if let Some(free) = sys_free_bytes.filter(|&b| b < LOW_DISK_BYTES) {
        let prefix = ui_text("Pouco espaço no disco", "Low system drive space", "Poco espacio en disco");
        let target = if shown(cfg, Page::Storage) {
            Page::Storage
        } else if shown(cfg, Page::Analyze) {
            Page::Analyze
        } else {
            Page::Monitor
        };
        out.push(HealthAlert {
            label: format!("{prefix}: {}", fmt_gb(free)),
            color: WARN,
            target,
        });
    }
    if let Some(exe) = game_exe.filter(|s| !s.is_empty()) {
        let prefix = ui_text("Em jogo", "In game", "En juego");
        let target = if shown(cfg, Page::Games) {
            Page::Games
        } else if shown(cfg, Page::Energy) {
            Page::Energy
        } else {
            Page::Monitor
        };
        out.push(HealthAlert {
            label: format!("{prefix}: {}", app_name(exe)),
            color: WARN,
            target,
        });
    }
    if auto_duck_count > 0 && shown(cfg, Page::Volume) {
        let prefix = ui_text("Auto-ducking ativo", "Auto-ducking active", "Auto-ducking activo");
        out.push(HealthAlert {
            label: format!("{prefix} ({auto_duck_count})"),
            color: ACCENT,
            target: Page::Volume,
        });
    }
    if dnd_deferred_count > 0 && shown(cfg, Page::Reminders) {
        let suffix = ui_text("lembrete(s) em DND", "deferred reminder(s)", "recordatorio(s) en espera");
        out.push(HealthAlert {
            label: format!("{dnd_deferred_count} {suffix}"),
            color: VIOLET,
            target: Page::Reminders,
        });
    }

    if out.is_empty() {
        let ok_lbl = ui_text("Sistema saudável", "System healthy", "Sistema saludable");
        let label = match sys_free_bytes {
            Some(free) => {
                let free_lbl = ui_text("livres", "free", "libres");
                format!("{ok_lbl} · {} {free_lbl}", fmt_gb(free))
            }
            None => ok_lbl.into_owned(),
        };
        let target = if shown(cfg, Page::Diag) {
            Page::Diag
        } else if shown(cfg, Page::Storage) {
            Page::Storage
        } else {
            Page::Monitor
        };
        out.push(HealthAlert { label, color: OK, target });
    }

    out
}

fn layout_chip_rows(widths: &[f32], max_w: f32, gap: f32, row_h: f32, row_gap: f32) -> (Vec<(f32, f32, f32)>, f32) {
    let mut coords = Vec::with_capacity(widths.len());
    let mut cx = 0.0f32;
    let mut cy = 0.0f32;
    for &pw in widths {
        let clamped = pw.min(max_w);
        if cx > 0.0 && cx + clamped > max_w {
            cx = 0.0;
            cy += row_h + row_gap;
        }
        coords.push((cx, cy, clamped));
        cx += clamped + gap;
    }
    let total_h = if widths.is_empty() { 0.0 } else { cy + row_h };
    (coords, total_h)
}

/// Cartão Hero com lavagem tonal única conforme o estado atual de energia (sem arco-íris).
fn hero_card(ui: &Ui, r: Rect, tone: Color) {
    ui.c.round(r, 14.0, CARD);
    ui.c.round_grad_h(r, 14.0, &[(0.0, tone.alpha(0.11)), (0.72, tone.alpha(0.02)), (1.0, CARD.alpha(0.0))]);
    ui.c.round_line(r, 14.0, tone.alpha(0.34), 1.0);
    if r.w > 32.0 {
        ui.c.line(r.x + 14.0, r.y + 1.0, r.right() - 14.0, r.y + 1.0, WHITE.alpha(0.11), 1.0);
    }
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    let opt_on = is_on(&app.cfg, Page::Optimize);
    let mut rx = a.right() - 28.0;
    let opt_w = (measure("Otimizar agora", 13.5, Weight::Semibold, None).0 + 30.0).clamp(146.0, 184.0);
    let mon_w = (measure("Monitor", 14.0, Weight::Regular, None).0 + 32.0).clamp(104.0, 140.0);
    if opt_on {
        rx -= opt_w;
        if ui.button_prism("home-opt", rect(rx, 28.0, opt_w, 36.0), "Otimizar agora", true) {
            app.page = Page::Optimize;
            app.refresh_page();
            ui.s.needs_redraw = true;
        }
        rx -= 10.0;
    }
    rx -= mon_w;
    if ui.button("home-mon", rect(rx, 28.0, mon_w, 36.0), "Monitor", false) {
        app.page = Page::Monitor;
        app.refresh_page();
        ui.s.needs_redraw = true;
    }

    let title_w = (rx - (a.x + 28.0) - 14.0).max(160.0);
    ui.c.text_fit(rect(a.x + 28.0, 22.0, title_w, 32.0), "Central do Prisma", 24.0, TEXT, Align::Left, Weight::Semibold);
    {
        let s = &app.snap;
        let gpu_name = if s.gpu_name.is_empty() { "GPU" } else { s.gpu_name.as_str() };
        let sub = format!("{} threads · {} · {}", s.threads.len(), gpu_name, fmt_gb(s.ram_total));
        ui.c.text_fit_raw(rect(a.x + 28.0, 54.0, title_w, 20.0), &sub, 13.5, MUTED, Align::Left, Weight::Regular);
    }

    let cpu = app.snap.cpu;
    let ghz = app.snap.ghz;
    let cpu_temp = app.snap.cpu_temp;
    let gpu_util = app.snap.gpu.util;
    let gpu_temp = app.snap.gpu.temp;
    let gpu_used = app.snap.gpu.used;
    let gpu_total = app.snap.gpu.total;
    let ram_used = app.snap.ram_used;
    let ram_total = app.snap.ram_total;

    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let view = rect(x, 86.0, w, (a.h - 98.0).max(160.0));

    // Saúde ao vivo & alertas acionáveis (com cache de disco/áudio/DND de 2 s).
    let (sys_free_bytes, auto_duck_count, dnd_deferred_count) = poll_health_cached();
    let game_active = (app.detector.mode == Mode::Game && !app.detector.game_exe.is_empty()).then_some(app.detector.game_exe.as_str());
    let alerts = collect_health_alerts(&app.cfg, cpu_temp, gpu_temp, sys_free_bytes, game_active, auto_duck_count, dnd_deferred_count);
    let health_widths: Vec<f32> = alerts.iter().map(|al| Ui::pill_chip_raw_w(&al.label)).collect();
    let (health_coords, health_inner_h) = layout_chip_rows(&health_widths, (w - 24.0).max(120.0), 8.0, 26.0, 6.0);
    let health_card_h = health_inner_h + 14.0;

    // Atalhos fixados persistidos em `<data_dir>\home_ext.json`.
    let (ext_snapshot, customize_pins) = HOME_STATE.with(|st| {
        let mut st = st.borrow_mut();
        let ext = Rc::clone(st.ext.get_or_insert_with(|| Rc::new(load_home_ext_from(&home_ext_path()))));
        (ext, st.customize_pins)
    });
    let visible_pins: Vec<Page> = pinned_pages(&ext_snapshot)
        .into_iter()
        .filter(|&p| shown(&app.cfg, p))
        .collect();
    let pin_labels: Vec<(Page, Cow<'static, str>)> = visible_pins
        .iter()
        .map(|&p| (p, crate::i18n::tr(nav_label(p))))
        .collect();
    let pin_widths: Vec<f32> = pin_labels.iter().map(|(_, lbl)| Ui::pill_chip_raw_w(lbl)).collect();
    let (pin_coords, pin_rows_h) = if pin_widths.is_empty() {
        (Vec::new(), 26.0)
    } else {
        layout_chip_rows(&pin_widths, w, 8.0, 28.0, 6.0)
    };

    let avail_modules: Vec<(Page, Cow<'static, str>)> = if customize_pins {
        PINNABLE_KEYS
            .iter()
            .map(|&(p, _)| p)
            .filter(|&p| shown(&app.cfg, p))
            .map(|p| (p, crate::i18n::tr(nav_label(p))))
            .collect()
    } else {
        Vec::new()
    };
    let avail_widths: Vec<f32> = avail_modules.iter().map(|(_, lbl)| Ui::pill_chip_raw_w(lbl)).collect();
    let (avail_coords, avail_rows_h) = if customize_pins && !avail_widths.is_empty() {
        layout_chip_rows(&avail_widths, (w - 24.0).max(120.0), 8.0, 26.0, 6.0)
    } else {
        (Vec::new(), 0.0)
    };
    let picker_h = if customize_pins && !avail_modules.is_empty() { avail_rows_h + 36.0 } else { 0.0 };
    let pins_section_h = 30.0 + pin_rows_h + if picker_h > 0.0 { 10.0 + picker_h } else { 0.0 } + 14.0;

    // Interruptores rápidos disponíveis conforme os módulos habilitados.
    let mut toggles: Vec<(&str, &str, &str, bool)> = Vec::new();
    if is_on(&app.cfg, Page::Energy) {
        toggles.push(("h-sw-auto", "Troca automática", "Alterna energia entre repouso e jogo", app.cfg.power_auto));
    }
    if is_on(&app.cfg, Page::Meter) {
        toggles.push(("h-sw-hdr", "HDR automático", "Liga o HDR ao abrir jogos", app.cfg.meter_hdr != 0));
    }
    if is_on(&app.cfg, Page::Widget) {
        toggles.push(("h-sw-wid", "Widget na tela", "Uso, temperatura e plano por cima de tudo", app.widget.visible));
    }
    if is_on(&app.cfg, Page::Controllers) {
        toggles.push(("h-sw-desk", "Controle como mouse", "Ativa o perfil Desktop fora de jogos", app.cfg.pad_desktop));
        toggles.push(("h-sw-xbox", "Ponte Xbox", "Entrega controle virtual aos jogos", app.cfg.pad_xbox));
    }
    if is_on(&app.cfg, Page::Copies) {
        toggles.push(("h-sw-paste", "Cópia do Prisma", "Ctrl+V no Explorador com pausa e fila", app.cfg.paste_key));
    }

    let sw_cols = if w < 760.0 { 2 } else { 3 };
    let sw_rows = toggles.len().div_ceil(sw_cols);
    let sw_h = if sw_rows == 0 { 0.0 } else { 30.0 + sw_rows as f32 * 72.0 + 14.0 };
    let total_h = 94.0 + 10.0 + health_card_h + 14.0 + 126.0 + 16.0 + pins_section_h + sw_h + 30.0 + 106.0 + 12.0;

    ui.begin_scroll("home-scroll", view, total_h);
    let mut y = view.y;

    // 1. Cartão Hero ao vivo (estado de energia + jogo em foco + ações rápidas)
    let hero = rect(x, y, w, 94.0);
    let plan_name = app
        .plans
        .iter()
        .find(|p| p.id == app.active_plan)
        .map(|p| p.name.clone())
        .unwrap_or_else(|| crate::i18n::tr("Plano ativo").into_owned());
    let (hero_title, hero_sub, state_col) = match app.detector.mode {
        Mode::Game => (
            format!("{} · {}", app_name(&app.detector.game_exe), crate::i18n::tr("Modo jogo ativo")),
            format!("GPU {:.0}% · CPU {:.0}%", gpu_util, cpu),
            WARN,
        ),
        Mode::Load => (
            crate::i18n::tr("Carga alta detectada").into_owned(),
            format!("CPU {:.0}% · GPU {:.0}%", cpu, gpu_util),
            ACCENT,
        ),
        Mode::Rest => (
            crate::i18n::tr("Computador estável · Em repouso").into_owned(),
            crate::i18n::tr("Silencioso e frio · alterna para modo jogo automaticamente").into_owned(),
            OK,
        ),
    };
    hero_card(ui, hero, state_col);

    let logo_box = rect(hero.x + 16.0, hero.y + 23.0, 48.0, 48.0);
    ui.c.round(logo_box, 12.0, BG);
    ui.c.round_line(logo_box, 12.0, BORDER2, 1.0);
    ui.c.prism_logo(logo_box.x + 8.0, logo_box.y + 8.0, 32.0);

    let games_on = shown(&app.cfg, Page::Games);
    let energy_on = shown(&app.cfg, Page::Energy);
    let mut hrx = hero.right() - 16.0;
    if games_on {
        hrx -= 110.0;
        if ui.button("home-games", rect(hrx, hero.y + 28.0, 110.0, 38.0), "Jogos", false) {
            app.page = Page::Games;
            app.refresh_page();
            ui.s.needs_redraw = true;
        }
        hrx -= 10.0;
    }
    if energy_on {
        hrx -= 108.0;
        if ui.button("home-energy", rect(hrx, hero.y + 28.0, 108.0, 38.0), "Energia", false) {
            app.page = Page::Energy;
            app.refresh_page();
            ui.s.needs_redraw = true;
        }
        hrx -= 10.0;
    }

    let hx = logo_box.right() + 14.0;
    let hw = (hrx - hx).max(120.0);
    ui.c.text_fit_raw(rect(hx, hero.y + 16.0, hw, 24.0), &hero_title, 16.5, TEXT, Align::Left, Weight::Semibold);

    // Pílulas de estado e nota ao vivo sob o título do Hero
    let mut bx = hx;
    let by = hero.y + 46.0;
    let max_bx = hx + hw;
    let w1 = (measure_raw(&plan_name, 11.5, Weight::Semibold) + 28.0).max(38.0);
    if bx + w1 <= max_bx {
        bx += ui.badge_dot_raw(bx, by, 22.0, &plan_name, state_col) + 6.0;
    }
    if energy_on {
        let auto_lbl = if app.cfg.power_auto { "Troca automática" } else { "Plano fixo" };
        let tw = (measure(auto_lbl, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
        if bx + tw <= max_bx {
            bx += ui.badge(bx, by, 22.0, auto_lbl, if app.cfg.power_auto { ACCENT } else { MUTED }) + 6.0;
        }
    }
    if is_on(&app.cfg, Page::Meter) && app.cfg.meter_hdr != 0 {
        let tw = (measure("HDR automático", 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
        if bx + tw <= max_bx {
            bx += ui.badge(bx, by, 22.0, "HDR automático", VIOLET) + 6.0;
        }
    }
    let sub_rem = max_bx - bx - 4.0;
    if sub_rem >= 120.0 {
        ui.c.text_fit_raw(rect(bx + 4.0, by, sub_rem, 22.0), &hero_sub, 12.0, MUTED, Align::Left, Weight::Regular);
    }
    y += 94.0 + 10.0;

    // 1b. Faixa de Saúde do Sistema & Alertas Acionáveis
    let health_r = rect(x, y, w, health_card_h);
    ui.card(health_r);
    for (idx, (al, (cx, cy, pw))) in alerts.iter().zip(health_coords.iter()).enumerate() {
        let pr = rect(health_r.x + 12.0 + *cx, health_r.y + 7.0 + *cy, *pw, 26.0);
        let key = match idx {
            0 => "home-hl-0",
            1 => "home-hl-1",
            2 => "home-hl-2",
            3 => "home-hl-3",
            4 => "home-hl-4",
            _ => "home-hl-x",
        };
        if ui.pill_chip_raw(key, pr, &al.label, true, al.color) {
            app.page = al.target;
            app.refresh_page();
            ui.s.needs_redraw = true;
        }
    }
    y += health_card_h + 14.0;

    // 2. Quatro cartões KPI clicáveis com faixa de acento e sparkline sem alocação em heap
    let cw = (w - 36.0) / 4.0;
    let ram_right = crate::i18n::tr(&format!("de {}", fmt_gb(ram_total))).into_owned();
    let vram_right = if gpu_total > 0 {
        crate::i18n::tr(&format!("de {}", fmt_gb(gpu_total))).into_owned()
    } else {
        String::new()
    };
    let cards = [
        (
            "CPU",
            format!("{:.0}", cpu),
            "%",
            if ghz > 0.0 { format!("{:.2} GHz", ghz).replace('.', crate::i18n::comma()) } else { String::new() },
            ACCENT,
            1usize,
        ),
        (
            "GPU",
            format!("{:.0}", gpu_util),
            "%",
            if gpu_temp > 0 { format!("{} °C", gpu_temp) } else { String::new() },
            VIOLET,
            0usize,
        ),
        (
            "RAM",
            format!("{:.1}", ram_used as f64 / (1u64 << 30) as f64).replace('.', crate::i18n::comma()),
            "GB",
            ram_right,
            WARN,
            2usize,
        ),
        (
            "VRAM",
            format!("{:.1}", gpu_used as f64 / (1u64 << 30) as f64).replace('.', crate::i18n::comma()),
            "GB",
            vram_right,
            OK,
            3usize,
        ),
    ];
    const KPI_KEYS: [&str; 4] = ["home-kpi-CPU", "home-kpi-GPU", "home-kpi-RAM", "home-kpi-VRAM"];
    let mut spark_buf = [0.0f32; 64];
    for (i, (name, val, unit, right, base_col, perf_tab)) in cards.iter().enumerate() {
        let r = rect(x + i as f32 * (cw + 12.0), y, cw, 126.0);
        let n = match i {
            0 => fill_spark(&app.snap.hist_cpu, &mut spark_buf),
            1 => fill_spark(&app.snap.hist_gpu, &mut spark_buf),
            2 => fill_spark(&app.snap.hist_ram, &mut spark_buf),
            _ => fill_spark(&app.snap.hist_vram, &mut spark_buf),
        };
        let vals = &spark_buf[..n];
        let hot = vals.last().copied().unwrap_or(0.0) >= 85.0;
        let line_col = if hot { REC } else { *base_col };
        if ui.is_hover(r) {
            ui.card_on(r);
        } else {
            ui.card(r);
        }
        if r.w > 28.0 {
            ui.c.round(rect(r.x + 14.0, r.y + 1.0, (r.w - 28.0).min(42.0), 2.5), 1.25, line_col.alpha(0.75));
        }
        ui.c.text(rect(r.x + 14.0, r.y + 11.0, 64.0, 18.0), name, 12.0, MUTED, Align::Left, Weight::Semibold);
        if !right.is_empty() {
            ui.c.text_fit_raw(rect(r.x + 76.0, r.y + 11.0, (r.w - 90.0).max(20.0), 18.0), right, 12.0, TEXT2, Align::Right, Weight::Regular);
        }
        ui.c.text_raw(rect(r.x + 14.0, r.y + 31.0, r.w - 28.0, 38.0), val, 29.0, TEXT, Align::Left, Weight::Semibold);
        let vw = measure_raw(val, 29.0, Weight::Semibold);
        ui.c.text_raw(rect(r.x + 20.0 + vw, r.y + 42.0, (r.w - 34.0 - vw).max(0.0), 22.0), unit, 13.0, MUTED, Align::Left, Weight::Regular);
        ui.c.sparkline(rect(r.x + 14.0, r.y + 78.0, r.w - 28.0, 36.0), vals, line_col, 1.8);
        if ui.hit_as(KPI_KEYS[i], r, name, crate::ui::a11y::Role::Button, None) && shown(&app.cfg, Page::Performance) {
            app.perf_tab = *perf_tab as u8;
            app.page = Page::Performance;
            app.refresh_page();
            ui.s.needs_redraw = true;
        }
    }
    y += 126.0 + 16.0;

    // 2b. Barra de Favoritos Fixados & Acesso Rápido
    let pins_title = ui_text("Módulos fixados", "Pinned modules", "Módulos fijados");
    let pin_btn_lbl = if customize_pins {
        ui_text("Concluir", "Done", "Listo")
    } else {
        ui_text("+ Fixar", "+ Pin", "+ Fijar")
    };
    let pin_btn_w = Ui::pill_chip_raw_w(&pin_btn_lbl).max(76.0);
    ui.c.text_fit_raw(rect(x, y, (w - pin_btn_w - 12.0).max(120.0), 22.0), &pins_title, 15.0, TEXT, Align::Left, Weight::Semibold);
    if ui.pill_chip_raw("home-pin-edit", rect(x + w - pin_btn_w, y - 2.0, pin_btn_w, 26.0), &pin_btn_lbl, customize_pins, ACCENT) {
        HOME_STATE.with(|st| st.borrow_mut().customize_pins = !customize_pins);
        ui.s.needs_redraw = true;
    }
    y += 30.0;

    if pin_labels.is_empty() {
        let empty_lbl = ui_text(
            "Nenhum módulo fixado — clique em + Fixar para escolher seus atalhos.",
            "No pinned modules — click + Pin to choose your shortcuts.",
            "Ningún módulo fijado — haz clic en + Fijar para elegir tus accesos.",
        );
        ui.c.text_fit_raw(rect(x, y, w, 26.0), &empty_lbl, 12.5, MUTED, Align::Left, Weight::Regular);
    } else {
        for (idx, ((page, lbl), (cx, cy, pw))) in pin_labels.iter().zip(pin_coords.iter()).enumerate() {
            let pr = rect(x + *cx, y + *cy, *pw, 28.0);
            let key = PIN_KEYS.get(idx).copied().unwrap_or("home-pin-x");
            if ui.pill_chip_raw(key, pr, lbl, !customize_pins, ACCENT) {
                if customize_pins {
                    HOME_STATE.with(|st| {
                        let mut st = st.borrow_mut();
                        let rc = st.ext.get_or_insert_with(|| Rc::new(HomeExt::default()));
                        let ext = Rc::make_mut(rc);
                        toggle_pinned_page(ext, *page);
                        let _ = save_home_ext_to(&home_ext_path(), ext);
                    });
                } else {
                    app.page = *page;
                    app.refresh_page();
                }
                ui.s.needs_redraw = true;
            }
        }
    }
    y += pin_rows_h;

    if customize_pins && !avail_modules.is_empty() {
        y += 10.0;
        let picker_r = rect(x, y, w, picker_h);
        ui.card(picker_r);
        let hint = ui_text(
            "Clique para fixar ou remover da barra inicial:",
            "Click to pin or unpin from Home:",
            "Haz clic para fijar o quitar de Inicio:",
        );
        ui.c.text_fit_raw(rect(picker_r.x + 12.0, picker_r.y + 6.0, picker_r.w - 24.0, 16.0), &hint, 11.5, MUTED, Align::Left, Weight::Regular);
        for (idx, ((page, lbl), (cx, cy, pw))) in avail_modules.iter().zip(avail_coords.iter()).enumerate() {
            let is_pinned = page_key(*page).is_some_and(|k| ext_snapshot.pinned.iter().any(|x| x == k));
            let pr = rect(picker_r.x + 12.0 + *cx, picker_r.y + 26.0 + *cy, *pw, 26.0);
            let key = PICK_KEYS.get(idx).copied().unwrap_or("home-pick-x");
            if ui.pill_chip_raw(key, pr, lbl, is_pinned, OK) {
                HOME_STATE.with(|st| {
                    let mut st = st.borrow_mut();
                    let rc = st.ext.get_or_insert_with(|| Rc::new(HomeExt::default()));
                    let ext = Rc::make_mut(rc);
                    toggle_pinned_page(ext, *page);
                    let _ = save_home_ext_to(&home_ext_path(), ext);
                });
                ui.s.needs_redraw = true;
            }
        }
        y += picker_h;
    }
    y += 14.0;

    // 3. Interruptores rápidos (1 clique para recursos reais)
    if !toggles.is_empty() {
        ui.c.text_fit(rect(x, y, w * 0.45, 22.0), "Interruptores rápidos", 15.0, TEXT, Align::Left, Weight::Semibold);
        ui.c.text_fit(
            rect(x + w * 0.45, y, w * 0.55, 22.0),
            "Pressione Ctrl+K para buscar qualquer função",
            12.0,
            MUTED,
            Align::Right,
            Weight::Regular,
        );
        y += 30.0;
        let tw = (w - (sw_cols - 1) as f32 * 12.0) / sw_cols as f32;
        for (i, (key, title, sub, val)) in toggles.into_iter().enumerate() {
            let mut v = val;
            let col = i % sw_cols;
            let row = i / sw_cols;
            let r = rect(x + col as f32 * (tw + 12.0), y + row as f32 * 72.0, tw, 62.0);
            if ui.switch_tile(key, r, title, sub, &mut v) {
                match key {
                    "h-sw-auto" => {
                        app.cfg.power_auto = v;
                        app.cfg.save();
                        if !app.apply_power_choice() {
                            crate::link::options_changed("");
                        }
                    }
                    "h-sw-hdr" => {
                        app.cfg.meter_hdr = if v { 2 } else { 0 };
                        app.cfg.save();
                    }
                    "h-sw-wid" => app.toggle_widget(),
                    "h-sw-desk" => {
                        app.cfg.pad_desktop = v;
                        app.cfg.save();
                        app.apply_pads();
                    }
                    "h-sw-xbox" => {
                        app.cfg.pad_xbox = v;
                        app.cfg.save();
                        app.apply_pads();
                    }
                    "h-sw-paste" => app.set_paste_key(v),
                    _ => {}
                }
                ui.s.needs_redraw = true;
            }
        }
        y += sw_rows as f32 * 72.0 + 14.0;
    }

    // 4. Jogos recentes / módulos de destaque (com cache de 2 s + geração de config/info)
    let top_games = get_top_games(app, games_on);
    let games_sub = if top_games.is_empty() {
        "Nenhum jogo ajustado ainda — atalhos principais"
    } else {
        "Top 3 jogos com perfis ativos"
    };
    ui.c.text_fit(rect(x, y, w * 0.45, 22.0), "Jogos e acessos rápidos", 15.0, TEXT, Align::Left, Weight::Semibold);
    ui.c.text_fit(rect(x + w * 0.45, y, w * 0.55, 22.0), games_sub, 12.0, MUTED, Align::Right, Weight::Regular);
    y += 30.0;

    let card_w = (w - 24.0) / 3.0;
    let fallbacks: Vec<(Page, &str, &str, Color)> = [
        (Page::Meter, "Medidor", "FPS, Limitador 2.0, Reflex e Radar de engasgos.", ACCENT),
        (Page::Shaders, "Shaders", "Filtros CRT e nitidez em tempo real.", VIOLET),
        (Page::Diag, "Diagnóstico", "Varredura de discos, GPU, boot e memória.", OK),
        (Page::Nvidia, "Driver NVIDIA", "Cache de shaders, VRR LFC e perfis por jogo.", WARN),
    ]
    .into_iter()
    .filter(|(p, _, _, _)| shown(&app.cfg, *p))
    .collect();
    let mut fb_iter = fallbacks.into_iter();
    const GAME_KEYS: [&str; 3] = ["home-g-0", "home-g-1", "home-g-2"];
    const FB_KEYS: [&str; 3] = ["home-fb-0", "home-fb-1", "home-fb-2"];

    for slot in 0..3 {
        let r = rect(x + slot as f32 * (card_w + 12.0), y, card_w, 106.0);
        if let Some(cg) = top_games.get(slot) {
            let g = &cg.row;
            if ui.is_hover(r) {
                ui.card_on(r);
            } else {
                ui.card(r);
            }
            let ib = rect(r.x + 14.0, r.y + 13.0, 34.0, 34.0);
            ui.c.round(ib, 9.0, CARD2);
            ui.c.round_line(ib, 9.0, BORDER, 1.0);
            ui.file_icon(&g.path, &g.exe, rect(ib.x + 5.0, ib.y + 5.0, 24.0, 24.0));
            ui.c.text_fit_raw(rect(r.x + 58.0, r.y + 12.0, r.w - 72.0, 20.0), &g.name, 14.0, TEXT, Align::Left, Weight::Semibold);
            ui.c.text_fit_raw(rect(r.x + 58.0, r.y + 32.0, r.w - 72.0, 16.0), &g.exe, 11.5, MUTED, Align::Left, Weight::Regular);
            let mut tx = r.x + 14.0;
            if let Some(eng) = cg.engine_badge.as_deref() {
                let tw = (measure_raw(eng, 11.5, Weight::Semibold) + 18.0).max(28.0);
                if tx + tw <= r.right() - 12.0 {
                    tx += ui.badge_raw(tx, r.bottom() - 34.0, 22.0, eng, VIOLET) + 5.0;
                }
            }
            let tags = [
                (gm::METER, "Medidor", ACCENT),
                (gm::HDR, "HDR", VIOLET),
                (gm::SHADER, "Shader", VIOLET),
                (gm::ENERGY, "Energia", WARN),
                (gm::SOUND, "Som", OK),
                (gm::PAD, "Controle", ACCENT),
                (gm::NVIDIA, "NVIDIA", OK),
            ];
            for (bit, label, col) in tags {
                if g.funcs & bit == 0 {
                    continue;
                }
                let tw = (measure(label, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
                if tx + tw > r.right() - 12.0 {
                    break;
                }
                tx += ui.badge(tx, r.bottom() - 34.0, 22.0, label, col) + 5.0;
            }
            if ui.hit_as(GAME_KEYS[slot], r, &g.name, crate::ui::a11y::Role::Button, None) {
                app.page = Page::Games;
                crate::pages::games::open_row(app, g);
                ui.s.needs_redraw = true;
            }
        } else if let Some((page, title, desc, col)) = fb_iter.next() {
            if ui.is_hover(r) {
                ui.card_on(r);
            } else {
                ui.card(r);
            }
            let icon = NAV.iter().find(|n| n.0 == page).map_or(ICON_ADJ, |n| n.2);
            let ib = rect(r.x + 14.0, r.y + 13.0, 34.0, 34.0);
            ui.c.round(ib, 9.0, col.alpha(0.14));
            ui.c.round_line(ib, 9.0, col.alpha(0.32), 1.0);
            ui.c.icon(ib.x + 8.0, ib.y + 8.0, 18.0, icon, col);
            ui.c.text_fit(rect(r.x + 58.0, r.y + 18.0, r.w - 72.0, 22.0), title, 14.5, TEXT, Align::Left, Weight::Semibold);
            ui.c.text_wrap(rect(r.x + 14.0, r.y + 54.0, r.w - 28.0, 44.0), desc, 12.0, MUTED, Weight::Regular);
            let fb_name = crate::i18n::tr(title);
            if ui.hit_as(FB_KEYS[slot], r, &fb_name, crate::ui::a11y::Role::Button, None) {
                app.page = page;
                app.refresh_page();
                ui.s.needs_redraw = true;
            }
        }
    }

    ui.end_scroll();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_ext_round_trip_handles_bom_and_invalid_entries() {
        let dir = std::env::temp_dir().join(format!("prisma-home-ext-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("home_ext.json");

        let mut ext = HomeExt::default();
        assert_eq!(pinned_pages(&ext), DEFAULT_PINNED.to_vec());
        assert!(!toggle_pinned_page(&mut ext, Page::Games));
        assert!(toggle_pinned_page(&mut ext, Page::Diag));
        save_home_ext_to(&path, &ext).unwrap();

        let raw = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, format!("\u{feff}{raw}")).unwrap();
        let loaded = load_home_ext_from(&path);
        assert_eq!(loaded, ext);
        assert!(pinned_pages(&loaded).contains(&Page::Diag));
        assert!(!pinned_pages(&loaded).contains(&Page::Games));

        std::fs::write(&path, "\u{feff}{\"pinned\":[\"monitor\",\"unknown_page\",\"MONITOR\",\"reminders\"]}").unwrap();
        let deduped = load_home_ext_from(&path);
        assert_eq!(pinned_pages(&deduped), vec![Page::Monitor, Page::Reminders]);

        std::fs::write(&path, "{not valid json").unwrap();
        assert_eq!(pinned_pages(&load_home_ext_from(&path)), DEFAULT_PINNED.to_vec());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sparkline_fill_caps_at_buffer_and_keeps_tail() {
        let hist: VecDeque<f32> = (0..100).map(|i| i as f32).collect();
        let mut buf = [0.0f32; 64];
        let n = fill_spark(&hist, &mut buf);
        assert_eq!(n, 64);
        assert_eq!(buf[0], 36.0);
        assert_eq!(buf[63], 99.0);
    }

    #[test]
    fn health_alerts_surface_conditions_and_calm_fallback() {
        let cfg = crate::config::Config::default();
        let calm = collect_health_alerts(&cfg, Some(52.0), 60, Some(100 * (1u64 << 30)), None, 0, 0);
        assert_eq!(calm.len(), 1);
        assert_eq!(calm[0].color, OK);

        let hot = collect_health_alerts(&cfg, Some(88.0), 86, Some(8 * (1u64 << 30)), Some("game.exe"), 2, 3);
        assert_eq!(hot.len(), 6);
        assert_eq!(hot[0].target, Page::Energy);
        assert_eq!(hot[1].target, Page::Energy);
        assert_eq!(hot[2].target, Page::Storage);
        assert_eq!(hot[3].target, Page::Games);
        assert_eq!(hot[4].target, Page::Volume);
        assert_eq!(hot[5].target, Page::Reminders);
    }
}

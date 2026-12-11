use super::picker::{self, Target};
use super::*;
use crate::config::Defaults;
use crate::meter;

const ROW: f32 = 56.0;
const ROW_NARROW: f32 = 112.0;
/// Largura dos controles de cada jogo e o mínimo que sobra para o nome ao lado deles.
const CONTROLS_W: f32 = 848.0;
/// A escolha do plano de energia, à esquerda das outras (ou na linha do nome, sem espaço).
const POWER_W: f32 = 200.0;
const NAME_MIN: f32 = 250.0;
/// Dias sem abrir que tiram um jogo da lista (0: nunca).
const HIDE_DAYS: [u32; 6] = [0, 7, 14, 30, 60, 90];
/// Mostra também os jogos que saíram da lista por falta de uso.
static SHOW_IDLE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Os jogos que aparecem na lista, pela posição na configuração.
fn shown(app: &App) -> Vec<usize> {
    let (days, day) = (app.cfg.meter_hide_days, crate::config::today());
    let all = SHOW_IDLE.load(std::sync::atomic::Ordering::Relaxed);
    (0..app.cfg.meter_games.len()).filter(|&i| all || !app.cfg.meter_games[i].idle(days, day)).collect()
}
/// Minutos do registro sendo digitados.
static LOG_FIELD: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

const COMPACT_ITEMS: [(&str, u32); 4] = [
    ("RAM", meter::COMPACT_RAM),
    ("Temperatura da CPU", meter::COMPACT_CPU_TEMP),
    ("Temperatura da GPU", meter::COMPACT_GPU_TEMP),
    ("Plano de energia", meter::COMPACT_POWER),
];

const ITEMS: [(&str, u32); 16] = [
    ("FPS e médias", meter::ITEM_FPS),
    ("Frame time", meter::ITEM_FRAME),
    ("Latência do PC", meter::ITEM_LATENCY),
    ("Limitador", meter::ITEM_LIMIT),
    ("Upscaling", meter::ITEM_UPSCALE),
    ("Geração de quadros", meter::ITEM_GEN),
    ("Reflex", meter::ITEM_REFLEX),
    ("HDR", meter::ITEM_HDR),
    ("CPU por núcleo", meter::ITEM_CPU),
    ("GPU", meter::ITEM_GPU),
    ("VRAM e RAM", meter::ITEM_MEM),
    ("Disco e rede", meter::ITEM_IO),
    ("Modo de exibição", meter::ITEM_MODE),
    ("Tempo de jogo", meter::ITEM_TIME),
    ("Registro de dados", meter::ITEM_LOG),
    ("Plano de energia", meter::ITEM_POWER),
];

fn opts(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn general(ui: &mut Ui, app: &mut App, r: Rect) {
    ui.card_hero(r);
    let mut bx = r.right() - 16.0;
    let pawn_ok = pawnio_installed();
    let pawn_lbl = format!("PawnIO: {}", crate::i18n::tr(if pawn_ok { "Instalado" } else { "Não instalado" }));
    let pw = (crate::ui::gfx::measure_raw(&pawn_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
    if bx - pw > r.x + 120.0 {
        bx -= pw;
        ui.badge_raw(bx, r.y + 11.0, 22.0, &pawn_lbl, if pawn_ok { OK } else { WARN });
        bx -= 6.0;
    }
    let (hdr_lbl, hdr_col) = if app.cfg.meter_hdr != 0 { ("HDR automático", VIOLET) } else { ("HDR desligado", MUTED) };
    let hw = (crate::ui::gfx::measure_raw(&crate::i18n::tr(hdr_lbl), 11.5, Weight::Semibold) + 18.0).max(28.0);
    if bx - hw > r.x + 120.0 {
        bx -= hw;
        ui.badge(bx, r.y + 11.0, 22.0, hdr_lbl, hdr_col);
        bx -= 6.0;
    }
    if !app.meter.session.exe.is_empty() {
        let gname = app_name(&app.meter.session.exe);
        let gw = (crate::ui::gfx::measure_raw(gname, 11.5, Weight::Semibold) + 18.0).max(28.0);
        if bx - gw > r.x + 120.0 {
            bx -= gw;
            ui.badge_raw(bx, r.y + 11.0, 22.0, gname, ACCENT);
            bx -= 6.0;
        }
    }
    ui.title(rect(r.x + 16.0, r.y + 12.0, (bx - (r.x + 16.0) - 8.0).max(60.0), 22.0), "Geral");

    let (x, w) = (r.x + 16.0, (r.w - 56.0) / 3.0);
    let mut changed = false;
    let top = r.y + 42.0;
    ui.label(rect(x, top, w, 18.0), "HDR automático", TEXT2);
    let hdr_r = rect(x, top + 22.0, w, 40.0);
    ui.c.text_wrap(
        rect(x, top + 70.0, w, 104.0),
        "Liga o HDR do Windows quando o jogo abre e desliga quando ele fecha. Se o HDR já estava ligado, ele continua ligado. Em Todos, vale para todo jogo que o modo jogo do Energia reconhece; Não ligar, na lista, tira um jogo. O medidor só aparece pelo atalho.",
        12.0,
        MUTED,
        Weight::Regular,
    );

    let kx = x + w + 12.0;
    let keys: [(&str, &str, u8); 3] = [("mt-k1", "Mostrar compacto", 0), ("mt-k2", "Mostrar completo", 1), ("mt-k3", "Esconder tudo", 2)];
    let mut hk = false;
    for (i, (key, name, which)) in keys.iter().enumerate() {
        let y = top + i as f32 * 60.0;
        ui.label(rect(kx, y, w, 18.0), name, TEXT2);
        let target = match which {
            0 => &mut app.cfg.hk_meter_compact,
            1 => &mut app.cfg.hk_meter_full,
            _ => &mut app.cfg.hk_meter_off,
        };
        hk |= ui.hotkey(key, rect(kx, y + 20.0, w, 36.0), target);
    }

    let ox = kx + w + 12.0;
    ui.label(rect(ox, top, w, 18.0), "Opacidade do compacto", TEXT2);
    changed |= ui.stepper("mt-o1", rect(ox, top + 22.0, w, 36.0), &mut app.cfg.meter_op_compact, (20, 100), 4, "%");
    ui.label(rect(ox, top + 74.0, w, 18.0), "Opacidade do completo", TEXT2);
    changed |= ui.stepper("mt-o2", rect(ox, top + 96.0, w, 36.0), &mut app.cfg.meter_op_full, (20, 100), 4, "%");
    ui.label(rect(x, top + 184.0, w, 18.0), "Posição do compacto", TEXT2);
    let mut s = app.cfg.meter_pos_compact as usize;
    if ui.select("mt-pc", rect(x, top + 206.0, w, 40.0), &opts(&["Superior esquerdo", "Superior centro", "Superior direito"]), &mut s) {
        app.cfg.meter_pos_compact = s as u8;
        changed = true;
    }
    ui.label(rect(kx, top + 184.0, w, 18.0), "Posição do completo", TEXT2);
    let mut s = app.cfg.meter_pos_full as usize;
    if ui.select("mt-pf", rect(kx, top + 206.0, w, 40.0), &opts(&["Lado direito", "Lado esquerdo"]), &mut s) {
        app.cfg.meter_pos_full = s as u8;
        changed = true;
    }
    // Lista por último, para abrir por cima do resto.
    let mut s = app.cfg.meter_hdr as usize;
    if ui.select("mt-hdr", hdr_r, &opts(&["Desligado", "Só na lista", "Todos"]), &mut s) {
        app.cfg.meter_hdr = s as u8;
        changed = true;
    }
    if changed || hk {
        app.cfg.save();
    }
    if hk {
        app.register_hotkeys();
    }
}

fn items(ui: &mut Ui, app: &mut App, r: Rect) {
    ui.card(r);
    ui.title(rect(r.x + 16.0, r.y + 12.0, r.w - 32.0, 22.0), "O que aparece no completo");
    ui.label(rect(r.x + 16.0, r.y + 36.0, r.w - 32.0, 18.0), "Fica em uma coluna. A segunda só abre se não couber na tela.", MUTED);
    let w = (r.w - 32.0) / 4.0;
    let mut changed = false;
    for (i, (name, bit)) in ITEMS.iter().enumerate() {
        let on_rect = rect(r.x + 16.0 + (i % 4) as f32 * w, r.y + 58.0 + (i / 4) as f32 * 38.0, w - 8.0, 36.0);
        let mut on = app.cfg.meter_items & bit != 0;
        if ui.check(&format!("mt-i{i}"), on_rect, name, &mut on) {
            app.cfg.meter_items = if on { app.cfg.meter_items | bit } else { app.cfg.meter_items & !bit };
            changed = true;
        }
    }
    // A mais na barra compacta.
    let y = r.y + 58.0 + 4.0 * 38.0 + 4.0;
    ui.label(rect(r.x + 16.0, y, r.w - 32.0, 18.0), "A mais na barra compacta", TEXT2);
    for (i, (name, bit)) in COMPACT_ITEMS.iter().enumerate() {
        let on_rect = rect(r.x + 16.0 + i as f32 * w, y + 22.0, w - 8.0, 36.0);
        let mut on = app.cfg.meter_compact & bit != 0;
        if ui.check(&format!("mt-c{i}"), on_rect, name, &mut on) {
            app.cfg.meter_compact = if on { app.cfg.meter_compact | bit } else { app.cfg.meter_compact & !bit };
            changed = true;
        }
    }
    pawnio_row(ui, rect(r.x + 16.0, y + 66.0, r.w - 32.0, 46.0));
    if changed {
        app.cfg.save();
    }
}

/// O PawnIO está instalado? Perguntar abre o dispositivo: no máximo a cada 5 segundos.
pub(super) fn pawnio_installed() -> bool {
    static SEEN: std::sync::Mutex<Option<(std::time::Instant, bool)>> = std::sync::Mutex::new(None);
    let mut g = SEEN.lock().unwrap();
    if g.as_ref().map_or(true, |s| s.0.elapsed().as_secs() >= 5) {
        *g = Some((std::time::Instant::now(), crate::sys::cputemp::installed()));
    }
    g.as_ref().is_some_and(|s| s.1)
}

/// Temperatura da CPU: o driver PawnIO, e o botão que instala ele.
pub(super) fn pawnio_row(ui: &mut Ui, r: Rect) {
    use crate::sys::cputemp::setup::{self, STATE};
    let state = STATE.load(std::sync::atomic::Ordering::Relaxed);
    let bw = 180.0;
    let installed = pawnio_installed();
    let (badge_lbl, badge_col) = match state {
        setup::DOWNLOADING | setup::RUNNING => ("Baixando", ACCENT),
        setup::FAILED => ("Erro", WARN),
        _ if installed => ("Instalado", OK),
        _ => ("Não instalado", WARN),
    };
    let text = match state {
        setup::DOWNLOADING => crate::i18n::tr("Baixando o instalador oficial do PawnIO…").into_owned(),
        setup::RUNNING => crate::i18n::tr("Siga o instalador do PawnIO. O Prisma confere quando ele fechar.").into_owned(),
        setup::FAILED => format!("{} {}", crate::i18n::tr("O PawnIO não foi instalado:"), crate::i18n::tr(&setup::ERROR.lock().unwrap())),
        _ if installed => crate::i18n::tr("Temperatura da CPU pelo PawnIO, um driver gratuito e aberto. Instalado.").into_owned(),
        _ => crate::i18n::tr("A temperatura da CPU precisa do PawnIO, um driver gratuito e aberto, como o do Steam. O Prisma baixa o instalador oficial e confere a assinatura.").into_owned(),
    };
    let busy = matches!(state, setup::DOWNLOADING | setup::RUNNING);
    let offer = !busy && !installed;
    let tw = if offer { r.w - bw - 12.0 } else { r.w };
    let b_w = ui.badge(r.x, r.y + 6.0, 22.0, badge_lbl, badge_col);
    ui.c.text_wrap(rect(r.x + b_w + 10.0, r.y + 4.0, (tw - b_w - 10.0).max(40.0), r.h - 4.0), &text, 12.0, if state == setup::FAILED { WARN } else { MUTED }, Weight::Regular);
    if offer && ui.button("mt-pawnio", rect(r.right() - bw, r.y + 4.0, bw, 36.0), "Instalar PawnIO", false) {
        ui.ask("mt-pawnio", "Instalar o PawnIO?", "O PawnIO é um driver gratuito e de código aberto, assinado pela Microsoft, que lê sensores do processador. O Prisma baixa o instalador oficial (pawnio.eu), confere a assinatura e abre ele para você aceitar. Para tirar depois, use Aplicativos instalados do Windows.");
    }
    if ui.answered("mt-pawnio") {
        setup::start();
    }
}

fn limiter(ui: &mut Ui, app: &mut App, r: Rect) {
    ui.card_on(r);
    let mut bx = r.right() - 16.0;
    let ac_any = app.meter.session.anti_cheat || app.cfg.meter_games.iter().any(|g| crate::meter::anti_cheat(&g.path));
    let dyn_any = app.cfg.meter_games.iter().any(|g| g.limit_mode == 3);
    let inj_any = app.cfg.meter_games.iter().any(|g| !crate::meter::anti_cheat(&g.path) && crate::meter::uses_injection(g) && g.limit_mode != 0);
    let active_any = app.cfg.meter_games.iter().any(|g| g.limit_mode != 0);
    let (st_lbl, st_col) = if active_any { ("Ativo", OK) } else { ("Desligado", MUTED) };
    let sw0 = (crate::ui::gfx::measure_raw(&crate::i18n::tr(st_lbl), 11.5, Weight::Semibold) + 18.0).max(28.0);
    if bx - sw0 > r.x + 220.0 {
        bx -= sw0;
        ui.badge(bx, r.y + 11.0, 22.0, st_lbl, st_col);
        bx -= 6.0;
    }
    if dyn_any {
        let dw = (crate::ui::gfx::measure_raw(&crate::i18n::tr("Dinâmico"), 11.5, Weight::Semibold) + 18.0).max(28.0);
        if bx - dw > r.x + 220.0 {
            bx -= dw;
            ui.badge(bx, r.y + 11.0, 22.0, "Dinâmico", VIOLET);
            bx -= 6.0;
        }
    }
    if inj_any {
        let iw = (crate::ui::gfx::measure_raw(&crate::i18n::tr("Injeção"), 11.5, Weight::Semibold) + 18.0).max(28.0);
        if bx - iw > r.x + 220.0 {
            bx -= iw;
            ui.badge(bx, r.y + 11.0, 22.0, "Injeção", ACCENT);
            bx -= 6.0;
        }
    }
    if ac_any {
        let aw = (crate::ui::gfx::measure_raw(&crate::i18n::tr("Anti-cheat"), 11.5, Weight::Semibold) + 18.0).max(28.0);
        if bx - aw > r.x + 220.0 {
            bx -= aw;
            ui.badge(bx, r.y + 11.0, 22.0, "Anti-cheat", WARN);
            bx -= 6.0;
        }
    }
    ui.title(rect(r.x + 16.0, r.y + 12.0, (bx - (r.x + 16.0) - 8.0).max(120.0), 22.0), "Limitador durante o jogo");
    ui.label(rect(r.x + 16.0, r.y + 38.0, r.w - 32.0, 18.0), "Com o jogo aberto, estes atalhos mudam o limite dele, e o medidor completo mostra o resultado.", MUTED);
    let (x, w) = (r.x + 16.0, (r.w - 68.0) / 4.0);
    let keys: [(&str, &str, u8); 4] = [("mt-k8", "Controles no medidor", 3), ("mt-k4", "Trocar o modo", 0), ("mt-k5", "Aumentar o limite", 1), ("mt-k6", "Diminuir o limite", 2)];
    let mut hk = false;
    for (i, (key, name, which)) in keys.iter().enumerate() {
        let kx = x + i as f32 * (w + 12.0);
        ui.label(rect(kx, r.y + 64.0, w, 18.0), name, TEXT2);
        let target = match which {
            0 => &mut app.cfg.hk_limit_toggle,
            1 => &mut app.cfg.hk_limit_up,
            2 => &mut app.cfg.hk_limit_down,
            _ => &mut app.cfg.hk_meter_keys,
        };
        hk |= ui.hotkey(key, rect(kx, r.y + 84.0, w, 36.0), target);
    }
    ui.label(rect(r.x + 16.0, r.y + 128.0, r.w - 32.0, 18.0), "A injeção muda o limite na hora. Se falhar ou houver anti-cheat, ele vai para o driver e vale ao reabrir o jogo.", MUTED);
    // Padrão: o completo aceita o mouse com o cursor em cima dele, e o jogo segue com o controle.
    if ui.switch("mt-needkey", rect(r.x + 16.0, r.y + 154.0, r.w - 32.0, 32.0), "Mexer no medidor completo só depois do atalho Controles no medidor", &mut app.cfg.meter_need_key) {
        app.cfg.save();
    }
    if hk {
        app.cfg.save();
        app.register_hotkeys();
    }
}

fn log(ui: &mut Ui, app: &mut App, r: Rect) {
    ui.card(r);
    ui.title(rect(r.x + 16.0, r.y + 12.0, r.w - 32.0, 22.0), "Registro de dados");
    ui.label(rect(r.x + 16.0, r.y + 36.0, r.w - 32.0, 18.0), "Grava cada quadro, cada segundo e a CPU de cada thread do jogo, para estudar desempenho. Só roda se você ligar.", MUTED);
    let (x, w) = (r.x + 16.0, (r.w - 56.0) / 3.0);
    let mut changed = false;
    ui.label(rect(x, r.y + 62.0, w, 18.0), "Minutos de jogo gravados (0 é sem limite)", TEXT2);
    {
        let mut guard = LOG_FIELD.lock().unwrap();
        let field = guard.get_or_insert_with(|| app.cfg.meter_log_min.to_string());
        field.retain(|c| c.is_ascii_digit());
        field.truncate(4);
        ui.search("mt-ltime", rect(x, r.y + 82.0, w, 36.0), field, "5");
        let min = if field.is_empty() { 5 } else { field.parse().unwrap_or(5) };
        if min != app.cfg.meter_log_min {
            app.cfg.meter_log_min = min;
            changed = true;
        }
    }
    let kx = x + w + 12.0;
    ui.label(rect(kx, r.y + 62.0, w, 18.0), "Ligar e desligar", TEXT2);
    let hk = ui.hotkey("mt-k7", rect(kx, r.y + 82.0, w, 36.0), &mut app.cfg.hk_log);
    let bx = kx + w + 12.0;
    let bw = (w - 8.0) / 2.0;
    let recording = app.meter.log.is_some();
    let game = !app.meter.session.exe.is_empty();
    if ui.button_ex("mt-lgo", rect(bx, r.y + 82.0, bw, 36.0), if recording { "Parar" } else { "Iniciar" }, true, game || recording) {
        app.meter_log();
    }
    if ui.button("mt-lopen", rect(bx + bw + 8.0, r.y + 82.0, bw, 36.0), "Abrir pasta", false) {
        let dir = crate::sys::gamelog::root();
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::process::Command::new(crate::sys::system_tool("explorer")).arg(&dir).spawn();
    }
    changed |= ui.check("mt-lauto", rect(x, r.y + 126.0, w * 2.0, 32.0), "Começar sozinho quando um jogo abrir", &mut app.cfg.meter_log_auto);
    let status = if recording { "Gravando" } else if game { "Pronto para gravar" } else { "Abra um jogo para iniciar" };
    ui.c.text(rect(bx, r.y + 130.0, w, 22.0), status, 12.0, if recording { ACCENT } else { MUTED }, Align::Left, Weight::Regular);
    if changed || hk {
        app.cfg.save();
    }
    if hk {
        app.register_hotkeys();
    }
}

/// Em janela estreita, o nome vai para cima dos controles.
fn is_narrow(w: f32) -> bool {
    w - CONTROLS_W - POWER_W - 12.0 < NAME_MIN
}

fn games(ui: &mut Ui, app: &mut App, r: Rect) {
    ui.card(r);
    ui.title(rect(r.x + 16.0, r.y + 12.0, 120.0, 22.0), "Jogos");
    picker::add_button(ui, app, rect(r.right() - 124.0, r.y + 8.0, 108.0, 32.0), Target::MeterGame);
    // Jogo parado há tantos dias sai da lista; as escolhas dele ficam e voltam quando ele abre.
    let hide_w = 150.0;
    let hide_label = "Tirar da lista sem abrir há";
    let label_w = crate::ui::gfx::measure(&crate::i18n::tr(hide_label), 13.0, Weight::Regular, None).0 + 12.0;
    let hide_r = rect(r.right() - 124.0 - 12.0 - hide_w, r.y + 8.0, hide_w, 32.0);
    let wide = hide_r.x - label_w > r.x + 140.0;
    if wide {
        ui.c.text(rect(hide_r.x - label_w, r.y + 8.0, label_w - 8.0, 32.0), hide_label, 13.0, TEXT2, Align::Right, Weight::Regular);
    }
    let day_names: Vec<String> = HIDE_DAYS
        .iter()
        .map(|d| if *d == 0 { crate::i18n::tr("Nunca tirar").into_owned() } else { crate::i18n::tr("{} dias").replace("{}", &d.to_string()) })
        .collect();
    let mut s = HIDE_DAYS.iter().position(|d| *d == app.cfg.meter_hide_days).unwrap_or(0);
    if ui.select("mt-hide", hide_r, &day_names, &mut s) {
        app.cfg.meter_hide_days = HIDE_DAYS[s];
        app.cfg.save();
    }
    // As colunas dos controles pedem CONTROLS_W: em janela mais estreita, a lista rola para os lados
    // (o título e os botões de cima ficam parados) e o resto é desenhado numa largura só dela.
    let bar = if r.w < CONTROLS_W + 16.0 { 12.0 } else { 0.0 };
    let view = rect(r.x, r.y + 40.0, r.w, r.h - 40.0 - bar);
    let r = rect(r.x, r.y, r.w.max(CONTROLS_W + 16.0), r.h);
    ui.begin_hscroll("mt-games-h", view, r.w);
    let list = shown(app);
    let idle = app.cfg.meter_games.len() - list.len();
    let all = SHOW_IDLE.load(std::sync::atomic::Ordering::Relaxed);
    let (power_x, view_x, limit_x, fps_x, how_x, unit_x, hdr_x, preset_x) =
        (r.right() - CONTROLS_W - POWER_W - 12.0, r.right() - CONTROLS_W, r.right() - 730.0, r.right() - 602.0, r.right() - 494.0, r.right() - 392.0, r.right() - 274.0, r.right() - 156.0);
    let mut y = r.y + 46.0;
    // Quantos saíram da lista, e o botão para ver todos.
    if idle > 0 || (all && app.cfg.meter_hide_days > 0) {
        let text = if all { crate::i18n::tr("Mostrando também os jogos parados.").into_owned() } else { crate::i18n::tr("Fora da lista por falta de uso: {}. Voltam ao abrir.").replace("{}", &idle.to_string()) };
        let bw = (crate::ui::gfx::measure(&crate::i18n::tr("Esconder parados"), 13.0, Weight::Semibold, None).0.max(crate::ui::gfx::measure(&crate::i18n::tr("Mostrar todos"), 13.0, Weight::Semibold, None).0)) + 28.0;
        ui.c.text(rect(r.x + 16.0, y, r.w - bw - 44.0, 30.0), &text, 12.0, MUTED, Align::Left, Weight::Regular);
        if ui.button("mt-idle", rect(r.right() - 16.0 - bw, y, bw, 30.0), if all { "Esconder parados" } else { "Mostrar todos" }, false) {
            SHOW_IDLE.store(!all, std::sync::atomic::Ordering::Relaxed);
        }
        y += 34.0;
    }
    let narrow = is_narrow(r.w);
    let row_h = if narrow { ROW_NARROW } else { ROW };
    let heads = |ui: &mut Ui, y: f32| {
        for (x, name) in [(view_x, "Auto HDR"), (limit_x, "Limitador"), (fps_x, "FPS"), (how_x, "Método"), (unit_x, "Limitando"), (hdr_x, "HDR"), (preset_x, "Perfil DLSS")] {
            ui.c.text(rect(x, y, 104.0, 18.0), name, 12.0, MUTED, Align::Left, Weight::Regular);
        }
    };
    if !narrow {
        heads(ui, y);
        ui.c.text(rect(power_x, y, POWER_W, 18.0), "Energia", 12.0, MUTED, Align::Left, Weight::Regular);
    }
    let cap = crate::meter::first_limit(app.refresh_hz());
    let (mut remove, mut limit, mut preset, mut changed, mut blocked, mut auto_hdr) = (None, None, None, false, false, None);
    if app.cfg.meter_games.is_empty() {
        ui.c.text(rect(r.x + 16.0, y + 24.0, r.w - 32.0, 22.0), "Nenhum jogo ainda. Use Adicionar.", 13.0, MUTED, Align::Left, Weight::Regular);
    }
    // Plano de energia: nenhum (deixa como está) ou um dos planos do Windows.
    let plans: Vec<(String, String)> = std::iter::once((String::new(), crate::i18n::tr("Não mudar").into_owned())).chain(app.plans.iter().map(|p| (p.id.clone(), p.name.clone()))).collect();
    let plan_names: Vec<String> = plans.iter().map(|p| p.1.clone()).collect();
    let mut power: Option<(usize, String)> = None;
    for (k, &i) in list.iter().enumerate() {
        let top = y + 24.0 + k as f32 * row_h;
        let row_r = rect(r.x + 8.0, top, r.w - 16.0, row_h - 4.0);
        if ui.is_hover(row_r) {
            ui.card_on(row_r);
        } else {
            ui.c.round(row_r, 10.0, CARD2.alpha(0.45));
            ui.c.round_line(row_r, 10.0, BORDER.alpha(0.6), 1.0);
        }
        let g = &mut app.cfg.meter_games[i];
        ui.file_icon(&g.path, &g.exe, rect(r.x + 16.0, top + 13.0, 26.0, 26.0));
        // Sem espaço, o plano de energia vai para a linha do nome, à direita.
        let power_label = crate::ui::gfx::measure("Energia", 12.0, Weight::Regular, None).0 + 8.0;
        let room = if narrow { r.w - 84.0 - POWER_W - power_label } else { power_x - r.x - 64.0 };
        ui.c.text_fit_raw(rect(r.x + 52.0, top + 6.0, room, 22.0), app_name(&g.exe), 14.0, TEXT, Align::Left, Weight::Semibold);
        let protected = crate::meter::anti_cheat(&g.path);
        let uses_inj = !protected && crate::meter::uses_injection(g);
        let mut bx = r.x + 52.0;
        let max_bx = r.x + 52.0 + room;
        let (b_lbl, b_col) = if protected {
            ("Anti-cheat", WARN)
        } else if g.inject_off {
            ("Driver", WARN)
        } else if uses_inj && g.limit_mode != 0 {
            ("Injeção", ACCENT)
        } else if g.limit_mode == 3 {
            ("Dinâmico", VIOLET)
        } else if g.limit_mode != 0 {
            ("Ativo", OK)
        } else {
            ("Desligado", MUTED)
        };
        let bw0 = (crate::ui::gfx::measure_raw(&crate::i18n::tr(b_lbl), 11.5, Weight::Semibold) + 18.0).max(28.0);
        if bx + bw0 <= max_bx {
            bx += ui.badge(bx, top + 29.0, 19.0, b_lbl, b_col) + 6.0;
        }
        if g.limit_mode == 3 && b_lbl != "Dinâmico" {
            let bw1 = (crate::ui::gfx::measure_raw(&crate::i18n::tr("Dinâmico"), 11.5, Weight::Semibold) + 18.0).max(28.0);
            if bx + bw1 <= max_bx {
                bx += ui.badge(bx, top + 29.0, 19.0, "Dinâmico", VIOLET) + 6.0;
            }
        }
        let note_rem = (max_bx - bx).max(0.0);
        if note_rem > 70.0 {
            let note = if protected {
                "Anti-cheat detectado"
            } else if g.inject_off {
                "Limite pelo driver: a injeção falhou"
            } else {
                "Nenhum anti-cheat detectado"
            };
            ui.c.text_fit(rect(bx, top + 29.0, note_rem, 19.0), note, 12.0, MUTED, Align::Left, Weight::Regular);
        }
        if narrow {
            heads(ui, top + 50.0);
        }
        let controls = if narrow { top + 68.0 } else { top + 8.0 };
        let row = |x: f32, w: f32| rect(x, controls, w, 36.0);
        let mut s = plans.iter().position(|p| p.0.eq_ignore_ascii_case(&g.power)).unwrap_or(0);
        let power_r = if narrow {
            let pr = rect(r.right() - 16.0 - POWER_W, top + 8.0, POWER_W, 36.0);
            ui.c.text(rect(pr.x - power_label, pr.y, power_label - 6.0, 36.0), "Energia", 12.0, MUTED, Align::Right, Weight::Regular);
            pr
        } else {
            row(power_x, POWER_W)
        };
        if ui.select(&format!("mt-e{i}"), power_r, &plan_names, &mut s) {
            power = Some((i, plans[s].0.clone()));
        }
        // A mesma escolha da aba HDR: mudar aqui muda lá.
        use crate::sys::autohdr::{MODES, RTX};
        let modes: Vec<_> = MODES.iter().filter(|m| m.0 != RTX || crate::sys::autohdr::nvidia()).collect();
        let mode = app.cfg.hdr_games.iter().find(|h| h.exe.eq_ignore_ascii_case(&g.exe)).map_or(0, |h| h.mode);
        let mut s = modes.iter().position(|m| m.0 == mode).unwrap_or(0);
        if ui.select(&format!("mt-v{i}"), row(view_x, 112.0), &opts(&modes.iter().map(|m| m.2).collect::<Vec<_>>()), &mut s) {
            auto_hdr = Some((g.exe.clone(), g.path.clone(), modes[s].0));
        }
        let g = &mut app.cfg.meter_games[i];
        let mut s = g.limit_mode.min(3) as usize;
        if ui.select(&format!("mt-l{i}"), row(limit_x, 122.0), &opts(&["Desligado", "Automático", "Manual", "Dinâmico"]), &mut s) {
            g.limit_mode = s as u8;
            if s == 1 || (s == 3 && g.limit_fps == 0) {
                g.limit_fps = cap;
                if s == 1 {
                    g.measured = false;
                }
            }
            limit = Some(i);
            changed = true;
        }
        if g.limit_mode == 2 || g.limit_mode == 3 {
            if ui.stepper(&format!("mt-f{i}"), row(fps_x, 102.0), &mut g.limit_fps, (20, 1023), 1, "") {
                limit = Some(i);
                changed = true;
            }
        } else if g.limit_mode == 1 {
            ui.c.text(row(fps_x, 102.0), &g.limit_fps.to_string(), 13.0, TEXT, Align::Left, Weight::Regular);
        }
        let mut s = (!protected && crate::meter::uses_injection(g)) as usize;
        if ui.select(&format!("mt-m{i}"), row(how_x, 96.0), &opts(&["Driver", "Injeção"]), &mut s) {
            if s == 0 {
                g.inject = false;
                g.inject_off = false;
                limit = Some(i);
                changed = true;
            } else if protected {
                blocked = true;
            } else {
                g.inject = true;
                g.inject_off = false;
                limit = Some(i);
                changed = true;
            }
        }
        let mut s = g.limit_real as usize;
        if ui.select(&format!("mt-u{i}"), row(unit_x, 112.0), &opts(&["Com geração", "FPS real"]), &mut s) {
            g.limit_real = s == 1;
            limit = Some(i);
            changed = true;
        }
        let mut s = g.hdr as usize;
        if ui.select(&format!("mt-h{i}"), row(hdr_x, 112.0), &opts(&["Padrão", "Ligar", "Não ligar"]), &mut s) {
            g.hdr = s as u8;
            changed = true;
        }
        // O perfil é do DLSS: sem ele no jogo, não há o que escolher.
        match crate::meter::has_dlss(&g.path) {
            Some(true) => {
                let mut s = g.preset as usize;
                if ui.select(&format!("mt-p{i}"), row(preset_x, 112.0), &opts(&["Do jogo", "Recomendado", "K", "L", "M"]), &mut s) {
                    g.preset = s as u8;
                    preset = Some(i);
                    changed = true;
                }
            }
            Some(false) => ui.c.text(row(preset_x, 112.0), "Sem DLSS", 12.0, MUTED, Align::Left, Weight::Regular),
            None => ui.c.text(row(preset_x, 112.0), "…", 12.0, MUTED, Align::Left, Weight::Regular),
        }
        let b = rect(r.right() - 38.0, controls + 6.0, 24.0, 24.0);
        if ui.is_hover(b) {
            ui.c.round(b, 6.0, BORDER);
        }
        ui.c.icon(b.x + 4.0, b.y + 4.0, 16.0, &[&[(6., 6.), (18., 18.)], &[(18., 6.), (6., 18.)]], MUTED);
        if ui.hit(&format!("mt-x{i}"), b) {
            remove = Some(i);
        }
    }
    ui.end_hscroll();
    if blocked {
        app.toast.info("Injeção bloqueada: anti-cheat detectado.");
    }
    if let Some((i, id)) = power {
        app.cfg.meter_games[i].power = id;
        changed = true;
    }
    if let Some((exe, path, mode)) = auto_hdr {
        if set_auto_hdr(app, &exe, &path, mode) {
            changed = true;
        } else {
            app.toast.info(crate::sys::autohdr::refusal(mode));
        }
    }
    if let Some(i) = limit {
        let g = app.cfg.meter_games[i].clone();
        if !crate::meter::write_limit(&g) {
            app.toast.info("Não consegui gravar no driver NVIDIA.");
        } else if crate::meter::uses_injection(&g) {
            app.toast.info("Com injeção, o limite muda na hora.");
        } else {
            app.toast.info("Limite gravado. Vale na próxima abertura do jogo.");
        }
    }
    if let Some(i) = preset {
        let g = app.cfg.meter_games[i].clone();
        if !crate::meter::write_preset(&g) {
            app.toast.info("Não consegui gravar no driver NVIDIA.");
        }
    }
    if let Some(i) = remove {
        let g = app.cfg.meter_games.remove(i);
        crate::sys::drs::forget(&g.exe);
        changed = true;
    }
    if changed {
        app.cfg.save();
    }
}

/// HDR do jogo (números em `sys::autohdr`), a mesma escolha da aba HDR. Não grava o config.
pub fn set_auto_hdr(app: &mut App, exe: &str, path: &str, mode: u8) -> bool {
    if !crate::sys::autohdr::apply(exe, mode) {
        return false;
    }
    match app.cfg.hdr_games.iter_mut().find(|h| h.exe.eq_ignore_ascii_case(exe)) {
        Some(h) => h.mode = mode,
        None => app.cfg.hdr_games.push(crate::config::HdrGame { exe: exe.to_string(), path: path.to_string(), mode, ..Default::default() }),
    }
    true
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    header(ui, a, "Medidor", "Leitor de performance, limitador de FPS e HDR automático por jogo.");
    defaults_button(ui, app, a.right() - 124.0, Defaults::Meter, "Volta atalhos, opacidade, itens e regras ao padrão. A lista de jogos continua salva.");
    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let top = 88.0;
    let view = rect(x, top, w, a.h - top - 20.0);
    let (h1, h2, hl, hr) = (300.0, 338.0, 200.0, 172.0);
    let n = shown(app).len();
    let note = if app.cfg.meter_games.len() > n || SHOW_IDLE.load(std::sync::atomic::Ordering::Relaxed) { 34.0 } else { 0.0 };
    let h3 = 88.0 + note + n.max(1) as f32 * if is_narrow(w) { ROW_NARROW } else { ROW };
    // Teste: a foto mostra o fim da página, onde fica a lista de jogos.
    #[cfg(debug_assertions)]
    if std::env::var("PRISMA_TEST_BOTTOM").is_ok_and(|v| v == "1") {
        ui.stick_bottom("meter");
    }
    ui.begin_scroll("meter", view, h1 + h2 + hl + hr + h3 + 48.0);
    // Listas por último, para abrirem por cima do resto.
    games(ui, app, rect(x, top + h1 + h2 + hl + hr + 48.0, w, h3));
    limiter(ui, app, rect(x, top + h1 + h2 + 24.0, w, hl));
    log(ui, app, rect(x, top + h1 + h2 + hl + 36.0, w, hr));
    items(ui, app, rect(x, top + h1 + 12.0, w, h2));
    general(ui, app, rect(x, top, w, h1));
    ui.end_scroll();
}

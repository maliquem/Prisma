use super::picker::{self, Target};
use super::*;
use crate::config::Defaults;
use crate::meter;
use crate::sys::stutter::{self, Cause};

/// Dias sem abrir que tiram um jogo da lista (0: nunca).
const HIDE_DAYS: [u32; 6] = [0, 7, 14, 30, 60, 90];
/// Mostra também os jogos que saíram da lista por falta de uso.
static SHOW_IDLE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Minutos do registro sendo digitados.
static LOG_FIELD: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

thread_local! {
    /// Sub-aba da página Medidor: 0 Geral & Sobreposição, 1 Limitador 2.0 & Jogos, 2 Radar & Registros.
    static TAB: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Executável selecionado na lista de jogos da aba Limitador 2.0 & Jogos (mantém só 1 aberto por vez).
    static SELECTED_GAME: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

/// Escolhe o jogo aberto na aba Limitador 2.0: preserva a seleção do usuário, senão o jogo em sessão ou o 1º da lista.
fn selected_game_idx(app: &App, list: &[usize]) -> Option<usize> {
    if list.is_empty() {
        return None;
    }
    let chosen = SELECTED_GAME.with(|s| s.borrow().clone());
    if !chosen.is_empty() {
        if let Some(&idx) = list.iter().find(|&&i| app.cfg.meter_games[i].exe.eq_ignore_ascii_case(&chosen)) {
            return Some(idx);
        }
    }
    if !app.meter.session.exe.is_empty() {
        if let Some(&idx) = list.iter().find(|&&i| app.cfg.meter_games[i].exe.eq_ignore_ascii_case(&app.meter.session.exe)) {
            return Some(idx);
        }
    }
    Some(list[0])
}

/// Os jogos que aparecem na lista, pela posição na configuração.
fn shown(app: &App) -> Vec<usize> {
    let (days, day) = (app.cfg.meter_hide_days, crate::config::today());
    let all = SHOW_IDLE.load(std::sync::atomic::Ordering::Relaxed);
    (0..app.cfg.meter_games.len()).filter(|&i| all || !app.cfg.meter_games[i].idle(days, day)).collect()
}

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

const ITEM_GROUPS: [(&str, [usize; 4]); 4] = [
    ("Quadros & Cadência", [0, 1, 2, 3]),
    ("Imagem & Recursos", [4, 5, 6, 7]),
    ("Hardware ao vivo", [8, 9, 10, 11]),
    ("Sessão & Sistema", [12, 13, 14, 15]),
];

fn opts(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn fmt_dec1(v: f32) -> String {
    format!("{v:.1}").replace('.', crate::i18n::comma())
}

/// Prévia visual fiel da barra compacta (opacidade e itens extras reagem ao vivo).
fn draw_compact_preview(ui: &Ui, app: &App, r: Rect) {
    let op = (app.cfg.meter_op_compact as f32 / 100.0).clamp(0.2, 1.0);
    ui.c.round(r, 9.0, BG.alpha(op));
    ui.c.round_line(r, 9.0, BORDER, 1.0);

    let has_fps = app.meter.stats.fps > 0.5;
    let fps_s = format!("{:.0} FPS", if has_fps { app.meter.stats.fps } else { 116.0 });
    let ms_s = format!("{} ms", fmt_dec1(if has_fps { app.meter.stats.ms } else { 8.6 }));
    let gpu_u = if app.snap.gpu.util_ok { app.snap.gpu.util } else { 88.0 };
    let gpu_t = if app.snap.gpu.temp > 0 { app.snap.gpu.temp } else { 66 };
    let gpu_s = if app.cfg.meter_compact & meter::COMPACT_GPU_TEMP != 0 {
        format!("GPU {:.0}% {}°C", gpu_u, gpu_t)
    } else {
        format!("GPU {:.0}%", gpu_u)
    };
    let cpu_u = if app.snap.cpu > 0.5 { app.snap.cpu } else { 42.0 };
    let cpu_t = app.snap.cpu_temp.unwrap_or(58.0);
    let cpu_s = if app.cfg.meter_compact & meter::COMPACT_CPU_TEMP != 0 {
        format!("CPU {:.0}% {:.0}°C", cpu_u, cpu_t)
    } else {
        format!("CPU {:.0}%", cpu_u)
    };
    let ram_s = if app.snap.ram_used > 0 { fmt_gb(app.snap.ram_used) } else { format!("18{}4 GB", crate::i18n::comma()) };
    let plan_s = app
        .plans
        .iter()
        .find(|p| p.id.eq_ignore_ascii_case(&app.active_plan))
        .map(|p| p.name.as_str())
        .unwrap_or("Prisma Jogo");

    let mut cx = r.x + 12.0;
    let max_x = r.right() - 10.0;
    let seg = |cx: &mut f32, text: &str, col: Color, wt: Weight| {
        let tw = measure_raw(text, 12.0, wt);
        if *cx + tw <= max_x {
            ui.c.text_raw(rect(*cx, r.y, tw + 2.0, r.h), text, 12.0, col, Align::Left, wt);
            *cx += tw + 11.0;
        }
    };
    seg(&mut cx, &fps_s, ACCENT, Weight::Semibold);
    seg(&mut cx, &ms_s, MUTED, Weight::Regular);
    seg(&mut cx, &gpu_s, TEXT2, Weight::Regular);
    seg(&mut cx, &cpu_s, TEXT2, Weight::Regular);
    if app.cfg.meter_compact & meter::COMPACT_RAM != 0 {
        seg(&mut cx, &ram_s, TEXT2, Weight::Regular);
    }
    if app.cfg.meter_compact & meter::COMPACT_POWER != 0 {
        let bw = (measure_raw(plan_s, 11.5, Weight::Semibold) + 16.0).max(28.0);
        if cx + bw <= max_x {
            ui.badge_raw(cx, r.y + (r.h - 20.0) / 2.0, 20.0, plan_s, WARN);
        }
    }
}

fn general_h(w: f32) -> f32 {
    let preview_inline = w >= 980.0;
    let col_w = (w - 56.0) / 3.0;
    let note = "Liga o HDR do Windows quando o jogo abre e desliga quando ele fecha. Se o HDR já estava ligado, ele continua ligado. Em Todos, vale para todo jogo reconhecido pelo Energia.";
    let note_h = measure(note, 12.0, Weight::Regular, Some(col_w)).1.ceil().max(48.0);
    let col1_h = 20.0 + 36.0 + 10.0 + note_h + 12.0 + 20.0 + 36.0;
    let col2_h = 3.0 * 64.0;
    let body_h = col1_h.max(col2_h);
    let head_h = if preview_inline { 60.0 } else { 102.0 };
    head_h + body_h + 20.0
}

fn general(ui: &mut Ui, app: &mut App, r: Rect) {
    ui.card_hero(r);
    let preview_inline = r.w >= 980.0;
    let preview_w = 452.0f32.min(r.w - 32.0);
    let title_w = if preview_inline { (r.w - 44.0 - preview_w).max(160.0) } else { r.w - 32.0 };
    ui.title(rect(r.x + 16.0, r.y + 12.0, title_w, 22.0), "Geral");
    ui.c.text_fit(rect(r.x + 16.0, r.y + 34.0, title_w, 18.0), "Atalhos globais, posição, opacidade e regra do HDR automático", 12.0, MUTED, Align::Left, Weight::Regular);
    if preview_inline {
        draw_compact_preview(ui, app, rect(r.right() - 16.0 - preview_w, r.y + 14.0, preview_w, 34.0));
    } else {
        draw_compact_preview(ui, app, rect(r.x + 16.0, r.y + 58.0, r.w - 32.0, 34.0));
    }

    let top = r.y + if preview_inline { 62.0 } else { 104.0 };
    let x = r.x + 16.0;
    let col_w = (r.w - 56.0) / 3.0;
    let mut changed = false;
    let mut hk = false;

    // Coluna 1: HDR automático + explicação + Posição do compacto
    ui.label(rect(x, top, col_w, 18.0), "HDR automático", TEXT2);
    let hdr_r = rect(x, top + 20.0, col_w, 36.0);
    let note = "Liga o HDR do Windows quando o jogo abre e desliga quando ele fecha. Se o HDR já estava ligado, ele continua ligado. Em Todos, vale para todo jogo reconhecido pelo Energia.";
    let note_h = measure(note, 12.0, Weight::Regular, Some(col_w)).1.ceil().max(48.0);
    ui.c.text_wrap(rect(x, top + 64.0, col_w, note_h + 4.0), note, 12.0, MUTED, Weight::Regular);
    let pos_c_y = (top + 64.0 + note_h + 10.0).max(top + 128.0);
    ui.label(rect(x, pos_c_y, col_w, 18.0), "Posição do compacto", TEXT2);
    let mut s = app.cfg.meter_pos_compact as usize;
    if ui.select("mt-pc", rect(x, pos_c_y + 20.0, col_w, 36.0), &opts(&["Superior esquerdo", "Superior centro", "Superior direito"]), &mut s) {
        app.cfg.meter_pos_compact = s as u8;
        changed = true;
    }

    // Coluna 2: 3 atalhos globais
    let kx = x + col_w + 12.0;
    let keys: [(&str, &str, u8); 3] = [("mt-k1", "Mostrar compacto", 0), ("mt-k2", "Mostrar completo", 1), ("mt-k3", "Esconder tudo", 2)];
    for (i, (key, name, which)) in keys.iter().enumerate() {
        let y = top + i as f32 * 64.0;
        ui.label(rect(kx, y, col_w, 18.0), name, TEXT2);
        let target = match which {
            0 => &mut app.cfg.hk_meter_compact,
            1 => &mut app.cfg.hk_meter_full,
            _ => &mut app.cfg.hk_meter_off,
        };
        hk |= ui.hotkey(key, rect(kx, y + 20.0, col_w, 36.0), target);
    }

    // Coluna 3: Opacidades + Posição do completo
    let ox = kx + col_w + 12.0;
    ui.label(rect(ox, top, col_w, 18.0), "Opacidade do compacto", TEXT2);
    changed |= ui.stepper("mt-o1", rect(ox, top + 20.0, col_w, 36.0), &mut app.cfg.meter_op_compact, (20, 100), 4, "%");
    ui.label(rect(ox, top + 64.0, col_w, 18.0), "Opacidade do completo", TEXT2);
    changed |= ui.stepper("mt-o2", rect(ox, top + 84.0, col_w, 36.0), &mut app.cfg.meter_op_full, (20, 100), 4, "%");
    ui.label(rect(ox, top + 128.0, col_w, 18.0), "Posição do completo", TEXT2);
    let mut s = app.cfg.meter_pos_full as usize;
    if ui.select("mt-pf", rect(ox, top + 148.0, col_w, 36.0), &opts(&["Lado direito", "Lado esquerdo"]), &mut s) {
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

fn items_h(w: f32) -> f32 {
    let compact_cols = if w >= 860.0 { 4 } else { 2 };
    let compact_rows = 4 / compact_cols;
    // Header (56) + 2 linhas de grupos (cada grupo 196) + gap (12) + compact header (28) + compact rows (44 each) + pawnio (58) + padding (26)
    56.0 + 2.0 * 196.0 + 12.0 + 16.0 + 26.0 + compact_rows as f32 * 44.0 + 14.0 + 56.0 + 18.0
}

/// Linha de switch pílula com fundo de cartão discreto (100% switches pílula no Medidor).
fn pill_switch_row(ui: &mut Ui, key: &str, r: Rect, label: &str, val: &mut bool, bg_idle: Color) -> bool {
    let hover = ui.is_hover(r);
    let bg = if hover { CARD2 } else { bg_idle };
    let rim = if *val { ACCENT.alpha(0.32) } else if hover { BORDER2 } else { LINE };
    ui.c.round(r, 8.0, bg);
    ui.c.round_line(r, 8.0, rim, 1.0);
    ui.switch_right(key, rect(r.x + 10.0, r.y, r.w - 20.0, r.h), label, val)
}

fn items(ui: &mut Ui, app: &mut App, r: Rect) {
    ui.card(r);
    let active_n = ITEMS.iter().filter(|(_, bit)| app.cfg.meter_items & bit != 0).count();
    let count_lbl = crate::i18n::tr("{} / {} ativos")
        .replacen("{}", &active_n.to_string(), 1)
        .replacen("{}", &ITEMS.len().to_string(), 1);
    let bw = (measure_raw(&count_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
    ui.title(rect(r.x + 16.0, r.y + 12.0, (r.w - 40.0 - bw).max(120.0), 22.0), "O que aparece no completo");
    ui.c.text_fit(rect(r.x + 16.0, r.y + 34.0, (r.w - 40.0 - bw).max(120.0), 18.0), "Fica em uma coluna. A segunda só abre se não couber na tela.", 12.0, MUTED, Align::Left, Weight::Regular);
    ui.badge_raw(r.right() - 16.0 - bw, r.y + 14.0, 22.0, &count_lbl, ACCENT);

    let gw = (r.w - 44.0) / 2.0;
    let gh = 196.0;
    let mut changed = false;
    for (g_idx, (grp_name, idxs)) in ITEM_GROUPS.iter().enumerate() {
        let col = g_idx % 2;
        let row = g_idx / 2;
        let gx = r.x + 16.0 + col as f32 * (gw + 12.0);
        let gy = r.y + 60.0 + row as f32 * (gh + 12.0);
        let box_r = rect(gx, gy, gw, gh);
        ui.c.round(box_r, 10.0, BG);
        ui.c.round_line(box_r, 10.0, LINE, 1.0);
        ui.c.text_fit(rect(box_r.x + 12.0, box_r.y + 8.0, box_r.w - 24.0, 18.0), grp_name, 11.5, MUTED, Align::Left, Weight::Semibold);
        ui.c.line(box_r.x + 12.0, box_r.y + 28.0, box_r.right() - 12.0, box_r.y + 28.0, LINE, 1.0);

        for (k, &i) in idxs.iter().enumerate() {
            let (name, bit) = ITEMS[i];
            let tr = rect(box_r.x + 10.0, box_r.y + 34.0 + k as f32 * 39.0, box_r.w - 20.0, 34.0);
            let mut on = app.cfg.meter_items & bit != 0;
            if pill_switch_row(ui, &format!("mt-i{i}"), tr, name, &mut on, CARD) {
                app.cfg.meter_items = if on { app.cfg.meter_items | bit } else { app.cfg.meter_items & !bit };
                changed = true;
            }
        }
    }

    // A mais na barra compacta (100% switches pílula).
    let mut y = r.y + 60.0 + 2.0 * (gh + 12.0) + 2.0;
    ui.c.line(r.x + 16.0, y, r.right() - 16.0, y, LINE, 1.0);
    y += 10.0;
    ui.c.text_fit(rect(r.x + 16.0, y, r.w - 32.0, 18.0), "A mais na barra compacta", 12.5, TEXT2, Align::Left, Weight::Semibold);
    y += 24.0;
    let compact_cols = if r.w >= 860.0 { 4 } else { 2 };
    let cw = (r.w - 32.0 - (compact_cols - 1) as f32 * 10.0) / compact_cols as f32;
    for (i, (name, bit)) in COMPACT_ITEMS.iter().enumerate() {
        let col = i % compact_cols;
        let row = i / compact_cols;
        let tr = rect(r.x + 16.0 + col as f32 * (cw + 10.0), y + row as f32 * 44.0, cw, 38.0);
        let mut on = app.cfg.meter_compact & bit != 0;
        if pill_switch_row(ui, &format!("mt-c{i}"), tr, name, &mut on, BG) {
            app.cfg.meter_compact = if on { app.cfg.meter_compact | bit } else { app.cfg.meter_compact & !bit };
            changed = true;
        }
    }
    let compact_rows = 4 / compact_cols;
    let pawn_y = y + compact_rows as f32 * 44.0 + 10.0;
    let pawn_r = rect(r.x + 16.0, pawn_y, r.w - 32.0, 52.0);
    let pawn_col = if pawnio_installed() { OK } else { WARN };
    ui.c.round(pawn_r, 9.0, BG);
    ui.c.round_line(pawn_r, 9.0, pawn_col.alpha(0.34), 1.0);
    pawnio_row_inner(ui, rect(pawn_r.x + 10.0, pawn_r.y + 4.0, pawn_r.w - 20.0, 44.0), true);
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
    pawnio_row_inner(ui, r, false);
}

fn pawnio_row_inner(ui: &mut Ui, r: Rect, use_prism: bool) {
    use crate::sys::cputemp::setup::{self, STATE};
    let state = STATE.load(std::sync::atomic::Ordering::Relaxed);
    let bw = 172.0;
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
    let b_w = ui.badge(r.x, r.y + (r.h - 22.0) / 2.0, 22.0, badge_lbl, badge_col);
    ui.c.text_wrap(rect(r.x + b_w + 10.0, r.y + 4.0, (tw - b_w - 10.0).max(40.0), r.h - 4.0), &text, 12.0, if state == setup::FAILED { WARN } else { MUTED }, Weight::Regular);
    let btn_r = rect(r.right() - bw, r.y + (r.h - 34.0) / 2.0, bw, 34.0);
    let clicked = if !offer {
        false
    } else if use_prism {
        ui.button_prism("mt-pawnio", btn_r, "Instalar PawnIO", true)
    } else {
        ui.button("mt-pawnio", btn_r, "Instalar PawnIO", false)
    };
    if clicked {
        ui.ask("mt-pawnio", "Instalar o PawnIO?", "O PawnIO é um driver gratuito e de código aberto, assinado pela Microsoft, que lê sensores do processador. O Prisma baixa o instalador oficial (pawnio.eu), confere a assinatura e abre ele para você aceitar. Para tirar depois, use Aplicativos instalados do Windows.");
    }
    if ui.answered("mt-pawnio") {
        setup::start();
    }
}

fn limiter_h(w: f32) -> f32 {
    let tip = "Guarda FG: delega para Reflex · DynamicCap 2.0 multi-sinal (GPU/CPU/VRAM + VRR/LFC EDID + Modo Silêncio W/FPS) · Auto estatístico 30–45 s · Paridade Reflex / Anti-Lag 2 / XeLL.";
    let bh = Ui::banner_h(w - 32.0, "", tip);
    60.0 + 62.0 + 10.0 + 58.0 + 10.0 + bh + 18.0
}

fn limiter(ui: &mut Ui, app: &mut App, r: Rect) {
    ui.card_hero(r);
    let mut bx = r.right() - 16.0;
    let ac_any = app.meter.session.anti_cheat || app.cfg.meter_games.iter().any(|g| crate::meter::anti_cheat(&g.path));
    let dyn_any = app.cfg.meter_games.iter().any(|g| g.limit_mode == 3);
    let inj_any = app.cfg.meter_games.iter().any(|g| !crate::meter::anti_cheat(&g.path) && crate::meter::uses_injection(g) && g.limit_mode != 0);
    let active_any = app.cfg.meter_games.iter().any(|g| g.limit_mode != 0);
    let (st_lbl, st_col) = if active_any { ("Ativo", OK) } else { ("Desligado", MUTED) };
    let sw0 = (measure_raw(&crate::i18n::tr(st_lbl), 11.5, Weight::Semibold) + 18.0).max(28.0);
    if bx - sw0 > r.x + 220.0 {
        bx -= sw0;
        ui.badge(bx, r.y + 12.0, 22.0, st_lbl, st_col);
        bx -= 6.0;
    }
    if dyn_any {
        let dw = (measure_raw(&crate::i18n::tr("Dinâmico"), 11.5, Weight::Semibold) + 18.0).max(28.0);
        if bx - dw > r.x + 220.0 {
            bx -= dw;
            ui.badge(bx, r.y + 12.0, 22.0, "Dinâmico", VIOLET);
            bx -= 6.0;
        }
    }
    if inj_any {
        let iw = (measure_raw(&crate::i18n::tr("Injeção"), 11.5, Weight::Semibold) + 18.0).max(28.0);
        if bx - iw > r.x + 220.0 {
            bx -= iw;
            ui.badge(bx, r.y + 12.0, 22.0, "Injeção", ACCENT);
            bx -= 6.0;
        }
    }
    if ac_any {
        let aw = (measure_raw(&crate::i18n::tr("Anti-cheat"), 11.5, Weight::Semibold) + 18.0).max(28.0);
        if bx - aw > r.x + 220.0 {
            bx -= aw;
            ui.badge(bx, r.y + 12.0, 22.0, "Anti-cheat", WARN);
            bx -= 6.0;
        }
    }
    if let Some(us) = app.meter.active_pace_jitter_us() {
        let j_lbl = format!("±{us} µs");
        let j_col = if us <= 150 { OK } else if us <= 500 { ACCENT } else { WARN };
        let jw = (measure_raw(&j_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
        if bx - jw > r.x + 220.0 {
            bx -= jw;
            ui.badge_raw(bx, r.y + 12.0, 22.0, &j_lbl, j_col);
            bx -= 6.0;
        }
    }
    ui.title(rect(r.x + 16.0, r.y + 12.0, (bx - (r.x + 16.0) - 8.0).max(120.0), 22.0), "Limitador durante o jogo");
    ui.c.text_fit(rect(r.x + 16.0, r.y + 34.0, r.w - 32.0, 18.0), "Com o jogo aberto, estes atalhos mudam o limite dele, e o medidor completo mostra o resultado.", 12.0, MUTED, Align::Left, Weight::Regular);

    let (x, cw) = (r.x + 16.0, (r.w - 68.0) / 4.0);
    let keys: [(&str, &str, u8); 4] = [("mt-k8", "Controles no medidor", 3), ("mt-k4", "Trocar o modo", 0), ("mt-k5", "Aumentar o limite", 1), ("mt-k6", "Diminuir o limite", 2)];
    let mut hk = false;
    for (i, (key, name, which)) in keys.iter().enumerate() {
        let kx = x + i as f32 * (cw + 12.0);
        ui.c.text_fit(rect(kx, r.y + 60.0, cw, 18.0), name, 12.0, TEXT2, Align::Left, Weight::Regular);
        let target = match which {
            0 => &mut app.cfg.hk_limit_toggle,
            1 => &mut app.cfg.hk_limit_up,
            2 => &mut app.cfg.hk_limit_down,
            _ => &mut app.cfg.hk_meter_keys,
        };
        hk |= ui.hotkey(key, rect(kx, r.y + 80.0, cw, 36.0), target);
    }

    // Padrão: o completo aceita o mouse com o cursor em cima dele, e o jogo segue com o controle.
    let sw_r = rect(r.x + 16.0, r.y + 128.0, r.w - 32.0, 56.0);
    if ui.switch_tile(
        "mt-needkey",
        sw_r,
        "Mexer no medidor completo só depois do atalho Controles no medidor",
        "Padrão: o completo aceita o mouse com o cursor em cima dele, e o jogo segue com o controle.",
        &mut app.cfg.meter_need_key,
    ) {
        app.cfg.save();
    }

    let tip = "Guarda FG: delega para Reflex · DynamicCap 2.0 multi-sinal (GPU/CPU/VRAM + VRR/LFC EDID + Modo Silêncio W/FPS) · Auto estatístico 30–45 s · Paridade Reflex / Anti-Lag 2 / XeLL.";
    let bh = Ui::banner_h(r.w - 32.0, "", tip);
    ui.banner(rect(r.x + 16.0, sw_r.bottom() + 10.0, r.w - 32.0, bh), "", tip, ACCENT);

    if hk {
        app.cfg.save();
        app.register_hotkeys();
    }
}

const GAME_LIST_ROW_H: f32 = 38.0;
const GAME_LIST_GAP: f32 = 4.0;

fn game_card_h(w: f32) -> f32 {
    let wide = w >= 780.0;
    let ctrl_rows = if wide { 2 } else { 3 };
    let sw_rows = if w >= 680.0 { 2 } else { 4 };
    // Header (40) + ctrl rows (52 each) + preset strip (40) + divider (10) + switch tiles (58 each) + padding (20)
    40.0 + ctrl_rows as f32 * 52.0 + 40.0 + 10.0 + sw_rows as f32 * 58.0 + 20.0
}

fn games_h(app: &App, w: f32) -> f32 {
    let list = shown(app);
    let idle = app.cfg.meter_games.len() - list.len();
    let all = SHOW_IDLE.load(std::sync::atomic::Ordering::Relaxed);
    let idle_h = if idle > 0 || (all && app.cfg.meter_hide_days > 0) { 46.0 } else { 0.0 };
    let body_h = if list.is_empty() {
        48.0
    } else {
        let list_h = list.len() as f32 * (GAME_LIST_ROW_H + GAME_LIST_GAP) + 6.0;
        list_h + game_card_h(w - 32.0)
    };
    74.0 + idle_h + body_h + 14.0
}

fn game_status_badge(g: &crate::config::MeterGame, protected: bool, uses_inj: bool) -> (&'static str, Color) {
    if protected {
        ("Anti-cheat", WARN)
    } else if g.inject_off {
        ("Driver", WARN)
    } else if uses_inj && g.limit_mode != 0 {
        ("Injeção", ACCENT)
    } else if g.limit_mode != 0 {
        ("Ativo", OK)
    } else {
        ("Desligado", MUTED)
    }
}

fn games(ui: &mut Ui, app: &mut App, r: Rect) {
    ui.card(r);
    picker::add_button(ui, app, rect(r.right() - 124.0, r.y + 10.0, 108.0, 34.0), Target::MeterGame);
    // Jogo parado há tantos dias sai da lista; as escolhas dele ficam e voltam quando ele abre.
    let hide_w = 138.0;
    let hide_label = "Tirar da lista sem abrir há";
    let label_w = measure(hide_label, 12.5, Weight::Regular, None).0 + 12.0;
    let hide_r = rect(r.right() - 124.0 - 10.0 - hide_w, r.y + 10.0, hide_w, 34.0);
    let wide_head = hide_r.x - label_w > r.x + 150.0;
    let title_right = if wide_head { hide_r.x - label_w - 8.0 } else { hide_r.x - 10.0 };
    ui.title(rect(r.x + 16.0, r.y + 10.0, (title_right - (r.x + 16.0)).max(80.0), 22.0), "Jogos");
    ui.c.text_fit(
        rect(r.x + 16.0, r.y + 46.0, r.w - 32.0, 18.0),
        "A injeção muda o limite na hora. Se falhar ou houver anti-cheat, vai para o driver e vale ao reabrir.",
        12.0,
        MUTED,
        Align::Left,
        Weight::Regular,
    );
    if wide_head {
        ui.c.text(rect(hide_r.x - label_w, r.y + 10.0, label_w - 8.0, 34.0), hide_label, 12.5, TEXT2, Align::Right, Weight::Regular);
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

    let list = shown(app);
    let idle = app.cfg.meter_games.len() - list.len();
    let all = SHOW_IDLE.load(std::sync::atomic::Ordering::Relaxed);
    let mut y = r.y + 72.0;

    if idle > 0 || (all && app.cfg.meter_hide_days > 0) {
        let bar = rect(r.x + 16.0, y, r.w - 32.0, 38.0);
        ui.c.round(bar, 8.0, BG);
        ui.c.round_line(bar, 8.0, LINE, 1.0);
        let text = if all {
            crate::i18n::tr("Mostrando também os jogos parados.").into_owned()
        } else {
            crate::i18n::tr("Fora da lista por falta de uso: {}. Voltam ao abrir.").replace("{}", &idle.to_string())
        };
        let bw = (measure("Esconder parados", 12.5, Weight::Semibold, None).0.max(measure("Mostrar todos", 12.5, Weight::Semibold, None).0)) + 26.0;
        ui.c.text_fit_raw(rect(bar.x + 12.0, bar.y, (bar.w - bw - 30.0).max(80.0), bar.h), &text, 12.0, MUTED, Align::Left, Weight::Regular);
        if ui.button("mt-idle", rect(bar.right() - 8.0 - bw, bar.y + 4.0, bw, 30.0), if all { "Esconder parados" } else { "Mostrar todos" }, false) {
            SHOW_IDLE.store(!all, std::sync::atomic::Ordering::Relaxed);
        }
        y += 46.0;
    }

    if list.is_empty() {
        ui.c.text(rect(r.x + 16.0, y + 6.0, r.w - 32.0, 24.0), "Nenhum jogo ainda. Use Adicionar.", 13.0, MUTED, Align::Left, Weight::Regular);
        return;
    }

    let hz = app.refresh_hz();
    let cap = crate::meter::first_limit(hz);
    let (mut remove, mut limit, mut preset, mut changed, mut blocked, mut auto_hdr) = (None, None, None, false, false, None);
    let plans: Vec<(String, String)> = std::iter::once((String::new(), crate::i18n::tr("Não mudar").into_owned())).chain(app.plans.iter().map(|p| (p.id.clone(), p.name.clone()))).collect();
    let plan_names: Vec<String> = plans.iter().map(|p| p.1.clone()).collect();
    let mut power: Option<(usize, String)> = None;
    let topo = crate::sys::cpusets::topology();
    let cpu_labels: Vec<String> = topo.mode_labels().into_iter().map(String::from).collect();

    let card_w = r.w - 32.0;
    let card_h = game_card_h(card_w);
    let wide = card_w >= 780.0;
    let sw_two = card_w >= 680.0;
    let sel_i = selected_game_idx(app, &list).unwrap_or(list[0]);

    // Lista compacta dos jogos: clique seleciona qual jogo fica aberto logo abaixo.
    for &i in &list {
        let g = &app.cfg.meter_games[i];
        let is_sel = i == sel_i;
        let protected = crate::meter::anti_cheat(&g.path);
        let uses_inj = !protected && crate::meter::uses_injection(g);
        let rr = rect(r.x + 16.0, y, card_w, GAME_LIST_ROW_H);
        let hover = ui.is_hover(rr);
        let bg = if is_sel {
            ACCENT.alpha(0.11)
        } else if hover {
            CARD2
        } else {
            BG
        };
        let rim = if is_sel {
            ACCENT.alpha(0.58)
        } else if hover {
            BORDER2
        } else {
            LINE
        };
        ui.c.round(rr, 9.0, bg);
        ui.c.round_line(rr, 9.0, rim, if is_sel { 1.3 } else { 1.0 });

        let name = app_name(&g.exe);
        if ui.hit_as(&format!("mt-sel{i}"), rr, name, crate::ui::a11y::Role::Item, Some(is_sel)) {
            let chosen = g.exe.to_ascii_lowercase();
            SELECTED_GAME.with(|s| *s.borrow_mut() = chosen);
        }

        ui.file_icon(&g.path, &g.exe, rect(rr.x + 10.0, rr.y + 9.0, 20.0, 20.0));
        let (st_lbl, st_col) = game_status_badge(g, protected, uses_inj);
        let st_w = (measure_raw(&crate::i18n::tr(st_lbl), 11.0, Weight::Semibold) + 16.0).max(26.0);

        let mut summary_parts = Vec::new();
        if g.limit_mode != 0 {
            let cap_s = if g.limit_fps > 0 {
                let eff_m = crate::meter::effective_fps_milli(&g.exe, g.limit_mode, g.limit_fps);
                format!("{} FPS", crate::meter::format_fps_milli(eff_m))
            } else {
                crate::i18n::tr("Automático").into_owned()
            };
            summary_parts.push(cap_s);
        }
        if uses_inj {
            let pace_lbl = crate::sys::inject::PACE_LABELS.get(g.pace_mode as usize).copied().unwrap_or("Front-Edge");
            summary_parts.push(crate::i18n::tr(pace_lbl).into_owned());
        }
        if g.swap_upgrade && !protected {
            summary_parts.push("Flip + Tearing".into());
        }
        if g.cpu_sets != 0 {
            summary_parts.push(crate::i18n::tr("CPU Sets").into_owned());
        }
        let meta = summary_parts.join(" · ");
        let meta_w = if meta.is_empty() { 0.0 } else { measure_raw(&meta, 11.5, Weight::Regular).min(card_w * 0.40) + 10.0 };

        let right_reserve = st_w + meta_w + 18.0;
        let name_w = (rr.w - 38.0 - right_reserve).max(90.0);
        ui.c.text_fit_raw(
            rect(rr.x + 36.0, rr.y, name_w, rr.h),
            name,
            13.0,
            if is_sel { TEXT } else { TEXT2 },
            Align::Left,
            if is_sel { Weight::Semibold } else { Weight::Regular },
        );
        let mut rx = rr.right() - 10.0;
        rx -= st_w;
        ui.badge(rx, rr.y + (rr.h - 20.0) / 2.0, 20.0, st_lbl, st_col);
        if !meta.is_empty() && meta_w > 12.0 {
            ui.c.text_fit_raw(
                rect(rx - meta_w, rr.y, meta_w - 8.0, rr.h),
                &meta,
                11.5,
                MUTED,
                Align::Right,
                Weight::Regular,
            );
        }
        y += GAME_LIST_ROW_H + GAME_LIST_GAP;
    }
    y += 6.0;

    // Apenas o jogo selecionado fica expandido com seus ajustes.
    {
        let i = sel_i;
        let gr = rect(r.x + 16.0, y, card_w, card_h);
        let protected = crate::meter::anti_cheat(&app.cfg.meter_games[i].path);
        let uses_inj = !protected && crate::meter::uses_injection(&app.cfg.meter_games[i]);
        let rim = if protected {
            WARN.alpha(0.36)
        } else if uses_inj && app.cfg.meter_games[i].limit_mode != 0 {
            ACCENT.alpha(0.36)
        } else {
            LINE
        };
        ui.c.round(gr, 10.0, BG);
        ui.c.round_line(gr, 10.0, rim, 1.0);

        // Cabeçalho do cartão do jogo
        let g_path = app.cfg.meter_games[i].path.clone();
        let g_exe = app.cfg.meter_games[i].exe.clone();
        let g_limit_mode = app.cfg.meter_games[i].limit_mode;
        let g_swap = app.cfg.meter_games[i].swap_upgrade;

        ui.file_icon(&g_path, &g_exe, rect(gr.x + 12.0, gr.y + 10.0, 24.0, 24.0));
        let rm_r = rect(gr.right() - 36.0, gr.y + 10.0, 24.0, 24.0);
        if ui.is_hover(rm_r) {
            ui.c.round(rm_r, 6.0, BORDER);
        }
        ui.c.icon(rm_r.x + 4.0, rm_r.y + 4.0, 16.0, &[&[(6., 6.), (18., 18.)], &[(18., 6.), (6., 18.)]], MUTED);
        if ui.hit(&format!("mt-x{i}"), rm_r) {
            remove = Some(i);
        }

        let name = app_name(&g_exe);
        let max_hx = rm_r.x - 10.0;
        let nw = measure_raw(name, 14.0, Weight::Semibold).min((max_hx - (gr.x + 44.0)) * 0.50);
        ui.c.text_fit_raw(rect(gr.x + 44.0, gr.y + 10.0, nw, 24.0), name, 14.0, TEXT, Align::Left, Weight::Semibold);
        let mut bx = gr.x + 44.0 + nw + 10.0;
        let (b_lbl, b_col) = game_status_badge(&app.cfg.meter_games[i], protected, uses_inj);
        let g_inject_off = app.cfg.meter_games[i].inject_off;
        let bw0 = (measure_raw(&crate::i18n::tr(b_lbl), 11.5, Weight::Semibold) + 18.0).max(28.0);
        if bx + bw0 <= max_hx {
            bx += ui.badge(bx, gr.y + 12.0, 20.0, b_lbl, b_col) + 6.0;
        }
        if g_limit_mode == 3 {
            let bw1 = (measure_raw(&crate::i18n::tr("Dinâmico"), 11.5, Weight::Semibold) + 18.0).max(28.0);
            if bx + bw1 <= max_hx {
                bx += ui.badge(bx, gr.y + 12.0, 20.0, "Dinâmico", VIOLET) + 6.0;
            }
        }
        if crate::meter::is_quiet_game(&g_exe) {
            let bwq = (measure_raw(&crate::i18n::tr("Silêncio W/FPS"), 11.5, Weight::Semibold) + 18.0).max(28.0);
            if bx + bwq <= max_hx {
                bx += ui.badge(bx, gr.y + 12.0, 20.0, "Silêncio W/FPS", OK) + 6.0;
            }
        }
        if g_swap && !protected {
            let bw2 = (measure_raw("Flip + Tearing", 11.5, Weight::Semibold) + 18.0).max(28.0);
            if bx + bw2 <= max_hx {
                bx += ui.badge_raw(bx, gr.y + 12.0, 20.0, "Flip + Tearing", ACCENT) + 6.0;
            }
        }
        if crate::meter::bg_eco_fps(&g_exe) > 0 {
            let bwe = (measure_raw(&crate::i18n::tr("Eco 2º plano"), 11.5, Weight::Semibold) + 18.0).max(28.0);
            if bx + bwe <= max_hx {
                bx += ui.badge(bx, gr.y + 12.0, 20.0, "Eco 2º plano", OK) + 6.0;
            }
        }
        if let Some(us) = app.meter.pace_jitter_us(&g_exe) {
            let j_lbl = format!("±{us} µs");
            let j_col = if us <= 150 { OK } else if us <= 500 { ACCENT } else { WARN };
            let jw = (measure_raw(&j_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
            if bx + jw <= max_hx {
                bx += ui.badge_raw(bx, gr.y + 12.0, 20.0, &j_lbl, j_col) + 6.0;
            }
        }
        let note_rem = (max_hx - bx).max(0.0);
        if note_rem > 90.0 {
            let note = if protected {
                "Anti-cheat detectado"
            } else if g_inject_off {
                "Limite pelo driver: a injeção falhou"
            } else {
                "Nenhum anti-cheat detectado"
            };
            ui.c.text_fit(rect(bx, gr.y + 12.0, note_rem, 20.0), note, 11.5, MUTED, Align::Left, Weight::Regular);
        }

        // Grade dos 9 controles por jogo (5 + 4 em telas largas; 3 × 3 em telas estreitas)
        let inner_x = gr.x + 12.0;
        let inner_w = gr.w - 24.0;
        let cell = |idx: usize| -> Rect {
            if wide {
                if idx < 5 {
                    let w5 = (inner_w - 4.0 * 8.0) / 5.0;
                    rect(inner_x + idx as f32 * (w5 + 8.0), gr.y + 42.0, w5, 48.0)
                } else {
                    let c = idx - 5;
                    let w4 = (inner_w - 3.0 * 8.0) / 4.0;
                    rect(inner_x + c as f32 * (w4 + 8.0), gr.y + 94.0, w4, 48.0)
                }
            } else {
                let w3 = (inner_w - 2.0 * 8.0) / 3.0;
                rect(inner_x + (idx % 3) as f32 * (w3 + 8.0), gr.y + 42.0 + (idx / 3) as f32 * 52.0, w3, 48.0)
            }
        };
        let field_rect = |ui: &Ui, idx: usize, lbl: &str| -> Rect {
            let c = cell(idx);
            ui.c.text_fit(rect(c.x, c.y, c.w, 15.0), lbl, 11.0, MUTED, Align::Left, Weight::Regular);
            rect(c.x, c.y + 16.0, c.w, 32.0)
        };

        // 0: Energia
        let mut ps = plans.iter().position(|p| p.0.eq_ignore_ascii_case(&app.cfg.meter_games[i].power)).unwrap_or(0);
        if ui.select(&format!("mt-e{i}"), field_rect(ui, 0, "Energia"), &plan_names, &mut ps) {
            power = Some((i, plans[ps].0.clone()));
        }

        // 1: Auto HDR (sincronizado com a aba HDR)
        use crate::sys::autohdr::{MODES, RTX};
        let modes: Vec<_> = MODES.iter().filter(|m| m.0 != RTX || crate::sys::autohdr::nvidia()).collect();
        let cur_hdr = app.cfg.hdr_games.iter().find(|h| h.exe.eq_ignore_ascii_case(&g_exe)).map_or(0, |h| h.mode);
        let mut hs = modes.iter().position(|m| m.0 == cur_hdr).unwrap_or(0);
        if ui.select(&format!("mt-v{i}"), field_rect(ui, 1, "Auto HDR"), &opts(&modes.iter().map(|m| m.2).collect::<Vec<_>>()), &mut hs) {
            auto_hdr = Some((g_exe.clone(), g_path.clone(), modes[hs].0));
        }

        let g = &mut app.cfg.meter_games[i];

        // 2: Limitador
        let mut ls = g.limit_mode.min(3) as usize;
        if ui.select(&format!("mt-l{i}"), field_rect(ui, 2, "Limitador"), &opts(&["Desligado", "Automático", "Manual", "Dinâmico"]), &mut ls) {
            g.limit_mode = ls as u8;
            if ls == 1 || g.limit_fps == 0 {
                g.limit_fps = cap;
                if ls == 1 {
                    g.measured = false;
                }
            }
            if ls != 2 {
                crate::meter::set_fractional_milli(&g.exe, None);
            }
            limit = Some(i);
            changed = true;
        }

        // 3: FPS
        let fr = field_rect(ui, 3, "FPS");
        if g.limit_mode == 2 || g.limit_mode == 3 {
            if ui.stepper(&format!("mt-f{i}"), fr, &mut g.limit_fps, (20, 1023), 1, "") {
                crate::meter::set_fractional_milli(&g.exe, None);
                limit = Some(i);
                changed = true;
            }
        } else {
            ui.c.round(fr, 8.0, CARD);
            ui.c.round_line(fr, 8.0, LINE, 1.0);
            let txt = if g.limit_mode == 1 { crate::i18n::tr("{} (auto)").replace("{}", &g.limit_fps.to_string()) } else { "—".to_string() };
            ui.c.text_fit_raw(fr.inset_xy(10.0, 0.0), &txt, 12.5, if g.limit_mode == 1 { TEXT } else { MUTED }, Align::Left, Weight::Regular);
        }

        // 4: Método
        let mut ms = (!protected && crate::meter::uses_injection(g)) as usize;
        if ui.select(&format!("mt-m{i}"), field_rect(ui, 4, "Método"), &opts(&["Driver", "Injeção"]), &mut ms) {
            if ms == 0 {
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

        // 5: Cadência (Limitador 2.0)
        let pr = field_rect(ui, 5, "Cadência (Lim. 2.0)");
        let cur_inj = !protected && crate::meter::uses_injection(g);
        if cur_inj {
            let mut pace = g.pace_mode.min(4) as usize;
            if ui.select(&format!("mt-pace{i}"), pr, &opts(&crate::sys::inject::PACE_LABELS), &mut pace) {
                g.pace_mode = pace as u8;
                changed = true;
            }
        } else {
            ui.c.round(pr, 8.0, CARD);
            ui.c.round_line(pr, 8.0, LINE, 1.0);
            ui.c.text_fit(pr.inset_xy(10.0, 0.0), "Pelo driver", 12.0, MUTED, Align::Left, Weight::Regular);
        }

        // 6: Limitando
        let mut us = g.limit_real as usize;
        if ui.select(&format!("mt-u{i}"), field_rect(ui, 6, "Limitando"), &opts(&["Com geração", "FPS real"]), &mut us) {
            g.limit_real = us == 1;
            limit = Some(i);
            changed = true;
        }

        // 7: HDR do Windows
        let mut hdrs = g.hdr as usize;
        if ui.select(&format!("mt-h{i}"), field_rect(ui, 7, "HDR do Windows"), &opts(&["Padrão", "Ligar", "Não ligar"]), &mut hdrs) {
            g.hdr = hdrs as u8;
            changed = true;
        }

        // 8: Perfil DLSS
        let dlss_r = field_rect(ui, 8, "Perfil DLSS");
        match crate::meter::has_dlss(&g.path) {
            Some(true) => {
                let mut ds = g.preset as usize;
                if ui.select(&format!("mt-p{i}"), dlss_r, &opts(&["Do jogo", "Recomendado", "K", "L", "M"]), &mut ds) {
                    g.preset = ds as u8;
                    preset = Some(i);
                    changed = true;
                }
            }
            Some(false) => {
                ui.c.round(dlss_r, 8.0, CARD);
                ui.c.round_line(dlss_r, 8.0, LINE, 1.0);
                ui.c.text_fit(dlss_r.inset_xy(10.0, 0.0), "Sem DLSS", 12.0, MUTED, Align::Left, Weight::Regular);
            }
            None => {
                ui.c.round(dlss_r, 8.0, CARD);
                ui.c.round_line(dlss_r, 8.0, LINE, 1.0);
                ui.c.text_raw(dlss_r.inset_xy(10.0, 0.0), "…", 12.0, MUTED, Align::Left, Weight::Regular);
            }
        }

        // Barra rápida de presets fracionários (0,001 FPS) baseados na taxa real da tela (`refresh_hz`).
        let preset_y = gr.y + 42.0 + if wide { 2.0 } else { 3.0 } * 52.0 + 4.0;
        let vrr_m = crate::meter::vrr_ideal_milli(hz);
        let d2_m = crate::meter::subharmonic_milli(hz, 2);
        let d3_m = crate::meter::subharmonic_milli(hz, 3);
        let d4_m = crate::meter::subharmonic_milli(hz, 4);
        let cur_milli = (g.limit_mode == 2).then(|| crate::meter::effective_fps_milli(&g.exe, g.limit_mode, g.limit_fps));
        let mut px = inner_x;
        if wide {
            let plbl = crate::i18n::tr(&format!("Presets ({:.0} Hz):", hz)).into_owned();
            let plw = measure_raw(&plbl, 11.5, Weight::Regular) + 10.0;
            ui.c.text_fit_raw(rect(px, preset_y, plw, 30.0), &plbl, 11.5, MUTED, Align::Left, Weight::Regular);
            px += plw;
        }
        let chip_specs = [
            (format!("mt-pvrr{i}"), crate::i18n::tr(&format!("VRR Ideal ({})", crate::meter::format_fps_milli(vrr_m))).into_owned(), vrr_m),
            (format!("mt-pd2{i}"), crate::i18n::tr(&format!("÷2 Exato ({})", crate::meter::format_fps_milli(d2_m))).into_owned(), d2_m),
            (format!("mt-pd3{i}"), crate::i18n::tr(&format!("÷3 Exato ({})", crate::meter::format_fps_milli(d3_m))).into_owned(), d3_m),
            (format!("mt-pd4{i}"), crate::i18n::tr(&format!("÷4 Exato ({})", crate::meter::format_fps_milli(d4_m))).into_owned(), d4_m),
        ];
        let chip_avail = (inner_x + inner_w - px).max(160.0);
        let chip_w = ((chip_avail - 3.0 * 6.0) / 4.0).max(56.0);
        for (idx, (key, lbl, m_val)) in chip_specs.iter().enumerate() {
            let cr_chip = rect(px + idx as f32 * (chip_w + 6.0), preset_y + 1.0, chip_w, 28.0);
            if ui.pill_chip_raw(key, cr_chip, lbl, cur_milli == Some(*m_val), ACCENT) {
                g.limit_mode = 2;
                g.limit_fps = (*m_val + 500) / 1000;
                crate::meter::set_fractional_milli(&g.exe, Some(*m_val));
                limit = Some(i);
                changed = true;
            }
        }

        // Rodapé do cartão do jogo: 4 switch tiles (Upgrade Swapchain + CPU Sets + Silêncio W/FPS + Economia 2º plano)
        let sw_y = preset_y + 40.0;
        ui.c.line(inner_x, sw_y - 4.0, gr.right() - 12.0, sw_y - 4.0, LINE, 1.0);
        let sw_w = if sw_two { (inner_w - 10.0) / 2.0 } else { inner_w };
        let swap_r = rect(inner_x, sw_y + 4.0, sw_w, 52.0);
        let cpu_r = if sw_two {
            rect(inner_x + sw_w + 10.0, sw_y + 4.0, sw_w, 52.0)
        } else {
            rect(inner_x, sw_y + 62.0, sw_w, 52.0)
        };

        if protected {
            let mut off = false;
            ui.switch_tile_ex(
                &format!("mt-sw{i}"),
                swap_r,
                "Upgrade Swapchain",
                "Bloqueado automaticamente por anti-cheat",
                &mut off,
                false,
                Some(("Anti-cheat", WARN)),
            );
        } else if ui.switch_tile(
            &format!("mt-sw{i}"),
            swap_r,
            "Upgrade Swapchain",
            "FLIP_DISCARD + ALLOW_TEARING + Waitable Object",
            &mut g.swap_upgrade,
        ) {
            changed = true;
        }

        if topo.selectable() {
            let mut cpu_on = g.cpu_sets != 0;
            let has_ccd_choice = cpu_labels.len() > 2 && cpu_on;
            let cur_sub = if !cpu_on {
                crate::i18n::tr("Padrão do Windows").into_owned()
            } else {
                crate::i18n::tr(cpu_labels.get(g.cpu_sets as usize).map(String::as_str).unwrap_or("Padrão do Windows")).into_owned()
            };
            if has_ccd_choice {
                // Desenha o tile com seletor CCD 0/CCD 1 ao lado do interruptor pílula.
                let sel_w = 152.0f32.min((cpu_r.w - 190.0).max(110.0));
                let sel_r = rect(cpu_r.right() - 56.0 - sel_w - 8.0, cpu_r.y + 10.0, sel_w, 32.0);
                let ccd_opts: Vec<String> = cpu_labels[1..].to_vec();
                let mut ccd_idx = (g.cpu_sets as usize).saturating_sub(1).min(ccd_opts.len().saturating_sub(1));
                let hover_sel = ui.is_hover(sel_r);
                let hover_tile = ui.is_hover(cpu_r) && !hover_sel;
                ui.c.round(cpu_r, 12.0, if hover_tile { CARD2 } else { CARD });
                ui.c.round_line(cpu_r, 12.0, ACCENT.alpha(0.32), 1.0);
                let tw = (sel_r.x - cpu_r.x - 20.0).max(60.0);
                ui.c.text_fit(rect(cpu_r.x + 14.0, cpu_r.y + 8.0, tw, 18.0), "CPU Sets (sem injeção)", 13.0, TEXT, Align::Left, Weight::Semibold);
                ui.c.text_fit_raw(rect(cpu_r.x + 14.0, cpu_r.y + 28.0, tw, 16.0), &cur_sub, 11.5, MUTED, Align::Left, Weight::Regular);
                if ui.select(&format!("mt-ccd{i}"), sel_r, &ccd_opts, &mut ccd_idx) {
                    g.cpu_sets = (ccd_idx + 1) as u8;
                    changed = true;
                }
                if ui.switch_right(&format!("mt-cpu{i}"), rect(cpu_r.right() - 54.0, cpu_r.y + 10.0, 44.0, 32.0), "", &mut cpu_on) {
                    g.cpu_sets = if cpu_on { 1 } else { 0 };
                    changed = true;
                }
            } else if ui.switch_tile(&format!("mt-cpu{i}"), cpu_r, "CPU Sets (sem injeção)", &cur_sub, &mut cpu_on) {
                g.cpu_sets = if cpu_on { 1 } else { 0 };
                changed = true;
            }
        } else {
            let mut off = false;
            ui.switch_tile_ex(
                &format!("mt-cpu{i}"),
                cpu_r,
                "CPU Sets (sem injeção)",
                "Padrão do Windows (CPU uniforme)",
                &mut off,
                false,
                None,
            );
        }

        // 3º e 4º switch tiles: Modo Silêncio W/FPS + Economia em 2º plano (persistidos em medidor_extra.ini)
        let quiet_y = if sw_two { sw_y + 62.0 } else { sw_y + 120.0 };
        let quiet_r = rect(inner_x, quiet_y, sw_w, 52.0);
        let eco_r = if sw_two {
            rect(inner_x + sw_w + 10.0, quiet_y, sw_w, 52.0)
        } else {
            rect(inner_x, sw_y + 178.0, sw_w, 52.0)
        };
        let mut quiet_on = crate::meter::is_quiet_game(&g_exe);
        let quiet_sub = if g.limit_mode == 3 {
            "Ajusta o DynamicCap 2.0 ao joelho da curva FPS/Watt mantendo P1 acima do piso VRR."
        } else {
            "Ative o Limitador no modo Dinâmico para o controle automático W/FPS atuar no jogo."
        };
        if ui.switch_tile(
            &format!("mt-quiet{i}"),
            quiet_r,
            "Modo Silêncio / Eficiência (W/FPS)",
            quiet_sub,
            &mut quiet_on,
        ) {
            crate::meter::set_quiet_game(&g_exe, quiet_on);
        }
        let mut bg_on = crate::meter::bg_eco_fps(&g_exe) > 0;
        let bg_sub = if cur_inj {
            "Reduz para 30 FPS sem foco e 15 FPS minimizado; recupera a fase instantaneamente ao voltar."
        } else {
            "Disponível com Injeção ativa: economiza GPU/energia ao dar Alt+Tab ou minimizar o jogo."
        };
        if ui.switch_tile(
            &format!("mt-eco{i}"),
            eco_r,
            "Economia em 2º plano (30 FPS)",
            bg_sub,
            &mut bg_on,
        ) {
            crate::meter::set_bg_eco_fps(&g_exe, if bg_on { 30 } else { 0 });
        }
    }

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
        SELECTED_GAME.with(|s| s.borrow_mut().clear());
        crate::sys::drs::forget(&g.exe);
        crate::meter::set_fractional_milli(&g.exe, None);
        crate::meter::set_bg_eco_fps(&g.exe, 0);
        changed = true;
    }
    if changed {
        app.cfg.save();
    }
}

struct GuideTopic {
    title: &'static str,
    tag: &'static str,
    col: Color,
    lines: &'static [&'static str],
}

const GUIDE_TOPICS: [GuideTopic; 4] = [
    GuideTopic {
        title: "Cadência (Lim. 2.0)",
        tag: "Padrão: Front-Edge",
        col: ACCENT,
        lines: &[
            "• Front-Edge (padrão sem VRR): sincroniza antes do Present() com PLL suave contra VBlank — melhor ritmo em telas sem VRR.",
            "• Async (VRR): espera após o Present() com calibração de TSC (MWAITX/TPAUSE dinâmico) — menor latência em G-Sync/FreeSync.",
            "• Reflex / Anti-Lag 2 / XeLL: paridade multi-vendor de baixa latência (NVIDIA DX/Vulkan, AMD e Intel) e automático no Guarda FG.",
            "• Latent Sync: empurra o tearing para fora da tela com espera híbrida MWAITX/TPAUSE; exige janela sem borda e Upgrade Swapchain.",
            "• Preditivo (Zero-Fila): mede a duração real do quadro e atrasa o início da simulação para latência mínima + telemetria de jitter (±µs).",
        ],
    },
    GuideTopic {
        title: "Limitador & Silêncio",
        tag: "Auto 30–45 s / W/FPS",
        col: VIOLET,
        lines: &[
            "• Automático converge em 30–45 s (Blurbusters safe_cap em VRR ou divisor inteiro exato em tela fixa).",
            "• Dinâmico 2.0 combina GPU Busy, thread CPU, VRAM e piso VRR/LFC real do EDID (+ Modo Silêncio W/FPS).",
            "• Limitando · FPS real: com Frame Generation ativo, limita os quadros reais antes da geração.",
        ],
    },
    GuideTopic {
        title: "Upgrade Swapchain",
        tag: "FLIP_DISCARD",
        col: OK,
        lines: &[
            "• Converte a fila de quadros para Flip Model moderno (FLIP_DISCARD + ALLOW_TEARING + Waitable Object).",
            "• Reduz latência de fila, evita quedas de iFlip em janela/sem bordas e habilita o Latent Sync.",
            "• Bloqueado automaticamente em jogos com anti-cheat.",
        ],
    },
    GuideTopic {
        title: "CPU Sets (sem injeção)",
        tag: "Anti-cheat OK",
        col: WARN,
        lines: &[
            "• Aplica preferência suave do Windows (SetProcessDefaultCpuSets) para P-cores (Intel híbrido) ou CCD 0 / V-Cache (Ryzen).",
            "• Não trava afinidade rígida nem injeta DLL — 100% seguro com anti-cheat.",
            "• Em processadores com núcleos uniformes, permanece no padrão do Windows.",
        ],
    },
];

const GUIDE_OTHER_TITLE: &str = "Demais opções da barra";
const GUIDE_OTHER_BODY: &str = "Energia troca o plano enquanto o jogo roda (e devolve ao fechar). Auto HDR e HDR do Windows controlam o HDR ao abrir. Perfil DLSS escolhe o preset do driver NVIDIA (K/L/M) em jogos com nvngx_dlss.dll.";

fn guide_card_heights(w: f32) -> (bool, f32, Vec<f32>, f32) {
    let two = w >= 720.0;
    let inner_w = w - 32.0;
    let box_w = if two { (inner_w - 12.0) / 2.0 } else { inner_w };
    let text_w = (box_w - 24.0).max(80.0);
    let hs: Vec<f32> = GUIDE_TOPICS
        .iter()
        .map(|t| {
            let mut h = 38.0;
            for line in t.lines {
                h += measure(line, 12.0, Weight::Regular, Some(text_w)).1.ceil() + 4.0;
            }
            h + 8.0
        })
        .collect();
    let foot_h = Ui::banner_h(inner_w, GUIDE_OTHER_TITLE, GUIDE_OTHER_BODY);
    (two, box_w, hs, foot_h)
}

fn guide_h(w: f32) -> f32 {
    let (two, _, hs, foot_h) = guide_card_heights(w);
    let grid_h = if two {
        hs[0].max(hs[1]) + 10.0 + hs[2].max(hs[3])
    } else {
        hs.iter().sum::<f32>() + 30.0
    };
    62.0 + grid_h + 10.0 + foot_h + 16.0
}

fn guide(ui: &mut Ui, r: Rect) {
    ui.card(r);
    ui.title(rect(r.x + 16.0, r.y + 12.0, r.w - 32.0, 22.0), "Guia das opções");
    ui.c.text_fit(
        rect(r.x + 16.0, r.y + 34.0, r.w - 32.0, 18.0),
        "Como cada ajuste do Limitador 2.0 funciona na prática e quando usar cada modo.",
        12.0,
        MUTED,
        Align::Left,
        Weight::Regular,
    );

    let (two, box_w, hs, foot_h) = guide_card_heights(r.w);
    let mut y = r.y + 62.0;
    if two {
        let row_h = [hs[0].max(hs[1]), hs[2].max(hs[3])];
        for (idx, t) in GUIDE_TOPICS.iter().enumerate() {
            let col = idx % 2;
            let row = idx / 2;
            let bx = r.x + 16.0 + col as f32 * (box_w + 12.0);
            let by = y + if row == 0 { 0.0 } else { row_h[0] + 10.0 };
            let cr = rect(bx, by, box_w, row_h[row]);
            draw_guide_box(ui, cr, t);
        }
        y += row_h[0] + 10.0 + row_h[1];
    } else {
        for (idx, t) in GUIDE_TOPICS.iter().enumerate() {
            let cr = rect(r.x + 16.0, y, box_w, hs[idx]);
            draw_guide_box(ui, cr, t);
            y += hs[idx] + 10.0;
        }
        y -= 10.0;
    }

    ui.banner(rect(r.x + 16.0, y + 10.0, r.w - 32.0, foot_h), GUIDE_OTHER_TITLE, GUIDE_OTHER_BODY, ACCENT);
}

fn draw_guide_box(ui: &mut Ui, cr: Rect, t: &GuideTopic) {
    ui.c.round(cr, 10.0, BG);
    ui.c.round_line(cr, 10.0, t.col.alpha(0.28), 1.0);
    let tw = (measure_raw(&crate::i18n::tr(t.tag), 11.0, Weight::Semibold) + 16.0).max(26.0);
    ui.c.text_fit(rect(cr.x + 12.0, cr.y + 10.0, (cr.w - 32.0 - tw).max(80.0), 20.0), t.title, 13.0, TEXT, Align::Left, Weight::Semibold);
    ui.badge(cr.right() - 12.0 - tw, cr.y + 10.0, 20.0, t.tag, t.col);
    let text_w = (cr.w - 24.0).max(80.0);
    let mut ly = cr.y + 38.0;
    for line in t.lines {
        let lh = measure(line, 12.0, Weight::Regular, Some(text_w)).1.ceil();
        ui.c.text_wrap(rect(cr.x + 12.0, ly, text_w, lh + 2.0), line, 12.0, TEXT2, Weight::Regular);
        ly += lh + 4.0;
    }
}

fn log_h() -> f32 {
    208.0
}

fn log(ui: &mut Ui, app: &mut App, r: Rect) {
    let recording = app.meter.log.is_some();
    let game = !app.meter.session.exe.is_empty();
    if recording {
        ui.c.round(r, 12.0, CARD);
        ui.c.round_line(r, 12.0, REC.alpha(0.45), 1.0);
    } else {
        ui.card(r);
    }

    let (status_txt, status_col, dot) = if let Some(l) = &app.meter.log {
        let mins = l.seen / 60;
        let secs = l.seen % 60;
        (format!("{} · {:02}:{:02}", crate::i18n::tr("Gravando"), mins, secs), REC, true)
    } else if game {
        (crate::i18n::tr("Pronto para gravar").into_owned(), OK, false)
    } else {
        (crate::i18n::tr("Abra um jogo para iniciar").into_owned(), MUTED, false)
    };
    let sbw = (measure_raw(&status_txt, 11.5, Weight::Semibold) + if dot { 28.0 } else { 18.0 }).max(32.0);
    ui.title(rect(r.x + 16.0, r.y + 12.0, (r.w - 40.0 - sbw).max(120.0), 22.0), "Registro de dados");
    ui.c.text_fit(
        rect(r.x + 16.0, r.y + 34.0, (r.w - 40.0 - sbw).max(120.0), 18.0),
        "Grava cada quadro, cada segundo e a CPU de cada thread do jogo, para estudar desempenho. Só roda se você ligar.",
        12.0,
        MUTED,
        Align::Left,
        Weight::Regular,
    );
    if dot {
        ui.badge_dot_raw(r.right() - 16.0 - sbw, r.y + 14.0, 22.0, &status_txt, status_col);
    } else {
        ui.badge_raw(r.right() - 16.0 - sbw, r.y + 14.0, 22.0, &status_txt, status_col);
    }

    let (x, w) = (r.x + 16.0, (r.w - 56.0) / 3.0);
    let mut changed = false;
    ui.c.text_fit(rect(x, r.y + 62.0, w, 18.0), "Minutos de jogo gravados (0 é sem limite)", 12.0, TEXT2, Align::Left, Weight::Regular);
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
    ui.c.text_fit(rect(kx, r.y + 62.0, w, 18.0), "Ligar e desligar", 12.0, TEXT2, Align::Left, Weight::Regular);
    let hk = ui.hotkey("mt-k7", rect(kx, r.y + 82.0, w, 36.0), &mut app.cfg.hk_log);

    let bx = kx + w + 12.0;
    ui.c.text_fit(rect(bx, r.y + 62.0, w, 18.0), "Ação", 12.0, TEXT2, Align::Left, Weight::Regular);
    let bw = (w - 8.0) / 2.0;
    let act_clicked = if recording {
        ui.button_tone("mt-lgo", rect(bx, r.y + 82.0, bw, 36.0), "Parar", REC, true)
    } else {
        ui.button_prism("mt-lgo", rect(bx, r.y + 82.0, bw, 36.0), "Iniciar", game)
    };
    if act_clicked {
        app.meter_log();
    }
    if ui.button("mt-lopen", rect(bx + bw + 8.0, r.y + 82.0, bw, 36.0), "Abrir pasta", false) {
        let dir = crate::sys::gamelog::root();
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::process::Command::new(crate::sys::system_tool("explorer")).arg(&dir).spawn();
    }

    // Switch pílula (substitui o checkbox antigo).
    changed |= ui.switch_tile(
        "mt-lauto",
        rect(x, r.y + 132.0, r.w - 32.0, 58.0),
        "Começar sozinho quando um jogo abrir",
        "Inicia o registro de quadros, segundos e threads automaticamente ao entrar em jogo",
        &mut app.cfg.meter_log_auto,
    );
    if changed || hk {
        app.cfg.save();
    }
    if hk {
        app.register_hotkeys();
    }
}

fn ab_comparator_h(app: &App, _w: f32) -> f32 {
    let (a, b, rec) = app.meter.ab_state();
    let rec_h = if rec.is_some() { 26.0 } else { 0.0 };
    let table_h = if a.is_some() || b.is_some() { 28.0 + 7.0 * 26.0 + 12.0 } else { 44.0 };
    // Header (56) + buttons (42) + rec_h + table_h + padding (18)
    56.0 + 42.0 + rec_h + table_h + 18.0
}

fn ab_comparator(ui: &mut Ui, app: &mut App, r: Rect) {
    let (a_opt, b_opt, rec) = app.meter.ab_state();
    let a = a_opt.cloned();
    let b = b_opt.cloned();
    let cmp = match (&a, &b) {
        (Some(ra), Some(rb)) => Some(crate::meter::compare_ab(ra, rb)),
        _ => None,
    };
    if rec.is_some() {
        ui.c.round(r, 12.0, CARD);
        ui.c.round_line(r, 12.0, ACCENT.alpha(0.50), 1.0);
    } else {
        ui.card(r);
    }

    let (badge_txt, badge_col, dot) = if let Some((slot, sec)) = rec {
        let tag = if slot == 0 { "A" } else { "B" };
        (format!("{} {tag} · {sec}/{} s", crate::i18n::tr("Gravando"), crate::meter::AB_TARGET_SECS), REC, true)
    } else if let Some(c) = &cmp {
        let col = match c.confidence {
            crate::meter::AbConfidence::HighGain | crate::meter::AbConfidence::SignificantGain => OK,
            crate::meter::AbConfidence::HighRegression | crate::meter::AbConfidence::SignificantRegression => WARN,
            crate::meter::AbConfidence::Inconclusive => MUTED,
        };
        let p_s = format!("{:.3}", c.p_value).replace('.', crate::i18n::comma());
        let d_s = format!("{:+.2}", c.cliffs_delta).replace('.', crate::i18n::comma());
        (format!("{} · p={p_s} · d={d_s}", crate::i18n::tr(c.confidence.label())), col, false)
    } else {
        (crate::i18n::tr("Pronto").into_owned(), MUTED, false)
    };
    let bw_badge = (measure_raw(&badge_txt, 11.5, Weight::Semibold) + if dot { 28.0 } else { 18.0 }).max(32.0);
    ui.c.text_fit(
        rect(r.x + 16.0, r.y + 12.0, (r.w - 40.0 - bw_badge).max(160.0), 22.0),
        "Comparador A/B (60 s — Antes vs Depois)",
        15.0,
        TEXT,
        Align::Left,
        Weight::Semibold,
    );
    ui.c.text_fit(
        rect(r.x + 16.0, r.y + 34.0, (r.w - 40.0 - bw_badge).max(120.0), 18.0),
        "Compara duas capturas de 60 s em FPS, 1%/0,1% low, erro de animação, latência, engasgos e FPS/Watt (Mann-Whitney U).",
        12.0,
        MUTED,
        Align::Left,
        Weight::Regular,
    );
    if dot {
        ui.badge_dot_raw(r.right() - 16.0 - bw_badge, r.y + 14.0, 22.0, &badge_txt, badge_col);
    } else {
        ui.badge_raw(r.right() - 16.0 - bw_badge, r.y + 14.0, 22.0, &badge_txt, badge_col);
    }

    let inner_x = r.x + 16.0;
    let inner_w = r.w - 32.0;
    let mut y = r.y + 58.0;
    let btn_w = (inner_w - 24.0) / 4.0;
    let playing = !app.meter.session.exe.is_empty();
    let rec_a = rec.is_some_and(|(s, _)| s == 0);
    let rec_b = rec.is_some_and(|(s, _)| s == 1);

    let act_a = if rec_a {
        ui.button_tone("mt-ab-a", rect(inner_x, y, btn_w, 34.0), "Parar A", REC, true)
    } else {
        ui.button_prism("mt-ab-a", rect(inner_x, y, btn_w, 34.0), "Gravar A (60s)", playing && !rec_b)
    };
    if act_a {
        if rec_a { app.meter.ab_stop(); } else { app.meter.ab_start(0); }
    }
    let act_b = if rec_b {
        ui.button_tone("mt-ab-b", rect(inner_x + btn_w + 8.0, y, btn_w, 34.0), "Parar B", REC, true)
    } else {
        ui.button_prism("mt-ab-b", rect(inner_x + btn_w + 8.0, y, btn_w, 34.0), "Gravar B (60s)", playing && !rec_a)
    };
    if act_b {
        if rec_b { app.meter.ab_stop(); } else { app.meter.ab_start(1); }
    }
    let has_any = a.is_some() || b.is_some();
    if ui.button("mt-ab-swap", rect(inner_x + (btn_w + 8.0) * 2.0, y, btn_w, 34.0), "Trocar A↔B", false) && has_any {
        app.meter.ab_swap();
    }
    if ui.button("mt-ab-clr", rect(inner_x + (btn_w + 8.0) * 3.0, y, btn_w, 34.0), "Limpar", false) && (has_any || rec.is_some()) {
        app.meter.ab_clear();
    }
    y += 42.0;

    if let Some((_, sec)) = rec {
        let bar = rect(inner_x, y + 6.0, inner_w, 10.0);
        ui.c.round(bar, 5.0, BG);
        let frac = (sec as f32 / crate::meter::AB_TARGET_SECS as f32).clamp(0.02, 1.0);
        ui.c.round(rect(bar.x, bar.y, bar.w * frac, bar.h), 5.0, ACCENT);
        y += 26.0;
    }

    if a.is_none() && b.is_none() {
        let box_r = rect(inner_x, y, inner_w, 38.0);
        ui.c.round(box_r, 8.0, BG);
        ui.c.round_line(box_r, 8.0, LINE, 1.0);
        ui.c.text_fit(box_r.inset_xy(12.0, 0.0), "Abra um jogo, grave A (Antes), troque um ajuste e grave B (Depois) para ver o ganho real.", 12.0, MUTED, Align::Left, Weight::Regular);
        return;
    }

    let tbl = rect(inner_x, y, inner_w, 28.0 + 7.0 * 26.0);
    ui.c.round(tbl, 9.0, BG);
    ui.c.round_line(tbl, 9.0, LINE, 1.0);
    let col0 = tbl.w * 0.34;
    let col1 = tbl.w * 0.22;
    let col2 = tbl.w * 0.22;
    let col3 = tbl.w - col0 - col1 - col2;
    let hdr_y = tbl.y + 4.0;
    let a_hdr = a.as_ref().map_or_else(|| crate::i18n::tr("Antes (A)").into_owned(), |ra| format!("A · {} ({}s)", ra.game, ra.duration_s));
    let b_hdr = b.as_ref().map_or_else(|| crate::i18n::tr("Depois (B)").into_owned(), |rb| format!("B · {} ({}s)", rb.game, rb.duration_s));
    ui.c.text_fit(rect(tbl.x + 12.0, hdr_y, col0 - 14.0, 20.0), "Métrica", 11.5, MUTED, Align::Left, Weight::Semibold);
    ui.c.text_fit_raw(rect(tbl.x + col0, hdr_y, col1 - 8.0, 20.0), &a_hdr, 11.5, TEXT2, Align::Right, Weight::Semibold);
    ui.c.text_fit_raw(rect(tbl.x + col0 + col1, hdr_y, col2 - 8.0, 20.0), &b_hdr, 11.5, TEXT2, Align::Right, Weight::Semibold);
    ui.c.text_fit(rect(tbl.x + col0 + col1 + col2, hdr_y, col3 - 12.0, 20.0), "Delta", 11.5, ACCENT, Align::Right, Weight::Semibold);
    ui.c.line(tbl.x + 10.0, tbl.y + 27.0, tbl.right() - 10.0, tbl.y + 27.0, LINE, 1.0);

    let fmt_opt = |v: Option<String>| v.unwrap_or_else(|| "—".to_string());
    let delta_col = |good: bool, zero: bool| if zero { MUTED } else if good { OK } else { WARN };
    let rows: [(&str, String, String, String, Color); 7] = [
        (
            "FPS médio",
            fmt_opt(a.as_ref().map(|x| fmt_dec1(x.avg_fps))),
            fmt_opt(b.as_ref().map(|x| fmt_dec1(x.avg_fps))),
            cmp.as_ref().map_or("—".into(), |c| format!("{:+.1} ({:+.1}%)", c.avg_fps_delta, c.avg_fps_pct)),
            cmp.as_ref().map_or(MUTED, |c| delta_col(c.avg_fps_delta > 0.0, c.avg_fps_delta.abs() < 0.2)),
        ),
        (
            "1% Low (FPS)",
            fmt_opt(a.as_ref().map(|x| fmt_dec1(x.p1_fps))),
            fmt_opt(b.as_ref().map(|x| fmt_dec1(x.p1_fps))),
            cmp.as_ref().map_or("—".into(), |c| format!("{:+.1} ({:+.1}%)", c.p1_delta, c.p1_pct)),
            cmp.as_ref().map_or(MUTED, |c| delta_col(c.p1_delta > 0.0, c.p1_delta.abs() < 0.2)),
        ),
        (
            "0,1% Low (FPS)",
            fmt_opt(a.as_ref().map(|x| fmt_dec1(x.p01_fps))),
            fmt_opt(b.as_ref().map(|x| fmt_dec1(x.p01_fps))),
            cmp.as_ref().map_or("—".into(), |c| format!("{:+.1} ({:+.1}%)", c.p01_delta, c.p01_pct)),
            cmp.as_ref().map_or(MUTED, |c| delta_col(c.p01_delta > 0.0, c.p01_delta.abs() < 0.2)),
        ),
        (
            "Erro de animação (ms)",
            fmt_opt(a.as_ref().map(|x| format!("{:.2}", x.anim_error_ms))),
            fmt_opt(b.as_ref().map(|x| format!("{:.2}", x.anim_error_ms))),
            cmp.as_ref().map_or("—".into(), |c| format!("{:+.2} ms", c.anim_err_delta)),
            cmp.as_ref().map_or(MUTED, |c| delta_col(c.anim_err_delta < 0.0, c.anim_err_delta.abs() < 0.05)),
        ),
        (
            "Display Latency (ms)",
            fmt_opt(a.as_ref().map(|x| fmt_dec1(x.display_latency_ms))),
            fmt_opt(b.as_ref().map(|x| fmt_dec1(x.display_latency_ms))),
            cmp.as_ref().map_or("—".into(), |c| format!("{:+.1} ms", c.display_lat_delta)),
            cmp.as_ref().map_or(MUTED, |c| delta_col(c.display_lat_delta < 0.0, c.display_lat_delta.abs() < 0.2)),
        ),
        (
            "Engasgos",
            fmt_opt(a.as_ref().map(|x| x.stutters.to_string())),
            fmt_opt(b.as_ref().map(|x| x.stutters.to_string())),
            cmp.as_ref().map_or("—".into(), |c| format!("{:+}", c.stutters_delta)),
            cmp.as_ref().map_or(MUTED, |c| delta_col(c.stutters_delta < 0, c.stutters_delta == 0)),
        ),
        (
            "Eficiência (FPS/W)",
            fmt_opt(a.as_ref().map(|x| format!("{:.2}", x.fps_per_watt))),
            fmt_opt(b.as_ref().map(|x| format!("{:.2}", x.fps_per_watt))),
            cmp.as_ref().map_or("—".into(), |c| format!("{:+.2} ({:+.1}%)", c.fps_per_watt_delta, c.fps_per_watt_pct)),
            cmp.as_ref().map_or(MUTED, |c| delta_col(c.fps_per_watt_delta > 0.0, c.fps_per_watt_delta.abs() < 0.01)),
        ),
    ];
    for (idx, (name, va, vb, vd, dcol)) in rows.iter().enumerate() {
        let ry = tbl.y + 29.0 + idx as f32 * 26.0;
        if idx % 2 == 1 {
            ui.c.fill(rect(tbl.x + 2.0, ry, tbl.w - 4.0, 26.0), CARD.alpha(0.45));
        }
        ui.c.text_fit(rect(tbl.x + 12.0, ry, col0 - 14.0, 26.0), name, 12.0, TEXT2, Align::Left, Weight::Regular);
        ui.c.text_fit_raw(rect(tbl.x + col0, ry, col1 - 8.0, 26.0), va, 12.0, TEXT, Align::Right, Weight::Regular);
        ui.c.text_fit_raw(rect(tbl.x + col0 + col1, ry, col2 - 8.0, 26.0), vb, 12.0, TEXT, Align::Right, Weight::Regular);
        ui.c.text_fit_raw(rect(tbl.x + col0 + col1 + col2, ry, col3 - 12.0, 26.0), vd, 12.0, *dcol, Align::Right, Weight::Semibold);
    }
}

fn radar_causes(app: &App) -> Vec<(Cause, String, Color)> {
    let stats = &app.meter.stats;
    let has_live = !stats.strip.is_empty();
    let mut out = Vec::new();
    if !has_live {
        return out;
    }
    let live = app.meter.live_findings(&app.cfg);
    if !live.is_empty() {
        for (cause, count, worst_ms, offender) in live.into_iter().take(4) {
            let lbl = if !offender.is_empty() {
                format!("{count}× · {offender}")
            } else {
                format!("{count}× · {} ms", fmt_dec1(worst_ms))
            };
            out.push((cause, lbl, WARN));
        }
        return out;
    }
    if stats.iflip_drops > 0 || (!stats.present_mode.is_direct() && stats.present_mode != crate::sys::frames::PresentMode::Unknown) {
        let lbl = crate::i18n::tr("{}× · quedas iFlip").replace("{}", &stats.iflip_drops.max(1).to_string());
        out.push((Cause::DwmFallback, lbl, WARN));
    }
    let vram_ratio = if app.snap.gpu.total > 0 { app.snap.gpu.used as f32 / app.snap.gpu.total as f32 } else { 0.0 };
    if vram_ratio >= 0.92 {
        out.push((Cause::VramSpill, format!("VRAM {:.0}%", vram_ratio * 100.0), WARN));
    }
    if stats.spikes_1m > 0 {
        let lbl = format!("{}× · {} ms", stats.spikes_1m, fmt_dec1(stats.worst));
        let cause = if app.meter.session.engine.is_unity() {
            Cause::UnityGc
        } else if app.snap.gpu.util >= 97.0 {
            Cause::GpuQueueSat
        } else {
            Cause::ShaderPso
        };
        out.push((cause, lbl, WARN));
    }
    out
}

fn radar_h(app: &App, w: f32) -> f32 {
    let has_live = !app.meter.stats.strip.is_empty();
    let causes = radar_causes(app);
    let inner_w = w - 32.0;
    let pm2_h = if has_live { 36.0 } else { 0.0 };
    let cards_h = if has_live && causes.is_empty() {
        Ui::banner_h(inner_w, "", "Nenhum engasgo detectado nos últimos 60 segundos.") + 12.0
    } else if has_live {
        causes.iter().map(|(c, _, _)| {
            let h = measure(c.hint(app.meter.session.engine), 12.0, Weight::Regular, Some(inner_w - 24.0)).1.ceil();
            42.0 + h + 10.0
        }).sum()
    } else {
        let intro = Ui::banner_h(inner_w, "", "Abra um jogo para monitorar picos ao vivo. O Radar também gera o relatório completo no resumo do Registro de dados.");
        let refs = [Cause::BackgroundCpuThief, Cause::ShaderPso, Cause::VrrLfcBoundary];
        let rh: f32 = refs.iter().map(|c| {
            let h = measure(c.hint(crate::games::EngineKind::Unknown), 12.0, Weight::Regular, Some(inner_w - 24.0)).1.ceil();
            40.0 + h + 8.0
        }).sum();
        intro + 12.0 + rh
    };
    // Header (62) + pm2_h + chart box (122) + gap (12) + cards_h + bottom padding (16)
    62.0 + pm2_h + 122.0 + 12.0 + cards_h + 16.0
}

fn radar(ui: &mut Ui, app: &App, r: Rect) {
    ui.card_hero(r);
    let stats = &app.meter.stats;
    let has_live = !stats.strip.is_empty();
    let median_ms = if stats.median_ms > 0.0 { stats.median_ms } else if stats.ms > 0.0 { stats.ms } else { 0.0 };
    let thr = stutter::spike_threshold(median_ms);

    let mut bx = r.right() - 16.0;
    if has_live {
        let med_lbl = crate::i18n::tr("Mediana {} ms").replace("{}", &fmt_dec1(median_ms));
        let mw = (measure_raw(&med_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
        if bx - mw > r.x + 280.0 {
            bx -= mw;
            ui.badge_raw(bx, r.y + 12.0, 22.0, &med_lbl, ACCENT);
            bx -= 6.0;
        }
        let sp_lbl = crate::i18n::tr("{} engasgos ({}%)")
            .replacen("{}", &stats.spikes_1m.to_string(), 1)
            .replacen("{}", &fmt_dec1(stats.stutter_pct), 1);
        let sw = (measure_raw(&sp_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
        if bx - sw > r.x + 280.0 {
            bx -= sw;
            ui.badge_raw(bx, r.y + 12.0, 22.0, &sp_lbl, if stats.spikes_1m > 0 { WARN } else { OK });
            bx -= 6.0;
        }
        let pm_lbl = stats.present_mode.label();
        let pm_col = if stats.present_mode.is_direct() { OK } else if stats.present_mode == crate::sys::frames::PresentMode::Unknown { MUTED } else { WARN };
        let pw = (measure_raw(&crate::i18n::tr(pm_lbl), 11.5, Weight::Semibold) + 18.0).max(28.0);
        if bx - pw > r.x + 280.0 {
            bx -= pw;
            ui.badge(bx, r.y + 12.0, 22.0, pm_lbl, pm_col);
            bx -= 6.0;
        }
    } else {
        let iw = (measure_raw(&crate::i18n::tr("Aguardando jogo"), 11.5, Weight::Semibold) + 18.0).max(28.0);
        if bx - iw > r.x + 280.0 {
            bx -= iw;
            ui.badge(bx, r.y + 12.0, 22.0, "Aguardando jogo", MUTED);
            bx -= 6.0;
        }
    }

    ui.title(rect(r.x + 16.0, r.y + 12.0, (bx - (r.x + 16.0) - 8.0).max(160.0), 22.0), "Radar determinístico de engasgos (últimos 60 s · zero IA)");
    ui.c.text_fit(
        rect(r.x + 16.0, r.y + 34.0, r.w - 32.0, 18.0),
        "Correlaciona picos (> 2× mediana e +12 ms) com threads nomeadas, VRAM/PCIe, disco, iFlip/DWM e GPU",
        12.0,
        MUTED,
        Align::Left,
        Weight::Regular,
    );

    // Faixa PresentMon v2 ao vivo (CPUBusy, GPUBusy, DisplayLatency, AnimationError, FG)
    let mut chart_top = r.y + 62.0;
    if has_live {
        let mut px = r.x + 16.0;
        let max_px = r.right() - 16.0;
        let mut pills: Vec<(String, Color)> = Vec::new();
        if let Some(c) = stats.cpu_busy_ms {
            pills.push((format!("CPU Busy {} ms", fmt_dec1(c)), TEXT2));
        }
        if let Some(g) = stats.gpu_busy_ms {
            pills.push((format!("GPU Busy {} ms", fmt_dec1(g)), TEXT2));
        }
        if stats.bottleneck != crate::sys::frames::Bottleneck::Unknown {
            let col = match stats.bottleneck {
                crate::sys::frames::Bottleneck::CpuBound | crate::sys::frames::Bottleneck::GpuBound => WARN,
                crate::sys::frames::Bottleneck::Limited => ACCENT,
                _ => OK,
            };
            pills.push((crate::i18n::tr(stats.bottleneck.label()).into_owned(), col));
        }
        if let Some(dl) = stats.display_latency_ms {
            pills.push((format!("Display Lat {} ms", fmt_dec1(dl)), ACCENT));
        }
        if let Some(ae) = stats.anim_error_ms {
            pills.push((format!("Anim Error {:.2} ms", ae), if ae >= 3.0 { WARN } else { OK }));
        }
        if let Some(m) = stats.fg_mult {
            let sim = stats.fg_sim_fps.unwrap_or(stats.fps / m.max(1) as f32);
            pills.push((format!("FG {m}x · {sim:.0}→{:.0} FPS", stats.fps), VIOLET));
        }
        for (txt, col) in pills {
            let pw = (measure_raw(&txt, 11.5, Weight::Semibold) + 18.0).max(28.0);
            if px + pw <= max_px {
                px += ui.badge_raw(px, chart_top, 24.0, &txt, col) + 6.0;
            }
        }
        chart_top += 36.0;
    }

    // Gráfico de frame time ao vivo
    let chart_box = rect(r.x + 16.0, chart_top, r.w - 32.0, 122.0);
    ui.c.round(chart_box, 10.0, BG);
    ui.c.round_line(chart_box, 10.0, BORDER, 1.0);
    let left_meta = if has_live {
        crate::i18n::tr("Frame time ao vivo (ms) · Limiar de engasgo: {} ms").replace("{}", &fmt_dec1(thr))
    } else {
        crate::i18n::tr("Frame time ao vivo (ms) · Limiar automático: > 2× mediana e +12 ms").into_owned()
    };
    let right_meta = if has_live {
        format!(
            "{}: {} ms · {}: {}",
            crate::i18n::tr("Pior pico"),
            fmt_dec1(stats.worst),
            crate::i18n::tr("Quedas iFlip"),
            stats.iflip_drops
        )
    } else {
        crate::i18n::tr("Sem sessão ativa").into_owned()
    };
    let half_w = (chart_box.w - 28.0) / 2.0;
    ui.c.text_fit_raw(rect(chart_box.x + 14.0, chart_box.y + 8.0, half_w + 40.0, 18.0), &left_meta, 11.5, MUTED, Align::Left, Weight::Regular);
    ui.c.text_fit_raw(rect(chart_box.right() - 14.0 - (half_w - 30.0), chart_box.y + 8.0, (half_w - 30.0).max(80.0), 18.0), &right_meta, 11.5, if stats.worst > thr && has_live { WARN } else { TEXT2 }, Align::Right, Weight::Semibold);

    let plot = rect(chart_box.x + 14.0, chart_box.y + 30.0, chart_box.w - 28.0, 82.0);
    if has_live && stats.strip.len() >= 2 {
        let max_v = stats.strip.iter().copied().fold(thr * 1.35, f32::max).max(35.0);
        let y_of = |ms: f32| plot.bottom() - 4.0 - (ms.clamp(0.0, max_v) / max_v) * (plot.h - 10.0);
        let thr_y = y_of(thr);
        ui.c.line(plot.x, thr_y, plot.right(), thr_y, WARN.alpha(0.45), 1.0);
        let dx = plot.w / (stats.strip.len() - 1) as f32;
        for (idx, pair) in stats.strip.windows(2).enumerate() {
            let x0 = plot.x + idx as f32 * dx;
            let x1 = plot.x + (idx + 1) as f32 * dx;
            let y0 = y_of(pair[0]);
            let y1 = y_of(pair[1]);
            let col = if pair[1] > thr || pair[0] > thr { WARN } else { ACCENT };
            ui.c.line(x0, y0, x1, y1, col, 1.8);
        }
        for (idx, &ms) in stats.strip.iter().enumerate() {
            if ms > thr {
                ui.c.circle(plot.x + idx as f32 * dx, y_of(ms), 3.2, WARN);
            }
        }
    } else {
        ui.c.line(plot.x, plot.y + plot.h * 0.5, plot.right(), plot.y + plot.h * 0.5, LINE, 1.0);
        ui.c.text_fit(plot, "Abra um jogo com o medidor para ver a linha de frame time e o Radar ao vivo.", 12.5, MUTED, Align::Center, Weight::Regular);
    }

    // Diagnósticos ao vivo ou referência das causas monitoradas
    let mut y = chart_box.bottom() + 12.0;
    let inner_w = r.w - 32.0;
    let causes = radar_causes(app);
    if has_live && causes.is_empty() {
        let msg = "Nenhum engasgo detectado nos últimos 60 segundos.";
        let bh = Ui::banner_h(inner_w, "", msg);
        ui.banner(rect(r.x + 16.0, y, inner_w, bh), "", msg, OK);
    } else if has_live {
        for (cause, stat, col) in causes {
            let hint = cause.hint(app.meter.session.engine);
            let hh = measure(hint, 12.0, Weight::Regular, Some(inner_w - 24.0)).1.ceil();
            let cr = rect(r.x + 16.0, y, inner_w, 42.0 + hh);
            ui.c.round(cr, 9.0, BG);
            ui.c.round_line(cr, 9.0, col.alpha(0.32), 1.0);
            let bw = (measure_raw(&stat, 11.5, Weight::Semibold) + 18.0).max(28.0);
            ui.c.text_fit(rect(cr.x + 12.0, cr.y + 8.0, (cr.w - 30.0 - bw).max(80.0), 20.0), cause.title(), 13.0, TEXT, Align::Left, Weight::Semibold);
            ui.badge_raw(cr.right() - 12.0 - bw, cr.y + 8.0, 20.0, &stat, col);
            ui.c.text_wrap(rect(cr.x + 12.0, cr.y + 32.0, cr.w - 24.0, hh + 4.0), hint, 12.0, TEXT2, Weight::Regular);
            y += cr.h + 10.0;
        }
    } else {
        let intro = "Abra um jogo para monitorar picos ao vivo. O Radar também gera o relatório completo no resumo do Registro de dados.";
        let bh = Ui::banner_h(inner_w, "", intro);
        ui.banner(rect(r.x + 16.0, y, inner_w, bh), "", intro, ACCENT);
        y += bh + 12.0;
        for (cause, tag, col) in [
            (Cause::BackgroundCpuThief, "CPU 2º plano", WARN),
            (Cause::ShaderPso, "Shaders / PSO", WARN),
            (Cause::VrrLfcBoundary, "Borda VRR / LFC", ACCENT),
        ] {
            let hint = cause.hint(crate::games::EngineKind::Unknown);
            let hh = measure(hint, 12.0, Weight::Regular, Some(inner_w - 24.0)).1.ceil();
            let cr = rect(r.x + 16.0, y, inner_w, 40.0 + hh);
            ui.c.round(cr, 9.0, BG);
            ui.c.round_line(cr, 9.0, LINE, 1.0);
            let bw = (measure_raw(&crate::i18n::tr(tag), 11.5, Weight::Semibold) + 18.0).max(28.0);
            ui.c.text_fit(rect(cr.x + 12.0, cr.y + 8.0, (cr.w - 30.0 - bw).max(80.0), 20.0), cause.title(), 13.0, TEXT, Align::Left, Weight::Semibold);
            ui.badge(cr.right() - 12.0 - bw, cr.y + 8.0, 20.0, tag, col);
            ui.c.text_wrap(rect(cr.x + 12.0, cr.y + 30.0, cr.w - 24.0, hh + 4.0), hint, 12.0, TEXT2, Weight::Regular);
            y += cr.h + 8.0;
        }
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

#[cfg(debug_assertions)]
pub fn test_fill(app: &mut App, mode: &str) {
    use crate::config::MeterGame;
    TAB.set(1);
    match mode {
        "meter-empty" => {
            app.cfg.meter_games.clear();
            SELECTED_GAME.with(|s| s.borrow_mut().clear());
        }
        "meter-list" => {
            app.cfg.meter_games = vec![
                MeterGame {
                    exe: "QueensDomain-Win64-Shipping.exe".into(),
                    limit_mode: 3,
                    limit_fps: 59,
                    limit_real: true,
                    inject: true,
                    swap_upgrade: true,
                    pace_mode: crate::sys::inject::PACE_DEFAULT,
                    last: crate::config::today(),
                    ..Default::default()
                },
                MeterGame {
                    exe: "DreadDelusion.exe".into(),
                    limit_mode: 0,
                    limit_real: true,
                    inject: true,
                    pace_mode: crate::sys::inject::PACE_DEFAULT,
                    last: crate::config::today(),
                    ..Default::default()
                },
                MeterGame {
                    exe: "LongTitleActionRPGExample-Win64-Shipping.exe".into(),
                    limit_mode: 2,
                    limit_fps: 116,
                    limit_real: true,
                    inject: true,
                    cpu_sets: 1,
                    pace_mode: crate::sys::inject::PACE_ASYNC as u8,
                    last: crate::config::today(),
                    ..Default::default()
                },
            ];
            SELECTED_GAME.with(|s| *s.borrow_mut() = "queensdomain-win64-shipping.exe".into());
        }
        _ => {}
    }
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let def_x = a.right() - 124.0;
    defaults_button(ui, app, def_x, Defaults::Meter, "Volta atalhos, opacidade, itens e regras ao padrão. A lista de jogos continua salva.");

    // Cabeçalho com título + badges ao vivo (jogo ativo, HDR automático, PawnIO).
    let title_w = measure("Medidor", 24.0, Weight::Semibold, None).0 + 8.0;
    ui.c.text(rect(x, 22.0, title_w, 32.0), "Medidor", 24.0, TEXT, Align::Left, Weight::Semibold);
    let mut bx = x + title_w + 8.0;
    let max_bx = def_x - 14.0;
    if !app.meter.session.exe.is_empty() {
        let gname = app_name(&app.meter.session.exe);
        let gw = (measure_raw(gname, 11.5, Weight::Semibold) + 28.0).max(38.0);
        if bx + gw <= max_bx {
            bx += ui.badge_dot_raw(bx, 27.0, 22.0, gname, ACCENT) + 6.0;
        }
    }
    let (hdr_lbl, hdr_col) = if app.cfg.meter_hdr != 0 { ("HDR automático", VIOLET) } else { ("HDR desligado", MUTED) };
    let hw = (measure_raw(&crate::i18n::tr(hdr_lbl), 11.5, Weight::Semibold) + 18.0).max(28.0);
    if bx + hw <= max_bx {
        bx += ui.badge(bx, 27.0, 22.0, hdr_lbl, hdr_col) + 6.0;
    }
    let pawn_ok = pawnio_installed();
    let pawn_lbl = format!("PawnIO: {}", crate::i18n::tr(if pawn_ok { "Instalado" } else { "Não instalado" }));
    let pw = (measure_raw(&pawn_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
    if bx + pw <= max_bx {
        ui.badge_raw(bx, 27.0, 22.0, &pawn_lbl, if pawn_ok { OK } else { WARN });
    }
    ui.c.text_fit(
        rect(x, 54.0, (def_x - x - 14.0).max(160.0), 20.0),
        "Leitor de performance, Limitador 2.0, Reflex, Guarda FG e HDR automático por jogo.",
        13.5,
        MUTED,
        Align::Left,
        Weight::Regular,
    );

    let visible_n = shown(app).len();
    let rec = app.meter.log.is_some();
    let tab_names = [
        crate::i18n::tr("Geral & Sobreposição").into_owned(),
        format!("{} ({visible_n})", crate::i18n::tr("Limitador 2.0 & Jogos")),
        if rec {
            format!("{} · REC", crate::i18n::tr("Radar & Registros"))
        } else {
            crate::i18n::tr("Radar & Registros").into_owned()
        },
    ];
    let mut tab = TAB.get().min(2);
    #[cfg(debug_assertions)]
    {
        if tab != 1 && matches!(std::env::args().find_map(|s| s.strip_prefix("--test-page=").map(str::to_string)).as_deref(), Some("meter-list" | "meter-empty")) {
            tab = 1;
        }
    }
    let test_bottom = {
        #[cfg(debug_assertions)]
        {
            std::env::var("PRISMA_TEST_BOTTOM").is_ok_and(|v| v == "1")
        }
        #[cfg(not(debug_assertions))]
        {
            false
        }
    };
    if test_bottom {
        tab = 1;
    }
    ui.tabs("mt-tab", x, 86.0, &tab_names, &mut tab, true, rec.then_some(2));
    TAB.set(tab);

    let top = 132.0;
    let view = rect(x, top, w, (a.h - top - 20.0).max(80.0));
    let scroll_key = match tab {
        0 => "meter-0",
        1 => "meter-1",
        _ => "meter-2",
    };
    if test_bottom {
        ui.stick_bottom(scroll_key);
    }

    match tab {
        0 => {
            let h1 = general_h(w);
            let h2 = items_h(w);
            ui.begin_scroll(scroll_key, view, h1 + 14.0 + h2 + 12.0);
            items(ui, app, rect(x, top + h1 + 14.0, w, h2));
            general(ui, app, rect(x, top, w, h1));
            ui.end_scroll();
        }
        1 => {
            let hl = limiter_h(w);
            let hg = games_h(app, w);
            let he = guide_h(w);
            ui.begin_scroll(scroll_key, view, hl + 14.0 + hg + 14.0 + he + 12.0);
            guide(ui, rect(x, top + hl + 14.0 + hg + 14.0, w, he));
            games(ui, app, rect(x, top + hl + 14.0, w, hg));
            limiter(ui, app, rect(x, top, w, hl));
            ui.end_scroll();
        }
        _ => {
            let hl = log_h();
            let hab = ab_comparator_h(app, w);
            let hr = radar_h(app, w);
            ui.begin_scroll(scroll_key, view, hl + 14.0 + hab + 14.0 + hr + 12.0);
            log(ui, app, rect(x, top, w, hl));
            ab_comparator(ui, app, rect(x, top + hl + 14.0, w, hab));
            radar(ui, app, rect(x, top + hl + 14.0 + hab + 14.0, w, hr));
            ui.end_scroll();
        }
    }
}

//! Menu do HDR do Prisma por cima do jogo: o atalho abre, os ajustes vão ao vivo pela memória
//! compartilhada (incluindo Inspetor de Nits / Gamut BT.2020 ao vivo, Black Floor Toe, Auto-Knee,
//! OLED Anti-ABL, Debanding e telemetria `MaxCLL`/`FALL` em tempo real) e, ao fechar com mudanças,
//! pergunta se salva no perfil do jogo (`config.ini` + `hdr_extra.ini`).

use std::time::{Duration, Instant};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::config::HdrGame;
use crate::overlays::{focus_monitor, register};
use crate::sys::autohdr;
use crate::sys::inject::{
    Hdr, HdrLive, HdrTelemetry, HDR_FLAG_ANTI_ABL, HDR_FLAG_AUTO_KNEE, HDR_FLAG_DEBAND,
    INSPECTOR_LABELS, INSPECTOR_OFF, INSPECTOR_SPLIT,
};
use crate::ui::gfx::*;
use crate::ui::layered::{create_overlay, Layered};
use crate::ui::{Ui, UiState};

const W: f32 = 492.0;
const PAD: f32 = 16.0;
/// Os 8 ajustes principais, um por linha.
const KNOBS_N: usize = crate::pages::hdr::KNOBS.len();
const KNOBS_H: f32 = KNOBS_N as f32 * 48.0;
/// Linhas extras navegáveis no menu: Black Floor Toe, Inspetor ao vivo, toggles (Deband/Auto-Knee/Anti-ABL) e botões.
const ROW_TOE: usize = KNOBS_N;
const ROW_INSPECTOR: usize = KNOBS_N + 1;
const ROW_TOGGLES: usize = KNOBS_N + 2;
const ROW_BUTTONS: usize = KNOBS_N + 3;
const TOTAL_ROWS: usize = KNOBS_N + 4;
/// Teclas do menu; o atalho de cada uma é a posição + 1.
const KEYS: [VIRTUAL_KEY; 6] = [VK_ESCAPE, VK_RETURN, VK_UP, VK_DOWN, VK_LEFT, VK_RIGHT];
/// Confere duas vezes por segundo se o jogo ainda está aberto e atualiza telemetria ao vivo.
const TIMER_GAME: usize = 1;
/// Analisar: quanto tempo mede e quantos quadros precisam contar (fora pausa e carregamento).
const SCAN_TIME: Duration = Duration::from_secs(10);
const SCAN_FRAMES: u32 = 60;

enum Act {
    Close,
    Save,
    Discard,
}

pub struct HdrMenu {
    surface: Layered,
    ui: UiState,
    live: Option<HdrLive>,
    /// Posição do jogo em `hdr_games`; sem ela não há perfil onde salvar.
    game: Option<usize>,
    pid: u32,
    exe: String,
    name: String,
    start: Hdr,
    now: Hdr,
    /// Calibração da tela e a base do Automático do jogo (com a análise).
    cal: Hdr,
    base: Hdr,
    /// Automático: o que mudar aqui vira ajuste fino sobre `base`. Fora dele, os ajustes do Manual.
    auto: bool,
    start_auto: bool,
    /// Medida do Analisar em curso e quando começou.
    scanning: Option<(u32, Instant)>,
    /// O que a última análise mediu, ou por que não mediu.
    note: String,
    asking: bool,
    /// Linha selecionada (0..7 knobs, 8 Black Floor Toe, 9 Inspetor, 10 toggles, 11 botões).
    row: usize,
    /// Coluna selecionada nas linhas com múltiplos controles (`ROW_TOGGLES` e `ROW_BUTTONS`).
    col: usize,
    press: bool,
}

/// Botões da linha de baixo: Voltar ao automático, Analisar (só com perfil do jogo) e Fechar.
const BUTTONS: usize = 3;

unsafe extern "system" fn menu_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP => {
            let scale = windows::Win32::UI::HiDpi::GetDpiForWindow(h) as f32 / 96.0;
            let (x, y) = ((l.0 & 0xffff) as i16 as f32 / scale, ((l.0 >> 16) & 0xffff) as i16 as f32 / scale);
            crate::app::with(|a| a.hdr_menu_mouse(m, x, y));
            LRESULT(0)
        }
        WM_HOTKEY => {
            if let Some(&k) = KEYS.get(w.0.wrapping_sub(1)) {
                crate::app::with(|a| a.hdr_menu_keydown(k));
            }
            LRESULT(0)
        }
        WM_TIMER => {
            crate::app::with(|a| a.hdr_menu_watch());
            LRESULT(0)
        }
        _ => DefWindowProcW(h, m, w, l),
    }
}

fn telemetry_line(t: &HdrTelemetry) -> String {
    let mut parts = Vec::new();
    if t.live_peak > 0.0 || t.live_fall > 0.0 {
        parts.push(format!("MaxCLL {:.0} nits · FALL {:.0} nits", t.live_peak, t.live_fall));
    }
    if t.dyn_peak > 0.0 {
        parts.push(format!("Auto-Knee {:.0} nits", t.dyn_peak));
    }
    if t.abl_gain < 0.995 {
        parts.push(format!("ABL {:.0}%", t.abl_gain * 100.0));
    }
    if !t.win_hdr_active {
        parts.push("Win HDR: OFF (SDR)".into());
    }
    if t.vk_present_us > 0 {
        parts.push(format!("Vk {:.1} ms", t.vk_present_us as f32 / 1000.0));
    }
    parts.join(" · ")
}

impl HdrMenu {
    pub fn new() -> Self {
        register(w!("PrismaHdrMenu"), menu_proc);
        let hwnd = create_overlay(w!("PrismaHdrMenu"), false);
        // Fora de fotos e vídeos: o menu é só para quem joga.
        crate::capture::hide_from_capture(hwnd);
        let h = Hdr::from_profile(None);
        Self {
            surface: Layered::new(hwnd),
            ui: UiState::default(),
            live: None,
            game: None,
            pid: 0,
            exe: String::new(),
            name: String::new(),
            start: h,
            now: h,
            cal: h,
            base: h,
            auto: true,
            start_auto: true,
            scanning: None,
            note: String::new(),
            asking: false,
            row: 0,
            col: BUTTONS - 1,
            press: false,
        }
    }

    pub fn is_open(&self) -> bool {
        self.live.is_some()
    }

    pub fn sync_capture(&self) {
        crate::capture::hide_from_capture(self.surface.hwnd);
    }

    fn open(&mut self, live: HdrLive, game: Option<(usize, &HdrGame)>, pid: u32, exe: String, name: String, cal: Hdr) {
        self.start = live.get();
        self.now = self.start;
        self.live = Some(live);
        self.game = game.map(|g| g.0);
        self.pid = pid;
        self.exe = exe;
        self.name = name;
        self.cal = cal;
        self.base = game.map_or(cal, |g| autohdr::auto_base(cal, g.1));
        self.auto = game.is_none_or(|g| g.1.prisma.is_none());
        self.start_auto = self.auto;
        self.scanning = None;
        self.note = game.and_then(|g| g.1.scan).map_or(String::new(), |s| crate::pages::hdr::scan_text(&s));
        self.asking = false;
        (self.row, self.col, self.press) = (0, BUTTONS - 1, false);
        self.ui = UiState::default();
        self.redraw();
        let hwnd = self.surface.hwnd;
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            for (i, k) in KEYS.into_iter().enumerate() {
                let once = if i < 2 { MOD_NOREPEAT } else { HOT_KEY_MODIFIERS(0) };
                let _ = RegisterHotKey(Some(hwnd), i as i32 + 1, once, k.0 as u32);
            }
            SetTimer(Some(hwnd), TIMER_GAME, 500, None);
        }
        crate::sys::nav::set_menu(true);
    }

    pub(crate) fn hide(&mut self) {
        if let (Some(l), Some(_)) = (&self.live, self.scanning.take()) {
            l.scan_set(0);
        }
        self.live = None;
        crate::sys::nav::set_menu(false);
        let hwnd = self.surface.hwnd;
        unsafe {
            for i in 1..=KEYS.len() as i32 {
                let _ = UnregisterHotKey(Some(hwnd), i);
            }
            let _ = KillTimer(Some(hwnd), TIMER_GAME);
            let _ = ReleaseCapture();
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }

    fn watch(&mut self) {
        let front = crate::sys::procs::window_pid(unsafe { GetForegroundWindow() });
        if self.is_open() && (front != self.pid || !crate::sys::procs::is_alive(self.pid)) {
            self.hide();
        }
    }

    /// Setas para os lados: muda o slider escolhido, cicla o Inspetor ou move entre toggles/botões.
    fn step(&mut self, dir: f32) {
        if self.row < KNOBS_N {
            let (_, lo, hi) = crate::pages::hdr::KNOBS[self.row];
            let mut h = self.now;
            let v = crate::pages::hdr::knob(&mut h, self.row);
            *v = (*v + dir * (hi - lo) / 100.0).clamp(lo, hi);
            self.set(h);
        } else if self.row == ROW_TOE {
            let mut h = self.now;
            h.black_toe = (h.black_toe + dir * 0.05).clamp(0.0, 5.0);
            self.set(h);
        } else if self.row == ROW_INSPECTOR {
            let mut h = self.now;
            let n = INSPECTOR_LABELS.len() as i32;
            h.inspector = ((h.inspector as i32 + if dir > 0.0 { 1 } else { n - 1 }) % n) as u32;
            self.set(h);
        }
    }

    fn set(&mut self, h: Hdr) {
        self.now = h;
        if let Some(l) = &self.live {
            l.set(&h);
        }
    }

    fn mouse(&mut self, msg: u32, x: f32, y: f32) -> Option<Act> {
        self.ui.mx = x;
        self.ui.my = y;
        match msg {
            WM_LBUTTONDOWN => {
                self.ui.down = true;
                self.ui.pressed = true;
                unsafe { SetCapture(self.surface.hwnd) };
            }
            WM_LBUTTONUP => {
                self.ui.down = false;
                self.ui.released = true;
                unsafe {
                    let _ = ReleaseCapture();
                }
            }
            _ => {}
        }
        self.redraw()
    }

    fn redraw(&mut self) -> Option<Act> {
        let mon = focus_monitor();
        let scale = unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(self.surface.hwnd) } as f32 / 96.0;
        let tel = self.live.as_ref().map(|l| l.telemetry()).unwrap_or_default();
        if let Some(l) = &self.live {
            self.now = l.get();
        }
        let tel_str = telemetry_line(&tel);
        let extra_h = 44.0 + 38.0 + 38.0 + if tel_str.is_empty() { 0.0 } else { 22.0 };
        let h = if self.asking { 150.0 } else { 54.0 + KNOBS_H + extra_h + 10.0 + 26.0 + 34.0 + PAD };
        let (x, y) = (mon.left + (24.0 * scale) as i32, mon.top + (24.0 * scale) as i32);
        let (mut act, mut now, mut moved, mut to_auto, mut scan) = (None, self.now, false, false, false);
        let (asking, base, auto, can_save, row) = (self.asking, self.base, self.auto, self.game.is_some(), self.row);
        let on_buttons = row == ROW_BUTTONS;
        let on_toggles = row == ROW_TOGGLES;
        let (col, press) = ((on_buttons || on_toggles).then_some(self.col), std::mem::take(&mut self.press));
        let pick = |u: &mut Ui, active_row: bool, i: usize, r: Rect| {
            if active_row && col == Some(i) {
                u.c.round(rect(r.x - 3.0, r.y - 3.0, r.w + 6.0, r.h + 6.0), 10.0, ACCENT);
            }
            active_row && press && col == Some(i)
        };
        let title = format!("{} · {}", crate::i18n::tr("HDR do Prisma"), self.name);
        let note = match (self.scanning, &self.live) {
            (Some((gen, _)), Some(l)) => format!("Analisando: {} quadros", l.scan(gen).map_or(0, |s| s.frames)),
            _ if self.note.is_empty() && can_save => "Sem análise ainda.".to_string(),
            _ => self.note.clone(),
        };
        let scanning = self.scanning.is_some();
        let ui = &mut self.ui;
        self.surface.paint(x, y, W, h, |c, r| {
            c.round(r, 14.0, rgb(0x14161c).alpha(0.96));
            let mut u = Ui::begin(c, ui);
            if asking {
                u.c.text(rect(PAD, 12.0, W - 2.0 * PAD, 26.0), "Salvar no perfil do jogo?", 14.0, WHITE, Align::Left, Weight::Semibold);
                u.c.text_wrap(rect(PAD, 42.0, W - 2.0 * PAD, 40.0), "Os ajustes já valem agora. Salvar guarda para as próximas vezes que o jogo abrir.", 13.0, TEXT2, Weight::Regular);
                if u.button("hm-save", rect(PAD, h - 50.0, 120.0, 34.0), "Salvar", true) {
                    act = Some(Act::Save);
                }
                if u.button("hm-discard", rect(PAD + 130.0, h - 50.0, 120.0, 34.0), "Descartar", false) {
                    act = Some(Act::Discard);
                }
            } else {
                u.c.text(rect(PAD, 12.0, W - 2.0 * PAD - 110.0, 26.0), &title, 14.0, WHITE, Align::Left, Weight::Semibold);
                let (way, color) = if auto { ("Automático", ACCENT) } else { ("Manual", TEXT2) };
                u.c.text(rect(W - PAD - 110.0, 12.0, 110.0, 26.0), way, 13.0, color, Align::Right, Weight::Regular);
                if row < KNOBS_N {
                    u.c.round(rect(PAD - 8.0, 54.0 + row as f32 * 48.0 - 6.0, W - 2.0 * PAD + 16.0, 42.0), 8.0, rgb(0x262a33));
                }
                moved = crate::pages::hdr::knobs(&mut u, "hm-k", rect(PAD, 54.0, W - 2.0 * PAD, KNOBS_H), 1, &mut now, auto.then_some(base));

                // Linha 8: Perceptual Black Floor Toe (0..5 nits)
                let mut ey = 54.0 + KNOBS_H;
                if row == ROW_TOE {
                    u.c.round(rect(PAD - 8.0, ey - 4.0, W - 2.0 * PAD + 16.0, 38.0), 8.0, rgb(0x262a33));
                }
                let lbl_w = 136.0;
                let val_w = 88.0;
                let inner_w = W - 2.0 * PAD;
                u.c.text_fit(rect(PAD, ey, lbl_w, 30.0), "Piso de preto (Toe)", 13.0, TEXT2, Align::Left, Weight::Regular);
                let mut t_toe = (now.black_toe / 5.0).clamp(0.0, 1.0);
                if u.slider("hm-toe", rect(PAD + lbl_w + 6.0, ey + 3.0, (inner_w - lbl_w - val_w - 12.0).max(50.0), 24.0), &mut t_toe) {
                    now.black_toe = (t_toe * 5.0 * 20.0).round() / 20.0;
                    moved = true;
                }
                let toe_lbl = if now.black_toe < 0.01 { "Off".to_string() } else { format!("{:.2} nits", now.black_toe) };
                u.c.text_fit_raw(rect(PAD + inner_w - val_w, ey, val_w, 30.0), &toe_lbl, 13.0, TEXT, Align::Right, Weight::Semibold);
                ey += 44.0;

                // Linha 9: Inspetor HDR ao vivo (Mapa de Nits / Gamut BT.2020 / Dividido)
                if row == ROW_INSPECTOR {
                    u.c.round(rect(PAD - 8.0, ey - 4.0, inner_w + 16.0, 36.0), 8.0, rgb(0x262a33));
                }
                u.c.text_fit(rect(PAD, ey, 136.0, 28.0), "Inspetor ao vivo", 13.0, TEXT2, Align::Left, Weight::Regular);
                let insp_idx = (now.inspector as usize).min(INSPECTOR_LABELS.len() - 1);
                let insp_r = rect(PAD + 142.0, ey, inner_w - 142.0, 28.0);
                if (row == ROW_INSPECTOR && press) | u.pill_chip("hm-insp", insp_r, INSPECTOR_LABELS[insp_idx], now.inspector != INSPECTOR_OFF, if now.inspector != INSPECTOR_OFF { VIOLET } else { TEXT2 }) {
                    now.inspector = (now.inspector + 1) % (INSPECTOR_SPLIT + 1);
                    moved = true;
                }
                ey += 38.0;

                // Linha 10: Toggles rápidos (Deband + IGN, Auto-Knee Dinâmico, OLED Anti-ABL)
                let tw = (inner_w - 16.0) / 3.0;
                let chips: [(u32, &str, Color); 3] = [
                    (HDR_FLAG_DEBAND, "Deband + IGN", ACCENT),
                    (HDR_FLAG_AUTO_KNEE, "Auto-Knee", OK),
                    (HDR_FLAG_ANTI_ABL, "Anti-ABL", WARN),
                ];
                for (ci, (bit, lbl, col_c)) in chips.into_iter().enumerate() {
                    let cr = rect(PAD + ci as f32 * (tw + 8.0), ey, tw, 28.0);
                    let on = now.flags & bit != 0;
                    if pick(&mut u, on_toggles, ci, cr) | u.pill_chip(&format!("hm-f{ci}"), cr, lbl, on, col_c) {
                        now.flags ^= bit;
                        moved = true;
                    }
                }
                ey += 38.0;

                // Telemetria ao vivo (MaxCLL / FALL / Auto-Knee / ABL / Win+Alt+B / Vulkan timing)
                if !tel_str.is_empty() {
                    u.c.text_fit_raw(rect(PAD, ey, inner_w, 20.0), &tel_str, 12.0, ACCENT, Align::Left, Weight::Semibold);
                }

                let by = h - PAD - 34.0;
                u.c.text(rect(PAD, by - 30.0, inner_w, 24.0), &note, 12.0, TEXT2, Align::Left, Weight::Regular);
                let r = rect(PAD, by, 188.0, 34.0);
                if pick(&mut u, on_buttons, 0, r) | u.button("hm-cal", r, "Voltar ao automático", false) {
                    now = Hdr {
                        on: now.on,
                        flags: now.flags,
                        black_toe: now.black_toe,
                        abl_limit: now.abl_limit,
                        inspector: now.inspector,
                        ..base
                    };
                    (moved, to_auto) = (true, true);
                }
                let r = rect(PAD + 198.0, by, 130.0, 34.0);
                if can_save && (pick(&mut u, on_buttons, 1, r) | u.button("hm-scan", r, if scanning { "Analisando" } else { "Analisar" }, false)) {
                    scan = !scanning;
                }
                let r = rect(W - PAD - 116.0, by, 116.0, 34.0);
                if pick(&mut u, on_buttons, 2, r) | u.button("hm-close", r, "Fechar", true) {
                    act = Some(Act::Close);
                }
            }
            u.end();
        });
        if moved {
            self.set(now);
        }
        self.auto |= to_auto;
        if let (true, Some(l)) = (scan, &self.live) {
            let gen = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_millis() as u32) | 1;
            l.scan_set(gen);
            self.scanning = Some((gen, Instant::now()));
        }
        if matches!(act, Some(Act::Close)) && !can_save {
            act = None;
            self.hide();
        }
        act
    }

    /// Ignora `inspector` ao decidir se pergunta "Salvar?" (abrir o heatmap para conferir não altera o perfil).
    fn changed(&self) -> bool {
        let a = Hdr { inspector: INSPECTOR_OFF, ..self.now };
        let b = Hdr { inspector: INSPECTOR_OFF, ..self.start };
        a != b || self.auto != self.start_auto
    }
}

impl crate::app::App {
    /// O atalho: abre o menu sobre o jogo em foco ou, aberto, fecha (perguntando se mudou algo).
    pub fn hdr_menu_key(&mut self) {
        if self.hdr_menu.is_open() {
            return self.hdr_menu_close();
        }
        let Some((front, pid, exe)) = self.fg_info() else { return };
        let Some(live) = HdrLive::connect(pid) else {
            self.toast.info("Este jogo não está com o HDR do Prisma: abra-o com ele pela aba HDR.");
            return;
        };
        let game = self.cfg.hdr_games.iter().enumerate().find(|g| g.1.exe.eq_ignore_ascii_case(&exe));
        let cal = autohdr::calibrated(&self.cfg, &crate::overlays::monitor_name(front));
        let name = crate::pages::app_name(&exe).to_string();
        self.hdr_menu.open(live, game, pid, exe, name, cal);
    }

    /// Meio segundo: fecha sem o jogo na frente, atualiza telemetria ao vivo (`MaxCLL`/`FALL`/Auto-Knee/ABL)
    /// e conclui o Analisar quando terminar.
    pub(crate) fn hdr_menu_watch(&mut self) {
        let m = &mut self.hdr_menu;
        m.watch();
        if !m.is_open() {
            return;
        }
        let Some((gen, since)) = m.scanning else {
            // Atualiza telemetria ao vivo quando Inspetor, Auto-Knee ou Anti-ABL estão ativos.
            if m.now.inspector != 0 || (m.now.flags & (HDR_FLAG_AUTO_KNEE | HDR_FLAG_ANTI_ABL)) != 0 {
                m.redraw();
            }
            return;
        };
        let Some(live) = &m.live else { return };
        if since.elapsed() < SCAN_TIME {
            m.redraw();
            return;
        }
        let got = live.scan(gen).filter(|s| s.frames >= SCAN_FRAMES);
        live.scan_set(0);
        m.scanning = None;
        match (got, m.game.and_then(|i| self.cfg.hdr_games.get_mut(i))) {
            (Some(sc), Some(g)) => {
                g.scan = Some(sc);
                let base = autohdr::auto_base(m.cal, g);
                let mut now = if m.auto {
                    autohdr::tuned(base, &autohdr::tune_of(m.base, m.now))
                } else {
                    Hdr { src_peak: base.src_peak, src_black: base.src_black, src_paper: base.src_paper, ..m.now }
                };
                now.flags = m.now.flags;
                now.black_toe = m.now.black_toe;
                now.abl_limit = m.now.abl_limit;
                now.inspector = m.now.inspector;
                let quiet = !m.changed();
                (m.base, m.note) = (base, crate::pages::hdr::scan_text(&sc));
                m.set(now);
                if quiet {
                    m.start = m.now;
                    self.cfg.save();
                }
            }
            _ => m.note = "Não deu para medir: jogue uns segundos com a cena andando e tente de novo.".to_string(),
        }
        m.redraw();
    }

    fn hdr_menu_close(&mut self) {
        let m = &mut self.hdr_menu;
        if m.asking {
            return;
        }
        if m.changed() && m.game.is_some() {
            m.asking = true;
            m.ui = UiState::default();
            m.redraw();
        } else {
            m.hide();
        }
    }

    pub fn hdr_menu_mouse(&mut self, msg: u32, x: f32, y: f32) {
        if let Some(act) = self.hdr_menu.mouse(msg, x, y) {
            self.hdr_menu_act(act);
        }
    }

    fn hdr_menu_keydown(&mut self, k: VIRTUAL_KEY) {
        let m = &mut self.hdr_menu;
        let scan = m.game.is_some();
        match (k, m.asking) {
            (VK_RETURN, true) => return self.hdr_menu_act(Act::Save),
            (VK_ESCAPE, true) => return self.hdr_menu_act(Act::Discard),
            (VK_RETURN, false) if matches!(m.row, ROW_INSPECTOR | ROW_TOGGLES | ROW_BUTTONS) => m.press = true,
            (VK_ESCAPE | VK_RETURN, false) => return self.hdr_menu_close(),
            (VK_UP, false) => {
                m.row = (m.row + TOTAL_ROWS - 1) % TOTAL_ROWS;
                if m.row == ROW_BUTTONS && !scan && m.col == 1 {
                    m.col = 0;
                }
            }
            (VK_DOWN, false) => {
                m.row = (m.row + 1) % TOTAL_ROWS;
                if m.row == ROW_BUTTONS && !scan && m.col == 1 {
                    m.col = 0;
                }
            }
            (VK_LEFT, false) if m.row == ROW_BUTTONS => m.col = if m.col == BUTTONS - 1 && scan { 1 } else { 0 },
            (VK_RIGHT, false) if m.row == ROW_BUTTONS => m.col = if m.col == 0 && scan { 1 } else { BUTTONS - 1 },
            (VK_LEFT, false) if m.row == ROW_TOGGLES => m.col = (m.col + 2) % 3,
            (VK_RIGHT, false) if m.row == ROW_TOGGLES => m.col = (m.col + 1) % 3,
            (VK_LEFT, false) => m.step(-1.0),
            (VK_RIGHT, false) => m.step(1.0),
            _ => return,
        }
        if let Some(act) = m.redraw() {
            self.hdr_menu_act(act);
        }
    }

    pub(crate) fn hdr_menu_pad(&mut self, c: crate::sys::nav::Cmd) {
        use crate::sys::nav::Cmd;
        if !self.hdr_menu.is_open() {
            return;
        }
        let k = match c {
            Cmd::Move(d) => [VK_LEFT, VK_UP, VK_RIGHT, VK_DOWN][d as usize & 3],
            Cmd::Ok => VK_RETURN,
            Cmd::Back => VK_ESCAPE,
            _ => return,
        };
        self.hdr_menu_keydown(k);
    }

    fn hdr_menu_act(&mut self, act: Act) {
        match act {
            Act::Close => self.hdr_menu_close(),
            Act::Save => {
                let m = &mut self.hdr_menu;
                if let Some(g) = m.game.and_then(|i| self.cfg.hdr_games.get_mut(i)) {
                    if m.auto {
                        (g.prisma, g.tune) = (None, autohdr::tune_of(m.base, m.now));
                    } else {
                        g.prisma = Some(m.now);
                    }
                    self.cfg.save();
                    // Persiste parâmetros estendidos (Black Floor Toe, Deband, Auto-Knee, Anti-ABL) em `hdr_extra.ini`.
                    let mut extra = autohdr::load_extra();
                    let mut ge = extra.game(&m.exe);
                    ge.deband = m.now.flags & HDR_FLAG_DEBAND != 0;
                    ge.auto_knee = m.now.flags & HDR_FLAG_AUTO_KNEE != 0;
                    ge.anti_abl = m.now.flags & HDR_FLAG_ANTI_ABL != 0;
                    ge.black_toe = m.now.black_toe.clamp(0.0, 5.0);
                    ge.abl_limit = m.now.abl_limit.clamp(80.0, 600.0);
                    extra.set_game(&m.exe, ge);
                    autohdr::save_extra(&extra);
                }
                m.hide();
                self.invalidate();
            }
            Act::Discard => {
                let m = &mut self.hdr_menu;
                let start = m.start;
                m.set(start);
                m.hide();
                self.cfg.save();
            }
        }
    }
}

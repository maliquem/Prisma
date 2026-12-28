//! Configuração em texto simples em %APPDATA%\Prisma\config.ini.

use std::fmt::Write as _;
use std::path::PathBuf;

pub const MOD_ALT: u32 = 1;
pub const MOD_CTRL: u32 = 2;
pub const MOD_SHIFT: u32 = 4;
pub const MOD_WIN: u32 = 8;

/// Jogo da lista do Medidor.
#[derive(Clone, Debug)]
pub struct MeterGame {
    pub exe: String,
    pub path: String,
    /// 0 compacto, 1 completo, 2 nenhum.
    pub view: u8,
    /// 0 desligado, 1 automático, 2 manual, 3 dinâmico adaptativo.
    pub limit_mode: u8,
    pub limit_fps: u32,
    pub limit_real: bool,
    /// O automático já mediu este jogo.
    pub measured: bool,
    /// 0 segue a regra geral, 1 liga, 2 não liga.
    pub hdr: u8,
    /// 0 do jogo, 1 recomendado, 2 K, 3 L, 4 M.
    pub preset: u8,
    /// Limita de dentro do jogo em vez de pelo driver.
    pub inject: bool,
    /// A injeção caiu, não carregou ou encontrou anti-cheat: fica no driver até a pessoa religar.
    pub inject_off: bool,
    /// Plano de energia ao abrir o jogo (id); vazio deixa como está.
    pub power: String,
    /// Dia (desde 1970) em que o jogo abriu pela última vez; 0 é desconhecido.
    pub last: u32,
    /// Medidor que abre sozinho com o jogo: 0 nenhum, 1 compacto, 2 completo.
    pub show: u8,
    /// Preferência suave de núcleos (`SetProcessDefaultCpuSets`): 0 padrão, 1 P-cores/CCD0, 2 CCD1.
    pub cpu_sets: u8,
    /// Modo de cadência na injeção: 0 Async (VRR), 1 Front-Edge (padrão sem VRR), 2 Reflex, 3 Latent Sync, 4 Preditivo.
    pub pace_mode: u8,
    /// Upgrade de Swapchain opt-in (FLIP_DISCARD + ALLOW_TEARING + Waitable Object).
    pub swap_upgrade: bool,
}

impl Default for MeterGame {
    fn default() -> Self {
        Self {
            exe: String::new(),
            view: 0,
            limit_mode: 0,
            limit_fps: 0,
            limit_real: false,
            measured: false,
            hdr: 0,
            preset: 0,
            path: String::new(),
            inject: false,
            inject_off: false,
            power: String::new(),
            last: 0,
            show: 0,
            cpu_sets: 0,
            pace_mode: crate::sys::inject::PACE_DEFAULT,
            swap_upgrade: false,
        }
    }
}

/// Hoje, em dias desde 1970.
pub fn today() -> u32 {
    (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()) / 86_400) as u32
}

impl MeterGame {
    /// Fora da lista por estar há `days` dias sem abrir (0 nunca tira). A escolha fica guardada.
    pub fn idle(&self, days: u32, today: u32) -> bool {
        days > 0 && self.last > 0 && today.saturating_sub(self.last) >= days
    }

    pub fn line(&self) -> String {
        let b = |v: bool| u8::from(v);
        let mut s = format!(
            "{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
            self.exe,
            self.view,
            self.limit_mode,
            self.limit_fps,
            b(self.limit_real),
            b(self.measured),
            self.hdr,
            self.preset,
            self.path,
            b(self.inject),
            b(self.inject_off),
            self.power,
            self.last,
            self.show,
        );
        if self.pace_mode != crate::sys::inject::PACE_DEFAULT || self.swap_upgrade {
            let _ = write!(s, "|{}|{}|{}", self.cpu_sets, self.pace_mode, b(self.swap_upgrade));
        } else if self.cpu_sets != 0 {
            let _ = write!(s, "|{}", self.cpu_sets);
        }
        s
    }
}

/// Escolha do HDR de um jogo.
#[derive(Clone, Default, Debug)]
pub struct HdrGame {
    pub exe: String,
    pub path: String,
    /// Números em `sys::autohdr` (padrão, Auto HDR, desligado, 10 bits, RTX HDR, Prisma).
    pub mode: u8,
    /// Ajustes do HDR do Prisma no modo Manual; sem eles é o Automático (`sys::autohdr::resolve`).
    pub prisma: Option<crate::sys::inject::Hdr>,
    /// Se o jogo tem HDR próprio (`sys::autohdr::NATIVE_*`).
    pub native: u8,
    /// Ajuste fino do Automático: o quanto cada ajuste sai da base, na ordem de `pages::hdr::KNOBS`.
    pub tune: [f32; crate::pages::hdr::KNOBS.len()],
    /// A última medida do Analisar.
    pub scan: Option<crate::sys::inject::Scan>,
    /// A pessoa abre este jogo sem o anti-cheat (offline, mods): o achado na pasta não barra o HDR do Prisma.
    pub ac_off: bool,
    /// Pasta de DLLs do carregador de mods (me3 do ERR) onde o gancho fica (`inject::put_native`); vazia, nenhuma.
    pub mods: String,
}

impl HdrGame {
    /// Linha `hdr_game=` do config.ini: `exe|modo|caminho`, os ajustes do Manual quando há (o brilho da
    /// interface e o contraste vieram depois: linha sem eles vale 0) e por fim `|native=`, `|tune=`, `|scan=`, `|ac=off` e `|mods=`. Versões
    /// antigas pulam esses: não são números.
    pub fn line(&self) -> String {
        let mut s = format!("{}|{}|{}", self.exe, self.mode, self.path);
        if let Some(h) = self.prisma {
            s += &format!("|{}|{}|{}|{}|{}|{}|{}|{}", h.peak, h.paper, h.gamma, h.sat, h.boost, h.black, h.ui, h.contrast);
        }
        if self.native != 0 {
            s += &format!("|native={}", self.native);
        }
        if self.tune.iter().any(|v| *v != 0.0) {
            s += &format!("|tune={}", self.tune.map(|v| v.to_string()).join(","));
        }
        if let Some(c) = self.scan {
            s += &format!("|scan={},{},{},{},{},{},{},{},{}", c.frames, c.peak, c.p999, c.p99, c.med, c.black, c.ui, c.white, c.mode);
        }
        if self.ac_off {
            s += "|ac=off";
        }
        if !self.mods.is_empty() {
            s += &format!("|mods={}", self.mods);
        }
        s
    }
    pub fn parse(v: &str) -> Option<Self> {
        let p: Vec<&str> = v.split('|').collect();
        if p.len() < 3 {
            return None;
        }
        let f: Vec<f32> = p[3..].iter().filter_map(|v| v.parse().ok()).collect();
        let prisma = (f.len() >= 6).then(|| crate::sys::inject::Hdr { on: true, peak: f[0], paper: f[1], gamma: f[2], sat: f[3], boost: f[4], black: f[5], ui: f.get(6).copied().unwrap_or(0.0), contrast: f.get(7).copied().unwrap_or(0.0), ..Default::default() });
        let tag = |k: &str| p[3..].iter().find_map(|v| v.strip_prefix(k)?.strip_prefix('='));
        let list = |k: &str| tag(k).map_or(Vec::new(), |v| v.split(',').filter_map(|x| x.parse::<f32>().ok()).collect());
        let tune = list("tune");
        let c = list("scan");
        let scan = (c.len() >= 9).then(|| crate::sys::inject::Scan { frames: c[0] as u32, peak: c[1], p999: c[2], p99: c[3], med: c[4], black: c[5], ui: c[6], white: c[7], mode: c[8] as u32 });
        Some(Self {
            exe: p[0].into(),
            mode: p[1].parse().unwrap_or(0),
            path: p[2].into(),
            prisma,
            native: tag("native").and_then(|v| v.parse().ok()).unwrap_or(0),
            tune: std::array::from_fn(|i| tune.get(i).copied().unwrap_or(0.0)),
            scan,
            ac_off: tag("ac") == Some("off"),
            mods: tag("mods").unwrap_or_default().into(),
        })
    }
}

/// Perfil feito pela calibração do Prisma, um por modo de imagem da TV.
#[derive(Clone, Default, Debug)]
pub struct HdrProfile {
    pub screen: String,
    pub mode: String,
    pub file: String,
    pub peak: f32,
    pub full: f32,
    pub black: f32,
}

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Hotkey {
    pub mods: u32,
    pub vk: u32,
}

impl Hotkey {
    pub const fn new(mods: u32, vk: u32) -> Self {
        Self { mods, vk }
    }
    pub fn parse(s: &str) -> Self {
        let mut it = s.split(',');
        let mods = it.next().and_then(|v| v.parse().ok()).unwrap_or(0);
        let vk = it.next().and_then(|v| v.parse().ok()).unwrap_or(0);
        Self { mods, vk }
    }
    pub fn label(&self) -> String {
        if self.vk == 0 {
            return "Nenhum".into();
        }
        let mut s = String::new();
        if self.mods & MOD_CTRL != 0 {
            s.push_str("Ctrl + ");
        }
        if self.mods & MOD_ALT != 0 {
            s.push_str("Alt + ");
        }
        if self.mods & MOD_SHIFT != 0 {
            s.push_str("Shift + ");
        }
        if self.mods & MOD_WIN != 0 {
            s.push_str("Win + ");
        }
        s.push_str(&vk_name(self.vk));
        s
    }
}

pub fn vk_name(vk: u32) -> String {
    match vk {
        0x30..=0x39 | 0x41..=0x5A => char::from_u32(vk).unwrap_or('?').to_string(),
        0x70..=0x87 => format!("F{}", vk - 0x6F),
        0x2C => "Print Screen".into(),
        0x13 => "Pause".into(),
        0x91 => "Scroll Lock".into(),
        0x2D => "Insert".into(),
        0x2E => "Delete".into(),
        0x24 => "Home".into(),
        0x23 => "End".into(),
        0x21 => "Page Up".into(),
        0x22 => "Page Down".into(),
        0x20 => "Espaço".into(),
        0x25 => "←".into(),
        0x26 => "↑".into(),
        0x27 => "→".into(),
        0x28 => "↓".into(),
        0x60..=0x69 => format!("Num {}", vk - 0x60),
        _ => format!("Tecla {vk}"),
    }
}

/// Filtro de upscale de cada tipo de jogo (`shader_profile::KINDS`) na config.
const FS_FILTER_KEYS: [&str; 3] = ["fs_filter_3d", "fs_filter_mix", "fs_filter_2d"];

/// Programa que já usou o Fullscreenizer.
#[derive(Clone, Default, Debug)]
pub struct FsApp {
    pub exe: String,
    pub path: String,
    /// Aplica sozinho sempre que o programa abrir.
    pub auto: bool,
    /// Tipo de jogo, que escolhe o filtro de upscale: índice em `shader_profile::KINDS` (0 3D).
    pub kind: usize,
}

impl FsApp {
    /// `exe|auto|caminho|tipo`; linha antiga, sem o tipo, fica 3D.
    pub fn parse(v: &str) -> Option<Self> {
        let p: Vec<&str> = v.splitn(4, '|').collect();
        let kind = p.get(3).and_then(|k| k.parse().ok()).filter(|k| *k < crate::shader_profile::KINDS.len()).unwrap_or(0);
        (p.len() >= 3).then(|| FsApp { exe: p[0].into(), auto: p[1] == "1", path: p[2].into(), kind })
    }

    pub fn line(&self) -> String {
        format!("{}|{}|{}|{}", self.exe, if self.auto { "1" } else { "0" }, self.path, self.kind)
    }
}

/// Programa com aparelho de som escolhido. Vazio usa o padrão do Windows.
#[derive(Clone, Default, Debug)]
pub struct SndApp {
    pub exe: String,
    pub path: String,
    pub output: String,
    pub input: String,
    /// Fixo: aparece na lista mesmo fechado e volta com o volume guardado.
    pub pinned: bool,
    /// Volume guardado, de 0 a 100; -1 é nenhum.
    pub volume: i32,
}

impl SndApp {
    pub fn line(&self) -> String {
        format!("{}|{}|{}|{}|{}|{}", self.exe, self.output, self.input, u8::from(self.pinned), self.volume, self.path)
    }
}

/// Atalho que troca a saída e a entrada padrão do Windows. Id vazio não muda aquele lado.
#[derive(Clone, Default, Debug)]
pub struct SndKey {
    pub key: Hotkey,
    pub output: String,
    pub input: String,
    /// Perfil de equalizador da saída ("" não muda).
    pub eq: String,
}

impl SndKey {
    /// Linha `snd_key=` do config.ini: `mods,vk|saída|entrada|perfil de EQ`.
    pub fn line(&self) -> String {
        format!("{},{}|{}|{}|{}", self.key.mods, self.key.vk, self.output, self.input, self.eq)
    }
    /// O perfil de EQ veio depois: linhas antigas têm só três partes.
    pub fn parse(v: &str) -> Option<Self> {
        let p: Vec<&str> = v.splitn(4, '|').collect();
        (p.len() >= 3).then(|| Self { key: Hotkey::parse(p[0]), output: p[1].into(), input: p[2].into(), eq: p.get(3).copied().unwrap_or_default().into() })
    }
}

/// Atalho da página Atalhos: abre um programa, como administrador se `admin`.
#[derive(Clone, Default, Debug, PartialEq)]
pub struct RunKey {
    pub key: Hotkey,
    pub admin: bool,
    pub path: String,
}

impl RunKey {
    /// Linha `run_key=` do config.ini: `mods,vk|admin|caminho`.
    pub fn line(&self) -> String {
        format!("{},{}|{}|{}", self.key.mods, self.key.vk, self.admin as u8, self.path)
    }
    pub fn parse(v: &str) -> Option<Self> {
        let p: Vec<&str> = v.splitn(3, '|').collect();
        (p.len() == 3).then(|| Self { key: Hotkey::parse(p[0]), admin: p[1] == "1", path: p[2].into() })
    }
}

/// Linha `act_key=` do config.ini: `ação|mods,vk`.
fn parse_act_key(v: &str) -> Option<(u8, Hotkey)> {
    let (n, k) = v.split_once('|')?;
    Some((n.parse().ok().filter(|&n| crate::sys::remap::is_action(n) && !crate::sys::remap::PAD_ACTIONS.contains(&n))?, Hotkey::parse(k)))
}

/// Tela cujas opções voltam ao padrão.
#[derive(Clone, Copy, PartialEq)]
pub enum Defaults {
    Meter,
    Capture,
    Energy,
    Fullscreen,
    Volume,
    Widget,
    Optimize,
    Settings,
    Tweaks,
    Uninstall,
}

/// Lembrança por jogo: o que aplicar quando esse programa volta a abrir.
#[derive(Clone, Default, Debug)]
pub struct Profile {
    pub exe: String,
    pub borderless: bool,
    /// 0 a 100; -1 quando não lembra.
    pub volume: i32,
    /// GUID do plano; vazio quando usa o plano padrão de jogo.
    pub plan: String,
    /// 0 sem preferência, 1 mostrar widget, 2 esconder.
    pub widget: u8,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub first_run: bool,
    /// O config.ini existe, mas não abriu: nesta sessão nada é gravado por cima dele.
    pub keep_file: bool,
    pub hk_fullscreen: Hotkey,
    pub hk_widget: Hotkey,
    pub hk_optimize: Hotkey,
    pub hk_force: Hotkey,
    pub hk_explorer: Hotkey,
    /// Traz a janela do Prisma para a frente (Configurações).
    pub hk_show: Hotkey,
    pub hk_find: Hotkey,
    /// Começa e para a gravação de macro (sem tecla de fábrica).
    pub hk_macro: Hotkey,
    /// Shaders: liga/desliga, menu no jogo, próximo perfil e comparar (`shader_profile::KEYS`). Só o
    /// primeiro é do app; os quatro vão para `teclas.txt`, que o motor lê.
    pub hk_shader: [Hotkey; 4],
    /// Pesquisa de arquivos ligada: o índice fica na memória.
    pub search_on: bool,
    /// Letras dos discos da pesquisa. Vazio: todos, menos os com problema de saúde.
    pub search_drives: String,
    /// Programas do menu Iniciar no topo da pesquisa.
    pub search_apps: bool,
    /// Pesquisar na internet e perguntar a IAs pela pesquisa.
    pub search_web: bool,
    /// Buscadores e IAs escolhidos, pela chave. Vazio: o Google e as IAs instaladas. "-": nenhum.
    pub search_engines: String,
    /// Comandos do PowerShell e do CMD depois de `>`.
    pub search_cmds: bool,
    /// Completar comandos com um PowerShell escondido, como o terminal.
    pub search_term: bool,
    pub hk_shot: Hotkey,
    pub hk_shot_full: Hotkey,
    pub hk_shot_win: Hotkey,
    /// Foto só do monitor em que está o mouse.
    pub hk_shot_mon: Hotkey,
    pub hk_record: Hotkey,
    pub hk_record_full: Hotkey,
    pub hk_replay: Hotkey,
    pub fs_remember: bool,
    pub vol_mods: u32,
    pub vol_step: u32,
    pub vol_osd: bool,
    pub widget_on: bool,
    /// Menu Compacto: barra lateral só com ícones (o botão ao lado do minimizar troca para o Completo).
    pub side_compact: bool,
    pub widget_style: u8,
    /// Itens que o widget mostra, um bit por item de `overlays::ITEMS`.
    pub widget_items: u16,
    pub widget_x: i32,
    pub widget_y: i32,
    /// Estilo Pílula preso dentro da barra de tarefas.
    pub widget_dock: bool,
    /// Na barra: no canto esquerdo em vez de ao lado do relógio.
    pub widget_dock_left: bool,
    /// Clique no widget preso abre o painel detalhado.
    pub widget_panel: bool,
    /// Desempenho: mede as engines da GPU e o resto também com a janela fechada.
    pub perf_always: bool,
    pub power_auto: bool,
    pub plan_game: String,
    pub plan_rest: String,
    /// Plano que fica ligado enquanto a troca automática está desligada (vazio: o Prisma não mexe).
    pub plan_fixed: String,
    /// Versão já aplicada dos planos Prisma nesta máquina (0 = legado).
    pub plans_rev: u32,
    /// 0 pergunta, 1 otimiza sem perguntar, 2 só troca o plano.
    pub on_game: u8,
    pub rule_fullscreen: bool,
    pub rule_gpu: bool,
    pub rule_cpu: bool,
    pub rule_library: bool,
    pub load_gpu_pct: u32,
    pub load_gpu_secs: u32,
    pub load_cpu_pct: u32,
    pub load_cpu_secs: u32,
    pub fs_apps: Vec<FsApp>,
    /// Como o Fullscreenizer põe o jogo no monitor.
    pub fs_fit: crate::sys::fullscreen::Fit,
    /// Filtro de upscale do Fullscreenizer por tipo de jogo (chave de `shader_profile::UPSCALE`); vazio é nenhum.
    pub fs_filters: [String; 3],
    pub hdr_profiles: Vec<HdrProfile>,
    pub hdr_games: Vec<HdrGame>,
    pub meter_games: Vec<MeterGame>,
    /// Jogos na tela Driver NVIDIA, pelo nome do .exe.
    pub nv_games: Vec<String>,
    /// Lista da aba Jogos: os das lojas, vindos do Prisma Launcher, e os postos à mão.
    pub games: Vec<crate::games::Game>,
    /// API vista com o jogo rodando, pelo nome do exe (bits de `games`).
    pub game_apis: Vec<(String, u8)>,
    /// HDR do Windows ao abrir o jogo: 0 desligado, 1 só na lista, 2 em todos.
    pub meter_hdr: u8,
    pub meter_items: u32,
    /// O que aparece a mais na barra compacta (RAM, temperaturas, plano de energia).
    pub meter_compact: u32,
    pub meter_op_compact: u32,
    pub meter_op_full: u32,
    pub hk_meter_compact: Hotkey,
    pub hk_meter_full: Hotkey,
    pub hk_meter_off: Hotkey,
    /// 0 superior esquerdo, 1 superior centro, 2 superior direito.
    pub meter_pos_compact: u8,
    /// 0 lado direito, 1 lado esquerdo.
    pub meter_pos_full: u8,
    pub hk_log: Hotkey,
    /// Minutos de jogo gravados no registro; 0 é sem limite.
    pub meter_log_min: u32,
    pub meter_log_auto: bool,
    /// Jogos sem abrir há tantos dias saem da lista do Medidor (0: nunca). As escolhas ficam.
    pub meter_hide_days: u32,
    pub hk_meter_keys: Hotkey,
    /// O completo só recebe o mouse depois do atalho `hk_meter_keys` (o jeito antigo); falso: direto, com o cursor em cima.
    pub meter_need_key: bool,
    pub hk_limit_toggle: Hotkey,
    /// Abre o menu do HDR do Prisma por cima do jogo.
    pub hk_hdr_menu: Hotkey,
    pub hk_limit_up: Hotkey,
    pub hk_limit_down: Hotkey,
    pub snd_keep: u8,
    /// Liga a ponte Surround DTS 5.1 automaticamente ao abrir o Prisma.
    pub surround_auto: bool,
    /// ID WASAPI da saída HDMI de destino para a ponte Surround DTS 5.1.
    pub surround_out: String,
    /// Aplica o Equalizador 5.1 (`prisma-eq`) nos 6 canais antes da codificação DTS.
    pub surround_eq: bool,
    /// Ganho das caixas traseiras no fold-down 7.1 → 5.1 (`-6..=0 dB`, padrão `-3 dB`).
    pub surround_rear_db: i8,
    pub snd_apps: Vec<SndApp>,
    /// Perfil de equalizador de cada jogo: (exe, perfil). Sem linha é o padrão do aparelho.
    pub eq_apps: Vec<(String, String)>,
    /// Perfil de equalizador de cada aparelho de saída fora dos jogos: (GUID, perfil). Sem linha é o plano.
    pub eq_devs: Vec<(String, String)>,
    pub snd_keys: Vec<SndKey>,
    /// Atalhos que abrem programas (página Atalhos).
    pub run_keys: Vec<RunKey>,
    /// Atalhos da página Atalhos para as ações do Prisma sem atalho próprio: (ação de `remap::ACTIONS`, teclas).
    pub act_keys: Vec<(u8, Hotkey)>,
    /// Com o Prisma como administrador, atalhos "Como administrador" passam pela pergunta do Windows.
    pub run_key_uac: bool,
    /// Nomes que o usuário deu aos aparelhos pareados: (id do aparelho, nome).
    pub share_names: Vec<(String, String)>,
    pub black: Vec<String>,
    pub white: Vec<String>,
    pub ignored: Vec<String>,
    /// Jogos (pelo .exe) que o Otimizar pula ao abrir; escolha feita pelo Prisma Launcher.
    pub opt_skip: Vec<String>,
    pub profiles: Vec<Profile>,
    pub cap_dir: String,
    pub cap_target: u8,
    pub cap_mode: u8,
    pub cap_codec: u8,
    pub cap_hdr: bool,
    pub cap_sys_audio: bool,
    pub cap_mic: bool,
    pub cap_cursor: bool,
    pub shot_hdr: bool,
    pub replay_on: bool,
    pub replay_secs: u32,
    /// Avisos do Prisma ao conectar e desconectar controle.
    pub pad_notify: bool,
    /// Mapeamento: o controle vira teclado e mouse pelos perfis (Fase 2). Desligado de fábrica.
    pub pad_map: bool,
    /// Aviso de bateria baixa do controle, em %; 0 desliga.
    pub pad_low: u8,
    /// Aviso quando o p99 do intervalo do controle passa deste valor, em ms; 0 desliga.
    pub pad_jitter_ms: u32,
    /// Avisos também pelo alto-falante do controle (só no cabo). Desligado de fábrica.
    pub pad_speaker: bool,
    /// Aceitar os mods feitos para o DSX pela porta UDP 6969, só no próprio PC. Desligado de fábrica.
    pub dsx_udp: bool,
    /// Fase 8: o jogo vê os controles como Xbox, pela ponte (VIIPER). Desligado de fábrica.
    pub pad_xbox: bool,
    /// Ponte: todos os controles juntos num Xbox só.
    pub pad_xbox_merge: bool,
    /// Ponte: manter o Xbox virtual conectado só quando houver um jogo em primeiro plano.
    pub pad_xbox_game_only: bool,
    /// O usbip-win2 veio com a instalação da ponte pelo Prisma: a remoção tira ele também.
    pub xbridge_usbip: bool,
    /// Ações do radial do Prisma, de cima no sentido do relógio (`sys::radial::EMPTY`: vazio).
    pub pad_radial: [u8; crate::sys::radial::ALL],
    /// Dois círculos no radial, um em cada stick (16 lugares); sempre fica aberto.
    pub pad_radial_two: bool,
    /// Com um círculo só, o stick esquerdo escolhe em vez do direito.
    pub pad_radial_left: bool,
    /// Nome e caminho do programa de cada lugar do radial marcado com `sys::radial::PROGRAM`.
    pub pad_radial_prog: [(String, String); crate::sys::radial::ALL],
    /// Controles com perfil próprio: chave do controle e nome do perfil.
    pub pad_fixed: Vec<(String, String)>,
    /// Controles que a ponte esconde do jogo com o HidHide (chave do controle).
    pub pad_hide: Vec<String>,
    /// Botão que abre o radial: 0 nenhum, 1 Select, 2 Guia.
    pub pad_radial_btn: u8,
    /// Tempo de segurar o botão do radial, em ms (200 a 2000).
    pub pad_radial_ms: u32,
    /// Toque abre o radial e segurar faz a função normal (o contrário do padrão).
    pub pad_radial_tap: bool,
    /// Com o stick de volta ao centro, o lugar escolhido continua escolhido.
    pub pad_radial_keep: bool,
    /// Programa com vários perfis abre com o último usado nele (desligado: com o padrão dele).
    pub pad_reopen_last: bool,
    /// Perfil Desktop fora dos jogos (desligado: o Base, sem a troca Guia + gatilhos).
    pub pad_desktop: bool,
    /// Teclado do Prisma com os dois sticks: letras num círculo, números e símbolos no outro.
    pub pad_osk_two: bool,
    /// Com os dois sticks, as letras ficam no direito (de fábrica, no esquerdo).
    pub pad_osk_letters_right: bool,
    /// O teclado do Prisma sobe para o alto da tela quando o cursor de texto fica atrás dele.
    pub pad_osk_dodge: bool,
    /// Segurar qualquer botão do teclado do Prisma repete a tecla, depois de `pad_osk_repeat_ms`.
    pub pad_osk_repeat: bool,
    pub pad_osk_repeat_ms: u32,
    /// Botões que confirmam e voltam no radial: posição em `sys::radial::PICK_BUTTONS`.
    pub pad_radial_ok: u8,
    pub pad_radial_back: u8,
    /// O Prisma cuida do botão Guia: a Game Bar deixa de abrir por ele e o Prisma manda Win + G.
    pub pad_guide: bool,
    /// Valor da Game Bar antes de `pad_guide` (-1: não havia), para devolver ao desligar.
    pub pad_gamebar_prev: i64,
    /// Idioma: `crate::i18n::PT`, `EN`, `ES`, `RU` ou `ZH`.
    pub lang: u8,
    pub update_auto: bool,
    /// Dia da última busca, para o programa procurar uma vez por dia mesmo reabrindo.
    pub upd_checked: u64,
    /// Versão achada na última busca. Com ela, abrir de novo busca os detalhes para perguntar.
    pub upd_found: String,
    /// Atualizações seguras: de quantos em quantos dias conferir o driver da NVIDIA e o Windows Update (0: desligado).
    pub safe_every: u32,
    /// Horas de espera pelos relatos antes do veredito.
    pub safe_wait: u32,
    /// Chave da API do Gemini, colada pela pessoa. Nunca vai para o registro de ações.
    pub safe_key: String,
    /// Chave da API do DeepSeek, como a do Gemini.
    pub safe_ds_key: String,
    /// Chaves do Claude (Anthropic) e do ChatGPT (OpenAI), como a do Gemini.
    pub safe_claude_key: String,
    pub safe_gpt_key: String,
    /// IAs marcadas para pesquisar, um bit cada na ordem de `safeupd::ALL` (1 Gemini, 2 DeepSeek,
    /// 4 Claude, 8 ChatGPT).
    pub safe_ais: u8,
    /// Última versão aberta neste PC. Abrir uma mais nova mostra as novidades desde ela.
    pub seen_version: String,
    pub welcome: bool,
    /// Funções desligadas, pela posição em `pages::ACTION_PAGES` (não muda). Vazio: todas ligadas.
    pub funcs_off: Vec<u8>,
    /// Segundos que todo aviso do Prisma fica na tela, um de `TOAST_SECS`.
    pub toast_secs: u8,
    pub always_admin: bool,
    /// Entradas do Prisma no menu do botão direito do Explorer.
    pub explorer_menu: bool,
    pub un_restore: bool,
    pub tw_log: bool,
    pub un_silent: bool,
    /// O Windows recusou a troca do Gerenciador: o Prisma pega o Ctrl+Shift+Esc ele mesmo.
    pub tm_hook: bool,
    /// Ctrl+V nas pastas do Explorer cola pela janela de cópia do Prisma (desligado até a pessoa ligar).
    pub paste_key: bool,
    /// Shift+Del nas pastas do Explorer apaga para sempre pelo Prisma.
    pub del_key: bool,
    /// Pasta de destino padrão dos arquivos recebidos P2P (`Downloads\Prisma`).
    pub files_dest: String,
    /// Mostra pergunta na tela quando alguém compartilha um arquivo na sessão de tela.
    pub files_notify: bool,
    /// CLI de IA preferido no Diagnóstico (`""` = autodetectar, `claude`, `codex`, `gemini`, `antigravity`, `copilot`, `opencode`, `custom`).
    pub diag_ai_cli: String,
    /// Comando/executável customizado quando `diag_ai_cli == "custom"`.
    pub diag_ai_cmd: String,
    /// Argumentos extras opcionais para o CLI de IA no Diagnóstico.
    pub diag_ai_args: String,
    /// Cria ponto de restauração do Windows antes de aplicar ações sugeridas pela IA como Admin.
    pub diag_ai_restore_point: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            first_run: true,
            keep_file: false,
            hk_fullscreen: Hotkey::new(MOD_CTRL | MOD_ALT, b'F' as u32),
            hk_widget: Hotkey::new(MOD_CTRL | MOD_ALT, b'W' as u32),
            hk_optimize: Hotkey::new(MOD_CTRL | MOD_ALT, b'O' as u32),
            hk_force: Hotkey::new(MOD_ALT, 0x73),
            hk_explorer: Hotkey::new(0, 0),
            hk_show: Hotkey::new(0, 0),
            hk_find: Hotkey::new(MOD_CTRL | MOD_ALT, 0x20),
            hk_macro: Hotkey::new(0, 0),
            // P e A já são das fotos: menu M e comparar C.
            hk_shader: [Hotkey::new(MOD_CTRL | MOD_ALT, b'H' as u32), Hotkey::new(MOD_CTRL | MOD_ALT, b'M' as u32), Hotkey::new(MOD_CTRL | MOD_ALT, b'D' as u32), Hotkey::new(MOD_CTRL | MOD_ALT, b'C' as u32)],
            search_on: false,
            search_drives: String::new(),
            search_apps: true,
            search_web: true,
            search_engines: String::new(),
            search_cmds: false,
            search_term: false,
            hk_shot: Hotkey::new(MOD_CTRL | MOD_ALT, b'P' as u32),
            hk_shot_full: Hotkey::new(MOD_CTRL | MOD_ALT, b'A' as u32),
            hk_shot_win: Hotkey::new(MOD_CTRL | MOD_ALT, b'J' as u32),
            hk_shot_mon: Hotkey::new(MOD_CTRL | MOD_ALT, b'K' as u32),
            hk_record: Hotkey::new(MOD_CTRL | MOD_ALT, b'R' as u32),
            hk_record_full: Hotkey::new(MOD_CTRL | MOD_ALT, b'T' as u32),
            hk_replay: Hotkey::new(MOD_CTRL | MOD_ALT, b'B' as u32),
            fs_remember: true,
            vol_mods: MOD_CTRL,
            vol_step: 5,
            vol_osd: true,
            widget_on: false,
            side_compact: true,
            widget_style: 0,
            widget_items: crate::overlays::ALL_ITEMS,
            widget_x: 24,
            widget_y: 24,
            widget_dock: false,
            widget_dock_left: false,
            widget_panel: false,
            perf_always: false,
            power_auto: true,
            plan_game: "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c".into(),
            plan_rest: "381b4222-f694-41f0-9685-ff5bb260df2e".into(),
            plan_fixed: String::new(),
            plans_rev: 0,
            on_game: 2,
            rule_fullscreen: true,
            rule_gpu: true,
            rule_cpu: true,
            rule_library: true,
            load_gpu_pct: 40,
            load_gpu_secs: 5,
            load_cpu_pct: 35,
            load_cpu_secs: 20,
            fs_apps: Vec::new(),
            fs_fit: Default::default(),
            fs_filters: Default::default(),
            hdr_profiles: Vec::new(),
            hdr_games: Vec::new(),
            meter_games: Vec::new(),
            nv_games: Vec::new(),
            games: Vec::new(),
            game_apis: Vec::new(),
            meter_hdr: 0,
            meter_items: crate::meter::ITEMS_DEFAULT,
            meter_compact: 0,
            meter_op_compact: 84,
            meter_op_full: 88,
            hk_meter_compact: Hotkey::new(MOD_CTRL | MOD_ALT, b'1' as u32),
            hk_meter_full: Hotkey::new(MOD_CTRL | MOD_ALT, b'2' as u32),
            hk_meter_off: Hotkey::new(MOD_CTRL | MOD_ALT, b'0' as u32),
            meter_pos_compact: 1,
            meter_pos_full: 0,
            hk_log: Hotkey::new(MOD_CTRL | MOD_ALT, b'4' as u32),
            meter_log_min: 5,
            meter_log_auto: false,
            meter_need_key: false,
            meter_hide_days: 0,
            hk_meter_keys: Hotkey::new(MOD_CTRL | MOD_ALT, b'5' as u32),
            hk_limit_toggle: Hotkey::new(MOD_CTRL | MOD_ALT, b'3' as u32),
            hk_hdr_menu: Hotkey::new(MOD_CTRL | MOD_ALT, b'I' as u32),
            hk_limit_up: Hotkey::new(MOD_CTRL | MOD_ALT, 0x26),
            hk_limit_down: Hotkey::new(MOD_CTRL | MOD_ALT, 0x28),
            snd_keep: 0,
            surround_auto: false,
            surround_out: String::new(),
            surround_eq: true,
            surround_rear_db: -3,
            snd_apps: Vec::new(),
            eq_apps: Vec::new(),
            eq_devs: Vec::new(),
            snd_keys: Vec::new(),
            run_keys: Vec::new(),
            act_keys: Vec::new(),
            run_key_uac: false,
            share_names: Vec::new(),
            black: Vec::new(),
            white: Vec::new(),
            ignored: Vec::new(),
            opt_skip: Vec::new(),
            profiles: Vec::new(),
            cap_dir: default_capture_dir(),
            cap_target: 0,
            cap_mode: 0,
            cap_codec: 0,
            cap_hdr: false,
            cap_sys_audio: true,
            cap_mic: false,
            cap_cursor: true,
            shot_hdr: false,
            replay_on: false,
            replay_secs: 30,
            pad_notify: true,
            pad_map: false,
            pad_low: 10,
            pad_jitter_ms: 0,
            pad_speaker: false,
            dsx_udp: false,
            pad_xbox: false,
            pad_xbox_merge: false,
            pad_xbox_game_only: false,
            xbridge_usbip: false,
            pad_radial: radial_default(),
            pad_radial_prog: std::array::from_fn(|_| Default::default()),
            pad_fixed: vec![],
            pad_hide: vec![],
            pad_radial_two: false,
            pad_radial_left: false,
            pad_radial_btn: 1,
            pad_radial_ms: 400,
            pad_radial_tap: false,
            pad_radial_keep: true,
            pad_reopen_last: false,
            pad_desktop: true,
            pad_osk_two: false,
            pad_osk_letters_right: false,
            pad_osk_dodge: true,
            pad_osk_repeat: true,
            pad_osk_repeat_ms: 500,
            pad_radial_ok: 0,
            pad_radial_back: 1,
            pad_guide: false,
            pad_gamebar_prev: -1,
            lang: crate::i18n::system_lang(),
            update_auto: true,
            upd_checked: 0,
            upd_found: String::new(),
            safe_every: 0,
            safe_wait: 72,
            safe_key: String::new(),
            safe_ds_key: String::new(),
            safe_claude_key: String::new(),
            safe_gpt_key: String::new(),
            safe_ais: 1,
            seen_version: String::new(),
            welcome: true,
            funcs_off: Vec::new(),
            toast_secs: TOAST_SECS_DEFAULT,
            always_admin: false,
            explorer_menu: false,
            un_restore: true,
            tw_log: false,
            un_silent: true,
            tm_hook: false,
            paste_key: false,
            del_key: false,
            files_dest: default_files_dest(),
            files_notify: true,
            diag_ai_cli: String::new(),
            diag_ai_cmd: String::new(),
            diag_ai_args: String::new(),
            diag_ai_restore_point: true,
        }
    }
}

fn default_capture_dir() -> String {
    // Pelo Windows: a pasta Vídeos pode ter sido movida (OneDrive, outro disco).
    let mut videos = crate::sys::known_folder(&windows::Win32::UI::Shell::FOLDERID_Videos);
    if videos.as_os_str().is_empty() {
        videos = "C:\\Videos".into();
    }
    videos.join("Prisma").display().to_string()
}

/// Pasta padrão onde arquivos P2P recebidos ficam (`Downloads\Prisma`).
pub fn default_files_dest() -> String {
    let mut dl = crate::sys::known_folder(&windows::Win32::UI::Shell::FOLDERID_Downloads);
    if dl.as_os_str().is_empty() {
        dl = "C:\\Downloads".into();
    }
    dl.join("Prisma").display().to_string()
}

/// Instalado guarda em %APPDATA%; portátil guarda ao lado do programa.
/// Grava num temporário ao lado e troca (fica em `prisma-shader`, que a DLL de injeção também usa).
pub use prisma_shader::write_safe;

/// Radial de fábrica (índices de `remap::ACTIONS`). Stick direito: teclado, foto da tela, salvar
/// replay, Medidor compacto, som, bateria, Otimizar e gravar a tela. Stick esquerdo (dois círculos):
/// busca, mais volume, HDR, Medidor completo, menos volume, widget, foto da área e gravar a janela.
pub const RADIAL_DEFAULT: [u8; crate::sys::radial::SLOTS] = [26, 1, 5, 6, 17, 25, 20, 4, 23, 15, 14, 7, 16, 19, 0, 3];

/// Os 16 lugares de fábrica, sem opções de direcional.
pub fn radial_default() -> [u8; crate::sys::radial::ALL] {
    let mut out = [crate::sys::radial::EMPTY; crate::sys::radial::ALL];
    out[..RADIAL_DEFAULT.len()].copy_from_slice(&RADIAL_DEFAULT);
    out
}

/// Oito, dezesseis ou todas as ações separadas por vírgula (oito: o stick esquerdo fica com o de
/// fábrica; dezesseis: sem opções de direcional); qualquer valor fora da lista invalida tudo.
/// `GROUP` só vale nos 16 lugares.
/// `funcs_off`: números separados por vírgula; o que não for número fica de fora.
fn parse_funcs(v: &str) -> Vec<u8> {
    v.split(',').filter_map(|x| x.trim().parse().ok()).collect()
}

/// Tempos que Configurações oferece para os avisos, em segundos.
pub const TOAST_SECS: [u8; 9] = [2, 3, 4, 5, 7, 10, 15, 20, 30];
pub const TOAST_SECS_DEFAULT: u8 = 3;

/// `toast_secs`: fora da lista fica o padrão.
fn parse_toast_secs(v: &str) -> u8 {
    v.trim().parse().ok().filter(|s| TOAST_SECS.contains(s)).unwrap_or(TOAST_SECS_DEFAULT)
}

fn funcs_line(off: &[u8]) -> String {
    off.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(",")
}

fn parse_radial(v: &str) -> Option<[u8; crate::sys::radial::ALL]> {
    use crate::sys::{radial::{ALL, EMPTY, GROUP, PROFILES, PROGRAM, SLOTS}, remap};
    let list: Vec<u8> = v.split(',').enumerate().map(|(i, x)| x.trim().parse::<u8>().ok().filter(|&a| a == EMPTY || a == PROGRAM || ((a == GROUP || a == PROFILES) && i < SLOTS) || (remap::is_action(a) && a != remap::RADIAL) || (remap::SOUND..remap::SOUND + crate::app::SND_KEYS_MAX as u8).contains(&a))).collect::<Option<_>>()?;
    let mut out = radial_default();
    match list.len() {
        8 | SLOTS | ALL => out[..list.len()].copy_from_slice(&list),
        _ => return None,
    }
    Some(out)
}

/// "nome<TAB>caminho" de cada lugar e opção, separados por `|` (nenhum dos dois cabe num caminho do Windows).
fn parse_radial_prog(v: &str) -> [(String, String); crate::sys::radial::ALL] {
    let mut out: [(String, String); crate::sys::radial::ALL] = std::array::from_fn(|_| Default::default());
    for (o, x) in out.iter_mut().zip(v.split('|')) {
        if let Some((n, p)) = x.split_once('\t') {
            *o = (n.to_string(), p.to_string());
        }
    }
    out
}

pub fn data_dir() -> PathBuf {
    if crate::startup::is_installed() {
        crate::sys::known_folder(&windows::Win32::UI::Shell::FOLDERID_RoamingAppData).join("Prisma")
    } else {
        let exe = std::env::current_exe().unwrap_or_default();
        exe.parent().map(|p| p.join("PrismaData")).unwrap_or_else(|| PathBuf::from("PrismaData"))
    }
}

/// Linhas do config.ini com opções de um jogo, as que o `Options` do launcher lê.
const GAME_KEYS: [&str; 6] = ["opt_skip=", "snd_app=", "eq_app=", "meter_game=", "hdr_game=", "fs_app="];
/// Linhas globais refletidas em `Reply::Options` (não entram por jogo em `diff_games`).
const GLOBAL_KEYS: [&str; 6] = ["replay_on=", "replay_secs=", "cap_hdr=", "cap_target=", "cap_mode=", "meter_hdr="];

type GameLines = std::collections::HashMap<String, String>;

/// As linhas de jogo que `load` leu ou `save` gravou por último, para avisar só quem mudou.
static SAVED: std::sync::Mutex<Option<GameLines>> = std::sync::Mutex::new(None);
/// Último bloco de `GLOBAL_KEYS` gravado em `save`, para emitir `options_changed("")`.
static SAVED_GLOBAL: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
/// Últimas chaves de IA gravadas no Cofre/DPAPI, evitando regravar em todo `Config::save()`.
static SAVED_AI_KEYS: std::sync::Mutex<Option<[String; 4]>> = std::sync::Mutex::new(None);
/// Assinatura `(tamanho_bytes, fnv1a_64)` do último `config.ini` persistido em disco.
static SAVED_INI_SIG: std::sync::Mutex<Option<(usize, u64)>> = std::sync::Mutex::new(None);

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn ini_sig(text: &str) -> (usize, u64) {
    (text.len(), fnv1a_64(text.as_bytes()))
}

fn save_ini_if_changed(
    path: &std::path::Path,
    s: &str,
    sig_slot: &std::sync::Mutex<Option<(usize, u64)>>,
) -> std::io::Result<bool> {
    let sig = ini_sig(s);
    if *sig_slot.lock().unwrap_or_else(|e| e.into_inner()) == Some(sig) && path.exists() {
        return Ok(false);
    }
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    write_safe(path, s)?;
    *sig_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(sig);
    Ok(true)
}

const AI_CRED_TARGETS: [&str; 4] = [
    "Prisma/safeupd/gemini",
    "Prisma/safeupd/deepseek",
    "Prisma/safeupd/claude",
    "Prisma/safeupd/chatgpt",
];
const AI_DPAPI_ENTROPY: &[u8] = b"Prisma atualizacoes seguras";

fn ai_keys_path() -> PathBuf {
    data_dir().join("chaves_ia.bin")
}

fn clean_ai_secret(s: &str) -> String {
    s.trim().chars().filter(|c| !c.is_control()).collect()
}

fn pack_ai_keys(keys: &[String; 4]) -> Vec<u8> {
    let mut out = String::new();
    for (i, k) in keys.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(&clean_ai_secret(k));
    }
    out.into_bytes()
}

fn unpack_ai_keys(bytes: &[u8]) -> [String; 4] {
    let text = String::from_utf8_lossy(bytes);
    let mut out: [String; 4] = Default::default();
    for (slot, line) in out.iter_mut().zip(text.split('\n')) {
        *slot = clean_ai_secret(line);
    }
    out
}

unsafe fn dpapi_ai(data: &[u8], protect: bool) -> Option<Vec<u8>> {
    use windows::core::w;
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };
    let inp = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
    let ent = CRYPT_INTEGER_BLOB { cbData: AI_DPAPI_ENTROPY.len() as u32, pbData: AI_DPAPI_ENTROPY.as_ptr() as *mut u8 };
    let mut out = CRYPT_INTEGER_BLOB::default();
    let res = if protect {
        CryptProtectData(&inp, w!("Prisma"), Some(&ent), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
    } else {
        CryptUnprotectData(&inp, None, Some(&ent), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
    };
    res.ok()?;
    if out.pbData.is_null() {
        return None;
    }
    let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
    let _ = LocalFree(Some(HLOCAL(out.pbData as *mut _)));
    Some(v)
}

fn cred_read_one(target: &str) -> Option<String> {
    use windows::core::HSTRING;
    use windows::Win32::Security::Credentials::{CredFree, CredReadW, CREDENTIALW, CRED_TYPE_GENERIC};
    unsafe {
        let mut p: *mut CREDENTIALW = std::ptr::null_mut();
        CredReadW(&HSTRING::from(target), CRED_TYPE_GENERIC, None, &mut p).ok()?;
        let c = &*p;
        let blob = if c.CredentialBlob.is_null() || c.CredentialBlobSize == 0 {
            &[]
        } else {
            std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize)
        };
        let s = String::from_utf8(blob.to_vec()).ok();
        CredFree(p as *const _);
        s.map(|v| clean_ai_secret(&v)).filter(|v| !v.is_empty())
    }
}

fn cred_write_or_delete(target: &str, secret: &str) -> bool {
    use windows::core::{HSTRING, PWSTR};
    use windows::Win32::Security::Credentials::{
        CredDeleteW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
    };
    let clean = clean_ai_secret(secret);
    if clean.is_empty() {
        let _ = unsafe { CredDeleteW(&HSTRING::from(target), CRED_TYPE_GENERIC, None) };
        return true;
    }
    let mut t_wide: Vec<u16> = target.encode_utf16().chain([0]).collect();
    let mut u_wide: Vec<u16> = "Prisma".encode_utf16().chain([0]).collect();
    let mut blob = clean.into_bytes();
    let cred = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR(t_wide.as_mut_ptr()),
        UserName: PWSTR(u_wide.as_mut_ptr()),
        CredentialBlobSize: blob.len() as u32,
        CredentialBlob: blob.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        ..Default::default()
    };
    unsafe { CredWriteW(&cred, 0).is_ok() }
}

fn read_dpapi_ai_file() -> Option<[String; 4]> {
    let raw = std::fs::read(ai_keys_path()).ok()?;
    let dec = unsafe { dpapi_ai(&raw, false) }?;
    Some(unpack_ai_keys(&dec))
}

fn write_dpapi_ai_file(keys: &[String; 4]) {
    let path = ai_keys_path();
    if keys.iter().all(|k| k.trim().is_empty()) {
        let _ = std::fs::remove_file(path);
        return;
    }
    if let Some(enc) = unsafe { dpapi_ai(&pack_ai_keys(keys), true) } {
        if let Some(d) = path.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
        if std::fs::write(&tmp, &enc).is_ok() && std::fs::rename(&tmp, &path).is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

fn load_secure_ai_keys() -> [String; 4] {
    if crate::startup::is_installed() {
        let from_cred: [String; 4] = std::array::from_fn(|i| cred_read_one(AI_CRED_TARGETS[i]).unwrap_or_default());
        if from_cred.iter().any(|k| !k.is_empty()) {
            return from_cred;
        }
    }
    read_dpapi_ai_file().unwrap_or_default()
}

fn save_secure_ai_keys(keys: &[String; 4]) {
    let clean: [String; 4] = std::array::from_fn(|i| clean_ai_secret(&keys[i]));
    {
        let mut guard = SAVED_AI_KEYS.lock().unwrap_or_else(|e| e.into_inner());
        if guard.as_ref() == Some(&clean) {
            return;
        }
        *guard = Some(clean.clone());
    }
    if crate::startup::is_installed() {
        let mut all_ok = true;
        for (target, val) in AI_CRED_TARGETS.iter().zip(&clean) {
            if !cred_write_or_delete(target, val) {
                all_ok = false;
            }
        }
        if all_ok {
            let _ = std::fs::remove_file(ai_keys_path());
            return;
        }
    }
    write_dpapi_ai_file(&clean);
}

fn global_lines(text: &str) -> String {
    let mut out = String::new();
    for line in text.lines() {
        if GLOBAL_KEYS.iter().any(|k| line.starts_with(k)) {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

fn changed_global(text: &str) -> bool {
    let new = global_lines(text);
    let old = SAVED_GLOBAL.lock().unwrap_or_else(|e| e.into_inner()).replace(new.clone());
    old.is_some_and(|prev| prev != new)
}

fn init_baseline(c: &Config, on_disk: Option<&str>) {
    let text = c.text();
    *SAVED.lock().unwrap_or_else(|e| e.into_inner()) = Some(game_lines(&text));
    *SAVED_GLOBAL.lock().unwrap_or_else(|e| e.into_inner()) = Some(global_lines(&text));
    *SAVED_INI_SIG.lock().unwrap_or_else(|e| e.into_inner()) = on_disk.map(ini_sig);
}

/// As linhas de `GAME_KEYS`, juntas pelo exe (o primeiro campo).
fn game_lines(text: &str) -> GameLines {
    let mut m = GameLines::new();
    for line in text.lines() {
        if let Some(v) = GAME_KEYS.iter().find_map(|k| line.strip_prefix(k)) {
            let e = m.entry(v.split('|').next().unwrap_or_default().to_string()).or_default();
            if line.starts_with("meter_game=") {
                // `measured` (5) e `last` (12) mudam sem a pessoa mexer.
                let f: Vec<&str> = line.split('|').enumerate().map(|(i, f)| if i == 5 || i == 12 { "" } else { f }).collect();
                e.push_str(&f.join("|"));
            } else {
                e.push_str(line);
            }
            e.push('\n');
        }
    }
    m
}

/// Exes com linhas diferentes entre `old` e `new`, ordenados.
fn diff_games(old: &GameLines, new: &GameLines) -> Vec<String> {
    let mut out: Vec<String> = new.keys().chain(old.keys()).filter(|k| !k.is_empty() && new.get(*k) != old.get(*k)).cloned().collect();
    out.sort();
    out.dedup();
    out
}

/// Jogos que mudaram desde o último `load` ou `save`; `text` passa a ser a referência.
fn changed_games(text: &str) -> Vec<String> {
    let new = game_lines(text);
    let old = SAVED.lock().unwrap_or_else(|e| e.into_inner()).replace(new.clone()).unwrap_or_default();
    diff_games(&old, &new)
}

/// Acrescenta uma linha ao registro de ações.
pub fn log(line: &str) {
    use std::io::Write;
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(data_dir().join("acoes.log")) {
        let _ = writeln!(f, "{:04}-{:02}-{:02} {:02}:{:02}:{:02} {line}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond);
    }
}

/// O texto do config.ini, ou None se ele não existe. Bytes fora do UTF-8 (arquivo editado à mão) e
/// o BOM não fazem perder o resto. Preso por outro programa (antivírus, backup): tenta por meio segundo.
fn read_text(path: &std::path::Path) -> std::io::Result<Option<String>> {
    let mut tries = 0;
    loop {
        match std::fs::read(path) {
            Ok(b) => return Ok(Some(text_of(&b))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) if tries >= 5 => return Err(e),
            Err(_) => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        }
    }
}

fn text_of(b: &[u8]) -> String {
    let s = String::from_utf8_lossy(b);
    s.strip_prefix('\u{feff}').unwrap_or(&s).to_string()
}

pub fn config_path() -> PathBuf {
    data_dir().join("config.ini")
}

impl Config {
    pub fn load() -> Self {
        let mut c = Config::default();
        let text = match read_text(&config_path()) {
            Ok(Some(t)) => t,
            Ok(None) => {
                if !cfg!(test) && std::env::var_os("PRISMA_CONFIG").is_none() {
                    let stored = load_secure_ai_keys();
                    [c.safe_key, c.safe_ds_key, c.safe_claude_key, c.safe_gpt_key] = stored.clone();
                    *SAVED_AI_KEYS.lock().unwrap_or_else(|e| e.into_inner()) = Some(stored);
                }
                init_baseline(&c, None);
                return c;
            }
            Err(e) => {
                log(&format!("o config.ini não abriu ({e}): configurações de fábrica nesta sessão, sem gravar por cima"));
                (c.first_run, c.welcome, c.keep_file) = (false, false, true);
                return c;
            }
        };
        c.first_run = false;
        // Quem já usa não vê as boas-vindas, e a versão instalada sempre abriu como administrador.
        c.welcome = false;
        c.always_admin = crate::startup::is_installed();
        let power_seen = c.parse_lines(&text);
        if !power_seen {
            c.meter_items |= crate::meter::ITEM_POWER;
        }
        c.drop_helpers();
        // A lista substitui a lembrança antiga por programa.
        for p in c.profiles.iter_mut().filter(|p| p.borderless) {
            p.borderless = false;
            if !c.fs_apps.iter().any(|a| a.exe.eq_ignore_ascii_case(&p.exe)) {
                c.fs_apps.push(FsApp { exe: p.exe.clone(), path: String::new(), auto: true, kind: 0 });
            }
        }
        let mut disk_text: Option<String> = None;
        if !cfg!(test) && std::env::var_os("PRISMA_CONFIG").is_none() {
            let legacy_lines_in_ini = text.lines().any(|l| {
                matches!(
                    l.split_once('=').map(|(k, _)| k),
                    Some("safe_key" | "safe_ds_key" | "safe_claude_key" | "safe_gpt_key")
                )
            });
            let had_legacy_values = [&c.safe_key, &c.safe_ds_key, &c.safe_claude_key, &c.safe_gpt_key]
                .iter()
                .any(|k| !k.trim().is_empty());
            let stored = load_secure_ai_keys();
            let mut merged = stored.clone();
            for (slot, legacy) in merged.iter_mut().zip([&c.safe_key, &c.safe_ds_key, &c.safe_claude_key, &c.safe_gpt_key]) {
                let clean = clean_ai_secret(legacy);
                if !clean.is_empty() {
                    *slot = clean;
                }
            }
            [c.safe_key, c.safe_ds_key, c.safe_claude_key, c.safe_gpt_key] = merged.clone();
            if had_legacy_values {
                save_secure_ai_keys(&merged);
            } else {
                *SAVED_AI_KEYS.lock().unwrap_or_else(|e| e.into_inner()) = Some(merged);
            }
            if legacy_lines_in_ini {
                let cleaned = c.text();
                if write_safe(&config_path(), &cleaned).is_ok() {
                    disk_text = Some(cleaned);
                }
            }
        }
        init_baseline(&c, Some(disk_text.as_deref().unwrap_or(&text)));
        c
    }

    pub(crate) fn parse_lines(&mut self, text: &str) -> bool {
        let c = self;
        let mut power_seen = false;
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let b = v == "1";
            match k {
                "hk_fullscreen" => c.hk_fullscreen = Hotkey::parse(v),
                "hk_widget" => c.hk_widget = Hotkey::parse(v),
                "hk_optimize" => c.hk_optimize = Hotkey::parse(v),
                "hk_force" => c.hk_force = Hotkey::parse(v),
                "hk_explorer" => c.hk_explorer = Hotkey::parse(v),
                "hk_show" => c.hk_show = Hotkey::parse(v),
                "hk_find" => c.hk_find = Hotkey::parse(v),
                "hk_macro" => c.hk_macro = Hotkey::parse(v),
                "hk_shader" => {
                    for (slot, h) in c.hk_shader.iter_mut().zip(v.split(';')) {
                        *slot = Hotkey::parse(h);
                    }
                }
                "search_on" => c.search_on = v == "1",
                "search_drives" => c.search_drives = v.chars().filter(|c| c.is_ascii_uppercase() || *c == '-').collect(),
                "search_apps" => c.search_apps = v == "1",
                "search_web" => c.search_web = v == "1",
                "search_engines" => c.search_engines = v.chars().filter(|c| c.is_ascii_lowercase() || *c == ',' || *c == '-').collect(),
                "search_cmds" => c.search_cmds = v == "1",
                "search_term" => c.search_term = v == "1",
                "hk_shot" => c.hk_shot = Hotkey::parse(v),
                "hk_shot_full" => c.hk_shot_full = Hotkey::parse(v),
                "hk_shot_win" => c.hk_shot_win = Hotkey::parse(v),
                "hk_shot_mon" => c.hk_shot_mon = Hotkey::parse(v),
                "hk_record_full" => c.hk_record_full = Hotkey::parse(v),
                "hk_record" => c.hk_record = Hotkey::parse(v),
                "hk_replay" => c.hk_replay = Hotkey::parse(v),
                "fs_remember" => c.fs_remember = b,
                "vol_mods" => c.vol_mods = v.parse().unwrap_or(MOD_CTRL),
                "vol_step" => c.vol_step = v.parse().unwrap_or(5),
                "vol_osd" => c.vol_osd = b,
                "widget_on" => c.widget_on = b,
                "side_compact" => c.side_compact = b,
                "widget_style" => c.widget_style = v.parse().unwrap_or(0),
                "widget_items" => c.widget_items = crate::overlays::parse_items(v),
                "widget_x" => c.widget_x = v.parse().unwrap_or(24),
                "widget_y" => c.widget_y = v.parse().unwrap_or(24),
                "widget_dock" => c.widget_dock = b,
                "widget_dock_left" => c.widget_dock_left = b,
                "widget_panel" => c.widget_panel = b,
                "perf_always" => c.perf_always = b,
                "power_auto" => c.power_auto = b,
                "plan_game" => c.plan_game = v.into(),
                "plan_rest" => c.plan_rest = v.into(),
                "plan_fixed" => c.plan_fixed = v.into(),
                "plans_rev" => c.plans_rev = v.parse().unwrap_or(0),
                // Antes perguntava por padrão. Só quem escolheu otimizar sem perguntar continua assim.
                "on_game" => c.on_game = if v == "1" { 1 } else { 2 },
                "game_action" => c.on_game = v.parse().unwrap_or(2),
                "rule_fullscreen" => c.rule_fullscreen = b,
                "rule_gpu" => c.rule_gpu = b,
                "rule_cpu" => c.rule_cpu = b,
                "rule_library" => c.rule_library = b,
                "black" => c.black.push(v.into()),
                "white" => c.white.push(v.into()),
                "ignored" => c.ignored.push(v.into()),
                "opt_skip" => c.opt_skip.push(v.into()),
                "load_gpu_pct" => c.load_gpu_pct = v.parse().unwrap_or(40),
                "load_gpu_secs" => c.load_gpu_secs = v.parse().unwrap_or(5),
                "load_cpu_pct" => c.load_cpu_pct = v.parse().unwrap_or(35),
                "load_cpu_secs" => c.load_cpu_secs = v.parse().unwrap_or(20),
                "snd_app" => {
                    // Antes: exe|saída|entrada|caminho. Agora: exe|saída|entrada|fixo|volume|caminho.
                    let p: Vec<&str> = v.splitn(6, '|').collect();
                    let new = p.len() == 6 && matches!(p[3], "0" | "1") && p[4].parse::<i32>().is_ok();
                    if new {
                        c.snd_apps.push(SndApp { exe: p[0].into(), output: p[1].into(), input: p[2].into(), pinned: p[3] == "1", volume: p[4].parse().unwrap_or(-1), path: p[5].into() });
                    } else {
                        let p: Vec<&str> = v.splitn(4, '|').collect();
                        if p.len() == 4 {
                            c.snd_apps.push(SndApp { exe: p[0].into(), output: p[1].into(), input: p[2].into(), path: p[3].into(), pinned: false, volume: -1 });
                        }
                    }
                }
                "eq_app" => {
                    // exe|perfil; um terceiro campo (quando) fica para depois.
                    let p: Vec<&str> = v.split('|').collect();
                    if p.len() >= 2 && !p[0].is_empty() && !p[1].is_empty() {
                        c.eq_apps.push((p[0].into(), p[1].into()));
                    }
                }
                "eq_dev" => {
                    let p: Vec<&str> = v.split('|').collect();
                    if p.len() >= 2 && !p[0].is_empty() && !p[1].is_empty() {
                        c.eq_devs.push((p[0].into(), p[1].into()));
                    }
                }
                "snd_key" => c.snd_keys.extend(SndKey::parse(v)),
                "run_key" => c.run_keys.extend(RunKey::parse(v)),
                "act_key" => c.act_keys.extend(parse_act_key(v)),
                "run_key_uac" => c.run_key_uac = b,
                "snd_keep" => c.snd_keep = v.parse().unwrap_or(0),
                "surround_auto" => c.surround_auto = b,
                "surround_out" => c.surround_out = v.trim().to_string(),
                "surround_eq" => c.surround_eq = b,
                "surround_rear_db" => c.surround_rear_db = v.parse::<i8>().unwrap_or(-3).clamp(-6, 0),
                "share_name" => {
                    if let Some((id, name)) = v.split_once('|') {
                        c.share_names.push((id.into(), name.into()));
                    }
                }
                "meter_hdr" => c.meter_hdr = v.parse().unwrap_or(0),
                "meter_items" => c.meter_items = v.parse().unwrap_or(crate::meter::ITEMS_DEFAULT),
                "meter_compact" => c.meter_compact = v.parse().unwrap_or(0),
                "meter_power" => power_seen = true,
                "meter_op_compact" => c.meter_op_compact = v.parse().unwrap_or(84),
                "meter_op_full" => c.meter_op_full = v.parse().unwrap_or(88),
                "hk_meter_compact" => c.hk_meter_compact = Hotkey::parse(v),
                "hk_meter_full" => c.hk_meter_full = Hotkey::parse(v),
                "hk_meter_off" => c.hk_meter_off = Hotkey::parse(v),
                "meter_pos_compact" => c.meter_pos_compact = v.parse().unwrap_or(1),
                "meter_pos_full" => c.meter_pos_full = v.parse().unwrap_or(0),
                "hk_log" => c.hk_log = Hotkey::parse(v),
                // Antes era uma escolha entre 1, 5, 10 minutos e sem limite.
                "meter_log_time" => c.meter_log_min = [1, 5, 10, 0].get(v.parse::<usize>().unwrap_or(1)).copied().unwrap_or(5),
                "meter_log_min" => c.meter_log_min = v.parse().unwrap_or(5),
                "meter_log_auto" => c.meter_log_auto = v == "1",
                "meter_need_key" => c.meter_need_key = v == "1",
                "meter_hide_days" => c.meter_hide_days = v.parse().unwrap_or(0),
                "hk_meter_keys" => c.hk_meter_keys = Hotkey::parse(v),
                "hk_limit_toggle" => c.hk_limit_toggle = Hotkey::parse(v),
                "hk_hdr_menu" => c.hk_hdr_menu = Hotkey::parse(v),
                "hk_limit_up" => c.hk_limit_up = Hotkey::parse(v),
                "hk_limit_down" => c.hk_limit_down = Hotkey::parse(v),
                "meter_game" => {
                    let p: Vec<&str> = v.split('|').collect();
                    if p.len() >= 9 {
                        let n = |s: &str| s.parse().unwrap_or(0);
                        let flag = |i: usize| p.get(i).is_some_and(|v| *v == "1");
                        c.meter_games.push(MeterGame { exe: p[0].into(), view: n(p[1]), limit_mode: n(p[2]), limit_fps: p[3].parse().unwrap_or(0), limit_real: p[4] == "1", measured: p[5] == "1", hdr: n(p[6]), preset: n(p[7]), path: p[8].into(), inject: p.get(9).map_or(true, |v| *v == "1"), inject_off: flag(10), power: p.get(11).map_or(String::new(), |v| v.to_string()), last: p.get(12).and_then(|v| v.parse().ok()).filter(|d| *d > 0).unwrap_or_else(today), show: p.get(13).map_or(0, |v| n(v)), cpu_sets: p.get(14).map_or(0, |v| n(v)), pace_mode: p.get(15).map_or(crate::sys::inject::PACE_DEFAULT, |v| n(v).min(4)), swap_upgrade: flag(16) });
                    }
                }
                "hdr_game" => c.hdr_games.extend(HdrGame::parse(v)),
                "hdr_profile" => {
                    let p: Vec<&str> = v.split('|').collect();
                    if p.len() == 6 {
                        let num = |s: &str| s.parse().unwrap_or(0.0);
                        c.hdr_profiles.push(HdrProfile { screen: p[0].into(), mode: p[1].into(), file: p[2].into(), peak: num(p[3]), full: num(p[4]), black: num(p[5]) });
                    }
                }
                "nv_game" => c.nv_games.push(v.to_string()),
                "game" => c.games.extend(crate::games::Game::parse(v)),
                "game_api" => c.game_apis.extend(v.split_once('|').and_then(|(e, a)| Some((e.to_string(), a.parse().ok()?)))),
                "fs_app" => {
                    c.fs_apps.extend(FsApp::parse(v));
                }
                "profile" => {
                    let p: Vec<&str> = v.split('|').collect();
                    if p.len() == 5 {
                        c.profiles.push(Profile {
                            exe: p[0].into(),
                            borderless: p[1] == "1",
                            volume: p[2].parse().unwrap_or(-1),
                            plan: p[3].into(),
                            widget: p[4].parse().unwrap_or(0),
                        });
                    }
                }
                "cap_dir" => c.cap_dir = v.into(),
                "cap_target" => c.cap_target = v.parse().unwrap_or(0),
                "cap_mode" => c.cap_mode = v.parse().unwrap_or(0),
                "cap_codec" => c.cap_codec = v.parse().unwrap_or(0),
                "cap_hdr" => c.cap_hdr = b,
                "cap_sys_audio" => c.cap_sys_audio = b,
                "cap_mic" => c.cap_mic = b,
                "cap_cursor" => c.cap_cursor = b,
                "shot_hdr" => c.shot_hdr = b,
                "replay_on" => c.replay_on = b,
                "replay_secs" => c.replay_secs = v.parse().unwrap_or(30),
                "pad_notify" => c.pad_notify = b,
                "pad_map" => c.pad_map = b,
                "pad_low" => c.pad_low = v.parse::<u8>().unwrap_or(10).min(50),
                "pad_jitter_ms" => c.pad_jitter_ms = v.parse::<u32>().unwrap_or(0).min(100),
                "pad_speaker" => c.pad_speaker = b,
                "dsx_udp" => c.dsx_udp = b,
                "pad_xbox" => c.pad_xbox = b,
                "pad_xbox_merge" => c.pad_xbox_merge = b,
                "pad_xbox_game_only" => c.pad_xbox_game_only = b,
                "xbridge_usbip" => c.xbridge_usbip = b,
                "pad_radial" => c.pad_radial = parse_radial(v).unwrap_or_else(radial_default),
                "pad_radial_prog" => c.pad_radial_prog = parse_radial_prog(v),
                // "chave<TAB>perfil" separados por `|`, como nos programas do radial.
                "pad_fixed" => c.pad_fixed = v.split('|').filter_map(|x| x.split_once('\t')).map(|(k, n)| (k.to_string(), n.to_string())).collect(),
                "pad_hide" => c.pad_hide = v.split('|').filter(|x| !x.is_empty()).map(str::to_string).collect(),
                "pad_radial_two" => c.pad_radial_two = b,
                "pad_radial_left" => c.pad_radial_left = b,
                "pad_radial_btn" =>c.pad_radial_btn = v.parse::<u8>().unwrap_or(1).min(2),
                "pad_radial_ms" => c.pad_radial_ms = (v.parse::<u32>().unwrap_or(400) / 50 * 50).clamp(200, 2000),
                "pad_radial_tap" => c.pad_radial_tap = b,
                "pad_radial_keep" => c.pad_radial_keep = b,
                "pad_reopen_last" => c.pad_reopen_last = b,
                "pad_desktop" => c.pad_desktop = b,
                "pad_osk_two" => c.pad_osk_two = b,
                "pad_osk_letters_right" => c.pad_osk_letters_right = b,
                "pad_osk_dodge" => c.pad_osk_dodge = b,
                "pad_osk_repeat" => c.pad_osk_repeat = b,
                "pad_osk_repeat_ms" => c.pad_osk_repeat_ms = (v.parse::<u32>().unwrap_or(500) / 50 * 50).clamp(200, 2000),
                "pad_radial_ok" => c.pad_radial_ok = v.parse::<u8>().unwrap_or(0).min(5),
                "pad_radial_back" => c.pad_radial_back = v.parse::<u8>().unwrap_or(1).min(5),
                "pad_guide" => c.pad_guide = b,
                "pad_gamebar_prev" => c.pad_gamebar_prev = v.parse::<i64>().unwrap_or(-1),
                // Antes só havia português e inglês.
                "lang_en" => c.lang = if b { crate::i18n::EN } else { crate::i18n::PT },
                "lang" => c.lang = v.parse().unwrap_or(crate::i18n::EN),
                "update_auto" => c.update_auto = b,
                "upd_checked" => c.upd_checked = v.parse().unwrap_or(0),
                "upd_found" => c.upd_found = v.to_string(),
                "safe_every" => c.safe_every = v.parse().unwrap_or(0),
                "safe_wait" => c.safe_wait = v.parse().unwrap_or(72),
                "safe_key" => c.safe_key = v.trim().to_string(),
                "safe_ds_key" => c.safe_ds_key = v.trim().to_string(),
                "safe_claude_key" => c.safe_claude_key = v.trim().to_string(),
                "safe_gpt_key" => c.safe_gpt_key = v.trim().to_string(),
                "safe_ais" => c.safe_ais = v.parse::<u8>().unwrap_or(1) & 15,
                "seen_version" => c.seen_version = v.to_string(),
                "welcome" => c.welcome = b,
                "funcs_off" => c.funcs_off = parse_funcs(v),
                "toast_secs" => c.toast_secs = parse_toast_secs(v),
                "always_admin" => c.always_admin = b,
                "explorer_menu" => c.explorer_menu = b,
                "un_restore" => c.un_restore = b,
                "tw_log" => c.tw_log = b,
                "fs_fit" => c.fs_fit = crate::sys::fullscreen::Fit::parse(v),
                k if FS_FILTER_KEYS.contains(&k) => c.fs_filters[FS_FILTER_KEYS.iter().position(|x| *x == k).unwrap_or(0)] = v.to_string(),
                "un_silent" => c.un_silent = b,
                "tm_hook" => c.tm_hook = b,
                "paste_key" => c.paste_key = b,
                "del_key" => c.del_key = b,
                "files_dest" => {
                    let p = v.trim();
                    if !p.is_empty() && !p.chars().any(|c| c.is_control()) {
                        c.files_dest = p.to_string();
                    }
                }
                "files_notify" => c.files_notify = b,
                "diag_ai_cli" => {
                    let s: String = v.trim().chars().filter(|ch| !ch.is_control()).collect();
                    c.diag_ai_cli = s;
                }
                "diag_ai_cmd" => {
                    let s: String = v.trim().chars().filter(|ch| !ch.is_control()).collect();
                    c.diag_ai_cmd = s;
                }
                "diag_ai_args" => {
                    let s: String = v.trim().chars().filter(|ch| !ch.is_control()).collect();
                    c.diag_ai_args = s;
                }
                "diag_ai_restore_point" => c.diag_ai_restore_point = b,
                _ => {}
            }
        }
        power_seen
    }

    /// O config.ini como `save` grava.
    pub(crate) fn text(&self) -> String {
        let mut s = String::with_capacity(16 * 1024);
        let hk = |s: &mut String, k: &str, h: Hotkey| {
            let _ = writeln!(s, "{k}={},{}", h.mods, h.vk);
        };
        hk(&mut s, "hk_fullscreen", self.hk_fullscreen);
        hk(&mut s, "hk_widget", self.hk_widget);
        hk(&mut s, "hk_optimize", self.hk_optimize);
        hk(&mut s, "hk_force", self.hk_force);
        hk(&mut s, "hk_explorer", self.hk_explorer);
        hk(&mut s, "hk_show", self.hk_show);
        hk(&mut s, "hk_find", self.hk_find);
        hk(&mut s, "hk_macro", self.hk_macro);
        let _ = writeln!(s, "hk_shader={}", self.hk_shader.map(|h| format!("{},{}", h.mods, h.vk)).join(";"));
        let _ = writeln!(s, "search_on={}", self.search_on as u8);
        let _ = writeln!(s, "search_drives={}", self.search_drives);
        let _ = writeln!(s, "search_apps={}", self.search_apps as u8);
        let _ = writeln!(s, "search_web={}", self.search_web as u8);
        let _ = writeln!(s, "search_engines={}", self.search_engines);
        let _ = writeln!(s, "search_cmds={}", self.search_cmds as u8);
        let _ = writeln!(s, "search_term={}", self.search_term as u8);
        hk(&mut s, "hk_shot", self.hk_shot);
        hk(&mut s, "hk_shot_full", self.hk_shot_full);
        hk(&mut s, "hk_shot_win", self.hk_shot_win);
        hk(&mut s, "hk_shot_mon", self.hk_shot_mon);
        hk(&mut s, "hk_record_full", self.hk_record_full);
        hk(&mut s, "hk_record", self.hk_record);
        hk(&mut s, "hk_replay", self.hk_replay);
        let b = |v: bool| if v { 1 } else { 0 };
        let _ = writeln!(s, "fs_remember={}", b(self.fs_remember));
        let _ = writeln!(s, "vol_mods={}", self.vol_mods);
        let _ = writeln!(s, "vol_step={}", self.vol_step);
        let _ = writeln!(s, "vol_osd={}", b(self.vol_osd));
        let _ = writeln!(s, "widget_on={}", b(self.widget_on));
        let _ = writeln!(s, "side_compact={}", b(self.side_compact));
        let _ = writeln!(s, "widget_style={}", self.widget_style);
        let _ = writeln!(s, "widget_items={}", self.widget_items);
        let _ = writeln!(s, "widget_x={}", self.widget_x);
        let _ = writeln!(s, "widget_y={}", self.widget_y);
        let _ = writeln!(s, "widget_dock={}", b(self.widget_dock));
        let _ = writeln!(s, "widget_dock_left={}", b(self.widget_dock_left));
        let _ = writeln!(s, "widget_panel={}", b(self.widget_panel));
        let _ = writeln!(s, "perf_always={}", b(self.perf_always));
        let _ = writeln!(s, "power_auto={}", b(self.power_auto));
        let _ = writeln!(s, "plan_game={}", self.plan_game);
        let _ = writeln!(s, "plan_rest={}", self.plan_rest);
        let _ = writeln!(s, "plan_fixed={}", self.plan_fixed);
        let _ = writeln!(s, "plans_rev={}", self.plans_rev);
        let _ = writeln!(s, "game_action={}", self.on_game);
        let _ = writeln!(s, "rule_fullscreen={}", b(self.rule_fullscreen));
        let _ = writeln!(s, "rule_gpu={}", b(self.rule_gpu));
        let _ = writeln!(s, "rule_cpu={}", b(self.rule_cpu));
        let _ = writeln!(s, "rule_library={}", b(self.rule_library));
        for v in &self.black {
            let _ = writeln!(s, "black={v}");
        }
        for v in &self.white {
            let _ = writeln!(s, "white={v}");
        }
        for v in &self.ignored {
            let _ = writeln!(s, "ignored={v}");
        }
        for v in &self.opt_skip {
            let _ = writeln!(s, "opt_skip={v}");
        }
        for p in &self.profiles {
            let _ = writeln!(
                s,
                "profile={}|{}|{}|{}|{}",
                p.exe,
                b(p.borderless),
                p.volume,
                p.plan,
                p.widget
            );
        }
        let _ = writeln!(s, "cap_dir={}", self.cap_dir);
        let _ = writeln!(s, "cap_target={}", self.cap_target);
        let _ = writeln!(s, "cap_mode={}", self.cap_mode);
        let _ = writeln!(s, "cap_codec={}", self.cap_codec);
        let _ = writeln!(s, "cap_hdr={}", b(self.cap_hdr));
        let _ = writeln!(s, "cap_sys_audio={}", b(self.cap_sys_audio));
        let _ = writeln!(s, "cap_mic={}", b(self.cap_mic));
        let _ = writeln!(s, "cap_cursor={}", b(self.cap_cursor));
        let _ = writeln!(s, "shot_hdr={}", b(self.shot_hdr));
        let _ = writeln!(s, "replay_on={}", b(self.replay_on));
        let _ = writeln!(s, "replay_secs={}", self.replay_secs);
        let _ = writeln!(s, "pad_notify={}", b(self.pad_notify));
        let _ = writeln!(s, "pad_map={}", b(self.pad_map));
        let _ = writeln!(s, "pad_low={}", self.pad_low);
        let _ = writeln!(s, "pad_jitter_ms={}", self.pad_jitter_ms);
        let _ = writeln!(s, "pad_speaker={}", b(self.pad_speaker));
        let _ = writeln!(s, "dsx_udp={}", b(self.dsx_udp));
        let _ = writeln!(s, "pad_xbox={}", b(self.pad_xbox));
        let _ = writeln!(s, "pad_xbox_merge={}", b(self.pad_xbox_merge));
        let _ = writeln!(s, "pad_xbox_game_only={}", b(self.pad_xbox_game_only));
        let _ = writeln!(s, "xbridge_usbip={}", b(self.xbridge_usbip));
        let _ = writeln!(s, "pad_radial={}", self.pad_radial.map(|a| a.to_string()).join(","));
        let _ = writeln!(s, "pad_fixed={}", self.pad_fixed.iter().map(|(k, n)| format!("{k}\t{n}")).collect::<Vec<_>>().join("|"));
        let _ = writeln!(s, "pad_hide={}", self.pad_hide.join("|"));
        let _ = writeln!(s, "pad_radial_prog={}", self.pad_radial_prog.iter().map(|(n, p)| format!("{n}\t{p}")).collect::<Vec<_>>().join("|"));
        let _ = writeln!(s, "pad_radial_two={}", b(self.pad_radial_two));
        let _ = writeln!(s, "pad_radial_left={}", b(self.pad_radial_left));
        let _ = writeln!(s, "pad_radial_btn={}", self.pad_radial_btn);
        let _ = writeln!(s, "pad_radial_ms={}", self.pad_radial_ms);
        let _ = writeln!(s, "pad_radial_tap={}", b(self.pad_radial_tap));
        let _ = writeln!(s, "pad_radial_keep={}", b(self.pad_radial_keep));
        let _ = writeln!(s, "pad_reopen_last={}", b(self.pad_reopen_last));
        let _ = writeln!(s, "pad_desktop={}", b(self.pad_desktop));
        let _ = writeln!(s, "pad_osk_two={}", b(self.pad_osk_two));
        let _ = writeln!(s, "pad_osk_letters_right={}", b(self.pad_osk_letters_right));
        let _ = writeln!(s, "pad_osk_dodge={}", b(self.pad_osk_dodge));
        let _ = writeln!(s, "pad_osk_repeat={}", b(self.pad_osk_repeat));
        let _ = writeln!(s, "pad_osk_repeat_ms={}", self.pad_osk_repeat_ms);
        let _ = writeln!(s, "pad_radial_ok={}", self.pad_radial_ok);
        let _ = writeln!(s, "pad_radial_back={}", self.pad_radial_back);
        let _ = writeln!(s, "pad_guide={}", b(self.pad_guide));
        let _ = writeln!(s, "pad_gamebar_prev={}", self.pad_gamebar_prev);
        let _ = writeln!(s, "lang={}", self.lang);
        let _ = writeln!(s, "update_auto={}", b(self.update_auto));
        let _ = writeln!(s, "upd_checked={}", self.upd_checked);
        let _ = writeln!(s, "upd_found={}", self.upd_found);
        let _ = writeln!(s, "safe_every={}", self.safe_every);
        let _ = writeln!(s, "safe_wait={}", self.safe_wait);
        let _ = writeln!(s, "safe_ais={}", self.safe_ais);
        let _ = writeln!(s, "seen_version={}", self.seen_version);
        let _ = writeln!(s, "welcome={}", b(self.welcome));
        let _ = writeln!(s, "funcs_off={}", funcs_line(&self.funcs_off));
        let _ = writeln!(s, "toast_secs={}", self.toast_secs);
        let _ = writeln!(s, "always_admin={}", b(self.always_admin));
        let _ = writeln!(s, "explorer_menu={}", b(self.explorer_menu));
        let _ = writeln!(s, "un_restore={}", b(self.un_restore));
        let clean_files_dest: String = self.files_dest.chars().filter(|c| !c.is_control()).collect();
        let _ = writeln!(s, "files_dest={clean_files_dest}");
        let _ = writeln!(s, "files_notify={}", b(self.files_notify));
        let _ = writeln!(s, "load_gpu_pct={}", self.load_gpu_pct);
        let _ = writeln!(s, "load_gpu_secs={}", self.load_gpu_secs);
        let _ = writeln!(s, "load_cpu_pct={}", self.load_cpu_pct);
        let _ = writeln!(s, "load_cpu_secs={}", self.load_cpu_secs);
        for (id, name) in &self.share_names {
            let _ = writeln!(s, "share_name={id}|{name}");
        }
        for a in &self.snd_apps {
            let _ = writeln!(s, "snd_app={}", a.line());
        }
        for (exe, profile) in &self.eq_apps {
            let _ = writeln!(s, "eq_app={exe}|{profile}");
        }
        for (guid, profile) in &self.eq_devs {
            let _ = writeln!(s, "eq_dev={guid}|{profile}");
        }
        for k in &self.snd_keys {
            let _ = writeln!(s, "snd_key={}", k.line());
        }
        for k in &self.run_keys {
            let _ = writeln!(s, "run_key={}", k.line());
        }
        for (n, k) in self.act_keys.iter().filter(|e| e.1.vk != 0) {
            let _ = writeln!(s, "act_key={n}|{},{}", k.mods, k.vk);
        }
        let _ = writeln!(s, "run_key_uac={}", b(self.run_key_uac));
        let _ = writeln!(s, "snd_keep={}", self.snd_keep);
        let _ = writeln!(s, "surround_auto={}", b(self.surround_auto));
        if !self.surround_out.is_empty() {
            let _ = writeln!(s, "surround_out={}", self.surround_out);
        }
        let _ = writeln!(s, "surround_eq={}", b(self.surround_eq));
        let _ = writeln!(s, "surround_rear_db={}", self.surround_rear_db.clamp(-6, 0));
        let _ = writeln!(s, "meter_hdr={}", self.meter_hdr);
        let _ = writeln!(s, "meter_items={}\nmeter_power=1", self.meter_items);
        let _ = writeln!(s, "meter_compact={}", self.meter_compact);
        let _ = writeln!(s, "meter_op_compact={}", self.meter_op_compact);
        let _ = writeln!(s, "meter_op_full={}", self.meter_op_full);
        hk(&mut s, "hk_meter_compact", self.hk_meter_compact);
        hk(&mut s, "hk_meter_full", self.hk_meter_full);
        hk(&mut s, "hk_meter_off", self.hk_meter_off);
        s.push_str(&format!("meter_pos_compact={}\nmeter_pos_full={}\n", self.meter_pos_compact, self.meter_pos_full));
        hk(&mut s, "hk_log", self.hk_log);
        s.push_str(&format!("meter_log_min={}\nmeter_log_auto={}\nmeter_hide_days={}\n", self.meter_log_min, self.meter_log_auto as u8, self.meter_hide_days));
        let _ = writeln!(s, "meter_need_key={}", self.meter_need_key as u8);
        hk(&mut s, "hk_meter_keys", self.hk_meter_keys);
        hk(&mut s, "hk_limit_toggle", self.hk_limit_toggle);
        hk(&mut s, "hk_hdr_menu", self.hk_hdr_menu);
        hk(&mut s, "hk_limit_up", self.hk_limit_up);
        hk(&mut s, "hk_limit_down", self.hk_limit_down);
        for g in &self.meter_games {
            let _ = writeln!(s, "meter_game={}", g.line());
        }
        for g in &self.hdr_games {
            let _ = writeln!(s, "hdr_game={}", g.line());
        }
        for p in &self.hdr_profiles {
            let _ = writeln!(s, "hdr_profile={}|{}|{}|{}|{}|{}", p.screen, p.mode, p.file, p.peak, p.full, p.black);
        }
        for g in &self.nv_games {
            let _ = writeln!(s, "nv_game={g}");
        }
        for g in &self.games {
            let _ = writeln!(s, "game={}", g.line());
        }
        for (e, a) in &self.game_apis {
            let _ = writeln!(s, "game_api={e}|{a}");
        }
        for a in &self.fs_apps {
            let _ = writeln!(s, "fs_app={}", a.line());
        }
        let _ = writeln!(s, "fs_fit={}", self.fs_fit.key());
        for (k, f) in FS_FILTER_KEYS.iter().zip(&self.fs_filters) {
            let _ = writeln!(s, "{k}={f}");
        }
        let _ = writeln!(s, "tw_log={}", b(self.tw_log));
        let _ = writeln!(s, "un_silent={}", b(self.un_silent));
        let _ = writeln!(s, "tm_hook={}", b(self.tm_hook));
        let _ = writeln!(s, "paste_key={}", b(self.paste_key));
        let _ = writeln!(s, "del_key={}", b(self.del_key));
        let clean = |raw: &str| raw.chars().map(|ch| if ch.is_control() { ' ' } else { ch }).collect::<String>();
        let _ = writeln!(s, "diag_ai_cli={}", clean(self.diag_ai_cli.trim()));
        let _ = writeln!(s, "diag_ai_cmd={}", clean(self.diag_ai_cmd.trim()));
        let _ = writeln!(s, "diag_ai_args={}", clean(self.diag_ai_args.trim()));
        let _ = writeln!(s, "diag_ai_restore_point={}", b(self.diag_ai_restore_point));
        s
    }

    pub fn save(&self) {
        let s = self.text();
        for exe in changed_games(&s) {
            crate::link::options_changed(&exe);
        }
        if changed_global(&s) {
            crate::link::options_changed("");
        }
        if self.keep_file {
            return;
        }
        let path = config_path();
        // Antivírus, backup ou OneDrive podem segurar o arquivo por um instante: tenta como o read_text.
        let mut tries = 0;
        while let Err(e) = save_ini_if_changed(&path, &s, &SAVED_INI_SIG) {
            // Só arquivo preso (acesso negado, em uso) passa sozinho; disco cheio não muda esperando.
            let busy = e.kind() == std::io::ErrorKind::PermissionDenied || matches!(e.raw_os_error(), Some(5 | 32));
            if !busy || tries >= 5 {
                log(&format!("o config.ini não gravou ({e}): a mudança se perde ao fechar"));
                break;
            }
            tries += 1;
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        if !cfg!(test) && std::env::var_os("PRISMA_CONFIG").is_none() {
            save_secure_ai_keys(&[
                self.safe_key.clone(),
                self.safe_ds_key.clone(),
                self.safe_claude_key.clone(),
                self.safe_gpt_key.clone(),
            ]);
            let games: Vec<String> = self.meter_games.iter().map(|g| g.exe.clone()).collect();
            crate::stream::Opts::save_games(&games);
        }
    }

    /// Entrada do programa na lista de som, criada se ainda não existir.
    pub fn snd_entry(&mut self, exe: &str, path: &str) -> &mut SndApp {
        if let Some(i) = self.snd_apps.iter().position(|a| a.exe.eq_ignore_ascii_case(exe)) {
            if self.snd_apps[i].path.is_empty() {
                self.snd_apps[i].path = path.to_string();
            }
            return &mut self.snd_apps[i];
        }
        let i = self.snd_apps.len();
        self.snd_apps.push(SndApp { exe: exe.to_string(), path: path.to_string(), volume: -1, ..Default::default() });
        &mut self.snd_apps[i]
    }

    pub fn fs_auto(&self, exe: &str) -> bool {
        self.fs_apps.iter().any(|a| a.auto && a.exe.eq_ignore_ascii_case(exe))
    }

    /// Acrescenta o programa à lista, sem mudar a escolha de quem já estava nela.
    pub fn fs_note(&mut self, exe: &str, path: &str) {
        match self.fs_apps.iter_mut().find(|a| a.exe.eq_ignore_ascii_case(exe)) {
            Some(a) if a.path.is_empty() => a.path = path.to_string(),
            Some(_) => {}
            None => self.fs_apps.push(FsApp { exe: exe.to_string(), path: path.to_string(), auto: false, kind: 0 }),
        }
    }

    pub fn reset(&mut self, page: Defaults) {
        let d = Config::default();
        match page {
            Defaults::Capture => {
                self.hk_shot = d.hk_shot;
                self.hk_shot_full = d.hk_shot_full;
                self.hk_shot_win = d.hk_shot_win;
                self.hk_shot_mon = d.hk_shot_mon;
                self.hk_record = d.hk_record;
                self.hk_record_full = d.hk_record_full;
                self.hk_replay = d.hk_replay;
                self.cap_dir = d.cap_dir;
                self.cap_target = d.cap_target;
                self.cap_mode = d.cap_mode;
                self.cap_codec = d.cap_codec;
                self.cap_hdr = d.cap_hdr;
                self.cap_sys_audio = d.cap_sys_audio;
                self.cap_mic = d.cap_mic;
                self.cap_cursor = d.cap_cursor;
                self.shot_hdr = d.shot_hdr;
                self.replay_on = d.replay_on;
                self.replay_secs = d.replay_secs;
            }
            Defaults::Energy => {
                self.power_auto = d.power_auto;
                self.plan_game = d.plan_game;
                self.plan_rest = d.plan_rest;
                self.plan_fixed = d.plan_fixed;
                self.on_game = d.on_game;
                self.rule_fullscreen = d.rule_fullscreen;
                self.rule_gpu = d.rule_gpu;
                self.rule_cpu = d.rule_cpu;
                self.rule_library = d.rule_library;
                self.load_gpu_pct = d.load_gpu_pct;
                self.load_gpu_secs = d.load_gpu_secs;
                self.load_cpu_pct = d.load_cpu_pct;
                self.load_cpu_secs = d.load_cpu_secs;
            }
            Defaults::Fullscreen => {
                self.hk_fullscreen = d.hk_fullscreen;
                self.fs_fit = d.fs_fit;
                self.fs_filters = d.fs_filters;
                for a in &mut self.fs_apps {
                    a.auto = false;
                }
            }
            Defaults::Meter => {
                self.meter_hdr = d.meter_hdr;
                self.meter_items = d.meter_items;
                self.meter_compact = d.meter_compact;
                self.meter_op_compact = d.meter_op_compact;
                self.meter_op_full = d.meter_op_full;
                self.hk_meter_compact = d.hk_meter_compact;
                self.hk_meter_full = d.hk_meter_full;
                self.hk_meter_off = d.hk_meter_off;
                self.meter_pos_compact = d.meter_pos_compact;
                self.meter_pos_full = d.meter_pos_full;
                self.hk_log = d.hk_log;
                self.meter_log_min = d.meter_log_min;
                self.meter_log_auto = d.meter_log_auto;
                self.hk_meter_keys = d.hk_meter_keys;
                self.meter_need_key = d.meter_need_key;
                self.hk_limit_toggle = d.hk_limit_toggle;
                self.hk_limit_up = d.hk_limit_up;
                self.hk_limit_down = d.hk_limit_down;
            }
            Defaults::Volume => {
                self.vol_mods = d.vol_mods;
                self.vol_step = d.vol_step;
                self.vol_osd = d.vol_osd;
            }
            Defaults::Widget => {
                self.hk_widget = d.hk_widget;
                self.widget_on = d.widget_on;
                self.widget_style = d.widget_style;
                self.widget_items = d.widget_items;
                self.widget_x = d.widget_x;
                self.widget_y = d.widget_y;
                self.widget_dock = d.widget_dock;
                self.widget_dock_left = d.widget_dock_left;
                self.widget_panel = d.widget_panel;
            }
            Defaults::Optimize => {
                self.black = d.black;
                self.white = d.white;
                self.ignored = d.ignored;
            }
            Defaults::Settings => {
                self.hk_optimize = d.hk_optimize;
                self.hk_force = d.hk_force;
                self.hk_explorer = d.hk_explorer;
                self.hk_show = d.hk_show;
                self.update_auto = d.update_auto;
                self.lang = d.lang;
                self.toast_secs = d.toast_secs;
            }
            Defaults::Tweaks => {
                self.tw_log = d.tw_log;
                self.un_restore = d.un_restore;
            }
            Defaults::Uninstall => {
                self.un_restore = d.un_restore;
                self.un_silent = d.un_silent;
            }
        }
    }

    pub fn profile_mut(&mut self, exe: &str) -> &mut Profile {
        if let Some(i) = self.profiles.iter().position(|p| p.exe.eq_ignore_ascii_case(exe)) {
            return &mut self.profiles[i];
        }
        let i = self.profiles.len();
        self.profiles.push(Profile { exe: exe.into(), volume: -1, ..Default::default() });
        &mut self.profiles[i]
    }

    pub fn profile(&self, exe: &str) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.exe.eq_ignore_ascii_case(exe))
    }

    /// Versões antigas criaram linha para o vigia de travamento e o lançador, que nascem com o jogo.
    /// Nas listas que a pessoa monta à mão (som, equalizador, tela cheia, otimizar), só o vigia de
    /// travamento sai: Steam ou Explorer ali foram escolha dela.
    fn drop_helpers(&mut self) {
        use crate::sys::power::{is_crash_helper as crash, is_helper as helper};
        self.meter_games.retain(|g| !helper(&g.exe));
        self.hdr_games.retain(|g| !helper(&g.exe));
        self.fs_apps.retain(|a| !crash(&a.exe));
        self.snd_apps.retain(|a| !crash(&a.exe));
        self.eq_apps.retain(|(e, _)| !crash(e));
        self.opt_skip.retain(|e| !crash(e));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_games_whose_lines_changed_are_reported() {
        let old = game_lines("opt_skip=a.exe\nfs_app=b.exe|1|C:/b.exe|0\nhdr_game=c.exe|2|\nmeter_on=1\n");
        let new = game_lines("opt_skip=a.exe\nfs_app=b.exe|0|C:/b.exe|0\neq_app=d.exe|Fones\nmeter_on=0\n");
        // b mudou, c saiu, d entrou; a ficou igual e as opções gerais não contam.
        assert_eq!(diff_games(&old, &new), ["b.exe", "c.exe", "d.exe"]);
        assert!(diff_games(&new, &new).is_empty());
        // O dia jogado e o "já medido" mudam sozinhos: não são opção.
        let a = game_lines("meter_game=g.exe|1|0|0|0|0|0|0||0|0||100|0\n");
        let b = game_lines("meter_game=g.exe|1|0|0|0|1|0|0||0|0||200|0\n");
        assert!(diff_games(&a, &b).is_empty());
    }

    #[test]
    fn helpers_leave_only_the_lists_the_detector_fills() {
        let mut c = Config::default();
        let snd = |exe: &str| SndApp { exe: exe.into(), ..Default::default() };
        c.snd_apps = vec![snd("steamwebhelper.exe"), snd("UnityCrashHandler64.exe")];
        c.opt_skip = vec!["explorer.exe".into(), "CrashReportClient.exe".into()];
        c.meter_games = vec![MeterGame { exe: "steam.exe".into(), ..Default::default() }, MeterGame { exe: "g.exe".into(), ..Default::default() }];
        c.drop_helpers();
        assert_eq!(c.snd_apps.iter().map(|a| a.exe.as_str()).collect::<Vec<_>>(), ["steamwebhelper.exe"]);
        assert_eq!(c.opt_skip, ["explorer.exe"]);
        assert_eq!(c.meter_games.iter().map(|g| g.exe.as_str()).collect::<Vec<_>>(), ["g.exe"]);
    }

    #[test]
    fn meter_game_cpu_sets_and_pace_roundtrip_compatibly() {
        let mut c = Config::default();
        c.parse_lines("meter_game=old.exe|0|0|0|0|0|0|0|C:\\old.exe|1|0||100|0\nmeter_game=x3d.exe|0|0|0|0|0|0|0|C:\\x3d.exe|1|0||100|0|1\nmeter_game=p3.exe|0|3|116|0|0|0|0|C:\\p3.exe|1|0||100|0|0|2|1\nmeter_game=vrr.exe|0|2|120|1|0|0|0|C:\\vrr.exe|1|0||100|0|0|0|0\nmeter_game=pred.exe|0|2|116|0|0|0|0|C:\\pred.exe|1|0||100|0|0|4|0\nmeter_game=oob.exe|0|2|60|0|0|0|0|C:\\oob.exe|1|0||100|0|0|99|0\n");
        assert_eq!(c.meter_games.len(), 6);
        assert_eq!((c.meter_games[0].cpu_sets, c.meter_games[0].pace_mode, c.meter_games[0].swap_upgrade), (0, 1, false));
        assert_eq!((c.meter_games[1].cpu_sets, c.meter_games[1].pace_mode, c.meter_games[1].swap_upgrade), (1, 1, false));
        assert_eq!((c.meter_games[2].limit_mode, c.meter_games[2].pace_mode, c.meter_games[2].swap_upgrade), (3, 2, true));
        assert_eq!((c.meter_games[3].limit_mode, c.meter_games[3].pace_mode, c.meter_games[3].swap_upgrade), (2, 0, false));
        assert_eq!(c.meter_games[4].pace_mode, 4);
        assert_eq!(c.meter_games[5].pace_mode, 4);
        assert_eq!(c.meter_games[0].line().split('|').count(), 14);
        assert_eq!(c.meter_games[1].line().split('|').count(), 15);
        assert_eq!(c.meter_games[2].line().split('|').count(), 17);
        assert_eq!(c.meter_games[3].line().split('|').count(), 17);
        assert!(c.meter_games[2].line().ends_with("|0|2|1"));
        assert!(c.meter_games[3].line().ends_with("|0|0|0"));
        assert!(c.meter_games[4].line().ends_with("|0|4|0"));
    }

    #[test]
    fn atalhos_padrao_nao_se_repetem() {
        let c = Config::default();
        let mut v = vec![c.hk_fullscreen, c.hk_widget, c.hk_optimize, c.hk_force, c.hk_find, c.hk_shot, c.hk_shot_full, c.hk_shot_win, c.hk_shot_mon, c.hk_record, c.hk_record_full, c.hk_replay];
        v.extend([c.hk_meter_compact, c.hk_meter_full, c.hk_meter_off, c.hk_log, c.hk_meter_keys, c.hk_limit_toggle, c.hk_limit_up, c.hk_limit_down]);
        v.extend(c.hk_shader);
        v.retain(|k| k.vk != 0);
        for (i, a) in v.iter().enumerate() {
            assert!(!v[i + 1..].contains(a), "{} repetido", a.label());
        }
    }

    #[test]
    fn atalho_de_aparelho_le_linha_antiga_e_nova() {
        let old = SndKey::parse("6,97|{s}.{a}|{e}.{b}").unwrap();
        assert_eq!((old.output.as_str(), old.input.as_str(), old.eq.as_str()), ("{s}.{a}", "{e}.{b}", ""));
        let new = SndKey { eq: "Jogos".into(), ..old };
        let back = SndKey::parse(&new.line()).unwrap();
        assert_eq!((back.key, back.output, back.input, back.eq), (new.key, new.output, new.input, new.eq));
        assert!(SndKey::parse("6,97|só a saída").is_none());
    }

    #[test]
    fn radial_parses_eight_valid_actions() {
        assert_eq!(parse_radial("26,1,5,6,17,25,20,4"), Some(radial_default()));
        assert_eq!(parse_radial("255,1,5,6,17,25,20,4").map(|r| r[0]), Some(crate::sys::radial::EMPTY));
        assert_eq!(parse_radial("1,2,3"), None);
        // Dezesseis: o stick esquerdo também vem do arquivo.
        let all = parse_radial("26,1,5,6,17,25,20,4,0,0,0,0,0,0,0,255").unwrap();
        assert_eq!((all[8], all[15]), (0, crate::sys::radial::EMPTY));
        // O próprio radial e ação que não existe ficam de fora.
        assert_eq!(parse_radial("27,1,5,6,17,25,20,4"), None);
        assert_eq!(parse_radial("99,1,5,6,17,25,20,4"), None);
        // Lugar de programa: o nome e o caminho voltam como foram gravados.
        assert_eq!(parse_radial("254,1,5,6,17,25,20,4").map(|r| r[0]), Some(crate::sys::radial::PROGRAM));
        let p = parse_radial_prog("Bloco de Notas\tC:\\Windows\\notepad.exe|||");
        assert_eq!(p[0], ("Bloco de Notas".to_string(), "C:\\Windows\\notepad.exe".to_string()));
        assert_eq!(p[1], Default::default());
        // Lugar de 4 opções e as opções dele voltam; nas opções, `GROUP` não vale.
        let mut v = radial_default();
        v[2] = crate::sys::radial::GROUP;
        v[crate::sys::radial::sub(2, 3)] = 7;
        let text = v.map(|a| a.to_string()).join(",");
        assert_eq!(parse_radial(&text), Some(v));
        v[crate::sys::radial::sub(2, 0)] = crate::sys::radial::GROUP;
        assert_eq!(parse_radial(&v.map(|a| a.to_string()).join(",")), None);
    }

    #[test]
    fn config_text_survives_bom_and_bad_bytes() {
        assert_eq!(text_of(b"\xef\xbb\xbflang=1\n"), "lang=1\n");
        // Um byte do Windows-1252 no meio: só ele vira o caractere de troca.
        let t = text_of(b"x=a\xe7\nlang=2\n");
        assert!(t.ends_with("\nlang=2\n"));
        let dir = std::env::temp_dir().join(format!("prisma-cfg-{}", std::process::id()));
        assert!(read_text(&dir.join("nao-existe.ini")).unwrap().is_none());
    }

    #[test]
    fn programa_do_fullscreenizer() {
        let a = FsApp { exe: "jogo.exe".into(), auto: true, path: r"C:\Jogos\jogo.exe".into(), kind: 2 };
        let b = FsApp::parse(&a.line()).unwrap();
        assert_eq!((b.exe, b.auto, b.path, b.kind), (a.exe, a.auto, a.path, a.kind));
        assert_eq!(FsApp::parse(r"jogo.exe|0|C:\jogo.exe").unwrap().kind, 0, "linha antiga fica 3D");
        assert_eq!(FsApp::parse(r"jogo.exe|0|C:\jogo.exe|9").unwrap().kind, 0, "tipo que não existe");
        assert!(FsApp::parse("jogo.exe|1").is_none());
    }

    #[test]
    fn act_key_round_trip() {
        assert_eq!(parse_act_key(&format!("14|{},72", MOD_CTRL)), Some((14, Hotkey::new(MOD_CTRL, 0x48))));
        assert_eq!(parse_act_key("90|2,72").map(|e| e.0), Some(crate::sys::remap::MACRO_REC));
        // Ação que não existe (ou só de controle, como o radial) e linha quebrada: nada.
        assert_eq!(parse_act_key("27|2,72"), None);
        assert_eq!(parse_act_key("250|2,72"), None);
        assert_eq!(parse_act_key("x"), None);
        assert!(Config::default().pad_desktop);
    }

    #[test]
    fn run_key_round_trip() {
        let k = RunKey { key: Hotkey::new(MOD_CTRL | MOD_ALT, 0x54), admin: true, path: r"C:\Windows\System32\cmd.exe".into() };
        assert_eq!(k.line(), format!(r"{},84|1|C:\Windows\System32\cmd.exe", MOD_CTRL | MOD_ALT));
        assert_eq!(RunKey::parse(&k.line()), Some(k));
        assert_eq!(RunKey::parse("3,84|0|").map(|k| (k.key.label(), k.admin)), Some(("Ctrl + Alt + T".into(), false)));
        assert_eq!(RunKey::parse("3,84"), None);
    }

    #[test]
    fn hdr_game_round_trip() {
        let old = HdrGame::parse(r"a.exe|1|C:\a b\a.exe").unwrap();
        assert_eq!((old.mode, old.path.as_str(), old.prisma), (1, r"C:\a b\a.exe", None));
        assert_eq!(HdrGame::parse(&old.line()).unwrap().line(), old.line());
        let h = crate::sys::inject::Hdr { on: true, peak: 1000.0, paper: 203.5, gamma: 2.2, sat: 1.1, boost: 0.5, black: 0.25, ui: 150.0, contrast: 0.2, ..Default::default() };
        let scan = crate::sys::inject::Scan { frames: 600, peak: 980.5, p999: 700.0, p99: 400.0, med: 20.25, black: 0.01, ui: 250.0, white: 0.03, mode: 1 };
        let g = HdrGame { prisma: Some(h), mode: 5, native: 2, tune: [10.0, 0.0, 0.0, 0.0, -0.5, 0.0, 0.0, -0.1], scan: Some(scan), ac_off: true, mods: r"K:\Jogos\ERR\dll\offline".into(), ..old.clone() };
        let back = HdrGame::parse(&g.line()).unwrap();
        assert_eq!((back.prisma, back.native, back.tune, back.scan, back.ac_off, back.mods.as_str()), (Some(h), 2, g.tune, Some(scan), true, g.mods.as_str()));
        assert!(!old.ac_off);
        // Automático com medida, sem os ajustes do Manual: os números marcados não viram ajustes.
        let auto = HdrGame { prisma: None, ..g };
        assert_eq!(HdrGame::parse(&auto.line()).unwrap().prisma, None);
        assert_eq!(HdrGame::parse(&old.line()).unwrap().native, 0);
        // Linha de antes do brilho da interface e do contraste: ficam desligado e neutro.
        assert_eq!(HdrGame::parse(r"a.exe|5|C:\a.exe|1000|203.5|2.2|1.1|0.5|0.25").unwrap().prisma, Some(crate::sys::inject::Hdr { ui: 0.0, contrast: 0.0, ..h }));
        // Ajuste fino de antes do contraste (7 números): o contraste fica neutro.
        assert_eq!(HdrGame::parse(r"a.exe|0|C:\a.exe|tune=10,0,0,0,-0.5,0,0").unwrap().tune[7], 0.0);
        // Ajuste faltando: fica sem os ajustes, com a escolha mantida.
        assert_eq!(HdrGame::parse(r"a.exe|5|C:\a.exe|1000|200").map(|g| (g.mode, g.prisma)), Some((5, None)));
        assert!(HdrGame::parse("a.exe|5").is_none());
    }

    #[test]
    fn funcs_off_round_trip() {
        assert_eq!(parse_funcs(&funcs_line(&[2, 17, 25])), vec![2, 17, 25]);
        // Linha vazia ou ausente (quem atualiza): nenhuma desligada.
        assert!(parse_funcs("").is_empty());
        assert!(Config::default().funcs_off.is_empty());
        assert_eq!(parse_funcs("3, x,300,4"), vec![3, 4]);
    }

    #[test]
    fn toast_secs_round_trip() {
        for n in TOAST_SECS {
            assert_eq!(parse_toast_secs(&n.to_string()), n);
        }
        // Valor fora da lista ou sujeira: o padrão, 3 s, o mesmo de quem atualiza (linha ausente).
        assert_eq!(Config::default().toast_secs, 3);
        for v in ["0", "", "1", "8", "31", "x"] {
            assert_eq!(parse_toast_secs(v), 3, "{v:?}");
        }
    }

    #[test]
    fn idle_games() {
        let g = MeterGame { exe: "a.exe".into(), last: 100, ..Default::default() };
        assert!(!g.idle(0, 500));
        assert!(!g.idle(30, 129));
        assert!(g.idle(30, 130));
        assert!(!MeterGame::default().idle(7, 500));
    }

    #[test]
    fn pad_xbox_game_only_round_trip() {
        let mut c = Config::default();
        assert!(!c.pad_xbox_game_only);
        c.pad_xbox_game_only = true;
        let text = c.text();
        assert!(text.contains("pad_xbox_game_only=1\n"));
        let mut back = Config::default();
        back.parse_lines(&text);
        assert!(back.pad_xbox_game_only);
        let mut off = Config::default();
        off.pad_xbox_game_only = true;
        off.parse_lines("pad_xbox_game_only=0\n");
        assert!(!off.pad_xbox_game_only);
    }

    #[test]
    fn files_dest_round_trip() {
        let mut c = Config::default();
        assert!(c.files_dest.ends_with("Prisma"));
        assert!(c.files_notify);
        c.files_dest = r"D:\Recebidos\Prisma".into();
        c.files_notify = false;
        let text = c.text();
        assert!(text.contains("files_dest=D:\\Recebidos\\Prisma\n"));
        assert!(text.contains("files_notify=0\n"));
        let mut back = Config::default();
        back.parse_lines(&text);
        assert_eq!(back.files_dest, r"D:\Recebidos\Prisma");
        assert!(!back.files_notify);
        // Valor vazio ou com caractere de controle não sobrescreve o padrão.
        let mut guard = Config::default();
        let orig = guard.files_dest.clone();
        guard.parse_lines("files_dest=\nfiles_dest=C:\\bad\x07\n");
        assert_eq!(guard.files_dest, orig);
    }

    #[test]
    fn ai_keys_never_written_to_ini_text_and_legacy_lines_still_parse() {
        let mut c = Config::default();
        c.safe_key = "AIzaSyTestGemini".into();
        c.safe_ds_key = "sk-ds-test".into();
        c.safe_claude_key = "sk-ant-test".into();
        c.safe_gpt_key = "sk-gpt-test".into();
        let ini = c.text();
        for forbidden in ["safe_key=", "safe_ds_key=", "safe_claude_key=", "safe_gpt_key=", "AIzaSyTestGemini", "sk-ds-test", "sk-ant-test", "sk-gpt-test"] {
            assert!(!ini.contains(forbidden), "chave vazou em config.ini: {forbidden}");
        }
        let packed = pack_ai_keys(&[c.safe_key.clone(), c.safe_ds_key.clone(), c.safe_claude_key.clone(), c.safe_gpt_key.clone()]);
        let unpacked = unpack_ai_keys(&packed);
        assert_eq!(unpacked, ["AIzaSyTestGemini", "sk-ds-test", "sk-ant-test", "sk-gpt-test"]);
        if let Some(enc) = unsafe { dpapi_ai(&packed, true) } {
            assert_ne!(enc, packed);
            let dec = unsafe { dpapi_ai(&enc, false) }.expect("DPAPI unprotect");
            assert_eq!(unpack_ai_keys(&dec), unpacked);
        }
        let mut legacy = Config::default();
        legacy.parse_lines("safe_key=AIzaLegacy\nsafe_gpt_key=sk-legacy\n");
        assert_eq!(legacy.safe_key, "AIzaLegacy");
        assert_eq!(legacy.safe_gpt_key, "sk-legacy");
    }

    #[test]
    fn global_keys_trigger_change_detection() {
        let mut c = Config::default();
        init_baseline(&c, None);
        assert!(!changed_global(&c.text()));
        c.replay_on = !c.replay_on;
        c.meter_hdr = 2;
        assert!(changed_global(&c.text()));
        assert!(!changed_global(&c.text()));
    }

    #[test]
    fn text_preallocates_16kib_and_fnv1a_tracks_changes() {
        let c = Config::default();
        let txt = c.text();
        assert!(txt.capacity() >= 16 * 1024);
        assert_eq!(ini_sig(&txt), ini_sig(&txt));
        let mut alt = txt.clone();
        alt.push('x');
        assert_ne!(ini_sig(&txt), ini_sig(&alt));
    }

    #[test]
    fn save_ini_if_changed_skips_redundant_writes_and_recovers_if_deleted() {
        let dir = std::env::temp_dir().join(format!("prisma-cfg-sig-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("config.ini");
        let slot: std::sync::Mutex<Option<(usize, u64)>> = std::sync::Mutex::new(None);

        let a = "lang=0\ntoast_secs=3\n";
        let b = "lang=1\ntoast_secs=3\n";
        // Primeira gravação escreve e registra assinatura.
        assert!(save_ini_if_changed(&path, a, &slot).unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), a);
        // Conteúdo idêntico com arquivo presente pula a escrita em disco.
        assert!(!save_ini_if_changed(&path, a, &slot).unwrap());
        // Mudança no conteúdo força nova gravação.
        assert!(save_ini_if_changed(&path, b, &slot).unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), b);
        assert!(!save_ini_if_changed(&path, b, &slot).unwrap());
        // Se o arquivo for removido externamente, regrava mesmo com a assinatura igual.
        std::fs::remove_file(&path).unwrap();
        assert!(save_ini_if_changed(&path, b, &slot).unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), b);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn surround_config_roundtrip_and_clamping() {
        let mut c = Config::default();
        assert!(!c.surround_auto);
        assert!(c.surround_out.is_empty());
        assert!(c.surround_eq);
        assert_eq!(c.surround_rear_db, -3);

        c.surround_auto = true;
        c.surround_out = "{0.0.0.00000000}.{aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee}".into();
        c.surround_eq = false;
        c.surround_rear_db = -6;
        let ini = c.text();
        let mut parsed = Config::default();
        parsed.parse_lines(&ini);
        assert!(parsed.surround_auto);
        assert_eq!(parsed.surround_out, c.surround_out);
        assert!(!parsed.surround_eq);
        assert_eq!(parsed.surround_rear_db, -6);

        let mut clamped = Config::default();
        clamped.parse_lines("surround_rear_db=-20\n");
        assert_eq!(clamped.surround_rear_db, -6);
        let mut clamped_hi = Config::default();
        clamped_hi.parse_lines("surround_rear_db=9\n");
        assert_eq!(clamped_hi.surround_rear_db, 0);
    }
}

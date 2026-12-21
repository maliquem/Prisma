//! Opções do compartilhamento, escolhidas na página Compartilhar tela.
//!
//! - As do host ficam em `opcoes.txt` na pasta do compartilhamento, que o serviço também lê.
//! - As de quem assiste ficam em `cliente.txt` na pasta deste usuário.
//!
//! As variáveis de ambiente de teste (`PRISMA_CODEC`, `PRISMA_MBPS` e as outras) ainda valem por cima.

use super::*;
use crate::config::{MOD_ALT, MOD_CTRL, MOD_SHIFT};

/// Um atalho: modificadores (`MOD_*` do config) e a tecla virtual.
pub type Keys = (u32, u32);

const VK_END: u32 = 0x23;
const VK_SCROLL: u32 = 0x91;

/// As três posições das telas; cada uma com `eu`, um id em hexadecimal ou nada. Sem `eu`,
/// este PC fica no meio (ou na primeira livre).
fn screens_parse(v: &str) -> [String; 3] {
    let mut out: [String; 3] = Default::default();
    for (k, item) in v.split(',').take(3).enumerate() {
        let t = item.trim().to_ascii_lowercase();
        if (t == "eu" || (t.len() >= 6 && t.chars().all(|c| c.is_ascii_hexdigit()))) && !out.contains(&t) {
            out[k] = t;
        }
    }
    if !out.iter().any(|o| o == "eu") {
        if let Some(k) = [1, 0, 2].into_iter().find(|&k| out[k].is_empty()) {
            out[k] = "eu".into();
        }
    }
    out
}

pub fn keys_text(k: Keys) -> String {
    format!("{},{}", k.0, k.1)
}

fn keys_parse(v: &str, def: Keys) -> Keys {
    let mut it = v.split(',').map(|x| x.trim().parse::<u32>());
    match (it.next(), it.next()) {
        (Some(Ok(m)), Some(Ok(k))) if k != 0 => (m, k),
        _ => def,
    }
}

/// Os modificadores apertados agora, no formato dos atalhos.
pub fn mods_now(ctrl: bool, alt: bool, shift: bool) -> u32 {
    (ctrl as u32 * MOD_CTRL) | (alt as u32 * MOD_ALT) | (shift as u32 * MOD_SHIFT)
}

/// Codecs na ordem da lista da página.
pub const CODECS: [&str; 5] = ["auto", "av1", "hevc", "h264", "pyrowave"];

/// Maior limite de banda que o NVENC recebe; acima disso, só o PyroWave, que vai até [`MAX_MBPS`].
pub const NV_MAX_MBPS: u32 = 150;
/// Maior limite de banda aceito (o PyroWave em rede local rápida).
pub const MAX_MBPS: u32 = 700;

#[derive(Clone, PartialEq, Debug)]
pub struct Opts {
    /// HDR do host numa tela sem HDR: falso converte, verdadeiro desliga o HDR do Windows enquanto alguém assiste.
    pub hdr_off: bool,
    /// Quantas pessoas assistem juntas.
    pub guests: usize,
    /// Ponte dos controles: auto, vigem ou viiper.
    pub pads: String,
    /// Modo dos controles virtuais no host: `"sempre"` ou `"jogo"`.
    pub pad_mode: String,
    /// Permissões do convite que a página cria.
    pub invite: u8,
    /// Por quantos minutos o convite da página vale.
    pub invite_min: u32,
    /// Nome que os outros veem; vazio usa o nome do PC no Windows.
    pub name: String,
    /// Altura máxima do vídeo; 0 segue a tela de quem assiste.
    pub res: u32,
    /// Quadros por segundo; 0 é o menor entre os Hz dos dois lados.
    pub fps: u32,
    /// Banda em Mbit/s; 0 calcula pelo tamanho e pelos quadros.
    pub mbps: u32,
    /// auto, av1, hevc ou h264.
    pub codec: String,
    /// 0 menor atraso, 1 equilíbrio, 2 qualidade.
    pub priority: u8,
    /// HDR10 (10 bits) quando as duas telas estão em HDR.
    pub ten_bit: bool,
    /// 4:4:4 quando quem assiste pede.
    pub allow444: bool,
    /// 0 é o monitor principal; 1, 2... a ordem do Windows.
    pub monitor: u32,
    /// Janela compartilhada no lugar da tela (hwnd e processo dela); 0 é a tela inteira.
    pub window: (u64, u32),
    /// Programa cujo som vai sozinho (nome do exe); vazio manda o som do PC.
    pub sound_app: String,
    /// Tira do som o primeiro programa de chamada aberto (Discord, Teams, Zoom...).
    pub no_calls: bool,
    /// Um visitante por vez no mouse e no teclado.
    pub one_at_a_time: bool,
    /// Mexeu no mouse ou no teclado daqui: os visitantes param por 1 segundo.
    pub host_first: bool,
    /// Recusa conexões enquanto este PC assiste a outro.
    pub no_chain: bool,
    /// GPU e memória da placa NVIDIA travadas no clock mais alto enquanto alguém assiste (vale para todos).
    pub gpu_max: bool,
    /// Redes que quem assiste não pode usar, separadas por vírgula (veja `route`): `direto`, o
    /// nome da VPN ou `rele`. Vazio: todas.
    pub nets_off: String,
    /// Porta UDP fixa; 0 deixa o Windows escolher.
    pub port: u16,
    /// Pede ao roteador para abrir a porta (UPnP, NAT-PMP, PCP).
    pub upnp: bool,
    /// Desconecta todo mundo.
    pub key_panic: Keys,
    /// Placa de vídeo que codifica (nome do Windows); vazio usa a do monitor transmitido.
    pub gpu: String,
    /// Saída de som capturada (id do Windows); vazio é a saída padrão.
    pub sound_out: String,
    /// Entrada que vai junto com o som: vazio nenhuma, [`MIC_DEFAULT`] a padrão, ou o id do Windows.
    pub sound_in: String,
    /// Prioridade ROI (delta QP no NVENC/AMF) ao redor do cursor, mira e faixas de HUD.
    pub roi_boost: bool,
    /// Áudio surround 5.1 / 7.1 em Opus multistream quando host e convidado têm saída multicanal.
    pub surround: bool,
    /// Isolamento Dual-Tier Co-op: isola convidados lentos/relay sem derrubar convidados LAN/fibra.
    pub dual_tier: bool,
    /// Permite reproduzir voz do convidado direto na saída padrão do host sem VB-CABLE (com exclusão de eco).
    pub direct_voice: bool,
}

/// `Opts::sound_in`: a entrada padrão do Windows.
pub const MIC_DEFAULT: &str = "padrao";

/// O arquivo próprio só tem as redes do aparelho (não é configuração própria na aba Host).
fn nets_only(t: &str) -> bool {
    t.lines().any(|l| l.starts_with("redes_fora=")) && t.lines().all(|l| l.trim().is_empty() || l.starts_with("redes_fora="))
}

/// As opções do host que cada aparelho que assiste pode ter diferentes (imagem, som, o mouse e o
/// teclado e as redes que pode usar). Nome, pessoas, porta, controles e atalhos valem para todos.
pub const PER_CLIENT: [&str; 17] = [
    "hdr_desligar",
    "resolucao",
    "quadros",
    "banda",
    "codec",
    "prioridade",
    "dez_bits",
    "permitir_444",
    "monitor",
    "som_programa",
    "sem_chamadas",
    "um_por_vez",
    "host_primeiro",
    "gpu",
    "som_saida",
    "som_entrada",
    "redes_fora",
];

impl Default for Opts {
    fn default() -> Self {
        Opts {
            hdr_off: false,
            guests: 3,
            pads: "auto".into(),
            pad_mode: "sempre".into(),
            invite: SOUND,
            invite_min: 10,
            name: String::new(),
            res: 0,
            fps: 0,
            mbps: 0,
            codec: "auto".into(),
            priority: 1,
            ten_bit: true,
            allow444: true,
            monitor: 0,
            window: (0, 0),
            sound_app: String::new(),
            no_calls: true,
            one_at_a_time: true,
            host_first: true,
            no_chain: true,
            gpu_max: false,
            nets_off: String::new(),
            port: 0,
            upnp: true,
            key_panic: (MOD_CTRL | MOD_ALT | MOD_SHIFT, b'Q' as u32),
            gpu: String::new(),
            sound_out: String::new(),
            sound_in: String::new(),
            roi_boost: true,
            surround: true,
            dual_tier: true,
            direct_voice: true,
        }
    }
}

fn clean(v: &str, max: usize) -> String {
    v.chars().filter(|c| !c.is_control()).take(max).collect::<String>().trim().to_string()
}

impl Opts {
    pub fn path() -> std::path::PathBuf {
        dir().join("opcoes.txt")
    }

    pub fn parse(text: &str) -> Self {
        let mut o = Opts::default();
        let flag = |v: &str| v == "1";
        for line in text.lines() {
            let Some((k, v)) = line.trim().split_once('=') else { continue };
            match k.trim() {
                "hdr_desligar" => o.hdr_off = flag(v),
                "pessoas" => o.guests = v.parse().unwrap_or(3usize).clamp(1, 8),
                "controles" if matches!(v, "auto" | "vigem" | "viiper") => o.pads = v.into(),
                "controles_modo" if matches!(v, "sempre" | "jogo") => o.pad_mode = v.into(),
                "convite" => o.invite = parse_perms(v).unwrap_or(SOUND),
                "convite_minutos" => o.invite_min = v.parse::<u32>().unwrap_or(10).clamp(1, 60),
                "nome" => o.name = clean(v, 40),
                "resolucao" => o.res = v.parse().unwrap_or(0),
                "quadros" => o.fps = v.parse::<u32>().unwrap_or(0).min(480),
                "banda" => o.mbps = v.parse::<u32>().unwrap_or(0).min(MAX_MBPS),
                "codec" if CODECS.contains(&v) => o.codec = v.into(),
                "prioridade" => o.priority = v.parse::<u8>().unwrap_or(1).min(2),
                "dez_bits" => o.ten_bit = flag(v),
                "permitir_444" => o.allow444 = flag(v),
                "monitor" => o.monitor = v.parse().unwrap_or(0),
                "janela" => o.window = v.split_once(':').and_then(|(h, p)| Some((h.parse().ok()?, p.parse().ok()?))).unwrap_or((0, 0)),
                "som_programa" => o.sound_app = clean(v, 80),
                "sem_chamadas" => o.no_calls = flag(v),
                "um_por_vez" => o.one_at_a_time = flag(v),
                "host_primeiro" => o.host_first = flag(v),
                "sem_cadeia" => o.no_chain = flag(v),
                "gpu_maximo" => o.gpu_max = flag(v),
                "redes_fora" => o.nets_off = clean(v, 200),
                "porta" => o.port = v.parse().unwrap_or(0),
                "upnp" => o.upnp = flag(v),
                "atalho_emergencia" => o.key_panic = keys_parse(v, o.key_panic),
                "gpu" => o.gpu = clean(v, 128),
                "som_saida" => o.sound_out = clean(v, 200),
                "som_entrada" => o.sound_in = clean(v, 200),
                "roi_foco" => o.roi_boost = flag(v),
                "som_surround" => o.surround = flag(v),
                "co_op_duplo" => o.dual_tier = flag(v),
                "voz_direta" => o.direct_voice = flag(v),
                _ => {}
            }
        }
        o
    }

    #[cfg_attr(not(feature = "stream"), allow(dead_code))]
    pub fn text(&self) -> String {
        let b = |x: bool| x as u8;
        format!(
            "hdr_desligar={}\npessoas={}\ncontroles={}\ncontroles_modo={}\nconvite={}\nnome={}\nresolucao={}\nquadros={}\nbanda={}\ncodec={}\nprioridade={}\n\
dez_bits={}\npermitir_444={}\nmonitor={}\nsom_programa={}\nsem_chamadas={}\num_por_vez={}\nhost_primeiro={}\n\
sem_cadeia={}\nporta={}\njanela={}:{}\nupnp={}\natalho_emergencia={}\ngpu={}\nsom_saida={}\nsom_entrada={}\nconvite_minutos={}\ngpu_maximo={}\nredes_fora={}\nroi_foco={}\nsom_surround={}\nco_op_duplo={}\nvoz_direta={}\n",
            b(self.hdr_off),
            self.guests,
            self.pads,
            self.pad_mode,
            perms_key(self.invite),
            self.name,
            self.res,
            self.fps,
            self.mbps,
            self.codec,
            self.priority,
            b(self.ten_bit),
            b(self.allow444),
            self.monitor,
            self.sound_app,
            b(self.no_calls),
            b(self.one_at_a_time),
            b(self.host_first),
            b(self.no_chain),
            self.port,
            self.window.0,
            self.window.1,
            b(self.upnp),
            keys_text(self.key_panic),
            self.gpu,
            self.sound_out,
            self.sound_in,
            self.invite_min,
            b(self.gpu_max),
            self.nets_off,
            b(self.roi_boost),
            b(self.surround),
            b(self.dual_tier),
            b(self.direct_voice),
        )
    }

    pub fn load() -> Self {
        Self::parse(&std::fs::read_to_string(Self::path()).unwrap_or_default())
    }

    /// Onde fica a configuração própria de um aparelho que assiste (pelo id).
    pub fn client_path(id: &str) -> std::path::PathBuf {
        let id: String = id.chars().filter(|c| c.is_ascii_hexdigit()).take(64).collect();
        dir().join("opcoes-cliente").join(format!("{id}.txt"))
    }

    /// O aparelho tem configuração própria? Só as redes (da aba Rede) não contam.
    #[cfg_attr(not(feature = "stream"), allow(dead_code))]
    pub fn has_own(id: &str) -> bool {
        !id.is_empty() && std::fs::read_to_string(Self::client_path(id)).is_ok_and(|t| !nets_only(&t))
    }

    /// As opções que valem para um aparelho: as de todos, com as dele por cima (só as de
    /// [`PER_CLIENT`]). Sem id, ou sem configuração própria, ficam as de todos.
    pub fn load_for(id: &str) -> Self {
        let all = std::fs::read_to_string(Self::path()).unwrap_or_default();
        if id.is_empty() {
            return Self::parse(&all);
        }
        let own = std::fs::read_to_string(Self::client_path(id)).unwrap_or_default();
        Self::parse(&Self::merge(&all, &Self::old_reduced(&own)))
    }

    /// Arquivo de antes da 1.9.1, com todas as linhas (`codec=auto` também): congelava o aparelho,
    /// e trocar o codec ou os quadros em «Todos os aparelhos» não chegava nele. Ficam só as linhas
    /// que diferem do padrão; o resto volta a seguir as de todos. A próxima gravação pela página o
    /// reescreve no formato novo, que nunca tem `ritmo_constante` (o ritmo passou a quem assiste depois da 1.9.1).
    fn old_reduced(own: &str) -> String {
        let has = |k: &str| own.lines().any(|l| l.split_once('=').is_some_and(|(x, _)| x.trim() == k));
        // O arquivo antigo tem as 16 primeiras: `redes_fora` veio depois.
        if !(has("ritmo_constante") && PER_CLIENT[..16].iter().all(|k| has(k))) {
            return own.to_string();
        }
        let def = Opts::default().text();
        own.lines()
            .filter(|l| l.split_once('=').is_some_and(|(k, _)| PER_CLIENT.contains(&k.trim())) && !def.lines().any(|d| d == l.trim()))
            .map(|l| format!("{l}\n"))
            .collect()
    }

    /// O texto de todos e, depois, as linhas próprias que podem mudar (a última linha vence).
    fn merge(all: &str, own: &str) -> String {
        let mut text = all.to_string();
        text.push('\n');
        for line in own.lines() {
            if line.split_once('=').is_some_and(|(k, _)| PER_CLIENT.contains(&k.trim())) {
                text.push_str(line);
                text.push('\n');
            }
        }
        text
    }

    /// Grava a configuração própria de um aparelho: só as opções de [`PER_CLIENT`] que ficaram
    /// diferentes das de todos (`all`). As iguais continuam seguindo as de todos; gravar todas
    /// congelava o aparelho, e trocar o codec em «Todos os aparelhos» não chegava nele.
    #[cfg_attr(not(feature = "stream"), allow(dead_code))]
    pub fn save_for(&self, id: &str, all: &Opts) -> std::io::Result<()> {
        let p = Self::client_path(id);
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d)?;
        }
        crate::config::write_safe(&p, self.own_text(all))
    }

    /// As linhas de [`PER_CLIENT`] em que `self` difere de `all`.
    fn own_text(&self, all: &Opts) -> String {
        let base = all.text();
        self.text()
            .lines()
            .filter(|l| l.split_once('=').is_some_and(|(k, _)| PER_CLIENT.contains(&k.trim())) && !base.lines().any(|b| b == *l))
            .map(|l| format!("{l}\n"))
            .collect()
    }

    fn client_paths_in(dir: &std::path::Path, ids: &[String]) -> Vec<std::path::PathBuf> {
        let mut out = Vec::new();
        let sub = dir.join("opcoes-cliente");
        for id in ids {
            let clean: String = id.chars().filter(|c| c.is_ascii_hexdigit()).take(64).collect();
            if !clean.is_empty() {
                let p = sub.join(format!("{clean}.txt"));
                if !out.contains(&p) {
                    out.push(p);
                }
            }
        }
        if let Ok(rd) = std::fs::read_dir(&sub) {
            for e in rd.flatten() {
                let p = e.path();
                if p.extension().is_some_and(|ext| ext == "txt") && !out.contains(&p) {
                    out.push(p);
                }
            }
        }
        out
    }

    /// Indica se o microfone do host está ligado: `(no global, em algum aparelho com config própria)`.
    #[cfg_attr(not(feature = "stream"), allow(dead_code))]
    pub fn host_mic_active_in(dir: &std::path::Path, all: &Opts, ids: &[String]) -> (bool, bool) {
        let global = !all.sound_in.is_empty();
        let def = Opts::default().text();
        let mut own = false;
        for p in Self::client_paths_in(dir, ids) {
            let Ok(text) = std::fs::read_to_string(&p) else { continue };
            let reduced = Self::old_reduced(&text);
            if !Self::parse(&Self::merge(&def, &reduced)).sound_in.is_empty() {
                own = true;
                break;
            }
        }
        (global, own)
    }

    #[cfg_attr(not(feature = "stream"), allow(dead_code))]
    pub fn host_mic_active(&self, ids: &[String]) -> (bool, bool) {
        Self::host_mic_active_in(&dir(), self, ids)
    }

    /// Zera `sound_in` nas opções globais e em todas as configurações próprias salvas.
    #[cfg_attr(not(feature = "stream"), allow(dead_code))]
    pub fn clear_host_mic_in(dir: &std::path::Path, all: &mut Opts, ids: &[String]) -> std::io::Result<()> {
        let mut next = all.clone();
        if !next.sound_in.is_empty() {
            next.sound_in.clear();
            std::fs::create_dir_all(dir)?;
            crate::config::write_safe(&dir.join("opcoes.txt"), next.text())?;
        }
        for p in Self::client_paths_in(dir, ids) {
            let Ok(text) = std::fs::read_to_string(&p) else { continue };
            let mut merged = Self::parse(&Self::merge(&next.text(), &Self::old_reduced(&text)));
            if !merged.sound_in.is_empty() {
                merged.sound_in.clear();
                crate::config::write_safe(&p, merged.own_text(&next))?;
            }
        }
        *all = next;
        Ok(())
    }

    #[cfg_attr(not(feature = "stream"), allow(dead_code))]
    pub fn clear_host_mic(&mut self, ids: &[String]) -> std::io::Result<()> {
        Self::clear_host_mic_in(&dir(), self, ids)
    }

    /// Lista de executáveis de jogos conhecidos sincronizada com os processos separados do host.
    pub fn save_games_in(dir: &std::path::Path, games: &[String]) {
        let mut clean: Vec<&str> = games.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
        clean.sort_by_key(|s| s.to_ascii_lowercase());
        clean.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
        let text: String = clean.into_iter().map(|s| format!("{s}\n")).collect();
        let path = dir.join("jogos.txt");
        if std::fs::read_to_string(&path).ok().as_deref() == Some(text.as_str()) {
            return;
        }
        let _ = std::fs::create_dir_all(dir);
        let _ = crate::config::write_safe(&path, text);
    }

    #[cfg_attr(not(feature = "stream"), allow(dead_code))]
    pub fn save_games(games: &[String]) {
        Self::save_games_in(&dir(), games);
    }

    #[cfg_attr(not(feature = "stream"), allow(dead_code))]
    pub fn load_games_in(dir: &std::path::Path) -> Vec<String> {
        std::fs::read_to_string(dir.join("jogos.txt")).unwrap_or_default().lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect()
    }

    #[cfg_attr(not(feature = "stream"), allow(dead_code))]
    pub fn load_games() -> Vec<String> {
        Self::load_games_in(&dir())
    }

    /// Tira a configuração própria: o aparelho volta a seguir a de todos, menos nas redes, que são
    /// da aba Rede.
    #[cfg_attr(not(feature = "stream"), allow(dead_code))]
    pub fn drop_own(id: &str) -> std::io::Result<()> {
        let p = Self::client_path(id);
        let nets: String = std::fs::read_to_string(&p).unwrap_or_default().lines().filter(|l| l.starts_with("redes_fora=")).map(|l| format!("{l}\n")).collect();
        if !nets.is_empty() {
            return crate::config::write_safe(&p, nets);
        }
        match std::fs::remove_file(p) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// Mudou algo que o vídeo já aberto usa: a transmissão recomeça para valer. O resto (ritmo,
    /// som, mouse e teclado, pessoas) muda sem recomeçar.
    pub fn video_differs(&self, o: &Opts) -> bool {
        (self.res, self.fps, self.mbps, &self.codec, self.priority, self.ten_bit, self.allow444, self.monitor, &self.gpu, self.window)
            != (o.res, o.fps, o.mbps, &o.codec, o.priority, o.ten_bit, o.allow444, o.monitor, &o.gpu, o.window)
    }

    #[cfg_attr(not(feature = "stream"), allow(dead_code))]
    pub fn save(&self) -> std::io::Result<()> {
        let p = Self::path();
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d)?;
        }
        crate::config::write_safe(&p, self.text())
    }
}

/// Modos imersivos, na ordem do menu: desligado, só o mouse, só o teclado, os dois, tudo (bit 4:
/// todas as teclas vão ao host).
pub const IMMERSIVE: [u8; 5] = [0, 1, 2, 3, 7];

/// Opções de quem assiste, em `cliente.txt`.
#[derive(Clone, PartialEq, Debug)]
pub struct ClientOpts {
    /// Abre em tela cheia sem borda.
    pub fullscreen: bool,
    /// Espera a atualização da tela para mostrar (sem rasgos, um pouco mais de atraso).
    pub vsync: bool,
    /// Tela com G-SYNC ou FreeSync: cada quadro aparece assim que chega, sem esperar a atualização,
    /// mas nunca mais rápido que os Hz da tela (dentro da faixa VRR, sem rasgo). Vale mais que o VSync.
    pub vrr: bool,
    /// Super-resolução da placa (RTX VSR da NVIDIA, a da Intel) ao aumentar o vídeo para a janela.
    pub upscale: bool,
    /// Bit 1 prende o mouse na janela em tela cheia; bit 2 manda Alt+Tab e a tecla Windows ao host.
    pub immersive: u8,
    /// 0 desligado, 1 simples, 2 detalhado.
    pub meter: u8,
    /// Avisa quando a conexão piora.
    pub warn: bool,
    /// Não toca o som do host.
    pub mute: bool,
    /// Manda o microfone daqui ao host, se ele der a permissão.
    pub mic: bool,
    /// Pede 4:4:4 (texto nítido), se a placa daqui decodifica.
    pub ask444: bool,
    /// Pede 10 bits com a tela SDR (degradês sem faixas); o host decide se faz.
    pub ask10: bool,
    /// O controle continua valendo com a janela em segundo plano.
    pub pad_background: bool,
    /// O teclado vira controle (WASD, setas, J, K, U, I...).
    pub pad_keys: bool,
    /// Quadros por segundo pedidos ao host; 0 é o automático (os Hz desta tela).
    pub fps: u32,
    /// Pede ao host o ritmo constante: com a tela parada, ele repete o último quadro.
    pub constant: bool,
    /// Mostra o cursor do host com o cursor daqui, que anda sem esperar a rede (veja `pointer.rs`).
    pub local_cursor: bool,
    /// Mouse relativo quando o jogo do host esconde e prende o cursor (jogos de tiro e de câmera).
    pub relative_mouse: bool,
    /// Placa de vídeo que decodifica e mostra (nome do Windows); vazio usa a do Windows.
    pub gpu: String,
    /// Mouse e teclado entre PCs: quem fica na esquerda, no meio e na direita. `eu` é este PC;
    /// os outros, pelo id; vazio é posição livre.
    pub screens: [String; 3],
    pub key_menu: Keys,
    pub key_full: Keys,
    pub key_cad: Keys,
    pub key_disc: Keys,
    pub key_imm: Keys,
    pub key_meter: Keys,
    pub key_sound: Keys,
    /// Trava o mouse na tela em que ele está (Mouse e teclado).
    pub key_lock: Keys,
    /// Nitidez adaptativa por contraste (CAS D3D11 universal, 0..=100; 0 desligado).
    pub sharpen: u8,
    /// Aceita áudio surround 5.1 / 7.1 em Opus multistream quando o dispositivo de saída suporta.
    pub surround: bool,
    /// Topologia 2D livre para KVM (`eu|1:0,pcA|cima,pcB|direita`); vazio usa `screens` 1D.
    pub screens_2d: String,
    /// Reconexão rápida de sessão (<300 ms) em quedas curtas de Wi-Fi sem fechar a janela.
    pub fast_reconnect: bool,
    /// Filtro leve anti-ruído e anti-clique de teclado no microfone do convidado.
    pub mic_denoise: bool,
}

/// Quadros por segundo que dá para pedir pelo menu e pela aba Cliente (0: automático).
pub const CLIENT_FPS: [u32; 6] = [0, 30, 60, 90, 120, 144];

impl Default for ClientOpts {
    fn default() -> Self {
        ClientOpts {
            fullscreen: true,
            vsync: false,
            vrr: false,
            upscale: false,
            immersive: 3,
            meter: 0,
            warn: true,
            mute: false,
            mic: false,
            ask444: false,
            ask10: false,
            pad_background: false,
            pad_keys: false,
            key_menu: (MOD_CTRL | MOD_ALT | MOD_SHIFT, b'P' as u32),
            key_full: (MOD_CTRL | MOD_ALT | MOD_SHIFT, b'F' as u32),
            fps: 0,
            constant: false,
            local_cursor: false,
            relative_mouse: false,
            key_cad: (MOD_CTRL | MOD_ALT, VK_END),
            key_disc: (MOD_CTRL | MOD_ALT | MOD_SHIFT, b'D' as u32),
            key_imm: (MOD_CTRL | MOD_ALT | MOD_SHIFT, b'I' as u32),
            key_meter: (MOD_CTRL | MOD_ALT | MOD_SHIFT, b'M' as u32),
            key_sound: (MOD_CTRL | MOD_ALT | MOD_SHIFT, b'S' as u32),
            gpu: String::new(),
            screens: [String::new(), "eu".into(), String::new()],
            key_lock: (0, VK_SCROLL),
            sharpen: 0,
            surround: true,
            screens_2d: String::new(),
            fast_reconnect: true,
            mic_denoise: true,
        }
    }
}

impl ClientOpts {
    pub fn path() -> std::path::PathBuf {
        user_dir().join("cliente.txt")
    }

    pub fn parse(text: &str) -> Self {
        let mut o = ClientOpts::default();
        let flag = |v: &str| v == "1";
        for line in text.lines() {
            let Some((k, v)) = line.trim().split_once('=') else { continue };
            match k {
                "tela_cheia" => o.fullscreen = flag(v),
                "vsync" => o.vsync = flag(v),
                "vrr" => o.vrr = flag(v),
                "super_resolucao" => o.upscale = flag(v),
                "imersivo" => o.immersive = v.parse::<u8>().ok().filter(|m| IMMERSIVE.contains(m)).unwrap_or(3),
                "medidor" => o.meter = v.parse::<u8>().unwrap_or(0).min(2),
                "aviso" => o.warn = flag(v),
                "mudo" => o.mute = flag(v),
                "microfone" => o.mic = flag(v),
                "pedir_444" => o.ask444 = flag(v),
                "pedir_10_bits" => o.ask10 = flag(v),
                "controle_fundo" => o.pad_background = flag(v),
                "teclado_controle" => o.pad_keys = flag(v),
                "atalho_menu" => o.key_menu = keys_parse(v, o.key_menu),
                "atalho_tela_cheia" => o.key_full = keys_parse(v, o.key_full),
                "atalho_ctrl_alt_del" => o.key_cad = keys_parse(v, o.key_cad),
                "atalho_desconectar" => o.key_disc = keys_parse(v, o.key_disc),
                "atalho_imersivo" => o.key_imm = keys_parse(v, o.key_imm),
                "atalho_medidor" => o.key_meter = keys_parse(v, o.key_meter),
                "atalho_som" => o.key_sound = keys_parse(v, o.key_sound),
                "quadros" => o.fps = v.parse::<u32>().ok().filter(|f| CLIENT_FPS.contains(f)).unwrap_or(0),
                "ritmo_constante" => o.constant = flag(v),
                "cursor_local" => o.local_cursor = flag(v),
                "mouse_relativo" => o.relative_mouse = flag(v),
                "gpu" => o.gpu = clean(v, 128),
                "telas" => o.screens = screens_parse(v),
                "atalho_travar_mouse" => o.key_lock = keys_parse(v, o.key_lock),
                "nitidez" => o.sharpen = v.parse::<u8>().unwrap_or(35).min(100),
                "som_surround" => o.surround = flag(v),
                "telas_2d" => o.screens_2d = clean(v, 256),
                "reconexao_rapida" => o.fast_reconnect = flag(v),
                "filtro_mic" => o.mic_denoise = flag(v),
                _ => {}
            }
        }
        o
    }

    #[cfg_attr(not(feature = "stream"), allow(dead_code))]
    pub fn text(&self) -> String {
        let b = |x: bool| x as u8;
        format!(
            "tela_cheia={}\nvsync={}\nimersivo={}\nmedidor={}\naviso={}\nmudo={}\nmicrofone={}\npedir_444={}\ncontrole_fundo={}\nteclado_controle={}\n\
quadros={}\natalho_menu={}\natalho_tela_cheia={}\natalho_ctrl_alt_del={}\natalho_desconectar={}\natalho_imersivo={}\natalho_medidor={}\natalho_som={}\ngpu={}\ntelas={}\natalho_travar_mouse={}\nvrr={}\nsuper_resolucao={}\nritmo_constante={}\npedir_10_bits={}\ncursor_local={}\nmouse_relativo={}\nnitidez={}\nsom_surround={}\ntelas_2d={}\nreconexao_rapida={}\nfiltro_mic={}\n",
            b(self.fullscreen),
            b(self.vsync),
            self.immersive,
            self.meter,
            b(self.warn),
            b(self.mute),
            b(self.mic),
            b(self.ask444),
            b(self.pad_background),
            b(self.pad_keys),
            self.fps,
            keys_text(self.key_menu),
            keys_text(self.key_full),
            keys_text(self.key_cad),
            keys_text(self.key_disc),
            keys_text(self.key_imm),
            keys_text(self.key_meter),
            keys_text(self.key_sound),
            self.gpu,
            self.screens.join(","),
            keys_text(self.key_lock),
            b(self.vrr),
            b(self.upscale),
            b(self.constant),
            b(self.ask10),
            b(self.local_cursor),
            b(self.relative_mouse),
            self.sharpen,
            b(self.surround),
            self.screens_2d,
            b(self.fast_reconnect),
            b(self.mic_denoise),
        )
    }

    pub fn load() -> Self {
        Self::parse(&std::fs::read_to_string(Self::path()).unwrap_or_default())
    }

    #[cfg_attr(not(feature = "stream"), allow(dead_code))]
    pub fn save(&self) -> std::io::Result<()> {
        let p = Self::path();
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d)?;
        }
        crate::config::write_safe(&p, self.text())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opts_round_trip() {
        let o = Opts {
            hdr_off: true,
            guests: 2,
            pads: "vigem".into(),
            pad_mode: "jogo".into(),
            invite: SOUND | COPY,
            invite_min: 60,
            name: "Sala".into(),
            res: 1080,
            fps: 60,
            mbps: 40,
            codec: "hevc".into(),
            priority: 0,
            ten_bit: false,
            allow444: false,
            monitor: 2,
            window: (0x2a0b4, 1234),
            sound_app: "game.exe".into(),
            no_calls: false,
            one_at_a_time: false,
            host_first: false,
            no_chain: false,
            gpu_max: true,
            nets_off: "ZeroTier,rele".into(),
            port: 47610,
            upnp: false,
            key_panic: (MOD_CTRL, b'K' as u32),
            gpu: "NVIDIA GeForce RTX 4060 Laptop GPU".into(),
            sound_out: "{0.0.0.00000000}.{aa-bb}".into(),
            sound_in: MIC_DEFAULT.into(),
            roi_boost: false,
            surround: false,
            dual_tier: false,
            direct_voice: false,
        };
        assert_eq!(Opts::parse(&o.text()), o);
        assert_eq!(Opts::default().pad_mode, "sempre");
        assert!(Opts::default().sound_in.is_empty());
        assert_eq!(Opts::parse("pessoas=99\ncontroles=outro\ncontroles_modo=outro\ncodec=mp3\nnome=a\tb"), Opts { guests: 8, name: "ab".into(), ..Opts::default() });
        // Com o PyroWave, o limite passa do teto do NVENC até o MAX_MBPS.
        assert_eq!(Opts::parse("codec=pyrowave\nbanda=500").mbps, 500);
        assert_eq!(Opts::parse("banda=9000").mbps, MAX_MBPS);
        // Janela quebrada volta para a tela inteira.
        assert_eq!(Opts::parse("janela=12").window, (0, 0));
        assert_eq!(Opts::parse("janela=x:5").window, (0, 0));
        // Arquivo da 0.11.0: o resto fica no padrão.
        assert_eq!(Opts::parse("hdr_desligar=1\npessoas=2\ncontroles=auto\nconvite=total\n"), Opts { hdr_off: true, guests: 2, invite: TOTAL, ..Opts::default() });
        let c = ClientOpts { fullscreen: false, vsync: true, vrr: true, upscale: true, immersive: 1, meter: 2, warn: false, mute: true, mic: true, ask444: true, ask10: true, pad_background: true, pad_keys: true, fps: 60, constant: true, local_cursor: true, relative_mouse: true, gpu: "AMD Radeon(TM) Graphics".into(), key_menu: (MOD_ALT, 0x70), key_sound: (MOD_CTRL, b'M' as u32), ..ClientOpts::default() };
        assert_eq!(ClientOpts::parse(&c.text()), c);
        let c = ClientOpts { screens: ["eu".into(), "".into(), "31ded57656ab".into()], key_lock: (MOD_CTRL, b'L' as u32), ..ClientOpts::default() };
        assert_eq!(ClientOpts::parse(&c.text()), c);
        // Lixo e repetidos saem, e este PC sempre tem lugar.
        assert_eq!(ClientOpts::parse("telas=abcdef12,abcdef12,x;y").screens, ["abcdef12".to_string(), "eu".into(), "".into()]);
        // O Tudo (7) vale; um número fora dos modos volta para mouse e teclado.
        assert_eq!(ClientOpts::parse("imersivo=7").immersive, 7);
        assert_eq!(ClientOpts::parse("imersivo=5").immersive, 3);
        assert_eq!(ClientOpts::parse("atalho_menu=2,0\nmedidor=9\nquadros=75"), ClientOpts { meter: 2, ..ClientOpts::default() });
    }

    #[test]
    fn own_settings_per_client() {
        let all = Opts { codec: "av1".into(), guests: 2, name: "Sala".into(), ..Opts::default() };
        let own = Opts { codec: "pyrowave".into(), guests: 4, name: "Outro".into(), pad_mode: "jogo".into(), sound_out: "x".into(), ..Opts::default() };
        // Só as opções por aparelho passam por cima; nome, pessoas e modo de controle ficam os de todos.
        let own_text: String = own.text().lines().filter(|l| l.split_once('=').is_some_and(|(k, _)| PER_CLIENT.contains(&k))).map(|l| format!("{l}\n")).collect();
        let got = Opts::parse(&Opts::merge(&all.text(), &own_text));
        assert_eq!(got.codec, "pyrowave");
        assert_eq!(got.sound_out, "x");
        assert_eq!((got.guests, got.name.as_str(), got.pad_mode.as_str()), (2, "Sala", "sempre"));
        // Linhas de fora da lista são ignoradas.
        assert_eq!(Opts::parse(&Opts::merge(&all.text(), "pessoas=1\nnome=X\ncontroles_modo=jogo\n")), all);
    }

    #[test]
    fn own_settings_keep_only_what_differs() {
        let all = Opts { fps: 0, codec: "hevc".into(), ..Opts::default() };
        let mine = Opts { codec: "av1".into(), ..all.clone() };
        // Só o codec é do aparelho: o resto segue as de todos.
        assert_eq!(mine.own_text(&all), "codec=av1\n");
        // Mudar os quadros em todos chega no aparelho, que mantém o codec dele.
        let later = Opts { fps: 60, ..all.clone() };
        let got = Opts::parse(&Opts::merge(&later.text(), &mine.own_text(&all)));
        assert_eq!(got.fps, 60);
        assert_eq!(got.codec, "av1");
        // Sem nada diferente, a configuração própria fica vazia.
        assert_eq!(all.own_text(&all), "");
        // As redes são por aparelho: o aparelho sem o relé não muda as de todos.
        let no_relay = Opts { nets_off: "rele".into(), ..all.clone() };
        assert_eq!(no_relay.own_text(&all), "redes_fora=rele\n");
        assert_eq!(Opts::parse(&Opts::merge(&all.text(), &no_relay.own_text(&all))).nets_off, "rele");
        assert!(nets_only("redes_fora=rele\n") && !nets_only("") && !nets_only("redes_fora=rele\ncodec=av1\n"));
    }

    #[test]
    fn old_full_own_file_follows_all_again() {
        // O arquivo do JAEL-NOTEBOOK, gravado pela 1.9.0 com todas as linhas.
        let old = "hdr_desligar=0\nresolucao=0\nquadros=60\nbanda=0\ncodec=auto\nprioridade=2\ndez_bits=1\npermitir_444=1\nmonitor=0\nritmo_constante=0\n\
som_programa=\nsem_chamadas=1\num_por_vez=1\nhost_primeiro=1\ngpu=NVIDIA GeForce RTX 4070 SUPER\nsom_saida=\nsom_entrada=padrao\n";
        assert_eq!(Opts::old_reduced(old), "quadros=60\nprioridade=2\ngpu=NVIDIA GeForce RTX 4070 SUPER\nsom_entrada=padrao\n");
        // O codec de todos (hevc) volta a valer; o que o aparelho mudou fica.
        let all = Opts { codec: "hevc".into(), priority: 0, ..Opts::default() };
        let got = Opts::parse(&Opts::merge(&all.text(), &Opts::old_reduced(old)));
        assert_eq!((got.codec.as_str(), got.fps, got.priority), ("hevc", 60, 2));
        // O arquivo novo, só com o que difere, fica como está (mesmo com `codec=auto`).
        assert_eq!(Opts::old_reduced("codec=auto\nquadros=60\n"), "codec=auto\nquadros=60\n");
    }

    #[test]
    fn what_restarts_the_video() {
        let o = Opts::default();
        // Ritmo, som, mouse e teclado mudam sem recomeçar.
        assert!(!o.video_differs(&Opts { no_calls: false, sound_app: "game.exe".into(), one_at_a_time: false, host_first: false, guests: 2, pad_mode: "jogo".into(), ..Opts::default() }));
        for v in [Opts { fps: 30, ..Opts::default() }, Opts { mbps: 80, ..Opts::default() }, Opts { priority: 2, ..Opts::default() }, Opts { gpu: "Outra".into(), ..Opts::default() }, Opts { monitor: 1, ..Opts::default() }, Opts { window: (7, 8), ..Opts::default() }] {
            assert!(o.video_differs(&v), "{v:?}");
        }
    }

    #[test]
    fn host_mic_defaults_overrides_and_clear() {
        assert!(Opts::default().sound_in.is_empty());
        // Override por aparelho: padrao -> "" e "" -> padrao.
        let global_on = Opts { sound_in: MIC_DEFAULT.into(), ..Opts::default() };
        let own_off = Opts { sound_in: String::new(), ..global_on.clone() };
        let own_off_txt = own_off.own_text(&global_on);
        assert_eq!(own_off_txt, "som_entrada=\n");
        assert_eq!(Opts::parse(&Opts::merge(&global_on.text(), &own_off_txt)).sound_in, "");

        let global_off = Opts::default();
        let own_on = Opts { sound_in: MIC_DEFAULT.into(), ..global_off.clone() };
        let own_on_txt = own_on.own_text(&global_off);
        assert_eq!(own_on_txt, "som_entrada=padrao\n");
        assert_eq!(Opts::parse(&Opts::merge(&global_off.text(), &own_on_txt)).sound_in, MIC_DEFAULT);

        // Limpeza completa em pasta temporária (global + aparelho com configuração própria).
        let dir = std::env::temp_dir().join(format!("prisma-mic-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let sub = dir.join("opcoes-cliente");
        std::fs::create_dir_all(&sub).unwrap();
        let mut all = Opts { sound_in: MIC_DEFAULT.into(), ..Opts::default() };
        crate::config::write_safe(&dir.join("opcoes.txt"), all.text()).unwrap();
        let dev_a = "aabbccddeeff";
        let dev_b = "112233445566";
        crate::config::write_safe(&sub.join(format!("{dev_a}.txt")), "som_entrada=padrao\ncodec=av1\n").unwrap();
        crate::config::write_safe(&sub.join(format!("{dev_b}.txt")), "som_entrada=\n").unwrap();
        let ids = vec![dev_a.to_string(), dev_b.to_string()];
        assert_eq!(Opts::host_mic_active_in(&dir, &all, &ids), (true, true));
        assert_eq!(Opts::host_mic_active_in(&dir, &Opts::default(), &ids), (false, true));

        Opts::clear_host_mic_in(&dir, &mut all, &ids).unwrap();
        assert_eq!(all.sound_in, "");
        assert_eq!(Opts::host_mic_active_in(&dir, &all, &ids), (false, false));
        let disk_all = Opts::parse(&std::fs::read_to_string(dir.join("opcoes.txt")).unwrap());
        assert_eq!(disk_all.sound_in, "");
        let a_merged = Opts::parse(&Opts::merge(&disk_all.text(), &std::fs::read_to_string(sub.join(format!("{dev_a}.txt"))).unwrap()));
        assert_eq!(a_merged.sound_in, "");
        assert_eq!(a_merged.codec, "av1");

        // Falha ao gravar preserva `all` em memória (sem esconder aviso falso na UI).
        all.sound_in = MIC_DEFAULT.into();
        let op_path = dir.join("opcoes.txt");
        let mut ro = std::fs::metadata(&op_path).unwrap().permissions();
        ro.set_readonly(true);
        std::fs::set_permissions(&op_path, ro).unwrap();
        assert!(Opts::clear_host_mic_in(&dir, &mut all, &ids).is_err());
        assert_eq!(all.sound_in, MIC_DEFAULT);
        let mut rw = std::fs::metadata(&op_path).unwrap().permissions();
        rw.set_readonly(false);
        std::fs::set_permissions(&op_path, rw).unwrap();

        Opts::save_games_in(&dir, &["GameA.exe".into(), "gamea.exe".into(), " GameB.exe ".into()]);
        assert_eq!(Opts::load_games_in(&dir), vec!["GameA.exe", "GameB.exe"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    Hello {
        protocol: u32,
        app_version: String,
    },
    GameStarted {
        pid: u32,
        exe: String,
        name: String,
    },
    GameStopped {
        pid: u32,
    },
    OpenPage {
        page: Page,
    },
    /// `minutes` só com `share_invite.minutes`; `perms` e `temporary` com `share_invite.perms`.
    ShareInvite {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        minutes: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        perms: Option<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        temporary: Option<bool>,
    },
    SaveReplay,
    CaptureDirs,
    /// Mostra ou esconde o medidor (`meter.view`).
    MeterView {
        view: MeterView,
    },
    /// Planos de energia do Windows e a escolha do Prisma (`power.plan`).
    PowerPlans,
    /// Plano fixo; vazio volta à troca automática (`power.plan`).
    SetPowerPlan {
        id: String,
    },
    /// Alterna a janela do processo entre sem bordas e normal (`fullscreen`). `pid` 0: a janela em
    /// primeiro plano, como o atalho.
    Fullscreen {
        pid: u32,
    },
    /// Volume do processo (`sound.volume`).
    Volume {
        pid: u32,
        change: VolumeChange,
    },
    /// HDR do Windows na tela principal; `None` alterna (`hdr`).
    Hdr {
        #[serde(default)]
        on: Option<bool>,
    },
    /// Opções do driver que o Prisma conhece (`nvidia`).
    NvidiaCatalog,
    /// Valores no perfil do jogo; `exe` vazio é o perfil global (`nvidia`).
    NvidiaGet {
        exe: String,
    },
    /// `value` `None` volta ao padrão do driver (`nvidia`).
    NvidiaSet {
        exe: String,
        id: u32,
        #[serde(default)]
        value: Option<u32>,
    },
    /// Foto da janela do processo, salva direto na pasta de capturas (`capture.window_shot`).
    WindowShot {
        pid: u32,
    },
    /// Liga ou para a gravação da janela do processo (`capture.record_window`).
    RecordWindow {
        pid: u32,
    },
    /// Liga ou para a gravação da tela inteira, a do monitor em foco (`capture.record_screen`).
    /// Responde `Toggled`.
    RecordScreen,
    /// Controles ligados agora (`controllers`).
    Controllers,
    /// Perfis do controle como teclado e mouse e qual está em uso (`controllers.mapping`).
    PadProfiles,
    /// Troca para o perfil `name` até o programa em foco mudar (`controllers.mapping`).
    SetPadProfile {
        name: String,
    },
    /// Para ou volta o mapeamento, como a combinação de parada no controle; `None` alterna
    /// (`controllers.mapping`).
    PadStop {
        #[serde(default)]
        on: Option<bool>,
    },
    /// Liga ou desliga o controle como teclado e mouse, como a caixa da aba Controles; `None`
    /// alterna (`controllers.mapping`).
    PadMap {
        #[serde(default)]
        on: Option<bool>,
    },
    /// Liga ou desliga a ponte do controle Xbox (Fase 8), como o botão Virar controle Xbox; `None`
    /// alterna (`controllers.bridge`). Sem a ponte instalada, `Failed` com `not_supported`: a
    /// instalação só acontece na tela, com o consentimento.
    PadBridge {
        #[serde(default)]
        on: Option<bool>,
    },
    /// Abre ou fecha o teclado do Prisma para controle; `None` alterna (`controllers.keyboard`).
    Keyboard {
        #[serde(default)]
        on: Option<bool>,
    },
    /// Alguém pede para entrar no compartilhamento de tela (`share.ask`): o Prisma pergunta e
    /// responde `ShareAnswer` quando ela escolher, sem prazo. `perms` são os bits das permissões;
    /// `code` vem só no pareamento, para ela conferir com o outro PC.
    ShareAsk {
        name: String,
        perms: u8,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<String>,
    },
    /// Estado das opções da barra do launcher para o jogo (`options`). `exe` é o caminho ou o nome
    /// do .exe (o que é por jogo); `pid`, quando o jogo está aberto, dá o volume dele.
    Options {
        #[serde(default)]
        exe: String,
        #[serde(default)]
        pid: u32,
    },
    /// Muda uma opção do jogo; responde `Done` ou `Failed`. Cada opção tem a sua capacidade (veja
    /// `OptionValue`).
    SetOption {
        #[serde(default)]
        exe: String,
        #[serde(default)]
        pid: u32,
        option: OptionValue,
    },
    /// Arma um convite do Compartilhar tela só da janela do jogo `exe` (o nome do .exe): quando o
    /// jogo abrir, o Prisma cria o convite. Responde `Done` já; o código aparece em
    /// `Reply::Options::invite` (`share.invite_game`).
    ShareInviteForGame {
        exe: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        minutes: Option<u32>,
        /// Reservado: amigo que vai receber o link (chat). Hoje é ignorado.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        perms: Option<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        temporary: Option<bool>,
    },
    /// Desarma o convite do jogo `exe`; vazio desarma qualquer um. Responde `Done`. Um convite já
    /// criado continua valendo (a página Compartilhar tela o revoga).
    ShareInviteCancel {
        #[serde(default)]
        exe: String,
    },
    /// Revoga convites e acessos temporários de transmissão (`share.temp`). Responde `Done`.
    ShareRevokeTemp,
    /// Entra direto numa transmissão pelo link/código (`share.join`). Responde `Done` ou `Failed`.
    ShareJoin {
        link: String,
    },
    /// Abre o jogo `exe` (caminho do .exe) com `args` pelo Prisma, quando a escolha dele na aba HDR é
    /// o HDR do Prisma (`launch.hdr`): o Prisma precisa entrar antes do jogo criar a imagem. Responde
    /// `Done` se abriu; `Failed` com `not_supported` quando o jogo não usa o HDR do Prisma, e então
    /// quem pediu abre o jogo como sempre.
    LaunchGame {
        exe: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        working_dir: Option<String>,
    },
    /// Jogos das lojas que o launcher lê, para a aba Jogos (`games`). Responde `Done`. Lista grande vai
    /// em partes, cada uma abaixo de `MAX_FRAME`: a com `first` troca a lista guardada, as outras somam.
    Games {
        games: Vec<StoreGame>,
        first: bool,
    },
    /// Pede os avisos do Prisma nesta conexão (`watch`): responde `Done`, e daí em diante o Prisma manda
    /// `Reply::OptionsChanged` sem ser perguntado. Quem pede precisa ler o pipe também parado
    /// (`Client::events`), senão o Prisma para quando o pipe enche.
    Watch,
    /// Como o launcher usa o botão Guia (`controllers.guide`); responde `Done`. Vale até a conexão cair,
    /// e cada envio troca os dois campos. `hold_ms` > 0: o launcher abre o overlay dele segurando o Guia
    /// esse tempo, e o Prisma não faz nada ao segurar o Guia (aperto mais curto é toque). Com o radial
    /// aberto por segurar (sem "Toque abre"), o Guia então só faz a função de toque. `overlay_open`: o
    /// overlay do launcher está aberto, e o Guia não abre o radial nem faz nada no Prisma (o launcher o
    /// fecha). Mande `overlay_open: false` quando o overlay fechar.
    LauncherGuide {
        #[serde(default)]
        hold_ms: u32,
        #[serde(default)]
        overlay_open: bool,
    },
    /// Backup de saves no fim da sessão de jogo (`saves`). Jogo de PC: um slot novo, se o save mudou desde o
    /// último; emulador: sobe os arquivos de save e save state que mudaram. Responde `SaveJob`.
    SaveBackup {
        target: SaveTarget,
    },
    /// Envia pacote `.zip` já pronto sem recompactar e sem limite de 4 GB (`backup.pack`). Responde `BackupJob`.
    BackupUploadPack {
        slug: String,
        kind: String,
        pack_path: String,
        digest_blake3: String,
    },
    /// Antes de abrir o jogo (`saves`): traz o save mais novo de outro PC. Responde `SaveJob`; no fim, `done`
    /// (pode abrir), `ask` (progresso nos dois lados: pergunte e mande `SaveBackup` para ficar com o local ou
    /// `SaveRestore` com o slot para ficar com o do Drive) ou `failed` (pode abrir, com aviso).
    SaveSync {
        target: SaveTarget,
    },
    /// Slots do jogo no Drive, o mais novo primeiro (`saves`). Responde `SaveSlots`; leva uma consulta ao
    /// Drive (até alguns segundos).
    SaveSlots {
        game: String,
    },
    /// Restaura o slot `slot` (nome do .zip, `SaveSlot::name`) por cima das pastas do save; antes, o estado
    /// atual vira um slot "antes de restaurar" (`saves`). Responde `SaveJob`.
    SaveRestore {
        game: SaveGame,
        slot: String,
    },
    /// Lê e muda a configuração (`saves`). Sem `target`: só o geral (`keep` = slots por jogo, padrão 10;
    /// `pc` = nome deste PC nos slots, até 40 letras).
    /// Com `target`: o jogo ou emulador; `on: true` num jogo faz o primeiro slot e, no modo `LauncherOnly`,
    /// desliga a nuvem da Steam dele (só com a Steam fechada). `keep: Some(0)` volta ao geral;
    /// `steam_mode: General` num jogo volta ao geral. Mudar o modo de um jogo ligado abre um trabalho que liga
    /// ou desliga a nuvem da Steam. Responde `SaveConfig`.
    SaveConfig {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<SaveTarget>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        keep: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        steam_mode: Option<SteamMode>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pc: Option<String>,
    },
    /// Dá nome a um slot (`label: Some("")` apaga; até 60 letras) e/ou fixa (`pinned`); fica no Drive e vale
    /// em todos os PCs (`saves`). Responde `SaveJob`; `done.slot` é o slot já mudado.
    SaveSlotEdit {
        game: String,
        slot: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pinned: Option<bool>,
    },
    /// Baixa o .zip do slot para a pasta `dest` (caminho absoluto de uma pasta que existe), como
    /// `<jogo> - <slot>.zip`; nome já usado ganha ` (2)`, ` (3)`... (`saves.download`). Responde `SaveJob`;
    /// `done.path` é o arquivo baixado.
    SaveDownload {
        game: String,
        slot: String,
        dest: String,
    },
    /// Estado de um trabalho de `SaveBackup`, `SaveSync`, `SaveRestore`, `SaveSlotEdit`, `SaveDownload`, `SaveConfig`,
    /// `SaveSlotsJob` ou `SaveGamesJob` (`saves`). Responde `SaveJob`. O Prisma guarda o resultado dos 32 trabalhos mais recentes.
    SaveStatus {
        job: u64,
    },
    /// Jogos de PC e emuladores já salvos no Drive (`saves.games`). Responde `SaveGames`.
    SaveGames,
    /// Slots do jogo no Drive, o mais novo primeiro (`saves.async`). Responde `SaveJob`; `done.slots` traz a lista.
    SaveSlotsJob {
        game: String,
    },
    /// Jogos de PC e emuladores já salvos no Drive (`saves.async`). Responde `SaveJob`; `done.games` e `done.emulators` trazem as listas.
    SaveGamesJob,
    /// Estado do compartilhamento de arquivos P2P (`files`). Responde `FilesStatus`.
    FilesStatus,
    /// Liga ou desliga a aba/serviço de arquivos (`files`). Responde `Ok` ou `Error`.
    FilesSetActive {
        on: bool,
    },
    /// Adiciona arquivos ou pastas locais ao compartilhamento (`files`). Responde `Ok` ou `Error`.
    FilesAdd {
        paths: Vec<String>,
    },
    /// Remove um item compartilhado local pelo `id` (`files`). Responde `Ok` ou `Error`.
    FilesRemove {
        id: u64,
    },
    /// Inicia download P2P de um item remoto (`files`). Responde `FileTransferStarted` ou `Error`.
    FilesDownload {
        peer_id: String,
        share_id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dest: Option<String>,
    },
    /// Cancela uma transferência ativa (`files`). Responde `Ok` ou `Error`.
    FilesCancel {
        transfer_id: u64,
    },
    /// Identidade e endereços P2P deste PC para arquivos (`files.share`). Responde `FilesIdentity`.
    FilesIdentity,
    /// Compartilha caminhos para pares específicos (ou todos autorizados se `allow_peers` vazio).
    FilesAddTargeted {
        paths: Vec<String>,
        #[serde(default)]
        allow_peers: Vec<String>,
        #[serde(default)]
        exclusive: bool,
    },
    /// Baixa item de um par remoto (aprendendo `files_id` e `addrs` se não pareado).
    FilesDownloadFrom {
        peer_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        files_id: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        addrs: Vec<String>,
        share_id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dest: Option<String>,
    },
    #[serde(other)]
    Unknown,
}

/// Limite de FPS do jogo, como a tela Medidor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FpsLimit {
    Off,
    /// O Prisma mede o jogo e escolhe.
    Auto,
    /// FPS de 20 a 1023.
    Manual(u32),
}

/// O que o Compartilhar tela transmite, ou o que o replay grava.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShareMode {
    #[default]
    Screen,
    /// Só a janela do jogo (a do `pid`).
    Game,
}

/// Resolução do replay e das gravações, como a tela Captura.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReplayResolution {
    #[serde(rename = "native")]
    Native,
    #[serde(rename = "1080p")]
    P1080,
    #[serde(rename = "1440p")]
    P1440,
    #[serde(rename = "2160p")]
    P2160,
}

/// Replay da tela Captura: guarda os últimos `secs` segundos (15, 30, 60 ou 120) em modo jogo.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayOptions {
    pub on: bool,
    pub secs: u32,
    /// A tela inteira ou só a janela do jogo em primeiro plano.
    #[serde(default)]
    pub target: ShareMode,
    pub resolution: ReplayResolution,
    /// HDR10; falso é SDR.
    pub hdr: bool,
}

/// Em que pé está o convite armado com `ShareInviteForGame`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InviteState {
    /// Esperando o jogo abrir.
    Armed,
    /// Jogo aberto, criando o convite.
    Creating,
    /// `code` e `link` prontos.
    Ready,
    /// Não deu; o motivo vem em `reason`.
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameInvite {
    pub exe: String,
    pub state: InviteState,
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub link: String,
    #[serde(default)]
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioDevice {
    pub id: String,
    pub name: String,
    /// O padrão do Windows agora.
    pub default: bool,
}

/// Uma opção de `SetOption`, com a capacidade que a anuncia.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OptionValue {
    /// `meter.fps_limit`.
    FpsLimit(FpsLimit),
    /// Auto HDR do Windows para o jogo; `None` deixa o Windows decidir (`hdr.auto`). Vale na próxima
    /// abertura.
    AutoHdr(Option<bool>),
    /// Aparelho de saída do jogo; vazio é o padrão do Windows (`sound.devices`).
    AudioOut(String),
    /// Aparelho de entrada do jogo; vazio é o padrão do Windows (`sound.devices`).
    AudioIn(String),
    /// `share.mode`. `Game` precisa do `pid` com a janela aberta.
    ShareMode(ShareMode),
    /// `replay.options`.
    Replay(ReplayOptions),
    /// Sem bordas sozinho sempre que o jogo abrir (`fullscreenizer`).
    Fullscreenizer(bool),
    /// Otimizar ao abrir o jogo; falso pula este jogo (`optimize`). A regra geral da tela Energia
    /// ("Não perguntar") vale por cima.
    Optimize(bool),
    /// Medidor que abre sozinho quando o jogo abre; `Off` não abre (`meter.on_launch`).
    Meter(MeterView),
    /// Liga o HDR do Windows quando o jogo abre e devolve como estava quando fecha (`hdr.on_launch`).
    HdrOnLaunch(bool),
    /// Volume do jogo, de 0 a 100, posto quando ele abre (a lista do Som, programa fixo); `None`
    /// tira o volume guardado (`sound.game_volume`).
    Volume(Option<u32>),
    /// Perfil de equalizador que roda enquanto o jogo está aberto, um de `eq_profiles`; vazio é o
    /// padrão do aparelho (`sound.eq`).
    EqProfile(String),
    /// Modo de HDR do jogo, como na aba HDR; vale na próxima abertura (`hdr.mode`). `Rtx` só com
    /// placa NVIDIA (`not_supported` sem ela).
    HdrMode(HdrMode),
    /// Marca "o jogo tem HDR próprio"; `None` volta a detectar sozinho (`hdr.native`).
    NativeHdr(Option<bool>),
    /// Liga ou desliga os shaders do jogo; ligar cria o perfil, se não houver (`shaders`).
    Shaders(bool),
    /// Preset de shader do jogo, um de `shader_presets`; troca os passes do perfil. Vazio tira os
    /// passes, o preset padrão (`shaders.preset`).
    ShaderPreset(String),
    /// Opção que este lado não conhece, com o que veio nela.
    #[serde(untagged)]
    Unknown(serde_json::Value),
}

/// Modo de HDR do jogo, os da aba HDR. `Auto` e `Auto10` são o Auto HDR do Windows (8 e 10 bits).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HdrMode {
    /// Deixa o Windows decidir.
    #[default]
    Default,
    Off,
    Auto,
    Auto10,
    Rtx,
    /// O HDR do Prisma.
    Prisma,
    /// Modo que este lado não conhece (de uma versão mais nova): não derruba o resto da resposta.
    #[serde(other)]
    Unknown,
}

/// Jogo de PC no backup de saves. A chave é `name`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveGame {
    /// Nome completo do jogo: a chave e a pasta no Drive (`Game Saves/Jogos de PC/<name>`).
    pub name: String,
    /// Pastas do save na forma portável do PCGamingWiki (`%APPDATA%\X`, `%USERPROFILE%\Documents\X`,
    /// `<path-to-game>\save`, `<user-id>`, `<Steam-folder>`, `<username>`); o Prisma resolve neste PC.
    /// Caminho de registro fica de fora.
    #[serde(default)]
    pub paths: Vec<String>,
    /// Pasta do jogo instalado, para `<path-to-game>`; vazio se nenhum caminho usa.
    #[serde(default)]
    pub install_dir: String,
    /// App da Steam (0 fora da Steam): ligar o backup desliga a nuvem da Steam deste jogo.
    #[serde(default)]
    pub steam_appid: u32,
}

/// Emulador no backup de saves (sem slots: o emulador já tem os dele). Pastas absolutas deste PC, que o
/// launcher lê do config do emulador; vazio: sem essa pasta.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveEmulator {
    /// Nome do emulador: a chave e a pasta no Drive (`Game Saves/Emuladores/<name>`).
    pub name: String,
    #[serde(default)]
    pub saves: String,
    #[serde(default)]
    pub states: String,
    /// Versão do emulador neste PC (como o launcher mostra); sobe junto com os save states (`state_from`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub version: String,
}

/// Quem subiu os save states do emulador para o Drive por último.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateFrom {
    pub pc: String,
    /// `SaveEmulator::version` daquele PC; vazio: o launcher de lá não mandou.
    #[serde(default)]
    pub version: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SaveTarget {
    Game(SaveGame),
    Emulator(SaveEmulator),
}

impl SaveTarget {
    pub fn name(&self) -> &str {
        match self {
            SaveTarget::Game(g) => &g.name,
            SaveTarget::Emulator(e) => &e.name,
        }
    }
}

/// Um slot de jogo de PC no Drive.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveSlot {
    /// Nome do .zip (`AAAA-MM-DD HH-MM-SS - PC.zip`, hora local do PC que fez): o id do slot.
    pub name: String,
    /// Quando foi feito, em segundos Unix.
    pub taken_at: u64,
    pub pc: String,
    pub size: u64,
    /// Slot "antes de restaurar": não conta nos `keep`.
    #[serde(default)]
    pub before_restore: bool,
    /// Igual ao save que está neste PC agora.
    #[serde(default)]
    pub same_as_local: bool,
    /// Nome dado por ela (até 60 letras); `None`: mostre a data e a hora.
    #[serde(default)]
    pub label: Option<String>,
    /// Fixo: a rotação nunca apaga e não conta nos `keep`.
    #[serde(default)]
    pub pinned: bool,
}

/// Estado de um trabalho de saves.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SaveState {
    /// Na fila ou rodando; pergunte de novo com `SaveStatus` (a cada meio segundo basta).
    Busy,
    /// Terminou. `slot`: o slot feito (backup), o baixado (sync) ou o "antes de restaurar" (restore);
    /// `None`: nada a fazer (save igual ao último slot, ou já em dia). Emulador: `files` arquivos subiram ou
    /// desceram, `states` deles são save states (avise que pode não ser compatível com outra versão).
    Done {
        #[serde(default)]
        slot: Option<SaveSlot>,
        #[serde(default)]
        files: u32,
        #[serde(default)]
        states: u32,
        /// `SaveDownload`: o arquivo baixado.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
        /// Emulador (`SaveSync` e `SaveBackup`): quem subiu os save states por último; `None`: nunca subiram
        /// (ou só por um Prisma antigo). Versão diferente da daqui: avise antes de abrir.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        state_from: Option<StateFrom>,
        /// `SaveRestore` em `together`: arquivos do save (relativos à pasta) que o slot não tem e a nuvem da
        /// Steam guarda; a Steam os traz de volta ao abrir o jogo. Avise e ofereça o modo `launcher_only`
        /// antes de abrir a Steam: com ele a nuvem fica desligada e eles não voltam.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        steam_back: Vec<String>,
        /// `SaveSlotsJob`: slots do jogo no Drive (`Some([])` quando o jogo não tem slots).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        slots: Option<Vec<SaveSlot>>,
        /// `SaveGamesJob`: nomes dos jogos de PC no Drive.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        games: Option<Vec<String>>,
        /// `SaveGamesJob`: nomes dos emuladores no Drive.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        emulators: Option<Vec<String>>,
    },
    /// Progresso nos dois lados: `local_changed` (segundos Unix) é a última mudança do save daqui, `slot` o
    /// mais novo do Drive, de outro PC.
    Ask { local_changed: u64, slot: SaveSlot },
    /// `code` é um de `crate::fail` (o launcher mostra o texto dele pelo `code`); `reason` é detalhe em
    /// português, para o log.
    Failed { code: String, reason: String },
    /// Trabalho que o Prisma não conhece (id errado, ou saiu dos 32 guardados, ou o Prisma reabriu).
    #[serde(other)]
    Unknown,
}

/// Como um jogo da Steam convive com a nuvem da Steam. Jogo fora da Steam: sempre `LauncherOnly`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SteamMode {
    /// Nuvem da Steam ligada: ela sincroniza entre PCs; o Prisma só guarda slots no fim da sessão e nunca
    /// troca o save local sozinho (`SaveSync` não faz nada). Restaurar desliga a nuvem desse jogo e a religa
    /// quando a Steam estiver fechada.
    #[default]
    Together,
    /// Nuvem da Steam desligada; o Prisma sincroniza antes de abrir (`SaveSync`) e guarda no fim.
    LauncherOnly,
    /// Só no pedido, para um jogo: volta a seguir o geral.
    General,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeterView {
    Off,
    Compact,
    Full,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VolumeChange {
    /// Soma pontos de 0 a 100 (negativo abaixa).
    Step(i32),
    /// Volume de 0 a 100.
    Set(u32),
    ToggleMute,
}

/// Um controle ligado, como a tela Controles mostra.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Controller {
    pub name: String,
    /// `usb` ou `bluetooth`.
    pub link: String,
    /// Bateria em %, quando o controle informa. Os que só dão níveis (Xbox) vêm em 0, 33, 67 ou 100.
    pub battery: Option<u32>,
    pub charging: bool,
    /// No cabo, sem bateria a informar.
    pub wired: bool,
    /// Relatórios por segundo; `None` enquanto não foi medida. No Xbox sai do contador do XInput
    /// com o controle em movimento, e então não há `p99_us`.
    pub rate_hz: Option<u32>,
    /// p99 do intervalo entre relatórios, em microssegundos.
    pub p99_us: Option<u32>,
}

/// Jogo instalado por uma loja. `exe` é o caminho completo, a chave do jogo no Prisma; `store` é o
/// nome da loja como o launcher mostra (Steam, Epic, GOG, Xbox).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreGame {
    pub name: String,
    pub exe: String,
    #[serde(default)]
    pub folder: String,
    pub store: String,
    /// Tamanho em disco, em bytes; 0 quando a loja não diz.
    #[serde(default)]
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PowerPlan {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NvidiaSetting {
    pub id: u32,
    pub name: String,
    pub group: String,
    /// Só vale no perfil global.
    pub global_only: bool,
    pub kind: NvidiaKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NvidiaKind {
    /// Valor no driver e nome na tela.
    List(Vec<(u32, String)>),
    Number {
        min: u32,
        max: u32,
        step: u32,
        unit: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NvidiaValue {
    pub id: u32,
    /// Gravado neste perfil; `None`: o padrão.
    pub value: Option<u32>,
    /// O que vale agora, venha de onde vier (perfil, global ou driver), quando o driver diz.
    pub now: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Page {
    Meter,
    Share,
    GameProfile,
    Energy,
    Fullscreen,
    Sound,
    Hdr,
    Nvidia,
    Capture,
    /// Tela Controles (`page.controllers`).
    Controllers,
    /// Tela Backup (`page.backup`).
    Backup,
    /// Tela Shaders (`page.shaders`).
    Shaders,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileItem {
    pub id: u64,
    pub name: String,
    #[serde(default)]
    pub is_dir: bool,
    #[serde(default)]
    pub bytes: u64,
    #[serde(default)]
    pub file_count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilePeer {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub online: bool,
    #[serde(default)]
    pub in_session: bool,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub route: String,
    #[serde(default)]
    pub allowed: bool,
    #[serde(default)]
    pub items: Vec<FileItem>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileTransferState {
    Queued,
    Running,
    Done,
    Failed,
    Canceled,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileTransfer {
    pub id: u64,
    pub peer_id: String,
    pub share_id: u64,
    pub name: String,
    #[serde(default)]
    pub upload: bool,
    pub state: FileTransferState,
    #[serde(default)]
    pub done_bytes: u64,
    #[serde(default)]
    pub total_bytes: u64,
    #[serde(default)]
    pub rate_bps: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Reply {
    Capabilities {
        protocol: u32,
        app_version: String,
        caps: Vec<String>,
    },
    ShareInviteCode {
        code: String,
        link: String,
    },
    ShareInviteFailed {
        reason: String,
    },
    CaptureDirs {
        shots: String,
        replays: String,
    },
    /// Pedido atendido, sem mais nada a dizer.
    Done,
    /// Pedido recusado. O cliente decide pelo `code` (um de `crate::fail`); o `reason`, no idioma
    /// do Prisma, é só para mostrar.
    Failed {
        #[serde(default)]
        code: String,
        reason: String,
    },
    PowerPlans {
        plans: Vec<PowerPlan>,
        /// Plano ativo agora.
        active: String,
        /// Plano fixo; vazio com a troca automática.
        fixed: String,
        auto: bool,
    },
    /// Estado depois de alternar (Fullscreenizer, HDR, gravação).
    Toggled {
        on: bool,
    },
    Volume {
        level: u32,
        muted: bool,
    },
    NvidiaCatalog {
        settings: Vec<NvidiaSetting>,
    },
    NvidiaValues {
        values: Vec<NvidiaValue>,
    },
    Shot {
        path: String,
    },
    Controllers {
        pads: Vec<Controller>,
    },
    PadProfiles {
        profiles: Vec<String>,
        /// Perfil em uso; vazio com o mapeamento desligado.
        active: String,
        /// O controle como teclado e mouse está ligado na tela Controles.
        mapping: bool,
        /// Parado pela combinação no controle ou pelo `PadStop`.
        stopped: bool,
        /// A ponte do controle Xbox (`PadBridge`) está ligada na tela Controles.
        #[serde(default)]
        bridge: bool,
    },
    /// Resposta ao `ShareAsk`. `trust`: no pareamento, confiar no aparelho e não perguntar mais.
    ShareAnswer {
        allow: bool,
        #[serde(default)]
        trust: bool,
    },
    /// Resposta ao `Options`.
    Options {
        /// Medidor que abre com o jogo (`OptionValue::Meter`).
        meter: MeterView,
        fps_limit: FpsLimit,
        /// HDR do Windows na tela principal; `None` sem tela com HDR.
        hdr: Option<bool>,
        /// Escolha do jogo; `None` deixa o Windows decidir.
        auto_hdr: Option<bool>,
        /// A chave geral do Auto HDR nas Configurações do Windows.
        auto_hdr_windows: bool,
        /// O HDR do Windows liga quando o jogo abre (a escolha do jogo ou a regra geral do Medidor).
        #[serde(default)]
        hdr_on_launch: bool,
        audio_out: Vec<AudioDevice>,
        audio_in: Vec<AudioDevice>,
        /// Aparelhos do jogo; vazio é o padrão do Windows.
        audio_out_id: String,
        audio_in_id: String,
        /// Volume guardado do jogo, de 0 a 100, posto quando ele abre; `None` fora da lista do Som.
        volume: Option<u32>,
        /// O jogo aberto (`pid`) está mudo agora.
        muted: bool,
        share_mode: ShareMode,
        replay: ReplayOptions,
        fullscreenizer: bool,
        optimize: bool,
        /// Sobe a cada mudança no Prisma, venha de onde vier: igual ao da última leitura, nada mudou.
        #[serde(default)]
        rev: u64,
        /// O convite armado com `ShareInviteForGame`, se houver.
        #[serde(default)]
        invite: Option<GameInvite>,
        /// Perfis de equalizador do aparelho de saída do jogo (o padrão do Windows agora, se o jogo
        /// usa o padrão). Vazio: nenhum criado no Prisma.
        #[serde(default)]
        eq_profiles: Vec<String>,
        /// Perfil escolhido para o jogo; vazio é o padrão do aparelho.
        #[serde(default)]
        eq_profile: String,
        /// Modo de HDR do jogo (`OptionValue::HdrMode`).
        #[serde(default)]
        hdr_mode: HdrMode,
        /// Marca "HDR próprio" do jogo; `None` sem escolha (`OptionValue::NativeHdr`).
        #[serde(default)]
        native_hdr: Option<bool>,
        /// O jogo tem perfil de shader ligado (`OptionValue::Shaders`).
        #[serde(default)]
        shaders: bool,
        /// Preset do jogo, um de `shader_presets`; vazio se não há um só preset (sem passes, ou
        /// uma cadeia montada na página Shaders).
        #[serde(default)]
        shader_preset: String,
        /// Presets que dá para escolher, com `\` e sem passar de um quadro: os do jogador vêm
        /// primeiro, como `..\nome.slangp`, e os da biblioteca seguem, até onde cabe.
        #[serde(default)]
        shader_presets: Vec<String>,
        /// O Prisma está gravando agora (`capture.record_state`).
        #[serde(default)]
        recording: bool,
        /// Alvo da gravação em andamento (`ShareMode::Game` = janela, `ShareMode::Screen` = tela).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        recording_target: Option<ShareMode>,
    },
    /// Resposta a `SaveBackup`, `SaveSync`, `SaveRestore`, `SaveSlotEdit`, `SaveDownload`, `SaveSlotsJob`, `SaveGamesJob` e `SaveStatus`.
    SaveJob {
        job: u64,
        #[serde(flatten)]
        state: SaveState,
    },
    /// Resposta a `BackupUploadPack` (`backup.pack`).
    BackupJob {
        job: u64,
        #[serde(flatten)]
        state: SaveState,
    },
    SaveSlots {
        slots: Vec<SaveSlot>,
    },
    /// Resposta ao `SaveGames`: pastas de jogos de PC e emuladores existentes no Drive (`saves.games`).
    SaveGames {
        games: Vec<String>,
        emulators: Vec<String>,
    },
    /// Resposta ao `SaveConfig`: o geral e, com `target`, o do jogo ou emulador.
    SaveConfig {
        /// Nome deste PC nos slots.
        pc: String,
        /// Slots por jogo, geral.
        keep_default: u32,
        #[serde(default)]
        on: bool,
        /// Slots deste jogo; `None` segue o geral.
        #[serde(default)]
        keep: Option<u32>,
        /// Modo da Steam, geral.
        #[serde(default)]
        steam_mode_default: SteamMode,
        /// Modo da Steam deste jogo; `None` segue o geral.
        #[serde(default)]
        steam_mode: Option<SteamMode>,
        /// A nuvem da Steam deste jogo está desligada pelo Prisma (no modo `Together`, só até a Steam fechar
        /// depois de uma restauração).
        #[serde(default)]
        steam_cloud_off: bool,
        /// Trabalho aberto por `on: true` ou pela troca de modo (primeiro slot e Steam), para `SaveStatus`;
        /// 0 sem trabalho.
        #[serde(default)]
        job: u64,
        /// A troca religa a nuvem da Steam (volta a `together`, ou desliga o backup em `launcher_only`): arquivos
        /// que ela tem e a pasta do save daqui não; ela os baixa sem aviso ao abrir. Com `target`, relativos à
        /// pasta; sem (troca do geral), `<jogo>: <arquivo>`. Avise; ausente = nada.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        steam_back: Vec<String>,
    },
    /// Aviso, sem pedido (só depois de `Request::Watch`): uma opção do jogo `exe` (o nome do .exe)
    /// mudou no Prisma; peça o `Options` de novo. Quem não conhece lê como `Unknown` e pula.
    OptionsChanged {
        exe: String,
    },
    /// Snapshot atual do compartilhamento de arquivos (`files`).
    FilesStatus {
        active: bool,
        #[serde(default)]
        peers: Vec<FilePeer>,
        #[serde(default)]
        transfers: Vec<FileTransfer>,
    },
    /// Transferência iniciada por `FilesDownload`.
    FileTransferStarted {
        transfer_id: u64,
    },
    /// Aviso, sem pedido (só depois de `Request::Watch`): estado de arquivos P2P mudou.
    FilesChanged,
    /// Identidade P2P de arquivos deste PC (`files.share`).
    FilesIdentity {
        main_id: String,
        files_id: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        addrs: Vec<String>,
    },
    /// Itens adicionados por `FilesAddTargeted` (`files.share`).
    FilesAdded {
        main_id: String,
        files_id: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        addrs: Vec<String>,
        #[serde(default)]
        items: Vec<FileItem>,
    },
    #[serde(other)]
    Unknown,
}

impl Reply {
    /// Aviso mandado sem pedido, e não resposta a um pedido.
    pub fn is_event(&self) -> bool {
        matches!(self, Reply::OptionsChanged { .. } | Reply::FilesChanged)
    }

    /// Monta `Reply::FilesStatus` truncando listas se preciso para caber com folga em `MAX_FRAME`.
    pub fn files_status_fitted(active: bool, mut peers: Vec<FilePeer>, mut transfers: Vec<FileTransfer>) -> Self {
        const SAFE_MAX: usize = (crate::MAX_FRAME as usize).saturating_sub(2048);
        let fits = |p: &[FilePeer], t: &[FileTransfer]| -> bool {
            let r = Reply::FilesStatus {
                active,
                peers: p.to_vec(),
                transfers: t.to_vec(),
            };
            serde_json::to_vec(&r).map(|v| v.len() <= SAFE_MAX).unwrap_or(false)
        };
        if fits(&peers, &transfers) {
            return Reply::FilesStatus { active, peers, transfers };
        }
        let clamp = |s: &mut String, max_bytes: usize| {
            if s.len() > max_bytes {
                let mut end = max_bytes;
                while end > 0 && !s.is_char_boundary(end) {
                    end -= 1;
                }
                s.truncate(end);
            }
        };
        for p in &mut peers {
            clamp(&mut p.name, 96);
            for item in &mut p.items {
                clamp(&mut item.name, 160);
            }
        }
        for t in &mut transfers {
            clamp(&mut t.name, 160);
            if let Some(d) = &mut t.dest {
                clamp(d, 200);
            }
            if let Some(e) = &mut t.error {
                clamp(e, 160);
            }
        }
        // Mantém ativas primeiro e as concluídas mais recentes no topo ao truncar.
        transfers.sort_by_key(|t| (matches!(t.state, FileTransferState::Running | FileTransferState::Queued) as u8 ^ 1, std::cmp::Reverse(t.id)));
        let mut item_cap = peers.iter().map(|p| p.items.len()).max().unwrap_or(0);
        let mut tx_cap = transfers.len();
        while !fits(&peers, &transfers) && (item_cap > 0 || tx_cap > 0) {
            if item_cap > tx_cap && item_cap > 0 {
                item_cap /= 2;
                for p in &mut peers {
                    p.items.truncate(item_cap);
                }
            } else if tx_cap > 0 {
                tx_cap /= 2;
                transfers.truncate(tx_cap);
            } else {
                item_cap = 0;
                for p in &mut peers {
                    p.items.clear();
                }
            }
        }
        while !fits(&peers, &transfers) && !peers.is_empty() {
            let next = peers.len() / 2;
            peers.truncate(next);
        }
        Reply::FilesStatus { active, peers, transfers }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Capabilities {
    pub protocol: u32,
    pub app_version: String,
    pub caps: Vec<String>,
}

impl Capabilities {
    pub fn has(&self, cap: &str) -> bool {
        self.caps.iter().any(|c| c == cap)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_shape_is_stable() {
        assert_eq!(
            serde_json::to_string(&Request::OpenPage {
                page: Page::GameProfile
            })
            .unwrap(),
            r#"{"type":"open_page","page":"game_profile"}"#
        );
        assert_eq!(
            serde_json::to_string(&Request::Hello {
                protocol: 1,
                app_version: "0.1.0".into()
            })
            .unwrap(),
            r#"{"type":"hello","protocol":1,"app_version":"0.1.0"}"#
        );
    }

    #[test]
    fn unknown_hdr_mode_keeps_the_options() {
        let m: HdrMode = serde_json::from_str(r#""future_hdr""#).unwrap();
        assert_eq!(m, HdrMode::Unknown);
    }

    #[test]
    fn unknown_type_reads_as_unknown() {
        let r: Request = serde_json::from_str(r#"{"type":"future_thing","x":1}"#).unwrap();
        assert_eq!(r, Request::Unknown);
        let r: Reply = serde_json::from_str(r#"{"type":"future_thing","x":1}"#).unwrap();
        assert_eq!(r, Reply::Unknown);
    }

    #[test]
    fn pad_map_without_on_toggles() {
        assert_eq!(serde_json::from_str::<Request>(r#"{"type":"pad_map"}"#).unwrap(), Request::PadMap { on: None });
        assert_eq!(serde_json::from_str::<Request>(r#"{"type":"pad_map","on":false}"#).unwrap(), Request::PadMap { on: Some(false) });
        assert_eq!(serde_json::from_str::<Request>(r#"{"type":"keyboard"}"#).unwrap(), Request::Keyboard { on: None });
        assert_eq!(serde_json::from_str::<Request>(r#"{"type":"pad_bridge","on":true}"#).unwrap(), Request::PadBridge { on: Some(true) });
    }

    #[test]
    fn capture_dirs_round_trips() {
        let req = serde_json::to_string(&Request::CaptureDirs).unwrap();
        assert_eq!(req, r#"{"type":"capture_dirs"}"#);
        assert_eq!(
            serde_json::from_str::<Request>(&req).unwrap(),
            Request::CaptureDirs
        );
        let reply = Reply::CaptureDirs {
            shots: r"C:\V\Prisma".into(),
            replays: r"C:\V\Prisma".into(),
        };
        let json = serde_json::to_string(&reply).unwrap();
        assert_eq!(
            json,
            r#"{"type":"capture_dirs","shots":"C:\\V\\Prisma","replays":"C:\\V\\Prisma"}"#
        );
        assert_eq!(serde_json::from_str::<Reply>(&json).unwrap(), reply);
    }

    #[test]
    fn old_peer_reads_capture_dirs_as_unknown() {
        // Um par antigo não conhece `capture_dirs`: o `#[serde(other)]` o lê como Unknown.
        // Simulado com um tipo idêntico ao protocolo anterior.
        #[derive(Debug, PartialEq, Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum OldRequest {
            SaveReplay,
            #[serde(other)]
            Unknown,
        }
        let r: OldRequest = serde_json::from_str(r#"{"type":"capture_dirs"}"#).unwrap();
        assert_eq!(r, OldRequest::Unknown);
    }

    #[test]
    fn old_share_invite_still_parses() {
        let r: Request = serde_json::from_str(r#"{"type":"share_invite"}"#).unwrap();
        assert_eq!(r, Request::ShareInvite { minutes: None, perms: None, temporary: None });
        assert_eq!(
            serde_json::to_string(&Request::ShareInvite { minutes: None, perms: None, temporary: None }).unwrap(),
            r#"{"type":"share_invite"}"#
        );
        let r: Request = serde_json::from_str(r#"{"type":"share_invite","minutes":30}"#).unwrap();
        assert_eq!(r, Request::ShareInvite { minutes: Some(30), perms: None, temporary: None });
        let rt: Request = serde_json::from_str(r#"{"type":"share_invite","minutes":10,"perms":3,"temporary":true}"#).unwrap();
        assert_eq!(rt, Request::ShareInvite { minutes: Some(10), perms: Some(3), temporary: Some(true) });
    }

    #[test]
    fn old_peer_ignores_invite_minutes() {
        // O Prisma antigo tinha `ShareInvite` sem campos: os minutos são ignorados.
        #[derive(Debug, PartialEq, Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum OldRequest {
            ShareInvite,
            #[serde(other)]
            Unknown,
        }
        let r: OldRequest =
            serde_json::from_str(r#"{"type":"share_invite","minutes":30}"#).unwrap();
        assert_eq!(r, OldRequest::ShareInvite);
    }

    #[test]
    fn new_requests_json_shape() {
        let cases: Vec<(Request, &str)> = vec![
            (Request::MeterView { view: MeterView::Compact }, r#"{"type":"meter_view","view":"compact"}"#),
            (Request::PowerPlans, r#"{"type":"power_plans"}"#),
            (Request::SetPowerPlan { id: String::new() }, r#"{"type":"set_power_plan","id":""}"#),
            (Request::Fullscreen { pid: 7 }, r#"{"type":"fullscreen","pid":7}"#),
            (Request::Volume { pid: 7, change: VolumeChange::Step(-5) }, r#"{"type":"volume","pid":7,"change":{"step":-5}}"#),
            (Request::Volume { pid: 7, change: VolumeChange::Set(40) }, r#"{"type":"volume","pid":7,"change":{"set":40}}"#),
            (Request::Volume { pid: 7, change: VolumeChange::ToggleMute }, r#"{"type":"volume","pid":7,"change":"toggle_mute"}"#),
            (Request::Hdr { on: None }, r#"{"type":"hdr","on":null}"#),
            (Request::Hdr { on: Some(true) }, r#"{"type":"hdr","on":true}"#),
            (Request::NvidiaCatalog, r#"{"type":"nvidia_catalog"}"#),
            (Request::NvidiaGet { exe: "g.exe".into() }, r#"{"type":"nvidia_get","exe":"g.exe"}"#),
            (Request::NvidiaSet { exe: "g.exe".into(), id: 5, value: None }, r#"{"type":"nvidia_set","exe":"g.exe","id":5,"value":null}"#),
            (Request::WindowShot { pid: 7 }, r#"{"type":"window_shot","pid":7}"#),
            (Request::RecordWindow { pid: 7 }, r#"{"type":"record_window","pid":7}"#),
            (Request::RecordScreen, r#"{"type":"record_screen"}"#),
            (Request::ShareAsk { name: "PC".into(), perms: 3, code: None }, r#"{"type":"share_ask","name":"PC","perms":3}"#),
            (Request::ShareAsk { name: "PC".into(), perms: 3, code: Some("12 34".into()) }, r#"{"type":"share_ask","name":"PC","perms":3,"code":"12 34"}"#),
        ];
        for (req, json) in cases {
            assert_eq!(serde_json::to_string(&req).unwrap(), json);
            assert_eq!(serde_json::from_str::<Request>(json).unwrap(), req);
        }
        // `on` e `value` podem faltar.
        assert_eq!(serde_json::from_str::<Request>(r#"{"type":"hdr"}"#).unwrap(), Request::Hdr { on: None });
        assert_eq!(
            serde_json::from_str::<Request>(r#"{"type":"nvidia_set","exe":"","id":5}"#).unwrap(),
            Request::NvidiaSet { exe: String::new(), id: 5, value: None }
        );
    }

    #[test]
    fn new_replies_round_trip() {
        let replies = vec![
            Reply::Done,
            Reply::Failed { code: "no_window".into(), reason: "x".into() },
            Reply::PowerPlans {
                plans: vec![PowerPlan { id: "a".into(), name: "Equilibrado".into() }],
                active: "a".into(),
                fixed: String::new(),
                auto: true,
            },
            Reply::Toggled { on: true },
            Reply::Volume { level: 40, muted: false },
            Reply::NvidiaCatalog {
                settings: vec![
                    NvidiaSetting { id: 1, name: "VSync".into(), group: "Sincronia".into(), global_only: false, kind: NvidiaKind::List(vec![(0, "Desligado".into())]) },
                    NvidiaSetting { id: 2, name: "FPS".into(), group: "Sincronia".into(), global_only: true, kind: NvidiaKind::Number { min: 10, max: 1000, step: 1, unit: " FPS".into() } },
                ],
            },
            Reply::NvidiaValues { values: vec![NvidiaValue { id: 1, value: None, now: Some(0) }, NvidiaValue { id: 2, value: Some(60), now: Some(60) }] },
            Reply::Shot { path: r"C:\V\a.png".into() },
            Reply::Controllers {
                pads: vec![Controller { name: "DualSense".into(), link: "usb".into(), battery: Some(15), charging: true, wired: false, rate_hz: Some(250), p99_us: Some(4100) }],
            },
            Reply::PadProfiles { profiles: vec!["Desktop".into(), "Base".into()], active: "Desktop".into(), mapping: true, stopped: false, bridge: true },
            Reply::ShareAnswer { allow: true, trust: false },
            Reply::SaveGames { games: vec!["Jogo".into()], emulators: vec!["PCSX2".into()] },
        ];
        for r in replies {
            let json = serde_json::to_string(&r).unwrap();
            assert_eq!(serde_json::from_str::<Reply>(&json).unwrap(), r, "{json}");
        }
        assert_eq!(serde_json::to_string(&Reply::Done).unwrap(), r#"{"type":"done"}"#);
        // Sem `trust`, a resposta não confia no aparelho.
        assert_eq!(serde_json::from_str::<Reply>(r#"{"type":"share_answer","allow":true}"#).unwrap(), Reply::ShareAnswer { allow: true, trust: false });
        assert_eq!(
            serde_json::to_string(&Reply::Failed { code: "busy".into(), reason: "r".into() }).unwrap(),
            r#"{"type":"failed","code":"busy","reason":"r"}"#
        );
    }

    #[test]
    fn options_requests_round_trip() {
        let replay = ReplayOptions { on: true, secs: 30, target: ShareMode::Game, resolution: ReplayResolution::P1440, hdr: false };
        let cases: Vec<(Request, &str)> = vec![
            (Request::Options { exe: r"C:\G\g.exe".into(), pid: 7 }, r#"{"type":"options","exe":"C:\\G\\g.exe","pid":7}"#),
            (Request::SetOption { exe: "g.exe".into(), pid: 0, option: OptionValue::FpsLimit(FpsLimit::Off) }, r#"{"type":"set_option","exe":"g.exe","pid":0,"option":{"fps_limit":"off"}}"#),
            (Request::SetOption { exe: "g.exe".into(), pid: 0, option: OptionValue::FpsLimit(FpsLimit::Auto) }, r#"{"type":"set_option","exe":"g.exe","pid":0,"option":{"fps_limit":"auto"}}"#),
            (Request::SetOption { exe: "g.exe".into(), pid: 0, option: OptionValue::FpsLimit(FpsLimit::Manual(120)) }, r#"{"type":"set_option","exe":"g.exe","pid":0,"option":{"fps_limit":{"manual":120}}}"#),
            (Request::SetOption { exe: "g.exe".into(), pid: 0, option: OptionValue::AutoHdr(None) }, r#"{"type":"set_option","exe":"g.exe","pid":0,"option":{"auto_hdr":null}}"#),
            (Request::SetOption { exe: "g.exe".into(), pid: 0, option: OptionValue::AutoHdr(Some(true)) }, r#"{"type":"set_option","exe":"g.exe","pid":0,"option":{"auto_hdr":true}}"#),
            (Request::SetOption { exe: "g.exe".into(), pid: 0, option: OptionValue::AudioOut("{0.0.0}.{a}".into()) }, r#"{"type":"set_option","exe":"g.exe","pid":0,"option":{"audio_out":"{0.0.0}.{a}"}}"#),
            (Request::SetOption { exe: "g.exe".into(), pid: 0, option: OptionValue::AudioIn(String::new()) }, r#"{"type":"set_option","exe":"g.exe","pid":0,"option":{"audio_in":""}}"#),
            (Request::SetOption { exe: "g.exe".into(), pid: 0, option: OptionValue::EqProfile("FPS".into()) }, r#"{"type":"set_option","exe":"g.exe","pid":0,"option":{"eq_profile":"FPS"}}"#),
            (Request::SetOption { exe: "g.exe".into(), pid: 7, option: OptionValue::ShareMode(ShareMode::Game) }, r#"{"type":"set_option","exe":"g.exe","pid":7,"option":{"share_mode":"game"}}"#),
            (Request::SetOption { exe: "g.exe".into(), pid: 0, option: OptionValue::Replay(replay) }, r#"{"type":"set_option","exe":"g.exe","pid":0,"option":{"replay":{"on":true,"secs":30,"target":"game","resolution":"1440p","hdr":false}}}"#),
            (Request::ShareInviteForGame { exe: "g.exe".into(), minutes: None, to: None, perms: None, temporary: None }, r#"{"type":"share_invite_for_game","exe":"g.exe"}"#),
            (Request::ShareInviteForGame { exe: "g.exe".into(), minutes: Some(30), to: Some("ana".into()), perms: None, temporary: None }, r#"{"type":"share_invite_for_game","exe":"g.exe","minutes":30,"to":"ana"}"#),
            (Request::ShareInviteCancel { exe: "g.exe".into() }, r#"{"type":"share_invite_cancel","exe":"g.exe"}"#),
            (
                Request::LaunchGame { exe: "C:/g/g.exe".into(), args: vec!["-w".into()], working_dir: None },
                r#"{"type":"launch_game","exe":"C:/g/g.exe","args":["-w"]}"#,
            ),
            (
                Request::LaunchGame { exe: "C:/g/g.exe".into(), args: vec![], working_dir: Some("C:/g".into()) },
                r#"{"type":"launch_game","exe":"C:/g/g.exe","args":[],"working_dir":"C:/g"}"#,
            ),
            (
                Request::Games { games: vec![StoreGame { name: "Jogo".into(), exe: "C:/g/g.exe".into(), folder: "C:/g".into(), store: "Steam".into(), size: 5 }], first: true },
                r#"{"type":"games","games":[{"name":"Jogo","exe":"C:/g/g.exe","folder":"C:/g","store":"Steam","size":5}],"first":true}"#,
            ),
            (Request::SetOption { exe: "g.exe".into(), pid: 0, option: OptionValue::Fullscreenizer(true) }, r#"{"type":"set_option","exe":"g.exe","pid":0,"option":{"fullscreenizer":true}}"#),
            (Request::SetOption { exe: "g.exe".into(), pid: 0, option: OptionValue::Optimize(false) }, r#"{"type":"set_option","exe":"g.exe","pid":0,"option":{"optimize":false}}"#),
            (Request::SetOption { exe: "g.exe".into(), pid: 0, option: OptionValue::Meter(MeterView::Full) }, r#"{"type":"set_option","exe":"g.exe","pid":0,"option":{"meter":"full"}}"#),
            (Request::SetOption { exe: "g.exe".into(), pid: 0, option: OptionValue::HdrOnLaunch(true) }, r#"{"type":"set_option","exe":"g.exe","pid":0,"option":{"hdr_on_launch":true}}"#),
            (Request::SetOption { exe: "g.exe".into(), pid: 0, option: OptionValue::Volume(Some(35)) }, r#"{"type":"set_option","exe":"g.exe","pid":0,"option":{"volume":35}}"#),
            (Request::SetOption { exe: "g.exe".into(), pid: 0, option: OptionValue::Volume(None) }, r#"{"type":"set_option","exe":"g.exe","pid":0,"option":{"volume":null}}"#),
            (Request::SetOption { exe: "g.exe".into(), pid: 0, option: OptionValue::HdrMode(HdrMode::Default) }, r#"{"type":"set_option","exe":"g.exe","pid":0,"option":{"hdr_mode":"default"}}"#),
            (Request::SetOption { exe: "g.exe".into(), pid: 0, option: OptionValue::HdrMode(HdrMode::Auto10) }, r#"{"type":"set_option","exe":"g.exe","pid":0,"option":{"hdr_mode":"auto10"}}"#),
            (Request::SetOption { exe: "g.exe".into(), pid: 0, option: OptionValue::HdrMode(HdrMode::Prisma) }, r#"{"type":"set_option","exe":"g.exe","pid":0,"option":{"hdr_mode":"prisma"}}"#),
            (Request::SetOption { exe: "g.exe".into(), pid: 0, option: OptionValue::NativeHdr(None) }, r#"{"type":"set_option","exe":"g.exe","pid":0,"option":{"native_hdr":null}}"#),
            (Request::SetOption { exe: "g.exe".into(), pid: 0, option: OptionValue::NativeHdr(Some(false)) }, r#"{"type":"set_option","exe":"g.exe","pid":0,"option":{"native_hdr":false}}"#),
            (Request::SetOption { exe: "g.exe".into(), pid: 0, option: OptionValue::Shaders(true) }, r#"{"type":"set_option","exe":"g.exe","pid":0,"option":{"shaders":true}}"#),
            (Request::SetOption { exe: "g.exe".into(), pid: 0, option: OptionValue::ShaderPreset(String::new()) }, r#"{"type":"set_option","exe":"g.exe","pid":0,"option":{"shader_preset":""}}"#),
            (Request::SetOption { exe: "g.exe".into(), pid: 0, option: OptionValue::ShaderPreset(r"crt\a.slangp".into()) }, r#"{"type":"set_option","exe":"g.exe","pid":0,"option":{"shader_preset":"crt\\a.slangp"}}"#),
        ];
        for (req, json) in cases {
            assert_eq!(serde_json::to_string(&req).unwrap(), json);
            assert_eq!(serde_json::from_str::<Request>(json).unwrap(), req);
        }
        // `exe` e `pid` podem faltar; uma opção que este lado não conhece vira Unknown.
        assert_eq!(serde_json::from_str::<Request>(r#"{"type":"options"}"#).unwrap(), Request::Options { exe: String::new(), pid: 0 });
        assert_eq!(
            serde_json::from_str::<Request>(r#"{"type":"set_option","option":{"future":1}}"#).unwrap(),
            Request::SetOption { exe: String::new(), pid: 0, option: OptionValue::Unknown(serde_json::json!({"future": 1})) }
        );
        // Sem `target`, o replay antigo grava a tela inteira.
        assert_eq!(
            serde_json::from_str::<ReplayOptions>(r#"{"on":true,"secs":30,"resolution":"native","hdr":false}"#).unwrap().target,
            ShareMode::Screen
        );
        for (res, name) in [(ReplayResolution::Native, "native"), (ReplayResolution::P1080, "1080p"), (ReplayResolution::P2160, "2160p")] {
            assert_eq!(serde_json::to_string(&res).unwrap(), format!("\"{name}\""));
        }
    }

    #[test]
    fn options_reply_round_trips() {
        let dev = |id: &str, default| AudioDevice { id: id.into(), name: format!("Alto-falante {id}"), default };
        let replies = vec![
            Reply::Options {
                meter: MeterView::Compact,
                fps_limit: FpsLimit::Manual(90),
                hdr: Some(true),
                auto_hdr: None,
                auto_hdr_windows: true,
                hdr_on_launch: true,
                audio_out: vec![dev("a", true), dev("b", false)],
                audio_in: vec![],
                audio_out_id: "b".into(),
                audio_in_id: String::new(),
                volume: Some(40),
                muted: false,
                share_mode: ShareMode::Screen,
                replay: ReplayOptions { on: false, secs: 120, target: ShareMode::Screen, resolution: ReplayResolution::Native, hdr: true },
                fullscreenizer: true,
                optimize: false,
                rev: 0,
                invite: None,
                eq_profiles: vec!["Jogos".into(), "FPS".into()],
                eq_profile: "FPS".into(),
                hdr_mode: HdrMode::Prisma,
                native_hdr: Some(true),
                shaders: true,
                shader_preset: r"crt\crt-lottes.slangp".into(),
                shader_presets: vec![r"..\meu.slangp".into(), r"crt\crt-lottes.slangp".into()],
                recording: true,
                recording_target: Some(ShareMode::Game),
            },
            Reply::Options {
                meter: MeterView::Off,
                fps_limit: FpsLimit::Auto,
                hdr: None,
                auto_hdr: Some(false),
                auto_hdr_windows: false,
                hdr_on_launch: false,
                audio_out: vec![],
                audio_in: vec![dev("m", true)],
                audio_out_id: String::new(),
                audio_in_id: "m".into(),
                volume: None,
                muted: true,
                share_mode: ShareMode::Game,
                replay: ReplayOptions { on: true, secs: 15, target: ShareMode::Game, resolution: ReplayResolution::P1080, hdr: false },
                fullscreenizer: false,
                optimize: true,
                rev: 42,
                invite: Some(GameInvite { exe: "g.exe".into(), state: InviteState::Ready, code: "ABCD".into(), link: "https://x/ABCD".into(), reason: String::new() }),
                eq_profiles: vec![],
                eq_profile: String::new(),
                hdr_mode: HdrMode::Rtx,
                native_hdr: Some(false),
                shaders: false,
                shader_preset: String::new(),
                shader_presets: vec![],
                recording: false,
                recording_target: None,
            },
        ];
        for r in replies {
            let json = serde_json::to_string(&r).unwrap();
            assert_eq!(serde_json::from_str::<Reply>(&json).unwrap(), r, "{json}");
        }
    }

    /// Um lado que fala a v1.11.2 e outro que fala esta: valor desconhecido e campo ausente valem nos dois sentidos.
    #[test]
    fn v1_11_options_still_talk_to_this_version() {
        // Resposta da v1.11.2, sem os campos novos: leem-se com o valor de "nada escolhido".
        let old = r#"{"type":"options","meter":"off","fps_limit":"off","hdr":null,"auto_hdr":null,"auto_hdr_windows":false,"audio_out":[],"audio_in":[],"audio_out_id":"","audio_in_id":"","volume":null,"muted":false,"share_mode":"screen","replay":{"on":false,"secs":30,"resolution":"native","hdr":false},"fullscreenizer":false,"optimize":true}"#;
        let Reply::Options { hdr_mode, native_hdr, shaders, shader_preset, shader_presets, .. } = serde_json::from_str::<Reply>(old).unwrap() else { panic!("não é Options") };
        assert_eq!((hdr_mode, native_hdr, shaders, shader_preset.as_str(), shader_presets.len()), (HdrMode::Default, None, false, "", 0));

        // O launcher da v1.11.2 lê a resposta nova: os campos que ele não conhece são ignorados.
        #[derive(Debug, Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum OldReply {
            Options { optimize: bool, #[serde(default)] eq_profile: String },
        }
        let new = serde_json::to_string(&Reply::Options {
            meter: MeterView::Off,
            fps_limit: FpsLimit::Off,
            hdr: None,
            auto_hdr: None,
            auto_hdr_windows: false,
            hdr_on_launch: false,
            audio_out: vec![],
            audio_in: vec![],
            audio_out_id: String::new(),
            audio_in_id: String::new(),
            volume: None,
            muted: false,
            share_mode: ShareMode::Screen,
            replay: ReplayOptions { on: false, secs: 30, target: ShareMode::Screen, resolution: ReplayResolution::Native, hdr: false },
            fullscreenizer: false,
            optimize: true,
            rev: 1,
            invite: None,
            eq_profiles: vec![],
            eq_profile: "FPS".into(),
            hdr_mode: HdrMode::Auto,
            native_hdr: Some(true),
            shaders: true,
            shader_preset: "x".into(),
            shader_presets: vec!["x".into()],
            recording: false,
            recording_target: None,
        })
        .unwrap();
        assert!(matches!(serde_json::from_str::<OldReply>(&new).unwrap(), OldReply::Options { optimize: true, eq_profile } if eq_profile == "FPS"));

        // Uma opção nova vista por quem não a conhece cai em Unknown (não é erro); um modo de HDR que este
        // lado não conhece vira HdrMode::Unknown, que o Prisma recusa com not_supported.
        #[derive(Debug, PartialEq, Deserialize)]
        #[serde(rename_all = "snake_case")]
        enum OldOption {
            Optimize(bool),
            #[serde(untagged)]
            Unknown(serde_json::Value),
        }
        for json in [r#"{"hdr_mode":"prisma"}"#, r#"{"native_hdr":null}"#, r#"{"shaders":true}"#, r#"{"shader_preset":""}"#] {
            assert!(matches!(serde_json::from_str::<OldOption>(json).unwrap(), OldOption::Unknown(_)), "{json}");
        }
        assert_eq!(
            serde_json::from_str::<OptionValue>(r#"{"hdr_mode":"hdr_do_futuro"}"#).unwrap(),
            OptionValue::HdrMode(HdrMode::Unknown)
        );
    }

    #[test]
    fn old_peer_reads_options_as_unknown() {
        // O Prisma 1.0 não conhece `options` nem `set_option`.
        #[derive(Debug, PartialEq, Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum OldRequest {
            SaveReplay,
            #[serde(other)]
            Unknown,
        }
        for json in [
            r#"{"type":"options","exe":"g.exe"}"#,
            r#"{"type":"set_option","option":{"optimize":true}}"#,
            r#"{"type":"share_invite_for_game","exe":"g.exe"}"#,
            r#"{"type":"share_invite_cancel"}"#,
        ] {
            assert_eq!(serde_json::from_str::<OldRequest>(json).unwrap(), OldRequest::Unknown);
        }
    }

    #[test]
    fn watch_guide_and_events_json_shape() {
        let cases: Vec<(Request, &str)> = vec![
            (Request::Watch, r#"{"type":"watch"}"#),
            (Request::LauncherGuide { hold_ms: 1000, overlay_open: true }, r#"{"type":"launcher_guide","hold_ms":1000,"overlay_open":true}"#),
        ];
        for (req, json) in cases {
            assert_eq!(serde_json::to_string(&req).unwrap(), json);
            assert_eq!(serde_json::from_str::<Request>(json).unwrap(), req);
        }
        // Os dois campos podem faltar.
        assert_eq!(
            serde_json::from_str::<Request>(r#"{"type":"launcher_guide"}"#).unwrap(),
            Request::LauncherGuide { hold_ms: 0, overlay_open: false }
        );
        let ev = Reply::OptionsChanged { exe: "g.exe".into() };
        assert_eq!(serde_json::to_string(&ev).unwrap(), r#"{"type":"options_changed","exe":"g.exe"}"#);
        assert!(ev.is_event() && !Reply::Done.is_event());
        // Um launcher antigo lê o aviso como Unknown, e o `Client` dele o pula.
        #[derive(Debug, PartialEq, Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum OldReply {
            Done,
            #[serde(other)]
            Unknown,
        }
        assert_eq!(serde_json::from_str::<OldReply>(r#"{"type":"options_changed","exe":"g.exe"}"#).unwrap(), OldReply::Unknown);
    }

    #[test]
    fn saves_json_shape() {
        let g = SaveGame { name: "Jogo".into(), paths: vec!["%APPDATA%\\Jogo".into()], install_dir: String::new(), steam_appid: 10 };
        let cases: Vec<(Request, &str)> = vec![
            (
                Request::SaveBackup { target: SaveTarget::Game(g.clone()) },
                r#"{"type":"save_backup","target":{"kind":"game","name":"Jogo","paths":["%APPDATA%\\Jogo"],"install_dir":"","steam_appid":10}}"#,
            ),
            (
                Request::SaveSync { target: SaveTarget::Emulator(SaveEmulator { name: "PCSX2".into(), saves: "C:\\m".into(), states: String::new(), version: String::new() }) },
                r#"{"type":"save_sync","target":{"kind":"emulator","name":"PCSX2","saves":"C:\\m","states":""}}"#,
            ),
            (Request::SaveSlots { game: "Jogo".into() }, r#"{"type":"save_slots","game":"Jogo"}"#),
            (Request::SaveConfig { target: None, on: None, keep: Some(5), steam_mode: None, pc: None }, r#"{"type":"save_config","keep":5}"#),
            (Request::SaveConfig { target: None, on: None, keep: None, steam_mode: Some(SteamMode::LauncherOnly), pc: None }, r#"{"type":"save_config","steam_mode":"launcher_only"}"#),
            (Request::SaveConfig { target: None, on: None, keep: None, steam_mode: None, pc: Some("SALA".into()) }, r#"{"type":"save_config","pc":"SALA"}"#),
            (Request::SaveStatus { job: 3 }, r#"{"type":"save_status","job":3}"#),
            (Request::SaveSlotEdit { game: "Jogo".into(), slot: "s.zip".into(), label: Some(String::new()), pinned: None }, r#"{"type":"save_slot_edit","game":"Jogo","slot":"s.zip","label":""}"#),
            (Request::SaveDownload { game: "Jogo".into(), slot: "s.zip".into(), dest: "D".into() }, r#"{"type":"save_download","game":"Jogo","slot":"s.zip","dest":"D"}"#),
            (Request::SaveGames, r#"{"type":"save_games"}"#),
            (Request::SaveSlotsJob { game: "Jogo".into() }, r#"{"type":"save_slots_job","game":"Jogo"}"#),
            (Request::SaveGamesJob, r#"{"type":"save_games_job"}"#),
            (
                Request::BackupUploadPack {
                    slug: "vp".into(),
                    kind: "texturas".into(),
                    pack_path: "C:\\vp.zip".into(),
                    digest_blake3: "abc".into(),
                },
                r#"{"type":"backup_upload_pack","slug":"vp","kind":"texturas","pack_path":"C:\\vp.zip","digest_blake3":"abc"}"#,
            ),
        ];
        for (req, json) in cases {
            assert_eq!(serde_json::to_string(&req).unwrap(), json);
            assert_eq!(serde_json::from_str::<Request>(json).unwrap(), req);
        }
        // O estado vem achatado ao lado do `job`, e volta igual.
        let slot = SaveSlot { name: "2026-11-28 10-00-00 - PC.zip".into(), taken_at: 1, pc: "PC".into(), size: 2, before_restore: false, same_as_local: true, label: Some("Chefe".into()), pinned: true };
        for (st, json) in [
            (SaveState::Busy, r#"{"type":"save_job","job":7,"state":"busy"}"#),
            (SaveState::Failed { code: "drive".into(), reason: "x".into() }, r#"{"type":"save_job","job":7,"state":"failed","code":"drive","reason":"x"}"#),
            (SaveState::Ask { local_changed: 5, slot: slot.clone() }, r#"{"type":"save_job","job":7,"state":"ask","local_changed":5,"slot":{"name":"2026-11-28 10-00-00 - PC.zip","taken_at":1,"pc":"PC","size":2,"before_restore":false,"same_as_local":true,"label":"Chefe","pinned":true}}"#),
            (SaveState::Done { slot: None, files: 2, states: 1, path: None, state_from: None, steam_back: Vec::new(), slots: None, games: None, emulators: None }, r#"{"type":"save_job","job":7,"state":"done","slot":null,"files":2,"states":1}"#),
            (
                SaveState::Done { slot: None, files: 0, states: 0, path: None, state_from: Some(StateFrom { pc: "NOTEBOOK".into(), version: "2.0.2".into() }), steam_back: Vec::new(), slots: None, games: None, emulators: None },
                r#"{"type":"save_job","job":7,"state":"done","slot":null,"files":0,"states":0,"state_from":{"pc":"NOTEBOOK","version":"2.0.2"}}"#,
            ),
            (SaveState::Done { slot: None, files: 1, states: 0, path: Some("D/J - s.zip".into()), state_from: None, steam_back: Vec::new(), slots: None, games: None, emulators: None }, r#"{"type":"save_job","job":7,"state":"done","slot":null,"files":1,"states":0,"path":"D/J - s.zip"}"#),
            (SaveState::Done { slot: None, files: 0, states: 0, path: None, state_from: None, steam_back: vec!["save_r0.sav".into()], slots: None, games: None, emulators: None }, r#"{"type":"save_job","job":7,"state":"done","slot":null,"files":0,"states":0,"steam_back":["save_r0.sav"]}"#),
            (
                SaveState::Done { slot: None, files: 0, states: 0, path: None, state_from: None, steam_back: Vec::new(), slots: Some(vec![slot.clone()]), games: None, emulators: None },
                r#"{"type":"save_job","job":7,"state":"done","slot":null,"files":0,"states":0,"slots":[{"name":"2026-11-28 10-00-00 - PC.zip","taken_at":1,"pc":"PC","size":2,"before_restore":false,"same_as_local":true,"label":"Chefe","pinned":true}]}"#,
            ),
            (
                SaveState::Done { slot: None, files: 0, states: 0, path: None, state_from: None, steam_back: Vec::new(), slots: Some(Vec::new()), games: None, emulators: None },
                r#"{"type":"save_job","job":7,"state":"done","slot":null,"files":0,"states":0,"slots":[]}"#,
            ),
            (
                SaveState::Done { slot: None, files: 0, states: 0, path: None, state_from: None, steam_back: Vec::new(), slots: None, games: Some(vec!["Jogo".into()]), emulators: Some(vec!["PCSX2".into()]) },
                r#"{"type":"save_job","job":7,"state":"done","slot":null,"files":0,"states":0,"games":["Jogo"],"emulators":["PCSX2"]}"#,
            ),
            (
                SaveState::Done { slot: None, files: 0, states: 0, path: None, state_from: None, steam_back: Vec::new(), slots: None, games: Some(Vec::new()), emulators: Some(Vec::new()) },
                r#"{"type":"save_job","job":7,"state":"done","slot":null,"files":0,"states":0,"games":[],"emulators":[]}"#,
            ),
        ] {
            let r = Reply::SaveJob { job: 7, state: st.clone() };
            assert_eq!(serde_json::to_string(&r).unwrap(), json);
            match serde_json::from_str::<Reply>(json).unwrap() {
                Reply::SaveJob { job: 7, state } => assert_eq!(state, st),
                _ => panic!("{json}"),
            }
            let b = Reply::BackupJob { job: 7, state: st.clone() };
            let b_json = json.replacen(r#""type":"save_job""#, r#""type":"backup_job""#, 1);
            assert_eq!(serde_json::to_string(&b).unwrap(), b_json);
            match serde_json::from_str::<Reply>(&b_json).unwrap() {
                Reply::BackupJob { job: 7, state } => assert_eq!(state, st),
                _ => panic!("{b_json}"),
            }
        }
        // Retrocompatibilidade: Done antigo sem `slots`/`games`/`emulators` lê como None, e par antigo
        // ignora os campos novos e lê os pedidos novos como Unknown.
        match serde_json::from_str::<Reply>(r#"{"type":"save_job","job":4,"state":"done","slot":null,"files":0,"states":0}"#).unwrap() {
            Reply::SaveJob { job: 4, state: SaveState::Done { slots, games, emulators, .. } } => {
                assert_eq!((slots, games, emulators), (None, None, None));
            }
            other => panic!("{other:?}"),
        }
        #[derive(Debug, PartialEq, Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum OldRequest {
            SaveGames,
            #[serde(other)]
            Unknown,
        }
        for json in [r#"{"type":"save_slots_job","game":"Jogo"}"#, r#"{"type":"save_games_job"}"#] {
            assert_eq!(serde_json::from_str::<OldRequest>(json).unwrap(), OldRequest::Unknown);
        }
        #[derive(Debug, PartialEq, Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum OldReply {
            SaveJob { job: u64, state: String, #[serde(default)] files: u32 },
            #[serde(other)]
            Unknown,
        }
        assert_eq!(
            serde_json::from_str::<OldReply>(r#"{"type":"save_job","job":7,"state":"done","slot":null,"files":0,"states":0,"slots":[],"games":["A"],"emulators":["B"]}"#).unwrap(),
            OldReply::SaveJob { job: 7, state: "done".into(), files: 0 }
        );
        // Estado novo que este lado não conhece: Unknown.
        match serde_json::from_str::<Reply>(r#"{"type":"save_job","job":1,"state":"paused"}"#).unwrap() {
            Reply::SaveJob { state, .. } => assert_eq!(state, SaveState::Unknown),
            _ => panic!(),
        }
    }

    #[test]
    fn new_pages_parse() {
        for (name, page) in [
            ("energy", Page::Energy),
            ("fullscreen", Page::Fullscreen),
            ("sound", Page::Sound),
            ("hdr", Page::Hdr),
            ("nvidia", Page::Nvidia),
            ("capture", Page::Capture),
            ("controllers", Page::Controllers),
            ("backup", Page::Backup),
            ("shaders", Page::Shaders),
        ] {
            let r: Request = serde_json::from_str(&format!(r#"{{"type":"open_page","page":"{name}"}}"#)).unwrap();
            assert_eq!(r, Request::OpenPage { page });
        }
    }

    #[test]
    fn unknown_page_reads_as_unknown() {
        let r: Request = serde_json::from_str(r#"{"type":"open_page","page":"stats"}"#).unwrap();
        assert_eq!(
            r,
            Request::OpenPage {
                page: Page::Unknown
            }
        );
    }

    #[test]
    fn extra_fields_are_ignored() {
        let r: Request =
            serde_json::from_str(r#"{"type":"game_stopped","pid":5,"extra":true}"#).unwrap();
        assert_eq!(r, Request::GameStopped { pid: 5 });
    }

    #[test]
    fn capabilities_has() {
        let c = Capabilities {
            protocol: 1,
            app_version: "x".into(),
            caps: vec!["page.meter".into(), "foo".into()],
        };
        assert!(c.has("page.meter"));
        assert!(!c.has("save_replay"));
    }

    #[test]
    fn files_round_trip_and_compat() {
        let reqs = [
            Request::FilesStatus,
            Request::FilesSetActive { on: true },
            Request::FilesAdd {
                paths: vec![r"C:\Temp\a.zip".into()],
            },
            Request::FilesRemove { id: 7 },
            Request::FilesDownload {
                peer_id: "ab".repeat(32),
                share_id: 9,
                dest: Some(r"D:\Recebidos".into()),
            },
            Request::FilesDownload {
                peer_id: "cd".repeat(32),
                share_id: 10,
                dest: None,
            },
            Request::FilesCancel { transfer_id: 42 },
        ];
        for req in &reqs {
            let json = serde_json::to_string(req).unwrap();
            assert_eq!(serde_json::from_str::<Request>(&json).unwrap(), *req);
        }
        let status = Reply::FilesStatus {
            active: true,
            peers: vec![FilePeer {
                id: "local".into(),
                name: "Meu-PC".into(),
                online: true,
                in_session: false,
                role: "Este PC".into(),
                route: String::new(),
                allowed: true,
                items: vec![FileItem {
                    id: 1,
                    name: "mods".into(),
                    is_dir: true,
                    bytes: 4096,
                    file_count: 3,
                }],
            }],
            transfers: vec![FileTransfer {
                id: 42,
                peer_id: "ab".repeat(32),
                share_id: 9,
                name: "pack.zip".into(),
                upload: false,
                state: FileTransferState::Running,
                done_bytes: 1024,
                total_bytes: 2048,
                rate_bps: 512,
                dest: None,
                error: None,
            }],
        };
        let s_json = serde_json::to_string(&status).unwrap();
        assert_eq!(serde_json::from_str::<Reply>(&s_json).unwrap(), status);

        let started = Reply::FileTransferStarted { transfer_id: 42 };
        let st_json = serde_json::to_string(&started).unwrap();
        assert_eq!(serde_json::from_str::<Reply>(&st_json).unwrap(), started);
        assert!(!started.is_event());

        assert!(Reply::FilesChanged.is_event());
        assert_eq!(serde_json::from_str::<Reply>(r#"{"type":"files_changed"}"#).unwrap(), Reply::FilesChanged);

        // Estado desconhecido cai em Unknown e par antigo ignora variants novas.
        let st: FileTransferState = serde_json::from_str(r#""paused""#).unwrap();
        assert_eq!(st, FileTransferState::Unknown);
        #[derive(Debug, PartialEq, Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum OldReq {
            Watch,
            #[serde(other)]
            Unknown,
        }
        assert_eq!(serde_json::from_str::<OldReq>(r#"{"type":"files_status"}"#).unwrap(), OldReq::Unknown);
    }

    #[test]
    fn files_status_fitted_stays_under_max_frame() {
        let mut peers = Vec::new();
        for p in 0..8 {
            let items = (0..400)
                .map(|i| FileItem {
                    id: i,
                    name: format!("arquivo_muito_longo_para_encher_o_quadro_{p}_{i}.bin"),
                    is_dir: i % 5 == 0,
                    bytes: 1024 * i,
                    file_count: 1,
                })
                .collect();
            peers.push(FilePeer {
                id: format!("{p:064x}"),
                name: format!("PC-{p}"),
                online: true,
                in_session: true,
                role: "Visitante".into(),
                route: "direto".into(),
                allowed: true,
                items,
            });
        }
        let transfers = (0..400)
            .map(|i| FileTransfer {
                id: i,
                peer_id: "00".repeat(32),
                share_id: i,
                name: format!("transferencia_longa_{i}.iso"),
                upload: i % 2 == 0,
                state: if i == 399 { FileTransferState::Running } else { FileTransferState::Done },
                done_bytes: 10,
                total_bytes: 20,
                rate_bps: 100,
                dest: Some(r"C:\Users\Teste\Downloads\Prisma\Subpasta".into()),
                error: None,
            })
            .collect();
        let fitted = Reply::files_status_fitted(true, peers, transfers);
        let raw = serde_json::to_vec(&fitted).unwrap();
        assert!(raw.len() <= crate::MAX_FRAME as usize, "excedeu MAX_FRAME: {}", raw.len());
        let mut wire = Vec::new();
        crate::frame::write_frame(&mut wire, &fitted).unwrap();
        match &fitted {
            Reply::FilesStatus { transfers, .. } => {
                // Transferência ativa e concluídas mais recentes preservadas ao truncar.
                assert!(transfers.iter().any(|t| t.state == FileTransferState::Running));
                assert!(transfers.iter().any(|t| t.id == 398));
            }
            other => panic!("{other:?}"),
        }
    }
}

//! Catálogo curado de ajustes do Windows e diário de reversão.
//! Regra central: capturar o valor real antes de escrever, inclusive "não existia",
//! e só desfazer se ninguém mexeu depois. Nunca toca em atualização, antivírus, UAC,
//! Integridade da Memória ou plataforma de virtualização.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use windows::core::*;
use windows::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS};
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE,
    KEY_READ, KEY_WOW64_64KEY, REG_SZ,
};
use windows::Win32::System::Services::*;

use super::reg::{self, Hive};

const CDM: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\ContentDeliveryManager";
const ADV: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced";
const APPX_USER_KEY: &str = "Software\\Classes\\Local Settings\\Software\\Microsoft\\Windows\\CurrentVersion\\AppModel\\Repository\\Packages";
const APPX_ALL_USERS_KEY: &str = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Appx\\AppxAllUserStore\\Applications";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Act {
    /// Valor DWORD no registro.
    Dw(Hive, &'static str, &'static str, u32),
    /// Valor texto (`REG_SZ`, UTF-16) no registro.
    Sz(Hive, &'static str, &'static str, &'static str),
    /// Chave CLSID em HKCU com subchave `InprocServer32` e valor padrão `""`.
    ClsidEmpty(&'static str),
    /// Tipo de início de serviço: 3 manual, 4 desativado.
    Svc(&'static str, u32),
    /// Pacote Appx, para este usuário e para contas novas.
    App(&'static str),
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Class {
    /// Reversível na hora.
    R1,
    /// Reversível com reinício.
    R2,
    /// Reinstalável pela Loja; pode falhar.
    R3,
}

pub struct Tweak {
    pub id: &'static str,
    pub title: &'static str,
    pub note: &'static str,
    pub class: Class,
    /// Perfis em que vem marcado: J jogo, D desenvolvimento, P privacidade.
    pub base: &'static str,
    /// Perfis em que aparece desmarcado.
    pub opt: &'static str,
    pub subjective: bool,
    pub acts: &'static [Act],
}

use Act::*;
use Class::*;
use Hive::{Machine as M, User as U};

pub const CATALOG: &[Tweak] = &[
    Tweak {
        id: "diag",
        title: "Dados de diagnóstico no mínimo do Pro",
        note: "Fica em Necessários. Desligar por completo não existe no Pro.",
        class: R1, base: "JDP", opt: "", subjective: false,
        acts: &[Dw(M, "SOFTWARE\\Policies\\Microsoft\\Windows\\DataCollection", "AllowTelemetry", 1)],
    },
    Tweak {
        id: "ads",
        title: "Sem ID de publicidade e experiências personalizadas",
        note: "Consenso entre as seis ferramentas analisadas.",
        class: R1, base: "JDP", opt: "", subjective: false,
        acts: &[
            Dw(M, "SOFTWARE\\Policies\\Microsoft\\Windows\\AdvertisingInfo", "DisabledByGroupPolicy", 1),
            Dw(U, "Software\\Microsoft\\Windows\\CurrentVersion\\AdvertisingInfo", "Enabled", 0),
            Dw(U, "Software\\Microsoft\\Windows\\CurrentVersion\\Privacy", "TailoredExperiencesWithDiagnosticDataEnabled", 0),
        ],
    },
    Tweak {
        id: "suggest",
        title: "Sem conteúdo sugerido e instalação silenciosa de apps",
        note: "Só para este usuário: as políticas equivalentes não valem no Pro.",
        class: R1, base: "JDP", opt: "", subjective: false,
        acts: &[
            Dw(U, CDM, "SilentInstalledAppsEnabled", 0),
            Dw(U, CDM, "SystemPaneSuggestionsEnabled", 0),
            Dw(U, CDM, "SoftLandingEnabled", 0),
            Dw(U, CDM, "SubscribedContent-338388Enabled", 0),
            Dw(U, CDM, "SubscribedContent-338389Enabled", 0),
            Dw(U, CDM, "SubscribedContent-338393Enabled", 0),
            Dw(U, CDM, "SubscribedContent-353694Enabled", 0),
            Dw(U, CDM, "SubscribedContent-353696Enabled", 0),
        ],
    },
    Tweak {
        id: "search",
        title: "Pesquisa sem destaques, nuvem e localização",
        note: "Não desliga o Bing por inteiro: essa opção não existe no Pro.",
        class: R1, base: "JDP", opt: "", subjective: false,
        acts: &[
            Dw(M, "SOFTWARE\\Policies\\Microsoft\\Windows\\Windows Search", "AllowCloudSearch", 0),
            Dw(M, "SOFTWARE\\Policies\\Microsoft\\Windows\\Windows Search", "AllowSearchToUseLocation", 0),
            Dw(M, "SOFTWARE\\Policies\\Microsoft\\Windows\\Windows Search", "EnableDynamicContentInWSB", 0),
        ],
    },
    Tweak {
        id: "widgets",
        title: "Widgets desligados",
        note: "Tira o painel de notícias.",
        class: R1, base: "JDP", opt: "", subjective: false,
        acts: &[Dw(M, "SOFTWARE\\Policies\\Microsoft\\Dsh", "AllowNewsAndInterests", 0)],
    },
    Tweak {
        id: "peers",
        title: "Atualizações sem compartilhar com outros PCs",
        note: "O Windows continua baixando normalmente da Microsoft.",
        class: R1, base: "JDP", opt: "", subjective: false,
        acts: &[Dw(M, "SOFTWARE\\Policies\\Microsoft\\Windows\\DeliveryOptimization", "DODownloadMode", 99)],
    },
    Tweak {
        id: "feedback",
        title: "Sem pedidos de feedback e com menos relatórios",
        note: "Baixo impacto.",
        class: R1, base: "JDP", opt: "", subjective: false,
        acts: &[
            Dw(M, "SOFTWARE\\Policies\\Microsoft\\Windows\\DataCollection", "DoNotShowFeedbackNotifications", 1),
            Dw(M, "SOFTWARE\\Policies\\Microsoft\\Windows\\DataCollection", "LimitDumpCollection", 1),
            Dw(M, "SOFTWARE\\Policies\\Microsoft\\Windows\\DataCollection", "LimitDiagnosticLogCollection", 1),
        ],
    },
    Tweak {
        id: "maps",
        title: "Serviço de mapas abre só quando precisar",
        note: "O único serviço automático que vale mudar.",
        class: R1, base: "JDP", opt: "", subjective: false,
        acts: &[Svc("MapsBroker", 3)],
    },
    Tweak {
        id: "activity",
        title: "Sem publicar histórico de atividades",
        note: "Mantém o histórico da área de transferência funcionando.",
        class: R1, base: "P", opt: "JD", subjective: false,
        acts: &[
            Dw(M, "SOFTWARE\\Policies\\Microsoft\\Windows\\System", "PublishUserActivities", 0),
            Dw(M, "SOFTWARE\\Policies\\Microsoft\\Windows\\System", "UploadUserActivities", 0),
        ],
    },
    Tweak {
        id: "clipboard",
        title: "Área de transferência sem nuvem",
        note: "Copiar e colar entre aparelhos para de funcionar.",
        class: R1, base: "P", opt: "", subjective: false,
        acts: &[Dw(M, "SOFTWARE\\Policies\\Microsoft\\Windows\\System", "AllowCrossDeviceClipboard", 0)],
    },
    Tweak {
        id: "startrec",
        title: "Menu Iniciar sem recomendações",
        note: "Questão de gosto.",
        class: R1, base: "P", opt: "JD", subjective: true,
        acts: &[Dw(U, ADV, "Start_TrackDocs", 0), Dw(U, ADV, "Start_IrisRecommendations", 0)],
    },
    Tweak {
        id: "ai",
        title: "IA do Windows desligada onde a política vale",
        note: "Paint e análise de dados. O Recall só roda em PCs com NPU.",
        class: R1, base: "P", opt: "JD", subjective: true,
        acts: &[
            Dw(U, "Software\\Policies\\Microsoft\\Windows\\WindowsAI", "DisableAIDataAnalysis", 1),
            Dw(M, "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Policies\\Paint", "DisableImageCreator", 1),
        ],
    },
    Tweak {
        id: "diagtrack",
        title: "Parar o serviço de telemetria",
        note: "Opcional e com aviso: há relatos de efeito em conquistas do Xbox.",
        class: R1, base: "", opt: "P", subjective: false,
        acts: &[Svc("DiagTrack", 3)],
    },
    Tweak {
        id: "dvr",
        title: "Sem gravação em segundo plano do Game Bar",
        note: "Sem ganho medido. Só evita que o Windows grave os últimos segundos.",
        class: R1, base: "", opt: "J", subjective: true,
        acts: &[Dw(U, "Software\\Microsoft\\Windows\\CurrentVersion\\GameDVR", "HistoricalCaptureEnabled", 0)],
    },
    Tweak {
        id: "longpaths",
        title: "Caminhos de arquivo longos",
        note: "Evita erros em projetos grandes. Pode pedir reinício.",
        class: R2, base: "D", opt: "", subjective: false,
        acts: &[Dw(M, "SYSTEM\\CurrentControlSet\\Control\\FileSystem", "LongPathsEnabled", 1)],
    },
    Tweak {
        id: "devmode",
        title: "Modo Desenvolvedor",
        note: "Permite instalar pacotes de teste e criar links sem administrador.",
        class: R1, base: "", opt: "D", subjective: false,
        acts: &[Dw(M, "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\AppModelUnlock", "AllowDevelopmentWithoutDevLicense", 1)],
    },
    Tweak {
        id: "ext",
        title: "Mostrar extensões de arquivo",
        note: "Conveniência, e ajuda a notar arquivos disfarçados.",
        class: R1, base: "D", opt: "JP", subjective: true,
        acts: &[Dw(U, ADV, "HideFileExt", 0)],
    },
    Tweak {
        id: "endtask",
        title: "Finalizar tarefa na barra de tarefas",
        note: "Conveniência.",
        class: R1, base: "", opt: "JDP", subjective: true,
        acts: &[Dw(U, "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced\\TaskbarDeveloperSettings", "TaskbarEndTask", 1)],
    },
    Tweak {
        id: "apps",
        title: "Remover apps que quase ninguém usa",
        note: "Notícias, Clima, Solitaire, Clipchamp, Feedback, Office Hub, To Do e Power Automate.",
        class: R3, base: "P", opt: "JD", subjective: false,
        acts: &[
            App("Microsoft.BingNews"),
            App("Microsoft.BingWeather"),
            App("Microsoft.MicrosoftSolitaireCollection"),
            App("Clipchamp.Clipchamp"),
            App("Microsoft.WindowsFeedbackHub"),
            App("Microsoft.MicrosoftOfficeHub"),
            App("Microsoft.Todos"),
            App("Microsoft.PowerAutomateDesktop"),
        ],
    },
    Tweak {
        id: "apps2",
        title: "Remover Notas, Alarmes e Gravador",
        note: "Consenso entre ferramentas, mas muita gente usa.",
        class: R3, base: "", opt: "JDP", subjective: true,
        acts: &[
            App("Microsoft.MicrosoftStickyNotes"),
            App("Microsoft.WindowsAlarms"),
            App("Microsoft.WindowsSoundRecorder"),
        ],
    },
    Tweak {
        id: "copilot",
        title: "Remover o app Copilot",
        note: "Só o app. A Microsoft não oferece política clara para o Pro.",
        class: R3, base: "", opt: "JDP", subjective: true,
        acts: &[App("Microsoft.Copilot")],
    },
    Tweak {
        id: "recall",
        title: "Bloquear Windows Recall e análise de tela por IA",
        note: "Desliga snapshots do Recall e análise de tela por política em HKLM e HKCU.",
        class: R1, base: "P", opt: "JD", subjective: false,
        acts: &[
            Dw(M, "SOFTWARE\\Policies\\Microsoft\\Windows\\WindowsAI", "DisableAIDataAnalysis", 1),
            Dw(M, "SOFTWARE\\Policies\\Microsoft\\Windows\\WindowsAI", "AllowRecallEnablement", 0),
            Dw(U, "Software\\Policies\\Microsoft\\Windows\\WindowsAI", "DisableAIDataAnalysis", 1),
            Dw(U, "Software\\Policies\\Microsoft\\Windows\\WindowsAI", "AllowRecallEnablement", 0),
        ],
    },
    Tweak {
        id: "copilot_off",
        title: "Desativar integração do Copilot na barra e no sistema",
        note: "Política oficial que oculta e bloqueia o Copilot integrado no Windows.",
        class: R1, base: "P", opt: "JD", subjective: true,
        acts: &[
            Dw(M, "SOFTWARE\\Policies\\Microsoft\\Windows\\WindowsCopilot", "TurnOffWindowsCopilot", 1),
            Dw(U, "Software\\Policies\\Microsoft\\Windows\\WindowsCopilot", "TurnOffWindowsCopilot", 1),
        ],
    },
    Tweak {
        id: "bing_start",
        title: "Menu Iniciar sem busca web do Bing",
        note: "Desliga sugestões da internet na caixa de pesquisa do Menu Iniciar.",
        class: R1, base: "P", opt: "JD", subjective: true,
        acts: &[Dw(U, "Software\\Policies\\Microsoft\\Windows\\Explorer", "DisableSearchBoxSuggestions", 1)],
    },
    Tweak {
        id: "classic_ctx",
        title: "Menu de botão direito clássico completo",
        note: "Restaura o menu clássico do Windows 10. Reiniciar o Explorer ou encerrar a sessão aplica na hora.",
        class: R1, base: "", opt: "JDP", subjective: true,
        acts: &[ClsidEmpty("{86ca1aa0-34aa-4e8b-a509-50c905bae2a2}")],
    },
    Tweak {
        id: "lock_ads",
        title: "Tela de bloqueio e Configurações sem dicas e anúncios",
        note: "Remove dicas promocionais na tela de bloqueio e sugestões nas Configurações.",
        class: R1, base: "JDP", opt: "", subjective: false,
        acts: &[
            Dw(U, CDM, "RotatingLockScreenOverlayEnabled", 0),
            Dw(U, CDM, "SubscribedContent-338387Enabled", 0),
            Dw(U, CDM, "SubscribedContent-310093Enabled", 0),
        ],
    },
    Tweak {
        id: "mouse_1to1",
        title: "Mouse 1:1 sem aceleração do ponteiro (Enhance Pointer Precision)",
        note: "Desativa a curva de aceleração do Windows. Pede reiniciar a sessão para aplicar.",
        class: R2, base: "", opt: "J", subjective: true,
        acts: &[
            Sz(U, "Control Panel\\Mouse", "MouseSpeed", "0"),
            Sz(U, "Control Panel\\Mouse", "MouseThreshold1", "0"),
            Sz(U, "Control Panel\\Mouse", "MouseThreshold2", "0"),
        ],
    },
];

/// Pacotes que o Prisma recusa remover, seja qual for o pedido.
const NEVER_REMOVE: &[&str] = &[
    "microsoft.windowsstore",
    "microsoft.storepurchaseapp",
    "microsoft.desktopappinstaller",
    "microsoft.sechealthui",
    "microsoft.gamingservices",
    "microsoft.xboxidentityprovider",
    "microsoft.xbox.tcui",
    "microsoft.xboxgamingoverlay",
    "microsoft.gamingapp",
    "microsoft.windowshdrcalibration",
    "microsoft.vclibs",
    "microsoft.net.native",
    "microsoft.ui.xaml",
    "microsoft.windows.photos",
    "microsoft.paint",
    "microsoft.windowsnotepad",
    "microsoft.windowscalculator",
    "microsoft.windowsterminal",
];

pub fn may_remove(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    !NEVER_REMOVE.iter().any(|n| low.starts_with(n))
}

/// O que ficou de fora, e por quê. Faz parte do produto: recusar também é informar.
pub const LEFT_OUT: &[(&str, &str, &str)] = &[
    ("Integridade da Memória desligada", "6% de FPS em 720p e cerca de 2% em 4K, mas tira uma proteção real do kernel. A escolha fica na tela oficial do Windows.", "Medido"),
    ("Ferramentas de timer", "Desde 2020 o Windows não muda a resolução de outros programas.", "Documentado"),
    ("Limpadores de RAM", "Sem ganho medido; a purga repetida causou travadas com 32 GB.", "Relatos"),
    ("Planos Ultimate e Bitsum", "Sem teste independente em Ryzen 5000.", "Sem dados"),
    ("Nagle, TcpAckFrequency", "Jogos modernos usam UDP nos dados críticos.", "Relatos"),
    ("NetworkThrottlingIndex", "Não melhora, e a latência de rede subiu ao desligar.", "Medido"),
    ("SystemResponsiveness, prioridade Games", "Nenhum jogo foi visto usando; o valor 100 impediu o serviço de iniciar.", "Medido"),
    ("Modo MSI, isolar núcleos, afinidade", "Pouco ou nada, e um jogo ficou injogável.", "Relatos"),
    ("Listas de serviços em massa", "Quebraram Bluetooth; as ferramentas sérias recuaram disso.", "Documentado"),
    ("Limiar de svchost", "Travou serviços do Xbox; dois projetos removeram.", "Documentado"),
    ("AllowExperimentation", "Bloqueia correções automáticas de problemas da Microsoft.", "Documentado"),
    ("Pagefile desligado", "Um PC de 32 GB chegou a usar 39 GB de memória reservada.", "Documentado"),
    ("Bloquear atualizações", "A Microsoft recomenda contra, e há relatos de quebra.", "Documentado"),
    ("Defender, UAC, SmartScreen", "Reduzem segurança, sem ganho.", "Documentado"),
    ("Virtualização desligada", "Derruba o WSL e outras máquinas virtuais.", "Documentado"),
    ("Remover Edge ou Loja", "Sem reversão confiável.", "Documentado"),
];

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub tweak: String,
    /// Texto que identifica o alvo: `reg|HKLM|chave|nome`, `svc|nome` ou `app|nome`.
    pub target: String,
    /// Valor antes, em texto; `-` quando não existia.
    pub before: String,
    pub after: String,
}

fn journal_path() -> PathBuf {
    crate::config::data_dir().join("diario.txt")
}

pub fn load_journal() -> Vec<Entry> {
    let Ok(t) = std::fs::read_to_string(journal_path()) else { return Vec::new() };
    t.lines()
        .filter_map(|l| {
            let p: Vec<&str> = l.split('\t').collect();
            (p.len() == 4).then(|| Entry { tweak: p[0].into(), target: p[1].into(), before: p[2].into(), after: p[3].into() })
        })
        .collect()
}

#[cfg(not(test))]
fn save_journal(list: &[Entry]) {
    let mut s = String::new();
    for e in list {
        s.push_str(&format!("{}\t{}\t{}\t{}\n", e.tweak, e.target, e.before, e.after));
    }
    let _ = std::fs::create_dir_all(crate::config::data_dir());
    if let Err(e) = crate::config::write_safe(&journal_path(), s) {
        crate::config::log(&format!("o diário dos ajustes não gravou ({e}): desfazer pode ficar incompleto"));
    }
}

#[cfg(test)]
fn save_journal(_list: &[Entry]) {}

fn hex(b: &[u8]) -> String {
    b.iter().map(|v| format!("{v:02x}")).collect()
}

fn unhex(s: &str) -> Vec<u8> {
    s.as_bytes()
        .chunks_exact(2)
        .filter_map(|c| std::str::from_utf8(c).ok().and_then(|x| u8::from_str_radix(x, 16).ok()))
        .collect()
}

fn utf16_sz_bytes(s: &str) -> Vec<u8> {
    s.encode_utf16().chain(std::iter::once(0u16)).flat_map(|u| u.to_le_bytes()).collect()
}

fn decode_utf16_sz(b: &[u8]) -> String {
    let w: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    let end = w.iter().position(|c| *c == 0).unwrap_or(w.len());
    String::from_utf16_lossy(&w[..end])
}

fn valid_clsid(clsid: &str) -> bool {
    clsid.len() >= 3
        && clsid.starts_with('{')
        && clsid.ends_with('}')
        && clsid[1..clsid.len() - 1].bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn clsid_key(clsid: &str) -> String {
    format!("Software\\Classes\\CLSID\\{clsid}")
}

fn clsid_inproc_key(clsid: &str) -> String {
    format!("Software\\Classes\\CLSID\\{clsid}\\InprocServer32")
}

fn clsid_state(clsid: &str) -> String {
    if !reg::exists(Hive::User, &clsid_key(clsid)) {
        return "-".to_string();
    }
    match reg::read(Hive::User, &clsid_inproc_key(clsid), "") {
        Some((t, b)) if t == REG_SZ.0 && decode_utf16_sz(&b).is_empty() => "empty".to_string(),
        _ => "present".to_string(),
    }
}

fn reg_state(h: Hive, key: &str, name: &str) -> String {
    match reg::read(h, key, name) {
        Some((t, b)) => format!("{t}:{}", hex(&b)),
        None => "-".to_string(),
    }
}

fn svc_key(name: &str) -> String {
    format!("SYSTEM\\CurrentControlSet\\Services\\{name}")
}

fn svc_state(name: &str) -> String {
    match reg::dword(Hive::Machine, &svc_key(name), "Start") {
        Some(v) => {
            let d = reg::dword(Hive::Machine, &svc_key(name), "DelayedAutostart").unwrap_or(0);
            format!("{v}:{d}")
        }
        None => "-".to_string(),
    }
}

/// Insere ou atualiza a entrada do diário por `(tweak, target)`: herda o `before` original mais
/// antigo já gravado para esse `target` (mesmo entre ajustes que compartilham a mesma chave, como
/// `ai` e `recall`) e deduplica apenas entradas repetidas do mesmo `(tweak, target)`.
fn upsert_journal(journal: &mut Vec<Entry>, tweak: &str, target: String, before: String, after: String) {
    let baseline = journal
        .iter()
        .find(|e| e.target.eq_ignore_ascii_case(&target))
        .map(|e| e.before.clone())
        .unwrap_or(before);
    let mut updated = false;
    journal.retain_mut(|e| {
        if e.tweak == tweak && e.target.eq_ignore_ascii_case(&target) {
            if !updated {
                e.target = target.clone();
                e.before = baseline.clone();
                e.after = after.clone();
                updated = true;
                true
            } else {
                false
            }
        } else {
            true
        }
    });
    if !updated {
        journal.push(Entry { tweak: tweak.into(), target, before: baseline, after });
    }
}

fn set_service(name: &str, start: u32, delayed: bool) -> bool {
    unsafe {
        let Ok(scm) = OpenSCManagerW(None, None, SC_MANAGER_CONNECT) else { return false };
        let mut ok = false;
        if let Ok(h) = OpenServiceW(scm, &HSTRING::from(name), SERVICE_CHANGE_CONFIG) {
            ok = ChangeServiceConfigW(
                h,
                ENUM_SERVICE_TYPE(SERVICE_NO_CHANGE),
                SERVICE_START_TYPE(start),
                SERVICE_ERROR(SERVICE_NO_CHANGE),
                None,
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .is_ok();
            if ok && start == 2 {
                let info = SERVICE_DELAYED_AUTO_START_INFO { fDelayedAutostart: delayed.into() };
                let _ = ChangeServiceConfig2W(h, SERVICE_CONFIG_DELAYED_AUTO_START_INFO, Some(&info as *const _ as *const _));
            }
            let _ = CloseServiceHandle(h);
        }
        let _ = CloseServiceHandle(scm);
        ok
    }
}

fn powershell(cmd: &str) -> Option<String> {
    use std::io::Read;
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use std::process::Stdio;
    use std::sync::mpsc;
    use std::time::Duration;
    use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::WaitForSingleObject;

    const MAX_OUT: usize = 2 * 1024 * 1024;
    let mut child = std::process::Command::new(crate::sys::system_tool("powershell"))
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", cmd])
        .creation_flags(0x0800_0000)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(1);
    let _ = std::thread::Builder::new().name("tw-ps-out".into()).spawn(move || {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 8192];
        loop {
            match stdout.read(&mut tmp) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if buf.len() < MAX_OUT {
                        let take = n.min(MAX_OUT - buf.len());
                        buf.extend_from_slice(&tmp[..take]);
                    }
                }
            }
        }
        let _ = tx.send(buf);
    });
    let wait = unsafe { WaitForSingleObject(HANDLE(child.as_raw_handle()), 45_000) };
    if wait != WAIT_OBJECT_0 {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    }
    let _ = child.wait();
    let buf = rx.recv_timeout(Duration::from_millis(250)).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

/// Extrai o nome lógico do pacote a partir de um PackageFullName do registro
/// (ex.: `Microsoft.BingNews_4.54.22741.0_x64__8wekyb3d8bbwe` -> `Microsoft.BingNews`).
fn parse_appx_package_name(full_name: &str) -> Option<&str> {
    let (name, rest) = full_name.split_once('_')?;
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-')) {
        return None;
    }
    let (ver, tail) = rest.split_once('_')?;
    if ver.is_empty()
        || tail.is_empty()
        || !ver.as_bytes()[0].is_ascii_digit()
        || !ver.bytes().all(|b| b.is_ascii_digit() || b == b'.')
    {
        return None;
    }
    Some(name)
}

/// Enumera nomes de pacotes Appx direto no registro (< 1 ms, sem abrir PowerShell).
fn enum_appx_registry(root: HKEY, subkey: &str, wow64: bool) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let k = super::wide(subkey);
    let access = if wow64 { KEY_READ | KEY_WOW64_64KEY } else { KEY_READ };
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(root, PCWSTR(k.as_ptr()), None, access, &mut hkey) != ERROR_SUCCESS {
            return None;
        }
        let mut idx = 0u32;
        let mut buf = [0u16; 260];
        loop {
            let mut len = buf.len() as u32;
            let r = RegEnumKeyExW(hkey, idx, Some(PWSTR(buf.as_mut_ptr())), &mut len, None, None, None, None);
            if r == ERROR_MORE_DATA {
                idx += 1;
                continue;
            }
            if r != ERROR_SUCCESS {
                break;
            }
            let full = String::from_utf16_lossy(&buf[..len as usize]);
            if let Some(name) = parse_appx_package_name(&full) {
                if seen.insert(name.to_ascii_lowercase()) {
                    out.push(name.to_string());
                }
            }
            idx += 1;
        }
        let _ = RegCloseKey(hkey);
    }
    Some(out)
}

/// Consulta nativa e instantânea (< 1 ms) dos pacotes Appx instalados para este usuário.
/// Devolve `None` se a chave do registro não estiver disponível ou vier vazia.
pub fn installed_apps_native() -> Option<Vec<String>> {
    enum_appx_registry(HKEY_CURRENT_USER, APPX_USER_KEY, false).filter(|v| !v.is_empty())
}

/// Nomes dos pacotes instalados para este usuário.
pub fn installed_apps() -> Vec<String> {
    if let Some(list) = installed_apps_native() {
        return list;
    }
    let mut seen = HashSet::new();
    powershell("(Get-AppxPackage).Name")
        .unwrap_or_default()
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty() && seen.insert(l.to_ascii_lowercase()))
        .map(str::to_string)
        .collect()
}

fn valid_app_name(name: &str) -> bool {
    !name.is_empty()
        && may_remove(name)
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Remove todos os pacotes Appx válidos de um ajuste numa única sessão PowerShell.
fn remove_apps_batch(names: &[&str]) -> HashMap<String, bool> {
    let mut results = HashMap::new();
    let mut valid: Vec<&str> = Vec::new();
    for &n in names {
        let key = n.to_ascii_lowercase();
        if !valid_app_name(n) {
            results.insert(key, false);
        } else if !results.contains_key(&key) {
            results.insert(key, false);
            valid.push(n);
        }
    }
    if valid.is_empty() {
        return results;
    }
    let list_ps: String = valid.iter().map(|n| format!("'{n}'")).collect::<Vec<_>>().join(",");
    let cmd = format!(
        "$names=@({list_ps}); \
         $prov=@(Get-AppxProvisionedPackage -Online -ErrorAction SilentlyContinue); \
         foreach ($n in $names) {{ \
           Get-AppxPackage -Name $n -ErrorAction SilentlyContinue | Remove-AppxPackage -ErrorAction SilentlyContinue; \
           $prov | Where-Object {{ $_.DisplayName -eq $n }} | Remove-AppxProvisionedPackage -Online -ErrorAction SilentlyContinue | Out-Null; \
           $err=$null; \
           $p=Get-AppxPackage -Name $n -ErrorAction SilentlyContinue -ErrorVariable err; \
           if ($err -or $p) {{ Write-Output ($n + '|ficou') }} else {{ Write-Output ($n + '|saiu') }} \
         }}"
    );
    if let Some(out) = powershell(&cmd) {
        for line in out.lines() {
            if let Some((pkg, st)) = line.trim().split_once('|') {
                let k = pkg.trim().to_ascii_lowercase();
                if results.contains_key(&k) {
                    results.insert(k, st.trim() == "saiu");
                }
            }
        }
    }
    results
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Status {
    /// Está como o Windows estava.
    Off,
    /// Aplicado e ainda em vigor.
    On,
    /// O Prisma aplicou, mas algo mudou depois (uma atualização, por exemplo).
    Drifted,
    /// Já estava assim, sem o Prisma.
    Already,
}

fn act_matches(a: &Act, apps: &[String], ours: bool) -> bool {
    match a {
        Dw(h, k, n, v) => reg::dword(*h, k, n) == Some(*v),
        Sz(h, k, n, v) => match reg::read(*h, k, n) {
            Some((t, b)) if t == REG_SZ.0 => decode_utf16_sz(&b) == *v,
            _ => false,
        },
        ClsidEmpty(clsid) => valid_clsid(clsid) && clsid_state(clsid) == "empty",
        Svc(n, s) => reg::dword(Hive::Machine, &svc_key(n), "Start") == Some(*s),
        App(n) => {
            if apps.is_empty() {
                // Sem lista de apps carregada: não acusa "Desfeito" falso se já aplicamos, nem "Já estava" se não aplicamos.
                ours
            } else {
                !apps.iter().any(|x| x.eq_ignore_ascii_case(n))
            }
        }
    }
}

pub fn status(t: &Tweak, journal: &[Entry], apps: &[String]) -> Status {
    let ours = journal.iter().any(|e| e.tweak == t.id);
    let all = t.acts.iter().all(|a| act_matches(a, apps, ours));
    match (ours, all) {
        (true, true) => Status::On,
        (true, false) => Status::Drifted,
        (false, true) => Status::Already,
        (false, false) => Status::Off,
    }
}

/// Aplica um ajuste e registra o estado anterior. Devolve quantas ações falharam.
pub fn apply(t: &Tweak, journal: &mut Vec<Entry>, log: &mut dyn FnMut(String)) -> usize {
    apply_acts(t.id, t.acts, journal, log)
}

/// Valor do registro como aparece no passo a passo e no Diário.
fn show_reg(s: &str) -> String {
    if s == "-" {
        return crate::i18n::tr("não existia").into_owned();
    }
    match s.split_once(':') {
        Some(("4", b)) => {
            let v = unhex(b);
            v.get(..4).map_or(s.to_string(), |d| u32::from_le_bytes([d[0], d[1], d[2], d[3]]).to_string())
        }
        Some(("1" | "2", b)) => {
            let txt = decode_utf16_sz(&unhex(b));
            format!("\"{txt}\"")
        }
        Some((_, _)) => crate::i18n::tr("outro valor").into_owned(),
        None => crate::i18n::tr("não existia").into_owned(),
    }
}

fn show_svc(s: &str) -> String {
    if s == "-" {
        return crate::i18n::tr("não existia").into_owned();
    }
    let (start, delayed) = s.split_once(':').unwrap_or((s, "0"));
    match (start, delayed) {
        ("2", "1") => crate::i18n::tr("Automático com atraso").into_owned(),
        ("2", _) => crate::i18n::tr("Automático").into_owned(),
        ("3", _) => crate::i18n::tr("Manual").into_owned(),
        ("4", _) => crate::i18n::tr("Desativado").into_owned(),
        _ => crate::i18n::tr("tipo {}").replace("{}", start),
    }
}

/// Alvo legível para exibição na aba Diário.
pub fn format_entry_target(target: &str) -> String {
    let p: Vec<&str> = target.splitn(4, '|').collect();
    match p[0] {
        "reg" if p.len() == 4 => {
            if p[3].is_empty() {
                format!("{}\\{}\\({})", p[1], p[2], crate::i18n::tr("Padrão"))
            } else {
                format!("{}\\{}\\{}", p[1], p[2], p[3])
            }
        }
        "clsid" if p.len() == 2 => format!("HKCU\\Software\\Classes\\CLSID\\{}\\InprocServer32", p[1]),
        "svc" if p.len() == 2 => format!("{} {}", crate::i18n::tr("Serviço"), p[1]),
        "app" if p.len() == 2 => format!("{} {}", crate::i18n::tr("App"), p[1]),
        _ => target.to_string(),
    }
}

/// Valor legível (`antes` ou `depois`) para exibição na aba Diário.
pub fn format_entry_val(target: &str, raw: &str) -> String {
    if target.starts_with("reg|") {
        show_reg(raw)
    } else if target.starts_with("svc|") {
        show_svc(raw)
    } else if target.starts_with("clsid|") {
        if let Some(prev) = raw.strip_prefix("inproc:") {
            show_reg(prev)
        } else {
            match raw {
                "-" => crate::i18n::tr("não existia").into_owned(),
                "empty" => crate::i18n::tr("menu clássico (\"\")").into_owned(),
                "present" | "key_only" => crate::i18n::tr("já existia").into_owned(),
                other => other.to_string(),
            }
        }
    } else {
        crate::i18n::tr(raw).into_owned()
    }
}

/// Resumo compacto das ações de um ajuste (ex.: `3 chaves · HKLM/HKCU`, `1 serviço`, `8 apps`).
pub fn act_summary(acts: &[Act]) -> String {
    let (mut reg_n, mut clsid_n, mut svc_n, mut app_n) = (0usize, 0usize, 0usize, 0usize);
    let (mut has_m, mut has_u) = (false, false);
    for a in acts {
        match a {
            Dw(h, _, _, _) | Sz(h, _, _, _) => {
                reg_n += 1;
                match h {
                    Hive::Machine => has_m = true,
                    Hive::User => has_u = true,
                }
            }
            ClsidEmpty(_) => {
                clsid_n += 1;
                has_u = true;
            }
            Svc(_, _) => svc_n += 1,
            App(_) => app_n += 1,
        }
    }
    let mut parts = Vec::new();
    let total_reg = reg_n + clsid_n;
    if total_reg > 0 {
        let hive = match (has_m, has_u) {
            (true, true) => "HKLM/HKCU",
            (true, false) => "HKLM",
            (false, true) => "HKCU",
            (false, false) => "",
        };
        let noun = if reg_n == 0 && clsid_n > 0 {
            if clsid_n == 1 { "CLSID" } else { "CLSIDs" }
        } else if total_reg == 1 {
            "chave"
        } else {
            "chaves"
        };
        let noun_tr = crate::i18n::tr(noun);
        parts.push(if hive.is_empty() { format!("{total_reg} {noun_tr}") } else { format!("{total_reg} {noun_tr} · {hive}") });
    }
    if svc_n > 0 {
        let noun_tr = crate::i18n::tr(if svc_n == 1 { "serviço" } else { "serviços" });
        parts.push(format!("{svc_n} {noun_tr}"));
    }
    if app_n > 0 {
        let noun_tr = crate::i18n::tr(if app_n == 1 { "app" } else { "apps" });
        parts.push(format!("{app_n} {noun_tr}"));
    }
    parts.join(" + ")
}

/// Dica detalhada com todos os caminhos exatos que um ajuste altera.
pub fn acts_tooltip(acts: &[Act]) -> String {
    acts.iter()
        .map(|a| match a {
            Dw(h, k, n, v) => format!("{}\\{k}\\{n} = {v}", h.tag()),
            Sz(h, k, n, v) => format!("{}\\{k}\\{n} = \"{v}\"", h.tag()),
            ClsidEmpty(c) => format!("HKCU\\Software\\Classes\\CLSID\\{c}\\InprocServer32 = \"\""),
            Svc(n, s) => format!("Serviço {n} → {}", show_svc(&s.to_string())),
            App(n) => format!("App Appx: {n}"),
        })
        .collect::<Vec<_>>()
        .join("  •  ")
}

pub fn apply_acts(id: &str, acts: &[Act], journal: &mut Vec<Entry>, log: &mut dyn FnMut(String)) -> usize {
    let mut failed = 0;
    let app_batch: Vec<&str> = acts
        .iter()
        .filter_map(|a| match a {
            App(n) => Some(*n),
            _ => None,
        })
        .collect();
    let mut app_results: Option<HashMap<String, bool>> = None;

    for a in acts {
        match a {
            Dw(h, k, n, v) => {
                let target = format!("reg|{}|{k}|{n}", h.tag());
                let name = format!("{}\\{k}\\{n}", h.tag());
                let before = reg_state(*h, k, n);
                if reg::write_dword(*h, k, n, *v) {
                    log(format!("  ✓ Registro {name}: {} → {v}", show_reg(&before)));
                    upsert_journal(journal, id, target, before, reg_state(*h, k, n));
                    save_journal(journal);
                } else {
                    log(format!("  ✗ Registro {name}: o Windows recusou a escrita"));
                    failed += 1;
                }
            }
            Sz(h, k, n, v) => {
                let target = format!("reg|{}|{k}|{n}", h.tag());
                let name = format!("{}\\{k}\\{n}", h.tag());
                let before = reg_state(*h, k, n);
                if reg::write(*h, k, n, REG_SZ.0, &utf16_sz_bytes(v)) {
                    log(format!("  ✓ Registro {name}: {} → \"{v}\"", show_reg(&before)));
                    upsert_journal(journal, id, target, before, reg_state(*h, k, n));
                    save_journal(journal);
                } else {
                    log(format!("  ✗ Registro {name}: o Windows recusou a escrita"));
                    failed += 1;
                }
            }
            ClsidEmpty(clsid) => {
                if !valid_clsid(clsid) {
                    log(format!("  ✗ CLSID {clsid}: identificador inválido"));
                    failed += 1;
                    continue;
                }
                let target = format!("clsid|{clsid}");
                let before = if reg::exists(Hive::User, &clsid_key(clsid)) {
                    let prev = reg_state(Hive::User, &clsid_inproc_key(clsid), "");
                    if prev == "-" { "key_only".to_string() } else { format!("inproc:{prev}") }
                } else {
                    "-".to_string()
                };
                if reg::write(Hive::User, &clsid_inproc_key(clsid), "", REG_SZ.0, &utf16_sz_bytes("")) {
                    let after = clsid_state(clsid);
                    log(format!("  ✓ CLSID {clsid}: {} → menu clássico (\"\")", format_entry_val(&target, &before)));
                    upsert_journal(journal, id, target, before, after);
                    save_journal(journal);
                } else {
                    log(format!("  ✗ CLSID {clsid}: o Windows recusou a escrita"));
                    failed += 1;
                }
            }
            Svc(n, s) => {
                let before = svc_state(n);
                if before == "-" {
                    log(format!("  Serviço {n}: não existe neste PC, nada a fazer"));
                    continue;
                }
                if set_service(n, *s, false) {
                    let after = svc_state(n);
                    log(format!("  ✓ Serviço {n}: início {} → {}", show_svc(&before), show_svc(&after)));
                    upsert_journal(journal, id, format!("svc|{n}"), before, after);
                    save_journal(journal);
                } else {
                    log(format!("  ✗ Serviço {n}: o Windows recusou a mudança"));
                    failed += 1;
                }
            }
            App(n) => {
                if app_results.is_none() {
                    if app_batch.len() > 1 {
                        log(format!("  Removendo {} apps em lote…", app_batch.len()));
                    } else {
                        log(format!("  Removendo o app {n}…"));
                    }
                    app_results = Some(remove_apps_batch(&app_batch));
                }
                let removed = app_results
                    .as_ref()
                    .and_then(|m| m.get(&n.to_ascii_lowercase()).copied())
                    .unwrap_or(false);
                if removed {
                    log(format!("  ✓ App {n}: removido"));
                    upsert_journal(journal, id, format!("app|{n}"), "instalado".into(), "removido".into());
                    save_journal(journal);
                } else {
                    log(format!("  ✗ App {n}: continua instalado"));
                    failed += 1;
                }
            }
        }
    }
    failed
}

#[derive(Default, Debug, Clone)]
pub struct UndoReport {
    pub restored: usize,
    /// Alguém mudou depois do Prisma: não mexe e avisa.
    pub skipped: Vec<String>,
    /// Apps removidos voltam pela Loja, não aqui.
    pub apps: Vec<String>,
    pub lines: Vec<String>,
}

/// Desfaz um ajuste, ou todos com `id` vazio, do mais novo para o mais velho.
pub fn undo(id: &str, journal: &mut Vec<Entry>) -> UndoReport {
    let mut rep = UndoReport::default();
    let remaining_targets: HashSet<String> = if id.is_empty() {
        HashSet::new()
    } else {
        journal
            .iter()
            .filter(|e| e.tweak != id)
            .map(|e| e.target.to_ascii_lowercase())
            .collect()
    };
    // Preserva sempre o baseline mais antigo (de fábrica) em diários legados com entradas duplicadas.
    let mut oldest_before: HashMap<String, String> = HashMap::new();
    for e in journal.iter() {
        if id.is_empty() || e.tweak == id {
            oldest_before.entry(e.target.to_ascii_lowercase()).or_insert_with(|| e.before.clone());
        }
    }
    let mut handled: HashSet<String> = HashSet::new();
    let mut keep = Vec::new();
    for e in journal.drain(..).rev() {
        if !id.is_empty() && e.tweak != id {
            keep.push(e);
            continue;
        }
        let target_low = e.target.to_ascii_lowercase();
        if remaining_targets.contains(&target_low) {
            rep.lines.push(format!("  • {}: mantido em uso por outro ajuste", format_entry_target(&e.target)));
            continue;
        }
        if handled.contains(&target_low) {
            continue;
        }
        let before = oldest_before.get(&target_low).map(String::as_str).unwrap_or(e.before.as_str());
        let p: Vec<&str> = e.target.splitn(4, '|').collect();
        match p[0] {
            "reg" if p.len() == 4 => {
                let h = Hive::parse(p[1]);
                let name = format!("{}\\{}\\{}", p[1], p[2], p[3]);
                if reg_state(h, p[2], p[3]) != e.after {
                    rep.lines.push(format!("  ✗ Registro {name}: mudou depois do Prisma, ficou como está"));
                    rep.skipped.push(format!("{}\\{}", p[2], p[3]));
                    handled.insert(target_low);
                    continue;
                }
                let ok = if before == "-" {
                    reg::delete(h, p[2], p[3])
                } else {
                    let (t, b) = before.split_once(':').unwrap_or(("4", ""));
                    reg::write(h, p[2], p[3], t.parse().unwrap_or(4), &unhex(b))
                };
                if ok {
                    rep.lines.push(if before == "-" {
                        format!("  ✓ Registro {name}: removido, como era antes")
                    } else {
                        format!("  ✓ Registro {name}: voltou para {}", show_reg(before))
                    });
                    rep.restored += 1;
                    handled.insert(target_low);
                } else {
                    rep.lines.push(format!("  ✗ Registro {name}: não consegui restaurar"));
                    keep.push(e);
                }
            }
            "clsid" if p.len() == 2 => {
                let clsid = p[1];
                let name = clsid_key(clsid);
                if !valid_clsid(clsid) {
                    rep.lines.push(format!("  ✗ CLSID {clsid}: identificador inválido, ficou como está"));
                    rep.skipped.push(name);
                    handled.insert(target_low);
                    continue;
                }
                if clsid_state(clsid) != e.after {
                    rep.lines.push(format!("  ✗ CLSID {clsid}: mudou depois do Prisma, ficou como está"));
                    rep.skipped.push(name);
                    handled.insert(target_low);
                    continue;
                }
                if before == "-" {
                    if reg::delete_tree(Hive::User, &name) {
                        rep.lines.push(format!("  ✓ CLSID {clsid}: chave removida, como era antes"));
                        rep.restored += 1;
                        handled.insert(target_low);
                    } else {
                        rep.lines.push(format!("  ✗ CLSID {clsid}: não consegui remover a chave"));
                        keep.push(e);
                    }
                } else if before == "key_only" {
                    if reg::delete_tree(Hive::User, &clsid_inproc_key(clsid)) {
                        rep.lines.push(format!("  ✓ CLSID {clsid}: chave removida, como era antes"));
                        rep.restored += 1;
                        handled.insert(target_low);
                    } else {
                        rep.lines.push(format!("  ✗ CLSID {clsid}: não consegui remover a chave"));
                        keep.push(e);
                    }
                } else if let Some(prev) = before.strip_prefix("inproc:") {
                    let (t, b) = prev.split_once(':').unwrap_or(("1", ""));
                    if reg::write(Hive::User, &clsid_inproc_key(clsid), "", t.parse().unwrap_or(1), &unhex(b)) {
                        rep.lines.push(format!("  ✓ CLSID {clsid}: voltou para {}", show_reg(prev)));
                        rep.restored += 1;
                        handled.insert(target_low);
                    } else {
                        rep.lines.push(format!("  ✗ CLSID {clsid}: não consegui remover a chave"));
                        keep.push(e);
                    }
                } else {
                    rep.lines.push(format!("  ✗ CLSID {clsid}: já existia antes do Prisma, ficou como está"));
                    rep.skipped.push(name);
                    handled.insert(target_low);
                }
            }
            "svc" if p.len() == 2 => {
                if svc_state(p[1]) != e.after {
                    rep.lines.push(format!("  ✗ Serviço {}: mudou depois do Prisma, ficou como está", p[1]));
                    rep.skipped.push(p[1].to_string());
                    handled.insert(target_low);
                    continue;
                }
                let (s, d) = before.split_once(':').unwrap_or(("3", "0"));
                if set_service(p[1], s.parse().unwrap_or(3), d == "1") {
                    rep.lines.push(format!("  ✓ Serviço {}: início voltou para {}", p[1], show_svc(before)));
                    rep.restored += 1;
                    handled.insert(target_low);
                } else {
                    rep.lines.push(format!("  ✗ Serviço {}: não consegui restaurar", p[1]));
                    keep.push(e);
                }
            }
            "app" if p.len() == 2 => {
                rep.lines.push(format!("  App {}: volta pela Loja, não por aqui", p[1]));
                rep.apps.push(p[1].to_string());
                handled.insert(target_low);
            }
            _ => {}
        }
    }
    keep.reverse();
    *journal = keep;
    save_journal(journal);
    rep
}

fn escape_reg_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            _ => out.push(c),
        }
    }
    out
}

fn format_reg_hex_bytes(b: &[u8]) -> String {
    b.iter().map(|v| format!("{v:02x}")).collect::<Vec<_>>().join(",")
}

/// Gera o conteúdo `.reg` (Windows Registry Editor Version 5.00) para restaurar todos os valores
/// originais gravados no diário.
pub fn format_backup_reg(journal: &[Entry]) -> String {
    let mut sections: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut delete_keys: Vec<String> = Vec::new();
    let mut comments: Vec<String> = Vec::new();
    let mut seen_targets: HashSet<String> = HashSet::new();

    for e in journal {
        if !seen_targets.insert(e.target.to_ascii_lowercase()) {
            continue;
        }
        let p: Vec<&str> = e.target.splitn(4, '|').collect();
        match p[0] {
            "reg" if p.len() == 4 => {
                let root = match p[1] {
                    "HKLM" => "HKEY_LOCAL_MACHINE",
                    "HKCU" => "HKEY_CURRENT_USER",
                    _ => continue,
                };
                let full_key = format!("{root}\\{}", p[2]);
                let val_name = if p[3].is_empty() {
                    "@".to_string()
                } else {
                    format!("\"{}\"", escape_reg_str(p[3]))
                };
                let line = if e.before == "-" {
                    format!("{val_name}=-")
                } else if let Some((ty_s, hex_b)) = e.before.split_once(':') {
                    let Ok(ty) = ty_s.parse::<u32>() else { continue };
                    let bytes = unhex(hex_b);
                    match ty {
                        4 if bytes.len() >= 4 => {
                            let v = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                            format!("{val_name}=dword:{v:08x}")
                        }
                        1 => {
                            let txt = decode_utf16_sz(&bytes);
                            if !txt.contains(['\r', '\n']) {
                                format!("{val_name}=\"{}\"", escape_reg_str(&txt))
                            } else {
                                format!("{val_name}=hex(1):{}", format_reg_hex_bytes(&bytes))
                            }
                        }
                        3 => format!("{val_name}=hex:{}", format_reg_hex_bytes(&bytes)),
                        other => format!("{val_name}=hex({other:x}):{}", format_reg_hex_bytes(&bytes)),
                    }
                } else {
                    continue;
                };
                sections.entry(full_key).or_default().push(line);
            }
            "clsid" if p.len() == 2 => {
                if !valid_clsid(p[1]) {
                    continue;
                }
                if e.before == "-" {
                    let del = format!("[-HKEY_CURRENT_USER\\Software\\Classes\\CLSID\\{}]", p[1]);
                    if !delete_keys.contains(&del) {
                        delete_keys.push(del);
                    }
                } else if e.before == "key_only" {
                    let del = format!("[-HKEY_CURRENT_USER\\Software\\Classes\\CLSID\\{}\\InprocServer32]", p[1]);
                    if !delete_keys.contains(&del) {
                        delete_keys.push(del);
                    }
                } else if let Some(prev) = e.before.strip_prefix("inproc:") {
                    if let Some((ty_s, hex_b)) = prev.split_once(':') {
                        if let Ok(ty) = ty_s.parse::<u32>() {
                            let bytes = unhex(hex_b);
                            let full_key = format!("HKEY_CURRENT_USER\\Software\\Classes\\CLSID\\{}\\InprocServer32", p[1]);
                            let line = match ty {
                                1 => {
                                    let txt = decode_utf16_sz(&bytes);
                                    if !txt.contains(['\r', '\n']) {
                                        format!("@=\"{}\"", escape_reg_str(&txt))
                                    } else {
                                        format!("@=hex(1):{}", format_reg_hex_bytes(&bytes))
                                    }
                                }
                                other => format!("@=hex({other:x}):{}", format_reg_hex_bytes(&bytes)),
                            };
                            sections.entry(full_key).or_default().push(line);
                        }
                    }
                } else {
                    comments.push(format!("; CLSID {} já existia antes do Prisma (preservado)", p[1]));
                }
            }
            "svc" if p.len() == 2 => {
                if let Some((s, d)) = e.before.split_once(':') {
                    if let Ok(sv) = s.parse::<u32>() {
                        let full_key = format!("HKEY_LOCAL_MACHINE\\{}", svc_key(p[1]));
                        let list = sections.entry(full_key).or_default();
                        list.push(format!("\"Start\"=dword:{sv:08x}"));
                        if sv == 2 {
                            let dv: u32 = if d == "1" { 1 } else { 0 };
                            list.push(format!("\"DelayedAutostart\"=dword:{dv:08x}"));
                        }
                    }
                }
            }
            "app" if p.len() == 2 => {
                comments.push(format!("; App Appx removido (reinstale pela Microsoft Store): {}", p[1]));
            }
            _ => {}
        }
    }

    let mut out = String::from("Windows Registry Editor Version 5.00\r\n\r\n; Prisma - Backup dos valores originais antes dos ajustes\r\n\r\n");
    for (key, lines) in sections {
        out.push_str(&format!("[{key}]\r\n"));
        for l in lines {
            out.push_str(&l);
            out.push_str("\r\n");
        }
        out.push_str("\r\n");
    }
    for dk in delete_keys {
        out.push_str(&dk);
        out.push_str("\r\n\r\n");
    }
    for c in comments {
        out.push_str(&c);
        out.push_str("\r\n");
    }
    out
}

/// Codifica o texto em UTF-16LE com BOM (`\u{FEFF}`) exigido pelo Editor de Registro do Windows.
pub fn encode_utf16le_bom(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + text.len() * 2);
    out.extend_from_slice(&[0xFF, 0xFE]);
    for u in text.encode_utf16() {
        out.extend_from_slice(&u.to_le_bytes());
    }
    out
}

/// Exporta o backup `.reg` dos valores originais para `<data_dir>/backups/ajustes_originais.reg`.
pub fn export_backup_reg(journal: &[Entry]) -> std::io::Result<PathBuf> {
    let dir = crate::config::data_dir().join("backups");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("ajustes_originais.reg");
    let bytes = encode_utf16le_bom(&format_backup_reg(journal));
    crate::config::write_safe(&path, &bytes)?;
    Ok(path)
}

#[derive(Default, Clone)]
pub struct Run {
    pub running: bool,
    pub current: String,
    pub done: usize,
    pub total: usize,
    pub failed: Vec<String>,
    pub restore: Option<bool>,
    pub checks: Vec<(bool, String)>,
    pub lines: Vec<String>,
}

pub type Shared = Arc<Mutex<Run>>;

fn say(s: &Shared, line: String) {
    s.lock().unwrap_or_else(|e| e.into_inner()).lines.push(line);
}

fn has_windows_store() -> bool {
    if let Some(user_apps) = enum_appx_registry(HKEY_CURRENT_USER, APPX_USER_KEY, false) {
        if user_apps.iter().any(|n| n.eq_ignore_ascii_case("Microsoft.WindowsStore")) {
            return true;
        }
        if let Some(all_apps) = enum_appx_registry(HKEY_LOCAL_MACHINE, APPX_ALL_USERS_KEY, true) {
            if all_apps.iter().any(|n| n.eq_ignore_ascii_case("Microsoft.WindowsStore")) {
                return true;
            }
        }
        if !user_apps.is_empty() {
            return false;
        }
    } else if let Some(all_apps) = enum_appx_registry(HKEY_LOCAL_MACHINE, APPX_ALL_USERS_KEY, true) {
        if all_apps.iter().any(|n| n.eq_ignore_ascii_case("Microsoft.WindowsStore")) {
            return true;
        }
    }
    powershell("(Get-AppxPackage -Name Microsoft.WindowsStore).Name").is_some_and(|o| o.contains("WindowsStore"))
}

/// Confere que o essencial segue de pé depois de aplicar.
fn verify() -> Vec<(bool, String)> {
    let start = |n: &str| reg::dword(Hive::Machine, &svc_key(n), "Start").unwrap_or(0);
    let store = has_windows_store();
    vec![
        (start("wuauserv") != 4, "Windows Update não está desativado".to_string()),
        (start("BITS") != 4, "Transferência em segundo plano não está desativada".to_string()),
        (start("wscsvc") != 4, "Central de Segurança ativa".to_string()),
        (store, "Loja do Windows presente".to_string()),
    ]
}

use super::tools::clock;

pub fn start(ids: Vec<&'static str>, restore: bool, shared: Shared) {
    *shared.lock().unwrap_or_else(|e| e.into_inner()) = Run { running: true, total: ids.len(), ..Default::default() };
    let worker_shared = shared.clone();
    let spawn = std::thread::Builder::new().name("ajustes".into()).spawn(move || {
        let begin = std::time::Instant::now();
        if restore {
            say(&worker_shared, format!("▸ {}  Ponto de restauração", clock()));
            let ok = super::uninstall::restore_point("Prisma: antes de ajustar o Windows");
            worker_shared.lock().unwrap_or_else(|e| e.into_inner()).restore = Some(ok);
            say(&worker_shared, if ok { "  ✓ Criado".to_string() } else { "  ✗ O Windows recusou".to_string() });
        }
        let mut j = load_journal();
        for id in ids {
            let Some(t) = CATALOG.iter().find(|t| t.id == id) else { continue };
            worker_shared.lock().unwrap_or_else(|e| e.into_inner()).current = t.title.to_string();
            say(&worker_shared, format!("▸ {}  {}", clock(), t.title));
            let log = worker_shared.clone();
            let bad = apply(t, &mut j, &mut |l| say(&log, l));
            let mut s = worker_shared.lock().unwrap_or_else(|e| e.into_inner());
            s.done += 1;
            if bad > 0 {
                s.failed.push(t.title.to_string());
            }
        }
        say(&worker_shared, format!("▸ {}  Conferindo o essencial", clock()));
        worker_shared.lock().unwrap_or_else(|e| e.into_inner()).current = "Conferindo o essencial".to_string();
        let c = verify();
        for (ok, text) in &c {
            say(&worker_shared, format!("  {} {text}", if *ok { "✓" } else { "✗" }));
        }
        say(&worker_shared, format!("▸ {}  Fim, em {}", clock(), super::tools::elapsed(begin.elapsed())));
        let mut s = worker_shared.lock().unwrap_or_else(|e| e.into_inner());
        s.checks = c;
        s.current.clear();
        s.running = false;
    });
    if let Err(e) = spawn {
        let mut s = shared.lock().unwrap_or_else(|e| e.into_inner());
        s.running = false;
        s.current.clear();
        s.lines.push(format!("  ✗ Não consegui iniciar a tarefa de ajustes: {e}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Registry::{RegCreateKeyExW, KEY_WRITE, REG_OPTION_VOLATILE};

    struct RegCleanup(String);

    impl Drop for RegCleanup {
        fn drop(&mut self) {
            let _ = reg::delete_tree(Hive::User, &self.0);
        }
    }

    fn create_volatile_hkcu(subkey: &str) {
        let k = super::super::wide(subkey);
        unsafe {
            let mut h = HKEY::default();
            let r = RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(k.as_ptr()),
                None,
                None,
                REG_OPTION_VOLATILE,
                KEY_WRITE,
                None,
                &mut h,
                None,
            );
            assert_eq!(r, ERROR_SUCCESS, "failed creating volatile test key {subkey}");
            let _ = RegCloseKey(h);
        }
    }

    #[test]
    fn catalog_invariants_and_new_entries() {
        let mut ids = HashSet::new();
        for t in CATALOG {
            assert!(!t.id.is_empty(), "empty tweak id");
            assert!(ids.insert(t.id), "duplicate tweak id: {}", t.id);
            assert!(!t.acts.is_empty(), "tweak {} has empty acts", t.id);
            for a in t.acts {
                match a {
                    App(n) => {
                        assert!(may_remove(n), "catalog app {n} violates NEVER_REMOVE");
                        assert!(valid_app_name(n), "catalog app {n} fails strict identifier validation");
                    }
                    ClsidEmpty(c) => {
                        assert!(valid_clsid(c), "catalog clsid {c} is invalid");
                    }
                    _ => {}
                }
            }
        }
        for required in ["diag", "apps", "copilot", "recall", "copilot_off", "bing_start", "classic_ctx", "lock_ads", "mouse_1to1"] {
            assert!(ids.contains(required), "missing required tweak id: {required}");
        }
    }

    #[test]
    fn parse_appx_package_name_valid_and_malformed() {
        assert_eq!(
            parse_appx_package_name("Microsoft.BingNews_4.54.0_x64__8wekyb3d8bbwe"),
            Some("Microsoft.BingNews")
        );
        assert_eq!(
            parse_appx_package_name("Microsoft.BingNews_4.54.22741.0_x64__8wekyb3d8bbwe"),
            Some("Microsoft.BingNews")
        );
        assert_eq!(
            parse_appx_package_name("Clipchamp.Clipchamp_3.1.10.0_neutral__yxz26nhyzhsrt"),
            Some("Clipchamp.Clipchamp")
        );
        assert_eq!(parse_appx_package_name(""), None);
        assert_eq!(parse_appx_package_name("Microsoft.BingNews"), None);
        assert_eq!(parse_appx_package_name("_4.54.0_x64__8wekyb3d8bbwe"), None);
        assert_eq!(parse_appx_package_name("Bad Name_4.54.0_x64__8wekyb3d8bbwe"), None);
        assert_eq!(parse_appx_package_name("Microsoft.Foo_"), None);
        assert_eq!(parse_appx_package_name("Microsoft.Foo_notver_x64__abc"), None);
        assert_eq!(parse_appx_package_name("Microsoft.Foo_4.54.0"), None);
    }

    #[test]
    fn valid_app_name_blocks_injection_and_protected() {
        assert!(valid_app_name("Microsoft.BingNews"));
        assert!(valid_app_name("Clipchamp.Clipchamp"));
        assert!(!valid_app_name("Microsoft.WindowsStore"));
        assert!(!valid_app_name("Microsoft.Paint"));
        assert!(!valid_app_name(""));
        assert!(!valid_app_name("Foo'; calc.exe"));
        assert!(!valid_app_name("Foo Bar"));
    }

    #[test]
    fn journal_dedup_preserves_original_baseline_after_drift() {
        let key_str = format!("Software\\PrismaTesteLote6_{}", std::process::id());
        let _guard = RegCleanup(key_str.clone());
        let _ = reg::delete_tree(Hive::User, &key_str);
        create_volatile_hkcu(&key_str);

        let key_static: &'static str = Box::leak(key_str.into_boxed_str());
        assert!(reg::write_dword(Hive::User, key_static, "Existia", 7));

        let acts = [Dw(Hive::User, key_static, "Existia", 1)];
        let mut journal = Vec::new();
        let mut logs = Vec::new();

        // 1. Initial apply: 7 -> 1
        assert_eq!(apply_acts("teste_drift", &acts, &mut journal, &mut |l| logs.push(l)), 0);
        assert_eq!(journal.len(), 1);
        assert_eq!(reg::dword(Hive::User, key_static, "Existia"), Some(1));
        let orig_before = journal[0].before.clone();
        assert_eq!(show_reg(&orig_before), "7");

        // 2. External Windows Update drift: 1 -> 0
        assert!(reg::write_dword(Hive::User, key_static, "Existia", 0));

        // 3. Re-apply: 0 -> 1 must deduplicate and preserve original before = 7 (NOT 0!)
        assert_eq!(apply_acts("teste_drift", &acts, &mut journal, &mut |l| logs.push(l)), 0);
        assert_eq!(journal.len(), 1);
        assert_eq!(journal[0].before, orig_before);
        assert_eq!(reg::dword(Hive::User, key_static, "Existia"), Some(1));

        // 4. Undo must restore factory baseline 7, NOT drifted value 0
        let rep = undo("teste_drift", &mut journal);
        assert_eq!(rep.restored, 1);
        assert!(rep.skipped.is_empty());
        assert!(journal.is_empty());
        assert_eq!(reg::dword(Hive::User, key_static, "Existia"), Some(7));
    }

    #[test]
    fn sz_and_clsid_empty_apply_undo_roundtrip() {
        let pid = std::process::id();
        let sz_key = format!("Software\\PrismaTesteLote6_Sz_{pid}");
        let _sz_guard = RegCleanup(sz_key.clone());
        let _ = reg::delete_tree(Hive::User, &sz_key);
        create_volatile_hkcu(&sz_key);

        let sz_key_static: &'static str = Box::leak(sz_key.into_boxed_str());
        assert!(reg::write(Hive::User, sz_key_static, "MouseSpeed", REG_SZ.0, &utf16_sz_bytes("1")));

        let clsid = format!("{{f00d1337-5a1e-4b07-9c0d-{pid:012x}}}");
        let clsid_reg_path = clsid_key(&clsid);
        let _clsid_guard = RegCleanup(clsid_reg_path.clone());
        let _ = reg::delete_tree(Hive::User, &clsid_reg_path);
        let clsid_static: &'static str = Box::leak(clsid.clone().into_boxed_str());

        let acts = [
            Sz(Hive::User, sz_key_static, "MouseSpeed", "0"),
            Sz(Hive::User, sz_key_static, "NovoTexto", "ativo"),
            ClsidEmpty(clsid_static),
        ];
        let mut journal = Vec::new();
        let mut logs = Vec::new();
        assert_eq!(apply_acts("teste_ext", &acts, &mut journal, &mut |l| logs.push(l)), 0);
        assert_eq!(journal.len(), 3);
        assert!(acts.iter().all(|a| act_matches(a, &[], true)));
        assert_eq!(reg::text(Hive::User, sz_key_static, "MouseSpeed").as_deref(), Some("0"));
        assert_eq!(reg::text(Hive::User, sz_key_static, "NovoTexto").as_deref(), Some("ativo"));
        assert_eq!(clsid_state(clsid_static), "empty");

        let rep = undo("teste_ext", &mut journal);
        assert_eq!(rep.restored, 3);
        assert!(rep.skipped.is_empty());
        assert!(journal.is_empty());
        assert_eq!(reg::text(Hive::User, sz_key_static, "MouseSpeed").as_deref(), Some("1"));
        assert_eq!(reg::read(Hive::User, sz_key_static, "NovoTexto"), None);
        assert!(!reg::exists(Hive::User, &clsid_reg_path));

        // Pre-existing CLSID without InprocServer32 records before="key_only" and undo deletes only InprocServer32.
        assert!(reg::write_dword(Hive::User, &clsid_reg_path, "Sentinela", 42));
        let clsid_only = [ClsidEmpty(clsid_static)];
        assert_eq!(apply_acts("teste_present", &clsid_only, &mut journal, &mut |l| logs.push(l)), 0);
        assert_eq!(journal[0].before, "key_only");
        let rep2 = undo("teste_present", &mut journal);
        assert_eq!(rep2.restored, 1);
        assert!(rep2.skipped.is_empty());
        assert!(journal.is_empty());
        assert!(reg::exists(Hive::User, &clsid_reg_path));
        assert!(!reg::exists(Hive::User, &clsid_inproc_key(clsid_static)));
        assert_eq!(reg::dword(Hive::User, &clsid_reg_path, "Sentinela"), Some(42));
    }

    #[test]
    fn backup_reg_exporter_formatting_and_utf16le() {
        let sz_hex = hex(&utf16_sz_bytes("C:\\Program Files\\\"Teste\""));
        let entries = vec![
            Entry {
                tweak: "diag".into(),
                target: "reg|HKCU|Software\\PrismaTeste|Existia".into(),
                before: "4:07000000".into(),
                after: "4:01000000".into(),
            },
            // Duplicate legacy/drifted entry for the same target must NOT overwrite the factory baseline 7
            Entry {
                tweak: "diag".into(),
                target: "reg|HKCU|software\\prismateste|existia".into(),
                before: "4:00000000".into(),
                after: "4:01000000".into(),
            },
            Entry {
                tweak: "diag".into(),
                target: "reg|HKCU|Software\\PrismaTeste|Criado".into(),
                before: "-".into(),
                after: "4:01000000".into(),
            },
            Entry {
                tweak: "mouse_1to1".into(),
                target: "reg|HKCU|Software\\PrismaTeste|Caminho".into(),
                before: format!("1:{sz_hex}"),
                after: "1:30000000".into(),
            },
            Entry {
                tweak: "classic_ctx".into(),
                target: "clsid|{86ca1aa0-34aa-4e8b-a509-50c905bae2a2}".into(),
                before: "-".into(),
                after: "empty".into(),
            },
            Entry {
                tweak: "maps".into(),
                target: "svc|MapsBroker".into(),
                before: "2:1".into(),
                after: "3:0".into(),
            },
        ];

        let reg_txt = format_backup_reg(&entries);
        assert!(reg_txt.starts_with("Windows Registry Editor Version 5.00\r\n"));
        assert!(reg_txt.contains("[HKEY_CURRENT_USER\\Software\\PrismaTeste]\r\n"));
        assert!(reg_txt.contains("\"Existia\"=dword:00000007\r\n"));
        assert!(!reg_txt.contains("dword:00000000"));
        assert!(reg_txt.contains("\"Criado\"=-\r\n"));
        assert!(reg_txt.contains("\"Caminho\"=\"C:\\\\Program Files\\\\\\\"Teste\\\"\"\r\n"));
        assert!(reg_txt.contains("[-HKEY_CURRENT_USER\\Software\\Classes\\CLSID\\{86ca1aa0-34aa-4e8b-a509-50c905bae2a2}]\r\n"));
        assert!(reg_txt.contains("[HKEY_LOCAL_MACHINE\\SYSTEM\\CurrentControlSet\\Services\\MapsBroker]\r\n"));
        assert!(reg_txt.contains("\"Start\"=dword:00000002\r\n"));
        assert!(reg_txt.contains("\"DelayedAutostart\"=dword:00000001\r\n"));

        let bytes = encode_utf16le_bom(&reg_txt);
        assert!(bytes.starts_with(&[0xFF, 0xFE]));
        let decoded_units: Vec<u16> = bytes[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        assert_eq!(String::from_utf16(&decoded_units).unwrap(), reg_txt);
    }

    #[test]
    fn shared_target_ownership_between_tweaks_and_unhex_utf8_safety() {
        // Multi-byte UTF-8 input in unhex must never panic.
        assert!(unhex("áéíóú").is_empty());
        assert_eq!(unhex("07000000"), vec![7, 0, 0, 0]);

        let key_str = format!("Software\\PrismaTesteLote6_Shared_{}", std::process::id());
        let _guard = RegCleanup(key_str.clone());
        let _ = reg::delete_tree(Hive::User, &key_str);
        create_volatile_hkcu(&key_str);
        let key_static: &'static str = Box::leak(key_str.into_boxed_str());
        assert!(reg::write_dword(Hive::User, key_static, "SharedVal", 9));

        let acts_a = [Dw(Hive::User, key_static, "SharedVal", 1)];
        let acts_b = [Dw(Hive::User, key_static, "SharedVal", 1)];
        let mut journal = Vec::new();
        let mut logs = Vec::new();

        assert_eq!(apply_acts("tw_a", &acts_a, &mut journal, &mut |l| logs.push(l)), 0);
        assert_eq!(apply_acts("tw_b", &acts_b, &mut journal, &mut |l| logs.push(l)), 0);
        assert_eq!(journal.len(), 2);
        assert_eq!(journal[0].before, journal[1].before);

        // Undoing tw_b must NOT revert SharedVal while tw_a still owns it.
        let rep_b = undo("tw_b", &mut journal);
        assert_eq!(rep_b.restored, 0);
        assert!(rep_b.skipped.is_empty());
        assert_eq!(journal.len(), 1);
        assert_eq!(journal[0].tweak, "tw_a");
        assert_eq!(reg::dword(Hive::User, key_static, "SharedVal"), Some(1));

        // Undoing tw_a now restores the original factory baseline 9.
        let rep_a = undo("tw_a", &mut journal);
        assert_eq!(rep_a.restored, 1);
        assert!(rep_a.skipped.is_empty());
        assert!(journal.is_empty());
        assert_eq!(reg::dword(Hive::User, key_static, "SharedVal"), Some(9));
    }

    #[test]
    fn empty_apps_list_does_not_mark_applied_app_tweak_as_drifted() {
        let apps_tw = CATALOG.iter().find(|t| t.id == "apps").expect("apps tweak");
        let journal = vec![Entry {
            tweak: "apps".into(),
            target: "app|Microsoft.BingNews".into(),
            before: "instalado".into(),
            after: "removido".into(),
        }];
        assert_eq!(status(apps_tw, &journal, &[]), Status::On);
        assert_eq!(status(apps_tw, &[], &[]), Status::Off);
    }

    #[test]
    fn legacy_duplicate_target_undo_restores_oldest_factory_baseline_and_dedups_skips() {
        let key_str = format!("Software\\PrismaTesteLote6_Legacy_{}", std::process::id());
        let _guard = RegCleanup(key_str.clone());
        let _ = reg::delete_tree(Hive::User, &key_str);
        create_volatile_hkcu(&key_str);
        let key_static: &'static str = Box::leak(key_str.into_boxed_str());
        assert!(reg::write_dword(Hive::User, key_static, "LegacyVal", 1));

        let mut journal = vec![
            Entry {
                tweak: "diag".into(),
                target: format!("reg|HKCU|{key_static}|LegacyVal"),
                before: "4:07000000".into(), // factory baseline = 7
                after: "4:01000000".into(),
            },
            Entry {
                tweak: "diag".into(),
                target: format!("reg|HKCU|{key_static}|LegacyVal"),
                before: "4:00000000".into(), // drifted intermediate = 0
                after: "4:01000000".into(),
            },
        ];
        let rep = undo("diag", &mut journal);
        assert_eq!(rep.restored, 1);
        assert!(journal.is_empty());
        assert_eq!(reg::dword(Hive::User, key_static, "LegacyVal"), Some(7));

        // Undo All on drifted shared target must only record 1 skip, not 2.
        assert!(reg::write_dword(Hive::User, key_static, "LegacyVal", 99));
        let mut shared_j = vec![
            Entry {
                tweak: "ai".into(),
                target: format!("reg|HKCU|{key_static}|LegacyVal"),
                before: "4:07000000".into(),
                after: "4:01000000".into(),
            },
            Entry {
                tweak: "recall".into(),
                target: format!("reg|HKCU|{key_static}|LegacyVal"),
                before: "4:07000000".into(),
                after: "4:01000000".into(),
            },
        ];
        let rep_all = undo("", &mut shared_j);
        assert_eq!(rep_all.skipped.len(), 1);
    }

    #[test]
    fn format_backup_reg_handles_expand_binary_multiline_default_and_invalid_rows() {
        let multi_hex = hex(&utf16_sz_bytes("linha1\r\nlinha2"));
        let exp_hex = hex(&utf16_sz_bytes("%SystemRoot%\\test"));
        let entries = vec![
            Entry {
                tweak: "t1".into(),
                target: "reg|HKCU|Software\\PrismaRegTest|".into(),
                before: "4:02000000".into(),
                after: "4:00000000".into(),
            },
            Entry {
                tweak: "t1".into(),
                target: "reg|HKCU|Software\\PrismaRegTest|Multi".into(),
                before: format!("1:{multi_hex}"),
                after: "1:0000".into(),
            },
            Entry {
                tweak: "t1".into(),
                target: "reg|HKCU|Software\\PrismaRegTest|Exp".into(),
                before: format!("2:{exp_hex}"),
                after: "2:0000".into(),
            },
            Entry {
                tweak: "t1".into(),
                target: "reg|HKCU|Software\\PrismaRegTest|Bin".into(),
                before: "3:de01ad".into(),
                after: "3:00".into(),
            },
            Entry {
                tweak: "t1".into(),
                target: "reg|INVALID_HIVE|Software\\PrismaRegTest|Bad".into(),
                before: "4:01000000".into(),
                after: "4:00000000".into(),
            },
            Entry {
                tweak: "t1".into(),
                target: "reg|HKCU|Software\\PrismaRegTest|BadType".into(),
                before: "notanum:01000000".into(),
                after: "4:00000000".into(),
            },
        ];
        let out = format_backup_reg(&entries);
        assert!(out.contains("@=dword:00000002\r\n"));
        assert!(out.contains("\"Multi\"=hex(1):"));
        assert!(out.contains("\"Exp\"=hex(2):"));
        assert!(out.contains("\"Bin\"=hex:de,01,ad\r\n"));
        assert!(!out.contains("\"Bad\"="));
        assert!(!out.contains("\"BadType\"="));
    }
}

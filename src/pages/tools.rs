//! Ferramentas do Windows, com salvaguarda antes e veredito depois.

use std::sync::Mutex;

use super::*;
use crate::sys::disks::Level;
use crate::sys::tools::{self, cmd, native, neutral, simple, Enc, Step};
use crate::sys::{events, reg};

thread_local! {
    /// Estado local da opção DoH em `Ferramentas -> Trocar DNS`.
    static TOOL_DNS_DOH: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

/// Executáveis da ferramenta em curso para o botão `Parar` encerrar apenas filhos diretos do Prisma.
static ACTIVE_EXES: Mutex<Vec<String>> = Mutex::new(Vec::new());

#[derive(Clone, Copy, PartialEq)]
pub enum Id {
    Repair,
    Crashes,
    Copy,
    Chkdsk,
    Protect,
    Unprotect,
    Retrim,
    WuReset,
    Flush,
    NetReset,
    Dns,
    Clean,
    Winget,
    WingetAll,
    Store,
    StoreClean,
    Wake,
    Drivers,
    Support,
    Memory,
    Memresult,
    Hiber,
    Recovery,
    Advanced,
    Firmware,
    Panels,
}

struct Item {
    id: Id,
    group: &'static str,
    title: &'static str,
    desc: &'static str,
    /// Muda algo no sistema: pergunta antes de rodar.
    writes: bool,
    /// Estimativa curta de duração exibida no cabeçalho.
    time: &'static str,
}

const LIST: &[Item] = &[
    Item { id: Id::Repair, group: "Reparar", title: "Reparar o Windows", desc: "Roda o DISM, que baixa o que estiver danificado, e depois o SFC, nessa ordem, como manda a Microsoft. Pode levar de 10 a 30 minutos e usa o disco do sistema.", writes: true, time: "10–30 min" },
    Item { id: Id::Crashes, group: "Reparar", title: "Histórico de falhas", desc: "Reinícios inesperados, telas azuis e erros de hardware dos últimos 90 dias. Só leitura.", writes: false, time: "< 2 s" },
    Item { id: Id::WuReset, group: "Reparar", title: "Consertar o Windows Update", desc: "Para os serviços, renomeia as pastas de cache sem apagá-las e religa tudo. Para quando as atualizações travam.", writes: true, time: "~15 s" },
    Item { id: Id::Copy, group: "Disco", title: "Copiar dados de um disco com defeito", desc: "Primeiro passo em disco suspeito. Lê uma vez, pula o que estiver ruim e registra o que falhou. Só escreve no destino.", writes: false, time: "Variável" },
    Item { id: Id::Chkdsk, group: "Disco", title: "Verificar disco", desc: "O modo sem reparo só lê. Os modos que corrigem escrevem no disco e ficam bloqueados em disco suspeito.", writes: true, time: "1 min – horas" },
    Item { id: Id::Protect, group: "Disco", title: "Impedir verificação automática", desc: "Evita que o Windows rode a verificação sozinho ao ligar num disco suspeito, até você copiar os dados.", writes: true, time: "< 1 s" },
    Item { id: Id::Unprotect, group: "Disco", title: "Voltar a verificação automática", desc: "Desfaz o item anterior, em todos os discos.", writes: true, time: "< 1 s" },
    Item { id: Id::Retrim, group: "Disco", title: "Otimizar SSD (TRIM)", desc: "Avisa o SSD sobre o espaço livre. Só para SSD saudável.", writes: true, time: "< 5 s" },
    Item { id: Id::Flush, group: "Rede", title: "Limpar cache de DNS", desc: "Primeiro degrau quando sites não abrem. Não tem efeito colateral.", writes: false, time: "< 1 s" },
    Item { id: Id::NetReset, group: "Rede", title: "Refazer a pilha de rede", desc: "Segundo degrau: Winsock e TCP/IP. Salva o estado atual antes. Pede reinício.", writes: true, time: "~5 s" },
    Item { id: Id::Dns, group: "Rede", title: "Trocar DNS", desc: "Muda o servidor de nomes do adaptador (IPv4 + IPv6), ativa DoH nativo no Windows 11 e limpa o cache DNS.", writes: true, time: "< 2 s" },
    Item { id: Id::Clean, group: "Limpeza", title: "Limpar arquivos do sistema", desc: "Temporários, restos de atualização e relatórios. Não toca em Windows.old, Lixeira, Downloads nem shaders.", writes: true, time: "1–3 min" },
    Item { id: Id::Winget, group: "Programas", title: "Ver programas desatualizados", desc: "Lista o que tem versão nova pelo winget.", writes: false, time: "~5 s" },
    Item { id: Id::WingetAll, group: "Programas", title: "Atualizar todos os programas", desc: "Atualiza pelo winget, um por um, sem janelas.", writes: true, time: "2–10 min" },
    Item { id: Id::Store, group: "Avançado", title: "Analisar cache de atualizações", desc: "Mostra quanto a pasta WinSxS ocupa de verdade e se vale limpar.", writes: false, time: "~10 s" },
    Item { id: Id::StoreClean, group: "Avançado", title: "Limpar cache de atualizações", desc: "Roda a tarefa do próprio Windows, que preserva 30 dias de atualizações.", writes: true, time: "2–5 min" },
    Item { id: Id::Wake, group: "Diagnóstico", title: "O que acorda o PC", desc: "Último despertar, estados de energia disponíveis e o que impede o sono.", writes: false, time: "< 2 s" },
    Item { id: Id::Drivers, group: "Diagnóstico", title: "Drivers com problema", desc: "Lista dispositivos com erro. Só leitura.", writes: false, time: "< 2 s" },
    Item { id: Id::Support, group: "Diagnóstico", title: "Gerar pacote de suporte", desc: "Salva relatório de vídeo, informações do sistema e histórico de falhas numa pasta.", writes: false, time: "~20 s" },
    Item { id: Id::Memory, group: "Diagnóstico", title: "Testar memória", desc: "Abre o Diagnóstico de Memória do Windows, que reinicia o PC e testa antes de ligar.", writes: true, time: "Reinicia o PC" },
    Item { id: Id::Memresult, group: "Diagnóstico", title: "Ver resultado do teste de memória", desc: "Lê o último resultado. Sem registro não quer dizer aprovado.", writes: false, time: "< 1 s" },
    Item { id: Id::Hiber, group: "Sistema", title: "Ligar ou desligar hibernação", desc: "Desligar libera o hiberfil.sys, mas pode afetar a Inicialização Rápida.", writes: true, time: "< 1 s" },
    Item { id: Id::Recovery, group: "Sistema", title: "Estado da recuperação", desc: "Mostra se o ambiente de recuperação do Windows está ativo.", writes: false, time: "< 1 s" },
    Item { id: Id::Advanced, group: "Sistema", title: "Reiniciar em modo avançado", desc: "Abre as opções de recuperação, inclusive Modo de Segurança. Reinicia agora.", writes: true, time: "Reinicia agora" },
    Item { id: Id::Firmware, group: "Sistema", title: "Reiniciar na BIOS", desc: "Reinicia direto na configuração da placa-mãe.", writes: true, time: "Reinicia agora" },
    Item { id: Id::Panels, group: "Sistema", title: "Painéis do Windows", desc: "Atalhos para ferramentas escondidas.", writes: false, time: "Imediato" },
];

const PANELS: &[(&str, &str, &str)] = &[
    ("Confiabilidade", "perfmon", "/rel"),
    ("Eventos", "eventvwr.msc", ""),
    ("Dispositivos", "devmgmt.msc", ""),
    ("Disco", "diskmgmt.msc", ""),
    ("Inicialização", "msconfig", ""),
    ("Recursos", "resmon", ""),
    ("Todas as opções", "explorer", "shell:::{ED7BA470-8E54-465E-825C-99712043E01C}"),
];

const CHK_MODES: [&str; 4] = ["Só verificar, sem reparar", "Reparar online (/scan)", "Corrigir (/f)", "Corrigir e ler a superfície (/r)"];

/// Índice na lista `LIST` da ferramenta `id`, para atalhos vindos de outras páginas (ex.: Diagnóstico).
pub fn index_of(id: Id) -> usize {
    LIST.iter().position(|it| it.id == id).unwrap_or(0)
}

fn launch_steps(steps: Vec<Step>, verdict: tools::Verdict, shared: tools::Shared) {
    let exes: Vec<String> = steps
        .iter()
        .filter_map(|s| match &s.work {
            tools::Work::Cmd { exe, .. } => {
                let low = exe.to_ascii_lowercase();
                Some(if low.ends_with(".exe") { low } else { format!("{low}.exe") })
            }
            tools::Work::Native(_) => None,
        })
        .collect();
    *ACTIVE_EXES.lock().unwrap_or_else(|e| e.into_inner()) = exes;
    tools::start(steps, verdict, shared);
}

/// Interrompe processos filhos diretos iniciados pela ferramenta atual.
// shortcut: em fluxos com mais de uma etapa (ex.: DISM + SFC), encerra a etapa em curso até `sys/tools.rs` ganhar flag de cancelamento.
fn stop_running_tool(shared: &tools::Shared) -> bool {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};

    let targets = ACTIVE_EXES.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let me = std::process::id();
    let parents = crate::sys::procs::parent_map();
    let mut killed = false;
    for (pid, parent) in parents {
        if parent != me {
            continue;
        }
        let Some(path) = crate::sys::procs::image_path(pid) else { continue };
        let name = crate::sys::procs::exe_name(&path).to_ascii_lowercase();
        if !targets.is_empty() && !targets.iter().any(|t| t == &name) {
            continue;
        }
        unsafe {
            if let Ok(h) = OpenProcess(PROCESS_TERMINATE, false, pid) {
                if TerminateProcess(h, 1).is_ok() {
                    killed = true;
                }
                let _ = CloseHandle(h);
            }
        }
    }
    let mut r = shared.lock().unwrap_or_else(|e| e.into_inner());
    r.lines.push("  ✗ Interrompido pelo usuário.".to_string());
    killed
}

fn same_drive(src: &str, dst: &str) -> bool {
    let a = src.chars().next().map(|c| c.to_ascii_uppercase());
    let b = dst.chars().next().map(|c| c.to_ascii_uppercase());
    a.is_some() && a == b
}

/// Abre a ferramenta Reparar o Windows (DISM + SFC) e inicia direto quando já elevado e livre.
pub fn start_repair(app: &mut App) {
    let idx = index_of(Id::Repair);
    app.tool_sel = idx;
    app.go(Page::Tools);
    if app.elevated && !app.tool_busy() {
        let shared = app.tool_log(idx);
        if let Some((steps, verdict)) = plan(Id::Repair, app, 'C') {
            launch_steps(steps, verdict, shared);
        }
    } else if !app.elevated {
        app.toast.info(&crate::i18n::tr("Abra o Prisma como Administrador para iniciar DISM + SFC direto em Ferramentas."));
    }
}

fn elevate_needed(id: Id) -> bool {
    !matches!(id, Id::Crashes | Id::Flush | Id::Winget | Id::Wake | Id::Drivers | Id::Memresult | Id::Panels | Id::Copy)
}

fn plan(id: Id, app: &mut App, letter: char) -> Option<(Vec<Step>, tools::Verdict)> {
    let d = format!("{letter}:");
    Some(match id {
        Id::Repair => {
            let since = tools::now_stamp();
            (
                vec![
                    cmd("DISM: conferir e reparar a imagem", "dism", &["/Online", "/Cleanup-Image", "/RestoreHealth", "/English"], Enc::Oem),
                    cmd("SFC: conferir os arquivos do sistema", "sfc", &["/scannow"], Enc::Utf16),
                ],
                Box::new(move |done: &[tools::Done]| {
                    if done.first().is_some_and(|s| !s.ok) {
                        return (Level::Risk, "O DISM não conseguiu reparar a imagem. Veja a saída acima e o arquivo dism.log.".to_string());
                    }
                    tools::sfc_verdict(&since, &tools::read_cbs())
                }),
            )
        }
        Id::Crashes => (
            vec![native("Lendo o log do sistema", |l| {
                let list = events::crashes(90);
                if list.is_empty() {
                    l.push("Nenhuma queda ou erro grave em 90 dias.".to_string());
                }
                for e in list {
                    let what = match e.id {
                        41 => "Reinício sem desligar corretamente",
                        1001 => "Tela azul",
                        6008 => "Desligamento inesperado",
                        _ => "Erro de hardware (WHEA)",
                    };
                    l.push(format!("{}  {what}", e.time.replace('T', " ")));
                }
                true
            })],
            neutral("Horários em UTC. Vários itens no mesmo horário costumam ser a mesma queda."),
        ),
        Id::WuReset => {
            let stamp = tools::now_stamp().replace([' ', ':', '-'], "");
            let win = crate::sys::windows_dir().display().to_string();
            let services = ["wuauserv", "bits", "cryptsvc"];
            let mut s: Vec<Step> = services.iter().map(|n| cmd(&format!("Parar {n}"), "net", &["stop", n, "/y"], Enc::Oem)).collect();
            s.push(native("Renomear as pastas de cache", move |l| {
                let mut ok = true;
                for (dir, name) in [("SoftwareDistribution", "SoftwareDistribution"), ("System32\\catroot2", "catroot2")] {
                    let from = format!("{win}\\{dir}");
                    let to = format!("{from}.prisma-{stamp}");
                    match std::fs::rename(&from, &to) {
                        Ok(_) => l.push(format!("{name} guardada em {to}")),
                        Err(e) => {
                            l.push(format!("{name}: {e}"));
                            ok = false;
                        }
                    }
                }
                ok
            }));
            for n in services {
                s.push(cmd(&format!("Religar {n}"), "net", &["start", n], Enc::Oem));
            }
            app.log("resetou o cache do Windows Update");
            (s, simple("Pronto. Procure atualizações de novo em Configurações.", "Algo não terminou"))
        }
        Id::Copy => {
            if app.tool_src.is_empty() || app.tool_dst.is_empty() {
                return None;
            }
            let (a, b) = (app.tool_src.clone(), app.tool_dst.clone());
            (
                vec![Step {
                    label: "Copiando".to_string(),
                    work: tools::Work::Cmd {
                        exe: "robocopy".to_string(),
                        args: vec![a, b, "/E".into(), "/COPY:DAT".into(), "/DCOPY:T".into(), "/R:1".into(), "/W:1".into(), "/XJ".into(), "/NP".into(), "/NDL".into(), "/NFL".into()],
                        enc: Enc::Oem,
                    },
                }],
                Box::new(|done: &[tools::Done]| {
                    // No robocopy, códigos abaixo de 8 indicam sucesso.
                    match done.first().and_then(|s| s.code) {
                        Some(c) if c < 8 => (Level::Good, "Cópia concluída. Confira os arquivos no destino.".to_string()),
                        Some(_) => (Level::Warn, "Parte dos arquivos não foi copiada: pode ser área danificada. Veja a saída acima.".to_string()),
                        None => (Level::Risk, "A cópia não começou.".to_string()),
                    }
                }),
            )
        }
        Id::Chkdsk => {
            let args: Vec<String> = match app.tool_mode {
                1 => vec![d.clone(), "/scan".into()],
                2 => vec![d.clone(), "/f".into()],
                3 => vec![d.clone(), "/r".into()],
                _ => vec![d.clone()],
            };
            app.log(&format!("chkdsk {}", args.join(" ")));
            (
                vec![Step { label: format!("Verificando {d}"), work: tools::Work::Cmd { exe: "chkdsk".into(), args, enc: Enc::Ansi } }],
                Box::new(|done: &[tools::Done]| match done.first().and_then(|s| s.code) {
                    Some(0) => (Level::Good, "Sem problemas no sistema de arquivos.".to_string()),
                    Some(1) => (Level::Warn, "Erros encontrados e corrigidos.".to_string()),
                    Some(2) => (Level::Warn, "O disco está em uso: a verificação pede reinício. Em disco suspeito, copie os dados antes.".to_string()),
                    Some(_) => (Level::Risk, "A verificação achou problemas que não corrigiu. Veja a saída acima.".to_string()),
                    None => (Level::Risk, "A verificação não começou.".to_string()),
                }),
            )
        }
        Id::Protect => {
            app.log(&format!("chkntfs /x {d}"));
            (vec![cmd("Excluindo do chkdsk automático", "chkntfs", &["/x", &d], Enc::Oem)], simple("Pronto. Lembre de desfazer depois de trocar o disco.", "Não funcionou"))
        }
        Id::Unprotect => (vec![cmd("Voltando ao padrão", "chkntfs", &["/d"], Enc::Oem)], simple("Verificação automática de volta ao padrão.", "Não funcionou")),
        Id::Retrim => (vec![cmd("TRIM", "defrag", &[&d, "/L", "/U"], Enc::Oem)], neutral("Confira a saída: o defrag devolve sucesso até quando falha.")),
        Id::Flush => (vec![cmd("Limpando", "ipconfig", &["/flushdns"], Enc::Oem)], simple("Cache de DNS limpo.", "Não funcionou")),
        Id::NetReset => {
            let dir = crate::config::data_dir();
            app.log("refez a pilha de rede");
            (
                vec![
                    native("Salvando a configuração atual", move |l| {
                        let o = std::process::Command::new(crate::sys::system_tool("ipconfig")).arg("/all").output();
                        let _ = std::fs::create_dir_all(&dir);
                        let p = dir.join("rede_antes.txt");
                        let ok = o.is_ok_and(|o| std::fs::write(&p, o.stdout).is_ok());
                        l.push(format!("Guardada em {}", p.display()));
                        ok
                    }),
                    cmd("Winsock", "netsh", &["winsock", "reset"], Enc::Utf8),
                    cmd("TCP/IP", "netsh", &["int", "ip", "reset"], Enc::Utf8),
                ],
                simple("Pronto. Reinicie para valer.", "Não funcionou por inteiro"),
            )
        }
        Id::Dns => {
            let active: Vec<&str> = app.nets.iter().filter(|n| n.up).map(|n| n.name.as_str()).collect();
            if active.is_empty() {
                return None;
            }
            let name = active[app.tool_net.min(active.len() - 1)].to_string();
            let presets = crate::sys::nets::DNS_PRESETS;
            let preset = presets[app.tool_dns.min(presets.len() - 1)];
            let doh_on = TOOL_DNS_DOH.with(|c| c.get());
            app.log(&format!(
                "trocou DNS de {name} para {}",
                if preset.v4_primary.is_empty() { "automático" } else { preset.name }
            ));
            let n = format!("name={name}");
            let mut s = vec![];
            if preset.v4_primary.is_empty() {
                s.push(cmd("IPv4 automático (DHCP)", "netsh", &["interface", "ipv4", "set", "dnsservers", &n, "source=dhcp"], Enc::Utf8));
            } else {
                s.push(cmd("IPv4 principal", "netsh", &["interface", "ipv4", "set", "dnsservers", &n, "static", preset.v4_primary, "primary"], Enc::Utf8));
                s.push(cmd("IPv4 secundário", "netsh", &["interface", "ipv4", "add", "dnsservers", &n, preset.v4_secondary, "index=2"], Enc::Utf8));
            }
            let adapter_for_v6 = name.clone();
            s.push(native("IPv6 e DNS criptografado (DoH)", move |l| {
                let _ = crate::sys::nets::apply_dns_ipv6_and_doh(&adapter_for_v6, &preset, doh_on, l);
                true
            }));
            s.push(cmd("Limpando cache de DNS", "ipconfig", &["/flushdns"], Enc::Oem));
            s.push(cmd("Conferindo IPv4", "netsh", &["interface", "ipv4", "show", "dnsservers", &n], Enc::Utf8));
            (s, simple("DNS alterado (IPv4 + IPv6) e cache limpo. Confira acima.", "Não funcionou"))
        }
        Id::Clean => {
            const KEY: &str = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Explorer\\VolumeCaches";
            let free = || {
                let (mut f, mut t) = (0u64, 0u64);
                unsafe {
                    let _ = windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(&windows::core::HSTRING::from(crate::sys::windows_dir().as_os_str()), None, Some(&mut t), Some(&mut f));
                }
                f
            };
            let before = std::sync::Arc::new(std::sync::Mutex::new(0u64));
            let (b1, b2) = (before.clone(), before.clone());
            (
                vec![
                    native("Escolhendo o que limpar", move |l| {
                        *b1.lock().unwrap() = free();
                        for c in tools::CLEAN {
                            reg::write_dword(reg::Hive::Machine, &format!("{KEY}\\{c}"), "StateFlags0099", 2);
                            l.push(format!("  Marcada: {c}"));
                        }
                        true
                    }),
                    cmd("Limpando", "cleanmgr", &["/sagerun:99"], Enc::Oem),
                    native("Conferindo", move |l| {
                        for c in tools::CLEAN {
                            reg::delete(reg::Hive::Machine, &format!("{KEY}\\{c}"), "StateFlags0099");
                        }
                        l.push("  Marcas removidas do registro".to_string());
                        let got = free().saturating_sub(*b2.lock().unwrap());
                        l.push(format!("Liberados {}", fmt_mem(got)));
                        true
                    }),
                ],
                neutral("Limpeza concluída. Windows.old e Lixeira não foram tocados."),
            )
        }
        Id::Winget => (vec![cmd("Procurando", "winget", &["upgrade", "--accept-source-agreements", "--disable-interactivity"], Enc::Utf8)], neutral("Lista acima.")),
        Id::WingetAll => (
            vec![cmd("Atualizando", "winget", &["upgrade", "--all", "--silent", "--accept-package-agreements", "--accept-source-agreements", "--disable-interactivity"], Enc::Utf8)],
            simple("Atualizações concluídas.", "Nem tudo atualizou; veja acima"),
        ),
        Id::Store => (vec![cmd("Analisando", "dism", &["/Online", "/Cleanup-Image", "/AnalyzeComponentStore", "/English"], Enc::Oem)], neutral("Veja a recomendação no fim da saída.")),
        Id::StoreClean => (
            vec![cmd("Pedindo a limpeza", "schtasks", &["/Run", "/TN", "\\Microsoft\\Windows\\Servicing\\StartComponentCleanup"], Enc::Oem)],
            simple("Tarefa iniciada: ela segue em segundo plano por alguns minutos.", "Não iniciou"),
        ),
        Id::Wake => (
            vec![
                cmd("Último despertar", "powercfg", &["/lastwake"], Enc::Oem),
                cmd("Estados disponíveis", "powercfg", &["/a"], Enc::Oem),
                cmd("O que impede o sono", "powercfg", &["/requests"], Enc::Oem),
                cmd("Timers de despertar", "powercfg", &["/waketimers"], Enc::Oem),
            ],
            neutral("Sem administrador, as duas últimas podem falhar."),
        ),
        Id::Drivers => (vec![cmd("Procurando", "pnputil", &["/enum-devices", "/problem"], Enc::Ansi)], neutral("Lista acima.")),
        Id::Support => {
            let dir = crate::config::data_dir().join(format!("suporte_{}", tools::now_stamp().replace([' ', ':'], "-")));
            let _ = std::fs::create_dir_all(&dir);
            let (dx, ms, ev) = (dir.join("dxdiag.txt"), dir.join("sistema.txt"), dir.join("falhas.txt"));
            let shown = dir.display().to_string();
            (
                vec![
                    cmd("Vídeo", "dxdiag", &["/t", &dx.display().to_string()], Enc::Oem),
                    cmd("Sistema", "msinfo32", &["/report", &ms.display().to_string()], Enc::Oem),
                    native("Falhas", move |l| {
                        let t: Vec<String> = events::crashes(90).into_iter().map(|e| format!("{} {} {}", e.time, e.id, e.provider)).collect();
                        l.push(format!("Pasta: {shown}"));
                        std::fs::write(ev, t.join("\n")).is_ok()
                    }),
                ],
                neutral("Pacote salvo na pasta indicada acima."),
            )
        }
        Id::Memory => {
            let _ = std::process::Command::new(crate::sys::system_tool("mdsched.exe")).spawn();
            return None;
        }
        Id::Memresult => (
            vec![native("Lendo", |l| {
                match events::memory_result() {
                    Some(e) => l.push(format!("{} evento {}: {}", e.time.replace('T', " "), e.id, if e.id == 1201 { "sem erros" } else { "veja o Visualizador de Eventos" })),
                    None => l.push("Nenhum resultado registrado. Isso não quer dizer aprovado.".to_string()),
                }
                true
            })],
            neutral("Três estados possíveis: passou, com erros ou sem resultado."),
        ),
        Id::Hiber => {
            let on = reg::dword(reg::Hive::Machine, "SYSTEM\\CurrentControlSet\\Control\\Power", "HibernateEnabled") == Some(1);
            app.log(if on { "desligou a hibernação" } else { "ligou a hibernação" });
            (vec![cmd("Alterando", "powercfg", &["/h", if on { "off" } else { "on" }], Enc::Oem)], simple(if on { "Hibernação desligada." } else { "Hibernação ligada." }, "Não funcionou"))
        }
        Id::Recovery => (vec![cmd("Lendo", "reagentc", &["/info"], Enc::Oem)], neutral("Veja o estado acima.")),
        Id::Advanced => (vec![cmd("Reiniciando", "shutdown", &["/r", "/o", "/t", "0"], Enc::Oem)], neutral("Reiniciando.")),
        Id::Firmware => (vec![cmd("Reiniciando", "shutdown", &["/r", "/fw", "/t", "0"], Enc::Oem)], neutral("Reiniciando.")),
        Id::Panels => return None,
    })
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    header(ui, a, "Ferramentas", "O que o Windows esconde em linha de comando, com resultado em português.");
    let x = a.x + 28.0;
    let top = 88.0;
    let h = (a.h - top - 18.0).max(240.0);
    let lw = if a.w < 980.0 { 264.0 } else { 296.0 };
    let l = rect(x, top, lw, h);
    ui.card(l);
    let list = l.inset(8.0);
    let mut rows: Vec<(Option<&str>, usize)> = Vec::new();
    let mut last = "";
    for (i, t) in LIST.iter().enumerate() {
        if t.group != last {
            rows.push((Some(t.group), i));
            last = t.group;
        }
        rows.push((None, i));
    }
    const LIST_ROW_H: f32 = 34.0;
    ui.begin_scroll("tl", list, rows.len() as f32 * LIST_ROW_H);
    for (row, (g, i)) in rows.iter().enumerate() {
        let ry = list.y + row as f32 * LIST_ROW_H;
        match g {
            Some(g) => {
                ui.c.text(rect(list.x + 10.0, ry + 8.0, list.w - 20.0, 22.0), g, 11.5, ACCENT, Align::Left, Weight::Semibold);
            }
            None => {
                let rr = rect(list.x, ry, list.w, LIST_ROW_H - 2.0);
                let active = app.tool_sel == *i;
                if active {
                    ui.c.round(rr, 8.0, CARD2);
                    ui.c.round_line(rr, 8.0, ACCENT.alpha(0.38), 1.0);
                    ui.c.round(rect(rr.x + 1.0, rr.y + 6.0, 3.0, rr.h - 12.0), 1.5, ACCENT);
                } else if ui.is_hover(rr) {
                    ui.c.round(rr, 8.0, CARD2.alpha(0.75));
                    ui.c.round_line(rr, 8.0, BORDER2.alpha(0.55), 1.0);
                }
                let need_adm = elevate_needed(LIST[*i].id);
                let adm_room = if need_adm { 36.0 } else { 10.0 };
                ui.c.text_fit(
                    rect(rr.x + 12.0, rr.y, (rr.w - 12.0 - adm_room).max(80.0), rr.h),
                    LIST[*i].title,
                    13.0,
                    if active { WHITE } else { TEXT2 },
                    Align::Left,
                    if active { Weight::Semibold } else { Weight::Regular },
                );
                if need_adm {
                    ui.c.text_raw(rect(rr.right() - 34.0, rr.y, 26.0, rr.h), "ADM", 10.0, WARN, Align::Right, Weight::Semibold);
                }
                if ui.hit(&format!("t{i}"), rr) {
                    app.tool_sel = *i;
                    app.tool_ack = false;
                    app.tool_mode = 0;
                }
            }
        }
    }
    ui.end_scroll();

    let sel = app.tool_sel.min(LIST.len() - 1);
    let it = &LIST[sel];
    let r = rect(l.right() + 14.0, top, (a.w - 56.0 - lw - 14.0).max(300.0), h);
    ui.card(r);
    let px = r.x + 18.0;
    let pw = (r.w - 36.0).max(200.0);

    // Cabeçalho do detalhe: título + badges (grupo, tempo, escrita/leitura, Admin).
    let mut head_badges: Vec<(&str, Color)> = vec![
        (it.group, ACCENT),
        (it.time, MUTED),
        (if it.writes { "Altera sistema" } else { "Só leitura" }, if it.writes { WARN } else { OK }),
    ];
    if elevate_needed(it.id) {
        head_badges.push(("Admin", WARN));
    }
    let badges_total_w: f32 = head_badges
        .iter()
        .map(|(lbl, _)| (measure(lbl, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0) + 6.0)
        .sum::<f32>()
        - 6.0;
    let title_need = measure(it.title, 16.0, Weight::Semibold, None).0;
    let mut y = r.y + 14.0;
    if title_need + 18.0 + badges_total_w <= pw {
        ui.c.text_fit(rect(px, y, (pw - badges_total_w - 14.0).max(120.0), 24.0), it.title, 16.0, TEXT, Align::Left, Weight::Semibold);
        let mut bx = r.right() - 18.0 - badges_total_w;
        for (lbl, col) in &head_badges {
            bx += ui.badge(bx, y + 1.0, 22.0, lbl, *col) + 6.0;
        }
        y += 28.0;
    } else {
        ui.c.text_fit(rect(px, y, pw, 24.0), it.title, 16.0, TEXT, Align::Left, Weight::Semibold);
        y += 26.0;
        let mut bx = px;
        for (lbl, col) in &head_badges {
            let bw = (measure(lbl, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
            if bx > px && bx + bw > px + pw {
                bx = px;
                y += 26.0;
            }
            bx += ui.badge(bx, y, 22.0, lbl, *col) + 6.0;
        }
        y += 28.0;
    }
    let desc_h = measure(it.desc, 13.0, Weight::Regular, Some(pw)).1.ceil().max(20.0);
    ui.c.text_wrap(rect(px, y, pw, desc_h + 4.0), it.desc, 13.0, TEXT2, Weight::Regular);
    y += desc_h + 12.0;

    let need_admin = elevate_needed(it.id) && !app.elevated;
    if need_admin {
        let adm_txt = "Esta ferramenta precisa de permissão de Administrador (UAC). Abra o Prisma como Administrador para executar.";
        let bh = Ui::banner_h(pw, "", adm_txt);
        ui.banner(rect(px, y, pw, bh), "", adm_txt, WARN);
        y += bh + 10.0;
    }

    let letters: Vec<char> = crate::sys::mft::drives();
    let needs_drive = matches!(it.id, Id::Chkdsk | Id::Protect | Id::Retrim);
    let mut blocked: Option<String> = None;
    let mut blocked_in_banner = false;
    let mut select_at: Option<Rect> = None;
    let suspect_all = app.suspect_letters();
    let letter = letters.get(app.tool_drive).copied().unwrap_or('C');
    let suspect = suspect_all.contains(&letter);
    let c_suspect = suspect_all.contains(&'C');

    if needs_drive {
        let drv_w = if it.id == Id::Chkdsk { 196.0f32.min(pw * 0.42) } else { 220.0f32.min(pw) };
        select_at = Some(rect(px, y, drv_w, 40.0));
        y += 50.0;
        if suspect {
            let msg = "Este disco está suspeito: copie os dados antes de qualquer reparo. Modos que escrevem podem piorar a perda.";
            let bh = Ui::banner_h(pw, "Disco suspeito", msg);
            ui.banner(rect(px, y, pw, bh), "Disco suspeito", msg, WARN);
            y += bh + 10.0;
        }
    }
    if it.id == Id::Repair && c_suspect {
        let msg = "O disco do sistema está suspeito: resolva isso antes de reparar o Windows.";
        let bh = Ui::banner_h(pw, "Disco do sistema suspeito", msg);
        ui.banner(rect(px, y, pw, bh), "Disco do sistema suspeito", msg, WARN);
        y += bh + 10.0;
    }
    if it.id == Id::Retrim && !app.disks.iter().any(|d| d.ssd && d.volumes.iter().any(|v| v.letter == letter)) {
        let msg = "TRIM é só para SSD.";
        let bh = Ui::banner_h(pw, "", msg);
        ui.banner(rect(px, y, pw, bh), "", msg, WARN);
        y += bh + 10.0;
        blocked = Some(msg.to_string());
        blocked_in_banner = true;
    } else if it.id == Id::Retrim && suspect {
        let msg = "Bloqueado em disco suspeito.";
        let bh = Ui::banner_h(pw, "", msg);
        ui.banner(rect(px, y, pw, bh), "", msg, REC);
        y += bh + 10.0;
        blocked = Some(msg.to_string());
        blocked_in_banner = true;
    }
    if it.id == Id::Chkdsk && suspect && app.tool_mode >= 1 {
        if app.tool_mode == 3 {
            let msg = "O modo /r lê toda a superfície por muitas horas: bloqueado em disco suspeito.";
            let bh = Ui::banner_h(pw, "Modo /r bloqueado", msg);
            ui.banner(rect(px, y, pw, bh), "Modo /r bloqueado", msg, REC);
            y += bh + 10.0;
            blocked = Some(msg.to_string());
            blocked_in_banner = true;
        } else {
            let mut ack = app.tool_ack;
            let ack_r = rect(px, y, pw, 42.0);
            ui.c.round(ack_r, 9.0, WARN.alpha(0.08));
            ui.c.round_line(ack_r, 9.0, WARN.alpha(0.35), 1.0);
            ui.check("ack", ack_r.inset_xy(12.0, 2.0), "Já copiei os dados e aceito o risco", &mut ack);
            app.tool_ack = ack;
            y += 50.0;
            if !ack {
                blocked = Some("Confirme acima para liberar.".to_string());
            }
        }
    }
    if it.id == Id::Copy {
        let side_by_side = pw >= 500.0;
        let col_w = if side_by_side { (pw - 12.0) / 2.0 } else { pw };
        ui.label(rect(px, y, col_w, 18.0), "De onde", MUTED);
        let s = rect(px, y + 20.0, col_w, 38.0);
        ui.c.round(s, 8.0, BG);
        ui.c.round_line(s, 8.0, if ui.is_hover(s) { BORDER2 } else { BORDER }, 1.0);
        if app.tool_src.is_empty() {
            ui.c.text_fit(s.inset_xy(10.0, 0.0), "Escolher pasta", 13.5, MUTED, Align::Left, Weight::Regular);
        } else {
            ui.c.text_fit_raw(s.inset_xy(10.0, 0.0), &app.tool_src, 13.5, TEXT, Align::Left, Weight::Regular);
        }
        if ui.hit("csrc", s) {
            app.pick_tool_folder(2);
        }

        let (dx, dy) = if side_by_side { (px + col_w + 12.0, y) } else { (px, y + 66.0) };
        ui.label(rect(dx, dy, col_w, 18.0), "Para onde (outro disco)", MUTED);
        let d = rect(dx, dy + 20.0, col_w, 38.0);
        ui.c.round(d, 8.0, BG);
        ui.c.round_line(d, 8.0, if ui.is_hover(d) { BORDER2 } else { BORDER }, 1.0);
        if app.tool_dst.is_empty() {
            ui.c.text_fit(d.inset_xy(10.0, 0.0), "Escolher pasta", 13.5, MUTED, Align::Left, Weight::Regular);
        } else {
            ui.c.text_fit_raw(d.inset_xy(10.0, 0.0), &app.tool_dst, 13.5, TEXT, Align::Left, Weight::Regular);
        }
        if ui.hit("cdst", d) {
            app.pick_tool_folder(3);
        }
        y = dy + 68.0;

        if app.tool_src.is_empty() || app.tool_dst.is_empty() {
            blocked = Some("Escolha origem e destino.".to_string());
        } else if same_drive(&app.tool_src, &app.tool_dst) {
            let msg = "O destino precisa estar em outro disco.";
            let bh = Ui::banner_h(pw, "", msg);
            ui.banner(rect(px, y, pw, bh), "", msg, REC);
            y += bh + 10.0;
            blocked = Some(msg.to_string());
            blocked_in_banner = true;
        }
    }
    if it.id == Id::Panels {
        let cols = if pw >= 480.0 { 3 } else { 2 };
        let bw = ((pw - (cols - 1) as f32 * 10.0) / cols as f32).floor();
        for (i, (name, exe, arg)) in PANELS.iter().enumerate() {
            let c = (i % cols) as f32;
            let row = (i / cols) as f32;
            if ui.button(name, rect(px + c * (bw + 10.0), y + row * 52.0, bw, 44.0), name, false) {
                // O console também vai com o caminho completo: um .msc falso na pasta roda comandos.
                let tool = |n: &str| crate::sys::system_tool(n);
                let mut cmd = std::process::Command::new(if exe.ends_with(".msc") { tool("mmc") } else { tool(exe) });
                if exe.ends_with(".msc") {
                    cmd.arg(tool(exe));
                }
                if !arg.is_empty() {
                    cmd.arg(arg);
                }
                let _ = cmd.spawn();
            }
        }
        return;
    }

    let active_nets: Vec<String> = if it.id == Id::Dns {
        app.nets.iter().filter(|n| n.up).map(|n| n.name.clone()).collect()
    } else {
        Vec::new()
    };
    let mut dns_at = None;
    if it.id == Id::Dns {
        let sw = ((pw - 10.0) / 2.0).max(150.0);
        dns_at = Some(rect(px, y, sw, 40.0));
        y += 48.0;
        let presets = crate::sys::nets::DNS_PRESETS;
        let sel_dns = app.tool_dns.min(presets.len() - 1);
        if sel_dns > 0 {
            let mut doh = TOOL_DNS_DOH.with(|c| c.get());
            if ui.switch("tool-dns-doh", rect(px, y, pw, 28.0), "Ativar DNS criptografado (DoH nativo do Windows 11)", &mut doh) {
                TOOL_DNS_DOH.with(|c| c.set(doh));
            }
            y += 34.0;
        }
        if active_nets.is_empty() {
            blocked = Some("Nenhum adaptador de rede ativo.".to_string());
        }
    }

    let shared = app.tool_log(sel);
    let run = shared.lock().unwrap().clone();
    let busy = app.tool_busy();
    let bw = 180.0;
    let by = y;
    let label = if run.running {
        "Rodando…"
    } else if need_admin {
        "Pede administrador"
    } else {
        "Executar"
    };
    if busy && !run.running && blocked.is_none() {
        blocked = Some("Outra ferramenta está rodando. Espere terminar.".to_string());
    }
    let ok = !busy && !need_admin && blocked.is_none();
    let mut go = false;
    if ui.button_prism("go", rect(px, by, bw, 40.0), label, ok) {
        if it.writes {
            ui.ask("tool-go", "Executar esta ferramenta?", &format!("{}. {}", it.title, it.desc));
        } else {
            go = true;
        }
    }
    go |= ui.answered("tool-go");
    if go {
        if let Some((steps, verdict)) = plan(it.id, app, letter) {
            launch_steps(steps, verdict, shared.clone());
        }
    }

    let mut ax = px + bw + 10.0;
    if run.running {
        let stop_w = (measure("Parar", 13.5, Weight::Semibold, None).0 + 28.0).max(88.0);
        if ui.button_tone("tool-stop", rect(ax, by, stop_w, 40.0), "Parar", REC, true) {
            stop_running_tool(&shared);
            app.toast.info(&crate::i18n::tr("Execução interrompida."));
        }
        ax += stop_w + 8.0;
    }
    if !run.lines.is_empty() {
        let copy_w = (measure("Copiar saída", 13.5, Weight::Regular, None).0 + 26.0).max(122.0);
        if ax + copy_w <= px + pw && ui.button("tool-copy-out", rect(ax, by, copy_w, 40.0), "Copiar saída", false) {
            let txt = run.lines.join("\n");
            crate::capture::copy_text(app.hub, &txt);
            app.toast.info(&crate::i18n::tr("Saída copiada para a área de transferência."));
        }
        ax += copy_w + 10.0;
    }
    if let Some(b) = &blocked {
        if !blocked_in_banner && px + pw - ax >= 120.0 {
            ui.c.text_fit(rect(ax, by, px + pw - ax, 40.0), b, 12.5, WARN, Align::Left, Weight::Regular);
        }
    }

    let oy = by + 52.0;
    let out = rect(px, oy, pw, (r.bottom() - oy - 14.0).max(100.0));
    ui.c.round(out, 10.0, BG);
    ui.c.round_line(out, 10.0, BORDER, 1.0);
    let mut body = out.inset(10.0);
    // O resultado fica no fim: os textos dele apontam para a saída acima.
    if let Some((lv, msg)) = &run.verdict {
        let color = match lv {
            Level::Good => OK,
            Level::Warn => WARN,
            Level::Risk => REC,
            Level::Unknown => ACCENT,
        };
        let vh = Ui::banner_h(body.w, "", msg).min((body.h * 0.45).max(40.0));
        let vr = rect(body.x, body.bottom() - vh, body.w, vh);
        ui.banner(vr, "", msg, color);
        body = rect(body.x, body.y, body.w, (body.h - vh - 8.0).max(24.0));
    } else if run.running {
        let step_txt = if run.step.is_empty() {
            crate::i18n::tr("Executando…").into_owned()
        } else {
            format!("{}: {}", crate::i18n::tr("Em andamento"), crate::i18n::tr(&run.step))
        };
        let vh = Ui::banner_h(body.w, "", &step_txt).max(38.0).min((body.h * 0.4).max(38.0));
        let vr = rect(body.x, body.bottom() - vh, body.w, vh);
        ui.banner(vr, "", &step_txt, ACCENT);
        body = rect(body.x, body.y, body.w, (body.h - vh - 8.0).max(24.0));
    }
    if run.lines.is_empty() {
        ui.c.text(rect(body.x, body.y, body.w, 22.0), "O passo a passo aparece aqui.", 13.0, MUTED, Align::Left, Weight::Regular);
    } else {
        log_view(ui, &format!("tool-log{sel}"), body, &run.lines);
    }

    // Listas por último, para abrirem por cima do resto.
    if let Some(s) = dns_at {
        let presets = crate::sys::nets::DNS_PRESETS;
        let opts: Vec<String> = presets
            .iter()
            .map(|p| {
                if p.v4_primary.is_empty() {
                    p.name.to_string()
                } else {
                    format!("{} ({} / {})", p.name, p.v4_primary, p.v4_secondary)
                }
            })
            .collect();
        let mut v = app.tool_dns.min(presets.len() - 1);
        if ui.select("dns", s, &opts, &mut v) {
            app.tool_dns = v;
        }
        let mut v = app.tool_net.min(active_nets.len().saturating_sub(1));
        if !active_nets.is_empty() && ui.select("dnet", rect(s.right() + 10.0, s.y, s.w, 40.0), &active_nets, &mut v) {
            app.tool_net = v;
        }
    }
    if let Some(s) = select_at {
        if it.id == Id::Chkdsk {
            let opts: Vec<String> = CHK_MODES.iter().map(|m| m.to_string()).collect();
            let mut v = app.tool_mode;
            let mw = (pw - s.w - 10.0).max(180.0);
            if ui.select("mode", rect(s.right() + 10.0, s.y, mw, 40.0), &opts, &mut v) {
                app.tool_mode = v;
                app.tool_ack = false;
            }
        }
        let opts: Vec<String> = letters
            .iter()
            .map(|d| {
                if suspect_all.contains(d) {
                    format!("Disco {d}: ({})", crate::i18n::tr("suspeito"))
                } else {
                    format!("Disco {d}:")
                }
            })
            .collect();
        let mut v = app.tool_drive;
        if ui.select("drv", s, &opts, &mut v) {
            app.tool_drive = v;
            app.tool_ack = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tools_catalog_keeps_all_26_items_and_8_groups() {
        assert_eq!(LIST.len(), 26);
        let mut groups = Vec::new();
        for it in LIST {
            if groups.last() != Some(&it.group) {
                groups.push(it.group);
            }
        }
        assert_eq!(groups, ["Reparar", "Disco", "Rede", "Limpeza", "Programas", "Avançado", "Diagnóstico", "Sistema"]);
        assert_eq!(index_of(Id::Repair), 0);
        assert_eq!(index_of(Id::Panels), 25);
        assert!(same_drive("F:\\Arquivos", "f:\\Backup"));
        assert!(!same_drive("F:\\Arquivos", "D:\\Backup"));
        assert!(!same_drive("", "D:\\Backup"));
    }

    #[test]
    fn dns_presets_cover_all_six_providers_with_ipv6_and_doh() {
        let presets = crate::sys::nets::DNS_PRESETS;
        assert_eq!(presets.len(), 6);
        assert!(presets[0].v4_primary.is_empty());
        let names: Vec<&str> = presets.iter().skip(1).map(|p| p.name).collect();
        assert_eq!(names, ["Cloudflare", "Google", "Quad9", "AdGuard", "OpenDNS"]);
        for p in presets.iter().skip(1) {
            assert!(!p.v4_primary.is_empty() && !p.v4_secondary.is_empty());
            assert!(!p.v6_primary.is_empty() && !p.v6_secondary.is_empty());
            assert!(p.doh.starts_with("https://"));
        }
    }
}

//! Guias passo a passo personalizados com pré-checagens reais do PC, blocos copiáveis e atalhos.

use super::{DiskSnap, GuideStep, Shortcut, StepGuide, SystemSnapshot};
use crate::i18n::tr;

fn t(s: &str) -> String {
    tr(s).into_owned()
}

fn t1(s: &str, a: impl std::fmt::Display) -> String {
    tr(s).replacen("{}", &a.to_string(), 1)
}

fn t2(s: &str, a: impl std::fmt::Display, b: impl std::fmt::Display) -> String {
    tr(s).replacen("{}", &a.to_string(), 1).replacen("{}", &b.to_string(), 1)
}

/// Pré-checagens obrigatórias antes de qualquer operação de BIOS (BitLocker + Conta Microsoft).
pub fn bios_prechecks(snap: &SystemSnapshot) -> Vec<(bool, String)> {
    let mut checks = Vec::new();
    match snap.security.bitlocker_status {
        Some(1) => checks.push((
            false,
            t("ALERTA BITLOCKER ATIVO em C:: salve a chave de recuperação de 48 dígitos na sua conta Microsoft antes de mexer na BIOS — atualizar a BIOS pode travar o Windows pedindo a chave."),
        )),
        Some(2) => checks.push((true, t("BitLocker em C: desligado — seguro atualizar a BIOS sem risco de bloqueio de criptografia."))),
        _ => checks.push((false, t("Status do BitLocker não confirmado: confira em Configurações > Privacidade e segurança > Criptografia de dispositivo antes de atualizar a BIOS."))),
    }
    if snap.security.microsoft_account {
        checks.push((
            false,
            t("Conta Microsoft detectada: atualizar a BIOS reseta o TPM e pode exigir redefinir o PIN do Windows Hello. Tenha sua senha e o app Authenticator à mão."),
        ));
    } else {
        checks.push((true, t("Conta local do Windows detectada (sem dependência de PIN Windows Hello na nuvem).")));
    }
    checks
}

/// Guia completo de PCIe / Link degradado / BIOS / DDU (usado na correlação C3 e PCIe degradado).
pub fn pcie_and_bios_guide(snap: &SystemSnapshot, include_ddu: bool) -> StepGuide {
    let board = if snap.smbios.board_product.is_empty() {
        "sua placa-mãe".to_string()
    } else {
        format!("{} {}", snap.smbios.board_manufacturer, snap.smbios.board_product).trim().to_string()
    };
    let bios_line = if snap.smbios.bios_version.is_empty() {
        "versão atual não informada".to_string()
    } else {
        format!("versão {} ({})", snap.smbios.bios_version, snap.smbios.bios_date)
    };
    let mut steps = vec![
        GuideStep {
            text: t("1. Desligue o PC da tomada, aperte o botão Power por 5 s para descarregar e reencaixe a placa de vídeo no slot PCIe x16 principal (se usar cabo riser, teste direto na placa-mãe e limpe suavemente os contatos dourados com borracha limpa)."),
            copy_block: None,
            shortcut: None,
        },
        GuideStep {
            text: t2(
                "2. Confira a BIOS da placa exata `{}` (atual: {}). Baixe somente a BIOS do modelo EXATO (atenção a sufixos como `(WI-FI)` vs `WIFI II`), coloque no pendrive FAT32 e atualize pelo utilitário da própria BIOS (EZ Flash / Q-Flash / M-Flash).",
                &board,
                &bios_line,
            ),
            copy_block: Some(board.clone()),
            shortcut: Some(("Reiniciar na BIOS".into(), Shortcut::ToolsFirmware)),
        },
        GuideStep {
            text: t("3. Após atualizar/revisar a BIOS, reative: XMP/DOCP (RAM na velocidade nominal), SVM / VT-x (virtualização), Above 4G Decoding + Re-Size BAR (desempenho GPU), e confira se PCIe Bifurcation está em Auto/x16."),
            copy_block: None,
            shortcut: None,
        },
        GuideStep {
            text: t("4. Se a largura/estabilidade PCIe continuar oscilando, teste fixar `PCIEX16 Link Speed = Gen 3` na BIOS para isolar ruído elétrico de slot/riser."),
            copy_block: None,
            shortcut: None,
        },
    ];
    if include_ddu {
        steps.push(GuideStep {
            text: t("5. Se os erros `nvlddmkm` / TDR persistirem com o link em x16 estável, faça instalação limpa do driver usando DDU em Modo de Segurança (desconectado da internet)."),
            copy_block: None,
            shortcut: Some(("Reiniciar em Modo de Segurança".into(), Shortcut::ToolsAdvanced)),
        });
    }
    StepGuide {
        title: t1("Guia passo a passo: Link PCIe e BIOS ({})", &board),
        risk_banner: t("RISCO FÍSICO/FIRMWARE: Nunca desligue a energia durante atualização de BIOS (EZ Flash). Se o BitLocker estiver ligado, salve a chave de recuperação antes."),
        prechecks: bios_prechecks(snap),
        steps,
    }
}

/// Guia focado apenas em atualização/configuração de BIOS (BIOS antiga, XMP/DOCP, SVM, Re-Size BAR).
pub fn bios_only_guide(snap: &SystemSnapshot, goals: &[&str]) -> StepGuide {
    let board = if snap.smbios.board_product.is_empty() {
        "placa-mãe".to_string()
    } else {
        format!("{} {}", snap.smbios.board_manufacturer, snap.smbios.board_product).trim().to_string()
    };
    let checklist = if goals.is_empty() {
        "XMP/DOCP, SVM/VT-x, Above 4G Decoding e Re-Size BAR".to_string()
    } else {
        goals.join(", ")
    };
    StepGuide {
        title: format!("Checklist de BIOS para {board}"),
        risk_banner: "Nunca interrompa a energia durante uma atualização de BIOS. Confira o modelo exato impresso na placa antes de baixar o arquivo.".into(),
        prechecks: bios_prechecks(snap),
        steps: vec![
            GuideStep {
                text: format!("1. Modelo exato identificado via SMBIOS: `{board}` (BIOS {} de {}).", snap.smbios.bios_version, snap.smbios.bios_date),
                copy_block: Some(board),
                shortcut: None,
            },
            GuideStep {
                text: format!("2. Entre na BIOS e ajuste/verifique: {checklist}."),
                copy_block: None,
                shortcut: Some(("Reiniciar na BIOS".into(), Shortcut::ToolsFirmware)),
            },
            GuideStep {
                text: "3. Salve e reinicie (F10) e clique em Revalidar agora no Prisma para confirmar que o valor mudou.".into(),
                copy_block: None,
                shortcut: None,
            },
        ],
    }
}

/// Guia de resgate de disco doente (NUNCA roda chkdsk /r; prioriza backup -> Offline -> cabo SATA).
pub fn failing_disk_guide(disk: &DiskSnap) -> StepGuide {
    let letters: Vec<String> = disk.volumes.iter().map(|v| format!("{}:", v.letter)).collect();
    let vol_text = if letters.is_empty() { format!("Disco {}", disk.number) } else { letters.join(", ") };
    let first_letter = disk.volumes.first().map_or('D', |v| v.letter);
    let mut steps = vec![
        GuideStep {
            text: t2("1. NÃO rode `chkdsk /r` em {} ({}): varreduras de superfície forçam leituras repetidas em setores morrendo e podem travar o disco de vez.", &vol_text, &disk.model),
            copy_block: None,
            shortcut: None,
        },
        GuideStep {
            text: t("2. Copie imediatamente os arquivos importantes usando a cópia resiliente do Prisma (lê uma vez, pula setores defeituosos e registra o que falhou)."),
            copy_block: None,
            shortcut: Some(("Abrir Cópia de disco com defeito".into(), Shortcut::ToolsCopy(first_letter))),
        },
    ];
    if !disk.is_windows_disk {
        steps.push(GuideStep {
            text: t("3. Depois do backup, coloque o disco em Offline (pela proposta S3 acima ou pelo Gerenciamento de Disco) para eliminar travamentos no Windows e nos desligamentos."),
            copy_block: None,
            shortcut: Some(("Abrir Gerenciamento de Disco".into(), Shortcut::DiskManagement)),
        });
        steps.push(GuideStep {
            text: t("4. Com o PC desligado da tomada, desconecte o cabo SATA e de energia do disco (ou troque o cabo SATA se suspeitar de mau contato) e substitua a unidade."),
            copy_block: None,
            shortcut: None,
        });
    } else {
        steps.push(GuideStep {
            text: t("3. Como este é o disco do Windows, clone/reinstale o sistema em um SSD saudável assim que o backup terminar."),
            copy_block: None,
            shortcut: Some(("Ver Discos e redes".into(), Shortcut::Disks)),
        });
    }
    StepGuide {
        title: t2("Plano de resgate: {} ({})", &vol_text, &disk.model),
        risk_banner: t("RISCO DE PERDA DE DADOS: Faça backup antes de qualquer ação. Nunca desplugue o cabo SATA com o PC ligado."),
        prechecks: vec![
            (!disk.is_windows_disk, if disk.is_windows_disk { t("Este é o disco do Windows: colocá-lo Offline é bloqueado por segurança.") } else { t("Disco secundário confirmado (não é o disco do Windows).") }),
        ],
        steps,
    }
}

/// Guia de exclusões de antivírus com lista real verificada no PC + regra fixa contra Downloads/navegadores.
pub fn av_exclusions_guide(snap: &SystemSnapshot, culprit_driver: &str) -> StepGuide {
    let av_name = if snap.memory.detected_av.is_empty() {
        culprit_driver.to_string()
    } else {
        snap.memory.detected_av.join(", ")
    };
    let copy_list = if snap.memory.av_exclusion_paths.is_empty() {
        "C:\\pagefile.sys".to_string()
    } else {
        snap.memory.av_exclusion_paths.join("\r\n")
    };
    StepGuide {
        title: t1("Exclusões recomendadas no antivírus ({})", &av_name),
        risk_banner: t("REGRA FIXA DE SEGURANÇA: Nunca adicione `Downloads`, Área de Trabalho ou pastas de navegadores às exclusões do antivírus. O Prisma nunca desativa sua proteção automaticamente."),
        prechecks: vec![
            (true, t1("{} pastas reais de compilação/jogos/cache verificadas neste PC.", snap.memory.av_exclusion_paths.len())),
            (false, t("Antivírus com Autodefesa bloqueiam alterações automáticas: adicione as pastas abaixo manualmente no painel do antivírus.")),
        ],
        steps: vec![
            GuideStep {
                text: t1("1. Abra o painel do {} > Proteção / Exceções de verificação em tempo real (e Advanced Threat Defense, se existir).", &av_name),
                copy_block: None,
                shortcut: None,
            },
            GuideStep {
                text: t("2. Copie e adicione apenas estas pastas verificadas de build, cache e bibliotecas de jogos (uma por linha):"),
                copy_block: Some(copy_list),
                shortcut: None,
            },
            GuideStep {
                text: t("3. Reinicie o PC após aplicar as exclusões para liberar o Kernel NonPaged Pool já acumulado e clique em Revalidar agora."),
                copy_block: None,
                shortcut: None,
            },
        ],
    }
}

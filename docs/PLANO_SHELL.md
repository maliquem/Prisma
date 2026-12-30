# Plano: Prisma Shell, Barra de Tarefas e Gerenciador de Arquivos (Paridade 100%)

Serve para: guiar a arquitetura, o roteiro técnico em 8 fases e o checklist de paridade 100% (Windows 11 + WinRust + recursos exclusivos do Prisma) para transformar o Prisma em substituto progressivo, modular e ultraleve do Shell, da Barra de Tarefas e do Explorador de Arquivos em Rust puro (`Direct2D` / `DirectComposition`).
Estado (2026-12-29): **Fases 1, 2, 3, 4, 5, 6, 7 e 8 concluídas — Paridade 100%** (`69/69` itens no checklist mestre: `9/9` Módulo 1 em `src/shell/` + `9/9` Módulo 2 em `src/start/` + `10/10` Módulo 3 em `src/control/` + `4/4` Módulo 4 em `src/calendar/` + `6/6` Módulo 5 em `src/bar/{tray.rs,native_tray.rs,island.rs}` + `10/10` Módulo 6 em `src/bar/{mod.rs,state.rs,appbar.rs,windows.rs,preview.rs,jumplist.rs,snap_vdesk.rs,render.rs,qa.rs}` + `src/shell/win_shortcuts.rs` + `11/11` Módulo 7 e `10/10` Módulo 8 em `src/files/` + Níveis de Adoção Progressiva 1–3 em `src/shell/adoption.rs` e `src/pages/adjust.rs`).
Próximo passo: manutenção contínua, telemetria de desempenho e empacotamento de release final.

---

## 1. Visão Arquitetural, Modos de Execução (CLI) & Níveis de Adoção Progressiva

O Prisma Shell segue o princípio de **processos separados por papel** e **zero impacto em jogos**: o hub principal continua leve na bandeja, enquanto a Barra e o Gerenciador de Arquivos sobem sob demanda com orçamento rígido de memória e latência.

### 1.1 Modos de Execução via Linha de Comando (CLI)

| Modo / Flag | Papel | Orçamento de RAM | Meta de Latência / Desempenho | Isolamento e Segurança |
|---|---|---|---|---|
| `prisma.exe` | Hub principal, serviços, bandeja e configurações | `< 28 MB` | Troca de página instantânea; `0 MB` VRAM dedicada ao minimizar | Mutex `Local\PrismaApp`, credenciais isoladas por SID |
| `prisma.exe --files [caminho]` | Gerenciador de Arquivos nativo (`Prisma Files`) | `< 18 MB` | Cold start `< 25 ms`; tamanhos de pasta MFT em `0 ms` | Multi-aba ou janela única configurável; COM assíncrono fora da thread da UI |
| `prisma.exe --bar` | Barra de Tarefas, Menu Iniciar, Bandeja e Central de Controle | `< 8 MB` | `120 Hz+` sem engasgos; `0,0%` CPU/GPU quando jogo em foco (**Game Focus Freeze**) | Desacoplada do `explorer.exe`; `SHAppBarMessage` nas 4 bordas |
| `prisma.exe --bar-watch=<pid>` | Sentinela de recuperação automática da barra nativa | `< 1,5 MB` | `0%` CPU em repouso (`WaitForSingleObject`); restaura `Shell_TrayWnd` em `< 50 ms` em queda/encerramento | Processo mínimo sem janela nem GDI; garante volta limpa mesmo em crash |

### 1.2 Os 3 Níveis de Adoção Progressiva

- [x] **Nível 1 — Companheiro (Zero risco, `explorer.exe` intacto):** mantém barra de tarefas e área de trabalho originais do Windows 11; habilita o `Prisma Files` (`--files`), interceptação opcional de atalhos (`Win+E`), QuickView (`Espaço`), Prisma Island / Barra flutuante e integração com a Área de Controle sem alterar o Shell padrão.
- [x] **Nível 2 — Substituição da Barra e do Explorador (`explorer.exe` vivo + Modo Teste de 15 Minutos):** oculta `Shell_TrayWnd` / `Shell_SecondaryTrayWnd` e ativa o `prisma.exe --bar` + `Prisma Files`, mantendo o processo `explorer.exe` vivo em segundo plano para máxima compatibilidade com diálogos legados e serviços de nuvem. Inclui **Modo Teste de 15 Minutos** com contagem regressiva e reversão automática caso a usuária não confirme.
- [x] **Nível 3 — Modo Puro (Sem `explorer.exe`):** o Prisma assume integralmente o Shell do usuário (`Winlogon\Shell` opcional com recuperação automática via `--bar-watch`), hospedando ícones da Área de Trabalho (`ReadDirectoryChangesW`), Barra de Tarefas, Menu Iniciar, Bandeja `Shell_NotifyIcon`, Snap Layouts, Áreas de Trabalho Virtuais e Central de Notificações WinRT/balões sem depender de `explorer.exe`.

---

## 2. Tabela de Reaproveitamento Direto (Subsistemas Existentes do Prisma)

Todo o núcleo pesado já existe e foi validado no Prisma; o Shell consome esses motores diretamente sem duplicar lógica nem reimplementar drivers ou protocolos.

| # | Subsistema Existente | Módulos no Repositório | O que é reaproveitado diretamente no Shell / Files / Bar |
|---|---|---|---|
| 1 | **MFT & Índice Instantâneo** | `src/sys/mft.rs` + `src/sys/index.rs` | Tamanhos de pasta em `0 ms` via MFT+USN Journal, Busca Global (`< 5 ms`) no Menu Iniciar/Barra, Treemap de uso de disco e detecção instantânea de mudanças locais. |
| 2 | **Motor de Cópias Verificadas** | `src/sys/copy.rs` + `src/paste.rs` | Cópias não bloqueantes em fila (NVMe unbuffered, clone de bloco CoW em ReFS, fila serializada para HDD), pausa/retomada, verificação `SHA-256`/`BLAKE3`, diálogo visual de conflito e progressão na `ITaskbarList3` / Prisma Island. |
| 3 | **Exclusão Rápida e Protegida** | `src/sys/erase.rs` + `src/erase.rs` | Exclusão paralela de árvores gigantes (Shift+Del Prisma) com elevação segura por arquivo UTF-8 temporário e proteção contra junções/symlinks maliciosos. |
| 4 | **Lembretes & Sincronia** | `src/reminders/` (`mod.rs`, `notify.rs`, `p2p.rs`, `sound.rs`, `sync_drive.rs`, `telegram.rs`) | Calendário da barra sincronizado em tempo real, entrada rápida em linguagem natural (`18:30 ...`), alarmes WASAPI, notificações P2P via `iroh`, Telegram Bot, Google Drive e gatilhos de URL/`.exe`. |
| 5 | **Surround DTS 5.1 & Áudio** | `src/sys/surround/` + `src/sys/eq.rs` + `src/sys/audio.rs` | Alternância ao vivo do Surround DTS Core 5.1 (`10,67 ms`), seletor de perfil do Equalizador 5.1/Estéreo, mixer de volume e roteamento por programa e troca de saída/entrada na Área de Controle. |
| 6 | **HDR10 & Tela Virtual (VDD)** | `src/sys/hdr.rs` + `src/sys/vdd.rs` | Alternância de `HDR10`, leitura de EDID/formato de tela e `SDR White Level` (`src/sys/hdr.rs`, a ser estendido na Fase 7 com escrita de brilho interno + DDC/CI) e controle da Tela Virtual (`Virtual Display Driver`). |
| 7 | **Energia, CPU Sets & RAM** | `src/sys/power.rs` + `src/sys/cpusets.rs` | Seletor de plano de energia/Modo Jogo, otimização de RAM com leitura em MB, vínculo de `.exe` a perfis de Jogo/CPU Sets/Surround diretamente pelo menu de contexto do Files. |
| 8 | **Captura HDR10, OCR & Replay** | `src/capture/` (`shot.rs`, `hdr.rs`, `nvenc.rs`, `amf.rs`, `mod.rs`) | `PrtSc`/`Win+Shift+S` com captura SDR/HDR10, OCR e fixação na tela, além de `Win+Shift+R`/`Win+Alt+R` para gravação e replay NVENC/AMF com barra de progresso no Prisma Island. |
| 9 | **Arquivos P2P & Backup Drive** | `src/stream/files.rs` + `src/backup/` | Submenu exclusivo `prisma://` (envio P2P direto via `iroh` com `BLAKE3`), envio direto ao Google Drive, fixação/desidratação `cfapi` e histórico/snapshots. |
| 10 | **Controles & Navegação por Gamepad** | `src/sys/pads.rs` + `src/sys/nav.rs` | Leitura real de bateria (%) dos controles DualSense/DualShock 4/Xbox/Switch no painel Bluetooth/rodapé e navegação completa do Files/Iniciar por controle. |

---

## 3. Roteiro Técnico de Implementação em 8 Fases

- [x] **Fase 1 — Núcleo Visual & Motor de Temas (`src/shell/`):** pipeline único `Direct2D` + `DirectComposition` por monitor (Per-Monitor DPI V2), paleta dinâmica em espaço perceptual `OKLCH` com contraste automático `APCA`/`WCAG`, controles independentes de opacidade (`35%–100%`) e desfoque DWM/DirectComposition (`0–40 px`), 6 presets nativos de material, salvamento em `.prisma-cfg.zip`/Backup Drive, motor de papéis de parede (estático, apresentação, vídeo em loop com `0%` GPU quando oculto, Wallpaper Engine e tonemapping HDR10 `.jxr` → SDR) e IPC `PrismaShellThemeShm` com hot-reload `< 2 ms`.
- [x] **Fase 2 — Explorador Estrutural (`src/files/`):** abas nativas + opção de janela única, modo `Dual-Pane (F3)` com cópia/movimentação rápida (`F5`/`F6`), `Colunas Miller (F4)`, navegação Voltar/Avançar/Acima/botões X do mouse/histórico/Breadcrumb clicável + `Ctrl+L` com autocompletar (`%VAR%`, `shell:*`), barra lateral modular (Acesso Rápido, Este Computador com SMART, Lixeira com esvaziar/restaurar em fundo, OneDrive/DriveFS/Dropbox, WSL, SMB `\\servidor` com fixação, MTP `IPortableDevice` e desbloqueio BitLocker), selos `cfapi` nativos (`0x0044_1000`, zero hidratação acidental), visões Detalhes/Lista/Ícones/Blocos com miniaturas GPU SDR+HDR10 (`.jxr`, AVIF, WebP, SVG, vídeo), agrupamento e cálculo de tamanho de pastas em `0 ms` via MFT+USN.
- [x] **Fase 3 — Operações, Visualização Rápida & Menus de Contexto:** `QuickView` (`Espaço` ou hover opcional) para imagens SDR/HDR10 `.jxr`, áudio/vídeo com forma de onda, código, Markdown, PDF, fontes e arquivos compactados; integração total de `copy.rs` e `erase.rs`; navegação virtual e compressão/extração multi-núcleo (`.zip`, `.7z`, `.tar.gz`, `.rar`) + montagem `.iso`/`.vhdx`; diário transacional `Ctrl+Z`/`Ctrl+Y` e renomeação em lote com regex e prévia (`F2`); interceptação de `explorer.exe /select,`, sincronia ao vivo com `IFileDialog` (Abrir/Salvar como), menu de arrastar com botão direito e arquitetura de menu de contexto `< 4 ms` com extensões COM (`IContextMenu`/`IContextMenu3`) fora da thread da UI + Propriedades multi-abas, Treemap `0 ms` e File Locksmith (`RmGetList`).
- [x] **Fase 4 — Barra de Tarefas (`src/bar/`):** ancoragem `SHAppBarMessage` nas 4 bordas (Topo, Base, Esquerda, Direita), auto-ocultar inteligente nas 4 bordas em `120 Hz+` (Nunca, Sempre, Ao encostar janela), alinhamento centralizado ou à esquerda (com Iniciar no canto extremo opcional), barras independentes por monitor com reordenação por arraste e arraste pelo botão do meio na barra de título para enviar janelas entre monitores, modos de agrupamento + suporte completo a `ITaskbarList3`/`ITaskbarList4` (progresso, selos, piscar, botões de miniatura), miniaturas DWM ao vivo em `60 fps` + Peek + fechar no botão do meio/`×`, Jump Lists + arrastar arquivo no ícone + `Shift`/meio para nova instância + `Ctrl+Shift+Clique` Admin, **Game Focus Freeze** (`0,0%` uso com jogo em foco), Modo Teste de 15 Minutos e sentinela `--bar-watch=<pid>` (`< 50 ms`).
- [x] **Fase 5 — Bandeja do Sistema (`Shell_NotifyIcon`) & Prisma Island:** host completo de `Shell_NotifyIcon` v0–v4 + `Shell_NotifyIconGetRect` HiDPI, gaveta de transbordo `^` personalizável persistida por `.exe`+GUID, encaminhamento fiel de clique esquerdo/direito/meio/duplo-clique + rolagem na roda do mouse para volume (`±2%`) + tooltips Direct2D, ícones nativos modulares (Rede, Som, Bateria, Idioma de entrada `Win+Espaço`, Indicador de privacidade Microfone/Câmera, Ejetar USB seguro, Teclado Virtual, Lixeira opcional, medidor compacto CPU/GPU/RAM), alternância de bandeja em todos os monitores vs. principal e `Prisma Island / View Bar` opcional (relógio, SMTC, progresso ao vivo de cópia/download/captura HDR10, controles ao passar o mouse e congelamento em `0%` nos jogos).
- [x] **Fase 6 — Menu Iniciar, Busca Global MFT & Executar:** grade de aplicativos fixados com reordenação por arraste, pastas/grupos e colunas configuráveis; Todos os Aplicativos `A–Z` + visão por Categorias (Win32 + MSIX/Store `AppUserModelId` + PWAs + jogos); menu de contexto completo + Jump Lists nos itens; Recentes 100% opcionais (zero anúncios/zero Bing) + atalhos de pastas de perfil; perfil do usuário e menu de Energia (Bloquear, Suspender, Hibernar, Reiniciar, Reiniciar para UEFI BIOS, Desligar, Sair) com confirmação e aviso de transferências ativas; Busca Global (`Win`/`Win+S`/`Win+Q`/`Alt+Espaço`) `< 5 ms` via `mft.rs`+`index.rs`; busca de conteúdo `text:` com escopo e estrangulamento de I/O (código/texto/PDF/Office); calculadora/conversor inline + comandos `kill`/`:porta`; modo Executar `Win+R` integrado com histórico, autocompletar por `Tab` e `Ctrl+Shift+Enter` como Admin.
- [x] **Fase 7 — Área de Controle, Calendário & Central de Notificações:** grade fluida de Configurações Rápidas sem truncamento + editor de blocos, subpainel inline de Rede/Wi-Fi/Ethernet/VPN, subpainel Bluetooth com conectar/desconectar e bateria real (`pads.rs`), blocos nativos completos (Avião, Economia de Energia, Luz Noturna + Kelvin, Ponto de Acesso, Projetar `Win+P`, Legendas ao Vivo, Acessibilidade, Transmitir `Win+K`, Compartilhamento por Proximidade, Tema Claro/Escuro do Windows, Não Perturbe), Volume Mestre + troca de saída + Mixer inline por aplicativo (`audio.rs`), Brilho Híbrido (interno + DDC/CI + equilíbrio SDR-em-HDR) + `HDR10` (`hdr.rs`), `Surround DTS 5.1` + `Equalizador 5.1/Estéreo` (`eq.rs`), Plano de Energia/Modo Jogo + `Otimizar RAM` (leitura em MB) + `Tela Virtual (VDD)`, cartão `SMTC` com capa e barra de busca clicável, rodapé com baterias/Configurações/ajustes da Barra, Calendário navegável sincronizado com `src/reminders/` (entrada natural `18:30 ...`), relógio com segundos opcionais + 2 fusos extras + Foco/Pomodoro e Central de Notificações real (WinRT Toasts + balões `NIF_INFO` com ou sem `explorer.exe`). (`src/control/` + `src/calendar/` concluídos; `--control-smoke-test`, `--calendar-smoke-test` e capturas QA aprovadas).
- [x] **Fase 8 — Área de Trabalho Nível 3, Snap Layouts, Áreas Virtuais & Suíte `Win+*`:** host de ícones da Área de Trabalho com `ReadDirectoryChangesW` (atualização automática, ocultar/escalar ícones, layouts salvos por perfil de monitor), Motor de Papéis de Parede HDR10/Vídeo/Slideshow (`0,0%` GPU ocluído + Wallpaper Engine), Snap Layouts independentes do Explorer (`Win+Z`/arraste no topo) + `Win+Setas`, Visão de Tarefas / Áreas de Trabalho Virtuais (`Win+Tab`, `Win+Ctrl+Setas`, `Win+Ctrl+1..9`), suíte completa de atalhos globais `Win+*` (`Win+1..9`, `Win+D`, `Win+E`, `Win+I`, `Win+R`, `Win+X`, `Win+L`, `Win+V` histórico de área de transferência, `Win+.`, `Ctrl+Shift+Esc`, `PrtSc`/`Win+Shift+S` HDR10+OCR+fixação via `src/capture/`, `Win+Shift+R`/`Win+Alt+R` gravação e replay NVENC/AMF) e Níveis de Adoção Progressiva 1–3 (`src/shell/{wallpaper.rs,adoption.rs,win_shortcuts.rs}` + `src/bar/snap_vdesk.rs` + `src/files/desktop.rs` + aba `Prisma Shell` em `src/pages/adjust.rs`; `--desktop-smoke-test` e capturas QA aprovadas).

---

## 4. Checklist Mestre de Paridade 100% (69 Itens em 8 Módulos)

Legenda de origem: `[Win11]` = paridade nativa com o Windows 11 · `[WinRust]` = capacidades modernas de shell/arquivos em Rust · `[Prisma]` = recursos exclusivos integrados do Prisma.

### Módulo 1 — Motor Visual, Materiais & Motor de Temas (`9/9`)

- [x] **1.1** `[Win11]` `[WinRust]` Cor de destaque personalizada e sincronização automática com `DwmGetColorizationColor` do Windows.
- [x] **1.2** `[WinRust]` `[Prisma]` Cores independentes de superfície em espaço `OKLCH` com ajuste automático de contraste `APCA`/`WCAG` para texto e bordas.
- [x] **1.3** `[WinRust]` Controles deslizantes independentes de opacidade (`35%–100%`) para Barra, Flyouts e `Prisma Files`.
- [x] **1.4** `[WinRust]` Raio de desfoque DWM/DirectComposition ajustável de `0` a `40 px`.
- [x] **1.5** `[WinRust]` `[Prisma]` 6 presets prontos de material/estilo: `Obsidian Matte`, `Liquid Glass`, `Graphite`, `Abyssal`, `Editorial Light` e `Compact Classic`.
- [x] **1.6** `[Prisma]` Salvamento e restauração de Visuais Salvos dentro do pacote `.prisma-cfg.zip` e do backup no Google Drive.
- [x] **1.7** `[Win11]` `[WinRust]` Dimensionamento Per-Monitor DPI V2 para altura da Barra, tamanho dos ícones, bandeja e raios de canto.
- [x] **1.8** `[Win11]` `[Prisma]` Motor de papéis de parede com imagem estática, apresentação de slides, vídeo em loop (`0%` GPU quando ocluído), compatibilidade com Wallpaper Engine e tonemapping HDR10 `.jxr` → SDR.
- [x] **1.9** `[Prisma]` Recarregamento instantâneo de tema via memória compartilhada `PrismaShellThemeShm` em `< 2 ms` entre todos os processos do Shell.

### Módulo 2 — Menu Iniciar, Busca Global & Executar (`9/9`)

- [x] **2.1** `[Win11]` `[WinRust]` Grade de aplicativos fixados com reordenação por arraste, pastas/grupos e seleção de número de colunas.
- [x] **2.2** `[Win11]` Lista Todos os Aplicativos (`A–Z`) + visão por Categorias cobrindo Win32, MSIX/Store (`AppUserModelId`), PWAs e jogos.
- [x] **2.3** `[Win11]` Menu de contexto completo e Jump Lists diretamente nos itens do Menu Iniciar.
- [x] **2.4** `[Win11]` `[WinRust]` Seção Recentes 100% opcional (zero anúncios, zero Bing, zero telemetria) + atalhos rápidos para pastas do perfil.
- [x] **2.5** `[Win11]` `[Prisma]` Perfil do usuário e menu de Energia (`Bloquear`, `Suspender`, `Hibernar`, `Reiniciar`, `UEFI BIOS`, `Desligar`, `Sair`) com confirmação configurável e aviso de transferências/cópias ativas.
- [x] **2.6** `[Win11]` `[Prisma]` Busca Global (`Win`, `Win+S`, `Win+Q`, `Alt+Espaço`) em `< 5 ms` usando diretamente `mft.rs` + `index.rs`.
- [x] **2.7** `[WinRust]` `[Prisma]` Busca por conteúdo `text:` com escopo definido e estrangulamento de I/O (código, texto puro, PDF e documentos Office).
- [x] **2.8** `[WinRust]` `[Prisma]` Calculadora/conversor inline e comandos operacionais diretos (`kill`, `:porta`) na caixa de busca.
- [x] **2.9** `[Win11]` `[WinRust]` Modo Executar `Win+R` integrado com histórico persistido, autocompletar por `Tab` e `Ctrl+Shift+Enter` elevado como Administrador.

### Módulo 3 — Área de Controle, Áudio/Surround & Mídia (`10/10`)

- [x] **3.1** `[Win11]` `[WinRust]` Grade fluida de Configurações Rápidas sem truncamento de rótulos + editor para adicionar/reordenar/ocultar blocos.
- [x] **3.2** `[Win11]` Subpainel inline de Rede (`Wi-Fi`, `Ethernet` e perfis `VPN`) sem precisar abrir as Configurações do Windows.
- [x] **3.3** `[Win11]` `[Prisma]` Subpainel inline de Bluetooth com conectar/desconectar dispositivos pareados e leitura real de bateria `%` (inclusive controles via `pads.rs`).
- [x] **3.4** `[Win11]` Conjunto completo de blocos nativos: Modo Avião, Economia de Energia, Luz Noturna (+ temperatura em Kelvin), Ponto de Acesso Móvel, Projetar (`Win+P`), Legendas ao Vivo, Acessibilidade, Transmitir (`Win+K`), Compartilhamento por Proximidade, alternância Tema Claro/Escuro do Windows e Não Perturbe.
- [x] **3.5** `[Win11]` `[Prisma]` Controle de Volume Mestre + seletor de dispositivo de saída + Mixer inline de volume e roteamento por aplicativo (`audio.rs`).
- [x] **3.6** `[Win11]` `[Prisma]` Controle deslizante de Brilho Híbrido (painel interno + monitores externos DDC/CI + equilíbrio SDR-em-HDR) e alternância `HDR10` (`hdr.rs`).
- [x] **3.7** `[Prisma]` Botão ao vivo de `Surround DTS 5.1` e seletor rápido de perfil do `Equalizador 5.1/Estéreo` (`eq.rs`).
- [x] **3.8** `[Prisma]` Seletor de Plano de Energia / Modo Jogo, ação `Otimizar RAM` com leitura real em MB liberados e alternância da `Tela Virtual (VDD)`.
- [x] **3.9** `[Win11]` Cartão completo de mídia `SMTC` com arte do álbum, metadados e barra de progresso clicável (seek).
- [x] **3.10** `[Win11]` `[Prisma]` Rodapé com bateria do sistema e periféricos, atalho `Configurações (Win+I)` e acesso direto às configurações da Barra.

### Módulo 4 — Calendário, Relógio, Lembretes & Notificações (`4/4`)

- [x] **4.1** `[Win11]` `[Prisma]` Calendário navegável por mês e ano (`^`/`v`, botão Hoje, início na segunda ou domingo, semanas ISO, feriados e marcadores de lembretes).
- [x] **4.2** `[Win11]` `[WinRust]` Relógio com exibição opcional de segundos, até 2 fusos horários extras e cronômetro Foco/Pomodoro integrado.
- [x] **4.3** `[Prisma]` Entrada rápida de lembrete em linguagem natural (`18:30 ...`) ligada diretamente ao motor `src/reminders/` (Google Drive, Telegram Bot, `iroh` P2P, alarme WASAPI e gatilhos de URL/`.exe`).
- [x] **4.4** `[Win11]` `[Prisma]` Central de Notificações real (WinRT Toasts + balões `NIF_INFO` funcionando com ou sem `explorer.exe`), agrupamento por aplicativo, clique para expandir, botões de ação, botão `×` de dispensar, `Limpar tudo` e supressão automática em Não Perturbe ou Jogo em foco.

### Módulo 5 — Bandeja do Sistema (`Shell_NotifyIcon`) & Prisma Island (`6/6`)

- [x] **5.1** `[Win11]` Host completo do protocolo `Shell_NotifyIcon` v0–v4 + resposta HiDPI fiel a `Shell_NotifyIconGetRect`.
- [x] **5.2** `[Win11]` Gaveta de transbordo `^` personalizável (arrastar para fixar ou ocultar) com ordem persistida por executável + GUID.
- [x] **5.3** `[Win11]` Encaminhamento fiel de cliques (esquerdo, direito, meio, duplo-clique), rolagem do mouse no som (`±2%`) e tooltips em Direct2D.
- [x] **5.4** `[Win11]` `[Prisma]` Ícones nativos modulares: Rede, Som, Bateria, Idioma de Entrada (`Win+Espaço`), indicador de privacidade Microfone/Câmera, Ejeção Segura de USB, Teclado Virtual, Lixeira opcional e medidor compacto CPU/GPU/RAM.
- [x] **5.5** `[Win11]` Opção explícita de exibir a bandeja completa em todos os monitores ou apenas no monitor principal.
- [x] **5.6** `[Prisma]` `Prisma Island / View Bar` opcional exibindo relógio, `SMTC`, progresso ao vivo de cópia/download/captura HDR10, controles expansíveis ao passar o mouse e congelamento em `0%` durante jogos.

### Módulo 6 — Barra de Tarefas, Janelas, Atalhos `Win+*` & Resiliência (`10/10`)

- [x] **6.1** `[Win11]` `[WinRust]` Ancoragem nas 4 bordas da tela (`Topo`, `Base`, `Esquerda`, `Direita`) respeitando área de trabalho via `SHAppBarMessage`.
- [x] **6.2** `[Win11]` `[WinRust]` Auto-ocultar inteligente nas 4 bordas (`Nunca`, `Sempre`, `Ao encostar janela`) com animação suave em `120 Hz+`.
- [x] **6.3** `[Win11]` `[WinRust]` Alinhamento centralizado ou à esquerda dos ícones, com opção de manter o botão Iniciar fixo no canto extremo.
- [x] **6.4** `[Win11]` `[WinRust]` Barras independentes por monitor, reordenação de ícones por arraste e arraste pelo botão do meio na barra de título para enviar a janela ao próximo monitor.
- [x] **6.5** `[Win11]` Modos de agrupamento de janelas + implementação completa de `ITaskbarList3`/`ITaskbarList4` (barra de progresso, selos de sobreposição, alerta piscando e botões nas miniaturas).
- [x] **6.6** `[Win11]` Miniaturas ao vivo DWM em `60 fps` ao passar o mouse, Peek da janela e fechamento rápido pelo botão do meio ou `×`.
- [x] **6.7** `[Win11]` Jump Lists no clique direito, arrastar e soltar arquivo sobre o ícone do app, `Meio`/`Shift+Clique` para nova instância e `Ctrl+Shift+Clique` para abrir como Administrador.
- [x] **6.8** `[Win11]` `[WinRust]` Snap Layouts independentes do Explorer (`Win+Z` / arraste no topo), encaixe por `Win+Setas` e Visão de Tarefas / Áreas de Trabalho Virtuais (`Win+Tab`, `Win+Ctrl+Setas`, `Win+Ctrl+1..3`).
- [x] **6.9** `[Win11]` `[Prisma]` Suíte completa de atalhos globais `Win+*`: `Win+1..9`, `Win+D`, `Win+E`, `Win+I`, `Win+R`, `Win+X`, `Win+L`, `Win+V` (histórico de área de transferência), `Win+.` (seletor de emojis/símbolos), `Ctrl+Shift+Esc`, `PrtSc`/`Win+Shift+S` (captura HDR10 + OCR + fixação via `src/capture/`) e `Win+Shift+R`/`Win+Alt+R` (gravação e replay NVENC/AMF).
- [x] **6.10** `[Prisma]` Modo Teste de 15 Minutos para substituição segura da Barra, sentinela `--bar-watch=<pid>` (`< 50 ms`) e `0,0%` de uso no **Game Focus Freeze**.

### Módulo 7 — Prisma Files (`src/files/`): Navegação, Motores & Área de Trabalho (`11/11`)

- [x] **7.1** `[Win11]` `[WinRust]` Abas nativas + opção de abrir pastas na mesma janela + `Dual-Pane (F3)` (com `F5` copiar / `F6` mover entre painéis) + `Colunas Miller (F4)`.
- [x] **7.2** `[Win11]` `[WinRust]` Navegação completa: Voltar, Avançar, Acima, botões X1/X2 do mouse, histórico recente, Breadcrumb interativo por segmento e barra `Ctrl+L` com autocompletar (`%AMBIENTE%`, `shell:*`).
- [x] **7.3** `[Win11]` `[WinRust]` Barra lateral modular: Acesso Rápido fixável, Este Computador com leitura SMART, Lixeira (esvaziar/restaurar em segundo plano), OneDrive/Google DriveFS/Dropbox, distribuições WSL, compartilhamentos SMB `\\servidor` com fixação, celulares/câmeras MTP via `IPortableDevice` e desbloqueio BitLocker.
- [x] **7.4** `[Win11]` `[WinRust]` Selos de status de nuvem `cfapi` de primeira classe (`0x0044_1000`) exibindo estado local/nuvem/sincronizando sem nunca provocar hidratação acidental de arquivos online-only.
- [x] **7.5** `[Win11]` `[Prisma]` Modos de visão Detalhes, Lista, Ícones e Blocos com miniaturas aceleradas em GPU (SDR + HDR10 `.jxr`, AVIF, WebP, SVG e vídeo), agrupamento por critério e cálculo de tamanho de pastas em `0 ms` via MFT+USN.
- [x] **7.6** `[WinRust]` `[Prisma]` `QuickView` (`Espaço` ou hover opcional) com visualização instantânea de imagens SDR e HDR10 `.jxr`, áudio/vídeo com forma de onda, código-fonte com realce, Markdown, PDF, fontes e conteúdo de arquivos compactados.
- [x] **7.7** `[Prisma]` Motor de operações não bloqueantes via `copy.rs` (I/O unbuffered NVMe, clone de bloco CoW em ReFS, fila dedicada em HDD, pausa/retomada, `SHA-256`/`BLAKE3`, diálogo visual de conflitos) e `erase.rs`.
- [x] **7.8** `[Win11]` `[WinRust]` Navegação virtual dentro de pacotes e compressão/extração multi-núcleo para `.zip`, `.7z`, `.tar.gz` e `.rar`, além de montagem nativa de `.iso` e `.vhdx`.
- [x] **7.9** `[Win11]` `[WinRust]` Diário transacional de desfazer/refazer (`Ctrl+Z`/`Ctrl+Y`) e renomeação em lote (`F2`) com suporte a expressões regulares e prévia em tempo real.
- [x] **7.10** `[Win11]` `[Prisma]` Interceptação de `explorer.exe /select,`, sincronização ao vivo com caixas `IFileDialog` (Abrir/Salvar como), menu completo ao arrastar com o botão direito e navegação completa por teclado, mouse ou controles DualSense/Xbox (`nav.rs`).
- [x] **7.11** `[Win11]` `[Prisma]` Host de ícones da Área de Trabalho para o Nível 3 com atualização automática via `ReadDirectoryChangesW`, ocultar/escalar ícones e layouts salvos por perfil de monitor.

### Módulo 8 — Menus de Contexto, Extensões & Propriedades (`10/10`)

- [x] **8.1** `[Win11]` Menu do fundo da Pasta/Área de Trabalho com `Novo >` dinâmico lendo todos os registros `ShellNew`, `Colar`, `Colar atalho`, `Colar verificado (SHA-256)` e `Colar imagem da área de transferência como .png`.
- [x] **8.2** `[Win11]` `[WinRust]` Ações rápidas no fundo da pasta: `Desfazer / Refazer <operação>`, `Terminal >` (normal e Administrador), abrir no VS Code/Cursor, `Exibir >`, `Classificar por >` e `Agrupar por >`.
- [x] **8.3** `[WinRust]` Alternadores rápidos estilo WinRust direto no menu: Prévia ao passar o mouse, Itens ocultos + extensões, Todas as pastas na mesma janela, Pasta inicial, Calcular tamanho das pastas automaticamente, Abrir `.zip` no app padrão e Confirmar exclusão na Lixeira.
- [x] **8.4** `[Win11]` `[Prisma]` `Uso de disco da pasta` (Treemap em `0 ms` via MFT), `Atualizar`, `Propriedades` e botão para alternar para o menu clássico completo do Windows.
- [x] **8.5** `[Win11]` `[WinRust]` Menu do item: `Abrir`, `Abrir em nova aba / novo painel`, `Abrir com >`, `Executar como Administrador` e `Definir como papel de parede`.
- [x] **8.6** `[Win11]` `[WinRust]` Manipulação de itens: `Recortar`, `Copiar`, `Copiar caminho`, `Copiar caminho POSIX/WSL`, `Criar atalho`, `Link simbólico / Hardlink`, `Enviar para >`, `Renomear` e `Excluir` (Lixeira ou Exclusão Protegida do Prisma).
- [x] **8.7** `[Win11]` `[WinRust]` `Compactar para >` (`.zip` / `.7z` / extrair aqui ou em subpasta) e `Abrir no Terminal`.
- [x] **8.8** `[WinRust]` `[Prisma]` `Integridade e Assinatura >` com cálculo de `SHA-256`, `BLAKE3` e `MD5` (com comparação direta contra a área de transferência) e verificação de assinatura Authenticode/ECDSA.
- [x] **8.9** `[Prisma]` Submenu exclusivo do Prisma: compartilhamento P2P `prisma://`, Backup para o Google Drive, Fixar/Liberar espaço `cfapi`, desbloqueio de arquivos em uso via `RmGetList` (File Locksmith) e vincular `.exe` a perfil de Jogo / Surround 5.1 / CPU Sets.
- [x] **8.10** `[Win11]` `[WinRust]` Carregamento assíncrono de extensões COM `IContextMenu`/`IContextMenu3` fora da thread da UI (`< 4 ms` no menu principal), Compartilhar nativo do Windows (`IDataTransferManagerInterop`), janela de Propriedades multi-abas (Geral, Segurança ACL, Hashes, Versões Anteriores/Locksmith, MediaInfo/HDR) e `Mostrar mais opções`.

<h1><picture><source media="(prefers-color-scheme: dark)" srcset="res/logo.svg"><img src="res/logo-on-light.svg" alt="Prisma" height="64"></picture></h1>

[English](README.md) · **Português (Brasil)** · [Español](README.es.md) · [Русский](README.ru.md) · [简体中文](README.zh-CN.md)

Utilitário leve para Windows 11, todo em Rust, com desenho próprio em Direct2D/DirectWrite sem framework de interface (**0 MB** de VRAM dedicada da GPU e buffers liberados ao minimizar). Fica na bandeja, só carrega o que está em uso e cabe em um único `Prisma.exe` (~31 MB, v5.0.0). Substitui o Gerenciador de Tarefas e reúne as ferramentas que power users e quem joga no PC costumam juntar uma a uma.

**[Baixar a versão mais recente](https://github.com/maliquem/Prisma/releases/latest)** · **[Guia: todas as funções explicadas](docs/guide/GUIA.md)**

[![Buy Me a Coffee at ko-fi.com](https://ko-fi.com/img/githubbutton_sm.svg)](https://ko-fi.com/maliquem)

![Prisma Hub — Central Início, faixa de saúde, módulos fixados e chaves rápidas](docs/home.png)

## Capturas de tela

| Monitor e ProBalance | Desempenho e Otimizador de RAM |
| --- | --- |
| ![Monitor com topologia física de núcleos e ProBalance](docs/monitor.png) | ![Gráficos de Desempenho e otimizador de RAM/Standby em 2 níveis](docs/perf.png) |
| **Diagnóstico (12 Correlações)** | **Paleta de Comandos (`Ctrl + K`)** |
| ![Diagnóstico determinístico do sistema em 4 camadas](docs/diag.png) | ![Paleta Ctrl+K sobre o Prisma Hub](docs/palette.png) |
| **Medidor e Limitador 2.0** | **Widget Flutuante e na Barra de Tarefas** |
| ![Medidor e controles do Limitador 2.0](docs/meter.png) | ![Estilos do Widget e 11 opções de telemetria](docs/widget.png) |
| **Surround DTS 5.1 (HDMI/eARC)** | **Equalizador 6 Canais Paramétrico/Gráfico** |
| ![Ponte nativa Surround DTS Core 5.1](docs/surround.png) | ![Equalizador 5.1/7.1 em 6 canais](docs/equalizer.png) |
| **Backup em Nuvem (Google Drive)** | **Downloads (HTTP/2, Torrent e HLS)** |
| ![Estado do Backup no Google Drive](docs/backup.png) | ![Gerenciador de Downloads multiconexão](docs/downloads.png) |

## Primeiros passos

O Prisma é um único arquivo, `Prisma.exe`. O Windows pode avisar sobre editor desconhecido na primeira vez, porque o arquivo não tem assinatura digital Authenticode (as atualizações internas usam assinatura criptográfica P-256 própria do Prisma).

Ao abrir pela primeira vez, a tela de boas-vindas pergunta se você quer instalar, dar permissão de administrador, substituir o Gerenciador de Tarefas, substituir a cópia do Windows (o `Ctrl+V` nas pastas do Explorer pela janela de cópia do Prisma) e ativar o **Shift+Del do Prisma** (exclusão permanente mais rápida nas pastas do Explorer e na Área de Trabalho). As três primeiras vêm marcadas; as duas últimas, não, e o Windows pede a permissão uma vez só. A tela também abre o guia, que explica cada função, o que dá e o que não dá para fazer. Ela só aparece uma vez, a não ser que você desmarque **Não mostrar novamente**.

Um segundo passo lista as funções do Prisma com busca ao vivo, contador de ativas/total e 4 perfis rápidos em 1 clique (**Jogos & Desempenho**, **Produtividade & Silêncio**, **Completo**, **Essencial**). Desmarque as que você não vai usar: elas somem da barra lateral e param de rodar em segundo plano. Dá para mudar depois em **Configurações**, aba **Funções** (com busca e **Perfis rápidos de funções**). Na aba **Exportar** de **Configurações**, você também salva e restaura pacotes `.prisma-cfg.zip` escolhendo quais das 15 funções entram (incluindo arquivos extras de configuração), sem chaves de API, tokens nem identidades do aparelho, avisando sobre funções desligadas, adaptando automaticamente os caminhos de programas e jogos no outro PC e com **Desfazer última importação** em 1 clique via backup lateral.

- **Portátil:** rode de qualquer pasta. As configurações ficam em `PrismaData`, ao lado do programa, e nada é registrado no Windows. Com administrador, o Windows pergunta a cada abertura.
- **Instalado:** o Prisma vai para Arquivos de Programas, ganha atalho no menu Iniciar e aparece na lista de programas do Windows. Com administrador, abre sem perguntar. Também dá para instalar depois, em **Configurações**.

A versão instalada inicia com o Windows por padrão, e você desliga isso em **Configurações**. A portátil não inicia com o Windows. O Gerenciador de Tarefas pode ser substituído nas duas, mas na portátil o atalho para de funcionar se você mover ou apagar o arquivo.

A barra superior traz a busca rápida **`Ctrl + K`** (paleta de comandos com até 5 páginas recentes, busca por iniciais e ações rápidas), a pílula do plano de energia atual e os botões do guia, **Novidades** (`CHANGELOG.md`) e **Reportar bug**.

A interface vem em português do Brasil, inglês, espanhol, russo e chinês simplificado. O Prisma começa no idioma do Windows, e você troca em **Configurações**. O guia e as novidades de cada versão vêm em português e inglês; nos outros idiomas, aparecem em inglês. Textos que vêm do próprio Windows, como descrições de serviços e saída de comandos, ficam no idioma do Windows.

## Atualizações

O Prisma procura nesta página uma vez por dia. Quando há versão nova e você abre a janela, ele pergunta se quer atualizar. Minimizado ou na bandeja, ele não interrompe. Se você responder Sim, ele baixa o arquivo daqui em partes, confere o hash SHA-256 e a assinatura P-256 da versão, troca o programa e reinicia. A busca não envia dados seus. Marque **Não mostrar de novo** na pergunta, ou desligue em **Configurações**, para parar. Na versão instalada, o Windows pede permissão se o Prisma não estiver como administrador.

## Funções

### Sistema e Monitoramento

- **Início e paleta de comandos (`Ctrl + K`):** central no topo da barra lateral (com grupos dobráveis) reunindo **faixa de saúde e alertas** ao vivo (CPU/GPU `>= 85 °C`, disco do sistema `< 15 GB`, jogo ativo, contagem de **Auto-Ducking** e lembretes adiados em DND), **módulos fixados** personalizáveis (`+ Fixar`, escolha entre 31 funções ativas, 6 padrões), chaves rápidas e **Top 3 jogos ativos** com etiqueta da engine. O `Ctrl + K` fixa até 5 páginas recentes, aceita busca por iniciais e oferece mais de 8 ações rápidas (Surround DTS 5.1, Otimizar, alternar energia, Widget, captura, exportar configurações, pasta de dados, barra lateral compacta).
- **Monitor e ProBalance:** CPU por núcleo com **barras de topologia física** (sub-barras SMT e etiquetas `P`/`E` em Intel híbridas e `C0`/`C1` em AMD Dual-CCD), GPU, RAM, VRAM, disco e rede por programa, com ícones. Traz contenção automática **ProBalance** em segundo plano (freia programas famintos por CPU protegendo a janela em foco e janelas visíveis, com contadores ativos/total), filtros rápidos (`Todos`, `Apps`, `Segundo plano`, `Windows`), etiquetas (`Travado`, `Contido`, `Eco`, `Regra`), **Encerrar árvore de processos** e **regras persistentes por executável** (`Prioridade`, `EcoQoS`, `CPU Sets`). Busca por nome/PID, abre **Desempenho** pelos cartões e reinicia o Explorer quando trava.
- **Desempenho e Otimizador de RAM/Standby:** gráficos de 60 segundos para **GPU, CPU, RAM e VRAM** (uso, clock, temperatura e motores `3D`, `Compute`, `Copy` e `Video`), thread mais quente e prioridade, orçamento/pico de VRAM por app, pentes de RAM via **SMBIOS 3.x**, **RAM comprimida**, **Hard Faults/s**, **Pagefile %**, **Commit**, **Cache do sistema** e **Paged/NonPaged Pool**, temperatura da CPU via **PawnIO** opcional e medição com a janela fechada. Inclui **Otimizador de RAM/Standby em 2 níveis** (`Compactar segundo plano` sem admin, `Limpar Standby leve` e `Limpar Standby completo`) e **Guardião automático de Standby** opcional (monitoramento a cada `15 s` com piso de `512 MB`/`1 GB`/`2 GB`).
- **Discos, Rede, DNS, Ping, Firewall e QoS:** velocidade, tempo ativo, espaço e saúde SMART calibrada (NVMe sem admin, separando SATA Pre-fail/Old-age, HDs USB) com **taxa de escrita TBW (`GB/dia`) e vida útil estimada do NVMe**, além de **Otimizar (TRIM)** / **Desfragmentar** em 1 clique e ferramentas de partição. Monitor ao vivo 1 Hz de **Ping, Jitter, Perda e Bufferbloat** (`Estável`, `Wi-Fi local`, `Rota do provedor`, `Bufferbloat`) com gráfico RTT de 60 s e dados do adaptador; **Benchmark DNS RFC 1035 em paralelo** (6 presets, `p50`/`máx`/confiabilidade) com aplicação em 1 clique de **IPv4 + IPv6 + DoH nativo do Windows 11**; e tabela ao vivo de **Conexões por app, Bloqueio no Firewall do Windows** e **QoS de Jogos (DSCP 46)**.
- **Espaço em disco, Limpeza segura e Duplicados:** analisa discos pela tabela NTFS com **trilha de navegação (breadcrumbs)** clicável, filtro instantâneo, aviso de arquivo em nuvem e tamanho lógico vs **alocado em disco** (`alloc`). Inclui **Limpeza segura** (5 categorias, incluindo `Artefatos dev > 14d` opcional com travas contra symlinks/junções/nuvem) e **Localizador de duplicados em 3 estágios** (`Tamanho → 2×4 KiB → SHA-256 CNG`, `Manter mais novo`/`mais antigo` e envio em lote à Lixeira). Abre também pelo menu do Explorer.
- **Inicialização:** lista pastas Run/RunOnce/Inicializar e **Tarefas agendadas de logon**, detecta entradas **Fantasma** (executável ausente, limpeza em 1 clique), exibe data de pausa do `StartupApproved` e assinatura, estima **impacto no boot** (`Baixo`/`Médio`/`Alto`), traz filtros/ordenação por impacto e **atraso inteligente reversível** (`Imediato`, `+15s`, `+30s`, `+60s`).
- **Serviços:** editor nativo do **tipo de inicialização** (`ChangeServiceConfigW`, travando `Desativado` em serviços críticos) com diário reversível `Modificado` e **Restaurar tudo**; árvore de **dependências** (antes/depois) com confirmação para parar/reiniciar dependentes juntos; `PID`, `RAM`, `CPU` e contagem compartilhada ao vivo; filtros (`Automático`, `Manual`, `Desativado`, `Terceiros`, `Modificados`) e ordenação.
- **Desinstalar:** detecta e executa **6 motores silenciosos** (`MSI`, `Inno`, `WiX`, `Electron`/`Squirrel`, `NSIS`, `InstallShield`), verifica arquivos travados via **Restart Manager**, cria **ponto de restauração nativo** (sem PowerShell), traz **Caçador de sobras** de apps já removidos, protege pastas de saves contra seleção automática, filtra entradas **Fantasma**, faz backup do registro antes de mexer e abre o **Cofre `.reg`**.

### Manutenção, Arquivos e Nuvem

- **Pesquisar:** índice NTFS em tempo real em todos os discos (aba ou janela com `Ctrl + Alt + Espaço`) com operadores (`ext:`, `tipo:`, `pasta:`, `tamanho:`, `dm:`, `vazio:`, `duplicados:`, curingas, `!excluir`), **calculadora embutida e conversor de bases/unidades** (`2+2*3`, `255 em hex`, `16 gb em mib`), **Inspetor de detalhes** expansível com **`SHA-256`** em streaming, `Copiar arquivo` (`Ctrl+Shift+C`), `Abrir terminal aqui`, `Copiar/Apagar com o Prisma` e `>` para PowerShell/CMD. Opcional, desligada por padrão.
- **Diagnóstico:** motor determinístico em 4 camadas (zero IA) com **12 correlações de causa raiz (`C1–C12`)** cobrindo hardware, enlace PCIe da GPU, SMART calibrado, boot, Kernel Pool, regressões de framepacing do Win11 (Iluminação Dinâmica, MPO `OverlayMinFPS`, HPET), DPC / mouse 4K–8KHz, falhas APO/xHCI de áudio, NDIS/Wi-Fi/EEE, saturação térmica cruzada, integridade WHEA/NTFS/CBS, colisão de overlays/hooks e bateria/`S0ix`. Lê **minidumps `.dmp`** nativamente, traz **Sentinela de anomalias** opcional ("caixa-preta" a cada `5 s` que captura `LiveDiff`), **Sondas ativas sem admin (`~2 s`)** (DNS e disco 4K `p50`/`p95`/`p99`), **gráfico longitudinal de 90 execuções (`12–100`)**, correções `S1/S2/S3` reversíveis em 1 clique, exportação Markdown e modo separado **IA (CLI)** (Claude Code, Codex, Gemini CLI, Antigravity `agy` ao vivo, Copilot CLI, OpenCode ou CLI customizado).
- **Ajustes do Windows:** auditoria somente leitura ligada ao Diagnóstico, perfis em camadas Jogo/Desenvolvimento/Privacidade só com efeitos documentados, **Guardião Anti-Drift** detectando ajustes revertidos pelo Windows Update (**Reaplicar desfeitos** em 1 clique), aba **Diário** com `Antes → Depois`, desfazer individual e **exportação de backup `.reg`**, varredura Appx nativa instantânea com remoção em lote e busca/filtros. Nunca mexe em atualizações, antivírus, UAC, Integridade da Memória ou virtualização.
- **Ferramentas:** **30 ferramentas em 8 grupos** com busca por sintomas (ex.: tela azul, WMI, ícone branco), incluindo **Verificar e reparar WMI**, **Reconstruir cache de ícones e miniaturas**, **Reparar Microsoft Store e apps** e **Saúde da bateria e energia**. Gera **vereditos claros** (CBS, WinRE, DISM, TRIM, drivers e timers de despertar), cancela processos filhos com segurança via Win32 `JobObject`, suporta **IPv6 + DoH** em Trocar DNS, bloqueia escrita em disco suspeito e exporta relatórios `.txt`.
- **Cópias e Shift+Del do Prisma:** aba **Fila ativa** com gráfico de velocidade, uso de CPU/disco, **limite de banda ao vivo** (`Ilimitado`, `50`/`150`/`300 MB/s`), `Tentar erros de novo` e preenchimento pela área de transferência; **Listas de cópia** com simulador **Testar lista**, `Só modificados / mais novos`, `Pular só-na-nuvem (OneDrive)` e exportação de manifesto **`.sha256`**. **Colar com o Prisma** opcional (`Ctrl+V` / menu do Explorer) e **Shift+Del do Prisma** (mais rápido sem seguir symlinks/junções, recusando raízes/sistema/usuário/Prisma, sinalizando uso do **Plano B `takeown`/`icacls`** e exclusões pendentes no reinício via **`MoveFileEx`** na aba **Excluídos**).
- **Downloads:** gerenciador HTTP/2 + `Range` multiconexão/multimirror com **expansão de lotes** (`[01-12]`, até 200 itens), conferência **`#sha256=`** na URL, suporte a **`magnet:?` e `.torrent`** (seeds/peers/upload), descriptografia nativa **AES-128 CNG** para HLS (`.m3u8`), integração em 1 clique com **`yt-dlp`** (validado via `SHA2-256SUMS`) e **`ffmpeg`** (`.ts → .mp4` `360p`–`4K` / `.mp3`), **Governador de fila** (`1/2/4/8/Ilimitado`), ação pós-fila (`Avisar`, `Suspender PC`), sparkline ao vivo e instalação em 1 clique da extensão para **Chrome/Edge e Firefox** (`extensions/prisma-dl`, ponte `127.0.0.1:17890` protegida contra DNS rebinding e sem segredos na linha de comando).
- **Backup (`Prisma Backup`, `Prisma Drive`, `Cofre E2EE`, `Snapshots`, `Saves`, `App do Drive`, `Torrent`):** Google Drive com OAuth embutido (ou `client.json` próprio), varredura paralela **18× mais rápida**, simulação de exclusões **60× mais rápida**, Lixeira em lote **4× mais rápida** (`IFileOperation`), pacotes granulares em **`.tar.lz4` em streaming** por pasta/subpasta/arquivo (salto Merkle `< 0,5 ms`, E2EE `AES-256-GCM`, restauração em 1 clique) além de **`Compactar em .tar.lz4`** e extração inteligente em 1 clique no **Prisma Files** e no **Windows Explorer**, diário `.idx.wal` + cache de 50 mil hashes, exclusão automática de build/cache (`node_modules`, `target`, `.venv` etc.), limite de upload (`MB/s`), teste em RAM, menu **Subir para o Drive** e espelhamento. Traz **Prisma Drive (`cfapi` streaming sob demanda)** em blocos de `4 MiB` na RAM, **Cofre E2EE por pasta (`AES-256-GCM` + `PBKDF2-SHA256`)** com exportação/importação da chave de recuperação, **Auditoria SHA-256 no Drive sem baixar**, até **60 Snapshots temporais** por pasta (restauração SHA-256 em streaming segura contra junções, preservando OneDrive), envio direto **`backup.pack`** (GameTranslation, >4 GB sem recompactar), aba **Saves** (PC/emuladores/Steam Cloud), aba **App do Drive (`DriveFS`)** e sub-aba **Torrent → Drive** (qBittorrent WebUI local, árvore virtualizada de 50 mil+ arquivos, cota de 100 GB, pausa em 750 GB/dia e retomada pós-reinício).
- **Atualizações seguras (em teste):** vereditos baseados em relatos reais para drivers NVIDIA e Windows Update (Gemini, DeepSeek, Claude ou ChatGPT, chaves no Cofre do Windows/DPAPI), filtro **offline-first no WUA** (`Principais`/`Todas`), leitura de driver para GPUs não-NVIDIA, atualizador **interativo do `winget`** (Fixar/Desafixar e lote), botão **Testar** por chave de IA, **Pesquisar agora** e **Histórico de vereditos**.
- **Otimizar:** sugere o que fechar e sempre pergunta, respeitando listas nunca/sempre fechar, com etiquetas de proteção para **áudio ativo e mídia**, **EcoQoS do Windows 11 (`Modo Eficiência`)** em lote ou por processo sem fechar o programa, **Restaurar sessão em 1 clique** (`Reabrir últimos fechados`) e estatística de RAM economizada.
- **Energia:** alterna automaticamente entre **Prisma Repouso** e **Prisma Jogo** (AC + DC, Modern Standby `S0ix`, AMD X3D Dual-CCD), com **Guardião térmico suave** (`75–95 °C`), **Economia automática na bateria**, **Segurar Modo Jogo no Alt+Tab** (`15–300 s`), linha do tempo de 2 h e **Editor de plano** com filtros (`Todas`, `Tomada ≠ Bateria`, `Essenciais`), destaques de diferença AC/DC, opções ocultas e restauração em 1 clique do backup `.pow`.

### Jogos e Tela

- **Jogos:** central unificada com descoberta em **6 lojas** + varredura manual, detecção de API/anti-cheat/engine (Unreal 4/5, Unity, Source 2, RE Engine, Frostbite, Creation, Godot), **Perfis rápidos** reversíveis em 1 clique (`Competitivo`, `Campanha`, `Portátil`), 4 sub-abas, **Histórico de 5 sessões** com tendência e causa dominante, `Copiar ajustes de…`, **Engine Advisor & Optimizer** (UE4/5 `Engine.ini`, limpeza de placebos, `AllowTearing`, alerta de conflito no `GameUserSettings.ini`, `Copiar opção Steam`; Unity `boot.config`, física `50 Hz`, `Gfx Jobs`; DXVK/DXVK-GPLAsync offline bloqueado em anti-cheat), **CPU Sets** seguros com anti-cheat e **Perguntar à IA** com fallback na PCGamingWiki.
- **Medidor e Limitador 2.0:** barra compacta (prévia ao vivo, `16` itens em 4 grupos) e painel completo com trava de segurança; telemetria **PresentMon v2** (`CPU Busy`, `GPU Busy`, `Gargalo`, `Display Lat`, `Anim Error`, `FG Nx`); **Radar de engasgos** sem IA + **`engasgos.csv`**; **Limitador 2.0** (`Preditivo Zero-Fila`, `Front-Edge` padrão sem VRR, `Async` VRR, `Reflex`, **AMD Anti-Lag 2**, **Intel XeLL**, `Latent Sync`, `MWAITX`/`TPAUSE`), presets fracionários de **`0,001 FPS`** (`VRR Ideal`, `÷2`, `÷3`, `÷4`), badge `±µs` de jitter, Auto estatístico, **Modo Silêncio / Eficiência (`W/FPS`)**, **Economia em 2º plano (`30 FPS` / `15 FPS` minimizado)**, **Comparador A/B de 60 s** (Mann-Whitney U e delta de Cliff) e **Upgrade de Swapchain**.
- **Fullscreenizer:** janela sem bordas (proporção, esticar ou escala inteira) com upscale opcional (FSR, NIS, Lanczos, xBR, ScaleFX) e ajuste fino de parâmetros, **Central de Monitores e Hz** (modal de reversão em 15 s, subir ao Hz máximo em 1 clique, Hz máximo ao abrir jogo, `60 Hz` na bateria) e **Travar mouse**.
- **HDR (em teste):** 3 sub-abas + faixa com 4 KPIs, leitura **ACM (Win11 24H2+)** e `CTA-861.3`, **Perfil Duplo (`Trabalho SDR ↔ Jogo HDR`)** automático de ICC, **`Motor HDR 10x · Oklab / BT.2020`** (`Debanding 4-tap + IGN`, `Auto-Knee Dinâmico`, **`OLED Anti-ABL`** `80–600 nits`, promoção `FSE → Flip`, `Piso de preto` `0–5 nits`, pasta de mods `me3`), **Inspetor ao vivo** (`Mapa de Nits`, `Gamut BT.2020`, `Dividido`) e `MaxCLL/FALL` no `Ctrl+Alt+I`, além de **Abrir com HDR** direto (excluindo jogos com anti-cheat).
- **Driver NVIDIA:** faixa ao vivo via **NVML** (P-State, PCIe Gen/Width, Resizable BAR, motivos de throttle, clocks, °C, W, VRAM), **4 presets reversíveis** (`Competitivo`, `DLSS 4 Transformer`, `OLED / G-SYNC Anti-Cintilação`, `Silencioso / Eficiência`), importar/exportar `.json`, filtro `Só alterados`, `vrrFrameSplitBehavior` (G-SYNC LFC), backup automático `.nvdrs` e **limpador de cache de shaders** (`DXCache`, `GLCache`, `NV_Cache`, `D3DSCache`, Steam).
- **Captura e Replay:** fotos anotadas (**PNG / JPEG 92% / WebP**, cópia automática, **Refazer** e **tarja pixelada**, **Liberar Print Screen** em 1 clique, **Capturas recentes**) e vídeo SDR/HDR10 (AV1/HEVC/H.264) com **Pausar/Retomar**, selo do codificador, estimativa de MB/min, som do sistema ou da janela e Replay em memória.
- **Compartilhar tela (em teste):** acesso remoto e co-op criptografado de ponta a ponta (`iroh`), sem conta, por código curto ou link `prismashare.github.io`, aba ao vivo **Conectados (N)**, **presets por convidado**, pânico `Ctrl+Alt+Shift+Q`, trava de clock NVML durante transmissão, 1–4 espectadores, silenciar app de chamada, revezamento de KBM em 2 s, até 4 controles Xbox virtuais (ViGEmBus/VIIPER), HDR10 4:4:4 (PyroWave LAN/VPN, AV1/HEVC/H.264 + FEC Reed-Solomon + Opus), **Super-resolução RTX/Intel**, modo imersivo em 5 escopos, mouse relativo, cursor local, cadência G-SYNC/FreeSync, **HUD detalhado e alerta de conexão ruim**, **KVM 3 PCs** lado a lado, porta UDP fixa + UPnP/NAT-PMP/PCP, Wake on LAN, Tela virtual opcional, microfone do espectador (VB-CABLE), overlays do Prisma visíveis (sem blocos pretos) e aba **Arquivos** P2P (`BLAKE3`, retomada e menu do Explorer).
- **Shaders (em teste):** filtros RetroArch `.slangp` por cima ou por injeção (DX9–12, OpenGL e Vulkan em 32/64 bits), **Perfis de jogos** com filtros, **4 pacotes em 1 clique** (`CRT Clássico`, `Pixel Art Nítido`, `Nitidez 3D`, `VHS/NTSC`), **Favoritos/Recentes**, **Comparar A/B** (cena 2D, barras ou imagem), escala de entrada, gravar/transmitir com shader, clonar e exportar `.slangp`.

### Entrada e Som

- **Som, Equalizador, Atraso, Microfone e Surround DTS 5.1:**
  - **Programas:** busca e filtros ao vivo, volume, saída/entrada e **EQ por app**, recuperação de aparelho desconectado, manter som acordado (`silêncio puro` ou `inaudível`), modificador nas teclas de mídia (`2%/5%/10%` + OSD).
  - **Equalizador:** **24 bandas paramétricas** (10 tipos incluindo 6 dB/oit, Notch, Passa-faixa e Passa-tudo) ou **gráfico 10/15/31 bandas**, Auto-Preamp, Limitador, corte de proteção `20 Hz–20 kHz`, Comparar sem EQ, **Loudness ISO-226**, **Crossfeed** binaural (`280 µs`), **Gerenciamento de graves LR4 24 dB/oit → LFE** (`60/80/100/120 Hz`), teste de ruído rosa `-18 dBFS`, compatível com Equalizer APO/Peace/AutoEQ/REW (com drenagem limpa de cauda).
  - **Atraso (Latência):** 4 KPIs (`Barramento`, `Motor Windows`, `Formato`, `Efeitos/Espacial`), latência APO/EDID, 3 medições (`Fila do PC`, `Chirp acústico + Mic`, `Sincronia visual Clarão + Clique`), **Detector de estalos** de 4 s (`DATA_DISCONTINUITY`, QPC p99) e mantenedor `IAudioClient3` sem admin.
  - **Estúdio de Microfone:** medidor ao vivo `-60..0 dB` com alerta de saturação, aviso de BT HFP + correção em 1 clique, **Teste de voz (3 s em RAM)**, **Sidetone** (`10–100%`), **Auto-Ducking** (`10–80%` + restaurar volumes) e **Quem está usando o microfone agora** com mudo de privacidade.
  - **Surround DTS 5.1 (`Som > Surround`):** ponte em Rust puro de baixa latência (`10,67 ms`, `1509,75 kbps`, `FILTS=0`) para DTS Core 5.1 direto em HDMI/eARC exclusivo via loopback direto no `CABLE Input`, configuração automática VB-CABLE 7.1 em 1 clique, **Equalizador 5.1 ao vivo em 6 canais** antes do DTS (ignorando Som Espacial e SysFx), redução de traseiras `7.1 → 5.1` (`-6..0 dB`), início automático, telemetria `DMA · Ring · Enc · U/T`, barra de teste de 8 botões (caixas + sincronia A/V de 25 ms) e **restauração da saída padrão em 5 camadas**.
- **Controles (em teste):** 5 abas com suporte a DualSense, DualShock 4, Xbox, DirectInput (manches/volantes), 8BitDo (modo D), Switch Pro e **Steam Input** HID nativo (**Steam Controller**, **Steam Deck**, **HORI HORIPAD for Steam**). Avisos de bateria no alto-falante (Opus/SBC), resposta tátil pelo som, **gráfico ao vivo da curva dos analógicos** (`Reta`/`Suave`/`Forte`, **anti-zona morta** `0–25%`), **4 presets de gatilhos DualSense** (`Arco`, `Gatilho Tático`, `Metralhadora`, `Freio ABS`) + **Hair trigger** de 2 estágios, **auto-calibração de 13 s** (circularidade + zona morta sugerida), teste de clique duplo `60 ms` e botões traseiros, jitter `p99`, **Juntar todos os controles num Xbox só**, Assistente acessível, copiar/colar pacote de perfis, menu radial de 64 itens / dois círculos de 16, teclado circular, giroscópio/touchpad/flick stick, barra de luz, mods DSX UDP (6969), VIIPER e HidHide.
- **Atalhos:** 3 abas (`Programas`, `Funções do Prisma` com diagnóstico O(1) de conflito, `Macros & Snippets`), argumentos CLI/pasta/estado de janela/**Modo Quake** por app, gravação ao vivo de macros, até 16 **Snippets seguros de texto** (`{{data}}`/`{{hora}}`/`{{area_transferencia}}`), bloqueador de tecla Windows acidental (sem anti-cheat), trava fail-closed com anti-cheat e exportação **`.md` (cola) / `.json` (backup)**.

### Prisma, Integração e Privacidade

- **Lembretes:** tipos, importância, repetição, soneca, histórico configurável (10–200), **adição rápida em linguagem natural**, timers `+5m`/`+15m`/`+25m Pomodoro`/`+1h`, **exportação/importação `.ics`**, 4 estilos flutuantes (com adiamento FSE/DND + pílula de liberação) e 4 sons WASAPI, gatilhos seguros `http`/`https` e exe, bot **Telegram** (descoberta do Chat ID em 1 clique, token no Cofre), sincronização por Google Drive e P2P ao vivo (`iroh`).
- **Prisma Shell (Beta Público):** suíte opcional em Direct2D para a área de trabalho (**Prisma Bar**, **Menu Iniciar**, **Prisma Files** em painel duplo, **Central de Controle** `Win+A`, **Calendário**, **Papel de Parede HDR10/Vídeo** com pausa em `0,0%` GPU quando ocluído, **Snap Layouts** e suíte `Win+*`) com 6 presets de material OKLCH ao vivo (`< 2 ms` IPC) e 3 **Níveis de Adoção Progressiva**: o **Nível 1 Companheiro** vem ativo por padrão sem alterar sua barra de tarefas nem área de trabalho do Windows 11, enquanto o **Nível 2** (Modo de Teste Seguro de 15 minutos com reversão automática) e o **Nível 3** (Modo Puro sem `explorer.exe`) são opcionais e contam com **Reverter para Explorer em 1 clique**.
- **Widget:** 4 estilos (Pílula presa à barra de tarefas do Windows 11 à esquerda ou ao lado do relógio, Barras finas, Anéis, Instrumento), **Modo fantasma (cliques atravessam)**, **auto-esquiva ao passar o mouse** (~22% opacidade), **encaixe magnético nas bordas**, opacidade (`100/85/70/50%`), **11 opções de telemetria** (incl. Rede e Bateria) e painel rápido ao clicar.
- **Prisma Launcher (`prisma-link`):** canal privado restrito ao SID do seu usuário controlando medidor, energia, janela sem bordas, volume, abertura com HDR, driver NVIDIA, captura, replay, convites temporários, arquivos P2P direcionados, slots de saves (`backup.pack`), controles e bibliotecas das lojas.
- **Fechar à força e Substituir o Gerenciador de Tarefas:** atalho configurável (`Alt+F4` padrão) encerra programas travados em foco pelo PID sem afetar área de trabalho/barra de tarefas/Windows; um botão faz `Ctrl+Shift+Esc` abrir o Prisma (devolvido ao desinstalar).
- **Reportar bug e Relatório de falha:** **envio direto pelo app via GitHub** (device-auth) ou formulário pronto no navegador sem dados pessoais (remove usuário, nome do PC, caminhos e perfis), **prévia da limpeza**, rascunho automático, captura com **tarja pixelada e Desfazer**, exportação local **`.zip`** sanitizado, **Autoteste em 1 clique** e leitor MDMP endurecido de quedas.
- **Endurecimento de segurança:** DACLs Win32 por SID em arquivos privados, memória compartilhada, eventos e pipes; chaves de IA/OAuth/Telegram/qBittorrent apenas no Gerenciador de Credenciais ou DPAPI; restauração de Snapshots com `SHA-256` em streaming e trava contra junções; verificação `SHA2-256SUMS` do `yt-dlp`; ponte local de Downloads blindada contra DNS rebinding.

Ações que mudam algo pedem confirmação em um popup, todas as listas têm barra de rolagem para arrastar, e o botão Padrão de cada tela volta as opções dela.

## Atalhos padrão

Todos podem ser trocados no programa. Se a combinação nova já é de outra função do Prisma, ele diz qual e em que página e pergunta se quer trocar; Sim tira o atalho de lá. Se outro programa já a usa, ele avisa e oferece escolher outra. O clique do meio do mouse num campo de tecla apaga a combinação.

| Ação | Atalho |
| --- | --- |
| Paleta de comandos (dentro do Prisma) | Ctrl + K |
| Pesquisar arquivos e comandos | Ctrl + Alt + Espaço |
| Fullscreenizer | Ctrl + Alt + F |
| Menu do HDR do Prisma no jogo | Ctrl + Alt + I |
| Shaders liga / desliga | Ctrl + Alt + H |
| Shaders menu no jogo | Ctrl + Alt + M |
| Shaders próximo perfil | Ctrl + Alt + D |
| Shaders comparar (segurar) | Ctrl + Alt + C |
| Volume do programa em foco | Ctrl + teclas de volume e mudo |
| Widget | Ctrl + Alt + W |
| Otimizar | Ctrl + Alt + O |
| Foto da área | Ctrl + Alt + P (também aceita Print Screen, se você configurar) |
| Mostrar medidor compacto | Ctrl + Alt + 1 |
| Mostrar medidor completo | Ctrl + Alt + 2 |
| Esconder medidor | Ctrl + Alt + 0 |
| Controles do medidor | Ctrl + Alt + 5 |
| Modo do limitador (Automático, Manual, Sem limite) | Ctrl + Alt + 3 |
| Aumentar ou diminuir o limite | Ctrl + Alt + ↑ ou ↓ |
| Ligar ou desligar o registro de dados | Ctrl + Alt + 4 |
| Foto da tela inteira | Ctrl + Alt + A |
| Foto do monitor do mouse | Ctrl + Alt + K |
| Foto da janela em foco | Ctrl + Alt + J |
| Gravar Janela e parar | Ctrl + Alt + R |
| Gravar Tela e parar | Ctrl + Alt + T |
| Salvar replay | Ctrl + Alt + B |
| Desconexão de pânico do Compartilhar tela | Ctrl + Alt + Shift + Q |

Na foto: Enter ou Ctrl + C copia, Ctrl + S salva, Ctrl + Z desfaz e Esc cancela. Passe o mouse num botão para ver o que ele faz e a tecla. Foto fixada: arraste para mover, botão direito fecha.

## Limites

- Não use injeção em jogos online. A detecção de anti-cheat reconhece arquivos e títulos conhecidos, e não achar nada não prova que o jogo não tem. Em qualquer jogo, dá para escolher Driver como método na aba Medidor (e **CPU Sets** funciona sem injeção).
- O Limitador 2.0 atua ao vivo em DirectX 9 a 12, OpenGL e Vulkan quando a injeção é permitida; quando o método é Driver (ou há anti-cheat), o limite do driver NVIDIA vale ao reabrir o jogo.
- Jogo em tela cheia exclusiva precisa estar em modo janela antes do Fullscreenizer.
- Shaders: não entram em jogo com anti-cheat nem em tela cheia exclusiva (use janela sem borda ou o Fullscreenizer), monitor em HDR vira SDR antes do filtro, e o modo Injeção cobre DX9 a 12, OpenGL e Vulkan, em 32 e 64 bits; ele é baixado à parte pela página Shaders (assinado, da mesma versão do Prisma).
- A temperatura da CPU funciona instalando o driver aberto **PawnIO** pelas abas Medidor ou Desempenho; o consumo elétrico da CPU em watts não é lido.
- Os perfis não prometem FPS. O valor é privacidade e menos ruído.
- Apps removidos voltam pela Loja, e a volta pode falhar.
- A nota de saúde é um indicador, não uma garantia: disco pode falhar sem aviso.
- Saúde SMART de NVMe funciona sem administrador; SMART SATA/USB ao vivo, coluna de rede e leitura rápida do NTFS exigem o Prisma como administrador.
- Tudo que o Prisma muda no sistema fica registrado em `acoes.log`, na pasta de dados (além dos diários reversíveis de Ajustes, Diagnóstico, Serviços e Engine Optimizer).
- H.264 não tem 10 bits: gravar em HDR10 usa HEVC.
- Conteúdo protegido, como Netflix, sai preto nas capturas.
- Compartilhar tela está em teste. Sem caminho direto nem VPN, a conexão passa pelos relés públicos da n0 (criptografada de ponta a ponta). O código curto fica pelo tempo escolhido em três relés públicos de nomes (`dns.iroh.link`, `relay.pkarr.org` e `pkarr.pubky.org`), assinado e sem nada que identifique você; se nenhum responder, o convite longo funciona sem eles. O microfone de quem assiste só é enviado se o host instalar o VB-CABLE opcional na aba Rede.

## Requisitos

Windows 11 de 64 bits.

- Gravar vídeo exige codificador de vídeo na GPU (NVIDIA, AMD ou Intel) e, em edições N do Windows, o Pacote de Recursos de Mídia. Sem isso, só a gravação fica indisponível.
- Temperatura da GPU depende do driver da NVIDIA. As demais leituras funcionam em qualquer placa.

## Compilar

```bash
cargo build --release
```

Precisa do Rust (com o alvo `i686-pc-windows-msvc` para o ajudante de 32 bits dos shaders), do CMake e das Build Tools do Visual Studio.

## Programas de terceiros

O Prisma usa bibliotecas de código aberto, sem mudanças:

- [iroh e iroh-dns](https://github.com/n0-computer/iroh) (MIT ou Apache-2.0), que fura o NAT e, sem caminho direto, passa a conexão pelos relés públicos da n0, sempre criptografada de ponta a ponta.
- [attohttpc](https://github.com/sbstp/attohttpc) (MPL-2.0), usado pelo iroh para abrir portas no roteador por UPnP. O código-fonte está no link.
- [librashader](https://github.com/SnowflakePowered/librashader) (MPL-2.0), motor que compila e executa as cadeias de shaders `.slangp` do RetroArch.
- [PyroWave](https://github.com/Themaister/pyrowave) (MIT), codec experimental para a rede local. A biblioteca dele (com Granite, volk e os cabeçalhos do Vulkan, todos MIT) vem dentro do Prisma e só é gravada no disco, com a licença, quando o codec é usado.
- [Módulos do PawnIO](https://github.com/namazso/PawnIO.Modules) (LGPL-2.1), AMDFamily17 e IntelMSR, que rodam dentro do driver PawnIO para ler a temperatura da CPU. O Prisma conversa com o driver só pela interface de controle; o driver é instalado à parte, pelo instalador oficial. Licença e fonte em `res/pawnio/LEIAME.txt`.
- [tokio](https://github.com/tokio-rs/tokio) (MIT), [blake3](https://github.com/BLAKE3-team/BLAKE3) (CC0-1.0 ou Apache-2.0), [reed-solomon-simd](https://github.com/AndersTrier/reed-solomon-simd) (MIT, FEC do vídeo), [opus-head-sys / libopus](https://opus-codec.org/) (BSD) e [nanoaudio-sbc](https://crates.io/crates/nanoaudio-sbc) (MIT, som Bluetooth dos controles), [miniz_oxide](https://github.com/Frommi/miniz_oxide) (MIT ou Apache-2.0), [data-encoding](https://github.com/ia0/data-encoding) (MIT), [mini-nvcodec e mini-cuda](https://github.com/AdrianEddy/wgpu-interop) (MIT ou Apache-2.0), [vigem-client](https://github.com/CasualX/vigem-client) (MIT), [viiper-client](https://github.com/Alia5/VIIPER) (MIT), [url](https://github.com/servo/rust-url) (MIT ou Apache-2.0) e [webpki-roots](https://github.com/rustls/webpki-roots) (CDLA-Permissive-2.0).

A lista de opções da tela Driver NVIDIA foi estudada no [NVIDIA Profile Inspector](https://github.com/Orbmu2k/nvidiaProfileInspector) (MIT, Orbmu2k e colaboradores): só ids e valores das opções, nenhum código.

Ferramentas externas opcionais não vêm embutidas no Prisma e só são baixadas das fontes oficiais quando você pede na respectiva tela: **ViGEmBus**, **HidHide** (MIT, Nefarius) e **VIIPER** na aba Controles; **Virtual Display Driver / NefCon** e **VB-CABLE** (VB-Audio, donationware: o uso profissional pede licenças pagas) na aba Rede do Compartilhar tela e em Som > Surround; **DXVK / DXVK-GPLAsync** no Engine Optimizer da aba Jogos; e **yt-dlp** (Unlicense, verificado por `SHA2-256SUMS`) na aba Downloads (que também usa o `ffmpeg` do sistema ou da pasta `tools`, se presente).

## Licença

[PolyForm Noncommercial 1.0.0](LICENSE). Você pode usar, alterar e compartilhar o Prisma para qualquer fim não comercial. Vender ou usar comercialmente exige permissão à parte do autor.

## Publicar uma versão

1. Atualize `version` no `Cargo.toml` (e o `Cargo.lock`), acrescente a seção bilíngue no `CHANGELOG.md` e atualize os 5 `README*.md`, o `docs/MAPA.md` e os dois guias em `docs/guide`. O programa usa o `CHANGELOG.md` e os guias diretamente.
2. Faça o commit e envie uma etiqueta como `v5.0.0`.

O GitHub compila o `Prisma.exe` e cria a versão em rascunho.

3. No PC que guarda a chave de atualização, faça checkout da etiqueta e rode `tools/publish.ps1 -Version 5.0.0`. Ele roda os testes de todas as crates, recompila com o cliente OAuth do Drive embutido, assina o `Prisma.exe` e o `Prisma-injecao.zip` com a chave de `tools/update-key.ps1`, troca os arquivos do rascunho e publica. Aí todas as cópias do Prisma oferecem a atualização.

O Prisma recusa atualização sem essa assinatura, então o acesso à conta do GitHub sozinho não publica uma versão. A chave secreta nunca vai para o git nem para o GitHub: fica em `%LOCALAPPDATA%\PrismaRelease`, cifrada pelo Windows para aquela conta. Guarde uma cópia feita com `tools/update-key.ps1 -Backup`; sem a chave, as cópias instaladas não conseguem mais se atualizar sozinhas.

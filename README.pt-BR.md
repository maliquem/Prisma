<h1><picture><source media="(prefers-color-scheme: dark)" srcset="res/logo.svg"><img src="res/logo-on-light.svg" alt="Prisma" height="64"></picture></h1>

[English](README.md) · **Português (Brasil)** · [Español](README.es.md) · [Русский](README.ru.md) · [简体中文](README.zh-CN.md)

Utilitário leve para Windows 11, todo em Rust, com desenho próprio em Direct2D/DirectWrite sem framework de interface (0 MB de VRAM dedicada da GPU e buffers liberados ao minimizar). Fica na bandeja, só carrega o que está em uso e cabe em um único `Prisma.exe`. Substitui o Gerenciador de Tarefas e reúne as ferramentas que power users e quem joga no PC costumam juntar uma a uma.

**[Baixar a versão mais recente](https://github.com/maliquem/Prisma/releases/latest)** · **[Guia: todas as funções explicadas](docs/guide/GUIA.md)**

[![Buy Me a Coffee at ko-fi.com](https://ko-fi.com/img/githubbutton_sm.svg)](https://ko-fi.com/maliquem)

![Estilos do widget do Prisma](docs/widget.png)

## Primeiros passos

O Prisma é um único arquivo, `Prisma.exe`. O Windows pode avisar sobre editor desconhecido na primeira vez, porque o arquivo não tem assinatura digital Authenticode (as atualizações internas usam assinatura criptográfica própria do Prisma).

Ao abrir pela primeira vez, a tela de boas-vindas pergunta se você quer instalar, dar permissão de administrador, substituir o Gerenciador de Tarefas, substituir a cópia do Windows (o Ctrl+V nas pastas do Explorer pela janela de cópia do Prisma) e ativar o **Shift+Del do Prisma** (exclusão permanente mais rápida nas pastas do Explorer e na Área de Trabalho). As três primeiras vêm marcadas; as duas últimas, não, e o Windows pede a permissão uma vez só. A tela também abre o guia, que explica cada função, o que dá e o que não dá para fazer. Ela só aparece uma vez, a não ser que você desmarque **Não mostrar novamente**.

Um segundo passo lista as funções do Prisma com o que cada uma faz, todas ligadas. Desmarque as que você não vai usar: elas somem da barra lateral e param de rodar em segundo plano. Dá para mudar depois em **Configurações**, aba **Funções** (inclusive com **Perfis rápidos de funções**). Na aba **Exportar** de **Configurações**, você também salva e restaura pacotes `.prisma-cfg.zip` escolhendo quais das 15 funções entram (incluindo arquivos extras de configuração), sem chaves de API, tokens nem identidades do aparelho, com adaptação automática dos caminhos de programas e jogos no outro PC e **Desfazer última importação** em 1 clique.

- **Portátil:** rode de qualquer pasta. As configurações ficam em `PrismaData`, ao lado do programa, e nada é registrado no Windows. Com administrador, o Windows pergunta a cada abertura.
- **Instalado:** o Prisma vai para Arquivos de Programas, ganha atalho no menu Iniciar e aparece na lista de programas do Windows. Com administrador, abre sem perguntar. Também dá para instalar depois, em **Configurações**.

A versão instalada inicia com o Windows por padrão, e você desliga isso em **Configurações**. A portátil não inicia com o Windows. O Gerenciador de Tarefas pode ser substituído nas duas, mas na portátil o atalho para de funcionar se você mover ou apagar o arquivo.

A barra superior traz a busca rápida **`Ctrl + K`** (paleta de comandos para pular a qualquer página, ajuste ou ação), a pílula do plano de energia atual e os botões do guia e de **Reportar bug**.

A interface vem em português do Brasil, inglês, espanhol, russo e chinês simplificado. O Prisma começa no idioma do Windows, e você troca em **Configurações**. O guia e as novidades de cada versão vêm em português e inglês; nos outros idiomas, aparecem em inglês. Textos que vêm do próprio Windows, como descrições de serviços e saída de comandos, ficam no idioma do Windows.

## Atualizações

O Prisma procura nesta página uma vez por dia. Quando há versão nova e você abre a janela, ele pergunta se quer atualizar. Minimizado ou na bandeja, ele não interrompe. Se você responder Sim, ele baixa o arquivo daqui em partes, confere o hash SHA-256 e a assinatura da versão, troca o programa e reinicia. A busca não envia dados seus. Marque **Não mostrar de novo** na pergunta, ou desligue em **Configurações**, para parar. Na versão instalada, o Windows pede permissão se o Prisma não estiver como administrador.

## Funções

- **Início e paleta de comandos (`Ctrl + K`):** central no topo da barra lateral (com grupos dobráveis) reunindo resumo ao vivo do PC, estado das funções ativas e atalhos rápidos; `Ctrl + K` mostra páginas recentes e pesquisa páginas, ajustes e ações rápidas de qualquer tela.
- **Monitor:** CPU por núcleo, GPU, RAM, VRAM, disco e rede de cada programa, com ícones. O botão direito finaliza a tarefa, vai para os detalhes, abre o local do arquivo, pesquisa online e mostra as propriedades. A aba Detalhes lista cada processo com o PID. Busca por nome ou PID, ordena por nome com os aplicativos no topo (como o Gerenciador de Tarefas), abre **Desempenho** ao clicar nos cartões de CPU/GPU/RAM/VRAM e reinicia o Explorer quando a barra de tarefas trava.
- **Desempenho:** página abaixo de Monitor com gráficos de 60 segundos para **GPU, CPU, RAM e VRAM** (uso, clock, temperatura e motores `3D`, `Compute`, `Copy` e `Video` da GPU), thread mais quente e prioridade de CPU, orçamento e pico de VRAM na sessão por programa, pentes de RAM lidos do SMBIOS (tipo, velocidade e slots), temperatura da CPU pelo driver opcional **PawnIO** e opção de continuar medindo com a janela fechada.
- **Discos e redes:** velocidade, tempo ativo e espaço de cada disco, e nota de saúde (Bom, Atenção, Risco) pelo SMART calibrado (lê NVMe mesmo sem administrador, separa atributos SATA Pre-fail de Old-age e funciona em HDs USB). Cada rede mostra velocidade, endereço e total transferido.
- **Espaço em disco:** analisa um disco inteiro lendo a tabela do NTFS, com pastas, maiores arquivos, tipos e mapa visual. Atualiza só a pasta aberta, lista os arquivos de um tipo do maior para o menor e exclui para sempre (vários de uma vez, com aviso). Abre no Explorador e, como administrador, manda para a Lixeira. Espaço em disco e Pesquisar também abrem numa pasta pelo botão direito do Explorador (opção em Configurações, versão instalada).
- **Pesquisar:** acha arquivos e pastas pelo nome em todos os discos enquanto você digita, na aba ou numa janelinha com Ctrl + Alt + Espaço. Como administrador, o índice sai da tabela do NTFS em segundos e acompanha cada mudança na hora. Programas instalados vêm primeiro, perguntas vão para o navegador ou uma IA instalada e `>` roda comandos do PowerShell ou do CMD com sugestões. Opcional, vem desligada.
- **Inicialização:** liga, desliga, adiciona e remove o que abre com o Windows, e mostra quem assinou cada programa. Ordena por nome, ativados ou desativados.
- **Serviços:** descrição, iniciar, parar e reiniciar. O botão direito mostra iniciar, parar, reiniciar e propriedades, que abre a janela do próprio Windows para aquele serviço.
- **Desinstalar:** remove em lote, cria ponto de restauração, procura restos e informa o que foi excluído. Ordena por nome, data ou tamanho. Só vem marcado o que tem o nome exato, nomes parecidos aparecem para você conferir, pastas vão para a Lixeira e o registro ganha backup antes.
- **Fechar à força:** um atalho configurável, Alt+F4 por padrão, encerra na hora o programa em foco pelo PID, mesmo travado em tela cheia. O que não foi salvo é perdido. A área de trabalho, a barra de tarefas e os processos do Windows continuam com o Alt+F4 normal.
- **Substituir o Gerenciador de Tarefas:** um botão em Configurações faz Ctrl+Shift+Esc abrir o Prisma, e outro devolve. A desinstalação também devolve o Gerenciador de Tarefas.
- **Colar com o Prisma:** opção em Configurações, desligada por padrão, que põe no botão direito das pastas do Explorer (em **Mostrar mais opções**) um colar com progresso, pausa, velocidade, tempo decorrido e restante, uso da CPU e dos discos, conferência por SHA-256 no fim, uma escolha para todos os arquivos que já existem (pular, substituir ou manter os dois) e a lista do que falhou, sem parar o resto. Confere o espaço livre antes de começar. O arrastar continua com o Windows. O Ctrl+V também, a menos que você ligue a opção de Ctrl+V.
- **Ajustes do Windows:** primeiro uma auditoria que só lê o PC e aponta para o Diagnóstico completo. Depois os perfis Jogo, Desenvolvimento e Privacidade, em camadas, só com ajustes de efeito documentado. A aba Fora da lista explica o que ficou de fora e por quê. Cada mudança guarda o valor anterior, e Desfazer só restaura o que ninguém mexeu depois. Nenhum perfil toca em atualizações, antivírus, UAC, Integridade da Memória ou virtualização. **Ver log** mostra cada mudança, com o antes e o depois.
- **Ferramentas:** reparo do Windows (DISM e depois SFC), histórico de falhas, Windows Update, verificação de disco, rede, DNS, limpeza, winget, diagnóstico e reinício avançado. Em disco suspeito, os modos que escrevem ficam bloqueados. Cada ferramenta guarda o próprio passo a passo, com o comando exato, a saída, os erros e o tempo de cada etapa.
- **Diagnóstico:** motor local determinístico em 4 camadas (zero IA) que analisa hardware, largura e geração do enlace PCIe da GPU, saúde SMART calibrada dos discos (separando desgaste TBW e resets de barramento de falha física real), tempos de boot, Kernel Pool, regressões de framepacing do Windows 11 (Iluminação Dinâmica, MPO `OverlayMinFPS`, HPET), DPC / mouse 4K–8KHz e EEE de rede. Oferece correções seguras (`S1/S2/S3`) reversíveis em 1 clique pelo histórico, captura de **Sintoma ao Vivo** com comparativo `Antes → Depois`, exportação em Markdown e um modo opcional separado **IA (CLI)** que aprofunda os achados em somente leitura usando CLIs locais instalados (Claude Code, Codex, Gemini CLI, Antigravity `agy` com saída ao vivo, GitHub Copilot CLI, OpenCode ou CLI customizado), com opção de ocultar usuário/PC, guarda-corpos de segurança e aplicação elevada sob confirmação explícita com Ponto de Restauração opcional.
- **Cópias e Shift+Del do Prisma:** página com **Histórico** das cópias feitas pelo Prisma, **Listas de cópia** agendadas ou manuais (rodando com privilégio de usuário comum mesmo quando o Prisma está como administrador, com verificação de hash e opção de mover) e aba **Excluídos**. O **Shift+Del do Prisma** (opcional, desligado por padrão) substitui o Shift+Del nas pastas do Explorer e na Área de Trabalho para apagar pastas grandes bem mais rápido que o Windows: sempre pergunta antes (`Enter` confirma, `Esc` cancela), contorna permissões teimosas como administrador sem seguir links simbólicos ou junções, recusa raízes de disco e pastas do sistema/usuário/Prisma e guarda as últimas 500 exclusões na aba **Excluídos**.
- **Atualizações seguras (em teste):** avisa quando sai driver da NVIDIA ou atualização do Windows, espera relatos de quem já instalou e dá o veredito: instalar ou esperar. As atualizações do Windows podem ser bloqueadas, desbloqueadas ou instaladas à sua escolha, sempre com permissão de administrador. A pesquisa usa Gemini, DeepSeek, Claude ou ChatGPT, sozinhos ou juntos, com as chaves guardadas no Gerenciador de Credenciais do Windows (ou cifradas via DPAPI no modo portátil), nunca em texto puro no `config.ini`.
- **Otimizar:** sugere o que fechar e sempre pergunta. Blacklist nunca fecha, whitelist sempre fecha. A detecção automática sugere nomes para as duas listas. A pergunta quando um jogo abre vem desligada e dá para ligar em Energia.
- **Jogos:** os ajustes de cada jogo das outras abas num lugar só (medidor e Limitador 2.0, engine, energia e núcleos da CPU, HDR, som, controle, shader, Fullscreenizer e driver NVIDIA), gravados no mesmo perfil que cada aba usa, com **Voltar ao padrão** por função. Detecta sozinho a API gráfica, o anti-cheat e a engine (Unreal 4/5, Unity, Source 2, RE Engine, Frostbite, Creation e Godot). Inclui o **Engine Advisor & Optimizer** (100% opcional e reversível: ajustes cirúrgicos de `Engine.ini` e limpeza de placebos em UE4/5, `boot.config` em Unity, DXVK/DXVK-GPLAsync offline em 1 clique bloqueado em jogos com anti-cheat e comparativo `Antes → Depois`), preferência suave de **CPU Sets** (`SetProcessDefaultCpuSets`, segura com anti-cheat em CPUs híbridas Intel P/E e AMD Dual-CCD) e **Perguntar à IA** usando qualquer chave configurada (Gemini, DeepSeek, Claude ou ChatGPT) com fallback automático para buscar exe, APIs, anti-cheat e HDR nativo na PCGamingWiki.
- **Medidor:** barra compacta e painel completo sobre o jogo por atalho, além de lista clicável de jogos e cartão **Guia das opções** na página. Mede FPS, 1% e 0,1% low, frame time, telemetria ETW PresentMon-grade (`display_ms`, `iflip_drops`), **Radar determinístico de engasgos** ao vivo (sem IA), CPU, GPU, VRAM, RAM, temperaturas (CPU via **PawnIO** opcional) e plano de energia. Traz o **Limitador 2.0** multi-modo (`Front-Edge` padrão para telas sem VRR, `Async` para VRR, `Reflex`, `Latent Sync`, espera em hardware `MWAITX`/`TPAUSE`), teto **Dinâmico** com piso VRR/OLED e **Guarda FG**, **Upgrade de Swapchain** e cadência ao vivo em DirectX 9 a 12, OpenGL e Vulkan (em anti-cheat ou falha, recua para o limite do driver NVIDIA). Abre no jogo os menus de shader e HDR do Prisma mostrando o custo de GPU de cada um, escolhe perfil de DLSS, Auto HDR e plano de energia por jogo e liga o HDR do Windows automaticamente. Precisa do Prisma como administrador; em tela cheia exclusiva, a barra pode não aparecer.
- **Registro de dados:** gravação opcional iniciada na aba Medidor ou por atalho no jogo. Salva cada quadro, cada segundo, a CPU por thread (desligada em anti-cheat), telemetria da GPU em placas NVIDIA e o arquivo **`engasgos.csv`** do Radar de engasgos em `Documentos\Prisma\Logs`, com contexto completo da sessão, limitador e geração de quadros em `resumo.txt`.
- **Energia:** detecta jogo ou carga alta e alterna entre os planos refeitos **Prisma Repouso** e **Prisma Jogo** (ajustados para tomada AC e bateria DC, compatíveis com Modern Standby `S0ix` e AMD X3D Dual-CCD), voltando ao repouso após 60 s sem carga. Traz visão de fluxo de energia, linha do tempo das últimas 2 horas, editor completo de todas as opções do Windows (inclusive ocultas) e importação/exportação `.pow`.
- **Perfil por jogo:** lembra o volume de cada programa.
- **Fullscreenizer:** deixa a janela em foco em tela cheia sem bordas, mantendo a proporção do jogo com barras pretas (ou esticada, ou em escala inteira), com filtro de upscale opcional (FSR, NIS, Lanczos, xBR, ScaleFX) quando o jogo é menor que o monitor e modo Automático por programa.
- **Shaders (em teste):** filtros do RetroArch (`.slangp`: CRT, scanlines, NTSC, nitidez) por cima de qualquer jogo ou por injeção (DX9–12, OpenGL e Vulkan em 32 e 64 bits), com aba pesquisável de perfis de jogos, biblioteca baixada pela própria página, deslizantes por parâmetro e menu dentro do jogo.
- **Atalhos:** atalhos de teclado seus que abrem programas ou acionam qualquer função/página do Prisma, como administrador se quiser.
- **Som:** volume e aparelhos de saída/entrada por programa, atalho com modificador nas teclas de mídia para mudar só o programa em foco, programas fixos, atalhos de aparelho padrão (trocando saída, entrada e perfil do equalizador de uma vez), **Manter o som acordado** para HDMI/Dolby, equalizador paramétrico ou gráfico por aparelho de saída (perfis compatíveis com Equalizer APO/Peace/AutoEQ/REW, ganho e atraso por canal em 5.1 e 7.1 com drenagem limpa de cauda no APO, instalado pela própria página) e **Surround DTS 5.1** (`Som > Surround`): ponte em Rust puro de baixa latência (`10,67 ms`, `1509,75 kbps`) para DTS Core 5.1 direto em HDMI/eARC exclusivo via loopback direto no `CABLE Input` com configuração automática 7.1 do VB-CABLE em 1 clique, Equalizador 5.1 em 6 canais ao vivo antes do DTS (ignorando Som Espacial e SysFx), teste ao vivo de caixas e sincronia de 25 ms e restauração em 5 camadas da saída padrão.
- **Widget:** CPU, GPU, RAM, VRAM, temperaturas, plano de energia, HDR e VRR por cima de tudo, em quatro estilos; o estilo Pílula pode ficar preso na barra de tarefas do Windows 11 e abre um painel detalhado ao clicar.
- **HDR (em teste):** leitura do modo da tela, perfil de calibração ativo, brilho declarado, Dolby Vision e formatos de som, calibração própria em tela cheia por modo de imagem da TV, teste de atraso de som e cartão **HDR do jogo** (padrão do Windows, desligado, Auto HDR, Auto HDR 10 bits, RTX HDR ou **HDR do Prisma** em DX9, DX11, DX12, OpenGL e Vulkan com modo Automático, separação de brilho da interface de 0 a 400 nits, menu ao vivo `Ctrl + Alt + I` e botão **Abrir com HDR** direto pelo Prisma sem precisar configurar linha na Steam, além de integração com o Prisma Launcher). Jogos com anti-cheat ficam de fora do HDR do Prisma.
- **Driver NVIDIA:** só com placa NVIDIA. Opções úteis do driver no perfil global ou por jogo (sincronia e FPS, multiplicador LFC `vrrFrameSplitBehavior` para telas VRR/OLED, DLSS e geração de quadros, antisserrilhado e nitidez, texturas, RTX HDR e indicadores, saúde dos caches de shader e sistema), com explicação ao passar o mouse e backup automático antes da primeira mudança.
- **Captura:** foto com anotações (área, tela inteira, monitor do mouse ou só área cliente da janela) e vídeo em AV1, HEVC ou H.264, em SDR ou HDR10, com som do sistema ou só da janela gravada.
- **Replay:** em modo jogo, guarda os últimos segundos na memória.
- **Compartilhar tela (em teste):** mostra e controla outro PC pela internet, para acesso remoto ou co-op local à distância, sem conta, sempre criptografado de ponta a ponta via `iroh`. Pareamento por código curto ou link `prismashare.github.io`, permissões por aparelho, até 4 controles Xbox virtuais (ViGEmBus ou VIIPER, com modo **Sempre conectado** ou **Só quando um jogo estiver aberto** e isolamento do perfil Desktop do host), serviço opcional para tela de bloqueio/UAC, codecs até HDR10 4:4:4 (PyroWave na rede local/VPN, AV1/HEVC/H.264 com FEC Reed-Solomon e som Opus), compartilhamento de janela única, **Mouse e teclado** sem vídeo (estilo Deskflow), **Só o som** (estilo AudioRelay), microfone opcional de quem assiste via VB-CABLE, aviso de microfone do host ativo, overlays do Prisma visíveis sem blocos pretos durante a sessão, Wake on LAN (**Ligar**) direto ou por outro PC pareado, **Tela virtual** opcional na resolução/Hz de quem assiste e aba **Arquivos** para envio P2P direto de arquivos e pastas entre PCs pareados (durante a sessão ou avulso, com retomada, conferência `BLAKE3`, menu **Compartilhar no Prisma** no Explorer e integração com o Prisma Launcher).
- **Controles (em teste):** leitura USB e Bluetooth ao vivo, teste de sticks/gatilhos, avisos de conexão e bateria baixa (inclusive pelo alto-falante do controle no cabo e no Bluetooth: Opus no DualSense e SBC no DualShock 4), suporte a DualSense, DualShock 4, Xbox, DirectInput (manches e volantes), 8BitDo no modo D, Switch Pro Controller e suporte HID nativo **Steam Input** (**Valve Steam Controller** com fio/dongle/BLE, **Valve Steam Deck** e **HORI Wireless HORIPAD for Steam**, com botões traseiros, touchpads e IMU de 6 eixos). Inclui gatilhos adaptativos do DualSense (`Passar`, `Desligado`, `Rígido`, `Clique`, `Vibração`), resposta tátil por botões/gatilhos/sticks e pelo som do PC (USB e Bluetooth), perfis pesquisáveis por jogo, camadas, macros, remapeamento de teclado/mouse, texto rápido, turbo, teclado virtual em círculo, menu radial de até 64 ações, navegação da interface do Prisma pelo controle, giroscópio/touchpad/flick stick, barra de luz, mods UDP do DSX (porta 6969), ponte Xbox opcional via VIIPER e ocultação do controle físico via **HidHide**.
- **Backup:** backup em nuvem para o Google Drive (**Prisma Backup**) com cliente OAuth já embutido (basta clicar em **Entrar**, ou importar um `client.json` próprio), envio de pastas e arquivos avulsos, árvore de seleção, exclusão automática de pastas de build/dependências/cache (`node_modules`, `target`, `.venv` etc.), agendas (novas pastas entram em modo **Só manual** para você ajustar regras antes do primeiro envio), teste de velocidade de upload em RAM, limite de banda em `MB/s`, espelhamento opcional de exclusões/downloads com simulação instantânea e atalho **Subir para o Drive** no menu do Explorer. Traz ainda a aba **Saves** (backup e restauração de saves de jogos de PC e emuladores integrado ao Prisma Launcher e ao Steam Cloud), a aba **App do Drive** (leitura local somente-leitura do Google Drive para computador / `DriveFS`) e a sub-aba **Torrent** (controla o **qBittorrent** local via WebUI, com senha no Cofre do Windows e árvore virtualizada para 50 mil+ arquivos, para arquivar torrents grandes direto em `Prisma Arquivo/<torrent>/...` dentro de uma cota local de disco — padrão 100 GB — apagando cada arquivo local só depois que o Drive confirma tamanho e SHA-256, pausando/retomando sozinho no limite diário de 750 GB do Drive e retomando após reinício do PC).
- **Lembretes:** tipos personalizados, níveis de importância, repetição (uma vez, diário, semanal, mensal, a cada N min/h), soneca, busca, filtros e histórico configurável (10 a 200), 4 estilos de notificação flutuante (com opção de prioridade sobre tela cheia exclusiva) e 4 sons WASAPI, gatilhos seguros para abrir links `http`/`https` ou programas locais, envio opcional pelo **Telegram** (token no Cofre do Windows) e sincronização entre PCs pelo Google Drive e em tempo real via P2P (`iroh`).
- **Downloads:** gerenciador HTTP/2 + `Range` multiconexão e multimirror (sonda `Accept-Ranges`, recuo automático em `416`/`503`, subpastas automáticas por categoria, limite global de velocidade e benchmark), captura nativa paralela de streams HLS (`.m3u8`) e integração opcional em 1 clique com **`yt-dlp`** (baixado da release oficial com validação `SHA2-256SUMS`) e **`ffmpeg`** (conversão `.ts → .mp4` sincronizada, escolha de resolução de `360p` até `4K` / **Melhor vídeo** ou **Só áudio** `.mp3`), notificações flutuantes ao vivo, encerramento limpo de processos ao sair e **extensão de navegador para Chromium e Firefox** (`extensions/prisma-dl`) com pareamento local automático (`Native Messaging` + token local em `127.0.0.1:17890`, passando cookies e cabeçalhos por arquivo temporário fora da linha de comando).
- **Prisma Launcher:** o lançador de jogos controla o Prisma no mesmo PC por um canal privado do seu usuário do Windows (`prisma-link`): medidor, plano de energia, janela sem bordas, volume, abertura com HDR, opções do driver NVIDIA, captura, replay, convites temporários e arquivos P2P direcionados do Compartilhar tela, slots de saves na nuvem, perfis do controle e lista de jogos das lojas.
- **Reportar bug e Relatório de falha:** botão do inseto no topo abre o GitHub com o relato preenchido (sem nome de usuário, nome do PC ou caminhos de arquivo), com rascunho salvo automaticamente, captura de tela com **tarja pixelada** para ocultar dados sensíveis (pronta para colar com Ctrl+V), exportação local em **`.zip` sanitizado** para conferência prévia e **Autoteste** em 1 clique; se o Prisma cair, grava o relatório localmente na pasta de dados e avisa na abertura seguinte.

![Perfis dos Ajustes do Windows](docs/profiles.png)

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
- Tudo que o Prisma muda no sistema fica registrado em `acoes.log`, na pasta de dados (além dos diários reversíveis de Ajustes, Diagnóstico e Engine Optimizer).
- H.264 não tem 10 bits: gravar em HDR10 usa HEVC.
- Conteúdo protegido, como Netflix, sai preto nas capturas.
- Compartilhar tela está em teste. Sem caminho direto nem VPN, a conexão passa pelos relés públicos da n0 (criptografada de ponta a ponta). O código curto fica pelo tempo escolhido em três relés públicos de nomes (dns.iroh.link, relay.pkarr.org e pkarr.pubky.org), assinado e sem nada que identifique você; se nenhum responder, o convite longo funciona sem eles. O microfone de quem assiste só é enviado se o host instalar o VB-CABLE opcional na aba Rede.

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

Ferramentas externas opcionais não vêm embutidas no Prisma e só são baixadas das fontes oficiais quando você pede na respectiva tela: **ViGEmBus**, **HidHide** (MIT, Nefarius) e **VIIPER** na aba Controles; **Virtual Display Driver / NefCon** e **VB-CABLE** (VB-Audio, donationware: o uso profissional pede licenças pagas) na aba Rede do Compartilhar tela; **DXVK / DXVK-GPLAsync** no Engine Optimizer da aba Jogos; e **yt-dlp** (Unlicense, verificado por `SHA2-256SUMS`) na aba Downloads (que também usa o `ffmpeg` do sistema ou da pasta `tools`, se presente).

## Licença

[PolyForm Noncommercial 1.0.0](LICENSE). Você pode usar, alterar e compartilhar o Prisma para qualquer fim não comercial. Vender ou usar comercialmente exige permissão à parte do autor.

## Publicar uma versão

1. Atualize `version` no `Cargo.toml` (e o `Cargo.lock`), acrescente a seção bilíngue no `CHANGELOG.md` e atualize os 5 `README*.md`, o `docs/MAPA.md` e os dois guias em `docs/guide`. O programa usa o `CHANGELOG.md` e os guias diretamente.
2. Faça o commit e envie uma etiqueta como `v4.0.0`.

O GitHub compila o `Prisma.exe` e cria a versão em rascunho.

3. No PC que guarda a chave de atualização, faça checkout da etiqueta e rode `tools/publish.ps1 -Version 4.0.0`. Ele roda os testes de todas as crates, recompila com o cliente OAuth do Drive embutido, assina o `Prisma.exe` e o `Prisma-injecao.zip` com a chave de `tools/update-key.ps1`, troca os arquivos do rascunho e publica. Aí todas as cópias do Prisma oferecem a atualização.

O Prisma recusa atualização sem essa assinatura, então o acesso à conta do GitHub sozinho não publica uma versão. A chave secreta nunca vai para o git nem para o GitHub: fica em `%LOCALAPPDATA%\PrismaRelease`, cifrada pelo Windows para aquela conta. Guarde uma cópia feita com `tools/update-key.ps1 -Backup`; sem a chave, as cópias instaladas não conseguem mais se atualizar sozinhas.

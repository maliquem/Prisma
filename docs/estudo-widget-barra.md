# Estudo: widget preso na barra de tarefas (canto esquerdo)

## Resumo

- Pedido: "Veja possibilidade do widget ficar acoplado na barra de tarefas do lado esquerdo."
- Estudo apenas; nenhum código de produto mudou.
- Recomendação: jeito 1 (janela topmost própria sobre a barra). Ver `## Recomendação`.
- Jeito 2 (`SetParent` na `Shell_TrayWnd`): plano B, risco alto.
- Jeito 3 (Deskband): descartado.

## Como o widget é hoje

- `Widget::new` (`src/overlays.rs`) cria a janela com `create_overlay` (`src/ui/layered.rs`).
- Estilo: `WS_POPUP` + `WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`.
- Desenho: `Layered::paint` com `UpdateLayeredWindow` (alfa por pixel, Direct2D).
- Posição livre em `cfg.widget_x/widget_y`; arrastar com `WM_NCHITTEST → HTCAPTION`, salva em `WM_EXITSIZEMOVE`.
- `Widget::update` roda a cada leitura do monitor e reafirma `HWND_TOPMOST` com `SetWindowPos`.
- Estilo 0 é faixa de 36 DIP: cabe na barra do Windows 11 (48 DIP no padrão). Estilos 1 e 2 são altos demais.
- Escala vem de `GetDpiForWindow`, por monitor.

## Jeitos possíveis no Windows 11

### 1. Janela topmost própria sobre a barra (recomendado)

Continua a janela atual; só a posição é calculada.

- `SHAppBarMessage(ABM_GETTASKBARPOS)` dá retângulo e lado (`uEdge`) da barra principal.
- `ABM_GETSTATE` diz se a barra se esconde sozinha.
- Barras dos outros monitores: `FindWindowEx` em `Shell_SecondaryTrayWnd` + `GetWindowRect`.
- Encaixe: x = borda esquerda da barra + margem; y = centro vertical da barra − metade da altura do widget.
- Altura do widget = altura da barra − 2×4 px; fundo transparente ou da cor da barra.
- Reposicionar em: `WM_DPICHANGED`, `WM_DISPLAYCHANGE`, `WM_SETTINGCHANGE` com `SPI_SETWORKAREA`, e `"TaskbarCreated"` (Explorer reiniciou).
- Funciona: é o que vários apps fazem no Windows 11; não depende de detalhes internos do Explorer.

Riscos:

- Some atrás da barra ao clicar nela (a barra também é topmost e sobe na ordem Z).
  - O Prisma reafirma `HWND_TOPMOST` a cada ~1 s: volta, mas pode piscar por até um ciclo.
  - Remédio barato: `SetWinEventHook(EVENT_SYSTEM_FOREGROUND)`; se o primeiro plano for `Shell_TrayWnd` ou menu Iniciar, reafirmar na hora.
  - Iniciar, busca e central de notificações ficam acima de qualquer topmost comum (banda de z do shell): desejado.
- Tela cheia: jogo em tela cheia exclusiva cobre tudo; em janela sem bordas o widget aparece por cima.
  - Esconder quando `SHQueryUserNotificationState` der `QUNS_BUSY` ou `QUNS_RUNNING_D3D_FULL_SCREEN`, ou quando a janela em primeiro plano cobrir o monitor inteiro (a barra também some).
- Auto-hide: o widget flutuaria sobre área vazia.
  - Opção simples: no modo barra, se `ABM_GETSTATE` tiver `ABS_AUTOHIDE` e o retângulo da barra estiver fora da tela (recolhida), esconder, checado no mesmo tique.
- Vários monitores: barra principal pelo `SHAppBarMessage`; outras por `Shell_SecondaryTrayWnd`.
  - Primeira versão: só no monitor da barra principal (ou o escolhido), sem cópias por tela.
- Widget de clima do Windows ocupa o canto esquerdo com ícones centralizados.
  - Não há API para a largura dele; o jeito é a usuária desligar "Widgets" nas configurações da barra (o Prisma pode só avisar).
  - Com ícones à esquerda, o canto é do botão Iniciar e o widget iria para perto da bandeja.
- Ícones centralizados crescendo podem chegar ao canto e ficar por baixo do widget. Aceitável com a faixa estreita.
  - `MSTaskListWClass` daria a largura, mas é XAML no Windows 11 e o retângulo nem sempre bate com os ícones.
- Captura: o widget já sai das capturas (`hide_from_capture`), igual hoje.

Custo: pequeno. Nada novo no desenho; só posição, um hook de primeiro plano e as regras de esconder.

### 2. `SetParent` na `Shell_TrayWnd`

Widget vira filho da janela da barra (`WS_CHILD`, `SetParent(hwnd, FindWindow("Shell_TrayWnd"))`).

- Funciona: caminho das bibliotecas para Windows 11 (Deskband11Lib, ComposeWindowsTaskBar, abaixo).
- Vantagem: sobe e desce com a barra (auto-hide, tela cheia e ordem Z resolvidos).
- Barra do Windows 11 é XAML por cima da `Shell_TrayWnd`; largura de Iniciar, pesquisa e widgets muda entre builds.
- As bibliotecas usam UI Automation para achar esses botões e recalcular a posição várias vezes por segundo.
- Não achei fonte oficial sobre filho Win32 com a parte XAML; tratar como risco a testar.
- Janela em camadas como filho só a partir do Windows 8; `UpdateLayeredWindow` passa a usar coordenadas do pai: muda `Layered::paint`.
- O Prisma prende uma janela dentro do `explorer.exe`: se travar, a barra pode engasgar.
- Explorer reiniciando: o widget some e precisa ser recriado ao receber `"TaskbarCreated"`.
- DPI/integridade: Prisma elevado e Explorer não faz `SetParent` falhar (UIPI). O Prisma roda sem elevação, então ok, mas é mais uma condição.

Custo: médio, risco alto e quebra a cada atualização grande do Windows.

### 3. Deskband (`IDeskBand`)

- Removido no Windows 11: a barra nova não carrega deskbands.
- Só volta com a barra antiga (ExplorerPatcher ou similares), que a usuária não usa.
- Exigiria DLL COM registrada no Windows, o que o Prisma não faz.
- **Descartado.**

## Como outros apps fazem

Pesquisa só de leitura (páginas e código no GitHub, nada baixado).

- **TrafficMonitor** (`TrafficMonitor/TaskBarDlg.cpp`): acha `Shell_TrayWnd` (e as secundárias), lê `GetWindowRect`, posiciona com `MoveWindow` em coordenadas de tela e reafirma `SetWindowPos(wndTopMost)` quando a barra recebe o foco (mesmo remédio de ordem Z do jeito 1).
  - Não confirmei se a parte não lida faz `SetParent`.
  - Custo de manutenção pelo histórico: 1.84/1.85 corrigem sobreposição com os widgets do Windows 11 dos dois lados; 1.84.1 corrige posição com botão de pesquisa mais largo; 1.85 corrige posição em tela de toque a partir da build 22621; 1.85.1 cria opção para evitar sobreposição; 1.51/1.77 tratam o Explorer reiniciando; 1.86 traz monitor secundário.
  - Fonte: github.com/zhongyang219/TrafficMonitor (TaskBarDlg.cpp, UpdateLog/update_log.md).
- **TaskbarX**: feito para Windows 10; move os ícones da barra, não cria janela própria (inferido; o README não explica a técnica).
  - No Windows 11 só o estilo de fundo funciona, até a build 22621.1265. Arquivado em 06/2025. Não serve de modelo.
  - Fonte: github.com/ChrisAnd1998/TaskbarX.
- **Deskband11Lib** (github.com/airtaxi/Deskband11Lib): popup vira filho de `Shell_TrayWnd`/`Shell_SecondaryTrayWnd` com `SetParent`, depois `SetWindowPos` + `SetWindowRgn`.
  - UI Automation para Iniciar, Widgets e grupo de apps; lê `TaskbarAl` no registro para o alinhamento.
  - Eventos para barra recriada, mudança de DPI (desanexa e reanexa) e monitor desconectado.
- **ComposeWindowsTaskBar** (github.com/LionZXY/ComposeWindowsTaskBar): diz "Windows has no API for this" e que o `IDeskBand` saiu no Windows 11.
  - Janela transparente sem borda como `WS_CHILD` de `Shell_TrayWnd`; geometria reconciliada várias vezes por segundo.
  - Modo reserva "Overlay" (janela por cima, o jeito 1).
- **Windhawk / ExplorerPatcher**: alteram o próprio Explorer (injeção ou barra antiga). Fora de questão para o Prisma; não pesquisados a fundo.

Sem fonte encontrada (vem da experiência com a API, testar): ordem Z ao clicar na barra, auto-hide, tela cheia e a mensagem `"TaskbarCreated"`.

## Recomendação

- Fazer o **jeito 1**: modo "Preso na barra" na tela Widget.
  - Só aceita o estilo 0 (faixa); ignora `widget_x/widget_y`; calcula a posição pela barra principal.
  - Mudança estimada: ~120–180 linhas, sem tocar no desenho.
- `src/config.rs`: campo `widget_dock: bool` (salvar/carregar/padrão).
- `src/overlays.rs`: `dock_pos()` (SHAppBarMessage + centro vertical + escala), usada em `Widget::update` no lugar de `widget_x/y`.
  - Esconder com auto-hide recolhido e com tela cheia.
  - `WM_NCHITTEST` devolve `HTCLIENT` no modo preso (não arrasta).
- `src/app.rs`: registrar `"TaskbarCreated"`; reagir a `WM_DISPLAYCHANGE`/`WM_SETTINGCHANGE`; `SetWinEventHook(EVENT_SYSTEM_FOREGROUND)` para reafirmar topmost quando a barra vier à frente.
- `src/pages/widget.rs`: interruptor e aviso para desligar o widget de clima do Windows, se ligado (lido em `HKCU\...\Explorer\Advanced\TaskbarDa`).
- Manuais (pt/en) e `docs/MAPA.md` no mesmo commit da implementação.
- Por que não `SetParent` primeiro: o jeito 1 reaproveita a janela em camadas como está, não prende nada dentro do `explorer.exe` e é o modo reserva dessas bibliotecas.
- Plano B: `SetParent`, se, na prática, o piscar ao clicar na barra ou o auto-hide incomodarem; custo sobe para ~250–350 linhas (coordenadas do pai em `Layered::paint`, recriação ao reiniciar o Explorer, UI Automation para os botões).

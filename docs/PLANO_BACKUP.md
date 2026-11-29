# Plano: backup em nuvem (Google Drive primeiro)

Serve para: guiar a página Backup do Prisma (pastas escolhidas → Google Drive, regras por pasta).
Estado (2026-11-28): motor da fase 1 (35035d3, 8e1ce68; medidas na seção 3) e tela (filha B, seção 7;
`src/pages/backup.rs`, branch `claude/charming-newton-36ee9d`) feitos; a tela não foi testada contra o Drive. Estudo do cfapi
juntado (`docs/estudo-streaming-cfapi.md`). App do Google publicado em produção (2026-11-28; domínio: `maliquem.github.io/Prisma/`, política em
`docs/privacy.html`, já na master em 5c13328).
Próximo passo: fase 2 + árvore de seleção (5.2, ordem dela 2026-11-29): filha F2 (motor, Opus) e filha T
(tela, Sonnet) em paralelo; T faz a árvore e, depois de F2 pronta, a tela da fase 2. Junta quando as duas (e S1)
terminarem. Build da tela da fase 1 ainda sem a aprovação dela.
Fase S (saves de jogos, 5.5): S1 feita (8e21170, d901c90), falta medir 5.5.6 (segundo login dela).
Pesquisa bruta com URLs: pasta de notas da sessão principal, `pesquisa-drive-api.md` e `pesquisa-cfapi.md`.

## 1. Decisões

### 1.1 Pendentes (dela)
- Cliente OAuth: ela cria o projeto no Google Cloud (seção 2). Sem ele nada fala com o Drive.
- Limite de apagar por rodada: proposto mais de 50 arquivos ou mais de 10% da pasta → para e pergunta; sem
  resposta ainda (vale o proposto até ela mudar; ajustável na tela).
- Decidido: streaming numa pasta própria "Prisma Drive" (decisão dela, 2026-11-28), depois do estudo (5.3).

### 1.2 Tomadas (pedido dela, brief de 2026-11-28)
- Só Google Drive agora; OneDrive e Dropbox depois, pelo mesmo trait (seção 4.1).
- Regras por pasta, cada uma liga e desliga sozinha: novo, mudou, apagou no PC → apaga no Drive,
  apagou no Drive → apaga no PC, baixar o que só está no Drive.
- Pastas e exclusões entram e saem a qualquer hora.
- Só vale o que o Prisma enviou; o que entrou no Drive por outro caminho não importa.
- Proteções ligadas por padrão (ela pode desligar): apagar vai para a lixeira (Windows e Drive); limite por
  rodada; simulação antes de ligar regra de apagar; disco ou pasta ausente nunca vira "tudo apagado".

### 1.3 Tomadas (técnicas, desta sessão)
- Escopo `drive.file` só: não sensível, sem auditoria CASA (`drive` e `drive.readonly` são restritos).
- App no console em "Em produção" desde o início: com escopo não sensível não exige verificação, e em "Teste" o
  refresh token expira em 7 dias. Verificação de marca é opcional (só mostra logo).
- HTTP pelo WinHttp que já existe (`src/sys/update.rs`), sem crate nova. Sem tokio no motor: threads.
- Hash local SHA-256 (o Drive guarda `sha256Checksum`); só se calcula para arquivo com tamanho ou data diferente.
- Detecção local sem administrador: varredura por `FindFirstFileExW` (tamanho e data, sem abrir arquivo) contra o
  índice, mais `ReadDirectoryChangesW` com o Prisma aberto. USN só com o Prisma elevado (fase 4; `sys/index.rs`
  já lê o diário e exige admin).
- Motor roda em threads dentro do processo principal (o Prisma fica na bandeja), não em processo à parte.

## 2. Cliente OAuth (passos para ela; nada de senha ou token no chat)
1. console.cloud.google.com → novo projeto "Prisma Backup".
2. APIs e serviços → Biblioteca → "Google Drive API" → Ativar.
3. Google Auth Platform → Branding: nome "Prisma", e-mail de suporte dela; página inicial
   `https://maliquem.github.io/Prisma/`, política `https://maliquem.github.io/Prisma/privacy.html`, termos em branco,
   domínio autorizado `maliquem.github.io`.
4. Audience: Externo; depois "Publicar app" (Em produção).
5. Data access → adicionar escopo `.../auth/drive.file`.
6. Clients → Criar cliente → tipo "App para computador" → baixar o JSON.
7. No Prisma, página Backup → "Importar cliente" → escolher o JSON. Fica só no PC dela.
- Build pública (depois): o ID e o segredo entram por variável na compilação; o Google trata segredo de app
  desktop como não secreto.
- Falta conferir no console: nomes exatos dos menus (vieram de busca, não de página lida inteira).

## 3. Fatos da API (documentação oficial)
- Upload resumível: pedaço múltiplo de 256 KiB; falha → consulta com `Content-Range: */total`, resposta 308 com
  `Range` diz até onde chegou; sessão vale 1 semana; até 5 TB por arquivo. `manage-uploads`.
- Arquivo pequeno: upload multipart numa requisição só (até 5 MB).
- Cotas: 750 GB/dia de envio por usuário; 325.000 consultas/min por usuário. `guides/limits`.
- Erro de cota (403 `userRateLimitExceeded`, 429) → backoff exponencial com sorteio. `handle-errors`.
- Cursor: `changes.getStartPageToken` e `changes.list(pageToken)` → `newStartPageToken`. `manage-changes`.
- `files.delete` é permanente; lixeira = `files.update` com `trashed=true`.
- Login: loopback `127.0.0.1:<porta livre>` + PKCE S256; refresh token no Credential Manager (`CredWriteW`,
  feature `Win32_Security_Credentials`, falta no `Cargo.toml`).
- Hipótese, medir na fase 1: com `drive.file`, `changes.list` só traz arquivos criados pelo app.
- Medido (2026-11-28): `sha256Checksum` vem preenchido já na resposta do upload (5.000/5.000 pequenos, 3/3 de
  2 GB, 12/12 de 16 MiB); "Conferir" achou 0 diferentes em 1.003 arquivos.
- Medido: arquivos pequenos (1–64 KB) sobem a ~4/s com 6 threads (5.000 em 1.307 s; 1.000 em 237 s). Teto do
  Drive, não do link.
- Medido: 12 × 16 MiB com 1 / 6 / 12 threads = 5,3 / 14,7 / 18,5 MB/s; 3 × 2 GB com 6 threads = 25,7 MB/s
  (pedaço 32 MiB). Velocidade do link não medida à parte.
- Medido: pico do working set 26–56 MB com repouso de 19 MB (+37 MB no pior caso, 12 threads); meta de 4.2 cumprida.
- Medido: segunda rodada sem mudança termina em 1–2 s e não envia nada (6 GB e 1.000 pequenos).
- Medido: o WinHttp segue o 308 do envio resumível como redirecionamento e falha (erro 12156); desligar com
  `WINHTTP_OPTION_REDIRECT_POLICY_NEVER` em cada pedido.
- Medido: com `drive.file`, mandar para a lixeira uma pasta com muitos descendentes dá 403 ("write access to all
  of the children"), mesmo todos criados pelo app e já na lixeira: falhou na de ~5.000; as de 500 e 1.000 foram (direto ou depois dos filhos, não separado).
  `test::trash_tree` desce e manda os filhos antes; a pasta `pequenos` (5.000 abaixo) ficou vazia e fora da
  lixeira. Fase 2: apagar no Drive vai arquivo por arquivo, nunca a pasta grande de uma vez.
- Modo Teste do Google: o refresh token vence em 7 dias; publicar o app evita.

## 4. Arquitetura (novo `src/backup/`, nenhum arquivo de `copy.rs`/`copylist.rs`/`copies.rs`)
| Arquivo | O que faz |
|---|---|
| `backup/mod.rs` | `Folder` (raiz local, id remoto, `Rules`, exclusões), `Rules` (5 bools), lista em `data_dir()\backup\folders.tsv`, `snapshot()` para a página |
| `backup/provider.rs` | trait `Provider`: `list`, `mkdir`, `upload` (simples e resumível), `download`, `trash`, `changes`, `quota` |
| `backup/gdrive.rs` | `Provider` do Google Drive |
| `backup/http.rs` | WinHttp com sessão reaproveitada, corpo em pedaços, `Content-Range`; tira o núcleo de `sys/update.rs` sem mudar quem chama |
| `backup/oauth.rs` | loopback + PKCE, refresh, Credential Manager |
| `backup/index.rs` | índice por pasta: caminho, tamanho, data, sha256, id remoto, estado; `data_dir()\backup\<id>.idx` |
| `backup/scan.rs` | varredura e vigia (`ReadDirectoryChangesW`) |
| `backup/plan.rs` | diferença índice × disco × remoto → ações, filtradas pelas `Rules` e pelas proteções. Sem rede: todos os testes aqui |
| `backup/run.rs` | fila e N threads de envio, progresso (MB/s, ETA), retomada |
| `pages/backup.rs` | página: pastas, regras, exclusões, estado, progresso |

### 4.1 Trait
- Um provedor = um arquivo. OneDrive: Graph delta + quickXorHash. Dropbox: `list_folder` cursor + `content_hash`.
- O índice guarda o hash do provedor ao lado do SHA-256 local quando o provedor não dá SHA-256.

### 4.2 Velocidade
- N envios em paralelo (padrão 6, ajustável 1 a 16); pedaço padrão 32 MiB (ajustável, múltiplo de 256 KiB).
- Arquivo ≤ 5 MB: multipart; maior: resumível. Pequenos primeiro? Não: grandes e pequenos misturados mantêm o
  link cheio (medir).
- RAM limitada (pedido dela, 2026-11-28: o app do Drive para Windows come RAM conforme o envio):
  - o pedaço de 32 MiB é do protocolo, não da memória: lê o arquivo e escreve no WinHttp com buffer fixo
    pequeno por thread (1–4 MiB), nunca o arquivo nem o pedaço inteiro na memória;
  - fila de envio por streaming da varredura, sem lista de todos os arquivos com dados extras na memória;
  - índice compacto (caminho + números), carregado por pasta;
  - meta: pico de RAM do Prisma durante o envio ≤ +100 MB sobre o repouso, qualquer tamanho ou número de arquivos.
- `modifiedTime` enviado com o arquivo: o Drive mostra a data real.
- Estrutura no Drive: `Prisma Backup/<nome do PC>/<nome da pasta>/...`; ids das pastas no índice (sem busca por nome).

### 4.3 Casos de canto (rclone bisync como referência)
- Arquivo aberto: abrir com compartilhamento total; mudou durante o envio (tamanho ou data) → volta para a fila.
- Link de pasta e junção: pular (como `sys/copy.rs::walk`). Caminho longo: prefixo `\\?\`.
- Renomear e mover: mesmo tamanho + sha256 de um que sumiu → `files.update` (nome e pai), sem reenviar (fase 2).
- Conflito (mudou dos dois lados): fica o do PC; o do Drive vira "nome (conflito AAAA-MM-DD).ext" (fase 2).
- Nome inválido no Windows ao baixar (`:*?"<>|`, nomes reservados): troca por `_` e anota no índice (fase 2).
- Google Docs sem binário: com `drive.file` não aparecem; se aparecerem, "não baixável".
- Pasta ou disco ausente: raiz não existe ou volume desmontado → pasta "ausente", nenhuma ação. Varredura que
  acha 0 itens onde o índice tinha muitos conta como ausente.

## 5. Fases

### 5.1 Fase 1: só ida + tela de estado (filhas A e B)
- Login, importar cliente, sair da conta.
- Pastas: adicionar, tirar, exclusões (padrões: `Thumbs.db`, `desktop.ini`, `~$*`, `*.tmp`).
- Regras desta fase: enviar novo, enviar mudou (as outras três ficam escondidas até a fase 2).
- Quando roda, por pasta (pedido dela, 2026-11-28): botão "Fazer agora" sempre, mais uma agenda:
  - sempre que tiver algo novo (vigia, 10 s de espera; e ao abrir o Prisma) — padrão;
  - a cada N horas; todo dia às HH:MM; dias da semana escolhidos às HH:MM; todo mês no dia D às HH:MM;
  - só quando eu mandar.
  - Horário perdido (PC desligado ou Prisma fechado): roda ao abrir, uma vez só.
  - Reaproveitar `days_from_civil`, `civil`, `now` de `sys/copylist.rs` (públicas); a agenda fica em
    `backup/` (`Schedule`), sem mexer em `copylist.rs`. Testes de próximo horário e de horário perdido.
- Tela de estado por pasta: no PC e no Drive / só no PC / só no Drive / pendente; lista filtrável; vem do índice
  (rápida) e "Conferir" refaz pelo Drive.
- Progresso: MB/s, arquivos, ETA, erros com motivo; pausar.
- Pronto quando: pasta de teste com 5.000 pequenos + 3 grandes (≥ 2 GB) sobe inteira, hash confere no servidor,
  segunda rodada sem mudança termina em segundos e não envia nada, o envio usa o link inteiro (medir) e o
  pico de RAM fica na meta de 4.2 (medir o working set de pico).
  Cumprido em 2026-11-28 (seção 3), com os grandes numa rodada à parte depois da correção do 308.

### 5.2 Fase 2: apagar e baixar + árvore de seleção
- `changes.list` com cursor guardado; índice remoto.
- Regras (`Rules.del_remote`, `del_local`, `download`, hoje ocultas): apagou no PC → Drive (lixeira, arquivo por
  arquivo: pasta grande dá 403, seção 3), apagou no Drive → PC (lixeira do Windows), baixar só no Drive.
- Simulação obrigatória ao ligar regra de apagar: lista do que sairia, ela confirma.
- Limite por rodada (1.1); renomear sem reenviar; conflitos; nomes inválidos (4.3).

#### 5.2.1 Árvore de seleção (pedido dela, 2026-11-29, por voz, confirmado)
- Ao adicionar uma pasta (e depois, a qualquer hora), tela com a árvore completa: abre subpastas até o fim,
  marca e desmarca qualquer pasta ou arquivo.
- Desmarcar = ignorar (como `.gitignore`): pasta desmarcada sai inteira; dentro de pasta marcada, dá para
  desmarcar só alguns itens.
- Item novo que aparecer dentro de pasta marcada entra sozinho ("Entra sim").
- Regras da pasta valem junto com a seleção. Seleção e regras editáveis a qualquer hora; valem na próxima rodada.
- Marcou algo que estava fora: sobe na próxima rodada.
- Desmarcou algo que já está no Drive: para de subir e pergunta "Quer apagar do Drive o que já está lá?" (Sim/Não);
  só apaga com o Sim (lixeira do Drive).
- Tela (filha T, 2026-11-29): árvore feita (`src/pages/backup_tree.rs`); a pergunta de apagar do Drive fica para a
  parte 2 (ponto marcado em `confirm`, `src/pages/backup.rs`).
- Pedidos de T ao motor: `add_with(root, excl)` (hoje `add` + `set_excl`: a primeira rodada de uma pasta nova pode
  começar com a lista padrão); exportar `plan::excluded` (a árvore não marca o que os padrões de nome tiram).

#### 5.2.2 Contrato entre motor (F2) e tela (T)
- Seleção = entradas de `excl` (via `set_excl`) que começam com `\`: caminho relativo ancorado na raiz da pasta
  (`\Sub\Pasta`, `\Sub\arq.txt`), sem diferenciar maiúsculas; tira o item e tudo abaixo dele. Entradas sem `\`
  seguem como padrão de nome (glob, `plan::excluded`). F2 faz o casamento em `plan::excluded`; T só grava.
- `pub fn remote_under(id: u32, rels: &[String]) -> (u64, u64)`: arquivos e bytes que o Prisma já enviou sob
  esses caminhos (pelo índice). `pub fn trash_remote(id: u32, rels: &[String])`: manda para a lixeira do Drive,
  arquivo por arquivo, em segundo plano; progresso pelo `snapshot()`.
- Fase 2: `pub fn simulate(id: u32, rules: Rules) -> Sim` (`Sim { trash_drive, trash_pc, download: Vec<String> }`);
  limite: `set_delete_limit(files: u32, pct: u8)`; rodada que passa do limite para com estado "esperando
  confirmação" no `snapshot()` e `confirm_deletes(id, bool)`. F2 pode ajustar nomes; anota aqui o que mudar.
### 5.3 Fase 3: streaming (cfapi), só depois do estudo
- Estado (2026-11-28): estudo feito, viável sem MSIX e sem admin; recomendação fazer depois da fase 2. Regras e
  números em `docs/estudo-streaming-cfapi.md` (seções 6 e 2); protótipo em `tools/cfapi-proto/`.
- Estudo antes (protótipo isolado, pasta de teste): registrar sync root como usuário comum e exe sem MSIX;
  `FETCH_DATA` com o Prisma aberto e fechado; desregistrar sem perder arquivo; disco externo NTFS.
- Viável no papel: `windows` 0.62 tem `Win32::Storage::CloudFilters`; crate `cloud-filter` (MIT, experimental)
  como referência; amostra `CloudMirror` da Microsoft.
- Riscos: só NTFS; sem o Prisma rodando o arquivo não abre; sync root que fica registrada depois de queda deixa o
  Explorer estranho (precisa limpar ao iniciar e na desinstalação); pasta dentro do OneDrive não pode virar sync
  root de outro provedor.
- Onde: pasta própria "Prisma Drive" com tudo do backup sob demanda (decisão dela, 2026-11-28).
- Se o estudo não fechar: fica o download comum da fase 2.

### 5.4 Fase 4: depois
- OneDrive e Dropbox. USN quando elevado.

### 5.5 Fase S: saves de jogos (Prisma + Prisma Launcher), depois da fase 1
Pedido dela, 2026-11-28 (por voz, pela sessão Prisma). Decisões em 5.5.9.

#### 5.5.1 O que faz
- Jogo de PC: ao fim de cada sessão de jogo, sobe a pasta de save para o Drive como um slot novo (data, hora, PC).
- Slots: N por jogo (padrão geral 10, ajustável no geral e por jogo); passou de N, o mais velho vai para a lixeira.
- Slot igual ao anterior (mesmos hashes) não vira slot novo.
- Restaurar pelo Prisma e pelo Launcher: lista de slots com data, hora e PC → substitui a pasta original.
  - Proteção: antes de restaurar, o estado atual vira um slot "antes de restaurar" (não conta no N).
- Dois PCs: antes de abrir o jogo pelo Launcher, se o Drive tem slot mais novo de outro PC, baixa e restaura.
  - Progresso nos dois lados (local mudou depois do último slot e o Drive tem slot mais novo de outro PC):
    pergunta qual manter; o outro vira slot (nada se perde).
- Steam Cloud: ligar o backup do Prisma num jogo desliga a nuvem do Steam daquele jogo.
- Emuladores: por emulador, pergunta "fazer backup de saves e save states?"; liga para todos os jogos dele.
  - Sem slots (o emulador já tem os dele): ao fim da sessão, sobe os arquivos de save/state modificados.
  - Outro PC: antes de abrir, baixa o save mais novo para a pasta do emulador; save state avisa "pode não ser
    compatível" (versão do emulador ou core diferente).

#### 5.5.2 Estrutura no Drive (pedido dela)
- `Game Saves/Jogos de PC/<nome completo do jogo>/<AAAA-MM-DD HH-MM-SS - PC>.zip`; dentro, `<caminho do save>/...`
- `Game Saves/Emuladores/<emulador>/saves/...` e `.../states/...`
- Caminho do save guardado na forma portável (`%USERPROFILE%\Documents\My Games\X`, `<path-to-game>\save`),
  para outro PC mapear para o caminho dele.

#### 5.5.3 Onde estão os saves
- Jogo de PC: PCGamingWiki, que o Launcher já lê (`K:\src\Prisma Launcher\crates\launcher-core\src\metadata\pcgamingwiki.rs`,
  `game_paths(…, "saves")` e `path_var` → `%APPDATA%`, `<path-to-game>`, `<user-id>`, `<Steam-folder>`).
  - `<user-id>` (Steam, Ubisoft…): curinga; vale a pasta que existir.
  - Caminho de registro (HKCU): fase depois (só arquivo agora).
  - Sem dado no PCGamingWiki ou errado: ela escolhe a pasta à mão por jogo.
  - Alternativa: manifest do Ludusavi (MIT, 17,8 MB, gerado do PCGamingWiki), só se o PCGamingWiki falhar
    (pesquisa 2026-11-28: o PCGamingWiki respondeu 403 a acesso automático da pesquisa).
- Emuladores: tabela por emulador dos presets do Launcher (`launcher-core/src/emulators/presets.rs`: DuckStation,
  PCSX2, PPSSPP, Dolphin, Cemu, Ryujinx, Eden, Azahar, melonDS, mGBA, simple64, Snes9x, bsnes, Mesen, Flycast,
  xemu, Xenia, RetroArch e cores), lendo a pasta de saves/states do config de cada um
  (RetroArch: `savefile_directory`, `savestate_directory` em `retroarch.cfg`). Pesquisa por emulador na filha.

#### 5.5.4 Steam Cloud
- Medido (2026-11-28, `X:\steam\userdata\<conta>\7\remote\sharedconfig.vdf`): por jogo,
  `Software/Valve/Steam/apps/<appid>/cloudenabled "0"`.
- Hipótese: o Steam regrava o arquivo ao fechar → editar só com o Steam fechado; testar.
- Antes de desligar, o primeiro slot sai do save local atual.

#### 5.5.5 Divisão Prisma × Launcher
- Prisma: motor do Drive, login, slots, comparação entre PCs, restaurar, aba "Saves" na página Backup.
- Launcher: sabe o jogo, o caminho (PCGamingWiki), a sessão (`launch/tracker.rs` → `GameStarted`/`GameStopped`)
  e abre o jogo (onde entra a sincronização antes de abrir). Pede tudo ao Prisma pelo `prisma-link`.
- `prisma-link` (`crates/prisma-link/src/proto.rs`): pedidos novos `SaveBackup` (fim de sessão), `SaveSync` (antes
  de abrir; responde "pode abrir" ou "pergunte"), `SaveSlots`, `SaveRestore`, `SaveConfig`.
  - O Launcher pega o `prisma-link` do git por rev (`launcher-core/Cargo.toml:27`): subir a rev depois.
- Jogo aberto fora do Launcher: backup no fim da sessão continua se o Launcher vê o processo; a sincronização
  antes de abrir não acontece.

#### 5.5.6 Hipóteses a medir
- `drive.file` entre PCs: arquivo criado pelo Prisma no PC A aparece para o Prisma no PC B (mesmo cliente OAuth).
  Sem isso, a fase S não funciona entre PCs. Medir primeiro.
- Tempo de um slot típico (≤ 50 MB, centenas de arquivos).

#### 5.5.7 Filhas
- S1, Opus alto: `src/backup/saves.rs` (slots, layout, comparação, restaurar, Steam Cloud) + pedidos no `prisma-link`.
- Ordem (decisão dela, 2026-11-28): a sessão "Prisma: Launcher" abre uma sessão de mockup da tela de backup de
  saves e da configuração (pedido já passado); depois de S1 pronta, esta sessão combina a ponte (`prisma-link`)
  com a sessão "Prisma: Launcher".
- S2, Sonnet alto, no Prisma Launcher: chamadas no fim da sessão e antes de abrir, tela de slots e restaurar,
  configuração por jogo e por emulador, tabela de pastas dos emuladores.
- S3, Sonnet alto: aba Saves na página Backup do Prisma; guias e CHANGELOG dos dois projetos.

#### 5.5.8 Testes
- Jogo falso com pasta de save de teste e emulador com pasta de teste; nunca saves de verdade dela até ela
  liberar. Dois PCs: simular com dois nomes de PC na mesma máquina.

#### 5.5.9 Decisões dela (2026-11-28)
- Caminhos dos saves: PCGamingWiki (o que o Launcher já lê); sem dado, ela escolhe a pasta à mão.
- O Prisma faz backup e restauração; o Launcher só pede. Prisma fechado: o Launcher o abre escondido na bandeja.
- Slot = um .zip por slot (`<slot AAAA-MM-DD HH-MM-SS - PC>.zip`), não pasta aberta. Emuladores seguem sem slots
  (arquivos soltos, 5.5.1).

## 6. Testes
- Só pasta de teste no PC (fora de F:) e pasta de teste no Drive; nunca os arquivos dela.
- `plan.rs`: testes de unidade cobrindo cada regra ligada e desligada, ausente, limite, conflito.
- Flag `--test-backup=<pasta>`: roda uma rodada contra `Prisma Backup Teste/` no Drive e grava relatório.
- O primeiro login é dela (navegador); o token fica no Credential Manager e a filha usa depois.

## 7. Filhas (regra 4.2)
- A, Opus alto: `backup/` inteiro (motor, http, oauth, índice, varredura, plano, threads) + `--test-backup`.
- B, Sonnet alto, depois de A juntada: `pages/backup.rs`, entrada na barra (`NAV`, `pages/mod.rs`), `res/*.tsv`,
  `docs/guide/GUIDE.md` e `GUIA.md`, `CHANGELOG.md`.
- Fase 2 (2026-11-29): F2, Opus alto, `src/backup/*` (motor, contrato 5.2.2); T, Sonnet alto, `src/pages/backup.rs`,
  `res/*.tsv`, guias, CHANGELOG (árvore primeiro; tela da fase 2 depois de juntar F2 no branch dela).
- Fase 3: estudo em filha Opus alto; código só depois da decisão dela.
- Cada filha atualiza `docs/MAPA.md` no próprio commit e o estado aqui.

## 8. Descartado
- `drive` / `drive.readonly`: escopos restritos, exigem auditoria CASA.
- rclone embutido: só referência de casos de canto.
- USN sem administrador: o Windows exige handle de volume.

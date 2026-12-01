# Plano: backup em nuvem (Google Drive primeiro)

Serve para: guiar a página Backup do Prisma (pastas escolhidas → Google Drive, regras por pasta).
Estado (2026-11-28): motor da fase 1 (35035d3, 8e1ce68; medidas na seção 3) e tela (filha B, seção 7;
`src/pages/backup.rs`, branch `claude/charming-newton-36ee9d`) feitos; a tela não foi testada contra o Drive. Estudo do cfapi
juntado (`docs/estudo-streaming-cfapi.md`). App do Google publicado em produção (2026-11-28; domínio: `maliquem.github.io/Prisma/`, política em
`docs/privacy.html`, já na master em 5c13328).
Fase 2 (motor): F2 feita (branch `claude/fervent-moser-efaedb`, 2026-11-29; 5.2 "Feito", mudanças do contrato
em 5.2.2); rodada real com dois "PCs" no Drive passou.
T (tela) feita: árvore e tela da fase 2 (branch `claude/backup-tela-arvore`, com o de F2 junto, 2026-11-29);
fotos com estado inventado, tela da fase 2 não testada contra o Drive.
Fase 1 aprovada por ela e na master (v2.3.3). F2, T e S1 juntados no branch `claude/upbeat-archimedes-6438e2` (2026-11-29).
Próximo passo: ela testa a build da fase 2 + árvore com pasta de teste; depois push (ordem dela) e limpeza.
Fase S (saves de jogos, 5.5): S1 feita (motor `src/backup/saves.rs`, contrato 5.5.5, funcionamento 5.5.10;
branch `claude/vigilant-easley-803d7c`); rodada real com dois PCs simulados passou; hipótese 5.5.6 confirmada
(`drive.file` entre logins); N de slots no Drive, um só para todos os PCs. Nuvem da Steam testada com jogo
real (Divinum, 2026-11-29, 5.5.4): sem aviso de conflito; o que o slot não tem a Steam traz de volta, e o
Prisma avisa por `steam_back` (decisão dela).
S3 feita (aba Saves, `src/pages/backup_saves.rs`, branch `claude/charming-mcnulty-7f970b`, 2026-11-29): falta
juntar na master e ela testar.
Próximo passo da fase S: S2 (Launcher) sobre o contrato 5.5.5; juntar S3.
Pesquisa bruta com URLs: pasta de notas da sessão principal, `pesquisa-drive-api.md` e `pesquisa-cfapi.md`.

## 1. Decisões

### 1.1 Pendentes (dela)
- Cliente OAuth: ela cria o projeto no Google Cloud (seção 2). Sem ele nada fala com o Drive.
- Decidido: o limite de apagar por rodada é uma opção que ela pode desligar (pedido dela, 2026-11-29); ligada de
  fábrica, 50 arquivos ou 10% da pasta → para e pergunta.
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
- Feito (F2, branch `claude/fervent-moser-efaedb`, 2026-11-29). Como funciona:
  - Cursor do `changes.list` em `<dados>\backup\changes.txt` (um para todas as pastas); 7ª coluna do índice =
    estado no Drive (`index.rs`; só quando há, a fase 1 lê igual). Cursor recusado (400, 404, 410) → cursor novo; as
    pastas da rodada conferem pelo Drive na hora, as outras (e as ausentes) perdem a raiz e conferem na rodada delas.
  - Primeira rodada com cursor, "Conferir" e pasta nova: confere pelo Drive (`reconcile`). Drive vazio (outra
    conta, pasta apagada lá) marca tudo como sumido: com ≥ 10 nada vai para a Lixeira do Windows e tudo sobe de novo.
  - `trash_remote`: o pedido só sai da lista depois da fila da rodada; rodada que cai tenta de novo.
  - Item que entrou no Drive numa pasta do Prisma (outro PC) entra no índice com data 0: só baixa, nunca vai para
    a lixeira. Baixa para `~$prisma-<pid>-<n>.tmp` na pasta, confere o SHA-256 e renomeia; não pisa em arquivo do
    PC que mudou ou apareceu no meio.
  - Renomear ou mover no Drive não conta: vale o caminho do PC, o id segue o mesmo.
  - O `changes` chega com segundos de atraso (visto na rodada real): antes de trocar o conteúdo de um arquivo lá,
    `Provider::current` lê o SHA-256 atual. Diferente do índice → não envia e a próxima rodada faz o conflito; na
    lixeira ou apagado → sobe como novo.
  - O `changes` também traz mudanças de um mesmo lote em rodadas diferentes (visto: o renomeado do conflito numa,
    o novo no caminho em outra) e arquivo recém-enviado sem SHA-256. No `pull`: hash vazio → `current` pelo id;
    novo em caminho ocupado → `occupants` lê o ocupante pelo id e, com nome trocado, entra como renomeado.
    Rodada real de 2026-11-29 (`saida8`): o novo de B não chegou a A nem na rodada seguinte (1,4 s depois);
    no app real cada PC tem a sua pasta (`<nome do PC>/`) e não há outro PC escrevendo nela.
  - Lixeira do Windows só se o arquivo do PC está igual ao índice (tamanho e data); raiz ausente não apaga nada.
  - Conflito (só com `changed` e `new` ligados; sem um deles fica "no PC e no Drive"): renomeia o do Drive para "nome (conflito AAAA-MM-DD).ext" (" 2", " 3" no mesmo dia), baixa a cópia
    e envia o do PC como novo.
  - Limite: conta lixeira do Drive + Lixeira do Windows contra os arquivos do índice fora das exclusões. Passou:
    nada é apagado, o resto da rodada segue. Não = sai do índice e fica onde está.
  - Rodada real (2026-11-29, `--test-backup=<pasta> --backup-rules=11111 --backup-limit=0,0`, pastas A e B de
    mesmo nome em `%TEMP%`, 6 arquivos pequenos): apagar, baixar, mudar e conflito nos dois sentidos; mover no PC
    renomeia lá sem reenviar. Rodada com trabalho 2,2 a 5 s; parada 1,3 a 1,5 s. `changes` atrasou uma vez
    (a proteção do `current` segurou o envio; o conflito saiu na rodada seguinte). Com 6 arquivos, 1 apagado (16%)
    passa dos 10% e espera confirmação: em pasta pequena o limite pergunta quase sempre.
  - Atalhos conhecidos: renomear no Drive não chega ao outro PC (B fica com o nome antigo);
    corrida entre conferir o arquivo do PC e renomear o baixado; data do Drive não vai para o arquivo baixado.
  - Com `download` ligado e `del_remote` desligado, o apagado no PC baixa de volta (teste dela, 2026-11-29: o passo
    "Baixar" falhou com o atalho antigo, que deixava "só no Drive").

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
- Tela (filha T, 2026-11-29): árvore (`src/pages/backup_tree.rs`), `add_with` na pasta nova e a pergunta de apagar
  do Drive (`newly_out` + `remote_under`/`trash_remote`) feitas.
- Limites: a árvore não marca o que os padrões de nome tiram (`plan::excluded` não é exportada); padrão digitado em
  **Não enviar** não faz a pergunta do Drive (o contrato recebe caminhos).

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
- Mudanças de F2 (valem estas):
  - `remote_under` e `trash_remote` aceitam `\Sub\Pasta` ou `Sub\Pasta`; `""` ou `\` = a pasta toda. Conta só o
    que segue no Drive. `trash_remote` roda na próxima rodada da pasta (já pedida) e conta no progresso como os
    envios; esvazia e apaga as pastas do Drive depois dos arquivos. A tela grava a exclusão antes (`set_excl`).
  - "Esperando confirmação" não está no `snapshot()` (FolderView sem campo novo): `waiting(id) -> Option<Sim>`
    (Some = parada no limite, com o que sairia). `confirm_deletes(id, bool)` como previsto.
  - `delete_limit() -> (u32, u8)`; 0 em `files` ou `pct` desliga essa parte. Padrão 50 e 10%. Guardado em
    `folders.tsv`.
  - `set_delete_ask(bool)` / `delete_ask()` (de T): desliga a pergunta sem perder os números (7º campo de `opts`);
    desligada, a rodada seguinte apaga também o que esperava resposta.
  - `simulate` lê o disco (varredura): chamar fora da thread da tela. Pasta inexistente → `Sim` vazio.
  - `Sim` é `pub use` em `backup`. Contagens da rodada em `run::Summary` (`changes`, `downloaded`, `moved`,
    `conflicts`, `trashed_drive`, `trashed_pc`, `held`), não expostas na tela.
  - `add_with(raiz: &Path, excl: Vec<String>) -> Result<u32, &str>` (pedido de T): `add` já com a seleção;
    `excl` é a lista inteira como em `set_excl` (padrões `DEFAULT_EXCL` incluídos, a tela junta). A 1ª rodada não
    envia o que ficou de fora. `add(raiz)` = `add_with` com `DEFAULT_EXCL`.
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
- Hipótese: o Steam regrava o arquivo ao fechar → editar só com o Steam fechado (S1 recusa com `steam_open` se
  `steam.exe` roda); a regravação ao fechar não foi medida.
- Feito (S1): `set_cloud` muda ou cria `cloudenabled "0"` em toda conta de `<Steam>\userdata\*\7\remote`; a
  primeira mudança guarda `sharedconfig.vdf.prisma` ao lado. Testado só em cópias (sem `Software`; `apps` sem o
  app; app já em "0"); o arquivo dela nunca foi tocado.
- Antes de desligar, o primeiro slot sai do save local atual.
- Regra nova (dela, 2026-11-28, pela sessão do Launcher): dois modos por jogo da Steam, geral + por jogo
  (`SteamMode`; padrão `together`). Jogo fora da Steam: sempre `launcher_only`.
  - `together`: nuvem da Steam ligada; o Prisma só faz slots no fim da sessão; `SaveSync` não faz nada.
    Restaurar: o Prisma desliga a nuvem do jogo (Steam fechada, senão `steam_open`), restaura, e religa quando
    a Steam estiver fechada (antes de cada trabalho de saves). Ela quis religar com o jogo aberto; por arquivo
    não dá (a Steam aberta regrava o `sharedconfig.vdf`).
  - `launcher_only`: nuvem desligada; `SaveSync` antes de abrir e backup no fim (o que S1 já fazia).
  - Regra única (`want_off`): nuvem desligada só com backup ligado em `launcher_only`. Antes de cada trabalho,
    com a Steam fechada, o Prisma acerta todo jogo fora dela (religa depois de restaurar ou de desligar o backup;
    refaz a troca de modo que falhou com a Steam aberta).
  - Testado com jogo real (Divinum, appid 1148130, 2026-11-29; `--saves-game=` e `enable=`/`mode=` no
    `--test-saves`). Nenhum caso mostrou aviso de conflito.
    - A Steam lê o `cloudenabled` que o Prisma grava: em Propriedades a nuvem aparece desligada, e o save novo
      fica só no PC (`last_sync_state` `changeslocally`).
    - Restaurar em `together` um slot que troca o conteúdo de um arquivo: fica o restaurado, e a Steam o sobe
      ao abrir o jogo.
    - Align (`launcher_only` e de volta a `together`): fica o save feito com a nuvem desligada, e a Steam o
      sobe.
    - Falha: restaurar um slot que NÃO tem um arquivo que a nuvem tem (`save_r0.sav` criado depois do slot).
      A Steam o traz de volta sem aviso ao abrir o jogo, e a restauração fica pela metade. A Steam toma
      arquivo ausente por "baixar", não por "apagado". Decisão dela (2026-11-29): avisar na tela.
      O `done` do `SaveRestore` traz `steam_back` (os arquivos que a Steam vai trazer de volta, pelo
      `remotecache.vdf` do app); o Launcher avisa e oferece `launcher_only` antes de abrir a Steam.

#### 5.5.5 Divisão Prisma × Launcher
- Prisma: motor do Drive, login, slots, comparação entre PCs, restaurar, aba "Saves" na página Backup.
- Launcher: sabe o jogo, o caminho (PCGamingWiki), a sessão (`launch/tracker.rs` → `GameStarted`/`GameStopped`)
  e abre o jogo (onde entra a sincronização antes de abrir). Pede tudo ao Prisma pelo `prisma-link`.
- Contrato (`crates/prisma-link/src/proto.rs`, S1); o Prisma anuncia a cap `saves` no `Hello`.
  - Prisma fechado: o Launcher abre `prisma.exe --background` (bandeja, sem janela) e tenta o pipe de novo.
  - Chave: o nome completo do jogo (`SaveGame.name`) ou do emulador (`SaveEmulator.name`); é a pasta no Drive.
  - `SaveGame {name, paths, install_dir, steam_appid}`: `paths` na forma do PCGamingWiki; o Prisma resolve
    (`%VAR%`, `<path-to-game>` = `install_dir`, `<Steam-folder>`, `<username>`, `<user-id>` = a subpasta onde o
    resto existe, a mais nova, ou a única). `*`/`?` no último trecho = padrão de arquivos.
  - `SaveEmulator {name, saves, states, version?}`: pastas absolutas que o Launcher lê do config do emulador;
    vazio = sem. `version`: a versão do emulador neste PC, como o Launcher mostra (mande sempre).
  - Emulador: `done.state_from = {pc, version} | null` no `SaveSync` e no `SaveBackup`: quem subiu os save
    states por último (`Emuladores/<nome>/prisma-emu.json`, gravado quando um backup sobe states, mesmo se cair
    no meio). `null` (ou o campo ausente):
    nunca subiram, ou só por um Prisma antigo. O Launcher compara com a versão daqui e avisa antes de abrir
    ("veio do NOTEBOOK, versão 2.0.2; aqui 2.0.3"). `version` vazio: o Launcher de lá não mandou. Falha ao ler
    ou gravar o arquivo não falha o trabalho (fica `null` e vai para o log).
  - `SaveTarget`: `{"kind":"game", ...SaveGame}` ou `{"kind":"emulator", ...SaveEmulator}`.
  - `SaveBackup {target}` (fim da sessão) → `SaveJob`. Jogo: slot novo se o save mudou; emulador: sobe o que mudou.
  - `SaveSync {target}` (antes de abrir) → `SaveJob`; fim `done` (pode abrir; `slot` = o baixado ou `null`),
    `ask` ou `failed` (pode abrir, com aviso).
  - `ask {local_changed, slot}`: ficar com o local = `SaveBackup`; ficar com o do Drive = `SaveRestore` com `slot.name`.
  - `SaveRestore {game, slot}` → `SaveJob`; `done.slot` = o "antes de restaurar" feito (ou `null`).
  - `SaveStatus {job}` → `SaveJob {job, state}`; perguntar a cada 0,5 s; `state` = `busy` | `done {slot, files,
    states, path?, state_from?, steam_back?}` | `ask` | `failed {code, reason}` | `unknown` (id fora dos 32 guardados, ou o Prisma reabriu).
  - Uma thread roda os trabalhos em ordem.
  - `SaveSlots {game}` → `SaveSlots {slots}` direto (a lista no Drive e o N, ~4 s); `SaveSlot {name, taken_at (Unix),
    pc, size, before_restore, same_as_local, label, pinned}`, o mais novo primeiro.
  - `SaveSlotEdit {game, slot, label?, pinned?}` → `SaveJob` (~2,5 s); `done.slot` = o slot mudado. `label: ""`
    apaga o nome; até 60 letras (`invalid`). Fica no Drive (nome na descrição do arquivo, fixo em
    `appProperties.pinned`; o `modifiedTime` não muda), vale em todos os PCs. Fixo: não conta nos N e nunca sai.
  - `SaveDownload {game, slot, dest}` (cap `saves.download`) → `SaveJob`; `done.path` = o arquivo baixado.
    `dest`: caminho absoluto de uma pasta que existe (senão `invalid`). Nome `<jogo> - <slot sem .zip>.zip`
    (sem `<>:"/\|?*`); nome já usado ganha ` (2)`, ` (3)`..., nunca grava por cima. Só baixa: não mexe no
    save nem nos slots. Disco cheio ou sem permissão: `failed`.
  - Pedidos iguais (backup, sync, ligar) do mesmo jogo, esperando na fila, viram o mesmo trabalho; o que já está
    rodando não junta (o save pode ter mudado de novo); restaurar e editar nunca juntam.
  - `SaveConfig {target?, on?, keep?, steam_mode?, pc?}` → `SaveConfig {pc, keep_default, steam_mode_default, on, keep,
    steam_mode, steam_cloud_off, job, steam_back?}`. Sem `target`: o geral (`pc` até 40 letras, válido no Windows;
    `pc` com `target` falha com `invalid`). `keep: 0` num jogo volta ao geral; teto 1000.
    `keep` vale em todos os PCs (no Drive): a resposta já traz o valor novo e `job` é o trabalho que o grava
    (~3 s); sem login, muda só neste PC até a próxima leitura. Os PCs leem o N no backup, na restauração e no
    `SaveSlots`; o `SaveConfig` mostra o último lido (abrir a tela com `SaveSlots` antes).
  - `keep` vai num `SaveConfig` sozinho: com `on` junto, `job` é o do ligar e uma falha ao gravar o N não
    aparece.
    `steam_mode`: `together` | `launcher_only` | `general` (só num jogo: volta ao geral; na resposta, `null`).
  - `on: true` num jogo abre um trabalho (`job`): primeiro slot e, em `launcher_only`, nuvem da Steam desligada
    (falha `steam_open` com a Steam aberta). Trocar o modo, ou desligar o backup de um jogo da Steam, abre um
    trabalho que liga ou desliga a nuvem (mesma falha; o Prisma refaz sozinho no próximo trabalho com a Steam
    fechada).
  - `steam_cloud_off`: a nuvem está desligada pelo Prisma; em `together`, só até religar depois de restaurar.
  - `SaveRestore` em `together` pede a Steam fechada (`steam_open`); o Launcher pede para fechar e repete.
  - `done.steam_back = [rel]` (só `SaveRestore` em `together`; ausente = nada): arquivos do save que o slot
    não tem e a nuvem da Steam guarda. A Steam os baixa de volta, sem aviso, ao abrir o jogo com a nuvem
    ligada. Avise ("a Steam vai trazer de volta: save_r0.sav") e ofereça trocar o jogo para `launcher_only`
    antes de abrir a Steam (a nuvem segue desligada e eles não voltam). Mantendo `together`, eles voltam.
  - `SaveConfig.steam_back = [rel]` (ausente = nada): a troca religa a nuvem de um jogo com ela desligada pelo
    Prisma (volta a `together`, ou desliga o backup) e a nuvem tem arquivos que faltam na pasta do save; a
    Steam os traz de volta. Num jogo, só os nomes; na troca geral, `"<jogo>: <arquivo>"`. Mesmo aviso.
  - Sem login: `Failed {no_login}` na hora, sem trabalho.
  - `reason` é detalhe em português, para o log; o Launcher mostra o texto dele pelo `code`.
  - Códigos (`prisma_link::fail`): `no_login`, `drive`, `not_found` (sem save neste PC, ou o slot sumiu),
    `steam_open`, `invalid`, `failed`, `not_supported` (Steam não achada), `disabled` (função desligada em `funcs_off`).
  - O Launcher pega o `prisma-link` do git por rev (`launcher-core/Cargo.toml:27`): subir a rev depois.
  - Versão: o `Hello` responde `Capabilities {protocol, app_version, caps}`. O Launcher decide pelo `caps`, um
    por recurso (`saves`, `saves.download`): sem a cap, esconde o recurso e avisa "atualize o Prisma" com o
    `app_version`. Pedido que o Prisma não conhece fica sem resposta (o cliente espera até o tempo dele), então
    nunca mandar sem a cap. `protocol` (hoje 1) só sobe numa mudança que quebra; diferente do do Launcher =
    versões que não conversam: avisar e não mandar nada. Campos novos vêm com `#[serde(default)]`: um Launcher
    velho ignora e um Prisma velho não manda.
- Jogo aberto fora do Launcher: backup no fim da sessão continua se o Launcher vê o processo; a sincronização
  antes de abrir não acontece.

#### 5.5.6 Hipóteses a medir
- `drive.file` entre PCs: arquivo criado pelo Prisma no PC A aparece para o Prisma no PC B (mesmo cliente OAuth).
  Sem isso, a fase S não funciona entre PCs. Medir primeiro.
  - Ferramenta pronta (debug): `--test-saves=login2` (segundo login, guardado à parte em `Prisma/backup/gdrive-teste2`)
    e `--test-saves=cruzado` (cada login cria em `Prisma Backup Teste/Cruzado/`; o outro lista, lê o
    `appProperties` e baixa).
  - Confirmada (2026-11-28, duas rodadas, 9 s cada): o que o login 1 cria, o login 2 acha pela lista, lê o
    `digest` e baixa igual; e o contrário.
- Medido (2026-11-28, Drive real, `Prisma Backup Teste/Game Saves/`), jogo falso de 300 arquivos e 30 MB:
  - zip de 15 MB; backup (hash, zip, envio) 8,5 s; conferir sem mudança 2,4 s; sync com download e restauração
    no outro PC 6,8 s; restaurar com slot "antes" 5,6–9,3 s.
  - Emulador falso (5 saves, 3 states de 300 KB): primeira subida 17,7 s (um pedido por arquivo); sem mudança 4 s;
    descer 8 arquivos 12 s.
  - Dois PCs simulados (`--saves-pc=PC-A|PC-B`, mesmo login): traz, pergunta com progresso nos dois lados, fica
    com o local, restaura com slot "antes", N = 2 manda os slots velhos para a lixeira; pastas iguais byte a byte.

#### 5.5.7 Filhas
- S1, Opus alto: `src/backup/saves.rs` (slots, layout, comparação, restaurar, Steam Cloud) + pedidos no `prisma-link`.
- Ordem (decisão dela, 2026-11-28): a sessão "Prisma: Launcher" abre uma sessão de mockup da tela de backup de
  saves e da configuração (pedido já passado); depois de S1 pronta, esta sessão combina a ponte (`prisma-link`)
  com a sessão "Prisma: Launcher".
- S2, Sonnet alto, no Prisma Launcher: chamadas no fim da sessão e antes de abrir, tela de slots e restaurar,
  configuração por jogo e por emulador, tabela de pastas dos emuladores.
- S3, Sonnet alto: aba Saves na página Backup do Prisma; guias e CHANGELOG dos dois projetos.
  - Feita (2026-11-29): `src/pages/backup_saves.rs`; tudo por `saves::answer`; `SaveSlots` em thread própria.
  - Jogo e emulador só aparecem depois de um pedido do Launcher (S2) com a descrição dele (ligar, backup, sync).
  - Novo no motor: campo `last` por jogo e emulador (último backup confirmado deste PC) e `saves::overview()`.
  - Número de slots: a tela manda 700 ms depois do último clique (`SaveConfig`).
  - Guias e CHANGELOG do Prisma feitos; os do Launcher são da S2.
  - Motor no Drive real com jogo e emulador falsos (2026-11-29, `--saves-pc=PC-S3`): backup, lista, nome e fixo,
    restaurar, baixar e emulador passaram; `last` gravado. A tela foi conferida só com estado inventado (fotos).

#### 5.5.8 Testes
- Jogo falso com pasta de save de teste e emulador com pasta de teste; nunca saves de verdade dela até ela
  liberar. Dois PCs: simular com dois nomes de PC na mesma máquina.

#### 5.5.9 Decisões dela (2026-11-28)
- Caminhos dos saves: PCGamingWiki (o que o Launcher já lê); sem dado, ela escolhe a pasta à mão.
- O Prisma faz backup e restauração; o Launcher só pede. Prisma fechado: o Launcher o abre escondido na bandeja.
- Slot = um .zip por slot (`<slot AAAA-MM-DD HH-MM-SS - PC>.zip`), não pasta aberta. Emuladores seguem sem slots
  (arquivos soltos, 5.5.1).
- N de slots no Drive, um só para todos os PCs, o geral e o por jogo (5.5.10).

#### 5.5.10 Como S1 funciona (`src/backup/saves.rs`)
- Estado deste PC: `<dados>\backup\saves\config.json` (geral `keep`; jogos com `on`, `keep`, `steam_off`, o
  `SaveGame` e a base; emuladores).
- Base de um jogo: hash do save e hora UTC do último backup ou restauração feito daqui.
- Hash do save: SHA-256 das linhas `raiz, caminho, tamanho, SHA-256 do arquivo`; a data não entra.
- Slot no Drive: o hash vai em `appProperties.digest` (comparar sem baixar); a ordem é pelo `modifiedTime`.
- Zip à mão com `miniz_oxide` (deflate em fluxo; sem ZIP64: até 4 GB por arquivo); dentro, `prisma-slot.json`
  (caminhos portáveis, arquivos, hash) e `<caminho portável>/<arquivo>` (`<>` viram `[]`); o `tar` do Windows abre.
- Sync (`decide`): conta só slot normal de outro PC depois da base (sem base: o mais novo); igual ao local → nada;
  sem save local ou local igual à base → traz; senão pergunta.
- Restaurar uma pasta: extrai para `<pasta>.prisma-novo-<n>` (um por caminho: dois caminhos podem ter a mesma
  pasta), renomeia a antiga para `.prisma-velho`, troca e manda a antiga para a Lixeira; se a troca falha, a antiga
  volta. Arquivo solto e padrão: um por um.
- Restaurar apara o N só depois de baixar o alvo, sem contar o alvo.
- N: os "antes de restaurar" têm o mesmo N, contado à parte; `keep` 0 vale 1; os fixos ficam fora da conta.
- N no Drive (decisão dela, 2026-11-28): `Game Saves/prisma-saves.json` (`{"keep": 10, "games": {"<jogo>": 3}}`),
  um N só para todos os PCs, o geral e o por jogo.
  - Mudar: lê o arquivo, muda só o pedido (outro PC pode ter mudado outro jogo) e envia (`push_keep`).
  - Ler: antes de aparar, no backup e na restauração (`keep_now`); o lido vai para o `config.json` deste PC.
  - Sem o arquivo (antes da primeira mudança): vale o deste PC, e o primeiro envio leva o que ele tem.
  - Arquivo ilegível no Drive: erro (`failed`), e vale o último N lido; nunca volta tudo ao geral.
  - Debug: `--test-saves=keep` (lê), `keep=<n>` (jogo falso; 0 = geral), `keep-geral=<n>`.
  - Testado no Drive real (2026-11-28, PC-A, PC-B e PC-C simulados): mudar ~3 s, ler ~2 s; o N do jogo feito
    em A vale em B; o geral feito em B vale em A; 0 volta ao geral; um PC que nunca viu o jogo lê o N dele.
- Nome e fixo (pedido dela pela sessão do Launcher, 2026-11-28): testado no Drive real; com N = 1 o fixo
  ficou e o comum velho foi para a lixeira; o outro PC vê nome e fixo; a ordem não muda.
- Emuladores: arquivos soltos; o envio põe a data do arquivo no `modifiedTime`; passa de lado o arquivo novo ou
  diferente (tamanho ou data), do lado mais novo.
- `state_from` (pedido dela pela sessão do Launcher, 2026-11-28): o backup que sobe states grava `prisma-emu.json`
  `{pc, version}`; os outros leem. Testado no Drive real: A sobe com 2.0.2, B desce e vê `{PC-A, 2.0.2}`; backup
  sem state novo não troca o dono. Custa uma lista e um download a mais por trabalho de emulador (~1 s).
- `SaveDownload` (mesmo pedido): testado no Drive real, slot de 15 MB em ~3 a 6 s; o segundo vira ` (2)`; slot
  que não existe dá `not_found`; pasta relativa dá `invalid`.
- Fora de S1: caminho de registro, manifest do Ludusavi, aba Saves (S3), Launcher (S2), medida da regravação do
  Steam ao fechar.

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

# Estudo: streaming do backup por cfapi (Windows Cloud Files API)

- Para que serve: responder se a fase 3 do `docs/PLANO_BACKUP.md` (seção 5.3) é viável num exe comum.
- Estado: estudo feito em 2026-11-28 com protótipo; tudo testado foi desregistrado e apagado.
- Resultado: viável sem MSIX e sem admin. Recomendação: fazer, na fase 3, depois da fase 2 (seção 7).
- Próximo passo: nenhum agora; quando a fase 3 começar, seguir as regras da seção 6.
- Protótipo: `tools/cfapi-proto/` (cargo próprio, `[workspace]` vazio, `windows` 0.62); uso no topo de `src/main.rs`.

## 1. Ambiente do teste

- Windows 11 Pro 10.0.26300, usuário comum (nível de integridade Médio, S-1-16-8192), exe sem identidade de pacote.
- "Remoto" = pasta local; `FETCH_DATA` lê o arquivo e entrega com `CfExecute(TRANSFER_DATA)` em pedaços de 4 MiB.
- Raiz em `K:\cfapi-teste\raiz` (NVMe, NTFS), remoto em `K:\cfapi-teste\remoto`; arquivos de 15 B, 1 MiB e 1 GiB.
- Política: hidratação `Full`, população `AlwaysFull` (o provedor cria os placeholders com `CfCreatePlaceholders`).
- Estado lido sem fotos: atributos do arquivo, `Shell.Application` (`System.StorageProviderState`,
  `System.FilePlaceholderStatus`, verbos do menu) e o registro.

## 2. Respostas (medido)

### 2.1 Registrar como usuário comum, sem MSIX
- Sim. `StorageProviderSyncRootManager::Register` (WinRT) com id `PrismaProto!<SID>!teste` funciona do exe comum.
- Cria `HKLM\...\Explorer\SyncRootManager\<id>` (feito pelo sistema, sem admin) e o item do painel em
  `HKCU\...\Explorer\Desktop\NameSpace\{CLSID}` + `HKCU\Software\Classes\CLSID\{CLSID}`.
- Painel do Explorer: sim, "Prisma Proto" aparece entre os itens da Área de Trabalho do shell (com a pasta).
- Ícones de estado: sim pelas propriedades que o Explorer desenha: só nuvem `state=1 status=8`, local
  `state=2 status=14`, sempre no dispositivo `state=3 status=15`. Não conferido por foto.
- Menu de contexto ganha "Manter sempre este dispositivo" e "Liberar espaço".
- `CfRegisterSyncRoot` (Win32) também registra, mas não aparece no painel nem em `GetCurrentSyncRoots`: usar WinRT.
- Atributos do placeholder só nuvem: `0x401620` (RECALL_ON_DATA_ACCESS, OFFLINE, REPARSE, SPARSE, ARCHIVE).

### 2.2 Abrir com o provedor aberto
- Sim, hidrata no primeiro `OpenRead`; conteúdo confere (SHA-256 igual ao remoto, 1 GiB).
- Tempos (leitura inteira por `CopyTo(Stream.Null)`, remoto no cache do Windows):

| Arquivo | Leitura do remoto direto | Hidratar e ler | Só o callback | Lido de novo |
|---|---|---|---|---|
| 15 B | — | 5 ms | 2 ms | — |
| 1 MiB | 10 ms | 10 ms | 2,9 ms | 0 ms |
| 1 GiB | 431 ms | 1.339 ms | 902 ms | 207 ms |

- 1 GiB variou com a máquina ocupada (outras builds na fila): 2,5 s (pin pelo Explorer) e 10,7 s (pin com remoto
  fora do cache). Com o Drive o gargalo será a rede, não a cfapi.
- O callback recebe o exe de quem abriu (`CF_CONNECT_FLAG_REQUIRE_PROCESS_INFO`).

### 2.3 Provedor fechado
- Lista da pasta: normal (nomes, tamanhos e ícone de nuvem continuam; metadado é local).
- Arquivo já hidratado: abre normal.
- Só nuvem, provedor desconectado limpo: `0x8007016A` (`ERROR_CLOUD_FILE_PROVIDER_NOT_RUNNING`), "O provedor do
  arquivo de nuvem não está em execução.", em 39 ms (não trava).
- Só nuvem, processo morto: `0x80070194` (`ERROR_CLOUD_FILE_PROVIDER_TERMINATED`), "O provedor de arquivos de nuvem
  fechou inesperadamente.", em 17 ms.
- `cmd /c type` mostra a mesma mensagem (código de saída 0); `copy` mostra a mensagem e copia 0 arquivos.
- Duplo clique no Explorer: não testado (abriria janela na tela dela). Hipótese: diálogo com a mesma mensagem.

### 2.4 Liberar espaço e pin
- Sim, os dois, mas o provedor é quem age; os verbos do Explorer e `attrib +P/+U` só mudam atributos
  (PINNED `0x80000`, UNPINNED `0x100000`).
- Protótipo vigia os atributos da raiz e reage; ponta a ponta pelos verbos do Explorer: "Manter sempre" hidratou
  1 GiB em 2,6 s; "Liberar espaço" desidratou 1 MiB em 20 ms.
- Liberar espaço dentro do processo provedor: `CfUpdatePlaceholder(CF_UPDATE_FLAG_DEHYDRATE | MARK_IN_SYNC)` ou
  `CfDehydratePlaceholder`, 3–10 ms; 1 GiB devolveu 1.008 MB ao disco.
- Liberar espaço de outro processo: `CfDehydratePlaceholder` trava (provedor conectado, mesmo com
  `NOTIFY_DEHYDRATE` respondido; igual com `CreateFile` comum, `PROTO_PLAIN=1`, e com `CfOpenFileWithOplock`)
  ou dá `0x8007016A` (desconectado); `CfUpdatePlaceholder` dá `0x8007018B`
  ("Acesso a arquivo da nuvem negado").
- Pin de outro processo funciona: `CfSetPinState(PINNED)` + `CfHydratePlaceholder` dispara `FETCH_DATA`.

### 2.5 Desregistrar e queda
- `StorageProviderSyncRootManager::Unregister(id)`: some do painel e do registro na hora.
- Hidratados viram arquivos comuns (sem reparse, atributo `0x20`), conteúdo intacto (SHA-256 confere).
- Não hidratados são apagados pelo sistema (o dado continua só no remoto).
- Registrar o mesmo id em outra pasta move o registro; a pasta antiga perde os não hidratados igual.
- Processo morto sem desregistrar: registro, painel e ícones ficam; só nuvem dá `0x80070194` ao abrir.
- Limpeza ao iniciar: `CfConnectSyncRoot` de novo funciona na hora (nada a limpar); para desligar o streaming,
  `Unregister(id)` dos ids `Prisma!<SID>!*` achados em `GetCurrentSyncRoots`.
- `Register` de novo com o mesmo id: aceito (idempotente).
- `Register` recusado (raiz pai de outra, `0x80070005`) deixou resto: chave vazia em `SyncRootManager` e item no
  painel; `Unregister` diz "não encontrado" (`0x80070490`). Limpo à mão apagando as 3 chaves (o usuário tem
  controle total, sem admin).

### 2.6 Disco externo e OneDrive
- `J:` (WD My Passport, USB, NTFS): registra, aparece no painel, hidrata (1 MiB em 505 ms, disco acordando).
- Aninhar pelo WinRT: raiz dentro de raiz recusada (`0x80070178`); raiz pai de raiz recusada (`0x80070005`).
- Aninhar pelo Win32 (`CfRegisterSyncRoot`): aceitou dentro e pai da raiz WinRT. Mais um motivo para só WinRT.
- OneDrive: não testado de verdade; o OneDrive está desligado e `C:\Users\jael1\OneDrive` não é sync root agora.
  Hipótese: com o OneDrive ligado a recusa é a mesma do aninhamento WinRT (`0x80070178`).
- Outros sistemas de arquivos (exFAT, FAT32): não testado; a documentação diz só NTFS.

## 3. Hipóteses (não medidas)

- `FETCH_DATA` tem prazo de ~60 s por pedido; cada `CfExecute` reinicia o prazo, então baixar do Drive em pedaços
  com `TRANSFER_DATA` a cada pedaço basta.
- Arquivo grande no Drive: com hidratação `Progressive` dá para entregar só o trecho pedido (Range do HTTP).
- Antivírus e indexador abrem arquivos e podem disparar hidratação; `CF_CONNECT_FLAG_BLOCK_SELF_IMPLICIT_HYDRATION`
  e o exe no `ProcessInfo` servem para filtrar.

## 4. Descartado

- `CfRegisterSyncRoot` (Win32): sem painel nem ícones e sem checar aninhamento.
- Desidratar a partir de outro processo: trava ou é negado (2.4).
- `CF_PLACEHOLDER_CREATE_FLAG_SUPERSEDE` em pasta com arquivos: trocou arquivos locais completos por placeholders
  só nuvem. No app, nunca usar sobre arquivo que exista; o protótipo agora pula nomes que já existem.
- Crate `cloud-filter`: lido só como referência (dele veio o `CfUpdatePlaceholder` para desidratar); a `windows`
  0.62 cobre tudo com ~320 linhas.

## 5. Custo para o app (estimativa)

- Módulo novo `src/backup/stream.rs` (~450 linhas) + ligação na tela do backup e strings em `res/*.tsv`.
- Partes: registrar/desregistrar (~60), placeholders a partir do índice remoto da fase 2, com subpastas (~100),
  `FETCH_DATA` com download do Drive em pedaços (~100), vigia de atributos por `ReadDirectoryChangesW` (~80),
  limpeza ao iniciar e na desinstalação (~40), testes (~70).
- Arquivos: 1 novo, 2–3 mudados (`src/backup/`, tela, `res/*.tsv`), desinstalador.
- Dependência: só features novas da `windows` (`Foundation_Collections`, `Storage_Provider`, `Storage_Search`,
  `Win32_Storage_CloudFilters`, `Win32_System_CorrelationVector`).

## 6. Regras para a fase 3 (do medido)

- Registrar só por `StorageProviderSyncRootManager`, id `Prisma!<SID>!<conta>`, pasta "Prisma Drive" fora de
  OneDrive e de outra raiz.
- O Prisma precisa estar rodando para abrir arquivo só nuvem (bandeja); a tela avisa isso.
- Liberar espaço e pin: o próprio Prisma desidrata/hidrata ao ver os atributos mudarem.
- Ao iniciar: reconectar a raiz registrada; ids `Prisma!*` sem pasta viram `Unregister`.
- Desligar o streaming ou desinstalar: `Unregister` (hidratados ficam como arquivos comuns, só nuvem somem); avisar
  antes.
- `Register` que falhar: apagar as chaves que sobrarem (2.5).

## 7. Recomendação

- Fazer, como fase 3, depois da fase 2 (o índice remoto e o download da fase 2 são a base do `FETCH_DATA`).
- Riscos que ficam: Prisma fechado = arquivo só nuvem não abre; restos de registro após falha (limpeza conhecida);
  comportamento com OneDrive ligado não medido.

# Plano Fase 5 — Compartilhamento de Arquivos P2P

- Objetivo: transferência P2P direta de arquivos e pastas entre PCs pareados ou conectados, com ou sem compartilhamento de tela, menu no Explorer e ponte `prisma-link`.
- Estado: Gate 1 aprovado — implementação em andamento em `K:\src\Prisma-fase5` (branch `fase-5-arquivos-p2p`).
- Próximo passo: concluir implementação, testes, QA visual e revisão `analise` na sessão filha da Fase 5.
- Referência: [PLANO_ROADMAP.md](PLANO_ROADMAP.md) § Fase 5.

## 1. Verificado no código

- `src/stream/net.rs`: usa `ALPN_STREAM` (`prisma/stream/1`), `ALPN_PAIR` (`prisma/pair/1`) e `ALPN_PRESENCE` (`prisma/presenca/1`); identidade DPAPI em `dir()/identidade.bin` (`identity()`); pares em `aparelhos.tsv` (`Role::Viewer` e `Role::Host`).
- `src/stream/mod.rs`: `u8` de permissões tem bits `0..6` ocupados (`SOUND=1`, `PAD=2`, `KEYBOARD=4`, `MOUSE=8`, `SYSTEM=16`, `COPY=32`, `MIC=64`); bit `7` (`128 = 0x80`) livre e já incluso em `TOTAL = 0xFF`.
- `Cargo.toml`: `iroh = "=1.5.0"`, `tokio = "1.44"`, `blake3 = "1.8.3"` e `data-encoding = "2.2"` já existem sob feature `stream`; `--no-default-features` compila sem eles.
- `src/pages/share.rs`: `TABS` tem 6 abas (`Compartilhar`, `Host`, `Cliente`, `Rede`, `Atalhos`, `Controles`); processos filhos rodam presos a um `JobObject`.
- `src/sys/shellmenu.rs` + `src/main.rs` + `src/app.rs`: registra apenas `Directory`, `Directory\Background` e `Drive` (`Open::Search=1`, `Open::Space=2`), envia caminho via `WM_COPYDATA` para `PrismaHub`; `from_args` anexa `\` no fim.
- `crates/prisma-link`: `PROTOCOL = 1`, `MAX_FRAME = 65_536`, capacidades em `cap::*`, erros em `fail::*`, handlers em `src/link.rs`.

## 2. Identidade, Endpoint e modo standalone (Decidido)

- Módulo novo: `src/stream/files.rs` com stubs no-op sob `#[cfg(not(feature = "stream"))]` (mesmo padrão de `src/reminders/p2p.rs`).
- ALPN dedicado: `ALPN_FILES = b"prisma/arquivos/1"`.
- Chave derivada deterministicamente de `identity()`: `files_sk = SecretKey::from_bytes(&blake3::derive_key("Prisma 2026-12 arquivos P2P v1", &main_sk.to_bytes()))`.
- Benefício: zero arquivo novo em `ProgramData`, `host_service` e app derivam o mesmo `files_ep_id`, e não há colisão de `SecretKey` no `iroh` com `host_quiet`/`host_service`/`view`.
- Descoberta com `aparelhos.tsv` existente (sem re-parear): `ALPN_PRESENCE` adiciona `arquivos=<files_ep_id_hex>`; `ALPN_FILES` em `main_sk` responde `Redirect { files_id }` após validar pareamento e permissão `FILES`.
- Modo standalone: quando `host_quiet`, `host_service` e `view` não estão ativos e Arquivos está ligado, o worker segura listener leve em `main_sk` (`[ALPN_FILES, ALPN_PRESENCE]`); `pages/share.rs` chama `stream::files::release_main_ep()` antes de iniciar `host_quiet`/`view`.
- Cache local `user_dir()/arquivos-pares.tsv` (`main_id_hex \t files_id_hex`) acelera reconexão direta ao `files_ep`.
- Multi-PC em sessão de tela (Host + N clientes): Host emite `SessionTicket` efêmero assinado por `main_sk` e envia `Roster` (`name`, `main_id`, `files_id`, `role`); Clientes conectam direto P2P entre si usando o ticket, sem tráfego pelo Host.

## 3. Protocolo `ALPN_FILES` (Decidido)

| Fluxo | Quadros / Formato | Limite / Regra |
|---|---|---|
| Controle (1 bi-stream) | `Hello { proto: 1, main_id, name, nonce, sig, ticket }` | JSON com prefixo `u32 LE`, teto `256 KiB` |
| Catálogo (push) | `Catalog { rev, items: Vec<SharedItem> }` | `id`, `name`, `is_dir`, `bytes`, `file_count`; nunca envia caminho real |
| Sessão (Host -> Clientes) | `Roster { session_id, peers }` | Atualizado ao entrar/sair participante |
| Pasta (sob demanda) | `ListDir { share_id }` -> `DirManifest { share_id, total_bytes, files }` | Máx. `32` níveis, `10.000` arquivos; ignora `FILE_ATTRIBUTE_REPARSE_POINT` |
| Dados (1 bi-stream/arquivo) | `GetFile { share_id, rel_path, offset, prefix_hash }` -> `FileHead` ou `FileErr` | Até `4` fluxos simultâneos; cancela via `RESET_STREAM` |
| Corpo e integridade | Streaming em buffer fixo de `256 KiB` -> `FileTail { blake3: [u8; 32] }` | RAM <= `1 MiB` nos 4 fluxos; `FileTail` valida `0..size` |

- Retomada e atomicidade: destino grava em `<nome>.prisma.part` + `<nome>.prisma.part.meta` (`share_id`, `rel_path`, `size`, `modified_unix`, `written`).
- Se `.part` e `.meta` casam `size`/`modified_unix`, cliente pede `offset` + `prefix_hash = blake3(0..offset)`; remetente valida antes de retomar e reinicia de `0` se mudou na origem.
- Renomeia para destino final apenas após validar BLAKE3 completo; se existir arquivo diferente, cria sufixo ` (2)`, ` (3)`; se o hash falhar, apaga `.part` e `.meta`.

## 4. Permissões e segurança (Decidido)

- Novo bit em `src/stream/mod.rs`: `pub const FILES: u8 = 128;` (incluso em `TOTAL = 0xFF`), entrada `("arquivos", "compartilhar arquivos", FILES)` em `PERM_NAMES`, checkbox `"Arquivos"` em `PERMS` (`src/pages/share.rs`).
- Presets `ver`, `jogar` e `teclado-mouse` mantêm comportamento padrão sem `FILES`; na aba `Arquivos`, viewers sem bit exibem atalho `Permitir arquivos`.
- PCs `Role::Host` em `aparelhos.tsv` são aceitos em modo standalone.
- `safe_rel_path(rel)` rejeita `..`, `/` ou `\` inicial, prefixo de drive (`C:`), UNC, controle/NUL, nomes reservados Windows (`CON`, `PRN`, `AUX`, `NUL`, `COM1..9`, `LPT1..9`) e segmento terminando em `.` ou espaço.
- Remetente verifica `canonicalize()` dentro da raiz compartilhada e bloqueia symlinks/junctions; receptor reaplica `safe_rel_path` antes de criar subpastas.

## 5. Interface — Aba `Arquivos` (Decidido)

- `TABS` em `src/pages/share.rs` cresce para 7 abas: adiciona `"Arquivos"` (com contador quando há PCs ou transferências ativas).
- Ativa automaticamente em sessão de tela conectada (`host`/`view`) ou manualmente pelo botão `Ligar arquivos` (modo standalone).
- Barra superior: estado (`Desligado` / `Online · N PC(s)` / `Sessão de tela`), botão `Ligar`/`Desligar`, pasta de destino (`Escolher...`), `Adicionar arquivo` e `Adicionar pasta`.
- Coluna esquerda (`Computadores`): `Este PC (<nome>)`, PCs online/conectados (nome, papel, rota `direto`/`VPN`/`relé`, contagem de itens) e PCs pareados offline em tom suave.
- Coluna direita: lista rolável de itens compartilhados (`Remover` nos locais, `Baixar` nos remotos) + painel inferior de transferências (`%`, MB/s, `Cancelar`, `Abrir pasta`).
- Suporte visual de teste em debug: `--test-tab=6 --test-files`.

## 6. Menu do Explorer (`src/sys/shellmenu.rs`) (Decidido)

- Adiciona `Open::ShareFile = 3`, flag `--share-file=`, verbo `PrismaShareFile`, rótulo `"Compartilhar no Prisma"` (PT/EN/ES em `res/*.tsv`).
- Registra chaves em `HKCU\Software\Classes\*\shell\PrismaShareFile` (arquivos) e `HKCU\Software\Classes\Directory\shell\PrismaShareFile` (pastas) com `"%1"`; fora de `Directory\Background` e `Drive`; omitido sem feature `stream`.
- `from_args` não anexa `\` em `Open::ShareFile`; rejeita vazio, caracteres de controle, raiz de disco (`C:\`) ou caminho inexistente.
- `src/app.rs` (`open_folder` / `WM_COPYDATA`): adiciona o caminho sem duplicar (suporta multi-seleção do Explorer), liga Arquivos se desligado, abre `Page::Share` na aba `Arquivos` e mostra toast.

## 7. Ponte Prisma Launcher (`crates/prisma-link` + `src/link.rs`) (Decidido)

- Mantém `PROTOCOL = 1` e `MAX_FRAME = 65_536`; nova capacidade `cap::FILES = "files"` (anunciada se `cfg!(feature = "stream")`, senão `fail::NOT_SUPPORTED`).
- Novos `Request`: `FilesStatus`, `FilesSetActive { on }`, `FilesAdd { paths }`, `FilesRemove { id }`, `FilesDownload { peer_id, share_id, dest }`, `FilesCancel { transfer_id }`.
- Novos `Reply`: `FilesStatus { active, peers: Vec<FilePeer>, transfers: Vec<FileTransfer> }`, `FileTransferStarted { transfer_id }`, `FilesChanged` (evento para `Watch`).
- Structs novas: `FilePeer`, `FileItem`, `FileTransfer` (catálogo limitado se preciso para caber com folga em `MAX_FRAME`).

## 8. Ordem de implementação e verificação (Após aprovação)

1. `crates/prisma-link`: `cap::FILES`, structs/requests/replies, testes serde e `MAX_FRAME`.
2. `src/stream/mod.rs` + `src/stream/files.rs`: bit `FILES`, protocolo `ALPN_FILES`, streaming `256 KiB`, retomada `.part`, BLAKE3, pastas, `safe_rel_path`, stubs `--no-default-features` e testes P2P em loopback (arquivo, pasta, retomada, hash inválido, traversal).
3. `src/stream/net.rs`: `arquivos=` em `ALPN_PRESENCE` e `Redirect` em `ALPN_FILES`.
4. `src/sys/shellmenu.rs` + `src/app.rs` + `src/link.rs`: `Open::ShareFile`, registros `*` e `Directory`, `WM_COPYDATA` e handlers `prisma-link`.
5. `src/pages/share.rs` + `res/en.tsv` + `res/es.tsv`: aba `Arquivos`, checkbox `Arquivos`, `--test-files`.
6. Verificação final na fila de build: `cargo test -p prisma-link`, `cargo test`, `cargo check --no-default-features`, QA visual em janela escondida (vazia, cheia, texto longo, PT/EN/ES, pequena/grande) e revisão `analise`.

## 9. Confirmado (Gate 1) e fora de escopo

- Confirmado — Lista de arquivos compartilhados ao fechar o Prisma: limpa automaticamente ao fechar o Prisma (salva apenas a pasta de destino).
- Confirmado — Pasta padrão de downloads: `Downloads\Prisma` (alterável na aba).
- Confirmado — Menu do Explorer (`Compartilhar no Prisma`): controlado pelo mesmo toggle "Menu do Explorer" em Configurações.
- Fora de escopo nesta fase: interface no Prisma Launcher, sincronização contínua de pastas e transferência com PCs não pareados sem sessão ativa.

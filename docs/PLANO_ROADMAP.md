# Plano: Roadmap de Melhorias e Novas Funções (Prisma 2.4+)

Serve para: guiar as 6 fases de melhorias e novas funções do Prisma.
Estado (2026-12-01): Fase 0 (aed6b64, ea09b52), Fase 1 (68f0831, ff15bb3, prismashare.github.io/c/ publicado) concluídas na master; Fase 2 concluída na branch `fase-2-gpu-downsampling` (estudo, `NVENC multiPass=DISABLED` e `Downscale` `Lanczos2`).
Próximo passo: revisão/merge da Fase 2 pela Mestre e Fase 3 (Backup: DriveFS, Teste de upload e Limite de taxa).

---

## Decisões (decisão dela, 2026-12-01)

- A1 (Link de compartilhamento 404): manter `https://prismashare.github.io/c/#` e publicar o redirecionador lá.
- A2 (Backup do app Google Drive `Computadores -> Meu computador`): ler os bancos SQLite locais do Google DriveFS (`%LocalAppData%\Google\DriveFS`), sem mudar OAuth (`drive.file`) nem exigir auditoria CASA.
- A3 (Controle virtual): oferecer opção "Sempre conectado" vs "Só quando houver jogo" tanto no Compartilhamento de tela quanto na Ponte Xbox local (`xbridge`), e bloquear o modo Desktop do host para controles convidados quando Mouse e Teclado estiverem desligados.
- A4 (Sincronização de Lembretes): os dois caminhos — Google Drive (assíncrono, mesmo padrão de `prisma-saves.json`) + P2P via `iroh` (tempo real entre PCs pareados).
- Melhorias sugeridas aprovadas: `games.rs` multi-IA (`safeupd::chosen`/`ask`), exclusão em thread no Espaço em disco, EQ reaplicado ao trocar saída de som com jogo aberto, Shift+Del elevado sem limite de linha de comando, endurecimento de `unwrap()` críticos, modularização gradual de `src/app.rs` e limpeza do `.gitignore`.

---

## 0. Fase 0 — Base, Print Screen e Desligamento Real

- Higiene do `.gitignore`: ignorar `/rustrustup`, `crates/*/Cargo.lock`, `shader-hook/Cargo.lock`, `tools/*/Cargo.lock` (manter `hook/Cargo.lock`, usado por `build.rs --locked`).
- Print Screen (`VK_SNAPSHOT` / `0x2C`): capturar `HK_SHOT*` com `VK_SNAPSHOT` via `WH_KEYBOARD_LL` em `src/app.rs` (engolindo `KEYDOWN` e `KEYUP`, pois o Snipping Tool do Windows 11 abre no `KEYUP`) e oferecer botão na aba Captura quando `PrintScreenKeyForSnippingEnabled == 1`.
- Desligamento real (`funcs_off`): fechar furos de `Controllers` (parar `keymap` via `remap::set_enabled(false)`, parar macros/OSK, filtrar `pad_events` e `pad_action`), `Hdr` (`start`, `hdr_watch`, `meter.rs`, `pad_action(14)`, `hdr_menu`), `Backup` (`backup_saves::tick` e IPC do Launcher), `Energy` (`meter.rs`, `detector.tick`, reverter plano ativo, `pad_action(29..=31)`), `Fullscreen` (`restore_all` ao desligar), `Volume` (`apply_profile`, `pad_action(SOUND+)`), `Optimize` (`usage.note`/`save`, `detector.tick`), `Shaders` (`fs_upscale`).

## 1. Fase 1 — Compartilhamento de tela: correções imediatas

- Link 404: preparar pacote/instruções e fluxo de publicação para `prismashare.github.io/c/#` a partir de `docs/c/index.html`.
- Controle virtual + bloqueio do Desktop:
  - Registrar slots virtuais abertos por `stream/host.rs` para `sys/pads.rs`/`remap.rs` ignorarem controles de convidados quando Mouse e Teclado estiverem desligados.
  - Adicionar alternância "Sempre conectado" vs "Só com jogo detectado" no Compartilhar e em `sys/xbridge.rs`.
- Vazamento de microfone do host: auditar `opts.sound_in` e herança em `stream/opts.rs` / `stream/host.rs`, garantir que "Nenhuma" não capture `eCapture`, checar risco de loopback indireto e exibir indicador quando entrada do host estiver ativa.

## 2. Fase 2 — Compartilhamento de tela: GPU (3D vs Encode) e Downsampling (CONCLUÍDA em `fase-2-gpu-downsampling`)

- Estudo e ficha concluídos em `docs/estudos/01-gpu-compartilhar.md` e `docs/fichas/gpu-compartilhar.md` (medições por passe e engine `3D`, `Copy`, `VideoEncode`).
- GPU 3D vs Encode: fixado `rc.multiPass = NV_ENC_MULTI_PASS::DISABLED` em `src/capture/nvenc.rs` (eliminando pré-análise em 1/4 da resolução no motor `3D`; `HOST 3D` caiu `13,1% → 0,2%` em `AV1 4K→1080p`, `19,6% → 0,4%` em `4K→4K` e `14,2% → 0,2%` em `H.264`).
- Downsampling (`Host > Cliente`): implementado `Downscale` (`Lanczos2` separável em `src/capture/hdr.rs` para `BGRA8` e `R10G10B10A2`), ligado em `src/stream/host.rs` para `NVENC`/`MF`/`AMF` e `PyroWave` (`+15,8` a `+26,4 dB` sintético; `+4,18 dB` no PyroWave; custo `<0,13 ms` GPU), com 3 testes em `hdr.rs` e `nvenc.rs`.

## 3. Fase 3 — Backup (DriveFS, Teste de upload e Limite de taxa)

- Teste de velocidade de upload: streaming de zeros em RAM via `Http::send` (sem disco e sem poluir pastas do usuário) testando `(threads, chunk_mb)` com recomendação aplicável na UI.
- Limite de taxa de upload (MB/s): token-bucket atômico compartilhado em `src/backup/http.rs` respeitando timeout de 300 s do WinHTTP.
- Monitor do app Google Drive (`Computadores -> Meu computador`): leitor somente-leitura dos SQLite locais em `%LocalAppData%\Google\DriveFS` cruzado com disco local para mostrar progresso e paridade granular por pasta.
- Melhoria incluída: contador de itens ignorados em `src/backup/scan.rs`.

## 4. Fase 4 — Nova função: Lembretes (Mockup obrigatório antes de codar)

- Gate 1: criar `docs/mockup-lembretes.html` (padrão Grafite) com tela da aba (ordenação por tipo/título/importância/data, recorrência, gatilhos, histórico 10–200, Telegram, sincronização) e estilos de notificação por tipo/importância; aguardar aprovação da usuária.
- Motor e UI: agendamento, persistência, histórico configurável (10–200), som via WASAPI (`pad_sound.rs`), notificações flutuantes com opção de prioridade máxima (acima de borderless e opção explícita para tentar interromper/sobrepor FSE).
- Gatilhos: abrir URL (`http/https`) ou programa local ao disparar (automático ou por botão).
- Telegram: envio via bot (`api.telegram.org`, WinHTTP), token no Credential Manager e teste na UI.
- Sincronização entre Prismas: Google Drive (`reminders.json`, padrão `saves.rs`) + P2P via `iroh` entre PCs pareados.
- Registrar na barra lateral, Menu Radial, Atalhos, `res/*.tsv` e `docs/MAPA.md`.

## 5. Fase 5 — Compartilhamento de arquivos P2P (Pesquisa e plano antes de codar)

- Gate 1: pesquisar e gravar `docs/PLANO_ARQUIVOS_P2P.md` (protocolo `ALPN_FILES` sobre streams QUIC bidirecionais do `iroh`, streaming com buffer fixo, retomada, hash, pastas, permissões); aguardar aprovação da usuária.
- UI e modo autônomo: aba Arquivos no Compartilhar (cada PC identificado + lista de arquivos/pastas + Baixar P2P), funcionando com ou sem compartilhamento de tela ligado.
- Menu do Explorer: entrada em `src/sys/shellmenu.rs` para enviar arquivos/pastas ao compartilhamento (`--share-file=`).
- Ponte Launcher: contratos `Request`/`Reply` e `cap::FILES` em `crates/prisma-link`.

## 6. Fase 6 — Exportar/Importar por função e Qualidade

- Exportar/Importar por função (`.prisma-cfg.zip`): seleção granular na saída e na entrada, aviso quando função importada estiver em `funcs_off`, adaptação automática de caminhos de programas via Registro (`Uninstall` + `App Paths`), lojas (`sys/stores.rs`) e Menu Iniciar (`sys/catalog.rs`), omitindo chaves/tokens por padrão.
- Melhorias finais: `games.rs` usar qualquer IA configurada (`safeupd::chosen`/`ask`), exclusão em thread em `pages/analyze.rs`, EQ reaplicar perfil ao trocar saída de som com jogo aberto, Shift+Del elevado via arquivo/`stdin`, endurecimento de `unwrap()` críticos e modularização complementar de `src/app.rs`.

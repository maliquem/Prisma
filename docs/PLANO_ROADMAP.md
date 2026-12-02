# Plano: Roadmap de Melhorias e Novas Funções (Prisma 2.4+)

Serve para: guiar as 6 fases de melhorias e novas funções do Prisma.
Estado (2026-12-01): Fases 0 a 5 concluídas na `master` (base até `3a4b2fb`); Fase 6 implementada na branch `fase-6-export-qualidade` (revisão `analise` e merge na `master` pendentes).
Próximo passo: executar a `analise` da branch `fase-6-export-qualidade`, corrigir achados confirmados e enviar o relatório final para merge.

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

## 3. Fase 3 — Backup (DriveFS, Teste de upload e Limite de taxa) (CONCLUÍDA em `master`: `93bb7b6`, `de59bc4`)

- Status: concluída na `master`.
- Teste de velocidade de upload (`src/backup/speedtest.rs`): `ZeroStream` em RAM via `Http::send_cancel` sem limite de taxa nem disco, adaptando `(threads, chunk_mb)` à velocidade medida, recomendando a combinação com menor RAM dentro de 5% do pico e limpando sessões/arquivos temporários; UI em `src/pages/backup.rs` (`--test-page=backup-speedtest`, `backup-speedtest-running`) com aplicação em 1 clique.
- Limite de taxa de upload (`src/backup/http.rs`, `src/backup/gdrive.rs`): `RateLimiter` GCRA atômico compartilhado (`0` = ilimitado, persistido em `folders.tsv` `opts`), fatias `16..=256 KiB` e `effective_chunk_for` limitando o bloco para respeitar o timeout de 300 s do WinHTTP; editável na aba Conta (`0..=500 MB/s`) e exibido em `progress()`.
- Monitor do app Google Drive (`src/backup/drivefs.rs`, `src/pages/backup_drivefs.rs`): leitor somente-leitura via `winsqlite3.dll` em snapshot temporário de `%LocalAppData%\Google\DriveFS` (`is_my_drive = 0`), cruzado com `scan::scan_ex` para progresso na nuvem e paridade granular por pasta/arquivo na aba "App do Drive" (`--test-page=backup-drivefs`, `backup-drivefs-files`, `backup-drivefs-empty`).
- Contador de itens ignorados (`src/backup/scan.rs`): `Skipped { links, online, excluded, inaccessible }` exposto no snapshot e no resumo/dica de `src/pages/backup.rs`.

## 4. Fase 4 — Nova função: Lembretes (CONCLUÍDA em `master`: `1143441`, `515042f`, `f879248`, `3d180ba`)

- Gate 1 (aprovado): `docs/mockup-lembretes.html` (4 abas e 4 estilos de notificação).
- Motor, ordenação e histórico (`src/reminders/mod.rs`): Lembretes com tipo personalizado, importância (`Baixa`..`Máxima`), recorrência (`Único`, `Diário`, `Semanal`, `Mensal`, a cada N min/h), soneca, ativação/pausa, busca, filtro por tipo, ordenação por data/importância/tipo/título e histórico configurável de 10 a 200 disparos (`lembretes.json` + merge LWW com tombstones e `last_ack_slot`).
- Notificações e som WASAPI (`src/reminders/notify.rs`, `src/reminders/sound.rs`): 4 estilos visuais por importância e por tipo, 5 posições empilhadas, *Sempre no topo* (borderless), opção explícita de *Prioridade máxima (FSE)* (`SHQueryUserNotificationState` + alternância segura opcional) e 4 tons WASAPI com volume e teste ao vivo.
- Gatilhos seguros (`src/reminders/mod.rs`): validação estrita de URLs (`http`/`https`) e executáveis locais (`.exe`/`.com`/`.bat`/`.cmd`) com modo botão ou disparo automático.
- Telegram (`src/reminders/telegram.rs`): envio assíncrono via WinHTTP para `api.telegram.org`, token salvo exclusivamente no Gerenciador de Credenciais do Windows (`Prisma/lembretes/telegram`), regra por importância/lembrete e botão *Testar envio*.
- Sincronização A4 (`src/reminders/sync_drive.rs`, `src/reminders/p2p.rs`): Google Drive (`Prisma Lembretes/reminders.json`, mesmo OAuth do Backup) + P2P em tempo real via `iroh` (`#[cfg(feature = "stream")]`, compilação limpa sob `--no-default-features`).
- UI e integração (`src/pages/reminders.rs`, `src/pages/mod.rs`, `src/sys/remap.rs`, `src/app.rs`, `res/*.tsv`, `docs/MAPA.md`): página Lembretes na barra lateral, `funcs_off` com desligamento real, Menu Radial/Atalhos (`ACTIONS[61]`), traduções PT/EN/ES/RU/ZH e previews `--test-page=reminders*`.

## 5. Fase 5 — Compartilhamento de arquivos P2P (CONCLUÍDA em `master`: `580fd8d`, `13e8022`, `3a4b2fb`)

- Status: concluída na `master` (`docs/PLANO_ARQUIVOS_P2P.md`, `src/stream/files.rs`, aba Arquivos em `src/pages/share.rs`, menu em `src/sys/shellmenu.rs` e contratos P2P em `crates/prisma-link`).

## 6. Fase 6 — Exportar/Importar por função e Qualidade (IMPLEMENTADA em `fase-6-export-qualidade`)

- Exportar/Importar granular por função (`.prisma-cfg.zip`): `src/cfg_bundle.rs` (`miniz_oxide` + `serde_json`, allowlist para 15 funções omitindo chaves/tokens/identidade/aparelhos, validação anti path traversal e zip-bomb, detecção e opção para religar `funcs_off`, adaptação de `.exe` via Registro/lojas/Menu Iniciar) e 3ª aba `Exportar` em `src/pages/adjust.rs` (`--test-page=adjust-export`, `adjust-export-preview`, traduções PT/EN/ES).
- Multi-IA em Jogos: `src/games.rs` e `src/pages/games.rs` usam `safeupd::keys_of`/`ask` com fallback automático entre Gemini, DeepSeek, Claude e ChatGPT.
- Exclusão em thread no Espaço em disco: `src/pages/analyze.rs` move exclusão (Lixeira e permanente) para worker thread (`DeleteShared`, `WM_ANALYZE_DONE`) sem travar a UI.
- EQ reaplicado ao trocar saída de som com jogo aberto: watcher `DefaultOutputClient` (`src/sys/audio.rs`) + `GameEq` (`src/sys/eq.rs`) e `WM_EQ_DEVICE` (`src/app.rs`).
- Shift+Del elevado sem limite de linha de comando: `--erase-admin-file=<arquivo>` em `src/sys/erase.rs` e `src/erase.rs`, com validação de caminho/reparse point e exclusão após leitura.
- Endurecimento e modularização: remoção de `unwrap()`/`expect()` críticos em runtime em `src/app.rs` e módulos tocados, e extração de `src/app_dialogs.rs`.

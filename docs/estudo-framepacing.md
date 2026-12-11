# Estudo e Plano: Framepacing no Prisma (Driver, Windows e Engines)

Serve para: especificar a evolução do Prisma além do limitador Front-Edge atual — cobrindo telemetria real (`MsBetweenDisplayChange`, `PresentMode`, `GPUBusy`), Radar determinístico de engasgos, higiene de Driver/Windows 11, Limitador 2.0 multi-modo e otimização segura por engine (Unreal 4/5 e Unity).
Estado (2026-12-11): decisões da usuária registradas; branch `feat/framepacing` (sobre `feat/diagnostico-sistema`); **Fase 1** (`4f71624`), **Fase 2** (`4768e8b`), **Fase 3** (`463b4e4`) e **Fase 4** concluídas (0 warnings, testes unitários + revisão Watcher + auditoria visual).
Próximo passo: testes práticos em jogo real e revisão `/analise` antes do merge na `master`; suporte multi-GPU (AMD ADLX / Intel IGCL) após validação NVIDIA.
Estudo detalhado de referência (humano): artefato `estudo_framepacing_prisma.md` da sessão `c3c3d6fe-92ab-4cf6-aefd-3612329100db`.

---

## 1. Decisões da usuária (2026-12-11)

- Começar pela **Fase 1** (telemetria real + Radar de Stutter + detector de engine, 100% sem injeção e anti-cheat safe) (decisão dela, 2026-12-11).
- Intervenções por engine na **Fase 4** (`DXVK-GPLAsync` gerenciado offline + editores reversíveis de `boot.config` Unity e `Engine.ini` cirúrgico UE4/5) entram como **opção explícita** do usuário, nunca padrão silencioso (decisão dela, 2026-12-11).
- Driver multi-GPU: priorizar **NVIDIA primeiro** (hardware disponível para teste); AMD ADLX e Intel IGCL ficam depois (decisão dela, 2026-12-11).
- Manter esta especificação em `docs/estudo-framepacing.md` no branch novo para rastrear as 4 fases (decisão dela, 2026-12-11).

---

## 2. Estado atual e lacunas medidas no código (2026-12-11)

- `hook/src/lib.rs`: limitador Front-Edge pré-`Present`/`Present1` apenas em DXGI (`DX10/11/12`); `CreateWaitableTimerExW(HIGH_RES)` (`restante - 1 ms`) + `spin_loop()`; truncamento inteiro `freq * 1000 / milli`; sem `Back-Edge`/`Async`, sem `MWAITX`/`TPAUSE`, sem `D3D11::Flush()`, sem `NvAPI_D3D_Sleep`/Reflex, sem `IGNORE_TIMER_RESOLUTION`, sem MMCSS `"Games"`, sem pacing em `hdrvk.rs`/`hdr9.rs`/`hdrgl.rs`, sem upgrade de Swapchain (`FLIP_DISCARD`/`Waitable Object`).
- `src/sys/frames.rs`: lê ETW `DXGI` (`42`, `55`), `D3D9` (`1`), `DXGKRNL` (`184`, `168`, `252`) e `PCL`; mede apenas `MsBetweenPresents` (mascara cadência real sob FG/DWM); `direct: bool` sem `PresentMode` exato; sem `MsBetweenDisplayChange`, sem `CPUBusy`/`GPUBusy`, sem `Stutter %` nem contagem de quedas de iFlip.
- `src/meter.rs`: automático estático pós-5 min em degraus `[240..45]`; fallback de driver apenas NVIDIA DRS (`0x10835002`); ainda injeta limitador no `Present` mesmo com `DLSS FG`/`Streamline` detectados.
- `src/sys/gamelog.rs`: já grava `segundos.csv`, `quadros.csv`, `threads.csv` (com `GetThreadDescription`) e NVML (`mem_util`, `pcie_tx`, `pcie_rx`, `reasons`, VRAM) — falta classificar a causa raiz de cada spike.
- `src/games.rs`: detecta API (PE imports/strings/arquivos) e anti-cheat, mas não detecta engine (UE4, UE5, Unity, RE Engine, etc.).

---

## 3. Fase 1 — Olhos Reais, Radar de Stutter e Detector de Engine (Zero Injeção)

Meta: 100% sem injeção, 100% anti-cheat safe, zero alterações em arquivos de jogo.

### 3.1 Detector automático de Engine (`src/games.rs`, `src/pages/games.rs`, `src/meter.rs`)
- Novo enum/struct `EngineInfo` (em `src/games.rs::detect_engine(path: &Path) -> Option<EngineInfo>`), cacheado junto a `Info`:
  - **Unreal Engine 5**: `Binaries\Win64\*-Win64-Shipping.exe` ou `Engine\Binaries\` + (`.utoc`/`.ucas` IoStore ou `D3D12Core.dll` ou versão PE `5.*`).
  - **Unreal Engine 4**: estrutura UE (`Binaries\Win64\*-Win64-Shipping.exe` / `Content\Paks\*.pak`) sem marcadores UE5 (ou versão PE `4.*`).
  - **Unity**: `UnityPlayer.dll` na pasta do exe + `*_Data\boot.config`; distingue **IL2CPP** (`GameAssembly.dll`) vs **Mono** (`*_Data\Managed\Assembly-CSharp.dll`); lê versão exata de `UnityPlayer.dll` via `fileinfo::version`.
  - **Outras**: RE Engine (`re_chunk_000.pak`), Source 2 (`engine2.dll`/`tier0.dll`), Creation Engine (`*.esm`/`*.ba2`), Frostbite (`Engine.BuildInfo.dll`), Godot (`*.pck` junto ao exe ou recurso PE).
- Exibir na aba **Jogos** (`pages/games.rs`: etiqueta na lista + linha no cartão do jogo) e gravar no cabeçalho do `resumo.txt` (`gamelog.rs`) e `Session` do Medidor.

### 3.2 Telemetria PresentMon-Grade em `src/sys/frames.rs`
- `PresentMode` exato a partir de `DxgKrnl` + `DXGI`:
  - `Unknown`, `HardwareLegacyFlip`, `HardwareIndependentFlip`, `HardwareComposedIndependentFlip`, `ComposedFlip`, `ComposedCopy`.
  - Contar quedas de flip direto → composto (`iflip_drops: u32`) durante a sessão para detectar conflito de overlay/DWM/MPO.
- **Display-Side Timing (`MsBetweenDisplayChange`)**: rastrear timestamps reais de flip/scanout (`MMIOFlip` / `FlipMultiPlaneOverlay` / `VSyncDPC` em `DxgKrnl`) em separado de `MsBetweenPresents`:
  - Expor `display_ms: Option<f32>`, `display_fps: Option<f32>`, `display_dev: Option<f32>` em `Stats` (e registrar `display_ms` / `present_mode` em `segundos.csv`).
- **Métricas de cadência**:
  - `stutter_pct: f32`: percentual do tempo total gasto em quadros com engasgo (`ms > max(mediana * 2.0, mediana + 12.0)`).
  - `dev: f32` mantido (desvio RMS contra média móvel de 9 quadros).
  - `gpu_busy_ms: Option<f32>` quando disponível via `DxgKrnl` (ou reservado caso payload do kernel varie entre builds WDDM — nunca assumir offset não verificado!).
- Exibir no Medidor completo (`meter.rs`): `PresentMode` real (em vez de só "Flip direto / Composto pelo Windows"), `Stutter %`, alerta quando `iflip_drops > 0` e `display_ms` quando divergir de `ms` (ex.: sob FG).

### 3.3 Radar Determinístico de Engasgos (`src/sys/stutter.rs`, `src/sys/gamelog.rs`, `src/meter.rs`)
- Motor puro (zero IA, 100% testável com fixtures unitárias) que correlaciona cada spike (`ms > max(mediana * 2.0, mediana + 12.0)`) com o contexto do segundo/janela:
  1. `ShaderPso`: spike isolado + salto em thread `RHIThread`/`ShaderCompilingThread`/`PSO` (ou queda abrupta de GPU durante CPU alta) na 1ª ocorrência.
  2. `StreamingTraversal`: spike + pico de disco (`game_disk_mb_s >= 15 MB/s`) ou salto em `AsyncLoadingThread`/`FAsyncLoadingThread`/`GameThread` (UE).
  3. `UnityGc`: >= 3 spikes periódicos (CV dos intervalos <= 0,30) + `Main Thread` alta + GPU e disco baixos em jogo Unity.
  4. `VramSpill`: `vram_used >= 92%` de `vram_total` + (`pcie_rx + pcie_tx >= 500 MB/s` ou queda forte de FPS).
  5. `DwmFallback`: `PresentMode` caiu de `IndependentFlip`/`HardwareComposed` para `Composed` no segundo do spike.
  6. `GpuQueueSat`: `gpu_util >= 97%` contínuo sem limite ativo e sem Reflex.
  7. `ClockOscillation`: `gpu_mhz` caiu >= 20% abaixo do máximo típico com motivo `Idle` enquanto limite está ativo.
  8. `ThermalPowerThrottle`: motivos NVML térmicos (`HW Thermal`/`SW Thermal`) ou power limit no segundo do spike.
  9. `CpuSingleThread`: uma thread do jogo >= 90% de núcleo com GPU < 85%.
- Saídas:
  - Seção **"Radar de engasgos"** no `resumo.txt` (`gamelog.rs`) com contagem por causa raiz, confiança e ação sugerida no Prisma.
  - Resumo ao vivo compacto no Medidor completo quando houver engasgos recentes ou queda de iFlip.

---

## 4. Fase 2 — Higiene de Driver (NVIDIA 1º) & Windows 11 (Zero Injeção)

- Gerenciador de saúde de **Shader Caches** (`NVIDIA\DXCache`, `GLCache`, `NV_Cache`, `D3DSCache`, `Steam\steamapps\shadercache`): tamanho, idade, aviso pós-troca de driver, limpeza segura seletiva e alerta se NVIDIA Cache (`0x00AC8497`) estiver < 10 GB.
- Expor **`vrrFrameSplitBehavior`** (fix NVIDIA de LFC prematuro / OLED flicker em ~60 FPS) na tela Driver NVIDIA com backup e reversão.
- **`SetProcessDefaultCpuSets`** por jogo somente em CPUs híbridas Intel (P/E-cores) ou AMD Dual-CCD X3D (sem afinidade rígida).
- Regras novas em `src/sys/diag/`: `Windows Dynamic Lighting` (25H2), `useplatformclock` (HPET forçado — alertar para desfazer), PCIe ASPM no plano `Prisma Jogo`, MPO (`OverlayTestMode=5` + `OverlayMinFPS=0` para 24H2/25H2, somente sob sintoma e reversível), detecção de mouse 4K/8KHz sob pico de DPC.
- Multi-GPU (AMD ADLX + Intel IGCL): agendado para depois da validação NVIDIA.

---

## 5. Fase 3 — Limitador 2.0 & Swapchain Engine (`hook` + `meter.rs`)

- Refatorar `hook/src/lib.rs`: grade fracionária exata ancorada em `DwmGetCompositionTimingInfo.qpcVBlank`, `MWAITX` (Zen) / `TPAUSE` (Intel), `ID3D11DeviceContext::Flush()` pré-sleep, `PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION`, margem adaptativa via `NtQueryTimerResolution`, MMCSS `"Games"`.
- Modos de cadência: `Driver`, `Async` (pós-`Present`, novo padrão VRR offline), `Front-Edge` (pré-`Present`), `Reflex / Pré-Input` (intercepta `NvAPI_D3D_Sleep` nativo ou injeta `NvAPI_D3D_SetSleepMode` + marcadores em DX11/12 offline), `Latent Sync` (`D3DKMTGetScanLine` + `ALLOW_TEARING`), `Dinâmico Adaptativo` (GPU headroom / anti-OLED flicker com histerese).
- Estender `pace()` para **Vulkan** (`hdrvk.rs`, explorando `VK_EXT_present_timing`), **DX9** (`hdr9.rs`) e **OpenGL** (`hdrgl.rs`).
- Guarda automática contra **Frame Generation**: detectar `sl.dlss_g.dll`/`nvngx_dlssg.dll`/Smooth Motion e delegar para Reflex/Driver em vez de limitar abaixo do interposer.
- **Upgrade de Swapchain** em `inject::launch` (offline): `DXGI_SWAP_EFFECT_FLIP_DISCARD` + `ALLOW_TEARING` + `FRAME_LATENCY_WAITABLE_OBJECT` + `SetMaximumFrameLatency(1..2)` (somente se o jogo não ativou nativamente).

---

## 6. Fase 4 — Engine Advisor & Optimizer (Opcional por Jogo: UE4/5 & Unity)

- **Unreal Engine 4 & 5** (opcional, reversível com diário):
  - Editor cirúrgico de `Engine.ini` apenas com CVars válidas em Shipping (`r.Streaming.PoolSize`, `r.Streaming.LimitPoolSizeToVRAM`, `r.D3D12.AllowTearing`, e avançadas com aviso: `s.AsyncLoadingTimeLimit`, `gc.TimeBetweenPurgingPendingKillObjects`); detector de CVars placebo/perigosas já presentes (`r.CreateShadersOnLoad`, `-NoVerifyGC`, `-USEALLAVAILABLECORES`).
  - Alternância assistida `-dx11` vs `-dx12` com comparativo `Antes → Depois`.
  - **DXVK / DXVK-GPLAsync gerenciado** (opcional, bloqueado em anti-cheat/online) para UE4 DX11 single-player, com instalação/remoção em 1 clique e `dxvk.conf`.
- **Unity** (opcional, reversível com diário):
  - Editor seguro de `*_Data\boot.config` (`gc-max-time-slice`, `gfx-enable-gfx-jobs`, `gfx-enable-native-gfx-jobs`, `job-worker-count`, `wait-for-native-debugger=0`).
  - Argumentos de launch (`-force-d3d12`, `-force-d3d11`, `-force-vulkan`, `-force-d3d11-bitblt-model`) + DXVK para DX11 offline.
  - Diagnóstico e teste de cap múltiplo (50/100 FPS em VRR) para **Judder de `FixedUpdate` 50 Hz**.

---

## 7. Descartado (Placebo / Prejudicial — não implementar)

- `useplatformclock true` (HPET): piora performance e quebra TSC.
- `disabledynamictick`, `Win32PrioritySeparation`, `NetworkThrottlingIndex=0xFFFFFFFF`, `SystemResponsiveness=100`, `MMCSS\Tasks\Games` sem registro do jogo: sem evidência controlada ou piora DPC.
- Pacotes genéricos "copy-paste" de `Engine.ini` UE5 e `-USEALLAVAILABLECORES`: comprovadamente placebo em Shipping builds.
- Limpeza cega periódica da Standby Memory List e MSI Mode forçado em controladores legados.
- Injeção de hook/DXVK/Swapchain em jogos com anti-cheat ou multiplayer.

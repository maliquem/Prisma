# Estudo: Motor WDDM 3D do NVENC sem engasgos (v2.5.1)

- Estado: **medição concluída em `--release` (`fila-build -Sozinho`) na `RTX 4070 SUPER`; sonda temporária removida.**
- Meta: zerar consumo desnecessário de WDDM `eng_0_engtype_3D` pelo `NVENC` (`<= 0,5%` em `4:2:0` e menor custo possível em `4:4:4`) sem perder nitidez de texto nem reviver rajadas `>1,5x` da `v2.5.0`.
- Conta (`1080p60`): em `4:2:0` hoje, `eng_0_engtype_3D` = `22,3%–49,8%` = `0,15%–0,29%` (DX11 `Downscale`/`ToAyuv`/`Prep Nv12`) + `22,0%–49,5%` (CUDA interno da 1ª passagem `TWO_PASS_QUARTER_RESOLUTION` no WDDM `HwSchMode=2`, com `Comp=0%`) + `< 0,1%` residual (`<= 0,5%` do baseline). Trocar `TWO_PASS_QUARTER_RESOLUTION` por `TWO_PASS_FULL_RESOLUTION` + `minQP` dinâmico zera CUDA/3D para **`0,22%–0,23%`**, mantém pico **`<= 1,42x`** e preserva `61–69 dB` em texto estático.
- Próximo passo: executar [docs/fichas/nvenc-3d-sem-engasgos.md](../fichas/nvenc-3d-sem-engasgos.md) em `src/capture/nvenc.rs`.

---

## 1. Ambiente, captura de métricas e cenários (Decidido / Medido)

- Hardware: `NVIDIA GeForce RTX 4070 SUPER`, driver `621.01`, `HwSchMode = 2` (HAGS ativo), monitor `3840x2160 @ 119 Hz`, `clk = 2520–2940 / 10701 MHz`, `NUM_ENCODER_ENGINES = 1`.
- Caps `NVENC` na placa (`nvEncGetEncodeCaps`): `AV1 yuv444 = 0`, `HEVC yuv444 = 1`, `H.264 yuv444 = 1`.
- Métrica de motor WDDM: PDH `\GPU Engine(*)\Utilization Percentage` filtrado por PID (`eng_0_engtype_3D`, `eng_6_engtype_VideoEncode`, `Compute`), somado a `NVML` (`util`, `watts`, `mhz`), `frameAvgQP` (`NV_ENC_LOCK_BITSTREAM`) e decodificação em hardware via `NVDEC/CUVID` (`Y-PSNR` quadro inteiro e região de texto 1 px `x=280..920, y=60..340`).
- Reprodutibilidade no repositório: `cargo test --release --locked capture::nvenc:: -- --nocapture` valida `static_to_motion_cbr_stays_bounded` (`src/capture/nvenc.rs:464`) e `live_session_keeps_two_pass_quarter_res_cbr` (`src/capture/nvenc.rs:444`); os demais números vieram de sonda temporária `D3D11 + CUDA + NVENC` executada pela `fila-build.ps1 -Sozinho` antes de limpar `src/`.
- Cenários a `60 fps` (salvo indicação de `720p60`/`1440p60`/`4K60`/`1080p120`):
  - `S1` (ruído shader idêntico ao `nvenc.rs:482`): `15` mov -> `20` parado -> `25` mov (`29M` em `4:2:0` = alvo `59,0 KB/q`; `56,5M` em `4:4:4` = alvo `114,9 KB/q`).
  - `S2 UI` (editor escuro com texto 1 px): `20` scroll -> `25` parado -> `25` scroll -> `20` janela móvel (`PSNR` medido nos quadros `44` estático e `69` scroll).
  - `Ciclo misto 4s/6s`: alterna `60q` parado -> `60q` UI/janela/ruído em tempo real medindo PDH `3D%`, `VEnc%`, `NVML%`, `wall` e pico `KB`.
  - `ContMotion180f`: `180` quadros contínuos de ruído em movimento (`60 fps`).

## 2. Causa raiz do motor WDDM `3D` (`eng_0_engtype_3D`) (Medido)

| Passe ou carga isolada (`1080p60`, salvo nota) | `3D` médio (`max`) | `VEnc` | `Comp` | `NVML` | `wall` / `gpu` | Achado |
|---|---:|---:|---:|---:|---:|---|
| `idle_no_cuda_60hz` / `idle_cuda_ctx_60hz` | `0,00%` / `0,05%` | `0,00%` | `0,00%` | `1,0%` | `0,00 ms` | contexto CUDA ocioso não gera `3D` |
| `pass: downscale_4k->1080_lanczos2` (DX11) | `0,15%` | `0,00%` | `0,00%` | — | `gpu 0,149 ms` | `Downscale` não causa `38–100%` |
| `pass: to_ayuv_1080` (`ToAyuv` DX11) | `0,04%` | `0,00%` | `0,00%` | — | `gpu 0,026 ms` | `ToAyuv` não causa `38–100%` |
| `pass: downscale_4k->1080 + to_ayuv` (DX11) | `0,15%` | `0,00%` | `0,00%` | — | `gpu 0,162 ms` | pipeline 4:4:4 DX11 completo <= `0,15%` |
| `pass: vp_nv12_1080` / `vp_nv12_4k->1080` | `0,29%` / `0,67%` | `0,00%` | `0,00%` | — | — | `VideoProcessorBlt` também leve |
| `cuda_gen_only_60hz_sync` (1 kernel PTX, sem NVENC) | `31,22%` (`33,28%`) | `0,00%` | `0,00%` | `2,0%` | `0,13 ms` | kernel PTX de `~0,02 ms` cai em `3D` |
| `cuda_gen_only_120hz_sync` (sem NVENC) | `54,35%` (`57,88%`) | `0,00%` | `0,00%` | `2,5%` | `0,13 ms` | escala ~2x com FPS de submissão |
| `cuda_gen_only_60hz_async` (sem `StreamSynchronize`) | `57,40%` (`75,67%`) | `0,00%` | `0,00%` | `1,5%` | `0,03 ms` | sync na CPU não é a causa |
| `cuda_gen_blocksync_60hz` (`CU_CTX_SCHED_BLOCKING_SYNC`) | `66,83%` (`89,39%`) | `0,00%` | `0,00%` | `1,0%` | `0,13 ms` | flag de bloqueio não reduz `3D` |
| `cuda_d3d_conv_only_60hz` (`Copy2D`+PTX `0,021+0,021 ms`) | `8,18%` (`10,78%`) | `0,00%` | `0,00%` | `2,0%` | `0,19 ms` | interop `DX11->CUDA` também cai em `3D` |
| `cu_av1_420_nv12_mp0_static_60fps` (`CUDA NV12`, parado) | `40,41%` (`72,05%`) | `5,54%` | `0,00%` | `2,5%` | `1,16 ms` | só usar `DEVICE_TYPE::CUDA` dispara `40%` `3D` |

- `medido`: no driver GeForce `621.01` com `HwSchMode=2`, toda execução CUDA reporta `Comp=0,00%` e cai no contador PDH `eng_0_engtype_3D`, escalando com a taxa de envios por segundo (`dx_hevc_444_ayuv_mp0`: `10 fps=2,15%`, `30 fps=10,46%`, `60 fps=10,80%`, `120 fps=28,69%`; `dx_hevc_420_nv12_mp2`: `10 fps=1,02%`, `60 fps=22,29%`, `120 fps=64,73%`) enquanto o uso real de SM no `NVML` permanece `1%–5%`.

## 3. Motores e escalas por codec/resolução/FPS (`NVENC DIRECTX` vs `CUDA`) (Medido)

| Configuração (`60 fps` salvo nota) | `3D` médio (`max`) | `VEnc` | `NVML` | `wall` | `S1` pico (`ratio`) | Observação |
|---|---:|---:|---:|---:|---:|---|
| `AV1 1080p60` `mp0` / `mp2_quarter` | `0,23%` / `23,33%` (`36,27%` `Nvenc`) | `7,09%` / `8,91%` | `3,5%` | `1,82 / 2,23 ms` | `3,71x` / `1,92x` | `mp2` em `ContMotion180f` estoura `48,0M` (`3,60x`) |
| **`AV1 1080p60` `mp2_full` (`mq96`)** | **`0,22%` (`0,23%`)** | `15,63%` (`11,35%` mix) | `3,0%` | `3,33 ms` | **`71,2 KB` (`1,21x`)** | **`120 fps`: `0,45%` `3D`, `29,88%` `VEnc`, `3,14 ms`, `1,29x`** |
| `AV1 4K60` `mp0` / `mp2` / **`mp2_full+mq96`** | `0,39%` / `49,21%` / **`0,38%`** | `19,99%` / `27,46%` / **`39,17%`** | `3,0%` | `3,95 / 5,51 / 7,13 ms` | `1,99x` / `1,93x` / **`1,07x`** | cabe com folga nos `16,67 ms` em `4K60` |
| `AV1 720p60` `mp0` / `mp2` / `mp2_full+mq96` | `42,59%` / `64,11%` / `73,96%` | `3,70%` / `4,80%` / `7,89%` | `2,0–3,5%` | `1,37–2,02 ms` | `5,69x` / `2,05x` / `1,18x` | driver AV1 roda CUDA em `720p` até em `mp0` |
| `AV1 1440p60` `mp0` / `mp2_full+mq96` | `53,29%` / `56,61%` | `11,04%` / `23,85%` | `3,0–3,5%` | `2,76 / 4,75 ms` | `3,19x` / `1,13x` | idem `01-gpu-compartilhar.md:7` em `1440p` |
| `HEVC 4:2:0 1080p60` `mp0` / `mp2` (`Nvenc`) | `0,23%` / `22,29%` (`49,77%` `Nvenc`) | `6,40%` / `8,94%` | `2,5–3,5%` | `1,74 / 2,30 ms` | `1,35x` / `1,11x` | `mp2 120 fps = 64,73%` `3D` |
| **`HEVC 4:2:0` `mp2_full+mq24` (`720p/1080p/120Hz/1440p/4K`)** | **`0,19% / 0,22% / 0,42% / 0,25% / 0,41%`** | `7,58 / 11,23 / 28,75 / 25,03 / 51,69%` | `1,5–10,5%` | `1,89 / 2,41 / 3,03 / 4,83 / 9,52 ms` | **`0,95x–1,06x`** | **zero `3D` em todas resoluções testadas** |
| `HEVC 4:2:0 10-bit P010` `mp0` / `mp2` / **`mp2_full`** | `0,23%` / `8,58%` / **`0,23%`** | `5,60%` / `7,17%` / `10,82%` | `3,0–4,0%` | `1,53 / 1,93 / 2,36 ms` | — | `P010` segue exatamente o `NV12` |
| `H.264 4:2:0` `mp0` / `mp2` / **`mp2_full+mq24`** (`1080p60`) | `0,21%` / `29,24%` / **`0,23%`** | `7,39%` / `9,62%` / `14,48%` | `2,8–3,0%` | `1,83 / 2,33 / 3,05 ms` | **`0,96x`** | `120Hz=0,42%`, `4K60=0,38%` (`VEnc 61,0%`, `10,9 ms`) |
| `HEVC 4:4:4 AYUV` `mp2` (`0 Hz` / `2 Hz` / `60 Hz` reuse / `UI`) | `0,18%` / `1,39%` / `34,88%` / `40,92%` | `0,00 / 0,49 / 10,91 / 11,16%` | `3,0–5,3%` | `0 / 2,34 / 2,08 / 2,25 ms` | `1,12x` (`128,2 KB`) | em `host.rs:1901` só `constant` reenvia parado |
| `HEVC 4:4:4` `mp0_60fps` / `_noir_60` / `argb` / `abgr` / `mp2_full` | `10,80%` / `30,65%` / `25,92%` / `32,69%` / `39,48%` | `9,37–22,31%` | `1,5–3,0%` | `1,91–4,21 ms` | `1,18x` (`mp0`) / `1,00x` | Ada usa CUDA em `4:4:4` em todo formato DX11 |
| `CUDA HEVC 4:4:4 YUV444` `mp0` / `mp2` / `mp2_full` | `39,57%` / `26,18%` / `9,43%` | `10,29 / 11,6 / 30,52%` | `1,5–2,5%` | `2,08 / 2,4 / 5,46 ms` | `1,27x` (`mp0`) | `YUV444` planar CUDA não elimina `3D` (`120fps=69,3%`) |

- `medido` discrepância de produção: em repouso remoto na sessão ativa durante o estudo, o `prisma.exe` (`HEVC 4:4:4`, `dinâmico`) oscilou entre `0,00%` e `10,83%–16,89%` `3D` (`VEnc 10%`); o patamar de `~38%` parado observado pela usuária ocorre quando há feed contínuo em `60 Hz` (`HEVC444_mp2_60hz_reuse` = `34,88%`, max `58,65%`, ou atualizações contínuas de cursor/UI), chegando perto de `100%` com animação a `60–119 Hz` (`mix_hevc444_mp0` pico `92,17%`, `dx_hevc_444_ayuv_mp2_full_120fps` pico `89,86%`). Em `src/stream/host.rs:1901-1903` (`time_to_feed`), `ritmo: dinâmico` (`constant == false`) já envia `0 Hz` sem alteração na tela.

## 4. Knobs de 1-pass vs 2-pass `mp2_full` e qualidade de texto (`S1`, `S2 UI`, `Misto`, `100M`) (Medido)

- **Preservar `lowDelayKeyFrameScale = 1`:** o preset `P1/ULTRA_LOW_LATENCY` já define `ldscale = 1` em `AV1`, `HEVC` e `H.264`. Zerar esse campo para `0` causou o burst de `339,3 KB (2,95x)` em `HEVC 4:4:4 mp2 S1`; mantendo `ldscale = 1`, o resultado iguala `Nvenc::new` (`128,2 KB = 1,12x`).
- **Escala de `minQP`/`maxQP` no `AV1`:** no `NVENC AV1`, os campos `NV_ENC_QP` usam `q_index` `1..255` (não `0..51`): `minQP <= 28` quase não restringe e `maxQP = 44` explode para `23,77x` em `S1`.
- **Qualidade estática de texto vs `minQP` fixo (`S2 UI` via `NVDEC Y-PSNR`):**
  - `minQP` permanente (`96` no `AV1`, `24` no `HEVC`/`H.264`) impede o CBR de refinar texto 1 px parado mesmo em `100 Mbps`, derrubando `psnr_st` de `74,4 -> 42,6 dB` (`AV1`), `54,1 -> 44,2 dB` (`HEVC`) e `62,0 -> 40,5 dB` (`H.264`).
  - **`minQP` dinâmico (`dyn`)** — ativar `set_enableMinQP(1)` via `nvEncReconfigureEncoder` (`~20 us`, zero IDR) apenas após quadro quieto (`< alvo / 4`) e desligar `2` quadros após retorno de movimento (`> alvo / 2`) — preserva qualidade integral de texto em `HEVC`/`H.264` e mantém todos os picos `<= 1,42x` no ciclo misto.

| Codec / perfil (`ldscale=1`, `1080p60`) | `S1` pico (`ratio`) | `S2 UI` pico (`29M`, `Mbps`) | `Misto` pico (`ratio`) | `3D` misto (`max`) | `PSNR` st (quadro / txt 1px) |
|---|---:|---:|---:|---:|---:|
| `AV1` `Nvenc_rs` (`mp2_quarter`, hoje) | `113,5 KB` (`1,92x`) | `91,9 KB` (`1,56x`, `17,2M`) | `241,8 KB` (`4,10x`) | `28,69%` (`52,15%`) | `73,8 / 74,4 dB` (`qp=0`) |
| `AV1` `mp0` + `vbv=0,5` / `disSps` / `aq8` / `mq96` | `3,71x / 3,71x / 4,01x / 3,94x` | — / — / — / `1,22x` (`1,7M`) | `15,46x / 15,46x / 14,23x / 5,02x` | `0,23 / 0,23 / 18,26 / 0,22%` | — / — / — / `47,5 / 42,5 dB` |
| `AV1` `mp2_full` (sem `minQP`, `29M` / `100M`) | `71,2 KB` (`1,21x`) | `124,6 KB` (`2,11x`, `15,9M`) / `1,25x` | `178,9 KB` (`3,03x`) | `0,22%` (`0,23%`) | `72,0 / 79,5 dB` (`100M: 70,4`) |
| `AV1` `mp2_full` + `mq64` / `mq80` / `mq96` (fixo) | `71,2 KB` (`1,21x` `mq80/96`) | `1,43x (2,0M) / 1,28x / 1,23x (1,7M)` | `82,3 KB` (`1,39x` `mq96`) | `0,22%` (`0,23%`) | `50,5/46,1` / `49,0/44,6` / `46,9/42,6 dB` |
| **`AV1` `mp2_full` + `dyn96`** (`< alvo/4`) | **`71,2 KB` (`1,21x`)** | `124,6 KB` (`2,11x`, `15,9M`) | **`83,9 KB` (`1,42x`)** | **`0,23%` (`0,23%`)** | **`72,0 / 79,5 dB`** (`100M dyn112: 43,2`) |
| `HEVC 4:2:0` `Nvenc_rs` (`mp2_quarter`, hoje) | `65,5 KB` (`1,11x`) | `59,2 KB` (`1,00x`, `10,9M`) | — | (`22,3–49,8%` em 60fps) | `60,4 / 54,1 dB` (`qp=0`) |
| `HEVC 4:2:0` `mp0` + `vbv0,5` / `disSps` / `aq8` / `mq24` | `1,33x / 1,38x / 1,32x / 1,38x` | — / — / — / `1,01x` (`2,9M`) | `14,20x / 14,21x / 13,11x / 2,27x` | `0,23 / 0,23 / 45,99 / 0,23%` | — / — / — / `48,5 / 43,8 dB` |
| `HEVC 4:2:0` `mp2_full` + `mq18` / `mq24` (fixo) | `56,1 KB` (`0,95x` `mq24`) | `0,99x (3,7M) / 0,97x (2,4M)` | `60,2 KB` (`1,02x` `mq24`) | `0,22%` (`0,23%`) | `53,3/48,3` / `49,0/44,2 dB` |
| **`HEVC 4:2:0` `mp2_full` + `dyn24`** (`< alvo/4`) | **`56,1 KB` (`0,95x`)** | **`58,3 KB` (`0,99x`, `12,9M`)** | **`59,3 KB` (`1,01x`)** | **`0,22%` (`0,23%`)** | **`61,1 / 56,1 dB`** (`100M: 52,3/46,9`) |
| `H.264 4:2:0` `Nvenc_rs` (`mp2_quarter`, hoje) | `60,5 KB` (`1,03x`) | `58,9 KB` (`1,00x`, `19,7M`) | — | (`29,2%` em 60fps mov) | `68,2 / 62,0 dB` (`qp=0`) |
| `H.264 4:2:0` `mp0` + `vbv0,5` / `aq8` / `mq24` | `1,04x / 1,50x / 1,47x` | — / — / `0,97x` (`3,1M`) | `11,97x / 8,88x / 1,98x` | `0,23 / 45,07 / 0,23%` | — / — / `45,1 / 40,3 dB` |
| **`H.264 4:2:0` `mp2_full` + `dyn24`** (`< alvo/4`) | **`56,4 KB` (`0,96x`)** | **`57,5 KB` (`0,97x`, `11,5M`)** | **`59,0 KB` (`1,00x`)** | **`0,23%` (`0,23%`)** | **`69,2 / 64,5 dB`** (vs `45,1/40,5` fixo) |
| `HEVC 4:4:4` `Nvenc_rs` (`mp2_quarter`, hoje) | `128,2 KB` (`1,12x`) | `111,2 KB` (`0,97x`, `16,3M`) | `126,7 KB` (`1,10x`) | `35,88%` (`66,10%`) | `49,1 / 48,5 dB` |
| `HEVC 4:4:4` `mp2_full` / `mp0_mq24` / `mp0` sem `minQP` | `1,00x / 1,18x / 1,18x` | `1,00x / 0,90x / 1,13x` | `0,99x / 1,70x / 10,8x` | `49,29 / 52,20 / 52,90%` | `49,1/48,6` / `46,0/42,9` / `37,1` (scroll est.) |

- `falta`: em `AV1 S2 UI`, o gatilho `len < target/4` não armou nos `25` quadros parados de `29M` porque o refinamento estático até `79,5 dB` manteve pacotes `> 14,7 KB` (diferente do `ciclo misto` com `60` quadros parados, onde armou e travou `83,9 KB = 1,42x`); na implementação do passo 2, verificar se armar por `frameAvgQP < 48 || len < target/4` trava também `AV1 S2 UI <= 1,4x` mantendo `>70 dB` no primeiro quadro parado.

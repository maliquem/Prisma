estado: estudo concluído em 2026-12-02 (branch `estudo-nvenc-3d`, RTX 4070 SUPER / driver 621.01)
próximo passo: aplicar [docs/fichas/nvenc-3d-sem-engasgos.md](../fichas/nvenc-3d-sem-engasgos.md) em `src/capture/nvenc.rs` e `src/stream/host.rs`
meta: zerar uso desnecessário de `eng_0_engtype_3D` pelo NVENC sem reviver bursts >2x da v2.5.0
hoje: 4:2:0 `mp2` consome 18.8–49.8% 3D (e AV1 `mp2` estoura até 3.60x/48.0M em ruído e 4.10x no misto); `HEVC 4:4:4 AYUV mp2` consome 23.9–40.9% 3D em teste isolado e ~38% parado / até ~100% em desktop real mesmo com NVML em 1–6%
conta do 3D: shaders DX11 (`Downscale`+`ToAyuv` = 0.15% / `Prep Nv12` = 0.29%) não são gargalo; o culpado é execução CUDA interna no WDDM `HwSchMode=2` (`Comp=0%`), que infla cada kernel CUDA (~0.02 ms reais) para 8–75% no PDH `3D` e escala com o FPS de submissão
custo zero de 3D provado: 4:2:0 (`AV1`, `HEVC NV12/P010`, `H.264 NV12`) com `TWO_PASS_FULL_RESOLUTION` (`mp2_full`) + `minQP` (`96` no AV1 0..255; `24` no HEVC/H.264) e `ldscale=1` mantém `3D = 0.22–0.23%` (`max 0.23%`) e pico `<= 1.39x` em S1/S2/misto
4:4:4 em Ada: todo caminho 4:4:4 (`AYUV`, `ARGB`, `ABGR`, `H.264 4:4:4`, `CUDA YUV444`) aciona CUDA/3D no driver; solução é frear `!fresh` parado em `Coder::Nv` (`2 Hz` = `5.28%` vs `40.92%` a `60 Hz`), manter `intra_refresh=1` + `ldscale=1`, e usar `4:2:0` por padrão quando 4:4:4 não for indispensável
resíduo não explicado: <= 10% (jitter PDH entre segundos num mesmo loop CUDA — ex. `[72.1, 8.8]` — com `NVML = 1–4%` e `wall` constante `0.13–2.2 ms`, explicado pela quantização do escalonador WDDM/HAGS em janelas CUDA curtas)

# Estudo: motor WDDM 3D do NVENC sem engasgos

## 1. Ambiente, referência e hipótese inicial

- `medido`: GPU `NVIDIA GeForce RTX 4070 SUPER`, driver `621.01`, `HwSchMode = 2` (HAGS ativo), monitor `3840x2160 @ 119 Hz`, `clk = 2520–2940 / 10701 MHz`, 1 engine NVENC (`NUM_ENCODER_ENGINES = 1`), `AV1 yuv444 = 0`, `HEVC yuv444 = 1`, `H264 yuv444 = 1` (sessão de produção ativa `prisma.exe` em `1080p60 HEVC 4:4:4 56.5M` mediu `10.83–16.89%` `3D` e `10.05–10.60%` `VideoEncode` enquanto `nvidia-smi` mostrava `6%` GPU / `10%` Enc / `51.47W`).
- `decidido` cenários de teste (`1920x1080 @ 60 fps`):
  - `S1` (ruído sintético): `15` mov -> `20` parado -> `25` mov (`29M` em 4:2:0 = alvo `59.0 KB/q`; `56.5M` em 4:4:4 = alvo `114.9 KB/q`).
  - `S2` (UI desktop realista com texto 1 px): `20` scroll -> `25` parado -> `25` scroll -> `20` janela móvel.
  - `ContMotion180f`: `180` quadros contínuos de ruído em movimento (`60 fps`).
  - `Ciclo misto 6s` (`360` quadros temporizados a `60 fps`): alterna `60q parado -> 40q UI/scroll/janela/ruído -> 20q...` medindo simultaneamente PDH `eng_0_engtype_3D`, `VEnc`, `NVML` e pico `KB`.

## 2. Decomposição do custo 3D (D3D11 vs CUDA vs WDDM HAGS)

| Passo / carga (`60 Hz`, salvo nota) | `3D` médio (`max`) | `VEnc` | `Comp` | `NVML` | `wall` / `gpu` | Veredito |
|---|---:|---:|---:|---:|---:|---|
| `idle_no_cuda_60hz` | `0.00%` (`0.00%`) | `0.00%` | `0.00%` | `1.0%` | `0.00 ms` | linha base limpa |
| `idle_cuda_ctx_60hz` (só contexto CUDA) | `0.05%` (`0.10%`) | `0.00%` | `0.00%` | `1.0%` | `0.00 ms` | contexto ocioso não gera 3D |
| `pass: render_noise_1080` (DX11 sintético) | `0.04%` | `0.00%` | `0.00%` | — | `gpu 0.012 ms` | custo DX11 desprezível |
| `pass: downscale_4k->1080_lanczos2` | `0.15%` | `0.00%` | `0.00%` | — | `gpu 0.149 ms` | `Downscale` não causa 38–100% |
| `pass: to_ayuv_1080` (`ToAyuv` DX11) | `0.04%` | `0.00%` | `0.00%` | — | `gpu 0.026 ms` | `ToAyuv` não causa 38–100% |
| `pass: downscale_4k->1080 + to_ayuv` | `0.15%` | `0.00%` | `0.00%` | — | `gpu 0.162 ms` | pré-processamento completo <= `0.2%` |
| `pass: vp_nv12_1080` / `vp_nv12_4k->1080` | `0.29%` / `0.67%` | `0.00%` | `0.00%` | — | — | `VideoProcessorBlt` também leve |
| `cuda_gen_only_60hz_sync` (1 kernel PTX, sem NVENC) | `31.22%` (`33.28%`) | `0.00%` | `0.00%` | `2.0%` | `0.13 ms` | CUDA puro cai em `eng_0_engtype_3D` |
| `cuda_gen_only_120hz_sync` (sem NVENC) | `54.35%` (`57.88%`) | `0.00%` | `0.00%` | `2.5%` | `0.13 ms` | escala ~2x com FPS de submissão |
| `cuda_gen_only_60hz_async` (sem `StreamSynchronize`) | `57.40%` (`75.67%`) | `0.00%` | `0.00%` | `1.5%` | `0.03 ms` | sync no host não é o causador |
| `cuda_gen_blocksync_60hz` (`CU_CTX_SCHED_BLOCKING_SYNC`) | `66.83%` (`89.39%`) | `0.00%` | `0.00%` | `1.0%` | `0.13 ms` | flag blocking sync não reduz 3D |
| `cuda_d3d_conv_only_60hz` (fence DX11->CUDA+PTX, sem NVENC) | `8.18%` (`10.78%`) | `0.00%` | `0.00%` | `2.0%` | `0.19 ms` | `Copy2D`+PTX `0.021+0.021 ms`, PDH inflado |
| `cu_av1_420_nv12_mp0_static_60fps` (`CUDA NV12`, parado) | `40.41%` (`72.05%`) | `5.54%` | `0.00%` | `2.5%` | `1.16 ms` | só trocar `DIRECTX->CUDA` cria `40%` 3D |

- `medido`: no driver GeForce `621.01` com HAGS, **toda** fila CUDA reporta `Comp=0.00%` e aparece em `eng_0_engtype_3D`, faturada por janela de despacho WDDM e escalando quase linearmente com FPS (`dx_hevc_444_ayuv_mp0`: `10 fps=2.15%`, `30 fps=10.46%`, `60 fps=10.80%`, `120 fps=28.69%`; `dx_hevc_444_ayuv_mp2_full`: `10 fps=9.71%`, `30 fps=19.17%`, `60 fps=39.48%`, `120 fps=78.73%`; `dx_hevc_420_nv12_mp2`: `10 fps=1.02%`, `60 fps=22.29%`, `120 fps=64.73%`).

## 3. Comparativo NVENC 4:2:0 e 4:4:4 (3D%, VEnc e escalonamento)

| Modo NVENC (`1080p60`, mov = ruído salvo nota) | `3D` médio (`max`) | `VEnc` | `NVML` | `wall` | Observação |
|---|---:|---:|---:|---:|---|
| `dx_av1_420_nv12_mp0_60fps` | `0.23%` (`0.23%`) | `7.09%` | `3.5%` | `1.82 ms` | zero CUDA (`120 fps = 0.45%`) |
| `dx_av1_420_nv12_mp2_motion` (`TWO_PASS_QUARTER`) | `23.33%` (`25.97%`) | `8.91%` | — | `2.23 ms` | pass-1 quarter-res usa CUDA (`real_nvenc`: `36.27%`) |
| `dx_av1_420_nv12_mp2_full_60fps` (`TWO_PASS_FULL`) | `0.23%` (`0.24%`) | `15.63%` | `3.0%` | `3.33 ms` | **ambas passagens em NVENC** (`120 fps = 0.46%`) |
| `dx_hevc_420_nv12_mp0_60fps` | `0.23%` (`0.23%`) | `6.40%` | `2.5%` | `1.74 ms` | zero CUDA (`120 fps = 0.46%`) |
| `dx_hevc_420_nv12_mp2_60fps` (`TWO_PASS_QUARTER`) | `22.29%` (`36.50%`) | `8.94%` | `3.5%` | `2.30 ms` | `120 fps = 64.73%`; `real_nvenc_hevc420`: `49.77%` |
| `dx_hevc_420_nv12_mp2_full_60fps` | `0.22%` (`0.22%`) | `10.39%` | `2.5%` | `2.36 ms` | **zero CUDA no 3D** |
| `dx_hevc_420_p010_mp0_60fps` / `mp2_full_60fps` | `0.23%` / `0.23%` | `5.60%` / `10.82%` | `3.0%` | `1.53` / `2.36 ms` | `real_nvenc_hevc10_mp2`: `8.58%` -> `0.23%` |
| `dx_h264_420_nv12_mp0` / `mp2` / `mp2_full` | `0.21%` / `29.24%` / `0.23%` | `7.39` / `9.62` / `12.66%` | `3.0%` | `1.83` / `2.33` / `2.67 ms` | 100% consistente com HEVC/AV1 4:2:0 |
| `real_nvenc_hevc444_mp2_60fps` (UI `Nvenc::new`) | `40.92%` (`53.86%`) | `11.16%` | `2.5%` | `2.25 ms` | baseline atual `v2.5.1` (`mix`: `35.88%`, max `66.10%`) |
| `dx_hevc_444_ayuv_mp0_60fps` / `_pres_aq_60` | `10.80%` / `15.42%` | `9.52%` | `3.0%` | `2.10` / `2.03 ms` | contínuo cai ~2.6–3.8x vs `mp2`, mas `mix`: `52.2–52.9%` |
| `dx_hevc_444_ayuv_mp0_noir_60` (`intra_refresh=0`) | `30.65%` (`46.24%`) | `9.50%` | `2.5%` | `2.03 ms` | desligar `intra_refresh` piora 3D em ~2–3x |
| `dx_hevc_444_ayuv_mp0_2fps_static` (idle 2 Hz) | `5.28%` (`13.93%`) | `0.47%` | `0.7%` | `2.69 ms` | frear `!fresh` reduz ~87% do 3D parado vs `40.92%` |
| `dx_hevc_444_argb_mp0` / `abgr_mp0` / `h264_444_mp0` | `25.92%` / `32.69%` / `17.79%` | `9.0–11.0%` | `1.5–2.0%` | `1.91–2.22 ms` | outro formato DX11 empacotado não evita CUDA |
| `cu_hevc_444_yuv444_mp0_60fps` / `d3d_to_cuda` | `39.57%` / `29.99%` | `10.29%` | `1.5%` | `2.08 ms` | `YUV444` planar CUDA não reduz 3D (`120 fps=69.29%`) |
| `cu_hevc_444_yuv444_mp2_full_60fps` | `9.43%` (`11.29%`) | `30.52%` | `2.5%` | `5.46 ms` | menos submissões 3D, porém consome ~3x mais `VEnc` |

- `hipótese` (alinhada a todas as medições): no encoder Ada, o modo `4:4:4` executa conversão/pré-análise em CUDA independentemente de o buffer chegar como `AYUV`, `ARGB`, `ABGR` ou `YUV444` planar em contexto CUDA; `TWO_PASS_QUARTER_RESOLUTION` executa a 1ª passagem em CUDA para todos os formatos; `TWO_PASS_FULL_RESOLUTION` roda integralmente na ASIC `VideoEncode` em `4:2:0` (`NV12`/`P010`).

## 4. Paridade `Nvenc::new` vs `ProbeEnc` e controle de bursts (S1, S2, ContMotion, Misto)

- **Achado crítico de configuração (`HEVC 4:4:4`)**: o preset `P1/ULTRA_LOW_LATENCY` define `lowDelayKeyFrameScale = 1` em `AV1`, `HEVC` e `H.264`. Zerar esse campo (`ldscale = 0`) causou o burst de `339.3 KB (2.95x)` em `HEVC 4:4:4 S1`; preservar `ldscale = 1` devolve `128.2 KB (1.12x)`, idêntico a `Nvenc::new`.
- **Achado crítico no `AV1` (`Nvenc_rs` atual e `q_index`)**:
  - Na v2.5.1 atual (`Nvenc_rs_AV1_420`, `mp2_quarter`), o `AV1` **falha CBR mesmo em movimento contínuo**: `ContMotion180f` atingiu `48.0M` para alvo `29.0M` (`max 212.3 KB = 3.60x`, `107/175` quadros `>1.5x`), `S1` atingiu `113.5 KB (1.92x, 39.1M)` e o ciclo misto `241.8 KB (4.10x)` com `28.69%` `3D`.
  - No NVENC `AV1`, `minQP`/`maxQP` operam em `q_index` (`1..255`), não `0..51`: `minQP <= 28` quase não atua em `AV1`, enquanto `maxQP = 44` explode para `23.77x`. `minQP = 96` (ou dinâmico `112` em tela quieta via `nvEncReconfigureEncoder` sem IDR, `~20 us`/troca) combinado a `mp2_full` estabiliza os 3 cenários a `0.22%` 3D.

| Codec / perfil (alvo `29M = 59.0 KB` 4:2:0; `56.5M = 114.9 KB` 4:4:4) | `S1` max (`ratio`, `>1.5x`) | `S2 UI` max (`ratio`, Mbps) | Ciclo misto `6s` max (`ratio`) | `3D` médio (`max`) misto |
|---|---:|---:|---:|---:|
| `AV1` `Nvenc_rs` (`mp2_quarter`, hoje) | `113.5 KB` (`1.92x`, `27`) | `91.9 KB` (`1.56x`, `17.2M`) | `241.8 KB` (`4.10x`) | `28.69%` (`52.15%`) |
| `AV1` `mp0` baseline | `218.9 KB` (`3.71x`) | `195.3 KB` (`3.31x`) | — | `~0.23%` (estoura bursts) |
| **`AV1` `mp2_full + minQP=96`** | **`71.2 KB` (`1.21x`, `0`)** | **`72.3 KB` (`1.23x`, `1.7M`)** | **`82.3 KB` (`1.39x`)** | **`0.22%` (`0.23%`)** |
| `AV1` `mp2_full + dyn_minQP=112` (só tela quieta) | — | (`1.03x` c/ `mp0`) | `85.5 KB` (`1.45x`) | `0.23%` (`0.23%`) |
| `HEVC 4:2:0` `Nvenc_rs` (`mp2_quarter`, hoje) | `65.5 KB` (`1.11x`, `0`) | `59.2 KB` (`1.00x`, `10.9M`) | — | (`22.3–49.8%` em 60fps mov/UI) |
| **`HEVC 4:2:0` `mp2_full + minQP=24` (`ldscale=1`)** | **`56.1 KB` (`0.95x`, `0`)** | **`57.3 KB` (`0.97x`, `2.4M`)** | **`60.2 KB` (`1.02x`)** | **`0.22%` (`0.23%`)** |
| `HEVC 4:2:0` `mp0 + minQP=24` (`ldscale=1`) | `81.2 KB` (`1.38x`, `0`) | `59.7 KB` (`1.01x`, `2.9M`) | `134.7 KB` (`2.28x` c/ `strict+0.5`) | `0.23%` (`0.23%`) |
| `H.264 4:2:0` `Nvenc_rs` (`mp2_quarter`, hoje) | `60.5 KB` (`1.03x`, `0`) | `58.9 KB` (`1.00x`, `19.7M`) | — | (`29.2%` em 60fps mov) |
| **`H.264 4:2:0` `mp2_full + minQP=24` (`ldscale=1`)** | **`56.4 KB` (`0.96x`, `0`)** | **`58.7 KB` (`1.00x`, `2.3M`)** | **`64.1 KB` (`1.09x`)** | **`0.23%` (`0.23%`)** |
| `HEVC 4:4:4` `Nvenc_rs` (`mp2_quarter`, hoje) | `128.2 KB` (`1.12x`, `0`) | `111.2 KB` (`0.97x`, `16.3M`) | `126.7 KB` (`1.10x`) | `35.88%` (`66.10%`) |
| `HEVC 4:4:4` `mp0` (`ldscale=1`, sem `minQP`) | `135.7 KB` (`1.18x`, `0`) | `130.5 KB` (`1.13x`, `psnr 37.1`) | **`1246.9 KB` (`10.8x`)** | `52.90%` (`87.61%`) |
| `HEVC 4:4:4` `mp0 + minQP=24` (`ldscale=1`) | `135.7 KB` (`1.18x`, `0`) | `103.1 KB` (`0.90x`, `psnr 40.6`) | `195.3 KB` (`1.70x`) | `52.20%` (`92.17%`) |

## 5. Limites e decisões decorrentes

- `decidido`: a ficha em [docs/fichas/nvenc-3d-sem-engasgos.md](../fichas/nvenc-3d-sem-engasgos.md) adota `TWO_PASS_FULL_RESOLUTION + minQP` (`96` no `AV1`, `24` no `HEVC/H.264`, preservando `ldscale=1`) para `4:2:0` (`0.22–0.23%` 3D), e para `HEVC 4:4:4` mantém proteção contra bursts (`mp2` ou `mp0 + minQP=24`) somada a throttle do reenvio `!fresh` em `Coder::Nv` (`~5.3%` 3D parado a `2 Hz`).
- `falta` medir apenas após aplicar o patch no código de produção: validação visual subjetiva de texto fino com `minQP = 96` (ou `dyn_minQP = 112` só parado) em `AV1` e comportamento do contador de `eng_0_engtype_3D` em sessão real com `host.rs`.

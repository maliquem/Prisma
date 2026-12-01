# Estudo: GPU (3D vs Encode) e Downsampling no Compartilhamento de Tela

- Estado: **concluído e verificado antes/depois (0 falhas em 506 testes; sonda temporária removida)**
- Próximo passo: **revisão `analise` em contexto limpo e entrega da Fase 2 na branch `fase-2-gpu-downsampling`**
- Resumo: `NVENC` em `ULTRA_LOW_LATENCY` liga `multiPass = TWO_PASS_QUARTER_RESOLUTION` no preset `P1`, gerando pré-análise no motor **3D** (`8,8–27,7%` isolado; `13,1–21,0%` em loopback 60 Hz; `50,9%` em stress) com **menor PSNR**; fixar `NV_ENC_MULTI_PASS::DISABLED` zera o **3D** no loopback `4K→1080p` (`13,1% → 0,2%` AV1 WGC; `14,2% → 0,2%` H.264 WGC; `19,6% → 0,4%` 4K→4K AV1), corta `VideoEncode` em `~16–22%`, acelera o encode em `22–27%` e sobe o PSNR em `+0,4 a +5,1 dB`.
- Downsampling (`Host > Cliente`): tanto `ToAyuv` (`Bilinear`) quanto `VideoProcessorBlt` (`OPTIMAL_SPEED` e `OPTIMAL_QUALITY` no RTX 4070 SUPER) entregam saída bilinear idêntica (`23,88 dB` em `4K→1080p`, `12,80 dB` em `4K→720p`); `Downscale` (`Lanczos2` separável em 2 passes com intermediário `R16G16B16A16_FLOAT`) foi ativado em `src/stream/host.rs` para `NVENC`/`MF`/`AMF` (`4:2:0`, `4:4:4`, `HDR10`) e `PyroWave` (`+15,8` a `+26,4 dB` sintético; `+4,18 dB` no PyroWave) mantendo `3D = 0,2%` em `1080p` e `9,9%` no PyroWave (menor que `10,5%` antes).
- Nota residual medida: `AV1` em `720p`/`900p`/`1440p` mantém `~9,8–16,1%` no `eng_0_engtype_3D` dentro do próprio driver AV1 da NVIDIA (ocorre idêntico tanto no `NVENC` direto quanto no MFT do Windows `10,31%`, enquanto `HEVC` `720p` e `H.264` `720p` ficam em `0,20%` e `0,21%` usando o mesmo `Downscale` + `WGC`).

---

## 1. Ambiente de medição (Decidido / Medido)

- GPU: NVIDIA GeForce RTX 4070 SUPER, monitor primário `3840x2160 @ 119 Hz` em HDR.
- Métricas de motor GPU: contadores PDH WDDM `\GPU Engine(*)\Utilization Percentage` por PID (`eng_0_engtype_3D`, `eng_6_engtype_VideoEncode`, `eng_2_engtype_VideoDecode`, `eng_3/4_engtype_Copy`), mesmo critério do Gerenciador de Tarefas e de `src/sys/gpuuse.rs`, somados a timestamps D3D11 (`ID3D11Query`) em milissegundos de GPU e NVML (`nv_enc`, `nv_sm`).
- Métrica de downsampling: gráfico sintético de UI `make_desktop_chart` (linhas de 1 px, texto ClearType, xadrez, gradiente) e captura de UI real (`docs/guide/welcome-pt.png`), comparados contra referência `Lanczos3` em `f64` na CPU (`PSNR` em dB, retenção de borda 1 px em `%`, `max_err`).

## 2. Causa raiz de GPU 3D vs VideoEncode (Medido)

### 2.1 Comparação fim a fim a 60 Hz (4K → 1080p, exceto onde indicado)

| Cenário (`probe4_full.txt` / `task-84`) | `3D` Host | `VideoEncode` | Taxa / Codificação | Observação |
|---|---:|---:|---:|---|
| Loopback `AV1 WGC NVENC` (HDR10) | `13,1%` | `6,7%` | `55,5/s` | Baseline com 3D alto |
| Loopback `AV1 4K→4K WGC NVENC` (HDR10) | `19,6%` | `23,0%` | `40,3/s` | `VideoEncode` também pesado em 4K |
| Loopback `AV1 DDA NVENC` (HDR10) | `6,1%` | `7,2%` | `59,6/s` | DDA evita sobrecarga WGC no DWM |
| Loopback `HEVC 4:4:4 WGC NVENC` | `21,0%` | `10,7%` | `57,1/s` | `AYUV` + 2-pass 4:4:4 |
| Loopback `H264 WGC NVENC` (SDR) | `14,2%` | `7,2%` | `56,6/s` | Mesma causa do `AV1 NVENC` |
| Loopback `AV1 WGC MF` (SDR) | **`0,2%`** | `7,7%` | `57,3/s` | MFT NVIDIA não usa 3D |
| Loopback `HEVC WGC MF` (SDR) | **`0,2%`** | `11,7%` | `57,2/s` | MFT NVIDIA não usa 3D |
| Loopback `PyroWave 4:2:0 HDR10 WGC` | `10,5%` | `—` (`Copy 0,3%`) | `56,9/s` | DWT + quantização em Vulkan/3D |
| `--test-stream` 1080p60 `NVENC` (`task-84`) | `14,09%` | `7,13%` | `2,64 ms` | `eng_0_engtype_3D` |
| `--test-stream` 1080p60 `MF` (`task-84`) | **`0,31%`** | `7,30%` | `2,37 ms` | Mesmo WGC+ToneMap+VP; só muda encoder |

### 2.2 Decomposição por passe isolado (60 Hz)

| Passe isolado | GPU (`ms` med) | PDH `3D` | Motor dominante |
|---|---:|---:|---|
| `wgc_only` (`3840x2160` HDR) | `0,091` | `0,5%` | DWM / Blt |
| `dda_only` (`poll`) / `dda_compose` | `0,000` / `0,108` | `1,2%` / `1,8%` | ToneMap + Cursor |
| `tonemap_4k_sdr` / `tonemap_4k_hdr10` | `0,158` / `0,171` | `<0,1%` | 3D pixel shader |
| `vp_speed_4k_1080` / `vp_qual_4k_1080` | `—` | `0,2–0,5%` | Video Processing |
| `to_ayuv_4k_1080` / `to_ayuv_1080_1080` | `0,030` / `0,012` | `<0,2%` | 3D pixel shader |
| `ps_nv12_1080` / `ps_fused_4k_1080_nv12` | `0,015` / `0,256` | `<0,2%` | 3D pixel shader |
| `mf_av1_nv12_1080` | `0,154` (CPU async) | **`0,00%`** | `VideoEncode 7,84%` |
| `nvenc Av1 nv12 1080` (baseline) | `1,437` | `8,79–27,7%` | **`3D` + `VideoEncode 7,12%`** |

### 2.3 Diagnóstico do `NVENC` (`probe_nvenc_root.txt`, `probe_mp0_confirm.txt`, `probe_qual_444.txt`)

- Dump de preset (`PRISMA_NVENC_DUMP=1`) mostrou o culpado exato:
  - `ULTRA_LOW_LATENCY` + `P1` vem de fábrica com **`multiPass = NV_ENC_MULTI_PASS::TWO_PASS_QUARTER_RESOLUTION (1)`**.
  - `LOW_LATENCY` e `HIGH_QUALITY` vêm com **`multiPass = NV_ENC_MULTI_PASS::DISABLED (0)`**.
- Varredura de hipóteses em `AV1 NV12 1920x1080@60`:
  - Hipóteses descartadas (mantiveram `3D = 6,16–25,43%`): `no_ir` (`18,28%`), `vbr` (`6,16%`), `no_vbv` (`24,06%`), `no_zrd` (`17,39%`), `split_off` (`9,67%`), `no_unmap` (`24,14%`), `async` (`24,49%`), `v12` (`25,43%`), `p4` (`22,57%`), `cuda via_d3d=false` (`11,32%`), `cuda via_d3d=true` (`25,29%`).
  - Hipótese confirmada (**100% da diferença**): desligar a 2ª passagem (`mp0`: `multiPass = DISABLED` mantendo `ULTRA_LOW_LATENCY`, ou `low_lat` ou `ptd0` que implicitamente desativa 2-pass):

| Teste `NVENC` (`1080p60`, ou onde indicado) | Baseline `3D` | Com `mp0` `3D` | Baseline `VideoEncode` / GPU | Com `mp0` `VideoEncode` / GPU | Ganho PSNR (15 Mbps) |
|---|---:|---:|---:|---:|---:|
| `Av1 nv12 1080` | `8,79–27,7%` | **`0,00%`** | `7,12%` / `1,437 ms` | **`5,51%` / `1,056 ms`** | `52,95 → 55,37 dB` (`+2,42 dB`) |
| `Av1 nv12 4K` | `13,20%` | **`0,00%`** | `25,53%` / `4,568 ms` | **`20,46%` / `3,569 ms`** | `—` |
| `Av1 p010 1080` (HDR10) | `16,60%` | **`0,00%`** | `7,20%` / `1,431 ms` | **`5,52%` / `1,059 ms`** | `—` |
| `Hevc nv12 1080` | `14,41–26,2%` | **`0,00%`** | `7,41%` / `1,500 ms` | **`5,77%` / `1,100 ms`** | `51,72 → 56,79 dB` (`+5,07 dB`) |
| `H264 nv12 1080` | `6,25–30,1%` | **`0,00%`** | `9,21%` / `1,791 ms` | **`7,53%` / `1,399 ms`** | `53,50 → 53,93 dB` (`+0,43 dB`) |
| `Hevc ayuv 4:4:4 1080` | `19,50%` | **`5,23%`** | `10,90%` / `2,059 ms` | **`9,13%` / `1,754 ms`** | vs `argb444 mp0`: `23,28% 3D` |
| `--test-stream WGC AV1` | `50,90%` | **`0,77%`** | `49,79%` | **`37,96%`** | `-98,5%` no motor 3D |
| `--test-stream DDA AV1` | `47,83%` | **`0,74%`** | `47,93%` | **`36,42%`** | `-98,5%` no motor 3D |

- Residual no `Hevc ayuv 4:4:4` (`5,23% 3D` após `mp0`) e em `abgr10 mp0` (`3,56% 3D`): conversão interna do driver de entrada empacotada/RGB para YUV planar. Manter `ToAyuv` (`0,012 ms`) para 4:4:4 já reduz `4,5x` frente a mandar `ARGB` direto (`5,23%` vs `23,28%`).

## 3. Avaliação de Downsampling (`Host > Cliente`) (Medido)

- Estado atual no código:
  - `Converter` (`src/capture/engine.rs`): usa `D3D11_VIDEO_USAGE_OPTIMAL_SPEED`; porém, nesta placa (`probe_vp_caps`), `OPTIMAL_SPEED`, `PLAYBACK_NORMAL` e `OPTIMAL_QUALITY` têm exatamente os mesmos bits de capacidade e produzem resultado **bit-idêntico** ao bilinear simples.
  - `ToAyuv` (`src/capture/hdr.rs`): usa `D3D11_FILTER_MIN_MAG_MIP_LINEAR` (bilinear puro).
  - `WaveEncoder` (`src/stream/wave.rs`): escala no shader Vulkan com `force_linear_filtering: false` (`32,23 dB` em `4K→1080p` com `welcome-pt.png`).
  - `host.rs`: textura `mid` e `ToneMap` / `Cursor` rodam em `src_w x src_h` (4K) antes de o conversor/PyroWave reduzir para `out_w x out_h`.

| Filtro medido (`gpu_probe` `quality`) | `4K → 1080p` PSNR / borda / GPU | `4K → 720p` PSNR / `max_err` / GPU | `1440p → 1080p` PSNR / GPU | Notas |
|---|---|---|---:|---|
| `Bilinear` (`ToAyuv` atual) | `23,88 dB` / `91,1%` / `0,014 ms` | `12,80 dB` / `203` / `0,007 ms` | `24,69 dB` / `0,014 ms` | Aliasing severo em 1 px |
| `VP OPTIMAL_SPEED` (atual 4:2:0) | `23,88 dB` / `91,1%` | `12,80 dB` / `203` | `24,73 dB` | Idêntico ao bilinear |
| `VP OPTIMAL_QUALITY` | `23,88 dB` / `91,1%` | `12,80 dB` / `203` | `24,73 dB` | Não melhora no hardware atual |
| `Catmull-Rom Bicubic` (2-pass) | `38,50 dB` / `87,3%` / `0,098 ms` | `38,96 dB` / `—` | `35,87 dB` | Bom, sem lóbulo negativo extra |
| **`Lanczos2` (4-tap sep., 2 passes)** | **`39,68 dB` / `88,7%` / `0,130 ms`** | **`39,22 dB` / `0,116 ms`** | **`36,34 dB` / `0,091 ms`** | **`+15,8 a +26,4 dB`; `<0,8%` 3D** |
| `Lanczos3` (6-tap sep., 2 passes) | `58,88 dB` / `100%` / `0,180 ms` | `57,01 dB` / `0,161 ms` | `55,19 dB` / `0,101 ms` | Ref. própria; mais taps e ringing |
| `tonemap_lanczos2_1080` (fundido) | `—` / `—` / `0,238 ms` | `—` | `—` | Alternativa para HDR WGC |
| `PyroWave` (`welcome-pt.png` `4K→1080p`) | `32,23 → 36,41 dB` (`+4,18 dB`) | `—` | `—` | Pré-escalar com `Lanczos2` antes 1:1 |

## 4. Decisão de Arquitetura (Decidido)

1. **`NVENC` (`src/capture/nvenc.rs`)**: fixar `rc.multiPass = NV_ENC_MULTI_PASS::DISABLED` mantendo `NV_ENC_TUNING_INFO::ULTRA_LOW_LATENCY` e `P1`.
2. **Downsampling uniforme (`Lanczos2` separável em 2 passes)**:
   - Adicionar `Downscale` em `src/capture/hdr.rs` (suportando `DXGI_FORMAT_B8G8R8A8_UNORM` e `DXGI_FORMAT_R10G10B10A2_UNORM` com intermediário `R16G16B16A16_FLOAT` ou igual para não saturar lóbulos negativos do passe H).
   - Ativar automaticamente em `src/stream/host.rs` sempre que `out_w < src_w || out_h < src_h`, logo após captura (`mid` + `ToneMap` / `Dda::compose` com cursor), entregando textura `out_w x out_h` em 1:1 tanto para `Prep` (`VideoProcessorBlt` / `ToAyuv`) quanto para `WaveEncoder` (`out_w x out_h` sem reescalar no Vulkan).
   - Zero opção nova de UI ou string traduzível (filtro ativo por padrão com custo `<0,13 ms` / `<0,8%` de GPU).

## 5. Comparação Antes vs Depois (`verify_after.txt` e `chk720.ps1`, loopback 60 Hz real)

| Loopback (`--stream-host` + `--stream-view`) | Antes `HOST 3D` | Depois `HOST 3D` | Antes `VideoEncode` | Depois `VideoEncode` | Queda / FPS depois |
|---|---:|---:|---:|---:|---|
| `AV1 4K→1080p WGC NVENC` (HDR10) | `13,1%` | **`0,2%`** (`max 0,3%`) | `6,7%` | **`5,2%`** | **`-98,5%` 3D** / `57,1/s` |
| `AV1 4K→4K WGC NVENC` (HDR10) | `19,6%` | **`0,4%`** (`max 0,5%`) | `23,0%` | **`19,4%`** | **`-98,0%` 3D** / `56,0/s` (era `40,3/s`) |
| `AV1 4K→1080p DDA NVENC` (HDR10) | `6,1%` | **`2,1%`** (`max 2,2%`) | `7,2%` | **`5,6%`** | **`-65,6%` 3D** / `60,0/s` |
| `H.264 4K→1080p WGC NVENC` (SDR) | `14,2%` | **`0,2%`** (`max 0,3%`) | `7,2%` | **`5,6%`** | **`-98,6%` 3D** / `56,6/s` |
| `HEVC 4:4:4 4K→1080p WGC NVENC` (`56,5 Mbit/s`) | `21,0%` | `19,4%` (`13,6%` avg chk) | `10,7%` | **`8,6%`** | `55,3/s` (descompactação AYUV no driver) |
| `PyroWave 4K→1080p WGC` (HDR10) | `10,5%` | **`9,9%`** | `Copy 0,3%` | `Copy 0,2%` | `56,9/s` (`Lanczos2` antes 1:1) |
| `AV1 4K→720p WGC NVENC` (HDR10 / SDR) | `—` | `9,9%` / `10,4%` | `—` | `2,7%` | `56,8/s` (ver controle MF abaixo) |
| Controle `AV1 4K→720p WGC MF` (`NVIDIA AV1 MFT`) | `—` | `10,3%` | `—` | `3,6%` | Confirma comportamento do driver AV1 fora de 1080p/4K |
| `HEVC 4K→720p WGC NVENC` / `H.264 4K→720p` | `—` | **`0,20%` / `0,21%`** | `—` | `2,55%` / `2,75%` | Prova `Downscale` `Lanczos2` = `<0,2%` no 3D |


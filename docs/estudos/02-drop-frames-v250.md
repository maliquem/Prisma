# Estudo: Queda de FPS e engasgos após v2.5.0

- Estado: **medição concluída em `--release` (`fila-build -Sozinho`)**
- Meta: `60 q/s` estáveis em movimento com zero rajada acima do orçamento (`sz_max <= 1.5x` do alvo por quadro) e `0` perdas em LAN/ZeroTier.
- Hoje (`v2.5.0`): `multiPass = DISABLED` no `NVENC` (`src/capture/nvenc.rs:214`) causa picos de **`409,7 KB` (`372` pacotes UDP/quadro)** em `AV1` e **`189,4 KB` (`172` pacotes/quadro)** em `HEVC 4:4:4` na transição parado → movimento.
- Referência (`v2.4.0`): `multiPass = TWO_PASS_QUARTER_RESOLUTION` manteve `sz_max = 79,7 KB` (`73` pacotes, `0` picos `>1,5x`) em `AV1` e `123,9 KB` (`113` pacotes, `0` picos `>1,5x`) em `HEVC 4:4:4`.
- Conta do problema: tempo de GPU/codificação **não** é o gargalo (`tot_med <= 3,58 ms`, `tot_max = 5,46 ms`, `0` quadros `> 16,67 ms` mesmo com `91%` de carga 3D); o estouro vem do `multiPass = DISABLED` gerando rajadas **5,1x** maiores (`409,7` vs `79,7 KB`) que estouram o `Pacer` (`10,8 ms` sobre ZeroTier).
- Próximo passo: seguir [docs/fichas/drop-frames-v250.md](../fichas/drop-frames-v250.md).

---

## 1. Diff e escopo alterado entre `v2.4.0` e `v2.5.0` (Medido)

- Sem alteração entre `v2.4.0` e `v2.5.0`: `src/stream/view.rs`, `src/stream/pace.rs`, `src/stream/rate.rs`, `src/stream/fec.rs`, `src/stream/screen.rs`, `src/capture/engine.rs`, `src/capture/live_enc.rs`.
- Alterados no caminho do vídeo:
  - `src/capture/nvenc.rs:214`: `rc.multiPass = NV_ENC_MULTI_PASS::DISABLED`.
  - `src/capture/hdr.rs:316-419` e `src/stream/host.rs:2126-2136`: `Downscale` (`Lanczos2` 2 passes FP16 `3840x2160 → 1920x1080`).
  - `src/stream/host.rs:1682-1684`: `write_pads` a cada 2 s + modo `"jogo"`.
  - `src/stream/net.rs` / `src/stream/files.rs`: `ALPN_FILES` (sem tráfego quando idle).

## 2. Bancada controlada A/B em `--release` (`3840x2160 → 1920x1080 @ 60 Hz`) (Medido)

- Execução isolada em `cargo test --release --locked perf_v250_drop_study`: 240 quadros/caso (30 mov → 30 estático → 180 mov), com `invalidate()` nos quadros 80/140/200 e `set_bitrate` nos quadros 100/160.
- `Modos`: `A` (`v2.4.0`: `mp2`, sem `Downscale`), `B` (`v2.5.0`: `mp0`, com `Downscale`), `C` (`mp0`, sem `Downscale`), `D` (`mp2`, com `Downscale`).

| Caso (`AV1 29 Mbps` / `HEVC444 56,5 Mbps`) | `tot_med` (`max`) | `>16,67 ms` | `sz_p95` | `sz_max` (`pkts`) | Picos `>1,5x` / `>2x` | `GPU 3D` / `VEnc` |
|---|---:|---:|---:|---:|---:|---:|
| `AV1 idle A` (`v2.4.0`: `mp2`, sem DS) | `2,14 ms` (`2,86`) | `0` | `67,1 KB` | `79,7 KB` (`73`) | `0 / 0` | `23,3%` / `7,3%` |
| `AV1 idle B` (`v2.5.0`: `mp0`, com DS) | `1,86 ms` (`3,24`) | `0` | `83,6 KB` | **`409,7 KB` (`372`)** | **`10 / 1`** | `0,0%` / `6,3%` |
| `AV1 idle C` (`mp0`, sem DS) | `1,62 ms` (`3,19`) | `0` | `73,3 KB` | **`425,4 KB` (`386`)** | **`5 / 1`** | `0,0%` / `6,3%` |
| `AV1 idle D` (`mp2`, com DS) | `2,27 ms` (`3,14`) | `0` | `64,3 KB` | **`92,1 KB` (`84`)** | `1 / 0` | **`7,7%`** / `7,7%` |
| `HEVC444 idle A` (`v2.4.0`: `mp2`, sem DS) | `2,46 ms` (`3,20`) | `0` | `113,9 KB` | `123,9 KB` (`113`) | `0 / 0` | `21,0%` / `12,0%` |
| `HEVC444 idle B` (`v2.5.0`: `mp0`, com DS) | `2,19 ms` (`2,80`) | `0` | `104,3 KB` | **`189,4 KB` (`172`)** | **`1 / 0`** | `26,7%` / `9,3%` |
| `HEVC444 idle C` (`mp0`, sem DS) | `2,08 ms` (`2,72`) | `0` | `104,1 KB` | **`196,8 KB` (`179`)** | **`1 / 0`** | `23,0%` / `9,3%` |
| `HEVC444 idle D` (`mp2`, com DS) | `2,62 ms` (`3,30`) | `0` | `114,4 KB` | **`116,7 KB` (`106`)** | **`0 / 0`** | **`14,3%`** / `11,7%` |
| `AV1 gpu3d A` (~91% 3D) | `3,43 ms` (`3,92`) | `0` | `67,1 KB` | `79,7 KB` (`73`) | `0 / 0` | `90,7%` / `7,3%` |
| `AV1 gpu3d B` (~91% 3D) | `2,50 ms` (`3,97`) | `0` | `83,6 KB` | **`409,7 KB` (`372`)** | **`10 / 1`** | `90,7%` / `6,0%` |
| `AV1 gpu3d D` (~89% 3D) | `3,58 ms` (`4,68`) | `0` | `64,3 KB` | **`92,1 KB` (`84`)** | `1 / 0` | `89,0%` / `7,3%` |
| `HEVC444 gpu3d A` (~91% 3D) | `3,12 ms` (`4,76`) | `0` | `113,9 KB` | `123,9 KB` (`113`) | `0 / 0` | `91,3%` / `11,3%` |
| `HEVC444 gpu3d B` (~91% 3D) | `2,91 ms` (`4,19`) | `0` | `104,3 KB` | **`189,4 KB` (`172`)** | **`1 / 0`** | `90,7%` / `9,0%` |
| `HEVC444 gpu3d D` (~90% 3D) | `3,26 ms` (`5,46`) | `0` | `114,4 KB` | **`116,7 KB` (`106`)** | **`0 / 0`** | `90,0%` / `11,3%` |

- `invalidate()` (`3/3` ok) e `set_bitrate()` (`2/2` ok, `0,06–0,14 ms`) funcionaram sem erro nos dois modos.
- Log real do serviço no host (`C:\ProgramData\Prisma\compartilhar\servico.log`, `JAEL-RYZEN → JAEL-NOTEBOOK` via ZeroTier `4 ms`):
  - `07:45` (`v2.5.0`, `AV1 29 Mbps`): `1920x1080 @ 60`, `22442 capturados, 11757 codificador`.
  - `07:53` e `09:05` (`v2.5.0`, `HEVC 4:4:4 56,5 Mbps`): em repouso na área de trabalho, `PID 18036` mediu `12,5%–14,3%` no `eng_0_engtype_3D`.

## 3. Explicação dos sintomas e conclusão

- **Medido:** `multiPass = DISABLED` no `P1 ULTRA_LOW_LATENCY` gera picos de **`372–386` pacotes UDP por quadro** no primeiro movimento após tela parada (`AV1`) e **`172–179` pacotes** (`HEVC 4:4:4`), contra `73` e `113` pacotes na `v2.4.0`.
- **Hipótese ligada ao sintoma no cliente (`JAEL-NOTEBOOK` via ZeroTier):** enquanto a tela está parada os quadros P são minúsculos (`~2–5 KB`) e o cliente marca `60 q/s`; ao digitar ou mexer, a rajada de `172–372` pacotes em `10,8 ms` no `Pacer` estoura a fila da VPN/Wi-Fi, dispara perda (`perdidos` sobe), `Nack`/`waiting_key` e corte no `Rate`, fazendo o FPS cair e a digitação engasgar.
- **Resultado adicional medido:** manter `Downscale (Lanczos2)` + restaurar `TWO_PASS_QUARTER_RESOLUTION` (Caso `D`) elimina os picos de rajada (`409,7 → 92,1 KB` em `AV1`; `189,4 → 116,7 KB` em `HEVC 4:4:4`) e **ainda usa menos GPU 3D que `v2.4.0` e `v2.5.0`** (`AV1`: `7,7%` vs `23,3%` `v2.4.0`; `HEVC 4:4:4`: `14,3%` vs `21,0%` `v2.4.0` e `26,7%` `v2.5.0`) porque o `NVENC` analisa a textura já reduzida para `1080p`.

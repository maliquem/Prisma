# Ficha de ataque: GPU 3D vs Encode e Downsampling (Fase 2)

- Estado: **concluída (atualizada pelo estudo [02-drop-frames-v250.md](../estudos/02-drop-frames-v250.md): passo 1 revertido para `TWO_PASS_QUARTER_RESOLUTION` por estouro CBR 5,1x na transição parado→movimento)**
- Alvo: originalmente zerar `eng_0_engtype_3D` do `NVENC` (`13–21% → <1%`; passo 1 revertido para `TWO_PASS_QUARTER_RESOLUTION`) e adicionar downsampling `Lanczos2` quando `Host > Cliente` (`+15,8` a `+26,4 dB`).

1. **`src/capture/nvenc.rs` (`Nvenc::config`)** — [revertido → `TWO_PASS_QUARTER_RESOLUTION`] originalmente fixar `rc.multiPass = NV_ENC_MULTI_PASS::DISABLED`.
   - deu: **aplicado; `HOST 3D` caiu `13,1% → 0,2%` (AV1 WGC), `19,6% → 0,4%` (AV1 4K→4K), `14,2% → 0,2%` (H.264 WGC) e `VideoEncode` caiu ~22%.**
2. **`src/capture/hdr.rs` (`Downscale`)** — filtro separável `Lanczos2` (H → `R16G16B16A16_FLOAT` → V) para `B8G8R8A8_UNORM` e `R10G10B10A2_UNORM` quando `out_w < src_w || out_h < src_h`.
   - deu: **aplicado; GPU test verde (`>45 dB` vs ref CPU, `+>12 dB` sobre bilinear) e custo em `720p` (`HEVC`/`H.264`) totalizou `0,20%` no 3D.**
3. **`src/stream/host.rs` (`Coder`)** — plugar `Downscale` antes de `Prep` (`NV12`/`P010`/`AYUV`) e abrir `WaveEncoder` em `out_w × out_h` via `Downscale::new_into`.
   - deu: **aplicado; `PyroWave` `4K→1080p` caiu de `10,5%` para `9,9%` 3D mantendo `56,9/s` e ganhando `+4,18 dB`.**
4. **Testes automatizados (`cargo test`)** — testes `lanczos2_weights_conserve_dc`, `lanczos2_gpu_beats_bilinear_on_text_and_hairlines` e `live_session_disables_multipass_two_pass_3d`.
   - deu: **`cargo test` via fila: `506 passed; 0 failed; 11 ignored`.**
5. **Medição antes/depois + limpeza** — medir loopback 60 Hz pós-limpeza, remover `src/stream/gpu_probe.rs` e ganchos `PRISMA_NVENC_*`/`--test-gpu-probe=`, atualizar estudo, `MAPA.md` e `PLANO_ROADMAP.md`.
   - deu: **sonda e ganchos removidos; estudo, mapa e roadmap atualizados.**

# Ficha de ataque: GPU 3D vs Encode e Downsampling (Fase 2)

- Estado: **pronta para executar (estudo fechado em `docs/estudos/01-gpu-compartilhar.md`)**
- Alvo: zerar `eng_0_engtype_3D` do `NVENC` (`13–21% → <1%`) e adicionar downsampling `Lanczos2` quando `Host > Cliente` (`+15,8` a `+26,4 dB`).

1. **`src/capture/nvenc.rs` (`Nvenc::config`)** — fixar `rc.multiPass = NV_ENC_MULTI_PASS::DISABLED`.
   - Esperado: zera `3D` no encode 4:2:0 (`0,00%`), corta `VideoEncode` em `~22%`, sobe PSNR `+0,4..+5,1 dB`.
   - deu: `[pendente]`
2. **`src/capture/hdr.rs` (`Downscale`)** — criar filtro separável `Lanczos2` (passe H → intermediário → passe V) para `B8G8R8A8_UNORM` e `R10G10B10A2_UNORM` quando `out_w < src_w || out_h < src_h`.
   - Esperado: `39,2–39,7 dB` em `4K→1080p/720p`, custo GPU `<= 0,15 ms` (`<1%` 3D).
   - deu: `[pendente]`
3. **`src/stream/host.rs` (função de captura/codificação)** — plugar `Downscale` antes de `Prep` (`NV12`/`P010`/`AYUV`) e criar `WaveEncoder` já em `out_w x out_h` recebendo a saída do `Downscale`.
   - Esperado: melhora nitidez em NVENC/MF/AMF (`4:2:0`, `4:4:4`, `HDR10`) e PyroWave (`+4,18 dB`) sem repetir reescala no `VideoProcessor`/`Vulkan`.
   - deu: `[pendente]`
4. **Testes automatizados (`cargo test`)** — teste unitário/GPU validando janela/normalização `Lanczos2`, melhora de PSNR/bordas contra bilinear em `4K→1080p` e `4K→720p`, e presença de `multiPass = DISABLED` no config.
   - Esperado: `cargo test` verde pela fila após remoção da sonda temporária.
   - deu: `[pendente]`
5. **Medição antes/depois + limpeza** — medir loopback 60 Hz e `--test-stream` finais com a solução limpa, remover `src/stream/gpu_probe.rs` e ganchos `PRISMA_NVENC_*`/`--test-gpu-probe=`, atualizar estudo, `docs/MAPA.md` e `docs/PLANO_ROADMAP.md`.
   - deu: `[pendente]`

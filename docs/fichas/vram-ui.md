# Ficha vram-ui (estudo: docs/estudos/04-vram-ui.md)

Meta: 0,0 MB VRAM dedicada na UI (≤ 16,6 ms/quadro em 4K) | hoje: 38–400+ MB VRAM + 238–474 MB RAM driver | ref: PID 7988 (321,1 MB VRAM) e sonda RTX 4070 SUPER 4K | cena: 1920×1230 e 3840×2160 + 25× resize | medir: sonda D2D + `Get-Counter '\GPU Process Memory(*)\Dedicated Usage'`
Conta: 290–400+ MB = 38–135 MB `ID2D1HwndRenderTarget(DEFAULT)` + 150–250 MB vazamento de `Resize()` no driver NVIDIA + ícones/PNGs em VRAM; não explicado 0%
Ganho somado dos passos: -100% VRAM dedicada (→ 0,0 MB) e -320 a -420 MB pico de RAM em resize 4K

1. [ ] Criar `WindowSurface` (`ID2D1DCRenderTarget` software + `CreateDIBSection` + `BitBlt`) em `src/ui/gfx.rs` mantendo `Canvas` inalterado | por que ganha: zera VRAM dedicada (0,0 MB) e elimina vazamento de `Resize()` (-424 MB RAM pico em 4K) | espera: -290 a -400 MB VRAM | testa sem build completo: não | deu:
2. [ ] Trocar `MainWin`, `Picker`, `Find` (`src/app.rs`) e `Overlay` (`src/capture/shot.rs`) para `WindowSurface`, passando `ps.hdc`/`ps.rcPaint` do `BeginPaint` | por que ganha: remove todas as 4 instâncias de `CreateHwndRenderTarget(DEFAULT)` e evita carregar `nvwgf2umx.dll` pela UI | espera: 0,0 MB VRAM em todas as janelas | testa sem build completo: não | deu:
3. [ ] Liberar DIB e `ui.clear_icons()` ao minimizar (`SIZE_MINIMIZED`) com trim de working set (`src/app.rs`, `src/ui/mod.rs`) | por que ganha: zera os 9–32 MB do DIB e PNGs do guia enquanto minimizado | espera: -9 a -60 MB RAM ao minimizar | testa sem build completo: não | deu:
4. [ ] Adicionar teste unitário de `WindowSurface` (resize, bitmap preservado, `release_buffer` + rebind) em `src/ui/gfx.rs` e rodar `cargo test` pela fila | por que ganha: garante zero regressão em resize/ícones/minimizar | espera: 656+ testes verdes | testa sem build completo: não | deu:
5. [ ] Medir VRAM/RAM no `prisma.exe` compilado e validar visualmente via subagente (`Home`, `Monitor`, `Energy`, `Games`, `Palette`, `Equalizer`) | por que ganha: comprova 0,0 MB VRAM e zero artefatos após troca do renderizador | espera: 0,0 MB VRAM + 0 overflows | testa sem build completo: não | deu:

Barreira: tempo de quadro > 16,6 ms em uso real 4K ou artefato com `WS_CLIPCHILDREN`/`EDIT` → parar e voltar ao estudo (`docs/estudos/04-vram-ui.md`)

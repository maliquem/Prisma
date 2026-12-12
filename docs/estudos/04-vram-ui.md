# Estudo 04: VRAM alta (~320–400+ MB) na interface Direct2D do Prisma

- Para que serve: explicar e zerar o consumo de VRAM dedicada da interface do Prisma em 4K.
- Estado: medição concluída; ficha pronta em `docs/fichas/vram-ui.md`.
- Próximo passo: executar passo 1 de `docs/fichas/vram-ui.md` (`WindowSurface` software em `src/ui/gfx.rs`).
- Meta: `0,0 MB` de VRAM dedicada nas janelas de UI (hoje `38–400+ MB` em 4K) mantendo `< 16,6 ms/quadro` (≥ 60 FPS).
- Referência medida na mesma máquina (RTX 4070 SUPER, 3840×2160, 2026-12-11): `prisma.exe` instalado (PID 7988, janela fechada/minimizada, `replay_on=0`) = `321,1 MB` VRAM dedicada (`349,3 MB` GPU committed); processo dev (PID 19352, janela fechada via `WM_DESTROY`) = `0,0 MB` VRAM dedicada.

## 1. Conta da VRAM (medido)

- Causa única na UI: `hwnd_target` (`src/ui/gfx.rs:820`) cria `ID2D1HwndRenderTarget` com `D2D1_RENDER_TARGET_TYPE_DEFAULT` (hardware D3D10.1/NVIDIA).
- A cada `WM_SIZE` (`src/app.rs:5622`), `mw.rt.Resize(...)` em hardware NVIDIA aloca novos sub-heaps em VRAM dedicada e não devolve ao encolher nem ao minimizar (`SIZE_MINIMIZED` pula `Resize` mas mantém `MainWin.rt` vivo).
- Quatro janelas usam `hwnd_target`: `MainWin` (`app.rs:4876`), `Picker` (`app.rs:2895`), `Find` (`app.rs:3444`) e anotação de foto (`capture/shot.rs:755`).
- Os demais overlays (`ui/layered.rs:91`: Widget, Medidor, Radial, Teclado, Avisos) já usam `CreateDCRenderTarget(D2D1_RENDER_TARGET_TYPE_SOFTWARE)` com `0,0 MB` VRAM.
- Subsistema `D3D11CreateDevice` (`capture/mod.rs:52`) custa `9,5 MB` e só vive sob demanda (gravação, replay, compartilhar, shader ativo).

## 2. Medições na RTX 4070 SUPER (3840×2160)

Sondas isoladas (`scratch/vram_probe.ps1`, `vram_stress.ps1`, `vram_leak_probe.ps1`, `vram_dc_probe.ps1`) em janela oculta com 60 cartões + DirectWrite + 12 gradientes lineares/quadro + 25 redimensionamentos (`1920×1230 → 3840×2160`) + retorno a `1920×1230` + fechamento:

| Backend | Início 1920×1230 | 25× Resize até 4K | Volta p/ 1920×1230 | Após fechar | Tempo médio (1920 / 4K) |
|---|---|---|---|---|---|
| `HwndRT DEFAULT` (atual, GPU) | Ded `37,7 MB` · Priv `170 MB` | Ded `289,7 MB` · Priv `567 MB` | Ded `287,3 MB` · Priv `567 MB` | Ded `0,0 MB` · Priv `330 MB` (+238 MB driver) | `2,67 ms` / `0,97 ms` |
| `HwndRT SOFTWARE` (WARP) | Ded `0,0 MB` · Priv `99 MB` | Ded `0,0 MB` · Priv `341 MB` | Ded `0,0 MB` · Priv `342 MB` | Ded `0,0 MB` · Priv `173 MB` (+81 MB WARP) | `3,22 ms` / `2,60 ms` |
| `DCRT SOFTWARE` + `DIBSection` + `BitBlt` | Ded `0,0 MB` · Priv `106 MB` | Ded `0,0 MB` · Priv `143 MB` | Ded `0,0 MB` · Priv `118 MB` | Ded `0,0 MB` · Priv `102 MB` (+9 MB) | `6,22 ms` / `10,86 ms` |

- Observação de soma: `135 MB` (4K sem arrastar) até `290–400+ MB` (com arraste/resizes + DirectWrite + bitmaps de ícones/guia) explica integralmente os `321–400+ MB` vistos pela usuária (sobra não explicada `0%`).
- `GpuComm` residual de `9,0 MB` (1920) / `32,3 MB` (4K) no `DCRT SOFTWARE` é apenas a superfície de composição GDI do DWM para a janela aberta (cai para `0,0 MB` ao fechar ou minimizar).

## 3. Decisões e descartados

- Decidido (2026-12-11): migrar as 4 janelas de UI de `ID2D1HwndRenderTarget(DEFAULT)` para `WindowSurface` (`ID2D1DCRenderTarget` + `D2D1_RENDER_TARGET_TYPE_SOFTWARE` + `CreateDIBSection` + `BitBlt` em `BeginPaint`/`EndPaint`), liberando o buffer DIB e cache `ui.icons` ao minimizar (`SIZE_MINIMIZED`).
- Descartado: manter `HwndRT DEFAULT` só com `Trim()` — ainda consome `106–135 MB` VRAM em 4K e retém `+159–238 MB` de driver NVIDIA em RAM após fechar.
- Descartado: `HwndRT SOFTWARE` (WARP) — apesar de `0,0 MB` VRAM e `2,6 ms` em 4K, vaza `+249 MB` em RAM durante arraste de resize e retém `+81 MB` de `d3d10warp.dll` após fechar.

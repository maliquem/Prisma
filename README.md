<h1><picture><source media="(prefers-color-scheme: dark)" srcset="res/logo.svg"><img src="res/logo-on-light.svg" alt="Prisma" height="64"></picture></h1>

**English** · [Português (Brasil)](README.pt-BR.md) · [Español](README.es.md) · [Русский](README.ru.md) · [简体中文](README.zh-CN.md)

A lightweight utility for Windows 11, written entirely in Rust with its own Direct2D/DirectWrite renderer and no UI framework (**0 MB** of dedicated GPU VRAM, freeing pixel buffers when minimized). It sits in the tray, loads only what is in use and fits in a single `Prisma.exe` (~31 MB, v5.0.0). It replaces Task Manager and brings together the tools that power users and PC gamers usually collect one by one.

**[Download the latest version](https://github.com/maliquem/Prisma/releases/latest)** · **[Guide: every feature explained](docs/guide/GUIDE.md)**

[![Buy Me a Coffee at ko-fi.com](https://ko-fi.com/img/githubbutton_sm.svg)](https://ko-fi.com/maliquem)

![Prisma Hub — Home overview, live health strip, pinned modules, and quick switches](docs/home.png)

## Screenshots

| Monitor & ProBalance | Performance & RAM Optimizer |
| --- | --- |
| ![Monitor with physical core topology and ProBalance](docs/monitor.png) | ![Performance charts and 2-tier RAM/Standby optimizer](docs/perf.png) |
| **Diagnostics (12 Correlations)** | **Command Palette (`Ctrl + K`)** |
| ![Deterministic 4-layer System Diagnostics](docs/diag.png) | ![Ctrl+K Command Palette over Prisma Hub](docs/palette.png) |
| **Meter & Limiter 2.0** | **Floating & Taskbar Widget** |
| ![Meter and Limiter 2.0 game controls](docs/meter.png) | ![Widget styles and 11 telemetry toggles](docs/widget.png) |
| **Surround DTS 5.1 (HDMI/eARC)** | **6-Channel Parametric/Graphic Equalizer** |
| ![Surround DTS Core 5.1 bridge](docs/surround.png) | ![6-channel 5.1/7.1 Equalizer](docs/equalizer.png) |
| **Cloud Backup (Google Drive)** | **Downloads (HTTP/2, Torrent & HLS)** |
| ![Google Drive Cloud Backup status](docs/backup.png) | ![Multi-connection Downloads manager](docs/downloads.png) |

## Getting started

Prisma is one file, `Prisma.exe`. Windows may warn about an unknown publisher the first time, because the binary is not Authenticode-signed (in-app updates use Prisma's own P-256 cryptographic release signature).

On the first open, the welcome screen asks if you want to install, give administrator permission, replace Task Manager, replace the Windows copy (`Ctrl+V` in Explorer folders through the Prisma copy window) and enable **Prisma Shift+Del** (faster permanent deletion in Explorer folders and on the Desktop). The first three come checked, the last two do not, and Windows asks for permission once. The screen also opens the guide, which explains each feature and what it can and can't do. It appears only once, unless you uncheck **Don't show again**.

A second step lists Prisma's features with live search, an active/total counter badge and 4 one-click presets (**Gaming & Performance**, **Productivity & Quiet**, **Full**, **Essential**). Uncheck the ones you won't use: they leave the sidebar and stop running in the background. You can change this later in **Settings**, **Features** tab (with searchable list and **Quick feature profiles**). On the **Export** tab of **Settings**, you can export and selectively import `.prisma-cfg.zip` bundles across 15 features (including extra settings files)—omitting all API keys, tokens and device identities, warning about disabled features, adapting program/game paths automatically on another PC, and offering **1-click Undo** via a local sidecar backup after any import.

- **Portable:** run it from any folder. Settings stay in `PrismaData`, next to the program, and nothing is registered in Windows. With administrator, Windows asks every time it opens.
- **Installed:** Prisma moves to Program Files, gets a Start menu shortcut and appears in the Windows program list. With administrator, it opens without asking. You can also install later, in **Settings**.

The installed version starts with Windows by default, and you can turn that off in **Settings**. The portable version does not start with Windows. Task Manager can be replaced in both, but on the portable version the shortcut stops working if you move or delete the file.

The title bar includes **`Ctrl + K`** quick search (a command palette with up to 5 recent pages, acronym search and quick actions), a live power-plan pill, and buttons for the guide, **News** (`CHANGELOG.md`) and **Report a bug**.

The interface comes in English, Brazilian Portuguese, Spanish, Russian and Simplified Chinese. Prisma starts in your Windows language, and you can change it in **Settings**. The guide and the notes for each version come in English and Portuguese; the other languages show them in English. Text that comes from Windows itself, such as service descriptions and command output, stays in the Windows language.

## Updates

Prisma checks this page once a day. When there is a new version and you open the window, it asks if you want to update. Minimized or in the tray, it does not interrupt you. If you answer Yes, it downloads the file from this page in parts, checks its SHA-256 hash and P-256 release signature, swaps the program and restarts. The check sends no data of yours. Check **Don't show again** in the question, or turn it off in **Settings**, to stop it. In the installed version, Windows asks for permission if Prisma is not running as administrator.

## Features

### System & Monitoring

- **Home & command palette (`Ctrl + K`):** overview hub at the top of the sidebar (with collapsible groups) featuring a live **Health & Alerts Strip** (CPU/GPU `>= 85 °C`, low system drive `< 15 GB`, active game, active **Auto-ducking** count, and deferred DND reminders), customizable **`+ Pin` modules** (pick from 31 enabled modules, 6 defaults), quick-switch toggles, and **Top 3 active game profiles** with engine badges. `Ctrl + K` pins up to 5 recent pages, supports acronym/initials search and exposes 8+ built-in quick actions (Surround DTS 5.1, Optimize, power-plan toggle, Widget, screenshot, config export, data folder, compact sidebar).
- **Monitor & ProBalance:** per-core CPU with **physical core topology bars** (twin SMT sub-bars plus explicit `P`/`E` Intel hybrid and `C0`/`C1` AMD Dual-CCD labels), GPU, RAM, VRAM, disk and network for each program, with icons. Includes **ProBalance automatic background restraint** (throttles background CPU hogs while protecting foreground and unminimized windows, with live active/total containment counters), quick filter pills (`All`, `Apps`, `Background`, `Windows`), row status badges (`Hung`, `Contained`, `Eco`, `Rule`), **Terminate process tree**, and **persistent per-exe rules** (`Priority`, `EcoQoS`, `CPU Sets`). Search by name or PID, click summary cards to open **Performance**, and restart Explorer when the taskbar freezes.
- **Performance & RAM/Standby Optimizer:** 60-second charts for **GPU, CPU, RAM and VRAM** (utilization, core clock, temperature and GPU `3D`, `Compute`, `Copy` and `Video` engines), hottest thread and CPU priority, per-app GPU VRAM budget and session peak, **SMBIOS 3.x** RAM stick details, live **Compressed RAM**, **Hard Faults/s**, **Pagefile %**, **Commit**, **System Cache** and **Paged/NonPaged Pool** readouts, plus CPU temperature via optional open-source **PawnIO** and background sampling. Features a **2-tier async RAM & Standby Optimizer** (`Compact background` without Admin, `Clear Standby light`, and `Clear Standby full`) and an opt-in **Auto Standby Guardian** (`15 s` monitor with `512 MB`/`1 GB`/`2 GB` floor).
- **Disks, Network, DNS, Ping, Firewall & QoS:** NVMe/SATA/USB speed, active time, free space, calibrated SMART health (NVMe without Admin, separating SATA Pre-fail vs Old-age, USB drives) with **NVMe TBW burn rate (`GB/day`) & estimated lifespan**, and 1-click **Optimize (TRIM)** / **Defragment** plus partition tools. Live 1 Hz **Ping, Jitter, Loss & Bufferbloat** monitor (`Stable`, `Local Wi-Fi`, `ISP Route`, `Bufferbloat`) with 60 s RTT sparkline and adapter MTU/gateway/MAC/DNS info; **parallel RFC 1035 DNS Benchmark** (6 presets, `p50`/`max`/reliability) with 1-click **IPv4 + IPv6 + Windows 11 DoH**; and live per-app **Connections, Windows Firewall Block/Unblock** & **Gaming QoS (DSCP 46)** rules.
- **Disk space, Safe Cleaner & Duplicates:** analyzes whole disks via NTFS MFT with clickable **breadcrumbs**, instant filter box, cloud placeholder badges, and logical vs **on-disk allocation** (`alloc`) sizes. Includes a **Safe Storage Cleaner** (5 categories incl. opt-in `Dev Artifacts > 14d` with symlink/junction/cloud guards) and a **3-Stage Duplicate Finder** (`Size → 2×4 KiB → SHA-256 CNG`, `Keep newest`/`oldest`, batch Recycle Bin cleanup). Also opens from Explorer's right-click menu.
- **Startup:** enumerates Run/RunOnce/Startup folders alongside **Task Scheduler Logon Tasks**, flags missing executables as **Ghost** (1-click cleanup), shows `StartupApproved` pause timestamps and signer info, estimates **boot impact** (`Low`/`Medium`/`High`), offers filter pills & impact sorting, and applies reversible **smart startup delay** (`Immediate`, `+15s`, `+30s`, `+60s`).
- **Services:** native `ChangeServiceConfigW` **start-mode editor** (locking `Disabled` on critical system services) with a reversible `Modified` journal and **Restore all**; upstream/downstream **dependency tree** with joint stop/restart confirmation; live `PID`, `RAM`, `CPU` and shared-host count; filter pills (`Auto`, `Manual`, `Disabled`, `Third-party`, `Modified`) and sorting.
- **Uninstall:** detects and runs **6 silent engines** (`MSI`, `Inno`, `WiX`, `Electron`/`Squirrel`, `NSIS`, `InstallShield`), checks locked files via Windows **Restart Manager**, creates **native restore points** (zero PowerShell), includes an **Orphan Hunter** for leftovers of previously removed apps, protects game save folders from auto-selection, filters **Ghost** entries, backs up the registry before edits and provides a direct **`.reg` Vault** button.

### Maintenance, Files & Cloud

- **Search:** live NTFS index across all disks (tab or `Ctrl + Alt + Space` pop-up) with query operators (`ext:`, `type:`, `pasta:`, `size:`, `dm:`, `empty:`, `dupe:`, wildcards, `!exclude`), an **inline calculator & radix/unit converter** (`2+2*3`, `255 in hex`, `16 gb in mib`), expandable **Details Inspector** with streaming **`SHA-256`**, `Copy file` (`Ctrl+Shift+C`), `Open terminal here`, `Copy/Delete with Prisma`, and `>` PowerShell/CMD runner. Optional, off by default.
- **Diagnostics:** deterministic 4-layer local engine (zero AI) with **12 cross-domain root-cause correlations (`C1–C12`)** covering hardware, PCIe link width/speed, calibrated SMART, boot timings, Kernel Pool, Win11 framepacing regressions (Dynamic Lighting, MPO `OverlayMinFPS`, HPET), DPC / 4K–8KHz mouse polling, audio APO/xHCI glitches, NDIS/Wi-Fi/EEE, cross-thermal saturation, WHEA/NTFS/CBS integrity, overlay/hook collisions, and battery wear / `S0ix` drain. Natively parses Windows **`.dmp` minidumps**, includes an opt-in **Anomaly Sentinel** ("Black-Box" `5 s` ring buffer auto-capturing `LiveDiff`), **`~2 s` zero-Admin Active Probes** (DNS + unbuffered 4K disk `p50`/`p95`/`p99`), a **90-run longitudinal health sparkline (`12–100`)**, safe `S1/S2/S3` 1-click undoable fixes, Markdown export, and a separate optional **AI (CLI)** mode (Claude Code, Codex, Gemini CLI, Antigravity `agy` live streaming, Copilot CLI, OpenCode or custom CLI).
- **Windows tweaks:** read-only audit linking to Diagnostics, layered Gaming/Development/Privacy profiles with documented effects only, **Anti-Drift Guardian** detecting tweaks undone by Windows Updates (1-click **Reapply undone**), dedicated **Journal** tab with `Before → After` values, individual Undo and **`.reg` backup export**, instant native Appx enumeration & batched removal, and search/filter pills. Never touches updates, antivirus, UAC, Memory Integrity or virtualization.
- **Tools:** **30 tools in 8 groups** with bilingual symptom search (e.g. blue screen, WMI, white icons), including **Verify & repair WMI**, **Rebuild icon & thumbnail cache**, **Repair Microsoft Store & apps**, and **Battery & power health**. Parses CBS/WinRE/DISM/TRIM/driver/wake-timer outputs into plain-language **smart verdicts**, cancels child trees cleanly via Win32 `JobObject`, supports **IPv6 + DoH** DNS changes, blocks write modes on suspect disks and exports timestamped `.txt` reports.
- **Copies & Prisma Shift+Del:** **Active Queue** tab with live speed sparkline, CPU/disk telemetry, **live bandwidth throttle** (`Unlimited`, `50`/`150`/`300 MB/s`), `Retry errors` and clipboard pre-fill; scheduled or manual **Copy lists** with **Test list** dry-run simulator, `Only changed / newer`, `Skip cloud-only (OneDrive)` and **`.sha256` manifest export**. Optional **Paste with Prisma** (`Ctrl+V` / Explorer menu) and **Prisma Shift+Del** (faster deletion without following symlinks/junctions, refusing system/root/user/Prisma folders, flagging **Plan B `takeown`/`icacls`** runs and pending-reboot **`MoveFileEx`** deletions in the **Deleted** tab).
- **Downloads:** multi-connection and multi-mirror HTTP/2 + `Range` manager with **batch URL range expansion** (`[01-12]`, up to 200 items), inline **`#sha256=`** verification, **`magnet:?` / `.torrent`** support (seeds/peers/upload), native **AES-128 CNG** HLS (`.m3u8`) decryption, 1-click **`yt-dlp`** (verified against official `SHA2-256SUMS`) + **`ffmpeg`** (`.ts → .mp4` `360p`–`4K` / `.mp3`), **Queue Governor** (`1/2/4/8/Unlimited`), post-queue actions (`Notify`, `Suspend PC`), live speed sparkline, and 1-click **Chrome/Edge & Firefox** extension install (`extensions/prisma-dl`, `127.0.0.1:17890` hardened against DNS rebinding, cookies/headers off CLI).
- **Backup (`Prisma Backup`, `Prisma Drive`, `E2EE Vault`, `Snapshots`, `Saves`, `Drive App`, `Torrent`):** Google Drive backup with built-in OAuth (or custom `client.json`), **18× faster** parallel multi-depth folder scanning, **60× faster** deletion-rule simulation, **4× faster** `IFileOperation` Recycle Bin batching, granular **`.tar.lz4` streaming packages** per folder/subfolder/file (`< 0.5 ms` Merkle skip, `AES-256-GCM` E2EE, 1-click restore) plus 1-click **`Compress to .tar.lz4`** and smart extraction in both **Prisma Files** and **Windows Explorer**, incremental `.idx.wal` journal + 50k hash cache, automatic build/cache folder exclusion (`node_modules`, `target`, `.venv`, etc.), upload rate cap (`MB/s`), RAM speed test, Explorer **Upload to Drive**, and two-way sync. Adds **Prisma Drive (`cfapi` on-demand streaming)** with `4 MiB` RAM hydration, per-folder **E2EE Vault (`AES-256-GCM` + `PBKDF2-SHA256`)** with recovery key export/import, **zero-download Drive SHA-256 Audit**, up to **60 temporal Snapshots** per folder (streaming SHA-256 & junction-safe restore preserving OneDrive), **`backup.pack`** direct pipe upload (GameTranslation, >4 GB safe without re-zipping), **Saves** tab (PC/emulators/Steam Cloud), read-only **Drive App (`DriveFS`)** tab, and **Torrent → Drive** sub-tab (local qBittorrent WebUI, 50k+ virtualized tree, 100 GB sliding window, 750 GB/day auto-pause, reboot auto-resume).
- **Safe updates (in testing):** community-checked verdicts for NVIDIA drivers and Windows updates via Gemini, DeepSeek, Claude or ChatGPT (keys stored in Windows Credential Manager or DPAPI, never plaintext `config.ini`), **offline-first WUA filtering** (`Main`/`All`), non-NVIDIA GPU driver readout, an **interactive `winget` updater** (Pin/Unpin & batch update), 1-click API key **Test**, **Search now** override, and persistent **Verdict History**.
- **Optimize:** suggests what to close and always asks, respecting never-close / always-close lists, with **live active audio / media protection** badges, **Windows 11 EcoQoS (`Efficiency Mode`)** batch & per-process throttling without closing apps, **1-click Session Restore** (`Reopen last closed`), and lifetime reclaimed RAM stats.
- **Energy:** switches automatically between **Prisma Rest** and **Prisma Gaming** (AC + DC, Modern Standby `S0ix`, AMD X3D Dual-CCD), adding **Thermal Guardian** (`75–95 °C` soft boost), **Battery auto-eco**, **Alt+Tab Game Mode hold** (`15–300 s`), 2-hour timeline, and a full **Plan Editor** with filters (`All`, `AC ≠ DC`, `Essentials`), AC/DC diff highlights, hidden settings, and 1-click `.pow` backup restore.

### Games & Display

- **Games:** unified hub with **6-store discovery** + manual scan, automatic API/anti-cheat/engine detection (Unreal 4/5, Unity, Source 2, RE Engine, Frostbite, Creation, Godot), 1-click reversible **Quick Profiles** (`Competitive`, `Campaign`, `Portable`), 4 detail sub-tabs, **5-session performance history** with trend & dominant cause, `Copy settings from…`, **Engine Advisor & Optimizer** (opt-in reversible UE4/5 `Engine.ini` + placebo cleaner + `AllowTearing` + `GameUserSettings.ini` conflict warning + `Copy Steam option`, Unity `boot.config` + `50 Hz` physics + `Gfx Jobs`, offline DXVK/DXVK-GPLAsync blocked on anti-cheat), anti-cheat-safe **CPU Sets**, and **Ask AI** with PCGamingWiki fallback.
- **Meter & Limiter 2.0:** compact bar (live preview, `16` items in 4 groups) and full panel with safety lock; **PresentMon v2** ETW telemetry (`CPU Busy`, `GPU Busy`, `Bottleneck`, `Display Latency`, `Anim Error`, `FG Nx`); zero-AI **Stutter Radar** + **`engasgos.csv`** data logging; multi-mode **Limiter 2.0** (`Predictive Zero-Queue`, `Front-Edge` non-VRR default, `Async` VRR, `Reflex`, **AMD Anti-Lag 2**, **Intel XeLL**, `Latent Sync`, `MWAITX`/`TPAUSE`), **`0.001 FPS` fractional Hz presets** (`VRR Ideal`, `÷2`, `÷3`, `÷4`), `±µs` jitter badge, statistical Auto cap, **Silence / Efficiency (`W/FPS`)** mode, **Background eco (`30 FPS` / `15 FPS` minimized)**, **60 s A/B Comparator** (Mann-Whitney U & Cliff's delta), and **Swapchain Upgrade**.
- **Fullscreenizer:** borderless fullscreen (aspect, stretch or integer scale) with optional upscaling (FSR, NIS, Lanczos, xBR, ScaleFX) + shader parameter tuning, a **Display & Hz Center** (15 s revert modal, 1-click boost to max Hz, max Hz on game launch, `60 Hz` on battery), and **cursor clip**.
- **HDR (in testing):** 3 sub-tabs + 4-KPI strip, **ACM (Win11 24H2+)** & `CTA-861.3` readout, **Dual Profile (`SDR Work ↔ HDR Game`)** auto ICC switcher, **`HDR 10x Engine · Oklab / BT.2020`** (`4-tap Debanding + IGN`, `Dynamic Auto-Knee`, **`OLED Anti-ABL`** `80–600 nits`, `FSE → Flip` promotion, `Toe` `0–5 nits`, `me3` mods folder), **live in-game inspector** (`Nits Map`, `BT.2020 Gamut`, `Split`) & `MaxCLL/FALL` in `Ctrl+Alt+I`, and direct **Open with HDR** (excluding anti-cheat games).
- **NVIDIA driver:** live **NVML telemetry strip** (P-State, PCIe Gen/Width, Resizable BAR, Throttle reasons, clocks, temp, W, VRAM), **4 reversible presets** (`Competitive`, `DLSS 4 Transformer`, `OLED / G-SYNC Anti-Flicker`, `Quiet / Efficiency`), `.json` profile export/import, `Changed only` filter, `vrrFrameSplitBehavior` (G-SYNC LFC), automatic `.nvdrs` backup, and **Shader Cache scanner & cleaner** (`DXCache`, `GLCache`, `NV_Cache`, `D3DSCache`, Steam).
- **Capture & Replay:** annotated screenshots (**PNG / JPEG 92% / WebP**, auto-copy, **Redo** & **pixelated redaction**, **1-click Print Screen unlock**, **Recent Captures** list) and SDR/HDR10 video recording (AV1/HEVC/H.264) with **Pause/Resume**, live encoder badge, MB/min estimator, system or per-window audio, and in-memory Replay.
- **Share screen (in testing):** account-free end-to-end encrypted (`iroh`) remote access & co-op via short code or `prismashare.github.io`, live **Connected (N)** room tab, **per-guest presets**, `Ctrl+Alt+Shift+Q` panic disconnect, NVML clock lock during streaming, 1–4 viewers, call-app mute, 2 s turn-based KBM handoff, up to 4 virtual Xbox controllers (ViGEmBus/VIIPER), HDR10 4:4:4 (PyroWave LAN/VPN, AV1/HEVC/H.264 + Reed-Solomon FEC + Opus), **RTX/Intel Super-Resolution**, 5-scope immersive mode, relative game mouse, local cursor, G-SYNC/FreeSync pacing, **detailed latency HUD & poor-connection alert**, **3-PC KVM** side-by-side, fixed UDP port + UPnP/NAT-PMP/PCP, Wake on LAN, optional Virtual Display, viewer mic (VB-CABLE), visible Prisma overlays (no black rectangles), and P2P **Files** tab (`BLAKE3`, resume, Explorer share).
- **Shaders (in testing):** RetroArch `.slangp` filters overlay or DX9–12/OpenGL/Vulkan 32/64-bit injection, searchable **Game Profiles** with filter pills, **4 one-click packs** (`Classic CRT`, `Crisp Pixel Art`, `3D Sharpness`, `VHS/NTSC`), **Favorites/Recents**, **A/B split compare** (2D scene, color bars, custom image), input resolution scaling, record/stream with shader, clone & `.slangp` export.

### Input & Sound

- **Sound, Equalizer, Delay, Microphone & Surround DTS 5.1:**
  - **Programs:** live search & filter pills, per-app volume, output/input routing and **EQ**, disconnected-device recovery, keep-awake (`pure silence` vs `inaudible`), media-key modifier (`2%/5%/10%` step + OSD).
  - **Equalizer:** **24-band parametric** (10 filter types incl. 6 dB/oct, Notch, Band-pass, All-pass) or **10/15/31-band graphic**, Auto-Preamp, Limiter, `20 Hz–20 kHz` protection cut, A/B bypass, **ISO-226 loudness**, binaural **Crossfeed** (`280 µs`), **LR4 24 dB/oct Bass Mgmt → LFE** (`60/80/100/120 Hz`), `-18 dBFS` pink-noise test, compatible with Equalizer APO/Peace/AutoEQ/REW (clean silent-buffer tail draining).
  - **Delay (Latency):** 4 KPIs (`Bus`, `Windows Engine`, `Format`, `Effects/Spatial`), APO/EDID latency, 3 meters (`PC Queue`, `Acoustic Chirp + Mic`, `Visual Flash + Click`), 4 s **Glitch/Pop Detector** (`DATA_DISCONTINUITY`, QPC p99), and admin-free `IAudioClient3` low-latency game keeper.
  - **Microphone Studio:** live `-60..0 dB` meter & clip alert, BT HFP warning + 1-click fix, **3 s RAM voice test**, **Sidetone** (`10–100%`), **Auto-Ducking** (`10–80%` + restore), and live **who-is-using-mic** privacy mute/reveal.
  - **Surround DTS 5.1 (`Sound > Surround`):** pure-Rust low-latency (`10.67 ms`, `1509.75 kbps`, `FILTS=0`) DTS Core 5.1 bridge straight to exclusive HDMI/eARC over direct `CABLE Input` loopback, 1-click VB-CABLE 7.1 setup, **live 6-channel 5.1 Equalizer** before DTS (bypassing Windows Spatial Audio/SysFx), `7.1 → 5.1` rear fold-down (`-6..0 dB`), auto-start toggle, live `DMA · Ring · Enc · U/T` telemetry, 8-button speaker & 25 ms A/V sync test bar, and **5-layer default output restoration**.
- **Controllers (in testing):** 5-tab layout supporting DualSense, DualShock 4, Xbox, DirectInput (sticks/wheels), 8BitDo (D mode), Switch Pro, and native **Steam Input** HID (**Steam Controller**, **Steam Deck**, **HORI HORIPAD for Steam**). Speaker battery alerts (Opus/SBC), audio haptics, **live stick curve visualizer** (`Linear`/`Soft`/`Strong`, **anti-deadzone** `0–25%`), **4 DualSense trigger presets** (`Bow`, `Tactical Trigger`, `Machine Gun`, `ABS Brake`) + 2-stage **Hair trigger**, **13 s stick/trigger auto-calibration** (circularity + suggested deadzone), `60 ms` switch-bounce & back-button test, polling `p99` jitter, **Merge all controllers into one Xbox**, Accessible one-hand wizard, profile bundle copy/paste, 64-slot / 16-slot dual-ring radial menu, circular keyboard, gyro/touchpad/flick stick, light bar, DSX UDP (6969), VIIPER, HidHide.
- **Shortcuts:** 3 tabs (`Programs`, `Prisma Functions` with O(1) conflict check, `Macros & Snippets`), per-app CLI args/working dir/window state/**Quake toggle**, live recorded keyboard macros, up to 16 **Safe Text Snippets** (`{{data}}`/`{{hora}}`/`{{area_transferencia}}`), accidental Win-key blocker (non-anti-cheat), fail-closed anti-cheat guard, **`.md` cheatsheet & `.json` backup export**.

### Prisma, Integration & Privacy

- **Reminders:** custom types, importance, recurrence, snooze, configurable history (10–200), **natural-language quick-add**, `+5m`/`+15m`/`+25m Pomodoro`/`+1h` timers, **`.ics` export/import**, 4 floating styles (with FSE/DND deferral + flush pill) & 4 WASAPI tones, safe `http`/`https` & exe triggers, **Telegram** bot (1-click Chat ID discovery, Credential Manager token), Google Drive and real-time P2P (`iroh`) sync.
- **Prisma Shell (Public Beta):** optional Direct2D desktop shell suite (**Prisma Bar**, **Start Menu**, dual-pane **Prisma Files**, `Win+A` **Control Center**, **Calendar**, **HDR10/Video Wallpaper** with `0.0%` GPU occlusion pause, **Snap Layouts**, and `Win+*` suite) with 6 live OKLCH material presets (`< 2 ms` IPC sync) and 3 **Progressive Adoption Levels**: safe **Level 1 Companion** is active by default without altering your Windows 11 taskbar or desktop, while **Level 2** (15-minute Safe Test Mode with auto-revert) and **Level 3** (Pure Mode without `explorer.exe`) are opt-in and always provide **1-click Revert to Explorer**.
- **Widget:** 4 styles (Pill pinned to Windows 11 taskbar clock/left side, Thin bars, Rings, Instrument), **Ghost click-through mode**, **hover auto-dodge** (~22% fade), **magnetic edge snap**, opacity presets (`100/85/70/50%`), **11 telemetry toggles** (incl. Network & Battery), and click-to-open quick panel.
- **Prisma Launcher (`prisma-link`):** private per-user SID-restricted named pipe driving meter, power plan, borderless window, volume, launching with HDR, NVIDIA options, capture, replay, temporary screen-share invites, targeted P2P files, cloud save slots (`backup.pack`), controller profiles and store libraries.
- **Force close & Replace Task Manager:** configurable Force close (`Alt+F4` default) kills hung focused apps by PID without affecting desktop/taskbar/Windows processes; one click makes `Ctrl+Shift+Esc` open Prisma (restored on uninstall).
- **Report a bug & Crash report:** direct in-app **GitHub device-auth submission** or pre-filled browser form with zero personal leaks (auto-scrubs username, PC name, paths, profiles), **sanitization preview**, auto-saved drafts, screenshot capture with **pixelated redaction & Undo**, sanitized local `.zip` export, **1-click Self-test**, and hardened MDMP crash reporting.
- **Security hardening:** Win32 per-SID DACLs on private files, shared memory, wakeup events and pipes; AI/OAuth/Telegram/qBittorrent secrets stored strictly in Windows Credential Manager or DPAPI; streaming `SHA-256` & junction-safe Snapshot restores; `SHA2-256SUMS` verification for `yt-dlp`; DNS-rebinding-hardened local Downloads bridge.

Actions that change something ask for confirmation in a pop-up, every list has a draggable scroll bar, and the Default button on each page puts its options back.

## Default shortcuts

All of them can be changed in the program. If the new combination already belongs to another Prisma function, it says which one and on which page, and asks whether to swap; Yes removes it from there. If another program already uses it, it says so and offers to pick another. A middle click on a key field clears it.

| Action | Shortcut |
| --- | --- |
| Command palette (inside Prisma) | Ctrl + K |
| Search files and commands | Ctrl + Alt + Space |
| Fullscreenizer | Ctrl + Alt + F |
| Prisma HDR in-game menu | Ctrl + Alt + I |
| Shaders on / off | Ctrl + Alt + H |
| Shaders in-game menu | Ctrl + Alt + M |
| Shaders next profile | Ctrl + Alt + D |
| Shaders compare (hold) | Ctrl + Alt + C |
| Focused program volume | Ctrl + volume and mute keys |
| Widget | Ctrl + Alt + W |
| Optimize | Ctrl + Alt + O |
| Area photo | Ctrl + Alt + P (Print Screen works too, if you set it) |
| Show compact meter | Ctrl + Alt + 1 |
| Show full meter | Ctrl + Alt + 2 |
| Hide meter | Ctrl + Alt + 0 |
| Meter controls | Ctrl + Alt + 5 |
| Limiter mode (Automatic, Manual, Off) | Ctrl + Alt + 3 |
| Raise or lower the limit | Ctrl + Alt + ↑ or ↓ |
| Start or stop the data log | Ctrl + Alt + 4 |
| Full screen photo | Ctrl + Alt + A |
| Photo of the monitor under the mouse | Ctrl + Alt + K |
| Focused window photo | Ctrl + Alt + J |
| Record Window and stop | Ctrl + Alt + R |
| Record Screen and stop | Ctrl + Alt + T |
| Save replay | Ctrl + Alt + B |
| Share screen panic disconnect | Ctrl + Alt + Shift + Q |

On a photo: Enter or Ctrl + C copies, Ctrl + S saves, Ctrl + Z undoes and Esc cancels. Hover a button to see what it does and its key. Pinned photo: drag to move, right-click closes.

## Limits

- A game in exclusive fullscreen must be in windowed mode before using Fullscreenizer.
- Shaders do not apply to games with anti-cheat or in exclusive fullscreen (use a borderless window or Fullscreenizer), an HDR monitor is converted to SDR before the filter, and injection mode covers DX9 to 12, OpenGL and Vulkan, in 32 and 64 bits; it is a separate download from the Shaders page (signed, same version as Prisma).
- Do not use injection in online games. Anti-cheat detection recognizes known files and titles, and finding nothing does not prove a game has none. You can choose Driver as the method for any game in the Meter page (and **CPU Sets** works without injection).
- Limiter 2.0 paces DirectX 9–12, OpenGL and Vulkan games live when injection is allowed; when Driver mode is chosen (or anti-cheat is detected), the NVIDIA driver limit applies on reopening.
- CPU temperature works when the optional open-source **PawnIO** driver is installed from Meter or Performance; CPU electrical power draw in watts is not read.
- Profiles do not promise FPS. The value is privacy and less noise.
- Removed apps come back through the Store, and that can fail.
- The health grade is an indicator, not a guarantee: a disk can fail without warning.
- NVMe SMART health works without administrator rights; live SATA/USB SMART, the network column and fast NTFS reading need Prisma as administrator.
- Everything Prisma changes in the system is recorded in `acoes.log`, in its data folder (alongside the reversible Tweaks, Diagnostics, Services and Engine Optimizer journals).
- H.264 has no 10-bit mode: recording HDR10 uses HEVC instead.
- Protected content, such as Netflix, comes out black in captures.
- Share screen is in testing. Without a direct path or VPN, the connection goes through n0's public relays (encrypted end to end). The short code stays for the chosen time on three public name relays (`dns.iroh.link`, `relay.pkarr.org` and `pkarr.pubky.org`), signed and without anything that identifies you; if none answers, the long invite works without them. The viewer's microphone is sent only if the host installs optional VB-CABLE on the Network tab.

## Requirements

64-bit Windows 11.

- Recording video needs a video encoder on the GPU (NVIDIA, AMD or Intel) and, on Windows N editions, the Media Feature Pack. Without it, only recording is unavailable.
- GPU temperature depends on the NVIDIA driver. The other readings work on any card.

## Building

```bash
cargo build --release
```

Needs Rust (with the `i686-pc-windows-msvc` target for the 32-bit shader helper), CMake and the Visual Studio Build Tools.

## Third-party software

Prisma uses open-source libraries, unmodified:

- [iroh and iroh-dns](https://github.com/n0-computer/iroh) (MIT or Apache-2.0), which traverses NAT and, without a direct path, relays the connection through n0's public relays, always end-to-end encrypted.
- [attohttpc](https://github.com/sbstp/attohttpc) (MPL-2.0), used by iroh to open router ports via UPnP. The source code is at the link.
- [librashader](https://github.com/SnowflakePowered/librashader) (MPL-2.0), the engine that compiles and runs RetroArch `.slangp` shader chains.
- [PyroWave](https://github.com/Themaister/pyrowave) (MIT), an experimental codec for the local network. Its library (with Granite, volk and the Vulkan headers, all MIT) comes inside Prisma and is written to disk with its license only when the codec is used.
- [PawnIO modules](https://github.com/namazso/PawnIO.Modules) (LGPL-2.1), AMDFamily17 and IntelMSR, which run inside the PawnIO driver to read the CPU temperature. Prisma talks to the driver only through its control interface; the driver is installed separately, from its official installer. License and source in `res/pawnio/LEIAME.txt`.
- [tokio](https://github.com/tokio-rs/tokio) (MIT), [blake3](https://github.com/BLAKE3-team/BLAKE3) (CC0-1.0 or Apache-2.0), [reed-solomon-simd](https://github.com/AndersTrier/reed-solomon-simd) (MIT, video FEC), [opus-head-sys / libopus](https://opus-codec.org/) (BSD) and [nanoaudio-sbc](https://crates.io/crates/nanoaudio-sbc) (MIT, Bluetooth controller speaker audio), [miniz_oxide](https://github.com/Frommi/miniz_oxide) (MIT or Apache-2.0), [data-encoding](https://github.com/ia0/data-encoding) (MIT), [mini-nvcodec and mini-cuda](https://github.com/AdrianEddy/wgpu-interop) (MIT or Apache-2.0), [vigem-client](https://github.com/CasualX/vigem-client) (MIT), [viiper-client](https://github.com/Alia5/VIIPER) (MIT), [url](https://github.com/servo/rust-url) (MIT or Apache-2.0) and [webpki-roots](https://github.com/rustls/webpki-roots) (CDLA-Permissive-2.0).

The list of settings on the NVIDIA driver page was studied from [NVIDIA Profile Inspector](https://github.com/Orbmu2k/nvidiaProfileInspector) (MIT, Orbmu2k and contributors): setting ids and values only, no code.

Optional external tools are not bundled with Prisma and are downloaded from their official sources only when you ask on the corresponding page: **ViGEmBus**, **HidHide** (MIT, Nefarius) and **VIIPER** on the Controllers tab; **Virtual Display Driver / NefCon** and **VB-CABLE** (VB-Audio, donationware: professional use needs paid licenses) on the Share screen Network tab and Sound > Surround; **DXVK / DXVK-GPLAsync** in the Games tab Engine Optimizer; and **yt-dlp** (Unlicense, verified via `SHA2-256SUMS`) on the Downloads tab (which also uses `ffmpeg` from `PATH` or `tools` when present).

## License

[PolyForm Noncommercial 1.0.0](LICENSE). You can use, change and share Prisma for any noncommercial purpose. Selling it or using it commercially needs separate permission from the author.

## Publishing a version

1. Update `version` in `Cargo.toml` (and `Cargo.lock`), add the bilingual section to `CHANGELOG.md`, and update all 5 `README*.md` files, `docs/MAPA.md`, and both guides in `docs/guide`. The program uses `CHANGELOG.md` and the guides directly.
2. Commit and push a tag such as `v5.0.0`.

GitHub then builds `Prisma.exe` and creates the release as a draft.

3. On the PC that holds the update key, check out the tag and run `tools/publish.ps1 -Version 5.0.0`. It runs all crate tests, builds again with the embedded Google Drive OAuth client, signs `Prisma.exe` and `Prisma-injecao.zip` with the key from `tools/update-key.ps1`, replaces the draft files and publishes. Every copy of Prisma then offers the update.

Prisma refuses an update without that signature, so access to the GitHub account alone cannot ship a version. The private key never goes to git or GitHub: it lives in `%LOCALAPPDATA%\PrismaRelease`, encrypted by Windows for that account. Keep a backup made with `tools/update-key.ps1 -Backup`; without the key, installed copies can no longer update on their own.

<h1><picture><source media="(prefers-color-scheme: dark)" srcset="res/logo.svg"><img src="res/logo-on-light.svg" alt="Prisma" height="64"></picture></h1>

**English** · [Português (Brasil)](README.pt-BR.md) · [Español](README.es.md) · [Русский](README.ru.md) · [简体中文](README.zh-CN.md)

A lightweight utility for Windows 11, written entirely in Rust with its own Direct2D/DirectWrite renderer and no UI framework (0 MB of dedicated GPU VRAM, freeing pixel buffers when minimized). It sits in the tray, loads only what is in use and fits in a single `Prisma.exe`. It replaces Task Manager and brings together the tools that power users and PC gamers usually collect one by one.

**[Download the latest version](https://github.com/maliquem/Prisma/releases/latest)** · **[Guide: every feature explained](docs/guide/GUIDE.md)**

[![Buy Me a Coffee at ko-fi.com](https://ko-fi.com/img/githubbutton_sm.svg)](https://ko-fi.com/maliquem)

![Prisma widget styles](docs/widget.png)

## Getting started

Prisma is one file, `Prisma.exe`. Windows may warn about an unknown publisher the first time, because the binary is not Authenticode-signed (in-app updates use Prisma's own cryptographic release signature).

On the first open, the welcome screen asks if you want to install, give administrator permission, replace Task Manager, replace the Windows copy (Ctrl+V in Explorer folders through the Prisma copy window) and enable **Prisma Shift+Del** (faster permanent deletion in Explorer folders and on the Desktop). The first three come checked, the last two do not, and Windows asks for permission once. The screen also opens the guide, which explains each feature and what it can and can't do. It appears only once, unless you uncheck **Don't show again**.

A second step lists Prisma's features with what each one does, all on. Uncheck the ones you won't use: they leave the sidebar and stop running in the background. You can change this later in **Settings**, **Features** tab (including **Quick feature profiles**). On the **Export** tab of **Settings**, you can also export and selectively import `.prisma-cfg.zip` bundles across 15 features (including extra settings files)—omitting all API keys, tokens and device identities, warning about disabled features, adapting program/game paths automatically on another PC, and offering **1-click Undo** after any import.

- **Portable:** run it from any folder. Settings stay in `PrismaData`, next to the program, and nothing is registered in Windows. With administrator, Windows asks every time it opens.
- **Installed:** Prisma moves to Program Files, gets a Start menu shortcut and appears in the Windows program list. With administrator, it opens without asking. You can also install later, in **Settings**.

The installed version starts with Windows by default, and you can turn that off in **Settings**. The portable version does not start with Windows. Task Manager can be replaced in both, but on the portable version the shortcut stops working if you move or delete the file.

The title bar includes **`Ctrl + K`** quick search (a command palette to jump to any page, setting or action), a live power-plan pill, and buttons for the guide and **Report a bug**.

The interface comes in English, Brazilian Portuguese, Spanish, Russian and Simplified Chinese. Prisma starts in your Windows language, and you can change it in **Settings**. The guide and the notes for each version come in English and Portuguese; the other languages show them in English. Text that comes from Windows itself, such as service descriptions and command output, stays in the Windows language.

## Updates

Prisma checks this page once a day. When there is a new version and you open the window, it asks if you want to update. Minimized or in the tray, it does not interrupt you. If you answer Yes, it downloads the file from this page in parts, checks its SHA-256 hash and release signature, swaps the program and restarts. The check sends no data of yours. Check **Don't show again** in the question, or turn it off in **Settings**, to stop it. In the installed version, Windows asks for permission if Prisma is not running as administrator.

## Features

- **Home & command palette (`Ctrl + K`):** overview hub at the top of the sidebar (with collapsible groups) showing live PC status KPIs, active features and quick actions; `Ctrl + K` surfaces recent pages and searches pages, settings and quick actions from anywhere in Prisma.
- **Monitor:** per-core CPU, GPU, RAM, VRAM, disk and network for each program, with icons. Right-click a program to end the task, go to details, open the file location, search online or see its properties. The Details tab lists every process with its PID. Search by name or PID, sort by name with apps on top (like Task Manager), click the CPU/GPU/RAM/VRAM summary cards to open **Performance**, and restart Explorer when the taskbar freezes.
- **Performance:** dedicated page below Monitor with 60-second charts for **GPU, CPU, RAM and VRAM** (utilization, core clock, temperature and GPU `3D`, `Compute`, `Copy` and `Video` engines), hottest thread and CPU priority, per-app GPU VRAM budget and session peak, SMBIOS RAM stick details (type, speed, slots), CPU temperature via the optional open-source **PawnIO** driver, and an option to keep sampling while the window is closed.
- **Disks and networks:** speed, active time and free space for each disk, plus a calibrated SMART health grade (Good, Warning, At risk)—reading NVMe health even without administrator rights, separating SATA Pre-fail vs Old-age attributes, and supporting USB drives. Each network shows speed, address and total transferred.
- **Disk space:** analyzes a whole disk by reading the NTFS table, with folders, largest files, file types and a visual map. Updates just the open folder, lists every file of a type largest first and deletes them permanently (several at once, with a warning). Opens in Explorer and, as administrator, sends files to the Recycle Bin. Disk space and Search can also open on a folder from Explorer's right-click menu (option in Settings, installed version).
- **Search:** finds files and folders by name on all disks as you type, from the tab or from a pop-up on Ctrl + Alt + Space. As administrator, the index comes from the NTFS table in seconds and follows every change live. Installed programs come first, questions go to the browser or an installed AI, and `>` runs PowerShell or CMD commands with suggestions. Optional, off by default.
- **Startup:** turns on, turns off, adds and removes what opens with Windows, and shows who signed each program. Sorts by name, enabled or disabled.
- **Services:** description, start, stop and restart. Right-click a service for start, stop, restart and properties, which opens its own Windows properties window.
- **Uninstall:** removes in batches, creates a restore point and looks for leftovers, then tells you what was deleted. Sorts by name, date or size. Only exact name matches come selected, similar names appear for you to review, folders go to the Recycle Bin and the registry gets a backup first.
- **Force close:** a configurable shortcut, Alt+F4 by default, ends the focused program by PID at once, even when it is frozen in fullscreen. Unsaved work is lost. The desktop, the taskbar and Windows processes keep the normal Alt+F4 behavior.
- **Replace Task Manager:** a button in Settings makes Ctrl+Shift+Esc open Prisma, and another gives it back. Uninstalling also gives Task Manager back.
- **Paste with Prisma:** an option in Settings, off by default, that adds to the right-click menu of Explorer folders (under **Show more options**) a paste with progress, pause, speed, elapsed and remaining time, CPU and disk use, SHA-256 check at the end, one choice for every file that already exists (skip, replace or keep both) and the list of what failed, without stopping the rest. It checks free space before starting. Drag and drop stay with Windows. Ctrl+V stays too, unless you turn on the Ctrl+V option.
- **Windows tweaks:** first a read-only audit linking to full Diagnostics, then layered Gaming, Development and Privacy profiles with documented effects only. The Left out tab explains what was excluded and why. Each change records the previous value, and Undo only restores what nobody touched afterwards. No profile touches updates, antivirus, UAC, Memory Integrity or virtualization. **Show log** displays every change, before and after.
- **Tools:** Windows repair (DISM, then SFC), crash history, Windows Update reset, disk check, network, DNS, cleanup, winget, diagnostics and advanced restart. On a suspect disk, modes that write are blocked. Each tool keeps its own step-by-step log, with the exact command, its output, errors and the time of each step.
- **Diagnostics:** deterministic 4-layer local engine (zero AI) scanning hardware, GPU PCIe link width and speed, calibrated SMART disk health (distinguishing TBW wear and bus resets from active physical failure), boot timings, Kernel Pool, Windows 11 framepacing regressions (Dynamic Lighting, MPO `OverlayMinFPS`, HPET), DPC / 4K–8KHz mouse polling and network EEE. Includes safe `S1/S2/S3` fixes reversible in 1 click via the journal, **Live Symptom** capture with `Before → After` comparisons, Markdown report export, and an optional separate **AI (CLI)** mode that investigates findings in read-only mode via local CLIs (Claude Code, Codex, Gemini CLI, Antigravity `agy` with live streaming, GitHub Copilot CLI, OpenCode or a custom CLI), with optional username/PC redaction, command safety guardrails, and opt-in Administrator execution with an optional Windows Restore Point.
- **Copies & Prisma Shift+Del:** sidebar page with copy **History**, scheduled or manual **Copy lists** (running with standard user privileges even when Prisma is elevated, with hash checks and move mode) and a **Deleted** tab. **Prisma Shift+Del** (optional, off by default) replaces Shift+Del in Explorer folders and on the Desktop to delete large trees much faster than Windows: it always asks first (`Enter` confirms, `Esc` cancels), bypasses stubborn permissions as administrator without following symlinks or junctions, refuses drive roots and system/user/Prisma folders, and logs the last 500 deletions in the **Deleted** tab.
- **Safe updates (in testing):** warns when an NVIDIA driver or a Windows update comes out, waits for reports from people who already installed it, and gives a verdict: install or wait. Windows updates can be blocked, unblocked or installed as you choose, always with administrator permission. The search uses Gemini, DeepSeek, Claude or ChatGPT, alone or together, storing API keys in Windows Credential Manager (or DPAPI-encrypted storage in portable mode), never in plaintext `config.ini`.
- **Optimize:** suggests what to close and always asks. The never-close list is respected, the always-close list closes those programs, and automatic detection suggests names for both. The question when a game opens comes off and can be turned on in Power.
- **Games:** each game's settings from the other tabs in one place (FPS meter and Limiter 2.0, engine optimizer, power and CPU cores, HDR, sound, controller, shader, Fullscreenizer and NVIDIA driver), saved to the same profile each tab uses, with **Reset to default** per function. Automatically detects the graphics API, anti-cheat and game engine (Unreal 4/5, Unity, Source 2, RE Engine, Frostbite, Creation and Godot). Includes **Engine Advisor & Optimizer** (100% opt-in and reversible: surgical `Engine.ini` tuning and placebo cleaner for UE4/5, Unity `boot.config`, 1-click offline DXVK/DXVK-GPLAsync blocked on anti-cheat games, and `Before → After` metrics), anti-cheat-safe **CPU Sets** (`SetProcessDefaultCpuSets` for Intel P/E hybrid and AMD Dual-CCD CPUs), and **Ask AI** using any configured AI key (Gemini, DeepSeek, Claude or ChatGPT) with automatic fallback to look up the exe, APIs, anti-cheat and native HDR from PCGamingWiki.
- **Meter:** compact bar and full panel over the game via shortcut, plus a clickable compact game list and **Options guide** card on the page. Measures FPS, 1% and 0.1% lows, frame time, PresentMon-grade ETW telemetry (`display_ms`, `iflip_drops`), live zero-AI **Stutter Radar**, CPU, GPU, VRAM, RAM, temperatures (CPU via optional **PawnIO**) and power plan. Features **Limiter 2.0** multi-mode pacing (`Front-Edge` default for non-VRR screens, `Async` for VRR, `Reflex`, `Latent Sync`, `MWAITX`/`TPAUSE` hardware wait), **Dynamic** cap with VRR/OLED floor and **FG Guard**, **Swapchain Upgrade**, and live pacing across DirectX 9–12, OpenGL and Vulkan (falling back to the NVIDIA driver limit on anti-cheat or failure). Opens the in-game shader and Prisma HDR menus showing their GPU cost, picks per-game DLSS profiles, Auto HDR and power plans, and turns on Windows HDR automatically. Needs Prisma running as administrator; in exclusive fullscreen the bar may not appear.
- **Data log:** optional recording started from the Meter page or by shortcut in-game. Saves every frame, every second, per-thread CPU load (off in anti-cheat games), NVIDIA GPU telemetry and the Stutter Radar's per-spike **`engasgos.csv`** in `Documents\Prisma\Logs`, with full session, limiter and frame-generation context in `resumo.txt`.
- **Power:** detects a game or high load and switches between the rebuilt **Prisma Rest** and **Prisma Gaming** power plans (tuned for both AC and battery DC, compatible with Modern Standby `S0ix` and AMD X3D Dual-CCD CPUs), returning to rest after 60 s without load. Includes a visual power-flow view, a 2-hour timeline, a full editor for every Windows power setting (including hidden ones), and `.pow` import/export.
- **Per-game profile:** remembers the volume of each program.
- **Fullscreenizer:** turns the focused window into borderless fullscreen, keeping the game's aspect ratio with black bars (or stretched, or integer scale), with an optional upscale filter (FSR, NIS, Lanczos, xBR, ScaleFX) when the game is smaller than the monitor and per-program Automatic mode.
- **Shaders (in testing):** RetroArch filters (`.slangp`: CRT, scanlines, NTSC, sharpening) over any game or via injection (DX9–12, OpenGL and Vulkan in 32 and 64 bits), with a searchable Game Profiles tab, library download from the page, per-parameter sliders and an in-game menu.
- **Shortcuts:** your own keyboard shortcuts that open programs or trigger any Prisma action or page, optionally as administrator.
- **Sound:** per-program volume and output/input devices, media-key modifier to adjust only the focused program, pinned programs, default-device shortcuts (switching output, input and equalizer profile at once), **Keep the sound awake** for HDMI/Dolby, a parametric or graphic equalizer per output device (profiles compatible with Equalizer APO/Peace/AutoEQ/REW, 5.1/7.1 channel gain and delay with clean silent-buffer tail draining in the APO, installed from the page itself), and **Surround DTS 5.1** (`Sound > Surround`): a pure-Rust low-latency (`10.67 ms`, `1509.75 kbps`) DTS Core 5.1 bridge straight to exclusive HDMI/eARC over direct `CABLE Input` loopback with 1-click VB-CABLE 7.1 setup, live 6-channel 5.1 Equalizer before DTS (bypassing Windows Spatial Audio/SysFx), live speaker & 25 ms sync test, and 5-layer default output restoration.
- **Widget:** CPU, GPU, RAM, VRAM, temperatures, power plan, HDR and VRR over everything, in four styles; the Pill style can be pinned to the Windows 11 taskbar and opens a detailed panel on click.
- **HDR (in testing):** display mode, active calibration profile, declared brightness, Dolby Vision and audio formats, full-screen calibration per TV picture mode, sound delay test and **Game HDR** card (Windows default, off, Auto HDR, Auto HDR 10 bits, RTX HDR or **Prisma HDR** across DX9, DX11, DX12, OpenGL and Vulkan with Automatic mode, 0–400 nits HUD/interface brightness separation, `Ctrl + Alt + I` live in-game menu, and direct **Open with HDR** from Prisma without needing Steam launch options, plus Prisma Launcher integration). Games with anti-cheat are excluded from Prisma HDR.
- **NVIDIA driver:** only with an NVIDIA card. Curated driver options in the global profile or per game (sync and FPS, G-SYNC LFC multiplier `vrrFrameSplitBehavior` for VRR/OLED displays, DLSS and frame generation, anti-aliasing and sharpening, textures, RTX HDR and indicators, shader cache health and system options), with hover explanations and an automatic backup before the first change.
- **Capture:** photos with annotations (area, full screen, monitor under mouse or window client area) and video in AV1, HEVC or H.264, in SDR or HDR10, with full system sound or only the recorded window's audio.
- **Replay:** in game mode, keeps the last seconds in memory.
- **Share screen (in testing):** shows and controls another PC over the internet, for remote access or local co-op from a distance, with no account, always end-to-end encrypted via `iroh`. Pairing via short code or `prismashare.github.io` invite link, per-device permissions, up to 4 virtual Xbox controllers (ViGEmBus or VIIPER, with **Always connected** or **Only when a game is running** mode and host Desktop-profile isolation), optional Windows service for lock screen/UAC, codecs up to HDR10 4:4:4 (PyroWave on LAN/VPN, AV1/HEVC/H.264 with Reed-Solomon FEC and Opus audio), single-window sharing, video-free **Mouse and keyboard** (Deskflow style), **Sound only** (AudioRelay style), optional viewer microphone via VB-CABLE, active host-mic banner, Prisma overlays visible to viewers without black rectangles, Wake on LAN (**Turn on**) directly or via another paired PC, optional **Virtual display** matching the viewer's resolution/Hz, and a **Files** tab for direct P2P file and folder transfers between paired PCs (alongside screen sharing or standalone, with resume, `BLAKE3` verification, Explorer **Share with Prisma** menu, and Prisma Launcher integration).
- **Controllers (in testing):** live USB and Bluetooth readout, stick/trigger test, connect and low-battery alerts (including through the controller speaker over USB and Bluetooth: Opus on DualSense, SBC on DualShock 4), support for DualSense, DualShock 4, Xbox, DirectInput (flight sticks and wheels), 8BitDo in D mode, Switch Pro Controller, and native **Steam Input** HID controllers (**Valve Steam Controller** wired/dongle/BLE, **Valve Steam Deck**, and **HORI Wireless HORIPAD for Steam**, including back buttons, touchpads and 6-axis IMU). Includes DualSense adaptive triggers (`Pass`, `Off`, `Rigid`, `Click`, `Buzz`), haptic feedback from buttons/triggers/sticks and PC audio loopback (USB and Bluetooth), searchable game profiles, layers, macros, keyboard/mouse remapping, quick text, turbo, circular controller keyboard, 64-slot radial menu, Prisma UI controller navigation, gyro/touchpad/flick stick, light bar, DSX UDP mods (port 6969), optional VIIPER Xbox bridge, and physical controller hiding via **HidHide**.
- **Backup:** cloud backup to Google Drive (**Prisma Backup**) with a built-in OAuth client (sign in directly with **Sign in**, or import your own `client.json`), folder and single-file backup, selection tree, automatic exclusion of build/dependency/cache folders (`node_modules`, `target`, `.venv`, etc.), schedules (new folders start in **Manual only** mode so you can configure rules before the first upload), RAM upload speed test, upload rate cap (`MB/s`), optional two-way delete/download mirroring with instant simulation, and Explorer **Upload to Drive**. Also includes the **Saves** tab (PC game and emulator save backup/restore integrated with Prisma Launcher and Steam Cloud), the **Drive App** tab (read-only local monitor for Google Drive for desktop / `DriveFS`), and the **Torrent** sub-tab (controls local **qBittorrent** WebUI—with credentials in Windows Credential Manager and a virtualized 50k+ file tree—to archive large multi-file torrents straight to `Prisma Arquivo/<torrent>/...` within a local disk quota, default 100 GB, deleting each local file only after Drive confirms size and SHA-256, pausing/resuming automatically at Drive's 750 GB/day limit, and auto-resuming after PC restarts).
- **Reminders:** custom types, importance levels, recurrence (once, daily, weekly, monthly, every N min/h), snooze, search, filters and configurable history (10–200), 4 floating notification styles (with optional exclusive-fullscreen priority) and 4 WASAPI tones, safe `http`/`https` URL and local executable triggers, optional **Telegram** bot alerts (token in Windows Credential Manager), and sync across PCs via Google Drive and real-time P2P (`iroh`).
- **Downloads:** multi-connection and multi-mirror HTTP/2 + `Range` download manager (`Accept-Ranges` probing, `416`/`503` backoff, automatic per-category folders, global speed cap and speed benchmark), native parallel HLS (`.m3u8`) capture plus optional 1-click **`yt-dlp`** (verified against official `SHA2-256SUMS`) and **`ffmpeg`** integration (synced `.ts → .mp4` conversion, resolution picker from `360p` to `4K` / **Best video**, or **Audio only** `.mp3`), live floating notifications, clean child-process shutdown on exit, and a **Chromium & Firefox browser extension** (`extensions/prisma-dl`) with automatic local pairing (`Native Messaging` + local token on `127.0.0.1:17890`, passing cookies and headers via temporary config files rather than command-line arguments).
- **Prisma Launcher:** the games launcher drives Prisma on the same PC through a private Windows-user pipe (`prisma-link`): meter, power plan, borderless window, volume, launching with HDR, NVIDIA driver options, capture, replay, temporary screen-share invites and targeted P2P files, cloud save slots, controller profiles and store game libraries.
- **Report a bug & Crash report:** the bug button at the top opens GitHub with the report filled in (no user name, PC name or file paths), with auto-saved drafts, screen capture with **pixelated redaction** to mask sensitive areas (copied to the clipboard to paste with Ctrl+V), sanitized local **`.zip`** export for preview, and a **1-click Self-test**; if Prisma crashes, it saves a local crash report in its data folder and notifies you next launch.

![Windows tweaks profiles](docs/profiles.png)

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
- Everything Prisma changes in the system is recorded in `acoes.log`, in its data folder (alongside the reversible Tweaks, Diagnostics and Engine Optimizer journals).
- H.264 has no 10-bit mode: recording HDR10 uses HEVC instead.
- Protected content, such as Netflix, comes out black in captures.
- Share screen is in testing. Without a direct path or VPN, the connection goes through n0's public relays (encrypted end to end). The short code stays for the chosen time on three public name relays (dns.iroh.link, relay.pkarr.org and pkarr.pubky.org), signed and without anything that identifies you; if none answers, the long invite works without them. The viewer's microphone is sent only if the host installs optional VB-CABLE on the Network tab.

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

Optional external tools are not bundled with Prisma and are downloaded from their official sources only when you ask on the corresponding page: **ViGEmBus**, **HidHide** (MIT, Nefarius) and **VIIPER** on the Controllers tab; **Virtual Display Driver / NefCon** and **VB-CABLE** (VB-Audio, donationware: professional use needs paid licenses) on the Share screen Network tab; **DXVK / DXVK-GPLAsync** in the Games tab Engine Optimizer; and **yt-dlp** (Unlicense, verified via `SHA2-256SUMS`) on the Downloads tab (which also uses `ffmpeg` from `PATH` or `tools` when present).

## License

[PolyForm Noncommercial 1.0.0](LICENSE). You can use, change and share Prisma for any noncommercial purpose. Selling it or using it commercially needs separate permission from the author.

## Publishing a version

1. Update `version` in `Cargo.toml` (and `Cargo.lock`), add the bilingual section to `CHANGELOG.md`, and update all 5 `README*.md` files, `docs/MAPA.md`, and both guides in `docs/guide`. The program uses `CHANGELOG.md` and the guides directly.
2. Commit and push a tag such as `v4.0.0`.

GitHub then builds `Prisma.exe` and creates the release as a draft.

3. On the PC that holds the update key, check out the tag and run `tools/publish.ps1 -Version 4.0.0`. It runs all crate tests, builds again with the embedded Google Drive OAuth client, signs `Prisma.exe` and `Prisma-injecao.zip` with the key from `tools/update-key.ps1`, replaces the draft files and publishes. Every copy of Prisma then offers the update.

Prisma refuses an update without that signature, so access to the GitHub account alone cannot ship a version. The private key never goes to git or GitHub: it lives in `%LOCALAPPDATA%\PrismaRelease`, encrypted by Windows for that account. Keep a backup made with `tools/update-key.ps1 -Backup`; without the key, installed copies can no longer update on their own.

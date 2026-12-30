<h1><picture><source media="(prefers-color-scheme: dark)" srcset="res/logo.svg"><img src="res/logo-on-light.svg" alt="Prisma" height="64"></picture></h1>

[English](README.md) · [Português (Brasil)](README.pt-BR.md) · [Español](README.es.md) · [Русский](README.ru.md) · **简体中文**

一款轻量的 Windows 11 实用工具，完全用 Rust 编写，采用自研 Direct2D/DirectWrite 渲染而不依赖任何界面框架（占用 **0 MB** 独立显存，最小化时释放像素缓冲）。它常驻托盘，只加载正在使用的部分，整个程序只有一个 `Prisma.exe`（约 31 MB，v5.0.0）。它可以代替任务管理器，并把高级用户和电脑玩家通常要一个个收集的工具集中在一起。

**[下载最新版本](https://github.com/maliquem/Prisma/releases/latest)** · **[指南：每项功能的说明（英文）](docs/guide/GUIDE.md)**

[![Buy Me a Coffee at ko-fi.com](https://ko-fi.com/img/githubbutton_sm.svg)](https://ko-fi.com/maliquem)

![Prisma Hub — 主页总览、实时健康条、固定模块与快捷开关](docs/home.png)

## 界面截图

| 监视器与 ProBalance | 性能与内存/待机优化 |
| --- | --- |
| ![带物理核心拓扑与 ProBalance 的监视器](docs/monitor.png) | ![性能图表与两级内存/待机优化器](docs/perf.png) |
| **诊断（12 项根因关联）** | **命令面板（`Ctrl + K`）** |
| ![四层确定性系统诊断](docs/diag.png) | ![叠加在主页上的 Ctrl+K 命令面板](docs/palette.png) |
| **性能监视与限制器 2.0** | **悬浮与任务栏小组件** |
| ![性能监视与限制器 2.0 控制界面](docs/meter.png) | ![小组件样式与 11 项遥测开关](docs/widget.png) |
| **Surround DTS 5.1（HDMI/eARC）** | **6 声道参数/图形均衡器** |
| ![原生 Surround DTS Core 5.1 桥接](docs/surround.png) | ![5.1/7.1 六声道均衡器](docs/equalizer.png) |
| **云备份（Google Drive）** | **下载（HTTP/2、Torrent 与 HLS）** |
| ![Google Drive 云备份状态](docs/backup.png) | ![多连接下载管理器](docs/downloads.png) |

## 开始使用

Prisma 只有一个文件 `Prisma.exe`。第一次运行时 Windows 可能会提示发布者未知，因为可执行文件没有 Authenticode 商业代码签名（程序内更新使用 Prisma 自身的 P-256 加密发布签名校验）。

第一次打开时，欢迎界面会询问是否安装、授予管理员权限、替换任务管理器、替换 Windows 的复制功能（在资源管理器文件夹中按 `Ctrl+V` 通过 Prisma 的复制窗口粘贴）以及启用 **Prisma Shift+Del**（在资源管理器文件夹和桌面上更快地永久删除大量文件）。前三项默认勾选，后两项不勾选，Windows 只请求一次权限。这个界面还可以打开指南，说明每项功能能做和不能做的事。它只出现一次，除非你取消勾选 **不再显示**。

第二步列出 Prisma 的各项功能，支持实时搜索、已启用/总数计数器与 4 个一键预设（**游戏与性能**、**办公与安静**、**完整**、**精简**）。取消勾选不会用到的功能：它们会从侧边栏消失，并停止在后台运行。以后可以在 **设置** 的 **功能** 标签页中更改（含搜索与 **快速功能配置**）。在 **设置** 的 **导出** 标签页中，还可以按 15 项功能导出或选择性导入 `.prisma-cfg.zip` 配置包（包含附加配置文件）——自动排除所有 API 密钥、令牌与设备身份，提示被关闭的功能，在另一台电脑上自动适配程序与游戏路径，并支持通过本地备份 **一键撤销** 导入。

- **便携版：** 可在任意文件夹运行。设置保存在程序旁的 `PrismaData` 中，不在 Windows 中注册任何内容。以管理员身份运行时，每次打开 Windows 都会询问。
- **安装版：** Prisma 会移到 Program Files，在开始菜单中创建快捷方式，并出现在 Windows 的程序列表中。以管理员身份运行时，打开不再询问。也可以稍后在 **设置** 中安装。

安装版默认随 Windows 启动，可以在 **设置** 中关闭。便携版不随 Windows 启动。两个版本都可以替换任务管理器，但在便携版中，如果移动或删除文件，快捷键就会失效。

窗口顶部标题栏包含 **`Ctrl + K`** 快速搜索（命令面板，支持最多 5 个最近页面、首字母缩写搜索和快捷操作）、当前电源计划状态胶囊，以及指南、**更新日志**（`CHANGELOG.md`）和 **报告问题** 按钮。

界面支持巴西葡萄牙语、英语、西班牙语、俄语和简体中文。Prisma 以 Windows 的语言启动，可以在 **设置** 中更改。指南和每个版本的更新说明提供葡萄牙语和英语；在其他语言下显示英文。来自 Windows 本身的文本，例如服务说明和命令输出，保持 Windows 的语言。

## 更新

Prisma 每天检查一次本页面。有新版本且你打开窗口时，它会询问是否更新。最小化或在托盘中时不会打扰你。如果选择“是”，它会分段从本页面下载文件，校验 SHA-256 哈希与 P-256 版本签名，替换程序并重启。检查不会发送你的任何数据。在提示中勾选 **不再显示**，或在 **设置** 中关闭，即可停止检查。在安装版中，如果 Prisma 没有以管理员身份运行，Windows 会请求权限。

## 功能

### 系统与监视

- **主页与命令面板（`Ctrl + K`）：** 位于侧边栏顶部（可折叠分组）的总览中心，提供实时 **健康与提醒条**（CPU/GPU `>= 85 °C`、系统盘 `< 15 GB`、当前游戏、**自动闪避音量**计数及免打扰延迟提醒）、可自定义 **固定模块**（`+ 固定`，支持 31 项功能，默认 6 项）、快捷开关与带引擎标签的 **前 3 个活跃游戏配置**。`Ctrl + K` 置顶最多 5 个最近页面，支持缩写搜索和 8+ 快捷操作（Surround DTS 5.1、优化、切换电源计划、小组件、截图、导出配置、数据目录、紧凑侧栏）。
- **监视器与 ProBalance：** 每核 CPU 提供 **物理核心拓扑条**（SMT 双子条与 Intel `P`/`E`、AMD Dual-CCD `C0`/`C1` 标签），显示 GPU、内存、显存、磁盘与网络。内置 **ProBalance 自动后台抑制**（限制高占用后台进程并保护前台与可见窗口，实时显示抑制计数），支持分类筛选（`全部`、`应用`、`后台`、`Windows`）、状态标签（`无响应`、`已抑制`、`Eco`、`规则`）、**结束进程树** 与 **按 exe 持久规则**（`优先级`、`EcoQoS`、`CPU Sets`）。
- **性能与内存/待机优化器：** **GPU、CPU、内存和显存** 60 秒图表（含 `3D`、`Compute`、`Copy`、`Video` 引擎）、最繁忙线程、每程序显存预算/峰值、**SMBIOS 3.x** 内存条详情、实时 **压缩内存**、**硬错误/秒**、**页面文件 %**、**提交量**、**系统缓存**、**分页/非分页池**，可选 **PawnIO** 驱动读取 CPU 温度。提供 **两级异步内存/待机优化器**（无管理员 `压缩后台`、`轻度清理 Standby`、`完全清理 Standby`）及可选 **自动待机守护**（`15 s` 检测，可选 `512 MB`/`1 GB`/`2 GB` 下限）。
- **磁盘、网络、DNS、Ping、防火墙与 QoS：** NVMe/SATA/USB 速率、活跃时间、可用空间与校准 SMART 健康度（免管理员读取 NVMe，区分 SATA Pre-fail/Old-age，支持 USB），含 **NVMe TBW 写入速率（`GB/天`）与剩余寿命估算**，一键 **优化 (TRIM)** / **碎片整理** 与分区工具。1 Hz 实时 **Ping / 抖动 / 丢包 / Bufferbloat** 监测（60 s RTT 曲线），**并行 RFC 1035 DNS 基准测试**（6 个预设，一键应用 **IPv4 + IPv6 + Windows 11 DoH**），以及按程序的 **实时连接、Windows 防火墙阻止/放行** 与 **游戏 QoS（DSCP 46）**。
- **磁盘空间、安全清理与重复文件：** 通过 NTFS 表分析全盘，支持可点击 **路径面包屑**、即时筛选、云端占位标签和逻辑 vs **实际占用（`alloc`）** 大小。内置 **安全清理**（5 大类，含防符号链接/云端占位的 `开发产物 > 14 天`）和 **三阶段重复文件查找**（`大小 → 2×4 KiB → SHA-256 CNG`，批量移至回收站）。
- **启动：** 枚举 Run/RunOnce/启动文件夹与 **计划任务登录项**，标记缺失程序 **幽灵项**（一键清理），显示 `StartupApproved` 时间与签名，估算 **开机影响**，支持筛选排序及可回滚 **智能延迟启动**（`立即`、`+15s`、`+30s`、`+60s`）。
- **服务：** 原生 `ChangeServiceConfigW` **启动类型编辑器**（锁定关键服务禁停），带 `已修改` 日志与 **全部还原**；上下游 **依赖关系树** 支持联动启停；实时显示 `PID`、`内存`、`CPU` 与共享宿主数，支持分类筛选与排序。
- **卸载：** 支持 **6 种静默卸载引擎**（`MSI`、`Inno`、`WiX`、`Electron`/`Squirrel`、`NSIS`、`InstallShield`），通过 **Restart Manager** 检测文件占用，**原生创建还原点**（无 PowerShell），内置 **孤立残留猎手**，保护游戏存档目录免于误删，筛选 **幽灵项**，修改前备份注册表并提供 **`.reg` 保险库** 入口。

### 维护、文件与云

- **搜索：** 全盘实时 NTFS 索引（标签页或 `Ctrl + Alt + 空格`），支持操作符（`ext:`、`type:`、`pasta:`、`size:`、`dm:`、`empty:`、`dupe:`、通配符、`!排除`）、**内置计算器与进制/单位换算**（`2+2*3`、`255 in hex`、`16 gb in mib`）、可展开 **详情检查器** 与流式 **`SHA-256`**、`复制文件`（`Ctrl+Shift+C`）、`在此打开终端`、`用 Prisma 复制/删除` 及 `>` PowerShell/CMD 执行。默认关闭。
- **诊断：** 本地 4 层确定性引擎（零 AI），包含 **12 项跨领域根因关联（`C1–C12`）**（硬件、PCIe 带宽、SMART、启动、内核池、Win11 动态光效/MPO/HPET、DPC/4K–8KHz 鼠标、音频 APO/xHCI、NDIS/Wi-Fi/EEE、交叉热饱和、WHEA/NTFS/CBS、覆盖层冲突与电池/`S0ix`）。原生解析 Windows **`.dmp` 转储**，提供可选 **异常哨兵**（`5 s` “黑匣子”）、**免管理员主动探测（`~2 s`）**（DNS 与 4K 磁盘延迟）、**90 次历史趋势曲线（`12–100`）**、一键撤销 `S1/S2/S3` 修复、Markdown 导出及独立 **AI (CLI)** 模式。
- **Windows 调整：** 只读审核联动诊断，分层游戏/开发/隐私配置，**防漂移守护**（一键 **重新应用被撤销项**），独立 **日志** 标签页（`前后对比`、单项撤销、**导出 `.reg` 备份**），瞬时原生 Appx 枚举与批量移除，带搜索与筛选。绝不触碰更新、杀毒、UAC、内存完整性与虚拟化。
- **工具：** **8 组共 30 项工具**（支持双语症状搜索），新增 **验证并修复 WMI**、**重建图标与缩略图缓存**、**修复 Microsoft Store 与应用** 及 **电池与电源健康**。自动生成通俗 **智能结论**（CBS、WinRE、DISM、TRIM、驱动、唤醒计时器），通过 `JobObject` 安全取消进程树，支持 **IPv6 + DoH** DNS 与 `.txt` 报告导出。
- **复制与 Prisma Shift+Del：** 新增 **活动队列** 标签页（实时速度曲线、CPU/磁盘监控、**实时限速** `无限制`/`50`/`150`/`300 MB/s`、`重试错误` 与剪贴板预填）；**复制列表** 提供 **测试列表** 预演、`仅变更/更新`、`跳过仅云端（OneDrive）` 和 **`.sha256` 清单导出**。**Shift+Del** 在 **已删除** 标签页中标记 **Plan B (`takeown`/`icacls`)** 与重启待删 **`MoveFileEx`** 计数。
- **下载：** HTTP/2 + `Range` 多连接/多镜像管理器，支持 **URL 批量范围展开**（`[01-12]`，最多 200 项）、**`#sha256=`** 校验、**`magnet:?` / `.torrent`**、原生 **AES-128 CNG** HLS (`.m3u8`) 解密、一键 **`yt-dlp`**（校验 `SHA2-256SUMS`）与 **`ffmpeg`**（`.ts → .mp4` `360p`–`4K` / `.mp3`）、**队列并发限制**（`1/2/4/8/无限制`）、队列后操作（`通知`、`休眠`）、实时速度曲线及一键安装 **Chrome/Edge 与 Firefox 扩展**（`127.0.0.1:17890` 防 DNS 重绑定）。
- **Backup（`Prisma Backup`、`Prisma Drive`、`E2EE 保险库`、`快照`、`存档`、`Drive 应用`、`种子`）：** 内置 Google Drive OAuth（或自备 `client.json`），并行扫描 **提速 18×**、删除规则模拟 **提速 60×**、回收站批量删除 **提速 4×**（`IFileOperation`），支持按文件夹/子文件夹/文件粒度流式打包 **`.tar.lz4`**（`< 0.5 ms` Merkle 跳过、`AES-256-GCM` E2EE、一键还原），并在 **Prisma Files** 与 **Windows 资源管理器**中支持一键压缩 **`.tar.lz4`** 与智能防双层嵌套解压；`.idx.wal` 日志 + 5 万条哈希缓存，自动排除构建/缓存目录，支持限速与内存测速。新增 **Prisma Drive（`cfapi` 按需流式挂载）**（`4 MiB` 分块）、文件夹级 **E2EE 保险库（`AES-256-GCM` + `PBKDF2-SHA256`）**、**免下载云端 SHA-256 审计**、每文件夹最多 **60 个时间快照**、**`backup.pack`** 直传管道（GameTranslation，>4 GB 免重压）、**存档**、**Drive 应用（`DriveFS`）** 与 **种子 → Drive**（qBittorrent WebUI，5 万+ 虚拟树，100 GB 配额，750 GB/天自动暂停与重启续传）。
- **安全更新（测试中）：** 汇总社区反馈给出 NVIDIA 驱动与 Windows 更新建议（Gemini/DeepSeek/Claude/ChatGPT，密钥存凭据管理器/DPAPI），**离线优先 WUA 筛选**（`主要`/`全部`），非 NVIDIA 显卡驱动信息，**交互式 `winget` 更新器**（固定/取消固定与批量更新），一键 **测试** 密钥、**立即搜索** 与 **结论历史**。
- **优化：** 建议关闭闲置进程并保护 **活跃音频与媒体**，提供 **Windows 11 EcoQoS（效率模式）** 批量/单项降耗而不关闭程序，**一键恢复会话** 与累计释放内存统计。
- **电源：** **Prisma 空闲** 与 **Prisma 游戏** 自动切换（AC + DC、Modern Standby `S0ix`、AMD X3D Dual-CCD），含 **温和热守护**（`75–95 °C`）、**电池自动省电**、**Alt+Tab 保持游戏模式**（`15–300 s`）、2 小时时间线及 **计划编辑器**（筛选、AC/DC 差异高亮、隐藏项、一键恢复 `.pow` 备份）。

### 游戏与显示

- **游戏：** 统一中心支持 **6 大商店发现** + 手动扫描，自动识别 API/反作弊/引擎（Unreal 4/5、Unity、Source 2、RE Engine、Frostbite、Creation、Godot），一键可回滚 **快速配置**（`竞技`、`剧情`、`便携`），4 个详情子页，**近 5 次会话历史**，跨游戏复制设置，**Engine Advisor & Optimizer**（UE4/5 `Engine.ini`、无效参数清理、`AllowTearing`、`GameUserSettings.ini` 冲突提醒，Unity `boot.config`/`50 Hz`/`Gfx Jobs`，反作弊禁用的离线 DXVK/DXVK-GPLAsync），**CPU Sets** 及 **询问 AI**（回退 PCGamingWiki）。
- **性能监视与限制器 2.0：** 紧凑条（实时预览，`16` 项遥测）与完整面板安全锁；**PresentMon v2** 遥测（`CPU Busy`、`GPU Busy`、瓶颈、`Display Lat`、`Anim Error`、`FG Nx`）；零 AI **卡顿雷达** + **`engasgos.csv`**；多模式 **限制器 2.0**（`预测零队列`、`Front-Edge`、`Async`、`Reflex`、**AMD Anti-Lag 2**、**Intel XeLL**、`Latent Sync`、`MWAITX`/`TPAUSE`），**`0.001 FPS`** 小数帧率预设，`±µs` 抖动徽章，统计自动限帧，**静音/能效（`W/FPS`）模式**，**后台省电（`30/15 FPS`）**，**60 秒 A/B 对比器**（Mann-Whitney U 与 Cliff's delta）及 **Swapchain 升级**。
- **全屏化工具：** 无边框全屏（比例/拉伸/整数缩放）与放大滤镜（FSR、NIS、Lanczos、xBR、ScaleFX），**显示器与刷新率中心**（15 s 自动回滚、一键最高 Hz、启动游戏最高 Hz、电池 `60 Hz`）与 **鼠标锁定**。
- **HDR（测试中）：** 3 子页 + 4 KPI 条，**ACM（Win11 24H2+）** 与 `CTA-861.3` 读取，**双配置（`SDR 办公 ↔ HDR 游戏`）** 自动切换 ICC，**`HDR 10x 引擎 · Oklab / BT.2020`**（`4-tap 去色带 + IGN`、`动态 Auto-Knee`、**`OLED Anti-ABL`** `80–600 nits`、`FSE → Flip`、`Toe` `0–5 nits`、`me3` 模组目录），**游戏内实时检查器**（亮度图/BT.2020 色域/分屏）与 `Ctrl+Alt+I` 内的 `MaxCLL/FALL`，直启 **以 HDR 打开**。
- **NVIDIA 驱动：** 实时 **NVML 遥测条**（P-State、PCIe 通道、Resizable BAR、降频原因、频率、温度、功耗、显存），**4 个可回滚预设**（`竞技`、`DLSS 4 Transformer`、`OLED / G-SYNC 防闪烁`、`静音/能效`），`.json` 导入导出，`仅已更改` 筛选，`vrrFrameSplitBehavior`（LFC），自动 `.nvdrs` 备份与 **着色器缓存清理**。
- **捕获与回放：** 带标注截图（**PNG / JPEG 92% / WebP**，自动复制，**重做** 与 **像素马赛克遮挡**，一键 **释放 Print Screen**，**最近捕获**）与 SDR/HDR10 视频（AV1/HEVC/H.264，支持 **暂停/继续**、编码器徽章与体积估算、系统或单窗音频、内存回放）。
- **屏幕共享（测试中）：** 无账号 `iroh` 端到端加密，实时 **已连接 (N)** 标签页，**按观众预设**，`Ctrl+Alt+Shift+Q` 紧急断开，推流锁定 NVML 频率，1–4 名观众，通话静音，2 s 键鼠轮转，最多 4 个虚拟 Xbox 手柄，HDR10 4:4:4（PyroWave、AV1/HEVC/H.264 + FEC + Opus），**RTX/Intel 超分辨率**，5 范围沉浸模式，相对鼠标，**详细延迟 HUD 与弱网提醒**，**3 台电脑 KVM 并排**，固定 UDP 端口 + UPnP/NAT-PMP/PCP，WoL，虚拟屏，观看方麦克风（VB-CABLE）及 P2P **文件** 标签页（`BLAKE3`）。
- **着色器（测试中）：** RetroArch `.slangp` 叠加或 32/64 位 DX9–12/OpenGL/Vulkan 注入，带筛选的游戏配置、**4 个一键包**（`经典 CRT`、`锐利像素`、`3D 锐化`、`VHS/NTSC`）、**收藏/最近**、**A/B 分屏对比**、输入缩放、录制/推流带着色器与 `.slangp` 导出。

### 输入与声音

- **声音、均衡器、延迟、麦克风与 Surround DTS 5.1：**
  - **程序：** 搜索筛选、按程序音量/路由/**EQ**、断连恢复、防休眠（`纯静音`/`不可闻`）、多媒体键修饰符（`2/5/10%` + OSD）。
  - **均衡器：** **24 段参数式**（10 种滤波器含 6 dB/oct、陷波、带通、全通）或 **10/15/31 段图形式**，自动前级、限幅器、`20 Hz–20 kHz` 保护切频，A/B 对比，**ISO-226 等响度**，双耳 **Crossfeed**（`280 µs`），**LR4 24 dB/oct 低音管理 → LFE**（`60/80/100/120 Hz`），`-18 dBFS` 粉红噪声测试，兼容 Equalizer APO/Peace/AutoEQ/REW。
  - **延迟：** 4 项 KPI（`总线`、`Windows 引擎`、`格式`、`音效`），APO/EDID 延迟，3 项测试（`PC 队列`、`声学扫频 + 麦克风`、`视觉闪光 + 点击`），4 s **爆音检测器**（`DATA_DISCONTINUITY`、QPC p99）与免管理员 `IAudioClient3`。
  - **麦克风工作室：** `-60..0 dB` 实时表头与削波警示，BT HFP 提醒与一键修复，**3 s 内存人声测试**，**耳返（Sidetone）**（`10–100%`），**自动闪避（Auto-Ducking）**（`10–80%`）与 **正在使用麦克风的应用** 一键静音。
  - **Surround DTS 5.1（`声音 > Surround 环绕声`）：** 纯 Rust 低延迟（`10.67 ms`、`1509.75 kbps`、`FILTS=0`）DTS Core 5.1 直通独占 HDMI/eARC，基于 `CABLE Input` 直通环回与一键 VB-CABLE 7.1 配置，编码前实时 **6 声道 5.1 均衡器**（绕过空间音效与 SysFx），`7.1 → 5.1` 混合（`-6..0 dB`），自动启动，`DMA · Ring · Enc · U/T` 遥测，8 键扬声器与 25 ms 同步测试及 **5 层默认输出保护恢复**。
- **手柄（测试中）：** 5 标签页支持 DualSense、DualShock 4、Xbox、DirectInput、8BitDo (D)、Switch Pro 与原生 **Steam Input** HID（**Steam Controller**、**Steam Deck**、**HORI HORIPAD**）。扬声器电量提醒（Opus/SBC）、音频触觉、**摇杆曲线实时图**（`线性`/`柔和`/`强力`，**抗死区** `0–25%`）、**4 个 DualSense 扳机预设**（`弓箭`、`战术扳机`、`机枪`、`ABS`）+ 两段 **Hair trigger**、**13 s 自动校准**、60 ms 双击与背键测试、`p99` 抖动、**多手柄合并为单个 Xbox**、无障碍单手向导、配置包复制粘贴、64 项 / 双环 16 项轮盘、环形键盘、陀螺仪/触控板/Flick stick、DSX UDP（6969）、VIIPER 与 HidHide。
- **快捷键：** 3 标签页（`程序`、`Prisma 功能` O(1) 冲突诊断、`宏与文本片段`），支持启动参数/目录/窗口状态/**Quake 模式**、实时宏录制、最多 16 条 **安全文本片段**（`{{data}}`/`{{hora}}`/`{{area_transferencia}}`）、游戏内防误触 Win 键（无反作弊）、反作弊保护及 **`.md` / `.json` 导出**。

### Prisma、集成与隐私

- **提醒：** 分类/重要度/重复/稍后提醒/历史（10–200），**自然语言快捷添加**，`+5/+15/+25 番茄钟/+1 小时` 计时器，**`.ics` 导入导出**，4 种悬浮样式（支持 FSE/DND 延迟）与 4 种 WASAPI 提示音，`http`/`https` 与本地程序触发，**Telegram** 机器人（一键获取 Chat ID），Google Drive 与实时 P2P（`iroh`）同步。
- **Prisma Shell（公开测试版 / Beta）：** 可选的 Direct2D 桌面外壳套件（**Prisma Bar**、**开始菜单**、双栏 **Prisma Files**、`Win+A` **控制中心**、**日历**、遮挡时 `0.0%` GPU 占用的 **HDR10/视频壁纸**、**Snap 布局** 与 `Win+*` 快捷键），内置 6 套实时 OKLCH 材质预设（`< 2 ms` IPC 同步）与 3 级**渐进式启用**：安全的 **Level 1 伴侣模式**默认启用且不改动 Windows 11 任务栏或桌面；**Level 2**（15 分钟安全试用并自动还原）与 **Level 3**（无 `explorer.exe` 纯净模式）需主动开启，并随时支持**一键还原为 Explorer**。
- **小组件：** 4 种样式（可固定 Windows 11 任务栏的胶囊），**幽灵模式（鼠标穿透）**，**悬停自动躲避**（~22% 透明度），**边缘磁吸**，透明度预设（`100/85/70/50%`），**11 项遥测开关**（含网络与电池）与点击快捷面板。
- **Prisma Launcher（`prisma-link`）：** 按用户 SID 限制的私有管道，控制监视、电源、无边框、音量、HDR 启动、NVIDIA、截图录制、回放、临时共享邀请、定向 P2P 文件、云存档（`backup.pack`）、手柄与商店游戏库。
- **强制关闭与替换任务管理器：** 默认 `Alt+F4` 按 PID 结束卡死窗口；一键将 `Ctrl+Shift+Esc` 改为打开 Prisma。
- **报告问题与崩溃报告：** **应用内直连 GitHub 提交**（device-auth）或浏览器预填表单（自动隐藏用户名/电脑名/路径/配置），**脱敏预览**，草稿自动保存，**像素马赛克遮挡与撤销**，本地脱敏 **`.zip`**，**一键自检** 及加固 MDMP 崩溃解析。
- **安全加固：** 私有文件、共享内存、事件与管道均启用 Win32 按 SID DACL；AI/OAuth/Telegram/qBittorrent 密钥仅存凭据管理器或 DPAPI；快照流式 `SHA-256` 与防联接恢复；`yt-dlp` 官方 `SHA2-256SUMS` 校验；下载本地桥防 DNS 重绑定。

会更改内容的操作都会弹出确认，每个列表都有可拖动的滚动条，每页的“默认”按钮可以恢复该页的选项。

## 默认快捷键

都可以在程序中更改。如果新的组合键已被 Prisma 的其他功能使用，程序会说明是哪个功能、在哪个页面，并询问是否替换；选“是”会从那里移除。如果其他程序已在使用，程序会提示并让你另选一个。在按键框上按鼠标中键可清除组合键。

| 操作 | 快捷键 |
| --- | --- |
| 命令面板（Prisma 窗口内） | Ctrl + K |
| 搜索文件与命令 | Ctrl + Alt + 空格 |
| 全屏化工具 | Ctrl + Alt + F |
| Prisma HDR 游戏内菜单 | Ctrl + Alt + I |
| 着色器开 / 关 | Ctrl + Alt + H |
| 着色器游戏内菜单 | Ctrl + Alt + M |
| 着色器下一个配置文件 | Ctrl + Alt + D |
| 着色器对比（按住） | Ctrl + Alt + C |
| 当前程序音量 | Ctrl + 音量键和静音键 |
| 小组件 | Ctrl + Alt + W |
| 优化 | Ctrl + Alt + O |
| 区域截图 | Ctrl + Alt + P（设置后也可用 Print Screen） |
| 显示紧凑监视 | Ctrl + Alt + 1 |
| 显示完整监视 | Ctrl + Alt + 2 |
| 隐藏监视 | Ctrl + Alt + 0 |
| 监视控制 | Ctrl + Alt + 5 |
| 限制器模式（自动、手动、不限制） | Ctrl + Alt + 3 |
| 提高或降低限制 | Ctrl + Alt + ↑ 或 ↓ |
| 开始或停止数据日志 | Ctrl + Alt + 4 |
| 全屏截图 | Ctrl + Alt + A |
| 鼠标所在显示器截图 | Ctrl + Alt + K |
| 当前窗口截图 | Ctrl + Alt + J |
| 录制窗口并停止 | Ctrl + Alt + R |
| 录制屏幕并停止 | Ctrl + Alt + T |
| 保存回放 | Ctrl + Alt + B |
| 屏幕共享紧急断开 | Ctrl + Alt + Shift + Q |

在截图上：Enter 或 Ctrl + C 复制，Ctrl + S 保存，Ctrl + Z 撤销，Esc 取消。把鼠标悬停在按钮上可看到它的作用和按键。固定的截图：拖动可移动，右键关闭。

## 限制

- 独占全屏的游戏需要先切换到窗口模式，才能使用全屏化工具。
- 着色器不适用于带反作弊的游戏和独占全屏的游戏（请使用无边框窗口或全屏化工具），HDR 显示器会在滤镜前转换为 SDR，注入模式支持 DX9 至 12、OpenGL 和 Vulkan，适用于 32 位和 64 位游戏；它需从“着色器”页面单独下载（已签名，与 Prisma 版本相同）。
- 不要在网络游戏中使用注入。反作弊检测只能识别已知的文件和游戏名称，没找到并不能证明游戏没有反作弊。在“性能监视”页面中，任何游戏都可以选择“驱动”方式（**CPU Sets** 无需注入即可生效）。
- 允许注入时，限制器 2.0 可在 DirectX 9–12、OpenGL 和 Vulkan 游戏中实时控帧；当选择“驱动”方式（或检测到反作弊）时，改用 NVIDIA 驱动限制并在重新打开游戏后生效。
- 从“性能监视”或“性能”页面安装可选开源驱动 **PawnIO** 后即可读取 CPU 温度；不读取 CPU 功耗（瓦数）。
- 配置不承诺提升 FPS。其价值在于隐私和减少干扰。
- 移除的应用要通过 Store 找回，这可能会失败。
- 健康评级只是指标，不是保证：磁盘可能毫无预兆地损坏。
- NVMe 的 SMART 健康度无需管理员权限即可读取；SATA/USB 实时 SMART、网络列和快速 NTFS 读取需要以管理员身份运行 Prisma。
- Prisma 对系统的所有更改都记录在其数据文件夹的 `acoes.log` 中（另有 Windows 调整、诊断、服务和引擎优化器的可回滚日志）。
- H.264 没有 10 位模式：录制 HDR10 时改用 HEVC。
- 受保护的内容（如 Netflix）在捕获中会显示为黑色。
- 屏幕共享处于测试阶段。没有直连路径或 VPN 时，连接会经过 n0 的公共中继（端到端加密）。短代码会在三个公共名称中继（`dns.iroh.link`、`relay.pkarr.org` 和 `pkarr.pubky.org`）上保留所选的时间，带签名且不含任何能识别你的信息；如果都没有响应，长邀请无需它们也能使用。仅当主机在“网络”标签页安装可选的 VB-CABLE 时，才会转发观看方的麦克风。

## 系统要求

64 位 Windows 11。

- 录制视频需要 GPU 上的视频编码器（NVIDIA、AMD 或 Intel），在 Windows N 版本上还需要 Media Feature Pack。没有它时，只是无法录制。
- GPU 温度依赖 NVIDIA 驱动。其他读数在任何显卡上都可用。

## 构建

```bash
cargo build --release
```

需要 Rust（含用于 32 位着色器辅助程序的 `i686-pc-windows-msvc` 目标）、CMake 和 Visual Studio Build Tools。

## 第三方软件

Prisma 使用未经修改的开源库：

- [iroh 和 iroh-dns](https://github.com/n0-computer/iroh)（MIT 或 Apache-2.0），负责穿越 NAT，没有直连路径时通过 n0 的公共中继转发连接，始终端到端加密。
- [attohttpc](https://github.com/sbstp/attohttpc)（MPL-2.0），iroh 用它通过 UPnP 打开路由器端口。源代码见链接。
- [librashader](https://github.com/SnowflakePowered/librashader)（MPL-2.0），用于编译和执行 RetroArch `.slangp` 着色器链的引擎。
- [PyroWave](https://github.com/Themaister/pyrowave)（MIT），用于局域网的实验性编解码器。它的库（连同 Granite、volk 和 Vulkan 头文件，均为 MIT）内置于 Prisma 中，仅在使用该编解码器时才连同许可证写入磁盘。
- [PawnIO 模块](https://github.com/namazso/PawnIO.Modules)（LGPL-2.1），AMDFamily17 和 IntelMSR，在 PawnIO 驱动内运行以读取 CPU 温度。Prisma 只通过其控制接口与驱动通信；驱动由官方安装程序单独安装。许可证和源码见 `res/pawnio/LEIAME.txt`。
- [tokio](https://github.com/tokio-rs/tokio)（MIT）、[blake3](https://github.com/BLAKE3-team/BLAKE3)（CC0-1.0 或 Apache-2.0）、[reed-solomon-simd](https://github.com/AndersTrier/reed-solomon-simd)（MIT，视频 FEC）、[opus-head-sys / libopus](https://opus-codec.org/)（BSD）与 [nanoaudio-sbc](https://crates.io/crates/nanoaudio-sbc)（MIT，手柄蓝牙扬声器音频）、[miniz_oxide](https://github.com/Frommi/miniz_oxide)（MIT 或 Apache-2.0）、[data-encoding](https://github.com/ia0/data-encoding)（MIT）、[mini-nvcodec 和 mini-cuda](https://github.com/AdrianEddy/wgpu-interop)（MIT 或 Apache-2.0）、[vigem-client](https://github.com/CasualX/vigem-client)（MIT）、[viiper-client](https://github.com/Alia5/VIIPER)（MIT）、[url](https://github.com/servo/rust-url)（MIT 或 Apache-2.0）以及 [webpki-roots](https://github.com/rustls/webpki-roots)（CDLA-Permissive-2.0）。

“NVIDIA 驱动”页面的选项列表参考了 [NVIDIA Profile Inspector](https://github.com/Orbmu2k/nvidiaProfileInspector)（MIT，Orbmu2k 及贡献者）：只用了选项的 ID 和取值，没有使用代码。

可选的外部工具不随 Prisma 内置，仅在你在对应页面主动请求时从官方来源下载：“手柄”标签页的 **ViGEmBus**、**HidHide**（MIT，Nefarius）和 **VIIPER**；“屏幕共享 -> 网络”标签页与“声音 > Surround”的 **Virtual Display Driver / NefCon** 与 **VB-CABLE**（VB-Audio，捐赠软件：商业用途需购买授权）；“游戏”标签页引擎优化器中的 **DXVK / DXVK-GPLAsync**；以及“下载”标签页中的 **yt-dlp**（Unlicense，经 `SHA2-256SUMS` 校验，该页面在存在 `ffmpeg` 时也会调用系统 `PATH` 或 `tools` 目录下的 `ffmpeg`）。

## 许可证

[PolyForm Noncommercial 1.0.0](LICENSE)。你可以出于任何非商业目的使用、修改和分享 Prisma。出售或商业使用需要另外获得作者许可。

发布版本的方法见[英文 README](README.md#publishing-a-version)。

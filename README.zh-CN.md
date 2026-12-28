<h1><picture><source media="(prefers-color-scheme: dark)" srcset="res/logo.svg"><img src="res/logo-on-light.svg" alt="Prisma" height="64"></picture></h1>

[English](README.md) · [Português (Brasil)](README.pt-BR.md) · [Español](README.es.md) · [Русский](README.ru.md) · **简体中文**

一款轻量的 Windows 11 实用工具，完全用 Rust 编写，采用自研 Direct2D/DirectWrite 渲染而不依赖任何界面框架（占用 0 MB 独立显存，最小化时释放像素缓冲）。它常驻托盘，只加载正在使用的部分，整个程序只有一个 `Prisma.exe`。它可以代替任务管理器，并把高级用户和电脑玩家通常要一个个收集的工具集中在一起。

**[下载最新版本](https://github.com/maliquem/Prisma/releases/latest)** · **[指南：每项功能的说明（英文）](docs/guide/GUIDE.md)**

[![Buy Me a Coffee at ko-fi.com](https://ko-fi.com/img/githubbutton_sm.svg)](https://ko-fi.com/maliquem)

![Prisma 小组件样式](docs/widget.png)

## 开始使用

Prisma 只有一个文件 `Prisma.exe`。第一次运行时 Windows 可能会提示发布者未知，因为可执行文件没有 Authenticode 商业代码签名（程序内更新使用 Prisma 自身的加密发布签名校验）。

第一次打开时，欢迎界面会询问是否安装、授予管理员权限、替换任务管理器、替换 Windows 的复制功能（在资源管理器文件夹中按 Ctrl+V 通过 Prisma 的复制窗口粘贴）以及启用 **Prisma Shift+Del**（在资源管理器文件夹和桌面上更快地永久删除大量文件）。前三项默认勾选，后两项不勾选，Windows 只请求一次权限。这个界面还可以打开指南，说明每项功能能做和不能做的事。它只出现一次，除非你取消勾选 **不再显示**。

第二步列出 Prisma 的各项功能及其作用，默认全部开启。取消勾选不会用到的功能：它们会从侧边栏消失，并停止在后台运行。以后可以在 **设置** 的 **功能** 标签页中更改（包括 **快速功能配置**）。在 **设置** 的 **导出** 标签页中，还可以按 15 项功能导出或选择性导入 `.prisma-cfg.zip` 配置包（包含附加配置文件）——自动排除所有 API 密钥、令牌与设备身份，提示被关闭的功能，在另一台电脑上自动适配程序与游戏路径，并支持导入后 **一键撤销**。

- **便携版：** 可在任意文件夹运行。设置保存在程序旁的 `PrismaData` 中，不在 Windows 中注册任何内容。以管理员身份运行时，每次打开 Windows 都会询问。
- **安装版：** Prisma 会移到 Program Files，在开始菜单中创建快捷方式，并出现在 Windows 的程序列表中。以管理员身份运行时，打开不再询问。也可以稍后在 **设置** 中安装。

安装版默认随 Windows 启动，可以在 **设置** 中关闭。便携版不随 Windows 启动。两个版本都可以替换任务管理器，但在便携版中，如果移动或删除文件，快捷键就会失效。

窗口顶部标题栏包含 **`Ctrl + K`** 快速搜索（命令面板，可跳转到任意页面、设置或操作）、当前电源计划状态胶囊，以及指南和 **报告问题** 按钮。

界面支持巴西葡萄牙语、英语、西班牙语、俄语和简体中文。Prisma 以 Windows 的语言启动，可以在 **设置** 中更改。指南和每个版本的更新说明提供葡萄牙语和英语；在其他语言下显示英文。来自 Windows 本身的文本，例如服务说明和命令输出，保持 Windows 的语言。

## 更新

Prisma 每天检查一次本页面。有新版本且你打开窗口时，它会询问是否更新。最小化或在托盘中时不会打扰你。如果选择“是”，它会分段从本页面下载文件，校验 SHA-256 哈希与版本签名，替换程序并重启。检查不会发送你的任何数据。在提示中勾选 **不再显示**，或在 **设置** 中关闭，即可停止检查。在安装版中，如果 Prisma 没有以管理员身份运行，Windows 会请求权限。

## 功能

- **主页与命令面板（`Ctrl + K`）：** 位于侧边栏顶部（带可折叠分组）的总览中心，汇总电脑实时状态指标、已启用功能和快捷入口；按 `Ctrl + K` 可查看最近访问的页面，并从任何界面搜索页面、设置和快捷操作。
- **监视器：** 每个程序的每核 CPU、GPU、内存、显存、磁盘和网络，带图标。右键点击程序可以结束任务、转到详细信息、打开文件位置、在线搜索或查看属性。“详细信息”标签页列出所有进程及其 PID。可按名称或 PID 搜索，按名称排序时应用排在最前（与任务管理器相同），点击 CPU/GPU/内存/显存摘要卡片可直达 **性能** 页面，任务栏卡住时可重启资源管理器。
- **性能：** 位于“监视器”下方的独立页面，提供 **GPU、CPU、内存和显存** 的 60 秒实时图表（使用率、核心频率、温度及 GPU 的 `3D`、`Compute`、`Copy`、`Video` 引擎），最繁忙线程与 CPU 优先级，每个程序的显存预算与会话峰值，SMBIOS 内存条详情（类型、速率、插槽），通过可选开源驱动 **PawnIO** 读取的 CPU 温度，并支持关闭窗口后继续后台采样。
- **磁盘和网络：** 每个磁盘的速度、活动时间和可用空间，以及经过校准的 SMART 健康评级（良好、警告、有风险）——无需管理员权限即可读取 NVMe 健康度，区分 SATA Pre-fail 与 Old-age 属性，并支持 USB 驱动器。每个网络显示速度、地址和总流量。
- **磁盘空间：** 通过读取 NTFS 表分析整个磁盘，显示文件夹、最大的文件、文件类型和可视化地图。支持仅刷新当前打开的文件夹、按从大到小列出某类文件并批量永久删除（带确认提示）。可在资源管理器中打开，以管理员身份运行时可把文件移到回收站。也可从资源管理器的右键菜单在某个文件夹上打开“磁盘空间”和“搜索”（在设置中开启，仅安装版）。
- **搜索：** 边输入边按名称查找所有磁盘上的文件和文件夹，可在标签页中使用，也可按 Ctrl + Alt + 空格 打开弹出窗口。以管理员身份运行时，索引几秒钟内从 NTFS 表建立，并实时跟踪每个变化。已安装的程序排在最前，问题会发到浏览器或已安装的 AI，`>` 可运行带提示的 PowerShell 或 CMD 命令。可选，默认关闭。
- **启动：** 开启、关闭、添加和移除随 Windows 启动的内容，并显示每个程序由谁签名。可按名称、已启用或已禁用排序。
- **服务：** 说明、启动、停止和重启。右键点击服务可启动、停止、重启和查看属性，属性会打开 Windows 自己的属性窗口。
- **卸载：** 批量移除，创建还原点并查找残留，然后告诉你删除了什么。可按名称、日期或大小排序。只有名称完全匹配的项会被勾选，相似名称会列出供你检查，文件夹移到回收站，注册表先备份。
- **强制关闭：** 可配置的快捷键，默认 Alt+F4，按 PID 立即结束当前程序，即使它在全屏中卡死。未保存的内容会丢失。桌面、任务栏和 Windows 进程保持普通的 Alt+F4 行为。
- **替换任务管理器：** 设置中的一个按钮让 Ctrl+Shift+Esc 打开 Prisma，另一个按钮把它还原。卸载时也会还原任务管理器。
- **用 Prisma 粘贴：** 设置中的选项，默认关闭。在资源管理器文件夹的右键菜单（**显示更多选项** 中）加入带进度、暂停、速度、已用和剩余时间、CPU 与磁盘占用、最后 SHA-256 校验的粘贴，已存在的文件一次选好全部处理（跳过、替换或保留两者），并列出失败的项目而不中断其余部分。开始前会检查剩余空间。拖放仍由 Windows 处理。除非开启 Ctrl+V 选项，Ctrl+V 也仍由 Windows 处理。
- **Windows 调整：** 先进行只读审核并可跳转完整诊断，然后是分层的“游戏”、“开发”和“隐私”配置，只包含有文档记录效果的调整。“未纳入”标签页说明排除了什么以及原因。每项更改都会记录之前的值，“撤销”只恢复之后没人动过的内容。任何配置都不会改动更新、杀毒软件、UAC、内存完整性或虚拟化。**显示日志** 会列出每项更改的前后对比。
- **工具：** Windows 修复（先 DISM 后 SFC）、崩溃历史、重置 Windows 更新、检查磁盘、网络、DNS、清理、winget、诊断和高级重启。在可疑磁盘上，会写入的模式被阻止。每个工具都保留自己的逐步日志，包括确切的命令、输出、错误和每一步的时间。
- **诊断：** 本地 4 层确定性引擎（零 AI），检测硬件配置、GPU PCIe 通道宽度与速率、校准后的 SMART 磁盘健康（区分 TBW 寿命磨损、总线重置与真实物理故障）、启动耗时、内核池、Windows 11 帧节奏回退问题（动态光效、MPO `OverlayMinFPS`、HPET）、DPC / 4K–8KHz 高回报率鼠标及网卡 EEE。提供可通过日志一键回滚的安全修复方案（`S1/S2/S3`）、带 `前后对比` 的 **实时症状捕获**、Markdown 报告导出，以及独立可选的 **AI (CLI)** 模式——通过本地已安装的 CLI（Claude Code、Codex、Gemini CLI、支持实时流式输出的 Antigravity `agy`、GitHub Copilot CLI、OpenCode 或自定义 CLI）以只读方式深入排查，支持隐藏用户名/电脑名、命令安全护栏，并在明确确认风险后以管理员权限执行（可选创建系统还原点）。
- **复制与 Prisma Shift+Del：** 包含复制 **历史记录**、定时或手动 **复制列表**（即使 Prisma 以管理员运行也会降权到普通用户执行，支持哈希校验与移动）以及 **已删除** 标签页。**Prisma Shift+Del**（可选，默认关闭）可接管资源管理器文件夹与桌面上的 Shift+Del，删除含大量文件的目录比 Windows 快得多：每次都会先弹窗确认（`Enter` 确认，`Esc` 取消），管理员模式下可处理顽固权限且绝不跟随符号链接或目录联接，拒绝操作磁盘根目录与系统/用户/Prisma 目录，并在 **已删除** 标签页保留最近 500 条记录。
- **安全更新（测试中）：** 当 NVIDIA 驱动或 Windows 更新发布时发出提醒，等待已安装用户的反馈并给出结论：建议安装或最好等待。Windows 更新可按你的选择阻止、取消阻止或安装（需管理员权限）。搜索支持单独或组合使用 Gemini、DeepSeek、Claude 或 ChatGPT，API 密钥加密保存在 Windows 凭据管理器中（便携版使用 DPAPI），绝不以明文写入 `config.ini`。
- **优化：** 建议关闭哪些程序，并且总是先询问。会遵守从不关闭列表，始终关闭列表中的程序会被关闭，自动检测会为两个列表推荐名称。游戏打开时的询问默认关闭，可在“电源”中开启。
- **游戏：** 把其他标签页里每个游戏的设置集中到一处（性能监视与限制器 2.0、引擎优化、电源与 CPU 核心、HDR、声音、手柄、着色器、全屏化工具和 NVIDIA 驱动），保存到同一份配置并支持逐项 **恢复默认**。自动检测图形 API、反作弊与游戏引擎（Unreal 4/5、Unity、Source 2、RE Engine、Frostbite、Creation 和 Godot）。内置 **Engine Advisor & Optimizer**（100% 自选且可一键还原：UE4/5 `Engine.ini` 精准调优与无效参数清理、Unity `boot.config`、对反作弊游戏禁用的离线一键 DXVK/DXVK-GPLAsync 以及 `前后对比` 指标）、兼容反作弊的 **CPU Sets**（`SetProcessDefaultCpuSets`，适用于 Intel P/E 混合架构与 AMD 双 CCD 处理器），并支持使用任意已配置密钥（Gemini、DeepSeek、Claude 或 ChatGPT，自动回退）从 PCGamingWiki 查询 .exe、图形 API、反作弊与原生 HDR。
- **性能监视：** 通过快捷键在游戏上方显示紧凑条和完整面板，页面内提供紧凑可点击游戏列表与 **选项指南** 卡片。测量 FPS、1% 和 0.1% 低帧、帧时间、PresentMon 级 ETW 遥测（`display_ms`、`iflip_drops`）、零 AI 实时 **卡顿雷达**、CPU、GPU、显存、内存、温度（CPU 需可选的 **PawnIO** 驱动）及电源计划。配备多模式 **限制器 2.0**（非 VRR 屏幕默认 `Front-Edge`、VRR 适用 `Async`、`Reflex`、`Latent Sync`、`MWAITX`/`TPAUSE` 硬件等待）、带 VRR/OLED 下限与 **帧生成保护（FG Guard）** 的 **动态** 上限、**Swapchain 升级**，并在 DirectX 9–12、OpenGL 和 Vulkan 中实时控帧（遇到反作弊或注入失败时回退到 NVIDIA 驱动限制）。可在游戏内打开着色器与 Prisma HDR 菜单并显示 GPU 开销，按游戏切换 DLSS 配置、自动 HDR 和电源计划，自动开启 Windows HDR。需以管理员身份运行 Prisma；独占全屏下监视条可能无法显示。
- **数据日志：** 可在“性能监视”页面或游戏内通过快捷键开启。将每一帧、每一秒、游戏各线程 CPU 占用（反作弊游戏中关闭）、NVIDIA GPU 遥测及卡顿雷达的逐次尖峰文件 **`engasgos.csv`** 保存到 `文档\Prisma\Logs`，并在 `resumo.txt` 中附上完整的会话、限制器与帧生成摘要。
- **电源：** 检测到游戏或高负载时在重制的 **Prisma 空闲** 与 **Prisma 游戏** 电源计划之间自动切换（同时针对交流电源 AC 与电池 DC 调优，兼容 Modern Standby `S0ix` 和 AMD X3D 双 CCD），无负载 60 秒后切回空闲。提供可视化电源流向视图、最近 2 小时时间线、包含隐藏项的完整 Windows 电源选项编辑器以及 `.pow` 导入/导出。
- **按游戏配置：** 记住每个程序的音量。
- **全屏化工具：** 把当前窗口变成无边框全屏，保持游戏比例并加黑边（也可拉伸或整数缩放），低于显示器分辨率时可选放大滤镜（FSR、NIS、Lanczos、xBR、ScaleFX），并支持按程序自动应用。
- **着色器（测试中）：** 在游戏上方叠加或通过注入方式（支持 32/64 位 DX9–12、OpenGL 与 Vulkan）运行 RetroArch 滤镜（`.slangp`：CRT、扫描线、NTSC、锐化），提供可搜索的游戏配置标签页、页面内下载滤镜库、参数滑块与游戏内菜单。
- **快捷键：** 自定义键盘快捷键，用于打开程序或触发任意 Prisma 功能与页面（可选管理员身份）。
- **声音：** 按程序设置音量与输出/输入设备、配合修饰键用多媒体音量键仅调节当前程序、固定程序、一键切换默认输出/输入与均衡器配置的快捷键、防止 HDMI/Dolby 吞字头的 **保持声音唤醒**、按输出设备独立的参数式或图形式均衡器（兼容 Equalizer APO/Peace/AutoEQ/REW 配置，支持 5.1 和 7.1 声道增益与延迟并在静音缓冲下平滑排空延迟尾音，可直接从页面安装引擎），以及 **Surround DTS 5.1**（`声音 > Surround 环绕声`）：纯 Rust 实现的低延迟（`10.67 ms`、`1509.75 kbps`）DTS Core 5.1 直通桥接至独占 HDMI/eARC，基于 `CABLE Input` 直通环回并提供 VB-CABLE 7.1 一键自动配置、DTS 编码前的实时 6 声道 5.1 均衡器（绕过空间音效与 SysFx）、零中断实时扬声器及 25 ms 同步测试和 5 层默认输出设备保护恢复。
- **小组件：** 在所有内容上方显示 CPU、GPU、内存、显存、温度、电源计划、HDR 和 VRR，共四种样式；“胶囊”样式可固定在 Windows 11 任务栏上，点击即可打开详细面板。
- **HDR（测试中）：** 显示器模式、当前校准配置、声明亮度、Dolby Vision 与音频格式只读面板，按电视画面模式保存的全屏校准图，声音延迟测试以及 **游戏 HDR** 卡片（Windows 默认、关闭、自动 HDR、自动 HDR 10 位、RTX HDR 或适用于 DX9、DX11、DX12、OpenGL 和 Vulkan 的 **Prisma HDR**，含默认自动模式、0–400 nits 界面/HUD 亮度分离、`Ctrl + Alt + I` 游戏内实时菜单、无需配置 Steam 启动项即可直接从 Prisma **以 HDR 打开**，并集成 Prisma Launcher）。带反作弊的游戏不支持 Prisma HDR。
- **NVIDIA 驱动：** 仅限 NVIDIA 显卡。管理全局或单游戏驱动配置中的实用选项（同步与帧率、适用于 VRR/OLED 屏幕的 G-SYNC LFC 倍率 `vrrFrameSplitBehavior`、DLSS 与帧生成、抗锯齿与锐化、纹理、RTX HDR 与指示器、着色器缓存健康度及系统选项），悬停查看说明，首次修改前自动备份全部驱动配置。
- **捕获：** 带标注截图（区域、全屏、鼠标所在显示器或窗口客户区）及 AV1、HEVC、H.264 视频录制，支持 SDR 或 HDR10，可录系统全局声音或仅目标窗口声音。
- **回放：** 在游戏模式下，把最后几秒保存在内存中。
- **屏幕共享（测试中）：** 通过互联网显示并控制另一台电脑，用于远程访问或异地同屏联机，无需账号，全程基于 `iroh` 端到端加密。支持短代码或 `prismashare.github.io` 链接配对、按设备分配权限、最多 4 个虚拟 Xbox 手柄（ViGEmBus 或 VIIPER，可选 **始终连接** 或 **仅在运行游戏时连接**，并隔离主机的桌面映射模式）、可选锁屏/UAC 系统服务、最高 HDR10 4:4:4 编解码（局域网/VPN 下的 PyroWave，以及带 Reed-Solomon FEC 与 Opus 音频的 AV1/HEVC/H.264）、单窗口共享、无视频 **鼠标和键盘**（类似 Deskflow）、**仅声音**（类似 AudioRelay）、通过 VB-CABLE 转发观看方麦克风、主机麦克风启用提示、会话期间正常显示 Prisma 悬浮层而不出现黑块、直连或经由另一台已配对电脑中转的 Wake on LAN（**开机**）、按观看方分辨率/刷新率开启的可选 **虚拟屏幕**，以及 **文件** 标签页（在已配对电脑间直接进行多端 P2P 文件与文件夹传输，支持断点续传、`BLAKE3` 校验、资源管理器右键 **在 Prisma 中共享** 与 Prisma Launcher 集成）。
- **手柄（测试中）：** USB 与蓝牙实时读取、摇杆/扳机测试、连接与低电量通知（同时支持通过有线和蓝牙在手柄扬声器播放提示音：DualSense 采用 Opus，DualShock 4 采用 SBC），支持 DualSense、DualShock 4、Xbox、DirectInput（飞行摇杆与方向盘）、D 模式下的 8BitDo、Switch Pro 手柄，以及原生 **Steam Input** HID 手柄（有线/接收器/BLE **Valve Steam Controller**、**Valve Steam Deck** 和 **HORI Wireless HORIPAD for Steam**，含背键、触摸板和六轴陀螺仪/加速度计）。提供 DualSense 自适应扳机（`透传`、`关闭`、`刚性`、`段落点击`、`震动`）、按键/扳机/摇杆与电脑音频回环触觉反馈（USB 与蓝牙）、可搜索的游戏配置、图层、宏、键鼠重映射、快捷文本、连发、手柄环形键盘、最多 64 项轮盘菜单、手柄操控 Prisma 窗口、陀螺仪/触摸板/Flick stick、灯条、DSX UDP 模组（端口 6969）、可选 VIIPER Xbox 桥接以及通过 **HidHide** 对游戏隐藏实体手柄。
- **Backup：** 面向 Google 云端硬盘的云备份（**Prisma Backup**），内置 OAuth 客户端（可直接点击登录而无需自行配置 Google Cloud，也支持导入自定义 `client.json`），支持文件夹与单文件备份、选择树、自动排除构建/依赖/缓存目录（`node_modules`、`target`、`.venv` 等）、定时计划（新添加的文件夹默认处于 **仅手动** 模式以便先设好规则再上传）、内存上传测速、上传限速（`MB/s`）、带即时模拟的双向删除/下载同步以及资源管理器右键 **上传到云端硬盘**。同时包含 **存档** 标签页（与 Prisma Launcher 和 Steam Cloud 联动的电脑游戏与模拟器存档备份/恢复）、**Drive 应用** 标签页（本地只读监控桌面版 Google 云端硬盘 `DriveFS`）以及 **种子** 子标签页（通过 WebUI 控制本地 **qBittorrent**，凭据保存在 Windows 凭据管理器中，带支持 5 万+ 文件的虚拟化选择树，可在本地磁盘配额〔默认 100 GB〕内采用滑动窗口将大型多文件种子直接归档至 `Prisma Arquivo/<torrent>/...`，仅在云端硬盘确认大小和 SHA-256 一致后删除本地文件，遇到云端硬盘每日 750 GB 上限时自动暂停/续传，并在电脑重启后自动恢复）。
- **提醒：** 自定义分类、重要程度、重复周期（单次、每天、每周、每月、每 N 分钟/小时）、稍后提醒、搜索筛选与可配置历史上限（10–200），4 种悬浮通知卡片样式（可选覆盖独占全屏）与 4 种 WASAPI 提示音，安全的 `http`/`https` 链接与本地程序触发器，可选 **Telegram** 机器人推送（令牌保存在 Windows 凭据管理器中），以及通过 Google 云端硬盘和实时 P2P（`iroh`）跨电脑同步。
- **下载：** 多连接、多镜像 HTTP/2 + `Range` 下载管理器（`Accept-Ranges` 探测、`416`/`503` 自动退避、按文件类别自动分目录、全局限速与测速基准），原生并行 HLS（`.m3u8`）流抓取及可选一键集成 **`yt-dlp`**（校验官方 `SHA2-256SUMS`）与 **`ffmpeg`**（音画同步 `.ts → .mp4` 转换、可选 `360p` 至 `4K` / **最佳画质** 或 **仅音频** `.mp3`），实时悬浮通知，退出时干净终止子进程，并附带 **Chromium 与 Firefox 浏览器扩展**（`extensions/prisma-dl`，通过 `Native Messaging` 与 `127.0.0.1:17890` 本地令牌自动配对，Cookie 与请求头经临时配置文件传递而不暴露在命令行中）。
- **Prisma Launcher：** 游戏启动器通过仅当前 Windows 用户可访问的私有管道（`prisma-link`）控制本机 Prisma：性能监视、电源计划、无边框窗口、音量、以 HDR 启动、NVIDIA 驱动选项、截图与录制、回放、临时屏幕共享邀请与定向 P2P 文件传输、云端存档槽、手柄配置及各大商店游戏库。
- **报告问题与崩溃报告：** 窗口顶部的虫子按钮会在浏览器中打开已填好信息的 GitHub 问题页（不含用户名、电脑名或文件路径），支持自动保存草稿、截图并打上 **像素马赛克遮挡**（复制到剪贴板以便按 Ctrl+V 粘贴）、本地保存脱敏 **`.zip`** 报告包预览，以及 **一键自检**；若 Prisma 崩溃，会在数据目录本地保存报告并在下次启动时提醒。

![Windows 调整配置](docs/profiles.png)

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
- Prisma 对系统的所有更改都记录在其数据文件夹的 `acoes.log` 中（另有 Windows 调整、诊断和引擎优化器的可回滚日志）。
- H.264 没有 10 位模式：录制 HDR10 时改用 HEVC。
- 受保护的内容（如 Netflix）在捕获中会显示为黑色。
- 屏幕共享处于测试阶段。没有直连路径或 VPN 时，连接会经过 n0 的公共中继（端到端加密）。短代码会在三个公共名称中继（dns.iroh.link、relay.pkarr.org 和 pkarr.pubky.org）上保留所选的时间，带签名且不含任何能识别你的信息；如果都没有响应，长邀请无需它们也能使用。仅当主机在“网络”标签页安装可选的 VB-CABLE 时，才会转发观看方的麦克风。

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

可选的外部工具不随 Prisma 内置，仅在你在对应页面主动请求时从官方来源下载：“手柄”标签页的 **ViGEmBus**、**HidHide**（MIT，Nefarius）和 **VIIPER**；“屏幕共享 -> 网络”标签页的 **Virtual Display Driver / NefCon** 与 **VB-CABLE**（VB-Audio，捐赠软件：商业用途需购买授权）；“游戏”标签页引擎优化器中的 **DXVK / DXVK-GPLAsync**；以及“下载”标签页中的 **yt-dlp**（Unlicense，经 `SHA2-256SUMS` 校验，该页面在存在 `ffmpeg` 时也会调用系统 `PATH` 或 `tools` 目录下的 `ffmpeg`）。

## 许可证

[PolyForm Noncommercial 1.0.0](LICENSE)。你可以出于任何非商业目的使用、修改和分享 Prisma。出售或商业使用需要另外获得作者许可。

发布版本的方法见[英文 README](README.md#publishing-a-version)。

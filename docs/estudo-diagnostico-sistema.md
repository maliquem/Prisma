# Estudo: Diagnóstico determinístico do sistema no Prisma (sem IA)

Serve para: especificar um motor completo de varredura, correlação de causa raiz, propostas automáticas com aviso de risco e guias passo a passo no Prisma, 100% em código/scripts locais (zero IA).
Estado (2026-12-11): Fases 1–4 implementadas, revisadas (`watcher` + `analise`) e auditadas visualmente (PT/EN/RU) no branch `feat/diagnostico-sistema` (`src/sys/diag/`, `src/pages/diag.rs`, `pages/tools.rs`, `events.rs`, `nvml.rs`, `disks.rs`, `fileinfo.rs`, `reg.rs`, `pages/tweaks.rs`, `remap.rs`, `res/*.tsv`, `docs/MAPA.md`).
Próximo passo: aprovação da usuária no branch `feat/diagnostico-sistema` para merge em `master`.
Detalhado em: arquitetura (seção 2), 8 domínios de varredura (seção 3), regras de correlação (seção 4), catálogo de reparos com risco (seção 5) e fases (seção 8).

---

## 1. O que o Prisma já tem (reuso direto)

- `src/sys/audit.rs`: 11 checagens estáticas só-leitura (HVCI via `NtQuerySystemInformation(103)`, HAGS, pagefile ligado, deprovisioned, telemetria, `TrustedInstaller`, `RebootPending`, `events::crashes(90)`, `Windows.old`, build); exibido na aba `Auditoria` de `src/pages/tweaks.rs`.
- `src/sys/events.rs`: consulta nativa ao Event Log via `EvtQuery`/`EvtNext`/`EvtRender` (XML, sem Admin no `System`); hoje fixo em `w!("System")` — basta parametrizar o canal.
- `src/sys/disks.rs`: listagem física + volumes + SMART nativo (NVMe, ATA, SAT/USB) + `events::bad_blocks(30)` + gerador validado de scripts elevados (`disks::script`, `refuse` bloqueando disco do Windows).
- `src/sys/nvml.rs`: carrega `nvml.dll` e já lê `pcie_gen`, `pcie_width`, `reasons`, `temp`, `watts`, `power_limit`, `max_mhz`.
- `src/sys/perf.rs`: `PdhAddEnglishCounterW` (independente do idioma do Windows) para GPU engines, RAM (`Modified`, `Standby`, `Free`) e `% Processor Performance` por thread.
- `src/sys/powerplan.rs`: lê e escreve todas as configurações de planos de energia (inclusive ocultas) via `PowerReadACValueIndex`/`PowerWriteACValueIndex`, mais `has_battery()`.
- `src/sys/tweaks.rs`: catálogo de ajustes com classes de reversão (`R1` na hora, `R2` reinício, `R3` loja) e diário que captura o valor anterior real (inclusive "não existia") e só desfaz se ninguém alterou depois.
- `src/sys/tools.rs` e `src/pages/tools.rs`: executor de etapas (`Cmd`/`Native`) com saída ao vivo, detecção de página de código (`Oem`/`Ansi`/`Utf8`/`Utf16`), veredito e fluxos prontos (`Id::Copy` robocopy resiliente, `Id::Repair` DISM+SFC, `Id::Firmware` reiniciar na BIOS, `Id::Advanced` modo avançado, `Id::Drivers`, `Id::Memory`).
- `src/sys/erase.rs` e `src/sys/winupd.rs`: padrão seguro de elevação UAC via arquivo/argumento estritamente validado (`--erase-admin-file=`, `--wu=`).
- `src/sys/drs.rs`, `src/sys/cputemp.rs` (PawnIO), `src/sys/services.rs`, `src/sys/procs.rs`, `src/sys/reg.rs`, `src/sys/hdr.rs`, `src/sys/stores.rs`.

## 2. Arquitetura proposta (4 camadas, zero IA)

- Pasta de motor: `src/sys/diag/` (`mod.rs`, `collect.rs`, `pci.rs`, `smbios.rs`, `pool.rs`, `timeline.rs`, `rules.rs`, `fixes.rs`, `guides.rs`, `baseline.rs`).
- Camada 1 — Coletores (`collect.rs`): somente leitura, paralelos por domínio com timeout individual (ex.: `5 s` por coletor para disco travado não travar a varredura); meta total `< 3 s` em PC saudável; 100% Win32/NTAPI/SetupAPI/PDH/EvtLog/SMBIOS/NVML (zero PowerShell na coleta).
- Saída da Camada 1: `SystemSnapshot` serializável (`serde::Serialize`/`Deserialize`) → permite testes unitários com fixtures sintéticas, exportação técnica sem dados pessoais e comparação `Antes → Depois`.
- Camada 2 — Motor de regras e correlação (`rules.rs`): funções puras `fn(&SystemSnapshot) -> Vec<Diagnosis>`; agrupa sintomas dispersos em causa raiz única com `Severity` (`Critico`, `Alto`, `Medio`, `Dica`, `Ok`) e `Confidence` (`Comprovado`, `Forte`, `Indicativo`).
- Camada 3 — Propostas e guias (`fixes.rs`, `guides.rs`): cada `Diagnosis` anexa evidências numéricas exatas, zero ou mais `AutoFix` tipados por nível de risco (`S1`/`S2`/`S3`) com `risk_warning` obrigatório, e/ou `StepGuide` (passo a passo manual, pré-checagens automáticas, blocos copiáveis e atalhos para telas do Prisma/Windows).
- Camada 4 — Execução e reversão:
  - `S1` sem Admin roda em thread de trabalho; `S2`/`S3` com Admin rodam em um único batch elevado (`--diag-apply=<arquivo-json-temp>`), com allowlist estrita de enum `FixOp` (nunca executa string/script arbitrário) e validação de caminho/reparse point igual a `sys/erase.rs:read_admin_file_in`.
  - Toda mudança grava estado anterior em `%APPDATA%\Prisma\diag_journal.json` (mesma regra de `tweaks.rs`: só desfaz se ninguém alterou depois) e gera comparação automática na próxima varredura.

## 3. Catálogo completo de varredura (8 domínios)

### 3.1 Hardware, PCIe, BIOS/SMBIOS, RAM e CPU/Térmica

| Verificação | API / Fonte nativa (sem Admin onde indicado) | Regra de detecção |
|---|---|---|
| Largura e geração PCIe (GPU, NVMe, placas) | `SetupDiGetClassDevsW` + `SetupDiGetDevicePropertyW` (`DEVPKEY_PciDevice_CurrentLinkWidth/MaxLinkWidth/CurrentLinkSpeed/MaxLinkSpeed`, `DEVPKEY_Device_Parent`, `LocationPaths`) + NVML (`GetCurr/MaxPcieLinkWidth`, `GetPcieReplayCounter`) | `CurrentWidth < MaxWidth` com porta pai `MaxWidth >= 16` → `Critico` (contato/slot/riser/BIOS; largura nunca reduz por economia); `ReplayCounter > 0` em crescimento → `Alto` |
| Re-Size BAR (BAR1) | NVML `nvmlDeviceGetBAR1MemoryInfo` (NVIDIA) / DXGI/SetupAPI recurso de memória (AMD/Intel) | GPU moderna (`>= 8 GB` VRAM) com `BAR1 <= 256 MiB` → `Dica`/`Medio` (religar `Above 4G` + `Re-Size BAR` na BIOS) |
| Idade da BIOS e modelo exato da placa | `GetSystemFirmwareTable('RSMB', 0)` (`Type 0` BIOS, `Type 2` BaseBoard) — `< 1 ms`, sem WMI | BIOS > 24 meses (ou anterior à data da GPU/CPU) → `Medio` (`Alto` se somado a `PCIe` degradado ou `nvlddmkm 153`); exibe modelo exato (`TUF GAMING B550M-PLUS (WI-FI)` ≠ `WIFI II`) |
| RAM (XMP/DOCP, canais, pentes misturados) | SMBIOS `Type 17` (`Size`, `Speed`, `ConfiguredClockSpeed`, `DeviceLocator`, `BankLocator`) | `ConfiguredClockSpeed < Speed` → `Medio` (XMP/DOCP desligado); 1 pente ou 2 pentes no mesmo canal → `Medio` (single-channel); velocidades misturadas → `Dica` |
| CPU travada (`PROCHOT` / throttling) | PDH `\Processor Information(_Total)\% Processor Performance`, `% Performance Limit`, `Performance Limit Flags`, `Processor Frequency` + `cputemp.rs` + `System` `Kernel-Processor-Power` IDs `35`/`37` | `% Perf < 45%` com uso > 20%, ou `Event 37` repetido, ou `CpuTemp >= 92°C` em carga moderada → `Alto`/`Critico` |
| Virtualização / VBS / HVCI | `Hyper-V-Hypervisor` ID `42` (SVM/VT-x ausente), `Kernel-Boot` ID `124`, `audit::hvci_running()` | `ID 42` no último boot → `Alto` (`SVM`/`VT-x` desligado na BIOS); HVCI → mantém aviso informativo atual |
| Pré-checagem de segurança para BIOS | BitLocker sem Admin via COM `Shell.Application` (`System.Volume.BitLockerProtection`: `1` ligado, `2` desligado); tipo de conta (`NetUserGetInfo` / registro `IdentityStore` → Conta Microsoft) | Antes de qualquer guia de BIOS: alerta vermelho se BitLocker `== 1` (exige salvar chave de recuperação) e aviso se Conta Microsoft (ter senha/Authenticator para redefinir PIN Windows Hello) |
| Falhas de hardware e BSODs | `System`: `WHEA-Logger` (`1`, `18`, `19`, `20`), `WER-SystemErrorReporting` (`1001`), `Kernel-Power` (`41`); pasta `C:\Windows\Minidump` e `C:\Windows\LiveKernelReports\WATCHDOG` | Decodificador estático dos ~25 BugChecks principais (`0x10E`, `0x116`, `0x119`, `0x124`, `0x133`, `0x1A`, `0x3B`, `0x50`, `0x7A`, `0x9F`, `0xEF`, etc.) com causa e próximo passo; `WHEA` > 0 → `Alto`/`Critico` |

### 3.2 Discos, Armazenamento, SMART e Espaço em `C:`

| Verificação | API / Fonte nativa | Regra de detecção |
|---|---|---|
| Saúde física (SMART + erros de kernel) | `disks.rs` (SMART NVMe/ATA/SAT) + `System` (`disk` `7`/`11`/`51`/`153`/`157`, `storahci`/`stornvme` `129`, `Ntfs` `55`) + `Storage-ClassPnP/Operational` (`500`/`502`/`505`) | `Pending > 0` ou `Uncorrectable > 0` ou `disk 7 >= 5` ou `storahci 129 >= 3` → `Critico` (bloqueia `chkdsk /r`, orienta backup primeiro e depois `Offline`/troca); `Pending` baixo sem erro de I/O (`N:` com 16) → `Alto` (alerta preventivo de backup) |
| Travamentos de E/S > 30 s | `Microsoft-Windows-Ntfs/Operational` ID `147` (XML: `ProcessName`, `VolumeName`, `DeviceModel`, `DeviceSerial`, `LatencyMs`, `IoType`) | Qualquer `ID 147` nos últimos 30 dias → aponta volume, modelo, processo e latência exata em ms; `Volume flush` durante desligamento entra na correlação 4.1 |
| Espaço livre crítico em `C:` e SSDs | `GetDiskFreeSpaceExW` + `disks.rs` (`ssd`) + `System` `Volsnap` IDs `6`/`15`/`36` | `C:` `< 15%` ou `< 30 GB` livres → `Medio`; `< 8%` ou `< 20 GB` ou `Volsnap 36/6/15` → `Critico` (degradação grave de cache SLC em SSD QLC/DRAM-less) |
| Caches seguros e explosão de `%TEMP%` | Varredura limitada (sem seguir junções, `FILE_ATTRIBUTE_REPARSE_POINT`) em `%TEMP%`, `pip\cache`, `npm-cache`, `D3DSCache`, `NVIDIA App\UpdateFramework\ota-artifacts`, `Windows\Temp`, `SoftwareDistribution\Download`, `Windows.old` | Total limpável `>= 3 GB` ou `> 2.000` pastas órfãs em `%TEMP%` (ex.: `.tmpXXXXXX` > 2d) → `Medio` + proposta `S1`/`S2` (preservando `NGX`/DLSS e pastas nomeadas do usuário) |
| TRIM desativado | Registro `HKLM\SYSTEM\CurrentControlSet\Control\FileSystem` (`DisableDeleteNotify`, `NtfsDisableDeleteNotify`) | Valor `== 1` com SSD presente → `Alto` + proposta `S1`/`S2` (`fsutil behavior set DisableDeleteNotify 0`) |

### 3.3 Linha do Tempo de Desligamento, Reinício e Boot

- Reconstrói os últimos 10 ciclos lendo `System` (sem Admin) + canais operacionais:
  - Fase 1 (Apps/Serviços): `User32 1074` → `EventLog 6006`. Se `> 30 s`, lê `winsrvext 100` (processo atrasando), `SCM 7043` (pré-desligamento), `Application 1530` (perfil de usuário preso), `ClearPageFileAtShutdown`, `WaitToKillServiceTimeout`.
  - Fase 2 (Kernel/Drivers/Flush): `Kernel-Power 109` → `Kernel-Power 577` / `Kernel-General 13`. Se `> 20 s`, cruza janela `[t109 - 5s, t577 + 5s]` com `Ntfs/Operational 147` (`Volume flush`) e `Microsoft-Windows-VHDMP-Operational` (desmontagem de VHD, ex.: Bitdefender +20 s).
  - Fase 3 (Boot Kernel): `Kernel-General 12` → `Wininit 12`. Se `> 35 s`, acha o maior intervalo (`gap > 5 s`) entre eventos `Microsoft-Windows-Ntfs 98` (montagem de cada volume) e `Kernel-PnP 219` (`WUDFRd` timeout).
  - Fase 4 (Shell/Logon): `Wininit 12` → `EventLog 6005` + `Application 1002` (`Winlogon` reiniciando `userinit.exe`).
  - Canal extra quando elevado: `Microsoft-Windows-Diagnostics-Performance/Operational` (`100..110`, `200..210`).
- Resultado: atribuição percentual exata (ex.: *"Reinício de 4m30s: 99,9% (270,2 s) em `Volume flush` de `F:` (`ST3000DM001`)"*).

### 3.4 Memória, Vazamento de Kernel Pool, Pagefile e OOM

| Verificação | API / Fonte nativa | Regra de detecção |
|---|---|---|
| Kernel Pool (`NonPaged` e `Paged`) e dono por tag | `NtQuerySystemInformation(22 = SystemPoolTagInformation)` (funciona sem Admin!) + 2 amostras separadas por `3 s` | `NonPaged > 900 MB` (ou `> 3,5%` da RAM) ou crescimento contínuo → `Alto`/`Critico`; mapeia top 10 tags via tabela estática (~150 drivers conhecidos: Bitdefender `#*`/`gnpa`/`VLhb`, NVIDIA `NVRM`, FilterMgr `FM*`, NTFS `Nt*`/`File`, Killer `Ndu`, HidHide `Tag1`) + fallback busca 4 bytes nos `.sys` de terceiros ativos (cacheado por mtime) |
| Exclusões de antivírus com Autodefesa | Detecta presença de drivers AV (`atc.sys`/`bdservicehost`, Kaspersky, Avast, McAfee) + inflação de `NonPaged`/`FMfn` | Gera guia com lista real e verificada no PC (`CARGO_HOME`, `RUSTUP_HOME`, `libraryfolders.vdf` da Steam, `%TEMP%`, pastas de projeto/dev, `pagefile.sys`) + botão Copiar + regra fixa de nunca excluir `Downloads`/navegadores |
| OOM recorrente (`Commit Limit`) | `System` `Resource-Exhaustion-Detector` ID `2004` (últimos 60 dias) + `GlobalMemoryStatusEx` | `>= 3` eventos em 30 dias → `Alto`; extrai top processos citados e compara soma deles contra o teto de commit (se soma `<<` teto, sinaliza acúmulo de kernel pool / múltiplos processos em uptime longo) |
| `pagefile.sys` mal dimensionado ou estrangulando `C:` | Registro `Memory Management\PagingFiles` + `GlobalMemoryStatusEx` + volumes em SSDs (`disks.rs`) | Desligado → `Critico`; fixo `>= 16 GB` em `C:` com `C:` `< 25 GB` livres havendo outra partição NTFS no mesmo NVMe/SSD com `> 80 GB` livres → `Alto` + proposta `S2` (mover para gerenciado pelo sistema, com aviso sobre dumps BSOD) |
| Vazamento de processo (RAM / Handles / GDI / USER) | `procs.rs` + `GetProcessHandleCount` + `GetGuiResources(GR_GDIOBJECTS / GR_USEROBJECTS)` | `GDI > 5.000` ou `USER > 5.000` (teto Windows = `10.000`) → `Critico`; `Handles > 15.000` (fora `System`/`svchost`) → `Alto` |
| Driver Verifier esquecido ativo | Registro `Memory Management\VerifyDrivers` | Chave não vazia → `Critico` (causa queda severa de FPS e BSODs) + proposta `S2` (`verifier /reset`) |

### 3.5 Vídeo, Monitor, GPU, Overlays e Cadência de Quadros

| Verificação | API / Fonte nativa | Regra de detecção |
|---|---|---|
| Erros de GPU / TDR | `System`: `nvlddmkm` (`153`/`13`/`14`/`0`), `amdkmdag`/`amdwddmg`, `Display` (`4101`) + `LiveKernelReports\WATCHDOG` | `>= 3` em 30 dias (ou `>= 1` nos últimos 3 dias) → `Alto`/`Critico`; correlaciona com PCIe (4.2) e driver |
| Taxa de atualização do monitor errada | `EnumDisplaySettingsW(ENUM_CURRENT_SETTINGS)` vs maior `dmDisplayFrequency` na mesma resolução | Monitor `>= 120 Hz` rodando em `<= 60 Hz` → `Alto` + atalho para Tela do Windows |
| Energia da GPU presa em `P0` no idle | `nvml.rs` (`util < 5%`, `watts > 30 W`, `pstate == P0`) + `drs.rs` (`0x1057EB71 == 1`) | Se `0x1057EB71 == 1` (*Desempenho máximo*) no perfil global → `Medio` + proposta `S1` (voltar global para *Padrão / Desempenho ideal* via `drs::write`) |
| `EDID_OVERRIDE`, HAGS, MPO, VRR | Registro `Enum\DISPLAY\*\EDID_OVERRIDE`, `GraphicsDrivers\HwSchMode`, `UnsupportedMonitorModesAllowed`, `Dwm\OverlayTestMode`, `DirectXUserGlobalSettings` | Informativo/correlação quando há `nvlddmkm 153` ou reclamação de queda de frames em TV HDMI 2.1/VRR (sugere teste `Win+Ctrl+Shift+B` e toggle reversível de MPO/HAGS) |
| Camadas Vulkan implícitas (`ImplicitLayers`) | Registro `HKLM`/`HKCU`/`WOW6432Node\SOFTWARE\Khronos\Vulkan\ImplicitLayers` | `.json` inexistente no disco → `Medio` + limpeza `S1`; camadas pesadas de profiler/debug ativas globalmente (`Nsight`, `RenderDoc`, `Overwolf`) → `Medio`/`Dica` com aviso |
| Múltiplos overlays ativos | `procs.rs` (Overwolf, RTSS, Special K, Discord, Steam, NVIDIA Overlay, Wallpaper Engine) | `>= 3` hooks/overlays simultâneos → `Dica` de conflito em jogos/DWM |

### 3.6 Drivers, Dispositivos PnP, USB, DPC/Interrupções e Serviços

| Verificação | API / Fonte nativa | Regra de detecção |
|---|---|---|
| Dispositivos com falha PnP | `SetupDiGetClassDevsW` + `CM_Get_DevNode_Status` (`DN_HAS_PROBLEM`, código `CM_PROB_*`) | Ignora `CM_PROB_DISABLED` (opcional em detalhes); destaca `CM_PROB_FAILED_START`/`FAILED_INSTALL` + `Kernel-PnP 219` (`WUDFRd` `0xC0000365`) |
| Drivers de kernel antigos, duplicados ou arriscados | `EnumServicesStatusExW(SERVICE_DRIVER)` + `GetFileVersionInfoW` + assinatura + data do arquivo `.sys` | Terceiros `> 6 anos` rodando em kernel (ex.: `BazisVirtualCDBus` 2015, `Oculus_ViGEmBus` 2017); par duplicado conhecido (`Oculus_ViGEmBus` + `ViGEmBus`); *Win 7 DDK*; filtros superiores em `USBHUB3` (`UpperFilters`) |
| Chipset / Rede / GPU defasados | `SetupDiGetDevicePropertyW` (`DEVPKEY_Device_DriverDate`, `DriverVersion`) | Chipset AMD/Intel `> 18 meses`, LAN/Wi-Fi `> 24 meses`, GPU `> 6 meses` → `Medio` + link oficial do fabricante |
| Tempestade de DPC / Interrupções / Timer | PDH `\Processor Information(_Total)\% DPC Time`, `% Interrupt Time` (amostra `2 s`) + `NtQueryTimerResolution` | `DPC > 5%` ou `Int > 5%` em idle → `Alto` (causa stutter global e travamento de áudio) |
| Rede com economia agressiva em desktop | Registro da classe `Net` (`{4d36e972-...}`): `PowerSavingMode`, `EEE`, `AdvancedEEE`, `GreenEthernet` | Ativo em desktop (`!has_battery()`) com placa Realtek/Intel → `Dica` + proposta `S2` |
| Falhas USB / Bluetooth | `Kernel-PnP/Configuration` (`411`, `442`), `USB\VID_0000&PID_0002`, `System` `HidBth` `2` / `BTHUSB` `7`/`16` | Falhas repetidas → alerta de porta/hub USB ou chipset/BIOS |
| Serviços caindo em loop e spam de erros | `System` `SCM` (`7034`, `7031`, `7009`, `7043`) + `Application` (`1000`, `1002`, `1530`, `4176`) + `WindowsUpdateClient 20` | Mesmo serviço em `7034` em `>= 2` boots (ex.: `ParsecVDAAC`) → `Medio` + proposta `S2` (desativar com reversão); `Winlogon 1002` repetido → `Medio`; mesmo `.exe` em `1000` `>= 5x/7d` → `Medio` |

### 3.7 Energia, Planos Ativos e Configurações do Windows

| Verificação | API / Fonte nativa | Regra de detecção |
|---|---|---|
| Spin-down de HDs (`DISKIDLE`) | `powerplan.rs` (`0012ee47.../6738e2c4...`) + `disks.rs` | `DISKIDLE > 0` com HD mecânico presente → `Medio` + proposta `S1` (`DISKIDLE = 0` nos planos AC) |
| Suspensão seletiva USB (`USB_SUSP`) | `powerplan.rs` (`2a737441.../48e6b7a6...`) + `!has_battery()` | Ativa em desktop com HDs USB externos ou erros USB/HID → `Medio` + proposta `S1` (`USB_SUSP = 0`) |
| PCIe ASPM (`ee12f906...`) | `powerplan.rs` (`501a4d13.../ee12f906...`) + `!has_battery()` | Ativo em desktop com GPU dedicada (`Alto` se houver `nvlddmkm 153` ou link PCIe degradado) → proposta `S1` (`ASPM = 0`) |
| CPU min/max no plano ativo | `powerplan.rs` (`PROCTHROTTLEMIN`, `PROCTHROTTLEMAX`) | `PROCTHROTTLEMAX < 100%` → `Critico` (CPU capada) + proposta `S1`; `PROCTHROTTLEMIN == 100%` em plano de repouso → `Dica` + proposta `S1` (`5%`) |
| Configs críticas de desligamento/sistema | Registro `HiberbootEnabled`, `ClearPageFileAtShutdown`, `WaitToKillServiceTimeout`, `Win32PrioritySeparation`, `RebootPending`, `TrustedInstaller` | `ClearPageFileAtShutdown == 1` → `Alto` + proposta `S2`; `WaitToKillServiceTimeout > 15000` → `Medio`; `HiberbootEnabled == 1` com uptime > 7d e falhas de driver → `Dica` + proposta `S2` |

### 3.8 Modo "Sintoma ao Vivo" (Comparador Bom vs Ruim, sem IA)

- Salva automaticamente `%APPDATA%\Prisma\diag_baseline.json` quando uma varredura termina sem achados `Critico`.
- Botão/atalho **"Estou sentindo o problema agora"** captura em `3 s`: `PCIe Gen/Width`, GPU clocks/`reasons`/watts/temp, CPU `% Perf`/`PerfLimit`/`DPC%`/`Int%`, `PoolNonpaged`/`PoolPaged` + top 5 tags, top 5 processos (CPU/RAM/Handles/GDI), e eventos dos últimos `3 min`.
- Calcula diff objetivo `Baseline → Agora` destacando só desvios reais (ex.: `PCIe 4.0 x16 → 1.1 x1`, `CPU Perf 108% → 14%`, `DPC 0% → 24%`, `PoolNP 450 MB → 3,1 GB (#FCI / atc.sys)`, `2x nvlddmkm 153 há 40s`).
- Se detectar quadro de queda de frames sem queda de CPU/DPC, orienta teste imediato `Win+Ctrl+Shift+B` na própria tela para separar handshake HDMI/DWM/driver vs barramento PCIe/hardware.

## 4. Regras de correlação cruzada (causa raiz unificada)

1. **Reinício/Desligamento lento (`C1`):** `delta(KP-109, KP-577) > 20 s` ∩ `Ntfs/Operational 147 (Volume flush)` na mesma janela → unifica `disk 7` + `storahci 129` + SMART + `ID 147` em 1 cartão `Critico` com % exata do atraso e plano `Backup → Offline → Desplugar SATA`.
2. **Boot lento (`C2`):** `delta(KG-12, Wininit-12) > 35 s` ∩ maior gap entre `Ntfs 98` (montagem de volume) ou `PnP 219` → atribui o atraso ao volume/dispositivo específico.
3. **Instabilidade PCIe / Drop de frames intermitente (`C3`):** (`GPU CurrentWidth < MaxWidth` ∨ `ReplayCounter > 0`) + (`nvlddmkm 153` ∨ `BugCheck 0x10E/0x116/0x119`) + (`BIOS > 24 meses`) → unifica em 1 diagnóstico `Critico` de link PCIe + guia em ordem (`pré-checagem BitLocker/PIN → reencaixe/slot/riser → Bifurcation/BIOS → teste Gen 3 → DDU`).
4. **Lentidão progressiva (`C4`):** (`PoolNonpaged > 900 MB` ∨ crescimento em 2 amostras) + (`OOM 2004 >= 3`) + (`C: < 15% livre` ∩ `pagefile fixo em C:`) → monta plano composto priorizado por impacto (`liberar C: + mover pagefile` + `exclusões do driver/AV culpado` + `reduzir carga base`).
5. **Controladora SATA compartilhada (`C5`):** disco com `disk 7` + `storahci 129` → lista quais outros discos saudáveis dividem a mesma porta/controladora SATA e avisa que os travamentos se propagam para eles.

## 5. Classificação de risco e catálogo de propostas automáticas

- Toda proposta automática exibe obrigatoriamente: **o que muda**, **se precisa Admin**, **se pede reinício**, **se é reversível no diário** e **aviso explícito de risco/efeito colateral**.
- Proibição absoluta (herdada de `tweaks.rs` e `disks.rs`): nunca desativa antivírus, nunca desativa UAC/Windows Update/HVCI automaticamente, nunca roda `chkdsk /r` em disco doente, nunca formata/apaga disco de boot ou pastas de usuário/dev (`Downloads`, `Documents`, `K:\src`, `build-dev`, `ref`/`gold`/`perfil`, `Prisma Launcher`).

| Tier | Regra de UI/execução | Melhorias automáticas candidatas | Aviso de risco obrigatório |
|---|---|---|---|
| **S1** Seguro | 1 clique, sem Admin, reversível na hora | `DISKIDLE = 0`, `USB_SUSP = 0`, `PCIE_ASPM = 0`, `PROCTHROTTLEMAX = 100%`, GPU global `Padrão/Desempenho ideal` (`drs.rs`), limpar caches verificados (`pip`, `npm`, `D3DSCache`, `%TEMP%` > 2d só prefixos seguros/órfãos), remover `.json` Vulkan inexistentes, `Flush DNS` | Sem perda de dados pessoais; shaders/caches são recriados automaticamente no próximo uso (1º carregamento pode levar segundos a mais); planos AC gastam ligeiramente mais energia em repouso |
| **S2** Moderado | Exige confirmação + UAC (batch único), reversível no diário (`diag_journal.json`), pode pedir reinício | Mover `pagefile.sys` para outro SSD/partição do mesmo NVMe (`0 0` gerenciado), limpar `NVIDIA App\UpdateFramework\ota-artifacts` (preservando `NGX`), desativar serviço quebrado em loop (`SCM 7034` repetido), desativar `Power Saving/EEE` da NIC, `ClearPageFileAtShutdown = 0`, `DisableDeleteNotify = 0` (TRIM), `verifier /reset`, desligar `Fast Startup`, alternar `MPO` (`OverlayTestMode`) para teste | **Pagefile fora de `C:`:** o Windows não grava dump de tela azul (BSOD) se não houver pagefile mínimo em `C:`; **Serviço desativado:** a função daquele app para até reativar no diário; **MPO/Fast Startup:** pede reinício |
| **S3** Alto impacto | Confirmação dupla (checkbox de ciência) + pré-checagens rígidas + UAC | Colocar disco secundário morrendo em **Offline** (`Set-Disk` validado por Modelo + Serial + UniqueId + `!IsBoot && !IsSystem`), desativar driver legado de terceiros sem uso, disparar `DISM + SFC` (`pages/tools.rs`) | **Disco Offline:** some do Explorer até religar no Gerenciamento de Disco (confirme que já copiou os dados importantes — botão direto para `Copiar dados` antes!); **Driver legado:** o periférico/app que depende dele deixará de funcionar até reverter |
| **Manual** Nunca automático | Só guia passo a passo (`StepGuide`) + botões Copiar / Atalhos | Reencaixe físico de GPU/cabo SATA, atualização de BIOS (com checklist personalizado de modelo, BitLocker, PIN, `DOCP`/`SVM`/`ReBAR`, teste `Gen 3`), colar exclusões no antivírus (Autodefesa), instalação de Chipset AMD/Intel, DDU em Modo de Segurança | Riscos físicos/firmware explicados no topo do guia (ex.: nunca desligar energia durante EZ Flash; salvar chave BitLocker se ativo) |

## 6. Integração com a UI do Prisma (Decidido)

- Página própria **`Diagnóstico`** na barra lateral (`src/pages/diag.rs`, `Page::Diag`, `NAV`, `ACTION_PAGES`, `ACTIONS` / Menu Radial e Atalhos conforme `docs/MAPA.md` seção 2.3; aba `Auditoria` de `pages/tweaks.rs` vira atalho/resumo apontando para `Diagnóstico` para evitar duplicação).
- Varredura padrão roda **sem UAC** (botão opcional **"Diagnóstico completo como Admin"** para SMART ao vivo, `Diagnostics-Performance` e `fsutil dirty`).
- Estrutura visual (mesmo sistema `src/ui/mod.rs` — cartões, cores `REC`/`WARN`/`ACCENT`/`MUTED`):
  - Cabeçalho: **"Fazer diagnóstico"** + **"Rodar como Admin"** (quando sem elevação) + **"Capturar sintoma agora"** + **"Exportar relatório"** + **"Desfazer"** (diário).
  - Resumo no topo: contagem por gravidade (`Crítico`, `Alto`, `Médio`, `OK`) + tempo do último reinício/boot + saúde rápida (`PCIe`, `Discos`, `Pool/RAM`, `C:`).
  - Cartões expansíveis por `Diagnosis`: badge de confiança (`Comprovado` / `Forte`), evidências exatas em lista curta, bloco **"Melhorias propostas"** (checkbox por item + pill de risco `S1`/`S2`/`S3` + caixa de aviso de risco visível antes de clicar em **"Aplicar selecionadas"**; itens `S3` exigem checkbox de ciência explícita) e bloco **"Passo a passo manual"** (checklist interativo + botão Copiar + atalhos para `BIOS`, `Copiar dados`, `Discos`, `Ferramentas`).
  - Pós-ação: banner **"Revalidar agora"** comparando métricas `Antes → Depois`.

## 7. Limites técnicos sem Admin (documentados no diagnóstico)

- Funciona **sem Admin**: `System` e `Application` Event Log, `Ntfs/Operational`, `Kernel-PnP/Configuration`, `Storage-ClassPnP/Operational`, `VHDMP-Operational`, `SetupAPI` (PCIe Gen/Width, drivers, `CM_PROB`), `GetSystemFirmwareTable(RSMB)` (BIOS/RAM/Placa), `NtQuerySystemInformation(22)` (Kernel Pool tags), `PDH` (CPU/DPC/Int/GPU/RAM), `NVML` (GPU PCIe/BAR1/clocks/temp/watts), `powerplan.rs` (leitura e escrita), `Shell.Application` (BitLocker), `GetDiskFreeSpaceExW`, `drs.rs` (leitura/escrita NVIDIA).
- Exige **Admin** (sinalizado na tela com botão opcional "Varredura profunda como Admin"): SMART direto via IOCTL (`disks.rs:read_health`), `Diagnostics-Performance/Operational`, `fsutil dirty query`, `powercfg /requests`, e aplicação dos reparos `S2`/`S3`.

## 8. Plano de implementação em fases

- **Fase 1 (Núcleo de coleta + regras de maior valor):** parametrizar `events.rs` por canal (`query_channel`); criar `src/sys/diag/` com `pci.rs` (SetupAPI PCIe Gen/Width + NVML Max/BAR1), `smbios.rs` (BIOS/Placa/RAM), `pool.rs` (`SystemPoolTagInformation` + tabela estática + scanner `.sys`), `timeline.rs` (boot/reinício + `Ntfs 147`), `collect.rs` e `rules.rs` (correlações C1–C5) + testes unitários com snapshots sintéticos (incluindo os casos reais medidos neste PC).
- **Fase 2 (UI de Diagnóstico + Guias passo a passo):** cartões expansíveis com evidência, severidade/confiança, guias personalizados (BIOS com pré-checagem BitLocker/PIN, exclusões de AV copiáveis, hardware PCIe/SATA) e exportação de relatório.
- **Fase 3 (Propostas automáticas + Batch elevado + Diário):** `fixes.rs` (`S1` direto + `S2`/`S3` via `--diag-apply=<json>` com allowlist estrita), avisos de risco obrigatórios, `diag_journal.json` reversível e comparador `Antes → Depois`.
- **Fase 4 (Modo "Sintoma ao Vivo" + cobertura restante):** `baseline.json` + captura de `3 s` + diff objetivo + atalho/Menu Radial (`remap::MORE` conforme regra 2.3 do `docs/MAPA.md`) + camadas Vulkan, taxa de monitor, DPC/ISR e drivers legados/duplicados.

## 9. Decisões fechadas (decisão dela, 2026-12-11)

1. **Lugar no Prisma:** página própria **`Diagnóstico`** na barra lateral (incluída em `ACTIONS`, Menu Radial e Atalhos; `Auditoria` em *Ajustes do Windows* redireciona/encolhe para não duplicar).
2. **Escopo de reparos automáticos:** incluir os 3 níveis (`S1` seguro sem Admin, `S2` moderado via batch elevado `--diag-apply` + diário reversível, `S3` alto impacto com confirmação dupla + pré-checagens rígidas).
3. **Elevação na varredura:** padrão **sem UAC**, com botão opcional **"Rodar diagnóstico completo como Admin"** (SMART ao vivo, `Diagnostics-Performance`, `fsutil dirty`).
4. **Modo "Sintoma ao Vivo":** incluído no escopo (Fase 4), com `baseline.json`, captura de `3 s`, diff `Normal → Agora` e atalho/Menu Radial.

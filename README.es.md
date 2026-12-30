<h1><picture><source media="(prefers-color-scheme: dark)" srcset="res/logo.svg"><img src="res/logo-on-light.svg" alt="Prisma" height="64"></picture></h1>

[English](README.md) · [Português (Brasil)](README.pt-BR.md) · **Español** · [Русский](README.ru.md) · [简体中文](README.zh-CN.md)

Una utilidad ligera para Windows 11, escrita entera en Rust con su propio motor Direct2D/DirectWrite y sin framework de interfaz (**0 MB** de VRAM dedicada de la GPU y liberación de búferes al minimizar). Vive en la bandeja, carga solo lo que está en uso y cabe en un único `Prisma.exe` (~31 MB, v5.0.0). Sustituye al Administrador de tareas y reúne las herramientas que los usuarios avanzados y quienes juegan en PC suelen juntar una a una.

**[Descargar la última versión](https://github.com/maliquem/Prisma/releases/latest)** · **[Guía: cada función explicada (en inglés)](docs/guide/GUIDE.md)**

[![Buy Me a Coffee at ko-fi.com](https://ko-fi.com/img/githubbutton_sm.svg)](https://ko-fi.com/maliquem)

![Prisma Hub — Inicio, franja de salud, módulos fijados e interruptores rápidos](docs/home.png)

## Capturas de pantalla

| Monitor y ProBalance | Rendimiento y Optimizador de RAM |
| --- | --- |
| ![Monitor con topología física de núcleos y ProBalance](docs/monitor.png) | ![Gráficos de Rendimiento y optimizador de RAM/Standby en 2 niveles](docs/perf.png) |
| **Diagnóstico (12 Correlaciones)** | **Paleta de Comandos (`Ctrl + K`)** |
| ![Diagnóstico determinista en 4 capas](docs/diag.png) | ![Paleta Ctrl+K sobre Prisma Hub](docs/palette.png) |
| **Medidor y Limitador 2.0** | **Widget Flotante y en Barra de Tareas** |
| ![Medidor y controles del Limitador 2.0](docs/meter.png) | ![Estilos del Widget y 11 opciones de telemetría](docs/widget.png) |
| **Surround DTS 5.1 (HDMI/eARC)** | **Ecualizador 6 Canales Paramétrico/Gráfico** |
| ![Puente nativo Surround DTS Core 5.1](docs/surround.png) | ![Ecualizador 5.1/7.1 en 6 canales](docs/equalizer.png) |
| **Backup en la Nube (Google Drive)** | **Descargas (HTTP/2, Torrent y HLS)** |
| ![Estado del Backup en Google Drive](docs/backup.png) | ![Gestor de Descargas multiconexión](docs/downloads.png) |

## Primeros pasos

Prisma es un solo archivo, `Prisma.exe`. La primera vez Windows puede avisar de un editor desconocido, porque el binario no lleva firma Authenticode (las actualizaciones internas usan la firma criptográfica P-256 propia de Prisma).

Al abrirlo por primera vez, la pantalla de bienvenida pregunta si quieres instalar, dar permiso de administrador, sustituir el Administrador de tareas, reemplazar la copia de Windows (`Ctrl+V` en las carpetas del Explorador con la ventana de copia de Prisma) y activar **Shift+Del de Prisma** (eliminación permanente más rápida en carpetas del Explorador y en el Escritorio). Las tres primeras vienen marcadas; las dos últimas, no, y Windows pide permiso una sola vez. La pantalla también abre la guía, que explica cada función y lo que puede y no puede hacer. Aparece una sola vez, salvo que desmarques **No volver a mostrar**.

Un segundo paso enumera las funciones de Prisma con búsqueda en vivo, contador de activas/total y 4 perfiles rápidos en 1 clic (**Juegos y Rendimiento**, **Productividad y Silencio**, **Completo**, **Esencial**). Desmarca las que no vayas a usar: desaparecen de la barra lateral y dejan de ejecutarse en segundo plano. Puedes cambiarlo después en **Configuración**, pestaña **Funciones** (con búsqueda y **Perfiles rápidos de funciones**). En la pestaña **Exportar** de **Configuración**, también puedes guardar e importar selectivamente paquetes `.prisma-cfg.zip` entre las 15 funciones (incluidos archivos adicionales), omitiendo todas las claves de API, tokens e identidades del equipo, avisando de funciones desactivadas, adaptando automáticamente las rutas de programas y juegos en otro PC y con **Deshacer última importación** en 1 clic mediante copia lateral.

- **Portátil:** se ejecuta desde cualquier carpeta. La configuración queda en `PrismaData`, junto al programa, y nada se registra en Windows. Con administrador, Windows pregunta cada vez que se abre.
- **Instalada:** Prisma pasa a Archivos de programa, recibe un acceso en el menú Inicio y aparece en la lista de programas de Windows. Con administrador, abre sin preguntar. También puedes instalar más tarde, en **Configuración**.

La versión instalada arranca con Windows por defecto, y puedes desactivarlo en **Configuración**. La versión portátil no arranca con Windows. El Administrador de tareas se puede sustituir en las dos, pero en la portátil el atajo deja de funcionar si mueves o borras el archivo.

La barra superior incluye búsqueda rápida con **`Ctrl + K`** (paleta de comandos con hasta 5 páginas recientes, búsqueda por iniciales y acciones rápidas), indicador en vivo del plan de energía y los botones de la guía, **Novedades** (`CHANGELOG.md`) e **Informar un error**.

La interfaz está en portugués de Brasil, inglés, español, ruso y chino simplificado. Prisma empieza en el idioma de Windows, y puedes cambiarlo en **Configuración**. La guía y las novedades de cada versión están en portugués e inglés; en los otros idiomas se muestran en inglés. Los textos que vienen del propio Windows, como descripciones de servicios y salida de comandos, quedan en el idioma de Windows.

## Actualizaciones

Prisma consulta esta página una vez al día. Cuando hay versión nueva y abres la ventana, pregunta si quieres actualizar. Minimizado o en la bandeja, no te interrumpe. Si respondes Sí, descarga el archivo de esta página por partes, comprueba su hash SHA-256 y la firma P-256 de la versión, cambia el programa y se reinicia. La consulta no envía ningún dato tuyo. Marca **No volver a mostrar** en la pregunta, o desactívalo en **Configuración**, para pararlo. En la versión instalada, Windows pide permiso si Prisma no está como administrador.

## Funciones

### Sistema y Monitoreo

- **Inicio y paleta de comandos (`Ctrl + K`):** central arriba de la barra lateral (con grupos plegables) con **franja de salud y alertas** en vivo (CPU/GPU `>= 85 °C`, disco del sistema `< 15 GB`, juego activo, recuento de **Auto-Ducking** y recordatorios pospuestos en DND), **módulos fijados** personalizables (`+ Fijar`, elige entre 31 funciones activas, 6 por defecto), interruptores rápidos y **Top 3 juegos activos** con insignia de motor. `Ctrl + K` fija hasta 5 páginas recientes, busca por iniciales y ofrece más de 8 acciones rápidas (Surround DTS 5.1, Optimizar, cambiar plan de energía, Widget, captura, exportar ajustes, carpeta de datos, barra lateral compacta).
- **Monitor y ProBalance:** CPU por núcleo con **barras de topología física** (sub-barras SMT y etiquetas `P`/`E` en Intel híbridas y `C0`/`C1` en AMD Dual-CCD), GPU, RAM, VRAM, disco y red por programa, con iconos. Incluye contención automática **ProBalance** en segundo plano (limita procesos que saturan la CPU protegiendo la ventana en foco y ventanas visibles, con contadores activo/total), filtros rápidos (`Todos`, `Apps`, `Segundo plano`, `Windows`), etiquetas (`Colgado`, `Contenido`, `Eco`, `Regla`), **Terminar árbol de procesos** y **reglas persistentes por ejecutable** (`Prioridad`, `EcoQoS`, `CPU Sets`). Busca por nombre o PID, abre **Rendimiento** desde las tarjetas y reinicia el Explorador cuando se congela.
- **Rendimiento y Optimizador de RAM/Standby:** gráficos de 60 segundos para **GPU, CPU, RAM y VRAM** (uso, frecuencia, temperatura y motores `3D`, `Compute`, `Copy` y `Video`), hilo más activo y prioridad, presupuesto y pico de VRAM por app, módulos RAM vía **SMBIOS 3.x**, **RAM comprimida**, **Hard Faults/s**, **Pagefile %**, **Commit**, **Caché del sistema** y **Paged/NonPaged Pool**, temperatura de CPU mediante **PawnIO** opcional y muestreo con la ventana cerrada. Incluye **Optimizador de RAM/Standby en 2 niveles** (`Compactar segundo plano` sin admin, `Limpiar Standby ligero` y `Limpiar Standby completo`) y **Guardián automático de Standby** opcional (control cada `15 s` con piso de `512 MB`/`1 GB`/`2 GB`).
- **Discos, Red, DNS, Ping, Firewall y QoS:** velocidad, tiempo activo, espacio libre y salud SMART calibrada (NVMe sin admin, separando SATA Pre-fail/Old-age y unidades USB) con **tasa TBW (`GB/día`) y vida útil estimada en NVMe**, además de **Optimizar (TRIM)** / **Desfragmentar** en 1 clic y herramientas de partición. Monitor 1 Hz de **Ping, Jitter, Pérdida y Bufferbloat** (`Estable`, `Wi-Fi local`, `Ruta ISP`, `Bufferbloat`) con gráfico RTT de 60 s y datos del adaptador; **Benchmark DNS RFC 1035 en paralelo** (6 presets, `p50`/`máx`/fiabilidad) con **IPv4 + IPv6 + DoH de Windows 11** en 1 clic; y tabla en vivo de **Conexiones por app, Bloqueo en Firewall de Windows** y **QoS de Juegos (DSCP 46)**.
- **Espacio en disco, Limpiador seguro y Duplicados:** analiza discos mediante tabla NTFS con **migas de pan (breadcrumbs)** clicables, filtro instantáneo, insignia de archivo en la nube y tamaño lógico frente a **asignado en disco** (`alloc`). Incluye **Limpiador seguro** (5 categorías, incluida `Artefactos dev > 14d` opcional con protección frente a symlinks/uniones/nube) y **Buscador de duplicados en 3 etapas** (`Tamaño → 2×4 KiB → SHA-256 CNG`, `Conservar más nuevo`/`más antiguo` y envío por lotes a la Papelera). También se abre desde el clic derecho del Explorador.
- **Inicio de Windows:** lista carpetas Run/RunOnce/Inicio y **Tareas programadas de inicio de sesión**, detecta entradas **Fantasma** (ejecutable ausente, limpieza en 1 clic), muestra marcas de pausa `StartupApproved` y firma digital, estima el **impacto en el arranque** (`Bajo`/`Medio`/`Alto`), añade filtros/orden por impacto y **retraso inteligente reversible** (`Inmediato`, `+15s`, `+30s`, `+60s`).
- **Servicios:** editor nativo del **tipo de inicio** (`ChangeServiceConfigW`, bloqueando `Deshabilitado` en servicios críticos) con registro reversible `Modificado` y **Restaurar todo**; árbol de **dependencias** (previas y dependientes) con confirmación para detener/reiniciar juntos; `PID`, `RAM`, `CPU` y recuento compartido en vivo; filtros (`Automático`, `Manual`, `Deshabilitado`, `Terceros`, `Modificados`) y ordenación.
- **Desinstalar:** detecta y ejecuta **6 motores silenciosos** (`MSI`, `Inno`, `WiX`, `Electron`/`Squirrel`, `NSIS`, `InstallShield`), detecta archivos bloqueados mediante **Restart Manager**, crea **puntos de restauración nativos** (sin PowerShell), incluye **Cazador de restos** de apps ya borradas, protege carpetas de partidas guardadas contra selección automática, filtra **Fantasmas**, hace copia del registro antes de editar y añade botón directo al **Cofre `.reg`**.

### Mantenimiento, Archivos y Nube

- **Buscar:** índice NTFS en vivo en todos los discos (pestaña o ventana con `Ctrl + Alt + Espacio`) con operadores (`ext:`, `type:`, `pasta:`, `size:`, `dm:`, `empty:`, `dupe:`, comodines, `!excluir`), **calculadora integrada y conversor de bases/unidades** (`2+2*3`, `255 in hex`, `16 gb in mib`), **Inspector de detalles** desplegable con **`SHA-256`** en streaming, `Copiar archivo` (`Ctrl+Shift+C`), `Abrir terminal aquí`, `Copiar/Borrar con Prisma` y `>` para PowerShell/CMD. Opcional, desactivado por defecto.
- **Diagnóstico:** motor local determinista en 4 capas (cero IA) con **12 correlaciones de causa raíz (`C1–C12`)** que cubren hardware, enlace PCIe de la GPU, SMART calibrado, arranque, Kernel Pool, regresiones de framepacing de Win11 (Iluminación dinámica, MPO `OverlayMinFPS`, HPET), DPC / ratón 4K–8KHz, fallos APO/xHCI de audio, NDIS/Wi-Fi/EEE, saturación térmica cruzada, integridad WHEA/NTFS/CBS, colisión de overlays/hooks y batería/`S0ix`. Lee **minidumps `.dmp`** de forma nativa, incluye **Centinela de anomalías** opcional ("caja negra" cada `5 s` que captura `LiveDiff`), **Sondas activas sin admin (`~2 s`)** (DNS y disco 4K `p50`/`p95`/`p99`), **gráfico longitudinal de 90 análisis (`12–100`)**, correcciones `S1/S2/S3` reversibles en 1 clic, exportación Markdown y modo separado **IA (CLI)** (Claude Code, Codex, Gemini CLI, Antigravity `agy` en vivo, Copilot CLI, OpenCode o CLI personalizado).
- **Ajustes de Windows:** auditoría de solo lectura enlazada a Diagnóstico, perfiles en capas Juegos/Desarrollo/Privacidad solo con efectos documentados, **Guardián Anti-Drift** que detecta ajustes revertidos por Windows Update (**Reaplicar deshechos** en 1 clic), pestaña **Diario** con `Antes → Después`, deshacer individual y **exportación de respaldo `.reg`**, enumeración Appx nativa instantánea con eliminación por lotes y búsqueda/filtros. Nunca toca actualizaciones, antivirus, UAC, integridad de memoria ni virtualización.
- **Herramientas:** **30 herramientas en 8 grupos** con búsqueda por síntomas (pantalla azul, WMI, iconos blancos), incluidas **Verificar y reparar WMI**, **Reconstruir caché de iconos y miniaturas**, **Reparar Microsoft Store y apps** y **Salud de batería y energía**. Genera **veredictos claros** (CBS, WinRE, DISM, TRIM, drivers y temporizadores de reactivación), cancela árboles de procesos limpiamente vía Win32 `JobObject`, admite **IPv6 + DoH** en Cambiar DNS, bloquea modos de escritura en discos sospechosos y exporta informes `.txt`.
- **Copias y Shift+Del de Prisma:** pestaña **Cola activa** con gráfico de velocidad, uso de CPU/disco, **límite de banda en vivo** (`Ilimitado`, `50`/`150`/`300 MB/s`), `Reintentar errores` y precarga del portapapeles; **Listas de copia** con simulador **Probar lista**, `Solo modificados / más nuevos`, `Omitir solo en nube (OneDrive)` y exportación de manifiesto **`.sha256`**. **Pegar con Prisma** opcional (`Ctrl+V` / menú del Explorador) y **Shift+Del de Prisma** (más rápido sin seguir symlinks/uniones, rechazando raíces/sistema/usuario/Prisma, marcando el uso del **Plan B `takeown`/`icacls`** y eliminaciones pendientes al reiniciar vía **`MoveFileEx`** en la pestaña **Eliminados**).
- **Descargas:** gestor HTTP/2 + `Range` multiconexión/multimirror con **expansión de lotes** (`[01-12]`, hasta 200 elementos), comprobación **`#sha256=`** en URL, soporte para **`magnet:?` y `.torrent`** (seeds/peers/subida), descifrado nativo **AES-128 CNG** para HLS (`.m3u8`), integración en 1 clic con **`yt-dlp`** (verificado con `SHA2-256SUMS`) y **`ffmpeg`** (`.ts → .mp4` `360p`–`4K` / `.mp3`), **Gobernador de cola** (`1/2/4/8/Ilimitado`), acciones tras finalizar (`Avisar`, `Suspender PC`), sparkline en vivo e instalación en 1 clic de la extensión para **Chrome/Edge y Firefox** (`extensions/prisma-dl`, puente `127.0.0.1:17890` blindado frente a DNS rebinding y sin secretos en la línea de comandos).
- **Backup (`Prisma Backup`, `Prisma Drive`, `Cofre E2EE`, `Snapshots`, `Partidas`, `App de Drive`, `Torrent`):** Google Drive con OAuth integrado (o `client.json` propio), escaneo paralelo **18× más rápido**, simulación de borrados **60× más rápida**, Papelera por lotes **4× más rápida** (`IFileOperation`), paquetes granulares **`.tar.lz4` en streaming** por carpeta/subcarpeta/archivo (salto Merkle `< 0,5 ms`, E2EE `AES-256-GCM`, restauración en 1 clic) más **`Compactar en .tar.lz4`** y extracción inteligente en 1 clic en **Prisma Files** y el **Explorador de Windows**, diario `.idx.wal` + caché de 50 mil hashes, exclusión automática de build/caché (`node_modules`, `target`, `.venv`, etc.), límite de subida (`MB/s`), prueba en RAM, menú **Subir a Drive** y sincronización bidireccional. Añade **Prisma Drive (`cfapi` streaming bajo demanda)** en bloques de `4 MiB` en RAM, **Cofre E2EE por carpeta (`AES-256-GCM` + `PBKDF2-SHA256`)** con clave de recuperación exportable/importable, **Auditoría SHA-256 en Drive sin descargar**, hasta **60 Snapshots temporales** por carpeta (restauración SHA-256 en streaming segura frente a uniones, conservando OneDrive), envío directo **`backup.pack`** (GameTranslation, >4 GB sin recomprimir), pestaña **Partidas** (PC/emuladores/Steam Cloud), pestaña **App de Drive (`DriveFS`)** y subpestaña **Torrent → Drive** (qBittorrent WebUI local, árbol virtualizado de 50 mil+ archivos, cuota de 100 GB, pausa en 750 GB/día y reanudación tras reinicio).
- **Actualizaciones seguras (en pruebas):** veredictos basados en reportes reales para drivers NVIDIA y Windows Update (Gemini, DeepSeek, Claude o ChatGPT, claves en el Administrador de credenciales o DPAPI), filtro **offline-first en WUA** (`Principales`/`Todas`), lectura de driver para GPUs no-NVIDIA, actualizador **interactivo de `winget`** (Fijar/Desfijar y lotes), botón **Probar** por clave de IA, **Buscar ahora** e **Historial de veredictos**.
- **Optimizar:** sugiere qué cerrar y siempre pregunta, respetando listas nunca/siempre cerrar, con insignias de protección para **audio activo y medios**, **EcoQoS de Windows 11 (`Modo Eficiencia`)** por lotes o proceso sin cerrar apps, **Restaurar sesión en 1 clic** (`Reabrir últimos cerrados`) y estadísticas de RAM liberada.
- **Energía:** alterna automáticamente entre **Prisma Reposo** y **Prisma Juegos** (AC + DC, Modern Standby `S0ix`, AMD X3D Dual-CCD), con **Guardián térmico suave** (`75–95 °C`), **Ahorro automático en batería**, **Mantener Modo Juego en Alt+Tab** (`15–300 s`), línea temporal de 2 h y **Editor de plan** con filtros (`Todas`, `AC ≠ DC`, `Esenciales`), diferencias AC/DC, opciones ocultas y restauración en 1 clic del respaldo `.pow`.

### Juegos y Pantalla

- **Juegos:** centro unificado con descubrimiento en **6 tiendas** + escaneo manual, detección de API/antitrampas/motor (Unreal 4/5, Unity, Source 2, RE Engine, Frostbite, Creation, Godot), **Perfiles rápidos** reversibles en 1 clic (`Competitivo`, `Campaña`, `Portátil`), 4 subpestañas, **Historial de 5 sesiones** con tendencia y causa dominante, `Copiar ajustes de…`, **Engine Advisor & Optimizer** (UE4/5 `Engine.ini`, limpieza de placebos, `AllowTearing`, aviso de conflicto en `GameUserSettings.ini`, `Copiar opción Steam`; Unity `boot.config`, física `50 Hz`, `Gfx Jobs`; DXVK/DXVK-GPLAsync offline bloqueado con antitrampas), **CPU Sets** seguro con antitrampas y **Preguntar a la IA** con respaldo en PCGamingWiki.
- **Medidor y Limitador 2.0:** barra compacta (vista previa en vivo, `16` elementos en 4 grupos) y panel completo con bloqueo de seguridad; telemetría **PresentMon v2** (`CPU Busy`, `GPU Busy`, `Cuello de botella`, `Display Lat`, `Anim Error`, `FG Nx`); **Radar de tirones** sin IA + **`engasgos.csv`**; **Limitador 2.0** (`Predictivo Cola Cero`, `Front-Edge` sin VRR, `Async` VRR, `Reflex`, **AMD Anti-Lag 2**, **Intel XeLL**, `Latent Sync`, `MWAITX`/`TPAUSE`), presets fraccionarios de **`0,001 FPS`** (`VRR Ideal`, `÷2`, `÷3`, `÷4`), badge `±µs` de jitter, Auto estadístico, **Modo Silencio / Eficiencia (`W/FPS`)**, **Ahorro en 2º plano (`30 FPS` / `15 FPS` minimizado)**, **Comparador A/B de 60 s** (Mann-Whitney U y delta de Cliff) y **Mejora de Swapchain**.
- **Fullscreenizer:** pantalla completa sin bordes (proporción, estirada o escala entera) con reescalado opcional (FSR, NIS, Lanczos, xBR, ScaleFX) y ajuste de parámetros, **Centro de Monitores y Hz** (reversión en 15 s, subir a Hz máximos en 1 clic, Hz máximos al abrir juego, `60 Hz` en batería) y **Bloquear ratón**.
- **HDR (en pruebas):** 3 subpestañas + franja de 4 KPIs, lectura **ACM (Win11 24H2+)** y `CTA-861.3`, **Perfil Doble (`Trabajo SDR ↔ Juego HDR`)** automático de ICC, **`Motor HDR 10x · Oklab / BT.2020`** (`Debanding 4-tap + IGN`, `Auto-Knee Dinámico`, **`OLED Anti-ABL`** `80–600 nits`, promoción `FSE → Flip`, `Piso de negros` `0–5 nits`, carpeta de mods `me3`), **Inspector en vivo** (`Mapa de Nits`, `Gamut BT.2020`, `Dividido`) y `MaxCLL/FALL` en `Ctrl+Alt+I`, además de **Abrir con HDR** directo (excluyendo antitrampas).
- **Driver NVIDIA:** franja en vivo vía **NVML** (P-State, PCIe Gen/Width, Resizable BAR, motivos de throttle, frecuencias, °C, W, VRAM), **4 presets reversibles** (`Competitivo`, `DLSS 4 Transformer`, `OLED / G-SYNC Antiparpadeo`, `Silencioso / Eficiencia`), importar/exportar `.json`, filtro `Solo modificados`, `vrrFrameSplitBehavior` (G-SYNC LFC), copia automática `.nvdrs` y **limpiador de caché de shaders** (`DXCache`, `GLCache`, `NV_Cache`, `D3DSCache`, Steam).
- **Captura y Repetición:** fotos anotadas (**PNG / JPEG 92% / WebP**, copia automática, **Rehacer** y **ocultación pixelada**, **Liberar Impr Pant** en 1 clic, **Capturas recientes**) y vídeo SDR/HDR10 (AV1/HEVC/H.264) con **Pausar/Reanudar**, etiqueta de codificador, estimador MB/min, audio del sistema o de ventana y Repetición en memoria.
- **Compartir pantalla (en pruebas):** acceso remoto y co-op cifrado de extremo a extremo (`iroh`), sin cuenta, por código corto o enlace `prismashare.github.io`, pestaña en vivo **Conectados (N)**, **presets por invitado**, pánico `Ctrl+Alt+Shift+Q`, bloqueo de reloj NVML durante emisión, 1–4 espectadores, silenciar app de llamada, relevo de KBM en 2 s, hasta 4 mandos Xbox virtuales (ViGEmBus/VIIPER), HDR10 4:4:4 (PyroWave LAN/VPN, AV1/HEVC/H.264 + FEC Reed-Solomon + Opus), **Super-resolución RTX/Intel**, modo inmersivo en 5 alcances, ratón relativo, cursor local, cadencia G-SYNC/FreeSync, **HUD detallado y alerta de mala conexión**, **KVM 3 PCs** lado a lado, puerto UDP fijo + UPnP/NAT-PMP/PCP, Wake on LAN, Pantalla virtual opcional, micrófono del espectador (VB-CABLE), superposiciones de Prisma visibles (sin bloques negros) y pestaña **Archivos** P2P (`BLAKE3`, reanudación y menú del Explorador).
- **Shaders (en pruebas):** filtros RetroArch `.slangp` superpuestos o por inyección (DX9–12, OpenGL y Vulkan en 32/64 bits), **Perfiles de juegos** con filtros, **4 paquetes en 1 clic** (`CRT Clásico`, `Pixel Art Nítido`, `Nitidez 3D`, `VHS/NTSC`), **Favoritos/Recientes**, **Comparar A/B** (escena 2D, barras o imagen), escala de entrada, grabar/transmitir con shader, clonar y exportar `.slangp`.

### Entrada y Sonido

- **Sonido, Ecualizador, Retraso, Micrófono y Surround DTS 5.1:**
  - **Programas:** búsqueda y filtros en vivo, volumen, salida/entrada y **EQ por app**, recuperación de dispositivo desconectado, mantener sonido despierto (`silencio puro` o `inaudible`), modificador en teclas multimedia (`2%/5%/10%` + OSD).
  - **Ecualizador:** **24 bandas paramétricas** (10 tipos incl. 6 dB/oct, Notch, Paso banda y Paso todo) o **gráfico 10/15/31 bandas**, Auto-Preamp, Limitador, corte de protección `20 Hz–20 kHz`, Comparar sin EQ, **Loudness ISO-226**, **Crossfeed** binaural (`280 µs`), **Gestión de graves LR4 24 dB/oct → LFE** (`60/80/100/120 Hz`), prueba de ruido rosa `-18 dBFS`, compatible con Equalizer APO/Peace/AutoEQ/REW (con drenaje limpio de cola).
  - **Retraso (Latencia):** 4 KPIs (`Bus`, `Motor Windows`, `Formato`, `Efectos/Espacial`), latencia APO/EDID, 3 mediciones (`Cola del PC`, `Chirp acústico + Mic`, `Sincronía visual Destello + Clic`), **Detector de chasquidos** de 4 s (`DATA_DISCONTINUITY`, QPC p99) y mantenedor `IAudioClient3` sin admin.
  - **Estudio de Micrófono:** medidor en vivo `-60..0 dB` con alerta de saturación, aviso BT HFP + solución en 1 clic, **Prueba de voz (3 s en RAM)**, **Sidetone** (`10–100%`), **Auto-Ducking** (`10–80%` + restaurar volúmenes) y **Quién está usando el micrófono** con silencio de privacidad.
  - **Surround DTS 5.1 (`Sonido > Surround`):** puente en Rust puro de baja latencia (`10,67 ms`, `1509,75 kbps`, `FILTS=0`) hacia DTS Core 5.1 directo en HDMI/eARC exclusivo por loopback directo en `CABLE Input`, configuración automática VB-CABLE 7.1 en 1 clic, **Ecualizador 5.1 de 6 canales en vivo** antes del DTS (sin pasar por Sonido Espacial ni SysFx), mezcla trasera `7.1 → 5.1` (`-6..0 dB`), inicio automático, telemetría `DMA · Ring · Enc · U/T`, barra de prueba de 8 botones (altavoces + sincronía A/V de 25 ms) y **restauración de la salida predeterminada en 5 capas**.
- **Mandos (en pruebas):** 5 pestañas compatibles con DualSense, DualShock 4, Xbox, DirectInput (joysticks/volantes), 8BitDo (modo D), Switch Pro y **Steam Input** HID nativo (**Steam Controller**, **Steam Deck**, **HORI HORIPAD for Steam**). Avisos de batería por altavoz (Opus/SBC), háptica por audio, **gráfico en vivo de curva de sticks** (`Lineal`/`Suave`/`Fuerte`, **anti-zona muerta** `0–25%`), **4 presets de gatillos DualSense** (`Arco`, `Gatillo Táctico`, `Ametralladora`, `Freno ABS`) + **Hair trigger** de 2 etapas, **autocalibración de 13 s** (circularidad + zona muerta sugerida), prueba de doble clic `60 ms` y botones traseros, jitter `p99`, **Unir todos los mandos en un Xbox**, Asistente accesible, copiar/pegar paquete de perfiles, menú radial de 64 elementos / doble anillo de 16, teclado circular, giroscopio/touchpad/flick stick, barra de luz, mods DSX UDP (6969), VIIPER y HidHide.
- **Atajos:** 3 pestañas (`Programas`, `Funciones de Prisma` con diagnóstico O(1) de conflictos, `Macros & Snippets`), argumentos CLI/carpeta/estado de ventana/**Modo Quake** por app, grabación de macros en vivo, hasta 16 **Snippets seguros de texto** (`{{data}}`/`{{hora}}`/`{{area_transferencia}}`), bloqueo de tecla Windows accidental (sin antitrampas), protección fail-closed con antitrampas y exportación **`.md` (chuleta) / `.json` (respaldo)**.

### Prisma, Integración y Privacidad

- **Recordatorios:** tipos, importancia, repetición, posponer, historial configurable (10–200), **entrada rápida en lenguaje natural**, temporizadores `+5m`/`+15m`/`+25m Pomodoro`/`+1h`, **exportación/importación `.ics`**, 4 estilos flotantes (con aplazamiento FSE/DND + indicador de pendientes) y 4 tonos WASAPI, disparadores seguros `http`/`https` y exe, bot de **Telegram** (detección de Chat ID en 1 clic, token en el Administrador de credenciales), sincronización por Google Drive y P2P en vivo (`iroh`).
- **Prisma Shell (Beta Pública):** suite opcional en Direct2D para el escritorio (**Prisma Bar**, **Menú Inicio**, **Prisma Files** de doble panel, **Centro de Control** `Win+A`, **Calendario**, **Fondo HDR10/Vídeo** con pausa al `0,0%` GPU cuando está oculto, **Snap Layouts** y suite `Win+*`) con 6 presets de material OKLCH en vivo (`< 2 ms` IPC) y 3 **Niveles de Adopción Progresiva**: el **Nivel 1 Compañero** viene activo por defecto sin alterar tu barra de tareas ni el escritorio de Windows 11, mientras que el **Nivel 2** (Modo de Prueba Seguro de 15 minutos con reversión automática) y el **Nivel 3** (Modo Puro sin `explorer.exe`) son opcionales e incluyen **Revertir a Explorer en 1 clic**.
- **Widget:** 4 estilos (Píldora fijada en la barra de tareas de Windows 11 junto al reloj o a la izquierda, Barras finas, Anillos, Instrumento), **Modo fantasma (los clics atraviesan)**, **auto-esquiva al pasar el ratón** (~22% opacidad), **ajuste magnético a bordes**, opacidad (`100/85/70/50%`), **11 opciones de telemetría** (incl. Red y Batería) y panel rápido al hacer clic.
- **Prisma Launcher (`prisma-link`):** canal privado restringido al SID del usuario que controla medidor, energía, ventana sin bordes, volumen, lanzamiento con HDR, opciones NVIDIA, captura, repetición, invitaciones temporales, archivos P2P dirigidos, ranuras de partidas (`backup.pack`), mandos y bibliotecas de tiendas.
- **Forzar cierre y Sustituir Administrador de tareas:** atajo configurable (`Alt+F4` por defecto) cierra programas colgados por PID sin afectar escritorio/barra de tareas/Windows; un botón hace que `Ctrl+Shift+Esc` abra Prisma (se restaura al desinstalar).
- **Informar un error e Informe de fallo:** **envío directo desde la app a GitHub** (device-auth) o formulario preparado en el navegador sin datos personales (omite usuario, PC, rutas y perfiles), **vista previa de saneamiento**, borrador automático, captura con **ocultación pixelada y Deshacer**, exportación local **`.zip`** saneada, **Autoprueba en 1 clic** y lector MDMP endurecido de fallos.
- **Endurecimiento de seguridad:** DACLs Win32 por SID en archivos privados, memoria compartida, eventos y pipes; claves de IA/OAuth/Telegram/qBittorrent solo en el Administrador de credenciales o DPAPI; restauración de Snapshots con `SHA-256` en streaming y protección contra uniones; verificación `SHA2-256SUMS` de `yt-dlp`; puente local de Descargas protegido contra DNS rebinding.

Las acciones que cambian algo piden confirmación en una ventana, cada lista tiene una barra de desplazamiento arrastrable, y el botón Predeterminado de cada página devuelve sus opciones.

## Atajos predeterminados

Todos se pueden cambiar en el programa. Si la combinación nueva ya es de otra función de Prisma, dice cuál y en qué página, y pregunta si quieres cambiarla; Sí la quita de allí. Si otro programa ya la usa, avisa y ofrece elegir otra. El clic central del ratón en un campo de tecla borra la combinación.

| Acción | Atajo |
| --- | --- |
| Paleta de comandos (dentro de Prisma) | Ctrl + K |
| Buscar archivos y comandos | Ctrl + Alt + Espacio |
| Fullscreenizer | Ctrl + Alt + F |
| Menú de HDR de Prisma en el juego | Ctrl + Alt + I |
| Shaders activados / desactivados | Ctrl + Alt + H |
| Menú de Shaders en el juego | Ctrl + Alt + M |
| Siguiente perfil de Shaders | Ctrl + Alt + D |
| Comparar Shaders (mantener) | Ctrl + Alt + C |
| Volumen del programa en foco | Ctrl + teclas de volumen y silencio |
| Widget | Ctrl + Alt + W |
| Optimizar | Ctrl + Alt + O |
| Foto de un área | Ctrl + Alt + P (Impr Pant también sirve, si lo configuras) |
| Mostrar medidor compacto | Ctrl + Alt + 1 |
| Mostrar medidor completo | Ctrl + Alt + 2 |
| Ocultar medidor | Ctrl + Alt + 0 |
| Controles del medidor | Ctrl + Alt + 5 |
| Modo del limitador (Automático, Manual, Sin límite) | Ctrl + Alt + 3 |
| Subir o bajar el límite | Ctrl + Alt + ↑ o ↓ |
| Iniciar o detener el registro de datos | Ctrl + Alt + 4 |
| Foto de la pantalla entera | Ctrl + Alt + A |
| Foto del monitor del ratón | Ctrl + Alt + K |
| Foto de la ventana en foco | Ctrl + Alt + J |
| Grabar Ventana y detener | Ctrl + Alt + R |
| Grabar Pantalla y detener | Ctrl + Alt + T |
| Guardar repetición | Ctrl + Alt + B |
| Desconexión de pánico de Compartir pantalla | Ctrl + Alt + Shift + Q |

En una foto: Enter o Ctrl + C copia, Ctrl + S guarda, Ctrl + Z deshace y Esc cancela. Pasa el ratón por un botón para ver qué hace y su tecla. Foto fijada: arrastra para mover, clic derecho cierra.

## Límites

- Un juego en pantalla completa exclusiva debe estar en modo ventana antes de usar el Fullscreenizer.
- Los Shaders no se aplican a juegos con antitrampas ni en pantalla completa exclusiva (usa una ventana sin bordes o el Fullscreenizer), un monitor HDR se convierte a SDR antes del filtro y el modo de inyección cubre DX9 a 12, OpenGL y Vulkan, en 32 y 64 bits; se descarga aparte desde la página Shaders (firmado, de la misma versión que Prisma).
- No uses la inyección en juegos en línea. La detección de antitrampas reconoce archivos y títulos conocidos, y no encontrar nada no prueba que un juego no tenga. Puedes elegir Driver como método para cualquier juego en la página Medidor (y **CPU Sets** funciona sin inyección).
- El Limitador 2.0 actúa en vivo en DirectX 9–12, OpenGL y Vulkan cuando se permite la inyección; cuando se elige Driver (o se detecta antitrampas), el límite del driver NVIDIA se aplica al reabrir el juego.
- La temperatura de la CPU funciona instalando el driver abierto opcional **PawnIO** desde Medidor o Rendimiento; el consumo eléctrico de la CPU en vatios no se lee.
- Los perfiles no prometen FPS. El valor es privacidad y menos ruido.
- Las apps quitadas vuelven por la Store, y eso puede fallar.
- La nota de salud es un indicador, no una garantía: un disco puede fallar sin aviso.
- La salud SMART de unidades NVMe funciona sin permisos de administrador; SMART SATA/USB en vivo, la columna de red y la lectura NTFS rápida necesitan Prisma como administrador.
- Todo lo que Prisma cambia en el sistema queda registrado en `acoes.log`, en su carpeta de datos (junto con los historiales reversibles de Ajustes, Diagnóstico, Servicios y Engine Optimizer).
- H.264 no tiene modo de 10 bits: grabar en HDR10 usa HEVC.
- El contenido protegido, como Netflix, sale negro en las capturas.
- Compartir pantalla está en pruebas. Sin camino directo ni VPN, la conexión pasa por los relés públicos de n0 (cifrada de extremo a extremo). El código corto queda el tiempo elegido en tres relés públicos de nombres (`dns.iroh.link`, `relay.pkarr.org` y `pkarr.pubky.org`), firmado y sin nada que te identifique; si ninguno responde, la invitación larga funciona sin ellos. El micrófono de quien mira solo se envía si el anfitrión instala VB-CABLE opcional en la pestaña Red.

## Requisitos

Windows 11 de 64 bits.

- Grabar vídeo necesita un codificador de vídeo en la GPU (NVIDIA, AMD o Intel) y, en las ediciones N de Windows, el Media Feature Pack. Sin él, solo la grabación queda no disponible.
- La temperatura de la GPU depende del driver de NVIDIA. Las demás lecturas funcionan en cualquier tarjeta.

## Compilar

```bash
cargo build --release
```

Necesita Rust (con el destino `i686-pc-windows-msvc` para el ayudante de 32 bits de shaders), CMake y las Visual Studio Build Tools.

## Software de terceros

Prisma usa bibliotecas de código abierto, sin modificar:

- [iroh e iroh-dns](https://github.com/n0-computer/iroh) (MIT o Apache-2.0), que atraviesa el NAT y, sin camino directo, retransmite la conexión por los relés públicos de n0, siempre con cifrado de extremo a extremo.
- [attohttpc](https://github.com/sbstp/attohttpc) (MPL-2.0), usada por iroh para abrir puertos del router por UPnP. El código fuente está en el enlace.
- [librashader](https://github.com/SnowflakePowered/librashader) (MPL-2.0), motor que compila y ejecuta las cadenas de shaders `.slangp` de RetroArch.
- [PyroWave](https://github.com/Themaister/pyrowave) (MIT), códec experimental para la red local. Su biblioteca (con Granite, volk y los encabezados de Vulkan, todos MIT) viene dentro de Prisma y solo se escribe en el disco, con su licencia, cuando se usa el códec.
- [Módulos de PawnIO](https://github.com/namazso/PawnIO.Modules) (LGPL-2.1), AMDFamily17 e IntelMSR, que se ejecutan dentro del driver PawnIO para leer la temperatura de la CPU. Prisma habla con el driver solo por su interfaz de control; el driver se instala aparte, con su instalador oficial. Licencia y fuente en `res/pawnio/LEIAME.txt`.
- [tokio](https://github.com/tokio-rs/tokio) (MIT), [blake3](https://github.com/BLAKE3-team/BLAKE3) (CC0-1.0 o Apache-2.0), [reed-solomon-simd](https://github.com/AndersTrier/reed-solomon-simd) (MIT, FEC de vídeo), [opus-head-sys / libopus](https://opus-codec.org/) (BSD) y [nanoaudio-sbc](https://crates.io/crates/nanoaudio-sbc) (MIT, audio Bluetooth del altavoz de mandos), [miniz_oxide](https://github.com/Frommi/miniz_oxide) (MIT o Apache-2.0), [data-encoding](https://github.com/ia0/data-encoding) (MIT), [mini-nvcodec y mini-cuda](https://github.com/AdrianEddy/wgpu-interop) (MIT o Apache-2.0), [vigem-client](https://github.com/CasualX/vigem-client) (MIT), [viiper-client](https://github.com/Alia5/VIIPER) (MIT), [url](https://github.com/servo/rust-url) (MIT o Apache-2.0) y [webpki-roots](https://github.com/rustls/webpki-roots) (CDLA-Permissive-2.0).

La lista de opciones de la página Driver NVIDIA se estudió en [NVIDIA Profile Inspector](https://github.com/Orbmu2k/nvidiaProfileInspector) (MIT, Orbmu2k y colaboradores): solo ids y valores de las opciones, nada de código.

Las herramientas externas opcionales no vienen incluidas con Prisma y solo se descargan desde sus fuentes oficiales cuando lo pides en su pestaña: **ViGEmBus**, **HidHide** (MIT, Nefarius) y **VIIPER** en Mandos; **Virtual Display Driver / NefCon** y **VB-CABLE** (VB-Audio, donationware: el uso profesional requiere licencias de pago) en la pestaña Red de Compartir pantalla y en Sonido > Surround; **DXVK / DXVK-GPLAsync** en el optimizador de motor de Juegos; y **yt-dlp** (Unlicense, verificado con `SHA2-256SUMS`) en Descargas (que también usa `ffmpeg` de `PATH` o `tools` cuando está presente).

## Licencia

[PolyForm Noncommercial 1.0.0](LICENSE). Puedes usar, cambiar y compartir Prisma para cualquier fin no comercial. Venderlo o usarlo comercialmente necesita un permiso aparte del autor.

Para publicar una versión, consulta el [README en inglés](README.md#publishing-a-version).

<h1><picture><source media="(prefers-color-scheme: dark)" srcset="res/logo.svg"><img src="res/logo-on-light.svg" alt="Prisma" height="64"></picture></h1>

[English](README.md) · [Português (Brasil)](README.pt-BR.md) · **Español** · [Русский](README.ru.md) · [简体中文](README.zh-CN.md)

Una utilidad ligera para Windows 11, escrita entera en Rust con su propio motor Direct2D/DirectWrite y sin framework de interfaz (0 MB de VRAM dedicada de la GPU y liberación de búferes al minimizar). Vive en la bandeja, carga solo lo que está en uso y cabe en un único `Prisma.exe`. Sustituye al Administrador de tareas y reúne las herramientas que los usuarios avanzados y quienes juegan en PC suelen juntar una a una.

**[Descargar la última versión](https://github.com/maliquem/Prisma/releases/latest)** · **[Guía: cada función explicada (en inglés)](docs/guide/GUIDE.md)**

[![Buy Me a Coffee at ko-fi.com](https://ko-fi.com/img/githubbutton_sm.svg)](https://ko-fi.com/maliquem)

![Estilos del widget de Prisma](docs/widget.png)

## Primeros pasos

Prisma es un solo archivo, `Prisma.exe`. La primera vez Windows puede avisar de un editor desconocido, porque el binario no lleva firma Authenticode (las actualizaciones internas usan la firma criptográfica propia de Prisma).

Al abrirlo por primera vez, la pantalla de bienvenida pregunta si quieres instalar, dar permiso de administrador, sustituir el Administrador de tareas, reemplazar la copia de Windows (Ctrl+V en las carpetas del Explorador con la ventana de copia de Prisma) y activar **Shift+Del de Prisma** (eliminación permanente más rápida en carpetas del Explorador y en el Escritorio). Las tres primeras vienen marcadas; las dos últimas, no, y Windows pide permiso una sola vez. La pantalla también abre la guía, que explica cada función y lo que puede y no puede hacer. Aparece una sola vez, salvo que desmarques **No volver a mostrar**.

Un segundo paso enumera las funciones de Prisma con lo que hace cada una, todas activadas. Desmarca las que no vayas a usar: desaparecen de la barra lateral y dejan de ejecutarse en segundo plano. Puedes cambiarlo después en **Configuración**, pestaña **Funciones** (incluidos los **Perfiles rápidos de funciones**). En la pestaña **Exportar** de **Configuración**, también puedes guardar e importar selectivamente paquetes `.prisma-cfg.zip` entre las 15 funciones (incluyendo archivos adicionales de configuración), omitiendo todas las claves de API, tokens e identidades del equipo, avisando de funciones desactivadas, adaptando automáticamente las rutas de programas y juegos en otro PC y con **Deshacer última importación** en 1 clic.

- **Portátil:** se ejecuta desde cualquier carpeta. La configuración queda en `PrismaData`, junto al programa, y nada se registra en Windows. Con administrador, Windows pregunta cada vez que se abre.
- **Instalada:** Prisma pasa a Archivos de programa, recibe un acceso en el menú Inicio y aparece en la lista de programas de Windows. Con administrador, abre sin preguntar. También puedes instalar más tarde, en **Configuración**.

La versión instalada arranca con Windows por defecto, y puedes desactivarlo en **Configuración**. La versión portátil no arranca con Windows. El Administrador de tareas se puede sustituir en las dos, pero en la portátil el atajo deja de funcionar si mueves o borras el archivo.

La barra superior incluye búsqueda rápida con **`Ctrl + K`** (paleta de comandos para saltar a cualquier página, opción o acción), indicador en vivo del plan de energía y los botones de la guía e **Informar un error**.

La interfaz está en portugués de Brasil, inglés, español, ruso y chino simplificado. Prisma empieza en el idioma de Windows, y puedes cambiarlo en **Configuración**. La guía y las novedades de cada versión están en portugués e inglés; en los otros idiomas se muestran en inglés. Los textos que vienen del propio Windows, como descripciones de servicios y salida de comandos, quedan en el idioma de Windows.

## Actualizaciones

Prisma consulta esta página una vez al día. Cuando hay versión nueva y abres la ventana, pregunta si quieres actualizar. Minimizado o en la bandeja, no te interrumpe. Si respondes Sí, descarga el archivo de esta página por partes, comprueba su hash SHA-256 y la firma de la versión, cambia el programa y se reinicia. La consulta no envía ningún dato tuyo. Marca **No volver a mostrar** en la pregunta, o desactívalo en **Configuración**, para pararlo. En la versión instalada, Windows pide permiso si Prisma no está como administrador.

## Funciones

- **Inicio y paleta de comandos (`Ctrl + K`):** central arriba de la barra lateral (con grupos plegables) con indicadores en vivo del PC, funciones activas y accesos rápidos; `Ctrl + K` muestra páginas recientes y busca páginas, ajustes y acciones rápidas desde cualquier pantalla.
- **Monitor:** CPU por núcleo, GPU, RAM, VRAM, disco y red de cada programa, con iconos. Clic derecho en un programa para finalizar la tarea, ir a detalles, abrir la ubicación del archivo, buscar en internet o ver sus propiedades. La pestaña Detalles lista cada proceso con su PID. Busca por nombre o PID, ordena por nombre con las aplicaciones arriba (como el Administrador de tareas), abre **Rendimiento** al pulsar en las tarjetas de CPU/GPU/RAM/VRAM y reinicia el Explorador cuando la barra de tareas se congela.
- **Rendimiento:** página debajo de Monitor con gráficos de 60 segundos para **GPU, CPU, RAM y VRAM** (uso, frecuencia, temperatura y motores `3D`, `Compute`, `Copy` y `Video` de la GPU), hilo más activo y prioridad de CPU, presupuesto y pico de VRAM por programa en la sesión, módulos de RAM leídos por SMBIOS (tipo, velocidad y ranuras), temperatura de la CPU mediante el driver abierto opcional **PawnIO** y opción de seguir midiendo con la ventana cerrada.
- **Discos y redes:** velocidad, tiempo activo y espacio libre de cada disco, más una nota de salud calibrada por SMART (Bueno, Atención, En riesgo), leyendo NVMe incluso sin administrador, separando atributos SATA Pre-fail de Old-age e incluyendo unidades USB. Cada red muestra velocidad, dirección y total transferido.
- **Espacio en disco:** analiza un disco entero leyendo la tabla NTFS, con carpetas, archivos más grandes, tipos de archivo y un mapa visual. Actualiza solo la carpeta abierta, lista todos los archivos de un tipo de mayor a menor y los borra de forma permanente (varios a la vez, con aviso). Abre en el Explorador y, como administrador, envía archivos a la Papelera. Espacio en disco y Buscar también se abren en una carpeta desde el clic derecho del Explorador (opción en Configuración, versión instalada).
- **Buscar:** encuentra archivos y carpetas por nombre en todos los discos mientras escribes, desde la pestaña o desde una ventana emergente con Ctrl + Alt + Espacio. Como administrador, el índice sale de la tabla NTFS en segundos y sigue cada cambio en vivo. Los programas instalados van primero, las preguntas van al navegador o a una IA instalada, y `>` ejecuta comandos de PowerShell o CMD con sugerencias. Opcional, desactivado por defecto.
- **Inicio de Windows:** activa, desactiva, añade y quita lo que arranca con Windows, y muestra quién firmó cada programa. Ordena por nombre, activado o desactivado.
- **Servicios:** descripción, iniciar, detener y reiniciar. Clic derecho en un servicio para iniciar, detener, reiniciar y propiedades, que abre su propia ventana de propiedades de Windows.
- **Desinstalar:** quita en lote, crea un punto de restauración y busca restos, y luego dice qué se borró. Ordena por nombre, fecha o tamaño. Solo las coincidencias exactas de nombre vienen marcadas, los nombres parecidos aparecen para que los revises, las carpetas van a la Papelera y el registro recibe una copia antes.
- **Forzar cierre:** un atajo configurable, Alt+F4 por defecto, termina al instante por PID el programa en foco, aunque esté congelado a pantalla completa. Lo no guardado se pierde. El escritorio, la barra de tareas y los procesos de Windows conservan el Alt+F4 normal.
- **Sustituir el Administrador de tareas:** un botón en Configuración hace que Ctrl+Shift+Esc abra Prisma, y otro lo devuelve. Desinstalar también lo devuelve.
- **Pegar con Prisma:** opción en Configuración, desactivada por defecto, que añade al clic derecho de las carpetas del Explorador (en **Mostrar más opciones**) un pegado con progreso, pausa, velocidad, tiempo transcurrido y restante, uso de la CPU y de los discos, comprobación SHA-256 al final, una elección para todos los archivos que ya existen (omitir, reemplazar o conservar ambos) y la lista de lo que falló, sin detener el resto. Comprueba el espacio libre antes de empezar. Arrastrar sigue con Windows. Ctrl+V también, salvo que actives la opción de Ctrl+V.
- **Ajustes de Windows:** primero una auditoría de solo lectura con acceso al Diagnóstico completo, luego perfiles en capas de Juegos, Desarrollo y Privacidad, solo con efectos documentados. La pestaña Fuera explica qué se excluyó y por qué. Cada cambio guarda el valor anterior, y Deshacer solo restaura lo que nadie tocó después. Ningún perfil toca actualizaciones, antivirus, UAC, integridad de memoria ni virtualización. **Mostrar registro** muestra cada cambio, antes y después.
- **Herramientas:** reparación de Windows (DISM y luego SFC), historial de fallos, restablecer Windows Update, comprobar disco, red, DNS, limpieza, winget, diagnóstico y reinicio avanzado. En un disco sospechoso, los modos que escriben quedan bloqueados. Cada herramienta guarda su propio registro paso a paso, con el comando exacto, su salida, errores y la hora de cada paso.
- **Diagnóstico:** motor local determinista en 4 capas (cero IA) que revisa hardware, ancho y velocidad del enlace PCIe de la GPU, salud SMART calibrada de los discos (distinguiendo desgaste TBW y reinicios de bus de fallos físicos reales), tiempos de arranque, Kernel Pool, regresiones de framepacing en Windows 11 (Iluminación dinámica, MPO `OverlayMinFPS`, HPET), DPC / ratones de 4K–8KHz y EEE de red. Ofrece correcciones seguras (`S1/S2/S3`) reversibles en 1 clic desde el historial, captura de **Síntoma en vivo** con comparación `Antes → Después`, exportación en Markdown y un modo opcional separado **IA (CLI)** que investiga los hallazgos en solo lectura mediante CLIs locales (Claude Code, Codex, Gemini CLI, Antigravity `agy` con salida en vivo, GitHub Copilot CLI, OpenCode o CLI personalizado), con ocultación opcional de usuario/PC, barreras de seguridad de comandos y ejecución como Administrador previa confirmación explícita con Punto de restauración opcional.
- **Copias y Shift+Del de Prisma:** página con **Historial** de copias, **Listas de copia** programadas o manuales (ejecutadas con privilegios de usuario estándar aunque Prisma esté elevado, con verificación hash y modo mover) y pestaña **Eliminados**. **Shift+Del de Prisma** (opcional, desactivado por defecto) reemplaza Shift+Del en carpetas del Explorador y en el Escritorio para borrar carpetas grandes mucho más rápido que Windows: siempre pregunta antes (`Enter` confirma, `Esc` cancela), supera permisos rebeldes como administrador sin seguir enlaces simbólicos ni uniones, rechaza raíces de unidad y carpetas del sistema/usuario/Prisma y registra las últimas 500 eliminaciones en la pestaña **Eliminados**.
- **Actualizaciones seguras (en pruebas):** avisa cuando sale un driver de NVIDIA o una actualización de Windows, espera los reportes de quienes ya lo instalaron y da el veredicto: instalar o esperar. Las actualizaciones de Windows se pueden bloquear, desbloquear o instalar a tu elección, siempre con permiso de administrador. La búsqueda usa Gemini, DeepSeek, Claude o ChatGPT, solos o juntos, guardando las claves en el Administrador de credenciales de Windows (o cifradas con DPAPI en modo portátil), nunca en texto plano en `config.ini`.
- **Optimizar:** sugiere qué cerrar y siempre pregunta. La lista de nunca cerrar se respeta, la de siempre cerrar cierra esos programas, y la detección automática sugiere nombres para ambas. La pregunta al abrir un juego viene desactivada y se activa en Energía.
- **Juegos:** los ajustes de cada juego de las otras pestañas en un solo lugar (medidor y Limitador 2.0, optimizador de motor, energía y núcleos de CPU, HDR, sonido, mando, shader, Fullscreenizer y driver NVIDIA), guardados en el mismo perfil que usa cada pestaña, con **Restablecer** por función. Detecta automáticamente la API gráfica, el antitrampas y el motor del juego (Unreal 4/5, Unity, Source 2, RE Engine, Frostbite, Creation y Godot). Incluye **Engine Advisor & Optimizer** (100% opcional y reversible: ajuste quirúrgico de `Engine.ini` y limpieza de placebos en UE4/5, `boot.config` en Unity, DXVK/DXVK-GPLAsync offline en 1 clic bloqueado con antitrampas y comparación `Antes → Después`), **CPU Sets** seguro con antitrampas (`SetProcessDefaultCpuSets` para CPUs híbridas Intel P/E y AMD Dual-CCD) y **Preguntar a la IA** con cualquier clave configurada (Gemini, DeepSeek, Claude o ChatGPT) con respaldo automático para consultar .exe, API, antitrampas y HDR nativo en PCGamingWiki.
- **Medidor:** barra compacta y panel completo encima del juego por atajo, además de una lista compacta clicable de juegos y tarjeta **Guía de opciones** en la página. Mide FPS, 1% y 0,1% bajos, tiempo de fotograma, telemetría ETW de nivel PresentMon (`display_ms`, `iflip_drops`), **Radar determinista de tirones** en vivo (sin IA), CPU, GPU, VRAM, RAM, temperaturas (CPU mediante **PawnIO** opcional) y plan de energía. Incorpora el **Limitador 2.0** multimodo (`Front-Edge` predeterminado para pantallas sin VRR, `Async` para VRR, `Reflex`, `Latent Sync`, espera por hardware `MWAITX`/`TPAUSE`), límite **Dinámico** con suelo VRR/OLED y **Guardia FG**, **Mejora de Swapchain** y cadencia en vivo en DirectX 9–12, OpenGL y Vulkan (pasando al límite del driver NVIDIA si hay antitrampas o fallo). Abre en el juego los menús de shader y HDR de Prisma mostrando su coste de GPU, elige perfil DLSS, Auto HDR y plan de energía por juego y activa el HDR de Windows automáticamente. Necesita Prisma como administrador; en pantalla completa exclusiva la barra puede no aparecer.
- **Registro de datos:** grabación opcional iniciada desde Medidor o por atajo durante el juego. Guarda cada fotograma, cada segundo, la CPU por hilo (desactivada con antitrampas), telemetría de GPU en tarjetas NVIDIA y el archivo **`engasgos.csv`** del Radar de tirones en `Documentos\Prisma\Logs`, con el contexto completo de la sesión, limitador y generación de fotogramas en `resumo.txt`.
- **Energía:** detecta un juego o carga alta y alterna entre los planes renovados **Prisma Reposo** y **Prisma Juegos** (ajustados para corriente AC y batería DC, compatibles con Modern Standby `S0ix` y AMD X3D Dual-CCD), volviendo al reposo tras 60 s sin carga. Incluye vista visual de flujo de energía, línea temporal de 2 horas, editor completo de todas las opciones de Windows (incluidas las ocultas) e importación/exportación `.pow`.
- **Perfil por juego:** recuerda el volumen de cada programa.
- **Fullscreenizer:** convierte la ventana en foco en pantalla completa sin bordes, manteniendo la proporción del juego con barras negras (o estirada, o en escala entera), con filtro de reescalado opcional (FSR, NIS, Lanczos, xBR, ScaleFX) cuando el juego es más pequeño que el monitor y modo Automático por programa.
- **Shaders (en pruebas):** filtros de RetroArch (`.slangp`: CRT, líneas de barrido, NTSC, nitidez) sobre cualquier juego o por inyección (DX9–12, OpenGL y Vulkan en 32 y 64 bits), con pestaña buscable de perfiles de juegos, descarga de la biblioteca desde la página, deslizadores por parámetro y menú dentro del juego.
- **Atajos:** tus propios atajos de teclado que abren programas o lanzan cualquier función o página de Prisma, opcionalmente como administrador.
- **Sonido:** volumen y dispositivos de salida/entrada por programa, modificador en teclas multimedia para cambiar solo el programa en foco, programas fijados, atajos de dispositivo predeterminado (cambiando salida, entrada y perfil del ecualizador a la vez), **Mantener el sonido despierto** para HDMI/Dolby, ecualizador paramétrico o gráfico por dispositivo de salida (perfiles compatibles con Equalizer APO/Peace/AutoEQ/REW, ganancia y retardo por canal en 5.1 y 7.1 con drenaje limpio de cola en silencio en el APO, instalado desde la propia página) y **Surround DTS 5.1** (`Sonido > Surround`): puente en Rust puro de baja latencia (`10,67 ms`, `1509,75 kbps`) hacia DTS Core 5.1 directo en HDMI/eARC exclusivo por loopback directo en `CABLE Input` con configuración automática 7.1 de VB-CABLE en 1 clic, Ecualizador 5.1 de 6 canales en vivo antes del DTS (sin pasar por Sonido Espacial/SysFx), prueba en vivo de altavoces y sincronía de 25 ms y restauración en 5 capas de la salida predeterminada.
- **Widget:** CPU, GPU, RAM, VRAM, temperaturas, plan de energía, HDR y VRR por encima de todo, en cuatro estilos; el estilo Píldora puede fijarse en la barra de tareas de Windows 11 y abre un panel detallado al hacer clic.
- **HDR (en pruebas):** modo de pantalla, perfil de calibración activo, brillo declarado, Dolby Vision y formatos de audio, calibración propia a pantalla completa por modo de imagen de la TV, prueba de retraso de sonido y tarjeta **HDR del juego** (predeterminado de Windows, desactivado, Auto HDR, Auto HDR de 10 bits, RTX HDR o **HDR de Prisma** en DX9, DX11, DX12, OpenGL y Vulkan con modo Automático, separación de brillo de interfaz/HUD de 0 a 400 nits, menú en vivo `Ctrl + Alt + I` y botón **Abrir con HDR** directo desde Prisma sin requerir opciones de lanzamiento en Steam, además de integración con Prisma Launcher). Los juegos con antitrampas quedan fuera del HDR de Prisma.
- **Driver NVIDIA:** solo con tarjeta NVIDIA. Opciones útiles del driver en el perfil global o por juego (sincronización y FPS, multiplicador LFC `vrrFrameSplitBehavior` para pantallas VRR/OLED, DLSS y generación de fotogramas, antialiasing y nitidez, texturas, RTX HDR e indicadores, salud de cachés de shaders y sistema), explicadas al pasar el ratón y con copia de seguridad automática antes del primer cambio.
- **Captura:** fotos con anotaciones (área, pantalla entera, monitor bajo el ratón o área cliente de la ventana) y vídeo en AV1, HEVC o H.264, en SDR o HDR10, con sonido del sistema o solo de la ventana grabada.
- **Repetición:** en modo juego, guarda los últimos segundos en memoria.
- **Compartir pantalla (en pruebas):** muestra y controla otro PC por internet, para acceso remoto o cooperativo local a distancia, sin cuenta, siempre cifrado de extremo a extremo con `iroh`. Emparejamiento por código corto o enlace `prismashare.github.io`, permisos por dispositivo, hasta 4 mandos virtuales Xbox (ViGEmBus o VIIPER, en modo **Siempre conectado** o **Solo cuando haya un juego abierto** y aislamiento del perfil Desktop del anfitrión), servicio opcional para pantalla de bloqueo/UAC, códecs hasta HDR10 4:4:4 (PyroWave en LAN/VPN, AV1/HEVC/H.264 con FEC Reed-Solomon y audio Opus), uso compartido de una sola ventana, **Ratón y teclado** sin vídeo (estilo Deskflow), **Solo el sonido** (estilo AudioRelay), micrófono opcional de quien mira mediante VB-CABLE, aviso de micrófono activo del anfitrión, superposiciones de Prisma visibles sin rectángulos negros, Wake on LAN (**Encender**) directo o a través de otro PC emparejado, **Pantalla virtual** opcional con la resolución/Hz de quien mira y pestaña **Archivos** para transferencia P2P directa de archivos y carpetas entre PCs emparejados (durante la sesión o independiente, con reanudación, verificación `BLAKE3`, menú **Compartir en Prisma** en el Explorador e integración con Prisma Launcher).
- **Mandos (en pruebas):** lectura USB y Bluetooth en vivo, prueba de sticks y gatillos, avisos de conexión y batería baja (también por el altavoz del mando por cable y Bluetooth: Opus en DualSense y SBC en DualShock 4), soporte para DualSense, DualShock 4, Xbox, DirectInput (joysticks de vuelo y volantes), 8BitDo en modo D, Pro Controller de Switch y soporte HID nativo **Steam Input** (**Valve Steam Controller** por cable/dongle/BLE, **Valve Steam Deck** y **HORI Wireless HORIPAD for Steam**, con botones traseros, touchpads e IMU de 6 ejes). Incluye gatillos adaptativos del DualSense (`Pasar`, `Apagado`, `Rígido`, `Clic`, `Vibración`), respuesta háptica por botones/gatillos/sticks y audio del PC (USB y Bluetooth), perfiles buscables por juego, capas, macros, remapeo de teclado/ratón, texto rápido, turbo, teclado circular para mando, menú radial de hasta 64 acciones, navegación de Prisma con mando, giroscopio/touchpad/flick stick, barra de luz, mods UDP de DSX (puerto 6969), puente Xbox opcional con VIIPER y ocultación del mando físico con **HidHide**.
- **Backup:** copia de seguridad en la nube en Google Drive (**Prisma Backup**) con cliente OAuth integrado (inicia sesión directamente sin crear proyecto en Google Cloud, o importa tu propio `client.json`), respaldo de carpetas y archivos sueltos, árbol de selección, exclusión automática de carpetas de compilación/dependencias/caché (`node_modules`, `target`, `.venv`, etc.), programaciones (las carpetas nuevas entran en modo **Solo manual** para configurar reglas antes del primer envío), prueba de velocidad de subida en RAM, límite de subida (`MB/s`), sincronización opcional de borrados/descargas con simulación instantánea y opción **Subir a Drive** en el Explorador. Incluye además la pestaña **Partidas** (respaldo y restauración de partidas de PC y emuladores integrado con Prisma Launcher y Steam Cloud), la pestaña **App de Drive** (lector local de solo lectura para Google Drive para ordenadores / `DriveFS`) y la subpestaña **Torrent** (controla **qBittorrent** local por WebUI —con credenciales en el Administrador de credenciales y árbol virtualizado para más de 50 mil archivos— para archivar torrents grandes directo en `Prisma Arquivo/<torrent>/...` dentro de una cuota local de disco, 100 GB por defecto, borrando cada archivo local solo cuando Drive confirma tamaño y SHA-256, pausando/reanudando ante el límite diario de 750 GB de Drive y retomando tras reiniciar el PC).
- **Recordatorios:** tipos personalizados, niveles de importancia, repetición (una vez, diario, semanal, mensual, cada N min/h), posponer, búsqueda, filtros e historial configurable (10 a 200), 4 estilos de notificación flotante (con opción de prioridad sobre pantalla completa exclusiva) y 4 tonos WASAPI, disparadores seguros para enlaces `http`/`https` o ejecutables locales, alertas opcionales por **Telegram** (token en el Administrador de credenciales) y sincronización entre PCs mediante Google Drive y P2P en tiempo real (`iroh`).
- **Descargas:** gestor HTTP/2 + `Range` multiconexión y multimirror (sondeo de `Accept-Ranges`, retroceso en `416`/`503`, subcarpetas automáticas por categoría, límite global de velocidad y prueba de velocidad), captura paralela nativa de streams HLS (`.m3u8`) e integración opcional en 1 clic con **`yt-dlp`** (verificado con `SHA2-256SUMS` oficial) y **`ffmpeg`** (conversión sincronizada `.ts → .mp4`, selector de resolución de `360p` a `4K` / **Mejor vídeo** o **Solo audio** `.mp3`), notificaciones flotantes en vivo, cierre limpio de procesos al salir y **extensión de navegador para Chromium y Firefox** (`extensions/prisma-dl`) con emparejamiento local automático (`Native Messaging` + token local en `127.0.0.1:17890`, pasando cookies y cabeceras por archivo temporal fuera de la línea de comandos).
- **Prisma Launcher:** el lanzador de juegos controla Prisma en el mismo PC por un canal privado de tu usuario de Windows (`prisma-link`): medidor, plan de energía, ventana sin bordes, volumen, inicio con HDR, opciones del driver NVIDIA, captura, repetición, invitaciones temporales y archivos P2P dirigidos de Compartir pantalla, partidas en la nube, perfiles del mando y bibliotecas de juegos.
- **Informar un error e Informe de fallo:** el botón del bicho arriba abre GitHub con el reporte listo (sin nombre de usuario, nombre del PC ni rutas), con borrador guardado automáticamente, captura de pantalla con **ocultación pixelada** para tapar datos sensibles (copiada al portapapeles para pegarla con Ctrl+V), exportación local en **`.zip` saneado** y **Autoprueba** en 1 clic; si Prisma falla, guarda el informe localmente en su carpeta de datos y avisa al volver a abrir.

![Perfiles de ajustes de Windows](docs/profiles.png)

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
- Todo lo que Prisma cambia en el sistema queda registrado en `acoes.log`, en su carpeta de datos (junto con los historiales reversibles de Ajustes, Diagnóstico y Engine Optimizer).
- H.264 no tiene modo de 10 bits: grabar en HDR10 usa HEVC.
- El contenido protegido, como Netflix, sale negro en las capturas.
- Compartir pantalla está en pruebas. Sin camino directo ni VPN, la conexión pasa por los relés públicos de n0 (cifrada de extremo a extremo). El código corto queda el tiempo elegido en tres relés públicos de nombres (dns.iroh.link, relay.pkarr.org y pkarr.pubky.org), firmado y sin nada que te identifique; si ninguno responde, la invitación larga funciona sin ellos. El micrófono de quien mira solo se envía si el anfitrión instala VB-CABLE opcional en la pestaña Red.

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

Las herramientas externas opcionales no vienen incluidas con Prisma y solo se descargan desde sus fuentes oficiales cuando lo pides en su pestaña: **ViGEmBus**, **HidHide** (MIT, Nefarius) y **VIIPER** en Mandos; **Virtual Display Driver / NefCon** y **VB-CABLE** (VB-Audio, donationware: el uso profesional requiere licencias de pago) en la pestaña Red de Compartir pantalla; **DXVK / DXVK-GPLAsync** en el optimizador de motor de Juegos; y **yt-dlp** (Unlicense, verificado con `SHA2-256SUMS`) en Descargas (que también usa `ffmpeg` de `PATH` o `tools` cuando está presente).

## Licencia

[PolyForm Noncommercial 1.0.0](LICENSE). Puedes usar, cambiar y compartir Prisma para cualquier fin no comercial. Venderlo o usarlo comercialmente necesita un permiso aparte del autor.

Para publicar una versión, consulta el [README en inglés](README.md#publishing-a-version).

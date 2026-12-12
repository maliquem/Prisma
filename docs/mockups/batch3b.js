// Lote 3B — Mockups 100% fiéis às funções reais de:
// 5) Inicialização (src/pages/startup.rs + src/sys/autostart.rs)
// 6) Serviços (src/pages/services.rs + src/sys/services.rs)
// 7) Desinstalar (src/pages/uninstall.rs + src/sys/uninstall.rs)

window.PRISMA_BATCH3B = (() => {
  const esc = (s) =>
    String(s ?? '').replace(/[&<>"']/g, (m) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[m]));

  const fold = (s) =>
    String(s || '')
      .normalize('NFD')
      .replace(/[\u0300-\u036f]/g, '')
      .toLowerCase();

  function fmtSizeMb(mb) {
    if (!mb || mb <= 0) return '';
    if (mb >= 1024) return `${(mb / 1024).toFixed(mb >= 10240 ? 1 : 2).replace('.', ',')} GB`;
    if (mb >= 1) return `${(mb >= 100 ? Math.round(mb) : mb.toFixed(1)).toString().replace('.', ',')} MB`;
    return `${Math.max(1, Math.round(mb * 1024))} KB`;
  }

  function fmtDate(d) {
    if (typeof d === 'string' && d.length === 8 && /^\d{8}$/.test(d)) {
      return `${d.slice(6, 8)}/${d.slice(4, 6)}/${d.slice(0, 4)}`;
    }
    return '—';
  }

  // ==================== DADOS BASE REAIS ====================
  const BOOT_SEED = [
    {
      id: 'steam',
      ico: 'St',
      name: 'Steam',
      source: 'Registro, só este usuário',
      regWhere: 'HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run',
      needsAdmin: false,
      enabled: true,
      sig: 'Assinado por Valve Corp.',
      command: '"C:\\Program Files (x86)\\Steam\\steam.exe" -silent',
    },
    {
      id: 'discord',
      ico: 'Dc',
      name: 'Discord',
      source: 'Registro, só este usuário',
      regWhere: 'HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run',
      needsAdmin: false,
      enabled: true,
      sig: 'Assinado por Discord Inc.',
      command: '"C:\\Users\\jael1\\AppData\\Local\\Discord\\Update.exe" --processStart Discord.exe',
    },
    {
      id: 'nvapp',
      ico: 'NV',
      name: 'NVIDIA App',
      source: 'Registro, todos os usuários',
      regWhere: 'HKLM\\Software\\Microsoft\\Windows\\CurrentVersion\\Run',
      needsAdmin: true,
      enabled: true,
      sig: 'Assinado por NVIDIA Corporation',
      command: '"C:\\Program Files\\NVIDIA Corporation\\NVIDIA App\\CEF\\NVIDIA App.exe" --minimized',
    },
    {
      id: 'realtek',
      ico: 'RT',
      name: 'Realtek HD Audio',
      source: 'Registro, todos os usuários',
      regWhere: 'HKLM\\Software\\Microsoft\\Windows\\CurrentVersion\\Run',
      needsAdmin: true,
      enabled: true,
      sig: 'Assinado por Realtek Semiconductor Corp.',
      command: '"C:\\Program Files\\Realtek\\Audio\\HDA\\RtkAudUService64.exe" -background',
    },
    {
      id: 'fancontrol',
      ico: 'FC',
      name: 'FanControl.lnk',
      source: 'Pasta Inicializar',
      regWhere: '%APPDATA%\\Microsoft\\Windows\\Start Menu\\Programs\\Startup',
      needsAdmin: false,
      enabled: true,
      sig: 'Sem assinatura própria',
      command: 'C:\\Users\\jael1\\AppData\\Roaming\\Microsoft\\Windows\\Start Menu\\Programs\\Startup\\FanControl.lnk',
    },
    {
      id: 'sharex',
      ico: 'SX',
      name: 'ShareX',
      source: 'Registro, só este usuário',
      regWhere: 'HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run',
      needsAdmin: false,
      enabled: true,
      sig: 'Assinado por Jaex',
      command: '"C:\\Program Files\\ShareX\\ShareX.exe" -silent',
    },
    {
      id: 'spotify',
      ico: 'Sp',
      name: 'Spotify',
      source: 'Registro, só este usuário',
      regWhere: 'HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run',
      needsAdmin: false,
      enabled: false,
      sig: 'Assinado por Spotify AB',
      command: '"C:\\Users\\jael1\\AppData\\Roaming\\Spotify\\Spotify.exe" --autostart --minimized',
    },
    {
      id: 'afterburner',
      ico: 'MS',
      name: 'MSI Afterburner',
      source: 'Registro, programas de 32 bits',
      regWhere: 'HKLM\\Software\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Run',
      needsAdmin: true,
      enabled: false,
      sig: "Assinado por Micro-Star INT'L CO., LTD.",
      command: '"C:\\Program Files (x86)\\MSI Afterburner\\MSIAfterburner.exe" /s',
    },
    {
      id: 'legacyaudio',
      ico: 'LA',
      name: 'LegacyAudioHelper.lnk',
      source: 'Pasta Inicializar, todos os usuários',
      regWhere: '%ProgramData%\\Microsoft\\Windows\\Start Menu\\Programs\\Startup',
      needsAdmin: true,
      enabled: false,
      sig: 'Assinatura inválida',
      command: 'C:\\ProgramData\\Microsoft\\Windows\\Start Menu\\Programs\\Startup\\LegacyAudioHelper.lnk',
    },
    {
      id: 'epic',
      ico: 'Ep',
      name: 'EpicGamesLauncher',
      source: 'Registro, só este usuário',
      regWhere: 'HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run',
      needsAdmin: false,
      enabled: false,
      sig: 'Assinado por Epic Games Inc.',
      command: '"C:\\Program Files (x86)\\Epic Games\\Launcher\\Portal\\Binaries\\Win64\\EpicGamesLauncher.exe" -silent',
    },
  ];

  const SVC_SEED = [
    {
      name: 'Audiosrv',
      display: 'Áudio do Windows',
      running: true,
      pid: 4128,
      start: 'Automático',
      protectedNote: 'Essencial para reprodução e gravação de som no Windows.',
      desc: 'Gerencia o áudio de programas baseados no Windows. Se este serviço for parado, os dispositivos de áudio e seus efeitos não funcionarão corretamente. Se ele for desativado, nenhum serviço que dependa explicitamente dele poderá ser iniciado.',
      bin: 'C:\\Windows\\System32\\svchost.exe -k LocalServiceNetworkRestricted -p',
    },
    {
      name: 'NVDisplay.ContainerLocalSystem',
      display: 'NVIDIA Display Container LS',
      running: true,
      pid: 2896,
      start: 'Automático',
      protectedNote: '',
      desc: 'Serviço de contêiner responsável pelo Painel de Controle NVIDIA, perfis de driver, detecção de monitores e comunicação com o driver gráfico.',
      bin: 'C:\\Windows\\System32\\DriverStore\\FileRepository\\nv_dispi.inf_amd64\\Display.NvContainer\\NVDisplay.Container.exe -s NVDisplay.ContainerLocalSystem',
    },
    {
      name: 'NvContainerLocalSystem',
      display: 'NVIDIA LocalSystem Container',
      running: true,
      pid: 2940,
      start: 'Automático',
      protectedNote: '',
      desc: 'Serviço de contêiner para recursos do NVIDIA App, sobreposição e captura de vídeo do driver.',
      bin: 'C:\\Program Files\\NVIDIA Corporation\\NvContainer\\nvcontainer.exe -s NvContainerLocalSystem -a',
    },
    {
      name: 'WinDefend',
      display: 'Serviço Microsoft Defender Antivírus',
      running: true,
      pid: 3104,
      start: 'Automático',
      protectedNote: 'Serviço protegido pelo Windows (PPL) — o sistema pode recusar parada manual.',
      desc: 'Ajuda a proteger os usuários contra malware e outros softwares potencialmente indesejados em tempo real.',
      bin: '"C:\\ProgramData\\Microsoft\\Windows Defender\\Platform\\4.18.25010.11-0\\MsMpEng.exe"',
    },
    {
      name: 'Spooler',
      display: 'Spooler de Impressão',
      running: true,
      pid: 3412,
      start: 'Automático',
      protectedNote: '',
      desc: 'Este serviço coloca trabalhos de impressão na fila e gerencia a interação com a impressora. Se você desativar este serviço, não poderá imprimir nem ver suas impressoras.',
      bin: 'C:\\Windows\\System32\\spoolsv.exe',
    },
    {
      name: 'XboxGipSvc',
      display: 'Serviço de Gerenciamento de Acessórios Xbox',
      running: true,
      pid: 5204,
      start: 'Manual',
      protectedNote: '',
      desc: 'Este serviço gerencia os acessórios Xbox conectados ao PC, incluindo controles sem fio, adaptadores e fones.',
      bin: 'C:\\Windows\\System32\\svchost.exe -k netsvcs -p',
    },
    {
      name: 'WSearch',
      display: 'Windows Search',
      running: true,
      pid: 6088,
      start: 'Automático',
      protectedNote: '',
      desc: 'Fornece indexação de conteúdo, armazenamento de propriedades em cache e resultados de pesquisa para arquivos, email e outros conteúdos.',
      bin: 'C:\\Windows\\system32\\SearchIndexer.exe /Embedding',
    },
    {
      name: 'wuauserv',
      display: 'Windows Update',
      running: false,
      pid: 0,
      start: 'Manual',
      protectedNote: '',
      desc: 'Habilita a detecção, o download e a instalação de atualizações para o Windows e outros programas. Se este serviço for desativado, o Windows Update e a Microsoft Store podem falhar.',
      bin: 'C:\\Windows\\system32\\svchost.exe -k netsvcs -p',
    },
    {
      name: 'SysMain',
      display: 'SysMain',
      running: false,
      pid: 0,
      start: 'Manual',
      protectedNote: '',
      desc: 'Mantém e aprimora o desempenho do sistema ao longo do tempo pré-carregando aplicativos usados com frequência na memória disponível.',
      bin: 'C:\\Windows\\system32\\svchost.exe -k LocalSystemNetworkRestricted -p',
    },
    {
      name: 'DiagTrack',
      display: 'Experiências e Telemetria de Usuário Conectado',
      running: false,
      pid: 0,
      start: 'Desativado',
      protectedNote: '',
      desc: 'Habilita recursos que dão suporte a experiências conectadas e envio de dados de diagnóstico e telemetria para a Microsoft.',
      bin: '%SystemRoot%\\System32\\svchost.exe -k utcsvc -p',
    },
    {
      name: 'WaaSMedicSvc',
      display: 'Serviço de Correção do Windows Update',
      running: false,
      pid: 0,
      start: 'Manual',
      protectedNote: 'Serviço protegido do sistema.',
      desc: 'Habilita a correção e a proteção dos componentes do Windows Update.',
      bin: 'C:\\Windows\\System32\\svchost.exe -k wusvcs -p',
    },
    {
      name: 'BthAvctpSvc',
      display: 'Serviço AVCTP',
      running: false,
      pid: 0,
      start: 'Manual',
      protectedNote: '',
      desc: '',
      bin: 'C:\\Windows\\System32\\svchost.exe -k LocalService -p',
    },
  ];

  const PROG_SEED = [
    { id: '7zip', ico: '7z', name: '7-Zip 24.09 (x64)', publisher: 'Igor Pavlov', version: '24.09', date: '20250114', sizeMb: 6.4, silentTag: 'NSIS', on: false },
    { id: 'adobe-cc', ico: 'Ad', name: 'Adobe Creative Cloud', publisher: 'Adobe Inc.', version: '6.4.0.361', date: '20241120', sizeMb: 1480, silentTag: '', on: true },
    { id: 'cyberpunk', ico: 'CP', name: 'Cyberpunk 2077', publisher: 'CD PROJEKT RED', version: '2.21', date: '20250202', sizeMb: 86528, silentTag: '', on: false },
    { id: 'epic', ico: 'Ep', name: 'Epic Games Launcher', publisher: 'Epic Games, Inc.', version: '1.3.128.0', date: '20241008', sizeMb: 942, silentTag: 'MSI', on: false },
    { id: 'gimp', ico: 'GP', name: 'GIMP 2.10.38', publisher: 'The GIMP Team', version: '2.10.38', date: '20240915', sizeMb: 812, silentTag: 'Inno', on: true },
    { id: 'chrome', ico: 'Ch', name: 'Google Chrome', publisher: 'Google LLC', version: '134.0.6998.8', date: '20250301', sizeMb: 640, silentTag: '', on: false },
    { id: 'obs', ico: 'OB', name: 'OBS Studio', publisher: 'OBS Project', version: '31.0.1', date: '20250129', sizeMb: 428, silentTag: 'NSIS', on: false },
    { id: 'qbt', ico: 'qB', name: 'qBittorrent', publisher: 'The qBittorrent project', version: '5.0.3', date: '20250105', sizeMb: 134, silentTag: 'NSIS', on: false },
    { id: 'vscode', ico: 'VS', name: 'Microsoft Visual Studio Code (User)', publisher: 'Microsoft Corporation', version: '1.98.0', date: '20250304', sizeMb: 412, silentTag: 'Inno', on: false },
    { id: 'vlc', ico: 'VL', name: 'VLC media player', publisher: 'VideoLAN', version: '3.0.21', date: '20240712', sizeMb: 168, silentTag: 'NSIS', on: false },
    { id: 'winrar', ico: 'WR', name: 'WinRAR 7.01 (64-bit)', publisher: 'win.rar GmbH', version: '7.01.0', date: '20240819', sizeMb: 12.8, silentTag: '', on: false },
  ];

  const LEFT_SEED = [
    {
      id: 'l1',
      program: 'GIMP 2.10.38',
      label: 'C:\\Program Files\\GIMP 2',
      kind: 'Folder',
      sizeMb: 46.2,
      on: true,
      match: 'exact',
      note: 'Nome exato do programa',
    },
    {
      id: 'l2',
      program: 'GIMP 2.10.38',
      label: 'C:\\Users\\jael1\\AppData\\Roaming\\GIMP',
      kind: 'Folder',
      sizeMb: 18.5,
      on: true,
      match: 'exact',
      note: 'Nome exato em AppData\\Roaming',
    },
    {
      id: 'l3',
      program: 'GIMP 2.10.38',
      label: 'C:\\Users\\jael1\\Desktop\\GIMP 2.10.38.lnk',
      kind: 'File',
      sizeMb: 0.002,
      on: true,
      match: 'exact',
      note: 'Atalho exato na Área de Trabalho',
    },
    {
      id: 'l4',
      program: 'GIMP 2.10.38',
      label: 'HKCU\\Software\\GIMP',
      kind: 'Registry',
      sizeMb: 0,
      on: true,
      match: 'exact',
      note: 'Chave exata · backup .reg antes de remover',
    },
    {
      id: 'l5',
      program: 'Adobe Creative Cloud',
      label: 'C:\\Program Files\\Common Files\\Adobe\\Adobe Creative Cloud',
      kind: 'Folder',
      sizeMb: 124.8,
      on: true,
      match: 'exact',
      note: 'Nome exato do programa',
    },
    {
      id: 'l6',
      program: 'Adobe Creative Cloud',
      label: 'HKLM\\Software\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Adobe Creative Cloud',
      kind: 'Registry',
      sizeMb: 0,
      on: true,
      match: 'exact',
      note: 'Chave de desinstalação · backup .reg antes',
    },
    {
      id: 'l7',
      program: 'GIMP 2.10.38',
      label: 'C:\\Users\\jael1\\Documents\\My Games\\GIMP Projects',
      kind: 'Folder',
      sizeMb: 312.0,
      on: false,
      match: 'save',
      note: 'Pasta protegida (Documentos / saves) — nunca vem marcada',
    },
    {
      id: 'l8',
      program: 'Adobe Creative Cloud',
      label: 'C:\\Users\\jael1\\AppData\\LocalLow\\Adobe',
      kind: 'Folder',
      sizeMb: 9.4,
      on: false,
      match: 'save',
      note: 'Pasta protegida (AppData\\LocalLow) — confira antes de marcar',
    },
    {
      id: 'l9',
      program: 'Adobe Creative Cloud',
      label: 'C:\\Users\\jael1\\Saved Games\\Adobe Presets',
      kind: 'Folder',
      sizeMb: 4.1,
      on: false,
      match: 'save',
      note: 'Pasta protegida (Saved Games) — nunca vem marcada',
    },
    {
      id: 'l10',
      program: 'Adobe Creative Cloud',
      label: 'HKCU\\Software\\Adobe',
      kind: 'Registry',
      sizeMb: 0,
      on: false,
      match: 'partial',
      note: 'Pasta da empresa — desmarcada para conferência',
    },
  ];

  // ==================== ESTADO INTERATIVO ====================
  const st = {
    // 5. Inicialização
    bootItems: BOOT_SEED.map((x) => ({ ...x })),
    bootSelId: 'steam',
    bootSort: 0, // 0 Nome, 1 Ativados, 2 Desativados
    bootFilter: 0, // 0 Todos, 1 Ativados, 2 Desativados
    bootQuery: '',
    bootElevated: true,
    bootConfirmRm: false,

    // 6. Serviços
    services: SVC_SEED.map((x) => ({ ...x })),
    svcSel: 'Audiosrv',
    svcFilter: 0, // 0 Todos, 1 Rodando, 2 Parados
    svcQuery: '',
    svcElevated: true,
    svcMenuFor: null, // service name with open context menu
    svcConfirm: null, // { kind: 'stop' | 'restart', name, display }

    // 7. Desinstalar
    unMode: 'list', // 'list' | 'running' | 'review'
    unElevated: true,
    unRestore: true,
    unSilent: true,
    unSort: 0, // 0 Nome, 2 Data, 1 Tamanho (mesma convenção de BY em uninstall.rs)
    unFilterSel: false,
    unQuery: '',
    unPrograms: PROG_SEED.map((x) => ({ ...x })),
    unConfirmGo: false,
    unConfirmClean: false,
    unNotice: null, // { title, body, warn }
    unJobStage: 'removing', // 'restore' | 'removing' | 'scanning'
    unJobQueue: ['GIMP 2.10.38', 'Adobe Creative Cloud', 'Epic Games Launcher'],
    unJobDone: [['GIMP 2.10.38', true]],
    unJobCurrent: 'Adobe Creative Cloud',
    unJobRestoreStatus: true, // null | true | false
    unLeftovers: LEFT_SEED.map((x) => ({ ...x })),
    unLeftFilter: 'all', // 'all' | 'Folder' | 'File' | 'Registry'
    unStuck: [],
  };

  function resetBoot() {
    st.bootItems = BOOT_SEED.map((x) => ({ ...x }));
    st.bootSort = 0;
    st.bootFilter = 0;
    st.bootQuery = '';
    st.bootConfirmRm = false;
  }

  function resetServices() {
    st.services = SVC_SEED.map((x) => ({ ...x }));
    st.svcFilter = 0;
    st.svcQuery = '';
    st.svcMenuFor = null;
    st.svcConfirm = null;
  }

  function resetUninstall() {
    st.unPrograms = PROG_SEED.map((x) => ({ ...x }));
    st.unLeftovers = LEFT_SEED.map((x) => ({ ...x }));
    st.unSort = 0;
    st.unFilterSel = false;
    st.unQuery = '';
    st.unRestore = true;
    st.unSilent = true;
    st.unConfirmGo = false;
    st.unConfirmClean = false;
    st.unNotice = null;
    st.unLeftFilter = 'all';
    st.unStuck = [];
  }

  // ==================== 5. INICIALIZAÇÃO ====================
  function bootSignatureMeta(sig) {
    if (sig.startsWith('Assinado por')) {
      return { cls: 'ok', color: 'var(--ok)', tag: 'Assinatura válida', bg: 'var(--ok-bg)', bd: 'var(--ok-bd)', icon: '✓' };
    }
    if (sig.includes('inválida')) {
      return { cls: 'rec', color: 'var(--rec)', tag: 'Assinatura inválida', bg: 'var(--rec-bg)', bd: 'var(--rec-bd)', icon: '!' };
    }
    return { cls: 'warn', color: 'var(--warn)', tag: 'Sem assinatura', bg: 'var(--warn-bg)', bd: 'var(--warn-bd)', icon: '⚠' };
  }

  function filteredBootItems() {
    const q = fold(st.bootQuery).trim();
    let list = st.bootItems.filter((it) => {
      if (st.bootFilter === 1 && !it.enabled) return false;
      if (st.bootFilter === 2 && it.enabled) return false;
      if (!q) return true;
      return fold(`${it.name} ${it.source} ${it.command} ${it.sig}`).includes(q);
    });
    list = list.slice().sort((a, b) => {
      if (st.bootSort === 1 && a.enabled !== b.enabled) return a.enabled ? -1 : 1;
      if (st.bootSort === 2 && a.enabled !== b.enabled) return a.enabled ? 1 : -1;
      return a.name.toLowerCase().localeCompare(b.name.toLowerCase());
    });
    return list;
  }

  const screenStartup = {
    id: 'startup',
    navPage: 'Startup',
    label: '5. Inicialização',
    rustFile: 'src/pages/startup.rs + src/sys/autostart.rs',
    states: [
      {
        id: 'default',
        label: 'Lista + assinado',
        apply: () => {
          resetBoot();
          st.bootElevated = true;
          st.bootSelId = 'steam';
        },
      },
      {
        id: 'unsigned',
        label: 'Assinatura inválida / ausente',
        apply: () => {
          resetBoot();
          st.bootElevated = true;
          st.bootSelId = 'legacyaudio';
        },
      },
      {
        id: 'no-admin',
        label: 'Sem administrador (HKLM)',
        apply: () => {
          resetBoot();
          st.bootElevated = false;
          st.bootSelId = 'nvapp';
        },
      },
      {
        id: 'confirm-rm',
        label: 'Confirmar remoção',
        apply: () => {
          resetBoot();
          st.bootElevated = true;
          st.bootSelId = 'discord';
          st.bootConfirmRm = true;
        },
      },
      {
        id: 'empty-sel',
        label: 'Nenhum selecionado',
        apply: () => {
          resetBoot();
          st.bootElevated = true;
          st.bootSelId = null;
        },
      },
    ],
    audit: [
      'Cabeçalho com contagem real <code>N de M abrem com o Windows.</code> e botão primário único <code>Adicionar</code> (<code>app.pick_exe()</code> → grava em <code>HKCU\\...\\Run</code>)',
      'Ordenação real em 3 opções (<code>Nome</code> / <code>Ativados</code> / <code>Desativados</code>) + busca em tempo real e filtros por pílulas com contagem',
      'Interruptor pílula (<code>.switch</code>) em cada item — liga e desliga gravando em <code>Explorer\\StartupApproved</code>, sempre sincronizado com o Gerenciador de Tarefas',
      'Todas as 5 origens reais de <code>autostart::Source</code>: <code>Registro, só este usuário</code>, <code>Registro, todos os usuários</code>, <code>Registro, programas de 32 bits</code>, <code>Pasta Inicializar</code> e <code>Pasta Inicializar, todos os usuários</code>',
      'Painel lateral de inspeção: estado, origem, verificação real de assinatura (<code>Assinado por…</code> verde / <code>Sem assinatura própria</code> âmbar / <code>Assinatura inválida</code> vermelho) e linha de comando completa',
      'Botão <code>Remover da inicialização</code> com confirmação <code>ui.ask("boot-rm")</code> esclarecendo que o programa continua instalado + bloqueio/aviso <code>Precisa do Prisma como administrador</code> para itens HKLM/todos os usuários',
    ],
    render() {
      const total = st.bootItems.length;
      const onCount = st.bootItems.filter((i) => i.enabled).length;
      const offCount = total - onCount;
      const rows = filteredBootItems();
      const sel = st.bootItems.find((i) => i.id === st.bootSelId) || null;
      const sigMeta = sel ? bootSignatureMeta(sel.sig) : null;

      const rmModal =
        st.bootConfirmRm && sel
          ? `
            <div class="modal-backdrop" id="boot-rm-backdrop" style="align-items:center;padding-top:0;">
              <div class="palette-modal" style="width:470px;padding:18px 20px;">
                <div style="display:flex;align-items:center;justify-content:space-between;gap:12px;margin-bottom:8px;">
                  <h3 style="margin:0;font-size:16px;font-weight:600;color:var(--text);">Remover da inicialização?</h3>
                  <button class="btn sm" id="boot-rm-x">✕</button>
                </div>
                <p style="margin:0 0 14px;font-size:13.5px;color:var(--text2);line-height:1.48;">
                  <strong>${esc(sel.name)}</strong> deixa de abrir com o Windows. O programa continua instalado normalmente no computador.
                </p>
                <div class="code-line" style="margin-bottom:16px;font-size:11.5px;">${esc(sel.command)}</div>
                <div style="display:flex;justify-content:flex-end;gap:8px;">
                  <button class="btn sm" id="boot-rm-cancel">Cancelar</button>
                  <button class="btn sm danger" id="boot-rm-ok">Remover da inicialização</button>
                </div>
              </div>
            </div>
          `
          : '';

      return `
        <div class="page-head">
          <div>
            <div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap;">
              <h1 class="page-title">Inicialização</h1>
              <span class="badge ok"><span class="dot"></span>${onCount} ativados</span>
              ${!st.bootElevated ? '<span class="badge warn">Sem administrador</span>' : ''}
            </div>
            <p class="page-sub">${onCount} de ${total} abrem com o Windows. Sincronizado com o Gerenciador de Tarefas.</p>
          </div>
          <div class="head-actions">
            <button class="btn primary" id="boot-add">+ Adicionar</button>
          </div>
        </div>

        <div style="display:grid;grid-template-columns:1fr 344px;gap:14px;flex:1;min-height:0;">
          <div class="card pane-scroll" style="padding:14px 16px;">
            <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;margin-bottom:12px;flex:none;">
              <div class="search-box" style="flex:1;min-width:200px;height:34px;">
                <span style="color:var(--muted);">⌕</span>
                <input id="boot-search" type="text" value="${esc(st.bootQuery)}" placeholder="Buscar programa, origem ou comando…">
                ${st.bootQuery ? '<button class="btn sm" id="boot-q-clear" style="height:22px;padding:0 6px;border:0;background:transparent;color:var(--muted);">✕</button>' : ''}
              </div>
              <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap;">
                <span style="font-size:12px;color:var(--muted);">Ordenar:</span>
                <div class="tabs">
                  ${['Nome', 'Ativados', 'Desativados']
                    .map(
                      (lbl, idx) =>
                        `<button class="tab-btn ${st.bootSort === idx ? 'active' : ''}" data-boot-sort="${idx}" style="padding:5px 10px;font-size:12px;">${lbl}</button>`
                    )
                    .join('')}
                </div>
              </div>
            </div>

            <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;margin-bottom:10px;flex:none;">
              <div style="display:flex;gap:6px;flex-wrap:wrap;">
                ${[
                  [0, `Todos (${total})`],
                  [1, `Ativados (${onCount})`],
                  [2, `Desativados (${offCount})`],
                ]
                  .map(
                    ([fid, flbl]) =>
                      `<button class="state-chip ${st.bootFilter === fid ? 'active' : ''}" data-boot-filter="${fid}">${flbl}</button>`
                  )
                  .join('')}
              </div>
              <span style="font-size:12px;color:var(--muted);">${rows.length} ${rows.length === 1 ? 'item exibido' : 'itens exibidos'}</span>
            </div>

            <div class="pane-body">
              ${
                rows.length === 0
                  ? `<div style="padding:28px 14px;text-align:center;color:var(--muted);font-size:13.5px;">Nenhum programa encontrado para este filtro.</div>`
                  : rows
                      .map((it) => {
                        const isSel = it.id === st.bootSelId;
                        const sm = bootSignatureMeta(it.sig);
                        const locked = it.needsAdmin && !st.bootElevated;
                        return `
                          <div class="list-item ${isSel ? 'active' : ''}" data-boot-pick="${esc(it.id)}" style="padding:10px 12px;gap:12px;">
                            <span class="app-ico" style="${it.enabled ? '' : 'opacity:0.55;color:var(--muted);'}">${esc(it.ico)}</span>
                            <div style="flex:1;min-width:0;">
                              <div style="display:flex;align-items:center;gap:7px;min-width:0;">
                                <span style="font-size:13.5px;font-weight:600;color:${it.enabled ? 'var(--text)' : 'var(--text2)'};white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(it.name)}</span>
                                ${sm.cls !== 'ok' ? `<span class="badge ${sm.cls}" style="height:19px;padding:0 7px;font-size:10.5px;">${esc(sm.tag)}</span>` : ''}
                                ${locked ? '<span class="badge warn" style="height:19px;padding:0 7px;font-size:10.5px;">Admin</span>' : ''}
                              </div>
                              <div style="font-size:12px;color:var(--muted);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;margin-top:2px;">${esc(it.source)}</div>
                            </div>
                            <div class="switch-wrap" data-boot-toggle="${esc(it.id)}" title="${locked ? 'Precisa do Prisma como administrador' : it.enabled ? 'Desativar na inicialização' : 'Ativar na inicialização'}" style="gap:8px;flex:none;${locked ? 'opacity:0.65;' : ''}">
                              <span style="font-size:12px;color:${it.enabled ? 'var(--ok)' : 'var(--muted)'};min-width:64px;text-align:right;font-weight:500;">${it.enabled ? 'Ativado' : 'Desativado'}</span>
                              <div class="switch ${it.enabled ? 'on' : ''}"></div>
                            </div>
                          </div>
                        `;
                      })
                      .join('')
              }
            </div>
          </div>

          <div class="card pane-scroll" style="padding:16px 18px;">
            ${
              !sel
                ? `
                  <div style="flex:1;display:flex;flex-direction:column;justify-content:center;align-items:flex-start;gap:10px;padding:12px 4px;">
                    <span class="badge">Inspeção</span>
                    <div style="font-size:14px;color:var(--text2);line-height:1.5;">Escolha um item para ver de onde ele vem e quem assinou.</div>
                    <div style="font-size:12px;color:var(--muted);line-height:1.45;">Ligar ou desligar usa a mesma chave <code>StartupApproved</code> do Gerenciador de Tarefas.</div>
                  </div>
                `
                : `
                  <div class="pane-body" style="display:flex;flex-direction:column;gap:14px;">
                    <div style="display:flex;align-items:flex-start;gap:12px;">
                      <span class="app-ico" style="width:40px;height:40px;font-size:14px;">${esc(sel.ico)}</span>
                      <div style="flex:1;min-width:0;">
                        <h2 class="card-title" style="font-size:16px;line-height:1.25;word-break:break-word;">${esc(sel.name)}</h2>
                        <div style="display:flex;gap:6px;flex-wrap:wrap;margin-top:7px;">
                          <span class="badge ${sel.enabled ? 'ok' : ''}"><span class="dot"></span>${sel.enabled ? 'Ativado' : 'Desativado'}</span>
                          <span class="badge cyan">${esc(sel.source)}</span>
                        </div>
                      </div>
                    </div>

                    <div class="switch-tile ${sel.enabled ? 'on' : ''}" id="boot-detail-sw" style="padding:10px 12px;">
                      <div style="min-width:0;">
                        <div class="st-title" style="font-size:13px;">Abrir com o Windows</div>
                        <div class="st-sub">${sel.enabled ? 'Inicia automaticamente ao entrar' : 'Pausado no StartupApproved'}</div>
                      </div>
                      <div class="switch ${sel.enabled ? 'on' : ''}"></div>
                    </div>

                    <div>
                      <div style="font-size:11.5px;font-weight:600;color:var(--muted);text-transform:uppercase;letter-spacing:0.04em;margin-bottom:6px;">Assinatura digital</div>
                      <div style="padding:10px 12px;border-radius:9px;background:${sigMeta.bg};border:1px solid ${sigMeta.bd};display:flex;align-items:flex-start;gap:9px;">
                        <span style="width:20px;height:20px;border-radius:50%;background:rgba(0,0,0,0.22);color:${sigMeta.color};display:inline-flex;align-items:center;justify-content:center;font-size:11.5px;font-weight:700;flex:none;margin-top:1px;">${sigMeta.icon}</span>
                        <div style="min-width:0;">
                          <div style="font-size:13px;font-weight:600;color:${sigMeta.color};">${esc(sel.sig)}</div>
                          <div style="font-size:11.5px;color:var(--text2);margin-top:2px;">
                            ${
                              sigMeta.cls === 'ok'
                                ? 'Certificado digital verificado pelo Windows.'
                                : sigMeta.cls === 'rec'
                                ? 'O arquivo foi alterado ou o certificado falhou na validação.'
                                : 'O executável ou atalho não traz assinatura digital própria.'
                            }
                          </div>
                        </div>
                      </div>
                    </div>

                    <div>
                      <div style="font-size:11.5px;font-weight:600;color:var(--muted);text-transform:uppercase;letter-spacing:0.04em;margin-bottom:6px;">Origem</div>
                      <div class="code-line" style="font-size:11.5px;">${esc(sel.regWhere)}</div>
                    </div>

                    <div>
                      <div style="font-size:11.5px;font-weight:600;color:var(--muted);text-transform:uppercase;letter-spacing:0.04em;margin-bottom:6px;">Comando</div>
                      <div class="code-line" style="font-size:11.5px;">${esc(sel.command)}</div>
                    </div>

                    ${
                      sel.needsAdmin && !st.bootElevated
                        ? `
                          <div class="warn-banner" style="margin-top:0;align-items:flex-start;">
                            <span>⚠</span>
                            <span>Precisa do Prisma como administrador para alterar ou remover itens de todos os usuários.</span>
                          </div>
                        `
                        : ''
                    }
                  </div>

                  <div style="padding-top:12px;margin-top:12px;border-top:1px solid var(--line);flex:none;">
                    <button class="btn danger" id="boot-rm-btn" style="width:100%;" ${sel.needsAdmin && !st.bootElevated ? 'title="Precisa do Prisma como administrador"' : ''}>Remover da inicialização</button>
                  </div>
                `
            }
          </div>
        </div>
        ${rmModal}
      `;
    },
    bind(el, ctx) {
      const toggleItem = (id) => {
        const it = st.bootItems.find((x) => x.id === id);
        if (!it) return;
        if (it.needsAdmin && !st.bootElevated) {
          ctx.toast('Precisa do Prisma como administrador');
          return;
        }
        it.enabled = !it.enabled;
        ctx.toast(`${it.name}: ${it.enabled ? 'ativado' : 'desativado'} na inicialização`);
        ctx.rerender();
      };

      el.querySelector('#boot-add')?.addEventListener('click', () => {
        ctx.toast('Abre o seletor do Windows para escolher um .exe (grava em Registro, só este usuário)');
      });
      el.querySelector('#boot-search')?.addEventListener('input', (e) => {
        st.bootQuery = e.target.value;
        ctx.rerenderKeepFocus('#boot-search');
      });
      el.querySelector('#boot-q-clear')?.addEventListener('click', () => {
        st.bootQuery = '';
        ctx.rerenderKeepFocus('#boot-search');
      });
      el.querySelectorAll('[data-boot-sort]').forEach((b) => {
        b.addEventListener('click', () => {
          st.bootSort = +b.dataset.bootSort;
          ctx.rerender();
        });
      });
      el.querySelectorAll('[data-boot-filter]').forEach((b) => {
        b.addEventListener('click', () => {
          st.bootFilter = +b.dataset.bootFilter;
          ctx.rerender();
        });
      });
      el.querySelectorAll('[data-boot-toggle]').forEach((sw) => {
        sw.addEventListener('click', (e) => {
          e.stopPropagation();
          toggleItem(sw.dataset.bootToggle);
        });
      });
      el.querySelectorAll('[data-boot-pick]').forEach((row) => {
        row.addEventListener('click', () => {
          st.bootSelId = row.dataset.bootPick;
          ctx.rerender();
        });
      });
      el.querySelector('#boot-detail-sw')?.addEventListener('click', () => {
        if (st.bootSelId) toggleItem(st.bootSelId);
      });
      el.querySelector('#boot-rm-btn')?.addEventListener('click', () => {
        const sel = st.bootItems.find((i) => i.id === st.bootSelId);
        if (!sel) return;
        st.bootConfirmRm = true;
        ctx.rerender();
      });

      const closeModal = () => {
        st.bootConfirmRm = false;
        ctx.rerender();
      };
      el.querySelector('#boot-rm-x')?.addEventListener('click', closeModal);
      el.querySelector('#boot-rm-cancel')?.addEventListener('click', closeModal);
      el.querySelector('#boot-rm-backdrop')?.addEventListener('click', (e) => {
        if (e.target.id === 'boot-rm-backdrop') closeModal();
      });
      el.querySelector('#boot-rm-ok')?.addEventListener('click', () => {
        const idx = st.bootItems.findIndex((i) => i.id === st.bootSelId);
        if (idx >= 0) {
          const sel = st.bootItems[idx];
          if (sel.needsAdmin && !st.bootElevated) {
            st.bootConfirmRm = false;
            ctx.toast('Precisa do Prisma como administrador');
            ctx.rerender();
            return;
          }
          st.bootItems.splice(idx, 1);
          st.bootSelId = null;
          ctx.toast(`${sel.name} removido da inicialização`);
        }
        st.bootConfirmRm = false;
        ctx.rerender();
      });
    },
  };

  // ==================== 6. SERVIÇOS ====================
  function filteredServices() {
    const q = fold(st.svcQuery).trim();
    return st.services.filter((s) => {
      if (st.svcFilter === 1 && !s.running) return false;
      if (st.svcFilter === 2 && s.running) return false;
      if (!q) return true;
      return fold(`${s.display} ${s.name}`).includes(q);
    });
  }

  const screenServices = {
    id: 'services',
    navPage: 'Services',
    label: '6. Serviços',
    rustFile: 'src/pages/services.rs + src/sys/services.rs',
    states: [
      {
        id: 'running',
        label: 'Serviço rodando (padrão)',
        apply: () => {
          resetServices();
          st.svcElevated = true;
          st.svcSel = 'Audiosrv';
        },
      },
      {
        id: 'stopped',
        label: 'Serviço parado (Iniciar)',
        apply: () => {
          resetServices();
          st.svcElevated = true;
          st.svcFilter = 2;
          st.svcSel = 'wuauserv';
        },
      },
      {
        id: 'ctx-menu',
        label: 'Menu botão direito',
        apply: () => {
          resetServices();
          st.svcElevated = true;
          st.svcSel = 'Spooler';
          st.svcMenuFor = 'Spooler';
        },
      },
      {
        id: 'confirm-stop',
        label: 'Confirmar parar serviço',
        apply: () => {
          resetServices();
          st.svcElevated = true;
          st.svcSel = 'Spooler';
          st.svcConfirm = { kind: 'stop', name: 'Spooler', display: 'Spooler de Impressão' };
        },
      },
      {
        id: 'no-admin',
        label: 'Sem admin / sem descrição',
        apply: () => {
          resetServices();
          st.svcElevated = false;
          st.svcSel = 'BthAvctpSvc';
        },
      },
    ],
    audit: [
      'Cabeçalho com contagem real <code>N rodando de M.</code> e botão secundário <code>Editar no Windows</code> (abre <code>services.msc</code>)',
      'Abas de filtro com contagem (<code>Todos</code> / <code>Rodando</code> / <code>Parados</code>) e busca em tempo real por nome exibido ou nome interno do serviço',
      'Lista com ponto de estado (verde rodando / neutro parado), nome exibido, nome interno e badge do tipo de início (<code>Automático</code> / <code>Manual</code> / <code>Desativado</code>)',
      'Menu de contexto (botão direito ou <code>⋯</code>): <code>Iniciar</code>, <code>Parar</code>, <code>Reiniciar</code> e <code>Propriedades</code> (automação UIA na janela nativa do serviço)',
      'Painel de detalhes em português: estado, tipo de início, <code>PID</code> (quando rodando), descrição real do Windows (ou <code>O serviço não traz descrição.</code>), alerta em serviços protegidos e caminho do executável',
      'Ações <code>Iniciar</code> (CTA primário quando parado), <code>Parar</code> e <code>Reiniciar</code> com confirmação modal (<code>svc-stop</code> / <code>svc-restart</code>) e bloqueio <code>Precisa do Prisma como administrador</code> quando não elevado',
    ],
    render() {
      const total = st.services.length;
      const runCount = st.services.filter((s) => s.running).length;
      const stopCount = total - runCount;
      const rows = filteredServices();
      const sel = st.services.find((s) => s.name === st.svcSel) || null;
      const menuSvc = st.svcMenuFor ? st.services.find((s) => s.name === st.svcMenuFor) : null;

      const confirmModal = st.svcConfirm
        ? `
          <div class="modal-backdrop" id="svc-cf-backdrop" style="align-items:center;padding-top:0;">
            <div class="palette-modal" style="width:460px;padding:18px 20px;">
              <div style="display:flex;align-items:center;justify-content:space-between;gap:12px;margin-bottom:8px;">
                <h3 style="margin:0;font-size:16px;font-weight:600;color:var(--text);">${st.svcConfirm.kind === 'stop' ? 'Parar este serviço?' : 'Reiniciar este serviço?'}</h3>
                <button class="btn sm" id="svc-cf-x">✕</button>
              </div>
              <p style="margin:0 0 16px;font-size:13.5px;color:var(--text2);line-height:1.48;">
                ${
                  st.svcConfirm.kind === 'stop'
                    ? `<strong>${esc(st.svcConfirm.display)}</strong> vai parar agora. Programas que dependem dele podem deixar de funcionar.`
                    : `<strong>${esc(st.svcConfirm.display)}</strong> vai parar e iniciar de novo.`
                }
              </p>
              <div style="display:flex;justify-content:flex-end;gap:8px;">
                <button class="btn sm" id="svc-cf-cancel">Cancelar</button>
                <button class="btn sm ${st.svcConfirm.kind === 'stop' ? 'danger' : 'warn'}" id="svc-cf-ok">${st.svcConfirm.kind === 'stop' ? 'Parar serviço' : 'Reiniciar serviço'}</button>
              </div>
            </div>
          </div>
        `
        : '';

      return `
        <div class="page-head">
          <div>
            <div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap;">
              <h1 class="page-title">Serviços</h1>
              <span class="badge ok"><span class="dot"></span>${runCount} rodando</span>
              ${!st.svcElevated ? '<span class="badge warn">Sem administrador</span>' : ''}
            </div>
            <p class="page-sub">${runCount} rodando de ${total}. Consulte o que cada serviço faz antes de parar.</p>
          </div>
          <div class="head-actions">
            <button class="btn" id="svc-native">Editar no Windows</button>
          </div>
        </div>

        <div style="display:grid;grid-template-columns:1fr 354px;gap:14px;flex:1;min-height:0;">
          <div class="card pane-scroll" style="padding:14px 16px;">
            <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;margin-bottom:12px;flex:none;">
              <div class="tabs">
                ${[
                  [0, 'Todos', total],
                  [1, 'Rodando', runCount],
                  [2, 'Parados', stopCount],
                ]
                  .map(
                    ([fid, flbl, cnt]) => `
                      <button class="tab-btn ${st.svcFilter === fid ? 'active' : ''}" data-svc-filter="${fid}" style="padding:6px 11px;font-size:12.5px;">
                        <span>${flbl}</span>
                        <span class="badge" style="height:18px;padding:0 6px;font-size:10.5px;">${cnt}</span>
                      </button>
                    `
                  )
                  .join('')}
              </div>
              <div class="search-box" style="flex:1;min-width:190px;height:34px;">
                <span style="color:var(--muted);">⌕</span>
                <input id="svc-search" type="text" value="${esc(st.svcQuery)}" placeholder="Buscar por nome ou serviço…">
                ${st.svcQuery ? '<button class="btn sm" id="svc-q-clear" style="height:22px;padding:0 6px;border:0;background:transparent;color:var(--muted);">✕</button>' : ''}
              </div>
            </div>

            <div class="pane-body" style="position:relative;">
              ${
                rows.length === 0
                  ? `<div style="padding:28px 14px;text-align:center;color:var(--muted);font-size:13.5px;">Nenhum serviço encontrado para esta busca.</div>`
                  : rows
                      .map((s, rIdx) => {
                        const isSel = s.name === st.svcSel;
                        const isAuto = s.start.startsWith('Auto');
                        const menuOpen = menuSvc && menuSvc.name === s.name;
                        const flipUp = rIdx >= rows.length - 3 && rows.length > 4;
                        return `
                          <div style="position:relative;">
                            <div class="list-item ${isSel ? 'active' : ''}" data-svc-pick="${esc(s.name)}" style="padding:8px 11px;gap:10px;">
                              <span style="width:8px;height:8px;border-radius:50%;flex:none;background:${s.running ? 'var(--ok)' : 'rgba(132,142,163,0.45)'};box-shadow:${s.running ? '0 0 0 3px rgba(86,227,159,0.16)' : 'none'};"></span>
                              <div style="flex:1;min-width:0;">
                                <div style="font-size:13.5px;font-weight:${isSel ? '600' : '500'};color:var(--text);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(s.display)}</div>
                                <div style="font-size:11.5px;color:var(--muted);font-family:Consolas,monospace;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(s.name)}${s.running ? ` · PID ${s.pid}` : ''}</div>
                              </div>
                              <span class="badge ${isAuto ? 'cyan' : ''}" style="flex:none;">${esc(s.start)}</span>
                              <button class="btn sm" data-svc-menu="${esc(s.name)}" title="Ações do serviço (ou botão direito)" style="width:28px;height:26px;padding:0;flex:none;">⋯</button>
                            </div>
                            ${
                              menuOpen
                                ? `
                                  <div style="position:absolute;right:12px;${flipUp ? 'bottom:46px;' : 'top:46px;'}z-index:25;width:196px;background:#141923;border:1px solid var(--border2);border-radius:10px;padding:5px;box-shadow:0 16px 38px rgba(0,0,0,0.65);display:flex;flex-direction:column;gap:2px;">
                                    <button class="btn sm" data-svc-act="start" ${s.running ? 'disabled' : ''} style="justify-content:flex-start;border:0;background:transparent;width:100%;">Iniciar</button>
                                    <button class="btn sm" data-svc-act="stop" ${!s.running ? 'disabled' : ''} style="justify-content:flex-start;border:0;background:transparent;width:100%;color:${s.running ? 'var(--rec)' : 'var(--muted)'};">Parar</button>
                                    <button class="btn sm" data-svc-act="restart" ${!s.running ? 'disabled' : ''} style="justify-content:flex-start;border:0;background:transparent;width:100%;">Reiniciar</button>
                                    <div style="height:1px;background:var(--line);margin:3px 4px;"></div>
                                    <button class="btn sm" data-svc-act="props" style="justify-content:flex-start;border:0;background:transparent;width:100%;color:var(--accent);">Propriedades</button>
                                  </div>
                                `
                                : ''
                            }
                          </div>
                        `;
                      })
                      .join('')
              }
            </div>
          </div>

          <div class="card pane-scroll" style="padding:16px 18px;">
            ${
              !sel
                ? `
                  <div style="flex:1;display:flex;flex-direction:column;justify-content:center;align-items:flex-start;gap:10px;padding:12px 4px;">
                    <span class="badge">Detalhes</span>
                    <div style="font-size:14px;color:var(--text2);line-height:1.5;">Escolha um serviço para ver o que ele faz.</div>
                    <div style="font-size:12px;color:var(--muted);line-height:1.45;">Botão direito no serviço mostra iniciar, parar, reiniciar e propriedades.</div>
                  </div>
                `
                : `
                  <div class="pane-body" style="display:flex;flex-direction:column;gap:13px;">
                    <div>
                      <h2 class="card-title" style="font-size:16px;line-height:1.28;word-break:break-word;">${esc(sel.display)}</h2>
                      <div style="font-size:12px;color:var(--muted);font-family:Consolas,monospace;margin-top:3px;">${esc(sel.name)}</div>
                      <div style="display:flex;gap:6px;flex-wrap:wrap;margin-top:9px;">
                        <span class="badge ${sel.running ? 'ok' : ''}"><span class="dot"></span>${sel.running ? 'Rodando' : 'Parado'}</span>
                        <span class="badge ${sel.start.startsWith('Auto') ? 'cyan' : ''}">${esc(sel.start)}</span>
                        ${sel.running ? `<span class="badge violet">PID ${sel.pid}</span>` : ''}
                      </div>
                    </div>

                    ${
                      sel.protectedNote
                        ? `
                          <div class="warn-banner" style="margin-top:0;align-items:flex-start;">
                            <span>⚠</span>
                            <span>${esc(sel.protectedNote)}</span>
                          </div>
                        `
                        : ''
                    }

                    <div>
                      <div style="font-size:11.5px;font-weight:600;color:var(--muted);text-transform:uppercase;letter-spacing:0.04em;margin-bottom:5px;">O que este serviço faz</div>
                      <div style="font-size:13px;color:${sel.desc ? 'var(--text2)' : 'var(--muted)'};line-height:1.52;background:var(--bg);border:1px solid var(--line);border-radius:9px;padding:10px 12px;">
                        ${esc(sel.desc || 'O serviço não traz descrição.')}
                      </div>
                    </div>

                    <div>
                      <div style="font-size:11.5px;font-weight:600;color:var(--muted);text-transform:uppercase;letter-spacing:0.04em;margin-bottom:5px;">Executável</div>
                      <div class="code-line" style="font-size:11.5px;">${esc(sel.bin)}</div>
                    </div>

                    ${
                      !st.svcElevated
                        ? `
                          <div class="warn-banner" style="margin-top:0;align-items:flex-start;">
                            <span>⚠</span>
                            <span>Precisa do Prisma como administrador para iniciar, parar, reiniciar ou abrir propriedades.</span>
                          </div>
                        `
                        : ''
                    }
                  </div>

                  <div style="padding-top:12px;margin-top:12px;border-top:1px solid var(--line);display:flex;flex-direction:column;gap:8px;flex:none;">
                    <div style="display:grid;grid-template-columns:1fr 1fr;gap:8px;">
                      ${
                        sel.running
                          ? `<button class="btn danger" id="svc-btn-stop">Parar</button>`
                          : `<button class="btn primary" id="svc-btn-start">Iniciar</button>`
                      }
                      <button class="btn" id="svc-btn-restart" ${sel.running ? '' : 'disabled'}>Reiniciar</button>
                    </div>
                    <button class="btn sm" id="svc-btn-props" style="width:100%;">Abrir propriedades no Windows</button>
                    <div style="font-size:11.5px;color:var(--muted);line-height:1.4;">Botão direito no serviço mostra iniciar, parar, reiniciar e propriedades.</div>
                  </div>
                `
            }
          </div>
        </div>
        ${confirmModal}
      `;
    },
    bind(el, ctx) {
      const doStart = (s) => {
        if (!st.svcElevated) {
          ctx.toast('Precisa do Prisma como administrador');
          return;
        }
        s.running = true;
        s.pid = 4800 + Math.floor(Math.random() * 4000);
        ctx.toast(`Serviço ${s.display} iniciado`);
        ctx.rerender();
      };
      const openProps = (s) => {
        if (!st.svcElevated) {
          ctx.toast('Precisa do Prisma como administrador');
          return;
        }
        ctx.toast(`Abrindo as propriedades de ${s.display} no Windows`);
      };

      el.querySelector('#svc-native')?.addEventListener('click', () => {
        ctx.toast('Abre services.msc no Windows');
      });
      el.querySelector('#svc-search')?.addEventListener('input', (e) => {
        st.svcQuery = e.target.value;
        st.svcMenuFor = null;
        ctx.rerenderKeepFocus('#svc-search');
      });
      el.querySelector('#svc-q-clear')?.addEventListener('click', () => {
        st.svcQuery = '';
        ctx.rerenderKeepFocus('#svc-search');
      });
      el.querySelectorAll('[data-svc-filter]').forEach((b) => {
        b.addEventListener('click', () => {
          st.svcFilter = +b.dataset.svcFilter;
          st.svcMenuFor = null;
          ctx.rerender();
        });
      });
      el.querySelectorAll('[data-svc-pick]').forEach((row) => {
        row.addEventListener('click', () => {
          st.svcSel = row.dataset.svcPick;
          st.svcMenuFor = null;
          ctx.rerender();
        });
        row.addEventListener('contextmenu', (e) => {
          e.preventDefault();
          st.svcSel = row.dataset.svcPick;
          st.svcMenuFor = row.dataset.svcPick;
          ctx.rerender();
        });
      });
      el.querySelectorAll('[data-svc-menu]').forEach((btn) => {
        btn.addEventListener('click', (e) => {
          e.stopPropagation();
          const name = btn.dataset.svcMenu;
          st.svcSel = name;
          st.svcMenuFor = st.svcMenuFor === name ? null : name;
          ctx.rerender();
        });
      });
      el.querySelectorAll('[data-svc-act]').forEach((btn) => {
        btn.addEventListener('click', (e) => {
          e.stopPropagation();
          const act = btn.dataset.svcAct;
          const s = st.services.find((x) => x.name === st.svcMenuFor);
          st.svcMenuFor = null;
          if (!s) return;
          if (act === 'start') doStart(s);
          else if (act === 'stop') {
            st.svcConfirm = { kind: 'stop', name: s.name, display: s.display };
            ctx.rerender();
          } else if (act === 'restart') {
            st.svcConfirm = { kind: 'restart', name: s.name, display: s.display };
            ctx.rerender();
          } else if (act === 'props') {
            openProps(s);
            ctx.rerender();
          }
        });
      });

      const cur = st.services.find((x) => x.name === st.svcSel);
      el.querySelector('#svc-btn-start')?.addEventListener('click', () => cur && doStart(cur));
      el.querySelector('#svc-btn-stop')?.addEventListener('click', () => {
        if (!cur) return;
        st.svcConfirm = { kind: 'stop', name: cur.name, display: cur.display };
        ctx.rerender();
      });
      el.querySelector('#svc-btn-restart')?.addEventListener('click', () => {
        if (!cur) return;
        st.svcConfirm = { kind: 'restart', name: cur.name, display: cur.display };
        ctx.rerender();
      });
      el.querySelector('#svc-btn-props')?.addEventListener('click', () => cur && openProps(cur));

      const closeCf = () => {
        st.svcConfirm = null;
        ctx.rerender();
      };
      el.querySelector('#svc-cf-x')?.addEventListener('click', closeCf);
      el.querySelector('#svc-cf-cancel')?.addEventListener('click', closeCf);
      el.querySelector('#svc-cf-backdrop')?.addEventListener('click', (e) => {
        if (e.target.id === 'svc-cf-backdrop') closeCf();
      });
      el.querySelector('#svc-cf-ok')?.addEventListener('click', () => {
        const cf = st.svcConfirm;
        st.svcConfirm = null;
        if (!cf) return;
        if (!st.svcElevated) {
          ctx.toast('Precisa do Prisma como administrador');
          ctx.rerender();
          return;
        }
        const target = st.services.find((x) => x.name === cf.name);
        if (target) {
          if (cf.kind === 'stop') {
            target.running = false;
            target.pid = 0;
            ctx.toast(`Serviço ${target.display} parado`);
          } else {
            target.running = true;
            target.pid = 4800 + Math.floor(Math.random() * 4000);
            ctx.toast(`Serviço ${target.display} reiniciado`);
          }
        }
        ctx.rerender();
      });
    },
  };

  // ==================== 7. DESINSTALAR ====================
  function filteredPrograms() {
    const q = fold(st.unQuery).trim();
    const list = st.unPrograms.filter((p) => {
      if (st.unFilterSel && !p.on) return false;
      if (!q) return true;
      return fold(`${p.name} ${p.publisher}`).includes(q);
    });
    return list.slice().sort((a, b) => {
      if (st.unSort === 1) return b.sizeMb - a.sizeMb || a.name.toLowerCase().localeCompare(b.name.toLowerCase());
      if (st.unSort === 2) return b.date.localeCompare(a.date) || a.name.toLowerCase().localeCompare(b.name.toLowerCase());
      return a.name.toLowerCase().localeCompare(b.name.toLowerCase());
    });
  }

  function buildJobLines() {
    const lines = [];
    if (st.unJobRestoreStatus === true) lines.push({ text: 'Ponto de restauração criado', color: 0, strong: false });
    else if (st.unJobRestoreStatus === false) lines.push({ text: 'O Windows recusou o ponto de restauração', color: 2, strong: false });
    else if (st.unRestore) lines.push({ text: 'Criando ponto de restauração…', color: 1, strong: true });

    for (const name of st.unJobQueue) {
      const done = st.unJobDone.find((d) => d[0] === name);
      if (done) {
        if (done[1]) lines.push({ text: `Desinstalado: ${name}`, color: 0, strong: false });
        else lines.push({ text: `Não foi removido: ${name}`, color: 2, strong: false });
      } else if (name === st.unJobCurrent) {
        lines.push({ text: `Desinstalando ${name}…`, color: 1, strong: true });
      } else {
        lines.push({ text: `Na fila: ${name}`, color: 3, strong: false });
      }
    }
    if (st.unJobStage === 'scanning') {
      lines.push({ text: 'Procurando restos…', color: 1, strong: true });
    }
    return lines;
  }

  const screenUninstall = {
    id: 'uninstall',
    navPage: 'Uninstall',
    label: '7. Desinstalar',
    rustFile: 'src/pages/uninstall.rs + src/sys/uninstall.rs',
    states: [
      {
        id: 'list',
        label: 'Lista (2 marcados)',
        apply: () => {
          resetUninstall();
          st.unMode = 'list';
          st.unElevated = true;
        },
      },
      {
        id: 'no-admin',
        label: 'Sem administrador',
        apply: () => {
          resetUninstall();
          st.unMode = 'list';
          st.unElevated = false;
        },
      },
      {
        id: 'running',
        label: 'Desinstalando + varredura',
        apply: () => {
          resetUninstall();
          st.unMode = 'running';
          st.unElevated = true;
          st.unJobStage = 'removing';
          st.unJobRestoreStatus = true;
          st.unJobQueue = ['GIMP 2.10.38', 'Adobe Creative Cloud', 'Epic Games Launcher'];
          st.unJobDone = [['GIMP 2.10.38', true]];
          st.unJobCurrent = 'Adobe Creative Cloud';
        },
      },
      {
        id: 'review',
        label: 'Revisão de sobras (saves protegidos)',
        apply: () => {
          resetUninstall();
          st.unMode = 'review';
          st.unElevated = true;
        },
      },
      {
        id: 'review-clean',
        label: 'Nada sobrou / aviso parcial',
        apply: () => {
          resetUninstall();
          st.unMode = 'review';
          st.unElevated = true;
          st.unLeftovers = [];
          st.unStuck = ['Adobe Creative Cloud'];
        },
      },
    ],
    audit: [
      'Modo 1 (<code>draw_list</code>): lista de programas Win32 (<code>HKLM</code>, <code>WOW6432Node</code> e <code>HKCU\\Uninstall</code>, ignorando <code>SystemComponent</code>), busca por nome/empresa, ordenação <code>Nome / Data / Tamanho</code>, checkboxes apenas para seleção múltipla em lote e botão <code>Padrões</code> (<code>Defaults::Uninstall</code>)',
      'Barra de ações inferior com interruptores pílula (<code>.switch</code>) para <code>Criar ponto de restauração</code> (<code>un_restore</code>) e <code>Sem janela quando der</code> (<code>un_silent</code> — MSI/Quiet/Inno), aviso <code>Precisa do Prisma como administrador</code> quando sem elevação e CTA azul único <code>Desinstalar N</code> com confirmação modal listando até 6 nomes + <code>e mais X</code>',
      'Modo 2 (<code>draw_running</code>): progresso em tempo real das 3 etapas reais (<code>Stage::Restore</code> → <code>Stage::Removing</code> → <code>Stage::Scanning</code>), log com cores semânticas (<code>Ponto de restauração criado</code>, <code>Desinstalado:</code>, <code>Não foi removido:</code>, <code>Na fila:</code>, <code>Procurando restos…</code>) e aviso <code>Se o programa abrir a própria janela, siga por ela.</code>',
      'Modo 3 (<code>draw_review</code> — <code>O que sobrou</code>): checkboxes para escolher sobras com badges por tipo (<code>Pasta</code> azul, <code>Arquivo</code> violeta, <code>Registro</code> âmbar), filtros por categoria e aviso claro de proteção de pastas de saves (<code>Documentos</code>, <code>My Games</code>, <code>Saved Games</code>, <code>AppData\\LocalLow</code> nunca vêm marcados automaticamente)',
      'Limpeza segura: nota <code>Pastas vão para a Lixeira. O registro ganha um backup antes.</code> (<code>to_recycle</code> + export <code>.reg</code>), botões <code>Manter tudo</code> / <code>Fechar</code> e <code>Limpar N selecionados</code> com confirmação <code>ui.ask("left-go")</code> e aviso de resultado',
    ],
    render() {
      // ---------- MODO 2: DESINSTALANDO / PROCURANDO RESTOS ----------
      if (st.unMode === 'running') {
        const isScan = st.unJobStage === 'scanning';
        const lines = buildJobLines();
        const doneN = st.unJobDone.length;
        const totalN = Math.max(1, st.unJobQueue.length);
        const pct = isScan ? 86 : Math.round(((doneN + (st.unJobCurrent ? 0.45 : 0)) / totalN) * 75) + (st.unJobRestoreStatus !== null ? 10 : 0);

        const steps = [
          { lbl: '1. Ponto de restauração', done: st.unJobRestoreStatus !== null || !st.unRestore, active: st.unJobRestoreStatus === null && st.unRestore },
          { lbl: `2. Desinstalando (${doneN}/${totalN})`, done: isScan, active: !isScan && (st.unJobRestoreStatus !== null || !st.unRestore) },
          { lbl: '3. Procurando restos', done: false, active: isScan },
        ];

        return `
          <div class="page-head">
            <div>
              <div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap;">
                <h1 class="page-title">${isScan ? 'Procurando restos' : 'Desinstalando'}</h1>
                <span class="badge cyan"><span class="dot"></span>${isScan ? 'Varredura profunda' : 'Em andamento'}</span>
              </div>
              <p class="page-sub">Se o programa abrir a própria janela, siga por ela.</p>
            </div>
            <div class="head-actions">
              <div class="tabs">
                <button class="tab-btn ${!isScan ? 'active' : ''}" data-un-stage="removing" style="padding:5px 10px;font-size:12px;">Etapa: Removendo</button>
                <button class="tab-btn ${isScan ? 'active' : ''}" data-un-stage="scanning" style="padding:5px 10px;font-size:12px;">Etapa: Procurando restos</button>
              </div>
              <button class="btn primary" id="un-go-review">Ir para revisão →</button>
            </div>
          </div>

          <div class="card active-cyan" style="flex:none;padding:14px 18px;display:flex;flex-direction:column;gap:10px;">
            <div style="display:grid;grid-template-columns:repeat(3, 1fr);gap:10px;">
              ${steps
                .map(
                  (s) => `
                    <div style="padding:9px 12px;border-radius:9px;background:var(--bg);border:1px solid ${s.active ? 'var(--accent-bd)' : s.done ? 'var(--ok-bd)' : 'var(--line)'};display:flex;align-items:center;justify-content:space-between;gap:8px;">
                      <span style="font-size:12.5px;font-weight:${s.active || s.done ? '600' : '500'};color:${s.active ? 'var(--text)' : s.done ? 'var(--ok)' : 'var(--muted)'};">${esc(s.lbl)}</span>
                      <span class="badge ${s.done ? 'ok' : s.active ? 'cyan' : ''}" style="height:19px;font-size:10.5px;">${s.done ? 'OK' : s.active ? 'Agora' : 'Aguarda'}</span>
                    </div>
                  `
                )
                .join('')}
            </div>
            <div class="bar-track" style="height:7px;">
              <div class="bar-fill" style="width:${Math.min(100, Math.max(8, pct))}%;"></div>
            </div>
          </div>

          <div class="card pane-scroll" style="flex:1;padding:16px 18px;">
            <div class="card-head" style="margin-bottom:10px;flex:none;">
              <h2 class="card-title">Registro passo a passo</h2>
              <span class="card-sub">Espera também processos filhos do desinstalador</span>
            </div>
            <div class="pane-body" style="background:var(--bg);border:1px solid var(--line);border-radius:10px;padding:12px 14px;display:flex;flex-direction:column;gap:8px;">
              ${lines
                .map((ln) => {
                  const col = ln.color === 1 ? 'var(--accent)' : ln.color === 2 ? 'var(--warn)' : ln.color === 3 ? 'var(--muted)' : 'var(--text2)';
                  const dot = ln.color === 1 ? 'var(--accent)' : ln.color === 2 ? 'var(--warn)' : ln.color === 3 ? 'var(--border2)' : 'var(--ok)';
                  return `
                    <div style="display:flex;align-items:center;gap:10px;font-size:13.5px;font-weight:${ln.strong ? '600' : '400'};color:${col};padding:3px 2px;">
                      <span style="width:7px;height:7px;border-radius:50%;background:${dot};flex:none;"></span>
                      <span>${esc(ln.text)}</span>
                    </div>
                  `;
                })
                .join('')}
            </div>
          </div>
        `;
      }

      // ---------- MODO 3: REVISÃO DE SOBRAS ----------
      if (st.unMode === 'review') {
        const left = st.unLeftovers;
        const checked = left.filter((l) => l.on);
        const selMb = checked.reduce((a, l) => a + (l.sizeMb || 0), 0);
        const foldersN = left.filter((l) => l.kind === 'Folder').length;
        const filesN = left.filter((l) => l.kind === 'File').length;
        const regN = left.filter((l) => l.kind === 'Registry').length;
        const savesProtectedN = left.filter((l) => l.match === 'save').length;

        const sub = st.unStuck.length
          ? `Não foi removido: ${st.unStuck.join(', ')}`
          : left.length === 0
          ? 'Nada sobrou.'
          : `${left.length} restos encontrados. Só vêm marcados os que têm o nome exato; confira os outros.`;

        const visible = left.filter((l) => st.unLeftFilter === 'all' || l.kind === st.unLeftFilter);

        const cleanModal = st.unConfirmClean
          ? `
            <div class="modal-backdrop" id="un-cl-backdrop" style="align-items:center;padding-top:0;">
              <div class="palette-modal" style="width:460px;padding:18px 20px;">
                <div style="display:flex;align-items:center;justify-content:space-between;gap:12px;margin-bottom:8px;">
                  <h3 style="margin:0;font-size:16px;font-weight:600;">Limpar os restos selecionados?</h3>
                  <button class="btn sm" id="un-cl-x">✕</button>
                </div>
                <p style="margin:0 0 16px;font-size:13.5px;color:var(--text2);line-height:1.48;">
                  Pastas e arquivos (${checked.filter((x) => x.kind !== 'Registry').length}) vão para a <strong>Lixeira</strong>. As chaves do registro (${checked.filter((x) => x.kind === 'Registry').length}) são apagadas depois de um backup <code>.reg</code>.
                </p>
                <div style="display:flex;justify-content:flex-end;gap:8px;">
                  <button class="btn sm" id="un-cl-cancel">Cancelar</button>
                  <button class="btn sm primary" id="un-cl-ok">Limpar ${checked.length} selecionados</button>
                </div>
              </div>
            </div>
          `
          : '';

        return `
          <div class="page-head">
            <div>
              <div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap;">
                <h1 class="page-title">O que sobrou</h1>
                ${left.length > 0 ? `<span class="badge warn">${checked.length} marcados · ${esc(fmtSizeMb(selMb) || 'Registro')}</span>` : '<span class="badge ok">Limpo</span>'}
              </div>
              <p class="page-sub" style="color:${st.unStuck.length ? 'var(--warn)' : 'var(--muted)'};">${esc(sub)}</p>
            </div>
            <div class="head-actions">
              <button class="btn" id="un-back-list">← Voltar para programas</button>
            </div>
          </div>

          ${
            savesProtectedN > 0
              ? `
                <div class="card active-ok" style="flex:none;padding:11px 15px;display:flex;align-items:center;justify-content:space-between;gap:12px;">
                  <div style="display:flex;align-items:center;gap:10px;min-width:0;">
                    <span class="badge ok">Proteção de saves</span>
                    <span style="font-size:12.5px;color:var(--text2);"><strong>${savesProtectedN} ${savesProtectedN === 1 ? 'pasta' : 'pastas'}</strong> em <code>Documentos</code>, <code>My Games</code>, <code>Saved Games</code> ou <code>AppData\\LocalLow</code> vieram <strong>desmarcadas</strong> para não apagar saves de jogos.</span>
                  </div>
                </div>
              `
              : ''
          }

          <div class="card pane-scroll" style="flex:1;padding:14px 16px;">
            ${
              left.length === 0
                ? `
                  <div style="flex:1;display:flex;flex-direction:column;align-items:center;justify-content:center;gap:10px;padding:24px;text-align:center;">
                    <span class="badge ${st.unStuck.length ? 'warn' : 'ok'}" style="height:26px;padding:0 12px;font-size:12.5px;">${st.unStuck.length ? 'Desinstalação incompleta' : 'Sem sobras detectadas'}</span>
                    <div style="font-size:15px;font-weight:600;color:var(--text);">${st.unStuck.length ? 'Nenhum resto dos programas removidos foi encontrado.' : 'Nada sobrou no disco nem no registro.'}</div>
                    <div style="font-size:12.5px;color:var(--muted);max-width:460px;">
                      ${
                        st.unStuck.length
                          ? `O desinstalador de ${esc(st.unStuck.join(', '))} foi cancelado ou falhou, então o Prisma não tocou em nenhuma pasta dele.`
                          : 'Você pode fechar esta etapa para voltar à lista atualizada de programas.'
                      }
                    </div>
                  </div>
                `
                : `
                  <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;margin-bottom:10px;flex:none;">
                    <div style="display:flex;gap:6px;flex-wrap:wrap;">
                      ${[
                        ['all', `Todos (${left.length})`],
                        ['Folder', `Pastas (${foldersN})`],
                        ['File', `Arquivos (${filesN})`],
                        ['Registry', `Registro (${regN})`],
                      ]
                        .map(
                          ([k, lbl]) =>
                            `<button class="state-chip ${st.unLeftFilter === k ? 'active' : ''}" data-left-filter="${k}">${lbl}</button>`
                        )
                        .join('')}
                    </div>
                    <span style="font-size:12px;color:var(--muted);">Marque apenas o que deseja remover</span>
                  </div>

                  <div class="pane-body">
                    ${visible
                      .map((it) => {
                        const kindMeta =
                          it.kind === 'Folder'
                            ? { lbl: 'Pasta', cls: 'cyan' }
                            : it.kind === 'File'
                            ? { lbl: 'Arquivo', cls: 'violet' }
                            : { lbl: 'Registro', cls: 'warn' };
                        const sizeStr = fmtSizeMb(it.sizeMb);
                        const metaLine = sizeStr ? `${sizeStr} · ${it.program}` : it.program;
                        return `
                          <div class="list-item" data-left-chk="${esc(it.id)}" style="padding:9px 11px;gap:11px;background:${it.on ? 'var(--card2)' : 'transparent'};border-color:${it.on ? 'var(--warn-bd)' : 'transparent'};">
                            <span class="chk ${it.on ? 'on' : ''}">${it.on ? '✓' : ''}</span>
                            <div style="flex:1;min-width:0;">
                              <div style="font-size:12.5px;font-family:Consolas,monospace;color:var(--text);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;" title="${esc(it.label)}">${esc(it.label)}</div>
                              <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;margin-top:3px;">
                                <span style="font-size:12px;color:var(--muted);">${esc(metaLine)}</span>
                                ${
                                  it.match === 'save'
                                    ? '<span class="badge ok" style="height:18px;padding:0 7px;font-size:10.5px;">Saves · conferência manual</span>'
                                    : it.match === 'partial'
                                    ? '<span class="badge" style="height:18px;padding:0 7px;font-size:10.5px;">Nome parecido · confira</span>'
                                    : ''
                                }
                              </div>
                            </div>
                            <span class="badge ${kindMeta.cls}" style="flex:none;">${kindMeta.lbl}</span>
                          </div>
                        `;
                      })
                      .join('')}
                  </div>
                `
            }
          </div>

          <div class="card ${checked.length > 0 ? 'active-cyan' : ''}" style="flex:none;padding:13px 18px;display:flex;align-items:center;justify-content:space-between;gap:14px;flex-wrap:wrap;">
            <div style="font-size:13px;color:var(--text2);">Pastas vão para a Lixeira. O registro ganha um backup antes.</div>
            <div style="display:flex;align-items:center;gap:10px;flex:none;">
              <button class="btn" id="un-left-keep">${left.length === 0 ? 'Fechar' : 'Manter tudo'}</button>
              <button class="btn primary" id="un-left-go" ${checked.length === 0 ? 'disabled' : ''}>Limpar ${checked.length} selecionados</button>
            </div>
          </div>
          ${cleanModal}
        `;
      }

      // ---------- MODO 1: LISTA DE PROGRAMAS ----------
      const total = st.unPrograms.length;
      const chosen = st.unPrograms.filter((p) => p.on);
      const chosenN = chosen.length;
      const chosenMb = chosen.reduce((a, p) => a + (p.sizeMb || 0), 0);
      const rows = filteredPrograms();
      const canGo = chosenN > 0 && st.unElevated;
      const goLabel = chosenN === 1 ? 'Desinstalar 1' : `Desinstalar ${chosenN}`;

      const confirmGoModal = st.unConfirmGo
        ? (() => {
            const names = chosen.map((p) => p.name);
            let body = names.slice(0, 6).join(', ');
            if (names.length > 6) body += ` e mais ${names.length - 6}`;
            return `
              <div class="modal-backdrop" id="un-go-backdrop" style="align-items:center;padding-top:0;">
                <div class="palette-modal" style="width:470px;padding:18px 20px;">
                  <div style="display:flex;align-items:center;justify-content:space-between;gap:12px;margin-bottom:8px;">
                    <h3 style="margin:0;font-size:16px;font-weight:600;">Desinstalar estes programas?</h3>
                    <button class="btn sm" id="un-go-x">✕</button>
                  </div>
                  <p style="margin:0 0 12px;font-size:13.5px;color:var(--text2);line-height:1.48;">${esc(body)}</p>
                  <div style="display:flex;gap:6px;flex-wrap:wrap;margin-bottom:16px;">
                    <span class="badge ${st.unRestore ? 'ok' : ''}">${st.unRestore ? 'Com ponto de restauração' : 'Sem ponto de restauração'}</span>
                    <span class="badge ${st.unSilent ? 'cyan' : ''}">${st.unSilent ? 'Modo silencioso quando der' : 'Com janela do instalador'}</span>
                  </div>
                  <div style="display:flex;justify-content:flex-end;gap:8px;">
                    <button class="btn sm" id="un-go-cancel">Cancelar</button>
                    <button class="btn sm primary" id="un-go-ok">Iniciar desinstalação</button>
                  </div>
                </div>
              </div>
            `;
          })()
        : '';

      const noticeModal = st.unNotice
        ? `
          <div class="modal-backdrop" id="un-nt-backdrop" style="align-items:center;padding-top:0;">
            <div class="palette-modal" style="width:440px;padding:18px 20px;">
              <div style="display:flex;align-items:center;justify-content:space-between;gap:12px;margin-bottom:8px;">
                <h3 style="margin:0;font-size:16px;font-weight:600;">${esc(st.unNotice.title)}</h3>
                <button class="btn sm" id="un-nt-x">✕</button>
              </div>
              <p style="margin:0 0 16px;font-size:13.5px;color:var(--text2);line-height:1.48;">${esc(st.unNotice.body)}</p>
              <div style="display:flex;justify-content:flex-end;">
                <button class="btn sm primary" id="un-nt-ok">OK</button>
              </div>
            </div>
          </div>
        `
        : '';

      return `
        <div class="page-head">
          <div>
            <div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap;">
              <h1 class="page-title">Desinstalar</h1>
              ${chosenN > 0 ? `<span class="badge cyan">${chosenN} ${chosenN === 1 ? 'selecionado' : 'selecionados'} · ${esc(fmtSizeMb(chosenMb))}</span>` : ''}
              ${!st.unElevated ? '<span class="badge warn">Sem administrador</span>' : ''}
            </div>
            <p class="page-sub">${total} programas instalados (Win32). Após remover, o Prisma procura sobras no disco e no registro.</p>
          </div>
          <div class="head-actions">
            <button class="btn" id="un-defaults" title="Volta as opções de ponto de restauração e de desinstalar sem janela ao padrão.">Padrões</button>
          </div>
        </div>

        <div class="card pane-scroll" style="flex:1;padding:14px 16px;">
          <div style="display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap;margin-bottom:10px;flex:none;">
            <div style="display:flex;align-items:center;gap:8px;flex:1;min-width:260px;flex-wrap:wrap;">
              <div class="search-box" style="flex:1;min-width:210px;max-width:340px;height:34px;">
                <span style="color:var(--muted);">⌕</span>
                <input id="un-search" type="text" value="${esc(st.unQuery)}" placeholder="Buscar por nome ou empresa">
                ${st.unQuery ? '<button class="btn sm" id="un-q-clear" style="height:22px;padding:0 6px;border:0;background:transparent;color:var(--muted);">✕</button>' : ''}
              </div>
              <button class="state-chip ${!st.unFilterSel ? 'active' : ''}" data-un-fsel="0">Todos (${total})</button>
              <button class="state-chip ${st.unFilterSel ? 'active' : ''}" data-un-fsel="1">Selecionados (${chosenN})</button>
              ${chosenN > 0 ? '<button class="btn sm" id="un-clear-sel" style="height:26px;padding:0 9px;font-size:11.5px;">Limpar seleção</button>' : ''}
            </div>
            <div style="display:flex;align-items:center;gap:8px;flex:none;">
              <span style="font-size:12px;color:var(--muted);">Ordenar por</span>
              <div class="tabs">
                ${[
                  [0, 'Nome'],
                  [2, 'Data'],
                  [1, 'Tamanho'],
                ]
                  .map(
                    ([code, lbl]) =>
                      `<button class="tab-btn ${st.unSort === code ? 'active' : ''}" data-un-sort="${code}" style="padding:5px 11px;font-size:12px;">${lbl}</button>`
                  )
                  .join('')}
              </div>
            </div>
          </div>

          <div style="display:grid;grid-template-columns:28px 30px 1fr 104px 86px 86px;gap:10px;align-items:center;padding:6px 11px 8px;border-bottom:1px solid var(--line);font-size:11.5px;font-weight:600;color:var(--muted);flex:none;">
            <span></span>
            <span></span>
            <span>Programa / Empresa</span>
            <span style="text-align:right;">Versão</span>
            <span style="text-align:right;">Data</span>
            <span style="text-align:right;">Tamanho</span>
          </div>

          <div class="pane-body" style="padding-top:6px;">
            ${
              rows.length === 0
                ? `<div style="padding:28px 14px;text-align:center;color:var(--muted);font-size:13.5px;">Nenhum programa encontrado.</div>`
                : rows
                    .map((p) => {
                      const sizeStr = fmtSizeMb(p.sizeMb);
                      return `
                        <div class="list-item ${p.on ? 'active' : ''}" data-un-chk="${esc(p.id)}" style="display:grid;grid-template-columns:28px 30px 1fr 104px 86px 86px;gap:10px;align-items:center;padding:8px 11px;">
                          <span class="chk ${p.on ? 'on' : ''}">${p.on ? '✓' : ''}</span>
                          <span class="app-ico sm">${esc(p.ico)}</span>
                          <div style="min-width:0;">
                            <div style="display:flex;align-items:center;gap:6px;min-width:0;">
                              <span style="font-size:13.5px;font-weight:${p.on ? '600' : '500'};color:var(--text);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(p.name)}</span>
                              ${p.silentTag ? `<span class="badge" style="height:18px;padding:0 6px;font-size:10px;">${esc(p.silentTag)}</span>` : ''}
                            </div>
                            <div style="font-size:11.5px;color:var(--muted);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(p.publisher)}</div>
                          </div>
                          <span style="text-align:right;font-size:12px;color:var(--muted);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(p.version.slice(0, 12))}</span>
                          <span style="text-align:right;font-size:12px;color:var(--muted);white-space:nowrap;">${esc(fmtDate(p.date))}</span>
                          <span style="text-align:right;font-size:13px;font-weight:500;color:var(--text);white-space:nowrap;">${esc(sizeStr || '—')}</span>
                        </div>
                      `;
                    })
                    .join('')
            }
          </div>
        </div>

        <div class="card ${canGo ? 'active-cyan' : ''}" style="flex:none;padding:13px 18px;display:flex;align-items:center;justify-content:space-between;gap:14px;flex-wrap:wrap;">
          <div style="display:flex;align-items:center;gap:20px;flex-wrap:wrap;">
            <div class="switch-wrap" id="un-sw-restore" style="font-size:13px;">
              <div class="switch ${st.unRestore ? 'on' : ''}"></div>
              <span>Criar ponto de restauração</span>
            </div>
            <div class="switch-wrap" id="un-sw-silent" style="font-size:13px;">
              <div class="switch ${st.unSilent ? 'on' : ''}"></div>
              <span>Sem janela quando der</span>
            </div>
          </div>

          <div style="display:flex;align-items:center;gap:12px;flex:none;flex-wrap:wrap;">
            ${!st.unElevated ? '<span style="font-size:12.5px;color:var(--warn);font-weight:500;">⚠ Precisa do Prisma como administrador</span>' : ''}
            <button class="btn primary" id="un-go-btn" ${canGo ? '' : 'disabled'}>${esc(goLabel)}</button>
          </div>
        </div>
        ${confirmGoModal}
        ${noticeModal}
      `;
    },
    bind(el, ctx) {
      // Modo running
      el.querySelectorAll('[data-un-stage]').forEach((b) => {
        b.addEventListener('click', () => {
          st.unJobStage = b.dataset.unStage;
          if (st.unJobStage === 'scanning') {
            st.unJobDone = st.unJobQueue.map((n) => [n, true]);
            st.unJobCurrent = '';
          } else {
            st.unJobDone = [[st.unJobQueue[0], true]];
            st.unJobCurrent = st.unJobQueue[1] || '';
          }
          ctx.rerender();
        });
      });
      el.querySelector('#un-go-review')?.addEventListener('click', () => {
        st.unMode = 'review';
        ctx.rerender();
      });

      // Modo review
      el.querySelector('#un-back-list')?.addEventListener('click', () => {
        st.unMode = 'list';
        ctx.rerender();
      });
      el.querySelectorAll('[data-left-filter]').forEach((b) => {
        b.addEventListener('click', () => {
          st.unLeftFilter = b.dataset.leftFilter;
          ctx.rerender();
        });
      });
      el.querySelectorAll('[data-left-chk]').forEach((row) => {
        row.addEventListener('click', () => {
          const it = st.unLeftovers.find((x) => x.id === row.dataset.leftChk);
          if (it) {
            it.on = !it.on;
            ctx.rerender();
          }
        });
      });
      el.querySelector('#un-left-keep')?.addEventListener('click', () => {
        st.unMode = 'list';
        ctx.toast(st.unLeftovers.length ? 'Restos mantidos no computador' : 'Revisão encerrada');
        ctx.rerender();
      });
      el.querySelector('#un-left-go')?.addEventListener('click', () => {
        st.unConfirmClean = true;
        ctx.rerender();
      });

      const closeClean = () => {
        st.unConfirmClean = false;
        ctx.rerender();
      };
      el.querySelector('#un-cl-x')?.addEventListener('click', closeClean);
      el.querySelector('#un-cl-cancel')?.addEventListener('click', closeClean);
      el.querySelector('#un-cl-backdrop')?.addEventListener('click', (e) => {
        if (e.target.id === 'un-cl-backdrop') closeClean();
      });
      el.querySelector('#un-cl-ok')?.addEventListener('click', () => {
        const count = st.unLeftovers.filter((l) => l.on).length;
        st.unLeftovers = st.unLeftovers.filter((l) => !l.on);
        st.unConfirmClean = false;
        st.unMode = 'list';
        st.unNotice = {
          title: 'Restos excluídos',
          body: `${count} ${count === 1 ? 'item foi excluído' : 'itens foram excluídos'} com sucesso. Pastas foram para a Lixeira e o registro ganhou backup .reg.`,
        };
        ctx.rerender();
      });

      // Modo list
      el.querySelector('#un-defaults')?.addEventListener('click', () => {
        st.unRestore = true;
        st.unSilent = true;
        ctx.toast('Opções de desinstalação restauradas ao padrão');
        ctx.rerender();
      });
      el.querySelector('#un-search')?.addEventListener('input', (e) => {
        st.unQuery = e.target.value;
        ctx.rerenderKeepFocus('#un-search');
      });
      el.querySelector('#un-q-clear')?.addEventListener('click', () => {
        st.unQuery = '';
        ctx.rerenderKeepFocus('#un-search');
      });
      el.querySelectorAll('[data-un-fsel]').forEach((b) => {
        b.addEventListener('click', () => {
          st.unFilterSel = b.dataset.unFsel === '1';
          ctx.rerender();
        });
      });
      el.querySelector('#un-clear-sel')?.addEventListener('click', () => {
        st.unPrograms.forEach((p) => { p.on = false; });
        st.unFilterSel = false;
        ctx.rerender();
      });
      el.querySelectorAll('[data-un-sort]').forEach((b) => {
        b.addEventListener('click', () => {
          st.unSort = +b.dataset.unSort;
          ctx.rerender();
        });
      });
      el.querySelectorAll('[data-un-chk]').forEach((row) => {
        row.addEventListener('click', () => {
          const p = st.unPrograms.find((x) => x.id === row.dataset.unChk);
          if (p) {
            p.on = !p.on;
            ctx.rerender();
          }
        });
      });
      el.querySelector('#un-sw-restore')?.addEventListener('click', () => {
        st.unRestore = !st.unRestore;
        ctx.rerender();
      });
      el.querySelector('#un-sw-silent')?.addEventListener('click', () => {
        st.unSilent = !st.unSilent;
        ctx.rerender();
      });
      el.querySelector('#un-go-btn')?.addEventListener('click', () => {
        st.unConfirmGo = true;
        ctx.rerender();
      });

      const closeGo = () => {
        st.unConfirmGo = false;
        ctx.rerender();
      };
      el.querySelector('#un-go-x')?.addEventListener('click', closeGo);
      el.querySelector('#un-go-cancel')?.addEventListener('click', closeGo);
      el.querySelector('#un-go-backdrop')?.addEventListener('click', (e) => {
        if (e.target.id === 'un-go-backdrop') closeGo();
      });
      el.querySelector('#un-go-ok')?.addEventListener('click', () => {
        const chosen = st.unPrograms.filter((p) => p.on).map((p) => p.name);
        st.unConfirmGo = false;
        st.unJobQueue = chosen.length ? chosen : ['GIMP 2.10.38'];
        st.unJobDone = [];
        st.unJobCurrent = st.unJobQueue[0];
        st.unJobStage = 'removing';
        st.unJobRestoreStatus = st.unRestore ? true : null;
        st.unPrograms = st.unPrograms.filter((p) => !p.on);
        st.unMode = 'running';
        ctx.rerender();
      });

      const closeNotice = () => {
        st.unNotice = null;
        ctx.rerender();
      };
      el.querySelector('#un-nt-x')?.addEventListener('click', closeNotice);
      el.querySelector('#un-nt-ok')?.addEventListener('click', closeNotice);
      el.querySelector('#un-nt-backdrop')?.addEventListener('click', (e) => {
        if (e.target.id === 'un-nt-backdrop') closeNotice();
      });
    },
  };

  return {
    screens: [screenStartup, screenServices, screenUninstall],
  };
})();

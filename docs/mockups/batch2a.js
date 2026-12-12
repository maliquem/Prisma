// Lote 2A — Mockups 100% fiéis às funções reais de:
// 1) Jogos (src/pages/games.rs + Engine Advisor & Optimizer)
// 2) Medidor (src/pages/meter.rs + Limitador 2.0 + Radar de Engasgos)
// 3) Fullscreenizer (src/pages/fullscreen.rs + Filtros de upscale + Ajustes ao vivo)
// 4) HDR (src/pages/hdr.rs + Calibração MHC2 + EDID + HDR do Prisma)

window.PRISMA_BATCH2A = (() => {
  const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (m) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[m]));
  const fmtPt = (n, d = 0) => Number(n).toFixed(d).replace('.', ',');

  function fmtNits(v) {
    if (!v || v <= 0) return '—';
    if (v >= 10) return fmtPt(v, 0);
    if (v >= 0.1) return fmtPt(v, 2);
    return fmtPt(v, 4);
  }

  // ==================== CONSTANTES REAIS DOS ARQUIVOS RUST ====================
  const PACE_LABELS = ['Async (VRR)', 'Front-Edge', 'Reflex', 'Latent Sync'];
  const LIMIT_MODES = ['Desligado', 'Automático', 'Manual', 'Dinâmico'];
  const DLSS_PRESETS = ['Do jogo', 'Recomendado', 'K', 'L', 'M'];
  const HDR_WIN_OPTS = ['Padrão', 'Ligar', 'Não ligar'];
  const METER_SHOW_OPTS = ['Nenhum', 'Compacto', 'Completo'];
  const CPU_SET_LABELS = ['Padrão do Windows', 'CCD 0 (3D V-Cache)', 'CCD 1 (frequência)'];
  const POWER_PLANS = [
    { id: '', name: 'Não mudar' },
    { id: 'prisma-jogo', name: 'Prisma Jogo' },
    { id: 'prisma-repouso', name: 'Prisma Repouso' },
    { id: 'equilibrado', name: 'Equilibrado (Windows)' },
  ];
  const AUDIO_OUTPUTS = ['Padrão do Windows', 'LG OLED42C3PSA (HDMI)', 'Fones Sennheiser HD 560S (USB DAC)', 'Alto-falantes Realtek'];
  const EQ_PROFILES = ['Nenhum', 'Palco Aberto (Jogos)', 'Graves Controlados', 'Voz & Diálogo'];
  const PAD_PROFILES = ['Nenhum', 'Souls · Esquiva no LB', 'FPS · Giroscópio', 'JRPG · Turbo A'];

  const UE_LAUNCH_OPTS = [
    ['', 'Padrão do jogo'],
    ['-dx11', 'DirectX 11 (-dx11)'],
    ['-dx12', 'DirectX 12 (-dx12)'],
  ];
  const UNITY_LAUNCH_OPTS = [
    ['', 'Padrão do jogo'],
    ['-force-d3d12', 'DirectX 12 (-force-d3d12)'],
    ['-force-d3d11', 'DirectX 11 (-force-d3d11)'],
    ['-force-vulkan', 'Vulkan (-force-vulkan)'],
    ['-force-d3d11-bitblt-model', 'DX11 BitBlt (-force-d3d11-bitblt-model)'],
  ];
  const UE_POOL_LABELS = ['Padrão do jogo', 'Auto (VRAM)', '2048 MB', '3072 MB', '4096 MB', '6144 MB', '8192 MB'];
  const UE_ADV_LABELS = ['Desligado', 'Streaming suave (2 ms)', 'GC espaçado (120 s)', 'Ambos (com aviso)'];
  const UNITY_GC_LABELS = ['Padrão do jogo', 'Suave (3 ms)', 'Agressivo (2 ms)', 'Folgado (5 ms)'];
  const UNITY_GFX_LABELS = ['Padrão do jogo', 'Gfx Jobs', 'Native Gfx Jobs'];
  const UNITY_WORKER_LABELS = ['Padrão do jogo', 'Auto (núcleos físicos)', '4', '6', '8', '12'];

  const AUTOHDR_MODES = [
    { id: 0, long: 'Padrão do Windows', short: 'Padrão' },
    { id: 2, long: 'Desligado', short: 'Desligado' },
    { id: 1, long: 'Auto HDR', short: 'Auto HDR' },
    { id: 3, long: 'Auto HDR 10 bits', short: 'Auto 10 bits' },
    { id: 4, long: 'RTX HDR', short: 'RTX HDR' },
    { id: 5, long: 'HDR do Prisma', short: 'Prisma' },
  ];

  function hdrModeOptions(native, current) {
    let list;
    if (native === 2 || native === 3) {
      list = [
        { id: 0, long: 'Deixar nativo' },
        { id: 5, long: 'Melhorar com o Prisma' },
      ];
    } else if (native === 1 || native === 4) {
      list = AUTOHDR_MODES.filter((m) => [1, 3, 4, 5].includes(m.id));
    } else {
      list = AUTOHDR_MODES.slice();
    }
    if (!list.some((m) => m.id === current)) {
      const found = AUTOHDR_MODES.find((m) => m.id === current);
      if (found) list.unshift(found);
    }
    return list;
  }

  const METER_ITEMS = [
    'FPS e médias', 'Frame time', 'Latência do PC', 'Limitador',
    'Upscaling', 'Geração de quadros', 'Reflex', 'HDR',
    'CPU por núcleo', 'GPU', 'VRAM e RAM', 'Disco e rede',
    'Modo de exibição', 'Tempo de jogo', 'Registro de dados', 'Plano de energia',
  ];
  const METER_COMPACT_ITEMS = ['RAM', 'Temperatura da CPU', 'Temperatura da GPU', 'Plano de energia'];

  const FS_KINDS = ['3D', '2D com 3D', '2D'];
  const FS_UPSCALE = [
    { key: '', name: 'Nenhum (o do Windows)', mask: 0b111, tunable: false },
    { key: 'fsr', name: 'AMD FSR 1 (nítido, 3D)', mask: 0b011, tunable: true },
    { key: 'nis', name: 'NVIDIA NIS (nítido, 3D)', mask: 0b001, tunable: true },
    { key: 'lanczos', name: 'Lanczos (suave)', mask: 0b011, tunable: true },
    { key: 'sharp', name: 'Pixels nítidos (pixel art)', mask: 0b110, tunable: true },
    { key: 'xbr', name: 'xBR (pixel art, cantos lisos)', mask: 0b100, tunable: true },
    { key: 'scalefx', name: 'ScaleFX (pixel art)', mask: 0b100, tunable: true },
    { key: 'driver', name: 'Do driver (painel da placa)', mask: 0b111, tunable: false },
  ];
  const upscaleFor = (kindIdx) => FS_UPSCALE.filter((u) => (u.mask & (1 << kindIdx)) !== 0);

  const HDR_KNOBS = [
    { k: 'peak', name: 'Pico', min: 200, max: 4000, step: 10 },
    { k: 'paper', name: 'Paper white', min: 80, max: 400, step: 5 },
    { k: 'gamma', name: 'Gama', min: 1.8, max: 2.6, step: 0.02 },
    { k: 'sat', name: 'Saturação', min: 0.5, max: 1.5, step: 0.02 },
    { k: 'boost', name: 'Realce dos claros', min: 0.0, max: 2.0, step: 0.05 },
    { k: 'black', name: 'Preto', min: 0.0, max: 1.0, step: 0.01 },
    { k: 'ui', name: 'Brilho da interface', min: 0.0, max: 400, step: 5 },
    { k: 'contrast', name: 'Contraste', min: -0.5, max: 0.5, step: 0.02 },
  ];

  function fmtKnob(i, v) {
    if (i === 0 || i === 1) return `${Math.round(v)} nits`;
    if (i === 2) return fmtPt(v, 2);
    if (i === 3) return `${Math.round(v * 100)}%`;
    if (i === 4) return `${fmtPt(v, 1)}x`;
    if (i === 5) return `${fmtPt(v, 2)} nits`;
    if (i === 7) return `${v >= 0 ? '+' : '−'}${Math.round(Math.abs(v) * 100)}%`;
    return v < 1.0 ? 'Junto' : `${Math.round(v)} nits`;
  }

  function fmtDelta(i, d) {
    const a = Math.abs(d);
    let txt;
    if (i === 0 || i === 1 || i === 6) txt = String(Math.round(a));
    else if (i === 2 || i === 5) txt = fmtPt(a, 2);
    else if (i === 3 || i === 7) txt = `${Math.round(a * 100)}%`;
    else txt = `${fmtPt(a, 1)}x`;
    return `${d > 0 ? '+' : '−'}${txt}`;
  }

  // ==================== ESTADO SIMULADO DAS 4 TELAS ====================
  const st = {
    // --- 1. JOGOS ---
    gamesTab: 0, // 0 Com perfil, 1 Sem perfil
    gamesQuery: '',
    gamesSort: 0, // 0 Nome, 1 Loja, 2 Tamanho
    gamesShowLauncherHint: false,
    gamesFresh: 2,
    gamesScanning: false,
    gamesOpenId: null, // null = lista, string = id do jogo aberto
    gamesDetailTab: 'all', // 'all' | 'perf' | 'visual' | 'io'
    gamesScanOpen: false,
    gamesCopyOpen: false,
    gamesCopyQuery: '',
    gamesConfirmAdv: false,
    gamesScanItems: [
      { on: true, name: 'Clair Obscur: Expedition 33', pick: 0, cands: ['Sandfall\\Binaries\\Win64\\Sandfall-Win64-Shipping.exe', 'Expedition33.exe'], api: 'DX12', guessed: false, emulator: false, ac: null, why: 'maior executável, pasta Binaries' },
      { on: true, name: 'Hollow Knight: Silksong', pick: 0, cands: ['Silksong.exe', 'UnityCrashHandler64.exe'], api: 'DX11', guessed: false, emulator: false, ac: null, why: 'UnityPlayer.dll na pasta' },
      { on: false, name: 'PCSX2 (Breath of Fire IV)', pick: 0, cands: ['pcsx2-qt.exe'], api: 'Vulkan / DX12', guessed: true, emulator: true, ac: null, why: 'emulador reconhecido' },
      { on: true, name: 'THE FINALS', pick: 0, cands: ['Discovery.exe', 'start_protected_game.exe'], api: 'DX12', guessed: false, emulator: false, ac: 'Easy Anti-Cheat', why: 'raiz do jogo, pasta EAC' },
    ],
    games: [
      {
        id: 'expedition33', ico: 'CO', name: 'Clair Obscur: Expedition 33', exe: 'Sandfall-Win64-Shipping.exe',
        folder: 'D:\\SteamLibrary\\steamapps\\common\\Expedition 33\\Sandfall\\Binaries\\Win64',
        store: 'Steam', sizeGb: 48.2, manual: false, missing: false,
        api: 'DX12', apiState: 'seen', engineKind: 'ue5', engineLabel: 'UE 5.4', engineFull: 'Unreal Engine 5.4', ac: null,
        hasDlss: true, hasShaderProfile: true, nvProfile: 'Clair Obscur: Expedition 33',
        ai: { status: 'done', exe: 'Sandfall-Win64-Shipping.exe', api: 'DX12', ac: '', hdr: true },
        meter: { limitMode: 3, fps: 116, inject: true, pace: 2, swapUpgrade: true, limitReal: false, hdrWin: 1, dlss: 2, show: 2 },
        energy: { power: 'prisma-jogo', cpuSets: 1 },
        hdr: { mode: 5, native: 2 },
        sound: { pinned: true, volume: 82, output: 1, eq: 1 },
        pad: { profile: 1, others: ['JRPG · Turbo A'] },
        full: { auto: false, kind: 0 },
        engine: {
          launchArg: '-dx12', poolIdx: 1, allowTearing: true, advIdx: 1,
          dxvkState: 'cached', // 'none' | 'downloading' | 'cached' | 'installed'
          iniExists: true, placebos: 2, hasBaseline: true, beforeAfter: null,
        },
      },
      {
        id: 'silksong', ico: 'HK', name: 'Hollow Knight: Silksong', exe: 'Silksong.exe',
        folder: 'D:\\SteamLibrary\\steamapps\\common\\Hollow Knight Silksong',
        store: 'Steam', sizeGb: 9.4, manual: false, missing: false,
        api: 'DX11', apiState: 'seen', engineKind: 'unity', engineLabel: 'Unity 2022.3', engineFull: 'Unity 2022.3 LTS', ac: null,
        hasDlss: false, hasShaderProfile: true, nvProfile: '',
        ai: null,
        meter: { limitMode: 2, fps: 100, inject: true, pace: 0, swapUpgrade: true, limitReal: true, hdrWin: 1, dlss: 0, show: 1 },
        energy: { power: 'prisma-jogo', cpuSets: 1 },
        hdr: { mode: 5, native: 1 },
        sound: { pinned: false, volume: 100, output: 0, eq: 0 },
        pad: { profile: 0, others: [] },
        full: { auto: true, kind: 2 },
        engine: {
          launchArg: '-force-d3d11', gcIdx: 1, gfxIdx: 2, workersIdx: 1,
          dxvkState: 'installed', dxvkVer: 'DXVK-GPLAsync v2.6.2-1',
          iniExists: true, placebos: 0, hasBaseline: true,
          beforeAfter: { text: 'Antes → Depois: 1% low 68 → 98 FPS · Engasgos 3,4% → 0,4%', improved: true },
        },
      },
      {
        id: 'eldenring', ico: 'ER', name: 'ELDEN RING', exe: 'eldenring.exe',
        folder: 'D:\\SteamLibrary\\steamapps\\common\\ELDEN RING\\Game',
        store: 'Steam', sizeGb: 66.8, manual: false, missing: false,
        api: 'DX12', apiState: 'seen', engineKind: 'custom', engineLabel: '', engineFull: 'não identificada', ac: 'Easy Anti-Cheat',
        hasDlss: false, hasShaderProfile: false, nvProfile: 'ELDEN RING',
        ai: { status: 'done', exe: 'eldenring.exe', api: 'DX12', ac: 'Easy Anti-Cheat', hdr: true },
        meter: { limitMode: 2, fps: 60, inject: false, pace: 0, swapUpgrade: false, limitReal: true, hdrWin: 1, dlss: 0, show: 1 },
        energy: { power: 'prisma-jogo', cpuSets: 1 },
        hdr: { mode: 5, native: 2 },
        sound: { pinned: true, volume: 90, output: 1, eq: 0 },
        pad: { profile: 1, others: [] },
        full: { auto: false, kind: 0 },
        engine: null,
      },
      {
        id: 'cyberpunk', ico: 'CP', name: 'Cyberpunk 2077', exe: 'Cyberpunk2077.exe',
        folder: 'D:\\GOG Games\\Cyberpunk 2077\\bin\\x64',
        store: 'GOG', sizeGb: 84.5, manual: false, missing: false,
        api: 'DX12', apiState: 'seen', engineKind: 'custom', engineLabel: '', engineFull: 'REDengine 4', ac: null,
        hasDlss: true, hasShaderProfile: false, nvProfile: 'Cyberpunk 2077',
        ai: null,
        meter: { limitMode: 3, fps: 116, inject: true, pace: 2, swapUpgrade: false, limitReal: false, hdrWin: 1, dlss: 3, show: 2 },
        energy: { power: 'prisma-jogo', cpuSets: 1 },
        hdr: { mode: 0, native: 2 },
        sound: { pinned: false, volume: 100, output: 0, eq: 1 },
        pad: { profile: 0, others: [] },
        full: { auto: false, kind: 0 },
        engine: null,
      },
      {
        id: 'finals', ico: 'TF', name: 'THE FINALS', exe: 'Discovery.exe',
        folder: 'E:\\SteamLibrary\\steamapps\\common\\The Finals\\Discovery\\Binaries\\Win64',
        store: 'Steam', sizeGb: 39.0, manual: true, missing: true,
        api: 'DX12', apiState: 'guessed', engineKind: 'ue5', engineLabel: 'UE 5.3', engineFull: 'Unreal Engine 5.3', ac: 'Easy Anti-Cheat',
        hasDlss: true, hasShaderProfile: false, nvProfile: '',
        ai: null,
        meter: { limitMode: 2, fps: 141, inject: false, pace: 0, swapUpgrade: false, limitReal: true, hdrWin: 0, dlss: 1, show: 0 },
        energy: { power: 'prisma-jogo', cpuSets: 1 },
        hdr: { mode: 0, native: 0 },
        sound: { pinned: false, volume: 100, output: 0, eq: 0 },
        pad: { profile: 0, others: [] },
        full: { auto: false, kind: 0 },
        engine: {
          launchArg: '', poolIdx: 0, allowTearing: false, advIdx: 0,
          dxvkState: 'none', iniExists: false, placebos: 0, hasBaseline: false, beforeAfter: null,
        },
      },
      {
        id: 'chrono', ico: 'CT', name: 'Chrono Trigger', exe: 'Chrono Trigger.exe',
        folder: 'D:\\SteamLibrary\\steamapps\\common\\Chrono Trigger',
        store: 'Steam', sizeGb: 1.8, manual: true, missing: false,
        api: 'DX9', apiState: 'file', engineKind: 'custom', engineLabel: '', engineFull: 'não identificada', ac: null,
        hasDlss: false, hasShaderProfile: false, nvProfile: '',
        ai: null,
        meter: { limitMode: 0, fps: 0, inject: false, pace: 0, swapUpgrade: false, limitReal: false, hdrWin: 0, dlss: 0, show: 0 },
        energy: { power: '', cpuSets: 0 },
        hdr: { mode: 0, native: 0 },
        sound: { pinned: false, volume: 100, output: 0, eq: 0 },
        pad: { profile: 0, others: [] },
        full: { auto: false, kind: 2 },
        engine: null,
      },
    ],

    // --- 2. MEDIDOR ---
    meterTab: 'general', // 'general' | 'limiter' | 'radar'
    meterActiveSession: 'Cyberpunk2077.exe',
    meterPawnio: 'installed', // 'installed' | 'missing' | 'downloading'
    meterHdrAuto: 2, // 0 Desligado, 1 Só na lista, 2 Todos
    meterHkCompact: 'Ctrl + Alt + 1',
    meterHkFull: 'Ctrl + Alt + 2',
    meterHkOff: 'Ctrl + Alt + 0',
    meterOpCompact: 84,
    meterOpFull: 88,
    meterPosCompact: 0, // 0 Sup esq, 1 Sup centro, 2 Sup dir
    meterPosFull: 0, // 0 Lado dir, 1 Lado esq
    meterItems: [true, true, true, true, true, true, true, true, true, true, true, false, true, false, true, true],
    meterCompactItems: [true, true, true, true],
    meterHkKeys: 'Ctrl + Alt + M',
    meterHkLimitToggle: 'Ctrl + Alt + L',
    meterHkLimitUp: 'Ctrl + Alt + ↑',
    meterHkLimitDown: 'Ctrl + Alt + ↓',
    meterNeedKey: false,
    meterLogMin: '5',
    meterHkLog: 'Ctrl + Alt + R',
    meterLogAuto: false,
    meterRecording: false,
    meterHideDays: 30, // 0, 7, 14, 30, 60, 90
    meterShowIdle: false,
    meterGamesEmpty: false,
    meterGames: [
      {
        ico: 'CP', name: 'Cyberpunk 2077', exe: 'Cyberpunk2077.exe', ac: false, injectOff: false, idle: false,
        fgGuard: 'FG detectado: cadência via Reflex.',
        power: 'prisma-jogo', autoHdr: 0, limitMode: 3, fps: 116, inject: true, pace: 2, limitReal: false, hdrWin: 1, dlss: 3, hasDlss: true, swapUpgrade: false, cpuSets: 1,
      },
      {
        ico: 'CO', name: 'Clair Obscur: Expedition 33', exe: 'Sandfall-Win64-Shipping.exe', ac: false, injectOff: false, idle: false,
        fgGuard: null,
        power: 'prisma-jogo', autoHdr: 5, limitMode: 2, fps: 90, inject: true, pace: 0, limitReal: true, hdrWin: 1, dlss: 2, hasDlss: true, swapUpgrade: true, cpuSets: 1,
      },
      {
        ico: 'ER', name: 'ELDEN RING', exe: 'eldenring.exe', ac: true, injectOff: false, idle: false,
        fgGuard: null,
        power: 'prisma-jogo', autoHdr: 5, limitMode: 2, fps: 60, inject: false, pace: 0, limitReal: true, hdrWin: 1, dlss: 0, hasDlss: false, swapUpgrade: false, cpuSets: 1,
      },
      {
        ico: 'DR', name: 'Dragon Quest VII Reimagined', exe: 'DQ7R.exe', ac: false, injectOff: true, idle: true,
        fgGuard: null,
        power: '', autoHdr: 5, limitMode: 1, fps: 116, inject: false, pace: 0, limitReal: false, hdrWin: 0, dlss: 0, hasDlss: false, swapUpgrade: false, cpuSets: 0,
      },
      {
        ico: 'BG', name: "Baldur's Gate 3", exe: 'bg3_dx11.exe', ac: false, injectOff: false, idle: true,
        fgGuard: null,
        power: 'prisma-jogo', autoHdr: 0, limitMode: 2, fps: 100, inject: true, pace: 1, limitReal: true, hdrWin: 0, dlss: 1, hasDlss: true, swapUpgrade: true, cpuSets: 1,
      },
    ],

    // --- 3. FULLSCREENIZER ---
    fsHotkey: 'Ctrl + Alt + F',
    fsHotkeyConflict: false,
    fsFit: 0, // 0 Manter, 1 Esticar, 2 Escala inteira
    fsLibState: 'ready', // 'ready' | 'downloading' | 'missing' | 'error'
    fsLibProgress: 0.64,
    fsFilters: ['fsr', 'sharp', 'xbr'],
    fsTuneOpen: false,
    fsTuneIdx: 0,
    fsTuneParams: [
      { key: 'FSR_SHARPENING', name: 'Nitidez RCAS (FSR_SHARPENING)', min: 0.0, max: 2.0, step: 0.05, def: 0.25, val: 0.45 },
      { key: 'FSR_EASU_TAP', name: 'Suavização de bordas (EASU)', min: 0.0, max: 1.0, step: 0.05, def: 0.50, val: 0.50 },
      { key: 'SHARP_DENOISE', name: 'Redução de artefatos (Denoise)', min: 0.0, max: 1.0, step: 0.05, def: 0.15, val: 0.30 },
      { key: 'LUMA_CLAMP', name: 'Limite anti-halo (Luma Clamp)', min: 0.0, max: 0.2, step: 0.01, def: 0.06, val: 0.06 },
    ],
    fsWindows: [
      { id: 101, ico: 'CT', title: 'Chrono Trigger', exe: 'Chrono Trigger.exe', res: '1280 × 720', on: true },
      { id: 102, ico: 'FF', title: 'Final Fantasy Tactics — Ivalice', exe: 'fft.exe', res: '1600 × 900', on: false },
      { id: 103, ico: 'PC', title: 'PCSX2 — Breath of Fire IV', exe: 'pcsx2-qt.exe', res: '1920 × 1080', on: false },
      { id: 104, ico: 'ST', title: 'Stardew Valley', exe: 'Stardew Valley.exe', res: '1920 × 1080', on: false },
    ],
    fsAppsEmpty: false,
    fsApps: [
      { ico: 'CT', name: 'Chrono Trigger', exe: 'Chrono Trigger.exe', kind: 2, auto: true, hasShader: true },
      { ico: 'FF', name: 'Final Fantasy Tactics', exe: 'fft.exe', kind: 1, auto: true, hasShader: true },
      { ico: 'BO', name: 'Breath of Fire IV Recomp', exe: 'bof4_recomp.exe', kind: 1, auto: true, hasShader: false },
      { ico: 'SH', name: 'Shadow Hearts', exe: 'shadow_hearts.exe', kind: 0, auto: false, hasShader: true },
    ],

    // --- 4. HDR ---
    hdrTab: 'games', // 'games' | 'cal' | 'display'
    hdrScreenIdx: 0,
    hdrModeOn: 2, // 2 HDR ligado, 0 HDR desligado (suporta HDR)
    hdrEdidOverride: false,
    hdrAutoGlobalOn: true,
    hdrCalPhase: 'idle', // 'idle' | 'measuring' | 'review' | 'saving'
    hdrCalHonest: true,
    hdrTvMode: 0, // Jogo, Filmmaker, Cinema, Padrão, Vívido, Outro
    hdrKeepSat: 0,
    hdrActiveProfile: 'Prisma_HDR_Jogo.icm',
    hdrPrevProfile: 'LG_OLED42C3_WinCal.icm',
    hdrSyncRunning: false,
    hdrSyncResults: [
      { fmt: 'Dolby Atmos for Home Theater', ms: 14 },
      { fmt: 'PCM 7.1 (Sem som espacial)', ms: 6 },
    ],
    hdrHkMenu: 'Ctrl + Alt + H',
    hdrGameIdx: 0,
    hdrGames: [
      {
        ico: 'CO', name: 'Clair Obscur: Expedition 33', exe: 'Sandfall-Win64-Shipping.exe',
        mode: 5, native: 2, ac: false, acOff: false, steam: true, mods: '', otherFormat: false,
        autoWay: true,
        scan: { mode: 1, peak: 980, black: 0.0001, ui: 195, white: 0.14 },
        base: { peak: 800, paper: 200, gamma: 2.20, sat: 1.00, boost: 1.00, black: 0.00, ui: 180, contrast: 0.00 },
        vals: { peak: 800, paper: 225, gamma: 2.20, sat: 1.06, boost: 1.15, black: 0.00, ui: 165, contrast: 0.08 },
      },
      {
        ico: 'ER', name: 'ELDEN RING', exe: 'eldenring.exe',
        mode: 5, native: 2, ac: true, acOff: true, steam: true,
        mods: 'D:\\Games\\ELDEN RING\\Reforged\\dll\\offline', otherFormat: false,
        autoWay: true,
        scan: { mode: 1, peak: 1120, black: 0.0000, ui: 210, white: 0.11 },
        base: { peak: 800, paper: 200, gamma: 2.20, sat: 1.00, boost: 1.00, black: 0.00, ui: 200, contrast: 0.00 },
        vals: { peak: 800, paper: 200, gamma: 2.24, sat: 1.00, boost: 1.00, black: 0.00, ui: 170, contrast: 0.04 },
      },
      {
        ico: 'TF', name: 'THE FINALS', exe: 'Discovery.exe',
        mode: 5, native: 0, ac: true, acOff: false, steam: true, mods: '', otherFormat: false,
        autoWay: true, scan: null,
        base: { peak: 800, paper: 200, gamma: 2.20, sat: 1.00, boost: 1.00, black: 0.00, ui: 0, contrast: 0.00 },
        vals: { peak: 800, paper: 200, gamma: 2.20, sat: 1.00, boost: 1.00, black: 0.00, ui: 0, contrast: 0.00 },
      },
      {
        ico: 'HK', name: 'Hollow Knight: Silksong', exe: 'Silksong.exe',
        mode: 5, native: 1, ac: false, acOff: false, steam: true, mods: '', otherFormat: false,
        autoWay: false,
        scan: { mode: 0, peak: 100, black: 0.0, ui: 0, white: 0.22 },
        base: { peak: 800, paper: 200, gamma: 2.20, sat: 1.00, boost: 1.00, black: 0.00, ui: 0, contrast: 0.00 },
        vals: { peak: 650, paper: 185, gamma: 2.22, sat: 1.08, boost: 1.25, black: 0.00, ui: 0, contrast: 0.12 },
      },
    ],
    hdrProfiles: [
      { mode: 'Jogo', file: 'Prisma_HDR_Jogo.icm', peak: 800, full: 155, black: 0.0001 },
      { mode: 'Filmmaker', file: 'Prisma_HDR_Filmmaker.icm', peak: 790, full: 150, black: 0.0001 },
    ],
  };

  function gameFuncs(g) {
    const out = [];
    if (g.meter.limitMode !== 0 || g.meter.hdrWin !== 0 || g.meter.dlss !== 0 || g.meter.show !== 0 || g.meter.swapUpgrade) out.push(['Medidor', 'cyan']);
    if (g.hdr.mode !== 0 || g.hdr.native !== 0) out.push(['HDR', 'violet']);
    if (g.sound.pinned || g.sound.output !== 0 || g.sound.eq !== 0) out.push(['Som', 'ok']);
    if (g.energy.power || g.energy.cpuSets !== 0) out.push(['Energia', 'warn']);
    if (g.pad.profile !== 0) out.push(['Controles', 'cyan']);
    if (g.hasShaderProfile) out.push(['Shaders', 'violet']);
    if (g.full.auto || g.full.kind !== 0) out.push(['Fullscreenizer', 'cyan']);
    if (g.nvProfile) out.push(['Driver NVIDIA', 'ok']);
    return out;
  }

  function engineIsAdjusted(eng) {
    if (!eng) return false;
    if (eng.launchArg) return true;
    if (eng.dxvkState === 'installed') return true;
    if (eng.poolIdx || eng.allowTearing || eng.advIdx) return true;
    if (eng.gcIdx || eng.gfxIdx || eng.workersIdx) return true;
    return false;
  }

  // ==================== 1. JOGOS ====================
  const screenGames = {
    id: 'games',
    navPage: 'Games',
    label: '1. Jogos',
    rustFile: 'src/pages/games.rs',
    states: [
      { id: 'list', label: 'Lista (Com perfil)', apply: () => { st.gamesOpenId = null; st.gamesTab = 0; st.gamesScanOpen = false; st.gamesCopyOpen = false; st.gamesShowLauncherHint = false; st.gamesFresh = 2; } },
      { id: 'ue5', label: 'Detalhe · UE 5.4 (Placebos + IA)', apply: () => { st.gamesOpenId = 'expedition33'; st.gamesDetailTab = 'all'; st.gamesScanOpen = false; st.gamesCopyOpen = false; st.gamesConfirmAdv = false; } },
      { id: 'unity', label: 'Detalhe · Unity (50 Hz + Antes→Depois)', apply: () => { st.gamesOpenId = 'silksong'; st.gamesDetailTab = 'all'; st.gamesScanOpen = false; st.gamesCopyOpen = false; } },
      { id: 'ac-miss', label: 'Detalhe · Anti-cheat + Exe faltando', apply: () => { st.gamesOpenId = 'finals'; st.gamesDetailTab = 'all'; st.gamesScanOpen = false; st.gamesCopyOpen = false; } },
      { id: 'scan', label: 'Modal · Jogos encontrados', apply: () => { st.gamesOpenId = null; st.gamesTab = 0; st.gamesScanOpen = true; st.gamesCopyOpen = false; } },
    ],
    audit: [
      'Lista: cabeçalho <code>Jogos</code> + botões <code>Escanear pasta…</code> e <code>Adicionar .exe ou .dll…</code>, abas <code>Com perfil (N)</code> / <code>Sem perfil (M)</code>, busca em tempo real e ordenação (<code>Nome</code>, <code>Loja</code>, <code>Tamanho</code>)',
      'Avisos da lista: nota do <code>Prisma Launcher</code> quando sem jogos de loja, banner de jogos novos das lojas com botão <code>OK</code>, estado <code>Escaneando a pasta…</code> e etiquetas por linha (<code>API</code>, <code>Engine</code>, <code>Anti-cheat</code>, <code>exe não encontrado</code>, pílulas de módulos ativos)',
      'Detalhe do jogo: cartão hero com Pasta, API (visto/provável), Engine, Anti-cheat (ou exe faltando), botões <code>Copiar ajustes de…</code> (modal com busca), <code>Perguntar à IA</code> (PCGamingWiki com <code>Aceitar</code> / <code>Descartar</code>) e <code>Tirar da lista</code> / <code>Apagar</code>, organizado em 3 seções simétricas (<code>Engine &amp; Desempenho</code>, <code>Imagem &amp; Tela</code> e <code>Som &amp; Controle</code>)',
      'Cartão <code>Engine Advisor &amp; Optimizer</code> em largura total (2 colunas internas): UE4/5 (API <code>-dx11</code>/<code>-dx12</code>, Pool de texturas, Tearing DX12 VRR, Opções avançadas com confirmação, detector e botão <code>Limpar placebos</code>) e Unity (API, GC incremental, Render multi-thread, Workers de CPU, <code>Física 50 Hz (VRR)</code> com <code>Testar 100 FPS</code>), além de <code>DXVK-GPLAsync</code> 1 clique (bloqueado em anti-cheat), delta <code>Antes → Depois</code>, <code>Copiar opção Steam</code> e <code>Voltar ao padrão</code> (diário reversível)',
      'Os 8 cartões reais por jogo agrupados por seção: <code>Medidor e limitador de FPS</code> (9 linhas) + <code>Energia</code> (Plano + <code>CPU Sets</code>) em <code>Engine &amp; Desempenho</code>; grade 2×2 <code>HDR</code>, <code>Shader</code>, <code>Fullscreenizer</code> e <code>Driver NVIDIA</code> em <code>Imagem &amp; Tela</code>; <code>Som</code> (volume + saída + EQ) e <code>Controle</code> em <code>Som &amp; Controle</code>',
      'Modal <code>Jogos encontrados</code> (<code>scan_sheet</code>): checkbox <code>É jogo</code>, nome editável, dropdown de executável candidato, API/emulador/anti-cheat, justificativa e botão <code>Pôr N na lista</code>',
    ],
    render() {
      const openGame = st.gamesOpenId ? st.games.find((g) => g.id === st.gamesOpenId) : null;
      const body = openGame ? renderGameDetail(openGame) : renderGamesList();
      const modals = [
        st.gamesScanOpen ? renderScanModal() : '',
        st.gamesCopyOpen && openGame ? renderCopyModal(openGame) : '',
      ].join('');
      return body + modals;
    },
    bind(el, ctx) {
      bindGames(el, ctx);
    },
  };

  function renderGamesList() {
    const withCount = st.games.filter((g) => gameFuncs(g).length > 0).length;
    const withoutCount = st.games.length - withCount;
    const q = st.gamesQuery.trim().toLowerCase();
    let rows = st.games.filter((g) => {
      const has = gameFuncs(g).length > 0;
      if ((st.gamesTab === 0) !== has) return false;
      if (!q) return true;
      return `${g.name} ${g.exe} ${g.store} ${g.engineLabel} ${g.api}`.toLowerCase().includes(q);
    });
    if (st.gamesSort === 0) rows.sort((a, b) => a.name.localeCompare(b.name));
    else if (st.gamesSort === 1) rows.sort((a, b) => a.store.localeCompare(b.store) || a.name.localeCompare(b.name));
    else rows.sort((a, b) => b.sizeGb - a.sizeGb);

    return `
      <div class="page-head">
        <div>
          <h1 class="page-title">Jogos</h1>
          <p class="page-sub">Os ajustes de cada jogo num lugar só: engine, medidor, HDR, energia, som, controle, shader e driver.</p>
        </div>
        <div class="head-actions">
          <button class="btn" id="gm-open-scan" ${st.gamesScanning ? 'disabled' : ''}>Escanear pasta…</button>
          <button class="btn primary" data-toast="Abre o seletor para adicionar um .exe ou .dll">Adicionar .exe ou .dll…</button>
        </div>
      </div>

      <div style="display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap;">
        <div class="tabs">
          <button class="tab-btn ${st.gamesTab === 0 ? 'active' : ''}" data-gm-tab="0">Com perfil <span class="badge cyan" style="height:18px;font-size:10.5px;">${withCount}</span></button>
          <button class="tab-btn ${st.gamesTab === 1 ? 'active' : ''}" data-gm-tab="1">Sem perfil <span class="badge" style="height:18px;font-size:10.5px;">${withoutCount}</span></button>
        </div>
        <div style="display:flex;align-items:center;gap:10px;flex:1;justify-content:flex-end;min-width:260px;">
          <div class="search-box" style="width:260px;">
            <span style="color:var(--muted);">⌕</span>
            <input id="gm-search" type="text" value="${esc(st.gamesQuery)}" placeholder="Buscar jogo, .exe ou engine…">
          </div>
          <select class="select" id="gm-sort" style="width:140px;">
            <option value="0" ${st.gamesSort === 0 ? 'selected' : ''}>Nome</option>
            <option value="1" ${st.gamesSort === 1 ? 'selected' : ''}>Loja</option>
            <option value="2" ${st.gamesSort === 2 ? 'selected' : ''}>Tamanho</option>
          </select>
        </div>
      </div>

      ${st.gamesShowLauncherHint ? `
        <div class="card" style="padding:11px 16px;font-size:12.5px;color:var(--text2);">
          Os jogos da Steam, Epic, GOG e Xbox aparecem aqui sozinhos com o Prisma Launcher aberto. Sem ele, ficam os postos à mão e os que já têm ajuste.
        </div>
      ` : ''}

      ${st.gamesFresh > 0 ? `
        <div class="card active-cyan" style="padding:10px 16px;display:flex;align-items:center;justify-content:space-between;gap:12px;">
          <div style="display:flex;align-items:center;gap:10px;font-size:13px;">
            <span class="badge cyan">Lojas</span>
            <span>${st.gamesFresh === 1 ? '1 jogo novo chegou das lojas.' : `${st.gamesFresh} jogos novos chegaram das lojas.`}</span>
          </div>
          <button class="btn sm" id="gm-fresh-ok">OK</button>
        </div>
      ` : ''}

      <div class="card" style="flex:1;min-height:0;display:flex;flex-direction:column;padding:10px 12px;">
        <div class="pane-body">
          ${rows.length === 0 ? `
            <div style="padding:28px 14px;color:var(--muted);font-size:13.5px;">
              ${q ? 'Nenhum jogo com esse nome.' : st.gamesTab === 0 ? 'Nenhum jogo com ajuste ainda. Abra um da aba Sem perfil para ajustar.' : 'Nenhum jogo. Use Adicionar ou Escanear pasta.'}
            </div>
          ` : rows.map((g) => {
            const pills = gameFuncs(g);
            const engAdj = engineIsAdjusted(g.engine);
            return `
              <div class="list-item" data-gm-open="${g.id}" style="padding:11px 13px;background:var(--bg);border-color:var(--line);margin-bottom:7px;">
                <span class="app-ico">${esc(g.ico)}</span>
                <div style="flex:1;min-width:0;">
                  <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
                    <span style="font-size:14px;font-weight:600;color:var(--text);">${esc(g.name)}</span>
                    <span style="font-size:11.5px;color:var(--muted);">${esc(g.store)} · ${fmtPt(g.sizeGb, 1)} GB</span>
                  </div>
                  <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap;margin-top:4px;">
                    <span style="font-size:12px;color:${g.missing ? 'var(--warn)' : 'var(--muted)'};">${esc(g.exe)}${g.missing ? ' · exe não encontrado' : ''}</span>
                    ${g.api ? `<span class="badge cyan" style="height:19px;font-size:10.5px;">${esc(g.api)}${g.apiState === 'guessed' ? '?' : ''}</span>` : ''}
                    ${g.engineLabel ? `<span class="badge violet" style="height:19px;font-size:10.5px;">${esc(g.engineLabel)}</span>` : ''}
                    ${g.ac ? `<span class="badge warn" style="height:19px;font-size:10.5px;">${esc(g.ac)}</span>` : ''}
                  </div>
                </div>
                <div style="display:flex;align-items:center;gap:5px;flex-wrap:wrap;justify-content:flex-end;max-width:44%;">
                  ${engAdj ? '<span class="badge violet">Engine</span>' : ''}
                  ${pills.slice(0, 5).map(([lbl, col]) => `<span class="badge ${col}">${esc(lbl)}</span>`).join('')}
                  ${pills.length > 5 ? `<span class="badge">+${pills.length - 5}</span>` : ''}
                </div>
              </div>
            `;
          }).join('')}
        </div>
      </div>
    `;
  }

  function renderGameDetail(g) {
    const prot = Boolean(g.ac);
    const hasEngine = g.engineKind === 'ue5' || g.engineKind === 'ue4' || g.engineKind === 'unity';
    const apiDesc = g.apiState === 'seen'
      ? `${g.api} (visto rodando)`
      : g.apiState === 'guessed'
      ? `${g.api} (provável, pelos arquivos)`
      : g.api || 'não encontrada';

    const showPerf = st.gamesDetailTab === 'all' || st.gamesDetailTab === 'perf';
    const showVisual = st.gamesDetailTab === 'all' || st.gamesDetailTab === 'visual';
    const showIo = st.gamesDetailTab === 'all' || st.gamesDetailTab === 'io';

    const heroCls = g.missing ? 'active-warn' : prot ? 'active-warn' : 'active-cyan';

    return `
      <div class="page-head">
        <div style="display:flex;align-items:center;gap:12px;min-width:0;">
          <span class="app-ico" style="width:42px;height:42px;font-size:15px;">${esc(g.ico)}</span>
          <div style="min-width:0;">
            <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
              <h1 class="page-title">${esc(g.name)}</h1>
              ${g.api ? `<span class="badge cyan">${esc(g.api)}</span>` : ''}
              ${g.engineLabel ? `<span class="badge violet">${esc(g.engineLabel)}</span>` : ''}
              ${g.ac ? `<span class="badge warn">${esc(g.ac)}</span>` : '<span class="badge ok">Sem anti-cheat</span>'}
            </div>
            <p class="page-sub">${esc(g.exe)} · ${esc(g.folder)}</p>
          </div>
        </div>
        <div class="head-actions">
          <button class="btn" id="gm-back">← Voltar</button>
        </div>
      </div>

      <div class="card ${heroCls}" style="display:flex;flex-direction:column;gap:12px;">
        <div style="display:flex;align-items:flex-start;justify-content:space-between;gap:16px;flex-wrap:wrap;">
          <div style="flex:1;min-width:260px;display:grid;grid-template-columns:1fr 1fr;gap:6px 20px;font-size:13px;">
            <div><span style="color:var(--muted);">API:</span> <strong style="font-weight:500;">${esc(apiDesc)}</strong></div>
            <div><span style="color:var(--muted);">Engine:</span> <strong style="font-weight:500;">${esc(g.engineFull)}</strong></div>
            <div style="grid-column:1 / -1;">
              ${g.missing
                ? '<span style="color:var(--warn);font-weight:600;">⚠ O exe não foi encontrado nesse caminho.</span>'
                : `<span style="color:var(--muted);">Anti-cheat:</span> <strong style="font-weight:500;color:${prot ? 'var(--warn)' : 'var(--text)'};">${esc(g.ac || 'não encontrado')}</strong>`}
            </div>
          </div>
          <div style="display:flex;gap:8px;flex-wrap:wrap;flex:none;">
            <button class="btn sm" id="gm-open-copy">Copiar ajustes de…</button>
            <button class="btn sm" id="gm-ask-ai" ${g.ai?.status === 'asking' ? 'disabled' : ''}>Perguntar à IA</button>
            ${g.missing
              ? '<button class="btn sm danger" data-toast="Confirmação: apagar o jogo da lista e os ajustes em todas as abas">Apagar</button>'
              : g.manual
              ? '<button class="btn sm" data-toast="Tira da lista mantendo os ajustes salvos nas outras abas">Tirar da lista</button>'
              : ''}
          </div>
        </div>

        ${g.ai ? renderAiBar(g) : ''}
      </div>

      <div class="tabs">
        <button class="tab-btn ${st.gamesDetailTab === 'all' ? 'active' : ''}" data-gm-dtab="all">Todos os ajustes</button>
        <button class="tab-btn ${st.gamesDetailTab === 'perf' ? 'active' : ''}" data-gm-dtab="perf">Engine &amp; Desempenho</button>
        <button class="tab-btn ${st.gamesDetailTab === 'visual' ? 'active' : ''}" data-gm-dtab="visual">Imagem &amp; Tela</button>
        <button class="tab-btn ${st.gamesDetailTab === 'io' ? 'active' : ''}" data-gm-dtab="io">Som &amp; Controle</button>
      </div>

      ${showPerf ? `
        <div style="display:flex;flex-direction:column;gap:12px;">
          ${gameSectionHead('Engine & Desempenho', 'Otimizações da engine, limitador de FPS, energia e núcleos da CPU')}
          ${hasEngine ? renderEngineCard(g, prot) : ''}
          <div class="grid-2" style="align-items:stretch;">
            ${renderGameMeterCard(g, prot)}
            ${renderGameEnergyCard(g)}
          </div>
        </div>
      ` : ''}

      ${showVisual ? `
        <div style="display:flex;flex-direction:column;gap:12px;">
          ${gameSectionHead('Imagem & Tela', 'HDR por jogo, perfil de shaders, Fullscreenizer e Driver NVIDIA')}
          <div class="grid-2" style="align-items:stretch;">
            ${renderGameHdrCard(g)}
            ${renderGameShaderCard(g)}
            ${renderGameFullCard(g)}
            ${renderGameNvidiaCard(g)}
          </div>
        </div>
      ` : ''}

      ${showIo ? `
        <div style="display:flex;flex-direction:column;gap:12px;">
          ${gameSectionHead('Som & Controle', 'Volume travado, saída de áudio, equalizador e perfil de controle')}
          <div class="grid-2" style="align-items:stretch;">
            ${renderGameSoundCard(g)}
            ${renderGamePadCard(g)}
          </div>
        </div>
      ` : ''}
    `;
  }

  function gameSectionHead(title, sub) {
    return `
      <div style="display:flex;align-items:baseline;justify-content:space-between;gap:10px;padding:4px 2px 6px;border-bottom:1px solid var(--line);flex-wrap:wrap;">
        <span style="font-size:12px;font-weight:700;text-transform:uppercase;letter-spacing:0.06em;color:var(--accent);">${esc(title)}</span>
        <span style="font-size:12px;color:var(--muted);">${esc(sub)}</span>
      </div>`;
  }

  function renderAiBar(g) {
    if (g.ai.status === 'asking') {
      return `<div style="padding:8px 12px;border-radius:8px;background:var(--bg);border:1px solid var(--border);font-size:12.5px;color:var(--muted);">
        IA: procurando na PCGamingWiki… (Gemini)
      </div>`;
    }
    const bits = [
      g.ai.exe ? `exe ${g.ai.exe}` : null,
      g.ai.api || null,
      g.ai.ac === '' ? 'sem anti-cheat' : g.ai.ac ? `anti-cheat ${g.ai.ac}` : null,
      g.ai.hdr === true ? 'tem HDR próprio' : g.ai.hdr === false ? 'sem HDR próprio' : null,
    ].filter(Boolean).join(' · ');
    return `
      <div style="padding:8px 12px;border-radius:8px;background:var(--bg);border:1px solid var(--accent-bd);display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap;">
        <div style="font-size:12.5px;color:var(--text2);"><strong style="color:var(--accent);">IA (PCGamingWiki):</strong> ${esc(bits)}</div>
        <div style="display:flex;gap:6px;">
          <button class="btn sm primary" id="gm-ai-accept">Aceitar</button>
          <button class="btn sm" id="gm-ai-discard">Descartar</button>
        </div>
      </div>
    `;
  }

  function kvCtrl(label, html) {
    return `<div class="kv-row"><span class="kv-k">${esc(label)}</span><div style="width:220px;max-width:56%;display:flex;justify-content:flex-end;">${html}</div></div>`;
  }

  function renderEngineCard(g, prot) {
    const e = g.engine;
    const isUe = g.engineKind === 'ue5' || g.engineKind === 'ue4';
    const adj = engineIsAdjusted(e);
    const title = `Engine · ${isUe ? (g.engineKind === 'ue5' ? 'UE5' : 'UE4') : 'Unity'}`;
    const hasSteamOpt = Boolean(e.launchArg || g.hdr.mode === 5 || g.meter.swapUpgrade);

    let dxvkCtrl;
    if (prot) {
      dxvkCtrl = '<span class="badge warn">Anti-cheat</span>';
    } else if (e.dxvkState === 'installed') {
      dxvkCtrl = '<button class="btn sm warn" id="gm-dxvk-rm" style="width:100%;">Remover DXVK</button>';
    } else if (e.dxvkState === 'downloading') {
      dxvkCtrl = '<button class="btn sm" disabled style="width:100%;">Baixando DXVK…</button>';
    } else if (e.dxvkState === 'cached') {
      dxvkCtrl = '<button class="btn sm" id="gm-dxvk-in" style="width:100%;">Instalar DXVK</button>';
    } else {
      dxvkCtrl = '<button class="btn sm" id="gm-dxvk-dl" style="width:100%;">Baixar DXVK-GPLAsync</button>';
    }

    let statusHtml;
    if (isUe && e.placebos > 0) {
      statusHtml = `
        <div class="warn-banner" style="justify-content:space-between;margin-top:8px;">
          <span>Placebos no Engine.ini: ${e.placebos} (<code>r.CreateShadersOnLoad</code>, <code>r.OneFrameThreadLag=0</code>)</span>
          <button class="btn sm warn" id="gm-eng-clean">Limpar placebos</button>
        </div>`;
    } else if (e.beforeAfter) {
      statusHtml = `
        <div style="margin-top:8px;padding:8px 11px;border-radius:8px;background:var(--ok-bg);border:1px solid var(--ok-bd);color:var(--ok);font-size:12px;font-weight:500;">
          ${esc(e.beforeAfter.text)}
        </div>`;
    } else if (!e.iniExists) {
      statusHtml = `<div style="margin-top:8px;font-size:12px;color:var(--muted);">${isUe ? 'Abra o jogo uma vez para gerar o Engine.ini.' : 'boot.config da Unity não encontrado.'}</div>`;
    } else if (e.hasBaseline) {
      statusHtml = '<div style="margin-top:8px;font-size:12px;color:var(--muted);">Referência salva. Jogue e grave um registro no Medidor.</div>';
    } else {
      statusHtml = '<div style="margin-top:8px;font-size:12px;color:var(--muted);">Mudanças gravadas no diário (reversível).</div>';
    }

    const unity50 = !isUe && g.meter.limitMode === 2 && (g.meter.fps === 50 || g.meter.fps === 100);

    return `
      <div class="card ${adj ? 'active-cyan' : ''}" style="display:flex;flex-direction:column;gap:12px;">
        <div class="card-head" style="margin-bottom:0;">
          <div>
            <h2 class="card-title">${esc(title)}</h2>
            <div class="card-sub">Engine Advisor &amp; Optimizer · 100% opt-in e reversível pelo diário</div>
          </div>
          <span class="badge ${adj ? 'violet' : ''}">${adj ? 'ajustado' : 'padrão'}</span>
        </div>

        <div class="grid-2" style="gap:16px;align-items:start;">
          <div style="padding:10px 14px;border-radius:10px;background:var(--bg);border:1px solid var(--line);">
            <div style="font-size:11.5px;font-weight:600;color:var(--muted);text-transform:uppercase;letter-spacing:0.04em;margin-bottom:4px;">Ajustes da Engine</div>
            ${isUe ? `
              ${kvCtrl('API de vídeo', `<select class="select" id="gm-eng-api" style="height:32px;font-size:12.5px;">${UE_LAUNCH_OPTS.map(([a, l]) => `<option value="${esc(a)}" ${e.launchArg === a ? 'selected' : ''}>${esc(l)}</option>`).join('')}</select>`)}
              ${kvCtrl('Pool de texturas', `<select class="select" id="gm-eng-pool" style="height:32px;font-size:12.5px;">${UE_POOL_LABELS.map((l, i) => `<option value="${i}" ${e.poolIdx === i ? 'selected' : ''}>${esc(l)}</option>`).join('')}</select>`)}
              ${kvCtrl('Tearing DX12 (VRR)', `<select class="select" id="gm-eng-tear" style="height:32px;font-size:12.5px;"><option value="0" ${!e.allowTearing ? 'selected' : ''}>Padrão do jogo</option><option value="1" ${e.allowTearing ? 'selected' : ''}>Ativar (AllowTearing)</option></select>`)}
              ${kvCtrl('Opções avançadas', `<select class="select" id="gm-eng-adv" style="height:32px;font-size:12.5px;">${UE_ADV_LABELS.map((l, i) => `<option value="${i}" ${e.advIdx === i ? 'selected' : ''}>${esc(l)}</option>`).join('')}</select>`)}
            ` : `
              ${kvCtrl('API de vídeo', `<select class="select" id="gm-eng-api" style="height:32px;font-size:12.5px;">${UNITY_LAUNCH_OPTS.map(([a, l]) => `<option value="${esc(a)}" ${e.launchArg === a ? 'selected' : ''}>${esc(l)}</option>`).join('')}</select>`)}
              ${kvCtrl('GC incremental', `<select class="select" id="gm-eng-gc" style="height:32px;font-size:12.5px;">${UNITY_GC_LABELS.map((l, i) => `<option value="${i}" ${e.gcIdx === i ? 'selected' : ''}>${esc(l)}</option>`).join('')}</select>`)}
              ${kvCtrl('Render multi-thread', `<select class="select" id="gm-eng-gfx" style="height:32px;font-size:12.5px;">${UNITY_GFX_LABELS.map((l, i) => `<option value="${i}" ${e.gfxIdx === i ? 'selected' : ''}>${esc(l)}</option>`).join('')}</select>`)}
              ${kvCtrl('Workers de CPU', `<select class="select" id="gm-eng-wrk" style="height:32px;font-size:12.5px;">${UNITY_WORKER_LABELS.map((l, i) => `<option value="${i}" ${e.workersIdx === i ? 'selected' : ''}>${esc(l)}</option>`).join('')}</select>`)}
            `}
          </div>

          <div style="padding:10px 14px;border-radius:10px;background:var(--bg);border:1px solid var(--line);display:flex;flex-direction:column;gap:8px;">
            <div style="font-size:11.5px;font-weight:600;color:var(--muted);text-transform:uppercase;letter-spacing:0.04em;">DXVK, Placebos &amp; Diagnóstico</div>
            ${kvCtrl('DXVK (DX11)', dxvkCtrl)}
            ${!isUe ? kvCtrl('Física 50 Hz (VRR)', unity50
              ? `<span class="badge cyan">Ativo: ${g.meter.fps} FPS (múltiplo de 50)</span>`
              : `<button class="btn sm" id="gm-eng-50hz" style="width:100%;">Testar 100 FPS</button>`) : ''}
            ${statusHtml}
            ${st.gamesConfirmAdv ? `
              <div class="warn-banner" style="flex-direction:column;align-items:stretch;gap:8px;margin-top:4px;">
                <div><strong>Aplicar ajuste avançado da Unreal?</strong> Pode causar leve pop-in de texturas (streaming 2 ms) ou maior uso de RAM (GC 120 s). O original fica salvo no diário.</div>
                <div style="display:flex;gap:8px;justify-content:flex-end;">
                  <button class="btn sm" id="gm-adv-no">Cancelar</button>
                  <button class="btn sm primary" id="gm-adv-yes">Confirmar</button>
                </div>
              </div>
            ` : ''}
          </div>
        </div>

        <div style="display:flex;justify-content:flex-end;gap:10px;padding-top:8px;border-top:1px solid var(--line);flex-wrap:wrap;">
          <button class="btn sm" ${hasSteamOpt ? '' : 'disabled'} data-toast="Opção de inicialização copiada para a Steam">Copiar opção Steam</button>
          <button class="btn sm" id="gm-eng-reset" ${adj ? '' : 'disabled'}>Voltar ao padrão</button>
        </div>
      </div>
    `;
  }

  function renderGameMeterCard(g, prot) {
    const m = g.meter;
    const adj = m.limitMode !== 0 || m.hdrWin !== 0 || m.dlss !== 0 || m.show !== 0 || m.swapUpgrade;
    const useInj = !prot && m.inject;
    return `
      <div class="card" style="display:flex;flex-direction:column;">
        <div class="card-head">
          <h2 class="card-title">Medidor e limitador de FPS</h2>
          <span class="badge ${adj ? 'cyan' : ''}">${adj ? 'ajustado' : 'padrão'}</span>
        </div>
        ${kvCtrl('Limitador', `<select class="select" id="gm-m-lim" style="height:32px;font-size:12.5px;">${LIMIT_MODES.map((l, i) => `<option value="${i}" ${m.limitMode === i ? 'selected' : ''}>${esc(l)}</option>`).join('')}</select>`)}
        ${kvCtrl('FPS', m.limitMode === 2 || m.limitMode === 3
          ? `<span class="stepper" style="width:100%;justify-content:space-between;"><button data-gm-fps="-1">−</button><span class="val">${m.fps} FPS</span><button data-gm-fps="1">+</button></span>`
          : `<span style="color:${m.limitMode === 1 ? 'var(--text)' : 'var(--muted)'};font-size:13px;">${m.limitMode === 1 ? `${m.fps} FPS (auto)` : '—'}</span>`)}
        ${kvCtrl('Método', `<select class="select" id="gm-m-how" style="height:32px;font-size:12.5px;"><option value="0" ${!useInj ? 'selected' : ''}>Driver</option><option value="1" ${useInj ? 'selected' : ''}>Injeção${prot ? ' (bloqueada)' : ''}</option></select>`)}
        ${kvCtrl('Cadência', useInj
          ? `<select class="select" id="gm-m-pace" style="height:32px;font-size:12.5px;">${PACE_LABELS.map((l, i) => `<option value="${i}" ${m.pace === i ? 'selected' : ''}>${esc(l)}</option>`).join('')}</select>`
          : '<span style="font-size:12.5px;color:var(--muted);">Pelo driver</span>')}
        ${kvCtrl('Upgrade de Swapchain', prot
          ? '<span class="badge warn">Anti-cheat</span>'
          : `<select class="select" id="gm-m-swap" style="height:32px;font-size:12.5px;"><option value="0" ${!m.swapUpgrade ? 'selected' : ''}>Desligado</option><option value="1" ${m.swapUpgrade ? 'selected' : ''}>Flip + Tearing</option></select>`)}
        ${kvCtrl('Limitando', `<select class="select" id="gm-m-real" style="height:32px;font-size:12.5px;"><option value="0" ${!m.limitReal ? 'selected' : ''}>Com geração</option><option value="1" ${m.limitReal ? 'selected' : ''}>FPS real</option></select>`)}
        ${kvCtrl('HDR do Windows ao abrir', `<select class="select" id="gm-m-hdr" style="height:32px;font-size:12.5px;">${HDR_WIN_OPTS.map((l, i) => `<option value="${i}" ${m.hdrWin === i ? 'selected' : ''}>${esc(l)}</option>`).join('')}</select>`)}
        ${kvCtrl('Perfil DLSS', g.hasDlss
          ? `<select class="select" id="gm-m-dlss" style="height:32px;font-size:12.5px;">${DLSS_PRESETS.map((l, i) => `<option value="${i}" ${m.dlss === i ? 'selected' : ''}>${esc(l)}</option>`).join('')}</select>`
          : '<span style="font-size:12.5px;color:var(--muted);">Sem DLSS</span>')}
        ${kvCtrl('Medidor ao abrir', `<select class="select" id="gm-m-show" style="height:32px;font-size:12.5px;">${METER_SHOW_OPTS.map((l, i) => `<option value="${i}" ${m.show === i ? 'selected' : ''}>${esc(l)}</option>`).join('')}</select>`)}
        <div style="display:grid;grid-template-columns:1fr 1fr;gap:8px;margin-top:auto;padding-top:12px;">
          <button class="btn sm" data-go="meter">Abrir na aba Medidor</button>
          <button class="btn sm" id="gm-rst-meter" ${adj ? '' : 'disabled'}>Voltar ao padrão</button>
        </div>
      </div>
    `;
  }

  function renderGameEnergyCard(g) {
    const adj = Boolean(g.energy.power || g.energy.cpuSets !== 0);
    const planName = POWER_PLANS.find((p) => p.id === g.energy.power)?.name || 'Não mudar';
    const cpuName = CPU_SET_LABELS[g.energy.cpuSets] || CPU_SET_LABELS[0];
    return `
      <div class="card" style="display:flex;flex-direction:column;">
        <div class="card-head">
          <div>
            <h2 class="card-title">Energia</h2>
            <div class="card-sub">Plano automático + CPU Sets (sem injeção)</div>
          </div>
          <span class="badge ${adj ? 'warn' : ''}">${adj ? 'ajustado' : 'padrão'}</span>
        </div>
        ${kvCtrl('Plano ao abrir o jogo', `<select class="select" id="gm-e-pow" style="height:32px;font-size:12.5px;">${POWER_PLANS.map((p) => `<option value="${esc(p.id)}" ${g.energy.power === p.id ? 'selected' : ''}>${esc(p.name)}</option>`).join('')}</select>`)}
        ${kvCtrl('Núcleos da CPU', `<select class="select" id="gm-e-cpu" style="height:32px;font-size:12.5px;">${CPU_SET_LABELS.map((l, i) => `<option value="${i}" ${g.energy.cpuSets === i ? 'selected' : ''}>${esc(l)}</option>`).join('')}</select>`)}
        <div style="margin-top:12px;padding:11px 13px;border-radius:9px;background:var(--bg);border:1px solid var(--line);display:flex;flex-direction:column;gap:6px;font-size:12px;color:var(--text2);line-height:1.45;">
          <div><strong style="color:var(--text);">Ao abrir:</strong> ${esc(planName)} · <strong style="color:var(--text);">Preferência de núcleos:</strong> ${esc(cpuName)}</div>
          <div style="color:var(--muted);">Usa <code>SetProcessDefaultCpuSets</code> (preferência suave do Windows, sem injeção e seguro com anti-cheat). Ao fechar o jogo, o plano volta automaticamente ao repouso.</div>
        </div>
        <div style="display:grid;grid-template-columns:1fr 1fr;gap:8px;margin-top:auto;padding-top:12px;">
          <button class="btn sm" data-go="energy">Abrir na aba Energia</button>
          <button class="btn sm" id="gm-rst-energy" ${adj ? '' : 'disabled'}>Voltar ao padrão</button>
        </div>
      </div>
    `;
  }

  function renderGameHdrCard(g) {
    const adj = g.hdr.mode !== 0 || g.hdr.native !== 0;
    const modes = hdrModeOptions(g.hdr.native, g.hdr.mode);
    const natIdx = g.hdr.native === 3 ? 1 : g.hdr.native === 4 ? 2 : 0;
    return `
      <div class="card" style="display:flex;flex-direction:column;">
        <div class="card-head">
          <h2 class="card-title">HDR</h2>
          <span class="badge ${adj ? 'violet' : ''}">${adj ? 'ajustado' : 'padrão'}</span>
        </div>
        ${kvCtrl('Modo', `<select class="select" id="gm-h-mode" style="height:32px;font-size:12.5px;">${modes.map((m) => `<option value="${m.id}" ${g.hdr.mode === m.id ? 'selected' : ''}>${esc(m.long)}</option>`).join('')}</select>`)}
        ${kvCtrl('HDR próprio do jogo', `<select class="select" id="gm-h-nat" style="height:32px;font-size:12.5px;"><option value="0" ${natIdx === 0 ? 'selected' : ''}>Detectar sozinho</option><option value="1" ${natIdx === 1 ? 'selected' : ''}>Tem HDR próprio</option><option value="2" ${natIdx === 2 ? 'selected' : ''}>Não tem HDR próprio</option></select>`)}
        <div style="display:grid;grid-template-columns:1fr 1fr;gap:8px;margin-top:auto;padding-top:12px;">
          <button class="btn sm" data-go="hdr">Abrir na aba HDR</button>
          <button class="btn sm" id="gm-rst-hdr" ${adj ? '' : 'disabled'}>Voltar ao padrão</button>
        </div>
      </div>
    `;
  }

  function renderGameSoundCard(g) {
    const s = g.sound;
    const adj = s.pinned || s.output !== 0 || s.eq !== 0;
    return `
      <div class="card" style="display:flex;flex-direction:column;">
        <div class="card-head">
          <h2 class="card-title">Som</h2>
          <span class="badge ${adj ? 'ok' : ''}">${adj ? 'ajustado' : 'padrão'}</span>
        </div>
        <div class="check-row" id="gm-s-pin" style="padding:6px 0 10px;">
          <span class="chk ${s.pinned ? 'on' : ''}">${s.pinned ? '✓' : ''}</span>
          <span>Guardar o volume deste jogo</span>
        </div>
        ${s.pinned ? `
          <div class="slider-row" style="padding-bottom:8px;">
            <div class="slider-head"><span class="kv-k">Volume</span><span class="slider-val">${s.volume}%</span></div>
            <input class="p-slider" id="gm-s-vol" type="range" min="0" max="100" value="${s.volume}">
          </div>
        ` : ''}
        ${kvCtrl('Saída', `<select class="select" id="gm-s-out" style="height:32px;font-size:12.5px;">${AUDIO_OUTPUTS.map((o, i) => `<option value="${i}" ${s.output === i ? 'selected' : ''}>${esc(o)}</option>`).join('')}</select>`)}
        ${kvCtrl('Equalizador', `<select class="select" id="gm-s-eq" style="height:32px;font-size:12.5px;">${EQ_PROFILES.map((o, i) => `<option value="${i}" ${s.eq === i ? 'selected' : ''}>${esc(o)}</option>`).join('')}</select>`)}
        <div style="display:grid;grid-template-columns:1fr 1fr;gap:8px;margin-top:auto;padding-top:12px;">
          <button class="btn sm" data-toast="Abre na aba Som">Abrir na aba Som</button>
          <button class="btn sm" id="gm-rst-sound" ${adj ? '' : 'disabled'}>Voltar ao padrão</button>
        </div>
      </div>
    `;
  }

  function renderGamePadCard(g) {
    const adj = g.pad.profile !== 0;
    return `
      <div class="card" style="display:flex;flex-direction:column;">
        <div class="card-head">
          <h2 class="card-title">Controle</h2>
          <span class="badge ${adj ? 'cyan' : ''}">${adj ? 'ajustado' : 'padrão'}</span>
        </div>
        ${kvCtrl('Perfil de controle', `<select class="select" id="gm-p-prof" style="height:32px;font-size:12.5px;">${PAD_PROFILES.map((o, i) => `<option value="${i}" ${g.pad.profile === i ? 'selected' : ''}>${esc(o)}</option>`).join('')}</select>`)}
        ${g.pad.others.length ? `<div style="font-size:12px;color:var(--muted);margin-top:8px;">Também nos perfis: ${esc(g.pad.others.join(', '))}</div>` : ''}
        <div style="display:grid;grid-template-columns:1fr 1fr;gap:8px;margin-top:auto;padding-top:12px;">
          <button class="btn sm" data-toast="Abre na aba Controles">Abrir na aba Controles</button>
          <button class="btn sm" id="gm-rst-pad" ${adj ? '' : 'disabled'}>Voltar ao padrão</button>
        </div>
      </div>
    `;
  }

  function renderGameShaderCard(g) {
    return `
      <div class="card" style="display:flex;flex-direction:column;">
        <div class="card-head">
          <h2 class="card-title">Shader</h2>
          <span class="badge ${g.hasShaderProfile ? 'violet' : ''}">${g.hasShaderProfile ? 'ajustado' : 'padrão'}</span>
        </div>
        <div style="font-size:13px;color:var(--text2);line-height:1.45;">
          ${g.hasShaderProfile
            ? 'Este jogo tem perfil de shader, com os filtros e ajustes só dele.'
            : 'Sem perfil de shader. Abrir na aba cria um para este jogo.'}
        </div>
        <div style="display:grid;grid-template-columns:1fr 1fr;gap:8px;margin-top:auto;padding-top:12px;">
          <button class="btn sm" data-go="shaders" data-toast="Abre o perfil de shader na aba Shaders">Abrir na aba Shaders</button>
          <button class="btn sm" id="gm-rst-shader" ${g.hasShaderProfile ? '' : 'disabled'}>Voltar ao padrão</button>
        </div>
      </div>
    `;
  }

  function renderGameFullCard(g) {
    const adj = g.full.auto || g.full.kind !== 0;
    return `
      <div class="card" style="display:flex;flex-direction:column;">
        <div class="card-head">
          <h2 class="card-title">Fullscreenizer</h2>
          <span class="badge ${adj ? 'cyan' : ''}">${adj ? 'ajustado' : 'padrão'}</span>
        </div>
        <div class="check-row" id="gm-f-auto" style="padding:6px 0 8px;">
          <span class="chk ${g.full.auto ? 'on' : ''}">${g.full.auto ? '✓' : ''}</span>
          <span>Tela cheia sem bordas sozinho ao abrir</span>
        </div>
        ${kvCtrl('Tipo de jogo (filtro de upscale)', `<select class="select" id="gm-f-kind" style="height:32px;font-size:12.5px;">${FS_KINDS.map((k, i) => `<option value="${i}" ${g.full.kind === i ? 'selected' : ''}>${esc(k)}</option>`).join('')}</select>`)}
        <div style="display:grid;grid-template-columns:1fr 1fr;gap:8px;margin-top:auto;padding-top:12px;">
          <button class="btn sm" data-go="fullscreen">Abrir na aba Fullscreenizer</button>
          <button class="btn sm" id="gm-rst-full" ${adj ? '' : 'disabled'}>Voltar ao padrão</button>
        </div>
      </div>
    `;
  }

  function renderGameNvidiaCard(g) {
    const has = Boolean(g.nvProfile);
    return `
      <div class="card" style="display:flex;flex-direction:column;">
        <div class="card-head">
          <h2 class="card-title">Driver NVIDIA</h2>
          <span class="badge ${has ? 'ok' : ''}">${has ? 'ajustado' : 'padrão'}</span>
        </div>
        <div style="font-size:13px;color:var(--text2);line-height:1.45;">
          ${has
            ? `Usa o perfil "${esc(g.nvProfile)}" do driver. Os ajustes ficam na aba Driver NVIDIA.`
            : 'Sem perfil no driver: o jogo segue o global.'}
        </div>
        ${!has ? `
          <div style="display:grid;grid-template-columns:1fr 1fr;gap:8px;margin-top:10px;">
            <button class="btn sm" id="gm-nv-new">Criar perfil (segue o global)</button>
            <button class="btn sm" id="gm-nv-copy">Criar com cópia do global</button>
          </div>
        ` : ''}
        <div style="display:grid;grid-template-columns:1fr 1fr;gap:8px;margin-top:auto;padding-top:12px;">
          <button class="btn sm" data-go="nvidia" data-toast="Abre o jogo na aba Driver NVIDIA">Abrir na aba Driver NVIDIA</button>
          <button class="btn sm" id="gm-rst-nv" ${has ? '' : 'disabled'}>Voltar ao padrão</button>
        </div>
      </div>
    `;
  }

  function renderScanModal() {
    const count = st.gamesScanItems.filter((f) => f.on).length;
    return `
      <div class="modal-backdrop" id="gm-scan-bd" style="align-items:center;padding-top:0;">
        <div class="palette-modal" style="width:740px;max-height:86%;display:flex;flex-direction:column;padding:18px 20px;gap:12px;">
          <div>
            <h2 style="margin:0;font-size:17px;font-weight:600;">Jogos encontrados</h2>
            <div style="font-size:12.5px;color:var(--muted);margin-top:3px;">Marque o que é jogo. O nome pode ser trocado, e o exe escolhido é o que os perfis usam.</div>
          </div>
          <div class="pane-body" style="max-height:380px;">
            ${st.gamesScanItems.map((f, i) => `
              <div style="padding:10px 12px;border-radius:10px;background:var(--bg);border:1px solid ${f.on ? 'var(--accent-bd)' : 'var(--line)'};margin-bottom:8px;display:flex;flex-direction:column;gap:8px;">
                <div style="display:grid;grid-template-columns:110px 1fr;gap:10px;align-items:center;">
                  <div class="check-row" data-scan-chk="${i}">
                    <span class="chk ${f.on ? 'on' : ''}">${f.on ? '✓' : ''}</span>
                    <span style="font-weight:600;">É jogo</span>
                  </div>
                  <div class="search-box" style="height:34px;">
                    <input data-scan-name="${i}" type="text" value="${esc(f.name)}" placeholder="Nome do jogo">
                  </div>
                </div>
                <div style="display:grid;grid-template-columns:110px 1fr 1fr;gap:10px;align-items:center;">
                  <span style="font-size:11.5px;color:var(--muted);">Executável</span>
                  <select class="select" data-scan-pick="${i}" style="height:32px;font-size:12px;">
                    ${f.cands.map((c, ci) => `<option value="${ci}" ${f.pick === ci ? 'selected' : ''}>${esc(c)}</option>`).join('')}
                  </select>
                  <div style="min-width:0;">
                    <div style="display:flex;gap:5px;flex-wrap:wrap;">
                      <span class="badge cyan" style="height:19px;font-size:10.5px;">${esc(f.api)}${f.guessed ? ' (provável)' : ''}</span>
                      ${f.emulator ? '<span class="badge violet" style="height:19px;font-size:10.5px;">emulador</span>' : ''}
                      ${f.ac ? `<span class="badge warn" style="height:19px;font-size:10.5px;">${esc(f.ac)}</span>` : ''}
                    </div>
                    <div style="font-size:11px;color:var(--muted);margin-top:3px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(f.why)}</div>
                  </div>
                </div>
              </div>
            `).join('')}
          </div>
          <div style="display:flex;justify-content:flex-end;gap:10px;padding-top:4px;border-top:1px solid var(--line);">
            <button class="btn" id="gm-scan-cancel">Cancelar</button>
            <button class="btn primary" id="gm-scan-ok" ${count === 0 ? 'disabled' : ''}>Pôr ${count} na lista</button>
          </div>
        </div>
      </div>
    `;
  }

  function renderCopyModal(target) {
    const q = st.gamesCopyQuery.trim().toLowerCase();
    const sources = st.games.filter((g) => g.id !== target.id && gameFuncs(g).length > 0 && (!q || g.name.toLowerCase().includes(q)));
    return `
      <div class="modal-backdrop" id="gm-copy-bd" style="align-items:center;padding-top:0;">
        <div class="palette-modal" style="width:520px;max-height:80%;display:flex;flex-direction:column;padding:18px 20px;gap:12px;">
          <div>
            <h2 style="margin:0;font-size:17px;font-weight:600;">Copiar ajustes de…</h2>
            <div style="font-size:12px;color:var(--muted);margin-top:3px;">Medidor, Energia, HDR, Som, Controle, Shader e Fullscreenizer. Driver NVIDIA não é copiado.</div>
          </div>
          <div class="search-box">
            <span style="color:var(--muted);">⌕</span>
            <input id="gm-copy-q" type="text" value="${esc(st.gamesCopyQuery)}" placeholder="Buscar jogo…">
          </div>
          <div class="pane-body" style="max-height:280px;">
            ${sources.length === 0 ? '<div style="padding:16px 6px;color:var(--muted);font-size:13px;">Nenhum jogo com esse nome.</div>' : sources.map((s) => `
              <div class="list-item" data-gm-copy-from="${s.id}" style="background:var(--bg);border-color:var(--line);">
                <span class="app-ico sm">${esc(s.ico)}</span>
                <span style="flex:1;font-size:13.5px;font-weight:500;">${esc(s.name)}</span>
                <span style="font-size:11.5px;color:var(--muted);">${esc(gameFuncs(s).map((p) => p[0]).slice(0, 4).join(' · '))}</span>
              </div>
            `).join('')}
          </div>
          <div style="display:flex;justify-content:flex-end;">
            <button class="btn" id="gm-copy-cancel">Cancelar</button>
          </div>
        </div>
      </div>
    `;
  }

  function bindGames(el, ctx) {
    el.querySelectorAll('[data-gm-tab]').forEach((b) => b.addEventListener('click', () => { st.gamesTab = +b.dataset.gmTab; ctx.rerender(); }));
    el.querySelector('#gm-search')?.addEventListener('input', (e) => { st.gamesQuery = e.target.value; ctx.rerenderKeepFocus('#gm-search'); });
    el.querySelector('#gm-sort')?.addEventListener('change', (e) => { st.gamesSort = +e.target.value; ctx.rerender(); });
    el.querySelector('#gm-fresh-ok')?.addEventListener('click', () => { st.gamesFresh = 0; ctx.rerender(); });
    el.querySelector('#gm-open-scan')?.addEventListener('click', () => { st.gamesScanOpen = true; ctx.rerender(); });
    el.querySelectorAll('[data-gm-open]').forEach((n) => n.addEventListener('click', () => { st.gamesOpenId = n.dataset.gmOpen; st.gamesDetailTab = 'all'; st.gamesConfirmAdv = false; ctx.rerender(); }));
    el.querySelector('#gm-back')?.addEventListener('click', () => { st.gamesOpenId = null; ctx.rerender(); });
    el.querySelectorAll('[data-gm-dtab]').forEach((b) => b.addEventListener('click', () => { st.gamesDetailTab = b.dataset.gmDtab; ctx.rerender(); }));
    el.querySelector('#gm-open-copy')?.addEventListener('click', () => { st.gamesCopyOpen = true; st.gamesCopyQuery = ''; ctx.rerender(); });

    const g = st.gamesOpenId ? st.games.find((x) => x.id === st.gamesOpenId) : null;
    if (g) {
      el.querySelector('#gm-ask-ai')?.addEventListener('click', () => {
        g.ai = { status: 'done', exe: g.exe, api: g.api || 'DX12', ac: g.ac || '', hdr: true };
        ctx.toast('Consulta à PCGamingWiki concluída');
        ctx.rerender();
      });
      el.querySelector('#gm-ai-accept')?.addEventListener('click', () => {
        if (g.ai?.hdr) g.hdr.native = 3;
        g.ai = null;
        ctx.toast('Sugestão da IA aplicada ao perfil do jogo');
        ctx.rerender();
      });
      el.querySelector('#gm-ai-discard')?.addEventListener('click', () => { g.ai = null; ctx.rerender(); });

      // Engine card
      if (g.engine) {
        el.querySelector('#gm-eng-api')?.addEventListener('change', (e) => { g.engine.launchArg = e.target.value; ctx.rerender(); });
        el.querySelector('#gm-eng-pool')?.addEventListener('change', (e) => { g.engine.poolIdx = +e.target.value; ctx.toast('Engine.ini atualizado no diário reversível'); ctx.rerender(); });
        el.querySelector('#gm-eng-tear')?.addEventListener('change', (e) => { g.engine.allowTearing = e.target.value === '1'; ctx.rerender(); });
        el.querySelector('#gm-eng-adv')?.addEventListener('change', (e) => {
          const v = +e.target.value;
          if (v === 0) { g.engine.advIdx = 0; st.gamesConfirmAdv = false; }
          else { st.gamesPendingAdv = v; st.gamesConfirmAdv = true; }
          ctx.rerender();
        });
        el.querySelector('#gm-adv-no')?.addEventListener('click', () => { st.gamesConfirmAdv = false; ctx.rerender(); });
        el.querySelector('#gm-adv-yes')?.addEventListener('click', () => { g.engine.advIdx = st.gamesPendingAdv || 1; st.gamesConfirmAdv = false; ctx.toast('Ajuste avançado gravado no diário'); ctx.rerender(); });
        el.querySelector('#gm-eng-gc')?.addEventListener('change', (e) => { g.engine.gcIdx = +e.target.value; ctx.rerender(); });
        el.querySelector('#gm-eng-gfx')?.addEventListener('change', (e) => { g.engine.gfxIdx = +e.target.value; ctx.rerender(); });
        el.querySelector('#gm-eng-wrk')?.addEventListener('change', (e) => { g.engine.workersIdx = +e.target.value; ctx.rerender(); });
        el.querySelector('#gm-eng-50hz')?.addEventListener('click', () => { g.meter.limitMode = 2; g.meter.fps = 100; ctx.toast('Limite ajustado para 100 FPS (múltiplo de 50 Hz)'); ctx.rerender(); });
        el.querySelector('#gm-dxvk-dl')?.addEventListener('click', () => { g.engine.dxvkState = 'cached'; ctx.toast('DXVK-GPLAsync pronto em cache'); ctx.rerender(); });
        el.querySelector('#gm-dxvk-in')?.addEventListener('click', () => { g.engine.dxvkState = 'installed'; ctx.toast('DXVK-GPLAsync instalado (SHA-256 salvo no diário)'); ctx.rerender(); });
        el.querySelector('#gm-dxvk-rm')?.addEventListener('click', () => { g.engine.dxvkState = 'cached'; ctx.toast('DXVK removido da pasta do jogo'); ctx.rerender(); });
        el.querySelector('#gm-eng-clean')?.addEventListener('click', () => { g.engine.placebos = 0; ctx.toast('Placebos removidos do Engine.ini'); ctx.rerender(); });
        el.querySelector('#gm-eng-reset')?.addEventListener('click', () => {
          g.engine.launchArg = ''; g.engine.poolIdx = 0; g.engine.allowTearing = false; g.engine.advIdx = 0;
          g.engine.gcIdx = 0; g.engine.gfxIdx = 0; g.engine.workersIdx = 0;
          if (g.engine.dxvkState === 'installed') g.engine.dxvkState = 'cached';
          ctx.toast('Ajustes de engine desfeitos pelo diário');
          ctx.rerender();
        });
      }

      // Medidor card
      el.querySelector('#gm-m-lim')?.addEventListener('change', (e) => { g.meter.limitMode = +e.target.value; if (g.meter.limitMode > 0 && !g.meter.fps) g.meter.fps = 116; ctx.rerender(); });
      el.querySelectorAll('[data-gm-fps]').forEach((b) => b.addEventListener('click', () => { g.meter.fps = Math.max(20, Math.min(1023, g.meter.fps + Number(b.dataset.gmFps))); ctx.rerender(); }));
      el.querySelector('#gm-m-how')?.addEventListener('change', (e) => {
        if (e.target.value === '1' && g.ac) { ctx.toast('Injeção bloqueada: anti-cheat detectado.'); ctx.rerender(); return; }
        g.meter.inject = e.target.value === '1'; ctx.rerender();
      });
      el.querySelector('#gm-m-pace')?.addEventListener('change', (e) => { g.meter.pace = +e.target.value; ctx.rerender(); });
      el.querySelector('#gm-m-swap')?.addEventListener('change', (e) => { g.meter.swapUpgrade = e.target.value === '1'; ctx.rerender(); });
      el.querySelector('#gm-m-real')?.addEventListener('change', (e) => { g.meter.limitReal = e.target.value === '1'; ctx.rerender(); });
      el.querySelector('#gm-m-hdr')?.addEventListener('change', (e) => { g.meter.hdrWin = +e.target.value; ctx.rerender(); });
      el.querySelector('#gm-m-dlss')?.addEventListener('change', (e) => { g.meter.dlss = +e.target.value; ctx.rerender(); });
      el.querySelector('#gm-m-show')?.addEventListener('change', (e) => { g.meter.show = +e.target.value; ctx.rerender(); });
      el.querySelector('#gm-rst-meter')?.addEventListener('click', () => { g.meter = { limitMode: 0, fps: 0, inject: false, pace: 0, swapUpgrade: false, limitReal: false, hdrWin: 0, dlss: 0, show: 0 }; ctx.rerender(); });

      // Energia / HDR / Som / Controle / Shader / Full / NVIDIA
      el.querySelector('#gm-e-pow')?.addEventListener('change', (e) => { g.energy.power = e.target.value; ctx.rerender(); });
      el.querySelector('#gm-e-cpu')?.addEventListener('change', (e) => { g.energy.cpuSets = +e.target.value; ctx.rerender(); });
      el.querySelector('#gm-rst-energy')?.addEventListener('click', () => { g.energy = { power: '', cpuSets: 0 }; ctx.rerender(); });
      el.querySelector('#gm-h-mode')?.addEventListener('change', (e) => { g.hdr.mode = +e.target.value; ctx.rerender(); });
      el.querySelector('#gm-h-nat')?.addEventListener('change', (e) => { g.hdr.native = [0, 3, 4][+e.target.value]; ctx.rerender(); });
      el.querySelector('#gm-rst-hdr')?.addEventListener('click', () => { g.hdr = { mode: 0, native: 0 }; ctx.rerender(); });
      el.querySelector('#gm-s-pin')?.addEventListener('click', () => { g.sound.pinned = !g.sound.pinned; ctx.rerender(); });
      el.querySelector('#gm-s-vol')?.addEventListener('input', (e) => { g.sound.volume = +e.target.value; ctx.rerender(); });
      el.querySelector('#gm-s-out')?.addEventListener('change', (e) => { g.sound.output = +e.target.value; ctx.rerender(); });
      el.querySelector('#gm-s-eq')?.addEventListener('change', (e) => { g.sound.eq = +e.target.value; ctx.rerender(); });
      el.querySelector('#gm-rst-sound')?.addEventListener('click', () => { g.sound = { pinned: false, volume: 100, output: 0, eq: 0 }; ctx.rerender(); });
      el.querySelector('#gm-p-prof')?.addEventListener('change', (e) => { g.pad.profile = +e.target.value; ctx.rerender(); });
      el.querySelector('#gm-rst-pad')?.addEventListener('click', () => { g.pad.profile = 0; ctx.rerender(); });
      el.querySelector('#gm-rst-shader')?.addEventListener('click', () => { g.hasShaderProfile = false; ctx.toast('Perfil de shader deste jogo apagado'); ctx.rerender(); });
      el.querySelector('#gm-f-auto')?.addEventListener('click', () => { g.full.auto = !g.full.auto; ctx.rerender(); });
      el.querySelector('#gm-f-kind')?.addEventListener('change', (e) => { g.full.kind = +e.target.value; ctx.rerender(); });
      el.querySelector('#gm-rst-full')?.addEventListener('click', () => { g.full = { auto: false, kind: 0 }; ctx.rerender(); });
      el.querySelector('#gm-nv-new')?.addEventListener('click', () => { g.nvProfile = g.name; ctx.toast('Perfil criado no driver NVIDIA'); ctx.rerender(); });
      el.querySelector('#gm-nv-copy')?.addEventListener('click', () => { g.nvProfile = g.name; ctx.toast('Perfil criado com cópia do global'); ctx.rerender(); });
      el.querySelector('#gm-rst-nv')?.addEventListener('click', () => { g.nvProfile = ''; ctx.toast('Driver do jogo restaurado (backup salvo antes)'); ctx.rerender(); });
    }

    // Modal Escanear pasta
    el.querySelector('#gm-scan-bd')?.addEventListener('click', (e) => { if (e.target.id === 'gm-scan-bd') { st.gamesScanOpen = false; ctx.rerender(); } });
    el.querySelector('#gm-scan-cancel')?.addEventListener('click', () => { st.gamesScanOpen = false; ctx.rerender(); });
    el.querySelector('#gm-scan-ok')?.addEventListener('click', () => { st.gamesScanOpen = false; st.gamesTab = 1; ctx.toast('Jogos selecionados adicionados à lista'); ctx.rerender(); });
    el.querySelectorAll('[data-scan-chk]').forEach((n) => n.addEventListener('click', () => { const it = st.gamesScanItems[+n.dataset.scanChk]; it.on = !it.on; ctx.rerender(); }));
    el.querySelectorAll('[data-scan-pick]').forEach((s) => s.addEventListener('change', (e) => { st.gamesScanItems[+s.dataset.scanPick].pick = +e.target.value; }));
    el.querySelectorAll('[data-scan-name]').forEach((inp) => inp.addEventListener('input', (e) => { st.gamesScanItems[+inp.dataset.scanName].name = e.target.value; }));

    // Modal Copiar ajustes de
    el.querySelector('#gm-copy-bd')?.addEventListener('click', (e) => { if (e.target.id === 'gm-copy-bd') { st.gamesCopyOpen = false; ctx.rerender(); } });
    el.querySelector('#gm-copy-cancel')?.addEventListener('click', () => { st.gamesCopyOpen = false; ctx.rerender(); });
    el.querySelector('#gm-copy-q')?.addEventListener('input', (e) => { st.gamesCopyQuery = e.target.value; ctx.rerenderKeepFocus('#gm-copy-q'); });
    el.querySelectorAll('[data-gm-copy-from]').forEach((n) => n.addEventListener('click', () => {
      const src = st.games.find((x) => x.id === n.dataset.gmCopyFrom);
      st.gamesCopyOpen = false;
      ctx.toast(`Ajustes de ${src?.name || 'jogo'} copiados`);
      ctx.rerender();
    }));
  }

  // ==================== 2. MEDIDOR ====================
  const screenMeter = {
    id: 'meter',
    navPage: 'Meter',
    label: '2. Medidor',
    rustFile: 'src/pages/meter.rs',
    states: [
      { id: 'general', label: 'Geral & Sobreposição', apply: () => { st.meterTab = 'general'; st.meterPawnio = 'installed'; st.meterActiveSession = 'Cyberpunk2077.exe'; st.meterGamesEmpty = false; } },
      { id: 'limiter', label: 'Limitador 2.0 & Jogos', apply: () => { st.meterTab = 'limiter'; st.meterShowIdle = false; st.meterGamesEmpty = false; } },
      { id: 'radar', label: 'Radar & Registros (Gravando)', apply: () => { st.meterTab = 'radar'; st.meterRecording = true; st.meterActiveSession = 'Cyberpunk2077.exe'; } },
      { id: 'nopawn', label: 'Sem PawnIO / Lista vazia', apply: () => { st.meterTab = 'general'; st.meterPawnio = 'missing'; st.meterActiveSession = ''; st.meterGamesEmpty = true; } },
    ],
    audit: [
      'Cabeçalho: <code>Medidor</code> + status ao vivo (jogo em execução, <code>HDR automático</code>, <code>PawnIO: Instalado/Não instalado</code>) + botão <code>Restaurar padrão</code> (preserva lista de jogos)',
      'Aba <code>Geral &amp; Sobreposição</code>: <code>HDR automático</code> (<code>Desligado</code> / <code>Só na lista</code> / <code>Todos</code>) com nota explicativa, 3 atalhos globais (<code>Mostrar compacto</code>, <code>Mostrar completo</code>, <code>Esconder tudo</code>), opacidades <code>20%–100%</code> (passo 4%), posições (<code>Superior esquerdo/centro/direito</code> e <code>Lado direito/esquerdo</code>) e prévia fiel da barra compacta',
      '16 switches pílula de <code>O que aparece no completo</code> (agrupados em 4 blocos temáticos) + 4 switches de <code>A mais na barra compacta</code> (<code>RAM</code>, <code>Temperatura da CPU</code>, <code>Temperatura da GPU</code>, <code>Plano de energia</code>) + faixa de status/instalação do <code>PawnIO</code>',
      'Aba <code>Limitador 2.0 &amp; Jogos</code>: cartão <code>Limitador durante o jogo</code> com badges (<code>Anti-cheat</code>, <code>Injeção</code>, <code>Dinâmico</code>, <code>Ativo</code>), 4 atalhos ao vivo, switch <code>Mexer no medidor completo só depois do atalho</code>, explicação de <code>Guarda FG → Reflex</code> e piso anti-flicker VRR/OLED',
      'Lista de jogos por perfil: seletor <code>Tirar da lista sem abrir há</code> (<code>Nunca tirar</code> a <code>90 dias</code>), faixa de parados (<code>Mostrar todos</code> / <code>Esconder parados</code>), botão <code>Adicionar</code>, e todos os controles por jogo (<code>Energia</code>, <code>Auto HDR</code>, <code>Limitador</code> Desligado/Auto/Manual/Dinâmico, stepper <code>FPS</code>, <code>Método</code> Driver/Injeção com bloqueio anti-cheat, <code>Cadência</code> Async/Front-Edge/Reflex/Latent Sync, <code>Limitando</code> Com geração/FPS real, <code>HDR</code>, <code>Perfil DLSS</code>, switches de <code>Upgrade Swapchain</code> Flip+Tearing e <code>CPU Sets</code> com seleção CCD 0 / CCD 1 e remoção <code>×</code>)',
      'Aba <code>Radar &amp; Registros</code>: gravação de dados (minutos <code>0</code> = sem limite, atalho <code>Ligar e desligar</code>, <code>Iniciar/Parar</code>, <code>Abrir pasta</code>, switch <code>Começar sozinho quando um jogo abrir</code>) + <code>Radar determinístico de engasgos</code> (últimos 60 s, linha de frame time, quedas iFlip, causas correlacionadas de <code>stutter.rs</code>)',
    ],
    render() {
      const visibleGames = st.meterGamesEmpty ? [] : st.meterGames.filter((g) => st.meterShowIdle || !g.idle);
      const hiddenIdle = st.meterGamesEmpty ? 0 : st.meterGames.length - visibleGames.length;
      const acAny = visibleGames.some((g) => g.ac);
      const dynAny = visibleGames.some((g) => g.limitMode === 3);
      const injAny = visibleGames.some((g) => !g.ac && g.inject && g.limitMode !== 0);

      return `
        <div class="page-head">
          <div>
            <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
              <h1 class="page-title">Medidor</h1>
              ${st.meterActiveSession ? `<span class="badge cyan"><span class="dot"></span>${esc(st.meterActiveSession.replace(/\.exe$/i, ''))}</span>` : ''}
              <span class="badge ${st.meterHdrAuto !== 0 ? 'violet' : ''}">${st.meterHdrAuto !== 0 ? 'HDR automático' : 'HDR desligado'}</span>
              <span class="badge ${st.meterPawnio === 'installed' ? 'ok' : 'warn'}">PawnIO: ${st.meterPawnio === 'installed' ? 'Instalado' : st.meterPawnio === 'downloading' ? 'Baixando' : 'Não instalado'}</span>
            </div>
            <p class="page-sub">Leitor de performance, Limitador 2.0, Reflex, Guarda FG e HDR automático por jogo.</p>
          </div>
          <div class="head-actions">
            <button class="btn" data-toast="Volta atalhos, opacidade, itens e regras ao padrão. A lista de jogos continua salva.">Restaurar padrão</button>
          </div>
        </div>

        <div class="tabs">
          <button class="tab-btn ${st.meterTab === 'general' ? 'active' : ''}" data-mt-tab="general">Geral &amp; Sobreposição</button>
          <button class="tab-btn ${st.meterTab === 'limiter' ? 'active' : ''}" data-mt-tab="limiter">Limitador 2.0 &amp; Jogos <span class="badge cyan" style="height:18px;font-size:10.5px;">${visibleGames.length}</span></button>
          <button class="tab-btn ${st.meterTab === 'radar' ? 'active' : ''}" data-mt-tab="radar">Radar &amp; Registros ${st.meterRecording ? '<span class="badge rec" style="height:18px;font-size:10.5px;">● REC</span>' : ''}</button>
        </div>

        ${st.meterTab === 'general' ? renderMeterGeneral() : st.meterTab === 'limiter' ? renderMeterLimiter(visibleGames, hiddenIdle, acAny, dynAny, injAny) : renderMeterRadar()}
      `;
    },
    bind(el, ctx) {
      bindMeter(el, ctx);
    },
  };

  function renderMeterGeneral() {
    const pawnOk = st.meterPawnio === 'installed';
    const pawnDl = st.meterPawnio === 'downloading';
    return `
      <div class="card active-cyan" style="display:flex;flex-direction:column;gap:14px;">
        <div class="card-head" style="margin-bottom:0;">
          <div>
            <h2 class="card-title">Geral</h2>
            <div class="card-sub">Atalhos globais, posição, opacidade e regra do HDR automático</div>
          </div>
          <div style="display:flex;align-items:center;gap:8px;padding:6px 12px;border-radius:8px;background:rgba(15,18,23,${(st.meterOpCompact / 100).toFixed(2)});border:1px solid var(--border);font-size:12px;">
            <span style="color:var(--accent);font-weight:700;">116 FPS</span>
            <span style="color:var(--muted);">8,6 ms</span>
            <span style="color:var(--text2);">GPU 88%${st.meterCompactItems[2] ? ' 66°C' : ''}</span>
            <span style="color:var(--text2);">CPU 42%${st.meterCompactItems[1] ? ' 58°C' : ''}</span>
            ${st.meterCompactItems[0] ? '<span style="color:var(--text2);">18,4 GB</span>' : ''}
            ${st.meterCompactItems[3] ? '<span class="badge warn" style="height:18px;font-size:10px;">Prisma Jogo</span>' : ''}
          </div>
        </div>

        <div class="grid-3">
          <div style="display:flex;flex-direction:column;gap:10px;">
            <div>
              <div style="font-size:12px;color:var(--text2);margin-bottom:5px;">HDR automático</div>
              <select class="select" id="mt-hdr-auto">
                <option value="0" ${st.meterHdrAuto === 0 ? 'selected' : ''}>Desligado</option>
                <option value="1" ${st.meterHdrAuto === 1 ? 'selected' : ''}>Só na lista</option>
                <option value="2" ${st.meterHdrAuto === 2 ? 'selected' : ''}>Todos</option>
              </select>
            </div>
            <div style="font-size:12px;color:var(--muted);line-height:1.45;">
              Liga o HDR do Windows quando o jogo abre e desliga quando ele fecha. Se o HDR já estava ligado, ele continua ligado. Em Todos, vale para todo jogo reconhecido pelo Energia.
            </div>
            <div>
              <div style="font-size:12px;color:var(--text2);margin-bottom:5px;">Posição do compacto</div>
              <select class="select" id="mt-pos-c">
                <option value="0" ${st.meterPosCompact === 0 ? 'selected' : ''}>Superior esquerdo</option>
                <option value="1" ${st.meterPosCompact === 1 ? 'selected' : ''}>Superior centro</option>
                <option value="2" ${st.meterPosCompact === 2 ? 'selected' : ''}>Superior direito</option>
              </select>
            </div>
          </div>

          <div style="display:flex;flex-direction:column;gap:10px;">
            <div>
              <div style="font-size:12px;color:var(--text2);margin-bottom:5px;">Mostrar compacto</div>
              <div class="hotkey-box" style="width:100%;" data-toast="Pressione o novo atalho para Mostrar compacto"><span>${esc(st.meterHkCompact)}</span><span style="font-size:11px;color:var(--muted);">Alterar</span></div>
            </div>
            <div>
              <div style="font-size:12px;color:var(--text2);margin-bottom:5px;">Mostrar completo</div>
              <div class="hotkey-box" style="width:100%;" data-toast="Pressione o novo atalho para Mostrar completo"><span>${esc(st.meterHkFull)}</span><span style="font-size:11px;color:var(--muted);">Alterar</span></div>
            </div>
            <div>
              <div style="font-size:12px;color:var(--text2);margin-bottom:5px;">Esconder tudo</div>
              <div class="hotkey-box" style="width:100%;" data-toast="Pressione o novo atalho para Esconder tudo"><span>${esc(st.meterHkOff)}</span><span style="font-size:11px;color:var(--muted);">Alterar</span></div>
            </div>
          </div>

          <div style="display:flex;flex-direction:column;gap:10px;">
            <div>
              <div style="font-size:12px;color:var(--text2);margin-bottom:5px;">Opacidade do compacto</div>
              <span class="stepper" style="width:100%;justify-content:space-between;">
                <button data-mt-op="compact,-4">−</button>
                <span class="val">${st.meterOpCompact}%</span>
                <button data-mt-op="compact,4">+</button>
              </span>
            </div>
            <div>
              <div style="font-size:12px;color:var(--text2);margin-bottom:5px;">Opacidade do completo</div>
              <span class="stepper" style="width:100%;justify-content:space-between;">
                <button data-mt-op="full,-4">−</button>
                <span class="val">${st.meterOpFull}%</span>
                <button data-mt-op="full,4">+</button>
              </span>
            </div>
            <div>
              <div style="font-size:12px;color:var(--text2);margin-bottom:5px;">Posição do completo</div>
              <select class="select" id="mt-pos-f">
                <option value="0" ${st.meterPosFull === 0 ? 'selected' : ''}>Lado direito</option>
                <option value="1" ${st.meterPosFull === 1 ? 'selected' : ''}>Lado esquerdo</option>
              </select>
            </div>
          </div>
        </div>
      </div>

      <div class="card" style="display:flex;flex-direction:column;gap:12px;">
        <div class="card-head" style="margin-bottom:0;">
          <div>
            <h2 class="card-title">O que aparece no completo</h2>
            <div class="card-sub">Fica em uma coluna. A segunda só abre se não couber na tela.</div>
          </div>
          <span class="badge">${st.meterItems.filter(Boolean).length} / ${METER_ITEMS.length} ativos</span>
        </div>

        <div class="grid-2" style="gap:10px 14px;">
          ${[
            ['Quadros & Cadência', [0, 1, 2, 3]],
            ['Imagem & Recursos', [4, 5, 6, 7]],
            ['Hardware ao vivo', [8, 9, 10, 11]],
            ['Sessão & Sistema', [12, 13, 14, 15]],
          ].map(([grp, idxs]) => `
            <div style="padding:10px 12px;border-radius:10px;background:var(--bg);border:1px solid var(--line);display:flex;flex-direction:column;gap:6px;">
              <div style="font-size:11px;font-weight:700;text-transform:uppercase;letter-spacing:0.05em;color:var(--muted);padding:0 2px 3px;border-bottom:1px solid var(--line);">${esc(grp)}</div>
              ${idxs.map((i) => `
                <div class="switch-tile ${st.meterItems[i] ? 'on' : ''}" data-mt-item="${i}" style="padding:7px 10px;border-radius:8px;background:var(--card);">
                  <span style="font-size:13px;font-weight:500;color:${st.meterItems[i] ? 'var(--text)' : 'var(--text2)'};">${esc(METER_ITEMS[i])}</span>
                  <span class="switch ${st.meterItems[i] ? 'on' : ''}"></span>
                </div>
              `).join('')}
            </div>
          `).join('')}
        </div>

        <div style="padding-top:10px;border-top:1px solid var(--line);">
          <div style="font-size:12.5px;font-weight:600;color:var(--text2);margin-bottom:8px;">A mais na barra compacta</div>
          <div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(195px,1fr));gap:8px 10px;">
            ${METER_COMPACT_ITEMS.map((name, i) => `
              <div class="switch-tile ${st.meterCompactItems[i] ? 'on' : ''}" data-mt-citem="${i}" style="padding:9px 12px;border-radius:9px;background:var(--bg);">
                <span style="font-size:12.5px;font-weight:500;color:${st.meterCompactItems[i] ? 'var(--text)' : 'var(--text2)'};">${esc(name)}</span>
                <span class="switch ${st.meterCompactItems[i] ? 'on' : ''}"></span>
              </div>
            `).join('')}
          </div>
        </div>

        <div style="padding:10px 12px;border-radius:9px;background:var(--bg);border:1px solid ${pawnOk ? 'var(--ok-bd)' : 'var(--warn-bd)'};display:flex;align-items:center;justify-content:space-between;gap:12px;">
          <div style="display:flex;align-items:center;gap:10px;min-width:0;">
            <span class="badge ${pawnOk ? 'ok' : pawnDl ? 'cyan' : 'warn'}">${pawnOk ? 'Instalado' : pawnDl ? 'Baixando' : 'Não instalado'}</span>
            <span style="font-size:12.5px;color:var(--text2);">
              ${pawnOk
                ? 'Temperatura da CPU pelo PawnIO, um driver gratuito e aberto. Instalado.'
                : pawnDl
                ? 'Baixando o instalador oficial do PawnIO…'
                : 'A temperatura da CPU precisa do PawnIO, um driver gratuito e aberto, assinado pela Microsoft. O Prisma baixa o instalador oficial e confere a assinatura.'}
            </span>
          </div>
          ${!pawnOk && !pawnDl ? '<button class="btn sm primary" id="mt-install-pawn">Instalar PawnIO</button>' : ''}
        </div>
      </div>
    `;
  }

  function renderMeterLimiter(visibleGames, hiddenIdle, acAny, dynAny, injAny) {
    const activeAny = visibleGames.some((g) => g.limitMode !== 0);
    return `
      <div class="card active-cyan" style="display:flex;flex-direction:column;gap:11px;">
        <div class="card-head" style="margin-bottom:0;">
          <div>
            <h2 class="card-title">Limitador durante o jogo</h2>
            <div class="card-sub">Com o jogo aberto, estes atalhos mudam o limite dele, e o medidor completo mostra o resultado.</div>
          </div>
          <div style="display:flex;gap:6px;flex-wrap:wrap;">
            ${acAny ? '<span class="badge warn">Anti-cheat</span>' : ''}
            ${injAny ? '<span class="badge cyan">Injeção</span>' : ''}
            ${dynAny ? '<span class="badge violet">Dinâmico</span>' : ''}
            <span class="badge ${activeAny ? 'ok' : ''}">${activeAny ? 'Ativo' : 'Desligado'}</span>
          </div>
        </div>

        <div style="display:grid;grid-template-columns:repeat(4,1fr);gap:10px;">
          ${[
            ['Controles no medidor', st.meterHkKeys],
            ['Trocar o modo', st.meterHkLimitToggle],
            ['Aumentar o limite', st.meterHkLimitUp],
            ['Diminuir o limite', st.meterHkLimitDown],
          ].map(([lbl, hk]) => `
            <div>
              <div style="font-size:12px;color:var(--text2);margin-bottom:4px;">${esc(lbl)}</div>
              <div class="hotkey-box" style="width:100%;" data-toast="Alterar atalho: ${esc(lbl)}"><span>${esc(hk)}</span></div>
            </div>
          `).join('')}
        </div>

        <div style="display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap;padding-top:8px;border-top:1px solid var(--line);">
          <div class="switch-tile ${st.meterNeedKey ? 'on' : ''}" id="mt-needkey" style="padding:8px 12px;border-radius:9px;background:var(--bg);flex:1;min-width:280px;">
            <span style="font-size:13px;font-weight:500;">Mexer no medidor completo só depois do atalho Controles no medidor</span>
            <span class="switch ${st.meterNeedKey ? 'on' : ''}"></span>
          </div>
          <span style="font-size:12px;color:var(--muted);">Guarda FG: delega para Reflex · Piso VRR/OLED Dinâmico: ≥ 60 FPS em 100+ Hz</span>
        </div>
      </div>

      <div class="card" style="display:flex;flex-direction:column;gap:10px;">
        <div class="card-head" style="margin-bottom:0;">
          <div>
            <h2 class="card-title">Jogos</h2>
            <div class="card-sub">A injeção muda o limite na hora. Se falhar ou houver anti-cheat, vai para o driver e vale ao reabrir.</div>
          </div>
          <div style="display:flex;align-items:center;gap:10px;">
            <span style="font-size:12.5px;color:var(--text2);">Tirar da lista sem abrir há</span>
            <select class="select" id="mt-hide-days" style="width:130px;height:32px;font-size:12.5px;">
              ${[0, 7, 14, 30, 60, 90].map((d) => `<option value="${d}" ${st.meterHideDays === d ? 'selected' : ''}>${d === 0 ? 'Nunca tirar' : `${d} dias`}</option>`).join('')}
            </select>
            <button class="btn sm primary" data-toast="Abre o seletor para adicionar um jogo à lista do Medidor">+ Adicionar</button>
          </div>
        </div>

        ${(hiddenIdle > 0 || (st.meterShowIdle && st.meterHideDays > 0)) ? `
          <div style="display:flex;align-items:center;justify-content:space-between;padding:7px 11px;border-radius:8px;background:var(--bg);border:1px solid var(--line);font-size:12.5px;color:var(--muted);">
            <span>${st.meterShowIdle ? 'Mostrando também os jogos parados.' : `Fora da lista por falta de uso: ${hiddenIdle}. Voltam ao abrir.`}</span>
            <button class="btn sm" id="mt-toggle-idle">${st.meterShowIdle ? 'Esconder parados' : 'Mostrar todos'}</button>
          </div>
        ` : ''}

        ${visibleGames.length === 0 ? `
          <div style="padding:20px 6px;color:var(--muted);font-size:13px;">Nenhum jogo ainda. Use Adicionar.</div>
        ` : visibleGames.map((g) => {
          const idx = st.meterGames.indexOf(g);
          const useInj = !g.ac && g.inject && !g.injectOff;
          const badge = g.ac ? ['Anti-cheat', 'warn']
            : g.injectOff ? ['Driver (fallback)', 'warn']
            : useInj && g.limitMode !== 0 ? ['Injeção', 'cyan']
            : g.limitMode !== 0 ? ['Ativo', 'ok']
            : ['Desligado', ''];
          return `
            <div style="padding:12px 14px;border-radius:10px;background:var(--bg);border:1px solid ${g.ac ? 'var(--warn-bd)' : useInj ? 'var(--accent-bd)' : 'var(--line)'};display:flex;flex-direction:column;gap:10px;">
              <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;">
                <div style="display:flex;align-items:center;gap:10px;min-width:0;">
                  <span class="app-ico sm">${esc(g.ico)}</span>
                  <strong style="font-size:14px;">${esc(g.name)}</strong>
                  <span class="badge ${badge[1]}">${badge[0]}</span>
                  ${g.limitMode === 3 ? '<span class="badge violet">Dinâmico</span>' : ''}
                  ${g.swapUpgrade && !g.ac ? '<span class="badge cyan">Flip + Tearing</span>' : ''}
                  ${g.fgGuard ? `<span class="badge ok">${esc(g.fgGuard)}</span>` : ''}
                  <span style="font-size:12px;color:var(--muted);">
                    ${g.ac ? 'Anti-cheat detectado' : g.injectOff ? 'Limite pelo driver: a injeção falhou' : 'Nenhum anti-cheat detectado'}
                  </span>
                </div>
                <button class="btn sm" style="width:28px;height:28px;padding:0;" data-mt-rm="${idx}" title="Remover da lista">×</button>
              </div>

              <div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(145px,1fr));gap:8px 10px;">
                <div>
                  <div style="font-size:11px;color:var(--muted);margin-bottom:3px;">Energia</div>
                  <select class="select" data-mt-g="${idx},power" style="height:31px;font-size:12px;">
                    ${POWER_PLANS.map((p) => `<option value="${esc(p.id)}" ${g.power === p.id ? 'selected' : ''}>${esc(p.name)}</option>`).join('')}
                  </select>
                </div>
                <div>
                  <div style="font-size:11px;color:var(--muted);margin-bottom:3px;">Auto HDR</div>
                  <select class="select" data-mt-g="${idx},autoHdr" style="height:31px;font-size:12px;">
                    ${AUTOHDR_MODES.map((m) => `<option value="${m.id}" ${g.autoHdr === m.id ? 'selected' : ''}>${esc(m.short)}</option>`).join('')}
                  </select>
                </div>
                <div>
                  <div style="font-size:11px;color:var(--muted);margin-bottom:3px;">Limitador</div>
                  <select class="select" data-mt-g="${idx},limitMode" style="height:31px;font-size:12px;">
                    ${LIMIT_MODES.map((l, i) => `<option value="${i}" ${g.limitMode === i ? 'selected' : ''}>${esc(l)}</option>`).join('')}
                  </select>
                </div>
                <div>
                  <div style="font-size:11px;color:var(--muted);margin-bottom:3px;">FPS</div>
                  ${g.limitMode === 2 || g.limitMode === 3
                    ? `<span class="stepper" style="width:100%;height:31px;justify-content:space-between;"><button data-mt-fps="${idx},-1">−</button><span class="val">${g.fps}</span><button data-mt-fps="${idx},1">+</button></span>`
                    : `<div style="height:31px;line-height:31px;padding:0 10px;border-radius:7px;background:var(--card);border:1px solid var(--line);font-size:12.5px;color:${g.limitMode === 1 ? 'var(--text)' : 'var(--muted)'};">${g.limitMode === 1 ? `${g.fps} (auto)` : '—'}</div>`}
                </div>
                <div>
                  <div style="font-size:11px;color:var(--muted);margin-bottom:3px;">Método</div>
                  <select class="select" data-mt-g="${idx},inject" style="height:31px;font-size:12px;">
                    <option value="0" ${!useInj ? 'selected' : ''}>Driver</option>
                    <option value="1" ${useInj ? 'selected' : ''}>Injeção${g.ac ? ' (AC)' : ''}</option>
                  </select>
                </div>
                <div>
                  <div style="font-size:11px;color:var(--muted);margin-bottom:3px;">Cadência (Lim. 2.0)</div>
                  ${useInj
                    ? `<select class="select" data-mt-g="${idx},pace" style="height:31px;font-size:12px;">${PACE_LABELS.map((l, i) => `<option value="${i}" ${g.pace === i ? 'selected' : ''}>${esc(l)}</option>`).join('')}</select>`
                    : '<div style="height:31px;line-height:31px;padding:0 10px;border-radius:7px;background:var(--card);border:1px solid var(--line);font-size:12px;color:var(--muted);">Pelo driver</div>'}
                </div>
                <div>
                  <div style="font-size:11px;color:var(--muted);margin-bottom:3px;">Limitando</div>
                  <select class="select" data-mt-g="${idx},limitReal" style="height:31px;font-size:12px;">
                    <option value="0" ${!g.limitReal ? 'selected' : ''}>Com geração</option>
                    <option value="1" ${g.limitReal ? 'selected' : ''}>FPS real</option>
                  </select>
                </div>
                <div>
                  <div style="font-size:11px;color:var(--muted);margin-bottom:3px;">HDR do Windows</div>
                  <select class="select" data-mt-g="${idx},hdrWin" style="height:31px;font-size:12px;">
                    ${HDR_WIN_OPTS.map((l, i) => `<option value="${i}" ${g.hdrWin === i ? 'selected' : ''}>${esc(l)}</option>`).join('')}
                  </select>
                </div>
                <div>
                  <div style="font-size:11px;color:var(--muted);margin-bottom:3px;">Perfil DLSS</div>
                  ${g.hasDlss
                    ? `<select class="select" data-mt-g="${idx},dlss" style="height:31px;font-size:12px;">${DLSS_PRESETS.map((l, i) => `<option value="${i}" ${g.dlss === i ? 'selected' : ''}>${esc(l)}</option>`).join('')}</select>`
                    : '<div style="height:31px;line-height:31px;padding:0 10px;border-radius:7px;background:var(--card);border:1px solid var(--line);font-size:12px;color:var(--muted);">Sem DLSS</div>'}
                </div>
              </div>

              <div class="grid-2" style="gap:8px 10px;padding-top:4px;border-top:1px solid var(--line);">
                ${g.ac ? `
                  <div class="switch-tile" style="padding:8px 11px;border-radius:9px;background:var(--card);cursor:default;opacity:0.75;">
                    <div>
                      <div class="st-title" style="font-size:12.5px;">Upgrade Swapchain (Flip + Tearing)</div>
                      <div class="st-sub">Bloqueado automaticamente por anti-cheat</div>
                    </div>
                    <span class="badge warn">Anti-cheat</span>
                  </div>
                ` : `
                  <div class="switch-tile ${g.swapUpgrade ? 'on' : ''}" data-mt-swap-sw="${idx}" style="padding:8px 11px;border-radius:9px;background:var(--card);">
                    <div>
                      <div class="st-title" style="font-size:12.5px;">Upgrade Swapchain</div>
                      <div class="st-sub">FLIP_DISCARD + ALLOW_TEARING + Waitable Object</div>
                    </div>
                    <span class="switch ${g.swapUpgrade ? 'on' : ''}"></span>
                  </div>
                `}

                <div class="switch-tile ${g.cpuSets !== 0 ? 'on' : ''}" data-mt-cpu-sw="${idx}" style="padding:8px 11px;border-radius:9px;background:var(--card);">
                  <div style="min-width:0;flex:1;">
                    <div class="st-title" style="font-size:12.5px;">CPU Sets (sem injeção)</div>
                    <div class="st-sub">${g.cpuSets === 0 ? 'Padrão do Windows' : esc(CPU_SET_LABELS[g.cpuSets])}</div>
                  </div>
                  ${g.cpuSets !== 0 ? `
                    <select class="select" data-mt-g="${idx},cpuSets" data-stop-prop="1" style="width:155px;height:28px;font-size:11.5px;">
                      <option value="1" ${g.cpuSets === 1 ? 'selected' : ''}>CCD 0 (3D V-Cache)</option>
                      <option value="2" ${g.cpuSets === 2 ? 'selected' : ''}>CCD 1 (frequência)</option>
                    </select>
                  ` : ''}
                  <span class="switch ${g.cpuSets !== 0 ? 'on' : ''}"></span>
                </div>
              </div>
            </div>
          `;
        }).join('')}
      </div>
    `;
  }

  function renderMeterRadar() {
    const hasGame = Boolean(st.meterActiveSession);
    const ft = [8.5, 8.6, 8.7, 8.5, 8.8, 8.6, 28.4, 8.9, 8.6, 8.5, 8.7, 8.6, 44.2, 11.2, 8.6, 8.5, 8.7, 8.6, 8.5, 31.0, 8.8, 8.6, 8.5, 8.6, 8.7, 8.5, 8.6, 24.5, 8.7, 8.5];
    const pts = ft.map((v, i) => `${(i * (600 / (ft.length - 1))).toFixed(1)},${(74 - Math.min(v, 50) * 1.35).toFixed(1)}`).join(' ');

    return `
      <div class="card ${st.meterRecording ? 'active-warn' : ''}" style="display:flex;flex-direction:column;gap:12px;">
        <div class="card-head" style="margin-bottom:0;">
          <div>
            <h2 class="card-title">Registro de dados</h2>
            <div class="card-sub">Grava cada quadro, cada segundo e a CPU de cada thread do jogo, para estudar desempenho. Só roda se você ligar.</div>
          </div>
          <span class="badge ${st.meterRecording ? 'rec' : hasGame ? 'ok' : ''}">${st.meterRecording ? '● Gravando · 02:14' : hasGame ? 'Pronto para gravar' : 'Abra um jogo para iniciar'}</span>
        </div>

        <div class="grid-3">
          <div>
            <div style="font-size:12px;color:var(--text2);margin-bottom:5px;">Minutos de jogo gravados (0 é sem limite)</div>
            <div class="search-box" style="height:36px;">
              <input id="mt-log-min" type="text" value="${esc(st.meterLogMin)}" placeholder="5">
              <span style="font-size:12px;color:var(--muted);">min</span>
            </div>
          </div>
          <div>
            <div style="font-size:12px;color:var(--text2);margin-bottom:5px;">Ligar e desligar</div>
            <div class="hotkey-box" style="width:100%;height:36px;" data-toast="Alterar atalho do Registro de dados"><span>${esc(st.meterHkLog)}</span><span style="font-size:11px;color:var(--muted);">Alterar</span></div>
          </div>
          <div>
            <div style="font-size:12px;color:var(--text2);margin-bottom:5px;">Ação</div>
            <div style="display:grid;grid-template-columns:1fr 1fr;gap:8px;">
              <button class="btn ${st.meterRecording ? 'danger' : 'primary'}" id="mt-rec-btn" ${hasGame || st.meterRecording ? '' : 'disabled'}>${st.meterRecording ? 'Parar' : 'Iniciar'}</button>
              <button class="btn" data-toast="Abre %APPDATA%\\Prisma\\registros no Explorador">Abrir pasta</button>
            </div>
          </div>
        </div>

        <div class="switch-tile ${st.meterLogAuto ? 'on' : ''}" id="mt-log-auto" style="padding:9px 13px;border-radius:9px;background:var(--bg);">
          <div>
            <div class="st-title" style="font-size:13px;">Começar sozinho quando um jogo abrir</div>
            <div class="st-sub">Inicia o registro de quadros, segundos e threads automaticamente ao entrar em jogo</div>
          </div>
          <span class="switch ${st.meterLogAuto ? 'on' : ''}"></span>
        </div>
      </div>

      <div class="card active-cyan" style="display:flex;flex-direction:column;gap:12px;">
        <div class="card-head" style="margin-bottom:0;">
          <div>
            <h2 class="card-title">Radar determinístico de engasgos (últimos 60 s · zero IA)</h2>
            <div class="card-sub">Correlaciona picos (&gt; 2× mediana e +12 ms) com threads nomeadas, VRAM/PCIe, disco, iFlip/DWM e GPU</div>
          </div>
          <div style="display:flex;gap:6px;flex-wrap:wrap;">
            <span class="badge ok">Flip direto (iFlip)</span>
            <span class="badge warn">4 engasgos (1,2%)</span>
            <span class="badge cyan">Mediana 8,6 ms</span>
          </div>
        </div>

        <div style="background:var(--bg);border:1px solid var(--border);border-radius:10px;padding:10px 14px;">
          <div style="display:flex;justify-content:space-between;font-size:11.5px;color:var(--muted);margin-bottom:6px;">
            <span>Frame time ao vivo (ms) · Limiar de engasgo: 20,6 ms</span>
            <span>Pior pico: <strong style="color:var(--warn);">44,2 ms</strong> · Quedas iFlip: <strong style="color:var(--text);">1</strong></span>
          </div>
          <svg viewBox="0 0 600 80" style="width:100%;height:78px;display:block;">
            <line x1="0" y1="46" x2="600" y2="46" stroke="rgba(255,180,105,0.35)" stroke-dasharray="4 4" stroke-width="1"/>
            <polyline fill="none" stroke="#72c6ff" stroke-width="1.8" stroke-linejoin="round" points="${pts}"/>
            <circle cx="248" cy="14.3" r="3.5" fill="#ffb469"/>
            <circle cx="393" cy="32.2" r="3.5" fill="#ffb469"/>
          </svg>
        </div>

        <div style="display:flex;flex-direction:column;gap:8px;">
          ${[
            ['Compilação de shaders / PSO', '2× · pico 44,2 ms', 'warn', 'Aumente o cache de shaders no Driver NVIDIA (>= 10 GB) e ative a pré-compilação; após trocar o driver, o cache precisa aquecer de novo.'],
            ['Queda de Flip direto (DWM)', '1× · pico 31,0 ms', 'warn', 'O jogo saiu de Flip direto para composto pelo Windows: feche sobreposições ou apps acelerados (navegador/Discord) por cima.'],
            ['Streaming de cenário / disco', '1× · pico 28,4 ms', 'cyan', 'Picos ligados à leitura de disco/streaming: confira espaço livre e saúde do SSD em Diagnóstico e o orçamento de texturas/VRAM.'],
          ].map(([title, stat, col, hint]) => `
            <div style="padding:10px 12px;border-radius:9px;background:var(--bg);border:1px solid var(--line);">
              <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;">
                <strong style="font-size:13px;">${esc(title)}</strong>
                <span class="badge ${col}">${esc(stat)}</span>
              </div>
              <div style="font-size:12px;color:var(--text2);margin-top:4px;line-height:1.4;">${esc(hint)}</div>
            </div>
          `).join('')}
        </div>
      </div>
    `;
  }

  function bindMeter(el, ctx) {
    el.querySelectorAll('[data-mt-tab]').forEach((b) => b.addEventListener('click', () => { st.meterTab = b.dataset.mtTab; ctx.rerender(); }));
    el.querySelector('#mt-hdr-auto')?.addEventListener('change', (e) => { st.meterHdrAuto = +e.target.value; ctx.rerender(); });
    el.querySelector('#mt-pos-c')?.addEventListener('change', (e) => { st.meterPosCompact = +e.target.value; ctx.rerender(); });
    el.querySelector('#mt-pos-f')?.addEventListener('change', (e) => { st.meterPosFull = +e.target.value; ctx.rerender(); });
    el.querySelectorAll('[data-mt-op]').forEach((b) => b.addEventListener('click', () => {
      const [side, d] = b.dataset.mtOp.split(',');
      if (side === 'compact') st.meterOpCompact = Math.max(20, Math.min(100, st.meterOpCompact + Number(d)));
      else st.meterOpFull = Math.max(20, Math.min(100, st.meterOpFull + Number(d)));
      ctx.rerender();
    }));
    el.querySelectorAll('[data-mt-item]').forEach((n) => n.addEventListener('click', () => { const i = +n.dataset.mtItem; st.meterItems[i] = !st.meterItems[i]; ctx.rerender(); }));
    el.querySelectorAll('[data-mt-citem]').forEach((n) => n.addEventListener('click', () => { const i = +n.dataset.mtCitem; st.meterCompactItems[i] = !st.meterCompactItems[i]; ctx.rerender(); }));
    el.querySelector('#mt-install-pawn')?.addEventListener('click', () => { st.meterPawnio = 'installed'; ctx.toast('Instalador oficial do PawnIO validado e concluído'); ctx.rerender(); });
    el.querySelector('#mt-needkey')?.addEventListener('click', () => { st.meterNeedKey = !st.meterNeedKey; ctx.rerender(); });
    el.querySelector('#mt-hide-days')?.addEventListener('change', (e) => { st.meterHideDays = +e.target.value; ctx.rerender(); });
    el.querySelector('#mt-toggle-idle')?.addEventListener('click', () => { st.meterShowIdle = !st.meterShowIdle; ctx.rerender(); });
    el.querySelectorAll('[data-mt-rm]').forEach((b) => b.addEventListener('click', () => { st.meterGames.splice(+b.dataset.mtRm, 1); ctx.rerender(); }));
    el.querySelectorAll('[data-mt-fps]').forEach((b) => b.addEventListener('click', () => {
      const [i, d] = b.dataset.mtFps.split(',');
      st.meterGames[+i].fps = Math.max(20, Math.min(1023, st.meterGames[+i].fps + Number(d)));
      ctx.rerender();
    }));
    el.querySelectorAll('[data-mt-swap-sw]').forEach((n) => n.addEventListener('click', () => {
      const g = st.meterGames[+n.dataset.mtSwapSw];
      if (!g.ac) { g.swapUpgrade = !g.swapUpgrade; ctx.rerender(); }
    }));
    el.querySelectorAll('[data-mt-cpu-sw]').forEach((n) => n.addEventListener('click', (e) => {
      if (e.target.closest('[data-stop-prop]')) return;
      const g = st.meterGames[+n.dataset.mtCpuSw];
      g.cpuSets = g.cpuSets === 0 ? 1 : 0;
      ctx.rerender();
    }));
    el.querySelectorAll('[data-mt-g]').forEach((sel) => sel.addEventListener('change', (e) => {
      const [i, k] = sel.dataset.mtG.split(',');
      const g = st.meterGames[+i];
      if (k === 'power') g.power = e.target.value;
      else if (k === 'inject') {
        if (e.target.value === '1' && g.ac) { ctx.toast('Injeção bloqueada: anti-cheat detectado.'); ctx.rerender(); return; }
        g.inject = e.target.value === '1';
        g.injectOff = false;
      } else if (k === 'limitReal') g.limitReal = e.target.value === '1';
      else if (k === 'swapUpgrade') g.swapUpgrade = e.target.value === '1';
      else g[k] = +e.target.value;
      ctx.rerender();
    }));
    el.querySelector('#mt-log-min')?.addEventListener('input', (e) => { st.meterLogMin = e.target.value.replace(/\D/g, '').slice(0, 4); });
    el.querySelector('#mt-rec-btn')?.addEventListener('click', () => { st.meterRecording = !st.meterRecording; ctx.toast(st.meterRecording ? 'Gravação iniciada' : 'Registro salvo em %APPDATA%\\Prisma\\registros'); ctx.rerender(); });
    el.querySelector('#mt-log-auto')?.addEventListener('click', () => { st.meterLogAuto = !st.meterLogAuto; ctx.rerender(); });
  }

  // ==================== 3. FULLSCREENIZER ====================
  const screenFullscreen = {
    id: 'fullscreen',
    navPage: 'Fullscreen',
    label: '3. Fullscreenizer',
    rustFile: 'src/pages/fullscreen.rs',
    states: [
      { id: 'normal', label: 'Filtros ativos', apply: () => { st.fsTuneOpen = false; st.fsHotkeyConflict = false; st.fsLibState = 'ready'; st.fsAppsEmpty = false; st.fsFilters = ['fsr', 'sharp', 'xbr']; } },
      { id: 'tune', label: 'Modal · Ajustes ao vivo', apply: () => { st.fsTuneOpen = true; st.fsTuneIdx = 0; st.fsLibState = 'ready'; st.fsHotkeyConflict = false; } },
      { id: 'conflict', label: 'Conflito de atalho + Driver', apply: () => { st.fsTuneOpen = false; st.fsHotkeyConflict = true; st.fsLibState = 'ready'; st.fsFilters = ['driver', '', '']; } },
      { id: 'dl', label: 'Baixando filtros abertos', apply: () => { st.fsTuneOpen = false; st.fsHotkeyConflict = false; st.fsLibState = 'downloading'; st.fsLibProgress = 0.64; } },
      { id: 'empty', label: 'Sem programas salvos', apply: () => { st.fsTuneOpen = false; st.fsHotkeyConflict = false; st.fsLibState = 'missing'; st.fsAppsEmpty = true; st.fsFilters = ['', '', '']; } },
    ],
    audit: [
      'Cabeçalho: <code>Fullscreenizer</code> + descrição + botão <code>Restaurar padrão</code> (volta atalho e desliga <code>Automático</code> de todos mantendo a lista)',
      'Cartão <code>Atalho</code>: badges <code>Tela cheia</code>/<code>Janela</code> e <code>Automático</code>, campo hotkey editável e aviso âmbar real quando o atalho está em conflito com outro programa (<code>hk_errors</code>)',
      'Cartão <code>Proporção e filtros abertos</code>: dropdown <code>Manter (barras pretas)</code> / <code>Esticar</code> / <code>Escala inteira</code> + status da biblioteca de shaders (<code>Baixados</code>, barra de progresso ao baixar, botão <code>Baixar filtros</code> / <code>Tentar de novo</code>)',
      'Cartão <code>Filtros de upscale</code> por tipo de jogo (<code>3D</code>, <code>2D com 3D</code>, <code>2D</code>): opções exatas filtradas por <code>UPSCALE</code> (FSR 1, NIS, Lanczos, Pixels nítidos, xBR, ScaleFX, Do driver), badge violeta do ativo, botão <code>Ajustes</code> (habilitado se ajustável e biblioteca presente) e nota contextual inteligente (instruções NIS/RSR/Intel quando <code>Do driver</code>, regra de shaders ou regra de Automático)',
      'Painel <code>Janelas abertas</code> (com badge da proporção, resolução <code>L × A</code>, estado <code>Tela cheia</code>/<code>Janela</code> e botão <code>Tela cheia</code> ↔ <code>Restaurar</code>) ao lado de <code>Programas salvos</code> (botão <code>Adicionar</code>, ícone <code>Ajustar</code> para abrir perfil na aba Shaders, seletor de tipo, checkbox <code>Automático</code> e botão <code>×</code>)',
      'Modal <code>Ajustes · &lt;Filtro&gt;</code> (<code>tune_sheet</code>): botão <code>Restaurar padrão</code>, sliders em tempo real com valor, nota de aplicação imediata e botão direito para voltar o padrão, e botão <code>Fechar</code>',
    ],
    render() {
      const fsOnCount = st.fsWindows.filter((w) => w.on).length;
      const autoCount = st.fsAppsEmpty ? 0 : st.fsApps.filter((a) => a.auto).length;
      const anyFilter = st.fsFilters.some((f) => f !== '');
      const fits = ['Manter (barras pretas)', 'Esticar', 'Escala inteira'];
      const hint = st.fsFilters.includes('driver')
        ? 'Filtro do driver: o painel da placa só amplia o jogo em tela cheia exclusiva numa resolução menor que a do monitor, não na janela sem bordas. NVIDIA: Painel de Controle › Dimensionamento de imagem (NIS). AMD: Adrenalin › Radeon Super Resolution. Intel: Centro de Comando Gráfico › Escala.'
        : !anyFilter
        ? 'Quem usa o Fullscreenizer uma vez entra na lista. Marque Automático para aplicar sempre que o programa abrir.'
        : 'O filtro entra quando o jogo é menor que o monitor: o Prisma cria o perfil de shader do jogo (página Shaders) e desenha por cima. Jogo com perfil de shader próprio ou anti-cheat fica sem ele.';

      return `
        <div class="page-head">
          <div>
            <h1 class="page-title">Fullscreenizer</h1>
            <p class="page-sub">Deixa a janela em foco em tela cheia sem bordas. O mesmo atalho desfaz.</p>
          </div>
          <div class="head-actions">
            <button class="btn" data-toast="Volta o atalho ao padrão e desliga o modo automático de todos os programas. A lista continua salva.">Restaurar padrão</button>
          </div>
        </div>

        <div class="grid-2">
          <div class="card active-cyan" style="display:flex;flex-direction:column;gap:10px;">
            <div class="card-head" style="margin-bottom:0;">
              <h2 class="card-title">Atalho</h2>
              <div style="display:flex;gap:6px;">
                <span class="badge ${fsOnCount > 0 ? 'cyan' : ''}">${fsOnCount > 0 ? 'Tela cheia' : 'Janela'}</span>
                ${autoCount > 0 ? `<span class="badge ok">Automático (${autoCount})</span>` : ''}
              </div>
            </div>
            <div style="display:flex;align-items:center;gap:12px;">
              <div class="hotkey-box" style="min-width:200px;height:38px;" data-toast="Pressione a nova combinação de atalho do Fullscreenizer">
                <span>${esc(st.fsHotkey)}</span>
                <span style="font-size:11px;color:var(--muted);">Alterar</span>
              </div>
              <div style="font-size:12px;color:${st.fsHotkeyConflict ? 'var(--warn)' : 'var(--muted)'};line-height:1.4;">
                ${st.fsHotkeyConflict
                  ? '⚠ Ctrl + Alt + F já está em uso por outro programa. Escolha outra combinação para o Fullscreenizer responder.'
                  : 'Aplica na janela em foco instantaneamente e desfaz ao pressionar de novo.'}
              </div>
            </div>
          </div>

          <div class="card ${anyFilter ? 'active-cyan' : ''}" style="display:flex;flex-direction:column;gap:10px;">
            <div class="card-head" style="margin-bottom:0;">
              <h2 class="card-title">Proporção e filtros abertos</h2>
              ${st.fsLibState === 'ready' ? '<span class="badge ok">Biblioteca pronta</span>' : st.fsLibState === 'downloading' ? `<span class="badge cyan">${Math.round(st.fsLibProgress * 100)}%</span>` : '<span class="badge warn">Não baixada</span>'}
            </div>
            <div style="display:grid;grid-template-columns:1fr 1fr;gap:12px;align-items:end;">
              <div>
                <div style="font-size:12px;color:var(--text2);margin-bottom:4px;">Proporção</div>
                <select class="select" id="fs-fit" title="Manter: ocupa o monitor inteiro na proporção do jogo; tamanho fixo fica com barras pretas. Esticar cobre o monitor sempre.">
                  ${fits.map((f, i) => `<option value="${i}" ${st.fsFit === i ? 'selected' : ''}>${esc(f)}</option>`).join('')}
                </select>
              </div>
              <div>
                <div style="font-size:12px;color:var(--text2);margin-bottom:4px;">Filtros abertos</div>
                ${st.fsLibState === 'downloading' ? `
                  <div style="height:36px;display:flex;flex-direction:column;justify-content:center;gap:5px;">
                    <div class="bar-track"><div class="bar-fill" style="width:${Math.round(st.fsLibProgress * 100)}%;"></div></div>
                    <span style="font-size:11.5px;color:var(--muted);">Baixando shaders_slang…</span>
                  </div>
                ` : st.fsLibState === 'ready' ? `
                  <div style="height:36px;display:flex;align-items:center;padding:0 11px;border-radius:8px;background:var(--bg);border:1px solid var(--line);font-size:13px;color:var(--text2);">Baixados</div>
                ` : `
                  <button class="btn primary" id="fs-dl-lib" style="width:100%;">${st.fsLibState === 'error' ? 'Tentar de novo' : 'Baixar filtros'}</button>
                `}
              </div>
            </div>
          </div>
        </div>

        <div class="card ${anyFilter ? 'active-cyan' : ''}" style="display:flex;flex-direction:column;gap:10px;">
          <div class="grid-3">
            ${FS_KINDS.map((kind, n) => {
              const opts = upscaleFor(n);
              const curKey = st.fsFilters[n] || '';
              const curObj = opts.find((o) => o.key === curKey) || opts[0];
              const canTune = st.fsLibState === 'ready' && curObj.tunable;
              return `
                <div style="display:flex;flex-direction:column;gap:6px;">
                  <div style="display:flex;align-items:center;justify-content:space-between;gap:6px;min-height:22px;">
                    <span style="font-size:12.5px;font-weight:600;color:var(--text2);">Filtro de upscale · ${esc(kind)}</span>
                    ${curKey ? `<span class="badge violet" style="max-width:140px;overflow:hidden;text-overflow:ellipsis;">${esc(curObj.name.split(' (')[0])}</span>` : ''}
                  </div>
                  <div style="display:flex;gap:8px;">
                    <select class="select" data-fs-filter="${n}" style="flex:1;min-width:0;font-size:12.5px;">
                      ${opts.map((o) => `<option value="${esc(o.key)}" ${o.key === curKey ? 'selected' : ''}>${esc(o.name)}</option>`).join('')}
                    </select>
                    <button class="btn" data-fs-tune="${n}" ${canTune ? '' : 'disabled'}>Ajustes</button>
                  </div>
                </div>
              `;
            }).join('')}
          </div>
          <div style="font-size:12.5px;color:var(--text2);line-height:1.45;padding-top:8px;border-top:1px solid var(--line);">${esc(hint)}</div>
        </div>

        <div class="grid-2" style="flex:1;min-height:0;align-items:stretch;">
          <div class="card pane-scroll">
            <div class="card-head">
              <h2 class="card-title">Janelas abertas</h2>
              <span class="badge ${st.fsFit === 0 ? '' : 'cyan'}">${esc(fits[st.fsFit])}</span>
            </div>
            <div class="pane-body">
              ${st.fsWindows.map((w, i) => `
                <div style="display:flex;align-items:center;gap:10px;padding:9px 11px;border-radius:9px;margin-bottom:6px;background:${w.on ? 'rgba(114,198,255,0.10)' : 'var(--bg)'};border:1px solid ${w.on ? 'var(--accent-bd)' : 'var(--line)'};">
                  <span class="app-ico sm">${esc(w.ico)}</span>
                  <div style="flex:1;min-width:0;">
                    <div style="font-size:13.5px;font-weight:600;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(w.title)}</div>
                    <div style="display:flex;align-items:center;gap:7px;margin-top:3px;">
                      <span class="badge ${w.on ? 'cyan' : ''}" style="height:18px;font-size:10.5px;">${w.on ? 'Tela cheia' : 'Janela'}</span>
                      <span style="font-size:11.5px;color:var(--muted);">${esc(w.res)}</span>
                    </div>
                  </div>
                  <button class="btn sm ${w.on ? '' : 'primary'}" data-fs-win="${i}">${w.on ? 'Restaurar' : 'Tela cheia'}</button>
                </div>
              `).join('')}
            </div>
          </div>

          <div class="card pane-scroll">
            <div class="card-head">
              <h2 class="card-title">Programas salvos</h2>
              <button class="btn sm primary" data-toast="Abre o seletor para adicionar um programa ao Fullscreenizer">+ Adicionar</button>
            </div>
            <div class="pane-body">
              ${st.fsAppsEmpty || st.fsApps.length === 0 ? `
                <div style="padding:14px 4px;color:var(--muted);font-size:13px;">Nenhum programa ainda. Use o Fullscreenizer em uma janela ou clique em Adicionar.</div>
              ` : st.fsApps.map((a, i) => `
                <div style="display:flex;align-items:center;gap:8px;padding:8px 10px;border-radius:9px;margin-bottom:6px;background:${a.auto ? 'rgba(30,35,46,0.75)' : 'var(--bg)'};border:1px solid ${a.auto ? 'var(--accent-bd)' : 'var(--line)'};">
                  <span class="app-ico sm">${esc(a.ico)}</span>
                  <span style="flex:1;min-width:0;font-size:13px;font-weight:500;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(a.name)}</span>
                  <button class="btn sm" style="padding:0 8px;" ${a.hasShader ? '' : 'disabled'} title="Abre o perfil de shader deste jogo na página Shaders" data-toast="Abre o perfil de shader de ${esc(a.name)} na página Shaders">⚙</button>
                  <select class="select" data-fs-kind="${i}" style="width:110px;height:30px;font-size:12px;">
                    ${FS_KINDS.map((k, ki) => `<option value="${ki}" ${a.kind === ki ? 'selected' : ''}>${esc(k)}</option>`).join('')}
                  </select>
                  <div class="check-row" data-fs-auto="${i}" style="font-size:12.5px;gap:6px;">
                    <span class="chk ${a.auto ? 'on' : ''}">${a.auto ? '✓' : ''}</span>
                    <span>Auto</span>
                  </div>
                  <button class="btn sm" style="width:26px;height:26px;padding:0;" data-fs-rm="${i}">×</button>
                </div>
              `).join('')}
            </div>
          </div>
        </div>

        ${st.fsTuneOpen ? renderFsTuneModal() : ''}
      `;
    },
    bind(el, ctx) {
      el.querySelector('#fs-fit')?.addEventListener('change', (e) => { st.fsFit = +e.target.value; ctx.rerender(); });
      el.querySelector('#fs-dl-lib')?.addEventListener('click', () => { st.fsLibState = 'ready'; ctx.toast('Biblioteca de shaders baixada'); ctx.rerender(); });
      el.querySelectorAll('[data-fs-filter]').forEach((s) => s.addEventListener('change', (e) => { st.fsFilters[+s.dataset.fsFilter] = e.target.value; ctx.rerender(); }));
      el.querySelectorAll('[data-fs-tune]').forEach((b) => b.addEventListener('click', () => { st.fsTuneIdx = +b.dataset.fsTune; st.fsTuneOpen = true; ctx.rerender(); }));
      el.querySelectorAll('[data-fs-win]').forEach((b) => b.addEventListener('click', () => { const w = st.fsWindows[+b.dataset.fsWin]; w.on = !w.on; ctx.rerender(); }));
      el.querySelectorAll('[data-fs-kind]').forEach((s) => s.addEventListener('change', (e) => { st.fsApps[+s.dataset.fsKind].kind = +e.target.value; ctx.rerender(); }));
      el.querySelectorAll('[data-fs-auto]').forEach((n) => n.addEventListener('click', () => { const a = st.fsApps[+n.dataset.fsAuto]; a.auto = !a.auto; ctx.rerender(); }));
      el.querySelectorAll('[data-fs-rm]').forEach((b) => b.addEventListener('click', () => { st.fsApps.splice(+b.dataset.fsRm, 1); ctx.rerender(); }));
      el.querySelector('#fst-bd')?.addEventListener('click', (e) => { if (e.target.id === 'fst-bd') { st.fsTuneOpen = false; ctx.rerender(); } });
      el.querySelector('#fst-close')?.addEventListener('click', () => { st.fsTuneOpen = false; ctx.rerender(); });
      el.querySelector('#fst-reset')?.addEventListener('click', () => { st.fsTuneParams.forEach((p) => { p.val = p.def; }); ctx.toast('Parâmetros restaurados ao padrão'); ctx.rerender(); });
      el.querySelectorAll('[data-fst-p]').forEach((inp) => inp.addEventListener('input', (e) => { st.fsTuneParams[+inp.dataset.fstP].val = Number(e.target.value); ctx.rerender(); }));
    },
  };

  function renderFsTuneModal() {
    const key = st.fsFilters[st.fsTuneIdx] || 'fsr';
    const meta = FS_UPSCALE.find((u) => u.key === key) || FS_UPSCALE[1];
    const modified = st.fsTuneParams.some((p) => Math.abs(p.val - p.def) > 1e-4);
    return `
      <div class="modal-backdrop" id="fst-bd" style="align-items:center;padding-top:0;">
        <div class="palette-modal" style="width:620px;max-height:84%;display:flex;flex-direction:column;padding:18px 20px;gap:14px;">
          <div style="display:flex;align-items:center;justify-content:space-between;gap:12px;">
            <div>
              <h2 style="margin:0;font-size:17px;font-weight:600;">Ajustes · ${esc(meta.name)}</h2>
              <div style="font-size:12px;color:var(--muted);margin-top:2px;">Parâmetros ao vivo do filtro de upscale (${esc(FS_KINDS[st.fsTuneIdx])})</div>
            </div>
            <button class="btn sm" id="fst-reset" ${modified ? '' : 'disabled'}>Restaurar padrão</button>
          </div>
          <div style="display:flex;flex-direction:column;gap:12px;">
            ${st.fsTuneParams.map((p, i) => `
              <div class="slider-row" style="padding:9px 12px;border-radius:9px;background:var(--bg);border:1px solid var(--line);">
                <div class="slider-head">
                  <span>${esc(p.name)}</span>
                  <span class="slider-val">${fmtPt(p.val, 2)}${Math.abs(p.val - p.def) > 1e-4 ? ` <span style="color:var(--muted);font-weight:400;">(padrão ${fmtPt(p.def, 2)})</span>` : ''}</span>
                </div>
                <input class="p-slider" data-fst-p="${i}" type="range" min="${p.min}" max="${p.max}" step="${p.step}" value="${p.val}">
              </div>
            `).join('')}
          </div>
          <div style="font-size:11.5px;color:var(--muted);line-height:1.45;">
            Vale para todos os jogos com este filtro; o jogo ajustado à parte (ícone Ajustar dos salvos) fica com os dele. Com o jogo aberto, a mudança aparece na hora. Botão direito volta o valor.
          </div>
          <div style="display:flex;justify-content:flex-end;">
            <button class="btn primary" id="fst-close">Fechar</button>
          </div>
        </div>
      </div>
    `;
  }

  // ==================== 4. HDR ====================
  const screenHdr = {
    id: 'hdr',
    navPage: 'Hdr',
    label: '4. HDR',
    rustFile: 'src/pages/hdr.rs',
    states: [
      { id: 'prisma-hdr', label: 'Prisma HDR (8 sliders + Análise)', apply: () => { st.hdrTab = 'games'; st.hdrGameIdx = 0; st.hdrModeOn = 2; st.hdrAutoGlobalOn = true; st.hdrEdidOverride = false; } },
      { id: 'mods-ac', label: 'Anti-cheat + Pasta de mods (ERR)', apply: () => { st.hdrTab = 'games'; st.hdrGameIdx = 1; st.hdrModeOn = 2; st.hdrAutoGlobalOn = true; st.hdrEdidOverride = false; } },
      { id: 'cal-review', label: 'Calibração · Revisão', apply: () => { st.hdrTab = 'cal'; st.hdrCalPhase = 'review'; st.hdrCalHonest = true; st.hdrModeOn = 2; } },
      { id: 'display', label: 'Tela, EDID, Dolby Vision & Som', apply: () => { st.hdrTab = 'display'; st.hdrModeOn = 2; st.hdrEdidOverride = false; } },
      { id: 'alerts', label: 'HDR desligado + Alertas', apply: () => { st.hdrTab = 'games'; st.hdrGameIdx = 2; st.hdrModeOn = 0; st.hdrAutoGlobalOn = false; st.hdrEdidOverride = true; } },
    ],
    audit: [
      'Cabeçalho: <code>HDR</code> + seletor de monitor (quando há 2+ telas) + botão <code>Ler de novo</code> + badges da tela (<code>HDR ligado/desligado</code>, <code>800 nits</code>, <code>EDID</code>)',
      'Alertas determinísticos de tela/perfil (<code>Atenção</code>): HDR desligado, reforço de saturação no perfil, cores primárias divergentes, override de EDID, Dolby Vision sem baixa latência 4:4:4 e PCM 2 canais sem som espacial',
      'Aba <code>HDR por jogo</code>: aviso quando Auto HDR do Windows está desligado, botão <code>Adicionar</code>, dropdown de jogo, modos respeitando <code>mode_options</code> (<code>Deixar nativo</code> / <code>Melhorar com o Prisma</code> / <code>Auto HDR</code> / <code>Auto HDR 10 bits</code> / <code>RTX HDR</code> / <code>HDR do Prisma</code>), seletor <code>HDR próprio</code> e remoção <code>×</code>',
      'Painel <code>HDR do Prisma</code>: proteção anti-cheat com switch <code>Abro sem o anti-cheat (offline, mods)</code>, suporte a <code>Pasta de mods</code> (me3/ERR) + <code>Tirar da pasta</code> + alerta <code>other_format</code>, linha de inicialização Steam (<code>"prisma.exe" --hdr %command%</code>) + <code>Copiar linha</code> + <code>Abrir com HDR</code>, modo <code>Automático</code>/<code>Manual</code>, resultado da análise de quadros (<code>scan_text</code>), os 8 sliders ao vivo (<code>Pico</code>, <code>Paper white</code>, <code>Gama</code>, <code>Saturação</code>, <code>Realce dos claros</code>, <code>Preto</code>, <code>Brilho da interface</code>, <code>Contraste</code>) com delta sobre a base, botão <code>Voltar ao automático</code> e atalho <code>Menu dentro do jogo</code>',
      'Aba <code>Calibração &amp; Perfis</code>: modo de imagem da TV (<code>Jogo</code>, <code>Filmmaker</code>, <code>Cinema</code>, <code>Padrão</code>, <code>Vívido</code>, <code>Outro</code>), botão <code>Começar calibração</code> (ou aviso quando HDR desligado), tela de revisão com Preto, 5 janelas (2/10/25/50/100%), canais RGB, alerta de TV suavizando (&gt; 4000 nits), opção de saturação, <code>Salvar e ativar</code> / <code>Descartar</code>, e lista <code>Perfis do Prisma</code> com <code>Ativar</code> e <code>Voltar</code> ao perfil anterior',
      'Aba <code>Tela, EDID &amp; Som</code>: cartões <code>Tela</code>, <code>Perfil de calibração</code>, tabela <code>Brilho declarado, em nits</code> (5 fontes: Tela, Windows/Override, Perfil, Dolby Vision, Informado aos jogos), <code>Dolby Vision</code> e <code>Som</code> (saída, som espacial, mistura, Dolby Access, canais aceitos e botão <code>Medir atraso</code> com resultados)',
    ],
    render() {
      const alerts = [];
      if (st.hdrModeOn !== 2) alerts.push('O HDR está desligado. O perfil e o valor informado aos jogos mudam quando ele liga, então confira de novo com o HDR ligado.');
      if (st.hdrEdidOverride) alerts.push('Há um override de EDID nesta tela. O Windows usa os valores dele, não os que a tela envia.');

      return `
        <div class="page-head">
          <div>
            <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
              <h1 class="page-title">HDR</h1>
              <span class="badge ${st.hdrModeOn === 2 ? 'ok' : 'warn'}">${st.hdrModeOn === 2 ? 'HDR ligado' : 'HDR desligado'}</span>
              <span class="badge cyan">800 nits</span>
              ${st.hdrEdidOverride ? '<span class="badge warn">EDID override</span>' : ''}
            </div>
            <p class="page-sub">O que a tela, o perfil e o Windows estão informando, calibração MHC2 e HDR por jogo.</p>
          </div>
          <div class="head-actions">
            <select class="select" id="hdr-screen-sel" style="width:230px;">
              <option value="0" ${st.hdrScreenIdx === 0 ? 'selected' : ''}>LG OLED42C3PSA (HDMI 2.1)</option>
              <option value="1" ${st.hdrScreenIdx === 1 ? 'selected' : ''}>Dell U2723QE (DisplayPort)</option>
            </select>
            <button class="btn" data-toast="Relendo EDID, perfil ICC/MHC2 e estado do HDR no Windows">Ler de novo</button>
          </div>
        </div>

        ${alerts.length ? `
          <div class="warn-banner" style="margin-top:0;flex-direction:column;align-items:flex-start;gap:4px;">
            ${alerts.map((a) => `<div>⚠ ${esc(a)}</div>`).join('')}
          </div>
        ` : ''}

        <div class="tabs">
          <button class="tab-btn ${st.hdrTab === 'games' ? 'active' : ''}" data-hdr-tab="games">HDR por jogo</button>
          <button class="tab-btn ${st.hdrTab === 'cal' ? 'active' : ''}" data-hdr-tab="cal">Calibração &amp; Perfis ${st.hdrCalPhase === 'review' ? '<span class="badge cyan" style="height:18px;font-size:10.5px;">Revisão</span>' : ''}</button>
          <button class="tab-btn ${st.hdrTab === 'display' ? 'active' : ''}" data-hdr-tab="display">Tela, EDID &amp; Som</button>
        </div>

        ${st.hdrTab === 'games' ? renderHdrGames() : st.hdrTab === 'cal' ? renderHdrCal() : renderHdrDisplay()}
      `;
    },
    bind(el, ctx) {
      bindHdr(el, ctx);
    },
  };

  function renderHdrGames() {
    const g = st.hdrGames[st.hdrGameIdx] || st.hdrGames[0];
    const modes = hdrModeOptions(g.native, g.mode);
    const natIdx = g.native === 3 ? 1 : g.native === 4 ? 2 : 0;
    const natNote = [
      'HDR próprio: ainda não se sabe. Abrir o jogo uma vez com o HDR do Prisma descobre; até lá, todas as opções.',
      'HDR próprio: não visto. O jogo só saiu em SDR com o HDR do Prisma.',
      'HDR próprio: sim, visto no jogo.',
      'HDR próprio: sim, marcado à mão.',
      'HDR próprio: não, marcado à mão.',
    ][g.native];
    const scanLine = !g.scan
      ? 'Sem análise ainda: use Analisar no menu do HDR dentro do jogo.'
      : g.scan.mode === 0
      ? `Análise do SDR do jogo: ${Math.round(g.scan.white * 100)}% da cena em branco de papel ou acima`
      : `Análise do HDR do jogo: pico ${fmtNits(g.scan.peak)} nits, preto ${fmtNits(g.scan.black)} nits${g.scan.ui > 0 ? `, interface ${fmtNits(g.scan.ui)} nits` : ''}`;
    const steamLine = '"C:\\Program Files\\Prisma\\prisma.exe" --hdr %command%';

    return `
      <div class="card" style="display:flex;flex-direction:column;gap:12px;">
        <div class="card-head" style="margin-bottom:0;">
          <div>
            <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
              <h2 class="card-title">HDR do jogo</h2>
              ${!st.hdrAutoGlobalOn ? '<span class="badge warn">Auto HDR desligado no Windows</span>' : ''}
              ${g.ac ? '<span class="badge warn">Anti-cheat</span>' : ''}
              ${g.mode === 5 ? '<span class="badge violet">Prisma HDR</span>' : ''}
              ${g.scan && g.scan.mode !== 0 ? `<span class="badge cyan">${fmtNits(g.scan.peak)} nits</span>` : ''}
            </div>
            <div class="card-sub" style="color:${st.hdrAutoGlobalOn ? 'var(--text2)' : 'var(--warn)'};margin-top:3px;">
              ${st.hdrAutoGlobalOn
                ? 'Um HDR por jogo. Vale a partir da próxima vez que o jogo abrir.'
                : 'Um HDR por jogo. O Auto HDR está desligado nas configurações do Windows: ligue lá para ele valer.'}
            </div>
          </div>
          <button class="btn sm primary" data-toast="Abre o seletor para adicionar um jogo à lista de HDR">+ Adicionar</button>
        </div>

        <div style="display:grid;grid-template-columns:1fr 240px 36px;gap:10px;align-items:center;">
          <div style="display:flex;align-items:center;gap:10px;">
            <span class="app-ico sm">${esc(g.ico)}</span>
            <select class="select" id="hdr-game-pick">
              ${st.hdrGames.map((x, i) => `<option value="${i}" ${i === st.hdrGameIdx ? 'selected' : ''}>${esc(x.name)} (${esc(x.exe)})</option>`).join('')}
            </select>
          </div>
          <select class="select" id="hdr-game-mode">
            ${modes.map((m) => `<option value="${m.id}" ${m.id === g.mode ? 'selected' : ''}>${esc(m.long)}</option>`).join('')}
          </select>
          <button class="btn sm" style="width:36px;height:36px;padding:0;" data-toast="Remove o jogo da lista de HDR e restaura padrão do Windows">×</button>
        </div>

        <div style="display:grid;grid-template-columns:1fr 240px;gap:10px;align-items:center;padding:9px 12px;border-radius:9px;background:var(--bg);border:1px solid var(--line);">
          <div style="font-size:12.5px;color:var(--text2);">${esc(natNote)}</div>
          <select class="select" id="hdr-game-native" style="height:32px;font-size:12.5px;">
            <option value="0" ${natIdx === 0 ? 'selected' : ''}>Detectar sozinho</option>
            <option value="1" ${natIdx === 1 ? 'selected' : ''}>Tem HDR próprio</option>
            <option value="2" ${natIdx === 2 ? 'selected' : ''}>Não tem HDR próprio</option>
          </select>
        </div>

        ${g.mode === 5 ? `
          <div style="padding:14px 16px;border-radius:11px;background:var(--bg);border:1px solid ${g.ac && !g.acOff ? 'var(--warn-bd)' : 'var(--accent-bd)'};display:flex;flex-direction:column;gap:12px;">
            ${g.ac ? `
              ${!g.acOff ? `
                <div class="warn-banner" style="margin-top:0;">
                  <span>⚠</span>
                  <span>Bloqueado: este jogo tem anti-cheat, e o HDR do Prisma precisa entrar no jogo. Escolha Auto HDR ou RTX HDR, ou marque abaixo se você abre o jogo sem o anti-cheat.</span>
                </div>
              ` : ''}
              <label class="switch-wrap" id="hdr-ac-off">
                <span class="switch ${g.acOff ? 'on' : ''}"></span>
                <span style="font-size:13px;">Abro sem o anti-cheat (offline, mods); com ele rodando, o Prisma não entra</span>
              </label>
            ` : `
              <div style="font-size:12.5px;color:var(--text2);">
                ${g.steam
                  ? 'Jogo da Steam: o botão Abrir com HDR abre o jogo com o HDR. Para abrir pela biblioteca da Steam, cole a linha abaixo em Propriedades > Opções de inicialização.'
                  : 'Abra o jogo pelo botão Abrir com HDR, ou use a linha abaixo nas opções de inicialização do launcher.'}
              </div>
            `}

            ${(!g.ac || g.acOff) ? `
              ${g.otherFormat ? `
                <div class="warn-banner" style="margin-top:0;">
                  <span>⚠</span>
                  <span>Sem o HDR do Prisma na última abertura: outro mod trocou o formato da imagem (no ERR, o ForceHDR do ERSS). Desligue o HDR dele para usar o do Prisma.</span>
                </div>
              ` : ''}
              ${g.mods ? `
                <div style="display:flex;align-items:center;justify-content:space-between;gap:12px;padding:9px 12px;border-radius:8px;background:var(--card);border:1px solid var(--border);flex-wrap:wrap;">
                  <div style="min-width:0;">
                    <div style="font-size:12.5px;color:var(--text);">Gancho na pasta de mods: abra o jogo pelo lançador dos mods, com o Prisma aberto.</div>
                    <div style="font-size:11.5px;color:var(--muted);margin-top:2px;">${esc(g.mods)}</div>
                  </div>
                  <button class="btn sm" id="hdr-mods-rm">Tirar da pasta</button>
                </div>
              ` : `
                <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
                  <div class="code-line" style="flex:1;min-width:240px;">${esc(steamLine)}</div>
                  <button class="btn sm" id="hdr-mods-add" title="Para lançadores de mods como me3 do ELDEN RING Reforged">Pasta de mods</button>
                  <button class="btn sm" data-toast="Linha copiada para a área de transferência">Copiar linha</button>
                  <button class="btn sm primary" data-toast="Abre ${esc(g.name)} com o HDR do Prisma">Abrir com HDR</button>
                </div>
              `}

              <div style="display:flex;align-items:center;gap:12px;flex-wrap:wrap;">
                <select class="select" id="hdr-way" style="width:170px;height:33px;font-size:12.5px;">
                  <option value="auto" ${g.autoWay ? 'selected' : ''}>Automático</option>
                  <option value="manual" ${!g.autoWay ? 'selected' : ''}>Manual</option>
                </select>
                <div style="flex:1;font-size:12.5px;color:var(--text2);">${esc(scanLine)}</div>
              </div>

              <div class="grid-2" style="gap:10px 20px;">
                ${HDR_KNOBS.map((kn, ki) => {
                  const val = g.vals[kn.k];
                  const base = g.base[kn.k];
                  const diff = g.autoWay ? val - base : 0;
                  return `
                    <div class="slider-row">
                      <div class="slider-head">
                        <span style="color:var(--text2);">${esc(kn.name)}</span>
                        <span class="slider-val">
                          ${esc(fmtKnob(ki, val))}
                          ${Math.abs(diff) > 1e-3 ? `<span style="color:var(--muted);font-weight:400;margin-left:5px;">(${esc(fmtDelta(ki, diff))})</span>` : ''}
                        </span>
                      </div>
                      <input class="p-slider" data-hdr-knob="${kn.k}" type="range" min="${kn.min}" max="${kn.max}" step="${kn.step}" value="${val}">
                    </div>
                  `;
                }).join('')}
              </div>

              <div style="display:flex;align-items:center;justify-content:space-between;gap:12px;padding-top:8px;border-top:1px solid var(--line);flex-wrap:wrap;">
                <button class="btn sm" id="hdr-reset-auto">Voltar ao automático</button>
                <div style="display:flex;align-items:center;gap:10px;">
                  <span style="font-size:12.5px;color:var(--text2);">Menu dentro do jogo</span>
                  <div class="hotkey-box" style="height:32px;line-height:32px;" data-toast="Alterar atalho do menu HDR dentro do jogo"><span>${esc(st.hdrHkMenu)}</span></div>
                </div>
              </div>
            ` : ''}
          </div>
        ` : ''}
      </div>
    `;
  }

  function renderHdrCal() {
    const tvModes = ['Jogo', 'Filmmaker', 'Cinema', 'Padrão', 'Vívido', 'Outro'];
    return `
      ${st.hdrCalPhase === 'review' ? `
        <div class="card active-cyan" style="display:flex;flex-direction:column;gap:12px;">
          <div class="card-head" style="margin-bottom:0;">
            <div>
              <h2 class="card-title">Resultado da calibração</h2>
              <div class="card-sub">Padrões PQ 10 bits medidos a olho · Modo ${esc(tvModes[st.hdrTvMode])}</div>
            </div>
            <span class="badge ok">Corte nítido (HGIG)</span>
          </div>
          <div class="grid-2">
            <div>
              <div class="kv-row"><span class="kv-k">Preto</span><span class="kv-v">0,0001 nits</span></div>
              <div class="kv-row"><span class="kv-k">Pico em 2% da tela</span><span class="kv-v">810 nits</span></div>
              <div class="kv-row"><span class="kv-k">Pico em 10% da tela</span><span class="kv-v">800 nits</span></div>
              <div class="kv-row"><span class="kv-k">Pico em 25% da tela</span><span class="kv-v">420 nits</span></div>
              <div class="kv-row"><span class="kv-k">Pico em 50% da tela</span><span class="kv-v">265 nits</span></div>
              <div class="kv-row"><span class="kv-k">Pico em 100% da tela</span><span class="kv-v">155 nits</span></div>
            </div>
            <div style="display:flex;flex-direction:column;gap:8px;">
              <div class="kv-row"><span class="kv-k">Vermelho (10%)</span><span class="kv-v">148 nits</span></div>
              <div class="kv-row"><span class="kv-k">Verde (10%)</span><span class="kv-v">562 nits</span></div>
              <div class="kv-row"><span class="kv-k">Azul (10%)</span><span class="kv-v">42 nits</span></div>
              <div style="margin-top:8px;">
                <div style="font-size:12px;color:var(--text2);margin-bottom:4px;">Saturação do perfil MHC2</div>
                <select class="select" id="hdr-keep-sat">
                  <option value="0" ${st.hdrKeepSat === 0 ? 'selected' : ''}>Saturação neutra</option>
                  <option value="1" ${st.hdrKeepSat === 1 ? 'selected' : ''}>Manter reforço de 20%</option>
                </select>
              </div>
            </div>
          </div>
          <div style="display:flex;justify-content:space-between;align-items:center;gap:12px;padding-top:6px;border-top:1px solid var(--line);flex-wrap:wrap;">
            ${!st.hdrCalHonest
              ? '<div style="font-size:12.5px;color:var(--warn);flex:1;">A forma não sumiu antes de 4000 nits: a TV está suavizando em vez de cortar, e o resultado não é confiável. Desligue o mapeamento dinâmico ou use HGIG e repita.</div>'
              : '<div></div>'}
            <div style="display:flex;gap:10px;">
              <button class="btn" id="hdr-cal-drop">Descartar</button>
              ${st.hdrCalHonest ? '<button class="btn primary" id="hdr-cal-save">Salvar e ativar</button>' : ''}
            </div>
          </div>
        </div>
      ` : `
        <div class="card active-cyan" style="display:flex;flex-direction:column;gap:12px;">
          <div class="card-head" style="margin-bottom:0;">
            <div style="display:flex;align-items:center;gap:8px;">
              <h2 class="card-title">Calibração própria</h2>
              <span class="badge ${st.hdrModeOn === 2 ? 'ok' : 'warn'}">${st.hdrModeOn === 2 ? 'HDR ligado' : 'HDR desligado'}</span>
            </div>
          </div>
          <div style="font-size:13px;color:var(--text2);line-height:1.5;">
            Você ajusta os padrões a olho e o Prisma grava o resultado como perfil de HDR. Antes de começar, deixe a TV no modo de imagem em que você joga, desligue o mapeamento dinâmico (use HGIG se houver), desligue a luz noturna do Windows e deixe a sala como quando você joga. Leva cerca de 5 minutos e abre em tela cheia.
          </div>
          <div style="display:flex;align-items:center;justify-content:space-between;gap:14px;flex-wrap:wrap;">
            <div style="display:flex;align-items:center;gap:10px;">
              <span style="font-size:13px;color:var(--muted);">Modo de imagem da TV</span>
              <select class="select" id="hdr-tv-mode" style="width:190px;">
                ${tvModes.map((m, i) => `<option value="${i}" ${st.hdrTvMode === i ? 'selected' : ''}>${esc(m)}</option>`).join('')}
              </select>
            </div>
            ${st.hdrModeOn === 2
              ? '<button class="btn primary" id="hdr-cal-start">Começar calibração</button>'
              : '<span style="font-size:13px;color:var(--warn);font-weight:500;">Ligue o HDR para calibrar.</span>'}
          </div>
        </div>
      `}

      <div class="card" style="display:flex;flex-direction:column;gap:8px;">
        <div class="card-head" style="margin-bottom:2px;">
          <h2 class="card-title">Perfis do Prisma</h2>
          <span class="card-sub">LG OLED42C3PSA</span>
        </div>
        ${st.hdrProfiles.map((p) => {
          const active = p.file === st.hdrActiveProfile;
          return `
            <div style="display:flex;align-items:center;justify-content:space-between;gap:12px;padding:9px 12px;border-radius:9px;background:${active ? 'rgba(114,198,255,0.09)' : 'var(--bg)'};border:1px solid ${active ? 'var(--accent-bd)' : 'var(--line)'};">
              <strong style="width:130px;font-size:13.5px;">${esc(p.mode)}</strong>
              <span style="flex:1;font-size:13px;color:var(--text2);">Pico ${fmtNits(p.peak)} · Tela cheia ${fmtNits(p.full)} · Preto ${fmtNits(p.black)} nits</span>
              ${active
                ? '<span class="badge ok">Ativo</span>'
                : `<button class="btn sm" data-hdr-use="${esc(p.file)}">Ativar</button>`}
            </div>
          `;
        }).join('')}
        ${st.hdrPrevProfile && st.hdrPrevProfile !== st.hdrActiveProfile ? `
          <div style="display:flex;align-items:center;justify-content:space-between;padding-top:8px;border-top:1px solid var(--line);font-size:12.5px;color:var(--muted);">
            <span>Perfil anterior: ${esc(st.hdrPrevProfile)}</span>
            <button class="btn sm" id="hdr-use-prev">Voltar</button>
          </div>
        ` : ''}
      </div>
    `;
  }

  function renderHdrDisplay() {
    return `
      <div class="grid-2">
        <div class="card active-cyan">
          <div class="card-head">
            <h2 class="card-title">Tela</h2>
            <div style="display:flex;gap:6px;">
              <span class="badge ${st.hdrModeOn === 2 ? 'ok' : 'warn'}">${st.hdrModeOn === 2 ? 'HDR ligado' : 'HDR desligado'}</span>
              <span class="badge cyan">800 nits</span>
              ${st.hdrEdidOverride ? '<span class="badge warn">EDID</span>' : ''}
            </div>
          </div>
          <div class="kv-row"><span class="kv-k">Modo</span><span class="kv-v" style="color:${st.hdrModeOn === 2 ? 'var(--ok)' : 'var(--text)'};">${st.hdrModeOn === 2 ? 'HDR ligado' : 'HDR desligado'}</span></div>
          <div class="kv-row"><span class="kv-k">Nome</span><span class="kv-v">LG OLED42C3PSA</span></div>
          <div class="kv-row"><span class="kv-k">Imagem</span><span class="kv-v">3840 × 2160 · 120,00 Hz</span></div>
          <div class="kv-row"><span class="kv-k">Profundidade</span><span class="kv-v">10 bits</span></div>
          ${st.hdrModeOn === 2 ? '<div class="kv-row"><span class="kv-k">Brilho do SDR</span><span class="kv-v">200 nits</span></div>' : ''}
        </div>

        <div class="card">
          <div class="card-head">
            <h2 class="card-title">Perfil de calibração</h2>
            <span class="badge cyan">800 nits</span>
          </div>
          <div class="kv-row"><span class="kv-k">Arquivo</span><span class="kv-v">${esc(st.hdrActiveProfile)}</span></div>
          <div class="kv-row"><span class="kv-k">Data</span><span class="kv-v">2026-11-18</span></div>
          <div class="kv-row"><span class="kv-k">Saturação</span><span class="kv-v">Neutra</span></div>
          <div class="kv-row"><span class="kv-k">Curva</span><span class="kv-v">Neutra</span></div>
          <div class="kv-row"><span class="kv-k">Cores primárias</span><span class="kv-v" style="color:var(--ok);">Conferem com a tela</span></div>
        </div>
      </div>

      <div class="card">
        <div class="card-head" style="margin-bottom:6px;">
          <h2 class="card-title">Brilho declarado, em nits</h2>
          <span class="card-sub">Comparativo entre EDID da tela, perfil ICC/MHC2 e API do Windows</span>
        </div>
        <table class="tbl">
          <thead>
            <tr>
              <th>Origem</th>
              <th style="text-align:right;">Pico</th>
              <th style="text-align:right;">Tela cheia</th>
              <th style="text-align:right;">Preto</th>
            </tr>
          </thead>
          <tbody>
            <tr><td>Ficha enviada pela tela</td><td style="text-align:right;">800</td><td style="text-align:right;">150</td><td style="text-align:right;">0,0001</td></tr>
            <tr><td>${st.hdrEdidOverride ? 'Override de EDID em uso' : 'Ficha em uso no Windows'}</td><td style="text-align:right;">800</td><td style="text-align:right;">150</td><td style="text-align:right;">0,0001</td></tr>
            <tr><td>Perfil de calibração</td><td style="text-align:right;">800</td><td style="text-align:right;">155</td><td style="text-align:right;">0,0001</td></tr>
            <tr><td>Bloco Dolby Vision</td><td style="text-align:right;">800</td><td style="text-align:right;">150</td><td style="text-align:right;">0,0001</td></tr>
            <tr><td style="font-weight:600;color:var(--accent);">O que o Windows informa aos jogos agora</td><td style="text-align:right;font-weight:600;">800</td><td style="text-align:right;font-weight:600;">155</td><td style="text-align:right;font-weight:600;">0,0001</td></tr>
          </tbody>
        </table>
      </div>

      <div class="grid-2">
        <div class="card">
          <div class="card-head"><h2 class="card-title">Dolby Vision</h2></div>
          <div class="kv-row"><span class="kv-k">A tela declara</span><span class="kv-v">Sim</span></div>
          <div class="kv-row"><span class="kv-k">Modos</span><span class="kv-v">Guiado pela tela e baixa latência 4:4:4</span></div>
          <div class="kv-row"><span class="kv-k">HDR salvo no Windows</span><span class="kv-v">HDR10</span></div>
          <div class="kv-row"><span class="kv-k">Extensão da Store</span><span class="kv-v">Instalada</span></div>
        </div>

        <div class="card">
          <div class="card-head">
            <h2 class="card-title">Som</h2>
            <button class="btn sm" id="hdr-sync-btn" ${st.hdrSyncRunning ? 'disabled' : ''}>${st.hdrSyncRunning ? 'Medindo…' : 'Medir atraso'}</button>
          </div>
          <div class="kv-row"><span class="kv-k">Saída padrão</span><span class="kv-v">LG OLED42C3PSA (HDMI)</span></div>
          <div class="kv-row"><span class="kv-k">Som espacial</span><span class="kv-v">Dolby Atmos for Home Theater</span></div>
          <div class="kv-row"><span class="kv-k">Mistura do Windows</span><span class="kv-v">8 canais · 48 kHz</span></div>
          <div class="kv-row"><span class="kv-k">App Dolby Access</span><span class="kv-v">Instalado</span></div>
          <div class="kv-row"><span class="kv-k">Canais aceitos</span><span class="kv-v">PCM 8 · AC3 6 · E-AC3 8 · TrueHD 8</span></div>
          ${st.hdrSyncResults.map((r) => `<div class="kv-row"><span class="kv-k">Atraso medido</span><span class="kv-v" style="color:var(--accent);">${esc(r.fmt)}: ${r.ms} ms</span></div>`).join('')}
        </div>
      </div>
    `;
  }

  function bindHdr(el, ctx) {
    el.querySelectorAll('[data-hdr-tab]').forEach((b) => b.addEventListener('click', () => { st.hdrTab = b.dataset.hdrTab; ctx.rerender(); }));
    el.querySelector('#hdr-screen-sel')?.addEventListener('change', (e) => { st.hdrScreenIdx = +e.target.value; ctx.rerender(); });
    el.querySelector('#hdr-game-pick')?.addEventListener('change', (e) => { st.hdrGameIdx = +e.target.value; ctx.rerender(); });

    const g = st.hdrGames[st.hdrGameIdx] || st.hdrGames[0];
    el.querySelector('#hdr-game-mode')?.addEventListener('change', (e) => { g.mode = +e.target.value; ctx.rerender(); });
    el.querySelector('#hdr-game-native')?.addEventListener('change', (e) => { g.native = [0, 3, 4][+e.target.value]; ctx.rerender(); });
    el.querySelector('#hdr-ac-off')?.addEventListener('click', () => { g.acOff = !g.acOff; ctx.rerender(); });
    el.querySelector('#hdr-mods-add')?.addEventListener('click', () => { g.mods = 'D:\\Games\\Mods\\dll\\offline'; ctx.toast('Gancho colocado na pasta de mods'); ctx.rerender(); });
    el.querySelector('#hdr-mods-rm')?.addEventListener('click', () => { g.mods = ''; ctx.toast('Gancho removido da pasta de mods'); ctx.rerender(); });
    el.querySelector('#hdr-way')?.addEventListener('change', (e) => { g.autoWay = e.target.value === 'auto'; ctx.rerender(); });
    el.querySelectorAll('[data-hdr-knob]').forEach((inp) => inp.addEventListener('input', (e) => { g.vals[inp.dataset.hdrKnob] = Number(e.target.value); ctx.rerender(); }));
    el.querySelector('#hdr-reset-auto')?.addEventListener('click', () => { g.autoWay = true; g.vals = { ...g.base }; ctx.toast('Sliders restaurados para a base automática'); ctx.rerender(); });

    el.querySelector('#hdr-tv-mode')?.addEventListener('change', (e) => { st.hdrTvMode = +e.target.value; ctx.rerender(); });
    el.querySelector('#hdr-cal-start')?.addEventListener('click', () => { st.hdrCalPhase = 'review'; ctx.toast('Calibração simulada concluída — confira o resultado'); ctx.rerender(); });
    el.querySelector('#hdr-keep-sat')?.addEventListener('change', (e) => { st.hdrKeepSat = +e.target.value; ctx.rerender(); });
    el.querySelector('#hdr-cal-drop')?.addEventListener('click', () => { st.hdrCalPhase = 'idle'; ctx.rerender(); });
    el.querySelector('#hdr-cal-save')?.addEventListener('click', () => { st.hdrCalPhase = 'idle'; ctx.toast('Perfil MHC2 salvo e ativado no Windows'); ctx.rerender(); });
    el.querySelectorAll('[data-hdr-use]').forEach((b) => b.addEventListener('click', () => { st.hdrActiveProfile = b.dataset.hdrUse; ctx.toast('Perfil ativado nesta tela'); ctx.rerender(); }));
    el.querySelector('#hdr-use-prev')?.addEventListener('click', () => { st.hdrActiveProfile = st.hdrPrevProfile; ctx.toast('Voltou para o perfil anterior'); ctx.rerender(); });
    el.querySelector('#hdr-sync-btn')?.addEventListener('click', () => {
      st.hdrSyncResults.unshift({ fmt: 'Nova medição', ms: 13 });
      if (st.hdrSyncResults.length > 3) st.hdrSyncResults.pop();
      ctx.toast('Atraso áudio/vídeo medido: 13 ms');
      ctx.rerender();
    });
  }

  return {
    screens: [screenGames, screenMeter, screenFullscreen, screenHdr],
  };
})();

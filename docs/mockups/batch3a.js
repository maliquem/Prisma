// Lote 3A — Mockups 100% fiéis às funções reais de:
// 1) Monitor (src/pages/monitor.rs)
// 2) Desempenho (src/pages/perf.rs)
// 3) Discos e redes (src/pages/storage.rs + src/sys/disks.rs)
// 4) Espaço em disco (src/pages/analyze.rs)

window.PRISMA_BATCH3A = (() => {
  const esc = (s) =>
    String(s ?? '').replace(/[&<>"']/g, (m) => ({
      '&': '&amp;',
      '<': '&lt;',
      '>': '&gt;',
      '"': '&quot;',
      "'": '&#39;',
    }[m]));

  const fmtPt = (n, d = 1) => Number(n).toFixed(d).replace('.', ',');

  function fmtMem(bytes) {
    if (bytes >= 1 << 30) return `${fmtPt(bytes / (1 << 30), 1)} GB`;
    if (bytes >= 1 << 20) return `${Math.round(bytes / (1 << 20))} MB`;
    if (bytes >= 1 << 10) return `${Math.round(bytes / (1 << 10))} KB`;
    return `${bytes} B`;
  }

  function fmtRate(bps) {
    if (bps >= 1 << 20) return `${fmtPt(bps / (1 << 20), 1)} MB/s`;
    if (bps >= 1 << 10) return `${Math.round(bps / (1 << 10))} KB/s`;
    return `${bps} B/s`;
  }

  function fmtPct(v) {
    return v >= 10 ? `${Math.round(v)}%` : `${fmtPt(v, 1)}%`;
  }

  function fmtDiskSize(bytes) {
    if (bytes >= 1e12) return `${fmtPt(bytes / 1e12, 1)} TB`;
    return `${Math.round(bytes / 1e9)} GB`;
  }

  function fmtHours(h) {
    if (h >= 24 * 365) return `${h} h (${fmtPt(h / (24 * 365), 1)} anos)`;
    return `${h} h`;
  }

  function areaSparkSvg(vals, stroke, fillId, opts = {}) {
    const w = opts.w || 220;
    const h = opts.h || 34;
    const maxVal = opts.max || 100;
    const grid = Boolean(opts.grid);
    const list = vals && vals.length > 1 ? vals : [0, 0];
    const dx = w / (list.length - 1);
    const pts = list.map((v, i) => {
      const clamped = Math.max(0, Math.min(maxVal, Number(v) || 0));
      return [+(i * dx).toFixed(1), +(h - (clamped / maxVal) * (h - 6) - 3).toFixed(1)];
    });
    const line = pts.map((p, i) => (i === 0 ? 'M' : 'L') + p[0] + ',' + p[1]).join(' ');
    const area = line + ` L${w},${h} L0,${h} Z`;
    const last = pts[pts.length - 1];
    const gridLines = grid
      ? [0.25, 0.5, 0.75]
          .map((f) => `<line x1="0" y1="${(h * f).toFixed(1)}" x2="${w}" y2="${(h * f).toFixed(1)}" stroke="rgba(37,44,59,0.85)" stroke-width="1"/>`)
          .join('')
      : '';
    return `<svg class="${opts.cls || 'kpi-spark'}" viewBox="0 0 ${w} ${h}" preserveAspectRatio="none" style="${opts.style || ''}">
      <defs>
        <linearGradient id="${fillId}" x1="0" y1="0" x2="0" y2="1">
          <stop offset="0%" stop-color="${stroke}" stop-opacity="0.26"/>
          <stop offset="100%" stop-color="${stroke}" stop-opacity="0.0"/>
        </linearGradient>
      </defs>
      ${gridLines}
      <path d="${area}" fill="url(#${fillId})"/>
      <path d="${line}" fill="none" stroke="${stroke}" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>
      <circle cx="${last[0]}" cy="${last[1]}" r="2.6" fill="${stroke}"/>
    </svg>`;
  }

  // ==================== DADOS SIMULADOS COMPARTILHADOS (MONITOR & DESEMPENHO) ====================
  const GB = 1024 ** 3;
  const MB = 1024 ** 2;
  const ENGINE_NAMES = ['3D', 'Copy', 'Encode', 'Decode', 'Compute'];
  const PRIO_NAMES = { 24: 'Tempo real', 13: 'Alta', 10: 'Acima do normal', 8: 'Normal', 6: 'Abaixo do normal', 4: 'Baixa', 0: '—' };

  const sysSnap = {
    cpuName: 'AMD Ryzen 7 7800X3D',
    gpuName: 'NVIDIA GeForce RTX 4070 SUPER',
    ramTotal: 32 * GB,
    ramKind: 'DDR5',
    ramSpeed: 6000,
    ramSlotsUsed: 2,
    ramSlotsTotal: 4,
    cpu: 44.2,
    ghz: 4.92,
    baseMhz: 4200,
    cpuTemp: 64,
    pawnioInstalled: true,
    procCount: 184,
    threadCount: 2418,
    uptimeText: '2d 14h 18m',
    ramUsed: Math.round(18.6 * GB),
    ramModified: Math.round(0.9 * GB),
    ramStandby: Math.round(7.4 * GB),
    ramFree: Math.round(5.1 * GB),
    commitTotal: Math.round(23.8 * GB),
    commitLimit: Math.round(48.0 * GB),
    systemCache: Math.round(6.8 * GB),
    kernelPaged: Math.round(0.72 * GB),
    kernelNonpaged: Math.round(0.38 * GB),
    sharedVram: Math.round(1.1 * GB),
    vramBudget: Math.round(11.1 * GB),
    netOk: true,
    gpu: {
      util: 88,
      used: Math.round(9.4 * GB),
      total: 12 * GB,
      temp: 68,
      fan: 52,
      mhz: 2685,
      maxMhz: 2790,
      memMhz: 10501,
      memUtil: 76,
      watts: 196,
      powerLimit: 220,
      reason: 'Nenhum', // Nenhum | Limite de energia | Temperatura | Lentidão do hardware | Ociosa
      hasNvidia: true,
    },
    eng: [84.0, 12.5, 4.0, 1.2, 18.6],
    threads: [62, 28, 86, 42, 54, 18, 92, 46, 38, 22, 44, 16, 30, 12, 24, 14],
    threadPerf: [112, 98, 118, 102, 108, 92, 119, 104, 100, 90, 102, 88, 94, 86, 92, 85],
    histCpu: [20, 24, 32, 40, 48, 42, 45, 50, 43, 44],
    histGpu: [18, 42, 74, 86, 90, 88, 91, 87, 89, 88],
    histRam: [42, 46, 51, 55, 57, 58, 57, 59, 58, 58],
    histVram: [22, 44, 68, 76, 78, 77, 79, 78, 79, 78],
    histGclock: [42, 64, 88, 95, 96, 95, 96, 95, 96, 96],
    histGtemp: [46, 54, 62, 66, 67, 68, 68, 69, 68, 68],
    histEng: [
      [14, 38, 70, 82, 86, 84, 87, 83, 85, 84],
      [2, 6, 14, 10, 12, 11, 15, 13, 12, 13],
      [0, 2, 5, 4, 4, 3, 5, 4, 4, 4],
      [0, 1, 2, 1, 1, 2, 1, 1, 1, 1],
      [4, 9, 15, 18, 20, 19, 18, 17, 19, 19],
    ],
  };

  const PROCS_BASE = [
    { exe: 'Cyberpunk2077.exe', name: 'Cyberpunk 2077', ico: 'CP', group: 0, pids: [14820], path: 'D:\\Jogos\\Cyberpunk 2077\\bin\\x64\\Cyberpunk2077.exe', cpu: 31.4, hot: 92.0, threads: 38, prio: 13, ram: Math.round(8.4 * GB), gpu: 82.0, vram: Math.round(7.6 * GB), vramPeak: Math.round(8.1 * GB), shared: Math.round(0.4 * GB), eng: [79.0, 9.2, 0.0, 0.0, 16.4], disk: Math.round(14.2 * MB), net: Math.round(48 * 1024), system: false },
    { exe: 'chrome.exe', name: 'Google Chrome', ico: 'Ch', group: 0, pids: [4120, 4492, 5018, 5240, 5684, 6102, 6890, 7124], path: 'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe', cpu: 4.8, hot: 18.0, threads: 114, prio: 8, ram: Math.round(3.2 * GB), gpu: 2.1, vram: Math.round(520 * MB), vramPeak: Math.round(690 * MB), shared: Math.round(180 * MB), eng: [1.8, 0.5, 0.0, 0.8, 0.2], disk: Math.round(1.8 * MB), net: Math.round(640 * 1024), system: false },
    { exe: 'obs64.exe', name: 'OBS Studio', ico: 'OB', group: 0, pids: [9340], path: 'C:\\Program Files\\obs-studio\\bin\\64bit\\obs64.exe', cpu: 3.1, hot: 14.5, threads: 42, prio: 10, ram: Math.round(0.9 * GB), gpu: 4.2, vram: Math.round(410 * MB), vramPeak: Math.round(460 * MB), shared: Math.round(95 * MB), eng: [1.6, 2.2, 4.0, 0.0, 1.4], disk: Math.round(8.4 * MB), net: 0, system: false },
    { exe: 'Discord.exe', name: 'Discord', ico: 'Dc', group: 0, pids: [8112, 8240, 8396], path: 'C:\\Users\\Jael\\AppData\\Local\\Discord\\app-1.0\\Discord.exe', cpu: 1.6, hot: 8.2, threads: 46, prio: 8, ram: Math.round(0.75 * GB), gpu: 0.8, vram: Math.round(180 * MB), vramPeak: Math.round(240 * MB), shared: Math.round(64 * MB), eng: [0.6, 0.1, 0.0, 0.4, 0.0], disk: Math.round(120 * 1024), net: Math.round(185 * 1024), system: false },
    { exe: 'Spotify.exe', name: 'Spotify', ico: 'Sp', group: 1, pids: [10420, 10512, 10688], path: 'C:\\Users\\Jael\\AppData\\Roaming\\Spotify\\Spotify.exe', cpu: 0.7, hot: 4.0, threads: 32, prio: 8, ram: Math.round(420 * MB), gpu: 0.2, vram: Math.round(72 * MB), vramPeak: Math.round(96 * MB), shared: Math.round(28 * MB), eng: [0.2, 0.0, 0.0, 0.0, 0.0], disk: Math.round(64 * 1024), net: Math.round(92 * 1024), system: false },
    { exe: 'nvcontainer.exe', name: 'NVIDIA Container', ico: 'NV', group: 1, pids: [3180, 3212], path: 'C:\\Program Files\\NVIDIA Corporation\\NvContainer\\nvcontainer.exe', cpu: 0.5, hot: 2.8, threads: 18, prio: 8, ram: Math.round(148 * MB), gpu: 0.3, vram: Math.round(48 * MB), vramPeak: Math.round(64 * MB), shared: Math.round(24 * MB), eng: [0.0, 0.3, 0.0, 0.0, 0.2], disk: 0, net: 0, system: false },
    { exe: 'Steam.exe', name: 'Steam Client', ico: 'St', group: 1, pids: [6420, 6508, 6612, 6714], path: 'C:\\Program Files (x86)\\Steam\\steam.exe', cpu: 0.9, hot: 5.4, threads: 52, prio: 8, ram: Math.round(540 * MB), gpu: 0.4, vram: Math.round(112 * MB), vramPeak: Math.round(160 * MB), shared: Math.round(40 * MB), eng: [0.4, 0.1, 0.0, 0.0, 0.0], disk: Math.round(310 * 1024), net: Math.round(44 * 1024), system: false },
    { exe: 'dwm.exe', name: 'Gerenciador de Janelas da Área de Trabalho', ico: 'Dw', group: 2, pids: [1428], path: 'C:\\Windows\\System32\\dwm.exe', cpu: 1.2, hot: 6.1, threads: 16, prio: 13, ram: Math.round(260 * MB), gpu: 1.4, vram: Math.round(390 * MB), vramPeak: Math.round(440 * MB), shared: Math.round(180 * MB), eng: [1.1, 0.2, 0.0, 0.0, 0.4], disk: 0, net: 0, system: true },
    { exe: 'explorer.exe', name: 'Explorador de Arquivos', ico: 'Ex', group: 2, pids: [4012], path: 'C:\\Windows\\explorer.exe', cpu: 0.4, hot: 2.5, threads: 64, prio: 8, ram: Math.round(190 * MB), gpu: 0.1, vram: Math.round(88 * MB), vramPeak: Math.round(110 * MB), shared: Math.round(42 * MB), eng: [0.1, 0.0, 0.0, 0.0, 0.0], disk: Math.round(82 * 1024), net: 0, system: true },
    { exe: 'svchost.exe', name: 'Host de Serviço do Windows', ico: 'Sv', group: 2, pids: [912, 1044, 1188, 1292, 1410, 1524], path: 'C:\\Windows\\System32\\svchost.exe', cpu: 0.6, hot: 3.2, threads: 94, prio: 8, ram: Math.round(380 * MB), gpu: 0.0, vram: 0, vramPeak: 0, shared: 0, eng: [0, 0, 0, 0, 0], disk: Math.round(520 * 1024), net: Math.round(28 * 1024), system: true },
  ];

  // ==================== ESTADO DAS 4 TELAS ====================
  const st = {
    // 1. Monitor
    monTab: 0, // 0 Programas, 1 Detalhes
    monSort: 0, // 0 CPU, 1 RAM, 2 GPU, 3 VRAM, 4 Disco, 5 Rede, 6 Nome
    monSearch: '',
    monFilter: null, // exe string when "Ir para detalhes"
    monSelExe: 'Cyberpunk2077.exe',
    monSelPid: 14820,
    monModal: null, // null | { kind: 'proc-end' | 'explorer' }
    monMenu: null, // null | { exe, pid, x, y }
    monProcs: PROCS_BASE.map((p) => ({ ...p, pids: [...p.pids], eng: [...p.eng] })),

    // 2. Desempenho
    perfTab: 0, // 0 GPU, 1 CPU, 2 RAM, 3 VRAM
    perfAlways: true,
    perfSel: 'Cyberpunk2077.exe',
    perfNoNv: false,
    perfModal: null, // null | { exe }

    // 3. Discos e redes
    storeTab: 0, // 0 Discos, 1 Redes
    storeLoading: false,
    diskSel: 0,
    diskView: 0, // 0 Saúde, 1 Ferramentas
    diskVolIdx: 0,
    diskSheet: null, // null | { kind, disk, volIdx, fs, label, quick, sectors, size, to, typed }
    diskRun: null, // null | { title, kind, done, elapsed, range, lines }
    disks: [
      {
        number: 0,
        name: 'Samsung SSD 990 PRO 2TB',
        serial: 'S69ENX0T814291A',
        kind: 'SSD',
        bus: 'NVMe',
        size: 2000 * 1e9,
        read: 184 * MB,
        write: 42 * MB,
        active: 14,
        hist: [4, 8, 12, 18, 22, 15, 11, 16, 14, 14],
        health: {
          level: 'Good',
          temp: 42,
          hours: 3420,
          summary: 'Íntegro · Sem blocos com erro nos últimos 30 dias.',
          details: [
            ['Desgaste restante', '98%'],
            ['Total gravado', '18,4 TB'],
            ['Controladora', 'NVMe 2.0 PCIe 4.0 x4'],
            ['Leituras críticas', '0 erros'],
          ],
        },
        volumes: [
          { letter: 'C', label: 'Sistema', total: 500 * 1e9, free: 182 * 1e9, isWindows: true, onSystemDisk: true, prismaOn: true },
          { letter: 'D', label: 'Jogos', total: 1500 * 1e9, free: 410 * 1e9, isWindows: false, onSystemDisk: true, prismaOn: false },
        ],
      },
      {
        number: 1,
        name: 'WDC WD40EZRZ-00GXCB0',
        serial: 'WD-WCC7K4RL9128',
        kind: 'HD',
        bus: 'SATA',
        size: 4000 * 1e9,
        read: 12 * MB,
        write: 68 * MB,
        active: 48,
        hist: [18, 24, 38, 52, 60, 44, 49, 54, 46, 48],
        health: {
          level: 'Warn',
          temp: 51,
          hours: 14820,
          summary: '3 blocos com erro em 30 dias, o último em 2026-12-10 18:42.',
          details: [
            ['Setores realocados', '12'],
            ['Blocos com erro (30 dias)', '3'],
            ['Taxa de rotação', '5400 RPM'],
          ],
        },
        volumes: [
          { letter: 'E', label: 'Arquivos', total: 4000 * 1e9, free: 280 * 1e9, isWindows: false, onSystemDisk: false, prismaOn: false },
        ],
      },
      {
        number: 2,
        name: 'SanDisk Extreme Portable',
        serial: 'SDSSDE61-1T00-9914',
        kind: 'SSD',
        bus: 'USB',
        size: 1000 * 1e9,
        read: 0,
        write: 0,
        active: 0,
        hist: [0, 2, 0, 0, 1, 0, 0, 0, 0, 0],
        health: {
          level: 'Unknown',
          temp: null,
          hours: null,
          summary: 'Bridge USB não repassa atributos SMART ao Windows.',
          details: [['Interface', 'USB 3.2 Gen 2 (UASP)']],
        },
        volumes: [],
      },
    ],
    nets: [
      { name: 'Ethernet', desc: 'Intel(R) Ethernet Controller I225-V', up: true, speed: 2_500_000_000, ip: '192.168.1.42', downRate: 14.8 * MB, upRate: 1.9 * MB, totalDown: 48.2 * GB, totalUp: 6.4 * GB, hist: [12, 18, 26, 42, 34, 28, 39, 31, 29, 32] },
      { name: 'Wi-Fi 6E', desc: 'Intel(R) Wi-Fi 6E AX211 160MHz', up: false, speed: 0, ip: '', downRate: 0, upRate: 0, totalDown: 1.2 * GB, totalUp: 0.3 * GB, hist: [0, 0, 0, 0, 0, 0, 0, 0, 0, 0] },
      { name: 'vEthernet (WSL)', desc: 'Hyper-V Virtual Ethernet Adapter', up: true, speed: 10_000_000_000, ip: '172.24.112.1', downRate: 24 * 1024, upRate: 12 * 1024, totalDown: 620 * MB, totalUp: 185 * MB, hist: [2, 4, 3, 2, 5, 3, 2, 3, 2, 2] },
    ],

    // 4. Espaço em disco
    scanPhase: 'ready', // 'empty' | 'scanning' | 'ready'
    scanDrive: 1, // 0: C:, 1: D:, 2: E:
    scanDrives: ['C', 'D', 'E'],
    scanUsedMft: true,
    scanFilesCount: 418920,
    scanElapsed: 1.8,
    scanProgressDone: 482100,
    scanProgressTotal: 640000,
    scanTab: 0, // 0 Pastas, 1 Maiores arquivos, 2 Tipo (.ext)
    scanAt: 'root', // folder key
    scanSel: 'cp2077',
    scanActiveType: 'pak',
    scanPick: ['p1', 'p2'],
    scanAnchor: 0,
    scanElevated: true,
    scanDeleting: false,
    scanDelDone: 0,
    scanDelTotal: 0,
    scanDelRecycle: true,
    scanModal: null, // null | { kind: 'del' | 'purge' | 'sys' | 'fails' }
    scanMenu: null, // null | { id }
    scanFolders: {
      root: {
        name: 'D:\\',
        path: 'D:\\',
        parent: null,
        size: 1090 * GB,
        children: ['jogos', 'capturas', 'projetos', 'pagefile', 'backups'],
      },
      jogos: {
        name: 'Jogos',
        path: 'D:\\Jogos',
        parent: 'root',
        size: 742 * GB,
        children: ['cp2077', 'elden', 'baldurs', 'silenthill', 'shaders'],
      },
      capturas: {
        name: 'Capturas e Vídeos',
        path: 'D:\\Capturas e Vídeos',
        parent: 'root',
        size: 184 * GB,
        children: ['clip1', 'clip2', 'rawvod'],
      },
      projetos: {
        name: 'Projetos Recomp',
        path: 'D:\\Projetos Recomp',
        parent: 'root',
        size: 98 * GB,
        children: ['isos', 'builds'],
      },
      backups: {
        name: 'Backups antigos',
        path: 'D:\\Backups antigos',
        parent: 'root',
        size: 50 * GB,
        children: ['img_win'],
      },
    },
    scanNodes: {
      jogos: { id: 'jogos', name: 'Jogos', path: 'D:\\Jogos', parent: 'root', isDir: true, size: 742 * GB },
      capturas: { id: 'capturas', name: 'Capturas e Vídeos', path: 'D:\\Capturas e Vídeos', parent: 'root', isDir: true, size: 184 * GB },
      projetos: { id: 'projetos', name: 'Projetos Recomp', path: 'D:\\Projetos Recomp', parent: 'root', isDir: true, size: 98 * GB },
      backups: { id: 'backups', name: 'Backups antigos', path: 'D:\\Backups antigos', parent: 'root', isDir: true, size: 50 * GB },
      pagefile: { id: 'pagefile', name: 'pagefile.sys', path: 'D:\\pagefile.sys', parent: 'root', isDir: false, protected: true, size: 16 * GB },

      cp2077: { id: 'cp2077', name: 'Cyberpunk 2077', path: 'D:\\Jogos\\Cyberpunk 2077', parent: 'jogos', isDir: false, size: 214 * GB },
      elden: { id: 'elden', name: 'ELDEN RING', path: 'D:\\Jogos\\ELDEN RING', parent: 'jogos', isDir: false, size: 168 * GB },
      baldurs: { id: 'baldurs', name: "Baldur's Gate 3", path: 'D:\\Jogos\\Baldur\'s Gate 3', parent: 'jogos', isDir: false, size: 146 * GB },
      silenthill: { id: 'silenthill', name: 'Silent Hill 2', path: 'D:\\Jogos\\Silent Hill 2', parent: 'jogos', isDir: false, size: 118 * GB },
      shaders: { id: 'shaders', name: 'ShaderCache_DX12', path: 'D:\\Jogos\\ShaderCache_DX12', parent: 'jogos', isDir: false, size: 96 * GB },

      clip1: { id: 'clip1', name: 'Boss_Final_HDR_4K60.mp4', path: 'D:\\Capturas e Vídeos\\Boss_Final_HDR_4K60.mp4', parent: 'capturas', isDir: false, size: 78 * GB },
      clip2: { id: 'clip2', name: 'FramePacing_Benchmark.mp4', path: 'D:\\Capturas e Vídeos\\FramePacing_Benchmark.mp4', parent: 'capturas', isDir: false, size: 64 * GB },
      rawvod: { id: 'rawvod', name: 'Stream_2026-12-08.mkv', path: 'D:\\Capturas e Vídeos\\Stream_2026-12-08.mkv', parent: 'capturas', isDir: false, size: 42 * GB },

      isos: { id: 'isos', name: 'Imagens_PS2_Dump', path: 'D:\\Projetos Recomp\\Imagens_PS2_Dump', parent: 'projetos', isDir: false, size: 62 * GB },
      builds: { id: 'builds', name: 'target_llvm_lto', path: 'D:\\Projetos Recomp\\target_llvm_lto', parent: 'projetos', isDir: false, size: 36 * GB },
      img_win: { id: 'img_win', name: 'Windows_Snapshot_2025.vhdx', path: 'D:\\Backups antigos\\Windows_Snapshot_2025.vhdx', parent: 'backups', isDir: false, size: 50 * GB },
    },
    scanLargest: [
      { id: 'lg1', name: 'Windows_Snapshot_2025.vhdx', path: 'D:\\Backups antigos\\Windows_Snapshot_2025.vhdx', size: 50 * GB },
      { id: 'lg2', name: 'Boss_Final_HDR_4K60.mp4', path: 'D:\\Capturas e Vídeos\\Boss_Final_HDR_4K60.mp4', size: 44 * GB },
      { id: 'lg3', name: 'pakchunk0-WindowsNoEditor.pak', path: 'D:\\Jogos\\Silent Hill 2\\SHProto\\Content\\Paks\\pakchunk0-WindowsNoEditor.pak', size: 39.4 * GB },
      { id: 'lg4', name: 'Textures_HighRes.archive', path: 'D:\\Jogos\\Cyberpunk 2077\\archive\\pc\\content\\Textures_HighRes.archive', size: 34.8 * GB },
      { id: 'lg5', name: 'Data0.bdt', path: 'D:\\Jogos\\ELDEN RING\\Game\\Data0.bdt', size: 28.2 * GB },
      { id: 'lg6', name: 'pagefile.sys', path: 'D:\\pagefile.sys', size: 16 * GB, protected: true },
    ],
    scanTypes: [
      { ext: 'pak', files: 312, size: 412 * GB },
      { ext: 'archive', files: 184, size: 214 * GB },
      { ext: 'mp4', files: 94, size: 184 * GB },
      { ext: 'bdt', files: 28, size: 112 * GB },
      { ext: 'vhdx', files: 3, size: 68 * GB },
      { ext: 'iso', files: 19, size: 62 * GB },
      { ext: '', files: 1840, size: 38 * GB },
    ],
    scanTypeFiles: {
      pak: [
        { id: 'p1', name: 'pakchunk0-WindowsNoEditor.pak', parentPath: 'D:\\Jogos\\Silent Hill 2\\SHProto\\Content\\Paks', size: 39.4 * GB, protected: false },
        { id: 'p2', name: 'pakchunk1-Optional4K.pak', parentPath: 'D:\\Jogos\\Silent Hill 2\\SHProto\\Content\\Paks', size: 24.8 * GB, protected: false },
        { id: 'p3', name: 'Gustav_Textures.pak', parentPath: "D:\\Jogos\\Baldur's Gate 3\\Data", size: 21.6 * GB, protected: false },
        { id: 'p4', name: 'Models_Legacy_Backup.pak', parentPath: 'D:\\Jogos\\ShaderCache_DX12\\Old', size: 14.2 * GB, protected: false },
        { id: 'p5', name: 'WindowsApps_Core.pak', parentPath: 'C:\\Program Files\\WindowsApps\\Runtime', size: 6.4 * GB, protected: true },
      ],
      archive: [
        { id: 'a1', name: 'Textures_HighRes.archive', parentPath: 'D:\\Jogos\\Cyberpunk 2077\\archive\\pc\\content', size: 34.8 * GB, protected: false },
        { id: 'a2', name: 'Audio_2_Soundbanks.archive', parentPath: 'D:\\Jogos\\Cyberpunk 2077\\archive\\pc\\content', size: 18.4 * GB, protected: false },
      ],
      mp4: [
        { id: 'm1', name: 'Boss_Final_HDR_4K60.mp4', parentPath: 'D:\\Capturas e Vídeos', size: 44.0 * GB, protected: false },
        { id: 'm2', name: 'FramePacing_Benchmark.mp4', parentPath: 'D:\\Capturas e Vídeos', size: 28.5 * GB, protected: false },
        { id: 'm3', name: 'Test_Lossless_120fps.mp4', parentPath: 'D:\\Capturas e Vídeos\\Rascunhos', size: 18.2 * GB, protected: false },
      ],
      bdt: [
        { id: 'b1', name: 'Data0.bdt', parentPath: 'D:\\Jogos\\ELDEN RING\\Game', size: 28.2 * GB, protected: false },
        { id: 'b2', name: 'Data1.bdt', parentPath: 'D:\\Jogos\\ELDEN RING\\Game', size: 22.1 * GB, protected: false },
      ],
      vhdx: [
        { id: 'v1', name: 'Windows_Snapshot_2025.vhdx', parentPath: 'D:\\Backups antigos', size: 50.0 * GB, protected: false },
      ],
      iso: [
        { id: 'i1', name: 'ShadowHearts_USA.iso', parentPath: 'D:\\Projetos Recomp\\Imagens_PS2_Dump', size: 4.3 * GB, protected: false },
        { id: 'i2', name: 'BreathOfFireIV_USA.bin', parentPath: 'D:\\Projetos Recomp\\Imagens_PS2_Dump', size: 0.7 * GB, protected: false },
      ],
      '': [
        { id: 'n1', name: 'shader_cache_dx12_blob', parentPath: 'D:\\Jogos\\ShaderCache_DX12', size: 12.4 * GB, protected: false },
        { id: 'n2', name: 'README_build', parentPath: 'D:\\Projetos Recomp\\target_llvm_lto', size: 0.4 * GB, protected: false },
      ],
    },
  };

  // ==================== HELPERS DE MONITOR / DESEMPENHO ====================
  function getIndividualProcs() {
    const out = [];
    for (const p of st.monProcs) {
      if (st.monFilter && p.exe.toLowerCase() !== st.monFilter.toLowerCase()) continue;
      if (p.pids.length === 1) {
        out.push({ ...p, pid: p.pids[0] });
      } else {
        p.pids.forEach((pid, idx) => {
          const w = idx === 0 ? 0.35 : 0.65 / (p.pids.length - 1);
          out.push({
            ...p,
            pid,
            pids: [pid],
            cpu: +(p.cpu * w).toFixed(1),
            ram: Math.round(p.ram * w),
            gpu: +(p.gpu * w).toFixed(1),
            vram: Math.round(p.vram * w),
            disk: Math.round(p.disk * w),
            net: Math.round(p.net * w),
          });
        });
      }
    }
    return out;
  }

  // ==================== 1. MONITOR ====================
  const MONITOR_GROUPS = ['Aplicativos', 'Em segundo plano', 'Processos do Windows'];

  const screenMonitor = {
    id: 'monitor',
    navPage: 'Monitor',
    label: '1. Monitor',
    rustFile: 'src/pages/monitor.rs',
    states: [
      {
        id: 'programas',
        label: 'Programas (por CPU)',
        apply: () => {
          st.monTab = 0;
          st.monSort = 0;
          st.monSearch = '';
          st.monFilter = null;
          st.monModal = null;
          st.monMenu = null;
        },
      },
      {
        id: 'grupos',
        label: 'Por nome (3 grupos)',
        apply: () => {
          st.monTab = 0;
          st.monSort = 6;
          st.monSearch = '';
          st.monFilter = null;
          st.monModal = null;
          st.monMenu = null;
        },
      },
      {
        id: 'detalhes',
        label: 'Detalhes (filtrado)',
        apply: () => {
          st.monTab = 1;
          st.monSort = 0;
          st.monSearch = '';
          st.monFilter = 'chrome.exe';
          st.monSelPid = 4120;
          st.monModal = null;
          st.monMenu = null;
        },
      },
      {
        id: 'confirm',
        label: 'Confirmar Finalizar / Explorer',
        apply: () => {
          st.monTab = 0;
          st.monSort = 0;
          st.monFilter = null;
          st.monSelExe = 'Cyberpunk2077.exe';
          st.monModal = { kind: 'proc-end', exe: 'Cyberpunk2077.exe', name: 'Cyberpunk 2077', count: 1 };
          st.monMenu = null;
        },
      },
    ],
    audit: [
      'Cabeçalho: <code>Monitor</code> + hardware (<code>threads · GPU · RAM</code>) + botões <code>Reiniciar o Explorer</code> (modal de confirmação <code>explorer</code>) e <code>Otimizar agora</code> (CTA único azul)',
      '4 KPIs clicáveis (<code>CPU</code>, <code>GPU</code>, <code>RAM</code>, <code>VRAM</code>) com sparkline suave, alerta <code>--rec</code> em ≥ 85% e clique abrindo a aba correspondente em <code>Desempenho</code>',
      'Abas segmentadas <code>Programas</code> / <code>Detalhes</code> + busca ao vivo por nome, arquivo ou prefixo de PID + filtro ativo (<code>Mostrando …</code>) vindo de <code>Ir para detalhes</code>',
      'Ordenação clicável em todas as colunas (<code>Programa/Nome</code>, <code>CPU</code>, <code>RAM</code>, <code>GPU</code>, <code>VRAM</code>, <code>Disco</code>, <code>Rede</code>); ordenação por nome em <code>Programas</code> agrupa em <code>Aplicativos</code>, <code>Em segundo plano</code> e <code>Processos do Windows</code>',
      'Mini-barras tonais em CPU/RAM/GPU, PID único ou <code>—</code> em grupos com múltiplos PIDs, proteção de processos do sistema (<code>Finalizar tarefa</code> desabilitado)',
      'Menu de contexto (botão direito ou <code>⋯</code>): <code>Finalizar tarefa</code>, <code>Ir para detalhes</code> / <code>Ver todos os processos</code>, <code>Abrir local do arquivo</code>, <code>Pesquisar online</code> e <code>Propriedades</code>',
      'Cartão lateral <code>Núcleos</code>: barras duplas (2 threads por núcleo físico) com semântica tonal (<code>&lt;70%</code> azul, <code>≥70%</code> âmbar, <code>≥90%</code> vermelho), <code>Mais usado</code>, <code>Menos usado</code> e <code>Frequência</code>',
    ],
    render() {
      const details = st.monTab === 1;
      const byName = st.monSort === 6;
      const kpis = [
        { name: 'CPU', val: Math.round(sysSnap.cpu), unit: '%', right: `${fmtPt(sysSnap.ghz, 2)} GHz`, hist: sysSnap.histCpu, tabIdx: 1 },
        { name: 'GPU', val: Math.round(sysSnap.gpu.util), unit: '%', right: `${sysSnap.gpu.temp} °C`, hist: sysSnap.histGpu, tabIdx: 0 },
        { name: 'RAM', val: fmtPt(sysSnap.ramUsed / GB, 1), unit: 'GB', right: `de ${fmtDiskSize(sysSnap.ramTotal)}`, hist: sysSnap.histRam, tabIdx: 2 },
        { name: 'VRAM', val: fmtPt(sysSnap.gpu.used / GB, 1), unit: 'GB', right: `de ${fmtDiskSize(sysSnap.gpu.total)}`, hist: sysSnap.histVram, tabIdx: 3 },
      ];

      let rows = details ? getIndividualProcs() : st.monProcs.map((p) => ({ ...p, pid: p.pids[0] || 0 }));
      const needle = st.monSearch.trim().toLowerCase();
      if (needle) {
        const byPid = /^\d+$/.test(needle);
        rows = rows.filter(
          (r) =>
            r.exe.toLowerCase().includes(needle) ||
            (byPid && r.pids.some((pid) => String(pid).startsWith(needle))) ||
            (!details && r.name.toLowerCase().includes(needle))
        );
      }
      rows.sort((a, b) => {
        switch (st.monSort) {
          case 1: return b.ram - a.ram;
          case 2: return b.gpu - a.gpu;
          case 3: return b.vram - a.vram;
          case 4: return b.disk - a.disk;
          case 5: return b.net - a.net;
          case 6: return (details ? a.exe : a.name).toLowerCase().localeCompare((details ? b.exe : b.name).toLowerCase());
          default: return b.cpu - a.cpu;
        }
      });

      const targetRow = details
        ? rows.find((r) => r.pid === st.monSelPid)
        : st.monProcs.find((r) => r.exe === st.monSelExe);
      const canEnd = Boolean(targetRow && !targetRow.system);

      const cols = [
        { idx: 0, label: 'CPU', w: '60px' },
        { idx: 1, label: 'RAM', w: '72px' },
        { idx: 2, label: 'GPU', w: '56px' },
        { idx: 3, label: 'VRAM', w: '68px' },
        { idx: 4, label: 'Disco', w: '74px' },
        { idx: 5, label: 'Rede', w: '72px' },
      ];

      const renderRowHtml = (r) => {
        const isSel = details ? st.monSelPid === r.pid : st.monSelExe === r.exe;
        const disp = details ? r.exe : r.pids.length > 1 ? `${r.name} (${r.pids.length})` : r.name;
        const pidStr = r.pids.length === 1 ? String(r.pid) : '—';
        const ramPct = Math.min(100, Math.round((r.ram / sysSnap.ramTotal) * 100));
        const cpuPct = Math.min(100, Math.round(r.cpu));
        const gpuPct = Math.min(100, Math.round(r.gpu));
        const barHtml = (pct) =>
          pct > 1
            ? `<div style="height:2.5px;background:rgba(37,44,59,0.75);border-radius:2px;margin-top:3px;overflow:hidden;"><div style="width:${Math.max(4, pct)}%;height:100%;margin-left:auto;background:${pct >= 85 ? 'var(--rec)' : pct >= 65 ? 'var(--warn)' : 'var(--accent)'};border-radius:2px;"></div></div>`
            : '';

        return `
          <tr class="${isSel ? 'selected' : ''}" data-mon-row="${esc(r.exe)}" data-mon-pid="${r.pid}">
            <td>
              <div style="display:flex;align-items:center;gap:9px;min-width:0;">
                <span class="app-ico sm">${esc(r.ico)}</span>
                <div style="min-width:0;flex:1;">
                  <div style="white-space:nowrap;overflow:hidden;text-overflow:ellipsis;font-weight:${isSel ? '600' : '500'};">${esc(disp)}</div>
                </div>
                <button class="btn sm" data-mon-ctx="${esc(r.exe)}" data-mon-ctx-pid="${r.pid}" title="Opções do processo" style="flex:none;height:22px;width:24px;padding:0;font-size:12px;opacity:0.75;">⋯</button>
              </div>
            </td>
            <td style="text-align:right;color:var(--muted);font-variant-numeric:tabular-nums;">${pidStr}</td>
            <td style="text-align:right;font-variant-numeric:tabular-nums;">${fmtPct(r.cpu)}${barHtml(cpuPct)}</td>
            <td style="text-align:right;font-variant-numeric:tabular-nums;">${fmtMem(r.ram)}${barHtml(ramPct)}</td>
            <td style="text-align:right;font-variant-numeric:tabular-nums;">${fmtPct(Math.min(100, r.gpu))}${barHtml(gpuPct)}</td>
            <td style="text-align:right;font-variant-numeric:tabular-nums;">${fmtMem(r.vram)}</td>
            <td style="text-align:right;font-variant-numeric:tabular-nums;">${fmtRate(r.disk)}</td>
            <td style="text-align:right;font-variant-numeric:tabular-nums;">${sysSnap.netOk ? fmtRate(r.net) : '—'}</td>
          </tr>
        `;
      };

      let tbodyHtml = '';
      if (rows.length === 0) {
        tbodyHtml = `<tr><td colspan="8" style="padding:26px 14px;color:var(--muted);text-align:center;">Nenhum processo com esse nome ou PID.</td></tr>`;
      } else if (byName && !details) {
        for (let g = 0; g < 3; g++) {
          const part = rows.filter((r) => r.group === g);
          if (!part.length) continue;
          tbodyHtml += `<tr><td colspan="8" style="padding:10px 10px 5px;font-size:12px;font-weight:600;color:var(--accent);background:transparent;cursor:default;">${MONITOR_GROUPS[g]} (${part.length})</td></tr>`;
          tbodyHtml += part.map(renderRowHtml).join('');
        }
      } else {
        tbodyHtml = rows.map(renderRowHtml).join('');
      }

      // Núcleos (8 núcleos físicos = 16 threads)
      const nCores = Math.max(1, Math.floor(sysSnap.threads.length / 2));
      let best = { idx: 0, val: -1 };
      let least = { idx: 0, val: 101 };
      const coreBars = [];
      for (let i = 0; i < nCores; i++) {
        const a0 = sysSnap.threads[i * 2] ?? 0;
        const b0 = sysSnap.threads[i * 2 + 1] ?? 0;
        const load = Math.max(a0, b0);
        if (load > best.val) best = { idx: i, val: load };
        if (load < least.val) least = { idx: i, val: load };
        const barCol = (v) => (v >= 90 ? 'var(--rec)' : v >= 70 ? 'var(--warn)' : 'var(--accent)');
        coreBars.push(`
          <div style="flex:1;display:flex;flex-direction:column;align-items:center;gap:4px;min-width:0;">
            <div style="width:100%;height:140px;display:flex;gap:2px;align-items:flex-end;">
              <div style="flex:1;height:100%;background:var(--bg);border:1px solid var(--border);border-radius:3px;display:flex;align-items:flex-end;overflow:hidden;">
                <div style="width:100%;height:${a0}%;background:${barCol(a0)};border-radius:2px 2px 0 0;"></div>
              </div>
              <div style="flex:1;height:100%;background:var(--bg);border:1px solid var(--border);border-radius:3px;display:flex;align-items:flex-end;overflow:hidden;">
                <div style="width:100%;height:${b0}%;background:${barCol(b0)};border-radius:2px 2px 0 0;"></div>
              </div>
            </div>
            <span style="font-size:11.5px;color:var(--muted);">${i}</span>
          </div>
        `);
      }

      const menuTarget = st.monMenu ? st.monProcs.find((p) => p.exe === st.monMenu.exe) : null;

      return `
        <div class="page-head">
          <div>
            <h1 class="page-title">Monitor</h1>
            <p class="page-sub">${sysSnap.threads.length} threads · ${esc(sysSnap.gpuName)} · ${fmtDiskSize(sysSnap.ramTotal)}</p>
          </div>
          <div class="head-actions">
            <button class="btn" id="mon-explorer">Reiniciar o Explorer</button>
            <button class="btn primary" data-go="optimize">Otimizar agora</button>
          </div>
        </div>

        <div class="kpi-grid">
          ${kpis
            .map((k, i) => {
              const last = k.hist[k.hist.length - 1] || 0;
              const col = last >= 85 ? 'var(--rec)' : '#72c6ff';
              return `
                <div class="card kpi-card" data-mon-kpi="${k.tabIdx}" title="Abrir ${k.name} em Desempenho">
                  <div class="kpi-top">
                    <span class="kpi-name">${k.name}</span>
                    <span class="kpi-right">${esc(k.right)}</span>
                  </div>
                  <div class="kpi-val">
                    <strong>${esc(k.val)}</strong>
                    <span>${esc(k.unit)}</span>
                  </div>
                  ${areaSparkSvg(k.hist, col, `mon-sp-${i}`)}
                </div>
              `;
            })
            .join('')}
        </div>

        <div class="mon-split">
          <div class="card pane-scroll" style="padding:12px 14px;">
            <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;margin-bottom:10px;">
              <div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap;flex:1;min-width:0;">
                <div class="tabs">
                  <button class="tab-btn ${st.monTab === 0 ? 'active' : ''}" data-mon-tab="0">Programas</button>
                  <button class="tab-btn ${st.monTab === 1 ? 'active' : ''}" data-mon-tab="1">Detalhes</button>
                </div>
                <div class="search-box" style="width:236px;height:34px;">
                  <span style="color:var(--muted);">⌕</span>
                  <input id="mon-search" type="text" value="${esc(st.monSearch)}" placeholder="Buscar por nome ou PID">
                  ${st.monSearch ? '<button class="btn sm" id="mon-clear-q" style="height:22px;padding:0 6px;">×</button>' : ''}
                </div>
                ${
                  st.monFilter
                    ? `<span class="badge cyan">Mostrando ${esc(st.monProcs.find((p) => p.exe === st.monFilter)?.name || st.monFilter)} <button id="mon-clear-filter" style="background:none;border:0;color:inherit;cursor:pointer;font-weight:700;padding:0 0 0 4px;">×</button></span>`
                    : ''
                }
              </div>
              <button class="btn sm" id="mon-end-task" ${canEnd ? '' : 'disabled'} style="height:34px;">Finalizar tarefa</button>
            </div>

            <div class="pane-body" style="overflow-x:auto;">
              <table class="tbl" style="table-layout:fixed;min-width:680px;">
                <thead>
                  <tr>
                    <th data-mon-sort="6" style="cursor:pointer;color:${byName ? 'var(--accent)' : 'var(--muted)'};width:auto;">
                      ${details ? 'Nome' : 'Programa'}${byName ? ' ▾' : ''}
                    </th>
                    <th style="text-align:right;width:54px;">PID</th>
                    ${cols
                      .map(
                        (c) => `
                          <th data-mon-sort="${c.idx}" style="text-align:right;width:${c.w};cursor:pointer;color:${st.monSort === c.idx ? 'var(--accent)' : 'var(--muted)'};">
                            ${c.label}${st.monSort === c.idx ? ' ▾' : ''}
                          </th>
                        `
                      )
                      .join('')}
                  </tr>
                </thead>
                <tbody>${tbodyHtml}</tbody>
              </table>
            </div>
          </div>

          <div class="card" style="display:flex;flex-direction:column;justify-content:space-between;gap:12px;">
            <div>
              <h2 class="card-title">Núcleos</h2>
              <div class="card-sub">Cada coluna é um núcleo</div>
            </div>
            <div style="display:flex;gap:7px;align-items:flex-end;flex:1;padding:6px 0;">
              ${coreBars.join('')}
            </div>
            <div style="border-top:1px solid var(--line);padding-top:8px;">
              <div class="kv-row"><span class="kv-k">Mais usado</span><span class="kv-v">Núcleo ${best.idx} · ${Math.round(best.val)}%</span></div>
              <div class="kv-row"><span class="kv-k">Menos usado</span><span class="kv-v">Núcleo ${least.idx} · ${Math.round(least.val)}%</span></div>
              <div class="kv-row"><span class="kv-k">Frequência</span><span class="kv-v">${sysSnap.ghz > 0 ? `${fmtPt(sysSnap.ghz, 2)} GHz` : '—'}</span></div>
            </div>
          </div>
        </div>

        ${
          menuTarget
            ? `
          <div class="modal-backdrop" id="mon-menu-bd" style="background:transparent;">
            <div class="card" style="position:absolute;top:248px;right:295px;width:232px;padding:6px;box-shadow:0 18px 46px rgba(0,0,0,0.72);border-color:var(--border2);">
              <button class="list-item" id="mm-end" ${menuTarget.system ? 'disabled style="opacity:0.45;width:100%;background:none;color:var(--text);text-align:left;"' : 'style="width:100%;background:none;color:var(--rec);text-align:left;"'}>Finalizar tarefa</button>
              <button class="list-item" id="mm-details" style="width:100%;background:none;color:var(--text);text-align:left;">${details ? 'Ver todos os processos' : 'Ir para detalhes'}</button>
              <button class="list-item" id="mm-reveal" style="width:100%;background:none;color:var(--text);text-align:left;">Abrir local do arquivo</button>
              <button class="list-item" id="mm-search" style="width:100%;background:none;color:var(--text);text-align:left;">Pesquisar online</button>
              <button class="list-item" id="mm-props" style="width:100%;background:none;color:var(--text);text-align:left;">Propriedades</button>
            </div>
          </div>
        `
            : ''
        }

        ${
          st.monModal
            ? `
          <div class="modal-backdrop" id="mon-modal-bd" style="align-items:center;padding-top:0;">
            <div class="palette-modal" style="width:460px;padding:18px 20px;">
              ${
                st.monModal.kind === 'explorer'
                  ? `
                <h3 style="margin:0 0 8px;font-size:16px;font-weight:600;">Reiniciar o Explorer?</h3>
                <p style="margin:0 0 16px;font-size:13px;color:var(--text2);line-height:1.45;">
                  A barra de tarefas e a área de trabalho somem por alguns segundos e voltam sozinhas. As janelas de pasta abertas fecham.
                </p>
                <div style="display:flex;justify-content:flex-end;gap:8px;">
                  <button class="btn sm" id="mon-modal-cancel">Cancelar</button>
                  <button class="btn sm primary" id="mon-modal-ok">Reiniciar</button>
                </div>
              `
                  : `
                <h3 style="margin:0 0 8px;font-size:16px;font-weight:600;">Finalizar tarefa?</h3>
                <p style="margin:0 0 16px;font-size:13px;color:var(--text2);line-height:1.45;">
                  ${esc(st.monModal.name)}${st.monModal.count > 1 ? ` (${st.monModal.count})` : ''} será fechado à força. O que não foi salvo nesse programa será perdido.
                </p>
                <div style="display:flex;justify-content:flex-end;gap:8px;">
                  <button class="btn sm" id="mon-modal-cancel">Cancelar</button>
                  <button class="btn sm danger" id="mon-modal-ok">Finalizar tarefa</button>
                </div>
              `
              }
            </div>
          </div>
        `
            : ''
        }
      `;
    },
    bind(el, ctx) {
      el.querySelectorAll('[data-mon-kpi]').forEach((card) => {
        card.addEventListener('click', () => {
          const tabIdx = +card.dataset.monKpi;
          ctx.go('perf');
          st.perfTab = tabIdx;
          ctx.rerender();
        });
      });
      el.querySelectorAll('[data-mon-tab]').forEach((btn) => {
        btn.addEventListener('click', () => {
          st.monTab = +btn.dataset.monTab;
          st.monFilter = null;
          ctx.rerender();
        });
      });
      el.querySelectorAll('[data-mon-sort]').forEach((th) => {
        th.addEventListener('click', () => {
          st.monSort = +th.dataset.monSort;
          ctx.rerender();
        });
      });
      el.querySelector('#mon-search')?.addEventListener('input', (e) => {
        st.monSearch = e.target.value;
        ctx.rerenderKeepFocus('#mon-search');
      });
      el.querySelector('#mon-clear-q')?.addEventListener('click', () => {
        st.monSearch = '';
        ctx.rerender();
      });
      el.querySelector('#mon-clear-filter')?.addEventListener('click', () => {
        st.monFilter = null;
        ctx.rerender();
      });
      el.querySelectorAll('[data-mon-row]').forEach((tr) => {
        tr.addEventListener('click', (e) => {
          if (e.target.closest('[data-mon-ctx]')) return;
          st.monSelExe = tr.dataset.monRow;
          st.monSelPid = +tr.dataset.monPid;
          ctx.rerender();
        });
        tr.addEventListener('contextmenu', (e) => {
          e.preventDefault();
          st.monSelExe = tr.dataset.monRow;
          st.monSelPid = +tr.dataset.monPid;
          st.monMenu = { exe: tr.dataset.monRow, pid: +tr.dataset.monPid };
          ctx.rerender();
        });
      });
      el.querySelectorAll('[data-mon-ctx]').forEach((btn) => {
        btn.addEventListener('click', (e) => {
          e.stopPropagation();
          st.monSelExe = btn.dataset.monCtx;
          st.monSelPid = +btn.dataset.monCtxPid;
          st.monMenu = { exe: btn.dataset.monCtx, pid: +btn.dataset.monCtxPid };
          ctx.rerender();
        });
      });
      el.querySelector('#mon-explorer')?.addEventListener('click', () => {
        st.monModal = { kind: 'explorer' };
        ctx.rerender();
      });
      el.querySelector('#mon-end-task')?.addEventListener('click', () => {
        const p = st.monProcs.find((x) => x.exe === st.monSelExe);
        if (!p || p.system) return;
        st.monModal = {
          kind: 'proc-end',
          exe: p.exe,
          name: p.name,
          count: st.monTab === 1 ? 1 : p.pids.length,
        };
        ctx.rerender();
      });

      // Context menu actions
      el.querySelector('#mon-menu-bd')?.addEventListener('click', (e) => {
        if (e.target.id === 'mon-menu-bd') {
          st.monMenu = null;
          ctx.rerender();
        }
      });
      el.querySelector('#mm-end')?.addEventListener('click', () => {
        const p = st.monProcs.find((x) => x.exe === st.monMenu?.exe);
        st.monMenu = null;
        if (p && !p.system) {
          st.monModal = { kind: 'proc-end', exe: p.exe, name: p.name, count: st.monTab === 1 ? 1 : p.pids.length };
        }
        ctx.rerender();
      });
      el.querySelector('#mm-details')?.addEventListener('click', () => {
        const exe = st.monMenu?.exe;
        st.monMenu = null;
        st.monTab = 1;
        st.monFilter = st.monFilter ? null : exe;
        ctx.rerender();
      });
      el.querySelector('#mm-reveal')?.addEventListener('click', () => {
        const p = st.monProcs.find((x) => x.exe === st.monMenu?.exe);
        st.monMenu = null;
        ctx.toast(`Abrindo local: ${p?.path || '—'}`);
        ctx.rerender();
      });
      el.querySelector('#mm-search')?.addEventListener('click', () => {
        const exe = st.monMenu?.exe;
        st.monMenu = null;
        ctx.toast(`Pesquisando "${exe}" no navegador`);
        ctx.rerender();
      });
      el.querySelector('#mm-props')?.addEventListener('click', () => {
        const p = st.monProcs.find((x) => x.exe === st.monMenu?.exe);
        st.monMenu = null;
        ctx.toast(`Propriedades de ${p?.exe || 'arquivo'}`);
        ctx.rerender();
      });

      // Confirmation modal
      el.querySelector('#mon-modal-bd')?.addEventListener('click', (e) => {
        if (e.target.id === 'mon-modal-bd') {
          st.monModal = null;
          ctx.rerender();
        }
      });
      el.querySelector('#mon-modal-cancel')?.addEventListener('click', () => {
        st.monModal = null;
        ctx.rerender();
      });
      el.querySelector('#mon-modal-ok')?.addEventListener('click', () => {
        if (st.monModal.kind === 'explorer') {
          st.monModal = null;
          ctx.toast('Explorer reiniciado');
          ctx.rerender();
          return;
        }
        const exe = st.monModal.exe;
        st.monProcs = st.monProcs.filter((x) => x.exe !== exe);
        st.monSelExe = st.monProcs[0]?.exe || null;
        st.monModal = null;
        ctx.toast(`${exe} encerrado`);
        ctx.rerender();
      });
    },
  };

  // ==================== 2. DESEMPENHO ====================
  const screenPerf = {
    id: 'perf',
    navPage: 'Performance',
    label: '2. Desempenho',
    rustFile: 'src/pages/perf.rs',
    states: [
      {
        id: 'gpu',
        label: 'GPU (engines e detalhe)',
        apply: () => {
          st.perfTab = 0;
          st.perfNoNv = false;
          sysSnap.gpu.hasNvidia = true;
          sysSnap.cpuTemp = 64;
          sysSnap.pawnioInstalled = true;
          st.perfSel = 'Cyberpunk2077.exe';
          st.perfModal = null;
        },
      },
      {
        id: 'cpu',
        label: 'CPU (threads e clocks)',
        apply: () => {
          st.perfTab = 1;
          st.perfNoNv = false;
          sysSnap.cpuTemp = 64;
          sysSnap.pawnioInstalled = true;
          st.perfSel = 'Cyberpunk2077.exe';
          st.perfModal = null;
        },
      },
      {
        id: 'ram',
        label: 'RAM (composição e pentes)',
        apply: () => {
          st.perfTab = 2;
          st.perfSel = null;
          st.perfModal = null;
        },
      },
      {
        id: 'vram',
        label: 'VRAM (dedicada e orçamento)',
        apply: () => {
          st.perfTab = 3;
          st.perfSel = 'Cyberpunk2077.exe';
          st.perfModal = null;
        },
      },
      {
        id: 'no-nv',
        label: 'Sem NVIDIA / sem PawnIO',
        apply: () => {
          st.perfTab = 1;
          st.perfNoNv = true;
          sysSnap.gpu.hasNvidia = false;
          sysSnap.cpuTemp = null;
          sysSnap.pawnioInstalled = false;
          st.perfSel = null;
          st.perfModal = null;
        },
      },
    ],
    audit: [
      'Cabeçalho: <code>Desempenho</code> + <code>CPU · GPU · RAM + tipo</code> + interruptor pílula <code>Medir com a janela fechada</code> (<code>perf_always</code>)',
      'Abas <code>GPU</code>, <code>CPU</code>, <code>RAM</code>, <code>VRAM</code> (sincronizadas com os cartões KPI de Início e Monitor)',
      'Aba <code>GPU</code>: 6 cartões de leitura (Uso total, Clock do núcleo, Clock da memória, Temperatura, Consumo, Limite do clock / fallback <code>só na NVIDIA</code>), 5 cartões de engine (<code>3D</code>, <code>Copy</code>, <code>Encode</code>, <code>Decode</code>, <code>Compute</code>), 3 gráficos de 60 s e tabela <code>Programas por engine</code>',
      'Aba <code>CPU</code>: 5 cartões (Uso total, Clock, Temperatura pelo PawnIO, Processos/threads, Ligado há), faixa condicional do PawnIO quando falta temperatura, gráfico 60 s + grade <code>Por thread (uso e clock)</code> e tabela com thread mais cheia e prioridade',
      'Aba <code>RAM</code>: barra empilhada <code>Composição</code> (Em uso, Modificada, Em espera, Livre), gráfico 60 s + painel <code>Detalhes</code> (Comprometida, Cache, Pool paginado, Pool não paginado, Disponível, Pentes/slots) e tabela por programa',
      'Aba <code>VRAM</code>: 4 cartões (Dedicada, Compartilhada, Programas usando, Orçamento da placa), barra proporcional <code>Dedicada por programa</code>, gráfico 60 s e tabela (Dedicada, Compartilhada, Pico)',
      'Painel lateral de detalhe ao tocar numa linha: métricas completas (CPU, threads, prioridade, RAM, VRAM dedicada/pico/compartilhada e todas as 5 engines GPU) + botões <code>Abrir no Medidor</code> (CTA único) e <code>Finalizar tarefa</code> (com confirmação)',
    ],
    render() {
      const nv = !st.perfNoNv && sysSnap.gpu.hasNvidia;
      const g = sysSnap.gpu;
      const loadCol = (v) => (v >= 85 ? 'var(--rec)' : v >= 60 ? 'var(--warn)' : '#72c6ff');

      const statCard = (title, val, unit, sub) => `
        <div class="card" style="padding:12px 14px;">
          <div style="font-size:12px;color:var(--muted);">${esc(title)}</div>
          <div style="margin-top:4px;display:flex;align-items:baseline;gap:5px;">
            <strong style="font-size:${!unit && String(val).length > 6 ? '16px' : '23px'};font-weight:600;line-height:1.15;">${esc(val)}</strong>
            ${unit ? `<span style="font-size:12.5px;color:var(--muted);">${esc(unit)}</span>` : ''}
          </div>
          <div style="font-size:11.5px;color:var(--muted);margin-top:4px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(sub)}</div>
        </div>
      `;

      const chartCard = (title, right, vals, col, id, max = 100, h = 92) => `
        <div class="card" style="padding:12px 14px;">
          <div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:8px;">
            <span style="font-size:12.5px;color:var(--muted);">${esc(title)}</span>
            <strong style="font-size:13px;color:var(--text);">${esc(right)}</strong>
          </div>
          <div style="background:var(--bg);border:1px solid var(--border);border-radius:7px;padding:4px;">
            ${areaSparkSvg(vals, col, id, { w: 280, h, max, grid: true, style: `width:100%;height:${h}px;display:block;` })}
          </div>
        </div>
      `;

      const selProg = st.perfSel ? st.monProcs.find((p) => p.exe === st.perfSel) : null;

      const renderTable = (title, cols, rows, hint = 'Toque numa linha para abrir') => `
        <div class="card pane-scroll" style="padding:12px 14px;flex:1;min-height:190px;">
          <div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:8px;">
            <span style="font-size:13px;color:var(--muted);">${esc(title)}</span>
            <span style="font-size:11.5px;color:var(--muted);">${esc(hint)}</span>
          </div>
          <div class="pane-body">
            <table class="tbl">
              <thead>
                <tr>
                  <th>Programa</th>
                  ${cols.map((c) => `<th style="text-align:right;">${esc(c)}</th>`).join('')}
                </tr>
              </thead>
              <tbody>
                ${rows
                  .map(
                    (r) => `
                  <tr class="${st.perfSel === r.p.exe ? 'selected' : ''}" data-perf-row="${esc(r.p.exe)}">
                    <td>
                      <div style="display:flex;align-items:center;gap:8px;">
                        <span class="app-ico sm">${esc(r.p.ico)}</span>
                        <span>${esc(r.p.pids.length > 1 ? `${r.p.name} (${r.p.pids.length})` : r.p.name)}</span>
                      </div>
                    </td>
                    ${r.vals.map((v) => `<td style="text-align:right;font-variant-numeric:tabular-nums;">${esc(v)}</td>`).join('')}
                  </tr>
                `
                  )
                  .join('')}
              </tbody>
            </table>
          </div>
        </div>
      `;

      let tabBody = '';
      if (st.perfTab === 0) {
        // GPU
        const topIdx = sysSnap.eng.reduce((best, v, idx, arr) => (v > arr[best] ? idx : best), 0);
        const gs = [...st.monProcs].filter((p) => p.eng.some((v) => v > 0) || p.vram > 0).sort((a, b) => b.eng.reduce((x, y) => x + y, 0) - a.eng.reduce((x, y) => x + y, 0));
        tabBody = `
          <div style="display:grid;grid-template-columns:repeat(6,1fr);gap:10px;">
            ${statCard('Uso total', Math.round(g.util), '%', `maior engine: ${ENGINE_NAMES[topIdx]}`)}
            ${statCard('Clock do núcleo', nv ? g.mhz : '—', nv ? 'MHz' : '', nv ? `máx. ${g.maxMhz} MHz` : 'só na NVIDIA')}
            ${statCard('Clock da memória', nv ? g.memMhz : '—', nv ? 'MHz' : '', nv ? `controlador ${g.memUtil}%` : 'só na NVIDIA')}
            ${statCard('Temperatura', g.temp > 0 ? g.temp : '—', g.temp > 0 ? '°C' : '', nv ? `ventoinha ${g.fan}%` : '')}
            ${statCard('Consumo', nv ? g.watts : '—', nv ? 'W' : '', nv ? `limite ${g.powerLimit} W` : 'só na NVIDIA')}
            ${statCard('Limite do clock', nv ? g.reason : '—', '', nv ? 'sem restrição ativa' : 'só na NVIDIA')}
          </div>

          <div style="display:grid;grid-template-columns:repeat(5,1fr);gap:10px;">
            ${ENGINE_NAMES.map((en, i) => {
              const v = sysSnap.eng[i];
              const col = loadCol(v);
              return `
                <div class="card" style="padding:10px 12px;">
                  <div style="display:flex;justify-content:space-between;align-items:center;font-size:12.5px;">
                    <span style="color:var(--muted);">${en}</span>
                    <strong style="color:${v >= 85 ? 'var(--rec)' : v >= 60 ? 'var(--warn)' : 'var(--text)'};">${Math.round(v)}%</strong>
                  </div>
                  <div style="height:3px;background:var(--bg);border-radius:99px;margin:6px 0;overflow:hidden;">
                    <div style="width:${v}%;height:100%;background:${col};border-radius:99px;"></div>
                  </div>
                  <div style="background:var(--bg);border:1px solid var(--border);border-radius:5px;padding:2px;">
                    ${areaSparkSvg(sysSnap.histEng[i], col, `pf-eng-${i}`, { w: 180, h: 32, style: 'width:100%;height:32px;display:block;' })}
                  </div>
                </div>
              `;
            }).join('')}
          </div>

          <div class="grid-3">
            ${chartCard('Uso total · 60 s', `${Math.round(g.util)}%`, sysSnap.histGpu, g.util >= 85 ? '#ff6464' : '#72c6ff', 'pf-gpu-u', 100, 74)}
            ${chartCard('Clock do núcleo · 60 s', nv ? `${g.mhz} MHz` : '—', sysSnap.histGclock, '#72c6ff', 'pf-gpu-c', 100, 74)}
            ${chartCard('Temperatura · 60 s', g.temp > 0 ? `${g.temp} °C` : '—', sysSnap.histGtemp, g.temp >= 85 ? '#ff6464' : g.temp >= 72 ? '#ffb469' : '#56e39f', 'pf-gpu-t', 100, 74)}
          </div>

          ${renderTable(
            'Programas por engine',
            [...ENGINE_NAMES, 'VRAM'],
            gs.map((p) => ({ p, vals: [...p.eng.map((v) => fmtPct(Math.min(100, v))), fmtMem(p.vram)] }))
          )}
        `;
      } else if (st.perfTab === 1) {
        // CPU
        const hot = Math.max(...sysSnap.threads);
        const gs = [...st.monProcs].sort((a, b) => b.cpu - a.cpu);
        tabBody = `
          <div style="display:grid;grid-template-columns:repeat(5,1fr);gap:10px;">
            ${statCard('Uso total', Math.round(sysSnap.cpu), '%', `thread mais cheia: ${Math.round(hot)}%`)}
            ${statCard('Clock', fmtPt(sysSnap.ghz, 2), 'GHz', `base ${fmtPt(sysSnap.baseMhz / 1000, 1)} GHz`)}
            ${statCard('Temperatura', sysSnap.cpuTemp !== null ? sysSnap.cpuTemp : '—', sysSnap.cpuTemp !== null ? '°C' : '', 'pelo PawnIO')}
            ${statCard('Processos', sysSnap.procCount, '', `${sysSnap.threadCount} threads`)}
            ${statCard('Ligado há', sysSnap.uptimeText, '', 'sem reiniciar')}
          </div>

          ${
            sysSnap.cpuTemp === null && !sysSnap.pawnioInstalled
              ? `
            <div class="warn-banner" style="margin-top:0;justify-content:space-between;">
              <span>Temperatura da CPU indisponível: o driver de leitura segura <strong>PawnIO</strong> ainda não está instalado.</span>
              <button class="btn sm" id="perf-install-pawnio">Instalar PawnIO</button>
            </div>
          `
              : ''
          }

          <div class="grid-2">
            ${chartCard('Uso total · 60 s', `${Math.round(sysSnap.cpu)}%`, sysSnap.histCpu, loadCol(sysSnap.cpu), 'pf-cpu-u', 100, 112)}
            <div class="card" style="padding:12px 14px;">
              <div style="font-size:12.5px;color:var(--muted);margin-bottom:8px;">Por thread (uso e clock)</div>
              <div style="display:grid;grid-template-columns:repeat(8,1fr);gap:5px;">
                ${sysSnap.threads
                  .map((v, idx) => {
                    const col = loadCol(v);
                    const effGhz = ((sysSnap.threadPerf[idx] || 100) / 100) * (sysSnap.baseMhz / 1000);
                    return `
                      <div style="height:53px;background:var(--bg);border:1px solid var(--border);border-radius:5px;position:relative;overflow:hidden;display:flex;flex-direction:column;justify-content:space-between;align-items:center;padding:2px 0;">
                        <div style="position:absolute;left:0;right:0;bottom:0;height:${v}%;background:${col};opacity:0.28;"></div>
                        <span style="position:relative;font-size:10.5px;font-weight:600;color:var(--text);">${Math.round(v)}%</span>
                        <span style="position:relative;font-size:10px;color:var(--text2);">${fmtPt(effGhz, 2)}</span>
                      </div>
                    `;
                  })
                  .join('')}
              </div>
            </div>
          </div>

          ${renderTable(
            'Programas',
            ['CPU', 'Thread mais cheia', 'Threads', 'Prioridade', 'Processos'],
            gs.map((p) => ({
              p,
              vals: [fmtPct(p.cpu), fmtPct(Math.min(100, p.hot)), String(p.threads), PRIO_NAMES[p.prio] || 'Normal', String(p.pids.length)],
            }))
          )}
        `;
      } else if (st.perfTab === 2) {
        // RAM
        const inUse = sysSnap.ramTotal - (sysSnap.ramModified + sysSnap.ramStandby + sysSnap.ramFree);
        const ramPct = Math.round((sysSnap.ramUsed / sysSnap.ramTotal) * 100);
        const parts = [
          { name: 'Em uso', bytes: inUse, col: 'var(--accent)' },
          { name: 'Modificada', bytes: sysSnap.ramModified, col: 'var(--warn)' },
          { name: 'Em espera (cache)', bytes: sysSnap.ramStandby, col: 'var(--ok)' },
          { name: 'Livre', bytes: sysSnap.ramFree, col: 'var(--border2)' },
        ];
        const gs = [...st.monProcs].sort((a, b) => b.ram - a.ram);
        tabBody = `
          <div class="card" style="padding:12px 14px;">
            <div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:8px;">
              <span style="font-size:13px;color:var(--muted);">Composição</span>
              <strong style="font-size:13px;">${fmtPt(inUse / GB, 1)} de ${fmtPt(sysSnap.ramTotal / GB, 1)} GB em uso</strong>
            </div>
            <div style="height:16px;background:var(--bg);border:1px solid var(--border);border-radius:6px;display:flex;overflow:hidden;">
              ${parts.map((pt) => `<div style="width:${((pt.bytes / sysSnap.ramTotal) * 100).toFixed(2)}%;background:${pt.col};"></div>`).join('')}
            </div>
            <div style="display:flex;gap:18px;flex-wrap:wrap;margin-top:9px;font-size:12px;color:var(--text2);">
              ${parts
                .map(
                  (pt) => `<span style="display:inline-flex;align-items:center;gap:6px;"><i style="width:10px;height:10px;border-radius:3px;background:${pt.col};display:inline-block;"></i>${pt.name} ${fmtPt(pt.bytes / GB, 1)} GB</span>`
                )
                .join('')}
            </div>
          </div>

          <div class="grid-2">
            ${chartCard('Em uso · 60 s', `${ramPct}%`, sysSnap.histRam, ramPct >= 85 ? '#ff6464' : ramPct >= 70 ? '#ffb469' : '#72c6ff', 'pf-ram-u', 100, 126)}
            <div class="card" style="padding:12px 14px;">
              <div style="font-size:13px;color:var(--muted);margin-bottom:6px;">Detalhes</div>
              <div class="kv-row"><span class="kv-k">Comprometida</span><span class="kv-v">${fmtMem(sysSnap.commitTotal)} de ${fmtMem(sysSnap.commitLimit)}</span></div>
              <div class="kv-row"><span class="kv-k">Cache</span><span class="kv-v">${fmtMem(sysSnap.systemCache)}</span></div>
              <div class="kv-row"><span class="kv-k">Pool paginado</span><span class="kv-v">${fmtMem(sysSnap.kernelPaged)}</span></div>
              <div class="kv-row"><span class="kv-k">Pool não paginado</span><span class="kv-v">${fmtMem(sysSnap.kernelNonpaged)}</span></div>
              <div class="kv-row"><span class="kv-k">Disponível</span><span class="kv-v">${fmtMem(sysSnap.ramTotal - sysSnap.ramUsed)}</span></div>
              <div class="kv-row"><span class="kv-k">Pentes</span><span class="kv-v">${sysSnap.ramKind}-${sysSnap.ramSpeed} · ${sysSnap.ramSlotsUsed} de ${sysSnap.ramSlotsTotal} slots</span></div>
            </div>
          </div>

          ${renderTable(
            'Programas',
            ['Em uso', 'Processos'],
            gs.map((p) => ({ p, vals: [fmtMem(p.ram), String(p.pids.length)] }))
          )}
        `;
      } else {
        // VRAM
        const vramPct = Math.round((g.used / g.total) * 100);
        const sharedMax = sysSnap.ramTotal / 2;
        const gs = [...st.monProcs].filter((p) => p.vram > 0 || p.shared > 0).sort((a, b) => b.vram - a.vram);
        const SLICES = ['#72c6ff', '#4ea7ec', '#56e39f', '#ffb469', '#8cd3ff'];
        const sliceParts = gs.slice(0, 5).map((p, idx) => ({ name: p.name, bytes: p.vram, col: SLICES[idx] }));
        const sumSlices = sliceParts.reduce((a, b) => a + b.bytes, 0);
        if (g.used > sumSlices) sliceParts.push({ name: 'Outros', bytes: g.used - sumSlices, col: 'var(--border2)' });

        tabBody = `
          <div class="kpi-grid">
            ${statCard('Dedicada', fmtPt(g.used / GB, 1), 'GB', `de ${fmtPt(g.total / GB, 1)} GB · ${vramPct}%`)}
            ${statCard('Compartilhada', fmtPt(sysSnap.sharedVram / GB, 1), 'GB', `de ${fmtPt(sharedMax / GB, 1)} GB · sai da RAM`)}
            ${statCard('Programas usando', gs.length, '', gs[0] ? `maior: ${gs[0].name}` : '')}
            ${statCard('Orçamento da placa', fmtPt(sysSnap.vramBudget / GB, 1), 'GB', 'o que cada programa pode usar')}
          </div>

          <div class="card" style="padding:12px 14px;">
            <div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:8px;">
              <span style="font-size:13px;color:var(--muted);">Dedicada por programa</span>
              <strong style="font-size:13px;">${vramPct}%</strong>
            </div>
            <div style="height:16px;background:var(--bg);border:1px solid var(--border);border-radius:6px;display:flex;overflow:hidden;">
              ${sliceParts.map((pt) => `<div style="width:${((pt.bytes / g.total) * 100).toFixed(2)}%;background:${pt.col};"></div>`).join('')}
            </div>
            <div style="display:flex;gap:14px;flex-wrap:wrap;margin-top:9px;font-size:12px;color:var(--text2);">
              ${sliceParts
                .map(
                  (pt) => `<span style="display:inline-flex;align-items:center;gap:6px;"><i style="width:10px;height:10px;border-radius:3px;background:${pt.col};display:inline-block;"></i>${esc(pt.name)} ${fmtPt(pt.bytes / GB, 1)} GB</span>`
                )
                .join('')}
            </div>
          </div>

          ${chartCard('Dedicada · 60 s', `${vramPct}%`, sysSnap.histVram, vramPct >= 85 ? '#ff6464' : vramPct >= 70 ? '#ffb469' : '#56e39f', 'pf-vram-u', 100, 74)}

          ${renderTable(
            'Programas',
            ['Dedicada', 'Compartilhada', 'Pico (sessão)'],
            gs.map((p) => ({ p, vals: [fmtMem(p.vram), fmtMem(p.shared), fmtMem(p.vramPeak)] }))
          )}
        `;
      }

      const detailHtml = selProg
        ? `
          <div class="card" style="display:flex;flex-direction:column;justify-content:space-between;gap:10px;min-height:0;">
            <div>
              <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;">
                <div style="display:flex;align-items:center;gap:10px;min-width:0;">
                  <span class="app-ico sm">${esc(selProg.ico)}</span>
                  <div style="min-width:0;">
                    <div style="font-size:14.5px;font-weight:600;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(selProg.name)}</div>
                    <div style="font-size:11.5px;color:var(--muted);">${esc(selProg.exe)}</div>
                  </div>
                </div>
                <button class="btn sm" id="perf-close-det" style="height:24px;padding:0 8px;">×</button>
              </div>
              <div style="margin-top:10px;max-height:290px;overflow-y:auto;padding-right:2px;">
                ${[
                  ['CPU', fmtPct(selProg.cpu)],
                  ['Threads', String(selProg.threads)],
                  ['Thread mais cheia', fmtPct(Math.min(100, selProg.hot))],
                  ['Prioridade', PRIO_NAMES[selProg.prio] || 'Normal'],
                  ['Processos', String(selProg.pids.length)],
                  ['RAM em uso', fmtMem(selProg.ram)],
                  ['VRAM dedicada', fmtMem(selProg.vram)],
                  ['Pico de VRAM', fmtMem(selProg.vramPeak)],
                  ['VRAM compartilhada', fmtMem(selProg.shared)],
                  ...ENGINE_NAMES.map((n, i) => [`GPU ${n}`, fmtPct(Math.min(100, selProg.eng[i]))]),
                ]
                  .map(([k, v]) => `<div class="kv-row" style="padding:4px 0;font-size:12.5px;"><span class="kv-k">${k}</span><span class="kv-v">${esc(v)}</span></div>`)
                  .join('')}
              </div>
            </div>
            <div style="display:flex;flex-direction:column;gap:8px;padding-top:6px;border-top:1px solid var(--line);">
              <button class="btn primary" id="perf-meter">Abrir no Medidor</button>
              <button class="btn ${selProg.system ? '' : 'danger'}" id="perf-end" ${selProg.system ? 'disabled' : ''}>Finalizar tarefa</button>
            </div>
          </div>
        `
        : '';

      return `
        <div class="page-head">
          <div>
            <h1 class="page-title">Desempenho</h1>
            <p class="page-sub">${esc(sysSnap.cpuName)} · ${esc(sysSnap.gpuName)} · ${fmtDiskSize(sysSnap.ramTotal)} ${esc(sysSnap.ramKind)}</p>
          </div>
          <div class="head-actions">
            <label class="switch-wrap" id="perf-always-wrap" title="Continua coletando histórico mesmo quando a janela está minimizada">
              <span class="switch ${st.perfAlways ? 'on' : ''}"></span>
              <span>Medir com a janela fechada</span>
            </label>
          </div>
        </div>

        <div class="tabs">
          ${['GPU', 'CPU', 'RAM', 'VRAM'].map((t, i) => `<button class="tab-btn ${st.perfTab === i ? 'active' : ''}" data-perf-tab="${i}">${t}</button>`).join('')}
        </div>

        <div style="display:grid;grid-template-columns:${selProg ? '1fr 296px' : '1fr'};gap:12px;flex:1;min-height:0;align-items:stretch;">
          <div style="display:flex;flex-direction:column;gap:10px;min-width:0;min-height:0;">
            ${tabBody}
          </div>
          ${detailHtml}
        </div>

        ${
          st.perfModal
            ? `
          <div class="modal-backdrop" id="perf-modal-bd" style="align-items:center;padding-top:0;">
            <div class="palette-modal" style="width:450px;padding:18px 20px;">
              <h3 style="margin:0 0 8px;font-size:16px;font-weight:600;">Finalizar tarefa?</h3>
              <p style="margin:0 0 16px;font-size:13px;color:var(--text2);line-height:1.45;">
                ${esc(st.perfModal.name)} será fechado à força. O que não foi salvo nesse programa será perdido.
              </p>
              <div style="display:flex;justify-content:flex-end;gap:8px;">
                <button class="btn sm" id="perf-modal-cancel">Cancelar</button>
                <button class="btn sm danger" id="perf-modal-ok">Finalizar tarefa</button>
              </div>
            </div>
          </div>
        `
            : ''
        }
      `;
    },
    bind(el, ctx) {
      el.querySelector('#perf-always-wrap')?.addEventListener('click', () => {
        st.perfAlways = !st.perfAlways;
        ctx.toast(st.perfAlways ? 'Medição contínua ativada' : 'Medição só com janela aberta');
        ctx.rerender();
      });
      el.querySelectorAll('[data-perf-tab]').forEach((b) => {
        b.addEventListener('click', () => {
          st.perfTab = +b.dataset.perfTab;
          ctx.rerender();
        });
      });
      el.querySelectorAll('[data-perf-row]').forEach((tr) => {
        tr.addEventListener('click', () => {
          const exe = tr.dataset.perfRow;
          st.perfSel = st.perfSel === exe ? null : exe;
          ctx.rerender();
        });
      });
      el.querySelector('#perf-close-det')?.addEventListener('click', () => {
        st.perfSel = null;
        ctx.rerender();
      });
      el.querySelector('#perf-install-pawnio')?.addEventListener('click', () => {
        sysSnap.pawnioInstalled = true;
        sysSnap.cpuTemp = 64;
        ctx.toast('PawnIO instalado — temperatura da CPU ativa');
        ctx.rerender();
      });
      el.querySelector('#perf-meter')?.addEventListener('click', () => {
        ctx.toast(`${st.perfSel} adicionado ao Medidor`);
        ctx.go('meter');
      });
      el.querySelector('#perf-end')?.addEventListener('click', () => {
        const p = st.monProcs.find((x) => x.exe === st.perfSel);
        if (!p || p.system) return;
        st.perfModal = { exe: p.exe, name: p.name };
        ctx.rerender();
      });
      el.querySelector('#perf-modal-bd')?.addEventListener('click', (e) => {
        if (e.target.id === 'perf-modal-bd') {
          st.perfModal = null;
          ctx.rerender();
        }
      });
      el.querySelector('#perf-modal-cancel')?.addEventListener('click', () => {
        st.perfModal = null;
        ctx.rerender();
      });
      el.querySelector('#perf-modal-ok')?.addEventListener('click', () => {
        const exe = st.perfModal.exe;
        st.monProcs = st.monProcs.filter((x) => x.exe !== exe);
        st.perfSel = null;
        st.perfModal = null;
        ctx.toast(`${exe} encerrado`);
        ctx.rerender();
      });
    },
  };

  // ==================== 3. DISCOS E REDES ====================
  const FILE_SYSTEMS = ['NTFS', 'exFAT', 'FAT32'];
  const LEVEL_BADGE = {
    Good: { label: 'Bom', cls: 'ok' },
    Warn: { label: 'Atenção', cls: 'warn' },
    Risk: { label: 'Risco', cls: 'rec' },
    Unknown: { label: 'Sem dados', cls: '' },
  };

  function validateSheet(sh, vol) {
    const label = sh.label.trim();
    if (sh.kind === 'Format' || sh.kind === 'Create') {
      const max = sh.fs === 0 ? 32 : 11;
      if (label.length > max) {
        return sh.fs === 0
          ? 'Rótulo longo demais: até 32 letras no NTFS.'
          : `Rótulo longo demais: até 11 letras no ${FILE_SYSTEMS[sh.fs]}.`;
      }
      if (/["*/:<>?\\|]/.test(label)) return 'O rótulo não aceita " * / : < > ? \\ |';
      if (sh.fs === 2 && /[+,.;=[\]]/.test(label)) return 'O rótulo FAT32 não aceita + , . ; = [ ]';
    }
    if (sh.kind === 'Create' && sh.size.trim() !== '') {
      const n = Number(sh.size.trim());
      if (!Number.isInteger(n) || n <= 0) return 'Digite o tamanho em GB, só com números.';
    }
    if (sh.kind === 'Resize') {
      const n = Number(sh.size.trim());
      if (!Number.isInteger(n) || n <= 0 || n > 1000000) return 'Digite o tamanho em GB, só com números.';
    }
    if ((sh.kind === 'Format' || sh.kind === 'Delete') && vol?.onSystemDisk) {
      return 'Disco do Windows: formatar e apagar ficam bloqueados.';
    }
    if (sh.kind === 'Letter' && vol?.isWindows) {
      return 'A letra do Windows não muda.';
    }
    return null;
  }

  function makeSheet(kind, disk, volIdx) {
    const vol = disk.volumes[volIdx] || { letter: '?', label: '', total: 0, free: 0 };
    return {
      kind,
      diskNum: disk.number,
      diskName: disk.name || `Disco ${disk.number}`,
      vol,
      fs: 0,
      label: kind === 'Format' ? vol.label : '',
      quick: true,
      sectors: false,
      size: kind === 'Resize' ? String(Math.round(vol.total / 1e9)) : '',
      letters: ['F', 'G', 'H', 'I', 'J', 'K', 'M'],
      to: 0,
      typed: '',
    };
  }

  const screenStorage = {
    id: 'storage',
    navPage: 'Storage',
    label: '3. Discos e redes',
    rustFile: 'src/pages/storage.rs + src/sys/disks.rs',
    states: [
      {
        id: 'disks',
        label: 'Discos · Saúde e SMART',
        apply: () => {
          st.storeTab = 0;
          st.storeLoading = false;
          st.diskSel = 1; // Mostra o HD com alerta de 3 blocos ruins
          st.diskView = 0;
          st.diskSheet = null;
          st.diskRun = null;
        },
      },
      {
        id: 'tools',
        label: 'Ferramentas · Proteção Windows',
        apply: () => {
          st.storeTab = 0;
          st.storeLoading = false;
          st.diskSel = 0;
          st.diskVolIdx = 0; // C: Sistema (bloqueado)
          st.diskView = 1;
          st.diskSheet = null;
          st.diskRun = null;
        },
      },
      {
        id: 'sheet-format',
        label: 'Modal · Formatar / Riscos',
        apply: () => {
          st.storeTab = 0;
          st.storeLoading = false;
          st.diskSel = 1;
          st.diskVolIdx = 0; // E: Arquivos
          st.diskView = 1;
          st.diskRun = null;
          st.diskSheet = makeSheet('Format', st.disks[1], 0);
        },
      },
      {
        id: 'running',
        label: 'Log · Execução CHKDSK',
        apply: () => {
          st.storeTab = 0;
          st.storeLoading = false;
          st.diskSel = 0;
          st.diskVolIdx = 1;
          st.diskView = 1;
          st.diskSheet = null;
          st.diskRun = {
            title: 'Reparar D: (Jogos)',
            kind: 'Repair',
            done: 1,
            elapsed: '0:24',
            range: null,
            lines: [
              'O tipo do sistema de arquivos é NTFS.',
              'O rótulo do volume é Jogos.',
              'Estágio 1: examinando estrutura básica do sistema de arquivos…',
              '  100 por cento concluídos. (418920 registros de arquivo processados)',
              'Estágio 2: examinando vínculo de nomes de arquivo…',
              '  100 por cento concluídos. (524104 entradas de índice processadas)',
              'O Windows verificou o sistema de arquivos e efetuou correções.',
            ],
          };
        },
      },
      {
        id: 'nets',
        label: 'Redes',
        apply: () => {
          st.storeTab = 1;
          st.storeLoading = false;
          st.diskSheet = null;
        },
      },
    ],
    audit: [
      'Cabeçalho: <code>Discos e redes</code> + abas segmentadas <code>Discos</code> / <code>Redes</code> + estado de carregamento inicial <code>Lendo os discos e as redes…</code>',
      'Lista de discos físicos: nome, tipo/barramento/tamanho/letras, barra de espaço usado (<code>&gt;80%</code> âmbar, <code>&gt;92%</code> vermelho), badge de saúde SMART (<code>Bom</code>/<code>Atenção</code>/<code>Risco</code>/<code>Sem dados</code>), temperatura (<code>°C</code>), taxa <code>Ler / Gravar</code>, <code>Ativo %</code> e sparkline',
      'Painel direito — sub-aba <code>Saúde</code>: badge + temperatura, resumo SMART + eventos de blocos com erro em 30 dias, tabela (<code>Temperatura</code>, <code>Tempo ligado</code> em h/anos, atributos SMART, <code>Número de série</code>) e botão <code>Ler saúde de novo</code>',
      'Painel direito — sub-aba <code>Ferramentas</code>: seletor de volume, grupo <code>Verificar e reparar (CHKDSK)</code> (<code>Analisar</code>, <code>Reparar…</code>), grupo <code>Volume</code> (<code>Formatar…</code>, <code>Trocar letra…</code>, <code>Redimensionar…</code>, <code>Apagar partição…</code>) com bloqueio no disco do Windows, e grupo <code>Disco</code> (<code>Criar partição…</code>)',
      '6 modais reais com avisos e validações (<code>disks::refuse</code>): <code>Reparar</code> (riscos + switch <code>/r</code>), <code>Formatar</code> (confirmação digitando a letra + validação de rótulo NTFS/exFAT/FAT32 + switch rápida), <code>Trocar letra</code>, <code>Redimensionar</code>, <code>Apagar</code> (digitar a letra) e <code>Criar partição</code> (GPT automático se RAW), incluindo aviso vermelho se o Prisma estiver no volume',
      'Painel de execução ao vivo (<code>draw_run</code>): cronômetro, faixa aceita em <code>Redimensionar</code>, últimas linhas do log do CHKDSK/PowerShell, interpretação de códigos <code>0/1/2/3/-1</code> e botão <code>Fechar</code> travado enquanto roda',
      'Aba <code>Redes</code>: lista de adaptadores (<code>Conectado</code>/<code>Desconectado</code>, velocidade <code>Gbps/Mbps</code>, IP, <code>Baixando</code>, <code>Enviando</code>, totais e sparkline)',
    ],
    render() {
      if (st.storeLoading) {
        return `
          <div class="page-head">
            <div>
              <h1 class="page-title">Discos e redes</h1>
              <p class="page-sub">Tudo que está ligado no PC, em tempo real.</p>
            </div>
            <div class="tabs">
              <button class="tab-btn ${st.storeTab === 0 ? 'active' : ''}" data-st-tab="0">Discos</button>
              <button class="tab-btn ${st.storeTab === 1 ? 'active' : ''}" data-st-tab="1">Redes</button>
            </div>
          </div>
          <div class="card" style="padding:36px;text-align:center;color:var(--muted);">
            Lendo os discos e as redes…
          </div>
        `;
      }

      const d = st.disks[st.diskSel] || st.disks[0];
      const volIdx = Math.min(st.diskVolIdx, Math.max(0, d.volumes.length - 1));
      const curVol = d.volumes[volIdx] || null;
      const locked = Boolean(curVol && (curVol.isWindows || curVol.onSystemDisk));

      let content = '';
      if (st.storeTab === 1) {
        content = `
          <div style="display:flex;flex-direction:column;gap:10px;">
            ${st.nets
              .map(
                (n, i) => `
              <div class="card ${n.up ? 'active-ok' : ''}" style="display:grid;grid-template-columns:1.2fr 1fr 220px;gap:16px;align-items:center;padding:14px 18px;">
                <div style="min-width:0;">
                  <div style="font-size:15px;font-weight:600;color:var(--text);">${esc(n.name)}</div>
                  <div style="font-size:12.5px;color:var(--muted);margin-top:2px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(n.desc)}</div>
                  <div style="display:flex;align-items:center;gap:8px;margin-top:8px;flex-wrap:wrap;">
                    <span class="badge ${n.up ? 'ok' : ''}"><span class="dot"></span>${n.up ? 'Conectado' : 'Desconectado'}</span>
                    ${
                      n.up
                        ? `<span style="font-size:12.5px;color:var(--text2);">${
                            n.speed >= 1e9 ? `${n.speed / 1e9} Gbps` : `${Math.round(n.speed / 1e6)} Mbps`
                          }${n.ip ? ` · ${esc(n.ip)}` : ''}</span>`
                        : ''
                    }
                  </div>
                </div>
                <div>
                  <div style="font-size:13px;color:var(--text);">Baixando <strong>${fmtRate(n.downRate)}</strong></div>
                  <div style="font-size:13px;color:var(--text);margin-top:3px;">Enviando <strong>${fmtRate(n.upRate)}</strong></div>
                  <div style="font-size:12px;color:var(--muted);margin-top:7px;">Total: ${fmtMem(n.totalDown)} recebidos, ${fmtMem(n.totalUp)} enviados</div>
                </div>
                <div style="background:var(--bg);border:1px solid var(--border);border-radius:7px;padding:4px;">
                  ${areaSparkSvg(n.hist, n.up ? '#56e39f' : '#848ea3', `net-sp-${i}`, { w: 200, h: 42, style: 'width:100%;height:42px;display:block;' })}
                </div>
              </div>
            `
              )
              .join('')}
          </div>
        `;
      } else {
        // Right pane
        let rightBody = '';
        if (st.diskView === 0) {
          const lb = LEVEL_BADGE[d.health.level] || LEVEL_BADGE.Unknown;
          const tCol = d.health.temp >= 60 ? 'var(--rec)' : d.health.temp >= 50 ? 'var(--warn)' : 'var(--accent)';
          const kv = [];
          if (d.health.temp !== null) kv.push(['Temperatura', `${d.health.temp} °C`]);
          if (d.health.hours !== null) kv.push(['Tempo ligado', fmtHours(d.health.hours)]);
          kv.push(...d.health.details);
          kv.push(['Número de série', d.serial]);
          rightBody = `
            <div style="display:flex;align-items:center;justify-content:space-between;margin-top:4px;">
              <span class="badge ${lb.cls}">${lb.label}</span>
              ${d.health.temp !== null ? `<strong style="font-size:21px;color:${tCol};">${d.health.temp} °C</strong>` : ''}
            </div>
            <p style="margin:10px 0 12px;font-size:13px;color:var(--text2);line-height:1.45;">${esc(d.health.summary)}</p>
            <div style="flex:1;overflow-y:auto;">
              ${kv.map(([k, v]) => `<div class="kv-row"><span class="kv-k">${esc(k)}</span><span class="kv-v">${esc(v)}</span></div>`).join('')}
            </div>
            <button class="btn" id="st-rehealth" style="width:100%;margin-top:10px;">Ler saúde de novo</button>
          `;
        } else if (st.diskRun) {
          const run = st.diskRun;
          const isChk = run.kind === 'Scan' || run.kind === 'Repair';
          const outcomeMsg =
            run.done === null
              ? `Rodando há ${run.elapsed}. Num HD grande pode levar horas; não desligue o PC no meio.`
              : run.done === -1
              ? 'O Windows não conseguiu. O motivo está abaixo.'
              : run.kind === 'Repair' && run.isWindows
              ? 'No volume do Windows, o reparo roda na próxima reinicialização. Veja abaixo o que o CHKDSK disse.'
              : isChk && run.done === 0
              ? 'Nenhum problema encontrado.'
              : run.kind === 'Repair' && run.done === 1
              ? 'Erros encontrados e corrigidos.'
              : run.kind === 'Repair' && run.done === 2
              ? 'Limpeza feita, sem erros.'
              : run.kind === 'Scan'
              ? 'O CHKDSK achou problemas ou não conseguiu ler o volume. Veja abaixo; Reparar corrige.'
              : run.kind === 'Repair'
              ? 'O reparo não terminou agora. Veja abaixo o que o CHKDSK disse.'
              : 'Pronto.';
          const outcomeCol =
            run.done === null
              ? 'var(--text2)'
              : run.done === -1
              ? 'var(--rec)'
              : (run.kind === 'Repair' && run.isWindows) || (run.kind === 'Scan' && run.done !== 0) || (run.kind === 'Repair' && run.done > 2)
              ? 'var(--warn)'
              : 'var(--accent)';
          rightBody = `
            <div style="font-size:15px;font-weight:600;margin-top:4px;">${esc(run.title)}</div>
            <div style="font-size:12.5px;color:${outcomeCol};margin:6px 0 10px;line-height:1.4;">${esc(outcomeMsg)}</div>
            ${run.range ? `<div style="font-size:12.5px;color:var(--text2);margin-bottom:8px;">O Windows aceita de ${fmtDiskSize(run.range[0])} a ${fmtDiskSize(run.range[1])}.</div>` : ''}
            <div class="code-line" style="flex:1;overflow-y:auto;font-size:11.5px;line-height:1.45;white-space:pre-wrap;">${esc(run.lines.join('\n'))}</div>
            <button class="btn" id="st-run-close" ${run.done === null ? 'disabled' : ''} style="width:100%;margin-top:10px;">Fechar</button>
          `;
        } else {
          rightBody = `
            ${
              d.volumes.length === 0
                ? `<div style="font-size:13px;color:var(--muted);padding:10px 0;">Este disco não tem volume com letra.</div>`
                : `
                <select class="select" id="st-vol-sel" style="margin-top:4px;">
                  ${d.volumes.map((v, i) => `<option value="${i}" ${i === volIdx ? 'selected' : ''}>${v.letter}: ${v.label ? `(${esc(v.label)})` : ''}</option>`).join('')}
                </select>

                <div style="margin-top:12px;">
                  <div style="font-size:12.5px;font-weight:600;color:var(--text2);margin-bottom:6px;">Verificar e reparar (CHKDSK)</div>
                  <div style="display:grid;grid-template-columns:1fr 1fr;gap:8px;">
                    <button class="btn sm" id="st-btn-scan">Analisar</button>
                    <button class="btn sm" data-st-open="Repair">Reparar…</button>
                  </div>
                  <div style="font-size:11.5px;color:var(--muted);margin-top:6px;line-height:1.35;">
                    Analisar só lê o disco. Reparar mexe nele: leia os riscos antes.
                  </div>
                </div>

                <div style="margin-top:12px;">
                  <div style="font-size:12.5px;font-weight:600;color:var(--text2);margin-bottom:6px;">Volume</div>
                  <div style="display:grid;grid-template-columns:1fr 1fr;gap:8px;">
                    <button class="btn sm" data-st-open="Format" ${locked ? 'disabled' : ''}>Formatar…</button>
                    <button class="btn sm" data-st-open="Letter" ${curVol?.isWindows ? 'disabled' : ''}>Trocar letra…</button>
                    <button class="btn sm" data-st-open="Resize">Redimensionar…</button>
                    <button class="btn sm" data-st-open="Delete" ${locked ? 'disabled' : ''}>Apagar partição…</button>
                  </div>
                  ${
                    locked
                      ? `<div style="font-size:11.5px;color:var(--warn);margin-top:7px;">Disco do Windows: formatar e apagar ficam bloqueados.</div>`
                      : ''
                  }
                </div>
              `
            }
            <div style="margin-top:12px;padding-top:10px;border-top:1px solid var(--line);">
              <div style="font-size:12.5px;font-weight:600;color:var(--text2);margin-bottom:6px;">Disco</div>
              <button class="btn sm" data-st-open="Create" style="width:100%;">Criar partição…</button>
            </div>
          `;
        }

        content = `
          <div style="display:grid;grid-template-columns:1fr 326px;gap:14px;flex:1;min-height:0;">
            <div class="pane-body" style="display:flex;flex-direction:column;gap:10px;">
              ${st.disks
                .map((disk, i) => {
                  const sel = st.diskSel === i;
                  const lb = LEVEL_BADGE[disk.health.level] || LEVEL_BADGE.Unknown;
                  const tot = disk.volumes.reduce((a, v) => a + v.total, 0);
                  const free = disk.volumes.reduce((a, v) => a + v.free, 0);
                  const usedPct = tot > 0 ? Math.min(100, Math.round((1 - free / tot) * 100)) : 0;
                  const barCls = usedPct > 92 ? 'rec' : usedPct > 80 ? 'warn' : '';
                  const letters = disk.volumes.map((v) => `${v.letter}:`).join(' ') || 'Sem letra';
                  const tCol = disk.health.temp >= 60 ? 'rec' : disk.health.temp >= 50 ? 'warn' : 'cyan';
                  return `
                    <div class="card ${sel ? 'active-cyan' : ''}" data-st-disk="${i}" style="cursor:pointer;display:grid;grid-template-columns:1fr 216px;gap:16px;padding:14px 16px;">
                      <div style="min-width:0;display:flex;flex-direction:column;justify-content:space-between;">
                        <div>
                          <div style="font-size:15px;font-weight:600;color:var(--text);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(disk.name)}</div>
                          <div style="font-size:12.5px;color:var(--muted);margin-top:2px;">${disk.kind} ${disk.bus} · ${fmtDiskSize(disk.size)} · ${letters}</div>
                        </div>
                        ${
                          tot > 0
                            ? `
                          <div style="margin-top:10px;">
                            <div class="bar-track"><div class="bar-fill ${barCls}" style="width:${usedPct}%;"></div></div>
                            <div style="font-size:11.5px;color:var(--muted);margin-top:5px;">${fmtDiskSize(free)} livres de ${fmtDiskSize(tot)}</div>
                          </div>
                        `
                            : `<div style="font-size:12px;color:var(--muted);margin-top:10px;">Sem partição montada</div>`
                        }
                      </div>
                      <div style="display:flex;flex-direction:column;justify-content:space-between;gap:4px;">
                        <div style="display:flex;justify-content:space-between;align-items:center;gap:6px;">
                          <span class="badge ${lb.cls}">${lb.label}</span>
                          ${disk.health.temp !== null ? `<span class="badge ${tCol}">${disk.health.temp} °C</span>` : ''}
                        </div>
                        <div style="font-size:12px;color:var(--text2);">Ler ${fmtRate(disk.read)} · Gravar ${fmtRate(disk.write)}</div>
                        <div style="font-size:11.5px;color:var(--muted);">Ativo ${Math.round(disk.active)}%</div>
                        <div style="background:var(--bg);border:1px solid var(--border);border-radius:5px;padding:2px;">
                          ${areaSparkSvg(disk.hist, '#72c6ff', `dsk-sp-${i}`, { w: 190, h: 24, style: 'width:100%;height:24px;display:block;' })}
                        </div>
                      </div>
                    </div>
                  `;
                })
                .join('')}
            </div>

            <div class="card" style="display:flex;flex-direction:column;min-height:0;gap:10px;">
              <div class="tabs" style="width:100%;display:grid;grid-template-columns:1fr 1fr;">
                <button class="tab-btn ${st.diskView === 0 ? 'active' : ''}" data-st-view="0" style="justify-content:center;">Saúde</button>
                <button class="tab-btn ${st.diskView === 1 ? 'active' : ''}" data-st-view="1" style="justify-content:center;">Ferramentas</button>
              </div>
              ${rightBody}
            </div>
          </div>
        `;
      }

      // Sheet modal
      let sheetHtml = '';
      if (st.diskSheet) {
        const sh = st.diskSheet;
        const vName = sh.vol.label ? `${sh.vol.letter}: (${sh.vol.label})` : `${sh.vol.letter}:`;
        const titles = {
          Repair: `Reparar ${vName}`,
          Format: `Formatar ${vName}`,
          Letter: `Trocar a letra de ${vName}`,
          Resize: `Redimensionar ${vName}`,
          Delete: `Apagar a partição ${vName}`,
          Create: `Criar partição em ${sh.diskName}`,
        };
        const used = Math.max(0, sh.vol.total - sh.vol.free);
        const destroy = sh.kind === 'Format' || sh.kind === 'Delete';
        const err = validateSheet(sh, sh.vol);
        const typedOk = !destroy || sh.typed.trim().toUpperCase() === sh.vol.letter;
        const canGo = !err && typedOk;
        const goLabel = { Repair: 'Reparar', Format: 'Formatar', Letter: 'Trocar', Resize: 'Redimensionar', Delete: 'Apagar', Create: 'Criar' }[sh.kind];

        const risks = {
          Repair: [
            ['Riscos do reparo:', 'var(--warn)'],
            ['• Arquivos em partes corrompidas do disco podem ser apagados ou ir para a pasta FOUND.000.', 'var(--text2)'],
            ['• O volume é desmontado: programas com arquivos abertos nele perdem o que não foi salvo.', 'var(--text2)'],
            ['• No volume do Windows, o reparo só roda na próxima reinicialização.', 'var(--text2)'],
            ['• Num HD grande pode levar horas. Não desligue o PC no meio.', 'var(--text2)'],
          ],
          Format: [
            [`Tudo em ${vName} será apagado: ${fmtDiskSize(used)} usados. Isso não tem volta.`, 'var(--warn)'],
            ['Programas com arquivos abertos nesse volume perdem o que não foi salvo.', 'var(--text2)'],
          ],
          Delete: [
            [`Tudo em ${vName} será apagado: ${fmtDiskSize(used)} usados. Isso não tem volta.`, 'var(--warn)'],
            ['Programas com arquivos abertos nesse volume perdem o que não foi salvo.', 'var(--text2)'],
          ],
          Letter: [[`Programas instalados, atalhos e bibliotecas de jogos que usam ${sh.vol.letter}: param de achar os arquivos até a letra voltar.`, 'var(--warn)']],
          Resize: [['Diminuir libera espaço para outra partição; aumentar usa o espaço livre logo depois dela. O Windows não diminui além do que está em uso. Faça uma cópia do que importa antes.', 'var(--text2)']],
          Create: [['Usa o espaço livre do disco, sem mexer nas partições que já existem. Disco novo, sem partições, é preparado como GPT.', 'var(--text2)']],
        }[sh.kind];

        if (sh.kind !== 'Create' && sh.vol.prismaOn) {
          risks.push(['O Prisma está nesse volume: ele e as configurações dele podem parar de funcionar.', 'var(--rec)']);
        }

        sheetHtml = `
          <div class="modal-backdrop" id="st-sheet-bd" style="align-items:center;padding-top:0;">
            <div class="palette-modal" style="width:550px;padding:18px 22px;">
              <h3 style="margin:0 0 12px;font-size:17px;font-weight:600;">${esc(titles[sh.kind])}</h3>
              <div style="display:flex;flex-direction:column;gap:7px;margin-bottom:14px;">
                ${risks.map(([t, col]) => `<div style="font-size:13px;color:${col};line-height:1.4;">${esc(t)}</div>`).join('')}
              </div>

              <div style="display:flex;flex-direction:column;gap:10px;">
                ${
                  sh.kind === 'Repair'
                    ? `
                  <label class="switch-wrap" id="sh-sec-wrap">
                    <span class="switch ${sh.sectors ? 'on' : ''}"></span>
                    <span>Procurar setores ruins (/r): bem mais lento</span>
                  </label>
                `
                    : ''
                }
                ${
                  sh.kind === 'Create'
                    ? `
                  <div style="display:grid;grid-template-columns:170px 1fr;gap:10px;align-items:center;">
                    <span style="font-size:13px;color:var(--text2);">Tamanho (GB)</span>
                    <div class="search-box"><input id="sh-size" type="text" value="${esc(sh.size)}" placeholder="Todo o espaço livre"></div>
                  </div>
                `
                    : ''
                }
                ${
                  sh.kind === 'Format' || sh.kind === 'Create'
                    ? `
                  <div style="display:grid;grid-template-columns:170px 1fr;gap:10px;align-items:center;">
                    <span style="font-size:13px;color:var(--text2);">Sistema de arquivos</span>
                    <select class="select" id="sh-fs">
                      ${FILE_SYSTEMS.map((f, i) => `<option value="${i}" ${sh.fs === i ? 'selected' : ''}>${f}</option>`).join('')}
                    </select>
                  </div>
                  <div style="display:grid;grid-template-columns:170px 1fr;gap:10px;align-items:center;">
                    <span style="font-size:13px;color:var(--text2);">Rótulo</span>
                    <div class="search-box"><input id="sh-lbl" type="text" value="${esc(sh.label)}" placeholder="Sem rótulo"></div>
                  </div>
                `
                    : ''
                }
                ${
                  sh.kind === 'Format'
                    ? `
                  <label class="switch-wrap" id="sh-quick-wrap">
                    <span class="switch ${sh.quick ? 'on' : ''}"></span>
                    <span>Formatação rápida (sem ela, o Windows lê o disco todo e demora)</span>
                  </label>
                `
                    : ''
                }
                ${
                  sh.kind === 'Letter'
                    ? `
                  <div style="display:grid;grid-template-columns:170px 1fr;gap:10px;align-items:center;">
                    <span style="font-size:13px;color:var(--text2);">Nova letra</span>
                    <select class="select" id="sh-to">
                      ${sh.letters.map((c, i) => `<option value="${i}" ${sh.to === i ? 'selected' : ''}>${c}:</option>`).join('')}
                      <option value="${sh.letters.length}" ${sh.to === sh.letters.length ? 'selected' : ''}>Sem letra</option>
                    </select>
                  </div>
                `
                    : ''
                }
                ${
                  sh.kind === 'Resize'
                    ? `
                  <div style="display:grid;grid-template-columns:170px 1fr;gap:10px;align-items:center;">
                    <span style="font-size:13px;color:var(--text2);">Novo tamanho (GB)</span>
                    <div class="search-box"><input id="sh-size" type="text" value="${esc(sh.size)}" placeholder="Em GB"></div>
                  </div>
                `
                    : ''
                }
                ${
                  destroy
                    ? `
                  <div style="display:grid;grid-template-columns:170px 1fr;gap:10px;align-items:center;">
                    <span style="font-size:13px;color:var(--text2);">Para confirmar, digite</span>
                    <div class="search-box"><input id="sh-typed" type="text" value="${esc(sh.typed)}" placeholder="A letra ${sh.vol.letter}"></div>
                  </div>
                `
                    : ''
                }
              </div>

              ${err ? `<div style="margin-top:12px;font-size:12.5px;color:var(--rec);">${esc(err)}</div>` : ''}

              <div style="display:flex;justify-content:flex-end;gap:8px;margin-top:18px;">
                <button class="btn sm" id="sh-cancel">Cancelar</button>
                <button class="btn sm ${destroy ? 'danger' : 'primary'}" id="sh-go" ${canGo ? '' : 'disabled'}>${goLabel}</button>
              </div>
            </div>
          </div>
        `;
      }

      return `
        <div class="page-head">
          <div>
            <h1 class="page-title">Discos e redes</h1>
            <p class="page-sub">Tudo que está ligado no PC, em tempo real.</p>
          </div>
          <div class="tabs">
            <button class="tab-btn ${st.storeTab === 0 ? 'active' : ''}" data-st-tab="0">Discos</button>
            <button class="tab-btn ${st.storeTab === 1 ? 'active' : ''}" data-st-tab="1">Redes</button>
          </div>
        </div>
        ${content}
        ${sheetHtml}
      `;
    },
    bind(el, ctx) {
      el.querySelectorAll('[data-st-tab]').forEach((b) => {
        b.addEventListener('click', () => {
          st.storeTab = +b.dataset.stTab;
          ctx.rerender();
        });
      });
      el.querySelectorAll('[data-st-disk]').forEach((c) => {
        c.addEventListener('click', () => {
          st.diskSel = +c.dataset.stDisk;
          st.diskVolIdx = 0;
          ctx.rerender();
        });
      });
      el.querySelectorAll('[data-st-view]').forEach((b) => {
        b.addEventListener('click', () => {
          st.diskView = +b.dataset.stView;
          ctx.rerender();
        });
      });
      el.querySelector('#st-rehealth')?.addEventListener('click', () => {
        ctx.toast('Relendo saúde SMART e eventos dos discos…');
      });
      el.querySelector('#st-vol-sel')?.addEventListener('change', (e) => {
        st.diskVolIdx = +e.target.value;
        ctx.rerender();
      });
      el.querySelector('#st-btn-scan')?.addEventListener('click', () => {
        const d = st.disks[st.diskSel];
        const v = d.volumes[st.diskVolIdx] || d.volumes[0];
        if (!v) return;
        st.diskRun = {
          title: `Analisar ${v.letter}: ${v.label ? `(${v.label})` : ''}`,
          kind: 'Scan',
          done: 0,
          elapsed: '0:09',
          range: null,
          lines: [
            `O tipo do sistema de arquivos é NTFS.`,
            `Estágio 1: examinando estrutura básica…`,
            `O Windows verificou o sistema de arquivos e não encontrou problemas.`,
          ],
        };
        ctx.rerender();
      });
      el.querySelectorAll('[data-st-open]').forEach((b) => {
        b.addEventListener('click', () => {
          const d = st.disks[st.diskSel];
          st.diskSheet = makeSheet(b.dataset.stOpen, d, st.diskVolIdx);
          ctx.rerender();
        });
      });
      el.querySelector('#st-run-close')?.addEventListener('click', () => {
        st.diskRun = null;
        ctx.rerender();
      });

      // Sheet bindings
      el.querySelector('#st-sheet-bd')?.addEventListener('click', (e) => {
        if (e.target.id === 'st-sheet-bd') {
          st.diskSheet = null;
          ctx.rerender();
        }
      });
      el.querySelector('#sh-cancel')?.addEventListener('click', () => {
        st.diskSheet = null;
        ctx.rerender();
      });
      el.querySelector('#sh-sec-wrap')?.addEventListener('click', () => {
        st.diskSheet.sectors = !st.diskSheet.sectors;
        ctx.rerender();
      });
      el.querySelector('#sh-quick-wrap')?.addEventListener('click', () => {
        st.diskSheet.quick = !st.diskSheet.quick;
        ctx.rerender();
      });
      el.querySelector('#sh-fs')?.addEventListener('change', (e) => {
        st.diskSheet.fs = +e.target.value;
        ctx.rerender();
      });
      el.querySelector('#sh-to')?.addEventListener('change', (e) => {
        st.diskSheet.to = +e.target.value;
        ctx.rerender();
      });
      el.querySelector('#sh-lbl')?.addEventListener('input', (e) => {
        st.diskSheet.label = e.target.value;
        ctx.rerenderKeepFocus('#sh-lbl');
      });
      el.querySelector('#sh-size')?.addEventListener('input', (e) => {
        st.diskSheet.size = e.target.value;
        ctx.rerenderKeepFocus('#sh-size');
      });
      el.querySelector('#sh-typed')?.addEventListener('input', (e) => {
        st.diskSheet.typed = e.target.value;
        ctx.rerenderKeepFocus('#sh-typed');
      });
      el.querySelector('#sh-go')?.addEventListener('click', () => {
        const sh = st.diskSheet;
        const vName = sh.vol.label ? `${sh.vol.letter}: (${sh.vol.label})` : `${sh.vol.letter}:`;
        st.diskRun = {
          title: `${sh.kind === 'Create' ? `Criar partição em ${sh.diskName}` : `${sh.kind} ${vName}`}`,
          kind: sh.kind,
          done: 0,
          elapsed: '0:04',
          range: sh.kind === 'Resize' ? [Math.round(sh.vol.total - sh.vol.free), sh.vol.total] : null,
          lines: ['Executando via PowerShell como administrador…', 'Operação concluída com sucesso (@@fim 0).'],
        };
        st.diskSheet = null;
        ctx.rerender();
      });
    },
  };

  // ==================== 4. ESPAÇO EM DISCO ====================
  // Paleta tonal coesa (obsidiana/azul, ZERO arco-íris) para o mapa visual
  const TREEMAP_TONES = ['#2a527a', '#214263', '#336291', '#1b3652', '#26496d', '#3b6d9e', '#1e3c59', '#2f5a84'];
  function toneFor(name) {
    let h = 7;
    for (let i = 0; i < name.length; i++) h = (h * 31 + name.charCodeAt(i)) >>> 0;
    return TREEMAP_TONES[h % TREEMAP_TONES.length];
  }

  function squarifyLayout(items, x, y, w, h, out) {
    const total = items.reduce((a, b) => a + b.size, 0);
    if (!items.length || total <= 0 || w < 2 || h < 2) return;
    const area = w * h;
    const scale = area / total;
    const side = Math.min(w, h);
    let n = 0;
    let sum = 0;
    let best = Infinity;
    while (n < items.length) {
      const v = items[n].size * scale;
      const s = sum + v;
      const hi = items[0].size * scale;
      const lo = Math.max(v, 1e-9);
      const worst = Math.max((side * side * hi) / (s * s), (s * s) / (side * side * lo));
      if (worst > best && n > 0) break;
      best = worst;
      sum = s;
      n++;
    }
    const thick = sum / side;
    let pos = 0;
    for (let i = 0; i < n; i++) {
      const it = items[i];
      const len = (it.size * scale) / thick;
      const rect = w >= h ? { x, y: y + pos, w: thick, h: len } : { x: x + pos, y, w: len, h: thick };
      out.push({ ...it, rect });
      pos += len;
    }
    if (w >= h) squarifyLayout(items.slice(n), x + thick, y, w - thick, h, out);
    else squarifyLayout(items.slice(n), x, y + thick, w, h - thick, out);
  }

  const screenAnalyze = {
    id: 'analyze',
    navPage: 'Analyze',
    label: '4. Espaço em disco',
    rustFile: 'src/pages/analyze.rs',
    states: [
      {
        id: 'empty',
        label: 'Inicial (sem análise)',
        apply: () => {
          st.scanPhase = 'empty';
          st.scanModal = null;
          st.scanMenu = null;
        },
      },
      {
        id: 'scanning',
        label: 'Lendo MFT (progresso)',
        apply: () => {
          st.scanPhase = 'scanning';
          st.scanProgressDone = 482100;
          st.scanProgressTotal = 640000;
          st.scanModal = null;
          st.scanMenu = null;
        },
      },
      {
        id: 'folders',
        label: 'Pastas + Mapa visual',
        apply: () => {
          st.scanPhase = 'ready';
          st.scanTab = 0;
          st.scanAt = 'root';
          st.scanSel = 'jogos';
          st.scanDeleting = false;
          st.scanModal = null;
          st.scanMenu = null;
        },
      },
      {
        id: 'type-pick',
        label: 'Por extensão (lote + apagar)',
        apply: () => {
          st.scanPhase = 'ready';
          st.scanTab = 2;
          st.scanActiveType = 'pak';
          st.scanPick = ['p1', 'p2', 'p5'];
          st.scanDeleting = false;
          st.scanModal = null;
          st.scanMenu = null;
        },
      },
      {
        id: 'confirm-del',
        label: 'Confirmar exclusão / Protegidos',
        apply: () => {
          st.scanPhase = 'ready';
          st.scanTab = 2;
          st.scanActiveType = 'pak';
          st.scanPick = ['p1', 'p2', 'p5'];
          st.scanDeleting = false;
          st.scanModal = { kind: 'purge' };
          st.scanMenu = null;
        },
      },
    ],
    audit: [
      'Cabeçalho: <code>Espaço em disco</code> + estatística (<code>N arquivos em X,X s, lendo a tabela do NTFS</code> / <code>percorrendo as pastas</code>) + seletor de disco (<code>Disco C:</code>, <code>D:</code>…) + botão <code>Analisar</code> (CTA único azul)',
      'Estados iniciais reais: vazio (<code>Escolha um disco e clique em Analisar.</code>) e varredura MFT em andamento (<code>Lendo X de Y registros</code> + barra de progresso)',
      'Abas da árvore à esquerda: <code>Pastas</code>, <code>Maiores arquivos</code> e aba dinâmica por extensão (<code>.pak</code>, <code>.mp4</code>, <code>Sem extensão</code>)',
      'Navegação em pastas: botão <code>←</code> voltar, caminho atual, botão <code>Atualizar</code> (relê só a pasta aberta), chevron <code>›</code> nas subpastas e barras proporcionais por tamanho',
      'Seleção múltipla em lote (checkboxes <code>.chk</code>, Shift/Ctrl) na aba por extensão + menu de contexto (<code>Abrir no Explorador</code>, <code>Excluir para sempre</code>)',
      'Rodapé de ações: <code>Abrir no Explorador</code> e <code>Apagar</code> (Lixeira, pede admin quando sem elevação e bloqueia arquivos protegidos) / <code>Excluir para sempre</code> na aba por extensão com progresso <code>Apagando X/Y…</code>',
      'Mapa visual (treemap squarified interativo): fatias proporcionais por pasta/arquivo em paleta tonal obsidiana/azul (sem arco-íris), clique na pasta navega para dentro dela',
      'Cartão <code>Tipos de arquivo</code>: extensões por espaço ocupado (<code>arquivos · tamanho · %</code>) abrindo a aba da extensão ao clicar',
      'Modais reais: <code>Enviar para a Lixeira?</code>, <code>Excluir para sempre?</code> (avisando quantos arquivos do sistema ficam de fora), <code>Arquivos do sistema</code> e <code>Alguns arquivos não foram apagados</code>',
    ],
    render() {
      const drvLetter = st.scanDrives[st.scanDrive] || 'D';
      const sub =
        st.scanPhase === 'ready'
          ? `${st.scanFilesCount.toLocaleString('pt-BR')} arquivos em ${fmtPt(st.scanElapsed, 1)} s, ${st.scanUsedMft ? 'lendo a tabela do NTFS' : 'percorrendo as pastas'}`
          : 'Mostra o que ocupa espaço em cada disco.';

      let body = '';
      if (st.scanPhase === 'empty') {
        body = `
          <div class="card" style="flex:1;display:flex;flex-direction:column;align-items:center;justify-content:center;gap:10px;text-align:center;">
            <div style="font-size:15px;color:var(--text2);">Escolha um disco e clique em Analisar.</div>
            <div style="font-size:12.5px;color:var(--muted);">Em discos NTFS com permissão, o Prisma lê a tabela MFT em poucos segundos.</div>
          </div>
        `;
      } else if (st.scanPhase === 'scanning') {
        const pct = Math.min(100, Math.round((st.scanProgressDone / st.scanProgressTotal) * 100));
        body = `
          <div class="card" style="flex:1;display:flex;flex-direction:column;align-items:center;justify-content:center;gap:14px;">
            <div style="font-size:15px;color:var(--text2);">Lendo ${st.scanProgressDone.toLocaleString('pt-BR')} de ${st.scanProgressTotal.toLocaleString('pt-BR')} registros</div>
            <div class="bar-track" style="width:360px;max-width:85%;height:8px;">
              <div class="bar-fill" style="width:${pct}%;"></div>
            </div>
            <div style="font-size:12px;color:var(--muted);">${pct}% concluído</div>
          </div>
        `;
      } else {
        const folder = st.scanFolders[st.scanAt] || st.scanFolders.root;
        const typeList = st.scanTypeFiles[st.scanActiveType] || st.scanTypeFiles.pak;
        const typeLabel = st.scanActiveType ? `.${st.scanActiveType}` : 'Sem extensão';
        const typed = st.scanTab === 2;

        // Lista da esquerda
        let listRows = [];
        if (st.scanTab === 0) {
          listRows = folder.children.map((id) => st.scanNodes[id]).filter(Boolean);
        } else if (st.scanTab === 1) {
          listRows = st.scanLargest;
        } else {
          listRows = typeList;
        }
        const maxRef = st.scanTab === 0 ? folder.size : listRows[0]?.size || 1;

        // Sub-barra
        let subBar = '';
        if (st.scanTab === 0) {
          subBar = `
            <div style="display:flex;align-items:center;gap:8px;margin-bottom:8px;">
              <button class="btn sm" id="an-up" ${folder.parent ? '' : 'disabled'} style="width:36px;padding:0;">←</button>
              <span style="flex:1;font-size:12.5px;color:var(--text2);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(folder.path)}</span>
              <button class="btn sm" id="an-refresh">Atualizar</button>
            </div>
          `;
        } else if (st.scanTab === 1) {
          subBar = `<div style="font-size:12.5px;color:var(--text2);margin-bottom:8px;">Os ${listRows.length} maiores arquivos do disco</div>`;
        } else {
          const pickedSize = typeList.filter((f) => st.scanPick.includes(f.id)).reduce((a, b) => a + b.size, 0);
          subBar = `
            <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;margin-bottom:8px;">
              <span style="font-size:12.5px;color:var(--text2);">
                ${
                  st.scanPick.length
                    ? `${st.scanPick.length} escolhidos, ${fmtMem(pickedSize)}`
                    : `${typeList.length} arquivos, do maior para o menor. Ctrl e Shift escolhem vários.`
                }
              </span>
              ${st.scanPick.length ? '<button class="btn sm" id="an-clear-pick" style="height:24px;font-size:11.5px;">Limpar</button>' : ''}
            </div>
          `;
        }

        // Rodapé da lista
        const selectedNode = st.scanNodes[st.scanSel] || st.scanLargest.find((x) => x.id === st.scanSel);
        const targetPath = typed
          ? typeList.find((f) => f.id === st.scanPick[0])
            ? `${typeList.find((f) => f.id === st.scanPick[0]).parentPath}\\${typeList.find((f) => f.id === st.scanPick[0]).name}`
            : 'Clique num arquivo para escolher; o botão direito abre opções.'
          : selectedNode
          ? selectedNode.path
          : folder.path;

        const delStatus = st.scanDeleting
          ? st.scanDelRecycle || st.scanDelTotal <= 1
            ? 'Apagando…'
            : `Apagando ${st.scanDelDone}/${st.scanDelTotal}…`
          : null;

        const canDeleteNormal = st.scanElevated && selectedNode && !selectedNode.protected && !st.scanDeleting;
        const canPurge = typed && st.scanPick.length > 0 && !st.scanDeleting;

        // Treemap
        const tmItems = folder.children
          .map((id) => st.scanNodes[id])
          .filter((n) => n && n.size > 0);
        const cells = [];
        squarifyLayout(tmItems, 0, 0, 520, 268, cells);

        body = `
          <div style="display:grid;grid-template-columns:0.95fr 1.05fr;gap:14px;flex:1;min-height:0;">
            <div class="card pane-scroll" style="padding:12px 14px;">
              <div class="tabs" style="margin-bottom:10px;">
                <button class="tab-btn ${st.scanTab === 0 ? 'active' : ''}" data-an-tab="0">Pastas</button>
                <button class="tab-btn ${st.scanTab === 1 ? 'active' : ''}" data-an-tab="1">Maiores arquivos</button>
                ${
                  st.scanActiveType !== null
                    ? `<button class="tab-btn ${st.scanTab === 2 ? 'active' : ''}" data-an-tab="2">${esc(typeLabel)}</button>`
                    : ''
                }
              </div>

              ${subBar}

              <div class="pane-body" style="display:flex;flex-direction:column;gap:4px;">
                ${listRows
                  .map((item, rowIdx) => {
                    const isSel = typed ? st.scanPick.includes(item.id) : st.scanSel === item.id;
                    const frac = Math.min(100, Math.round((item.size / Math.max(1, maxRef)) * 100));
                    const barCls = frac >= 55 ? 'rec' : frac >= 25 ? 'warn' : '';
                    return `
                      <div class="list-item ${isSel ? 'active' : ''}" data-an-row="${esc(item.id)}" data-an-ridx="${rowIdx}" style="padding:7px 10px;margin-bottom:0;">
                        ${
                          typed
                            ? `<span class="chk ${isSel ? 'on' : ''}">${isSel ? '✓' : ''}</span>`
                            : ''
                        }
                        <div style="flex:1;min-width:0;">
                          <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;">
                            <span style="font-size:13.5px;color:${item.isDir ? 'var(--accent)' : 'var(--text)'};white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">
                              ${esc(item.name)}${item.protected ? ' <span class="badge warn" style="height:18px;font-size:10px;">Sistema</span>' : ''}
                            </span>
                            <span style="font-size:12.5px;font-weight:600;color:var(--text);flex:none;">${fmtMem(item.size)}</span>
                          </div>
                          ${
                            typed
                              ? `<div style="font-size:11px;color:var(--muted);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(item.parentPath)}</div>`
                              : `<div class="bar-track" style="height:4px;margin-top:5px;"><div class="bar-fill ${barCls}" style="width:${Math.max(2, frac)}%;"></div></div>`
                          }
                        </div>
                        ${
                          item.isDir
                            ? `<button class="btn sm" data-an-enter="${esc(item.id)}" title="Abrir pasta" style="height:26px;width:26px;padding:0;">›</button>`
                            : typed
                            ? `<button class="btn sm" data-an-ctx="${esc(item.id)}" title="Mais opções" style="height:24px;width:24px;padding:0;">⋯</button>`
                            : ''
                        }
                      </div>
                    `;
                  })
                  .join('')}
              </div>

              <div style="border-top:1px solid var(--line);padding-top:8px;margin-top:8px;">
                <div style="font-size:12px;color:${delStatus ? 'var(--accent)' : 'var(--text2)'};white-space:nowrap;overflow:hidden;text-overflow:ellipsis;margin-bottom:7px;">
                  ${esc(delStatus || targetPath)}
                </div>
                ${
                  st.scanDeleting && st.scanDelTotal > 0
                    ? `<div class="bar-track" style="height:5px;margin-bottom:8px;"><div class="bar-fill" style="width:${Math.round((st.scanDelDone / st.scanDelTotal) * 100)}%;"></div></div>`
                    : ''
                }
                <div style="display:grid;grid-template-columns:1fr 1fr;gap:8px;">
                  <button class="btn sm" id="an-exp" ${typed && st.scanPick.length === 0 ? 'disabled' : ''}>Abrir no Explorador</button>
                  ${
                    typed
                      ? `<button class="btn sm danger" id="an-purge" ${canPurge ? '' : 'disabled'}>${st.scanDeleting ? 'Apagando…' : 'Excluir para sempre'}</button>`
                      : `<button class="btn sm" id="an-del" ${canDeleteNormal ? '' : 'disabled'}>${
                          st.scanDeleting ? 'Apagando…' : st.scanElevated ? 'Apagar' : 'Apagar pede admin'
                        }</button>`
                  }
                </div>
              </div>
            </div>

            <div style="display:flex;flex-direction:column;gap:12px;min-height:0;">
              <div class="card" style="padding:10px;">
                <div style="position:relative;width:100%;height:268px;border-radius:7px;overflow:hidden;background:var(--bg);">
                  ${cells
                    .map((c) => {
                      const lPct = (c.rect.x / 520) * 100;
                      const tPct = (c.rect.y / 268) * 100;
                      const wPct = (c.rect.w / 520) * 100;
                      const hPct = (c.rect.h / 268) * 100;
                      const showTitle = c.rect.w > 54 && c.rect.h > 22;
                      const showSize = c.rect.w > 54 && c.rect.h > 42;
                      return `
                        <div data-an-tile="${esc(c.id)}" data-an-dir="${c.isDir ? '1' : '0'}" title="${esc(c.name)} · ${fmtMem(c.size)}"
                          style="position:absolute;left:calc(${lPct.toFixed(2)}% + 1.5px);top:calc(${tPct.toFixed(2)}% + 1.5px);width:calc(${wPct.toFixed(2)}% - 3px);height:calc(${hPct.toFixed(2)}% - 3px);
                          background:${toneFor(c.name)};border:1px solid rgba(255,255,255,0.14);border-radius:5px;padding:4px 7px;overflow:hidden;cursor:${c.isDir ? 'pointer' : 'default'};">
                          ${showTitle ? `<div style="font-size:12px;font-weight:600;color:#eef1f7;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(c.name)}</div>` : ''}
                          ${showSize ? `<div style="font-size:11px;color:rgba(238,241,247,0.82);">${fmtMem(c.size)}</div>` : ''}
                        </div>
                      `;
                    })
                    .join('')}
                </div>
              </div>

              <div class="card pane-scroll" style="flex:1;min-height:0;padding:12px 14px;">
                <h2 class="card-title" style="margin-bottom:8px;">Tipos de arquivo</h2>
                <div class="pane-body" style="display:flex;flex-direction:column;gap:2px;">
                  ${st.scanTypes
                    .map((ty) => {
                      const active = st.scanTab === 2 && st.scanActiveType === ty.ext;
                      const pct = fmtPt((ty.size / st.scanFolders.root.size) * 100, 1);
                      return `
                        <div class="list-item ${active ? 'active' : ''}" data-an-type="${esc(ty.ext)}" style="padding:5px 9px;margin-bottom:0;">
                          <span style="width:11px;height:11px;border-radius:3px;background:${toneFor(ty.ext || 'none')};flex:none;"></span>
                          <span style="width:110px;font-size:13px;font-weight:500;">${esc(ty.ext ? `.${ty.ext}` : 'Sem extensão')}</span>
                          <span style="flex:1;font-size:12px;color:var(--muted);">${ty.files.toLocaleString('pt-BR')} arquivos</span>
                          <span style="font-size:13px;font-weight:500;width:76px;text-align:right;">${fmtMem(ty.size)}</span>
                          <span style="font-size:12px;color:var(--muted);width:52px;text-align:right;">${pct}%</span>
                        </div>
                      `;
                    })
                    .join('')}
                </div>
              </div>
            </div>
          </div>
        `;
      }

      // Modals
      let modalHtml = '';
      if (st.scanModal) {
        const list = st.scanTypeFiles[st.scanActiveType] || st.scanTypeFiles.pak;
        const picked = list.filter((f) => st.scanPick.includes(f.id));
        const okItems = picked.filter((f) => !f.protected);
        const skipCount = picked.length - okItems.length;
        const okSize = okItems.reduce((a, b) => a + b.size, 0);

        if (st.scanModal.kind === 'purge') {
          if (okItems.length === 0) {
            modalHtml = `
              <div class="modal-backdrop" id="an-modal-bd" style="align-items:center;padding-top:0;">
                <div class="palette-modal" style="width:450px;padding:18px 20px;">
                  <h3 style="margin:0 0 8px;font-size:16px;font-weight:600;">Arquivos do sistema</h3>
                  <p style="margin:0 0 16px;font-size:13px;color:var(--text2);line-height:1.45;">
                    O Prisma não apaga arquivos do Windows, das pastas de programas nem os de paginação e hibernação.
                  </p>
                  <div style="display:flex;justify-content:flex-end;">
                    <button class="btn sm primary" id="an-modal-cancel">Entendi</button>
                  </div>
                </div>
              </div>
            `;
          } else {
            modalHtml = `
              <div class="modal-backdrop" id="an-modal-bd" style="align-items:center;padding-top:0;">
                <div class="palette-modal" style="width:480px;padding:18px 20px;">
                  <h3 style="margin:0 0 8px;font-size:16px;font-weight:600;">Excluir para sempre?</h3>
                  <p style="margin:0 0 16px;font-size:13px;color:var(--text2);line-height:1.45;">
                    ${okItems.length} arquivos, ${fmtMem(okSize)} no total, serão apagados para sempre. Eles não vão para a Lixeira e não dá para recuperar.${
              skipCount > 0 ? ` <strong style="color:var(--warn);">${skipCount} arquivo(s) do sistema ficam de fora.</strong>` : ''
            }
                  </p>
                  <div style="display:flex;justify-content:flex-end;gap:8px;">
                    <button class="btn sm" id="an-modal-cancel">Cancelar</button>
                    <button class="btn sm danger" id="an-modal-confirm">Excluir para sempre</button>
                  </div>
                </div>
              </div>
            `;
          }
        } else if (st.scanModal.kind === 'del') {
          modalHtml = `
            <div class="modal-backdrop" id="an-modal-bd" style="align-items:center;padding-top:0;">
              <div class="palette-modal" style="width:450px;padding:18px 20px;">
                <h3 style="margin:0 0 8px;font-size:16px;font-weight:600;">Enviar para a Lixeira?</h3>
                <div class="code-line" style="margin-bottom:16px;">${esc(st.scanModal.path)}</div>
                <div style="display:flex;justify-content:flex-end;gap:8px;">
                  <button class="btn sm" id="an-modal-cancel">Cancelar</button>
                  <button class="btn sm primary" id="an-modal-confirm">Enviar para a Lixeira</button>
                </div>
              </div>
            </div>
          `;
        } else if (st.scanModal.kind === 'fails') {
          modalHtml = `
            <div class="modal-backdrop" id="an-modal-bd" style="align-items:center;padding-top:0;">
              <div class="palette-modal" style="width:460px;padding:18px 20px;">
                <h3 style="margin:0 0 8px;font-size:16px;font-weight:600;">Alguns arquivos não foram apagados</h3>
                <div class="code-line" style="margin-bottom:16px;font-size:12px;">${esc((st.scanModal.fails || []).join('\n'))}</div>
                <div style="display:flex;justify-content:flex-end;">
                  <button class="btn sm primary" id="an-modal-cancel">Fechar</button>
                </div>
              </div>
            </div>
          `;
        }
      }

      const menuHtml = st.scanMenu
        ? `
        <div class="modal-backdrop" id="an-menu-bd" style="background:transparent;">
          <div class="card" style="position:absolute;top:290px;left:360px;width:210px;padding:6px;box-shadow:0 18px 46px rgba(0,0,0,0.72);border-color:var(--border2);">
            <button class="list-item" id="an-cm-exp" style="width:100%;background:none;color:var(--text);text-align:left;">Abrir no Explorador</button>
            <button class="list-item" id="an-cm-purge" style="width:100%;background:none;color:var(--rec);text-align:left;">Excluir para sempre</button>
          </div>
        </div>
      `
        : '';

      return `
        <div class="page-head">
          <div>
            <h1 class="page-title">Espaço em disco</h1>
            <p class="page-sub">${esc(sub)}</p>
          </div>
          <div class="head-actions">
            <select class="select" id="an-drive" style="width:142px;">
              ${st.scanDrives.map((d, i) => `<option value="${i}" ${i === st.scanDrive ? 'selected' : ''}>Disco ${d}:</option>`).join('')}
            </select>
            <button class="btn primary" id="an-scan" ${st.scanPhase === 'scanning' || st.scanDeleting ? 'disabled' : ''}>
              ${st.scanPhase === 'scanning' ? 'Analisando…' : 'Analisar'}
            </button>
          </div>
        </div>
        ${body}
        ${menuHtml}
        ${modalHtml}
      `;
    },
    bind(el, ctx) {
      el.querySelector('#an-drive')?.addEventListener('change', (e) => {
        st.scanDrive = +e.target.value;
        ctx.rerender();
      });
      el.querySelector('#an-scan')?.addEventListener('click', () => {
        st.scanPhase = 'ready';
        st.scanTab = 0;
        st.scanAt = 'root';
        ctx.toast(`Disco ${st.scanDrives[st.scanDrive]}: analisado via MFT`);
        ctx.rerender();
      });
      el.querySelectorAll('[data-an-tab]').forEach((b) => {
        b.addEventListener('click', () => {
          st.scanTab = +b.dataset.anTab;
          ctx.rerender();
        });
      });
      el.querySelector('#an-up')?.addEventListener('click', () => {
        const cur = st.scanFolders[st.scanAt];
        if (cur?.parent) {
          st.scanAt = cur.parent;
          st.scanSel = null;
          ctx.rerender();
        }
      });
      el.querySelector('#an-refresh')?.addEventListener('click', () => {
        ctx.toast(`Pasta ${st.scanFolders[st.scanAt]?.path || ''} atualizada`);
      });
      el.querySelector('#an-clear-pick')?.addEventListener('click', () => {
        st.scanPick = [];
        ctx.rerender();
      });
      el.querySelectorAll('[data-an-enter]').forEach((b) => {
        b.addEventListener('click', (e) => {
          e.stopPropagation();
          const id = b.dataset.anEnter;
          if (st.scanFolders[id]) {
            st.scanAt = id;
            st.scanSel = null;
            ctx.rerender();
          } else {
            ctx.toast('Pasta sem subníveis nesta amostra');
          }
        });
      });
      el.querySelectorAll('[data-an-tile]').forEach((tile) => {
        tile.addEventListener('click', () => {
          if (tile.dataset.anDir === '1' && st.scanFolders[tile.dataset.anTile]) {
            st.scanAt = tile.dataset.anTile;
            st.scanSel = null;
            ctx.rerender();
          }
        });
      });
      el.querySelectorAll('[data-an-type]').forEach((row) => {
        row.addEventListener('click', () => {
          st.scanActiveType = row.dataset.anType;
          st.scanTab = 2;
          st.scanPick = [];
          ctx.rerender();
        });
      });
      el.querySelectorAll('[data-an-row]').forEach((row) => {
        row.addEventListener('click', (e) => {
          if (e.target.closest('[data-an-enter]') || e.target.closest('[data-an-ctx]')) return;
          const id = row.dataset.anRow;
          const ridx = +row.dataset.anRidx;
          if (st.scanTab === 2) {
            const list = st.scanTypeFiles[st.scanActiveType] || st.scanTypeFiles.pak;
            if (e.shiftKey) {
              const a = Math.min(st.scanAnchor, list.length - 1);
              const lo = Math.min(a, ridx);
              const hi = Math.max(a, ridx);
              st.scanPick = list.slice(lo, hi + 1).map((x) => x.id);
            } else {
              if (st.scanPick.includes(id)) st.scanPick = st.scanPick.filter((x) => x !== id);
              else st.scanPick.push(id);
              st.scanAnchor = ridx;
            }
          } else {
            st.scanSel = id;
          }
          ctx.rerender();
        });
        row.addEventListener('contextmenu', (e) => {
          if (st.scanTab !== 2) return;
          e.preventDefault();
          const id = row.dataset.anRow;
          if (!st.scanPick.includes(id)) st.scanPick = [id];
          st.scanMenu = { id };
          ctx.rerender();
        });
      });
      el.querySelectorAll('[data-an-ctx]').forEach((b) => {
        b.addEventListener('click', (e) => {
          e.stopPropagation();
          const id = b.dataset.anCtx;
          if (!st.scanPick.includes(id)) st.scanPick = [id];
          st.scanMenu = { id };
          ctx.rerender();
        });
      });
      el.querySelector('#an-exp')?.addEventListener('click', () => {
        ctx.toast('Abrindo seleção no Explorador de Arquivos');
      });
      el.querySelector('#an-del')?.addEventListener('click', () => {
        const node = st.scanNodes[st.scanSel] || st.scanLargest.find((x) => x.id === st.scanSel);
        if (!node || node.protected) return;
        st.scanModal = { kind: 'del', id: node.id, path: node.path };
        ctx.rerender();
      });
      el.querySelector('#an-purge')?.addEventListener('click', () => {
        st.scanModal = { kind: 'purge' };
        ctx.rerender();
      });
      el.querySelector('#an-menu-bd')?.addEventListener('click', (e) => {
        if (e.target.id === 'an-menu-bd') {
          st.scanMenu = null;
          ctx.rerender();
        }
      });
      el.querySelector('#an-cm-exp')?.addEventListener('click', () => {
        st.scanMenu = null;
        ctx.toast('Abrindo arquivo no Explorador');
        ctx.rerender();
      });
      el.querySelector('#an-cm-purge')?.addEventListener('click', () => {
        st.scanMenu = null;
        st.scanModal = { kind: 'purge' };
        ctx.rerender();
      });
      el.querySelector('#an-modal-bd')?.addEventListener('click', (e) => {
        if (e.target.id === 'an-modal-bd') {
          st.scanModal = null;
          ctx.rerender();
        }
      });
      el.querySelector('#an-modal-cancel')?.addEventListener('click', () => {
        st.scanModal = null;
        ctx.rerender();
      });
      el.querySelector('#an-modal-confirm')?.addEventListener('click', () => {
        if (st.scanModal.kind === 'purge') {
          const key = st.scanActiveType && st.scanTypeFiles[st.scanActiveType] ? st.scanActiveType : 'pak';
          const list = st.scanTypeFiles[key];
          const okIds = st.scanPick.filter((id) => list.some((f) => f.id === id && !f.protected));
          const freed = list.filter((f) => okIds.includes(f.id)).reduce((a, b) => a + b.size, 0);
          st.scanTypeFiles[key] = list.filter((f) => !okIds.includes(f.id));
          st.scanPick = st.scanPick.filter((id) => !okIds.includes(id));
          st.scanModal = null;
          ctx.toast(`${okIds.length} arquivos apagados, ${fmtMem(freed)} liberados`);
          ctx.rerender();
          return;
        }
        st.scanModal = null;
        ctx.toast('Enviado para a Lixeira');
        ctx.rerender();
      });
    },
  };

  return {
    screens: [screenMonitor, screenPerf, screenStorage, screenAnalyze],
  };
})();

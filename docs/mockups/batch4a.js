// Lote 4A — Mockups 100% fiéis às funções reais de:
// 1) Pesquisar (src/pages/search.rs + src/sys/quick.rs + src/sys/index.rs)
// 2) Diagnóstico (src/pages/diag.rs + src/sys/diag/mod.rs + src/sys/diag/rules.rs)
// 3) Ajustes do Windows (src/pages/tweaks.rs + src/sys/tweaks.rs + src/sys/audit.rs)
// 4) Ferramentas (src/pages/tools.rs + src/sys/tools.rs)

window.PRISMA_BATCH4A = (() => {
  const esc = (s) =>
    String(s ?? '').replace(/[&<>"']/g, (m) => ({
      '&': '&amp;',
      '<': '&lt;',
      '>': '&gt;',
      '"': '&quot;',
      "'": '&#39;',
    }[m]));

  const fold = (s) =>
    String(s || '')
      .normalize('NFD')
      .replace(/[\u0300-\u036f]/g, '')
      .toLowerCase();

  const fmtGroup = (n) => String(Math.max(0, Math.round(Number(n) || 0))).replace(/\B(?=(\d{3})+(?!\d))/g, '.');
  const fmtPt = (n, d = 1) => Number(n || 0).toFixed(d).replace('.', ',');

  function fmtSize(b) {
    const v = Number(b) || 0;
    if (v < 1 << 20) return `${Math.max(1, Math.ceil(v / 1024))} KB`;
    if (v < 1 << 30) return `${fmtPt(v / (1 << 20), 1)} MB`;
    return `${fmtPt(v / (1 << 30), 1)} GB`;
  }

  function switchHtml(id, checked, label, extra = '') {
    return `<label class="switch-wrap" id="${id}" ${extra}>
      <span class="switch ${checked ? 'on' : ''}"></span>
      ${label ? `<span>${esc(label)}</span>` : ''}
    </label>`;
  }

  function chkHtml(id, checked, label, dataAttr = '') {
    return `<label class="check-row" id="${id}" ${dataAttr}>
      <span class="chk ${checked ? 'on' : ''}">${checked ? '✓' : ''}</span>
      ${label ? `<span>${esc(label)}</span>` : ''}
    </label>`;
  }

  // ==================== DADOS REAIS: 1. PESQUISAR ====================
  const ENGINES = [
    { key: 'google', name: 'Google', ai: false, installed: false, prefill: true },
    { key: 'bing', name: 'Bing', ai: false, installed: false, prefill: true },
    { key: 'duckduckgo', name: 'DuckDuckGo', ai: false, installed: false, prefill: true },
    { key: 'brave', name: 'Brave Search', ai: false, installed: false, prefill: true },
    { key: 'claude', name: 'Claude', ai: true, installed: true, prefill: true },
    { key: 'chatgpt', name: 'ChatGPT', ai: true, installed: true, prefill: true },
    { key: 'gemini', name: 'Gemini', ai: true, installed: false, prefill: false },
    { key: 'copilot', name: 'Copilot', ai: true, installed: true, prefill: true },
    { key: 'perplexity', name: 'Perplexity', ai: true, installed: false, prefill: true },
    { key: 'grok', name: 'Grok', ai: true, installed: false, prefill: true },
    { key: 'deepseek', name: 'DeepSeek', ai: true, installed: false, prefill: false },
  ];

  const START_APPS = [
    { name: 'Prisma', path: 'C:\\Program Files\\Prisma\\prisma.exe', ico: 'Pr' },
    { name: 'Visual Studio Code', path: 'C:\\Users\\jael1\\AppData\\Local\\Programs\\Microsoft VS Code\\Code.exe', ico: 'VS' },
    { name: 'OBS Studio', path: 'C:\\Program Files\\obs-studio\\bin\\64bit\\obs64.exe', ico: 'OB' },
    { name: 'NVIDIA App', path: 'C:\\Program Files\\NVIDIA Corporation\\NVIDIA App\\CEF\\NVIDIA App.exe', ico: 'NV' },
    { name: 'Windows Terminal', path: 'C:\\Program Files\\WindowsApps\\Microsoft.WindowsTerminal\\wt.exe', ico: 'WT' },
  ];

  const CMD_SUGS = [
    { label: 'Get-Process', text: 'Get-Process', kind: 'Cmdlet do PowerShell' },
    { label: 'Get-PhysicalDisk', text: 'Get-PhysicalDisk', kind: 'Cmdlet do PowerShell' },
    { label: 'Get-NetAdapter', text: 'Get-NetAdapter', kind: 'Cmdlet do PowerShell' },
    { label: 'winget upgrade --all', text: 'winget upgrade --all', kind: 'Do histórico' },
    { label: '-Name', text: 'Get-Process -Name ', kind: 'Parâmetro de Get-Process' },
    { label: 'powercfg /energy', text: 'powercfg /energy', kind: 'Comando do sistema' },
    { label: 'dism /online /cleanup-image /restorehealth', text: 'dism /online /cleanup-image /restorehealth', kind: 'Comando do sistema' },
  ];

  const INDEX_FILES = [
    { id: 1, name: 'prisma_diag_report.md', folder: 'C:\\Users\\jael1\\AppData\\Local\\Prisma', dir: false, size: 18420, mtime: '12/12/2026 09:42', ts: 1765532520 },
    { id: 2, name: 'Prisma', folder: 'K:\\src', dir: true, size: 0, mtime: '12/12/2026 09:38', ts: 1765532280 },
    { id: 3, name: 'shader_cache_ue5_notes.pdf', folder: 'D:\\Documentos\\Notas', dir: false, size: 2480128, mtime: '11/12/2026 21:14', ts: 1765487640 },
    { id: 4, name: 'shadercache_dx12_elden.bin', folder: 'D:\\Jogos\\ShaderBackup', dir: false, size: 194560000, mtime: '10/12/2026 19:05', ts: 1765393500 },
    { id: 5, name: 'shaders_slang_crt_royale.slangp', folder: 'D:\\Emuladores\\RetroArch\\shaders', dir: false, size: 12490, mtime: '09/12/2026 16:30', ts: 1765297800 },
    { id: 6, name: 'manual_prisma_pt.pdf', folder: 'C:\\Users\\jael1\\Documents\\Manuais', dir: false, size: 4290560, mtime: '08/12/2026 14:22', ts: 1765203720 },
    { id: 7, name: 'gameplay_vrr_test_4k.mp4', folder: 'D:\\Capturas\\Prisma', dir: false, size: 1824522240, mtime: '07/12/2026 22:18', ts: 1765145880 },
    { id: 8, name: 'prisma_v3_temp_old.log', folder: 'C:\\Users\\jael1\\AppData\\Local\\Temp', dir: false, size: 942080, mtime: '06/12/2026 11:04', ts: 1765019040 },
    { id: 9, name: 'framepacing_monitor_capture.mp4', folder: 'D:\\Capturas\\Testes', dir: false, size: 742391808, mtime: '05/12/2026 20:51', ts: 1764967860 },
    { id: 10, name: 'notas_benchmark_shaders.txt', folder: 'K:\\src\\Prisma\\docs', dir: false, size: 41200, mtime: '04/12/2026 15:10', ts: 1764861000 },
  ];

  const HOTKEYS = ['Ctrl+Alt+Space', 'Ctrl+Space', 'Alt+Space', 'Ctrl+Shift+F'];

  const searchSt = {
    on: true,
    elevated: true,
    indexing: false,
    indexPct: 64,
    optsOpen: false,
    q: 'prisma',
    sort: 'best', // 'best' | 'name' | 'folder' | 'size' | 'date'
    desc: false,
    selIdx: 0,
    drives: ['C', 'D', 'E', 'F'],
    chosenDrives: ['C', 'D'],
    suspectDrives: ['F'],
    hotkeyIdx: 0,
    recordingHotkey: false,
    apps: true,
    web: true,
    cmds: true,
    term: true,
    engines: ['google', 'claude', 'chatgpt', 'copilot'],
    ctxMenu: null, // null | { target: 'main'|'popup', label, path }
    confirmOff: false,
    popupOpen: false,
    popQ: 'shader',
    popSel: 0,
  };

  function filterSearchRows(q, isPopup) {
    const raw = (q || '').trim();
    const cmdMode = searchSt.cmds && raw.startsWith('>');
    const pre = [];
    const post = [];
    let files = [];

    if (cmdMode) {
      const line = raw.slice(1).trim();
      if (line) {
        pre.push({ kind: 'run', ps: true, title: 'Rodar no PowerShell', sub: line, ico: 'PS', side: '' });
        pre.push({ kind: 'run', ps: false, title: 'Rodar no CMD', sub: line, ico: '>_', side: '' });
        const fq = fold(line);
        const sugs = CMD_SUGS.filter((s) => fold(s.label).includes(fq) || fold(s.text).includes(fq));
        (sugs.length ? sugs : CMD_SUGS.slice(0, 3)).forEach((s, idx) => {
          pre.push({ kind: 'sug', title: s.label, sub: s.kind, text: s.text, ico: '>_', side: idx === 0 ? 'Tab' : '' });
        });
      }
      return { cmdMode: true, pre, files: [], post, rows: pre };
    }

    if (!raw) {
      return { cmdMode: false, pre: [], files: [], post: [], rows: [] };
    }

    const tokens = raw.split(/\s+/).filter(Boolean);
    const plain = !/[\\*":]/.test(raw) && !raw.startsWith('!');
    const cleanQ = fold(raw.replace(/\?+$/, ''));

    files = INDEX_FILES.filter((f) => {
      return tokens.every((tok) => {
        const lt = fold(tok);
        if (lt.startsWith('!')) {
          const excl = lt.slice(1);
          return excl ? !fold(f.name).includes(excl) && !fold(f.folder).includes(excl) : true;
        }
        if (lt.startsWith('ext:')) {
          const ext = lt.slice(4);
          return !f.dir && fold(f.name).endsWith(`.${ext}`);
        }
        if (lt === 'pasta:') return f.dir;
        if (lt.startsWith('pasta:')) {
          const sub = lt.slice(6);
          return f.dir && (!sub || fold(f.name).includes(sub));
        }
        if (lt.includes('*')) {
          const rx = new RegExp('^' + lt.replace(/[.+^${}()|[\]\\]/g, '\\$&').replace(/\*/g, '.*') + '$');
          return rx.test(fold(f.name));
        }
        if (lt.includes('\\')) {
          return fold(`${f.folder}\\${f.name}`).includes(lt);
        }
        return fold(f.name).includes(lt) || fold(f.folder).includes(lt);
      });
    });

    if (searchSt.sort === 'name') {
      files = [...files].sort((a, b) => (searchSt.desc ? -1 : 1) * a.name.localeCompare(b.name));
    } else if (searchSt.sort === 'folder') {
      files = [...files].sort((a, b) => (searchSt.desc ? -1 : 1) * a.folder.localeCompare(b.folder));
    } else if (searchSt.sort === 'size') {
      files = [...files].sort((a, b) => (searchSt.desc ? -1 : 1) * (a.size - b.size));
    } else if (searchSt.sort === 'date') {
      files = [...files].sort((a, b) => (searchSt.desc ? -1 : 1) * (a.ts - b.ts));
    }

    const apps =
      searchSt.apps && plain && cleanQ.length >= 2
        ? START_APPS.filter((a) => fold(a.name).includes(cleanQ))
            .slice(0, 3)
            .map((a) => ({ kind: 'app', title: a.name, sub: 'Programa instalado', side: 'Programa', path: a.path, ico: a.ico }))
        : [];

    const web =
      searchSt.web && raw.length >= 3
        ? ENGINES.filter((e) => searchSt.engines.includes(e.key)).map((e) => ({
            kind: 'web',
            ai: e.ai,
            title: e.ai ? `Perguntar ao ${e.name}` : `Pesquisar no ${e.name}`,
            sub: `“${raw}”`,
            side: e.installed || !e.prefill ? 'Copia a pergunta' : '',
            ico: e.ai ? '✦' : '🌐',
          }))
        : [];

    const isQuestion = raw.endsWith('?') || /^(como|por que|porque|qual|what|how|why)\b/i.test(raw);
    if (isQuestion) {
      pre.push(...web, ...apps);
    } else {
      pre.push(...apps);
      post.push(...web);
    }

    const mappedFiles = files.map((f) => ({
      kind: 'file',
      id: f.id,
      title: f.name,
      folder: f.folder,
      dir: f.dir,
      size: f.size,
      mtime: f.mtime,
      path: `${f.folder}\\${f.name}`,
    }));

    const postAt = Math.min(mappedFiles.length, 5);
    const rows = [
      ...pre,
      ...mappedFiles.slice(0, postAt),
      ...post,
      ...mappedFiles.slice(postAt),
    ];

    return { cmdMode: false, pre, files: mappedFiles, post, rows: isPopup ? rows.slice(0, 8) : rows };
  }

  const screenSearch = {
    id: 'search',
    navPage: 'Search',
    label: '1. Pesquisar',
    rustFile: 'src/pages/search.rs + src/sys/quick.rs + src/sys/index.rs',
    states: [
      {
        id: 'active',
        label: 'Pesquisa ativa + resultados',
        apply: () => {
          searchSt.on = true;
          searchSt.elevated = true;
          searchSt.indexing = false;
          searchSt.optsOpen = false;
          searchSt.q = 'prisma';
          searchSt.sort = 'best';
          searchSt.desc = false;
          searchSt.selIdx = 0;
          searchSt.ctxMenu = null;
          searchSt.confirmOff = false;
          searchSt.popupOpen = false;
        },
      },
      {
        id: 'off',
        label: 'Desligada (intro)',
        apply: () => {
          searchSt.on = false;
          searchSt.popupOpen = false;
          searchSt.ctxMenu = null;
          searchSt.confirmOff = false;
        },
      },
      {
        id: 'indexing',
        label: 'Indexando disco D:',
        apply: () => {
          searchSt.on = true;
          searchSt.elevated = false;
          searchSt.indexing = true;
          searchSt.indexPct = 64;
          searchSt.optsOpen = false;
          searchSt.q = '';
          searchSt.popupOpen = false;
          searchSt.ctxMenu = null;
        },
      },
      {
        id: 'opts',
        label: 'Opções + comando >',
        apply: () => {
          searchSt.on = true;
          searchSt.elevated = true;
          searchSt.indexing = false;
          searchSt.optsOpen = true;
          searchSt.q = '> get-proc';
          searchSt.cmds = true;
          searchSt.term = true;
          searchSt.selIdx = 0;
          searchSt.popupOpen = false;
          searchSt.ctxMenu = null;
        },
      },
      {
        id: 'popup',
        label: 'Janelinha flutuante (draw_popup)',
        apply: () => {
          searchSt.on = true;
          searchSt.elevated = true;
          searchSt.indexing = false;
          searchSt.optsOpen = false;
          searchSt.q = 'prisma';
          searchSt.popupOpen = true;
          searchSt.popQ = 'shader';
          searchSt.popSel = 0;
          searchSt.ctxMenu = null;
        },
      },
    ],
    audit: [
      'Estado desligado (<code>!cfg.search_on</code>): explica uso de memória (~70 MB / milhão), diferença com/sem Admin, exclusão de discos suspeitos, atalho e CTA único <code>Ligar</code>',
      'Estado indexando (<code>index::State::Reading</code>): progresso ao vivo por disco (<code>Lendo o disco D:: 64%</code>)',
      'Barra de busca instantânea + dicas de sintaxe real (<code>ext:pdf</code>, <code>pasta:</code>, <code>*.mp4</code>, <code>!palavra</code>, <code>docs\\nota</code>, <code>&gt;</code>)',
      'Ordenação por colunas (<code>Nome</code>, <code>Pasta</code>, <code>Tamanho</code>, <code>Modificado</code>) no ciclo 3 cliques (↑ / ↓ / relevância)',
      'Linhas extras reais (<code>Extra::App</code>, <code>Extra::Web</code> com 11 buscadores/IAs, <code>Extra::Run</code> PowerShell/CMD, <code>Extra::Sug</code> com <code>Tab</code>)',
      'Menu de contexto (<code>Abrir</code>, <code>Mostrar na pasta</code>, <code>Copiar caminho</code>) e confirmação para <code>Desligar</code>',
      'Painel <code>Opções</code> completo: seleção de discos (alerta em disco suspeito), gravador de atalho global, <code>Ler os discos de novo</code>, switches pílula para programas/web/comandos/terminal e chips de buscadores/IAs',
      'Janelinha flutuante <code>draw_popup</code> (<code>720px</code>, até 8 linhas, barra lateral ativa, dicas contextuais no rodapé e contador <code>1 / N</code>)',
    ],
    render() {
      if (!searchSt.on) {
        const adminText = searchSt.elevated
          ? 'Com o Prisma como administrador, o índice fica pronto em segundos e se atualiza na hora em que um arquivo muda.'
          : 'Sem administrador, o Prisma percorre as pastas, o que demora mais, e atualiza o índice a cada 15 minutos.';
        return `
          <div class="page-head">
            <div>
              <h1 class="page-title">Pesquisar arquivos</h1>
              <p class="page-sub">Acha arquivos e pastas pelo nome em todos os discos, enquanto você digita.</p>
            </div>
            <div class="head-actions">
              <button class="btn sm" id="find-toggle-elev">${searchSt.elevated ? 'Simular sem Admin' : 'Simular como Admin'}</button>
            </div>
          </div>
          <div class="card active-cyan" style="padding:22px 24px;max-width:860px;">
            <h2 class="card-title" style="font-size:16.5px;margin-bottom:12px;">Ligar a pesquisa</h2>
            <div style="display:flex;flex-direction:column;gap:10px;font-size:13.5px;color:var(--text2);line-height:1.5;">
              <p style="margin:0;">O Prisma guarda os nomes de todos os arquivos dos seus discos num índice, e a pesquisa responde enquanto você digita. O índice usa memória: cerca de 70 MB a cada milhão de arquivos.</p>
              <p style="margin:0;">${esc(adminText)}</p>
              <p style="margin:0;">Discos com problema de saúde ficam de fora, para não forçar o disco. Dá para incluir em Opções.</p>
              <p style="margin:0;color:var(--text);">Atalho: <strong>${esc(HOTKEYS[searchSt.hotkeyIdx])}</strong> abre a pesquisa por cima de qualquer programa.</p>
            </div>
            <div style="margin-top:18px;display:flex;gap:10px;align-items:center;">
              <button class="btn primary" id="find-on">Ligar</button>
            </div>
          </div>
        `;
      }

      const data = filterSearchRows(searchSt.q, false);
      const statusText = searchSt.indexing
        ? `Lendo o disco D:: ${searchSt.indexPct}%`
        : `${fmtGroup(1482310)} itens em ${searchSt.chosenDrives.map((d) => `${d}:`).join(' ') || 'nenhum disco'} · 104 MB de memória · ${searchSt.elevated ? 'atualiza na hora' : 'atualiza a cada 15 minutos'}`;

      const showCount = !data.cmdMode && searchSt.q.trim() && !searchSt.indexing;
      const countText = showCount ? `${fmtGroup(data.files.length)} encontrados · 2 ms` : '';

      const sortArrow = (k) => (searchSt.sort === k ? (searchSt.desc ? ' ↓' : ' ↑') : '');

      const optsCard = searchSt.optsOpen
        ? `
          <div class="card" style="padding:14px 16px;flex:none;">
            <div class="grid-2" style="gap:16px;">
              <div>
                <div style="font-size:12px;color:var(--muted);margin-bottom:6px;">Discos</div>
                <div style="display:flex;gap:8px;flex-wrap:wrap;margin-bottom:14px;">
                  ${searchSt.drives
                    .map((d) => {
                      const on = searchSt.chosenDrives.includes(d);
                      const bad = searchSt.suspectDrives.includes(d);
                      return `<button class="btn sm ${on ? 'ok' : bad ? 'warn' : ''}" data-drv="${d}" title="${bad ? 'Disco com problema de saúde: ler ele inteiro força o disco' : `Incluir ${d}:`}" style="flex:none;border-radius:999px;min-width:54px;">${d}:${bad ? ' ⚠' : ''}</button>`;
                    })
                    .join('')}
                </div>
                <div style="font-size:12px;color:var(--muted);margin-bottom:6px;">Atalho da janelinha</div>
                <div style="display:flex;gap:8px;flex-wrap:wrap;align-items:center;">
                  <div class="hotkey-box ${searchSt.recordingHotkey ? 'rec' : ''}" id="find-hk" title="Clique para alternar o atalho global">
                    <span>${searchSt.recordingHotkey ? 'Pressione ou clique…' : esc(HOTKEYS[searchSt.hotkeyIdx])}</span>
                  </div>
                  <button class="btn sm" id="find-again" style="flex:none;">Ler os discos de novo</button>
                  <button class="btn sm danger" id="find-off" style="flex:none;">Desligar</button>
                </div>
              </div>
              <div>
                <div style="font-size:12px;color:var(--muted);margin-bottom:8px;">Na pesquisa também</div>
                <div style="display:flex;flex-direction:column;gap:9px;">
                  ${switchHtml('sw-find-apps', searchSt.apps, 'Programas instalados primeiro')}
                  ${switchHtml('sw-find-web', searchSt.web, 'Pesquisar na internet e perguntar a IAs')}
                  ${switchHtml('sw-find-cmds', searchSt.cmds, 'Comandos com > (PowerShell e CMD)')}
                  ${
                    searchSt.cmds
                      ? `<div style="padding-left:14px;display:flex;flex-direction:column;gap:4px;">
                          ${switchHtml('sw-find-term', searchSt.term, 'Completar como o terminal')}
                          <span style="font-size:11.5px;color:var(--muted);">Lista de comandos: ${fmtGroup(1842)}</span>
                        </div>`
                      : ''
                  }
                </div>
              </div>
            </div>
            ${
              searchSt.web
                ? `
              <div style="border-top:1px solid var(--line);margin-top:14px;padding-top:12px;">
                <div style="font-size:12px;color:var(--muted);margin-bottom:8px;">Buscadores e IAs</div>
                <div style="display:flex;gap:7px;flex-wrap:wrap;margin-bottom:8px;">
                  ${ENGINES.map((e) => {
                    const active = searchSt.engines.includes(e.key);
                    const cls = active ? (e.ai ? 'badge violet' : 'badge cyan') : 'badge';
                    return `<button type="button" class="${cls}" data-eng="${e.key}" style="cursor:pointer;height:28px;padding:0 11px;font-size:12.5px;" title="${e.installed ? 'Aplicativo instalado: abre nele' : 'Abre no navegador'}">${esc(e.name)}</button>`;
                  }).join('')}
                </div>
                <div style="font-size:12px;color:var(--muted);">Com o aplicativo instalado, a IA abre nele. Quando não dá para levar a pergunta pronta, ela vai copiada: cole com Ctrl+V.</div>
              </div>
            `
                : ''
            }
          </div>
        `
        : '';

      const quickFilters = [
        { lbl: 'Tudo', q: 'prisma' },
        { lbl: 'ext:pdf', q: 'ext:pdf' },
        { lbl: 'pasta:', q: 'pasta:' },
        { lbl: '*.mp4', q: '*.mp4' },
        { lbl: '!temp', q: 'prisma !temp' },
        { lbl: 'Pergunta ?', q: 'como corrigir stutter?' },
        { lbl: '> PowerShell', q: '> get-proc' },
      ];

      const rowsHtml =
        data.rows.length === 0
          ? `<div style="padding:18px 14px;color:var(--muted);font-size:13.5px;line-height:1.5;">
              ${
                data.cmdMode
                  ? 'Digite um comando do PowerShell ou do CMD.'
                  : !searchSt.q.trim()
                  ? searchSt.indexing
                    ? 'O índice ainda está sendo preparado.'
                    : searchSt.cmds
                    ? 'Digite parte do nome. Dicas: ext:pdf só PDFs · pasta: só pastas · *.mp4 com curinga · !palavra tira · docs\\nota procura no caminho · > roda um comando'
                    : 'Digite parte do nome. Dicas: ext:pdf só PDFs · pasta: só pastas · *.mp4 com curinga · !palavra tira · docs\\nota procura no caminho'
                  : 'Nada encontrado.'
              }
            </div>`
          : `
            <table class="tbl" style="min-width:660px;">
              <thead>
                <tr>
                  <th style="width:36%;cursor:pointer;" data-sort="name">Nome${sortArrow('name')}</th>
                  <th style="width:36%;cursor:pointer;" data-sort="folder">Pasta${sortArrow('folder')}</th>
                  <th style="width:12%;text-align:right;cursor:pointer;" data-sort="size">Tamanho${sortArrow('size')}</th>
                  <th style="width:16%;text-align:right;cursor:pointer;" data-sort="date">Modificado${sortArrow('date')}</th>
                </tr>
              </thead>
              <tbody>
                ${data.rows
                  .map((r, i) => {
                    const sel = i === searchSt.selIdx;
                    if (r.kind !== 'file') {
                      const badgeCls = r.kind === 'web' && r.ai ? 'violet' : 'cyan';
                      return `
                        <tr class="${sel ? 'selected' : ''}" data-srow="${i}">
                          <td>
                            <div style="display:flex;align-items:center;gap:9px;">
                              <span class="app-ico sm">${esc(r.ico)}</span>
                              <span style="font-weight:600;">${esc(r.title)}</span>
                            </div>
                          </td>
                          <td style="color:var(--text2);">${esc(r.sub)}</td>
                          <td style="text-align:right;"></td>
                          <td style="text-align:right;">
                            ${r.side ? `<span class="badge ${badgeCls}">${esc(r.side)}</span>` : ''}
                          </td>
                        </tr>
                      `;
                    }
                    return `
                      <tr class="${sel ? 'selected' : ''}" data-srow="${i}" data-fpath="${esc(r.path)}" data-flbl="${esc(r.title)}">
                        <td>
                          <div style="display:flex;align-items:center;gap:9px;min-width:0;">
                            <span class="app-ico sm" style="color:${r.dir ? 'var(--warn)' : 'var(--accent)'};">${r.dir ? '📁' : '📄'}</span>
                            <span style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">${esc(r.title)}</span>
                          </div>
                        </td>
                        <td style="color:var(--text2);max-width:260px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">${esc(r.folder)}</td>
                        <td style="text-align:right;color:var(--muted);white-space:nowrap;">${r.dir ? 'Pasta' : fmtSize(r.size)}</td>
                        <td style="text-align:right;color:var(--muted);white-space:nowrap;">
                          <span>${esc(r.mtime)}</span>
                          <button class="btn sm" data-smenu="${i}" style="margin-left:6px;height:24px;padding:0 7px;flex:none;" title="Menu de ações">⋮</button>
                        </td>
                      </tr>
                    `;
                  })
                  .join('')}
              </tbody>
            </table>
          `;

      const popupRows = searchSt.popupOpen ? filterSearchRows(searchSt.popQ, true) : null;
      const popSelRow = popupRows && popupRows.rows[searchSt.popSel];
      const popHint = !popupRows
        ? ''
        : popupRows.rows.length === 0
        ? searchSt.cmds
          ? '> roda um comando · ext:pdf só PDFs · pasta: só pastas · *.mp4 curinga'
          : 'ext:pdf só PDFs · pasta: só pastas · *.mp4 curinga · !palavra tira'
        : popSelRow?.kind === 'app'
        ? 'Enter abre · Ctrl+Shift+Enter como administrador · Ctrl+Enter mostra na pasta'
        : popSelRow?.kind === 'web'
        ? 'Enter abre · Ctrl+C copia o texto'
        : popSelRow?.kind === 'run'
        ? 'Enter roda · Ctrl+Shift+Enter como administrador · Tab completa'
        : popSelRow?.kind === 'sug'
        ? 'Enter ou Tab completa · Esc fecha'
        : 'Enter abre · Ctrl+Enter mostra na pasta · Ctrl+C copia o caminho';

      const popCount = !popupRows
        ? ''
        : popupRows.cmdMode
        ? ''
        : popSelRow?.kind === 'file'
        ? `${Math.max(1, popupRows.files.findIndex((f) => f.id === popSelRow.id) + 1)} / ${fmtGroup(popupRows.files.length)}`
        : popupRows.files.length > 0
        ? `${fmtGroup(popupRows.files.length)} arquivos`
        : '';

      const popupModal = searchSt.popupOpen
        ? `
          <div class="modal-backdrop" id="find-pop-bd" style="padding-top:44px;">
            <div class="palette-modal" style="width:720px;max-width:calc(100% - 32px);">
              <div class="pal-head" style="display:flex;gap:8px;align-items:center;">
                <div class="search-box" style="height:40px;flex:1;">
                  <span style="color:var(--accent);">⌕</span>
                  <input id="pop-q-input" type="text" value="${esc(searchSt.popQ)}" placeholder="Pesquisar arquivos e pastas">
                </div>
                <button class="btn sm" id="pop-close" style="flex:none;">Esc</button>
              </div>
              <div class="pal-list" style="max-height:408px;">
                ${
                  popupRows.rows.length === 0
                    ? `<div style="padding:14px 12px;color:var(--muted);font-size:13.5px;">Nada encontrado.</div>`
                    : popupRows.rows
                        .map((r, i) => {
                          const active = i === searchSt.popSel;
                          if (r.kind !== 'file') {
                            const badgeCls = r.kind === 'web' && r.ai ? 'violet' : 'cyan';
                            return `
                              <div class="pal-row ${active ? 'active' : ''}" data-poprow="${i}" style="min-height:50px;">
                                <span class="app-ico sm">${esc(r.ico)}</span>
                                <div style="flex:1;min-width:0;">
                                  <div style="font-size:14.5px;font-weight:600;color:${active ? '#fff' : 'var(--text)'};">${esc(r.title)}</div>
                                  <div style="font-size:12px;color:var(--muted);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(r.sub)}</div>
                                </div>
                                ${r.side ? `<span class="badge ${badgeCls}">${esc(r.side)}</span>` : ''}
                              </div>
                            `;
                          }
                          return `
                            <div class="pal-row ${active ? 'active' : ''}" data-poprow="${i}" style="min-height:50px;">
                              <span class="app-ico sm" style="color:${r.dir ? 'var(--warn)' : 'var(--accent)'};">${r.dir ? '📁' : '📄'}</span>
                              <div style="flex:1;min-width:0;">
                                <div style="font-size:14.5px;font-weight:600;color:${active ? '#fff' : 'var(--text)'};white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(r.title)}</div>
                                <div style="font-size:12px;color:var(--muted);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(r.folder)}</div>
                              </div>
                              <div style="text-align:right;min-width:118px;flex:none;">
                                <div style="font-size:12px;color:var(--text2);">${r.dir ? 'Pasta' : fmtSize(r.size)}</div>
                                <div style="font-size:11.5px;color:var(--muted);">${esc(r.mtime)}</div>
                              </div>
                            </div>
                          `;
                        })
                        .join('')
                }
              </div>
              <div class="pal-foot">
                <span>${esc(popHint)}</span>
                <span style="color:var(--accent);font-weight:600;">${esc(popCount)}</span>
              </div>
            </div>
          </div>
        `
        : '';

      const confirmOffModal = searchSt.confirmOff
        ? `
          <div class="modal-backdrop" id="find-off-bd" style="align-items:center;padding-top:0;">
            <div class="palette-modal" style="width:450px;padding:18px 20px;">
              <h3 style="margin:0 0 8px;font-size:16px;font-weight:600;">Desligar a pesquisa?</h3>
              <p style="margin:0 0 16px;font-size:13px;color:var(--text2);line-height:1.45;">
                O índice sai da memória e do disco. Ao ligar de novo, os discos são lidos outra vez.
              </p>
              <div style="display:flex;justify-content:flex-end;gap:8px;">
                <button class="btn sm" id="find-off-cancel">Cancelar</button>
                <button class="btn sm danger" id="find-off-confirm">Desligar</button>
              </div>
            </div>
          </div>
        `
        : '';

      const ctxMenuModal = searchSt.ctxMenu
        ? `
          <div class="modal-backdrop" id="find-ctx-bd" style="background:transparent;">
            <div class="card" style="position:absolute;top:240px;right:48px;width:210px;padding:6px;box-shadow:0 18px 46px rgba(0,0,0,0.72);border-color:var(--border2);">
              <button class="list-item" id="find-cm-open" style="width:100%;background:none;color:var(--text);text-align:left;">Abrir</button>
              <button class="list-item" id="find-cm-reveal" style="width:100%;background:none;color:var(--text);text-align:left;">Mostrar na pasta</button>
              <button class="list-item" id="find-cm-copy" style="width:100%;background:none;color:var(--text);text-align:left;">Copiar caminho</button>
            </div>
          </div>
        `
        : '';

      return `
        <div class="page-head">
          <div>
            <h1 class="page-title">Pesquisar arquivos</h1>
            <p class="page-sub">Acha arquivos e pastas pelo nome em todos os discos, enquanto você digita.</p>
          </div>
          <div class="head-actions" style="flex-wrap:wrap;">
            <button class="btn sm" id="find-open-pop" style="flex:none;">Janelinha (${esc(HOTKEYS[searchSt.hotkeyIdx])})</button>
            <button class="btn sm ${searchSt.optsOpen ? 'primary' : ''}" id="find-opts-btn" style="flex:none;">Opções</button>
          </div>
        </div>

        <div class="search-box" style="height:40px;flex:none;">
          <span style="color:var(--accent);">⌕</span>
          <input id="find-q-input" type="text" value="${esc(searchSt.q)}" placeholder="Nome do arquivo ou da pasta">
          ${searchSt.q ? `<button class="btn sm" id="find-clear" style="height:24px;padding:0 8px;flex:none;">Limpar</button>` : ''}
        </div>

        <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;flex:none;">
          <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
            <span style="font-size:12.5px;color:${searchSt.indexing ? 'var(--accent)' : 'var(--muted)'};">${esc(statusText)}</span>
            ${searchSt.indexing ? `<div class="bar-track" style="width:140px;"><div class="bar-fill" style="width:${searchSt.indexPct}%;"></div></div>` : ''}
          </div>
          <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap;">
            ${quickFilters
              .map((f) => `<button class="state-chip ${searchSt.q === f.q ? 'active' : ''}" data-qpreset="${esc(f.q)}" style="padding:4px 9px;font-size:11.5px;">${esc(f.lbl)}</button>`)
              .join('')}
            ${countText ? `<span class="badge cyan">${esc(countText)}</span>` : ''}
          </div>
        </div>

        ${optsCard}

        <div class="card pane-scroll" style="flex:1;min-height:220px;padding:8px 10px;">
          <div class="pane-body" style="overflow-x:auto;">
            ${rowsHtml}
          </div>
        </div>

        ${popupModal}
        ${confirmOffModal}
        ${ctxMenuModal}
      `;
    },
    bind(el, ctx) {
      el.querySelector('#find-on')?.addEventListener('click', () => {
        searchSt.on = true;
        searchSt.indexing = false;
        ctx.toast('Pesquisa ligada e indexando discos');
        ctx.rerender();
      });
      el.querySelector('#find-toggle-elev')?.addEventListener('click', () => {
        searchSt.elevated = !searchSt.elevated;
        ctx.rerender();
      });
      el.querySelector('#find-opts-btn')?.addEventListener('click', () => {
        searchSt.optsOpen = !searchSt.optsOpen;
        ctx.rerender();
      });
      el.querySelector('#find-open-pop')?.addEventListener('click', () => {
        searchSt.popupOpen = true;
        ctx.rerender();
      });
      el.querySelector('#find-q-input')?.addEventListener('input', (e) => {
        searchSt.q = e.target.value;
        searchSt.selIdx = 0;
        ctx.rerenderKeepFocus('#find-q-input');
      });
      el.querySelector('#find-clear')?.addEventListener('click', () => {
        searchSt.q = '';
        searchSt.selIdx = 0;
        ctx.rerender();
      });
      el.querySelectorAll('[data-qpreset]').forEach((b) =>
        b.addEventListener('click', () => {
          searchSt.q = b.dataset.qpreset;
          searchSt.selIdx = 0;
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-drv]').forEach((b) =>
        b.addEventListener('click', () => {
          const d = b.dataset.drv;
          if (searchSt.chosenDrives.includes(d)) {
            searchSt.chosenDrives = searchSt.chosenDrives.filter((x) => x !== d);
          } else {
            searchSt.chosenDrives = [...searchSt.chosenDrives, d].sort();
          }
          ctx.rerender();
        })
      );
      el.querySelector('#find-hk')?.addEventListener('click', () => {
        searchSt.hotkeyIdx = (searchSt.hotkeyIdx + 1) % HOTKEYS.length;
        ctx.toast(`Atalho alterado para ${HOTKEYS[searchSt.hotkeyIdx]}`);
        ctx.rerender();
      });
      el.querySelector('#find-again')?.addEventListener('click', () => {
        searchSt.indexing = true;
        searchSt.indexPct = 42;
        ctx.toast('Relendo discos em segundo plano…');
        ctx.rerender();
      });
      el.querySelector('#find-off')?.addEventListener('click', () => {
        searchSt.confirmOff = true;
        ctx.rerender();
      });
      el.querySelector('#find-off-cancel')?.addEventListener('click', () => {
        searchSt.confirmOff = false;
        ctx.rerender();
      });
      el.querySelector('#find-off-bd')?.addEventListener('click', (e) => {
        if (e.target.id === 'find-off-bd') {
          searchSt.confirmOff = false;
          ctx.rerender();
        }
      });
      el.querySelector('#find-off-confirm')?.addEventListener('click', () => {
        searchSt.confirmOff = false;
        searchSt.on = false;
        ctx.toast('Pesquisa desligada e índice removido da memória');
        ctx.rerender();
      });

      const bindSw = (id, key) =>
        el.querySelector(`#${id}`)?.addEventListener('click', () => {
          searchSt[key] = !searchSt[key];
          ctx.rerender();
        });
      bindSw('sw-find-apps', 'apps');
      bindSw('sw-find-web', 'web');
      bindSw('sw-find-cmds', 'cmds');
      bindSw('sw-find-term', 'term');

      el.querySelectorAll('[data-eng]').forEach((b) =>
        b.addEventListener('click', () => {
          const k = b.dataset.eng;
          if (searchSt.engines.includes(k)) {
            searchSt.engines = searchSt.engines.filter((x) => x !== k);
          } else {
            searchSt.engines = [...searchSt.engines, k];
          }
          ctx.rerender();
        })
      );

      el.querySelectorAll('[data-sort]').forEach((th) =>
        th.addEventListener('click', () => {
          const col = th.dataset.sort;
          const firstDesc = col === 'size' || col === 'date';
          if (searchSt.sort !== col) {
            searchSt.sort = col;
            searchSt.desc = firstDesc;
          } else if (searchSt.desc === firstDesc) {
            searchSt.desc = !firstDesc;
          } else {
            searchSt.sort = 'best';
            searchSt.desc = false;
          }
          ctx.rerender();
        })
      );

      el.querySelectorAll('[data-srow]').forEach((tr) => {
        tr.addEventListener('click', (e) => {
          if (e.target.closest('[data-smenu]')) return;
          searchSt.selIdx = +tr.dataset.srow;
          ctx.rerender();
        });
        tr.addEventListener('dblclick', () => {
          const p = tr.dataset.fpath;
          if (p) ctx.toast(`Abrindo ${p}`);
        });
      });

      el.querySelectorAll('[data-smenu]').forEach((btn) =>
        btn.addEventListener('click', (e) => {
          e.stopPropagation();
          const idx = +btn.dataset.smenu;
          const tr = btn.closest('tr');
          searchSt.selIdx = idx;
          searchSt.ctxMenu = { path: tr?.dataset.fpath || '', label: tr?.dataset.flbl || '' };
          ctx.rerender();
        })
      );

      el.querySelector('#find-ctx-bd')?.addEventListener('click', (e) => {
        if (e.target.id === 'find-ctx-bd') {
          searchSt.ctxMenu = null;
          ctx.rerender();
        }
      });
      el.querySelector('#find-cm-open')?.addEventListener('click', () => {
        ctx.toast(`Abrindo ${searchSt.ctxMenu?.label}`);
        searchSt.ctxMenu = null;
        ctx.rerender();
      });
      el.querySelector('#find-cm-reveal')?.addEventListener('click', () => {
        ctx.toast(`Mostrando na pasta: ${searchSt.ctxMenu?.path}`);
        searchSt.ctxMenu = null;
        ctx.rerender();
      });
      el.querySelector('#find-cm-copy')?.addEventListener('click', () => {
        ctx.toast('Caminho copiado');
        searchSt.ctxMenu = null;
        ctx.rerender();
      });

      el.querySelector('#pop-close')?.addEventListener('click', () => {
        searchSt.popupOpen = false;
        ctx.rerender();
      });
      el.querySelector('#find-pop-bd')?.addEventListener('click', (e) => {
        if (e.target.id === 'find-pop-bd') {
          searchSt.popupOpen = false;
          ctx.rerender();
        }
      });
      el.querySelector('#pop-q-input')?.addEventListener('input', (e) => {
        searchSt.popQ = e.target.value;
        searchSt.popSel = 0;
        ctx.rerenderKeepFocus('#pop-q-input');
      });
      el.querySelectorAll('[data-poprow]').forEach((row) =>
        row.addEventListener('click', () => {
          searchSt.popSel = +row.dataset.poprow;
          ctx.toast('Item selecionado na janelinha');
          ctx.rerender();
        })
      );
    },
  };

  // ==================== DADOS REAIS: 2. DIAGNÓSTICO ====================
  const DIAG_DOMAINS = [
    { id: 'all', label: 'Todos' },
    { id: 'Hardware', label: 'Hardware e PCIe' },
    { id: 'Discos', label: 'Discos' },
    { id: 'Boot', label: 'Boot' },
    { id: 'Memoria', label: 'Memória e Pool' },
    { id: 'Video', label: 'Vídeo e GPU' },
    { id: 'Drivers', label: 'Drivers e Rede' },
    { id: 'Energia', label: 'Energia e Win11' },
  ];

  const DIAG_SEED = [
    {
      id: 'corr-c3-pcie-instability',
      code: 'C3',
      domain: 'Hardware',
      severity: 'Crítico',
      confidence: 'Comprovado',
      title: 'Instabilidade de barramento PCIe da GPU (largura degradada)',
      summary: 'A placa de vídeo está negociando menos pistas PCIe do que suporta, combinada com erros de vídeo e BIOS antiga — causa clássica de quedas bruscas de FPS, microstutter e travamentos nvlddmkm 153.',
      evidence: [
        'GPU RTX 4070 SUPER rodando em PCIe 4.0 x1 (máximo da placa: 4.0 x16 — largura nunca reduz por economia de energia).',
        'Erros nvlddmkm ID 153: 7 em 30 dias (2 nos últimos 3 dias).',
        'BIOS 2803 (04/27/2022, 56 meses) na placa TUF GAMING B550M-PLUS (WI-FI).',
      ],
      fixes: [
        {
          id: 'pcie-aspm-off',
          title: 'Desligar economia PCIe (ASPM) no plano AC',
          what: 'Define Gerenciamento de Energia do Estado de Link PCI Express = Desligado (0) no plano ativo.',
          tier: 'S1',
          tierLabel: 'S1 · Seguro',
          meta: 'Reversível no Diário',
          warn: 'Sem risco: evita economia de energia no barramento PCIe da GPU em desktop.',
        },
      ],
      guide: {
        title: 'Inspecionar slot PCIe e atualizar BIOS',
        risk: 'Sem alterações automáticas no hardware: revise o encaixe físico com o PC desligado da tomada.',
        prechecks: [
          { ok: true, msg: 'BitLocker suspenso/inativo no volume do sistema.' },
        ],
        steps: [
          { text: 'Desligue o PC da tomada, reencaixe a GPU no slot PCIe x16 principal e remova cabos riser para teste.' },
          { text: 'Atualize a BIOS da placa-mãe TUF GAMING B550M-PLUS (WI-FI) e reative XMP/DOCP e Re-Size BAR.', copy: 'TUF GAMING B550M-PLUS (WI-FI) · BIOS atual: 2803 (04/27/2022)' },
        ],
      },
    },
    {
      id: 'corr-c1-shutdown-disk',
      code: 'C1',
      domain: 'Discos',
      severity: 'Crítico',
      confidence: 'Comprovado',
      title: 'Desligamento/reinício lento causado por disco travando (F:)',
      summary: 'A lentidão no desligamento e os erros de disco têm a mesma causa raiz: o Windows fica preso esperando o flush final de uma unidade com setores/barramento falhando.',
      evidence: [
        'Desligamento/reinício de 4m30.5s: 99,9% (4m30.2s) em Volume flush de F: (ST3000DM001).',
        'Driver disk ID 7 (blocos defeituosos): 19 eventos em 30 dias no Disco 1.',
        'Controladora (storahci) ID 129 (reset de barramento): 6 vezes em 30 dias.',
        'SMART: pendentes 48, incorrigíveis 0, realocados 12.',
      ],
      fixes: [
        {
          id: 'offline-disk-1',
          title: 'Colocar Disco 1 (F:) em Offline (ST3000DM001)',
          what: 'Define o Disco 1 como Offline no Gerenciamento de Disco para parar travamentos de barramento.',
          tier: 'S3',
          tierLabel: 'S3 · Alto impacto',
          meta: 'Admin · Pede reinício · Reversível no Diário',
          warn: 'ALTO IMPACTO: a letra F: some do Explorador até religar manualmente ou desfazer. Copie seus dados antes.',
        },
      ],
      guide: {
        title: 'Copiar dados antes de mexer no disco',
        risk: 'Nunca rode chkdsk /r em disco com setores pendentes: a leitura intensiva pode matar a unidade antes do backup.',
        prechecks: [
          { ok: false, msg: 'BitLocker ativo em F:: garanta que a chave de recuperação está salva antes de desligar o disco.' },
          { ok: true, msg: 'Conta Microsoft vinculada detectada.' },
        ],
        steps: [
          { text: 'Copie o que importa primeiro com cópia tolerante a falhas (pula setores ruins em uma passada).', shortcut: { label: 'Copiar dados (F:) com Ferramentas', go: 'tools', toolId: 'Copy' } },
          { text: 'Abra Discos e redes para acompanhar saúde e temperatura do disco.', shortcut: { label: 'Abrir Discos e redes', go: 'storage' } },
        ],
      },
    },
    {
      id: 'corr-c4-progressive-slowdown',
      code: 'C4',
      domain: 'Memoria',
      severity: 'Crítico',
      confidence: 'Comprovado',
      title: 'Lentidão progressiva: pressão combinada de Kernel Pool, memória virtual e espaço em C:',
      summary: 'O acúmulo de Kernel NonPaged Pool, eventos de falta de commit e o estrangulamento de C:/pagefile se retroalimentam ao longo do uso.',
      evidence: [
        'Kernel NonPaged Pool em 2350 MB (7,2% da RAM; variação na amostra: +24 MB).',
        'Tag #FCI: 1820 MB — Bitdefender File Cache (atc.sys).',
        'Esgotamento de memória (Resource-Exhaustion-Detector 2004): 3 eventos nos últimos 30 dias.',
        'C: com 18,0 GB livres (7,2%) e pagefile.sys fixo de 24576 MB ocupando o disco do sistema.',
      ],
      fixes: [
        {
          id: 'clean-s1-caches',
          title: 'Limpar caches seguros (4,2 GB)',
          what: 'Limpa pastas órfãs em %TEMP%, pip, npm e D3DSCache sem tocar em arquivos pessoais ou DLSS/NGX.',
          tier: 'S1',
          tierLabel: 'S1 · Seguro',
          meta: 'Reversível: não (apenas cache)',
          warn: 'Seguro: preserva documentos, projetos e caches DLSS/NGX.',
        },
        {
          id: 'move-pagefile-k',
          title: 'Mover pagefile.sys para K: (gerenciado pelo sistema)',
          what: 'Remove o pagefile fixo de C: e define paginação automática em K: (SSD com 280 GB livres).',
          tier: 'S2',
          tierLabel: 'S2 · Admin',
          meta: 'Admin · Pede reinício · Reversível no Diário',
          warn: 'Pede reinício. Libera 24 GB em C: mantendo memória virtual gerenciada em SSD saudável.',
        },
      ],
      guide: {
        title: 'Adicionar exclusões no antivírus (Bitdefender)',
        risk: 'Exclua apenas pastas de compilação e jogos confiáveis; nunca desative a proteção em tempo real.',
        prechecks: [],
        steps: [
          { text: 'Adicione as pastas de build e caches abaixo à lista de exceções do antivírus:', copy: 'C:\\Users\\demo\\.cargo\nK:\\src' },
        ],
      },
    },
    {
      id: 'win-useplatformclock',
      code: 'WIN_HPET',
      domain: 'Energia',
      severity: 'Alto',
      confidence: 'Comprovado',
      title: 'HPET forçado no boot (useplatformclock) — piora framepacing',
      summary: 'Forçar useplatformclock substitui o relógio TSC invariante por um temporizador bem mais lento, gerando overhead em cada leitura de tempo e piorando o ritmo de quadros.',
      evidence: [
        'SystemStartOptions contém USEPLATFORMCLOCK ativo.',
        'QueryPerformanceFrequency atual: 14,318 MHz (padrão TSC Win10/11: 10,000 MHz).',
      ],
      fixes: [
        {
          id: 'remove-useplatformclock',
          title: 'Remover useplatformclock do boot (restaurar TSC padrão)',
          what: 'Executa bcdedit /deletevalue useplatformclock para voltar ao temporizador padrão do Windows.',
          tier: 'S2',
          tierLabel: 'S2 · Admin',
          meta: 'Admin · Pede reinício · Reversível no Diário',
          warn: 'Pede reinício. Restaura o padrão oficial do Windows (TSC invariante); reversível no Diário.',
        },
      ],
      guide: null,
    },
    {
      id: 'vid-gpu-tdr',
      code: 'VID_TDR',
      domain: 'Video',
      severity: 'Alto',
      confidence: 'Comprovado',
      title: 'Erros de driver de vídeo / TDR e MPO no Windows 11 24H2/25H2',
      summary: 'O driver gráfico sofreu reinicializações recentes. Em telas HDMI 2.1/VRR, teste Win+Ctrl+Shift+B quando engasgar e avalie MPO/HAGS.',
      evidence: [
        'nvlddmkm 153: 7 (30d) / 2 (3d) · TDR 4101: 1.',
        'HAGS: Ligado · MPO: Ligado (padrão) · Windows build 26100.',
      ],
      fixes: [
        {
          id: 'toggle-mpo',
          title: 'Desligar MPO temporariamente para teste',
          what: 'Alterna OverlayTestMode = 5 e OverlayMinFPS = 0 juntos (necessário no Win 11 24H2/25H2).',
          tier: 'S2',
          tierLabel: 'S2 · Admin',
          meta: 'Admin · Pede reinício · Reversível no Diário',
          warn: 'Pede reinício. Desligar MPO pode eliminar engasgos/telas pretas em HDMI 2.1/VRR e pode ser revertido no Diário.',
        },
      ],
      guide: null,
    },
    {
      id: 'drv-dpc-storm',
      code: 'DRV_DPC',
      domain: 'Drivers',
      severity: 'Alto',
      confidence: 'Comprovado',
      title: 'Latência DPC/Interrupções elevada (DPC 6,4% · ISR 2,1%)',
      summary: 'Um driver de kernel está consumindo tempo excessivo de CPU em interrupções — causa típica de estalos no áudio, engasgos ao mexer a câmera (mouse 4000/8000 Hz) e stutter global.',
      evidence: [
        'PDH % DPC Time: 6,4% · % Interrupt Time: 2,1%.',
        'Resolução atual do timer: 0,50 ms.',
      ],
      fixes: [],
      guide: {
        title: 'Investigar picos de DPC e polling de mouse',
        risk: 'Testes sem risco: ajudam a isolar se o pico vem de mouse 4K/8KHz (usbxhci.sys), rede, áudio ou GPU.',
        prechecks: [],
        steps: [
          { text: 'Se usa mouse com taxa de 4000 Hz ou 8000 Hz, teste reduzir temporariamente para 1000–2000 Hz e observe se o engasgo ao girar a câmera some.' },
          { text: 'Conecte o receptor do mouse direto em uma porta USB traseira da placa-mãe e confira drivers de Chipset, Rede e Áudio.' },
        ],
      },
    },
    {
      id: 'win-dynamic-lighting',
      code: 'WIN_DYN_LIGHTING',
      domain: 'Energia',
      severity: 'Médio',
      confidence: 'Forte',
      title: 'Iluminação Dinâmica do Windows ativa',
      summary: 'No Windows 11 24H2/25H2, a Iluminação Dinâmica (RGB nativo) é causa conhecida de engasgos rítmicos a cada ~1 segundo em jogos, mesmo sem controle RGB configurado.',
      evidence: [
        'HKCU\\Software\\Microsoft\\Lighting\\AmbientLightingEnabled = 1 (build 26100).',
      ],
      fixes: [
        {
          id: 'disable-dynamic-lighting',
          title: 'Desligar Iluminação Dinâmica do Windows',
          what: 'Grava HKCU\\Software\\Microsoft\\Lighting\\AmbientLightingEnabled = 0 (sem Admin, reversível no Diário).',
          tier: 'S1',
          tierLabel: 'S1 · Seguro',
          meta: 'Reversível no Diário',
          warn: 'Desativa apenas o controle nativo de LEDs RGB pelo Windows; periféricos continuam funcionando normalmente.',
        },
      ],
      guide: null,
    },
    {
      id: 'corr-c2-boot-gap',
      code: 'C2',
      domain: 'Boot',
      severity: 'Médio',
      confidence: 'Comprovado',
      title: 'Boot lento (41,2 s) atribuído a F:',
      summary: 'Durante a inicialização do kernel houve uma pausa longa isolada em um único volume ou driver PnP.',
      evidence: [
        'Fase 3 (Kernel-General 12 → Wininit 12): 41,2 s.',
        'Maior intervalo travado: 28,4 s em Volume F: (ST3000DM001).',
      ],
      fixes: [],
      guide: null,
    },
    {
      id: 'drv-nic-eee',
      code: 'DRV_NIC_EEE',
      domain: 'Drivers',
      severity: 'Dica',
      confidence: 'Indicativo',
      title: 'Placa de rede com economia agressiva (EEE / Green Ethernet) em desktop',
      summary: 'Em desktops ligados na tomada, EEE/PowerSaving pode introduzir micro-quedas ou picos de ping.',
      evidence: [
        'Intel(R) Ethernet Controller I225-V: *EEE=1, EnableGreenEthernet=1.',
      ],
      fixes: [
        {
          id: 'nic-eee-0001',
          title: 'Desativar economia agressiva (EEE/Green) em Intel I225-V',
          what: 'Define *EEE=0, EnableGreenEthernet=0 na chave de classe Net\\0001.',
          tier: 'S2',
          tierLabel: 'S2 · Admin',
          meta: 'Admin · Pede reinício · Reversível no Diário',
          warn: 'Pede reinício ou reconexão da rede. Pode aumentar ligeiramente o consumo da placa de rede em repouso; reversível no Diário.',
        },
      ],
      guide: null,
    },
    {
      id: 'vid-nv-shader-small',
      code: 'VID_SHADER_CAP',
      domain: 'Video',
      severity: 'Dica',
      confidence: 'Forte',
      title: 'Cache de shaders NVIDIA pequeno (4 GB)',
      summary: 'O teto padrão de ~4 GB expulsa shaders antigos ao alternar entre poucos jogos modernos (UE4/UE5/DX12), fazendo o shader stutter voltar.',
      evidence: [
        'DRS global 0x00AC8497: Padrão do driver (~4 GB) (recomendado: 10 GB ou Ilimitado).',
      ],
      fixes: [
        {
          id: 'nv-shader-cache-10gb',
          title: 'Aumentar cache de shaders NVIDIA para 10 GB',
          what: 'Grava Tamanho do cache de shaders = 10 GB (0x2800) no perfil global NVIDIA.',
          tier: 'S1',
          tierLabel: 'S1 · Seguro',
          meta: 'Reversível no Diário',
          warn: 'Reserva até 10 GB em C: conforme os jogos compilam shaders; reversível em 1 clique no Diário.',
        },
      ],
      guide: null,
    },
  ];

  const diagSt = {
    elevated: false,
    scanning: false,
    hasReport: true,
    domain: 'all',
    liveRunning: false,
    liveDiff: false,
    postBanner: false,
    showJournal: false,
    expanded: {
      'corr-c3-pcie-instability': true,
      'corr-c1-shutdown-disk': true,
      'corr-c4-progressive-slowdown': true,
    },
    selectedFixes: {},
    s3Ack: {},
    doneSteps: {},
    journal: [
      { id: 'j1', title: 'Desligar PCIe ASPM no plano AC', tier: 'S1 · Seguro', tierCol: 'ok', reboot: false, reversible: true },
      { id: 'j2', title: 'Mover pagefile.sys para K: (gerenciado pelo sistema)', tier: 'S2 · Admin', tierCol: 'warn', reboot: true, reversible: true },
    ],
  };

  function sevBadgeCls(s) {
    if (s === 'Crítico') return 'rec';
    if (s === 'Alto' || s === 'Médio') return 'warn';
    if (s === 'OK') return 'ok';
    return 'cyan';
  }

  function sevAccentBorder(s) {
    if (s === 'Crítico') return 'var(--rec)';
    if (s === 'Alto' || s === 'Médio') return 'var(--warn)';
    if (s === 'OK') return 'var(--ok)';
    return 'var(--accent)';
  }

  const screenDiag = {
    id: 'diag',
    navPage: 'Diag',
    label: '2. Diagnóstico',
    rustFile: 'src/pages/diag.rs + src/sys/diag/mod.rs + src/sys/diag/rules.rs',
    states: [
      {
        id: 'report',
        label: 'Achados reais (C1/C3/Win11/GPU)',
        apply: () => {
          diagSt.scanning = false;
          diagSt.hasReport = true;
          diagSt.domain = 'all';
          diagSt.liveRunning = false;
          diagSt.liveDiff = false;
          diagSt.postBanner = false;
          diagSt.showJournal = false;
          diagSt.expanded = {
            'corr-c3-pcie-instability': true,
            'corr-c1-shutdown-disk': true,
            'corr-c4-progressive-slowdown': true,
          };
          diagSt.selectedFixes = { 'offline-disk-1': true };
          diagSt.s3Ack = {};
        },
      },
      {
        id: 'empty',
        label: 'Estado vazio',
        apply: () => {
          diagSt.scanning = false;
          diagSt.hasReport = false;
          diagSt.liveRunning = false;
          diagSt.liveDiff = false;
          diagSt.postBanner = false;
          diagSt.showJournal = false;
        },
      },
      {
        id: 'scanning',
        label: 'Varredura rodando',
        apply: () => {
          diagSt.scanning = true;
          diagSt.hasReport = false;
          diagSt.liveRunning = false;
          diagSt.liveDiff = false;
          diagSt.postBanner = false;
          diagSt.showJournal = false;
        },
      },
      {
        id: 'live',
        label: 'Sintoma ao vivo + Antes/Depois',
        apply: () => {
          diagSt.scanning = false;
          diagSt.hasReport = true;
          diagSt.domain = 'all';
          diagSt.liveRunning = false;
          diagSt.liveDiff = true;
          diagSt.postBanner = true;
          diagSt.showJournal = false;
          diagSt.expanded = {};
        },
      },
      {
        id: 'journal',
        label: 'Diário Desfazer',
        apply: () => {
          diagSt.scanning = false;
          diagSt.hasReport = true;
          diagSt.showJournal = true;
        },
      },
    ],
    audit: [
      'Barra de ações: <code>Fazer diagnóstico</code>, <code>Como Admin</code> (SMART ao vivo + Diagnostics-Performance), <code>Sintoma agora</code> (captura 3 s), <code>Exportar</code> (Markdown <code>diag_report.md</code> sem dados pessoais) e <code>Desfazer (N)</code>',
      'Resumo determinístico no topo: gravidades (<code>Crítico</code>, <code>Alto</code>, <code>Médio</code>, <code>Dica</code>, <code>OK</code>) + saúde rápida (<code>PCIe 4.0 x1</code>, <code>Discos</code>, <code>Pool 2350 MB</code>, <code>C: 18 GB</code>) e timeline de desligamento/boot',
      'Abas por domínio real (8 domínios: Hardware/PCIe, Discos, Boot, Memória/Pool, Vídeo/GPU, Drivers/Rede, Energia/Win11)',
      'Correlações cruzadas reais C1–C5 + achados de Win11 24H2/25H2 (<code>Iluminação Dinâmica</code>, <code>MPO OverlayMinFPS</code>, <code>HPET useplatformclock</code>) + DPC/mouse 4K/8KHz + rede EEE',
      'Propostas tipadas S1/S2/S3 com aviso de risco sempre visível, seleção múltipla e confirmação dupla obrigatória para S3',
      'Guias passo a passo com pré-checagens (BitLocker/Conta MS), bloco copiável e atalhos diretos para <code>Ferramentas</code> / <code>Discos e redes</code>',
      'Painel <code>Sintoma ao Vivo</code> (baseline vs agora, Top Kernel Pool, Top Processos e dica <code>Win+Ctrl+Shift+B</code>) + banner <code>Antes → Depois</code> + folha modal do <code>Diário</code>',
    ],
    render() {
      const counts = DIAG_SEED.reduce(
        (acc, d) => {
          if (d.severity === 'Crítico') acc.crit++;
          else if (d.severity === 'Alto') acc.alto++;
          else if (d.severity === 'Médio') acc.med++;
          else if (d.severity === 'Dica') acc.dica++;
          return acc;
        },
        { crit: 0, alto: 0, med: 0, dica: 0 }
      );
      const score = Math.max(12, 100 - counts.crit * 18 - counts.alto * 9 - counts.med * 4);
      const visibleDiags = diagSt.domain === 'all' ? DIAG_SEED : DIAG_SEED.filter((d) => d.domain === diagSt.domain);

      const summaryStrip = diagSt.hasReport
        ? `
          <div class="grid-2" style="flex:none;">
            <div class="card active-cyan" style="padding:13px 16px;">
              <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;margin-bottom:8px;">
                <span style="font-size:12px;color:var(--muted);">${diagSt.elevated ? 'Varredura completa (Admin)' : 'Modo padrão (sem UAC)'} · 1,9 s</span>
                <span class="badge ${score >= 80 ? 'ok' : score >= 50 ? 'warn' : 'rec'}">Índice determinístico: ${score}/100</span>
              </div>
              <div style="display:flex;gap:6px;flex-wrap:wrap;">
                <span class="badge rec">${counts.crit} Crítico</span>
                <span class="badge warn">${counts.alto} Alto</span>
                <span class="badge warn">${counts.med} Médio</span>
                <span class="badge cyan">${counts.dica} Dica</span>
              </div>
            </div>
            <div class="card" style="padding:13px 16px;">
              <div style="font-size:12px;color:var(--text2);margin-bottom:8px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">
                Último desligamento: <strong>4m30.5s</strong> · Boot: <strong>19,4 s</strong>
              </div>
              <div style="display:flex;gap:6px;flex-wrap:wrap;">
                <span class="badge rec">PCIe 4.0 x1</span>
                <span class="badge rec">Discos</span>
                <span class="badge rec">Pool 2350 MB</span>
                <span class="badge rec">C: 18 GB</span>
              </div>
            </div>
          </div>
        `
        : `
          <div class="grid-2" style="flex:none;">
            <div class="card active-cyan" style="padding:14px 16px;">
              <div style="font-size:13.5px;font-weight:600;margin-bottom:4px;">Pronto para diagnosticar</div>
              <div style="font-size:12px;color:var(--muted);">8 domínios em paralelo · sem IA · somente leitura.</div>
            </div>
            <div class="card" style="padding:14px 16px;">
              <div style="font-size:13.5px;font-weight:600;color:var(--text2);margin-bottom:4px;">Sem UAC na varredura padrão</div>
              <div style="font-size:12px;color:var(--muted);">Use Como Admin para incluir SMART ao vivo e Diagnostics-Performance.</div>
            </div>
          </div>
        `;

      const postBannerHtml = diagSt.postBanner
        ? `
          <div class="card active-cyan" style="padding:14px 16px;flex:none;">
            <div style="display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap;margin-bottom:8px;">
              <strong style="font-size:13.5px;">Melhorias aplicadas — revalide o PC para confirmar o Antes → Depois</strong>
              <button class="btn sm" id="diag-reval" style="flex:none;">Revalidar agora</button>
            </div>
            <div style="display:flex;flex-direction:column;gap:4px;font-size:12.5px;">
              <span style="color:var(--ok);">✓ Limpar caches seguros (4,2 GB) · 4.210 MB liberados</span>
              <span style="color:var(--ok);">✓ Desligar Iluminação Dinâmica do Windows (HKCU AmbientLightingEnabled = 0)</span>
              <span style="color:var(--ok);font-weight:600;">Alertas ativos: 4 (3 crítico) → 1 (0 crítico)</span>
              <span style="color:var(--ok);font-weight:600;">Espaço livre em C:: 18,0 GB → 46,4 GB</span>
            </div>
          </div>
        `
        : '';

      const liveHtml = diagSt.liveRunning
        ? `<div class="card active-warn" style="padding:13px 16px;flex:none;font-size:13.5px;font-weight:600;color:var(--warn);">Sintoma ao Vivo: capturando 3 s de PCIe, GPU, CPU, DPC, Pool e eventos…</div>`
        : diagSt.liveDiff
        ? `
          <div class="card active-warn" style="padding:14px 16px;flex:none;">
            <div style="display:flex;align-items:center;justify-content:space-between;gap:12px;margin-bottom:6px;">
              <strong style="font-size:14px;">Sintoma ao Vivo — Comparação Normal → Agora</strong>
              <button class="btn sm" id="diag-live-close" style="flex:none;">Fechar</button>
            </div>
            <div style="font-size:12px;color:var(--muted);margin-bottom:10px;">
              Com baseline salvo · PCIe 1.0 x1 · CPU Perf 104% · DPC 0,6% · PoolNP 2900 MB (+32 MB)
            </div>
            <div style="display:flex;flex-direction:column;gap:5px;font-size:12.5px;margin-bottom:10px;">
              <div><span style="color:var(--rec);">●</span> Largura PCIe da GPU: x16 → x1 — GPU caiu para x1 durante uso</div>
              <div><span style="color:var(--rec);">●</span> Kernel NonPaged Pool: 450 MB → 2900 MB — crescimento anômalo (+32 MB em 3 s)</div>
              <div><span style="color:var(--warn);">●</span> Evento recente (3 min): <code>nvlddmkm (ID 153): GPU reset</code></div>
            </div>
            <div class="grid-2" style="gap:10px;margin-bottom:10px;">
              <div class="code-line" style="font-size:11.5px;">
                <div style="color:var(--accent);font-weight:600;margin-bottom:4px;">Top Kernel Pool na amostra</div>
                • <code>#FCI</code> — 1820 MB (Bitdefender atc.sys)<br>
                • <code>FMfn</code> — 410 MB (Filter Manager fltmgr.sys)
              </div>
              <div class="code-line" style="font-size:11.5px;">
                <div style="color:var(--accent);font-weight:600;margin-bottom:4px;">Top processos na amostra</div>
                • game.exe — CPU 34,2% · RAM 4820 MB · 1940 handles<br>
                • browser.exe — CPU 8,6% · RAM 2310 MB · 3420 handles
              </div>
            </div>
            <div style="padding:10px 12px;border-radius:8px;background:var(--accent-bg);border:1px solid var(--accent-bd);font-size:12.5px;line-height:1.45;">
              Teste imediato para queda de frames sem pico de CPU/DPC: pressione <strong>Win+Ctrl+Shift+B</strong> (reinicia apenas o driver de vídeo/DWM em 1 s). Se destravar na hora, o problema é handshake HDMI/VRR/DWM ou driver — não hardware PCIe.
            </div>
          </div>
        `
        : '';

      const domainTabsHtml = diagSt.hasReport
        ? `
          <div class="tabs" style="flex:none;">
            ${DIAG_DOMAINS.map((dm) => {
              const cnt = dm.id === 'all' ? DIAG_SEED.length : DIAG_SEED.filter((x) => x.domain === dm.id).length;
              return `<button class="tab-btn ${diagSt.domain === dm.id ? 'active' : ''}" data-ddom="${dm.id}">${esc(dm.label)} <span style="color:var(--muted);font-size:11.5px;">(${cnt})</span></button>`;
            }).join('')}
          </div>
        `
        : '';

      let listHtml = '';
      if (diagSt.scanning) {
        listHtml = `
          <div class="card" style="padding:20px;">
            <div style="font-size:15px;font-weight:600;color:var(--accent);margin-bottom:6px;">Analisando o sistema em paralelo…</div>
            <div style="font-size:13px;color:var(--text2);">Lendo PCIe, SMBIOS/BIOS/RAM, Discos/Eventos, Timeline de boot, Kernel Pool, Vídeo, Drivers e Energia (&lt; 4 s).</div>
          </div>
        `;
      } else if (!diagSt.hasReport) {
        listHtml = `
          <div class="card active-cyan" style="padding:22px 24px;">
            <h2 class="card-title" style="font-size:16px;margin-bottom:8px;">Diagnóstico determinístico completo do PC</h2>
            <p style="margin:0 0 16px;font-size:13px;color:var(--text2);line-height:1.5;">
              Cruza PCIe, BIOS/RAM, discos/SMART, timeline de reinício/boot, vazamento de Kernel Pool, erros de GPU, drivers legados e energia — 100% local, sem IA e sem alterar nada sem sua confirmação.
            </p>
            <button class="btn primary" id="diag-empty-go">Fazer diagnóstico agora</button>
          </div>
        `;
      } else {
        listHtml = visibleDiags
          .map((d) => {
            const open = Boolean(diagSt.expanded[d.id]);
            const hasS3Sel = d.fixes.some((f) => f.tier === 'S3' && diagSt.selectedFixes[f.id]);
            const selectedCount = d.fixes.filter((f) => diagSt.selectedFixes[f.id]).length;
            const s3AckOk = !hasS3Sel || Boolean(diagSt.s3Ack[d.id]);
            const canApply = selectedCount > 0 && s3AckOk;

            return `
              <div class="card" style="padding:14px 16px;border-left:4px solid ${sevAccentBorder(d.severity)};">
                <div style="display:flex;align-items:flex-start;justify-content:space-between;gap:12px;">
                  <div style="min-width:0;flex:1;">
                    <div style="display:flex;gap:6px;flex-wrap:wrap;margin-bottom:7px;">
                      <span class="badge ${sevBadgeCls(d.severity)}">${esc(d.severity)}</span>
                      <span class="badge">${esc(d.confidence)}</span>
                      <span class="badge cyan">${esc(d.code)}</span>
                    </div>
                    <div style="font-size:14.5px;font-weight:600;margin-bottom:4px;cursor:pointer;" data-dexp="${d.id}">${esc(d.title)}</div>
                    <div style="font-size:12.5px;color:var(--text2);line-height:1.45;">${esc(d.summary)}</div>
                  </div>
                  <button class="btn sm" data-dexp="${d.id}" style="flex:none;">${open ? 'Ocultar' : 'Detalhes'}</button>
                </div>

                ${
                  open
                    ? `
                  <div style="border-top:1px solid var(--line);margin-top:12px;padding-top:12px;display:flex;flex-direction:column;gap:12px;">
                    ${
                      d.evidence.length
                        ? `
                      <div>
                        <div style="font-size:12.5px;font-weight:600;color:var(--accent);margin-bottom:6px;">Evidências medidas</div>
                        <div style="display:flex;flex-direction:column;gap:4px;font-size:12.5px;color:var(--text);">
                          ${d.evidence.map((e) => `<div>• ${esc(e)}</div>`).join('')}
                        </div>
                      </div>
                    `
                        : ''
                    }

                    ${
                      d.fixes.length
                        ? `
                      <div>
                        <div style="font-size:12.5px;font-weight:600;color:var(--accent);margin-bottom:8px;">Melhorias propostas</div>
                        <div style="display:flex;flex-direction:column;gap:8px;">
                          ${d.fixes
                            .map((f) => {
                              const checked = Boolean(diagSt.selectedFixes[f.id]);
                              const tierCls = f.tier === 'S1' ? 'ok' : f.tier === 'S2' ? 'warn' : 'rec';
                              const warnBg = f.tier === 'S3' ? 'var(--rec-bg)' : f.tier === 'S2' ? 'var(--warn-bg)' : 'var(--ok-bg)';
                              const warnBd = f.tier === 'S3' ? 'var(--rec-bd)' : f.tier === 'S2' ? 'var(--warn-bd)' : 'var(--ok-bd)';
                              const warnFg = f.tier === 'S3' ? 'var(--rec)' : 'var(--warn)';
                              return `
                                <div style="padding:10px 12px;border-radius:8px;background:${checked ? 'var(--card2)' : 'var(--bg)'};border:1px solid ${checked ? 'var(--accent-bd)' : 'var(--border)'};">
                                  <div style="display:flex;align-items:flex-start;justify-content:space-between;gap:10px;margin-bottom:6px;">
                                    ${chkHtml(`dfx-${f.id}`, checked, f.title, `data-dfx="${f.id}"`)}
                                    <span class="badge ${tierCls}" style="flex:none;">${esc(f.tierLabel)}</span>
                                  </div>
                                  <div style="padding-left:27px;display:flex;flex-direction:column;gap:6px;">
                                    <div style="font-size:12px;color:var(--text2);">${esc(f.what)} [${esc(f.meta)}]</div>
                                    <div style="padding:6px 9px;border-radius:6px;background:${warnBg};border:1px solid ${warnBd};color:${warnFg};font-size:11.5px;">
                                      Aviso de risco: ${esc(f.warn)}
                                    </div>
                                  </div>
                                </div>
                              `;
                            })
                            .join('')}
                        </div>
                        ${
                          hasS3Sel
                            ? `
                          <div style="margin-top:10px;padding:8px 10px;border-radius:8px;background:var(--rec-bg);border:1px solid var(--rec-bd);">
                            ${chkHtml(`ds3-${d.id}`, Boolean(diagSt.s3Ack[d.id]), 'Confirmo que li o aviso de alto impacto (S3) e já fiz backup dos dados importantes.', `data-ds3="${d.id}"`)}
                          </div>
                        `
                            : ''
                        }
                        <div style="margin-top:10px;">
                          <button class="btn sm ${canApply ? 'ok' : ''}" data-dapply="${d.id}" ${canApply ? '' : 'disabled'} style="flex:none;">Aplicar selecionadas (${selectedCount})</button>
                        </div>
                      </div>
                    `
                        : ''
                    }

                    ${
                      d.guide
                        ? `
                      <div style="display:flex;flex-direction:column;gap:8px;">
                        <div style="font-size:13px;font-weight:600;color:var(--accent);">${esc(d.guide.title)}</div>
                        ${
                          d.guide.risk
                            ? `<div style="padding:8px 10px;border-radius:8px;background:var(--rec-bg);border:1px solid var(--rec-bd);color:var(--rec);font-size:12px;font-weight:600;">${esc(d.guide.risk)}</div>`
                            : ''
                        }
                        ${d.guide.prechecks
                          .map(
                            (p) =>
                              `<div style="padding:6px 10px;border-radius:6px;background:${p.ok ? 'var(--ok-bg)' : 'var(--rec-bg)'};color:${p.ok ? 'var(--ok)' : 'var(--rec)'};font-size:12px;">${p.ok ? '✓' : '!'} ${esc(p.msg)}</div>`
                          )
                          .join('')}
                        ${d.guide.steps
                          .map((s, si) => {
                            const skey = `${d.id}-s${si}`;
                            const done = Boolean(diagSt.doneSteps[skey]);
                            return `
                              <div style="display:flex;flex-direction:column;gap:6px;">
                                <div style="display:flex;align-items:flex-start;gap:8px;cursor:pointer;" data-gstep="${skey}">
                                  <span class="badge ${done ? 'ok' : ''}" style="min-width:22px;justify-content:center;padding:0 6px;">${done ? '✓' : si + 1}</span>
                                  <span style="font-size:12.5px;color:${done ? 'var(--muted)' : 'var(--text)'};">${esc(s.text)}</span>
                                </div>
                                ${
                                  s.copy
                                    ? `<div style="padding-left:30px;display:flex;gap:8px;align-items:center;">
                                        <div class="code-line" style="flex:1;white-space:pre-wrap;">${esc(s.copy)}</div>
                                        <button class="btn sm" data-gcopy="${esc(s.copy)}" style="flex:none;">Copiar</button>
                                      </div>`
                                    : ''
                                }
                                ${
                                  s.shortcut
                                    ? `<div style="padding-left:30px;">
                                        <button class="btn sm" data-gsc="${s.shortcut.go}" style="flex:none;">${esc(s.shortcut.label)}</button>
                                      </div>`
                                    : ''
                                }
                              </div>
                            `;
                          })
                          .join('')}
                      </div>
                    `
                        : ''
                    }
                  </div>
                `
                    : ''
                }
              </div>
            `;
          })
          .join('');
      }

      const journalModal = diagSt.showJournal
        ? `
          <div class="modal-backdrop" id="diag-j-bd" style="align-items:center;padding-top:0;">
            <div class="palette-modal" style="width:660px;max-width:calc(100% - 32px);padding:18px 20px;">
              <div style="display:flex;align-items:center;justify-content:space-between;gap:12px;margin-bottom:4px;">
                <h3 style="margin:0;font-size:16px;font-weight:600;">Diário de alterações do Diagnóstico</h3>
                <button class="btn sm" id="diag-j-close">Fechar</button>
              </div>
              <div style="font-size:12px;color:var(--muted);margin-bottom:12px;">Só desfaz se o valor atual ainda for o que o Prisma aplicou.</div>
              <div style="display:flex;flex-direction:column;gap:8px;max-height:340px;overflow-y:auto;">
                ${
                  diagSt.journal.length === 0
                    ? `<div style="padding:20px;text-align:center;color:var(--muted);font-size:13px;">Nenhuma alteração registrada no diário ainda.</div>`
                    : diagSt.journal
                        .map(
                          (j) => `
                        <div class="card" style="padding:10px 12px;display:flex;align-items:center;justify-content:space-between;gap:12px;">
                          <div style="min-width:0;flex:1;">
                            <div style="display:flex;align-items:center;gap:8px;margin-bottom:4px;">
                              <span class="badge ${j.tierCol}">${esc(j.tier)}</span>
                              <strong style="font-size:13px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">${esc(j.title)}</strong>
                            </div>
                            <div style="font-size:11.5px;color:${j.reboot ? 'var(--warn)' : 'var(--ok)'};">
                              ${j.reboot ? 'Reversível · pede reinício' : 'Reversível na hora'}
                            </div>
                          </div>
                          <button class="btn sm" data-jundo="${j.id}" style="flex:none;">Desfazer</button>
                        </div>
                      `
                        )
                        .join('')
                }
              </div>
            </div>
          </div>
        `
        : '';

      return `
        <div class="page-head">
          <div>
            <h1 class="page-title">Diagnóstico</h1>
            <p class="page-sub">Varredura determinística de hardware, discos, boot, memória, GPU e energia (zero IA).</p>
          </div>
        </div>

        <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;flex:none;">
          <button class="btn ${diagSt.hasReport ? 'primary' : ''}" id="diag-scan" ${diagSt.scanning ? 'disabled' : ''} style="flex:none;">
            ${diagSt.scanning ? 'Analisando…' : 'Fazer diagnóstico'}
          </button>
          ${!diagSt.elevated ? `<button class="btn" id="diag-admin" style="flex:none;" title="Inclui SMART ao vivo dos discos e Diagnostics-Performance.">Como Admin</button>` : ''}
          <button class="btn" id="diag-live" ${diagSt.liveRunning ? 'disabled' : ''} style="flex:none;" title="Captura PCIe, GPU, CPU, DPC, Pool e eventos dos últimos 3 min e compara com o baseline saudável.">
            ${diagSt.liveRunning ? 'Capturando (3 s)…' : 'Sintoma agora'}
          </button>
          <button class="btn" id="diag-export" ${diagSt.hasReport ? '' : 'disabled'} style="flex:none;">Exportar</button>
          <button class="btn" id="diag-journal" style="flex:none;">${diagSt.journal.length ? `Desfazer (${diagSt.journal.length})` : 'Desfazer'}</button>
        </div>

        ${summaryStrip}
        ${postBannerHtml}
        ${liveHtml}
        ${domainTabsHtml}

        <div style="display:flex;flex-direction:column;gap:12px;">
          ${listHtml}
        </div>

        ${journalModal}
      `;
    },
    bind(el, ctx) {
      el.querySelector('#diag-scan')?.addEventListener('click', () => {
        diagSt.hasReport = true;
        diagSt.scanning = false;
        diagSt.postBanner = false;
        ctx.toast('Varredura concluída em 1,9 s');
        ctx.rerender();
      });
      el.querySelector('#diag-empty-go')?.addEventListener('click', () => {
        diagSt.hasReport = true;
        diagSt.scanning = false;
        ctx.toast('Varredura concluída em 1,9 s');
        ctx.rerender();
      });
      el.querySelector('#diag-admin')?.addEventListener('click', () => {
        diagSt.elevated = true;
        diagSt.hasReport = true;
        ctx.toast('Varredura completa como Administrador concluída');
        ctx.rerender();
      });
      el.querySelector('#diag-live')?.addEventListener('click', () => {
        diagSt.liveDiff = true;
        diagSt.hasReport = true;
        ctx.toast('Sintoma ao vivo capturado (3 s)');
        ctx.rerender();
      });
      el.querySelector('#diag-live-close')?.addEventListener('click', () => {
        diagSt.liveDiff = false;
        ctx.rerender();
      });
      el.querySelector('#diag-reval')?.addEventListener('click', () => {
        diagSt.postBanner = false;
        ctx.toast('PC revalidado: 1 alerta restante');
        ctx.rerender();
      });
      el.querySelector('#diag-export')?.addEventListener('click', () => {
        ctx.toast('Relatório copiado (sem dados pessoais) e salvo em diag_report.md.');
      });
      el.querySelector('#diag-journal')?.addEventListener('click', () => {
        diagSt.showJournal = !diagSt.showJournal;
        ctx.rerender();
      });
      el.querySelector('#diag-j-close')?.addEventListener('click', () => {
        diagSt.showJournal = false;
        ctx.rerender();
      });
      el.querySelector('#diag-j-bd')?.addEventListener('click', (e) => {
        if (e.target.id === 'diag-j-bd') {
          diagSt.showJournal = false;
          ctx.rerender();
        }
      });
      el.querySelectorAll('[data-jundo]').forEach((b) =>
        b.addEventListener('click', () => {
          diagSt.journal = diagSt.journal.filter((j) => j.id !== b.dataset.jundo);
          ctx.toast('Alteração desfeita pelo Diário');
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-ddom]').forEach((b) =>
        b.addEventListener('click', () => {
          diagSt.domain = b.dataset.ddom;
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-dexp]').forEach((b) =>
        b.addEventListener('click', () => {
          const id = b.dataset.dexp;
          diagSt.expanded[id] = !diagSt.expanded[id];
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-dfx]').forEach((b) =>
        b.addEventListener('click', () => {
          const id = b.dataset.dfx;
          diagSt.selectedFixes[id] = !diagSt.selectedFixes[id];
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-ds3]').forEach((b) =>
        b.addEventListener('click', () => {
          const id = b.dataset.ds3;
          diagSt.s3Ack[id] = !diagSt.s3Ack[id];
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-dapply]').forEach((b) =>
        b.addEventListener('click', () => {
          diagSt.postBanner = true;
          ctx.toast('Melhorias aplicadas. Clique em Revalidar agora.');
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-gstep]').forEach((b) =>
        b.addEventListener('click', () => {
          const k = b.dataset.gstep;
          diagSt.doneSteps[k] = !diagSt.doneSteps[k];
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-gcopy]').forEach((b) =>
        b.addEventListener('click', () => {
          ctx.toast('Copiado para a área de transferência.');
        })
      );
      el.querySelectorAll('[data-gsc]').forEach((b) =>
        b.addEventListener('click', () => {
          const target = b.dataset.gsc;
          if (target === 'tools') {
            toolsSt.selId = 'Copy';
            ctx.go('tools');
          } else {
            ctx.go(target);
          }
        })
      );
    },
  };

  // ==================== DADOS REAIS: 3. AJUSTES DO WINDOWS ====================
  const AUDIT_ITEMS = [
    { level: 'Risco', badge: 'rec', title: 'Disco F: (ST3000DM001) pede cuidado', detail: '48 setores pendentes. Copie o que importa antes de qualquer reparo.', btn: 'Ver discos', go: 'storage' },
    { level: 'Atenção', badge: 'warn', title: 'Telemetria em 0, valor que o Pro não suporta', detail: 'Na prática o Windows trata como Necessários. O perfil grava o valor correto.', btn: '', go: '' },
    { level: 'Atenção', badge: 'warn', title: 'Reinício pendente', detail: 'Reinicie antes de aplicar ajustes ou reparar o Windows.', btn: '', go: '' },
    { level: 'Bom', badge: 'ok', title: 'Integridade da Memória ligada', detail: 'Proteção ativa. Em jogos limitados pela CPU custa cerca de 6%; em 4K, cerca de 2%. A escolha é sua, na tela oficial.', btn: 'Abrir tela do Windows', go: '' },
    { level: 'Bom', badge: 'ok', title: 'Agendamento de GPU ligado', detail: 'Necessário para a geração de quadros do DLSS.', btn: '', go: '' },
    { level: 'Atenção', badge: 'warn', title: '3 quedas ou erros graves em 90 dias', detail: '1 de hardware. Veja em Ferramentas, Histórico de falhas.', btn: 'Ferramentas', go: 'tools' },
    { level: 'Bom', badge: 'ok', title: 'Windows build 26200 (25H2)', detail: 'Mais nova que os testes do catálogo. Os ajustes funcionam, com o rótulo Não testado nesta build.', btn: '', go: '' },
  ];

  const TWEAK_CATALOG = [
    { id: 'diag', title: 'Dados de diagnóstico no mínimo do Pro', note: 'Fica em Necessários. Desligar por completo não existe no Pro.', cls: 'R1', base: 'JDP', opt: '', subj: false },
    { id: 'ads', title: 'Sem ID de publicidade e experiências personalizadas', note: 'Consenso entre as seis ferramentas analisadas.', cls: 'R1', base: 'JDP', opt: '', subj: false },
    { id: 'suggest', title: 'Sem conteúdo sugerido e instalação silenciosa de apps', note: 'Só para este usuário: as políticas equivalentes não valem no Pro.', cls: 'R1', base: 'JDP', opt: '', subj: false },
    { id: 'search', title: 'Pesquisa sem destaques, nuvem e localização', note: 'Não desliga o Bing por inteiro: essa opção não existe no Pro.', cls: 'R1', base: 'JDP', opt: '', subj: false },
    { id: 'widgets', title: 'Widgets desligados', note: 'Tira o painel de notícias.', cls: 'R1', base: 'JDP', opt: '', subj: false },
    { id: 'peers', title: 'Atualizações sem compartilhar com outros PCs', note: 'O Windows continua baixando normalmente da Microsoft.', cls: 'R1', base: 'JDP', opt: '', subj: false },
    { id: 'feedback', title: 'Sem pedidos de feedback e com menos relatórios', note: 'Baixo impacto.', cls: 'R1', base: 'JDP', opt: '', subj: false },
    { id: 'maps', title: 'Serviço de mapas abre só quando precisar', note: 'O único serviço automático que vale mudar.', cls: 'R1', base: 'JDP', opt: '', subj: false },
    { id: 'activity', title: 'Sem publicar histórico de atividades', note: 'Mantém o histórico da área de transferência funcionando.', cls: 'R1', base: 'P', opt: 'JD', subj: false },
    { id: 'clipboard', title: 'Área de transferência sem nuvem', note: 'Copiar e colar entre aparelhos para de funcionar.', cls: 'R1', base: 'P', opt: '', subj: false },
    { id: 'startrec', title: 'Menu Iniciar sem recomendações', note: 'Questão de gosto.', cls: 'R1', base: 'P', opt: 'JD', subj: true },
    { id: 'ai', title: 'IA do Windows desligada onde a política vale', note: 'Paint e análise de dados. O Recall só roda em PCs com NPU.', cls: 'R1', base: 'P', opt: 'JD', subj: true },
    { id: 'diagtrack', title: 'Parar o serviço de telemetria', note: 'Opcional e com aviso: há relatos de efeito em conquistas do Xbox.', cls: 'R1', base: '', opt: 'P', subj: false },
    { id: 'dvr', title: 'Sem gravação em segundo plano do Game Bar', note: 'Sem ganho medido. Só evita que o Windows grave os últimos segundos.', cls: 'R1', base: '', opt: 'J', subj: true },
    { id: 'longpaths', title: 'Caminhos de arquivo longos', note: 'Evita erros em projetos grandes. Pode pedir reinício.', cls: 'R2', base: 'D', opt: '', subj: false },
    { id: 'devmode', title: 'Modo Desenvolvedor', note: 'Permite instalar pacotes de teste e criar links sem administrador.', cls: 'R1', base: '', opt: 'D', subj: false },
    { id: 'ext', title: 'Mostrar extensões de arquivo', note: 'Conveniência, e ajuda a notar arquivos disfarçados.', cls: 'R1', base: 'D', opt: 'JP', subj: true },
    { id: 'endtask', title: 'Finalizar tarefa na barra de tarefas', note: 'Conveniência.', cls: 'R1', base: '', opt: 'JDP', subj: true },
    { id: 'apps', title: 'Remover apps que quase ninguém usa', note: 'Notícias, Clima, Solitaire, Clipchamp, Feedback, Office Hub, To Do e Power Automate.', cls: 'R3', base: 'P', opt: 'JD', subj: false },
    { id: 'apps2', title: 'Remover Notas, Alarmes e Gravador', note: 'Consenso entre ferramentas, mas muita gente usa.', cls: 'R3', base: '', opt: 'JDP', subj: true },
    { id: 'copilot', title: 'Remover o app Copilot', note: 'Só o app. A Microsoft não oferece política clara para o Pro.', cls: 'R3', base: '', opt: 'JDP', subj: true },
  ];

  const LEFT_OUT = [
    ['Integridade da Memória desligada', '6% de FPS em 720p e cerca de 2% em 4K, mas tira uma proteção real do kernel. A escolha fica na tela oficial do Windows.', 'Medido'],
    ['Ferramentas de timer', 'Desde 2020 o Windows não muda a resolução de outros programas.', 'Documentado'],
    ['Limpadores de RAM', 'Sem ganho medido; a purga repetida causou travadas com 32 GB.', 'Relatos'],
    ['Planos Ultimate e Bitsum', 'Sem teste independente em Ryzen 5000.', 'Sem dados'],
    ['Nagle, TcpAckFrequency', 'Jogos modernos usam UDP nos dados críticos.', 'Relatos'],
    ['NetworkThrottlingIndex', 'Não melhora, e a latência de rede subiu ao desligar.', 'Medido'],
    ['SystemResponsiveness, prioridade Games', 'Nenhum jogo foi visto usando; o valor 100 impediu o serviço de iniciar.', 'Medido'],
    ['Modo MSI, isolar núcleos, afinidade', 'Pouco ou nada, e um jogo ficou injogável.', 'Relatos'],
    ['Listas de serviços em massa', 'Quebraram Bluetooth; as ferramentas sérias recuaram disso.', 'Documentado'],
    ['Limiar de svchost', 'Travou serviços do Xbox; dois projetos removeram.', 'Documentado'],
    ['AllowExperimentation', 'Bloqueia correções automáticas de problemas da Microsoft.', 'Documentado'],
    ['Pagefile desligado', 'Um PC de 32 GB chegou a usar 39 GB de memória reservada.', 'Documentado'],
    ['Bloquear atualizações', 'A Microsoft recomenda contra, e há relatos de quebra.', 'Documentado'],
    ['Defender, UAC, SmartScreen', 'Reduzem segurança, sem ganho.', 'Documentado'],
    ['Virtualização desligada', 'Derruba o WSL e outras máquinas virtuais.', 'Documentado'],
    ['Remover Edge ou Loja', 'Sem reversão confiável.', 'Documentado'],
  ];

  const twSt = {
    tab: 0, // 0 Auditoria, 1 Perfis, 2 Fora da lista
    elevated: true,
    layers: ['J', 'P'],
    selected: { suggest: true, search: true, widgets: true, peers: true, activity: true },
    appliedStatus: {
      diag: 'on',
      ads: 'already',
      feedback: 'drifted',
      maps: 'on',
    },
    twLog: false,
    twRestore: true,
    logLines: [
      'Criando ponto de restauração do Windows…',
      'Ponto de restauração criado.',
      '✓ diag: AllowTelemetry = 1 (antes: 0)',
      '✓ maps: MapsBroker Start = 3 (antes: 2)',
      'Conferindo Windows Update, Loja e Central de Segurança…',
      'Aplicado. Windows Update, Loja e Central de Segurança conferidos.',
    ],
    runMsg: 'Não testado nesta build (26200, 25H2).',
    confirmModal: null, // null | 'apply' | 'undo-all'
  };

  function tweakStatusBadge(t) {
    const st = twSt.appliedStatus[t.id] || 'off';
    if (st === 'on') return { st, tag: 'Aplicado', cls: 'ok', can: false, hasUndo: true };
    if (st === 'already') return { st, tag: 'Já estava assim', cls: 'ok', can: false, hasUndo: false };
    if (st === 'drifted') return { st, tag: 'O Windows desfez', cls: 'warn', can: true, hasUndo: true };
    if (t.cls === 'R3') return { st, tag: 'Volta só pela Loja', cls: 'warn', can: true, hasUndo: false };
    if (t.cls === 'R2') return { st, tag: 'Pede reinício', cls: 'warn', can: true, hasUndo: false };
    if (t.subj) return { st, tag: 'Questão de gosto', cls: '', can: true, hasUndo: false };
    return { st, tag: 'Reversível na hora', cls: 'cyan', can: true, hasUndo: false };
  }

  const screenTweaks = {
    id: 'tweaks',
    navPage: 'Tweaks',
    label: '3. Ajustes do Windows',
    rustFile: 'src/pages/tweaks.rs + src/sys/tweaks.rs + src/sys/audit.rs',
    states: [
      {
        id: 'audit',
        label: 'Aba Auditoria (com link Diagnóstico)',
        apply: () => {
          twSt.tab = 0;
          twSt.confirmModal = null;
        },
      },
      {
        id: 'profiles',
        label: 'Aba Perfis (Jogo + Privacidade)',
        apply: () => {
          twSt.tab = 1;
          twSt.elevated = true;
          twSt.layers = ['J', 'P'];
          twSt.twLog = false;
          twSt.runMsg = 'Não testado nesta build (26200, 25H2).';
          twSt.confirmModal = null;
        },
      },
      {
        id: 'no-admin',
        label: 'Perfis sem Admin + Log',
        apply: () => {
          twSt.tab = 1;
          twSt.elevated = false;
          twSt.layers = ['J', 'D'];
          twSt.twLog = true;
          twSt.twRestore = true;
          twSt.confirmModal = null;
        },
      },
      {
        id: 'applied',
        label: 'Pós-aplicação com log ao vivo',
        apply: () => {
          twSt.tab = 1;
          twSt.elevated = true;
          twSt.layers = ['J', 'P'];
          twSt.twLog = true;
          twSt.runMsg = 'Ponto de restauração criado. Aplicado. Windows Update, Loja e Central de Segurança conferidos.';
          twSt.confirmModal = null;
        },
      },
      {
        id: 'leftout',
        label: 'Aba Fora da lista (16 recusados)',
        apply: () => {
          twSt.tab = 2;
          twSt.confirmModal = null;
        },
      },
    ],
    audit: [
      '3 abas reais: <code>Auditoria</code>, <code>Perfis</code> e <code>Fora da lista</code> + botão <code>Padrões</code> (reseta <code>Ver log</code> e <code>Restauração</code> sem mexer no que já foi aplicado)',
      'Banner na aba Auditoria com CTA <code>Abrir Diagnóstico</code> (navega direto para <code>Diag</code>) e botão <code>Verificar de novo</code>',
      'Todos os achados reais de <code>audit.rs</code> (discos suspeitos, telemetria 0 no Pro, reinício pendente, HVCI, HAGS, quedas 90d e build 26200)',
      '3 camadas combináveis na aba Perfis com switches pílula: <code>Jogo</code>, <code>Desenvolvimento</code> e <code>Privacidade</code>',
      'Todos os 21 ajustes reais de <code>CATALOG</code> com status real (<code>Aplicado</code>, <code>Já estava assim</code>, <code>O Windows desfez</code>, <code>Reversível na hora</code>, <code>Pede reinício</code>, <code>Volta só pela Loja</code>, <code>Questão de gosto</code>)',
      'Reversibilidade unitária (<code>Desfazer</code>) e global (<code>Desfazer tudo</code> com confirmação), aviso de Administrador, checkboxes de lote + botão <code>Aplicar N</code> e log ao vivo',
      'Aba <code>Fora da lista</code> com os 16 ajustes recusados pelo Prisma e seus graus de evidência (<code>Medido</code>, <code>Documentado</code>, <code>Relatos</code>, <code>Sem dados</code>)',
    ],
    render() {
      const tabsHtml = `
        <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
          <button class="btn sm" id="tw-defaults" title="Volta as opções Ver log e Restauração ao padrão." style="flex:none;">Padrões</button>
          <div class="tabs">
            ${['Auditoria', 'Perfis', 'Fora da lista']
              .map((lbl, i) => `<button class="tab-btn ${twSt.tab === i ? 'active' : ''}" data-twtab="${i}">${lbl}</button>`)
              .join('')}
          </div>
        </div>
      `;

      let bodyHtml = '';
      if (twSt.tab === 0) {
        bodyHtml = `
          <div class="card active-cyan" style="padding:14px 18px;display:flex;align-items:center;justify-content:space-between;gap:14px;flex-wrap:wrap;flex:none;">
            <div style="min-width:240px;flex:1;">
              <h2 class="card-title" style="margin-bottom:3px;">Resumo rápido da Auditoria</h2>
              <div style="font-size:12.5px;color:var(--text2);">A análise completa (PCIe, BIOS, SMART, boot, Kernel Pool, propostas e guias) agora fica em Diagnóstico.</div>
            </div>
            <div style="display:flex;gap:8px;flex-wrap:wrap;flex:none;">
              <button class="btn primary" id="tw-open-diag" style="flex:none;">Abrir Diagnóstico</button>
              <button class="btn" id="tw-recheck" style="flex:none;">Verificar de novo</button>
            </div>
          </div>
          <div class="card pane-scroll" style="flex:1;min-height:220px;padding:10px 12px;">
            <div class="pane-body" style="display:flex;flex-direction:column;gap:8px;">
              ${AUDIT_ITEMS.map(
                (it, i) => `
                  <div class="list-item" style="margin-bottom:0;background:${it.badge === 'ok' ? 'transparent' : 'var(--card2)'};border-color:${it.badge === 'rec' ? 'var(--rec-bd)' : it.badge === 'warn' ? 'var(--warn-bd)' : 'transparent'};cursor:default;">
                    <span class="badge ${it.badge}" style="flex:none;">${esc(it.level)}</span>
                    <div style="flex:1;min-width:0;">
                      <div style="font-size:13.5px;font-weight:600;">${esc(it.title)}</div>
                      <div style="font-size:12px;color:var(--muted);">${esc(it.detail)}</div>
                    </div>
                    ${it.btn ? `<button class="btn sm" data-audfix="${i}" style="flex:none;">${esc(it.btn)}</button>` : ''}
                  </div>
                `
              ).join('')}
            </div>
          </div>
        `;
      } else if (twSt.tab === 1) {
        const layersMeta = [
          { code: 'J', name: 'Jogo', hint: 'Verifica o que importa para jogar e tira ruído. Não promete FPS.' },
          { code: 'D', name: 'Desenvolvimento', hint: 'Preserva WSL e virtualização, e liga caminhos longos.' },
          { code: 'P', name: 'Privacidade', hint: 'Reduz o envio de dados até o limite do Pro.' },
        ];
        const rows = TWEAK_CATALOG.filter((t) => {
          const inLayer = [...t.base, ...t.opt].some((c) => twSt.layers.includes(c));
          const inJournal = twSt.appliedStatus[t.id] === 'on' || twSt.appliedStatus[t.id] === 'drifted';
          return inLayer || inJournal;
        });
        const selIds = rows.filter((t) => twSt.selected[t.id] && tweakStatusBadge(t).can).map((t) => t.id);
        const hasJournal = Object.values(twSt.appliedStatus).some((v) => v === 'on' || v === 'drifted');

        bodyHtml = `
          ${
            !twSt.elevated
              ? `<div class="warn-banner" style="margin-top:0;justify-content:space-between;flex-wrap:wrap;">
                  <span>Aplicar ajustes altera chaves do sistema e serviços: abra o Prisma como Administrador (UAC) para liberar o botão Aplicar.</span>
                  <button class="btn sm warn" id="tw-sim-admin" style="flex:none;">Simular como Admin</button>
                </div>`
              : ''
          }
          <div class="grid-3" style="flex:none;">
            ${layersMeta
              .map((l) => {
                const on = twSt.layers.includes(l.code);
                return `
                  <div class="card ${on ? 'active-cyan' : ''}" data-twlayer="${l.code}" style="padding:12px 14px;cursor:pointer;">
                    <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;margin-bottom:6px;">
                      <strong style="font-size:14px;">${esc(l.name)}</strong>
                      <span class="switch ${on ? 'on' : ''}"></span>
                    </div>
                    <div style="font-size:12px;color:var(--text2);line-height:1.4;">${esc(l.hint)}</div>
                  </div>
                `;
              })
              .join('')}
          </div>

          <div class="card pane-scroll" style="flex:1;min-height:180px;padding:10px 12px;">
            <div class="pane-body" style="display:flex;flex-direction:column;gap:6px;">
              ${rows
                .map((t) => {
                  const meta = tweakStatusBadge(t);
                  const checked = Boolean(twSt.selected[t.id]);
                  return `
                    <div class="list-item ${checked && meta.can ? 'active' : ''}" style="margin-bottom:0;cursor:default;">
                      ${
                        meta.can
                          ? chkHtml(`twc-${t.id}`, checked, '', `data-twchk="${t.id}"`)
                          : `<span style="width:18px;text-align:center;color:var(--ok);font-weight:700;flex:none;">✓</span>`
                      }
                      <div style="flex:1;min-width:0;">
                        <div style="font-size:13.5px;color:var(--text);">${esc(t.title)}</div>
                        <div style="font-size:12px;color:var(--muted);">${esc(t.note)}</div>
                      </div>
                      <span class="badge ${meta.cls}" style="flex:none;">${esc(meta.tag)}</span>
                      ${meta.hasUndo ? `<button class="btn sm" data-twundo="${t.id}" style="flex:none;">Desfazer</button>` : ''}
                    </div>
                  `;
                })
                .join('')}
            </div>
          </div>

          ${
            twSt.twLog
              ? `<div class="card" style="padding:10px 12px;flex:none;max-height:130px;overflow-y:auto;">
                  <div class="code-line" style="border:0;padding:2px 4px;white-space:pre-line;">${esc(twSt.logLines.join('\n'))}</div>
                </div>`
              : ''
          }

          <div class="card active-cyan" style="padding:12px 16px;display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap;flex:none;">
            <div style="font-size:12.5px;color:var(--text2);flex:1;min-width:200px;">${esc(twSt.runMsg)}</div>
            <div style="display:flex;align-items:center;gap:12px;flex-wrap:wrap;flex:none;">
              ${switchHtml('sw-tw-log', twSt.twLog, 'Ver log')}
              ${switchHtml('sw-tw-rp', twSt.twRestore, 'Restauração')}
              <button class="btn sm" id="tw-undo-all" ${hasJournal ? '' : 'disabled'} style="flex:none;">Desfazer tudo</button>
              <button class="btn primary" id="tw-apply" ${selIds.length && twSt.elevated ? '' : 'disabled'} style="flex:none;">Aplicar ${selIds.length}</button>
            </div>
          </div>
        `;
      } else {
        bodyHtml = `
          <div class="card pane-scroll" style="flex:1;min-height:240px;padding:14px 16px;">
            <div style="margin-bottom:10px;flex:none;">
              <h2 class="card-title">O que outros otimizadores fazem e o Prisma não</h2>
              <div class="card-sub">Cada item foi pesquisado. Menos ajustes aqui é uma decisão, não uma falta.</div>
            </div>
            <div class="pane-body" style="display:flex;flex-direction:column;gap:6px;">
              ${LEFT_OUT.map(
                ([name, why, grade]) => `
                  <div class="list-item" style="margin-bottom:0;cursor:default;">
                    <div style="flex:1;min-width:0;">
                      <div style="font-size:13.5px;font-weight:600;">${esc(name)}</div>
                      <div style="font-size:12px;color:var(--muted);">${esc(why)}</div>
                    </div>
                    <span class="badge ${grade === 'Medido' ? 'warn' : 'cyan'}" style="flex:none;">${esc(grade)}</span>
                  </div>
                `
              ).join('')}
            </div>
          </div>
        `;
      }

      const selCount = TWEAK_CATALOG.filter((t) => twSt.selected[t.id] && tweakStatusBadge(t).can).length;
      const modalHtml = twSt.confirmModal
        ? `
          <div class="modal-backdrop" id="tw-modal-bd" style="align-items:center;padding-top:0;">
            <div class="palette-modal" style="width:450px;padding:18px 20px;">
              <h3 style="margin:0 0 8px;font-size:16px;font-weight:600;">${twSt.confirmModal === 'apply' ? 'Aplicar estes ajustes?' : 'Desfazer tudo?'}</h3>
              <p style="margin:0 0 16px;font-size:13px;color:var(--text2);line-height:1.45;">
                ${
                  twSt.confirmModal === 'apply'
                    ? `${selCount} ajustes vão mudar o Windows. Tudo pode ser desfeito depois.`
                    : 'Todos os ajustes aplicados pelo Prisma voltam ao valor anterior, menos o que foi mudado depois.'
                }
              </p>
              <div style="display:flex;justify-content:flex-end;gap:8px;">
                <button class="btn sm" id="tw-modal-cancel">Cancelar</button>
                <button class="btn sm ${twSt.confirmModal === 'apply' ? 'primary' : 'warn'}" id="tw-modal-ok">Confirmar</button>
              </div>
            </div>
          </div>
        `
        : '';

      return `
        <div class="page-head" style="flex-wrap:wrap;">
          <div>
            <h1 class="page-title">Ajustes do Windows</h1>
            <p class="page-sub">Só o que tem efeito comprovado. Tudo pode ser desfeito.</p>
          </div>
          ${tabsHtml}
        </div>
        ${bodyHtml}
        ${modalHtml}
      `;
    },
    bind(el, ctx) {
      el.querySelectorAll('[data-twtab]').forEach((b) =>
        b.addEventListener('click', () => {
          twSt.tab = +b.dataset.twtab;
          ctx.rerender();
        })
      );
      el.querySelector('#tw-defaults')?.addEventListener('click', () => {
        twSt.twLog = false;
        twSt.twRestore = true;
        ctx.toast('Opções Ver log e Restauração restauradas ao padrão');
        ctx.rerender();
      });
      el.querySelector('#tw-open-diag')?.addEventListener('click', () => ctx.go('diag'));
      el.querySelector('#tw-recheck')?.addEventListener('click', () => {
        ctx.toast('Auditoria verificada');
        ctx.rerender();
      });
      el.querySelectorAll('[data-audfix]').forEach((b) =>
        b.addEventListener('click', () => {
          const item = AUDIT_ITEMS[+b.dataset.audfix];
          if (item?.go) ctx.go(item.go);
          else ctx.toast('Abrindo tela Isolamento de Núcleo do Windows');
        })
      );
      el.querySelector('#tw-sim-admin')?.addEventListener('click', () => {
        twSt.elevated = true;
        ctx.rerender();
      });
      el.querySelectorAll('[data-twlayer]').forEach((card) =>
        card.addEventListener('click', () => {
          const code = card.dataset.twlayer;
          if (twSt.layers.includes(code)) twSt.layers = twSt.layers.filter((x) => x !== code);
          else twSt.layers = [...twSt.layers, code];
          twSt.selected = {};
          TWEAK_CATALOG.forEach((t) => {
            if ([...t.base].some((c) => twSt.layers.includes(c))) twSt.selected[t.id] = true;
          });
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-twchk]').forEach((c) =>
        c.addEventListener('click', () => {
          const id = c.dataset.twchk;
          twSt.selected[id] = !twSt.selected[id];
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-twundo]').forEach((b) =>
        b.addEventListener('click', () => {
          twSt.appliedStatus[b.dataset.twundo] = 'off';
          ctx.toast('Ajuste revertido pelo diário');
          ctx.rerender();
        })
      );
      el.querySelector('#sw-tw-log')?.addEventListener('click', () => {
        twSt.twLog = !twSt.twLog;
        ctx.rerender();
      });
      el.querySelector('#sw-tw-rp')?.addEventListener('click', () => {
        twSt.twRestore = !twSt.twRestore;
        ctx.rerender();
      });
      el.querySelector('#tw-apply')?.addEventListener('click', () => {
        twSt.confirmModal = 'apply';
        ctx.rerender();
      });
      el.querySelector('#tw-undo-all')?.addEventListener('click', () => {
        twSt.confirmModal = 'undo-all';
        ctx.rerender();
      });
      el.querySelector('#tw-modal-cancel')?.addEventListener('click', () => {
        twSt.confirmModal = null;
        ctx.rerender();
      });
      el.querySelector('#tw-modal-bd')?.addEventListener('click', (e) => {
        if (e.target.id === 'tw-modal-bd') {
          twSt.confirmModal = null;
          ctx.rerender();
        }
      });
      el.querySelector('#tw-modal-ok')?.addEventListener('click', () => {
        if (twSt.confirmModal === 'apply') {
          Object.keys(twSt.selected).forEach((k) => {
            if (twSt.selected[k]) twSt.appliedStatus[k] = 'on';
          });
          twSt.twLog = true;
          twSt.runMsg = 'Ponto de restauração criado. Aplicado. Windows Update, Loja e Central de Segurança conferidos.';
          ctx.toast('Ajustes aplicados com sucesso');
        } else {
          Object.keys(twSt.appliedStatus).forEach((k) => {
            if (twSt.appliedStatus[k] === 'on' || twSt.appliedStatus[k] === 'drifted') twSt.appliedStatus[k] = 'off';
          });
          ctx.toast('Todos os ajustes do diário foram desfeitos');
        }
        twSt.confirmModal = null;
        ctx.rerender();
      });
    },
  };

  // ==================== DADOS REAIS: 4. FERRAMENTAS ====================
  const TOOLS_LIST = [
    { id: 'Repair', group: 'Reparar', title: 'Reparar o Windows', desc: 'Roda o DISM, que baixa o que estiver danificado, e depois o SFC, nessa ordem, como manda a Microsoft. Pode levar de 10 a 30 minutos e usa o disco do sistema.', writes: true, admin: true, time: '10–30 min' },
    { id: 'Crashes', group: 'Reparar', title: 'Histórico de falhas', desc: 'Reinícios inesperados, telas azuis e erros de hardware dos últimos 90 dias. Só leitura.', writes: false, admin: false, time: '< 2 s' },
    { id: 'WuReset', group: 'Reparar', title: 'Consertar o Windows Update', desc: 'Para os serviços, renomeia as pastas de cache sem apagá-las e religa tudo. Para quando as atualizações travam.', writes: true, admin: true, time: '~15 s' },
    { id: 'Copy', group: 'Disco', title: 'Copiar dados de um disco com defeito', desc: 'Primeiro passo em disco suspeito. Lê uma vez, pula o que estiver ruim e registra o que falhou. Só escreve no destino.', writes: false, admin: false, time: 'Variável' },
    { id: 'Chkdsk', group: 'Disco', title: 'Verificar disco', desc: 'O modo sem reparo só lê. Os modos que corrigem escrevem no disco e ficam bloqueados em disco suspeito.', writes: true, admin: true, time: '1 min – horas' },
    { id: 'Protect', group: 'Disco', title: 'Impedir verificação automática', desc: 'Evita que o Windows rode a verificação sozinho ao ligar num disco suspeito, até você copiar os dados.', writes: true, admin: true, time: '< 1 s' },
    { id: 'Unprotect', group: 'Disco', title: 'Voltar a verificação automática', desc: 'Desfaz o item anterior, em todos os discos.', writes: true, admin: true, time: '< 1 s' },
    { id: 'Retrim', group: 'Disco', title: 'Otimizar SSD (TRIM)', desc: 'Avisa o SSD sobre o espaço livre. Só para SSD saudável.', writes: true, admin: true, time: '< 5 s' },
    { id: 'Flush', group: 'Rede', title: 'Limpar cache de DNS', desc: 'Primeiro degrau quando sites não abrem. Não tem efeito colateral.', writes: false, admin: false, time: '< 1 s' },
    { id: 'NetReset', group: 'Rede', title: 'Refazer a pilha de rede', desc: 'Segundo degrau: Winsock e TCP/IP. Salva o estado atual antes. Pede reinício.', writes: true, admin: true, time: '~5 s' },
    { id: 'Dns', group: 'Rede', title: 'Trocar DNS', desc: 'Muda o servidor de nomes do adaptador. DNS criptografado se ativa em Configurações, Rede.', writes: true, admin: true, time: '< 2 s' },
    { id: 'Clean', group: 'Limpeza', title: 'Limpar arquivos do sistema', desc: 'Temporários, restos de atualização e relatórios. Não toca em Windows.old, Lixeira, Downloads nem shaders.', writes: true, admin: true, time: '1–3 min' },
    { id: 'Winget', group: 'Programas', title: 'Ver programas desatualizados', desc: 'Lista o que tem versão nova pelo winget.', writes: false, admin: false, time: '~5 s' },
    { id: 'WingetAll', group: 'Programas', title: 'Atualizar todos os programas', desc: 'Atualiza pelo winget, um por um, sem janelas.', writes: true, admin: true, time: '2–10 min' },
    { id: 'Store', group: 'Avançado', title: 'Analisar cache de atualizações', desc: 'Mostra quanto a pasta WinSxS ocupa de verdade e se vale limpar.', writes: false, admin: true, time: '~10 s' },
    { id: 'StoreClean', group: 'Avançado', title: 'Limpar cache de atualizações', desc: 'Roda a tarefa do próprio Windows, que preserva 30 dias de atualizações.', writes: true, admin: true, time: '2–5 min' },
    { id: 'Wake', group: 'Diagnóstico', title: 'O que acorda o PC', desc: 'Último despertar, estados de energia disponíveis e o que impede o sono.', writes: false, admin: false, time: '< 2 s' },
    { id: 'Drivers', group: 'Diagnóstico', title: 'Drivers com problema', desc: 'Lista dispositivos com erro. Só leitura.', writes: false, admin: false, time: '< 2 s' },
    { id: 'Support', group: 'Diagnóstico', title: 'Gerar pacote de suporte', desc: 'Salva relatório de vídeo, informações do sistema e histórico de falhas numa pasta.', writes: false, admin: true, time: '~20 s' },
    { id: 'Memory', group: 'Diagnóstico', title: 'Testar memória', desc: 'Abre o Diagnóstico de Memória do Windows, que reinicia o PC e testa antes de ligar.', writes: true, admin: true, time: 'Reinicia o PC' },
    { id: 'Memresult', group: 'Diagnóstico', title: 'Ver resultado do teste de memória', desc: 'Lê o último resultado. Sem registro não quer dizer aprovado.', writes: false, admin: false, time: '< 1 s' },
    { id: 'Hiber', group: 'Sistema', title: 'Ligar ou desligar hibernação', desc: 'Desligar libera o hiberfil.sys, mas pode afetar a Inicialização Rápida.', writes: true, admin: true, time: '< 1 s' },
    { id: 'Recovery', group: 'Sistema', title: 'Estado da recuperação', desc: 'Mostra se o ambiente de recuperação do Windows está ativo.', writes: false, admin: true, time: '< 1 s' },
    { id: 'Advanced', group: 'Sistema', title: 'Reiniciar em modo avançado', desc: 'Abre as opções de recuperação, inclusive Modo de Segurança. Reinicia agora.', writes: true, admin: true, time: 'Reinicia agora' },
    { id: 'Firmware', group: 'Sistema', title: 'Reiniciar na BIOS', desc: 'Reinicia direto na configuração da placa-mãe.', writes: true, admin: true, time: 'Reinicia agora' },
    { id: 'Panels', group: 'Sistema', title: 'Painéis do Windows', desc: 'Atalhos para ferramentas escondidas.', writes: false, admin: false, time: 'Imediato' },
  ];

  const PANELS = [
    'Confiabilidade',
    'Eventos',
    'Dispositivos',
    'Disco',
    'Inicialização',
    'Recursos',
    'Todas as opções',
  ];

  const DNS_OPTS = [
    'Automático do roteador',
    'Cloudflare (1.1.1.1 / 1.0.0.1)',
    'Google (8.8.8.8 / 8.8.4.4)',
    'Quad9 (9.9.9.9 / 149.112.112.112)',
  ];

  const CHK_MODES = [
    'Só verificar, sem reparar',
    'Reparar online (/scan)',
    'Corrigir (/f)',
    'Corrigir e ler a superfície (/r)',
  ];

  const TOOL_DRIVES = [
    { letter: 'C', ssd: true, suspect: false },
    { letter: 'D', ssd: true, suspect: false },
    { letter: 'F', ssd: false, suspect: true },
  ];

  const SAMPLE_OUTPUTS = {
    Repair: {
      lines: [
        'DISM: conferir e reparar a imagem',
        'Deployment Image Servicing and Management tool (10.0.26100.1)',
        '[==========================100.0%==========================]',
        'A operação de restauração foi concluída com êxito.',
        'SFC: conferir os arquivos do sistema',
        'Iniciando verificação de arquivos do sistema (100% concluído).',
        'A Proteção de Recursos do Windows encontrou arquivos corrompidos e os reparou com êxito.',
      ],
      verdict: { lvl: 'ok', text: 'Arquivos do sistema reparados pelo SFC e imagem conferida pelo DISM.' },
    },
    Crashes: {
      lines: [
        'Lendo o log do sistema (últimos 90 dias)',
        '2026-12-10 22:09:44  Tela azul (BugCheck 1001)',
        '2026-12-03 18:14:12  Desligamento inesperado (6008)',
        '2026-11-21 11:02:05  Erro de hardware (WHEA)',
      ],
      verdict: { lvl: 'accent', text: 'Horários em UTC. Vários itens no mesmo horário costumam ser a mesma queda.' },
    },
    Flush: {
      lines: [
        'Limpando cache de DNS (ipconfig /flushdns)',
        'Configuração de IP do Windows: Cache do Resolvedor de DNS liberado com êxito.',
      ],
      verdict: { lvl: 'ok', text: 'Cache de DNS limpo.' },
    },
    Wake: {
      lines: [
        'Último despertar: Contagem do Histórico de Ativação - 1',
        '  Tipo: Dispositivo — Intel(R) Ethernet Controller I225-V',
        'Estados disponíveis: Standby (S3) · Hibernar · Inicialização Rápida',
        'O que impede o sono: Nenhum bloqueio ativo.',
      ],
      verdict: { lvl: 'accent', text: 'Sem administrador, as duas últimas consultas podem falhar.' },
    },
  };

  const toolsSt = {
    selId: 'Repair',
    elevated: true,
    running: false,
    runningStep: 'SFC: conferir os arquivos do sistema',
    driveIdx: 0,
    chkMode: 0,
    chkAck: false,
    copySrc: 'F:\\Arquivos',
    copyDst: 'D:\\Backup_F',
    dnsIdx: 1,
    netIdx: 0,
    confirmRun: false,
    logs: {
      Repair: SAMPLE_OUTPUTS.Repair,
      Crashes: SAMPLE_OUTPUTS.Crashes,
      Flush: SAMPLE_OUTPUTS.Flush,
      Wake: SAMPLE_OUTPUTS.Wake,
    },
  };

  const screenTools = {
    id: 'tools',
    navPage: 'Tools',
    label: '4. Ferramentas',
    rustFile: 'src/pages/tools.rs + src/sys/tools.rs',
    states: [
      {
        id: 'repair-done',
        label: 'Reparar o Windows (concluído)',
        apply: () => {
          toolsSt.selId = 'Repair';
          toolsSt.elevated = true;
          toolsSt.running = false;
          toolsSt.driveIdx = 0;
          toolsSt.confirmRun = false;
        },
      },
      {
        id: 'running',
        label: 'Executando DISM/SFC ao vivo',
        apply: () => {
          toolsSt.selId = 'Repair';
          toolsSt.elevated = true;
          toolsSt.running = true;
          toolsSt.runningStep = 'SFC: conferir os arquivos do sistema (68%)';
          toolsSt.confirmRun = false;
        },
      },
      {
        id: 'chkdsk-suspect',
        label: 'Verificar disco (disco suspeito)',
        apply: () => {
          toolsSt.selId = 'Chkdsk';
          toolsSt.elevated = true;
          toolsSt.running = false;
          toolsSt.driveIdx = 2; // F: suspect
          toolsSt.chkMode = 3; // /r blocked
          toolsSt.chkAck = false;
          toolsSt.confirmRun = false;
        },
      },
      {
        id: 'dns-noadmin',
        label: 'Trocar DNS (sem Admin)',
        apply: () => {
          toolsSt.selId = 'Dns';
          toolsSt.elevated = false;
          toolsSt.running = false;
          toolsSt.dnsIdx = 1;
          toolsSt.netIdx = 0;
          toolsSt.confirmRun = false;
        },
      },
      {
        id: 'panels',
        label: 'Painéis do Windows (7 atalhos)',
        apply: () => {
          toolsSt.selId = 'Panels';
          toolsSt.elevated = true;
          toolsSt.running = false;
          toolsSt.confirmRun = false;
        },
      },
    ],
    audit: [
      'Todas as 26 ferramentas reais de <code>LIST</code> em 8 grupos (<code>Reparar</code>, <code>Disco</code>, <code>Rede</code>, <code>Limpeza</code>, <code>Programas</code>, <code>Avançado</code>, <code>Diagnóstico</code>, <code>Sistema</code>)',
      'Salvaguardas reais para discos suspeitos: bloqueio de <code>TRIM</code> em HDD ou disco suspeito, bloqueio de <code>chkdsk /r</code> em disco suspeito, caixa <code>Já copiei os dados e aceito o risco</code> para modos que escrevem, aviso em <code>Reparar o Windows</code> se C: suspeito',
      'Seletores específicos reais: pasta origem/destino com bloqueio de mesmo disco em <code>Copiar dados</code>, seletor de disco + modo em <code>Verificar disco</code>, seletor de provedor DNS + adaptador ativo em <code>Trocar DNS</code>',
      '7 botões reais em <code>Painéis do Windows</code> (<code>Confiabilidade</code>, <code>Eventos</code>, <code>Dispositivos</code>, <code>Disco</code>, <code>Inicialização</code>, <code>Recursos</code>, <code>Todas as opções</code>)',
      'Aviso de Administrador quando <code>elevate_needed(id) &amp;&amp; !elevated</code>, confirmação antes de ferramentas que alteram o sistema (<code>writes: true</code>)',
      'Saída ao vivo legível em português, etapa em execução, botões <code>Parar</code> / <code>Copiar saída</code> e barra de veredito colorida no rodapé (<code>Good</code> / <code>Warn</code> / <code>Risk</code> / <code>Neutral</code>)',
    ],
    render() {
      const it = TOOLS_LIST.find((x) => x.id === toolsSt.selId) || TOOLS_LIST[0];
      const drv = TOOL_DRIVES[toolsSt.driveIdx] || TOOL_DRIVES[0];
      const needAdmin = it.admin && !toolsSt.elevated;
      const needsDrive = it.id === 'Chkdsk' || it.id === 'Protect' || it.id === 'Retrim';

      let blocked = '';
      if (it.id === 'Retrim' && !drv.ssd) blocked = 'TRIM é só para SSD.';
      else if (it.id === 'Retrim' && drv.suspect) blocked = 'Bloqueado em disco suspeito.';
      else if (it.id === 'Chkdsk' && drv.suspect && toolsSt.chkMode >= 1) {
        if (toolsSt.chkMode === 3) blocked = 'O modo /r lê toda a superfície por muitas horas: bloqueado em disco suspeito.';
        else if (!toolsSt.chkAck) blocked = 'Confirme acima para liberar.';
      } else if (it.id === 'Copy') {
        if (!toolsSt.copySrc || !toolsSt.copyDst) blocked = 'Escolha origem e destino.';
        else if (toolsSt.copySrc[0].toUpperCase() === toolsSt.copyDst[0].toUpperCase()) blocked = 'O destino precisa estar em outro disco.';
      }

      const groups = [];
      let lastG = '';
      TOOLS_LIST.forEach((t) => {
        if (t.group !== lastG) {
          groups.push({ header: t.group });
          lastG = t.group;
        }
        groups.push({ item: t });
      });

      const runLog = toolsSt.logs[it.id] || null;
      const liveLines = toolsSt.running && it.id === 'Repair'
        ? SAMPLE_OUTPUTS.Repair.lines.slice(0, 5)
        : runLog
        ? runLog.lines
        : [];

      const extraControls = (() => {
        if (it.id === 'Panels') {
          return `
            <div class="grid-3" style="margin-top:8px;">
              ${PANELS.map((p) => `<button class="btn" data-tpanel="${esc(p)}" style="height:44px;justify-content:flex-start;">${esc(p)}</button>`).join('')}
            </div>
          `;
        }
        const parts = [];
        if (needsDrive) {
          parts.push(`
            <div style="display:flex;gap:10px;flex-wrap:wrap;">
              <div style="min-width:170px;">
                <select class="select" id="tool-drv">
                  ${TOOL_DRIVES.map((d, i) => `<option value="${i}" ${i === toolsSt.driveIdx ? 'selected' : ''}>Disco ${d.letter}:${d.suspect ? ' (suspeito)' : ''}</option>`).join('')}
                </select>
              </div>
              ${
                it.id === 'Chkdsk'
                  ? `<div style="min-width:260px;flex:1;">
                      <select class="select" id="tool-chkmode">
                        ${CHK_MODES.map((m, i) => `<option value="${i}" ${i === toolsSt.chkMode ? 'selected' : ''}>${esc(m)}</option>`).join('')}
                      </select>
                    </div>`
                  : ''
              }
            </div>
          `);
          if (drv.suspect) {
            parts.push(`<div class="warn-banner" style="margin-top:0;">Este disco está suspeito: copie os dados antes de qualquer reparo. Modos que escrevem podem piorar a perda.</div>`);
          }
          if (it.id === 'Chkdsk' && drv.suspect && toolsSt.chkMode >= 1) {
            parts.push(chkHtml('tool-chk-ack', toolsSt.chkAck, 'Já copiei os dados e aceito o risco'));
          }
        }
        if (it.id === 'Copy') {
          parts.push(`
            <div class="grid-2" style="gap:10px;">
              <div>
                <div style="font-size:12px;color:var(--muted);margin-bottom:4px;">De onde</div>
                <div class="search-box" style="cursor:pointer;" id="tool-pick-src"><span>${esc(toolsSt.copySrc)}</span></div>
              </div>
              <div>
                <div style="font-size:12px;color:var(--muted);margin-bottom:4px;">Para onde (outro disco)</div>
                <div class="search-box" style="cursor:pointer;" id="tool-pick-dst"><span>${esc(toolsSt.copyDst)}</span></div>
              </div>
            </div>
          `);
        }
        if (it.id === 'Dns') {
          parts.push(`
            <div class="grid-2" style="gap:10px;">
              <select class="select" id="tool-dns">
                ${DNS_OPTS.map((d, i) => `<option value="${i}" ${i === toolsSt.dnsIdx ? 'selected' : ''}>${esc(d)}</option>`).join('')}
              </select>
              <select class="select" id="tool-net">
                ${['Ethernet (Intel I225-V)', 'Wi-Fi 6E AX211'].map((n, i) => `<option value="${i}" ${i === toolsSt.netIdx ? 'selected' : ''}>${esc(n)}</option>`).join('')}
              </select>
            </div>
          `);
        }
        return parts.join('');
      })();

      const canRun = !toolsSt.running && !needAdmin && !blocked;
      const runLabel = toolsSt.running ? 'Rodando…' : needAdmin ? 'Pede administrador' : 'Executar';

      const confirmModal = toolsSt.confirmRun
        ? `
          <div class="modal-backdrop" id="tool-cf-bd" style="align-items:center;padding-top:0;">
            <div class="palette-modal" style="width:460px;padding:18px 20px;">
              <h3 style="margin:0 0 8px;font-size:16px;font-weight:600;">Executar esta ferramenta?</h3>
              <p style="margin:0 0 16px;font-size:13px;color:var(--text2);line-height:1.45;">
                <strong>${esc(it.title)}.</strong> ${esc(it.desc)}
              </p>
              <div style="display:flex;justify-content:flex-end;gap:8px;">
                <button class="btn sm" id="tool-cf-cancel">Cancelar</button>
                <button class="btn sm primary" id="tool-cf-go">Executar agora</button>
              </div>
            </div>
          </div>
        `
        : '';

      return `
        <div class="page-head">
          <div>
            <h1 class="page-title">Ferramentas</h1>
            <p class="page-sub">O que o Windows esconde em linha de comando, com resultado em português.</p>
          </div>
          <div class="head-actions">
            <button class="btn sm" id="tool-toggle-elev" style="flex:none;">${toolsSt.elevated ? 'Simular sem Admin' : 'Simular como Admin'}</button>
          </div>
        </div>

        <div class="master-detail">
          <div class="card pane-scroll" style="padding:8px 10px;">
            <div class="pane-body">
              ${groups
                .map((g) => {
                  if (g.header) {
                    return `<div style="font-size:11.5px;font-weight:600;color:var(--accent);padding:10px 8px 4px;text-transform:uppercase;letter-spacing:0.04em;">${esc(g.header)}</div>`;
                  }
                  const t = g.item;
                  const active = t.id === it.id;
                  return `
                    <div class="list-item ${active ? 'active' : ''}" data-tid="${t.id}" style="padding:7px 10px;">
                      <span style="flex:1;min-width:0;font-size:13px;font-weight:${active ? 600 : 400};overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">${esc(t.title)}</span>
                      ${t.admin ? `<span style="font-size:10px;color:var(--warn);flex:none;">ADM</span>` : ''}
                    </div>
                  `;
                })
                .join('')}
            </div>
          </div>

          <div class="card pane-scroll" style="padding:16px 18px;gap:12px;">
            <div style="display:flex;align-items:flex-start;justify-content:space-between;gap:10px;flex-wrap:wrap;flex:none;">
              <div style="min-width:200px;flex:1;">
                <h2 class="card-title" style="font-size:16px;margin-bottom:4px;">${esc(it.title)}</h2>
                <div style="font-size:13px;color:var(--text2);line-height:1.45;">${esc(it.desc)}</div>
              </div>
              <div style="display:flex;gap:6px;flex-wrap:wrap;flex:none;">
                <span class="badge cyan">${esc(it.group)}</span>
                <span class="badge">${esc(it.time)}</span>
                ${it.writes ? `<span class="badge warn">Altera sistema</span>` : `<span class="badge ok">Só leitura</span>`}
                ${it.admin ? `<span class="badge warn">Admin</span>` : ''}
              </div>
            </div>

            ${
              needAdmin
                ? `<div class="warn-banner" style="margin-top:0;">Esta ferramenta precisa de permissão de Administrador (UAC). Abra o Prisma como Administrador para executar.</div>`
                : ''
            }

            ${extraControls}

            ${
              it.id !== 'Panels'
                ? `
              <div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap;flex:none;">
                <button class="btn primary" id="tool-run" ${canRun ? '' : 'disabled'} style="min-width:170px;flex:none;">${esc(runLabel)}</button>
                ${toolsSt.running ? `<button class="btn danger" id="tool-stop" style="flex:none;">Parar</button>` : ''}
                ${liveLines.length ? `<button class="btn" id="tool-copy-out" style="flex:none;">Copiar saída</button>` : ''}
                ${blocked ? `<span style="font-size:12.5px;color:var(--warn);flex:1;min-width:180px;">${esc(blocked)}</span>` : ''}
              </div>

              <div style="flex:1;min-height:180px;background:var(--bg);border:1px solid var(--border);border-radius:10px;padding:12px;display:flex;flex-direction:column;gap:10px;overflow:hidden;">
                <div class="pane-body" style="font:12.5px/1.55 Consolas,'Cascadia Code',monospace;color:var(--text2);white-space:pre-line;">
                  ${liveLines.length ? esc(liveLines.join('\n')) : `<span style="font-family:var(--font);color:var(--muted);">O passo a passo aparece aqui.</span>`}
                </div>
                ${
                  toolsSt.running
                    ? `<div style="padding:8px 10px;border-radius:8px;background:var(--accent-bg);border:1px solid var(--accent-bd);color:var(--accent);font-size:13px;font-weight:600;flex:none;">
                        Em andamento: ${esc(toolsSt.runningStep)}
                      </div>`
                    : runLog?.verdict
                    ? `<div style="padding:9px 12px;border-radius:8px;background:var(--${runLog.verdict.lvl}-bg, var(--accent-bg));border:1px solid var(--${runLog.verdict.lvl}-bd, var(--accent-bd));color:var(--${runLog.verdict.lvl}, var(--accent));font-size:13px;font-weight:600;flex:none;">
                        ${esc(runLog.verdict.text)}
                      </div>`
                    : ''
                }
              </div>
            `
                : ''
            }
          </div>
        </div>

        ${confirmModal}
      `;
    },
    bind(el, ctx) {
      el.querySelector('#tool-toggle-elev')?.addEventListener('click', () => {
        toolsSt.elevated = !toolsSt.elevated;
        ctx.rerender();
      });
      el.querySelectorAll('[data-tid]').forEach((row) =>
        row.addEventListener('click', () => {
          toolsSt.selId = row.dataset.tid;
          toolsSt.running = false;
          toolsSt.chkAck = false;
          ctx.rerender();
        })
      );
      el.querySelector('#tool-drv')?.addEventListener('change', (e) => {
        toolsSt.driveIdx = +e.target.value;
        toolsSt.chkAck = false;
        ctx.rerender();
      });
      el.querySelector('#tool-chkmode')?.addEventListener('change', (e) => {
        toolsSt.chkMode = +e.target.value;
        toolsSt.chkAck = false;
        ctx.rerender();
      });
      el.querySelector('#tool-chk-ack')?.addEventListener('click', () => {
        toolsSt.chkAck = !toolsSt.chkAck;
        ctx.rerender();
      });
      el.querySelector('#tool-dns')?.addEventListener('change', (e) => {
        toolsSt.dnsIdx = +e.target.value;
      });
      el.querySelector('#tool-net')?.addEventListener('change', (e) => {
        toolsSt.netIdx = +e.target.value;
      });
      el.querySelector('#tool-pick-src')?.addEventListener('click', () => {
        toolsSt.copySrc = toolsSt.copySrc === 'F:\\Arquivos' ? 'F:\\Fotos' : 'F:\\Arquivos';
        ctx.rerender();
      });
      el.querySelector('#tool-pick-dst')?.addEventListener('click', () => {
        toolsSt.copyDst = toolsSt.copyDst === 'D:\\Backup_F' ? 'F:\\DestinoInvalido' : 'D:\\Backup_F';
        ctx.rerender();
      });
      el.querySelectorAll('[data-tpanel]').forEach((b) =>
        b.addEventListener('click', () => ctx.toast(`Abrindo painel do Windows: ${b.dataset.tpanel}`))
      );

      const execTool = () => {
        const it = TOOLS_LIST.find((x) => x.id === toolsSt.selId) || TOOLS_LIST[0];
        if (!toolsSt.logs[it.id]) {
          toolsSt.logs[it.id] = {
            lines: [`Iniciando: ${it.title}`, 'Executando comando do Windows com saída traduzida…', 'Concluído sem erros.'],
            verdict: { lvl: 'ok', text: `${it.title}: operação concluída.` },
          };
        }
        toolsSt.running = false;
        ctx.toast(`${it.title} concluída`);
        ctx.rerender();
      };

      el.querySelector('#tool-run')?.addEventListener('click', () => {
        const it = TOOLS_LIST.find((x) => x.id === toolsSt.selId) || TOOLS_LIST[0];
        if (it.writes) {
          toolsSt.confirmRun = true;
          ctx.rerender();
        } else {
          execTool();
        }
      });
      el.querySelector('#tool-stop')?.addEventListener('click', () => {
        toolsSt.running = false;
        ctx.toast('Execução interrompida');
        ctx.rerender();
      });
      el.querySelector('#tool-copy-out')?.addEventListener('click', () => {
        ctx.toast('Saída copiada para a área de transferência');
      });
      el.querySelector('#tool-cf-cancel')?.addEventListener('click', () => {
        toolsSt.confirmRun = false;
        ctx.rerender();
      });
      el.querySelector('#tool-cf-bd')?.addEventListener('click', (e) => {
        if (e.target.id === 'tool-cf-bd') {
          toolsSt.confirmRun = false;
          ctx.rerender();
        }
      });
      el.querySelector('#tool-cf-go')?.addEventListener('click', () => {
        toolsSt.confirmRun = false;
        execTool();
      });
    },
  };

  return {
    screens: [screenSearch, screenDiag, screenTweaks, screenTools],
  };
})();

// Motor compartilhado do Estúdio de Mockups Fiéis do Prisma 3.0
// Mantém a barra lateral real (5 grupos dobráveis + Início fixo), barra de título real,
// paleta Ctrl+K funcional e controle de aprovação 1 a 1 por tela (localStorage).

(() => {
  const STORAGE_KEY = 'prisma_mockups_approvals_v1';

  window.PRISMA_LOGO_SVG = (size = 22) => `
    <svg width="${size}" height="${size}" viewBox="0 0 24 24" fill="none" style="flex:none;" aria-hidden="true">
      <line x1="2" y1="13" x2="7.5" y2="11.5" stroke="#eef1f7" stroke-width="1.6" stroke-linecap="round"/>
      <polygon points="12,3.5 19.2,18.2 4.8,18.2" fill="rgba(114,198,255,0.12)" stroke="#8cd3ff" stroke-width="1.5" stroke-linejoin="round"/>
      <line x1="15.8" y1="10.2" x2="22" y2="8.2" stroke="#72c6ff" stroke-width="1.5" stroke-linecap="round"/>
      <line x1="16.5" y1="12.2" x2="22" y2="12.2" stroke="#56e39f" stroke-width="1.5" stroke-linecap="round"/>
      <line x1="17.2" y1="14.2" x2="22" y2="16.2" stroke="#ffb469" stroke-width="1.5" stroke-linecap="round"/>
    </svg>`;

  const ICO = {
    home: '<path d="M3 11L12 3.5L21 11M5.5 9.5V20H18.5V9.5M10 20V14H14V20"/>',
    mon: '<path d="M3 12H7L10 20L14 4L17 12H21"/>',
    perf: '<path d="M4 18V10M9 18V6M14 18V12M19 18V8"/>',
    disk: '<rect x="3" y="5" width="18" height="14" rx="2"/><circle cx="8" cy="12" r="1.5"/><path d="M13 12H18"/>',
    map: '<rect x="3" y="4" width="8" height="7" rx="1"/><rect x="13" y="4" width="8" height="16" rx="1"/><rect x="3" y="13" width="8" height="7" rx="1"/>',
    boot: '<path d="M12 3V12M7.5 6.5A7 7 0 1 0 16.5 6.5"/>',
    svc: '<circle cx="12" cy="12" r="3"/><path d="M12 3V6M12 18V21M3 12H6M18 12H21M5.6 5.6L7.8 7.8M16.2 16.2L18.4 18.4M18.4 5.6L16.2 7.8M7.8 16.2L5.6 18.4"/>',
    del: '<path d="M4 7H20M9 7V4H15V7M6 7L7 20H17L18 7"/>',
    find: '<circle cx="10.5" cy="10.5" r="6"/><path d="M15 15L20 20"/>',
    diag: '<path d="M12 3L4 7V12C4 16.8 7.4 20 12 21C16.6 20 20 16.8 20 12V7L12 3Z"/><path d="M9 12L11 14L15 10"/>',
    tw: '<path d="M4 7H20M4 17H20"/><circle cx="9" cy="7" r="2.2" fill="#13171f"/><circle cx="15" cy="17" r="2.2" fill="#13171f"/>',
    tool: '<path d="M14.5 6.5L17.5 9.5L8 19H5V16L14.5 6.5Z"/>',
    copy: '<rect x="8" y="8" width="11" height="12" rx="2"/><path d="M5 16V5A1 1 0 0 1 6 4H15"/>',
    cloud: '<path d="M6.5 18H17.5A4 4 0 0 0 18 10.1A5.5 5.5 0 0 0 7.2 8.7A4 4 0 0 0 6.5 18Z"/>',
    upd: '<path d="M12 4V14M8 10L12 14L16 10M5 19H19"/>',
    opt: '<path d="M13 3L5 14H11L10 21L18 10H12L13 3Z"/>',
    pow: '<path d="M13 2L4 13H11L10 22L20 10H13L13 2Z"/>',
    lib: '<rect x="3" y="6" width="18" height="12" rx="3"/><path d="M7 12H11M9 10V14"/><circle cx="15.5" cy="11" r="1"/><circle cx="17.5" cy="13" r="1"/>',
    meter: '<path d="M4 16A8 8 0 1 1 20 16"/><path d="M12 14L16 9"/>',
    win: '<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M3 9H21"/>',
    hdr: '<circle cx="12" cy="12" r="4"/><path d="M12 2V5M12 19V22M2 12H5M19 12H22"/>',
    gpu: '<rect x="3" y="6" width="18" height="12" rx="2"/><circle cx="9" cy="12" r="2.5"/><circle cx="15.5" cy="12" r="2.5"/>',
    cap: '<rect x="3" y="6" width="18" height="13" rx="2"/><circle cx="12" cy="12.5" r="3"/>',
    share: '<circle cx="6" cy="12" r="2.5"/><circle cx="18" cy="6" r="2.5"/><circle cx="18" cy="18" r="2.5"/><path d="M8.3 10.9L15.7 7.1M8.3 13.1L15.7 16.9"/>',
    shader: '<polygon points="12,3 21,19 3,19"/>',
    vol: '<path d="M4 9H8L13 5V19L8 15H4V9Z"/><path d="M16.5 8.5A5 5 0 0 1 16.5 15.5"/>',
    pad: '<rect x="3" y="7" width="18" height="10" rx="4"/><path d="M7 12H10M8.5 10.5V13.5"/><circle cx="15.5" cy="11" r="1"/><circle cx="17.5" cy="13" r="1"/>',
    keys: '<rect x="3" y="6" width="18" height="12" rx="2"/><path d="M7 10H9M11 10H13M15 10H17M8 14H16"/>',
    bell: '<path d="M6 16H18L16.5 13V9.5A4.5 4.5 0 0 0 7.5 9.5V13L6 16Z"/><path d="M10 18.5A2 2 0 0 0 14 18.5"/>',
    wid: '<rect x="3" y="7" width="18" height="10" rx="5"/><circle cx="8" cy="12" r="1.5"/><path d="M12 12H17"/>',
    adj: '<circle cx="12" cy="12" r="3"/><path d="M4 12H7M17 12H20M12 4V7M12 17V20"/>',
    help: '<circle cx="12" cy="12" r="9"/><path d="M9.5 9.5A2.5 2.5 0 1 1 13.5 11.5C12.5 12.2 12 12.8 12 14"/><circle cx="12" cy="17" r="0.8"/>',
    bug: '<circle cx="12" cy="13" r="4"/><path d="M12 9V6M8 11L5 9M16 11L19 9M8 15L5 17M16 15L19 17"/>',
  };

  const svgIcon = (name, size = 16) =>
    `<svg width="${size}" height="${size}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round">${ICO[name] || ICO.adj}</svg>`;

  // Os 5 grupos e 30 itens reais exatamente na ordem de `NAV` (`src/pages/mod.rs:425`)
  const NAV_GROUPS = [
    {
      name: 'Sistema',
      items: [
        { page: 'Monitor', label: 'Monitor', ico: 'mon', screenId: 'monitor', sub: 'Programas abertos, uso do PC e fechar o que travou.' },
        { page: 'Performance', label: 'Desempenho', ico: 'perf', screenId: 'perf', sub: 'Gráficos de processador, placa de vídeo, memória, discos e rede.' },
        { page: 'Storage', label: 'Discos e redes', ico: 'disk', screenId: 'storage', sub: 'Tudo que está ligado no PC, em tempo real.' },
        { page: 'Analyze', label: 'Espaço em disco', ico: 'map', screenId: 'analyze', sub: 'O que ocupa espaço em cada disco, pasta por pasta.' },
        { page: 'Startup', label: 'Inicialização', ico: 'boot', screenId: 'startup', sub: 'Programas que abrem com o Windows, para ligar ou desligar.' },
        { page: 'Services', label: 'Serviços', ico: 'svc', screenId: 'services', sub: 'Serviços do Windows, com o que cada um faz.' },
        { page: 'Uninstall', label: 'Desinstalar', ico: 'del', screenId: 'uninstall', sub: 'Remove programas e as sobras que eles deixam.' },
      ],
    },
    {
      name: 'Manutenção',
      items: [
        { page: 'Search', label: 'Pesquisar', ico: 'find', screenId: 'search', sub: 'Acha arquivos e pastas pelo nome em todos os discos.' },
        { page: 'Diag', label: 'Diagnóstico', ico: 'diag', screenId: 'diag', kw: 'stutter dpc mpo hpet shader cache', sub: 'Varredura determinística de hardware, discos, boot, memória, GPU e energia.' },
        { page: 'Tweaks', label: 'Ajustes do Windows', ico: 'tw', screenId: 'tweaks', sub: 'Só o que tem efeito comprovado. Tudo pode ser desfeito.' },
        { page: 'Tools', label: 'Ferramentas', ico: 'tool', screenId: 'tools', sub: 'O que o Windows esconde em linha de comando, em português.' },
        { page: 'Copies', label: 'Cópias', ico: 'copy', screenId: 'copies', sub: 'Cópias com pausa e conferência, e listas agendadas.' },
        { page: 'Backup', label: 'Backup', ico: 'cloud', screenId: 'backup', sub: 'Envia as pastas e arquivos escolhidos para o seu Google Drive.' },
        { page: 'Updates', label: 'Atualizações', ico: 'upd', screenId: 'updates', sub: 'Avisa quando sai driver da NVIDIA ou atualização do Windows.' },
        { page: 'Optimize', label: 'Otimizar', ico: 'opt', screenId: 'optimize', kw: 'ram memoria limpar', sub: 'Fecha programas parados antes de jogar. Nada fecha sem confirmar.' },
        { page: 'Energy', label: 'Energia', ico: 'pow', screenId: 'energy', kw: 'prisma jogo repouso epp boost x3d s0ix', sub: 'Troca o plano de energia sozinho entre repouso, carga alta e jogo.' },
      ],
    },
    {
      name: 'Jogos e tela',
      items: [
        { page: 'Games', label: 'Jogos', ico: 'lib', screenId: 'games', kw: 'framepacing engine unreal ue4 ue5 unity dxvk gplasync cpusets', sub: 'Os ajustes de cada jogo num lugar só: medidor, HDR, som, controle, shader e driver.' },
        { page: 'Meter', label: 'Medidor', ico: 'meter', screenId: 'meter', kw: 'framepacing fps stutter engasgo radar reflex swapchain limitador', sub: 'Leitor de performance, limitador de FPS e HDR automático por jogo.' },
        { page: 'Fullscreen', label: 'Fullscreenizer', ico: 'win', screenId: 'fullscreen', sub: 'Deixa a janela em foco em tela cheia sem bordas.' },
        { page: 'Hdr', label: 'HDR', ico: 'hdr', screenId: 'hdr', sub: 'O que a tela, o perfil e o Windows informam, e a calibração própria.' },
        { page: 'Nvidia', label: 'Driver NVIDIA', ico: 'gpu', screenId: 'nvidia', kw: 'vrr lfc oled flicker shader cache drs gsync', sub: 'Ajustes do driver da NVIDIA para cada jogo.' },
        { page: 'Capture', label: 'Captura', ico: 'cap', screenId: 'capture', sub: 'Fotos, gravação da tela e replay dos últimos segundos.' },
        { page: 'Share', label: 'Compartilhar tela', ico: 'share', screenId: 'share', sub: 'Acesso remoto e co-op pela internet, sem conta.' },
        { page: 'Shaders', label: 'Shaders', ico: 'shader', screenId: 'shaders', kw: 'crt scanline slangp retroarch filtro', sub: 'Filtros do RetroArch por cima de qualquer jogo.' },
      ],
    },
    {
      name: 'Entrada e som',
      items: [
        { page: 'Volume', label: 'Som', ico: 'vol', screenId: 'volume', kw: 'equalizador eq apo 7.1 canal audio', sub: 'Volume, aparelhos e equalizador de cada saída e programa.' },
        { page: 'Controllers', label: 'Controles', ico: 'pad', screenId: 'controllers', kw: 'gamepad controle macro radial hidhide', sub: 'Botões, macros, menu radial e teclado na tela para controles.' },
        { page: 'Shortcuts', label: 'Atalhos', ico: 'keys', screenId: 'shortcuts', kw: 'tecla global abrir programa', sub: 'Atalhos globais para abrir programas e funções do Prisma.' },
      ],
    },
    {
      name: 'Prisma',
      items: [
        { page: 'Reminders', label: 'Lembretes', ico: 'bell', screenId: 'reminders', kw: 'alerta agenda telegram soneca', sub: 'Alertas agendados com som, prioridade, gatilhos e Telegram.' },
        { page: 'Widget', label: 'Widget', ico: 'wid', screenId: 'widget', kw: 'barra overlay telemetria fps vrr hdr', sub: 'Uso, temperatura, plano de energia, HDR e VRR por cima de tudo.' },
        { page: 'Adjust', label: 'Configurações', ico: 'adj', screenId: 'adjust', kw: 'idioma admin inicio tema tarefa', sub: 'Início com o Windows, permissões, idioma e funções.' },
      ],
    },
  ];

  const batch = window.PRISMA_BATCH1;
  const BATCHES = [
    { id: 'b1', name: 'Lote 1', fullName: 'Lote 1 · Núcleo & Energia', preApproved: true, screens: batch.screens },
  ];
  const b2Screens = [
    ...(window.PRISMA_BATCH2A?.screens || []),
    ...(window.PRISMA_BATCH2B?.screens || []),
  ];
  if (b2Screens.length) {
    BATCHES.push({ id: 'b2', name: 'Lote 2', fullName: 'Lote 2 · Jogos e tela', preApproved: true, screens: b2Screens });
  }
  const b3Screens = [
    ...(window.PRISMA_BATCH3A?.screens || []),
    ...(window.PRISMA_BATCH3B?.screens || []),
  ];
  if (b3Screens.length) {
    BATCHES.push({ id: 'b3', name: 'Lote 3', fullName: 'Lote 3 · Sistema', preApproved: true, screens: b3Screens });
  }
  const b4Screens = [
    ...(window.PRISMA_BATCH4A?.screens || []),
    ...(window.PRISMA_BATCH4B?.screens || []),
  ];
  if (b4Screens.length) {
    BATCHES.push({ id: 'b4', name: 'Lote 4', fullName: 'Lote 4 · Manutenção', preApproved: true, screens: b4Screens });
  }
  const b5Screens = [
    ...(window.PRISMA_BATCH5A?.screens || []),
    ...(window.PRISMA_BATCH5B?.screens || []),
  ];
  if (b5Screens.length) {
    BATCHES.push({ id: 'b5', name: 'Lote 5 · Entrada, Som & Prisma', fullName: 'Lote 5 · Entrada, Som & Prisma', screens: b5Screens });
  }
  const allScreens = BATCHES.flatMap((b) => b.screens);
  const batchOfScreen = (id) => BATCHES.find((b) => b.screens.some((s) => s.id === id)) || BATCHES[BATCHES.length - 1];

  function loadApprovals() {
    let saved = {};
    try { saved = JSON.parse(localStorage.getItem(STORAGE_KEY) || '{}'); } catch {}
    // Marca Lotes 1, 2, 3 e 4 como aprovados (decisão confirmada pela usuária) se ainda não editados localmente.
    for (const id of [...batch.screens.map((s) => s.id), ...b2Screens.map((s) => s.id), ...b3Screens.map((s) => s.id), ...b4Screens.map((s) => s.id)]) {
      if (!saved[id]) saved[id] = { status: 'ok', note: '' };
    }
    return saved;
  }
  function saveApprovals(obj) {
    try { localStorage.setItem(STORAGE_KEY, JSON.stringify(obj)); } catch {}
  }

  const defaultBatch = BATCHES[BATCHES.length - 1];
  const ctx = {
    batchId: defaultBatch.id,
    screenId: defaultBatch.screens[0].id,
    stateIdx: 0,
    compact: false,
    folded: [true, true, true, false, false],
    paletteOpen: false,
    paletteQuery: '',
    paletteSel: 0,
    auditOpen: false,
    approvals: loadApprovals(),
    go(id) {
      const target = allScreens.find((s) => s.id === id);
      if (!target) return;
      ctx.batchId = batchOfScreen(id).id;
      ctx.screenId = id;
      ctx.stateIdx = 0;
      if (target.states[0]) target.states[0].apply(ctx);
      renderAll();
    },
    goBatch(bid) {
      const b = BATCHES.find((x) => x.id === bid);
      if (!b || !b.screens.length) return;
      ctx.go(b.screens[0].id);
    },
    rerender() { renderAll(); },
    rerenderKeepFocus(sel) {
      const active = document.querySelector(sel);
      const pos = active ? active.selectionStart : null;
      renderAll();
      const next = document.querySelector(sel);
      if (next) {
        next.focus();
        if (pos !== null && next.setSelectionRange) next.setSelectionRange(pos, pos);
      }
    },
    toast(msg) {
      const el = document.getElementById('toast');
      el.textContent = msg;
      el.classList.add('show');
      clearTimeout(ctx._tt);
      ctx._tt = setTimeout(() => el.classList.remove('show'), 2200);
    },
  };

  function currentBatch() {
    return BATCHES.find((b) => b.id === ctx.batchId) || BATCHES[BATCHES.length - 1];
  }

  function currentScreen() {
    return allScreens.find((s) => s.id === ctx.screenId) || currentBatch().screens[0];
  }

  function foldText(s) {
    return String(s || '').normalize('NFD').replace(/[\u0300-\u036f]/g, '').toLowerCase();
  }

  function paletteEntries() {
    const out = [
      { title: 'Início', sub: 'Central do Prisma com telemetria e ações rápidas.', tag: 'Hub', tagCls: 'cyan', ico: 'home', kw: 'home central hub', action: () => ctx.go('home') },
    ];
    for (const g of NAV_GROUPS) {
      for (const it of g.items) {
        out.push({
          title: it.label,
          sub: it.sub,
          tag: g.name,
          tagCls: g.name === 'Jogos e tela' ? 'violet' : '',
          ico: it.ico,
          kw: it.kw || '',
          action: () => it.screenId ? ctx.go(it.screenId) : ctx.toast(`${it.label} entra no próximo lote de mockups`),
        });
      }
    }
    out.push(
      { title: 'Guia e tutorial', sub: 'Manual completo de todas as funções do Prisma.', tag: 'Ajuda', tagCls: '', ico: 'help', kw: 'ajuda manual', action: () => ctx.go('guide') },
      { title: 'Reportar bug', sub: 'Enviar relatório de problema com detalhes técnicos.', tag: 'Ajuda', tagCls: '', ico: 'bug', kw: 'erro issue', action: () => ctx.go('report') },
      { title: 'Novidades', sub: 'Histórico de versões e melhorias do Prisma.', tag: 'Prisma', tagCls: '', ico: 'upd', kw: 'changelog release versao', action: () => ctx.go('news') },
      { title: 'Boas-vindas e seletor', sub: 'Configuração inicial do Prisma e seletor de programas.', tag: 'Prisma', tagCls: '', ico: 'home', kw: 'welcome onboarding picker', action: () => ctx.go('welcome') },
      { title: 'Otimizar agora', sub: 'Abrir lista de programas parados para liberar memória.', tag: 'Ação', tagCls: 'ok', ico: 'opt', kw: 'ram memoria limpar', action: () => ctx.go('optimize') },
      { title: 'Alternar troca automática de energia', sub: 'Liga ou desliga a troca entre repouso e modo jogo.', tag: 'Ação', tagCls: 'ok', ico: 'pow', kw: 'energia plano repouso jogo', action: () => { batch.state.powerAuto = !batch.state.powerAuto; ctx.toast('Troca automática alternada'); } },
      { title: 'Mostrar ou esconder o Widget', sub: 'Alterna a barra de telemetria por cima das telas.', tag: 'Ação', tagCls: 'ok', ico: 'wid', kw: 'barra overlay widget', action: () => { batch.state.homeToggles.widget = !batch.state.homeToggles.widget; ctx.toast('Widget alternado'); } },
      { title: 'Alternar barra lateral compacta', sub: 'Alterna entre barra completa com nomes ou só ícones.', tag: 'Visual', tagCls: '', ico: 'adj', kw: 'menu sidebar compacto icones', action: () => { ctx.compact = !ctx.compact; } },
    );
    const q = foldText(ctx.paletteQuery).trim();
    if (!q) return out;
    return out.filter((e) => foldText(`${e.title} ${e.sub} ${e.tag} ${e.kw}`).includes(q));
  }

  function renderStudioBars() {
    const curB = currentBatch();
    const scr = currentScreen();
    const btabs = document.getElementById('batch-tabs');
    btabs.innerHTML = BATCHES.map((b) => {
      const done = b.screens.every((s) => ctx.approvals[s.id]?.status === 'ok');
      return `<button class="batch-tab ${b.id === curB.id ? 'active' : ''} ${done ? 'done' : ''}" data-bid="${b.id}">
        ${done ? '✓ ' : ''}${b.name}
      </button>`;
    }).join('');
    btabs.querySelectorAll('[data-bid]').forEach((b) => b.addEventListener('click', () => ctx.goBatch(b.dataset.bid)));

    const pills = document.getElementById('screen-pills');
    pills.innerHTML = curB.screens.map((s) => {
      const ap = ctx.approvals[s.id];
      const stCls = ap?.status === 'ok' ? 'st-ok' : ap?.status === 'fix' ? 'st-fix' : '';
      return `<button class="screen-pill ${s.id === scr.id ? 'active' : ''} ${stCls}" data-scr="${s.id}">
        <span class="st-dot"></span>${s.label}
      </button>`;
    }).join('');
    pills.querySelectorAll('[data-scr]').forEach((b) => b.addEventListener('click', () => ctx.go(b.dataset.scr)));

    const okCount = curB.screens.filter((s) => ctx.approvals[s.id]?.status === 'ok').length;
    document.getElementById('studio-progress').textContent = `${okCount} / ${curB.screens.length} aprovadas`;

    const chips = document.getElementById('state-chips');
    chips.innerHTML = `<span class="state-label">Estados reais:</span>` + scr.states.map((st, i) => `
      <button class="state-chip ${i === ctx.stateIdx ? 'active' : ''}" data-st="${i}">${st.label}</button>
    `).join('');
    chips.querySelectorAll('[data-st]').forEach((b) => b.addEventListener('click', () => {
      ctx.stateIdx = +b.dataset.st;
      scr.states[ctx.stateIdx].apply(ctx);
      renderAll();
    }));

    const noteEl = document.getElementById('screen-note');
    noteEl.value = ctx.approvals[scr.id]?.note || '';

    const drawer = document.getElementById('audit-drawer');
    drawer.classList.toggle('open', ctx.auditOpen);
    const auditHtml = (scr.audit || []).map((a) => {
      if (typeof a === 'string') return `<li>${a}</li>`;
      const items = (a.items || []).map((it) => `<li>${it}</li>`).join('');
      return `<li><strong>${a.area || ''}</strong>${items ? `<ul>${items}</ul>` : ''}</li>`;
    }).join('');
    drawer.innerHTML = `
      <div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:8px;">
        <h4>100% das funções mapeadas · ${scr.label}</h4>
        <button class="btn sm" id="close-audit" style="height:24px;padding:0 8px;">×</button>
      </div>
      <div style="font-size:11.5px;color:var(--muted);margin-bottom:8px;">Origem real: <code>${scr.rustFile || scr.source || ''}</code></div>
      <ul>${auditHtml}</ul>
    `;
    drawer.querySelector('#close-audit')?.addEventListener('click', () => { ctx.auditOpen = false; renderStudioBars(); });
  }

  function renderTitlebar() {
    const plan = batch.plans.find((p) => p.id === batch.activePlanId()) || batch.plans[0];
    const auto = batch.state.powerAuto;
    const mode = batch.state.powerMode;
    const stCls = !auto ? 'fixed' : mode === 'game' ? 'game' : mode === 'load' ? 'load' : '';
    const stText = !auto ? (batch.state.planFixed ? 'Plano fixo' : 'Troca desligada') : mode === 'game' ? 'Modo jogo ativo' : mode === 'load' ? 'Carga alta' : 'Repouso';

    const tb = document.getElementById('titlebar');
    tb.innerHTML = `
      <div class="tb-left">
        <span class="brand">${window.PRISMA_LOGO_SVG(22)}<span>Prisma</span></span>
        <button class="tb-icon-btn kofi" title="Apoiar o Prisma no Ko-fi" data-toast="Abre link do Ko-fi">♥</button>
        <button class="tb-icon-btn" id="tb-guide" title="Guia e tutorial">${svgIcon('help', 16)}</button>
        <button class="tb-icon-btn" id="tb-report" title="Reportar bug">${svgIcon('bug', 16)}</button>
        <div class="tb-search" id="tb-open-pal" title="Abrir busca rápida de funções e ações (Ctrl+K)">
          ${svgIcon('find', 14)}
          <span>Buscar função…</span>
          <span class="kbd">Ctrl+K</span>
        </div>
      </div>
      <div class="tb-right">
        <div class="power-pill" id="tb-power-pill" title="${auto ? 'Troca automática ligada. Clique para deixar o plano fixo.' : 'Troca automática desligada. Clique para ligar.'}">
          <span class="power-dot ${stCls}"></span>
          <span class="p-name">${plan.name}</span>
          <span class="p-st ${stCls}">${stText}</span>
        </div>
        <button class="win-btn" id="tb-compact" title="${ctx.compact ? 'Menu completo, com os nomes' : 'Menu compacto, só com ícones'}">
          <svg width="16" height="14" viewBox="0 0 16 14" fill="none" stroke="currentColor" stroke-width="1.3">
            <rect x="1" y="1" width="14" height="12" rx="2"/>
            <line x1="${ctx.compact ? 7 : 4.5}" y1="1" x2="${ctx.compact ? 7 : 4.5}" y2="13"/>
          </svg>
        </button>
        <button class="win-btn" title="Minimizar">—</button>
        <button class="win-btn" title="Maximizar">□</button>
        <button class="win-btn close" title="Fechar para a bandeja">✕</button>
      </div>
    `;
    tb.querySelector('#tb-guide')?.addEventListener('click', () => ctx.go('guide'));
    tb.querySelector('#tb-report')?.addEventListener('click', () => ctx.go('report'));
    tb.querySelector('#tb-open-pal').addEventListener('click', () => {
      ctx.paletteOpen = true;
      ctx.paletteSel = 0;
      renderAll();
      document.getElementById('pal-input')?.focus();
    });
    tb.querySelector('#tb-power-pill').addEventListener('click', () => {
      batch.state.powerAuto = !batch.state.powerAuto;
      renderAll();
    });
    tb.querySelector('#tb-compact').addEventListener('click', () => {
      ctx.compact = !ctx.compact;
      renderAll();
    });
  }

  function renderSidebar() {
    const scr = currentScreen();
    const activePage = scr.navPage;
    const sb = document.getElementById('sidebar');
    sb.classList.toggle('compact', ctx.compact);

    const activeGroup = NAV_GROUPS.findIndex((g) => g.items.some((i) => i.page === activePage));
    const isHome = activePage === 'Home';

    sb.innerHTML = `
      <div class="nav-home ${isHome ? 'active' : ''}" id="sb-home" title="Início">
        ${svgIcon('home', ctx.compact ? 20 : 17)}
        <span class="lbl">Início</span>
      </div>
      <div class="nav-sep"></div>
      <div class="nav-scroll">
        ${NAV_GROUPS.map((g, gi) => {
          const folded = !ctx.compact && ctx.folded[gi] && activeGroup !== gi;
          return `
            <div class="nav-grp-head" data-grp="${gi}">
              <span>${g.name}</span>
              ${ctx.compact ? '' : `<span>${folded ? '▸' : '▾'}</span>`}
            </div>
            ${folded ? '' : g.items.map((it) => {
              const cur = it.page === activePage;
              const ready = Boolean(it.screenId && allScreens.some((s) => s.id === it.screenId));
              const bTag = ready ? batchOfScreen(it.screenId).id.replace('b', 'L') : '';
              return `
                <div class="nav-item ${cur ? 'active' : ''} ${ready ? '' : 'planned'}" data-nav="${ready ? it.screenId : ''}" data-nav-lbl="${it.label}" title="${it.label}">
                  ${svgIcon(it.ico, ctx.compact ? 20 : 16)}
                  <span class="lbl">${it.label}</span>
                  ${ready ? `<span class="nav-pill ${ctx.approvals[it.screenId]?.status === 'ok' ? 'ok' : ''}">${bTag}</span>` : ''}
                </div>
              `;
            }).join('')}
          `;
        }).join('')}
      </div>
    `;

    sb.querySelector('#sb-home').addEventListener('click', () => ctx.go('home'));
    sb.querySelectorAll('[data-grp]').forEach((h) => {
      h.addEventListener('click', () => {
        if (ctx.compact) return;
        const gi = +h.dataset.grp;
        ctx.folded[gi] = !ctx.folded[gi];
        renderSidebar();
      });
    });
    sb.querySelectorAll('[data-nav]').forEach((item) => {
      item.addEventListener('click', () => {
        if (item.dataset.nav) ctx.go(item.dataset.nav);
        else ctx.toast(`${item.dataset.navLbl} entra nos próximos lotes`);
      });
    });
  }

  function renderPalette() {
    const bd = document.getElementById('palette-backdrop');
    if (!ctx.paletteOpen) { bd.style.display = 'none'; return; }
    bd.style.display = 'flex';
    const items = paletteEntries();
    if (ctx.paletteSel >= items.length) ctx.paletteSel = Math.max(0, items.length - 1);

    bd.innerHTML = `
      <div class="palette-modal" id="pal-box">
        <div class="pal-head">
          <div class="search-box" style="height:40px;">
            <span style="color:var(--accent);">${svgIcon('find', 15)}</span>
            <input id="pal-input" type="text" value="${ctx.paletteQuery.replace(/"/g, '&quot;')}" placeholder="Ir para uma função ou ação… (ex.: dxvk, stutter, energia, x3d)">
          </div>
        </div>
        <div class="pal-list">
          ${items.length === 0
            ? '<div style="padding:14px 12px;color:var(--muted);font-size:13.5px;">Nenhum resultado encontrado.</div>'
            : items.slice(0, 7).map((it, i) => `
                <div class="pal-row ${i === ctx.paletteSel ? 'active' : ''}" data-pal-idx="${i}">
                  <span style="color:${i === ctx.paletteSel ? 'var(--accent)' : 'var(--text2)'};">${svgIcon(it.ico, 17)}</span>
                  <div style="flex:1;min-width:0;">
                    <div style="font-size:13.5px;font-weight:600;color:${i === ctx.paletteSel ? '#fff' : 'var(--text)'};">${it.title}</div>
                    <div style="font-size:11.5px;color:var(--muted);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${it.sub}</div>
                  </div>
                  <span class="badge ${it.tagCls}">${it.tag}</span>
                </div>
              `).join('')}
        </div>
        <div class="pal-foot">
          <span>↑↓ navegar · Enter abrir · Esc fechar</span>
          <span>${items.length} ${items.length === 1 ? 'item' : 'itens'}</span>
        </div>
      </div>
    `;

    bd.onclick = (e) => { if (e.target === bd) { ctx.paletteOpen = false; renderPalette(); } };
    const inp = bd.querySelector('#pal-input');
    inp.addEventListener('input', (e) => {
      ctx.paletteQuery = e.target.value;
      ctx.paletteSel = 0;
      renderPalette();
      const n = document.getElementById('pal-input');
      n.focus();
      n.setSelectionRange(n.value.length, n.value.length);
    });
    bd.querySelectorAll('[data-pal-idx]').forEach((row) => {
      row.addEventListener('click', () => {
        const it = items[+row.dataset.palIdx];
        ctx.paletteOpen = false;
        it.action();
        renderAll();
      });
    });
  }

  function renderMain() {
    const scr = currentScreen();
    const main = document.getElementById('main');
    main.innerHTML = scr.render(ctx);
    scr.bind(main, ctx);
    main.querySelectorAll('[data-go]').forEach((b) => b.addEventListener('click', () => ctx.go(b.dataset.go)));
    main.querySelectorAll('[data-toast]').forEach((b) => b.addEventListener('click', () => ctx.toast(b.dataset.toast)));
  }

  function renderAll() {
    renderStudioBars();
    renderTitlebar();
    renderSidebar();
    renderMain();
    renderPalette();
  }

  // Botões da barra superior do estúdio
  document.getElementById('btn-audit').addEventListener('click', () => {
    ctx.auditOpen = !ctx.auditOpen;
    renderStudioBars();
  });

  function setStatus(status) {
    const scr = currentScreen();
    const note = document.getElementById('screen-note').value.trim();
    ctx.approvals[scr.id] = { status, note };
    saveApprovals(ctx.approvals);
    ctx.toast(status === 'ok' ? `✓ ${scr.label} aprovada!` : `✎ Ajuste anotado em ${scr.label}`);
    renderStudioBars();
  }
  document.getElementById('btn-approve').addEventListener('click', () => setStatus('ok'));
  document.getElementById('btn-fix').addEventListener('click', () => setStatus('fix'));
  document.getElementById('screen-note').addEventListener('input', (e) => {
    const scr = currentScreen();
    const cur = ctx.approvals[scr.id] || { status: 'pending', note: '' };
    cur.note = e.target.value;
    ctx.approvals[scr.id] = cur;
    saveApprovals(ctx.approvals);
  });

  document.getElementById('btn-copy-report').addEventListener('click', async () => {
    const curB = currentBatch();
    const lines = [`Resumo de aprovação — ${curB.fullName} (Prisma 3.0):`];
    for (const s of curB.screens) {
      const a = ctx.approvals[s.id];
      const tag = a?.status === 'ok' ? '[APROVADA]' : a?.status === 'fix' ? '[AJUSTAR]' : '[PENDENTE]';
      lines.push(`- ${tag} ${s.label}${a?.note ? ` — ${a.note}` : ''}`);
    }
    const text = lines.join('\n');
    try { await navigator.clipboard.writeText(text); ctx.toast('Resumo copiado! Cole no chat.'); }
    catch { ctx.toast('Não consegui copiar automaticamente.'); }
  });

  // Atalhos globais Ctrl+K, Esc, setas na paleta
  window.addEventListener('keydown', (e) => {
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'k') {
      e.preventDefault();
      ctx.paletteOpen = !ctx.paletteOpen;
      if (ctx.paletteOpen) { ctx.paletteSel = 0; }
      renderPalette();
      if (ctx.paletteOpen) document.getElementById('pal-input')?.focus();
      return;
    }
    if (!ctx.paletteOpen) return;
    const items = paletteEntries().slice(0, 7);
    if (e.key === 'Escape') { ctx.paletteOpen = false; renderPalette(); }
    else if (e.key === 'ArrowDown' && items.length) { e.preventDefault(); ctx.paletteSel = (ctx.paletteSel + 1) % items.length; renderPalette(); document.getElementById('pal-input')?.focus(); }
    else if (e.key === 'ArrowUp' && items.length) { e.preventDefault(); ctx.paletteSel = (ctx.paletteSel + items.length - 1) % items.length; renderPalette(); document.getElementById('pal-input')?.focus(); }
    else if (e.key === 'Enter' && items[ctx.paletteSel]) {
      e.preventDefault();
      const it = items[ctx.paletteSel];
      ctx.paletteOpen = false;
      it.action();
      renderAll();
    }
  });

  // Suporte a ?screen=energy&state=0 para captura visual automática
  const params = new URLSearchParams(location.search);
  const qsScreen = params.get('screen');
  const qsState = params.get('state');
  if (qsScreen && allScreens.some((s) => s.id === qsScreen)) {
    ctx.screenId = qsScreen;
    ctx.batchId = batchOfScreen(qsScreen).id;
  }
  const initScr = currentScreen();
  const sIdx = qsState !== null ? Math.min(Math.max(0, +qsState), initScr.states.length - 1) : 0;
  ctx.stateIdx = sIdx;
  if (initScr.states[sIdx]) initScr.states[sIdx].apply(ctx);
  renderAll();
})();

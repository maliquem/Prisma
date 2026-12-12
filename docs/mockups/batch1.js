// Lote 1 — Mockups 100% fiéis às funções reais de:
// 1) Shell & Paleta Ctrl+K (src/pages/mod.rs + src/pages/palette.rs)
// 2) Início / Central do Prisma (src/pages/home.rs)
// 3) Energia (src/pages/energy.rs)
// 4) Edição de plano (src/pages/plan_edit.rs)
// 5) Otimizar (src/pages/optimize.rs)

window.PRISMA_BATCH1 = (() => {
  const esc = (s) => String(s).replace(/[&<>"']/g, (m) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[m]));

  // Dados reais simulados compartilhados entre telas do Lote 1
  const state = {
    powerMode: 'game', // 'game' | 'rest' | 'load'
    powerAuto: true,
    planGame: 'prisma-jogo',
    planRest: 'prisma-repouso',
    planFixed: '',
    onGame: 0, // 0 Perguntar, 1 Sem perguntar, 2 Não perguntar
    selectedPlan: 'prisma-jogo',
    hasPrismaPlans: true,
    warnEco100: false,
    rules: {
      fullscreen: true,
      gpu: true, gpuPct: 35, gpuSecs: 20,
      cpu: true, cpuPct: 35, cpuSecs: 20,
      library: true,
    },
    homeToggles: {
      auto: true,
      hdr: true,
      widget: true,
      desk: false,
      xbox: true,
      paste: true,
    },
    homeNoGames: false,
    editBattery: true,
    editHidden: false,
    editLoading: false,
    editQuery: '',
    optStubborn: false,
    optSuggestion: true,
    cands: [
      { exe: 'chrome.exe', name: 'Google Chrome', ico: 'Ch', why: 'Parado há 42 min · 18 abas em segundo plano', ram: 2.3, vram: 380, cpu: 0.4, on: true, white: false },
      { exe: 'Discord.exe', name: 'Discord', ico: 'Dc', why: 'Parado há 28 min · janela minimizada', ram: 0.9, vram: 142, cpu: 0.2, on: true, white: false },
      { exe: 'Spotify.exe', name: 'Spotify', ico: 'Sp', why: 'Sempre fechar (whitelist)', ram: 0.6, vram: 90, cpu: 0.1, on: true, white: true },
      { exe: 'Code.exe', name: 'VS Code', ico: 'VS', why: 'Parado há 1h 15m', ram: 1.0, vram: 0, cpu: 0.0, on: true, white: false },
      { exe: 'obs64.exe', name: 'OBS Studio', ico: 'OB', why: 'Parado há 19 min · sem gravação ativa', ram: 0.4, vram: 64, cpu: 0.1, on: false, white: false },
      { exe: 'Telegram.exe', name: 'Telegram', ico: 'Tg', why: 'Parado há 55 min', ram: 0.3, vram: 0, cpu: 0.0, on: false, white: false },
    ],
    blacklist: [
      { exe: 'explorer.exe', name: 'Explorador de Arquivos', ico: 'Ex' },
      { exe: 'nvidia-app.exe', name: 'NVIDIA App', ico: 'NV' },
      { exe: 'ShareX.exe', name: 'ShareX', ico: 'SX' },
    ],
    whitelist: [
      { exe: 'Spotify.exe', name: 'Spotify', ico: 'Sp' },
      { exe: 'EpicGamesLauncher.exe', name: 'Epic Games Launcher', ico: 'Ep' },
    ],
    planSettings: [
      { group: 'Gerenciamento de energia do processador', name: 'Estado mínimo do processador', kind: 'range', min: 0, max: 100, step: 5, unit: '%', ac: 100, dc: 5, hidden: false },
      { group: 'Gerenciamento de energia do processador', name: 'Preferência de desempenho de energia (EPP)', kind: 'range', min: 0, max: 100, step: 5, unit: '%', ac: 0, dc: 70, hidden: true },
      { group: 'Gerenciamento de energia do processador', name: 'Modo de aumento de desempenho do processador', kind: 'options', opts: ['Desabilitado', 'Habilitado', 'Agressivo', 'Eficiente ativado', 'Eficiente agressivo'], ac: 2, dc: 3, hidden: true },
      { group: 'Gerenciamento de energia do processador', name: 'Núcleos mínimos de estacionamento', kind: 'range', min: 0, max: 100, step: 5, unit: '%', ac: 100, dc: 50, hidden: true },
      { group: 'Gerenciamento de energia do processador', name: 'Estado máximo do processador', kind: 'range', min: 5, max: 100, step: 5, unit: '%', ac: 100, dc: 90, hidden: false },
      { group: 'PCI Express', name: 'Gerenciamento de energia do estado de vínculo (ASPM)', kind: 'options', opts: ['Desligado', 'Economia moderada', 'Economia máxima'], ac: 0, dc: 2, hidden: false },
      { group: 'Disco rígido', name: 'Desligar disco rígido após', kind: 'range', min: 0, max: 120, step: 5, unit: ' min', ac: 0, dc: 10, hidden: false },
      { group: 'Disco rígido', name: 'Tempo limite ocioso principal do NVMe', kind: 'range', min: 0, max: 5000, step: 50, unit: ' ms', ac: 0, dc: 200, hidden: true },
      { group: 'Configurações USB', name: 'Configuração de suspensão seletiva USB', kind: 'options', opts: ['Desabilitado', 'Habilitado'], ac: 0, dc: 1, hidden: false },
      { group: 'Configurações de adaptador sem fio', name: 'Modo de economia de energia', kind: 'options', opts: ['Desempenho máximo', 'Baixa economia', 'Economia média', 'Economia máxima'], ac: 0, dc: 2, hidden: false },
    ],
  };

  const PLANS = [
    { id: 'prisma-jogo', name: 'Prisma Jogo', min: 100, epp: 0, boost: 'Agressivo', park: 100, prisma: true, desc: 'EPP 0% · Mín 100% · Sem core parking · Resposta máxima' },
    { id: 'prisma-repouso', name: 'Prisma Repouso', min: 5, epp: 75, boost: 'Eficiente ativado', park: 50, prisma: true, desc: 'EPP 75% · Mín 5% · Boost moderado · Silencioso e frio' },
    { id: 'equilibrado', name: 'Equilibrado (Windows)', min: 5, epp: 50, boost: 'Agressivo', park: 100, prisma: false, desc: 'EPP 50% · Mín 5% · Padrão do Windows' },
    { id: 'eco', name: 'Economia de energia', min: 100, epp: 80, boost: 'Desabilitado', park: 25, prisma: false, ecoBug: true, desc: 'EPP 80% · Mín 100% (alerta: CPU travada em 100%)' },
  ];

  function sparkSvg(vals, stroke, fillId) {
    const w = 220, h = 34;
    const dx = w / (vals.length - 1);
    const pts = vals.map((v, i) => [+(i * dx).toFixed(1), +(h - (v / 100) * (h - 6) - 3).toFixed(1)]);
    const line = pts.map((p, i) => (i === 0 ? 'M' : 'L') + p[0] + ',' + p[1]).join(' ');
    const area = line + ` L${w},${h} L0,${h} Z`;
    const last = pts[pts.length - 1];
    return `<svg class="kpi-spark" viewBox="0 0 ${w} ${h}" preserveAspectRatio="none">
      <defs>
        <linearGradient id="${fillId}" x1="0" y1="0" x2="0" y2="1">
          <stop offset="0%" stop-color="${stroke}" stop-opacity="0.28"/>
          <stop offset="100%" stop-color="${stroke}" stop-opacity="0.0"/>
        </linearGradient>
      </defs>
      <path d="${area}" fill="url(#${fillId})"/>
      <path d="${line}" fill="none" stroke="${stroke}" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>
      <circle cx="${last[0]}" cy="${last[1]}" r="2.8" fill="${stroke}"/>
    </svg>`;
  }

  function currentPlans() {
    return state.hasPrismaPlans ? PLANS : PLANS.filter((p) => !p.prisma);
  }

  function activePlanId() {
    if (!state.powerAuto) return state.planFixed || 'equilibrado';
    return state.powerMode === 'rest' ? (state.hasPrismaPlans ? state.planRest : 'equilibrado') : (state.hasPrismaPlans ? state.planGame : 'equilibrado');
  }

  // ==================== 1. SHELL & PALETA CTRL+K ====================
  const screenShell = {
    id: 'shell',
    navPage: 'Home',
    label: '1. Shell & Ctrl+K',
    rustFile: 'src/pages/mod.rs + src/pages/palette.rs',
    states: [
      { id: 'pal-open', label: 'Paleta Ctrl+K aberta', apply: (ctx) => { ctx.compact = false; ctx.paletteOpen = true; ctx.paletteQuery = ''; } },
      { id: 'pal-kw', label: 'Busca "stutter"', apply: (ctx) => { ctx.compact = false; ctx.paletteOpen = true; ctx.paletteQuery = 'stutter'; } },
      { id: 'pal-empty', label: 'Sem resultados', apply: (ctx) => { ctx.compact = false; ctx.paletteOpen = true; ctx.paletteQuery = 'xyz123'; } },
      { id: 'side-compact', label: 'Barra compacta (só ícones)', apply: (ctx) => { ctx.compact = true; ctx.paletteOpen = false; } },
      { id: 'side-full', label: 'Barra completa (5 grupos)', apply: (ctx) => { ctx.compact = false; ctx.paletteOpen = false; } },
    ],
    audit: [
      'Barra de título 44px: emblema Prisma + título + Ko-fi + Guia + Reportar bug (<code>title_bar</code>)',
      'Pílula de busca rápida <code>Buscar função… [Ctrl+K]</code> clicável + atalho global',
      'Pílula de energia à direita com ponto luminoso (<code>Repouso</code> / <code>Carga alta</code> / <code>Modo jogo ativo</code> / <code>Plano fixo</code>) — clique alterna <code>power_auto</code>',
      'Botão de alternar barra lateral <code>Menu completo ↔ Menu compacto</code> + Minimizar / Maximizar / Fechar',
      'Barra lateral real: <code>Início</code> fixo no topo + 5 grupos dobráveis (<code>Sistema</code> 7, <code>Manutenção</code> 9, <code>Jogos e tela</code> 8, <code>Entrada e som</code> 3, <code>Prisma</code> 3) respeitando <code>NAV</code>/<code>ACTION_PAGES</code>',
      'Paleta <code>Ctrl+K</code>: busca sem acentos + keywords (<code>dxvk</code>, <code>stutter</code>, <code>vrr</code>, <code>lfc</code>, <code>x3d</code>, <code>eq</code>), setas ↑↓, Enter, Esc, clique fora, respeito a páginas desabilitadas, e 4 ações rápidas (Otimizar, Energia Auto, Widget, Barra compacta)',
    ],
    render(ctx) {
      return screenHome.render(ctx);
    },
    bind(el, ctx) {
      screenHome.bind(el, ctx);
    },
  };

  // ==================== 2. INÍCIO (CENTRAL DO PRISMA) ====================
  const screenHome = {
    id: 'home',
    navPage: 'Home',
    label: '2. Início',
    rustFile: 'src/pages/home.rs',
    states: [
      { id: 'rest', label: 'Em repouso', apply: (ctx) => { state.powerMode = 'rest'; state.powerAuto = true; state.homeNoGames = false; ctx.paletteOpen = false; } },
      { id: 'game', label: 'Modo jogo ativo', apply: (ctx) => { state.powerMode = 'game'; state.powerAuto = true; state.homeNoGames = false; ctx.paletteOpen = false; } },
      { id: 'load', label: 'Carga alta', apply: (ctx) => { state.powerMode = 'load'; state.powerAuto = true; state.homeNoGames = false; ctx.paletteOpen = false; } },
      { id: 'nogames', label: 'Sem jogos configurados', apply: (ctx) => { state.powerMode = 'rest'; state.homeNoGames = true; ctx.paletteOpen = false; } },
    ],
    audit: [
      'Cabeçalho: <code>Central do Prisma</code> + subtítulo de hardware (threads, GPU, RAM) + botões <code>Monitor</code> e <code>Otimizar agora</code> (CTA azul sutil, sem arco-íris)',
      'Cartão Hero ao vivo: emblema Prisma, título do estado (<code>Modo jogo ativo</code> / <code>Carga alta</code> / <code>Em repouso</code>), pílulas do plano ativo + <code>Troca automática</code>/<code>Plano fixo</code> + <code>HDR automático</code>, botões <code>Energia</code> e <code>Jogos</code>',
      '4 cartões KPI clicáveis (<code>CPU</code>, <code>GPU</code>, <code>RAM</code>, <code>VRAM</code>) com gráfico de área suave, ocultando <code>0 °C</code> se indisponível, alerta vermelho ≥ 85%, clique abre aba correspondente em <code>Desempenho</code>',
      '6 interruptores rápidos de 1 clique (<code>Troca automática</code>, <code>HDR automático</code>, <code>Widget na tela</code>, <code>Controle como mouse</code>, <code>Ponte Xbox</code>, <code>Cópia do Prisma</code>) — só aparecem se o módulo estiver habilitado',
      '3 cartões <code>Jogos e acessos rápidos</code>: top 3 jogos com ícone, <code>.exe</code>, badge de Engine (<code>UE 5.4</code>/<code>Unity</code>) e tags ativas (<code>Medidor</code>/<code>HDR</code>/<code>Shader</code>/<code>Energia</code>/<code>Som</code>/<code>Controle</code>/<code>NVIDIA</code>), ou cartões de fallback (<code>Medidor</code>, <code>Shaders</code>, <code>Diagnóstico</code>) quando sem jogos',
    ],
    render() {
      const plan = currentPlans().find((p) => p.id === activePlanId()) || PLANS[0];
      const heroMap = {
        game: { title: 'Cyberpunk 2077 · Modo jogo ativo', cardCls: 'active-warn', badgeCls: 'warn', dot: true, sub: 'Troca automática ativa · GPU 92% · 116 FPS no Limitador 2.0' },
        load: { title: 'Carga alta detectada', cardCls: 'active-cyan', badgeCls: 'cyan', dot: true, sub: 'Compilação ativa (CPU 78%) · alternou automaticamente para ' + plan.name },
        rest: { title: 'Computador estável · Em repouso', cardCls: 'active-ok', badgeCls: 'ok', dot: true, sub: 'Silencioso e frio · alterna para modo jogo em menos de 50 ms ao abrir um jogo' },
      }[state.powerMode];

      const kpis = state.powerMode === 'game'
        ? [
            { name: 'CPU', val: '46', unit: '%', right: '4,95 GHz', col: '#72c6ff', vals: [18, 22, 24, 38, 44, 49, 43, 45, 48, 46] },
            { name: 'GPU', val: '92', unit: '%', right: '67 °C', col: '#ff6464', vals: [14, 28, 72, 88, 91, 94, 90, 93, 91, 92] },
            { name: 'RAM', val: '18,4', unit: 'GB', right: 'de 32 GB', col: '#ffb469', vals: [38, 42, 49, 54, 56, 57, 57, 58, 57, 58] },
            { name: 'VRAM', val: '9,6', unit: 'GB', right: 'de 12 GB', col: '#56e39f', vals: [18, 24, 62, 74, 78, 80, 79, 80, 81, 80] },
          ]
        : state.powerMode === 'load'
        ? [
            { name: 'CPU', val: '86', unit: '%', right: '5,10 GHz', col: '#ff6464', vals: [20, 34, 68, 82, 88, 90, 85, 84, 87, 86] },
            { name: 'GPU', val: '12', unit: '%', right: '44 °C', col: '#a98bff', vals: [8, 10, 11, 14, 12, 13, 10, 12, 11, 12] },
            { name: 'RAM', val: '15,2', unit: 'GB', right: 'de 32 GB', col: '#ffb469', vals: [34, 38, 42, 44, 46, 48, 47, 48, 47, 48] },
            { name: 'VRAM', val: '2,1', unit: 'GB', right: 'de 12 GB', col: '#56e39f', vals: [16, 17, 17, 18, 17, 18, 17, 18, 17, 18] },
          ]
        : [
            { name: 'CPU', val: '7', unit: '%', right: '3,40 GHz', col: '#72c6ff', vals: [9, 7, 8, 6, 7, 10, 8, 6, 7, 7] },
            { name: 'GPU', val: '4', unit: '%', right: '38 °C', col: '#a98bff', vals: [4, 5, 4, 3, 4, 5, 4, 4, 3, 4] },
            { name: 'RAM', val: '10,8', unit: 'GB', right: 'de 32 GB', col: '#ffb469', vals: [32, 33, 33, 34, 34, 34, 33, 34, 34, 34] },
            { name: 'VRAM', val: '1,4', unit: 'GB', right: 'de 12 GB', col: '#56e39f', vals: [11, 12, 11, 12, 12, 12, 11, 12, 12, 12] },
          ];

      const switches = [
        { k: 'auto', title: 'Troca automática', sub: 'Alterna energia entre repouso e jogo', v: state.powerAuto },
        { k: 'hdr', title: 'HDR automático', sub: 'Liga o HDR ao abrir jogos', v: state.homeToggles.hdr },
        { k: 'widget', title: 'Widget na tela', sub: 'Uso, temperatura e plano por cima de tudo', v: state.homeToggles.widget },
        { k: 'desk', title: 'Controle como mouse', sub: 'Ativa o perfil Desktop fora de jogos', v: state.homeToggles.desk },
        { k: 'xbox', title: 'Ponte Xbox', sub: 'Entrega controle virtual aos jogos', v: state.homeToggles.xbox },
        { k: 'paste', title: 'Cópia do Prisma', sub: 'Ctrl+V no Explorador com pausa e fila', v: state.homeToggles.paste },
      ];

      const games = [
        { ico: 'ER', name: 'ELDEN RING', exe: 'eldenring.exe', badges: [['UE / DX12', 'violet'], ['HDR', 'violet'], ['Medidor', 'cyan'], ['Energia', 'warn']] },
        { ico: 'CP', name: 'Cyberpunk 2077', exe: 'Cyberpunk2077.exe', badges: [['DX12', 'cyan'], ['Medidor', 'cyan'], ['NVIDIA', 'ok'], ['Som', 'ok']] },
        { ico: 'CV', name: "Castlevania Belmont's Curse", exe: "Castlevania Belmont's Curse.exe", badges: [['Unity', 'violet'], ['HDR', 'violet'], ['Shader', 'violet']] },
      ];

      const fallbacks = [
        { ico: 'FPS', col: 'cyan', title: 'Medidor', desc: 'FPS, Limitador 2.0, Reflex e Radar de engasgos.' },
        { ico: 'CRT', col: 'violet', title: 'Shaders', desc: 'Filtros CRT e nitidez em tempo real por cima de qualquer jogo.' },
        { ico: 'DX', col: 'ok', title: 'Diagnóstico', desc: 'Varredura determinística de discos, GPU, boot e memória.' },
      ];

      return `
        <div class="page-head">
          <div>
            <h1 class="page-title">Central do Prisma</h1>
            <p class="page-sub">16 threads · NVIDIA GeForce RTX 4070 SUPER · 32 GB</p>
          </div>
          <div class="head-actions">
            <button class="btn" data-toast="Abre a aba Monitor">Monitor</button>
            <button class="btn primary" data-go="optimize">Otimizar agora</button>
          </div>
        </div>

        <div class="card ${heroMap.cardCls}" style="display:flex;align-items:center;justify-content:space-between;gap:16px;padding:16px 20px;">
          <div style="display:flex;align-items:center;gap:14px;min-width:0;">
            <div style="width:48px;height:48px;border-radius:12px;background:var(--bg);border:1px solid var(--border2);display:flex;align-items:center;justify-content:center;flex:none;">
              ${window.PRISMA_LOGO_SVG(30)}
            </div>
            <div style="min-width:0;">
              <div style="font-size:16.5px;font-weight:600;color:var(--text);">${esc(heroMap.title)}</div>
              <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap;margin-top:6px;">
                <span class="badge ${heroMap.badgeCls}"><span class="dot"></span>${esc(plan.name)}</span>
                <span class="badge ${state.powerAuto ? 'cyan' : ''}">${state.powerAuto ? 'Troca automática' : 'Plano fixo'}</span>
                ${state.homeToggles.hdr ? '<span class="badge violet">HDR automático</span>' : ''}
                <span style="font-size:12px;color:var(--muted);margin-left:4px;">${esc(heroMap.sub)}</span>
              </div>
            </div>
          </div>
          <div style="display:flex;gap:8px;flex:none;">
            <button class="btn" data-go="energy">Energia</button>
            <button class="btn primary" data-toast="Abre a aba Jogos">Jogos</button>
          </div>
        </div>

        <div class="kpi-grid">
          ${kpis.map((k, i) => `
            <div class="card kpi-card" data-toast="Abre Desempenho › ${k.name}">
              <div class="kpi-top">
                <span class="kpi-name">${k.name}</span>
                <span class="kpi-right">${esc(k.right)}</span>
              </div>
              <div class="kpi-val">
                <strong>${esc(k.val)}</strong>
                <span>${esc(k.unit)}</span>
              </div>
              ${sparkSvg(k.vals, k.col, 'sp' + i)}
            </div>
          `).join('')}
        </div>

        <div>
          <div class="card-head" style="margin-bottom:10px;">
            <h2 class="card-title">Interruptores rápidos</h2>
            <span class="card-sub">Pressione Ctrl+K para buscar qualquer função</span>
          </div>
          <div class="switch-grid">
            ${switches.map((sw) => `
              <div class="switch-tile ${sw.v ? 'on' : ''}" data-hsw="${sw.k}">
                <div style="min-width:0;">
                  <div class="st-title">${esc(sw.title)}</div>
                  <div class="st-sub">${esc(sw.sub)}</div>
                </div>
                <div class="switch ${sw.v ? 'on' : ''}"></div>
              </div>
            `).join('')}
          </div>
        </div>

        <div>
          <div class="card-head" style="margin-bottom:10px;">
            <h2 class="card-title">Jogos e acessos rápidos</h2>
            <span class="card-sub">${state.homeNoGames ? 'Nenhum jogo ajustado ainda — atalhos principais' : 'Top 3 jogos com perfis ativos'}</span>
          </div>
          <div class="games-grid">
            ${state.homeNoGames
              ? fallbacks.map((f) => `
                  <div class="card game-card" data-toast="Abre ${esc(f.title)}">
                    <div class="game-head">
                      <span class="app-ico" style="color:var(--${f.col});background:var(--${f.col}-bg);border-color:var(--${f.col}-bd);">${f.ico}</span>
                      <div style="font-size:14.5px;font-weight:600;">${esc(f.title)}</div>
                    </div>
                    <div style="font-size:12.5px;color:var(--muted);">${esc(f.desc)}</div>
                  </div>
                `).join('')
              : games.map((g) => `
                  <div class="card game-card" data-toast="Abre ${esc(g.name)} na aba Jogos">
                    <div class="game-head">
                      <span class="app-ico">${g.ico}</span>
                      <div style="min-width:0;">
                        <div style="font-weight:600;font-size:14px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(g.name)}</div>
                        <div style="font-size:11.5px;color:var(--muted);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(g.exe)}</div>
                      </div>
                    </div>
                    <div style="display:flex;gap:5px;flex-wrap:wrap;">
                      ${g.badges.map(([lbl, col]) => `<span class="badge ${col}">${esc(lbl)}</span>`).join('')}
                    </div>
                  </div>
                `).join('')}
          </div>
        </div>
      `;
    },
    bind(el, ctx) {
      el.querySelectorAll('[data-hsw]').forEach((node) => {
        node.addEventListener('click', () => {
          const k = node.dataset.hsw;
          if (k === 'auto') state.powerAuto = !state.powerAuto;
          else state.homeToggles[k] = !state.homeToggles[k];
          ctx.rerender();
        });
      });
    },
  };

  // ==================== 3. ENERGIA (BASEADO NA FOTO + 100% DAS FUNÇÕES REAIS) ====================
  const screenEnergy = {
    id: 'energy',
    navPage: 'Energy',
    label: '3. Energia',
    rustFile: 'src/pages/energy.rs',
    states: [
      { id: 'auto-game', label: 'Auto · Modo jogo', apply: () => { state.powerAuto = true; state.powerMode = 'game'; state.hasPrismaPlans = true; state.warnEco100 = false; } },
      { id: 'auto-rest', label: 'Auto · Em repouso', apply: () => { state.powerAuto = true; state.powerMode = 'rest'; state.hasPrismaPlans = true; state.warnEco100 = false; } },
      { id: 'fixed', label: 'Plano fixo (Auto off)', apply: () => { state.powerAuto = false; state.planFixed = 'equilibrado'; state.hasPrismaPlans = true; state.warnEco100 = false; } },
      { id: 'no-prisma', label: 'Sem planos Prisma', apply: () => { state.powerAuto = true; state.powerMode = 'rest'; state.hasPrismaPlans = false; state.warnEco100 = false; } },
      { id: 'eco-warn', label: 'Alerta Economia 100%', apply: () => { state.powerAuto = true; state.powerMode = 'game'; state.hasPrismaPlans = true; state.warnEco100 = true; } },
    ],
    audit: [
      'Cabeçalho: <code>Energia</code> + subtítulo ao vivo (<code>Em repouso</code> / <code>Carga alta há X min</code> / <code>Modo jogo há X min · jogo detectado</code>)',
      'Interruptor <code>Troca automática</code> no cabeçalho + <code>Restaurar padrão</code> + <code>Refazer planos Prisma</code> (vira botão primário <code>Criar planos Prisma</code> quando ausentes)',
      'Fluxo visual em 3 etapas (igual à foto!) com controles reais: <code>No resto do tempo</code> (dropdown real + resumo EPP/Mín/Boost/Núcleos) → <code>Ao entrar em modo jogo</code> (dropdown real: Perguntar / Otimizar sem perguntar / Não perguntar) → <code>Com jogo ou carga pesada</code> (dropdown real + resumo)',
      'Estado <code>Troca automática desligada</code>: cartão <code>Plano fixo</code> com dropdown (<code>Sem plano fixo</code> + planos) + nota explicativa real + cartão <code>Ao entrar em modo jogo</code>',
      'Cartão <code>Últimas 2 horas</code> em largura total com legenda (<code>Repouso</code>, <code>Carga alta</code>, <code>Modo Jogo</code>) e segmentos em pílula',
      'Tabela <code>Seus planos na tomada</code>: colunas <code>Plano</code>, <code>Mínimo</code>, <code>EPP</code>, <code>Boost</code>, <code>Núcleos</code> e pílula de <code>Estado</code> + botões <code>Importar</code>, <code>Exportar</code> e <code>Editar</code> (abre <code>Edição de plano</code>) + menu de botão direito + aviso âmbar quando <code>Economia de energia</code> mantém CPU em 100% mínimo',
      'Cartão <code>O que conta como carga</code>: os 4 checkboxes reais (<code>Jogo em tela cheia ou sem bordas</code>, <code>GPU 3D</code>, <code>CPU</code>, <code>Steam, Epic, GOG e Xbox</code>) + os 2 steppers reais (<code>Acima de X% por Y s</code>) + nota <code>Volta ao repouso após 60 s sem carga.</code>',
    ],
    render() {
      const plans = currentPlans();
      const actId = activePlanId();
      const pRest = plans.find((p) => p.id === state.planRest) || plans[0];
      const pGame = plans.find((p) => p.id === state.planGame) || plans[0];
      const sub = state.powerMode === 'game'
        ? 'Modo jogo há 34 min · Cyberpunk 2077 detectado'
        : state.powerMode === 'load'
        ? 'Carga alta há 12 min'
        : 'Em repouso · alterna automaticamente em < 50 ms';
      const inLoad = state.powerMode !== 'rest';
      const activeTriggers = [
        state.rules.fullscreen ? 'Tela cheia' : null,
        state.rules.gpu ? `GPU > ${state.rules.gpuPct}% (${state.rules.gpuSecs}s)` : null,
        state.rules.cpu ? `CPU > ${state.rules.cpuPct}% (${state.rules.cpuSecs}s)` : null,
        state.rules.library ? 'Lojas' : null,
      ].filter(Boolean).join(' · ') || 'Nenhum gatilho marcado';

      const topRow = state.powerAuto
        ? `
          <div class="flow-grid">
            <div class="card flow-card ${!inLoad ? 'active-ok' : ''}">
              <div class="flow-top">
                <span class="badge ok">${!inLoad ? '<span class="dot"></span>Em uso agora' : 'Repouso &amp; Leve'}</span>
                <span class="flow-meta">No resto do tempo</span>
              </div>
              <select class="select" id="sel-rest">
                ${plans.map((p) => `<option value="${p.id}" ${p.id === pRest.id ? 'selected' : ''}>${esc(p.name)}</option>`).join('')}
              </select>
              <div class="flow-spec">${esc(pRest.desc)}</div>
            </div>

            <div class="flow-arrow">→</div>

            <div class="card flow-card">
              <div class="flow-top">
                <span class="badge cyan">Gatilho &amp; Ação</span>
                <span class="flow-meta">Ao entrar em modo jogo</span>
              </div>
              <select class="select" id="sel-ongame">
                <option value="0" ${state.onGame === 0 ? 'selected' : ''}>Perguntar se quero otimizar</option>
                <option value="1" ${state.onGame === 1 ? 'selected' : ''}>Otimizar sem perguntar</option>
                <option value="2" ${state.onGame === 2 ? 'selected' : ''}>Não perguntar</option>
              </select>
              <div class="flow-spec">${esc(activeTriggers)}</div>
            </div>

            <div class="flow-arrow">→</div>

            <div class="card flow-card ${inLoad ? 'active-warn' : ''}">
              <div class="flow-top">
                <span class="badge ${inLoad ? 'warn' : ''}">${inLoad ? '<span class="dot"></span>Em uso agora' : 'Jogo / Carga'}</span>
                <span class="flow-meta">${inLoad ? 'Cyberpunk 2077' : 'Com jogo ou carga pesada'}</span>
              </div>
              <select class="select" id="sel-game">
                ${plans.map((p) => `<option value="${p.id}" ${p.id === pGame.id ? 'selected' : ''}>${esc(p.name)}</option>`).join('')}
              </select>
              <div class="flow-spec">${esc(pGame.desc)}</div>
            </div>
          </div>
        `
        : `
          <div style="display:grid;grid-template-columns:2fr 1fr;gap:14px;">
            <div class="card active-cyan" style="display:grid;grid-template-columns:1fr 1fr;gap:16px;align-items:center;">
              <div style="display:flex;flex-direction:column;gap:8px;">
                <div class="flow-top">
                  <span class="badge cyan"><span class="dot"></span>Plano fixo</span>
                  <span class="flow-meta">Troca automática desligada</span>
                </div>
                <select class="select" id="sel-fixed">
                  <option value="" ${state.planFixed === '' ? 'selected' : ''}>Sem plano fixo</option>
                  ${plans.map((p) => `<option value="${p.id}" ${p.id === state.planFixed ? 'selected' : ''}>${esc(p.name)}</option>`).join('')}
                </select>
              </div>
              <div style="font-size:12.5px;color:var(--text2);line-height:1.45;">
                Fica ligado até a troca automática voltar, também depois de reiniciar. Sem plano fixo, o Prisma não muda o plano do Windows.
              </div>
            </div>
            <div class="card flow-card">
              <div class="flow-top">
                <span class="badge">Ao abrir jogo</span>
                <span class="flow-meta">Ao entrar em modo jogo</span>
              </div>
              <select class="select" id="sel-ongame">
                <option value="0" ${state.onGame === 0 ? 'selected' : ''}>Perguntar se quero otimizar</option>
                <option value="1" ${state.onGame === 1 ? 'selected' : ''}>Otimizar sem perguntar</option>
                <option value="2" ${state.onGame === 2 ? 'selected' : ''}>Não perguntar</option>
              </select>
              <div class="flow-spec">Vale mesmo com o plano fixo</div>
            </div>
          </div>
        `;

      return `
        <div class="page-head">
          <div>
            <h1 class="page-title">Energia</h1>
            <p class="page-sub">${esc(sub)}</p>
          </div>
          <div class="head-actions">
            <label class="switch-wrap" id="en-auto-toggle" style="margin-right:4px;">
              <span class="switch ${state.powerAuto ? 'on' : ''}"></span>
              <span>Troca automática</span>
            </label>
            <button class="btn" data-toast="Restaura planos, troca automática e regras ao padrão">Restaurar padrão</button>
            <button class="btn ${state.hasPrismaPlans ? '' : 'primary'}" id="btn-prisma-plans">
              ${state.hasPrismaPlans ? 'Refazer planos Prisma' : 'Criar planos Prisma'}
            </button>
          </div>
        </div>

        ${topRow}

        <div class="card" style="padding:13px 18px;">
          <div class="card-head" style="margin-bottom:9px;">
            <h2 class="card-title" style="font-size:14px;">Últimas 2 horas</h2>
            <div class="tl-legend">
              <span><i style="background:var(--muted);"></i>1h 14m Repouso</span>
              <span><i style="background:var(--accent);"></i>12m Carga alta</span>
              <span><i style="background:var(--warn);"></i>34m Modo Jogo</span>
            </div>
          </div>
          <div class="tl-track">
            <div class="tl-seg rest" style="width:41.5%;">Repouso · 50m</div>
            <div class="tl-seg load" style="width:10.5%;">Build Rust · 12m</div>
            <div class="tl-seg rest" style="width:20%;">Repouso · 24m</div>
            <div class="tl-seg game" style="width:28%;">Cyberpunk 2077 · 34m</div>
          </div>
        </div>

        <div class="energy-split">
          <div class="card">
            <div class="card-head">
              <div>
                <h2 class="card-title">Seus planos na tomada</h2>
                <div class="card-sub">Clique para selecionar · botão direito para exportar ou editar</div>
              </div>
              <div style="display:flex;gap:8px;">
                <button class="btn sm" data-toast="Importa arquivo .pow para o Windows">Importar</button>
                <button class="btn sm" data-toast="Exporta o plano selecionado em .pow">Exportar</button>
                <button class="btn sm primary" data-go="plan_edit">Editar plano</button>
              </div>
            </div>
            <table class="tbl">
              <thead>
                <tr>
                  <th>Plano do Windows</th>
                  <th>Mínimo</th>
                  <th>EPP</th>
                  <th>Boost</th>
                  <th>Núcleos</th>
                  <th style="text-align:right;">Estado</th>
                </tr>
              </thead>
              <tbody>
                ${plans.map((p) => {
                  const isAct = p.id === actId;
                  const isSel = p.id === state.selectedPlan;
                  const badMin = state.warnEco100 && p.ecoBug;
                  const pill = isAct
                    ? `<span class="badge ${state.powerMode === 'rest' ? 'ok' : 'warn'}"><span class="dot"></span>Ativo</span>`
                    : p.prisma
                    ? '<span class="badge ok">Ocioso</span>'
                    : '<span class="badge">Reserva</span>';
                  return `
                    <tr class="${isSel ? 'selected' : ''}" data-plan-row="${p.id}">
                      <td style="font-weight:${isAct || isSel ? 600 : 400};">${esc(p.name)}</td>
                      <td style="color:${badMin ? 'var(--warn)' : 'var(--text)'};font-weight:${badMin ? 600 : 400};">${p.min}%</td>
                      <td>${p.epp}%</td>
                      <td>${esc(p.boost)}</td>
                      <td>${p.park}%</td>
                      <td style="text-align:right;">${pill}</td>
                    </tr>
                  `;
                }).join('')}
              </tbody>
            </table>
            ${state.warnEco100 ? `
              <div class="warn-banner">
                <span>⚠</span>
                <span>Sua Economia de energia mantém a CPU em 100% mínimo, então quase não economiza.</span>
              </div>
            ` : ''}
          </div>

          <div class="card" style="display:flex;flex-direction:column;gap:11px;">
            <div class="card-head" style="margin-bottom:2px;">
              <h2 class="card-title">O que conta como carga</h2>
            </div>

            <div class="check-row" data-rchk="fullscreen">
              <span class="chk ${state.rules.fullscreen ? 'on' : ''}">${state.rules.fullscreen ? '✓' : ''}</span>
              <span>Jogo em tela cheia ou sem bordas</span>
            </div>

            <div style="display:flex;flex-direction:column;gap:7px;padding:9px 10px;border-radius:9px;background:var(--bg);border:1px solid var(--line);">
              <div class="check-row" data-rchk="gpu">
                <span class="chk ${state.rules.gpu ? 'on' : ''}">${state.rules.gpu ? '✓' : ''}</span>
                <span style="font-weight:600;">GPU 3D</span>
              </div>
              <div style="display:flex;align-items:center;gap:6px;font-size:12.5px;color:var(--text2);opacity:${state.rules.gpu ? 1 : 0.45};">
                <span>Acima de</span>
                <span class="stepper">
                  <button data-step="gpuPct,-5">−</button>
                  <span class="val">${state.rules.gpuPct}%</span>
                  <button data-step="gpuPct,5">+</button>
                </span>
                <span>por</span>
                <span class="stepper">
                  <button data-step="gpuSecs,-5">−</button>
                  <span class="val">${state.rules.gpuSecs} s</span>
                  <button data-step="gpuSecs,5">+</button>
                </span>
              </div>
            </div>

            <div style="display:flex;flex-direction:column;gap:7px;padding:9px 10px;border-radius:9px;background:var(--bg);border:1px solid var(--line);">
              <div class="check-row" data-rchk="cpu">
                <span class="chk ${state.rules.cpu ? 'on' : ''}">${state.rules.cpu ? '✓' : ''}</span>
                <span style="font-weight:600;">CPU</span>
              </div>
              <div style="display:flex;align-items:center;gap:6px;font-size:12.5px;color:var(--text2);opacity:${state.rules.cpu ? 1 : 0.45};">
                <span>Acima de</span>
                <span class="stepper">
                  <button data-step="cpuPct,-5">−</button>
                  <span class="val">${state.rules.cpuPct}%</span>
                  <button data-step="cpuPct,5">+</button>
                </span>
                <span>por</span>
                <span class="stepper">
                  <button data-step="cpuSecs,-5">−</button>
                  <span class="val">${state.rules.cpuSecs} s</span>
                  <button data-step="cpuSecs,5">+</button>
                </span>
              </div>
            </div>

            <div class="check-row" data-rchk="library">
              <span class="chk ${state.rules.library ? 'on' : ''}">${state.rules.library ? '✓' : ''}</span>
              <span>Steam, Epic, GOG e Xbox</span>
            </div>

            <div style="font-size:12px;color:var(--muted);padding-top:2px;border-top:1px solid var(--line);">
              Volta ao repouso após 60 s sem carga.
            </div>
          </div>
        </div>
      `;
    },
    bind(el, ctx) {
      el.querySelector('#en-auto-toggle')?.addEventListener('click', () => {
        state.powerAuto = !state.powerAuto;
        ctx.rerender();
      });
      el.querySelector('#btn-prisma-plans')?.addEventListener('click', () => {
        state.hasPrismaPlans = true;
        ctx.toast('Planos Prisma Repouso e Prisma Jogo aplicados (AC+DC, S0ix, X3D)');
        ctx.rerender();
      });
      el.querySelector('#sel-rest')?.addEventListener('change', (e) => { state.planRest = e.target.value; ctx.rerender(); });
      el.querySelector('#sel-game')?.addEventListener('change', (e) => { state.planGame = e.target.value; ctx.rerender(); });
      el.querySelector('#sel-fixed')?.addEventListener('change', (e) => { state.planFixed = e.target.value; ctx.rerender(); });
      el.querySelector('#sel-ongame')?.addEventListener('change', (e) => { state.onGame = +e.target.value; ctx.rerender(); });
      el.querySelectorAll('[data-plan-row]').forEach((tr) => {
        tr.addEventListener('click', () => { state.selectedPlan = tr.dataset.planRow; ctx.rerender(); });
        tr.addEventListener('dblclick', () => { state.selectedPlan = tr.dataset.planRow; ctx.go('plan_edit'); });
      });
      el.querySelectorAll('[data-rchk]').forEach((node) => {
        node.addEventListener('click', () => {
          const k = node.dataset.rchk;
          state.rules[k] = !state.rules[k];
          ctx.rerender();
        });
      });
      el.querySelectorAll('[data-step]').forEach((btn) => {
        btn.addEventListener('click', () => {
          const [k, d] = btn.dataset.step.split(',');
          const max = k.endsWith('Pct') ? 95 : 120;
          const min = k.endsWith('Pct') ? 5 : 1;
          state.rules[k] = Math.max(min, Math.min(max, state.rules[k] + Number(d)));
          ctx.rerender();
        });
      });
    },
  };

  // ==================== 4. EDIÇÃO DE PLANO ====================
  const screenPlanEdit = {
    id: 'plan_edit',
    navPage: 'Energy',
    label: '4. Edição de plano',
    rustFile: 'src/pages/plan_edit.rs',
    states: [
      { id: 'laptop', label: 'Notebook (Tomada + Bateria)', apply: () => { state.editBattery = true; state.editHidden = true; state.editLoading = false; state.editQuery = ''; } },
      { id: 'desktop', label: 'Desktop (Só na tomada)', apply: () => { state.editBattery = false; state.editHidden = false; state.editLoading = false; state.editQuery = ''; } },
      { id: 'loading', label: 'Lendo o plano…', apply: () => { state.editLoading = true; state.editQuery = ''; } },
      { id: 'empty', label: 'Busca sem resultado', apply: () => { state.editLoading = false; state.editQuery = 'xyz-inexistente'; } },
    ],
    audit: [
      'Cabeçalho: <code>Editar plano</code> + nome do plano aberto + botão <code>Voltar</code> (retorna à aba <code>Energia</code>)',
      'Barra de filtro: campo <code>Buscar</code> em tempo real (por nome da opção ou nome do grupo) + checkbox <code>Mostrar ocultas</code> (revela configurações ocultas do Windows como EPP, Boost, Core Parking, NVMe idle)',
      'Colunas dinâmicas: <code>Na tomada</code> sempre visível + <code>Na bateria</code> quando <code>has_battery()</code> é verdadeiro (notebooks)',
      'Controles reais por tipo: dropdown (<code>Kind::Options</code>) e stepper com passo inteligente (<code>Kind::Range</code>: passo 1/10/60 conforme faixa e unidade)',
      'Estados vazios/carregamento: <code>Lendo o plano…</code> e <code>Nenhuma opção encontrada.</code>',
    ],
    render() {
      const plan = PLANS.find((p) => p.id === state.selectedPlan) || PLANS[0];
      const q = state.editQuery.trim().toLowerCase();
      const filtered = state.planSettings
        .map((s, idx) => ({ ...s, idx }))
        .filter((s) => (state.editHidden || !s.hidden) && (!q || s.name.toLowerCase().includes(q) || s.group.toLowerCase().includes(q)));

      const groups = [];
      for (const item of filtered) {
        let g = groups.find((x) => x.name === item.group);
        if (!g) { g = { name: item.group, items: [] }; groups.push(g); }
        g.items.push(item);
      }

      const renderCtrl = (s, dc) => {
        const val = dc ? s.dc : s.ac;
        if (s.kind === 'options') {
          return `<select class="select" data-pe-opt="${s.idx},${dc ? 'dc' : 'ac'}" style="height:32px;font-size:12.5px;">
            ${s.opts.map((o, i) => `<option value="${i}" ${i === val ? 'selected' : ''}>${esc(o)}</option>`).join('')}
          </select>`;
        }
        return `<span class="stepper" style="width:100%;justify-content:space-between;">
          <button data-pe-step="${s.idx},${dc ? 'dc' : 'ac'},-${s.step}">−</button>
          <span class="val">${val}${esc(s.unit)}</span>
          <button data-pe-step="${s.idx},${dc ? 'dc' : 'ac'},${s.step}">+</button>
        </span>`;
      };

      const cols = state.editBattery ? '1fr 200px 200px' : '1fr 230px';

      return `
        <div class="page-head">
          <div>
            <div style="display:flex;align-items:center;gap:8px;">
              <h1 class="page-title">Editar plano</h1>
              <span class="badge cyan">${esc(plan.name)}</span>
              ${state.editBattery ? '<span class="badge">AC + Bateria</span>' : '<span class="badge">Só tomada</span>'}
            </div>
            <p class="page-sub">Alterações aplicadas direto no plano do Windows · Energia › ${esc(plan.name)}</p>
          </div>
          <div class="head-actions">
            <button class="btn" data-go="energy">← Voltar para Energia</button>
          </div>
        </div>

        <div class="card" style="flex:1;min-height:0;display:flex;flex-direction:column;gap:12px;">
          <div style="display:flex;align-items:center;gap:14px;">
            <div class="search-box" style="flex:1;">
              <span style="color:var(--muted);">⌕</span>
              <input id="pe-search" type="text" value="${esc(state.editQuery)}" placeholder="Buscar opção ou grupo (ex.: EPP, boost, NVMe, PCIe)…">
            </div>
            <div class="check-row" id="pe-hidden-chk">
              <span class="chk ${state.editHidden ? 'on' : ''}">${state.editHidden ? '✓' : ''}</span>
              <span>Mostrar ocultas</span>
            </div>
          </div>

          <div style="display:grid;grid-template-columns:${cols};gap:12px;padding:6px 10px;border-bottom:1px solid var(--line);font-size:12px;color:var(--muted);font-weight:500;">
            <span>Opção do Windows (${filtered.length})</span>
            <span>Na tomada</span>
            ${state.editBattery ? '<span>Na bateria</span>' : ''}
          </div>

          <div style="flex:1;min-height:0;overflow-y:auto;padding-right:4px;">
            ${state.editLoading
              ? '<div style="padding:20px 10px;color:var(--muted);">Lendo o plano…</div>'
              : groups.length === 0
              ? '<div style="padding:20px 10px;color:var(--muted);">Nenhuma opção encontrada.</div>'
              : groups.map((g) => `
                  <div style="margin-bottom:14px;">
                    <div style="font-size:13.5px;font-weight:600;color:var(--accent);padding:8px 10px 6px;">${esc(g.name)}</div>
                    ${g.items.map((s) => `
                      <div style="display:grid;grid-template-columns:${cols};gap:12px;align-items:center;padding:6px 10px;border-radius:8px;border-bottom:1px solid rgba(37,44,59,0.45);">
                        <div style="display:flex;align-items:center;gap:8px;min-width:0;">
                          <span style="font-size:13px;color:${s.hidden ? 'var(--text2)' : 'var(--text)'};">${esc(s.name)}</span>
                          ${s.hidden ? '<span class="badge" style="height:19px;font-size:10.5px;">Oculta</span>' : ''}
                        </div>
                        <div>${renderCtrl(s, false)}</div>
                        ${state.editBattery ? `<div>${renderCtrl(s, true)}</div>` : ''}
                      </div>
                    `).join('')}
                  </div>
                `).join('')}
          </div>
        </div>
      `;
    },
    bind(el, ctx) {
      el.querySelector('#pe-search')?.addEventListener('input', (e) => {
        state.editQuery = e.target.value;
        ctx.rerenderKeepFocus('#pe-search');
      });
      el.querySelector('#pe-hidden-chk')?.addEventListener('click', () => {
        state.editHidden = !state.editHidden;
        ctx.rerender();
      });
      el.querySelectorAll('[data-pe-opt]').forEach((sel) => {
        sel.addEventListener('change', (e) => {
          const [idx, side] = sel.dataset.peOpt.split(',');
          state.planSettings[+idx][side] = +e.target.value;
          ctx.toast('Valor aplicado no plano');
        });
      });
      el.querySelectorAll('[data-pe-step]').forEach((btn) => {
        btn.addEventListener('click', () => {
          const [idx, side, delta] = btn.dataset.peStep.split(',');
          const s = state.planSettings[+idx];
          s[side] = Math.max(s.min, Math.min(s.max, s[side] + Number(delta)));
          ctx.rerender();
        });
      });
    },
  };

  // ==================== 5. OTIMIZAR ====================
  const screenOptimize = {
    id: 'optimize',
    navPage: 'Optimize',
    label: '5. Otimizar',
    rustFile: 'src/pages/optimize.rs',
    states: [
      { id: 'normal', label: 'Candidatos prontos', apply: () => { state.optStubborn = false; state.optSuggestion = true; } },
      { id: 'stubborn', label: 'Com programas teimosos', apply: () => { state.optStubborn = true; state.optSuggestion = true; } },
      { id: 'no-sug', label: 'Sem sugestão automática', apply: () => { state.optStubborn = false; state.optSuggestion = false; } },
    ],
    audit: [
      'Cabeçalho: <code>Otimizar</code> + <code>Nada é fechado sem você confirmar.</code> + botão <code>Restaurar padrão</code> (esvazia blacklist, whitelist e recusadas sem fechar nada)',
      'Cartão Hero <code>Pode fechar</code>: total de RAM a liberar em destaque, badge <code>N / total</code>, resumo de RAM/VRAM e CTA primário azul sutil <code>Otimizar agora</code> (desabilitado se 0 marcados)',
      'Lista de candidatos: checkbox individual (atualiza o total ao vivo), ícone, nome + motivo (<code>Parado há X min</code> / whitelist), RAM + <code>CPU% · VRAM</code>, barra tonal de consumo e botões inline <code>Proteger</code> (vai p/ Blacklist) e <code>Sempre</code> (vai p/ Whitelist)',
      'Barra de programas teimosos: aviso âmbar <code>Não fecharam: …</code> + botão <code>Forçar</code> + nota permanente de segurança',
      'Coluna direita: cartão <code>Blacklist (Nunca fechar)</code> com remoção <code>×</code>, cartão <code>Whitelist (Sempre fechar ao otimizar)</code> com remoção <code>×</code> e cartão <code>Detecção automática</code> com sugestão (<code>Sim</code>/<code>Não</code>) ou estado vazio',
    ],
    render() {
      const sel = state.cands.filter((c) => c.on);
      const ram = sel.reduce((a, c) => a + c.ram, 0);
      const vram = sel.reduce((a, c) => a + c.vram, 0);
      const maxRam = Math.max(...state.cands.map((c) => c.ram), 1);
      const fmtGb = (v) => v.toFixed(1).replace('.', ',') + ' GB';

      return `
        <div class="page-head">
          <div>
            <h1 class="page-title">Otimizar</h1>
            <p class="page-sub">Nada é fechado sem você confirmar.</p>
          </div>
          <div class="head-actions">
            <button class="btn" data-toast="Esvazia blacklist, whitelist e sugestões recusadas">Restaurar padrão</button>
          </div>
        </div>

        <div class="opt-grid">
          <div class="opt-left">
            <div class="card active-cyan" style="display:flex;align-items:center;justify-content:space-between;gap:16px;padding:15px 18px;">
              <div>
                <div style="font-size:12px;font-weight:600;color:var(--muted);text-transform:uppercase;letter-spacing:0.04em;">Pode fechar</div>
                <div style="display:flex;align-items:center;gap:10px;margin-top:4px;">
                  <strong style="font-size:28px;line-height:1.1;color:${ram > 0 ? 'var(--ok)' : 'var(--accent)'};">${fmtGb(ram)}</strong>
                  <span class="badge ${sel.length > 0 ? 'ok' : ''}">${sel.length} / ${state.cands.length} selecionados</span>
                </div>
                <div style="font-size:12.5px;color:var(--text2);margin-top:4px;">
                  Libera ${fmtGb(ram)} de RAM${vram > 0 ? ` · ${vram} MB de VRAM` : ''}
                </div>
              </div>
              <button class="btn primary" style="height:42px;padding:0 20px;" ${sel.length === 0 ? 'disabled' : ''} data-toast="Fecha os ${sel.length} programas marcados de forma segura">
                Otimizar agora
              </button>
            </div>

            <div class="card" style="flex:1;min-height:0;display:flex;flex-direction:column;">
              <div style="flex:1;min-height:0;overflow-y:auto;padding-right:4px;">
                ${state.cands.map((c, idx) => {
                  const pct = Math.max(4, Math.round((c.ram / maxRam) * 100));
                  const barCls = !c.on ? 'off' : c.ram >= 2.0 ? 'warn' : '';
                  return `
                    <div class="cand-row ${c.on ? 'on' : ''}">
                      <span class="chk ${c.on ? 'on' : ''}" data-opt-chk="${idx}" style="cursor:pointer;">${c.on ? '✓' : ''}</span>
                      <span class="app-ico sm">${c.ico}</span>
                      <div class="cand-mid">
                        <div style="display:flex;align-items:center;gap:7px;">
                          <span class="cand-name">${esc(c.name)}</span>
                          ${c.white ? '<span class="badge cyan" style="height:18px;font-size:10.5px;">Sempre</span>' : ''}
                        </div>
                        <div class="cand-why">${esc(c.why)}</div>
                        <div class="cand-bar"><i class="${barCls}" style="width:${pct}%;"></i></div>
                      </div>
                      <div class="cand-mem">
                        <strong style="color:${c.on ? 'var(--ok)' : 'var(--text)'};">${fmtGb(c.ram)}</strong>
                        <span>${c.cpu.toFixed(1).replace('.', ',')}% CPU${c.vram > 0 ? ` · ${c.vram} MB VRAM` : ''}</span>
                      </div>
                      <div style="display:flex;gap:6px;flex:none;">
                        <button class="btn sm" data-opt-black="${idx}">Proteger</button>
                        ${!c.white ? `<button class="btn sm" data-opt-white="${idx}">Sempre</button>` : ''}
                      </div>
                    </div>
                  `;
                }).join('')}
              </div>

              ${state.optStubborn ? `
                <div class="warn-banner" style="justify-content:space-between;margin-top:8px;">
                  <span>Não fecharam: Discord, SteamWebHelper</span>
                  <button class="btn sm danger" data-toast="Encerra à força os programas que não responderam">Forçar</button>
                </div>
              ` : ''}

              <div style="font-size:12px;color:var(--muted);margin-top:10px;padding-top:9px;border-top:1px solid var(--line);">
                Pede para o programa fechar normalmente, então trabalho não salvo gera o aviso dele. Forçar é uma opção à parte.
              </div>
            </div>
          </div>

          <div class="opt-right">
            <div class="card" style="flex:1;min-height:0;display:flex;flex-direction:column;">
              <div class="card-head" style="margin-bottom:8px;">
                <div>
                  <h2 class="card-title" style="font-size:14px;">Blacklist</h2>
                  <div class="card-sub">Nunca fechar</div>
                </div>
                <span class="badge">${state.blacklist.length}</span>
              </div>
              <div style="flex:1;overflow-y:auto;display:flex;flex-direction:column;gap:4px;">
                ${state.blacklist.map((b, i) => `
                  <div style="display:flex;align-items:center;gap:8px;padding:5px 7px;border-radius:7px;background:var(--bg);border:1px solid var(--line);">
                    <span class="app-ico sm">${b.ico}</span>
                    <span style="flex:1;font-size:13px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(b.name)}</span>
                    <button class="btn sm" style="width:24px;height:24px;padding:0;" data-rm-black="${i}">×</button>
                  </div>
                `).join('')}
              </div>
            </div>

            <div class="card" style="flex:1;min-height:0;display:flex;flex-direction:column;">
              <div class="card-head" style="margin-bottom:8px;">
                <div>
                  <h2 class="card-title" style="font-size:14px;">Whitelist</h2>
                  <div class="card-sub">Sempre fechar ao otimizar</div>
                </div>
                <span class="badge cyan">${state.whitelist.length}</span>
              </div>
              <div style="flex:1;overflow-y:auto;display:flex;flex-direction:column;gap:4px;">
                ${state.whitelist.map((w, i) => `
                  <div style="display:flex;align-items:center;gap:8px;padding:5px 7px;border-radius:7px;background:var(--bg);border:1px solid var(--line);">
                    <span class="app-ico sm">${w.ico}</span>
                    <span style="flex:1;font-size:13px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(w.name)}</span>
                    <button class="btn sm" style="width:24px;height:24px;padding:0;" data-rm-white="${i}">×</button>
                  </div>
                `).join('')}
              </div>
            </div>

            <div class="card active-cyan" style="flex:none;">
              <div class="card-head" style="margin-bottom:6px;">
                <h2 class="card-title" style="font-size:14px;">Detecção automática</h2>
                <span class="badge cyan">Local</span>
              </div>
              ${state.optSuggestion ? `
                <div style="font-size:12.5px;color:var(--text2);line-height:1.4;margin-bottom:10px;">
                  Telegram ficou 5 dias aberto sem você usar. Colocar na whitelist?
                </div>
                <div style="display:grid;grid-template-columns:1fr 1fr;gap:8px;">
                  <button class="btn sm primary" id="opt-sug-yes">Sim</button>
                  <button class="btn sm" id="opt-sug-no">Não</button>
                </div>
              ` : `
                <div style="font-size:12.5px;color:var(--text2);line-height:1.4;">
                  Sem sugestões agora. O Prisma aprende com o que você usa.
                </div>
              `}
            </div>
          </div>
        </div>
      `;
    },
    bind(el, ctx) {
      el.querySelectorAll('[data-opt-chk]').forEach((n) => {
        n.addEventListener('click', () => { const c = state.cands[+n.dataset.optChk]; c.on = !c.on; ctx.rerender(); });
      });
      el.querySelectorAll('[data-opt-black]').forEach((b) => {
        b.addEventListener('click', () => {
          const [c] = state.cands.splice(+b.dataset.optBlack, 1);
          state.blacklist.push({ exe: c.exe, name: c.name, ico: c.ico });
          ctx.toast(`${c.name} movido para a Blacklist`);
          ctx.rerender();
        });
      });
      el.querySelectorAll('[data-opt-white]').forEach((b) => {
        b.addEventListener('click', () => {
          const c = state.cands[+b.dataset.optWhite];
          c.white = true;
          c.why = 'Sempre fechar (whitelist)';
          if (!state.whitelist.some((x) => x.exe === c.exe)) state.whitelist.push({ exe: c.exe, name: c.name, ico: c.ico });
          ctx.toast(`${c.name} adicionado à Whitelist`);
          ctx.rerender();
        });
      });
      el.querySelectorAll('[data-rm-black]').forEach((b) => {
        b.addEventListener('click', () => { state.blacklist.splice(+b.dataset.rmBlack, 1); ctx.rerender(); });
      });
      el.querySelectorAll('[data-rm-white]').forEach((b) => {
        b.addEventListener('click', () => { state.whitelist.splice(+b.dataset.rmWhite, 1); ctx.rerender(); });
      });
      el.querySelector('#opt-sug-yes')?.addEventListener('click', () => {
        state.whitelist.push({ exe: 'Telegram.exe', name: 'Telegram', ico: 'Tg' });
        state.optSuggestion = false;
        ctx.toast('Telegram adicionado à Whitelist');
        ctx.rerender();
      });
      el.querySelector('#opt-sug-no')?.addEventListener('click', () => {
        state.optSuggestion = false;
        ctx.rerender();
      });
    },
  };

  return {
    state,
    plans: PLANS,
    activePlanId,
    screens: [screenShell, screenHome, screenEnergy, screenPlanEdit, screenOptimize],
  };
})();

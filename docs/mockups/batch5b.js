// Lote 5B — Mockups 100% fiéis às funções reais de:
// 6) Configurações (src/pages/adjust.rs + src/pages/mod.rs + src/cfg_bundle.rs)
// 7) Guia (src/pages/guide.rs + docs/guide/GUIA.md)
// 8) Reportar bug (src/pages/report.rs + src/report.rs)
// 9) Novidades (src/pages/news.rs + CHANGELOG.md)
// 10) Boas-vindas & Seletor (src/pages/welcome.rs + src/pages/picker.rs + src/sys/catalog.rs)

window.PRISMA_BATCH5B = (() => {
  const APP_VERSION = '2.5.9';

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

  function logoSvg(size = 26) {
    if (typeof window !== 'undefined' && typeof window.PRISMA_LOGO_SVG === 'function') {
      return window.PRISMA_LOGO_SVG(size);
    }
    return `<svg width="${size}" height="${size}" viewBox="0 0 24 24" fill="none" aria-hidden="true">
      <line x1="2" y1="13" x2="7.5" y2="11.5" stroke="#eef1f7" stroke-width="1.6" stroke-linecap="round"/>
      <polygon points="12,3.5 19.2,18.2 4.8,18.2" fill="rgba(114,198,255,0.12)" stroke="#8cd3ff" stroke-width="1.5" stroke-linejoin="round"/>
      <line x1="15.8" y1="10.2" x2="22" y2="8.2" stroke="#72c6ff" stroke-width="1.5" stroke-linecap="round"/>
      <line x1="16.5" y1="12.2" x2="22" y2="12.2" stroke="#56e39f" stroke-width="1.5" stroke-linecap="round"/>
      <line x1="17.2" y1="14.2" x2="22" y2="16.2" stroke="#ffb469" stroke-width="1.5" stroke-linecap="round"/>
    </svg>`;
  }

  function switchHtml(id, checked, label, extra = '', disabled = false) {
    const dim = disabled ? 'opacity:0.55;cursor:default;' : '';
    return `<label class="switch-wrap" id="${id}" ${extra} style="${dim}">
      <span class="switch ${checked ? 'on' : ''}"></span>
      ${label ? `<span>${esc(label)}</span>` : ''}
    </label>`;
  }

  function chkHtml(id, checked, label, extra = '') {
    return `<label class="check-row" id="${id}" ${extra}>
      <span class="chk ${checked ? 'on' : ''}">${checked ? '✓' : ''}</span>
      ${label ? `<span>${esc(label)}</span>` : ''}
    </label>`;
  }

  // Formata **negrito** e `código` com escape seguro
  function richText(raw) {
    let s = esc(raw);
    s = s.replace(/\*\*([^*]+)\*\*/g, '<strong style="color:var(--text);font-weight:600;">$1</strong>');
    s = s.replace(/`([^`]+)`/g, '<code style="background:var(--bg);border:1px solid var(--border);padding:1px 5px;border-radius:4px;font-size:12px;color:var(--accent);">$1</code>');
    return s;
  }

  // ==================== DADOS COMPARTILHADOS (i18n, NAV, Feature::ALL) ====================
  const LANG_NAMES = ['Português (Brasil)', 'English', 'Español', 'Русский', '简体中文'];
  const TOAST_SECS = [2, 3, 4, 5, 7, 10, 15, 20, 30];

  // Ordem e descrições exatas de NAV (src/pages/mod.rs:425-456)
  const NAV_FUNC_GROUPS = [
    {
      name: 'Sistema',
      items: [
        { key: 'monitor', label: 'Monitor', always: true, desc: 'Programas abertos, uso do PC e fechar o que travou.' },
        { key: 'perf', label: 'Desempenho', desc: 'Gráficos de processador, placa de vídeo, memória, discos e rede.' },
        { key: 'storage', label: 'Discos e redes', desc: 'Tudo que está ligado no PC, em tempo real.' },
        { key: 'analyze', label: 'Espaço em disco', desc: 'O que ocupa espaço em cada disco, pasta por pasta.' },
        { key: 'startup', label: 'Inicialização', desc: 'Programas que abrem com o Windows, para ligar ou desligar.' },
        { key: 'services', label: 'Serviços', desc: 'Serviços do Windows, com o que cada um faz.' },
        { key: 'uninstall', label: 'Desinstalar', desc: 'Remove programas e as sobras que eles deixam.' },
      ],
    },
    {
      name: 'Manutenção',
      items: [
        { key: 'search', label: 'Pesquisar', desc: 'Acha arquivos e pastas pelo nome em todos os discos, enquanto você digita.' },
        { key: 'diag', label: 'Diagnóstico', desc: 'Varredura determinística de hardware, discos, boot, memória, GPU e energia.' },
        { key: 'tweaks', label: 'Ajustes do Windows', desc: 'Só o que tem efeito comprovado. Tudo pode ser desfeito.' },
        { key: 'tools', label: 'Ferramentas', desc: 'O que o Windows esconde em linha de comando, com resultado em português.' },
        { key: 'copies', label: 'Cópias', desc: 'Cópias com pausa e conferência, e listas para rodar na hora marcada.' },
        { key: 'backup', label: 'Backup', desc: 'Envia as pastas e arquivos que você escolher para o seu Google Drive.' },
        { key: 'updates', label: 'Atualizações', desc: 'Avisa quando sai driver da NVIDIA ou atualização do Windows e diz se vale instalar.' },
        { key: 'optimize', label: 'Otimizar', desc: 'Fecha programas parados antes de jogar. Nada é fechado sem você confirmar.' },
        { key: 'energy', label: 'Energia', desc: 'Troca o plano de energia sozinho entre repouso, carga alta e jogo.' },
      ],
    },
    {
      name: 'Jogos e tela',
      items: [
        { key: 'games', label: 'Jogos', desc: 'Os ajustes de cada jogo num lugar só: medidor, HDR, som, controle, shader e driver.' },
        { key: 'meter', label: 'Medidor', desc: 'Leitor de performance, limitador de FPS e HDR automático por jogo.' },
        { key: 'fullscreen', label: 'Fullscreenizer', desc: 'Deixa a janela em foco em tela cheia sem bordas. O mesmo atalho desfaz.' },
        { key: 'hdr', label: 'HDR', desc: 'O que a tela, o perfil e o Windows estão informando, e a calibração própria.' },
        { key: 'nvidia', label: 'Driver NVIDIA', badge: 'GPU NVIDIA', desc: 'Ajustes do driver da NVIDIA para cada jogo.' },
        { key: 'capture', label: 'Captura', desc: 'Fotos, gravação da tela e replay dos últimos segundos. Tudo fica no seu PC.' },
        { key: 'share', label: 'Compartilhar tela', desc: 'Acesso remoto e co-op pela internet, sem conta. Em teste.' },
        { key: 'shaders', label: 'Shaders', desc: 'Filtros do RetroArch por cima de qualquer jogo: CRT, scanlines, nitidez.' },
      ],
    },
    {
      name: 'Entrada e som',
      items: [
        { key: 'volume', label: 'Som', desc: 'Volume, aparelhos e equalizador de cada saída e de cada programa.' },
        { key: 'controllers', label: 'Controles', desc: 'Botões, macros, menu radial e teclado na tela para controles.' },
        { key: 'shortcuts', label: 'Atalhos', desc: 'Atalhos globais para abrir programas e funções do Prisma.' },
      ],
    },
    {
      name: 'Prisma',
      items: [
        { key: 'reminders', label: 'Lembretes', desc: 'Alertas agendados com som, prioridade configurável, gatilhos, Telegram e sincronização.' },
        { key: 'widget', label: 'Widget', desc: 'Uso, temperatura, plano de energia, HDR e VRR por cima de tudo.' },
        { key: 'adjust', label: 'Configurações', always: true, desc: 'Início com o Windows, permissões, idioma, atalhos gerais e funções.' },
      ],
    },
  ];

  // As 15 funções exportáveis reais (src/cfg_bundle.rs Feature::ALL)
  const BUNDLE_FEATURES = [
    { id: 'general', label: 'Geral', funcKeys: [] },
    { id: 'shortcuts', label: 'Atalhos', funcKeys: ['shortcuts'] },
    { id: 'fullscreen', label: 'Fullscreen', funcKeys: ['fullscreen'] },
    { id: 'sound_eq', label: 'Som/EQ', funcKeys: ['volume'] },
    { id: 'monitor_hdr', label: 'Monitor/HDR', funcKeys: ['meter', 'hdr'] },
    { id: 'energy', label: 'Energia', funcKeys: ['energy'] },
    { id: 'nvidia', label: 'NVIDIA', funcKeys: ['nvidia'] },
    { id: 'capture', label: 'Captura', funcKeys: ['capture'] },
    { id: 'controllers', label: 'Controles', funcKeys: ['controllers'] },
    { id: 'games', label: 'Jogos', funcKeys: ['games'] },
    { id: 'optimize', label: 'Otimizar', funcKeys: ['optimize'] },
    { id: 'shaders', label: 'Shaders', funcKeys: ['shaders'] },
    { id: 'reminders', label: 'Lembretes', funcKeys: ['reminders'] },
    { id: 'backup', label: 'Backup (pastas/regras)', funcKeys: ['backup'] },
    { id: 'share', label: 'Compartilhar (opções)', funcKeys: ['share'] },
  ];

  const REPORT_AREAS = [
    ...NAV_FUNC_GROUPS.flatMap((g) => g.items.map((it) => it.label)),
    'Outra coisa',
  ];

  // Estado compartilhado de funções ligadas/desligadas (usado por Configurações -> Funções e Boas-vindas Passo 2)
  function defaultFuncsOff() {
    return new Set();
  }

  // ============================================================================
  // TELA 6 — CONFIGURAÇÕES (src/pages/adjust.rs + mod.rs + cfg_bundle.rs)
  // ============================================================================
  const HK_FORCE_OPTS = ['Alt+F4', 'Ctrl+Alt+F4', 'Nenhum'];
  const HK_OPT_OPTS = ['Ctrl+Alt+O', 'Ctrl+Shift+O', 'Nenhum'];
  const HK_EXP_OPTS = ['Nenhum', 'Ctrl+Alt+Backspace', 'Ctrl+Shift+E'];
  const HK_SHOW_OPTS = ['Nenhum', 'Ctrl+Alt+Home', 'Ctrl+Shift+P'];

  const adjSt = {
    tab: 0, // 0 Geral, 1 Funções, 2 Exportar
    installed: true,
    elevated: true,
    autostart: true,
    alwaysAdmin: true,
    explorerMenu: true,
    replacesTm: true,
    tmHook: false,
    pasteMenuOn: true,
    pasteKey: false,
    delKey: false,
    hkForceIdx: 0,
    hkOptIdx: 0,
    hkExpIdx: 0,
    hkShowIdx: 0,
    recordingHk: null,
    hkErrors: [],
    toastSecs: 3,
    lang: 0,
    updPhase: 'latest', // 'idle' | 'checking' | 'latest' | 'available' | 'downloading' | 'installing' | 'failed'
    updVersion: '2.6.0',
    updPct: 68,
    updErr: 'Sem resposta do GitHub. Tente de novo em instantes.',
    updAuto: true,
    welcomeOn: false,
    funcsOff: defaultFuncsOff(),
    funcsQuery: '',
    exportSel: new Set(BUNDLE_FEATURES.map((f) => f.id)),
    lastImport: null,
    importPreview: null,
    modal: null, // null | 'defaults' | 'install' | 'tm-on' | 'tm-off' | 'tm-refused' | 'paste-key-on' | 'del-key-on' | 'explorer' | 'upd-go'
  };

  function makeSamplePreview() {
    return {
      fileName: 'pc-sala-2026.prisma-cfg.zip',
      pcName: 'PC-SALA',
      appVersion: APP_VERSION,
      available: ['general', 'shortcuts', 'fullscreen', 'sound_eq', 'monitor_hdr', 'energy', 'nvidia', 'capture', 'controllers', 'games', 'shaders', 'reminders'],
      selected: new Set(['general', 'shortcuts', 'fullscreen', 'sound_eq', 'monitor_hdr', 'energy', 'nvidia', 'capture', 'controllers', 'games', 'shaders', 'reminders']),
      paths: {
        adapted: 14,
        unmatched: 1,
        adaptedSamples: [
          ['E:\\SteamLibrary\\steamapps\\common\\Elden Ring\\Game\\eldenring.exe', 'D:\\Jogos\\Steam\\steamapps\\common\\Elden Ring\\Game\\eldenring.exe'],
          ['C:\\Users\\Ana\\AppData\\Local\\Programs\\OBS\\obs64.exe', 'C:\\Program Files\\obs-studio\\bin\\64bit\\obs64.exe'],
        ],
        unmatchedSamples: ['F:\\JogosAntigos\\EmuladorX\\emux.exe'],
      },
    };
  }

  function renderFuncsGrid(prefix, query, funcsOff) {
    const q = fold(query).trim();
    const totalOptional = NAV_FUNC_GROUPS.flatMap((g) => g.items).filter((i) => !i.always).length;
    const activeOptional = totalOptional - funcsOff.size;

    const groupsHtml = NAV_FUNC_GROUPS.map((g) => {
      const filtered = g.items.filter((it) => !q || fold(`${it.label} ${it.desc} ${g.name}`).includes(q));
      if (!filtered.length) return '';
      return `
        <div style="margin-bottom:14px;">
          <div style="display:flex;align-items:center;justify-content:space-between;margin-bottom:8px;">
            <span style="font-size:12px;font-weight:600;text-transform:uppercase;letter-spacing:0.05em;color:var(--muted);">${esc(g.name)}</span>
            <span style="font-size:11.5px;color:var(--muted);">${filtered.filter((i) => i.always || !funcsOff.has(i.key)).length} / ${filtered.length} ativas</span>
          </div>
          <div class="grid-2" style="gap:10px;">
            ${filtered
              .map((it) => {
                const on = it.always || !funcsOff.has(it.key);
                if (it.always) {
                  return `
                    <div class="switch-tile on" style="cursor:default;opacity:0.92;">
                      <div style="min-width:0;">
                        <div class="st-title" style="display:flex;align-items:center;gap:8px;">
                          <span>${esc(it.label)}</span>
                          <span class="badge cyan">Sempre ativa</span>
                        </div>
                        <div class="st-sub">${esc(it.desc)}</div>
                      </div>
                      <span class="switch on" style="opacity:0.6;"></span>
                    </div>`;
                }
                return `
                  <div class="switch-tile ${on ? 'on' : ''}" data-${prefix}-func="${esc(it.key)}">
                    <div style="min-width:0;">
                      <div class="st-title" style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
                        <span>${esc(it.label)}</span>
                        ${it.badge ? `<span class="badge">${esc(it.badge)}</span>` : ''}
                        ${!on ? '<span class="badge warn">Desligada</span>' : ''}
                      </div>
                      <div class="st-sub">${esc(it.desc)}</div>
                    </div>
                    <span class="switch ${on ? 'on' : ''}"></span>
                  </div>`;
              })
              .join('')}
          </div>
        </div>`;
    }).join('');

    return {
      totalOptional,
      activeOptional,
      html: groupsHtml || '<div class="card" style="color:var(--muted);font-size:13.5px;">Nenhuma função encontrada para essa busca.</div>',
    };
  }

  const screenAdjust = {
    id: 'adjust',
    navPage: 'Adjust',
    label: '6. Configurações',
    rustFile: 'src/pages/adjust.rs + src/pages/mod.rs + src/cfg_bundle.rs',
    source: 'src/pages/adjust.rs + src/pages/mod.rs + src/cfg_bundle.rs',
    states: [
      {
        id: 'installed',
        label: 'Geral (Instalado + Admin)',
        apply: () => {
          adjSt.tab = 0;
          adjSt.installed = true;
          adjSt.elevated = true;
          adjSt.autostart = true;
          adjSt.alwaysAdmin = true;
          adjSt.explorerMenu = true;
          adjSt.replacesTm = true;
          adjSt.tmHook = false;
          adjSt.pasteMenuOn = true;
          adjSt.pasteKey = false;
          adjSt.delKey = false;
          adjSt.hkErrors = [];
          adjSt.updPhase = 'latest';
          adjSt.updAuto = true;
          adjSt.welcomeOn = false;
          adjSt.modal = null;
          adjSt.importPreview = null;
        },
      },
      {
        id: 'portable-upd',
        label: 'Portátil + atualização + conflito',
        apply: () => {
          adjSt.tab = 0;
          adjSt.installed = false;
          adjSt.elevated = false;
          adjSt.autostart = false;
          adjSt.alwaysAdmin = false;
          adjSt.explorerMenu = false;
          adjSt.replacesTm = false;
          adjSt.tmHook = false;
          adjSt.pasteMenuOn = false;
          adjSt.pasteKey = false;
          adjSt.delKey = false;
          adjSt.hkErrors = ['Ctrl+Alt+O (Otimizar): já usado por outro programa no Windows.'];
          adjSt.updPhase = 'available';
          adjSt.updVersion = '2.6.0';
          adjSt.updAuto = true;
          adjSt.welcomeOn = true;
          adjSt.modal = null;
          adjSt.importPreview = null;
        },
      },
      {
        id: 'funcs',
        label: 'Aba Funções (ligar/desligar)',
        apply: () => {
          adjSt.tab = 1;
          adjSt.funcsQuery = '';
          adjSt.funcsOff = new Set(['shaders', 'reminders']);
          adjSt.modal = null;
        },
      },
      {
        id: 'export',
        label: 'Aba Exportar (.prisma-cfg.zip)',
        apply: () => {
          adjSt.tab = 2;
          adjSt.importPreview = null;
          adjSt.exportSel = new Set(BUNDLE_FEATURES.map((f) => f.id));
          adjSt.lastImport = { functions: 10, reEnabled: 2, adapted: 14, unmatched: 1 };
          adjSt.modal = null;
        },
      },
      {
        id: 'import-preview',
        label: 'Prévia de importação (pacote)',
        apply: () => {
          adjSt.tab = 2;
          adjSt.funcsOff = new Set(['shaders', 'reminders']);
          adjSt.importPreview = makeSamplePreview();
          adjSt.modal = null;
        },
      },
    ],
    audit: [
      '<strong>Cabeçalho e abas (<code>adjust.rs:8-31</code>):</strong> 3 abas reais (<code>Geral</code>, <code>Funções</code>, <code>Exportar</code>) + botão <code>Padrão</code> na aba Geral com confirmação do que volta ao padrão',
      '<strong>Instalação e permissões (<code>adjust.rs:33-84</code>):</strong> modo <code>Versão instalada</code> (badges <code>Instalado</code> + <code>Admin</code>, switches <code>Iniciar com o Windows</code>, <code>Sempre abrir como administrador</code>, <code>Menu do Prisma no botão direito do Explorer</code> com tooltip dos 4 itens) vs <code>Versão portátil</code> (<code>PrismaData</code>, CTA <code>Instalar no PC</code>, <code>Reabrir como administrador</code>)',
      '<strong>Gerenciador de Tarefas (<code>adjust.rs:86-131</code>):</strong> <code>Substituir o Gerenciador de Tarefas</code> com estados realistas (<code>Ligado</code>, <code>Ligado pelo atalho</code> quando o Windows bloqueia IFEO, <code>Desligado</code>, travado na portátil por segurança) e confirmações <code>Ativar</code>/<code>Desativar</code>',
      '<strong>Colar e apagar no Explorer (<code>adjust.rs:133-162</code>, <code>252-282</code>):</strong> cartão <code>Colar com o Prisma</code> + switches pílula <code>Ctrl+V nas pastas do Explorer cola pelo Prisma</code> e <code>Shift+Del nas pastas do Explorer apaga pelo Prisma</code> com modais de confirmação reais antes de ligar',
      '<strong>Atalhos gerais, idioma e avisos (<code>adjust.rs:163-250</code>):</strong> hotkeys reais (<code>Fechar à força</code>, <code>Atalho de Otimizar</code>, <code>Reiniciar o Explorer</code> com botão imediato + confirmação, <code>Mostrar ou esconder o Prisma</code>), banner <code>Atalhos que não funcionaram</code>, seletor <code>Tempo dos avisos</code> (<code>2–30 s</code> com toast de exemplo) e <code>Idioma</code> (5 idiomas de <code>i18n::NAMES</code>)',
      '<strong>Atualizações do Prisma (<code>adjust.rs:291-355</code>):</strong> versão <code>2.5.9</code>, links <code>Novidades</code>, <code>GitHub</code> e <code>Made by Maliquem</code>, fases (<code>Idle</code>, <code>Checking</code>, <code>Latest</code>, <code>Available</code>, <code>Downloading</code>, <code>Failed</code>), switches <code>Procurar atualizações sozinho, uma vez por dia</code> e <code>Mostrar as boas-vindas ao abrir</code>',
      '<strong>Aba Funções (<code>mod.rs:902-944</code>):</strong> todas as 30 páginas dos 5 grupos com switches pílula em <code>.switch-tile</code>, busca rápida e proteção das páginas <code>Sempre ativa</code> (<code>Monitor</code> e <code>Configurações</code>)',
      '<strong>Aba Exportar / Importar (<code>adjust.rs:361-664</code>, <code>cfg_bundle.rs</code>):</strong> aviso de <code>Privacidade garantida</code>, seleção em lote das 15 <code>Feature::ALL</code> para <code>.prisma-cfg.zip</code>, último resultado e prévia completa de importação com aviso de <code>Funções desligadas neste PC</code>, <code>Caminhos de jogos e programas</code> adaptados/sem correspondência e ações <code>Religar e aplicar</code> / <code>Importar mantendo desligadas</code>',
    ],
    render(ctx) {
      const sub =
        adjSt.tab === 2
          ? 'Exportar e importar configurações por função (.prisma-cfg.zip).'
          : adjSt.tab === 1
          ? 'Ligue ou desligue cada função do Prisma. Desligada, some da barra lateral e para de rodar.'
          : 'Início com o Windows, permissões, integrações, atalhos gerais e atualizações.';

      // Modal ativo (se houver, o botão principal do modal assume o papel de .btn.primary)
      let modalHtml = '';
      const hasModal = Boolean(adjSt.modal);
      if (adjSt.modal === 'defaults') {
        modalHtml = `
          <div class="modal-backdrop" id="adj-m-bd" style="inset:0;">
            <div class="palette-modal" style="width:480px;padding:18px 20px;">
              <h3 class="card-title" style="margin-bottom:8px;">Voltar ao padrão?</h3>
              <p style="margin:0 0 16px;font-size:13.5px;color:var(--text2);line-height:1.5;">Volta os atalhos de Otimizar, Fechar à força, Reiniciar o Explorer e Mostrar ou esconder o Prisma, o idioma, o tempo dos avisos e a busca de atualização ao padrão.</p>
              <div style="display:flex;justify-content:flex-end;gap:8px;">
                <button class="btn sm" id="adj-m-no">Cancelar</button>
                <button class="btn sm primary" id="adj-m-yes">Voltar ao padrão</button>
              </div>
            </div>
          </div>`;
      } else if (adjSt.modal === 'install') {
        modalHtml = `
          <div class="modal-backdrop" id="adj-m-bd" style="inset:0;">
            <div class="palette-modal" style="width:480px;padding:18px 20px;">
              <h3 class="card-title" style="margin-bottom:8px;">Instalar no PC?</h3>
              <p style="margin:0 0 16px;font-size:13.5px;color:var(--text2);line-height:1.5;">O Prisma vai para Arquivos de Programas e reabre de lá. O Windows pede permissão de administrador.</p>
              <div style="display:flex;justify-content:flex-end;gap:8px;">
                <button class="btn sm" id="adj-m-no">Cancelar</button>
                <button class="btn sm primary" id="adj-m-yes">Instalar agora</button>
              </div>
            </div>
          </div>`;
      } else if (adjSt.modal === 'tm-on' || adjSt.modal === 'tm-off') {
        const turningOn = adjSt.modal === 'tm-on';
        modalHtml = `
          <div class="modal-backdrop" id="adj-m-bd" style="inset:0;">
            <div class="palette-modal" style="width:480px;padding:18px 20px;">
              <h3 class="card-title" style="margin-bottom:8px;">${turningOn ? 'Substituir o Gerenciador de Tarefas?' : 'Devolver o Gerenciador de Tarefas?'}</h3>
              <p style="margin:0 0 16px;font-size:13.5px;color:var(--text2);line-height:1.5;">${
                turningOn
                  ? 'Ctrl+Shift+Esc passa a abrir o Prisma. Dá para desfazer aqui a qualquer momento.'
                  : 'Ctrl+Shift+Esc volta a abrir o Gerenciador de Tarefas do Windows.'
              }</p>
              <div style="display:flex;justify-content:flex-end;gap:8px;">
                <button class="btn sm" id="adj-m-no">Cancelar</button>
                <button class="btn sm primary" id="adj-m-yes">${turningOn ? 'Ativar' : 'Devolver'}</button>
              </div>
            </div>
          </div>`;
      } else if (adjSt.modal === 'paste-key-on') {
        modalHtml = `
          <div class="modal-backdrop" id="adj-m-bd" style="inset:0;">
            <div class="palette-modal" style="width:500px;padding:18px 20px;">
              <h3 class="card-title" style="margin-bottom:8px;">Substituir a cópia do Windows?</h3>
              <p style="margin:0 0 16px;font-size:13.5px;color:var(--text2);line-height:1.5;">Com o Prisma aberto, o Ctrl+V nas pastas do Explorer cola pela janela de cópia do Prisma. Arrastar com o mouse e o Colar do menu continuam com o Windows. Dá para desligar em Configurações ou em Cópias a qualquer hora.</p>
              <div style="display:flex;justify-content:flex-end;gap:8px;">
                <button class="btn sm" id="adj-m-no">Cancelar</button>
                <button class="btn sm primary" id="adj-m-yes">Ativar Ctrl+V</button>
              </div>
            </div>
          </div>`;
      } else if (adjSt.modal === 'del-key-on') {
        modalHtml = `
          <div class="modal-backdrop" id="adj-m-bd" style="inset:0;">
            <div class="palette-modal" style="width:520px;padding:18px 20px;">
              <h3 class="card-title" style="margin-bottom:8px;color:var(--warn);">Apagar para sempre com o Shift+Del?</h3>
              <p style="margin:0 0 16px;font-size:13.5px;color:var(--text2);line-height:1.5;">Com o Prisma aberto, o Shift+Del nas pastas do Explorer e na Área de Trabalho apaga pelo Prisma, mais rápido que o Windows. Não passa pela Lixeira e não tem como recuperar. Como administrador, passa por cima das permissões, até em pastas como WindowsApps. Cada Shift+Del pede confirmação antes. O Del comum continua mandando para a Lixeira.</p>
              <div style="display:flex;justify-content:flex-end;gap:8px;">
                <button class="btn sm" id="adj-m-no">Cancelar</button>
                <button class="btn sm warn" id="adj-m-yes">Ativar Shift+Del do Prisma</button>
              </div>
            </div>
          </div>`;
      } else if (adjSt.modal === 'explorer') {
        modalHtml = `
          <div class="modal-backdrop" id="adj-m-bd" style="inset:0;">
            <div class="palette-modal" style="width:460px;padding:18px 20px;">
              <h3 class="card-title" style="margin-bottom:8px;">Reiniciar o Explorer?</h3>
              <p style="margin:0 0 16px;font-size:13.5px;color:var(--text2);line-height:1.5;">A barra de tarefas e as janelas de pasta abertas fecham e o Explorer volta sozinho em alguns segundos.</p>
              <div style="display:flex;justify-content:flex-end;gap:8px;">
                <button class="btn sm" id="adj-m-no">Cancelar</button>
                <button class="btn sm primary" id="adj-m-yes">Reiniciar agora</button>
              </div>
            </div>
          </div>`;
      } else if (adjSt.modal === 'upd-go') {
        modalHtml = `
          <div class="modal-backdrop" id="adj-m-bd" style="inset:0;">
            <div class="palette-modal" style="width:480px;padding:18px 20px;">
              <h3 class="card-title" style="margin-bottom:8px;">Instalar a atualização?</h3>
              <p style="margin:0 0 16px;font-size:13.5px;color:var(--text2);line-height:1.5;">O Prisma vai baixar a versão ${esc(adjSt.updVersion)}, conferir a assinatura digital, reiniciar e continuar com as suas configurações.</p>
              <div style="display:flex;justify-content:flex-end;gap:8px;">
                <button class="btn sm" id="adj-m-no">Cancelar</button>
                <button class="btn sm primary" id="adj-m-yes">Baixar e instalar</button>
              </div>
            </div>
          </div>`;
      }

      let bodyHtml = '';

      if (adjSt.tab === 0) {
        // Garante no máximo 1 .btn.primary na tela inteira (incluindo modais)
        let primaryUsed = hasModal;
        const takePrimary = (want) => {
          if (want && !primaryUsed) {
            primaryUsed = true;
            return 'primary';
          }
          return '';
        };

        const modeTitle = adjSt.installed ? 'Versão instalada' : 'Versão portátil';
        const modeHint = adjSt.installed
          ? 'Em Arquivos de Programas, com atalho e entrada para desinstalar.'
          : 'Roda de qualquer pasta. As configurações ficam ao lado do programa, em PrismaData.';
        const installBtnCls = takePrimary(!adjSt.installed);
        const updAvailPrimary = takePrimary(adjSt.updPhase === 'available');
        const elevBtnCls = takePrimary(adjSt.installed && !adjSt.elevated);

        const tmOn = adjSt.replacesTm || adjSt.tmHook;
        const tmState = adjSt.replacesTm
          ? 'Ligado: Ctrl+Shift+Esc abre o Prisma.'
          : adjSt.tmHook
          ? 'Ligado pelo atalho: Ctrl+Shift+Esc abre o Prisma.'
          : adjSt.installed
          ? 'Desligado: Ctrl+Shift+Esc abre o Gerenciador de Tarefas do Windows.'
          : 'Desligado. Só na versão instalada, por segurança.';
        const tmUsable = tmOn || adjSt.installed;

        const pasteState = adjSt.pasteMenuOn
          ? 'Ligado: botão direito numa pasta, em Mostrar mais opções.'
          : 'Desligado. Cola o que foi copiado no Explorer com pausa, hash e lista de erros.';

        const updMsgMap = {
          idle: ['Busca só o GitHub do Prisma, sem enviar dados seus.', 'var(--text2)'],
          checking: ['Procurando…', 'var(--text2)'],
          latest: ['Você está na versão mais recente.', 'var(--ok)'],
          available: [`Versão ${adjSt.updVersion} disponível`, 'var(--accent)'],
          downloading: [`Baixando a atualização… ${adjSt.updPct}%`, 'var(--accent)'],
          installing: ['Instalando…', 'var(--accent)'],
          failed: [adjSt.updErr, 'var(--warn)'],
        };
        const [updText, updColor] = updMsgMap[adjSt.updPhase] || updMsgMap.idle;
        const updWorking = ['checking', 'downloading', 'installing'].includes(adjSt.updPhase);

        bodyHtml = `
          <!-- Cartão Herói: Instalação e Permissões -->
          <div class="card ${adjSt.installed ? 'active-ok' : 'active-cyan'}">
            <div class="card-head" style="margin-bottom:8px;">
              <div>
                <h2 class="card-title">${esc(modeTitle)}</h2>
                <div class="card-sub">${esc(modeHint)}</div>
              </div>
              <div style="display:flex;gap:6px;flex-wrap:wrap;align-items:center;">
                <span class="badge ${adjSt.installed ? 'ok' : 'cyan'}">${adjSt.installed ? 'Instalado' : 'Portátil'}</span>
                ${adjSt.elevated ? '<span class="badge ok">Admin</span>' : '<span class="badge warn">Sem Admin</span>'}
              </div>
            </div>
            ${
              adjSt.installed
                ? `
                  <div class="grid-2" style="gap:10px;margin-top:10px;">
                    <div style="display:flex;flex-direction:column;gap:10px;">
                      ${switchHtml('adj-auto', adjSt.autostart, 'Iniciar com o Windows')}
                      ${switchHtml('adj-expmenu', adjSt.explorerMenu, 'Menu do Prisma no botão direito do Explorer', 'title="Adiciona Pesquisar, Espaço em disco, Compartilhar no Prisma e Subir para o Drive ao botão direito do Explorer."')}
                    </div>
                    <div style="display:flex;flex-direction:column;gap:10px;justify-content:space-between;">
                      ${switchHtml('adj-admin', adjSt.alwaysAdmin, 'Sempre abrir como administrador')}
                      <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;">
                        <span style="font-size:12px;color:var(--muted);">Explorer: Pesquisar, Espaço em disco, Compartilhar e Subir para o Drive.</span>
                        ${!adjSt.elevated ? `<button class="btn sm ${elevBtnCls}" id="adj-elev">Reabrir como administrador</button>` : ''}
                      </div>
                    </div>
                  </div>`
                : `
                  <div style="font-size:13px;color:var(--text2);margin:8px 0 12px;">
                    Instalar libera o início com o Windows, o menu no botão direito do Explorer e a troca do Gerenciador de Tarefas.
                  </div>
                  <div style="display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap;">
                    <div style="display:flex;gap:8px;flex-wrap:wrap;align-items:center;">
                      <button class="btn ${installBtnCls}" id="adj-install">Instalar no PC</button>
                      ${!adjSt.elevated ? '<button class="btn" id="adj-elev">Reabrir como administrador</button>' : ''}
                    </div>
                    ${switchHtml('adj-admin', adjSt.alwaysAdmin, 'Sempre abrir como administrador')}
                  </div>`
            }
          </div>

          <!-- Integrações com o Windows -->
          <div class="grid-2">
            <div class="card ${tmOn ? 'active-ok' : ''}">
              <div class="card-head" style="margin-bottom:8px;">
                <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
                  <h2 class="card-title">Substituir o Gerenciador de Tarefas</h2>
                  <span class="badge ${tmOn ? 'ok' : ''}">${tmOn ? 'Ativo' : 'Desligado'}</span>
                </div>
                <button class="btn sm ${tmOn ? '' : 'ok'}" id="adj-tm" ${tmUsable ? '' : 'disabled'}>${tmOn ? 'Desativar' : 'Ativar'}</button>
              </div>
              <div style="font-size:13px;color:${tmOn ? 'var(--accent)' : 'var(--muted)'};">${esc(tmState)}</div>
              ${
                adjSt.tmHook
                  ? '<div class="warn-banner" style="margin-top:10px;">O Windows bloqueou a troca no Registro; o Prisma está interceptando Ctrl+Shift+Esc enquanto estiver aberto.</div>'
                  : ''
              }
            </div>

            <div class="card ${adjSt.pasteMenuOn || adjSt.pasteKey || adjSt.delKey ? 'active-cyan' : ''}">
              <div class="card-head" style="margin-bottom:8px;">
                <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
                  <h2 class="card-title">Colar com o Prisma</h2>
                  <span class="badge ${adjSt.pasteMenuOn ? 'ok' : ''}">${adjSt.pasteMenuOn ? 'Ativo' : 'Desligado'}</span>
                </div>
                <button class="btn sm ${adjSt.pasteMenuOn ? '' : 'ok'}" id="adj-paste-menu">${adjSt.pasteMenuOn ? 'Desativar' : 'Ativar'}</button>
              </div>
              <div style="font-size:13px;color:${adjSt.pasteMenuOn ? 'var(--accent)' : 'var(--muted)'};margin-bottom:10px;">${esc(pasteState)}</div>
              <div style="border-top:1px solid var(--line);padding-top:10px;display:flex;flex-direction:column;gap:9px;">
                ${switchHtml('adj-paste-key', adjSt.pasteKey, 'Ctrl+V nas pastas do Explorer cola pelo Prisma')}
                ${switchHtml('adj-del-key', adjSt.delKey, 'Shift+Del nas pastas do Explorer apaga pelo Prisma')}
              </div>
            </div>
          </div>

          <!-- Atalhos gerais & Preferências -->
          <div class="grid-2">
            <div class="card">
              <div class="card-head" style="margin-bottom:10px;">
                <div>
                  <h2 class="card-title">Atalhos gerais</h2>
                  <div class="card-sub">Clique em uma combinação para alternar ou gravar outro atalho.</div>
                </div>
              </div>
              <div style="display:flex;flex-direction:column;gap:10px;">
                <div class="kv-row" style="padding:4px 0 8px;">
                  <div style="min-width:0;">
                    <div style="font-size:13.5px;font-weight:500;color:var(--text);">Fechar à força</div>
                    <div style="font-size:12px;color:var(--muted);">Encerra na hora o programa em foco, mesmo travado. O que não foi salvo é perdido.</div>
                  </div>
                  <div class="hotkey-box ${adjSt.recordingHk === 'force' ? 'rec' : ''}" data-adj-hk="force" style="flex:none;">
                    <span>${adjSt.recordingHk === 'force' ? 'Pressione…' : esc(HK_FORCE_OPTS[adjSt.hkForceIdx])}</span>
                  </div>
                </div>
                <div class="kv-row" style="padding:4px 0 8px;">
                  <div style="min-width:0;">
                    <div style="font-size:13.5px;font-weight:500;color:var(--text);">Atalho de Otimizar</div>
                    <div style="font-size:12px;color:var(--muted);">Abre a lista de programas parados para liberar RAM.</div>
                  </div>
                  <div class="hotkey-box ${adjSt.recordingHk === 'opt' ? 'rec' : ''}" data-adj-hk="opt" style="flex:none;">
                    <span>${adjSt.recordingHk === 'opt' ? 'Pressione…' : esc(HK_OPT_OPTS[adjSt.hkOptIdx])}</span>
                  </div>
                </div>
                <div class="kv-row" style="padding:4px 0 8px;">
                  <div style="min-width:0;">
                    <div style="font-size:13.5px;font-weight:500;color:var(--text);">Reiniciar o Explorer</div>
                    <div style="font-size:12px;color:var(--muted);">Pede dois toques em 4 s para evitar acionamento acidental.</div>
                  </div>
                  <div style="display:flex;gap:6px;align-items:center;flex:none;">
                    <button class="btn sm" id="adj-explorer-now" title="Reiniciar agora">↻ Agora</button>
                    <div class="hotkey-box ${adjSt.recordingHk === 'exp' ? 'rec' : ''}" data-adj-hk="exp" style="min-width:128px;">
                      <span>${adjSt.recordingHk === 'exp' ? 'Pressione…' : esc(HK_EXP_OPTS[adjSt.hkExpIdx])}</span>
                    </div>
                  </div>
                </div>
                <div class="kv-row" style="padding:4px 0 2px;">
                  <div style="min-width:0;">
                    <div style="font-size:13.5px;font-weight:500;color:var(--text);">Mostrar ou esconder o Prisma</div>
                    <div style="font-size:12px;color:var(--muted);">Traz a janela para a frente, também minimizada ou na bandeja.</div>
                  </div>
                  <div class="hotkey-box ${adjSt.recordingHk === 'show' ? 'rec' : ''}" data-adj-hk="show" style="flex:none;">
                    <span>${adjSt.recordingHk === 'show' ? 'Pressione…' : esc(HK_SHOW_OPTS[adjSt.hkShowIdx])}</span>
                  </div>
                </div>
              </div>
              ${
                adjSt.hkErrors.length
                  ? `
                    <div class="warn-banner" style="margin-top:12px;flex-direction:column;align-items:flex-start;gap:4px;">
                      <strong style="font-size:12.5px;">Atalhos que não funcionaram</strong>
                      ${adjSt.hkErrors.map((e) => `<span style="color:var(--text2);font-size:12px;">• ${esc(e)}</span>`).join('')}
                    </div>`
                  : ''
              }
            </div>

            <div class="card">
              <div class="card-head" style="margin-bottom:10px;">
                <div>
                  <h2 class="card-title">Idioma, avisos e aparência</h2>
                  <div class="card-sub">Preferências gerais da janela e das notificações na tela.</div>
                </div>
              </div>
              <div class="grid-2" style="gap:10px;margin-bottom:12px;">
                <div>
                  <div style="font-size:12px;color:var(--text2);margin-bottom:5px;">Idioma</div>
                  <select class="select" id="adj-lang">
                    ${LANG_NAMES.map((n, i) => `<option value="${i}" ${adjSt.lang === i ? 'selected' : ''}>${esc(n)}</option>`).join('')}
                  </select>
                </div>
                <div>
                  <div style="font-size:12px;color:var(--text2);margin-bottom:5px;">Tempo dos avisos</div>
                  <select class="select" id="adj-toast-secs" title="Quanto tempo todo aviso do Prisma fica na tela. Padrão: 3 s.">
                    ${TOAST_SECS.map((s) => `<option value="${s}" ${adjSt.toastSecs === s ? 'selected' : ''}>${s} s${s === 3 ? ' (padrão)' : ''}</option>`).join('')}
                  </select>
                </div>
              </div>
              <div style="font-size:12px;color:var(--muted);margin-bottom:12px;">
                Em Espanhol, Russo e Chinês simplificado, o Guia e as Novidades permanecem em inglês.
              </div>
              <div style="border-top:1px solid var(--line);padding-top:10px;display:flex;flex-direction:column;gap:10px;">
                ${switchHtml('adj-welcome', adjSt.welcomeOn, 'Mostrar as boas-vindas ao abrir')}
                ${switchHtml('adj-compact', Boolean(ctx && ctx.compact), 'Menu lateral compacto (só ícones)')}
              </div>
            </div>
          </div>

          <!-- Atualizações do Prisma -->
          <div class="card ${adjSt.updPhase === 'available' ? 'active-cyan' : ''}">
            <div class="card-head" style="margin-bottom:8px;">
              <div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap;">
                <h2 class="card-title">Atualizações</h2>
                <span class="badge cyan">Versão ${APP_VERSION}</span>
                <button class="btn sm" id="adj-open-news" style="height:24px;padding:0 9px;font-size:12px;">Novidades</button>
                <button class="btn sm" data-toast="Abrindo github.com/maliquem/Prisma" style="height:24px;padding:0 9px;font-size:12px;">GitHub</button>
                <span data-toast="Abrindo github.com/maliquem" style="font-size:12px;color:var(--muted);cursor:pointer;">Made by Maliquem</span>
              </div>
              <div style="display:flex;align-items:center;gap:8px;">
                ${
                  adjSt.updPhase === 'available'
                    ? `<button class="btn ${updAvailPrimary || 'ok'}" id="adj-upd-go">Instalar a versão ${esc(adjSt.updVersion)}</button>`
                    : `<button class="btn" id="adj-upd-check" ${updWorking ? 'disabled' : ''}>${updWorking ? 'Verificando…' : 'Procurar agora'}</button>`
                }
              </div>
            </div>
            <div style="font-size:13px;color:${updColor};margin-bottom:${adjSt.updPhase === 'downloading' ? '8px' : '12px'};">${esc(updText)}</div>
            ${
              adjSt.updPhase === 'downloading'
                ? `<div class="bar-track" style="margin-bottom:12px;"><div class="bar-fill" style="width:${adjSt.updPct}%;"></div></div>`
                : ''
            }
            <div style="border-top:1px solid var(--line);padding-top:10px;display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap;">
              ${switchHtml('adj-upd-auto', adjSt.updAuto, 'Procurar atualizações sozinho, uma vez por dia')}
              <span style="font-size:12px;color:var(--muted);">Assinatura digital P-256 conferida antes de trocar o executável.</span>
            </div>
          </div>`;
      } else if (adjSt.tab === 1) {
        const fg = renderFuncsGrid('adj', adjSt.funcsQuery, adjSt.funcsOff);
        bodyHtml = `
          <div class="card" style="padding:12px 16px;flex:none;">
            <div style="display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap;">
              <div class="search-box" style="flex:1;min-width:220px;max-width:380px;height:34px;">
                <span style="color:var(--muted);">⌕</span>
                <input id="adj-func-search" type="text" value="${esc(adjSt.funcsQuery)}" placeholder="Filtrar função por nome ou descrição…">
                ${adjSt.funcsQuery ? '<button class="btn sm" id="adj-func-clear" style="height:22px;padding:0 6px;border:0;background:transparent;color:var(--muted);">✕</button>' : ''}
              </div>
              <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
                <span class="badge ${adjSt.funcsOff.size === 0 ? 'ok' : 'cyan'}">${fg.activeOptional} de ${fg.totalOptional} opcionais ativas</span>
                ${adjSt.funcsOff.size > 0 ? '<button class="btn sm" id="adj-funcs-all-on">Religar todas</button>' : ''}
              </div>
            </div>
          </div>
          <div class="pane-body" style="padding-right:2px;">
            ${fg.html}
          </div>`;
      } else {
        // Aba 2 — Exportar / Importar (.prisma-cfg.zip)
        const secCard = `
          <div class="card active-warn" style="padding:13px 16px;">
            <div class="card-head" style="margin-bottom:5px;">
              <h2 class="card-title" style="color:var(--warn);">Privacidade garantida</h2>
              <span class="badge warn">Privacidade</span>
            </div>
            <div style="font-size:12.5px;color:var(--text2);line-height:1.45;">
              Por segurança, chaves de IA, token do Telegram, conta Google, segredos de compartilhamento e identidade do PC nunca entram no arquivo exportado.
            </div>
          </div>`;

        if (!adjSt.importPreview) {
          const selCount = adjSt.exportSel.size;
          const last = adjSt.lastImport;
          const lastText = last
            ? last.reEnabled > 0
              ? `Última importação: ${last.functions} funções aplicadas · ${last.reEnabled} religadas · ${last.adapted} caminhos adaptados · ${last.unmatched} sem correspondência.`
              : `Última importação: ${last.functions} funções aplicadas · ${last.adapted} caminhos adaptados · ${last.unmatched} sem correspondência.`
            : '';

          bodyHtml = `
            ${secCard}
            <div class="card">
              <div class="card-head" style="margin-bottom:6px;">
                <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
                  <h2 class="card-title">Exportar configurações</h2>
                  <span class="badge cyan">.prisma-cfg.zip</span>
                </div>
                <div style="display:flex;gap:6px;">
                  <button class="btn sm" id="adj-exp-all">Marcar todas</button>
                  <button class="btn sm" id="adj-exp-none">Desmarcar</button>
                </div>
              </div>
              <div class="card-sub" style="margin-bottom:12px;">Escolha quais funções incluir no arquivo .prisma-cfg.zip.</div>
              <div class="grid-3" style="gap:9px 14px;margin-bottom:14px;">
                ${BUNDLE_FEATURES.map((f) => chkHtml(`adj-exp-${f.id}`, adjSt.exportSel.has(f.id), f.label, `data-exp-feat="${f.id}"`)).join('')}
              </div>
              <div style="border-top:1px solid var(--line);padding-top:12px;display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap;">
                <span style="font-size:13px;color:var(--muted);">${selCount} de ${BUNDLE_FEATURES.length} funções selecionadas</span>
                <button class="btn ${hasModal ? '' : 'primary'}" id="adj-exp-go" ${selCount === 0 ? 'disabled' : ''}>Exportar (.prisma-cfg.zip)…</button>
              </div>
            </div>

            <div class="card">
              <div class="card-head" style="margin-bottom:6px;">
                <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
                  <h2 class="card-title">Importar configurações</h2>
                  <span class="badge violet">.prisma-cfg.zip</span>
                </div>
                <button class="btn" id="adj-imp-open">Importar (.prisma-cfg.zip)…</button>
              </div>
              <div class="card-sub">Abra um pacote .prisma-cfg.zip para revisar as funções, religar funções desligadas e adaptar caminhos antes de aplicar.</div>
              ${lastText ? `<div style="margin-top:10px;font-size:12.5px;color:var(--accent);">${esc(lastText)}</div>` : ''}
            </div>`;
        } else {
          const pv = adjSt.importPreview;
          const availFeats = BUNDLE_FEATURES.filter((f) => pv.available.includes(f.id));
          const offSelected = availFeats.filter((f) => pv.selected.has(f.id) && f.funcKeys.some((k) => adjSt.funcsOff.has(k)));
          const canApply = pv.selected.size > 0;

          bodyHtml = `
            ${secCard}
            <div class="card active-cyan">
              <div class="card-head" style="margin-bottom:6px;">
                <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
                  <h2 class="card-title">${esc(pv.fileName)}</h2>
                  <span class="badge cyan">.prisma-cfg.zip</span>
                </div>
                <button class="btn sm" id="adj-imp-cancel">Cancelar</button>
              </div>
              <div class="card-sub" style="margin-bottom:12px;">Origem: ${esc(pv.pcName)} · Versão ${esc(pv.appVersion)} · ${availFeats.length} funções disponíveis</div>

              <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;margin-bottom:10px;flex-wrap:wrap;">
                <span style="font-size:13.5px;font-weight:600;color:var(--text);">Funções do pacote</span>
                <div style="display:flex;gap:6px;">
                  <button class="btn sm" id="adj-imp-all">Marcar todas</button>
                  <button class="btn sm" id="adj-imp-none">Desmarcar</button>
                </div>
              </div>
              <div class="grid-3" style="gap:9px 14px;">
                ${availFeats
                  .map((f) => {
                    const isOff = f.funcKeys.some((k) => adjSt.funcsOff.has(k));
                    return `
                      <div style="display:flex;align-items:center;justify-content:space-between;gap:6px;">
                        ${chkHtml(`adj-imp-${f.id}`, pv.selected.has(f.id), f.label, `data-imp-feat="${f.id}"`)}
                        ${isOff ? '<span class="badge warn" style="height:19px;font-size:10.5px;">desligada</span>' : ''}
                      </div>`;
                  })
                  .join('')}
              </div>
            </div>

            ${
              offSelected.length
                ? `
                  <div class="card active-warn" style="padding:13px 16px;">
                    <div class="card-title" style="color:var(--warn);font-size:14px;margin-bottom:4px;">Funções desligadas neste PC</div>
                    <div style="font-size:12.5px;color:var(--text2);line-height:1.45;">
                      Estas funções estão desligadas em Configurações → Funções e continuarão ocultas se você não as religar: <strong style="color:var(--text);">${esc(offSelected.map((f) => f.label).join(', '))}</strong>.
                    </div>
                  </div>`
                : ''
            }

            <div class="card">
              <div class="card-head" style="margin-bottom:6px;">
                <h2 class="card-title">Caminhos de jogos e programas</h2>
                <span class="badge ${pv.paths.unmatched > 0 ? 'warn' : 'ok'}">${pv.paths.adapted} adaptados · ${pv.paths.unmatched} sem correspondência</span>
              </div>
              <div style="font-size:12.5px;color:${pv.paths.unmatched > 0 ? 'var(--warn)' : 'var(--accent)'};margin-bottom:10px;">
                ${pv.paths.adapted} caminhos adaptados automaticamente para este PC · ${pv.paths.unmatched} sem correspondência.
              </div>
              <div style="display:flex;flex-direction:column;gap:6px;">
                ${pv.paths.adaptedSamples
                  .map(([oldP, newP]) => `<div class="code-line">${esc(oldP)}  →  <span style="color:var(--accent);">${esc(newP)}</span></div>`)
                  .join('')}
                ${pv.paths.unmatchedSamples
                  .map((p) => `<div class="code-line" style="border-color:var(--warn-bd);color:var(--warn);">Sem correspondência: ${esc(p)}</div>`)
                  .join('')}
              </div>
            </div>

            <div style="display:flex;gap:10px;flex-wrap:wrap;">
              ${
                offSelected.length
                  ? `
                    <button class="btn ${hasModal ? '' : 'primary'}" id="adj-imp-apply-on" ${canApply ? '' : 'disabled'}>Religar e aplicar</button>
                    <button class="btn" id="adj-imp-apply-keep" ${canApply ? '' : 'disabled'}>Importar mantendo desligadas</button>`
                  : `<button class="btn ${hasModal ? '' : 'primary'}" id="adj-imp-apply-keep" ${canApply ? '' : 'disabled'}>Aplicar selecionadas</button>`
              }
            </div>`;
        }
      }

      return `
        <div class="page-head">
          <div>
            <h1 class="page-title">Configurações</h1>
            <p class="page-sub">${esc(sub)}</p>
          </div>
          <div class="head-actions">
            <div class="tabs">
              <button class="tab-btn ${adjSt.tab === 0 ? 'active' : ''}" data-adj-tab="0">Geral</button>
              <button class="tab-btn ${adjSt.tab === 1 ? 'active' : ''}" data-adj-tab="1">Funções</button>
              <button class="tab-btn ${adjSt.tab === 2 ? 'active' : ''}" data-adj-tab="2">Exportar</button>
            </div>
            ${adjSt.tab === 0 ? '<button class="btn sm" id="adj-defaults">Padrão</button>' : ''}
          </div>
        </div>
        ${bodyHtml}
        ${modalHtml}
      `;
    },
    bind(root, ctx) {
      root.querySelectorAll('[data-adj-tab]').forEach((b) =>
        b.addEventListener('click', () => {
          adjSt.tab = +b.dataset.adjTab;
          ctx.rerender();
        })
      );
      root.querySelector('#adj-defaults')?.addEventListener('click', () => {
        adjSt.modal = 'defaults';
        ctx.rerender();
      });
      root.querySelector('#adj-auto')?.addEventListener('click', () => {
        adjSt.autostart = !adjSt.autostart;
        ctx.toast(adjSt.autostart ? 'Início com o Windows ativado' : 'Início com o Windows desativado');
        ctx.rerender();
      });
      root.querySelector('#adj-admin')?.addEventListener('click', () => {
        adjSt.alwaysAdmin = !adjSt.alwaysAdmin;
        ctx.toast(adjSt.alwaysAdmin ? 'Sempre abrir como administrador ligado' : 'Sempre abrir como administrador desligado');
        ctx.rerender();
      });
      root.querySelector('#adj-expmenu')?.addEventListener('click', () => {
        adjSt.explorerMenu = !adjSt.explorerMenu;
        ctx.toast(adjSt.explorerMenu ? 'Menu do Prisma adicionado ao botão direito do Explorer' : 'Menu do Prisma removido do Explorer');
        ctx.rerender();
      });
      root.querySelector('#adj-install')?.addEventListener('click', () => {
        adjSt.modal = 'install';
        ctx.rerender();
      });
      root.querySelector('#adj-elev')?.addEventListener('click', () => {
        adjSt.elevated = true;
        ctx.toast('Prisma reaberto como administrador');
        ctx.rerender();
      });
      root.querySelector('#adj-tm')?.addEventListener('click', () => {
        const tmOn = adjSt.replacesTm || adjSt.tmHook;
        adjSt.modal = tmOn ? 'tm-off' : 'tm-on';
        ctx.rerender();
      });
      root.querySelector('#adj-paste-menu')?.addEventListener('click', () => {
        adjSt.pasteMenuOn = !adjSt.pasteMenuOn;
        ctx.toast(adjSt.pasteMenuOn ? 'Colar com o Prisma ativado no Explorer' : 'Colar com o Prisma desativado');
        ctx.rerender();
      });
      root.querySelector('#adj-paste-key')?.addEventListener('click', () => {
        if (!adjSt.pasteKey) {
          adjSt.modal = 'paste-key-on';
        } else {
          adjSt.pasteKey = false;
          ctx.toast('Ctrl+V do Explorer devolvido ao Windows');
        }
        ctx.rerender();
      });
      root.querySelector('#adj-del-key')?.addEventListener('click', () => {
        if (!adjSt.delKey) {
          adjSt.modal = 'del-key-on';
        } else {
          adjSt.delKey = false;
          ctx.toast('Shift+Del do Explorer devolvido ao Windows');
        }
        ctx.rerender();
      });
      root.querySelectorAll('[data-adj-hk]').forEach((box) =>
        box.addEventListener('click', () => {
          const k = box.dataset.adjHk;
          if (adjSt.recordingHk === k) {
            if (k === 'force') adjSt.hkForceIdx = (adjSt.hkForceIdx + 1) % HK_FORCE_OPTS.length;
            if (k === 'opt') {
              adjSt.hkOptIdx = (adjSt.hkOptIdx + 1) % HK_OPT_OPTS.length;
              adjSt.hkErrors = [];
            }
            if (k === 'exp') adjSt.hkExpIdx = (adjSt.hkExpIdx + 1) % HK_EXP_OPTS.length;
            if (k === 'show') adjSt.hkShowIdx = (adjSt.hkShowIdx + 1) % HK_SHOW_OPTS.length;
            adjSt.recordingHk = null;
            ctx.toast('Atalho atualizado');
          } else {
            adjSt.recordingHk = k;
          }
          ctx.rerender();
        })
      );
      root.querySelector('#adj-explorer-now')?.addEventListener('click', () => {
        adjSt.modal = 'explorer';
        ctx.rerender();
      });
      root.querySelector('#adj-lang')?.addEventListener('change', (e) => {
        adjSt.lang = +e.target.value;
        ctx.toast(`Idioma alterado para ${LANG_NAMES[adjSt.lang]}`);
        ctx.rerender();
      });
      root.querySelector('#adj-toast-secs')?.addEventListener('change', (e) => {
        adjSt.toastSecs = +e.target.value;
        ctx.toast(`Assim fica o aviso do Prisma (${adjSt.toastSecs} s)`);
        ctx.rerender();
      });
      root.querySelector('#adj-welcome')?.addEventListener('click', () => {
        adjSt.welcomeOn = !adjSt.welcomeOn;
        ctx.rerender();
      });
      root.querySelector('#adj-compact')?.addEventListener('click', () => {
        ctx.compact = !ctx.compact;
        ctx.rerender();
      });
      root.querySelector('#adj-open-news')?.addEventListener('click', () => {
        ctx.go('news');
      });
      root.querySelector('#adj-upd-check')?.addEventListener('click', () => {
        adjSt.updPhase = adjSt.updPhase === 'latest' ? 'available' : 'latest';
        ctx.toast(adjSt.updPhase === 'available' ? `Versão ${adjSt.updVersion} encontrada no GitHub` : 'Você está na versão mais recente');
        ctx.rerender();
      });
      root.querySelector('#adj-upd-go')?.addEventListener('click', () => {
        adjSt.modal = 'upd-go';
        ctx.rerender();
      });
      root.querySelector('#adj-upd-auto')?.addEventListener('click', () => {
        adjSt.updAuto = !adjSt.updAuto;
        ctx.rerender();
      });

      // Aba Funções
      root.querySelector('#adj-func-search')?.addEventListener('input', (e) => {
        adjSt.funcsQuery = e.target.value;
        ctx.rerenderKeepFocus('#adj-func-search');
      });
      root.querySelector('#adj-func-clear')?.addEventListener('click', () => {
        adjSt.funcsQuery = '';
        ctx.rerender();
      });
      root.querySelector('#adj-funcs-all-on')?.addEventListener('click', () => {
        adjSt.funcsOff.clear();
        ctx.toast('Todas as funções foram religadas');
        ctx.rerender();
      });
      root.querySelectorAll('[data-adj-func]').forEach((tile) =>
        tile.addEventListener('click', () => {
          const k = tile.dataset.adjFunc;
          if (adjSt.funcsOff.has(k)) adjSt.funcsOff.delete(k);
          else adjSt.funcsOff.add(k);
          ctx.rerender();
        })
      );

      // Aba Exportar
      root.querySelector('#adj-exp-all')?.addEventListener('click', () => {
        adjSt.exportSel = new Set(BUNDLE_FEATURES.map((f) => f.id));
        ctx.rerender();
      });
      root.querySelector('#adj-exp-none')?.addEventListener('click', () => {
        adjSt.exportSel.clear();
        ctx.rerender();
      });
      root.querySelectorAll('[data-exp-feat]').forEach((el) =>
        el.addEventListener('click', () => {
          const id = el.dataset.expFeat;
          if (adjSt.exportSel.has(id)) adjSt.exportSel.delete(id);
          else adjSt.exportSel.add(id);
          ctx.rerender();
        })
      );
      root.querySelector('#adj-exp-go')?.addEventListener('click', () => {
        ctx.toast(`Pacote exportado com ${adjSt.exportSel.size} funções (.prisma-cfg.zip)`);
      });
      root.querySelector('#adj-imp-open')?.addEventListener('click', () => {
        adjSt.importPreview = makeSamplePreview();
        ctx.rerender();
      });
      root.querySelector('#adj-imp-cancel')?.addEventListener('click', () => {
        adjSt.importPreview = null;
        ctx.rerender();
      });
      root.querySelector('#adj-imp-all')?.addEventListener('click', () => {
        if (adjSt.importPreview) {
          adjSt.importPreview.selected = new Set(adjSt.importPreview.available);
          ctx.rerender();
        }
      });
      root.querySelector('#adj-imp-none')?.addEventListener('click', () => {
        if (adjSt.importPreview) {
          adjSt.importPreview.selected.clear();
          ctx.rerender();
        }
      });
      root.querySelectorAll('[data-imp-feat]').forEach((el) =>
        el.addEventListener('click', () => {
          if (!adjSt.importPreview) return;
          const id = el.dataset.impFeat;
          if (adjSt.importPreview.selected.has(id)) adjSt.importPreview.selected.delete(id);
          else adjSt.importPreview.selected.add(id);
          ctx.rerender();
        })
      );
      const applyImport = (reEnable) => {
        if (!adjSt.importPreview) return;
        let reEnabled = 0;
        if (reEnable) {
          for (const f of BUNDLE_FEATURES) {
            if (!adjSt.importPreview.selected.has(f.id)) continue;
            for (const k of f.funcKeys) {
              if (adjSt.funcsOff.delete(k)) reEnabled += 1;
            }
          }
        }
        adjSt.lastImport = {
          functions: adjSt.importPreview.selected.size,
          reEnabled,
          adapted: adjSt.importPreview.paths.adapted,
          unmatched: adjSt.importPreview.paths.unmatched,
        };
        adjSt.importPreview = null;
        ctx.toast(`Importação aplicada: ${adjSt.lastImport.functions} funções`);
        ctx.rerender();
      };
      root.querySelector('#adj-imp-apply-on')?.addEventListener('click', () => applyImport(true));
      root.querySelector('#adj-imp-apply-keep')?.addEventListener('click', () => applyImport(false));

      // Modais
      const closeM = () => {
        adjSt.modal = null;
        ctx.rerender();
      };
      root.querySelector('#adj-m-no')?.addEventListener('click', closeM);
      root.querySelector('#adj-m-bd')?.addEventListener('click', (e) => {
        if (e.target.id === 'adj-m-bd') closeM();
      });
      root.querySelector('#adj-m-yes')?.addEventListener('click', () => {
        const m = adjSt.modal;
        adjSt.modal = null;
        if (m === 'defaults') {
          adjSt.hkForceIdx = 0;
          adjSt.hkOptIdx = 0;
          adjSt.hkExpIdx = 0;
          adjSt.hkShowIdx = 0;
          adjSt.toastSecs = 3;
          adjSt.lang = 0;
          adjSt.updAuto = true;
          adjSt.hkErrors = [];
          ctx.toast('Configurações restauradas ao padrão');
        } else if (m === 'install') {
          adjSt.installed = true;
          adjSt.elevated = true;
          adjSt.autostart = true;
          ctx.toast('Prisma instalado em Arquivos de Programas');
        } else if (m === 'tm-on') {
          adjSt.replacesTm = true;
          ctx.toast('Ctrl+Shift+Esc agora abre o Prisma');
        } else if (m === 'tm-off') {
          adjSt.replacesTm = false;
          adjSt.tmHook = false;
          ctx.toast('Gerenciador de Tarefas devolvido ao Windows');
        } else if (m === 'paste-key-on') {
          adjSt.pasteKey = true;
          ctx.toast('Ctrl+V do Explorer ativado no Prisma');
        } else if (m === 'del-key-on') {
          adjSt.delKey = true;
          ctx.toast('Shift+Del do Prisma ativado');
        } else if (m === 'explorer') {
          ctx.toast('Explorer reiniciado');
        } else if (m === 'upd-go') {
          adjSt.updPhase = 'downloading';
          adjSt.updPct = 68;
          ctx.toast(`Baixando Prisma ${adjSt.updVersion}…`);
        }
        ctx.rerender();
      });
    },
  };

  // ============================================================================
  // TELA 7 — GUIA (src/pages/guide.rs + docs/guide/GUIA.md)
  // ============================================================================
  const GUIDE_CHAPTERS = [
    {
      id: 'start',
      title: 'Primeiros passos',
      titleEn: 'First steps',
      target: 'welcome',
      visual: 'welcome',
      blocks: [
        { k: 'p', t: 'O Prisma é um único arquivo, `Prisma.exe`. Na primeira vez que você abre, ele mostra a tela de boas-vindas com cinco escolhas. As três primeiras vêm marcadas; **Substituir a cópia do Windows** (o Ctrl+V do Explorer pela janela de cópia do Prisma) e **Shift+Del do Prisma** (que pergunta antes de marcar) vêm desmarcadas.' },
        { k: 'b', t: '**Instalar no PC:** copia o Prisma para Arquivos de Programas, cria o atalho no menu Iniciar, coloca na lista de programas do Windows e abre com o Windows. Sem isso, roda como versão portátil com configurações em `PrismaData`.' },
        { k: 'b', t: '**Dar permissão de administrador:** o Medidor, a coluna de rede, a saúde dos discos e a leitura rápida do NTFS precisam dela. Instalado, abre sem perguntar.' },
        { k: 'b', t: '**Substituir o Gerenciador de Tarefas:** Ctrl+Shift+Esc passa a abrir o Prisma. Só funciona na versão instalada, por segurança.' },
        { k: 'b', t: '**Barra lateral:** separa as páginas em cinco grupos (**Sistema**, **Manutenção**, **Jogos e tela**, **Entrada e som** e **Prisma**), com modo **Completo** e modo **Compacto** (só ícones).' },
      ],
    },
    {
      id: 'help',
      title: 'Guia e Reportar bug',
      titleEn: 'Guide and Report a bug',
      target: 'report',
      visual: 'help',
      blocks: [
        { k: 'p', t: 'Os dois botões ficam ao lado do nome Prisma, na barra de título, sempre à vista, junto com o botão do Ko-fi para apoiar o Prisma.' },
        { k: 'b', t: 'No guia, clicar num tópico à esquerda pula direto para ele.' },
        { k: 'b', t: 'Em **Reportar bug**, o Prisma já pré-seleciona a página de onde você veio e sanitiza usuário, nome do PC e caminhos antes de abrir o GitHub.' },
      ],
    },
    {
      id: 'monitor',
      title: 'Monitor',
      titleEn: 'Monitor',
      target: 'monitor',
      blocks: [
        { k: 'p', t: 'Mostra o que está usando o PC agora: CPU por núcleo, GPU, RAM e VRAM, e o uso de CPU, RAM, GPU, VRAM, disco e rede de cada programa.' },
        { k: 'b', t: '**Dá para:** finalizar tarefa, ver detalhes por PID, abrir local do arquivo, pesquisar online e reiniciar o Explorer quando a barra de tarefas trava.' },
        { k: 'b', t: '**Não dá para:** ver o consumo da CPU (exige driver de kernel). A rede por programa exige o Prisma como administrador e a temperatura da CPU usa o PawnIO.' },
      ],
    },
    {
      id: 'perf',
      title: 'Desempenho',
      titleEn: 'Performance',
      target: 'perf',
      blocks: [
        { k: 'p', t: 'Mostra GPU, CPU, RAM e VRAM em quatro seções com gráficos dos últimos 60 segundos e a lista de programas que consomem cada recurso.' },
        { k: 'b', t: '**GPU:** uso total via NVML (NVIDIA), clocks, temperatura, consumo, motivo de limite e motores `3D`, `Copy`, `Encode`, `Decode` e `Compute`.' },
        { k: 'b', t: '**VRAM:** dedicada, compartilhada, orçamento DXGI da placa e coluna **Pico (sessão)**.' },
      ],
    },
    {
      id: 'games',
      title: 'Jogos',
      titleEn: 'Games',
      target: 'games',
      blocks: [
        { k: 'p', t: 'Os ajustes de cada jogo num lugar só: **Medidor e limitador de FPS**, **HDR**, **Som**, **Energia**, **Controle**, **Shader**, **Fullscreenizer** e **Driver NVIDIA**.' },
        { k: 'b', t: '**Detecção:** mostra a API de imagem (`DX9` a `DX12`, `Vulkan`, `OpenGL`) e se o jogo tem anti-cheat conhecido, além de copiar ajustes de outro jogo ou perguntar à IA na PCGamingWiki.' },
      ],
    },
    {
      id: 'meter',
      title: 'Medidor',
      titleEn: 'Meter',
      target: 'meter',
      visual: 'meter',
      blocks: [
        { k: 'p', t: 'Mostra o desempenho por cima do jogo e limita o FPS. As leituras vêm dos eventos do Windows, sem nada dentro do jogo. Precisa do Prisma como administrador.' },
        { k: 'sub', t: 'Barra compacta' },
        { k: 'p', t: 'Fica no alto da tela e mostra FPS, linha de frame time, latência, CPU, GPU e VRAM. Atalho: `Ctrl + Alt + 1`. Em **A mais na barra compacta** você pode incluir RAM, temperaturas e plano de energia.' },
        { k: 'sub', t: 'Painel completo' },
        { k: 'p', t: 'Fica à direita ou à esquerda da tela em uma coluna com 1% low, 0,1% low, upscaling, geração de quadros, Reflex, custo de GPU de Shader/HDR e controles interativos (`Ctrl + Alt + 2` e `Ctrl + Alt + 5`).' },
        { k: 'sub', t: 'Limitador de FPS' },
        { k: 'b', t: '**Manual** usa o valor escolhido (`20–1023`); **Automático** mede 5 minutos de jogo e escolhe um limite sustentável.' },
        { k: 'b', t: '**Método Injeção** (DX10/11/12) muda o limite na hora; **Método Driver** grava no driver NVIDIA (vale ao reabrir).' },
        { k: 'warn', t: 'Não use injeção em jogos online com anti-cheat. Nesses jogos, escolha o método Driver — o Prisma também alterna sozinho ao detectar anti-cheat conhecido.' },
        { k: 'sub', t: 'Registro de dados' },
        { k: 'p', t: 'Grava em `Documentos\\Prisma\\Logs` cada quadro, cada segundo, CPU por thread e resumo de limite (energia, temperatura ou VRAM). Atalho: `Ctrl + Alt + 4`.' },
      ],
    },
    {
      id: 'storage',
      title: 'Discos e redes',
      titleEn: 'Disks and networks',
      target: 'storage',
      blocks: [
        { k: 'p', t: 'Mostra velocidade, tempo ativo e espaço de cada disco com nota de saúde SMART (`Bom`, `Atenção` ou `Risco`), inclusive HDs USB, além de todas as redes em tempo real.' },
        { k: 'b', t: '**Ferramentas:** CHKDSK (Analisar e Reparar), Formatar, Trocar letra, Redimensionar, Apagar e Criar partição — nunca destrói o disco do Windows.' },
      ],
    },
    {
      id: 'analyze',
      title: 'Espaço em disco',
      titleEn: 'Disk space',
      target: 'analyze',
      blocks: [
        { k: 'p', t: 'Analisa um disco inteiro por MFT NTFS em segundos e mostra pastas, maiores arquivos, tipos de arquivo e mapa visual.' },
        { k: 'b', t: 'Permite atualizar apenas uma pasta, filtrar por tipo, enviar para a Lixeira ou excluir para sempre com confirmação e proteção de arquivos do Windows.' },
      ],
    },
    {
      id: 'search',
      title: 'Pesquisar',
      titleEn: 'Search',
      target: 'search',
      blocks: [
        { k: 'p', t: 'Índice instantâneo de nomes de arquivos em todos os discos (~70 MB por milhão de arquivos). Atalho global da janelinha: `Ctrl + Alt + Espaço`.' },
        { k: 'b', t: '**Sintaxe:** `ext:pdf;docx`, `pasta:`, `arquivo:`, `*` e `?`, `!palavra`, `pasta\\arquivo` e comandos com `>` no PowerShell ou CMD.' },
      ],
    },
    {
      id: 'startup',
      title: 'Inicialização',
      titleEn: 'Startup',
      target: 'startup',
      blocks: [
        { k: 'p', t: 'Liga, desliga, adiciona e remove programas que abrem com o Windows, mostrando assinatura digital de cada item.' },
      ],
    },
    {
      id: 'services',
      title: 'Serviços',
      titleEn: 'Services',
      target: 'services',
      blocks: [
        { k: 'p', t: 'Mostra a descrição de cada serviço do Windows com ações de Iniciar, Parar, Reiniciar e abrir as Propriedades nativas pelo botão direito.' },
      ],
    },
    {
      id: 'uninstall',
      title: 'Desinstalar',
      titleEn: 'Uninstall',
      target: 'uninstall',
      blocks: [
        { k: 'p', t: 'Remove programas em lote, cria ponto de restauração, procura sobras no disco e no Registro com backup `.reg` antes de excluir.' },
      ],
    },
    {
      id: 'tweaks',
      title: 'Ajustes do Windows',
      titleEn: 'Windows tweaks',
      target: 'tweaks',
      blocks: [
        { k: 'p', t: 'Auditoria somente leitura seguida de perfis **Jogo**, **Desenvolvimento** e **Privacidade** em camadas, sempre reversíveis e com log do antes e depois.' },
        { k: 'b', t: 'Nenhum perfil desliga Windows Update, antivírus, UAC, Integridade da Memória ou virtualização.' },
      ],
    },
    {
      id: 'tools',
      title: 'Ferramentas',
      titleEn: 'Tools',
      target: 'tools',
      blocks: [
        { k: 'p', t: 'Reúne DISM + SFC, histórico de falhas, Windows Update, CHKDSK, rede, DNS, limpeza, winget, diagnóstico e reinício avançado com saída ao vivo em português.' },
      ],
    },
    {
      id: 'copies',
      title: 'Cópias',
      titleEn: 'Copies',
      target: 'copies',
      blocks: [
        { k: 'p', t: 'Três abas (**Histórico**, **Listas de cópia** e **Excluídos**) + integração opcional com `Ctrl+V` e `Shift+Del` do Explorer, conferência `SHA-256`, pausa e agendamento.' },
      ],
    },
    {
      id: 'backup',
      title: 'Backup',
      titleEn: 'Backup',
      target: 'backup',
      blocks: [
        { k: 'p', t: 'Envia pastas, arquivos avulsos, saves de jogos (via Prisma Launcher) e até torrents grandes (esteira qBittorrent → Drive) para o Google Drive.' },
        { k: 'b', t: 'Ignora automaticamente pastas de build (`node_modules`, `target`, `.venv`), simula exclusões antes de ligar a regra e protege contra apagar mais de 50 arquivos ou 10% sem perguntar.' },
      ],
    },
    {
      id: 'updates',
      title: 'Atualizações seguras',
      titleEn: 'Safe updates',
      target: 'updates',
      blocks: [
        { k: 'p', t: 'Monitora drivers da NVIDIA e Windows Update, espera relatos (padrão 3 dias) e emite veredito com fontes oficiais e IAs opcionais (Gemini, DeepSeek, Claude, ChatGPT).' },
      ],
    },
    {
      id: 'optimize',
      title: 'Otimizar',
      titleEn: 'Optimize',
      target: 'optimize',
      blocks: [
        { k: 'p', t: 'Sugere o que fechar antes de jogar e sempre pede confirmação. Possui Blacklist, Whitelist e atalho `Ctrl + Alt + O`.' },
      ],
    },
    {
      id: 'energy',
      title: 'Energia',
      titleEn: 'Energy',
      target: 'energy',
      blocks: [
        { k: 'p', t: 'Troca o plano de energia automaticamente entre **Repouso**, **Carga alta** e **Modo jogo**, além de editar opções ocultas de planos e importar/exportar `.pow`.' },
      ],
    },
    {
      id: 'fullscreen',
      title: 'Fullscreenizer',
      titleEn: 'Fullscreenizer',
      target: 'fullscreen',
      blocks: [
        { k: 'p', t: 'Deixa a janela em foco em tela cheia sem bordas (`Ctrl + Alt + F`) com proporção **Manter**, **Esticar** ou **Escala inteira** e filtros FSR 1, NIS, Lanczos, xBR e ScaleFX.' },
      ],
    },
    {
      id: 'shaders',
      title: 'Shaders',
      titleEn: 'Shaders',
      target: 'shaders',
      blocks: [
        { k: 'p', t: 'Aplica filtros `.slang` e `.slangp` do RetroArch (CRT, scanlines, NTSC, nitidez) por cima de qualquer jogo ou via modo **Injeção**, com menu ao vivo no jogo (`Ctrl + Alt + M`).' },
        { k: 'warn', t: 'Em jogos com anti-cheat o filtro não entra, e o modo Injeção permanece bloqueado.' },
      ],
    },
    {
      id: 'volume',
      title: 'Som',
      titleEn: 'Sound',
      target: 'volume',
      blocks: [
        { k: 'p', t: 'Controla volume, saída e entrada por programa (`Ctrl + teclas de volume`), atalhos de aparelho padrão, **Manter o som acordado** e **Equalizador** paramétrico/gráfico por aparelho via APO embutido.' },
      ],
    },
    {
      id: 'hdr',
      title: 'HDR',
      titleEn: 'HDR',
      target: 'hdr',
      blocks: [
        { k: 'p', t: 'Inspeção do monitor/EDID, calibração de padrões em tela cheia, Auto HDR, RTX HDR e **HDR do Prisma** com análise de cena ao vivo e menu no jogo (`Ctrl + Alt + I`).' },
        { k: 'b', t: 'Em jogos com anti-cheat, há opção para modo offline/mods ou **Pasta de mods** (`prisma_hdr.dll`).' },
      ],
    },
    {
      id: 'nvidia',
      title: 'Driver NVIDIA',
      titleEn: 'NVIDIA Driver',
      target: 'nvidia',
      blocks: [
        { k: 'p', t: 'Ajusta opções reais do perfil global e por jogo no driver NVIDIA (Sincronia/FPS, DLSS, Antisserrilhado, Texturas e Sistema) com backups automáticos das últimas 10 alterações.' },
      ],
    },
    {
      id: 'capture',
      title: 'Captura',
      titleEn: 'Capture',
      target: 'capture',
      blocks: [
        { k: 'p', t: 'Fotos com anotações (`Ctrl+Alt+P/A/K/J`), gravação em AV1, HEVC ou H.264 com HDR10 (`Ctrl+Alt+R/T`) e replay dos últimos segundos (`Ctrl+Alt+B`).' },
      ],
    },
    {
      id: 'share',
      title: 'Compartilhar tela',
      titleEn: 'Share screen',
      target: 'share',
      blocks: [
        { k: 'p', t: 'Acesso remoto, co-op local pela internet (até 4 controles), **Mouse e teclado entre PCs**, **Só o som** e **Arquivos P2P** criptografados ponta a ponta sem conta.' },
      ],
    },
    {
      id: 'controllers',
      title: 'Controles',
      titleEn: 'Controllers',
      target: 'controllers',
      blocks: [
        { k: 'p', t: 'DualSense, DualShock 4, Xbox, 8BitDo, Switch Pro, Steam Input e DirectInput ao vivo: perfis por jogo, camadas, gyro/touchpad, flick stick, gatilhos adaptativos, macros, **Menu radial**, **Teclado do Prisma** e ponte Xbox (VIIPER/HidHide).' },
      ],
    },
    {
      id: 'widget',
      title: 'Widget',
      titleEn: 'Widget',
      target: 'widget',
      blocks: [
        { k: 'p', t: 'Barra compacta ou painel flutuante por cima de tudo com CPU, GPU, RAM, VRAM, rede, temperaturas, plano de energia, HDR e VRR. Atalho: `Ctrl + Alt + W`.' },
      ],
    },
    {
      id: 'launcher',
      title: 'Prisma Launcher',
      titleEn: 'Prisma Launcher',
      target: 'games',
      blocks: [
        { k: 'p', t: 'Canal privado local (`prisma-link`) que permite ao Prisma Launcher controlar Medidor, Energia, Fullscreenizer, Som, HDR, Driver NVIDIA, Captura, Compartilhar tela, Saves e Controles sem abrir a janela do Prisma.' },
      ],
    },
    {
      id: 'adjust',
      title: 'Configurações',
      titleEn: 'Settings',
      target: 'adjust',
      blocks: [
        { k: 'p', t: 'Início com o Windows, administrador, troca do Gerenciador de Tarefas, integração com Explorer (`Colar com o Prisma`, `Ctrl+V`, `Shift+Del`), atalhos gerais, idioma, tempo dos avisos, aba **Funções** e **Exportar/Importar** `.prisma-cfg.zip`.' },
      ],
    },
    {
      id: 'prisma-upd',
      title: 'Atualizações',
      titleEn: 'Updates',
      target: 'news',
      blocks: [
        { k: 'p', t: 'Com a busca automática ligada, procura uma vez por dia no GitHub sem enviar dados seus, confere a assinatura P-256 e abre a tela **Novidades** após atualizar.' },
      ],
    },
    {
      id: 'report',
      title: 'Reportar bug',
      titleEn: 'Report a bug',
      target: 'report',
      blocks: [
        { k: 'p', t: 'Preenche a issue no GitHub automaticamente com função, gravidade, descrição, foto opcional e dados técnicos sanitizados (sem usuário, nome do PC ou caminhos).' },
      ],
    },
    {
      id: 'shortcuts',
      title: 'Atalhos',
      titleEn: 'Shortcuts',
      target: 'shortcuts',
      shortcutsTable: [
        ['Ctrl + Alt + F', 'Fullscreenizer (liga / desliga)'],
        ['Ctrl + Alt + H / M / D / C', 'Shaders: liga/desliga, menu no jogo, próximo perfil, comparar'],
        ['Ctrl + teclas de volume / mudo', 'Volume do programa em foco'],
        ['Ctrl + Alt + W / O / Espaço', 'Widget, Otimizar e Pesquisar arquivos'],
        ['Alt + F4', 'Fechar à força o programa em foco'],
        ['Ctrl + Alt + 1 / 2 / 0 / 5', 'Medidor: compacto, completo, esconder e controles'],
        ['Ctrl + Alt + 3 / ↑ / ↓ / 4', 'Limitador (modo, subir/descer limite) e registro de dados'],
        ['Ctrl + Alt + P / A / K / J', 'Foto: área, tela inteira, monitor do mouse e janela'],
        ['Ctrl + Alt + R / T / B', 'Gravar janela, gravar tela e salvar replay'],
        ['Ctrl + Alt + I', 'Menu do HDR do Prisma dentro do jogo'],
        ['Ctrl + Alt + Shift + Q', 'Compartilhar tela: desconectar todos no host (emergência)'],
      ],
      blocks: [
        { k: 'p', t: 'Todos os atalhos podem ser trocados no programa. Se outro programa já usa a combinação, o Prisma avisa. O clique do meio do mouse num campo de atalho limpa a combinação.' },
      ],
    },
    {
      id: 'limits',
      title: 'Limites gerais',
      titleEn: 'General limits',
      target: null,
      blocks: [
        { k: 'b', t: 'Windows 11 de 64 bits.' },
        { k: 'b', t: 'Sem consumo da CPU (exige driver de kernel); temperatura da CPU usa PawnIO.' },
        { k: 'b', t: 'Textos vindos do próprio Windows (como descrições de serviços) ficam no idioma do Windows.' },
        { k: 'b', t: 'Tudo que o Prisma altera no sistema fica gravado em `acoes.log` na pasta de dados.' },
        { k: 'b', t: 'O executável não tem assinatura digital paga de código, então o SmartScreen pode avisar na primeira execução.' },
      ],
    },
  ];

  const guideSt = {
    chapterId: 'start',
    query: '',
    en: false,
    fromWelcome: false,
  };

  function renderGuideVisual(kind) {
    if (kind === 'welcome') {
      return `
        <div class="card" style="background:var(--bg);padding:12px 14px;margin:10px 0;">
          <div style="font-size:11.5px;color:var(--muted);margin-bottom:8px;">Ilustração do guia · Tela de boas-vindas (welcome-pt.png)</div>
          <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;margin-bottom:8px;">
            <div style="display:flex;align-items:center;gap:8px;">${logoSvg(18)}<strong style="font-size:13px;">Boas-vindas ao Prisma</strong></div>
            <span class="badge cyan">Português (Brasil)</span>
          </div>
          <div class="grid-3" style="gap:8px;">
            <div style="padding:8px 10px;border-radius:8px;background:var(--card);border:1px solid var(--accent-bd);font-size:12px;"><strong style="color:var(--accent);">✓</strong> Instalar no PC</div>
            <div style="padding:8px 10px;border-radius:8px;background:var(--card);border:1px solid var(--accent-bd);font-size:12px;"><strong style="color:var(--accent);">✓</strong> Permissão de Admin</div>
            <div style="padding:8px 10px;border-radius:8px;background:var(--card);border:1px solid var(--accent-bd);font-size:12px;"><strong style="color:var(--accent);">✓</strong> Gerenciador de Tarefas</div>
          </div>
        </div>`;
    }
    if (kind === 'help') {
      return `
        <div class="card" style="background:var(--bg);padding:12px 14px;margin:10px 0;">
          <div style="font-size:11.5px;color:var(--muted);margin-bottom:8px;">Ilustração do guia · Botões na barra de título (help-pt.png)</div>
          <div style="display:flex;align-items:center;gap:10px;padding:8px 12px;border-radius:9px;background:var(--side);border:1px solid var(--border);flex-wrap:wrap;">
            <span style="display:inline-flex;align-items:center;gap:6px;font-weight:600;font-size:13px;">${logoSvg(18)} Prisma</span>
            <span class="badge" style="color:#ff7a8a;">♥ Ko-fi</span>
            <span class="badge cyan">? Guia e tutorial</span>
            <span class="badge cyan">🪲 Reportar bug</span>
            <span class="badge" style="margin-left:auto;">Buscar função… Ctrl+K</span>
          </div>
        </div>`;
    }
    if (kind === 'meter') {
      return `
        <div class="card" style="background:var(--bg);padding:12px 14px;margin:10px 0;">
          <div style="font-size:11.5px;color:var(--muted);margin-bottom:8px;">Ilustração do guia · Barra compacta do Medidor (meter-compact-pt.png)</div>
          <div style="display:flex;align-items:center;gap:12px;padding:8px 12px;border-radius:9px;background:var(--side);border:1px solid var(--accent-bd);flex-wrap:wrap;font-size:12.5px;">
            <span><strong style="color:var(--ok);font-size:14px;">118</strong> <span style="color:var(--muted);">FPS</span></span>
            <span style="color:var(--text2);">8,4 ms</span>
            <span style="color:var(--accent);">Auto 120</span>
            <span style="color:var(--text2);">CPU <strong>34%</strong> 58°C</span>
            <span style="color:var(--text2);">GPU <strong>82%</strong> 64°C</span>
            <span style="color:var(--text2);">VRAM <strong>7,8 GB</strong></span>
            <span class="badge violet">HDR do Prisma</span>
          </div>
        </div>`;
    }
    return '';
  }

  const screenGuide = {
    id: 'guide',
    navPage: 'Guide',
    label: '7. Guia',
    rustFile: 'src/pages/guide.rs + docs/guide/GUIA.md',
    source: 'src/pages/guide.rs + docs/guide/GUIA.md',
    states: [
      {
        id: 'start',
        label: 'Primeiros passos',
        apply: () => {
          guideSt.chapterId = 'start';
          guideSt.query = '';
          guideSt.en = false;
          guideSt.fromWelcome = false;
        },
      },
      {
        id: 'meter',
        label: 'Capítulo Medidor (completo)',
        apply: () => {
          guideSt.chapterId = 'meter';
          guideSt.query = '';
          guideSt.en = false;
          guideSt.fromWelcome = false;
        },
      },
      {
        id: 'search',
        label: 'Busca no guia ("anti-cheat")',
        apply: () => {
          guideSt.chapterId = 'meter';
          guideSt.query = 'anti-cheat';
          guideSt.en = false;
          guideSt.fromWelcome = false;
        },
      },
      {
        id: 'from-welcome',
        label: 'Atalhos + botão Voltar (Boas-vindas)',
        apply: () => {
          guideSt.chapterId = 'shortcuts';
          guideSt.query = '';
          guideSt.en = false;
          guideSt.fromWelcome = true;
        },
      },
    ],
    audit: [
      '<strong>Cabeçalho real (<code>guide.rs:99-105</code>):</strong> título <code>Guia</code>, subtítulo <code>O que cada função faz, o que dá e o que não dá para fazer.</code> e botão condicional <code>Voltar</code> quando aberto a partir das Boas-vindas',
      '<strong>Índice completo dos 34 capítulos de <code>docs/guide/GUIA.md</code> (<code>guide.rs:154-177</code>):</strong> lista rolável à esquerda com indicador tonal azul ativo e busca instantânea por título e conteúdo',
      '<strong>Cartão herói do tópico (<code>guide.rs:125-131</code>):</strong> emblema do Prisma, título do capítulo atual, badge da versão <code>v2.5.9</code>, alternador <code>PT-BR / EN</code> (espelhando <code>GUIA.md</code> / <code>GUIDE.md</code>) e atalho <code>Abrir página</code>',
      '<strong>Blocos reais do parser (<code>guide.rs:30-97</code>):</strong> seções (<code>##</code>), subseções (<code>###</code>), parágrafos ricos, itens com marcador azul, avisos e prévias gráficas correspondentes às imagens embutidas (<code>welcome-pt.png</code>, <code>help-pt.png</code>, <code>meter-compact-pt.png</code>)',
      '<strong>Referência prática de atalhos:</strong> tabela completa com todos os atalhos de fábrica do Prisma e navegação anterior/próximo capítulo',
    ],
    render() {
      const q = fold(guideSt.query).trim();
      const filtered = GUIDE_CHAPTERS.filter((c) => {
        if (!q) return true;
        const text = `${c.title} ${c.titleEn} ${c.blocks.map((b) => b.t).join(' ')} ${(c.shortcutsTable || []).flat().join(' ')}`;
        return fold(text).includes(q);
      });
      const active = filtered.find((c) => c.id === guideSt.chapterId) || filtered[0] || GUIDE_CHAPTERS[0];
      const activeIdx = filtered.findIndex((c) => c.id === active.id);
      const prevChap = activeIdx > 0 ? filtered[activeIdx - 1] : null;
      const nextChap = activeIdx >= 0 && activeIdx < filtered.length - 1 ? filtered[activeIdx + 1] : null;
      const chapTitle = guideSt.en ? active.titleEn : active.title;

      return `
        <div class="page-head">
          <div>
            <h1 class="page-title">${guideSt.en ? 'Guide' : 'Guia'}</h1>
            <p class="page-sub">${guideSt.en ? 'What each feature does, what it can and cannot do.' : 'O que cada função faz, o que dá e o que não dá para fazer.'}</p>
          </div>
          <div class="head-actions">
            <div class="tabs">
              <button class="tab-btn ${!guideSt.en ? 'active' : ''}" data-g-lang="pt">Português</button>
              <button class="tab-btn ${guideSt.en ? 'active' : ''}" data-g-lang="en">English</button>
            </div>
            ${guideSt.fromWelcome ? '<button class="btn primary" id="guide-back">Voltar</button>' : ''}
          </div>
        </div>

        <div class="master-detail">
          <!-- Índice à esquerda -->
          <div class="card pane-scroll" style="padding:12px;">
            <div class="search-box" style="height:34px;margin-bottom:10px;flex:none;">
              <span style="color:var(--muted);">⌕</span>
              <input id="guide-q" type="text" value="${esc(guideSt.query)}" placeholder="Buscar no guia… (ex.: anti-cheat, HDR)">
              ${guideSt.query ? '<button class="btn sm" id="guide-q-clear" style="height:22px;padding:0 6px;border:0;background:transparent;color:var(--muted);">✕</button>' : ''}
            </div>
            <div style="font-size:11.5px;color:var(--muted);margin-bottom:6px;display:flex;justify-content:space-between;flex:none;">
              <span>Capítulos (${filtered.length} de ${GUIDE_CHAPTERS.length})</span>
              ${q ? '<span style="color:var(--accent);">Filtrado</span>' : ''}
            </div>
            <div class="pane-body">
              ${
                filtered.length === 0
                  ? '<div style="padding:14px 8px;color:var(--muted);font-size:13px;">Nenhum capítulo corresponde à busca.</div>'
                  : filtered
                      .map((c) => {
                        const on = c.id === active.id;
                        return `
                          <div class="list-item ${on ? 'active' : ''}" data-g-chap="${c.id}" style="padding:7px 10px;">
                            <span style="flex:1;min-width:0;font-size:13px;font-weight:${on ? '600' : '400'};color:${on ? 'var(--text)' : 'var(--text2)'};white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(guideSt.en ? c.titleEn : c.title)}</span>
                            ${c.visual ? '<span style="font-size:11px;color:var(--muted);" title="Contém ilustração">▣</span>' : ''}
                          </div>`;
                      })
                      .join('')
              }
            </div>
          </div>

          <!-- Corpo do capítulo à direita -->
          <div style="display:flex;flex-direction:column;gap:12px;min-height:0;">
            <div class="card active-cyan" style="padding:12px 16px;flex:none;">
              <div style="display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap;">
                <div style="display:flex;align-items:center;gap:10px;min-width:0;">
                  ${logoSvg(26)}
                  <div>
                    <div style="font-size:16px;font-weight:600;color:var(--text);">${esc(chapTitle)}</div>
                    <div style="font-size:12px;color:var(--muted);">docs/guide/${guideSt.en ? 'GUIDE.md' : 'GUIA.md'} · Capítulo ${GUIDE_CHAPTERS.findIndex((x) => x.id === active.id) + 1} de ${GUIDE_CHAPTERS.length}</div>
                  </div>
                </div>
                <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
                  <span class="badge cyan">v${APP_VERSION}</span>
                  ${
                    active.target
                      ? `<button class="btn sm ${guideSt.fromWelcome ? '' : 'primary'}" id="guide-open-target" data-target="${esc(active.target)}">Abrir ${esc(active.title)} ↗</button>`
                      : ''
                  }
                </div>
              </div>
            </div>

            <div class="card pane-scroll" style="flex:1;padding:16px 20px;">
              <div class="pane-body" style="display:flex;flex-direction:column;gap:10px;">
                ${
                  q
                    ? `<div style="font-size:12px;color:var(--accent);background:var(--accent-bg);border:1px solid var(--accent-bd);border-radius:8px;padding:7px 10px;">Mostrando ${filtered.length} capítulo(s) que mencionam “${esc(guideSt.query)}”. Clique nos itens à esquerda para comparar.</div>`
                    : ''
                }
                <h2 style="margin:0;font-size:18px;font-weight:600;color:var(--accent);">${esc(chapTitle)}</h2>
                ${active.blocks
                  .map((b) => {
                    if (b.k === 'sub') {
                      return `<h3 style="margin:8px 0 0;font-size:14.5px;font-weight:600;color:var(--text);">${esc(b.t)}</h3>`;
                    }
                    if (b.k === 'b') {
                      return `
                        <div style="display:flex;gap:10px;align-items:flex-start;font-size:13.5px;color:var(--text2);line-height:1.5;">
                          <span style="color:var(--accent);font-size:10px;margin-top:6px;flex:none;">●</span>
                          <span>${richText(b.t)}</span>
                        </div>`;
                    }
                    if (b.k === 'warn') {
                      return `<div class="warn-banner" style="margin-top:2px;">⚠ ${richText(b.t)}</div>`;
                    }
                    return `<p style="margin:0;font-size:13.5px;color:var(--text2);line-height:1.55;">${richText(b.t)}</p>`;
                  })
                  .join('')}
                ${active.visual ? renderGuideVisual(active.visual) : ''}
                ${
                  active.shortcutsTable
                    ? `
                      <div style="margin-top:4px;border:1px solid var(--line);border-radius:10px;overflow:hidden;">
                        <table class="tbl">
                          <thead><tr><th style="width:210px;">Atalho padrão</th><th>Função no Prisma</th></tr></thead>
                          <tbody>
                            ${active.shortcutsTable
                              .map(
                                ([hk, desc]) => `
                                  <tr style="cursor:default;">
                                    <td><code style="background:var(--bg);border:1px solid var(--border);padding:2px 7px;border-radius:5px;font-size:12px;color:var(--accent);">${esc(hk)}</code></td>
                                    <td style="color:var(--text2);">${esc(desc)}</td>
                                  </tr>`
                              )
                              .join('')}
                          </tbody>
                        </table>
                      </div>`
                    : ''
                }
              </div>
              <div style="border-top:1px solid var(--line);padding-top:10px;margin-top:10px;display:flex;align-items:center;justify-content:space-between;gap:10px;flex:none;">
                <button class="btn sm" id="guide-prev" ${prevChap ? '' : 'disabled'}>← ${prevChap ? esc(prevChap.title) : 'Início'}</button>
                <button class="btn sm" id="guide-next" ${nextChap ? '' : 'disabled'}>${nextChap ? esc(nextChap.title) : 'Fim'} →</button>
              </div>
            </div>
          </div>
        </div>
      `;
    },
    bind(root, ctx) {
      root.querySelectorAll('[data-g-lang]').forEach((b) =>
        b.addEventListener('click', () => {
          guideSt.en = b.dataset.gLang === 'en';
          ctx.rerender();
        })
      );
      root.querySelector('#guide-back')?.addEventListener('click', () => {
        ctx.go('welcome');
      });
      root.querySelector('#guide-q')?.addEventListener('input', (e) => {
        guideSt.query = e.target.value;
        ctx.rerenderKeepFocus('#guide-q');
      });
      root.querySelector('#guide-q-clear')?.addEventListener('click', () => {
        guideSt.query = '';
        ctx.rerender();
      });
      root.querySelectorAll('[data-g-chap]').forEach((it) =>
        it.addEventListener('click', () => {
          guideSt.chapterId = it.dataset.gChap;
          ctx.rerender();
        })
      );
      root.querySelector('#guide-open-target')?.addEventListener('click', (e) => {
        const t = e.currentTarget.dataset.target;
        ctx.go(t);
        ctx.toast(`Abrindo seção ${t}`);
      });
      root.querySelector('#guide-prev')?.addEventListener('click', () => {
        const q = fold(guideSt.query).trim();
        const list = GUIDE_CHAPTERS.filter((c) => !q || fold(`${c.title} ${c.titleEn} ${c.blocks.map((b) => b.t).join(' ')}`).includes(q));
        const idx = list.findIndex((c) => c.id === guideSt.chapterId);
        if (idx > 0) {
          guideSt.chapterId = list[idx - 1].id;
          ctx.rerender();
        }
      });
      root.querySelector('#guide-next')?.addEventListener('click', () => {
        const q = fold(guideSt.query).trim();
        const list = GUIDE_CHAPTERS.filter((c) => !q || fold(`${c.title} ${c.titleEn} ${c.blocks.map((b) => b.t).join(' ')}`).includes(q));
        const idx = list.findIndex((c) => c.id === guideSt.chapterId);
        if (idx >= 0 && idx < list.length - 1) {
          guideSt.chapterId = list[idx + 1].id;
          ctx.rerender();
        }
      });
    },
  };

  // ============================================================================
  // TELA 8 — REPORTAR BUG (src/pages/report.rs + src/report.rs)
  // ============================================================================
  const REPORT_LEVELS = ['Leve', 'Moderado', 'Grave'];
  const REPORT_MEANING = [
    'Incomoda, mas dá para usar.',
    'Atrapalha o uso, mas tem como contornar.',
    'Trava, fecha, perde dados ou impede o uso.',
  ];

  const reportSt = {
    view: 'form', // 'form' | 'preview' | 'sent' | 'direct'
    areaIdx: 17, // Medidor
    level: 1, // 0 Leve, 1 Moderado, 2 Grave
    draft:
      'Ao abrir o Painel completo do Medidor (Ctrl+Alt+2) sobre um jogo DX12 em janela sem bordas e pressionar Alt+Tab duas vezes, a coluna de VRAM fica congelada até fechar e abrir o painel de novo.\n\nPassos:\n1. Abrir o jogo em 1440p janela sem bordas.\n2. Apertar Ctrl+Alt+2 para mostrar o painel completo.\n3. Alternar janela com Alt+Tab duas vezes.',
    hasPhoto: true,
    photoDim: '1920 × 1080',
    extras: true,
    shortUrl: false,
    directState: 'code', // 'asking' | 'code' | 'sending' | 'done' | 'failed'
    directCode: 'A7K2-9M4P',
  };

  function buildReportPreview() {
    const area = REPORT_AREAS[reportSt.areaIdx] || 'Monitor';
    const lvl = REPORT_LEVELS[reportSt.level] || 'Moderado';
    const firstLine = (reportSt.draft || '').split(/\r?\n/).find((l) => l.trim()) || 'Relato sem título';
    const cut = firstLine.trim().length > 70 ? `${firstLine.trim().slice(0, 70)}...` : firstLine.trim();
    const title = `[${lvl}] ${area}: ${cut}`;

    const lines = [
      title,
      '',
      '| Função | Gravidade | Versão |',
      '| --- | --- | --- |',
      `| ${area} | ${lvl} | ${APP_VERSION} |`,
      '',
      '### O que aconteceu',
      '',
      (reportSt.draft || '(descreva o problema no formulário)').trim(),
      '',
    ];
    if (reportSt.hasPhoto) {
      lines.push('### Foto', '', 'Apague esta linha e cole a foto aqui (Ctrl+V).', '');
    }
    if (reportSt.extras) {
      lines.push(
        '<details>',
        '<summary>Dados do PC e registro</summary>',
        '',
        '```text',
        `Prisma ${APP_VERSION} (release)`,
        'Windows 11 24H2 build 26100',
        'CPU: AMD Ryzen 7 9800X3D 8-Core Processor',
        'GPU: NVIDIA GeForce RTX 4080 SUPER driver 32.0.15.7242',
        'RAM: 32 GB',
        'Screen: 2560x1440 165 Hz, HDR on, scale 100%, 2 monitor(s)',
        'Admin: yes',
        'Language: pt',
        '',
        '2026-12-12 07:14:02 plano Prisma Jogo (modo jogo)',
        '2026-12-12 07:14:19 medidor: painel completo aberto (DX12)',
        '07:15:08 page: Medidor',
        '07:15:41 <user> abriu <path>',
        '07:16:02 «<name>» reconectou em <pc>',
        '```',
        '',
        '</details>'
      );
    }
    return { title, text: lines.join('\n') };
  }

  function renderPhotoThumb() {
    return `
      <div style="width:100%;height:152px;border-radius:9px;background:var(--bg);border:1px solid var(--border);padding:10px;display:flex;flex-direction:column;justify-content:space-between;overflow:hidden;">
        <div style="display:flex;align-items:center;justify-content:space-between;font-size:10.5px;color:var(--muted);">
          <span>Captura anexada · Área de jogo</span>
          <span style="color:var(--ok);">PNG</span>
        </div>
        <div style="display:flex;gap:8px;align-items:stretch;flex:1;margin:8px 0;">
          <div style="flex:1;border-radius:6px;background:var(--side);border:1px solid var(--line);display:flex;align-items:center;justify-content:center;font-size:11px;color:var(--muted);">
            Cena 1440p DX12
          </div>
          <div style="width:86px;border-radius:6px;background:var(--card2);border:1px solid var(--accent-bd);padding:6px;display:flex;flex-direction:column;gap:4px;font-size:10px;">
            <span style="color:var(--ok);font-weight:700;">118 FPS</span>
            <span style="color:var(--text2);">CPU 34%</span>
            <span style="color:var(--text2);">GPU 82%</span>
            <span style="color:var(--warn);">VRAM --</span>
          </div>
        </div>
        <div style="font-size:10.5px;color:var(--muted);display:flex;justify-content:space-between;">
          <span>Miniatura local</span>
          <span>Colar no GitHub (Ctrl+V)</span>
        </div>
      </div>`;
  }

  const screenReport = {
    id: 'report',
    navPage: 'Report',
    label: '8. Reportar bug',
    rustFile: 'src/pages/report.rs + src/report.rs',
    source: 'src/pages/report.rs + src/report.rs',
    states: [
      {
        id: 'filled',
        label: 'Formulário preenchido + foto',
        apply: () => {
          reportSt.view = 'form';
          reportSt.areaIdx = 17;
          reportSt.level = 1;
          reportSt.draft =
            'Ao abrir o Painel completo do Medidor (Ctrl+Alt+2) sobre um jogo DX12 em janela sem bordas e pressionar Alt+Tab duas vezes, a coluna de VRAM fica congelada até fechar e abrir o painel de novo.\n\nPassos:\n1. Abrir o jogo em 1440p janela sem bordas.\n2. Apertar Ctrl+Alt+2 para mostrar o painel completo.\n3. Alternar janela com Alt+Tab duas vezes.';
          reportSt.hasPhoto = true;
          reportSt.extras = true;
          reportSt.shortUrl = false;
        },
      },
      {
        id: 'empty',
        label: 'Formulário vazio (inicial)',
        apply: () => {
          reportSt.view = 'form';
          reportSt.areaIdx = 0;
          reportSt.level = 1;
          reportSt.draft = '';
          reportSt.hasPhoto = false;
          reportSt.extras = true;
          reportSt.shortUrl = false;
        },
      },
      {
        id: 'preview',
        label: 'Prévia sanitizada (Ver o que vai junto)',
        apply: () => {
          reportSt.view = 'preview';
          reportSt.areaIdx = 17;
          reportSt.level = 1;
          if (!reportSt.draft.trim()) {
            reportSt.draft = 'Coluna de VRAM do painel completo do Medidor congela após Alt+Tab em DX12.';
          }
          reportSt.hasPhoto = true;
          reportSt.extras = true;
        },
      },
      {
        id: 'sent',
        label: 'Confirmar no navegador (Sent)',
        apply: () => {
          reportSt.view = 'sent';
          reportSt.hasPhoto = true;
          reportSt.shortUrl = true;
        },
      },
      {
        id: 'direct',
        label: 'Envio direto (Device Flow)',
        apply: () => {
          reportSt.view = 'direct';
          reportSt.directState = 'code';
          reportSt.hasPhoto = true;
        },
      },
    ],
    audit: [
      '<strong>Cabeçalho real (<code>report.rs:269-275</code>):</strong> título <code>Reportar bug</code>, subtítulo <code>Preencha aqui. O navegador abre o GitHub com tudo escrito.</code>, badge <code>v2.5.9</code> (ou <code>Voltar</code> em Preview)',
      '<strong>Classificação (<code>report.rs:75-100</code>):</strong> seletor <code>Função com problema</code> com todas as 30 páginas de <code>NAV</code> + <code>Outra coisa</code>, gravidade segmentada <code>Leve</code> / <code>Moderado</code> / <code>Grave</code> com badge semântica e legenda real (<code>MEANING</code>)',
      '<strong>Descrição e limite (<code>report.rs:102-130</code>):</strong> caixa de texto com limite de 4.000 caracteres (<code>TEXT_MAX</code>) e bloqueio do envio quando vazia',
      '<strong>Cartão Foto opcional (<code>report.rs:20-67</code>):</strong> botões <code>Escolher</code> e <code>Colar</code> (da área de transferência), badge de resolução <code>1920 × 1080</code>, miniatura local e <code>Tirar a foto</code>',
      '<strong>Privacidade e prévia sanitizada (<code>report.rs:134-170</code>, <code>src/report.rs:223-321</code>):</strong> switch pílula <code>Incluir dados do PC e registro</code>, botão <code>Ver o que vai junto</code>, visualização do Markdown completo com substituição de <code>&lt;user&gt;</code>, <code>&lt;pc&gt;</code>, <code>&lt;path&gt;</code> e <code>&lt;name&gt;</code>',
      '<strong>Visão <code>Sent</code> (<code>report.rs:172-225</code>):</strong> passos dinâmicos para login no GitHub, texto grande que excede 6.500 bytes na URL (<code>short</code>) e colagem da foto, com <code>Copiar a foto</code>, <code>Copiar o relatório</code>, <code>Abrir de novo</code>, <code>Voltar ao formulário</code> e <code>Novo relatório</code>',
      '<strong>Visão <code>Direct</code> (<code>report.rs:227-267</code>):</strong> fluxo OAuth Device Code do GitHub (<code>Code</code>, <code>Sending</code>, <code>Done</code>, <code>Failed</code>) com código temporário sem guardar credenciais',
    ],
    render() {
      const sevCls = reportSt.level === 0 ? 'cyan' : reportSt.level === 1 ? 'warn' : 'rec';
      const sevColor = reportSt.level === 0 ? 'var(--accent)' : reportSt.level === 1 ? 'var(--warn)' : 'var(--rec)';
      const ready = reportSt.draft.trim().length > 0;

      let contentHtml = '';
      if (reportSt.view === 'form') {
        contentHtml = `
          <div class="energy-split">
            <div style="display:flex;flex-direction:column;gap:12px;">
              <!-- Cartão herói: Função e Gravidade -->
              <div class="card active-cyan">
                <div class="grid-2" style="gap:14px;">
                  <div>
                    <div style="font-size:12.5px;color:var(--text2);margin-bottom:6px;">Função com problema</div>
                    <select class="select" id="rep-area">
                      ${REPORT_AREAS.map((a, i) => `<option value="${i}" ${reportSt.areaIdx === i ? 'selected' : ''}>${esc(a)}</option>`).join('')}
                    </select>
                  </div>
                  <div>
                    <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;margin-bottom:6px;">
                      <span style="font-size:12.5px;color:var(--text2);">Gravidade</span>
                      <span class="badge ${sevCls}">${esc(REPORT_LEVELS[reportSt.level])}</span>
                    </div>
                    <div class="tabs" style="width:100%;display:flex;">
                      ${REPORT_LEVELS.map(
                        (lvl, i) => `<button class="tab-btn ${reportSt.level === i ? 'active' : ''}" data-rep-lvl="${i}" style="flex:1;justify-content:center;">${esc(lvl)}</button>`
                      ).join('')}
                    </div>
                    <div style="font-size:12px;color:${sevColor};margin-top:6px;">${esc(REPORT_MEANING[reportSt.level])}</div>
                  </div>
                </div>
              </div>

              <!-- Descrição -->
              <div class="card" style="display:flex;flex-direction:column;gap:8px;">
                <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;">
                  <label for="rep-draft" style="font-size:13px;font-weight:500;color:var(--text2);">O que aconteceu? Conte o que fez, o que esperava e o que viu.</label>
                  <span style="font-size:11.5px;color:var(--muted);">${reportSt.draft.length} / 4000</span>
                </div>
                <textarea id="rep-draft" rows="9" maxlength="4000" placeholder="Ex.: abri o Medidor em um jogo DX12, alternei a janela com Alt+Tab e..." style="width:100%;resize:vertical;min-height:175px;background:var(--bg);border:1px solid var(--border);border-radius:10px;color:var(--text);font:13.5px/1.5 var(--font);padding:11px 12px;outline:none;">${esc(reportSt.draft)}</textarea>
              </div>
            </div>

            <!-- Cartão Foto (opcional) -->
            <div class="card ${reportSt.hasPhoto ? 'active-ok' : ''}" style="display:flex;flex-direction:column;gap:12px;">
              <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;">
                <h2 class="card-title" style="font-size:14.5px;">Foto (opcional)</h2>
                ${reportSt.hasPhoto ? `<span class="badge ok">${esc(reportSt.photoDim)}</span>` : ''}
              </div>
              ${
                reportSt.hasPhoto
                  ? `
                    ${renderPhotoThumb()}
                    <button class="btn" id="rep-photo-rm" style="width:100%;">Tirar a foto</button>`
                  : `
                    <div style="font-size:13px;color:var(--muted);line-height:1.5;min-height:112px;">
                      Ajuda em bugs visuais. Use o atalho de foto do Prisma (Ctrl+Alt+P), copie e clique em Colar.
                    </div>
                    <div style="display:flex;gap:8px;">
                      <button class="btn" id="rep-photo-pick" style="flex:1;">Escolher</button>
                      <button class="btn" id="rep-photo-paste" style="flex:1;">Colar</button>
                    </div>`
              }
            </div>
          </div>

          <!-- Rodapé: privacidade + envio -->
          <div class="card" style="padding:14px 16px;">
            <div style="display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap;">
              <div style="display:flex;align-items:center;gap:12px;flex-wrap:wrap;">
                ${switchHtml('rep-extras', reportSt.extras, 'Incluir dados do PC e registro')}
                <button class="btn sm" id="rep-see">Ver o que vai junto</button>
              </div>
              <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
                <button class="btn" id="rep-send-direct" ${ready ? '' : 'disabled'}>Enviar direto</button>
                <button class="btn primary" id="rep-send-web" ${ready ? '' : 'disabled'}>Enviar pelo navegador</button>
              </div>
            </div>
            <div style="margin-top:8px;font-size:12px;color:var(--muted);">
              A página do GitHub é pública. Nome de usuário, nome do PC e caminhos de arquivo não vão junto.
            </div>
          </div>`;
      } else if (reportSt.view === 'preview') {
        const pv = buildReportPreview();
        contentHtml = `
          <div class="card" style="padding:12px 16px;flex:none;">
            <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;">
              <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
                <span style="font-size:13px;font-weight:600;color:var(--text);">Sanitização aplicada automaticamente</span>
                <span class="badge ok">Usuário → &lt;user&gt;</span>
                <span class="badge ok">PC → &lt;pc&gt;</span>
                <span class="badge ok">Caminhos → &lt;path&gt;</span>
                <span class="badge ok">Perfis → &lt;name&gt;</span>
              </div>
              <div style="display:flex;gap:8px;">
                <button class="btn sm" id="rep-pv-copy">Copiar texto</button>
                <button class="btn sm primary" id="rep-pv-send">Enviar pelo navegador</button>
              </div>
            </div>
          </div>
          <div class="card pane-scroll" style="flex:1;padding:14px 16px;">
            <div class="pane-body">
              <pre style="margin:0;white-space:pre-wrap;word-break:break-word;font:12.5px/1.55 Consolas,'Cascadia Code',monospace;color:var(--text2);background:var(--bg);border:1px solid var(--border);border-radius:10px;padding:14px;">${esc(pv.text)}</pre>
            </div>
          </div>`;
      } else if (reportSt.view === 'sent') {
        const steps = ['Se o GitHub pedir, entre na sua conta. O texto continua lá depois.'];
        if (reportSt.shortUrl) {
          steps.push('O texto era grande demais para o endereço: clique na descrição, selecione tudo e aperte Ctrl+V.');
        }
        if (reportSt.hasPhoto) {
          steps.push(
            reportSt.shortUrl
              ? 'Clique em Copiar a foto, depois clique no fim da descrição e aperte Ctrl+V.'
              : 'Clique no fim da descrição e aperte Ctrl+V: a foto já está copiada.'
          );
        }
        steps.push('Confira o texto e clique em Create no GitHub.');

        contentHtml = `
          <div class="card active-cyan" style="padding:20px 22px;">
            <div class="card-head" style="margin-bottom:14px;">
              <div>
                <h2 class="card-title" style="font-size:16.5px;">Falta só confirmar no navegador</h2>
                <div class="card-sub">A página de nova issue em github.com/maliquem/Prisma foi aberta com seu relato.</div>
              </div>
              <div style="display:flex;gap:6px;">
                ${reportSt.shortUrl ? '<span class="badge warn">Texto longo (Ctrl+V)</span>' : '<span class="badge ok">URL pronta</span>'}
                ${reportSt.hasPhoto ? '<span class="badge cyan">Com foto</span>' : ''}
              </div>
            </div>
            <div style="display:flex;flex-direction:column;gap:12px;margin-bottom:18px;">
              ${steps
                .map(
                  (s, i) => `
                    <div style="display:flex;align-items:center;gap:12px;">
                      <span style="width:26px;height:26px;border-radius:50%;background:var(--card2);border:1px solid var(--accent-bd);color:var(--accent);font-size:12.5px;font-weight:700;display:inline-flex;align-items:center;justify-content:center;flex:none;">${i + 1}</span>
                      <span style="font-size:13.5px;color:var(--text2);">${esc(s)}</span>
                    </div>`
                )
                .join('')}
            </div>
            <div style="display:flex;gap:8px;flex-wrap:wrap;padding-top:12px;border-top:1px solid var(--line);">
              ${reportSt.hasPhoto ? '<button class="btn" id="rep-copy-photo">Copiar a foto</button>' : ''}
              <button class="btn" id="rep-copy-text">Copiar o relatório</button>
              <button class="btn" id="rep-open-again">Abrir de novo</button>
            </div>
          </div>

          <div style="display:flex;justify-content:flex-end;gap:8px;">
            <button class="btn" id="rep-back-form">Voltar ao formulário</button>
            <button class="btn primary" id="rep-new">Novo relatório</button>
          </div>`;
      } else {
        // View::Direct (Device Flow)
        const st = reportSt.directState;
        const working = ['asking', 'code', 'sending'].includes(st);
        const hero = st === 'done' || st === 'code';
        let body = '';
        if (st === 'asking') {
          body = '<h2 class="card-title" style="font-size:16.5px;">Falando com o GitHub…</h2><p style="margin:8px 0 0;color:var(--text2);">Solicitando código temporário de autorização (Device Flow).</p>';
        } else if (st === 'code') {
          body = `
            <h2 class="card-title" style="font-size:16.5px;margin-bottom:10px;">Digite este código na página que abriu</h2>
            <div style="display:flex;align-items:center;gap:14px;flex-wrap:wrap;margin:10px 0 12px;">
              <div style="font:700 30px/1 Consolas,'Cascadia Code',monospace;letter-spacing:0.12em;color:var(--accent);background:var(--bg);border:1px solid var(--accent-bd);border-radius:10px;padding:12px 18px;">${esc(reportSt.directCode)}</div>
              <button class="btn" id="rep-copy-code">Copiar código</button>
            </div>
            <p style="margin:0;font-size:13px;color:var(--text2);line-height:1.5;">Depois de autorizar, o Prisma cria a página sozinho. A autorização vale só para este envio e não fica guardada.</p>`;
        } else if (st === 'sending') {
          body = '<h2 class="card-title" style="font-size:16.5px;">Enviando…</h2><p style="margin:8px 0 12px;color:var(--text2);">Criando a issue no repositório maliquem/Prisma.</p><div class="bar-track" style="max-width:340px;"><div class="bar-fill" style="width:74%;"></div></div>';
        } else if (st === 'done') {
          body = `
            <h2 class="card-title" style="font-size:16.5px;color:var(--ok);">Relatório enviado. Obrigado!</h2>
            <p style="margin:8px 0 0;font-size:13.5px;color:var(--text2);line-height:1.5;">${
              reportSt.hasPhoto
                ? 'A página abriu no navegador. A foto está copiada: clique no campo de comentário, aperte Ctrl+V e clique em Comment.'
                : 'A página abriu no navegador.'
            }</p>`;
        } else {
          body = '<h2 class="card-title" style="font-size:16.5px;color:var(--warn);">Não deu para enviar direto</h2><p style="margin:8px 0 0;font-size:13.5px;color:var(--text2);">O código expirou ou o GitHub não respondeu. Você pode tentar de novo ou usar Enviar pelo navegador.</p>';
        }

        contentHtml = `
          <div class="card ${hero ? 'active-cyan' : ''}" style="padding:20px 22px;">
            ${body}
            <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;margin-top:18px;padding-top:12px;border-top:1px solid var(--line);">
              <div style="display:flex;gap:8px;flex-wrap:wrap;">
                <button class="btn" id="rep-d-back">${working ? 'Cancelar' : 'Voltar ao formulário'}</button>
                ${st === 'done' ? '<button class="btn primary" id="rep-new">Novo relatório</button>' : ''}
              </div>
              <div class="tabs">
                <button class="tab-btn ${st === 'code' ? 'active' : ''}" data-rep-ds="code">Código</button>
                <button class="tab-btn ${st === 'sending' ? 'active' : ''}" data-rep-ds="sending">Enviando</button>
                <button class="tab-btn ${st === 'done' ? 'active' : ''}" data-rep-ds="done">Enviado</button>
                <button class="tab-btn ${st === 'failed' ? 'active' : ''}" data-rep-ds="failed">Falha</button>
              </div>
            </div>
          </div>`;
      }

      return `
        <div class="page-head">
          <div>
            <h1 class="page-title">Reportar bug</h1>
            <p class="page-sub">Preencha aqui. O navegador abre o GitHub com tudo escrito.</p>
          </div>
          <div class="head-actions">
            ${
              reportSt.view === 'preview'
                ? '<button class="btn" id="rep-back-form">Voltar</button>'
                : `<span class="badge cyan">v${APP_VERSION}</span>`
            }
          </div>
        </div>
        ${contentHtml}
      `;
    },
    bind(root, ctx) {
      root.querySelector('#rep-area')?.addEventListener('change', (e) => {
        reportSt.areaIdx = +e.target.value;
        ctx.rerender();
      });
      root.querySelectorAll('[data-rep-lvl]').forEach((b) =>
        b.addEventListener('click', () => {
          reportSt.level = +b.dataset.repLvl;
          ctx.rerender();
        })
      );
      root.querySelector('#rep-draft')?.addEventListener('input', (e) => {
        reportSt.draft = e.target.value;
        ctx.rerenderKeepFocus('#rep-draft');
      });
      root.querySelector('#rep-photo-pick')?.addEventListener('click', () => {
        reportSt.hasPhoto = true;
        reportSt.photoDim = '1920 × 1080';
        ctx.toast('Imagem anexada ao relatório');
        ctx.rerender();
      });
      root.querySelector('#rep-photo-paste')?.addEventListener('click', () => {
        reportSt.hasPhoto = true;
        reportSt.photoDim = '2560 × 1440';
        ctx.toast('Imagem colada da área de transferência');
        ctx.rerender();
      });
      root.querySelector('#rep-photo-rm')?.addEventListener('click', () => {
        reportSt.hasPhoto = false;
        ctx.rerender();
      });
      root.querySelector('#rep-extras')?.addEventListener('click', () => {
        reportSt.extras = !reportSt.extras;
        ctx.rerender();
      });
      root.querySelector('#rep-see')?.addEventListener('click', () => {
        reportSt.view = 'preview';
        ctx.rerender();
      });
      root.querySelector('#rep-send-web')?.addEventListener('click', () => {
        reportSt.shortUrl = reportSt.draft.length > 900;
        reportSt.view = 'sent';
        ctx.toast('Página do GitHub aberta no navegador');
        ctx.rerender();
      });
      root.querySelector('#rep-send-direct')?.addEventListener('click', () => {
        reportSt.view = 'direct';
        reportSt.directState = 'code';
        ctx.rerender();
      });
      root.querySelector('#rep-pv-copy')?.addEventListener('click', () => {
        ctx.toast('Relatório sanitizado copiado');
      });
      root.querySelector('#rep-pv-send')?.addEventListener('click', () => {
        reportSt.view = 'sent';
        ctx.toast('Página do GitHub aberta no navegador');
        ctx.rerender();
      });
      root.querySelector('#rep-copy-photo')?.addEventListener('click', () => {
        ctx.toast('Foto copiada — cole no GitHub com Ctrl+V');
      });
      root.querySelector('#rep-copy-text')?.addEventListener('click', () => {
        ctx.toast('Relatório copiado para a área de transferência');
      });
      root.querySelector('#rep-open-again')?.addEventListener('click', () => {
        ctx.toast('Reabrindo nova issue no GitHub');
      });
      root.querySelector('#rep-copy-code')?.addEventListener('click', () => {
        ctx.toast(`Código ${reportSt.directCode} copiado`);
      });
      root.querySelector('#rep-back-form')?.addEventListener('click', () => {
        reportSt.view = 'form';
        ctx.rerender();
      });
      root.querySelector('#rep-d-back')?.addEventListener('click', () => {
        reportSt.view = 'form';
        ctx.rerender();
      });
      root.querySelector('#rep-new')?.addEventListener('click', () => {
        reportSt.draft = '';
        reportSt.hasPhoto = false;
        reportSt.level = 1;
        reportSt.view = 'form';
        ctx.toast('Novo relatório iniciado');
        ctx.rerender();
      });
      root.querySelectorAll('[data-rep-ds]').forEach((b) =>
        b.addEventListener('click', () => {
          reportSt.directState = b.dataset.repDs;
          ctx.rerender();
        })
      );
    },
  };

  // ============================================================================
  // TELA 9 — NOVIDADES (src/pages/news.rs + CHANGELOG.md)
  // ============================================================================
  const CHANGELOG_RELEASES = [
    {
      ver: '2.5.9',
      items: [
        {
          pt: '**Backup — esteira Torrent → Drive (qBittorrent WebUI)**: adicionada a nova sub-aba **Torrent** no Backup que controla o qBittorrent local (endereço, porta da Web UI configurável, login opcional salvo no Gerenciador de Credenciais do Windows e botão **Testar conexão**) para arquivar torrents grandes direto no Google Drive (`Prisma Arquivo/<torrent>/...`) dentro de uma cota local de disco (padrão 100 GB). Inclui árvore virtualizada de seleção (O(1) para 50 mil+ arquivos), janela deslizante com verificação de tamanho e SHA-256 antes de apagar localmente, pausa/retomada automática no limite diário de 750 GB do Drive e **Retomar sozinho se o PC reiniciar**.',
          en: '**Backup — Torrent → Drive pipeline (qBittorrent WebUI)**: added a new **Torrent** sub-tab in Backup controlling a local qBittorrent instance to archive large multi-file torrents directly to Google Drive within a configurable local disk quota (default 100 GB), with O(1) virtualized tree, SHA-256 verification before local deletion, 750 GB/day auto-pause, and **Auto-resume if PC restarts**.',
        },
      ],
    },
    {
      ver: '2.5.8',
      items: [
        {
          pt: '**Backup — configurar regras antes do primeiro envio e botão "Atualizar lista" local**: pastas adicionadas pela janela do Backup agora entram em **Só manual** com varredura apenas local; alterar exclusões, árvore de arquivos, regras ou o filtro de pastas de build remove na hora da tela os itens recém-excluídos; e o novo botão **Atualizar lista** na aba Estado revarre localmente sob demanda.',
          en: '**Backup — configure rules before first upload and local "Refresh list"**: folders added via Backup now start in **Manual** mode with a local-only scan; editing exclusions or tree selections prunes excluded items immediately; and **Refresh list** rescans locally on demand.',
        },
      ],
    },
    {
      ver: '2.5.7',
      items: [
        {
          pt: '**Backup — exclusão automática de pastas de build, dependências e cache**: adicionada a opção por pasta **"Ignorar pastas de build, dependências e cache"** (ligada por padrão) que pula `node_modules`, `.venv`, `__pycache__`, `.next`, `.gradle`, `.cache`, `cmake-build-*` e artefatos intermediários, além de pular `target`, `build`, `dist` e `out` de forma contextual junto a `Cargo.toml`/`package.json`/`CMakeLists.txt`.',
          en: '**Backup — automatic build, dependency, and cache exclusion**: added per-folder **"Ignore build, dependency, and cache folders"** (enabled by default) skipping `node_modules`, `.venv`, `__pycache__`, and context-aware `target`/`build`/`dist` directories.',
        },
        {
          pt: '**Backup — simulação instantânea ao ligar regras de exclusão**: `backup::simulate` agora confere no disco apenas os caminhos do índice (`O(|índice|)`), corrigindo o travamento em "Simulando…" em pastas grandes.',
          en: '**Backup — instant deletion-rule simulation**: `backup::simulate` now checks only indexed paths on disk (`O(|index|)`), fixing the "Simulating…" stall on large folders.',
        },
      ],
    },
    {
      ver: '2.5.6',
      items: [
        {
          pt: '**Controles nativamente Steam Input**: suporte HID nativo (`Family::Steam`) para **HORI Wireless HORIPAD for Steam**, **Valve Steam Controller** (USB, dongle e BLE) e **Valve Steam Deck**, incluindo botões traseiros (`L4`/`R4`/`PL`/`PR`), touchpads, IMU de 6 eixos e bateria, com cartão ao vivo `Gyro e touchpad`.',
          en: '**Native Steam Input controllers**: native HID support (`Family::Steam`) for **HORI Wireless HORIPAD for Steam**, **Valve Steam Controller** (wired, dongle, BLE), and **Valve Steam Deck**, including back buttons, touchpads, 6-axis IMU, and live `Gyro and touchpad` card.',
        },
      ],
    },
    {
      ver: '2.5.5',
      items: [
        {
          pt: '**Estabilidade da ponte com o Prisma Launcher (`prisma-link`)**: corrigido o timeout de `Request::Hdr`, evitada queda de pipe por estouro de 64 KiB em respostas grandes de saves/arquivos, movidas operações lentas para fora da thread da janela (`Outcome::Later`) e adicionadas notificações `Watch` para mudanças globais de replay, HDR, modo de compartilhamento, equalizador e shaders.',
          en: '**Prisma Launcher bridge reliability (`prisma-link`)**: fixed `Request::Hdr` timeouts, prevented 64 KiB `MAX_FRAME` drops on large replies, moved slow file operations off the UI thread, and added `Watch` notifications for global option changes.',
        },
      ],
    },
    {
      ver: '2.5.4',
      items: [
        {
          pt: '**Compartilhar tela — fim dos blocos pretos nos overlays do Prisma**: desativa `WDA_EXCLUDEFROMCAPTURE` enquanto houver espectadores conectados para que Medidor, Widget, Toasts e menus de Shader/HDR apareçam normalmente na transmissão.',
          en: '**Share screen — no black rectangles on Prisma overlays**: switches `WDA_EXCLUDEFROMCAPTURE` to `WDA_NONE` while viewers are connected so overlays render normally under Desktop Duplication.',
        },
        {
          pt: '**Backup do Google Drive — cliente OAuth embutido**: a release agora embute o cliente OAuth Desktop do Google Drive para entrar direto pelo botão **Entrar** sem criar projeto no Google Cloud.',
          en: '**Google Drive Backup — built-in OAuth client**: release builds now embed the Google Drive OAuth Desktop client so users can sign in directly with **Sign in**.',
        },
      ],
    },
    {
      ver: '2.5.3',
      items: [
        {
          pt: '**HDR do Prisma — abrir direto pelo Prisma**: o botão **"Abrir com HDR"** agora abre jogos da Steam e fora dela direto pelo Prisma sem exigir `--hdr %command%` na Steam.',
          en: '**Prisma HDR — launch directly from Prisma**: **"Open with HDR"** now launches Steam and non-Steam games directly without requiring `--hdr %command%` in Steam Launch Options.',
        },
        {
          pt: '**% de GPU consistente em todos os medidores**: uso de GPU alinhado ao total real da placa (`NVML` em placas NVIDIA) no Monitor, Medidor, Desempenho e HUD do Compartilhar tela.',
          en: '**Consistent GPU % across all meters**: aligned per-process and engine GPU utilization to total NVML GPU load on NVIDIA cards.',
        },
      ],
    },
    {
      ver: '2.5.2',
      items: [
        {
          pt: '**Compartilhar tela — motor 3D do NVENC zerado sem engasgos**: codificação CBR 4:2:0 em `TWO_PASS_FULL_RESOLUTION` com guarda dinâmica de `minQP`, priorizando HEVC em 4:2:0.',
          en: '**Share screen — NVENC 3D GPU usage eliminated without stutter**: switched 4:2:0 CBR encoding to `TWO_PASS_FULL_RESOLUTION` with dynamic `minQP` control.',
        },
        {
          pt: '**Atalhos globais estáveis**: gancho `WH_KEYBOARD_LL` movido para thread dedicada sem travas (`prisma-hotkeys`), com rearme automático ao reiniciar Explorer ou retomar suspensão.',
          en: '**Global shortcuts reliability**: moved `WH_KEYBOARD_LL` into a dedicated lock-free `prisma-hotkeys` thread with automatic re-arm on Explorer restart and sleep resume.',
        },
      ],
    },
    {
      ver: '2.5.0',
      items: [
        {
          pt: '**Lembretes (página nova)**: tipos próprios, níveis de importância, recorrência, soneca, 4 estilos de cartão com prioridade sobre tela cheia, tons WASAPI, Telegram e sincronização.',
          en: '**Reminders (new page)**: custom types, importance levels, recurrence, snooze, 4 card styles, WASAPI tones, Telegram alerts, and Drive/P2P sync.',
        },
        {
          pt: '**Exportar e Importar por função**: salva e restaura pacotes `.prisma-cfg.zip` em Configurações (aba **Exportar**) omitindo chaves/tokens e adaptando caminhos automaticamente.',
          en: '**Export and Import by feature**: save and restore `.prisma-cfg.zip` bundles in Settings (**Export** tab) leaving out keys/tokens and matching program paths automatically.',
        },
      ],
    },
  ];

  const newsSt = {
    fromVer: '2.5.4', // null = todas as versões, ou string como '2.5.4'
    query: '',
    en: false,
  };

  function cmpVer(a, b) {
    const pa = a.split('.').map(Number);
    const pb = b.split('.').map(Number);
    for (let i = 0; i < Math.max(pa.length, pb.length); i++) {
      const d = (pa[i] || 0) - (pb[i] || 0);
      if (d !== 0) return d;
    }
    return 0;
  }

  const screenNews = {
    id: 'news',
    navPage: 'News',
    label: '9. Novidades',
    rustFile: 'src/pages/news.rs + CHANGELOG.md',
    source: 'src/pages/news.rs + CHANGELOG.md',
    states: [
      {
        id: 'since-update',
        label: 'Pós-atualização (2.5.4 → 2.5.9)',
        apply: () => {
          newsSt.fromVer = '2.5.4';
          newsSt.query = '';
          newsSt.en = false;
        },
      },
      {
        id: 'all',
        label: 'Todas as versões (histórico)',
        apply: () => {
          newsSt.fromVer = null;
          newsSt.query = '';
          newsSt.en = false;
        },
      },
      {
        id: 'search',
        label: 'Busca filtrada ("Backup")',
        apply: () => {
          newsSt.fromVer = null;
          newsSt.query = 'Backup';
          newsSt.en = false;
        },
      },
      {
        id: 'en',
        label: 'Changelog em Inglês (EN)',
        apply: () => {
          newsSt.fromVer = null;
          newsSt.query = '';
          newsSt.en = true;
        },
      },
    ],
    audit: [
      '<strong>Cabeçalho dinâmico (<code>news.rs:85-101</code>):</strong> mostra <code>O que mudou da versão 2.5.4 para a 2.5.9</code> quando aberto após atualizar (com botão <code>Ver todas as versões</code>) ou <code>O que mudou em cada versão</code> no histórico completo, além do CTA único <code>Continuar</code>',
      '<strong>Cartão herói da versão atual (<code>news.rs:103-116</code>):</strong> emblema do Prisma, <code>Prisma 2.5.9</code>, badges <code>Novidades</code> (violet) e <code>v2.5.9</code> (cyan) + atalhos para <code>Configurações → Atualizações</code> e GitHub Releases',
      '<strong>Leitura bilíngue real do <code>CHANGELOG.md</code> (<code>news.rs:12-32</code>, <code>65-83</code>):</strong> versões publicadas da mais nova para a mais antiga (omitindo <code>Unreleased</code>), alternância <code>PT-BR / EN</code> e busca instantânea por recurso',
      '<strong>Badge <code>Em uso</code> (<code>news.rs:137-139</code>):</strong> destacada em verde ao lado da versão instalada (<code>Versão 2.5.9</code>), separadores horizontais limpos entre versões e itens com marcador azul tonal',
    ],
    render() {
      const sub = newsSt.fromVer
        ? newsSt.en
          ? `What changed from version ${newsSt.fromVer} to ${APP_VERSION}`
          : `O que mudou da versão ${newsSt.fromVer} para a ${APP_VERSION}`
        : newsSt.en
        ? 'What changed in each version'
        : 'O que mudou em cada versão';

      const q = fold(newsSt.query).trim();
      const releases = CHANGELOG_RELEASES.filter((r) => !newsSt.fromVer || cmpVer(r.ver, newsSt.fromVer) > 0)
        .map((r) => {
          const items = r.items.filter((it) => {
            if (!q) return true;
            return fold(`${r.ver} ${it.pt} ${it.en}`).includes(q);
          });
          return { ...r, items };
        })
        .filter((r) => r.items.length > 0);

      const totalItems = releases.reduce((acc, r) => acc + r.items.length, 0);

      return `
        <div class="page-head">
          <div>
            <h1 class="page-title">${newsSt.en ? "What's new" : 'Novidades'}</h1>
            <p class="page-sub">${esc(sub)}</p>
          </div>
          <div class="head-actions">
            ${newsSt.fromVer ? `<button class="btn" id="news-all">${newsSt.en ? 'See all versions' : 'Ver todas as versões'}</button>` : ''}
            <button class="btn primary" id="news-ok">${newsSt.en ? 'Continue' : 'Continuar'}</button>
          </div>
        </div>

        <!-- Cartão Herói -->
        <div class="card active-cyan" style="padding:14px 18px;flex:none;">
          <div style="display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap;">
            <div style="display:flex;align-items:center;gap:12px;">
              ${logoSvg(30)}
              <div>
                <div style="font-size:16px;font-weight:600;color:var(--text);">Prisma ${APP_VERSION}</div>
                <div style="font-size:12.5px;color:var(--text2);">${esc(sub)}</div>
              </div>
            </div>
            <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
              <span class="badge violet">${newsSt.en ? "What's new" : 'Novidades'}</span>
              <span class="badge cyan">v${APP_VERSION}</span>
              <button class="btn sm" id="news-open-upd">${newsSt.en ? 'Check updates' : 'Atualizações'}</button>
              <button class="btn sm" data-toast="Abrindo github.com/maliquem/Prisma/releases">GitHub</button>
            </div>
          </div>
        </div>

        <!-- Barra de busca e filtro -->
        <div class="card" style="padding:10px 14px;flex:none;">
          <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;">
            <div class="search-box" style="flex:1;min-width:220px;max-width:380px;height:34px;">
              <span style="color:var(--muted);">⌕</span>
              <input id="news-q" type="text" value="${esc(newsSt.query)}" placeholder="${newsSt.en ? 'Filter changelog… (e.g. Backup, HDR, NVENC)' : 'Filtrar notas de versão… (ex.: Backup, HDR, NVENC)'}">
              ${newsSt.query ? '<button class="btn sm" id="news-q-clear" style="height:22px;padding:0 6px;border:0;background:transparent;color:var(--muted);">✕</button>' : ''}
            </div>
            <div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap;">
              <span style="font-size:12px;color:var(--muted);">${releases.length} ${releases.length === 1 ? 'versão' : 'versões'} · ${totalItems} ${totalItems === 1 ? 'mudança' : 'mudanças'}</span>
              <div class="tabs">
                <button class="tab-btn ${!newsSt.en ? 'active' : ''}" data-news-lang="pt">PT-BR</button>
                <button class="tab-btn ${newsSt.en ? 'active' : ''}" data-news-lang="en">EN</button>
              </div>
            </div>
          </div>
        </div>

        <!-- Lista de versões -->
        <div class="card pane-scroll" style="flex:1;padding:16px 20px;">
          <div class="pane-body" style="display:flex;flex-direction:column;gap:18px;">
            ${
              releases.length === 0
                ? '<div style="padding:22px 8px;color:var(--muted);font-size:13.5px;">Nenhuma mudança encontrada para essa busca.</div>'
                : releases
                    .map(
                      (r, idx) => `
                        <div style="${idx > 0 ? 'border-top:1px solid var(--line);padding-top:16px;' : ''}">
                          <div style="display:flex;align-items:center;gap:10px;margin-bottom:10px;flex-wrap:wrap;">
                            <h2 style="margin:0;font-size:18px;font-weight:600;color:var(--accent);">${newsSt.en ? 'Version' : 'Versão'} ${esc(r.ver)}</h2>
                            ${r.ver === APP_VERSION ? `<span class="badge ok">${newsSt.en ? 'In use' : 'Em uso'}</span>` : ''}
                          </div>
                          <div style="display:flex;flex-direction:column;gap:9px;">
                            ${r.items
                              .map(
                                (it) => `
                                  <div style="display:flex;gap:10px;align-items:flex-start;font-size:13.5px;color:var(--text2);line-height:1.52;">
                                    <span style="color:var(--accent);font-size:10px;margin-top:6px;flex:none;">●</span>
                                    <span>${richText(newsSt.en ? it.en : it.pt)}</span>
                                  </div>`
                              )
                              .join('')}
                          </div>
                        </div>`
                    )
                    .join('')
            }
          </div>
        </div>
      `;
    },
    bind(root, ctx) {
      root.querySelector('#news-all')?.addEventListener('click', () => {
        newsSt.fromVer = null;
        ctx.rerender();
      });
      root.querySelector('#news-ok')?.addEventListener('click', () => {
        ctx.go('monitor');
      });
      root.querySelector('#news-open-upd')?.addEventListener('click', () => {
        adjSt.tab = 0;
        ctx.go('adjust');
      });
      root.querySelector('#news-q')?.addEventListener('input', (e) => {
        newsSt.query = e.target.value;
        ctx.rerenderKeepFocus('#news-q');
      });
      root.querySelector('#news-q-clear')?.addEventListener('click', () => {
        newsSt.query = '';
        ctx.rerender();
      });
      root.querySelectorAll('[data-news-lang]').forEach((b) =>
        b.addEventListener('click', () => {
          newsSt.en = b.dataset.newsLang === 'en';
          ctx.rerender();
        })
      );
    },
  };

  // ============================================================================
  // TELA 10 — BOAS-VINDAS & SELETOR (src/pages/welcome.rs + picker.rs + catalog.rs)
  // ============================================================================
  const PICKER_TARGETS = [
    { id: 'ShaderGame', label: 'Shaders · Adicionar jogo' },
    { id: 'MeterGame', label: 'Medidor · Adicionar jogo' },
    { id: 'Fullscreen', label: 'Fullscreenizer · Adicionar programa' },
    { id: 'HdrGame', label: 'HDR · Adicionar jogo' },
    { id: 'Sound', label: 'Som · Adicionar programa' },
    { id: 'NvGame', label: 'Driver NVIDIA · Adicionar jogo' },
    { id: 'RunKey', label: 'Atalhos · Programa do atalho' },
    { id: 'PadProgram', label: 'Controles · Escolher programa' },
    { id: 'RadialProgram', label: 'Controles · Programa no radial' },
    { id: 'PadGame', label: 'Controles · Abre sozinho com' },
  ];

  // Fontes reais de catalog::list (src/sys/catalog.rs:146-162)
  const CATALOG_PROGRAMS = [
    { id: 'p1', name: 'Elden Ring', exe: 'eldenring.exe', path: 'D:\\Jogos\\Steam\\steamapps\\common\\ELDEN RING\\Game\\eldenring.exe', src: 'store', srcLabel: 'Steam', ico: 'ER', open: true },
    { id: 'p2', name: 'Cyberpunk 2077', exe: 'Cyberpunk2077.exe', path: 'D:\\Jogos\\Steam\\steamapps\\common\\Cyberpunk 2077\\bin\\x64\\Cyberpunk2077.exe', src: 'store', srcLabel: 'Steam', ico: 'CP', open: false },
    { id: 'p3', name: 'Alan Wake 2', exe: 'AlanWake2.exe', path: 'D:\\Jogos\\Epic\\AlanWake2\\AlanWake2.exe', src: 'store', srcLabel: 'Epic', ico: 'AW', open: false },
    { id: 'p4', name: 'PCSX2', exe: 'pcsx2-qt.exe', path: 'D:\\Emuladores\\PCSX2\\pcsx2-qt.exe', src: 'open', srcLabel: 'Aberto agora', ico: 'P2', open: true },
    { id: 'p5', name: 'OBS Studio', exe: 'obs64.exe', path: 'C:\\Program Files\\obs-studio\\bin\\64bit\\obs64.exe', src: 'start', srcLabel: 'Menu Iniciar', ico: 'OB', open: true },
    { id: 'p6', name: 'Visual Studio Code', exe: 'Code.exe', path: 'C:\\Users\\jael1\\AppData\\Local\\Programs\\Microsoft VS Code\\Code.exe', src: 'start', srcLabel: 'Menu Iniciar', ico: 'VS', open: true },
    { id: 'p7', name: 'Discord', exe: 'Discord.exe', path: 'C:\\Users\\jael1\\AppData\\Local\\Discord\\app-1.0.9178\\Discord.exe', src: 'installed', srcLabel: 'Instalado', ico: 'DC', open: false },
    { id: 'p8', name: 'Spotify', exe: 'Spotify.exe', path: 'C:\\Program Files\\WindowsApps\\SpotifyAB.SpotifyMusic\\Spotify.exe', src: 'start', srcLabel: 'Microsoft Store', ico: 'SP', open: false },
    { id: 'p9', name: 'DuckStation', exe: 'duckstation-qt-x64-ReleaseLTCG.exe', path: 'D:\\Emuladores\\DuckStation\\duckstation-qt-x64-ReleaseLTCG.exe', src: 'installed', srcLabel: 'Instalado', ico: 'DS', open: false },
    { id: 'p10', name: 'Shadow Hearts (Recomp)', exe: 'shadow_hearts.exe', path: 'D:\\Jogos\\Recomp\\ShadowHearts\\shadow_hearts.exe', src: 'open', srcLabel: 'Aberto agora', ico: 'SH', open: true },
  ];

  const welSt = {
    mode: 'step1', // 'step1' | 'step2' | 'picker'
    lang: 0,
    // Estado já existente no PC (para demonstrar "Já feito")
    alreadyInstalled: false,
    alreadyAdmin: false,
    alreadyTm: false,
    alreadyPaste: false,
    alreadyDel: false,
    // Escolhas do Passo 1 (welcome.rs Choices::new())
    install: true,
    admin: true,
    taskmgr: true,
    paste: false,
    del: false,
    hide: true,
    delModal: false,
    // Passo 2
    funcsOff: defaultFuncsOff(),
    funcsQuery: '',
    // Seletor de programa (picker.rs)
    pickerTarget: 'ShaderGame',
    pickerQuery: '',
    pickerFilter: 'all', // 'all' | 'open' | 'store' | 'start' | 'installed'
    pickerLoading: false,
    pickerMenuOpen: false,
    pickerSelId: 'p1',
  };

  function welcomeChoiceCard({ key, title, body, checked, done, locked }) {
    const rightEl = done
      ? '<span class="badge cyan">Já feito</span>'
      : locked
      ? '<span class="badge">Precisa instalar</span>'
      : `<span class="switch ${checked ? 'on' : ''}"></span>`;
    const activeCls = done ? 'active-cyan' : !locked && checked ? 'active-cyan' : '';
    const cursor = done || locked ? 'default' : 'pointer';
    const opacity = locked ? '0.62' : '1';
    return `
      <div class="card ${activeCls}" data-wel-row="${esc(key)}" style="padding:13px 16px;cursor:${cursor};opacity:${opacity};">
        <div style="display:flex;align-items:center;justify-content:space-between;gap:14px;">
          <div style="min-width:0;">
            <div style="font-size:14px;font-weight:600;color:${locked ? 'var(--muted)' : 'var(--text)'};">${esc(title)}</div>
            <div style="font-size:12.5px;color:var(--muted);margin-top:3px;line-height:1.45;">${esc(body)}</div>
          </div>
          <div style="flex:none;">${rightEl}</div>
        </div>
      </div>`;
  }

  const screenWelcome = {
    id: 'welcome',
    navPage: 'Welcome',
    label: '10. Boas-vindas & Seletor',
    rustFile: 'src/pages/welcome.rs + src/pages/picker.rs + src/sys/catalog.rs',
    source: 'src/pages/welcome.rs + src/pages/picker.rs + src/sys/catalog.rs',
    states: [
      {
        id: 'step1-fresh',
        label: 'Boas-vindas · Passo 1 (novo PC)',
        apply: () => {
          welSt.mode = 'step1';
          welSt.lang = 0;
          welSt.alreadyInstalled = false;
          welSt.alreadyAdmin = false;
          welSt.alreadyTm = false;
          welSt.alreadyPaste = false;
          welSt.alreadyDel = false;
          welSt.install = true;
          welSt.admin = true;
          welSt.taskmgr = true;
          welSt.paste = false;
          welSt.del = false;
          welSt.hide = true;
          welSt.delModal = false;
        },
      },
      {
        id: 'step1-portable-lock',
        label: 'Passo 1 · Portátil (travado + Já feito)',
        apply: () => {
          welSt.mode = 'step1';
          welSt.lang = 0;
          welSt.alreadyInstalled = false;
          welSt.alreadyAdmin = true;
          welSt.alreadyTm = false;
          welSt.alreadyPaste = false;
          welSt.alreadyDel = false;
          welSt.install = false;
          welSt.admin = true;
          welSt.taskmgr = false;
          welSt.paste = true;
          welSt.del = false;
          welSt.hide = true;
          welSt.delModal = false;
        },
      },
      {
        id: 'step2-funcs',
        label: 'Boas-vindas · Passo 2 (Funções)',
        apply: () => {
          welSt.mode = 'step2';
          welSt.funcsOff = new Set(['share']);
          welSt.funcsQuery = '';
          welSt.delModal = false;
        },
      },
      {
        id: 'picker-ready',
        label: 'Seletor de programa (picker.rs)',
        apply: () => {
          welSt.mode = 'picker';
          welSt.pickerTarget = 'ShaderGame';
          welSt.pickerQuery = '';
          welSt.pickerFilter = 'all';
          welSt.pickerLoading = false;
          welSt.pickerMenuOpen = false;
          welSt.pickerSelId = 'p1';
        },
      },
      {
        id: 'picker-loading',
        label: 'Seletor · Menu + Carregando',
        apply: () => {
          welSt.mode = 'picker';
          welSt.pickerTarget = 'MeterGame';
          welSt.pickerQuery = '';
          welSt.pickerFilter = 'all';
          welSt.pickerLoading = true;
          welSt.pickerMenuOpen = true;
          welSt.pickerSelId = null;
        },
      },
    ],
    audit: [
      '<strong>Boas-vindas · Passo 1 (<code>welcome.rs:81-147</code>):</strong> emblema, seletor de idioma (5 idiomas), 5 escolhas com padrões reais (<code>Instalar no PC</code>, <code>Dar permissão de administrador</code>, <code>Substituir o Gerenciador de Tarefas</code> ligadas; <code>Substituir a cópia do Windows</code> e <code>Shift+Del do Prisma</code> desligadas)',
      '<strong>Regras reais de dependência e proteção (<code>welcome.rs:31-56</code>, <code>105-133</code>):</strong> nota dinâmica do Admin (instalado vs portátil), travamento de <code>Substituir o Gerenciador de Tarefas</code> com badge <code>Precisa instalar</code> quando portátil, badge <code>Já feito</code> para escolhas já aplicadas, confirmação obrigatória antes de ligar <code>Shift+Del do Prisma</code>, switch <code>Não mostrar novamente</code> e botões <code>Abrir o guia</code> / <code>Continuar</code>',
      '<strong>Boas-vindas · Passo 2 (<code>welcome.rs:149-167</code>):</strong> tela <code>Funções do Prisma</code> com switches pílula imediatos por grupo (<code>funcs_list</code>), busca rápida, <code>Voltar</code> e <code>Continuar</code> (executa <code>Plan { install, admin, taskmgr, restart }</code>)',
      '<strong>Seletor de programa (<code>picker.rs:8-110</code> + <code>catalog.rs</code>):</strong> botão <code>Adicionar</code> com menu real (<code>Da lista de programas</code> / <code>Escolher arquivo .exe</code>), suporte aos 10 destinos (<code>Target</code>), busca instantânea (<code>pick-q</code>), filtros pelas 4 fontes reais do catálogo (Abertos agora, Steam/Epic, Menu Iniciar/Store, Instalados), estado <code>Procurando programas…</code>, estado vazio, prévia do executável e confirmação',
    ],
    render() {
      const topSwitch = `
        <div class="tabs">
          <button class="tab-btn ${welSt.mode === 'step1' ? 'active' : ''}" data-wel-mode="step1">Boas-vindas · Passo 1</button>
          <button class="tab-btn ${welSt.mode === 'step2' ? 'active' : ''}" data-wel-mode="step2">Boas-vindas · Passo 2</button>
          <button class="tab-btn ${welSt.mode === 'picker' ? 'active' : ''}" data-wel-mode="picker">Seletor de programa</button>
        </div>`;

      if (welSt.mode === 'step1') {
        const willInstall = welSt.install && !welSt.alreadyInstalled;
        const adminNote =
          willInstall || welSt.alreadyInstalled
            ? 'Libera o Medidor, a rede por programa, a saúde dos discos e a leitura rápida do NTFS. Abre sem perguntar.'
            : 'Libera o Medidor, a rede por programa, a saúde dos discos e a leitura rápida do NTFS. Sem instalar, o Windows pede permissão a cada abertura.';
        const tmLocked = !willInstall && !welSt.alreadyInstalled;
        const tmNote = tmLocked
          ? 'Só na versão instalada. Em outra pasta, qualquer programa pode trocar o arquivo que o atalho abre.'
          : 'Ctrl+Shift+Esc passa a abrir o Prisma. O Gerenciador do Windows volta quando você quiser.';

        const delModalHtml = welSt.delModal
          ? `
            <div class="modal-backdrop" id="wel-m-bd" style="inset:0;">
              <div class="palette-modal" style="width:500px;padding:18px 20px;">
                <h3 class="card-title" style="margin-bottom:8px;color:var(--warn);">Apagar para sempre com o Shift+Del?</h3>
                <p style="margin:0 0 16px;font-size:13.5px;color:var(--text2);line-height:1.5;">Não passa pela Lixeira e não tem como recuperar. Como administrador, passa por cima das permissões. O Del comum continua mandando para a Lixeira.</p>
                <div style="display:flex;justify-content:flex-end;gap:8px;">
                  <button class="btn sm" id="wel-m-no">Cancelar</button>
                  <button class="btn sm warn" id="wel-m-yes">Ativar Shift+Del</button>
                </div>
              </div>
            </div>`
          : '';

        return `
          <div class="page-head">
            <div style="display:flex;align-items:center;gap:12px;">
              ${logoSvg(30)}
              <div>
                <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
                  <h1 class="page-title">Boas-vindas ao Prisma</h1>
                  <span class="badge cyan">Passo 1 de 2</span>
                </div>
                <p class="page-sub">Escolha como ele vai ficar neste PC. Tudo isso muda depois em Configurações.</p>
              </div>
            </div>
            <div class="head-actions">
              <div style="width:178px;">
                <select class="select" id="wel-lang" style="height:34px;">
                  ${LANG_NAMES.map((n, i) => `<option value="${i}" ${welSt.lang === i ? 'selected' : ''}>${esc(n)}</option>`).join('')}
                </select>
              </div>
              ${topSwitch}
            </div>
          </div>

          <div style="display:flex;flex-direction:column;gap:9px;max-width:860px;width:100%;margin:0 auto;">
            ${welcomeChoiceCard({
              key: 'install',
              title: 'Instalar no PC',
              body: 'Vai para Arquivos de Programas, ganha atalho no menu Iniciar e abre com o Windows. Sem isso, roda daqui mesmo, como portátil.',
              checked: welSt.install,
              done: welSt.alreadyInstalled,
              locked: false,
            })}
            ${welcomeChoiceCard({
              key: 'admin',
              title: 'Dar permissão de administrador',
              body: adminNote,
              checked: welSt.admin,
              done: welSt.alreadyAdmin,
              locked: false,
            })}
            ${welcomeChoiceCard({
              key: 'taskmgr',
              title: 'Substituir o Gerenciador de Tarefas',
              body: tmNote,
              checked: welSt.taskmgr && !tmLocked,
              done: welSt.alreadyTm,
              locked: tmLocked,
            })}
            ${welcomeChoiceCard({
              key: 'paste',
              title: 'Substituir a cópia do Windows',
              body: 'Com o Prisma aberto, o Ctrl+V nas pastas do Explorer cola pela janela de cópia do Prisma. Arrastar com o mouse continua com o Windows.',
              checked: welSt.paste,
              done: welSt.alreadyPaste,
              locked: false,
            })}
            ${welcomeChoiceCard({
              key: 'del',
              title: 'Shift+Del do Prisma',
              body: 'Com o Prisma aberto, o Shift+Del nas pastas do Explorer apaga para sempre, mais rápido que o Windows e sem a Lixeira. Cada vez pede confirmação.',
              checked: welSt.del,
              done: welSt.alreadyDel,
              locked: false,
            })}

            <div style="display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap;margin-top:6px;">
              ${switchHtml('wel-hide', welSt.hide, 'Não mostrar novamente')}
              <div style="display:flex;gap:8px;align-items:center;">
                <button class="btn" id="wel-guide">Abrir o guia</button>
                <button class="btn ${welSt.delModal ? '' : 'primary'}" id="wel-next">Continuar</button>
              </div>
            </div>
          </div>
          ${delModalHtml}
        `;
      }

      if (welSt.mode === 'step2') {
        const fg = renderFuncsGrid('wel', welSt.funcsQuery, welSt.funcsOff);
        return `
          <div class="page-head">
            <div>
              <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
                <h1 class="page-title">Funções do Prisma</h1>
                <span class="badge cyan">Passo 2 de 2</span>
              </div>
              <p class="page-sub">Desmarque o que você não vai usar: some da barra lateral e para de rodar. Isso muda depois em Configurações.</p>
            </div>
            <div class="head-actions">${topSwitch}</div>
          </div>

          <div class="card" style="padding:11px 15px;flex:none;">
            <div style="display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap;">
              <div class="search-box" style="flex:1;min-width:220px;max-width:360px;height:34px;">
                <span style="color:var(--muted);">⌕</span>
                <input id="wel-func-q" type="text" value="${esc(welSt.funcsQuery)}" placeholder="Filtrar funções…">
                ${welSt.funcsQuery ? '<button class="btn sm" id="wel-func-clear" style="height:22px;padding:0 6px;border:0;background:transparent;color:var(--muted);">✕</button>' : ''}
              </div>
              <span class="badge ok">${fg.activeOptional} de ${fg.totalOptional} opcionais ligadas</span>
            </div>
          </div>

          <div class="pane-body" style="padding-right:2px;">
            ${fg.html}
          </div>

          <div style="border-top:1px solid var(--line);padding-top:10px;display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;flex:none;">
            <span style="font-size:12.5px;color:var(--muted);">Cada switch vale na hora; Continuar aplica o primeiro passo (instalação/admin).</span>
            <div style="display:flex;gap:8px;">
              <button class="btn" id="wel-back">Voltar</button>
              <button class="btn primary" id="wel-finish">Continuar</button>
            </div>
          </div>
        `;
      }

      // Modo 3: Janela auxiliar "Seletor de programa" (src/pages/picker.rs + catalog.rs)
      const q = fold(welSt.pickerQuery).trim();
      const filteredProgs = CATALOG_PROGRAMS.filter((p) => {
        if (welSt.pickerFilter === 'open' && !p.open) return false;
        if (welSt.pickerFilter === 'store' && p.src !== 'store') return false;
        if (welSt.pickerFilter === 'start' && p.src !== 'start') return false;
        if (welSt.pickerFilter === 'installed' && p.src !== 'installed') return false;
        if (!q) return true;
        return fold(`${p.name} ${p.exe} ${p.path} ${p.srcLabel}`).includes(q);
      });
      const selProg = filteredProgs.find((p) => p.id === welSt.pickerSelId) || filteredProgs[0] || null;
      const curTarget = PICKER_TARGETS.find((t) => t.id === welSt.pickerTarget) || PICKER_TARGETS[0];

      return `
        <div class="page-head">
          <div>
            <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
              <h1 class="page-title">Seletor de programa</h1>
              <span class="badge cyan">Janela auxiliar · picker.rs</span>
            </div>
            <p class="page-sub">Usada em Som, Fullscreenizer, HDR, Medidor, NVIDIA, Controles, Atalhos e Shaders.</p>
          </div>
          <div class="head-actions">${topSwitch}</div>
        </div>

        <!-- Barra de contexto do Target e botão Adicionar real (com menu de 2 opções) -->
        <div class="card" style="padding:11px 15px;flex:none;">
          <div style="display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap;">
            <div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap;">
              <span style="font-size:12.5px;color:var(--muted);">Destino (Target):</span>
              <div style="width:270px;">
                <select class="select" id="pick-target" style="height:32px;">
                  ${PICKER_TARGETS.map((t) => `<option value="${t.id}" ${welSt.pickerTarget === t.id ? 'selected' : ''}>${esc(t.label)}</option>`).join('')}
                </select>
              </div>
            </div>
            <div style="display:flex;align-items:center;gap:8px;position:relative;flex-wrap:wrap;">
              <button class="btn sm" id="pick-toggle-load">${welSt.pickerLoading ? 'Concluir busca' : 'Simular carregando'}</button>
              <button class="btn sm" id="pick-add-menu-btn">Adicionar ▾</button>
              ${
                welSt.pickerMenuOpen
                  ? `
                    <div class="card" style="position:absolute;top:36px;right:0;width:220px;padding:6px;z-index:20;box-shadow:0 14px 36px rgba(0,0,0,0.6);">
                      <div class="list-item active" id="pick-menu-list" style="padding:7px 10px;margin-bottom:2px;font-size:13px;">Da lista de programas</div>
                      <div class="list-item" id="pick-menu-exe" style="padding:7px 10px;margin-bottom:0;font-size:13px;">Escolher arquivo .exe</div>
                    </div>`
                  : ''
              }
            </div>
          </div>
        </div>

        <!-- Janela própria do Seletor de Programa (reproduzindo picker.rs + catalog.rs) -->
        <div class="card active-cyan pane-scroll" style="flex:1;max-width:780px;width:100%;margin:0 auto;padding:16px 18px;gap:12px;">
          <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;flex:none;">
            <div>
              <div style="font-size:15px;font-weight:600;color:var(--text);">Escolher programa · ${esc(curTarget.label)}</div>
              <div style="font-size:12px;color:var(--muted);">Menu Iniciar, Microsoft Store, programas instalados, jogos Steam/Epic e abertos agora.</div>
            </div>
            <button class="btn sm" id="pick-browse-exe">Escolher arquivo .exe…</button>
          </div>

          <div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap;flex:none;">
            <div class="search-box" style="flex:1;min-width:200px;height:36px;">
              <span style="color:var(--accent);">⌕</span>
              <input id="pick-q" type="text" value="${esc(welSt.pickerQuery)}" placeholder="Buscar programa ou jogo…">
              ${welSt.pickerQuery ? '<button class="btn sm" id="pick-q-clear" style="height:22px;padding:0 6px;border:0;background:transparent;color:var(--muted);">✕</button>' : ''}
            </div>
            <div class="tabs">
              <button class="tab-btn ${welSt.pickerFilter === 'all' ? 'active' : ''}" data-pick-f="all">Todos</button>
              <button class="tab-btn ${welSt.pickerFilter === 'open' ? 'active' : ''}" data-pick-f="open">Abertos</button>
              <button class="tab-btn ${welSt.pickerFilter === 'store' ? 'active' : ''}" data-pick-f="store">Steam / Epic</button>
              <button class="tab-btn ${welSt.pickerFilter === 'start' ? 'active' : ''}" data-pick-f="start">Menu Iniciar</button>
              <button class="tab-btn ${welSt.pickerFilter === 'installed' ? 'active' : ''}" data-pick-f="installed">Instalados</button>
            </div>
          </div>

          <div class="pane-body" style="border:1px solid var(--line);border-radius:10px;background:var(--bg);padding:8px;">
            ${
              welSt.pickerLoading
                ? `
                  <div style="padding:36px 16px;text-align:center;">
                    <div style="font-size:14px;font-weight:500;color:var(--text2);margin-bottom:10px;">Procurando programas…</div>
                    <div class="bar-track" style="max-width:260px;margin:0 auto;"><div class="bar-fill" style="width:52%;"></div></div>
                    <div style="font-size:12px;color:var(--muted);margin-top:8px;">Lendo Menu Iniciar, aplicativos da Loja, Registro e bibliotecas Steam/Epic.</div>
                  </div>`
                : filteredProgs.length === 0
                ? '<div style="padding:28px 14px;color:var(--muted);font-size:13.5px;">Nenhum programa encontrado.</div>'
                : filteredProgs
                    .map((p) => {
                      const on = selProg && selProg.id === p.id;
                      return `
                        <div class="list-item ${on ? 'active' : ''}" data-pick-id="${p.id}" style="padding:8px 10px;">
                          <span class="app-ico sm">${esc(p.ico)}</span>
                          <div style="flex:1;min-width:0;">
                            <div style="font-size:13.5px;font-weight:${on ? '600' : '500'};color:var(--text);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(p.name)}</div>
                            <div style="font-size:11.5px;color:var(--muted);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(p.path)}</div>
                          </div>
                          <div style="display:flex;gap:6px;align-items:center;flex:none;">
                            ${p.open ? '<span class="badge ok">Aberto</span>' : ''}
                            <span class="badge">${esc(p.srcLabel)}</span>
                          </div>
                        </div>`;
                    })
                    .join('')
            }
          </div>

          <div style="display:flex;flex-direction:column;gap:8px;flex:none;">
            <div class="code-line" style="font-size:11.5px;">
              ${selProg && !welSt.pickerLoading ? `Selecionado: ${esc(selProg.path)}` : 'Nenhum executável selecionado.'}
            </div>
            <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;">
              <span style="font-size:12px;color:var(--muted);">${welSt.pickerLoading ? 'Montando lista…' : `${filteredProgs.length} programas listados`}</span>
              <div style="display:flex;gap:8px;">
                <button class="btn" id="pick-cancel">Cancelar</button>
                <button class="btn primary" id="pick-confirm" ${selProg && !welSt.pickerLoading ? '' : 'disabled'}>Selecionar programa</button>
              </div>
            </div>
          </div>
        </div>
      `;
    },
    bind(root, ctx) {
      root.querySelectorAll('[data-wel-mode]').forEach((b) =>
        b.addEventListener('click', () => {
          welSt.mode = b.dataset.welMode;
          ctx.rerender();
        })
      );
      root.querySelector('#wel-lang')?.addEventListener('change', (e) => {
        welSt.lang = +e.target.value;
        ctx.toast(`Idioma: ${LANG_NAMES[welSt.lang]}`);
        ctx.rerender();
      });
      root.querySelectorAll('[data-wel-row]').forEach((card) =>
        card.addEventListener('click', () => {
          const k = card.dataset.welRow;
          const willInstall = welSt.install && !welSt.alreadyInstalled;
          const tmLocked = !willInstall && !welSt.alreadyInstalled;
          if (k === 'install' && !welSt.alreadyInstalled) {
            welSt.install = !welSt.install;
            if (!welSt.install) welSt.taskmgr = false;
          } else if (k === 'admin' && !welSt.alreadyAdmin) {
            welSt.admin = !welSt.admin;
          } else if (k === 'taskmgr' && !welSt.alreadyTm && !tmLocked) {
            welSt.taskmgr = !welSt.taskmgr;
          } else if (k === 'paste' && !welSt.alreadyPaste) {
            welSt.paste = !welSt.paste;
          } else if (k === 'del' && !welSt.alreadyDel) {
            if (!welSt.del) welSt.delModal = true;
            else welSt.del = false;
          } else {
            return;
          }
          ctx.rerender();
        })
      );
      root.querySelector('#wel-hide')?.addEventListener('click', () => {
        welSt.hide = !welSt.hide;
        ctx.rerender();
      });
      root.querySelector('#wel-guide')?.addEventListener('click', () => {
        guideSt.fromWelcome = true;
        ctx.go('guide');
      });
      root.querySelector('#wel-next')?.addEventListener('click', () => {
        welSt.mode = 'step2';
        ctx.rerender();
      });
      root.querySelector('#wel-m-no')?.addEventListener('click', () => {
        welSt.delModal = false;
        ctx.rerender();
      });
      root.querySelector('#wel-m-bd')?.addEventListener('click', (e) => {
        if (e.target.id === 'wel-m-bd') {
          welSt.delModal = false;
          ctx.rerender();
        }
      });
      root.querySelector('#wel-m-yes')?.addEventListener('click', () => {
        welSt.del = true;
        welSt.delModal = false;
        ctx.toast('Shift+Del do Prisma marcado');
        ctx.rerender();
      });

      // Passo 2
      root.querySelector('#wel-func-q')?.addEventListener('input', (e) => {
        welSt.funcsQuery = e.target.value;
        ctx.rerenderKeepFocus('#wel-func-q');
      });
      root.querySelector('#wel-func-clear')?.addEventListener('click', () => {
        welSt.funcsQuery = '';
        ctx.rerender();
      });
      root.querySelectorAll('[data-wel-func]').forEach((tile) =>
        tile.addEventListener('click', () => {
          const k = tile.dataset.welFunc;
          if (welSt.funcsOff.has(k)) welSt.funcsOff.delete(k);
          else welSt.funcsOff.add(k);
          ctx.rerender();
        })
      );
      root.querySelector('#wel-back')?.addEventListener('click', () => {
        welSt.mode = 'step1';
        ctx.rerender();
      });
      root.querySelector('#wel-finish')?.addEventListener('click', () => {
        ctx.toast('Escolhas aplicadas! Abrindo o Prisma.');
      });

      // Seletor de programa
      root.querySelector('#pick-target')?.addEventListener('change', (e) => {
        welSt.pickerTarget = e.target.value;
        ctx.rerender();
      });
      root.querySelector('#pick-toggle-load')?.addEventListener('click', () => {
        welSt.pickerLoading = !welSt.pickerLoading;
        if (!welSt.pickerLoading && !welSt.pickerSelId) welSt.pickerSelId = 'p1';
        ctx.rerender();
      });
      root.querySelector('#pick-add-menu-btn')?.addEventListener('click', () => {
        welSt.pickerMenuOpen = !welSt.pickerMenuOpen;
        ctx.rerender();
      });
      root.querySelector('#pick-menu-list')?.addEventListener('click', () => {
        welSt.pickerMenuOpen = false;
        welSt.pickerLoading = false;
        ctx.toast('Lista de programas aberta');
        ctx.rerender();
      });
      root.querySelector('#pick-menu-exe')?.addEventListener('click', () => {
        welSt.pickerMenuOpen = false;
        ctx.toast('Abrindo seletor de arquivo .exe do Windows');
        ctx.rerender();
      });
      root.querySelector('#pick-browse-exe')?.addEventListener('click', () => {
        ctx.toast('Abrindo seletor de arquivo .exe do Windows');
      });
      root.querySelector('#pick-q')?.addEventListener('input', (e) => {
        welSt.pickerQuery = e.target.value;
        ctx.rerenderKeepFocus('#pick-q');
      });
      root.querySelector('#pick-q-clear')?.addEventListener('click', () => {
        welSt.pickerQuery = '';
        ctx.rerender();
      });
      root.querySelectorAll('[data-pick-f]').forEach((b) =>
        b.addEventListener('click', () => {
          welSt.pickerFilter = b.dataset.pickF;
          ctx.rerender();
        })
      );
      root.querySelectorAll('[data-pick-id]').forEach((row) =>
        row.addEventListener('click', () => {
          welSt.pickerSelId = row.dataset.pickId;
          ctx.rerender();
        })
      );
      root.querySelector('#pick-cancel')?.addEventListener('click', () => {
        welSt.mode = 'step1';
        ctx.toast('Seletor fechado');
        ctx.rerender();
      });
      root.querySelector('#pick-confirm')?.addEventListener('click', () => {
        const p = CATALOG_PROGRAMS.find((x) => x.id === welSt.pickerSelId);
        const t = PICKER_TARGETS.find((x) => x.id === welSt.pickerTarget);
        if (p && t) ctx.toast(`${p.name} adicionado em ${t.label}`);
      });
    },
  };

  return {
    screens: [screenAdjust, screenGuide, screenReport, screenNews, screenWelcome],
  };
})();

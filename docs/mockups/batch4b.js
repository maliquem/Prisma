// Lote 4B — Mockups 100% fiéis às funções reais de:
// 5) Cópias (src/pages/copies.rs + src/paste.rs)
// 6) Backup (src/pages/backup.rs + backup_drivefs.rs + backup_saves.rs + backup_torrent.rs + backup_tree.rs)
// 7) Atualizações (src/pages/updates.rs)

window.PRISMA_BATCH4B = (() => {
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

  function fmtBytes(b) {
    const n = Number(b) || 0;
    if (n >= 1024 ** 4) return `${(n / 1024 ** 4).toFixed(2).replace('.', ',')} TB`;
    if (n >= 1024 ** 3) return `${(n / 1024 ** 3).toFixed(1).replace('.', ',')} GB`;
    if (n >= 1024 ** 2) return `${Math.round(n / 1024 ** 2)} MB`;
    return `${Math.max(1, Math.ceil(n / 1024))} KB`;
  }

  function fmtRate(bps) {
    const n = Number(bps) || 0;
    if (n >= 1024 ** 2) return `${(n / 1024 ** 2).toFixed(1).replace('.', ',')} MB/s`;
    if (n >= 1024) return `${Math.round(n / 1024)} KB/s`;
    return `${Math.round(n)} B/s`;
  }

  function fmtClock(sec) {
    const s = Math.max(0, Math.floor(Number(sec) || 0));
    const h = Math.floor(s / 3600);
    const m = Math.floor((s % 3600) / 60);
    const r = s % 60;
    const pad = (v) => String(v).padStart(2, '0');
    return h > 0 ? `${h}:${pad(m)}:${pad(r)}` : `${m}:${pad(r)}`;
  }

  function fmtPct(v) {
    const n = Math.max(0, Math.min(100, Number(v) || 0));
    return `${n.toFixed(1).replace('.', ',')}%`;
  }

  function speedSparkSvg(samples, stroke = '#72c6ff', fillId = 'cp-spd-fill') {
    const arr = samples && samples.length >= 2 ? samples : [0, 0];
    const w = 440;
    const h = 54;
    const peak = Math.max(1, ...arr) * 1.15;
    const dx = w / (arr.length - 1);
    const pts = arr.map((v, i) => [+(i * dx).toFixed(1), +(h - (v / peak) * (h - 8) - 4).toFixed(1)]);
    const line = pts.map((p, i) => (i === 0 ? 'M' : 'L') + p[0] + ',' + p[1]).join(' ');
    const area = `${line} L${w},${h} L0,${h} Z`;
    const last = pts[pts.length - 1];
    return `<svg viewBox="0 0 ${w} ${h}" preserveAspectRatio="none" style="width:100%;height:54px;display:block;">
      <defs>
        <linearGradient id="${fillId}" x1="0" y1="0" x2="0" y2="1">
          <stop offset="0%" stop-color="${stroke}" stop-opacity="0.26"/>
          <stop offset="100%" stop-color="${stroke}" stop-opacity="0.0"/>
        </linearGradient>
      </defs>
      <path d="${area}" fill="url(#${fillId})"/>
      <path d="${line}" fill="none" stroke="${stroke}" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>
      <circle cx="${last[0]}" cy="${last[1]}" r="2.8" fill="${stroke}"/>
    </svg>`;
  }

  const DAYS = ['Dom', 'Seg', 'Ter', 'Qua', 'Qui', 'Sex', 'Sáb'];

  // ============================================================================
  // DADOS REAIS SIMULADOS — 5. CÓPIAS (copies.rs + paste.rs)
  // ============================================================================
  const COPY_WHEN = ['Só quando eu mandar', 'Uma vez', 'Todo dia', 'Dias da semana'];
  const COPY_POLICIES = ['Pular', 'Substituir', 'Manter os dois'];

  const cpHistorySeed = () => [
    {
      id: 'h1',
      at: '12/12/2026 06:42',
      mv: false,
      name: 'Backup das fotos RAW',
      items: ['D:\\Fotos\\2026\\Viagem_Sul', 'D:\\Fotos\\2026\\Retratos'],
      dest: 'E:\\Arquivo_Externo\\Fotos_2026',
      bytes: 18_420_000_000,
      files: 1_482,
      result: 'verified', // verified | done | errors | canceled | no_space
      errors: [],
    },
    {
      id: 'h2',
      at: '11/12/2026 22:15',
      mv: true,
      name: '',
      items: ['C:\\Users\\jael1\\Downloads\\ShadowHearts_HD_Pack.zip', 'C:\\Users\\jael1\\Downloads\\readme.txt', 'C:\\Users\\jael1\\Downloads\\hashes.sha256'],
      dest: 'D:\\Jogos\\Mods\\Shadow Hearts',
      bytes: 6_840_000_000,
      files: 3,
      result: 'done',
      errors: [],
    },
    {
      id: 'h3',
      at: '11/12/2026 19:03',
      mv: false,
      name: 'Projetos Rust (sem target)',
      items: ['C:\\Dev\\Prisma\\src', 'C:\\Dev\\psxrecomp\\crates'],
      dest: 'E:\\Backup_Dev\\Dezembro',
      bytes: 942_000_000,
      files: 3_110,
      result: 'errors',
      errors: [
        ['C:\\Dev\\Prisma\\target\\debug.lock', 'arquivo em uso por outro programa'],
        ['C:\\Dev\\psxrecomp\\tmp\\cache.bin', 'acesso negado'],
      ],
    },
    {
      id: 'h4',
      at: '10/12/2026 23:40',
      mv: false,
      name: '',
      items: ['D:\\Capturas\\Cyberpunk_4K_HDR.mkv'],
      dest: 'F:\\Pendrive_64GB',
      bytes: 42_100_000_000,
      files: 1,
      result: 'no_space',
      errors: [],
    },
    {
      id: 'h5',
      at: '09/12/2026 15:18',
      mv: false,
      name: 'ISOs PS2 traduzidas',
      items: ['D:\\ISOs\\PS2\\BoF4_PTBR.bin', 'D:\\ISOs\\PS2\\WA2_PTBR.bin'],
      dest: 'E:\\Console_Archive\\PS2',
      bytes: 4_920_000_000,
      files: 4,
      result: 'canceled',
      errors: [],
    },
  ];

  const cpErasedSeed = () => [
    {
      id: 'e1',
      at: '12/12/2026 06:58',
      name: 'WindowsApps antigo',
      parent: 'D:\\Programas',
      items: ['D:\\Programas\\WindowsApps antigo'],
      files: 12_344,
      bytes: 3_650_000_000,
      pending: 1,
      errors: 0,
      planB: true,
    },
    {
      id: 'e2',
      at: '12/12/2026 05:10',
      name: 'video.mkv e mais 2',
      parent: 'C:\\Users\\jael1\\Downloads',
      items: ['C:\\Users\\jael1\\Downloads\\video.mkv', 'C:\\Users\\jael1\\Downloads\\b.zip', 'C:\\Users\\jael1\\Downloads\\c.iso'],
      files: 3,
      bytes: 52_000_000,
      pending: 0,
      errors: 2,
      planB: false,
    },
    {
      id: 'e3',
      at: '10/12/2026 21:05',
      name: 'Jogo velho com nome bem comprido para conferir o corte na linha',
      parent: 'E:\\Jogos',
      items: ['E:\\Jogos\\Jogo velho com nome bem comprido para conferir o corte na linha'],
      files: 45_210,
      bytes: 18_400_000_000,
      pending: 0,
      errors: 0,
      planB: false,
    },
  ];

  const cpJobsSeed = () => [
    {
      id: 1,
      name: 'Backup das fotos RAW',
      items: ['D:\\Fotos\\2026\\Viagem_Sul', 'D:\\Fotos\\2026\\Retratos'],
      dest: 'E:\\Arquivo_Externo\\Fotos_2026',
      kind: 3, // Dias da semana
      days: 0b0111110, // Seg..Sex
      day: 12,
      month: 12,
      hour: 22,
      minute: 30,
      policy: 0, // Pular
      verify: true,
      mv: false,
      status: 'scheduled',
      nextText: 'Próxima: 14/12/2026 22:30',
    },
    {
      id: 2,
      name: 'Saves de emuladores → HD Externo',
      items: ['D:\\Emuladores\\DuckStation\\memcards', 'D:\\Emuladores\\PCSX2\\memcards'],
      dest: 'E:\\Backups\\Memcards',
      kind: 2, // Todo dia
      days: 0b1111111,
      day: 12,
      month: 12,
      hour: 23,
      minute: 0,
      policy: 1, // Substituir
      verify: true,
      mv: false,
      status: 'scheduled',
      nextText: 'Próxima: 12/12/2026 23:00',
    },
    {
      id: 3,
      name: 'Capturas 4K para edição',
      items: ['C:\\Users\\jael1\\Videos\\Prisma Capturas'],
      dest: 'D:\\Edicao\\Brutos',
      kind: 0, // Manual
      days: 0b0111110,
      day: 12,
      month: 12,
      hour: 20,
      minute: 0,
      policy: 2, // Manter os dois
      verify: false,
      mv: true,
      status: 'manual',
      nextText: 'Só quando eu mandar',
    },
  ];

  const cpActiveSeed = () => ({
    phase: 'copying', // copying | paused | verifying | done | no_space | canceled
    mv: false,
    from: 'D:\\Fotos\\2026\\Viagem_Sul, Retratos',
    destName: 'Fotos_2026',
    destPath: 'E:\\Arquivo_Externo\\Fotos_2026',
    current: 'D:\\Fotos\\2026\\Viagem_Sul\\DSC08412_HDR.ARW',
    done: 11_940_000_000,
    total: 18_420_000_000,
    filesDone: 964,
    filesTotal: 1_482,
    speed: 386_000_000,
    peak: 482_000_000,
    etaSec: 17,
    elapsedSec: 34,
    cpuPct: 14,
    disks: [
      { label: 'Origem', letter: 'D:', pct: 78 },
      { label: 'Destino', letter: 'E:', pct: 92 },
    ],
    samples: [210, 290, 340, 410, 465, 482, 450, 420, 395, 412, 438, 405, 380, 392, 386],
    asking: false,
    policy: 0, // 0 Pular, 1 Substituir, 2 Manter os dois
    verify: true,
    closeDone: false,
    need: 42_100_000_000,
    free: 14_300_000_000,
    errors: [],
    queue: [
      { name: 'Saves de emuladores → HD Externo', dest: 'E:\\Backups\\Memcards', size: 284_000_000, files: 46, verify: true },
    ],
  });

  const cp = {
    tab: 0, // 0 Histórico, 1 Listas de cópia, 2 Excluídos, 3 Fila ativa
    search: '',
    history: cpHistorySeed(),
    erased: cpErasedSeed(),
    jobs: cpJobsSeed(),
    selJobId: 1,
    edit: null,
    active: cpActiveSeed(),
    pasteKey: true,
    delKey: false,
    modal: null, // null | 'paste-key-on' | 'del-key-on' | 'clear-history' | 'del-job'
  };

  function loadCopyEditor(job) {
    cp.edit = {
      ...job,
      items: [...job.items],
    };
  }
  loadCopyEditor(cp.jobs[0]);

  function cpStatusChip(res, errCount) {
    if (res === 'verified') return ['Conferido', 'ok'];
    if (res === 'errors') return [errCount === 1 ? '1 erro' : `${errCount} erros`, 'warn'];
    if (res === 'canceled') return ['Cancelado', ''];
    if (res === 'no_space') return ['Sem espaço', 'rec'];
    return ['Pronto', 'ok'];
  }

  // ==================== TELA 5: CÓPIAS ====================
  const screenCopies = {
    id: 'copies',
    navPage: 'Copies',
    label: '5. Cópias',
    rustFile: 'src/pages/copies.rs + src/paste.rs',
    states: [
      {
        id: 'history',
        label: 'Histórico de cópias',
        apply: () => {
          cp.tab = 0;
          cp.search = '';
          cp.history = cpHistorySeed();
          cp.modal = null;
          cp.pasteKey = true;
          cp.delKey = true;
          cp.active = cpActiveSeed();
        },
      },
      {
        id: 'active',
        label: 'Fila ativa (copiando + hash)',
        apply: () => {
          cp.tab = 3;
          cp.modal = null;
          cp.active = cpActiveSeed();
          cp.pasteKey = true;
          cp.delKey = true;
        },
      },
      {
        id: 'lists',
        label: 'Listas agendadas (editor)',
        apply: () => {
          cp.tab = 1;
          cp.modal = null;
          cp.jobs = cpJobsSeed();
          cp.selJobId = 1;
          loadCopyEditor(cp.jobs[0]);
        },
      },
      {
        id: 'newcopy',
        label: 'Nova cópia (área de transf.)',
        apply: () => {
          cp.tab = 1;
          cp.modal = null;
          cp.selJobId = null;
          cp.edit = {
            id: 0,
            name: '',
            items: ['C:\\Users\\jael1\\Downloads\\BoF4_Traducao_v1.4.zip', 'C:\\Users\\jael1\\Downloads\\Manual_PTBR.pdf'],
            dest: '',
            kind: 0,
            days: 0b0111110,
            day: 12,
            month: 12,
            hour: 8,
            minute: 15,
            policy: 0,
            verify: true,
            mv: false,
          };
        },
      },
      {
        id: 'erased',
        label: 'Excluídos (Shift+Del + reinício)',
        apply: () => {
          cp.tab = 2;
          cp.modal = null;
          cp.erased = cpErasedSeed();
          cp.delKey = true;
        },
      },
      {
        id: 'confirm-del',
        label: 'Confirmação Shift+Del',
        apply: () => {
          cp.tab = 0;
          cp.delKey = false;
          cp.modal = 'del-key-on';
        },
      },
    ],
    audit: [
      'Cabeçalho com botão <code>Nova cópia</code> (puxa arquivos/recorte da área de transferência do Explorer em <code>new_list</code>)',
      'Aba <code>Histórico</code>: busca instantânea, chips <code>Conferido</code> / <code>Pronto</code> / <code>N erros</code> / <code>Cancelado</code> / <code>Sem espaço</code>, tooltip dos erros, ações <code>Abrir o destino</code> e <code>Copiar de novo</code>, limite de 500 registros e <code>Limpar histórico</code> com confirmação',
      'Aba <code>Listas de cópia</code>: mestre-detalhe com badges <code>Agendado</code> / <code>Manual</code> / <code>Já rodou</code>, editor completo com nome, arquivos/pastas, destino, agenda (<code>Só quando eu mandar</code>, <code>Uma vez</code>, <code>Todo dia</code>, <code>Dias da semana</code> com Dom–Sáb e steppers Dia/Mês/Hora/Minuto), política de conflito (<code>Pular</code>/<code>Substituir</code>/<code>Manter os dois</code>), switches <code>Conferir com hash (SHA-256)</code> e <code>Mover em vez de copiar</code>, botões <code>Apagar lista</code>, <code>Copiar agora</code> e <code>Salvar</code>',
      'Aba <code>Excluídos</code> (<code>Shift+Del do Prisma</code>): registro imutável das últimas 500 exclusões, badges <code>N no reinício</code>, <code>N erros</code>, <code>Apagado</code> e indicador <code>Plano B (takeown e icacls)</code>',
      'Aba <code>Fila ativa</code> (<code>paste.rs</code>): barra tonal azul única, % e fase (<code>Copiando</code>/<code>Pausado</code>/<code>Conferindo as cópias…</code>), telemetria (Copiado, Arquivos, Velocidade, Tempo restante, CPU, Origem, Destino, Tempo decorrido), gráfico de velocidade com pico, escolha de conflito, switches SHA-256 e Fechar ao terminar, botões <code>Pausar</code>/<code>Continuar</code>, <code>Conferir</code> e <code>Cancelar</code>',
      'Rodapé com os dois switches pílula do Explorer (<code>Ctrl+V cola pelo Prisma</code> e <code>Shift+Del apaga pelo Prisma</code>) com modais de confirmação reais antes de ativar',
    ],
    render() {
      const activeRunning = cp.active && !['done', 'canceled', 'no_space'].includes(cp.active.phase);
      const pendingReboot = cp.erased.reduce((a, r) => a + (r.pending || 0), 0);
      const headerPrimary = (cp.tab === 0 || cp.tab === 2) && !cp.modal;

      // Modal de confirmação (Ctrl+V, Shift+Del, Limpar histórico, Apagar lista)
      let modalHtml = '';
      if (cp.modal === 'paste-key-on') {
        modalHtml = `
          <div class="modal-backdrop" id="cp-modal-bd" style="inset:0;">
            <div class="palette-modal" style="width:520px;padding:18px 20px;">
              <div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:10px;">
                <h3 class="card-title">Substituir a cópia do Windows?</h3>
                <button class="btn sm" id="cp-m-cancel">✕</button>
              </div>
              <p style="margin:0 0 16px;font-size:13.5px;color:var(--text2);line-height:1.5;">
                Com o Prisma aberto, o <strong>Ctrl+V</strong> nas pastas do Explorer cola pela janela de cópia do Prisma (com pausa, gráfico de velocidade e conferência SHA-256). Arrastar com o mouse e o Colar do menu continuam com o Windows. Dá para desligar em Configurações ou em Cópias a qualquer hora.
              </p>
              <div style="display:flex;justify-content:flex-end;gap:8px;">
                <button class="btn sm" id="cp-m-no">Cancelar</button>
                <button class="btn sm primary" id="cp-m-yes">Ativar Ctrl+V do Prisma</button>
              </div>
            </div>
          </div>`;
      } else if (cp.modal === 'del-key-on') {
        modalHtml = `
          <div class="modal-backdrop" id="cp-modal-bd" style="inset:0;">
            <div class="palette-modal" style="width:540px;padding:18px 20px;">
              <div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:10px;">
                <div style="display:flex;align-items:center;gap:8px;">
                  <span class="badge warn">Atenção</span>
                  <h3 class="card-title">Apagar para sempre com o Shift+Del?</h3>
                </div>
                <button class="btn sm" id="cp-m-cancel">✕</button>
              </div>
              <p style="margin:0 0 12px;font-size:13.5px;color:var(--text2);line-height:1.5;">
                Com o Prisma aberto, o <strong>Shift+Del</strong> nas pastas do Explorer e na Área de Trabalho apaga pelo Prisma, mais rápido que o Windows. <strong>Não passa pela Lixeira e não tem como recuperar.</strong>
              </p>
              <div class="warn-banner" style="margin:0 0 16px;">
                Como administrador, passa por cima das permissões (Plano B: takeown e icacls), até em pastas como WindowsApps. Cada Shift+Del pede confirmação antes. O Del comum continua mandando para a Lixeira.
              </div>
              <div style="display:flex;justify-content:flex-end;gap:8px;">
                <button class="btn sm" id="cp-m-no">Cancelar</button>
                <button class="btn sm warn" id="cp-m-yes">Ativar Shift+Del do Prisma</button>
              </div>
            </div>
          </div>`;
      } else if (cp.modal === 'clear-history') {
        modalHtml = `
          <div class="modal-backdrop" id="cp-modal-bd" style="inset:0;">
            <div class="palette-modal" style="width:460px;padding:18px 20px;">
              <h3 class="card-title" style="margin-bottom:10px;">Limpar o histórico?</h3>
              <p style="margin:0 0 16px;font-size:13.5px;color:var(--text2);">As cópias somem desta lista. Os arquivos copiados não mudam.</p>
              <div style="display:flex;justify-content:flex-end;gap:8px;">
                <button class="btn sm" id="cp-m-no">Cancelar</button>
                <button class="btn sm danger" id="cp-m-yes">Limpar histórico</button>
              </div>
            </div>
          </div>`;
      } else if (cp.modal === 'del-job') {
        modalHtml = `
          <div class="modal-backdrop" id="cp-modal-bd" style="inset:0;">
            <div class="palette-modal" style="width:460px;padding:18px 20px;">
              <h3 class="card-title" style="margin-bottom:10px;">Apagar esta lista?</h3>
              <p style="margin:0 0 16px;font-size:13.5px;color:var(--text2);">A lista e a agenda dela somem. Os arquivos não mudam.</p>
              <div style="display:flex;justify-content:flex-end;gap:8px;">
                <button class="btn sm" id="cp-m-no">Cancelar</button>
                <button class="btn sm danger" id="cp-m-yes">Apagar lista</button>
              </div>
            </div>
          </div>`;
      }

      // Conteúdo de cada aba
      let bodyHtml = '';
      if (cp.tab === 0) {
        const q = fold(cp.search).trim();
        const rows = cp.history.filter((r) => {
          if (!q) return true;
          return fold(`${r.name} ${r.dest} ${r.items.join(' ')}`).includes(q);
        });
        bodyHtml = `
          <div class="card pane-scroll" style="flex:1;min-height:280px;padding:14px 16px;gap:10px;">
            <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;flex:none;">
              <div class="search-box" style="flex:1;min-width:220px;max-width:360px;height:34px;">
                <span style="color:var(--muted);">⌕</span>
                <input id="cp-search" type="text" value="${esc(cp.search)}" placeholder="Procurar no histórico…">
                ${cp.search ? '<button class="btn sm" id="cp-search-clear" style="height:22px;padding:0 6px;border:0;background:transparent;color:var(--muted);">✕</button>' : ''}
              </div>
              <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
                <span style="font-size:12px;color:var(--muted);">${rows.length} de ${cp.history.length} registros</span>
                <button class="btn sm" id="cp-clear-hist" ${cp.history.length === 0 ? 'disabled' : ''}>Limpar histórico</button>
              </div>
            </div>
            <div class="pane-body">
              ${
                rows.length === 0
                  ? `<div style="padding:28px 14px;color:var(--muted);font-size:13.5px;">${cp.history.length === 0 ? 'Nenhuma cópia ainda. As cópias feitas pela janela do Prisma aparecem aqui.' : 'Nenhuma cópia encontrada para essa busca.'}</div>`
                  : rows
                      .map((r) => {
                        const first = (r.items[0] || '').split('\\').pop() || r.items[0] || '';
                        const title = r.name || (r.items.length > 1 ? `${first} e mais ${r.items.length - 1}` : first);
                        const [chipLbl, chipCls] = cpStatusChip(r.result, r.errors.length);
                        const errTip = r.errors.length ? r.errors.map(([p, w]) => `${p.split('\\').pop()} — ${w}`).join(' · ') : '';
                        return `
                          <div class="list-item" style="padding:10px 12px;cursor:default;">
                            <div style="min-width:118px;flex:none;">
                              <div style="font-size:12.5px;color:var(--text2);font-variant-numeric:tabular-nums;">${esc(r.at)}</div>
                              <div style="font-size:11.5px;color:var(--muted);margin-top:2px;">${r.mv ? 'Movido' : 'Copiado'}</div>
                            </div>
                            <div style="flex:1;min-width:0;">
                              <div style="font-size:13.5px;font-weight:500;color:var(--text);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(title)}</div>
                              <div style="font-size:12px;color:var(--muted);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;margin-top:2px;">→ ${esc(r.dest)}</div>
                              ${errTip ? `<div style="font-size:11.5px;color:var(--warn);margin-top:3px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;" title="${esc(errTip)}">${esc(errTip)}</div>` : ''}
                            </div>
                            <div style="text-align:right;min-width:92px;flex:none;">
                              <div style="font-size:12.5px;color:var(--text2);font-weight:500;">${fmtBytes(r.bytes)}</div>
                              <div style="font-size:11.5px;color:var(--muted);margin-top:2px;">${r.files.toLocaleString('pt-BR')} arquivos</div>
                            </div>
                            <div style="min-width:98px;display:flex;justify-content:center;flex:none;">
                              <span class="badge ${chipCls}" title="${esc(errTip || chipLbl)}">${esc(chipLbl)}</span>
                            </div>
                            <div style="display:flex;gap:6px;flex:none;">
                              <button class="btn sm" data-cp-open="${esc(r.id)}" title="Abrir o destino">Destino</button>
                              <button class="btn sm" data-cp-again="${esc(r.id)}" title="Copiar de novo">De novo</button>
                            </div>
                          </div>`;
                      })
                      .join('')
              }
            </div>
            <div style="font-size:12px;color:var(--muted);border-top:1px solid var(--line);padding-top:8px;flex:none;">
              Guarda as últimas 500 cópias: caminhos, tamanhos e resultado, na pasta de dados do Prisma.
            </div>
          </div>`;
      } else if (cp.tab === 1) {
        const e = cp.edit;
        bodyHtml = `
          <div class="master-detail" style="min-height:360px;">
            <div class="card pane-scroll" style="padding:12px;">
              <div style="display:flex;align-items:center;justify-content:space-between;margin-bottom:8px;flex:none;">
                <span style="font-size:12.5px;font-weight:600;color:var(--text2);">Listas salvas (${cp.jobs.length})</span>
                <button class="btn sm" id="cp-add-list">+ Nova lista</button>
              </div>
              <div class="pane-body">
                ${
                  cp.jobs.length === 0
                    ? '<div style="padding:14px 8px;font-size:13px;color:var(--muted);">Nenhuma lista ainda. Uma lista junta arquivos e pastas de vários lugares para copiar juntos.</div>'
                    : cp.jobs
                        .map((j) => {
                          const isSel = cp.selJobId === j.id;
                          const badgeCls = j.status === 'scheduled' ? 'cyan' : j.status === 'done' ? 'ok' : '';
                          const badgeLbl = j.status === 'scheduled' ? 'Agendado' : j.status === 'done' ? 'Já rodou' : 'Manual';
                          return `
                            <div class="list-item ${isSel ? 'active' : ''}" data-cp-job="${j.id}" style="flex-direction:column;align-items:stretch;gap:4px;">
                              <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;">
                                <span style="font-size:13.5px;font-weight:600;color:var(--text);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(j.name || 'Lista sem nome')}</span>
                                <span class="badge ${badgeCls}" style="height:20px;font-size:11px;">${badgeLbl}</span>
                              </div>
                              <div style="font-size:12px;color:${j.status === 'scheduled' ? 'var(--accent)' : 'var(--muted)'};">${esc(j.nextText)}</div>
                            </div>`;
                        })
                        .join('')
                }
              </div>
            </div>

            <div class="card pane-scroll" style="padding:16px 18px;">
              ${
                !e
                  ? '<div style="color:var(--muted);font-size:13.5px;padding:12px 0;">Escolha uma lista para ver e mudar, ou crie uma nova.</div>'
                  : `
                <div class="pane-body" style="display:flex;flex-direction:column;gap:14px;">
                  <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;">
                    <h3 class="card-title">${cp.selJobId ? 'Editar lista de cópia' : 'Nova lista de cópia'}</h3>
                    ${!cp.selJobId && e.items.length ? '<span class="badge cyan">Preenchido da área de transferência</span>' : ''}
                  </div>

                  <div>
                    <div style="font-size:12px;color:var(--muted);margin-bottom:5px;">Nome</div>
                    <div class="search-box" style="max-width:420px;">
                      <input id="cp-ed-name" type="text" value="${esc(e.name)}" placeholder="Ex.: Backup das fotos">
                    </div>
                  </div>

                  <div>
                    <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;margin-bottom:6px;flex-wrap:wrap;">
                      <span style="font-size:12px;color:var(--muted);">O que copiar (${e.items.length})</span>
                      <div style="display:flex;gap:6px;">
                        <button class="btn sm" id="cp-ed-add-file">+ Adicionar arquivos</button>
                        <button class="btn sm" id="cp-ed-add-dir">+ Adicionar pasta</button>
                      </div>
                    </div>
                    <div style="display:flex;flex-direction:column;gap:5px;">
                      ${
                        e.items.length === 0
                          ? '<div style="font-size:13px;color:var(--muted);padding:6px 0;">Nada ainda.</div>'
                          : e.items
                              .map(
                                (p, i) => `
                            <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;background:var(--bg);border:1px solid var(--border);border-radius:7px;padding:6px 10px;">
                              <span style="font-size:12.5px;color:var(--text2);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;" title="${esc(p)}">${esc(p)}</span>
                              <button class="btn sm" data-cp-rm-item="${i}" style="height:22px;padding:0 7px;" title="Tirar da lista">✕</button>
                            </div>`
                              )
                              .join('')
                      }
                    </div>
                  </div>

                  <div>
                    <div style="font-size:12px;color:var(--muted);margin-bottom:5px;">Para onde</div>
                    <div style="display:flex;gap:8px;align-items:center;">
                      <div class="code-line" style="flex:1;padding:7px 11px;color:${e.dest ? 'var(--text)' : 'var(--muted)'};">${esc(e.dest || 'Nenhuma pasta escolhida')}</div>
                      <button class="btn sm" id="cp-ed-dest" style="height:34px;">Escolher</button>
                    </div>
                  </div>

                  <div>
                    <div style="font-size:12px;color:var(--muted);margin-bottom:6px;">Quando</div>
                    <div class="tabs">
                      ${COPY_WHEN.map((lbl, idx) => `<button class="tab-btn ${e.kind === idx ? 'active' : ''}" data-cp-when="${idx}">${lbl}</button>`).join('')}
                    </div>
                    ${
                      e.kind === 3
                        ? `<div style="display:flex;gap:6px;flex-wrap:wrap;margin-top:10px;">
                            ${DAYS.map((d, di) => {
                              const on = (e.days & (1 << di)) !== 0;
                              return `<button class="state-chip ${on ? 'active' : ''}" data-cp-day="${di}" style="padding:6px 11px;border-radius:8px;">${d}</button>`;
                            }).join('')}
                          </div>`
                        : ''
                    }
                    ${
                      e.kind > 0
                        ? `<div style="display:flex;gap:14px;flex-wrap:wrap;margin-top:10px;">
                            ${
                              e.kind === 1
                                ? `<div>
                                    <div style="font-size:11.5px;color:var(--muted);margin-bottom:4px;">Dia</div>
                                    <div class="stepper"><button data-cp-step="day:-1">−</button><span class="val">${e.day}</span><button data-cp-step="day:1">+</button></div>
                                  </div>
                                  <div>
                                    <div style="font-size:11.5px;color:var(--muted);margin-bottom:4px;">Mês</div>
                                    <div class="stepper"><button data-cp-step="month:-1">−</button><span class="val">${e.month}</span><button data-cp-step="month:1">+</button></div>
                                  </div>`
                                : ''
                            }
                            <div>
                              <div style="font-size:11.5px;color:var(--muted);margin-bottom:4px;">Hora</div>
                              <div class="stepper"><button data-cp-step="hour:-1">−</button><span class="val">${String(e.hour).padStart(2, '0')}</span><button data-cp-step="hour:1">+</button></div>
                            </div>
                            <div>
                              <div style="font-size:11.5px;color:var(--muted);margin-bottom:4px;">Minuto</div>
                              <div class="stepper"><button data-cp-step="minute:-5">−</button><span class="val">${String(e.minute).padStart(2, '0')}</span><button data-cp-step="minute:5">+</button></div>
                            </div>
                          </div>`
                        : ''
                    }
                  </div>

                  <div>
                    <div style="font-size:12px;color:var(--muted);margin-bottom:6px;">Se o arquivo já existir no destino</div>
                    <div class="tabs">
                      ${COPY_POLICIES.map((lbl, idx) => `<button class="tab-btn ${e.policy === idx ? 'active' : ''}" data-cp-pol="${idx}">${lbl}</button>`).join('')}
                    </div>
                  </div>

                  <div class="grid-2" style="gap:10px;">
                    <div class="switch-tile ${e.verify ? 'on' : ''}" id="cp-ed-verify" style="padding:10px 12px;">
                      <div>
                        <div class="st-title">Conferir com hash (SHA-256)</div>
                        <div class="st-sub">Relê o destino e valida integridade</div>
                      </div>
                      <div class="switch ${e.verify ? 'on' : ''}"></div>
                    </div>
                    <div class="switch-tile ${e.mv ? 'on' : ''}" id="cp-ed-mv" style="padding:10px 12px;">
                      <div>
                        <div class="st-title">Mover em vez de copiar</div>
                        <div class="st-sub">Remove da origem só após confirmar</div>
                      </div>
                      <div class="switch ${e.mv ? 'on' : ''}"></div>
                    </div>
                  </div>

                  <div style="font-size:12px;color:var(--muted);">
                    A cópia agendada roda com o Prisma aberto na bandeja. Se o PC estiver desligado na hora, ela roda assim que o Prisma abrir.
                  </div>
                </div>

                <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;border-top:1px solid var(--line);padding-top:12px;margin-top:10px;flex:none;">
                  <button class="btn sm danger" id="cp-ed-del" ${cp.selJobId ? '' : 'disabled'}>Apagar lista</button>
                  <div style="display:flex;gap:8px;">
                    <button class="btn sm" id="cp-ed-run">Copiar agora</button>
                    <button class="btn sm primary" id="cp-ed-save">Salvar</button>
                  </div>
                </div>`
              }
            </div>
          </div>`;
      } else if (cp.tab === 2) {
        bodyHtml = `
          <div class="card pane-scroll" style="flex:1;min-height:280px;padding:14px 16px;gap:10px;">
            ${
              pendingReboot > 0
                ? `<div class="warn-banner" style="margin:0;flex:none;">
                    <strong>${pendingReboot} ${pendingReboot === 1 ? 'item pendente' : 'itens pendentes'} para o próximo reinício:</strong> arquivos travados pelo sistema foram agendados para exclusão no boot (MoveFileEx).
                  </div>`
                : ''
            }
            <div class="pane-body">
              ${
                cp.erased.length === 0
                  ? '<div style="padding:28px 14px;color:var(--muted);font-size:13.5px;">Nada apagado pelo Shift+Del do Prisma ainda.</div>'
                  : cp.erased
                      .map((r) => {
                        const chip = r.pending > 0
                          ? [`${r.pending} no reinício`, 'warn']
                          : r.errors === 1
                            ? ['1 erro', 'warn']
                            : r.errors > 1
                              ? [`${r.errors} erros`, 'warn']
                              : ['Apagado', 'ok'];
                        return `
                          <div class="list-item" style="padding:10px 12px;cursor:default;">
                            <div style="min-width:122px;flex:none;">
                              <div style="font-size:12.5px;color:var(--text2);font-variant-numeric:tabular-nums;">${esc(r.at)}</div>
                              <div style="font-size:11.5px;color:var(--muted);margin-top:2px;">Apagado para sempre</div>
                            </div>
                            <div style="flex:1;min-width:0;">
                              <div style="display:flex;align-items:center;gap:7px;min-width:0;flex-wrap:wrap;">
                                <span style="font-size:13.5px;font-weight:500;color:var(--text);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(r.name)}</span>
                                ${r.planB ? '<span class="badge cyan" style="height:19px;font-size:10.5px;">Plano B · takeown/icacls</span>' : ''}
                              </div>
                              <div style="font-size:12px;color:var(--muted);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;margin-top:2px;">${esc(r.parent)}</div>
                            </div>
                            <div style="text-align:right;min-width:96px;flex:none;">
                              <div style="font-size:12.5px;color:var(--text2);font-weight:500;">${fmtBytes(r.bytes)}</div>
                              <div style="font-size:11.5px;color:var(--muted);margin-top:2px;">${r.files.toLocaleString('pt-BR')} arquivos</div>
                            </div>
                            <div style="min-width:112px;display:flex;justify-content:flex-end;flex:none;">
                              <span class="badge ${chip[1]}">${esc(chip[0])}</span>
                            </div>
                          </div>`;
                      })
                      .join('')
              }
            </div>
            <div style="font-size:12px;color:var(--muted);border-top:1px solid var(--line);padding-top:8px;flex:none;">
              Só o registro do que o Shift+Del do Prisma apagou: não passa pela Lixeira e não tem volta. Guarda as últimas 500.
            </div>
          </div>`;
      } else {
        const a = cp.active;
        const pct = a.total > 0 ? Math.min(100, (a.done / a.total) * 100) : a.phase === 'done' ? 100 : 0;
        const phaseMeta = {
          copying: { title: `${a.mv ? 'Movendo' : 'Copiando'} para ${a.destName}`, badge: ['Em andamento', 'cyan'], barCls: '' },
          paused: { title: 'Pausado', badge: ['Pausado', 'warn'], barCls: 'warn' },
          verifying: { title: 'Conferindo as cópias (SHA-256)…', badge: ['Conferindo hash', 'cyan'], barCls: '' },
          done: { title: a.verify ? 'Pronto, tudo conferido' : 'Pronto', badge: ['Concluído', 'ok'], barCls: 'ok' },
          canceled: { title: 'Cancelado', badge: ['Cancelado', ''], barCls: 'warn' },
          no_space: { title: 'Falta espaço no destino', badge: ['Sem espaço', 'rec'], barCls: 'rec' },
        }[a.phase] || { title: 'Copiando', badge: ['Ativa', 'cyan'], barCls: '' };
        const isLive = a.phase === 'copying' || a.phase === 'verifying';
        const isRunning = isLive || a.phase === 'paused';

        bodyHtml = `
          <div class="energy-split" style="align-items:stretch;">
            <div class="card ${a.phase === 'copying' || a.phase === 'verifying' ? 'active-cyan' : a.phase === 'paused' ? 'active-warn' : ''}" style="display:flex;flex-direction:column;gap:12px;">
              <div style="display:flex;align-items:flex-start;justify-content:space-between;gap:12px;">
                <div style="min-width:0;">
                  <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
                    <h3 class="card-title">${esc(phaseMeta.title)}</h3>
                    <span class="badge ${phaseMeta.badge[1]}"><span class="dot"></span>${phaseMeta.badge[0]}</span>
                  </div>
                  <div style="font-size:12px;color:var(--text2);margin-top:6px;">
                    <span style="color:var(--muted);">De:</span> ${esc(a.from)}<br>
                    <span style="color:var(--muted);">Para:</span> ${esc(a.destPath)}
                  </div>
                </div>
                <div style="font-size:26px;font-weight:600;color:var(--accent);font-variant-numeric:tabular-nums;flex:none;">${fmtPct(pct)}</div>
              </div>

              <div class="bar-track" style="height:9px;">
                <div class="bar-fill ${phaseMeta.barCls}" style="width:${pct.toFixed(1)}%;"></div>
              </div>

              <div style="display:flex;flex-wrap:wrap;gap:8px;">
                ${[
                  ['Copiado', `${fmtBytes(a.done)} / ${fmtBytes(a.total)}`],
                  ['Arquivos', `${a.filesDone.toLocaleString('pt-BR')} / ${a.filesTotal.toLocaleString('pt-BR')}`],
                  ['Velocidade', isLive ? fmtRate(a.speed) : '—'],
                  ['Tempo restante', isLive ? fmtClock(a.etaSec) : '—'],
                  ['CPU', `${a.cpuPct}%`],
                  ...a.disks.map((d) => [d.label, `${d.letter} ${d.pct}%`]),
                  ['Tempo decorrido', fmtClock(a.elapsedSec)],
                ]
                  .map(
                    ([k, v]) => `
                  <div style="flex:1 1 118px;background:var(--bg);border:1px solid var(--border);border-radius:8px;padding:7px 10px;">
                    <div style="font-size:11px;color:var(--muted);">${esc(k)}</div>
                    <div style="font-size:13.5px;font-weight:600;color:var(--text);margin-top:2px;font-variant-numeric:tabular-nums;">${esc(v)}</div>
                  </div>`
                  )
                  .join('')}
              </div>

              <div style="background:var(--bg);border:1px solid var(--border);border-radius:9px;padding:8px 10px;">
                <div style="display:flex;justify-content:space-between;align-items:center;font-size:11.5px;color:var(--muted);margin-bottom:4px;">
                  <span>Velocidade em tempo real (janela de cópia do Prisma)</span>
                  <span>Pico: ${fmtRate(a.peak)}</span>
                </div>
                ${speedSparkSvg(a.samples, a.phase === 'paused' ? '#ffb469' : '#72c6ff', 'cp-live-spd')}
              </div>

              <div class="code-line" style="font-size:11.5px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;" title="${esc(a.current)}">
                ${a.phase === 'no_space' ? `Precisa de ${fmtBytes(a.need)} e há ${fmtBytes(a.free)} livres. Nada foi copiado.` : esc(a.current)}
              </div>

              ${
                a.phase !== 'verifying'
                  ? `<div>
                      <div style="font-size:12px;color:${a.asking ? 'var(--warn)' : 'var(--muted)'};margin-bottom:6px;">
                        ${a.asking ? 'Já existe um arquivo com esse nome. Escolha para todos:' : 'Arquivos que já existem no destino'}
                      </div>
                      <div class="tabs">
                        ${COPY_POLICIES.map((lbl, idx) => `<button class="tab-btn ${a.policy === idx ? 'active' : ''}" data-cp-act-pol="${idx}">${lbl}</button>`).join('')}
                      </div>
                    </div>`
                  : ''
              }

              <div class="grid-2" style="gap:10px;">
                <div class="switch-tile ${a.verify ? 'on' : ''}" id="cp-act-verify" style="padding:9px 12px;">
                  <div><div class="st-title">Conferir com hash (SHA-256)</div></div>
                  <div class="switch ${a.verify ? 'on' : ''}"></div>
                </div>
                <div class="switch-tile ${a.closeDone ? 'on' : ''}" id="cp-act-close" style="padding:9px 12px;">
                  <div><div class="st-title">Fechar ao terminar</div></div>
                  <div class="switch ${a.closeDone ? 'on' : ''}"></div>
                </div>
              </div>

              <div style="display:flex;align-items:center;justify-content:flex-end;gap:8px;flex-wrap:wrap;border-top:1px solid var(--line);padding-top:10px;">
                ${
                  isRunning
                    ? `
                      <button class="btn sm" id="cp-act-verify-now" ${a.phase === 'verifying' ? 'disabled' : ''}>Simular conferência</button>
                      <button class="btn sm primary" id="cp-act-pause">${a.phase === 'paused' ? 'Continuar' : 'Pausar'}</button>
                      <button class="btn sm danger" id="cp-act-cancel">Cancelar</button>`
                    : `<button class="btn sm primary" id="cp-act-restart">Copiar novamente</button>`
                }
              </div>
            </div>

            <div class="card" style="display:flex;flex-direction:column;gap:10px;">
              <div class="card-head" style="margin-bottom:0;">
                <h3 class="card-title">Próximas na fila</h3>
                <span class="badge">${a.queue.length}</span>
              </div>
              ${
                a.queue.length === 0
                  ? '<div style="font-size:12.5px;color:var(--muted);">Nenhuma outra cópia aguardando.</div>'
                  : a.queue
                      .map(
                        (q) => `
                    <div style="background:var(--bg);border:1px solid var(--border);border-radius:9px;padding:10px 12px;">
                      <div style="font-size:13px;font-weight:600;color:var(--text);">${esc(q.name)}</div>
                      <div style="font-size:11.5px;color:var(--muted);margin-top:2px;">→ ${esc(q.dest)}</div>
                      <div style="display:flex;align-items:center;justify-content:space-between;margin-top:7px;">
                        <span style="font-size:11.5px;color:var(--text2);">${fmtBytes(q.size)} · ${q.files} arquivos</span>
                        ${q.verify ? '<span class="badge ok" style="height:19px;font-size:10.5px;">SHA-256</span>' : ''}
                      </div>
                    </div>`
                      )
                      .join('')
              }
              <div style="font-size:12px;color:var(--muted);margin-top:auto;padding-top:8px;border-top:1px solid var(--line);">
                Cada cópia roda em um processo <code>prisma.exe</code> com o token do usuário (sem elevar permissões da fila).
              </div>
            </div>
          </div>`;
      }

      return `
        <div class="page-head">
          <div>
            <div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap;">
              <h1 class="page-title">Cópias</h1>
              ${activeRunning ? `<span class="badge cyan"><span class="dot"></span>${cp.active.phase === 'paused' ? '1 cópia pausada' : '1 cópia ativa'}</span>` : ''}
            </div>
            <p class="page-sub">O que foi copiado de onde para onde, fila com pausa e SHA-256, listas agendadas e registro do Shift+Del.</p>
          </div>
          <div class="head-actions">
            <button class="btn ${headerPrimary ? 'primary' : ''}" id="cp-new-btn">Nova cópia</button>
          </div>
        </div>

        <div class="tabs">
          <button class="tab-btn ${cp.tab === 0 ? 'active' : ''}" data-cp-tab="0">Histórico <span class="badge" style="height:18px;padding:0 6px;font-size:10.5px;">${cp.history.length}</span></button>
          <button class="tab-btn ${cp.tab === 1 ? 'active' : ''}" data-cp-tab="1">Listas de cópia <span class="badge" style="height:18px;padding:0 6px;font-size:10.5px;">${cp.jobs.length}</span></button>
          <button class="tab-btn ${cp.tab === 2 ? 'active' : ''}" data-cp-tab="2">Excluídos ${pendingReboot ? `<span class="badge warn" style="height:18px;padding:0 6px;font-size:10.5px;">${pendingReboot} no reinício</span>` : `<span class="badge" style="height:18px;padding:0 6px;font-size:10.5px;">${cp.erased.length}</span>`}</button>
          <button class="tab-btn ${cp.tab === 3 ? 'active' : ''}" data-cp-tab="3">Fila ativa ${activeRunning ? '<span class="badge cyan" style="height:18px;padding:0 6px;font-size:10.5px;">1</span>' : ''}</button>
        </div>

        ${bodyHtml}

        <div class="grid-2" style="flex:none;gap:10px;">
          <div class="switch-tile ${cp.pasteKey ? 'on' : ''}" id="cp-toggle-paste" style="padding:10px 14px;">
            <div>
              <div class="st-title">Ctrl+V nas pastas do Explorer cola pelo Prisma</div>
              <div class="st-sub">Arrastar com o mouse e Colar do menu continuam com o Windows</div>
            </div>
            <div class="switch ${cp.pasteKey ? 'on' : ''}"></div>
          </div>
          <div class="switch-tile ${cp.delKey ? 'on' : ''}" id="cp-toggle-del" style="padding:10px 14px;">
            <div>
              <div class="st-title">Shift+Del nas pastas do Explorer apaga pelo Prisma</div>
              <div class="st-sub">Mais rápido, sem Lixeira, pede confirmação antes · Del comum intacto</div>
            </div>
            <div class="switch ${cp.delKey ? 'on' : ''}"></div>
          </div>
        </div>

        ${modalHtml}
      `;
    },
    bind(el, ctx) {
      el.querySelectorAll('[data-cp-tab]').forEach((b) =>
        b.addEventListener('click', () => {
          cp.tab = +b.dataset.cpTab;
          ctx.rerender();
        })
      );
      el.querySelector('#cp-new-btn')?.addEventListener('click', () => {
        cp.tab = 1;
        cp.selJobId = null;
        cp.edit = {
          id: 0,
          name: '',
          items: ['C:\\Users\\jael1\\Downloads\\Pacote_Captura.zip'],
          dest: '',
          kind: 0,
          days: 0b0111110,
          day: 12,
          month: 12,
          hour: 8,
          minute: 30,
          policy: 0,
          verify: false,
          mv: false,
        };
        ctx.toast('Nova cópia pronta (itens lidos da área de transferência)');
        ctx.rerender();
      });

      // Explorer switches com modal de confirmação ao ligar
      el.querySelector('#cp-toggle-paste')?.addEventListener('click', () => {
        if (!cp.pasteKey) {
          cp.modal = 'paste-key-on';
        } else {
          cp.pasteKey = false;
          ctx.toast('Ctrl+V voltou para o Explorador do Windows');
        }
        ctx.rerender();
      });
      el.querySelector('#cp-toggle-del')?.addEventListener('click', () => {
        if (!cp.delKey) {
          cp.modal = 'del-key-on';
        } else {
          cp.delKey = false;
          ctx.toast('Shift+Del voltou para o Explorador do Windows');
        }
        ctx.rerender();
      });

      // Modal actions
      const closeModal = () => {
        cp.modal = null;
        ctx.rerender();
      };
      el.querySelector('#cp-m-cancel')?.addEventListener('click', closeModal);
      el.querySelector('#cp-m-no')?.addEventListener('click', closeModal);
      el.querySelector('#cp-modal-bd')?.addEventListener('click', (ev) => {
        if (ev.target.id === 'cp-modal-bd') closeModal();
      });
      el.querySelector('#cp-m-yes')?.addEventListener('click', () => {
        if (cp.modal === 'paste-key-on') {
          cp.pasteKey = true;
          ctx.toast('Ctrl+V do Prisma ativado no Explorer');
        } else if (cp.modal === 'del-key-on') {
          cp.delKey = true;
          ctx.toast('Shift+Del do Prisma ativado');
        } else if (cp.modal === 'clear-history') {
          cp.history = [];
          ctx.toast('Histórico limpo');
        } else if (cp.modal === 'del-job') {
          cp.jobs = cp.jobs.filter((j) => j.id !== cp.selJobId);
          cp.selJobId = cp.jobs[0]?.id || null;
          if (cp.jobs[0]) loadCopyEditor(cp.jobs[0]);
          else cp.edit = null;
          ctx.toast('Lista apagada');
        }
        cp.modal = null;
        ctx.rerender();
      });

      // Histórico
      el.querySelector('#cp-search')?.addEventListener('input', (ev) => {
        cp.search = ev.target.value;
        ctx.rerenderKeepFocus('#cp-search');
      });
      el.querySelector('#cp-search-clear')?.addEventListener('click', () => {
        cp.search = '';
        ctx.rerender();
      });
      el.querySelector('#cp-clear-hist')?.addEventListener('click', () => {
        cp.modal = 'clear-history';
        ctx.rerender();
      });
      el.querySelectorAll('[data-cp-open]').forEach((b) =>
        b.addEventListener('click', () => {
          const r = cp.history.find((x) => x.id === b.dataset.cpOpen);
          if (r) ctx.toast(`Abrindo no Explorer: ${r.dest}`);
        })
      );
      el.querySelectorAll('[data-cp-again]').forEach((b) =>
        b.addEventListener('click', () => {
          const r = cp.history.find((x) => x.id === b.dataset.cpAgain);
          if (!r) return;
          cp.active = {
            ...cpActiveSeed(),
            from: r.items.join(', '),
            destName: r.dest.split('\\').pop() || r.dest,
            destPath: r.dest,
            done: Math.round(r.bytes * 0.22),
            total: r.bytes,
            filesDone: Math.max(1, Math.round(r.files * 0.22)),
            filesTotal: r.files,
            mv: r.mv,
            phase: 'copying',
          };
          cp.tab = 3;
          ctx.toast('Cópia iniciada na janela do Prisma');
          ctx.rerender();
        })
      );

      // Listas
      el.querySelectorAll('[data-cp-job]').forEach((row) =>
        row.addEventListener('click', () => {
          const id = +row.dataset.cpJob;
          const j = cp.jobs.find((x) => x.id === id);
          if (j) {
            cp.selJobId = id;
            loadCopyEditor(j);
            ctx.rerender();
          }
        })
      );
      el.querySelector('#cp-add-list')?.addEventListener('click', () => {
        cp.selJobId = null;
        cp.edit = { id: 0, name: '', items: [], dest: '', kind: 0, days: 0b0111110, day: 12, month: 12, hour: 20, minute: 0, policy: 0, verify: false, mv: false };
        ctx.rerender();
      });
      el.querySelector('#cp-ed-name')?.addEventListener('input', (ev) => {
        if (cp.edit) cp.edit.name = ev.target.value;
      });
      el.querySelector('#cp-ed-add-file')?.addEventListener('click', () => {
        if (!cp.edit) return;
        const sample = `C:\\Users\\jael1\\Documents\\relatorio_${cp.edit.items.length + 1}.pdf`;
        cp.edit.items.push(sample);
        ctx.rerender();
      });
      el.querySelector('#cp-ed-add-dir')?.addEventListener('click', () => {
        if (!cp.edit) return;
        const sample = `D:\\Projetos\\Pasta_${cp.edit.items.length + 1}`;
        cp.edit.items.push(sample);
        ctx.rerender();
      });
      el.querySelectorAll('[data-cp-rm-item]').forEach((b) =>
        b.addEventListener('click', () => {
          if (!cp.edit) return;
          cp.edit.items.splice(+b.dataset.cpRmItem, 1);
          ctx.rerender();
        })
      );
      el.querySelector('#cp-ed-dest')?.addEventListener('click', () => {
        if (!cp.edit) return;
        cp.edit.dest = 'E:\\Arquivo_Externo\\Nova_Pasta';
        ctx.toast('Destino escolhido');
        ctx.rerender();
      });
      el.querySelectorAll('[data-cp-when]').forEach((b) =>
        b.addEventListener('click', () => {
          if (!cp.edit) return;
          cp.edit.kind = +b.dataset.cpWhen;
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-cp-day]').forEach((b) =>
        b.addEventListener('click', () => {
          if (!cp.edit) return;
          cp.edit.days ^= 1 << +b.dataset.cpDay;
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-cp-step]').forEach((b) =>
        b.addEventListener('click', () => {
          if (!cp.edit) return;
          const [field, deltaStr] = b.dataset.cpStep.split(':');
          const d = +deltaStr;
          const limits = { day: [1, 31], month: [1, 12], hour: [0, 23], minute: [0, 59] };
          const [mn, mx] = limits[field];
          cp.edit[field] = Math.max(mn, Math.min(mx, cp.edit[field] + d));
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-cp-pol]').forEach((b) =>
        b.addEventListener('click', () => {
          if (!cp.edit) return;
          cp.edit.policy = +b.dataset.cpPol;
          ctx.rerender();
        })
      );
      el.querySelector('#cp-ed-verify')?.addEventListener('click', () => {
        if (!cp.edit) return;
        cp.edit.verify = !cp.edit.verify;
        ctx.rerender();
      });
      el.querySelector('#cp-ed-mv')?.addEventListener('click', () => {
        if (!cp.edit) return;
        cp.edit.mv = !cp.edit.mv;
        ctx.rerender();
      });
      el.querySelector('#cp-ed-del')?.addEventListener('click', () => {
        cp.modal = 'del-job';
        ctx.rerender();
      });
      el.querySelector('#cp-ed-run')?.addEventListener('click', () => {
        if (!cp.edit || !cp.edit.items.length || !cp.edit.dest) {
          ctx.toast('Escolha o que copiar e para onde');
          return;
        }
        cp.active = {
          ...cpActiveSeed(),
          from: cp.edit.items.join(', '),
          destName: cp.edit.dest.split('\\').pop() || cp.edit.dest,
          destPath: cp.edit.dest,
          verify: cp.edit.verify,
          mv: cp.edit.mv,
          policy: cp.edit.policy,
          phase: 'copying',
        };
        cp.tab = 3;
        ctx.toast('Janela de cópia aberta');
        ctx.rerender();
      });
      el.querySelector('#cp-ed-save')?.addEventListener('click', () => {
        if (!cp.edit || !cp.edit.items.length || !cp.edit.dest) {
          ctx.toast('Escolha o que copiar e para onde');
          return;
        }
        if (cp.edit.kind === 3 && cp.edit.days === 0) {
          ctx.toast('Escolha pelo menos um dia');
          return;
        }
        const hStr = `${String(cp.edit.hour).padStart(2, '0')}:${String(cp.edit.minute).padStart(2, '0')}`;
        const nextText = cp.edit.kind === 0 ? 'Só quando eu mandar' : `Próxima: ${String(cp.edit.day).padStart(2, '0')}/${String(cp.edit.month).padStart(2, '0')}/2026 ${hStr}`;
        const status = cp.edit.kind === 0 ? 'manual' : 'scheduled';
        const saved = { ...cp.edit, items: [...cp.edit.items], status, nextText };
        if (cp.selJobId) {
          const idx = cp.jobs.findIndex((j) => j.id === cp.selJobId);
          if (idx >= 0) cp.jobs[idx] = saved;
        } else {
          saved.id = Math.max(0, ...cp.jobs.map((j) => j.id)) + 1;
          cp.jobs.push(saved);
          cp.selJobId = saved.id;
        }
        loadCopyEditor(saved);
        ctx.toast('Lista salva');
        ctx.rerender();
      });

      // Fila ativa
      el.querySelectorAll('[data-cp-act-pol]').forEach((b) =>
        b.addEventListener('click', () => {
          cp.active.policy = +b.dataset.cpActPol;
          cp.active.asking = false;
          ctx.rerender();
        })
      );
      el.querySelector('#cp-act-verify')?.addEventListener('click', () => {
        cp.active.verify = !cp.active.verify;
        ctx.rerender();
      });
      el.querySelector('#cp-act-close')?.addEventListener('click', () => {
        cp.active.closeDone = !cp.active.closeDone;
        ctx.rerender();
      });
      el.querySelector('#cp-act-pause')?.addEventListener('click', () => {
        cp.active.phase = cp.active.phase === 'paused' ? 'copying' : 'paused';
        ctx.rerender();
      });
      el.querySelector('#cp-act-verify-now')?.addEventListener('click', () => {
        cp.active.phase = 'verifying';
        cp.active.done = cp.active.total;
        cp.active.filesDone = cp.active.filesTotal;
        ctx.toast('Conferindo integridade SHA-256…');
        ctx.rerender();
      });
      el.querySelector('#cp-act-cancel')?.addEventListener('click', () => {
        cp.active.phase = 'canceled';
        ctx.toast('Cópia cancelada');
        ctx.rerender();
      });
      el.querySelector('#cp-act-restart')?.addEventListener('click', () => {
        cp.active = cpActiveSeed();
        ctx.rerender();
      });
    },
  };

  // ============================================================================
  // DADOS REAIS SIMULADOS — 6. BACKUP (backup.rs + 4 submódulos)
  // ============================================================================
  const BK_KINDS = ['Sempre que tiver algo novo', 'A cada algumas horas', 'Todo dia', 'Dias da semana', 'Todo mês', 'Só quando eu mandar'];
  const BK_CHUNKS = [4, 8, 16, 32, 64, 128, 256];
  const BK_FILTERS = ['Todos', 'No PC e no Drive', 'Só no PC', 'Só no Drive', 'Pendente'];
  const DFS_FILTERS = ['Todos', 'Na nuvem', 'Pendente / Só no PC', 'Só na nuvem'];
  const TOR_FILTERS = ['Todos', 'Na fila', 'Baixando', 'Enviando', 'No Drive', 'Com erro'];

  const bkFoldersSeed = () => [
    {
      id: 1,
      name: 'Documentos',
      root: 'C:\\Users\\jael1\\Documents',
      isFile: false,
      absent: false,
      scanned: true,
      both: 12_480,
      localOnly: 3,
      remoteOnly: 27,
      pending: 214,
      held: 68,
      skipped: { excluded: 14, links: 1, online: 2, inaccessible: 0 },
      rules: { new: true, changed: true, delRemote: false, delLocal: false, download: false },
      schedKind: 3, // Dias da semana
      schedDays: 0b0111110,
      schedHours: 6,
      schedDay: 1,
      schedHour: 20,
      schedMin: 30,
      nextText: 'Próximo envio: 14/12/2026 20:30',
      ignoreBuild: true,
      patterns: ['*.tmp', 'Thumbs.db', 'desktop.ini', '*.iso'],
      exclAnchored: ['\\Contratos\\Antigos', '\\Contratos\\2026\\rascunho.docx', '\\instalador.iso'],
      items: [
        { rel: 'Contratos\\2026\\contrato de aluguel assinado.pdf', size: 2_400_000, status: 'pending' },
        { rel: 'Notas\\lista.txt', size: 1_200, status: 'both' },
        { rel: 'Videos\\gravação da reunião de planejamento do trimestre, versão final.mkv', size: 3_800_000_000, status: 'pending' },
        { rel: 'Notas\\rascunho.docx', size: 48_000, status: 'local' },
        { rel: 'Antigos\\relatorio-2019.xlsx', size: 310_000, status: 'remote' },
      ],
    },
    {
      id: 2,
      name: 'Fotos da viagem com um nome comprido',
      root: 'D:\\Fotos\\Viagem 2026',
      isFile: false,
      absent: false,
      scanned: true,
      both: 840,
      localOnly: 0,
      remoteOnly: 0,
      pending: 0,
      held: 0,
      skipped: { excluded: 0, links: 0, online: 0, inaccessible: 0 },
      rules: { new: true, changed: true, delRemote: false, delLocal: false, download: false },
      schedKind: 0,
      schedDays: 0b0111110,
      schedHours: 6,
      schedDay: 1,
      schedHour: 20,
      schedMin: 0,
      nextText: 'Envia 10 segundos depois de uma mudança, e ao abrir o Prisma.',
      ignoreBuild: true,
      patterns: ['*.tmp', 'Thumbs.db'],
      exclAnchored: [],
      items: [
        { rel: 'Dia01\\DSC00104.JPG', size: 8_400_000, status: 'both' },
        { rel: 'Dia01\\DSC00105.JPG', size: 9_120_000, status: 'both' },
      ],
    },
    {
      id: 3,
      name: 'Projetos',
      root: 'E:\\Projetos',
      isFile: false,
      absent: true,
      scanned: true,
      both: 0,
      localOnly: 0,
      remoteOnly: 112,
      pending: 0,
      held: 0,
      skipped: { excluded: 0, links: 0, online: 0, inaccessible: 0 },
      rules: { new: true, changed: true, delRemote: false, delLocal: false, download: false },
      schedKind: 5,
      schedDays: 0b0111110,
      schedHours: 6,
      schedDay: 1,
      schedHour: 20,
      schedMin: 0,
      nextText: 'Envia só pelo botão Fazer agora.',
      ignoreBuild: true,
      patterns: ['*.tmp'],
      exclAnchored: [],
      items: [],
    },
    {
      id: 4,
      name: 'contrato-2026.pdf',
      root: 'C:\\Users\\jael1\\Desktop\\contrato-2026.pdf',
      isFile: true,
      absent: false,
      scanned: true,
      both: 1,
      localOnly: 0,
      remoteOnly: 0,
      pending: 0,
      held: 0,
      skipped: { excluded: 0, links: 0, online: 0, inaccessible: 0 },
      rules: { new: true, changed: true, delRemote: false, delLocal: false, download: false },
      schedKind: 0,
      schedDays: 0b0111110,
      schedHours: 6,
      schedDay: 1,
      schedHour: 20,
      schedMin: 0,
      nextText: 'Envia 10 segundos depois de uma mudança, e ao abrir o Prisma.',
      ignoreBuild: false,
      patterns: [],
      exclAnchored: [],
      items: [{ rel: 'contrato-2026.pdf', size: 2_400_000, status: 'both' }],
    },
  ];

  const bkTreeData = {
    '': [
      { name: 'Contratos', dir: true, size: 0 },
      { name: 'Fotos', dir: true, size: 0 },
      { name: 'Notas', dir: true, size: 0 },
      { name: 'Sem acesso', dir: true, size: 0 },
      { name: 'Vídeos com nome de pasta bem comprido para validar corte', dir: true, size: 0 },
      { name: 'instalador.iso', dir: false, size: 4_700_000_000 },
      { name: 'lista.txt', dir: false, size: 1_200 },
    ],
    Contratos: [
      { name: '2026', dir: true, size: 0 },
      { name: 'Antigos', dir: true, size: 0 },
      { name: 'modelo.docx', dir: false, size: 48_000 },
    ],
    'Contratos\\2026': [
      { name: 'contrato de aluguel assinado pelas duas partes, versão final.pdf', dir: false, size: 2_400_000 },
      { name: 'rascunho.docx', dir: false, size: 51_000 },
    ],
    Fotos: [], // Pasta vazia
    Notas: [
      { name: 'ideias.md', dir: false, size: 14_200 },
      { name: 'checklist.txt', dir: false, size: 3_100 },
    ],
    'Sem acesso': null, // Sem acesso
  };

  function treeMark(exclAnchored, rel) {
    const low = rel.toLowerCase();
    let part = false;
    for (const raw of exclAnchored) {
      const e = raw.replace(/^\\/, '').toLowerCase();
      if (low === e || low.startsWith(`${e}\\`)) return 'off';
      if (e.startsWith(`${low}\\`)) part = true;
    }
    return part ? 'part' : 'on';
  }

  function treeToggle(exclAnchored, rel) {
    const low = rel.toLowerCase();
    const cur = treeMark(exclAnchored, rel);
    const keepOther = (arr) =>
      arr.filter((raw) => {
        const e = raw.replace(/^\\/, '').toLowerCase();
        return !(e === low || e.startsWith(`${low}\\`));
      });
    if (cur === 'on') return [...exclAnchored, `\\${rel}`];
    if (cur === 'part') return keepOther(exclAnchored);
    // cur === 'off': remove self or split parent exclusion
    const exact = exclAnchored.some((raw) => raw.replace(/^\\/, '').toLowerCase() === low);
    if (exact) return keepOther(exclAnchored);
    return exclAnchored.filter((raw) => {
      const e = raw.replace(/^\\/, '').toLowerCase();
      return !(low === e || low.startsWith(`${e}\\`));
    });
  }

  const bk = {
    tab: 0, // 0 Estado, 1 Regras e agenda, 2 Saves, 3 App do Drive, 4 Torrent, 5 Conta
    folders: bkFoldersSeed(),
    selFolderId: 1,
    filter: 0,
    search: '',
    newPattern: '',
    askLimit: true,
    limitFiles: 50,
    limitPct: 10,
    progress: {
      running: true,
      paused: false,
      checking: false,
      filesDone: 96,
      filesTotal: 214,
      bytesDone: 1_730_000_000,
      bytesTotal: 4_950_000_000,
      rateBps: 11_400_000,
      etaSec: 282,
      lastText: '12/12/2026 06:50',
      error: 'Videos\\aberto.mkv — o arquivo não para de mudar',
    },
    account: {
      hasClient: true,
      loggedIn: true,
      threads: 6,
      chunkMb: 32,
      rateLimitMb: 15,
      speedRunning: false,
      speedStep: 3,
      speedTotal: 5,
      speedLiveBps: 48_600_000,
      recommendation: { threads: 6, chunkMb: 32, bps: 52_400_000 },
      results: [
        { threads: 2, chunkMb: 8, bps: 24_200_000, errors: 0 },
        { threads: 4, chunkMb: 16, bps: 41_800_000, errors: 0 },
        { threads: 6, chunkMb: 32, bps: 52_400_000, errors: 0 },
        { threads: 8, chunkMb: 64, bps: 53_000_000, errors: 0 },
      ],
    },
    // Modais da página Backup
    treeOpen: false,
    treeAdding: false,
    treeRoot: 'C:\\Users\\jael1\\Documents',
    treeOpenDirs: { Contratos: true, 'Contratos\\2026': true, Fotos: true, 'Sem acesso': true },
    treeExcl: ['\\Contratos\\Antigos', '\\Contratos\\2026\\rascunho.docx', '\\instalador.iso'],
    removalModal: null, // null | { kind: 'held' | 'sim', folderId, ruleKey?, driveList, pcList }
    purgeModal: null, // null | { files, bytes }
    // DriveFS (App do Drive)
    dfs: {
      selId: 1,
      filter: 0,
      view: 0, // 0 Subpastas, 1 Arquivos
      search: '',
      folders: [
        {
          id: 1,
          name: 'Documentos',
          root: 'C:\\Users\\jael1\\Documents',
          absent: false,
          syncedFiles: 176,
          pendingFiles: 4,
          cloudOnlyFiles: 1,
          syncedBytes: 3_202_424_000,
          pendingBytes: 1_800_048_000,
          cloudOnlyBytes: 420_000_000,
          skipped: '17 itens ignorados na varredura (14 excluídos · 1 link · 2 só online)',
          subfolders: [
            { name: 'Videos', synced: 12, pending: 3, cloud: 1, localBytes: 4_900_000_000, pct: 63.3 },
            { name: 'Notas com nome comprido para ver corte da subpasta', synced: 40, pending: 1, cloud: 0, localBytes: 8_448_000, pct: 97.6 },
            { name: 'Contratos', synced: 120, pending: 0, cloud: 0, localBytes: 94_000_000, pct: 100.0 },
            { name: '(Arquivos na raiz)', synced: 4, pending: 0, cloud: 0, localBytes: 24_000, pct: 100.0 },
          ],
          items: [
            { rel: 'Contratos\\2026\\contrato de aluguel assinado, versão final.pdf', size: 2_400_000, status: 'synced' },
            { rel: 'Videos\\gravação completa da apresentação.mkv', size: 1_800_000_000, status: 'pending' },
            { rel: 'Videos\\antigo.mp4', size: 420_000_000, status: 'cloud' },
            { rel: 'Notas\\rascunho.docx', size: 48_000, status: 'pending' },
            { rel: 'leia-me.txt', size: 1_200, status: 'synced' },
          ],
        },
        {
          id: 2,
          name: 'Fotos da viagem 2026',
          root: 'D:\\Fotos\\Viagem 2026',
          absent: false,
          syncedFiles: 840,
          pendingFiles: 0,
          cloudOnlyFiles: 0,
          syncedBytes: 4_120_000_000,
          pendingBytes: 0,
          cloudOnlyBytes: 0,
          skipped: '',
          subfolders: [{ name: 'Dia01', synced: 840, pending: 0, cloud: 0, localBytes: 4_120_000_000, pct: 100.0 }],
          items: [{ rel: 'Dia01\\DSC00104.JPG', size: 8_400_000, status: 'synced' }],
        },
        {
          id: 3,
          name: 'Projetos',
          root: 'E:\\Projetos',
          absent: true,
          syncedFiles: 0,
          pendingFiles: 0,
          cloudOnlyFiles: 58,
          syncedBytes: 0,
          pendingBytes: 0,
          cloudOnlyBytes: 210_000_000,
          skipped: '',
          subfolders: [],
          items: [],
        },
      ],
    },
    // Saves de jogos
    saves: {
      sel: 'game:The Witcher 3: Wild Hunt', // 'general' | 'game:...' | 'emu:...'
      generalKeep: 10,
      generalSteamMode: 0, // 0 Junto com Steam, 1 Só backup do Prisma
      selSlot: 'slot 1',
      naming: null, // null | string
      restoreModal: false,
      steamConflictModal: false,
      games: [
        {
          name: 'The Witcher 3: Wild Hunt',
          steamAppId: 292030,
          on: true,
          last: '12/12/2026 06:05',
          keep: 25,
          useGeneralKeep: false,
          steamMode: 2, // 0 Igual ao geral, 1 Junto com Steam, 2 Só backup do Prisma
          steamOff: true,
          conflictFiles: ['gamesaves\\ManualSave_0842_Novigrad.sav', 'gamesaves\\AutoSave_0911_Skellige.sav'],
          slots: [
            { name: 'slot 0', label: '', takenAt: '12/12/2026 06:05', pc: 'DESKTOP', size: 1_200_000, pinned: false, beforeRestore: false, sameLocal: true },
            { name: 'slot 1', label: 'Antes do chefe final, espada de prata', takenAt: '11/12/2026 23:14', pc: 'DESKTOP', size: 1_510_000, pinned: true, beforeRestore: false, sameLocal: false },
            { name: 'slot 2', label: '', takenAt: '10/12/2026 19:40', pc: 'NOTEBOOK-SALA', size: 1_820_000, pinned: false, beforeRestore: true, sameLocal: false },
            { name: 'slot 3', label: 'Início Blood and Wine', takenAt: '08/12/2026 21:00', pc: 'DESKTOP', size: 1_440_000, pinned: true, beforeRestore: false, sameLocal: false },
          ],
        },
        {
          name: 'Hollow Knight',
          steamAppId: 367520,
          on: true,
          last: '11/12/2026 07:10',
          keep: 10,
          useGeneralKeep: true,
          steamMode: 0,
          steamOff: false,
          conflictFiles: [],
          slots: [
            { name: 'hk-0', label: 'Panteão de Hallownest (112%)', takenAt: '11/12/2026 07:10', pc: 'DESKTOP', size: 412_000, pinned: true, beforeRestore: false, sameLocal: true },
          ],
        },
        {
          name: 'Celeste',
          steamAppId: 0,
          on: false,
          last: '',
          keep: 10,
          useGeneralKeep: true,
          steamMode: 0,
          steamOff: false,
          conflictFiles: [],
          slots: [],
        },
      ],
      emus: [
        {
          name: 'DuckStation',
          on: true,
          last: '12/12/2026 05:12',
          savesDir: 'D:\\Emuladores\\DuckStation\\memcards',
          statesDir: 'D:\\Emuladores\\DuckStation\\savestates',
        },
        {
          name: 'PCSX2',
          on: false,
          last: '',
          savesDir: 'D:\\Emuladores\\PCSX2\\memcards',
          statesDir: 'D:\\Emuladores\\PCSX2\\sstates',
        },
      ],
    },
    // Torrent -> Drive (qBittorrent)
    torrent: {
      host: 'http://127.0.0.1',
      port: '8081',
      user: 'admin',
      pass: '',
      hasPass: true,
      connectedVer: 'v5.0.3',
      quotaGb: 100,
      autoResume: true,
      selHash: 'a1b2c3',
      running: true,
      quotaWaitMins: 0, // >0 mostra aviso de cota diária 750 GB do Drive
      uploadRateBps: 44_200_000,
      activeUploads: ['PS2\\Shadow of the Colossus (USA).iso'],
      filter: 0,
      search: '',
      treeModal: false,
      treeSearch: '',
      treeSelected: { 0: true, 1: false, 2: true, 3: false, 4: false },
      torrents: [
        {
          hash: 'a1b2c3',
          name: 'Biblioteca Retro Completa (PS1 / PS2 / GameCube / Saturn)',
          totalFiles: 2_480,
          totalBytes: 9_800_000_000_000,
          doneFiles: 312,
          doneBytes: 1_180_000_000_000,
          queued: 2_142,
          downloading: 22,
          uploading: 2,
          failed: 2,
          inDiskBytes: 68_400_000_000,
          configured: true,
          items: [
            { idx: 0, rel: 'PS1\\Castlevania - Symphony of the Night (USA).chd', size: 420_000_000, state: 'done', err: '' },
            { idx: 1, rel: 'PS1\\Final Fantasy VII (USA) (Disc 1).chd', size: 510_000_000, state: 'done', err: '' },
            { idx: 2, rel: 'PS2\\Shadow of the Colossus (USA).iso', size: 2_850_000_000, state: 'uploading', err: '' },
            { idx: 3, rel: 'PS2\\God of War II (USA).iso', size: 4_620_000_000, state: 'downloading', err: '' },
            { idx: 4, rel: 'GameCube\\Metroid Prime (USA).rvz', size: 1_380_000_000, state: 'queued', err: '' },
            { idx: 5, rel: 'Saturn\\Panzer Dragoon Saga (USA) (Disc 1).chd', size: 490_000_000, state: 'failed', err: 'conexão interrompida' },
          ],
        },
        {
          hash: 'd4e5f6',
          name: 'Documentários 4K Remux',
          totalFiles: 0,
          totalBytes: 1_240_000_000_000,
          doneFiles: 0,
          doneBytes: 0,
          queued: 0,
          downloading: 0,
          uploading: 0,
          failed: 0,
          inDiskBytes: 0,
          configured: false,
          items: [],
        },
      ],
      treeFiles: [
        { idx: 0, dir: 'PS1', name: 'Castlevania - Symphony of the Night.chd', size: 420_000_000 },
        { idx: 1, dir: 'PS1', name: 'Final Fantasy VII (Disc 1).chd', size: 510_000_000 },
        { idx: 2, dir: 'PS2', name: 'Shadow of the Colossus.iso', size: 2_850_000_000 },
        { idx: 3, dir: 'GameCube', name: 'Metroid Prime.rvz', size: 1_380_000_000 },
        { idx: 4, dir: 'Xbox 360', name: 'Halo 3.iso', size: 6_800_000_000 },
      ],
    },
  };

  function skippedSummary(sk) {
    const tot = (sk.excluded || 0) + (sk.links || 0) + (sk.online || 0) + (sk.inaccessible || 0);
    if (!tot) return '';
    const p = [];
    if (sk.excluded) p.push(`${sk.excluded} excluídos`);
    if (sk.links) p.push(`${sk.links} link`);
    if (sk.online) p.push(`${sk.online} só online`);
    if (sk.inaccessible) p.push(`${sk.inaccessible} sem acesso`);
    return `${tot} itens ignorados na varredura (${p.join(' · ')})`;
  }

  function renderTreeRows(dir, depth) {
    const entries = bkTreeData[dir];
    if (entries === null) {
      return `<div style="padding:6px 10px 6px ${22 + depth * 22}px;font-size:12.5px;color:var(--warn);">Não deu para abrir esta pasta</div>`;
    }
    if (!entries || entries.length === 0) {
      return `<div style="padding:6px 10px 6px ${22 + depth * 22}px;font-size:12.5px;color:var(--muted);">Pasta vazia</div>`;
    }
    return entries
      .map((e) => {
        const rel = dir ? `${dir}\\${e.name}` : e.name;
        const m = treeMark(bk.treeExcl, rel);
        const opened = Boolean(bk.treeOpenDirs[rel]);
        const padL = 8 + depth * 22;
        const chkHtml =
          m === 'on'
            ? '<span class="chk on">✓</span>'
            : m === 'part'
              ? '<span class="chk on">−</span>'
              : '<span class="chk"></span>';
        const rowHtml = `
          <div class="list-item" style="padding:5px 10px 5px ${padL}px;margin-bottom:2px;gap:8px;cursor:default;">
            ${
              e.dir
                ? `<button class="btn sm" data-bk-texp="${esc(rel)}" style="width:22px;height:22px;padding:0;border:0;background:transparent;color:var(--muted);">${opened ? '▾' : '▸'}</button>`
                : '<span style="width:22px;flex:none;"></span>'
            }
            <span data-bk-tchk="${esc(rel)}" style="cursor:pointer;display:inline-flex;">${chkHtml}</span>
            <span data-bk-trow="${esc(rel)}" data-bk-tdir="${e.dir ? '1' : '0'}" style="flex:1;min-width:0;font-size:13px;color:${m === 'off' ? 'var(--muted)' : 'var(--text)'};white-space:nowrap;overflow:hidden;text-overflow:ellipsis;cursor:pointer;" title="${esc(rel)}">${e.dir ? '📁 ' : ''}${esc(e.name)}</span>
            ${e.dir ? '' : `<span style="font-size:12px;color:var(--text2);flex:none;">${fmtBytes(e.size)}</span>`}
          </div>`;
        return rowHtml + (e.dir && opened ? renderTreeRows(rel, depth + 1) : '');
      })
      .join('');
  }

  // ==================== TELA 6: BACKUP ====================
  const screenBackup = {
    id: 'backup',
    navPage: 'Backup',
    label: '6. Backup',
    rustFile: 'src/pages/backup.rs + backup_drivefs.rs + backup_saves.rs + backup_torrent.rs + backup_tree.rs',
    states: [
      {
        id: 'state',
        label: 'Estado e progresso',
        apply: () => {
          bk.tab = 0;
          bk.selFolderId = 1;
          bk.filter = 0;
          bk.search = '';
          bk.treeOpen = false;
          bk.removalModal = null;
          bk.purgeModal = null;
          bk.progress.running = true;
          bk.progress.paused = false;
          bk.progress.checking = false;
          bk.account.loggedIn = true;
        },
      },
      {
        id: 'rules',
        label: 'Regras e agenda',
        apply: () => {
          bk.tab = 1;
          bk.selFolderId = 1;
          bk.treeOpen = false;
          bk.removalModal = null;
          bk.purgeModal = null;
        },
      },
      {
        id: 'tree',
        label: 'Árvore de exclusões',
        apply: () => {
          bk.tab = 0;
          bk.selFolderId = 1;
          bk.treeOpen = true;
          bk.treeAdding = false;
          bk.removalModal = null;
          bk.purgeModal = null;
        },
      },
      {
        id: 'drivefs',
        label: 'App do Drive (DriveFS)',
        apply: () => {
          bk.tab = 3;
          bk.dfs.selId = 1;
          bk.dfs.view = 0;
          bk.dfs.filter = 0;
          bk.dfs.search = '';
          bk.treeOpen = false;
          bk.removalModal = null;
        },
      },
      {
        id: 'saves',
        label: 'Saves de jogos',
        apply: () => {
          bk.tab = 2;
          bk.account.loggedIn = true;
          bk.saves.sel = 'game:The Witcher 3: Wild Hunt';
          bk.saves.selSlot = 'slot 1';
          bk.saves.naming = null;
          bk.saves.restoreModal = false;
          bk.saves.steamConflictModal = false;
          bk.treeOpen = false;
          bk.removalModal = null;
        },
      },
      {
        id: 'torrent',
        label: 'Torrent → Drive',
        apply: () => {
          bk.tab = 4;
          bk.account.loggedIn = true;
          bk.torrent.selHash = 'a1b2c3';
          bk.torrent.running = true;
          bk.torrent.quotaWaitMins = 0;
          bk.torrent.treeModal = false;
          bk.treeOpen = false;
          bk.removalModal = null;
        },
      },
      {
        id: 'account',
        label: 'Conta + velocidade',
        apply: () => {
          bk.tab = 5;
          bk.account.hasClient = true;
          bk.account.loggedIn = true;
          bk.account.speedRunning = false;
          bk.treeOpen = false;
          bk.removalModal = null;
        },
      },
    ],
    audit: [
      'Aba <code>Estado</code>: botões globais <code>Conferir</code> (pelo Drive) e <code>Fazer agora</code>, lista de pastas/arquivos com status (<code>Pendentes</code>, <code>Nada pendente</code>, <code>Ausente</code>, <code>Esperando resposta</code>), <code>Adicionar pasta</code>/<code>Adicionar arquivo</code>, ações <code>Atualizar lista</code>, <code>Escolher arquivos</code> e <code>Só esta pasta</code>, faixa de parada no limite de exclusão, 5 filtros clicáveis, aviso de itens ignorados, busca e rodapé ao vivo com <code>Pausar</code>/<code>Continuar</code>, taxa MB/s, ETA e erros',
      'Aba <code>Regras e agenda</code>: 5 switches pílula (<code>Enviar novo</code>, <code>Enviar mudou</code>, <code>Apagou no PC → Drive</code>, <code>Apagou no Drive → PC</code>, <code>Baixar do Drive</code>) com simulação prévia antes de ligar regra de apagar, switch <code>Perguntar antes de apagar muitos arquivos</code> + limite (Arquivos / % da pasta), 6 agendas (<code>Sempre que tiver algo novo</code> até <code>Manual</code>) com Dom–Sáb/Hora/Minuto/Dia, switch <code>Ignorar build/cache</code>, padrões glob + <code>Voltar ao padrão</code> e <code>Tirar do backup</code>',
      'Modal <code>backup_tree.rs</code>: árvore hierárquica de seleção com checkboxes de 3 estados (marcado / parcial / desmarcado), pasta vazia, pasta sem acesso, contagem <code>N itens desmarcados</code> e prompt <code>Quer apagar do Drive o que já está lá?</code>',
      'Aba <code>Saves</code> (<code>backup_saves.rs</code>): <code>Geral</code>, <code>Jogos de PC</code> e <code>Emuladores</code>, switch por jogo/emulador, <code>Fazer backup agora</code>, stepper de slots no Drive + switch <code>Usar o geral</code>, modo <code>Nuvem da Steam</code> + alerta de conflito, lista de slots com tags (<code>Fixado</code>/<code>Antes de restaurar</code>/<code>Igual a este PC</code>) e ações <code>Restaurar</code>, <code>Baixar</code>, <code>Dar nome</code>, <code>Fixar</code>/<code>Desafixar</code>',
      'Aba <code>App do Drive</code> (<code>backup_drivefs.rs</code>): monitor somente-leitura de <code>Computadores → Meu computador</code> cruzado com disco local, <code>% na nuvem</code>, 4 cartões filtro, alternância <code>Subpastas</code>/<code>Arquivos</code> (clicar na subpasta filtra arquivos) e busca',
      'Aba <code>Torrent</code> (<code>backup_torrent.rs</code>): conexão WebUI do qBittorrent (host, porta, usuário, senha, <code>Testar conexão</code>), cota local em GB, switch <code>Retomar sozinho se o PC reiniciar</code>, limite diário 750 GB do Drive, uploads ativos, 6 filtros de estado, <code>Tentar falhas</code> e modal virtualizado <code>Selecionar arquivos…</code>',
      'Aba <code>Conta</code>: link Google Cloud Console, <code>Importar cliente</code>, <code>Entrar</code>, <code>Sair da conta</code>, cartão <code>Avançado</code> (threads 1–16, pedaço 4–256 MB, limite MB/s) e <code>Teste de velocidade de upload</code> em memória com recomendação e botão <code>Aplicar recomendação</code>',
    ],
    render() {
      const ownLayout = bk.tab === 2 || bk.tab === 3 || bk.tab === 4;
      const folder = bk.folders.find((f) => f.id === bk.selFolderId) || bk.folders[0];
      const anyModalOpen = bk.treeOpen || Boolean(bk.removalModal) || Boolean(bk.purgeModal);
      const primaryInHeader = (bk.tab === 0 || bk.tab === 1) && !anyModalOpen;

      const folderListHtml = `
        <div class="card pane-scroll" style="padding:12px;">
          <div style="font-size:12px;font-weight:600;color:var(--muted);padding:0 4px 8px;flex:none;">Pastas e arquivos (${bk.folders.length})</div>
          <div class="pane-body">
            ${bk.folders
              .map((f) => {
                const active = f.id === folder?.id;
                let note = 'Nada pendente';
                let col = 'var(--ok)';
                if (f.absent) {
                  note = f.isFile ? 'Arquivo ou disco ausente' : 'Pasta ou disco ausente';
                  col = 'var(--warn)';
                } else if (f.held > 0) {
                  note = 'Esperando a sua resposta';
                  col = 'var(--warn)';
                } else if (!f.scanned) {
                  note = 'Ainda não conferida';
                  col = 'var(--muted)';
                } else if (f.pending > 0) {
                  note = `Pendentes: ${f.pending}`;
                  col = 'var(--accent)';
                }
                const sub = f.isFile ? `Arquivo · ${note}` : note;
                return `
                  <div class="list-item ${active ? 'active' : ''}" data-bk-folder="${f.id}" style="flex-direction:column;align-items:stretch;gap:2px;" title="${esc(f.root)}">
                    <div style="font-size:13.5px;font-weight:500;color:var(--text);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(f.name)}</div>
                    <div style="font-size:11.5px;color:${col};">${esc(sub)}</div>
                  </div>`;
              })
              .join('')}
          </div>
          <div style="display:flex;flex-direction:column;gap:6px;padding-top:10px;border-top:1px solid var(--line);flex:none;">
            <button class="btn sm" id="bk-add-folder" style="width:100%;">+ Adicionar pasta</button>
            <button class="btn sm" id="bk-add-file" style="width:100%;">+ Adicionar arquivo</button>
          </div>
        </div>`;

      let tabBody = '';

      // TAB 0 — ESTADO
      if (bk.tab === 0 && folder) {
        const counts = [folder.both + folder.localOnly + folder.remoteOnly + folder.pending, folder.both, folder.localOnly, folder.remoteOnly, folder.pending];
        const cols = ['var(--text)', 'var(--ok)', 'var(--violet)', 'var(--warn)', 'var(--accent)'];
        const q = fold(bk.search).trim();
        const statusKey = [null, 'both', 'local', 'remote', 'pending'][bk.filter];
        const items = folder.items.filter((it) => (!statusKey || it.status === statusKey) && (!q || fold(it.rel).includes(q)));
        const skText = skippedSummary(folder.skipped);

        tabBody = `
          <div class="master-detail" style="min-height:330px;">
            ${folderListHtml}
            <div class="card pane-scroll" style="padding:14px 16px;gap:10px;">
              <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;flex:none;">
                <span style="font-size:12.5px;color:var(--text2);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;max-width:100%;" title="${esc(folder.root)}">${esc(folder.root)}</span>
                <div style="display:flex;gap:6px;flex-wrap:wrap;">
                  <button class="btn sm" id="bk-rescan">Atualizar lista</button>
                  ${!folder.isFile ? `<button class="btn sm" id="bk-open-tree" ${folder.absent ? 'disabled' : ''}>Escolher arquivos</button>` : ''}
                  <button class="btn sm" id="bk-run-one" ${folder.absent ? 'disabled' : ''}>${folder.isFile ? 'Só este arquivo' : 'Só esta pasta'}</button>
                </div>
              </div>

              ${
                folder.held > 0
                  ? `<div class="warn-banner" style="margin:0;justify-content:space-between;flex:none;">
                      <span><strong>${folder.held} arquivos</strong> esperam a sua resposta para serem apagados (limite da rodada).</span>
                      <button class="btn sm warn" id="bk-view-held">Ver</button>
                    </div>`
                  : ''
              }

              <div style="display:flex;flex-wrap:wrap;gap:8px;flex:none;">
                ${BK_FILTERS.map((lbl, i) => {
                  const on = bk.filter === i;
                  return `
                    <div data-bk-flt="${i}" style="flex:1 1 105px;cursor:pointer;background:${on ? 'var(--card2)' : 'var(--bg)'};border:1px solid ${on ? 'var(--accent-bd)' : 'var(--border)'};border-radius:10px;padding:8px 8px;text-align:center;">
                      <div style="font-size:17px;font-weight:600;color:${counts[i] > 0 ? cols[i] : 'var(--text)'};font-variant-numeric:tabular-nums;">${counts[i].toLocaleString('pt-BR')}</div>
                      <div style="font-size:11.5px;color:${on ? 'var(--text)' : 'var(--muted)'};margin-top:2px;">${lbl}</div>
                    </div>`;
                }).join('')}
              </div>

              ${skText ? `<div style="font-size:12px;color:var(--warn);flex:none;">● ${esc(skText)}</div>` : ''}

              <div class="search-box" style="height:34px;flex:none;">
                <span style="color:var(--muted);">⌕</span>
                <input id="bk-search" type="text" value="${esc(bk.search)}" placeholder="Procurar arquivo…">
              </div>

              <div class="pane-body">
                ${
                  folder.absent
                    ? '<div style="padding:18px 8px;color:var(--muted);font-size:13.5px;">A pasta ou o disco não está aqui. Nada é feito com ela até voltar.</div>'
                    : items.length === 0
                      ? '<div style="padding:18px 8px;color:var(--muted);font-size:13.5px;">Nenhum arquivo neste filtro.</div>'
                      : items
                          .map((it) => {
                            const stMap = {
                              both: ['No PC e no Drive', 'ok'],
                              local: ['Só no PC', 'violet'],
                              remote: ['Só no Drive', 'warn'],
                              pending: ['Pendente', 'cyan'],
                            }[it.status];
                            return `
                              <div class="list-item" style="padding:7px 10px;cursor:default;">
                                <span style="flex:1;min-width:0;font-size:13px;color:var(--text);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;" title="${esc(it.rel)}">${esc(it.rel)}</span>
                                <span style="font-size:12px;color:var(--text2);flex:none;min-width:70px;text-align:right;">${fmtBytes(it.size)}</span>
                                <span class="badge ${stMap[1]}" style="height:20px;font-size:11px;flex:none;">${stMap[0]}</span>
                              </div>`;
                          })
                          .join('')
                }
              </div>
            </div>
          </div>`;
      }

      // TAB 1 — REGRAS E AGENDA
      else if (bk.tab === 1 && folder) {
        const ru = folder.rules;
        const exclCount = folder.exclAnchored.length;
        const exclText = exclCount === 0 ? 'Tudo marcado' : exclCount === 1 ? '1 item desmarcado' : `${exclCount} itens desmarcados`;
        tabBody = `
          <div class="master-detail" style="min-height:330px;">
            ${folderListHtml}
            <div class="card pane-scroll" style="padding:16px 18px;">
              <div class="pane-body" style="display:flex;flex-direction:column;gap:14px;">
                <div style="font-size:12.5px;color:var(--text2);">${esc(folder.root)}</div>

                <div>
                  <h3 class="card-title" style="margin-bottom:8px;">O que fazer</h3>
                  <div style="display:flex;flex-direction:column;gap:6px;">
                    ${[
                      ['new', 'Enviar o que é novo no PC', ru.new],
                      ['changed', 'Enviar o que mudou no PC', ru.changed],
                      ['delRemote', 'Apagou no PC: apagar também no Drive', ru.delRemote],
                      ['delLocal', 'Apagou no Drive: apagar também no PC', ru.delLocal],
                      ['download', 'Baixar o que só está no Drive ou mudou lá', ru.download],
                    ]
                      .map(
                        ([k, lbl, on]) => `
                      <div class="switch-tile ${on ? 'on' : ''}" data-bk-rule="${k}" style="padding:8px 12px;">
                        <span style="font-size:13px;color:var(--text);">${lbl}</span>
                        <div class="switch ${on ? 'on' : ''}"></div>
                      </div>`
                      )
                      .join('')}
                  </div>
                  <div style="font-size:12px;color:var(--muted);margin-top:6px;">O que é apagado vai para a lixeira do Drive ou do Windows.</div>
                </div>

                <div style="border-top:1px solid var(--line);padding-top:12px;">
                  <div class="switch-tile ${bk.askLimit ? 'on' : ''}" id="bk-ask-limit" style="padding:9px 12px;">
                    <div>
                      <div class="st-title">Perguntar antes de apagar muitos arquivos</div>
                      <div class="st-sub">Proteção global contra exclusões acidentais em massa</div>
                    </div>
                    <div class="switch ${bk.askLimit ? 'on' : ''}"></div>
                  </div>
                  ${
                    bk.askLimit
                      ? `<div style="display:flex;gap:16px;flex-wrap:wrap;align-items:flex-end;margin-top:10px;">
                          <div>
                            <div style="font-size:11.5px;color:var(--muted);margin-bottom:4px;">Mais que (arquivos)</div>
                            <div class="stepper"><button data-bk-lim="files:-10">−</button><span class="val">${bk.limitFiles}</span><button data-bk-lim="files:10">+</button></div>
                          </div>
                          <div>
                            <div style="font-size:11.5px;color:var(--muted);margin-bottom:4px;">Ou % da pasta</div>
                            <div class="stepper"><button data-bk-lim="pct:-5">−</button><span class="val">${bk.limitPct}%</span><button data-bk-lim="pct:5">+</button></div>
                          </div>
                          <span style="font-size:12px;color:var(--muted);padding-bottom:6px;">0 desliga essa parte. Vale para todas as pastas.</span>
                        </div>`
                      : '<div class="warn-banner" style="margin-top:8px;">Sem limite: a próxima rodada manda o apagado direto para a lixeira. Vale para todas as pastas.</div>'
                  }
                </div>

                <div style="border-top:1px solid var(--line);padding-top:12px;">
                  <h3 class="card-title" style="margin-bottom:8px;">Quando enviar</h3>
                  <div class="tabs">
                    ${BK_KINDS.map((lbl, idx) => `<button class="tab-btn ${folder.schedKind === idx ? 'active' : ''}" data-bk-sched="${idx}">${lbl}</button>`).join('')}
                  </div>
                  ${
                    folder.schedKind === 3
                      ? `<div style="display:flex;gap:6px;flex-wrap:wrap;margin-top:10px;">
                          ${DAYS.map((d, di) => `<button class="state-chip ${(folder.schedDays & (1 << di)) !== 0 ? 'active' : ''}" data-bk-day="${di}" style="padding:6px 11px;border-radius:8px;">${d}</button>`).join('')}
                        </div>`
                      : ''
                  }
                  ${
                    folder.schedKind === 1
                      ? `<div style="margin-top:10px;">
                          <div style="font-size:11.5px;color:var(--muted);margin-bottom:4px;">A cada (horas)</div>
                          <div class="stepper"><button data-bk-st="schedHours:-1">−</button><span class="val">${folder.schedHours} h</span><button data-bk-st="schedHours:1">+</button></div>
                        </div>`
                      : folder.schedKind >= 2 && folder.schedKind <= 4
                        ? `<div style="display:flex;gap:14px;flex-wrap:wrap;margin-top:10px;">
                            ${
                              folder.schedKind === 4
                                ? `<div><div style="font-size:11.5px;color:var(--muted);margin-bottom:4px;">Dia</div><div class="stepper"><button data-bk-st="schedDay:-1">−</button><span class="val">${folder.schedDay}</span><button data-bk-st="schedDay:1">+</button></div></div>`
                                : ''
                            }
                            <div><div style="font-size:11.5px;color:var(--muted);margin-bottom:4px;">Hora</div><div class="stepper"><button data-bk-st="schedHour:-1">−</button><span class="val">${String(folder.schedHour).padStart(2, '0')}</span><button data-bk-st="schedHour:1">+</button></div></div>
                            <div><div style="font-size:11.5px;color:var(--muted);margin-bottom:4px;">Minuto</div><div class="stepper"><button data-bk-st="schedMin:-5">−</button><span class="val">${String(folder.schedMin).padStart(2, '0')}</span><button data-bk-st="schedMin:5">+</button></div></div>
                          </div>`
                        : ''
                  }
                  <div style="font-size:12.5px;color:var(--text2);margin-top:8px;">${esc(folder.nextText)}</div>
                </div>

                ${
                  !folder.isFile
                    ? `<div style="border-top:1px solid var(--line);padding-top:12px;display:flex;flex-direction:column;gap:10px;">
                        <h3 class="card-title">Não enviar</h3>
                        <div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap;">
                          <button class="btn sm" id="bk-open-tree2" ${folder.absent ? 'disabled' : ''}>Escolher arquivos e pastas</button>
                          <span style="font-size:12.5px;color:var(--text2);">${exclText}</span>
                        </div>
                        <div class="switch-tile ${folder.ignoreBuild ? 'on' : ''}" id="bk-ign-build" style="padding:9px 12px;">
                          <div>
                            <div class="st-title">Ignorar pastas de build, dependências e cache</div>
                            <div class="st-sub">node_modules, target, build, dist, .venv, __pycache__, .gradle e artefatos</div>
                          </div>
                          <div class="switch ${folder.ignoreBuild ? 'on' : ''}"></div>
                        </div>
                        <div>
                          <div style="font-size:12px;color:var(--muted);margin-bottom:6px;">Nomes de arquivo ou pasta (* e ? valem qualquer coisa):</div>
                          <div style="display:flex;flex-wrap:wrap;gap:6px;margin-bottom:8px;">
                            ${folder.patterns
                              .map(
                                (p, i) => `<span class="badge" style="gap:6px;padding-right:6px;">${esc(p)} <button data-bk-rm-pat="${i}" style="border:0;background:transparent;color:var(--muted);cursor:pointer;padding:0 2px;">✕</button></span>`
                              )
                              .join('')}
                          </div>
                          <div style="display:flex;gap:8px;flex-wrap:wrap;">
                            <div class="search-box" style="flex:1;min-width:190px;max-width:280px;height:34px;">
                              <input id="bk-pat-in" type="text" value="${esc(bk.newPattern)}" placeholder="Ex.: node_modules ou *.iso">
                            </div>
                            <button class="btn sm" id="bk-pat-add">Adicionar</button>
                            <button class="btn sm" id="bk-pat-def">Voltar ao padrão</button>
                          </div>
                        </div>
                      </div>`
                    : ''
                }
              </div>
              <div style="display:flex;justify-content:flex-start;border-top:1px solid var(--line);padding-top:10px;margin-top:8px;flex:none;">
                <button class="btn sm danger" id="bk-remove-folder">Tirar do backup</button>
              </div>
            </div>
          </div>`;
      }

      // TAB 2 — SAVES DE JOGOS (backup_saves.rs)
      else if (bk.tab === 2) {
        const sv = bk.saves;
        const isGen = sv.sel === 'general';
        const curGame = sv.sel.startsWith('game:') ? sv.games.find((g) => `game:${g.name}` === sv.sel) : null;
        const curEmu = sv.sel.startsWith('emu:') ? sv.emus.find((e) => `emu:${e.name}` === sv.sel) : null;
        const steamOpts = ['Igual ao geral', 'Junto com a nuvem da Steam', 'Só o backup do Prisma'];

        let rightHtml = '';
        if (isGen) {
          rightHtml = `
            <div style="display:flex;flex-direction:column;gap:14px;">
              <h3 class="card-title">Geral (Saves no Drive)</h3>
              <div>
                <div style="font-size:12px;color:var(--muted);margin-bottom:5px;">Slots por jogo no Drive</div>
                <div class="stepper"><button data-sv-gen-keep="-1">−</button><span class="val">${sv.generalKeep}</span><button data-sv-gen-keep="1">+</button></div>
                <div style="font-size:12px;color:var(--muted);margin-top:5px;">Vale em todos os PCs. Cada jogo pode ter o próprio número.</div>
              </div>
              <div>
                <div style="font-size:12px;color:var(--muted);margin-bottom:5px;">Nuvem da Steam</div>
                <select class="select" id="sv-gen-steam" style="max-width:300px;">
                  <option value="0" ${sv.generalSteamMode === 0 ? 'selected' : ''}>Junto com a nuvem da Steam</option>
                  <option value="1" ${sv.generalSteamMode === 1 ? 'selected' : ''}>Só o backup do Prisma</option>
                </select>
                <div style="font-size:12px;color:var(--muted);margin-top:6px;">
                  ${sv.generalSteamMode === 0 ? 'A Steam sincroniza entre os PCs e o Prisma só guarda os backups. Restaurar desliga a nuvem do jogo até a Steam fechar.' : 'A nuvem da Steam dos jogos com backup fica desligada, e o Prisma sincroniza o save antes de o jogo abrir.'}
                </div>
              </div>
            </div>`;
        } else if (curGame) {
          const markedSlot = curGame.slots.find((s) => s.name === sv.selSlot) || null;
          rightHtml = `
            <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;flex:none;">
              <div style="min-width:0;">
                <h3 class="card-title" style="white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(curGame.name)}</h3>
                <div style="font-size:12px;color:var(--muted);margin-top:2px;">${curGame.last ? `Último backup neste PC: ${curGame.last}` : 'Ainda sem backup neste PC'}</div>
              </div>
              <button class="btn sm primary" id="sv-backup-now">Fazer backup agora</button>
            </div>

            <div class="switch-tile ${curGame.on ? 'on' : ''}" id="sv-game-on" style="padding:9px 12px;flex:none;">
              <span style="font-size:13px;color:var(--text);">Fazer backup dos saves deste jogo</span>
              <div class="switch ${curGame.on ? 'on' : ''}"></div>
            </div>

            ${
              curGame.conflictFiles.length > 0
                ? `<div class="warn-banner" style="margin:0;justify-content:space-between;flex:none;">
                    <span><strong>Conflito da nuvem da Steam:</strong> ${curGame.conflictFiles.length} arquivos podem ser restaurados pela Steam ao abrir.</span>
                    <button class="btn sm warn" id="sv-open-conflict">Resolver</button>
                  </div>`
                : ''
            }

            <div class="grid-2" style="gap:12px;flex:none;">
              <div style="background:var(--bg);border:1px solid var(--border);border-radius:10px;padding:10px 12px;">
                <div style="font-size:12px;color:var(--muted);margin-bottom:6px;">Slots no Drive</div>
                <div style="display:flex;align-items:center;gap:12px;flex-wrap:wrap;">
                  <div class="stepper"><button data-sv-gkeep="-1">−</button><span class="val">${curGame.useGeneralKeep ? sv.generalKeep : curGame.keep}</span><button data-sv-gkeep="1">+</button></div>
                  <div class="switch-wrap" id="sv-use-gen" style="font-size:12.5px;">
                    <div class="switch ${curGame.useGeneralKeep ? 'on' : ''}"></div>
                    <span>Usar o geral (${sv.generalKeep})</span>
                  </div>
                </div>
              </div>

              ${
                curGame.steamAppId
                  ? `<div style="background:var(--bg);border:1px solid var(--border);border-radius:10px;padding:10px 12px;">
                      <div style="font-size:12px;color:var(--muted);margin-bottom:6px;">Nuvem da Steam (AppID ${curGame.steamAppId})</div>
                      <select class="select" id="sv-game-steam" style="height:32px;font-size:12.5px;">
                        ${steamOpts.map((lbl, idx) => `<option value="${idx}" ${curGame.steamMode === idx ? 'selected' : ''}>${lbl}</option>`).join('')}
                      </select>
                      <div style="font-size:11.5px;color:var(--muted);margin-top:5px;">
                        ${curGame.steamMode === 2 ? 'Com o backup ligado, a nuvem da Steam deste jogo fica desligada.' : 'A Steam continua sincronizando. Para restaurar, feche a Steam.'}
                      </div>
                    </div>`
                  : `<div style="background:var(--bg);border:1px solid var(--border);border-radius:10px;padding:10px 12px;color:var(--muted);font-size:12px;">Jogo fora da Steam — sincronização gerenciada diretamente pelo Prisma no Google Drive.</div>`
              }
            </div>

            <div style="display:flex;align-items:center;justify-content:space-between;flex:none;">
              <span style="font-size:13.5px;font-weight:600;color:var(--text);">Backups no Drive (${curGame.slots.length})</span>
              <button class="btn sm" id="sv-reload-slots">Atualizar lista</button>
            </div>

            <div class="pane-body">
              ${
                curGame.slots.length === 0
                  ? '<div style="padding:18px 8px;color:var(--muted);font-size:13px;">Nenhum backup deste jogo no Drive ainda.</div>'
                  : curGame.slots
                      .map((s) => {
                        const sel = sv.selSlot === s.name;
                        const tags = [];
                        if (s.pinned) tags.push('<span class="badge cyan" style="height:19px;font-size:10.5px;">Fixado</span>');
                        if (s.beforeRestore) tags.push('<span class="badge warn" style="height:19px;font-size:10.5px;">Antes de restaurar</span>');
                        if (s.sameLocal) tags.push('<span class="badge ok" style="height:19px;font-size:10.5px;">Igual a este PC</span>');
                        return `
                          <div class="list-item ${sel ? 'active' : ''}" data-sv-slot="${esc(s.name)}" style="padding:9px 11px;">
                            <div style="flex:1;min-width:0;">
                              <div style="font-size:13.5px;font-weight:500;color:var(--text);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(s.label || s.takenAt)}</div>
                              <div style="font-size:11.5px;color:var(--muted);margin-top:2px;">${s.label ? `${esc(s.takenAt)} · ` : ''}${esc(s.pc)} · ${fmtBytes(s.size)}</div>
                            </div>
                            <div style="display:flex;gap:5px;flex-wrap:wrap;justify-content:flex-end;">${tags.join('')}</div>
                          </div>`;
                      })
                      .join('')
              }
            </div>

            <div style="border-top:1px solid var(--line);padding-top:10px;flex:none;">
              ${
                sv.naming !== null && markedSlot
                  ? `<div style="display:flex;gap:8px;align-items:center;flex-wrap:wrap;">
                      <div class="search-box" style="flex:1;min-width:200px;height:34px;">
                        <input id="sv-name-in" type="text" value="${esc(sv.naming)}" placeholder="Nome deste backup (vazio tira o nome)">
                      </div>
                      <button class="btn sm ok" id="sv-name-ok">Salvar nome</button>
                      <button class="btn sm" id="sv-name-no">Cancelar</button>
                    </div>`
                  : `<div style="display:flex;gap:8px;flex-wrap:wrap;">
                      <button class="btn sm ok" id="sv-act-restore" ${markedSlot ? '' : 'disabled'}>Restaurar</button>
                      <button class="btn sm" id="sv-act-dl" ${markedSlot ? '' : 'disabled'}>Baixar</button>
                      <button class="btn sm" id="sv-act-rename" ${markedSlot ? '' : 'disabled'}>Dar nome</button>
                      <button class="btn sm" id="sv-act-pin" ${markedSlot ? '' : 'disabled'} title="Backup fixo nunca é apagado e não conta no número de slots.">${markedSlot?.pinned ? 'Desafixar' : 'Fixar'}</button>
                    </div>`
              }
            </div>`;
        } else if (curEmu) {
          rightHtml = `
            <div style="display:flex;flex-direction:column;gap:12px;">
              <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;">
                <div>
                  <h3 class="card-title">${esc(curEmu.name)}</h3>
                  <div style="font-size:12px;color:var(--muted);margin-top:2px;">${curEmu.last ? `Último backup neste PC: ${curEmu.last}` : 'Ainda sem backup neste PC'}</div>
                </div>
                <button class="btn sm primary" id="sv-emu-now">Fazer backup agora</button>
              </div>
              <div class="switch-tile ${curEmu.on ? 'on' : ''}" id="sv-emu-on" style="padding:9px 12px;">
                <span style="font-size:13px;color:var(--text);">Fazer backup dos saves deste emulador</span>
                <div class="switch ${curEmu.on ? 'on' : ''}"></div>
              </div>
              <div>
                <div style="font-size:12px;color:var(--muted);margin-bottom:4px;">Pasta dos saves</div>
                <div class="code-line">${esc(curEmu.savesDir)}</div>
              </div>
              <div>
                <div style="font-size:12px;color:var(--muted);margin-bottom:4px;">Pasta dos save states</div>
                <div class="code-line">${esc(curEmu.statesDir)}</div>
              </div>
              <div style="font-size:12.5px;color:var(--muted);">Emuladores não têm slots: sobe o que é novo ou mais novo que o do Drive, e o arquivo de lá é substituído.</div>
            </div>`;
        }

        tabBody = `
          <div class="master-detail" style="min-height:420px;">
            <div class="card pane-scroll" style="padding:12px;">
              <div class="pane-body">
                <div class="list-item ${isGen ? 'active' : ''}" data-sv-pick="general" style="font-weight:600;">Geral</div>
                <div style="font-size:11px;font-weight:600;color:var(--muted);text-transform:uppercase;letter-spacing:0.04em;padding:10px 8px 4px;">Jogos de PC</div>
                ${sv.games
                  .map(
                    (g) => `
                  <div class="list-item ${sv.sel === `game:${g.name}` ? 'active' : ''}" data-sv-pick="game:${esc(g.name)}" style="flex-direction:column;align-items:stretch;gap:2px;">
                    <div style="font-size:13px;font-weight:500;color:var(--text);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(g.name)}</div>
                    <div style="font-size:11.5px;color:${g.on ? 'var(--ok)' : 'var(--muted)'};">${g.on ? 'Ligado' : 'Desligado'} · ${g.last || 'sem backup'}</div>
                  </div>`
                  )
                  .join('')}
                <div style="font-size:11px;font-weight:600;color:var(--muted);text-transform:uppercase;letter-spacing:0.04em;padding:10px 8px 4px;">Emuladores</div>
                ${sv.emus
                  .map(
                    (e) => `
                  <div class="list-item ${sv.sel === `emu:${e.name}` ? 'active' : ''}" data-sv-pick="emu:${esc(e.name)}" style="flex-direction:column;align-items:stretch;gap:2px;">
                    <div style="font-size:13px;font-weight:500;color:var(--text);">${esc(e.name)}</div>
                    <div style="font-size:11.5px;color:${e.on ? 'var(--ok)' : 'var(--muted)'};">${e.on ? 'Ligado' : 'Desligado'} · ${e.last || 'sem backup'}</div>
                  </div>`
                  )
                  .join('')}
              </div>
            </div>
            <div class="card pane-scroll" style="padding:16px 18px;gap:12px;">
              ${rightHtml}
            </div>
          </div>`;
      }

      // TAB 3 — APP DO DRIVE (DriveFS)
      else if (bk.tab === 3) {
        const dfs = bk.dfs;
        const cur = dfs.folders.find((f) => f.id === dfs.selId) || dfs.folders[0];
        const totalLocalF = cur.syncedFiles + cur.pendingFiles;
        const totalLocalB = cur.syncedBytes + cur.pendingBytes;
        const pct = totalLocalB > 0 ? (cur.syncedBytes / totalLocalB) * 100 : cur.absent ? 0 : 100;
        const q = fold(dfs.search).trim();
        const subRows = cur.subfolders.filter((s) => {
          const okF = dfs.filter === 0 || (dfs.filter === 1 && s.synced > 0) || (dfs.filter === 2 && s.pending > 0) || (dfs.filter === 3 && s.cloud > 0);
          return okF && (!q || fold(s.name).includes(q));
        });
        const fileRows = cur.items.filter((it) => {
          const okF = dfs.filter === 0 || (dfs.filter === 1 && it.status === 'synced') || (dfs.filter === 2 && it.status === 'pending') || (dfs.filter === 3 && it.status === 'cloud');
          return okF && (!q || fold(it.rel).includes(q));
        });

        tabBody = `
          <div class="master-detail" style="min-height:420px;">
            <div class="card pane-scroll" style="padding:12px;">
              <div style="font-size:12px;font-weight:600;color:var(--muted);padding:0 4px 8px;flex:none;">Google Drive para computador</div>
              <div class="pane-body">
                ${dfs.folders
                  .map((f) => {
                    const fLocB = f.syncedBytes + f.pendingBytes;
                    const fp = fLocB > 0 ? (f.syncedBytes / fLocB) * 100 : f.absent ? 0 : 100;
                    const note = f.absent ? 'Pasta ou disco ausente' : f.pendingFiles > 0 ? `${fmtPct(fp)} · Pendentes: ${f.pendingFiles}` : `${fmtPct(fp)} · Na nuvem`;
                    return `
                      <div class="list-item ${f.id === cur.id ? 'active' : ''}" data-dfs-f="${f.id}" style="flex-direction:column;align-items:stretch;gap:4px;">
                        <div style="font-size:13.5px;font-weight:500;color:var(--text);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(f.name)}</div>
                        <div style="font-size:11.5px;color:${f.absent ? 'var(--warn)' : f.pendingFiles ? 'var(--accent)' : 'var(--text2)'};">${esc(note)}</div>
                        <div class="bar-track" style="height:5px;"><div class="bar-fill" style="width:${f.absent ? 0 : fp.toFixed(1)}%;"></div></div>
                      </div>`;
                  })
                  .join('')}
              </div>
              <button class="btn sm" id="dfs-reload" style="width:100%;margin-top:8px;flex:none;">Atualizar</button>
            </div>

            <div class="card pane-scroll" style="padding:16px 18px;gap:10px;">
              <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;flex:none;">
                <span style="font-size:12.5px;color:var(--text2);">${esc(cur.root)}</span>
                <span class="badge ${cur.absent ? 'warn' : 'cyan'}">${cur.absent ? 'Pasta ou disco ausente' : `${fmtPct(pct)} na nuvem`}</span>
              </div>
              <div style="font-size:12.5px;color:var(--text2);flex:none;">
                ${cur.absent ? `${cur.cloudOnlyFiles} arquivos só na nuvem (${fmtBytes(cur.cloudOnlyBytes)})` : `${cur.syncedFiles} de ${totalLocalF} arquivos · ${fmtBytes(cur.syncedBytes)} de ${fmtBytes(totalLocalB)}`}
              </div>
              <div class="bar-track" style="height:8px;flex:none;"><div class="bar-fill" style="width:${cur.absent ? 0 : pct.toFixed(1)}%;"></div></div>
              ${cur.skipped ? `<div style="font-size:12px;color:var(--muted);flex:none;">${esc(cur.skipped)}</div>` : ''}

              <div style="display:flex;flex-wrap:wrap;gap:8px;flex:none;">
                ${[
                  [totalLocalF + cur.cloudOnlyFiles, totalLocalB + cur.cloudOnlyBytes, 'var(--text)'],
                  [cur.syncedFiles, cur.syncedBytes, 'var(--ok)'],
                  [cur.pendingFiles, cur.pendingBytes, 'var(--accent)'],
                  [cur.cloudOnlyFiles, cur.cloudOnlyBytes, 'var(--violet)'],
                ]
                  .map(([cnt, sz, col], idx) => {
                    const on = dfs.filter === idx;
                    return `
                      <div data-dfs-flt="${idx}" style="flex:1 1 118px;cursor:pointer;background:${on ? 'var(--card2)' : 'var(--bg)'};border:1px solid ${on ? 'var(--accent-bd)' : 'var(--border)'};border-radius:10px;padding:8px;text-align:center;">
                        <div style="font-size:17px;font-weight:600;color:${cnt > 0 ? col : 'var(--text)'};">${cnt}</div>
                        <div style="font-size:11.5px;color:${on ? 'var(--text)' : 'var(--muted)'};margin-top:1px;">${DFS_FILTERS[idx]}</div>
                        <div style="font-size:11px;color:var(--muted);margin-top:2px;">${fmtBytes(sz)}</div>
                      </div>`;
                  })
                  .join('')}
              </div>

              <div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap;flex:none;">
                <div class="tabs">
                  <button class="tab-btn ${dfs.view === 0 ? 'active' : ''}" data-dfs-view="0">Subpastas</button>
                  <button class="tab-btn ${dfs.view === 1 ? 'active' : ''}" data-dfs-view="1">Arquivos</button>
                </div>
                <div class="search-box" style="flex:1;min-width:190px;height:34px;">
                  <span style="color:var(--muted);">⌕</span>
                  <input id="dfs-search" type="text" value="${esc(dfs.search)}" placeholder="Procurar arquivo ou subpasta…">
                </div>
              </div>

              <div class="pane-body">
                ${
                  dfs.view === 0
                    ? subRows.length === 0
                      ? '<div style="padding:18px 8px;color:var(--muted);font-size:13px;">Nenhuma subpasta neste filtro.</div>'
                      : subRows
                          .map(
                            (s) => `
                        <div class="list-item" data-dfs-sub="${esc(s.name)}" style="padding:8px 10px;">
                          <div style="flex:1;min-width:0;">
                            <div style="font-size:13px;font-weight:500;color:var(--text);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(s.name)}</div>
                            <div style="font-size:11.5px;color:var(--muted);margin-top:2px;">${s.synced} de ${s.synced + s.pending} arquivos · ${s.pending} pendentes · ${s.cloud} só na nuvem</div>
                          </div>
                          <div style="width:160px;flex:none;">
                            <div style="display:flex;justify-content:space-between;font-size:11.5px;margin-bottom:4px;">
                              <span style="color:var(--text2);">${fmtBytes(s.localBytes)}</span>
                              <span style="color:${s.pending === 0 ? 'var(--ok)' : 'var(--text)'};font-weight:600;">${fmtPct(s.pct)}</span>
                            </div>
                            <div class="bar-track" style="height:5px;"><div class="bar-fill" style="width:${s.pct.toFixed(1)}%;"></div></div>
                          </div>
                        </div>`
                          )
                          .join('')
                    : fileRows.length === 0
                      ? '<div style="padding:18px 8px;color:var(--muted);font-size:13px;">Nenhum arquivo aqui.</div>'
                      : fileRows
                          .map((it) => {
                            const m = { synced: ['Na nuvem', ''], pending: ['Pendente', 'cyan'], cloud: ['Só na nuvem', 'warn'] }[it.status];
                            return `
                              <div class="list-item" style="padding:7px 10px;cursor:default;">
                                <span style="flex:1;min-width:0;font-size:13px;color:var(--text);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;" title="${esc(it.rel)}">${esc(it.rel)}</span>
                                <span style="font-size:12px;color:var(--text2);flex:none;">${fmtBytes(it.size)}</span>
                                <span class="badge ${m[1]}" style="height:20px;font-size:11px;flex:none;">${m[0]}</span>
                              </div>`;
                          })
                          .join('')
                }
              </div>
            </div>
          </div>`;
      }

      // TAB 4 — TORRENT -> DRIVE (backup_torrent.rs)
      else if (bk.tab === 4) {
        const tr = bk.torrent;
        const job = tr.torrents.find((t) => t.hash === tr.selHash) || tr.torrents[0];
        const pct = job.totalBytes > 0 ? Math.min(100, (job.doneBytes / job.totalBytes) * 100) : 0;
        const quotaBytes = tr.quotaGb * 1024 ** 3;
        const diskPct = quotaBytes > 0 ? Math.min(100, (job.inDiskBytes / quotaBytes) * 100) : 0;
        const stKey = [null, 'queued', 'downloading', 'uploading', 'done', 'failed'][tr.filter];
        const q = fold(tr.search).trim();
        const items = job.items.filter((it) => (!stKey || it.state === stKey) && (!q || fold(it.rel).includes(q)));

        tabBody = `
          <div class="card" style="display:flex;flex-direction:column;gap:10px;flex:none;padding:12px 16px;">
            <div style="display:flex;flex-wrap:wrap;gap:8px;align-items:center;">
              <div class="search-box" style="flex:2 1 160px;height:34px;"><input id="bkt-host" type="text" value="${esc(tr.host)}" placeholder="http://127.0.0.1"></div>
              <div class="search-box" style="flex:0 1 84px;height:34px;"><input id="bkt-port" type="text" value="${esc(tr.port)}" placeholder="8080"></div>
              <div class="search-box" style="flex:1 1 115px;height:34px;"><input id="bkt-user" type="text" value="${esc(tr.user)}" placeholder="Usuário"></div>
              <div class="search-box" style="flex:1 1 135px;height:34px;"><input id="bkt-pass" type="password" value="${esc(tr.pass)}" placeholder="${tr.hasPass ? 'Senha salva (trocar)' : 'Senha (opcional)'}"></div>
              <button class="btn sm" id="bkt-test-conn">Testar conexão</button>
            </div>
            <div style="display:flex;flex-wrap:wrap;align-items:center;justify-content:space-between;gap:12px;">
              <div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap;">
                <span style="font-size:12.5px;color:var(--text2);">Cota no disco:</span>
                <div class="stepper"><button data-bkt-quota="-25">−</button><span class="val">${tr.quotaGb} GB</span><button data-bkt-quota="25">+</button></div>
                <div class="switch-wrap" id="bkt-autoresume" style="font-size:13px;margin-left:6px;">
                  <div class="switch ${tr.autoResume ? 'on' : ''}"></div>
                  <span>Retomar sozinho se o PC reiniciar</span>
                </div>
              </div>
              <span style="font-size:12px;color:var(--accent);">Conectado: qBittorrent ${esc(tr.connectedVer)} (${esc(tr.host)}:${esc(tr.port)}) · ${tr.torrents.length} torrents</span>
            </div>
          </div>

          <div class="master-detail" style="min-height:320px;">
            <div class="card pane-scroll" style="padding:12px;">
              <div class="pane-body">
                ${tr.torrents
                  .map((t) => {
                    const isAct = tr.running && t.configured;
                    const note = !t.configured
                      ? `${fmtBytes(t.totalBytes)} · Sem seleção`
                      : tr.quotaWaitMins > 0
                        ? 'Cota diária do Drive (750 GB)'
                        : isAct
                          ? `Em andamento (${t.doneFiles}/${t.totalFiles})`
                          : `${t.doneFiles}/${t.totalFiles} · ${fmtBytes(t.totalBytes)}`;
                    const col = tr.quotaWaitMins > 0 && t.configured ? 'var(--warn)' : isAct ? 'var(--accent)' : 'var(--muted)';
                    return `
                      <div class="list-item ${t.hash === job.hash ? 'active' : ''}" data-bkt-pick="${esc(t.hash)}" style="flex-direction:column;align-items:stretch;gap:3px;">
                        <div style="font-size:13px;font-weight:500;color:var(--text);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(t.name)}</div>
                        <div style="font-size:11.5px;color:${col};">${esc(note)}</div>
                      </div>`;
                  })
                  .join('')}
              </div>
            </div>

            <div class="card pane-scroll" style="padding:14px 16px;gap:10px;">
              <div style="flex:none;">
                <h3 class="card-title">${esc(job.name)}</h3>
                <div style="font-size:12px;color:var(--muted);margin-top:2px;">Prisma Backup › Torrents › ${esc(job.name)}</div>
              </div>

              ${
                !job.configured
                  ? `<div style="font-size:13.5px;color:var(--text2);line-height:1.5;">
                      Este torrent ainda não tem arquivos selecionados. Escolha as pastas ou arquivos que deseja enviar — o Prisma baixa dentro da cota de disco (${tr.quotaGb} GB), sobe cada arquivo pronto para o Drive e apaga do PC.
                    </div>
                    <div><button class="btn sm primary" id="bkt-open-tree">Selecionar arquivos…</button></div>`
                  : `
                <div style="display:flex;flex-direction:column;gap:6px;flex:none;">
                  <div style="display:flex;justify-content:space-between;flex-wrap:wrap;gap:6px;font-size:12.5px;color:var(--text2);">
                    <span>${job.doneFiles}/${job.totalFiles} no Drive · ${fmtBytes(job.doneBytes)} / ${fmtBytes(job.totalBytes)}</span>
                    <span>Em disco: <strong>${fmtBytes(job.inDiskBytes)}</strong> / ${tr.quotaGb} GB${tr.running && !tr.quotaWaitMins ? ` · ${fmtRate(tr.uploadRateBps)}` : ''}</span>
                  </div>
                  <div class="bar-track" style="height:8px;"><div class="bar-fill" style="width:${pct.toFixed(1)}%;"></div></div>
                  <div style="display:flex;align-items:center;gap:8px;font-size:11.5px;color:var(--muted);">
                    <span>Uso da cota local (${diskPct.toFixed(0)}%)</span>
                    <div class="bar-track" style="flex:1;height:5px;"><div class="bar-fill ${diskPct > 85 ? 'warn' : ''}" style="width:${diskPct.toFixed(1)}%;"></div></div>
                  </div>
                  ${
                    tr.quotaWaitMins > 0
                      ? `<div class="warn-banner" style="margin:2px 0 0;">Limite diário do Drive (750 GB) atingido — retomando automaticamente em ${tr.quotaWaitMins} min.</div>`
                      : tr.running
                        ? `<div style="font-size:12px;color:var(--accent);">Enviando agora: ${esc(tr.activeUploads.join(', '))}</div>`
                        : ''
                  }
                </div>

                <div style="display:flex;gap:8px;flex-wrap:wrap;flex:none;">
                  <button class="btn sm primary" id="bkt-run-toggle">${tr.running ? 'Pausar' : 'Iniciar'}</button>
                  <button class="btn sm" id="bkt-open-tree" ${tr.running ? 'disabled' : ''}>Selecionar arquivos…</button>
                  ${job.failed > 0 ? `<button class="btn sm warn" id="bkt-retry">Tentar falhas (${job.failed})</button>` : ''}
                  <button class="btn sm" id="bkt-sim-750">${tr.quotaWaitMins > 0 ? 'Sair da espera 750 GB' : 'Simular cota 750 GB'}</button>
                  ${!tr.running ? '<button class="btn sm danger" id="bkt-del-job">Remover</button>' : ''}
                </div>

                <div style="display:flex;flex-wrap:wrap;gap:6px;flex:none;">
                  ${[job.totalFiles, job.queued, job.downloading, job.uploading, job.doneFiles, job.failed]
                    .map((cnt, idx) => `<button class="state-chip ${tr.filter === idx ? 'active' : ''}" data-bkt-flt="${idx}">${TOR_FILTERS[idx]} (${cnt})</button>`)
                    .join('')}
                </div>

                <div class="search-box" style="height:32px;flex:none;">
                  <span style="color:var(--muted);">⌕</span>
                  <input id="bkt-search" type="text" value="${esc(tr.search)}" placeholder="Procurar arquivo…">
                </div>

                <div class="pane-body">
                  ${items
                    .map((it) => {
                      const m = {
                        queued: ['Na fila', ''],
                        downloading: ['Baixando', 'violet'],
                        uploading: ['Enviando', 'cyan'],
                        done: ['No Drive', 'ok'],
                        failed: ['Erro', 'rec'],
                      }[it.state];
                      return `
                        <div class="list-item" style="padding:7px 10px;cursor:default;" title="${esc(it.err ? `${it.rel} — ${it.err}` : it.rel)}">
                          <span style="flex:1;min-width:0;font-size:12.5px;color:var(--text2);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(it.rel)}</span>
                          <span style="font-size:11.5px;color:var(--muted);flex:none;">${fmtBytes(it.size)}</span>
                          <span class="badge ${m[1]}" style="height:20px;font-size:11px;flex:none;">${m[0]}</span>
                        </div>`;
                    })
                    .join('')}
                </div>`
              }
            </div>
          </div>`;
      }

      // TAB 5 — CONTA + AVANÇADO + TESTE DE VELOCIDADE
      else if (bk.tab === 5) {
        const ac = bk.account;
        tabBody = `
          <div class="grid-2" style="align-items:stretch;">
            <div style="display:flex;flex-direction:column;gap:12px;">
              <div class="card ${ac.loggedIn ? 'active-cyan' : ''}" style="display:flex;flex-direction:column;gap:10px;">
                <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;">
                  <h3 class="card-title">Conta do Google</h3>
                  <button class="btn sm" data-toast="Abre console.cloud.google.com/apis/credentials">Abrir Google Cloud Console</button>
                </div>
                <div>
                  ${
                    !ac.hasClient
                      ? '<span class="badge warn">Falta importar o cliente OAuth JSON</span>'
                      : ac.loggedIn
                        ? '<span class="badge ok"><span class="dot"></span>Conectado</span>'
                        : '<span class="badge">Desconectada</span>'
                  }
                </div>
                <div style="display:flex;gap:8px;flex-wrap:wrap;">
                  <button class="btn sm" id="bk-imp-client">Importar cliente</button>
                  <button class="btn sm" id="bk-login" ${ac.hasClient && !ac.loggedIn ? '' : 'disabled'}>Entrar</button>
                  <button class="btn sm danger" id="bk-logout" ${ac.loggedIn ? '' : 'disabled'}>Sair da conta</button>
                </div>
                <div style="font-size:12px;color:var(--muted);line-height:1.45;">
                  O Prisma só enxerga no Drive os arquivos que ele mesmo enviou, na pasta <strong>Prisma Backup</strong>. Cada app precisa de um cliente OAuth próprio para abrir o login no navegador.
                </div>
              </div>

              <div class="card" style="display:flex;flex-direction:column;gap:12px;">
                <h3 class="card-title">Avançado</h3>
                <div class="grid-2" style="gap:12px;">
                  <div>
                    <div style="font-size:12px;color:var(--muted);margin-bottom:5px;">Arquivos ao mesmo tempo</div>
                    <div class="stepper"><button data-bk-thr="-1">−</button><span class="val">${ac.threads}</span><button data-bk-thr="1">+</button></div>
                  </div>
                  <div>
                    <div style="font-size:12px;color:var(--muted);margin-bottom:5px;">Tamanho do pedaço</div>
                    <select class="select" id="bk-chunk" style="height:32px;font-size:13px;">
                      ${BK_CHUNKS.map((c) => `<option value="${c}" ${ac.chunkMb === c ? 'selected' : ''}>${c} MB</option>`).join('')}
                    </select>
                  </div>
                </div>
                <div>
                  <div style="font-size:12px;color:var(--muted);margin-bottom:5px;">Limite de envio (0 = ilimitado)</div>
                  <div style="display:flex;align-items:center;gap:10px;">
                    <div class="stepper"><button data-bk-rate="-5">−</button><span class="val">${ac.rateLimitMb} MB/s</span><button data-bk-rate="5">+</button></div>
                    <span style="font-size:12px;color:var(--muted);">${ac.rateLimitMb === 0 ? 'Ilimitado' : 'Aplicado no envio normal'}</span>
                  </div>
                </div>
              </div>
            </div>

            <div class="card" style="display:flex;flex-direction:column;gap:12px;">
              <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;">
                <h3 class="card-title">Teste de velocidade de upload</h3>
                <button class="btn sm ${ac.speedRunning ? 'warn' : 'primary'}" id="bk-speed-toggle" ${ac.loggedIn ? '' : 'disabled'}>${ac.speedRunning ? 'Cancelar teste' : 'Testar velocidade'}</button>
              </div>
              <div style="font-size:12.5px;color:var(--muted);line-height:1.45;">
                Envia zeros em memória para achar a melhor combinação de arquivos e tamanho de pedaço, sem gravar no disco nem deixar arquivos no Drive.
                ${ac.rateLimitMb > 0 ? ' O limite de envio não se aplica durante o teste.' : ''}
              </div>

              ${
                ac.speedRunning
                  ? `<div style="display:flex;flex-direction:column;gap:6px;">
                      <div style="font-size:13px;font-weight:600;color:var(--text);">Testando ${ac.speedStep} de ${ac.speedTotal}: 6 arquivos · 32 MB · ${fmtRate(ac.speedLiveBps)}</div>
                      <div class="bar-track" style="height:8px;"><div class="bar-fill" style="width:${Math.round((ac.speedStep / ac.speedTotal) * 100)}%;"></div></div>
                    </div>`
                  : ''
              }

              ${
                ac.recommendation
                  ? `<div class="card active-cyan" style="padding:12px 14px;display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;">
                      <div style="font-size:13px;font-weight:600;color:var(--text);">
                        Recomendado: ${ac.recommendation.threads} arquivos · ${ac.recommendation.chunkMb} MB (${fmtRate(ac.recommendation.bps)})
                      </div>
                      <button class="btn sm ok" id="bk-speed-apply">Aplicar recomendação</button>
                    </div>`
                  : ''
              }

              <div style="display:flex;flex-direction:column;">
                ${ac.results
                  .map((r) => {
                    const isRec = ac.recommendation && r.threads === ac.recommendation.threads && r.chunkMb === ac.recommendation.chunkMb;
                    return `
                      <div class="kv-row">
                        <span class="kv-k" style="${isRec ? 'color:var(--text);font-weight:600;' : ''}">${r.threads} arquivos · ${r.chunkMb} MB</span>
                        <span class="kv-v" style="color:${r.errors ? 'var(--warn)' : isRec ? 'var(--ok)' : 'var(--text2)'};">${fmtRate(r.bps)}${isRec ? ' · Melhor' : ''}</span>
                      </div>`;
                  })
                  .join('')}
              </div>
            </div>
          </div>`;
      }

      // Rodapé de progresso (visível nas abas Estado, Regras e agenda, Conta)
      const p = bk.progress;
      const progPct = p.running && p.bytesTotal > 0 ? Math.min(100, (p.bytesDone / p.bytesTotal) * 100) : 0;
      const progBadge = p.paused ? ['Pausado', 'warn'] : p.checking ? ['Conferindo', 'cyan'] : p.running ? ['Enviando', 'cyan'] : ['Sincronizado', 'ok'];
      const progHead = p.paused
        ? 'Pausado'
        : p.checking
          ? 'Conferindo as pastas pelo Drive…'
          : p.running
            ? `Sincronizando: ${p.filesDone} de ${p.filesTotal} arquivos`
            : `Em espera. Última rodada: ${p.lastText}`;
      const progDetail = [
        p.running ? `${fmtBytes(p.bytesDone)} de ${fmtBytes(p.bytesTotal)} transferidos` : '',
        p.running && !p.paused ? fmtRate(p.rateBps) : '',
        p.running && !p.paused ? `Faltam ${Math.floor(p.etaSec / 60)} min ${p.etaSec % 60} s` : '',
        bk.account.rateLimitMb > 0 ? `Limite: ${bk.account.rateLimitMb} MB/s` : '',
      ]
        .filter(Boolean)
        .join(' · ');

      const footerHtml = ownLayout
        ? ''
        : `
          <div class="card ${p.paused ? 'active-warn' : p.running ? 'active-cyan' : ''}" style="flex:none;padding:12px 16px;display:flex;flex-direction:column;gap:8px;">
            <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;">
              <div style="display:flex;align-items:center;gap:8px;min-width:0;flex-wrap:wrap;">
                <span class="badge ${progBadge[1]}"><span class="dot"></span>${progBadge[0]}</span>
                <span style="font-size:13.5px;font-weight:600;color:var(--text);">${esc(progHead)}</span>
              </div>
              <button class="btn sm ${p.paused ? 'ok' : ''}" id="bk-pause-btn">${p.paused ? 'Continuar' : 'Pausar'}</button>
            </div>
            <div style="display:flex;justify-content:space-between;gap:10px;flex-wrap:wrap;font-size:12px;">
              <span style="color:var(--text2);">${esc(progDetail || 'Nenhuma transferência ativa.')}</span>
              ${p.error ? `<span style="color:var(--warn);">1 erro: ${esc(p.error)}</span>` : ''}
            </div>
            <div class="bar-track" style="height:7px;">
              <div class="bar-fill ${p.paused ? 'warn' : ''}" style="width:${progPct.toFixed(1)}%;"></div>
            </div>
          </div>`;

      // Modais: backup_tree.rs, removal simulation/held, purge, torrent tree, saves restore/conflict
      let modalHtml = '';
      if (bk.treeOpen) {
        const cnt = bk.treeExcl.length;
        const cntLbl = cnt === 0 ? 'Tudo marcado' : cnt === 1 ? '1 item desmarcado' : `${cnt} itens desmarcados`;
        modalHtml = `
          <div class="modal-backdrop" id="bk-modal-bd" style="inset:0;padding-top:34px;">
            <div class="palette-modal" style="width:660px;max-height:calc(100% - 56px);display:flex;flex-direction:column;padding:16px 18px;gap:10px;">
              <div style="display:flex;justify-content:space-between;align-items:flex-start;gap:10px;flex:none;">
                <div>
                  <h3 class="card-title">O que entra no backup</h3>
                  <div style="font-size:12.5px;color:var(--text2);margin-top:2px;">${esc(bk.treeRoot)}</div>
                </div>
                <button class="btn sm" id="bk-tree-x">✕</button>
              </div>
              <div style="font-size:12px;color:var(--muted);flex:none;">
                Desmarque o que não deve ir. O que aparecer depois numa pasta marcada entra sozinho. Os nomes de “Não enviar” continuam de fora.
              </div>
              <div style="flex:1;min-height:220px;max-height:360px;overflow-y:auto;background:var(--bg);border:1px solid var(--border);border-radius:10px;padding:6px;">
                ${renderTreeRows('', 0)}
              </div>
              <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;flex:none;padding-top:4px;">
                <span style="font-size:12.5px;color:var(--text2);">${cntLbl}</span>
                <div style="display:flex;gap:8px;">
                  <button class="btn sm" id="bk-tree-cancel">Cancelar</button>
                  <button class="btn sm primary" id="bk-tree-ok">${bk.treeAdding ? 'Adicionar ao backup' : 'Salvar'}</button>
                </div>
              </div>
            </div>
          </div>`;
      } else if (bk.removalModal) {
        const m = bk.removalModal;
        const isSim = m.kind === 'sim';
        modalHtml = `
          <div class="modal-backdrop" id="bk-modal-bd" style="inset:0;padding-top:42px;">
            <div class="palette-modal" style="width:600px;padding:18px 20px;display:flex;flex-direction:column;gap:12px;">
              <div style="display:flex;justify-content:space-between;align-items:center;">
                <h3 class="card-title">${isSim ? 'Antes de ligar a regra' : 'Apagar parou no limite da rodada'}</h3>
                <button class="btn sm" id="bk-rm-close">✕</button>
              </div>
              <div style="font-size:12.5px;color:var(--muted);">
                ${isSim ? 'Com a regra ligada, a próxima rodada manda isto para a lixeira. Acima do limite por rodada, o Prisma ainda pergunta antes.' : 'Nada foi apagado. “Não apagar” deixa estes arquivos onde estão e não pergunta de novo sobre eles.'}
              </div>
              <div style="max-height:220px;overflow-y:auto;background:var(--bg);border:1px solid var(--border);border-radius:10px;padding:10px 12px;display:flex;flex-direction:column;gap:5px;">
                <div style="font-size:12.5px;font-weight:600;color:var(--text);">Para a lixeira do Drive: ${m.driveList.length}</div>
                ${m.driveList.map((f) => `<div style="font-size:12px;color:var(--text2);padding-left:10px;">${esc(f)}</div>`).join('')}
                ${m.pcList.length ? `<div style="font-size:12.5px;font-weight:600;color:var(--text);margin-top:6px;">Para a Lixeira do Windows: ${m.pcList.length}</div>${m.pcList.map((f) => `<div style="font-size:12px;color:var(--text2);padding-left:10px;">${esc(f)}</div>`).join('')}` : ''}
              </div>
              <div style="display:flex;justify-content:flex-end;gap:8px;">
                <button class="btn sm" id="bk-rm-back">${isSim ? 'Cancelar' : 'Voltar'}</button>
                ${!isSim ? '<button class="btn sm" id="bk-rm-no">Não apagar</button>' : ''}
                <button class="btn sm warn" id="bk-rm-yes">${isSim ? 'Ligar a regra' : 'Apagar'}</button>
              </div>
            </div>
          </div>`;
      } else if (bk.purgeModal) {
        modalHtml = `
          <div class="modal-backdrop" id="bk-modal-bd" style="inset:0;">
            <div class="palette-modal" style="width:500px;padding:18px 20px;">
              <h3 class="card-title" style="margin-bottom:8px;">Quer apagar do Drive o que já está lá?</h3>
              <p style="margin:0 0 16px;font-size:13.5px;color:var(--text2);line-height:1.5;">
                ${bk.purgeModal.files} arquivos desmarcados já estão no Drive (${fmtBytes(bk.purgeModal.bytes)}). Sim manda para a lixeira do Drive. Os do PC ficam intactos.
              </p>
              <div style="display:flex;justify-content:flex-end;gap:8px;">
                <button class="btn sm" id="bk-purge-no">Manter no Drive</button>
                <button class="btn sm warn" id="bk-purge-yes">Mandar para lixeira do Drive</button>
              </div>
            </div>
          </div>`;
      } else if (bk.torrent.treeModal) {
        const tr = bk.torrent;
        const q = fold(tr.treeSearch).trim();
        const files = tr.treeFiles.filter((f) => !q || fold(`${f.dir}\\${f.name}`).includes(q));
        const selFiles = tr.treeFiles.filter((f) => tr.treeSelected[f.idx]);
        const selBytes = selFiles.reduce((a, f) => a + f.size, 0);
        modalHtml = `
          <div class="modal-backdrop" id="bk-modal-bd" style="inset:0;padding-top:34px;">
            <div class="palette-modal" style="width:650px;padding:16px 18px;display:flex;flex-direction:column;gap:10px;">
              <div style="display:flex;justify-content:space-between;align-items:center;">
                <div>
                  <h3 class="card-title">Selecionar arquivos do torrent</h3>
                  <div style="font-size:12px;color:var(--accent);margin-top:2px;">${selFiles.length} / ${tr.treeFiles.length} arquivos selecionados · ${fmtBytes(selBytes)}</div>
                </div>
                <button class="btn sm" id="bkt-tm-x">✕</button>
              </div>
              <div style="display:flex;gap:8px;flex-wrap:wrap;">
                <div class="search-box" style="flex:1;min-width:180px;height:34px;"><input id="bkt-tm-q" type="text" value="${esc(tr.treeSearch)}" placeholder="Filtrar arquivos do torrent…"></div>
                <button class="btn sm" id="bkt-tm-all">Marcar tudo</button>
                <button class="btn sm" id="bkt-tm-none">Limpar tudo</button>
              </div>
              <div style="max-height:280px;overflow-y:auto;background:var(--bg);border:1px solid var(--border);border-radius:10px;padding:6px;">
                ${files
                  .map((f) => {
                    const on = Boolean(tr.treeSelected[f.idx]);
                    return `
                      <div class="list-item" data-bkt-tf="${f.idx}" style="padding:6px 10px;gap:9px;">
                        <span class="chk ${on ? 'on' : ''}">${on ? '✓' : ''}</span>
                        <span style="flex:1;min-width:0;font-size:12.5px;color:${on ? 'var(--text)' : 'var(--text2)'};white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(f.dir)}\\${esc(f.name)}</span>
                        <span style="font-size:11.5px;color:var(--muted);flex:none;">${fmtBytes(f.size)}</span>
                      </div>`;
                  })
                  .join('')}
              </div>
              <div style="display:flex;justify-content:flex-end;gap:8px;">
                <button class="btn sm" id="bkt-tm-cancel">Cancelar</button>
                <button class="btn sm primary" id="bkt-tm-save" ${selFiles.length === 0 ? 'disabled' : ''}>Salvar seleção</button>
              </div>
            </div>
          </div>`;
      } else if (bk.saves.restoreModal || bk.saves.steamConflictModal) {
        const g = bk.saves.games.find((x) => `game:${x.name}` === bk.saves.sel) || bk.saves.games[0];
        const slot = g.slots.find((s) => s.name === bk.saves.selSlot) || g.slots[0];
        modalHtml = bk.saves.restoreModal
          ? `<div class="modal-backdrop" id="bk-modal-bd" style="inset:0;">
              <div class="palette-modal" style="width:500px;padding:18px 20px;">
                <h3 class="card-title" style="margin-bottom:8px;">Restaurar este backup?</h3>
                <p style="margin:0 0 14px;font-size:13.5px;color:var(--text2);line-height:1.5;">
                  O save de <strong>${esc(g.name)}</strong> neste PC vira o de ${esc(slot?.takenAt || '')} (${esc(slot?.pc || '')}). O save de agora fica guardado no Drive antes da troca. Feche o jogo antes.
                </p>
                <div style="display:flex;justify-content:flex-end;gap:8px;">
                  <button class="btn sm" id="sv-m-no">Cancelar</button>
                  <button class="btn sm ok" id="sv-m-yes">Restaurar agora</button>
                </div>
              </div>
            </div>`
          : `<div class="modal-backdrop" id="bk-modal-bd" style="inset:0;">
              <div class="palette-modal" style="width:520px;padding:18px 20px;">
                <h3 class="card-title" style="margin-bottom:8px;">A nuvem da Steam vai trazer arquivos de volta</h3>
                <p style="margin:0 0 10px;font-size:13px;color:var(--text2);">A Steam guarda na nuvem arquivos que não estão mais neste PC e vai trazê-los de volta:</p>
                <div class="code-line" style="margin-bottom:12px;">${g.conflictFiles.map(esc).join('<br>')}</div>
                <p style="margin:0 0 14px;font-size:12.5px;color:var(--muted);">Usar só o backup do Prisma neste jogo? A nuvem da Steam dele fica desligada e os arquivos não voltam. Responda antes de abrir a Steam.</p>
                <div style="display:flex;justify-content:flex-end;gap:8px;">
                  <button class="btn sm" id="sv-m-no">Depois</button>
                  <button class="btn sm primary" id="sv-m-yes">Usar só o backup do Prisma</button>
                </div>
              </div>
            </div>`;
      }

      return `
        <div class="page-head">
          <div>
            <div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap;">
              <h1 class="page-title">Backup</h1>
              <span class="badge ${bk.account.loggedIn ? 'ok' : 'warn'}"><span class="dot"></span>${bk.account.loggedIn ? 'Google Drive conectado' : 'Desconectado'}</span>
            </div>
            <p class="page-sub">Envia as pastas e arquivos escolhidos, saves de jogos e torrents selecionados para o seu Google Drive.</p>
          </div>
          ${
            ownLayout
              ? ''
              : `<div class="head-actions">
                  <button class="btn" id="bk-check-btn" title="Olha no Drive o que está lá de verdade e envia o que falta.">Conferir</button>
                  <button class="btn ${primaryInHeader ? 'primary' : ''}" id="bk-run-btn">Fazer agora</button>
                </div>`
          }
        </div>

        <div class="tabs">
          <button class="tab-btn ${bk.tab === 0 ? 'active' : ''}" data-bk-tab="0">Estado</button>
          <button class="tab-btn ${bk.tab === 1 ? 'active' : ''}" data-bk-tab="1">Regras e agenda</button>
          <button class="tab-btn ${bk.tab === 2 ? 'active' : ''}" data-bk-tab="2">Saves</button>
          <button class="tab-btn ${bk.tab === 3 ? 'active' : ''}" data-bk-tab="3">App do Drive</button>
          <button class="tab-btn ${bk.tab === 4 ? 'active' : ''}" data-bk-tab="4">Torrent</button>
          <button class="tab-btn ${bk.tab === 5 ? 'active' : ''}" data-bk-tab="5">Conta</button>
        </div>

        ${tabBody}
        ${footerHtml}
        ${modalHtml}
      `;
    },
    bind(el, ctx) {
      const folder = bk.folders.find((f) => f.id === bk.selFolderId) || bk.folders[0];
      el.querySelectorAll('[data-bk-tab]').forEach((b) =>
        b.addEventListener('click', () => {
          bk.tab = +b.dataset.bkTab;
          ctx.rerender();
        })
      );
      el.querySelector('#bk-check-btn')?.addEventListener('click', () => {
        bk.progress.running = true;
        bk.progress.paused = false;
        bk.progress.checking = true;
        ctx.toast('Conferindo pelo Drive');
        ctx.rerender();
      });
      el.querySelector('#bk-run-btn')?.addEventListener('click', () => {
        bk.progress.running = true;
        bk.progress.paused = false;
        bk.progress.checking = false;
        ctx.toast('Backup iniciado para todas as pastas');
        ctx.rerender();
      });
      el.querySelector('#bk-pause-btn')?.addEventListener('click', () => {
        bk.progress.paused = !bk.progress.paused;
        ctx.rerender();
      });

      // Lista de pastas
      el.querySelectorAll('[data-bk-folder]').forEach((row) =>
        row.addEventListener('click', () => {
          bk.selFolderId = +row.dataset.bkFolder;
          bk.search = '';
          ctx.rerender();
        })
      );
      el.querySelector('#bk-add-folder')?.addEventListener('click', () => {
        bk.treeAdding = true;
        bk.treeRoot = 'D:\\Projetos\\Novo_Backup';
        bk.treeOpen = true;
        ctx.rerender();
      });
      el.querySelector('#bk-add-file')?.addEventListener('click', () => {
        ctx.toast('Seletor de arquivo avulso aberto');
      });

      // Tab Estado
      el.querySelector('#bk-rescan')?.addEventListener('click', () => ctx.toast('Revarrendo pasta local (sem enviar ao Drive)…'));
      el.querySelector('#bk-run-one')?.addEventListener('click', () => {
        bk.progress.running = true;
        bk.progress.paused = false;
        bk.progress.checking = false;
        ctx.toast(`Enviando agora: ${folder?.name || ''}`);
        ctx.rerender();
      });
      const openTree = () => {
        if (!folder) return;
        bk.treeAdding = false;
        bk.treeRoot = folder.root;
        bk.treeExcl = [...folder.exclAnchored];
        bk.treeOpen = true;
        ctx.rerender();
      };
      el.querySelector('#bk-open-tree')?.addEventListener('click', openTree);
      el.querySelector('#bk-open-tree2')?.addEventListener('click', openTree);
      el.querySelector('#bk-view-held')?.addEventListener('click', () => {
        bk.removalModal = {
          kind: 'held',
          folderId: folder.id,
          driveList: ['Contratos\\2026\\versao_antiga_assinada.pdf', 'Viagem\\foto_001.jpg', 'Viagem\\foto_002.jpg', '… e mais 62 arquivos'],
          pcList: ['Antigos\\foto_001.jpg', 'Antigos\\foto_002.jpg', 'Antigos\\foto_003.jpg'],
        };
        ctx.rerender();
      });
      el.querySelectorAll('[data-bk-flt]').forEach((t) =>
        t.addEventListener('click', () => {
          bk.filter = +t.dataset.bkFlt;
          ctx.rerender();
        })
      );
      el.querySelector('#bk-search')?.addEventListener('input', (ev) => {
        bk.search = ev.target.value;
        ctx.rerenderKeepFocus('#bk-search');
      });

      // Tab Regras e agenda
      el.querySelectorAll('[data-bk-rule]').forEach((tile) =>
        tile.addEventListener('click', () => {
          if (!folder) return;
          const k = tile.dataset.bkRule;
          const turningOnDelete = (k === 'delRemote' || k === 'delLocal') && !folder.rules[k];
          if (turningOnDelete) {
            bk.removalModal = {
              kind: 'sim',
              folderId: folder.id,
              ruleKey: k,
              driveList: k === 'delRemote' ? ['Antigos\\relatorio-2019.xlsx', 'Backup_velho\\rascunho_01.docx'] : [],
              pcList: k === 'delLocal' ? ['Notas\\rascunho.docx'] : [],
            };
          } else {
            folder.rules[k] = !folder.rules[k];
          }
          ctx.rerender();
        })
      );
      el.querySelector('#bk-ask-limit')?.addEventListener('click', () => {
        bk.askLimit = !bk.askLimit;
        ctx.rerender();
      });
      el.querySelectorAll('[data-bk-lim]').forEach((b) =>
        b.addEventListener('click', () => {
          const [k, d] = b.dataset.bkLim.split(':');
          if (k === 'files') bk.limitFiles = Math.max(0, Math.min(10000, bk.limitFiles + +d));
          if (k === 'pct') bk.limitPct = Math.max(0, Math.min(100, bk.limitPct + +d));
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-bk-sched]').forEach((b) =>
        b.addEventListener('click', () => {
          if (!folder) return;
          folder.schedKind = +b.dataset.bkSched;
          folder.nextText =
            folder.schedKind === 0
              ? 'Envia 10 segundos depois de uma mudança, e ao abrir o Prisma.'
              : folder.schedKind === 5
                ? 'Envia só pelo botão Fazer agora.'
                : `Próximo envio: 14/12/2026 ${String(folder.schedHour).padStart(2, '0')}:${String(folder.schedMin).padStart(2, '0')}`;
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-bk-day]').forEach((b) =>
        b.addEventListener('click', () => {
          if (!folder) return;
          const next = folder.schedDays ^ (1 << +b.dataset.bkDay);
          if (next !== 0) folder.schedDays = next;
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-bk-st]').forEach((b) =>
        b.addEventListener('click', () => {
          if (!folder) return;
          const [k, d] = b.dataset.bkSt.split(':');
          const lim = { schedHours: [1, 744], schedDay: [1, 31], schedHour: [0, 23], schedMin: [0, 59] }[k];
          folder[k] = Math.max(lim[0], Math.min(lim[1], folder[k] + +d));
          ctx.rerender();
        })
      );
      el.querySelector('#bk-ign-build')?.addEventListener('click', () => {
        if (!folder) return;
        folder.ignoreBuild = !folder.ignoreBuild;
        ctx.rerender();
      });
      el.querySelector('#bk-pat-in')?.addEventListener('input', (ev) => {
        bk.newPattern = ev.target.value;
      });
      el.querySelector('#bk-pat-add')?.addEventListener('click', () => {
        if (!folder) return;
        const p = bk.newPattern.trim();
        if (!p || /[\\/|]/.test(p)) {
          ctx.toast('Use só o nome ou padrão, sem barras');
          return;
        }
        if (!folder.patterns.includes(p)) folder.patterns.push(p);
        bk.newPattern = '';
        ctx.rerender();
      });
      el.querySelectorAll('[data-bk-rm-pat]').forEach((b) =>
        b.addEventListener('click', () => {
          if (!folder) return;
          folder.patterns.splice(+b.dataset.bkRmPat, 1);
          ctx.rerender();
        })
      );
      el.querySelector('#bk-pat-def')?.addEventListener('click', () => {
        if (!folder) return;
        folder.patterns = ['*.tmp', 'Thumbs.db', 'desktop.ini'];
        ctx.toast('Padrões restaurados (exclusões da árvore mantidas)');
        ctx.rerender();
      });
      el.querySelector('#bk-remove-folder')?.addEventListener('click', () => {
        ctx.toast('Confirmação: tirar pasta do backup (arquivos no Drive permanecem)');
      });

      // Tab Saves
      el.querySelectorAll('[data-sv-pick]').forEach((row) =>
        row.addEventListener('click', () => {
          bk.saves.sel = row.dataset.svPick;
          bk.saves.naming = null;
          const g = bk.saves.games.find((x) => `game:${x.name}` === bk.saves.sel);
          bk.saves.selSlot = g?.slots[0]?.name || '';
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-sv-gen-keep]').forEach((b) =>
        b.addEventListener('click', () => {
          bk.saves.generalKeep = Math.max(1, Math.min(1000, bk.saves.generalKeep + +b.dataset.svGenKeep));
          ctx.rerender();
        })
      );
      el.querySelector('#sv-gen-steam')?.addEventListener('change', (ev) => {
        bk.saves.generalSteamMode = +ev.target.value;
        ctx.rerender();
      });
      const curGame = bk.saves.games.find((x) => `game:${x.name}` === bk.saves.sel);
      const curEmu = bk.saves.emus.find((x) => `emu:${x.name}` === bk.saves.sel);
      el.querySelector('#sv-backup-now')?.addEventListener('click', () => ctx.toast(`Enviando save de ${curGame?.name} para o Drive…`));
      el.querySelector('#sv-game-on')?.addEventListener('click', () => {
        if (!curGame) return;
        curGame.on = !curGame.on;
        ctx.rerender();
      });
      el.querySelector('#sv-open-conflict')?.addEventListener('click', () => {
        bk.saves.steamConflictModal = true;
        ctx.rerender();
      });
      el.querySelectorAll('[data-sv-gkeep]').forEach((b) =>
        b.addEventListener('click', () => {
          if (!curGame) return;
          curGame.useGeneralKeep = false;
          curGame.keep = Math.max(1, Math.min(1000, curGame.keep + +b.dataset.svGkeep));
          ctx.rerender();
        })
      );
      el.querySelector('#sv-use-gen')?.addEventListener('click', () => {
        if (!curGame) return;
        curGame.useGeneralKeep = !curGame.useGeneralKeep;
        ctx.rerender();
      });
      el.querySelector('#sv-game-steam')?.addEventListener('change', (ev) => {
        if (!curGame) return;
        curGame.steamMode = +ev.target.value;
        ctx.rerender();
      });
      el.querySelectorAll('[data-sv-slot]').forEach((row) =>
        row.addEventListener('click', () => {
          bk.saves.selSlot = row.dataset.svSlot;
          bk.saves.naming = null;
          ctx.rerender();
        })
      );
      el.querySelector('#sv-reload-slots')?.addEventListener('click', () => ctx.toast('Lista de slots atualizada do Google Drive'));
      el.querySelector('#sv-act-restore')?.addEventListener('click', () => {
        bk.saves.restoreModal = true;
        ctx.rerender();
      });
      el.querySelector('#sv-act-dl')?.addEventListener('click', () => ctx.toast('Escolha a pasta local para baixar este slot'));
      el.querySelector('#sv-act-rename')?.addEventListener('click', () => {
        const s = curGame?.slots.find((x) => x.name === bk.saves.selSlot);
        if (!s) return;
        bk.saves.naming = s.label || '';
        ctx.rerenderKeepFocus('#sv-name-in');
      });
      el.querySelector('#sv-name-in')?.addEventListener('input', (ev) => {
        bk.saves.naming = ev.target.value;
      });
      el.querySelector('#sv-name-ok')?.addEventListener('click', () => {
        const s = curGame?.slots.find((x) => x.name === bk.saves.selSlot);
        if (s) s.label = (bk.saves.naming || '').trim();
        bk.saves.naming = null;
        ctx.toast('Nome do slot salvo no Drive');
        ctx.rerender();
      });
      el.querySelector('#sv-name-no')?.addEventListener('click', () => {
        bk.saves.naming = null;
        ctx.rerender();
      });
      el.querySelector('#sv-act-pin')?.addEventListener('click', () => {
        const s = curGame?.slots.find((x) => x.name === bk.saves.selSlot);
        if (!s) return;
        s.pinned = !s.pinned;
        ctx.toast(s.pinned ? 'Slot fixado (nunca expira)' : 'Slot desafixado');
        ctx.rerender();
      });
      el.querySelector('#sv-emu-now')?.addEventListener('click', () => ctx.toast(`Sincronizando saves do ${curEmu?.name}…`));
      el.querySelector('#sv-emu-on')?.addEventListener('click', () => {
        if (!curEmu) return;
        curEmu.on = !curEmu.on;
        ctx.rerender();
      });

      // Tab App do Drive (DriveFS)
      el.querySelectorAll('[data-dfs-f]').forEach((row) =>
        row.addEventListener('click', () => {
          bk.dfs.selId = +row.dataset.dfsF;
          bk.dfs.search = '';
          ctx.rerender();
        })
      );
      el.querySelector('#dfs-reload')?.addEventListener('click', () => ctx.toast('Lendo metadados locais do Google Drive para computador…'));
      el.querySelectorAll('[data-dfs-flt]').forEach((c) =>
        c.addEventListener('click', () => {
          bk.dfs.filter = +c.dataset.dfsFlt;
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-dfs-view]').forEach((b) =>
        b.addEventListener('click', () => {
          bk.dfs.view = +b.dataset.dfsView;
          ctx.rerender();
        })
      );
      el.querySelector('#dfs-search')?.addEventListener('input', (ev) => {
        bk.dfs.search = ev.target.value;
        ctx.rerenderKeepFocus('#dfs-search');
      });
      el.querySelectorAll('[data-dfs-sub]').forEach((row) =>
        row.addEventListener('click', () => {
          const nm = row.dataset.dfsSub;
          bk.dfs.view = 1;
          bk.dfs.search = nm.startsWith('(') ? '' : `${nm.split(' ')[0]}\\`;
          ctx.rerender();
        })
      );

      // Tab Torrent
      el.querySelector('#bkt-host')?.addEventListener('input', (ev) => { bk.torrent.host = ev.target.value; });
      el.querySelector('#bkt-port')?.addEventListener('input', (ev) => { bk.torrent.port = ev.target.value; });
      el.querySelector('#bkt-user')?.addEventListener('input', (ev) => { bk.torrent.user = ev.target.value; });
      el.querySelector('#bkt-pass')?.addEventListener('input', (ev) => { bk.torrent.pass = ev.target.value; });
      el.querySelector('#bkt-test-conn')?.addEventListener('click', () => ctx.toast(`Conectado ao qBittorrent ${bk.torrent.connectedVer}`));
      el.querySelectorAll('[data-bkt-quota]').forEach((b) =>
        b.addEventListener('click', () => {
          bk.torrent.quotaGb = Math.max(25, Math.min(2000, bk.torrent.quotaGb + +b.dataset.bktQuota));
          ctx.rerender();
        })
      );
      el.querySelector('#bkt-autoresume')?.addEventListener('click', () => {
        bk.torrent.autoResume = !bk.torrent.autoResume;
        ctx.rerender();
      });
      el.querySelectorAll('[data-bkt-pick]').forEach((row) =>
        row.addEventListener('click', () => {
          bk.torrent.selHash = row.dataset.bktPick;
          bk.torrent.filter = 0;
          bk.torrent.search = '';
          ctx.rerender();
        })
      );
      el.querySelector('#bkt-run-toggle')?.addEventListener('click', () => {
        bk.torrent.running = !bk.torrent.running;
        ctx.rerender();
      });
      el.querySelector('#bkt-open-tree')?.addEventListener('click', () => {
        bk.torrent.treeModal = true;
        ctx.rerender();
      });
      el.querySelector('#bkt-retry')?.addEventListener('click', () => {
        const j = bk.torrent.torrents.find((t) => t.hash === bk.torrent.selHash);
        if (j) {
          j.failed = 0;
          j.items.forEach((it) => { if (it.state === 'failed') it.state = 'queued'; });
          ctx.toast('Arquivos com erro devolvidos para a fila');
          ctx.rerender();
        }
      });
      el.querySelector('#bkt-sim-750')?.addEventListener('click', () => {
        bk.torrent.quotaWaitMins = bk.torrent.quotaWaitMins > 0 ? 0 : 42;
        ctx.rerender();
      });
      el.querySelectorAll('[data-bkt-flt]').forEach((b) =>
        b.addEventListener('click', () => {
          bk.torrent.filter = +b.dataset.bktFlt;
          ctx.rerender();
        })
      );
      el.querySelector('#bkt-search')?.addEventListener('input', (ev) => {
        bk.torrent.search = ev.target.value;
        ctx.rerenderKeepFocus('#bkt-search');
      });

      // Tab Conta + Velocidade
      el.querySelector('#bk-imp-client')?.addEventListener('click', () => {
        bk.account.hasClient = true;
        ctx.toast('Cliente OAuth JSON importado');
        ctx.rerender();
      });
      el.querySelector('#bk-login')?.addEventListener('click', () => {
        bk.account.loggedIn = true;
        ctx.toast('Conta Google Drive conectada');
        ctx.rerender();
      });
      el.querySelector('#bk-logout')?.addEventListener('click', () => {
        bk.account.loggedIn = false;
        ctx.toast('Desconectado do Google Drive');
        ctx.rerender();
      });
      el.querySelectorAll('[data-bk-thr]').forEach((b) =>
        b.addEventListener('click', () => {
          bk.account.threads = Math.max(1, Math.min(16, bk.account.threads + +b.dataset.bkThr));
          ctx.rerender();
        })
      );
      el.querySelector('#bk-chunk')?.addEventListener('change', (ev) => {
        bk.account.chunkMb = +ev.target.value;
        ctx.rerender();
      });
      el.querySelectorAll('[data-bk-rate]').forEach((b) =>
        b.addEventListener('click', () => {
          bk.account.rateLimitMb = Math.max(0, Math.min(500, bk.account.rateLimitMb + +b.dataset.bkRate));
          ctx.rerender();
        })
      );
      el.querySelector('#bk-speed-toggle')?.addEventListener('click', () => {
        bk.account.speedRunning = !bk.account.speedRunning;
        ctx.rerender();
      });
      el.querySelector('#bk-speed-apply')?.addEventListener('click', () => {
        if (!bk.account.recommendation) return;
        bk.account.threads = bk.account.recommendation.threads;
        bk.account.chunkMb = bk.account.recommendation.chunkMb;
        ctx.toast('Configuração recomendada aplicada');
        ctx.rerender();
      });

      // Modal Tree (backup_tree.rs)
      const closeAllModals = () => {
        bk.treeOpen = false;
        bk.removalModal = null;
        bk.purgeModal = null;
        bk.torrent.treeModal = false;
        bk.saves.restoreModal = false;
        bk.saves.steamConflictModal = false;
        ctx.rerender();
      };
      el.querySelector('#bk-modal-bd')?.addEventListener('click', (ev) => {
        if (ev.target.id === 'bk-modal-bd') closeAllModals();
      });
      el.querySelector('#bk-tree-x')?.addEventListener('click', closeAllModals);
      el.querySelector('#bk-tree-cancel')?.addEventListener('click', closeAllModals);
      el.querySelectorAll('[data-bk-texp]').forEach((b) =>
        b.addEventListener('click', () => {
          const rel = b.dataset.bkTexp;
          bk.treeOpenDirs[rel] = !bk.treeOpenDirs[rel];
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-bk-tchk]').forEach((c) =>
        c.addEventListener('click', () => {
          bk.treeExcl = treeToggle(bk.treeExcl, c.dataset.bkTchk);
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-bk-trow]').forEach((r) =>
        r.addEventListener('click', () => {
          const rel = r.dataset.bkTrow;
          if (r.dataset.bkTdir === '1') bk.treeOpenDirs[rel] = !bk.treeOpenDirs[rel];
          else bk.treeExcl = treeToggle(bk.treeExcl, rel);
          ctx.rerender();
        })
      );
      el.querySelector('#bk-tree-ok')?.addEventListener('click', () => {
        if (folder && !bk.treeAdding) {
          const hadMore = bk.treeExcl.length > folder.exclAnchored.length;
          folder.exclAnchored = [...bk.treeExcl];
          bk.treeOpen = false;
          if (hadMore) bk.purgeModal = { files: 18, bytes: 245_000_000 };
          else ctx.toast('Seleção salva');
        } else {
          bk.treeOpen = false;
          ctx.toast('Pasta adicionada ao backup');
        }
        ctx.rerender();
      });

      // Modal Removal & Purge & Torrent Tree & Saves Modals
      el.querySelector('#bk-rm-close')?.addEventListener('click', closeAllModals);
      el.querySelector('#bk-rm-back')?.addEventListener('click', closeAllModals);
      el.querySelector('#bk-rm-no')?.addEventListener('click', () => {
        if (folder) folder.held = 0;
        bk.removalModal = null;
        ctx.toast('Arquivos mantidos onde estão');
        ctx.rerender();
      });
      el.querySelector('#bk-rm-yes')?.addEventListener('click', () => {
        if (bk.removalModal?.kind === 'sim' && folder && bk.removalModal.ruleKey) {
          folder.rules[bk.removalModal.ruleKey] = true;
          ctx.toast('Regra de exclusão ativada');
        } else if (folder) {
          folder.held = 0;
          ctx.toast('Exclusão confirmada (enviado à lixeira)');
        }
        bk.removalModal = null;
        ctx.rerender();
      });
      el.querySelector('#bk-purge-no')?.addEventListener('click', closeAllModals);
      el.querySelector('#bk-purge-yes')?.addEventListener('click', () => {
        bk.purgeModal = null;
        ctx.toast('Itens desmarcados enviados para a lixeira do Drive');
        ctx.rerender();
      });
      el.querySelector('#bkt-tm-x')?.addEventListener('click', closeAllModals);
      el.querySelector('#bkt-tm-cancel')?.addEventListener('click', closeAllModals);
      el.querySelector('#bkt-tm-q')?.addEventListener('input', (ev) => {
        bk.torrent.treeSearch = ev.target.value;
        ctx.rerenderKeepFocus('#bkt-tm-q');
      });
      el.querySelector('#bkt-tm-all')?.addEventListener('click', () => {
        bk.torrent.treeFiles.forEach((f) => { bk.torrent.treeSelected[f.idx] = true; });
        ctx.rerender();
      });
      el.querySelector('#bkt-tm-none')?.addEventListener('click', () => {
        bk.torrent.treeFiles.forEach((f) => { bk.torrent.treeSelected[f.idx] = false; });
        ctx.rerender();
      });
      el.querySelectorAll('[data-bkt-tf]').forEach((row) =>
        row.addEventListener('click', () => {
          const idx = +row.dataset.bktTf;
          bk.torrent.treeSelected[idx] = !bk.torrent.treeSelected[idx];
          ctx.rerender();
        })
      );
      el.querySelector('#bkt-tm-save')?.addEventListener('click', () => {
        const j = bk.torrent.torrents.find((t) => t.hash === bk.torrent.selHash);
        if (j) j.configured = true;
        bk.torrent.treeModal = false;
        ctx.toast('Seleção salva — clique em Iniciar para começar');
        ctx.rerender();
      });
      el.querySelector('#sv-m-no')?.addEventListener('click', closeAllModals);
      el.querySelector('#sv-m-yes')?.addEventListener('click', () => {
        if (bk.saves.restoreModal) {
          bk.saves.restoreModal = false;
          ctx.toast('Save restaurado com cópia de segurança no Drive');
        } else if (bk.saves.steamConflictModal && curGame) {
          curGame.steamMode = 2;
          curGame.conflictFiles = [];
          bk.saves.steamConflictModal = false;
          ctx.toast('Modo "Só o backup do Prisma" ativado para este jogo');
        }
        ctx.rerender();
      });
    },
  };

  // ============================================================================
  // DADOS REAIS SIMULADOS — 7. ATUALIZAÇÕES (updates.rs)
  // ============================================================================
  const UPD_EVERY = ['Desligado', 'Todo dia', 'A cada 2 dias', 'A cada 3 dias', 'Toda semana'];
  const UPD_WAIT = ['24 horas', '3 dias', '4 dias'];

  const updSeed = () => ({
    running: false,
    checkedText: '12/12/2026 07:05',
    everyIdx: 2, // A cada 2 dias
    waitIdx: 1, // 3 dias
    policy: true,
    uacOp: null, // null | 'install' | 'hide' | 'show' | 'policy'
    ais: [
      { id: 'gemini', name: 'Gemini', badge: 'Grátis · 500+/dia', getLbl: 'Pegar chave grátis', on: true, hasKey: true },
      { id: 'deepseek', name: 'DeepSeek', badge: 'Saldo da conta', getLbl: 'Pegar chave', on: false, hasKey: false },
      { id: 'claude', name: 'Claude (Haiku)', badge: 'Saldo da conta', getLbl: 'Pegar chave', on: true, hasKey: true },
      { id: 'chatgpt', name: 'ChatGPT', badge: 'Saldo da conta', getLbl: 'Pegar chave', on: false, hasKey: false },
    ],
    nv: {
      installed: '572.42',
      newest: '572.83',
      date: '10/12/2026',
      upToDate: false,
      error: '',
      judged: true,
      seenAt: '10/12/2026 14:20',
      verdictAfter: '13/12/2026 14:20',
      official: [
        'Cintilação breve ao alternar HDR em monitores DisplayPort 2.1 com DSC ativo.',
        'Contador de FPS do NVIDIA App pode travar após retomar da suspensão S0ix.',
      ],
      verdict: {
        recommend: true,
        okPct: 94,
        views: [
          { ai: 'Gemini', recommend: true, okPct: 95, error: '' },
          { ai: 'Claude (Haiku)', recommend: true, okPct: 93, error: '' },
        ],
        bugs: [
          { sev: 'low', text: 'Pequenos relatos isolados de compilação de shaders mais lenta no primeiro boot do Cyberpunk 2077.' },
          { sev: 'med', text: 'Usuários com 3 monitores heterogêneos relataram reset de escala DPI após atualização expressa.' },
        ],
        sources: ['reddit.com', 'nvidia.com', 'guru3d.com', 'videocardz.com'],
      },
    },
    win: {
      error: '',
      updates: [
        { id: 'kb1', title: '2026-12 Atualização Cumulativa para Windows 11 Version 24H2 (KB5048667)', kb: 'KB5048667', cat: 'Segurança', sev: 'Crítica', hidden: false },
        { id: 'kb2', title: 'Atualização Cumulativa do .NET Framework 3.5 e 4.8.1 para Windows 11 (KB5048239)', kb: 'KB5048239', cat: 'Qualidade', sev: 'Importante', hidden: false },
        { id: 'kb3', title: 'NVIDIA - Display - 32.0.15.7216 (Driver via Windows Update)', kb: 'Driver', cat: 'Drivers', sev: 'Opcional', hidden: true },
      ],
      selIds: ['kb1'],
      judged: true,
      seenAt: '10/12/2026 15:00',
      verdictAfter: '13/12/2026 15:00',
      official: [
        'Microsoft reconhece atraso de 2–3 s ao abrir o Explorador em unidades mapeadas SMBv3.',
      ],
      verdict: {
        recommend: true,
        okPct: 91,
        views: [
          { ai: 'Gemini', recommend: true, okPct: 92, error: '' },
          { ai: 'Claude (Haiku)', recommend: true, okPct: 90, error: '' },
        ],
        bugs: [
          { sev: 'low', text: 'Relatos pontuais no r/Windows11 de redefinição do ícone da bandeja após reiniciar.' },
        ],
        sources: ['reddit.com', 'learn.microsoft.com', 'windowslatest.com'],
      },
    },
  });

  let upd = updSeed();

  function renderWatchBlock(wt, company, key) {
    const anyAiKey = upd.ais.some((a) => a.on && a.hasKey);
    const showSearchNow = !wt.verdict && (!wt.judged || anyAiKey);
    const v = wt.verdict;
    const hasHigh = v && v.bugs.some((b) => b.sev === 'high');
    const vCls = !v ? '' : v.recommend ? 'active-ok' : 'active-warn';
    const vBadge = !v ? '' : v.recommend ? ['Recomendado instalar', 'ok'] : hasHigh ? ['Melhor esperar', 'rec'] : ['Melhor esperar', 'warn'];
    const pctCol = !v ? 'var(--text)' : v.recommend ? 'var(--ok)' : hasHigh ? 'var(--rec)' : 'var(--warn)';

    return `
      <div style="display:flex;flex-direction:column;gap:10px;border-top:1px solid var(--line);padding-top:12px;">
        ${
          !wt.judged || showSearchNow
            ? `<div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;">
                <span style="font-size:12.5px;color:var(--text2);">
                  ${!wt.judged ? `Visto em <strong>${esc(wt.seenAt)}</strong>. Veredito depois de <strong>${esc(wt.verdictAfter)}</strong>, quando já houver relatos.` : 'Veredito ainda não pesquisado com IA.'}
                </span>
                ${showSearchNow ? `<button class="btn sm" data-upd-now="${key}" ${upd.running ? 'disabled' : ''}>Pesquisar agora</button>` : ''}
              </div>`
            : ''
        }

        ${wt.error ? `<div class="warn-banner" style="margin:0;">${esc(wt.error)}</div>` : ''}

        <div>
          <div style="font-size:12px;font-weight:600;color:var(--muted);margin-bottom:5px;">Problemas que a ${esc(company)} admite</div>
          ${
            wt.official.length === 0
              ? '<div style="font-size:12.5px;color:var(--text2);">Nenhum listado.</div>'
              : `<ul style="margin:0;padding-left:18px;display:flex;flex-direction:column;gap:4px;font-size:12.5px;color:var(--text2);">${wt.official.map((o) => `<li>${esc(o)}</li>`).join('')}</ul>`
          }
        </div>

        ${
          !v
            ? wt.judged
              ? '<div style="font-size:12.5px;color:var(--muted);">Sem chave de IA, o veredito usa só as fontes oficiais acima.</div>'
              : ''
            : `
          <div class="card ${vCls}" style="padding:12px 14px;display:flex;flex-direction:column;gap:10px;${hasHigh && !v.recommend ? 'border-color:var(--rec-bd);' : ''}">
            <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;">
              <span class="badge ${vBadge[1]}"><span class="dot"></span>${vBadge[0]}</span>
              <span style="font-size:14px;font-weight:600;color:${pctCol};">${v.okPct}% sem problemas (estimativa)</span>
            </div>

            ${
              v.views && v.views.length > 1
                ? `<div style="display:flex;flex-direction:column;gap:4px;">
                    ${v.views
                      .map((vw) => {
                        const dotCol = vw.error ? 'var(--rec)' : vw.recommend ? 'var(--ok)' : 'var(--warn)';
                        const txt = vw.error
                          ? `${vw.ai}: falhou (${vw.error})`
                          : `${vw.ai}: ${vw.recommend ? 'recomenda instalar' : 'melhor esperar'}, ${vw.okPct}% sem problemas`;
                        return `<div style="display:flex;align-items:center;gap:8px;font-size:12.5px;color:var(--text2);"><span style="width:7px;height:7px;border-radius:50%;background:${dotCol};flex:none;"></span><span>${esc(txt)}</span></div>`;
                      })
                      .join('')}
                  </div>`
                : ''
            }

            ${
              v.bugs.length === 0
                ? '<div style="font-size:12.5px;color:var(--ok);">Nenhum problema relatado nos fóruns.</div>'
                : `<div style="display:flex;flex-direction:column;gap:6px;">
                    ${v.bugs
                      .map((b) => {
                        const sm = b.sev === 'high' ? ['Grave', 'rec'] : b.sev === 'med' ? ['Médio', 'warn'] : ['Baixo', ''];
                        return `<div style="display:flex;align-items:flex-start;gap:8px;font-size:12.5px;color:var(--text2);"><span class="badge ${sm[1]}" style="height:20px;font-size:11px;flex:none;">${sm[0]}</span><span style="padding-top:1px;">${esc(b.text)}</span></div>`;
                      })
                      .join('')}
                  </div>`
            }

            ${
              v.sources && v.sources.length
                ? `<div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;font-size:12px;">
                    <span style="color:var(--muted);">Fontes:</span>
                    ${v.sources.map((s) => `<button class="btn sm" data-toast="Abre fonte: https://${esc(s)}" style="height:22px;padding:0 8px;font-size:11.5px;color:var(--accent);">${esc(s)}</button>`).join('')}
                  </div>`
                : ''
            }
          </div>`
        }
      </div>`;
  }

  // ==================== TELA 7: ATUALIZAÇÕES ====================
  const screenUpdates = {
    id: 'updates',
    navPage: 'Updates',
    label: '7. Atualizações',
    rustFile: 'src/pages/updates.rs',
    states: [
      {
        id: 'ok-2ai',
        label: 'Veredito: Recomendado (2 IAs)',
        apply: () => {
          upd = updSeed();
        },
      },
      {
        id: 'warn-high',
        label: 'Melhor esperar (bug grave)',
        apply: () => {
          upd = updSeed();
          upd.nv.verdict = {
            recommend: false,
            okPct: 62,
            views: [
              { ai: 'Gemini', recommend: false, okPct: 64, error: '' },
              { ai: 'Claude (Haiku)', recommend: false, okPct: 60, error: '' },
            ],
            bugs: [
              { sev: 'high', text: 'Tela preta e perda de sinal HDMI/DP ao ativar G-SYNC/VRR em placas RTX 40/50 após instalar.' },
              { sev: 'med', text: 'Queda de 15–20% no 1% low em títulos DX12 com DLSS Frame Generation.' },
            ],
            sources: ['reddit.com', 'nvidia.com', 'guru3d.com'],
          };
          upd.win.verdict = {
            recommend: false,
            okPct: 74,
            views: [
              { ai: 'Gemini', recommend: false, okPct: 76, error: '' },
              { ai: 'Claude (Haiku)', recommend: false, okPct: 72, error: '' },
            ],
            bugs: [
              { sev: 'med', text: 'Relatos recorrentes de travamento ao acordar do modo de suspensão após KB5048667.' },
            ],
            sources: ['reddit.com', 'windowslatest.com'],
          };
        },
      },
      {
        id: 'waiting',
        label: 'Aguardando relatos (72h)',
        apply: () => {
          upd = updSeed();
          upd.nv.judged = false;
          upd.nv.verdict = null;
          upd.win.judged = false;
          upd.win.verdict = null;
        },
      },
      {
        id: 'no-keys',
        label: 'Sem chave de IA (só oficiais)',
        apply: () => {
          upd = updSeed();
          upd.ais.forEach((a) => { a.hasKey = false; });
          upd.nv.verdict = null;
          upd.win.verdict = null;
        },
      },
      {
        id: 'uac-install',
        label: 'Instalando + aviso UAC',
        apply: () => {
          upd = updSeed();
          upd.uacOp = 'install';
          upd.win.selIds = ['kb1', 'kb2'];
        },
      },
      {
        id: 'uptodate',
        label: 'Tudo em dia',
        apply: () => {
          upd = updSeed();
          upd.nv.installed = '572.83';
          upd.nv.newest = '572.83';
          upd.nv.upToDate = true;
          upd.nv.verdict = null;
          upd.win.updates = [];
          upd.win.selIds = [];
          upd.win.verdict = null;
        },
      },
    ],
    audit: [
      'Cabeçalho com botão único <code>Conferir agora</code> (<code>.btn.primary</code>, vira <code>Procurando…</code> durante a checagem) e linha <code>Última conferência</code>',
      'Cartão <strong>Driver NVIDIA</strong>: versão instalada vs mais novo + data, links <code>Baixar</code>, <code>Notas da versão</code> e <code>Discussão no Reddit</code>, lista <code>Problemas que a NVIDIA admite</code>, botão <code>Pesquisar agora</code> durante espera de relatos e veredito multi-IA (<code>Recomendado instalar</code> / <code>Melhor esperar</code>, <code>% sem problemas (estimativa)</code>, voto por IA, gravidade <code>Grave</code>/<code>Médio</code>/<code>Baixo</code> e fontes clicáveis)',
      'Cartão <strong>Windows Update</strong>: lista de atualizações pendentes com checkboxes <code>.chk</code> em lote (KB, categoria, severidade, badge <code>Bloqueada</code>), ações <code>Bloquear</code>, <code>Desbloquear</code>, <code>Instalar</code> e <code>Discussão no Reddit</code>, aviso explícito de permissão de administrador (UAC) e veredito da Microsoft/IA',
      'Cartão <strong>Configurações & IAs</strong>: seletores de frequência (<code>Desligado</code> até <code>Toda semana</code>) e espera de relatos (<code>24 horas</code>, <code>3 dias</code>, <code>4 dias</code>), switches pílula para as 4 IAs (<code>Gemini</code>, <code>DeepSeek</code>, <code>Claude (Haiku)</code>, <code>ChatGPT</code>) com <code>Colar chave</code>, <code>Apagar</code> e <code>Pegar chave</code>, aviso dinâmico sobre cotas/junta de resultados e switch pílula da política do Windows Update (avisar antes de baixar e não trocar driver de vídeo)',
    ],
    render() {
      const nv = upd.nv;
      const win = upd.win;
      const activeAis = upd.ais.filter((a) => a.on);
      const activeWithKey = activeAis.filter((a) => a.hasKey);

      let aiHelp = '';
      if (activeWithKey.length === 0) {
        aiHelp = 'Sem chave, o veredito usa só as fontes oficiais: os problemas conhecidos da Microsoft e os da NVIDIA nas notas da versão.';
      } else if (activeWithKey.length === 1 && activeAis.length > 1) {
        aiHelp = 'Só uma das IAs marcadas tem chave: a pesquisa usa só ela.';
      } else if (activeWithKey.length === 1 && activeWithKey[0].id === 'gemini') {
        aiHelp = 'Chave guardada. O Gemini pesquisa os relatos com a busca do Google (megathreads do r/nvidia e r/Windows11, fórum da NVIDIA, Guru3D e notícias) e dá o veredito. A cota grátis passa de 500 pesquisas por dia.';
      } else if (activeWithKey.length === 1) {
        aiHelp = `Chave guardada. O ${activeWithKey[0].name} pesquisa os relatos com busca própria e dá o veredito. Cada pesquisa gasta um pouco do saldo da conta.`;
      } else {
        aiHelp = 'As IAs marcadas pesquisam ao mesmo tempo e o Prisma junta os resultados: os problemas sem repetir, a média da estimativa, e só recomenda instalar se todas recomendarem. Só o Gemini é grátis.';
      }

      const anySel = win.selIds.length > 0 && !upd.uacOp;
      const uacNote =
        upd.uacOp === 'install'
          ? 'Baixando e instalando... o Windows pede a permissão de administrador (UAC).'
          : upd.uacOp
            ? 'Aguardando a permissão de administrador (UAC)...'
            : 'Bloquear esconde a atualização no Windows Update até você desbloquear. Cada ação pede a permissão de administrador.';

      const headBadge = upd.running
        ? '<span class="badge cyan"><span class="dot"></span>Procurando…</span>'
        : nv.upToDate && win.updates.length === 0
          ? '<span class="badge ok"><span class="dot"></span>Tudo em dia</span>'
          : nv.verdict && !nv.verdict.recommend
            ? '<span class="badge rec"><span class="dot"></span>Melhor esperar</span>'
            : !nv.judged
              ? '<span class="badge warn"><span class="dot"></span>Aguardando relatos</span>'
              : '<span class="badge ok"><span class="dot"></span>Veredito pronto</span>';

      return `
        <div class="page-head">
          <div>
            <div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap;">
              <h1 class="page-title">Atualizações seguras</h1>
              ${headBadge}
            </div>
            <p class="page-sub">Avisa quando sai driver da NVIDIA ou atualização do Windows e diz se vale instalar, pelos relatos de quem já instalou.</p>
          </div>
          <div class="head-actions">
            <button class="btn primary" id="upd-check-now" ${upd.running ? 'disabled' : ''}>${upd.running ? 'Procurando…' : 'Conferir agora'}</button>
          </div>
        </div>

        <div style="font-size:12.5px;color:var(--muted);margin-top:-6px;">
          Última conferência: <strong style="color:var(--text2);font-weight:500;">${esc(upd.checkedText)}</strong>
        </div>

        <!-- Cartão 1: Driver NVIDIA -->
        <div class="card" style="display:flex;flex-direction:column;gap:12px;">
          <div style="display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap;">
            <div>
              <h3 class="card-title">Driver NVIDIA</h3>
              <div style="font-size:13px;color:var(--text);margin-top:4px;">
                Instalado: <strong>${esc(nv.installed)}</strong>
                <span style="color:var(--muted);margin:0 8px;">·</span>
                Mais novo: <strong>${esc(nv.newest)}</strong> <span style="color:var(--muted);">(${esc(nv.date)})</span>
              </div>
            </div>
            ${nv.upToDate ? '<span class="badge ok">Você já está no driver mais novo</span>' : '<span class="badge cyan">Nova versão disponível</span>'}
          </div>

          <div style="display:flex;gap:8px;flex-wrap:wrap;">
            <button class="btn sm" data-toast="Abre página de download do driver NVIDIA ${esc(nv.newest)}">Baixar</button>
            <button class="btn sm" data-toast="Abre PDF oficial de notas da versão NVIDIA ${esc(nv.newest)}">Notas da versão</button>
            <button class="btn sm" data-toast="Abre megathread do driver ${esc(nv.newest)} no r/nvidia">Discussão no Reddit</button>
          </div>

          ${!nv.upToDate ? renderWatchBlock(nv, 'NVIDIA', 'nv') : ''}
        </div>

        <!-- Cartão 2: Windows Update -->
        <div class="card" style="display:flex;flex-direction:column;gap:12px;">
          <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;">
            <h3 class="card-title">Windows Update</h3>
            ${
              win.updates.length === 0
                ? '<span class="badge ok">Nenhuma atualização pendente</span>'
                : `<span class="badge cyan">${win.updates.length} ${win.updates.length === 1 ? 'pendente' : 'pendentes'}</span>`
            }
          </div>

          ${
            win.updates.length > 0
              ? `<div style="display:flex;flex-direction:column;gap:5px;">
                  ${win.updates
                    .map((u) => {
                      const on = win.selIds.includes(u.id);
                      return `
                        <div class="list-item ${on ? 'active' : ''}" data-upd-u="${esc(u.id)}" style="padding:8px 11px;">
                          <span class="chk ${on ? 'on' : ''}">${on ? '✓' : ''}</span>
                          <div style="flex:1;min-width:0;">
                            <div style="font-size:13.5px;color:${u.hidden ? 'var(--muted)' : 'var(--text)'};white-space:nowrap;overflow:hidden;text-overflow:ellipsis;" title="${esc(u.title)}">${esc(u.title)}</div>
                            <div style="font-size:12px;color:var(--muted);margin-top:2px;">${esc(u.kb)} · ${esc(u.cat)} · ${esc(u.sev)}</div>
                          </div>
                          ${u.hidden ? '<span class="badge warn" style="height:20px;font-size:11px;flex:none;">Bloqueada</span>' : ''}
                        </div>`;
                    })
                    .join('')}
                </div>`
              : '<div style="font-size:13px;color:var(--ok);">Nenhuma atualização pendente no Windows Update.</div>'
          }

          <div style="display:flex;gap:8px;flex-wrap:wrap;align-items:center;">
            <button class="btn sm" id="upd-win-hide" ${anySel ? '' : 'disabled'}>Bloquear</button>
            <button class="btn sm" id="upd-win-show" ${anySel ? '' : 'disabled'}>Desbloquear</button>
            <button class="btn sm ok" id="upd-win-inst" ${anySel ? '' : 'disabled'}>Instalar</button>
            <button class="btn sm" data-toast="Abre megathread do Patch Tuesday no r/Windows11">Discussão no Reddit</button>
          </div>

          ${
            upd.uacOp
              ? `<div class="warn-banner" style="margin:0;justify-content:space-between;">
                  <span><strong>UAC / Administrador:</strong> ${esc(uacNote)}</span>
                  <button class="btn sm" id="upd-uac-done">Concluir simulação</button>
                </div>`
              : `<div style="font-size:12px;color:var(--muted);">${esc(uacNote)}</div>`
          }

          ${win.updates.length > 0 ? renderWatchBlock(win, 'Microsoft', 'win') : ''}
        </div>

        <!-- Cartão 3: Configurações & IAs -->
        <div class="card" style="display:flex;flex-direction:column;gap:14px;">
          <h3 class="card-title">Configurações &amp; IAs</h3>

          <div class="grid-2" style="gap:12px;">
            <div>
              <div style="font-size:12px;color:var(--muted);margin-bottom:6px;">Conferir automaticamente</div>
              <div class="tabs">
                ${UPD_EVERY.map((lbl, idx) => `<button class="tab-btn ${upd.everyIdx === idx ? 'active' : ''}" data-upd-every="${idx}">${lbl}</button>`).join('')}
              </div>
            </div>
            <div>
              <div style="font-size:12px;color:var(--muted);margin-bottom:6px;">Esperar relatos por</div>
              <div class="tabs">
                ${UPD_WAIT.map((lbl, idx) => `<button class="tab-btn ${upd.waitIdx === idx ? 'active' : ''}" data-upd-wait="${idx}">${lbl}</button>`).join('')}
              </div>
            </div>
          </div>

          <div>
            <div style="font-size:12px;color:var(--muted);margin-bottom:8px;">Pesquisar relatos com IAs</div>
            <div class="grid-2" style="gap:10px;">
              ${upd.ais
                .map(
                  (ai) => `
                <div class="card" style="padding:11px 13px;background:${ai.on ? 'var(--card2)' : 'var(--bg)'};border-color:${ai.on ? 'var(--accent-bd)' : 'var(--border)'};display:flex;flex-direction:column;gap:8px;">
                  <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;">
                    <div style="display:flex;align-items:center;gap:7px;flex-wrap:wrap;">
                      <strong style="font-size:13.5px;color:var(--text);">${esc(ai.name)}</strong>
                      <span class="badge ${ai.id === 'gemini' ? 'ok' : ''}" style="height:19px;font-size:10.5px;">${esc(ai.badge)}</span>
                    </div>
                    <div class="switch ${ai.on ? 'on' : ''}" data-upd-ai="${ai.id}" style="cursor:pointer;"></div>
                  </div>
                  <div style="display:flex;align-items:center;justify-content:space-between;gap:6px;flex-wrap:wrap;">
                    <span style="font-size:11.5px;color:${ai.hasKey ? 'var(--ok)' : 'var(--muted)'};">${ai.hasKey ? '● Chave guardada' : '○ Sem chave'}</span>
                    <div style="display:flex;gap:5px;flex-wrap:wrap;">
                      <button class="btn sm" data-upd-paste="${ai.id}" style="height:26px;padding:0 9px;font-size:11.5px;">Colar chave</button>
                      <button class="btn sm" data-upd-del="${ai.id}" ${ai.hasKey ? '' : 'disabled'} style="height:26px;padding:0 9px;font-size:11.5px;">Apagar</button>
                      <button class="btn sm" data-toast="Abre página de API key: ${esc(ai.name)}" style="height:26px;padding:0 9px;font-size:11.5px;color:var(--accent);">${esc(ai.getLbl)}</button>
                    </div>
                  </div>
                </div>`
                )
                .join('')}
            </div>
            <div style="font-size:12px;color:var(--muted);margin-top:8px;line-height:1.45;">${esc(aiHelp)}</div>
          </div>

          <div class="switch-tile ${upd.policy ? 'on' : ''}" id="upd-policy-toggle" style="padding:11px 14px;">
            <div>
              <div class="st-title">Avisar antes de baixar atualizações do Windows e não trocar o driver de vídeo pelo Windows Update</div>
              <div class="st-sub">Usa a política do próprio Windows (pede administrador / UAC) e desfaz ao desmarcar. O serviço do Windows Update continua ligado.</div>
            </div>
            <div class="switch ${upd.policy ? 'on' : ''}"></div>
          </div>

          <div style="font-size:12px;color:var(--muted);">
            A % sem problemas é uma estimativa da IA a partir das reclamações nos fóruns: não existe essa estatística oficial.
          </div>
        </div>
      `;
    },
    bind(el, ctx) {
      el.querySelector('#upd-check-now')?.addEventListener('click', () => {
        upd.running = true;
        ctx.toast('Conferindo driver NVIDIA e Windows Update…');
        ctx.rerender();
        setTimeout(() => {
          upd.running = false;
          upd.checkedText = 'Agora mesmo';
          ctx.rerender();
        }, 700);
      });
      el.querySelectorAll('[data-upd-now]').forEach((b) =>
        b.addEventListener('click', () => {
          const k = b.dataset.updNow;
          const seed = updSeed();
          if (k === 'nv') {
            upd.nv.judged = true;
            upd.nv.verdict = seed.nv.verdict;
          } else {
            upd.win.judged = true;
            upd.win.verdict = seed.win.verdict;
          }
          ctx.toast('Pesquisa imediata concluída');
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-upd-u]').forEach((row) =>
        row.addEventListener('click', () => {
          const id = row.dataset.updU;
          if (upd.win.selIds.includes(id)) upd.win.selIds = upd.win.selIds.filter((x) => x !== id);
          else upd.win.selIds.push(id);
          ctx.rerender();
        })
      );
      el.querySelector('#upd-win-hide')?.addEventListener('click', () => {
        upd.win.updates.forEach((u) => { if (upd.win.selIds.includes(u.id)) u.hidden = true; });
        upd.uacOp = 'hide';
        ctx.toast('Solicitando permissão de administrador (UAC) para bloquear…');
        ctx.rerender();
      });
      el.querySelector('#upd-win-show')?.addEventListener('click', () => {
        upd.win.updates.forEach((u) => { if (upd.win.selIds.includes(u.id)) u.hidden = false; });
        upd.uacOp = 'show';
        ctx.toast('Solicitando permissão de administrador (UAC) para desbloquear…');
        ctx.rerender();
      });
      el.querySelector('#upd-win-inst')?.addEventListener('click', () => {
        upd.uacOp = 'install';
        ctx.toast('Baixando e instalando via Windows Update (UAC)…');
        ctx.rerender();
      });
      el.querySelector('#upd-uac-done')?.addEventListener('click', () => {
        upd.uacOp = null;
        ctx.toast('Pronto');
        ctx.rerender();
      });
      el.querySelectorAll('[data-upd-every]').forEach((b) =>
        b.addEventListener('click', () => {
          upd.everyIdx = +b.dataset.updEvery;
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-upd-wait]').forEach((b) =>
        b.addEventListener('click', () => {
          upd.waitIdx = +b.dataset.updWait;
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-upd-ai]').forEach((sw) =>
        sw.addEventListener('click', () => {
          const ai = upd.ais.find((a) => a.id === sw.dataset.updAi);
          if (ai) ai.on = !ai.on;
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-upd-paste]').forEach((b) =>
        b.addEventListener('click', () => {
          const ai = upd.ais.find((a) => a.id === b.dataset.updPaste);
          if (ai) {
            ai.hasKey = true;
            ai.on = true;
            ctx.toast(`Chave do ${ai.name} guardada`);
            ctx.rerender();
          }
        })
      );
      el.querySelectorAll('[data-upd-del]').forEach((b) =>
        b.addEventListener('click', () => {
          const ai = upd.ais.find((a) => a.id === b.dataset.updDel);
          if (ai) {
            ai.hasKey = false;
            ctx.toast(`Chave do ${ai.name} apagada`);
            ctx.rerender();
          }
        })
      );
      el.querySelector('#upd-policy-toggle')?.addEventListener('click', () => {
        upd.policy = !upd.policy;
        ctx.toast(upd.policy ? 'Política do Windows Update ativada (via UAC)' : 'Política do Windows Update desfeita');
        ctx.rerender();
      });
    },
  };

  return {
    screens: [screenCopies, screenBackup, screenUpdates],
  };
})();

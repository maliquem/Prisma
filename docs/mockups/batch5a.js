// Lote 5A — Mockups 100% fiéis às funções reais de:
// 1) Som (src/pages/volume.rs + src/pages/equalizer.rs)
// 2) Controles (src/pages/controllers.rs + src/pages/pad_profiles.rs + src/pages/pad_hide.rs)
// 3) Atalhos (src/pages/shortcuts.rs)
// 4) Lembretes (src/pages/reminders.rs)
// 5) Widget (src/pages/widget.rs + src/overlays.rs)

window.PRISMA_BATCH5A = (() => {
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

  const swHtml = (on, attrs = '') =>
    `<div class="switch ${on ? 'on' : ''}" ${attrs}></div>`;

  const DAYS_SHORT = ['Dom', 'Seg', 'Ter', 'Qua', 'Qui', 'Sex', 'Sáb'];

  // ============================================================================
  // 1. SOM (src/pages/volume.rs + src/pages/equalizer.rs)
  // ============================================================================
  const VOL_OUTPUTS = [
    { id: 'out-dac', name: 'Alto-falantes (USB Audio DAC)', rate: 48, ch: 8, chLabel: '7.1', spatial: '' },
    { id: 'out-headset', name: 'Fones (HyperX Cloud II Wireless)', rate: 48, ch: 2, chLabel: 'estéreo', spatial: '' },
    { id: 'out-hdmi', name: 'LG OLED C3 (NVIDIA High Definition Audio)', rate: 48, ch: 6, chLabel: '5.1', spatial: 'Dolby Atmos for Home Theater' },
  ];
  const VOL_INPUTS = [
    { id: 'in-quad', name: 'Microfone (HyperX QuadCast S)' },
    { id: 'in-headset', name: 'Microfone (HyperX Cloud II Wireless)' },
  ];

  const eqSeedProfiles = () => ({
    'out-dac': [
      {
        name: 'Música Quente',
        graphic: [],
        preamp: -3.5,
        limiter: true,
        protect: true,
        filters: [
          { on: true, kind: 'LowShelf', freq: 85, gain: 3.5, q: 0.7 },
          { on: true, kind: 'Peak', freq: 240, gain: -2.0, q: 1.4 },
          { on: true, kind: 'Peak', freq: 3200, gain: 2.5, q: 1.1 },
          { on: true, kind: 'HighShelf', freq: 9500, gain: 1.8, q: 0.7 },
        ],
        channels: {
          FL: { gain: 0.0, delay: 0.0 },
          FR: { gain: 0.0, delay: 0.0 },
          C: { gain: 1.5, delay: 0.6 },
          LFE: { gain: 2.0, delay: 1.2 },
          RL: { gain: -1.0, delay: 2.4 },
          RR: { gain: -1.0, delay: 2.4 },
          SL: { gain: -0.5, delay: 1.8 },
          SR: { gain: -0.5, delay: 1.8 },
        },
      },
      {
        name: 'FPS Passos',
        graphic: [0, 0, -2.5, -3.0, -1.5, 1.0, 3.5, 4.5, 3.0, 1.0],
        preamp: -4.5,
        limiter: true,
        protect: true,
        filters: [
          { on: true, kind: 'HighPass', freq: 70, gain: 0, q: 0.7 },
          { on: true, kind: 'Peak', freq: 2400, gain: 4.0, q: 1.8 },
          { on: true, kind: 'Peak', freq: 5800, gain: 3.0, q: 1.5 },
        ],
        channels: {},
      },
    ],
    'out-headset': [
      {
        name: 'Gráfico 31 bandas',
        graphic: [
          2.0, 2.5, 3.0, 2.5, 1.5, 0.5, 0.0, -0.5, -1.0, -1.5,
          -1.5, -1.0, -0.5, 0.0, 0.5, 0.5, 1.0, 1.5, 2.0, 2.5,
          3.0, 3.0, 2.5, 2.0, 1.5, 1.0, 1.5, 2.0, 1.5, 1.0, 0.5,
        ],
        preamp: -3.0,
        limiter: true,
        protect: true,
        filters: [],
        channels: {},
      },
    ],
    'out-hdmi': [],
  });

  const volAppsSeed = () => [
    { exe: 'Cyberpunk2077.exe', name: 'Cyberpunk 2077', status: 'focus', vol: 82, muted: false, pinned: true, eq: true, output: 'out-dac', input: '' },
    { exe: 'Spotify.exe', name: 'Spotify', status: 'playing', vol: 48, muted: false, pinned: true, eq: true, output: '', input: '' },
    { exe: 'Discord.exe', name: 'Discord', status: 'playing', vol: 90, muted: false, pinned: false, eq: false, output: 'out-headset', input: 'in-quad' },
    { exe: 'chrome.exe', name: 'Google Chrome', status: 'muted', vol: 65, muted: true, pinned: false, eq: false, output: '', input: '' },
    { exe: 'obs64.exe', name: 'OBS Studio', status: 'stopped', vol: 100, muted: false, pinned: false, eq: false, output: '', input: 'in-quad' },
    { exe: 'pcsx2-qt.exe', name: 'PCSX2', status: 'pinned_closed', vol: 70, muted: false, pinned: true, eq: false, output: 'out-dac', input: '' },
  ];

  const volKeysSeed = () => [
    { key: 'Ctrl + Shift + F9', output: 'out-dac', input: 'in-quad', eq: 'Música Quente' },
    { key: 'Ctrl + Shift + F10', output: 'out-headset', input: 'in-headset', eq: 'Gráfico 31 bandas' },
  ];

  const vol = {
    tab: 0, // 0 Programas, 1 Equalizador
    mods: { ctrl: true, shift: false, alt: true },
    step: 5,
    osd: true,
    keepAwake: 1, // 0 Desligado, 1 Silêncio puro, 2 Sinal inaudível
    hkConflict: false,
    sndKeys: volKeysSeed(),
    recordingSndKey: null,
    apps: volAppsSeed(),
    eq: {
      devId: 'out-dac',
      profilesByDev: eqSeedProfiles(),
      activeProfByDev: { 'out-dac': 'Música Quente', 'out-headset': 'Gráfico 31 bandas', 'out-hdmi': '' },
      graphic: false,
      graphicCount: 10,
      compare: false,
      channel: 'Todos',
      selBand: 0,
      namingMode: null, // null | 'new' | 'rename' | 'dup'
      namingText: '',
      apoRegistered: true,
      apoActiveByDev: { 'out-dac': true, 'out-headset': true, 'out-hdmi': false },
      apoNeedsRefresh: false,
      apoBusy: false,
      modal: null, // null | 'apo-install' | 'apo-remove' | 'del-prof'
    },
  };

  const EQ_KINDS = [
    ['Peak', 'Pico'],
    ['LowShelf', 'Grave (prateleira)'],
    ['HighShelf', 'Agudo (prateleira)'],
    ['LowPass', 'Passa-baixa'],
    ['HighPass', 'Passa-alta'],
  ];

  function eqCurrentProfile() {
    const devId = vol.eq.devId;
    const pName = vol.eq.activeProfByDev[devId] || '';
    if (!pName) return null;
    const list = vol.eq.profilesByDev[devId] || [];
    return list.find((p) => p.name === pName) || null;
  }

  function eqResponseDb(prof, freq) {
    if (!prof) return 0;
    let db = prof.preamp || 0;
    if (vol.eq.graphic && prof.graphic.length) {
      const n = prof.graphic.length;
      const logF = Math.log10(freq / 20) / Math.log10(1000);
      const pos = Math.max(0, Math.min(n - 1, logF * (n - 1)));
      const i0 = Math.floor(pos);
      const i1 = Math.min(n - 1, i0 + 1);
      const frac = pos - i0;
      db += prof.graphic[i0] * (1 - frac) + prof.graphic[i1] * frac;
      return Math.max(-15, Math.min(15, db));
    }
    for (const f of prof.filters || []) {
      if (!f.on) continue;
      const ratio = freq / Math.max(20, f.freq);
      const oct = Math.log2(ratio);
      if (f.kind === 'Peak') {
        const w = 1 / Math.max(0.2, f.q);
        db += f.gain * Math.exp(-(oct * oct) / (2 * w * w));
      } else if (f.kind === 'LowShelf') {
        db += f.gain / (1 + Math.exp(oct * 2.4));
      } else if (f.kind === 'HighShelf') {
        db += f.gain / (1 + Math.exp(-oct * 2.4));
      } else if (f.kind === 'LowPass' && ratio > 1) {
        db -= 12 * Math.max(0, oct);
      } else if (f.kind === 'HighPass' && ratio < 1) {
        db -= 12 * Math.max(0, -oct);
      }
    }
    return Math.max(-15, Math.min(15, db));
  }

  function renderEqCurveSvg(prof) {
    const w = 780;
    const h = 210;
    const padL = 44;
    const padR = 16;
    const padT = 14;
    const padB = 26;
    const gw = w - padL - padR;
    const gh = h - padT - padB;
    const fx = (f) => padL + gw * (Math.log(f / 20) / Math.log(1000));
    const dy = (db) => padT + gh * (0.5 - db / 30);
    const y0 = dy(0);

    const freqs = [50, 100, 200, 500, 1000, 2000, 5000, 10000];
    const dbs = [-12, -6, 0, 6, 12];
    const stroke = vol.eq.compare ? '#848ea3' : '#72c6ff';

    let pathD = '';
    let areaD = '';
    const pts = [];
    const steps = 110;
    for (let i = 0; i <= steps; i++) {
      const t = i / steps;
      const f = 20 * Math.pow(1000, t);
      const db = eqResponseDb(prof, f);
      const x = +(padL + gw * t).toFixed(1);
      const y = +dy(db).toFixed(1);
      pts.push([x, y]);
      pathD += (i === 0 ? 'M' : 'L') + x + ',' + y + ' ';
    }
    areaD = `${pathD} L${(padL + gw).toFixed(1)},${y0.toFixed(1)} L${padL},${y0.toFixed(1)} Z`;

    let pointsHtml = '';
    if (prof && vol.eq.graphic && prof.graphic.length) {
      const n = prof.graphic.length;
      pointsHtml = prof.graphic
        .map((g, i) => {
          const f = 20 * Math.pow(1000, (i + 0.5) / (n + 0.2));
          const x = +fx(f).toFixed(1);
          const yy = +dy(g).toFixed(1);
          return `<line x1="${x}" y1="${y0.toFixed(1)}" x2="${x}" y2="${yy}" stroke="${stroke}" stroke-width="3" stroke-linecap="round"/>
                  <circle cx="${x}" cy="${yy}" r="4.2" fill="#eef1f7" stroke="#0f1217" stroke-width="1.3"/>`;
        })
        .join('');
    } else if (prof && !vol.eq.graphic) {
      pointsHtml = (prof.filters || [])
        .map((f, i) => {
          const x = +fx(f.freq).toFixed(1);
          const yy = +dy(f.kind === 'LowPass' || f.kind === 'HighPass' ? 0 : f.gain).toFixed(1);
          const sel = i === vol.eq.selBand;
          const col = !f.on ? '#848ea3' : sel ? '#eef1f7' : stroke;
          return `${sel ? `<circle cx="${x}" cy="${yy}" r="11" fill="rgba(114,198,255,0.22)"/>` : ''}
                  <circle cx="${x}" cy="${yy}" r="${sel ? 6.5 : 5}" fill="${col}" stroke="#0f1217" stroke-width="1.5"/>
                  <text x="${x}" y="${yy - 10}" text-anchor="middle" fill="#b9c1cf" font-size="10.5" font-weight="600">${i + 1}</text>`;
        })
        .join('');
    }

    return `
      <svg viewBox="0 0 ${w} ${h}" style="width:100%;height:210px;display:block;background:var(--bg);border:1px solid var(--border);border-radius:10px;">
        ${freqs
          .map((f) => {
            const x = fx(f).toFixed(1);
            const lbl = f >= 1000 ? `${f / 1000}k` : String(f);
            return `<line x1="${x}" y1="${padT}" x2="${x}" y2="${padT + gh}" stroke="#252c3b" stroke-width="1"/>
                    <text x="${x}" y="${h - 8}" text-anchor="middle" fill="#848ea3" font-size="10.5">${lbl}</text>`;
          })
          .join('')}
        ${dbs
          .map((d) => {
            const y = dy(d).toFixed(1);
            return `<line x1="${padL}" y1="${y}" x2="${padL + gw}" y2="${y}" stroke="${d === 0 ? '#3f4b63' : '#252c3b'}" stroke-width="${d === 0 ? 1.3 : 1}"/>
                    <text x="${padL - 8}" y="${+y + 4}" text-anchor="end" fill="#848ea3" font-size="10.5">${d > 0 ? `+${d}` : d}</text>`;
          })
          .join('')}
        <path d="${areaD}" fill="${vol.eq.compare ? 'rgba(132,142,163,0.08)' : 'rgba(114,198,255,0.12)'}"/>
        <path d="${pathD}" fill="none" stroke="${stroke}" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"/>
        ${pointsHtml}
        ${!prof ? `<text x="${padL + gw / 2}" y="${padT + gh / 2 - 6}" text-anchor="middle" fill="#b9c1cf" font-size="12.5">Plano: escolha ou crie um perfil para editar a curva.</text>` : ''}
      </svg>`;
  }

  const screenVolume = {
    id: 'volume',
    label: '1. Som',
    navPage: 'Volume',
    source: 'src/pages/volume.rs + src/pages/equalizer.rs',
    states: [
      {
        id: 'mixer',
        label: 'Programas e atalhos',
        apply() {
          vol.tab = 0;
          vol.hkConflict = false;
          vol.recordingSndKey = null;
          vol.sndKeys = volKeysSeed();
          vol.apps = volAppsSeed();
          vol.eq.modal = null;
        },
      },
      {
        id: 'eq-param',
        label: 'Equalizador paramétrico (7.1)',
        apply() {
          vol.tab = 1;
          vol.eq.devId = 'out-dac';
          vol.eq.profilesByDev = eqSeedProfiles();
          vol.eq.activeProfByDev['out-dac'] = 'Música Quente';
          vol.eq.graphic = false;
          vol.eq.compare = false;
          vol.eq.namingMode = null;
          vol.eq.apoRegistered = true;
          vol.eq.apoActiveByDev['out-dac'] = true;
          vol.eq.apoNeedsRefresh = false;
          vol.eq.modal = null;
        },
      },
      {
        id: 'eq-graphic',
        label: 'Equalizador gráfico (31 bandas)',
        apply() {
          vol.tab = 1;
          vol.eq.devId = 'out-headset';
          vol.eq.profilesByDev = eqSeedProfiles();
          vol.eq.activeProfByDev['out-headset'] = 'Gráfico 31 bandas';
          vol.eq.graphic = true;
          vol.eq.graphicCount = 31;
          vol.eq.compare = false;
          vol.eq.namingMode = null;
          vol.eq.apoRegistered = true;
          vol.eq.apoActiveByDev['out-headset'] = true;
          vol.eq.modal = null;
        },
      },
      {
        id: 'eq-spatial-uac',
        label: 'Som espacial + modal APO',
        apply() {
          vol.tab = 1;
          vol.eq.devId = 'out-hdmi';
          vol.eq.activeProfByDev['out-hdmi'] = '';
          vol.eq.apoRegistered = false;
          vol.eq.apoActiveByDev['out-hdmi'] = false;
          vol.eq.modal = 'apo-install';
        },
      },
      {
        id: 'empty',
        label: 'Mixer vazio (sem áudio)',
        apply() {
          vol.tab = 0;
          vol.apps = [];
          vol.sndKeys = [];
          vol.eq.modal = null;
        },
      },
    ],
    audit: [
      {
        area: 'Aba Programas (volume.rs)',
        items: [
          'Cartão <code>Modificador</code> (<code>Ctrl</code>, <code>Shift</code>, <code>Alt</code>, 1 ou 2 combinados) + aviso de atalho em uso',
          'Cartão <code>Passo</code> (<code>2%</code>, <code>5%</code>, <code>10% por toque</code>) + switch pílula <code>Mostrar aviso na tela</code> (OSD)',
          'Cartão <code>Manter o som acordado</code> (<code>Desligado</code>, <code>Silêncio puro</code>, <code>Sinal inaudível</code>) com badge <code>Ativo</code> e pausa automática após 10 min',
          '<code>Atalhos de aparelho padrão</code>: gravação de tecla, troca conjunta de <code>Saída</code>, <code>Entrada</code> e perfil do <code>EQ</code>',
          'Lista <code>Programas</code>: ordenação com fixos primeiro, badges <code>Em foco</code> / <code>Tocando</code> / <code>Mudo</code> / <code>Fixo, fechado</code> / <code>EQ</code> / <code>Padrão</code>, botão fixar (alfinete), slider + %, botão mudo, seletores de Saída e Entrada por app e <code>+ Adicionar</code>',
        ],
      },
      {
        area: 'Aba Equalizador (equalizer.rs)',
        items: [
          'Seletor de aparelho de saída + formato (kHz e canais <code>estéreo</code> / <code>5.1</code> / <code>7.1</code>) + seletor de perfil (<code>Plano</code>, perfis, <code>+ Novo perfil…</code>) + menu <code>Renomear</code>, <code>Duplicar</code>, <code>Importar…</code>, <code>Exportar…</code>, <code>Apagar</code>',
          'Cartão <code>Motor do equalizador</code> (APO): estados <code>Não instalado</code>, <code>Desligado</code>, <code>EQ · Ativo</code>, <code>Atualizar</code>, conflito de <code>Som espacial</code> e confirmação UAC',
          'Curva SVG 20 Hz–20 kHz (±15 dB) em modo <code>Paramétrico</code> (até 10 bandas, tipos Pico/Grave/Agudo/Passa-baixa/Passa-alta, Frequência, Ganho, Q) ou <code>Gráfico</code> (10/15/31 bandas + Zerar)',
          '<code>Pré-amplificação (dB)</code>, switches pílula <code>Limitador</code> e <code>Proteção (&lt;20 Hz / &gt;20 kHz)</code>, <code>Comparar sem EQ</code> e aviso de distorção',
          'Cartão <code>Canais</code> (5.1 / 7.1): ganho em dB e atraso em ms por caixa + botão <code>mmsys.cpl</code>',
        ],
      },
    ],
    render() {
      const hasAnyEq = Object.values(vol.eq.profilesByDev).some((l) => l.length > 0) || vol.apps.some((a) => a.eq);
      const activeMods = [vol.mods.ctrl && 'Ctrl', vol.mods.shift && 'Shift', vol.mods.alt && 'Alt'].filter(Boolean);

      let bodyHtml = '';
      if (vol.tab === 0) {
        const sortedApps = [...vol.apps].sort((a, b) => Number(b.pinned) - Number(a.pinned) || a.name.localeCompare(b.name));
        bodyHtml = `
          <div class="grid-3">
            <div class="card active-cyan" style="display:flex;flex-direction:column;gap:10px;">
              <div style="font-size:12.5px;color:var(--text2);">Modificador (pode combinar dois)</div>
              <div style="display:flex;gap:8px;">
                ${['ctrl', 'shift', 'alt']
                  .map((k) => {
                    const lbl = k === 'ctrl' ? 'Ctrl' : k === 'shift' ? 'Shift' : 'Alt';
                    const on = vol.mods[k];
                    return `<button class="btn ${on ? 'ok' : ''}" data-vol-mod="${k}" style="flex:1;${on ? 'border-color:var(--accent-bd);background:var(--accent-bg);color:var(--accent);' : ''}">${lbl}</button>`;
                  })
                  .join('')}
              </div>
              <div style="font-size:12.5px;color:var(--text2);">Agora: <strong style="color:var(--text);">${esc(activeMods.join(' + '))}</strong> + tecla de volume ou mudo</div>
              ${vol.hkConflict ? '<div style="font-size:11.5px;color:var(--warn);">Aumentar volume: combinação já em uso por outro programa.</div>' : ''}
            </div>

            <div class="card" style="display:flex;flex-direction:column;gap:10px;">
              <div style="font-size:12.5px;color:var(--text2);">Passo</div>
              <select class="select" id="vol-step-sel">
                <option value="2" ${vol.step === 2 ? 'selected' : ''}>2% por toque</option>
                <option value="5" ${vol.step === 5 ? 'selected' : ''}>5% por toque</option>
                <option value="10" ${vol.step === 10 ? 'selected' : ''}>10% por toque</option>
              </select>
              <label class="switch-wrap" id="vol-osd-sw" style="justify-content:space-between;padding-top:4px;">
                <span>Mostrar aviso na tela</span>
                ${swHtml(vol.osd)}
              </label>
            </div>

            <div class="card ${vol.keepAwake !== 0 ? 'active-ok' : ''}" style="display:flex;flex-direction:column;gap:8px;">
              <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;">
                <span style="font-size:12.5px;color:var(--text2);">Manter o som acordado</span>
                ${vol.keepAwake !== 0 ? '<span class="badge ok">Ativo</span>' : '<span class="badge">Desligado</span>'}
              </div>
              <select class="select" id="vol-keep-sel">
                <option value="0" ${vol.keepAwake === 0 ? 'selected' : ''}>Desligado</option>
                <option value="1" ${vol.keepAwake === 1 ? 'selected' : ''}>Silêncio puro</option>
                <option value="2" ${vol.keepAwake === 2 ? 'selected' : ''}>Sinal inaudível</option>
              </select>
              <div style="font-size:11.5px;color:var(--muted);line-height:1.35;">Evita o corte no começo do som em HDMI e Dolby. Para sozinho depois de 10 minutos sem uso.</div>
            </div>
          </div>

          <div class="card" style="display:flex;flex-direction:column;gap:10px;">
            <div class="card-head" style="margin-bottom:0;">
              <h3 class="card-title">Atalhos de aparelho padrão</h3>
              <button class="btn sm" id="vol-sndk-add" ${vol.sndKeys.length >= 6 ? 'disabled' : ''}>Adicionar</button>
            </div>
            ${
              vol.sndKeys.length === 0
                ? '<div style="font-size:12.5px;color:var(--muted);">Cada atalho troca a saída e a entrada padrão do Windows de uma vez e, se quiser, o perfil do equalizador da saída. Use Adicionar.</div>'
                : `<div style="display:flex;flex-direction:column;gap:8px;">
                    ${vol.sndKeys
                      .map((sk, idx) => {
                        const rec = vol.recordingSndKey === idx;
                        const profs = sk.output ? vol.eq.profilesByDev[sk.output] || [] : [];
                        return `
                          <div style="background:var(--bg);border:1px solid var(--line);border-radius:10px;padding:10px 12px;display:flex;flex-direction:column;gap:8px;">
                            <div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap;">
                              <button class="hotkey-box ${rec ? 'rec' : ''}" data-vol-sk-hk="${idx}" style="min-width:175px;">
                                <span>${rec ? 'Aperte a combinação…' : esc(sk.key || 'Sem atalho')}</span>
                              </button>
                              <div style="display:flex;align-items:center;gap:6px;flex:1;min-width:210px;">
                                <span style="font-size:12px;color:var(--muted);width:48px;flex:none;">Saída</span>
                                <select class="select" data-vol-sk-out="${idx}">
                                  <option value="">Não mudar</option>
                                  ${VOL_OUTPUTS.map((d) => `<option value="${d.id}" ${sk.output === d.id ? 'selected' : ''}>${esc(d.name)}</option>`).join('')}
                                </select>
                              </div>
                              <div style="display:flex;align-items:center;gap:6px;flex:1;min-width:210px;">
                                <span style="font-size:12px;color:var(--muted);width:50px;flex:none;">Entrada</span>
                                <select class="select" data-vol-sk-in="${idx}">
                                  <option value="">Não mudar</option>
                                  ${VOL_INPUTS.map((d) => `<option value="${d.id}" ${sk.input === d.id ? 'selected' : ''}>${esc(d.name)}</option>`).join('')}
                                </select>
                              </div>
                              <button class="btn sm danger" data-vol-sk-del="${idx}" title="Remover atalho">✕</button>
                            </div>
                            <div style="display:flex;align-items:center;gap:8px;padding-left:185px;flex-wrap:wrap;">
                              <span style="font-size:12px;color:${sk.eq ? 'var(--violet)' : 'var(--muted)'};font-weight:${sk.eq ? '600' : '400'};width:48px;">EQ</span>
                              <select class="select" data-vol-sk-eq="${idx}" style="max-width:280px;" ${!sk.output ? 'disabled' : ''}>
                                <option value="">Não mudar</option>
                                ${profs.map((p) => `<option value="${esc(p.name)}" ${sk.eq === p.name ? 'selected' : ''}>${esc(p.name)}</option>`).join('')}
                              </select>
                            </div>
                          </div>`;
                      })
                      .join('')}
                  </div>`
            }
          </div>

          <div class="card" style="display:flex;flex-direction:column;gap:10px;">
            <div class="card-head" style="margin-bottom:0;">
              <div style="display:flex;align-items:center;gap:8px;">
                <h3 class="card-title">Programas</h3>
                ${hasAnyEq ? '<span class="badge violet">EQ · Ativo</span>' : ''}
              </div>
              <button class="btn sm primary" id="vol-app-add">+ Adicionar</button>
            </div>
            ${
              sortedApps.length === 0
                ? '<div style="padding:18px 6px;font-size:13.5px;color:var(--muted);">Nenhum programa com som agora.</div>'
                : `<div style="display:flex;flex-direction:column;gap:8px;">
                    ${sortedApps
                      .map((a) => {
                        const st =
                          a.status === 'focus'
                            ? ['Em foco', 'cyan']
                            : a.status === 'playing'
                              ? ['Tocando', 'ok']
                              : a.status === 'muted'
                                ? ['Mudo', 'rec']
                                : a.status === 'pinned_closed'
                                  ? ['Fixo, fechado', '']
                                  : ['Parado', ''];
                        return `
                          <div style="background:${a.status === 'focus' ? 'rgba(114,198,255,0.06)' : 'var(--bg)'};border:1px solid ${a.status === 'focus' ? 'var(--accent-bd)' : 'var(--line)'};border-radius:10px;padding:11px 13px;display:flex;flex-direction:column;gap:9px;">
                            <div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap;">
                              <span class="app-ico sm">${esc(a.name.slice(0, 2).toUpperCase())}</span>
                              <div style="min-width:170px;flex:0 0 200px;">
                                <div style="font-size:13.5px;font-weight:600;color:var(--text);">${esc(a.name)}</div>
                                <div style="display:flex;align-items:center;gap:5px;margin-top:3px;flex-wrap:wrap;">
                                  <span class="badge ${st[1]}" style="height:19px;font-size:10.5px;">${st[0]}</span>
                                  ${a.eq ? '<span class="badge violet" style="height:19px;font-size:10.5px;">EQ</span>' : ''}
                                  ${a.status !== 'pinned_closed' && !a.output && a.status !== 'focus' && !a.muted ? '<span class="badge cyan" style="height:19px;font-size:10.5px;">Padrão</span>' : ''}
                                </div>
                              </div>
                              <button class="btn sm ${a.pinned ? 'ok' : ''}" data-vol-pin="${esc(a.exe)}" title="Fixar na lista (guarda volume, saída e entrada)">${a.pinned ? '📌 Fixo' : 'Fixar'}</button>
                              <div style="flex:1;min-width:160px;display:flex;align-items:center;gap:10px;">
                                <input class="p-slider" type="range" min="0" max="100" value="${a.vol}" data-vol-slider="${esc(a.exe)}">
                                <span style="width:42px;text-align:right;font-weight:600;font-size:13px;color:${a.muted ? 'var(--rec)' : a.vol >= 85 || a.status === 'focus' ? 'var(--accent)' : 'var(--text)'};">${a.vol}%</span>
                              </div>
                              ${
                                a.status !== 'pinned_closed'
                                  ? `<button class="btn sm ${a.muted ? 'danger' : ''}" data-vol-mute="${esc(a.exe)}">${a.muted ? '🔇 Mudo' : '🔊 Som'}</button>`
                                  : ''
                              }
                            </div>
                            <div class="grid-2" style="gap:10px;align-items:center;">
                              <div style="display:flex;align-items:center;gap:8px;">
                                <span style="font-size:12px;color:var(--muted);width:46px;flex:none;">Saída</span>
                                <select class="select" data-vol-app-out="${esc(a.exe)}">
                                  <option value="">Padrão do Windows</option>
                                  ${VOL_OUTPUTS.map((d) => `<option value="${d.id}" ${a.output === d.id ? 'selected' : ''}>${esc(d.name)}</option>`).join('')}
                                </select>
                              </div>
                              <div style="display:flex;align-items:center;gap:8px;">
                                <span style="font-size:12px;color:var(--muted);width:50px;flex:none;">Entrada</span>
                                <select class="select" data-vol-app-in="${esc(a.exe)}">
                                  <option value="">Padrão do Windows</option>
                                  ${VOL_INPUTS.map((d) => `<option value="${d.id}" ${a.input === d.id ? 'selected' : ''}>${esc(d.name)}</option>`).join('')}
                                </select>
                                ${(a.pinned || a.output || a.input) ? `<button class="btn sm" data-vol-app-rm="${esc(a.exe)}" title="Devolver ao padrão do Windows">✕</button>` : ''}
                              </div>
                            </div>
                          </div>`;
                      })
                      .join('')}
                  </div>`
            }
          </div>`;
      } else {
        const dev = VOL_OUTPUTS.find((d) => d.id === vol.eq.devId) || VOL_OUTPUTS[0];
        const profs = vol.eq.profilesByDev[dev.id] || [];
        const activeName = vol.eq.activeProfByDev[dev.id] || '';
        const prof = eqCurrentProfile();
        const editable = Boolean(prof);
        const apoOn = Boolean(vol.eq.apoActiveByDev[dev.id]);
        const spatial = Boolean(dev.spatial);
        const warnMotor = spatial || (vol.eq.apoRegistered && vol.eq.apoNeedsRefresh);

        let peak = -15;
        if (prof) {
          for (let i = 0; i <= 40; i++) {
            const f = 20 * Math.pow(1000, i / 40);
            peak = Math.max(peak, eqResponseDb(prof, f));
          }
        }
        const chNames = dev.ch === 8 ? ['FL', 'FR', 'C', 'LFE', 'RL', 'RR', 'SL', 'SR'] : dev.ch === 6 ? ['FL', 'FR', 'C', 'LFE', 'RL', 'RR'] : ['L', 'R'];

        bodyHtml = `
          <div class="card">
            <div class="grid-2" style="gap:14px;">
              <div style="display:flex;flex-direction:column;gap:7px;">
                <span style="font-size:12.5px;color:var(--text2);">Aparelho de saída</span>
                <select class="select" id="eq-dev-sel">
                  ${VOL_OUTPUTS.map((d) => `<option value="${d.id}" ${d.id === dev.id ? 'selected' : ''}>${esc(d.name)}</option>`).join('')}
                </select>
                <div style="display:flex;align-items:center;gap:8px;margin-top:2px;">
                  <span class="badge ${apoOn ? 'ok' : ''}">EQ · ${apoOn ? 'Ativo' : 'Desligado'}</span>
                  <span style="font-size:12px;color:var(--text2);">${dev.rate} kHz · ${dev.chLabel}</span>
                </div>
              </div>

              <div style="display:flex;flex-direction:column;gap:7px;">
                <span style="font-size:12.5px;color:var(--text2);">Perfil do aparelho</span>
                ${
                  vol.eq.namingMode
                    ? `<div style="display:flex;gap:8px;align-items:center;">
                        <div class="search-box" style="flex:1;"><input id="eq-name-in" type="text" value="${esc(vol.eq.namingText)}" placeholder="Nome do perfil"></div>
                        <button class="btn sm primary" id="eq-name-ok">${vol.eq.namingMode === 'rename' ? 'Renomear' : 'Criar'}</button>
                        <button class="btn sm" id="eq-name-no">Cancelar</button>
                      </div>`
                    : `<div style="display:flex;gap:8px;align-items:center;flex-wrap:wrap;">
                        <select class="select" id="eq-prof-sel" style="flex:1;min-width:170px;">
                          ${profs.map((p) => `<option value="${esc(p.name)}" ${p.name === activeName ? 'selected' : ''}>${esc(p.name)}</option>`).join('')}
                          <option value="__flat__" ${!activeName ? 'selected' : ''}>Plano (desligado)</option>
                          <option value="__new__">+ Novo perfil…</option>
                        </select>
                        <button class="btn sm" id="eq-prof-dup" ${!editable ? 'disabled' : ''}>Duplicar</button>
                        <button class="btn sm" id="eq-prof-ren" ${!editable ? 'disabled' : ''}>Renomear</button>
                        <button class="btn sm" id="eq-prof-imp">Importar…</button>
                        <button class="btn sm" id="eq-prof-exp" ${!editable ? 'disabled' : ''}>Exportar…</button>
                        <button class="btn sm danger" id="eq-prof-del" ${!editable ? 'disabled' : ''}>Apagar</button>
                      </div>`
                }
              </div>
            </div>
          </div>

          <div class="card ${apoOn && !warnMotor ? 'active-cyan' : warnMotor ? 'active-warn' : ''}" style="display:flex;align-items:center;justify-content:space-between;gap:14px;flex-wrap:wrap;">
            <div style="flex:1;min-width:260px;">
              <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
                <h3 class="card-title">Motor do equalizador</h3>
                ${
                  spatial
                    ? '<span class="badge warn">Som espacial</span>'
                    : vol.eq.apoRegistered && vol.eq.apoNeedsRefresh
                      ? '<span class="badge warn">Atualizar</span>'
                      : apoOn
                        ? '<span class="badge ok">EQ · Ativo</span>'
                        : vol.eq.apoRegistered
                          ? '<span class="badge">Desligado</span>'
                          : '<span class="badge">Não instalado</span>'
                }
              </div>
              <div style="font-size:12.5px;color:${warnMotor ? 'var(--warn)' : 'var(--text2)'};margin-top:4px;">
                ${
                  spatial
                    ? `Com ${esc(dev.spatial)} ligado, o Windows não passa o som deste aparelho pelo equalizador. Desligue o som espacial dele para usar.`
                    : apoOn
                      ? 'Ligado neste aparelho. O som de todos os programas passa pelo perfil do aparelho.'
                      : vol.eq.apoRegistered
                        ? 'Instalado, mas desligado neste aparelho.'
                        : 'Não instalado. Os perfis podem ser montados agora; o som só muda com o motor ligado.'
                }
              </div>
            </div>
            <div style="display:flex;gap:8px;flex-wrap:wrap;">
              ${vol.eq.apoRegistered ? '<button class="btn sm" id="eq-apo-rm-all">Remover de todos</button>' : ''}
              ${
                apoOn
                  ? '<button class="btn sm" id="eq-apo-off">Desligar aqui</button>'
                  : `<button class="btn sm primary" id="eq-apo-on" ${spatial ? 'disabled' : ''}>${vol.eq.apoRegistered ? 'Ligar aqui' : 'Ligar o equalizador…'}</button>`
              }
            </div>
          </div>

          <div class="card" style="display:flex;flex-direction:column;gap:12px;">
            <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;">
              <div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap;">
                <h3 class="card-title">Equalizador</h3>
                <div class="tabs">
                  <button class="tab-btn ${!vol.eq.graphic ? 'active' : ''}" data-eq-mode="0">Paramétrico</button>
                  <button class="tab-btn ${vol.eq.graphic ? 'active' : ''}" data-eq-mode="1">Gráfico</button>
                </div>
              </div>
              <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
                <select class="select" id="eq-ch-sel" style="width:150px;">
                  <option value="Todos" ${vol.eq.channel === 'Todos' ? 'selected' : ''}>Canal: todos</option>
                  ${chNames.map((c) => `<option value="${c}" ${vol.eq.channel === c ? 'selected' : ''}>Canal: ${c}</option>`).join('')}
                </select>
                <button class="btn sm ${vol.eq.compare ? 'warn' : ''}" id="eq-cmp-btn" ${!editable ? 'disabled' : ''}>Comparar sem EQ</button>
              </div>
            </div>

            ${renderEqCurveSvg(prof)}

            <div class="grid-2" style="gap:12px;align-items:center;">
              <div class="slider-row">
                <div class="slider-head">
                  <span style="color:var(--text2);">Pré-amplificação (dB)</span>
                  <span class="slider-val">${prof ? `${prof.preamp > 0 ? '+' : ''}${prof.preamp.toFixed(1).replace('.', ',')} dB` : '0,0 dB'}</span>
                </div>
                <input class="p-slider" type="range" min="-15" max="15" step="0.5" value="${prof ? prof.preamp : 0}" id="eq-preamp" ${!editable ? 'disabled' : ''}>
              </div>
              <div style="display:flex;flex-direction:column;gap:8px;">
                <label class="switch-wrap" id="eq-lim-sw" style="justify-content:space-between;">
                  <span>Limitador</span>
                  ${swHtml(prof ? prof.limiter : false)}
                </label>
                <label class="switch-wrap" id="eq-prot-sw" style="justify-content:space-between;">
                  <span>Proteção: corta abaixo de 20 Hz e acima de 20 kHz</span>
                  ${swHtml(prof ? prof.protect : true)}
                </label>
              </div>
            </div>

            ${
              editable && peak > 0.5
                ? `<div style="font-size:12px;color:${prof.limiter ? 'var(--muted)' : 'var(--warn)'};">
                    ${prof.limiter ? 'Acima de 0 dB: o limitador segura os picos no volume cheio.' : 'Pode distorcer: baixe a pré-amplificação ou ligue o limitador.'}
                  </div>`
                : ''
            }

            ${
              vol.eq.graphic && prof
                ? `<div style="border-top:1px solid var(--line);padding-top:10px;display:flex;flex-direction:column;gap:10px;">
                    <div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap;">
                      <span style="font-size:12.5px;color:var(--text2);">Bandas</span>
                      <select class="select" id="eq-g-count" style="width:120px;">
                        ${[10, 15, 31].map((n) => `<option value="${n}" ${prof.graphic.length === n ? 'selected' : ''}>${n} bandas</option>`).join('')}
                      </select>
                      <button class="btn sm" id="eq-g-zero">Zerar</button>
                      <span style="font-size:12px;color:var(--muted);">Arraste as barras na curva ou ajuste o ganho por banda.</span>
                    </div>
                  </div>`
                : prof
                  ? `<div style="border-top:1px solid var(--line);padding-top:10px;display:flex;flex-direction:column;gap:8px;">
                      <table class="tbl">
                        <thead>
                          <tr><th>Liga</th><th>Tipo</th><th>Frequência (Hz)</th><th>Ganho (dB)</th><th>Q</th><th style="width:42px;"></th></tr>
                        </thead>
                        <tbody>
                          ${prof.filters
                            .map((f, i) => {
                              const noGain = f.kind === 'LowPass' || f.kind === 'HighPass';
                              return `
                                <tr class="${i === vol.eq.selBand ? 'selected' : ''}" data-eq-band-row="${i}">
                                  <td>${swHtml(f.on, `data-eq-band-on="${i}"`)}</td>
                                  <td>
                                    <select class="select" data-eq-band-kind="${i}" style="height:30px;">
                                      ${EQ_KINDS.map(([k, lbl]) => `<option value="${k}" ${f.kind === k ? 'selected' : ''}>${lbl}</option>`).join('')}
                                    </select>
                                  </td>
                                  <td><input type="number" class="select" data-eq-band-freq="${i}" value="${f.freq}" min="20" max="20000" style="height:30px;background-image:none;padding-right:10px;"></td>
                                  <td>${noGain ? '<span style="color:var(--muted);">—</span>' : `<input type="number" step="0.5" class="select" data-eq-band-gain="${i}" value="${f.gain}" min="-15" max="15" style="height:30px;background-image:none;padding-right:10px;">`}</td>
                                  <td><input type="number" step="0.1" class="select" data-eq-band-q="${i}" value="${f.q}" min="0.1" max="20" style="height:30px;background-image:none;padding-right:10px;"></td>
                                  <td><button class="btn sm" data-eq-band-del="${i}">✕</button></td>
                                </tr>`;
                            })
                            .join('')}
                        </tbody>
                      </table>
                      <div style="display:flex;align-items:center;gap:12px;flex-wrap:wrap;">
                        <button class="btn sm ${!apoOn ? '' : 'primary'}" id="eq-band-add" ${prof.filters.length >= 10 ? 'disabled' : ''}>Adicionar banda</button>
                        <span style="font-size:12px;color:var(--muted);">Até 10 bandas. Clique duplo na curva também cria uma; a roda do mouse num ponto muda o Q.</span>
                      </div>
                    </div>`
                  : ''
            }
          </div>

          ${
            dev.ch > 2
              ? `<div class="card" style="display:flex;flex-direction:column;gap:10px;">
                  <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;">
                    <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
                      <h3 class="card-title">Canais</h3>
                      <span class="badge cyan">${esc(dev.chLabel)}</span>
                      <span style="font-size:12px;color:var(--muted);">Ganho em dB e atraso em ms (1 ms ≈ 34 cm), para alinhar as caixas da sala.</span>
                    </div>
                    <button class="btn sm" data-toast="Abre configuração de alto-falantes do Windows (control mmsys.cpl)">Alto-falantes do Windows</button>
                  </div>
                  <div class="grid-2" style="gap:10px;">
                    ${chNames
                      .map((c) => {
                        const cv = prof?.channels?.[c] || { gain: 0, delay: 0 };
                        return `
                          <div style="display:flex;align-items:center;gap:8px;background:var(--bg);border:1px solid var(--line);border-radius:8px;padding:7px 10px;">
                            <strong style="width:36px;color:var(--text);">${c}</strong>
                            <span style="font-size:12px;color:var(--muted);">Ganho</span>
                            <input type="number" step="0.5" value="${cv.gain}" class="select" style="height:28px;width:74px;background-image:none;padding-right:8px;" ${!editable ? 'disabled' : ''} data-eq-chg="${c}">
                            <span style="font-size:12px;color:var(--muted);">Atraso</span>
                            <input type="number" step="0.5" value="${cv.delay}" class="select" style="height:28px;width:74px;background-image:none;padding-right:8px;" ${!editable ? 'disabled' : ''} data-eq-chd="${c}">
                          </div>`;
                      })
                      .join('')}
                  </div>
                </div>`
              : ''
          }
        `;
      }

      let modalHtml = '';
      if (vol.eq.modal === 'apo-install') {
        modalHtml = `
          <div class="modal-backdrop" id="vol-modal-bd" style="inset:0;">
            <div class="palette-modal" style="width:540px;padding:18px 20px;">
              <h3 class="card-title" style="margin-bottom:10px;">Ligar o equalizador neste aparelho?</h3>
              <p style="margin:0 0 12px;font-size:13px;color:var(--text2);line-height:1.5;">
                O Windows vai pedir administrador. O Prisma copia o motor para Arquivos de Programas, coloca no aparelho e reinicia o som do Windows (alguns segundos de silêncio). A configuração original do aparelho fica guardada para voltar igual ao remover. Nada é baixado.
              </p>
              <div class="warn-banner" style="margin:0 0 14px;">
                O motor ainda não é assinado: para o Windows carregar, a proteção do motor de áudio fica desligada (o Equalizer APO faz o mesmo). Conteúdo protegido pode tocar em qualidade menor.
              </div>
              <div style="display:flex;justify-content:flex-end;gap:8px;">
                <button class="btn sm" id="vol-m-no">Cancelar</button>
                <button class="btn sm ok" id="vol-m-yes">Confirmar (UAC)</button>
              </div>
            </div>
          </div>`;
      }

      return `
        <div class="page-head">
          <div>
            <h1 class="page-title">Som</h1>
            <p class="page-sub">Volume, aparelhos e equalizador de cada saída e de cada programa.</p>
          </div>
          <div class="head-actions">
            ${vol.tab === 0 ? '<button class="btn sm" id="vol-defaults">Voltar ao padrão</button>' : ''}
          </div>
        </div>

        <div class="tabs">
          <button class="tab-btn ${vol.tab === 0 ? 'active' : ''}" data-vol-tab="0">Programas</button>
          <button class="tab-btn ${vol.tab === 1 ? 'active' : ''}" data-vol-tab="1">Equalizador</button>
        </div>

        ${bodyHtml}
        ${modalHtml}
      `;
    },
    bind(el, ctx) {
      el.querySelectorAll('[data-vol-tab]').forEach((b) =>
        b.addEventListener('click', () => {
          vol.tab = +b.dataset.volTab;
          ctx.rerender();
        })
      );
      el.querySelector('#vol-defaults')?.addEventListener('click', () => {
        vol.mods = { ctrl: true, shift: false, alt: true };
        vol.step = 5;
        vol.osd = true;
        ctx.toast('Modificador, passo e aviso na tela voltaram ao padrão');
        ctx.rerender();
      });
      el.querySelectorAll('[data-vol-mod]').forEach((b) =>
        b.addEventListener('click', () => {
          const k = b.dataset.volMod;
          const cnt = Object.values(vol.mods).filter(Boolean).length;
          if (vol.mods[k] && cnt > 1) vol.mods[k] = false;
          else if (!vol.mods[k] && cnt < 2) vol.mods[k] = true;
          ctx.rerender();
        })
      );
      el.querySelector('#vol-step-sel')?.addEventListener('change', (e) => {
        vol.step = +e.target.value;
        ctx.rerender();
      });
      el.querySelector('#vol-osd-sw')?.addEventListener('click', () => {
        vol.osd = !vol.osd;
        ctx.rerender();
      });
      el.querySelector('#vol-keep-sel')?.addEventListener('change', (e) => {
        vol.keepAwake = +e.target.value;
        ctx.rerender();
      });
      el.querySelector('#vol-sndk-add')?.addEventListener('click', () => {
        vol.sndKeys.push({ key: 'Ctrl + Shift + F11', output: 'out-dac', input: '', eq: '' });
        ctx.rerender();
      });
      el.querySelectorAll('[data-vol-sk-hk]').forEach((b) =>
        b.addEventListener('click', () => {
          const i = +b.dataset.volSkHk;
          vol.recordingSndKey = vol.recordingSndKey === i ? null : i;
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-vol-sk-out]').forEach((s) =>
        s.addEventListener('change', (e) => {
          const sk = vol.sndKeys[+s.dataset.volSkOut];
          if (sk) {
            sk.output = e.target.value;
            sk.eq = '';
          }
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-vol-sk-in]').forEach((s) =>
        s.addEventListener('change', (e) => {
          const sk = vol.sndKeys[+s.dataset.volSkIn];
          if (sk) sk.input = e.target.value;
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-vol-sk-eq]').forEach((s) =>
        s.addEventListener('change', (e) => {
          const sk = vol.sndKeys[+s.dataset.volSkEq];
          if (sk) sk.eq = e.target.value;
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-vol-sk-del]').forEach((b) =>
        b.addEventListener('click', () => {
          vol.sndKeys.splice(+b.dataset.volSkDel, 1);
          ctx.rerender();
        })
      );
      el.querySelector('#vol-app-add')?.addEventListener('click', () => {
        if (!vol.apps.some((a) => a.exe === 'vlc.exe')) {
          vol.apps.push({ exe: 'vlc.exe', name: 'VLC media player', status: 'pinned_closed', vol: 75, muted: false, pinned: true, eq: false, output: 'out-dac', input: '' });
        }
        ctx.toast('Programa adicionado à lista de som');
        ctx.rerender();
      });
      el.querySelectorAll('[data-vol-pin]').forEach((b) =>
        b.addEventListener('click', () => {
          const a = vol.apps.find((x) => x.exe === b.dataset.volPin);
          if (a) {
            a.pinned = !a.pinned;
            if (!a.pinned && a.status === 'pinned_closed' && !a.output && !a.input) {
              vol.apps = vol.apps.filter((x) => x.exe !== a.exe);
            }
          }
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-vol-slider]').forEach((inp) =>
        inp.addEventListener('input', (e) => {
          const a = vol.apps.find((x) => x.exe === inp.dataset.volSlider);
          if (a) a.vol = +e.target.value;
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-vol-mute]').forEach((b) =>
        b.addEventListener('click', () => {
          const a = vol.apps.find((x) => x.exe === b.dataset.volMute);
          if (a) {
            a.muted = !a.muted;
            a.status = a.muted ? 'muted' : 'playing';
          }
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-vol-app-out]').forEach((s) =>
        s.addEventListener('change', (e) => {
          const a = vol.apps.find((x) => x.exe === s.dataset.volAppOut);
          if (a) a.output = e.target.value;
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-vol-app-in]').forEach((s) =>
        s.addEventListener('change', (e) => {
          const a = vol.apps.find((x) => x.exe === s.dataset.volAppIn);
          if (a) a.input = e.target.value;
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-vol-app-rm]').forEach((b) =>
        b.addEventListener('click', () => {
          const a = vol.apps.find((x) => x.exe === b.dataset.volAppRm);
          if (a) {
            a.output = '';
            a.input = '';
            if (a.status === 'pinned_closed') vol.apps = vol.apps.filter((x) => x.exe !== a.exe);
          }
          ctx.toast('Programa devolvido ao padrão do Windows');
          ctx.rerender();
        })
      );

      // Equalizador bindings
      el.querySelector('#eq-dev-sel')?.addEventListener('change', (e) => {
        vol.eq.devId = e.target.value;
        const p = eqCurrentProfile();
        vol.eq.graphic = Boolean(p && p.graphic.length && !p.filters.length);
        ctx.rerender();
      });
      el.querySelector('#eq-prof-sel')?.addEventListener('change', (e) => {
        const v = e.target.value;
        if (v === '__new__') {
          vol.eq.namingMode = 'new';
          vol.eq.namingText = '';
        } else if (v === '__flat__') {
          vol.eq.activeProfByDev[vol.eq.devId] = '';
        } else {
          vol.eq.activeProfByDev[vol.eq.devId] = v;
          const p = eqCurrentProfile();
          vol.eq.graphic = Boolean(p && p.graphic.length && !p.filters.length);
        }
        ctx.rerender();
      });
      el.querySelector('#eq-prof-dup')?.addEventListener('click', () => {
        const p = eqCurrentProfile();
        if (!p) return;
        vol.eq.namingMode = 'dup';
        vol.eq.namingText = `${p.name} 2`;
        ctx.rerender();
      });
      el.querySelector('#eq-prof-ren')?.addEventListener('click', () => {
        const p = eqCurrentProfile();
        if (!p) return;
        vol.eq.namingMode = 'rename';
        vol.eq.namingText = p.name;
        ctx.rerender();
      });
      el.querySelector('#eq-name-in')?.addEventListener('input', (e) => {
        vol.eq.namingText = e.target.value;
      });
      el.querySelector('#eq-name-no')?.addEventListener('click', () => {
        vol.eq.namingMode = null;
        ctx.rerender();
      });
      el.querySelector('#eq-name-ok')?.addEventListener('click', () => {
        const nm = vol.eq.namingText.trim();
        if (!nm) return;
        const list = (vol.eq.profilesByDev[vol.eq.devId] ||= []);
        const cur = eqCurrentProfile();
        if (vol.eq.namingMode === 'rename' && cur) {
          cur.name = nm;
          vol.eq.activeProfByDev[vol.eq.devId] = nm;
        } else if (vol.eq.namingMode === 'dup' && cur) {
          list.push(JSON.parse(JSON.stringify({ ...cur, name: nm })));
          vol.eq.activeProfByDev[vol.eq.devId] = nm;
        } else {
          list.push({ name: nm, graphic: [], preamp: 0, limiter: true, protect: true, filters: [{ on: true, kind: 'Peak', freq: 1000, gain: 0, q: 1.0 }], channels: {} });
          vol.eq.activeProfByDev[vol.eq.devId] = nm;
        }
        vol.eq.namingMode = null;
        ctx.rerender();
      });
      el.querySelector('#eq-prof-del')?.addEventListener('click', () => {
        const list = vol.eq.profilesByDev[vol.eq.devId] || [];
        const cur = vol.eq.activeProfByDev[vol.eq.devId];
        vol.eq.profilesByDev[vol.eq.devId] = list.filter((p) => p.name !== cur);
        vol.eq.activeProfByDev[vol.eq.devId] = '';
        ctx.toast('Perfil apagado; aparelho voltou ao plano');
        ctx.rerender();
      });
      el.querySelector('#eq-prof-imp')?.addEventListener('click', () => ctx.toast('Importar arquivo .txt do Equalizer APO'));
      el.querySelector('#eq-prof-exp')?.addEventListener('click', () => ctx.toast('Perfil exportado em formato Equalizer APO'));
      el.querySelector('#eq-apo-on')?.addEventListener('click', () => {
        vol.eq.modal = 'apo-install';
        ctx.rerender();
      });
      el.querySelector('#eq-apo-off')?.addEventListener('click', () => {
        vol.eq.apoActiveByDev[vol.eq.devId] = false;
        ctx.toast('Equalizador desligado neste aparelho');
        ctx.rerender();
      });
      el.querySelector('#eq-apo-rm-all')?.addEventListener('click', () => {
        vol.eq.apoRegistered = false;
        vol.eq.apoActiveByDev = {};
        ctx.toast('Motor removido de todos os aparelhos');
        ctx.rerender();
      });
      el.querySelector('#vol-m-no')?.addEventListener('click', () => {
        vol.eq.modal = null;
        ctx.rerender();
      });
      el.querySelector('#vol-m-yes')?.addEventListener('click', () => {
        vol.eq.apoRegistered = true;
        vol.eq.apoActiveByDev[vol.eq.devId] = true;
        vol.eq.modal = null;
        ctx.toast('Pronto: o som do Windows reiniciou com o equalizador');
        ctx.rerender();
      });
      el.querySelectorAll('[data-eq-mode]').forEach((b) =>
        b.addEventListener('click', () => {
          vol.eq.graphic = b.dataset.eqMode === '1';
          const p = eqCurrentProfile();
          if (p && vol.eq.graphic && !p.graphic.length) p.graphic = Array(10).fill(0);
          ctx.rerender();
        })
      );
      el.querySelector('#eq-cmp-btn')?.addEventListener('click', () => {
        vol.eq.compare = !vol.eq.compare;
        ctx.rerender();
      });
      el.querySelector('#eq-ch-sel')?.addEventListener('change', (e) => {
        vol.eq.channel = e.target.value;
        ctx.rerender();
      });
      el.querySelector('#eq-preamp')?.addEventListener('input', (e) => {
        const p = eqCurrentProfile();
        if (p) p.preamp = +e.target.value;
        ctx.rerender();
      });
      el.querySelector('#eq-lim-sw')?.addEventListener('click', () => {
        const p = eqCurrentProfile();
        if (p) p.limiter = !p.limiter;
        ctx.rerender();
      });
      el.querySelector('#eq-prot-sw')?.addEventListener('click', () => {
        const p = eqCurrentProfile();
        if (p) p.protect = !p.protect;
        ctx.rerender();
      });
      el.querySelector('#eq-g-count')?.addEventListener('change', (e) => {
        const p = eqCurrentProfile();
        const n = +e.target.value;
        if (p) p.graphic = Array(n).fill(0).map((_, i) => p.graphic[Math.floor((i * p.graphic.length) / n)] || 0);
        ctx.rerender();
      });
      el.querySelector('#eq-g-zero')?.addEventListener('click', () => {
        const p = eqCurrentProfile();
        if (p) p.graphic = p.graphic.map(() => 0);
        ctx.rerender();
      });
      el.querySelector('#eq-band-add')?.addEventListener('click', () => {
        const p = eqCurrentProfile();
        if (p && p.filters.length < 10) {
          p.filters.push({ on: true, kind: 'Peak', freq: 1200, gain: 0, q: 1.0 });
          vol.eq.selBand = p.filters.length - 1;
        }
        ctx.rerender();
      });
      el.querySelectorAll('[data-eq-band-row]').forEach((r) =>
        r.addEventListener('click', () => {
          vol.eq.selBand = +r.dataset.eqBandRow;
        })
      );
      el.querySelectorAll('[data-eq-band-on]').forEach((s) =>
        s.addEventListener('click', (ev) => {
          ev.stopPropagation();
          const p = eqCurrentProfile();
          if (p) p.filters[+s.dataset.eqBandOn].on = !p.filters[+s.dataset.eqBandOn].on;
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-eq-band-del]').forEach((b) =>
        b.addEventListener('click', (ev) => {
          ev.stopPropagation();
          const p = eqCurrentProfile();
          if (p) p.filters.splice(+b.dataset.eqBandDel, 1);
          vol.eq.selBand = 0;
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-eq-band-kind]').forEach((s) =>
        s.addEventListener('change', (e) => {
          const p = eqCurrentProfile();
          if (p) p.filters[+s.dataset.eqBandKind].kind = e.target.value;
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-eq-band-freq]').forEach((inp) =>
        inp.addEventListener('change', (e) => {
          const p = eqCurrentProfile();
          if (p) p.filters[+inp.dataset.eqBandFreq].freq = Math.max(20, Math.min(20000, +e.target.value || 1000));
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-eq-band-gain]').forEach((inp) =>
        inp.addEventListener('change', (e) => {
          const p = eqCurrentProfile();
          if (p) p.filters[+inp.dataset.eqBandGain].gain = Math.max(-15, Math.min(15, +e.target.value || 0));
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-eq-band-q]').forEach((inp) =>
        inp.addEventListener('change', (e) => {
          const p = eqCurrentProfile();
          if (p) p.filters[+inp.dataset.eqBandQ].q = Math.max(0.1, Math.min(20, +e.target.value || 1));
          ctx.rerender();
        })
      );
    },
  };

  // ============================================================================
  // 2. CONTROLES (controllers.rs + pad_profiles.rs + pad_hide.rs)
  // ============================================================================
  const padDevicesSeed = () => [
    {
      key: 'hid:dualsense-01',
      name: 'DualSense Wireless Controller',
      family: 'DualSense',
      link: 'USB',
      batt: '85% carregando',
      battCol: 'ok',
      rate: '1000 Hz · p99 1,2 ms',
      lx: 0.14,
      ly: -0.22,
      rx: -0.08,
      ry: 0.12,
      lt: 0.35,
      rt: 0.0,
      gyro: [12, -4, 28],
      touch: [[0.42, 0.55], null],
      gyroCal: true,
      hidHide: true,
    },
    {
      key: 'xinput:xbox-02',
      name: 'Xbox Series X Controller',
      family: 'Xbox',
      link: 'Bluetooth',
      batt: '45%',
      battCol: 'warn',
      rate: '125 Hz · p99 8,1 ms',
      lx: 0,
      ly: 0,
      rx: 0,
      ry: 0,
      lt: 0,
      rt: 0,
      gyro: [0, 0, 0],
      touch: [null, null],
      gyroCal: false,
      hidHide: false,
    },
  ];

  const padProfilesSeed = () => [
    {
      name: 'Desktop',
      builtin: true,
      madeFor: 'DualSense',
      games: [],
      main: false,
      layers: [
        {
          name: 'Base',
          ls: 'Mouse (1600 px/s)',
          rs: 'Rolar (12 /s)',
          gyro: 'Passa ao jogo',
          touch: 'Mouse (1200 px)',
          binds: [
            { btn: 'Cruz', with: '', when: 'Pressionar', out: 'Clique esquerdo' },
            { btn: 'Círculo', with: '', when: 'Pressionar', out: 'Clique direito' },
            { btn: 'Quadrado', with: '', when: 'Pressionar', out: 'Enter' },
            { btn: 'R1', with: '', when: 'Pressionar', out: 'Ctrl + Tab' },
          ],
        },
        {
          name: 'Precisão',
          ls: 'Mouse (800 px/s)',
          rs: 'Igual à camada mãe',
          gyro: 'Mouse (12 px/°)',
          touch: 'Igual à camada mãe',
          binds: [{ btn: 'L1', with: '', when: 'Segurar', out: 'Camada Precisão enquanto segura' }],
        },
      ],
      zones: [
        { start: 8, end: 98 },
        { start: 10, end: 98 },
        { start: 5, end: 95 },
        { start: 5, end: 95 },
      ],
      hair: [false, true],
      trig: ['Passa ao jogo', 'Arma'],
      light: 'Pela bateria',
      lightBt: true,
      buzz: 'Leve',
      haptic: { buttons: 2, triggers: 3, sticks: 0, audio: 0 },
      macros: [
        { name: 'Alt+Tab rápido', mode: 'Uma vez', steps: ['Aperta Alt', 'Aperta Tab', 'Espera 30 ms', 'Solta Tab', 'Solta Alt'] },
      ],
      texts: [
        { abbr: 'vlw', text: 'Valeu, até a próxima!' },
        { abbr: 'gg', text: 'Bom jogo!' },
      ],
    },
    {
      name: 'Base',
      builtin: true,
      madeFor: 'Xbox',
      games: [],
      main: false,
      layers: [{ name: 'Base', ls: 'Direções como botões', rs: 'Direções como botões', gyro: 'Passa ao jogo', touch: 'Passa ao jogo', binds: [] }],
      zones: [
        { start: 5, end: 100 },
        { start: 5, end: 100 },
        { start: 0, end: 100 },
        { start: 0, end: 100 },
      ],
      hair: [false, false],
      trig: ['Passa ao jogo', 'Passa ao jogo'],
      light: 'Não mexer',
      lightBt: false,
      buzz: 'Não',
      haptic: { buttons: 0, triggers: 0, sticks: 0, audio: 0 },
      macros: [],
      texts: [],
    },
    {
      name: 'Cyberpunk 2077 (Flick + Gyro)',
      builtin: false,
      madeFor: 'DualSense',
      games: ['Cyberpunk2077.exe'],
      main: true,
      layers: [
        {
          name: 'Base',
          ls: 'Direções como botões',
          rs: 'Flick stick (6000 px)',
          gyro: 'Mouse (14 px/°)',
          touch: 'Passa ao jogo',
          binds: [
            { btn: 'L1', with: '', when: 'Segurar', out: 'Camada Mira enquanto segura' },
            { btn: 'Touchpad', with: '', when: 'Pressionar', out: 'M (Mapa)' },
            { btn: 'Mudo', with: '', when: 'Tocar', out: 'Ação: Salvar replay' },
          ],
        },
        {
          name: 'Mira',
          ls: 'Igual à camada mãe',
          rs: 'Igual à camada mãe',
          gyro: 'Mouse (8 px/°)',
          touch: 'Igual à camada mãe',
          binds: [{ btn: 'R3', with: 'L1', when: 'Pressionar', out: 'F (Interagir)' }],
        },
      ],
      zones: [
        { start: 6, end: 98 },
        { start: 4, end: 100 },
        { start: 3, end: 95 },
        { start: 3, end: 95 },
      ],
      hair: [false, true],
      trig: ['Resistência', 'Arma'],
      light: 'Cor (#72C6FF)',
      lightBt: true,
      buzz: 'Leve',
      haptic: { buttons: 1, triggers: 4, sticks: 1, audio: 2 },
      macros: [
        { name: 'Recarga rápida + esquiva', mode: 'Uma vez', steps: ['Aperta R', 'Espera 90 ms', 'Solta R', 'Aperta Ctrl', 'Solta Ctrl'] },
      ],
      texts: [{ abbr: '', text: 'Night City · foto rápida' }],
    },
    {
      name: 'Cyberpunk 2077 — Corrida',
      builtin: false,
      madeFor: 'DualSense',
      games: ['Cyberpunk2077.exe'],
      main: false,
      layers: [{ name: 'Base', ls: 'Direções como botões', rs: 'Direções como botões', gyro: 'Passa ao jogo', touch: 'Passa ao jogo', binds: [{ btn: 'L1', with: '', when: 'Pressionar', out: 'Shift (Freio de mão)' }] }],
      zones: [{ start: 4, end: 100 }, { start: 8, end: 100 }, { start: 0, end: 100 }, { start: 0, end: 100 }],
      hair: [false, false],
      trig: ['Resistência', 'Resistência'],
      light: 'Pela bateria',
      lightBt: true,
      buzz: 'Leve',
      haptic: { buttons: 0, triggers: 5, sticks: 0, audio: 0 },
      macros: [],
      texts: [],
    },
    {
      name: 'Shadow Hearts (PCSX2)',
      builtin: false,
      madeFor: 'DualSense',
      games: ['pcsx2-qt.exe'],
      main: true,
      layers: [{ name: 'Base', ls: 'Direções como botões', rs: 'Direções como botões', gyro: 'Passa ao jogo', touch: 'Passa ao jogo', binds: [{ btn: 'Touchpad', with: '', when: 'Pressionar', out: 'Ação: Medidor completo' }] }],
      zones: [{ start: 8, end: 100 }, { start: 8, end: 100 }, { start: 5, end: 95 }, { start: 5, end: 95 }],
      hair: [false, false],
      trig: ['Passa ao jogo', 'Passa ao jogo'],
      light: 'Cor (#A98BFF)',
      lightBt: true,
      buzz: 'Não',
      haptic: { buttons: 0, triggers: 0, sticks: 0, audio: 0 },
      macros: [{ name: 'Anel de Julgamento (teste)', mode: 'Uma vez', steps: ['Aperta Cruz', 'Espera 120 ms', 'Solta Cruz'] }],
      texts: [],
    },
    {
      name: 'Forza Horizon 5',
      builtin: false,
      madeFor: 'Xbox',
      games: ['ForzaHorizon5.exe'],
      main: true,
      layers: [{ name: 'Base', ls: 'Direções como botões', rs: 'Direções como botões', gyro: 'Passa ao jogo', touch: 'Passa ao jogo', binds: [{ btn: 'LB', with: '', when: 'Pressionar', out: 'R (Retroceder)' }] }],
      zones: [{ start: 3, end: 100 }, { start: 6, end: 100 }, { start: 2, end: 98 }, { start: 2, end: 98 }],
      hair: [false, false],
      trig: ['Passa ao jogo', 'Passa ao jogo'],
      light: 'Não mexer',
      lightBt: false,
      buzz: 'Leve',
      haptic: { buttons: 0, triggers: 0, sticks: 0, audio: 0 },
      macros: [],
      texts: [],
    },
  ];

  const pad = {
    tab: 0, // 0 Mapeamento, 1 Perfis de jogos, 2 Macros, 3 Menu radial, 4 Ajustes
    devices: padDevicesSeed(),
    selDev: 0,
    viewMode: 'native', // native | kbm | xbox
    ownProfile: 'Perfil do programa',
    profiles: padProfilesSeed(),
    profIdx: 2,
    layerIdx: 0,
    srcMode: 0, // 0 Botões do controle, 1 Teclado e mouse
    selBtn: 'L1',
    bindWhen: 0,
    bindWith: 'Sozinho',
    bindKind: 0, // 0 Tecla ...
    bindKey: 'Shift',
    turboOn: false,
    turboSpeed: 'Turbo 2x',
    turboDelay: 500,
    testingBtns: false,
    profSearch: '',
    profFilter: 'all', // all | game | system | DualSense | Xbox
    accWizard: false,
    macIdx: 0,
    macRecording: false,
    macMode: 'Uma vez',
    macHk: 'Ctrl + Shift + M',
    macStepKind: 'Tecla',
    macStepVal: 'Space',
    newAbbr: '',
    newText: '',
    radialBtn: 'Guia',
    radialOpenWith: 'Segurar',
    radialMs: 450,
    radialOk: 'Cruz',
    radialBack: 'Círculo',
    radialKeep: true,
    radialGuide: true,
    radialTwo: false,
    radialStick: 'Direito',
    radialSlots: [
      { label: '(Captura) Salvar replay', four: false },
      { label: '(Medidor) Medidor completo', four: false },
      { label: '(Som) Ligar e desligar o som', four: false },
      { label: '4 opções no direcional', four: true, subs: ['(Energia) Plano de energia de jogo', '(Energia) Plano de energia automático', '(Energia) Plano de energia de repouso', 'Otimizar'] },
      { label: '(HDR) Ligar e desligar o HDR', four: false },
      { label: 'Abrir e fechar o teclado do Prisma', four: false },
      { label: 'Trocar perfil', four: false },
      { label: 'Abrir o Prisma', four: false },
    ],
    notifyConn: true,
    lowBatt: 20,
    jitterMs: 12,
    padSpeaker: true,
    desktopMode: true,
    dsxUdp: false,
    xboxMerge: true,
    xboxGameOnly: true,
    xboxStage: 'Ready', // Absent | Ready
    hidHideInstalled: true,
    hidHideFilterMissing: false,
    hidHideList: ['hid:dualsense-01'],
    vigemInstalled: true,
    oskTwo: true,
    oskDodge: true,
    oskRepeat: true,
    oskMs: 450,
    oskLettersRight: false,
    wizardState: 'idle', // idle | running | done
    modal: null, // null | 'xbox-consent' | 'batt-colors'
  };

  function padSvgDiagram(dev, selBtn) {
    const btns = [
      { id: 'L2', x: 76, y: 18, w: 54, h: 18, label: dev.family === 'Xbox' ? 'LT' : 'L2' },
      { id: 'L1', x: 76, y: 40, w: 54, h: 18, label: dev.family === 'Xbox' ? 'LB' : 'L1' },
      { id: 'R2', x: 250, y: 18, w: 54, h: 18, label: dev.family === 'Xbox' ? 'RT' : 'R2' },
      { id: 'R1', x: 250, y: 40, w: 54, h: 18, label: dev.family === 'Xbox' ? 'RB' : 'R1' },
      { id: 'Touchpad', x: 142, y: 42, w: 96, h: 46, label: dev.family === 'Xbox' ? 'View/Menu' : 'Touchpad' },
      { id: 'D-Pad', x: 66, y: 82, w: 46, h: 46, label: '↑↓←→' },
      { id: 'LS', x: 122, y: 118, w: 46, h: 46, label: 'LS', circle: true },
      { id: 'RS', x: 212, y: 118, w: 46, h: 46, label: 'RS', circle: true },
      { id: 'Cruz', x: 274, y: 110, w: 22, h: 22, label: dev.family === 'Xbox' ? 'A' : '✕', circle: true },
      { id: 'Círculo', x: 298, y: 90, w: 22, h: 22, label: dev.family === 'Xbox' ? 'B' : '○', circle: true },
      { id: 'Quadrado', x: 250, y: 90, w: 22, h: 22, label: dev.family === 'Xbox' ? 'X' : '□', circle: true },
      { id: 'Triângulo', x: 274, y: 70, w: 22, h: 22, label: dev.family === 'Xbox' ? 'Y' : '△', circle: true },
      { id: 'Mudo', x: 175, y: 128, w: 30, h: 14, label: 'Mudo' },
    ];
    return `
      <svg viewBox="0 0 380 185" style="width:100%;height:175px;display:block;background:var(--bg);border:1px solid var(--border);border-radius:10px;">
        <path d="M55,70 C55,50 85,42 125,42 L255,42 C295,42 325,50 325,70 L340,145 C344,166 318,176 298,162 L262,138 L118,138 L82,162 C62,176 36,166 40,145 Z" fill="#171b23" stroke="#2b3344" stroke-width="1.5"/>
        ${btns
          .map((b) => {
            const on = selBtn === b.id;
            const fill = on ? 'rgba(114,198,255,0.24)' : '#1e232e';
            const stroke = on ? '#72c6ff' : '#3f4b63';
            const shape = b.circle
              ? `<circle cx="${b.x + b.w / 2}" cy="${b.y + b.h / 2}" r="${b.w / 2}" fill="${fill}" stroke="${stroke}" stroke-width="${on ? 1.8 : 1}"/>`
              : `<rect x="${b.x}" y="${b.y}" width="${b.w}" height="${b.h}" rx="6" fill="${fill}" stroke="${stroke}" stroke-width="${on ? 1.8 : 1}"/>`;
            const dot =
              b.id === 'LS'
                ? `<circle cx="${b.x + b.w / 2 + dev.lx * 10}" cy="${b.y + b.h / 2 - dev.ly * 10}" r="4" fill="#72c6ff"/>`
                : b.id === 'RS'
                  ? `<circle cx="${b.x + b.w / 2 + dev.rx * 10}" cy="${b.y + b.h / 2 - dev.ry * 10}" r="4" fill="#72c6ff"/>`
                  : '';
            return `<g data-pad-svg="${b.id}" style="cursor:pointer;">${shape}${dot}<text x="${b.x + b.w / 2}" y="${b.y + b.h / 2 + 3.5}" text-anchor="middle" fill="${on ? '#eef1f7' : '#b9c1cf'}" font-size="${b.w < 28 ? 10 : 9.5}" font-weight="600">${b.label}</text></g>`;
          })
          .join('')}
      </svg>`;
  }

  const screenControllers = {
    id: 'controllers',
    label: '2. Controles',
    navPage: 'Controllers',
    source: 'src/pages/controllers.rs + src/pages/pad_profiles.rs + src/pages/pad_hide.rs',
    states: [
      {
        id: 'mapping',
        label: 'Mapeamento DualSense (ao vivo)',
        apply() {
          pad.tab = 0;
          pad.devices = padDevicesSeed();
          pad.selDev = 0;
          pad.profIdx = 2;
          pad.layerIdx = 0;
          pad.selBtn = 'L1';
          pad.srcMode = 0;
          pad.modal = null;
        },
      },
      {
        id: 'profiles',
        label: 'Perfis de jogos (busca e modelos)',
        apply() {
          pad.tab = 1;
          pad.devices = padDevicesSeed();
          pad.profSearch = '';
          pad.profFilter = 'all';
          pad.accWizard = false;
          pad.modal = null;
        },
      },
      {
        id: 'macros',
        label: 'Macros e Texto rápido',
        apply() {
          pad.tab = 2;
          pad.devices = padDevicesSeed();
          pad.profIdx = 2;
          pad.macIdx = 0;
          pad.macRecording = false;
          pad.modal = null;
        },
      },
      {
        id: 'radial',
        label: 'Menu radial',
        apply() {
          pad.tab = 3;
          pad.devices = padDevicesSeed();
          pad.radialTwo = false;
          pad.modal = null;
        },
      },
      {
        id: 'settings',
        label: 'Ajustes, HidHide e Drivers',
        apply() {
          pad.tab = 4;
          pad.devices = padDevicesSeed();
          pad.wizardState = 'done';
          pad.modal = null;
        },
      },
      {
        id: 'empty',
        label: 'Sem controle conectado',
        apply() {
          pad.tab = 0;
          pad.devices = [];
          pad.modal = null;
        },
      },
    ],
    audit: [
      {
        area: 'Cartão superior de controles (controllers.rs)',
        items: [
          'Chips de controles conectados ao vivo (<code>USB</code>/<code>Bluetooth</code>, bateria %, taxa em Hz e p99, badges <code>HidHide</code> e <code>Ponte Xbox</code>)',
          'Modo: <code>Nativo</code>, <code>Teclado e mouse</code> ou <code>Virar controle Xbox</code> (ponte VIIPER com consentimento), <code>Perfil deste controle</code> e <code>Desconectar</code>',
        ],
      },
      {
        area: 'Mapeamento, Macros & Perfis de jogos (pad_profiles.rs)',
        items: [
          'Aba separada <code>Perfis de jogos</code> com busca instantânea, filtros rápidos (Todos, Jogos, Sistema, DualSense, Xbox), <code>Novo perfil</code>, <code>Renomear</code>, <code>Importar</code>/<code>Exportar</code>, <code>Modelos</code> + assistente <code>Acessível</code>, <code>Abre sozinho com</code> e <code>Padrão do programa</code>',
          'Mapeamento de botões do controle e <code>Teclado e mouse</code> (17 teclas), camadas (<code>Nova camada</code>/<code>Apagar</code>), <code>Quando</code> (Pressionar/Tocar/Segurar/Duplo/Soltar/Alternar), <code>Junto com</code>, 16 destinos + <code>Turbo</code>',
          'Sticks (<code>Botões</code>, <code>Mouse</code>, <code>Rolar</code>, <code>Flick stick</code> + <code>Testar volta</code>), <code>Hair trigger</code>, <code>Gatilho adaptativo</code> DualSense, <code>Gyro</code>/<code>Touchpad</code>, <code>Barra de luz</code>, <code>Hápticos</code> e <code>Zona morta</code>',
          'Desenho ao vivo com <code>Teste dos botões</code> (aperto duplo), <code>Gyro e touchpad</code> (<code>Calibrar</code>) e <code>O que mudou na camada</code>',
          '<code>Macros</code> (gravar ao vivo, atalho global, passos Tecla/Clique/Espera, modos Uma vez/Segurar/Alternar) e <code>Texto rápido</code> (abreviações)',
        ],
      },
      {
        area: 'Menu radial, Ajustes e HidHide (controllers.rs + pad_hide.rs)',
        items: [
          '<code>Menu radial</code>: botão (Select/Guia), Segurar/Toque, Confirmar/Voltar, <code>O Prisma cuida do botão Guia</code>, 1 ou 2 círculos (16 lugares) e grupos de <code>4 opções</code>',
          '<code>Ajustes</code>: Avisos, Mapeamento (<code>Guia+Select+Start 2s</code>, latência µs, switch <code>Modo Desktop</code>), Conflitos (Steam/reWASD/DS4Windows/DSX), Diagnóstico, Assistente de medição (13s), <code>Teclado do Prisma</code>, <code>Mods do DSX</code>, <code>Ponte Xbox</code>, <code>Esconder do jogo (HidHide)</code> e <code>Drivers (HidHide/ViGEmBus)</code>',
        ],
      },
    ],
    render() {
      const dev = pad.devices[pad.selDev] || null;
      const prof = pad.profiles[pad.profIdx] || pad.profiles[0];
      const layer = prof.layers[pad.layerIdx] || prof.layers[0];
      const family = dev ? dev.family : 'Xbox';
      const btnChips =
        family === 'DualSense'
          ? ['↑', '↓', '←', '→', 'Cruz', 'Círculo', 'Quadrado', 'Triângulo', 'L1', 'R1', 'L2', 'R2', 'L3', 'R3', 'Create', 'Options', 'PS', 'Touchpad', 'Mudo', 'LS', 'RS']
          : ['↑', '↓', '←', '→', 'A', 'B', 'X', 'Y', 'LB', 'RB', 'LT', 'RT', 'LS', 'RS', 'View', 'Menu', 'Xbox'];

      const modeNote =
        pad.viewMode === 'xbox'
          ? 'O jogo vê um controle Xbox no lugar deste, e a vibração do jogo volta a ele.'
          : pad.viewMode === 'kbm'
            ? pad.desktopMode
              ? 'Fora dos jogos, mouse e teclado. Nos jogos, o perfil do jogo ou o Base, que não muda nada.'
              : 'Modo Desktop desligado: fora e dentro dos jogos, o perfil do programa ou o Base.'
            : pad.desktopMode
              ? 'O jogo vê o controle como ele é, e o perfil vale junto. Fora dos jogos, o Desktop.'
              : 'O jogo vê o controle como ele é, e o perfil vale junto. Fora dos jogos, o Base.';

      let tabHtml = '';
      if (pad.tab === 0) {
        const isStickOrTrig = ['LS', 'RS', 'L2', 'R2', 'LT', 'RT'].includes(pad.selBtn);
        const ownBinds = layer.binds.filter((b) => b.btn === pad.selBtn);
        tabHtml = `
          <div class="card" style="padding:10px 14px;display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;">
            <div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap;">
              <span style="font-size:12.5px;color:var(--muted);">Perfil aberto:</span>
              <select class="select" id="pad-prof-quick" style="width:240px;">
                ${pad.profiles.map((p, i) => `<option value="${i}" ${i === pad.profIdx ? 'selected' : ''}>${esc(p.name)}</option>`).join('')}
              </select>
              <span style="font-size:12.5px;color:var(--muted);">Camada:</span>
              <select class="select" id="pad-layer-sel" style="width:150px;">
                ${prof.layers.map((l, i) => `<option value="${i}" ${i === pad.layerIdx ? 'selected' : ''}>${esc(l.name)}</option>`).join('')}
              </select>
              <button class="btn sm" id="pad-layer-add">Nova camada</button>
              <button class="btn sm" id="pad-layer-del" ${pad.layerIdx === 0 ? 'disabled' : ''}>Apagar camada</button>
            </div>
            <button class="btn sm" data-pad-tab="1">Gerenciar perfis de jogos…</button>
          </div>

          <div class="${dev ? 'master-detail' : ''}">
            ${
              dev
                ? `<div style="display:flex;flex-direction:column;gap:12px;">
                    <div class="card" style="display:flex;flex-direction:column;gap:10px;">
                      <div style="display:flex;align-items:center;justify-content:space-between;gap:6px;flex-wrap:wrap;">
                        <div style="display:flex;gap:6px;">
                          <span class="badge cyan">${esc(dev.link)}</span>
                          <span class="badge ${dev.battCol}">${esc(dev.batt)}</span>
                        </div>
                        <span style="font-size:12px;color:var(--text2);">${esc(dev.rate)}</span>
                      </div>
                      ${padSvgDiagram(dev, pad.selBtn)}
                      ${
                        prof.layers.length > 1
                          ? `<div style="display:flex;gap:6px;flex-wrap:wrap;">
                              ${prof.layers.map((l, i) => `<button class="btn sm ${i === pad.layerIdx ? 'ok' : ''}" data-pad-layer-chip="${i}" style="height:26px;font-size:12px;">${esc(l.name)}</button>`).join('')}
                            </div>`
                          : ''
                      }
                    </div>

                    <div class="card" style="display:flex;flex-direction:column;gap:8px;">
                      <div class="card-head" style="margin-bottom:0;">
                        <h3 class="card-title">Teste dos botões</h3>
                        <div style="display:flex;gap:6px;">
                          <button class="btn sm ${pad.testingBtns ? 'warn' : ''}" id="pad-test-btn">${pad.testingBtns ? 'Parar' : 'Testar'}</button>
                          <button class="btn sm" data-toast="Histórico de botões limpo">Limpar</button>
                        </div>
                      </div>
                      <div style="font-size:12.5px;color:var(--text2);">
                        ${pad.testingBtns ? 'Último botão: Cruz (48 ms)' : 'Clique em Testar: o controle para de navegar pelo Prisma.'}
                      </div>
                      <div style="font-size:12.5px;font-weight:600;color:var(--text2);">Responderam 14 de 19</div>
                      <div style="font-size:12px;color:var(--muted);">Faltam: Touchpad, Mudo, Create, L3, R3</div>
                    </div>

                    ${
                      dev.family === 'DualSense'
                        ? `<div class="card" style="display:flex;flex-direction:column;gap:8px;">
                            <div class="card-head" style="margin-bottom:0;">
                              <h3 class="card-title">Gyro e touchpad</h3>
                              <button class="btn sm" data-toast="Calibração concluída: mantenha parado por 1 s">Calibrar</button>
                            </div>
                            <div style="font-size:12px;color:var(--muted);">Calibrado: o desvio parado sai de toda leitura.</div>
                            ${['Inclinar', 'Virar', 'Girar']
                              .map((lbl, k) => {
                                const v = dev.gyro[k];
                                const pct = Math.min(100, Math.abs(v) / 3.6);
                                return `<div style="display:flex;align-items:center;gap:8px;font-size:12px;">
                                  <span style="width:54px;color:var(--text2);">${lbl}</span>
                                  <div class="bar-track" style="flex:1;"><div class="bar-fill" style="width:${Math.max(6, pct)}%;"></div></div>
                                  <span style="width:48px;text-align:right;color:var(--muted);">${v} °/s</span>
                                </div>`;
                              })
                              .join('')}
                            <div style="height:56px;border:1px solid var(--border2);border-radius:8px;background:var(--bg);position:relative;display:flex;align-items:center;justify-content:center;font-size:11.5px;color:var(--muted);">
                              <span style="position:absolute;left:42%;top:50%;width:10px;height:10px;border-radius:50%;background:var(--accent);transform:translate(-50%,-50%);"></span>
                              Touchpad (1 dedo detectado)
                            </div>
                          </div>`
                        : ''
                    }

                    <div class="card" style="display:flex;flex-direction:column;gap:6px;">
                      <h3 class="card-title">O que mudou na camada ${esc(layer.name)}</h3>
                      ${
                        layer.binds.length === 0
                          ? '<div style="font-size:12px;color:var(--muted);">Nada: os botões fazem o que o jogo manda.</div>'
                          : layer.binds.map((b) => `<div style="font-size:12px;color:var(--text2);">${esc(b.btn)}${b.with ? ` + ${esc(b.with)}` : ''}: ${esc(b.when)} → <strong style="color:var(--text);">${esc(b.out)}</strong></div>`).join('')
                      }
                    </div>
                  </div>`
                : ''
            }

            <div class="card" style="display:flex;flex-direction:column;gap:14px;">
              ${
                isStickOrTrig
                  ? `<div style="background:var(--bg);border:1px solid var(--border);border-radius:10px;padding:12px 14px;display:flex;flex-direction:column;gap:10px;">
                      <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;">
                        <strong style="font-size:14px;color:var(--text);">${pad.selBtn === 'LS' ? 'Stick esquerdo' : pad.selBtn === 'RS' ? 'Stick direito' : pad.selBtn === 'L2' || pad.selBtn === 'LT' ? 'Gatilho esquerdo' : 'Gatilho direito'}</strong>
                        ${pad.selBtn === 'RS' && layer.rs.includes('Flick') ? '<button class="btn sm" data-toast="Teste de volta 360°: movendo mouse em 3 s">Testar volta (360°)</button>' : ''}
                      </div>
                      <div class="grid-2" style="gap:10px;">
                        <div>
                          <div style="font-size:12px;color:var(--muted);margin-bottom:4px;">Modo / Curva</div>
                          <div style="font-size:13px;color:var(--text);">${pad.selBtn === 'LS' ? esc(layer.ls) : pad.selBtn === 'RS' ? esc(layer.rs) : esc(prof.trig[pad.selBtn.includes('2') || pad.selBtn.includes('T') ? 0 : 1])}</div>
                        </div>
                        <div>
                          <div style="font-size:12px;color:var(--muted);margin-bottom:4px;">Zona morta</div>
                          <div style="font-size:13px;color:var(--text);">Início ${prof.zones[0].start}% · Fim ${prof.zones[0].end}%</div>
                        </div>
                      </div>
                    </div>`
                  : ''
              }

              <div>
                <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;margin-bottom:10px;">
                  <h3 class="card-title">Ligações</h3>
                  <div class="tabs">
                    <button class="tab-btn ${pad.srcMode === 0 ? 'active' : ''}" data-pad-src="0">Botões do controle</button>
                    <button class="tab-btn ${pad.srcMode === 1 ? 'active' : ''}" data-pad-src="1">Teclado e mouse</button>
                  </div>
                </div>
                ${
                  pad.srcMode === 0
                    ? `<div style="display:flex;gap:6px;flex-wrap:wrap;">
                        ${btnChips
                          .map((b) => {
                            const on = pad.selBtn === b;
                            const used = layer.binds.some((x) => x.btn === b);
                            return `<button class="btn sm ${on ? 'primary' : used ? 'ok' : ''}" data-pad-chip="${esc(b)}" style="height:28px;font-size:12px;${used && !on ? 'border-color:var(--accent-bd);background:var(--accent-bg);color:var(--accent);' : ''}">${esc(b)}</button>`;
                          })
                          .join('')}
                      </div>`
                    : `<div style="font-size:12.5px;color:var(--muted);">Origem por tecla ou botão lateral do mouse (até 17 teclas diferentes por perfil). Cliques esquerdo e direito não mudam.</div>`
                }
              </div>

              <div style="border-top:1px solid var(--line);padding-top:12px;display:flex;flex-direction:column;gap:8px;">
                <div style="font-size:14px;font-weight:600;color:var(--text);">${esc(pad.selBtn)}: o que faz nesta camada</div>
                ${
                  ownBinds.length === 0
                    ? '<div style="font-size:12.5px;color:var(--muted);">Nada (ou herdado da camada mãe).</div>'
                    : ownBinds
                        .map(
                          (b, i) => `
                          <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;background:var(--bg);border:1px solid var(--line);border-radius:8px;padding:8px 11px;">
                            <span style="font-size:13px;color:var(--text);">${esc(b.when)} → <strong>${esc(b.out)}</strong>${b.with ? `, junto com ${esc(b.with)}` : ''}</span>
                            <button class="btn sm" data-pad-bind-rm="${i}">Remover</button>
                          </div>`
                        )
                        .join('')
                }

                <div class="grid-3" style="gap:8px;margin-top:4px;">
                  <select class="select" id="pad-when-sel">
                    ${['Pressionar', 'Tocar', 'Segurar', 'Duplo', 'Soltar', 'Alternar'].map((w, i) => `<option value="${i}" ${pad.bindWhen === i ? 'selected' : ''}>${w}</option>`).join('')}
                  </select>
                  <select class="select" id="pad-with-sel">
                    <option>Sozinho</option>
                    <option>Junto com L1</option>
                    <option>Junto com R1</option>
                    <option>Junto com Select</option>
                  </select>
                  <select class="select" id="pad-kind-sel">
                    ${['Tecla', 'Tecla especial', 'Mouse', 'Roda', 'Camada enquanto segura', 'Liga e desliga camada', 'Ação do Prisma', 'Trocar de perfil', 'Abrir programa', 'Teclado do Prisma', 'Macro', 'Texto rápido', 'Abrir link', 'Radial do Prisma', 'Desconectar o Bluetooth', 'Mostrar a bateria'].map((k, i) => `<option value="${i}" ${pad.bindKind === i ? 'selected' : ''}>${k}</option>`).join('')}
                  </select>
                </div>
                <div style="display:flex;gap:8px;align-items:center;flex-wrap:wrap;">
                  <button class="hotkey-box" style="flex:1;min-width:180px;" data-toast="Aperte a tecla de destino">${esc(pad.bindKey)}</button>
                  <button class="btn sm ${pad.srcMode === 0 ? '' : 'primary'}" id="pad-bind-add">Adicionar</button>
                </div>
              </div>

              <div style="border-top:1px solid var(--line);padding-top:12px;display:flex;flex-direction:column;gap:8px;">
                <div style="font-size:14px;font-weight:600;color:var(--text);">Turbo do botão ${esc(pad.selBtn)}</div>
                <div class="grid-3" style="gap:10px;align-items:center;">
                  <label class="switch-wrap" id="pad-turbo-sw" style="justify-content:space-between;">
                    <span>Ligado</span>
                    ${swHtml(pad.turboOn)}
                  </label>
                  <select class="select" id="pad-turbo-spd">
                    ${['Turbo 2x', 'Turbo 3x', 'Turbo 4x', 'Turbo 5x'].map((s) => `<option ${pad.turboSpeed === s ? 'selected' : ''}>${s}</option>`).join('')}
                  </select>
                  <div class="stepper" style="justify-self:end;">
                    <button id="pad-td-dec">−</button>
                    <span class="val">${pad.turboDelay} ms</span>
                    <button id="pad-td-inc">+</button>
                  </div>
                </div>
              </div>

              <div style="border-top:1px solid var(--line);padding-top:12px;display:flex;flex-direction:column;gap:10px;">
                <h3 class="card-title">Sticks, Gyro, Luz, Hápticos e Zonas mortas</h3>
                <div class="grid-2" style="gap:10px;">
                  <div class="kv-row"><span class="kv-k">Stick esquerdo</span><span class="kv-v">${esc(layer.ls)}</span></div>
                  <div class="kv-row"><span class="kv-k">Stick direito</span><span class="kv-v">${esc(layer.rs)}</span></div>
                  <div class="kv-row"><span class="kv-k">Gyro</span><span class="kv-v">${esc(layer.gyro)}</span></div>
                  <div class="kv-row"><span class="kv-k">Touchpad</span><span class="kv-v">${esc(layer.touch)}</span></div>
                  <div class="kv-row"><span class="kv-k">Barra de luz (${esc(family)})</span><span class="kv-v">${esc(prof.light)} <button class="btn sm" id="pad-batt-btn" style="height:24px;padding:0 8px;font-size:11px;margin-left:4px;">Cores…</button></span></div>
                  <div class="kv-row"><span class="kv-k">Vibrar ao confirmar</span><span class="kv-v">${esc(prof.buzz)}</span></div>
                  <div class="kv-row"><span class="kv-k">Hápticos (botões / gatilhos / som)</span><span class="kv-v">${prof.haptic.buttons} / ${prof.haptic.triggers} / ${prof.haptic.audio}</span></div>
                  <div class="kv-row"><span class="kv-k">Zona morta sticks / gatilhos</span><span class="kv-v">${prof.zones[0].start}%–${prof.zones[0].end}% · ${prof.zones[2].start}%–${prof.zones[2].end}%</span></div>
                </div>
              </div>
            </div>
          </div>`;
      } else if (pad.tab === 1) {
        const q = fold(pad.profSearch).trim();
        const filtered = pad.profiles.filter((p) => {
          if (pad.profFilter === 'game' && (p.builtin || !p.games.length)) return false;
          if (pad.profFilter === 'system' && !p.builtin) return false;
          if ((pad.profFilter === 'DualSense' || pad.profFilter === 'Xbox') && p.madeFor !== pad.profFilter) return false;
          if (!q) return true;
          return fold(`${p.name} ${p.games.join(' ')} ${p.madeFor}`).includes(q);
        });
        const selP = filtered[0] ? (filtered.includes(prof) ? prof : filtered[0]) : prof;
        const multiGame = selP.games.some((g) => pad.profiles.filter((o) => o.games.includes(g)).length > 1);

        tabHtml = `
          <div class="card" style="display:flex;flex-direction:column;gap:10px;">
            <div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap;">
              <div class="search-box" style="flex:1;min-width:220px;">
                <input id="pad-p-search" type="text" value="${esc(pad.profSearch)}" placeholder="Buscar perfil ou jogo (.exe)…">
              </div>
              <div class="tabs">
                ${[
                  ['all', 'Todos'],
                  ['game', 'Com jogo'],
                  ['system', 'Sistema'],
                  ['DualSense', 'DualSense'],
                  ['Xbox', 'Xbox'],
                ]
                  .map(([k, lbl]) => `<button class="tab-btn ${pad.profFilter === k ? 'active' : ''}" data-pad-pf="${k}">${lbl}</button>`)
                  .join('')}
              </div>
              <button class="btn sm primary" id="pad-p-new">+ Novo perfil</button>
              <button class="btn sm" id="pad-p-acc">Assistente Acessível</button>
            </div>

            ${
              pad.accWizard
                ? `<div style="background:var(--bg);border:1px solid var(--accent-bd);border-radius:10px;padding:12px 14px;display:flex;flex-direction:column;gap:10px;">
                    <div style="font-weight:600;color:var(--text);">Acessível: escolha o lado, o clique e a velocidade</div>
                    <div class="grid-3" style="gap:8px;">
                      <select class="select"><option>Os dois lados</option><option>Só o lado esquerdo</option><option>Só o lado direito</option></select>
                      <select class="select"><option>Segurar para arrastar</option><option>Clique liga e desliga</option></select>
                      <select class="select"><option>Mouse devagar</option><option selected>Mouse normal</option><option>Mouse rápido</option></select>
                    </div>
                    <div style="display:flex;justify-content:flex-end;gap:8px;">
                      <button class="btn sm" id="pad-acc-no">Cancelar</button>
                      <button class="btn sm ok" id="pad-acc-go">Aplicar modelo</button>
                    </div>
                  </div>`
                : ''
            }
          </div>

          <div class="master-detail">
            <div class="card pane-scroll" style="padding:12px;">
              <div class="card-head" style="margin-bottom:8px;">
                <h3 class="card-title">Perfis (${filtered.length})</h3>
                <div style="display:flex;gap:5px;">
                  <button class="btn sm" data-toast="Importar arquivo de perfil">Importar</button>
                  <button class="btn sm" data-toast="Perfil exportado">Exportar</button>
                </div>
              </div>
              <div class="pane-body">
                ${
                  filtered.length === 0
                    ? '<div style="padding:16px;font-size:13px;color:var(--muted);">Nenhum perfil encontrado neste filtro.</div>'
                    : filtered
                        .map((p) => {
                          const idx = pad.profiles.indexOf(p);
                          const active = idx === pad.profIdx;
                          return `
                            <div class="list-item ${active ? 'active' : ''}" data-pad-psel="${idx}" style="flex-direction:column;align-items:stretch;gap:4px;">
                              <div style="display:flex;align-items:center;justify-content:space-between;gap:6px;">
                                <strong style="font-size:13.5px;color:var(--text);">${esc(p.name)}</strong>
                                <span class="badge ${p.builtin ? '' : 'cyan'}" style="height:19px;font-size:10.5px;">${p.builtin ? 'Sistema' : esc(p.madeFor)}</span>
                              </div>
                              <div style="font-size:11.5px;color:var(--muted);">
                                ${p.games.length ? `Abre com: ${esc(p.games.join(', '))}` : p.name === 'Desktop' ? 'Fora dos jogos' : 'Jogos sem perfil próprio'}
                                ${p.main ? ' · Padrão do programa' : ''}
                              </div>
                            </div>`;
                        })
                        .join('')
                }
              </div>
            </div>

            <div class="card" style="display:flex;flex-direction:column;gap:12px;">
              <div class="card-head" style="margin-bottom:0;">
                <div>
                  <h3 class="card-title">${esc(selP.name)}</h3>
                  <div style="font-size:12px;color:var(--muted);margin-top:2px;">Feito para ${esc(selP.madeFor)} · ${selP.layers.length} camadas · ${selP.macros.length} macros · ${selP.texts.length} textos rápidos</div>
                </div>
                <div style="display:flex;gap:6px;flex-wrap:wrap;">
                  <button class="btn sm" data-pad-tab="0">Editar ligações</button>
                  <button class="btn sm" data-toast="Voltou ao de fábrica" ${selP.builtin ? '' : ''}>Voltar ao de fábrica</button>
                  <button class="btn sm danger" id="pad-p-del" ${selP.builtin ? 'disabled' : ''}>Apagar</button>
                </div>
              </div>

              <div class="grid-2" style="gap:10px;">
                <div>
                  <div style="font-size:12px;color:var(--muted);margin-bottom:4px;">Abre sozinho com</div>
                  <select class="select" ${selP.builtin ? 'disabled' : ''}>
                    <option>${selP.games[0] ? esc(selP.games[0]) : selP.name === 'Desktop' ? 'Fora dos jogos' : 'Nenhum programa'}</option>
                    <option>Cyberpunk2077.exe</option>
                    <option>pcsx2-qt.exe</option>
                    <option>Escolher programa…</option>
                  </select>
                </div>
                <div>
                  <div style="font-size:12px;color:var(--muted);margin-bottom:4px;">Modelos prontos</div>
                  <select class="select" id="pad-tpl-sel">
                    <option value="">Aplicar modelo ao perfil…</option>
                    <option>Modelo: Só Mouse</option>
                    <option>Modelo: Jogo sem controle</option>
                    <option>Modelo: Corrida</option>
                    <option>Modelo: Um lado só</option>
                  </select>
                </div>
              </div>

              ${
                multiGame
                  ? `<div style="background:var(--bg);border:1px solid var(--border);border-radius:9px;padding:10px 12px;display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap;">
                      <label class="switch-wrap" id="pad-main-sw">
                        ${swHtml(selP.main)}
                        <span>Padrão do programa (abre primeiro para ${esc(selP.games[0])})</span>
                      </label>
                      <select class="select" style="width:210px;">
                        <option selected>Abre com o padrão</option>
                        <option>Abre com o último usado</option>
                      </select>
                    </div>`
                  : ''
              }
            </div>
          </div>`;
      } else if (pad.tab === 2) {
        const mac = prof.macros[pad.macIdx] || null;
        tabHtml = `
          <div class="grid-2" style="gap:14px;">
            <div class="card" style="display:flex;flex-direction:column;gap:12px;">
              <div class="card-head" style="margin-bottom:0;">
                <div style="display:flex;align-items:center;gap:8px;">
                  <h3 class="card-title">Macros · ${esc(prof.name)}</h3>
                  ${pad.macRecording ? '<span class="badge rec">Gravando 00:08</span>' : ''}
                </div>
                <div style="display:flex;gap:6px;">
                  <button class="btn sm" id="pad-mac-add">Nova macro</button>
                  <button class="btn sm danger" id="pad-mac-del" ${!mac ? 'disabled' : ''}>Apagar</button>
                </div>
              </div>

              <div class="grid-2" style="gap:8px;">
                <select class="select" id="pad-mac-sel">
                  ${prof.macros.length ? prof.macros.map((m, i) => `<option value="${i}" ${i === pad.macIdx ? 'selected' : ''}>${esc(m.name)}</option>`).join('') : '<option>Nenhuma macro</option>'}
                </select>
                <select class="select" id="pad-mac-mode" ${!mac ? 'disabled' : ''}>
                  ${['Uma vez', 'Repetir enquanto segura', 'Repetir até apertar de novo'].map((m) => `<option ${mac && mac.mode === m ? 'selected' : ''}>${m}</option>`).join('')}
                </select>
              </div>

              <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;">
                <button class="btn ${pad.macRecording ? 'danger' : 'primary'}" id="pad-mac-rec">${pad.macRecording ? 'Parar gravação' : 'Gravar macro'}</button>
                <div style="display:flex;align-items:center;gap:8px;">
                  <span style="font-size:12px;color:var(--muted);">Atalho global:</span>
                  <button class="hotkey-box" data-toast="Clique para mudar o atalho global de gravação">${esc(pad.macHk)}</button>
                </div>
              </div>

              ${
                mac
                  ? `<div style="display:flex;flex-direction:column;gap:6px;">
                      <div style="font-size:12px;color:var(--muted);">${mac.steps.length} passos. Gravar troca os passos pelos novos.</div>
                      ${mac.steps
                        .map(
                          (st, idx) => `
                          <div style="display:flex;align-items:center;justify-content:space-between;background:var(--bg);border:1px solid var(--line);border-radius:8px;padding:7px 11px;">
                            <span style="font-size:13px;">${esc(st)}</span>
                            <button class="btn sm" data-pad-step-rm="${idx}">Remover</button>
                          </div>`
                        )
                        .join('')}
                      <div style="display:flex;gap:8px;margin-top:4px;flex-wrap:wrap;">
                        <select class="select" id="pad-step-kind" style="width:120px;">
                          <option>Tecla</option><option>Clique</option><option>Espera</option>
                        </select>
                        <input class="select" id="pad-step-val" value="${esc(pad.macStepVal)}" style="flex:1;min-width:120px;background-image:none;padding-right:10px;">
                        <button class="btn sm" id="pad-step-add">Adicionar passo</button>
                      </div>
                    </div>`
                  : '<div style="font-size:13px;color:var(--muted);">Nenhuma macro neste perfil. Use Nova macro ou Gravar.</div>'
              }
            </div>

            <div class="card" style="display:flex;flex-direction:column;gap:12px;">
              <h3 class="card-title">Texto rápido</h3>
              <div style="display:flex;flex-direction:column;gap:6px;">
                ${
                  prof.texts.length === 0
                    ? '<div style="font-size:13px;color:var(--muted);">Nenhum texto rápido cadastrado.</div>'
                    : prof.texts
                        .map(
                          (t, i) => `
                          <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;background:var(--bg);border:1px solid var(--line);border-radius:8px;padding:8px 11px;">
                            <span class="badge ${t.abbr ? 'cyan' : ''}">${t.abbr ? esc(t.abbr) : 'Sem abreviação'}</span>
                            <span style="flex:1;font-size:13px;color:var(--text);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(t.text)}</span>
                            <button class="btn sm" data-pad-txt-rm="${i}">Remover</button>
                          </div>`
                        )
                        .join('')
                }
              </div>
              <div style="display:flex;gap:8px;flex-wrap:wrap;">
                <input class="select" id="pad-txt-abbr" value="${esc(pad.newAbbr)}" placeholder="Abreviação (2–16)" style="width:150px;background-image:none;padding-right:10px;">
                <input class="select" id="pad-txt-val" value="${esc(pad.newText)}" placeholder="Texto a digitar…" style="flex:1;min-width:160px;background-image:none;padding-right:10px;">
                <button class="btn sm" id="pad-txt-add">Adicionar</button>
              </div>
              <div style="font-size:12px;color:var(--muted);line-height:1.45;">
                Em qualquer programa, a abreviação seguida de espaço, Enter ou Tab vira o texto. Sem abreviação, o texto sai por um botão ou tecla (destino Texto rápido).
              </div>
            </div>
          </div>`;
      } else if (pad.tab === 3) {
        tabHtml = `
          <div class="card" style="display:flex;flex-direction:column;gap:14px;">
            <div class="card-head" style="margin-bottom:0;">
              <div>
                <h3 class="card-title">Radial do Prisma</h3>
                <div style="font-size:12.5px;color:var(--muted);margin-top:2px;">O stick direito aponta. O radial fica aberto até Confirmar disparar ou Voltar fechar.</div>
              </div>
              <span class="badge cyan">${pad.radialTwo ? '16 lugares (2 círculos)' : '8 lugares'}</span>
            </div>

            <div class="grid-2" style="gap:12px;">
              <div style="display:flex;flex-direction:column;gap:9px;">
                <div class="kv-row"><span class="kv-k">Botão</span><select class="select" style="width:180px;"><option>Nenhum</option><option>Select</option><option selected>Guia</option></select></div>
                <div class="kv-row"><span class="kv-k">Abrir com</span><select class="select" style="width:180px;"><option selected>Segurar</option><option>Toque</option></select></div>
                <div class="kv-row"><span class="kv-k">Segurar por</span><div class="stepper"><button id="pad-rms-dec">−</button><span class="val">${pad.radialMs} ms</span><button id="pad-rms-inc">+</button></div></div>
                <div class="kv-row"><span class="kv-k">Confirmar / Voltar</span><span class="kv-v">${esc(pad.radialOk)} / ${esc(pad.radialBack)}</span></div>
              </div>
              <div style="display:flex;flex-direction:column;gap:10px;">
                <label class="switch-wrap" id="pad-rkeep-sw" style="justify-content:space-between;">
                  <span>A escolha fica com o stick no centro</span>${swHtml(pad.radialKeep)}
                </label>
                <label class="switch-wrap" id="pad-rguide-sw" style="justify-content:space-between;">
                  <span>O Prisma cuida do botão Guia (sem Game Bar)</span>${swHtml(pad.radialGuide)}
                </label>
                <label class="switch-wrap" id="pad-rtwo-sw" style="justify-content:space-between;">
                  <span>Dois círculos (16 lugares)</span>${swHtml(pad.radialTwo)}
                </label>
                <div style="font-size:11.5px;color:var(--muted);">Com o Steam aberto, desligue nele a opção do botão Guia.</div>
              </div>
            </div>

            <div style="border-top:1px solid var(--line);padding-top:12px;display:flex;flex-direction:column;gap:8px;">
              ${['↑', '↗', '→', '↘', '↓', '↙', '←', '↖']
                .map((dir, i) => {
                  const s = pad.radialSlots[i];
                  return `
                    <div style="background:var(--bg);border:1px solid var(--line);border-radius:9px;padding:8px 12px;display:flex;flex-direction:column;gap:6px;">
                      <div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap;">
                        <strong style="width:24px;text-align:center;color:var(--accent);font-size:15px;">${dir}</strong>
                        <select class="select" style="flex:1;min-width:220px;" ${s.four ? 'disabled' : ''}>
                          <option selected>${esc(s.label)}</option>
                          <option>(Captura) Foto da tela inteira</option>
                          <option>Abrir um programa…</option>
                        </select>
                        <label class="switch-wrap" data-pad-r4="${i}">
                          ${swHtml(s.four)}
                          <span>4 opções</span>
                        </label>
                      </div>
                      ${
                        s.four && s.subs
                          ? `<div class="grid-2" style="gap:6px;padding-left:34px;">
                              ${['↑', '→', '↓', '←'].map((subDir, k) => `<div style="font-size:12px;color:var(--text2);background:var(--card);border:1px solid var(--border);border-radius:6px;padding:5px 9px;">${subDir} ${esc(s.subs[k])}</div>`).join('')}
                            </div>`
                          : ''
                      }
                    </div>`;
                })
                .join('')}
            </div>
          </div>`;
      } else {
        tabHtml = `
          <div class="grid-3">
            <!-- Col 1: Avisos + Mapeamento + Conflitos -->
            <div style="display:flex;flex-direction:column;gap:12px;">
              <div class="card" style="display:flex;flex-direction:column;gap:10px;">
                <h3 class="card-title">Avisos</h3>
                <label class="switch-wrap" id="pad-not-sw" style="justify-content:space-between;">
                  <span>Ao conectar e desconectar</span>${swHtml(pad.notifyConn)}
                </label>
                <div class="kv-row"><span class="kv-k">Bateria baixa</span><div class="stepper"><button id="pad-lb-dec">−</button><span class="val">${pad.lowBatt}%</span><button id="pad-lb-inc">+</button></div></div>
                <div class="kv-row"><span class="kv-k">Variação acima de</span><div class="stepper"><button id="pad-jit-dec">−</button><span class="val">${pad.jitterMs} ms</span><button id="pad-jit-inc">+</button></div></div>
                <label class="switch-wrap" id="pad-spk-sw" style="justify-content:space-between;">
                  <span>Som no alto-falante do controle</span>${swHtml(pad.padSpeaker)}
                </label>
                <button class="btn sm" data-toast="Som de teste tocado no alto-falante do DualSense (USB)">Testar alto-falante</button>
              </div>

              <div class="card active-ok" style="display:flex;flex-direction:column;gap:8px;">
                <div style="display:flex;align-items:center;justify-content:space-between;">
                  <h3 class="card-title">Mapeamento</h3>
                  <span class="badge ok">Ativo</span>
                </div>
                <div style="font-size:13px;font-weight:600;color:var(--text);">Perfil ${esc(prof.name)}</div>
                <div style="font-size:12px;color:var(--text2);line-height:1.45;">Para parar tudo sem teclado, segure Guia (ou PS) + Select + Start por 2 segundos. A mesma combinação liga de novo.</div>
                <div style="font-size:12px;color:var(--muted);">Tempo interno: 84 µs na mediana, 210 µs no p99</div>
                <label class="switch-wrap" id="pad-desk-sw" style="justify-content:space-between;">
                  <span>Modo Desktop fora dos jogos</span>${swHtml(pad.desktopMode)}
                </label>
              </div>

              <div class="card" style="display:flex;flex-direction:column;gap:6px;">
                <h3 class="card-title">Programas que disputam o controle</h3>
                <div class="warn-banner" style="margin-top:0;">Steam aberto: o Steam Input pode trocar os botões que o jogo recebe.</div>
              </div>
            </div>

            <!-- Col 2: Diagnóstico, Medir sticks e Teclado -->
            <div style="display:flex;flex-direction:column;gap:12px;">
              <button class="btn" data-toast="Diagnóstico dos controles copiado para a área de transferência">Copiar diagnóstico</button>

              <div class="card" style="display:flex;flex-direction:column;gap:10px;">
                <div class="card-head" style="margin-bottom:0;">
                  <h3 class="card-title">Medir sticks e gatilhos</h3>
                  <button class="btn sm" id="pad-wiz-btn">${pad.wizardState === 'running' ? 'Medindo…' : 'Começar'}</button>
                </div>
                ${
                  pad.wizardState === 'done'
                    ? `<div class="grid-3" style="gap:8px;font-size:12px;">
                        <div><strong>Stick esq.</strong><div>Desvio: 2,4%</div><div>Tremida: 0,4%</div><div>Alcance: 99,2%</div><div>Fora círculo: 6,1%</div></div>
                        <div><strong>Stick dir.</strong><div>Desvio: 1,9%</div><div>Tremida: 0,3%</div><div>Alcance: 98,8%</div><div>Fora círculo: 5,4%</div></div>
                        <div><strong>Gatilhos</strong><div>Esq: 0% → 100%</div><div>Dir: 0% → 100%</div><div>Tremida: 0,2%</div></div>
                      </div>`
                    : '<div style="font-size:12.5px;color:var(--muted);line-height:1.45;">Mede o desvio dos sticks parados, a tremida, o alcance, o quanto o contorno foge de um círculo e o curso dos gatilhos. Leva 13 segundos.</div>'
                }
              </div>

              <div class="card" style="display:flex;flex-direction:column;gap:10px;">
                <h3 class="card-title">Teclado do Prisma</h3>
                <label class="switch-wrap" id="pad-osk2-sw" style="justify-content:space-between;"><span>Usar os dois sticks</span>${swHtml(pad.oskTwo)}</label>
                <label class="switch-wrap" id="pad-oskd-sw" style="justify-content:space-between;"><span>Fugir do cursor</span>${swHtml(pad.oskDodge)}</label>
                <label class="switch-wrap" id="pad-oskr-sw" style="justify-content:space-between;"><span>Repetir ao segurar</span>${swHtml(pad.oskRepeat)}</label>
                ${pad.oskRepeat ? `<div class="kv-row"><span class="kv-k">Espera para repetir</span><span class="kv-v">${pad.oskMs} ms</span></div>` : ''}
                ${pad.oskTwo ? `<div class="kv-row"><span class="kv-k">Letras no stick</span><span class="kv-v">${pad.oskLettersRight ? 'Direito' : 'Esquerdo'}</span></div>` : ''}
              </div>
            </div>

            <!-- Col 3: DSX, Ponte Xbox, HidHide, Drivers -->
            <div style="display:flex;flex-direction:column;gap:12px;">
              <div class="card ${pad.dsxUdp ? 'active-ok' : ''}" style="display:flex;flex-direction:column;gap:8px;">
                <div style="display:flex;align-items:center;justify-content:space-between;">
                  <h3 class="card-title">Mods do DSX</h3>
                  <span class="badge ${pad.dsxUdp ? 'ok' : ''}">${pad.dsxUdp ? 'Ativo' : 'Desligado'}</span>
                </div>
                <label class="switch-wrap" id="pad-dsx-sw" style="justify-content:space-between;">
                  <span>Aceitar mods pela porta UDP 6969</span>${swHtml(pad.dsxUdp)}
                </label>
                <div style="font-size:12px;color:var(--muted);">Mods de jogos feitos para o DSX mudam a luz e os gatilhos do DualSense.</div>
              </div>

              <div class="card" style="display:flex;flex-direction:column;gap:9px;">
                <div style="display:flex;align-items:center;justify-content:space-between;">
                  <h3 class="card-title">Ponte do controle Xbox</h3>
                  <span class="badge violet">${pad.xboxStage === 'Ready' ? 'Instalado' : 'Não instalado'}</span>
                </div>
                <label class="switch-wrap" id="pad-xbm-sw" style="justify-content:space-between;">
                  <span>Juntar todos os controles num Xbox só</span>${swHtml(pad.xboxMerge)}
                </label>
                <div class="kv-row"><span class="kv-k">Controle virtual</span><span class="kv-v">${pad.xboxGameOnly ? 'Só quando houver um jogo' : 'Sempre conectado'}</span></div>
                <div style="display:flex;gap:8px;">
                  <button class="btn sm" style="flex:1;" data-toast="Verificando ponte VIIPER…">Verificar de novo</button>
                  <button class="btn sm danger" style="flex:1;" data-toast="Desinstalar ponte VIIPER (UAC)">Remover a ponte</button>
                </div>
              </div>

              <div class="card ${pad.hidHideList.length ? 'active-ok' : ''}" style="display:flex;flex-direction:column;gap:9px;">
                <div style="display:flex;align-items:center;justify-content:space-between;">
                  <h3 class="card-title">Esconder do jogo</h3>
                  <span class="badge ok">HidHide</span>
                </div>
                <div style="font-size:12px;color:var(--text2);">Enquanto a ponte estiver ligada, o jogo não vê os controles marcados. O Prisma continua lendo.</div>
                ${pad.devices
                  .filter((d) => !d.key.startsWith('xinput:'))
                  .map((d) => {
                    const on = pad.hidHideList.includes(d.key);
                    return `
                      <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;background:var(--bg);border:1px solid var(--line);border-radius:8px;padding:7px 10px;">
                        <label class="switch-wrap" data-pad-hh="${esc(d.key)}" style="flex:1;">
                          ${swHtml(on)}
                          <span style="font-size:12.5px;">${esc(d.name)}</span>
                        </label>
                        ${on ? '<button class="btn sm" data-toast="Controle visível novamente">Mostrar</button>' : ''}
                      </div>`;
                  })
                  .join('')}
                <button class="btn sm" id="pad-hh-undo" ${pad.hidHideList.length ? '' : 'disabled'}>Desfazer tudo</button>
              </div>

              <div class="card" style="display:flex;flex-direction:column;gap:8px;">
                <h3 class="card-title">Drivers</h3>
                <div style="background:var(--bg);border:1px solid var(--line);border-radius:8px;padding:9px 11px;display:flex;justify-content:space-between;align-items:center;gap:8px;">
                  <div><strong style="font-size:13px;">HidHide</strong> <span class="badge ok" style="height:18px;font-size:10.5px;">Instalado: 1.5.230</span><div style="font-size:11.5px;color:var(--muted);margin-top:2px;">No GitHub: 1.5.230 · Esconde o controle físico.</div></div>
                  <button class="btn sm" data-toast="Abrir desinstalador oficial do HidHide">Desinstalar</button>
                </div>
                <div style="background:var(--bg);border:1px solid var(--line);border-radius:8px;padding:9px 11px;display:flex;justify-content:space-between;align-items:center;gap:8px;">
                  <div><strong style="font-size:13px;">ViGEmBus</strong> <span class="badge ok" style="height:18px;font-size:10.5px;">Instalado: 1.22.0</span><div style="font-size:11.5px;color:var(--muted);margin-top:2px;">No GitHub: 1.22.0 · Cria controle Xbox virtual.</div></div>
                  <button class="btn sm" data-toast="Abrir desinstalador oficial do ViGEmBus">Desinstalar</button>
                </div>
              </div>
            </div>
          </div>`;
      }

      return `
        <div class="page-head">
          <div>
            <h1 class="page-title">Controles</h1>
            <p class="page-sub">Cada controle ao vivo e o que cada botão faz. Nada é gravado no controle.</p>
          </div>
        </div>

        <div class="card ${dev ? 'active-cyan' : ''}" style="display:flex;flex-direction:column;gap:12px;">
          ${
            pad.devices.length === 0
              ? '<div style="font-size:13px;color:var(--muted);">Nenhum controle ligado. Ligue um controle por USB ou Bluetooth e ele aparece aqui.</div>'
              : `<div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;">
                  <div style="display:flex;gap:8px;flex-wrap:wrap;">
                    ${pad.devices
                      .map((d, i) => {
                        const on = i === pad.selDev;
                        return `
                          <button class="card" data-pad-dev="${i}" style="text-align:left;padding:9px 13px;cursor:pointer;border-color:${on ? 'var(--accent)' : 'var(--border)'};background:${on ? 'var(--accent-bg)' : 'var(--card)'};display:flex;flex-direction:column;gap:4px;">
                            <strong style="font-size:14px;color:var(--text);">${esc(d.name)}</strong>
                            <div style="display:flex;align-items:center;gap:5px;">
                              <span class="badge cyan" style="height:19px;font-size:10.5px;">${esc(d.link)}</span>
                              <span class="badge ${d.battCol}" style="height:19px;font-size:10.5px;">${esc(d.batt)}</span>
                              <span style="font-size:11.5px;color:var(--muted);">${esc(d.rate)}</span>
                            </div>
                          </button>`;
                      })
                      .join('')}
                  </div>
                  <div style="display:flex;gap:6px;">
                    ${pad.hidHideList.length ? '<span class="badge ok">HidHide</span>' : ''}
                    ${pad.viewMode === 'xbox' ? '<span class="badge violet">Ponte Xbox</span>' : ''}
                  </div>
                </div>`
          }

          <div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap;">
            <span style="font-size:13px;color:var(--text2);min-width:190px;">Como o jogo vê este controle</span>
            <div style="display:flex;gap:8px;flex-wrap:wrap;flex:1;">
              <button class="btn sm ${pad.viewMode === 'native' ? 'ok' : ''}" data-pad-vm="native" style="${pad.viewMode === 'native' ? 'border-color:var(--accent-bd);background:var(--accent-bg);color:var(--accent);' : ''}">Nativo${dev ? `: ${esc(dev.name.split(' ')[0])}` : ''}</button>
              <button class="btn sm ${pad.viewMode === 'kbm' ? 'ok' : ''}" data-pad-vm="kbm" style="${pad.viewMode === 'kbm' ? 'border-color:var(--accent-bd);background:var(--accent-bg);color:var(--accent);' : ''}">Teclado e mouse</button>
              <button class="btn sm ${pad.viewMode === 'xbox' ? 'ok' : ''}" data-pad-vm="xbox" style="${pad.viewMode === 'xbox' ? 'border-color:var(--accent-bd);background:var(--accent-bg);color:var(--accent);' : ''}">Virar controle Xbox</button>
            </div>
          </div>
          <div style="font-size:12px;color:var(--muted);margin-top:-6px;">${modeNote}</div>

          ${
            dev
              ? `<div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap;">
                  <span style="font-size:13px;color:var(--text2);min-width:190px;">Perfil deste controle</span>
                  <select class="select" id="pad-own-prof" style="max-width:300px;">
                    <option>Perfil do programa</option>
                    ${pad.profiles.map((p) => `<option ${pad.ownProfile === p.name ? 'selected' : ''}>${esc(p.name)}</option>`).join('')}
                  </select>
                  <button class="btn sm" data-toast="${esc(dev.name)} desconectado (Bluetooth)">Desconectar</button>
                </div>`
              : ''
          }
        </div>

        <div class="tabs">
          <button class="tab-btn ${pad.tab === 0 ? 'active' : ''}" data-pad-tab="0">Mapeamento</button>
          <button class="tab-btn ${pad.tab === 1 ? 'active' : ''}" data-pad-tab="1">Perfis de jogos <span class="badge" style="height:18px;padding:0 6px;font-size:10.5px;">${pad.profiles.length}</span></button>
          <button class="tab-btn ${pad.tab === 2 ? 'active' : ''}" data-pad-tab="2">Macros</button>
          <button class="tab-btn ${pad.tab === 3 ? 'active' : ''}" data-pad-tab="3">Menu radial</button>
          <button class="tab-btn ${pad.tab === 4 ? 'active' : ''}" data-pad-tab="4">Ajustes</button>
        </div>

        ${tabHtml}
      `;
    },
    bind(el, ctx) {
      el.querySelectorAll('[data-pad-tab]').forEach((b) =>
        b.addEventListener('click', () => {
          pad.tab = +b.dataset.padTab;
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-pad-dev]').forEach((b) =>
        b.addEventListener('click', () => {
          pad.selDev = +b.dataset.padDev;
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-pad-vm]').forEach((b) =>
        b.addEventListener('click', () => {
          pad.viewMode = b.dataset.padVm;
          ctx.rerender();
        })
      );
      el.querySelector('#pad-prof-quick')?.addEventListener('change', (e) => {
        pad.profIdx = +e.target.value;
        pad.layerIdx = 0;
        ctx.rerender();
      });
      el.querySelector('#pad-layer-sel')?.addEventListener('change', (e) => {
        pad.layerIdx = +e.target.value;
        ctx.rerender();
      });
      el.querySelectorAll('[data-pad-layer-chip]').forEach((b) =>
        b.addEventListener('click', () => {
          pad.layerIdx = +b.dataset.padLayerChip;
          ctx.rerender();
        })
      );
      el.querySelector('#pad-layer-add')?.addEventListener('click', () => {
        const p = pad.profiles[pad.profIdx];
        p.layers.push({ name: `Camada ${p.layers.length}`, ls: 'Igual à camada mãe', rs: 'Igual à camada mãe', gyro: 'Igual à camada mãe', touch: 'Igual à camada mãe', binds: [] });
        pad.layerIdx = p.layers.length - 1;
        ctx.rerender();
      });
      el.querySelector('#pad-layer-del')?.addEventListener('click', () => {
        const p = pad.profiles[pad.profIdx];
        if (pad.layerIdx > 0) {
          p.layers.splice(pad.layerIdx, 1);
          pad.layerIdx = 0;
        }
        ctx.rerender();
      });
      el.querySelectorAll('[data-pad-svg]').forEach((g) =>
        g.addEventListener('click', () => {
          pad.selBtn = g.dataset.padSvg;
          pad.srcMode = 0;
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-pad-chip]').forEach((b) =>
        b.addEventListener('click', () => {
          pad.selBtn = b.dataset.padChip;
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-pad-src]').forEach((b) =>
        b.addEventListener('click', () => {
          pad.srcMode = +b.dataset.padSrc;
          ctx.rerender();
        })
      );
      el.querySelector('#pad-test-btn')?.addEventListener('click', () => {
        pad.testingBtns = !pad.testingBtns;
        ctx.rerender();
      });
      el.querySelector('#pad-bind-add')?.addEventListener('click', () => {
        const p = pad.profiles[pad.profIdx];
        const l = p.layers[pad.layerIdx];
        l.binds.push({ btn: pad.selBtn, with: '', when: 'Pressionar', out: pad.bindKey });
        ctx.rerender();
      });
      el.querySelector('#pad-turbo-sw')?.addEventListener('click', () => {
        pad.turboOn = !pad.turboOn;
        ctx.rerender();
      });
      el.querySelector('#pad-td-dec')?.addEventListener('click', () => {
        pad.turboDelay = Math.max(0, pad.turboDelay - 50);
        ctx.rerender();
      });
      el.querySelector('#pad-td-inc')?.addEventListener('click', () => {
        pad.turboDelay = Math.min(2000, pad.turboDelay + 50);
        ctx.rerender();
      });
      el.querySelector('#pad-p-search')?.addEventListener('input', (e) => {
        pad.profSearch = e.target.value;
        ctx.rerenderKeepFocus('#pad-p-search');
      });
      el.querySelectorAll('[data-pad-pf]').forEach((b) =>
        b.addEventListener('click', () => {
          pad.profFilter = b.dataset.padPf;
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-pad-psel]').forEach((r) =>
        r.addEventListener('click', () => {
          pad.profIdx = +r.dataset.padPsel;
          pad.layerIdx = 0;
          ctx.rerender();
        })
      );
      el.querySelector('#pad-p-new')?.addEventListener('click', () => {
        pad.profiles.push({ ...JSON.parse(JSON.stringify(pad.profiles[pad.profIdx])), name: `Novo perfil ${pad.profiles.length}`, builtin: false, games: [] });
        pad.profIdx = pad.profiles.length - 1;
        ctx.toast('Novo perfil criado');
        ctx.rerender();
      });
      el.querySelector('#pad-p-acc')?.addEventListener('click', () => {
        pad.accWizard = !pad.accWizard;
        ctx.rerender();
      });
      el.querySelector('#pad-acc-no')?.addEventListener('click', () => {
        pad.accWizard = false;
        ctx.rerender();
      });
      el.querySelector('#pad-acc-go')?.addEventListener('click', () => {
        pad.accWizard = false;
        ctx.toast('Modelo Acessível aplicado ao perfil');
        ctx.rerender();
      });
      el.querySelector('#pad-main-sw')?.addEventListener('click', () => {
        const cur = pad.profiles[pad.profIdx];
        cur.main = !cur.main;
        ctx.rerender();
      });
      el.querySelector('#pad-mac-add')?.addEventListener('click', () => {
        const p = pad.profiles[pad.profIdx];
        p.macros.push({ name: `Macro ${p.macros.length + 1}`, mode: 'Uma vez', steps: ['Aperta Space', 'Solta Space'] });
        pad.macIdx = p.macros.length - 1;
        ctx.rerender();
      });
      el.querySelector('#pad-mac-rec')?.addEventListener('click', () => {
        pad.macRecording = !pad.macRecording;
        ctx.rerender();
      });
      el.querySelectorAll('[data-pad-r4]').forEach((s) =>
        s.addEventListener('click', () => {
          const sl = pad.radialSlots[+s.dataset.padR4];
          sl.four = !sl.four;
          if (sl.four && !sl.subs) sl.subs = ['Ação ↑', 'Ação →', 'Ação ↓', 'Ação ←'];
          ctx.rerender();
        })
      );
      el.querySelector('#pad-rkeep-sw')?.addEventListener('click', () => { pad.radialKeep = !pad.radialKeep; ctx.rerender(); });
      el.querySelector('#pad-rguide-sw')?.addEventListener('click', () => { pad.radialGuide = !pad.radialGuide; ctx.rerender(); });
      el.querySelector('#pad-rtwo-sw')?.addEventListener('click', () => { pad.radialTwo = !pad.radialTwo; ctx.rerender(); });
      el.querySelector('#pad-not-sw')?.addEventListener('click', () => { pad.notifyConn = !pad.notifyConn; ctx.rerender(); });
      el.querySelector('#pad-spk-sw')?.addEventListener('click', () => { pad.padSpeaker = !pad.padSpeaker; ctx.rerender(); });
      el.querySelector('#pad-desk-sw')?.addEventListener('click', () => { pad.desktopMode = !pad.desktopMode; ctx.rerender(); });
      el.querySelector('#pad-dsx-sw')?.addEventListener('click', () => { pad.dsxUdp = !pad.dsxUdp; ctx.rerender(); });
      el.querySelector('#pad-xbm-sw')?.addEventListener('click', () => { pad.xboxMerge = !pad.xboxMerge; ctx.rerender(); });
      el.querySelector('#pad-osk2-sw')?.addEventListener('click', () => { pad.oskTwo = !pad.oskTwo; ctx.rerender(); });
      el.querySelector('#pad-oskd-sw')?.addEventListener('click', () => { pad.oskDodge = !pad.oskDodge; ctx.rerender(); });
      el.querySelector('#pad-oskr-sw')?.addEventListener('click', () => { pad.oskRepeat = !pad.oskRepeat; ctx.rerender(); });
      el.querySelector('#pad-wiz-btn')?.addEventListener('click', () => {
        pad.wizardState = 'done';
        ctx.toast('Medição de 13 s concluída');
        ctx.rerender();
      });
      el.querySelectorAll('[data-pad-hh]').forEach((sw) =>
        sw.addEventListener('click', () => {
          const k = sw.dataset.padHh;
          if (pad.hidHideList.includes(k)) pad.hidHideList = pad.hidHideList.filter((x) => x !== k);
          else pad.hidHideList.push(k);
          ctx.rerender();
        })
      );
      el.querySelector('#pad-hh-undo')?.addEventListener('click', () => {
        pad.hidHideList = [];
        ctx.toast('As listas do HidHide voltaram a ser como antes');
        ctx.rerender();
      });
    },
  };

  // ============================================================================
  // 3. ATALHOS (src/pages/shortcuts.rs)
  // ============================================================================
  const runKeysSeed = () => [
    { id: 'rk1', key: 'Ctrl + Alt + T', exe: 'WindowsTerminal.exe', path: 'C:\\Program Files\\WindowsApps\\wt.exe', admin: false, on: true, conflict: false },
    { id: 'rk2', key: 'Ctrl + Shift + P', exe: 'powershell.exe', path: 'C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe', admin: true, on: true, conflict: false },
    { id: 'rk3', key: 'Ctrl + Alt + N', exe: 'notepad.exe', path: 'C:\\Windows\\System32\\notepad.exe', admin: false, on: false, conflict: false },
    { id: 'rk4', key: '', exe: '', path: '', admin: false, on: true, conflict: false },
  ];

  const actKeysSeed = () => [
    { id: 'act-shot-area', sec: 'Captura', name: 'Foto da área', key: 'PrintScreen', on: true, status: 'active' },
    { id: 'act-replay', sec: 'Captura', name: 'Salvar replay', key: 'Alt + F10', on: true, status: 'active' },
    { id: 'act-meter-c', sec: 'Medidor', name: 'Medidor compacto', key: 'Ctrl + Shift + M', on: true, status: 'active' },
    { id: 'act-fps-tog', sec: 'Medidor', name: 'Ligar e desligar o limite de FPS', key: 'Ctrl + Shift + L', on: true, status: 'active' },
    { id: 'act-hdr', sec: 'HDR', name: 'Ligar e desligar o HDR', key: 'Win + Alt + B', on: true, status: 'conflict' },
    { id: 'act-shader', sec: 'Shaders', name: 'Ligar e desligar o shader', key: 'Ctrl + Shift + S', on: true, status: 'dead' },
    { id: 'act-fse', sec: 'Fullscreenizer', name: 'Tela cheia sem bordas na janela em foco', key: 'Alt + Enter', on: false, status: 'off' },
    { id: 'act-widget', sec: 'Widget', name: 'Mostrar e esconder o widget', key: 'Ctrl + Shift + W', on: true, status: 'active' },
    { id: 'act-energy-g', sec: 'Energia', name: 'Plano de energia de jogo', key: '', on: false, status: 'off' },
    { id: 'act-snd-1', sec: 'Som', name: 'Combinação de som 1', key: 'Ctrl + Shift + F9', on: true, status: 'active' },
    { id: 'act-diag', sec: 'Diagnóstico', name: 'Capturar sintoma agora', key: 'Ctrl + Alt + D', on: true, status: 'active' },
    { id: 'act-page-rem', sec: 'Páginas', name: 'Página Lembretes', key: '', on: false, status: 'off' },
  ];

  const sc = {
    tab: 0, // 0 Programas, 1 Funções do Prisma
    uacConfirm: true,
    runKeys: runKeysSeed(),
    actions: actKeysSeed(),
    actSearch: '',
    actSec: 'Todas',
    recordingId: null, // 'rk:rk1' | 'act:act-hdr'
  };

  const screenShortcuts = {
    id: 'shortcuts',
    label: '3. Atalhos',
    navPage: 'Shortcuts',
    source: 'src/pages/shortcuts.rs',
    states: [
      {
        id: 'programs',
        label: 'Atalhos de programa',
        apply() {
          sc.tab = 0;
          sc.runKeys = runKeysSeed();
          sc.recordingId = null;
          sc.uacConfirm = true;
        },
      },
      {
        id: 'actions',
        label: 'Funções do Prisma',
        apply() {
          sc.tab = 1;
          sc.actions = actKeysSeed();
          sc.actSearch = '';
          sc.actSec = 'Todas';
          sc.recordingId = null;
        },
      },
      {
        id: 'recording-conflict',
        label: 'Gravando tecla + Conflito',
        apply() {
          sc.tab = 0;
          sc.runKeys = runKeysSeed();
          sc.runKeys[0].conflict = true;
          sc.recordingId = 'rk:rk4';
        },
      },
      {
        id: 'empty',
        label: 'Sem atalhos (vazio)',
        apply() {
          sc.tab = 0;
          sc.runKeys = [];
          sc.recordingId = null;
        },
      },
    ],
    audit: [
      {
        area: 'Aba Programas (shortcuts.rs)',
        items: [
          'Botão <code>Adicionar</code> (até <code>RUN_KEYS_MAX</code>) + switch pílula <code>Pedir confirmação do Windows ao abrir atalhos como administrador</code>',
          'Cada linha: gravador de tecla <code>.hotkey-box</code>, aviso de conflito <code>Já usada por outro programa</code>, programa (<code>Da lista de programas</code> / <code>Escolher arquivo .exe</code>), badges <code>Ativo</code> e <code>Admin</code>, switches pílula de ativação e modo Administrador, e remover <code>✕</code>',
        ],
      },
      {
        area: 'Aba Funções do Prisma (shortcuts.rs)',
        items: [
          'Lista sincronizada com as ações do Menu Radial e das páginas (<code>Captura</code>, <code>Medidor</code>, <code>HDR</code>, <code>Shaders</code>, <code>Fullscreenizer</code>, <code>Widget</code>, <code>Energia</code>, <code>Som</code>, <code>Diagnóstico</code>, <code>Páginas</code>)',
          'Busca + filtro por seção, badges <code>Ativo</code>, conflito <code>Já usada por outro programa</code> e <code>Sem efeito agora: veja a página da função</code>, além de switch pílula para ligar/desligar rapidamente',
        ],
      },
    ],
    render() {
      let bodyHtml = '';
      if (sc.tab === 0) {
        bodyHtml = `
          <div class="card" style="display:flex;flex-direction:column;gap:12px;">
            <div class="card-head" style="margin-bottom:0;">
              <h3 class="card-title">Atalhos de programa</h3>
              <button class="btn sm primary" id="sc-run-add">Adicionar</button>
            </div>
            <label class="switch-wrap" id="sc-uac-sw" style="justify-content:space-between;background:var(--bg);border:1px solid var(--line);border-radius:9px;padding:9px 12px;">
              <span>Pedir confirmação do Windows ao abrir atalhos como administrador</span>
              ${swHtml(sc.uacConfirm)}
            </label>
            ${
              sc.runKeys.length === 0
                ? '<div style="padding:18px 6px;font-size:13px;color:var(--muted);">Por exemplo, Ctrl + Alt + T para abrir o terminal. Use Adicionar.</div>'
                : `<div style="display:flex;flex-direction:column;gap:8px;">
                    ${sc.runKeys
                      .map((r) => {
                        const rec = sc.recordingId === `rk:${r.id}`;
                        const active = r.on && r.key && r.exe && !r.conflict;
                        return `
                          <div style="background:var(--bg);border:1px solid ${r.conflict ? 'var(--warn-bd)' : active ? 'var(--accent-bd)' : 'var(--line)'};border-radius:10px;padding:10px 12px;display:flex;align-items:center;gap:12px;flex-wrap:wrap;">
                            <div style="display:flex;flex-direction:column;gap:3px;">
                              <button class="hotkey-box ${rec ? 'rec' : ''}" data-sc-hk="rk:${esc(r.id)}" style="min-width:190px;">
                                <span>${rec ? 'Pressione as teclas…' : esc(r.key || 'Clique para gravar')}</span>
                              </button>
                              ${r.conflict ? '<span style="font-size:11px;color:var(--warn);">Já usada por outro programa</span>' : ''}
                            </div>
                            <div style="flex:1;min-width:180px;display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
                              ${
                                r.exe
                                  ? `<span class="app-ico sm">${esc(r.exe.slice(0, 2).toUpperCase())}</span><strong style="font-size:13.5px;color:var(--text);">${esc(r.exe)}</strong>`
                                  : '<span style="font-size:13px;color:var(--muted);">Nenhum programa escolhido</span>'
                              }
                              ${r.admin ? '<span class="badge warn" style="height:20px;font-size:11px;">Admin</span>' : ''}
                              ${active ? '<span class="badge cyan" style="height:20px;font-size:11px;">Ativo</span>' : ''}
                            </div>
                            <button class="btn sm" data-sc-pick="${esc(r.id)}">Escolher programa</button>
                            <label class="switch-wrap" data-sc-adm="${esc(r.id)}">
                              ${swHtml(r.admin)}
                              <span style="font-size:12.5px;">Admin</span>
                            </label>
                            <label class="switch-wrap" data-sc-on="${esc(r.id)}">
                              ${swHtml(r.on)}
                              <span style="font-size:12.5px;">Ativo</span>
                            </label>
                            <button class="btn sm danger" data-sc-del="${esc(r.id)}" title="Remover">✕</button>
                          </div>`;
                      })
                      .join('')}
                  </div>`
            }
          </div>`;
      } else {
        const sections = ['Todas', 'Captura', 'Medidor', 'HDR', 'Shaders', 'Fullscreenizer', 'Widget', 'Energia', 'Som', 'Diagnóstico', 'Páginas'];
        const q = fold(sc.actSearch).trim();
        const rows = sc.actions.filter((a) => {
          if (sc.actSec !== 'Todas' && a.sec !== sc.actSec) return false;
          if (!q) return true;
          return fold(`${a.sec} ${a.name} ${a.key}`).includes(q);
        });
        bodyHtml = `
          <div class="card" style="display:flex;flex-direction:column;gap:12px;">
            <div>
              <h3 class="card-title">Funções do Prisma</h3>
              <div style="font-size:12.5px;color:var(--muted);margin-top:3px;">
                As mesmas do Menu Radial. O atalho que a função já tem na página dela aparece aqui também (menos o volume, que tem os dele na página Som).
              </div>
            </div>
            <div style="display:flex;gap:10px;align-items:center;flex-wrap:wrap;">
              <div class="search-box" style="flex:1;min-width:220px;">
                <input id="sc-act-q" type="text" value="${esc(sc.actSearch)}" placeholder="Buscar função ou atalho…">
              </div>
              <select class="select" id="sc-act-sec" style="width:180px;">
                ${sections.map((s) => `<option ${sc.actSec === s ? 'selected' : ''}>${s}</option>`).join('')}
              </select>
            </div>
            <div style="display:flex;flex-direction:column;gap:7px;">
              ${rows
                .map((a) => {
                  const rec = sc.recordingId === `act:${a.id}`;
                  const isActive = a.on && a.key && a.status === 'active';
                  const isWarn = a.on && a.key && (a.status === 'conflict' || a.status === 'dead');
                  return `
                    <div style="background:var(--bg);border:1px solid ${isWarn ? 'var(--warn-bd)' : isActive ? 'var(--accent-bd)' : 'var(--line)'};border-radius:10px;padding:9px 12px;display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap;">
                      <div style="flex:1;min-width:220px;">
                        <div style="font-size:13.5px;color:var(--text);font-weight:${isActive ? '600' : '400'};">
                          <span style="color:var(--muted);">(${esc(a.sec)})</span> ${esc(a.name)}
                        </div>
                        ${
                          a.status === 'conflict' && a.on
                            ? '<div style="font-size:11px;color:var(--warn);margin-top:2px;">Já usada por outro programa</div>'
                            : a.status === 'dead' && a.on
                              ? '<div style="font-size:11px;color:var(--warn);margin-top:2px;">Sem efeito agora: veja a página da função</div>'
                              : ''
                        }
                      </div>
                      <div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap;">
                        ${isActive ? '<span class="badge cyan">Ativo</span>' : ''}
                        <button class="hotkey-box ${rec ? 'rec' : ''}" data-sc-hk="act:${esc(a.id)}" style="min-width:185px;">
                          <span>${rec ? 'Pressione as teclas…' : esc(a.key || 'Sem atalho')}</span>
                        </button>
                        <label class="switch-wrap" data-sc-act-on="${esc(a.id)}">
                          ${swHtml(a.on)}
                        </label>
                      </div>
                    </div>`;
                })
                .join('')}
            </div>
          </div>`;
      }

      return `
        <div class="page-head">
          <div>
            <h1 class="page-title">Atalhos</h1>
            <p class="page-sub">Atalhos globais para abrir programas e funções do Prisma.</p>
          </div>
        </div>
        <div class="tabs">
          <button class="tab-btn ${sc.tab === 0 ? 'active' : ''}" data-sc-tab="0">Programas <span class="badge" style="height:18px;padding:0 6px;font-size:10.5px;">${sc.runKeys.length}</span></button>
          <button class="tab-btn ${sc.tab === 1 ? 'active' : ''}" data-sc-tab="1">Funções do Prisma <span class="badge" style="height:18px;padding:0 6px;font-size:10.5px;">${sc.actions.length}</span></button>
        </div>
        ${bodyHtml}
      `;
    },
    bind(el, ctx) {
      el.querySelectorAll('[data-sc-tab]').forEach((b) =>
        b.addEventListener('click', () => {
          sc.tab = +b.dataset.scTab;
          ctx.rerender();
        })
      );
      el.querySelector('#sc-uac-sw')?.addEventListener('click', () => {
        sc.uacConfirm = !sc.uacConfirm;
        ctx.rerender();
      });
      el.querySelector('#sc-run-add')?.addEventListener('click', () => {
        sc.runKeys.push({ id: `rk-${Date.now()}`, key: '', exe: '', path: '', admin: false, on: true, conflict: false });
        ctx.rerender();
      });
      el.querySelectorAll('[data-sc-hk]').forEach((b) =>
        b.addEventListener('click', () => {
          const id = b.dataset.scHk;
          sc.recordingId = sc.recordingId === id ? null : id;
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-sc-pick]').forEach((b) =>
        b.addEventListener('click', () => {
          const r = sc.runKeys.find((x) => x.id === b.dataset.scPick);
          if (r) {
            r.exe = r.exe ? r.exe : 'Code.exe';
            r.key = r.key || 'Ctrl + Alt + V';
          }
          ctx.toast('Programa selecionado para o atalho');
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-sc-adm]').forEach((s) =>
        s.addEventListener('click', () => {
          const r = sc.runKeys.find((x) => x.id === s.dataset.scAdm);
          if (r) r.admin = !r.admin;
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-sc-on]').forEach((s) =>
        s.addEventListener('click', () => {
          const r = sc.runKeys.find((x) => x.id === s.dataset.scOn);
          if (r) r.on = !r.on;
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-sc-del]').forEach((b) =>
        b.addEventListener('click', () => {
          sc.runKeys = sc.runKeys.filter((x) => x.id !== b.dataset.scDel);
          ctx.rerender();
        })
      );
      el.querySelector('#sc-act-q')?.addEventListener('input', (e) => {
        sc.actSearch = e.target.value;
        ctx.rerenderKeepFocus('#sc-act-q');
      });
      el.querySelector('#sc-act-sec')?.addEventListener('change', (e) => {
        sc.actSec = e.target.value;
        ctx.rerender();
      });
      el.querySelectorAll('[data-sc-act-on]').forEach((s) =>
        s.addEventListener('click', () => {
          const a = sc.actions.find((x) => x.id === s.dataset.scActOn);
          if (a) a.on = !a.on;
          ctx.rerender();
        })
      );
    },
  };

  // ============================================================================
  // 4. LEMBRETES (src/pages/reminders.rs)
  // ============================================================================
  const remItemsSeed = () => [
    {
      id: 'r1',
      enabled: true,
      title: 'Comprar passagem de avião',
      kind: 'Viagem',
      importance: 'Alta',
      impCls: 'warn',
      body: 'Tarifa promocional até 18h · Voo GRU → LIS · conferir milhas e datas de retorno com antecedência.',
      due: '12/12/2026 17:30',
      repeat: 'Único',
      triggerKind: 'Url',
      triggerMode: 'automático',
      triggerVal: 'https://passagens.exemplo.com/gru-lis',
      telegram: true,
      fse: false,
      snoozed: false,
    },
    {
      id: 'r2',
      enabled: true,
      title: 'Tomar remédio',
      kind: 'Saúde',
      importance: 'Máxima',
      impCls: 'rec',
      body: 'Dose noturna com água — exige confirmação manual para fechar.',
      due: '12/12/2026 20:00',
      repeat: 'Diário',
      triggerKind: 'None',
      triggerMode: '',
      triggerVal: '',
      telegram: true,
      fse: true,
      snoozed: false,
    },
    {
      id: 'r3',
      enabled: true,
      title: 'Reunião semanal com nome de projeto longo para testar quebra',
      kind: 'Trabalho',
      importance: 'Normal',
      impCls: 'cyan',
      body: 'Pauta: alinhamento das entregas da semana e revisão de arquitetura.',
      due: '13/12/2026 16:30',
      repeat: 'Semanal',
      triggerKind: 'Url',
      triggerMode: 'botão',
      triggerVal: 'https://meet.exemplo.com/sala',
      telegram: false,
      fse: false,
      snoozed: true,
    },
    {
      id: 'r4',
      enabled: false,
      title: 'Backup mensal das fotos',
      kind: 'Backup',
      importance: 'Baixa',
      impCls: '',
      body: 'Abrir utilitário local de catálogo após o envio.',
      due: '16/12/2026 17:30',
      repeat: 'Mensal',
      triggerKind: 'App',
      triggerMode: 'botão',
      triggerVal: 'C:\\Program Files\\Prisma\\prisma.exe --page=backup',
      telegram: false,
      fse: false,
      snoozed: false,
    },
  ];

  const remHistorySeed = () => [
    { id: 'h1', title: 'Pausa para alongar', kind: 'Saúde', importance: 'Normal', impCls: 'cyan', at: '12/12/2026 14:00', action: 'Adiado 15 min', pc: 'Desktop-Casa' },
    { id: 'h2', title: 'Checar e-mails financeiros', kind: 'Trabalho', importance: 'Alta', impCls: 'warn', at: '12/12/2026 09:00', action: 'Link aberto · Telegram ✓', pc: 'Notebook-Trabalho' },
    { id: 'h3', title: 'Tomar remédio', kind: 'Saúde', importance: 'Máxima', impCls: 'rec', at: '11/12/2026 20:00', action: 'Confirmado (FSE)', pc: 'Desktop-Casa' },
    { id: 'h4', title: 'Atualizar drivers GPU', kind: 'Pessoal', importance: 'Baixa', impCls: '', at: '10/12/2026 18:10', action: 'Concluído', pc: 'Desktop-Casa' },
  ];

  const remRulesSeed = () => [
    { key: 'Baixa', cls: '', style: 'Discreta', pos: 'Canto inferior direito', dur: '5 s', sound: 'Sino leve', vol: 35, top: false, fse: false, tg: false },
    { key: 'Normal', cls: 'cyan', style: 'Padrão', pos: 'Canto inferior direito', dur: '12 s', sound: 'Toque Prisma', vol: 60, top: true, fse: false, tg: false },
    { key: 'Alta', cls: 'warn', style: 'Destacada', pos: 'Canto inferior direito', dur: '30 s', sound: 'Alerta duplo', vol: 85, top: true, fse: false, tg: true },
    { key: 'Máxima', cls: 'rec', style: 'Agressiva', pos: 'Centro da tela', dur: 'Até confirmar', sound: 'Sirene curta', vol: 100, top: true, fse: true, tg: true },
  ];

  const rem = {
    tab: 0, // 0 Lembretes, 1 Histórico, 2 Notificações, 3 Sincronização & Telegram
    search: '',
    filterType: 'Todos',
    sortBy: 'Data',
    items: remItemsSeed(),
    history: remHistorySeed(),
    histLimit: 50,
    snoozeMins: 10,
    impRules: remRulesSeed(),
    typeRules: [
      { key: 'Tipo: Saúde', cls: 'cyan', style: 'Destacada', pos: 'Canto superior direito', dur: 'Até confirmar', sound: 'Alerta duplo', vol: 90, top: true, fse: false, tg: true },
    ],
    tgTokenSet: true,
    tgHint: '••••••PrismaBot',
    tgChatId: '1948273610',
    tgWhen: 'Alta e Máxima + marcados',
    tgStatus: 'Mensagem de teste enviada ✓',
    driveSync: true,
    driveLast: '12/12/2026 07:35',
    p2pSync: true,
    p2pInvite: 'K7M2-QX9P',
    p2pPeers: [
      { id: 'p1', name: 'Notebook-Trabalho', online: true },
      { id: 'p2', name: 'PC-Sala', online: false },
    ],
    editor: null, // null | { ... }
    tokenModal: null, // null | string
  };

  function openRemEditor(r) {
    rem.editor = r
      ? {
          id: r.id,
          title: r.title,
          kind: r.kind,
          imp: r.importance,
          day: 12,
          month: 12,
          year: 2026,
          hour: 17,
          minute: 30,
          repKind: r.repeat === 'Semanal' ? 'Semanal' : r.repeat,
          repDays: 0b0111110,
          repEvery: 30,
          body: r.body,
          trigKind: r.triggerKind,
          trigMode: r.triggerMode === 'automático' ? 'Abrir automaticamente ao disparar' : 'Botão na notificação',
          trigVal: r.triggerVal,
          tg: r.telegram,
          fse: r.fse,
        }
      : {
          id: null,
          title: '',
          kind: 'Pessoal',
          imp: 'Normal',
          day: 12,
          month: 12,
          year: 2026,
          hour: 19,
          minute: 0,
          repKind: 'Único',
          repDays: 0b0111110,
          repEvery: 30,
          body: '',
          trigKind: 'None',
          trigMode: 'Botão na notificação',
          trigVal: '',
          tg: false,
          fse: false,
        };
  }

  const screenReminders = {
    id: 'reminders',
    label: '4. Lembretes',
    navPage: 'Reminders',
    source: 'src/pages/reminders.rs',
    states: [
      {
        id: 'list',
        label: 'Lista de lembretes',
        apply() {
          rem.tab = 0;
          rem.items = remItemsSeed();
          rem.search = '';
          rem.filterType = 'Todos';
          rem.editor = null;
          rem.tokenModal = null;
        },
      },
      {
        id: 'editor',
        label: 'Editor (modal + gatilho)',
        apply() {
          rem.tab = 0;
          rem.items = remItemsSeed();
          openRemEditor(rem.items[0]);
          rem.tokenModal = null;
        },
      },
      {
        id: 'history',
        label: 'Histórico de disparos',
        apply() {
          rem.tab = 1;
          rem.history = remHistorySeed();
          rem.editor = null;
        },
      },
      {
        id: 'notifs',
        label: 'Notificações e FSE',
        apply() {
          rem.tab = 2;
          rem.editor = null;
        },
      },
      {
        id: 'sync-tg',
        label: 'Telegram e Sincronização',
        apply() {
          rem.tab = 3;
          rem.editor = null;
        },
      },
      {
        id: 'empty',
        label: 'Sem lembretes (vazio)',
        apply() {
          rem.tab = 0;
          rem.items = [];
          rem.editor = null;
        },
      },
    ],
    audit: [
      {
        area: 'Aba Lembretes & Editor (reminders.rs)',
        items: [
          'Cabeçalho com pílula de status de sincronização (<code>Drive + P2P ativos</code>) e botão <code>+ Novo lembrete</code>',
          'Busca, filtro por <code>Tipo</code>, ordenação (<code>Data</code>/<code>Importância</code>/<code>Tipo</code>/<code>Título</code>), cartão destaque <code>Próximo lembrete</code> e estado vazio',
          'Cartões com switch pílula, pílulas (Tipo, Importância, Repetição, FSE, Telegram, Adiado), gatilho e ações <code>Concluir</code>, <code>Soneca</code>, <code>Testar aviso</code> e <code>Editar</code>',
          'Modal Editor: Título, Tipo (inclusive Personalizado), Importância, Data/hora + atalhos <code>+15 min</code>/<code>+1 hora</code>/<code>Amanhã</code>, Repetição (Único/Diário/Semanal Dom–Sáb/Mensal/A cada N min ou h), Detalhes, Gatilho (Link ou .exe + Modo Botão/Automático + validação), Telegram e FSE',
        ],
      },
      {
        area: 'Histórico, Notificações & Telegram/Sync (reminders.rs)',
        items: [
          'Aba <code>Histórico</code> (10 a 200 registros): stepper limite, <code>Limpar histórico</code> e <code>Reagendar</code> (+1h)',
          'Aba <code>Notificações</code>: <code>Soneca padrão</code>, 4 cartões por Importância + <code>Regras por tipo</code> com Estilo, Posição, Duração, Som WASAPI + Volume %, <code>Sempre no topo</code>, <code>Prioridade máxima (FSE)</code>, <code>Enviar no Telegram</code>, <code>Testar som</code> e <code>Testar agora</code>',
          'Aba <code>Sincronização & Telegram</code>: Cofre do Windows (<code>@BotFather</code>, Colar/Digitar/Remover token), Chat ID, Quando enviar, <code>Testar envio</code>, Google Drive assíncrono e P2P via iroh com pareamento por código',
        ],
      },
    ],
    render() {
      const syncTxt =
        rem.driveSync && rem.p2pSync
          ? `● Drive + P2P ativos (${rem.p2pPeers.length + 1} PCs)`
          : rem.driveSync
            ? '● Drive ativo'
            : rem.p2pSync
              ? `● P2P ativo (${rem.p2pPeers.length + 1} PCs)`
              : 'Sincronização desligada';
      const syncCls = rem.driveSync || rem.p2pSync ? 'ok' : '';
      const activeCount = rem.items.filter((r) => r.enabled).length;

      let tabHtml = '';
      if (rem.tab === 0) {
        const q = fold(rem.search).trim();
        const filtered = rem.items.filter((r) => {
          if (rem.filterType !== 'Todos' && r.kind !== rem.filterType) return false;
          if (!q) return true;
          return fold(`${r.title} ${r.kind} ${r.body}`).includes(q);
        });
        const nextUp = rem.items.find((r) => r.enabled);
        tabHtml = `
          <div style="display:flex;gap:10px;align-items:center;flex-wrap:wrap;">
            <div class="search-box" style="flex:1;min-width:220px;">
              <input id="rem-search" type="text" value="${esc(rem.search)}" placeholder="Buscar por título, tipo ou detalhes...">
            </div>
            <select class="select" id="rem-filter-type" style="width:150px;">
              ${['Todos', 'Pessoal', 'Trabalho', 'Saúde', 'Backup', 'Viagem', 'Jogos'].map((t) => `<option ${rem.filterType === t ? 'selected' : ''}>${t}</option>`).join('')}
            </select>
            <select class="select" id="rem-sort-sel" style="width:150px;">
              ${['Data', 'Importância', 'Tipo', 'Título'].map((s) => `<option ${rem.sortBy === s ? 'selected' : ''}>${s}</option>`).join('')}
            </select>
          </div>

          ${
            filtered.length === 0
              ? `<div class="card active-cyan" style="display:flex;flex-direction:column;gap:8px;align-items:flex-start;">
                  <strong style="font-size:15px;">${rem.items.length === 0 ? 'Nenhum lembrete agendado ainda.' : 'Nenhum lembrete encontrado neste filtro.'}</strong>
                  <div style="font-size:13px;color:var(--muted);">Crie um lembrete com alerta na tela, som WASAPI, gatilho de link/programa, Telegram e sincronização.</div>
                  <button class="btn sm" id="rem-empty-new">+ Novo lembrete</button>
                </div>`
              : `${
                  nextUp
                    ? `<div class="card active-cyan" style="display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap;">
                        <div style="flex:1;min-width:240px;">
                          <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap;">
                            <strong style="font-size:15px;color:var(--text);">${esc(nextUp.title)}</strong>
                            <span class="badge ${nextUp.impCls}">${esc(nextUp.importance)}</span>
                            ${nextUp.telegram ? '<span class="badge ok">Telegram</span>' : ''}
                            ${rem.driveSync ? '<span class="badge ok">Drive</span>' : ''}
                            ${rem.p2pSync ? '<span class="badge ok">P2P</span>' : ''}
                          </div>
                          <div style="font-size:12.5px;color:var(--text2);margin-top:4px;">⏱ ${esc(nextUp.due)} · ↻ ${esc(nextUp.repeat)} · ${esc(nextUp.kind)}</div>
                        </div>
                        <button class="btn sm" data-toast="Prévia de notificação exibida na tela">Testar aviso</button>
                      </div>`
                    : ''
                }
                <div style="display:flex;flex-direction:column;gap:10px;">
                  ${filtered
                    .map(
                      (r) => `
                      <div class="card" style="opacity:${r.enabled ? '1' : '0.62'};border-color:${r.importance === 'Máxima' && r.enabled ? 'var(--rec-bd)' : 'var(--border)'};display:flex;align-items:center;gap:14px;flex-wrap:wrap;">
                        <div data-rem-tog="${esc(r.id)}" style="cursor:pointer;">${swHtml(r.enabled)}</div>
                        <div style="flex:1;min-width:240px;display:flex;flex-direction:column;gap:4px;">
                          <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap;">
                            <strong style="font-size:15px;color:${r.enabled ? 'var(--text)' : 'var(--muted)'};">${esc(r.title)}</strong>
                            <span class="badge" style="height:20px;font-size:11px;">${esc(r.kind)}</span>
                            <span class="badge ${r.impCls}" style="height:20px;font-size:11px;">${esc(r.importance)}</span>
                            ${r.repeat !== 'Único' ? `<span class="badge violet" style="height:20px;font-size:11px;">${esc(r.repeat)}</span>` : ''}
                            ${r.fse ? '<span class="badge rec" style="height:20px;font-size:11px;">FSE</span>' : ''}
                            ${r.telegram ? '<span class="badge ok" style="height:20px;font-size:11px;">Telegram</span>' : ''}
                            ${r.snoozed ? '<span class="badge warn" style="height:20px;font-size:11px;">Adiado</span>' : ''}
                          </div>
                          <div style="font-size:13px;color:var(--text2);">${esc(r.body || 'Sem detalhes adicionais.')}</div>
                          <div style="font-size:12px;color:var(--muted);">
                            ⏱ ${esc(r.due)} · ↻ ${esc(r.repeat)}${r.triggerKind !== 'None' && r.triggerVal ? ` · Gatilho (${esc(r.triggerMode)}): ${esc(r.triggerVal)}` : ''}
                          </div>
                        </div>
                        <div style="display:flex;gap:6px;flex-wrap:wrap;">
                          <button class="btn sm" data-rem-snooze="${esc(r.id)}">Soneca</button>
                          <button class="btn sm" data-rem-done="${esc(r.id)}">Concluir</button>
                          <button class="btn sm" data-toast="Prévia de aviso disparada: ${esc(r.title)}">Testar aviso</button>
                          <button class="btn sm" data-rem-edit="${esc(r.id)}">Editar</button>
                        </div>
                      </div>`
                    )
                    .join('')}
                </div>`
          }`;
      } else if (rem.tab === 1) {
        tabHtml = `
          <div class="card" style="display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap;">
            <div>
              <h3 class="card-title">Histórico de disparos</h3>
              <div style="font-size:12.5px;color:var(--muted);margin-top:2px;">Guarda os últimos 10 a 200 lembretes disparados (sincronizado entre Prismas).</div>
            </div>
            <div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap;">
              <span style="font-size:12.5px;color:var(--muted);">Guardar últimos:</span>
              <div class="stepper"><button id="rem-hl-dec">−</button><span class="val">${rem.histLimit}</span><button id="rem-hl-inc">+</button></div>
              <button class="btn sm danger" id="rem-hist-clear" ${rem.history.length ? '' : 'disabled'}>Limpar histórico</button>
            </div>
          </div>
          ${
            rem.history.length === 0
              ? '<div class="card" style="color:var(--muted);">Histórico vazio.</div>'
              : `<div style="display:flex;flex-direction:column;gap:8px;">
                  ${rem.history
                    .map(
                      (h) => `
                      <div class="card" style="padding:12px 15px;display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap;">
                        <div style="display:flex;align-items:center;gap:12px;flex:1;min-width:240px;">
                          <span class="badge ${h.impCls}">${esc(h.importance)}</span>
                          <div>
                            <div style="display:flex;align-items:center;gap:7px;">
                              <strong style="font-size:14px;color:var(--text);">${esc(h.title)}</strong>
                              <span class="badge" style="height:19px;font-size:11px;">${esc(h.kind)}</span>
                            </div>
                            <div style="font-size:12px;color:var(--muted);margin-top:2px;">Disparado em ${esc(h.at)} · ${esc(h.action)} · PC: ${esc(h.pc)}</div>
                          </div>
                        </div>
                        <button class="btn sm" data-toast="Reagendado para daqui a 1 hora">Reagendar</button>
                      </div>`
                    )
                    .join('')}
                </div>`
          }`;
      } else if (rem.tab === 2) {
        const renderRuleCard = (r, isType, idx) => `
          <div class="card" style="border-color:${r.key === 'Máxima' ? 'var(--rec-bd)' : 'var(--border)'};display:flex;flex-direction:column;gap:9px;">
            <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;">
              <strong style="font-size:14px;color:${r.cls === 'rec' ? 'var(--rec)' : r.cls === 'warn' ? 'var(--warn)' : 'var(--accent)'};">${isType ? esc(r.key) : `Importância: ${esc(r.key)}`}</strong>
              <div style="display:flex;gap:6px;">
                <button class="btn sm" data-toast="Tocando som WASAPI: ${esc(r.sound)} (${r.vol}%)">Testar som</button>
                <button class="btn sm" data-toast="Prévia ao vivo: ${esc(r.style)} · ${esc(r.pos)}">Testar agora</button>
                ${isType ? `<button class="btn sm danger" data-rem-trm="${idx}">✕</button>` : ''}
              </div>
            </div>
            <div class="kv-row"><span class="kv-k">Estilo visual</span><span class="kv-v">${esc(r.style)}</span></div>
            <div class="kv-row"><span class="kv-k">Posição</span><span class="kv-v">${esc(r.pos)}</span></div>
            <div class="kv-row"><span class="kv-k">Duração na tela</span><span class="kv-v">${esc(r.dur)}</span></div>
            <div class="kv-row"><span class="kv-k">Som WASAPI</span><span class="kv-v">${esc(r.sound)} · ${r.vol}%</span></div>
            <label class="switch-wrap" style="justify-content:space-between;padding-top:4px;" data-rem-rsw="${isType ? 't' : 'i'}:${idx}:top">
              <span>Sempre no topo (borderless)</span>${swHtml(r.top)}
            </label>
            <label class="switch-wrap" style="justify-content:space-between;" data-rem-rsw="${isType ? 't' : 'i'}:${idx}:fse">
              <span>Prioridade máxima (FSE)</span>${swHtml(r.fse)}
            </label>
            <label class="switch-wrap" style="justify-content:space-between;" data-rem-rsw="${isType ? 't' : 'i'}:${idx}:tg">
              <span>Enviar no Telegram</span>${swHtml(r.tg)}
            </label>
          </div>`;

        tabHtml = `
          <div class="grid-2" style="gap:12px;">
            <div class="card active-cyan" style="font-size:12.5px;color:var(--text2);line-height:1.45;">
              Cada nível de importância (ou regra própria por Tipo) escolhe o estilo visual, posição, som WASAPI e se pode tentar sobrepor jogos em Fullscreen Exclusivo (FSE).
            </div>
            <div class="card" style="display:flex;align-items:center;justify-content:space-between;gap:12px;">
              <span style="font-size:13px;color:var(--text2);">Soneca padrão</span>
              <div class="stepper"><button id="rem-snz-dec">−</button><span class="val">${rem.snoozeMins} min</span><button id="rem-snz-inc">+</button></div>
            </div>
          </div>
          <div class="grid-2" style="gap:12px;">
            ${rem.impRules.map((r, i) => renderRuleCard(r, false, i)).join('')}
          </div>
          <div class="card" style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;">
            <h3 class="card-title">Regras por tipo</h3>
            <div style="display:flex;gap:8px;align-items:center;flex-wrap:wrap;">
              <input class="select" id="rem-tr-custom" placeholder="Ou digite o tipo…" style="width:180px;background-image:none;padding-right:10px;">
              <button class="btn sm" id="rem-tr-add">+ Adicionar regra</button>
            </div>
          </div>
          <div class="grid-2" style="gap:12px;">
            ${rem.typeRules.map((r, i) => renderRuleCard(r, true, i)).join('')}
          </div>
          <div class="warn-banner" style="margin-top:0;">
            Obs. sobre Fullscreen Exclusivo (FSE): a opção Prioridade máxima é opcional e desligada por padrão nos níveis Baixa/Normal/Alta. Quando ativa, pode alternar foco brevemente se o driver bloquear em FSE verdadeiro.
          </div>`;
      } else {
        tabHtml = `
          <div class="grid-2" style="gap:14px;">
            <div class="card ${rem.tgTokenSet && rem.tgChatId ? 'active-cyan' : ''}" style="display:flex;flex-direction:column;gap:11px;">
              <div style="display:flex;align-items:center;justify-content:space-between;">
                <h3 class="card-title">Bot do Telegram</h3>
                <span class="badge ${rem.tgTokenSet && rem.tgChatId ? 'ok' : 'warn'}">${rem.tgTokenSet && rem.tgChatId ? 'Conectado' : rem.tgTokenSet ? 'Falta Chat ID' : 'Sem token'}</span>
              </div>
              <div style="font-size:12.5px;color:var(--text2);">Token do bot (Cofre do Windows) · <button class="btn sm" style="height:22px;padding:0 7px;font-size:11px;color:var(--accent);" data-toast="Abre https://t.me/BotFather">@BotFather</button> <button class="btn sm" style="height:22px;padding:0 7px;font-size:11px;color:var(--accent);" data-toast="Abre guia oficial de Bots">Guia oficial</button></div>
              <div style="display:flex;gap:6px;align-items:center;flex-wrap:wrap;">
                <div style="flex:1;min-width:130px;background:var(--bg);border:1px solid var(--border);border-radius:7px;padding:7px 10px;font-size:12.5px;color:${rem.tgTokenSet ? 'var(--text)' : 'var(--muted)'};">${rem.tgTokenSet ? esc(rem.tgHint) : 'Não configurado'}</div>
                <button class="btn sm" id="rem-tg-paste">Colar token</button>
                <button class="btn sm" id="rem-tg-dig">Digitar</button>
                <button class="btn sm" id="rem-tg-del" ${rem.tgTokenSet ? '' : 'disabled'}>Remover</button>
              </div>
              <div class="kv-row">
                <span class="kv-k">Chat ID de destino</span>
                <input class="select" id="rem-tg-chat" value="${esc(rem.tgChatId)}" style="width:200px;background-image:none;padding-right:10px;">
              </div>
              <div class="kv-row">
                <span class="kv-k">Quando enviar</span>
                <select class="select" style="width:220px;">
                  ${['Alta e Máxima + marcados', 'Todos os lembretes', 'Somente marcados'].map((o) => `<option ${rem.tgWhen === o ? 'selected' : ''}>${o}</option>`).join('')}
                </select>
              </div>
              <div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap;">
                <button class="btn sm" id="rem-tg-test" ${rem.tgTokenSet && rem.tgChatId ? '' : 'disabled'}>Testar envio</button>
                ${rem.tgStatus ? `<span style="font-size:12.5px;color:var(--ok);">${esc(rem.tgStatus)}</span>` : ''}
              </div>
              <div style="font-size:11.5px;color:var(--muted);">Enviado de forma assíncrona via WinHTTP (api.telegram.org). O token nunca vai para config.ini nem para logs.</div>
            </div>

            <div class="card ${rem.driveSync || rem.p2pSync ? 'active-ok' : ''}" style="display:flex;flex-direction:column;gap:11px;">
              <div style="display:flex;align-items:center;justify-content:space-between;">
                <h3 class="card-title">Sincronização entre Prismas</h3>
                <span class="badge ${syncCls}">${esc(syncTxt)}</span>
              </div>
              <label class="switch-wrap" id="rem-drv-sw" style="justify-content:space-between;">
                <span>Google Drive assíncrono (reminders.json)</span>${swHtml(rem.driveSync)}
              </label>
              <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;font-size:12px;color:var(--muted);">
                <span>${rem.driveSync ? `Última sincronização: ${esc(rem.driveLast)}` : 'Desligado.'}</span>
                <button class="btn sm" data-toast="Sincronização com Google Drive iniciada">Sincronizar agora</button>
              </div>
              <div style="border-top:1px solid var(--line);padding-top:10px;display:flex;flex-direction:column;gap:8px;">
                <label class="switch-wrap" id="rem-p2p-sw" style="justify-content:space-between;">
                  <span>P2P em tempo real (via iroh)</span>${swHtml(rem.p2pSync)}
                </label>
                <div style="font-size:12px;color:var(--muted);">Este PC: Desktop-Casa (a8f3d91c) · ativo</div>
                <div style="display:flex;gap:6px;flex-wrap:wrap;">
                  <button class="btn sm" id="rem-p2p-gen">Gerar código</button>
                  <input class="select" placeholder="Código (ex.: K7M2-QX9P)" style="flex:1;min-width:130px;background-image:none;padding-right:10px;">
                  <button class="btn sm" data-toast="Pareamento P2P iniciado">Parear</button>
                </div>
                ${
                  rem.p2pInvite
                    ? `<div style="background:var(--bg);border:1px solid var(--accent-bd);border-radius:7px;padding:7px 10px;display:flex;align-items:center;justify-content:space-between;">
                        <span style="font-size:12.5px;color:var(--accent);font-weight:600;">Código: ${esc(rem.p2pInvite)} · Publicado ✓</span>
                        <button class="btn sm" data-toast="Código P2P copiado">Copiar</button>
                      </div>`
                    : ''
                }
                ${rem.p2pPeers
                  .map(
                    (p) => `
                    <div style="display:flex;align-items:center;justify-content:space-between;border-top:1px solid var(--line);padding-top:6px;">
                      <span style="font-size:13px;">${esc(p.name)}</span>
                      <div style="display:flex;align-items:center;gap:6px;">
                        <span class="badge ${p.online ? 'ok' : ''}">${p.online ? 'Online' : 'Offline'}</span>
                        <button class="btn sm" data-rem-peer-rm="${esc(p.id)}">Remover</button>
                      </div>
                    </div>`
                  )
                  .join('')}
              </div>
            </div>
          </div>`;
      }

      let modalHtml = '';
      if (rem.editor) {
        const ed = rem.editor;
        modalHtml = `
          <div class="modal-backdrop" id="rem-modal-bd" style="inset:0;">
            <div class="palette-modal" style="width:620px;max-height:92%;display:flex;flex-direction:column;">
              <div style="display:flex;align-items:center;justify-content:space-between;padding:14px 18px;border-bottom:1px solid var(--line);">
                <h3 class="card-title">${ed.id ? 'Editar lembrete' : 'Novo lembrete'}</h3>
                <button class="btn sm" id="rem-ed-x">✕</button>
              </div>
              <div style="padding:14px 18px;overflow-y:auto;display:flex;flex-direction:column;gap:10px;">
                <div>
                  <div style="font-size:12px;color:var(--muted);margin-bottom:4px;">Título</div>
                  <input class="select" id="rem-ed-title" value="${esc(ed.title)}" placeholder="Ex.: Tomar remédio, Reunião semanal…" style="background-image:none;padding-right:10px;">
                </div>
                <div class="grid-2" style="gap:10px;">
                  <div>
                    <div style="font-size:12px;color:var(--muted);margin-bottom:4px;">Tipo</div>
                    <select class="select" id="rem-ed-kind">
                      ${['Pessoal', 'Trabalho', 'Saúde', 'Backup', 'Viagem', 'Jogos', 'Personalizado…'].map((t) => `<option ${ed.kind === t ? 'selected' : ''}>${t}</option>`).join('')}
                    </select>
                  </div>
                  <div>
                    <div style="font-size:12px;color:var(--muted);margin-bottom:4px;">Importância</div>
                    <select class="select" id="rem-ed-imp">
                      ${['Baixa', 'Normal', 'Alta', 'Máxima'].map((i) => `<option ${ed.imp === i ? 'selected' : ''}>${i}</option>`).join('')}
                    </select>
                  </div>
                </div>
                <div>
                  <div style="display:flex;align-items:center;justify-content:space-between;margin-bottom:4px;">
                    <span style="font-size:12px;color:var(--muted);">Data e hora</span>
                    <div style="display:flex;gap:6px;">
                      <button class="btn sm" style="height:24px;font-size:11.5px;" data-toast="+15 min aplicado">+15 min</button>
                      <button class="btn sm" style="height:24px;font-size:11.5px;" data-toast="+1 hora aplicado">+1 hora</button>
                      <button class="btn sm" style="height:24px;font-size:11.5px;" data-toast="Amanhã aplicado">Amanhã</button>
                    </div>
                  </div>
                  <div style="display:flex;gap:6px;flex-wrap:wrap;">
                    <div class="stepper"><button>-</button><span class="val">${ed.day}</span><button>+</button></div>
                    <div class="stepper"><button>-</button><span class="val">${ed.month}</span><button>+</button></div>
                    <div class="stepper"><button>-</button><span class="val">${ed.year}</span><button>+</button></div>
                    <div class="stepper"><button>-</button><span class="val">${ed.hour}h</span><button>+</button></div>
                    <div class="stepper"><button>-</button><span class="val">${ed.minute}m</span><button>+</button></div>
                  </div>
                </div>
                <div class="grid-2" style="gap:10px;">
                  <div>
                    <div style="font-size:12px;color:var(--muted);margin-bottom:4px;">Repetição</div>
                    <select class="select" id="rem-ed-rep">
                      ${['Único', 'Diário', 'Semanal', 'Mensal', 'A cada N minutos', 'A cada N horas'].map((r) => `<option ${ed.repKind === r ? 'selected' : ''}>${r}</option>`).join('')}
                    </select>
                  </div>
                  <div>
                    <div style="font-size:12px;color:var(--muted);margin-bottom:4px;">Detalhes / corpo</div>
                    <input class="select" id="rem-ed-body" value="${esc(ed.body)}" placeholder="Observações mostradas na notificação…" style="background-image:none;padding-right:10px;">
                  </div>
                </div>
                ${
                  ed.repKind === 'Semanal'
                    ? `<div style="display:flex;gap:6px;flex-wrap:wrap;">
                        ${DAYS_SHORT.map((d, di) => `<button class="btn sm ${ed.repDays & (1 << di) ? 'ok' : ''}" data-rem-wd="${di}" style="height:26px;">${d}</button>`).join('')}
                      </div>`
                    : ''
                }
                <div class="grid-2" style="gap:10px;">
                  <div>
                    <div style="font-size:12px;color:var(--muted);margin-bottom:4px;">Gatilho ao ativar</div>
                    <select class="select" id="rem-ed-tk">
                      <option value="None" ${ed.trigKind === 'None' ? 'selected' : ''}>Nenhum</option>
                      <option value="Url" ${ed.trigKind === 'Url' ? 'selected' : ''}>Abrir link da internet</option>
                      <option value="App" ${ed.trigKind === 'App' ? 'selected' : ''}>Abrir programa do PC</option>
                    </select>
                  </div>
                  <div>
                    <div style="font-size:12px;color:var(--muted);margin-bottom:4px;">Modo do gatilho</div>
                    <select class="select">
                      <option ${ed.trigMode.includes('Botão') ? 'selected' : ''}>Botão na notificação</option>
                      <option ${ed.trigMode.includes('auto') ? 'selected' : ''}>Abrir automaticamente ao disparar</option>
                    </select>
                  </div>
                </div>
                ${
                  ed.trigKind !== 'None'
                    ? `<div>
                        <input class="select" value="${esc(ed.trigVal)}" placeholder="${ed.trigKind === 'Url' ? 'https://exemplo.com' : 'C:\\Pasta\\programa.exe'}" style="background-image:none;padding-right:10px;">
                        <div style="font-size:11.5px;color:var(--ok);margin-top:3px;">Gatilho válido ✓</div>
                      </div>`
                    : ''
                }
                <div style="background:var(--bg);border:1px solid var(--border);border-radius:8px;padding:10px 12px;display:flex;flex-direction:column;gap:8px;">
                  <label class="switch-wrap" id="rem-ed-tg-sw" style="justify-content:space-between;">
                    <span>Enviar também no Telegram</span>${swHtml(ed.tg)}
                  </label>
                  <label class="switch-wrap" id="rem-ed-fse-sw" style="justify-content:space-between;">
                    <span>Prioridade máxima até em jogo Fullscreen Exclusivo (FSE)</span>${swHtml(ed.fse)}
                  </label>
                </div>
              </div>
              <div style="display:flex;align-items:center;justify-content:space-between;padding:12px 18px;border-top:1px solid var(--line);">
                <div>${ed.id ? '<button class="btn sm danger" id="rem-ed-del">Excluir</button>' : ''}</div>
                <div style="display:flex;gap:8px;">
                  <button class="btn sm" id="rem-ed-no">Cancelar</button>
                  <button class="btn sm ok" id="rem-ed-save">Salvar lembrete</button>
                </div>
              </div>
            </div>
          </div>`;
      }

      return `
        <div class="page-head">
          <div>
            <h1 class="page-title">Lembretes</h1>
            <p class="page-sub">Alertas com som, gatilhos, Telegram e sincronização.</p>
          </div>
          <div class="head-actions">
            <span class="badge ${syncCls}">${esc(syncTxt)}</span>
            <button class="btn primary" id="rem-new-btn">+ Novo lembrete</button>
          </div>
        </div>
        <div class="tabs">
          <button class="tab-btn ${rem.tab === 0 ? 'active' : ''}" data-rem-tab="0">Lembretes (${activeCount})</button>
          <button class="tab-btn ${rem.tab === 1 ? 'active' : ''}" data-rem-tab="1">Histórico (${rem.history.length}/${rem.histLimit})</button>
          <button class="tab-btn ${rem.tab === 2 ? 'active' : ''}" data-rem-tab="2">Notificações</button>
          <button class="tab-btn ${rem.tab === 3 ? 'active' : ''}" data-rem-tab="3">Sincronização &amp; Telegram (${rem.p2pPeers.length} PCs)</button>
        </div>
        ${tabHtml}
        ${modalHtml}
      `;
    },
    bind(el, ctx) {
      el.querySelectorAll('[data-rem-tab]').forEach((b) =>
        b.addEventListener('click', () => {
          rem.tab = +b.dataset.remTab;
          ctx.rerender();
        })
      );
      el.querySelector('#rem-new-btn')?.addEventListener('click', () => {
        openRemEditor(null);
        ctx.rerender();
      });
      el.querySelector('#rem-empty-new')?.addEventListener('click', () => {
        openRemEditor(null);
        ctx.rerender();
      });
      el.querySelector('#rem-search')?.addEventListener('input', (e) => {
        rem.search = e.target.value;
        ctx.rerenderKeepFocus('#rem-search');
      });
      el.querySelector('#rem-filter-type')?.addEventListener('change', (e) => {
        rem.filterType = e.target.value;
        ctx.rerender();
      });
      el.querySelector('#rem-sort-sel')?.addEventListener('change', (e) => {
        rem.sortBy = e.target.value;
        ctx.rerender();
      });
      el.querySelectorAll('[data-rem-tog]').forEach((s) =>
        s.addEventListener('click', () => {
          const it = rem.items.find((x) => x.id === s.dataset.remTog);
          if (it) it.enabled = !it.enabled;
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-rem-snooze]').forEach((b) =>
        b.addEventListener('click', () => {
          const it = rem.items.find((x) => x.id === b.dataset.remSnooze);
          if (it) it.snoozed = true;
          ctx.toast(`Adiado por ${rem.snoozeMins} min`);
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-rem-done]').forEach((b) =>
        b.addEventListener('click', () => {
          const it = rem.items.find((x) => x.id === b.dataset.remDone);
          if (it) {
            it.enabled = false;
            rem.history.unshift({ id: `h-${Date.now()}`, title: it.title, kind: it.kind, importance: it.importance, impCls: it.impCls, at: 'Agora', action: 'Concluído', pc: 'Desktop-Casa' });
          }
          ctx.toast('Lembrete concluído e registrado no histórico');
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-rem-edit]').forEach((b) =>
        b.addEventListener('click', () => {
          const it = rem.items.find((x) => x.id === b.dataset.remEdit);
          if (it) openRemEditor(it);
          ctx.rerender();
        })
      );
      el.querySelector('#rem-hl-dec')?.addEventListener('click', () => { rem.histLimit = Math.max(10, rem.histLimit - 10); ctx.rerender(); });
      el.querySelector('#rem-hl-inc')?.addEventListener('click', () => { rem.histLimit = Math.min(200, rem.histLimit + 10); ctx.rerender(); });
      el.querySelector('#rem-hist-clear')?.addEventListener('click', () => { rem.history = []; ctx.toast('Histórico limpo'); ctx.rerender(); });
      el.querySelector('#rem-snz-dec')?.addEventListener('click', () => { rem.snoozeMins = Math.max(1, rem.snoozeMins - 5); ctx.rerender(); });
      el.querySelector('#rem-snz-inc')?.addEventListener('click', () => { rem.snoozeMins = Math.min(120, rem.snoozeMins + 5); ctx.rerender(); });
      el.querySelectorAll('[data-rem-rsw]').forEach((s) =>
        s.addEventListener('click', () => {
          const [grp, idxStr, field] = s.dataset.remRsw.split(':');
          const arr = grp === 't' ? rem.typeRules : rem.impRules;
          const r = arr[+idxStr];
          if (r) r[field] = !r[field];
          ctx.rerender();
        })
      );
      el.querySelector('#rem-tr-add')?.addEventListener('click', () => {
        const inp = el.querySelector('#rem-tr-custom');
        const name = (inp?.value || '').trim() || 'Jogos';
        rem.typeRules.push({ key: `Tipo: ${name}`, cls: 'cyan', style: 'Padrão', pos: 'Canto inferior direito', dur: '12 s', sound: 'Toque Prisma', vol: 60, top: true, fse: false, tg: false });
        ctx.rerender();
      });
      el.querySelectorAll('[data-rem-trm]').forEach((b) =>
        b.addEventListener('click', () => {
          rem.typeRules.splice(+b.dataset.remTrm, 1);
          ctx.rerender();
        })
      );
      el.querySelector('#rem-tg-paste')?.addEventListener('click', () => { rem.tgTokenSet = true; rem.tgHint = '••••••PrismaBot'; ctx.toast('Token salvo no Cofre do Windows'); ctx.rerender(); });
      el.querySelector('#rem-tg-del')?.addEventListener('click', () => { rem.tgTokenSet = false; rem.tgStatus = ''; ctx.toast('Token removido do Cofre'); ctx.rerender(); });
      el.querySelector('#rem-tg-test')?.addEventListener('click', () => { rem.tgStatus = 'Mensagem de teste enviada ✓'; ctx.rerender(); });
      el.querySelector('#rem-drv-sw')?.addEventListener('click', () => { rem.driveSync = !rem.driveSync; ctx.rerender(); });
      el.querySelector('#rem-p2p-sw')?.addEventListener('click', () => { rem.p2pSync = !rem.p2pSync; ctx.rerender(); });
      el.querySelector('#rem-p2p-gen')?.addEventListener('click', () => { rem.p2pInvite = 'M4R9-ZT2W'; ctx.rerender(); });
      el.querySelectorAll('[data-rem-peer-rm]').forEach((b) =>
        b.addEventListener('click', () => {
          rem.p2pPeers = rem.p2pPeers.filter((p) => p.id !== b.dataset.remPeerRm);
          ctx.rerender();
        })
      );

      // Modal Editor
      el.querySelector('#rem-ed-x')?.addEventListener('click', () => { rem.editor = null; ctx.rerender(); });
      el.querySelector('#rem-ed-no')?.addEventListener('click', () => { rem.editor = null; ctx.rerender(); });
      el.querySelector('#rem-ed-tg-sw')?.addEventListener('click', () => { if (rem.editor) rem.editor.tg = !rem.editor.tg; ctx.rerender(); });
      el.querySelector('#rem-ed-fse-sw')?.addEventListener('click', () => { if (rem.editor) rem.editor.fse = !rem.editor.fse; ctx.rerender(); });
      el.querySelector('#rem-ed-tk')?.addEventListener('change', (e) => { if (rem.editor) rem.editor.trigKind = e.target.value; ctx.rerender(); });
      el.querySelector('#rem-ed-rep')?.addEventListener('change', (e) => { if (rem.editor) rem.editor.repKind = e.target.value; ctx.rerender(); });
      el.querySelector('#rem-ed-del')?.addEventListener('click', () => {
        if (rem.editor?.id) rem.items = rem.items.filter((x) => x.id !== rem.editor.id);
        rem.editor = null;
        ctx.rerender();
      });
      el.querySelector('#rem-ed-save')?.addEventListener('click', () => {
        const title = (el.querySelector('#rem-ed-title')?.value || '').trim() || 'Novo lembrete';
        const kind = el.querySelector('#rem-ed-kind')?.value || 'Pessoal';
        const imp = el.querySelector('#rem-ed-imp')?.value || 'Normal';
        const body = el.querySelector('#rem-ed-body')?.value || '';
        const impCls = imp === 'Máxima' ? 'rec' : imp === 'Alta' ? 'warn' : imp === 'Normal' ? 'cyan' : '';
        if (rem.editor?.id) {
          const it = rem.items.find((x) => x.id === rem.editor.id);
          if (it) Object.assign(it, { title, kind, importance: imp, impCls, body, telegram: rem.editor.tg, fse: rem.editor.fse });
        } else {
          rem.items.unshift({
            id: `r-${Date.now()}`,
            enabled: true,
            title,
            kind,
            importance: imp,
            impCls,
            body,
            due: '12/12/2026 19:00',
            repeat: rem.editor?.repKind || 'Único',
            triggerKind: rem.editor?.trigKind || 'None',
            triggerMode: 'botão',
            triggerVal: rem.editor?.trigVal || '',
            telegram: Boolean(rem.editor?.tg),
            fse: Boolean(rem.editor?.fse),
            snoozed: false,
          });
        }
        rem.editor = null;
        ctx.toast('Lembrete salvo');
        ctx.rerender();
      });
    },
  };

  // ============================================================================
  // 5. WIDGET (src/pages/widget.rs + src/overlays.rs)
  // ============================================================================
  const WIDGET_ITEMS = [
    { bit: 0, label: 'Uso da CPU', short: 'CPU', val: '28%', pct: 28, big: '28' },
    { bit: 1, label: 'Uso da GPU', short: 'GPU', val: '64%', pct: 64, big: '64' },
    { bit: 2, label: 'RAM', short: 'RAM', val: '14,2 GB', pct: 44, big: '44' },
    { bit: 3, label: 'VRAM', short: 'VRAM', val: '6,8 GB', pct: 57, big: '57' },
    { bit: 4, label: 'Temperatura da CPU', short: 'CPU °C', val: '61 °C', pct: 61, big: '61' },
    { bit: 5, label: 'Temperatura da GPU', short: 'GPU °C', val: '68 °C', pct: 68, big: '68' },
    { bit: 6, label: 'Plano de energia', short: 'Plano', val: 'Prisma Jogo', pct: null },
    { bit: 7, label: 'HDR', short: 'HDR', val: 'Ligado', pct: null },
    { bit: 8, label: 'VRR', short: 'VRR', val: 'Ligado', pct: null },
  ];

  const WIDGET_STYLES = ['Pílula', 'Barras finas', 'Anéis', 'Instrumento'];

  const wg = {
    visible: true,
    hotkey: 'Ctrl + Shift + W',
    recordingHk: false,
    dock: true,
    dockLeft: false, // false = Ao lado do relógio, true = No canto esquerdo
    panelClick: true,
    panelOpenPreview: false,
    style: 0, // 0 Pílula, 1 Barras finas, 2 Anéis, 3 Instrumento
    itemsMask: 0b111111111, // all 9 bits
  };

  function wgActiveItems() {
    return WIDGET_ITEMS.filter((it) => (wg.itemsMask & (1 << it.bit)) !== 0);
  }

  function renderWidgetPreviewBox(styleIdx, activeItems, compact = false) {
    const gauges = activeItems.filter((i) => i.pct !== null);
    const texts = activeItems.filter((i) => i.pct === null);
    if (styleIdx === 0) {
      return `
        <div style="display:inline-flex;align-items:center;gap:${compact ? 9 : 13}px;padding:${compact ? '6px 12px' : '8px 16px'};border-radius:999px;background:#0d1016;border:1px solid var(--border2);flex-wrap:wrap;max-width:100%;">
          ${activeItems
            .map(
              (it) => `<span style="font-size:${compact ? 11.5 : 12.5}px;white-space:nowrap;">
                <span style="color:#c5cad6;">${esc(it.short)}</span>
                <strong style="color:${it.pct !== null && it.pct >= 90 ? 'var(--warn)' : '#fff'};margin-left:4px;">${esc(it.val)}</strong>
              </span>`
            )
            .join('')}
        </div>`;
    }
    if (styleIdx === 1) {
      return `
        <div style="background:#0d1016;border:1px solid var(--border2);border-radius:11px;padding:10px 13px;width:${compact ? '230px' : '270px'};display:flex;flex-direction:column;gap:7px;">
          ${activeItems
            .slice(0, compact ? 5 : 9)
            .map(
              (it) => `
              <div>
                <div style="display:flex;justify-content:space-between;font-size:12px;">
                  <span style="color:#c5cad6;">${esc(it.short)}</span>
                  <strong style="color:#fff;">${esc(it.val)}</strong>
                </div>
                ${it.pct !== null ? `<div style="height:3px;border-radius:99px;background:rgba(255,255,255,0.12);margin-top:3px;"><div style="height:100%;width:${it.pct}%;border-radius:99px;background:${it.pct >= 90 ? 'var(--warn)' : 'var(--accent)'};"></div></div>` : ''}
              </div>`
            )
            .join('')}
        </div>`;
    }
    if (styleIdx === 2) {
      return `
        <div style="background:#0d1016;border:1px solid var(--border2);border-radius:14px;padding:10px 14px;display:inline-flex;flex-direction:column;gap:8px;max-width:100%;">
          <div style="display:flex;gap:12px;flex-wrap:wrap;">
            ${gauges
              .slice(0, compact ? 4 : 6)
              .map((it) => {
                const r = 18;
                const c = 2 * Math.PI * r;
                const off = c * (1 - it.pct / 100);
                return `
                  <div style="display:flex;flex-direction:column;align-items:center;gap:2px;">
                    <svg width="46" height="46" viewBox="0 0 46 46">
                      <circle cx="23" cy="23" r="${r}" fill="none" stroke="rgba(255,255,255,0.14)" stroke-width="4"/>
                      <circle cx="23" cy="23" r="${r}" fill="none" stroke="${it.pct >= 90 ? '#ffb469' : '#72c6ff'}" stroke-width="4" stroke-dasharray="${c.toFixed(1)}" stroke-dashoffset="${off.toFixed(1)}" transform="rotate(-90 23 23)" stroke-linecap="round"/>
                      <text x="23" y="27" text-anchor="middle" fill="#fff" font-size="11.5" font-weight="600">${esc(it.big)}</text>
                    </svg>
                    <span style="font-size:10.5px;color:#c5cad6;">${esc(it.short)}</span>
                  </div>`;
              })
              .join('')}
          </div>
          ${texts.length ? `<div style="display:flex;gap:12px;flex-wrap:wrap;font-size:11.5px;">${texts.map((t) => `<span style="color:#c5cad6;">${esc(t.short)}: <strong style="color:#fff;">${esc(t.val)}</strong></span>`).join('')}</div>` : ''}
        </div>`;
    }
    return `
      <div style="display:inline-flex;flex-direction:column;gap:6px;padding:8px 12px;background:#0d1016;border:1px solid var(--line);border-radius:10px;max-width:100%;">
        <div style="display:flex;gap:16px;flex-wrap:wrap;">
          ${gauges
            .slice(0, compact ? 4 : 6)
            .map(
              (it) => `<div>
                <div style="font-size:11px;font-weight:600;color:#eef1f7;">${esc(it.short)}</div>
                <div style="font-size:28px;line-height:1;color:${it.pct >= 90 ? 'var(--warn)' : '#fff'};">${esc(it.big)}</div>
              </div>`
            )
            .join('')}
        </div>
        ${texts.length ? `<div style="display:flex;gap:12px;flex-wrap:wrap;font-size:12px;color:#fff;font-weight:600;">${texts.map((t) => `<span>${esc(t.short)} ${esc(t.val)}</span>`).join('')}</div>` : ''}
      </div>`;
  }

  const screenWidget = {
    id: 'widget',
    label: '5. Widget',
    navPage: 'Widget',
    source: 'src/pages/widget.rs + src/overlays.rs',
    states: [
      {
        id: 'taskbar-pill',
        label: 'Pílula na barra de tarefas',
        apply() {
          wg.visible = true;
          wg.dock = true;
          wg.dockLeft = false;
          wg.panelClick = true;
          wg.panelOpenPreview = false;
          wg.style = 0;
          wg.itemsMask = 0b111111111;
          wg.recordingHk = false;
        },
      },
      {
        id: 'rings-floating',
        label: 'Anéis flutuantes (solto)',
        apply() {
          wg.visible = true;
          wg.dock = false;
          wg.panelOpenPreview = false;
          wg.style = 2;
          wg.itemsMask = 0b111110011;
        },
      },
      {
        id: 'detail-panel',
        label: 'Painel detalhado aberto',
        apply() {
          wg.visible = true;
          wg.dock = true;
          wg.panelClick = true;
          wg.panelOpenPreview = true;
          wg.style = 0;
          wg.itemsMask = 0b111111111;
        },
      },
      {
        id: 'off',
        label: 'Widget desligado',
        apply() {
          wg.visible = false;
          wg.panelOpenPreview = false;
        },
      },
    ],
    audit: [
      {
        area: 'Controles e Barra de Tarefas (widget.rs)',
        items: [
          'Botão <code>Voltar ao padrão</code> no cabeçalho',
          'Cartão <code>Mostrar widget</code> com switch pílula e badge <code>Ativo</code> / <code>Desligado</code>',
          'Cartão <code>Atalho para ligar e desligar</code> com gravador <code>.hotkey-box</code>',
          'Cartão <code>Prender na barra de tarefas (estilo Pílula)</code> com switch pílula e seletor <code>Ao lado do relógio</code> / <code>No canto esquerdo</code>',
          'Cartão <code>Clique no widget da barra abre o painel detalhado</code> com switch pílula',
        ],
      },
      {
        area: 'Estilos, Itens e Painel Detalhado (overlays.rs)',
        items: [
          'Prévia ao vivo na barra de tarefas / área de trabalho + 4 cartões selecionáveis com badge <code>Em uso</code>: <code>Pílula</code>, <code>Barras finas</code>, <code>Anéis</code> e <code>Instrumento</code>',
          'Lista <code>O que aparece</code> com 9 switches pílula (<code>Uso da CPU</code>, <code>Uso da GPU</code>, <code>RAM</code>, <code>VRAM</code>, <code>Temperatura da CPU</code>, <code>Temperatura da GPU</code>, <code>Plano de energia</code>, <code>HDR</code>, <code>VRR</code>) mantendo ao menos 1 item ativo',
          'Prévia do <code>Painel detalhado</code> (CPU GHz/°C/Processos/Threads/Handles/Ligado há, RAM comprometida, GPU °C/Ventoinha/VRAM/Clock/Watts, Discos e Rede)',
        ],
      },
    ],
    render() {
      const activeItems = wgActiveItems();
      return `
        <div class="page-head">
          <div>
            <h1 class="page-title">Widget</h1>
            <p class="page-sub">Mostra uso, temperatura, plano de energia, HDR e VRR por cima de tudo. Arraste para mudar de lugar.</p>
          </div>
          <div class="head-actions">
            <button class="btn sm" id="wg-defaults">Voltar ao padrão</button>
          </div>
        </div>

        <div class="grid-2" style="gap:12px;">
          <div class="card ${wg.visible ? 'active-cyan' : ''}" style="display:flex;align-items:center;justify-content:space-between;gap:12px;">
            <label class="switch-wrap" id="wg-on-sw" style="flex:1;">
              ${swHtml(wg.visible)}
              <span style="font-weight:600;">Mostrar widget</span>
            </label>
            <span class="badge ${wg.visible ? 'ok' : ''}">${wg.visible ? 'Ativo' : 'Desligado'}</span>
          </div>

          <div class="card" style="display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap;">
            <span style="font-size:13px;color:var(--text2);">Atalho para ligar e desligar</span>
            <button class="hotkey-box ${wg.recordingHk ? 'rec' : ''}" id="wg-hk-btn" style="min-width:190px;">
              <span>${wg.recordingHk ? 'Pressione o atalho…' : esc(wg.hotkey)}</span>
            </button>
          </div>

          <div class="card ${wg.dock ? 'active-ok' : ''}" style="display:flex;flex-direction:column;gap:8px;">
            <label class="switch-wrap" id="wg-dock-sw" style="justify-content:space-between;">
              <span>Prender na barra de tarefas (estilo Pílula)</span>
              ${swHtml(wg.dock)}
            </label>
            <select class="select" id="wg-side-sel" ${!wg.dock ? 'disabled' : ''}>
              <option value="0" ${!wg.dockLeft ? 'selected' : ''}>Ao lado do relógio</option>
              <option value="1" ${wg.dockLeft ? 'selected' : ''}>No canto esquerdo</option>
            </select>
          </div>

          <div class="card ${wg.panelClick ? 'active-ok' : ''}" style="display:flex;align-items:center;justify-content:space-between;gap:12px;">
            <label class="switch-wrap" id="wg-panel-sw" style="flex:1;justify-content:space-between;">
              <span>Clique no widget da barra abre o painel detalhado</span>
              ${swHtml(wg.panelClick)}
            </label>
          </div>
        </div>

        <!-- Prévia realista ao vivo -->
        <div class="card" style="display:flex;flex-direction:column;gap:10px;">
          <div class="card-head" style="margin-bottom:0;">
            <div style="display:flex;align-items:center;gap:8px;">
              <h3 class="card-title">Prévia ao vivo</h3>
              <span class="badge cyan">${wg.dock && wg.style === 0 ? (wg.dockLeft ? 'Barra de tarefas · Canto esquerdo' : 'Barra de tarefas · Ao lado do relógio') : 'Flutuante por cima de tudo'}</span>
            </div>
            <button class="btn sm" id="wg-toggle-panel-prev">${wg.panelOpenPreview ? 'Fechar painel detalhado' : 'Ver painel detalhado'}</button>
          </div>

          ${
            !wg.visible
              ? '<div style="padding:18px 12px;background:var(--bg);border:1px dashed var(--border);border-radius:10px;text-align:center;color:var(--muted);">Widget desligado. Ative "Mostrar widget" ou use o atalho global para exibir.</div>'
              : `<div style="background:var(--bg);border:1px solid var(--border);border-radius:10px;padding:14px;display:flex;flex-direction:column;gap:12px;">
                  ${
                    wg.panelOpenPreview
                      ? `<div style="align-self:flex-end;width:330px;max-width:100%;background:#181c24;border:1px solid var(--border2);border-radius:12px;padding:12px 14px;display:flex;flex-direction:column;gap:10px;">
                          <div>
                            <div style="display:flex;justify-content:space-between;font-weight:600;font-size:13.5px;"><span>CPU</span><span style="color:var(--accent);">28%</span></div>
                            <div class="bar-track" style="height:4px;margin:4px 0;"><div class="bar-fill" style="width:28%;"></div></div>
                            <div style="display:flex;justify-content:space-between;font-size:11.5px;color:var(--muted);"><span>Velocidade: 4,85 GHz</span><span>Temp: 61 °C</span></div>
                            <div style="display:flex;justify-content:space-between;font-size:11.5px;color:var(--muted);"><span>Mín/méd/máx (1 min): 14% / 26% / 48%</span></div>
                          </div>
                          <div style="border-top:1px solid var(--line);padding-top:8px;">
                            <div style="display:flex;justify-content:space-between;font-weight:600;font-size:13.5px;"><span>RAM</span><span style="color:var(--accent);">44%</span></div>
                            <div class="bar-track" style="height:4px;margin:4px 0;"><div class="bar-fill" style="width:44%;"></div></div>
                            <div style="font-size:11.5px;color:var(--muted);">Em uso: 14,2 GB de 32,0 GB · Disponível: 17,8 GB</div>
                          </div>
                          <div style="border-top:1px solid var(--line);padding-top:8px;">
                            <div style="display:flex;justify-content:space-between;font-weight:600;font-size:13.5px;"><span>GPU</span><span style="color:var(--accent);">64%</span></div>
                            <div class="bar-track" style="height:4px;margin:4px 0;"><div class="bar-fill" style="width:64%;"></div></div>
                            <div style="display:flex;justify-content:space-between;font-size:11.5px;color:var(--muted);"><span>68 °C · Ventoinha 52%</span><span>192 W / 320 W</span></div>
                          </div>
                          <div style="border-top:1px solid var(--line);padding-top:8px;display:flex;justify-content:space-between;font-size:11.5px;color:var(--text2);">
                            <span>Discos: C: 184 GB livres</span><span>Rede: ↓ 12,4 MB/s ↑ 1,8 MB/s</span>
                          </div>
                        </div>`
                      : ''
                  }
                  <div style="display:flex;justify-content:${wg.dock && wg.style === 0 ? (wg.dockLeft ? 'flex-start' : 'flex-end') : 'center'};align-items:center;">
                    ${renderWidgetPreviewBox(wg.dock && wg.style === 0 ? 0 : wg.style, activeItems, false)}
                  </div>
                  ${
                    wg.dock && wg.style === 0
                      ? `<div style="border-top:1px solid var(--line);padding-top:8px;display:flex;align-items:center;justify-content:space-between;font-size:11.5px;color:var(--muted);">
                          <span>[⊞ Iniciar] · [Apps centralizados]</span>
                          <span>${wg.dockLeft ? 'Widget no canto esquerdo · ' : 'Widget ao lado da bandeja · '}07:42 · 12/12/2026</span>
                        </div>`
                      : ''
                  }
                </div>`
          }
        </div>

        <div class="energy-split">
          <div class="grid-2" style="gap:12px;">
            ${WIDGET_STYLES.map((stName, idx) => {
              const sel = wg.style === idx;
              return `
                <div class="card ${sel ? 'active-cyan' : ''}" data-wg-style="${idx}" style="cursor:pointer;display:flex;flex-direction:column;gap:10px;border-color:${sel ? 'var(--accent)' : 'var(--border)'};">
                  <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;">
                    <h3 class="card-title">${esc(stName)}</h3>
                    ${sel ? '<span class="badge cyan">Em uso</span>' : ''}
                  </div>
                  <div style="background:var(--bg);border:1px solid ${sel ? 'var(--accent-bd)' : 'var(--line)'};border-radius:10px;padding:10px;min-height:92px;display:flex;align-items:center;justify-content:center;overflow:hidden;">
                    ${renderWidgetPreviewBox(idx, activeItems, true)}
                  </div>
                </div>`;
            }).join('')}
          </div>

          <div class="card" style="display:flex;flex-direction:column;gap:8px;">
            <h3 class="card-title" style="margin-bottom:2px;">O que aparece</h3>
            ${WIDGET_ITEMS.map((it) => {
              const on = (wg.itemsMask & (1 << it.bit)) !== 0;
              return `
                <label class="switch-wrap" data-wg-item="${it.bit}" style="justify-content:space-between;padding:4px 2px;border-bottom:1px solid rgba(37,44,59,0.45);">
                  <span>${esc(it.label)}</span>
                  ${swHtml(on)}
                </label>`;
            }).join('')}
            <div style="font-size:11.5px;color:var(--muted);margin-top:2px;">Ao menos um item fica ligado para o widget não ficar vazio.</div>
          </div>
        </div>
      `;
    },
    bind(el, ctx) {
      el.querySelector('#wg-defaults')?.addEventListener('click', () => {
        wg.visible = false;
        wg.hotkey = 'Ctrl + Shift + W';
        wg.dock = false;
        wg.dockLeft = false;
        wg.panelClick = true;
        wg.style = 0;
        wg.itemsMask = 0b111111111;
        wg.panelOpenPreview = false;
        ctx.toast('Widget voltou ao padrão');
        ctx.rerender();
      });
      el.querySelector('#wg-on-sw')?.addEventListener('click', () => {
        wg.visible = !wg.visible;
        ctx.rerender();
      });
      el.querySelector('#wg-hk-btn')?.addEventListener('click', () => {
        wg.recordingHk = !wg.recordingHk;
        ctx.rerender();
      });
      el.querySelector('#wg-dock-sw')?.addEventListener('click', () => {
        wg.dock = !wg.dock;
        ctx.rerender();
      });
      el.querySelector('#wg-side-sel')?.addEventListener('change', (e) => {
        wg.dockLeft = e.target.value === '1';
        ctx.rerender();
      });
      el.querySelector('#wg-panel-sw')?.addEventListener('click', () => {
        wg.panelClick = !wg.panelClick;
        ctx.rerender();
      });
      el.querySelector('#wg-toggle-panel-prev')?.addEventListener('click', () => {
        wg.panelOpenPreview = !wg.panelOpenPreview;
        ctx.rerender();
      });
      el.querySelectorAll('[data-wg-style]').forEach((c) =>
        c.addEventListener('click', () => {
          wg.style = +c.dataset.wgStyle;
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-wg-item]').forEach((sw) =>
        sw.addEventListener('click', () => {
          const bit = +sw.dataset.wgItem;
          const next = (wg.itemsMask ^ (1 << bit)) & 0b111111111;
          if (next === 0) {
            ctx.toast('Pelo menos 1 item precisa ficar visível');
            return;
          }
          wg.itemsMask = next;
          ctx.rerender();
        })
      );
    },
  };

  return {
    screens: [screenVolume, screenControllers, screenShortcuts, screenReminders, screenWidget],
  };
})();

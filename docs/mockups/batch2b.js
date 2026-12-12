// Lote 2B — Mockups 100% fiéis às funções reais de:
// 5) Driver NVIDIA (src/pages/nvidia.rs + src/sys/nvset.rs)
// 6) Captura (src/pages/capture.rs)
// 7) Compartilhar tela (src/pages/share.rs + src/stream/opts.rs + src/stream/route.rs)
// 8) Shaders (src/pages/shaders.rs)

window.PRISMA_BATCH2B = (() => {
  const esc = (s) =>
    String(s ?? '').replace(/[&<>"']/g, (m) => ({
      '&': '&amp;',
      '<': '&lt;',
      '>': '&gt;',
      '"': '&quot;',
      "'": '&#39;',
    }[m]));

  const fmtDec = (v, dec = 2) => Number(v).toFixed(dec).replace('.', ',');

  // ==================== 5. DRIVER NVIDIA ====================
  const NV_OFF_ON = ['Desligado', 'Ligado'];
  const NV_NEWEST = ['Desligado', 'Usar o mais novo do driver'];
  const NV_QUALITY = ['O jogo decide', 'Desempenho ultra', 'Desempenho', 'Equilibrado', 'Qualidade', 'DLAA', 'Personalizada'];
  const NV_GSYNC_MODE = ['Desligado', 'Só tela cheia', 'Tela cheia e janela'];

  const NV_GROUPS = [
    {
      name: 'Sincronia e FPS',
      items: [
        { id: 'fps_lim', name: 'Limite de FPS', tip: 'Limita os quadros por segundo no driver, com ritmo estável. O limitador do Medidor usa esta mesma opção nos jogos dele.', kind: 'num', min: 10, max: 1000, step: 1, unit: ' FPS', start: 60, def: 'Desligado' },
        { id: 'fps_bg', name: 'Limite de FPS em segundo plano', tip: 'Limite usado enquanto o jogo não está em primeiro plano, para gastar menos energia.', kind: 'num', min: 5, max: 60, step: 1, unit: ' FPS', start: 30, def: 'Desligado' },
        { id: 'llm', name: 'Modo de baixa latência', tip: 'O mesmo do Painel de Controle da NVIDIA: menos quadros esperando na fila da placa. Em jogos com Reflex, o Reflex manda.', kind: 'list', opts: ['Desligado', 'Ligado', 'Ultra'], def: 'Desligado' },
        { id: 'llm_u', name: 'Baixa latência ultra', tip: 'A parte Ultra do modo acima, que acerta o ritmo para a fila ficar vazia. O Painel de Controle liga junto quando o modo é Ultra.', kind: 'list', opts: NV_OFF_ON, def: 'Desligado' },
        { id: 'prerender', name: 'Quadros preparados antes', tip: 'Quantos quadros a CPU prepara antes da placa mostrar. Menos dá menos atraso; mais pode suavizar com CPU fraca.', kind: 'list', opts: ['O jogo decide', '1', '2', '3', '4'], def: 'O jogo decide' },
        { id: 'vsync', name: 'VSync', tip: 'Sincronia vertical pelo driver. Com G-SYNC, VSync ligado e FPS um pouco abaixo dos Hz evitam cortes na imagem.', kind: 'list', opts: ['O jogo decide', 'Forçar desligado', 'Forçar ligado', 'Fast Sync', 'Metade dos Hz', 'Um terço dos Hz', 'Um quarto dos Hz'], def: 'O jogo decide' },
        { id: 'vsync_ad', name: 'VSync adaptativo', tip: 'Adaptativo desliga a sincronia quando o FPS cai abaixo dos Hz: troca travadas por cortes na imagem.', kind: 'list', opts: ['Normal', 'Adaptativo'], def: 'Normal' },
        { id: 'tb_ogl', name: 'Buffer triplo (OpenGL)', tip: 'Só vale em jogos OpenGL com VSync ligado.', kind: 'list', opts: NV_OFF_ON, def: 'Desligado' },
        { id: 'hz_pref', name: 'Taxa de atualização preferida', tip: 'Em tela cheia exclusiva, usa a taxa mais alta da tela mesmo quando o jogo pede outra.', kind: 'list', opts: ['O jogo decide', 'A mais alta'], def: 'O jogo decide' },
        { id: 'vk_dxgi', name: 'Apresentação Vulkan e OpenGL', tip: 'Pelo DXGI, jogos Vulkan e OpenGL se comportam como DirectX: ganham Auto HDR, sobreposições e janela sem borda com menos atraso.', kind: 'list', opts: ['Nativa', 'Pelo DXGI', 'Automática'], def: 'Automática' },
        { id: 'gsync', name: 'G-SYNC', tip: 'Liga ou desliga o G-SYNC na placa toda.', kind: 'list', opts: NV_OFF_ON, def: 'Ligado', globalOnly: true },
        { id: 'gsync_mode', name: 'Modo do G-SYNC', tip: 'Onde o G-SYNC age: só em tela cheia ou também em janela.', kind: 'list', opts: NV_GSYNC_MODE, def: 'Tela cheia e janela', globalOnly: true },
        { id: 'gsync_game', name: 'Modo do G-SYNC no jogo', tip: 'Onde o G-SYNC age neste perfil.', kind: 'list', opts: NV_GSYNC_MODE, def: 'Tela cheia e janela' },
        { id: 'gsync_st', name: 'Estado do G-SYNC', tip: 'Forçar desligado ou taxa fixa servem para jogos que tremem com G-SYNC.', kind: 'list', opts: ['Permitir', 'Forçar desligado', 'Não permitir', 'ULMB', 'Taxa fixa'], def: 'Permitir' },
      ],
    },
    {
      name: 'DLSS',
      items: [
        { id: 'dlss_new', name: 'DLSS mais novo', tip: 'Troca o DLSS que veio com o jogo pelo mais novo que o driver tem. É preciso para escolher o preset.', kind: 'list', opts: NV_NEWEST, def: 'Desligado' },
        { id: 'dlss_sl', name: 'DLSS mais novo pelo Streamline', tip: 'O mesmo, em jogos que carregam o DLSS pelo Streamline.', kind: 'list', opts: NV_OFF_ON, def: 'Desligado' },
        { id: 'dlss_pick', name: 'Escolha do preset', tip: 'Recomendado deixa a NVIDIA escolher; escolhido aqui usa o preset abaixo.', kind: 'list', opts: ['O jogo decide', 'Recomendado pela NVIDIA', 'Escolhido aqui'], def: 'O jogo decide' },
        { id: 'dlss_pre', name: 'Preset do DLSS', tip: 'Modelo do DLSS. Os Transformer (J em diante) dão imagem mais nítida e custam um pouco mais. O Medidor grava esta mesma opção.', kind: 'list', opts: ['O jogo decide', 'Recomendado', 'Preset A (CNN)', 'Preset B (CNN)', 'Preset C (CNN)', 'Preset D (CNN)', 'Preset E (CNN)', 'Preset F (CNN)', 'Preset J (Transformer)', 'Preset K (Transformer)', 'Preset L (Transformer 2)', 'Preset M (Transformer 2)'], def: 'O jogo decide' },
        { id: 'dlss_q', name: 'Qualidade do DLSS', tip: 'Força o modo do DLSS, mesmo que o jogo peça outro. Personalizada usa a escala abaixo.', kind: 'list', opts: NV_QUALITY, def: 'O jogo decide' },
        { id: 'dlss_sc', name: 'Escala do DLSS', tip: 'Resolução interna em porcentagem da tela, com a qualidade Personalizada. 100% é DLAA.', kind: 'num', min: 33, max: 100, step: 1, unit: '%', start: 67, def: 'O jogo decide' },
        { id: 'dlss_up', name: 'Desempenho vira Desempenho ultra', tip: 'Quando o jogo pede Desempenho, o DLSS usa Desempenho ultra.', kind: 'list', opts: NV_OFF_ON, def: 'Desligado' },
        { id: 'dlss_dlaa', name: 'Todo modo vira DLAA', tip: 'Qualquer modo do DLSS vira DLAA, na resolução da tela.', kind: 'list', opts: NV_OFF_ON, def: 'Desligado' },
        { id: 'rr_new', name: 'Ray Reconstruction mais novo', tip: 'Troca o Ray Reconstruction do jogo pelo mais novo do driver.', kind: 'list', opts: NV_NEWEST, def: 'Desligado' },
        { id: 'rr_pre', name: 'Preset do Ray Reconstruction', tip: 'Modelo do Ray Reconstruction. D em diante são Transformer.', kind: 'list', opts: ['O jogo decide', 'Recomendado', 'Preset A (CNN)', 'Preset B (CNN)', 'Preset C (CNN)', 'Preset D (Transformer)', 'Preset E (Transformer)', 'Preset F (Transformer 2)'], def: 'O jogo decide' },
        { id: 'rr_q', name: 'Qualidade do Ray Reconstruction', tip: 'Força o modo do Ray Reconstruction. Personalizada usa a escala abaixo.', kind: 'list', opts: NV_QUALITY, def: 'O jogo decide' },
        { id: 'rr_sc', name: 'Escala do Ray Reconstruction', tip: 'Resolução interna em porcentagem da tela, com a qualidade Personalizada.', kind: 'num', min: 33, max: 100, step: 1, unit: '%', start: 67, def: 'O jogo decide' },
        { id: 'fg_new', name: 'Geração de quadros mais nova', tip: 'Troca a geração de quadros do jogo pela mais nova do driver.', kind: 'list', opts: NV_NEWEST, def: 'Desligado' },
        { id: 'fg_pre', name: 'Preset da geração de quadros', tip: 'Modelo da geração de quadros.', kind: 'list', opts: ['O jogo decide', 'Recomendado', 'O mais novo', 'Preset A (padrão)', 'Preset B (interface)', 'Preset C (desempenho)'], def: 'O jogo decide' },
        { id: 'mfg_mode', name: 'Modo da geração múltipla', tip: 'Fixo gera sempre o mesmo número de quadros; dinâmico ajusta para chegar ao FPS alvo.', kind: 'list', opts: ['O jogo decide', 'Fixo', 'Dinâmico'], def: 'O jogo decide' },
        { id: 'mfg_fix', name: 'Quadros gerados (fixo)', tip: 'Multiplicador no modo fixo. Acima de 2x precisa de RTX 50.', kind: 'list', opts: ['O jogo decide', '2x', '3x', '4x', '5x', '6x'], def: 'O jogo decide' },
        { id: 'mfg_dyn', name: 'Quadros gerados (dinâmico)', tip: 'Multiplicador máximo no modo dinâmico.', kind: 'list', opts: ['O jogo decide', 'Até 2x', 'Até 3x', 'Até 4x', 'Até 5x', 'Até 6x'], def: 'O jogo decide' },
        { id: 'mfg_fps', name: 'FPS alvo (dinâmico)', tip: 'O FPS que o modo dinâmico tenta alcançar.', kind: 'num', min: 60, max: 500, step: 1, unit: ' FPS', start: 120, def: 'Desligado' },
        { id: 'fg_menu', name: 'Pausar em menus', tip: 'Para de gerar quadros quando um menu cobre a tela, para o menu não borrar.', kind: 'list', opts: ['O jogo decide', 'Permitir', 'Forçar'], def: 'O jogo decide' },
        { id: 'smooth', name: 'Smooth Motion', tip: 'Geração de quadros do driver para jogos sem DLSS, em DirectX 11, DirectX 12 e Vulkan. RTX 40 e 50.', kind: 'list', opts: NV_OFF_ON, def: 'Desligado' },
        { id: 'smooth_api', name: 'Smooth Motion em', tip: 'Em quais tipos de jogo o Smooth Motion pode agir.', kind: 'list', opts: ['Todos', 'DirectX 12', 'DirectX 11', 'DirectX 11 e 12', 'Vulkan', 'DirectX 12 e Vulkan', 'DirectX 11 e Vulkan'], def: 'Todos' },
      ],
    },
    {
      name: 'Antisserrilhado',
      items: [
        { id: 'sharp', name: 'Nitidez', tip: 'Filtro de nitidez do driver, aplicado na imagem final.', kind: 'list', opts: NV_OFF_ON, def: 'Desligado' },
        { id: 'sharp_v', name: 'Força da nitidez', tip: 'Quanto o filtro de nitidez realça.', kind: 'num', min: 0, max: 100, step: 5, unit: '%', start: 50, def: '50%' },
        { id: 'sharp_g', name: 'Ignorar granulação', tip: 'Quanto o filtro deixa de realçar o ruído e a granulação de filme.', kind: 'num', min: 0, max: 100, step: 5, unit: '%', start: 15, def: '17%' },
        { id: 'fxaa', name: 'FXAA', tip: 'Antisserrilhado rápido do driver. Borra um pouco; serve para jogos antigos.', kind: 'list', opts: NV_OFF_ON, def: 'Desligado' },
        { id: 'msaa_m', name: 'Modo do MSAA', tip: 'MSAA forçado pelo driver só funciona em jogos DirectX 9 e OpenGL antigos.', kind: 'list', opts: ['O jogo decide', 'Trocar o do jogo', 'Melhorar o do jogo'], def: 'O jogo decide' },
        { id: 'msaa', name: 'MSAA', tip: 'Nível do antisserrilhado forçado. Os SS e os mistos (S) são supersampling: mais bonitos e bem mais pesados.', kind: 'list', opts: ['Desligado', '2x', '2xQ', '4x', '8xQ', '2x2 SS', '3x3 SS', '4x4 SS', '8xS', '8xSQ', '16xS', '32xS'], def: 'Desligado' },
        { id: 'tr_ms', name: 'Transparência com multisampling', tip: 'Suaviza as bordas de folhas e grades quando o MSAA está ligado.', kind: 'list', opts: NV_OFF_ON, def: 'Desligado' },
        { id: 'tr_ss', name: 'Transparência com supersampling', tip: 'Mais pesado e mais bonito que o multisampling. O esparso (SGSSAA) suaviza a imagem toda.', kind: 'list', opts: ['Desligado', '2x', '4x', '8x', '2x esparso', '4x esparso', '8x esparso'], def: 'Desligado' },
        { id: 'aa_gam', name: 'Correção de gama no antisserrilhado', tip: 'Acerta o brilho das bordas suavizadas.', kind: 'list', opts: NV_OFF_ON, def: 'Ligado' },
      ],
    },
    {
      name: 'Texturas',
      items: [
        { id: 'af_m', name: 'Modo do anisotrópico', tip: 'Definido aqui usa o nível abaixo em todas as texturas.', kind: 'list', opts: ['O jogo decide', 'Definido aqui'], def: 'O jogo decide' },
        { id: 'af', name: 'Filtro anisotrópico', tip: 'Deixa nítidas as texturas vistas de lado, como o chão. Custa quase nada nas placas atuais.', kind: 'list', opts: ['Desligado', '2x', '4x', '8x', '12x', '16x'], def: 'O jogo decide' },
        { id: 'tex_q', name: 'Qualidade da filtragem', tip: 'Alta qualidade desliga os atalhos de filtragem. A diferença de desempenho é pequena hoje.', kind: 'list', opts: ['Alta qualidade', 'Qualidade', 'Desempenho', 'Alto desempenho'], def: 'Qualidade' },
        { id: 'trilin', name: 'Otimização trilinear', tip: 'Atalho de filtragem. Não faz nada em Alta qualidade.', kind: 'list', opts: ['Ligada', 'Desligada'], def: 'Ligada' },
        { id: 'af_opt', name: 'Otimização do anisotrópico', tip: 'Atalho que filtra menos algumas camadas de textura.', kind: 'list', opts: NV_OFF_ON, def: 'Desligado' },
        { id: 'af_smp', name: 'Otimização de amostras do anisotrópico', tip: 'Atalho que usa menos amostras no anisotrópico.', kind: 'list', opts: NV_OFF_ON, def: 'Desligado' },
        { id: 'lod_neg', name: 'LOD negativo', tip: 'Travar evita texturas tremendo quando o jogo pede nitidez demais.', kind: 'list', opts: ['Permitir', 'Travar'], def: 'Permitir' },
        { id: 'lod_dx', name: 'Ajuste de LOD (DirectX)', tip: 'Negativo deixa as texturas mais nítidas e pode tremer; positivo borra. Combina com supersampling.', kind: 'list', opts: ['-3', '-2', '-1,5', '-1', '-0,5', '-0,25', '0', '+0,25', '+0,5', '+1', '+2', '+3'], def: '0' },
      ],
    },
    {
      name: 'Imagem e indicadores',
      items: [
        { id: 'rtx_hdr', name: 'RTX HDR', tip: 'HDR feito pelo driver para jogos SDR. Precisa do HDR do Windows ligado.', kind: 'list', opts: NV_OFF_ON, def: 'Desligado' },
        { id: 'rtx_hdr_d', name: 'RTX HDR pelo driver', tip: 'Liga o RTX HDR direto no perfil, sem o app da NVIDIA, e escolhe quanto suaviza as faixas de cor.', kind: 'list', opts: ['Desligado', 'Ligado, sem suavizar faixas', 'Ligado, suavização média', 'Ligado, suavização máxima', 'Máxima e com indicador'], def: 'Desligado' },
        { id: 'rtx_vib', name: 'RTX Dynamic Vibrance', tip: 'Cores mais vivas, ajustadas pelo driver cena a cena.', kind: 'list', opts: NV_OFF_ON, def: 'Desligado' },
        { id: 'vib_sat', name: 'Saturação extra', tip: 'Quanto o Dynamic Vibrance aumenta a saturação.', kind: 'num', min: 0, max: 100, step: 5, unit: '%', start: 25, def: '25%' },
        { id: 'vib_int', name: 'Intensidade do Dynamic Vibrance', tip: 'Quanto o Dynamic Vibrance age na imagem.', kind: 'num', min: 0, max: 100, step: 5, unit: '%', start: 50, def: '50%' },
        { id: 'rt_dx', name: 'Ray tracing (DirectX)', tip: 'Desligado esconde o ray tracing do jogo, que passa a achar que a placa não tem.', kind: 'list', opts: NV_OFF_ON, def: 'Ligado' },
        { id: 'rt_vk', name: 'Ray tracing (Vulkan)', tip: 'O mesmo, em jogos Vulkan.', kind: 'list', opts: NV_OFF_ON, def: 'Ligado' },
        { id: 'nv_ovl', name: 'Sobreposição do app da NVIDIA', tip: 'Libera a captura da área de trabalho para este programa ou tira as estatísticas do app.', kind: 'list', opts: ['Normal', 'Liberar captura da área de trabalho', 'Sem estatísticas do app'], def: 'Normal' },
        { id: 'ind_gs', name: 'Indicador do G-SYNC', tip: 'Mostra na tela quando o G-SYNC está agindo.', kind: 'list', opts: NV_OFF_ON, def: 'Desligado' },
        { id: 'ind_gss', name: 'Indicador de suporte ao G-SYNC', tip: 'Mostra na tela se o jogo aceita G-SYNC.', kind: 'list', opts: NV_OFF_ON, def: 'Desligado' },
        { id: 'ind_fps', name: 'Indicador de quadros', tip: 'Gráfico do driver com o ritmo dos quadros, bom para conferir o limitador.', kind: 'list', opts: ['Desligado', 'Gráfico do FPS', 'Tudo'], def: 'Desligado' },
        { id: 'ind_mpo', name: 'Indicador de MPO', tip: 'Mostra quando a imagem usa planos sobrepostos (MPO), que dão menos atraso em janela.', kind: 'list', opts: NV_OFF_ON, def: 'Desligado' },
      ],
    },
    {
      name: 'Sistema',
      items: [
        { id: 'pwr', name: 'Gerenciamento de energia', tip: 'Desempenho máximo mantém o clock alto e gasta mais energia, mesmo com o jogo parado num menu.', kind: 'list', opts: ['Adaptativo', 'Desempenho ideal', 'Desempenho máximo'], def: 'Desempenho ideal' },
        { id: 'mt_opt', name: 'Otimização em vários núcleos', tip: 'Divide o trabalho do driver em mais núcleos da CPU. Ajuda em jogos OpenGL e DirectX antigos e atrapalha alguns.', kind: 'list', opts: ['Automática', 'Ligada', 'Desligada'], def: 'Automática' },
        { id: 'sc_on', name: 'Cache de shaders', tip: 'Guarda os shaders compilados para o jogo não compilar de novo a cada abertura.', kind: 'list', opts: NV_OFF_ON, def: 'Ligado' },
        { id: 'sc_sz', name: 'Tamanho do cache de shaders', tip: 'Mais espaço guarda os shaders de mais jogos.', kind: 'list', opts: ['Desligado', '1 GB', '4 GB', '8 GB', '10 GB', '16 GB', '32 GB', '100 GB', 'Ilimitado'], def: '4 GB', globalOnly: true },
        { id: 'sc_pre', name: 'Pré-compilar shaders', tip: 'Compila shaders antes de o jogo pedir, em segundo plano. Mais compila mais e usa mais a CPU.', kind: 'list', opts: ['Desligado', 'Pouco', 'Médio', 'Muito'], def: 'Médio' },
        { id: 'sc_ogl', name: 'Cache de shaders (OpenGL)', tip: 'O cache de shaders em jogos OpenGL.', kind: 'list', opts: NV_OFF_ON, def: 'Ligado' },
        { id: 'rbar', name: 'Resizable BAR', tip: 'Deixa a CPU ver a memória da placa toda. Precisa estar ligado na BIOS; a NVIDIA só liga em jogos testados.', kind: 'list', opts: NV_OFF_ON, def: 'Desligado' },
        { id: 'rbar_n', name: 'Resizable BAR (novo)', tip: 'A versão nova da mesma opção.', kind: 'list', opts: ['Desligado', 'Automático', 'Ligado'], def: 'Automático' },
        { id: 'physx', name: 'PhysX de 32 bits na placa', tip: 'Volta o PhysX acelerado de jogos antigos nas RTX 50.', kind: 'list', opts: NV_OFF_ON, def: 'Desligado' },
        { id: 'cuda_p2', name: 'CUDA: forçar P2', tip: 'Ligado, programas CUDA rodam com a memória num clock mais baixo. Desligado, a memória vai ao clock máximo.', kind: 'list', opts: NV_OFF_ON, def: 'Ligado' },
        { id: 'cuda_sys', name: 'CUDA: memória do sistema', tip: 'Quando a memória da placa acaba, programas CUDA (como IA local) podem usar a do sistema, mais lenta. Evitar dá erro em vez de lentidão.', kind: 'list', opts: ['Automático', 'Evitar', 'Preferir'], def: 'Automático' },
      ],
    },
  ];

  const nvState = {
    driverVer: '616,56',
    who: 0, // 0 = Global, 1.. = games
    tab: 0,
    query: '',
    onlyCustom: false,
    vrrLfc: 1, // 0 = Padrão (NVIDIA), 1 = Menor multiplicador LFC (0x80010055)
    vrrBusy: false,
    vrrRebootPending: false,
    backupsOpen: false,
    restorePick: null,
    backups: [
      { file: 'perfis-2026-12-10-21-14-08.nvdrs', label: '2026-12-10 21:14:08', note: 'Antes de alterar DLSS em Cyberpunk 2077' },
      { file: 'perfis-2026-12-04-14-03-22.nvdrs', label: '2026-12-04 14:03:22', note: 'Antes de alterar Cache de shaders (Global)' },
      { file: 'perfis-2026-11-28-19-45-10.nvdrs', label: '2026-11-28 19:45:10', note: 'Cópia inicial do driver' },
    ],
    games: [
      { exe: 'Cyberpunk2077.exe', name: 'Cyberpunk 2077', drsName: 'Cyberpunk 2077', own: true, hasProfile: true },
      { exe: 'eldenring.exe', name: 'ELDEN RING', drsName: 'Elden Ring', own: false, hasProfile: true },
      { exe: 'SHProto-Win64-Shipping.exe', name: 'Silent Hill 2', drsName: '', own: true, hasProfile: false },
    ],
    values: {
      global: {
        vsync: 2, // Forçar ligado
        vk_dxgi: 1, // Pelo DXGI
        sc_sz: 7, // 100 GB
        sc_pre: 3, // Muito
        rbar: 1, // Ligado
        cuda_p2: 0, // Desligado
      },
      'Cyberpunk2077.exe': {
        fps_lim: 116,
        dlss_new: 1,
        dlss_pick: 2,
        dlss_pre: 9, // Preset K (Transformer)
        rr_new: 1,
        rr_pre: 5, // Preset E (Transformer)
        fg_new: 1,
        fg_menu: 2,
        smooth: 0,
      },
      'eldenring.exe': {
        fps_lim: 60,
        smooth: 1,
        smooth_api: 1,
        af_m: 1,
        af: 5,
      },
      'SHProto-Win64-Shipping.exe': {},
    },
  };

  function nvProfileKey() {
    return nvState.who === 0 ? 'global' : nvState.games[nvState.who - 1]?.exe || 'global';
  }

  function nvCustomInGroup(groupIdx, profileKey) {
    const isGlobal = profileKey === 'global';
    const map = nvState.values[profileKey] || {};
    let n = NV_GROUPS[groupIdx].items.filter((s) => (!s.globalOnly || isGlobal) && map[s.id] !== undefined).length;
    if (groupIdx === 0 && isGlobal && nvState.vrrLfc !== 0) n += 1;
    return n;
  }

  const screenNvidia = {
    id: 'nvidia',
    navPage: 'Nvidia',
    label: '5. Driver NVIDIA',
    rustFile: 'src/pages/nvidia.rs + src/sys/nvset.rs',
    states: [
      {
        id: 'global-sync',
        label: 'Global · Sincronia & LFC',
        apply: () => {
          nvState.who = 0;
          nvState.tab = 0;
          nvState.query = '';
          nvState.onlyCustom = false;
          nvState.vrrLfc = 1;
          nvState.vrrBusy = false;
          nvState.vrrRebootPending = false;
          nvState.backupsOpen = false;
          nvState.restorePick = null;
        },
      },
      {
        id: 'game-dlss',
        label: 'Por jogo · DLSS',
        apply: () => {
          nvState.who = 1;
          nvState.tab = 1;
          nvState.query = '';
          nvState.onlyCustom = false;
          nvState.vrrBusy = false;
          nvState.backupsOpen = false;
          nvState.restorePick = null;
        },
      },
      {
        id: 'global-cache',
        label: 'Sistema · Cache de shaders',
        apply: () => {
          nvState.who = 0;
          nvState.tab = 5;
          nvState.query = '';
          nvState.onlyCustom = false;
          nvState.vrrBusy = false;
          nvState.backupsOpen = false;
          nvState.restorePick = null;
        },
      },
      {
        id: 'new-game',
        label: 'Jogo sem perfil',
        apply: () => {
          nvState.who = 3;
          nvState.tab = 0;
          nvState.query = '';
          nvState.onlyCustom = false;
          nvState.backupsOpen = false;
          nvState.restorePick = null;
        },
      },
      {
        id: 'backups',
        label: 'Backups (.nvdrs)',
        apply: () => {
          nvState.who = 0;
          nvState.tab = 0;
          nvState.backupsOpen = true;
          nvState.restorePick = 0;
        },
      },
      {
        id: 'lfc-admin',
        label: 'LFC · Aguardando admin',
        apply: () => {
          nvState.who = 0;
          nvState.tab = 0;
          nvState.vrrLfc = 1;
          nvState.vrrBusy = true;
          nvState.vrrRebootPending = true;
          nvState.backupsOpen = false;
          nvState.restorePick = null;
        },
      },
    ],
    audit: [
      'Cabeçalho: <code>Driver NVIDIA</code> + subtítulo <code>Driver X,YY. As mudanças valem na próxima vez que o jogo abrir.</code> + badge verde da versão do driver + botão <code>Backups</code> com menu/folha de cópias <code>.nvdrs</code> e confirmação <code>Voltar a esta cópia?</code>',
      'Cartão de perfil: seletor <code>Todos os jogos (global)</code> + jogos de <code>nv_games</code> e <code>meter_games</code>, botão <code>Adicionar</code> (<code>Target::NvGame</code>), botão condicional <code>Tirar da lista</code> (somente quando <code>own</code>), badges <code>Global</code>/<code>Ativo</code>/<code>Padrão</code>, <code>Personalizado · N</code> e <code>LFC</code> (violeta quando <code>vrrFrameSplitBehavior</code> ativo no Global), mais botão <code>Restaurar padrão</code>',
      'Todas as 6 abas reais de <code>nvset::GROUPS</code>: <code>Sincronia e FPS</code> (14), <code>DLSS</code> (21), <code>Antisserrilhado</code> (9), <code>Texturas</code> (8), <code>Imagem e indicadores</code> (12) e <code>Sistema</code> (11 — inclui <code>Cache de shaders</code>, <code>Tamanho do cache de shaders</code> e <code>Pré-compilar shaders</code>) com contador de modificados por aba',
      'Respeito a <code>global_only</code>: opções de placa inteira (<code>G-SYNC</code>, <code>Modo do G-SYNC</code>, <code>Tamanho do cache de shaders</code> e <code>Multiplicador LFC</code>) aparecem apenas no perfil Global',
      'Controles fiéis a <code>Kind::List</code> (dropdown com <code>Padrão (valor)</code> + lista real) e <code>Kind::Number</code> (texto <code>Padrão</code> + botão <code>Mudar</code>; quando personalizado, stepper + botão <code>Padrão</code>)',
      'Linha especial <code>Multiplicador LFC do G-SYNC (OLED/VRR)</code> (<code>vrrFrameSplitBehavior</code>) com badge <code>LFC</code>, opções <code>Padrão (NVIDIA)</code> e <code>Menor multiplicador LFC (anti-cintilação)</code>, aviso de administrador/reinício reversível no Diário do Diagnóstico e estado <code>Aguardando permissão de administrador…</code>',
    ],
    render() {
      const isGlobal = nvState.who === 0;
      const curGame = isGlobal ? null : nvState.games[nvState.who - 1];
      const pKey = nvProfileKey();
      const vals = nvState.values[pKey] || {};
      const totalCustom = NV_GROUPS.reduce((acc, _, gi) => acc + nvCustomInGroup(gi, pKey), 0);

      const profBadge = isGlobal
        ? '<span class="badge cyan">Global</span>'
        : curGame?.hasProfile
        ? '<span class="badge ok"><span class="dot"></span>Ativo</span>'
        : '<span class="badge">Padrão</span>';

      const about = isGlobal
        ? 'Vale para todos os jogos, menos o que o perfil de cada jogo troca.'
        : curGame?.hasProfile
        ? `Perfil no driver: ${curGame.drsName} (${curGame.exe})`
        : 'Este jogo ainda não tem perfil no driver. O Prisma cria um na primeira mudança.';

      const group = NV_GROUPS[nvState.tab] || NV_GROUPS[0];
      const q = nvState.query.trim().toLowerCase();
      const rows = group.items.filter((s) => {
        if (s.globalOnly && !isGlobal) return false;
        if (nvState.onlyCustom && vals[s.id] === undefined) return false;
        if (q && !s.name.toLowerCase().includes(q) && !s.tip.toLowerCase().includes(q)) return false;
        return true;
      });
      const showVrr =
        nvState.tab === 0 &&
        isGlobal &&
        (!nvState.onlyCustom || nvState.vrrLfc !== 0) &&
        (!q || 'multiplicador lfc g-sync oled vrr cintilacao vrrframesplitbehavior'.includes(q));

      const renderCtrl = (s) => {
        const cur = vals[s.id];
        const mine = cur !== undefined;
        if (s.kind === 'list') {
          return `
            <select class="select" data-nv-list="${s.id}" style="height:34px;font-size:13px;">
              <option value="-1" ${!mine ? 'selected' : ''}>Padrão (${esc(s.def)})</option>
              ${s.opts.map((opt, idx) => `<option value="${idx}" ${mine && cur === idx ? 'selected' : ''}>${esc(opt)}</option>`).join('')}
            </select>
          `;
        }
        if (mine) {
          return `
            <div style="display:flex;align-items:center;gap:8px;">
              <span class="stepper" style="flex:1;justify-content:space-between;height:34px;">
                <button data-nv-step="${s.id},-${s.step}">−</button>
                <span class="val">${cur}${esc(s.unit)}</span>
                <button data-nv-step="${s.id},${s.step}">+</button>
              </span>
              <button class="btn sm" data-nv-def="${s.id}" style="height:34px;min-width:86px;">Padrão</button>
            </div>
          `;
        }
        return `
          <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;">
            <span style="font-size:13px;color:var(--muted);padding-left:8px;">Padrão (${esc(s.def)})</span>
            <button class="btn sm" data-nv-start="${s.id}" style="height:34px;min-width:86px;">Mudar</button>
          </div>
        `;
      };

      const modalHtml = nvState.backupsOpen
        ? `
          <div class="modal-backdrop" id="nv-bk-backdrop" style="align-items:center;padding-top:0;">
            <div class="palette-modal" style="width:560px;padding:18px 20px;">
              <div style="display:flex;align-items:center;justify-content:space-between;gap:12px;margin-bottom:6px;">
                <div>
                  <h3 style="margin:0;font-size:16px;font-weight:600;">Backups dos perfis NVIDIA (.nvdrs)</h3>
                  <div style="font-size:12px;color:var(--muted);margin-top:2px;">O Prisma guarda uma cópia automática antes da primeira mudança.</div>
                </div>
                <button class="btn sm" id="nv-bk-close">✕</button>
              </div>

              <div style="display:flex;flex-direction:column;gap:6px;margin:12px 0;">
                ${nvState.backups.map((b, idx) => `
                  <div class="list-item ${nvState.restorePick === idx ? 'active' : ''}" data-nv-bkpick="${idx}" style="margin:0;background:${nvState.restorePick === idx ? '' : 'var(--bg)'};border-color:${nvState.restorePick === idx ? 'var(--accent-bd)' : 'var(--line)'};">
                    <div style="flex:1;min-width:0;">
                      <div style="font-size:13.5px;font-weight:600;color:var(--text);">${esc(b.label)}</div>
                      <div style="font-size:12px;color:var(--muted);">${esc(b.note)} · <code>${esc(b.file)}</code></div>
                    </div>
                    <span class="badge ${nvState.restorePick === idx ? 'cyan' : ''}">${nvState.restorePick === idx ? 'Selecionada' : 'Cópia'}</span>
                  </div>
                `).join('')}
              </div>

              ${nvState.restorePick !== null ? `
                <div class="warn-banner" style="margin-top:0;margin-bottom:14px;align-items:flex-start;">
                  <span>⚠</span>
                  <span><strong>Voltar a esta cópia?</strong> Os perfis do driver voltam como estavam em <strong>${esc(nvState.backups[nvState.restorePick].label)}</strong>. O que mudou depois, aqui ou em outro programa, se perde.</span>
                </div>
              ` : ''}

              <div style="display:flex;justify-content:flex-end;gap:8px;">
                <button class="btn sm" id="nv-bk-cancel">Fechar</button>
                <button class="btn sm primary" id="nv-bk-apply" ${nvState.restorePick === null ? 'disabled' : ''}>Restaurar cópia selecionada</button>
              </div>
            </div>
          </div>
        `
        : '';

      return `
        <div class="page-head">
          <div>
            <div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap;">
              <h1 class="page-title">Driver NVIDIA</h1>
              <span class="badge ok"><span class="dot"></span>Driver ${esc(nvState.driverVer)}</span>
            </div>
            <p class="page-sub">Driver ${esc(nvState.driverVer)}. As mudanças valem na próxima vez que o jogo abrir.</p>
          </div>
          <div class="head-actions">
            <button class="btn" id="nv-reset-all" ${totalCustom === 0 ? 'disabled' : ''}>Restaurar padrão</button>
            <button class="btn" id="nv-open-bk">Backups (${nvState.backups.length})</button>
          </div>
        </div>

        <div class="card ${totalCustom > 0 ? 'active-cyan' : ''}" style="flex:none;padding:14px 18px;display:flex;flex-direction:column;gap:10px;">
          <div style="display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap;">
            <div style="display:flex;align-items:center;gap:8px;flex:1;min-width:300px;flex-wrap:wrap;">
              <select class="select" id="nv-who" style="width:280px;max-width:100%;">
                <option value="0" ${isGlobal ? 'selected' : ''}>Todos os jogos (global)</option>
                ${nvState.games.map((g, i) => `<option value="${i + 1}" ${nvState.who === i + 1 ? 'selected' : ''}>${esc(g.name)}</option>`).join('')}
              </select>
              <button class="btn sm" id="nv-add-game" style="height:36px;">+ Adicionar jogo</button>
              ${curGame?.own ? '<button class="btn sm" id="nv-rm-game" style="height:36px;">Tirar da lista</button>' : ''}
            </div>
            <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap;">
              ${profBadge}
              ${totalCustom > 0 ? `<span class="badge cyan">Personalizado · ${totalCustom}</span>` : ''}
              ${isGlobal && nvState.vrrLfc === 1 ? '<span class="badge violet">LFC</span>' : ''}
            </div>
          </div>
          <div style="font-size:12.5px;color:var(--text2);">${esc(about)}</div>
        </div>

        <div style="display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap;flex:none;">
          <div class="tabs">
            ${NV_GROUPS.map((g, i) => {
              const cnt = nvCustomInGroup(i, pKey);
              return `
                <button class="tab-btn ${nvState.tab === i ? 'active' : ''}" data-nv-tab="${i}">
                  <span>${esc(g.name)}</span>
                  ${cnt > 0 ? `<span class="badge cyan" style="height:18px;padding:0 6px;font-size:10.5px;">${cnt}</span>` : ''}
                </button>
              `;
            }).join('')}
          </div>
          <div style="display:flex;align-items:center;gap:10px;">
            <div class="search-box" style="width:220px;height:34px;">
              <span style="color:var(--muted);">⌕</span>
              <input id="nv-search" type="text" value="${esc(nvState.query)}" placeholder="Filtrar nesta aba…">
            </div>
            <div class="check-row" id="nv-only-custom" style="font-size:12.5px;">
              <span class="chk ${nvState.onlyCustom ? 'on' : ''}">${nvState.onlyCustom ? '✓' : ''}</span>
              <span>Só alterados</span>
            </div>
          </div>
        </div>

        ${nvState.vrrBusy || nvState.vrrRebootPending ? `
          <div class="warn-banner" style="margin-top:0;justify-content:space-between;flex:none;">
            <span>⚠ ${nvState.vrrBusy
              ? 'Aguardando permissão de administrador (UAC) para gravar vrrFrameSplitBehavior no registro da NVIDIA…'
              : 'Multiplicador LFC alterado (vrrFrameSplitBehavior = 0x80010055). Reinicie o PC para aplicar; reversível em 1 clique no Diário do Diagnóstico.'}</span>
            <button class="btn sm" id="nv-vrr-dismiss">${nvState.vrrBusy ? 'Concluir simulação' : 'Entendi'}</button>
          </div>
        ` : ''}

        <div class="card pane-scroll" style="flex:1;min-height:260px;padding:10px 14px;">
          <div class="pane-body" style="display:flex;flex-direction:column;gap:4px;">
            ${rows.length === 0 && !showVrr ? `
              <div style="padding:24px 12px;color:var(--muted);font-size:13.5px;">
                Nenhuma opção encontrada nesta aba com o filtro atual.
              </div>
            ` : ''}

            ${rows.map((s) => {
              const mine = vals[s.id] !== undefined;
              return `
                <div style="display:flex;align-items:center;justify-content:space-between;gap:16px;padding:10px 12px;border-radius:9px;background:${mine ? 'rgba(30, 35, 46, 0.78)' : 'transparent'};border:1px solid ${mine ? 'var(--accent-bd)' : 'rgba(37, 44, 59, 0.45)'};">
                  <div style="display:flex;align-items:flex-start;gap:10px;flex:1;min-width:0;">
                    <span style="width:7px;height:7px;border-radius:50%;margin-top:6px;flex:none;background:${mine ? 'var(--accent)' : 'transparent'};border:${mine ? 'none' : '1px solid var(--border)'};"></span>
                    <div style="min-width:0;">
                      <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
                        <span style="font-size:13.5px;font-weight:${mine ? 600 : 500};color:var(--text);">${esc(s.name)}</span>
                        ${mine ? '<span class="badge cyan" style="height:19px;font-size:10.5px;">Personalizado</span>' : ''}
                        ${s.globalOnly ? '<span class="badge" style="height:19px;font-size:10.5px;">Só global</span>' : ''}
                      </div>
                      <div style="font-size:12px;color:var(--muted);margin-top:2px;line-height:1.35;">${esc(s.tip)}</div>
                    </div>
                  </div>
                  <div style="width:296px;flex:none;">
                    ${renderCtrl(s)}
                  </div>
                </div>
              `;
            }).join('')}

            ${showVrr ? `
              <div style="display:flex;align-items:center;justify-content:space-between;gap:16px;padding:11px 12px;border-radius:9px;background:${nvState.vrrLfc !== 0 ? 'rgba(169, 139, 255, 0.08)' : 'transparent'};border:1px solid ${nvState.vrrLfc !== 0 ? 'var(--violet-bd)' : 'rgba(37, 44, 59, 0.45)'};">
                <div style="display:flex;align-items:flex-start;gap:10px;flex:1;min-width:0;">
                  <span style="width:7px;height:7px;border-radius:50%;margin-top:6px;flex:none;background:${nvState.vrrLfc !== 0 ? 'var(--violet)' : 'transparent'};border:${nvState.vrrLfc !== 0 ? 'none' : '1px solid var(--border)'};"></span>
                  <div style="min-width:0;">
                    <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
                      <span style="font-size:13.5px;font-weight:600;color:var(--text);">Multiplicador LFC do G-SYNC (OLED/VRR)</span>
                      ${nvState.vrrLfc !== 0 ? '<span class="badge violet" style="height:19px;font-size:10.5px;">LFC</span>' : ''}
                      <span class="badge warn" style="height:19px;font-size:10.5px;">Admin + reinício</span>
                    </div>
                    <div style="font-size:12px;color:var(--muted);margin-top:2px;line-height:1.35;">
                      Controla quando o LFC dobra quadros no G-SYNC (<code>vrrFrameSplitBehavior</code>). Menor multiplicador reduz cintilação em OLED perto de 60 FPS. Reversível no Diário do Diagnóstico.
                    </div>
                  </div>
                </div>
                <div style="width:296px;flex:none;">
                  <select class="select" id="nv-vrr-split" style="height:34px;font-size:13px;">
                    <option value="0" ${nvState.vrrLfc === 0 ? 'selected' : ''}>Padrão (NVIDIA)</option>
                    <option value="1" ${nvState.vrrLfc === 1 ? 'selected' : ''}>Menor multiplicador LFC (anti-cintilação)</option>
                  </select>
                </div>
              </div>
            ` : ''}
          </div>
        </div>
        ${modalHtml}
      `;
    },
    bind(el, ctx) {
      const pKey = nvProfileKey();
      const ensureMap = () => {
        if (!nvState.values[pKey]) nvState.values[pKey] = {};
        if (nvState.who > 0 && nvState.games[nvState.who - 1]) {
          nvState.games[nvState.who - 1].hasProfile = true;
          if (!nvState.games[nvState.who - 1].drsName) {
            nvState.games[nvState.who - 1].drsName = nvState.games[nvState.who - 1].name;
          }
        }
        return nvState.values[pKey];
      };

      el.querySelector('#nv-who')?.addEventListener('change', (e) => {
        nvState.who = +e.target.value;
        ctx.rerender();
      });
      el.querySelector('#nv-add-game')?.addEventListener('click', () => {
        const nextExe = 'WutheringWaves.exe';
        let idx = nvState.games.findIndex((g) => g.exe === nextExe);
        if (idx === -1) {
          nvState.games.push({ exe: nextExe, name: 'Wuthering Waves', drsName: '', own: true, hasProfile: false });
          nvState.values[nextExe] = {};
          idx = nvState.games.length - 1;
          ctx.toast('Wuthering Waves adicionado à lista do driver');
        } else {
          ctx.toast('Abre seletor de jogos instalados ou .exe');
        }
        nvState.who = idx + 1;
        ctx.rerender();
      });
      el.querySelector('#nv-rm-game')?.addEventListener('click', () => {
        const g = nvState.games[nvState.who - 1];
        if (!g) return;
        nvState.games.splice(nvState.who - 1, 1);
        nvState.who = 0;
        ctx.toast(`${g.name} saiu desta lista (o perfil salvo no driver continua intacto)`);
        ctx.rerender();
      });
      el.querySelector('#nv-reset-all')?.addEventListener('click', () => {
        nvState.values[pKey] = {};
        if (pKey === 'global') {
          nvState.vrrLfc = 0;
          nvState.vrrRebootPending = false;
        }
        ctx.toast('Ajustes personalizados deste perfil voltaram ao padrão do driver');
        ctx.rerender();
      });
      el.querySelectorAll('[data-nv-tab]').forEach((b) =>
        b.addEventListener('click', () => {
          nvState.tab = +b.dataset.nvTab;
          ctx.rerender();
        })
      );
      el.querySelector('#nv-search')?.addEventListener('input', (e) => {
        nvState.query = e.target.value;
        ctx.rerenderKeepFocus('#nv-search');
      });
      el.querySelector('#nv-only-custom')?.addEventListener('click', () => {
        nvState.onlyCustom = !nvState.onlyCustom;
        ctx.rerender();
      });

      const findSetting = (id) => {
        for (const g of NV_GROUPS) {
          const hit = g.items.find((x) => x.id === id);
          if (hit) return hit;
        }
        return null;
      };

      el.querySelectorAll('[data-nv-list]').forEach((sel) =>
        sel.addEventListener('change', (e) => {
          const id = sel.dataset.nvList;
          const v = +e.target.value;
          const map = ensureMap();
          if (v < 0) delete map[id];
          else map[id] = v;
          ctx.toast('Ajuste gravado no perfil do driver NVIDIA');
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-nv-start]').forEach((btn) =>
        btn.addEventListener('click', () => {
          const s = findSetting(btn.dataset.nvStart);
          if (!s) return;
          ensureMap()[s.id] = s.start;
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-nv-def]').forEach((btn) =>
        btn.addEventListener('click', () => {
          const id = btn.dataset.nvDef;
          if (nvState.values[pKey]) delete nvState.values[pKey][id];
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-nv-step]').forEach((btn) =>
        btn.addEventListener('click', () => {
          const [id, delta] = btn.dataset.nvStep.split(',');
          const s = findSetting(id);
          if (!s) return;
          const map = ensureMap();
          const cur = map[id] ?? s.start;
          map[id] = Math.max(s.min, Math.min(s.max, cur + Number(delta)));
          ctx.rerender();
        })
      );
      el.querySelector('#nv-vrr-split')?.addEventListener('change', (e) => {
        nvState.vrrLfc = +e.target.value;
        nvState.vrrBusy = false;
        nvState.vrrRebootPending = true;
        ctx.toast(
          nvState.vrrLfc === 1
            ? 'Menor multiplicador LFC gravado (pede reinício; reversível no Diário)'
            : 'Multiplicador LFC padrão restaurado (pede reinício)'
        );
        ctx.rerender();
      });
      el.querySelector('#nv-vrr-dismiss')?.addEventListener('click', () => {
        if (nvState.vrrBusy) {
          nvState.vrrBusy = false;
          nvState.vrrRebootPending = true;
        } else {
          nvState.vrrRebootPending = false;
        }
        ctx.rerender();
      });

      el.querySelector('#nv-open-bk')?.addEventListener('click', () => {
        nvState.backupsOpen = true;
        if (nvState.restorePick === null && nvState.backups.length) nvState.restorePick = 0;
        ctx.rerender();
      });
      const closeBk = () => {
        nvState.backupsOpen = false;
        ctx.rerender();
      };
      el.querySelector('#nv-bk-close')?.addEventListener('click', closeBk);
      el.querySelector('#nv-bk-cancel')?.addEventListener('click', closeBk);
      el.querySelector('#nv-bk-backdrop')?.addEventListener('click', (e) => {
        if (e.target.id === 'nv-bk-backdrop') closeBk();
      });
      el.querySelectorAll('[data-nv-bkpick]').forEach((n) =>
        n.addEventListener('click', () => {
          nvState.restorePick = +n.dataset.nvBkpick;
          ctx.rerender();
        })
      );
      el.querySelector('#nv-bk-apply')?.addEventListener('click', () => {
        const bk = nvState.backups[nvState.restorePick];
        nvState.backupsOpen = false;
        ctx.toast(bk ? `Perfis do driver restaurados (${bk.label})` : 'Perfis do driver restaurados');
        ctx.rerender();
      });
    },
  };

  // ==================== 6. CAPTURA ====================
  const capState = {
    recording: false,
    recKind: 'window', // 'window' | 'screen'
    recElapsed: '02:14',
    encoder: 'NVENC', // 'NVENC' | 'AMF' | 'CPU'
    nativeFps: 144,
    capTarget: 0, // 0 Monitor em foco, 1 Janela em foco
    capMode: 0, // 0 Nativo, 1 4K 60, 2 1440p 60, 3 1080p 60
    capHdr: false,
    capCodec: 0, // 0 AV1, 1 HEVC, 2 H.264
    capSysAudio: true,
    capMic: false,
    capCursor: true,
    replayOn: true,
    replaySecs: 30,
    shotHdr: false,
    winPrtsc: false,
    capDir: 'C:\\Users\\Jael\\Videos\\Prisma',
    recordingHk: null,
    hotkeys: {
      shot: 'Ctrl+Alt+P',
      shotFull: 'Ctrl+Alt+A',
      shotMon: 'Ctrl+Alt+K',
      shotWin: 'Ctrl+Alt+J',
      record: 'Ctrl+Alt+R',
      recordFull: 'Ctrl+Alt+T',
      replay: 'Ctrl+Alt+B',
    },
  };

  function calcCaptureMbPerMin() {
    const dims = [
      [3840, 2160, capState.nativeFps],
      [3840, 2160, 60],
      [2560, 1440, 60],
      [1920, 1080, 60],
    ][capState.capMode] || [3840, 2160, capState.nativeFps];
    const [w, h, fps] = dims;
    const px = (w * h) / (3840 * 2160);
    const rate = Math.pow(fps / 120, 0.55);
    const k = [1.0, 1.3, 2.0][capState.capCodec] || 1.0;
    const bps = 40_000_000 * Math.pow(px, 0.75) * rate * k;
    return Math.round((bps * 60) / 8 / 1_000_000);
  }

  const screenCapture = {
    id: 'capture',
    navPage: 'Capture',
    label: '6. Captura',
    rustFile: 'src/pages/capture.rs',
    states: [
      {
        id: 'ready',
        label: 'Pronto · NVENC + Replay',
        apply: () => {
          capState.recording = false;
          capState.encoder = 'NVENC';
          capState.capMode = 0;
          capState.capCodec = 0;
          capState.capHdr = false;
          capState.capSysAudio = true;
          capState.capMic = false;
          capState.capCursor = true;
          capState.replayOn = true;
          capState.replaySecs = 30;
          capState.shotHdr = false;
          capState.winPrtsc = false;
          capState.recordingHk = null;
        },
      },
      {
        id: 'recording',
        label: 'Gravando agora (REC)',
        apply: () => {
          capState.recording = true;
          capState.recKind = 'window';
          capState.recElapsed = '02:14';
          capState.encoder = 'NVENC';
          capState.capMode = 1;
          capState.capCodec = 1;
          capState.capHdr = true;
          capState.capSysAudio = true;
          capState.capMic = true;
          capState.replayOn = true;
          capState.winPrtsc = false;
          capState.recordingHk = null;
        },
      },
      {
        id: 'prtsc-hdr',
        label: 'Aviso Print Screen + HDR',
        apply: () => {
          capState.recording = false;
          capState.encoder = 'NVENC';
          capState.capHdr = true;
          capState.shotHdr = true;
          capState.capSysAudio = false;
          capState.winPrtsc = true;
          capState.replayOn = true;
          capState.replaySecs = 60;
          capState.recordingHk = null;
        },
      },
      {
        id: 'amf-idle',
        label: 'AMD (AMF) · Replay off',
        apply: () => {
          capState.recording = false;
          capState.encoder = 'AMF';
          capState.capMode = 3;
          capState.capCodec = 2;
          capState.capHdr = false;
          capState.capSysAudio = true;
          capState.replayOn = false;
          capState.shotHdr = false;
          capState.winPrtsc = false;
          capState.recordingHk = null;
        },
      },
    ],
    audit: [
      'Cabeçalho: <code>Captura</code> + <code>Tudo fica no seu PC. Nada é enviado.</code> + <code>Restaurar padrão</code> + <code>Tirar foto</code> + <code>Gravar Janela</code> (primário azul sutil) + <code>Gravar Tela</code> — ou botão único <code>Parar</code> quando gravando',
      'Badges ao vivo do motor de vídeo: <code>NVENC</code> (cyan) / <code>AMF</code> (violeta) / <code>CPU</code>, <code>HDR10</code> quando ativo, <code>REC MM:SS</code> durante gravação ou <code>Replay</code> quando replay ligado',
      '4 seletores reais de vídeo: <code>O replay grava</code> (<code>Monitor em foco</code> / <code>Janela em foco</code>), <code>Resolução e FPS</code> (<code>Nativo: 144 FPS</code> / <code>4K a 60 FPS</code> / <code>1440p a 60 FPS</code> / <code>1080p a 60 FPS</code>), <code>Cor com HDR ligado na tela</code> (<code>Gravar em SDR</code> / <code>Gravar em HDR10</code>) e <code>Codec</code> (<code>AV1 pela GPU</code> / <code>HEVC pela GPU</code> / <code>H.264 (mais compatível)</code>)',
      '3 interruptores reais (<code>Som do sistema</code>, <code>Microfone</code>, <code>Mostrar o cursor</code>) + explicação dinâmica do som (janela vs PC inteiro) + estimativa exata de tamanho <code>Cerca de X MB por minuto</code> (fórmula de <code>src/capture/engine.rs</code>)',
      'Cartão <code>Replay</code>: badge <code>Ativo</code>/<code>Desligado</code>, interruptor <code>Ligar replay</code>, seletor de duração (<code>15 segundos</code> / <code>30 segundos</code> / <code>1 minuto</code> / <code>2 minutos</code>) e botão <code>Salvar replay</code>',
      'Cartão <code>Fotos</code>: formato (<code>PNG em SDR</code> / <code>PNG e JPEG XR em HDR</code>) + aviso condicional <code>Print Screen pelo Windows</code> com botão <code>Liberar Print Screen</code>',
      'Cartão <code>Atalhos e pasta</code>: todos os 7 atalhos reais (<code>Foto da área</code>, <code>Foto da tela inteira</code>, <code>Foto do monitor do mouse</code>, <code>Foto da janela em foco</code>, <code>Gravar Janela e parar</code>, <code>Gravar Tela e parar</code>, <code>Salvar replay</code>) + pasta clicável para trocar e abrir',
    ],
    render() {
      const mb = calcCaptureMbPerMin();
      const mbPct = Math.min(100, Math.max(8, Math.round((mb / 620) * 100)));
      const encCls = capState.encoder === 'NVENC' ? 'cyan' : capState.encoder === 'AMF' ? 'violet' : '';
      const soundNote = capState.capSysAudio
        ? 'Som do sistema ligado: grava todos os sons do PC.'
        : 'Som do sistema desligado: Gravar Janela grava só o som da janela, e Gravar Tela não grava o som do PC.';

      const hkGroups = [
        {
          title: 'Fotos',
          rows: [
            ['shot', 'Foto da área'],
            ['shotFull', 'Foto da tela inteira'],
            ['shotMon', 'Foto do monitor do mouse'],
            ['shotWin', 'Foto da janela em foco'],
          ],
        },
        {
          title: 'Vídeo e Replay',
          rows: [
            ['record', 'Gravar Janela e parar'],
            ['recordFull', 'Gravar Tela e parar'],
            ['replay', 'Salvar replay'],
          ],
        },
      ];

      return `
        <div class="page-head">
          <div>
            <div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap;">
              <h1 class="page-title">Captura</h1>
              ${capState.recording
                ? `<span class="badge rec"><span class="dot"></span>REC ${esc(capState.recElapsed)}</span>`
                : capState.replayOn
                ? '<span class="badge ok"><span class="dot"></span>Replay pronto</span>'
                : ''}
            </div>
            <p class="page-sub">Tudo fica no seu PC. Nada é enviado.</p>
          </div>
          <div class="head-actions">
            <button class="btn" id="cap-defaults">Restaurar padrão</button>
            <button class="btn" id="cap-shot">Tirar foto</button>
            ${capState.recording
              ? `<button class="btn danger" id="cap-stop">■ Parar (${esc(capState.recElapsed)})</button>`
              : `
                <button class="btn primary" id="cap-rec-win">Gravar Janela</button>
                <button class="btn" id="cap-rec-full">Gravar Tela</button>
              `}
          </div>
        </div>

        <div class="energy-split">
          <div style="display:flex;flex-direction:column;gap:14px;min-width:0;">
            <div class="card ${capState.recording ? 'active-warn' : ''}">
              <div class="card-head">
                <div>
                  <h2 class="card-title">Vídeo e gravação</h2>
                  <div class="card-sub">${capState.recording ? `Gravando ${capState.recKind === 'window' ? 'janela em foco' : 'tela inteira'} há ${capState.recElapsed}` : 'Codificação direta pela placa de vídeo, sem perder nitidez'}</div>
                </div>
                <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap;">
                  ${capState.recording ? `<span class="badge rec"><span class="dot"></span>REC ${esc(capState.recElapsed)}</span>` : capState.replayOn ? '<span class="badge ok">Replay</span>' : ''}
                  ${capState.capHdr ? '<span class="badge violet">HDR10</span>' : ''}
                  <span class="badge ${encCls}">${esc(capState.encoder)}</span>
                </div>
              </div>

              <div class="grid-2" style="gap:12px;">
                <div style="display:flex;flex-direction:column;gap:5px;">
                  <label style="font-size:12.5px;color:var(--text2);">O replay grava</label>
                  <select class="select" id="cap-target">
                    <option value="0" ${capState.capTarget === 0 ? 'selected' : ''}>Monitor em foco</option>
                    <option value="1" ${capState.capTarget === 1 ? 'selected' : ''}>Janela em foco</option>
                  </select>
                </div>
                <div style="display:flex;flex-direction:column;gap:5px;">
                  <label style="font-size:12.5px;color:var(--text2);">Resolução e FPS</label>
                  <select class="select" id="cap-mode">
                    <option value="0" ${capState.capMode === 0 ? 'selected' : ''}>Nativo: ${capState.nativeFps} FPS</option>
                    <option value="1" ${capState.capMode === 1 ? 'selected' : ''}>4K a 60 FPS</option>
                    <option value="2" ${capState.capMode === 2 ? 'selected' : ''}>1440p a 60 FPS</option>
                    <option value="3" ${capState.capMode === 3 ? 'selected' : ''}>1080p a 60 FPS</option>
                  </select>
                </div>
                <div style="display:flex;flex-direction:column;gap:5px;">
                  <label style="font-size:12.5px;color:var(--text2);">Cor com HDR ligado na tela</label>
                  <select class="select" id="cap-hdr">
                    <option value="0" ${!capState.capHdr ? 'selected' : ''}>Gravar em SDR</option>
                    <option value="1" ${capState.capHdr ? 'selected' : ''}>Gravar em HDR10</option>
                  </select>
                </div>
                <div style="display:flex;flex-direction:column;gap:5px;">
                  <label style="font-size:12.5px;color:var(--text2);">Codec</label>
                  <select class="select" id="cap-codec">
                    <option value="0" ${capState.capCodec === 0 ? 'selected' : ''}>AV1 pela GPU</option>
                    <option value="1" ${capState.capCodec === 1 ? 'selected' : ''}>HEVC pela GPU</option>
                    <option value="2" ${capState.capCodec === 2 ? 'selected' : ''}>H.264 (mais compatível)</option>
                  </select>
                </div>
              </div>

              <div class="grid-3" style="margin-top:14px;gap:10px;">
                <div class="switch-tile ${capState.capSysAudio ? 'on' : ''}" data-cap-sw="capSysAudio" style="padding:10px 12px;">
                  <span class="st-title" style="font-size:13px;">Som do sistema</span>
                  <span class="switch ${capState.capSysAudio ? 'on' : ''}"></span>
                </div>
                <div class="switch-tile ${capState.capMic ? 'on' : ''}" data-cap-sw="capMic" style="padding:10px 12px;">
                  <span class="st-title" style="font-size:13px;">Microfone</span>
                  <span class="switch ${capState.capMic ? 'on' : ''}"></span>
                </div>
                <div class="switch-tile ${capState.capCursor ? 'on' : ''}" data-cap-sw="capCursor" style="padding:10px 12px;">
                  <span class="st-title" style="font-size:13px;">Mostrar o cursor</span>
                  <span class="switch ${capState.capCursor ? 'on' : ''}"></span>
                </div>
              </div>

              <div style="font-size:12.5px;color:var(--text2);margin-top:10px;">${esc(soundNote)}</div>

              <div style="margin-top:12px;padding:11px 14px;border-radius:10px;background:var(--card2);border:1px solid var(--border);display:flex;flex-direction:column;gap:7px;">
                <div style="display:flex;align-items:center;justify-content:space-between;gap:12px;">
                  <span style="font-size:13.5px;font-weight:600;color:var(--text);">Cerca de ${mb} MB por minuto</span>
                  <span style="font-size:12px;color:var(--muted);">Estimativa, varia com a cena</span>
                </div>
                <div class="bar-track">
                  <div class="bar-fill ${mb > 420 ? 'warn' : ''}" style="width:${mbPct}%;"></div>
                </div>
              </div>
            </div>

            <div class="grid-2" style="gap:14px;">
              <div class="card ${capState.replayOn ? 'active-ok' : ''}" style="display:flex;flex-direction:column;gap:11px;">
                <div class="card-head" style="margin-bottom:0;">
                  <div style="display:flex;align-items:center;gap:8px;">
                    <h2 class="card-title">Replay</h2>
                    <span class="badge ${capState.replayOn ? 'ok' : ''}">${capState.replayOn ? 'Ativo' : 'Desligado'}</span>
                  </div>
                  <button class="btn sm" id="cap-save-replay" ${!capState.replayOn ? 'disabled' : ''}>Salvar replay</button>
                </div>
                <div style="font-size:12.5px;color:var(--muted);line-height:1.4;">
                  Em modo jogo, guarda os últimos segundos na memória. O atalho salva sem interromper.
                </div>
                <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;padding-top:2px;">
                  <label class="switch-wrap" id="cap-rep-sw">
                    <span class="switch ${capState.replayOn ? 'on' : ''}"></span>
                    <span>Ligar replay</span>
                  </label>
                  <select class="select" id="cap-rep-secs" style="width:148px;">
                    <option value="15" ${capState.replaySecs === 15 ? 'selected' : ''}>15 segundos</option>
                    <option value="30" ${capState.replaySecs === 30 ? 'selected' : ''}>30 segundos</option>
                    <option value="60" ${capState.replaySecs === 60 ? 'selected' : ''}>1 minuto</option>
                    <option value="120" ${capState.replaySecs === 120 ? 'selected' : ''}>2 minutos</option>
                  </select>
                </div>
              </div>

              <div class="card" style="display:flex;flex-direction:column;gap:11px;">
                <div class="card-head" style="margin-bottom:0;">
                  <h2 class="card-title">Fotos</h2>
                  <span class="badge ${capState.shotHdr ? 'violet' : ''}">${capState.shotHdr ? 'PNG + JPEG XR' : 'PNG SDR'}</span>
                </div>
                <div style="display:flex;flex-direction:column;gap:5px;">
                  <label style="font-size:12.5px;color:var(--text2);">Formato ao tirar foto com HDR ligado</label>
                  <select class="select" id="cap-shot-hdr">
                    <option value="0" ${!capState.shotHdr ? 'selected' : ''}>PNG em SDR</option>
                    <option value="1" ${capState.shotHdr ? 'selected' : ''}>PNG e JPEG XR em HDR</option>
                  </select>
                </div>
                ${capState.winPrtsc ? `
                  <div class="warn-banner" style="margin-top:2px;justify-content:space-between;gap:10px;">
                    <div style="min-width:0;">
                      <div style="font-weight:600;">Print Screen pelo Windows</div>
                      <div style="font-size:11.5px;opacity:0.9;">O Windows está tomando a tecla Print Screen.</div>
                    </div>
                    <button class="btn sm warn" id="cap-free-prtsc">Liberar Print Screen</button>
                  </div>
                ` : `
                  <div style="font-size:12px;color:var(--muted);line-height:1.4;">
                    Área, tela inteira, monitor do mouse ou janela em foco ficam salvos direto na pasta ao lado.
                  </div>
                `}
              </div>
            </div>
          </div>

          <div style="display:flex;flex-direction:column;gap:14px;min-width:0;">
            <div class="card" style="display:flex;flex-direction:column;gap:9px;">
              <div class="card-head" style="margin-bottom:0;">
                <h2 class="card-title">Pasta</h2>
                <div style="display:flex;gap:6px;">
                  <button class="btn sm" id="cap-open-dir">Abrir</button>
                  <button class="btn sm" id="cap-pick-dir">Trocar…</button>
                </div>
              </div>
              <div class="code-line" id="cap-dir-box" style="cursor:pointer;" title="Clique para escolher outra pasta">${esc(capState.capDir)}</div>
            </div>

            <div class="card" style="display:flex;flex-direction:column;gap:12px;">
              <div class="card-head" style="margin-bottom:0;">
                <h2 class="card-title">Atalhos</h2>
                <span class="card-sub">Clique para trocar</span>
              </div>
              ${hkGroups.map((g) => `
                <div style="display:flex;flex-direction:column;gap:7px;">
                  <div style="font-size:11px;font-weight:600;color:var(--muted);text-transform:uppercase;letter-spacing:0.04em;">${esc(g.title)}</div>
                  ${g.rows.map(([k, lbl]) => {
                    const rec = capState.recordingHk === k;
                    return `
                      <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;">
                        <span style="font-size:12.5px;color:var(--text2);">${esc(lbl)}</span>
                        <button class="hotkey-box ${rec ? 'rec' : ''}" data-cap-hk="${k}" style="min-width:122px;height:30px;line-height:30px;font-size:12px;">
                          <span>${rec ? 'Aperte a tecla…' : esc(capState.hotkeys[k])}</span>
                        </button>
                      </div>
                    `;
                  }).join('')}
                </div>
              `).join('')}
            </div>
          </div>
        </div>
      `;
    },
    bind(el, ctx) {
      el.querySelector('#cap-defaults')?.addEventListener('click', () => {
        capState.capTarget = 0;
        capState.capMode = 0;
        capState.capCodec = 0;
        capState.capHdr = false;
        capState.capSysAudio = true;
        capState.capMic = false;
        capState.capCursor = true;
        capState.replayOn = false;
        capState.replaySecs = 30;
        capState.shotHdr = false;
        capState.capDir = 'C:\\Users\\Jael\\Videos\\Prisma';
        capState.hotkeys = {
          shot: 'Ctrl+Alt+P',
          shotFull: 'Ctrl+Alt+A',
          shotMon: 'Ctrl+Alt+K',
          shotWin: 'Ctrl+Alt+J',
          record: 'Ctrl+Alt+R',
          recordFull: 'Ctrl+Alt+T',
          replay: 'Ctrl+Alt+B',
        };
        capState.recordingHk = null;
        ctx.toast('Atalhos, pasta, formatos, som e replay voltaram ao padrão');
        ctx.rerender();
      });
      el.querySelector('#cap-shot')?.addEventListener('click', () => ctx.toast('Foto capturada e salva em ' + capState.capDir));
      el.querySelector('#cap-rec-win')?.addEventListener('click', () => {
        capState.recording = true;
        capState.recKind = 'window';
        capState.recElapsed = '00:01';
        ctx.toast('Gravação da janela iniciada');
        ctx.rerender();
      });
      el.querySelector('#cap-rec-full')?.addEventListener('click', () => {
        capState.recording = true;
        capState.recKind = 'screen';
        capState.recElapsed = '00:01';
        ctx.toast('Gravação da tela iniciada');
        ctx.rerender();
      });
      el.querySelector('#cap-stop')?.addEventListener('click', () => {
        capState.recording = false;
        ctx.toast('Gravação salva em ' + capState.capDir);
        ctx.rerender();
      });
      el.querySelector('#cap-target')?.addEventListener('change', (e) => { capState.capTarget = +e.target.value; ctx.rerender(); });
      el.querySelector('#cap-mode')?.addEventListener('change', (e) => { capState.capMode = +e.target.value; ctx.rerender(); });
      el.querySelector('#cap-hdr')?.addEventListener('change', (e) => { capState.capHdr = e.target.value === '1'; ctx.rerender(); });
      el.querySelector('#cap-codec')?.addEventListener('change', (e) => { capState.capCodec = +e.target.value; ctx.rerender(); });
      el.querySelectorAll('[data-cap-sw]').forEach((n) =>
        n.addEventListener('click', () => {
          const k = n.dataset.capSw;
          capState[k] = !capState[k];
          ctx.rerender();
        })
      );
      el.querySelector('#cap-rep-sw')?.addEventListener('click', () => {
        capState.replayOn = !capState.replayOn;
        ctx.toast(capState.replayOn ? 'Replay instantâneo ligado' : 'Replay desligado');
        ctx.rerender();
      });
      el.querySelector('#cap-rep-secs')?.addEventListener('change', (e) => { capState.replaySecs = +e.target.value; ctx.rerender(); });
      el.querySelector('#cap-save-replay')?.addEventListener('click', () => ctx.toast(`Últimos ${capState.replaySecs} s salvos em ${capState.capDir}`));
      el.querySelector('#cap-shot-hdr')?.addEventListener('change', (e) => { capState.shotHdr = e.target.value === '1'; ctx.rerender(); });
      el.querySelector('#cap-free-prtsc')?.addEventListener('click', () => {
        capState.winPrtsc = false;
        ctx.toast('Print Screen liberado do Windows');
        ctx.rerender();
      });
      el.querySelector('#cap-open-dir')?.addEventListener('click', () => ctx.toast('Abre ' + capState.capDir + ' no Explorador'));
      const pickDir = () => {
        capState.capDir = capState.capDir.includes('D:\\') ? 'C:\\Users\\Jael\\Videos\\Prisma' : 'D:\\Capturas\\Prisma';
        ctx.toast('Pasta alterada para ' + capState.capDir);
        ctx.rerender();
      };
      el.querySelector('#cap-pick-dir')?.addEventListener('click', pickDir);
      el.querySelector('#cap-dir-box')?.addEventListener('click', pickDir);
      el.querySelectorAll('[data-cap-hk]').forEach((b) =>
        b.addEventListener('click', () => {
          const k = b.dataset.capHk;
          capState.recordingHk = capState.recordingHk === k ? null : k;
          ctx.rerender();
        })
      );
    },
  };

  // ==================== 7. COMPARTILHAR TELA ====================
  const SHARE_TABS = ['Compartilhar', 'Host', 'Cliente', 'Rede', 'Atalhos', 'Controles', 'Arquivos'];
  const SHARE_PERMS = [
    ['Som', 1],
    ['Controle', 2],
    ['Teclado', 4],
    ['Mouse', 8],
    ['Copiar e colar', 32],
    ['Tela segura', 16],
    ['Microfone', 64],
    ['Arquivos', 128],
  ];
  const SHARE_PRESETS = [
    { key: 'ver', label: 'Só ver', bits: 1 },
    { key: 'jogar', label: 'Ver e usar controle', bits: 3 },
    { key: 'teclado-mouse', label: 'Ver, controle, teclado e mouse', bits: 15 },
    { key: 'total', label: 'Acesso total', bits: 255 },
  ];
  const SHARE_NOTICE =
    'Pela internet, a conexão usa o iroh (n0, licença MIT ou Apache-2.0). Sem caminho direto nem VPN, os pacotes passam pelos relés públicos da n0, sempre criptografados de ponta a ponta.';

  const shareState = {
    tab: 0, // 0..6 + 7 = Conectados
    devTab: 0, // 0 = Este PC assiste, 1 = Assistem a este PC
    service: true,
    serviceBusy: false,
    serviceFailing: false,
    hosting: true,
    invitePopup: false,
    inviteRevoked: false,
    inviteCode: 'K7M2-QX9P',
    inviteLong: 'PRISMA-1:4f9a2b8c7d1e0a9b:K7M2QX9P:relay=use1-1',
    inviteLeft: '9:58',
    pairInput: '',
    renamingId: null,
    renamingVal: '',
    watching: 'Workstation',
    kvmOn: ['h-note'],
    earOn: null,
    // Opções do host (globais)
    opts: {
      name: 'Desktop-Casa',
      window: '0',
      invitePerms: 3, // Ver e usar controle
      inviteMin: 10,
      monitor: 0,
      gpu: '',
      res: 0,
      fps: 0,
      priority: 1,
      codec: 'auto',
      mbps: 0,
      tenBit: true,
      allow444: true,
      hdrOff: false,
      soundApp: '',
      soundOut: '',
      soundIn: '', // '' = Desligado, 'padrao' = Microfone padrão
      noCalls: true,
      guests: 3,
      padMode: 'sempre',
      oneAtATime: true,
      hostFirst: true,
      noChain: true,
      gpuMax: true,
      port: '47600',
      upnp: true,
      pads: 'auto',
      keyPanic: 'Ctrl+Alt+Shift+Q',
    },
    hostFor: '', // '' = Todos, ou viewer id
    viewerOverrides: {
      'v-sala': {
        own: true,
        monitor: 3, // Tela virtual
        gpu: '',
        res: 1080,
        fps: 60,
        priority: 0,
        codec: 'hevc',
        mbps: 30,
        tenBit: true,
        allow444: false,
        hdrOff: true,
        soundApp: '',
        soundOut: '',
        soundIn: '',
        noCalls: true,
        oneAtATime: true,
        hostFirst: true,
      },
    },
    // Opções de quem assiste (Cliente)
    client: {
      fullscreen: true,
      vsync: false,
      vrr: true,
      upscale: true,
      immersive: 3,
      relativeMouse: true,
      ask444: false,
      ask10: true,
      mute: false,
      mic: false,
      screens: ['h-note', 'eu', ''],
      meter: 2,
      fps: 0,
      constant: false,
      gpu: '',
      warn: true,
      localCursor: true,
      padBackground: false,
      padKeys: false,
      keys: {
        menu: 'Ctrl+Alt+Shift+P',
        full: 'Ctrl+Alt+Shift+F',
        imm: 'Ctrl+Alt+Shift+I',
        meter: 'Ctrl+Alt+Shift+M',
        sound: 'Ctrl+Alt+Shift+S',
        cad: 'Ctrl+Alt+End',
        disc: 'Ctrl+Alt+Shift+D',
        lock: 'Scroll Lock',
      },
    },
    recordingKey: null,
    // Rede
    netFor: '', // '' | 'v:v-sala' | 'h:h-work'
    netDeny: {
      '': [],
      'v:v-sala': ['rele'],
      'h:h-work': [],
    },
    lastRoute: 'direto na rede local (IPv4), 192.168.0.20:51000, 2 ms',
    vddStage: 'ready', // 'absent' | 'ready' | 'installing'
    vbcStage: 'ready',
    // Sala conectada (tab 7)
    room: [
      { key: 'v-sala', name: 'Notebook da sala', perms: 3, route: 'direto pela internet (IPv4), 203.0.113.7:4500, 14 ms' },
      { key: 'v-esc', name: 'PC do escritório', perms: 255, route: 'pelo relé da n0 (use1-1.relay.n0.iroh.link · EUA leste), 48 ms' },
      { key: 'v-tab', name: 'Tablet', perms: 5, route: 'direto na rede local (IPv4), 192.168.0.20:51000, 2 ms' },
    ],
    // Aparelhos pareados
    devices: [
      { id: 'h-work', viewer: false, name: 'Workstation', alias: '', presence: 'online', wake: true, lat: 'Assistindo: rede 4 ms (mín 3, máx 7) · ponta a ponta 14 ms' },
      { id: 'h-note', viewer: false, name: 'Notebook-Sala', alias: 'Notebook da sala', presence: 'online', wake: true, lat: 'Mouse e teclado: rede 2 ms (mín 1, máx 4)' },
      { id: 'h-tv', viewer: false, name: 'HTPC-Quarto', alias: '', presence: 'offline', wake: true, lat: '' },
      { id: 'v-sala', viewer: true, name: 'Notebook da sala', alias: '', perms: 131, ask: false },
      { id: 'v-esc', viewer: true, name: 'PC do escritório', alias: '', perms: 255, ask: true },
      { id: 'v-tab', viewer: true, name: 'Tablet', alias: '', perms: 5, ask: true },
    ],
    // Arquivos P2P (tab 6)
    files: {
      active: true,
      manualActive: false,
      inSession: true,
      dest: 'C:\\Users\\Jael\\Downloads\\Prisma',
      notify: true,
      selectedPeer: 'peer-online',
      peers: [
        {
          id: 'local',
          name: 'Desktop-Casa',
          online: true,
          role: 'Este PC',
          route: '',
          allowed: true,
          items: [
            { id: 1, name: 'screenshot_hdr_4k.png', isDir: false, size: '14,0 MB', files: 1 },
            { id: 2, name: 'Saves-EldenRing', isDir: true, size: '78,5 MB', files: 24 },
          ],
        },
        {
          id: 'peer-online',
          name: 'Notebook-Sala',
          online: true,
          role: 'Visitante',
          route: 'direto',
          allowed: true,
          items: [
            { id: 10, name: 'ModPack-HD', isDir: true, size: '1,81 GB', files: 182 },
            { id: 11, name: 'config_controle.json', isDir: false, size: '41,5 KB', files: 1 },
          ],
        },
        {
          id: 'peer-noperm',
          name: 'TV-Quarto',
          online: false,
          role: 'Visitante',
          route: '',
          allowed: false,
          items: [],
        },
        {
          id: 'peer-off',
          name: 'Workstation',
          online: false,
          role: 'Host',
          route: '',
          allowed: true,
          items: [],
        },
      ],
      transfers: [
        { id: 1, name: 'ModPack-HD', upload: false, state: 'running', pct: 64, done: '1,15 GB', total: '1,81 GB', rate: '44,6 MB/s' },
        { id: 2, name: 'screenshot_hdr_4k.png', upload: true, state: 'done', pct: 100, done: '14,0 MB', total: '14,0 MB', rate: '' },
      ],
    },
  };

  function shareCurrentHostObj() {
    if (!shareState.hostFor) return shareState.opts;
    if (!shareState.viewerOverrides[shareState.hostFor]) {
      shareState.viewerOverrides[shareState.hostFor] = {
        own: false,
        monitor: shareState.opts.monitor,
        gpu: shareState.opts.gpu,
        res: shareState.opts.res,
        fps: shareState.opts.fps,
        priority: shareState.opts.priority,
        codec: shareState.opts.codec,
        mbps: shareState.opts.mbps,
        tenBit: shareState.opts.tenBit,
        allow444: shareState.opts.allow444,
        hdrOff: shareState.opts.hdrOff,
        soundApp: shareState.opts.soundApp,
        soundOut: shareState.opts.soundOut,
        soundIn: shareState.opts.soundIn,
        noCalls: shareState.opts.noCalls,
        oneAtATime: shareState.opts.oneAtATime,
        hostFirst: shareState.opts.hostFirst,
      };
    }
    return shareState.viewerOverrides[shareState.hostFor];
  }

  function shareHasHostMic() {
    if (shareState.opts.soundIn) return 'global';
    const anyOwn = Object.values(shareState.viewerOverrides).some((v) => v.own && v.soundIn);
    return anyOwn ? 'own' : '';
  }

  const screenShare = {
    id: 'share',
    navPage: 'Share',
    label: '7. Compartilhar tela',
    rustFile: 'src/pages/share.rs',
    states: [
      {
        id: 'main-live',
        label: 'Compartilhar · Sala ativa',
        apply: () => {
          shareState.tab = 0;
          shareState.devTab = 0;
          shareState.invitePopup = false;
          shareState.service = true;
          shareState.hosting = true;
          shareState.opts.soundIn = '';
        },
      },
      {
        id: 'invite',
        label: 'Convite aberto (modal)',
        apply: () => {
          shareState.tab = 0;
          shareState.invitePopup = true;
          shareState.inviteRevoked = false;
        },
      },
      {
        id: 'host-pyro',
        label: 'Host · PyroWave & Som',
        apply: () => {
          shareState.tab = 1;
          shareState.invitePopup = false;
          shareState.hostFor = '';
          shareState.opts.codec = 'pyrowave';
          shareState.opts.mbps = 300;
          shareState.opts.soundIn = 'padrao';
        },
      },
      {
        id: 'client',
        label: 'Cliente · Imersivo & Telas',
        apply: () => {
          shareState.tab = 2;
          shareState.invitePopup = false;
        },
      },
      {
        id: 'net-drivers',
        label: 'Rede · VPNs, VDD & VB-CABLE',
        apply: () => {
          shareState.tab = 3;
          shareState.invitePopup = false;
        },
      },
      {
        id: 'files',
        label: 'Arquivos P2P · Transferindo',
        apply: () => {
          shareState.tab = 6;
          shareState.invitePopup = false;
          shareState.files.selectedPeer = 'peer-online';
        },
      },
    ],
    audit: [
      'Todas as 7 abas fixas + 8ª aba dinâmica real: <code>Compartilhar</code>, <code>Host</code>, <code>Cliente</code>, <code>Rede</code>, <code>Atalhos</code>, <code>Controles</code>, <code>Arquivos (N)</code> e <code>Conectados (N)</code> quando há pessoas na sala',
      'Aba <code>Compartilhar</code>: estado <code>Este PC</code> (identidade, tela inteira ou só uma janela, permissões + validade do convite, <code>Compartilhar</code>/<code>Parar</code>, <code>Criar convite</code>, <code>Serviço do Windows</code> instalar/remover, aviso de microfone do host, aviso iroh), modal <code>Convite criado</code> (código, copiar código/link/longo, compartilhar, revogar) e <code>Aparelhos pareados</code> (parear/colar, sub-abas <code>Este PC assiste</code> [Assistir, Ligar WoL, Mouse e teclado, Só o som, Renomear, Esquecer, latência] e <code>Assistem a este PC</code> [8 permissões + <code>Perguntar a cada conexão</code>])',
      'Aba <code>Host</code>: seletor <code>Todos os aparelhos</code> vs configuração própria por aparelho, Monitor (com <code>Tela virtual</code> e <code>telas apagadas</code>), Placa de vídeo, Resolução, FPS, Prioridade, Codec (<code>Automático</code>/<code>AV1</code>/<code>HEVC</code>/<code>H.264</code>/<code>PyroWave</code> com aviso e banda até 700 Mbit/s), 10 bits, 4:4:4, desligar HDR, som por programa/saída/microfone do host com banner de desligamento, tirar chamadas, Pessoas ao mesmo tempo (1–4), Controle virtual (<code>Sempre conectado</code>/<code>Só quando houver um jogo</code>), uma pessoa por vez, prioridade do host, recusar cadeia e <code>GPU em desempenho máximo enquanto compartilha</code>',
      'Aba <code>Cliente</code>: tela cheia sem borda, VSync, G-SYNC/FreeSync (VRR), Super-resolução RTX/Intel, Modo imersivo (5 níveis), Mouse relativo, Pedir 4:4:4, Pedir 10 bits, começar mudo, mandar microfone, <code>Telas lado a lado</code> (esquerda/meio/direita), Medidor de latência (Desligado/Simples/Detalhado), FPS, Ritmo dos quadros, GPU, avisar piora e <code>Cursor local</code>',
      'Aba <code>Rede</code>: Porta fixa UDP (1024–65535) + UPnP/NAT-PMP/PCP + status de porta/IP visto pelo host, caixas de redes permitidas por aparelho (<code>Direto</code>, <code>VPN ZeroTier</code>, <code>VPN Tailscale</code>, <code>Relé público da n0</code>), cartão <code>Tela virtual</code> (VDD) e cartão <code>Microfone de quem assiste (VB-CABLE)</code>',
      'Aba <code>Atalhos</code>: todos os 9 atalhos reais (7 da janela de quem assiste + <code>Travar o mouse na tela atual</code> + <code>Desconectar todo mundo</code>) com alerta de duplicidade',
      'Aba <code>Controles</code>: ponte <code>Automático</code>/<code>ViGEmBus</code>/<code>VIIPER</code>, controle em segundo plano, teclado como controle, controles locais (XInput + bateria) e controles virtuais remotos',
      'Aba <code>Arquivos</code>: barra de status/ligar-desligar, <code>Adicionar arquivo</code>/<code>Adicionar pasta</code>, <code>Salvar em</code> + <code>Escolher…</code>, switch de aviso na tela, lista de computadores com <code>Permitir arquivos</code>, itens compartilhados (<code>Remover</code>/<code>Baixar</code>) e <code>Transferências</code> com progresso, taxa, <code>Cancelar</code> e <code>Abrir pasta</code>',
      'Aba <code>Conectados (N)</code>: troca de acesso em tempo real por participante, <code>Desconectar</code> e <code>Banir</code>',
    ],
    render() {
      const filesOnline = shareState.files.peers.filter((p) => p.id !== 'local' && p.online).length;
      const filesRunning = shareState.files.transfers.filter((t) => t.state === 'running').length;
      const filesBadge = filesOnline + filesRunning;
      const presentCount = shareState.room.length;
      if (shareState.tab === 7 && presentCount === 0) shareState.tab = 0;

      const micState = shareHasHostMic();
      const micBannerHtml = micState
        ? `
          <div class="warn-banner" style="margin-top:0;justify-content:space-between;gap:10px;">
            <span>⚠ ${micState === 'own'
              ? 'Microfone do host ligado na configuração própria de algum aparelho.'
              : 'Microfone do host ligado: quem assiste escuta o microfone deste PC.'}</span>
            <button class="btn sm warn" data-sh-micoff="1">Desligar microfone do host</button>
          </div>
        `
        : '';

      let bodyHtml = '';

      // --- TAB 0: COMPARTILHAR ---
      if (shareState.tab === 0) {
        const viewers = shareState.devices.filter((d) => d.viewer);
        const hosts = shareState.devices.filter((d) => !d.viewer);
        const curList = shareState.devTab === 0 ? hosts : viewers;
        const activeHost = shareState.service || shareState.hosting || presentCount > 0;
        const statusLine = shareState.serviceFailing && presentCount === 0
          ? { t: 'O serviço está caindo: reabra o Prisma como administrador.', c: 'var(--warn)' }
          : presentCount > 0
          ? { t: 'Conectados agora: ' + shareState.room.map((r) => r.name).join(', '), c: 'var(--warn)' }
          : shareState.service
          ? { t: 'O serviço do Windows compartilha este PC, inclusive a tela de bloqueio.', c: 'var(--accent)' }
          : shareState.hosting
          ? { t: 'Compartilhando. Os aparelhos pareados já podem conectar.', c: 'var(--accent)' }
          : { t: 'Desligado.', c: 'var(--muted)' };

        bodyHtml = `
          <div class="grid-2" style="align-items:stretch;">
            <div class="card ${activeHost ? 'active-cyan' : ''}" style="display:flex;flex-direction:column;gap:12px;">
              <div class="card-head" style="margin-bottom:0;">
                <div>
                  <h2 class="card-title">Este PC</h2>
                  <div class="card-sub">«${esc(shareState.opts.name || 'Desktop-Casa')}», id 4f9a2b8c</div>
                </div>
                <div style="display:flex;gap:6px;flex-wrap:wrap;">
                  ${presentCount > 0
                    ? `<span class="badge ok"><span class="dot"></span>Conectado (${presentCount})</span>`
                    : shareState.service || shareState.hosting
                    ? '<span class="badge ok"><span class="dot"></span>Online</span><span class="badge cyan">Host</span>'
                    : '<span class="badge">Desligado</span>'}
                  <span class="badge warn">Em teste</span>
                </div>
              </div>

              <div style="font-size:13px;color:${statusLine.c};">${esc(statusLine.t)}</div>

              <div style="display:flex;flex-direction:column;gap:5px;">
                <label style="font-size:12.5px;color:var(--text2);">O que as pessoas veem</label>
                <select class="select" id="sh-src">
                  <option value="0" ${shareState.opts.window === '0' ? 'selected' : ''}>Tela inteira</option>
                  <option value="cp" ${shareState.opts.window === 'cp' ? 'selected' : ''}>Só a janela: Cyberpunk 2077</option>
                  <option value="code" ${shareState.opts.window === 'code' ? 'selected' : ''}>Só a janela: Visual Studio Code</option>
                  <option value="browser" ${shareState.opts.window === 'browser' ? 'selected' : ''}>Só a janela: Navegador</option>
                </select>
              </div>

              <div style="display:grid;grid-template-columns:1fr 140px;gap:10px;">
                <div style="display:flex;flex-direction:column;gap:5px;">
                  <label style="font-size:12.5px;color:var(--text2);">Quem parear agora pode</label>
                  <select class="select" id="sh-inv-perms">
                    ${SHARE_PRESETS.map((p) => `<option value="${p.bits}" ${shareState.opts.invitePerms === p.bits ? 'selected' : ''}>${esc(p.label)}</option>`).join('')}
                  </select>
                </div>
                <div style="display:flex;flex-direction:column;gap:5px;">
                  <label style="font-size:12.5px;color:var(--text2);">Convite vale</label>
                  <select class="select" id="sh-inv-min">
                    ${[5, 10, 30, 60].map((m) => `<option value="${m}" ${shareState.opts.inviteMin === m ? 'selected' : ''}>${m === 60 ? '1 hora' : `${m} minutos`}</option>`).join('')}
                  </select>
                </div>
              </div>

              <div style="display:grid;grid-template-columns:1fr 1fr;gap:10px;align-items:center;">
                ${shareState.service
                  ? '<div style="font-size:12.5px;color:var(--muted);padding:0 4px;">Ligado pelo serviço do Windows.</div>'
                  : shareState.hosting
                  ? '<button class="btn" id="sh-stop-host">Parar</button>'
                  : '<button class="btn" id="sh-start-host">Compartilhar este PC</button>'}
                <button class="btn primary" id="sh-create-invite">Criar convite</button>
              </div>

              <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;padding:9px 12px;border-radius:9px;background:var(--bg);border:1px solid var(--line);">
                <span style="font-size:12.5px;color:var(--text2);">
                  Último convite: <strong style="color:var(--accent);">${esc(shareState.inviteCode)}</strong> (${shareState.inviteRevoked ? 'revogado' : `vence em ${shareState.inviteLeft}`})
                </span>
                <button class="btn sm" id="sh-show-invite">Mostrar</button>
              </div>

              <div style="padding:11px 12px;border-radius:10px;background:var(--bg);border:1px solid var(--border);display:flex;align-items:center;justify-content:space-between;gap:12px;">
                <div style="min-width:0;">
                  <div style="font-size:13.5px;font-weight:600;">${shareState.service ? 'Serviço do Windows instalado' : 'Serviço do Windows'}</div>
                  <div style="font-size:12px;color:var(--muted);margin-top:2px;">Para usar a tela de bloqueio, o UAC e o Ctrl+Alt+Del de longe. Pede administrador.</div>
                </div>
                <button class="btn sm" id="sh-toggle-srv" style="min-width:94px;">${shareState.service ? 'Remover' : 'Instalar'}</button>
              </div>

              ${micBannerHtml}

              <div style="font-size:11.5px;color:var(--muted);line-height:1.4;margin-top:auto;">
                ${esc(SHARE_NOTICE)}
              </div>
            </div>

            <div class="card" style="display:flex;flex-direction:column;gap:11px;">
              <div class="card-head" style="margin-bottom:0;">
                <h2 class="card-title">Aparelhos pareados</h2>
                <div style="display:flex;gap:6px;">
                  ${shareState.watching ? '<span class="badge cyan">Assistindo</span>' : ''}
                  ${shareState.kvmOn.length || shareState.earOn ? '<span class="badge ok">Conectado</span>' : ''}
                </div>
              </div>

              <div style="display:flex;flex-direction:column;gap:5px;">
                <label style="font-size:12.5px;color:var(--text2);">Parear com outro PC</label>
                <div style="display:flex;gap:8px;">
                  <div class="search-box" style="flex:1;">
                    <input id="sh-pair-input" type="text" value="${esc(shareState.pairInput)}" placeholder="Código ou convite do outro PC">
                  </div>
                  <button class="btn sm" id="sh-paste" style="height:36px;">Colar</button>
                  <button class="btn sm primary" id="sh-pair-go" style="height:36px;">Parear</button>
                </div>
              </div>

              <div class="tabs" style="width:100%;">
                <button class="tab-btn ${shareState.devTab === 0 ? 'active' : ''}" data-sh-dtab="0" style="flex:1;justify-content:center;">Este PC assiste (${hosts.length})</button>
                <button class="tab-btn ${shareState.devTab === 1 ? 'active' : ''}" data-sh-dtab="1" style="flex:1;justify-content:center;">Assistem a este PC (${viewers.length})</button>
              </div>

              <div style="display:flex;flex-direction:column;gap:8px;max-height:360px;overflow-y:auto;padding-right:2px;">
                ${curList.map((d) => {
                  const editing = shareState.renamingId === d.id;
                  const shownName = d.alias || d.name;
                  if (!d.viewer) {
                    const isKvm = shareState.kvmOn.includes(d.id);
                    const isEar = shareState.earOn === d.id;
                    const pCol = d.presence === 'online' ? 'var(--accent)' : 'var(--muted)';
                    const pLbl = d.presence === 'online' ? 'Online' : 'Offline';
                    return `
                      <div style="padding:11px 12px;border-radius:10px;background:var(--card2);border:1px solid var(--border);display:flex;flex-direction:column;gap:8px;">
                        <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;">
                          <div style="min-width:0;flex:1;">
                            ${editing
                              ? `<div class="search-box" style="height:30px;"><input id="sh-rn-input" type="text" value="${esc(shareState.renamingVal)}" placeholder="${esc(d.name)}"></div>`
                              : `<div style="font-size:13.5px;font-weight:600;">${esc(shownName)}</div>
                                 <div style="display:flex;align-items:center;gap:6px;font-size:11.5px;color:var(--muted);margin-top:1px;">
                                   ${d.alias ? `<span>${esc(d.name)}</span><span>·</span>` : ''}
                                   <span style="display:inline-flex;align-items:center;gap:4px;color:${pCol};"><i style="width:6px;height:6px;border-radius:50%;background:${pCol};display:inline-block;"></i>${pLbl}</span>
                                 </div>`}
                          </div>
                          <div style="display:flex;gap:6px;flex:none;">
                            <button class="btn sm ${editing ? 'primary' : ''}" data-sh-rn="${d.id}">${editing ? 'Salvar' : 'Renomear'}</button>
                            <button class="btn sm" data-sh-forget="${d.id}">Esquecer</button>
                          </div>
                        </div>
                        <div style="display:flex;gap:6px;flex-wrap:wrap;">
                          ${d.presence === 'offline' && d.wake
                            ? `<button class="btn sm primary" data-sh-wake="${d.id}">Ligar (WoL)</button>`
                            : `<button class="btn sm primary" data-sh-watch="${esc(d.name)}">${shareState.watching === d.name ? 'Assistindo' : 'Assistir'}</button>`}
                          <button class="btn sm ${isKvm ? 'ok' : ''}" data-sh-kvm="${d.id}">${isKvm ? 'Parar mouse e teclado' : 'Mouse e teclado'}</button>
                          <button class="btn sm ${isEar ? 'ok' : ''}" data-sh-ear="${d.id}">${isEar ? 'Parar o som' : 'Só o som'}</button>
                        </div>
                        ${d.lat ? `<div style="font-size:11.5px;color:var(--accent);">${esc(d.lat)}</div>` : ''}
                      </div>
                    `;
                  }
                  return `
                    <div style="padding:11px 12px;border-radius:10px;background:var(--card2);border:1px solid var(--border);display:flex;flex-direction:column;gap:9px;">
                      <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;">
                        <div style="min-width:0;flex:1;">
                          ${editing
                            ? `<div class="search-box" style="height:30px;"><input id="sh-rn-input" type="text" value="${esc(shareState.renamingVal)}" placeholder="${esc(d.name)}"></div>`
                            : `<div style="font-size:13.5px;font-weight:600;">${esc(shownName)}</div>`}
                        </div>
                        <div style="display:flex;gap:6px;">
                          <button class="btn sm ${editing ? 'primary' : ''}" data-sh-rn="${d.id}">${editing ? 'Salvar' : 'Renomear'}</button>
                          <button class="btn sm" data-sh-forget="${d.id}">Esquecer</button>
                        </div>
                      </div>
                      <div style="display:grid;grid-template-columns:repeat(4,1fr);gap:6px;">
                        ${SHARE_PERMS.map(([lbl, bit]) => {
                          const on = (d.perms & bit) !== 0;
                          return `
                            <div class="check-row" data-sh-perm="${d.id},${bit}" style="font-size:12px;">
                              <span class="chk ${on ? 'on' : ''}" style="width:16px;height:16px;font-size:11px;">${on ? '✓' : ''}</span>
                              <span>${esc(lbl)}</span>
                            </div>
                          `;
                        }).join('')}
                      </div>
                      <div style="padding-top:4px;border-top:1px solid var(--line);">
                        <label class="switch-wrap" data-sh-ask="${d.id}" style="font-size:12.5px;">
                          <span class="switch ${d.ask ? 'on' : ''}"></span>
                          <span>Perguntar a cada conexão</span>
                        </label>
                      </div>
                    </div>
                  `;
                }).join('')}
              </div>

              ${shareState.watching || shareState.kvmOn.length ? `
                <div style="display:flex;flex-direction:column;gap:4px;margin-top:auto;">
                  <div style="font-size:11.5px;font-weight:600;color:var(--muted);">Latência</div>
                  <div class="code-line" style="font-size:11.5px;line-height:1.5;">
                    Assistir · 21:42:10 «Workstation» rede 4 ms (mín 3, máx 7) · ponta a ponta 14 ms<br>
                    Mouse e teclado · 21:42:15 «Notebook da sala» rede 2 ms (mín 1, máx 4)
                  </div>
                </div>
              ` : ''}
            </div>
          </div>
        `;
      }

      // --- TAB 1: HOST ---
      else if (shareState.tab === 1) {
        const viewers = shareState.devices.filter((d) => d.viewer);
        const o = shareCurrentHostObj();
        const isAll = !shareState.hostFor;
        const maxMbps = o.codec === 'pyrowave' ? 700 : 150;
        const mbpsList = [0, 5, 10, 20, 30, 50, 80, 120, 150, 200, 300, 500, 700].filter((m) => m <= maxMbps);
        if (o.mbps > maxMbps) o.mbps = maxMbps;

        bodyHtml = `
          <div class="card" style="padding:11px 16px;display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap;">
            <div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap;">
              <span style="font-size:13px;font-weight:600;">Opções do Host para:</span>
              <select class="select" id="sh-host-for" style="width:240px;height:32px;">
                <option value="" ${isAll ? 'selected' : ''}>Todos os aparelhos</option>
                ${viewers.map((v) => `<option value="${v.id}" ${shareState.hostFor === v.id ? 'selected' : ''}>${esc(v.alias || v.name)}${shareState.viewerOverrides[v.id]?.own ? ' *' : ''}</option>`).join('')}
              </select>
              ${!isAll ? `
                <div class="check-row" id="sh-host-own" style="font-size:13px;">
                  <span class="chk ${o.own ? 'on' : ''}">${o.own ? '✓' : ''}</span>
                  <span>Configuração própria para este aparelho</span>
                </div>
              ` : ''}
            </div>
            <div style="display:flex;gap:6px;">
              <span class="badge ${o.codec === 'pyrowave' ? 'warn' : 'cyan'}">${o.codec === 'pyrowave' ? 'PyroWave · baixa latência' : 'NVENC / Auto'}</span>
              ${shareState.opts.gpuMax ? '<span class="badge ok">GPU clock máximo</span>' : ''}
            </div>
          </div>

          <div class="grid-2">
            <div class="card" style="display:flex;flex-direction:column;gap:10px;">
              <div class="card-head" style="margin-bottom:2px;">
                <h2 class="card-title">Imagem</h2>
                <span class="card-sub">Vídeo e codificação</span>
              </div>

              ${isAll ? `
                <div class="kv-row" style="padding:4px 0;">
                  <span class="kv-k">Nome deste PC</span>
                  <div class="search-box" style="width:230px;height:34px;">
                    <input id="sh-host-name" type="text" value="${esc(shareState.opts.name)}" placeholder="DESKTOP-PRISMA">
                  </div>
                </div>
              ` : ''}

              <div class="kv-row" style="padding:4px 0;">
                <span class="kv-k">Monitor</span>
                <select class="select" data-sh-hsel="monitor" style="width:230px;height:34px;">
                  <option value="0" ${o.monitor === 0 ? 'selected' : ''}>Principal</option>
                  <option value="1" ${o.monitor === 1 ? 'selected' : ''}>Monitor 1 (2560x1440)</option>
                  <option value="2" ${o.monitor === 2 ? 'selected' : ''}>Monitor 2 (1920x1080)</option>
                  <option value="3" ${o.monitor === 3 ? 'selected' : ''}>Tela virtual</option>
                  <option value="4" ${o.monitor === 4 ? 'selected' : ''}>Tela virtual, telas daqui apagadas</option>
                </select>
              </div>
              <div class="kv-row" style="padding:4px 0;">
                <span class="kv-k">Placa de vídeo</span>
                <select class="select" data-sh-hsel="gpu" style="width:230px;height:34px;">
                  <option value="" ${o.gpu === '' ? 'selected' : ''}>A do monitor</option>
                  <option value="rtx" ${o.gpu === 'rtx' ? 'selected' : ''}>NVIDIA GeForce RTX 4070 SUPER</option>
                  <option value="igpu" ${o.gpu === 'igpu' ? 'selected' : ''}>AMD Radeon(TM) Graphics</option>
                </select>
              </div>
              <div class="kv-row" style="padding:4px 0;">
                <span class="kv-k">Resolução máxima</span>
                <select class="select" data-sh-hsel="res" style="width:230px;height:34px;">
                  ${[[0, 'Automático'], [720, '720p'], [1080, '1080p'], [1440, '1440p'], [2160, '2160p (4K)']].map(([v, l]) => `<option value="${v}" ${o.res === v ? 'selected' : ''}>${l}</option>`).join('')}
                </select>
              </div>
              <div class="kv-row" style="padding:4px 0;">
                <span class="kv-k">Quadros por segundo</span>
                <select class="select" data-sh-hsel="fps" style="width:230px;height:34px;">
                  ${[0, 30, 60, 90, 120, 144, 165, 240].map((v) => `<option value="${v}" ${o.fps === v ? 'selected' : ''}>${v === 0 ? 'Automático' : v}</option>`).join('')}
                </select>
              </div>
              <div class="kv-row" style="padding:4px 0;">
                <span class="kv-k">Prioridade</span>
                <select class="select" data-sh-hsel="priority" style="width:230px;height:34px;">
                  <option value="0" ${o.priority === 0 ? 'selected' : ''}>Menor atraso</option>
                  <option value="1" ${o.priority === 1 ? 'selected' : ''}>Equilíbrio</option>
                  <option value="2" ${o.priority === 2 ? 'selected' : ''}>Qualidade</option>
                </select>
              </div>
              <div class="kv-row" style="padding:4px 0;">
                <span class="kv-k">Codec</span>
                <select class="select" data-sh-hsel="codec" style="width:230px;height:34px;">
                  <option value="auto" ${o.codec === 'auto' ? 'selected' : ''}>Automático</option>
                  <option value="av1" ${o.codec === 'av1' ? 'selected' : ''}>AV1</option>
                  <option value="hevc" ${o.codec === 'hevc' ? 'selected' : ''}>HEVC (H.265)</option>
                  <option value="h264" ${o.codec === 'h264' ? 'selected' : ''}>H.264</option>
                  <option value="pyrowave" ${o.codec === 'pyrowave' ? 'selected' : ''}>PyroWave</option>
                </select>
              </div>
              <div class="kv-row" style="padding:4px 0;">
                <span class="kv-k">Limite de banda</span>
                <select class="select" data-sh-hsel="mbps" style="width:230px;height:34px;">
                  ${mbpsList.map((m) => `<option value="${m}" ${o.mbps === m ? 'selected' : ''}>${m === 0 ? 'Automático' : `${m} Mbit/s`}</option>`).join('')}
                </select>
              </div>

              <div style="display:flex;flex-direction:column;gap:8px;padding-top:4px;">
                <label class="switch-wrap" data-sh-hsw="tenBit" style="font-size:12.5px;">
                  <span class="switch ${o.tenBit ? 'on' : ''}"></span>
                  <span>10 bits: HDR10 com as duas telas em HDR, e degradês sem faixas</span>
                </label>
                <label class="switch-wrap" data-sh-hsw="allow444" style="font-size:12.5px;">
                  <span class="switch ${o.allow444 ? 'on' : ''}"></span>
                  <span>Aceitar 4:4:4 quando quem assiste pede</span>
                </label>
                <label class="switch-wrap" data-sh-hsw="hdrOff" style="font-size:12.5px;">
                  <span class="switch ${o.hdrOff ? 'on' : ''}"></span>
                  <span>Desligar o HDR quando quem assiste não tem HDR</span>
                </label>
              </div>

              ${o.codec === 'pyrowave' ? `
                <div class="warn-banner" style="margin-top:2px;">
                  <span>⚠</span>
                  <span>PyroWave: uns 200 Mbit/s em 1080p60 e mais em 4K. Só na rede local ou pela VPN (ZeroTier, Tailscale), nunca pelo relé.</span>
                </div>
              ` : `
                <div style="font-size:11.5px;color:var(--muted);line-height:1.4;">
                  Os automáticos seguem quem assiste: a altura da tela, o menor entre os Hz dos dois lados e o melhor codec que os dois têm.
                </div>
              `}
            </div>

            <div class="card" style="display:flex;flex-direction:column;gap:10px;">
              <div class="card-head" style="margin-bottom:2px;">
                <h2 class="card-title">Som, mouse e teclado</h2>
                <span class="card-sub">Áudio, prioridade e GPU</span>
              </div>

              <div class="kv-row" style="padding:4px 0;">
                <span class="kv-k">Som que vai</span>
                <select class="select" data-sh-hsel="soundApp" style="width:230px;height:34px;">
                  <option value="" ${o.soundApp === '' ? 'selected' : ''}>Todo o PC</option>
                  <option value="Cyberpunk2077.exe" ${o.soundApp === 'Cyberpunk2077.exe' ? 'selected' : ''}>Só Cyberpunk2077.exe</option>
                  <option value="Spotify.exe" ${o.soundApp === 'Spotify.exe' ? 'selected' : ''}>Só Spotify.exe</option>
                </select>
              </div>
              <div class="kv-row" style="padding:4px 0;">
                <span class="kv-k">Saída capturada</span>
                <select class="select" data-sh-hsel="soundOut" style="width:230px;height:34px;">
                  <option value="" ${o.soundOut === '' ? 'selected' : ''}>A padrão do Windows</option>
                  <option value="hyperx" ${o.soundOut === 'hyperx' ? 'selected' : ''}>Fones (HyperX Cloud II)</option>
                  <option value="oled" ${o.soundOut === 'oled' ? 'selected' : ''}>LG OLED (HDMI)</option>
                </select>
              </div>
              <div class="kv-row" style="padding:4px 0;">
                <span class="kv-k">Microfone do host</span>
                <select class="select" data-sh-hsel="soundIn" style="width:230px;height:34px;">
                  <option value="" ${o.soundIn === '' ? 'selected' : ''}>Desligado</option>
                  <option value="padrao" ${o.soundIn === 'padrao' ? 'selected' : ''}>Microfone padrão do Windows</option>
                  <option value="quadcast" ${o.soundIn === 'quadcast' ? 'selected' : ''}>HyperX QuadCast</option>
                </select>
              </div>

              ${micBannerHtml}

              ${isAll ? `
                <div class="kv-row" style="padding:4px 0;">
                  <span class="kv-k">Pessoas ao mesmo tempo</span>
                  <span class="stepper">
                    <button id="sh-guests-m">−</button>
                    <span class="val">${shareState.opts.guests}</span>
                    <button id="sh-guests-p">+</button>
                  </span>
                </div>
                <div class="kv-row" style="padding:4px 0;">
                  <span class="kv-k">Controle virtual</span>
                  <select class="select" id="sh-pad-mode" style="width:230px;height:34px;">
                    <option value="sempre" ${shareState.opts.padMode === 'sempre' ? 'selected' : ''}>Sempre conectado</option>
                    <option value="jogo" ${shareState.opts.padMode === 'jogo' ? 'selected' : ''}>Só quando houver um jogo</option>
                  </select>
                </div>
              ` : ''}

              <div style="display:flex;flex-direction:column;gap:8px;padding-top:4px;">
                <label class="switch-wrap" data-sh-hsw="noCalls" style="font-size:12.5px;">
                  <span class="switch ${o.noCalls ? 'on' : ''}"></span>
                  <span>Tirar do som o programa de chamada (Discord, Teams, Zoom…)</span>
                </label>
                <label class="switch-wrap" data-sh-hsw="oneAtATime" style="font-size:12.5px;">
                  <span class="switch ${o.oneAtATime ? 'on' : ''}"></span>
                  <span>Uma pessoa por vez no mouse e no teclado</span>
                </label>
                <label class="switch-wrap" data-sh-hsw="hostFirst" style="font-size:12.5px;">
                  <span class="switch ${o.hostFirst ? 'on' : ''}"></span>
                  <span>O mouse e o teclado deste PC têm prioridade</span>
                </label>
                ${isAll ? `
                  <label class="switch-wrap" data-sh-gsw="noChain" style="font-size:12.5px;">
                    <span class="switch ${shareState.opts.noChain ? 'on' : ''}"></span>
                    <span>Recusar conexões enquanto este PC assiste a outro</span>
                  </label>
                  <label class="switch-wrap" data-sh-gsw="gpuMax" style="font-size:12.5px;">
                    <span class="switch ${shareState.opts.gpuMax ? 'on' : ''}"></span>
                    <span>GPU em desempenho máximo enquanto compartilha</span>
                  </label>
                ` : ''}
              </div>

              <div style="font-size:11.5px;color:var(--muted);line-height:1.45;">
                ${isAll
                  ? 'Com prioridade, quem assiste para por 1 s quando alguém mexe aqui. GPU em desempenho máximo trava GPU e memória da placa NVIDIA no clock máximo durante a sessão (requer serviço ou admin).'
                  : 'Configuração própria: vale quando este aparelho conecta. Nome, pessoas, porta, controles e atalhos são os de todos.'}
              </div>
            </div>
          </div>
        `;
      }

      // --- TAB 2: CLIENTE ---
      else if (shareState.tab === 2) {
        const c = shareState.client;
        const hosts = shareState.devices.filter((d) => !d.viewer);
        const screenOpts = [
          ['', 'Nenhum'],
          ['eu', 'Este PC'],
          ...hosts.map((h) => [h.id, h.alias || h.name]),
        ];

        bodyHtml = `
          <div class="grid-2">
            <div class="card" style="display:flex;flex-direction:column;gap:9px;">
              <div class="card-head" style="margin-bottom:2px;">
                <h2 class="card-title">Janela de quem assiste</h2>
                <span class="card-sub">Vídeo, cor e entrada</span>
              </div>

              ${[
                ['fullscreen', 'Abrir em tela cheia sem borda'],
                ['vsync', 'VSync: sem rasgos na imagem, com um pouco mais de atraso'],
                ['vrr', 'Tela G-SYNC ou FreeSync: cada quadro na hora, sem rasgar'],
                ['upscale', 'Super-resolução da placa (NVIDIA RTX ou Intel)'],
              ].map(([k, lbl]) => `
                <label class="switch-wrap" data-sh-csw="${k}" style="font-size:12.5px;">
                  <span class="switch ${c[k] ? 'on' : ''}"></span>
                  <span>${esc(lbl)}</span>
                </label>
              `).join('')}

              <div class="kv-row" style="padding:6px 0;">
                <span class="kv-k">Modo imersivo</span>
                <select class="select" data-sh-csel="immersive" style="width:210px;height:34px;">
                  ${[[0, 'Desligado'], [1, 'Só o mouse'], [2, 'Só o teclado'], [3, 'Mouse e teclado'], [7, 'Tudo']].map(([v, l]) => `<option value="${v}" ${c.immersive === v ? 'selected' : ''}>${l}</option>`).join('')}
                </select>
              </div>

              ${[
                ['relativeMouse', 'Mouse relativo nos jogos: a câmera gira sem bater na borda'],
                ['ask444', 'Pedir 4:4:4 (texto mais nítido; HEVC só em NVIDIA ou Intel)'],
                ['ask10', 'Pedir 10 bits (degradês sem faixas; host com NVIDIA)'],
                ['mute', 'Começar sem o som do outro PC'],
                ['mic', 'Mandar meu microfone ao outro PC (se ele permitir)'],
              ].map(([k, lbl]) => `
                <label class="switch-wrap" data-sh-csw="${k}" style="font-size:12.5px;">
                  <span class="switch ${c[k] ? 'on' : ''}"></span>
                  <span>${esc(lbl)}</span>
                </label>
              `).join('')}

              <div style="padding-top:6px;border-top:1px solid var(--line);display:flex;flex-direction:column;gap:6px;">
                <div style="font-size:12.5px;color:var(--text2);font-weight:600;">Telas lado a lado: esquerda, meio e direita</div>
                <div class="grid-3" style="gap:8px;">
                  ${['Esquerda', 'Meio', 'Direita'].map((pos, idx) => `
                    <div style="display:flex;flex-direction:column;gap:3px;">
                      <span style="font-size:11px;color:var(--muted);">${pos}</span>
                      <select class="select" data-sh-scr="${idx}" style="height:32px;font-size:12.5px;">
                        ${screenOpts.map(([val, lbl]) => `<option value="${val}" ${c.screens[idx] === val ? 'selected' : ''}>${esc(lbl)}</option>`).join('')}
                      </select>
                    </div>
                  `).join('')}
                </div>
              </div>
            </div>

            <div class="card" style="display:flex;flex-direction:column;gap:10px;">
              <div class="card-head" style="margin-bottom:2px;">
                <h2 class="card-title">Medidor e avisos</h2>
                <span class="card-sub">Latência, ritmo e cursor</span>
              </div>

              <div class="kv-row" style="padding:4px 0;">
                <span class="kv-k">Medidor de latência</span>
                <select class="select" data-sh-csel="meter" style="width:220px;height:34px;">
                  <option value="0" ${c.meter === 0 ? 'selected' : ''}>Desligado</option>
                  <option value="1" ${c.meter === 1 ? 'selected' : ''}>Simples</option>
                  <option value="2" ${c.meter === 2 ? 'selected' : ''}>Detalhado</option>
                </select>
              </div>
              <div class="kv-row" style="padding:4px 0;">
                <span class="kv-k">Quadros por segundo</span>
                <select class="select" data-sh-csel="fps" style="width:220px;height:34px;">
                  ${[0, 30, 60, 90, 120, 144].map((v) => `<option value="${v}" ${c.fps === v ? 'selected' : ''}>${v === 0 ? 'Automático' : v}</option>`).join('')}
                </select>
              </div>
              <div class="kv-row" style="padding:4px 0;">
                <span class="kv-k">Ritmo dos quadros</span>
                <select class="select" data-sh-csel="constant" style="width:220px;height:34px;">
                  <option value="0" ${!c.constant ? 'selected' : ''}>Só quando a tela muda</option>
                  <option value="1" ${c.constant ? 'selected' : ''}>Constante</option>
                </select>
              </div>
              <div class="kv-row" style="padding:4px 0;">
                <span class="kv-k">Placa de vídeo</span>
                <select class="select" data-sh-csel="gpu" style="width:220px;height:34px;">
                  <option value="" ${c.gpu === '' ? 'selected' : ''}>A do Windows</option>
                  <option value="rtx" ${c.gpu === 'rtx' ? 'selected' : ''}>NVIDIA GeForce RTX 4070 SUPER</option>
                  <option value="igpu" ${c.gpu === 'igpu' ? 'selected' : ''}>AMD Radeon(TM) Graphics</option>
                </select>
              </div>

              <div style="display:flex;flex-direction:column;gap:9px;padding-top:6px;">
                <label class="switch-wrap" data-sh-csw="warn" style="font-size:12.5px;">
                  <span class="switch ${c.warn ? 'on' : ''}"></span>
                  <span>Avisar quando a conexão piorar</span>
                </label>
                <label class="switch-wrap" data-sh-csw="localCursor" style="font-size:12.5px;">
                  <span class="switch ${c.localCursor ? 'on' : ''}"></span>
                  <span>Cursor local: o mouse anda na hora, mesmo com latência alta</span>
                </label>
              </div>

              <div style="font-size:12px;color:var(--muted);line-height:1.45;padding-top:6px;border-top:1px solid var(--line);">
                O simples mostra o atraso de ponta a ponta e uma bolinha verde, amarela ou vermelha. O detalhado mostra rede, vídeo, FPS, banda, decodificação, quadros perdidos e caminho. O aviso aparece acima de 2% de perda ou variação maior que 10 ms.
              </div>
            </div>
          </div>
        `;
      }

      // --- TAB 3: REDE ---
      else if (shareState.tab === 3) {
        const portNum = Number(shareState.opts.port);
        const portBad = shareState.opts.port !== '' && !(portNum >= 1024 && portNum <= 65535);
        const deny = shareState.netDeny[shareState.netFor] || [];
        const netList = [
          ['direto', 'Direto (rede local e internet)'],
          ['ZeroTier', 'VPN ZeroTier'],
          ['Tailscale', 'VPN Tailscale'],
          ['rele', 'Relé público da n0'],
        ];
        const renderDriverCard = (id, title, stage, okText, absText) => `
          <div class="card ${stage === 'ready' ? 'active-ok' : ''}" style="display:flex;flex-direction:column;gap:9px;">
            <div class="card-head" style="margin-bottom:0;">
              <h2 class="card-title" style="font-size:14.5px;">${esc(title)}</h2>
              <span class="badge ${stage === 'ready' ? 'ok' : stage === 'installing' ? 'cyan' : ''}">${stage === 'ready' ? 'Pronto' : stage === 'installing' ? 'Aguardando' : 'Não instalado'}</span>
            </div>
            <div style="font-size:12px;color:var(--text2);line-height:1.4;">${esc(stage === 'ready' ? okText : absText)}</div>
            <div style="display:flex;gap:8px;">
              ${stage === 'absent'
                ? `<button class="btn sm primary" data-sh-drv="${id},install">Instalar…</button>`
                : `<button class="btn sm" data-sh-drv="${id},check">Verificar de novo</button>
                   <button class="btn sm" data-sh-drv="${id},remove">Remover…</button>`}
            </div>
          </div>
        `;

        bodyHtml = `
          <div class="grid-2">
            <div style="display:flex;flex-direction:column;gap:14px;">
              <div class="card" style="display:flex;flex-direction:column;gap:10px;">
                <div class="card-head" style="margin-bottom:0;">
                  <h2 class="card-title">Portas</h2>
                  <span class="badge cyan">UDP</span>
                </div>
                <div class="kv-row" style="padding:4px 0;">
                  <span class="kv-k">Porta fixa (UDP)</span>
                  <div class="search-box" style="width:160px;height:34px;">
                    <input id="sh-port-input" type="text" value="${esc(shareState.opts.port)}" placeholder="Automática">
                  </div>
                </div>
                ${portBad ? '<div style="font-size:12px;color:var(--warn);">Use um número de 1024 a 65535.</div>' : ''}
                <label class="switch-wrap" id="sh-upnp-sw" style="font-size:12.5px;">
                  <span class="switch ${shareState.opts.upnp ? 'on' : ''}"></span>
                  <span>Pedir ao roteador para abrir a porta (UPnP, NAT-PMP, PCP)</span>
                </label>
                <div class="code-line" style="color:var(--accent);font-size:12px;">
                  O host usa a porta ${esc(shareState.opts.port || '47600')} · IP público 203.0.113.7${shareState.opts.upnp ? ' · o roteador abriu a porta' : ''}
                </div>
                <div style="font-size:11.5px;color:var(--muted);line-height:1.4;">
                  Automática serve para quase todo mundo: o Prisma fura o NAT sem porta fixa. Com CGNAT, abrir porta não adianta: use VPN ou IPv6.
                </div>
              </div>

              ${renderDriverCard(
                'vdd',
                'Tela virtual',
                shareState.vddStage,
                'Pronta. Escolha Tela virtual em Monitor, na aba Host ou na configuração de um aparelho.',
                'Não instalada. Com ela, quem assiste ganha uma tela só sua, no tamanho e nos Hz dele, e dá para apagar as telas daqui.'
              )}
            </div>

            <div style="display:flex;flex-direction:column;gap:14px;">
              <div class="card" style="display:flex;flex-direction:column;gap:10px;">
                <div class="card-head" style="margin-bottom:0;">
                  <h2 class="card-title">Como a conexão passa</h2>
                  <span class="badge">iroh P2P</span>
                </div>
                <select class="select" id="sh-net-for" style="height:34px;">
                  <option value="" ${shareState.netFor === '' ? 'selected' : ''}>Quem assiste a este PC: todos os aparelhos</option>
                  <option value="v:v-sala" ${shareState.netFor === 'v:v-sala' ? 'selected' : ''}>Quem assiste a este PC: «Notebook da sala»</option>
                  <option value="h:h-work" ${shareState.netFor === 'h:h-work' ? 'selected' : ''}>Este PC assistindo a «Workstation»</option>
                </select>
                <div style="display:flex;flex-direction:column;gap:7px;padding:4px 0;">
                  ${netList.map(([k, lbl]) => {
                    const on = !deny.includes(k);
                    return `
                      <div class="check-row" data-sh-net="${k}" style="font-size:13px;">
                        <span class="chk ${on ? 'on' : ''}">${on ? '✓' : ''}</span>
                        <span>${esc(lbl)}</span>
                      </div>
                    `;
                  }).join('')}
                </div>
                <div style="font-size:11.5px;color:var(--muted);line-height:1.4;">
                  Com várias marcadas, o Prisma usa a melhor; o relé só quando nenhuma direta chega. Desmarcada, a rede não é usada e a conexão fecha se só ela restar.
                </div>
                <div style="font-size:12px;color:var(--accent);">Última conexão: ${esc(shareState.lastRoute)}</div>
              </div>

              ${renderDriverCard(
                'vbc',
                'Microfone de quem assiste (VB-CABLE)',
                shareState.vbcStage,
                'Pronto. Nos programas daqui, escolha CABLE Output como microfone, e dê a permissão Microfone ao aparelho de quem assiste.',
                'Não instalado. Com ele, quem assiste e tem a permissão Microfone fala nos programas daqui, que ouvem o microfone CABLE Output.'
              )}
            </div>
          </div>
        `;
      }

      // --- TAB 4: ATALHOS ---
      else if (shareState.tab === 4) {
        const k = shareState.client.keys;
        const clientKeys = [k.menu, k.full, k.imm, k.meter, k.sound, k.cad, k.disc];
        const hasDup = new Set(clientKeys).size !== clientKeys.length;
        const hkRow = (id, lbl, val) => {
          const rec = shareState.recordingKey === id;
          return `
            <div class="kv-row" style="padding:6px 0;">
              <span class="kv-k" style="color:var(--text);">${esc(lbl)}</span>
              <button class="hotkey-box ${rec ? 'rec' : ''}" data-sh-hk="${id}" style="min-width:190px;height:32px;line-height:32px;">
                <span>${rec ? 'Aperte a combinação…' : esc(val)}</span>
              </button>
            </div>
          `;
        };
        bodyHtml = `
          <div class="grid-2">
            <div class="card">
              <div class="card-head">
                <h2 class="card-title">Na janela de quem assiste</h2>
                <span class="card-sub">Ficam só neste PC</span>
              </div>
              ${hkRow('menu', 'Menu da conexão', k.menu)}
              ${hkRow('full', 'Tela cheia', k.full)}
              ${hkRow('imm', 'Ligar e desligar o modo imersivo', k.imm)}
              ${hkRow('meter', 'Trocar o medidor de latência', k.meter)}
              ${hkRow('sound', 'Ligar e desligar o som', k.sound)}
              ${hkRow('cad', 'Ctrl+Alt+Del no outro PC', k.cad)}
              ${hkRow('disc', 'Desconectar', k.disc)}
              ${hasDup ? '<div class="warn-banner"><span>⚠</span><span>Dois atalhos iguais: só o primeiro da lista funciona.</span></div>' : ''}
            </div>

            <div style="display:flex;flex-direction:column;gap:14px;">
              <div class="card">
                <div class="card-head">
                  <h2 class="card-title">Mouse e teclado entre PCs</h2>
                </div>
                ${hkRow('lock', 'Travar o mouse na tela atual', k.lock)}
              </div>

              <div class="card">
                <div class="card-head">
                  <h2 class="card-title">No PC que compartilha</h2>
                  <span class="badge warn">Emergência</span>
                </div>
                ${hkRow('panic', 'Desconectar todo mundo', shareState.opts.keyPanic)}
              </div>

              <div class="card" style="font-size:12px;color:var(--muted);line-height:1.45;">
                Clique num atalho e aperte a combinação nova; Esc cancela. Use combinações com Ctrl, Alt ou Shift para não roubar teclas do jogo. Os novos valem na próxima conexão.
              </div>
            </div>
          </div>
        `;
      }

      // --- TAB 5: CONTROLES ---
      else if (shareState.tab === 5) {
        bodyHtml = `
          <div class="grid-2">
            <div class="card" style="display:flex;flex-direction:column;gap:11px;">
              <div class="card-head" style="margin-bottom:0;">
                <h2 class="card-title">Controles</h2>
                <span class="badge cyan">Xbox virtual</span>
              </div>
              <div class="kv-row" style="padding:4px 0;">
                <span class="kv-k">Controles virtuais no host</span>
                <select class="select" id="sh-pads-bridge" style="width:200px;height:34px;">
                  <option value="auto" ${shareState.opts.pads === 'auto' ? 'selected' : ''}>Automático</option>
                  <option value="vigem" ${shareState.opts.pads === 'vigem' ? 'selected' : ''}>ViGEmBus</option>
                  <option value="viiper" ${shareState.opts.pads === 'viiper' ? 'selected' : ''}>VIIPER</option>
                </select>
              </div>
              <label class="switch-wrap" data-sh-csw="padBackground" style="font-size:13px;">
                <span class="switch ${shareState.client.padBackground ? 'on' : ''}"></span>
                <span>Mandar o controle com a janela em segundo plano</span>
              </label>
              <label class="switch-wrap" data-sh-csw="padKeys" style="font-size:13px;">
                <span class="switch ${shareState.client.padKeys ? 'on' : ''}"></span>
                <span>Usar o teclado como controle</span>
              </label>

              <div style="display:flex;gap:6px;flex-wrap:wrap;padding-top:4px;">
                <span class="badge ok">ViGEmBus · Pronto</span>
                <span class="badge cyan">VIIPER · Disponível</span>
                <span class="badge">HidHide · Aba Controles</span>
              </div>

              <div style="font-size:12px;color:var(--muted);line-height:1.45;padding-top:6px;border-top:1px solid var(--line);">
                No host, cada controle de quem assiste vira um controle de Xbox virtual pelo ViGEmBus ou VIIPER (o ViGEmBus e o HidHide ficam no cartão Drivers da aba Controles). Eles saem sozinhos quando o jogo da frente tem anti-cheat.<br><br>
                <strong>Teclado como controle:</strong> WASD = analógico esquerdo · Setas = direcional · J/K/U/I = A/B/X/Y · Q/E = LB/RB · Z/C = gatilhos · Enter = Start · Backspace = Back.
              </div>
            </div>

            <div class="card" style="display:flex;flex-direction:column;gap:12px;">
              <div class="card-head" style="margin-bottom:0;">
                <h2 class="card-title">Ligados agora</h2>
                <span class="badge ok">XInput</span>
              </div>

              <div>
                <div style="font-size:12px;font-weight:600;color:var(--muted);margin-bottom:6px;">Neste PC</div>
                <div style="display:flex;flex-direction:column;gap:6px;">
                  <div style="padding:9px 12px;border-radius:8px;background:var(--card2);border:1px solid var(--border);display:flex;justify-content:space-between;align-items:center;">
                    <span style="font-size:13px;font-weight:500;">Controle 1</span>
                    <span class="badge ok">bateria cheia</span>
                  </div>
                  <div style="padding:9px 12px;border-radius:8px;background:var(--card2);border:1px solid var(--border);display:flex;justify-content:space-between;align-items:center;">
                    <span style="font-size:13px;font-weight:500;">Controle 2</span>
                    <span class="badge">com fio</span>
                  </div>
                </div>
              </div>

              <div>
                <div style="font-size:12px;font-weight:600;color:var(--muted);margin-bottom:6px;">Virtuais de quem assiste a este PC</div>
                <div style="display:flex;flex-direction:column;gap:6px;">
                  <div style="padding:9px 12px;border-radius:8px;background:var(--card2);border:1px solid var(--border);display:flex;justify-content:space-between;align-items:center;">
                    <span style="font-size:13px;">Notebook da sala, controle 1</span>
                    <span class="badge cyan">jogador 3</span>
                  </div>
                  <div style="padding:9px 12px;border-radius:8px;background:var(--card2);border:1px solid var(--border);display:flex;justify-content:space-between;align-items:center;">
                    <span style="font-size:13px;">PC do escritório, controle 1</span>
                    <span class="badge">jogador 4 (parado)</span>
                  </div>
                </div>
              </div>
            </div>
          </div>
        `;
      }

      // --- TAB 6: ARQUIVOS P2P ---
      else if (shareState.tab === 6) {
        const f = shareState.files;
        const peer = f.peers.find((p) => p.id === f.selectedPeer) || f.peers[0];
        const isLocal = peer.id === 'local';
        const stBadge = f.inSession
          ? '<span class="badge ok"><span class="dot"></span>Conectado</span>'
          : f.active
          ? '<span class="badge ok"><span class="dot"></span>Online</span>'
          : '<span class="badge">Desligado</span>';

        bodyHtml = `
          <div class="card ${f.active ? 'active-cyan' : ''}" style="display:flex;flex-direction:column;gap:10px;padding:13px 16px;">
            <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;">
              <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
                ${stBadge}
                ${f.active && filesOnline > 0 ? `<span class="badge cyan">${filesOnline} PC(s)</span>` : ''}
                ${!f.inSession ? `<button class="btn sm ${!f.active ? 'primary' : ''}" id="sh-f-toggle">${f.active ? 'Desligar' : 'Ligar arquivos'}</button>` : ''}
              </div>
              <div style="display:flex;gap:8px;flex-wrap:wrap;">
                <button class="btn sm" id="sh-f-addf">+ Adicionar arquivo</button>
                <button class="btn sm" id="sh-f-addd">+ Adicionar pasta</button>
              </div>
            </div>
            <div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap;">
              <span style="font-size:12.5px;color:var(--text2);">Salvar em:</span>
              <div class="code-line" style="flex:1;padding:6px 10px;">${esc(f.dest)}</div>
              <button class="btn sm" id="sh-f-dest">Escolher…</button>
            </div>
            <label class="switch-wrap" id="sh-f-notify" style="font-size:12.5px;">
              <span class="switch ${f.notify ? 'on' : ''}"></span>
              <span>Avisar na tela quando alguém compartilhar um arquivo na sessão</span>
            </label>
          </div>

          <div class="master-detail" style="min-height:310px;">
            <div class="card pane-scroll" style="padding:12px;">
              <div class="card-head" style="margin-bottom:8px;">
                <h2 class="card-title" style="font-size:14px;">Computadores</h2>
              </div>
              <div class="pane-body">
                ${f.peers.map((p) => {
                  const sel = p.id === peer.id;
                  const dotCol = !p.allowed ? 'var(--warn)' : p.online ? 'var(--accent)' : 'var(--muted)';
                  const stateTxt = p.id === 'local'
                    ? (f.inSession ? 'Sessão de tela' : f.active ? 'Compartilhando' : 'Desligado')
                    : !p.allowed
                    ? 'Sem permissão de arquivos'
                    : p.online
                    ? (p.route || 'Online')
                    : 'Offline';
                  return `
                    <div class="list-item ${sel ? 'active' : ''}" data-sh-fpeer="${p.id}" style="flex-direction:column;align-items:stretch;gap:6px;background:${sel ? '' : 'var(--card2)'};border-color:${sel ? 'var(--accent-bd)' : 'var(--border)'};margin-bottom:6px;">
                      <div style="display:flex;align-items:center;justify-content:space-between;gap:6px;">
                        <span style="font-weight:600;font-size:13px;color:${p.online ? 'var(--text)' : 'var(--muted)'};">${esc(p.name)}</span>
                        ${p.id === 'local' || p.online || p.items.length ? `<span style="font-size:11px;color:var(--muted);">${p.items.length} ${p.items.length === 1 ? 'item' : 'itens'}</span>` : ''}
                      </div>
                      <div style="display:flex;align-items:center;gap:6px;font-size:11.5px;color:var(--text2);">
                        <i style="width:6px;height:6px;border-radius:50%;background:${dotCol};display:inline-block;"></i>
                        <span>${esc(p.role)} · ${esc(stateTxt)}</span>
                      </div>
                      ${!p.allowed && p.id !== 'local' ? `<button class="btn sm" data-sh-fallow="${p.id}" style="width:100%;height:26px;font-size:12px;">Permitir arquivos</button>` : ''}
                    </div>
                  `;
                }).join('')}
              </div>
            </div>

            <div style="display:flex;flex-direction:column;gap:12px;min-height:0;">
              <div class="card pane-scroll" style="flex:1;min-height:150px;padding:12px 14px;">
                <div class="card-head" style="margin-bottom:8px;">
                  <h2 class="card-title" style="font-size:14px;">Arquivos de: ${esc(peer.name)}</h2>
                </div>
                <div class="pane-body" style="display:flex;flex-direction:column;gap:6px;">
                  ${peer.items.length === 0
                    ? `<div style="font-size:12.5px;color:var(--muted);padding:6px 0;">${!peer.allowed ? 'Este computador ainda não tem permissão para compartilhar arquivos.' : !peer.online ? 'Este computador está offline no momento.' : 'Nenhum arquivo ou pasta compartilhado.'}</div>`
                    : peer.items.map((it) => `
                        <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;padding:8px 10px;border-radius:8px;background:var(--card2);border:1px solid var(--border);">
                          <div style="display:flex;align-items:center;gap:10px;min-width:0;">
                            <span class="badge ${it.isDir ? 'cyan' : ''}">${it.isDir ? 'Pasta' : 'Arquivo'}</span>
                            <div style="min-width:0;">
                              <div style="font-size:13px;font-weight:600;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(it.name)}</div>
                              <div style="font-size:11.5px;color:var(--muted);">${esc(it.size)}${it.isDir ? ` · ${it.files} arquivos` : ''}</div>
                            </div>
                          </div>
                          ${isLocal
                            ? `<button class="btn sm" data-sh-frm="${it.id}">Remover</button>`
                            : `<button class="btn sm primary" data-sh-fdl="${it.id}" ${!(peer.online && peer.allowed) ? 'disabled' : ''}>Baixar</button>`}
                        </div>
                      `).join('')}
                </div>
              </div>

              <div class="card pane-scroll" style="flex:1;min-height:145px;padding:12px 14px;">
                <div class="card-head" style="margin-bottom:8px;">
                  <h2 class="card-title" style="font-size:14px;">Transferências</h2>
                  <button class="btn sm" id="sh-f-open">Abrir pasta</button>
                </div>
                <div class="pane-body" style="display:flex;flex-direction:column;gap:7px;">
                  ${f.transfers.map((t) => {
                    const activeTx = t.state === 'running';
                    const fillCls = t.state === 'done' ? 'ok' : t.state === 'failed' ? 'warn' : '';
                    return `
                      <div style="padding:8px 10px;border-radius:8px;background:var(--card2);border:1px solid var(--border);display:flex;flex-direction:column;gap:5px;">
                        <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;">
                          <span style="font-size:13px;font-weight:600;">${t.upload ? '↑' : '↓'} ${esc(t.name)}</span>
                          ${activeTx
                            ? `<button class="btn sm" data-sh-fcancel="${t.id}" style="height:24px;">Cancelar</button>`
                            : `<span style="font-size:12px;font-weight:600;color:${t.state === 'done' ? 'var(--accent)' : 'var(--muted)'};">${t.state === 'done' ? 'Concluído' : 'Cancelado'}</span>`}
                        </div>
                        <div style="font-size:11.5px;color:var(--text2);">
                          ${t.state === 'done' ? `100% · ${t.total}` : t.state === 'canceled' ? `${t.done} / ${t.total}` : `${t.pct}% · ${t.done} / ${t.total} · ${t.rate}`}
                        </div>
                        <div class="bar-track" style="height:5px;">
                          <div class="bar-fill ${fillCls}" style="width:${t.pct}%;"></div>
                        </div>
                      </div>
                    `;
                  }).join('')}
                </div>
              </div>
            </div>
          </div>
        `;
      }

      // --- TAB 7: CONECTADOS ---
      else if (shareState.tab === 7) {
        bodyHtml = `
          <div class="card active-ok" style="display:flex;flex-direction:column;gap:12px;">
            <div class="card-head" style="margin-bottom:0;">
              <h2 class="card-title">Conectados agora</h2>
              <span class="badge ok"><span class="dot"></span>Conectado (${presentCount})</span>
            </div>
            <div style="display:flex;flex-direction:column;gap:8px;">
              ${shareState.room.map((p, idx) => {
                const presetIdx = SHARE_PRESETS.findIndex((q) => q.bits === p.perms);
                return `
                  <div style="display:flex;align-items:center;justify-content:space-between;gap:12px;padding:11px 14px;border-radius:10px;background:var(--card2);border:1px solid var(--border);flex-wrap:wrap;">
                    <div style="min-width:180px;flex:1;">
                      <div style="font-size:14px;font-weight:600;">${esc(p.name)}</div>
                      <div style="font-size:12px;color:var(--muted);margin-top:2px;">${esc(p.route)}</div>
                    </div>
                    <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
                      <select class="select" data-sh-rperm="${idx}" style="width:230px;height:34px;font-size:12.5px;">
                        ${SHARE_PRESETS.map((pr, pi) => `<option value="${pr.bits}" ${presetIdx === pi ? 'selected' : ''}>${esc(pr.label)}</option>`).join('')}
                        ${presetIdx === -1 ? '<option value="-1" selected>Personalizado</option>' : ''}
                      </select>
                      <button class="btn sm" data-sh-kick="${idx}" style="height:34px;">Desconectar</button>
                      <button class="btn sm danger" data-sh-ban="${idx}" style="height:34px;">Banir</button>
                    </div>
                  </div>
                `;
              }).join('')}
            </div>
            <div style="font-size:12px;color:var(--muted);line-height:1.45;">
              O acesso muda na hora e fica salvo para as próximas conexões. Desconectar derruba só esta conexão: o aparelho continua pareado. Banir derruba e esquece o aparelho, que só volta com um convite novo.
            </div>
          </div>
        `;
      }

      const inviteModal = shareState.invitePopup
        ? `
          <div class="modal-backdrop" id="sh-inv-backdrop" style="align-items:center;padding-top:0;">
            <div class="palette-modal" style="width:520px;padding:22px 24px;display:flex;flex-direction:column;gap:12px;">
              <div style="display:flex;align-items:center;justify-content:space-between;">
                <h3 style="margin:0;font-size:17px;font-weight:600;">Convite criado</h3>
                <span class="badge ${shareState.inviteRevoked ? 'warn' : 'ok'}">${shareState.inviteRevoked ? 'Revogado' : `Vence em ${shareState.inviteLeft}`}</span>
              </div>
              <div style="text-align:center;font-size:36px;font-weight:700;letter-spacing:0.08em;color:${shareState.inviteRevoked ? 'var(--muted)' : 'var(--accent)'};padding:10px 0;background:var(--bg);border:1px solid var(--border);border-radius:10px;">
                ${esc(shareState.inviteCode)}
              </div>
              <div style="text-align:center;font-size:12.5px;color:${shareState.inviteRevoked ? 'var(--warn)' : 'var(--accent)'};">
                ${shareState.inviteRevoked ? 'Revogado: o código não vale mais.' : `Pronto. Vale uma vez e vence em ${shareState.inviteLeft}.`}
              </div>
              <div style="font-size:12.5px;color:var(--text2);line-height:1.45;">
                No outro PC, digite o código em Parear com outro PC, ou mande o link: ele abre o Prisma e pareia depois de perguntar.
              </div>
              <div class="grid-3" style="gap:8px;">
                <button class="btn sm" id="sh-m-code" style="height:36px;" ${shareState.inviteRevoked ? 'disabled' : ''}>Copiar código</button>
                <button class="btn sm" id="sh-m-link" style="height:36px;" ${shareState.inviteRevoked ? 'disabled' : ''}>Copiar link</button>
                <button class="btn sm primary" id="sh-m-share" style="height:36px;" ${shareState.inviteRevoked ? 'disabled' : ''}>Compartilhar</button>
              </div>
              <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;padding-top:6px;border-top:1px solid var(--line);">
                <button class="btn sm" id="sh-m-long" style="height:34px;" ${shareState.inviteRevoked ? 'disabled' : ''}>Copiar convite longo</button>
                <div style="display:flex;gap:8px;">
                  <button class="btn sm danger" id="sh-m-revoke" style="height:34px;" ${shareState.inviteRevoked ? 'disabled' : ''}>Revogar</button>
                  <button class="btn sm" id="sh-m-close" style="height:34px;">Fechar</button>
                </div>
              </div>
            </div>
          </div>
        `
        : '';

      return `
        <div class="page-head">
          <div>
            <div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap;">
              <h1 class="page-title">Compartilhar tela</h1>
              <span class="badge warn">Em teste</span>
              ${presentCount > 0 ? `<span class="badge ok"><span class="dot"></span>${presentCount} na sala</span>` : ''}
            </div>
            <p class="page-sub">Acesso remoto e co-op pela internet, sem conta. Em teste.</p>
          </div>
          <div class="head-actions">
            <span class="badge">«${esc(shareState.opts.name || 'Desktop-Casa')}»</span>
            <button class="btn primary" id="sh-head-invite">Criar convite</button>
          </div>
        </div>

        <div class="tabs" style="width:100%;">
          ${SHARE_TABS.map((name, i) => {
            const extra = i === 6 && filesBadge > 0 ? ` <span class="badge cyan" style="height:18px;padding:0 6px;font-size:10.5px;">${filesBadge}</span>` : '';
            return `<button class="tab-btn ${shareState.tab === i ? 'active' : ''}" data-sh-tab="${i}">${esc(name)}${extra}</button>`;
          }).join('')}
          ${presentCount > 0 ? `
            <button class="tab-btn ${shareState.tab === 7 ? 'active' : ''}" data-sh-tab="7">
              <span style="width:6px;height:6px;border-radius:50%;background:var(--ok);display:inline-block;"></span>
              Conectados (${presentCount})
            </button>
          ` : ''}
        </div>

        ${bodyHtml}
        ${inviteModal}
      `;
    },
    bind(el, ctx) {
      el.querySelectorAll('[data-sh-tab]').forEach((b) =>
        b.addEventListener('click', () => {
          shareState.tab = +b.dataset.shTab;
          ctx.rerender();
        })
      );
      const openInvite = () => {
        shareState.inviteRevoked = false;
        shareState.invitePopup = true;
        ctx.rerender();
      };
      el.querySelector('#sh-head-invite')?.addEventListener('click', openInvite);
      el.querySelector('#sh-create-invite')?.addEventListener('click', openInvite);
      el.querySelector('#sh-show-invite')?.addEventListener('click', () => {
        shareState.invitePopup = true;
        ctx.rerender();
      });

      // Modal convite
      const closeInv = () => { shareState.invitePopup = false; ctx.rerender(); };
      el.querySelector('#sh-m-close')?.addEventListener('click', closeInv);
      el.querySelector('#sh-inv-backdrop')?.addEventListener('click', (e) => { if (e.target.id === 'sh-inv-backdrop') closeInv(); });
      el.querySelector('#sh-m-code')?.addEventListener('click', () => ctx.toast(`Código ${shareState.inviteCode} copiado. Vale uma vez e vence em ${shareState.inviteLeft}.`));
      el.querySelector('#sh-m-link')?.addEventListener('click', () => ctx.toast('Link do convite copiado.'));
      el.querySelector('#sh-m-share')?.addEventListener('click', () => ctx.toast('Abre a janela Compartilhar do Windows'));
      el.querySelector('#sh-m-long')?.addEventListener('click', () => ctx.toast('Convite longo copiado.'));
      el.querySelector('#sh-m-revoke')?.addEventListener('click', () => {
        shareState.inviteRevoked = true;
        ctx.toast('Convite revogado: o código não vale mais.');
        ctx.rerender();
      });

      // Desligar microfone do host
      el.querySelectorAll('[data-sh-micoff]').forEach((b) =>
        b.addEventListener('click', () => {
          shareState.opts.soundIn = '';
          Object.values(shareState.viewerOverrides).forEach((v) => { v.soundIn = ''; });
          ctx.toast('Microfone do host desligado');
          ctx.rerender();
        })
      );

      // Tab 0
      el.querySelector('#sh-src')?.addEventListener('change', (e) => { shareState.opts.window = e.target.value; ctx.rerender(); });
      el.querySelector('#sh-inv-perms')?.addEventListener('change', (e) => { shareState.opts.invitePerms = +e.target.value; ctx.rerender(); });
      el.querySelector('#sh-inv-min')?.addEventListener('change', (e) => { shareState.opts.inviteMin = +e.target.value; ctx.rerender(); });
      el.querySelector('#sh-start-host')?.addEventListener('click', () => { shareState.hosting = true; ctx.toast('Compartilhamento ligado'); ctx.rerender(); });
      el.querySelector('#sh-stop-host')?.addEventListener('click', () => { shareState.hosting = false; ctx.toast('Compartilhamento parado (HDR restaurado)'); ctx.rerender(); });
      el.querySelector('#sh-toggle-srv')?.addEventListener('click', () => {
        shareState.service = !shareState.service;
        ctx.toast(shareState.service ? 'Serviço do Windows instalado' : 'Serviço do Windows removido');
        ctx.rerender();
      });
      el.querySelector('#sh-pair-input')?.addEventListener('input', (e) => { shareState.pairInput = e.target.value; });
      el.querySelector('#sh-paste')?.addEventListener('click', () => { shareState.pairInput = 'M4P9-ZX2K'; ctx.rerender(); });
      el.querySelector('#sh-pair-go')?.addEventListener('click', () => {
        const t = shareState.pairInput.trim();
        if (!t) return ctx.toast('Isso não parece um código do Prisma');
        shareState.pairInput = '';
        ctx.toast(`Pareamento iniciado com ${t} — confira os 6 dígitos nos dois PCs`);
        ctx.rerender();
      });
      el.querySelectorAll('[data-sh-dtab]').forEach((b) =>
        b.addEventListener('click', () => {
          shareState.devTab = +b.dataset.shDtab;
          shareState.renamingId = null;
          ctx.rerender();
        })
      );
      el.querySelector('#sh-rn-input')?.addEventListener('input', (e) => { shareState.renamingVal = e.target.value; });
      el.querySelectorAll('[data-sh-rn]').forEach((b) =>
        b.addEventListener('click', () => {
          const id = b.dataset.shRn;
          const d = shareState.devices.find((x) => x.id === id);
          if (!d) return;
          if (shareState.renamingId === id) {
            d.alias = shareState.renamingVal.trim();
            shareState.renamingId = null;
          } else {
            shareState.renamingId = id;
            shareState.renamingVal = d.alias || d.name;
          }
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-sh-forget]').forEach((b) =>
        b.addEventListener('click', () => {
          const id = b.dataset.shForget;
          shareState.devices = shareState.devices.filter((d) => d.id !== id);
          shareState.room = shareState.room.filter((r) => r.key !== id);
          ctx.toast('Aparelho esquecido');
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-sh-watch]').forEach((b) =>
        b.addEventListener('click', () => {
          shareState.watching = b.dataset.shWatch;
          ctx.toast(`Conectando para assistir «${shareState.watching}»`);
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-sh-wake]').forEach((b) =>
        b.addEventListener('click', () => ctx.toast('Pacote Wake on LAN enviado pela rede local'))
      );
      el.querySelectorAll('[data-sh-kvm]').forEach((b) =>
        b.addEventListener('click', () => {
          const id = b.dataset.shKvm;
          if (shareState.kvmOn.includes(id)) shareState.kvmOn = shareState.kvmOn.filter((x) => x !== id);
          else shareState.kvmOn.push(id);
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-sh-ear]').forEach((b) =>
        b.addEventListener('click', () => {
          const id = b.dataset.shEar;
          shareState.earOn = shareState.earOn === id ? null : id;
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-sh-perm]').forEach((n) =>
        n.addEventListener('click', () => {
          const [id, bit] = n.dataset.shPerm.split(',');
          const d = shareState.devices.find((x) => x.id === id);
          if (!d) return;
          d.perms ^= Number(bit);
          const rm = shareState.room.find((r) => r.key === id);
          if (rm) rm.perms = d.perms;
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-sh-ask]').forEach((n) =>
        n.addEventListener('click', () => {
          const d = shareState.devices.find((x) => x.id === n.dataset.shAsk);
          if (d) { d.ask = !d.ask; ctx.rerender(); }
        })
      );

      // Tab 1 (Host)
      el.querySelector('#sh-host-for')?.addEventListener('change', (e) => { shareState.hostFor = e.target.value; ctx.rerender(); });
      el.querySelector('#sh-host-own')?.addEventListener('click', () => {
        const o = shareCurrentHostObj();
        o.own = !o.own;
        ctx.rerender();
      });
      el.querySelector('#sh-host-name')?.addEventListener('input', (e) => { shareState.opts.name = e.target.value; });
      el.querySelectorAll('[data-sh-hsel]').forEach((sel) =>
        sel.addEventListener('change', (e) => {
          const k = sel.dataset.shHsel;
          const o = shareCurrentHostObj();
          if (shareState.hostFor) o.own = true;
          o[k] = ['monitor', 'res', 'fps', 'priority', 'mbps'].includes(k) ? +e.target.value : e.target.value;
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-sh-hsw]').forEach((n) =>
        n.addEventListener('click', () => {
          const k = n.dataset.shHsw;
          const o = shareCurrentHostObj();
          if (shareState.hostFor) o.own = true;
          o[k] = !o[k];
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-sh-gsw]').forEach((n) =>
        n.addEventListener('click', () => {
          const k = n.dataset.shGsw;
          shareState.opts[k] = !shareState.opts[k];
          ctx.rerender();
        })
      );
      el.querySelector('#sh-guests-m')?.addEventListener('click', () => { shareState.opts.guests = Math.max(1, shareState.opts.guests - 1); ctx.rerender(); });
      el.querySelector('#sh-guests-p')?.addEventListener('click', () => { shareState.opts.guests = Math.min(4, shareState.opts.guests + 1); ctx.rerender(); });
      el.querySelector('#sh-pad-mode')?.addEventListener('change', (e) => { shareState.opts.padMode = e.target.value; ctx.rerender(); });

      // Tab 2 (Cliente) & Controles switches
      el.querySelectorAll('[data-sh-csw]').forEach((n) =>
        n.addEventListener('click', () => {
          const k = n.dataset.shCsw;
          shareState.client[k] = !shareState.client[k];
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-sh-csel]').forEach((sel) =>
        sel.addEventListener('change', (e) => {
          const k = sel.dataset.shCsel;
          if (k === 'constant') shareState.client.constant = e.target.value === '1';
          else if (k === 'gpu') shareState.client.gpu = e.target.value;
          else shareState.client[k] = +e.target.value;
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-sh-scr]').forEach((sel) =>
        sel.addEventListener('change', (e) => {
          const idx = +sel.dataset.shScr;
          const pick = e.target.value;
          const old = shareState.client.screens[idx];
          shareState.client.screens[idx] = pick;
          if (pick) {
            shareState.client.screens.forEach((v, j) => {
              if (j !== idx && v === pick) shareState.client.screens[j] = old;
            });
          }
          if (!shareState.client.screens.includes('eu')) shareState.client.screens[idx] = 'eu';
          ctx.rerender();
        })
      );

      // Tab 3 (Rede)
      el.querySelector('#sh-port-input')?.addEventListener('input', (e) => {
        shareState.opts.port = e.target.value.replace(/\D/g, '').slice(0, 5);
        ctx.rerenderKeepFocus('#sh-port-input');
      });
      el.querySelector('#sh-upnp-sw')?.addEventListener('click', () => { shareState.opts.upnp = !shareState.opts.upnp; ctx.rerender(); });
      el.querySelector('#sh-net-for')?.addEventListener('change', (e) => { shareState.netFor = e.target.value; ctx.rerender(); });
      el.querySelectorAll('[data-sh-net]').forEach((n) =>
        n.addEventListener('click', () => {
          const k = n.dataset.shNet;
          if (!shareState.netDeny[shareState.netFor]) shareState.netDeny[shareState.netFor] = [];
          const arr = shareState.netDeny[shareState.netFor];
          const i = arr.indexOf(k);
          if (i >= 0) arr.splice(i, 1);
          else arr.push(k);
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-sh-drv]').forEach((b) =>
        b.addEventListener('click', () => {
          const [drv, act] = b.dataset.shDrv.split(',');
          const prop = drv === 'vdd' ? 'vddStage' : 'vbcStage';
          if (act === 'install') { shareState[prop] = 'ready'; ctx.toast(`${drv === 'vdd' ? 'Tela virtual' : 'VB-CABLE'} instalado com sucesso`); }
          else if (act === 'remove') { shareState[prop] = 'absent'; ctx.toast(`${drv === 'vdd' ? 'Tela virtual' : 'VB-CABLE'} removido`); }
          else ctx.toast('Estado do driver verificado');
          ctx.rerender();
        })
      );

      // Tab 4 (Atalhos)
      el.querySelectorAll('[data-sh-hk]').forEach((b) =>
        b.addEventListener('click', () => {
          const id = b.dataset.shHk;
          shareState.recordingKey = shareState.recordingKey === id ? null : id;
          ctx.rerender();
        })
      );

      // Tab 5 (Controles)
      el.querySelector('#sh-pads-bridge')?.addEventListener('change', (e) => { shareState.opts.pads = e.target.value; ctx.rerender(); });

      // Tab 6 (Arquivos)
      el.querySelector('#sh-f-toggle')?.addEventListener('click', () => { shareState.files.active = !shareState.files.active; ctx.rerender(); });
      el.querySelector('#sh-f-addf')?.addEventListener('click', () => {
        shareState.files.peers[0].items.push({ id: Date.now(), name: 'preset_crt_custom.slangp', isDir: false, size: '18,4 KB', files: 1 });
        ctx.toast('Adicionado ao compartilhamento de arquivos');
        ctx.rerender();
      });
      el.querySelector('#sh-f-addd')?.addEventListener('click', () => {
        shareState.files.peers[0].items.push({ id: Date.now(), name: 'Capturas-HDR', isDir: true, size: '412 MB', files: 19 });
        ctx.toast('Pasta adicionada ao compartilhamento');
        ctx.rerender();
      });
      el.querySelector('#sh-f-dest')?.addEventListener('click', () => ctx.toast('Abre diálogo para escolher pasta de destino'));
      el.querySelector('#sh-f-open')?.addEventListener('click', () => ctx.toast('Abre ' + shareState.files.dest));
      el.querySelector('#sh-f-notify')?.addEventListener('click', () => { shareState.files.notify = !shareState.files.notify; ctx.rerender(); });
      el.querySelectorAll('[data-sh-fpeer]').forEach((n) =>
        n.addEventListener('click', (e) => {
          if (e.target.closest('[data-sh-fallow]')) return;
          shareState.files.selectedPeer = n.dataset.shFpeer;
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-sh-fallow]').forEach((b) =>
        b.addEventListener('click', () => {
          const p = shareState.files.peers.find((x) => x.id === b.dataset.shFallow);
          if (p) { p.allowed = true; ctx.toast('Permissão de arquivos liberada'); ctx.rerender(); }
        })
      );
      el.querySelectorAll('[data-sh-frm]').forEach((b) =>
        b.addEventListener('click', () => {
          const id = +b.dataset.shFrm;
          shareState.files.peers[0].items = shareState.files.peers[0].items.filter((i) => i.id !== id);
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-sh-fdl]').forEach((b) =>
        b.addEventListener('click', () => {
          const id = +b.dataset.shFdl;
          const peer = shareState.files.peers.find((p) => p.id === shareState.files.selectedPeer);
          const item = peer?.items.find((i) => i.id === id);
          if (item) {
            shareState.files.transfers.unshift({ id: Date.now(), name: item.name, upload: false, state: 'running', pct: 12, done: '4,8 KB', total: item.size, rate: '38,2 MB/s' });
            ctx.toast(`Baixando ${item.name}`);
            ctx.rerender();
          }
        })
      );
      el.querySelectorAll('[data-sh-fcancel]').forEach((b) =>
        b.addEventListener('click', () => {
          const t = shareState.files.transfers.find((x) => x.id === +b.dataset.shFcancel);
          if (t) { t.state = 'canceled'; t.rate = ''; ctx.rerender(); }
        })
      );

      // Tab 7 (Conectados)
      el.querySelectorAll('[data-sh-rperm]').forEach((sel) =>
        sel.addEventListener('change', (e) => {
          const idx = +sel.dataset.shRperm;
          const v = +e.target.value;
          if (v >= 0 && shareState.room[idx]) {
            shareState.room[idx].perms = v;
            const d = shareState.devices.find((x) => x.id === shareState.room[idx].key);
            if (d) d.perms = v;
            ctx.toast('Acesso atualizado na hora');
            ctx.rerender();
          }
        })
      );
      el.querySelectorAll('[data-sh-kick]').forEach((b) =>
        b.addEventListener('click', () => {
          const [p] = shareState.room.splice(+b.dataset.shKick, 1);
          ctx.toast(p ? `${p.name} desconectado` : 'Desconectado');
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-sh-ban]').forEach((b) =>
        b.addEventListener('click', () => {
          const [p] = shareState.room.splice(+b.dataset.shBan, 1);
          if (p) shareState.devices = shareState.devices.filter((d) => d.id !== p.key);
          ctx.toast(p ? `${p.name} banido e removido dos pareados` : 'Banido');
          ctx.rerender();
        })
      );
    },
  };

  // ==================== 8. SHADERS ====================
  const SHD_INPUTS = [
    ['auto', 'Automática'],
    ['full', 'Original'],
    ['240', '240 linhas'],
    ['480', '480 linhas'],
    ['720', '720 linhas'],
    ['d2', '÷2'],
    ['d3', '÷3'],
    ['d4', '÷4'],
  ];

  const SHD_LIB_CATALOG = {
    'Meus presets': ['crt-oled-favorito.slangp', 'pixelart-nitido.slangp'],
    crt: ['crt-lottes.slangp', 'crt-royale.slangp', 'crt-guest-advanced.slangp', 'crt-easymode.slangp', 'crt-geom.slangp'],
    ntsc: ['ntsc-adaptive.slangp', 'ntsc-256px-svideo.slangp', 'ntsc-320px-composite.slangp'],
    sharpen: ['adaptive-sharpen.slang', 'cas-sharpen.slangp', 'fast-sharpen.slangp'],
    handheld: ['lcd3x.slangp', 'gba-color.slangp', 'dot.slangp'],
    vhs: ['vhs.slangp', 'vhs-pro.slangp'],
  };

  const SHD_PASS_PARAMS = {
    'crt-lottes.slangp': [
      { name: 'hardScan', desc: 'Intensidade das scanlines', min: -20, max: 0, step: 1, def: -8 },
      { name: 'hardPix', desc: 'Nitidez horizontal dos pixels', min: -4, max: 0, step: 0.5, def: -3 },
      { name: 'warpX', desc: 'Curvatura horizontal', min: 0, max: 0.125, step: 0.005, def: 0.031 },
      { name: 'warpY', desc: 'Curvatura vertical', min: 0, max: 0.125, step: 0.005, def: 0.041 },
      { name: 'maskDark', desc: 'Máscara de sombra (escuro)', min: 0, max: 2, step: 0.1, def: 0.5 },
      { name: 'maskLight', desc: 'Máscara de sombra (claro)', min: 0, max: 2, step: 0.1, def: 1.5 },
      { name: 'brightBoost', desc: 'Ganho de brilho', min: 0.5, max: 2, step: 0.05, def: 1.0 },
    ],
    'adaptive-sharpen.slang': [
      { name: 'CURVE_HEIGHT', desc: 'Força da nitidez adaptativa', min: 0.1, max: 2.0, step: 0.05, def: 1.0 },
      { name: 'L_COMPR_LOW', desc: 'Compressão de áreas escuras', min: 0.0, max: 0.5, step: 0.02, def: 0.16 },
      { name: 'L_COMPR_HIGH', desc: 'Compressão de áreas claras', min: 0.0, max: 0.5, step: 0.02, def: 0.33 },
    ],
    'crt-guest-advanced.slangp': [
      { name: 'glow', desc: 'Brilho difuso (halation)', min: -2.0, max: 2.0, step: 0.05, def: 0.08 },
      { name: 'shadowMask', desc: 'Tipo de máscara CRT', min: -1, max: 12, step: 1, def: 6 },
      { name: 'maskstr', desc: 'Força da máscara', min: 0, max: 1, step: 0.05, def: 0.35 },
      { name: 'scanline1', desc: 'Perfil da scanline', min: -5, max: 15, step: 1, def: 6 },
    ],
    'ntsc-adaptive.slangp': [
      { name: 'quality', desc: 'Sinal NTSC (0 composto · 1 S-Video)', min: 0, max: 1, step: 1, def: 0 },
      { name: 'fringing', desc: 'Franjas de cor NTSC', min: 0, max: 2, step: 0.1, def: 1.0 },
      { name: 'artifacting', desc: 'Artefatos de croma', min: 0, max: 2, step: 0.1, def: 1.0 },
    ],
  };

  function shdParamsFor(file) {
    return SHD_PASS_PARAMS[file] || [
      { name: 'intensity', desc: 'Intensidade do filtro', min: 0, max: 1, step: 0.05, def: 0.5 },
      { name: 'gamma', desc: 'Correção de gama', min: 1.0, max: 2.6, step: 0.1, def: 2.2 },
    ];
  }

  function shdInitialProfiles() {
    return [
      {
        id: 'cv',
        ico: 'CV',
        name: "Castlevania Belmont's Curse",
        exe: "Castlevania Belmont's Curse.exe",
        api: 'DX11',
        on: true,
        running: true,
        antiCheat: false,
        inject: true,
        input: 'auto',
        record: true,
        fsAuto: true,
        fallback: '',
        passes: [
          { name: 'crt-lottes', rel: 'crt\\crt-lottes.slangp', file: 'crt-lottes.slangp', on: true },
          { name: 'adaptive-sharpen', rel: 'sharpen\\adaptive-sharpen.slang', file: 'adaptive-sharpen.slang', on: true },
        ],
        params: { hardScan: -11, brightBoost: 1.2 },
      },
      {
        id: 'ct',
        ico: 'CT',
        name: 'Chrono Trigger',
        exe: 'Chrono Trigger.exe',
        api: 'DX9',
        on: true,
        running: false,
        antiCheat: false,
        inject: false,
        input: '240',
        record: false,
        fsAuto: false,
        fallback: '',
        passes: [
          { name: 'crt-guest-advanced', rel: 'crt\\crt-guest-advanced.slangp', file: 'crt-guest-advanced.slangp', on: true },
          { name: 'ntsc-adaptive', rel: 'ntsc\\ntsc-adaptive.slangp', file: 'ntsc-adaptive.slangp', on: false },
        ],
        params: { glow: 0.25 },
      },
      {
        id: 'bof4',
        ico: 'B4',
        name: 'Breath of Fire IV',
        exe: 'bof4_recomp.exe',
        api: 'Vulkan',
        on: true,
        running: false,
        antiCheat: false,
        inject: true,
        input: '240',
        record: true,
        fsAuto: true,
        fallback: '',
        passes: [
          { name: 'crt-royale', rel: 'crt\\crt-royale.slangp', file: 'crt-royale.slangp', on: true },
          { name: 'ntsc-adaptive', rel: 'ntsc\\ntsc-adaptive.slangp', file: 'ntsc-adaptive.slangp', on: true },
        ],
        params: {},
      },
      {
        id: 'hk',
        ico: 'HK',
        name: 'Hollow Knight: Silksong',
        exe: 'Silksong.exe',
        api: 'DX11',
        on: true,
        running: false,
        antiCheat: false,
        inject: true,
        input: 'full',
        record: true,
        fsAuto: true,
        fallback: '',
        passes: [
          { name: 'adaptive-sharpen', rel: 'sharpen\\adaptive-sharpen.slang', file: 'adaptive-sharpen.slang', on: true },
        ],
        params: { CURVE_HEIGHT: 1.25 },
      },
      {
        id: 'ff6',
        ico: 'FF',
        name: 'Final Fantasy VI Pixel Remaster',
        exe: 'FINAL FANTASY VI.exe',
        api: 'DX11',
        on: true,
        running: false,
        antiCheat: false,
        inject: true,
        input: '240',
        record: true,
        fsAuto: true,
        fallback: '',
        passes: [
          { name: 'crt-easymode', rel: 'crt\\crt-easymode.slangp', file: 'crt-easymode.slangp', on: true },
        ],
        params: {},
      },
      {
        id: 'sos',
        ico: 'SS',
        name: 'Sea of Stars',
        exe: 'SeaOfStars.exe',
        api: 'DX11',
        on: true,
        running: false,
        antiCheat: false,
        inject: false,
        input: '480',
        record: false,
        fsAuto: true,
        fallback: '',
        passes: [
          { name: 'crt-geom', rel: 'crt\\crt-geom.slangp', file: 'crt-geom.slangp', on: true },
        ],
        params: {},
      },
      {
        id: 're2',
        ico: 'R2',
        name: 'Resident Evil 2 (1998)',
        exe: 'bio2.exe',
        api: 'DX9',
        on: true,
        running: false,
        antiCheat: false,
        inject: false,
        input: '240',
        record: true,
        fsAuto: true,
        fallback: '',
        passes: [
          { name: 'crt-lottes', rel: 'crt\\crt-lottes.slangp', file: 'crt-lottes.slangp', on: true },
          { name: 'vhs', rel: 'vhs\\vhs.slangp', file: 'vhs.slangp', on: true },
        ],
        params: {},
      },
      {
        id: 'sh',
        ico: 'SH',
        name: 'Shadow Hearts',
        exe: 'shadowhearts_recomp.exe',
        api: 'DX12',
        on: false,
        running: false,
        antiCheat: false,
        inject: true,
        input: '480',
        record: true,
        fsAuto: true,
        fallback: '',
        passes: [
          { name: 'crt-guest-advanced', rel: 'crt\\crt-guest-advanced.slangp', file: 'crt-guest-advanced.slangp', on: true },
        ],
        params: {},
      },
      {
        id: 'sh2',
        ico: 'S2',
        name: 'Silent Hill 2',
        exe: 'SHProto-Win64-Shipping.exe',
        api: 'DX12',
        on: false,
        running: false,
        antiCheat: false,
        inject: false,
        input: 'auto',
        record: true,
        fsAuto: true,
        fallback: '',
        passes: [],
        params: {},
      },
      {
        id: 'val',
        ico: 'VL',
        name: 'VALORANT',
        exe: 'VALORANT-Win64-Shipping.exe',
        api: 'DX11',
        on: false,
        running: false,
        antiCheat: true,
        inject: false,
        input: 'full',
        record: false,
        fsAuto: true,
        fallback: '',
        passes: [
          { name: 'adaptive-sharpen', rel: 'sharpen\\adaptive-sharpen.slang', file: 'adaptive-sharpen.slang', on: true },
        ],
        params: {},
      },
    ];
  }

  const shdState = {
    tab: 0, // 0 = Perfis de jogos, 1 = Editor, 2 = Biblioteca & Atalhos
    gameQuery: '',
    gameFilter: 'all', // 'all' | 'on' | 'inject' | 'overlay' | 'ac'
    emptyMode: false,
    profiles: shdInitialProfiles(),
    sel: 0,
    passIdx: 0,
    dirty: true,
    paramQuery: '',
    onlyChanged: false,
    libInstalled: true,
    libDownloading: false,
    libProgress: 65,
    libCount: 1428,
    libPath: 'C:\\Users\\Jael\\AppData\\Roaming\\Prisma\\shaders\\lib',
    injReady: true,
    injDownloading: false,
    hdrMonitor: false,
    hkConflict: false,
    testMenuOpen: false,
    namingPreset: false,
    presetNameVal: 'Castlevania-CRT',
    browseOpen: false,
    browseReplace: true,
    browseDir: 'crt',
    browseQuery: '',
    browseFile: 'crt-lottes.slangp',
    recordingHk: -1,
    hotkeys: ['Ctrl+Alt+H', 'Ctrl+Alt+M', 'Ctrl+Alt+D', 'Ctrl+Alt+C'],
  };

  const SHD_KEY_NAMES = ['Liga / desliga', 'Menu no jogo', 'Próximo perfil', 'Comparar (segurar)'];

  const screenShaders = {
    id: 'shaders',
    navPage: 'Shaders',
    label: '8. Shaders',
    rustFile: 'src/pages/shaders.rs',
    states: [
      {
        id: 'profiles-list',
        label: 'Perfis de jogos (com busca)',
        apply: () => {
          shdState.tab = 0;
          shdState.emptyMode = false;
          shdState.gameQuery = '';
          shdState.gameFilter = 'all';
          shdState.sel = 0;
          shdState.libInstalled = true;
          shdState.libDownloading = false;
          shdState.injReady = true;
          shdState.browseOpen = false;
          shdState.testMenuOpen = false;
        },
      },
      {
        id: 'editor-live',
        label: 'Editor · Cadeia & Parâmetros',
        apply: () => {
          shdState.tab = 1;
          shdState.emptyMode = false;
          shdState.sel = 0;
          shdState.passIdx = 0;
          shdState.libInstalled = true;
          shdState.libDownloading = false;
          shdState.injReady = true;
          shdState.hdrMonitor = false;
          shdState.browseOpen = false;
          shdState.testMenuOpen = false;
          shdState.namingPreset = false;
          shdState.dirty = true;
        },
      },
      {
        id: 'editor-warns',
        label: 'Editor · Avisos HDR/Tela cheia',
        apply: () => {
          shdState.tab = 1;
          shdState.emptyMode = false;
          shdState.sel = 1;
          shdState.passIdx = 0;
          shdState.libInstalled = true;
          shdState.libDownloading = false;
          shdState.injReady = true;
          shdState.hdrMonitor = true;
          shdState.browseOpen = false;
          shdState.testMenuOpen = false;
          shdState.namingPreset = false;
        },
      },
      {
        id: 'editor-anticheat',
        label: 'Editor · Jogo com anti-cheat',
        apply: () => {
          shdState.tab = 1;
          shdState.emptyMode = false;
          shdState.sel = 9;
          shdState.passIdx = 0;
          shdState.hdrMonitor = false;
          shdState.browseOpen = false;
          shdState.testMenuOpen = false;
          shdState.namingPreset = false;
        },
      },
      {
        id: 'lib-keys',
        label: 'Biblioteca & Atalhos',
        apply: () => {
          shdState.tab = 2;
          shdState.emptyMode = false;
          shdState.libInstalled = false;
          shdState.libDownloading = true;
          shdState.libProgress = 65;
          shdState.injReady = false;
          shdState.injDownloading = false;
          shdState.hkConflict = false;
          shdState.browseOpen = false;
        },
      },
      {
        id: 'browse',
        label: 'Modal · Navegador de presets',
        apply: () => {
          shdState.tab = 1;
          shdState.emptyMode = false;
          shdState.sel = 0;
          shdState.libInstalled = true;
          shdState.libDownloading = false;
          shdState.browseOpen = true;
          shdState.browseReplace = true;
          shdState.browseDir = 'crt';
          shdState.browseFile = 'crt-lottes.slangp';
          shdState.browseQuery = '';
        },
      },
    ],
    audit: [
      'Estrutura em 3 abas internas limpas (<code>Perfis de jogos (N)</code>, <code>Editor · &lt;Jogo&gt;</code>, <code>Biblioteca &amp; Atalhos</code>) para escalar facilmente com dezenas de jogos sem poluir o editor',
      'Aba <code>Perfis de jogos</code>: busca em tempo real por nome, <code>.exe</code> ou preset, filtros rápidos (<code>Todos</code>, <code>Ligados</code>, <code>Injeção</code>, <code>Por cima</code>, <code>Anti-cheat</code>), botão <code>+ Adicionar jogo</code>, lista rolável com ícone, <code>.exe</code>, badges de estado (<code>Aplicando agora</code> verde / <code>Ligado</code> azul / <code>Anti-cheat</code> âmbar / <code>Desligado</code>), modo (<code>Injeção</code> violeta vs <code>Por cima</code>), contagem <code>N passes</code>, switch <code>Ligado</code> inline e botão <code>Editar perfil →</code>',
      'Aba <code>Editor</code>: faixa superior do jogo selecionado com switch <code>Ligado</code>, badges ao vivo e botão <code>← Trocar jogo</code> para voltar à busca de perfis',
      'Cadeia de passes: diagrama ao vivo <code>Imagem do jogo → passe 1 → passe 2 → Tela</code>, botão <code>Testar com imagem</code> (menu com <code>Cena 2D (320×240)</code>, <code>Barras de cor e grade</code> e <code>Abrir imagem ou captura…</code>), <code>+ Passe</code>, <code>Carregar preset</code> (.slangp) e cada passe com número <code>1..N</code>, badge <code>Ativo</code>/<code>Desligado</code>, <code>▲</code>/<code>▼</code> reordenar, checkbox ligar/desligar passe e <code>✕</code> remover',
      'Seção <code>Como aplicar</code>: seletor segmentado <code>Por cima</code> vs <code>Injeção</code> (bloqueado em anti-cheat, com faixa <code>Baixar o modo Injeção</code> quando ausente), <code>Resolução de entrada</code> (<code>Automática</code>, <code>Original</code>, <code>240/480/720 linhas</code>, <code>÷2/÷3/÷4</code>), switch <code>Gravar e transmitir com o shader</code>, avisos reais (Anti-cheat, Tela cheia exclusiva + botão <code>Ligar Fullscreenizer</code>, Monitor em HDR) e rodapé (<code>Descartar</code>, <code>Salvar como preset</code> inline, <code>Salvar perfil</code>)',
      'Cartão <code>Parâmetros</code>: sliders ao vivo com destaque âmbar nos alterados, mínimo/padrão/máximo, reset individual (<code>↺</code>), busca <code>Buscar parâmetro</code>, filtro <code>Só os alterados</code> e <code>Restaurar padrão</code>',
      'Aba <code>Biblioteca &amp; Atalhos</code>: estado da biblioteca (<code>Instalada</code> / <code>Baixando…</code> com barra de progresso / <code>Não baixada</code>), <code>Baixar</code>/<code>Atualizar</code>, <code>Abrir pasta</code>, módulo <code>Modo Injeção</code>, os 4 atalhos reais (<code>Liga / desliga</code>, <code>Menu no jogo</code>, <code>Próximo perfil</code>, <code>Comparar (segurar)</code>) e modal completo do navegador de presets com pastas, busca e <code>Importar preset…</code>',
    ],
    render() {
      const profiles = shdState.emptyMode ? [] : shdState.profiles;
      if (shdState.sel >= profiles.length) shdState.sel = Math.max(0, profiles.length - 1);
      const cur = profiles[shdState.sel] || null;
      if (cur && shdState.passIdx >= cur.passes.length) {
        shdState.passIdx = Math.max(0, cur.passes.length - 1);
      }

      const runningGame = profiles.find((p) => p.running && !p.antiCheat);
      const libStatus = shdState.libDownloading
        ? `Baixando de github.com/libretro/slang-shaders: 34 MB (${shdState.libProgress}%)`
        : shdState.libInstalled
        ? `Instalada: ${shdState.libCount.toLocaleString('pt-BR')} presets prontos.`
        : 'Não baixada. Não vem com o Prisma por causa das licenças.';

      const browseModal = shdState.browseOpen
        ? (() => {
            const dirs = Object.keys(SHD_LIB_CATALOG);
            const bq = shdState.browseQuery.trim().toLowerCase();
            const allFiles = dirs.flatMap((d) => SHD_LIB_CATALOG[d].map((f) => ({ dir: d, file: f, full: `${d}\\${f}` })));
            const shownFiles = bq
              ? allFiles.filter((x) => x.full.toLowerCase().includes(bq))
              : (SHD_LIB_CATALOG[shdState.browseDir] || []).map((f) => ({ dir: shdState.browseDir, file: f, full: `${shdState.browseDir}\\${f}` }));

            return `
              <div class="modal-backdrop" id="shd-br-backdrop" style="align-items:center;padding-top:0;">
                <div class="palette-modal" style="width:720px;padding:18px 20px;display:flex;flex-direction:column;gap:12px;">
                  <div style="display:flex;align-items:center;justify-content:space-between;">
                    <h3 style="margin:0;font-size:16.5px;font-weight:600;">${shdState.browseReplace ? 'Carregar preset (substitui os passes)' : 'Adicionar passe'}</h3>
                    <button class="btn sm" id="shd-br-x">✕</button>
                  </div>
                  <div class="search-box">
                    <span style="color:var(--muted);">⌕</span>
                    <input id="shd-br-q" type="text" value="${esc(shdState.browseQuery)}" placeholder="Buscar em ${shdState.libCount} presets (ex.: lottes, ntsc, vhs)">
                  </div>
                  <div style="display:grid;grid-template-columns:190px 1fr;gap:12px;height:280px;">
                    <div style="background:var(--bg);border:1px solid var(--border);border-radius:9px;padding:6px;overflow-y:auto;">
                      ${dirs.map((d) => {
                        const active = !bq && shdState.browseDir === d;
                        return `
                          <div class="list-item ${active ? 'active' : ''}" data-shd-bdir="${esc(d)}" style="padding:6px 9px;justify-content:space-between;">
                            <span style="font-size:13px;">${esc(d)}</span>
                            <span style="font-size:11.5px;color:var(--muted);">${SHD_LIB_CATALOG[d].length}</span>
                          </div>
                        `;
                      }).join('')}
                    </div>
                    <div style="background:var(--bg);border:1px solid var(--border);border-radius:9px;padding:6px;overflow-y:auto;">
                      ${shownFiles.length === 0
                        ? '<div style="padding:14px;color:var(--muted);font-size:13px;">Nenhum preset encontrado.</div>'
                        : shownFiles.map((it) => {
                            const active = shdState.browseFile === it.file;
                            return `
                              <div class="list-item ${active ? 'active' : ''}" data-shd-bfile="${esc(it.file)}" data-shd-bfiledir="${esc(it.dir)}" style="padding:6px 10px;justify-content:space-between;">
                                <span style="font-size:13px;">${esc(bq ? it.full : it.file)}</span>
                                <span class="badge" style="height:19px;font-size:10.5px;">${it.file.endsWith('.slangp') ? '.slangp' : '.slang'}</span>
                              </div>
                            `;
                          }).join('')}
                    </div>
                  </div>
                  <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;padding-top:4px;border-top:1px solid var(--line);">
                    ${shdState.browseReplace
                      ? '<button class="btn sm" id="shd-br-import" style="height:34px;">Importar preset…</button>'
                      : '<span style="font-size:11.5px;color:var(--muted);">Preset (.slangp) entra inteiro; .slang entra como uma passada só.</span>'}
                    <div style="display:flex;gap:8px;">
                      <button class="btn sm" id="shd-br-cancel" style="height:34px;">Cancelar</button>
                      <button class="btn sm primary" id="shd-br-ok" style="height:34px;" ${!shdState.browseFile ? 'disabled' : ''}>${shdState.browseReplace ? 'Carregar' : 'Adicionar ao fim'}</button>
                    </div>
                  </div>
                </div>
              </div>
            `;
          })()
        : '';

      let bodyHtml = '';

      // --- ABA 0: PERFIS DE JOGOS (ESCALÁVEL COM PESQUISA + FILTROS) ---
      if (shdState.tab === 0) {
        const gq = shdState.gameQuery.trim().toLowerCase();
        const cntOn = profiles.filter((p) => p.on && !p.antiCheat).length;
        const cntInj = profiles.filter((p) => !p.antiCheat && p.inject).length;
        const cntOvl = profiles.filter((p) => !p.antiCheat && !p.inject).length;
        const cntAc = profiles.filter((p) => p.antiCheat).length;

        const filtered = profiles
          .map((p, idx) => ({ p, idx }))
          .filter(({ p }) => {
            if (shdState.gameFilter === 'on' && !(p.on && !p.antiCheat)) return false;
            if (shdState.gameFilter === 'inject' && (p.antiCheat || !p.inject)) return false;
            if (shdState.gameFilter === 'overlay' && (p.antiCheat || p.inject)) return false;
            if (shdState.gameFilter === 'ac' && !p.antiCheat) return false;
            if (gq) {
              const hay = `${p.name} ${p.exe} ${p.api} ${p.passes.map((x) => x.name).join(' ')}`.toLowerCase();
              if (!hay.includes(gq)) return false;
            }
            return true;
          });

        const filters = [
          ['all', `Todos (${profiles.length})`],
          ['on', `Ligados (${cntOn})`],
          ['inject', `Injeção (${cntInj})`],
          ['overlay', `Por cima (${cntOvl})`],
          ['ac', `Anti-cheat (${cntAc})`],
        ];

        bodyHtml = `
          <div class="card pane-scroll" style="flex:1;min-height:360px;display:flex;flex-direction:column;gap:12px;">
            <div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap;">
              <div class="search-box" style="flex:1;min-width:240px;">
                <span style="color:var(--muted);">⌕</span>
                <input id="shd-game-q" type="text" value="${esc(shdState.gameQuery)}" placeholder="Buscar jogo, .exe ou preset (ex.: crt, chrono, vulkan)…">
              </div>
            </div>

            <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;padding-bottom:8px;border-bottom:1px solid var(--line);">
              <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap;">
                ${filters.map(([k, lbl]) => `
                  <button class="state-chip ${shdState.gameFilter === k ? 'active' : ''}" data-shd-gflt="${k}">${esc(lbl)}</button>
                `).join('')}
              </div>
              <span style="font-size:12px;color:var(--muted);">Mostrando ${filtered.length} de ${profiles.length} perfis</span>
            </div>

            <div class="pane-body" style="display:flex;flex-direction:column;gap:6px;">
              ${profiles.length === 0
                ? `<div style="padding:28px 14px;text-align:center;color:var(--muted);display:flex;flex-direction:column;align-items:center;gap:10px;">
                     <div style="font-size:13.5px;">Nenhum jogo configurado ainda. Escolha o .exe para criar o primeiro perfil de shader.</div>
                     <button class="btn sm primary" id="shd-add-empty">+ Adicionar jogo</button>
                   </div>`
                : filtered.length === 0
                ? `<div style="padding:24px 14px;display:flex;align-items:center;justify-content:space-between;gap:12px;color:var(--muted);">
                     <span>Nenhum perfil encontrado para «${esc(shdState.gameQuery || shdState.gameFilter)}».</span>
                     <button class="btn sm" id="shd-clear-gflt">Limpar filtros</button>
                   </div>`
                : filtered.map(({ p, idx }) => {
                    const sel = idx === shdState.sel;
                    const activePasses = p.passes.filter((x) => x.on).length;
                    const passSummary = p.passes.length
                      ? p.passes.map((x) => x.name).join(' → ')
                      : 'Sem passes configurados';
                    const stTag = p.antiCheat
                      ? ['Anti-cheat', 'warn']
                      : p.running
                      ? ['Aplicando agora', 'ok']
                      : p.on
                      ? ['Ligado', 'cyan']
                      : ['Desligado', ''];
                    const modeTag = !p.antiCheat
                      ? (p.inject ? ['Injeção', 'violet'] : ['Por cima', ''])
                      : null;

                    return `
                      <div data-shd-grow="${idx}" style="cursor:pointer;display:flex;align-items:center;justify-content:space-between;gap:14px;padding:10px 13px;border-radius:10px;background:${sel ? 'linear-gradient(90deg, rgba(114, 198, 255, 0.11), rgba(23, 27, 35, 0.96))' : 'var(--bg)'};border:1px solid ${sel ? 'var(--accent-bd)' : 'var(--border)'};flex-wrap:wrap;">
                        <div style="display:flex;align-items:center;gap:11px;min-width:220px;flex:1;">
                          <span class="app-ico" style="${p.running ? 'color:var(--ok);background:var(--ok-bg);border-color:var(--ok-bd);' : p.antiCheat ? 'color:var(--warn);background:var(--warn-bg);border-color:var(--warn-bd);' : ''}">${esc(p.ico || 'JG')}</span>
                          <div style="min-width:0;">
                            <div style="display:flex;align-items:center;gap:7px;flex-wrap:wrap;">
                              <span style="font-size:13.5px;font-weight:600;color:var(--text);">${esc(p.name)}</span>
                              <span class="badge" style="height:18px;font-size:10px;padding:0 6px;">${esc(p.api)}</span>
                            </div>
                            <div style="font-size:11.5px;color:var(--muted);margin-top:2px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">
                              ${esc(p.exe)} · ${esc(passSummary)}
                            </div>
                          </div>
                        </div>

                        <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
                          <span class="badge ${stTag[1]}">${stTag[1] === 'ok' ? '<span class="dot"></span>' : ''}${stTag[0]}</span>
                          ${modeTag ? `<span class="badge ${modeTag[1]}">${modeTag[0]}</span>` : ''}
                          ${!p.antiCheat ? `<span class="badge violet">${activePasses} ${activePasses === 1 ? 'passe' : 'passes'}</span>` : ''}
                          <span class="switch ${p.on && !p.antiCheat ? 'on' : ''}" data-shd-on="${idx}" title="Ligar/desligar shader deste jogo" style="margin:0 4px;"></span>
                          <button class="btn sm ${sel ? 'primary' : ''}" data-shd-edit="${idx}">Editar perfil →</button>
                        </div>
                      </div>
                    `;
                  }).join('')}
            </div>
          </div>
        `;
      }

      // --- ABA 1: EDITOR · CADEIA & PARÂMETROS ---
      else if (shdState.tab === 1) {
        if (!cur) {
          bodyHtml = `
            <div class="card" style="padding:28px 20px;text-align:center;color:var(--muted);display:flex;flex-direction:column;align-items:center;gap:12px;">
              <div>Nenhum jogo selecionado. Adicione ou escolha um perfil na aba Perfis de jogos.</div>
              <button class="btn primary" id="shd-back-games">Ir para Perfis de jogos</button>
            </div>
          `;
        } else {
          const activePasses = cur.passes.filter((x) => x.on).length;
          const activeNames = cur.passes.filter((x) => x.on).map((x) => x.name);
          const flowText = `Imagem do jogo → ${activeNames.length ? activeNames.join(' → ') : 'nada'} → Tela`;
          const canInject = !cur.antiCheat;
          const curPass = cur.passes[shdState.passIdx] || null;
          const allPassParams = curPass ? shdParamsFor(curPass.file) : [];
          const pq = shdState.paramQuery.trim().toLowerCase();
          const shownParams = allPassParams.filter((m) => {
            if (shdState.onlyChanged && cur.params[m.name] === undefined) return false;
            if (pq && !m.name.toLowerCase().includes(pq) && !m.desc.toLowerCase().includes(pq)) return false;
            return true;
          });
          const heroCls = cur.antiCheat ? 'active-warn' : cur.running ? 'active-ok' : cur.on ? 'active-cyan' : '';
          const stTag = cur.antiCheat
            ? ['Anti-cheat', 'warn']
            : cur.running
            ? ['Aplicando agora', 'ok']
            : cur.on
            ? ['Ligado', 'cyan']
            : ['Desligado', ''];

          bodyHtml = `
            <div class="card ${heroCls}" style="flex:none;padding:12px 16px;display:flex;align-items:center;justify-content:space-between;gap:14px;flex-wrap:wrap;">
              <div style="display:flex;align-items:center;gap:12px;min-width:0;">
                <span class="app-ico">${esc(cur.ico || 'JG')}</span>
                <div style="min-width:0;">
                  <div style="display:flex;align-items:center;gap:7px;flex-wrap:wrap;">
                    <strong style="font-size:15px;color:var(--text);">${esc(cur.name)}</strong>
                    <span class="badge ${stTag[1]}">${stTag[1] === 'ok' ? '<span class="dot"></span>' : ''}${stTag[0]}</span>
                    ${!cur.antiCheat ? `<span class="badge ${cur.inject ? 'violet' : ''}">${cur.inject ? 'Injeção' : 'Por cima'}</span>` : ''}
                    ${!cur.antiCheat ? `<span class="badge violet">${activePasses} ${activePasses === 1 ? 'passe' : 'passes'}</span>` : ''}
                  </div>
                  <div style="font-size:12px;color:var(--muted);margin-top:2px;">
                    ${esc(cur.exe)} · ${esc(cur.api)} · ${cur.antiCheat ? 'Anti-cheat: o shader não entra neste jogo' : cur.running ? 'Aplicando agora' : cur.on ? 'Ligado: entra quando o jogo abrir' : 'Desligado'}
                  </div>
                </div>
              </div>
              <div style="display:flex;align-items:center;gap:10px;flex:none;">
                <label class="switch-wrap" data-shd-on="${shdState.sel}">
                  <span class="switch ${cur.on && !cur.antiCheat ? 'on' : ''}"></span>
                  <span>Ligado</span>
                </label>
                <button class="btn sm" id="shd-back-games" style="height:34px;">← Trocar jogo</button>
              </div>
            </div>

            <div class="grid-2" style="align-items:stretch;flex:1;min-height:0;">
              <div class="card" style="display:flex;flex-direction:column;gap:12px;">
                <div class="card-head" style="margin-bottom:0;flex-wrap:wrap;">
                  <div>
                    <h2 class="card-title">Cadeia de passes</h2>
                    <div class="card-sub" style="margin-top:2px;">${esc(flowText)}</div>
                  </div>
                  <div style="display:flex;gap:6px;flex-wrap:wrap;position:relative;">
                    <button class="btn sm" id="shd-test-btn">Testar com imagem ▾</button>
                    <button class="btn sm" id="shd-add-pass">+ Passe</button>
                    <button class="btn sm" id="shd-load-preset">Carregar preset</button>
                    ${shdState.testMenuOpen ? `
                      <div style="position:absolute;top:34px;left:0;z-index:20;width:210px;background:var(--card2);border:1px solid var(--border2);border-radius:9px;padding:5px;box-shadow:0 12px 28px rgba(0,0,0,0.55);display:flex;flex-direction:column;gap:2px;">
                        <button class="btn sm" data-shd-prev="Cena 2D (320×240)" style="justify-content:flex-start;border:0;background:transparent;">Cena 2D (320×240)</button>
                        <button class="btn sm" data-shd-prev="Barras de cor e grade" style="justify-content:flex-start;border:0;background:transparent;">Barras de cor e grade</button>
                        <button class="btn sm" data-shd-prev="Abrir imagem ou captura…" style="justify-content:flex-start;border:0;background:transparent;">Abrir imagem ou captura…</button>
                      </div>
                    ` : ''}
                  </div>
                </div>

                <div style="display:flex;flex-direction:column;gap:6px;">
                  ${cur.passes.length === 0
                    ? '<div style="padding:14px 12px;border-radius:9px;background:var(--bg);border:1px dashed var(--border);font-size:12.5px;color:var(--muted);">Nenhum passe. Use + Passe ou Carregar preset (.slangp).</div>'
                    : cur.passes.map((ps, idx) => {
                        const sel = idx === shdState.passIdx;
                        const pCount = shdParamsFor(ps.file).length;
                        return `
                          <div data-shd-pass="${idx}" style="cursor:pointer;display:flex;align-items:center;gap:10px;padding:8px 10px;border-radius:9px;background:${sel ? 'var(--card2)' : 'var(--bg)'};border:1px solid ${sel ? (ps.on ? 'var(--violet-bd)' : 'var(--accent-bd)') : 'var(--border)'};">
                            <span style="width:24px;height:24px;border-radius:6px;display:inline-flex;align-items:center;justify-content:center;font-size:12px;font-weight:700;flex:none;background:${ps.on ? 'var(--violet-bg)' : 'var(--line)'};color:${ps.on ? 'var(--violet)' : 'var(--muted)'};border:1px solid ${ps.on ? 'var(--violet-bd)' : 'var(--border)'};">${idx + 1}</span>
                            <div style="flex:1;min-width:0;">
                              <div style="display:flex;align-items:center;gap:6px;">
                                <span style="font-size:13.5px;font-weight:600;color:${ps.on ? 'var(--text)' : 'var(--muted)'};">${esc(ps.name)}</span>
                                ${!ps.on ? '<span class="badge" style="height:18px;font-size:10px;">Desligado</span>' : sel ? '<span class="badge violet" style="height:18px;font-size:10px;">Ativo</span>' : ''}
                              </div>
                              <div style="font-size:11px;color:var(--muted);">${esc(ps.rel)} · ${pCount} parâmetros</div>
                            </div>
                            <div style="display:flex;align-items:center;gap:4px;flex:none;">
                              <button class="btn sm" data-shd-mv="${idx},-1" style="width:26px;height:26px;padding:0;" ${idx === 0 ? 'disabled' : ''}>▲</button>
                              <button class="btn sm" data-shd-mv="${idx},1" style="width:26px;height:26px;padding:0;" ${idx === cur.passes.length - 1 ? 'disabled' : ''}>▼</button>
                              <span class="chk ${ps.on ? 'on' : ''}" data-shd-ptog="${idx}" style="margin:0 3px;" title="Ligar ou desligar só este passe">${ps.on ? '✓' : ''}</span>
                              <button class="btn sm" data-shd-prm="${idx}" style="width:26px;height:26px;padding:0;">✕</button>
                            </div>
                          </div>
                        `;
                      }).join('')}
                </div>

                <div style="padding-top:10px;border-top:1px solid var(--line);display:flex;flex-direction:column;gap:10px;">
                  <div style="font-size:14px;font-weight:600;">Como aplicar</div>
                  <div class="kv-row" style="padding:2px 0;">
                    <span class="kv-k">Modo</span>
                    <div class="tabs" style="padding:2px;">
                      <button class="tab-btn ${!cur.inject || !canInject ? 'active' : ''}" data-shd-mode="0" style="padding:5px 12px;font-size:12.5px;">Por cima</button>
                      <button class="tab-btn ${cur.inject && canInject ? 'active' : ''}" data-shd-mode="1" style="padding:5px 12px;font-size:12.5px;${!canInject ? 'opacity:0.45;cursor:not-allowed;' : ''}" ${!canInject ? 'disabled title="Bloqueado: este jogo tem anti-cheat"' : ''}>Injeção</button>
                    </div>
                  </div>
                  <div style="font-size:11.5px;color:var(--muted);line-height:1.4;">
                    ${cur.inject && canInject
                      ? 'Dentro do jogo, ao mostrar o quadro: atraso menor. Não pega em todo jogo (só DX9 a 12, OpenGL e Vulkan) nem com anti-cheat; HDR fica sem efeito.'
                      : 'Janela por cima do jogo, capturando a imagem: pega em qualquer janela. A Injeção tem atraso menor, mas não pega com anti-cheat.'}
                  </div>

                  ${canInject && cur.inject && !shdState.injReady ? `
                    <div class="warn-banner" style="margin-top:0;justify-content:space-between;gap:10px;">
                      <span>${shdState.injDownloading ? 'Baixando o modo Injeção: 6,4 MB…' : 'O modo Injeção não está baixado: este jogo usa Por cima até baixar.'}</span>
                      <button class="btn sm primary" id="shd-dl-inj" ${shdState.injDownloading ? 'disabled' : ''}>Baixar o modo Injeção</button>
                    </div>
                  ` : ''}

                  <div class="kv-row" style="padding:2px 0;">
                    <span class="kv-k">Resolução de entrada</span>
                    <select class="select" id="shd-input" style="width:190px;height:32px;font-size:12.5px;">
                      ${SHD_INPUTS.map(([v, l]) => `<option value="${v}" ${cur.input === v ? 'selected' : ''}>${esc(l)}</option>`).join('')}
                    </select>
                  </div>

                  <label class="switch-wrap" id="shd-rec-sw" style="font-size:12.5px;">
                    <span class="switch ${cur.record ? 'on' : ''}"></span>
                    <span>Gravar e transmitir com o shader (Captura e Compartilhar tela usam a imagem filtrada)</span>
                  </label>

                  ${cur.antiCheat ? '<div class="warn-banner" style="margin-top:0;"><span>⚠</span><span>Anti-cheat detectado: o Prisma não aplica shader neste jogo, nem por cima.</span></div>' : ''}
                  ${!cur.fsAuto && !cur.antiCheat ? `
                    <div class="warn-banner" style="margin-top:0;justify-content:space-between;gap:10px;">
                      <span>⚠ Em tela cheia exclusiva o filtro some. Use janela sem borda ou ligue o Fullscreenizer.</span>
                      <button class="btn sm warn" id="shd-fs-on">Ligar Fullscreenizer</button>
                    </div>
                  ` : ''}
                  ${shdState.hdrMonitor ? '<div class="warn-banner" style="margin-top:0;"><span>⚠</span><span>Monitor em HDR: a imagem é convertida para SDR antes do filtro (brilho acima do branco é cortado).</span></div>' : ''}
                </div>

                <div style="margin-top:auto;padding-top:10px;border-top:1px solid var(--line);display:flex;align-items:center;justify-content:flex-end;gap:8px;flex-wrap:wrap;">
                  ${shdState.namingPreset
                    ? `
                      <div class="search-box" style="flex:1;height:34px;">
                        <input id="shd-pname" type="text" value="${esc(shdState.presetNameVal)}" placeholder="Nome do preset">
                      </div>
                      <button class="btn sm" id="shd-pname-cancel" style="height:34px;">Cancelar</button>
                      <button class="btn sm primary" id="shd-pname-save" style="height:34px;">Salvar</button>
                    `
                    : `
                      <button class="btn sm" id="shd-discard" style="height:34px;" ${!shdState.dirty ? 'disabled' : ''}>Descartar</button>
                      <button class="btn sm" id="shd-export" style="height:34px;">Salvar como preset</button>
                      <button class="btn sm primary" id="shd-save" style="height:34px;">Salvar perfil</button>
                    `}
                </div>
              </div>

              <div class="card pane-scroll" style="display:flex;flex-direction:column;gap:10px;min-height:420px;">
                <div class="card-head" style="margin-bottom:0;">
                  <div>
                    <h2 class="card-title">${curPass ? esc(curPass.name) : 'Parâmetros'}</h2>
                    <div class="card-sub">Ajustes ao vivo · laranja = diferente do padrão</div>
                  </div>
                  <button class="btn sm" id="shd-reset-params" ${allPassParams.length === 0 ? 'disabled' : ''}>Restaurar padrão</button>
                </div>

                <div style="display:flex;align-items:center;gap:10px;">
                  <div class="search-box" style="flex:1;height:32px;">
                    <span style="color:var(--muted);">⌕</span>
                    <input id="shd-pq" type="text" value="${esc(shdState.paramQuery)}" placeholder="Buscar parâmetro (ex.: mask, scan, gamma)">
                  </div>
                  <div class="check-row" id="shd-only-chg" style="font-size:12px;flex:none;">
                    <span class="chk ${shdState.onlyChanged ? 'on' : ''}">${shdState.onlyChanged ? '✓' : ''}</span>
                    <span>Só os alterados</span>
                  </div>
                </div>

                <div class="pane-body" style="display:flex;flex-direction:column;gap:10px;">
                  ${!curPass
                    ? '<div style="font-size:13px;color:var(--muted);padding:12px 2px;">Nenhum passe selecionado.</div>'
                    : shownParams.length === 0
                    ? '<div style="font-size:13px;color:var(--muted);padding:12px 2px;">Nenhum parâmetro corresponde ao filtro.</div>'
                    : shownParams.map((m) => {
                        const val = cur.params[m.name] !== undefined ? cur.params[m.name] : m.def;
                        const chg = cur.params[m.name] !== undefined;
                        const dec = String(m.step).includes('.') ? String(m.step).split('.')[1].length : 0;
                        return `
                          <div class="slider-row" style="padding:8px 10px;border-radius:8px;background:var(--bg);border:1px solid ${chg ? 'var(--warn-bd)' : 'var(--line)'};">
                            <div class="slider-head">
                              <span style="color:var(--text);font-weight:500;">${esc(m.desc)}</span>
                              <div style="display:flex;align-items:center;gap:6px;">
                                <span class="slider-val" style="color:${chg ? 'var(--warn)' : 'var(--text2)'};">${fmtDec(val, dec)}</span>
                                ${chg ? `<button class="btn sm" data-shd-preset-one="${esc(m.name)}" title="Voltar ao padrão" style="height:20px;padding:0 6px;font-size:11px;">↺</button>` : ''}
                              </div>
                            </div>
                            <input type="range" class="p-slider" data-shd-slider="${esc(m.name)}" min="${m.min}" max="${m.max}" step="${m.step}" value="${val}">
                            <div style="display:flex;justify-content:space-between;font-size:11px;color:var(--muted);">
                              <span>${fmtDec(m.min, dec)}</span>
                              <span><code>${esc(m.name)}</code> · padrão ${fmtDec(m.def, dec)}</span>
                              <span>${fmtDec(m.max, dec)}</span>
                            </div>
                          </div>
                        `;
                      }).join('')}
                </div>

                <div style="font-size:11px;color:var(--muted);line-height:1.4;padding-top:6px;border-top:1px solid var(--line);">
                  Mínimo, máximo e passo vêm do próprio shader. A mudança aparece no jogo na hora; laranja é diferente do padrão. Clique em ↺ para voltar um valor.
                </div>
              </div>
            </div>
          `;
        }
      }

      // --- ABA 2: BIBLIOTECA & ATALHOS ---
      else if (shdState.tab === 2) {
        bodyHtml = `
          <div class="grid-2" style="align-items:start;">
            <div style="display:flex;flex-direction:column;gap:14px;">
              <div class="card ${shdState.libInstalled ? 'active-ok' : ''}" style="display:flex;flex-direction:column;gap:11px;">
                <div class="card-head" style="margin-bottom:0;">
                  <div>
                    <h2 class="card-title">Biblioteca de shaders</h2>
                    <div class="card-sub">Repositório oficial libretro/slang-shaders</div>
                  </div>
                  <span class="badge ${shdState.libDownloading ? 'cyan' : shdState.libInstalled ? 'ok' : 'warn'}">${shdState.libDownloading ? 'Baixando…' : shdState.libInstalled ? 'Instalada' : 'Não baixada'}</span>
                </div>
                <div style="font-size:13px;color:var(--text2);">${esc(libStatus)}</div>
                ${shdState.libDownloading ? `
                  <div class="bar-track">
                    <div class="bar-fill" style="width:${shdState.libProgress}%;"></div>
                  </div>
                ` : ''}
                <div style="display:flex;gap:8px;flex-wrap:wrap;">
                  <button class="btn sm ${shdState.libInstalled ? '' : 'primary'}" id="shd-lib-dl" ${shdState.libDownloading ? 'disabled' : ''}>${shdState.libInstalled ? 'Atualizar biblioteca' : 'Baixar biblioteca'}</button>
                  <button class="btn sm" id="shd-lib-open">Abrir pasta</button>
                  <button class="btn sm" id="shd-lib-browse" ${!shdState.libInstalled ? 'disabled' : ''}>Explorar presets…</button>
                </div>
                <div class="code-line" style="font-size:12px;">${esc(shdState.libPath)}</div>
              </div>

              <div class="card ${shdState.injReady ? '' : 'active-warn'}" style="display:flex;flex-direction:column;gap:10px;">
                <div class="card-head" style="margin-bottom:0;">
                  <div>
                    <h2 class="card-title" style="font-size:14.5px;">Modo Injeção (módulo auxiliar)</h2>
                    <div class="card-sub">Menor latência em DirectX 9–12, OpenGL e Vulkan</div>
                  </div>
                  <span class="badge ${shdState.injReady ? 'ok' : 'warn'}">${shdState.injReady ? 'Pronto' : 'Não baixado'}</span>
                </div>
                <div style="font-size:12.5px;color:var(--text2);line-height:1.45;">
                  ${shdState.injReady
                    ? 'Os arquivos do modo Injeção estão prontos para esta versão do Prisma. Jogos marcados como Injeção aplicam o shader direto no quadro.'
                    : 'O modo Injeção não vem embutido no executável: jogos em Injeção usam Por cima até você baixar este pacote.'}
                </div>
                ${!shdState.injReady ? `
                  <div>
                    <button class="btn sm primary" id="shd-dl-inj" ${shdState.injDownloading ? 'disabled' : ''}>Baixar o modo Injeção</button>
                  </div>
                ` : ''}
              </div>
            </div>

            <div class="card" style="display:flex;flex-direction:column;gap:10px;">
              <div class="card-head" style="margin-bottom:2px;">
                <div>
                  <h2 class="card-title">Atalhos dos shaders</h2>
                  <div class="card-sub">Clique num atalho para trocar · valem dentro do jogo</div>
                </div>
              </div>
              ${SHD_KEY_NAMES.map((lbl, i) => {
                const rec = shdState.recordingHk === i;
                return `
                  <div class="kv-row" style="padding:7px 0;">
                    <span class="kv-k" style="color:var(--text);">${esc(lbl)}</span>
                    <button class="hotkey-box ${rec ? 'rec' : ''}" data-shd-hk="${i}" style="min-width:168px;height:32px;line-height:32px;">
                      <span>${rec ? 'Aperte a tecla…' : esc(shdState.hotkeys[i])}</span>
                    </button>
                  </div>
                `;
              }).join('')}
              ${shdState.hkConflict ? '<div class="warn-banner" style="margin-top:4px;"><span>⚠</span><span>O atalho Liga / desliga já está em uso por outro programa.</span></div>' : ''}
              <div style="font-size:12px;color:var(--muted);line-height:1.45;padding-top:4px;">
                O atalho <strong>Liga / desliga</strong> funciona globalmente pelo Prisma; os outros três (<strong>Menu no jogo</strong>, <strong>Próximo perfil</strong> e <strong>Comparar</strong>) são registrados pelo motor de shader ao abrir o jogo.
              </div>
            </div>
          </div>
        `;
      }

      const editorTabLabel = cur
        ? `Editor · ${cur.name.length > 24 ? `${cur.name.slice(0, 23)}…` : cur.name}`
        : 'Editor · Cadeia & Parâmetros';

      return `
        <div class="page-head">
          <div>
            <div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap;">
              <h1 class="page-title">Shaders</h1>
              ${runningGame ? `<span class="badge ok"><span class="dot"></span>Aplicando agora · ${esc(runningGame.name)}</span>` : ''}
            </div>
            <p class="page-sub">Filtros do RetroArch (.slang) por cima de qualquer jogo: CRT, scanlines, NTSC, nitidez. Um perfil por jogo.</p>
          </div>
          <div class="head-actions">
            <span class="badge ${shdState.libInstalled ? 'ok' : 'warn'}">${shdState.libInstalled ? `${shdState.libCount.toLocaleString('pt-BR')} presets` : 'Biblioteca ausente'}</span>
            <button class="btn primary" id="shd-head-add">+ Adicionar jogo</button>
          </div>
        </div>

        <div class="tabs" style="width:100%;">
          <button class="tab-btn ${shdState.tab === 0 ? 'active' : ''}" data-shd-tab="0">
            Perfis de jogos
            <span class="badge ${shdState.tab === 0 ? 'cyan' : ''}" style="height:18px;padding:0 6px;font-size:10.5px;">${profiles.length}</span>
          </button>
          <button class="tab-btn ${shdState.tab === 1 ? 'active' : ''}" data-shd-tab="1">
            ${esc(editorTabLabel)}
          </button>
          <button class="tab-btn ${shdState.tab === 2 ? 'active' : ''}" data-shd-tab="2">
            Biblioteca &amp; Atalhos
            ${shdState.libDownloading || !shdState.libInstalled ? '<span class="badge warn" style="height:18px;padding:0 6px;font-size:10px;">!</span>' : ''}
          </button>
        </div>

        ${bodyHtml}
        ${browseModal}
      `;
    },
    bind(el, ctx) {
      const cur = !shdState.emptyMode ? shdState.profiles[shdState.sel] : null;

      el.querySelectorAll('[data-shd-tab]').forEach((b) =>
        b.addEventListener('click', () => {
          shdState.tab = +b.dataset.shdTab;
          shdState.testMenuOpen = false;
          ctx.rerender();
        })
      );

      const addGame = () => {
        if (shdState.emptyMode) {
          shdState.emptyMode = false;
          shdState.sel = 0;
        } else {
          shdState.profiles.unshift({
            id: 'hades-' + Date.now(),
            ico: 'H2',
            name: 'Hades II',
            exe: 'Hades2.exe',
            api: 'DX11',
            on: true,
            running: false,
            antiCheat: false,
            inject: true,
            input: 'auto',
            record: true,
            fsAuto: true,
            fallback: '',
            passes: [{ name: 'crt-lottes', rel: 'crt\\crt-lottes.slangp', file: 'crt-lottes.slangp', on: true }],
            params: {},
          });
          shdState.sel = 0;
        }
        shdState.passIdx = 0;
        shdState.tab = 1;
        ctx.toast('Perfil de jogo criado e aberto no Editor');
        ctx.rerender();
      };
      el.querySelector('#shd-head-add')?.addEventListener('click', addGame);
      el.querySelector('#shd-add-game')?.addEventListener('click', addGame);
      el.querySelector('#shd-add-empty')?.addEventListener('click', addGame);

      // Aba 0: busca, filtros e seleção de jogos
      el.querySelector('#shd-game-q')?.addEventListener('input', (e) => {
        shdState.gameQuery = e.target.value;
        ctx.rerenderKeepFocus('#shd-game-q');
      });
      el.querySelectorAll('[data-shd-gflt]').forEach((b) =>
        b.addEventListener('click', () => {
          shdState.gameFilter = b.dataset.shdGflt;
          ctx.rerender();
        })
      );
      el.querySelector('#shd-clear-gflt')?.addEventListener('click', () => {
        shdState.gameQuery = '';
        shdState.gameFilter = 'all';
        ctx.rerender();
      });
      el.querySelectorAll('[data-shd-grow]').forEach((row) => {
        row.addEventListener('click', (e) => {
          if (e.target.closest('[data-shd-on]') || e.target.closest('[data-shd-edit]')) return;
          shdState.sel = +row.dataset.shdGrow;
          shdState.passIdx = 0;
          ctx.rerender();
        });
        row.addEventListener('dblclick', (e) => {
          if (e.target.closest('[data-shd-on]')) return;
          shdState.sel = +row.dataset.shdGrow;
          shdState.passIdx = 0;
          shdState.tab = 1;
          ctx.rerender();
        });
      });
      el.querySelectorAll('[data-shd-edit]').forEach((b) =>
        b.addEventListener('click', () => {
          shdState.sel = +b.dataset.shdEdit;
          shdState.passIdx = 0;
          shdState.tab = 1;
          shdState.testMenuOpen = false;
          shdState.namingPreset = false;
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-shd-on]').forEach((sw) =>
        sw.addEventListener('click', () => {
          const p = shdState.profiles[+sw.dataset.shdOn];
          if (!p || p.antiCheat) return ctx.toast('Anti-cheat: o shader não entra neste jogo');
          p.on = !p.on;
          shdState.dirty = true;
          ctx.rerender();
        })
      );
      el.querySelector('#shd-back-games')?.addEventListener('click', () => {
        shdState.tab = 0;
        shdState.testMenuOpen = false;
        ctx.rerender();
      });

      // Aba 2: Biblioteca & Atalhos
      el.querySelector('#shd-lib-dl')?.addEventListener('click', () => {
        shdState.libDownloading = false;
        shdState.libInstalled = true;
        ctx.toast('Biblioteca slang-shaders atualizada (1.428 presets)');
        ctx.rerender();
      });
      el.querySelector('#shd-lib-open')?.addEventListener('click', () => ctx.toast('Abre ' + shdState.libPath));
      el.querySelector('#shd-lib-browse')?.addEventListener('click', () => {
        shdState.browseOpen = true;
        shdState.browseReplace = true;
        ctx.rerender();
      });
      el.querySelector('#shd-dl-inj')?.addEventListener('click', () => {
        shdState.injReady = true;
        shdState.injDownloading = false;
        ctx.toast('Modo Injeção baixado e pronto');
        ctx.rerender();
      });

      // Aba 1: Editor
      if (cur && shdState.tab === 1) {
        el.querySelector('#shd-test-btn')?.addEventListener('click', () => {
          shdState.testMenuOpen = !shdState.testMenuOpen;
          ctx.rerender();
        });
        el.querySelectorAll('[data-shd-prev]').forEach((b) =>
          b.addEventListener('click', () => {
            shdState.testMenuOpen = false;
            ctx.toast(`Abrindo prévia do motor: ${b.dataset.shdPrev}`);
            ctx.rerender();
          })
        );
        el.querySelector('#shd-add-pass')?.addEventListener('click', () => {
          shdState.browseOpen = true;
          shdState.browseReplace = false;
          shdState.testMenuOpen = false;
          ctx.rerender();
        });
        el.querySelector('#shd-load-preset')?.addEventListener('click', () => {
          shdState.browseOpen = true;
          shdState.browseReplace = true;
          shdState.testMenuOpen = false;
          ctx.rerender();
        });

        el.querySelectorAll('[data-shd-pass]').forEach((row) =>
          row.addEventListener('click', (e) => {
            if (e.target.closest('button') || e.target.closest('[data-shd-ptog]')) return;
            shdState.passIdx = +row.dataset.shdPass;
            ctx.rerender();
          })
        );
        el.querySelectorAll('[data-shd-mv]').forEach((b) =>
          b.addEventListener('click', () => {
            const [i, dir] = b.dataset.shdMv.split(',').map(Number);
            const j = i + dir;
            if (j < 0 || j >= cur.passes.length) return;
            [cur.passes[i], cur.passes[j]] = [cur.passes[j], cur.passes[i]];
            shdState.passIdx = j;
            shdState.dirty = true;
            ctx.rerender();
          })
        );
        el.querySelectorAll('[data-shd-ptog]').forEach((c) =>
          c.addEventListener('click', () => {
            const p = cur.passes[+c.dataset.shdPtog];
            if (p) { p.on = !p.on; shdState.dirty = true; ctx.rerender(); }
          })
        );
        el.querySelectorAll('[data-shd-prm]').forEach((b) =>
          b.addEventListener('click', () => {
            cur.passes.splice(+b.dataset.shdPrm, 1);
            shdState.passIdx = Math.min(shdState.passIdx, Math.max(0, cur.passes.length - 1));
            shdState.dirty = true;
            ctx.rerender();
          })
        );
        el.querySelectorAll('[data-shd-mode]').forEach((b) =>
          b.addEventListener('click', () => {
            if (cur.antiCheat) return;
            cur.inject = b.dataset.shdMode === '1';
            shdState.dirty = true;
            ctx.rerender();
          })
        );
        el.querySelector('#shd-input')?.addEventListener('change', (e) => {
          cur.input = e.target.value;
          shdState.dirty = true;
          ctx.rerender();
        });
        el.querySelector('#shd-rec-sw')?.addEventListener('click', () => {
          cur.record = !cur.record;
          shdState.dirty = true;
          ctx.rerender();
        });
        el.querySelector('#shd-fs-on')?.addEventListener('click', () => {
          cur.fsAuto = true;
          ctx.toast(`Fullscreenizer ativado automaticamente para ${cur.name}`);
          ctx.rerender();
        });

        el.querySelector('#shd-save')?.addEventListener('click', () => {
          shdState.dirty = false;
          ctx.toast('Perfil salvo para este jogo');
          ctx.rerender();
        });
        el.querySelector('#shd-discard')?.addEventListener('click', () => {
          shdState.dirty = false;
          ctx.toast('Voltou ao último salvo');
          ctx.rerender();
        });
        el.querySelector('#shd-export')?.addEventListener('click', () => {
          shdState.namingPreset = true;
          shdState.presetNameVal = cur.name.replace(/[^\w\s\-_.()]/g, '_');
          ctx.rerender();
        });
        el.querySelector('#shd-pname')?.addEventListener('input', (e) => { shdState.presetNameVal = e.target.value; });
        el.querySelector('#shd-pname-cancel')?.addEventListener('click', () => { shdState.namingPreset = false; ctx.rerender(); });
        el.querySelector('#shd-pname-save')?.addEventListener('click', () => {
          shdState.namingPreset = false;
          ctx.toast(`Preset salvo em shaders\\${shdState.presetNameVal.trim() || 'preset'}.slangp`);
          ctx.rerender();
        });

        // Parâmetros ao vivo
        el.querySelector('#shd-pq')?.addEventListener('input', (e) => {
          shdState.paramQuery = e.target.value;
          ctx.rerenderKeepFocus('#shd-pq');
        });
        el.querySelector('#shd-only-chg')?.addEventListener('click', () => {
          shdState.onlyChanged = !shdState.onlyChanged;
          ctx.rerender();
        });
        el.querySelector('#shd-reset-params')?.addEventListener('click', () => {
          const curPass = cur.passes[shdState.passIdx];
          if (curPass) {
            shdParamsFor(curPass.file).forEach((m) => delete cur.params[m.name]);
            shdState.dirty = true;
            ctx.toast('Parâmetros deste passe restaurados ao padrão');
            ctx.rerender();
          }
        });
        el.querySelectorAll('[data-shd-preset-one]').forEach((b) =>
          b.addEventListener('click', () => {
            delete cur.params[b.dataset.shdPresetOne];
            shdState.dirty = true;
            ctx.rerender();
          })
        );
        el.querySelectorAll('[data-shd-slider]').forEach((inp) => {
          inp.addEventListener('input', (e) => {
            const box = inp.closest('.slider-row');
            const valEl = box?.querySelector('.slider-val');
            if (valEl) {
              const step = String(inp.step || '1');
              const dec = step.includes('.') ? step.split('.')[1].length : 0;
              valEl.textContent = fmtDec(e.target.value, dec);
            }
          });
          inp.addEventListener('change', (e) => {
            const name = inp.dataset.shdSlider;
            const val = Number(e.target.value);
            const curPass = cur.passes[shdState.passIdx];
            const meta = curPass ? shdParamsFor(curPass.file).find((m) => m.name === name) : null;
            if (meta && Math.abs(val - meta.def) < meta.step * 0.01 + 1e-6) delete cur.params[name];
            else cur.params[name] = val;
            shdState.dirty = true;
            ctx.rerender();
          });
        });
      }

      // Atalhos
      el.querySelectorAll('[data-shd-hk]').forEach((b) =>
        b.addEventListener('click', () => {
          const i = +b.dataset.shdHk;
          shdState.recordingHk = shdState.recordingHk === i ? -1 : i;
          ctx.rerender();
        })
      );

      // Modal navegador de presets
      const closeBr = () => { shdState.browseOpen = false; ctx.rerender(); };
      el.querySelector('#shd-br-x')?.addEventListener('click', closeBr);
      el.querySelector('#shd-br-cancel')?.addEventListener('click', closeBr);
      el.querySelector('#shd-br-backdrop')?.addEventListener('click', (e) => { if (e.target.id === 'shd-br-backdrop') closeBr(); });
      el.querySelector('#shd-br-q')?.addEventListener('input', (e) => {
        shdState.browseQuery = e.target.value;
        ctx.rerenderKeepFocus('#shd-br-q');
      });
      el.querySelectorAll('[data-shd-bdir]').forEach((n) =>
        n.addEventListener('click', () => {
          shdState.browseDir = n.dataset.shdBdir;
          shdState.browseQuery = '';
          ctx.rerender();
        })
      );
      el.querySelectorAll('[data-shd-bfile]').forEach((n) =>
        n.addEventListener('click', () => {
          shdState.browseFile = n.dataset.shdBfile;
          shdState.browseDir = n.dataset.shdBfiledir || shdState.browseDir;
          ctx.rerender();
        })
      );
      el.querySelector('#shd-br-import')?.addEventListener('click', () => {
        shdState.browseOpen = false;
        ctx.toast('Abre diálogo para importar arquivo .slangp do computador');
        ctx.rerender();
      });
      el.querySelector('#shd-br-ok')?.addEventListener('click', () => {
        if (cur && shdState.browseFile) {
          const stem = shdState.browseFile.replace(/\.slangp?$/i, '');
          const passObj = { name: stem, rel: `${shdState.browseDir}\\${shdState.browseFile}`, file: shdState.browseFile, on: true };
          if (shdState.browseReplace) {
            cur.passes = [passObj];
            cur.params = {};
          } else {
            cur.passes.push(passObj);
          }
          shdState.passIdx = cur.passes.length - 1;
          shdState.dirty = true;
          shdState.tab = 1;
          ctx.toast(shdState.browseReplace ? `Preset ${stem} carregado` : `Passe ${stem} adicionado ao fim`);
        }
        shdState.browseOpen = false;
        ctx.rerender();
      });
    },
  };

  return {
    screens: [screenNvidia, screenCapture, screenShare, screenShaders],
  };
})();

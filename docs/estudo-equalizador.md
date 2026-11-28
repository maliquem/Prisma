# Estudo: equalizador paramétrico e gráfico na página Som

## Resumo

- Pedido: equalizador paramétrico e gráfico dentro da página Som (sem página nova); perfil por aparelho e por programa; controle 5.1/7.1.
- Motor próprio do Prisma; o Equalizer APO só serviu de referência.
- Estudo e plano; nenhum código de produto mudou. Mock-up: `docs/mockup-equalizador.html`.
- Fontes com URL: `pesquisa-eapo.md` e `pesquisa-apo-proprio.md` na pasta de notas das sessões.
- Feito: `prisma-eq`; APO mínimo e testes da 2.2, menos assinatura e HVCI; `prisma-apo` aplica perfil em parte.
- Falta: perfil por programa, `estado.bin`, aba Equalizador, canais 5.1/7.1, docs, `sys/eqapo.rs` (instalar, remover, emergência).
- Próximo teste (teste 2 da 2.2): o APO grava a hora de `LockForProcess`/`UnlockForProcess` numa memória compartilhada; o Prisma compara com as sessões que começaram e pararam nesse instante.

Legenda: **[conf]** confirmado na documentação oficial; **[conferir]** não confirmado, verificar num teste antes de depender.

---

## Parte 1. O que o Equalizer APO ensina

- Entrada no som: APO é DLL COM que o `audiodg.exe` (conta LOCAL SERVICE) carrega no caminho de cada aparelho; o que toca em modo compartilhado passa por ele. **[conf]**
- Instalação: registra a classe COM e a chave `HKLM\SOFTWARE\Classes\AudioEngine\AudioProcessingObjects\{clsid}`, e põe o CLSID dele no `FxProperties` do aparelho (`HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render\{id}\FxProperties`).
- Guarda os originais em `HKLM\SOFTWARE\EqualizerAPO\Child APOs` e roda o APO do fabricante dentro do dele. Pede reinício. **[conf]**
- Assinatura: o caminho protegido (DRM) só aceita APO assinado. O Equalizer APO liga `DisableProtectedAudioDG=1` (em `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Audio`) para carregar sem assinatura. **[conf na wiki dele e na Microsoft]**
- Parâmetros: não lê a pasta do usuário; a config fica em Program Files e uma thread recarrega ao mudar. **[conf]**
- Filtros: fórmulas RBJ ("Audio EQ Cookbook"): pico, prateleiras, passa-baixa/alta, corte, passa-tudo. Gráfico = curva interpolada. `Channel`, `Preamp`, `Delay`, `Copy` por canal. Canais: `L R C LFE RL RR RC SL SR` (o sub é **LFE**). **[conf]**
- Limites que valem para o nosso também **[conf]**:
  - modo exclusivo (WASAPI exclusive, ASIO) passa sem efeito;
  - "Melhorias de áudio" desligadas desligam APOs;
  - atualização do driver pode apagar o `FxProperties`;
  - não tem filtro por processo.
- Licença: GPL v2. O Prisma (PolyForm Noncommercial) não copia nada dele; usa só o que a Microsoft documenta e as fórmulas públicas.

### O que muda por ser nosso

- Por programa pode existir: APO no lugar **SFX** tem **uma instância por fluxo, antes da mistura**. **[conf]**
- Falta saber se a instância descobre o programa: `APOInitSystemEffects3` / `IAudioSystemEffects3` não mostram PID. **[conferir]** É o primeiro teste (2.2).
- Sem estalo: o nosso pode fazer transição de 20 ms entre perfil velho e novo; o Equalizer APO recarrega seco.
- Sem arquivo de texto no meio: o Prisma manda os parâmetros prontos.
- Referência em Rust: `tympan-apo` 0.1.0 (SFX/MFX com `register_apo!`). Novo demais, licença não conferida: só leitura. O `windows` 0.62 do Prisma tem `#[implement]` para interfaces COM.

### Alternativas descartadas

| Caminho | Por que não |
|---|---|
| Usar o Equalizer APO | Decisão dela: motor nosso |
| Driver de áudio virtual (kernel) | Driver assinado pela Microsoft, outro projeto inteiro |
| Captura por processo + tocar de novo (`PROCESS_LOOPBACK`, em `src/capture/sound.rs`) | O som original continua tocando; 20 a 40 ms de atraso. Plano C para "por programa" |

---

## Parte 2. Plano

### 2.1 Peças

| Peça | Onde | O que faz |
|---|---|---|
| **DSP** | `crates/prisma-eq` (lib, novo) | Biquads, curva (resposta em frequência para desenhar), gráfico → filtros, atraso, ganho, transição. Sem Windows, sem alocação no processar. Usado pelo APO **e** pela página (a curva desenhada é a mesma conta que toca) |
| **APO** | `crates/prisma-apo` (cdylib, novo) → `prisma_apo.dll` | Classe COM com `IAudioProcessingObject`, `IAudioProcessingObjectRT`, `IAudioProcessingObjectConfiguration`, `IAudioSystemEffects2` (o mínimo pela Microsoft: `Initialize`, `IsInputFormatSupported`, `LockForProcess`, `UnlockForProcess`, `APOProcess`). Roda o APO original do fabricante dentro dele |
| **Instalação** | `src/sys/eqapo.rs` (novo) | Registrar, pôr e tirar de cada aparelho; guardar e devolver os originais. Atrás de `trait Host` como `sys/xbridge.rs` |
| **Estado e perfis** | `src/sys/eq.rs` (novo) | Perfis, regras por aparelho e programa, perfil ativo, escrita do estado |
| **Página** | `src/pages/volume.rs` (`draw`, linha 210) + `src/pages/equalizer.rs` | Abas **Programas** e **Equalizador**, com o `tabs` de `pages/copies.rs:199` |
| **Laço** | `src/app.rs` (`sound_tick`, linha 2064) | `eq_tick`: perfil ativo por aparelho/programa; grava o estado só quando muda |
| **Canais** | `src/sys/audio.rs` | `speakers(id)` por `PKEY_AudioEndpoint_PhysicalSpeakers` (5.1 = 0x3F, 5.1 de lado = 0x60F, 7.1 = 0x63F); `tone(id, canal)`: ruído rosa num canal |
| **UI** | `src/ui/mod.rs` | `drag_point`, igual ao `slider` (`:765`) em x e y; a curva sai de `c.line` |
| **Desinstalar** | `src/startup.rs` (`uninstall`, linha 396) | Devolve os aparelhos ao original e apaga o registro do APO |

Os dois crates entram em `crates/`, ao lado do `prisma-link`, no mesmo workspace e no mesmo setup.

### 2.2 Primeiro: os testes que decidem o desenho (antes da interface)

APO mínimo que só passa o som e loga em `C:\ProgramData\Prisma\eq\apo.log`, em PC de teste ou VM (nunca no Windows dela sem ela pedir).

1. Carrega? Sem assinatura e com `DisableProtectedAudioDG=1`; assinado sem a chave; com HVCI ligada; no 24H2.
2. SFX por fluxo sabe o programa? Logar o que chega em `Initialize` (`APOInitSystemEffects2/3`), propriedades do aparelho e do fluxo, e a ordem das instâncias contra as sessões do `IAudioSessionManager2` (que têm PID). Se casar com segurança: **EQ por programa de verdade**; senão, plano B (seção 2.4).
3. Formato: o que chega em `LockForProcess` (taxa, canais, máscara, float32).
4. Encadear o APO original (Realtek, Dolby etc.) sem perder som nem efeito.
5. Recarregar sem reiniciar o PC: reiniciar `Audiosrv`, ou desligar e ligar o aparelho.
6. Permissão no `FxProperties`: aceita escrita do administrador ou exige tomar posse.

**Roteiro** (o APO de teste está em `crates/prisma-apo`; `cargo test` ali roda o teste dentro do processo, sem registrar nada):

1. No PC de teste: `cargo build --release` em `crates/prisma-apo`.
2. PowerShell como administrador: `scripts\instalar-teste.ps1 -Aparelho "<parte do nome>"`. Guarda cópia em `C:\ProgramData\Prisma\eq\backup`, registra o APO, põe no lugar SFX e reinicia o áudio. Se a chave `FxProperties` negar acesso, só avisa (resposta do teste 6).
3. Tocar som em dois programas ao mesmo tempo e ler `C:\ProgramData\Prisma\eq\apo.log`: sem log, não carregou (teste 1, sem assinatura e com proteção); uma instância por fluxo e as propriedades de cada uma (teste 2); a linha `LockForProcess` (teste 3).
4. Se não carregou: `scripts\remover-teste.ps1`; instalar de novo com `-SemProtecao`.
5. Repetir com HVCI ligada.
6. `scripts\remover-teste.ps1` devolve o registro como estava.

Chaves do `FxProperties` (conferidas no PC dela, 16/11/2026):

- `{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},5/6/7`: efeito único antigo (SFX, MFX, EFX).
- `{d04e05a6-...},13/14/15`: listas de efeitos (`PKEY_CompositeFX_*`), que valem quando existem. Fones HyperX têm só a `,13`, com o efeito da DTS.
- `{d3993a3f-99c2-4402-b5ec-a92a0367664b},5/6/7`: **modos** suportados (`{C18E2F7E-...}` é o padrão), não efeitos. Uma versão do script pôs o nosso CLSID ali por engano: não carregou e deixou o "Beyond TV" (Dolby Atmos) mudo até remover.

**Teste 1, em parte (16/11/2026, fones HyperX, Windows 26300):**

- Sem assinatura e com `DisableProtectedAudioDG=1`, o audiodg carrega a DLL.
- Cria o APO **agregado** (`CreateInstance` com um IUnknown de fora, pedindo `IUnknown`). O `#[implement]` do windows-rs não agrega: o `prisma-apo` monta o objeto à mão (`Agg`: IUnknown de dentro próprio; tabelas do windows-rs com o IUnknown delegando para o de fora).
- Falta: assinado sem a chave, e com HVCI.

O script acrescenta o nosso no fim da `,13`, depois dos efeitos do aparelho (cobre o teste 4). Sem lista, troca o efeito antigo `,5` pelo de teste.

**Testes 2 a 5 (16/11/2026, mesmo PC e fones):**

- Teste 3: `LockForProcess` recebe float32, 2 canais, 96000 Hz, máscara 0x3, até 1056 quadros por chamada, com buffers de entrada e saída separados (o APO copia). O formato é o do aparelho, não o do programa.
- O audiodg cria muitas instâncias (21 numa sessão). A maioria passa por `Initialize` e pela pergunta de formato e é destruída sem processar (sondagem). As que chegam a `LockForProcess` processam um fluxo do começo ao fim.
- Teste 2: **há uma instância por fluxo.** Com dois programas tocando, as instâncias 19 (56 s) e 21 (53 s) processaram ao mesmo tempo; a 7 processou sem parar os 271 s da sessão (fluxo aberto, provavelmente sons do sistema ou programa em segundo plano). Todas rodam na mesma thread do audiodg.
- Teste 2, limite: `Initialize` traz só o modo (padrão), o aparelho (interface USB e id do endpoint), 86 propriedades do aparelho e 7 de efeitos. **Nada identifica o programa** (nem PID, nem exe, nem sessão).
- EQ por programa é possível, mas exige casar cada instância com a sessão do `IAudioSessionManager2` por outro caminho (hora de início e fim do fluxo contra o estado das sessões). Sem casamento seguro, vale o plano B da seção 2.4.
- Próximo teste: o APO escreve a hora de `LockForProcess`/`UnlockForProcess` numa memória compartilhada, e o Prisma compara com as sessões que começaram e pararam naquele instante.
- Teste 4: o efeito da DTS (`dtsapo64.dll`) continua carregado, e o nosso roda depois dele, com som.
- Teste 5: reiniciar `AudioEndpointBuilder` e depois `Audiosrv` recarrega a lista sem reiniciar o PC.

**Teste 6, em parte:** em `FxProperties` o grupo Administradores só tem `SetValue` e leitura (o dono é o TrustedInstaller). `New-ItemProperty` pede mais direitos e leva "acesso negado". Abrir a chave pedindo só `SetValue | QueryValues` funciona, sem tomar posse. Apagar a chave não é permitido: o remover desfaz valor por valor.

Com "Melhorias de áudio" desligadas (`{1da5d803-d492-4edd-8c23-e0c0ffee7f0e},5 = 1`, `PKEY_AudioEndpoint_Disable_SysFx`), o Windows não carrega efeito nenhum, nem o nosso. Era o caso do "Beyond TV" dela. O Prisma vai precisar ligar isso ao ativar o equalizador e avisar na tela.

**Dolby Atmos:** o "Beyond TV" usa Dolby Atmos, que desliga as Melhorias de áudio. Forçar as Melhorias de áudio e pôr o APO na lista deixou o aparelho mudo e travou a troca do Atmos nas configurações; o remover devolveu tudo (16/11/2026). O equalizador não deve tocar em aparelho com som espacial ativo: a tela avisa e oferece desligar o Atmos primeiro. O teste segue num aparelho comum.

### 2.3 O APO por dentro (`prisma-apo`)

- Tempo real: `APOProcess` não aloca, não trava, não lê arquivo, não entra em pânico. Toda função exportada passa por `catch_unwind`; erro vira "passar o som sem mexer".
- Parâmetros: thread do APO (fora do tempo real) observa `C:\ProgramData\Prisma\eq\` (`ReadDirectoryChangesW`), lê `estado.bin`, calcula coeficientes para a taxa do fluxo e publica por troca atômica de ponteiro. Três buffers prontos antes; o velho é liberado pela thread, nunca no tempo real.
- Transição: perfil novo entra em 20 ms, misturando saída velha e nova.
- Por canal: filtros "todos" + filtros do canal, ganho, atraso (linha alocada no `LockForProcess`, até 50 ms na taxa do fluxo).
- Ganho e limitador (feito): `preamp=` é o ganho geral e pode passar de 0 dB. Limitador de pico no fim (`chain.rs`, `Limiter`) baixa na hora o ganho do quadro, igual em todos os canais, e solta em ~120 ms. Sem antecipação, sem atraso extra; abaixo do máximo não mexe; sem ganho, o volume cheio do Windows passa igual. Vem ligado; `limitador=nao` desliga.
  - Motivo: na soundbar em 2.0, o som do Windows sai bem mais baixo que o dos apps com Dolby.
  - O Equalizer APO não tem limitador; a exportação avisa num comentário quando o ganho passa de 0.
  - Falta a pré-amplificação automática (o pico da curva não passa de 0 dB).
- Proteção (feito): `protecao=sim` liga passa-altas em 20 Hz e passa-baixas em 20 kHz, Butterworth 4ª ordem (24 dB/oitava), antes dos outros filtros.
  - Abaixo de 20 Hz não se ouve, mas o subsônico gasta curso do alto-falante e gera intermodulação nos graves; acima de 20 kHz, o ultrassônico vindo do processamento gera intermodulação e cansa o tweeter.
  - Custo calculado: ~0,2 dB em 30 Hz e ~0,7 dB em 16 kHz. Uma ordem 2 custaria ~0,8 dB em 30 Hz, e um corte em 18 kHz já tiraria brilho (~1,4 dB em 16 kHz).
  - Fontes fracas (fóruns, linearaudio.net/node/542, airwindows.com/ultrasonic); não há norma AES.
- Números: coeficientes e estado do filtro em f64 (TDF-II); restos minúsculos zerados a cada bloco.

`estado.bin` (escrito só pelo Prisma, em `estado.tmp` e trocado atomicamente): versão; blocos `{aparelho, programa (vazio = qualquer), canais, bandas, ganho, atraso}`. Versão diferente da conhecida pelo APO: passa o som sem mexer.

### 2.4 Perfis e regras

- Perfil = texto em `eq\<nome>.txt` na pasta de dados do Prisma, no jeito do AutoEQ (`Filter 1: ON PK Fc 250 Hz Gain -2 dB Q 1.2`), para importar perfis de fone:

  ```
  modo=parametrico
  preamp=-4
  protecao=sim
  Filter 1: ON LSC Fc 80 Hz Gain 3 dB Q 0.7
  Filter 2: ON PK Fc 250 Hz Gain -2 dB Q 1.2
  [C] ganho=2 atraso=0
  Filter 1: ON PK Fc 2500 Hz Gain 2 dB Q 1
  [RL RR] atraso=8
  ```

- Modo gráfico: `grafico=10|15|31` e os ganhos de cada ponto.
- Importar e exportar (`prisma-eq/src/apo.rs`, feito e testado):
  - `Profile::import` aceita o perfil do Prisma ou de outro programa: `config.txt` do Equalizer APO e do Peace (`Preamp`, `Filter` com `Q` ou `BW Oct`, `Channel` com nomes ou números, `Delay` em ms ou amostras, `GraphicEQ`); `ParametricEQ.txt` e `GraphicEQ.txt` do AutoEQ (mesmo do Wavelet); "Filter Settings" do REW.
  - Nunca falha: o que o Prisma não faz (Copy, Include, Device, Convolution, filtros BP/NO/AP/IIR) fica de fora, e um aviso diz a linha.
  - SUB vira LFE; RC vira BC. LS/HS sem Q usam inclinação 0,9 (Equalizer APO).
  - `GraphicEQ` com muitos pontos é lido nas 31 bandas ISO; pontos que já são bandas de 10, 15 ou 31 entram direto.
  - `Profile::to_apo` escreve para Equalizer APO e Peace; proteção e gráfico viram filtros comuns. Ao importar de volta, a proteção é reconhecida; o gráfico volta como paramétrico.
  - O APO de teste lê `perfil.txt` por `import`: um `config.txt` do Equalizer APO salvo com esse nome vale direto; o que ficou de fora aparece no `apo.log`.
  - Página: **Importar…** e **Exportar…** no cartão do perfil; a importação mostra o que entrou e o que ficou de fora antes de aplicar.
- Config (`src/config.rs`, linhas como `snd_app`):
  - `eq_dev=<id do aparelho>|<perfil>`
  - `eq_app=<exe>|<perfil>|<quando>`; `quando` = `sempre` (só se o teste 2 der certo), `foco`, `tocando`.
- Perfil por jogo, pelo Launcher (feito; plano B: enquanto o jogo está aberto, vale para todo o som do aparelho):
  - barra do jogo mostra **Padrão** e os perfis do aparelho de saída do jogo (o escolhido para ele, senão o padrão do Windows no momento);
  - escolha com `SetOption` / `OptionValue::EqProfile` (capacidade `sound.eq`; lista em `Options.eq_profiles`);
  - o Prisma guarda `eq_app=<exe>|<perfil>` (sem `quando`, que fica para a aba Programas) e, com o jogo aberto, copia `C:\ProgramData\Prisma\eq\perfis\<guid>\<perfil>.txt` para `jogo-<guid>.txt`;
  - o APO prefere `jogo-<guid>.txt` a `perfil-<guid>.txt` e troca ao vivo, com mistura de 20 ms; jogo fechado: o arquivo sai e o aparelho volta ao perfil dele.
  - Código: `src/sys/eq.rs`, `eq_tick` e `eq_device` em `src/app.rs`.
- Qual vale (função pura `eq::active`, testada):
  1. Teste 2 deu certo: o perfil do programa vai no bloco daquele programa e vale **só no som dele**, ao mesmo tempo que os outros programas usam o do aparelho.
  2. Plano B: o perfil do aparelho troca enquanto o programa está em foco (ou tocando); programa com saída própria (rota da aba Programas) tem o perfil fixo naquela saída.
  3. Senão, o perfil do aparelho.

### 2.5 Canais 5.1 e 7.1

- Detectar: máscara do aparelho → nomes na ordem dos bits (L, R, C, LFE, RL, RR, …, SL, SR). Cartão: "48 kHz · 8 canais". Estéreo: o cartão de canais some.
- EQ por canal: clicar numa caixa edita só ela; soma com "Todos". Ganho e atraso por canal, com "1 ms ≈ 34 cm".
- Testar: ruído rosa de 1 s só naquele canal.
- Trocar 5.1↔7.1 é do Windows (a Microsoft diz que programas só leem); o botão abre `mmsys.cpl`.
- Depois, se ela quiser: gerência de graves (corte nas caixas, graves para o LFE), estéreo → 5.1, troca de canais. O DSP comporta (matriz de mistura antes dos filtros).

### 2.6 Instalação, com consentimento

1. Sem nada instalado, nada muda. A aba mostra o cartão de consentimento: o que faz, que entra no motor de áudio do Windows, que pede administrador uma vez, quais aparelhos, e os limites.
2. Nada é baixado: `prisma_apo.dll` vai no pacote, em `Program Files\Prisma` (que o `audiodg` lê). Versão portátil: sem equalizador, e diz por quê.
3. Uma cópia de administrador (`prisma.exe --eq=install:<ids>`, como o `--hidhide=` do `main.rs`), com o pedido do Windows:
   - registra a classe COM e a chave de `AudioProcessingObjects`;
   - cria `C:\ProgramData\Prisma\eq\` com escrita para a conta dela e leitura para o serviço de áudio;
   - em cada aparelho escolhido: guarda os valores originais do `FxProperties` (em `ProgramData\Prisma\eq\original.txt` e no registro, para sobreviver se um sumir), põe o nosso CLSID nos lugares SFX/MFX e anota o CLSID original para encadear;
   - liga `DisableProtectedAudioDG` **só se** a decisão abaixo for essa, e anota o valor anterior;
   - reinicia `Audiosrv` (ou pede reinício, conforme o teste 5).
4. Daí em diante o Prisma grava só o `estado.bin`, sem administrador.
5. Marcar e desmarcar aparelhos: a mesma cópia de administrador, com outra lista.
6. Remover (botão, com pergunta, e na desinstalação pelo `uninstall_as_admin`): devolve cada `FxProperties` como estava, devolve `DisableProtectedAudioDG`, apaga a classe e a pasta, reinicia o áudio.
7. Driver de áudio atualizado apagou o nosso CLSID do aparelho: o cartão avisa "o equalizador saiu deste aparelho", com **Pôr de novo**.
8. Emergência: se o som sumir depois de instalar, o botão **Tirar de todos os aparelhos** e `prisma.exe --eq=remove` fazem o passo 6.

**Assinatura: decidida depois do teste 1 da seção 2.2** (decisão dela, 16/11/2026):

- (a) Assinar `prisma_apo.dll` (certificado de assinatura de código, por exemplo Azure Trusted Signing, pago por mês). Se o teste 1 mostrar que o caminho protegido aceita assinatura comum, não precisa mexer em `DisableProtectedAudioDG`.
- (b) Não assinar e ligar `DisableProtectedAudioDG=1`, como o Equalizer APO. Grátis; afrouxa a proteção do áudio com DRM no PC todo (o cartão de consentimento diz isso).

### 2.7 A tela (aba Equalizador da página Som)

Mock-up: `docs/mockup-equalizador.html`.

1. Aparelho de saída (padrão = saída padrão do Windows), estado ("EQ ativo" / "fora deste aparelho"), taxa e canais.
2. Perfil do aparelho: lista, Novo, Renomear, Duplicar, Importar (AutoEQ).
3. Motor: aparelhos com o equalizador, **Aparelhos…**, **Remover**.
4. Curva: 20 Hz a 20 kHz em escala log, ±15 dB; arrastar ponto (frequência e ganho), roda (Q), clique duplo cria banda; tabela de bandas embaixo; **Paramétrico/Gráfico** (10/15/31 pontos); pré-amplificação com aviso "pode distorcer"; **Comparar sem EQ**.
5. Canais (só com mais de 2): desenho das caixas, ganho, atraso, Testar, link para o Windows.
6. Perfis por programa: programa, quando (sempre / em foco / tocando), perfil; Adicionar pelo `picker` da aba Programas.

### 2.8 Testes

- `prisma-eq` (sem Windows): pico dá o ganho exato em Fc; prateleiras; soma de bandas; gráfico → filtros dentro de 0,5 dB dos pontos; impulso estável (sem NaN, sem explodir) com Q 0,1 e 10 em 44,1 a 192 kHz; atraso exato em amostras; transição sem degrau; **nenhuma alocação** no processar (alocador que conta).
- `prisma-apo` sem instalar: um teste cria a classe no próprio processo, faz `LockForProcess` e passa um arquivo de som; compara com `prisma-eq`. Estado com versão errada ou corrompido = som intacto.
- `sys/eq.rs`: perfis ida e volta; importar AutoEQ real; `active` (programa > foco > tocando > aparelho; programa que fecha devolve o do aparelho); `estado.bin` gerado.
- `sys/eqapo.rs` com `Host` falso: instalar e remover deixam o registro igual ao de antes; aparelho com APO do fabricante; segunda instalação não duplica; desinstalar devolve `DisableProtectedAudioDG` como estava.
- Caso `--test-eq=<pasta>` e foto `--test-page=volume-eq` (lida pelo subagente de fotos).
- No PC de teste: testes da 2.2, latência (não pode somar atraso), CPU do `audiodg`, 5.1/7.1 real com Testar, fone USB e Bluetooth, jogo com anti-cheat.

### 2.9 Docs e manuais (mesmo commit da mudança)

- `docs/MAPA.md`: seção 4.14 (Som), funções e linhas novas; os dois crates.
- `docs/guide/GUIA.md` e `GUIDE.md`, seção Som: aba Equalizador, perfis, por programa, canais, limites (modo exclusivo, melhorias de áudio), como remover e o botão de emergência.
- `README.md` e as 4 traduções: linha na lista de recursos.
- `CHANGELOG.md`; `res/*.tsv` nos 4 idiomas (agente `tradutor`).

### 2.10 Ordem

1. `prisma-eq` com os testes. **Feito (16/11/2026):** filtros PK/LSC/HSC/LPQ/HPQ, gráfico de 10/15/31 bandas, ganho e atraso por canal, perfil em texto (lê AutoEQ), curva para desenhar.
2. APO mínimo e testes da 2.2 no PC de teste. **Feito**, menos assinatura e HVCI.
3. `prisma-apo` completo, testado dentro do processo. **Em parte:**
   - já aplica o perfil (`perfil-<guid>.txt` ou `perfil.txt` em `C:\ProgramData\Prisma\eq`), lido no `LockForProcess`;
   - falta: perfil por programa e `estado.bin` (hoje o APO lê o texto do perfil direto);
   - ouvido nos fones HyperX em 16/11/2026: o perfil de exemplo (graves +8, agudos -10) muda o som;
   - lição: o perfil só vale quando o fluxo recomeça (fechar e abrir o programa), daí a troca ao vivo;
   - troca ao vivo feita (`prisma-apo/src/live.rs`): uma thread por fluxo olha o arquivo a cada 250 ms, monta a corrente nova e entrega por `try_lock`; o tempo real mistura velha e nova por 20 ms e devolve a velha para liberar (nada aloca nem libera no tempo real).
4. `sys/eqapo.rs` (instalar, remover, emergência).
5. Aba Equalizador: curva, bandas, perfil do aparelho, consentimento.
6. Perfis por programa (`eq_tick`).
7. Canais 5.1/7.1 e Testar.
8. Docs, traduções, fotos.

Riscos:

- APO com defeito tira o som do aparelho (por isso `catch_unwind`, passagem direta e remoção de emergência).
- Atualização do Windows mudar as regras de APO de terceiros.
- Teste 2 dar negativo: fica o plano B, que já cobre jogo em foco e player de música.

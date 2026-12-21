//! Quem assiste: recebe o vídeo e o som, decodifica na GPU e mostra numa janela.
//! Com a permissão, o mouse e o teclado da janela vão para o host, e os controles daqui viram
//! controles virtuais lá (só com a janela em primeiro plano, a não ser pela opção).
//! As opções vêm de `cliente.txt` (página Compartilhar tela, aba Cliente); as variáveis
//! `PRISMA_PAD_BACKGROUND`, `PRISMA_PAD_KEYS`, `PRISMA_MUTE` e `PRISMA_444` ainda valem por cima.
//! Atalhos padrão: Ctrl+Alt+Shift+F tela cheia (F11 também, sem a permissão de teclado),
//! Ctrl+Alt+Shift+P o menu da conexão, Ctrl+Alt+End o Ctrl+Alt+Del. Fechar a janela avisa o host.

use std::collections::VecDeque;
use std::net::{ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicIsize, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Media::timeBeginPeriod;
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Input::*;
use windows::Win32::UI::Input::XboxController::*;
use windows::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::*;

use super::*;
use crate::capture::decoder::{can_decode, Decoded, Decoder};
use crate::capture::live_enc::VideoFmt;
use crate::capture::mux::{Codec, Pkt};
use crate::capture::{d3d, sound, D3d};

struct Frame {
    key: bool,
    pts: i64,
    data: Vec<u8>,
}

enum Event {
    Info { codec: VideoCodec, w: u32, h: u32, fps: u32, perms: u8, hdr10: bool, yuv444: bool, priority: u8, deep: bool },
    Frame(Frame),
    /// Um quadro do PyroWave: os pacotes que chegaram (todos, ou o que deu antes do próximo quadro).
    Wave { pts: i64, parts: Vec<Vec<u8>> },
    /// Cursor local: o do host está à vista ou não, o cursor padrão (0: nenhum) e, quando mudou, o
    /// formato novo.
    Cursor { visible: bool, std: u8, shape: Option<super::pointer::Shape> },
    /// O jogo do host prendeu o cursor (mouse relativo) ou soltou.
    Relative(bool),
}

/// O que o host disse de um controle daqui: jogador (0 sem vaga), vaga do XInput lá e motivo.
#[derive(Clone, Copy, PartialEq)]
struct PadView {
    player: u8,
    slot: u8,
    why: u8,
}

const NO_PAD: PadView = PadView { player: 0, slot: 255, why: PAD_OK };

/// O que a linha de recepção divide com a janela.
struct Shared {
    queue: Mutex<VecDeque<Event>>,
    wake: isize,
    quit: AtomicBool,
    /// O canal fechou do outro lado (só na internet).
    closed: AtomicBool,
    /// O decodificador falhou: espera um quadro-chave.
    want_key: AtomicBool,
    /// Quadros perdidos que o host consertou sem quadro-chave.
    recovered: AtomicU32,
    got_info: AtomicBool,
    /// Ida e volta da rede, em 100 ns, da melhor medida recente.
    rtt: AtomicI64,
    /// Relógio do host menos o daqui, em 100 ns.
    offset: AtomicI64,
    lost: AtomicU32,
    /// Medidor detalhado aberto: o Ping pede o uso da GPU do host, que chega aqui.
    detail: AtomicBool,
    host_gpu: Mutex<Option<GpuUse>>,
    bytes: AtomicU64,
    spk: Speaker,
    mute: bool,
    audio_lost: AtomicU32,
    audio_blocks: AtomicU32,
    /// Permissões que o host deu, do último Info.
    perms: AtomicU8,
    pads: Mutex<[PadView; PADS]>,
    /// Opções dos controles, que o menu muda durante a conexão.
    pad_background: AtomicBool,
    pad_keys: AtomicBool,
}

/// Junta os pedaços de um quadro (PyroWave).
struct Asm {
    frame: u32,
    count: u16,
    got: u16,
    pts: i64,
    parts: Vec<Option<Vec<u8>>>,
    /// O pacote do PyroWave continua no pedaço seguinte.
    more: Vec<bool>,
}

fn newer(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) > 0
}

#[derive(Default)]
struct RxOut {
    frame: Option<Frame>,
    lost: u32,
    nack: Option<u32>,
}

/// Slot plano pré-alocado para remontagem de quadros padrão sem `Vec<Option<Vec<u8>>>` por datagrama.
#[derive(Default)]
struct FlatAsm {
    active: bool,
    frame: u32,
    count: u16,
    got: u16,
    key: bool,
    pts: i64,
    buf: Vec<u8>,
    offs: Vec<u32>,
    lens: Vec<u16>,
    present: Vec<bool>,
}

impl FlatAsm {
    fn reset(&mut self, frame: u32, count: u16, key: bool, pts: i64) {
        self.active = true;
        self.frame = frame;
        self.count = count;
        self.got = 0;
        self.key = key;
        self.pts = pts;
        self.buf.clear();
        let n = count as usize;
        self.offs.clear();
        self.offs.resize(n, 0);
        self.lens.clear();
        self.lens.resize(n, 0);
        self.present.clear();
        self.present.resize(n, false);
    }

    fn clear(&mut self) {
        self.active = false;
        self.got = 0;
    }

    fn insert(&mut self, idx: usize, data: &[u8]) {
        if !self.present[idx] {
            let off = self.buf.len() as u32;
            self.buf.extend_from_slice(data);
            self.offs[idx] = off;
            self.lens[idx] = data.len() as u16;
            self.present[idx] = true;
            self.got += 1;
        }
    }

    fn assemble(&self, mut out: Vec<u8>) -> Vec<u8> {
        out.clear();
        out.reserve(self.buf.len());
        for i in 0..self.count as usize {
            if self.present[i] {
                let o = self.offs[i] as usize;
                let l = self.lens[i] as usize;
                out.extend_from_slice(&self.buf[o..o + l]);
            }
        }
        out
    }
}

/// Remontagem de quadros no vídeo padrão (`!wave`) com 2 slots planos pré-alocados (zero-alloc por
/// datagrama) para aceitar pacotes reconstruídos pelo FEC mesmo após o quadro seguinte começar.
struct StdRx {
    prev: FlatAsm,
    cur: FlatAsm,
    expect: Option<u32>,
    waiting_key: bool,
    seen_key: bool,
}

impl StdRx {
    fn new() -> Self {
        Self { prev: FlatAsm::default(), cur: FlatAsm::default(), expect: None, waiting_key: true, seen_key: false }
    }

    fn reset(&mut self) {
        self.prev.clear();
        self.cur.clear();
        self.expect = None;
        self.waiting_key = true;
        self.seen_key = false;
    }

    fn evict(&mut self, frame: u32, recover: bool, out: &mut RxOut) {
        let (lost, nack_id) = match self.expect {
            Some(e) if newer(frame.wrapping_add(1), e) => (frame.wrapping_sub(e).wrapping_add(1).min(1000), e),
            _ => (1, frame),
        };
        out.lost += lost;
        self.expect = Some(frame.wrapping_add(1));
        if recover && !self.waiting_key {
            out.nack.get_or_insert(nack_id);
        } else {
            self.waiting_key = true;
        }
    }

    fn finish(&mut self, from_prev: bool, recover: bool, out: &mut RxOut) {
        let (frame, key, pts) = {
            let a = if from_prev { &self.prev } else { &self.cur };
            (a.frame, a.key, a.pts)
        };
        if let Some(e) = self.expect.filter(|&e| newer(frame, e)) {
            out.lost += frame.wrapping_sub(e).min(1000);
            if !key {
                if recover && !self.waiting_key {
                    out.nack.get_or_insert(e);
                } else {
                    self.waiting_key = true;
                }
            }
        }
        self.expect = Some(frame.wrapping_add(1));
        if key {
            self.waiting_key = false;
            self.seen_key = true;
        }
        if !self.waiting_key {
            let a = if from_prev { &self.prev } else { &self.cur };
            let data = a.assemble(Vec::with_capacity(a.buf.len()));
            out.frame = Some(Frame { key, pts, data });
        } else if self.seen_key {
            out.lost += 1;
        }
        if from_prev {
            self.prev.clear();
        } else {
            self.cur.clear();
            self.prev.clear();
        }
    }

    fn push(&mut self, frame: u32, idx: u16, count: u16, key: bool, pts: i64, data: &[u8], recover: bool) -> RxOut {
        let mut out = RxOut::default();
        if count == 0 || idx >= count {
            return out;
        }
        if let Some(e) = self.expect.filter(|&e| newer(e, frame)) {
            if key && e.wrapping_sub(frame) > 64 {
                self.reset();
            } else {
                return out;
            }
        }
        let is_prev = if self.cur.active && self.cur.frame == frame {
            false
        } else if self.prev.active && self.prev.frame == frame {
            true
        } else if !self.cur.active {
            self.cur.reset(frame, count, key, pts);
            false
        } else if newer(frame, self.cur.frame) {
            if self.prev.active {
                let pf = self.prev.frame;
                self.evict(pf, recover, &mut out);
            }
            std::mem::swap(&mut self.prev, &mut self.cur);
            self.cur.reset(frame, count, key, pts);
            false
        } else if !self.prev.active {
            self.prev.reset(frame, count, key, pts);
            true
        } else if newer(frame, self.prev.frame) {
            let pf = self.prev.frame;
            self.evict(pf, recover, &mut out);
            self.prev.reset(frame, count, key, pts);
            true
        } else {
            return out;
        };

        let complete = {
            let slot_asm = if is_prev { &mut self.prev } else { &mut self.cur };
            if slot_asm.count != count {
                return out;
            }
            slot_asm.insert(idx as usize, data);
            slot_asm.got == slot_asm.count
        };
        if complete {
            self.finish(is_prev, recover, &mut out);
        }
        out
    }
}

fn receive(link: Arc<dyn Link>, hello: Vec<u8>, sh: Arc<Shared>) {
    let mut buf = vec![0u8; 2048];
    let mut out = Vec::with_capacity(64);
    let mut cur: Option<Asm> = None;
    let mut expect: Option<u32> = None;
    let mut std_rx = StdRx::new();
    let mut last_req = Instant::now() - Duration::from_secs(1);
    let mut last_ping = Instant::now() - Duration::from_secs(1);
    let mut last_hello = Instant::now() - Duration::from_secs(2);
    // Medidas recentes de ida e volta, com a diferença de relógio de cada uma.
    let mut samples: VecDeque<(i64, i64)> = VecDeque::new();
    let mut audio_next: Option<u32> = None;
    // O host se recupera de perda sem quadro-chave (NVENC direto).
    let mut recover = false;
    // PyroWave: cada quadro vale sozinho; um quadro incompleto ainda vai para a tela.
    let mut wave = false;
    // Última assinatura de fluxo recebida em `Msg::Info`: qualquer troca (incluindo rebaixamento/promoção
    // Dual-Tier) reseta o remontador e o FEC para nunca misturar nem descartar quadros da camada nova.
    let mut last_stream: Option<(VideoCodec, u32, u32, u32, bool, bool, bool)> = None;
    // Área de transferência, aberta quando o host dá a permissão.
    let mut clip: Option<super::clip::Clip> = None;
    let mut clip_in = super::clip::Pieces::default();
    let mut pointer = super::pointer::Receiver::default();
    let mut clip_id = 0u16;
    // O texto copiado aqui só vai quando a janela de assistir está na frente (ou esteve até 2 s
    // antes, para o Ctrl+C dentro dela valer): o host não lê o que se copia com ela atrás.
    let mut clip_out: Option<String> = None;
    // Imagem ou arquivos copiados aqui: a mesma regra da janela na frente.
    let mut rich_out: Option<Arc<Vec<u8>>> = None;
    let mut rich = super::clip::Rich::default();
    let mut last_front = Instant::now() - CLIP_FRONT;
    // FEC: os pedaços de vídeo que a paridade refez entram aqui e passam pelo mesmo caminho dos que
    // chegaram pela rede, antes do próximo pacote (e antes de um Nack).
    let mut fec = FecRx::default();
    let mut opus = OpusDecoder::default();
    let mut surround_dec: Option<SurroundDecoder> = None;
    let mut fixed_slab = super::fec::PacketSlab::default();
    let mut fixed_pos = 0usize;
    // Fila e perda do vídeo, mandadas ao host para ele ajustar a taxa (host antigo ignora).
    let mut meter = super::rate::Meter::default();

    let push = |e: Event| {
        sh.queue.lock().unwrap().push_back(e);
        unsafe {
            let _ = SetEvent(HANDLE(sh.wake as *mut _));
        }
    };

    while !sh.quit.load(Ordering::Relaxed) {
        if !sh.got_info.load(Ordering::Relaxed) && last_hello.elapsed() > Duration::from_secs(1) {
            link.send(&hello);
            last_hello = Instant::now();
        }
        if last_ping.elapsed() > Duration::from_millis(500) {
            write(&mut out, &Msg::Ping { t: now(), gpu: sh.detail.load(Ordering::Relaxed) });
            link.send(&out);
            last_ping = Instant::now();
        }
        if let Some(r) = meter.report(now()) {
            write(&mut out, &Msg::Rate(r));
            link.send(&out);
        }
        if sh.want_key.swap(false, Ordering::Relaxed) {
            std_rx.waiting_key = true;
        }
        if clip.is_none() && sh.perms.load(Ordering::Relaxed) & COPY != 0 {
            clip = Some(super::clip::start());
        }
        if let Some(c) = &clip {
            while let Ok(t) = c.changed.try_recv() {
                clip_out = Some(t);
            }
            while let Ok(b) = c.rich.try_recv() {
                rich_out = Some(b);
            }
            if unsafe { GetForegroundWindow() }.0 as isize == VIEW_HWND.load(Ordering::Relaxed) {
                last_front = Instant::now();
            }
            if let Some(t) = clip_out.take_if(|_| last_front.elapsed() <= CLIP_FRONT) {
                clip_id = clip_id.wrapping_add(1);
                let pk = super::clip::packets(&t, clip_id);
                for p in pk.iter().chain(pk.iter()) {
                    link.send(p);
                }
            }
            if let Some(b) = rich_out.take_if(|_| last_front.elapsed() <= CLIP_FRONT) {
                clip_id = clip_id.wrapping_add(1);
                rich.offer(clip_id, b, &*link);
            }
            rich.tick(&*link, Instant::now());
        }
        if std_rx.waiting_key && !wave && sh.got_info.load(Ordering::Relaxed) && last_req.elapsed() > Duration::from_millis(150) {
            write(&mut out, &Msg::KeyReq);
            link.send(&out);
            last_req = Instant::now();
        }
        if let Some(permille) = fec.tick(Instant::now()) {
            write(&mut out, &Msg::Loss { permille });
            link.send(&out);
        }
        let n = if let Some(p) = fixed_slab.get(fixed_pos) {
            fixed_pos += 1;
            let len = p.len().min(buf.len());
            buf[..len].copy_from_slice(&p[..len]);
            if fixed_pos >= fixed_slab.len() {
                fixed_slab.clear();
                fixed_pos = 0;
            }
            len
        } else {
            let n = match link.recv(&mut buf, Duration::from_millis(20)) {
                Poll::Got(n) => n,
                Poll::Closed => {
                    sh.closed.store(true, Ordering::Relaxed);
                    unsafe {
                        let _ = SetEvent(HANDLE(sh.wake as *mut _));
                    }
                    break;
                }
                _ => continue,
            };
            sh.bytes.fetch_add(n as u64, Ordering::Relaxed);
            n
        };
        match read(&buf[..n]) {
            // O host desconectou esta pessoa (pela página dele, ou banida).
            Some(Msg::Bye) => {
                eprintln!("o outro PC encerrou a conexão");
                sh.closed.store(true, Ordering::Relaxed);
                unsafe {
                    let _ = SetEvent(HANDLE(sh.wake as *mut _));
                }
                break;
            }
            Some(Msg::Info { codec, w, h, fps, perms, recover: r, hdr10, yuv444, priority, deep }) => {
                if !sane_video(w, h, fps) {
                    eprintln!("vídeo do host recusado: {w}x{h} a {fps} FPS");
                    continue;
                }
                recover = r;
                let now_wave = codec == VideoCodec::Wave;
                let stream_sig = (codec, w, h, fps, hdr10, yuv444, deep);
                if now_wave != wave || last_stream.is_some_and(|prev| prev != stream_sig) {
                    cur = None;
                    expect = None;
                    std_rx.reset();
                    fec = FecRx::default();
                    fixed_slab.clear();
                    fixed_pos = 0;
                }
                last_stream = Some(stream_sig);
                wave = now_wave;
                sh.got_info.store(true, Ordering::Relaxed);
                sh.perms.store(perms, Ordering::Relaxed);
                push(Event::Info { codec, w, h, fps, perms, hdr10, yuv444, priority, deep });
            }
            Some(Msg::Clip { id, part, parts, data }) => {
                if let (Some(c), Some(t)) = (&clip, clip_in.add(id, part, parts, data)) {
                    let _ = c.set.send(t);
                }
            }
            Some(m @ (Msg::ClipOffer { .. } | Msg::ClipWant { .. } | Msg::ClipData { .. })) => {
                if let Some(c) = &clip {
                    if let Some(b) = rich.on(&m, &*link) {
                        let _ = c.set_rich.send(b);
                    }
                }
            }
            Some(Msg::Cursor { shape, visible, std, part, parts, data }) => {
                if let Some((visible, std, shape)) = pointer.on(shape, visible, std, part, parts, data) {
                    push(Event::Cursor { visible, std, shape });
                }
            }
            Some(Msg::Mouse { relative }) => push(Event::Relative(relative)),
            Some(Msg::Rumble { pad, low, high }) => {
                if pad < 4 {
                    let v = XINPUT_VIBRATION { wLeftMotorSpeed: low as u16 * 257, wRightMotorSpeed: high as u16 * 257 };
                    unsafe {
                        XInputSetState(pad as u32, &v);
                    }
                }
            }
            Some(Msg::PadInfo { pad, player, slot, why }) => {
                if let Some(p) = sh.pads.lock().unwrap().get_mut(pad as usize) {
                    let new = PadView { player, slot, why };
                    if *p != new {
                        match player {
                            0 => eprintln!("controle {}: {}", pad + 1, pad_why(why)),
                            n => eprintln!("controle {}: jogador {n} no host", pad + 1),
                        }
                        *p = new;
                    }
                }
            }
            Some(Msg::Audio { seq, data, .. }) => {
                sh.audio_blocks.fetch_add(1, Ordering::Relaxed);
                if let Some(n) = audio_next {
                    let gap = seq.wrapping_sub(n);
                    if gap > 0 && gap < 1000 {
                        sh.audio_lost.fetch_add(gap, Ordering::Relaxed);
                    }
                }
                audio_next = Some(seq.wrapping_add(1));
                if sh.spk.channels.load(Ordering::Relaxed) != 2 {
                    sh.spk.channels.store(2, Ordering::Release);
                    sh.spk.audio.lock().unwrap().clear();
                }
                if !sh.mute {
                    push_audio_capped(&mut sh.spk.audio.lock().unwrap(), 2, data.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])));
                }
            }
            Some(Msg::Opus { seq, data, .. }) => {
                sh.audio_blocks.fetch_add(1, Ordering::Relaxed);
                if let Some(n) = audio_next {
                    let gap = seq.wrapping_sub(n);
                    if gap > 0 && gap < 1000 {
                        sh.audio_lost.fetch_add(gap, Ordering::Relaxed);
                    }
                }
                audio_next = Some(seq.wrapping_add(1));
                if sh.spk.channels.load(Ordering::Relaxed) != 2 {
                    sh.spk.channels.store(2, Ordering::Release);
                    sh.spk.audio.lock().unwrap().clear();
                }
                let pcm = opus.decode(seq, data);
                if !sh.mute {
                    push_audio_capped(&mut sh.spk.audio.lock().unwrap(), 2, pcm);
                }
            }
            Some(Msg::OpusMulti { seq, channels, data, .. }) if matches!(channels, 2 | 6 | 8) => {
                sh.audio_blocks.fetch_add(1, Ordering::Relaxed);
                if let Some(n) = audio_next {
                    let gap = seq.wrapping_sub(n);
                    if gap > 0 && gap < 1000 {
                        sh.audio_lost.fetch_add(gap, Ordering::Relaxed);
                    }
                }
                audio_next = Some(seq.wrapping_add(1));
                if surround_dec.as_ref().is_none_or(|d| d.channels() != channels) {
                    surround_dec = SurroundDecoder::new(channels);
                    sh.spk.channels.store(channels, Ordering::Release);
                    sh.spk.audio.lock().unwrap().clear();
                }
                if let Some(dec) = &mut surround_dec {
                    let pcm = dec.decode(seq, data);
                    if !sh.mute {
                        push_audio_capped(&mut sh.spk.audio.lock().unwrap(), channels as usize, pcm);
                    }
                }
            }
            Some(Msg::Pong { t, host, gpu }) => {
                *sh.host_gpu.lock().unwrap() = gpu;
                let back = now();
                let rtt = back - t;
                samples.push_back((rtt, host - (t + back) / 2));
                if samples.len() > 20 {
                    samples.pop_front();
                }
                if let Some(&(r, o)) = samples.iter().min_by_key(|s| s.0) {
                    sh.rtt.store(r, Ordering::Relaxed);
                    sh.offset.store(o, Ordering::Relaxed);
                }
            }
            Some(Msg::Fec { frame, pts, key, count, idx, rec, data }) => {
                fec.parity_into(frame, count, idx, rec, key, pts, data, &mut fixed_slab);
            }
            Some(Msg::Video { key, more, idx, count, frame, pts, data }) => {
                if count == 0 || idx >= count {
                    continue;
                }
                if !wave {
                    fec.data_into(frame, count, idx, key, pts, data, &mut fixed_slab);
                }
                meter.video(frame, count, pts, data.len(), now());
                if wave {
                    if let Some(e) = expect.filter(|&e| newer(e, frame)) {
                        // Quadro-chave muito atrás do esperado: o host recomeçou o vídeo (outros quadros
                        // por segundo, outra opção) e a contagem voltou. No PyroWave, todo quadro vale como chave.
                        if e.wrapping_sub(frame) <= 64 {
                            continue;
                        }
                        expect = None;
                        cur = None;
                    }
                    // Chegou pedaço de um quadro mais novo: o anterior vai como está (o PyroWave
                    // preenche o que faltou com menos detalhe). Nada de pedir quadro-chave.
                    if cur.as_ref().is_some_and(|a| a.frame != frame) {
                        if !newer(frame, cur.as_ref().unwrap().frame) {
                            continue;
                        }
                        let a = cur.take().unwrap();
                        sh.lost.fetch_add(1, Ordering::Relaxed);
                        expect = Some(a.frame.wrapping_add(1));
                        push(Event::Wave { pts: a.pts, parts: super::wave::join(a.parts, &a.more) });
                    }
                    // Quadros que não mandaram nenhum pedaço.
                    if let (None, Some(e)) = (&cur, expect.filter(|&e| e != frame)) {
                        sh.lost.fetch_add(frame.wrapping_sub(e).min(1000), Ordering::Relaxed);
                    }
                    // Um pedaço que não chegou conta como "continua": o fim do pacote dele não sai como pacote inteiro.
                    let a = cur.get_or_insert_with(|| Asm { frame, count, got: 0, pts, parts: vec![None; count as usize], more: vec![true; count as usize] });
                    if a.count != count {
                        continue;
                    }
                    if a.parts[idx as usize].is_none() {
                        a.parts[idx as usize] = Some(data.to_vec());
                        a.more[idx as usize] = more;
                        a.got += 1;
                    }
                    if a.got == a.count {
                        let a = cur.take().unwrap();
                        expect = Some(a.frame.wrapping_add(1));
                        push(Event::Wave { pts: a.pts, parts: super::wave::join(a.parts, &a.more) });
                    }
                } else {
                    let r = std_rx.push(frame, idx, count, key, pts, data, recover);
                    if r.lost > 0 {
                        sh.lost.fetch_add(r.lost, Ordering::Relaxed);
                    }
                    if let Some(f) = r.nack {
                        write(&mut out, &Msg::Nack { frame: f });
                        link.send(&out);
                        sh.recovered.fetch_add(1, Ordering::Relaxed);
                    }
                    if let Some(f) = r.frame {
                        push(Event::Frame(f));
                    }
                }
            }
            _ => {}
        }
    }
}

/// Limite superior da fila PCM de reprodução (1 s a 48 kHz) para impedir crescimento sem fim
/// caso a saída WASAPI esteja temporariamente indisponível.
const AUDIO_QUEUE_MAX_FRAMES: usize = 48_000;

fn push_audio_capped<I: IntoIterator<Item = i16>>(q: &mut VecDeque<i16>, ch: usize, samples: I) {
    let ch = ch.max(1);
    q.extend(samples);
    let max_samples = AUDIO_QUEUE_MAX_FRAMES * ch;
    if q.len() > max_samples {
        let excess = q.len() - max_samples;
        // Remove sempre múltiplos exatos de `ch` para preservar o alinhamento dos canais.
        let drop_samples = excess.div_ceil(ch) * ch;
        let n = drop_samples.min(q.len());
        q.drain(..n);
    }
}

/// O som que chega, a caminho da saída padrão (estéreo, 5.1 ou 7.1). Serve ao Assistir e ao Só o som.
pub(super) struct Speaker {
    /// Som recebido esperando para tocar, em amostras de 16 bits intercaladas.
    pub(super) audio: Mutex<VecDeque<i16>>,
    /// Calado pelo menu ou pela opção: o som chega e é jogado fora.
    pub(super) silenced: AtomicBool,
    /// Vezes que o som acabou antes do próximo bloco chegar.
    pub(super) underruns: AtomicU32,
    /// Som no buffer na hora de tocar, em quadros, para saber a latência do som.
    pub(super) fill: AtomicU32,
    /// Número de canais atual (2 estéreo, 6 surround 5.1, 8 surround 7.1).
    pub(super) channels: AtomicU8,
}

impl Speaker {
    pub(super) fn new(silenced: bool) -> Self {
        Self {
            audio: Mutex::new(VecDeque::new()),
            silenced: AtomicBool::new(silenced),
            underruns: AtomicU32::new(0),
            fill: AtomicU32::new(0),
            channels: AtomicU8::new(2),
        }
    }
}

fn play(sh: Arc<Shared>) {
    play_until(&sh.spk, &sh.quit, "");
}

/// Toca o som recebido na saída `id` (vazio: a padrão), com o menor período que o Windows deixa, até `quit`.
/// Se a saída some (fone USB ou headset tirado), abre de novo a cada segundo; enquanto isso a
/// fila é jogada fora, para não crescer sem fim.
pub(super) fn play_until(spk: &Speaker, quit: &AtomicBool, id: &str) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok(ev) = CreateEventW(None, false, false, None) else { return eprintln!("som: sem evento") };
        let mut last = String::new();
        while !quit.load(Ordering::Relaxed) {
            match play_loop(spk, quit, id, ev) {
                // Troca de layout (estéreo <-> 5.1/7.1): reabre a saída WASAPI imediatamente.
                Ok(true) => continue,
                Ok(false) => break,
                Err(e) => {
                    let msg = format!("{e:?}");
                    if msg != last {
                        eprintln!("som: {msg}");
                        last = msg;
                    }
                    spk.audio.lock().unwrap().clear();
                    for _ in 0..10 {
                        if quit.load(Ordering::Relaxed) {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
            }
        }
        let _ = CloseHandle(ev);
    }
}

unsafe fn play_loop(sh: &Speaker, quit: &AtomicBool, id: &str, ev: HANDLE) -> Result<bool> {
    let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    let dev = if id.is_empty() { en.GetDefaultAudioEndpoint(eRender, eConsole)? } else { en.GetDevice(&HSTRING::from(id))? };
    let open_ch = sh.channels.load(Ordering::Acquire).max(2);
    let f = if open_ch >= 6 { super::audio_dsp::pcm_format(open_ch as u16) } else { sound::format() };
    let mut client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
    let mut low = false;
    if let Ok(c3) = client.cast::<IAudioClient3>() {
        let (mut def, mut fund, mut min, mut max) = (0, 0, 0, 0);
        if c3.GetSharedModeEnginePeriod(&f.Format, &mut def, &mut fund, &mut min, &mut max).is_ok() {
            low = c3.InitializeSharedAudioStream(AUDCLNT_STREAMFLAGS_EVENTCALLBACK, min, &f.Format, None).is_ok();
        }
    }
    if !low {
        client = dev.Activate(CLSCTX_ALL, None)?;
        let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 100_000, 0, &f.Format, None)?;
    }
    client.SetEventHandle(ev)?;
    let size = client.GetBufferSize()?;
    let render: IAudioRenderClient = client.GetService()?;
    client.Start()?;
    let ch = open_ch as usize;
    let mut resampler = super::audio_dsp::AdaptiveResampler::new(ch, super::audio_dsp::AUDIO_TARGET_FRAMES);
    let mut reopen = false;
    while !quit.load(Ordering::Relaxed) {
        // Troca limpa de canais (ex.: estéreo <-> 5.1/7.1): sai do laço para reabrir no formato certo.
        if sh.channels.load(Ordering::Acquire).max(2) != open_ch {
            reopen = true;
            break;
        }
        let _ = WaitForSingleObject(ev, 100);
        let pad = client.GetCurrentPadding()?;
        let free = size.saturating_sub(pad);
        if free == 0 {
            continue;
        }
        let ptr = render.GetBuffer(free)? as *mut f32;
        let out = std::slice::from_raw_parts_mut(ptr, free as usize * ch);
        let mut q = sh.audio.lock().unwrap();
        let have = q.len() / ch;
        sh.fill.store((have as u32).wrapping_add(pad), Ordering::Relaxed);
        if sh.silenced.load(Ordering::Relaxed) {
            q.clear();
            resampler.reset();
            drop(q);
            out.fill(0.0);
            render.ReleaseBuffer(free, 0)?;
            continue;
        }
        let (_, underrun) = resampler.render(&mut q, out);
        drop(q);
        if underrun {
            sh.underruns.fetch_add(1, Ordering::Relaxed);
        }
        render.ReleaseBuffer(free, 0)?;
    }
    let _ = client.Stop();
    Ok(reopen)
}

/// Mouse e teclado da janela, guardados pela função da janela até a próxima volta.
struct Keys {
    keyboard: bool,
    mouse: bool,
    /// O teclado vira controle: as teclas do mapa não vão como teclado.
    pad_keys: bool,
    video: (u32, u32),
    pending: Vec<Input>,
    held: Vec<(u16, bool)>,
    buttons: [bool; 5],
    /// Ctrl+Alt+End aqui pede Ctrl+Alt+Del lá (o Windows não deixa a janela ver o Ctrl+Alt+Del).
    sas: bool,
    /// O atalho do menu foi apertado.
    menu: bool,
    key_menu: opts::Keys,
    key_full: opts::Keys,
    key_cad: opts::Keys,
    key_disc: opts::Keys,
    key_imm: opts::Keys,
    key_meter: opts::Keys,
    key_sound: opts::Keys,
    /// Atalhos apertados que a volta da janela ainda vai fazer.
    acts: Vec<hud::Pick>,
    /// Modo imersivo: bit 1 o mouse fica na janela, bit 2 o Alt+Tab e a tecla Windows vão ao host,
    /// bit 4 (Tudo) todas as teclas vão, menos os atalhos de quem assiste.
    immersive: u8,
    /// Mouse relativo no ar: o movimento vai como deslocamento do mouse cru, não como posição.
    rel: bool,
    /// Arquivos arrastados diretamente sobre a janela do visualizador (`WM_DROPFILES`).
    dropped: Vec<String>,
}

static KEYS: Mutex<Keys> = Mutex::new(Keys {
    keyboard: false,
    mouse: false,
    pad_keys: false,
    video: (0, 0),
    pending: Vec::new(),
    held: Vec::new(),
    buttons: [false; 5],
    sas: false,
    menu: false,
    key_menu: (0, 0),
    key_full: (0, 0),
    key_cad: (0, 0),
    key_disc: (0, 0),
    key_imm: (0, 0),
    key_meter: (0, 0),
    key_sound: (0, 0),
    acts: Vec::new(),
    immersive: 0,
    rel: false,
    dropped: Vec::new(),
});

/// A janela de quem assiste, para o gancho do teclado e para a área de transferência.
static VIEW_HWND: AtomicIsize = AtomicIsize::new(0);
/// Cursor local: o cursor daqui com o formato do host, enquanto ele está à vista lá (0: nenhum).
static LOCAL_NOW: AtomicIsize = AtomicIsize::new(0);

/// Soma ao último deslocamento ainda não mandado: o pacote leva só os 16 eventos mais novos.
fn push_rel(pending: &mut Vec<Input>, dx: i32, dy: i32) {
    if dx == 0 && dy == 0 {
        return;
    }
    if let Some(Input::Rel { dx: a, dy: b }) = pending.last_mut() {
        if let (Ok(x), Ok(y)) = (i16::try_from(*a as i32 + dx), i16::try_from(*b as i32 + dy)) {
            (*a, *b) = (x, y);
            return;
        }
    }
    let c = |v: i32| v.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
    pending.push(Input::Rel { dx: c(dx), dy: c(dy) });
}

/// O centro do vídeo na tela, num retângulo de um pixel: no relativo o cursor daqui fica ali.
unsafe fn video_center(h: HWND) -> RECT {
    let (w, hh) = client_size(h);
    let v = KEYS.lock().unwrap().video;
    let r = video_rect(v.0, v.1, w, hh);
    let mut p = POINT { x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2 };
    let _ = ClientToScreen(h, &mut p);
    RECT { left: p.x, top: p.y, right: p.x + 1, bottom: p.y + 1 }
}

/// O ponteiro está em cima da área da imagem desta janela.
unsafe fn over_window(h: HWND) -> bool {
    let mut p = POINT::default();
    if GetCursorPos(&mut p).is_err() || WindowFromPoint(p) != h {
        return false;
    }
    let _ = ScreenToClient(h, &mut p);
    let (w, hh) = client_size(h);
    p.x >= 0 && p.y >= 0 && (p.x as u32) < w && (p.y as u32) < hh
}

/// Quantas vezes a imagem desta janela é o vídeo: o cursor local escala junto. 1 antes de se saber
/// o tamanho do vídeo.
unsafe fn video_zoom(h: HWND) -> f64 {
    let (w, hh) = client_size(h);
    let (iw, ih) = KEYS.lock().unwrap().video;
    if iw == 0 {
        return 1.0;
    }
    let r = video_rect(iw, ih, w, hh);
    (r.right - r.left) as f64 / iw as f64
}

/// Põe o cursor local (ou nenhum) na janela, se o mouse está em cima dela.
unsafe fn show_local(hwnd: HWND, cursor: Option<HCURSOR>) {
    LOCAL_NOW.store(cursor.map_or(0, |c| c.0 as isize), Ordering::Relaxed);
    let mut p = POINT::default();
    if KEYS.lock().unwrap().mouse && GetCursorPos(&mut p).is_ok() && WindowFromPoint(p) == hwnd {
        SetCursor(cursor);
    }
}
/// Quanto tempo depois de sair da frente a janela de assistir ainda manda o texto copiado.
const CLIP_FRONT: Duration = Duration::from_secs(2);

/// Modo imersivo: com a janela em primeiro plano, a tecla Windows, o Alt+Tab, o Alt+Esc e o
/// Ctrl+Esc vão para o host em vez de agir aqui. No Tudo, vai qualquer tecla, antes que um atalho
/// de outro programa deste PC a pegue. O Ctrl+Alt+Del o Windows não deixa pegar.
unsafe extern "system" fn immersive_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code >= 0 {
        let k = &*(l.0 as *const KBDLLHOOKSTRUCT);
        let mine = GetForegroundWindow().0 as isize == VIEW_HWND.load(Ordering::Relaxed);
        let alt = k.flags.0 & LLKHF_ALTDOWN.0 != 0;
        let ctrl = GetAsyncKeyState(VK_CONTROL.0 as i32) < 0;
        let vk = VIRTUAL_KEY(k.vkCode as u16);
        let grab = matches!(vk, VK_LWIN | VK_RWIN | VK_SNAPSHOT) || (vk == VK_TAB && alt) || (vk == VK_ESCAPE && (alt || ctrl));
        if mine && k.flags.0 & LLKHF_INJECTED.0 == 0 {
            if let Ok(mut keys) = KEYS.try_lock() {
                let (scan, extended) = (k.scanCode as u16, k.flags.0 & LLKHF_EXTENDED.0 != 0);
                // Ctrl, Alt e Shift (descer e subir) seguem pela janela, que confere os atalhos dela
                // com eles: engolir a subida aqui deixava este PC achando que continuavam apertados,
                // e os atalhos daqui iam para o host. As travas também, para trocarem aqui.
                let passes = matches!(vk, VK_CONTROL | VK_LCONTROL | VK_RCONTROL | VK_MENU | VK_LMENU | VK_RMENU | VK_SHIFT | VK_LSHIFT | VK_RSHIFT | VK_CAPITAL | VK_NUMLOCK);
                // A tecla que desceu para o host sobe para ele, mesmo se um modificador mudou no meio.
                // O Alt vem do estado da tecla: com Ctrl junto, o Windows não marca o LLKHF_ALTDOWN, e
                // os atalhos Ctrl+Alt+Shift daqui iam para o host.
                let all = keys.immersive & 4 != 0
                    && !passes
                    && (keys.held.contains(&(scan, extended)) || !own_key(&keys, (opts::mods_now(ctrl, GetAsyncKeyState(VK_MENU.0 as i32) < 0, GetAsyncKeyState(VK_SHIFT.0 as i32) < 0), vk.0 as u32), scan, extended));
                if keys.keyboard && ((grab && keys.immersive & 2 != 0) || all) {
                    let down = !matches!(w.0 as u32, WM_KEYUP | WM_SYSKEYUP);
                    if down {
                        if !keys.held.contains(&(scan, extended)) {
                            keys.held.push((scan, extended));
                        }
                    } else {
                        keys.held.retain(|x| *x != (scan, extended));
                    }
                    keys.pending.push(Input::Key { scan, extended, down });
                    return LRESULT(1);
                }
            }
        }
    }
    CallNextHookEx(None, code, w, l)
}

/// Os atalhos de quem assiste, para a janela e o gancho do Tudo.
fn set_keys(k: &mut Keys, co: &ClientOpts) {
    (k.key_menu, k.key_full, k.key_cad, k.key_disc, k.key_imm, k.key_meter, k.key_sound) = (co.key_menu, co.key_full, co.key_cad, co.key_disc, co.key_imm, co.key_meter, co.key_sound);
}

/// Tecla que fica com a janela de quem assiste: os atalhos dela e as do teclado como controle.
fn own_key(k: &Keys, combo: opts::Keys, scan: u16, extended: bool) -> bool {
    [k.key_menu, k.key_full, k.key_cad, k.key_disc, k.key_imm, k.key_meter, k.key_sound].iter().any(|c| c.1 != 0 && *c == combo)
        || (k.pad_keys && KEY_PAD.iter().any(|m| (m.0, m.1) == (scan, extended)))
}

/// Área da janela onde está a imagem, com as faixas pretas de fora.
fn video_rect(iw: u32, ih: u32, ow: u32, oh: u32) -> RECT {
    let scale = (ow as f64 / iw.max(1) as f64).min(oh as f64 / ih.max(1) as f64);
    let (dw, dh) = ((iw as f64 * scale).round() as i32, (ih as f64 * scale).round() as i32);
    let (x, y) = ((ow as i32 - dw) / 2, (oh as i32 - dh) / 2);
    RECT { left: x, top: y, right: x + dw, bottom: y + dh }
}

unsafe fn key_event(h: HWND, k: &mut Keys, m: u32, w: WPARAM, l: LPARAM) -> bool {
    let down = m == WM_KEYDOWN || m == WM_SYSKEYDOWN;
    let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
    let alt = GetKeyState(VK_MENU.0 as i32) < 0;
    let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
    let combo = (opts::mods_now(ctrl, alt, shift), w.0 as u32);
    // Só a primeira descida: segurar o atalho não repete (nem reabre o menu que ele fechou).
    let fire = down && l.0 & (1 << 30) == 0;
    if combo == k.key_full {
        if fire {
            toggle_full(h);
            shortcut_used(k);
        }
        return true;
    }
    if combo == k.key_menu {
        if fire {
            k.menu = true;
            shortcut_used(k);
        }
        return true;
    }
    // Os atalhos de quem assiste ficam aqui e não vão para o host.
    for (keys, act) in [(k.key_disc, hud::Pick::Disconnect), (k.key_imm, hud::Pick::ImmersiveToggle), (k.key_meter, hud::Pick::MeterCycle), (k.key_sound, hud::Pick::Sound)] {
        if keys.1 != 0 && combo == keys {
            if fire {
                k.acts.push(act);
                shortcut_used(k);
            }
            return true;
        }
    }
    if k.keyboard && combo == k.key_cad {
        if fire {
            k.sas = true;
            shortcut_used(k);
        }
        return true;
    }
    // Caps e Num Lock trocam aqui; o host acerta os dele pelo estado (a tecla não vai).
    if k.keyboard && matches!(VIRTUAL_KEY(w.0 as u16), VK_CAPITAL | VK_NUMLOCK) {
        if !down {
            k.pending.push(locks_now());
        }
        return true;
    }
    let scan = ((l.0 >> 16) & 0xFF) as u16;
    let extended = (l.0 >> 24) & 1 != 0;
    if k.pad_keys && KEY_PAD.iter().any(|m| (m.0, m.1) == (scan, extended)) {
        return true;
    }
    if !k.keyboard {
        if down && w.0 as u16 == VK_F11.0 {
            toggle_full(h);
            return true;
        }
        return false;
    }
    if down {
        if !k.held.contains(&(scan, extended)) {
            k.held.push((scan, extended));
        }
    } else {
        k.held.retain(|x| *x != (scan, extended));
    }
    k.pending.push(Input::Key { scan, extended, down });
    // Com os dois Shifts apertados, o Windows não manda a subida do primeiro que sobe: ele ficava
    // apertado no host. Ctrl, Alt e Shift que já subiram aqui sobem lá também.
    for (s, e) in stale_mods(&k.held, (scan, extended), |vk| GetKeyState(vk.0 as i32) < 0) {
        eprintln!("teclado: {s:#x} subiu sem aviso do Windows; sobe no host também");
        k.held.retain(|x| *x != (s, e));
        k.pending.push(Input::Key { scan: s, extended: e, down: false });
    }
    true
}

/// Ctrl, Alt e Shift que estão em `held` mas já não estão apertados (`is_down`), fora a tecla deste evento.
fn stale_mods(held: &[(u16, bool)], now: (u16, bool), is_down: impl Fn(VIRTUAL_KEY) -> bool) -> Vec<(u16, bool)> {
    held.iter()
        .copied()
        .filter(|&k| k != now)
        .filter(|&k| {
            let vk = match k {
                (0x2A, false) => VK_LSHIFT,
                (0x36, _) => VK_RSHIFT,
                (0x1D, false) => VK_LCONTROL,
                (0x1D, true) => VK_RCONTROL,
                (0x38, false) => VK_LMENU,
                (0x38, true) => VK_RMENU,
                _ => return false,
            };
            !is_down(vk)
        })
        .collect()
}

/// O que a aba Cliente mudou no arquivo desde a última leitura (`seen` → `new`) e o menu da
/// conexão também tem, como escolhas do menu. Só o que mudou no arquivo: um valor do menu que não
/// chegou a ser gravado (arquivo ocupado) não é desfeito pela releitura.
fn page_picks(seen: &ClientOpts, new: &ClientOpts, co: &ClientOpts) -> Vec<hud::Pick> {
    macro_rules! page {
        ($f:ident) => {
            new.$f != seen.$f && new.$f != co.$f
        };
    }
    [
        (page!(immersive), hud::Pick::Immersive(new.immersive)),
        (page!(fps), hud::Pick::Fps(new.fps)),
        (page!(meter), hud::Pick::Meter(new.meter)),
        // As outras o menu troca: entram só quando ficaram diferentes das da conexão.
        (page!(warn), hud::Pick::Warn),
        (page!(vsync), hud::Pick::Vsync),
        (page!(ask444), hud::Pick::Ask444),
        (page!(ask10), hud::Pick::Ask10),
        (page!(constant), hud::Pick::Constant),
        (page!(pad_background), hud::Pick::PadBackground),
        (page!(pad_keys), hud::Pick::PadKeys),
    ]
    .into_iter()
    .filter(|x| x.0)
    .map(|x| x.1)
    .collect()
}

/// Um atalho daqui disparou com Ctrl, Alt e Shift já apertados no host: uma tecla sem uso antes de
/// soltá-los, senão o Alt+Shift e o Ctrl+Shift trocam o teclado de lá (e o Shift ficava preso).
fn shortcut_used(k: &mut Keys) {
    if !k.held.is_empty() {
        k.pending.push(Input::Mask);
    }
    release_all(k);
}

/// O Caps Lock e o Num Lock deste PC, para o host acertar os dele.
fn locks_now() -> Input {
    let on = |vk: VIRTUAL_KEY| unsafe { GetKeyState(vk.0 as i32) } & 1 != 0;
    Input::Locks { caps: on(VK_CAPITAL), num: on(VK_NUMLOCK) }
}

/// Solta no host tudo que está apertado aqui, quando a janela perde o foco.
fn release_all(k: &mut Keys) {
    let held: Vec<(u16, bool)> = std::mem::take(&mut k.held);
    for (scan, extended) in held {
        k.pending.push(Input::Key { scan, extended, down: false });
    }
    for b in 0..5 {
        if std::mem::take(&mut k.buttons[b]) {
            k.pending.push(Input::Button { button: b as u8, down: false });
        }
    }
}

/// Super-resolução do fabricante no VideoProcessor: a RTX VSR da NVIDIA e a da Intel, pelas extensões
/// e GUIDs que o Chromium usa (`swap_chain_presenter.cc`). A AMD não tem. Devolve o que aconteceu.
unsafe fn super_res(d: &D3d, vc: &ID3D11VideoContext1, vp: &ID3D11VideoProcessor) -> String {
    let vendor = d.dev.cast::<IDXGIDevice>().and_then(|x| x.GetAdapter()).and_then(|a| a.GetDesc()).map_or(0, |x| x.VendorId);
    let (name, hr) = match vendor {
        0x10de => {
            const NV: GUID = GUID::from_values(0xd43ce1b3, 0x1f4b, 0x48ac, [0xba, 0xee, 0xc3, 0xc2, 0x53, 0x75, 0xe6, 0xf7]);
            // Versão 1, método 2 (super-resolução), ligado.
            let s: [u32; 3] = [1, 2, 1];
            ("RTX VSR da NVIDIA", vc.VideoProcessorSetStreamExtension(vp, 0, &NV, 12, s.as_ptr().cast()))
        }
        0x8086 => {
            const INTEL: GUID = GUID::from_values(0xedd1d4b9, 0x8659, 0x4cbc, [0xa4, 0xd6, 0x98, 0x31, 0xa2, 0x16, 0x3a, 0xc3]);
            #[repr(C)]
            struct Ext {
                function: u32,
                param: *const core::ffi::c_void,
            }
            let size = std::mem::size_of::<Ext>() as u32;
            let (version, mode, scale) = (3u32, 1u32, 2u32);
            let ext = |function: u32, value: &u32| Ext { function, param: (value as *const u32).cast() };
            // Versão, modo pré-processamento e, no quadro de entrada, a escala por super-resolução.
            let (a, b, c) = (ext(0x01, &version), ext(0x20, &mode), ext(0x37, &scale));
            let hr = [
                vc.VideoProcessorSetOutputExtension(vp, &INTEL, size, (&a as *const Ext).cast()),
                vc.VideoProcessorSetOutputExtension(vp, &INTEL, size, (&b as *const Ext).cast()),
                vc.VideoProcessorSetStreamExtension(vp, 0, &INTEL, size, (&c as *const Ext).cast()),
            ]
            .into_iter()
            .find(|h| *h < 0)
            .unwrap_or(0);
            ("super-resolução da Intel", hr)
        }
        _ => return format!("a placa (fabricante {vendor:#06x}) não tem"),
    };
    if hr >= 0 {
        format!("{name} ligada")
    } else {
        format!("{name} recusada ({:#010x}; driver antigo ou opção desligada no painel da placa)", hr as u32)
    }
}

/// O formato no título e nos avisos: (HDR10, 4:4:4, 10 bits SDR).
fn fmt_label(v: (bool, bool, bool)) -> &'static str {
    match v {
        (true, true, _) => " 4:4:4 HDR10",
        (true, _, _) => " HDR10",
        (_, true, _) => " 4:4:4",
        (_, _, true) => " 10 bits",
        _ => "",
    }
}

/// Converte o quadro decodificado (NV12 ou P010) para a tela com cache de vistas COM
/// (`ID3D11VideoProcessorInputView` / `OutputView`) para evitar recriação a cada quadro.
struct Scaler {
    vd: ID3D11VideoDevice,
    vc: ID3D11VideoContext1,
    en: ID3D11VideoProcessorEnumerator,
    vp: ID3D11VideoProcessor,
    size: (u32, u32, u32, u32),
    hdr: bool,
    in_views: Vec<((usize, u32), ID3D11VideoProcessorInputView)>,
    out_views: Vec<(usize, ID3D11VideoProcessorOutputView)>,
}

impl Scaler {
    #[allow(clippy::too_many_arguments)]
    unsafe fn new(d: &D3d, iw: u32, ih: u32, ow: u32, oh: u32, fps: u32, hdr: bool, sr: bool) -> Result<Self> {
        let vd: ID3D11VideoDevice = d.dev.cast()?;
        let vc: ID3D11VideoContext1 = d.ctx.cast()?;
        let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: DXGI_RATIONAL { Numerator: fps, Denominator: 1 },
            InputWidth: iw,
            InputHeight: ih,
            OutputFrameRate: DXGI_RATIONAL { Numerator: fps, Denominator: 1 },
            OutputWidth: ow,
            OutputHeight: oh,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
        };
        let en = vd.CreateVideoProcessorEnumerator(&desc)?;
        let vp = vd.CreateVideoProcessor(&en, 0)?;
        let (cin, cout) = if hdr {
            (DXGI_COLOR_SPACE_YCBCR_STUDIO_G2084_LEFT_P2020, DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020)
        } else {
            (DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709)
        };
        vc.VideoProcessorSetStreamColorSpace1(&vp, 0, cin);
        vc.VideoProcessorSetOutputColorSpace1(&vp, cout);
        vc.VideoProcessorSetStreamFrameFormat(&vp, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
        vc.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false);
        let black = D3D11_VIDEO_COLOR { Anonymous: D3D11_VIDEO_COLOR_0 { RGBA: D3D11_VIDEO_COLOR_RGBA { R: 0.0, G: 0.0, B: 0.0, A: 1.0 } } };
        vc.VideoProcessorSetOutputBackgroundColor(&vp, false, &black);
        let src = RECT { left: 0, top: 0, right: iw as i32, bottom: ih as i32 };
        vc.VideoProcessorSetStreamSourceRect(&vp, 0, true, Some(&src));
        let scale = (ow as f64 / iw as f64).min(oh as f64 / ih as f64);
        let (dw, dh) = ((iw as f64 * scale).round() as i32, (ih as f64 * scale).round() as i32);
        let (x, y) = ((ow as i32 - dw) / 2, (oh as i32 - dh) / 2);
        vc.VideoProcessorSetStreamDestRect(&vp, 0, true, Some(&RECT { left: x, top: y, right: x + dw, bottom: y + dh }));
        vc.VideoProcessorSetOutputTargetRect(&vp, true, Some(&RECT { left: 0, top: 0, right: ow as i32, bottom: oh as i32 }));
        if sr && (dw as u32 > iw || dh as u32 > ih) {
            eprintln!("super-resolução ({iw}x{ih} para {dw}x{dh}): {}", super_res(d, &vc, &vp));
        }
        Ok(Self {
            vd,
            vc,
            en,
            vp,
            size: (iw, ih, ow, oh),
            hdr,
            in_views: Vec::with_capacity(16),
            out_views: Vec::with_capacity(4),
        })
    }

    unsafe fn blt(&mut self, tex: &ID3D11Texture2D, slice: u32, target: &ID3D11Texture2D) -> Result<()> {
        let in_key = (tex.as_raw() as usize, slice);
        let input = if let Some((_, v)) = self.in_views.iter().find(|(k, _)| *k == in_key) {
            v.clone()
        } else {
            if self.in_views.len() >= 32 {
                self.in_views.clear();
            }
            let iv = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                FourCC: 0,
                ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: slice } },
            };
            let mut v = None;
            self.vd.CreateVideoProcessorInputView(tex, &self.en, &iv, Some(&mut v))?;
            let v = v.unwrap();
            self.in_views.push((in_key, v.clone()));
            v
        };
        let out_key = target.as_raw() as usize;
        let output = if let Some((_, v)) = self.out_views.iter().find(|(k, _)| *k == out_key) {
            v.clone()
        } else {
            if self.out_views.len() >= 8 {
                self.out_views.clear();
            }
            let ov = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 } },
            };
            let mut v = None;
            self.vd.CreateVideoProcessorOutputView(target, &self.en, &ov, Some(&mut v))?;
            let v = v.unwrap();
            self.out_views.push((out_key, v.clone()));
            v
        };
        let stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            pInputSurface: std::mem::ManuallyDrop::new(Some(input)),
            ..Default::default()
        };
        let mut streams = [stream];
        let r = self.vc.VideoProcessorBlt(&self.vp, &output, 0, &streams);
        std::mem::ManuallyDrop::drop(&mut streams[0].pInputSurface);
        r
    }
}

/// Passada universal D3D11 de **AMD FidelityFX CAS 3×3 (Contrast Adaptive Sharpening)** —
/// funciona em AMD, Intel e NVIDIA (SDR BGRA8 e HDR10 R10G10B10A2) sem depender de RTX VSR,
/// com proteção de realces `[0, 2]` (`2.0 - mx`) sobre vizinhança dupla 3×3 e clamp nas bordas.
const PS_CAS: &str = r#"
Texture2D tex : register(t0);
cbuffer C : register(b0) { float2 inv_size; float sharpness; float _pad; };
float4 main(float4 pos : SV_Position, float2 uv : T) : SV_Target {
    uint tw, th;
    tex.GetDimensions(tw, th);
    int2 hi = int2(max(int(tw) - 1, 0), max(int(th) - 1, 0));
    int2 p = clamp(int2(pos.xy), int2(0, 0), hi);
    float3 a = tex.Load(int3(clamp(p + int2(-1, -1), int2(0, 0), hi), 0)).rgb;
    float3 b = tex.Load(int3(clamp(p + int2( 0, -1), int2(0, 0), hi), 0)).rgb;
    float3 c = tex.Load(int3(clamp(p + int2( 1, -1), int2(0, 0), hi), 0)).rgb;
    float3 d = tex.Load(int3(clamp(p + int2(-1,  0), int2(0, 0), hi), 0)).rgb;
    float3 e = tex.Load(int3(p, 0)).rgb;
    float3 f = tex.Load(int3(clamp(p + int2( 1,  0), int2(0, 0), hi), 0)).rgb;
    float3 g = tex.Load(int3(clamp(p + int2(-1,  1), int2(0, 0), hi), 0)).rgb;
    float3 h = tex.Load(int3(clamp(p + int2( 0,  1), int2(0, 0), hi), 0)).rgb;
    float3 i = tex.Load(int3(clamp(p + int2( 1,  1), int2(0, 0), hi), 0)).rgb;
    // Soft min/max FidelityFX CAS: soma cruz 5-tap + caixa 3x3 (faixa [0, 2], proteção 2.0 - mx).
    float3 mn = min(min(min(d, e), min(f, b)), h);
    float3 mn2 = min(min(min(mn, a), min(c, g)), i);
    mn += mn2;
    float3 mx = max(max(max(d, e), max(f, b)), h);
    float3 mx2 = max(max(max(mx, a), max(c, g)), i);
    mx += mx2;
    float3 amp = saturate(min(mn, 2.0 - mx) * rcp(max(mx, 1e-5)));
    float peak = -rcp(lerp(8.0, 5.0, saturate(sharpness)));
    float3 w = sqrt(amp) * peak;
    float3 out_rgb = saturate((e + (b + d + f + h) * w) * rcp(1.0 + 4.0 * w));
    return float4(out_rgb, 1.0);
}
"#;

struct CasPass {
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    cb: ID3D11Buffer,
    mid: ID3D11Texture2D,
    srv: ID3D11ShaderResourceView,
    size: (u32, u32),
    fmt: DXGI_FORMAT,
    rtvs: Vec<(usize, ID3D11RenderTargetView)>,
}

impl CasPass {
    unsafe fn new(dev: &ID3D11Device, w: u32, h: u32, fmt: DXGI_FORMAT) -> Result<Self> {
        use crate::capture::hdr::{compile, VS};
        let vb = compile(VS, s!("vs_5_0"))?;
        let pb = compile(PS_CAS, s!("ps_5_0"))?;
        let (mut vs, mut ps, mut cb) = (None, None, None);
        dev.CreateVertexShader(&vb, None, Some(&mut vs))?;
        dev.CreatePixelShader(&pb, None, Some(&mut ps))?;
        let bd = D3D11_BUFFER_DESC {
            ByteWidth: 16,
            Usage: D3D11_USAGE_DYNAMIC,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
            ..Default::default()
        };
        dev.CreateBuffer(&bd, None, Some(&mut cb))?;
        let td = D3D11_TEXTURE2D_DESC {
            Width: w.max(1),
            Height: h.max(1),
            MipLevels: 1,
            ArraySize: 1,
            Format: fmt,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            ..Default::default()
        };
        let (mut mid, mut srv) = (None, None);
        dev.CreateTexture2D(&td, None, Some(&mut mid))?;
        let mid = mid.unwrap();
        dev.CreateShaderResourceView(&mid, None, Some(&mut srv))?;
        Ok(Self {
            vs: vs.unwrap(),
            ps: ps.unwrap(),
            cb: cb.unwrap(),
            mid,
            srv: srv.unwrap(),
            size: (w, h),
            fmt,
            rtvs: Vec::with_capacity(4),
        })
    }

    fn input(&self) -> &ID3D11Texture2D {
        &self.mid
    }

    unsafe fn apply(&mut self, dev: &ID3D11Device, ctx: &ID3D11DeviceContext, target: &ID3D11Texture2D, sharpness: f32) -> Result<()> {
        let key = target.as_raw() as usize;
        let rtv = if let Some((_, v)) = self.rtvs.iter().find(|(k, _)| *k == key) {
            v.clone()
        } else {
            if self.rtvs.len() >= 8 {
                self.rtvs.clear();
            }
            let mut v = None;
            dev.CreateRenderTargetView(target, None, Some(&mut v))?;
            let v = v.unwrap();
            self.rtvs.push((key, v.clone()));
            v
        };
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(&self.cb, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut m))?;
        *(m.pData as *mut [f32; 4]) = [1.0 / self.size.0.max(1) as f32, 1.0 / self.size.1.max(1) as f32, sharpness.clamp(0.0, 1.0), 0.0];
        ctx.Unmap(&self.cb, 0);

        let vp = D3D11_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: self.size.0 as f32,
            Height: self.size.1 as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };
        ctx.OMSetRenderTargets(Some(&[Some(rtv)]), None);
        ctx.RSSetViewports(Some(&[vp]));
        ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        ctx.IASetInputLayout(None);
        ctx.VSSetShader(&self.vs, None);
        ctx.PSSetShader(&self.ps, None);
        ctx.PSSetShaderResources(0, Some(&[Some(self.srv.clone())]));
        ctx.PSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));
        ctx.Draw(3, 0);
        ctx.PSSetShaderResources(0, Some(&[None]));
        ctx.OMSetRenderTargets(None, None);
        Ok(())
    }
}

static RESIZED: AtomicBool = AtomicBool::new(false);

/// O D3D11 solta o buffer antigo só depois de `ClearState` e `Flush`: sem isso o
/// `ResizeBuffers` falha e o buffer fica do tamanho de antes.
unsafe fn resize_swap(d: &D3d, swap: &IDXGISwapChain1, fmt: DXGI_FORMAT, flags: u32) -> Result<()> {
    d.ctx.ClearState();
    d.ctx.Flush();
    swap.ResizeBuffers(0, 0, 0, fmt, DXGI_SWAP_CHAIN_FLAG(flags as i32))
}

/// Quanto o quadro ainda espera para não passar dos `hz` da tela (faixa VRR): sem espera quando já
/// passou um intervalo da tela desde o anterior.
fn vrr_gap(since_last: Duration, hz: u32) -> Duration {
    Duration::from_nanos(1_000_000_000 / hz.max(1) as u64).saturating_sub(since_last)
}

/// Apresenta o quadro; com `vrr_hz`, espera o [`vrr_gap`] antes.
unsafe fn present(swap: &IDXGISwapChain1, sync: u32, flags: DXGI_PRESENT, vrr_hz: u32, last: &mut Instant) -> bool {
    if vrr_hz > 0 {
        std::thread::sleep(vrr_gap(last.elapsed(), vrr_hz));
    }
    let ok = swap.Present(sync, flags).is_ok();
    *last = Instant::now();
    ok
}

/// Tamanho real do buffer de trás: desenhar nele inteiro não deixa sobra de quadro velho.
unsafe fn buffer_size(bb: &ID3D11Texture2D) -> (u32, u32) {
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    bb.GetDesc(&mut desc);
    (desc.Width, desc.Height)
}
static SAVED: Mutex<Option<(isize, RECT)>> = Mutex::new(None);

/// Tela cheia sem borda e volta.
unsafe fn toggle_full(h: HWND) {
    let mut saved = SAVED.lock().unwrap();
    if let Some((style, r)) = saved.take() {
        SetWindowLongPtrW(h, GWL_STYLE, style);
        let _ = SetWindowPos(h, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_FRAMECHANGED | SWP_NOZORDER);
    } else {
        let mut r = RECT::default();
        let _ = GetWindowRect(h, &mut r);
        *saved = Some((GetWindowLongPtrW(h, GWL_STYLE), r));
        let mon = MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut mi);
        let m = mi.rcMonitor;
        SetWindowLongPtrW(h, GWL_STYLE, (WS_POPUP | WS_VISIBLE).0 as isize);
        let _ = SetWindowPos(h, None, m.left, m.top, m.right - m.left, m.bottom - m.top, SWP_FRAMECHANGED | SWP_NOZORDER);
    }
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP => {
            let used = key_event(h, &mut KEYS.lock().unwrap(), m, w, l);
            // Teclas com Alt não abrem o menu da janela nem fecham com Alt+F4: vão para o host.
            if used {
                LRESULT(0)
            } else {
                DefWindowProcW(h, m, w, l)
            }
        }
        WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP | WM_MBUTTONDOWN | WM_MBUTTONUP | WM_XBUTTONDOWN | WM_XBUTTONUP
        | WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            let mut k = KEYS.lock().unwrap();
            if !k.mouse {
                return DefWindowProcW(h, m, w, l);
            }
            let hi = (w.0 >> 16) as u16;
            match m {
                // No relativo, o deslocamento vem pelo WM_INPUT; o cursor daqui fica parado no meio.
                WM_MOUSEMOVE if k.rel => {}
                WM_MOUSEMOVE => {
                    let (x, y) = ((l.0 & 0xFFFF) as i16 as i32, ((l.0 >> 16) & 0xFFFF) as i16 as i32);
                    let (ow, oh) = client_size(h);
                    let r = video_rect(k.video.0, k.video.1, ow, oh);
                    let nx = ((x - r.left) as i64 * 65535 / (r.right - r.left - 1).max(1) as i64).clamp(0, 65535) as u16;
                    let ny = ((y - r.top) as i64 * 65535 / (r.bottom - r.top - 1).max(1) as i64).clamp(0, 65535) as u16;
                    // Só a posição mais nova importa.
                    if let Some(Input::Move { .. }) = k.pending.last() {
                        k.pending.pop();
                    }
                    k.pending.push(Input::Move { x: nx, y: ny });
                }
                WM_MOUSEWHEEL | WM_MOUSEHWHEEL => k.pending.push(Input::Wheel { delta: hi as i16, horizontal: m == WM_MOUSEHWHEEL }),
                _ => {
                    let (button, down) = match m {
                        WM_LBUTTONDOWN => (0, true),
                        WM_LBUTTONUP => (0, false),
                        WM_RBUTTONDOWN => (1, true),
                        WM_RBUTTONUP => (1, false),
                        WM_MBUTTONDOWN => (2, true),
                        WM_MBUTTONUP => (2, false),
                        WM_XBUTTONDOWN => (if hi == 1 { 3 } else { 4 }, true),
                        _ => (if hi == 1 { 3 } else { 4 }, false),
                    };
                    k.buttons[button as usize] = down;
                    k.pending.push(Input::Button { button, down });
                    // Segura o mouse na janela enquanto um botão está apertado.
                    if down {
                        SetCapture(h);
                    } else if !k.buttons.iter().any(|b| *b) {
                        let _ = ReleaseCapture();
                    }
                }
            }
            LRESULT(if m == WM_XBUTTONDOWN || m == WM_XBUTTONUP { 1 } else { 0 })
        }
        WM_INPUT => {
            let mut k = KEYS.lock().unwrap();
            if k.rel && k.mouse {
                let mut ri: RAWINPUT = std::mem::zeroed();
                let mut size = std::mem::size_of::<RAWINPUT>() as u32;
                let got = GetRawInputData(HRAWINPUT(l.0 as *mut _), RID_INPUT, Some(&mut ri as *mut RAWINPUT as *mut _), &mut size, std::mem::size_of::<RAWINPUTHEADER>() as u32);
                // shortcut: mouse que só dá posição (área de trabalho remota, máquina virtual) não anda
                // no relativo; tirar a diferença entre posições se alguém usar assim.
                if got != u32::MAX && ri.header.dwType == RIM_TYPEMOUSE.0 && ri.data.mouse.usFlags.0 & MOUSE_MOVE_ABSOLUTE.0 == 0 {
                    push_rel(&mut k.pending, ri.data.mouse.lLastX, ri.data.mouse.lLastY);
                }
            }
            drop(k);
            DefWindowProcW(h, m, w, l)
        }
        WM_KILLFOCUS => {
            release_all(&mut KEYS.lock().unwrap());
            DefWindowProcW(h, m, w, l)
        }
        // As travas podem ter mudado com a janela atrás.
        WM_SETFOCUS => {
            KEYS.lock().unwrap().pending.push(locks_now());
            DefWindowProcW(h, m, w, l)
        }
        // O cursor do host já vem na imagem: o daqui some em cima dela. Com o cursor local, o
        // daqui fica com o formato do host.
        WM_SETCURSOR if (l.0 & 0xFFFF) as u32 == HTCLIENT && KEYS.lock().unwrap().mouse => {
            let c = LOCAL_NOW.load(Ordering::Relaxed);
            SetCursor((c != 0).then_some(HCURSOR(c as *mut _)));
            LRESULT(1)
        }
        WM_DROPFILES => {
            let hdrop = HDROP(w.0 as *mut _);
            let count = DragQueryFileW(hdrop, u32::MAX, None);
            let mut paths = Vec::new();
            for i in 0..count {
                let len = DragQueryFileW(hdrop, i, None);
                if len > 0 {
                    let mut buf = vec![0u16; len as usize + 1];
                    let got = DragQueryFileW(hdrop, i, Some(&mut buf));
                    if got > 0 {
                        paths.push(String::from_utf16_lossy(&buf[..got as usize]));
                    }
                }
            }
            DragFinish(hdrop);
            if !paths.is_empty() {
                if let Ok(mut k) = KEYS.lock() {
                    k.dropped.extend(paths);
                }
            }
            LRESULT(0)
        }
        WM_SIZE => {
            RESIZED.store(true, Ordering::Relaxed);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(h, m, w, l),
    }
}

// ---------- Controles ----------

/// Teclado virando controle, por código de varredura (a posição da tecla, não a letra):
/// WASD analógico esquerdo, setas direcional, J A, K B, U X, I Y, Q LB, E RB, Z LT, C RT,
/// F e H os cliques dos analógicos, Enter Start, Backspace Back.
const KEY_PAD: [(u16, bool, u16); 20] = [
    (0x11, false, 0), // W
    (0x1E, false, 0), // A
    (0x1F, false, 0), // S
    (0x20, false, 0), // D
    (0x48, true, XINPUT_GAMEPAD_DPAD_UP.0),
    (0x50, true, XINPUT_GAMEPAD_DPAD_DOWN.0),
    (0x4B, true, XINPUT_GAMEPAD_DPAD_LEFT.0),
    (0x4D, true, XINPUT_GAMEPAD_DPAD_RIGHT.0),
    (0x24, false, XINPUT_GAMEPAD_A.0),
    (0x25, false, XINPUT_GAMEPAD_B.0),
    (0x16, false, XINPUT_GAMEPAD_X.0),
    (0x17, false, XINPUT_GAMEPAD_Y.0),
    (0x10, false, XINPUT_GAMEPAD_LEFT_SHOULDER.0),
    (0x12, false, XINPUT_GAMEPAD_RIGHT_SHOULDER.0),
    (0x2C, false, 0), // Z: gatilho esquerdo
    (0x2E, false, 0), // C: gatilho direito
    (0x21, false, XINPUT_GAMEPAD_LEFT_THUMB.0),
    (0x23, false, XINPUT_GAMEPAD_RIGHT_THUMB.0),
    (0x1C, false, XINPUT_GAMEPAD_START.0),
    (0x0E, false, XINPUT_GAMEPAD_BACK.0),
];

/// Estado do controle feito pelo teclado agora.
fn keyboard_pad() -> PadState {
    let held = |scan: u16, ext: bool| unsafe {
        let vk = if ext {
            match scan {
                0x48 => VK_UP.0 as u32,
                0x50 => VK_DOWN.0 as u32,
                0x4B => VK_LEFT.0 as u32,
                _ => VK_RIGHT.0 as u32,
            }
        } else {
            MapVirtualKeyW(scan as u32, MAPVK_VSC_TO_VK_EX)
        };
        vk != 0 && GetAsyncKeyState(vk as i32) < 0
    };
    let mut s = PadState::default();
    for &(scan, ext, bit) in &KEY_PAD {
        if bit != 0 && held(scan, ext) {
            s.buttons |= bit;
        }
    }
    let axis = |neg: bool, pos: bool| match (neg, pos) {
        (true, false) => -32768,
        (false, true) => 32767,
        _ => 0,
    };
    s.lx = axis(held(0x1E, false), held(0x20, false));
    s.ly = axis(held(0x1F, false), held(0x11, false));
    s.lt = if held(0x2C, false) { 255 } else { 0 };
    s.rt = if held(0x2E, false) { 255 } else { 0 };
    s
}

/// Lê os controles daqui e manda para o host: na hora quando mudam, e a cada 100 ms para o host saber
/// que continuam ali. Vagas vazias do XInput são conferidas uma vez por segundo, porque perguntar a
/// uma vaga vazia demora.
fn pads(link: Arc<dyn Link>, sh: Arc<Shared>, hwnd: isize) {
    let mut last: [Option<PadState>; PADS] = [None; PADS];
    let mut seq = [0u16; PADS];
    let mut sent = [Instant::now(); PADS];
    let mut look = [Instant::now(); 4];
    // Quantas vezes ainda repetir o aviso de controle que saiu, contra perda.
    let mut off = [0u8; PADS];
    let mut out = Vec::with_capacity(32);
    while !sh.quit.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(4));
        if sh.perms.load(Ordering::Relaxed) & PAD == 0 {
            continue;
        }
        let keys = sh.pad_keys.load(Ordering::Relaxed);
        let focused = sh.pad_background.load(Ordering::Relaxed) || unsafe { GetForegroundWindow() }.0 as isize == hwnd;
        // No mesmo PC, os controles virtuais do host aparecem aqui também: esses não voltam.
        let theirs = if link.same_pc() { sh.pads.lock().unwrap().iter().filter(|p| p.player != 0 && p.slot < 4).fold(0u8, |m, p| m | 1 << p.slot) } else { 0 };
        for i in 0..PADS {
            let mut cur = if i == 4 {
                keys.then(keyboard_pad)
            } else if theirs & (1 << i) != 0 || (last[i].is_none() && Instant::now() < look[i]) {
                None
            } else {
                let mut st = XINPUT_STATE::default();
                if unsafe { XInputGetState(i as u32, &mut st) } == 0 {
                    let g = st.Gamepad;
                    Some(PadState { buttons: g.wButtons.0, lt: g.bLeftTrigger, rt: g.bRightTrigger, lx: g.sThumbLX, ly: g.sThumbLY, rx: g.sThumbRX, ry: g.sThumbRY })
                } else {
                    look[i] = Instant::now() + Duration::from_secs(1);
                    None
                }
            };
            // Fora da janela, o controle fica solto no host.
            if !focused {
                cur = cur.map(|_| PadState::default());
            }
            if cur.is_none() && last[i].is_some() {
                off[i] = 3;
            }
            let due = sent[i].elapsed() > Duration::from_millis(100);
            let send = match cur {
                Some(s) => last[i] != Some(s) || due,
                None => off[i] > 0 && (last[i].is_some() || due),
            };
            if send {
                seq[i] = seq[i].wrapping_add(1);
                if cur.is_none() {
                    off[i] -= 1;
                }
                write(&mut out, &Msg::Pad { pad: i as u8, seq: seq[i], on: cur.is_some(), state: cur.unwrap_or_default() });
                link.send(&out);
                sent[i] = Instant::now();
            }
            last[i] = cur;
        }
    }
}

/// Como os controles daqui estão no host, para o título.
fn pads_text(sh: &Shared) -> String {
    let p = *sh.pads.lock().unwrap();
    let mut parts = Vec::new();
    for (i, v) in p.iter().enumerate() {
        let who = if i == 4 { "teclado".to_string() } else { format!("controle {}", i + 1) };
        match (v.player, v.why) {
            (0, PAD_OK) => {}
            (0, why) => parts.push(format!("{who}: {}", pad_why(why))),
            (n, _) => parts.push(format!("{who}: jogador {n}")),
        }
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!(" · {}", parts.join(", "))
    }
}

fn client_size(h: HWND) -> (u32, u32) {
    let mut r = RECT::default();
    unsafe {
        let _ = GetClientRect(h, &mut r);
    }
    (((r.right - r.left).max(1)) as u32, ((r.bottom - r.top).max(1)) as u32)
}

#[derive(Default)]
struct Stats {
    shown: u32,
    e2e: Vec<i64>,
    decode: Vec<i64>,
    rtt: Vec<i64>,
    /// Maior fila do segundo: quadros esperando para decodificar.
    queue: u32,
    /// Intervalo entre um quadro mostrado e o anterior (100 ns).
    gaps: Vec<i64>,
}

fn pct(v: &mut [i64], q: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_unstable();
    v[((v.len() - 1) as f64 * q).round() as usize] as f64 / 10_000.0
}

pub fn run(arg: &str) {
    let mut parts = arg.split('|');
    let target = parts.next().unwrap_or("127.0.0.1");
    let out_file = parts.next().filter(|s| !s.is_empty()).map(str::to_string);
    let secs: Option<u64> = parts.next().and_then(|s| s.parse().ok());
    let host = if target.contains(':') { target.to_socket_addrs().ok().and_then(|mut a| a.next()) } else { (target, PORT).to_socket_addrs().ok().and_then(|mut a| a.next()) };
    let Some(host) = host else {
        eprintln!("endereço inválido: {target}");
        return;
    };
    let sock = match UdpSocket::bind(("0.0.0.0", 0)) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("sem socket: {e}");
            return;
        }
    };
    open(Arc::new(Udp::new(sock, host)), out_file.as_deref(), secs);
}

/// Abre a janela que assiste num canal já aberto.
pub(super) fn open(link: Arc<dyn Link>, out_file: Option<&str>, secs: Option<u64>) {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let _ = MFStartup(MF_VERSION, MFSTARTUP_LITE);
        let _ = timeBeginPeriod(1);
        if let Err(e) = watch(link, out_file, secs) {
            eprintln!("parou: {e:?}");
        }
        let _ = MFShutdown();
    }
}

unsafe fn watch(link: Arc<dyn Link>, out_file: Option<&str>, secs: Option<u64>) -> Result<()> {
    let mut co = ClientOpts::load();
    let mut page_at = Instant::now();
    // O que o arquivo tinha na última leitura.
    let mut seen = co.clone();
    {
        let mut k = KEYS.lock().unwrap();
        set_keys(&mut k, &co);
        k.acts.clear();
        k.immersive = co.immersive;
    }
    // A placa que decodifica e mostra: a das opções, ou a padrão do Windows.
    let d = match crate::capture::adapter_named(&co.gpu) {
        Some(a) => crate::capture::d3d_on(Some(&a)).or_else(|e| {
            eprintln!("placa de vídeo «{}»: {e:?}; vai a padrão", co.gpu);
            d3d()
        })?,
        None => {
            if !co.gpu.is_empty() {
                eprintln!("placa de vídeo «{}» não encontrada: vai a padrão", co.gpu);
            }
            d3d()?
        }
    };
    if let Ok(mt) = d.ctx.cast::<ID3D11Multithread>() {
        let _ = mt.SetMultithreadProtected(true);
    }

    // Janela no monitor onde está o mouse, com 70% do tamanho dele.
    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTOPRIMARY);
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    let _ = GetMonitorInfoW(mon, &mut mi);
    let m = mi.rcMonitor;
    let (mw, mh) = ((m.right - m.left) as u32, (m.bottom - m.top) as u32);
    let env = |k: &str| std::env::var(k).ok().and_then(|v| v.parse::<u32>().ok());
    // Para testar como outra tela: PRISMA_VIEW_H e PRISMA_VIEW_HZ.
    let screen_h = env("PRISMA_VIEW_H").unwrap_or(mh);
    let screen_w = if screen_h == mh { mw } else { screen_h * 16 / 9 };
    let hz = env("PRISMA_VIEW_HZ").unwrap_or_else(|| monitor_hz(mon));

    let inst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
    let class = w!("PrismaAssistir");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(wndproc),
        hInstance: inst,
        lpszClassName: class,
        hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
        ..Default::default()
    };
    RegisterClassW(&wc);
    let (ww, wh) = ((mw * 7 / 10) as i32, (mh * 7 / 10) as i32);
    let hwnd = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        class,
        w!("Prisma · conectando"),
        WS_OVERLAPPEDWINDOW | WS_VISIBLE,
        m.left + (mw as i32 - ww) / 2,
        m.top + (mh as i32 - wh) / 2,
        ww,
        wh,
        None,
        None,
        Some(inst),
        None,
    )?;
    VIEW_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
    // Aceita arrastar e soltar arquivos diretamente sobre a janela para envio instantâneo P2P (`ALPN_FILES`).
    DragAcceptFiles(hwnd, true);
    // O cursor local da conexão anterior não vale nesta janela (o handle podia ficar para sempre).
    LOCAL_NOW.store(0, Ordering::Relaxed);
    // Mouse cru para o relativo; só chega com a janela na frente.
    let raw = RAWINPUTDEVICE { usUsagePage: 1, usUsage: 2, dwFlags: RAWINPUTDEVICE_FLAGS(0), hwndTarget: hwnd };
    if let Err(e) = RegisterRawInputDevices(&[raw], std::mem::size_of::<RAWINPUTDEVICE>() as u32) {
        eprintln!("mouse relativo: sem o mouse cru ({e:?})");
    }
    // Medições sem ninguém olhando abrem em janela, como sempre.
    if co.fullscreen && out_file.is_none() {
        toggle_full(hwnd);
    }
    // O modo imersivo muda durante a conexão (menu e atalho); o gancho do teclado só existe com ele.
    let mut immersive = co.immersive;
    let hook_for = |imm: u8, hook: Option<HHOOK>| -> Option<HHOOK> {
        match (imm & 2 != 0, hook) {
            (true, None) => SetWindowsHookExW(WH_KEYBOARD_LL, Some(immersive_hook), None, 0).ok(),
            (false, Some(h)) => {
                let _ = UnhookWindowsHookEx(h);
                None
            }
            (_, h) => h,
        }
    };
    let mut hook = hook_for(immersive, None);
    let mut hud = hud::Hud::new(hwnd);
    let mut clipped: Option<RECT> = None;
    // O host disse que o jogo prendeu o cursor; `rel_on`: o relativo está no ar aqui.
    let (mut host_rel, mut rel_on) = (false, false);

    // Cadeia de troca com tearing permitido: mostra o quadro assim que ele fica pronto.
    let factory: IDXGIFactory2 = d.dev.cast::<IDXGIDevice>()?.GetAdapter()?.GetParent()?;
    let mut allow = BOOL(0);
    let tearing = factory
        .cast::<IDXGIFactory5>()
        .and_then(|f5| f5.CheckFeatureSupport(DXGI_FEATURE_PRESENT_ALLOW_TEARING, &mut allow as *mut _ as *mut _, std::mem::size_of::<BOOL>() as u32))
        .is_ok()
        && allow.as_bool();
    let swap_flags = DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0 as u32 | if tearing { DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING.0 as u32 } else { 0 };
    let desc = DXGI_SWAP_CHAIN_DESC1 {
        Width: 0,
        Height: 0,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        Stereo: false.into(),
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: 2,
        Scaling: DXGI_SCALING_STRETCH,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
        AlphaMode: DXGI_ALPHA_MODE_UNSPECIFIED,
        Flags: swap_flags,
    };
    let swap = factory.CreateSwapChainForHwnd(&d.dev, hwnd, &desc, None, None)?;
    let _ = factory.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER);
    // Fila de um quadro: espera a tela liberar o buffer antes de desenhar, em vez de empilhar quadros prontos.
    let ready = swap
        .cast::<IDXGISwapChain2>()
        .and_then(|s| s.SetMaximumFrameLatency(1).map(|_| Owned::new(s.GetFrameLatencyWaitableObject())))
        .ok();
    // Uma espera por Present: o objeto é um semáforo que cada quadro mostrado devolve. Espera que
    // não virou Present (erro ao desenhar) fica devendo, e a próxima não espera, senão travaria 100 ms.
    let owed = std::cell::Cell::new(false);
    let wait_ready = || {
        if let Some(h) = ready.as_ref().filter(|_| !owed.replace(true)) {
            let _ = WaitForSingleObjectEx(**h, 100, false);
        }
    };
    // VSync ligado espera a atualização da tela: sem rasgos, um pouco mais de atraso. Tela VRR não
    // espera: o quadro sai na hora, só que nunca antes de um intervalo da tela depois do anterior.
    let present_mode = |co: &ClientOpts| {
        let vsync = co.vsync && !(co.vrr && tearing);
        (vsync as u32, if tearing && !vsync { DXGI_PRESENT_ALLOW_TEARING } else { DXGI_PRESENT(0) })
    };
    let (mut sync, mut present_flags) = present_mode(&co);
    let mut shown_at = Instant::now();
    let vrr_hz = if co.vrr && tearing { hz } else { 0 };

    let mut codecs = 0u8;
    for c in [Codec::H264, Codec::Hevc, Codec::Av1] {
        if can_decode(c) {
            codecs |= codec_bit(c);
        }
    }
    // O PyroWave vai dentro do Prisma; o Vulkan só abre se o host o escolher.
    codecs |= WAVE;
    // Tela em HDR: o host manda HDR10 se a dele também estiver. 4:4:4 só pedindo, porque gasta mais
    // rede (e, no HEVC, abre o CUDA aqui). O PyroWave faz 4:4:4 em qualquer placa.
    // O FEC refaz pedaços perdidos aqui; host de versão anterior ignora o bit.
    let mut flags = FEC_OK | OPUS_OK;
    #[cfg(feature = "stream")]
    let can444 = crate::capture::nvdec::can_444() || crate::capture::nvdec::can_444_10bit();
    #[cfg(not(feature = "stream"))]
    let can444 = false;
    if crate::capture::monitor_color(mon).hdr {
        flags |= SEES_HDR;
    }
    if co.surround && super::audio_dsp::endpoint_channels("") >= 6 {
        flags |= SURROUND_OK;
    }
    if co.fast_reconnect {
        flags |= FAST_RECONNECT;
    }
    // O pedido de 4:4:4: para o PyroWave basta pedir; para o HEVC, a placa também precisa decodificar.
    let ask = |on: bool| if on { ASKS_444 | if can444 { DECODES_444 } else { 0 } } else { 0 };
    let ask444 = std::env::var("PRISMA_444").map(|v| v == "1").unwrap_or(co.ask444);
    flags |= ask(ask444);
    if co.constant {
        flags |= CONSTANT;
    }
    if co.ask10 {
        flags |= ASKS_10;
    }
    if co.local_cursor {
        flags |= LOCAL_CURSOR;
    }
    if co.relative_mouse {
        flags |= RELATIVE_MOUSE;
    }
    if ask444 && !can444 && codecs & WAVE == 0 {
        eprintln!("4:4:4: esta placa não decodifica HEVC 4:4:4; fica o 4:2:0");
    }
    let mut hello = Vec::new();
    // Quadros por segundo pedidos: o automático manda os Hz desta tela.
    let ask_hz = |fps: u32| if fps > 0 { fps.min(hz.max(30)) } else { hz };
    write(&mut hello, &Msg::Hello { w: screen_w, h: screen_h, hz: ask_hz(co.fps), codecs, pid: std::process::id(), flags });
    let wake = CreateEventW(None, false, false, None)?;
    let sh = Arc::new(Shared {
        queue: Mutex::new(VecDeque::new()),
        wake: wake.0 as isize,
        quit: AtomicBool::new(false),
        closed: AtomicBool::new(false),
        want_key: AtomicBool::new(false),
        recovered: AtomicU32::new(0),
        got_info: AtomicBool::new(false),
        rtt: AtomicI64::new(0),
        offset: AtomicI64::new(0),
        lost: AtomicU32::new(0),
        detail: AtomicBool::new(false),
        host_gpu: Mutex::new(None),
        bytes: AtomicU64::new(0),
        spk: Speaker::new(co.mute),
        mute: std::env::var("PRISMA_MUTE").is_ok_and(|v| v == "1"),
        audio_lost: AtomicU32::new(0),
        audio_blocks: AtomicU32::new(0),
        perms: AtomicU8::new(0),
        pads: Mutex::new([NO_PAD; PADS]),
        pad_background: AtomicBool::new(std::env::var("PRISMA_PAD_BACKGROUND").map(|v| v == "1").unwrap_or(co.pad_background)),
        pad_keys: AtomicBool::new(std::env::var("PRISMA_PAD_KEYS").map(|v| v == "1").unwrap_or(co.pad_keys)),
    });
    let player = if sh.mute {
        None
    } else {
        let sh2 = sh.clone();
        std::thread::Builder::new().name("assistir-som".into()).spawn(move || play(sh2)).ok()
    };
    let rx = {
        let (l2, sh2, hello2) = (link.clone(), sh.clone(), hello.clone());
        std::thread::Builder::new().name("assistir-rede".into()).spawn(move || receive(l2, hello2, sh2)).unwrap()
    };
    let pad_thread = {
        let (l2, sh2, h) = (link.clone(), sh.clone(), hwnd.0 as isize);
        std::thread::Builder::new().name("assistir-controles".into()).spawn(move || pads(l2, sh2, h)).ok()
    };
    // O microfone daqui vai ao host só com a opção ligada e a permissão dele.
    let mic_thread = if co.mic {
        let (l2, sh2) = (link.clone(), sh.clone());
        std::thread::Builder::new().name("assistir-microfone".into()).spawn(move || super::mic::send_until(l2, &sh2.perms, &sh2.quit)).ok()
    } else {
        None
    };

    let mut dec: Option<Decoder> = None;
    let mut wave: Option<super::wave::WaveDecoder> = None;
    // O quadro do PyroWave mais novo ainda não mostrado.
    let mut wave_frame: Option<(i64, Vec<Vec<u8>>)> = None;
    let mut info: Option<(VideoCodec, u32, u32, u32)> = None;
    let mut lat = super::LatLog::new("ponta a ponta");
    // O último Info do host, para avisar quando ele muda alguma coisa.
    // Cursor local: o formato do host feito cursor daqui e se ele está à vista lá.
    let mut local: (Option<HCURSOR>, bool) = (None, false);
    // O cursor do Windows daqui, quando o do host é um dos padrões: vale no lugar do formato (e é do
    // sistema, não se destrói).
    let mut local_std = None::<HCURSOR>;
    // O último formato recebido e a escala em que o cursor foi feito (0: fazer de novo).
    let (mut local_shape, mut local_zoom) = (None::<super::pointer::Shape>, 0.0f64);
    let mut seen_info: Option<(VideoCodec, u32, u32, u32, u8, bool, bool, u8, bool)> = None;
    let mut dropped_any = false;
    // Prioridade do host (255: versão que não manda).
    let mut host_priority = 255u8;
    // HDR10 e 4:4:4 do vídeo atual; a janela em HDR10.
    let mut vfmt = (false, false, false);
    let mut hdr_out = false;
    // 4:4:4: o NVDEC e o desenho, com a hora do último quadro novo.
    #[cfg(feature = "stream")]
    let mut nv: Option<(crate::capture::nvdec::Nvdec, crate::capture::nvdec::Draw444)> = None;
    #[cfg(feature = "stream")]
    let mut nv_pts: Option<i64> = None;
    // Eventos de entrada recentes, repetidos em cada pacote: o primeiro tem o número `input_first`.
    let mut history: VecDeque<Input> = VecDeque::new();
    let mut input_first = 0u32;
    let mut last_input = Instant::now() - Duration::from_secs(10);
    let mut last_send = Instant::now();
    let mut input_pkt = Vec::with_capacity(256);
    // O pedido de Ctrl+Alt+Del vai 3 vezes, contra perda; o host junta as repetidas.
    let (mut sas_left, mut sas_at, mut sas_pkt) = (0u8, Instant::now(), Vec::new());
    let mut fill: Vec<i64> = Vec::new();
    let mut scaler: Option<Scaler> = None;
    let mut cas: Option<CasPass> = None;
    let mut decoded: Vec<Decoded> = Vec::new();
    let mut was_reconnecting = false;
    let mut tel_at = Instant::now();
    let mut last_file_toast = String::new();
    let start = Instant::now();
    let warm = Duration::from_secs(2);
    let mut total = Stats::default();
    let mut second = Stats::default();
    let mut last_shown = now();
    let mut tick = Instant::now();
    let gpu_use = crate::sys::gpuuse::Watch::default();
    let mut bytes_mark = 0u64;
    let mut lost_mark = 0u32;
    let mut msg = MSG::default();

    'ui: loop {
        let _ = MsgWaitForMultipleObjects(Some(&[wake]), false, 100, QS_ALLINPUT);
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            if msg.message == WM_QUIT {
                break 'ui;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if sh.closed.load(Ordering::Relaxed) || secs.is_some_and(|s| start.elapsed() > Duration::from_secs(s)) {
            let _ = DestroyWindow(hwnd);
            continue;
        }
        if RESIZED.swap(false, Ordering::Relaxed) {
            scaler = None;
            cas = None;
            if let Some(w) = &mut wave {
                w.clear_rtv_cache();
            }
            #[cfg(feature = "stream")]
            if let Some((_, draw)) = &nv {
                draw.clear_rtv_cache();
            }
            if let Err(e) = resize_swap(&d, &swap, DXGI_FORMAT_UNKNOWN, swap_flags) {
                eprintln!("janela: não deu para mudar o tamanho: {e:?}");
            }
            if let Some(h) = &mut hud {
                h.update(hwnd, co.meter, co.warn, None);
            }
        }
        // Arquivos arrastados para a janela do visualizador: exige permissão `FILES` antes de disparar P2P.
        let dropped: Vec<String> = std::mem::take(&mut KEYS.lock().unwrap().dropped);
        if !dropped.is_empty() {
            if sh.perms.load(Ordering::Relaxed) & FILES == 0 {
                if let Some(h) = &mut hud {
                    h.notice("Envio de arquivos não permitido nesta sessão".to_string());
                    h.update(hwnd, co.meter, co.warn, None);
                }
            } else {
                dropped_any = true;
                let count = dropped.len();
                if let Some(h) = &mut hud {
                    let msg = if count == 1 {
                        let name = std::path::Path::new(&dropped[0]).file_name().and_then(|n| n.to_str()).unwrap_or("arquivo");
                        format!("Enviando «{name}» via P2P...")
                    } else {
                        format!("Enviando {count} arquivos via P2P...")
                    };
                    h.notice(msg);
                    h.update(hwnd, co.meter, co.warn, None);
                }
                std::thread::Builder::new()
                    .name("assistir-arquivos-drop".into())
                    .spawn(move || {
                        if let Err(e) = super::files::add_paths(&dropped, true) {
                            eprintln!("arrastar arquivo: {e}");
                            super::notice("Falha ao enviar arquivo: {}", &e);
                        }
                    })
                    .ok();
            }
        }
        // Indicador discreto de reconexão rápida sem fechar a janela.
        let reconnecting = link.is_reconnecting();
        if reconnecting != was_reconnecting {
            was_reconnecting = reconnecting;
            if let Some(h) = &mut hud {
                h.notice((if reconnecting { "Reconectando sessão..." } else { "Sessão reconectada" }).to_string());
                h.update(hwnd, co.meter, co.warn, None);
            }
        }
        // Mouse relativo: o jogo do host prendeu o cursor. Começa só com o ponteiro em cima da janela,
        // para não pegar o mouse que está na barra de título ou noutra tela.
        let front = GetForegroundWindow() == hwnd && KEYS.lock().unwrap().mouse;
        let rel = host_rel && co.relative_mouse && front && !hud::menu_is_open() && (rel_on || over_window(hwnd));
        if rel != rel_on {
            rel_on = rel;
            KEYS.lock().unwrap().rel = rel;
            eprintln!("mouse: {}", if rel { "relativo" } else { "absoluto" });
        }
        // Modo imersivo: em tela cheia, com a janela na frente, o mouse não sai dela. No relativo, o
        // cursor daqui fica parado no meio do vídeo, onde o jogo do host também deixa o dele.
        let want_clip = if rel_on {
            Some(video_center(hwnd))
        } else if immersive & 1 != 0 && SAVED.lock().unwrap().is_some() && front {
            let mut r = RECT::default();
            let _ = GetWindowRect(hwnd, &mut r);
            Some(r)
        } else {
            None
        };
        if want_clip != clipped {
            let _ = ClipCursor(want_clip.as_ref().map(|r| r as *const RECT));
            clipped = want_clip;
        }
        let mut picks: Vec<hud::Pick> = std::mem::take(&mut KEYS.lock().unwrap().acts);
        // A aba Cliente mudou `cliente.txt`: o que o menu também tem vale já, como se escolhido nele.
        if page_at.elapsed() >= Duration::from_secs(1) {
            page_at = Instant::now();
            let fresh = ClientOpts::load();
            if fresh != seen {
                picks.extend(page_picks(&seen, &fresh, &co));
                // Cursor local ou mouse relativo ligado ou desligado na aba: o host troca sem recomeçar
                // o vídeo.
                let want = if fresh.local_cursor { LOCAL_CURSOR } else { 0 } | if fresh.relative_mouse { RELATIVE_MOUSE } else { 0 };
                if flags & (LOCAL_CURSOR | RELATIVE_MOUSE) != want {
                    flags = flags & !(LOCAL_CURSOR | RELATIVE_MOUSE) | want;
                    let mut again = Vec::new();
                    write(&mut again, &Msg::Hello { w: screen_w, h: screen_h, hz: ask_hz(co.fps), codecs, pid: std::process::id(), flags });
                    link.send(&again);
                    link.send(&again);
                    // O host só manda de novo o que mudou: ao religar, vale o último cursor recebido.
                    show_local(hwnd, local_std.or(local.0).filter(|_| local.1 && fresh.local_cursor));
                }
                // O resto (atalhos, placa...) vem da página; o menu grava por cima só o que muda.
                co = ClientOpts { immersive: co.immersive, fps: co.fps, meter: co.meter, warn: co.warn, vsync: co.vsync, ask444: co.ask444, ask10: co.ask10, constant: co.constant, pad_background: co.pad_background, pad_keys: co.pad_keys, ..fresh.clone() };
                seen = fresh;
                set_keys(&mut KEYS.lock().unwrap(), &co);
            }
        }
        // O menu fechou: a escolha entra com as outras.
        if let Some(p) = hud::menu_poll(hwnd) {
            picks.extend(p);
            if let Some(h) = &mut hud {
                h.update(hwnd, co.meter, co.warn, None);
            }
        }
        if std::mem::take(&mut KEYS.lock().unwrap().menu) && !hud::menu_is_open() {
            if clipped.is_some() {
                let _ = ClipCursor(None);
                clipped = None;
            }
            let extra = fmt_label(vfmt);
            let label = |k: opts::Keys| if k.1 == 0 { String::new() } else { crate::config::Hotkey::new(k.0, k.1).label() };
            let st = hud::MenuState {
                fullscreen: SAVED.lock().unwrap().is_some(),
                immersive,
                fps: co.fps,
                max_hz: hz,
                meter: co.meter,
                warn: co.warn,
                sound: !sh.spk.silenced.load(Ordering::Relaxed),
                keyboard: KEYS.lock().unwrap().keyboard,
                vsync: co.vsync,
                ask444: (can444 || codecs & WAVE != 0).then_some(flags & ASKS_444 != 0),
                ask10: flags & ASKS_10 != 0,
                constant: co.constant,
                key_menu: co.key_menu,
                pad_background: sh.pad_background.load(Ordering::Relaxed),
                pad_keys: (sh.perms.load(Ordering::Relaxed) & PAD != 0).then(|| sh.pad_keys.load(Ordering::Relaxed)),
                video: info.map(|(c, w, h, fps)| format!("{w}x{h} {}{extra} · {fps} {} · {}", codec_name(c), crate::i18n::tr("q/s"), super::route_label(&link.route()))).unwrap_or_default(),
                keys: [label(co.key_menu), label(co.key_full), label(co.key_imm), label(co.key_meter), label(co.key_sound), label(co.key_cad), label(co.key_disc)],
            };
            hud::menu_open(hwnd, st);
        }
        let tr = |s: &str| crate::i18n::tr(s).into_owned();
        let on_off = |b: bool| tr(if b { "ligado" } else { "desligado" });
        for p in picks {
            let mut note: Option<String> = None;
            match p {
                hud::Pick::Fullscreen => {
                    toggle_full(hwnd);
                    note = Some(tr(if SAVED.lock().unwrap().is_some() { "Tela cheia" } else { "Janela" }));
                }
                hud::Pick::Immersive(m) => {
                    immersive = m;
                    co.immersive = m;
                    let _ = co.save();
                    note = Some(format!("{}: {}", tr("Modo imersivo"), immersive_name(m)));
                }
                // O atalho liga e desliga só nesta conexão; ligar volta ao modo escolhido nas opções.
                hud::Pick::ImmersiveToggle => {
                    immersive = if immersive != 0 { 0 } else if co.immersive != 0 { co.immersive } else { 3 };
                    note = Some(format!("{}: {}", tr("Modo imersivo"), immersive_name(immersive)));
                }
                hud::Pick::Fps(f) => {
                    note = Some(format!("{}: {}", tr("Quadros por segundo"), if f == 0 { tr("Automático") } else { f.to_string() }));
                    if f != co.fps {
                        co.fps = f;
                        let _ = co.save();
                        // A descrição nova da tela faz o host recomeçar o vídeo nos quadros pedidos.
                        let mut again = Vec::new();
                        write(&mut again, &Msg::Hello { w: screen_w, h: screen_h, hz: ask_hz(f), codecs, pid: std::process::id(), flags });
                        link.send(&again);
                        link.send(&again);
                    }
                }
                hud::Pick::Meter(m) => {
                    co.meter = m;
                    let _ = co.save();
                    note = Some(format!("{}: {}", tr("Medidor"), meter_name(m)));
                }
                hud::Pick::MeterCycle => {
                    co.meter = (co.meter + 1) % 3;
                    let _ = co.save();
                    note = Some(format!("{}: {}", tr("Medidor"), meter_name(co.meter)));
                }
                hud::Pick::Warn => {
                    co.warn = !co.warn;
                    let _ = co.save();
                    note = Some(format!("{}: {}", tr("Aviso da conexão"), on_off(co.warn)));
                }
                hud::Pick::Sound => {
                    let silenced = !sh.spk.silenced.fetch_xor(true, Ordering::Relaxed);
                    note = Some(tr(if silenced { "Som do outro PC: mudo" } else { "Som do outro PC: ligado" }));
                }
                hud::Pick::Vsync => {
                    co.vsync = !co.vsync;
                    let _ = co.save();
                    (sync, present_flags) = present_mode(&co);
                    note = Some(format!("VSync: {}", on_off(co.vsync)));
                }
                hud::Pick::Ask444 => {
                    co.ask444 = !co.ask444;
                    let _ = co.save();
                    note = Some(format!("4:4:4: {}", on_off(co.ask444)));
                    flags = flags & !(ASKS_444 | DECODES_444) | ask(co.ask444);
                    // A descrição nova faz o host recomeçar o vídeo com ou sem o 4:4:4.
                    let mut again = Vec::new();
                    write(&mut again, &Msg::Hello { w: screen_w, h: screen_h, hz: ask_hz(co.fps), codecs, pid: std::process::id(), flags });
                    link.send(&again);
                    link.send(&again);
                }
                hud::Pick::Ask10 => {
                    co.ask10 = !co.ask10;
                    let _ = co.save();
                    note = Some(format!("10 bits: {}", on_off(co.ask10)));
                    flags = flags & !ASKS_10 | if co.ask10 { ASKS_10 } else { 0 };
                    let mut again = Vec::new();
                    write(&mut again, &Msg::Hello { w: screen_w, h: screen_h, hz: ask_hz(co.fps), codecs, pid: std::process::id(), flags });
                    link.send(&again);
                    link.send(&again);
                }
                hud::Pick::Constant => {
                    co.constant = !co.constant;
                    let _ = co.save();
                    note = Some(format!("{}: {}", tr("Ritmo dos quadros"), tr(if co.constant { "Constante" } else { "Só quando a tela muda" })));
                    flags ^= CONSTANT;
                    // Só o bit do ritmo mudou: o host troca o ritmo sem recomeçar o vídeo.
                    let mut again = Vec::new();
                    write(&mut again, &Msg::Hello { w: screen_w, h: screen_h, hz: ask_hz(co.fps), codecs, pid: std::process::id(), flags });
                    link.send(&again);
                    link.send(&again);
                }
                hud::Pick::PadBackground => {
                    co.pad_background = !co.pad_background;
                    let _ = co.save();
                    sh.pad_background.store(co.pad_background, Ordering::Relaxed);
                    note = Some(format!("{}: {}", tr("Controle em segundo plano"), on_off(co.pad_background)));
                }
                hud::Pick::PadKeys => {
                    co.pad_keys = !co.pad_keys;
                    let _ = co.save();
                    sh.pad_keys.store(co.pad_keys, Ordering::Relaxed);
                    KEYS.lock().unwrap().pad_keys = co.pad_keys && sh.perms.load(Ordering::Relaxed) & PAD != 0;
                    note = Some(format!("{}: {}", tr("Teclado como controle"), on_off(co.pad_keys)));
                }
                hud::Pick::CtrlAltDel => {
                    KEYS.lock().unwrap().sas = true;
                    note = Some(tr("Ctrl+Alt+Del enviado ao host"));
                }
                hud::Pick::Disconnect => {
                    let _ = DestroyWindow(hwnd);
                }
            }
            if let Some(h) = &mut hud {
                if let Some(n) = note {
                    eprintln!("opção: {n}");
                    h.notice(n);
                }
                h.update(hwnd, co.meter, co.warn, None);
            }
        }
        if KEYS.lock().unwrap().immersive != immersive {
            KEYS.lock().unwrap().immersive = immersive;
            hook = hook_for(immersive, hook);
        }

        let events: Vec<Event> = sh.queue.lock().unwrap().drain(..).collect();
        // Quadros que chegaram juntos: além do primeiro, esperavam na fila (para o HUD).
        let arrived = events.iter().filter(|e| matches!(e, Event::Frame(_) | Event::Wave { .. })).count() as u32;
        let mut last: Option<Decoded> = None;
        for e in events {
            match e {
                Event::Info { codec, w, h, fps, perms, hdr10, yuv444, priority, deep } => {
                    host_priority = priority;
                    {
                        let mut k = KEYS.lock().unwrap();
                        let kb = perms & KEYBOARD != 0;
                        // Com o teclado liberado, o host acerta as travas pelas daqui.
                        if kb && !k.keyboard {
                            k.pending.push(locks_now());
                        }
                        k.keyboard = kb;
                        k.mouse = perms & MOUSE != 0;
                        k.pad_keys = perms & PAD != 0 && sh.pad_keys.load(Ordering::Relaxed);
                        k.video = (w, h);
                    }
                    // O host mudou o vídeo ou as permissões no meio da conexão: avisa o que ficou.
                    let now_seen = (codec, w, h, fps, perms, hdr10, yuv444, priority, deep);
                    if let (Some(before), Some(hd)) = (seen_info, &mut hud) {
                        if before != now_seen {
                            let fmt = fmt_label((hdr10, yuv444, deep));
                            let mut text = format!("{}: {w}x{h} {}{fmt} · {fps} FPS", crate::i18n::tr("Vídeo do host"), codec_name(codec));
                            if before.4 != perms {
                                text = format!("{}: {}", crate::i18n::tr("Acesso mudou"), crate::i18n::tr(&perms_text(perms)));
                            }
                            eprintln!("host: {text}");
                            hd.notice(text);
                            hd.update(hwnd, co.meter, co.warn, None);
                        }
                    }
                    seen_info = Some(now_seen);
                    if info != Some((codec, w, h, fps)) || vfmt != (hdr10, yuv444, deep) {
                        info = Some((codec, w, h, fps));
                        vfmt = (hdr10, yuv444, deep);
                        scaler = None;
                        cas = None;
                        dec = None;
                        wave = None;
                        wave_frame = None;
                        #[cfg(feature = "stream")]
                        {
                            nv = None;
                        }
                        // A janela muda para HDR10 (10 bits, PQ, BT.2020) e volta.
                        if hdr10 != hdr_out {
                            let fmt = if hdr10 { DXGI_FORMAT_R10G10B10A2_UNORM } else { DXGI_FORMAT_B8G8R8A8_UNORM };
                            let cs = if hdr10 { DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020 } else { DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709 };
                            let done = resize_swap(&d, &swap, fmt, swap_flags).and_then(|_| swap.cast::<IDXGISwapChain3>()?.SetColorSpace1(cs));
                            match done {
                                Ok(()) => hdr_out = hdr10,
                                Err(e) => eprintln!("janela HDR10: {e:?}"),
                            }
                        }
                        if codec == VideoCodec::Wave {
                            wave = match super::wave::WaveDecoder::new(&d, w, h, VideoFmt { hdr10, yuv444, deep: false }) {
                                Ok(x) => {
                                    eprintln!("PyroWave {}: Vulkan aberto em {:.0} ms", super::wave::fmt_name(x.vf), x.open_ms());
                                    Some(x)
                                }
                                Err(e) => {
                                    // Sem o PyroWave aqui: a descrição nova da tela faz o host voltar ao automático.
                                    eprintln!("{}; pedindo outro codec ao host", e.message());
                                    codecs &= !WAVE;
                                    let mut again = Vec::new();
                                    write(&mut again, &Msg::Hello { w: screen_w, h: screen_h, hz: ask_hz(co.fps), codecs, pid: std::process::id(), flags });
                                    link.send(&again);
                                    link.send(&again);
                                    None
                                }
                            };
                        } else if yuv444 {
                            #[cfg(feature = "stream")]
                            {
                                use crate::capture::nvdec::{Draw444, Nvdec};
                                let std_codec = match codec {
                                    VideoCodec::Std(c) => c,
                                    VideoCodec::Wave => Codec::Hevc,
                                };
                                let ten = hdr10 || deep;
                                nv = match Nvdec::new_ex(&d.dev, w, h, std_codec, ten).and_then(|n| Ok((n, Draw444::new_ex(&d.dev, h, hdr10, ten)?))) {
                                    Ok(x) => Some(x),
                                    Err(e) => {
                                        eprintln!("sem NVDEC para o 4:4:4: {e:?}");
                                        None
                                    }
                                };
                            }
                            #[cfg(not(feature = "stream"))]
                            eprintln!("o 4:4:4 só existe compilando com --features stream");
                        } else if let VideoCodec::Std(c) = codec {
                            dec = match Decoder::new(&d.dev, c, w, h, fps, None, hdr10 || deep) {
                                Ok(x) => Some(x),
                                Err(e) => {
                                    eprintln!("sem decodificador para {}: {e:?}", codec_name(codec));
                                    None
                                }
                            };
                        }
                    }
                }
                Event::Relative(r) => host_rel = r,
                Event::Cursor { visible, std, shape } => {
                    if shape.is_some() {
                        (local_shape, local_zoom) = (shape, 0.0);
                    }
                    local.1 = visible;
                    local_std = super::pointer::standard_cursor(std);
                    show_local(hwnd, local_std.or(local.0).filter(|_| local.1 && co.local_cursor));
                }
                Event::Wave { pts, parts } => {
                    // Cada quadro vale sozinho: só o mais novo vai para a tela.
                    wave_frame = Some((pts, parts));
                }
                #[cfg(feature = "stream")]
                Event::Frame(f) if nv.is_some() => {
                    let Some((n, _)) = &mut nv else { continue };
                    let t = now();
                    match n.decode(&d.ctx, &f.data, f.pts) {
                        Ok(true) => {
                            second.decode.push(now() - t);
                            nv_pts = Some(f.pts);
                        }
                        Ok(false) => {}
                        Err(_) => sh.want_key.store(true, Ordering::Relaxed),
                    }
                }
                Event::Frame(f) => {
                    let Some(dc) = &mut dec else { continue };
                    let t = now();
                    decoded.clear();
                    let p = Pkt { data: f.data, pts: f.pts, key: f.key };
                    if dc.decode(Some(&p), &mut decoded).is_err() {
                        sh.want_key.store(true, Ordering::Relaxed);
                        continue;
                    }
                    second.decode.push(now() - t);
                    // Só o mais novo vai para a tela.
                    if let Some(x) = decoded.pop() {
                        last = Some(x);
                    }
                }
            }
        }
        // Cursor local do tamanho que teria no vídeo: refeito com formato novo ou quando a escala
        // muda (janela, tela cheia, resolução do host).
        let zoom = video_zoom(hwnd);
        // Minimizada, a janela não tem tamanho: espera ela voltar. Com um cursor padrão, o formato
        // não é feito: fica para quando ele sair.
        if let Some(s) = local_shape.as_ref().filter(|_| local_std.is_none() && zoom != local_zoom && !IsIconic(hwnd).as_bool()) {
            local_zoom = zoom;
            if let Some(old) = std::mem::replace(&mut local.0, super::pointer::to_cursor(s, zoom)) {
                // Fora da janela antes de destruir: o Windows não destrói o cursor em uso.
                show_local(hwnd, None);
                let _ = DestroyCursor(old);
            }
            show_local(hwnd, local.0.filter(|_| local.1 && co.local_cursor));
        }
        second.queue = second.queue.max(arrived.saturating_sub(1) + dec.as_ref().map_or(0, |d| d.waiting()));
        // Mouse e teclado novos vão na hora; os recentes se repetem por um tempo, contra perda.
        if std::mem::take(&mut KEYS.lock().unwrap().sas) {
            eprintln!("Ctrl+Alt+Del pedido ao host");
            sas_left = 3;
        }
        if sas_left > 0 && sas_at.elapsed() >= Duration::from_millis(30) {
            write(&mut sas_pkt, &Msg::Sas);
            link.send(&sas_pkt);
            sas_left -= 1;
            sas_at = Instant::now();
        }
        let fresh: Vec<Input> = std::mem::take(&mut KEYS.lock().unwrap().pending);
        if !fresh.is_empty() {
            for (n, e) in fresh.into_iter().enumerate() {
                // Mais de INPUT_KEEP de uma vez: manda o que juntou antes que o mais velho saia sem ter ido.
                if n > 0 && n % INPUT_KEEP == 0 {
                    let list: Vec<Input> = history.iter().copied().collect();
                    write_input(&mut input_pkt, input_first, &list);
                    link.send(&input_pkt);
                }
                history.push_back(e);
                if history.len() > INPUT_KEEP {
                    history.pop_front();
                    input_first = input_first.wrapping_add(1);
                }
            }
            last_input = Instant::now();
        }
        if !history.is_empty() && (last_input > last_send || (last_input.elapsed() < Duration::from_millis(300) && last_send.elapsed() > Duration::from_millis(30))) {
            let list: Vec<Input> = history.iter().copied().collect();
            write_input(&mut input_pkt, input_first, &list);
            link.send(&input_pkt);
            last_send = Instant::now();
        }

        let cas_strength = if co.sharpen > 0 { co.sharpen as f32 / 100.0 } else if co.upscale { 0.35 } else { 0.0 };
        let bb_fmt = if hdr_out { DXGI_FORMAT_R10G10B10A2_UNORM } else { DXGI_FORMAT_B8G8R8A8_UNORM };

        #[cfg(feature = "stream")]
        if let (Some(pts), Some((n, draw))) = (nv_pts.take(), &nv) {
            wait_ready();
            let bb: ID3D11Texture2D = swap.GetBuffer(0)?;
            let (ow, oh) = buffer_size(&bb);
            let ok = if cas_strength > 0.0 {
                if cas.as_ref().is_none_or(|c| c.size != (ow, oh) || c.fmt != bb_fmt) {
                    cas = CasPass::new(&d.dev, ow, oh, bb_fmt).ok();
                }
                if let Some(c) = &mut cas {
                    draw.draw(&d.dev, &d.ctx, n, c.input(), ow, oh).and_then(|_| c.apply(&d.dev, &d.ctx, &bb, cas_strength)).is_ok()
                } else {
                    draw.draw(&d.dev, &d.ctx, n, &bb, ow, oh).is_ok()
                }
            } else {
                draw.draw(&d.dev, &d.ctx, n, &bb, ow, oh).is_ok()
            };
            if ok && present(&swap, sync, present_flags, vrr_hz, &mut shown_at) {
                owed.set(false);
                let shown = now();
                second.gaps.push(shown - std::mem::replace(&mut last_shown, shown));
                second.shown += 1;
                second.e2e.push(shown + sh.offset.load(Ordering::Relaxed) - pts);
            }
        }
        if let (Some((pts, parts)), Some(wd)) = (wave_frame.take(), &mut wave) {
            let t = now();
            match wd.decode(&parts) {
                Ok(true) => {
                    second.decode.push(now() - t);
                    wait_ready();
                    let bb: ID3D11Texture2D = swap.GetBuffer(0)?;
                    let (ow, oh) = buffer_size(&bb);
                    let vr = video_rect(wd.w, wd.h, ow, oh);
                    let ok = if cas_strength > 0.0 {
                        if cas.as_ref().is_none_or(|c| c.size != (ow, oh) || c.fmt != bb_fmt) {
                            cas = CasPass::new(&d.dev, ow, oh, bb_fmt).ok();
                        }
                        if let Some(c) = &mut cas {
                            wd.draw(&d.dev, &d.ctx, c.input(), vr).and_then(|_| c.apply(&d.dev, &d.ctx, &bb, cas_strength)).is_ok()
                        } else {
                            wd.draw(&d.dev, &d.ctx, &bb, vr).is_ok()
                        }
                    } else {
                        wd.draw(&d.dev, &d.ctx, &bb, vr).is_ok()
                    };
                    if ok && present(&swap, sync, present_flags, vrr_hz, &mut shown_at) {
                        owed.set(false);
                        let shown = now();
                        second.gaps.push(shown - std::mem::replace(&mut last_shown, shown));
                        second.shown += 1;
                        second.e2e.push(shown + sh.offset.load(Ordering::Relaxed) - pts);
                    }
                }
                Ok(false) => {}
                Err(e) => eprintln!("{}", e.message()),
            }
        }
        if let (Some(f), Some((_, w, h, fps))) = (last, info) {
            if let Some((tex, slice)) = f.texture() {
                wait_ready();
                let bb: ID3D11Texture2D = swap.GetBuffer(0)?;
                let (ow, oh) = buffer_size(&bb);
                if scaler.as_ref().is_none_or(|s| s.size != (w, h, ow, oh) || s.hdr != hdr_out) {
                    scaler = Scaler::new(&d, w, h, ow, oh, fps, hdr_out, co.upscale).ok();
                }
                if let Some(s) = &mut scaler {
                    let ok = if cas_strength > 0.0 {
                        if cas.as_ref().is_none_or(|c| c.size != (ow, oh) || c.fmt != bb_fmt) {
                            cas = CasPass::new(&d.dev, ow, oh, bb_fmt).ok();
                        }
                        if let Some(c) = &mut cas {
                            s.blt(&tex, slice, c.input()).and_then(|_| c.apply(&d.dev, &d.ctx, &bb, cas_strength)).is_ok()
                        } else {
                            s.blt(&tex, slice, &bb).is_ok()
                        }
                    } else {
                        s.blt(&tex, slice, &bb).is_ok()
                    };
                    if ok && present(&swap, sync, present_flags, vrr_hz, &mut shown_at) {
                        owed.set(false);
                        let shown = now();
                        second.gaps.push(shown - std::mem::replace(&mut last_shown, shown));
                        second.shown += 1;
                        second.e2e.push(shown + sh.offset.load(Ordering::Relaxed) - f.pts);
                    }
                }
            }
        }
        // Publica telemetria ao vivo a 60 Hz na memória compartilhada.
        if tel_at.elapsed() >= Duration::from_millis(16) {
            tel_at = Instant::now();
            if let Some(shm) = super::ipc::global() {
                let codec_id = match info.map(|i| i.0) {
                    Some(VideoCodec::Std(Codec::H264)) => 0,
                    Some(VideoCodec::Std(Codec::Hevc)) => 1,
                    Some(VideoCodec::Std(Codec::Av1)) => 2,
                    Some(VideoCodec::Wave) => 3,
                    None => 255,
                };
                let fps_x10 = ((second.shown as f64 / tick.elapsed().as_secs_f64().max(0.016)) * 10.0) as u32;
                let rtt_us = (sh.rtt.load(Ordering::Relaxed).max(0) / 10) as u32;
                let e2e_us = (second.e2e.last().copied().unwrap_or(0).max(0) / 10) as u32;
                let mbps_x10 = ((sh.bytes.load(Ordering::Relaxed).saturating_sub(bytes_mark) as f64 * 8.0 / tick.elapsed().as_secs_f64().max(0.016) / 1e5)) as u32;
                shm.write_view_telemetry(fps_x10, e2e_us, rtt_us, mbps_x10, sh.lost.load(Ordering::Relaxed), codec_id, was_reconnecting);
            }
        }

        if tick.elapsed() >= Duration::from_secs(1) {
            let bytes = sh.bytes.load(Ordering::Relaxed);
            let mbps = (bytes - bytes_mark) as f64 * 8.0 / tick.elapsed().as_secs_f64() / 1e6;
            bytes_mark = bytes;
            let rtt = sh.rtt.load(Ordering::Relaxed);
            second.rtt.push(rtt);
            if start.elapsed() > warm && !sh.mute {
                fill.push(sh.spk.fill.load(Ordering::Relaxed) as i64);
            }
            let fps_now = second.shown as f64 / tick.elapsed().as_secs_f64();
            let lost_total = sh.lost.load(Ordering::Relaxed);
            let detail = co.meter == 2;
            sh.detail.store(detail, Ordering::Relaxed);
            if let Some(h) = &mut hud {
                let sample = hud::Sample {
                    gpu: if detail { gpu_use.get() } else { None },
                    host_gpu: if detail { *sh.host_gpu.lock().unwrap() } else { None },
                    rtt_ms: rtt as f64 / 10_000.0,
                    e2e_ms: pct(&mut second.e2e.clone(), 0.5),
                    decode_ms: pct(&mut second.decode.clone(), 0.5),
                    queue: second.queue,
                    fps: fps_now,
                    mbps,
                    lost: lost_total.saturating_sub(lost_mark),
                    lost_total,
                    shown: second.shown,
                    // O que está no ar (a descrição do host), não o que foi pedido.
                    video: info.map(|(c, w, h, _)| format!("{w}x{h} {} · {} · {} bits", codec_name(c), if vfmt.1 { "4:4:4" } else { "4:2:0" }, if vfmt.0 || vfmt.2 { 10 } else { 8 })).unwrap_or_default(),
                    route: link.route(),
                    priority: host_priority,
                };
                // Toast discreto de progresso para transferências P2P ativas disparadas por arrastar-e-soltar.
                let fsnap = super::files::snapshot();
                if let Some(tr) = fsnap.transfers.iter().find(|t| t.total_bytes > 0 && t.done_bytes < t.total_bytes) {
                    let pct_done = (tr.done_bytes * 100 / tr.total_bytes.max(1)).min(100);
                    let msg = format!("Arquivo «{}»: {pct_done}%", tr.name);
                    if msg != last_file_toast {
                        h.notice(msg.clone());
                        last_file_toast = msg;
                    }
                } else {
                    last_file_toast.clear();
                }
                lat.add(sample.rtt_ms, Some(sample.e2e_ms));
                h.update(hwnd, co.meter, co.warn, info.is_some().then_some(&sample));
            }
            lost_mark = lost_total;
            let extra = fmt_label(vfmt);
            let title = match info {
                Some((c, w, h, _)) => format!(
                    "Prisma · {}x{} {}{} · {:.0} q/s · {:.1} Mbit/s · rede {:.1} ms · ponta a ponta {:.1} ms · perdidos {} · {}{}",
                    w,
                    h,
                    codec_name(c),
                    extra,
                    fps_now,
                    mbps,
                    rtt as f64 / 10_000.0,
                    pct(&mut second.e2e.clone(), 0.5),
                    sh.lost.load(Ordering::Relaxed),
                    link.route(),
                    pads_text(&sh)
                ),
                None => format!("Prisma · conectando ({})", link.route()),
            };
            let _ = SetWindowTextW(hwnd, &HSTRING::from(title));
            // Só o relatório (`out_file`) usa o total; sem ele as listas cresceriam a sessão toda.
            if out_file.is_some() && start.elapsed() > warm {
                total.shown += second.shown;
                total.e2e.append(&mut second.e2e);
                total.decode.append(&mut second.decode);
                total.rtt.append(&mut second.rtt);
                total.gaps.append(&mut second.gaps);
            }
            second = Stats::default();
            tick = Instant::now();
        }
    }

    sh.quit.store(true, Ordering::Relaxed);
    show_local(hwnd, None);
    if let Some(c) = local.0.take() {
        let _ = DestroyCursor(c);
    }
    if clipped.is_some() {
        let _ = ClipCursor(None);
    }
    if let Some(h) = hook {
        let _ = UnhookWindowsHookEx(h);
    }
    drop(hud);
    if let Some(p) = player {
        let _ = p.join();
    }
    let mut bye = Vec::new();
    write(&mut bye, &Msg::Bye);
    link.send(&bye);
    let _ = rx.join();
    if let Some(t) = pad_thread {
        let _ = t.join();
    }
    if let Some(t) = mic_thread {
        let _ = t.join();
    }
    if dropped_any {
        super::files::shutdown();
    }
    let _ = CloseHandle(wake);

    if let Some(path) = out_file {
        let secs = start.elapsed().saturating_sub(warm).as_secs_f64().max(0.001);
        let mut s = String::from("Assistir pela rede (fase 1)\n");
        if let Some((c, w, h, fps)) = info {
            s += &format!("vídeo: {w}x{h} a {fps} quadros/s, {}\n", codec_name(c));
        }
        s += &format!("caminho: {}
", link.route());
        s += &format!("tela daqui: {screen_w}x{screen_h} a {hz} Hz, tearing {}, VRR {}\n", if tearing { "permitido" } else { "não" }, if vrr_hz > 0 { "ligado" } else { "desligado" });
        s += &format!(
            "quadros mostrados: {:.1}/s, perdidos: {} ({} consertados sem quadro-chave)\n",
            total.shown as f64 / secs,
            sh.lost.load(Ordering::Relaxed),
            sh.recovered.load(Ordering::Relaxed)
        );
        s += &format!("recebido: {:.1} Mbit/s em média\n", sh.bytes.load(Ordering::Relaxed) as f64 * 8.0 / start.elapsed().as_secs_f64() / 1e6);
        s += &format!("rede (ida e volta): mediana {:.2} ms\n", pct(&mut total.rtt, 0.5));
        s += &format!("decodificação: mediana {:.2} ms, p95 {:.2} ms\n", pct(&mut total.decode, 0.5), pct(&mut total.decode, 0.95));
        s += &format!(
            "ponta a ponta (da tela do host até mostrar aqui): mediana {:.2} ms, p95 {:.2} ms, máx {:.2} ms\n",
            pct(&mut total.e2e, 0.5),
            pct(&mut total.e2e, 0.95),
            pct(&mut total.e2e, 1.0)
        );
        if let Some((.., fps)) = info {
            s += &gap_line(&mut total.gaps, fps);
        }
        let blocks = sh.audio_blocks.load(Ordering::Relaxed);
        if sh.mute {
            s += &format!("som: {blocks} blocos de 5 ms recebidos, {} perdidos, sem tocar\n", sh.audio_lost.load(Ordering::Relaxed));
        } else {
            fill.sort_unstable();
            let med = fill.get(fill.len() / 2).copied().unwrap_or(0) as f64 * 1000.0 / AUDIO_RATE as f64;
            s += &format!(
                "som: {blocks} blocos de 5 ms recebidos, {} perdidos, {} vezes acabou antes do próximo, espera na saída {:.1} ms (mediana)\n",
                sh.audio_lost.load(Ordering::Relaxed),
                sh.spk.underruns.load(Ordering::Relaxed),
                med
            );
        }
        let _ = std::fs::write(path, s);
    }
    Ok(())
}

/// O ritmo dos quadros mostrados: mediana, p95 e desvio do intervalo, e quantos passaram de 1,5
/// intervalo do vídeo (um quadro que a tela repetiu).
pub(super) fn gap_line(gaps: &mut [i64], fps: u32) -> String {
    let n = gaps.len().max(1) as f64;
    let mean = gaps.iter().sum::<i64>() as f64 / n;
    let sd = (gaps.iter().map(|g| (*g as f64 - mean).powi(2)).sum::<f64>() / n).sqrt();
    let slow = gaps.iter().filter(|g| **g * 2 > 3 * 10_000_000 / fps.max(1) as i64).count();
    format!(
        "intervalo entre quadros mostrados: mediana {:.2} ms, p95 {:.2} ms, desvio {:.2} ms, {slow} acima de 1,5 quadro
",
        pct(gaps, 0.5),
        pct(gaps, 0.95),
        sd / 10_000.0
    )
}

/// Nome do modo imersivo para a nota da tela.
fn immersive_name(m: u8) -> String {
    crate::i18n::tr(["desligado", "só o mouse", "só o teclado", "mouse e teclado", "tudo"][opts::IMMERSIVE.iter().position(|v| *v == m).unwrap_or(3)]).into_owned()
}

/// Nome do medidor para a nota da tela.
fn meter_name(m: u8) -> String {
    crate::i18n::tr(["desligado", "simples", "detalhado"][m.min(2) as usize]).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_moves_add_up_until_sent() {
        let mut p = vec![Input::Move { x: 1, y: 2 }];
        push_rel(&mut p, 0, 0);
        push_rel(&mut p, 3, -4);
        push_rel(&mut p, 2, 1);
        assert_eq!(p, vec![Input::Move { x: 1, y: 2 }, Input::Rel { dx: 5, dy: -3 }]);
        // Um deslocamento só acima do i16 é cortado no limite (a soma não passa dele).
        push_rel(&mut p, 40000, 0);
        assert_eq!(p[2..], [Input::Rel { dx: i16::MAX, dy: 0 }]);
        p.push(Input::Button { button: 0, down: true });
        push_rel(&mut p, 1, 1);
        assert_eq!(p.last(), Some(&Input::Rel { dx: 1, dy: 1 }));
    }

    #[test]
    fn shift_released_without_message_goes_up() {
        // Os dois Shifts desceram; o esquerdo subiu sem WM_KEYUP e o direito sobe agora.
        let held = [(0x2A, false), (0x36, false), (0x1E, false)];
        let down = |vk: VIRTUAL_KEY| vk == VK_RSHIFT;
        assert_eq!(stale_mods(&held, (0x36, false), down), vec![(0x2A, false)]);
        // Tudo apertado de verdade: nada sobe, e a tecla A não é modificador.
        assert!(stale_mods(&held, (0x1E, false), |_| true).is_empty());
    }

    #[test]
    fn client_shortcuts_reach_the_hook() {
        let mut k = Keys { keyboard: true, mouse: false, pad_keys: false, video: (0, 0), pending: Vec::new(), held: Vec::new(), buttons: [false; 5], sas: false, menu: false, key_menu: (0, 0), key_full: (0, 0), key_cad: (0, 0), key_disc: (0, 0), key_imm: (0, 0), key_meter: (0, 0), key_sound: (0, 0), acts: Vec::new(), immersive: 7, rel: false, dropped: Vec::new() };
        let co = ClientOpts { key_disc: (crate::config::MOD_CTRL, b'Q' as u32), ..ClientOpts::default() };
        set_keys(&mut k, &co);
        // Menu padrão com Ctrl, Alt e Shift apertados fica aqui; só com Ctrl e Shift (o Alt que faltava), vai.
        assert!(own_key(&k, (opts::mods_now(true, true, true), b'P' as u32), 0x19, false));
        assert!(!own_key(&k, (opts::mods_now(true, false, true), b'P' as u32), 0x19, false));
        assert!(own_key(&k, (crate::config::MOD_CTRL, b'Q' as u32), 0x10, false));
    }

    #[test]
    fn page_changes_become_menu_picks() {
        let co = ClientOpts::default();
        assert!(page_picks(&co, &co, &co).is_empty());
        // A página pôs o imersivo Tudo e ligou o ritmo constante; a placa não é do menu.
        let new = ClientOpts { immersive: 7, constant: !co.constant, gpu: "Outra".into(), ..co.clone() };
        let p = page_picks(&co, &new, &co);
        assert!(matches!(p[..], [hud::Pick::Immersive(7), hud::Pick::Constant]), "{p:?}");
        // O menu trocou o aviso e a gravação falhou: o arquivo igual não desfaz a troca.
        let menu = ClientOpts { warn: !co.warn, ..co.clone() };
        assert!(page_picks(&co, &co, &menu).is_empty());
        // A gravação do menu chegou ao arquivo: já está na conexão, nada a escolher.
        assert!(page_picks(&co, &menu, &menu).is_empty());
    }

    #[test]
    fn vrr_keeps_frames_inside_the_screen_rate() {
        let hz = 120;
        assert_eq!(vrr_gap(Duration::ZERO, hz), Duration::from_nanos(8_333_333));
        assert_eq!(vrr_gap(Duration::from_millis(3), hz), Duration::from_nanos(5_333_333));
        assert_eq!(vrr_gap(Duration::from_millis(20), hz), Duration::ZERO);
        assert!(vrr_gap(Duration::ZERO, 0) > Duration::ZERO);
    }

    #[test]
    fn fec_late_packet_completes_prev_frame_after_next_started() {
        let mut rx = StdRx::new();
        // Quadro 10 (key): chegam 2 de 3 pacotes.
        assert!(rx.push(10, 0, 3, true, 100, b"a", false).frame.is_none());
        assert!(rx.push(10, 1, 3, true, 100, b"b", false).frame.is_none());
        // Começa o quadro 11 antes da paridade do FEC refazer o pacote 2 de 10.
        let r = rx.push(11, 0, 2, false, 110, b"x", false);
        assert!(r.frame.is_none() && r.lost == 0 && r.nack.is_none());
        // O FEC devolve o pacote faltante do quadro 10: completa na hora sem perda.
        let r = rx.push(10, 2, 3, true, 100, b"c", false);
        let f10 = r.frame.expect("quadro 10 deveria completar em prev");
        assert!(f10.key && f10.pts == 100 && f10.data == b"abc");
        assert_eq!((r.lost, r.nack), (0, None));
        // O resto do quadro 11 completa em seguida sem falhas.
        let r = rx.push(11, 1, 2, false, 110, b"y", false);
        let f11 = r.frame.expect("quadro 11 deveria completar");
        assert!(!f11.key && f11.data == b"xy");
        assert_eq!((r.lost, r.nack), (0, None));
    }

    #[test]
    fn lost_counts_multi_frame_gap_and_waiting_key_discards() {
        let mut rx = StdRx::new();
        assert!(rx.push(10, 0, 1, true, 100, b"k10", false).frame.is_some());
        // Somem 11, 12 e 13; P-frame 14 chega inteiro sem `recover` -> espera key e conta 4 perdidos (3 da lacuna + 14 descartado).
        let r = rx.push(14, 0, 1, false, 140, b"p14", false);
        assert!(r.frame.is_none() && r.nack.is_none() && r.lost == 4, "lost={}", r.lost);
        // P-frame 15 completo enquanto espera keyframe conta mais 1 perdido.
        let r = rx.push(15, 0, 1, false, 150, b"p15", false);
        assert!(r.frame.is_none() && r.lost == 1, "lost={}", r.lost);
        // Keyframe 16 destrava e não soma perda.
        let r = rx.push(16, 0, 1, true, 160, b"k16", false);
        assert!(r.frame.is_some() && r.lost == 0);
        // Com `recover = true`: 17 e 18 parciais; quando 19 começa, 17 sai como perdido e pede Nack(17); 18 completa depois sem perda.
        assert!(rx.push(17, 0, 2, false, 170, b"a", true).frame.is_none());
        assert!(rx.push(18, 0, 2, false, 180, b"x", true).frame.is_none());
        let r = rx.push(19, 0, 2, false, 190, b"m", true);
        assert_eq!((r.lost, r.nack), (1, Some(17)));
        let r = rx.push(18, 1, 2, false, 180, b"y", true);
        let f18 = r.frame.expect("quadro 18 deveria completar depois do Nack de 17");
        assert_eq!((f18.data.as_slice(), r.lost, r.nack), (b"xy".as_slice(), 0, None));
    }

    #[test]
    fn push_audio_capped_bounds_ram_and_preserves_channel_alignment() {
        let mut q = VecDeque::new();
        let ch = 6usize;
        // Empurra 1.5 s de 5.1: deve ficar limitado a 1.0 s e manter alinhamento múltiplo de 6.
        push_audio_capped(&mut q, ch, (0..(AUDIO_QUEUE_MAX_FRAMES + 24_000) * ch).map(|i| (i % 6) as i16));
        assert_eq!(q.len(), AUDIO_QUEUE_MAX_FRAMES * ch);
        assert_eq!(q[0], 0);
        assert_eq!(q[1], 1);
        assert_eq!(q[5], 5);
    }
}

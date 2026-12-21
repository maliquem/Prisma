//! Microfone de quem assiste: quem assiste capta a entrada padrão dele e manda em blocos de 10 ms
//! ([`Msg::Mic`]); o host toca no CABLE Input do VB-CABLE, e os programas de lá ouvem o CABLE
//! Output como microfone. Só com a permissão [`MIC`] do aparelho. Host antigo ignora o tipo 27.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Media::Audio::eCapture;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

use super::audio_dsp::MicDenoiser;
use super::view::{play_until, Speaker};
use super::*;
use crate::capture::sound;

/// Abaixo disso (uns -54 dB) o bloco é silêncio e não vai: poupa a rede e solta a vez.
const GATE: i16 = 64;
/// Quem fala fica com a vez até ficar calado por este tempo.
const HOLD: Duration = Duration::from_secs(1);

/// Um bloco estéreo em ponto flutuante vira um canal em 16 bits.
fn mono(lr: &[f32]) -> i16 {
    (((lr[0] + lr[1]) * 0.5).clamp(-1.0, 1.0) * 32767.0) as i16
}

fn mic_step<S>(
    perm: bool,
    src: &mut Option<S>,
    last_try: &mut Option<Instant>,
    last_err: &mut String,
    now: Instant,
    open: impl FnOnce() -> std::result::Result<S, String>,
    stop: impl FnOnce(S),
    read: impl FnOnce(&S) -> bool,
) -> bool {
    if !perm {
        if let Some(s) = src.take() {
            stop(s);
            eprintln!("microfone: parado (o host não deu a permissão)");
        }
        *last_try = None;
        last_err.clear();
        return false;
    }
    if src.is_none() && last_try.is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(1)) {
        *last_try = Some(now);
        match open() {
            Ok(s) => {
                last_err.clear();
                eprintln!("microfone: mandando a entrada padrão ao host");
                *src = Some(s);
            }
            Err(e) => {
                let err = format!("microfone: a entrada padrão não abriu: {e}");
                if err != *last_err {
                    eprintln!("{err}");
                    *last_err = err;
                }
            }
        }
    }
    if let Some(s) = src.as_ref() {
        if !read(s) {
            if let Some(s) = src.take() {
                stop(s);
            }
            *last_try = None;
            return false;
        }
        return true;
    }
    false
}

/// Quem assiste: capta a entrada padrão, aplica filtro espectral/anti-clique leve e manda ao host
/// enquanto ele der a permissão, até `quit`.
pub(super) fn send_until(link: Arc<dyn Link>, perms: &AtomicU8, quit: &AtomicBool) {
    let denoise = ClientOpts::load().mic_denoise;
    send_until_with_denoise(link, perms, quit, denoise);
}

pub(super) fn send_until_with_denoise(link: Arc<dyn Link>, perms: &AtomicU8, quit: &AtomicBool, denoise: bool) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let mut src: Option<sound::Source> = None;
    let mut last_try: Option<Instant> = None;
    let mut last_err = String::new();
    let mut raw: Vec<f32> = Vec::new();
    let mut block: Vec<i16> = Vec::with_capacity(MIC_BLOCK);
    let mut bytes = Vec::with_capacity(MIC_BLOCK * 2);
    let mut out = Vec::with_capacity(MTU);
    let mut denoiser = MicDenoiser::new(AUDIO_RATE as f32);
    while !quit.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(5));
        let ok = mic_step(
            perms.load(Ordering::Relaxed) & MIC != 0,
            &mut src,
            &mut last_try,
            &mut last_err,
            Instant::now(),
            || unsafe { sound::open_on("", eCapture, false) }.map_err(|e| format!("{e:?}")),
            |s| unsafe {
                let _ = s.client.Stop();
            },
            |s| unsafe { sound::read(s, &mut raw) },
        );
        if !ok {
            raw.clear();
            block.clear();
            continue;
        }
        for lr in raw.chunks_exact(2) {
            block.push(mono(lr));
            if block.len() == MIC_BLOCK {
                let active = if denoise {
                    denoiser.process_i16(&mut block)
                } else {
                    block.iter().any(|v| v.unsigned_abs() >= GATE as u16)
                };
                if active {
                    bytes.clear();
                    bytes.extend(block.iter().flat_map(|v| v.to_le_bytes()));
                    write(&mut out, &Msg::Mic(&bytes));
                    link.send(&out);
                }
                block.clear();
            }
        }
        raw.clear();
    }
    if let Some(s) = src {
        unsafe {
            let _ = s.client.Stop();
        }
    }
}

/// O host: toca o microfone de um convidado por vez — no VB-CABLE quando instalado, ou direto na
/// saída padrão do Windows quando a captura por processo exclui o próprio Prisma (zero VB-CABLE!).
pub(super) struct Cable {
    spk: Arc<Speaker>,
    quit: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    /// Quem fala agora (a chave do aparelho) e quando chegou o último bloco.
    owner: Option<(String, Instant)>,
    /// Verdadeiro quando está tocando direto na saída padrão (sem VB-CABLE).
    direct: bool,
}

impl Cable {
    /// Tenta o VB-CABLE primeiro; se não estiver instalado e `allow_direct` for verdadeiro, toca
    /// diretamente na saída padrão do host (o host ativa exclusão por processo para zero eco).
    pub(super) fn open_with_fallback(allow_direct: bool) -> Option<Cable> {
        let (id, direct) = match crate::sys::vbcable::input_id() {
            Some(id) => (id, false),
            None if allow_direct => (String::new(), true),
            None => return None,
        };
        let spk = Arc::new(Speaker::new(false));
        let quit = Arc::new(AtomicBool::new(false));
        let (s2, q2) = (spk.clone(), quit.clone());
        let thread = std::thread::Builder::new().name("compartilhar-microfone".into()).spawn(move || play_until(&s2, &q2, &id)).ok();
        if direct {
            eprintln!("microfone: reproduzindo voz do convidado direto na saída padrão (sem VB-CABLE, com exclusão de eco)");
        }
        Some(Cable { spk, quit, thread, owner: None, direct })
    }

    /// Verdadeiro quando a voz do convidado está saindo diretamente na saída padrão do host.
    pub(super) fn is_direct(&self) -> bool {
        self.direct
    }

    /// Um bloco de `who`. Outro falando há menos de [`HOLD`]: o bloco cai.
    // shortcut: uma voz por vez; misturar as vozes se várias pessoas precisarem falar juntas.
    pub(super) fn push(&mut self, who: &str, data: &[u8]) {
        let now = Instant::now();
        if self.owner.as_ref().is_some_and(|(o, t)| o != who && now.duration_since(*t) < HOLD) {
            return;
        }
        if !self.owner.as_ref().is_some_and(|(o, _)| o == who) {
            self.owner = Some((who.to_string(), now));
        }
        if let Some(o) = &mut self.owner {
            o.1 = now;
        }
        let mut q = self.spk.audio.lock().unwrap();
        // Sem a linha que toca (o aparelho sumiu), a fila não cresce para sempre.
        if q.len() > AUDIO_RATE as usize * 2 {
            q.clear();
        }
        for s in data.chunks_exact(2) {
            let v = i16::from_le_bytes([s[0], s[1]]);
            q.extend([v, v]);
        }
    }
}

impl Drop for Cable {
    fn drop(&mut self) {
        self.quit.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estereo_vira_um_canal() {
        assert_eq!(mono(&[1.0, 1.0]), 32767);
        assert_eq!(mono(&[-2.0, -2.0]), -32767);
        assert_eq!(mono(&[0.5, -0.5]), 0);
    }

    #[test]
    fn uma_voz_por_vez() {
        let mut c = Cable { spk: Arc::new(Speaker::new(false)), quit: Arc::new(AtomicBool::new(false)), thread: None, owner: None, direct: false };
        c.push("a", &[1, 0, 2, 0]);
        c.push("b", &[3, 0]);
        // Os dois blocos de "a" em estéreo; "b" esperou a vez.
        assert_eq!(c.spk.audio.lock().unwrap().len(), 4);
        // "a" calado por mais de HOLD: "b" fala.
        c.owner.as_mut().unwrap().1 -= HOLD;
        c.push("b", &[3, 0]);
        assert_eq!(c.spk.audio.lock().unwrap().back(), Some(&3));
        assert_eq!(c.owner.as_ref().unwrap().0, "b");
    }

    #[test]
    fn microfone_tenta_de_novo_sem_morrer() {
        let (mut src, mut last_try, mut last_err) = (None::<u32>, None, String::new());
        let t0 = Instant::now();
        // Falha inicial não encerra; espera 1 s antes de tentar outra vez.
        assert!(!mic_step(true, &mut src, &mut last_try, &mut last_err, t0, || Err("ocupado".into()), |_| {}, |_| true));
        assert!(src.is_none());
        let mut called = false;
        assert!(!mic_step(true, &mut src, &mut last_try, &mut last_err, t0 + Duration::from_millis(200), || { called = true; Ok(1) }, |_| {}, |_| true));
        assert!(!called);
        // Após 1 s, abre e lê normalmente.
        assert!(mic_step(true, &mut src, &mut last_try, &mut last_err, t0 + Duration::from_secs(1), || Ok(1), |_| {}, |_| true));
        assert_eq!(src, Some(1));
        // Erro de leitura solta o dispositivo e reabre na chamada seguinte.
        let mut stopped = 0;
        assert!(!mic_step(true, &mut src, &mut last_try, &mut last_err, t0 + Duration::from_secs(2), || Ok(2), |s| stopped = s, |_| false));
        assert_eq!(stopped, 1);
        assert!(src.is_none());
        assert!(mic_step(true, &mut src, &mut last_try, &mut last_err, t0 + Duration::from_secs(2), || Ok(2), |_| {}, |_| true));
        assert_eq!(src, Some(2));
    }
}

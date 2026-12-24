//! Mantém a saída de som acordada com um fluxo sem som audível.
//! Sem isso, HDMI e Dolby dormem no silêncio e cortam o começo do próximo som.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::core::*;
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::KernelStreaming::WAVE_FORMAT_EXTENSIBLE;
use windows::Win32::Media::Multimedia::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
use windows::Win32::System::Com::*;
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};

/// 0 desligado, 1 silêncio puro, 2 sinal mínimo.
static MODE: AtomicU8 = AtomicU8::new(0);

/// Fluxo tocando impede a suspensão automática: longe do PC (sem entrada nem outro áudio ativo) ele para sozinho.
const IDLE: Duration = Duration::from_secs(600);
const PULSE_HZ: u32 = 50;
/// Um degrau de 16 bits: alguns aparelhos tratam zero puro como fim do sinal.
const PULSE: f32 = 1.0 / 65536.0;
/// IEEE Float PCM tag (`WAVE_FORMAT_IEEE_FLOAT`).
const WAVE_FORMAT_IEEE_FLOAT_TAG: u16 = 0x0003;

struct WakeState {
    mode: u8,
    epoch: u64,
    running: bool,
}

static WAKE: OnceLock<(Mutex<WakeState>, Condvar)> = OnceLock::new();

fn wake_pair() -> &'static (Mutex<WakeState>, Condvar) {
    WAKE.get_or_init(|| {
        (
            Mutex::new(WakeState {
                mode: 0,
                epoch: 0,
                running: false,
            }),
            Condvar::new(),
        )
    })
}

pub fn set(mode: u8) {
    MODE.store(mode, Ordering::Release);
    let (lock, cvar) = wake_pair();
    let mut spawn = false;
    {
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        st.mode = mode;
        st.epoch = st.epoch.wrapping_add(1);
        if mode > 0 && !st.running {
            st.running = true;
            spawn = true;
        }
    }
    cvar.notify_all();
    if spawn {
        let res = std::thread::Builder::new().name("som acordado".into()).spawn(|| unsafe {
            let com_ok = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
            run();
            if com_ok {
                CoUninitialize();
            }
        });
        if res.is_err() {
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            st.running = false;
        }
    }
}

/// Acorda o loop instantaneamente (< 1 ms) quando a saída padrão ou os dispositivos mudam.
pub fn notify_device_change() {
    let (lock, cvar) = wake_pair();
    let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
    st.epoch = st.epoch.wrapping_add(1);
    drop(st);
    cvar.notify_all();
}

/// Espera até `timeout` ou até o modo cair para 0, o `epoch` mudar ou `default_output_seq` mudar.
/// Retorna `(mode_atual, epoch_atual, acordou_por_mudanca)`.
fn wait_or_wake(expected_epoch: u64, expected_seq: u64, timeout: Duration) -> (u8, u64, bool) {
    let (lock, cvar) = wake_pair();
    let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    if guard.mode == 0 || guard.epoch != expected_epoch || super::audio::default_output_seq() != expected_seq {
        return (guard.mode, guard.epoch, true);
    }
    let (g, _) = cvar
        .wait_timeout_while(guard, timeout, |st| {
            st.mode != 0 && st.epoch == expected_epoch && super::audio::default_output_seq() == expected_seq
        })
        .unwrap_or_else(|e| e.into_inner());
    let changed = g.mode == 0 || g.epoch != expected_epoch || super::audio::default_output_seq() != expected_seq;
    (g.mode, g.epoch, changed)
}

fn idle() -> Duration {
    let mut info = LASTINPUTINFO {
        cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    unsafe {
        if !GetLastInputInfo(&mut info).as_bool() {
            return Duration::ZERO;
        }
        Duration::from_millis(GetTickCount().wrapping_sub(info.dwTime) as u64)
    }
}

unsafe fn default_id(en: &IMMDeviceEnumerator) -> Option<(IMMDevice, String)> {
    let dev = en.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
    let raw = dev.GetId().ok()?;
    let id = raw.to_string().unwrap_or_default();
    CoTaskMemFree(Some(raw.0 as *const _));
    Some((dev, id))
}

/// Verifica se existe outra sessão de reprodução ativa neste aparelho (chamado apenas após 10 min sem teclado/mouse).
unsafe fn has_other_active_session(dev: &IMMDevice) -> bool {
    let Ok(mgr) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
        return false;
    };
    let Ok(list) = mgr.GetSessionEnumerator() else {
        return false;
    };
    let own_pid = std::process::id();
    let count = list.GetCount().unwrap_or(0);
    for i in 0..count {
        let Ok(ctl) = list.GetSession(i) else { continue };
        if ctl.GetState().unwrap_or(AudioSessionStateInactive) != AudioSessionStateActive {
            continue;
        }
        let Ok(ctl2) = ctl.cast::<IAudioSessionControl2>() else { continue };
        let pid = ctl2.GetProcessId().unwrap_or(0);
        if pid != 0 && pid != own_pid {
            return true;
        }
    }
    false
}

unsafe fn is_float32_format(fmt: *const WAVEFORMATEX) -> bool {
    if fmt.is_null() {
        return false;
    }
    let tag = (*fmt).wFormatTag;
    let bits = (*fmt).wBitsPerSample;
    if tag == WAVE_FORMAT_IEEE_FLOAT_TAG && bits == 32 {
        return true;
    }
    if tag == WAVE_FORMAT_EXTENSIBLE as u16 && bits == 32 && (*fmt).cbSize >= 22 {
        let sub = std::ptr::addr_of!((*(fmt as *const WAVEFORMATEXTENSIBLE)).SubFormat).read_unaligned();
        return sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
    }
    false
}

/// Teste: toca alguns segundos e diz o que o Windows respondeu.
#[cfg(debug_assertions)]
pub fn probe(mode: u8, secs: u64) -> String {
    unsafe {
        let com_ok = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let out = (|| {
            let (lock, cvar) = wake_pair();
            {
                let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
                st.mode = mode;
                st.epoch = st.epoch.wrapping_add(1);
            }
            MODE.store(mode, Ordering::Release);
            cvar.notify_all();
            let Ok(en) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else {
                return "sem enumerador".into();
            };
            let Some((dev, id)) = default_id(&en) else { return "sem saida".into() };
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(secs));
                set(0);
            });
            let seq = super::audio::default_output_seq();
            format!("{id}: {:?} idle {:?}", stream(&en, &dev, &id, seq), idle())
        })();
        if com_ok {
            CoUninitialize();
        }
        out
    }
}

unsafe fn run() {
    let en = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL).ok();
    let mut last_other_audio: Option<Instant> = None;
    let mut last_session_check: Option<Instant> = None;
    loop {
        let epoch = {
            let (lock, cvar) = wake_pair();
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            if st.mode == 0 {
                // Limpa `running` atomicamente sob o mesmo mutex para eliminar janela perdida de re-enable.
                st.running = false;
                drop(st);
                cvar.notify_all();
                break;
            }
            st.epoch
        };
        let Some(ref en) = en else {
            let (lock, cvar) = wake_pair();
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            st.running = false;
            drop(st);
            cvar.notify_all();
            break;
        };
        let seq = super::audio::default_output_seq();
        let user_idle = idle();
        let awake = if user_idle < IDLE {
            last_other_audio = None;
            last_session_check = None;
            true
        } else {
            // Assim que atingir 10 min sem teclado/mouse, verifica de imediato se outro app toca som
            // (e depois espaçadamente a cada 15 s). Sem outro áudio ativo, dorme já aos 10 min.
            if last_session_check.is_none_or(|t| t.elapsed() >= Duration::from_secs(15)) {
                last_session_check = Some(Instant::now());
                if let Some((dev, _)) = default_id(en) {
                    if has_other_active_session(&dev) {
                        last_other_audio = Some(Instant::now());
                    }
                }
            }
            last_other_audio.is_some_and(|t| t.elapsed() < Duration::from_secs(30))
        };

        if awake {
            if let Some((dev, id)) = default_id(en) {
                let _ = stream(en, &dev, &id, seq);
            }
            let (m, _, _) = wait_or_wake(epoch, seq, Duration::from_millis(500));
            if m == 0 {
                continue;
            }
        } else {
            // Em repouso (0% áudio, 0 chamadas COM contínuas): acorda instantaneamente ao desligar, trocar saída ou retomar uso.
            let (m, _, _) = wait_or_wake(epoch, seq, Duration::from_secs(2));
            if m == 0 {
                continue;
            }
        }
    }
}

/// Toca até desligarem, a saída padrão mudar, o aparelho sumir ou ficar 10 min ocioso sem outro áudio.
/// Em regime estável com `IMMNotificationClient` ativo: **0 chamadas COM** de polling de dispositivo.
unsafe fn stream(en: &IMMDeviceEnumerator, dev: &IMMDevice, id: &str, start_seq: u64) -> Result<()> {
    const ONE_SECOND: i64 = 10_000_000;
    let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
    let format = client.GetMixFormat()?;
    let (rate, channels) = ((*format).nSamplesPerSec, (*format).nChannels as usize);
    let is_f32 = is_float32_format(format);
    let opened = client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_NOPERSIST, ONE_SECOND, 0, format, None);
    CoTaskMemFree(Some(format as *const _));
    opened?;
    let render: IAudioRenderClient = client.GetService()?;
    let size = client.GetBufferSize()?;
    let gap = (rate / PULSE_HZ).max(1) as u64;
    let mut written = 0u64;
    let mut sign = 1.0f32;
    let mut started = false;
    let mut last_other_audio: Option<Instant> = None;
    let mut last_idle_session_check: Option<Instant> = None;
    let mut last_unwatched_check = Instant::now();
    let watched = super::audio::default_output_watched();

    let mut cur_epoch = {
        let (lock, _) = wake_pair();
        lock.lock().unwrap_or_else(|e| e.into_inner()).epoch
    };

    loop {
        let mode = MODE.load(Ordering::Acquire);
        if mode == 0 || super::audio::default_output_seq() != start_seq {
            break;
        }
        // Só consulta sessões após >= 10 min sem entrada (0 chamadas COM durante uso normal).
        if idle() >= IDLE {
            if last_idle_session_check.is_none_or(|t| t.elapsed() >= Duration::from_secs(10)) {
                last_idle_session_check = Some(Instant::now());
                if has_other_active_session(dev) {
                    last_other_audio = Some(Instant::now());
                }
            }
            if last_other_audio.is_none_or(|t| t.elapsed() >= Duration::from_secs(30)) {
                break;
            }
        } else {
            last_other_audio = None;
            last_idle_session_check = None;
        }

        let pad = client.GetCurrentPadding()?;
        let free = size.saturating_sub(pad);
        if free > 0 {
            if mode == 2 && is_f32 && channels > 0 {
                let data = render.GetBuffer(free)? as *mut f32;
                let out = std::slice::from_raw_parts_mut(data, free as usize * channels);
                out.fill(0.0);
                for (i, frame) in out.chunks_exact_mut(channels).enumerate() {
                    if (written + i as u64) % gap == 0 {
                        sign = -sign;
                        frame.fill(PULSE * sign);
                    }
                }
                render.ReleaseBuffer(free, 0)?;
            } else {
                // Silêncio puro via flag WASAPI (zero cópia de memória, seguro para qualquer formato).
                let _ = render.GetBuffer(free)?;
                render.ReleaseBuffer(free, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)?;
            }
            written += free as u64;
        }
        if !started {
            client.Start()?;
            started = true;
        }

        // Fallback somente se o watcher IMMNotificationClient não estiver registrado (ex.: probe isolado).
        if !watched && last_unwatched_check.elapsed() >= Duration::from_secs(2) {
            last_unwatched_check = Instant::now();
            if default_id(en).map_or(true, |d| d.1 != id) {
                break;
            }
        }

        let (m, new_epoch, changed) = wait_or_wake(cur_epoch, start_seq, Duration::from_millis(250));
        if m == 0 || super::audio::default_output_seq() != start_seq {
            break;
        }
        if changed {
            cur_epoch = new_epoch;
        }
    }
    let _ = client.Stop();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn condvar_acorda_instantaneamente_em_troca_de_dispositivo_ou_parada() {
        let (lock, cvar) = wake_pair();
        let epoch0 = {
            let mut st = lock.lock().unwrap();
            st.mode = 1;
            st.epoch = st.epoch.wrapping_add(1);
            st.epoch
        };
        let seq = super::super::audio::default_output_seq();

        let t0 = Instant::now();
        let h = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(15));
            notify_device_change();
        });
        let (_, epoch1, changed) = wait_or_wake(epoch0, seq, Duration::from_secs(5));
        let dt = t0.elapsed();
        let _ = h.join();

        assert!(changed);
        assert_ne!(epoch1, epoch0);
        assert!(dt < Duration::from_millis(250), "Condvar demorou {dt:?} para acordar");

        // Parada (mode = 0) também acorda imediatamente.
        {
            let mut st = lock.lock().unwrap();
            st.mode = 0;
            st.epoch = st.epoch.wrapping_add(1);
        }
        cvar.notify_all();
        let (m, _, ch) = wait_or_wake(epoch1, seq, Duration::from_secs(5));
        assert_eq!(m, 0);
        assert!(ch);
    }
}

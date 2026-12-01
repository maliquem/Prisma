//! Som de alerta dos lembretes via WASAPI compartilhado na saída padrão do Windows.
//! Segue o mesmo padrão de envelope suave e limpeza de `src/sys/pad_sound.rs`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use windows::core::*;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;

use super::SoundKind;

static GEN: AtomicU64 = AtomicU64::new(1);

fn notes(kind: SoundKind) -> &'static [(f32, u32)] {
    match kind {
        SoundKind::None => &[],
        SoundKind::SoftChime => &[(587.33, 95), (0.0, 25), (880.0, 130)],
        SoundKind::PrismaTone => &[(659.25, 90), (0.0, 30), (987.77, 150)],
        SoundKind::DoubleAlert => &[(783.99, 90), (0.0, 60), (1046.50, 110), (0.0, 50), (1046.50, 140)],
        SoundKind::ShortSiren => &[
            (880.0, 110),
            (1174.66, 110),
            (0.0, 60),
            (880.0, 110),
            (1174.66, 110),
            (0.0, 60),
            (1318.51, 160),
        ],
    }
}

/// Gera amostras mono em `[-1, 1]` na taxa `rate`, com rampa de 5 ms nas pontas para não estalar.
pub fn samples(kind: SoundKind, volume: u8, rate: u32) -> Vec<f32> {
    if kind == SoundKind::None || volume == 0 || rate == 0 {
        return Vec::new();
    }
    let gain = 0.45 * (volume.min(100) as f32 / 100.0);
    let mut out = Vec::new();
    for &(hz, ms) in notes(kind) {
        let n = (rate as u64 * ms as u64 / 1000) as usize;
        if n == 0 {
            continue;
        }
        let edge = (rate as usize / 200).max(1).min(n / 2).max(1);
        for i in 0..n {
            let env = (i.min(n - 1 - i) as f32 / edge as f32).min(1.0);
            let v = if hz > 0.0 {
                let phase = std::f32::consts::TAU * hz * i as f32 / rate as f32;
                // Soma leve de 2º harmônico deixa o timbre mais claro sem ficar estridente.
                (phase.sin() * 0.85 + (phase * 2.0).sin() * 0.15).clamp(-1.0, 1.0)
            } else {
                0.0
            };
            out.push(gain * env * v);
        }
    }
    out
}

pub fn play(kind: SoundKind, volume: u8) {
    if kind == SoundKind::None || volume == 0 {
        return;
    }
    let my_gen = GEN.fetch_add(1, Ordering::Relaxed) + 1;
    let _ = std::thread::Builder::new().name("lembretes-som".into()).spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let _ = play_default(kind, volume, my_gen);
        CoUninitialize();
    });
}

pub fn stop_all() {
    GEN.fetch_add(1, Ordering::Relaxed);
}

unsafe fn play_default(kind: SoundKind, volume: u8, my_gen: u64) -> Result<()> {
    let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    let dev = en.GetDefaultAudioEndpoint(eRender, eConsole)?;
    let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
    let format = client.GetMixFormat()?;
    let (rate, channels, bits) = ((*format).nSamplesPerSec, (*format).nChannels as usize, (*format).wBitsPerSample);
    let opened = client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 1_000_000, 0, format, None);
    CoTaskMemFree(Some(format as *const _));
    opened?;
    if channels == 0 || !matches!(bits, 16 | 32) {
        return Err(Error::from(windows::Win32::Foundation::E_NOTIMPL));
    }
    let render: IAudioRenderClient = client.GetService()?;
    let size = client.GetBufferSize()?;
    let wave = samples(kind, volume, rate);
    if wave.is_empty() {
        return Ok(());
    }
    let mut at = 0usize;
    client.Start()?;
    while at < wave.len() {
        if GEN.load(Ordering::Relaxed) != my_gen {
            break;
        }
        let free = (size - client.GetCurrentPadding()?) as usize;
        let n = free.min(wave.len() - at);
        if n > 0 {
            let raw = render.GetBuffer(n as u32)?;
            if bits == 32 {
                let out = std::slice::from_raw_parts_mut(raw as *mut f32, n * channels);
                for (frame, v) in out.chunks_exact_mut(channels).zip(&wave[at..at + n]) {
                    frame.fill(*v);
                }
            } else {
                let out = std::slice::from_raw_parts_mut(raw as *mut i16, n * channels);
                for (frame, v) in out.chunks_exact_mut(channels).zip(&wave[at..at + n]) {
                    frame.fill((v.clamp(-1.0, 1.0) * i16::MAX as f32) as i16);
                }
            }
            render.ReleaseBuffer(n as u32, 0)?;
            at += n;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    while GEN.load(Ordering::Relaxed) == my_gen && client.GetCurrentPadding()? > 0 {
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = client.Stop();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reminder_sounds_are_bounded_and_click_free() {
        assert!(samples(SoundKind::None, 80, 48_000).is_empty());
        assert!(samples(SoundKind::PrismaTone, 0, 48_000).is_empty());
        for kind in [SoundKind::SoftChime, SoundKind::PrismaTone, SoundKind::DoubleAlert, SoundKind::ShortSiren] {
            let s = samples(kind, 100, 48_000);
            let ms: u32 = notes(kind).iter().map(|n| n.1).sum();
            assert_eq!(s.len(), (48 * ms) as usize);
            assert!(ms <= 1000 && s.iter().all(|v| v.abs() <= 0.451));
            assert!(s[0].abs() < 0.01 && s[s.len() - 1].abs() < 0.01);
        }
        let half = samples(SoundKind::PrismaTone, 50, 48_000);
        assert!(half.iter().all(|v| v.abs() <= 0.226));
    }
}

//! Fuente de vídeo: decodifica un archivo con Media Foundation en su propio
//! hilo y publica cada fotograma a su hora. El audio va a la mezcla con la
//! hora a la que debe sonar, al mismo reloj que la imagen.

use super::audio::MediaAudio;
use super::video::Latest;
use platform::media::{AudioFormat, MediaReader, VideoFrame};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Audio entregado por delante del reloj, y margen por debajo del cual se rellena.
const AUDIO_LEAD: Duration = Duration::from_millis(110);
const AUDIO_REFILL: Duration = Duration::from_millis(80);
/// Espera máxima entre vueltas del bucle (para atender a la cancelación).
const MAX_WAIT: Duration = Duration::from_millis(20);
/// Frecuencia de la mezcla.
const MIX_RATE: u32 = 48_000;

/// Ajustes que cambian sin reiniciar la reproducción.
pub struct VideoControl {
    pub audio: Arc<MediaAudio>,
    looping: AtomicBool,
    /// No se pudo abrir el archivo (la fila de la fuente lo dice).
    failed: AtomicBool,
}

impl VideoControl {
    pub fn new(looping: bool, muted: bool) -> Self {
        let control = Self { audio: Arc::new(MediaAudio::default()), looping: AtomicBool::new(looping), failed: AtomicBool::new(false) };
        control.set(looping, muted);
        control
    }

    pub fn set(&self, looping: bool, muted: bool) {
        self.looping.store(looping, Ordering::Relaxed);
        self.audio.muted.store(muted, Ordering::Relaxed);
    }

    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }
}

/// Reproduce mientras existe; al soltarlo se detiene.
pub struct VideoPlayer {
    cancelled: Arc<AtomicBool>,
    control: Arc<VideoControl>,
}

impl VideoPlayer {
    pub fn start(path: &str, latest: Arc<Latest>, control: Arc<VideoControl>) -> Self {
        let cancelled = Arc::new(AtomicBool::new(false));
        let (path, stop, ctl) = (path.to_string(), cancelled.clone(), control.clone());
        let spawned = std::thread::Builder::new().name("superstream-video-file".into()).spawn(move || {
            let _com = platform::com::ComThread::multithreaded();
            superstream_core::threads::set_current(superstream_core::threads::Priority::High);
            play(&path, &latest, &ctl, &stop);
        });
        if let Err(e) = spawned {
            log::warn!("No se pudo arrancar el hilo de vídeo: {e}");
            control.failed.store(true, Ordering::Relaxed);
        }
        Self { cancelled, control }
    }

    pub fn control(&self) -> &VideoControl {
        &self.control
    }
}

impl Drop for VideoPlayer {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
        self.control.audio.clear();
    }
}

/// Espera `wait` atendiendo a la cancelación. `false`: se canceló.
fn sleep_unless(cancelled: &AtomicBool, wait: Duration) -> bool {
    let until = Instant::now() + wait;
    while Instant::now() < until {
        if cancelled.load(Ordering::Relaxed) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100).min(until - Instant::now()));
    }
    !cancelled.load(Ordering::Relaxed)
}

fn play(path: &str, latest: &Latest, control: &VideoControl, cancelled: &AtomicBool) {
    if path.is_empty() {
        control.failed.store(true, Ordering::Relaxed);
        return;
    }
    // Un disco externo que aún no se ha montado no deja la fuente vacía para
    // siempre: se espera a que aparezca.
    let mut warned = false;
    while !std::path::Path::new(path).is_file() {
        if !warned {
            warned = true;
            log::warn!("Vídeo no encontrado: {path}; se esperará a que aparezca");
            control.failed.store(true, Ordering::Relaxed);
        }
        if !sleep_unless(cancelled, Duration::from_secs(2)) {
            return;
        }
    }
    let mut origin = Instant::now();
    let mut failures = 0u32;
    while !cancelled.load(Ordering::Relaxed) {
        let length = match MediaReader::open(path) {
            Ok(mut reader) => {
                control.failed.store(false, Ordering::Relaxed);
                run_pass(&mut reader, origin, latest, control, cancelled)
            }
            Err(e) => {
                if failures == 0 {
                    log::warn!("No se pudo abrir el vídeo {path}: {e:#}");
                }
                control.failed.store(true, Ordering::Relaxed);
                None
            }
        };
        if cancelled.load(Ordering::Relaxed) {
            break;
        }
        let Some(length) = length.filter(|l| !l.is_zero()) else {
            // Se reintenta cada vez más espaciado (hasta 30 s): el archivo puede
            // estar a medio copiar o en un disco que se ha dormido.
            failures += 1;
            if !sleep_unless(cancelled, Duration::from_secs((1u64 << failures.min(5)).min(30))) {
                return;
            }
            origin = Instant::now();
            continue;
        };
        failures = 0;
        // Sin bucle: se queda el último fotograma hasta que se active o se quite.
        if !control.looping.load(Ordering::Relaxed) {
            while !control.looping.load(Ordering::Relaxed) {
                if !sleep_unless(cancelled, Duration::from_millis(50)) {
                    return;
                }
            }
            origin = Instant::now();
            continue;
        }
        // La vuelta empieza justo donde acaba la anterior; si ya vamos tarde, desde ahora.
        let next = origin + length;
        let now = Instant::now();
        origin = if now.saturating_duration_since(next) > Duration::from_millis(250) { now } else { next };
    }
}

/// Reproduce una pasada por el archivo con el reloj empezando en `origin`.
/// Devuelve hasta dónde llegó (lo que dura), o `None` si no salió nada.
fn run_pass(reader: &mut MediaReader, origin: Instant, latest: &Latest, control: &VideoControl, cancelled: &AtomicBool) -> Option<Duration> {
    let mut resampler = reader.audio_format().map(Resampler::new);
    let mut audio_done = resampler.is_none();
    let (mut pcm, mut stereo) = (Vec::new(), Vec::new());
    let mut audio_at = Duration::ZERO;
    let mut video_done = !reader.has_video();
    let mut spare = Vec::new();
    let mut end: Option<Duration> = None;
    let mut next = read_frame(reader, &mut spare, &mut video_done);
    while !cancelled.load(Ordering::Relaxed) {
        let elapsed = origin.elapsed();
        // Audio: se entrega lo que cae antes de `elapsed + AUDIO_LEAD`.
        while !audio_done && audio_at < elapsed + AUDIO_LEAD {
            let Some(resampler) = resampler.as_mut() else { break };
            match reader.read_audio(&mut pcm) {
                Ok(Some(chunk)) => {
                    resampler.process(&pcm, &mut stereo);
                    control.audio.push(origin + chunk.pts, &stereo);
                    audio_at = chunk.pts + chunk.duration;
                    end = Some(end.unwrap_or_default().max(audio_at));
                }
                Ok(None) => audio_done = true,
                Err(e) => {
                    log::warn!("Audio del vídeo: {e:#}");
                    audio_done = true;
                }
            }
        }
        // Imagen: el último fotograma que ya toca. Si vamos tarde, los
        // anteriores se decodifican pero no se suben.
        while let Some((frame, _)) = &next {
            if frame.pts > origin.elapsed() {
                break;
            }
            let Some((frame, buffer)) = next.take() else { break };
            end = Some(end.unwrap_or_default().max(frame.pts + frame.duration));
            next = read_frame(reader, &mut spare, &mut video_done);
            let late = next.as_ref().is_some_and(|(n, _)| n.pts <= origin.elapsed());
            if !late {
                latest.store_bgra(frame.width, frame.height, &buffer);
            }
            spare = buffer;
        }
        if next.is_none() && video_done && audio_done {
            break;
        }
        // Duerme hasta lo siguiente que toque (fotograma o audio).
        let elapsed = origin.elapsed();
        let mut wake = MAX_WAIT;
        if let Some((frame, _)) = &next {
            wake = wake.min(frame.pts.saturating_sub(elapsed));
        }
        if !audio_done {
            wake = wake.min(audio_at.saturating_sub(elapsed + AUDIO_REFILL));
        }
        std::thread::sleep(wake.max(Duration::from_millis(1)));
    }
    // Lo que queda en cola del audio y el último fotograma aún se ven: la vuelta
    // siguiente empieza cuando acaban.
    end
}

/// El siguiente fotograma, en la memoria de `spare`. `done` al acabar la pista.
fn read_frame(reader: &mut MediaReader, spare: &mut Vec<u8>, done: &mut bool) -> Option<(VideoFrame, Vec<u8>)> {
    if *done {
        return None;
    }
    let mut buffer = std::mem::take(spare);
    match reader.read_video(&mut buffer) {
        Ok(Some(frame)) => Some((frame, buffer)),
        Ok(None) => {
            *done = true;
            None
        }
        Err(e) => {
            log::warn!("Vídeo: {e:#}");
            *done = true;
            None
        }
    }
}

/// Convierte el audio del archivo a estéreo a 48 kHz (interpolación lineal).
struct Resampler {
    channels: usize,
    /// Fotogramas de entrada por fotograma de salida.
    step: f64,
    /// Posición del siguiente fotograma de salida en la entrada actual; -1 es `last`.
    pos: f64,
    last: [f32; 2],
}

impl Resampler {
    fn new(format: AudioFormat) -> Self {
        Self { channels: format.channels.max(1) as usize, step: format.rate as f64 / MIX_RATE as f64, pos: 0.0, last: [0.0; 2] }
    }

    /// Un fotograma de la entrada en estéreo (con más canales: el centro y los
    /// traseros se reparten a izquierda y derecha).
    fn stereo(&self, input: &[f32], frame: usize) -> [f32; 2] {
        let s = &input[frame * self.channels..(frame + 1) * self.channels];
        match self.channels {
            1 => [s[0], s[0]],
            2 => [s[0], s[1]],
            3..=5 => [s[0] + 0.707 * s[2], s[1] + 0.707 * s[2]],
            _ => [s[0] + 0.707 * (s[2] + s[4]), s[1] + 0.707 * (s[2] + s[5])],
        }
    }

    fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        out.clear();
        let frames = input.len() / self.channels;
        if frames == 0 {
            return;
        }
        if self.step == 1.0 {
            for frame in 0..frames {
                out.extend_from_slice(&self.stereo(input, frame));
            }
            self.last = self.stereo(input, frames - 1);
            return;
        }
        // Cada salida mezcla los dos fotogramas de entrada que la rodean.
        while self.pos < (frames - 1) as f64 {
            let i = self.pos.floor();
            let t = (self.pos - i) as f32;
            let a = if i < 0.0 { self.last } else { self.stereo(input, i as usize) };
            let b = self.stereo(input, (i + 1.0) as usize);
            out.push(a[0] + (b[0] - a[0]) * t);
            out.push(a[1] + (b[1] - a[1]) * t);
            self.pos += self.step;
        }
        self.pos -= frames as f64;
        self.last = self.stereo(input, frames - 1);
    }
}

#[cfg(test)]
mod tests {
    use super::{AudioFormat, Resampler};

    #[test]
    fn keeps_48k_stereo_and_doubles_24k_mono() {
        let mut same = Resampler::new(AudioFormat { rate: 48_000, channels: 2 });
        let mut out = Vec::new();
        same.process(&[0.1, 0.2, 0.3, 0.4], &mut out);
        assert_eq!(out, vec![0.1, 0.2, 0.3, 0.4]);

        // 24 kHz mono: el doble de fotogramas, y sin saltos entre trozos.
        let mut up = Resampler::new(AudioFormat { rate: 24_000, channels: 1 });
        let mut total = 0;
        for chunk in [[0.0f32, 1.0, 2.0, 3.0], [4.0, 5.0, 6.0, 7.0]] {
            up.process(&chunk, &mut out);
            total += out.len() / 2;
            for pair in out.chunks(2) {
                assert_eq!(pair[0], pair[1]);
            }
        }
        assert!((14..=16).contains(&total), "{total}");
    }
}

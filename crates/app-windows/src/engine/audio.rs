//! Audio: micrófono y sonido del sistema por WASAPI, el de los vídeos, mezcla
//! a 48 kHz estéreo y AAC por Media Foundation. El reloj de la mezcla es el del sistema: si una
//! captura se queda corta se rellena con silencio, si se adelanta se recorta,
//! y así el audio nunca se separa del vídeo.

use super::{Shared, peak_db};
use crate::config::AudioSettings;
use parking_lot::Mutex;
use platform::audio::{AacEncoder, AudioCapture, AudioHandler, CHANNELS, SAMPLE_RATE, Source};
use std::collections::VecDeque;
use std::sync::Weak;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use superstream_core::flv;

/// Muestras por bloque AAC (1024 frames estéreo).
const BLOCK_FRAMES: usize = 1024;
/// Más de esto en cola es retraso acumulado: se recorta.
const MAX_QUEUED_FRAMES: usize = SAMPLE_RATE as usize / 5;

struct Settings {
    audio: AudioSettings,
    bitrate_kbps: u32,
}

pub struct Control {
    settings: Arc<Mutex<Settings>>,
    dirty: Arc<AtomicBool>,
    levels: Arc<Mutex<[f32; 2]>>,
    stop: Arc<AtomicBool>,
}

impl Control {
    pub fn update(&self, audio: AudioSettings, bitrate_kbps: u32) {
        *self.settings.lock() = Settings { audio, bitrate_kbps };
        self.dirty.store(true, Ordering::Release);
    }

    pub fn levels(&self) -> [f32; 2] {
        *self.levels.lock()
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Release);
    }
}

/// Cola de muestras intercaladas que llena una captura.
#[derive(Default)]
struct Queue {
    samples: Mutex<VecDeque<f32>>,
    error: Mutex<Option<String>>,
}

impl AudioHandler for Queue {
    fn samples(&self, interleaved: &[f32], _qpc_100ns: i64) {
        let mut q = self.samples.lock();
        q.extend(interleaved.iter().copied());
        let max = MAX_QUEUED_FRAMES * CHANNELS as usize;
        if q.len() > max {
            let excess = q.len() - max;
            q.drain(..excess);
        }
    }

    fn stopped(&self, error: Option<String>) {
        *self.error.lock() = error;
    }
}

/// Audio de un vídeo: cada trozo llega con la hora a la que debe sonar y la
/// mezcla toma justo el que toca a cada bloque, así va a la par de la imagen.
#[derive(Default)]
pub struct MediaAudio {
    queue: Mutex<MediaQueue>,
    pub muted: AtomicBool,
}

#[derive(Default)]
struct MediaQueue {
    /// Hora del primer fotograma de `samples`.
    start: Option<Instant>,
    /// Estéreo intercalado a `SAMPLE_RATE`.
    samples: VecDeque<f32>,
}

/// Fotogramas (con signo) que hay de `from` a `to`.
fn frames_between(from: Instant, to: Instant) -> i64 {
    let secs = match to.checked_duration_since(from) {
        Some(d) => d.as_secs_f64(),
        None => -from.duration_since(to).as_secs_f64(),
    };
    (secs * SAMPLE_RATE as f64).round() as i64
}

fn frames_to_duration(frames: usize) -> Duration {
    Duration::from_secs_f64(frames as f64 / SAMPLE_RATE as f64)
}

impl MediaAudio {
    /// Añade estéreo intercalado que debe sonar a partir de `at`.
    pub fn push(&self, at: Instant, interleaved: &[f32]) {
        let channels = CHANNELS as usize;
        let mut q = self.queue.lock();
        let mut data = interleaved;
        match q.start {
            Some(start) if !q.samples.is_empty() => {
                let end = start + frames_to_duration(q.samples.len() / channels);
                let gap = frames_between(end, at);
                // Hasta 1 ms de desfase es redondeo; más, se rellena o se recorta.
                if gap.unsigned_abs() > SAMPLE_RATE as u64 {
                    // Un salto de más de un segundo: se empieza de nuevo.
                    q.samples.clear();
                    q.start = Some(at);
                } else if gap > (SAMPLE_RATE / 1000) as i64 {
                    q.samples.extend(std::iter::repeat_n(0.0, gap as usize * channels));
                } else if gap < -((SAMPLE_RATE / 1000) as i64) {
                    let skip = ((-gap) as usize * channels).min(data.len());
                    data = &data[skip..];
                }
            }
            _ => {
                q.samples.clear();
                q.start = Some(at);
            }
        }
        q.samples.extend(data.iter().copied());
        // Nunca más de un segundo por delante (un reloj que se adelanta).
        let max = SAMPLE_RATE as usize * channels;
        q.samples.truncate(max);
    }

    pub fn clear(&self) {
        let mut q = self.queue.lock();
        q.samples.clear();
        q.start = None;
    }

    /// Suma a `out` (estéreo intercalado) lo que suena desde `at`, y lo quita
    /// de la cola. Silenciado, sólo lo quita.
    fn mix_into(&self, at: Instant, out: &mut [f32]) {
        let channels = CHANNELS as usize;
        let muted = self.muted.load(Ordering::Relaxed);
        let mut q = self.queue.lock();
        let Some(start) = q.start else { return };
        let offset = frames_between(start, at);
        let mut lead = 0usize;
        if offset > 0 {
            // Lo anterior a este bloque ya no suena.
            let drop = (offset as usize * channels).min(q.samples.len());
            q.samples.drain(..drop);
            q.start = Some(start + frames_to_duration(drop / channels));
            if q.samples.is_empty() {
                q.start = None;
                return;
            }
        } else if offset < 0 {
            lead = (-offset) as usize;
        }
        let frames = out.len() / channels;
        if lead >= frames {
            return;
        }
        let take = ((frames - lead) * channels).min(q.samples.len());
        for (dst, src) in out[lead * channels..].iter_mut().zip(q.samples.drain(..take)) {
            if !muted {
                *dst += src;
            }
        }
        let next = q.start.map(|s| s + frames_to_duration(take / channels));
        q.start = if q.samples.is_empty() { None } else { next };
    }
}

/// Las pistas de audio de los vídeos que suenan ahora.
pub type MediaInputs = Arc<Mutex<Vec<Weak<MediaAudio>>>>;

struct Line {
    _capture: AudioCapture,
    queue: Arc<Queue>,
}

fn open(source: Source) -> Option<Line> {
    let queue = Arc::new(Queue::default());
    match AudioCapture::start(source, queue.clone()) {
        Ok(capture) => Some(Line { _capture: capture, queue }),
        Err(e) => {
            log::warn!("Audio: {e:#}");
            None
        }
    }
}

pub fn start(shared: Arc<Shared>, media: MediaInputs, audio: AudioSettings, bitrate_kbps: u32) -> Control {
    let control = Control {
        settings: Arc::new(Mutex::new(Settings { audio, bitrate_kbps })),
        dirty: Arc::new(AtomicBool::new(true)),
        levels: Arc::new(Mutex::new([-96.0; 2])),
        stop: Arc::new(AtomicBool::new(false)),
    };
    let (settings, dirty, levels, stop) = (control.settings.clone(), control.dirty.clone(), control.levels.clone(), control.stop.clone());
    platform::process::spawn_detached("superstream-audio", move || run(shared, media, settings, dirty, levels, stop));
    control
}

struct Session {
    encoder: AacEncoder,
    started: Instant,
    /// Milisegundos de sesión cuando empezó el audio (el vídeo lleva su reloj).
    base_ms: u32,
}

fn run(shared: Arc<Shared>, media: MediaInputs, settings: Arc<Mutex<Settings>>, dirty: Arc<AtomicBool>, levels: Arc<Mutex<[f32; 2]>>, stop: Arc<AtomicBool>) {
    let _com = platform::com::ComThread::multithreaded();
    let _mmcss = platform::process::MmcssThread::join("Pro Audio");
    superstream_core::threads::set_current(superstream_core::threads::Priority::Realtime);
    let mut mic: Option<Line> = None;
    let mut system: Option<Line> = None;
    let mut current = { let s = settings.lock(); (s.audio.clone(), s.bitrate_kbps) };
    let clock = Instant::now();
    let mut produced: u64 = 0;
    let mut session: Option<Session> = None;
    let mut block = vec![0f32; BLOCK_FRAMES * CHANNELS as usize];
    let mut scratch = vec![0f32; BLOCK_FRAMES * CHANNELS as usize];
    let mut playing: Vec<Arc<MediaAudio>> = Vec::new();
    while !stop.load(Ordering::Acquire) {
        if dirty.swap(false, Ordering::AcqRel) {
            let next = { let s = settings.lock(); (s.audio.clone(), s.bitrate_kbps) };
            let a = &next.0;
            let b = &current.0;
            if mic.is_none() != !a.mic_enabled || a.mic_device != b.mic_device {
                mic = a.mic_enabled.then(|| open(Source::Microphone(a.mic_device.clone()))).flatten();
            }
            if system.is_none() != !a.system_enabled {
                system = a.system_enabled.then(|| open(Source::System(None))).flatten();
            }
            current = next;
        }
        let target = clock.elapsed().as_secs_f64() * SAMPLE_RATE as f64;
        while (produced + BLOCK_FRAMES as u64) as f64 <= target {
            let a = &current.0;
            block.iter_mut().for_each(|s| *s = 0.0);
            let mut peaks = [-96.0f32; 2];
            for (ix, (line, volume, muted)) in
                [(&mic, a.mic_volume, a.mic_muted), (&system, a.system_volume, a.system_muted)].into_iter().enumerate()
            {
                let Some(line) = line else { continue };
                let mut q = line.queue.samples.lock();
                let n = scratch.len().min(q.len());
                for (dst, src) in scratch.iter_mut().zip(q.drain(..n)) {
                    *dst = src;
                }
                drop(q);
                scratch[n..].iter_mut().for_each(|s| *s = 0.0);
                peaks[ix] = peak_db(&scratch[..n]);
                if !muted && volume > 0.0 {
                    for (dst, src) in block.iter_mut().zip(&scratch) {
                        *dst += src * volume;
                    }
                }
            }
            // Los vídeos, a la hora exacta de este bloque.
            let at = clock + frames_to_duration(produced as usize);
            playing.clear();
            media.lock().retain(|m| match m.upgrade() {
                Some(m) => {
                    playing.push(m);
                    true
                }
                None => false,
            });
            for input in &playing {
                input.mix_into(at, &mut block);
            }
            block.iter_mut().for_each(|s| *s = s.clamp(-1.0, 1.0));
            *levels.lock() = peaks;
            produced += BLOCK_FRAMES as u64;
            encode(&shared, &mut session, current.1, &block);
        }
        std::thread::sleep(Duration::from_millis(4));
    }
}

/// Codifica el bloque y lo entrega si hay emisión o grabación en marcha.
fn encode(shared: &Shared, session: &mut Option<Session>, bitrate_kbps: u32, block: &[f32]) {
    let mut sink = shared.sink.lock();
    let Some(sink) = sink.as_mut().filter(|s| s.active()) else {
        *session = None;
        return;
    };
    if session.as_ref().is_some_and(|s| s.started != sink.started) {
        *session = None;
    }
    if session.is_none() {
        match AacEncoder::new(bitrate_kbps) {
            Ok(encoder) => {
                *session = Some(Session { encoder, started: sink.started, base_ms: sink.started.elapsed().as_millis() as u32 });
            }
            Err(e) => {
                log::error!("AAC: {e:#}");
                return;
            }
        }
    }
    let Some(s) = session.as_mut() else { return };
    match s.encoder.encode(block) {
        Ok(frames) => {
            for frame in frames {
                let ts_ms = s.base_ms.saturating_add((frame.pts_100ns / 10_000) as u32);
                sink.push_audio(&flv::audio_frame_track(&frame.data, ts_ms, 0));
            }
        }
        Err(e) => log::warn!("AAC: {e:#}"),
    }
}

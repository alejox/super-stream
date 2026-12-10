//! Lectura del chat en voz alta con la voz del sistema (`say` de macOS). El
//! audio entra en el mezclador como un canal más («Voz del chat»): se emite, se
//! graba y se puede monitorizar como el micro.

use super::audio::{AudioInput, BLOCK_FRAMES, SAMPLE_RATE};
use anyhow::{Context, Result, bail};
use parking_lot::{Condvar, Mutex};
use std::collections::VecDeque;
use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Mensajes que esperan como mucho: en un chat rápido se saltan los más viejos.
const MAX_QUEUED: usize = 8;
/// Bloques que se entregan por delante del reloj del mezclador.
const AHEAD_FRAMES: usize = BLOCK_FRAMES * 3;

/// Qué decir y cómo.
#[derive(Clone, Debug, PartialEq)]
pub struct Utterance {
    pub text: String,
    /// Nombre de la voz de `say -v`; `None`: la del sistema.
    pub voice: Option<String>,
    /// Palabras por minuto; 0: la velocidad de la voz.
    pub rate: u32,
}

#[derive(Default)]
struct Queue {
    pending: VecDeque<Utterance>,
    closed: bool,
}

pub struct Speech {
    queue: Arc<(Mutex<Queue>, Condvar)>,
    /// Corta lo que suena ahora (al saltar o vaciar la cola).
    skip: Arc<AtomicBool>,
}

impl Speech {
    pub fn start(input: Arc<AudioInput>) -> Self {
        let queue: Arc<(Mutex<Queue>, Condvar)> = Arc::default();
        let skip = Arc::new(AtomicBool::new(false));
        let (q, s) = (queue.clone(), skip.clone());
        let spawned = std::thread::Builder::new().name("superstream-speech".into()).spawn(move || {
            loop {
                let next = {
                    let (lock, ready) = &*q;
                    let mut queue = lock.lock();
                    while queue.pending.is_empty() && !queue.closed {
                        ready.wait(&mut queue);
                    }
                    if queue.closed {
                        return;
                    }
                    queue.pending.pop_front()
                };
                let Some(utterance) = next else { continue };
                s.store(false, Ordering::Relaxed);
                match synthesize(&utterance) {
                    Ok(samples) => play(&input, &samples, &s),
                    Err(e) => log::warn!("Voz del chat: {e:#}"),
                }
            }
        });
        if let Err(e) = spawned {
            log::error!("Voz del chat: no se pudo crear su hilo: {e}");
        }
        Self { queue, skip }
    }

    /// Lo pone a la cola (si hay demasiados, se descarta el más antiguo).
    pub fn say(&self, utterance: Utterance) {
        let (lock, ready) = &*self.queue;
        let mut queue = lock.lock();
        queue.pending.push_back(utterance);
        while queue.pending.len() > MAX_QUEUED {
            queue.pending.pop_front();
        }
        ready.notify_one();
    }

    /// Calla ya y olvida lo que esperaba.
    pub fn stop(&self) {
        self.queue.0.lock().pending.clear();
        self.skip.store(true, Ordering::Relaxed);
    }

    /// Salta sólo lo que suena ahora.
    pub fn skip(&self) {
        self.skip.store(true, Ordering::Relaxed);
    }
}

impl Drop for Speech {
    fn drop(&mut self) {
        self.queue.0.lock().closed = true;
        self.queue.1.notify_all();
        self.skip.store(true, Ordering::Relaxed);
    }
}

/// Entrega `samples` (mono, 48 kHz) al ritmo del mezclador.
fn play(input: &AudioInput, samples: &[f32], skip: &AtomicBool) {
    let started = Instant::now();
    let mut pushed = 0usize;
    // Un poco de silencio al final: el último bloque sale entero.
    let tail = vec![0f32; BLOCK_FRAMES * 2];
    for chunk in samples.chunks(BLOCK_FRAMES).chain(tail.chunks(BLOCK_FRAMES)) {
        if skip.load(Ordering::Relaxed) {
            input.clear();
            return;
        }
        let played = (started.elapsed().as_secs_f64() * f64::from(SAMPLE_RATE)) as usize;
        if pushed > played + AHEAD_FRAMES {
            let wait = (pushed - played - AHEAD_FRAMES) as f64 / f64::from(SAMPLE_RATE);
            std::thread::sleep(Duration::from_secs_f64(wait));
        }
        input.push_interleaved(chunk, 1, None);
        pushed += chunk.len();
    }
}

/// Voces instaladas: (nombre, idioma «es_ES»).
pub fn voices() -> Vec<(String, String)> {
    static VOICES: std::sync::OnceLock<Vec<(String, String)>> = std::sync::OnceLock::new();
    VOICES
        .get_or_init(|| {
            let Ok(output) = Command::new("/usr/bin/say").args(["-v", "?"]).stderr(Stdio::null()).output() else {
                return Vec::new();
            };
            parse_voices(&String::from_utf8_lossy(&output.stdout))
        })
        .clone()
}

/// Cada línea de `say -v ?`: «Mónica   es_ES    # Hola, me llamo Mónica…».
fn parse_voices(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| {
            let line = line.split('#').next()?.trim_end();
            let (name, lang) = line.rsplit_once(char::is_whitespace)?;
            let (name, lang) = (name.trim(), lang.trim());
            (!name.is_empty() && lang.contains('_')).then(|| (name.to_string(), lang.to_string()))
        })
        .collect()
}

/// El texto dicho, en muestras mono a 48 kHz.
fn synthesize(utterance: &Utterance) -> Result<Vec<f32>> {
    let file = tempfile::Builder::new().prefix("superstream-voz").suffix(".wav").tempfile()?;
    let mut command = Command::new("/usr/bin/say");
    command.args(["--file-format=WAVE", &format!("--data-format=LEF32@{SAMPLE_RATE}"), "-o"]).arg(file.path());
    if let Some(voice) = utterance.voice.as_deref().filter(|v| !v.is_empty()) {
        command.args(["-v", voice]);
    }
    if utterance.rate > 0 {
        command.args(["-r", &utterance.rate.to_string()]);
    }
    // El texto por la entrada estándar: nunca se toma por una opción de `say`.
    let mut child = command.args(["-f", "-"]).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().context("say")?;
    child.stdin.take().context("say: stdin")?.write_all(utterance.text.as_bytes())?;
    let status = child.wait()?;
    if !status.success() {
        bail!("say terminó con {status}");
    }
    parse_wav(&std::fs::read(file.path())?)
}

/// WAV de `say`: float de 32 bits; si trae varios canales, se queda el primero.
fn parse_wav(data: &[u8]) -> Result<Vec<f32>> {
    if data.len() < 12 || &data[..4] != b"RIFF" || &data[8..12] != b"WAVE" {
        bail!("WAV inválido");
    }
    let mut at = 12;
    let mut channels = 1usize;
    while at + 8 <= data.len() {
        let id = &data[at..at + 4];
        let len = u32::from_le_bytes(data[at + 4..at + 8].try_into()?) as usize;
        let body = &data[at + 8..(at + 8 + len).min(data.len())];
        if id == b"fmt " && body.len() >= 16 {
            let format = u16::from_le_bytes([body[0], body[1]]);
            channels = u16::from_le_bytes([body[2], body[3]]).max(1) as usize;
            let bits = u16::from_le_bytes([body[14], body[15]]);
            // 3: IEEE float; 0xFFFE: extensible (con float dentro).
            if !(format == 3 || format == 0xFFFE) || bits != 32 {
                bail!("WAV no es float de 32 bits");
            }
        } else if id == b"data" {
            let (samples, _) = body.as_chunks::<4>();
            return Ok(samples.iter().step_by(channels).map(|b| f32::from_le_bytes(*b)).collect());
        }
        at += 8 + len + (len & 1);
    }
    bail!("WAV sin datos")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_voices_and_wav() {
        let voices = parse_voices("Albert              en_US    # Hello! My name is Albert.\nMónica              es_ES    # ¡Hola! Me llamo Mónica.\nEddy (Spanish (Spain)) es_ES    # ¡Hola!\nbasura\n");
        assert_eq!(voices[1], ("Mónica".to_string(), "es_ES".to_string()));
        assert_eq!(voices[2].0, "Eddy (Spanish (Spain))");
        assert_eq!(voices.len(), 3);
        let mut wav = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&[3, 0, 1, 0]);
        wav.extend_from_slice(&48_000u32.to_le_bytes());
        wav.extend_from_slice(&(48_000u32 * 4).to_le_bytes());
        wav.extend_from_slice(&[4, 0, 32, 0]);
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&8u32.to_le_bytes());
        wav.extend_from_slice(&0.5f32.to_le_bytes());
        wav.extend_from_slice(&(-0.25f32).to_le_bytes());
        assert_eq!(parse_wav(&wav).unwrap(), vec![0.5, -0.25]);
    }
}

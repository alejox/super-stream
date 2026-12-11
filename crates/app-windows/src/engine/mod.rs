//! Motor de Windows: un hilo de vídeo (captura → compositor D3D11 → NV12 →
//! H.264 por Media Foundation), uno de audio (WASAPI y vídeos → mezcla → AAC)
//! y uno por cada archivo de vídeo que se reproduce. Los
//! paquetes codificados van al repartidor RTMP y al grabador MP4 del núcleo,
//! que son los mismos que en macOS.

mod audio;
mod browser;
mod cards;
mod enhanced;
mod media;
mod video;

use crate::config::{AudioSettings, ChatHighlight, ChatMessage, Destination, OutputSettings, Scene, TwitchAlert, VerticalSettings, VideoSettings};
use crossbeam_channel::{Sender, unbounded};
use parking_lot::Mutex;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;
use superstream_core::flv::{MediaPacket, StreamInfo};
use superstream_core::output::{Broadcaster, DestState, Headers, OutputWorkers};
use superstream_core::recorder::Recorder;
use superstream_core::twitch::enhanced::Interleaver;

pub use superstream_core::twitch::enhanced::EnhancedState;

pub use video::SourceSupport;

/// Órdenes del hilo de la interfaz al motor.
pub enum Command {
    Scene(Scene),
    Video(VideoSettings, OutputSettings, VerticalSettings),
    Audio(AudioSettings, OutputSettings),
    /// Los destinos con su lienzo ya resuelto (`Config::dest_canvas`).
    StartStream(Vec<Destination>),
    StopStream,
    StartRecord(String),
    StopRecord,
    /// Los últimos mensajes del chat, para las fuentes «Chat».
    ChatMessages(Arc<Vec<ChatMessage>>),
    /// El mensaje que se muestra en las fuentes «Chat individual» (o ninguno).
    Highlight(Option<Arc<ChatHighlight>>),
    /// La alerta que se muestra en las fuentes «Alertas de Twitch» (o ninguna).
    Alert(Option<Arc<TwitchAlert>>),
    /// Espectadores del directo, sumando las plataformas (cuentas atrás «Espectadores»).
    Viewers(u64),
    Quit,
}

/// Estado de un destino para el panel.
#[derive(Clone, Debug)]
pub struct DestInfo {
    pub id: u64,
    pub state: DestState,
    pub kbps: u32,
    pub dropped: u64,
}

/// Lo que la interfaz muestra del motor. Se copia entera al leerla.
#[derive(Clone, Debug, Default)]
pub struct Stats {
    pub fps: f32,
    pub kbps: u32,
    pub encoder: String,
    pub hardware: bool,
    pub adapter: String,
    pub streaming: bool,
    pub recording: bool,
    pub stream_secs: u64,
    pub record_secs: u64,
    pub destinations: Vec<DestInfo>,
    pub record_path: Option<String>,
    pub record_bytes: u64,
    pub record_dropped: u64,
    /// Nivel de pico (dBFS) del micro y del sistema.
    pub levels: [f32; 2],
    pub capture_supported: bool,
    pub error: Option<String>,
    /// Fuentes de la escena que este motor aún no pinta (id → por qué).
    pub unsupported: Vec<(u64, SourceSupport)>,
    /// Tamaño original de la imagen de cada fuente (para recortarla y ajustarla).
    pub native: Vec<(u64, (u32, u32))>,
    /// Twitch Enhanced Broadcasting en la emisión en curso.
    pub enhanced: Option<EnhancedState>,
}

/// Una imagen del preview (BGRA, sin stride).
#[derive(Clone, Default)]
pub struct PreviewImage {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// Último frame de cada lienzo para el preview.
#[derive(Default)]
pub struct Preview {
    pub seq: u64,
    pub main: PreviewImage,
    /// El lienzo vertical, si está activado.
    pub vertical: Option<PreviewImage>,
}

/// La emisión del lienzo vertical: su propio vídeo y el mismo audio.
pub struct VerticalSink {
    pub broadcaster: Broadcaster,
    pub headers: Headers,
    pub keyframe: Arc<AtomicBool>,
}

/// Twitch con Enhanced Broadcasting: varias calidades por una conexión multipista.
pub struct EnhancedSink {
    pub broadcaster: Broadcaster,
    pub headers: Headers,
    /// Ordena por tiempo el audio y las calidades (la conexión los espera en orden).
    pub interleaver: Interleaver,
    pub keyframe: Arc<AtomicBool>,
}

impl EnhancedSink {
    fn push(&mut self, pkt: &MediaPacket) {
        let Self { broadcaster, headers, interleaver, .. } = self;
        let broadcaster = &*broadcaster;
        interleaver.push_with(pkt.clone(), Instant::now(), |track| broadcaster.late_video(track), |p| {
            headers.update(&p);
            broadcaster.push(&p);
        });
    }
}

/// La emisión y la grabación en marcha: comparten codificador y cabeceras.
pub struct Sink {
    pub broadcaster: Option<Broadcaster>,
    pub recorder: Option<Recorder>,
    pub workers: OutputWorkers,
    pub headers: Headers,
    pub info: StreamInfo,
    pub started: Instant,
    pub stream_started: Option<Instant>,
    pub record_started: Option<Instant>,
    /// Alguien pidió un keyframe (un destino que arranca o se reconecta).
    pub keyframe: Arc<AtomicBool>,
    /// Los destinos del lienzo vertical, si hay alguno emitiendo.
    pub vertical: Option<VerticalSink>,
    /// Twitch con Enhanced Broadcasting, ya conectando.
    pub enhanced: Option<EnhancedSink>,
    /// Twitch con Enhanced Broadcasting, esperando su configuración (id del destino).
    pub enhanced_pending: Option<u64>,
}

impl Sink {
    fn active(&self) -> bool {
        self.main_active() || self.streaming()
    }

    /// Hay emisión (a cualquier lienzo, o Twitch preparándose).
    fn streaming(&self) -> bool {
        self.broadcaster.is_some() || self.vertical.is_some() || self.enhanced.is_some() || self.enhanced_pending.is_some()
    }

    /// Algo usa el lienzo principal (emisión o grabación).
    fn main_active(&self) -> bool {
        self.broadcaster.is_some() || self.recorder.is_some()
    }

    /// El audio va a los dos lienzos y a Twitch.
    fn push_audio(&mut self, pkt: &MediaPacket) {
        self.push(pkt);
        self.push_vertical(pkt);
        self.push_enhanced(pkt);
    }

    fn push_enhanced(&mut self, pkt: &MediaPacket) {
        if let Some(e) = &mut self.enhanced {
            e.push(pkt);
        }
    }

    fn push_vertical(&mut self, pkt: &MediaPacket) {
        if let Some(v) = &mut self.vertical {
            v.headers.update(pkt);
            v.broadcaster.push(pkt);
        }
    }

    fn push(&mut self, pkt: &MediaPacket) {
        self.headers.update(pkt);
        if let Some(b) = &self.broadcaster {
            b.push(pkt);
        }
        if let Some(r) = &self.recorder {
            r.push(pkt);
        }
    }
}

pub struct Shared {
    stats: Mutex<Stats>,
    preview: Mutex<Preview>,
    preview_seq: AtomicU64,
    sink: Mutex<Option<Sink>>,
}

pub struct Engine {
    tx: Sender<Command>,
    shared: Arc<Shared>,
    audio: audio::Control,
}

impl Engine {
    pub fn start(scene: Scene, video: VideoSettings, vertical: VerticalSettings, output: OutputSettings, audio: AudioSettings) -> Self {
        let shared = Arc::new(Shared {
            stats: Mutex::new(Stats::default()),
            preview: Mutex::new(Preview::default()),
            preview_seq: AtomicU64::new(0),
            sink: Mutex::new(None),
        });
        let (tx, rx) = unbounded();
        // El audio de los vídeos: el hilo de vídeo los abre y el de audio los mezcla.
        let media = audio::MediaInputs::default();
        let audio_control = audio::start(shared.clone(), media.clone(), audio, output.audio_bitrate_kbps);
        let video_shared = shared.clone();
        platform::process::spawn_detached("superstream-video", move || {
            video::run(rx, video_shared, media, scene, video, vertical, output);
        });
        Self { tx, shared, audio: audio_control }
    }

    pub fn send(&self, command: Command) {
        if let Command::Audio(settings, output) = &command {
            self.audio.update(settings.clone(), output.audio_bitrate_kbps);
            return;
        }
        let _ = self.tx.send(command);
    }

    pub fn stats(&self) -> Stats {
        let mut stats = self.shared.stats.lock().clone();
        stats.levels = self.audio.levels();
        stats
    }

    /// Nuevo frame de preview si lo hay desde `seen`: (seq, principal, vertical).
    pub fn preview_since(&self, seen: u64) -> Option<(u64, PreviewImage, Option<PreviewImage>)> {
        if self.shared.preview_seq.load(Ordering::Acquire) == seen {
            return None;
        }
        let preview = self.shared.preview.lock();
        if preview.seq == seen || preview.main.bgra.is_empty() {
            return None;
        }
        Some((preview.seq, preview.main.clone(), preview.vertical.clone()))
    }

    pub fn shutdown(&self) {
        self.audio.stop();
        let _ = self.tx.send(Command::Quit);
    }
}

/// Pico en dBFS de un bloque de muestras.
pub fn peak_db(samples: &[f32]) -> f32 {
    let peak = samples.iter().fold(0f32, |m, s| m.max(s.abs()));
    if peak <= 1e-6 { -96.0 } else { 20.0 * peak.log10() }
}

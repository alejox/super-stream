//! Hilo de vídeo: mantiene vivas las fuentes de la escena (capturas, cámaras,
//! imágenes, vídeos), compone el lienzo a la cadencia del proyecto (y el
//! vertical, si está activado, con las mismas fuentes en sus posiciones), los
//! convierte a NV12 y los codifica en H.264 cuando hay emisión o grabación, y
//! deja un frame BGRA de cada uno para el preview.

use super::{Command, DestInfo, EnhancedSink, EnhancedState, Preview, PreviewImage, Shared, Sink, Stats, VerticalSink};
use crate::config::{
    Canvas, Destination, H264Profile, OutputSettings, Platform, Scene, Source, SourceKind, VerticalSettings, VideoSettings,
};
use crate::i18n::tr;
use anyhow::{Context, Result};
use crossbeam_channel::{Receiver, Sender, unbounded};
use parking_lot::Mutex;
use platform::camera::{CameraCapture, CameraFrame, CameraHandler};
use platform::capture::{Capture, FrameHandler, Options, Target};
use platform::compositor::{Compositor, Layer};
use platform::encoder::{H264Config, H264Encoder, H264Profile as Profile};
use platform::gpu::{Device, Nv12Converter, Texture};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use superstream_core::flv::{self, StreamInfo};
use superstream_core::h264;
use superstream_core::output::{BroadcastOptions, Broadcaster, DestState, KeyframeNeed, KeyframeRequester, OutputWorkers};
use superstream_core::recorder::Recorder;
use superstream_core::twitch::enhanced::{CanvasInfo, Interleaver, Plan};

/// Una textura y dónde se pinta.
pub(super) type DrawLayer = (Texture, Layer);

/// Por qué una fuente no se pinta todavía en Windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceSupport {
    /// Un tipo de fuente que este motor aún no pinta.
    NotYet,
    /// La pantalla, ventana o cámara no está (desconectada, cerrada).
    Missing,
    /// La captura falló (el error va al registro).
    Failed,
}

/// Última imagen recibida de una captura, copiada a una textura propia (la del
/// pool de captura sólo vale durante el aviso).
pub(super) struct Latest {
    device: Device,
    texture: Mutex<Option<Texture>>,
    closed: AtomicBool,
}

impl Latest {
    fn new(device: &Device) -> Arc<Self> {
        Arc::new(Self { device: device.clone(), texture: Mutex::new(None), closed: AtomicBool::new(false) })
    }

    fn texture(&self) -> Option<Texture> {
        self.texture.lock().clone()
    }

    /// Sustituye la imagen por píxeles BGRA premultiplicados de la CPU.
    pub(super) fn store_bgra(&self, width: u32, height: u32, bgra: &[u8]) {
        let mut own = self.texture.lock();
        let stride = width as usize * 4;
        let result = match own.as_ref() {
            Some(t) if t.size() == (width, height) => self.device.update_bgra(t, bgra, stride),
            _ => self.device.texture_from_bgra(width, height, bgra, stride).map(|t| *own = Some(t)),
        };
        if let Err(e) = result {
            log::warn!("Textura de la fuente: {e:#}");
        }
    }
}

impl FrameHandler for Latest {
    fn frame(&self, texture: &Texture, _time_100ns: i64) {
        let mut own = self.texture.lock();
        if own.as_ref().is_none_or(|t| t.size() != texture.size()) {
            let (w, h) = texture.size();
            match self.device.render_target(w, h) {
                Ok(t) => *own = Some(t),
                Err(e) => {
                    log::warn!("Captura: {e:#}");
                    return;
                }
            }
        }
        if let Some(t) = own.as_ref() {
            self.device.copy(t, texture);
        }
    }

    fn closed(&self) {
        self.closed.store(true, Ordering::Release);
    }
}

impl CameraHandler for Latest {
    fn frame(&self, frame: &CameraFrame<'_>) {
        let mut own = self.texture.lock();
        let result = match own.as_ref() {
            Some(t) if t.size() == (frame.width, frame.height) => self.device.update_bgra(t, frame.bgra, frame.stride),
            _ => self.device.texture_from_bgra(frame.width, frame.height, frame.bgra, frame.stride).map(|t| *own = Some(t)),
        };
        if let Err(e) = result {
            log::warn!("Cámara: {e:#}");
        }
    }

    fn stopped(&self, error: Option<String>) {
        if let Some(e) = error {
            log::warn!("Cámara detenida: {e}");
        }
        self.closed.store(true, Ordering::Release);
    }
}

enum Live {
    Capture { _capture: Capture, latest: Arc<Latest> },
    Camera { _camera: CameraCapture, latest: Arc<Latest> },
    Browser { _browser: super::browser::BrowserCapture, latest: Arc<Latest> },
    Video { player: super::media::VideoPlayer, latest: Arc<Latest> },
    /// Texto, cuenta atrás, chat y alertas: tarjetas que pinta la CPU. Cada
    /// lienzo lleva las suyas (tamaños y animaciones propios); la del vertical
    /// se crea al pintarlo por primera vez.
    Card(Box<super::cards::CardSource>, Option<Box<super::cards::CardSource>>),
    Still(Texture),
    Unsupported(SourceSupport),
}

impl Live {
    fn texture(&self) -> Option<Texture> {
        match self {
            Live::Capture { latest, .. } | Live::Camera { latest, .. } | Live::Browser { latest, .. } | Live::Video { latest, .. } => {
                latest.texture()
            }
            Live::Still(t) => Some(t.clone()),
            Live::Card(..) | Live::Unsupported(_) => None,
        }
    }

    fn closed(&self) -> bool {
        match self {
            Live::Capture { latest, .. } | Live::Camera { latest, .. } => latest.closed.load(Ordering::Acquire),
            _ => false,
        }
    }
}

/// Codificador en marcha mientras hay emisión o grabación.
struct Encoding {
    encoder: H264Encoder,
    converter: Nv12Converter,
    nv12: Texture,
    /// `avcC` ya enviado (cambia si el codificador cambia de SPS/PPS).
    avcc: Option<Vec<u8>>,
    started: Instant,
    bytes: u64,
    bytes_at: Instant,
}

/// Adónde van los frames de un codificador.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Out {
    Main,
    Vertical,
    /// Twitch Enhanced Broadcasting, con su número de pista.
    Enhanced(u8),
}

/// Las calidades de Twitch Enhanced Broadcasting: un codificador por calidad,
/// cada uno con su escalador desde el lienzo que le toca.
struct EnhancedEncoding {
    /// Con qué se arrancó: para pedir otra configuración si la conexión cae.
    dest: Destination,
    tracks: Vec<TrackEncoding>,
    started: Instant,
    /// Frames del lienzo desde que empezó.
    frame: u64,
    /// Cada cuántos frames codifican todas las calidades a la vez (mcm de los divisores).
    align: u64,
    /// Frames entre keyframes: todas las calidades los ponen en los mismos.
    keyint: u64,
    keyframe_pending: bool,
}

struct TrackEncoding {
    canvas: Canvas,
    divisor: u32,
    encoding: Encoding,
}

/// Respuesta de Twitch: (emisión en que se pidió, destino, plan).
type EnhancedReply = (u64, Destination, Result<Plan>);

struct Engine {
    rx: Receiver<Command>,
    shared: Arc<Shared>,
    device: Device,
    compositor: Compositor,
    canvas: Texture,
    /// El lienzo vertical, mientras está activado.
    vcanvas: Option<Texture>,
    video: VideoSettings,
    vertical: VerticalSettings,
    output: OutputSettings,
    scene: Scene,
    /// La misma escena con las posiciones del lienzo vertical.
    vscene: Scene,
    live: HashMap<u64, (SourceKind, Live)>,
    /// El audio de los vídeos abiertos, para la mezcla.
    media: super::audio::MediaInputs,
    overlay: super::cards::Overlay,
    encoding: Option<Encoding>,
    vencoding: Option<Encoding>,
    /// Bitrate del lienzo vertical en la emisión en marcha.
    vertical_kbps: u32,
    enhanced: Option<EnhancedEncoding>,
    enhanced_state: Option<EnhancedState>,
    enhanced_tx: Sender<EnhancedReply>,
    enhanced_rx: Receiver<EnhancedReply>,
    /// Cambia al detener la emisión: invalida las configuraciones en vuelo.
    generation: u64,
    frames: u32,
    frames_at: Instant,
    fps: f32,
    preview_seq: u64,
    error: Option<String>,
}

pub fn run(
    rx: Receiver<Command>,
    shared: Arc<Shared>,
    media: super::audio::MediaInputs,
    scene: Scene,
    video: VideoSettings,
    vertical: VerticalSettings,
    output: OutputSettings,
) {
    let _com = platform::com::ComThread::multithreaded();
    let _mf = match platform::com::MediaFoundation::start() {
        Ok(mf) => Some(mf),
        Err(e) => {
            log::error!("Media Foundation: {e:#}");
            None
        }
    };
    let _mmcss = platform::process::MmcssThread::join("Games");
    superstream_core::threads::set_current(superstream_core::threads::Priority::Realtime);
    let device = match Device::new() {
        Ok(d) => d,
        Err(e) => {
            shared.stats.lock().error = Some(trf!("Sin Direct3D 11: {e:#}", "No Direct3D 11: {e:#}"));
            log::error!("Direct3D 11: {e:#}");
            // Sin GPU no hay motor; la interfaz sigue para mostrar el error.
            while !matches!(rx.recv(), Ok(Command::Quit) | Err(_)) {}
            return;
        }
    };
    let compositor = match Compositor::new(&device) {
        Ok(c) => c,
        Err(e) => {
            shared.stats.lock().error = Some(trf!("Compositor: {e:#}", "Compositor: {e:#}"));
            log::error!("Compositor: {e:#}");
            while !matches!(rx.recv(), Ok(Command::Quit) | Err(_)) {}
            return;
        }
    };
    let canvas = match device.render_target(video.width, video.height) {
        Ok(t) => t,
        Err(e) => {
            shared.stats.lock().error = Some(e.to_string());
            while !matches!(rx.recv(), Ok(Command::Quit) | Err(_)) {}
            return;
        }
    };
    let vcanvas = vertical_canvas(&device, &vertical);
    {
        let mut stats = shared.stats.lock();
        stats.adapter = device.adapter_name().to_string();
        stats.capture_supported = platform::capture::is_supported();
    }
    let now = Instant::now();
    let (enhanced_tx, enhanced_rx) = unbounded();
    let mut engine = Engine {
        rx,
        shared,
        device,
        compositor,
        canvas,
        vcanvas,
        video,
        vertical,
        output,
        vscene: scene.for_canvas(Canvas::Vertical),
        scene,
        live: HashMap::new(),
        media,
        overlay: super::cards::Overlay::default(),
        encoding: None,
        vencoding: None,
        vertical_kbps: 0,
        enhanced: None,
        enhanced_state: None,
        enhanced_tx,
        enhanced_rx,
        generation: 0,
        frames: 0,
        frames_at: now,
        fps: 0.0,
        preview_seq: 0,
        error: None,
    };
    engine.rebuild_sources();
    engine.main_loop();
}

impl Engine {
    fn main_loop(&mut self) {
        let mut next = Instant::now();
        let mut tick: u64 = 0;
        loop {
            while let Ok(command) = self.rx.try_recv() {
                if !self.handle(command) {
                    self.stop_all();
                    return;
                }
            }
            while let Ok(reply) = self.enhanced_rx.try_recv() {
                self.install_enhanced(reply);
            }
            let period = Duration::from_secs_f64(1.0 / self.video.fps.max(1) as f64);
            self.frame(tick);
            tick += 1;
            next += period;
            let now = Instant::now();
            if next < now - period * 2 {
                next = now; // nos quedamos atrás: no intentamos recuperar los frames perdidos
            }
            if let Some(wait) = next.checked_duration_since(now) {
                std::thread::sleep(wait);
            }
        }
    }

    /// `false`: salir.
    fn handle(&mut self, command: Command) -> bool {
        match command {
            Command::Scene(scene) => {
                self.vscene = scene.for_canvas(Canvas::Vertical);
                self.scene = scene;
                self.rebuild_sources();
            }
            Command::Video(video, output, vertical) => {
                // El lienzo vertical no cambia mientras se codifica.
                if self.vencoding.is_none() && self.enhanced.is_none() {
                    let wanted = vertical.enabled.then_some((vertical.width, vertical.height));
                    if wanted != self.vcanvas.as_ref().map(|t| t.size()) {
                        self.vcanvas = vertical_canvas(&self.device, &vertical);
                    }
                    self.vertical = vertical;
                }
                let resize = (video.width, video.height) != (self.video.width, self.video.height);
                if resize && self.encoding.is_none() && self.enhanced.is_none() {
                    match self.device.render_target(video.width, video.height) {
                        Ok(canvas) => self.canvas = canvas,
                        Err(e) => log::error!("Lienzo: {e:#}"),
                    }
                }
                if let Some(enc) = &mut self.encoding
                    && output.video_bitrate_kbps != self.output.video_bitrate_kbps
                {
                    enc.encoder.set_bitrate(output.video_bitrate_kbps);
                }
                self.video = video;
                self.output = output;
                // Los vídeos que sólo se ven en vertical se abren o se cierran con él.
                self.rebuild_sources();
            }
            Command::Audio(..) => {}
            Command::StartStream(destinations) => self.start_stream(&destinations),
            Command::StopStream => self.stop_stream(),
            Command::StartRecord(dir) => self.start_record(&dir),
            Command::StopRecord => self.stop_record(),
            Command::ChatMessages(messages) => self.overlay.messages = messages,
            Command::Highlight(highlight) => self.overlay.highlight = highlight,
            Command::Alert(alert) => self.overlay.alert = alert,
            Command::Viewers(viewers) => self.overlay.viewers = viewers,
            Command::Quit => return false,
        }
        true
    }

    fn info(&self) -> StreamInfo {
        StreamInfo {
            width: self.video.width,
            height: self.video.height,
            fps: self.video.fps,
            video_kbps: self.output.video_bitrate_kbps,
            audio_kbps: self.output.audio_bitrate_kbps,
            hevc: false,
        }
    }

    /// Abre la sesión compartida (cabeceras, hilos, reloj) si no hay otra.
    fn ensure_sink<'a>(&self, sink: &'a mut Option<Sink>) -> &'a mut Sink {
        sink.get_or_insert_with(|| {
            let mut headers = superstream_core::output::Headers::default();
            let info = self.info();
            headers.update(&flv::metadata_packet(&info));
            headers.update(&flv::audio_sequence_header());
            Sink {
                broadcaster: None,
                recorder: None,
                workers: OutputWorkers::default(),
                headers,
                info,
                started: Instant::now(),
                stream_started: None,
                record_started: None,
                keyframe: Arc::new(AtomicBool::new(false)),
                vertical: None,
                enhanced: None,
                enhanced_pending: None,
            }
        })
    }

    fn requester(flag: &Arc<AtomicBool>) -> KeyframeRequester {
        let flag = flag.clone();
        Arc::new(move |_track: Option<u8>, _need: KeyframeNeed| flag.store(true, Ordering::Release))
    }

    fn start_stream(&mut self, destinations: &[Destination]) {
        let enabled: Vec<Destination> = destinations.iter().filter(|d| d.enabled).cloned().collect();
        if enabled.is_empty() {
            self.error = Some(tr("Activa al menos un destino", "Enable at least one destination").to_string());
            return;
        }
        let vertical_on = self.vcanvas.is_some();
        let (vertical, mut main): (Vec<Destination>, Vec<Destination>) =
            enabled.into_iter().partition(|d| vertical_on && d.canvas == Canvas::Vertical);
        // Twitch con Enhanced Broadcasting va por su cuenta (sólo uno).
        let enhanced = main.iter().position(|d| d.platform == Platform::Twitch && d.enhanced).map(|i| main.remove(i));
        let options = || BroadcastOptions {
            hevc: false,
            auto_reconnect: self.output.auto_reconnect,
            // Como en macOS: los destinos normales reintentan mientras dure la emisión.
            max_reconnect_attempts: None,
            video_tracks: 1,
        };
        let shared = self.shared.clone();
        let mut guard = shared.sink.lock();
        let sink = self.ensure_sink(&mut guard);
        if sink.streaming() {
            return;
        }
        if !main.is_empty() {
            let requester = Self::requester(&sink.keyframe);
            sink.broadcaster = Some(Broadcaster::start(sink.workers.clone(), &main, options(), sink.headers.clone(), requester));
            sink.keyframe.store(true, Ordering::Release);
        }
        if !vertical.is_empty() {
            // Su bitrate, sin pasar del máximo de ninguno de sus destinos.
            let kbps = vertical.iter().map(|d| d.platform.max_bitrate_kbps()).fold(self.vertical.bitrate_kbps, u32::min);
            let info = StreamInfo {
                width: self.vertical.width,
                height: self.vertical.height,
                fps: self.video.fps,
                video_kbps: kbps,
                audio_kbps: self.output.audio_bitrate_kbps,
                hevc: false,
            };
            let mut headers = superstream_core::output::Headers::default();
            headers.update(&flv::metadata_packet(&info));
            headers.update(&flv::audio_sequence_header());
            let keyframe = Arc::new(AtomicBool::new(true));
            let broadcaster = Broadcaster::start(sink.workers.clone(), &vertical, options(), headers.clone(), Self::requester(&keyframe));
            sink.vertical = Some(VerticalSink { broadcaster, headers, keyframe });
            self.vertical_kbps = kbps;
        }
        if let Some(dest) = &enhanced {
            sink.enhanced_pending = Some(dest.id);
        }
        sink.stream_started = Some(Instant::now());
        drop(guard);
        self.error = None;
        if let Some(dest) = enhanced {
            self.request_enhanced(dest);
        }
        log::info!("Emisión a {} destino(s) en horizontal y {} en vertical", main.len(), vertical.len());
    }

    // ---------- Twitch Enhanced Broadcasting ----------

    /// Pide a Twitch en otro hilo las calidades para `dest`; mientras, aparece «conectando».
    fn request_enhanced(&mut self, dest: Destination) {
        self.enhanced_state = Some(EnhancedState::Preparing);
        let fps = self.video.fps.max(1);
        let (width, height) = self.canvas.size();
        let mut canvases = vec![CanvasInfo { canvas: Canvas::Main, width, height, fps }];
        // Dual Format: también el lienzo vertical.
        if dest.enhanced_vertical
            && let Some(v) = &self.vcanvas
        {
            let (width, height) = v.size();
            canvases.push(CanvasInfo { canvas: Canvas::Vertical, width, height, fps });
        }
        let (tx, generation) = (self.enhanced_tx.clone(), self.generation);
        platform::process::spawn_detached("superstream-twitch-enhanced", move || {
            let plan = super::enhanced::request(dest.key.trim(), &canvases);
            let _ = tx.send((generation, dest, plan));
        });
    }

    fn install_enhanced(&mut self, (generation, dest, plan): EnhancedReply) {
        // Se detuvo la emisión mientras tanto.
        if generation != self.generation {
            return;
        }
        let started = {
            let mut guard = self.shared.sink.lock();
            let Some(sink) = guard.as_mut().filter(|s| s.enhanced_pending == Some(dest.id)) else { return };
            sink.enhanced_pending = None;
            sink.started
        };
        match plan.and_then(|plan| self.build_enhanced(&dest, &plan, started).map(|()| plan)) {
            Ok(plan) => {
                log::info!("Twitch Enhanced Broadcasting: {}", plan.summary());
                self.enhanced_state = Some(EnhancedState::Active { summary: plan.summary(), warning: plan.warning });
            }
            Err(e) => {
                // Sin Enhanced Broadcasting, Twitch emite como cualquier otro destino.
                let reason = format!("{e:#}");
                log::warn!("Twitch Enhanced Broadcasting no disponible: {reason}");
                self.enhanced_state = Some(EnhancedState::Fallback(reason));
                self.add_regular(&dest);
            }
        }
    }

    fn build_enhanced(&mut self, dest: &Destination, plan: &Plan, started: Instant) -> Result<()> {
        let first = plan.tracks.first().context(tr("Twitch no ha devuelto calidades", "Twitch returned no quality levels"))?;
        let fps = self.video.fps.max(1);
        let mut tracks = Vec::with_capacity(plan.tracks.len());
        for t in &plan.tracks {
            let source = match t.canvas {
                Canvas::Main => self.canvas.size(),
                Canvas::Vertical => self
                    .vcanvas
                    .as_ref()
                    .map(|v| v.size())
                    .context(tr("El lienzo vertical está apagado", "The vertical canvas is off"))?,
            };
            let divisor = t.divisor.max(1);
            let config = H264Config {
                width: t.width,
                height: t.height,
                fps: (fps / divisor).max(1),
                bitrate_kbps: t.kbps,
                keyframe_secs: t.keyint_sec.max(1),
                hardware_only: false,
                profile: match t.profile {
                    H264Profile::Baseline => Profile::Baseline,
                    H264Profile::Main => Profile::Main,
                    H264Profile::High => Profile::High,
                },
            };
            let encoder = H264Encoder::new(&self.device, &config).with_context(|| {
                trf!("No se pudo crear el codificador de {}×{}", "Could not create the {}×{} encoder", t.width, t.height)
            })?;
            log::info!(
                "Twitch {}×{} a {} fps y {} kbps: {} ({})",
                t.width,
                t.height,
                config.fps,
                t.kbps,
                encoder.name(),
                if encoder.is_hardware() { "hardware" } else { "software" }
            );
            let converter = self.device.nv12_scaler(source, t.width, t.height)?;
            let nv12 = self.device.nv12_target(t.width, t.height)?;
            let encoding = Encoding { encoder, converter, nv12, avcc: None, started, bytes: 0, bytes_at: Instant::now() };
            tracks.push(TrackEncoding { canvas: t.canvas, divisor, encoding });
        }
        let align = tracks.iter().fold(1u64, |a, t| lcm(a, t.divisor as u64));
        let keyint = (fps as u64 * first.keyint_sec.max(1) as u64).div_ceil(align) * align;

        let mut headers = superstream_core::output::Headers::default();
        headers.update(&flv::metadata_packet(&StreamInfo {
            width: first.width,
            height: first.height,
            fps: (fps / first.divisor.max(1)).max(1),
            video_kbps: first.kbps,
            audio_kbps: self.output.audio_bitrate_kbps,
            hevc: false,
        }));
        headers.update(&flv::audio_sequence_header());
        let target = Destination { server: plan.server.clone(), key: plan.key.clone(), ..dest.clone() };
        let options = BroadcastOptions {
            // Sin `fourCcList`: cada paquete multipista lleva el FourCC de su códec.
            hevc: false,
            auto_reconnect: self.output.auto_reconnect,
            // Unos 35 s de reintentos; después se pide otra configuración a Twitch.
            max_reconnect_attempts: Some(self.output.max_reconnect_attempts.min(6)),
            video_tracks: tracks.len(),
        };
        let mut guard = self.shared.sink.lock();
        // La emisión se detuvo mientras se abrían los codificadores.
        let Some(sink) = guard.as_mut().filter(|s| s.started == started) else { return Ok(()) };
        let keyframe = Arc::new(AtomicBool::new(true));
        let broadcaster =
            Broadcaster::start(sink.workers.clone(), &[target], options, headers.clone(), Self::requester(&keyframe));
        sink.enhanced = Some(EnhancedSink {
            broadcaster,
            headers,
            interleaver: Interleaver::new(tracks.len()),
            keyframe,
        });
        drop(guard);
        self.enhanced =
            Some(EnhancedEncoding { dest: dest.clone(), tracks, started, frame: 0, align, keyint, keyframe_pending: true });
        Ok(())
    }

    /// Twitch como un destino normal del lienzo principal.
    fn add_regular(&mut self, dest: &Destination) {
        let mut guard = self.shared.sink.lock();
        let Some(sink) = guard.as_mut() else { return };
        match &mut sink.broadcaster {
            Some(b) => b.add(dest),
            None => {
                let options = BroadcastOptions {
                    hevc: false,
                    auto_reconnect: self.output.auto_reconnect,
                    max_reconnect_attempts: None,
                    video_tracks: 1,
                };
                let requester = Self::requester(&sink.keyframe);
                sink.broadcaster =
                    Some(Broadcaster::start(sink.workers.clone(), std::slice::from_ref(dest), options, sink.headers.clone(), requester));
            }
        }
        sink.keyframe.store(true, Ordering::Release);
    }

    /// Si la conexión multipista agotó sus reintentos (la ingesta de Twitch
    /// caída un rato o una autorización caducada), se pide otra configuración
    /// y se vuelve a conectar. Sin esto Twitch se quedaría fuera el resto del directo.
    fn revive_enhanced(&mut self) {
        if !self.output.auto_reconnect {
            return;
        }
        let Some(e) = &self.enhanced else { return };
        let dest = e.dest.clone();
        {
            let mut guard = self.shared.sink.lock();
            let Some(sink) = guard.as_mut() else { return };
            let failed = sink
                .enhanced
                .as_ref()
                .is_some_and(|e| e.broadcaster.statuses().iter().any(|s| matches!(s.state(), DestState::Failed(_))));
            if !failed {
                return;
            }
            if let Some(e) = sink.enhanced.take() {
                e.broadcaster.stop();
            }
            sink.enhanced_pending = Some(dest.id);
        }
        self.enhanced = None;
        log::warn!("{}: la conexión no se recuperó; se vuelve a pedir la configuración a Twitch", dest.name);
        self.request_enhanced(dest);
    }

    fn stop_stream(&mut self) {
        let shared = self.shared.clone();
        let mut guard = shared.sink.lock();
        if let Some(sink) = guard.as_mut() {
            if let Some(b) = sink.broadcaster.take() {
                b.stop();
            }
            if let Some(v) = sink.vertical.take() {
                v.broadcaster.stop();
            }
            if let Some(e) = sink.enhanced.take() {
                e.broadcaster.stop();
            }
            sink.enhanced_pending = None;
            sink.stream_started = None;
            self.generation += 1;
            self.enhanced = None;
            self.enhanced_state = None;
            if !sink.active() {
                let workers = guard.take().map(|s| s.workers);
                drop(guard);
                self.encoding = None;
                self.vencoding = None;
                if let Some(workers) = workers {
                    platform::process::spawn_detached("superstream-close", move || workers.wait());
                }
            }
        }
    }

    fn start_record(&mut self, dir: &str) {
        let shared = self.shared.clone();
        let mut guard = shared.sink.lock();
        let sink = self.ensure_sink(&mut guard);
        if sink.recorder.is_some() {
            return;
        }
        let requester = Self::requester(&sink.keyframe);
        match Recorder::start(dir, sink.info.clone(), sink.headers.clone(), requester, &sink.workers) {
            Ok(recorder) => {
                log::info!("Grabando en {}", recorder.path.display());
                sink.recorder = Some(recorder);
                sink.record_started = Some(Instant::now());
                sink.keyframe.store(true, Ordering::Release);
                self.error = None;
            }
            Err(e) => {
                log::error!("Grabación: {e:#}");
                self.error = Some(format!("{e:#}"));
                if !sink.active() {
                    *guard = None;
                }
            }
        }
    }

    fn stop_record(&mut self) {
        let shared = self.shared.clone();
        let mut guard = shared.sink.lock();
        if let Some(sink) = guard.as_mut() {
            drop(sink.recorder.take()); // cerrar el canal termina el MP4
            sink.record_started = None;
            if !sink.active() {
                let workers = guard.take().map(|s| s.workers);
                drop(guard);
                self.encoding = None;
                self.vencoding = None;
                if let Some(workers) = workers {
                    platform::process::spawn_detached("superstream-close", move || workers.wait());
                }
            }
        }
    }

    fn stop_all(&mut self) {
        self.stop_stream();
        self.stop_record();
        self.live.clear();
    }

    /// Crea las fuentes nuevas de la escena y suelta las que ya no están.
    fn rebuild_sources(&mut self) {
        // Un vídeo oculto (en los dos lienzos) no se reproduce ni suena: al
        // mostrarlo empieza de nuevo.
        let vertical_on = self.vcanvas.is_some();
        let opens = |s: &&Source| {
            s.visible || !matches!(s.kind, SourceKind::Video { .. }) || (vertical_on && s.layout(Canvas::Vertical).visible)
        };
        let wanted: HashMap<u64, SourceKind> = self.scene.sources.iter().filter(opens).map(|s| (s.id, s.kind.clone())).collect();
        self.live.retain(|id, (kind, live)| {
            let Some(new) = wanted.get(id) else { return false };
            // Cambiar el bucle o el silencio no reinicia el vídeo.
            if let (Live::Video { player, .. }, SourceKind::Video { path: old, .. }, SourceKind::Video { path, looping, muted }) = (&*live, &*kind, new)
                && old == path
            {
                player.control().set(*looping, *muted);
                *kind = new.clone();
                return true;
            }
            // El texto, la cuenta atrás y el chat se ponen al día solos: así no
            // parpadean al editarlos ni al arrancar la cuenta.
            if matches!(live, Live::Card(..)) && super::cards::CardSource::keeps(kind, new) {
                *kind = new.clone();
                return true;
            }
            new == kind && !live.closed()
        });
        for source in &self.scene.sources {
            if self.live.contains_key(&source.id) || !wanted.contains_key(&source.id) {
                continue;
            }
            let live = self.open(source);
            self.live.insert(source.id, (source.kind.clone(), live));
        }
    }

    fn open(&self, source: &Source) -> Live {
        let result: Result<Live> = match &source.kind {
            SourceKind::Display { display_id, show_cursor, uuid } => {
                let displays = platform::display::displays();
                let display = displays
                    .iter()
                    .find(|d| uuid.as_deref() == Some(d.device.as_str()))
                    .or_else(|| displays.iter().find(|d| d.id as u32 == *display_id));
                match display {
                    Some(d) => self.capture(Target::Display(d.id), *show_cursor),
                    None => Ok(Live::Unsupported(SourceSupport::Missing)),
                }
            }
            SourceKind::Window { window_id, title } => {
                let windows = platform::display::windows();
                let window = windows
                    .iter()
                    .find(|w| w.id as u32 == *window_id)
                    .or_else(|| windows.iter().find(|w| &w.title == title));
                match window {
                    Some(w) => self.capture(Target::Window(w.id), false),
                    None => Ok(Live::Unsupported(SourceSupport::Missing)),
                }
            }
            SourceKind::Camera { device_id, mode, .. } => {
                let latest = Latest::new(&self.device);
                CameraCapture::start(device_id, mode.resolution.unwrap_or((1280, 720)), latest.clone())
                    .map(|camera| Live::Camera { _camera: camera, latest })
                    .or_else(|e| {
                        log::warn!("Cámara {device_id}: {e:#}");
                        Ok(Live::Unsupported(SourceSupport::Missing))
                    })
            }
            SourceKind::Image { path } => load_image(&self.device, path).map(Live::Still),
            SourceKind::Video { path, looping, muted } => {
                let latest = Latest::new(&self.device);
                let control = Arc::new(super::media::VideoControl::new(*looping, *muted));
                self.media.lock().push(Arc::downgrade(&control.audio));
                Ok(Live::Video { player: super::media::VideoPlayer::start(path, latest.clone(), control), latest })
            }
            SourceKind::Browser(browser) => {
                let latest = Latest::new(&self.device);
                Ok(Live::Browser { _browser: super::browser::BrowserCapture::start(browser, latest.clone()), latest })
            }
            SourceKind::Color { rgb } => {
                let bgra = [(*rgb & 0xFF) as u8, (*rgb >> 8 & 0xFF) as u8, (*rgb >> 16 & 0xFF) as u8, 255];
                self.device.texture_from_bgra(1, 1, &bgra, 4).map(Live::Still)
            }
            kind => Ok(super::cards::CardSource::new(kind).map_or(Live::Unsupported(SourceSupport::NotYet), |card| Live::Card(Box::new(card), None))),
        };
        result.unwrap_or_else(|e| {
            log::warn!("Fuente «{}»: {e:#}", source.name);
            self.shared.stats.lock().error = Some(format!("{}: {e:#}", source.name));
            Live::Unsupported(SourceSupport::Failed)
        })
    }

    fn capture(&self, target: Target, cursor: bool) -> Result<Live> {
        let latest = Latest::new(&self.device);
        let options = Options { cursor, ..Options::default() };
        let capture = Capture::start(&self.device, target, &options, latest.clone()).context("Windows.Graphics.Capture")?;
        Ok(Live::Capture { _capture: capture, latest })
    }

    fn frame(&mut self, tick: u64) {
        // Fuentes que se cerraron (ventana cerrada, cámara desconectada): se reintentan.
        if self.live.values().any(|(_, l)| l.closed()) {
            self.rebuild_sources();
        }
        let live = self.shared.sink.lock().as_ref().is_some_and(|s| s.active());
        let mut card_frame = super::cards::Frame {
            device: &self.device,
            overlay: &self.overlay,
            now: Instant::now(),
            now_ms: crate::config::now_ms(),
            canvas: (self.video.width as f32, self.video.height as f32),
            live,
        };
        let layers = collect_layers(&self.scene.sources, &mut self.live, &card_frame, false);
        compose(&self.compositor, &self.canvas, &layers);
        if let Some(vcanvas) = &self.vcanvas {
            let (w, h) = vcanvas.size();
            card_frame.canvas = (w as f32, h as f32);
            let layers = collect_layers(&self.vscene.sources, &mut self.live, &card_frame, true);
            compose(&self.compositor, vcanvas, &layers);
        }
        self.encode();
        self.frames += 1;
        if tick % 3 == 0 {
            self.publish_preview();
        }
        if self.frames_at.elapsed() >= Duration::from_secs(1) {
            self.fps = self.frames as f32 / self.frames_at.elapsed().as_secs_f32();
            self.frames = 0;
            self.frames_at = Instant::now();
            self.revive_enhanced();
            self.publish_stats();
        }
    }

    fn encode(&mut self) {
        let shared = self.shared.clone();
        let state = {
            let guard = shared.sink.lock();
            guard.as_ref().filter(|s| s.active()).map(|s| {
                let vertical = s.vertical.as_ref().map(|v| v.keyframe.swap(false, Ordering::AcqRel));
                let main = s.main_active().then(|| s.keyframe.swap(false, Ordering::AcqRel));
                let enhanced = s.enhanced.as_ref().map(|e| e.keyframe.swap(false, Ordering::AcqRel));
                (s.started, main, vertical, enhanced)
            })
        };
        let Some((started, main, vertical, enhanced)) = state else {
            self.encoding = None;
            self.vencoding = None;
            self.enhanced = None;
            return;
        };
        match enhanced {
            Some(keyframe) => self.encode_enhanced(started, keyframe),
            None => self.enhanced = None,
        }
        match main {
            Some(keyframe) => self.encode_canvas(Canvas::Main, started, keyframe),
            None => self.encoding = None,
        }
        match vertical.filter(|_| self.vcanvas.is_some()) {
            Some(keyframe) => self.encode_canvas(Canvas::Vertical, started, keyframe),
            None => self.vencoding = None,
        }
    }

    /// Codifica el lienzo `canvas` y entrega el resultado a sus destinos.
    fn encode_canvas(&mut self, canvas: Canvas, started: Instant, keyframe: bool) {
        let vertical = canvas == Canvas::Vertical;
        let mut enc = if vertical { self.vencoding.take() } else { self.encoding.take() };
        if enc.as_ref().is_some_and(|e| e.started != started) {
            enc = None;
        }
        let target = if vertical { self.vcanvas.clone() } else { Some(self.canvas.clone()) };
        let Some(target) = target else { return };
        if enc.is_none() {
            let kbps = if vertical { self.vertical_kbps } else { self.output.video_bitrate_kbps };
            match self.open_encoder(started, target.size(), kbps) {
                Ok(opened) => {
                    log::info!(
                        "Codificador {}: {} ({})",
                        canvas.label(),
                        opened.encoder.name(),
                        if opened.encoder.is_hardware() { "hardware" } else { "software" }
                    );
                    enc = Some(opened);
                }
                Err(e) => {
                    log::error!("H.264 ({}): {e:#}", canvas.label());
                    self.error = Some(format!("{e:#}"));
                    // Sin codificador ese lienzo no puede emitir: se cierra lo suyo.
                    if vertical {
                        if let Some(v) = self.shared.sink.lock().as_mut().and_then(|s| s.vertical.take()) {
                            v.broadcaster.stop();
                        }
                    } else {
                        self.stop_stream();
                        self.stop_record();
                    }
                    return;
                }
            }
        }
        let Some(mut enc) = enc else { return };
        let pts = (enc.started.elapsed().as_nanos() / 100) as i64;
        self.encode_with(&mut enc, &target, if vertical { Out::Vertical } else { Out::Main }, pts, keyframe);
        if vertical {
            self.vencoding = Some(enc);
        } else {
            self.encoding = Some(enc);
        }
    }

    /// Codifica las calidades de Twitch que tocan en este frame, todas con el mismo tiempo.
    fn encode_enhanced(&mut self, started: Instant, keyframe: bool) {
        let Some(mut e) = self.enhanced.take() else { return };
        if e.started != started {
            return;
        }
        e.keyframe_pending |= keyframe;
        let frame = e.frame;
        e.frame += 1;
        // Los keyframes, sólo en frames que codifican todas las calidades.
        let aligned = frame % e.align == 0;
        let force = aligned && (e.keyframe_pending || frame % e.keyint == 0);
        if force {
            e.keyframe_pending = false;
        }
        let pts = (started.elapsed().as_nanos() / 100) as i64;
        for (track, t) in e.tracks.iter_mut().enumerate() {
            if frame % t.divisor as u64 != 0 {
                continue;
            }
            let texture = match t.canvas {
                Canvas::Main => self.canvas.clone(),
                Canvas::Vertical => match &self.vcanvas {
                    Some(v) => v.clone(),
                    None => continue,
                },
            };
            self.encode_with(&mut t.encoding, &texture, Out::Enhanced(track as u8), pts, force);
        }
        self.enhanced = Some(e);
    }

    fn encode_with(&self, enc: &mut Encoding, canvas: &Texture, out: Out, pts: i64, keyframe: bool) {
        if keyframe {
            enc.encoder.request_keyframe();
        }
        if let Err(e) = enc.converter.convert(canvas, &enc.nv12) {
            log::warn!("NV12: {e:#}");
            return;
        }
        let frames = match enc.encoder.encode(&enc.nv12, pts) {
            Ok(frames) => frames,
            Err(e) => {
                log::warn!("encode: {e:#}");
                return;
            }
        };
        if frames.is_empty() {
            return;
        }
        let mut guard = self.shared.sink.lock();
        let Some(sink) = guard.as_mut() else { return };
        let push = |sink: &mut Sink, pkt: &flv::MediaPacket| match out {
            Out::Main => sink.push(pkt),
            Out::Vertical => sink.push_vertical(pkt),
            Out::Enhanced(_) => sink.push_enhanced(pkt),
        };
        let track = match out {
            Out::Enhanced(track) => track,
            Out::Main | Out::Vertical => 0,
        };
        for frame in frames {
            let mut unit = h264::parse_access_unit(&frame.data);
            if let (Some(sps), Some(pps)) = (&unit.sps, &unit.pps) {
                let avcc = h264::decoder_configuration(sps, pps);
                if enc.avcc.as_ref() != Some(&avcc) {
                    push(sink, &flv::video_sequence_header_track(&avcc, false, track));
                    enc.avcc = Some(avcc);
                }
            }
            if enc.avcc.is_none() {
                continue; // nada se envía antes de las cabeceras
            }
            h264::strip_sei(&mut unit);
            let ts_ms = (frame.dts_100ns / 10_000).max(0) as u32;
            let cts_ms = ((frame.pts_100ns - frame.dts_100ns) / 10_000) as i32;
            let len = h264::avcc_len(&unit);
            enc.bytes += len as u64;
            if let Some(pkt) = flv::video_frame_track(len, frame.keyframe, ts_ms, cts_ms, false, track, |dst| {
                h264::write_avcc(&unit, dst);
                true
            }) {
                push(sink, &pkt);
            }
        }
    }

    fn open_encoder(&self, started: Instant, (width, height): (u32, u32), bitrate_kbps: u32) -> Result<Encoding> {
        let config = H264Config {
            width,
            height,
            fps: self.video.fps,
            bitrate_kbps,
            keyframe_secs: self.output.keyframe_interval_sec.max(1),
            hardware_only: false,
            profile: Profile::Main,
        };
        let encoder = H264Encoder::new(&self.device, &config)?;
        let converter = self.device.nv12_converter(config.width, config.height)?;
        let nv12 = self.device.nv12_target(config.width, config.height)?;
        Ok(Encoding { encoder, converter, nv12, avcc: None, started, bytes: 0, bytes_at: Instant::now() })
    }

    fn publish_preview(&mut self) {
        let read = |texture: &Texture| match self.device.read_bgra(texture) {
            Ok(bgra) => {
                let (width, height) = texture.size();
                Some(PreviewImage { width, height, bgra })
            }
            Err(e) => {
                log::warn!("Preview: {e:#}");
                None
            }
        };
        let Some(main) = read(&self.canvas) else { return };
        let vertical = self.vcanvas.as_ref().and_then(read);
        self.preview_seq += 1;
        *self.shared.preview.lock() = Preview { seq: self.preview_seq, main, vertical };
        self.shared.preview_seq.store(self.preview_seq, Ordering::Release);
    }

    fn publish_stats(&mut self) {
        let mut kbps = 0;
        let mut encoder = String::new();
        let mut hardware = false;
        // Los kbps suman los lienzos y las calidades de Twitch; el codificador es el del primero que haya.
        let tracks = self.enhanced.iter_mut().flat_map(|e| e.tracks.iter_mut().map(|t| &mut t.encoding));
        for enc in [&mut self.encoding, &mut self.vencoding].into_iter().flatten().chain(tracks) {
            let secs = enc.bytes_at.elapsed().as_secs_f64().max(0.001);
            kbps += (enc.bytes as f64 * 8.0 / 1000.0 / secs) as u32;
            enc.bytes = 0;
            enc.bytes_at = Instant::now();
            if encoder.is_empty() {
                encoder = enc.encoder.name().to_string();
                hardware = enc.encoder.is_hardware();
            }
        }
        let unsupported: Vec<(u64, SourceSupport)> =
            self.live.iter().filter_map(|(id, (_, l))| match l {
                Live::Unsupported(s) => Some((*id, *s)),
                Live::Video { player, .. } if player.control().failed() => Some((*id, SourceSupport::Failed)),
                _ => None,
            }).collect();
        let guard = self.shared.sink.lock();
        let mut stats = Stats {
            fps: self.fps,
            kbps,
            encoder,
            hardware,
            error: self.error.clone(),
            enhanced: self.enhanced_state.clone(),
            unsupported,
            native: self.live.iter().filter_map(|(id, (_, l))| l.texture().map(|t| (*id, t.size()))).collect(),
            ..Stats::default()
        };
        if let Some(sink) = guard.as_ref() {
            stats.streaming = sink.streaming();
            stats.recording = sink.recorder.is_some();
            stats.stream_secs = sink.stream_started.map_or(0, |t| t.elapsed().as_secs());
            stats.record_secs = sink.record_started.map_or(0, |t| t.elapsed().as_secs());
            let enhanced = sink.enhanced.as_ref().map(|e| &e.broadcaster);
            for b in sink.broadcaster.iter().chain(sink.vertical.as_ref().map(|v| &v.broadcaster)).chain(enhanced) {
                stats.destinations.extend(b.statuses().iter().map(|s| DestInfo {
                        id: s.id,
                        state: s.state(),
                        kbps: s.kbps.load(Ordering::Relaxed),
                    dropped: s.dropped_frames.load(Ordering::Relaxed),
                }));
            }
            if let Some(id) = sink.enhanced_pending {
                stats.destinations.push(DestInfo { id, state: DestState::Connecting, kbps: 0, dropped: 0 });
            }
            if let Some(r) = &sink.recorder {
                stats.record_path = Some(r.path.display().to_string());
                stats.record_bytes = r.bytes.load(Ordering::Relaxed);
                stats.record_dropped = r.dropped.load(Ordering::Relaxed);
                if let Some(e) = r.error.lock().clone() {
                    stats.error = Some(e);
                }
            }
        }
        drop(guard);
        let mut shared = self.shared.stats.lock();
        stats.adapter = std::mem::take(&mut shared.adapter);
        stats.capture_supported = shared.capture_supported;
        *shared = stats;
    }
}

/// El lienzo vertical, si está activado.
fn vertical_canvas(device: &Device, vertical: &VerticalSettings) -> Option<Texture> {
    if !vertical.enabled {
        return None;
    }
    device
        .render_target(vertical.width, vertical.height)
        .map_err(|e| log::error!("Lienzo vertical: {e:#}"))
        .ok()
}

/// Las capas de las fuentes visibles de un lienzo, de abajo arriba.
fn collect_layers(
    sources: &[Source],
    live: &mut HashMap<u64, (SourceKind, Live)>,
    frame: &super::cards::Frame<'_>,
    vertical: bool,
) -> Vec<DrawLayer> {
    let mut layers: Vec<DrawLayer> = Vec::with_capacity(sources.len());
    for source in sources.iter().filter(|s| s.visible) {
        let Some((kind, live)) = live.get_mut(&source.id) else { continue };
        if let Live::Card(main, other) = live {
            let card = if vertical {
                if other.is_none() {
                    *other = super::cards::CardSource::new(kind).map(Box::new);
                }
                other.as_deref_mut()
            } else {
                Some(&mut **main)
            };
            if let Some(card) = card {
                layers.extend(card.layers(source, frame));
            }
        } else if let Some(texture) = live.texture() {
            let layer = layer_for(source, &texture);
            layers.push((texture, layer));
        }
    }
    layers
}

fn compose(compositor: &Compositor, canvas: &Texture, layers: &[DrawLayer]) {
    let refs: Vec<(&Texture, Layer)> = layers.iter().map(|(t, l)| (t, *l)).collect();
    if let Err(e) = compositor.compose(canvas, [0.0, 0.0, 0.0, 1.0], &refs) {
        log::warn!("Compositor: {e:#}");
    }
}

/// Capa del compositor para una fuente: rectángulo del lienzo, recorte en
/// fracciones de la imagen original y opacidad.
fn layer_for(source: &Source, texture: &Texture) -> Layer {
    let (tw, th) = texture.size();
    let (tw, th) = (tw.max(1) as f32, th.max(1) as f32);
    let c = source.crop;
    let crop = [
        (c.left / tw).clamp(0.0, 1.0),
        (c.top / th).clamp(0.0, 1.0),
        ((tw - c.left - c.right) / tw).clamp(0.0, 1.0),
        ((th - c.top - c.bottom) / th).clamp(0.0, 1.0),
    ];
    Layer { dst: [source.x, source.y, source.w, source.h], crop, opacity: source.opacity, flip_h: false, flip_v: false, rotation_deg: 0.0 }
}

/// Carga una imagen y la sube premultiplicada en BGRA.
fn load_image(device: &Device, path: &str) -> Result<Texture> {
    let image = image::open(path).with_context(|| trf!("No se pudo abrir {path}", "Could not open {path}"))?.to_rgba8();
    let (w, h) = image.dimensions();
    let mut bgra = image.into_raw();
    crate::cards::premultiply_to_bgra(&mut bgra);
    device.texture_from_bgra(w, h, &bgra, w as usize * 4)
}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 { a } else { gcd(b, a % b) }
}

fn lcm(a: u64, b: u64) -> u64 {
    if a == 0 || b == 0 { a.max(b) } else { a / gcd(a, b) * b }
}

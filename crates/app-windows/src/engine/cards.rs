//! Fuentes que se dibujan en la CPU: texto, cuenta atrás, mensaje destacado
//! del chat, fuente «Chat» y alertas de Twitch.
//!
//! Las tarjetas (`crate::cards`) se pintan en un hilo propio para no quitarle
//! tiempo al vídeo; mientras llega la nueva se sigue viendo la anterior. Las
//! animaciones son las de macOS: el mensaje destacado y las alertas suben
//! como un muelle y se desvanecen al irse; en la fuente «Chat», los mensajes
//! nuevos entran deslizándose y como mucho se prepara una columna cada medio
//! segundo.

use super::video::DrawLayer;
use crate::cards::{self, Shadowed};
use crate::config::{
    ChatBackground, ChatFeed, ChatHighlight, ChatLayout, ChatMessage, Countdown, Source, SourceKind, TwitchAlert,
    TwitchAlertStyle, contain,
};
use crate::i18n::is_english;
use crossbeam_channel::{Receiver, Sender, TryRecvError, bounded, unbounded};
use platform::compositor::Layer;
use platform::gpu::{Device, Texture};
use platform::text::{Bitmap, Card};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

/// Lo que tarda en entrar el mensaje destacado (o la alerta).
const ENTRANCE: Duration = Duration::from_millis(700);
/// Lo que tarda en irse.
const EXIT: Duration = Duration::from_millis(300);
/// Lo que tardan en entrar los mensajes nuevos de la fuente «Chat».
const SLIDE: Duration = Duration::from_millis(250);
/// Lo mínimo entre una tanda de mensajes y la siguiente.
const STEP: Duration = Duration::from_millis(500);
/// Lo que se añade si la tanda cambió la columna entera (menos, en proporción).
const READ: Duration = Duration::from_millis(1000);

/// Lo que llega del chat para estas fuentes. Es estado de la sesión.
#[derive(Default)]
pub struct Overlay {
    pub messages: Arc<Vec<ChatMessage>>,
    pub highlight: Option<Arc<ChatHighlight>>,
    pub alert: Option<Arc<TwitchAlert>>,
    pub viewers: u64,
}

/// Lo que necesitan para dibujarse en un frame.
pub struct Frame<'a> {
    pub device: &'a Device,
    pub overlay: &'a Overlay,
    pub now: Instant,
    pub now_ms: u64,
    pub canvas: (f32, f32),
    /// Emitiendo o grabando: ni mensajes de ejemplo ni alertas de prueba.
    pub live: bool,
}

// ---------- Hilo de tarjetas ----------

type Job = Box<dyn FnOnce() + Send>;

static WORKER: LazyLock<Mutex<Sender<Job>>> = LazyLock::new(|| {
    let (tx, rx) = unbounded::<Job>();
    let spawned = std::thread::Builder::new().name("superstream-cards".into()).spawn(move || {
        let _com = platform::com::ComThread::multithreaded();
        superstream_core::threads::set_current(superstream_core::threads::Priority::Normal);
        while let Ok(job) = rx.recv() {
            job();
        }
    });
    if let Err(e) = spawned {
        log::error!("No se pudo crear el hilo de las tarjetas: {e}");
    }
    Mutex::new(tx)
});

/// Hace `work` en el hilo de tarjetas; el resultado llega por el canal.
fn spawn<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Receiver<T> {
    let (tx, rx) = bounded(1);
    let job: Job = Box::new(move || {
        let _ = tx.send(work());
    });
    let _ = WORKER.lock().unwrap_or_else(|e| e.into_inner()).send(job);
    rx
}

fn render(card: Option<Card>) -> Option<Bitmap> {
    let card = card?;
    platform::text::render(&card).map_err(|e| log::warn!("Tarjeta: {e:#}")).ok()
}

/// Una imagen ya en la GPU.
#[derive(Clone)]
struct Raster {
    texture: Texture,
    size: (f32, f32),
}

impl Raster {
    fn upload(device: &Device, bitmap: &Bitmap) -> Option<Self> {
        let texture = device
            .texture_from_bgra(bitmap.width, bitmap.height, &bitmap.bgra, bitmap.width as usize * 4)
            .map_err(|e| log::warn!("Textura de la tarjeta: {e:#}"))
            .ok()?;
        Some(Self { texture, size: (bitmap.width as f32, bitmap.height as f32) })
    }
}

fn layer(raster: &Raster, dst: [f32; 4], crop: [f32; 4], opacity: f32) -> DrawLayer {
    (raster.texture.clone(), Layer { dst, crop, opacity, flip_h: false, flip_v: false, rotation_deg: 0.0 })
}

const FULL: [f32; 4] = [0.0, 0.0, 1.0, 1.0];

// ---------- La fuente ----------

pub enum CardSource {
    /// Texto y cuenta atrás: una imagen que cambia cuando cambia su texto.
    Still(Still),
    Highlight(Shown<ChatHighlight>),
    Alert(Shown<TwitchAlert>),
    Feed(Box<Feed>),
}

impl CardSource {
    pub fn new(kind: &SourceKind) -> Option<Self> {
        Some(match kind {
            SourceKind::Text { .. } | SourceKind::Countdown(_) => CardSource::Still(Still::default()),
            SourceKind::Chat(_) => CardSource::Highlight(Shown::default()),
            SourceKind::TwitchAlerts(_) => CardSource::Alert(Shown::default()),
            SourceKind::ChatFeed(style) => CardSource::Feed(Box::new(Feed::new(style))),
            _ => return None,
        })
    }

    /// ¿Sirve la misma para `new`? Las que no guardan nada que dependa del estilo.
    pub fn keeps(old: &SourceKind, new: &SourceKind) -> bool {
        matches!(
            (old, new),
            (SourceKind::Text { .. }, SourceKind::Text { .. })
                | (SourceKind::Countdown(_), SourceKind::Countdown(_))
                | (SourceKind::ChatFeed(_), SourceKind::ChatFeed(_))
        )
    }

    /// Sus capas en este frame.
    pub fn layers(&mut self, source: &Source, frame: &Frame<'_>) -> Vec<DrawLayer> {
        match (self, &source.kind) {
            (CardSource::Still(still), SourceKind::Text { text, size, rgb }) => {
                let (text, size, rgb) = (text.clone(), *size, *rgb);
                let key = format!("{text}\u{0}{size}\u{0}{rgb}");
                still.layers(source, frame, key, move || cards::text_card(&text, size, rgb))
            }
            (CardSource::Still(still), SourceKind::Countdown(countdown)) => {
                let text = countdown.shown_text(frame.now_ms, frame.overlay.viewers);
                let style = countdown.style.clone();
                let key = format!("{text}\u{0}{}", countdown_key(countdown));
                still.layers(source, frame, key, move || cards::countdown_card(&text, &style))
            }
            (CardSource::Highlight(shown), SourceKind::Chat(style)) => {
                shown.set(frame.overlay.highlight.clone(), frame.now);
                let style = style.clone();
                let wrap = source.w.max(120.0);
                let draw = move |chat: &ChatHighlight| cards::chat_card(chat, &style, wrap);
                shown.layers(source, frame, wrap, draw, highlight_place(frame.canvas))
            }
            (CardSource::Alert(shown), SourceKind::TwitchAlerts(style)) => {
                let alert = frame.overlay.alert.clone().filter(|a| if a.test { !frame.live } else { style.shows(a.event) });
                shown.set(alert, frame.now);
                let wrap = source.w.max(160.0);
                let card_style: TwitchAlertStyle = style.clone();
                let draw = move |alert: &TwitchAlert| cards::alert_card(alert, &card_style, wrap);
                shown.layers(source, frame, wrap, draw, Place::Center)
            }
            (CardSource::Feed(feed), SourceKind::ChatFeed(style)) => feed.layers(source, style, frame),
            _ => Vec::new(),
        }
    }
}

/// Lo que cambia el aspecto de una cuenta atrás además de su texto.
fn countdown_key(countdown: &Countdown) -> String {
    format!("{:?}", countdown.style)
}

// ---------- Texto y cuenta atrás ----------

#[derive(Default)]
pub struct Still {
    key: Option<String>,
    job: Option<(String, Receiver<Option<Bitmap>>)>,
    image: Option<Raster>,
}

impl Still {
    fn layers(&mut self, source: &Source, frame: &Frame<'_>, key: String, draw: impl FnOnce() -> Option<Card> + Send + 'static) -> Vec<DrawLayer> {
        if let Some((job_key, rx)) = &self.job {
            match rx.try_recv() {
                Ok(bitmap) => {
                    self.image = bitmap.and_then(|b| Raster::upload(frame.device, &b));
                    self.key = Some(job_key.clone());
                    self.job = None;
                }
                Err(TryRecvError::Disconnected) => self.job = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        let wanted = self.job.as_ref().map_or(self.key.as_ref(), |(k, _)| Some(k)) != Some(&key);
        if wanted && self.job.is_none() {
            self.job = Some((key, spawn(move || render(draw()))));
        }
        let Some(image) = &self.image else { return Vec::new() };
        // Entera dentro de su caja, centrada y sin deformarse.
        let ((x, y, w, h), _) = contain((source.x, source.y, source.w, source.h), image.size);
        vec![layer(image, [x, y, w, h], FULL, source.opacity)]
    }
}

// ---------- Mensaje destacado y alertas ----------

/// Dónde está la tarjeta mientras entra o sale.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Pose {
    /// Cuánto le falta por subir: de 1 (abajo del todo) a 0 (en su sitio).
    drop: f32,
    opacity: f32,
}

fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

impl Pose {
    const RESTED: Self = Self { drop: 0.0, opacity: 1.0 };

    /// Sube como un muelle sin rebote y aparece del todo en el primer tercio.
    fn entering(elapsed: Duration) -> Self {
        const STIFFNESS: f32 = 8.0;
        let t = elapsed.as_secs_f32() / ENTRANCE.as_secs_f32();
        if t >= 1.0 {
            return Self::RESTED;
        }
        let spring = |t: f32| (1.0 + STIFFNESS * t) * (-STIFFNESS * t).exp();
        Self { drop: (spring(t) - spring(1.0)) / (1.0 - spring(1.0)), opacity: ease(t * 3.0) }
    }

    /// Baja y se desvanece desde donde estuviera; `None` cuando ya se ha ido.
    fn leaving(self, elapsed: Duration) -> Option<Self> {
        let t = elapsed.as_secs_f32() / EXIT.as_secs_f32();
        (t < 1.0).then(|| Self { drop: self.drop + (1.0 - self.drop) * t * t, opacity: self.opacity * (1.0 - ease(t)) })
    }
}

/// Dónde va la tarjeta dentro de la caja de la fuente.
#[derive(Clone, Copy)]
enum Place {
    /// Abajo a la izquierda (crece hacia arriba).
    BottomLeft,
    Center,
}

/// El mensaje destacado va abajo a la izquierda; en un lienzo vertical, centrado.
fn highlight_place(canvas: (f32, f32)) -> Place {
    if canvas.1 > canvas.0 { Place::Center } else { Place::BottomLeft }
}

/// Algo con clave (el mensaje o la alerta): con la misma clave no vuelve a animarse.
pub trait Keyed: PartialEq + Send + Sync + 'static {
    fn key(&self) -> u64;
}

impl Keyed for ChatHighlight {
    fn key(&self) -> u64 {
        self.key
    }
}

impl Keyed for TwitchAlert {
    fn key(&self) -> u64 {
        self.key
    }
}

struct Drawn<T> {
    item: Arc<T>,
    wrap: f32,
    raster: Raster,
    margin: f32,
}

type CardJob<T> = (Arc<T>, f32, Receiver<Option<(Bitmap, f32)>>);

/// La tarjeta a la vista y la que se va, con sus animaciones.
pub struct Shown<T> {
    current: Option<Arc<T>>,
    /// Cuándo empieza a entrar (al acabar de irse la anterior).
    since: Option<Instant>,
    leaving: Option<(Arc<T>, Instant, Pose)>,
    drawn: Vec<Drawn<T>>,
    job: Option<CardJob<T>>,
}

impl<T> Default for Shown<T> {
    fn default() -> Self {
        Self { current: None, since: None, leaving: None, drawn: Vec::new(), job: None }
    }
}

impl<T: Keyed> Shown<T> {
    fn entrance(&self, now: Instant) -> Pose {
        self.since.map_or(Pose::RESTED, |since| Pose::entering(now.saturating_duration_since(since)))
    }

    fn set(&mut self, item: Option<Arc<T>>, now: Instant) {
        if self.current == item {
            return;
        }
        // La misma con su foto ya descargada no vuelve a entrar.
        let same = matches!((&self.current, &item), (Some(old), Some(new)) if old.key() == new.key());
        if !same {
            let pose = self.entrance(now);
            if let Some(old) = self.current.take().filter(|_| pose.opacity > 0.0) {
                self.leaving = Some((old, now, pose));
            }
            let free = self.leaving.as_ref().map_or(now, |(_, since, _)| now.max(*since + EXIT));
            self.since = item.is_some().then_some(free);
        }
        self.current = item;
    }

    /// La que toca pintar y dónde: la que se va o, en cuanto deja el sitio, la actual.
    fn shown(&self, now: Instant) -> Option<(Arc<T>, Pose, bool)> {
        if let Some((item, since, from)) = &self.leaving
            && let Some(pose) = from.leaving(now.saturating_duration_since(*since))
        {
            return Some((item.clone(), pose, false));
        }
        self.current.as_ref().map(|item| (item.clone(), self.entrance(now), true))
    }

    fn layers(
        &mut self,
        source: &Source,
        frame: &Frame<'_>,
        wrap: f32,
        draw: impl FnOnce(&T) -> Option<Shadowed> + Send + 'static,
        place: Place,
    ) -> Vec<DrawLayer> {
        // Lo que haya terminado de pintarse.
        if let Some((item, job_wrap, rx)) = &self.job {
            match rx.try_recv() {
                Ok(result) => {
                    if let Some((bitmap, margin)) = result
                        && let Some(raster) = Raster::upload(frame.device, &bitmap)
                    {
                        self.drawn.push(Drawn { item: item.clone(), wrap: *job_wrap, raster, margin });
                    }
                    self.job = None;
                }
                Err(TryRecvError::Disconnected) => self.job = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        if self.leaving.as_ref().is_some_and(|(_, since, _)| frame.now >= *since + EXIT) {
            self.leaving = None;
        }
        // Sólo se guardan las de la que se ve y la que se va.
        let keep: Vec<u64> = self.current.iter().chain(self.leaving.as_ref().map(|(item, _, _)| item)).map(|i| i.key()).collect();
        self.drawn.retain(|d| keep.contains(&d.item.key()));
        if self.drawn.len() > 4 {
            self.drawn.drain(..self.drawn.len() - 4);
        }
        let Some((item, pose, current)) = self.shown(frame.now) else { return Vec::new() };
        let exact = self.drawn.iter().rposition(|d| d.item == item && d.wrap == wrap);
        if exact.is_none() && self.job.is_none() {
            let wanted = item.clone();
            self.job = Some((item.clone(), wrap, spawn(move || {
                let shadowed = draw(&wanted)?;
                let margin = shadowed.margin;
                render(Some(shadowed.card)).map(|bitmap| (bitmap, margin))
            })));
        }
        // Mientras llega la primera vez, no se ve; su entrada empieza al llegar.
        let Some(drawn) = exact.map(|i| &self.drawn[i]).or_else(|| self.drawn.iter().rev().find(|d| d.item.key() == item.key())) else {
            if current {
                self.since = Some(frame.now);
            }
            return Vec::new();
        };
        let margin = drawn.margin;
        let (iw, ih) = (drawn.raster.size.0 - margin * 2.0, drawn.raster.size.1 - margin * 2.0);
        if iw < 1.0 || ih < 1.0 {
            return Vec::new();
        }
        // Si no cabe en su caja, se reduce.
        let fit = (source.w / iw).min(source.h / ih).min(1.0);
        let (w, h) = (iw * fit, ih * fit);
        let (x, y) = match place {
            Place::BottomLeft => (source.x, source.y + source.h - h),
            Place::Center => (source.x + (source.w - w) / 2.0, source.y + (source.h - h) / 2.0),
        };
        let y = y + pose.drop * (h * 0.4).clamp(16.0, 64.0);
        let m = margin * fit;
        vec![layer(&drawn.raster, [x - m, y - m, w + m * 2.0, h + m * 2.0], FULL, source.opacity * pose.opacity)]
    }
}

// ---------- Fuente «Chat» ----------

struct Row {
    message: ChatMessage,
    image: Option<Arc<Bitmap>>,
}

/// Mensajes preparados en el hilo de tarjetas. De arriba abajo (o de izquierda
/// a derecha en la cinta), la imagen lleva los que se van, los que se quedan y
/// los que entran.
struct Column {
    style: ChatFeed,
    size: (u32, u32),
    image: Option<Bitmap>,
    /// Alto (o ancho) de los que se van y de los que entran, con su separación.
    leaving: f32,
    entering: f32,
    /// Claves de los mensajes que quedan a la vista.
    keys: Vec<u64>,
    sample: bool,
    english: bool,
    rows: Vec<Row>,
}

impl Column {
    /// ¿Se ha borrado alguno de los mensajes que enseña?
    fn lost(&self, messages: &[ChatMessage]) -> bool {
        !self.sample
            && self.rows.iter().map(|row| &row.message).filter(|shown| self.keys.contains(&shown.content.key)).any(|shown| {
                let mut keys = messages.iter().filter(|m| m.platform == shown.platform).map(|m| m.content.key);
                keys.next().is_none_or(|oldest| oldest < shown.content.key && keys.all(|key| key != shown.content.key))
            })
    }
}

/// El fondo del panel que se está dibujando: para qué estilo y tamaño.
type PanelJob = (ChatFeed, (u32, u32), Receiver<Option<Bitmap>>);

pub struct Feed {
    style: ChatFeed,
    size: (u32, u32),
    /// Los mensajes que se vieron la última vez.
    messages: Arc<Vec<ChatMessage>>,
    live: bool,
    stale: bool,
    urgent: bool,
    job: Option<Receiver<Column>>,
    column: Option<Column>,
    image: Option<Raster>,
    since: Instant,
    panel: Option<(ChatFeed, (u32, u32), Raster)>,
    panel_job: Option<PanelJob>,
}

impl Feed {
    fn new(style: &ChatFeed) -> Self {
        Self {
            style: style.clone(),
            size: (0, 0),
            messages: Arc::default(),
            live: false,
            stale: true,
            urgent: false,
            job: None,
            column: None,
            image: None,
            since: Instant::now(),
            panel: None,
            panel_job: None,
        }
    }

    /// Cuánto han entrado los mensajes nuevos: de 0 a 1, frenando al final.
    fn entrance(&self) -> f32 {
        if self.column.as_ref().is_none_or(|c| c.entering <= 0.0) {
            return 1.0;
        }
        let t = (self.since.elapsed().as_secs_f32() / SLIDE.as_secs_f32()).min(1.0);
        1.0 - (1.0 - t).powi(3)
    }

    /// Recoge la columna que se estuviera preparando y pide otra si hace falta.
    fn update(&mut self, frame: &Frame<'_>) {
        let changed = frame.live != self.live || !Arc::ptr_eq(&frame.overlay.messages, &self.messages);
        if changed {
            self.messages = frame.overlay.messages.clone();
            self.live = frame.live;
        }
        self.stale |= changed;
        let mut arrived = false;
        match self.job.as_ref().map(Receiver::try_recv) {
            Some(Ok(mut column)) => {
                self.image = column.image.take().and_then(|bitmap| Raster::upload(frame.device, &bitmap));
                self.column = Some(column);
                self.job = None;
                self.since = Instant::now();
                arrived = true;
            }
            Some(Err(TryRecvError::Disconnected)) => self.job = None,
            Some(Err(TryRecvError::Empty)) | None => {}
        }
        let column = self.column.as_ref();
        self.urgent |= self.stale && (changed || arrived) && column.is_some_and(|c| c.lost(&self.messages));
        // Al cambiar el idioma, los de ejemplo se rehacen aunque no llegue nada.
        self.urgent |= self.job.is_none() && column.is_some_and(|c| c.sample && c.english != is_english());
        let pause = column.map_or(Duration::ZERO, |c| {
            let span = if c.style.layout == ChatLayout::Ticker { c.size.0 } else { c.size.1 };
            STEP + READ.mul_f32((c.entering / span.max(1) as f32).min(1.0))
        });
        let moving = self.entrance() < 1.0;
        let due = self.urgent || (self.stale && self.since.elapsed() >= pause);
        if due && self.job.is_none() && !moving && self.size.0 > 0 && self.size.1 > 0 {
            (self.stale, self.urgent) = (false, false);
            self.prepare();
        }
    }

    fn prepare(&mut self) {
        let (style, size, messages, live) = (self.style.clone(), self.size, self.messages.clone(), self.live);
        let (mut shown, mut rows) = (None, Vec::new());
        if let Some(column) = &mut self.column
            && column.style == style
            && column.size.0 == size.0
        {
            shown = Some((column.keys.clone(), column.sample));
            rows = std::mem::take(&mut column.rows);
        }
        self.job = Some(spawn(move || build(style, size, &messages, live, shown, rows)));
    }

    fn layers(&mut self, source: &Source, style: &ChatFeed, frame: &Frame<'_>) -> Vec<DrawLayer> {
        let mut layers = Vec::new();
        // En píxeles enteros: el texto se ve tan nítido como se pintó.
        let (mut x, mut y) = (source.x.round(), source.y.round());
        let (mut w, mut h) = (source.w.round(), source.h.round());
        if style.background == ChatBackground::Panel {
            let size = (w.clamp(1.0, 8000.0) as u32, h.clamp(1.0, 8000.0) as u32);
            if let Some((job_style, job_size, rx)) = &self.panel_job
                && let Ok(bitmap) = rx.try_recv()
            {
                if let Some(raster) = bitmap.and_then(|b| Raster::upload(frame.device, &b)) {
                    self.panel = Some((job_style.clone(), *job_size, raster));
                }
                self.panel_job = None;
            }
            let ready = self.panel.as_ref().is_some_and(|(s, z, _)| s == style && *z == size);
            if !ready && self.panel_job.is_none() {
                let card_style = style.clone();
                self.panel_job = Some((style.clone(), size, spawn(move || render(Some(cards::panel_card(&card_style, size))))));
            }
            if let Some((_, (pw, ph), raster)) = &self.panel {
                layers.push(layer(raster, [x, y, *pw as f32, *ph as f32], FULL, source.opacity));
            }
            let pad = (style.size * 0.6).round();
            (x, y, w, h) = (x + pad, y + pad, w - pad * 2.0, h - pad * 2.0);
        } else {
            self.panel = None;
        }
        let size = (w.clamp(0.0, 8000.0) as u32, h.clamp(0.0, 8000.0) as u32);
        if self.size != size || self.style != *style {
            self.size = size;
            self.style = style.clone();
            self.urgent = true;
        }
        self.update(frame);
        let entered = self.entrance();
        let (Some(column), Some(image)) = (&self.column, &self.image) else { return layers };
        if frame.live && column.sample {
            return layers;
        }
        let (iw, ih) = image.size;
        let opacity = source.opacity;
        if style.layout == ChatLayout::Ticker {
            // Igual que la columna, pero de lado: los nuevos entran por la derecha.
            let right = x + w;
            let left = right - iw + column.entering * (1.0 - entered);
            let stay = iw - column.entering;
            let top = (y + (h - ih) / 2.0).round();
            let (from_y, to_y) = ((y - top).max(0.0), (y + h - top).min(ih));
            let parts = if entered < 1.0 {
                [(0.0, column.leaving, 1.0 - entered), (column.leaving, stay, 1.0), (stay, iw, entered)]
            } else {
                [(column.leaving, iw, 1.0), (0.0, 0.0, 0.0), (0.0, 0.0, 0.0)]
            };
            for (from, to, alpha) in parts {
                let (from, to) = (from.max(x - left), to.min(right - left));
                if to <= from || to_y <= from_y {
                    continue;
                }
                let crop = [from / iw, from_y / ih, (to - from) / iw, (to_y - from_y) / ih];
                layers.push(layer(image, [left + from, top + from_y, to - from, to_y - from_y], crop, opacity * alpha));
            }
            return layers;
        }
        let bottom = y + h;
        let top = bottom - ih + column.entering * (1.0 - entered);
        let stay = ih - column.entering;
        // Cada tramo de la imagen con su opacidad.
        let parts = if entered < 1.0 {
            [(0.0, column.leaving, 1.0 - entered), (column.leaving, stay, 1.0), (stay, ih, entered)]
        } else {
            [(column.leaving, ih, 1.0), (0.0, 0.0, 0.0), (0.0, 0.0, 0.0)]
        };
        for (from, to, alpha) in parts {
            // Nada sale de su caja.
            let (from, to) = (from.max(y - top), to.min(bottom - top));
            if to <= from {
                continue;
            }
            layers.push(layer(image, [x, top + from, iw, to - from], [0.0, from / ih, 1.0, (to - from) / ih], opacity * alpha));
        }
        layers
    }
}

/// Junta los últimos mensajes que caben en `size`. `shown` son las claves de la
/// columna anterior (y si eran de ejemplo); sin ella, aparecen sin animación.
fn build(style: ChatFeed, size: (u32, u32), messages: &[ChatMessage], live: bool, shown: Option<(Vec<u64>, bool)>, mut cache: Vec<Row>) -> Column {
    let wanted = |message: &&ChatMessage| style.platforms.includes(message.platform);
    let sample = !live && !messages.iter().any(|m| wanted(&m));
    let english = is_english();
    let samples;
    let messages = if sample {
        samples = cards::sample_messages();
        samples.as_slice()
    } else {
        messages
    };
    let shown = shown.filter(|(_, was_sample)| *was_sample == sample).map(|(keys, _)| keys);
    let newest = shown.as_ref().map(|keys| keys.iter().copied().max().unwrap_or(0));
    // En la cinta, cada mensaje cabe en tres cuartos de la fila y se cuentan anchos.
    let ticker = style.layout == ChatLayout::Ticker;
    let (width, gap) = (size.0 as usize, style.gap.max(0.0).round() as usize);
    let (card_width, limit) = if ticker { ((width as f32 * 0.75).max(1.0), width) } else { (width as f32, size.1 as usize) };

    // Del más nuevo al más antiguo: los que caben y, si entra alguno, los que se van.
    let (mut column, mut rows, mut keys) = (Vec::new(), Vec::new(), Vec::new());
    let (mut length, mut entering, mut leaving) = (0, 0, 0);
    let mut full = false;
    for message in messages.iter().rev().filter(wanted) {
        let key = message.content.key;
        let was_shown = shown.as_ref().is_some_and(|keys| keys.contains(&key));
        if full && !was_shown {
            continue;
        }
        let row = match cache.iter().position(|row| row.message == *message) {
            Some(i) => cache.swap_remove(i),
            None => {
                let image = render(cards::message_card(message, &style, card_width)).map(Arc::new);
                Row { message: message.clone(), image }
            }
        };
        if let Some(image) = row.image.clone() {
            let span = if ticker { image.width } else { image.height } as usize;
            let span = span.min(limit);
            full |= !keys.is_empty() && length + span > limit;
            if !full {
                length += span + gap;
                entering += if newest.is_some_and(|newest| key > newest) { span + gap } else { 0 };
                keys.push(key);
                column.push((image, span));
            } else if was_shown && entering > 0 {
                leaving += span + gap;
                column.push((image, span));
            }
        }
        rows.push(row);
        if full && entering == 0 {
            break;
        }
    }
    let image = if ticker { strip(&column, length + leaving, gap) } else { stack(&column, width, length + leaving, gap) };
    Column { style, size, image, leaving: leaving as f32, entering: entering as f32, keys, sample, english, rows }
}

/// Una imagen con las de `rows`, la primera abajo del todo.
fn stack(rows: &[(Arc<Bitmap>, usize)], width: usize, height: usize, gap: usize) -> Option<Bitmap> {
    if width == 0 || height == 0 || height > 16_000 {
        return None;
    }
    let stride = width * 4;
    let mut bgra = vec![0u8; stride * height];
    let mut bottom = height;
    for (image, h) in rows {
        let top = bottom.checked_sub(*h)?;
        let image_stride = image.width as usize * 4;
        let len = image_stride.min(stride);
        for y in 0..*h {
            let row = image.bgra.get(y * image_stride..y * image_stride + len)?;
            let start = (top + y) * stride;
            bgra.get_mut(start..start + len)?.copy_from_slice(row);
        }
        bottom = top.saturating_sub(gap);
    }
    Some(Bitmap { width: width as u32, height: height as u32, bgra })
}

/// Una imagen con las de `items` en fila, la primera a la derecha del todo y
/// todas centradas en vertical. `items` lleva el ancho de cada una.
fn strip(items: &[(Arc<Bitmap>, usize)], width: usize, gap: usize) -> Option<Bitmap> {
    let height = items.iter().map(|(image, _)| image.height as usize).max()?;
    if width == 0 || height == 0 || width > 16_000 {
        return None;
    }
    let stride = width * 4;
    let mut bgra = vec![0u8; stride * height];
    let mut right = width;
    for (image, w) in items {
        let left = right.checked_sub(*w)?;
        let top = (height - image.height as usize) / 2;
        let image_stride = image.width as usize * 4;
        for y in 0..image.height as usize {
            let row = image.bgra.get(y * image_stride..y * image_stride + w * 4)?;
            let start = (top + y) * stride + left * 4;
            bgra.get_mut(start..start + row.len())?.copy_from_slice(row);
        }
        right = left.saturating_sub(gap);
    }
    Some(Bitmap { width: width as u32, height: height as u32, bgra })
}

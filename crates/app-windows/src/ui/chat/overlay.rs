//! Lo que el chat pasa a las fuentes del directo, como en macOS:
//!
//! - Los últimos mensajes de cada plataforma, para las fuentes «Chat».
//! - El mensaje que eliges en el panel (botón al pasar por encima), para las
//!   fuentes «Chat individual», con la foto de su autor.
//! - Las suscripciones y los regalos de Twitch, en cola y de uno en uno el
//!   tiempo que diga la fuente «Alertas de Twitch».
//! - Los espectadores, sumando Twitch y YouTube.

use super::*;
use crate::config::{ChatHighlight, ChatMessage, TwitchAlert, TwitchAlertEvent, TwitchAlertStyle};

/// Mensajes por plataforma que reciben las fuentes «Chat».
const FEED_LINES: usize = 50;
/// Más alertas en cola no tiene sentido: con un aluvión, las últimas se pierden.
const MAX_QUEUED: usize = 30;
/// Cada cuánto se preguntan a Twitch los espectadores.
const VIEWERS_EVERY: Duration = Duration::from_secs(30);

/// Qué alerta merece un aviso de Twitch, si alguna.
pub fn alert_event(kind: NoticeKind) -> Option<TwitchAlertEvent> {
    match kind {
        NoticeKind::Subscription { renewal: false } => Some(TwitchAlertEvent::Subscription),
        NoticeKind::Subscription { renewal: true } => Some(TwitchAlertEvent::Resubscription),
        NoticeKind::Gift { bundled: false } => Some(TwitchAlertEvent::Gift),
        _ => None,
    }
}

/// Alerta pendiente o a la vista, con lo necesario para completar sus imágenes.
#[derive(Clone)]
struct Queued {
    alert: TwitchAlert,
    /// `Message::author`, para su foto.
    author: String,
    emotes: Vec<(Range<usize>, String)>,
}

#[derive(Default)]
pub struct AlertQueue {
    pending: VecDeque<Queued>,
    current: Option<Queued>,
    next_key: u64,
    /// Quita la que se ve al cumplir su tiempo.
    timer: Option<Task<()>>,
}

/// Un color de la interfaz como 0xRRGGBB.
fn rgb_of(color: Hsla) -> u32 {
    let c = color.to_rgb();
    let channel = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    channel(c.r) << 16 | channel(c.g) << 8 | channel(c.b)
}

impl Chat {
    // ---------- Fuentes «Chat» ----------

    /// Pasa a las fuentes «Chat» los últimos mensajes de cada plataforma.
    pub(super) fn update_feeds(&self, cx: &mut Context<Self>) {
        let mut left = [(Platform::Twitch, FEED_LINES), (Platform::YouTube, FEED_LINES)];
        let mut messages = Vec::new();
        for line in self.lines.iter().rev().filter(|line| !line.deleted) {
            let Body::Message(message) = &line.body else { continue };
            let Some((_, left)) = left.iter_mut().find(|(p, left)| *p == line.platform && *left > 0) else { continue };
            if !message.name.is_empty() && (message.paid.is_some() || !message.text.trim().is_empty()) {
                *left -= 1;
                messages.push(ChatMessage { platform: line.platform, content: self.highlight(line.key, message) });
            }
        }
        messages.reverse();
        cx.emit(ChatNotice::Feed(Arc::new(messages)));
    }

    /// Se han borrado mensajes: dejan de verse también en el directo.
    pub(super) fn deleted(&mut self, cx: &mut Context<Self>) {
        let gone = self.on_stream.is_some_and(|key| self.lines.iter().any(|l| l.key == key && l.deleted));
        if gone {
            self.hide_on_stream(cx);
        }
        self.update_feeds(cx);
    }

    /// Ha llegado la imagen de un emote: se vuelve a pasar lo que la use.
    pub(super) fn picture_arrived(&mut self, url: &str, cx: &mut Context<Self>) {
        let uses = |emotes: &[(Range<usize>, String)]| emotes.iter().any(|(_, u)| u == url);
        if self.on_stream_copy.as_ref().is_some_and(|(_, m)| uses(&m.emotes)) {
            self.update_on_stream(cx);
        }
        if self.alerts.current.as_ref().is_some_and(|q| uses(&q.emotes)) {
            self.send_alert(cx);
        }
        let in_feed = self.lines.iter().rev().take(FEED_LINES * 2).any(|l| matches!(&l.body, Body::Message(m) if uses(&m.emotes)));
        if in_feed {
            self.update_feeds(cx);
        }
    }

    /// Los emotes con su archivo: los que no han llegado dejan el hueco; los
    /// que fallaron se quedan como texto.
    fn emote_files(&self, emotes: &[(Range<usize>, String)]) -> Vec<(Range<usize>, Arc<[u8]>)> {
        emotes
            .iter()
            .filter_map(|(range, url)| match self.pictures.get(url)? {
                Picture::Ready(_, file) => Some((range.clone(), file.clone())),
                Picture::Loading => Some((range.clone(), Arc::default())),
                Picture::Failed => None,
            })
            .collect()
    }

    /// El mensaje tal como se pinta en el directo.
    fn highlight(&self, key: u64, message: &Message) -> ChatHighlight {
        let paid = message.paid.as_ref();
        ChatHighlight {
            key,
            name: paid.map_or_else(|| message.name.clone(), |paid| format!("{} · {}", message.name, paid.amount)),
            color: paid.map_or_else(|| rgb_of(message.color), |paid| paid.color),
            background: paid.map(|paid| paid.background),
            text: message.text.clone(),
            avatar: self.avatars.get(&message.author).cloned(),
            emotes: self.emote_files(&message.emotes),
        }
    }

    // ---------- Mensaje en el directo ----------

    /// Muestra el mensaje en el directo, o lo quita si ya estaba.
    pub fn toggle_on_stream(&mut self, key: u64, cx: &mut Context<Self>) {
        if self.on_stream == Some(key) {
            self.hide_on_stream(cx);
            return;
        }
        let Some(line) = self.lines.iter().find(|l| l.key == key && !l.deleted) else { return };
        let Body::Message(message) = &line.body else { return };
        let (platform, message) = (line.platform, message.clone());
        self.load_avatar(platform, &message, cx);
        self.on_stream = Some(key);
        self.on_stream_copy = Some((platform, message));
        self.update_on_stream(cx);
        cx.notify();
    }

    pub fn hide_on_stream(&mut self, cx: &mut Context<Self>) {
        self.on_stream = None;
        self.on_stream_copy = None;
        cx.emit(ChatNotice::Highlight(None));
        cx.notify();
    }

    fn update_on_stream(&mut self, cx: &mut Context<Self>) {
        let (Some(key), Some((_, message))) = (self.on_stream, &self.on_stream_copy) else { return };
        let highlight = self.highlight(key, message);
        cx.emit(ChatNotice::Highlight(Some(Arc::new(highlight))));
    }

    /// Pide la foto del autor (la de YouTube viene en el mensaje; la de Twitch, de su API).
    fn load_avatar(&mut self, platform: Platform, message: &Message, cx: &mut Context<Self>) {
        let author = message.author.clone();
        if author.is_empty() || self.avatars.contains_key(&author) || !self.avatars_loading.insert(author.clone()) {
            return;
        }
        let twitch = match platform {
            Platform::Twitch => self.twitch.as_ref().map(|t| t.client.clone()),
            _ => None,
        };
        let url = message.avatar.clone();
        cx.spawn(async move |this, cx| {
            let login = author.clone();
            let file = async {
                let url = match (url, twitch) {
                    (Some(url), _) => url,
                    (None, Some(client)) => crate::ui::blocking(move || client.avatar(&login)).await?,
                    (None, None) => anyhow::bail!("sin foto"),
                };
                download_image(url).await
            };
            let file = file.await;
            this.update(cx, |this, cx| {
                this.avatars_loading.remove(&author);
                match file {
                    Ok(file) => {
                        this.avatars.insert(author.clone(), file.into());
                        if this.on_stream_copy.as_ref().is_some_and(|(_, m)| m.author == author) {
                            this.update_on_stream(cx);
                        }
                        if this.alerts.current.as_ref().is_some_and(|q| q.author == author) {
                            this.send_alert(cx);
                        }
                    }
                    Err(e) => log::warn!("Foto del autor: {e:#}"),
                }
            })
            .ok();
        })
        .detach();
    }

    // ---------- Alertas de Twitch ----------

    /// Las fuentes «Alertas de Twitch» de la escena activa.
    pub fn set_alert_styles(&mut self, styles: Vec<TwitchAlertStyle>) {
        self.alert_styles = styles;
    }

    pub(super) fn queue_alerts(&mut self, alerts: Vec<(TwitchAlertEvent, Message)>, cx: &mut Context<Self>) {
        for (event, message) in alerts {
            if !self.alert_styles.iter().any(|style| style.shows(event)) {
                continue;
            }
            if self.alerts.pending.len() >= MAX_QUEUED {
                break;
            }
            let queued = self.queued(event, &message, false);
            self.load_avatar(Platform::Twitch, &message, cx);
            self.alerts.pending.push_back(queued);
        }
        if self.alerts.current.is_none() && !self.alerts.pending.is_empty() {
            self.next_alert(cx);
        }
    }

    /// Alerta de prueba (desde el editor de la fuente): se ve enseguida en el
    /// preview, pero no mientras se emite o se graba.
    pub fn test_alert(&mut self, cx: &mut Context<Self>) {
        let me = self.twitch.as_ref().map(|t| {
            let name = t.me.as_ref().map_or_else(|| t.login.clone(), |(name, _, _)| name.clone());
            (t.login.clone(), name)
        });
        let (author, name) = me.unwrap_or_else(|| (String::new(), "Super Stream".to_string()));
        let message = Message {
            id: String::new(),
            author,
            color: rgb(0xBF94FF).into(),
            name,
            text: tr(
                "¡Esto es una alerta de prueba! No sale mientras emites o grabas.",
                "This is a test alert! It doesn't show while you stream or record.",
            )
            .into(),
            action: false,
            roles: Vec::new(),
            label: Some((tr("Suscripción de nivel 1 · 12 meses", "Tier 1 subscription · 12 months").into(), 0xBF94FF)),
            paid: None,
            avatar: None,
            emotes: Vec::new(),
        };
        let queued = self.queued(TwitchAlertEvent::Resubscription, &message, true);
        self.load_avatar(Platform::Twitch, &message, cx);
        self.alerts.pending.push_front(queued);
        // Una prueba no espera: sustituye a la prueba anterior (no a una de verdad).
        if self.alerts.current.as_ref().is_none_or(|q| q.alert.test) {
            self.next_alert(cx);
        }
    }

    /// Quita la alerta a la vista y vacía la cola (al desconectar Twitch).
    pub(super) fn clear_alerts(&mut self, cx: &mut Context<Self>) {
        self.alerts.pending.clear();
        self.alerts.timer = None;
        if self.alerts.current.take().is_some() {
            cx.emit(ChatNotice::Alert(None));
        }
    }

    fn queued(&mut self, event: TwitchAlertEvent, message: &Message, test: bool) -> Queued {
        self.alerts.next_key += 1;
        Queued {
            alert: TwitchAlert {
                key: self.alerts.next_key,
                event,
                name: message.name.clone(),
                color: rgb_of(message.color),
                title: message.label.as_ref().map(|(text, _)| text.clone()).unwrap_or_default(),
                text: message.text.trim().to_string(),
                avatar: None,
                emotes: Vec::new(),
                test,
            },
            author: message.author.clone(),
            emotes: message.emotes.clone(),
        }
    }

    /// Pasa la alerta a la vista con las imágenes que ya han llegado.
    fn send_alert(&mut self, cx: &mut Context<Self>) {
        let alert = self.alerts.current.as_ref().map(|q| {
            Arc::new(TwitchAlert { avatar: self.avatars.get(&q.author).cloned(), emotes: self.emote_files(&q.emotes), ..q.alert.clone() })
        });
        cx.emit(ChatNotice::Alert(alert));
    }

    /// Pasa a la siguiente alerta de la cola, o quita la que se ve si no quedan.
    fn next_alert(&mut self, cx: &mut Context<Self>) {
        self.alerts.current = self.alerts.pending.pop_front();
        self.send_alert(cx);
        self.alerts.timer = self.alerts.current.as_ref().map(|_| {
            let secs = self.alert_styles.first().map_or(TwitchAlertStyle::default().duration_secs, |s| s.duration_secs);
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(secs.into())).await;
                this.update(cx, |this, cx| this.next_alert(cx)).ok();
            })
        });
    }

    // ---------- Espectadores ----------

    /// Pregunta a Twitch los espectadores mientras esté conectado.
    pub(super) fn watch_viewers(&self, session: u64, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                let request = this.update(cx, |this, _| {
                    let twitch = this.twitch.as_ref().filter(|_| this.twitch_session == session)?;
                    Some((twitch.client.clone(), twitch.user_id.clone()))
                });
                let Ok(Some((client, user_id))) = request else { break };
                let viewers = crate::ui::blocking(move || client.viewers(&user_id)).await;
                let alive = this
                    .update(cx, |this, cx| {
                        if this.twitch_session != session {
                            return false;
                        }
                        match viewers {
                            Ok(viewers) => this.twitch_viewers = viewers,
                            Err(e) => log::debug!("Espectadores de Twitch: {e:#}"),
                        }
                        this.send_viewers(cx);
                        true
                    })
                    .unwrap_or(false);
                if !alive {
                    break;
                }
                cx.background_executor().timer(VIEWERS_EVERY).await;
            }
        })
        .detach();
    }

    pub(super) fn send_viewers(&self, cx: &mut Context<Self>) {
        let youtube = self.youtube.as_ref().and_then(|y| y.viewers).unwrap_or(0);
        cx.emit(ChatNotice::Viewers(self.twitch_viewers.unwrap_or(0) + youtube));
    }
}

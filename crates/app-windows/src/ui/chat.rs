//! Chat combinado de Twitch y YouTube en Windows: el panel de la derecha.
//!
//! Las conexiones son las del núcleo (IRC de Twitch y sondeo de YouTube, cada
//! una en su hilo); aquí se juntan los mensajes, se pintan y se escribe a una
//! plataforma o a las dos. También lleva el bot: oye lo que llega y escribe
//! lo que decide `superstream_core::bot` con tu cuenta.

use super::{icon, palette};
use crate::config::{BotSettings, Platform, StreamEvent, StreamEventInfo};
use crate::i18n::tr;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::message_scroller::{MessageScroller, MessageScrollerState};
use gpui_kit::component::{ActiveTheme as _, IconName, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};
use superstream_core::bot::{self, Bot, Incoming};
use superstream_core::twitch::api as tw;
use superstream_core::twitch::chat::{self as tw_chat, ChatEvent, ChatStatus, NoticeKind};
use superstream_core::twitch::commands::{self, Command};
use superstream_core::youtube::api as yt;
use superstream_core::youtube::chat::{self as yt_chat, Alert};

/// Mensajes que se conservan (los más antiguos se descartan).
const MAX_LINES: usize = 500;
/// Eventos que se pintan de una vez (los lectores esperan si la interfaz se retrasa).
const BATCH: usize = 64;
/// Cada cuánto se miran los seguidores nuevos (Twitch no los anuncia en el chat).
const FOLLOWS_EVERY: Duration = Duration::from_secs(5);

/// Avisos del chat a la ventana principal.
#[derive(Clone, Debug)]
pub enum ChatNotice {
    /// La sesión de esa plataforma ya no vale: hay que volver a conectar.
    Expired(Platform),
    /// Se ha cambiado «Mostrar la hora».
    Times(bool),
    /// Abrir la ventana del bot.
    OpenBot,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Role {
    Broadcaster,
    Moderator,
    Vip,
    Subscriber,
    Member,
    Verified,
}

impl Role {
    fn tag(self) -> (&'static str, u32) {
        match self {
            Role::Broadcaster => (tr("Directo", "Host"), 0xE91916),
            Role::Moderator => ("Mod", 0x00AD03),
            Role::Vip => ("VIP", 0xE005B9),
            Role::Subscriber => ("Sub", 0x9146FF),
            Role::Member => (tr("Miembro", "Member"), 0x2BA640),
            Role::Verified => ("✓", 0x8291AD),
        }
    }
}

struct Message {
    id: String,
    /// Login en Twitch, id de canal en YouTube: para borrar sus mensajes.
    author: String,
    name: String,
    color: Hsla,
    text: String,
    /// `/me`: el texto va en el color del autor.
    action: bool,
    roles: Vec<Role>,
    /// Cabecera de suscripción, raid, anuncio… y su color.
    label: Option<(String, u32)>,
    /// Super Chat: importe ya formateado.
    paid: Option<String>,
}

enum Body {
    Message(Message),
    Notice(String),
    Error(String),
}

struct Line {
    platform: Platform,
    time: SharedString,
    body: Body,
    deleted: bool,
}

struct TwitchChat {
    handle: tw_chat::ChatHandle,
    status: ChatStatus,
    login: String,
    user_id: String,
    client: Arc<tw::Client>,
    follows: tw::NewFollowers,
    /// Nombre, color e insignias propias (Twitch no devuelve lo que enviamos).
    me: Option<Me>,
}

/// Nombre, color e insignias con los que se pinta lo que enviamos.
type Me = (String, Option<u32>, Vec<(String, String)>);

struct YouTubeChat {
    handle: yt_chat::ChatHandle,
    status: yt_chat::Status,
    viewers: Option<u64>,
}

pub struct Chat {
    lines: VecDeque<Line>,
    scroller: Entity<MessageScrollerState>,
    input: Entity<InputState>,
    twitch: Option<TwitchChat>,
    youtube: Option<YouTubeChat>,
    /// Cambia con cada conexión: lo que llegue de una anterior se descarta.
    twitch_session: u64,
    youtube_session: u64,
    /// A dónde va lo que escribes.
    to_twitch: bool,
    to_youtube: bool,
    times: bool,
    bot: Bot,
    bot_settings: BotSettings,
    /// Emitiendo: los mensajes automáticos pueden esperar al directo.
    live: bool,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ChatNotice> for Chat {}

impl Chat {
    pub fn new(times: bool, bot_settings: BotSettings, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(tr("Escribe en el chat…", "Write in the chat…")));
        let subscription = cx.subscribe_in(&input, window, |this: &mut Self, _, ev: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                this.send(window, cx);
            }
        });
        // Los mensajes automáticos del bot, una vez por segundo.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update(cx, |this, cx| this.bot_tick(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        Self {
            lines: VecDeque::new(),
            scroller: cx.new(|cx| MessageScrollerState::new(0, cx)),
            input,
            twitch: None,
            youtube: None,
            twitch_session: 0,
            youtube_session: 0,
            to_twitch: true,
            to_youtube: true,
            times,
            bot: Bot::default(),
            bot_settings,
            live: false,
            _subscriptions: vec![subscription],
        }
    }

    pub fn has_connections(&self) -> bool {
        self.twitch.is_some() || self.youtube.is_some()
    }

    // ---------- Conexiones ----------

    pub fn connect_twitch(&mut self, client: Arc<tw::Client>, login: String, user_id: String, cx: &mut Context<Self>) {
        self.twitch_session += 1;
        let session = self.twitch_session;
        let (tx, rx) = async_channel::bounded(MAX_LINES);
        let handle = tw_chat::connect(client.clone(), login.clone(), tx);
        self.twitch = Some(TwitchChat {
            handle,
            status: ChatStatus::Connecting,
            login,
            user_id,
            client,
            follows: tw::NewFollowers::default(),
            me: None,
        });
        self.watch_follows(session, cx);
        cx.spawn(async move |this, cx| {
            while let Ok(first) = rx.recv().await {
                let mut batch = vec![first];
                while batch.len() < BATCH
                    && let Ok(event) = rx.try_recv()
                {
                    batch.push(event);
                }
                let alive = this.update(cx, |this, cx| this.on_twitch(session, batch, cx)).unwrap_or(false);
                if !alive {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    pub fn connect_youtube(&mut self, client: Arc<yt::Client>, cx: &mut Context<Self>) {
        self.youtube_session += 1;
        let session = self.youtube_session;
        let (tx, rx) = async_channel::bounded(MAX_LINES);
        let handle = yt_chat::connect(client, tx);
        self.youtube = Some(YouTubeChat { handle, status: yt_chat::Status::Waiting, viewers: None });
        cx.spawn(async move |this, cx| {
            while let Ok(first) = rx.recv().await {
                let mut batch = vec![first];
                while batch.len() < BATCH
                    && let Ok(event) = rx.try_recv()
                {
                    batch.push(event);
                }
                let alive = this.update(cx, |this, cx| this.on_youtube(session, batch, cx)).unwrap_or(false);
                if !alive {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    /// Cierra el chat de esa plataforma (al desconectar la cuenta).
    pub fn disconnect(&mut self, platform: Platform, cx: &mut Context<Self>) {
        match platform {
            Platform::Twitch => {
                self.twitch_session += 1;
                self.twitch = None;
            }
            Platform::YouTube => {
                self.youtube_session += 1;
                self.youtube = None;
            }
            _ => {}
        }
        cx.notify();
    }

    /// Seguidores nuevos para el bot: se pregunta a la API mientras haya que darles las gracias.
    fn watch_follows(&self, session: u64, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let mut warned = false;
            loop {
                cx.background_executor().timer(FOLLOWS_EVERY).await;
                let request = this.update(cx, |this, _| {
                    let twitch = this.twitch.as_ref().filter(|_| this.twitch_session == session)?;
                    let wanted = this.bot_settings.twitch && this.bot_settings.replies_to(StreamEvent::Follow);
                    Some(wanted.then(|| (twitch.client.clone(), twitch.user_id.clone())))
                });
                let Ok(Some(request)) = request else { break };
                let Some((client, user_id)) = request else { continue };
                let followers = match crate::ui::blocking(move || client.recent_followers(&user_id)).await {
                    Ok(followers) => followers,
                    Err(e) => {
                        if !std::mem::replace(&mut warned, true) {
                            log::warn!("Twitch: no se pudieron leer los seguidores: {e:#}");
                        }
                        continue;
                    }
                };
                let alive = this
                    .update(cx, |this, cx| {
                        if this.twitch_session != session {
                            return false;
                        }
                        let Some(twitch) = this.twitch.as_mut() else { return false };
                        let events: Vec<StreamEventInfo> = twitch
                            .follows
                            .update(&followers)
                            .into_iter()
                            .map(|f| StreamEventInfo {
                                event: StreamEvent::Follow,
                                user: if f.user_name.is_empty() { f.user_login } else { f.user_name },
                                amount: 1,
                                message: String::new(),
                            })
                            .collect();
                        this.bot_heard(Platform::Twitch, Vec::new(), events, cx);
                        true
                    })
                    .unwrap_or(false);
                if !alive {
                    break;
                }
            }
        })
        .detach();
    }

    /// Acaba de empezar una emisión: YouTube busca el directo ya.
    pub fn stream_started(&self) {
        if let Some(youtube) = &self.youtube {
            youtube.handle.look_now();
        }
    }

    fn on_twitch(&mut self, session: u64, events: Vec<ChatEvent>, cx: &mut Context<Self>) -> bool {
        if session != self.twitch_session || self.twitch.is_none() {
            return false;
        }
        let mut lines = Vec::new();
        let mut changed = false;
        let (mut heard, mut stream_events) = (Vec::new(), Vec::new());
        for event in events {
            match event {
                ChatEvent::Status(status) => {
                    let twitch = self.twitch.as_mut().expect("comprobado arriba");
                    if status == ChatStatus::Connected && twitch.status != ChatStatus::Connected {
                        lines.push(Body::Notice(trf!("Conectado al chat de #{}", "Connected to #{}'s chat", twitch.login)));
                    }
                    twitch.status = status;
                }
                ChatEvent::Message(message) => {
                    if message.notice.is_some() {
                        stream_events.extend(twitch_event(&message));
                    } else {
                        heard.push(Incoming {
                            platform: Platform::Twitch,
                            user: if message.display_name.is_empty() { message.login.clone() } else { message.display_name.clone() },
                            text: message.text.clone(),
                            moderator: message.badges.iter().any(|(set, _)| set == "broadcaster" || set == "moderator"),
                        });
                    }
                    lines.push(Body::Message(from_twitch(message)))
                }
                ChatEvent::Notice(text) => lines.push(Body::Notice(text)),
                ChatEvent::Clear(Some(login)) => changed |= self.delete(Platform::Twitch, |m| m.author == login),
                ChatEvent::Clear(None) => {
                    changed |= self.delete(Platform::Twitch, |_| true);
                    lines.push(Body::Notice(tr("Un moderador ha vaciado el chat de Twitch", "A moderator cleared the Twitch chat").into()));
                }
                ChatEvent::Delete(id) => changed |= self.delete(Platform::Twitch, |m| m.id == id),
                ChatEvent::Me { display_name, color, badges } => {
                    if let Some(twitch) = self.twitch.as_mut() {
                        twitch.me = Some((display_name, color, badges));
                    }
                }
                ChatEvent::Expired => {
                    self.twitch = None;
                    self.twitch_session += 1;
                    lines.push(Body::Error(tr("La sesión de Twitch ha caducado: vuelve a conectarla en «Cuentas».", "Your Twitch session expired: reconnect it in “Accounts”.").into()));
                    cx.emit(ChatNotice::Expired(Platform::Twitch));
                    break;
                }
            }
        }
        if changed {
            self.scroller.update(cx, |s, cx| s.remeasure(cx));
        }
        self.push(Platform::Twitch, lines, cx);
        self.bot_heard(Platform::Twitch, heard, stream_events, cx);
        cx.notify();
        self.twitch.is_some()
    }

    fn on_youtube(&mut self, session: u64, events: Vec<yt_chat::Event>, cx: &mut Context<Self>) -> bool {
        if session != self.youtube_session || self.youtube.is_none() {
            return false;
        }
        let mut lines = Vec::new();
        let mut changed = false;
        let (mut heard, mut stream_events) = (Vec::new(), Vec::new());
        for event in events {
            match event {
                yt_chat::Event::Status(status) => {
                    let youtube = self.youtube.as_mut().expect("comprobado arriba");
                    if let yt_chat::Status::Live { title } = &status
                        && !matches!(youtube.status, yt_chat::Status::Live { .. })
                    {
                        lines.push(Body::Notice(trf!("Leyendo el chat de YouTube: {title}", "Reading the YouTube chat: {title}")));
                    }
                    if let yt_chat::Status::Error(e) = &status
                        && youtube.status != status
                    {
                        lines.push(Body::Error(format!("YouTube: {e}")));
                    }
                    youtube.status = status;
                }
                yt_chat::Event::Message(message) => {
                    if let Some((alert, amount)) = message.alert {
                        stream_events.push(youtube_event(alert, &message.name, amount, &message.text));
                    } else if !message.history {
                        heard.push(Incoming {
                            platform: Platform::YouTube,
                            user: message.name.clone(),
                            text: message.text.clone(),
                            moderator: message.owner || message.moderator,
                        });
                    }
                    lines.push(Body::Message(from_youtube(message)))
                }
                yt_chat::Event::Notice(text) => lines.push(Body::Notice(text)),
                yt_chat::Event::Membership { alert, name, count, notice } => {
                    stream_events.push(youtube_event(alert, &name, count, ""));
                    lines.push(Body::Message(Message {
                        id: String::new(),
                        author: String::new(),
                        name: String::new(),
                        color: palette::accent(),
                        text: String::new(),
                        action: false,
                        roles: Vec::new(),
                        label: Some((notice, alert_color(alert))),
                        paid: None,
                    }))
                }
                yt_chat::Event::Banned(channel) => changed |= self.delete(Platform::YouTube, |m| m.author == channel),
                yt_chat::Event::SendFailed(e) => lines.push(Body::Error(format!("YouTube: {e}"))),
                yt_chat::Event::Viewers(viewers) => {
                    if let Some(youtube) = self.youtube.as_mut() {
                        youtube.viewers = viewers;
                    }
                }
                yt_chat::Event::Expired => {
                    self.youtube = None;
                    self.youtube_session += 1;
                    lines.push(Body::Error(tr("La sesión de YouTube ha caducado: vuelve a conectarla en «Cuentas».", "Your YouTube session expired: reconnect it in “Accounts”.").into()));
                    cx.emit(ChatNotice::Expired(Platform::YouTube));
                    break;
                }
            }
        }
        if changed {
            self.scroller.update(cx, |s, cx| s.remeasure(cx));
        }
        self.push(Platform::YouTube, lines, cx);
        self.bot_heard(Platform::YouTube, heard, stream_events, cx);
        cx.notify();
        self.youtube.is_some()
    }

    /// Tacha los mensajes que cumplen `matches`; dice si había alguno.
    fn delete(&mut self, platform: Platform, matches: impl Fn(&Message) -> bool) -> bool {
        let mut any = false;
        for line in self.lines.iter_mut().filter(|l| l.platform == platform && !l.deleted) {
            if let Body::Message(message) = &line.body
                && !message.author.is_empty()
                && matches(message)
            {
                line.deleted = true;
                any = true;
            }
        }
        any
    }

    fn push(&mut self, platform: Platform, bodies: Vec<Body>, cx: &mut Context<Self>) {
        if bodies.is_empty() {
            return;
        }
        let time: SharedString = chrono::Local::now().format("%H:%M").to_string().into();
        let added = bodies.len();
        self.lines.extend(bodies.into_iter().map(|body| Line { platform, time: time.clone(), body, deleted: false }));
        let prev_len = self.lines.len() - added;
        let overflow = self.lines.len().saturating_sub(MAX_LINES);
        self.lines.drain(..overflow);
        let removed_from_prev = overflow.min(prev_len);
        let net_added = self.lines.len() - (prev_len - removed_from_prev);
        self.scroller.update(cx, |s, cx| {
            if removed_from_prev > 0 {
                s.splice(0..removed_from_prev, 0, cx);
            }
            if net_added > 0 {
                s.append(net_added, cx);
            }
        });
    }

    fn clear(&mut self, cx: &mut Context<Self>) {
        self.lines.clear();
        self.scroller.update(cx, |s, cx| s.reset(0, cx));
        cx.notify();
    }

    // ---------- Escribir ----------

    fn twitch_ready(&self) -> bool {
        self.twitch.as_ref().is_some_and(|t| t.status == ChatStatus::Connected)
    }

    fn youtube_ready(&self) -> bool {
        self.youtube.as_ref().is_some_and(|y| matches!(y.status, yt_chat::Status::Live { .. }))
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().trim().to_string();
        if text.is_empty() {
            return;
        }
        let to_twitch = self.to_twitch && self.twitch_ready();
        let to_youtube = self.to_youtube && self.youtube_ready();
        if !to_twitch && !to_youtube {
            let why = if !self.has_connections() {
                tr("Conecta Twitch o YouTube en «Cuentas» para escribir.", "Connect Twitch or YouTube in “Accounts” to write.")
            } else if self.twitch.is_none() && !self.youtube_ready() {
                tr("YouTube: el chat se abre cuando hay un directo activo.", "YouTube: the chat opens when there is an active live stream.")
            } else {
                tr("El chat aún no está conectado.", "The chat is not connected yet.")
            };
            self.push(Platform::Custom, vec![Body::Error(why.into())], cx);
            cx.notify();
            return;
        }
        // Comandos de Twitch: de momento sólo /me (el resto llegará con el bot).
        let (message, action) = if text.starts_with('/') {
            match commands::parse(&text) {
                Ok(Some(Command::Me(action))) => (action, true),
                Ok(None) => (text.clone(), false),
                Ok(Some(_)) => {
                    let error = tr("Ese comando aún no funciona en Windows: sólo /me.", "That command doesn't work on Windows yet: only /me.");
                    self.push(Platform::Twitch, vec![Body::Error(error.into())], cx);
                    cx.notify();
                    return;
                }
                Err(e) => {
                    self.push(Platform::Twitch, vec![Body::Error(e)], cx);
                    cx.notify();
                    return;
                }
            }
        } else {
            (text.clone(), false)
        };
        if to_twitch && self.write_twitch(&message, action, cx) && !action {
            // Tus propios comandos («!discord») también los contesta el bot.
            let user = self.twitch.as_ref().map(|t| t.me.as_ref().map_or(t.login.clone(), |me| me.0.clone())).unwrap_or_default();
            let heard = Incoming { platform: Platform::Twitch, user, text: message.clone(), moderator: true };
            self.bot_heard(Platform::Twitch, vec![heard], Vec::new(), cx);
        }
        // YouTube lo devuelve en el siguiente sondeo y se pinta (y lo oye el bot) entonces.
        if to_youtube {
            self.write_youtube(message, cx);
        }
        self.input.update(cx, |s, cx| s.set_value("", window, cx));
        self.scroller.update(cx, |s, cx| s.scroll_to_end(cx));
        cx.notify();
    }

    /// Escribe en Twitch con tu cuenta y lo pinta (Twitch no devuelve lo que enviamos).
    fn write_twitch(&mut self, text: &str, action: bool, cx: &mut Context<Self>) -> bool {
        let Some(twitch) = &self.twitch else { return false };
        let line = if twitch.handle.send(if action { format!("/me {text}") } else { text.to_string() }) {
            let (name, color, badges) = twitch.me.clone().unwrap_or_else(|| (twitch.login.clone(), None, vec![("broadcaster".into(), "1".into())]));
            Body::Message(Message {
                id: String::new(),
                author: twitch.login.clone(),
                color: name_color(&name, color),
                name,
                text: text.to_string(),
                action,
                roles: twitch_roles(&badges),
                label: None,
                paid: None,
            })
        } else {
            Body::Error(tr("Twitch: no se pudo enviar el mensaje", "Twitch: couldn't send the message").into())
        };
        let sent = matches!(line, Body::Message(_));
        self.push(Platform::Twitch, vec![line], cx);
        sent
    }

    fn write_youtube(&mut self, text: String, cx: &mut Context<Self>) -> bool {
        let Some(youtube) = &self.youtube else { return false };
        if youtube.handle.send(text) {
            return true;
        }
        self.push(Platform::YouTube, vec![Body::Error(tr("YouTube: no se pudo enviar el mensaje", "YouTube: couldn't send the message").into())], cx);
        false
    }

    // ---------- Bot ----------

    pub fn set_bot_settings(&mut self, settings: &BotSettings) {
        self.bot_settings = settings.clone();
    }

    pub fn set_live(&mut self, live: bool) {
        self.live = live;
    }

    /// Lo que ha llegado al chat de tu canal y los eventos del directo de `platform`.
    fn bot_heard(&mut self, platform: Platform, messages: Vec<Incoming>, events: Vec<StreamEventInfo>, cx: &mut Context<Self>) {
        if !self.bot_settings.enabled {
            return;
        }
        let now = Instant::now();
        for message in &messages {
            if let Some(reply) = self.bot.message(&self.bot_settings, message, now) {
                self.bot_send(message.platform, reply, now, cx);
            }
        }
        for event in &events {
            if let Some(reply) = self.bot.event(&self.bot_settings, platform, event, now) {
                self.bot_send(platform, reply, now, cx);
            }
        }
    }

    /// Cada segundo: los mensajes automáticos, en los chats en los que se puede escribir.
    fn bot_tick(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        let Some(text) = self.bot.timers(&self.bot_settings, self.live, now) else { return };
        let targets: Vec<Platform> = [(Platform::Twitch, self.twitch_ready()), (Platform::YouTube, self.youtube_ready())]
            .into_iter()
            .filter(|(platform, open)| *open && bot::answers_on(&self.bot_settings, *platform))
            .map(|(platform, _)| platform)
            .collect();
        for platform in targets {
            let text: String = text.chars().take(bot::limit(platform)).collect();
            self.bot_send(platform, text, now, cx);
        }
    }

    fn bot_send(&mut self, platform: Platform, text: String, now: Instant, cx: &mut Context<Self>) {
        let ready = match platform {
            Platform::Twitch => self.twitch_ready(),
            Platform::YouTube => self.youtube_ready(),
            _ => false,
        };
        if !ready {
            log::info!("Bot: el chat de {platform:?} no está abierto");
            return;
        }
        self.bot.sent(platform, &text, now);
        match platform {
            Platform::Twitch => _ = self.write_twitch(&text, false, cx),
            _ => _ = self.write_youtube(text, cx),
        }
        cx.notify();
    }

    fn toggle_target(&mut self, platform: Platform, cx: &mut Context<Self>) {
        match platform {
            Platform::Twitch => self.to_twitch = !self.to_twitch,
            Platform::YouTube => self.to_youtube = !self.to_youtube,
            _ => {}
        }
        cx.notify();
    }

    // ---------- Pintar ----------

    fn header(&self, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let chip = |platform: Platform, color: Hsla, text: String| {
            h_flex()
                .gap_1()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(logo(platform, 12.))
                .child(div().size(px(6.)).rounded_full().bg(color))
                .child(text)
        };
        let twitch = self.twitch.as_ref().map(|t| {
            let (color, text) = match &t.status {
                ChatStatus::Connected => (palette::ok(), format!("#{}", t.login)),
                ChatStatus::Connecting => (palette::warn(), tr("Conectando…", "Connecting…").into()),
                ChatStatus::Disconnected(_) => (palette::live(), tr("Reconectando…", "Reconnecting…").into()),
            };
            chip(Platform::Twitch, color, text)
        });
        let youtube = self.youtube.as_ref().map(|y| {
            let (color, text) = match (&y.status, y.viewers) {
                (yt_chat::Status::Live { .. }, Some(viewers)) => (palette::ok(), trf!("{viewers} viendo", "{viewers} watching")),
                (yt_chat::Status::Live { .. }, None) => (palette::ok(), tr("En directo", "Live").into()),
                (yt_chat::Status::Waiting, _) => (theme.muted_foreground, tr("Sin directo", "Not live").into()),
                (yt_chat::Status::Error(_), _) => (palette::live(), tr("Error", "Error").into()),
            };
            chip(Platform::YouTube, color, text)
        });
        let weak = cx.entity().downgrade();
        let times = self.times;
        let menu = Button::new("chat-menu").ghost().xsmall().icon(IconName::Ellipsis).dropdown_menu(move |menu, _, _| {
            let (w1, w2) = (weak.clone(), weak.clone());
            menu.item(PopupMenuItem::new(tr("Mostrar la hora", "Show the time")).checked(times).on_click(move |_, _, cx| {
                w1.update(cx, |this, cx| {
                    this.times = !this.times;
                    cx.emit(ChatNotice::Times(this.times));
                    cx.notify();
                })
                .ok();
            }))
            .item(PopupMenuItem::new(tr("Vaciar el panel", "Clear the panel")).on_click(move |_, _, cx| {
                w2.update(cx, |this, cx| this.clear(cx)).ok();
            }))
        });
        let bot_on = self.bot_settings.enabled;
        let bot = Button::new("chat-bot")
            .ghost()
            .xsmall()
            .label(if bot_on { "Bot ●" } else { "Bot" })
            .when(bot_on, |b| b.text_color(palette::ok()))
            .tooltip(tr("Bot del chat: comandos, mensajes automáticos y gracias", "Chat bot: commands, timed messages and thanks"))
            .on_click(cx.listener(|_, _, _, cx| cx.emit(ChatNotice::OpenBot)));
        h_flex()
            .flex_none()
            .h(px(28.))
            .pl_3()
            .pr_1()
            .gap_3()
            .border_b_1()
            .border_color(theme.border)
            .child(div().text_xs().font_semibold().text_color(theme.muted_foreground).child("CHAT"))
            .children(twitch)
            .children(youtube)
            .child(div().flex_1())
            .child(bot)
            .child(menu)
    }

    fn composer(&self, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let both = self.twitch.is_some() && self.youtube.is_some();
        let target = |platform: Platform, on: bool, cx: &mut Context<Self>| {
            let label = match platform {
                Platform::Twitch => tr("Enviar a Twitch", "Send to Twitch"),
                _ => tr("Enviar a YouTube", "Send to YouTube"),
            };
            div()
                .id(match platform {
                    Platform::Twitch => "chat-to-twitch",
                    _ => "chat-to-youtube",
                })
                .flex_none()
                .p_1()
                .rounded(px(4.))
                .cursor_pointer()
                .when(!on, |el| el.opacity(0.3))
                .hover(|s| s.bg(palette::row_hover()))
                .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(label).build(window, cx))
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_target(platform, cx)))
                .child(logo(platform, 14.))
        };
        h_flex()
            .flex_none()
            .gap_1()
            .p_2()
            .border_t_1()
            .border_color(theme.border)
            .when(both, |el| el.child(target(Platform::Twitch, self.to_twitch, cx)).child(target(Platform::YouTube, self.to_youtube, cx)))
            .child(div().flex_1().min_w_0().child(Input::new(&self.input).small()))
            .child(
                Button::new("chat-send")
                    .ghost()
                    .small()
                    .icon(icon("send"))
                    .tooltip(tr("Enviar (Intro)", "Send (Enter)"))
                    .on_click(cx.listener(|this, _, window, cx| this.send(window, cx))),
            )
    }
}

impl Render for Chat {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let header = self.header(cx);
        let composer = self.composer(cx);
        let theme = cx.theme();
        let weak = cx.entity().downgrade();
        let body = if self.lines.is_empty() {
            v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .p_4()
                .text_xs()
                .text_center()
                .text_color(theme.muted_foreground)
                .child(if self.has_connections() {
                    tr("Aquí aparecen los mensajes de tu chat.", "Your chat messages show up here.")
                } else {
                    tr("Conecta Twitch o YouTube en «Cuentas» para ver el chat.", "Connect Twitch or YouTube in “Accounts” to see the chat.")
                })
                .into_any_element()
        } else {
            MessageScroller::new("chat", self.scroller.clone(), move |ix, _, cx| {
                let Some(chat) = weak.upgrade() else { return div().into_any_element() };
                let chat = chat.read(cx);
                match chat.lines.get(ix) {
                    Some(line) => chat_line(line, chat.times, cx),
                    None => div().into_any_element(),
                }
            })
            .with_jump_button_label(tr("Ir a lo último", "Jump to latest"))
            .with_row_style(StyleRefinement::default().px_2().pb(px(2.)))
            .flex_1()
            .min_h_0()
            .into_any_element()
        };
        v_flex().size_full().bg(theme.background).child(header).child(div().flex_1().min_h_0().flex().flex_col().child(body)).child(composer)
    }
}

fn chat_line(line: &Line, times: bool, cx: &App) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    let message = match &line.body {
        Body::Notice(text) => return notice(text, muted, palette::accent().opacity(0.1)),
        Body::Error(text) => return notice(text, palette::live(), palette::live().opacity(0.12)),
        Body::Message(message) => message,
    };
    let label = message.label.as_ref().filter(|_| !line.deleted);
    let paid = message.paid.as_ref().filter(|_| !line.deleted);
    let tint: Option<Hsla> = label.map(|(_, color)| rgb(*color).into()).or(paid.map(|_| rgb(0xFFCA28).into()));
    h_flex()
        .items_start()
        .gap_1()
        .px_1()
        .py_1()
        .rounded(px(4.))
        .text_sm()
        .when_some(tint, |el, color| el.border_l_2().border_color(color).bg(color.opacity(0.14)))
        .hover(|s| s.bg(palette::row_hover()))
        .when(times, |el| el.child(div().flex_none().text_xs().mt(px(1.)).text_color(muted).child(line.time.clone())))
        .child(div().flex_none().mt(px(2.)).child(logo(line.platform, 14.)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .when_some(paid, |el, amount| el.child(div().font_bold().text_color(rgb(0xFFCA28)).child(amount.clone())))
                .when_some(label, |el, (text, color)| el.child(div().text_xs().font_semibold().text_color(rgb(*color)).child(text.clone())))
                .when(!message.name.is_empty(), |el| {
                    el.child(
                        h_flex()
                            .flex_wrap()
                            .items_start()
                            .children(message.roles.iter().map(|role| {
                                let (text, color) = role.tag();
                                div()
                                    .flex_none()
                                    .mr_1()
                                    .mt(px(2.))
                                    .px_1()
                                    .rounded(px(3.))
                                    .text_xs()
                                    .font_semibold()
                                    .bg(Hsla::from(rgb(color)).opacity(0.2))
                                    .text_color(rgb(color))
                                    .child(text)
                            }))
                            .child(div().flex_1().min_w(px(80.)).child(paragraph(message, line.deleted, muted))),
                    )
                }),
        )
        .into_any_element()
}

/// «Nombre: texto» en un solo párrafo que se parte por palabras.
fn paragraph(message: &Message, deleted: bool, muted: Hsla) -> StyledText {
    let text = if deleted { tr("(mensaje borrado)", "(message deleted)") } else { message.text.as_str() };
    let separator = if message.action { " " } else { ": " };
    let full = format!("{}{separator}{text}", message.name);
    let name_end = message.name.len();
    let name_color = if deleted { muted } else { message.color };
    let mut highlights = vec![(0..name_end, HighlightStyle { color: Some(name_color), font_weight: Some(FontWeight::SEMIBOLD), ..Default::default() })];
    if deleted {
        highlights.push((name_end..full.len(), HighlightStyle { color: Some(muted), font_style: Some(FontStyle::Italic), ..Default::default() }));
    } else if message.action {
        highlights.push((name_end..full.len(), HighlightStyle { color: Some(message.color), font_style: Some(FontStyle::Italic), ..Default::default() }));
    }
    StyledText::new(full).with_highlights(highlights)
}

fn notice(text: &str, color: Hsla, background: Hsla) -> AnyElement {
    div().px_2().py_1().rounded(px(4.)).bg(background).text_xs().text_color(color).child(text.to_string()).into_any_element()
}

fn logo(platform: Platform, size: f32) -> AnyElement {
    let path = match platform {
        Platform::Twitch => "superstream/platforms/twitch.svg",
        Platform::YouTube => "superstream/platforms/youtube.svg",
        _ => return icon("radio").size(px(size)).flex_none().into_any_element(),
    };
    img(path).flex_none().size(px(size)).into_any_element()
}

fn from_twitch(message: tw_chat::ChatMessage) -> Message {
    let label = message.notice.as_ref().map(|(kind, text)| {
        let color = match kind {
            NoticeKind::Subscription { .. } | NoticeKind::Gift { .. } | NoticeKind::Cheer => 0xA970FF,
            NoticeKind::Raid => 0xFF9F43,
            NoticeKind::Announcement => 0x2DD4F0,
            NoticeKind::Streak | NoticeKind::Other => 0x8291AD,
        };
        (text.clone(), color)
    });
    Message {
        roles: twitch_roles(&message.badges),
        color: name_color(&message.display_name, message.color),
        id: message.id,
        author: message.login,
        name: message.display_name,
        text: message.text,
        action: message.action,
        label,
        paid: None,
    }
}

/// Qué evento del directo es un aviso de Twitch, si alguno.
fn twitch_event(message: &tw_chat::ChatMessage) -> Option<StreamEventInfo> {
    let event = match message.notice.as_ref()?.0 {
        NoticeKind::Subscription { renewal: false } => StreamEvent::Subscription,
        NoticeKind::Subscription { renewal: true } => StreamEvent::Resubscription,
        NoticeKind::Gift { bundled: false } => StreamEvent::Gift,
        NoticeKind::Raid => StreamEvent::Raid,
        NoticeKind::Cheer => StreamEvent::Bits,
        _ => return None,
    };
    let user = if message.display_name.is_empty() { message.login.clone() } else { message.display_name.clone() };
    Some(StreamEventInfo { event, user, amount: message.amount, message: message.text.trim().to_string() })
}

fn youtube_event(alert: Alert, name: &str, amount: u32, text: &str) -> StreamEventInfo {
    let event = match alert {
        Alert::SuperChat => StreamEvent::SuperChat,
        Alert::NewMember => StreamEvent::Subscription,
        Alert::Milestone => StreamEvent::Resubscription,
        Alert::GiftedMemberships => StreamEvent::Gift,
    };
    StreamEventInfo { event, user: name.to_string(), amount, message: text.trim().to_string() }
}

fn twitch_roles(badges: &[(String, String)]) -> Vec<Role> {
    badges
        .iter()
        .filter_map(|(set, _)| match set.as_str() {
            "broadcaster" => Some(Role::Broadcaster),
            "moderator" => Some(Role::Moderator),
            "vip" => Some(Role::Vip),
            "subscriber" | "founder" => Some(Role::Subscriber),
            _ => None,
        })
        .collect()
}

fn from_youtube(message: yt_chat::Message) -> Message {
    let mut roles = Vec::new();
    if message.owner {
        roles.push(Role::Broadcaster);
    }
    if message.moderator {
        roles.push(Role::Moderator);
    }
    if message.member {
        roles.push(Role::Member);
    }
    if message.verified {
        roles.push(Role::Verified);
    }
    let color: Hsla = if message.owner {
        rgb(0xFFD600).into()
    } else if message.moderator {
        rgb(0x5E84F1).into()
    } else if message.member {
        rgb(0x2BA640).into()
    } else {
        rgb(0xC7D0E0).into()
    };
    Message {
        id: message.id,
        author: message.channel_id,
        name: message.name,
        color,
        text: message.text,
        action: false,
        roles,
        label: None,
        paid: message.amount,
    }
}

fn alert_color(alert: Alert) -> u32 {
    match alert {
        Alert::SuperChat => 0xFFCA28,
        Alert::NewMember | Alert::Milestone | Alert::GiftedMemberships => 0x2BA640,
    }
}

/// El color que eligió en Twitch o, si no eligió, uno fijo para su nombre.
fn name_color(name: &str, color: Option<u32>) -> Hsla {
    const COLORS: [u32; 10] = [0xFF4A4A, 0x5B8CFF, 0x3DDC97, 0xFF7F50, 0x9ACD32, 0xFF69B4, 0xDAA520, 0x2DD4F0, 0xB388FF, 0xFFB454];
    let hash = name.bytes().fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32));
    let color: Hsla = rgb(color.unwrap_or(COLORS[hash as usize % COLORS.len()])).into();
    // Los colores muy oscuros no se leen sobre el fondo.
    if color.l < 0.45 { Hsla { l: 0.6, ..color } } else { color }
}

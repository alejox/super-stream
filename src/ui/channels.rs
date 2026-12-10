//! Chats que se leen sin cuenta (Ajustes → Chat → Más canales): Kick y otros
//! canales de Twitch. Sus mensajes entran en el chat combinado con el nombre
//! de su canal; si el canal tiene las alertas activadas, sus suscripciones,
//! regalos y hosts disparan las alertas automáticas como los de tus cuentas.

use super::chat::{self as combined, Badge, Chat, Line};
use super::main_view::MainView;
use super::twitch::{self, Twitch, blocking};
use super::AppIcon;
use crate::config::{ChatChannel, Platform, StreamEvent, StreamEventInfo};
use superstream_core::kick;
use crate::twitch::chat::{ChatEvent, ChatStatus};
use superstream_core::watch::Watch;
use gpui_kit::*;
use std::time::Duration;

/// Cada cuánto se preguntan los espectadores de tu canal de Kick mientras emites.
const KICK_VIEWERS_EVERY: Duration = Duration::from_secs(30);

struct Live {
    channel: ChatChannel,
    status: ChatStatus,
    /// Aumenta al reconectar con otro nombre: los eventos de antes se descartan.
    generation: u64,
    _watch: Watch,
}

pub struct Channels {
    main: WeakEntity<MainView>,
    chat: Entity<Chat>,
    twitch: Entity<Twitch>,
    live: Vec<Live>,
    generation: u64,
    /// Si ya hay un bucle preguntando los espectadores de Kick.
    viewers_loop: bool,
}

impl Channels {
    pub fn new(main: WeakEntity<MainView>, chat: Entity<Chat>, twitch: Entity<Twitch>) -> Self {
        Self { main, chat, twitch, live: Vec::new(), generation: 0, viewers_loop: false }
    }

    /// Estado de la conexión de un canal de la lista (`None` si está pausado).
    pub fn status(&self, id: u64) -> Option<&ChatStatus> {
        self.live.iter().find(|l| l.channel.id == id).map(|l| &l.status)
    }

    /// Conecta los canales activos de la lista y suelta los demás.
    pub fn sync(&mut self, wanted: &[ChatChannel], cx: &mut Context<Self>) {
        // Fuera los que ya no están, se han pausado o han cambiado de nombre.
        let mut gone = Vec::new();
        self.live.retain(|live| {
            let keep = wanted
                .iter()
                .any(|w| w.id == live.channel.id && w.enabled && w.platform == live.channel.platform && w.name == live.channel.name);
            if !keep {
                gone.push((live.channel.platform, live.channel.name.clone()));
            }
            keep
        });
        for (platform, name) in gone {
            self.chat.update(cx, |c, cx| {
                c.hide_where(|l| matches!(&l.line, Line::Message(m) if m.platform == platform && m.channel.as_deref() == Some(&name)), cx)
            });
        }
        for channel in wanted.iter().filter(|c| c.enabled && !c.name.is_empty()) {
            if let Some(live) = self.live.iter_mut().find(|l| l.channel.id == channel.id) {
                live.channel.alerts = channel.alerts;
                continue;
            }
            self.connect(channel.clone(), cx);
        }
        if !self.viewers_loop && self.live.iter().any(|l| l.channel.platform == Platform::Kick && l.channel.alerts) {
            self.watch_kick_viewers(cx);
        }
        cx.notify();
    }

    fn connect(&mut self, channel: ChatChannel, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        let id = channel.id;
        let watch = match channel.platform {
            Platform::Kick => {
                let (tx, rx) = combined::events::<kick::Event>();
                let watch = kick::connect(channel.name.clone(), tx);
                self.pump(rx, generation, id, Channels::on_kick, cx);
                watch
            }
            _ => {
                let (tx, rx) = combined::events::<ChatEvent>();
                let watch = crate::twitch::chat::watch(channel.name.clone(), tx);
                self.pump(rx, generation, id, Channels::on_twitch, cx);
                watch
            }
        };
        self.live.push(Live { channel, status: ChatStatus::Connecting, generation, _watch: watch });
    }

    /// Pasa los eventos de un canal en lotes, mientras siga conectado.
    fn pump<T: 'static>(
        &self,
        rx: async_channel::Receiver<T>,
        generation: u64,
        id: u64,
        handle: fn(&mut Channels, u64, T, &mut Context<Channels>),
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            while let Ok(first) = rx.recv().await {
                let mut batch = vec![first];
                batch.extend((1..combined::EVENT_BATCH).map_while(|_| rx.try_recv().ok()));
                let alive = this
                    .update(cx, |this, cx| {
                        if !this.live.iter().any(|l| l.channel.id == id && l.generation == generation) {
                            return false;
                        }
                        for event in batch.drain(..) {
                            handle(this, id, event, cx);
                        }
                        cx.notify();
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

    fn channel(&self, id: u64) -> Option<&ChatChannel> {
        self.live.iter().find(|l| l.channel.id == id).map(|l| &l.channel)
    }

    fn set_status(&mut self, id: u64, status: ChatStatus) {
        if let Some(live) = self.live.iter_mut().find(|l| l.channel.id == id) {
            live.status = status;
        }
    }

    fn on_kick(&mut self, id: u64, event: kick::Event, cx: &mut Context<Self>) {
        let Some(channel) = self.channel(id).cloned() else { return };
        let name = channel.name.clone();
        let ours = move |m: &combined::Message| m.platform == Platform::Kick && m.channel.as_deref() == Some(&name);
        match event {
            kick::Event::Status(status) => self.set_status(id, status),
            kick::Event::Message(message) => {
                if channel.alerts {
                    self.stream_event(kick_event(&message), cx);
                }
                let line = Line::Message(kick_message(message, &channel.name));
                self.chat.update(cx, |c, cx| c.push(line, cx));
            }
            kick::Event::Delete(message) => self.chat.update(cx, |c, cx| c.mark_deleted(|m| ours(m) && m.id == message, cx)),
            kick::Event::Ban(user) => {
                let user = user.to_lowercase();
                self.chat.update(cx, |c, cx| c.mark_deleted(|m| ours(m) && m.author == user, cx))
            }
            kick::Event::Clear => self.chat.update(cx, |c, cx| c.mark_deleted(ours, cx)),
        }
    }

    fn on_twitch(&mut self, id: u64, event: ChatEvent, cx: &mut Context<Self>) {
        let Some(channel) = self.channel(id).cloned() else { return };
        let name = channel.name.clone();
        let ours = move |m: &combined::Message| m.platform == Platform::Twitch && m.channel.as_deref() == Some(&name);
        match event {
            ChatEvent::Status(status) => self.set_status(id, status),
            ChatEvent::Message(message) => {
                // Las insignias globales (moderador, VIP…) se ven si hay sesión de Twitch.
                self.twitch.update(cx, |t, cx| message.badges.iter().for_each(|b| t.ensure_badge(b, cx)));
                if channel.alerts {
                    self.stream_event(twitch::stream_event(&message), cx);
                }
                let line = Line::Message(combined::Message { channel: Some(channel.name.clone()), ..twitch::to_message(message) });
                self.chat.update(cx, |c, cx| c.push(line, cx));
            }
            ChatEvent::Clear(Some(login)) => self.chat.update(cx, |c, cx| c.mark_deleted(|m| ours(m) && m.author == login, cx)),
            ChatEvent::Clear(None) => self.chat.update(cx, |c, cx| c.mark_deleted(ours, cx)),
            ChatEvent::Delete(message) => self.chat.update(cx, |c, cx| c.mark_deleted(|m| ours(m) && m.id == message, cx)),
            ChatEvent::Notice(_) | ChatEvent::Me { .. } | ChatEvent::Expired => {}
        }
    }

    fn stream_event(&self, event: Option<StreamEventInfo>, cx: &mut Context<Self>) {
        let Some(event) = event else { return };
        // Puede llegar en plena actualización de `MainView`: se le pasa después.
        let main = self.main.clone();
        cx.defer(move |cx| {
            main.update(cx, |m, cx| m.stream_event(event, cx)).ok();
        });
    }

    /// Espectadores de tu canal de Kick (el primero con alertas) mientras emites.
    fn watch_kick_viewers(&mut self, cx: &mut Context<Self>) {
        self.viewers_loop = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(KICK_VIEWERS_EVERY).await;
                let request = this.update(cx, |this, cx| {
                    let streaming = this.main.upgrade().is_some_and(|m| m.read(cx).engine.is_streaming());
                    let slug = this
                        .live
                        .iter()
                        .find(|l| l.channel.platform == Platform::Kick && l.channel.alerts)
                        .map(|l| l.channel.name.clone());
                    if slug.is_none() {
                        this.viewers_loop = false;
                    }
                    slug.map(|slug| (slug, streaming))
                });
                let Ok(Some((slug, streaming))) = request else { break };
                let viewers = if streaming && !slug.bytes().all(|b| b.is_ascii_digit()) {
                    blocking(move || kick::channel_info(&slug)).await.ok().and_then(|info| info.viewers)
                } else {
                    None
                };
                let alive = this
                    .update(cx, |this, cx| {
                        if let Some(main) = this.main.upgrade() {
                            main.update(cx, |m, cx| m.set_viewers(Platform::Kick, viewers, cx));
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        })
        .detach();
    }
}

fn kick_message(m: kick::Message, channel: &str) -> combined::Message {
    let badges = m
        .badges
        .iter()
        .filter_map(|b| match b.as_str() {
            "broadcaster" => Some(Badge::Owner),
            "moderator" => Some(Badge::Moderator),
            "subscriber" | "founder" => Some(Badge::Member),
            "verified" | "staff" => Some(Badge::Verified),
            _ => None,
        })
        .fold(Vec::new(), |mut out, b| {
            if !out.contains(&b) {
                out.push(b);
            }
            out
        });
    combined::Message {
        platform: Platform::Kick,
        id: m.id,
        author: m.username.to_lowercase(),
        name: m.username,
        color: m.color,
        text: m.text,
        action: false,
        badges,
        label: m.notice.map(|(kind, text)| combined::Label {
            icon: match kind {
                kick::NoticeKind::Subscription => AppIcon::Star,
                kick::NoticeKind::Gift => AppIcon::Gift,
                kick::NoticeKind::Host => AppIcon::Users,
            },
            text,
            color: 0x53FC18,
        }),
        super_chat: None,
        emotes: m.emotes.into_iter().map(|(range, url)| combined::Emote { range, url }).collect(),
        avatar: None,
        channel: Some(channel.to_string()),
    }
}

/// El evento del directo que cuenta un aviso de Kick, si alguno.
fn kick_event(m: &kick::Message) -> Option<StreamEventInfo> {
    let event = match m.notice.as_ref()?.0 {
        kick::NoticeKind::Subscription if m.amount > 1 => StreamEvent::Resubscription,
        kick::NoticeKind::Subscription => StreamEvent::Subscription,
        kick::NoticeKind::Gift => StreamEvent::Gift,
        kick::NoticeKind::Host => StreamEvent::Raid,
    };
    Some(StreamEventInfo { event, user: m.username.clone(), amount: m.amount, message: m.text.trim().to_string() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn kick_messages_join_the_combined_chat() {
        let message = kick::Message {
            id: "1".into(),
            username: "Pepe".into(),
            color: Some(0xFF0000),
            text: "hola".into(),
            emotes: vec![(0..4, "https://files.kick.com/emotes/1/fullsize".into())],
            badges: vec!["moderator".into(), "subscriber".into(), "founder".into()],
            notice: Some((kick::NoticeKind::Gift, "Pepe regaló 3 suscripciones".into())),
            amount: 3,
        };
        let event = kick_event(&message).unwrap();
        assert_eq!((event.event, event.amount, event.user.as_str()), (StreamEvent::Gift, 3, "Pepe"));
        let combined = kick_message(message, "midudev");
        assert_eq!((combined.author.as_str(), combined.channel.as_deref()), ("pepe", Some("midudev")));
        assert_eq!(combined.badges, [Badge::Moderator, Badge::Member]);
        assert_eq!(combined.emotes.len(), 1);
        assert!(combined.label.is_some());
    }
}

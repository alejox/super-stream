//! El bot del chat en la app: oye lo que llega al chat de tu canal en Twitch y
//! YouTube y escribe lo que toca (comandos, mensajes automáticos, gracias por
//! los eventos). Qué contestar lo decide `superstream_core::bot`.
//!
//! Le hablan desde dentro de otras actualizaciones (la de Twitch, la de
//! `MainView`…): no lee ninguna otra entidad al recibir, y envía después.

use super::twitch::Twitch;
use super::youtube::YouTube;
use crate::config::{BotSettings, Platform, StreamEventInfo};
use gpui_kit::*;
use std::time::Instant;
use superstream_core::bot::{self, Bot, Incoming};

pub struct ChatBot {
    twitch: WeakEntity<Twitch>,
    youtube: WeakEntity<YouTube>,
    settings: BotSettings,
    bot: Bot,
}

impl ChatBot {
    pub fn new(twitch: &Entity<Twitch>, youtube: &Entity<YouTube>, settings: &BotSettings) -> Self {
        Self { twitch: twitch.downgrade(), youtube: youtube.downgrade(), settings: settings.clone(), bot: Bot::default() }
    }

    pub fn set_settings(&mut self, settings: &BotSettings) {
        self.settings = settings.clone();
    }

    /// Lo que ha llegado al chat de tu canal y los eventos del directo de `platform`.
    pub fn heard(&mut self, platform: Platform, messages: Vec<Incoming>, events: &[StreamEventInfo], cx: &mut Context<Self>) {
        let now = Instant::now();
        for message in &messages {
            if let Some(reply) = self.bot.message(&self.settings, message, now) {
                self.send(message.platform, reply, now, cx);
            }
        }
        for event in events {
            if let Some(reply) = self.bot.event(&self.settings, platform, event, now) {
                self.send(platform, reply, now, cx);
            }
        }
    }

    /// Cada segundo: los mensajes automáticos, en los chats en los que se puede escribir.
    pub fn tick(&mut self, live: bool, cx: &mut Context<Self>) {
        let now = Instant::now();
        let Some(text) = self.bot.timers(&self.settings, live, now) else { return };
        let open = |platform: Platform, cx: &App| match platform {
            Platform::Twitch => self.twitch.upgrade().is_some_and(|t| t.read(cx).can_send()),
            Platform::YouTube => self.youtube.upgrade().is_some_and(|y| y.read(cx).can_send()),
            _ => false,
        };
        let targets: Vec<Platform> = [Platform::Twitch, Platform::YouTube]
            .into_iter()
            .filter(|p| bot::answers_on(&self.settings, *p) && open(*p, cx))
            .collect();
        for platform in targets {
            let text: String = text.chars().take(bot::limit(platform)).collect();
            self.send(platform, text, now, cx);
        }
    }

    fn send(&mut self, platform: Platform, text: String, now: Instant, cx: &mut Context<Self>) {
        self.bot.sent(platform, &text, now);
        let (twitch, youtube) = (self.twitch.clone(), self.youtube.clone());
        // Después: quien avisa puede ser el chat de Twitch en plena actualización.
        cx.defer(move |cx| {
            let sent = match platform {
                Platform::Twitch => twitch.update(cx, |t, cx| t.send_bot(&text, cx)).unwrap_or(false),
                Platform::YouTube => youtube.update(cx, |y, _| y.send_bot(&text)).unwrap_or(false),
                _ => false,
            };
            if !sent {
                log::info!("Bot: no se pudo escribir en el chat de {platform:?}");
            }
        });
    }
}

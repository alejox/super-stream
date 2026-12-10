//! Bot propio del chat: responde comandos («!discord»), escribe mensajes cada
//! cierto tiempo y da las gracias por los eventos del directo.
//!
//! Aquí sólo se decide qué contestar y cuándo; la app lo envía con la cuenta de
//! Twitch o de YouTube. Para no inundar el chat: cada comando tiene su espera,
//! entre dos mensajes del bot en un mismo chat pasa al menos [`GAP`], y nunca
//! se responde a sí mismo (YouTube le devuelve sus propios mensajes).

use crate::config::{BotSettings, Platform, StreamEventInfo};
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

/// Lo mínimo entre dos mensajes del bot en un mismo chat: lo que llegue antes
/// se descarta (una lluvia de regalos no se convierte en una lluvia de gracias).
pub const GAP: Duration = Duration::from_secs(2);
/// Cuánto se espera a que YouTube devuelva lo que ha escrito el bot.
const ECHO: Duration = Duration::from_secs(120);

/// Un mensaje del chat de tu canal.
#[derive(Clone, Debug, PartialEq)]
pub struct Incoming {
    pub platform: Platform,
    /// Nombre visible de quien escribe.
    pub user: String,
    pub text: String,
    /// Moderador o dueño del canal.
    pub moderator: bool,
}

/// Lo más largo que admite cada chat, en caracteres.
pub fn limit(platform: Platform) -> usize {
    match platform {
        Platform::YouTube => 200,
        _ => 500,
    }
}

/// Si el bot escribe en el chat de `platform`.
pub fn answers_on(settings: &BotSettings, platform: Platform) -> bool {
    settings.enabled
        && match platform {
            Platform::Twitch => settings.twitch,
            Platform::YouTube => settings.youtube,
            _ => false,
        }
}

struct Timer {
    due: Instant,
    /// Mensajes del chat desde el último.
    messages: u32,
}

#[derive(Default)]
pub struct Bot {
    /// Última vez que respondió cada comando en cada chat.
    used: HashMap<(u64, Platform), Instant>,
    last_sent: HashMap<Platform, Instant>,
    timers: HashMap<u64, Timer>,
    /// Lo que ha escrito en YouTube y aún no ha vuelto.
    echoes: VecDeque<(String, Instant)>,
}

impl Bot {
    /// La respuesta a un mensaje, si es un comando que toca responder.
    pub fn message(&mut self, settings: &BotSettings, message: &Incoming, now: Instant) -> Option<String> {
        if !settings.enabled {
            return None;
        }
        let text = message.text.trim();
        if message.platform == Platform::YouTube && self.is_echo(text, now) {
            return None;
        }
        for timer in self.timers.values_mut() {
            timer.messages = timer.messages.saturating_add(1);
        }
        if !answers_on(settings, message.platform) {
            return None;
        }
        let mut words = text.split_whitespace();
        let word = words.next()?.to_lowercase();
        if !word.starts_with('!') {
            return None;
        }
        let command = settings.commands.iter().find(|c| c.enabled && c.triggers().contains(&word))?;
        if command.mods_only && !message.moderator {
            return None;
        }
        let key = (command.id, message.platform);
        if self.used.get(&key).is_some_and(|at| now.duration_since(*at) < Duration::from_secs(command.cooldown.into())) {
            return None;
        }
        if !self.free(message.platform, now) {
            return None;
        }
        let target = words.next().map(|w| w.trim_start_matches('@')).filter(|w| !w.is_empty()).unwrap_or(&message.user);
        let reply = fill_command(&command.response, &message.user, target, settings);
        let reply = clip(reply.trim(), limit(message.platform));
        if reply.is_empty() {
            return None;
        }
        self.used.insert(key, now);
        Some(reply)
    }

    /// Lo que se contesta a un evento del directo en el chat de `platform`.
    pub fn event(&mut self, settings: &BotSettings, platform: Platform, info: &StreamEventInfo, now: Instant) -> Option<String> {
        if !answers_on(settings, platform) {
            return None;
        }
        let reply = settings.reply(info.event);
        if !reply.enabled || !self.free(platform, now) {
            return None;
        }
        let text = clip(info.fill(&reply.text).trim(), limit(platform));
        (!text.is_empty()).then_some(text)
    }

    /// El mensaje automático que toca ahora, si alguno (uno cada vez: si
    /// coinciden dos, el otro sale en la siguiente llamada).
    pub fn timers(&mut self, settings: &BotSettings, live: bool, now: Instant) -> Option<String> {
        let wanted: Vec<_> = settings.timers.iter().filter(|t| t.enabled && !t.text.trim().is_empty()).collect();
        self.timers.retain(|id, _| wanted.iter().any(|t| t.id == *id));
        if !settings.enabled || !(settings.twitch || settings.youtube) {
            self.timers.clear();
            return None;
        }
        let mut fired = None;
        for timer in wanted {
            let every = Duration::from_secs(u64::from(timer.minutes.max(1)) * 60);
            let state = self.timers.entry(timer.id).or_insert(Timer { due: now + every, messages: 0 });
            // Fuera del directo, en pausa: el primero sale un intervalo después de empezar.
            if settings.timers_only_live && !live {
                *state = Timer { due: now + every, messages: 0 };
                continue;
            }
            // Si se acorta el intervalo, no hay que esperar al de antes.
            state.due = state.due.min(now + every);
            if fired.is_none() && now >= state.due && state.messages >= timer.min_messages {
                *state = Timer { due: now + every, messages: 0 };
                fired = Some(timer.text.trim().to_string());
            }
        }
        fired
    }

    /// Lo que el bot acaba de escribir en `platform`.
    pub fn sent(&mut self, platform: Platform, text: &str, now: Instant) {
        self.last_sent.insert(platform, now);
        if platform == Platform::YouTube {
            self.echoes.retain(|(_, at)| now.duration_since(*at) < ECHO);
            self.echoes.push_back((text.trim().to_string(), now));
        }
    }

    /// Si ha pasado [`GAP`] desde su último mensaje en `platform`.
    fn free(&self, platform: Platform, now: Instant) -> bool {
        self.last_sent.get(&platform).is_none_or(|at| now.duration_since(*at) >= GAP)
    }

    /// Es un mensaje del propio bot que vuelve (y se olvida: sólo vuelve una vez).
    fn is_echo(&mut self, text: &str, now: Instant) -> bool {
        self.echoes.retain(|(_, at)| now.duration_since(*at) < ECHO);
        match self.echoes.iter().position(|(sent, _)| sent == text) {
            Some(ix) => {
                self.echoes.remove(ix);
                true
            }
            None => false,
        }
    }
}

/// Sustituye `{usuario}`, `{objetivo}` (lo que va detrás del comando, o quien
/// lo escribe) y `{comandos}` (o `{user}`, `{target}`, `{commands}`).
fn fill_command(text: &str, user: &str, target: &str, settings: &BotSettings) -> String {
    if !text.contains('{') {
        return text.to_string();
    }
    let commands = settings
        .commands
        .iter()
        .filter(|c| c.enabled && !c.mods_only)
        .filter_map(|c| c.triggers().into_iter().next())
        .collect::<Vec<_>>()
        .join(" ");
    [
        ("{usuario}", user),
        ("{user}", user),
        ("{objetivo}", target),
        ("{target}", target),
        ("{comandos}", commands.as_str()),
        ("{commands}", commands.as_str()),
    ]
    .iter()
    .fold(text.to_string(), |text, (key, value)| text.replace(key, value))
}

/// `text` recortado a `max` caracteres.
fn clip(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((at, _)) => text[..at].to_string(),
        None => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{BotCommand, BotTimer, StreamEvent};

    fn settings() -> BotSettings {
        BotSettings {
            enabled: true,
            twitch: true,
            youtube: true,
            commands: vec![
                BotCommand { id: 1, trigger: "!discord, dc".into(), response: "Únete, {usuario}: https://discord.gg/x".into(), ..BotCommand::default() },
                BotCommand { id: 2, trigger: "!so".into(), response: "Pasaos por twitch.tv/{objetivo}".into(), mods_only: true, ..BotCommand::default() },
                BotCommand { id: 3, trigger: "!comandos".into(), response: "Comandos: {comandos}".into(), ..BotCommand::default() },
            ],
            ..BotSettings::default()
        }
    }

    fn says(platform: Platform, text: &str, moderator: bool) -> Incoming {
        Incoming { platform, user: "Ana".into(), text: text.into(), moderator }
    }

    #[test]
    fn commands_answer_with_their_variables() {
        let (s, now) = (settings(), Instant::now());
        let mut bot = Bot::default();
        assert_eq!(bot.message(&s, &says(Platform::Twitch, "!Discord por favor", false), now).as_deref(), Some("Únete, Ana: https://discord.gg/x"));
        // Otro alias, en el otro chat: cada chat lleva su espera.
        assert_eq!(bot.message(&s, &says(Platform::YouTube, "!dc", false), now).as_deref(), Some("Únete, Ana: https://discord.gg/x"));
        assert_eq!(bot.message(&s, &says(Platform::Twitch, "hola !discord", false), now), None);
        assert_eq!(bot.message(&s, &says(Platform::Twitch, "!nada", false), now), None);
        // Sólo moderadores; el objetivo pierde su «@».
        let later = now + GAP;
        assert_eq!(bot.message(&s, &says(Platform::Twitch, "!so @midudev", false), later), None);
        assert_eq!(bot.message(&s, &says(Platform::Twitch, "!so @midudev", true), later).as_deref(), Some("Pasaos por twitch.tv/midudev"));
        // La lista no enseña los de moderadores.
        assert_eq!(fill_command("{comandos}", "Ana", "Ana", &s), "!discord !comandos");
    }

    #[test]
    fn waits_between_answers_and_ignores_its_own_messages() {
        let (s, now) = (settings(), Instant::now());
        let mut bot = Bot::default();
        let reply = bot.message(&s, &says(Platform::YouTube, "!discord", false), now).unwrap();
        bot.sent(Platform::YouTube, &reply, now);
        // Su propio mensaje vuelve por YouTube: no cuenta.
        assert_eq!(bot.message(&s, &says(Platform::YouTube, &reply, true), now), None);
        // Mismo comando dentro de su espera, u otro antes de `GAP`: nada.
        assert_eq!(bot.message(&s, &says(Platform::YouTube, "!discord", false), now + GAP), None);
        assert_eq!(bot.message(&s, &says(Platform::YouTube, "!comandos", false), now + GAP / 2), None);
        assert!(bot.message(&s, &says(Platform::YouTube, "!comandos", false), now + GAP).is_some());
        assert!(bot.message(&s, &says(Platform::YouTube, "!discord", false), now + Duration::from_secs(30)).is_some());
    }

    #[test]
    fn only_answers_where_it_is_turned_on() {
        let now = Instant::now();
        let mut bot = Bot::default();
        let s = BotSettings { youtube: false, ..settings() };
        assert_eq!(bot.message(&s, &says(Platform::YouTube, "!discord", false), now), None);
        assert_eq!(bot.message(&s, &says(Platform::Kick, "!discord", false), now), None);
        let off = BotSettings { enabled: false, ..settings() };
        assert_eq!(bot.message(&off, &says(Platform::Twitch, "!discord", false), now), None);
    }

    #[test]
    fn thanks_for_events_with_their_text() {
        let (s, now) = (settings(), Instant::now());
        let mut bot = Bot::default();
        let raid = StreamEventInfo { event: StreamEvent::Raid, user: "midudev".into(), amount: 120, message: String::new() };
        let text = bot.event(&s, Platform::Twitch, &raid, now).unwrap();
        assert!(text.contains("midudev") && text.contains("120"), "{text}");
        // De serie, a los seguidores no.
        let follow = StreamEventInfo { event: StreamEvent::Follow, ..raid.clone() };
        assert_eq!(bot.event(&s, Platform::Twitch, &follow, now), None);
        // Respuesta de YouTube más larga que su límite: se recorta.
        let mut long = s.clone();
        long.reply_mut(StreamEvent::Raid).text = "a".repeat(300);
        assert_eq!(bot.event(&long, Platform::YouTube, &raid, now).unwrap().chars().count(), 200);
    }

    #[test]
    fn timers_wait_their_minutes_and_some_chat() {
        let now = Instant::now();
        let s = BotSettings {
            timers: vec![BotTimer { id: 7, text: "¡Sígueme en X!".into(), minutes: 10, min_messages: 2, ..BotTimer::default() }],
            ..settings()
        };
        let mut bot = Bot::default();
        let min = Duration::from_secs(60);
        // Sin directo, en pausa.
        assert_eq!(bot.timers(&s, false, now), None);
        assert_eq!(bot.timers(&s, false, now + 20 * min), None);
        // En directo: pasado el intervalo, espera a que haya algo de chat.
        let start = now + 20 * min;
        assert_eq!(bot.timers(&s, true, start), None);
        assert_eq!(bot.timers(&s, true, start + 10 * min), None);
        bot.message(&s, &says(Platform::Twitch, "hola", false), start + 10 * min);
        bot.message(&s, &says(Platform::Twitch, "qué tal", false), start + 10 * min);
        assert_eq!(bot.timers(&s, true, start + 11 * min).as_deref(), Some("¡Sígueme en X!"));
        assert_eq!(bot.timers(&s, true, start + 12 * min), None);
        // Sin la condición de directo, cuenta desde el principio.
        let always = BotSettings { timers_only_live: false, ..s.clone() };
        let mut bot = Bot::default();
        bot.timers(&always, false, now);
        bot.message(&always, &says(Platform::Twitch, "a", false), now);
        bot.message(&always, &says(Platform::Twitch, "b", false), now);
        assert!(bot.timers(&always, false, now + 10 * min).is_some());
    }

    #[test]
    fn old_files_without_every_reply_still_work() {
        let mut s = settings();
        s.replies.clear();
        assert!(!s.replies_to(StreamEvent::Raid));
        s.reply_mut(StreamEvent::Raid).enabled = true;
        assert!(s.replies_to(StreamEvent::Raid));
        assert_eq!(s.replies.len(), 1);
    }
}

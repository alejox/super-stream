//! Chat de Kick: el WebSocket público de Pusher que usa su web. Sólo lectura,
//! sin cuenta. Un hilo por canal que se reconecta solo con espera creciente.

use crate::i18n::tr;
use crate::twitch::chat::ChatStatus;
use crate::twitch::http;
use crate::watch::Watch;
use crate::websocket::{Incoming, WebSocket};
use anyhow::{Result, anyhow, bail};
use serde_json::Value;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Kick cambia la clave de Pusher sin avisar: se pregunta a su API y ésta queda de reserva.
const FALLBACK_KEY: &str = "34bf7a0ff419a2a775b9";
const FALLBACK_CLUSTER: &str = "us2";
const POLL: Duration = Duration::from_millis(500);
/// Pusher pide actividad cada 120 s; se le hace ping antes.
const PING_AFTER: Duration = Duration::from_secs(90);
const PONG_WAIT: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeKind {
    Subscription,
    Gift,
    /// Host: un raid de Kick.
    Host,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    pub id: String,
    pub username: String,
    pub color: Option<u32>,
    /// El texto con los emotes ya cambiados por su nombre.
    pub text: String,
    /// Emotes en orden: qué parte de `text` ocupan (en bytes) y la URL de su imagen.
    pub emotes: Vec<(Range<usize>, String)>,
    /// broadcaster, moderator, vip, og, subscriber, founder, verified, staff…
    pub badges: Vec<String>,
    pub notice: Option<(NoticeKind, String)>,
    /// Meses de suscripción, suscripciones regaladas o espectadores del host.
    pub amount: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Status(ChatStatus),
    Message(Message),
    /// Un mensaje borrado por un moderador.
    Delete(String),
    /// Ban o expulsión temporal: sus mensajes se quitan.
    Ban(String),
    /// Chat vaciado.
    Clear,
}


/// El nombre del canal tal como lo escribe la gente: también vale su URL.
pub fn slug(input: &str) -> String {
    let input = input.trim().trim_end_matches('/');
    let input = input.rsplit('/').next().unwrap_or(input);
    input.trim_start_matches('@').to_lowercase()
}

pub fn connect(channel: String, events: async_channel::Sender<Event>) -> Watch {
    let (watch, stop) = Watch::new();
    let spawned = std::thread::Builder::new().name("kick-chat".into()).spawn({
        let events = events.clone();
        move || {
            let mut backoff = Duration::from_secs(2);
            // El id de la sala se conserva entre reconexiones: la API de canales a veces falla.
            let mut chatroom: Option<u64> = channel.parse().ok();
            while !stop.load(Ordering::Relaxed) && !events.is_closed() {
                let _ = events.send_blocking(Event::Status(ChatStatus::Connecting));
                let started = Instant::now();
                match session(&channel, &mut chatroom, &events, &stop) {
                    Ok(()) => backoff = Duration::from_secs(2),
                    Err(e) => {
                        if stop.load(Ordering::Relaxed) || events.is_closed() {
                            break;
                        }
                        log::warn!("Chat de Kick ({channel}): {e:#}");
                        let _ = events.send_blocking(Event::Status(ChatStatus::Disconnected(format!("{e:#}"))));
                        if started.elapsed() > Duration::from_secs(60) {
                            backoff = Duration::from_secs(2);
                        }
                        let until = Instant::now() + backoff;
                        while Instant::now() < until && !stop.load(Ordering::Relaxed) {
                            std::thread::sleep(Duration::from_millis(150));
                        }
                        backoff = (backoff * 2).min(Duration::from_secs(60));
                    }
                }
            }
        }
    });
    if let Err(e) = spawned {
        let _ = events.try_send(Event::Status(ChatStatus::Disconnected(e.to_string())));
    }
    watch
}

/// Datos públicos de un canal: id de la sala del chat y espectadores si está en directo.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChannelInfo {
    pub chatroom: u64,
    pub viewers: Option<u64>,
}

pub fn channel_info(slug: &str) -> Result<ChannelInfo> {
    let mut last = anyhow!("{}", tr("Canal de Kick no encontrado", "Kick channel not found"));
    for version in ["v2", "v1"] {
        let url = format!("https://kick.com/api/{version}/channels/{}", http::encode(slug));
        match http::request("GET", &url, &[], http::Body::None) {
            Ok(resp) if resp.ok() => {
                let value: Value = resp.json()?;
                return parse_channel(&value).ok_or_else(|| anyhow!("{}", tr("Respuesta de Kick inesperada", "Unexpected Kick response")));
            }
            Ok(resp) if resp.status == 404 => {
                last = anyhow!("{}", trf!("El canal «{slug}» no existe en Kick", "The channel “{slug}” doesn't exist on Kick"))
            }
            Ok(resp) => {
                last = anyhow!(
                    "{}",
                    trf!(
                        "Kick no dejó consultar el canal (HTTP {}). Puedes escribir el id de la sala del chat en lugar del nombre.",
                        "Kick refused the channel lookup (HTTP {}). You can enter the chatroom id instead of the name.",
                        resp.status
                    )
                )
            }
            Err(e) => last = e,
        }
    }
    Err(last)
}

fn parse_channel(value: &Value) -> Option<ChannelInfo> {
    let chatroom = value.get("chatroom")?.get("id")?.as_u64()?;
    let viewers = value.get("livestream").filter(|l| l.is_object()).and_then(|l| l.get("viewer_count")?.as_u64());
    Some(ChannelInfo { chatroom, viewers })
}

/// Pregunta a Kick qué servidor de Pusher usa ahora (lo mismo que hace su web).
fn pusher_url() -> String {
    let url = |key: &str, cluster: &str| {
        format!("wss://ws-{cluster}.pusher.com/app/{key}?protocol=7&client=js&version=8.4.0&flash=false")
    };
    let mut id = [0u8; 16];
    let _ = getrandom::fill(&mut id);
    let body = serde_json::json!({
        "client": { "id": id.iter().map(|b| format!("{b:02x}")).collect::<String>(), "type": "web" },
        "capabilities": { "accepted_providers": [{ "provider": "pusher" }] },
    });
    let found = http::request("POST", "https://web.kick.com/api/v1/realtime/connection", &[], http::Body::Json(&body))
        .ok()
        .filter(|r| r.ok())
        .and_then(|r| r.json::<Value>().ok())
        .and_then(|v| {
            v.get("data")?.get("connections")?.as_array()?.iter().find_map(|c| {
                let cred = c.get("credentials")?;
                (c.get("provider")?.as_str()? == "pusher")
                    .then(|| Some(url(cred.get("app_key")?.as_str()?, cred.get("cluster")?.as_str()?)))
                    .flatten()
            })
        });
    found.unwrap_or_else(|| url(FALLBACK_KEY, FALLBACK_CLUSTER))
}

fn session(channel: &str, chatroom: &mut Option<u64>, events: &async_channel::Sender<Event>, stop: &AtomicBool) -> Result<()> {
    let room = match *chatroom {
        Some(room) => room,
        None => {
            let room = channel_info(channel)?.chatroom;
            *chatroom = Some(room);
            room
        }
    };
    let mut ws = WebSocket::connect(&pusher_url(), POLL)?;
    let subscribe = serde_json::json!({ "event": "pusher:subscribe", "data": { "auth": "", "channel": format!("chatrooms.{room}.v2") } });
    ws.send_text(&subscribe.to_string())?;
    let mut last_data = Instant::now();
    let mut ping_sent: Option<Instant> = None;
    loop {
        if stop.load(Ordering::Relaxed) || events.is_closed() {
            return Ok(());
        }
        match ws.read()? {
            None => match ping_sent {
                Some(at) if at.elapsed() > PONG_WAIT => bail!("{}", tr("El chat dejó de responder", "The chat stopped responding")),
                None if last_data.elapsed() > PING_AFTER => {
                    ws.send_text(r#"{"event":"pusher:ping","data":{}}"#)?;
                    ping_sent = Some(Instant::now());
                }
                _ => {}
            },
            Some(Incoming::Closed) => bail!("{}", tr("Kick cerró la conexión", "Kick closed the connection")),
            Some(Incoming::Text(text)) => {
                last_data = Instant::now();
                ping_sent = None;
                let Ok(value) = serde_json::from_str::<Value>(&text) else { continue };
                let name = value.get("event").and_then(Value::as_str).unwrap_or_default();
                match name {
                    "pusher:ping" => ws.send_text(r#"{"event":"pusher:pong","data":{}}"#)?,
                    "pusher:error" => {
                        let data = event_data(&value);
                        let message = data.get("message").and_then(Value::as_str).unwrap_or("error");
                        bail!("Pusher: {message}");
                    }
                    "pusher_internal:subscription_succeeded" => {
                        let _ = events.send_blocking(Event::Status(ChatStatus::Connected));
                    }
                    _ => {
                        if let Some(event) = to_event(name, &event_data(&value)) {
                            let _ = events.send_blocking(event);
                        }
                    }
                }
            }
        }
    }
}

/// Pusher manda `data` como texto JSON dentro del JSON.
fn event_data(value: &Value) -> Value {
    match value.get("data") {
        Some(Value::String(text)) => serde_json::from_str(text).unwrap_or(Value::Null),
        Some(other) => other.clone(),
        None => Value::Null,
    }
}

fn id_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn str_of<'a>(value: &'a Value, path: &[&str]) -> &'a str {
    path.iter().try_fold(value, |v, key| v.get(key)).and_then(Value::as_str).unwrap_or_default()
}

fn parse_color(text: &str) -> Option<u32> {
    let hex = text.strip_prefix('#')?;
    (hex.len() == 6).then(|| u32::from_str_radix(hex, 16).ok()).flatten()
}

/// `[emote:37226:KEKLEO]` → «KEKLEO» con su imagen.
pub fn split_emotes(content: &str) -> (String, Vec<(Range<usize>, String)>) {
    let mut text = String::with_capacity(content.len());
    let mut emotes = Vec::new();
    let mut rest = content;
    while let Some(start) = rest.find("[emote:") {
        let tail = &rest[start + 7..];
        let parsed = tail.find(']').and_then(|end| {
            let (id, name) = tail[..end].split_once(':')?;
            (!id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())).then_some((id, name, end))
        });
        let Some((id, name, end)) = parsed else {
            text.push_str(&rest[..start + 7]);
            rest = tail;
            continue;
        };
        text.push_str(&rest[..start]);
        let from = text.len();
        text.push_str(name);
        emotes.push((from..text.len(), format!("https://files.kick.com/emotes/{id}/fullsize")));
        rest = &tail[end + 1..];
    }
    text.push_str(rest);
    (text, emotes)
}

fn to_event(name: &str, data: &Value) -> Option<Event> {
    let notice = |kind: NoticeKind, user: &str, label: String, amount: u32, message: &str| {
        let (text, emotes) = split_emotes(message);
        Event::Message(Message {
            id: id_text(data.get("id")),
            username: user.to_string(),
            color: None,
            text,
            emotes,
            badges: Vec::new(),
            notice: Some((kind, label)),
            amount,
        })
    };
    match name {
        "App\\Events\\ChatMessageEvent" => {
            let sender = data.get("sender")?;
            let (text, emotes) = split_emotes(str_of(data, &["content"]));
            Some(Event::Message(Message {
                id: id_text(data.get("id")),
                username: str_of(sender, &["username"]).to_string(),
                color: parse_color(str_of(sender, &["identity", "color"])),
                text,
                emotes,
                badges: sender
                    .get("identity")
                    .and_then(|i| i.get("badges"))
                    .and_then(Value::as_array)
                    .map(|b| b.iter().filter_map(|b| Some(b.get("type")?.as_str()?.to_string())).collect())
                    .unwrap_or_default(),
                notice: None,
                amount: 0,
            }))
        }
        "App\\Events\\MessageDeletedEvent" => Some(Event::Delete(id_text(data.get("message").and_then(|m| m.get("id"))))),
        "App\\Events\\UserBannedEvent" => Some(Event::Ban(str_of(data, &["user", "username"]).to_string())),
        "App\\Events\\ChatroomClearEvent" => Some(Event::Clear),
        "App\\Events\\SubscriptionEvent" => {
            let user = str_of(data, &["username"]);
            let months = data.get("months").and_then(Value::as_u64).unwrap_or(1).max(1) as u32;
            let label = if months > 1 {
                trf!("{user} se suscribió · {months} meses", "{user} subscribed · {months} months")
            } else {
                trf!("{user} se suscribió", "{user} subscribed")
            };
            Some(notice(NoticeKind::Subscription, user, label, months, ""))
        }
        "App\\Events\\GiftedSubscriptionsEvent" => {
            let user = str_of(data, &["gifter_username"]);
            let count = data.get("gifted_usernames").and_then(Value::as_array).map_or(1, Vec::len).max(1) as u32;
            let label = if count > 1 {
                trf!("{user} regaló {count} suscripciones", "{user} gifted {count} subs")
            } else {
                trf!("{user} regaló una suscripción", "{user} gifted a sub")
            };
            Some(notice(NoticeKind::Gift, user, label, count, ""))
        }
        "App\\Events\\StreamHostEvent" => {
            let user = str_of(data, &["host_username"]);
            let viewers = data.get("number_viewers").and_then(Value::as_u64).unwrap_or(0) as u32;
            let label = trf!("{user} hace host con {viewers} espectadores", "{user} is hosting with {viewers} viewers");
            Some(notice(NoticeKind::Host, user, label, viewers, str_of(data, &["optional_message"])))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_messages_and_emotes() {
        let (text, emotes) = split_emotes("hola [emote:37226:KEKLEO] y [emote:x:no] [emote:1:A]");
        assert_eq!(text, "hola KEKLEO y [emote:x:no] A");
        assert_eq!(emotes, vec![(5..11, "https://files.kick.com/emotes/37226/fullsize".into()), (27..28, "https://files.kick.com/emotes/1/fullsize".into())]);
        let pusher: Value = serde_json::from_str(
            r##"{"event":"App\\Events\\ChatMessageEvent","data":"{\"id\":\"abc\",\"content\":\"hey [emote:1:A]\",\"sender\":{\"username\":\"Pepe\",\"identity\":{\"color\":\"#FF0000\",\"badges\":[{\"type\":\"moderator\"},{\"type\":\"subscriber\",\"count\":3}]}}}"}"##,
        )
        .unwrap();
        let Some(Event::Message(m)) = to_event(pusher["event"].as_str().unwrap(), &event_data(&pusher)) else { panic!() };
        assert_eq!((m.id.as_str(), m.username.as_str(), m.color, m.text.as_str()), ("abc", "Pepe", Some(0xFF0000), "hey A"));
        assert_eq!(m.badges, ["moderator", "subscriber"]);
        let gift = serde_json::json!({ "gifter_username": "Ana", "gifted_usernames": ["a", "b", "c"] });
        let Some(Event::Message(m)) = to_event("App\\Events\\GiftedSubscriptionsEvent", &gift) else { panic!() };
        assert_eq!((m.notice.map(|n| n.0), m.amount), (Some(NoticeKind::Gift), 3));
        let deleted = serde_json::json!({ "id": "e1", "message": { "id": 42 } });
        assert_eq!(to_event("App\\Events\\MessageDeletedEvent", &deleted), Some(Event::Delete("42".into())));
        assert_eq!(slug("https://kick.com/Midudev/"), "midudev");
        let info = parse_channel(&serde_json::json!({ "chatroom": { "id": 7 }, "livestream": { "viewer_count": 120 } }));
        assert_eq!(info, Some(ChannelInfo { chatroom: 7, viewers: Some(120) }));
    }
}

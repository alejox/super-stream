//! Tarjetas de las fuentes que se dibujan en la CPU: texto, cuenta atrás,
//! mensaje destacado del chat, fuente «Chat» y alertas de Twitch. Es la misma
//! maqueta que en macOS (`src/engine/compositor.rs`, `chat_feed.rs` y
//! `twitch_alerts.rs`), con el origen arriba a la izquierda; las pinta
//! `platform::text` con DirectWrite.
//!
//! La interfaz las mide (para dar a la fuente su tamaño real) y el motor las
//! pinta en su hilo de tarjetas.

use crate::config::{
    ChatAccent, ChatBackground, ChatFeed, ChatHighlight, ChatMessage, ChatOverlayStyle, Countdown, CountdownFont, CountdownStyle,
    CountdownWeight, Platform, TwitchAlert, TwitchAlertEvent, TwitchAlertStyle,
};
use crate::i18n::tr;
use platform::text::{Bitmap, Card, Family, Font, Op, measure};
use std::sync::{Arc, LazyLock};

/// Fondo de la tarjeta del chat (y color de la inicial del autor).
const CHAT_BACKGROUND: u32 = 0x101116;
/// Radio de la tarjeta del chat, en proporción al tamaño de letra.
pub const CHAT_RADIUS: f32 = 0.55;
/// Ocupa en el texto el sitio de un emoji con imagen.
const EMOTE: char = '\u{FFFC}';
/// Al principio del texto, deja un hueco para lo que vaya delante.
const LEAD: char = '\u{FFFB}';

/// Un texto ya medido.
struct Block {
    text: String,
    font: Font,
    rgb: u32,
    w: f32,
    h: f32,
}

fn block(text: &str, font: Font, rgb: u32) -> Option<Block> {
    if text.is_empty() {
        return None;
    }
    let (w, h) = measure(text, &font);
    Some(Block { text: text.to_string(), font, rgb, w: w.ceil(), h: h.ceil() })
}

/// Tarjeta en construcción: fondos, imágenes y textos se pintan en ese orden.
struct Builder {
    size: (f32, f32),
    fills: Vec<Op>,
    images: Vec<Op>,
    texts: Vec<Op>,
    /// Sombra de los textos (0 = sin sombra).
    shadow: f32,
}

impl Builder {
    fn new(size: (f32, f32)) -> Self {
        Self { size, fills: Vec::new(), images: Vec::new(), texts: Vec::new(), shadow: 0.0 }
    }

    fn fill(&mut self, rect: [f32; 4], rgb: u32, alpha: f32, radius: f32) {
        self.fills.push(Op::Fill { rect, rgb, alpha, radius, stroke: 0.0 });
    }

    /// Un fondo que ocupa toda la tarjeta.
    fn whole(&mut self, rgb: u32, alpha: f32, radius: f32) {
        self.fill([0.0, 0.0, self.size.0, self.size.1], rgb, alpha, radius);
    }

    /// Un borde de `width` por dentro de toda la tarjeta.
    fn border(&mut self, rgb: u32, width: f32, radius: f32) {
        let half = width / 2.0;
        let rect = [half, half, self.size.0 - width, self.size.1 - width];
        self.fills.push(Op::Fill { rect, rgb, alpha: 1.0, radius: (radius - half).max(0.0), stroke: width });
    }

    fn text(&mut self, block: Block, at: (f32, f32)) {
        self.texts.push(Op::Text { text: block.text, font: block.font, rgb: block.rgb, at, shadow: self.shadow });
    }

    fn image(&mut self, image: Arc<Bitmap>, rect: [f32; 4], radius: f32) {
        self.images.push(Op::Image { image, rect, radius });
    }

    /// `image` entera y centrada en `area`, sin deformarla.
    fn contained(&mut self, image: Arc<Bitmap>, area: [f32; 4]) {
        let (iw, ih) = (image.width.max(1) as f32, image.height.max(1) as f32);
        let scale = (area[2] / iw).min(area[3] / ih);
        let (w, h) = (iw * scale, ih * scale);
        self.image(image, [area[0] + (area[2] - w) / 2.0, area[1] + (area[3] - h) / 2.0, w, h], 0.0);
    }

    fn build(self) -> Card {
        let (w, h) = (self.size.0.ceil().max(1.0) as u32, self.size.1.ceil().max(1.0) as u32);
        let mut ops = self.fills;
        ops.extend(self.images);
        ops.extend(self.texts);
        Card { width: w, height: h, ops }
    }

    /// Pone las líneas de un mensaje, con sus emojis en orden, desde `top` hacia abajo.
    fn add_lines(&mut self, lines: Vec<ChatLine>, emotes: Vec<Option<Arc<Bitmap>>>, left: f32, mut top: f32) {
        let mut emotes = emotes.into_iter();
        for line in lines {
            for (x, part) in line.parts {
                let height = part.as_ref().map_or(line.emote, |block| block.h);
                let at = (left + x, top + ((line.height - height) / 2.0).round());
                match part {
                    Some(block) => self.text(block, at),
                    None => {
                        if let Some(image) = emotes.next().flatten() {
                            self.contained(image, [at.0, at.1, line.emote, line.emote]);
                        }
                    }
                }
            }
            top += line.height;
        }
    }
}

/// Una tarjeta con su sombra alrededor: la tarjeta va desplazada `margin`
/// píxeles hacia dentro de la imagen.
pub struct Shadowed {
    pub card: Card,
    pub margin: f32,
}

/// Añade a `card` (de esquinas `radius`) una sombra difusa como la del
/// compositor de macOS: `blur` de desenfoque, algo caída.
fn with_shadow(card: Card, radius: f32, blur: f32, alpha: f32) -> Shadowed {
    let margin = (blur * 1.5).ceil();
    let (w, h) = (card.width as f32, card.height as f32);
    let shift = |op: Op| match op {
        Op::Fill { rect, rgb, alpha, radius, stroke } => Op::Fill { rect: moved(rect, margin), rgb, alpha, radius, stroke },
        Op::Shadow { rect, radius, blur, alpha } => Op::Shadow { rect: moved(rect, margin), radius, blur, alpha },
        Op::Image { image, rect, radius } => Op::Image { image, rect: moved(rect, margin), radius },
        Op::Text { text, font, rgb, at, shadow } => Op::Text { text, font, rgb, at: (at.0 + margin, at.1 + margin), shadow },
    };
    let mut ops = vec![Op::Shadow { rect: [margin, margin + blur * 0.45, w, h], radius, blur, alpha }];
    ops.extend(card.ops.into_iter().map(shift));
    let side = |v: u32| v + (margin * 2.0) as u32;
    Shadowed { card: Card { width: side(card.width), height: side(card.height), ops }, margin }
}

fn moved(rect: [f32; 4], by: f32) -> [f32; 4] {
    [rect[0] + by, rect[1] + by, rect[2], rect[3]]
}

fn family(font: CountdownFont) -> Family {
    match font {
        CountdownFont::System => Family::System,
        CountdownFont::Mono => Family::Mono,
        CountdownFont::Rounded => Family::Rounded,
        CountdownFont::Serif => Family::Serif,
    }
}

// ---------- Texto ----------

pub fn text_card(text: &str, size: f32, rgb: u32) -> Option<Card> {
    let block = block(text, Font::new(Family::System, size.clamp(4.0, 2000.0), 700), rgb)?;
    let mut card = Builder::new((block.w, block.h));
    card.text(block, (0.0, 0.0));
    Some(card.build())
}

/// Tamaño real de una fuente de texto.
pub fn text_size(text: &str, size: f32) -> Option<(f32, f32)> {
    text_card(text, size, 0xFFFFFF).map(|card| (card.width as f32, card.height as f32))
}

// ---------- Cuenta atrás ----------

fn countdown_font(style: &CountdownStyle) -> Font {
    let weight = match style.weight {
        CountdownWeight::Regular => 400,
        CountdownWeight::Semibold => 600,
        CountdownWeight::Bold => 700,
        CountdownWeight::Black => 900,
    };
    Font { family: family(style.font), size: style.size.clamp(4.0, 2000.0), weight, tabular: true }
}

/// Texto de la cuenta atrás con su caja de fondo opcional (esquinas redondeadas).
pub fn countdown_card(text: &str, style: &CountdownStyle) -> Option<Card> {
    let block = block(text, countdown_font(style), style.rgb)?;
    if !style.background {
        let mut card = Builder::new((block.w, block.h));
        card.text(block, (0.0, 0.0));
        return Some(card.build());
    }
    let pad = style.bg_padding.clamp(0.0, 1000.0).round();
    let (w, h) = (block.w + pad * 2.0, block.h + pad * 2.0);
    let radius = style.bg_radius.max(0.0).min(w.min(h) / 2.0);
    let mut card = Builder::new((w, h));
    card.whole(style.bg_rgb, style.bg_opacity.clamp(0.0, 1.0), radius);
    card.text(block, (pad, pad));
    Some(card.build())
}

/// Tamaño de la caja de una cuenta atrás: el de su texto más ancho (duración
/// completa o texto final).
pub fn countdown_size(countdown: &Countdown) -> Option<(f32, f32)> {
    countdown
        .layout_texts()
        .iter()
        .filter_map(|text| countdown_card(text, &countdown.style))
        .map(|card| (card.width as f32, card.height as f32))
        .reduce(|a, b| (a.0.max(b.0), a.1.max(b.1)))
}

// ---------- Mensajes ----------

/// Imagen de un archivo (foto, emoji) en BGRA premultiplicado. GIF: el primer fotograma.
pub fn decode(bytes: &[u8]) -> Option<Arc<Bitmap>> {
    if bytes.is_empty() {
        return None;
    }
    let image = image::load_from_memory(bytes).ok()?.to_rgba8();
    let (width, height) = image.dimensions();
    let mut bgra = image.into_raw();
    premultiply_to_bgra(&mut bgra);
    Some(Arc::new(Bitmap { width, height, bgra }))
}

/// RGBA sin premultiplicar → BGRA premultiplicado, en el sitio.
pub fn premultiply_to_bgra(rgba: &mut [u8]) {
    for px in rgba.chunks_exact_mut(4) {
        let a = px[3] as u32;
        let (r, g, b) = ((px[0] as u32 * a / 255) as u8, (px[1] as u32 * a / 255) as u8, (px[2] as u32 * a / 255) as u8);
        px[0] = b;
        px[1] = g;
        px[2] = r;
    }
}

/// Inicial del autor para su círculo: la primera letra o cifra del nombre (sin
/// la @ de YouTube), en mayúscula.
fn initial(name: &str) -> Option<String> {
    let name = name.trim();
    let first = name.chars().find(|c| c.is_alphanumeric()).or_else(|| name.chars().next())?;
    Some(first.to_uppercase().collect())
}

/// El texto con `EMOTE` en lugar de cada emoji con imagen, y esas imágenes en
/// orden. Las que no se pueden leer se quedan como texto; las que aún no han
/// llegado (sin bytes), como un hueco.
fn rich_text(message: &str, emotes: &[(std::ops::Range<usize>, Arc<[u8]>)]) -> (String, Vec<Option<Arc<Bitmap>>>) {
    let (mut text, mut images, mut at) = (String::new(), Vec::new(), 0);
    let plain = |part: &str| part.replace([EMOTE, LEAD], "");
    for (range, bytes) in emotes {
        let (Some(before), true) = (message.get(at..range.start), message.is_char_boundary(range.end)) else { continue };
        let image = decode(bytes);
        if image.is_none() && !bytes.is_empty() {
            continue;
        }
        text.push_str(&plain(before));
        text.push(EMOTE);
        images.push(image);
        at = range.end;
    }
    text.push_str(&plain(message.get(at..).unwrap_or_default()));
    (text, images)
}

/// Reparte `text` en líneas que no superan `max` según `measure`. Las palabras
/// más largas que una línea se parten por caracteres; cada corte se busca por
/// bisección (medir es lo que más cuesta).
fn wrap_lines(text: &str, max: f32, mut measure: impl FnMut(&str) -> f32) -> Vec<String> {
    let mut longest = |len: usize, text: &dyn Fn(usize) -> String| {
        let (mut lo, mut hi, mut mid) = (0, len, len);
        while lo < hi {
            if measure(&text(mid)) <= max { lo = mid } else { hi = mid - 1 }
            mid = (lo + hi).div_ceil(2);
        }
        lo
    };
    let mut lines = Vec::new();
    for paragraph in text.lines() {
        let mut words: std::collections::VecDeque<String> = paragraph.split_whitespace().map(String::from).collect();
        while !words.is_empty() {
            let line = |n: usize| words.range(..n).map(String::as_str).collect::<Vec<_>>().join(" ");
            let fit = longest(words.len(), &line);
            if fit > 0 {
                lines.push(line(fit));
                words.drain(..fit);
                continue;
            }
            let chars: Vec<char> = words.pop_front().unwrap_or_default().chars().collect();
            let fit = longest(chars.len(), &|n| chars[..n].iter().collect()).max(1);
            lines.push(chars.iter().take(fit).collect());
            if fit < chars.len() {
                words.push_front(chars[fit..].iter().collect());
            }
        }
    }
    lines
}

fn emote_size(size: f32) -> f32 {
    (size * 1.35).round()
}

/// Línea de un mensaje: textos y emojis (`None`), cada uno con su x.
struct ChatLine {
    parts: Vec<(f32, Option<Block>)>,
    width: f32,
    height: f32,
    /// Lado de sus emojis.
    emote: f32,
}

/// Reparte el texto de un mensaje (ver `rich_text`) en líneas de como mucho
/// `max` píxeles. Si empieza por `LEAD`, deja ahí un hueco de ancho `lead`.
fn chat_lines(text: &str, size: f32, max: f32, lead: f32, block: impl Fn(&str) -> Option<Block>) -> Vec<ChatLine> {
    let (emote, space) = (emote_size(size), (size * 0.28).round());
    let place = |line: &str| {
        let (line, mut x) = line.strip_prefix(LEAD).map_or((line, 0.0), |rest| (rest, lead));
        let mut parts = Vec::new();
        for (i, part) in line.split(EMOTE).enumerate() {
            if i > 0 {
                parts.push((x, None));
                x += emote;
            }
            let word = part.trim();
            if part.starts_with(' ') {
                x += space;
            }
            if let Some(block) = block(word) {
                let width = block.w;
                parts.push((x, Some(block)));
                x += width;
                if part.ends_with(' ') {
                    x += space;
                }
            }
        }
        (parts, x)
    };
    wrap_lines(text, max, |line| place(line).1)
        .iter()
        .map(|line| {
            let (parts, width) = place(line);
            let height = parts.iter().map(|(_, part)| part.as_ref().map_or(emote, |b| b.h)).fold(0.0, f32::max);
            ChatLine { width: width.ceil(), height, parts, emote }
        })
        .filter(|line| line.width > 0.0)
        .collect()
}

/// Tarjeta del mensaje destacado: cabecera con la foto del autor (o un círculo
/// de su color con su inicial) y su nombre, y debajo el texto partido en
/// líneas de como mucho `max_width` píxeles, sobre una caja redondeada oscura.
/// Lleva la sombra alrededor.
pub fn chat_card(chat: &ChatHighlight, style: &ChatOverlayStyle, max_width: f32) -> Option<Shadowed> {
    let size = style.size.clamp(8.0, 400.0);
    let (pad_x, pad_y) = ((size * 0.7).round(), (size * 0.6).round());
    let avatar = (size * 1.2).round();
    let (beside, below) = ((size * 0.35).round(), (size * 0.35).round());
    let name_font = Font::new(Family::System, size * 0.8, 700);
    let initial_font = Font::new(Family::System, size * 0.62, 700);
    let text_font = Font::new(Family::System, size, 500);
    let inner = (max_width - pad_x * 2.0).max(size * 4.0);
    let (background, text_color) = chat.background.map_or((CHAT_BACKGROUND, 0xFFFFFF), |rgb| (rgb, chat.color));
    let name = block(chat.name.trim(), name_font, chat.color);
    let (text, emotes) = rich_text(&chat.text, &chat.emotes);
    let lines = chat_lines(&text, size, inner, 0.0, |text| block(text, text_font, text_color));
    if name.is_none() && lines.is_empty() {
        return None;
    }
    let (header_w, header_h) = name.as_ref().map_or((0.0, 0.0), |name| (avatar + beside + name.w, avatar.max(name.h)));
    let lines_w = lines.iter().map(|line| line.width).fold(0.0, f32::max);
    let lines_h: f32 = lines.iter().map(|line| line.height).sum();
    let spacing = if name.is_some() && !lines.is_empty() { below } else { 0.0 };
    let (w, h) = ((header_w.max(lines_w) + pad_x * 2.0).ceil(), (header_h + spacing + lines_h + pad_y * 2.0).ceil());
    let radius = size * CHAT_RADIUS;
    let mut card = Builder::new((w, h));
    // El color de un Super Chat, sin transparencia para que sea el suyo.
    card.whole(background, if chat.background.is_some() { 1.0 } else { 0.92 }, radius);
    if let Some(name) = name {
        let circle_top = pad_y + ((header_h - avatar) / 2.0).round();
        let circle = [pad_x, circle_top, avatar, avatar];
        card.fill(circle, chat.color, 1.0, avatar / 2.0);
        if let Some(image) = chat.avatar.as_deref().and_then(decode) {
            card.image(image, circle, avatar / 2.0);
        } else if let Some(letter) = initial(&chat.name).and_then(|c| block(&c, initial_font, background)) {
            let at = (pad_x + ((avatar - letter.w) / 2.0).round(), circle_top + ((avatar - letter.h) / 2.0).round());
            card.text(letter, at);
        }
        let at = (pad_x + avatar + beside, pad_y + ((header_h - name.h) / 2.0).round());
        card.text(name, at);
    }
    card.add_lines(lines, emotes, pad_x, pad_y + header_h + spacing);
    let blur = (size * 0.6).clamp(6.0, 48.0);
    Some(with_shadow(card.build(), radius, blur, 0.45))
}

// ---------- Alertas de Twitch ----------

/// Tarjeta de la alerta: la foto del autor (o un círculo de su color con su
/// inicial), su nombre y qué ha hecho, y debajo su mensaje. Lleva la sombra.
pub fn alert_card(alert: &TwitchAlert, style: &TwitchAlertStyle, max_width: f32) -> Option<Shadowed> {
    let size = style.size.clamp(8.0, 400.0);
    let (pad_x, pad_y) = ((size * 0.7).round(), (size * 0.6).round());
    let avatar = (size * 1.9).round();
    let (beside, below) = ((size * 0.45).round(), (size * 0.4).round());
    let family = family(style.font);
    let name_font = Font::new(family, size, 700);
    let title_font = Font::new(family, size * 0.62, 600);
    let text_size = size * 0.72;
    let text_font = Font::new(family, text_size, 500);
    let initial_font = Font::new(Family::System, size * 0.95, 700);
    let name = block(alert.name.trim(), name_font, style.rgb)?;
    let icon = match alert.event {
        TwitchAlertEvent::Subscription | TwitchAlertEvent::Resubscription => "⭐",
        TwitchAlertEvent::Gift => "🎁",
    };
    let title = block(&format!("{icon} {}", alert.title.trim()), title_font, style.rgb);
    let (title_w, title_h) = title.as_ref().map_or((0.0, 0.0), |t| (t.w, t.h));
    let header_h = avatar.max(name.h + title_h);
    let header_w = avatar + beside + name.w.max(title_w);
    let (text, emotes) = if style.message { rich_text(&alert.text, &alert.emotes) } else { Default::default() };
    let inner = (max_width - pad_x * 2.0).max(size * 4.0);
    let lines = chat_lines(&text, text_size, inner, 0.0, |text| block(text, text_font, style.rgb));
    let lines_w = lines.iter().map(|line| line.width).fold(0.0, f32::max);
    let lines_h: f32 = lines.iter().map(|line| line.height).sum();
    let spacing = if lines.is_empty() { 0.0 } else { below };
    let (w, h) = ((header_w.max(lines_w) + pad_x * 2.0).ceil(), (header_h + spacing + lines_h + pad_y * 2.0).ceil());
    let alpha = style.bg_opacity.clamp(0.0, 1.0);
    let radius = size * CHAT_RADIUS;
    let mut card = Builder::new((w, h));
    card.whole(style.bg_rgb, alpha, radius);
    let circle_top = pad_y + ((header_h - avatar) / 2.0).round();
    let circle = [pad_x, circle_top, avatar, avatar];
    card.fill(circle, alert.color, 1.0, avatar / 2.0);
    if let Some(image) = alert.avatar.as_deref().and_then(decode) {
        card.image(image, circle, avatar / 2.0);
    } else if let Some(letter) = initial(&alert.name).and_then(|c| block(&c, initial_font, CHAT_BACKGROUND)) {
        let at = (pad_x + ((avatar - letter.w) / 2.0).round(), circle_top + ((avatar - letter.h) / 2.0).round());
        card.text(letter, at);
    }
    // Nombre y título, juntos y centrados junto al círculo.
    let left = pad_x + avatar + beside;
    let top = pad_y + ((header_h - name.h - title_h) / 2.0).round();
    let name_h = name.h;
    card.text(name, (left, top));
    if let Some(title) = title {
        card.text(title, (left, top + name_h));
    }
    card.add_lines(lines, emotes, pad_x, pad_y + header_h + spacing);
    let blur = (size * 0.6).clamp(6.0, 48.0);
    Some(with_shadow(card.build(), radius, blur, 0.45 * alpha))
}

// ---------- Fuente «Chat» ----------

/// Logos de las plataformas, ya descodificados.
static LOGOS: LazyLock<[(Platform, Option<Arc<Bitmap>>); 3]> = LazyLock::new(|| {
    [
        (Platform::Twitch, decode(include_bytes!("../../../resources/platforms/twitch.png"))),
        (Platform::YouTube, decode(include_bytes!("../../../resources/platforms/youtube.png"))),
        (Platform::Kick, decode(include_bytes!("../../../resources/platforms/kick.png"))),
    ]
});

fn logo(platform: Platform) -> Option<Arc<Bitmap>> {
    LOGOS.iter().find(|(p, _)| *p == platform).and_then(|(_, logo)| logo.clone())
}

/// Un mensaje de la fuente «Chat»: el logo de su plataforma, el nombre y el
/// texto seguido, en líneas de como mucho `width` píxeles.
pub fn message_card(message: &ChatMessage, style: &ChatFeed, width: f32) -> Option<Card> {
    let chat = &message.content;
    let size = style.size.clamp(6.0, 400.0);
    // Un Super Chat lleva siempre su color.
    let fill = match (chat.background, style.background) {
        (Some(rgb), _) => Some((rgb, 1.0)),
        (None, ChatBackground::Bubbles) => Some((style.bg_rgb, style.bg_opacity)),
        (None, _) => None,
    };
    let (text_rgb, name_rgb) = match chat.background {
        Some(_) => (chat.color, chat.color),
        None => (style.rgb, style.name_rgb.unwrap_or(chat.color)),
    };
    let shadow = if style.shadow && chat.background.is_none() { size * 0.2 } else { 0.0 };
    // El panel lleva el borde él solo.
    let accent = match style.accent {
        ChatAccent::Border if style.background == ChatBackground::Panel => ChatAccent::None,
        accent => accent,
    };
    let stroke = (size * 0.08).round().max(2.0);
    // Sin fondo ni borde, sólo el hueco para que la sombra no se corte.
    let (pad_x, pad_y) = match (fill, accent) {
        (Some(_), _) | (None, ChatAccent::Border) => ((size * 0.5).round(), (size * 0.32).round()),
        _ => (shadow.ceil(), (shadow * 0.75).ceil()),
    };
    // La barra va delante del contenido.
    let bar = (size * 0.14).round().max(3.0);
    let left = match accent {
        ChatAccent::Bar => pad_x + bar + (size * 0.35).round(),
        _ => pad_x,
    };
    let family = family(style.font);
    let (font, bold) = (Font::new(family, size, 400), Font::new(family, size, 700));
    let logo = if style.logos { logo(message.platform) } else { None };
    let name = block(chat.name.trim(), bold, name_rgb);
    let logo_size = (size * 0.9).round();
    let name_x = if logo.is_some() { logo_size + (size * 0.3).round() } else { 0.0 };
    let (name_w, name_h) = name.as_ref().map_or((0.0, 0.0), |name| (name.w, name.h));
    let lead = name_x + name_w + (size * 0.12).round();

    let (text, emotes) = rich_text(&chat.text, &chat.emotes);
    let inner = (width - left - pad_x).max(size);
    let mut lines = chat_lines(&format!("{LEAD} {text}"), size, inner, lead, |text| block(text, font, text_rgb));
    let first = lines.first_mut()?;
    first.height = first.height.max(name_h).max(if logo.is_some() { logo_size } else { 0.0 });
    let first = first.height;
    let w = (lines.iter().map(|line| line.width).fold(0.0, f32::max) + left + pad_x).min(width).ceil();
    let h = (lines.iter().map(|line| line.height).sum::<f32>() + pad_y * 2.0).ceil();

    let radius = style.bg_radius;
    let mut card = Builder::new((w, h));
    card.shadow = shadow;
    if let Some((rgb, alpha)) = fill {
        card.whole(rgb, alpha, radius);
    }
    match accent {
        ChatAccent::Border => card.border(style.accent_rgb, stroke, radius),
        ChatAccent::Bar => card.fill([pad_x, pad_y, bar, (h - pad_y * 2.0).max(bar)], style.accent_rgb, 1.0, bar / 2.0),
        ChatAccent::None => {}
    }
    // Centrados en la primera línea.
    let at = |x: f32, height: f32| (left + x, pad_y + ((first - height) / 2.0).round());
    if let Some(logo) = logo {
        let (x, y) = at(0.0, logo_size);
        card.contained(logo, [x, y, logo_size, logo_size]);
    }
    if let Some(name) = name {
        let position = at(name_x, name.h);
        card.text(name, position);
    }
    card.add_lines(lines, emotes, left, pad_y);
    Some(card.build())
}

/// El fondo de la fuente «Chat» con estilo «Panel», del tamaño de la fuente.
pub fn panel_card(style: &ChatFeed, size: (u32, u32)) -> Card {
    let mut card = Builder::new((size.0 as f32, size.1 as f32));
    card.whole(style.bg_rgb, style.bg_opacity.clamp(0.0, 1.0), style.bg_radius);
    if style.accent == ChatAccent::Border {
        let mut border = Builder::new(card.size);
        border.border(style.accent_rgb, (style.size * 0.08).round().max(2.0), style.bg_radius);
        // El borde, con la misma transparencia que el panel.
        for op in border.fills {
            if let Op::Fill { rect, rgb, radius, stroke, .. } = op {
                card.fills.push(Op::Fill { rect, rgb, alpha: style.bg_opacity.clamp(0.0, 1.0), radius, stroke });
            }
        }
    }
    card.build()
}

/// Lo que se ve al colocar la fuente y elegir su estilo si el chat está vacío,
/// en el idioma de la interfaz. Nunca sale en el directo ni en la grabación.
pub fn sample_messages() -> Vec<ChatMessage> {
    [
        (Platform::Twitch, "ana_dev", 0xFF8FB1, tr("¡Hola a todos! 👋", "Hi everyone! 👋")),
        (Platform::YouTube, "@carlos", 0x7FB2FF, tr("¿Qué toca hoy?", "What's on today?")),
        (Platform::Twitch, "lucia", 0x6FE3C1, tr("Qué ganas de empezar 🔥", "Can't wait to get started 🔥")),
        (
            Platform::YouTube,
            "@pablo",
            0xFFC46B,
            tr("Se ve y se oye perfecto, gracias por el directo", "Looks and sounds perfect, thanks for the stream"),
        ),
        (Platform::Twitch, "marta", 0xC4A1FF, tr("Saludos desde Barcelona", "Greetings from Barcelona")),
        (
            Platform::YouTube,
            tr("@ejemplo", "@example"),
            0xFF9D7A,
            tr(
                "Así se verá tu chat. Estos mensajes no salen en el directo.",
                "This is how your chat will look. These messages never go out on stream.",
            ),
        ),
    ]
    .into_iter()
    .zip(1..)
    .map(|((platform, name, color, text), key)| ChatMessage {
        platform,
        content: ChatHighlight { key, name: name.into(), color, text: text.into(), ..Default::default() },
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_words_and_splits_long_ones() {
        let lines = wrap_lines("hola mundo superlargo", 6.0, |t| t.chars().count() as f32);
        assert_eq!(lines, vec!["hola", "mundo", "superl", "argo"]);
    }

    #[test]
    fn emotes_leave_their_place() {
        let (text, images) = rich_text("hi Kappa there", &[(3..8, Arc::from(Vec::new()))]);
        assert_eq!(text, format!("hi {EMOTE} there"));
        assert_eq!(images.len(), 1);
    }
}

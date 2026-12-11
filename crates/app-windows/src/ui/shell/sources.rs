//! Fuentes que se dibujan en la app: texto, cuenta atrás (también reloj y
//! espectadores), «Chat», «Chat individual» y «Alertas de Twitch». Se añaden
//! desde el + de Fuentes y se editan con el lápiz de su fila, con las mismas
//! opciones principales que en macOS.

use super::{Shell, labelled};
use crate::config::{
    ChatFeed, ChatOverlayStyle, ChatPlatforms, Countdown, CountdownFormat, CountdownMode, SourceKind, TwitchAlertStyle, now_ms,
};
use crate::i18n::tr;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Selectable as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;
use std::collections::HashMap;

/// Una entrada del menú: nombre, icono y la fuente que crea.
type MenuItem = (&'static str, &'static str, fn() -> SourceKind);

/// Las que se pueden añadir desde el menú, con su nombre y su icono.
pub(super) fn menu() -> Vec<MenuItem> {
    vec![
        (tr("Texto…", "Text…"), "type", || SourceKind::Text { text: tr("Tu texto", "Your text").into(), size: 72.0, rgb: 0xFFFFFF }),
        (tr("Cuenta atrás…", "Countdown…"), "timer", || SourceKind::Countdown(Countdown::default())),
        (tr("Reloj…", "Clock…"), "timer", || SourceKind::Countdown(Countdown::clock())),
        (tr("Espectadores…", "Viewers…"), "users", || SourceKind::Countdown(Countdown::viewers())),
        (tr("Chat…", "Chat…"), "messages-square", || SourceKind::ChatFeed(ChatFeed::default())),
        (tr("Mensaje del chat en pantalla…", "On-screen chat message…"), "message-square", || SourceKind::Chat(ChatOverlayStyle::default())),
        (tr("Alertas de Twitch…", "Twitch alerts…"), "gift", || SourceKind::TwitchAlerts(TwitchAlertStyle::default())),
    ]
}

/// ¿Tiene editor propio (el lápiz de su fila)?
pub(super) fn editable(kind: &SourceKind) -> bool {
    matches!(
        kind,
        SourceKind::Text { .. }
            | SourceKind::Countdown(_)
            | SourceKind::Chat(_)
            | SourceKind::ChatFeed(_)
            | SourceKind::TwitchAlerts(_)
            | SourceKind::Video { .. }
    )
}

fn default_name(kind: &SourceKind) -> String {
    match kind {
        SourceKind::Text { text, .. } => text.chars().take(24).collect(),
        SourceKind::Countdown(c) => c.mode.label().to_string(),
        SourceKind::Chat(_) => tr("Mensaje del chat", "Chat message").into(),
        SourceKind::ChatFeed(_) => "Chat".into(),
        SourceKind::TwitchAlerts(_) => tr("Alertas de Twitch", "Twitch alerts").into(),
        SourceKind::Video { path, .. } => {
            std::path::Path::new(path).file_stem().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| tr("Vídeo", "Video").into())
        }
        _ => String::new(),
    }
}

fn hex(rgb: u32) -> String {
    format!("#{:06X}", rgb & 0xFFFFFF)
}

/// «#RRGGBB», «RRGGBB» o «#RGB».
fn parse_hex(text: &str) -> Option<u32> {
    let text = text.trim().trim_start_matches('#');
    match text.len() {
        6 => u32::from_str_radix(text, 16).ok(),
        3 => {
            let short = u32::from_str_radix(text, 16).ok()?;
            let (r, g, b) = (short >> 8 & 0xF, short >> 4 & 0xF, short & 0xF);
            Some((r * 17) << 16 | (g * 17) << 8 | (b * 17))
        }
        _ => None,
    }
}

/// «5:00», «1:02:03» o «90» (segundos).
fn parse_duration(text: &str) -> Option<u64> {
    let mut secs = 0u64;
    let parts: Vec<&str> = text.trim().split(':').collect();
    if parts.is_empty() || parts.len() > 3 {
        return None;
    }
    for part in parts {
        secs = secs.checked_mul(60)?.checked_add(part.trim().parse::<u64>().ok()?)?;
    }
    Some(secs.min(crate::config::COUNTDOWN_MAX_SECS))
}

fn format_duration(secs: u64) -> String {
    CountdownFormat::Auto.format(secs)
}

fn hint(text: impl Into<SharedString>) -> Div {
    div().text_xs().text_color(gpui_kit::rgb(0x8291AD)).child(text.into())
}

/// Un interruptor con su texto que cambia `draft`.
fn toggle(id: &'static str, label: &'static str, on: bool, draft: &Entity<SourceKind>, set: fn(&mut SourceKind, bool)) -> impl IntoElement {
    let draft = draft.clone();
    h_flex().gap_2().items_center().child(Switch::new(id).small().checked(on).on_change(move |on: &bool, _, cx| {
        let on = *on;
        draft.update(cx, |kind, cx| {
            set(kind, on);
            cx.notify();
        });
    })).child(div().text_sm().child(label))
}

/// Botones para elegir una opción que cambia `draft`.
fn choices<T: Copy + PartialEq + 'static>(
    id: &'static str,
    options: Vec<(String, T)>,
    current: T,
    draft: &Entity<SourceKind>,
    set: fn(&mut SourceKind, T),
) -> impl IntoElement {
    h_flex().gap_1().flex_wrap().children(options.into_iter().enumerate().map(|(ix, (label, value))| {
        let draft = draft.clone();
        Button::new((id, ix)).outline().small().label(label).selected(value == current).on_click(move |_, _, cx| {
            draft.update(cx, |kind, cx| {
                set(kind, value);
                cx.notify();
            });
        })
    }))
}

impl Shell {
    /// Añade (`id` vacío, con `kind` de partida) o edita una de estas fuentes.
    pub(super) fn edit_card(&mut self, id: Option<u64>, kind: SourceKind, window: &mut Window, cx: &mut Context<Self>) {
        let existing = id.and_then(|id| self.config.active_scene().sources.iter().find(|s| s.id == id)).map(|s| (s.name.clone(), s.kind.clone()));
        if id.is_some() && existing.is_none() {
            return;
        }
        let (name, kind) = existing.unwrap_or_else(|| (default_name(&kind), kind));
        let mut field = |value: String, cx: &mut Context<Self>| cx.new(|cx| InputState::new(window, cx).default_value(value));
        // Campos de texto (los interruptores y las opciones van en `draft`).
        let mut inputs: HashMap<&'static str, Entity<InputState>> = HashMap::new();
        inputs.insert("name", field(name, cx));
        match &kind {
            SourceKind::Text { text, size, rgb } => {
                inputs.insert("text", field(text.clone(), cx));
                inputs.insert("size", field(size.to_string(), cx));
                inputs.insert("rgb", field(hex(*rgb), cx));
            }
            SourceKind::Countdown(c) => {
                inputs.insert("duration", field(format_duration(c.duration_secs), cx));
                inputs.insert("prefix", field(c.style.prefix.clone(), cx));
                inputs.insert("end", field(c.style.end_text.clone(), cx));
                inputs.insert("size", field(c.style.size.to_string(), cx));
                inputs.insert("rgb", field(hex(c.style.rgb), cx));
                inputs.insert("bg", field(hex(c.style.bg_rgb), cx));
            }
            SourceKind::Chat(style) => {
                inputs.insert("size", field(style.size.to_string(), cx));
            }
            SourceKind::ChatFeed(style) => {
                inputs.insert("size", field(style.size.to_string(), cx));
            }
            SourceKind::TwitchAlerts(style) => {
                inputs.insert("size", field(style.size.to_string(), cx));
                inputs.insert("duration", field(style.duration_secs.to_string(), cx));
            }
            SourceKind::Video { .. } => {}
            _ => return,
        }
        let draft = cx.new(|_| kind.clone());
        let shell = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, cx| {
            let kind = draft.read(cx).clone();
            let input = |key: &str| Input::new(&inputs[key]);
            let mut body = v_flex().gap_2().child(labelled(tr("Nombre", "Name"), input("name")));
            let title = match &kind {
                SourceKind::Text { .. } => {
                    body = body.child(labelled(tr("Texto", "Text"), input("text"))).child(
                        h_flex()
                            .gap_2()
                            .child(div().flex_1().child(labelled(tr("Tamaño", "Size"), input("size"))))
                            .child(div().flex_1().child(labelled(tr("Color", "Color"), input("rgb")))),
                    );
                    tr("Texto", "Text")
                }
                SourceKind::Countdown(c) => {
                    if c.is_timer() {
                        body = body
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(div().flex_1().child(labelled(tr("Duración (m:ss)", "Duration (m:ss)"), input("duration"))))
                                    .child(div().flex_1().child(labelled(tr("Al terminar", "When it ends"), input("end")))),
                            )
                            .child(choices(
                                "cd-format",
                                CountdownFormat::ALL.iter().map(|f| (f.label().to_string(), *f)).collect(),
                                c.style.format,
                                &draft,
                                |k, f| {
                                    if let SourceKind::Countdown(c) = k {
                                        c.style.format = f;
                                    }
                                },
                            ))
                            .child(toggle("cd-auto", tr("Empezar al mostrarse", "Start when shown"), c.auto_start, &draft, |k, on| {
                                if let SourceKind::Countdown(c) = k {
                                    c.auto_start = on;
                                    c.auto_reset = on;
                                }
                            }));
                    } else if c.mode == CountdownMode::Clock {
                        let seconds = c.style.format == CountdownFormat::HoursMinutesSeconds;
                        body = body.child(toggle("cd-seconds", tr("Con segundos", "With seconds"), seconds, &draft, |k, on| {
                            if let SourceKind::Countdown(c) = k {
                                c.style.format = if on { CountdownFormat::HoursMinutesSeconds } else { CountdownFormat::Auto };
                            }
                        }));
                    }
                    body = body
                        .child(labelled(tr("Texto delante", "Text before"), input("prefix")))
                        .child(
                            h_flex()
                                .gap_2()
                                .child(div().flex_1().child(labelled(tr("Tamaño", "Size"), input("size"))))
                                .child(div().flex_1().child(labelled(tr("Color", "Color"), input("rgb"))))
                                .child(div().flex_1().child(labelled(tr("Fondo", "Background"), input("bg")))),
                        )
                        .child(toggle("cd-bg", tr("Caja de fondo", "Background box"), c.style.background, &draft, |k, on| {
                            if let SourceKind::Countdown(c) = k {
                                c.style.background = on;
                            }
                        }));
                    if c.mode == CountdownMode::Viewers {
                        body = body.child(hint(tr(
                            "Suma los espectadores de Twitch y YouTube mientras estás en directo.",
                            "Adds up your Twitch and YouTube viewers while you're live.",
                        )));
                    }
                    c.mode.label()
                }
                SourceKind::Chat(_) => {
                    body = body.child(labelled(tr("Tamaño de letra", "Font size"), input("size"))).child(hint(tr(
                        "En el chat, pasa el ratón por un mensaje y pulsa el botón de la pantalla para mostrarlo en el directo.",
                        "In the chat, hover over a message and press the screen button to show it on stream.",
                    )));
                    tr("Mensaje del chat en pantalla", "On-screen chat message")
                }
                SourceKind::ChatFeed(style) => {
                    let preset = ChatFeed::PRESETS.iter().position(|(_, preset)| style.with_preset(*preset) == *style);
                    body = body
                        .child(
                            v_flex().gap_1().child(hint(tr("Estilo", "Style"))).child(choices(
                                "feed-preset",
                                ChatFeed::PRESETS.iter().enumerate().map(|(ix, (name, _))| (name.to_string(), Some(ix))).collect(),
                                preset,
                                &draft,
                                |k, ix| {
                                    if let (SourceKind::ChatFeed(style), Some(ix)) = (k, ix) {
                                        *style = style.with_preset(ChatFeed::PRESETS[ix].1);
                                    }
                                },
                            )),
                        )
                        .child(v_flex().gap_1().child(hint(tr("Plataformas", "Platforms"))).child(choices(
                            "feed-platforms",
                            [ChatPlatforms::Both, ChatPlatforms::Twitch, ChatPlatforms::YouTube].iter().map(|p| (p.label().to_string(), *p)).collect(),
                            style.platforms,
                            &draft,
                            |k, p| {
                                if let SourceKind::ChatFeed(style) = k {
                                    style.platforms = p;
                                }
                            },
                        )))
                        .child(labelled(tr("Tamaño de letra", "Font size"), input("size")))
                        .child(toggle("feed-logos", tr("Logo de la plataforma", "Platform logo"), style.logos, &draft, |k, on| {
                            if let SourceKind::ChatFeed(style) = k {
                                style.logos = on;
                            }
                        }))
                        .child(hint(tr(
                            "Sin mensajes, se ven unos de ejemplo para colocarla; nunca salen en el directo.",
                            "With no messages, sample ones show so you can place it; they never go out on stream.",
                        )));
                    "Chat"
                }
                SourceKind::TwitchAlerts(style) => {
                    let chat = shell.upgrade().map(|s| s.read(cx).chat.clone());
                    body = body
                        .child(
                            h_flex()
                                .gap_2()
                                .child(div().flex_1().child(labelled(tr("Tamaño de letra", "Font size"), input("size"))))
                                .child(div().flex_1().child(labelled(tr("Segundos a la vista", "Seconds on screen"), input("duration")))),
                        )
                        .child(toggle("alert-subs", tr("Suscripciones", "Subscriptions"), style.subscriptions, &draft, |k, on| {
                            if let SourceKind::TwitchAlerts(s) = k {
                                s.subscriptions = on;
                            }
                        }))
                        .child(toggle("alert-resubs", tr("Renovaciones", "Resubscriptions"), style.resubscriptions, &draft, |k, on| {
                            if let SourceKind::TwitchAlerts(s) = k {
                                s.resubscriptions = on;
                            }
                        }))
                        .child(toggle("alert-gifts", tr("Regalos", "Gifts"), style.gifts, &draft, |k, on| {
                            if let SourceKind::TwitchAlerts(s) = k {
                                s.gifts = on;
                            }
                        }))
                        .child(toggle("alert-message", tr("Su mensaje", "Their message"), style.message, &draft, |k, on| {
                            if let SourceKind::TwitchAlerts(s) = k {
                                s.message = on;
                            }
                        }))
                        .child(
                            h_flex().gap_2().items_center().child(
                                Button::new("alert-test").outline().small().label(tr("Probar", "Test")).on_click(move |_, _, cx| {
                                    if let Some(chat) = &chat {
                                        chat.update(cx, |chat, cx| chat.test_alert(cx));
                                    }
                                }),
                            ).child(hint(tr(
                                "La prueba sólo se ve en el preview y nunca mientras emites o grabas. En Windows las alertas salen en todos los destinos.",
                                "The test only shows in the preview, never while you stream or record. On Windows, alerts go to every destination.",
                            ))),
                        );
                    tr("Alertas de Twitch", "Twitch alerts")
                }
                SourceKind::Video { path, looping, muted } => {
                    body = body
                        .child(hint(path.clone()))
                        .child(toggle("video-loop", tr("Repetir en bucle", "Loop"), *looping, &draft, |k, on| {
                            if let SourceKind::Video { looping, .. } = k {
                                *looping = on;
                            }
                        }))
                        .child(toggle("video-mute", tr("Silenciar", "Mute"), *muted, &draft, |k, on| {
                            if let SourceKind::Video { muted, .. } = k {
                                *muted = on;
                            }
                        }))
                        .child(hint(tr(
                            "Su sonido va a la emisión y a la grabación. Oculto no se reproduce: al mostrarlo empieza desde el principio. Sin bucle, se queda en el último fotograma.",
                            "Its sound goes to the stream and the recording. Hidden, it doesn't play: when shown it starts from the beginning. Without loop, it stays on the last frame.",
                        )));
                    tr("Vídeo", "Video")
                }
                _ => "",
            };
            let (inputs, draft, shell) = (inputs.clone(), draft.clone(), shell.clone());
            dialog
                .title(if id.is_some() { title.to_string() } else { trf!("Añadir: {title}", "Add: {title}") })
                .w(px(540.))
                .child(body)
                .footer(
                    DialogFooter::new()
                        .child(DialogClose::new().trigger(|b: Button| b.label(tr("Cancelar", "Cancel"))))
                        .child(DialogAction::new().child(Button::new("card-ok").primary().label(if id.is_some() {
                            tr("Guardar", "Save")
                        } else {
                            tr("Añadir", "Add")
                        }))),
                )
                .on_ok(move |_, _, cx| {
                    let value = |key: &str| inputs.get(key).map(|i| i.read(cx).value().to_string()).unwrap_or_default();
                    let number = |key: &str, fallback: f32, range: std::ops::RangeInclusive<f32>| {
                        value(key).trim().replace(',', ".").parse::<f32>().map_or(fallback, |v| v.clamp(*range.start(), *range.end()))
                    };
                    let mut kind = draft.read(cx).clone();
                    match &mut kind {
                        SourceKind::Text { text, size, rgb } => {
                            *text = value("text");
                            *size = number("size", *size, 4.0..=2000.0);
                            *rgb = parse_hex(&value("rgb")).unwrap_or(*rgb);
                        }
                        SourceKind::Countdown(c) => {
                            if c.is_timer() {
                                c.duration_secs = parse_duration(&value("duration")).unwrap_or(c.duration_secs);
                                c.style.end_text = value("end");
                            }
                            c.style.prefix = value("prefix");
                            c.style.size = number("size", c.style.size, 4.0..=2000.0);
                            c.style.rgb = parse_hex(&value("rgb")).unwrap_or(c.style.rgb);
                            c.style.bg_rgb = parse_hex(&value("bg")).unwrap_or(c.style.bg_rgb);
                        }
                        SourceKind::Chat(style) => style.size = number("size", style.size, 8.0..=400.0),
                        SourceKind::ChatFeed(style) => style.size = number("size", style.size, 6.0..=400.0),
                        SourceKind::TwitchAlerts(style) => {
                            style.size = number("size", style.size, 8.0..=400.0);
                            let (lo, hi) = (*TwitchAlertStyle::DURATION_SECS.start(), *TwitchAlertStyle::DURATION_SECS.end());
                            style.duration_secs = number("duration", style.duration_secs as f32, lo as f32..=hi as f32).round() as u32;
                        }
                        _ => {}
                    }
                    if matches!(&kind, SourceKind::Text { text, .. } if text.trim().is_empty()) {
                        return false;
                    }
                    let name = value("name").trim().to_string();
                    let name = if name.is_empty() { default_name(&kind) } else { name };
                    shell.update(cx, |this, cx| this.save_card(id, name, kind, cx)).ok();
                    true
                })
        });
    }

    fn save_card(&mut self, id: Option<u64>, name: String, kind: SourceKind, cx: &mut Context<Self>) {
        let size = match &kind {
            SourceKind::Text { text, size, .. } => crate::cards::text_size(text, *size),
            SourceKind::Countdown(c) => crate::cards::countdown_size(c),
            _ => None,
        };
        let Some(id) = id else {
            let mut source = self.config.new_source(name, kind);
            if let Some((w, h)) = size {
                // A su tamaño real, en el mismo centro que le dio el núcleo.
                let (cx_, cy) = (source.x + source.w / 2.0, source.y + source.h / 2.0);
                (source.w, source.h) = (w, h);
                if matches!(source.kind, SourceKind::Countdown(_)) {
                    (source.x, source.y) = ((cx_ - w / 2.0).round(), (cy - h / 2.0).round());
                }
            }
            if let (Some((w, h)), Some(layout)) = (size, source.vertical.as_mut()) {
                fit_center(layout, w, h);
            }
            if let SourceKind::Countdown(c) = &mut source.kind {
                // Una cuenta nueva se ve ya en marcha si así está configurada.
                c.on_shown(now_ms());
            }
            self.selected_source = Some(source.id);
            self.config.active_scene_mut().sources.push(source);
            self.scene_changed(cx);
            return;
        };
        if let Some(source) = self.config.active_scene_mut().sources.iter_mut().find(|s| s.id == id) {
            if let (SourceKind::Countdown(old), SourceKind::Countdown(new)) = (&source.kind, &kind)
                && old.duration_secs == new.duration_secs
            {
                // Editar el estilo no la para ni la reinicia.
                let state = old.state;
                source.kind = kind.clone();
                if let SourceKind::Countdown(c) = &mut source.kind {
                    c.state = state;
                }
            } else {
                source.kind = kind;
            }
            source.name = name;
            if let Some((w, h)) = size {
                // Mismo centro, tamaño real.
                let (cx_, cy) = (source.x + source.w / 2.0, source.y + source.h / 2.0);
                (source.w, source.h) = (w, h);
                (source.x, source.y) = ((cx_ - w / 2.0).round(), (cy - h / 2.0).round());
                if let Some(layout) = source.vertical.as_mut() {
                    fit_center(layout, w, h);
                }
            }
        }
        self.scene_changed(cx);
    }

    /// Arranca o para una cuenta atrás.
    pub(super) fn toggle_countdown(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(SourceKind::Countdown(c)) = self.config.active_scene_mut().sources.iter_mut().find(|s| s.id == id).map(|s| &mut s.kind) {
            c.toggle(now_ms());
        }
        self.scene_changed(cx);
    }

    pub(super) fn reset_countdown(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(SourceKind::Countdown(c)) = self.config.active_scene_mut().sources.iter_mut().find(|s| s.id == id).map(|s| &mut s.kind) {
            c.reset();
        }
        self.scene_changed(cx);
    }

    /// Aplica «al mostrar» a las cuentas atrás que acaban de pasar a verse
    /// (con el ojo o al cambiar a su escena). Las recién creadas no cuentan.
    pub(super) fn countdowns_on_shown(&mut self) {
        let now = now_ms();
        let active = self.config.active_scene().id;
        for scene in self.config.scenes.iter_mut().filter(|s| s.id == active || s.overlay) {
            for source in &mut scene.sources {
                if let SourceKind::Countdown(c) = &mut source.kind
                    && source.visible
                    && self.countdowns_shown.get(&source.id) == Some(&false)
                {
                    c.on_shown(now);
                }
            }
        }
        self.countdowns_shown = countdowns_shown(&self.config);
    }

    /// Las fuentes «Alertas de Twitch» de la escena, para la cola del chat.
    pub(super) fn alert_styles(&self) -> Vec<TwitchAlertStyle> {
        self.config
            .program_scene()
            .sources
            .iter()
            .filter(|s| s.visible)
            .filter_map(|s| match &s.kind {
                SourceKind::TwitchAlerts(style) => Some(style.clone()),
                _ => None,
            })
            .collect()
    }
}

/// Da a una disposición el tamaño medido sin mover su centro.
fn fit_center(layout: &mut crate::config::Layout, w: f32, h: f32) {
    let (cx, cy) = (layout.x + layout.w / 2.0, layout.y + layout.h / 2.0);
    (layout.w, layout.h) = (w, h);
    (layout.x, layout.y) = ((cx - w / 2.0).round(), (cy - h / 2.0).round());
}

/// Qué cuentas atrás se ven ahora en el programa (id → visible).
pub(super) fn countdowns_shown(config: &crate::config::Config) -> HashMap<u64, bool> {
    let active = config.active_scene().id;
    config
        .scenes
        .iter()
        .flat_map(|scene| scene.sources.iter().map(move |s| (scene, s)))
        .filter(|(_, s)| matches!(s.kind, SourceKind::Countdown(_)))
        .map(|(scene, s)| (s.id, s.visible && (scene.id == active || scene.overlay)))
        .collect()
}

#[cfg(test)]
mod tests {
    // Sin `super::*`: GPUI trae su propio `test`, que taparía el de Rust.
    use super::{parse_duration, parse_hex};

    #[test]
    fn parses_colors_and_durations() {
        assert_eq!(parse_hex("#ff8800"), Some(0xFF8800));
        assert_eq!(parse_hex("fff"), Some(0xFFFFFF));
        assert_eq!(parse_hex("nope"), None);
        assert_eq!(parse_duration("5:00"), Some(300));
        assert_eq!(parse_duration("1:02:03"), Some(3723));
        assert_eq!(parse_duration("90"), Some(90));
        assert_eq!(parse_duration("a:b"), None);
    }
}

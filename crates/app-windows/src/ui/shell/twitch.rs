//! Opciones de Twitch en el destino: Enhanced Broadcasting (con Dual Format)
//! y el modo prueba, y cómo va Enhanced Broadcasting en el directo.

use super::palette;
use crate::engine::EnhancedState;
use crate::i18n::tr;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;

/// Lo que se edita en el diálogo del destino.
#[derive(Clone, Copy, Default)]
pub(super) struct TwitchOptions {
    pub enhanced: bool,
    pub dual: bool,
    pub test: bool,
}

fn hint(text: impl Into<SharedString>) -> Div {
    div().text_xs().text_color(rgb(0x8291AD)).child(text.into())
}

fn switch(
    id: &'static str,
    label: &'static str,
    on: bool,
    disabled: bool,
    draft: &Entity<TwitchOptions>,
    set: fn(&mut TwitchOptions, bool),
) -> Div {
    let draft = draft.clone();
    h_flex().gap_2().items_center().child(div().flex_1().text_sm().child(label)).child(
        Switch::new(id).small().checked(on).disabled(disabled).on_change(move |on: &bool, _, cx| {
            let on = *on;
            draft.update(cx, |o, cx| {
                set(o, on);
                cx.notify();
            });
        }),
    )
}

/// Estado de Enhanced Broadcasting en el directo, para el diálogo.
pub(super) fn live_status(state: &EnhancedState) -> (String, Hsla) {
    match state {
        EnhancedState::Preparing => {
            (tr("Pidiendo las calidades a Twitch…", "Requesting qualities from Twitch…").to_string(), rgb(0x8291AD).into())
        }
        EnhancedState::Active { summary, warning } => (
            match warning {
                Some(w) => trf!("En directo: {summary}. Aviso de Twitch: {w}", "Live: {summary}. Twitch warning: {w}"),
                None => trf!("En directo: {summary}", "Live: {summary}"),
            },
            palette::ok(),
        ),
        EnhancedState::Fallback(reason) => (
            trf!(
                "No disponible ({reason}). Twitch recibe la emisión normal.",
                "Unavailable ({reason}). Twitch gets the regular stream."
            ),
            palette::warn(),
        ),
    }
}

/// Los interruptores de Twitch del diálogo del destino.
pub(super) fn options(
    draft: &Entity<TwitchOptions>,
    vertical_on: bool,
    on_vertical: bool,
    live: Option<EnhancedState>,
    cx: &App,
) -> Div {
    let o = *draft.read(cx);
    v_flex()
        .gap_1p5()
        .pt_1()
        .child(switch("dest-enhanced", "Enhanced Broadcasting", o.enhanced, false, draft, |o, on| o.enhanced = on))
        .child(hint(tr(
            "Super Stream codifica aquí las calidades que pide Twitch (con la GPU) y las envía juntas: \
             tus espectadores eligen calidad sin depender de la transcodificación de Twitch.",
            "Super Stream encodes the qualities Twitch asks for here (on the GPU) and sends them \
             together: your viewers pick a quality without relying on Twitch transcoding.",
        )))
        .when(o.enhanced, |el| {
            el.child(switch(
                "dest-dual",
                tr("Dual Format: también en vertical", "Dual Format: vertical too"),
                o.dual && vertical_on,
                !vertical_on,
                draft,
                |o, on| o.dual = on,
            ))
            .child(hint(if vertical_on {
                tr(
                    "Envía también el lienzo vertical: Twitch lo muestra a quien ve el directo en el móvil.",
                    "Also sends the vertical canvas: Twitch shows it to viewers watching on mobile.",
                )
            } else {
                tr(
                    "Activa el lienzo vertical en Ajustes para enviarlo también.",
                    "Turn on the vertical canvas in Settings to send it too.",
                )
            }))
        })
        .when(o.enhanced && on_vertical, |el| {
            el.child(hint(tr(
                "Sólo funciona con Twitch en el lienzo principal; en el vertical emite como siempre.",
                "Only works with Twitch on the main canvas; on the vertical one it streams as usual.",
            )))
        })
        .when_some(live.filter(|_| o.enhanced), |el, state| {
            let (text, color) = live_status(&state);
            el.child(div().text_xs().text_color(color).child(text))
        })
        .child(div().pt_1().child(switch(
            "dest-test",
            tr("Modo prueba: no sale en directo", "Test mode: doesn't go live"),
            o.test,
            false,
            draft,
            |o, on| o.test = on,
        )))
        .child(hint(tr(
            "Twitch recibe la emisión pero no la publica ni avisa a tus seguidores (bandwidthtest). \
             Sirve para probar la conexión y Enhanced Broadcasting.",
            "Twitch receives the stream but doesn't publish it or notify your followers (bandwidthtest). \
             Useful for testing the connection and Enhanced Broadcasting.",
        )))
}

//! Ventana flotante del chat: para ver el chat mientras juegas con un solo
//! monitor. Transparente, siempre encima (también de un juego en pantalla
//! completa sin bordes), en todos los escritorios y fuera de las capturas de
//! pantalla. Se mueve arrastrando su barra y se redimensiona desde los bordes;
//! se vuelve a abrir donde se dejó. Con «los clics la atraviesan», el ratón va
//! al juego (se quita desde el panel del chat).

use super::chat::{self, Chat, Line};
use super::main_view::MainView;
use super::twitch::lucide;
use crate::config::UiSettings;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;
use raw_window_handle::RawWindowHandle;

/// Mensajes que se pintan como mucho (los que caben se ven; el resto, recortado arriba).
const MAX_SHOWN: usize = 40;

pub struct FloatChat {
    main: WeakEntity<MainView>,
    chat: Entity<Chat>,
    _subs: Vec<Subscription>,
}

/// Abre la ventana (o la trae delante si ya estaba abierta).
pub fn open(main: &Entity<MainView>, cx: &mut App) {
    if let Some(handle) = main.read(cx).float_chat
        && handle.update(cx, |_, window, _| window.activate_window()).is_ok()
    {
        return;
    }
    let (chat, ui) = {
        let m = main.read(cx);
        (m.chat.clone(), m.config.ui.clone())
    };
    let bounds = match ui.float_chat_bounds {
        Some([x, y, w, h]) if w >= 160. && h >= 120. => Bounds::new(point(px(x), px(y)), size(px(w), px(h))),
        _ => {
            // De serie, a la derecha de la pantalla principal.
            let screen = cx.primary_display().map(|d| d.bounds()).unwrap_or(Bounds::new(point(px(0.), px(0.)), size(px(1440.), px(900.))));
            let size = size(px(360.), px(520.));
            Bounds::new(point(screen.right() - size.width - px(24.), screen.top() + px(80.)), size)
        }
    };
    let weak = main.downgrade();
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: None,
        kind: WindowKind::Floating,
        focus: false,
        is_movable: true,
        is_resizable: true,
        window_background: WindowBackgroundAppearance::Transparent,
        window_min_size: Some(size(px(160.), px(120.))),
        ..WindowOptions::default()
    };
    let opened = cx.open_window(options, |window, cx| {
        apply_ui(window, &ui);
        cx.new(|cx| FloatChat::new(weak, chat, window, cx))
    });
    match opened {
        Ok(handle) => {
            main.update(cx, |m, cx| {
                m.float_chat = Some(handle.into());
                cx.notify();
            });
            repaint_panel(main, cx);
        }
        Err(e) => log::warn!("Ventana flotante del chat: {e:#}"),
    }
}

/// Cierra la ventana si está abierta.
pub fn close(main: &Entity<MainView>, cx: &mut App) {
    let Some(handle) = main.update(cx, |m, cx| {
        cx.notify();
        m.float_chat.take()
    }) else {
        return;
    };
    handle.update(cx, |_, window, _| window.remove_window()).ok();
    repaint_panel(main, cx);
}

/// El panel del chat (que sigue al chat, no a `MainView`) refleja el cambio.
fn repaint_panel(main: &Entity<MainView>, cx: &mut App) {
    let chat = main.read(cx).chat.clone();
    chat.update(cx, |_, cx| cx.notify());
}

/// Aplica a la ventana abierta los ajustes (clics que atraviesan, transparencia).
pub fn refresh(main: &Entity<MainView>, cx: &mut App) {
    let (handle, ui) = {
        let m = main.read(cx);
        (m.float_chat, m.config.ui.clone())
    };
    if let Some(handle) = handle {
        handle.update(cx, |_, window, _| apply_ui(window, &ui)).ok();
    }
    repaint_panel(main, cx);
}

fn apply_ui(window: &Window, ui: &UiSettings) {
    let Ok(handle) = raw_window_handle::HasWindowHandle::window_handle(window) else { return };
    if let RawWindowHandle::AppKit(appkit) = handle.as_raw() {
        let opacity = 1.0 - f64::from(ui.float_chat_transparency.clamp(0., 0.8));
        ::platform::float_window::float_above_all(appkit.ns_view.as_ptr(), ui.float_chat_click_through, opacity);
    }
}

impl FloatChat {
    fn new(main: WeakEntity<MainView>, chat: Entity<Chat>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let _subs = vec![
            cx.observe(&chat, |_, _, cx| cx.notify()),
            // Recuerda dónde queda al moverla o cambiar su tamaño.
            cx.observe_window_bounds(window, |this: &mut Self, window, cx| {
                let b = window.bounds();
                let saved = [f32::from(b.origin.x), f32::from(b.origin.y), f32::from(b.size.width), f32::from(b.size.height)];
                this.main.update(cx, |m, _| m.remember_float_chat(saved)).ok();
            }),
            // Al cerrarse (también desde el sistema) deja de contar como abierta.
            cx.on_release(|this: &mut Self, cx| {
                if let Some(main) = this.main.upgrade() {
                    main.update(cx, |m, cx| {
                        m.float_chat = None;
                        cx.notify();
                    });
                    repaint_panel(&main, cx);
                }
            }),
        ];
        Self { main, chat, _subs }
    }
}

impl Render for FloatChat {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = self.chat.read(cx);
        let muted = cx.theme().muted_foreground;
        let lines: Vec<AnyElement> = c
            .lines()
            .iter()
            .rev()
            .filter(|l| !l.deleted && matches!(l.line, Line::Message(_)))
            .take(MAX_SHOWN)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .filter_map(|line| {
                let Line::Message(message) = &line.line else { return None };
                let tint = message.super_chat.as_ref().map(|p| p.background).or(message.label.as_ref().map(|l| l.color));
                Some(
                    h_flex()
                        .items_start()
                        .gap_1()
                        .px_2()
                        .py_1()
                        .rounded(px(8.))
                        .bg(gpui_kit::rgba(0x101116D0))
                        .when_some(tint, |el, tint| el.border_l_2().border_color(rgb(tint)))
                        .text_color(gpui_kit::white())
                        .child(div().flex_none().mt(px(2.)).child(super::platform_logo_sized(message.platform, 13., muted)))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_sm()
                                .when_some(message.label.as_ref(), |el, label| {
                                    el.child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(rgb(label.color)).child(label.text.clone()))
                                })
                                .when_some(message.super_chat.as_ref(), |el, paid| {
                                    el.child(div().text_xs().font_weight(FontWeight::BOLD).text_color(rgb(paid.background)).child(paid.amount.clone()))
                                })
                                .child(chat::message_text(c, message, false, muted)),
                        )
                        .into_any_element(),
                )
            })
            .collect();
        let empty = lines.is_empty();
        let hovered = window.is_window_hovered();
        v_flex()
            .size_full()
            .rounded(px(10.))
            .overflow_hidden()
            // Barra para moverla: sólo se ve con el ratón encima.
            .child(
                h_flex()
                    .id("float-chat-bar")
                    .flex_none()
                    .h(px(22.))
                    .px_2()
                    .gap_1()
                    .rounded_t(px(10.))
                    .when(hovered, |el| el.bg(gpui_kit::rgba(0x000000A0)))
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move())
                    .when(hovered, |el| {
                        el.child(lucide("grip-horizontal").xsmall().text_color(muted))
                            .child(div().flex_1().text_xs().text_color(muted).child("Chat"))
                            .child(
                                div()
                                    .id("float-chat-close")
                                    .cursor_pointer()
                                    .child(lucide("x").xsmall().text_color(muted))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                        if let Some(main) = this.main.upgrade() {
                                            close(&main, cx);
                                        }
                                    })),
                            )
                    }),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .justify_end()
                    .overflow_hidden()
                    .p_1()
                    .gap_1()
                    .when(empty, |el| {
                        el.child(div().text_xs().text_color(muted).px_2().child(crate::i18n::tr("Esperando mensajes…", "Waiting for messages…")))
                    })
                    .children(lines),
            )
    }
}

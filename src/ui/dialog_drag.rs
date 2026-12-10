//! Diálogos que se mueven arrastrando su título (propiedades de una fuente,
//! Ajustes…), para ver lo que tapan. Cada uno recuerda dónde se dejó mientras
//! la app sigue abierta.
//!
//! El diálogo de gpui-component siempre se centra; aquí se desplaza el cuadro
//! respecto a ese sitio. Su contenido se reconstruye en cada frame, así que la
//! posición vive fuera de él.

use gpui_kit::component::dialog::Dialog;
use gpui_kit::prelude::*;
use gpui_kit::*;
use std::cell::RefCell;
use std::collections::HashMap;

/// Lo que queda siempre a la vista del título al llevarlo a un borde.
const KEEP_VISIBLE: f32 = 80.;

struct Grab {
    key: &'static str,
    /// Dónde se pulsó y dónde estaba entonces el diálogo.
    mouse: Point<Pixels>,
    offset: Point<Pixels>,
    /// El título en ese momento (para no sacarlo de la ventana).
    title: Bounds<Pixels>,
}

#[derive(Default)]
struct State {
    /// Cuánto se ha movido cada diálogo desde su sitio de siempre.
    offsets: HashMap<&'static str, Point<Pixels>>,
    /// Dónde se pintó el título de cada uno por última vez.
    titles: HashMap<&'static str, Bounds<Pixels>>,
    grab: Option<Grab>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
}

fn offset(key: &'static str) -> Point<Pixels> {
    STATE.with(|s| s.borrow().offsets.get(key).copied().unwrap_or_default())
}

/// `dialog` con `title` como asa para moverlo. `key` lo identifica (un tipo de
/// diálogo: todos los de propiedades comparten sitio, como en OBS).
pub fn movable(dialog: Dialog, key: &'static str, title: impl IntoElement) -> Dialog {
    let at = offset(key);
    dialog.relative().left(at.x).top(at.y).title(grip(key, title))
}

fn grip(key: &'static str, title: impl IntoElement) -> impl IntoElement {
    div()
        .id(SharedString::from(format!("dialog-grip-{key}")))
        .w_full()
        .cursor_grab()
        .child(title)
        .on_mouse_down(MouseButton::Left, move |event, _, cx| {
            STATE.with(|s| {
                let mut s = s.borrow_mut();
                let title = s.titles.get(key).copied().unwrap_or_default();
                let offset = s.offsets.get(key).copied().unwrap_or_default();
                s.grab = Some(Grab { key, mouse: event.position, offset, title });
            });
            cx.stop_propagation();
        })
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    STATE.with(|s| s.borrow_mut().titles.insert(key, bounds));
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, _| {
                        if phase != DispatchPhase::Bubble {
                            return;
                        }
                        let viewport = window.viewport_size();
                        let moved = STATE.with(|s| {
                            let mut s = s.borrow_mut();
                            let grab = s.grab.as_ref().filter(|g| g.key == key)?;
                            if event.pressed_button != Some(MouseButton::Left) {
                                s.grab = None;
                                return None;
                            }
                            let offset = drag(grab, event.position, viewport);
                            (s.offsets.insert(key, offset) != Some(offset)).then_some(())
                        });
                        if moved.is_some() {
                            window.refresh();
                        }
                    });
                    window.on_mouse_event(move |_: &MouseUpEvent, _, _, _| {
                        STATE.with(|s| {
                            let mut s = s.borrow_mut();
                            if s.grab.as_ref().is_some_and(|g| g.key == key) {
                                s.grab = None;
                            }
                        });
                    });
                },
            )
            .absolute()
            .size_full(),
        )
}

/// El desplazamiento al llevar el ratón a `mouse`, sin que el título salga
/// de la ventana (arriba y abajo) ni se pierda por los lados.
fn drag(grab: &Grab, mouse: Point<Pixels>, viewport: Size<Pixels>) -> Point<Pixels> {
    let keep = px(KEEP_VISIBLE);
    let mut delta = mouse - grab.mouse;
    let title = grab.title;
    // Donde quedaría el título: se recorta el movimiento para que no se escape.
    let left = title.left() + delta.x;
    let top = title.top() + delta.y;
    let min_x = keep - title.size.width;
    let max_x = viewport.width - keep;
    let max_y = viewport.height - title.size.height.max(px(24.));
    delta.x = left.clamp(min_x.min(max_x), max_x) - title.left();
    delta.y = top.clamp(px(0.), max_y.max(px(0.))) - title.top();
    grab.offset + delta
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn dragging_moves_the_dialog_but_keeps_its_title_in_the_window() {
        let grab = Grab {
            key: "test",
            mouse: point(px(500.), px(100.)),
            offset: point(px(10.), px(0.)),
            title: Bounds::new(point(px(300.), px(90.)), size(px(400.), px(30.))),
        };
        let viewport = size(px(1200.), px(800.));
        // Libre: se mueve lo mismo que el ratón.
        assert_eq!(drag(&grab, point(px(560.), px(220.)), viewport), point(px(70.), px(120.)));
        // Hacia arriba: el título se queda en el borde.
        assert_eq!(drag(&grab, point(px(500.), px(-300.)), viewport), point(px(10.), px(-90.)));
        // Hacia abajo: el título sigue a la vista.
        assert_eq!(drag(&grab, point(px(500.), px(2000.)), viewport), point(px(10.), px(680.)));
        // A los lados: queda un trozo de título por el que volver a cogerlo.
        assert_eq!(drag(&grab, point(px(5000.), px(100.)), viewport).x, px(10. + 1120. - 300.));
        assert_eq!(drag(&grab, point(px(-5000.), px(100.)), viewport).x, px(10. + (80. - 400.) - 300.));
    }
}

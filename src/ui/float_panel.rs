//! Un panel del dock en su propia ventana. Al acercarla a un borde de la
//! ventana principal se pega a él (imán) y, pegada, se mueve, se minimiza y se
//! queda delante con ella; al apartarla se suelta. Al cerrarla, el panel vuelve
//! al dock.

use super::main_view::{MainView, MeterSlots, meter_levels};
use super::meters::Meters;
use super::panels::{self, PanelKind};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::*;
use gpui_kit::*;
use std::rc::Rc;
use std::time::Duration;

/// A cuántos puntos del borde de la ventana principal se pega.
pub const SNAP_DISTANCE: f32 = 28.;

/// Lo que tarda en pegarse después de soltarla (o de dejar de moverla).
const SNAP_DELAY: Duration = Duration::from_millis(220);

/// Avisa de dónde ha quedado la ventana y si está pegada.
pub type Moved = Rc<dyn Fn(Bounds<Pixels>, bool, &mut App)>;

pub struct FloatWindow {
    view: AnyView,
    main_window: AnyWindowHandle,
    /// Sólo el mezclador: sus vúmetros los pinta la ventana en la que está.
    levels: Option<(MeterSlots, Entity<Meters>, Entity<MainView>)>,
    moved: Moved,
    snap: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

/// Lo que necesita la ventana de un panel.
pub struct FloatSetup {
    pub kind: PanelKind,
    pub view: AnyView,
    /// La ventana principal, a la que se pega.
    pub main_window: AnyWindowHandle,
    /// Sólo el mezclador: sus vúmetros los pinta la ventana en la que está.
    pub levels: Option<(MeterSlots, Entity<Meters>, Entity<MainView>)>,
    pub moved: Moved,
    /// Se pega ya (al abrirla junto a la principal o al restaurarla pegada).
    pub attached: bool,
}

impl FloatWindow {
    pub fn new(setup: FloatSetup, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let FloatSetup { kind, view, main_window, levels, moved, attached } = setup;
        window.set_window_title(kind.title());
        let mut _subs = vec![cx.observe_window_bounds(window, |this: &mut Self, window, cx| this.moved(window, cx))];
        if let Some((_, meters, _)) = &levels {
            _subs.push(cx.observe(meters, |_, _, cx| cx.notify()));
        }
        let mut this = Self { view, main_window, levels, moved, snap: None, _subs };
        if attached {
            // Cuando la ventana ya existe en pantalla.
            this.moved(window, cx);
        }
        this
    }

    /// Se ha movido o cambiado de tamaño: al quedarse quieta, se pega o se suelta.
    fn moved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.snap = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(SNAP_DELAY).await;
            this.update_in(cx, |this, window, cx| this.snap(window, cx)).ok();
        }));
    }

    fn snap(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.snap = None;
        let mine = window.bounds();
        let Ok((main, parent)) = self.main_window.update(cx, |_, w, _| (w.bounds(), panels::ns_view(w))) else { return };
        let origin = snap(mine, main, px(SNAP_DISTANCE));
        if let (Some(view), Some(parent)) = (panels::ns_view(window), parent) {
            if let Some(origin) = origin.filter(|origin| *origin != mine.origin) {
                ::platform::float_window::move_to(view, f32::from(origin.x).into(), f32::from(origin.y).into());
            }
            ::platform::float_window::attach(view, parent, origin.is_some());
        }
        let bounds = Bounds { origin: origin.unwrap_or(mine.origin), size: mine.size };
        (self.moved)(bounds, origin.is_some(), cx);
    }
}

impl Render for FloatWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .relative()
            .size_full()
            .pt_1()
            .bg(cx.theme().background)
            .child(self.view.clone().cached(StyleRefinement::default().size_full()))
            .when_some(self.levels.as_ref(), |el, (slots, meters, main)| el.child(meter_levels(slots, meters, main, cx)))
    }
}

/// Dónde se pega la ventana `float` a `main` (las dos en coordenadas de
/// pantalla): junto a uno de sus lados si está a menos de `distance` de él y
/// a su altura (o anchura); y, ya pegada, alineada con la esquina si también
/// está cerca. `None`: lejos de todos los bordes.
pub fn snap(float: Bounds<Pixels>, main: Bounds<Pixels>, distance: Pixels) -> Option<Point<Pixels>> {
    let near = |a: Pixels, b: Pixels| (a - b).abs() < distance;
    let beside = float.top() < main.bottom() + distance && float.bottom() > main.top() - distance;
    let above_below = float.left() < main.right() + distance && float.right() > main.left() - distance;
    let mut origin = float.origin;
    let mut snapped = false;
    if beside {
        if near(float.left(), main.right()) {
            origin.x = main.right();
            snapped = true;
        } else if near(float.right(), main.left()) {
            origin.x = main.left() - float.size.width;
            snapped = true;
        }
        if snapped {
            if near(float.top(), main.top()) {
                origin.y = main.top();
            } else if near(float.bottom(), main.bottom()) {
                origin.y = main.bottom() - float.size.height;
            }
            return Some(origin);
        }
    }
    if above_below {
        if near(float.top(), main.bottom()) {
            origin.y = main.bottom();
            snapped = true;
        } else if near(float.bottom(), main.top()) {
            origin.y = main.top() - float.size.height;
            snapped = true;
        }
        if snapped {
            if near(float.left(), main.left()) {
                origin.x = main.left();
            } else if near(float.right(), main.right()) {
                origin.x = main.right() - float.size.width;
            }
            return Some(origin);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    #[core::prelude::v1::test]
    fn windows_snap_to_the_nearest_side_and_corner() {
        let main = rect(100., 100., 1000., 700.);
        let d = px(SNAP_DISTANCE);
        // A la derecha, casi tocando: se pega al borde y, cerca de arriba, a la esquina.
        assert_eq!(snap(rect(1110., 112., 300., 400.), main, d), Some(point(px(1100.), px(100.))));
        // A la derecha, a media altura: sólo al borde.
        assert_eq!(snap(rect(1090., 300., 300., 200.), main, d), Some(point(px(1100.), px(300.))));
        // A la izquierda, alineada abajo.
        assert_eq!(snap(rect(-210., 405., 300., 400.), main, d), Some(point(px(-200.), px(400.))));
        // Debajo, alineada a la izquierda.
        assert_eq!(snap(rect(110., 815., 400., 300.), main, d), Some(point(px(100.), px(800.))));
        // Encima, en medio.
        assert_eq!(snap(rect(500., -195., 200., 300.), main, d), Some(point(px(500.), px(-200.))));
        // Lejos, o junto al borde pero a otra altura: nada.
        assert_eq!(snap(rect(1200., 100., 300., 400.), main, d), None);
        assert_eq!(snap(rect(1100., 900., 300., 200.), main, d), None);
        // Pegada ya: se queda donde está.
        assert_eq!(snap(rect(1100., 100., 300., 400.), main, d), Some(point(px(1100.), px(100.))));
    }
}

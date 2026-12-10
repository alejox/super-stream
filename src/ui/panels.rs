//! Paneles acoplables de la ventana principal: vista previa, escenas, fuentes,
//! mezclador, destinos, controles y chat. Se arrastran desde su cabecera y,
//! al soltarlos, encajan junto a otro panel (arriba, abajo, a un lado) o como
//! pestaña suya: el dock marca dónde quedará mientras se arrastra. La
//! distribución se guarda en `config.ui.dock_layout`.
//!
//! Cada panel envuelve una vista que ya existía (una columna del panel
//! inferior, el chat) y la pinta cacheada: moverlos no cambia lo que se
//! repinta. La vista previa es la excepción: su panel sólo marca el hueco, y
//! `Shell` la pinta encima. Así sus frames (30-60 por segundo) no rehacen el
//! dock entero.

use crate::i18n::tr;
use gpui_kit::base::ElementExt as _;
use gpui_kit::component::{ActiveTheme as _, StyledExt as _};
use gpui_kit::component::dock::{
    BasePanel, DockAreaState, DockLayout, Panel, PanelControl, PanelEvent, PanelId, PanelState, TabGroup,
    panel_handle, register_panel,
};
use gpui_kit::prelude::*;
use gpui_kit::*;
use std::cell::Cell;
use std::rc::Rc;

pub use gpui_kit::component::dock::{DockArea, DockEvent, DockSkin, DragPanel};

/// Versión de la distribución guardada: si cambia, se descarta la guardada.
pub const LAYOUT_VERSION: usize = 1;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PanelKind {
    Preview,
    Scenes,
    Sources,
    Mixer,
    Destinations,
    Controls,
    Chat,
}

impl PanelKind {
    pub const ALL: [PanelKind; 7] = [
        PanelKind::Preview,
        PanelKind::Scenes,
        PanelKind::Sources,
        PanelKind::Mixer,
        PanelKind::Destinations,
        PanelKind::Controls,
        PanelKind::Chat,
    ];

    /// Identifica el panel en la distribución guardada: no cambiar nunca.
    pub fn name(self) -> &'static str {
        match self {
            PanelKind::Preview => "preview",
            PanelKind::Scenes => "scenes",
            PanelKind::Sources => "sources",
            PanelKind::Mixer => "mixer",
            PanelKind::Destinations => "destinations",
            PanelKind::Controls => "controls",
            PanelKind::Chat => "chat",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            PanelKind::Preview => tr("Vista previa", "Preview"),
            PanelKind::Scenes => tr("Escenas", "Scenes"),
            PanelKind::Sources => tr("Fuentes", "Sources"),
            PanelKind::Mixer => tr("Mezclador", "Mixer"),
            PanelKind::Destinations => tr("Destinos", "Destinations"),
            PanelKind::Controls => tr("Controles", "Controls"),
            PanelKind::Chat => "Chat",
        }
    }
}

/// Lo que hace falta para arrastrar un panel desde su propia cabecera: su id
/// y el grupo de pestañas en el que está.
#[derive(Clone)]
pub struct PanelGrip {
    panel: PanelId,
    group: WeakEntity<TabGroup>,
    title: SharedString,
}

impl PanelGrip {
    fn drag(&self, cx: &App) -> Option<DragPanel> {
        let group = self.group.upgrade()?;
        Some(DragPanel::new(self.panel, group.read(cx).node()))
    }
}

/// Hace que `element` (la cabecera de un panel) arrastre su panel.
pub fn grip<E: StatefulInteractiveElement>(element: E, grip: Option<&PanelGrip>, cx: &App) -> E {
    let Some((drag, title)) = grip.and_then(|g| Some((g.drag(cx)?, g.title.clone()))) else { return element };
    element.on_drag(drag, move |drag, offset, _, cx| {
        cx.stop_propagation();
        drag.set_drag_offset(offset);
        drag.set_preview_size(size(px(180.), px(30.)));
        let title = title.clone();
        cx.new(|_| DragChip(title))
    })
}

/// Lo que sigue al ratón mientras se arrastra un panel.
struct DragChip(SharedString);

impl Render for DragChip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .w(px(180.))
            .h(px(30.))
            .px_3()
            .flex()
            .items_center()
            .rounded(px(6.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_sm()
            .font_semibold()
            .shadow_md()
            .child(self.0.clone())
    }
}

/// El hueco de la vista previa en el dock (en coordenadas de la ventana), o
/// `None` si no se ve. Al cambiar, avisa para que se pinte en su sitio.
#[derive(Clone)]
pub struct PreviewSlot {
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    changed: Rc<dyn Fn(&mut App)>,
}

impl PreviewSlot {
    pub fn new(changed: impl Fn(&mut App) + 'static) -> Self {
        Self { bounds: Rc::default(), changed: Rc::new(changed) }
    }

    pub fn get(&self) -> Option<Bounds<Pixels>> {
        self.bounds.get()
    }

    fn set(&self, bounds: Option<Bounds<Pixels>>, cx: &mut App) {
        if self.bounds.get() != bounds {
            self.bounds.set(bounds);
            let changed = self.changed.clone();
            cx.defer(move |cx| changed(cx));
        }
    }
}

type VisibleHook = Rc<dyn Fn(&App) -> bool>;
type ShownHook = Rc<dyn Fn(bool, &mut App)>;
type GripHook = Rc<dyn Fn(PanelGrip, &mut App)>;

/// Lo que cada panel cuenta a quien lo creó.
#[derive(Default)]
pub struct PanelHooks {
    /// Si se pinta (un panel oculto conserva su sitio y su pestaña).
    pub visible: Option<VisibleHook>,
    /// Pasa a verse o deja de verse (otra pestaña, o fuera del dock).
    pub shown: Option<ShownHook>,
    /// Ha entrado en un grupo: desde ahora se arrastra con esto.
    pub grip: Option<GripHook>,
}

enum Body {
    /// Una vista que ya existía, cacheada.
    View(AnyView),
    /// Sólo el hueco (la vista previa).
    Slot(PreviewSlot),
}

pub struct AppPanel {
    kind: PanelKind,
    body: Body,
    focus: FocusHandle,
    hooks: PanelHooks,
}

impl AppPanel {
    pub fn new(kind: PanelKind, view: AnyView, hooks: PanelHooks, cx: &mut Context<Self>) -> Self {
        Self { kind, body: Body::View(view), focus: cx.focus_handle(), hooks }
    }

    pub fn preview(slot: PreviewSlot, cx: &mut Context<Self>) -> Self {
        let hooks = PanelHooks {
            shown: Some(Rc::new({
                let slot = slot.clone();
                move |shown, cx| {
                    if !shown {
                        slot.set(None, cx);
                    }
                }
            })),
            ..PanelHooks::default()
        };
        Self { kind: PanelKind::Preview, body: Body::Slot(slot), focus: cx.focus_handle(), hooks }
    }

    fn shown(&self, shown: bool, cx: &mut App) {
        if let Some(hook) = self.hooks.shown.clone() {
            hook(shown, cx);
        }
    }
}

impl EventEmitter<PanelEvent> for AppPanel {}

impl Focusable for AppPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl BasePanel for AppPanel {
    fn panel_name(&self) -> &'static str {
        self.kind.name()
    }

    fn visible(&self, cx: &App) -> bool {
        self.hooks.visible.as_ref().is_none_or(|visible| visible(cx))
    }

    // Los paneles de la app no se cierran: siempre hay forma de volver a ellos.
    fn closable(&self, _: &App) -> bool {
        false
    }

    fn zoomable(&self, _: &App) -> bool {
        false
    }

    fn set_active(&mut self, active: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.shown(active, cx);
    }

    fn on_added_to(&mut self, group: WeakEntity<TabGroup>, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(hook) = self.hooks.grip.clone() {
            let grip = PanelGrip { panel: PanelId::from(cx.entity_id()), group, title: self.kind.title().into() };
            hook(grip, cx);
        }
    }

    fn on_removed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.shown(false, cx);
    }
}

impl Panel for AppPanel {
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.kind.title()
    }

    fn zoom_control(&self, _: &App) -> Option<PanelControl> {
        None
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }

    // Cada panel lleva su propia cabecera (título y botones), que es también
    // por donde se arrastra. Con varios en un grupo, el dock pinta las pestañas.
    fn title_bar(&self, _: &App) -> bool {
        false
    }
}

impl Render for AppPanel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        match &self.body {
            Body::View(view) => div().size_full().child(view.clone().cached(StyleRefinement::default().size_full())),
            Body::Slot(slot) => {
                let slot = slot.clone();
                div().size_full().on_prepaint(move |bounds, _, cx| slot.set(Some(bounds), cx))
            }
        }
    }
}

/// Medidas de la distribución de siempre.
pub struct DefaultSizes {
    /// Ancho de escenas, fuentes, mezclador, destinos y controles (`None`: se
    /// reparten lo que queda).
    pub columns: [Option<f32>; 5],
    /// Alto de la fila de abajo.
    pub bottom: f32,
    pub chat: f32,
}

/// La distribución de siempre: la vista previa con el chat a la derecha y, debajo,
/// escenas, fuentes, mezclador, destinos y controles en fila.
pub fn default_layout(panels: &[Entity<AppPanel>; 7], sizes: &DefaultSizes, cx: &App) -> DockLayout {
    let tabs = |kind: PanelKind| DockLayout::tabs().panel_view(panel_handle(panels[kind as usize].clone()), cx);
    let top = DockLayout::h_split()
        .child(tabs(PanelKind::Preview), None)
        .child(tabs(PanelKind::Chat), Some(px(sizes.chat)));
    let bottom = [PanelKind::Scenes, PanelKind::Sources, PanelKind::Mixer, PanelKind::Destinations, PanelKind::Controls]
        .into_iter()
        .zip(sizes.columns)
        .fold(DockLayout::h_split(), |row, (kind, width)| row.child(tabs(kind), width.map(px)));
    DockLayout::v_split().child(top, None).child(bottom, Some(px(sizes.bottom)))
}

/// Pone la distribución guardada si es de esta versión y tiene todos los
/// paneles; si no, la de siempre.
pub fn restore(
    area: &Entity<DockArea>,
    panels: &[Entity<AppPanel>; 7],
    saved: Option<&serde_json::Value>,
    default: DockLayout,
    window: &mut Window,
    cx: &mut App,
) {
    // Al leer la guardada, cada nombre se convierte en el panel que ya existe.
    for panel in panels {
        let name = panel.read(cx).kind.name();
        let panel = panel.clone();
        register_panel(cx, name, move |_, _, _| panel_handle(panel.clone()));
    }
    let state = saved
        .and_then(|value| serde_json::from_value::<DockAreaState>(value.clone()).ok())
        .filter(|state| state.version == Some(LAYOUT_VERSION) && complete(state));
    area.update(cx, |area, cx| {
        let loaded = state.is_some_and(|state| area.load(state, window, cx).is_ok());
        if !loaded {
            area.set_center(default, window, cx);
        }
    });
}

/// Una distribución guardada sirve si tiene cada panel exactamente una vez
/// (y ningún dock lateral: todo va en el centro).
fn complete(state: &DockAreaState) -> bool {
    fn names<'a>(state: &'a PanelState, out: &mut Vec<&'a str>) {
        out.push(&state.panel_name);
        for child in &state.children {
            names(child, out);
        }
    }
    if state.left_dock.is_some() || state.right_dock.is_some() || state.bottom_dock.is_some() {
        return false;
    }
    let mut found = Vec::new();
    names(&state.center, &mut found);
    PanelKind::ALL.iter().all(|kind| found.iter().filter(|name| **name == kind.name()).count() == 1)
}

/// La distribución actual, para guardarla.
pub fn dump(area: &Entity<DockArea>, cx: &App) -> Option<serde_json::Value> {
    serde_json::to_value(area.read(cx).dump(cx)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn names_are_unique() {
        let mut names: Vec<_> = PanelKind::ALL.iter().map(|k| k.name()).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), PanelKind::ALL.len());
    }

    #[core::prelude::v1::test]
    fn incomplete_layouts_are_ignored() {
        assert!(!complete(&DockAreaState::default()), "sin paneles");
    }
}

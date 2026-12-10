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
    BasePanel, DockAreaState, DockLayout, Panel, PanelControl, PanelEvent, PanelId, PanelInfo, PanelState, TabGroup,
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

    pub fn from_name(name: &str) -> Option<PanelKind> {
        PanelKind::ALL.into_iter().find(|kind| kind.name() == name)
    }

    /// Se puede sacar a su propia ventana (la vista previa no: es la ventana).
    pub fn can_float(self) -> bool {
        self != PanelKind::Preview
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
type GripHook = Rc<dyn Fn(Option<PanelGrip>, &mut App)>;

/// El botón de la cabecera que saca un panel a su propia ventana o lo devuelve
/// al dock.
#[derive(Clone)]
pub struct FloatToggle {
    /// Está en su propia ventana.
    pub floating: bool,
    pub toggle: Rc<dyn Fn(&mut App)>,
}

/// El botón de `toggle` para la cabecera de un panel.
pub fn float_button(id: impl Into<ElementId>, toggle: Option<&FloatToggle>) -> Option<gpui_kit::component::button::Button> {
    use gpui_kit::component::Sizable as _;
    use gpui_kit::component::button::{Button, ButtonVariants as _};
    let toggle = toggle?.clone();
    let (icon, tip) = if toggle.floating {
        ("panel-right", tr("Devolver el panel a la ventana principal", "Put the panel back in the main window"))
    } else {
        ("external-link", tr("Sacar el panel a su propia ventana", "Move the panel to its own window"))
    };
    Some(
        Button::new(id)
            .ghost()
            .xsmall()
            .icon(super::twitch::lucide(icon))
            .tooltip(tip)
            .on_click(move |_, _, cx| (toggle.toggle)(cx)),
    )
}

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

    /// La vista que pinta (no la hay para la vista previa).
    pub fn view(&self) -> Option<AnyView> {
        match &self.body {
            Body::View(view) => Some(view.clone()),
            Body::Slot(_) => None,
        }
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
            hook(Some(grip), cx);
        }
    }

    fn on_removed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.shown(false, cx);
        // Fuera del dock (en su propia ventana) ya no se arrastra a otro sitio.
        if let Some(hook) = self.hooks.grip.clone() {
            hook(None, cx);
        }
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

/// El `NSView` de la ventana (no lo hay en los tests).
pub fn ns_view(window: &Window) -> Option<std::ptr::NonNull<std::ffi::c_void>> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).map(|handle| handle.as_raw()) {
        Ok(RawWindowHandle::AppKit(appkit)) => Some(appkit.ns_view),
        _ => None,
    }
}

/// Nombre de los paneles web en la distribución guardada (su id va en `info`).
pub const WEB_PANEL: &str = "web";

type WebClosed = Rc<dyn Fn(u32, PanelId, &mut Window, &mut App)>;

/// Pide volver a pintar (a quien coloca las páginas y la vista previa).
pub type Repaint = Rc<dyn Fn(&mut App)>;

/// Un panel con una página web (de un plugin, de alertas, el panel de
/// actividad de una plataforma…). Su cuerpo sólo marca el hueco: la página es
/// una vista nativa que `Shell` coloca encima con [`WebPanel::place`].
pub struct WebPanel {
    id: u32,
    name: SharedString,
    url: String,
    area: WeakEntity<DockArea>,
    slot: PreviewSlot,
    page: Option<::platform::web_dock::WebDock>,
    focus: FocusHandle,
    grip: Option<PanelGrip>,
    closed: WebClosed,
}

impl WebPanel {
    pub fn new(
        dock: &crate::config::WebDock,
        area: WeakEntity<DockArea>,
        changed: impl Fn(&mut App) + 'static,
        closed: WebClosed,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            id: dock.id,
            name: dock.name.clone().into(),
            url: dock.url.clone(),
            area,
            slot: PreviewSlot::new(changed),
            page: None,
            focus: cx.focus_handle(),
            grip: None,
            closed,
        }
    }

    pub fn id(&self) -> u32 {
        self.id
    }

    /// Cambia nombre y dirección (la página se recarga si cambia la dirección).
    pub fn update(&mut self, dock: &crate::config::WebDock, cx: &mut Context<Self>) {
        self.name = dock.name.clone().into();
        if self.url != dock.url {
            self.url = dock.url.clone();
            if let Some(page) = &self.page {
                page.load(&self.url);
            }
        }
        cx.notify();
    }

    /// Pone la página sobre su hueco, o la oculta con `hidden` (un diálogo o
    /// un arrastre que quedaría debajo) o si pisa `avoid` (los avisos).
    /// `ns_view` es la vista de la ventana.
    pub fn place(&mut self, ns_view: Option<std::ptr::NonNull<std::ffi::c_void>>, hidden: bool, avoid: Option<Bounds<Pixels>>) {
        let covered = |b: &Bounds<Pixels>| avoid.is_some_and(|avoid| avoid.intersects(b));
        let frame = self.slot.get().filter(|b| !hidden && !covered(b)).map(|b| {
            let (x, y) = (f64::from(f32::from(b.origin.x)), f64::from(f32::from(b.origin.y)));
            (x, y, f64::from(f32::from(b.size.width)), f64::from(f32::from(b.size.height)))
        });
        if let Some(ns_view) = ns_view.filter(|_| self.page.is_none() && frame.is_some()) {
            // La página se crea la primera vez que se ve.
            self.page = ::platform::web_dock::WebDock::new(ns_view);
            if let Some(page) = &self.page {
                page.load(&self.url);
            }
        }
        if let Some(page) = &mut self.page {
            page.place(frame);
        }
    }

    fn reload(&mut self) {
        if let Some(page) = &self.page {
            page.reload();
        }
    }

    /// Lo que hace su X: sale del dock (y queda cerrado en la configuración).
    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Después: el dock avisa a este mismo panel de que sale.
        let (me, area) = (cx.entity(), self.area.clone());
        window.defer(cx, move |window, cx| {
            area.update(cx, |area, cx| area.remove_panel(me, window, cx)).ok();
        });
    }
}

impl EventEmitter<PanelEvent> for WebPanel {}

impl Focusable for WebPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl BasePanel for WebPanel {
    fn panel_name(&self) -> &'static str {
        WEB_PANEL
    }

    fn zoomable(&self, _: &App) -> bool {
        false
    }

    fn set_active(&mut self, active: bool, _: &mut Window, cx: &mut Context<Self>) {
        if !active {
            self.slot.set(None, cx);
        }
    }

    fn on_added_to(&mut self, group: WeakEntity<TabGroup>, _: &mut Window, cx: &mut Context<Self>) {
        self.grip = Some(PanelGrip { panel: PanelId::from(cx.entity_id()), group, title: self.name.clone() });
        cx.notify();
    }

    fn on_removed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.slot.set(None, cx);
        self.page = None;
        (self.closed)(self.id, PanelId::from(cx.entity_id()), window, cx);
    }

    fn dump(&self, _: &App) -> PanelState {
        let mut state = PanelState::new(WEB_PANEL);
        state.info = PanelInfo::panel(serde_json::json!({ "id": self.id }));
        state
    }
}

impl Panel for WebPanel {
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.name.clone()
    }

    fn zoom_control(&self, _: &App) -> Option<PanelControl> {
        None
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }

    fn title_bar(&self, _: &App) -> bool {
        false
    }
}

impl Render for WebPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit::component::button::{Button, ButtonVariants as _};
        use gpui_kit::component::{Sizable as _, h_flex, v_flex};
        let theme = cx.theme();
        let id = self.id;
        let label = div()
            .id(SharedString::from(format!("web-panel-grip-{id}")))
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .text_xs()
            .font_semibold()
            .text_color(theme.muted_foreground)
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .when(self.grip.is_some(), |el| el.cursor_grab())
            .child(self.name.to_uppercase());
        let slot = self.slot.clone();
        v_flex()
            .debug_selector(move || format!("web-panel-{id}"))
            .size_full()
            .min_w_0()
            .overflow_hidden()
            .px(px(4.))
            .pt_1()
            .child(
                h_flex()
                    .flex_none()
                    .h(px(28.))
                    .pl_3()
                    .pr_1()
                    .gap_1()
                    .child(grip(label, self.grip.as_ref(), cx))
                    .child(
                        Button::new(("web-reload", id))
                            .ghost()
                            .xsmall()
                            .icon(super::twitch::lucide("refresh-cw"))
                            .tooltip(tr("Recargar", "Reload"))
                            .on_click(cx.listener(|this, _, _, _| this.reload())),
                    )
                    .child(
                        Button::new(("web-close", id))
                            .ghost()
                            .xsmall()
                            .icon(super::twitch::lucide("x"))
                            .tooltip(tr("Cerrar panel", "Close panel"))
                            .on_click(cx.listener(|this, _, window, cx| this.close(window, cx))),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .rounded(px(6.))
                    .bg(theme.secondary)
                    .on_prepaint(move |bounds, _, cx| slot.set(Some(bounds), cx)),
            )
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

/// La distribución de siempre: la vista previa con el chat (y los paneles web,
/// de pestaña con él) a la derecha y, debajo, escenas, fuentes, mezclador,
/// destinos y controles en fila.
/// Los de `floating` están en su propia ventana y no entran.
pub fn default_layout(
    panels: &[Entity<AppPanel>; 7],
    web: &[Entity<WebPanel>],
    floating: &[PanelKind],
    sizes: &DefaultSizes,
    cx: &App,
) -> DockLayout {
    let docked = |kind: &PanelKind| !floating.contains(kind);
    let tabs = |kind: PanelKind| DockLayout::tabs().panel_view(panel_handle(panels[kind as usize].clone()), cx);
    let chat = docked(&PanelKind::Chat).then(|| tabs(PanelKind::Chat));
    let chat = web.iter().fold(chat, |tabs, page| {
        Some(tabs.unwrap_or_else(DockLayout::tabs).panel_view(panel_handle(page.clone()), cx))
    });
    let top = DockLayout::h_split().child(tabs(PanelKind::Preview), None);
    let top = match chat {
        Some(chat) => top.child(chat, Some(px(sizes.chat))),
        None => top,
    };
    let row: Vec<_> = [PanelKind::Scenes, PanelKind::Sources, PanelKind::Mixer, PanelKind::Destinations, PanelKind::Controls]
        .into_iter()
        .zip(sizes.columns)
        .filter(|(kind, _)| docked(kind))
        .collect();
    if row.is_empty() {
        return top;
    }
    let bottom = row.into_iter().fold(DockLayout::h_split(), |row, (kind, width)| row.child(tabs(kind), width.map(px)));
    DockLayout::v_split().child(top, None).child(bottom, Some(px(sizes.bottom)))
}

/// Pone la distribución guardada si es de esta versión y tiene todos los
/// paneles (los web abiertos incluidos); si no, la de siempre.
pub fn restore(
    area: &Entity<DockArea>,
    (panels, web, floating): (&[Entity<AppPanel>; 7], &[Entity<WebPanel>], &[PanelKind]),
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
    let chat = panels[PanelKind::Chat as usize].clone();
    let pages = web.to_vec();
    register_panel(cx, WEB_PANEL, move |build, _, cx| {
        let id = web_id(build.info());
        // `complete` ya ha comprobado que cada id guardado tiene su panel.
        match pages.iter().find(|page| Some(page.read(cx).id) == id) {
            Some(page) => panel_handle(page.clone()),
            None => panel_handle(chat.clone()),
        }
    });
    let ids: Vec<u32> = web.iter().map(|page| page.read(cx).id).collect();
    let state = saved
        .and_then(|value| serde_json::from_value::<DockAreaState>(value.clone()).ok())
        .filter(|state| state.version == Some(LAYOUT_VERSION) && complete(state, &ids, floating));
    area.update(cx, |area, cx| {
        let loaded = state.is_some_and(|state| area.load(state, window, cx).is_ok());
        if !loaded {
            area.set_center(default, window, cx);
        }
    });
}

fn web_id(info: &PanelInfo) -> Option<u32> {
    match info {
        PanelInfo::Panel(value) => value.get("id")?.as_u64()?.try_into().ok(),
        _ => None,
    }
}

/// Una distribución guardada sirve si tiene cada panel exactamente una vez
/// (ninguna los que están en su propia ventana, `floating`), los web justo los
/// abiertos (`web`), y ningún dock lateral: todo va en el centro.
fn complete(state: &DockAreaState, web: &[u32], floating: &[PanelKind]) -> bool {
    fn walk<'a>(state: &'a PanelState, names: &mut Vec<&'a str>, web: &mut Vec<Option<u32>>) {
        if state.panel_name == WEB_PANEL {
            web.push(web_id(&state.info));
        } else {
            names.push(&state.panel_name);
        }
        for child in &state.children {
            walk(child, names, web);
        }
    }
    if state.left_dock.is_some() || state.right_dock.is_some() || state.bottom_dock.is_some() {
        return false;
    }
    let (mut names, mut found) = (Vec::new(), Vec::new());
    walk(&state.center, &mut names, &mut found);
    let mut expected: Vec<_> = web.iter().copied().map(Some).collect();
    expected.sort();
    found.sort();
    let count = |kind: &PanelKind| names.iter().filter(|name| **name == kind.name()).count();
    PanelKind::ALL.iter().all(|kind| count(kind) == usize::from(!floating.contains(kind))) && found == expected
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
        assert!(!complete(&DockAreaState::default(), &[], &[]), "sin paneles");
    }

    #[core::prelude::v1::test]
    fn saved_web_panels_must_match_the_open_ones() {
        let panel = |name: &str, info: serde_json::Value| {
            let mut state = PanelState::new(name);
            state.info = PanelInfo::panel(info);
            state
        };
        let mut center = PanelState::new("root");
        center.children = PanelKind::ALL.iter().map(|k| PanelState::new(k.name())).collect();
        let mut state = DockAreaState { center, ..DockAreaState::default() };
        assert!(complete(&state, &[], &[]));
        state.center.children.push(panel(WEB_PANEL, serde_json::json!({ "id": 4 })));
        assert!(complete(&state, &[4], &[]));
        assert!(!complete(&state, &[], &[]), "uno que ya no está abierto");
        assert!(!complete(&state, &[4, 5], &[]), "falta uno abierto");
        state.center.children.push(panel(WEB_PANEL, serde_json::json!({ "id": 4 })));
        assert!(!complete(&state, &[4], &[]), "repetido");
        assert_eq!(web_id(&PanelInfo::panel(serde_json::json!({ "id": 7 }))), Some(7));
        state.center.children.pop();
        // En su propia ventana: no puede estar también en el dock.
        assert!(!complete(&state, &[4], &[PanelKind::Mixer]));
        state.center.children.retain(|child| child.panel_name != "mixer");
        assert!(complete(&state, &[4], &[PanelKind::Mixer]));
        assert!(!complete(&state, &[4], &[]), "falta el mezclador");
        assert_eq!(web_id(&PanelInfo::panel(serde_json::Value::Null)), None);
    }
}

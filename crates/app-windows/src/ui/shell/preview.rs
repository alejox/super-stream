//! Edición en el preview, como en macOS: pulsar una fuente la selecciona,
//! arrastrarla la mueve, las esquinas la escalan (en proporción; con ⇧, libre)
//! y los laterales la recortan (con Alt, también las esquinas). Los bordes y
//! el centro se pegan a los del lienzo y a los de las demás fuentes, y cada
//! imán que actúa deja una guía. Las flechas la empujan (con ⇧, de 10 en 10).
//! Con el lienzo vertical activo se edita el lienzo que se pulsa.

use super::Shell;
use crate::config::{Canvas, Crop, Rect, contain};
use crate::engine::Command;
use crate::i18n::tr;
use crate::ui::{icon, palette};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;
use std::sync::Arc;
use superstream_core::snap::{Guide, Targets};

// Bordes que mueve un tirador (máscara de bits).
const LEFT: u8 = 1;
const TOP: u8 = 2;
const RIGHT: u8 = 4;
const BOTTOM: u8 = 8;
/// Medio lado de un tirador, en píxeles de pantalla.
const HANDLE: f32 = 6.;
/// Distancia del imán, en píxeles de pantalla.
const SNAP: f32 = 8.;
/// Separación entre los dos lienzos.
const GAP: f32 = 16.;
/// Tamaño mínimo de una fuente al escalarla.
const MIN_SIZE: f32 = 16.;

#[derive(Clone, Copy, PartialEq)]
enum DragKind {
    Move,
    /// Escala desde los bordes indicados.
    Resize(u8),
    /// Recorta (la fuente tiene ese tamaño original) por los bordes indicados.
    Crop(u8, (f32, f32)),
}

pub(super) struct Drag {
    canvas: Canvas,
    id: u64,
    kind: DragKind,
    start_mouse: (f32, f32),
    start_rect: Rect,
    start_crop: Crop,
    /// Se movió algo: al soltar se guarda.
    moved: bool,
}

/// Dónde se pinta cada lienzo dentro del escenario: a la misma altura, uno
/// junto a otro y centrados.
fn canvas_rects(bounds: Bounds<Pixels>, canvases: &[(Canvas, (u32, u32))]) -> Vec<(Canvas, Bounds<Pixels>)> {
    let (bw, bh) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let aspects: Vec<f32> = canvases.iter().map(|(_, (w, h))| *w.max(&1) as f32 / *h.max(&1) as f32).collect();
    let gaps = GAP * canvases.len().saturating_sub(1) as f32;
    let height = bh.min((bw - gaps).max(1.) / aspects.iter().sum::<f32>().max(0.01)).max(1.);
    let total = aspects.iter().map(|a| a * height).sum::<f32>() + gaps;
    let mut x = f32::from(bounds.origin.x) + (bw - total) / 2.;
    let y = f32::from(bounds.origin.y) + (bh - height) / 2.;
    canvases
        .iter()
        .zip(aspects)
        .map(|((canvas, _), aspect)| {
            let rect = Bounds::new(point(px(x), px(y)), size(px(aspect * height), px(height)));
            x += aspect * height + GAP;
            (*canvas, rect)
        })
        .collect()
}

/// Tiradores de la caja de selección: posición y bordes que arrastran.
/// Las esquinas van primero para que ganen si se solapan con un lateral.
fn handles((x, y, w, h): Rect) -> [((f32, f32), u8); 8] {
    [
        ((x, y), LEFT | TOP),
        ((x + w, y), RIGHT | TOP),
        ((x, y + h), LEFT | BOTTOM),
        ((x + w, y + h), RIGHT | BOTTOM),
        ((x + w / 2., y), TOP),
        ((x + w / 2., y + h), BOTTOM),
        ((x, y + h / 2.), LEFT),
        ((x + w, y + h / 2.), RIGHT),
    ]
}

/// Recorte y caja resultantes de arrastrar los bordes `edges` de una fuente de
/// tamaño original `native` un desplazamiento `delta` en píxeles de lienzo.
fn drag_crop(edges: u8, delta: (f32, f32), native: (f32, f32), rect: Rect, crop: Crop) -> (Rect, Crop) {
    // El recorte va en píxeles originales: se convierte con la escala de la fuente.
    let (_, scale) = contain(rect, crop.visible(native));
    let (ux, uy) = (delta.0 / scale.max(1e-6), delta.1 / scale.max(1e-6));
    let start = crop.clamped(native);
    let mut next = start;
    // Cada borde arrastrado choca contra el opuesto, que no se mueve.
    let room = |fixed: f32, size: f32| (size - fixed - crate::config::MIN_VISIBLE).max(0.);
    if edges & LEFT != 0 {
        next.left = (start.left + ux).clamp(0., room(start.right, native.0));
    }
    if edges & RIGHT != 0 {
        next.right = (start.right - ux).clamp(0., room(start.left, native.0));
    }
    if edges & TOP != 0 {
        next.top = (start.top + uy).clamp(0., room(start.bottom, native.1));
    }
    if edges & BOTTOM != 0 {
        next.bottom = (start.bottom - uy).clamp(0., room(start.top, native.1));
    }
    let next = next.clamped(native);
    (start.recrop_rect(next, rect, native), next)
}

/// La caja nueva al arrastrar: mover, escalar o recortar, con imán.
fn dragged(drag: &Drag, pos: (f32, f32), free: bool, snap: f32, targets: &Targets, guides: &mut Vec<Guide>) -> (Rect, Crop) {
    let (dx, dy) = (pos.0 - drag.start_mouse.0, pos.1 - drag.start_mouse.1);
    let (sx, sy, sw, sh) = drag.start_rect;
    let snapping = !free && snap > 0.;
    let rect = match drag.kind {
        DragKind::Move => {
            let (mut x, mut y) = (sx + dx, sy + dy);
            if snapping {
                let (gx, gy);
                (x, gx) = targets.snap_span(true, x, sw, snap);
                (y, gy) = targets.snap_span(false, y, sh, snap);
                guides.extend(gx.into_iter().chain(gy));
            }
            (x.round(), y.round(), sw, sh)
        }
        DragKind::Resize(edges) if edges.count_ones() == 1 => {
            // Lateral (fuentes que no se recortan): un solo eje, con imán en el borde.
            let (mut x, mut y, mut w, mut h) = (sx, sy, sw, sh);
            let vertical = matches!(edges, LEFT | RIGHT);
            let edge = match edges {
                LEFT => sx + dx.min(sw - MIN_SIZE),
                RIGHT => sx + sw + dx,
                TOP => sy + dy.min(sh - MIN_SIZE),
                _ => sy + sh + dy,
            };
            let (edge, guide) = if snapping { targets.snap_edge(vertical, edge, snap) } else { (edge, None) };
            guides.extend(guide);
            match edges {
                LEFT => (x, w) = (edge.min(sx + sw - MIN_SIZE), (sx + sw - edge).max(MIN_SIZE)),
                RIGHT => w = (edge - sx).max(MIN_SIZE),
                TOP => (y, h) = (edge.min(sy + sh - MIN_SIZE), (sy + sh - edge).max(MIN_SIZE)),
                _ => h = (edge - sy).max(MIN_SIZE),
            }
            (x.round(), y.round(), w.round(), h.round())
        }
        DragKind::Resize(edges) => {
            let right = edges & RIGHT != 0;
            let bottom = edges & BOTTOM != 0;
            let mut w = (sw + if right { dx } else { -dx }).max(MIN_SIZE);
            let mut h = if free { (sh + if bottom { dy } else { -dy }).max(MIN_SIZE) } else { w * sh / sw.max(1.) };
            if snapping {
                // En proporción: se imanta el borde que quede más cerca y el otro lo sigue.
                let ratio = sw.max(1.) / sh.max(1.);
                let ex = if right { sx + w } else { sx + sw - w };
                let ey = if bottom { sy + h } else { sy + sh - h };
                let (sx_edge, gx) = targets.snap_edge(true, ex, snap);
                let (sy_edge, gy) = targets.snap_edge(false, ey, snap);
                let by_x = gx.map(|g| ((sx_edge - ex).abs(), g));
                let by_y = gy.map(|g| ((sy_edge - ey).abs(), g));
                match (by_x, by_y) {
                    (Some((dx_, g)), by_y) if by_y.is_none_or(|(dy_, _)| dx_ <= dy_) => {
                        w = (if right { sx_edge - sx } else { sx + sw - sx_edge }).max(MIN_SIZE);
                        h = w / ratio;
                        guides.push(g);
                    }
                    (_, Some((_, g))) => {
                        h = (if bottom { sy_edge - sy } else { sy + sh - sy_edge }).max(MIN_SIZE);
                        w = h * ratio;
                        guides.push(g);
                    }
                    _ => {}
                }
            }
            let x = if right { sx } else { sx + sw - w };
            let y = if bottom { sy } else { sy + sh - h };
            (x.round(), y.round(), w.round(), h.round())
        }
        DragKind::Crop(edges, native) => return drag_crop(edges, (dx, dy), native, drag.start_rect, drag.start_crop),
    };
    (rect, drag.start_crop)
}

impl Shell {
    /// Los lienzos que enseña el preview, con su tamaño.
    fn shown_canvases(&self) -> Vec<(Canvas, (u32, u32))> {
        let mut canvases = vec![(Canvas::Main, self.config.canvas_size(Canvas::Main))];
        if self.config.vertical.enabled && self.vpreview.is_some() {
            canvases.push((Canvas::Vertical, self.config.canvas_size(Canvas::Vertical)));
        }
        canvases
    }

    /// El lienzo bajo `position` (o el más cercano) y la posición en sus
    /// coordenadas, con los píxeles de lienzo que mide un píxel de pantalla.
    fn to_canvas(&self, position: Point<Pixels>, pick: bool) -> Option<(Canvas, (f32, f32), f32)> {
        let bounds = self.stage_bounds.get()?;
        let canvases = self.shown_canvases();
        let rects = canvas_rects(bounds, &canvases);
        let (canvas, rect) = if pick {
            let distance = |r: &Bounds<Pixels>| {
                let center = r.center();
                (f32::from(center.x) - f32::from(position.x)).abs()
            };
            rects.iter().find(|(_, r)| r.contains(&position)).or_else(|| rects.iter().min_by(|a, b| distance(&a.1).total_cmp(&distance(&b.1))))?
        } else {
            rects.iter().find(|(c, _)| *c == self.editing)?
        };
        let width = f32::from(rect.size.width);
        if width < 1. {
            return None;
        }
        let (cw, _) = self.config.canvas_size(*canvas);
        let scale = cw as f32 / width;
        let x = f32::from(position.x - rect.origin.x) * scale;
        let y = f32::from(position.y - rect.origin.y) * scale;
        Some((*canvas, (x, y), scale))
    }

    /// Tamaño original de una fuente (el de su última imagen), si se conoce.
    fn native_size(&self, id: u64) -> Option<(f32, f32)> {
        self.stats.native.iter().find(|(sid, _)| *sid == id).map(|(_, (w, h))| (*w as f32, *h as f32))
    }

    /// Manda la escena al motor sin guardar (mientras se arrastra).
    fn send_scene(&self) {
        self.engine.send(Command::Scene(self.config.program_scene()));
    }

    fn stage_mouse_down(&mut self, position: Point<Pixels>, crop_modifier: bool, cx: &mut Context<Self>) {
        let Some((canvas, pos, scale)) = self.to_canvas(position, true) else { return };
        self.editing = canvas;
        self.drag = None;
        let radius = HANDLE * scale;
        // 1) Tiradores de la fuente seleccionada.
        let selected = self.selected_source.and_then(|id| self.config.active_scene().sources.iter().find(|s| s.id == id));
        if let Some(source) = selected.filter(|s| !s.locked) {
            let layout = source.layout(canvas);
            let rect = (layout.x, layout.y, layout.w, layout.h);
            let hit = handles(rect).into_iter().find(|((hx, hy), _)| (pos.0 - hx).abs() <= radius && (pos.1 - hy).abs() <= radius);
            if let (Some((_, edges)), true) = (hit, layout.visible) {
                let corner = edges.count_ones() == 2;
                // Sin una imagen todavía no se conoce el tamaño original y no se puede recortar.
                let native = self.native_size(source.id).filter(|_| source.kind.supports_crop());
                let kind = match native {
                    Some(native) if !corner || crop_modifier => DragKind::Crop(edges, native),
                    _ => DragKind::Resize(edges),
                };
                self.drag = Some(Drag { canvas, id: source.id, kind, start_mouse: pos, start_rect: rect, start_crop: layout.crop, moved: false });
                cx.notify();
                return;
            }
        }
        // 2) La fuente bajo el cursor, de delante hacia atrás.
        let hit = self.config.active_scene().sources.iter().rev().find_map(|source| {
            let l = source.layout(canvas);
            (l.visible && pos.0 >= l.x && pos.0 <= l.x + l.w && pos.1 >= l.y && pos.1 <= l.y + l.h)
                .then_some((source.id, source.locked, (l.x, l.y, l.w, l.h), l.crop))
        });
        match hit {
            Some((id, locked, rect, crop)) => {
                self.selected_source = Some(id);
                self.drag = (!locked).then_some(Drag {
                    canvas,
                    id,
                    kind: DragKind::Move,
                    start_mouse: pos,
                    start_rect: rect,
                    start_crop: crop,
                    moved: false,
                });
            }
            None => self.selected_source = None,
        }
        cx.notify();
    }

    fn stage_mouse_move(&mut self, position: Point<Pixels>, free: bool, cx: &mut Context<Self>) {
        let Some(drag) = &self.drag else { return };
        let Some((_, pos, scale)) = self.to_canvas(position, false) else { return };
        let canvas = drag.canvas;
        let (cw, ch) = self.config.canvas_size(canvas);
        let targets = Targets::new(
            (cw as f32, ch as f32),
            self.config
                .program_scene()
                .sources
                .iter()
                .filter(|s| s.id != drag.id)
                .map(|s| s.layout(canvas))
                .filter(|l| l.visible)
                .map(|l| (l.x, l.y, l.w, l.h)),
        );
        let mut guides = Vec::new();
        let (rect, crop) = dragged(drag, pos, free, SNAP * scale, &targets, &mut guides);
        let id = drag.id;
        let changed = self
            .config
            .active_scene_mut()
            .sources
            .iter_mut()
            .find(|s| s.id == id)
            .is_some_and(|source| source.set_geometry(canvas, rect, crop));
        if changed {
            if let Some(drag) = &mut self.drag {
                drag.moved = true;
            }
            self.send_scene();
        }
        if changed || guides != self.guides {
            self.guides = guides;
            cx.notify();
        }
    }

    fn stage_mouse_up(&mut self, cx: &mut Context<Self>) {
        self.guides.clear();
        if self.drag.take().is_some_and(|d| d.moved) {
            self.save();
        }
        cx.notify();
    }

    /// Empuja la fuente seleccionada en el lienzo que se edita.
    fn nudge(&mut self, dx: f32, dy: f32, cx: &mut Context<Self>) {
        let Some(id) = self.selected_source else { return };
        let canvas = self.editing;
        let Some(source) = self.config.active_scene_mut().sources.iter_mut().find(|s| s.id == id && !s.locked) else { return };
        let l = source.layout(canvas);
        if source.set_geometry(canvas, (l.x + dx, l.y + dy, l.w, l.h), l.crop) {
            self.scene_changed(cx);
        }
    }

    /// Ajusta la fuente seleccionada al lienzo, sin deformarla, o la centra.
    fn fit_selected(&mut self, fill: bool, cx: &mut Context<Self>) {
        let Some(id) = self.selected_source else { return };
        let canvas = self.editing;
        let (cw, ch) = self.config.canvas_size(canvas);
        let (cw, ch) = (cw as f32, ch as f32);
        let native = self.native_size(id);
        let Some(source) = self.config.active_scene_mut().sources.iter_mut().find(|s| s.id == id && !s.locked) else { return };
        let l = source.layout(canvas);
        let (w, h) = if fill {
            // Con recorte se ajusta la parte visible, no la imagen completa.
            let (nw, nh) = native.filter(|_| source.kind.supports_crop()).map(|n| l.crop.visible(n)).unwrap_or((l.w.max(1.), l.h.max(1.)));
            let scale = (cw / nw).min(ch / nh);
            ((nw * scale).round(), (nh * scale).round())
        } else {
            (l.w, l.h)
        };
        let rect = (((cw - w) / 2.).round(), ((ch - h) / 2.).round(), w, h);
        if source.set_geometry(canvas, rect, l.crop) {
            self.scene_changed(cx);
        }
    }

    fn stage_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let step = if event.keystroke.modifiers.shift { 10. } else { 1. };
        match event.keystroke.key.as_str() {
            "left" => self.nudge(-step, 0., cx),
            "right" => self.nudge(step, 0., cx),
            "up" => self.nudge(0., -step, cx),
            "down" => self.nudge(0., step, cx),
            "delete" => {
                if let Some(id) = self.selected_source {
                    self.remove_source(id, cx);
                }
            }
            "escape" => {
                self.selected_source = None;
                cx.notify();
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    /// Los lienzos con la selección, sus tiradores y las guías del imán.
    pub(super) fn render_stage(&self, main: Arc<RenderImage>, cx: &mut Context<Self>) -> AnyElement {
        let canvases = self.shown_canvases();
        let editing = if canvases.iter().any(|(c, _)| *c == self.editing) { self.editing } else { Canvas::Main };
        let images: Vec<(Canvas, Option<Arc<RenderImage>>)> =
            canvases.iter().map(|(c, _)| (*c, if *c == Canvas::Main { Some(main.clone()) } else { self.vpreview.clone() })).collect();
        let selection = self.selected_source.and_then(|id| self.config.active_scene().sources.iter().find(|s| s.id == id)).map(|source| {
            let l = source.layout(editing);
            ((l.x, l.y, l.w, l.h), source.locked, l.visible)
        });
        let guides = self.guides.clone();
        let (accent, muted, border) = (palette::accent(), cx.theme().muted_foreground, cx.theme().border);
        let bounds_cell = self.stage_bounds.clone();
        let two = canvases.len() > 1;
        let can_edit = selection.is_some_and(|(_, locked, visible)| !locked && visible);
        div()
            .id("stage")
            .relative()
            .size_full()
            .track_focus(&self.preview_focus)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                    window.focus(&this.preview_focus, cx);
                    this.stage_mouse_down(ev.position, ev.modifiers.alt, cx);
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                if ev.pressed_button == Some(MouseButton::Left) {
                    this.stage_mouse_move(ev.position, ev.modifiers.shift, cx);
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, cx| this.stage_mouse_up(cx)))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, cx| this.stage_mouse_up(cx)))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| this.stage_key(ev, cx)))
            .child(
                canvas(
                    move |bounds, _, _| {
                        bounds_cell.set(Some(bounds));
                        canvas_rects(bounds, &canvases).into_iter().zip(canvases).collect::<Vec<_>>()
                    },
                    move |_, rects, window, _| {
                        for ((canvas, rect), (_, (cw, _))) in &rects {
                            match images.iter().find(|(c, _)| c == canvas).and_then(|(_, i)| i.clone()) {
                                Some(image) => {
                                    let _ = window.paint_image(*rect, *rect, Corners::all(px(4.)), image, 0, false);
                                }
                                None => window.paint_quad(outline(*rect, border, BorderStyle::Solid)),
                            }
                            if *canvas != editing {
                                continue;
                            }
                            if two {
                                window.paint_quad(outline(rect.dilate(px(2.)), accent.opacity(0.6), BorderStyle::Solid));
                            }
                            let scale = f32::from(rect.size.width) / (*cw).max(1) as f32;
                            let to_screen = |x: f32, y: f32| point(rect.origin.x + px(x * scale), rect.origin.y + px(y * scale));
                            for guide in &guides {
                                let color = if guide.center { accent } else { muted };
                                let line = if guide.vertical {
                                    Bounds::new(to_screen(guide.at, 0.) - point(px(0.5), px(0.)), size(px(1.), rect.size.height))
                                } else {
                                    Bounds::new(to_screen(0., guide.at) - point(px(0.), px(0.5)), size(rect.size.width, px(1.)))
                                };
                                window.paint_quad(fill(line, color));
                            }
                            let Some(((x, y, w, h), locked, visible)) = selection else { continue };
                            if !visible {
                                continue;
                            }
                            let frame = Bounds::new(to_screen(x, y), size(px(w * scale), px(h * scale)));
                            window.paint_quad(outline(frame, accent, BorderStyle::Solid));
                            if locked {
                                continue;
                            }
                            for ((hx, hy), _) in handles((x, y, w, h)) {
                                let center = to_screen(hx, hy);
                                let knob = Bounds::new(center - point(px(HANDLE - 2.), px(HANDLE - 2.)), size(px(HANDLE * 2. - 4.), px(HANDLE * 2. - 4.)));
                                window.paint_quad(quad(knob, px(2.), white(), px(1.), accent, BorderStyle::Solid));
                            }
                        }
                    },
                )
                .absolute()
                .size_full(),
            )
            .when(can_edit, |el| {
                // Atajos de la fuente seleccionada, arriba a la izquierda.
                el.child(
                    h_flex()
                        .absolute()
                        .top_0()
                        .left_0()
                        .gap_1()
                        .child(
                            Button::new("stage-fit")
                                .ghost()
                                .xsmall()
                                .icon(icon("monitor"))
                                .tooltip(tr("Ajustar al lienzo", "Fit to canvas"))
                                .on_click(cx.listener(|this, _, _, cx| this.fit_selected(true, cx))),
                        )
                        .child(
                            Button::new("stage-center")
                                .ghost()
                                .xsmall()
                                .icon(icon("layers"))
                                .tooltip(tr("Centrar", "Center"))
                                .on_click(cx.listener(|this, _, _, cx| this.fit_selected(false, cx))),
                        ),
                )
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{BOTTOM, Crop, RIGHT, drag_crop, handles};

    #[test]
    fn crops_keep_what_was_visible_in_place() {
        // Una fuente 1920×1080 a mitad de tamaño: recortar 100 px de lienzo a la
        // derecha son 200 px de la imagen original.
        let (rect, crop) = drag_crop(RIGHT, (-100., 0.), (1920., 1080.), (0., 0., 960., 540.), Crop::default());
        assert_eq!(crop.right, 200.);
        assert_eq!(rect, (0., 0., 860., 540.));
        // La esquina inferior derecha es el cuarto tirador.
        assert_eq!(handles((0., 0., 10., 10.))[3], ((10., 10.), RIGHT | BOTTOM));
    }
}

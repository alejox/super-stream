//! Imán al mover o redimensionar fuentes en el lienzo: los bordes y el centro
//! de la fuente se pegan a los bordes y al centro del lienzo y a los bordes de
//! las demás fuentes (como en OBS), y cada imán que actúa deja una guía que la
//! interfaz dibuja.

/// Línea guía en coordenadas de lienzo: vertical (en `x = at`) u horizontal
/// (en `y = at`). `center`: es el centro del lienzo (se pinta distinta).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Guide {
    pub vertical: bool,
    pub at: f32,
    pub center: bool,
}

/// Dónde se puede pegar cada eje: bordes y centro del lienzo y bordes de las demás fuentes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Targets {
    pub xs: Vec<f32>,
    pub ys: Vec<f32>,
    canvas: (f32, f32),
}

impl Targets {
    /// `others`: rectángulos (x, y, ancho, alto) de las demás fuentes visibles.
    pub fn new(canvas: (f32, f32), others: impl IntoIterator<Item = (f32, f32, f32, f32)>) -> Self {
        let (cw, ch) = canvas;
        let mut xs = vec![0.0, cw / 2.0, cw];
        let mut ys = vec![0.0, ch / 2.0, ch];
        for (x, y, w, h) in others {
            xs.extend([x, x + w]);
            ys.extend([y, y + h]);
        }
        Self { xs, ys, canvas }
    }

    fn guide(&self, vertical: bool, at: f32) -> Guide {
        let middle = if vertical { self.canvas.0 } else { self.canvas.1 } / 2.0;
        Guide { vertical, at, center: (at - middle).abs() < 0.01 }
    }

    fn axis(&self, vertical: bool) -> &[f32] {
        if vertical { &self.xs } else { &self.ys }
    }

    /// Mueve en un eje un tramo que empieza en `start` y mide `size`: su
    /// inicio, su centro o su final se pega al objetivo más cercano a menos de
    /// `threshold`. Devuelve el nuevo inicio y la guía, si se pegó.
    pub fn snap_span(&self, vertical: bool, start: f32, size: f32, threshold: f32) -> (f32, Option<Guide>) {
        let anchors = [start, start + size / 2.0, start + size];
        let best = self
            .axis(vertical)
            .iter()
            .flat_map(|&target| anchors.iter().map(move |&anchor| (target, target - anchor)))
            .filter(|(_, delta)| delta.abs() <= threshold)
            .min_by(|a, b| a.1.abs().total_cmp(&b.1.abs()));
        match best {
            Some((target, delta)) => (start + delta, Some(self.guide(vertical, target))),
            None => (start, None),
        }
    }

    /// Un solo borde (al redimensionar): se pega al objetivo más cercano.
    pub fn snap_edge(&self, vertical: bool, edge: f32, threshold: f32) -> (f32, Option<Guide>) {
        let best = self
            .axis(vertical)
            .iter()
            .map(|&target| (target, target - edge))
            .filter(|(_, delta)| delta.abs() <= threshold)
            .min_by(|a, b| a.1.abs().total_cmp(&b.1.abs()));
        match best {
            Some((target, _)) => (target, Some(self.guide(vertical, target))),
            None => (edge, None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Guide, Targets};

    #[test]
    fn spans_snap_their_edges_or_center_to_the_canvas() {
        let targets = Targets::new((1920.0, 1080.0), []);
        // El centro de una fuente de 400 px cerca del centro del lienzo.
        let (x, guide) = targets.snap_span(true, 757.0, 400.0, 8.0);
        assert_eq!(x, 760.0);
        assert_eq!(guide, Some(Guide { vertical: true, at: 960.0, center: true }));
        // El borde derecho, cerca del borde del lienzo.
        let (x, guide) = targets.snap_span(true, 1515.0, 400.0, 8.0);
        assert_eq!(x, 1520.0);
        assert_eq!(guide, Some(Guide { vertical: true, at: 1920.0, center: false }));
        // Lejos de todo: no se mueve.
        assert_eq!(targets.snap_span(false, 300.0, 200.0, 8.0), (300.0, None));
    }

    #[test]
    fn spans_and_edges_snap_to_other_sources() {
        let targets = Targets::new((1920.0, 1080.0), [(100.0, 100.0, 300.0, 200.0)]);
        // El borde izquierdo de la fuente junto al derecho de la otra (400).
        let (x, guide) = targets.snap_span(true, 404.0, 50.0, 8.0);
        assert_eq!((x, guide.map(|g| g.at)), (400.0, Some(400.0)));
        // El borde inferior se pega al de la otra (300) al redimensionar.
        let (y, guide) = targets.snap_edge(false, 295.0, 8.0);
        assert_eq!((y, guide.map(|g| (g.vertical, g.center))), (300.0, Some((false, false))));
        // Gana el objetivo más cercano: el borde izquierdo (100) a 2 px antes
        // que el centro del lienzo.
        let (x, guide) = targets.snap_span(true, 102.0, 1700.0, 8.0);
        assert_eq!((x, guide.map(|g| g.at)), (100.0, Some(100.0)));
        // El centro de las demás fuentes no imanta (sólo el del lienzo).
        assert_eq!(targets.snap_span(true, 246.0, 10.0, 3.0).0, 246.0);
    }
}

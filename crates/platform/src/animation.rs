//! Imágenes animadas (GIF) con ImageIO: cada fotograma ya compuesto sobre los
//! anteriores, con su duración.

use objc2_core_foundation::{CFData, CFDictionary, CFNumber, CFRetained};
use objc2_core_graphics::CGImage;
use objc2_image_io::{
    CGImageSource, kCGImagePropertyGIFDelayTime, kCGImagePropertyGIFDictionary, kCGImagePropertyGIFUnclampedDelayTime,
};
use std::time::Duration;

/// Como los navegadores: un retardo de 0 o 1 centésimas se lee como 0,1 s
/// (muchos GIF lo declaran esperando ese comportamiento).
const MIN_DELAY: Duration = Duration::from_millis(20);
const DEFAULT_DELAY: Duration = Duration::from_millis(100);

pub struct Animation {
    source: CFRetained<CGImageSource>,
    count: usize,
}

// SAFETY: `CGImageSource` es seguro entre hilos (documentado por Apple); aquí
// sólo lo usa el hilo que reproduce la animación.
unsafe impl Send for Animation {}

impl Animation {
    pub fn open(path: &str) -> Option<Self> {
        let bytes = std::fs::read(path).ok()?;
        let data = CFData::from_bytes(&bytes);
        // SAFETY: datos válidos; sin opciones.
        let source = unsafe { CGImageSource::with_data(&data, None) }?;
        // SAFETY: fuente válida.
        let count = unsafe { source.count() };
        (count > 0).then_some(Self { source, count })
    }

    pub fn len(&self) -> usize {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Fotograma `index`, ya compuesto (ImageIO aplica la disposición de los anteriores).
    pub fn frame(&self, index: usize) -> Option<CFRetained<CGImage>> {
        objc2::rc::autoreleasepool(|_| {
            // SAFETY: índice comprobado; sin opciones.
            (index < self.count).then(|| unsafe { self.source.image_at_index(index, None) }).flatten()
        })
    }

    /// Cuánto se ve el fotograma `index`.
    pub fn delay(&self, index: usize) -> Duration {
        objc2::rc::autoreleasepool(|_| {
            // SAFETY: índice comprobado; sin opciones. Las claves son constantes de ImageIO.
            let secs = unsafe {
                let properties = self.source.properties_at_index(index, None);
                properties.as_deref().and_then(|p| {
                    let gif = crate::cf::string_keyed(p).get(kCGImagePropertyGIFDictionary)?.downcast::<CFDictionary>().ok()?;
                    let gif = crate::cf::string_keyed(&gif);
                    let number = |key| gif.get(key)?.downcast::<CFNumber>().ok()?.as_f64();
                    number(kCGImagePropertyGIFUnclampedDelayTime).filter(|s| *s > 0.0).or_else(|| number(kCGImagePropertyGIFDelayTime))
                })
            };
            match secs {
                Some(secs) if secs.is_finite() && secs > 0.011 => Duration::from_secs_f64(secs.min(60.0)).max(MIN_DELAY),
                _ => DEFAULT_DELAY,
            }
        })
    }
}

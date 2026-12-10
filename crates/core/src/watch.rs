//! Lectura de un chat en su propio hilo, que termina al soltar el `Watch`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Conexión activa de sólo lectura. Al soltarla, su hilo se cierra.
pub struct Watch {
    stop: Arc<AtomicBool>,
}

impl Watch {
    /// El `Watch` y la señal que mira su hilo.
    pub fn new() -> (Watch, Arc<AtomicBool>) {
        let stop = Arc::new(AtomicBool::new(false));
        (Watch { stop: stop.clone() }, stop)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

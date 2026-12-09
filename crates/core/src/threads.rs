//! Prioridad de los hilos del motor, sin saber del sistema: cada app instala
//! al arrancar el gancho que la traduce (QoS en macOS, prioridades en Windows).

use std::sync::OnceLock;

/// Qué tan urgente es un hilo. El mismo vocabulario en todos los motores.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Priority {
    /// Audio y vídeo en tiempo real.
    Realtime,
    /// Lo que el usuario está esperando (codificar, enviar).
    High,
    Normal,
    /// Trabajo de fondo (miniaturas, descargas).
    Low,
}

static HOOK: OnceLock<fn(Priority) -> bool> = OnceLock::new();

/// Instala la función que aplica la prioridad al hilo actual (una vez por proceso).
pub fn install(hook: fn(Priority) -> bool) {
    let _ = HOOK.set(hook);
}

/// Pide esta prioridad para el hilo actual. Sin gancho (tests), no hace nada.
pub fn set_current(priority: Priority) -> bool {
    HOOK.get().is_some_and(|hook| hook(priority))
}

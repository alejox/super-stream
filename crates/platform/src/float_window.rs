//! Ventana que flota sobre todo (la ventana flotante del chat, para jugar con
//! un solo monitor).

use objc2_app_kit::{NSView, NSWindowCollectionBehavior, NSWindowSharingType};
use std::ffi::c_void;

/// `NSStatusWindowLevel`: por encima de las ventanas normales y de las
/// flotantes de otras apps (también de un juego en pantalla completa sin bordes).
const STATUS_WINDOW_LEVEL: isize = 25;

/// Pone la ventana de `ns_view` por encima de todo, en todos los escritorios y
/// fuera de las capturas de pantalla (no sale en una captura de pantalla de
/// Super Stream ni de OBS). Con `click_through`, el ratón la atraviesa.
///
/// `ns_view` es el `NSView` de una ventana viva y se llama en el hilo principal.
pub fn float_above_all(ns_view: *mut c_void, click_through: bool, opacity: f64) {
    if ns_view.is_null() {
        return;
    }
    // SAFETY: GPUI entrega el NSView de su ventana, vivo mientras ésta lo esté,
    // y esto corre en el hilo principal (donde GPUI pinta).
    let view: &NSView = unsafe { &*(ns_view as *const NSView) };
    let Some(window) = view.window() else { return };
    // Un NSPanel se esconde al pasar a otra app (al juego): aquí no.
    window.setHidesOnDeactivate(false);
    window.setCanHide(false);
    window.setLevel(STATUS_WINDOW_LEVEL);
    window.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::IgnoresCycle,
    );
    window.setSharingType(NSWindowSharingType::None);
    window.setIgnoresMouseEvents(click_through);
    window.setAlphaValue(opacity.clamp(0.2, 1.0));
}

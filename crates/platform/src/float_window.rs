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

/// La ventana del `NSView` que da GPUI.
///
/// # Safety
/// `ns_view` es el `NSView` de una ventana viva, en el hilo principal.
unsafe fn window_of(ns_view: std::ptr::NonNull<c_void>) -> Option<objc2::rc::Retained<objc2_app_kit::NSWindow>> {
    // SAFETY: lo garantiza quien llama.
    let view: &NSView = unsafe { ns_view.cast::<NSView>().as_ref() };
    view.window()
}

/// Ancla la ventana de `child` a la de `parent` (con `attach`) o la suelta:
/// anclada, se mueve con ella, se minimiza con ella y queda siempre encima.
/// Las dos vistas son de ventanas vivas de GPUI; en el hilo principal.
pub fn attach(child: std::ptr::NonNull<c_void>, parent: std::ptr::NonNull<c_void>, attach: bool) {
    // SAFETY: GPUI entrega el NSView de sus ventanas, vivas mientras se usan aquí.
    let (Some(child), Some(parent)) = (unsafe { window_of(child) }, unsafe { window_of(parent) }) else { return };
    let current = child.parentWindow();
    let attached = current.as_deref().is_some_and(|p| std::ptr::eq(p, &*parent));
    if attach && !attached {
        // SAFETY: ventanas vivas en el hilo principal; una hija sólo tiene un padre.
        unsafe { parent.addChildWindow_ordered(&child, objc2_app_kit::NSWindowOrderingMode::Above) };
    } else if !attach && attached {
        parent.removeChildWindow(&child);
    }
}

/// Mueve la ventana de `ns_view` para que su esquina de arriba a la izquierda
/// quede en `(x, y)`, en las coordenadas de pantalla de GPUI (desde arriba a la
/// izquierda de la pantalla principal). En el hilo principal.
pub fn move_to(ns_view: std::ptr::NonNull<c_void>, x: f64, y: f64) {
    // SAFETY: GPUI entrega el NSView de su ventana, viva mientras se usa aquí.
    let Some(window) = (unsafe { window_of(ns_view) }) else { return };
    let Some(mtm) = objc2::MainThreadMarker::new() else { return };
    // AppKit cuenta desde abajo de la pantalla principal (la primera de la lista).
    let screens = objc2_app_kit::NSScreen::screens(mtm);
    let Some(primary) = screens.firstObject() else { return };
    let height = primary.frame().size.height;
    window.setFrameTopLeftPoint(objc2_core_foundation::CGPoint::new(x, height - y));
}

//! Página web interactiva dentro de la ventana de la app (los paneles web del
//! dock): un `WKWebView` encima de la vista de GPUI, colocado sobre el hueco de
//! su panel. La sesión (cookies, inicios de sesión) es la de WebKit por
//! defecto, persistente entre arranques.
//!
//! Todo en el hilo principal (los tipos de AppKit/WebKit no son `Send`).

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{NSResponder, NSView, NSWindowOrderingMode};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSString, NSURL, NSURLRequest};
use objc2_web_kit::{
    WKNavigationAction, WKUIDelegate, WKWebView, WKWebViewConfiguration, WKWindowFeatures,
};
use std::ffi::c_void;
use std::ptr::NonNull;

define_class!(
    // SAFETY: NSObject no tiene requisitos de subclase; sólo se usa en el hilo principal.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "SuperStreamWebDockUIDelegate"]
    struct UiDelegate;

    // SAFETY: NSObjectProtocol no tiene requisitos adicionales.
    unsafe impl NSObjectProtocol for UiDelegate {}

    // SAFETY: firma idéntica a la de WKUIDelegate.
    unsafe impl WKUIDelegate for UiDelegate {
        /// Un enlace que abriría otra ventana (`target="_blank"`, `window.open`)
        /// se abre en el mismo panel.
        #[unsafe(method(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:))]
        fn create_web_view(
            &self,
            view: &WKWebView,
            _config: &WKWebViewConfiguration,
            action: &WKNavigationAction,
            _features: &WKWindowFeatures,
        ) -> *mut WKWebView {
            // SAFETY: vista y petición válidas, en el hilo principal.
            unsafe {
                view.loadRequest(&action.request());
            }
            std::ptr::null_mut()
        }
    }
);

impl UiDelegate {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: `init` de NSObject sobre instancia recién reservada.
        unsafe { msg_send![super(this), init] }
    }
}

/// La vista de GPUI a partir del puntero que da su `raw_window_handle`.
///
/// # Safety
/// `ns_view` es el `NSView` de una ventana viva, en el hilo principal.
unsafe fn host<'a>(ns_view: NonNull<c_void>) -> &'a NSView {
    // SAFETY: lo garantiza quien llama.
    unsafe { ns_view.cast::<NSView>().as_ref() }
}

/// Página web dentro de la ventana. Al soltarla se quita de la ventana.
pub struct WebDock {
    view: Retained<WKWebView>,
    /// La vista de GPUI, que recupera el teclado al ocultar la página.
    host: objc2::rc::Weak<NSView>,
    _delegate: Retained<UiDelegate>,
    shown: bool,
    frame: Option<(f64, f64, f64, f64)>,
}

impl WebDock {
    /// Crea la página (oculta, sin cargar nada) encima de la vista de GPUI
    /// `ns_view`. `None` si la vista no está en una ventana.
    pub fn new(ns_view: NonNull<c_void>) -> Option<Self> {
        let mtm = MainThreadMarker::new()?;
        // SAFETY: GPUI entrega el NSView de su ventana, vivo mientras ésta lo esté.
        let gpui = unsafe { host(ns_view) };
        // SAFETY: vista viva en el hilo principal.
        let parent = unsafe { gpui.superview() }?;
        autoreleasepool(|_| {
            // SAFETY: objetos de AppKit/WebKit creados y usados en el hilo principal.
            unsafe {
                let config = WKWebViewConfiguration::new(mtm);
                let rect = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(1.0, 1.0));
                let view = WKWebView::initWithFrame_configuration(WKWebView::alloc(mtm), rect, &config);
                let delegate = UiDelegate::new(mtm);
                view.setUIDelegate(Some(ProtocolObject::from_ref(&*delegate)));
                view.setAllowsBackForwardNavigationGestures(true);
                view.setHidden(true);
                // Hermana de la vista de GPUI, por encima: la de GPUI no admite subvistas
                // (su capa es la de Metal).
                parent.addSubview_positioned_relativeTo(&view, NSWindowOrderingMode::Above, Some(gpui));
                Some(Self { view, host: objc2::rc::Weak::from(gpui), _delegate: delegate, shown: false, frame: None })
            }
        })
    }

    /// Carga `url` (con esquema: `https://…`). `false` si no es válida.
    pub fn load(&self, url: &str) -> bool {
        autoreleasepool(|_| {
            let Some(nsurl) = NSURL::URLWithString(&NSString::from_str(url)) else { return false };
            if nsurl.scheme().is_none() {
                return false;
            }
            // SAFETY: vista válida en el hilo principal.
            unsafe {
                self.view.loadRequest(&NSURLRequest::requestWithURL(&nsurl));
            }
            true
        })
    }

    pub fn reload(&self) {
        // SAFETY: vista válida en el hilo principal.
        unsafe {
            self.view.reload();
        }
    }

    /// Coloca la página en `(x, y, ancho, alto)` puntos, desde la esquina de
    /// arriba a la izquierda de la ventana, o la oculta con `None`.
    pub fn place(&mut self, frame: Option<(f64, f64, f64, f64)>) {
        let Some((x, y, w, h)) = frame.filter(|&(_, _, w, h)| w >= 1.0 && h >= 1.0) else {
            if self.shown {
                self.shown = false;
                self.release_focus();
                self.view.setHidden(true);
            }
            return;
        };
        if self.frame != Some((x, y, w, h)) {
            self.frame = Some((x, y, w, h));
            // SAFETY: vista viva en el hilo principal.
            let Some(parent) = (unsafe { self.view.superview() }) else { return };
            let height = parent.bounds().size.height;
            let y = if parent.isFlipped() { y } else { height - y - h };
            self.view.setFrame(CGRect::new(CGPoint::new(x, y), CGSize::new(w, h)));
        }
        if !self.shown {
            self.shown = true;
            self.view.setHidden(false);
        }
    }

    /// Si el teclado lo tiene la página, se lo devuelve a la ventana.
    fn release_focus(&self) {
        let Some(window) = self.view.window() else { return };
        let Some(responder) = window.firstResponder() else { return };
        if is_inside(&responder, &self.view) {
            window.makeFirstResponder(self.host.load().as_deref().map(|host| host as &NSResponder));
        }
    }
}

/// `responder` es `view` o una vista dentro de ella.
fn is_inside(responder: &NSResponder, view: &NSView) -> bool {
    let Some(responder) = responder.downcast_ref::<NSView>() else { return false };
    responder.isDescendantOf(view)
}

/// Devuelve el teclado a la vista de GPUI si lo tiene otra (una página web):
/// la de GPUI no lo recupera sola al pulsar en ella.
pub fn focus_host(ns_view: NonNull<c_void>) {
    // SAFETY: GPUI entrega el NSView de su ventana, vivo mientras ésta lo esté.
    let gpui = unsafe { host(ns_view) };
    let Some(window) = gpui.window() else { return };
    let host: &NSResponder = gpui;
    if window.firstResponder().is_none_or(|r| !std::ptr::eq(&*r, host)) {
        window.makeFirstResponder(Some(gpui));
    }
}

impl Drop for WebDock {
    fn drop(&mut self) {
        autoreleasepool(|_| {
            self.release_focus();
            // SAFETY: vista válida en el hilo principal (WebDock no es Send).
            unsafe {
                self.view.setUIDelegate(None);
                self.view.stopLoading();
            }
            self.view.removeFromSuperview();
        });
    }
}

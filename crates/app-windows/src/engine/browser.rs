//! Fuente de navegador en Windows: una página de WebView2 fuera de pantalla
//! de la que se toman instantáneas a los fps de la fuente (lo mismo que en
//! macOS con WKWebView).
//!
//! Un hilo por fuente marca el ritmo: pide una instantánea cada vez (nunca dos
//! a la vez), la descarta si es idéntica a la anterior (una página quieta da
//! el mismo PNG) y, si no, la sube a la textura de la fuente. Si la página se
//! cuelga, muere su proceso o deja de dibujarse, se vuelve a abrir, cada vez
//! esperando más si sigue sin funcionar.

use super::video::Latest;
use crate::config::BrowserSource;
use crossbeam_channel::{RecvTimeoutError, bounded};
use platform::web::WebPage;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Una instantánea que no termina en este tiempo: la página está colgada.
const STUCK: Duration = Duration::from_secs(5);
/// Segundos seguidos de instantáneas fallidas tras los que se rehace la página.
const FAILING_SECS: u32 = 3;
/// Entre dos reaperturas; si tras rehacerla sigue sin dibujarse, cada vez el doble.
const RECREATE_EVERY: Duration = Duration::from_secs(10);
const RECREATE_MAX: Duration = Duration::from_secs(300);

/// La página de una fuente y su reloj. Al soltarla se cierra.
pub struct BrowserCapture {
    stop: Arc<AtomicBool>,
}

impl BrowserCapture {
    pub fn start(source: &BrowserSource, latest: Arc<Latest>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let (source, stopped) = (source.clone(), stop.clone());
        let spawned = std::thread::Builder::new().name("superstream-browser".into()).spawn(move || run(source, latest, stopped));
        if let Err(e) = spawned {
            log::warn!("No se pudo crear el hilo de la fuente de navegador: {e}");
        }
        Self { stop }
    }
}

impl Drop for BrowserCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// JavaScript que añade `css` a la página como hoja de estilos en cuanto hay documento.
fn css_script(css: &str) -> Option<String> {
    if css.trim().is_empty() {
        return None;
    }
    let literal = serde_json_string(css);
    Some(format!(
        "(function(){{function add(){{var s=document.createElement('style');s.textContent={literal};\
         (document.head||document.documentElement).appendChild(s);}}\
         if(document.head||document.documentElement){{add();}}else{{document.addEventListener('DOMContentLoaded',add);}}}})();"
    ))
}

/// `text` como literal de cadena de JavaScript.
fn serde_json_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            // Cerraría un <script> si alguien lo pegara en una página; por si acaso.
            '<' => out.push_str("\\u003c"),
            c if (c as u32) < 0x20 || c == '\u{2028}' || c == '\u{2029}' => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Sólo el servidor de una URL: las de los overlays llevan su clave en la ruta
/// o en los parámetros, y el registro no debe guardarla.
fn host_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.split(['/', '?', '#']).next().unwrap_or_default()
}

fn open(source: &BrowserSource) -> Option<WebPage> {
    let url = source.resolved_url()?;
    match WebPage::open(&url, (source.width, source.height), css_script(&source.css)) {
        Ok(page) => Some(page),
        Err(e) => {
            log::warn!("Fuente de navegador de {}: {e:#}", host_of(&url));
            None
        }
    }
}

fn run(source: BrowserSource, latest: Arc<Latest>, stop: Arc<AtomicBool>) {
    let host = host_of(&source.url).to_string();
    let fps = source.fps.clamp(1, 60);
    let interval = Duration::from_nanos(1_000_000_000 / u64::from(fps));
    let mut page = open(&source);
    // Cada apertura tiene su número: lo que llegue de una página ya cerrada se ignora.
    let mut generation = 0u64;
    let (tx, rx) = bounded::<(u64, anyhow::Result<Vec<u8>>)>(4);
    let mut pending_since: Option<Instant> = None;
    let mut failures = 0u32;
    let mut warned = false;
    let mut last_png: Vec<u8> = Vec::new();
    let mut drawn = 0u64;
    let (mut recreated_at, mut recreate_wait, mut drawn_then): (Option<Instant>, Duration, u64) = (None, RECREATE_EVERY, 0);
    let mut next = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        let wait = next.saturating_duration_since(Instant::now());
        match rx.recv_timeout(wait) {
            Ok((g, result)) => {
                if g != generation {
                    continue;
                }
                pending_since = None;
                match result {
                    Ok(png) => {
                        failures = 0;
                        warned = false;
                        drawn += 1;
                        // Una página quieta da la misma imagen: no hace falta volver a subirla.
                        if png != last_png {
                            match decode(&png) {
                                Ok((w, h, bgra)) => latest.store_bgra(w, h, &bgra),
                                Err(e) => log::warn!("Fuente de navegador de {host}: {e:#}"),
                            }
                            last_png = png;
                        }
                    }
                    Err(e) => {
                        failures += 1;
                        if !std::mem::replace(&mut warned, true) {
                            log::warn!("Fuente de navegador de {host}: {e:#}");
                        }
                    }
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
        next += interval;
        let now = Instant::now();
        if next < now {
            next = now + interval;
        }
        let crashed = page.as_ref().is_none_or(|p| p.crashed());
        let stuck = pending_since.is_some_and(|t| now.saturating_duration_since(t) >= STUCK);
        let failing = failures >= FAILING_SECS * fps;
        let cooldown = if crashed && recreated_at.is_none() { Duration::ZERO } else { recreate_wait };
        if (crashed || stuck || failing) && recreated_at.is_none_or(|t| now.saturating_duration_since(t) >= cooldown) {
            // Si tras la última reapertura no ha dibujado nada, se espera el doble.
            recreate_wait = if recreated_at.is_some() && drawn == drawn_then { (recreate_wait * 2).min(RECREATE_MAX) } else { RECREATE_EVERY };
            drawn_then = drawn;
            recreated_at = Some(now);
            let why = if crashed {
                "no tiene página (¿falta WebView2 o murió su proceso?)"
            } else if stuck {
                "no responde"
            } else {
                "dejó de dibujarse"
            };
            log::warn!("La fuente de navegador de {host} {why}: se vuelve a abrir");
            // La vieja se cierra antes de abrir la nueva.
            drop(page.take());
            generation += 1;
            pending_since = None;
            failures = 0;
            page = open(&source);
            continue;
        }
        // Una instantánea en curso como mucho.
        if pending_since.is_some() {
            continue;
        }
        let Some(page) = page.as_ref() else { continue };
        pending_since = Some(now);
        let (tx, g) = (tx.clone(), generation);
        page.capture(Box::new(move |result| {
            let _ = tx.try_send((g, result));
        }));
    }
}

/// PNG (RGBA sin premultiplicar) → BGRA premultiplicado, como lo mezcla el compositor.
fn decode(png: &[u8]) -> anyhow::Result<(u32, u32, Vec<u8>)> {
    let image = image::load_from_memory_with_format(png, image::ImageFormat::Png)?.to_rgba8();
    let (w, h) = image.dimensions();
    let mut bgra = image.into_raw();
    super::video::premultiply_to_bgra(&mut bgra);
    Ok((w, h, bgra))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn css_is_a_safe_js_string() {
        let script = css_script("body { content: \"</script>\" }\n").unwrap();
        assert!(script.contains(r#""body { content: \"\u003c/script>\" }\n""#));
        assert!(css_script("  ").is_none());
    }

    #[test]
    fn logs_only_the_host() {
        assert_eq!(host_of("https://streamelements.com/overlay/abc/secret?x=1"), "streamelements.com");
        assert_eq!(host_of("file:///C:/x.html"), "");
    }
}

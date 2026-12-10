//! Núcleo portable de Super Stream: lo que no depende del sistema operativo y
//! comparten el motor de macOS, el de Windows y las herramientas.
//!
//! - [`config`]: escenas, fuentes, destinos y ajustes (el archivo de configuración).
//! - [`i18n`]: español e inglés.
//! - [`flv`] y [`rtmp`]: empaquetado y envío del directo.
//! - [`h264`]: Annex B → AVCC y `avcC` (lo que entregan los codificadores de Windows).
//! - [`output`]: reparto del flujo codificado a N destinos, con reconexión.
//! - [`recorder`]: grabación MP4 que sobrevive a un cierre brusco.
//! - [`disk`]: espacio libre (Unix aquí; Windows pone su gancho).
//! - [`threads`]: prioridad de los hilos (cada app pone el gancho del sistema).
//! - [`twitch`] y [`youtube`]: inicio de sesión, clave de emisión y chat.
//! - [`bot`]: el bot propio del chat (comandos, mensajes automáticos, gracias).
//!
//! Aquí no hay `unsafe` ni nada de Metal, Direct3D, cámaras o micrófonos: eso
//! vive en cada motor.

#![forbid(unsafe_code)]

#[macro_use]
pub mod i18n;
pub mod bot;
pub mod config;
pub mod disk;
pub mod flv;
pub mod h264;
pub mod output;
pub mod recorder;
pub mod rtmp;
pub mod snap;
pub mod threads;
pub mod twitch;
pub mod watch;
pub mod websocket;
pub mod kick;
pub mod youtube;

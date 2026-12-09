//! Núcleo portable de Super Stream: lo que no depende del sistema operativo y
//! comparten el motor de macOS, el de Windows y las herramientas.
//!
//! - [`config`]: escenas, fuentes, destinos y ajustes (el archivo de configuración).
//! - [`i18n`]: español e inglés.
//! - [`flv`] y [`rtmp`]: empaquetado y envío del directo.
//! - [`twitch`] y [`youtube`]: inicio de sesión, clave de emisión y chat.
//!
//! Aquí no hay `unsafe` ni nada de Metal, Direct3D, cámaras o micrófonos: eso
//! vive en cada motor.

#![forbid(unsafe_code)]

#[macro_use]
pub mod i18n;
pub mod config;
pub mod flv;
pub mod rtmp;
pub mod twitch;
pub mod youtube;

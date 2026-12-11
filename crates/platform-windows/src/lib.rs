// SPDX-License-Identifier: GPL-3.0-only
// Super Stream © 2026 alejox. Based on Midulive by midudev
// (https://github.com/midudev/midulive). Additional terms under section 7 of
// the license (attribution, trademarks): see NOTICE.md.
//! Capa segura sobre las APIs de Windows que usa el motor de Windows de Super
//! Stream. Es el equivalente de `crates/platform` (macOS): todo el código
//! `unsafe` del motor vive aquí, y cada función pública es segura con
//! cualquier argumento.
//!
//! - [`gpu`]: dispositivo Direct3D 11, texturas y conversión BGRA → NV12 en la GPU.
//! - [`compositor`]: capas con transformación y opacidad sobre el lienzo (HLSL).
//! - [`display`]: monitores y ventanas que se pueden capturar.
//! - [`capture`]: captura de pantalla y ventanas con Windows.Graphics.Capture.
//! - [`encoder`]: codificador H.264 por hardware (Media Foundation).
//! - [`audio`]: micrófonos y audio del sistema (WASAPI) y codificador AAC.
//! - [`camera`]: cámaras (Media Foundation).
//! - [`media`]: archivos de vídeo y sonido (Source Reader de Media Foundation).
//! - [`process`]: prioridades de hilo, memoria y CPU del proceso, idioma.
//! - [`system`]: CPU, memoria, versión de Windows y GPU (para Twitch).
//! - [`text`]: tarjetas con texto, formas e imágenes (Direct2D y DirectWrite).
//! - [`web`]: páginas web fuera de pantalla (WebView2) para la fuente de navegador.
//!
//! En otros sistemas el crate está vacío: así `cargo check --workspace` pasa
//! en macOS y Linux sin tocar nada de Windows.

#![deny(unsafe_op_in_unsafe_fn)]
#![cfg(windows)]

pub mod audio;
pub mod camera;
pub mod capture;
pub mod com;
pub mod compositor;
pub mod display;
pub mod encoder;
pub mod gpu;
pub mod media;
pub mod process;
pub mod system;
pub mod text;
pub mod web;

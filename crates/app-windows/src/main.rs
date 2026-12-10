// SPDX-License-Identifier: GPL-3.0-only
// Super Stream © 2026 alejox. Based on Midulive by midudev
// (https://github.com/midudev/midulive). Additional terms under section 7 of
// the license (attribution, trademarks): see NOTICE.md.
//! Super Stream para Windows. El mismo núcleo (`superstream-core`: config,
//! RTMP, FLV, MP4, Twitch, YouTube, idioma) y la misma interfaz (GPUI) que en
//! macOS, con un motor propio: Windows.Graphics.Capture, Direct3D 11, Media
//! Foundation y WASAPI, todo detrás de `superstream-platform-windows`.

#![forbid(unsafe_code)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(windows)]
#[macro_use]
extern crate superstream_core;

#[cfg(windows)]
mod cards;
#[cfg(windows)]
mod engine;
#[cfg(windows)]
mod logging;
#[cfg(windows)]
mod ui;

#[cfg(windows)]
mod config {
    pub use superstream_core::config::*;
}
#[cfg(windows)]
mod i18n {
    pub use superstream_core::i18n::*;
}

#[cfg(windows)]
fn main() {
    logging::init();
    // Ganchos del núcleo: prioridad de hilos y espacio libre, a la manera de Windows.
    superstream_core::threads::install(|priority| {
        use platform::process::ThreadQos;
        use superstream_core::threads::Priority;
        platform::process::set_thread_qos(match priority {
            Priority::Realtime => ThreadQos::UserInteractive,
            Priority::High => ThreadQos::UserInitiated,
            Priority::Normal | Priority::Low => ThreadQos::Utility,
        })
    });
    superstream_core::disk::install(platform::process::free_space);
    superstream_core::i18n::set_system_languages(platform::process::preferred_languages());
    // Temporizadores de 1 ms: el bucle de vídeo duerme hasta el siguiente frame.
    platform::process::request_timer_resolution();
    ui::run();
}

#[cfg(not(windows))]
fn main() {
    eprintln!("{}", tr("Super Stream para Windows sólo funciona en Windows.", "Super Stream for Windows only runs on Windows."));
    std::process::exit(1);
}

#[cfg(not(windows))]
use superstream_core::i18n::tr;

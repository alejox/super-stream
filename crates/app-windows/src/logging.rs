//! Registro en stderr y en `%APPDATA%\Super Stream\superstream.log`
//! (junto a la configuración), con la hora y el hilo.

use log::{Level, LevelFilter, Log, Metadata, Record};
use parking_lot::Mutex;
use std::fs::{File, OpenOptions};
use std::io::Write;

struct Logger {
    file: Mutex<Option<File>>,
}

impl Log for Logger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        metadata.level() <= Level::Info || metadata.target().starts_with("superstream")
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let thread = std::thread::current();
        let line = format!(
            "{} {:5} [{}] {}\n",
            chrono_now(),
            record.level(),
            thread.name().unwrap_or("?"),
            record.args()
        );
        let _ = std::io::stderr().write_all(line.as_bytes());
        if let Some(file) = self.file.lock().as_mut() {
            let _ = file.write_all(line.as_bytes());
        }
    }

    fn flush(&self) {
        if let Some(file) = self.file.lock().as_mut() {
            let _ = file.flush();
        }
    }
}

/// Hora local sin dependencias: segundos desde el arranque bastan para
/// ordenar un registro.
fn chrono_now() -> String {
    use std::sync::OnceLock;
    use std::time::Instant;
    static START: OnceLock<Instant> = OnceLock::new();
    let start = START.get_or_init(Instant::now);
    let ms = start.elapsed().as_millis();
    format!("+{:>4}.{:03}s", ms / 1000, ms % 1000)
}

pub fn init() {
    let path = superstream_core::config::Config::path().with_file_name("superstream.log");
    let file = path.parent().and_then(|dir| {
        std::fs::create_dir_all(dir).ok()?;
        // Se trunca si pasa de 4 MB: un registro, no un archivo histórico.
        let truncate = std::fs::metadata(&path).map(|m| m.len() > 4 << 20).unwrap_or(false);
        OpenOptions::new().create(true).append(!truncate).write(true).truncate(truncate).open(&path).ok()
    });
    let logger = Box::leak(Box::new(Logger { file: Mutex::new(file) }));
    if log::set_logger(logger).is_ok() {
        log::set_max_level(LevelFilter::Info);
    }
}

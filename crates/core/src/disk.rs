//! Espacio libre en disco. En Unix lo mide `core`; en otros sistemas la app
//! instala el gancho de su plataforma (en Windows, `GetDiskFreeSpaceExW`).

use std::path::Path;
use std::sync::OnceLock;

static HOOK: OnceLock<fn(&Path) -> Option<u64>> = OnceLock::new();

/// Instala la función que mide los bytes libres del volumen de `dir`.
pub fn install(hook: fn(&Path) -> Option<u64>) {
    let _ = HOOK.set(hook);
}

/// Bytes disponibles para el usuario en el volumen de `dir`; `None` si no se
/// puede saber (entonces nadie cierra una grabación por falta de espacio).
pub fn free_space(dir: &Path) -> Option<u64> {
    if let Some(hook) = HOOK.get() {
        return hook(dir);
    }
    #[cfg(unix)]
    {
        let stats = rustix::fs::statvfs(dir).ok()?;
        return Some(stats.f_bavail.saturating_mul(stats.f_frsize));
    }
    #[cfg(not(unix))]
    None
}

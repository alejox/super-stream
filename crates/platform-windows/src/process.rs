//! Prioridades de hilo, uso de memoria y CPU del proceso, idioma del sistema.
//! Equivale a `process.rs` de la capa de macOS.

use windows::Win32::Foundation::{FILETIME, HANDLE};
use windows::Win32::Globalization::{GetUserPreferredUILanguages, MUI_LANGUAGE_NAME};
use windows::Win32::Media::timeBeginPeriod;
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
use windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, GetCurrentProcess, GetCurrentThread, GetProcessTimes,
    SetThreadPriority, THREAD_PRIORITY, THREAD_PRIORITY_BELOW_NORMAL, THREAD_PRIORITY_HIGHEST, THREAD_PRIORITY_LOWEST,
    THREAD_PRIORITY_NORMAL, THREAD_PRIORITY_TIME_CRITICAL,
};
use windows::core::PCWSTR;

/// Lanza un hilo con nombre que nadie espera: si el trabajo falla, se registra.
pub fn spawn_detached(name: &str, work: impl FnOnce() + Send + 'static) {
    if let Err(e) = std::thread::Builder::new().name(name.to_string()).spawn(work) {
        log::error!("No se pudo crear el hilo {name}: {e}");
    }
}

/// Qué tan urgente es el hilo actual. Es el mismo vocabulario que la capa de
/// macOS (calidad de servicio) traducido a prioridades de Windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThreadQos {
    /// Audio y vídeo en tiempo real.
    UserInteractive,
    /// Lo que el usuario está esperando (codificar, enviar).
    UserInitiated,
    Default,
    /// Trabajo de fondo (miniaturas, descargas).
    Utility,
    Background,
}

pub fn set_thread_qos(qos: ThreadQos) -> bool {
    let priority: THREAD_PRIORITY = match qos {
        ThreadQos::UserInteractive => THREAD_PRIORITY_TIME_CRITICAL,
        ThreadQos::UserInitiated => THREAD_PRIORITY_HIGHEST,
        ThreadQos::Default => THREAD_PRIORITY_NORMAL,
        ThreadQos::Utility => THREAD_PRIORITY_BELOW_NORMAL,
        ThreadQos::Background => THREAD_PRIORITY_LOWEST,
    };
    // SAFETY: GetCurrentThread devuelve un pseudo-handle siempre válido.
    unsafe { SetThreadPriority(GetCurrentThread(), priority) }.is_ok()
}

/// Perfil MMCSS del hilo actual (el planificador reserva CPU para multimedia):
/// "Pro Audio", "Capture", "Playback", "Games"…
pub struct MmcssThread(HANDLE);

impl MmcssThread {
    pub fn join(task: &str) -> Option<Self> {
        let wide: Vec<u16> = task.encode_utf16().chain(std::iter::once(0)).collect();
        let mut index = 0u32;
        // SAFETY: `wide` termina en cero y vive durante la llamada; `index` es un out-param válido.
        let handle = unsafe { AvSetMmThreadCharacteristicsW(PCWSTR(wide.as_ptr()), &mut index) }.ok()?;
        (!handle.is_invalid()).then_some(Self(handle))
    }
}

impl Drop for MmcssThread {
    fn drop(&mut self) {
        // SAFETY: el handle lo devolvió AvSetMmThreadCharacteristicsW para este hilo.
        let _ = unsafe { AvRevertMmThreadCharacteristics(self.0) };
    }
}

/// Pide al sistema temporizadores de 1 ms (Sleep y los eventos de audio
/// responden a tiempo). Se queda así hasta que el proceso termine.
pub fn request_timer_resolution() {
    // SAFETY: timeBeginPeriod no tiene requisitos previos.
    let _ = unsafe { timeBeginPeriod(1) };
}

fn filetime_secs(t: FILETIME) -> f64 {
    let ticks = ((t.dwHighDateTime as u64) << 32) | t.dwLowDateTime as u64;
    ticks as f64 / 10_000_000.0
}

/// Segundos de CPU (usuario + sistema) consumidos por el proceso.
pub fn cpu_time_secs() -> f64 {
    let (mut creation, mut exit, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    // SAFETY: GetCurrentProcess es un pseudo-handle válido; los cuatro out-params existen.
    match unsafe { GetProcessTimes(GetCurrentProcess(), &mut creation, &mut exit, &mut kernel, &mut user) } {
        Ok(()) => filetime_secs(kernel) + filetime_secs(user),
        Err(_) => 0.0,
    }
}

/// Memoria privada del proceso en bytes (lo que muestra el Administrador de tareas).
pub fn phys_footprint() -> Option<u64> {
    let mut counters = PROCESS_MEMORY_COUNTERS_EX { cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32, ..Default::default() };
    // SAFETY: `counters` tiene el tamaño declarado en `cb`; el cast al tipo base es el
    // uso documentado de la versión extendida de la estructura.
    unsafe { GetProcessMemoryInfo(GetCurrentProcess(), (&mut counters as *mut PROCESS_MEMORY_COUNTERS_EX).cast(), counters.cb) }.ok()?;
    Some(counters.PrivateUsage as u64)
}

/// Idiomas preferidos del usuario (códigos BCP 47), del más al menos preferido.
pub fn preferred_languages() -> Vec<String> {
    let mut count = 0u32;
    let mut len = 0u32;
    // SAFETY: con buffer nulo la llamada sólo devuelve el tamaño necesario en `len`.
    if unsafe { GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, None, &mut len) }.is_err() || len == 0 {
        return Vec::new();
    }
    let mut buffer = vec![0u16; len as usize];
    // SAFETY: `buffer` tiene exactamente `len` u16, que es lo que pide la llamada.
    if unsafe { GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, Some(windows::core::PWSTR(buffer.as_mut_ptr())), &mut len) }.is_err() {
        return Vec::new();
    }
    // Lista de cadenas separadas por ceros, terminada en doble cero.
    buffer.split(|&c| c == 0).filter(|s| !s.is_empty()).map(String::from_utf16_lossy).collect()
}

/// Bytes libres para el usuario en el volumen que contiene `dir`
/// (`GetDiskFreeSpaceExW`); `None` si la ruta no existe o no es un volumen.
pub fn free_space(dir: &std::path::Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    use windows::core::PCWSTR;
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut available = 0u64;
    // SAFETY: cadena UTF-16 terminada en cero que vive durante la llamada; out-param válido.
    unsafe { GetDiskFreeSpaceExW(PCWSTR(wide.as_ptr()), Some(&mut available), None, None) }.ok()?;
    Some(available)
}

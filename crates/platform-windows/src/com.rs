//! Inicialización de COM y Media Foundation por hilo, y utilidades comunes.

use windows::Win32::Media::MediaFoundation::{MF_VERSION, MFSTARTUP_FULL, MFShutdown, MFStartup};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::core::HRESULT;

/// COM inicializado en el hilo actual mientras viva el valor.
pub struct ComThread {
    initialized: bool,
}

impl ComThread {
    /// Hilos de trabajo (captura, codificación, audio): apartamento multihilo.
    pub fn multithreaded() -> Self {
        // SAFETY: CoInitializeEx sólo exige llamarse desde el hilo que se inicializa.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Self { initialized: hr.is_ok() }
    }

    /// El hilo de la interfaz: apartamento de un solo hilo (lo pide WebView2).
    pub fn apartment() -> Self {
        // SAFETY: ídem.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        Self { initialized: hr.is_ok() }
    }
}

impl Drop for ComThread {
    fn drop(&mut self) {
        if self.initialized {
            // SAFETY: empareja la CoInitializeEx que tuvo éxito en este mismo hilo.
            unsafe { CoUninitialize() };
        }
    }
}

/// Media Foundation arrancada mientras viva el valor (cuenta referencias por proceso).
pub struct MediaFoundation(());

impl MediaFoundation {
    pub fn start() -> anyhow::Result<Self> {
        // SAFETY: MFStartup no tiene requisitos previos; cada llamada con éxito se
        // empareja con un MFShutdown en Drop.
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }.map_err(|e| anyhow::anyhow!("MFStartup: {e}"))?;
        Ok(Self(()))
    }
}

impl Drop for MediaFoundation {
    fn drop(&mut self) {
        // SAFETY: empareja el MFStartup de `start`.
        let _ = unsafe { MFShutdown() };
    }
}

/// Un HRESULT como error legible, con el nombre de la llamada.
pub fn hr_err(call: &str, hr: HRESULT) -> anyhow::Error {
    anyhow::anyhow!("{call}: {} (0x{:08X})", hr.message(), hr.0 as u32)
}

/// Una cadena UTF-16 terminada en cero (PCWSTR) a String.
pub(crate) fn wide_to_string(wide: &[u16]) -> String {
    let end = wide.iter().position(|&c| c == 0).unwrap_or(wide.len());
    String::from_utf16_lossy(&wide[..end])
}

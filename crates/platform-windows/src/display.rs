//! Monitores y ventanas que se pueden capturar. Equivale a `Shareable` de la
//! capa de macOS (ScreenCaptureKit).

use crate::com::wide_to_string;
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::core::BOOL;
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GA_ROOTOWNER, GWL_EXSTYLE, GetAncestor, GetWindowLongPtrW, GetWindowTextW, GetWindowThreadProcessId, IsIconic,
    IsWindowVisible, MONITORINFOF_PRIMARY, WS_EX_TOOLWINDOW,
};

/// Un monitor conectado.
#[derive(Clone, Debug, PartialEq)]
pub struct Display {
    /// Handle del monitor (HMONITOR). Cambia si se reconectan pantallas.
    pub id: isize,
    /// Nombre del dispositivo (`\\.\DISPLAY1`).
    pub device: String,
    pub name: String,
    /// Rectángulo en píxeles físicos del escritorio virtual.
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    /// Escala (1.0 = 96 ppp).
    pub scale: f32,
    pub primary: bool,
}

/// Una ventana visible de otra app.
#[derive(Clone, Debug, PartialEq)]
pub struct Window {
    /// Handle (HWND).
    pub id: isize,
    pub title: String,
    pub pid: u32,
    pub minimized: bool,
}

/// Los monitores, el principal primero.
pub fn displays() -> Vec<Display> {
    unsafe extern "system" fn each(monitor: HMONITOR, _dc: HDC, _rect: *mut RECT, data: LPARAM) -> BOOL {
        // SAFETY: `data` es el puntero al Vec que pasa `displays`, vivo durante la enumeración.
        let out = unsafe { &mut *(data.0 as *mut Vec<Display>) };
        let mut info = MONITORINFOEXW { monitorInfo: MONITORINFO { cbSize: std::mem::size_of::<MONITORINFOEXW>() as u32, ..Default::default() }, ..Default::default() };
        // SAFETY: `info` tiene el tamaño declarado en cbSize; el cast a MONITORINFO es el uso documentado.
        if unsafe { GetMonitorInfoW(monitor, (&mut info as *mut MONITORINFOEXW).cast()) }.as_bool() {
            let rect = info.monitorInfo.rcMonitor;
            let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
            // SAFETY: out-params válidos.
            let _ = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) };
            let device = wide_to_string(&info.szDevice);
            let index = out.len() + 1;
            out.push(Display {
                id: monitor.0 as isize,
                name: format!("Pantalla {index} ({}×{})", rect.right - rect.left, rect.bottom - rect.top),
                device,
                x: rect.left,
                y: rect.top,
                width: (rect.right - rect.left).max(0) as u32,
                height: (rect.bottom - rect.top).max(0) as u32,
                scale: dpi_x as f32 / 96.0,
                primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
            });
        }
        true.into()
    }
    let mut out: Vec<Display> = Vec::new();
    // SAFETY: el callback sólo escribe en `out` mientras dura la llamada.
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut out as *mut Vec<Display> as isize)) };
    out.sort_by_key(|d| !d.primary);
    out
}

/// Las ventanas de primer nivel con título, visibles y no «cloaked» (las de
/// apps UWP suspendidas o de otros escritorios virtuales).
pub fn windows() -> Vec<Window> {
    unsafe extern "system" fn each(hwnd: HWND, data: LPARAM) -> BOOL {
        // SAFETY: ver `displays`.
        let out = unsafe { &mut *(data.0 as *mut Vec<Window>) };
        // SAFETY: todas las llamadas aceptan cualquier HWND y sólo leen.
        unsafe {
            if !IsWindowVisible(hwnd).as_bool() || GetAncestor(hwnd, GA_ROOTOWNER) != hwnd {
                return true.into();
            }
            if GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0 {
                return true.into();
            }
            let mut cloaked = 0u32;
            if DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&mut cloaked as *mut u32).cast(), 4).is_ok() && cloaked != 0 {
                return true.into();
            }
            let mut title = [0u16; 512];
            let len = GetWindowTextW(hwnd, &mut title);
            if len <= 0 {
                return true.into();
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == std::process::id() {
                return true.into();
            }
            out.push(Window { id: hwnd.0 as isize, title: String::from_utf16_lossy(&title[..len as usize]), pid, minimized: IsIconic(hwnd).as_bool() });
        }
        true.into()
    }
    let mut out: Vec<Window> = Vec::new();
    // SAFETY: ver `displays`.
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&mut out as *mut Vec<Window> as isize)) };
    out
}

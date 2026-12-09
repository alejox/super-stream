//! Captura de pantalla y de ventanas con Windows.Graphics.Capture. Cada frame
//! llega como textura BGRA en la GPU (sin copias a la CPU), en un hilo del
//! sistema, y se entrega al `FrameHandler`.

use crate::com::hr_err;
use crate::gpu::{Device, Texture};
use anyhow::{Context, Result, anyhow};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession};
use windows::Graphics::DirectX::Direct3D11::IDirect3DSurface;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::System::WinRT::Direct3D11::IDirect3DDxgiInterfaceAccess;
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::core::Interface;

/// Qué se captura.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// Un monitor (`Display::id`).
    Display(isize),
    /// Una ventana (`Window::id`).
    Window(isize),
}

/// Recibe los frames en un hilo del sistema. Debe volver rápido: la textura
/// sólo es válida hasta que llegue el siguiente frame, así que lo normal es
/// copiarla (en la GPU) a la textura propia de la fuente.
pub trait FrameHandler: Send + Sync + 'static {
    fn frame(&self, texture: &Texture, time_100ns: i64);
    /// La fuente ha desaparecido (ventana cerrada, monitor desconectado).
    fn closed(&self) {}
}

pub struct Options {
    pub cursor: bool,
    /// Windows 11 dibuja un borde amarillo alrededor de lo capturado; se puede quitar.
    pub border: bool,
    pub buffers: u32,
}

impl Default for Options {
    fn default() -> Self {
        Self { cursor: true, border: false, buffers: 2 }
    }
}

/// ¿El sistema soporta la captura (Windows 10 1903+)?
pub fn is_supported() -> bool {
    GraphicsCaptureSession::IsSupported().unwrap_or(false)
}

/// Una captura en marcha. Se detiene al soltarla.
pub struct Capture {
    session: GraphicsCaptureSession,
    pool: Direct3D11CaptureFramePool,
    item: GraphicsCaptureItem,
    frame_token: i64,
    closed_token: i64,
    stopped: Arc<AtomicBool>,
}

// SAFETY: las interfaces WinRT de captura son ágiles (free-threaded).
unsafe impl Send for Capture {}
unsafe impl Sync for Capture {}

/// Interfaces ágiles que el manejador del evento necesita desde el hilo del sistema.
struct Agile<T>(T);
// SAFETY: IDirect3DDevice y Direct3D11CaptureFramePool son ágiles: se pueden
// usar desde cualquier hilo.
unsafe impl<T> Send for Agile<T> {}

impl<T> Agile<T> {
    /// Por método y no por campo: así el cierre captura el envoltorio entero (y su `Send`).
    fn get(&self) -> &T {
        &self.0
    }
}

impl Capture {
    pub fn start(device: &Device, target: Target, options: &Options, handler: Arc<dyn FrameHandler>) -> Result<Self> {
        let item = capture_item(target)?;
        let size = item.Size().context("GraphicsCaptureItem::Size")?;
        if size.Width <= 0 || size.Height <= 0 {
            return Err(anyhow!("la fuente no tiene tamaño (¿ventana minimizada?)"));
        }
        let winrt = device.winrt_device()?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&winrt, DirectXPixelFormat::B8G8R8A8UIntNormalized, options.buffers.clamp(1, 4) as i32, size)
            .map_err(|e| hr_err("Direct3D11CaptureFramePool::CreateFreeThreaded", e.code()))?;
        let session = pool.CreateCaptureSession(&item).map_err(|e| hr_err("CreateCaptureSession", e.code()))?;
        let _ = session.SetIsCursorCaptureEnabled(options.cursor);
        // SetIsBorderRequired exige el permiso «graphicsCaptureWithoutBorder» en apps
        // empaquetadas; en una app de escritorio basta con pedirlo.
        let _ = session.SetIsBorderRequired(options.border);

        let stopped = Arc::new(AtomicBool::new(false));
        let frame_token = {
            let handler = handler.clone();
            let stopped = stopped.clone();
            let agile = Agile((winrt.clone(), pool.clone()));
            let last = Mutex::new(size);
            pool.FrameArrived(&TypedEventHandler::new(move |pool: windows::core::Ref<Direct3D11CaptureFramePool>, _| {
                if stopped.load(Ordering::Relaxed) {
                    return Ok(());
                }
                let Some(pool) = pool.as_ref() else { return Ok(()) };
                let Ok(frame) = pool.TryGetNextFrame() else { return Ok(()) };
                let mut last_size = last.lock().unwrap_or_else(|e| e.into_inner());
                let content = frame.ContentSize().unwrap_or(*last_size);
                let time = frame.SystemRelativeTime().map(|t| t.Duration).unwrap_or(0);
                if let Ok(surface) = frame.Surface()
                    && let Ok(texture) = texture_of(&surface)
                {
                    handler.frame(&Texture::from_raw(texture), time);
                }
                // Si la ventana cambió de tamaño, el pool se rehace con el nuevo.
                if content.Width > 0 && content.Height > 0 && (content.Width != last_size.Width || content.Height != last_size.Height) {
                    *last_size = content;
                    let (winrt, pool) = agile.get();
                    let _ = pool.Recreate(winrt, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, content);
                }
                Ok(())
            }))
            .map_err(|e| hr_err("FrameArrived", e.code()))?
        };
        let closed_token = {
            let handler = handler.clone();
            item.Closed(&TypedEventHandler::new(move |_, _| {
                handler.closed();
                Ok(())
            }))
            .map_err(|e| hr_err("Closed", e.code()))?
        };
        session.StartCapture().map_err(|e| hr_err("StartCapture", e.code()))?;
        Ok(Self { session, pool, item, frame_token, closed_token, stopped })
    }

    pub fn size(&self) -> (u32, u32) {
        let size = self.item.Size().unwrap_or(SizeInt32 { Width: 0, Height: 0 });
        (size.Width.max(0) as u32, size.Height.max(0) as u32)
    }

    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
        let _ = self.pool.RemoveFrameArrived(self.frame_token);
        let _ = self.item.RemoveClosed(self.closed_token);
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop();
    }
}

fn capture_item(target: Target) -> Result<GraphicsCaptureItem> {
    let interop: IGraphicsCaptureItemInterop =
        windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().map_err(|e| hr_err("IGraphicsCaptureItemInterop", e.code()))?;
    // SAFETY: un HMONITOR/HWND no válido hace fallar la llamada con error, no es UB.
    unsafe {
        match target {
            Target::Display(id) => interop.CreateForMonitor(HMONITOR(id as *mut _)),
            Target::Window(id) => interop.CreateForWindow(HWND(id as *mut _)),
        }
    }
    .map_err(|e| hr_err("GraphicsCaptureItem", e.code()))
}

fn texture_of(surface: &IDirect3DSurface) -> Result<ID3D11Texture2D> {
    let access: IDirect3DDxgiInterfaceAccess = surface.cast().context("IDirect3DDxgiInterfaceAccess")?;
    // SAFETY: GetInterface devuelve la textura D3D11 que respalda la superficie.
    unsafe { access.GetInterface::<ID3D11Texture2D>() }.map_err(|e| hr_err("GetInterface", e.code()))
}

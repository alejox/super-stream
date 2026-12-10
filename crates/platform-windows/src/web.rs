//! Páginas web fuera de pantalla con WebView2, para la fuente de navegador.
//!
//! WebView2 exige un hilo con apartamento de un solo hilo (STA) que bombee
//! mensajes: todas las páginas viven en uno propio («webview2») y el resto del
//! programa le habla con órdenes. Cada página va en una ventana emergente
//! fuera de la pantalla (sin barra de tareas ni Alt+Tab) y se toman
//! instantáneas PNG con `CapturePreview`, con transparencia: es el mismo
//! esquema que en macOS (WKWebView y `takeSnapshot`).
//!
//! Chromium deja de pintar las ventanas que cree tapadas o en segundo plano:
//! se arranca con esas optimizaciones desactivadas para que la página siga
//! viva aunque nadie la vea.

use crate::com::{ComThread, hr_err};
use anyhow::{Result, anyhow};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    AddScriptToExecuteOnDocumentCreatedCompletedHandler, CapturePreviewCompletedHandler, CoreWebView2EnvironmentOptions,
    CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler, NewWindowRequestedEventHandler,
    ProcessFailedEventHandler,
};
use windows::Win32::Foundation::{HGLOBAL, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;
use windows::Win32::System::Com::{IStream, STREAM_SEEK_END, STREAM_SEEK_SET};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, GetSystemMetrics, MSG, PM_NOREMOVE, PeekMessageW,
    PostThreadMessageW, RegisterClassW, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_SHOWNOACTIVATE, ShowWindow, TranslateMessage, WM_APP,
    WM_USER, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::{HSTRING, Interface, PCWSTR, w};

/// Lo que recibe quien pide una instantánea: el PNG o por qué no la hay.
pub type CaptureDone = Box<dyn FnOnce(Result<Vec<u8>>) + Send>;

/// Chromium sin las optimizaciones que paran las páginas que no se ven, y
/// con el sonido de las alertas sin esperar a un clic.
const BROWSER_ARGS: &str = "--disable-features=CalculateNativeWinOcclusion --disable-backgrounding-occluded-windows \
     --disable-renderer-backgrounding --disable-background-timer-throttling --autoplay-policy=no-user-gesture-required";

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

enum Command {
    Open { id: u64, url: String, size: (u32, u32), script: Option<String>, crashed: Arc<AtomicBool> },
    Capture { id: u64, done: CaptureDone },
    Awake { id: u64, awake: bool },
    Close { id: u64 },
}

struct Host {
    commands: Mutex<Sender<Command>>,
    thread_id: u32,
}

static HOST: OnceLock<Result<Host, String>> = OnceLock::new();

fn host() -> Result<&'static Host> {
    HOST.get_or_init(start_host).as_ref().map_err(|e| anyhow!("{e}"))
}

fn start_host() -> Result<Host, String> {
    let (tx, rx) = mpsc::channel();
    let (ready_tx, ready_rx) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("webview2".into())
        .spawn(move || run(rx, ready_tx))
        .map_err(|e| format!("no se pudo crear el hilo de WebView2: {e}"))?;
    let thread_id = ready_rx.recv().map_err(|_| "el hilo de WebView2 no arrancó".to_string())?;
    Ok(Host { commands: Mutex::new(tx), thread_id })
}

fn send(command: Command) -> bool {
    let Ok(host) = host() else { return false };
    let sent = host.commands.lock().unwrap_or_else(|e| e.into_inner()).send(command).is_ok();
    // Despierta el bucle de mensajes del hilo: las órdenes se leen tras cada mensaje.
    // SAFETY: un id de hilo no válido sólo hace fallar la llamada.
    sent && unsafe { PostThreadMessageW(host.thread_id, WM_APP, WPARAM(0), LPARAM(0)) }.is_ok()
}

/// Una página abierta. Se cierra al soltarla.
pub struct WebPage {
    id: u64,
    crashed: Arc<AtomicBool>,
}

impl WebPage {
    /// Abre `url` en una página de `size` píxeles (1 píxel CSS = 1 píxel) con
    /// fondo transparente. `script` se ejecuta en cada documento que cargue.
    pub fn open(url: &str, size: (u32, u32), script: Option<String>) -> Result<Self> {
        host()?;
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let crashed = Arc::new(AtomicBool::new(false));
        let size = (size.0.clamp(16, 4096), size.1.clamp(16, 4096));
        if !send(Command::Open { id, url: url.to_string(), size, script, crashed: crashed.clone() }) {
            return Err(anyhow!("el hilo de WebView2 no responde"));
        }
        Ok(Self { id, crashed })
    }

    /// Pide una instantánea PNG (con transparencia). `done` se llama en el hilo
    /// de WebView2: tiene que volver rápido.
    pub fn capture(&self, done: CaptureDone) {
        let shared = Arc::new(Mutex::new(Some(done)));
        let fallback = shared.clone();
        let forward: CaptureDone = Box::new(move |result| {
            if let Some(done) = shared.lock().unwrap_or_else(|e| e.into_inner()).take() {
                done(result);
            }
        });
        if !send(Command::Capture { id: self.id, done: forward })
            && let Some(done) = fallback.lock().unwrap_or_else(|e| e.into_inner()).take()
        {
            done(Err(anyhow!("WebView2 no está disponible")));
        }
    }

    /// Sin nadie mirando, la página se pone en reposo (deja de pintar).
    pub fn set_awake(&self, awake: bool) {
        send(Command::Awake { id: self.id, awake });
    }

    /// El proceso de la página (o el del navegador) ha muerto: hay que rehacerla.
    pub fn crashed(&self) -> bool {
        self.crashed.load(Ordering::Acquire)
    }
}

impl Drop for WebPage {
    fn drop(&mut self) {
        send(Command::Close { id: self.id });
    }
}

// ---------------------------------------------------------------------------
// Hilo de WebView2
// ---------------------------------------------------------------------------

struct Page {
    window: HWND,
    controller: ICoreWebView2Controller,
    webview: ICoreWebView2,
}

struct State {
    /// El entorno de WebView2 (uno para todas las páginas), o por qué no lo hay.
    environment: Option<Result<ICoreWebView2Environment, String>>,
    pages: HashMap<u64, Page>,
}

fn run(rx: Receiver<Command>, ready: mpsc::SyncSender<u32>) {
    let _com = ComThread::apartment();
    let mut msg = MSG::default();
    // SAFETY: crea la cola de mensajes del hilo antes de dar su id (sin ella,
    // PostThreadMessageW fallaría); `msg` es una variable válida.
    unsafe {
        let _ = PeekMessageW(&mut msg, None, WM_USER, WM_USER, PM_NOREMOVE);
    }
    // SAFETY: sin requisitos.
    let _ = ready.send(unsafe { GetCurrentThreadId() });
    let mut state = State { environment: None, pages: HashMap::new() };
    loop {
        while let Ok(command) = rx.try_recv() {
            state.handle(command);
        }
        // SAFETY: `msg` es válida; bucle de mensajes estándar del hilo.
        let got = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if got.0 <= 0 {
            break;
        }
        // SAFETY: `msg` viene de GetMessageW.
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

impl State {
    fn handle(&mut self, command: Command) {
        match command {
            Command::Open { id, url, size, script, crashed } => match self.open(&url, size, script, crashed.clone()) {
                Ok(page) => {
                    self.pages.insert(id, page);
                }
                Err(e) => {
                    log::warn!("Fuente de navegador: {e:#}");
                    // Sin página, las instantáneas fallan: el motor la rehará más tarde.
                    crashed.store(true, Ordering::Release);
                }
            },
            Command::Capture { id, done } => match self.pages.get(&id) {
                Some(page) => capture(&page.webview, done),
                None => done(Err(anyhow!("la página no está abierta"))),
            },
            Command::Awake { id, awake } => {
                if let Some(page) = self.pages.get(&id) {
                    // SAFETY: controlador vivo de este hilo.
                    let _ = unsafe { page.controller.SetIsVisible(awake) };
                }
            }
            Command::Close { id } => {
                if let Some(page) = self.pages.remove(&id) {
                    // SAFETY: controlador y ventana de este hilo; se cierran una vez.
                    unsafe {
                        let _ = page.controller.Close();
                        let _ = DestroyWindow(page.window);
                    }
                }
            }
        }
    }

    fn environment(&mut self) -> Result<ICoreWebView2Environment> {
        if self.environment.is_none() {
            self.environment = Some(create_environment().map_err(|e| format!("{e:#}")));
        }
        match self.environment.as_ref() {
            Some(Ok(environment)) => Ok(environment.clone()),
            Some(Err(e)) => Err(anyhow!("{e}")),
            None => Err(anyhow!("WebView2 sin entorno")),
        }
    }

    fn open(&mut self, url: &str, (width, height): (u32, u32), script: Option<String>, crashed: Arc<AtomicBool>) -> Result<Page> {
        let environment = self.environment()?;
        let window = host_window(width, height)?;
        let page = (|| -> Result<Page> {
            let controller = create_controller(&environment, window)?;
            // SAFETY: interfaces vivas de este hilo; los argumentos son valores simples.
            unsafe {
                // Un píxel CSS por píxel, aunque el monitor tenga escala.
                if let Ok(c3) = controller.cast::<ICoreWebView2Controller3>() {
                    let _ = c3.SetShouldDetectMonitorScaleChanges(false);
                    let _ = c3.SetRasterizationScale(1.0);
                }
                // Lo que la página no pinte queda transparente en el lienzo.
                if let Ok(c2) = controller.cast::<ICoreWebView2Controller2>() {
                    let _ = c2.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR { A: 0, R: 0, G: 0, B: 0 });
                }
                controller.SetBounds(RECT { left: 0, top: 0, right: width as i32, bottom: height as i32 }).map_err(|e| hr_err("SetBounds", e.code()))?;
                controller.SetIsVisible(true).map_err(|e| hr_err("SetIsVisible", e.code()))?;
                let webview = controller.CoreWebView2().map_err(|e| hr_err("CoreWebView2", e.code()))?;
                if let Ok(settings) = webview.Settings() {
                    let _ = settings.SetAreDefaultContextMenusEnabled(false);
                    let _ = settings.SetAreDevToolsEnabled(false);
                    let _ = settings.SetIsStatusBarEnabled(false);
                    let _ = settings.SetAreDefaultScriptDialogsEnabled(false);
                    let _ = settings.SetIsZoomControlEnabled(false);
                }
                if let Some(script) = script {
                    let done = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(|_, _| Ok(())));
                    let _ = webview.AddScriptToExecuteOnDocumentCreated(&HSTRING::from(script), &done);
                }
                let mut token = 0i64;
                let failed = ProcessFailedEventHandler::create(Box::new(move |_, _| {
                    crashed.store(true, Ordering::Release);
                    Ok(())
                }));
                let _ = webview.add_ProcessFailed(&failed, &mut token);
                // Las ventanas que abra la página (anuncios, enlaces) no se abren.
                let popups = NewWindowRequestedEventHandler::create(Box::new(|_, args| {
                    if let Some(args) = args {
                        let _ = args.SetHandled(true);
                    }
                    Ok(())
                }));
                let _ = webview.add_NewWindowRequested(&popups, &mut token);
                webview.Navigate(&HSTRING::from(url)).map_err(|e| hr_err("Navigate", e.code()))?;
                Ok(Page { window, controller, webview })
            }
        })();
        if page.is_err() {
            // SAFETY: ventana creada arriba en este hilo y aún sin dueño.
            let _ = unsafe { DestroyWindow(window) };
        }
        page
    }
}

/// Carpeta de datos de WebView2 (caché, cookies): junto a la configuración.
fn user_data_folder() -> String {
    let base = std::env::var("LOCALAPPDATA").or_else(|_| std::env::var("APPDATA")).unwrap_or_else(|_| ".".into());
    format!("{base}\\Super Stream\\WebView2")
}

fn create_environment() -> Result<ICoreWebView2Environment> {
    let options = CoreWebView2EnvironmentOptions::default();
    // SAFETY: nadie más usa todavía estas opciones.
    unsafe { options.set_additional_browser_arguments(BROWSER_ARGS.into()) };
    let options: ICoreWebView2EnvironmentOptions = options.into();
    let folder = HSTRING::from(user_data_folder());
    let (tx, rx) = mpsc::channel();
    CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
        Box::new(move |handler| {
            // SAFETY: cadenas y opciones válidas durante la llamada; el manejador vive en el cierre.
            unsafe { CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), &folder, &options, &handler) }.map_err(webview2_com::Error::WindowsError)
        }),
        Box::new(move |result, environment| {
            let _ = tx.send(result.map(|_| environment));
            Ok(())
        }),
    )
    .map_err(|e| missing_runtime(format!("{e:?}")))?;
    match rx.try_recv() {
        Ok(Ok(Some(environment))) => Ok(environment),
        Ok(Ok(None)) => Err(anyhow!("WebView2 no devolvió entorno")),
        Ok(Err(e)) => Err(missing_runtime(format!("{e}"))),
        Err(_) => Err(anyhow!("WebView2 no terminó de crear el entorno")),
    }
}

fn missing_runtime(detail: String) -> anyhow::Error {
    anyhow!(
        "No se pudo iniciar WebView2 ({detail}). Instala o actualiza «Microsoft Edge WebView2 Runtime» desde https://developer.microsoft.com/microsoft-edge/webview2/"
    )
}

fn create_controller(environment: &ICoreWebView2Environment, window: HWND) -> Result<ICoreWebView2Controller> {
    let environment = environment.clone();
    let (tx, rx) = mpsc::channel();
    let raw = window.0 as isize;
    CreateCoreWebView2ControllerCompletedHandler::wait_for_async_operation(
        Box::new(move |handler| {
            // SAFETY: la ventana es de este hilo y sigue viva; el manejador vive en el cierre.
            unsafe { environment.CreateCoreWebView2Controller(HWND(raw as *mut _), &handler) }.map_err(webview2_com::Error::WindowsError)
        }),
        Box::new(move |result, controller| {
            let _ = tx.send(result.map(|_| controller));
            Ok(())
        }),
    )
    .map_err(|e| anyhow!("WebView2: {e:?}"))?;
    match rx.try_recv() {
        Ok(Ok(Some(controller))) => Ok(controller),
        Ok(Ok(None)) => Err(anyhow!("WebView2 no devolvió controlador")),
        Ok(Err(e)) => Err(hr_err("CreateCoreWebView2Controller", e.code())),
        Err(_) => Err(anyhow!("WebView2 no terminó de crear la página")),
    }
}

extern "system" fn window_proc(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: reenvía a la ventana por defecto con los mismos argumentos que dio el sistema.
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

/// Ventana emergente a la izquierda de todos los monitores: «visible» para
/// Chromium, pero nunca en pantalla, ni en la barra de tareas ni en Alt+Tab.
fn host_window(width: u32, height: u32) -> Result<HWND> {
    static CLASS: OnceLock<bool> = OnceLock::new();
    // SAFETY: GetModuleHandleW(None) da el módulo del propio ejecutable.
    let instance = unsafe { GetModuleHandleW(None) }.map_err(|e| hr_err("GetModuleHandleW", e.code()))?;
    let registered = *CLASS.get_or_init(|| {
        let class = WNDCLASSW { lpfnWndProc: Some(window_proc), hInstance: instance.into(), lpszClassName: w!("SuperStreamWebPage"), ..Default::default() };
        // SAFETY: `class` es válida y su nombre es una constante estática.
        unsafe { RegisterClassW(&class) != 0 }
    });
    if !registered {
        return Err(anyhow!("RegisterClassW de la ventana de WebView2"));
    }
    // SAFETY: sin requisitos.
    let (left, top) = unsafe { (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN)) };
    let (w, h) = (width as i32, height as i32);
    // SAFETY: clase registrada arriba; el resto son valores simples.
    let window = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("SuperStreamWebPage"),
            w!("Super Stream (navegador)"),
            WS_POPUP,
            left - w - 200,
            top,
            w,
            h,
            None,
            None,
            Some(instance.into()),
            None,
        )
    }
    .map_err(|e| hr_err("CreateWindowExW", e.code()))?;
    // SAFETY: ventana recién creada en este hilo.
    let _ = unsafe { ShowWindow(window, SW_SHOWNOACTIVATE) };
    Ok(window)
}

/// Pide la instantánea a WebView2 en un flujo en memoria y la entrega al terminar.
fn capture(webview: &ICoreWebView2, done: CaptureDone) {
    // SAFETY: flujo en memoria que se libera con su última referencia.
    let stream = match unsafe { CreateStreamOnHGlobal(HGLOBAL::default(), true) } {
        Ok(stream) => stream,
        Err(e) => return done(Err(hr_err("CreateStreamOnHGlobal", e.code()))),
    };
    let done = Arc::new(Mutex::new(Some(done)));
    let finish = {
        let (done, stream) = (done.clone(), stream.clone());
        CapturePreviewCompletedHandler::create(Box::new(move |result| {
            if let Some(done) = done.lock().unwrap_or_else(|e| e.into_inner()).take() {
                done(result.map_err(|e| hr_err("CapturePreview", e.code())).and_then(|_| read_stream(&stream)));
            }
            Ok(())
        }))
    };
    // SAFETY: flujo y manejador válidos; WebView2 se queda con sus referencias.
    if let Err(e) = unsafe { webview.CapturePreview(COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG, &stream, &finish) }
        && let Some(done) = done.lock().unwrap_or_else(|e| e.into_inner()).take()
    {
        done(Err(hr_err("CapturePreview", e.code())));
    }
}

fn read_stream(stream: &IStream) -> Result<Vec<u8>> {
    let mut size = 0u64;
    // SAFETY: `size` es una variable válida; el flujo es nuestro.
    unsafe { stream.Seek(0, STREAM_SEEK_END, Some(&mut size)) }.map_err(|e| hr_err("IStream::Seek", e.code()))?;
    if size == 0 || size > 256 * 1024 * 1024 {
        return Err(anyhow!("instantánea vacía o demasiado grande ({size} bytes)"));
    }
    // SAFETY: ídem.
    unsafe { stream.Seek(0, STREAM_SEEK_SET, None) }.map_err(|e| hr_err("IStream::Seek", e.code()))?;
    let mut bytes = vec![0u8; size as usize];
    let mut read = 0u32;
    // SAFETY: `bytes` tiene `size` bytes escribibles y `read` es válida.
    unsafe { stream.Read(bytes.as_mut_ptr().cast(), size as u32, Some(&mut read)) }.ok().map_err(|e| hr_err("IStream::Read", e.code()))?;
    bytes.truncate(read as usize);
    Ok(bytes)
}

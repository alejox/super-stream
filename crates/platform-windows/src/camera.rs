//! Cámaras con Media Foundation: lista de dispositivos y captura de frames
//! BGRA (el lector de fuentes convierte desde MJPEG/YUY2/NV12). Los frames
//! llegan en memoria y el motor los sube a una textura; a 1080p30 cuesta poco.

use crate::com::{ComThread, hr_err};
use anyhow::{Context, Result, anyhow};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::Media::MediaFoundation::*;
use windows::core::Interface;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Camera {
    /// Enlace simbólico del dispositivo (estable entre reinicios).
    pub id: String,
    pub name: String,
}

/// Un frame BGRA de arriba abajo, `stride` bytes por fila.
pub struct CameraFrame<'a> {
    pub bgra: &'a [u8],
    pub width: u32,
    pub height: u32,
    pub stride: usize,
    pub pts_100ns: i64,
}

pub trait CameraHandler: Send + Sync + 'static {
    fn frame(&self, frame: &CameraFrame<'_>);
    fn stopped(&self, error: Option<String>) {
        let _ = error;
    }
}

fn video_sources() -> Vec<IMFActivate> {
    // SAFETY: atributos recién creados; MFEnumDeviceSources devuelve un array que se libera.
    unsafe {
        let mut attributes = None;
        if MFCreateAttributes(&mut attributes, 1).is_err() {
            return Vec::new();
        }
        let Some(attributes) = attributes else { return Vec::new() };
        if attributes.SetGUID(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID).is_err() {
            return Vec::new();
        }
        let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0u32;
        if MFEnumDeviceSources(&attributes, &mut list, &mut count).is_err() || list.is_null() {
            return Vec::new();
        }
        let items: Vec<IMFActivate> = (0..count as usize).filter_map(|i| (*list.add(i)).clone()).collect();
        for i in 0..count as usize {
            std::ptr::drop_in_place(list.add(i));
        }
        windows::Win32::System::Com::CoTaskMemFree(Some(list.cast()));
        items
    }
}

/// Las cámaras conectadas.
pub fn cameras() -> Vec<Camera> {
    let _com = ComThread::multithreaded();
    let Ok(_mf) = crate::com::MediaFoundation::start() else { return Vec::new() };
    video_sources()
        .iter()
        .map(|a| Camera {
            id: crate::encoder::attribute_string(a, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK).unwrap_or_default(),
            name: crate::encoder::attribute_string(a, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME).unwrap_or_else(|| "Cámara".into()),
        })
        .filter(|c| !c.id.is_empty())
        .collect()
}

/// Una cámara capturando en su propio hilo. Se detiene al soltarla.
pub struct CameraCapture {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    size: (u32, u32),
}

impl CameraCapture {
    /// `id`: enlace simbólico de `cameras()`. `want`: tamaño preferido (se elige
    /// el modo nativo más cercano por debajo o igual, o el mayor disponible).
    pub fn start(id: &str, want: (u32, u32), handler: Arc<dyn CameraHandler>) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(u32, u32)>>();
        let id = id.to_string();
        let thread = {
            let stop = stop.clone();
            std::thread::Builder::new()
                .name("cámara".into())
                .spawn(move || {
                    let _com = ComThread::multithreaded();
                    let result = capture_loop(&id, want, &stop, handler.as_ref(), &ready_tx);
                    handler.stopped(result.err().map(|e| format!("{e:#}")));
                })
                .context("hilo de cámara")?
        };
        match ready_rx.recv() {
            Ok(Ok(size)) => Ok(Self { stop, thread: Some(thread), size }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => Err(anyhow!("el hilo de la cámara terminó sin arrancar")),
        }
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }
}

impl Drop for CameraCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn capture_loop(id: &str, want: (u32, u32), stop: &AtomicBool, handler: &dyn CameraHandler, ready: &std::sync::mpsc::Sender<Result<(u32, u32)>>) -> Result<()> {
    // Media Foundation queda arrancada en este hilo mientras dure la captura.
    let _mf = match crate::com::MediaFoundation::start() {
        Ok(mf) => mf,
        Err(e) => {
            let _ = ready.send(Err(e));
            return Ok(());
        }
    };
    let setup = (|| -> Result<(IMFSourceReader, IMFMediaSource, u32, u32, i32)> {
        let activate = video_sources()
            .into_iter()
            .find(|a| crate::encoder::attribute_string(a, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK).as_deref() == Some(id))
            .context("la cámara no está conectada")?;
        // SAFETY: interfaces válidas; los atributos piden conversión de color por software si hace falta.
        unsafe {
            let source: IMFMediaSource = activate.ActivateObject().map_err(|e| hr_err("ActivateObject(cámara)", e.code()))?;
            let mut attributes = None;
            MFCreateAttributes(&mut attributes, 2)?;
            let attributes = attributes.context("sin atributos")?;
            attributes.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
            attributes.SetUINT32(&MF_READWRITE_DISABLE_CONVERTERS, 0)?;
            let reader = MFCreateSourceReaderFromMediaSource(&source, &attributes).map_err(|e| hr_err("MFCreateSourceReaderFromMediaSource", e.code()))?;
            let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

            // Modo nativo: el mayor que no supere `want` (o el mayor de todos).
            let mut best: Option<(u32, u32, u32, IMFMediaType)> = None;
            let mut index = 0;
            while let Ok(native) = reader.GetNativeMediaType(stream, index) {
                index += 1;
                let Ok(size) = native.GetUINT64(&MF_MT_FRAME_SIZE) else { continue };
                let (w, h) = ((size >> 32) as u32, size as u32);
                let fps = native.GetUINT64(&MF_MT_FRAME_RATE).map(|r| ((r >> 32) as u32) / (r as u32).max(1)).unwrap_or(30);
                let fits = w <= want.0 && h <= want.1;
                let score = (if fits { 1 } else { 0 }, if fits { w * h } else { u32::MAX - w * h }, fps.min(60));
                let better = match &best {
                    None => true,
                    Some((bw, bh, bfps, _)) => {
                        let (bw, bh, bfps) = (*bw, *bh, *bfps);
                        let bfits = bw <= want.0 && bh <= want.1;
                        score > (if bfits { 1 } else { 0 }, if bfits { bw * bh } else { u32::MAX - bw * bh }, bfps.min(60))
                    }
                };
                if better {
                    best = Some((w, h, fps, native));
                }
            }
            let (w, h, _fps, native) = best.context("la cámara no ofrece modos de vídeo")?;
            reader.SetCurrentMediaType(stream, None, &native).map_err(|e| hr_err("SetCurrentMediaType(nativo)", e.code()))?;
            // Salida en RGB32 (BGRA): el lector convierte desde el formato nativo.
            let rgb = MFCreateMediaType()?;
            rgb.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            rgb.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
            reader.SetCurrentMediaType(stream, None, &rgb).map_err(|e| hr_err("SetCurrentMediaType(RGB32)", e.code()))?;
            reader.SetStreamSelection(stream, true)?;
            let current = reader.GetCurrentMediaType(stream)?;
            let size = current.GetUINT64(&MF_MT_FRAME_SIZE).unwrap_or(((w as u64) << 32) | h as u64);
            let stride = current.GetUINT32(&MF_MT_DEFAULT_STRIDE).map(|s| s as i32).unwrap_or((size >> 32) as i32 * 4);
            Ok((reader, source, (size >> 32) as u32, size as u32, stride))
        }
    })();
    let (reader, source, width, height, default_stride) = match setup {
        Ok(v) => {
            let _ = ready.send(Ok((v.2, v.3)));
            v
        }
        Err(e) => {
            let _ = ready.send(Err(anyhow!("{e:#}")));
            return Ok(());
        }
    };
    let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    let mut flipped = Vec::<u8>::new();
    let result = loop {
        if stop.load(Ordering::Relaxed) {
            break Ok(());
        }
        let mut flags = 0u32;
        let mut timestamp = 0i64;
        let mut sample = None;
        // SAFETY: ReadSample síncrono con out-params locales.
        if let Err(e) = unsafe { reader.ReadSample(stream, 0, None, Some(&mut flags), Some(&mut timestamp), Some(&mut sample)) } {
            break Err(hr_err("ReadSample", e.code()));
        }
        if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
            break Err(anyhow!("la cámara dejó de responder"));
        }
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
            break Ok(());
        }
        let Some(sample) = sample else { continue };
        // SAFETY: el buffer 2D se bloquea y desbloquea en esta misma iteración.
        unsafe {
            let Ok(buffer) = sample.GetBufferByIndex(0) else { continue };
            let (ptr, pitch, len, guard): (*mut u8, i32, usize, Option<IMF2DBuffer>) = match buffer.cast::<IMF2DBuffer>() {
                Ok(b2d) => {
                    let mut scan0 = std::ptr::null_mut();
                    let mut pitch = 0i32;
                    if b2d.Lock2D(&mut scan0, &mut pitch).is_err() {
                        continue;
                    }
                    (scan0, pitch, pitch.unsigned_abs() as usize * height as usize, Some(b2d))
                }
                Err(_) => {
                    let mut ptr = std::ptr::null_mut();
                    let mut len = 0u32;
                    if buffer.Lock(&mut ptr, None, Some(&mut len)).is_err() {
                        continue;
                    }
                    (ptr, default_stride, len as usize, None)
                }
            };
            let row = width as usize * 4;
            let data: &[u8] = if pitch < 0 {
                // De abajo arriba: el puntero apunta a la primera fila visible y el pitch es negativo.
                let stride = (-pitch) as usize;
                flipped.clear();
                flipped.reserve(row * height as usize);
                for y in 0..height as usize {
                    let line = std::slice::from_raw_parts(ptr.sub(y * stride), row);
                    flipped.extend_from_slice(line);
                }
                &flipped
            } else {
                std::slice::from_raw_parts(ptr, len.min(pitch as usize * height as usize))
            };
            handler.frame(&CameraFrame { bgra: data, width, height, stride: if pitch < 0 { row } else { pitch as usize }, pts_100ns: timestamp });
            match guard {
                Some(b2d) => {
                    let _ = b2d.Unlock2D();
                }
                None => {
                    let _ = buffer.Unlock();
                }
            }
        }
    };
    // SAFETY: apaga la fuente antes de soltarla (lo exige Media Foundation).
    unsafe {
        let _ = source.Shutdown();
    }
    drop(reader);
    result
}

//! Archivos de vídeo y sonido con el Source Reader de Media Foundation: imagen
//! en BGRA (el lector decodifica y convierte el color) y audio en PCM float
//! intercalado. El lector se usa desde un solo hilo, el que lo abre.

use crate::com::{MediaFoundation, hr_err};
use anyhow::{Context, Result, anyhow};
use std::time::Duration;
use windows::Win32::Media::MediaFoundation::*;
use windows::core::{HSTRING, Interface};

/// Formato del audio que entrega [`MediaReader::read_audio`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioFormat {
    pub rate: u32,
    pub channels: u32,
}

/// Un fotograma leído: `width × height` píxeles BGRA opacos y sin relleno.
#[derive(Clone, Copy, Debug)]
pub struct VideoFrame {
    pub pts: Duration,
    pub duration: Duration,
    pub width: u32,
    pub height: u32,
}

/// Un trozo de audio leído.
#[derive(Clone, Copy, Debug)]
pub struct AudioChunk {
    pub pts: Duration,
    pub duration: Duration,
}

/// Geometría de la imagen decodificada: tamaño del buffer y zona visible.
#[derive(Clone, Copy, Debug)]
struct Picture {
    /// Alto del buffer (puede ser mayor que el visible: 1088 en un 1080p).
    rows: u32,
    stride: i32,
    /// Zona visible: x, y, ancho, alto.
    area: (u32, u32, u32, u32),
}

pub struct MediaReader {
    reader: IMFSourceReader,
    picture: Option<Picture>,
    audio: Option<AudioFormat>,
    _mf: MediaFoundation,
}

const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
const AUDIO: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
/// Media Foundation cuenta el tiempo en unidades de 100 ns.
fn hns(value: i64) -> Duration {
    Duration::from_nanos(value.max(0) as u64 * 100)
}

impl MediaReader {
    /// Abre `path` con su primera pista de vídeo y la primera de audio (si las
    /// tiene). El hilo debe tener COM inicializado.
    pub fn open(path: &str) -> Result<Self> {
        let mf = MediaFoundation::start()?;
        // SAFETY: atributos y lector recién creados; las llamadas sólo usan
        // interfaces válidas y valores locales.
        unsafe {
            let mut attributes = None;
            MFCreateAttributes(&mut attributes, 2)?;
            let attributes = attributes.context("sin atributos")?;
            // Conversión de color (y desentrelazado) por el lector.
            attributes.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
            attributes.SetUINT32(&MF_READWRITE_DISABLE_CONVERTERS, 0)?;
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path), &attributes)
                .map_err(|e| hr_err("MFCreateSourceReaderFromURL", e.code()))?;
            let _ = reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false);

            let picture = (|| -> Result<Picture> {
                let rgb = MFCreateMediaType()?;
                rgb.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                rgb.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
                reader.SetCurrentMediaType(VIDEO, None, &rgb).map_err(|e| hr_err("SetCurrentMediaType(RGB32)", e.code()))?;
                reader.SetStreamSelection(VIDEO, true)?;
                picture_of(&reader)
            })();
            let picture = match picture {
                Ok(p) => Some(p),
                Err(e) => {
                    log::debug!("{path}: sin imagen ({e:#})");
                    None
                }
            };

            let audio = (|| -> Result<AudioFormat> {
                // Primero el formato de la mezcla; si el lector no remuestrea, float
                // al ritmo del archivo (lo convierte quien lo usa).
                let exact = MFCreateMediaType()?;
                exact.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                exact.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float)?;
                exact.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48_000)?;
                exact.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
                exact.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 32)?;
                exact.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 8)?;
                exact.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 48_000 * 8)?;
                if reader.SetCurrentMediaType(AUDIO, None, &exact).is_err() {
                    let float = MFCreateMediaType()?;
                    float.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                    float.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float)?;
                    reader.SetCurrentMediaType(AUDIO, None, &float).map_err(|e| hr_err("SetCurrentMediaType(float)", e.code()))?;
                }
                reader.SetStreamSelection(AUDIO, true)?;
                let current = reader.GetCurrentMediaType(AUDIO)?;
                let rate = current.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)?;
                let channels = current.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)?;
                if rate == 0 || channels == 0 {
                    return Err(anyhow!("formato de audio vacío"));
                }
                Ok(AudioFormat { rate, channels })
            })();
            let audio = match audio {
                Ok(a) => Some(a),
                Err(e) => {
                    log::debug!("{path}: sin audio ({e:#})");
                    None
                }
            };
            if picture.is_none() && audio.is_none() {
                return Err(anyhow!("no tiene imagen ni sonido que se pueda reproducir"));
            }
            Ok(Self { reader, picture, audio, _mf: mf })
        }
    }

    pub fn has_video(&self) -> bool {
        self.picture.is_some()
    }

    pub fn audio_format(&self) -> Option<AudioFormat> {
        self.audio
    }

    /// Siguiente fotograma, en `out` (BGRA opaco, `width * 4` bytes por fila).
    /// `None` al final de la pista.
    pub fn read_video(&mut self, out: &mut Vec<u8>) -> Result<Option<VideoFrame>> {
        if self.picture.is_none() {
            return Ok(None);
        }
        loop {
            let Some((flags, pts, sample)) = self.read(VIDEO)? else { return Ok(None) };
            if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
                // SAFETY: lector válido.
                self.picture = Some(unsafe { picture_of(&self.reader) }?);
            }
            let (Some(sample), Some(picture)) = (sample, self.picture) else { continue };
            // SAFETY: el buffer se bloquea y desbloquea aquí; las filas copiadas
            // están dentro de lo que el buffer declara.
            unsafe {
                let duration = sample.GetSampleDuration().map(hns).unwrap_or_default();
                let buffer = sample.GetBufferByIndex(0)?;
                let (x, y, w, h) = picture.area;
                match buffer.cast::<IMF2DBuffer>() {
                    Ok(b2d) => {
                        let mut scan0 = std::ptr::null_mut();
                        let mut pitch = 0i32;
                        b2d.Lock2D(&mut scan0, &mut pitch).map_err(|e| hr_err("Lock2D", e.code()))?;
                        copy_bgrx(scan0, pitch as isize, x as usize, y as usize, w as usize, h as usize, out);
                        let _ = b2d.Unlock2D();
                    }
                    Err(_) => {
                        let mut ptr = std::ptr::null_mut();
                        let mut len = 0u32;
                        buffer.Lock(&mut ptr, None, Some(&mut len)).map_err(|e| hr_err("Lock", e.code()))?;
                        let stride = picture.stride.unsigned_abs() as usize;
                        let fits = (y as usize + h as usize) * stride <= len as usize && (x as usize + w as usize) * 4 <= stride;
                        if fits {
                            // Un stride negativo es una imagen de abajo arriba: la primera fila es la última.
                            let (first, pitch) = if picture.stride < 0 {
                                (ptr.add((picture.rows as usize - 1) * stride), -(stride as isize))
                            } else {
                                (ptr, stride as isize)
                            };
                            copy_bgrx(first, pitch, x as usize, y as usize, w as usize, h as usize, out);
                        }
                        let _ = buffer.Unlock();
                        if !fits {
                            continue;
                        }
                    }
                }
                return Ok(Some(VideoFrame { pts, duration, width: w, height: h }));
            }
        }
    }

    /// Siguiente trozo de audio, en `out` (float intercalado, según
    /// [`Self::audio_format`]). `None` al final de la pista.
    pub fn read_audio(&mut self, out: &mut Vec<f32>) -> Result<Option<AudioChunk>> {
        let Some(format) = self.audio else { return Ok(None) };
        loop {
            let Some((_, pts, sample)) = self.read(AUDIO)? else { return Ok(None) };
            let Some(sample) = sample else { continue };
            // SAFETY: buffer contiguo bloqueado mientras se copia.
            unsafe {
                let buffer = sample.ConvertToContiguousBuffer()?;
                let mut ptr = std::ptr::null_mut();
                let mut len = 0u32;
                buffer.Lock(&mut ptr, None, Some(&mut len)).map_err(|e| hr_err("Lock", e.code()))?;
                let count = len as usize / 4;
                out.clear();
                out.extend_from_slice(std::slice::from_raw_parts(ptr.cast::<f32>(), count));
                let _ = buffer.Unlock();
                let frames = count / format.channels.max(1) as usize;
                let duration = sample
                    .GetSampleDuration()
                    .map(hns)
                    .unwrap_or_else(|_| Duration::from_secs_f64(frames as f64 / format.rate as f64));
                return Ok(Some(AudioChunk { pts, duration }));
            }
        }
    }

    /// Una muestra de `stream`. `None` al final; la muestra puede faltar (huecos).
    fn read(&self, stream: u32) -> Result<Option<(u32, Duration, Option<IMFSample>)>> {
        let mut flags = 0u32;
        let mut timestamp = 0i64;
        let mut sample = None;
        // SAFETY: ReadSample síncrono con out-params locales.
        unsafe { self.reader.ReadSample(stream, 0, None, Some(&mut flags), Some(&mut timestamp), Some(&mut sample)) }
            .map_err(|e| hr_err("ReadSample", e.code()))?;
        if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
            return Err(anyhow!("error leyendo el archivo"));
        }
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
            return Ok(None);
        }
        Ok(Some((flags, hns(timestamp), sample)))
    }
}

/// Tamaño, stride y zona visible de la imagen que entrega el lector.
///
/// # Safety
/// `reader` debe ser un lector válido con la pista de vídeo configurada.
unsafe fn picture_of(reader: &IMFSourceReader) -> Result<Picture> {
    // SAFETY: lo exige el llamador.
    unsafe {
        let current = reader.GetCurrentMediaType(VIDEO)?;
        let size = current.GetUINT64(&MF_MT_FRAME_SIZE).context("sin tamaño de imagen")?;
        let (width, rows) = ((size >> 32) as u32, size as u32);
        if width == 0 || rows == 0 {
            return Err(anyhow!("imagen vacía"));
        }
        let stride = current.GetUINT32(&MF_MT_DEFAULT_STRIDE).map(|s| s as i32).unwrap_or(width as i32 * 4);
        // Un 1080p se decodifica en 1088 filas: la zona visible dice cuáles valen.
        let mut area = (0, 0, width, rows);
        let mut blob = [0u8; size_of::<MFVideoArea>()];
        if current.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, &mut blob, None).is_ok() {
            let a: MFVideoArea = std::ptr::read_unaligned(blob.as_ptr().cast());
            let (x, y) = (a.OffsetX.value.max(0) as u32, a.OffsetY.value.max(0) as u32);
            let (w, h) = (a.Area.cx.max(0) as u32, a.Area.cy.max(0) as u32);
            if w > 0 && h > 0 && x + w <= width && y + h <= rows {
                area = (x, y, w, h);
            }
        }
        Ok(Picture { rows, stride, area })
    }
}

/// Copia la zona `x, y, width × height` de una imagen BGRX a `out` sin relleno
/// entre filas y con el alfa a 255 (el compositor mezcla con alfa
/// premultiplicado, y RGB32 no garantiza nada en ese byte).
///
/// # Safety
/// `first + (y + fila) * pitch + x * 4` debe apuntar, para cada fila, a
/// `width * 4` bytes legibles.
pub(crate) unsafe fn copy_bgrx(first: *const u8, pitch: isize, x: usize, y: usize, width: usize, height: usize, out: &mut Vec<u8>) {
    let row = width * 4;
    out.clear();
    out.reserve(row * height);
    for line in 0..height {
        // SAFETY: lo garantiza el llamador.
        let src = unsafe { std::slice::from_raw_parts(first.offset((y + line) as isize * pitch).add(x * 4), row) };
        out.extend_from_slice(src);
    }
    for px in out.as_chunks_mut::<4>().0 {
        px[3] = 255;
    }
}

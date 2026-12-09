//! Audio con WASAPI: micrófonos (captura) y el audio del sistema (loopback del
//! dispositivo de salida), siempre entregado como f32 intercalado a 48 kHz
//! estéreo; y el codificador AAC-LC de Media Foundation.

use crate::com::{ComThread, hr_err};
use anyhow::{Context, Result, anyhow};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::KernelStreaming::WAVE_FORMAT_EXTENSIBLE;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::Media::Multimedia::{KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, WAVE_FORMAT_IEEE_FLOAT};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, STGM_READ};
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PropVariantClear};
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject};
use windows::Win32::System::Variant::VT_LPWSTR;

/// Frecuencia y canales con los que trabaja todo el motor.
pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: u16 = 2;

/// Un dispositivo de audio.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioDevice {
    /// Identificador estable de WASAPI (`{0.0.1.00000000}.{…}`).
    pub id: String,
    pub name: String,
    pub default: bool,
}

/// Qué se captura.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// Un micrófono (`None`: el predeterminado).
    Microphone(Option<String>),
    /// Todo lo que suena por el dispositivo de salida (`None`: el predeterminado).
    /// En Windows es loopback: también se oye lo que emite la propia app.
    System(Option<String>),
}

/// Recibe los bloques de audio en el hilo de captura: f32 intercalado, 48 kHz,
/// estéreo. `qpc_100ns` es el instante del primer sample en el reloj del sistema.
pub trait AudioHandler: Send + Sync + 'static {
    fn samples(&self, interleaved: &[f32], qpc_100ns: i64);
    fn stopped(&self, error: Option<String>) {
        let _ = error;
    }
}

fn enumerator() -> Result<IMMDeviceEnumerator> {
    // SAFETY: CoCreateInstance de una clase del sistema; COM ya está inicializado en el hilo.
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.map_err(|e| hr_err("MMDeviceEnumerator", e.code()))
}

fn device_name(device: &IMMDevice) -> String {
    // SAFETY: la tienda de propiedades es de sólo lectura; el PROPVARIANT se limpia.
    unsafe {
        let Ok(store) = device.OpenPropertyStore(STGM_READ) else { return "Dispositivo".into() };
        let Ok(mut value) = store.GetValue(&PKEY_Device_FriendlyName) else { return "Dispositivo".into() };
        let name = if value.Anonymous.Anonymous.vt == VT_LPWSTR && !value.Anonymous.Anonymous.Anonymous.pwszVal.is_null() {
            value.Anonymous.Anonymous.Anonymous.pwszVal.to_string().unwrap_or_default()
        } else {
            String::new()
        };
        let _ = PropVariantClear(&mut value as *mut PROPVARIANT);
        if name.is_empty() { "Dispositivo".into() } else { name }
    }
}

fn device_id(device: &IMMDevice) -> String {
    // SAFETY: GetId reserva la cadena con CoTaskMemAlloc; se copia y se libera.
    unsafe {
        let Ok(id) = device.GetId() else { return String::new() };
        let text = id.to_string().unwrap_or_default();
        windows::Win32::System::Com::CoTaskMemFree(Some(id.0.cast()));
        text
    }
}

fn list(flow: EDataFlow) -> Vec<AudioDevice> {
    let _com = ComThread::multithreaded();
    let Ok(enumerator) = enumerator() else { return Vec::new() };
    // SAFETY: enumeración de sólo lectura sobre interfaces válidas.
    unsafe {
        let default_id = enumerator.GetDefaultAudioEndpoint(flow, eConsole).ok().map(|d| device_id(&d)).unwrap_or_default();
        let Ok(collection) = enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) else { return Vec::new() };
        let count = collection.GetCount().unwrap_or(0);
        let mut out: Vec<AudioDevice> = (0..count)
            .filter_map(|i| collection.Item(i).ok())
            .map(|d| {
                let id = device_id(&d);
                AudioDevice { default: id == default_id, id, name: device_name(&d) }
            })
            .collect();
        out.sort_by_key(|d| !d.default);
        out
    }
}

/// Micrófonos y entradas de línea activos, el predeterminado primero.
pub fn input_devices() -> Vec<AudioDevice> {
    list(eCapture)
}

/// Altavoces y auriculares activos (para elegir de cuál capturar el sistema).
pub fn output_devices() -> Vec<AudioDevice> {
    list(eRender)
}

/// Una captura en marcha, en su propio hilo. Se detiene al soltarla.
pub struct AudioCapture {
    stop: Arc<AtomicBool>,
    wake: SharedEvent,
    thread: Option<std::thread::JoinHandle<()>>,
}

#[derive(Clone)]
struct SharedEvent(HANDLE);
// SAFETY: un HANDLE de evento se puede señalar y esperar desde cualquier hilo.
unsafe impl Send for SharedEvent {}
unsafe impl Sync for SharedEvent {}

impl SharedEvent {
    /// Por método: así el cierre del hilo captura el envoltorio entero (y su `Send`).
    fn handle(&self) -> HANDLE {
        self.0
    }
}

impl AudioCapture {
    pub fn start(source: Source, handler: Arc<dyn AudioHandler>) -> Result<Self> {
        // SAFETY: evento anónimo de reinicio automático.
        let event = unsafe { CreateEventW(None, false, false, None) }.map_err(|e| hr_err("CreateEventW", e.code()))?;
        let wake = SharedEvent(event);
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<()>>();
        let thread = {
            let (stop, wake, source) = (stop.clone(), wake.clone(), source.clone());
            std::thread::Builder::new()
                .name(format!("audio {}", match &source { Source::Microphone(_) => "mic", Source::System(_) => "sistema" }))
                .spawn(move || {
                    let _com = ComThread::multithreaded();
                    let _mmcss = crate::process::MmcssThread::join("Capture");
                    let result = capture_loop(&source, &stop, wake.handle(), handler.as_ref(), &ready_tx);
                    handler.stopped(result.err().map(|e| format!("{e:#}")));
                })
                .context("hilo de audio")?
        };
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self { stop, wake, thread: Some(thread) }),
            Ok(Err(e)) => {
                let _ = thread.join();
                // SAFETY: el evento ya no lo usa nadie.
                let _ = unsafe { CloseHandle(event) };
                Err(e)
            }
            Err(_) => Err(anyhow!("el hilo de audio terminó sin arrancar")),
        }
    }
}

impl Drop for AudioCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // SAFETY: despierta la espera del hilo; el evento se cierra tras el join.
        unsafe {
            let _ = SetEvent(self.wake.0);
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        // SAFETY: el hilo ha terminado: nadie más usa el handle.
        let _ = unsafe { CloseHandle(self.wake.0) };
    }
}

/// Formato pedido al dispositivo: f32 estéreo a 48 kHz. Windows 10+ convierte
/// desde lo que tenga el hardware (AUTOCONVERTPCM).
fn wanted_format() -> WAVEFORMATEXTENSIBLE {
    let block = CHANNELS * 4;
    WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_EXTENSIBLE as u16,
            nChannels: CHANNELS,
            nSamplesPerSec: SAMPLE_RATE,
            nAvgBytesPerSec: SAMPLE_RATE * block as u32,
            nBlockAlign: block,
            wBitsPerSample: 32,
            cbSize: 22,
        },
        Samples: WAVEFORMATEXTENSIBLE_0 { wValidBitsPerSample: 32 },
        dwChannelMask: 0x3,
        SubFormat: KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
    }
}

/// Cómo vienen los samples del dispositivo cuando no acepta el formato pedido.
#[derive(Clone, Copy)]
struct Layout {
    channels: usize,
    rate: u32,
    float: bool,
    bits: u16,
}

fn layout_of(format: &WAVEFORMATEX) -> Layout {
    let tag = format.wFormatTag as u32;
    // SAFETY: con cbSize ≥ 22 la estructura es un WAVEFORMATEXTENSIBLE completo.
    let float = if tag == WAVE_FORMAT_EXTENSIBLE && format.cbSize >= 22 {
        let sub = unsafe { std::ptr::addr_of!((*(format as *const WAVEFORMATEX as *const WAVEFORMATEXTENSIBLE)).SubFormat).read_unaligned() };
        sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
    } else {
        tag == WAVE_FORMAT_IEEE_FLOAT
    };
    Layout { channels: format.nChannels.max(1) as usize, rate: format.nSamplesPerSec, float, bits: format.wBitsPerSample }
}

fn capture_loop(source: &Source, stop: &AtomicBool, event: HANDLE, handler: &dyn AudioHandler, ready: &std::sync::mpsc::Sender<Result<()>>) -> Result<()> {
    let setup = (|| -> Result<(IAudioClient, IAudioCaptureClient, Layout)> {
        let enumerator = enumerator()?;
        let (flow, id, loopback) = match source {
            Source::Microphone(id) => (eCapture, id, false),
            Source::System(id) => (eRender, id, true),
        };
        // SAFETY: llamadas sobre interfaces válidas; el formato vive hasta que Initialize vuelve.
        unsafe {
            let device = match id {
                Some(id) => {
                    let wide: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
                    enumerator.GetDevice(windows::core::PCWSTR(wide.as_ptr())).map_err(|e| hr_err("GetDevice", e.code()))?
                }
                None => enumerator.GetDefaultAudioEndpoint(flow, eConsole).map_err(|e| hr_err("GetDefaultAudioEndpoint", e.code()))?,
            };
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None).map_err(|e| hr_err("IAudioClient", e.code()))?;
            let mut flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            if loopback {
                flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
            }
            // 40 ms de buffer: holgura para que el hilo no pierda paquetes.
            let duration = 400_000i64;
            let wanted = wanted_format();
            let layout = match client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, duration, 0, &wanted.Format, None) {
                Ok(()) => layout_of(&wanted.Format),
                Err(first) => {
                    // Sin conversión automática (Windows antiguo): el formato de mezcla y se convierte aquí.
                    let client2: IAudioClient = device.Activate(CLSCTX_ALL, None).map_err(|e| hr_err("IAudioClient", e.code()))?;
                    let mix = client2.GetMixFormat().map_err(|e| hr_err("GetMixFormat", e.code()))?;
                    let flags = flags & !(AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY);
                    let result = client2.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, duration, 0, mix, None);
                    let layout = layout_of(&*mix);
                    windows::Win32::System::Com::CoTaskMemFree(Some(mix.cast()));
                    result.map_err(|e| anyhow!("Initialize: {first} / {e}"))?;
                    return finish(client2, layout, event);
                }
            };
            finish(client, layout, event)
        }
    })();
    // SAFETY: ver arriba.
    unsafe fn finish(client: IAudioClient, layout: Layout, event: HANDLE) -> Result<(IAudioClient, IAudioCaptureClient, Layout)> {
        // SAFETY: el evento vive más que la captura (lo cierra AudioCapture en Drop).
        unsafe {
            client.SetEventHandle(event).map_err(|e| hr_err("SetEventHandle", e.code()))?;
            let capture: IAudioCaptureClient = client.GetService().map_err(|e| hr_err("IAudioCaptureClient", e.code()))?;
            client.Start().map_err(|e| hr_err("IAudioClient::Start", e.code()))?;
            Ok((client, capture, layout))
        }
    }
    let (client, capture, layout) = match setup {
        Ok(v) => {
            let _ = ready.send(Ok(()));
            v
        }
        Err(e) => {
            let _ = ready.send(Err(anyhow!("{e:#}")));
            return Ok(());
        }
    };
    let converts = layout.rate != SAMPLE_RATE || layout.channels != CHANNELS as usize || !layout.float;
    if converts {
        log::warn!("Audio en {} Hz, {} canales, {}: se convierte en la CPU", layout.rate, layout.channels, if layout.float { "float" } else { "PCM" });
    }
    let mut out = Vec::<f32>::new();
    let mut resampler = Resampler::new(layout.rate, SAMPLE_RATE);
    let result = loop {
        if stop.load(Ordering::Relaxed) {
            break Ok(());
        }
        // SAFETY: espera con plazo; el evento lo señala WASAPI o Drop.
        let _ = unsafe { WaitForSingleObject(event, 200) };
        if stop.load(Ordering::Relaxed) {
            break Ok(());
        }
        loop {
            // SAFETY: GetBuffer/ReleaseBuffer emparejados; el buffer es válido hasta ReleaseBuffer.
            unsafe {
                let packet = match capture.GetNextPacketSize() {
                    Ok(n) => n,
                    Err(_) => break,
                };
                if packet == 0 {
                    break;
                }
                let mut data: *mut u8 = std::ptr::null_mut();
                let mut frames = 0u32;
                let mut flags = 0u32;
                let mut qpc = 0u64;
                if let Err(e) = capture.GetBuffer(&mut data, &mut frames, &mut flags, None, Some(&mut qpc)) {
                    if e.code() == AUDCLNT_E_DEVICE_INVALIDATED {
                        return Err(anyhow!("el dispositivo de audio se desconectó"));
                    }
                    break;
                }
                let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
                out.clear();
                if silent || data.is_null() {
                    out.resize(frames as usize * CHANNELS as usize, 0.0);
                } else {
                    let bytes = std::slice::from_raw_parts(data, frames as usize * layout.channels * (layout.bits as usize / 8));
                    decode(bytes, layout, &mut resampler, &mut out);
                }
                let _ = capture.ReleaseBuffer(frames);
                if !out.is_empty() {
                    handler.samples(&out, qpc as i64);
                }
            }
        }
    };
    // SAFETY: parada ordenada.
    unsafe {
        let _ = client.Stop();
    }
    result
}

/// Convierte un bloque del dispositivo a f32 estéreo 48 kHz.
fn decode(bytes: &[u8], layout: Layout, resampler: &mut Resampler, out: &mut Vec<f32>) {
    let n = bytes.len() / (layout.bits as usize / 8).max(1);
    let mut mono_or_stereo: Vec<f32> = Vec::with_capacity(n / layout.channels * 2);
    let sample = |i: usize| -> f32 {
        match (layout.float, layout.bits) {
            (true, 32) => f32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap_or([0; 4])),
            (false, 16) => i16::from_le_bytes(bytes[i * 2..i * 2 + 2].try_into().unwrap_or([0; 2])) as f32 / 32768.0,
            (false, 32) => i32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap_or([0; 4])) as f32 / 2147483648.0,
            (false, 24) => {
                let b = &bytes[i * 3..i * 3 + 3];
                (i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8) as f32 / 8388608.0
            }
            _ => 0.0,
        }
    };
    let frames = n / layout.channels;
    for f in 0..frames {
        let base = f * layout.channels;
        match layout.channels {
            1 => {
                let s = sample(base);
                mono_or_stereo.extend_from_slice(&[s, s]);
            }
            2 => mono_or_stereo.extend_from_slice(&[sample(base), sample(base + 1)]),
            c => {
                // Más canales: izquierda = L + centro, derecha = R + centro (el resto se ignora).
                let centre = if c > 2 { sample(base + 2) * 0.7 } else { 0.0 };
                mono_or_stereo.extend_from_slice(&[sample(base) + centre, sample(base + 1) + centre]);
            }
        }
    }
    if layout.rate == SAMPLE_RATE {
        out.extend_from_slice(&mono_or_stereo);
    } else {
        resampler.push(&mono_or_stereo, out);
    }
}

/// Remuestreo lineal estéreo (sólo cuando el dispositivo no convierte él mismo).
struct Resampler {
    step: f64,
    pos: f64,
    last: [f32; 2],
}

impl Resampler {
    fn new(from: u32, to: u32) -> Self {
        Self { step: from as f64 / to as f64, pos: 0.0, last: [0.0; 2] }
    }

    fn push(&mut self, stereo: &[f32], out: &mut Vec<f32>) {
        let frames = stereo.len() / 2;
        if frames == 0 {
            return;
        }
        // Índice -1 es el último frame del bloque anterior.
        let get = |i: isize, ch: usize| -> f32 { if i < 0 { self.last[ch] } else { stereo[(i as usize).min(frames - 1) * 2 + ch] } };
        while self.pos < frames as f64 {
            let i = self.pos.floor() as isize - 1;
            let t = (self.pos - self.pos.floor()) as f32;
            for ch in 0..2 {
                let a = get(i, ch);
                let b = get(i + 1, ch);
                out.push(a + (b - a) * t);
            }
            self.pos += self.step;
        }
        self.pos -= frames as f64;
        self.last = [stereo[(frames - 1) * 2], stereo[(frames - 1) * 2 + 1]];
    }
}

/// Un frame AAC (1024 samples) codificado.
#[derive(Clone, Debug)]
pub struct AacFrame {
    pub data: Vec<u8>,
    pub pts_100ns: i64,
}

/// Codificador AAC-LC de Windows (48 kHz estéreo). Entrada: f32 intercalado.
pub struct AacEncoder {
    transform: IMFTransform,
    bitrate_kbps: u32,
    sent_samples: i64,
    _mf: crate::com::MediaFoundation,
}

// SAFETY: un solo hilo lo usa a la vez (Mutex en el motor); MF es libre de hilo.
unsafe impl Send for AacEncoder {}

impl AacEncoder {
    /// `bitrate_kbps`: 96, 128, 160 o 192 (lo que admite el codificador para estéreo).
    pub fn new(bitrate_kbps: u32) -> Result<Self> {
        let mf = crate::com::MediaFoundation::start()?;
        let bytes_per_sec = match bitrate_kbps {
            0..=100 => 12000,
            101..=140 => 16000,
            141..=175 => 20000,
            _ => 24000,
        };
        let output = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Audio, guidSubtype: MFAudioFormat_AAC };
        let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Audio, guidSubtype: MFAudioFormat_PCM };
        let activate = crate::encoder::enumerate(MFT_CATEGORY_AUDIO_ENCODER, MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER, Some(&input), Some(&output))
            .into_iter()
            .next()
            .context("Windows no tiene codificador AAC")?;
        // SAFETY: interfaces recién creadas; cada SetX recibe punteros a constantes válidas.
        let transform = unsafe {
            let transform: IMFTransform = activate.ActivateObject().map_err(|e| hr_err("ActivateObject(AAC)", e.code()))?;
            let input = MFCreateMediaType()?;
            input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            input.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
            input.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            input.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, SAMPLE_RATE)?;
            input.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CHANNELS as u32)?;
            input.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, CHANNELS as u32 * 2)?;
            input.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, SAMPLE_RATE * CHANNELS as u32 * 2)?;
            input.SetUINT32(&MF_MT_ALL_SAMPLES_INDEPENDENT, 1)?;
            let output = MFCreateMediaType()?;
            output.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            output.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
            output.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            output.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, SAMPLE_RATE)?;
            output.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CHANNELS as u32)?;
            output.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, bytes_per_sec)?;
            output.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)?;
            output.SetUINT32(&MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION, 0x29)?;
            // El codificador AAC exige la entrada antes que la salida.
            transform.SetInputType(0, &input, 0).map_err(|e| hr_err("SetInputType(PCM)", e.code()))?;
            transform.SetOutputType(0, &output, 0).map_err(|e| hr_err("SetOutputType(AAC)", e.code()))?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            transform
        };
        Ok(Self { transform, bitrate_kbps: bytes_per_sec * 8 / 1000, sent_samples: 0, _mf: mf })
    }

    pub fn bitrate_kbps(&self) -> u32 {
        self.bitrate_kbps
    }

    /// AudioSpecificConfig (2 bytes) para la cabecera de FLV/MP4: AAC-LC, 48 kHz, estéreo.
    pub fn audio_specific_config() -> [u8; 2] {
        // objectType 2 (LC) en 5 bits, frecuencia índice 3 (48000) en 4 bits, canales 2 en 4 bits.
        let bits: u16 = (2 << 11) | (3 << 7) | (2 << 3);
        bits.to_be_bytes()
    }

    /// Codifica un bloque de f32 intercalado (cualquier tamaño) y devuelve los
    /// frames AAC que hayan salido. El PTS se lleva por samples enviados.
    pub fn encode(&mut self, interleaved: &[f32]) -> Result<Vec<AacFrame>> {
        if interleaved.is_empty() {
            return Ok(Vec::new());
        }
        let frames = interleaved.len() / CHANNELS as usize;
        let pcm: Vec<u8> = interleaved.iter().flat_map(|s| ((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()).collect();
        let pts = self.sent_samples * 10_000_000 / SAMPLE_RATE as i64;
        let duration = frames as i64 * 10_000_000 / SAMPLE_RATE as i64;
        // SAFETY: el buffer se reserva con el tamaño de `pcm` y se copia dentro entre Lock y Unlock.
        unsafe {
            let buffer = MFCreateMemoryBuffer(pcm.len() as u32)?;
            let mut ptr = std::ptr::null_mut();
            buffer.Lock(&mut ptr, None, None)?;
            std::ptr::copy_nonoverlapping(pcm.as_ptr(), ptr, pcm.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(pcm.len() as u32)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(pts)?;
            sample.SetSampleDuration(duration)?;
            self.transform.ProcessInput(0, &sample, 0).map_err(|e| hr_err("ProcessInput(AAC)", e.code()))?;
        }
        self.sent_samples += frames as i64;
        self.drain()
    }

    pub fn flush(&mut self) -> Result<Vec<AacFrame>> {
        // SAFETY: mensaje de control.
        unsafe {
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0);
        }
        self.drain()
    }

    fn drain(&mut self) -> Result<Vec<AacFrame>> {
        let mut out = Vec::new();
        loop {
            // SAFETY: el MFT AAC no aporta samples: se le da uno con un buffer de 8 KiB (un frame AAC cabe de sobra).
            unsafe {
                let sample = MFCreateSample()?;
                let buffer = MFCreateMemoryBuffer(8192)?;
                sample.AddBuffer(&buffer)?;
                let mut buffers = [MFT_OUTPUT_DATA_BUFFER { dwStreamID: 0, pSample: std::mem::ManuallyDrop::new(Some(sample.clone())), dwStatus: 0, pEvents: std::mem::ManuallyDrop::new(None) }];
                let mut status = 0u32;
                let result = self.transform.ProcessOutput(0, &mut buffers, &mut status);
                let _ = std::mem::ManuallyDrop::take(&mut buffers[0].pSample);
                let _ = std::mem::ManuallyDrop::take(&mut buffers[0].pEvents);
                match result {
                    Ok(()) => {}
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(out),
                    Err(e) => return Err(hr_err("ProcessOutput(AAC)", e.code())),
                }
                let contiguous = sample.ConvertToContiguousBuffer()?;
                let mut ptr = std::ptr::null_mut();
                let mut len = 0u32;
                contiguous.Lock(&mut ptr, None, Some(&mut len))?;
                let data = std::slice::from_raw_parts(ptr, len as usize).to_vec();
                let _ = contiguous.Unlock();
                out.push(AacFrame { data, pts_100ns: sample.GetSampleTime().unwrap_or(0) });
            }
        }
    }
}

impl Drop for AacEncoder {
    fn drop(&mut self) {
        // SAFETY: mensajes de cierre.
        unsafe {
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resampler_keeps_duration() {
        let mut r = Resampler::new(44_100, 48_000);
        let mut out = Vec::new();
        let block: Vec<f32> = (0..441 * 2).map(|i| (i % 2) as f32).collect();
        for _ in 0..100 {
            r.push(&block, &mut out);
        }
        let frames = out.len() / 2;
        assert!((47_900..=48_100).contains(&frames), "{frames}");
        assert!(out.iter().step_by(2).all(|&l| l == 0.0));
    }

    #[test]
    fn asc_is_aac_lc_48k_stereo() {
        assert_eq!(AacEncoder::audio_specific_config(), [0x11, 0x90]);
    }
}

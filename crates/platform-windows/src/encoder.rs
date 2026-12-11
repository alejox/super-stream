//! Codificador H.264 con Media Foundation: el de la GPU (NVIDIA, AMD, Intel,
//! Qualcomm) si lo hay, y si no el de software de Windows. La entrada es una
//! textura NV12 en la GPU (ver `gpu::Nv12Converter`); la salida, frames H.264
//! en formato Annex B (con códigos de inicio) que el motor convierte a AVCC.

use crate::com::hr_err;
use crate::gpu::{Device, Texture};
use anyhow::{Context, Result, anyhow, bail};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Variant::{VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_BOOL, VT_UI4};
use windows::core::{GUID, Interface, PWSTR};

#[derive(Clone, Debug, PartialEq)]
pub struct H264Config {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    /// Segundos entre keyframes (las plataformas piden 2).
    pub keyframe_secs: u32,
    /// Si es `false`, se acepta el codificador de software cuando no hay GPU compatible.
    pub hardware_only: bool,
    pub profile: H264Profile,
}

/// Perfil H.264 (Twitch Enhanced Broadcasting lo pide por calidad).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum H264Profile {
    Baseline,
    #[default]
    Main,
    High,
}

/// Un frame codificado. `data` va en Annex B: cada NAL precedida de 00 00 00 01.
#[derive(Clone, Debug)]
pub struct EncodedFrame {
    pub data: Vec<u8>,
    pub keyframe: bool,
    /// Presentación, en unidades de 100 ns desde el primer frame.
    pub pts_100ns: i64,
    /// Decodificación (igual que `pts` sin B-frames, que es como se configura).
    pub dts_100ns: i64,
}

pub struct H264Encoder {
    transform: IMFTransform,
    events: Option<IMFMediaEventGenerator>,
    codec: Option<ICodecAPI>,
    input_id: u32,
    output_id: u32,
    provides_samples: bool,
    output_size: u32,
    name: String,
    hardware: bool,
    need_input: u32,
    have_output: u32,
    config: H264Config,
    // La Media Foundation debe estar arrancada mientras viva el codificador.
    _mf: crate::com::MediaFoundation,
    _manager: Option<IMFDXGIDeviceManager>,
}

// SAFETY: el codificador se usa desde un solo hilo a la vez (el motor lo
// envuelve en un Mutex) y las interfaces MF son libres de hilo.
unsafe impl Send for H264Encoder {}

impl H264Encoder {
    pub fn new(device: &Device, config: &H264Config) -> Result<Self> {
        if config.width < 16 || config.height < 16 || config.width % 2 != 0 || config.height % 2 != 0 {
            bail!("tamaño de vídeo no válido: {}×{}", config.width, config.height);
        }
        let mf = crate::com::MediaFoundation::start()?;
        let (transform, name, hardware) = find_encoder(config.hardware_only)?;
        log::info!("Codificador H.264: {name} ({})", if hardware { "hardware" } else { "software" });

        // SAFETY: todas las llamadas son sobre interfaces válidas recién creadas; los
        // out-params apuntan a variables locales.
        unsafe {
            let attributes = transform.GetAttributes().ok();
            let is_async = attributes.as_ref().and_then(|a| a.GetUINT32(&MF_TRANSFORM_ASYNC).ok()).unwrap_or(0) != 0;
            if is_async {
                attributes.as_ref().context("MFT asíncrono sin atributos")?.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1).map_err(|e| hr_err("MF_TRANSFORM_ASYNC_UNLOCK", e.code()))?;
            }
            let d3d_aware = attributes.as_ref().and_then(|a| a.GetUINT32(&MF_SA_D3D11_AWARE).ok()).unwrap_or(0) != 0;
            if let Some(a) = &attributes {
                let _ = a.SetUINT32(&MF_LOW_LATENCY, 1);
            }

            let (mut input_id, mut output_id) = (0u32, 0u32);
            if transform.GetStreamIDs(std::slice::from_mut(&mut input_id), std::slice::from_mut(&mut output_id)).is_err() {
                // E_NOTIMPL: los identificadores son 0 y 0.
                input_id = 0;
                output_id = 0;
            }

            // Gestor DXGI: así el codificador lee las texturas sin copiarlas a la CPU.
            let manager = if d3d_aware {
                let mut token = 0u32;
                let mut manager = None;
                MFCreateDXGIDeviceManager(&mut token, &mut manager).map_err(|e| hr_err("MFCreateDXGIDeviceManager", e.code()))?;
                let manager = manager.context("sin IMFDXGIDeviceManager")?;
                manager.ResetDevice(device.raw(), token).map_err(|e| hr_err("ResetDevice", e.code()))?;
                let ptr: *mut std::ffi::c_void = manager.as_raw();
                transform.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, ptr as usize).map_err(|e| hr_err("MFT_MESSAGE_SET_D3D_MANAGER", e.code()))?;
                Some(manager)
            } else {
                None
            };

            // Tipo de salida primero (los codificadores lo exigen), luego la entrada NV12.
            let output = MFCreateMediaType().map_err(|e| hr_err("MFCreateMediaType", e.code()))?;
            output.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            output.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            output.SetUINT32(&MF_MT_AVG_BITRATE, config.bitrate_kbps.saturating_mul(1000))?;
            output.SetUINT64(&MF_MT_FRAME_SIZE, pack(config.width, config.height))?;
            output.SetUINT64(&MF_MT_FRAME_RATE, pack(config.fps.max(1), 1))?;
            output.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
            output.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            let profile = match config.profile {
                H264Profile::Baseline => eAVEncH264VProfile_Base,
                H264Profile::Main => eAVEncH264VProfile_Main,
                H264Profile::High => eAVEncH264VProfile_High,
            };
            output.SetUINT32(&MF_MT_MPEG2_PROFILE, profile.0 as u32)?;
            transform.SetOutputType(output_id, &output, 0).map_err(|e| hr_err("SetOutputType(H264)", e.code()))?;

            let input = MFCreateMediaType().map_err(|e| hr_err("MFCreateMediaType", e.code()))?;
            input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            input.SetUINT64(&MF_MT_FRAME_SIZE, pack(config.width, config.height))?;
            input.SetUINT64(&MF_MT_FRAME_RATE, pack(config.fps.max(1), 1))?;
            input.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
            input.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            transform.SetInputType(input_id, &input, 0).map_err(|e| hr_err("SetInputType(NV12)", e.code()))?;

            // Ajustes del códec: CBR, GOP fijo, sin B-frames, baja latencia.
            let codec: Option<ICodecAPI> = transform.cast().ok();
            if let Some(codec) = &codec {
                let _ = codec.SetValue(&CODECAPI_AVEncCommonRateControlMode, &variant_u32(eAVEncCommonRateControlMode_CBR.0 as u32));
                let _ = codec.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &variant_u32(config.bitrate_kbps.saturating_mul(1000)));
                let _ = codec.SetValue(&CODECAPI_AVEncMPVGOPSize, &variant_u32(config.fps.max(1) * config.keyframe_secs.max(1)));
                let _ = codec.SetValue(&CODECAPI_AVEncMPVDefaultBPictureCount, &variant_u32(0));
                let _ = codec.SetValue(&CODECAPI_AVEncCommonLowLatency, &variant_bool(true));
                let _ = codec.SetValue(&CODECAPI_AVLowLatencyMode, &variant_bool(true));
            }

            let info = transform.GetOutputStreamInfo(output_id).map_err(|e| hr_err("GetOutputStreamInfo", e.code()))?;
            let provides_samples = info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32) != 0;

            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0).map_err(|e| hr_err("NOTIFY_BEGIN_STREAMING", e.code()))?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0).map_err(|e| hr_err("NOTIFY_START_OF_STREAM", e.code()))?;

            let events = if is_async { Some(transform.cast::<IMFMediaEventGenerator>().context("MFT asíncrono sin eventos")?) } else { None };
            Ok(Self {
                transform,
                events,
                codec,
                input_id,
                output_id,
                provides_samples,
                output_size: info.cbSize.max(1 << 20),
                name,
                hardware,
                need_input: if is_async { 0 } else { 1 },
                have_output: 0,
                config: config.clone(),
                _mf: mf,
                _manager: manager,
            })
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn is_hardware(&self) -> bool {
        self.hardware
    }

    pub fn config(&self) -> &H264Config {
        &self.config
    }

    /// El siguiente frame será un keyframe (un destino acaba de conectarse).
    pub fn request_keyframe(&self) {
        if let Some(codec) = &self.codec {
            // SAFETY: interfaz válida; el VARIANT vive durante la llamada.
            let _ = unsafe { codec.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &variant_u32(1)) };
        }
    }

    /// Cambia el bitrate sobre la marcha (bitrate adaptativo).
    pub fn set_bitrate(&mut self, kbps: u32) {
        if let Some(codec) = &self.codec {
            // SAFETY: ídem.
            let _ = unsafe { codec.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &variant_u32(kbps.saturating_mul(1000))) };
            self.config.bitrate_kbps = kbps;
        }
    }

    /// Codifica una textura NV12 del tamaño configurado. Devuelve los frames
    /// que el codificador haya terminado (normalmente el anterior o este).
    pub fn encode(&mut self, nv12: &Texture, pts_100ns: i64) -> Result<Vec<EncodedFrame>> {
        if !nv12.is_nv12() || nv12.size() != (self.config.width, self.config.height) {
            bail!("encode: se esperaba NV12 de {}×{}", self.config.width, self.config.height);
        }
        let duration = 10_000_000 / self.config.fps.max(1) as i64;
        // SAFETY: la textura pertenece al dispositivo del gestor DXGI; el sample
        // mantiene viva la referencia a la superficie mientras el MFT la lee.
        unsafe {
            let buffer = MFCreateDXGISurfaceBuffer(&windows::Win32::Graphics::Direct3D11::ID3D11Texture2D::IID, nv12.raw(), 0, false)
                .map_err(|e| hr_err("MFCreateDXGISurfaceBuffer", e.code()))?;
            let sample = MFCreateSample().map_err(|e| hr_err("MFCreateSample", e.code()))?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(pts_100ns)?;
            sample.SetSampleDuration(duration)?;
            self.wait_for_input()?;
            self.transform.ProcessInput(self.input_id, &sample, 0).map_err(|e| hr_err("ProcessInput", e.code()))?;
            self.need_input = self.need_input.saturating_sub(1);
        }
        self.drain_output(false)
    }

    /// Vacía el codificador al parar: devuelve los frames que quedaban dentro.
    pub fn flush(&mut self) -> Result<Vec<EncodedFrame>> {
        // SAFETY: mensajes de control sobre una interfaz válida.
        unsafe {
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0);
        }
        self.drain_output(true)
    }

    /// En un MFT asíncrono hay que esperar a que pida entrada; los eventos de
    /// salida que lleguen entretanto se contabilizan.
    unsafe fn wait_for_input(&mut self) -> Result<()> {
        let Some(events) = &self.events else { return Ok(()) };
        while self.need_input == 0 {
            // SAFETY: GetEvent bloquea hasta el siguiente evento del MFT.
            let event = unsafe { events.GetEvent(MF_EVENT_FLAG_NONE) }.map_err(|e| hr_err("GetEvent", e.code()))?;
            // SAFETY: evento válido.
            match unsafe { event.GetType() }.map(|t| MF_EVENT_TYPE(t as i32))? {
                t if t == METransformNeedInput => self.need_input += 1,
                t if t == METransformHaveOutput => self.have_output += 1,
                _ => {}
            }
        }
        Ok(())
    }

    fn drain_output(&mut self, draining: bool) -> Result<Vec<EncodedFrame>> {
        let mut frames = Vec::new();
        loop {
            if let Some(events) = &self.events {
                // Sin esperar: lo que ya haya llegado.
                loop {
                    // SAFETY: con NO_WAIT devuelve MF_E_NO_EVENTS_AVAILABLE si no hay nada.
                    let Ok(event) = (unsafe { events.GetEvent(MF_EVENT_FLAG_NO_WAIT) }) else { break };
                    // SAFETY: evento válido.
                    match unsafe { event.GetType() }.map(|t| MF_EVENT_TYPE(t as i32)) {
                        Ok(t) if t == METransformNeedInput => self.need_input += 1,
                        Ok(t) if t == METransformHaveOutput => self.have_output += 1,
                        Ok(t) if t == METransformDrainComplete => return Ok(frames),
                        _ => {}
                    }
                }
                if self.have_output == 0 {
                    if draining {
                        // Al vaciar esperamos los eventos hasta el DrainComplete.
                        // SAFETY: bloquea hasta el siguiente evento.
                        let event = unsafe { events.GetEvent(MF_EVENT_FLAG_NONE) }.map_err(|e| hr_err("GetEvent", e.code()))?;
                        // SAFETY: evento válido.
                        match unsafe { event.GetType() }.map(|t| MF_EVENT_TYPE(t as i32)) {
                            Ok(t) if t == METransformHaveOutput => self.have_output += 1,
                            Ok(t) if t == METransformDrainComplete => return Ok(frames),
                            _ => {}
                        }
                        continue;
                    }
                    return Ok(frames);
                }
            }
            match self.process_output()? {
                Some(frame) => {
                    self.have_output = self.have_output.saturating_sub(1);
                    frames.push(frame);
                }
                None => return Ok(frames),
            }
        }
    }

    /// Una llamada a ProcessOutput. `None` cuando el MFT necesita más entrada.
    fn process_output(&mut self) -> Result<Option<EncodedFrame>> {
        // SAFETY: el buffer de salida se crea con el tamaño que pidió el MFT (o lo
        // aporta él); `out` y `status` son locales válidos durante la llamada.
        unsafe {
            let own_sample = if self.provides_samples {
                None
            } else {
                let sample = MFCreateSample().map_err(|e| hr_err("MFCreateSample", e.code()))?;
                let buffer = MFCreateMemoryBuffer(self.output_size).map_err(|e| hr_err("MFCreateMemoryBuffer", e.code()))?;
                sample.AddBuffer(&buffer)?;
                Some(sample)
            };
            let mut out = [MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: self.output_id,
                pSample: std::mem::ManuallyDrop::new(own_sample.clone()),
                dwStatus: 0,
                pEvents: std::mem::ManuallyDrop::new(None),
            }];
            let mut status = 0u32;
            let result = self.transform.ProcessOutput(0, &mut out, &mut status);
            // El MFT puede haber puesto su propio sample (o eventos): se toman para soltarlos.
            let sample = std::mem::ManuallyDrop::take(&mut out[0].pSample);
            let _events = std::mem::ManuallyDrop::take(&mut out[0].pEvents);
            drop(own_sample);
            match result {
                Ok(()) => {}
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    // El tipo de salida cambió (p. ej. el SPS): se vuelve a fijar y se sigue.
                    if let Ok(t) = self.transform.GetOutputAvailableType(self.output_id, 0) {
                        let _ = self.transform.SetOutputType(self.output_id, &t, 0);
                    }
                    return Ok(None);
                }
                Err(e) => return Err(hr_err("ProcessOutput", e.code())),
            }
            let Some(sample) = sample else { return Ok(None) };
            let buffer = sample.ConvertToContiguousBuffer().map_err(|e| hr_err("ConvertToContiguousBuffer", e.code()))?;
            let mut ptr = std::ptr::null_mut();
            let mut len = 0u32;
            buffer.Lock(&mut ptr, None, Some(&mut len)).map_err(|e| hr_err("Lock", e.code()))?;
            let data = std::slice::from_raw_parts(ptr, len as usize).to_vec();
            let _ = buffer.Unlock();
            let pts = sample.GetSampleTime().unwrap_or(0);
            let dts = sample.GetUINT64(&MFSampleExtension_DecodeTimestamp).map(|d| d as i64).unwrap_or(pts);
            let keyframe = sample.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0;
            Ok(Some(EncodedFrame { data, keyframe, pts_100ns: pts, dts_100ns: dts }))
        }
    }
}

impl Drop for H264Encoder {
    fn drop(&mut self) {
        // SAFETY: mensajes de cierre sobre una interfaz válida.
        unsafe {
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
        }
    }
}

fn pack(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | lo as u64
}

fn variant_u32(value: u32) -> VARIANT {
    VARIANT { Anonymous: VARIANT_0 { Anonymous: std::mem::ManuallyDrop::new(VARIANT_0_0 { vt: VT_UI4, wReserved1: 0, wReserved2: 0, wReserved3: 0, Anonymous: VARIANT_0_0_0 { ulVal: value } }) } }
}

fn variant_bool(value: bool) -> VARIANT {
    use windows::Win32::Foundation::{VARIANT_FALSE, VARIANT_TRUE};
    VARIANT {
        Anonymous: VARIANT_0 {
            Anonymous: std::mem::ManuallyDrop::new(VARIANT_0_0 { vt: VT_BOOL, wReserved1: 0, wReserved2: 0, wReserved3: 0, Anonymous: VARIANT_0_0_0 { boolVal: if value { VARIANT_TRUE } else { VARIANT_FALSE } } }),
        },
    }
}

/// Un codificador H.264 de la lista del sistema: primero los de hardware (los
/// ordena MFTEnumEx por mérito), luego el de software si se permite.
fn find_encoder(hardware_only: bool) -> Result<(IMFTransform, String, bool)> {
    let output = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_H264 };
    let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_NV12 };
    let mut tried = Vec::new();
    for (flags, hardware) in [(MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER, true), (MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_ASYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER, false)] {
        if !hardware && hardware_only {
            break;
        }
        for activate in enumerate(MFT_CATEGORY_VIDEO_ENCODER, flags, Some(&input), Some(&output)) {
            let name = activate_name(&activate);
            // SAFETY: ActivateObject crea el MFT; si falla se prueba el siguiente.
            match unsafe { activate.ActivateObject::<IMFTransform>() } {
                Ok(transform) => return Ok((transform, name, hardware)),
                Err(e) => tried.push(format!("{name}: {e}")),
            }
        }
    }
    Err(anyhow!("ningún codificador H.264 disponible{}", if tried.is_empty() { String::new() } else { format!(" ({})", tried.join("; ")) }))
}

pub(crate) fn enumerate(category: GUID, flags: MFT_ENUM_FLAG, input: Option<&MFT_REGISTER_TYPE_INFO>, output: Option<&MFT_REGISTER_TYPE_INFO>) -> Vec<IMFActivate> {
    let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0u32;
    // SAFETY: MFTEnumEx devuelve un array de `count` punteros que hay que liberar con CoTaskMemFree.
    unsafe {
        if MFTEnumEx(category, flags, input.map(|i| i as *const _), output.map(|o| o as *const _), &mut list, &mut count).is_err() || list.is_null() {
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

pub(crate) fn activate_name(activate: &IMFActivate) -> String {
    attribute_string(activate, &MFT_FRIENDLY_NAME_Attribute).unwrap_or_else(|| "MFT".into())
}

pub(crate) fn attribute_string(attributes: &IMFActivate, key: &GUID) -> Option<String> {
    let mut value = PWSTR::null();
    let mut len = 0u32;
    // SAFETY: GetAllocatedString reserva la cadena con CoTaskMemAlloc; se copia y se libera.
    unsafe {
        attributes.GetAllocatedString(key, &mut value, &mut len).ok()?;
        if value.is_null() {
            return None;
        }
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(value.0, len as usize));
        windows::Win32::System::Com::CoTaskMemFree(Some(value.0.cast()));
        Some(text)
    }
}

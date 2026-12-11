//! Dispositivo Direct3D 11 compartido por captura, composición y codificación,
//! texturas BGRA y la conversión BGRA → NV12 en la GPU (D3D11 Video Processor).
//! El vídeo nunca pasa por la CPU: las texturas de captura se componen en el
//! lienzo y el lienzo se entrega al codificador como superficie DXGI.

use crate::com::hr_err;
use anyhow::{Context, Result, anyhow};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Win32::Foundation::{HMODULE, RECT};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::{IDXGIAdapter, IDXGIDevice};
use windows::Win32::System::WinRT::Direct3D11::CreateDirect3D11DeviceFromDXGIDevice;
use windows::core::Interface;

/// El dispositivo D3D11 de la app. Es `Send + Sync`: D3D11 permite usar el
/// dispositivo desde cualquier hilo y el contexto inmediato va protegido con
/// `ID3D11Multithread` (cada llamada toma el candado del dispositivo).
#[derive(Clone)]
pub struct Device {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    adapter: String,
    feature_level: D3D_FEATURE_LEVEL,
}

// SAFETY: las interfaces COM de D3D11 son libres de hilo (free-threaded) y el
// contexto inmediato se usa sólo con la protección multihilo activada.
unsafe impl Send for Device {}
unsafe impl Sync for Device {}

impl Device {
    /// Crea el dispositivo en la GPU predeterminada, con soporte BGRA (lo piden
    /// Direct2D, WebView2 y la captura) y vídeo (conversión de color por hardware).
    pub fn new() -> Result<Self> {
        let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
        let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
        let mut device = None;
        let mut context = None;
        let mut feature_level = D3D_FEATURE_LEVEL::default();
        // SAFETY: todos los out-params apuntan a variables válidas; `levels` vive durante la llamada.
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                flags,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                Some(&mut feature_level),
                Some(&mut context),
            )
        }
        .map_err(|e| hr_err("D3D11CreateDevice", e.code()))?;
        let device = device.ok_or_else(|| anyhow!("D3D11CreateDevice no devolvió dispositivo"))?;
        let context = context.ok_or_else(|| anyhow!("D3D11CreateDevice no devolvió contexto"))?;
        // Protección multihilo: captura, composición y codificación comparten el contexto.
        if let Ok(multithread) = device.cast::<ID3D11Multithread>() {
            // SAFETY: la interfaz pertenece a este dispositivo.
            let _ = unsafe { multithread.SetMultithreadProtected(true) };
        }
        let adapter = adapter_name(&device).unwrap_or_else(|| "GPU".into());
        log::info!("Direct3D 11 en {adapter} (feature level 0x{:x})", feature_level.0);
        Ok(Self { device, context, adapter, feature_level })
    }

    pub fn raw(&self) -> &ID3D11Device {
        &self.device
    }

    pub fn context(&self) -> &ID3D11DeviceContext {
        &self.context
    }

    /// Nombre de la GPU, para los ajustes y los registros.
    pub fn adapter_name(&self) -> &str {
        &self.adapter
    }

    pub fn feature_level(&self) -> u32 {
        self.feature_level.0 as u32
    }

    /// El mismo dispositivo visto desde WinRT (lo necesita Windows.Graphics.Capture).
    pub fn winrt_device(&self) -> Result<IDirect3DDevice> {
        let dxgi: IDXGIDevice = self.device.cast().context("ID3D11Device → IDXGIDevice")?;
        // SAFETY: `dxgi` es un IDXGIDevice válido del dispositivo.
        let inspectable = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }.map_err(|e| hr_err("CreateDirect3D11DeviceFromDXGIDevice", e.code()))?;
        inspectable.cast().context("IInspectable → IDirect3DDevice")
    }

    /// Textura BGRA que se puede usar como destino de dibujo y como fuente de shader.
    pub fn render_target(&self, width: u32, height: u32) -> Result<Texture> {
        self.texture(width, height, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE, D3D11_RESOURCE_MISC_FLAG(0))
    }

    /// Textura NV12 para entregar al codificador (destino del Video Processor).
    pub fn nv12_target(&self, width: u32, height: u32) -> Result<Texture> {
        self.texture(width, height, DXGI_FORMAT_NV12, D3D11_BIND_RENDER_TARGET, D3D11_RESOURCE_MISC_FLAG(0))
    }

    /// Textura BGRA que otros dispositivos (WebView2 en su propio proceso) pueden compartir.
    pub fn shared_texture(&self, width: u32, height: u32) -> Result<Texture> {
        self.texture(width, height, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE, D3D11_RESOURCE_MISC_SHARED)
    }

    /// Textura BGRA inicializada con píxeles de la CPU (imágenes, cámaras sin D3D).
    pub fn texture_from_bgra(&self, width: u32, height: u32, bgra: &[u8], stride: usize) -> Result<Texture> {
        if bgra.len() < stride * height as usize || stride < width as usize * 4 {
            return Err(anyhow!("imagen de {width}×{height} con {} bytes (stride {stride})", bgra.len()));
        }
        let desc = texture_desc(width, height, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_BIND_SHADER_RESOURCE, D3D11_RESOURCE_MISC_FLAG(0));
        let data = D3D11_SUBRESOURCE_DATA { pSysMem: bgra.as_ptr().cast(), SysMemPitch: stride as u32, SysMemSlicePitch: 0 };
        let mut texture = None;
        // SAFETY: `data` apunta a `bgra`, que tiene al menos stride×height bytes (comprobado arriba).
        unsafe { self.device.CreateTexture2D(&desc, Some(&data), Some(&mut texture)) }.map_err(|e| hr_err("CreateTexture2D", e.code()))?;
        Ok(Texture { raw: texture.ok_or_else(|| anyhow!("CreateTexture2D sin textura"))?, width, height, format: DXGI_FORMAT_B8G8R8A8_UNORM })
    }

    /// Sustituye el contenido de una textura BGRA con píxeles de la CPU (cámaras).
    pub fn update_bgra(&self, texture: &Texture, bgra: &[u8], stride: usize) -> Result<()> {
        let (width, height) = texture.size();
        if !texture.is_bgra() || bgra.len() < stride * height as usize || stride < width as usize * 4 {
            return Err(anyhow!("update_bgra: {width}×{height} con {} bytes (stride {stride})", bgra.len()));
        }
        // SAFETY: `bgra` tiene al menos stride×height bytes (comprobado arriba) y la
        // textura es de este dispositivo; el contexto va con protección multihilo.
        unsafe { self.context.UpdateSubresource(&texture.raw, 0, None, bgra.as_ptr().cast(), stride as u32, 0) };
        Ok(())
    }

    fn texture(&self, width: u32, height: u32, format: DXGI_FORMAT, bind: D3D11_BIND_FLAG, misc: D3D11_RESOURCE_MISC_FLAG) -> Result<Texture> {
        if width == 0 || height == 0 || width > 16384 || height > 16384 {
            return Err(anyhow!("tamaño de textura no válido: {width}×{height}"));
        }
        let desc = texture_desc(width, height, format, bind, misc);
        let mut texture = None;
        // SAFETY: `desc` es válida; sin datos iniciales.
        unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut texture)) }.map_err(|e| hr_err("CreateTexture2D", e.code()))?;
        Ok(Texture { raw: texture.ok_or_else(|| anyhow!("CreateTexture2D sin textura"))?, width, height, format })
    }

    /// Copia `src` entera en `dst` (mismo tamaño y formato) en la GPU.
    pub fn copy(&self, dst: &Texture, src: &Texture) {
        // SAFETY: ambas texturas pertenecen a este dispositivo; D3D11 valida tamaño y formato.
        unsafe { self.context.CopyResource(&dst.raw, &src.raw) };
    }

    /// Pinta la textura de un color (RGBA 0..1).
    pub fn clear(&self, target: &Texture, rgba: [f32; 4]) -> Result<()> {
        let view = target.render_target_view(self)?;
        // SAFETY: la vista pertenece a `target`.
        unsafe { self.context.ClearRenderTargetView(&view, &rgba) };
        Ok(())
    }

    /// Lee una textura BGRA a memoria (para miniaturas, tests y la vista previa
    /// cuando no se puede compartir con la interfaz). Es lento: no en el camino del directo.
    pub fn read_bgra(&self, texture: &Texture) -> Result<Vec<u8>> {
        if texture.format != DXGI_FORMAT_B8G8R8A8_UNORM {
            return Err(anyhow!("sólo se leen texturas BGRA"));
        }
        let mut desc = texture_desc(texture.width, texture.height, texture.format, D3D11_BIND_FLAG(0), D3D11_RESOURCE_MISC_FLAG(0));
        desc.Usage = D3D11_USAGE_STAGING;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        let mut staging = None;
        // SAFETY: descripción válida de una textura de staging.
        unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut staging)) }.map_err(|e| hr_err("CreateTexture2D(staging)", e.code()))?;
        let staging = staging.ok_or_else(|| anyhow!("sin textura de staging"))?;
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: copia GPU→staging y mapeo de lectura de un recurso de staging creado
        // para ello; se desmapea antes de salir.
        let bytes = unsafe {
            self.context.CopyResource(&staging, &texture.raw);
            self.context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).map_err(|e| hr_err("Map", e.code()))?;
            let row = texture.width as usize * 4;
            let mut out = vec![0u8; row * texture.height as usize];
            for y in 0..texture.height as usize {
                let src = std::slice::from_raw_parts((mapped.pData as *const u8).add(y * mapped.RowPitch as usize), row);
                out[y * row..(y + 1) * row].copy_from_slice(src);
            }
            self.context.Unmap(&staging, 0);
            out
        };
        Ok(bytes)
    }

    /// Conversor BGRA → NV12 por hardware para un tamaño de salida fijo.
    pub fn nv12_converter(&self, width: u32, height: u32) -> Result<Nv12Converter> {
        Nv12Converter::new(self, (width, height), width, height)
    }

    /// Conversor BGRA → NV12 que además reescala de `input` a `width`×`height`
    /// (las calidades de Twitch Enhanced Broadcasting).
    pub fn nv12_scaler(&self, input: (u32, u32), width: u32, height: u32) -> Result<Nv12Converter> {
        Nv12Converter::new(self, input, width, height)
    }
}

fn texture_desc(width: u32, height: u32, format: DXGI_FORMAT, bind: D3D11_BIND_FLAG, misc: D3D11_RESOURCE_MISC_FLAG) -> D3D11_TEXTURE2D_DESC {
    D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: bind.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: misc.0 as u32,
    }
}

fn adapter_name(device: &ID3D11Device) -> Option<String> {
    let dxgi: IDXGIDevice = device.cast().ok()?;
    // SAFETY: `dxgi` es válido; GetAdapter/GetDesc devuelven por out-param.
    unsafe {
        let adapter: IDXGIAdapter = dxgi.GetAdapter().ok()?;
        let desc = adapter.GetDesc().ok()?;
        Some(crate::com::wide_to_string(&desc.Description))
    }
}

/// Una textura 2D del dispositivo (un solo nivel, sin multimuestreo).
#[derive(Clone)]
pub struct Texture {
    raw: ID3D11Texture2D,
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
}

// SAFETY: ver `Device`.
unsafe impl Send for Texture {}
unsafe impl Sync for Texture {}

impl Texture {
    /// Envuelve una textura que viene de otra API (captura, cámara). Lee su descripción.
    pub fn from_raw(raw: ID3D11Texture2D) -> Self {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: GetDesc escribe en `desc`.
        unsafe { raw.GetDesc(&mut desc) };
        Self { raw, width: desc.Width, height: desc.Height, format: desc.Format }
    }

    pub fn raw(&self) -> &ID3D11Texture2D {
        &self.raw
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn is_bgra(&self) -> bool {
        self.format == DXGI_FORMAT_B8G8R8A8_UNORM
    }

    pub fn is_nv12(&self) -> bool {
        self.format == DXGI_FORMAT_NV12
    }

    pub fn render_target_view(&self, device: &Device) -> Result<ID3D11RenderTargetView> {
        let mut view = None;
        // SAFETY: la textura se creó con BIND_RENDER_TARGET cuando se usa así; si no, D3D11 devuelve error.
        unsafe { device.device.CreateRenderTargetView(&self.raw, None, Some(&mut view)) }.map_err(|e| hr_err("CreateRenderTargetView", e.code()))?;
        view.ok_or_else(|| anyhow!("sin vista de destino"))
    }

    pub fn shader_resource_view(&self, device: &Device) -> Result<ID3D11ShaderResourceView> {
        let mut view = None;
        // SAFETY: ídem con BIND_SHADER_RESOURCE.
        unsafe { device.device.CreateShaderResourceView(&self.raw, None, Some(&mut view)) }.map_err(|e| hr_err("CreateShaderResourceView", e.code()))?;
        view.ok_or_else(|| anyhow!("sin vista de recurso"))
    }

    /// Handle para abrir la textura desde otro dispositivo (sólo las creadas con `shared_texture`).
    pub fn shared_handle(&self) -> Result<isize> {
        use windows::Win32::Graphics::Dxgi::IDXGIResource;
        let resource: IDXGIResource = self.raw.cast().context("ID3D11Texture2D → IDXGIResource")?;
        // SAFETY: GetSharedHandle sólo lee.
        let handle = unsafe { resource.GetSharedHandle() }.map_err(|e| hr_err("GetSharedHandle", e.code()))?;
        Ok(handle.0 as isize)
    }
}

/// Conversión BGRA → NV12 con el Video Processor de D3D11 (la misma ruta por
/// hardware que usa el reproductor de Windows). Reescala si la entrada no mide
/// lo que la salida.
pub struct Nv12Converter {
    video_device: ID3D11VideoDevice,
    video_context: ID3D11VideoContext,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    width: u32,
    height: u32,
}

// SAFETY: ver `Device`; el contexto de vídeo comparte la protección multihilo del inmediato.
unsafe impl Send for Nv12Converter {}
unsafe impl Sync for Nv12Converter {}

impl Nv12Converter {
    fn new(device: &Device, input: (u32, u32), width: u32, height: u32) -> Result<Self> {
        let video_device: ID3D11VideoDevice = device.device.cast().context("la GPU no expone ID3D11VideoDevice")?;
        let video_context: ID3D11VideoContext = device.context.cast().context("ID3D11VideoContext")?;
        let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: DXGI_RATIONAL { Numerator: 60, Denominator: 1 },
            InputWidth: input.0.max(1),
            InputHeight: input.1.max(1),
            OutputFrameRate: DXGI_RATIONAL { Numerator: 60, Denominator: 1 },
            OutputWidth: width,
            OutputHeight: height,
            Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
        };
        // SAFETY: `desc` es válida; los resultados llegan por out-param.
        let (enumerator, processor) = unsafe {
            let enumerator = video_device.CreateVideoProcessorEnumerator(&desc).map_err(|e| hr_err("CreateVideoProcessorEnumerator", e.code()))?;
            let processor = video_device.CreateVideoProcessor(&enumerator, 0).map_err(|e| hr_err("CreateVideoProcessor", e.code()))?;
            (enumerator, processor)
        };
        let this = Self { video_device, video_context, enumerator, processor, width, height };
        // Espacio de color: entrada RGB completa, salida vídeo BT.709 limitado (lo que esperan los codificadores y las plataformas).
        let input_space = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0 };
        let output_space = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0b0000_0000_0000_0000_0000_0000_0000_1000 };
        // SAFETY: el procesador pertenece a este contexto.
        unsafe {
            this.video_context.VideoProcessorSetStreamColorSpace(&this.processor, 0, &input_space);
            this.video_context.VideoProcessorSetOutputColorSpace(&this.processor, &output_space);
        }
        Ok(this)
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Convierte `src` (BGRA) en `dst` (NV12 de `width`×`height`).
    pub fn convert(&self, src: &Texture, dst: &Texture) -> Result<()> {
        if !src.is_bgra() || !dst.is_nv12() || dst.size() != (self.width, self.height) {
            return Err(anyhow!("convert: formatos o tamaño no válidos"));
        }
        let input_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: 0 } },
        };
        let output_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 } },
        };
        // SAFETY: las vistas se crean sobre texturas válidas de este dispositivo y se
        // usan sólo durante esta llamada; `stream` describe una entrada progresiva.
        unsafe {
            let mut input = None;
            self.video_device
                .CreateVideoProcessorInputView(src.raw(), &self.enumerator, &input_desc, Some(&mut input))
                .map_err(|e| hr_err("CreateVideoProcessorInputView", e.code()))?;
            let mut output = None;
            self.video_device
                .CreateVideoProcessorOutputView(dst.raw(), &self.enumerator, &output_desc, Some(&mut output))
                .map_err(|e| hr_err("CreateVideoProcessorOutputView", e.code()))?;
            let (src_w, src_h) = src.size();
            let src_rect = RECT { left: 0, top: 0, right: src_w as i32, bottom: src_h as i32 };
            let dst_rect = RECT { left: 0, top: 0, right: self.width as i32, bottom: self.height as i32 };
            self.video_context.VideoProcessorSetStreamSourceRect(&self.processor, 0, true, Some(&src_rect));
            self.video_context.VideoProcessorSetStreamDestRect(&self.processor, 0, true, Some(&dst_rect));
            let stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                OutputIndex: 0,
                InputFrameOrField: 0,
                PastFrames: 0,
                FutureFrames: 0,
                ppPastSurfaces: std::ptr::null_mut(),
                pInputSurface: std::mem::ManuallyDrop::new(input.clone()),
                ppFutureSurfaces: std::ptr::null_mut(),
                ppPastSurfacesRight: std::ptr::null_mut(),
                pInputSurfaceRight: std::mem::ManuallyDrop::new(None),
                ppFutureSurfacesRight: std::ptr::null_mut(),
            };
            let output = output.ok_or_else(|| anyhow!("sin vista de salida"))?;
            let result = self.video_context.VideoProcessorBlt(&self.processor, &output, 0, &[stream]);
            // `stream` guarda una copia manual de la vista de entrada: se suelta aquí.
            drop(input);
            result.map_err(|e| hr_err("VideoProcessorBlt", e.code()))?;
        }
        Ok(())
    }
}

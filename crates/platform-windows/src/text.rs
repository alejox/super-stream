//! Tarjetas con texto para las fuentes que se dibujan en la CPU (texto, cuenta
//! atrás, chat, alertas): rectángulos redondeados, imágenes y líneas de texto
//! con Direct2D y DirectWrite sobre un mapa de bits de WIC. El resultado es BGRA
//! premultiplicado, el formato que mezcla el compositor.
//!
//! Es el equivalente de las tarjetas de Core Graphics y Core Text de macOS: la
//! app coloca cada pieza (en píxeles, con el origen arriba a la izquierda) y
//! aquí sólo se mide y se pinta. Los emojis salen en color con la fuente de
//! emojis del sistema.
//!
//! Las fábricas son por hilo: se puede medir y pintar desde cualquiera.

use crate::com::hr_err;
use anyhow::{Result, anyhow};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;
use windows::Win32::Graphics::Direct2D::Common::{D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT};
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Imaging::{CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory, WICBitmapCacheOnLoad};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows::core::{BOOL, HSTRING};
use windows_numerics::{Matrix3x2, Vector2};

/// Mayor lado de una tarjeta.
const MAX_SIDE: u32 = 8192;

/// Familia de letra. Windows no trae una redondeada: esa usa la del sistema
/// más reciente que haya.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Family {
    System,
    Mono,
    Rounded,
    Serif,
}

impl Family {
    /// Nombres por orden de preferencia; se usa el primero instalado.
    fn candidates(self) -> &'static [&'static str] {
        match self {
            Family::System => &["Segoe UI"],
            Family::Mono => &["Cascadia Mono", "Consolas", "Courier New"],
            Family::Rounded => &["Segoe UI Variable Display", "Segoe UI"],
            Family::Serif => &["Georgia", "Cambria", "Times New Roman"],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Font {
    pub family: Family,
    /// Tamaño en píxeles.
    pub size: f32,
    /// 100 (fina) … 900 (negra); 400 normal, 700 negrita.
    pub weight: u16,
    /// Cifras de ancho fijo (cuentas atrás, espectadores).
    pub tabular: bool,
}

impl Font {
    pub fn new(family: Family, size: f32, weight: u16) -> Self {
        Self { family, size, weight, tabular: false }
    }
}

/// Imagen BGRA premultiplicada, sin relleno entre filas.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bitmap {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// Un rectángulo: x, y, ancho, alto.
pub type Rect = [f32; 4];

pub enum Op {
    /// Rectángulo redondeado de un color (con `stroke` > 0, sólo su borde).
    Fill { rect: Rect, rgb: u32, alpha: f32, radius: f32, stroke: f32 },
    /// Sombra difusa de un rectángulo redondeado (va antes que él).
    Shadow { rect: Rect, radius: f32, blur: f32, alpha: f32 },
    /// Imagen estirada a `rect`, recortada con esquinas de `radius`.
    Image { image: Arc<Bitmap>, rect: Rect, radius: f32 },
    /// Una línea de texto con su caja empezando en `at` (arriba a la izquierda).
    /// `shadow` > 0: sombra oscura alrededor, para leerse sobre cualquier fondo.
    Text { text: String, font: Font, rgb: u32, at: (f32, f32), shadow: f32 },
}

/// Lo que se pinta, en orden, sobre un fondo transparente.
pub struct Card {
    pub width: u32,
    pub height: u32,
    pub ops: Vec<Op>,
}

struct Factories {
    d2d: ID2D1Factory,
    dwrite: IDWriteFactory,
    /// Sólo para pintar: medir no necesita COM (así medir en el hilo de la
    /// interfaz no toca su apartamento).
    wic: Option<IWICImagingFactory>,
    fonts: Option<IDWriteFontCollection>,
    families: HashMap<Family, HSTRING>,
    formats: HashMap<(Family, u16, u32), IDWriteTextFormat>,
}

thread_local! {
    static FACTORIES: RefCell<Option<Factories>> = const { RefCell::new(None) };
}

fn with<T>(work: impl FnOnce(&mut Factories) -> Result<T>) -> Result<T> {
    FACTORIES.with(|cell| {
        let mut cell = cell.borrow_mut();
        if cell.is_none() {
            *cell = Some(Factories::new()?);
        }
        work(cell.as_mut().expect("creadas arriba"))
    })
}

impl Factories {
    fn new() -> Result<Self> {
        // SAFETY: fábricas sin estado compartido; los argumentos son constantes.
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).map_err(|e| hr_err("D2D1CreateFactory", e.code()))?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).map_err(|e| hr_err("DWriteCreateFactory", e.code()))?;
            let mut fonts = None;
            let _ = dwrite.GetSystemFontCollection(&mut fonts, false);
            Ok(Self { d2d, dwrite, wic: None, fonts, families: HashMap::new(), formats: HashMap::new() })
        }
    }

    fn wic(&mut self) -> Result<IWICImagingFactory> {
        if let Some(wic) = &self.wic {
            return Ok(wic.clone());
        }
        // WIC necesita COM. Si el hilo ya lo tiene en otro apartamento esto
        // falla sin más y se usa el suyo; si no, se queda lo que dure el hilo.
        // SAFETY: sin requisitos más allá de llamarse desde el hilo en cuestión.
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        // SAFETY: CLSID constante; sin agregación.
        let wic: IWICImagingFactory =
            unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }.map_err(|e| hr_err("WICImagingFactory", e.code()))?;
        self.wic = Some(wic.clone());
        Ok(wic)
    }

    /// El primer nombre de la familia que esté instalado.
    fn family(&mut self, family: Family) -> HSTRING {
        if let Some(name) = self.families.get(&family) {
            return name.clone();
        }
        let candidates = family.candidates();
        let installed = |name: &str| {
            let Some(fonts) = &self.fonts else { return false };
            let (mut index, mut exists) = (0u32, BOOL(0));
            // SAFETY: colección viva; los punteros de salida son variables locales.
            unsafe { fonts.FindFamilyName(&HSTRING::from(name), &mut index, &mut exists) }.is_ok() && exists.as_bool()
        };
        let name = HSTRING::from(*candidates.iter().find(|name| installed(name)).unwrap_or(&candidates[candidates.len() - 1]));
        self.families.insert(family, name.clone());
        name
    }

    fn format(&mut self, font: &Font) -> Result<IDWriteTextFormat> {
        let size = font.size.clamp(1.0, 4000.0);
        let key = (font.family, font.weight, size.to_bits());
        if let Some(format) = self.formats.get(&key) {
            return Ok(format.clone());
        }
        let family = self.family(font.family);
        let weight = DWRITE_FONT_WEIGHT(i32::from(font.weight.clamp(100, 950)));
        // SAFETY: cadenas vivas durante la llamada; el resto son valores simples.
        let format = unsafe {
            let format = self
                .dwrite
                .CreateTextFormat(&family, None, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, &HSTRING::from("es-es"))
                .map_err(|e| hr_err("CreateTextFormat", e.code()))?;
            let _ = format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            format
        };
        if self.formats.len() > 64 {
            self.formats.clear();
        }
        self.formats.insert(key, format.clone());
        Ok(format)
    }

    /// `text` en una línea, ya maquetado.
    fn layout(&mut self, text: &str, font: &Font) -> Result<IDWriteTextLayout> {
        let format = self.format(font)?;
        let wide: Vec<u16> = text.encode_utf16().collect();
        // SAFETY: `wide` y el formato viven durante la llamada.
        unsafe {
            let layout = self.dwrite.CreateTextLayout(&wide, &format, 100_000.0, 100_000.0).map_err(|e| hr_err("CreateTextLayout", e.code()))?;
            if font.tabular
                && let Ok(typography) = self.dwrite.CreateTypography()
            {
                let _ = typography.AddFontFeature(DWRITE_FONT_FEATURE { nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES, parameter: 1 });
                let _ = layout.SetTypography(&typography, DWRITE_TEXT_RANGE { startPosition: 0, length: wide.len() as u32 });
            }
            Ok(layout)
        }
    }
}

fn size_of(layout: &IDWriteTextLayout) -> Result<(f32, f32)> {
    let mut metrics = DWRITE_TEXT_METRICS::default();
    // SAFETY: maqueta viva; `metrics` es una variable local.
    unsafe { layout.GetMetrics(&mut metrics) }.map_err(|e| hr_err("GetMetrics", e.code()))?;
    Ok((metrics.widthIncludingTrailingWhitespace, metrics.height))
}

/// Ancho y alto de la caja de `text` en una línea.
pub fn measure(text: &str, font: &Font) -> (f32, f32) {
    if text.is_empty() {
        return (0.0, 0.0);
    }
    with(|f| size_of(&f.layout(text, font)?)).unwrap_or_else(|e| {
        log::warn!("Medir texto: {e:#}");
        (text.chars().count() as f32 * font.size * 0.55, font.size * 1.3)
    })
}

fn color(rgb: u32, alpha: f32) -> D2D1_COLOR_F {
    let channel = |shift: u32| ((rgb >> shift) & 0xFF) as f32 / 255.0;
    D2D1_COLOR_F { r: channel(16), g: channel(8), b: channel(0), a: alpha.clamp(0.0, 1.0) }
}

fn rounded(rect: Rect, radius: f32) -> D2D1_ROUNDED_RECT {
    let [x, y, w, h] = rect;
    let radius = radius.clamp(0.0, w.min(h).max(0.0) / 2.0);
    D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h }, radiusX: radius, radiusY: radius }
}

/// Pinta `card` y devuelve sus píxeles.
pub fn render(card: &Card) -> Result<Bitmap> {
    let (width, height) = (card.width, card.height);
    if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
        return Err(anyhow!("tarjeta de {width}×{height}"));
    }
    with(|f| {
        // SAFETY: todo lo que se crea aquí vive hasta el final del bloque y sólo
        // lo usa este hilo; los punteros son a variables locales.
        unsafe {
            let bitmap = f
                .wic()?
                .CreateBitmap(width, height, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)
                .map_err(|e| hr_err("IWICImagingFactory::CreateBitmap", e.code()))?;
            let properties = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            };
            let target = f.d2d.CreateWicBitmapRenderTarget(&bitmap, &properties).map_err(|e| hr_err("CreateWicBitmapRenderTarget", e.code()))?;
            // Sin ClearType: el fondo es transparente.
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            target.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            target.BeginDraw();
            target.Clear(Some(&D2D1_COLOR_F::default()));
            for op in &card.ops {
                if let Err(e) = paint(f, &target, op) {
                    log::warn!("Tarjeta: {e:#}");
                }
            }
            target.EndDraw(None, None).map_err(|e| hr_err("EndDraw", e.code()))?;
            let stride = width * 4;
            let mut bgra = vec![0u8; (stride * height) as usize];
            bitmap.CopyPixels(std::ptr::null(), stride, &mut bgra).map_err(|e| hr_err("CopyPixels", e.code()))?;
            Ok(Bitmap { width, height, bgra })
        }
    })
}

/// SAFETY: `target` está entre BeginDraw y EndDraw en este hilo.
unsafe fn paint(f: &mut Factories, target: &ID2D1RenderTarget, op: &Op) -> Result<()> {
    let brush = |rgb: u32, alpha: f32| {
        // SAFETY: lo garantiza quien llama.
        unsafe { target.CreateSolidColorBrush(&color(rgb, alpha), None) }.map_err(|e| hr_err("CreateSolidColorBrush", e.code()))
    };
    match op {
        Op::Fill { rect, rgb, alpha, radius, stroke } => {
            let brush = brush(*rgb, *alpha)?;
            let shape = rounded(*rect, *radius);
            // SAFETY: ídem.
            unsafe {
                if *stroke > 0.0 {
                    target.DrawRoundedRectangle(&shape, &brush, *stroke, None);
                } else {
                    target.FillRoundedRectangle(&shape, &brush);
                }
            }
        }
        Op::Shadow { rect, radius, blur, alpha } => {
            // Capas cada vez más anchas y casi transparentes: en el centro suman
            // `alpha` y hacia fuera se desvanecen, como un desenfoque.
            const STEPS: usize = 10;
            let each = 1.0 - (1.0 - alpha.clamp(0.0, 0.99)).powf(1.0 / STEPS as f32);
            let brush = brush(0, each)?;
            for step in 0..STEPS {
                let grow = blur * (step as f32 + 0.5) / STEPS as f32 - blur * 0.5;
                let [x, y, w, h] = *rect;
                let shape = rounded([x - grow, y - grow, w + grow * 2.0, h + grow * 2.0], radius + grow.max(0.0));
                // SAFETY: ídem.
                unsafe { target.FillRoundedRectangle(&shape, &brush) };
            }
        }
        Op::Image { image, rect, radius } => {
            if image.width == 0 || image.height == 0 || image.bgra.len() < (image.width * image.height * 4) as usize {
                return Ok(());
            }
            let properties = D2D1_BITMAP_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: 96.0,
                dpiY: 96.0,
            };
            // SAFETY: ídem; `image.bgra` tiene `width * height * 4` bytes.
            unsafe {
                let bitmap = target
                    .CreateBitmap(D2D_SIZE_U { width: image.width, height: image.height }, Some(image.bgra.as_ptr().cast()), image.width * 4, &properties)
                    .map_err(|e| hr_err("ID2D1RenderTarget::CreateBitmap", e.code()))?;
                let brush_properties = D2D1_BITMAP_BRUSH_PROPERTIES {
                    extendModeX: D2D1_EXTEND_MODE_CLAMP,
                    extendModeY: D2D1_EXTEND_MODE_CLAMP,
                    interpolationMode: D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                };
                let brush = target.CreateBitmapBrush(&bitmap, Some(&brush_properties), None).map_err(|e| hr_err("CreateBitmapBrush", e.code()))?;
                let [x, y, w, h] = *rect;
                let transform = Matrix3x2 { M11: w / image.width as f32, M12: 0.0, M21: 0.0, M22: h / image.height as f32, M31: x, M32: y };
                brush.SetTransform(&transform);
                target.FillRoundedRectangle(&rounded(*rect, *radius), &brush);
            }
        }
        Op::Text { text, font, rgb, at, shadow } => {
            if text.is_empty() {
                return Ok(());
            }
            let layout = f.layout(text, font)?;
            // SAFETY: ídem.
            unsafe {
                if *shadow > 0.0 {
                    // La misma línea en negro alrededor, en dos anillos: una sombra suave.
                    let dark = brush(0, 0.16)?;
                    let drop = shadow * 0.25;
                    for ring in [0.4f32, 0.85] {
                        for step in 0..8 {
                            let angle = step as f32 * std::f32::consts::FRAC_PI_4;
                            let (dx, dy) = (angle.cos() * shadow * ring, angle.sin() * shadow * ring);
                            let origin = Vector2 { X: at.0 + dx, Y: at.1 + dy + drop };
                            target.DrawTextLayout(origin, &layout, &dark, D2D1_DRAW_TEXT_OPTIONS_NONE);
                        }
                    }
                }
                let ink = brush(*rgb, 1.0)?;
                target.DrawTextLayout(Vector2 { X: at.0, Y: at.1 }, &layout, &ink, D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT);
            }
        }
    }
    Ok(())
}

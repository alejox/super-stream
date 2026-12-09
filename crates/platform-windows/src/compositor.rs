//! Compositor de capas en la GPU: dibuja texturas BGRA (capturas, cámara,
//! imágenes, navegador) sobre un lienzo con posición, escala, recorte, opacidad
//! y volteo, en el orden de la escena. Un solo quad por capa, mezcla alfa
//! premultiplicada y muestreo lineal: lo mismo que hace Metal en macOS.

use crate::com::hr_err;
use crate::gpu::{Device, Texture};
use anyhow::{Context, Result, anyhow};
use windows::Win32::Graphics::Direct3D::Fxc::{D3DCOMPILE_OPTIMIZATION_LEVEL3, D3DCompile};
use windows::Win32::Graphics::Direct3D::{D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP, ID3DBlob};
use windows::Win32::Graphics::Direct3D11::*;
use windows::core::{PCSTR, s};

/// Dónde y cómo se pinta una capa. Coordenadas en píxeles del lienzo.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layer {
    /// Rectángulo de destino en el lienzo (x, y, ancho, alto).
    pub dst: [f32; 4],
    /// Recorte de la fuente, en fracciones 0..1 (izq, arriba, ancho, alto).
    pub crop: [f32; 4],
    pub opacity: f32,
    pub flip_h: bool,
    pub flip_v: bool,
    /// Giro en grados, alrededor del centro del rectángulo de destino.
    pub rotation_deg: f32,
}

impl Layer {
    /// Capa a tamaño completo, sin recorte ni transformación.
    pub fn full(width: u32, height: u32) -> Self {
        Self { dst: [0.0, 0.0, width as f32, height as f32], crop: [0.0, 0.0, 1.0, 1.0], opacity: 1.0, flip_h: false, flip_v: false, rotation_deg: 0.0 }
    }

    /// Encaja `(w, h)` dentro del lienzo manteniendo la proporción, centrado.
    pub fn fit(src_w: u32, src_h: u32, canvas_w: u32, canvas_h: u32) -> Self {
        let (sw, sh, cw, ch) = (src_w as f32, src_h as f32, canvas_w as f32, canvas_h as f32);
        let scale = (cw / sw).min(ch / sh);
        let (w, h) = (sw * scale, ch.min(sh * scale));
        Self { dst: [(cw - w) / 2.0, (ch - h) / 2.0, w, h], ..Self::full(canvas_w, canvas_h) }
    }
}

const SHADER: &str = r#"
cbuffer Quad : register(b0) {
    float4 rect;      // x, y, w, h en coordenadas de clip (-1..1)
    float4 uv;        // u0, v0, du, dv
    float4 params;    // opacidad, cos, sin, 0
    float4 center;    // centro del quad en clip, aspecto del lienzo
};
Texture2D tex : register(t0);
SamplerState smp : register(s0);

struct VSOut { float4 pos : SV_POSITION; float2 uv : TEXCOORD0; };

VSOut vs_main(uint id : SV_VertexID) {
    float2 corner = float2(id & 1, id >> 1);          // (0,0) (1,0) (0,1) (1,1)
    float2 p = rect.xy + corner * rect.zw;
    // El giro se hace en píxeles (aspecto) para que no se deforme.
    float2 d = (p - center.xy) * float2(center.z, 1.0);
    float2 r = float2(d.x * params.y - d.y * params.z, d.x * params.z + d.y * params.y);
    p = center.xy + r / float2(center.z, 1.0);
    VSOut o;
    o.pos = float4(p, 0.0, 1.0);
    o.uv = uv.xy + corner * uv.zw;
    return o;
}

float4 ps_main(VSOut i) : SV_TARGET {
    float4 c = tex.Sample(smp, i.uv);
    return c * params.x;   // la mezcla es premultiplicada: opacidad sobre color y alfa
}
"#;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Constants {
    rect: [f32; 4],
    uv: [f32; 4],
    params: [f32; 4],
    center: [f32; 4],
}

/// Compositor para un dispositivo. Reutilizable entre frames y lienzos.
pub struct Compositor {
    device: Device,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    constants: ID3D11Buffer,
    sampler: ID3D11SamplerState,
    blend: ID3D11BlendState,
    rasterizer: ID3D11RasterizerState,
}

// SAFETY: interfaces D3D11, libres de hilo; el contexto va protegido por `Device`.
unsafe impl Send for Compositor {}
unsafe impl Sync for Compositor {}

impl Compositor {
    pub fn new(device: &Device) -> Result<Self> {
        let vs_blob = compile(SHADER, s!("vs_main"), s!("vs_5_0")).context("vertex shader")?;
        let ps_blob = compile(SHADER, s!("ps_main"), s!("ps_5_0")).context("pixel shader")?;
        let raw = device.raw();
        let mut vs = None;
        let mut ps = None;
        // SAFETY: los blobs son bytecode válido recién compilado; out-params válidos.
        unsafe {
            raw.CreateVertexShader(blob_bytes(&vs_blob), None, Some(&mut vs)).map_err(|e| hr_err("CreateVertexShader", e.code()))?;
            raw.CreatePixelShader(blob_bytes(&ps_blob), None, Some(&mut ps)).map_err(|e| hr_err("CreatePixelShader", e.code()))?;
        }
        let vs = vs.ok_or_else(|| anyhow!("sin vertex shader"))?;
        let ps = ps.ok_or_else(|| anyhow!("sin pixel shader"))?;

        let cb_desc = D3D11_BUFFER_DESC {
            ByteWidth: size_of::<Constants>() as u32,
            Usage: D3D11_USAGE_DYNAMIC,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
            ..Default::default()
        };
        let sampler_desc = D3D11_SAMPLER_DESC {
            Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            MaxLOD: f32::MAX,
            ..Default::default()
        };
        let mut blend_desc = D3D11_BLEND_DESC::default();
        blend_desc.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
            BlendEnable: true.into(),
            SrcBlend: D3D11_BLEND_ONE,
            DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOp: D3D11_BLEND_OP_ADD,
            SrcBlendAlpha: D3D11_BLEND_ONE,
            DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOpAlpha: D3D11_BLEND_OP_ADD,
            RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
        };
        let raster_desc = D3D11_RASTERIZER_DESC {
            FillMode: D3D11_FILL_SOLID,
            CullMode: D3D11_CULL_NONE,
            ScissorEnable: true.into(),
            DepthClipEnable: true.into(),
            ..Default::default()
        };
        let mut constants = None;
        let mut sampler = None;
        let mut blend = None;
        let mut rasterizer = None;
        // SAFETY: descripciones válidas; out-params válidos.
        unsafe {
            raw.CreateBuffer(&cb_desc, None, Some(&mut constants)).map_err(|e| hr_err("CreateBuffer(cb)", e.code()))?;
            raw.CreateSamplerState(&sampler_desc, Some(&mut sampler)).map_err(|e| hr_err("CreateSamplerState", e.code()))?;
            raw.CreateBlendState(&blend_desc, Some(&mut blend)).map_err(|e| hr_err("CreateBlendState", e.code()))?;
            raw.CreateRasterizerState(&raster_desc, Some(&mut rasterizer)).map_err(|e| hr_err("CreateRasterizerState", e.code()))?;
        }
        Ok(Self {
            device: device.clone(),
            vs,
            ps,
            constants: constants.ok_or_else(|| anyhow!("sin constant buffer"))?,
            sampler: sampler.ok_or_else(|| anyhow!("sin sampler"))?,
            blend: blend.ok_or_else(|| anyhow!("sin blend state"))?,
            rasterizer: rasterizer.ok_or_else(|| anyhow!("sin rasterizer"))?,
        })
    }

    /// Pinta `layers` (de abajo arriba) sobre `canvas`, que antes se limpia con
    /// `background` (RGBA lineal, premultiplicado). Cada capa trae su textura.
    pub fn compose(&self, canvas: &Texture, background: [f32; 4], layers: &[(&Texture, Layer)]) -> Result<()> {
        if !canvas.is_bgra() {
            return Err(anyhow!("el lienzo debe ser BGRA"));
        }
        let (cw, ch) = canvas.size();
        let rtv = canvas.render_target_view(&self.device)?;
        let ctx = self.device.context();
        let viewport = D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: cw as f32, Height: ch as f32, MinDepth: 0.0, MaxDepth: 1.0 };
        let scissor = windows::Win32::Foundation::RECT { left: 0, top: 0, right: cw as i32, bottom: ch as i32 };
        // SAFETY: la vista pertenece a `canvas`; los estados son de este dispositivo;
        // las operaciones del contexto van bajo la protección multihilo de `Device`.
        unsafe {
            ctx.ClearRenderTargetView(&rtv, &background);
            ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
            ctx.RSSetViewports(Some(&[viewport]));
            ctx.RSSetScissorRects(Some(&[scissor]));
            ctx.RSSetState(&self.rasterizer);
            ctx.OMSetBlendState(&self.blend, None, u32::MAX);
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            ctx.IASetInputLayout(None);
            ctx.VSSetShader(&self.vs, None);
            ctx.PSSetShader(&self.ps, None);
            ctx.VSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
            ctx.PSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
            ctx.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
        }
        for (texture, layer) in layers {
            if layer.opacity <= 0.0 || layer.dst[2] <= 0.0 || layer.dst[3] <= 0.0 {
                continue;
            }
            let srv = texture.shader_resource_view(&self.device)?;
            let constants = constants_for(layer, cw as f32, ch as f32);
            self.upload(&constants)?;
            // SAFETY: la SRV pertenece a `texture`, que vive durante la llamada.
            unsafe {
                ctx.PSSetShaderResources(0, Some(&[Some(srv)]));
                ctx.Draw(4, 0);
                ctx.PSSetShaderResources(0, Some(&[None]));
            }
        }
        // SAFETY: desvincula el lienzo para que el codificador pueda leerlo.
        unsafe { ctx.OMSetRenderTargets(None, None) };
        Ok(())
    }

    fn upload(&self, constants: &Constants) -> Result<()> {
        let ctx = self.device.context();
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: buffer dinámico creado para escritura; se copia exactamente su tamaño y se desmapea.
        unsafe {
            ctx.Map(&self.constants, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped)).map_err(|e| hr_err("Map(cb)", e.code()))?;
            std::ptr::copy_nonoverlapping(constants as *const Constants as *const u8, mapped.pData as *mut u8, size_of::<Constants>());
            ctx.Unmap(&self.constants, 0);
        }
        Ok(())
    }
}

/// Constantes del quad: de píxeles del lienzo a coordenadas de clip.
fn constants_for(layer: &Layer, cw: f32, ch: f32) -> Constants {
    let [x, y, w, h] = layer.dst;
    let to_clip_x = |px: f32| px / cw * 2.0 - 1.0;
    let to_clip_y = |py: f32| 1.0 - py / ch * 2.0;
    // El quad va de (x, y) arriba-izquierda a (x+w, y+h) abajo-derecha: en clip la
    // altura es negativa (y crece hacia abajo en píxeles).
    let rect = [to_clip_x(x), to_clip_y(y), w / cw * 2.0, -(h / ch * 2.0)];
    let [cu, cv, cdu, cdv] = layer.crop;
    let mut uv = [cu, cv, cdu, cdv];
    if layer.flip_h {
        uv = [cu + cdu, cv, -cdu, cdv];
    }
    if layer.flip_v {
        uv = [uv[0], cv + cdv, uv[2], -cdv];
    }
    let (sin, cos) = layer.rotation_deg.to_radians().sin_cos();
    let center = [to_clip_x(x + w / 2.0), to_clip_y(y + h / 2.0), cw / ch, 0.0];
    Constants { rect, uv, params: [layer.opacity.clamp(0.0, 1.0), cos, sin, 0.0], center }
}

fn compile(source: &str, entry: PCSTR, target: PCSTR) -> Result<ID3DBlob> {
    let mut code = None;
    let mut errors = None;
    // SAFETY: el código fuente es un slice válido durante la llamada; out-params válidos.
    let result = unsafe {
        D3DCompile(
            source.as_ptr() as *const _,
            source.len(),
            None,
            None,
            None,
            entry,
            target,
            D3DCOMPILE_OPTIMIZATION_LEVEL3,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    if let Err(e) = result {
        let message = errors.map(|b| String::from_utf8_lossy(blob_bytes(&b)).trim().to_string()).unwrap_or_default();
        return Err(anyhow!("D3DCompile: {} {message}", hr_err("D3DCompile", e.code())));
    }
    code.ok_or_else(|| anyhow!("D3DCompile no devolvió bytecode"))
}

fn blob_bytes(blob: &ID3DBlob) -> &[u8] {
    // SAFETY: el blob es dueño del búfer durante toda su vida y los tamaños los da él.
    unsafe { std::slice::from_raw_parts(blob.GetBufferPointer() as *const u8, blob.GetBufferSize()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_layer_covers_clip_space() {
        let c = constants_for(&Layer::full(1920, 1080), 1920.0, 1080.0);
        assert_eq!(c.rect, [-1.0, 1.0, 2.0, -2.0]);
        assert_eq!(c.uv, [0.0, 0.0, 1.0, 1.0]);
        assert_eq!(c.params[0], 1.0);
    }

    #[test]
    fn fit_keeps_aspect_and_centers() {
        let l = Layer::fit(1280, 720, 1080, 1920);
        assert_eq!(l.dst, [0.0, (1920.0 - 607.5) / 2.0, 1080.0, 607.5]);
    }

    #[test]
    fn flips_invert_uv_extent() {
        let mut l = Layer::full(10, 10);
        l.flip_h = true;
        l.crop = [0.25, 0.0, 0.5, 1.0];
        let c = constants_for(&l, 10.0, 10.0);
        assert_eq!(c.uv, [0.75, 0.0, -0.5, 1.0]);
    }
}

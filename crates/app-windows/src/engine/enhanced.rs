//! Twitch Enhanced Broadcasting en Windows: lo común (la petición, el plan y
//! el intercalado) está en el núcleo; aquí, lo que se cuenta a Twitch de este
//! equipo y qué codificadores se pueden cumplir (H.264 de Media Foundation).

use anyhow::Result;
use serde_json::json;
use superstream_core::twitch::enhanced::{self as common, CanvasInfo, Client, Plan};

/// Pide la configuración a Twitch (bloquea: llamar fuera del hilo de vídeo).
pub fn request(key: &str, canvases: &[CanvasInfo]) -> Result<Plan> {
    let client = Client {
        // El codificador de Windows sólo hace H.264 (como OBS sin HEVC/AV1 por hardware).
        supported_codecs: &["h264"],
        capabilities: capabilities(&platform::system::info()),
        encoder_kind: common::windows_encoder_kind,
    };
    common::request(key, canvases, &client)
}

fn capabilities(info: &platform::system::SystemInfo) -> serde_json::Value {
    json!({
        "cpu": {
            "physical_cores": info.physical_cores,
            "logical_cores": info.logical_cores,
            "speed": null,
            "name": info.cpu_name,
        },
        "memory": { "total": info.memory_total, "free": info.memory_free },
        "gaming_features": null,
        "system": {
            "version": format!("{}.{}", info.os_major, info.os_minor),
            "name": "Windows",
            "build": info.os_build,
            "release": info.os_release,
            "revision": info.os_revision.to_string(),
            "bits": 64,
            "arm": cfg!(target_arch = "aarch64"),
            "armEmulation": false,
        },
        "gpu": info.gpus.iter().map(|g| json!({
            "model": g.model,
            "vendor_id": g.vendor_id,
            "device_id": g.device_id,
            "dedicated_video_memory": g.dedicated_video_memory,
            "shared_system_memory": g.shared_system_memory,
            "driver_version": g.driver_version,
        })).collect::<Vec<_>>(),
    })
}

//! Twitch Enhanced Broadcasting en macOS: lo común está en el núcleo; aquí,
//! lo que se cuenta a Twitch de este Mac (CPU, memoria, sistema, GPU).

use serde_json::json;
#[cfg(test)]
pub use superstream_core::twitch::enhanced::CONFIG_URL;
pub use superstream_core::twitch::enhanced::{CanvasInfo, EnhancedState, Interleaver, Plan, TrackPlan};
use superstream_core::twitch::enhanced::{self as common, Client};

/// Pide la configuración a Twitch (bloquea: llamar fuera del hilo de la UI).
pub fn request(key: &str, canvases: &[CanvasInfo]) -> anyhow::Result<Plan> {
    common::request(key, canvases, &client())
}

fn client() -> Client {
    Client {
        supported_codecs: &["h264", "h265"],
        capabilities: capabilities(),
        encoder_kind: common::apple_encoder_kind,
    }
}

fn capabilities() -> serde_json::Value {
    let cpu = sysctl_string("machdep.cpu.brand_string").unwrap_or_else(|| "Apple Silicon".into());
    let total = sysctl_u64("hw.memsize").unwrap_or(0);
    let free = sysctl_u64("vm.page_free_count").unwrap_or(0).saturating_mul(sysctl_u64("hw.pagesize").unwrap_or(16384));
    let (os_version_string, release) = objc2::rc::autoreleasepool(|_| {
        let info = objc2_foundation::NSProcessInfo::processInfo();
        let version = info.operatingSystemVersion();
        let release = match version.majorVersion {
            14 => "Sonoma",
            15 => "Sequoia",
            26 => "Tahoe",
            _ => "unknown",
        };
        (info.operatingSystemVersionString().to_string(), release)
    });
    json!({
        "cpu": {
            "physical_cores": sysctl_u64("hw.physicalcpu").unwrap_or(1),
            "logical_cores": sysctl_u64("hw.logicalcpu").unwrap_or(1),
            "speed": null,
            "name": cpu,
        },
        "memory": { "total": total, "free": free },
        "gaming_features": null,
        "system": {
            "version": os_version_string,
            "name": "macOS",
            "build": 0,
            "release": release,
            "revision": "",
            "bits": 64,
            "arm": cfg!(target_arch = "aarch64"),
            "armEmulation": false,
        },
        // Apple Silicon: la GPU es la del SoC (vendor_id 0x106b es Apple).
        "gpu": [{
            "model": cpu,
            "vendor_id": 0x106b,
            "device_id": 0,
            "dedicated_video_memory": 0,
            "shared_system_memory": 0,
            "driver_version": null,
        }],
    })
}

fn sysctl_string(name: &str) -> Option<String> {
    platform::process::sysctl_string(name)
}

fn sysctl_u64(name: &str) -> Option<u64> {
    platform::process::sysctl_u64(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use superstream_core::config::Canvas;

    #[test]
    fn el_cuerpo_lleva_los_lienzos() {
        let canvases = [
            CanvasInfo { canvas: Canvas::Main, width: 1920, height: 1080, fps: 60 },
            CanvasInfo { canvas: Canvas::Vertical, width: 1080, height: 1920, fps: 60 },
        ];
        let body = common::post_body("k", &canvases, &client());
        assert_eq!(body["client"]["supported_codecs"][1], "h265");
        assert_eq!(body["preferences"]["canvases"][1]["height"], 1920);
        assert!(body["capabilities"]["memory"]["total"].as_u64().unwrap() > 0);
    }
}

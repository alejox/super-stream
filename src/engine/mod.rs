pub use superstream_core::{flv, output, recorder, rtmp};

pub mod audio;
pub mod browser;
pub mod capture;
pub mod compositor;
pub mod core;
pub mod devices;
pub mod enhanced;
pub mod gpu;
pub mod media;
pub mod segment;
pub mod speech;
pub mod sys;
pub mod video_encoder;
pub mod voice;

pub use self::core::{DestStats, Engine, FrameHealth, MAX_SOURCE_METERS, Stats};
pub use self::output::DestState;

use self::audio::AudioInput;
use self::capture::{CaptureKey, FrameSlot};
use crate::config::VideoSettings;
use std::any::Any;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

pub(super) fn frame_timings_enabled() -> bool {
    std::env::var_os("SUPERSTREAM_FRAME_TIMINGS").is_some_and(|v| v == "1")
}

/// Arranca la captura de vídeo para `key`. La sesión se detiene al soltar el valor devuelto.
/// `control` sólo se usa con vídeos: su audio y si se repite. `consuming` indica
/// si alguien usa los frames (las páginas web no se capturan si no).
pub fn start_capture(
    key: &CaptureKey,
    slot: Arc<FrameSlot>,
    video: &VideoSettings,
    control: Option<Arc<media::VideoControl>>,
    consuming: &Arc<AtomicBool>,
) -> Arc<dyn Any + Send + Sync> {
    use devices::{AvCapture, ScreenCapture, ScreenTarget};
    match key {
        CaptureKey::Display { display, cursor } => {
            let target = ScreenTarget::Display { display: display.clone(), cursor: *cursor };
            Arc::new(ScreenCapture::start(target, Some(slot), None, video, Some(consuming.clone())))
        }
        CaptureKey::Window(id) => {
            let target = ScreenTarget::Window(*id);
            Arc::new(ScreenCapture::start(target, Some(slot), None, video, Some(consuming.clone())))
        }
        CaptureKey::Camera { device, resolution, millifps } => {
            let request = platform::capture::VideoRequest {
                canvas_height: video.height.min(video.width),
                canvas_fps: video.fps,
                size: *resolution,
                fps: millifps.map(|m| f64::from(m) / 1000.0),
            };
            Arc::new(AvCapture::camera(device, slot, request, consuming.clone()))
        }
        CaptureKey::Video(path) => {
            Arc::new(media::VideoPlayer::start(path, slot, control.unwrap_or_default(), consuming.clone(), video.fps))
        }
        CaptureKey::Animation(path) => Arc::new(media::AnimationPlayer::start(path, slot, consuming.clone())),
        CaptureKey::Browser(source) => Arc::new(browser::BrowserCapture::start(source, slot, consuming.clone())),
    }
}

pub fn start_mic(device: Option<&str>, input: Arc<AudioInput>) -> Option<Arc<dyn Any + Send + Sync>> {
    Some(Arc::new(devices::AvCapture::microphone(device, input)))
}

pub fn start_system_audio(input: Arc<AudioInput>) -> Option<Arc<dyn Any + Send + Sync>> {
    let video = VideoSettings::default();
    Some(Arc::new(devices::ScreenCapture::start(devices::ScreenTarget::SystemAudio, None, Some(input), &video, None)))
}

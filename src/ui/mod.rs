//! Interfaz GPUI: arranque de la app, tema, recursos y utilidades compartidas.

mod about;
mod bot;
mod clipboard;
mod dialogs;
mod dialog_drag;
mod float_chat;
mod float_panel;
mod gpu;
mod history;
mod main_view;
mod marketplace;
mod measured;
mod meters;
mod settings;
mod channels;
mod panels;
mod chat;
mod live_panel;
mod twitch;
mod youtube;
#[cfg(test)]
mod mouse_tests;
#[cfg(test)]
mod ui_tests;

use crate::config::{Config, Platform};
use crate::i18n::tr;
use gpui_kit::component::{Icon, Sizable as _, Theme, ThemeMode, TitleBar};
use gpui_kit::*;
use std::borrow::Cow;

actions!(
    superstream,
    [
        Quit, ShowAbout, OpenSettings, OpenMarketplace, ToggleStream, ToggleRecord, DeleteSelected, NudgeLeft, NudgeRight, NudgeUp, NudgeDown,
        Scene1, Scene2, Scene3, Scene4, Scene5, Scene6, Scene7, Scene8, Scene9, Undo, Redo, CopyItem, PasteItem,
        ToggleChatPanel, ChatZoomIn, ChatZoomOut, ToggleSnap, ResetPanels
    ]
);

/// Iconos propios (SVG estilo Lucide) que complementan el set incluido en gpui-kit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppIcon {
    Monitor,
    Window,
    Camera,
    CaptureCard,
    Headphones,
    SlidersVertical,
    SlidersHorizontal,
    Image,
    Type,
    Lock,
    Unlock,
    Volume,
    VolumeOff,
    MicOff,
    Radio,
    Record,
    Pencil,
    Layers,
    Timer,
    Play,
    Pause,
    RotateCcw,
    Film,
    MessageSquare,
    MessagesSquare,
    Send,
    LogIn,
    Wrench,
    BadgeCheck,
    MonitorUp,
    Blend,
    Smartphone,
    Megaphone,
    Gift,
    Users,
    Flame,
    Sparkles,
    Star,
    Zap,
    Music,
}

impl AppIcon {
    fn path(self) -> &'static str {
        match self {
            AppIcon::Monitor => "superstream/monitor.svg",
            AppIcon::Window => "superstream/window.svg",
            AppIcon::Camera => "superstream/camera.svg",
            AppIcon::CaptureCard => "superstream/hdmi-port.svg",
            AppIcon::Headphones => "superstream/headphones.svg",
            AppIcon::SlidersVertical => "superstream/sliders-vertical.svg",
            AppIcon::SlidersHorizontal => "superstream/sliders-horizontal.svg",
            AppIcon::Image => "superstream/image.svg",
            AppIcon::Type => "superstream/type.svg",
            AppIcon::Lock => "superstream/lock.svg",
            AppIcon::Unlock => "superstream/unlock.svg",
            AppIcon::Volume => "superstream/volume.svg",
            AppIcon::VolumeOff => "superstream/volume-off.svg",
            AppIcon::MicOff => "superstream/mic-off.svg",
            AppIcon::Radio => "superstream/radio.svg",
            AppIcon::Record => "superstream/record.svg",
            AppIcon::Pencil => "superstream/pencil.svg",
            AppIcon::Layers => "superstream/layers.svg",
            AppIcon::Timer => "superstream/timer.svg",
            AppIcon::Play => "superstream/play.svg",
            AppIcon::Pause => "superstream/pause.svg",
            AppIcon::RotateCcw => "superstream/rotate-ccw.svg",
            AppIcon::Film => "superstream/film.svg",
            AppIcon::MessageSquare => "superstream/message-square.svg",
            AppIcon::MessagesSquare => "superstream/messages-square.svg",
            AppIcon::Send => "superstream/send.svg",
            AppIcon::LogIn => "superstream/log-in.svg",
            AppIcon::Wrench => "superstream/wrench.svg",
            AppIcon::BadgeCheck => "superstream/badge-check.svg",
            AppIcon::MonitorUp => "superstream/monitor-up.svg",
            AppIcon::Blend => "superstream/blend.svg",
            AppIcon::Smartphone => "superstream/smartphone.svg",
            AppIcon::Megaphone => "superstream/megaphone.svg",
            AppIcon::Gift => "superstream/gift.svg",
            AppIcon::Users => "superstream/users.svg",
            AppIcon::Flame => "superstream/flame.svg",
            AppIcon::Sparkles => "superstream/sparkles.svg",
            AppIcon::Star => "superstream/star.svg",
            AppIcon::Zap => "superstream/zap.svg",
            AppIcon::Music => "superstream/music.svg",
        }
    }

    pub fn icon(self) -> Icon {
        Icon::default().path(self.path())
    }
}

macro_rules! embedded_icons {
    ($($name:literal),* $(,)?) => {
        &[$((concat!("superstream/", $name, ".svg"),
            include_bytes!(concat!("../../resources/icons/", $name, ".svg")) as &[u8])),*]
    };
}

const ICONS: &[(&str, &[u8])] = embedded_icons![
    "monitor", "window", "camera", "image", "type", "lock", "unlock", "volume", "volume-off", "mic-off",
    "radio", "record", "pencil", "layers", "timer", "play", "pause", "rotate-ccw",
    "film", "message-square", "messages-square", "send", "log-in", "wrench", "badge-check", "monitor-up", "blend", "smartphone",
    "megaphone", "gift", "users", "flame", "sparkles", "star", "twitch", "hdmi-port", "headphones",
    "sliders-vertical", "sliders-horizontal", "zap", "music",
];

/// Logos oficiales a color (Simple Icons, CC0). Se pintan con `img()`, que
/// respeta los colores del SVG; `svg()` sólo admite un color.
const PLATFORM_LOGOS: &[(&str, &[u8])] = &[
    ("superstream/platforms/youtube.svg", include_bytes!("../../resources/platforms/youtube.svg")),
    ("superstream/platforms/twitch.svg", include_bytes!("../../resources/platforms/twitch.svg")),
    ("superstream/platforms/kick.svg", include_bytes!("../../resources/platforms/kick.svg")),
    ("superstream/platforms/instagram.svg", include_bytes!("../../resources/platforms/instagram.svg")),
    ("superstream/platforms/tiktok.svg", include_bytes!("../../resources/platforms/tiktok.svg")),
    ("superstream/platforms/x.svg", include_bytes!("../../resources/platforms/x.svg")),
];

/// Morado de Twitch.
pub const TWITCH_PURPLE: u32 = 0x9146FF;

/// Logo de Twitch de un solo color (el del texto), como los demás iconos: el
/// contorno con los ojos (el logo a color, como máscara, sale macizo).
pub fn twitch_glyph() -> Icon {
    Icon::default().path("superstream/twitch.svg")
}

/// Logo de la plataforma a 18 px. RTMP personalizado usa un icono genérico.
pub fn platform_logo(platform: Platform, muted: Hsla) -> AnyElement {
    platform_logo_sized(platform, 18., muted)
}

pub fn platform_logo_sized(platform: Platform, size: f32, muted: Hsla) -> AnyElement {
    let path = match platform {
        Platform::YouTube => "superstream/platforms/youtube.svg",
        Platform::Twitch => "superstream/platforms/twitch.svg",
        Platform::Kick => "superstream/platforms/kick.svg",
        Platform::Instagram => "superstream/platforms/instagram.svg",
        Platform::TikTok => "superstream/platforms/tiktok.svg",
        Platform::X => "superstream/platforms/x.svg",
        Platform::Custom => {
            return div()
                .flex()
                .flex_none()
                .size(px(size))
                .items_center()
                .justify_center()
                .child(AppIcon::Radio.icon().small().text_color(muted))
                .into_any_element();
        }
    };
    img(path).flex_none().size(px(size)).into_any_element()
}

/// Recursos de gpui-kit más los iconos propios incrustados en el binario.
struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some((_, bytes)) = ICONS.iter().chain(PLATFORM_LOGOS).find(|(name, _)| *name == path) {
            return Ok(Some(Cow::Borrowed(*bytes)));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        gpui_kit::assets::Assets.list(path)
    }
}

/// Colores propios que no forman parte del tema de componentes.
///
/// Paleta «Super Stream»: fondo azul noche profundo, acento cian eléctrico (la
/// señal) y magenta para lo que está en directo. El cian lleva texto oscuro: con
/// blanco no tendría contraste suficiente.
pub mod palette {
    use gpui_kit::{Hsla, rgb};

    pub fn live() -> Hsla {
        rgb(0xFF2E6C).into()
    }
    pub fn ok() -> Hsla {
        rgb(0x3DDC97).into()
    }
    pub fn warn() -> Hsla {
        rgb(0xFFB454).into()
    }
    pub fn panel() -> Hsla {
        rgb(0x0B101B).into()
    }
    #[allow(dead_code)]
    pub fn panel_header() -> Hsla {
        rgb(0x0F1626).into()
    }
    pub fn row_hover() -> Hsla {
        rgb(0x141C2E).into()
    }
    pub fn row_selected() -> Hsla {
        rgb(0x0E3344).into()
    }
    pub fn stage() -> Hsla {
        rgb(0x03060C).into()
    }
    pub fn accent() -> Hsla {
        rgb(0x22D3EE).into()
    }
}

fn apply_theme(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |t| {
        t.background = rgb(0x070B14).into();
        t.foreground = rgb(0xE9EEF8).into();
        t.border = rgb(0x1B2435).into();
        t.input = rgb(0x1E2A3D).into();
        t.muted = rgb(0x121A2A).into();
        t.muted_foreground = rgb(0x8291AD).into();
        t.primary = palette::accent();
        t.primary_hover = rgb(0x5BE1F5).into();
        t.primary_active = rgb(0x0FB8D3).into();
        t.primary_foreground = rgb(0x03141A).into();
        t.ring = palette::accent();
        t.button_primary = palette::accent();
        t.button_primary_hover = rgb(0x5BE1F5).into();
        t.button_primary_active = rgb(0x0FB8D3).into();
        t.button_primary_foreground = rgb(0x03141A).into();
        t.button_danger = palette::live();
        t.button_danger_hover = rgb(0xFF5A8A).into();
        t.button_danger_active = rgb(0xE01E5A).into();
        t.button_danger_foreground = rgb(0xFFFFFF).into();
        t.secondary = rgb(0x151E31).into();
        t.secondary_hover = rgb(0x1C273C).into();
        t.secondary_active = rgb(0x233048).into();
        t.popover = rgb(0x0E1424).into();
        t.title_bar = rgb(0x090D17).into();
        t.title_bar_border = rgb(0x1B2435).into();
        t.danger = palette::live();
        t.danger_hover = rgb(0xFF5A8A).into();
        t.danger_active = rgb(0xE01E5A).into();
        t.slider_bar = palette::accent();
        t.radius = px(8.);
        t.radius_lg = px(14.);
        t.font_size = px(13.);
    });
}

fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-,", OpenSettings, None),
        KeyBinding::new("cmd-shift-s", ToggleStream, None),
        KeyBinding::new("cmd-shift-r", ToggleRecord, None),
        KeyBinding::new("cmd-1", Scene1, None),
        KeyBinding::new("cmd-2", Scene2, None),
        KeyBinding::new("cmd-3", Scene3, None),
        KeyBinding::new("cmd-4", Scene4, None),
        KeyBinding::new("cmd-5", Scene5, None),
        KeyBinding::new("cmd-6", Scene6, None),
        KeyBinding::new("cmd-7", Scene7, None),
        KeyBinding::new("cmd-8", Scene8, None),
        KeyBinding::new("cmd-9", Scene9, None),
        // En teclados donde «+» va con mayúsculas, ⌘= también agranda.
        KeyBinding::new("cmd-+", ChatZoomIn, None),
        KeyBinding::new("cmd-=", ChatZoomIn, None),
        KeyBinding::new("cmd--", ChatZoomOut, None),
        KeyBinding::new("backspace", DeleteSelected, Some("SuperStream")),
        KeyBinding::new("delete", DeleteSelected, Some("SuperStream")),
        KeyBinding::new("left", NudgeLeft, Some("SuperStream")),
        KeyBinding::new("right", NudgeRight, Some("SuperStream")),
        KeyBinding::new("up", NudgeUp, Some("SuperStream")),
        KeyBinding::new("down", NudgeDown, Some("SuperStream")),
        // En el contexto de la ventana principal: dentro de un campo de texto
        // ganan los atajos propios del campo (deshacer texto, copiar texto).
        KeyBinding::new("cmd-z", Undo, Some("SuperStream")),
        KeyBinding::new("cmd-shift-z", Redo, Some("SuperStream")),
        KeyBinding::new("cmd-y", Redo, Some("SuperStream")),
        KeyBinding::new("cmd-c", CopyItem, Some("SuperStream")),
        KeyBinding::new("cmd-v", PasteItem, Some("SuperStream")),
    ]);
}

/// Menús de la app, en el idioma actual (se rehacen al cambiarlo).
pub fn set_menus(cx: &mut App) {
    cx.set_menus([
        Menu::new("Super Stream").items([
            MenuItem::action(tr("Acerca de Super Stream", "About Super Stream"), ShowAbout),
            MenuItem::separator(),
            MenuItem::action(tr("Ajustes…", "Settings…"), OpenSettings),
            MenuItem::separator(),
            MenuItem::action(tr("Salir de Super Stream", "Quit Super Stream"), Quit),
        ]),
        Menu::new(tr("Edición", "Edit")).items([
            MenuItem::action(tr("Deshacer", "Undo"), Undo),
            MenuItem::action(tr("Rehacer", "Redo"), Redo),
            MenuItem::separator(),
            MenuItem::action(tr("Copiar escena o fuente", "Copy Scene or Source"), CopyItem),
            MenuItem::action(tr("Pegar", "Paste"), PasteItem),
            MenuItem::separator(),
            MenuItem::action(tr("Activar / desactivar imán y guías", "Toggle Snapping and Guides"), ToggleSnap),
        ]),
        Menu::new(tr("Emisión", "Stream")).items([
            MenuItem::action(tr("Iniciar / detener transmisión", "Start / Stop Streaming"), ToggleStream),
            MenuItem::action(tr("Iniciar / detener grabación", "Start / Stop Recording"), ToggleRecord),
            MenuItem::separator(),
            MenuItem::action(tr("Mostrar / ocultar panel de chat", "Show / Hide Chat Panel"), ToggleChatPanel),
            MenuItem::action(tr("Restablecer paneles", "Reset Panels"), ResetPanels),
            MenuItem::separator(),
            MenuItem::action(tr("Marketplace de overlays…", "Overlay Marketplace…"), OpenMarketplace),
        ]),
    ]);
}

pub fn run() {
    gpui_kit::application().with_assets(AppAssets).with_quit_mode(QuitMode::LastWindowClosed).run(
        |cx: &mut App| {
            gpui_kit::init(cx);
            apply_theme(cx);
            bind_keys(cx);
            // El idioma del sistema antes de cargar: una configuración nueva crea
            // su escena por defecto con el nombre en ese idioma.
            crate::i18n::apply(crate::i18n::Language::System);
            let config = Config::load();
            crate::i18n::apply(config.ui.language);
            set_menus(cx);
            let bounds = Bounds::centered(None, size(px(1320.), px(860.)), cx);
            let opened = gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_min_size: Some(size(px(1040.), px(640.))),
                    titlebar: Some(TitlebarOptions {
                        // gpui-component coloca los semáforos para una barra de 34 px (y = 9);
                        // la nuestra es más alta, así que los bajamos para centrarlos.
                        traffic_light_position: Some(point(px(9.), px(9. + (main_view::TOP_HEIGHT - 34.) / 2.))),
                        ..TitleBar::title_bar_options()
                    }),
                    ..TitleBar::window_options()
                },
                cx,
                |window, cx| cx.new(|cx| main_view::Shell::new(config, window, cx)),
            );
            if let Err(error) = opened {
                eprintln!("{}", trf!("No se pudo abrir la ventana: {error:#}", "Could not open the window: {error:#}"));
                cx.quit();
                return;
            }
            cx.activate(true);
        },
    );
}

/// Cifras de ancho fijo (OpenType `tnum`): un contador que cambia no mueve lo
/// que tiene al lado.
pub fn tabular_figures() -> FontFeatures {
    FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)]))
}

/// Texto que ocupa al menos el ancho de `template` (más si no cabe), para que
/// la barra de estado no baile cuando cambian las cifras. Con
/// [`tabular_figures`], basta con que la plantilla tenga tantos dígitos como el
/// valor más largo esperado.
pub fn steady(text: impl Into<SharedString>, template: &'static str) -> Div {
    div()
        .flex()
        .flex_col()
        .whitespace_nowrap()
        // Sin alto ni pintura: sólo aporta su ancho.
        .child(div().h_0().overflow_hidden().child(template))
        .child(text.into())
}

/// "01:02:03"
pub fn format_clock(secs: u64) -> String {
    format!("{:02}:{:02}:{:02}", secs / 3600, (secs / 60) % 60, secs % 60)
}

pub fn format_bytes(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= 1024.0 * MB { format!("{:.2} GB", b / (1024.0 * MB)) } else { format!("{:.1} MB", b / MB) }
}

/// Acepta "#RRGGBB", "RRGGBB" o "#RGB".
pub fn parse_hex_color(text: &str) -> Option<u32> {
    let hex = text.trim().trim_start_matches('#');
    match hex.len() {
        6 => u32::from_str_radix(hex, 16).ok(),
        3 => {
            let v = u32::from_str_radix(hex, 16).ok()?;
            let (r, g, b) = ((v >> 8) & 0xF, (v >> 4) & 0xF, v & 0xF);
            Some((r * 17) << 16 | (g * 17) << 8 | (b * 17))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn formats() {
        assert_eq!(format_clock(3723), "01:02:03");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(format_bytes(3 * 1024 * 1024 * 1024), "3.00 GB");
    }

    #[core::prelude::v1::test]
    fn hex_colors() {
        assert_eq!(parse_hex_color("#FF8800"), Some(0xFF8800));
        assert_eq!(parse_hex_color("abc"), Some(0xAABBCC));
        assert_eq!(parse_hex_color(" #0f0 "), Some(0x00FF00));
        assert_eq!(parse_hex_color("#12345"), None);
        assert_eq!(parse_hex_color("zzzzzz"), None);
    }
}

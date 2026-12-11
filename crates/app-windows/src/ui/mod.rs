//! Interfaz de Super Stream para Windows: la misma disposición que en macOS
//! (preview arriba; abajo el dock con Escenas | Fuentes | Mezclador de audio |
//! Destinos | Controles) con el tema «Super Stream».

mod bot;
mod chat;
mod shell;

use crate::config::Config;
use gpui_kit::component::{Theme, ThemeMode, TitleBar};
use gpui_kit::*;
use std::borrow::Cow;

actions!(superstream_windows, [Quit, ToggleStream, ToggleRecord, Scene1, Scene2, Scene3, Scene4, Scene5, Scene6, Scene7, Scene8, Scene9]);

/// Recursos de gpui-kit más los iconos propios compartidos con la app de macOS.
struct AppAssets;

macro_rules! embedded_icons {
    ($($name:literal),* $(,)?) => {
        &[$((concat!("superstream/", $name, ".svg"),
            include_bytes!(concat!("../../../../resources/icons/", $name, ".svg")) as &[u8])),*]
    };
}

const ICONS: &[(&str, &[u8])] =
    embedded_icons![
        "monitor", "window", "camera", "image", "film", "radio", "record", "layers", "volume", "volume-off", "mic-off", "sparkles", "pencil", "send",
        "monitor-up", "type", "timer", "messages-square", "message-square", "gift", "play", "pause", "rotate-ccw", "users", "smartphone"
    ];

const PLATFORM_LOGOS: &[(&str, &[u8])] = &[
    ("superstream/platforms/twitch.svg", include_bytes!("../../../../resources/platforms/twitch.svg")),
    ("superstream/platforms/youtube.svg", include_bytes!("../../../../resources/platforms/youtube.svg")),
];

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

/// Ejecuta `f` en un hilo propio (las llamadas HTTP bloquean) y espera su resultado.
pub async fn blocking<T: Send + 'static>(f: impl FnOnce() -> anyhow::Result<T> + Send + 'static) -> anyhow::Result<T> {
    let (tx, rx) = async_channel::bounded(1);
    std::thread::Builder::new().name("api".into()).spawn(move || {
        let _ = tx.send_blocking(f());
    })?;
    rx.recv().await.map_err(|_| anyhow::anyhow!(crate::i18n::tr("La petición se interrumpió", "The request was interrupted")))?
}

pub fn icon(name: &'static str) -> gpui_kit::component::Icon {
    gpui_kit::component::Icon::default().path(SharedString::from(format!("superstream/{name}.svg")))
}

/// Paleta «Super Stream»: fondo azul noche, acento cian (la señal) y magenta
/// para lo que está en directo. Idéntica a la de macOS.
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
    pub fn accent() -> Hsla {
        rgb(0x2DD4F0).into()
    }
    pub fn row_hover() -> Hsla {
        rgb(0x141C2E).into()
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
        KeyBinding::new("ctrl-q", Quit, None),
        KeyBinding::new("ctrl-shift-s", ToggleStream, None),
        KeyBinding::new("ctrl-shift-r", ToggleRecord, None),
        KeyBinding::new("ctrl-1", Scene1, None),
        KeyBinding::new("ctrl-2", Scene2, None),
        KeyBinding::new("ctrl-3", Scene3, None),
        KeyBinding::new("ctrl-4", Scene4, None),
        KeyBinding::new("ctrl-5", Scene5, None),
        KeyBinding::new("ctrl-6", Scene6, None),
        KeyBinding::new("ctrl-7", Scene7, None),
        KeyBinding::new("ctrl-8", Scene8, None),
        KeyBinding::new("ctrl-9", Scene9, None),
    ]);
}

pub fn run() {
    gpui_kit::application().with_assets(AppAssets).with_quit_mode(QuitMode::LastWindowClosed).run(|cx: &mut App| {
        gpui_kit::init(cx);
        apply_theme(cx);
        bind_keys(cx);
        crate::i18n::apply(crate::i18n::Language::System);
        let config = Config::load();
        crate::i18n::apply(config.ui.language);
        cx.on_action(|_: &Quit, cx| cx.quit());
        let bounds = Bounds::centered(None, size(px(1320.), px(860.)), cx);
        let opened = gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(1040.), px(640.))),
                ..TitleBar::window_options()
            },
            cx,
            |window, cx| cx.new(|cx| shell::Shell::new(config, window, cx)),
        );
        if let Err(error) = opened {
            log::error!("{}", trf!("No se pudo abrir la ventana: {error:#}", "Could not open the window: {error:#}"));
            cx.quit();
            return;
        }
        cx.activate(true);
    });
}

pub fn format_clock(secs: u64) -> String {
    format!("{:02}:{:02}:{:02}", secs / 3600, (secs / 60) % 60, secs % 60)
}

pub fn format_bytes(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= MB * 1024.0 { format!("{:.2} GB", b / (MB * 1024.0)) } else { format!("{:.1} MB", b / MB) }
}


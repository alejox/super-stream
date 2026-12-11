//! Raíz de la ventana: barra superior, preview, barra de estado y el dock con
//! el mismo orden que en macOS: Escenas | Fuentes | Mezclador de audio |
//! Destinos | Controles.

use super::{Scene1, Scene2, Scene3, Scene4, Scene5, Scene6, Scene7, Scene8, Scene9, ToggleRecord, ToggleStream};
use super::bot::{BotEdited, BotEditor};
use super::chat::{Chat, ChatNotice};
use super::{format_bytes, format_clock, icon, palette};
use crate::config::{BROWSER_FPS, BrowserSource, Canvas, Config, Destination, Platform, Scene, SourceKind, VERTICAL_RESOLUTIONS};
use crate::engine::{Command, EnhancedState, Engine, SourceSupport, Stats};
use crate::i18n::tr;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::resizable::{ResizablePanel, ResizableState, h_resizable, resizable_panel};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _, Sizable as _, StyledExt as _, TitleBar, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;
use smallvec::smallvec;
use std::sync::Arc;
use std::time::Duration;
use superstream_core::output::DestState;

mod accounts;
mod preview;
mod sources;
mod twitch;

const TOP_HEIGHT: f32 = 40.;
const STATUS_HEIGHT: f32 = 28.;
/// Ancho del chat, a la derecha del preview.
const CHAT_WIDTH: f32 = 340.;
const DOCK_HEIGHT: f32 = 268.;
const COLUMN_GAP: f32 = 8.;
const MARKETPLACE_URL: &str = "https://alejox.github.io/super-stream/marketplace/";

struct Column {
    default: Option<f32>,
    min: f32,
    max: f32,
    fixed: bool,
}

/// Las mismas columnas que en macOS.
const COLUMNS: [Column; 5] = [
    Column { default: Some(190.), min: 140., max: 420., fixed: true },
    Column { default: None, min: 180., max: f32::MAX, fixed: false },
    Column { default: None, min: 220., max: f32::MAX, fixed: false },
    Column { default: None, min: 180., max: f32::MAX, fixed: false },
    Column { default: Some(236.), min: 200., max: 360., fixed: true },
];

pub struct Shell {
    config: Config,
    engine: Engine,
    stats: Stats,
    preview: Option<Arc<RenderImage>>,
    /// El lienzo vertical, junto al principal, si está activado.
    vpreview: Option<Arc<RenderImage>>,
    preview_seq: u64,
    columns: Entity<ResizableState>,
    mic_volume: Entity<SliderState>,
    system_volume: Entity<SliderState>,
    focus: FocusHandle,
    selected_source: Option<u64>,
    accounts: accounts::Accounts,
    chat: Entity<Chat>,
    /// La ventana del bot abierta y su aviso de cambios.
    bot_editor: Option<Subscription>,
    /// Lienzo que se edita en el preview (el último que se pulsó).
    editing: Canvas,
    drag: Option<preview::Drag>,
    /// Guías del imán del arrastre en curso (coordenadas de lienzo).
    guides: Vec<superstream_core::snap::Guide>,
    /// Dónde se pintó el escenario del preview (para pasar del ratón al lienzo).
    stage_bounds: std::rc::Rc<std::cell::Cell<Option<Bounds<Pixels>>>>,
    preview_focus: FocusHandle,
    /// Qué cuentas atrás se veían: las que pasan a verse arrancan solas.
    countdowns_shown: std::collections::HashMap<u64, bool>,
    _subscriptions: Vec<Subscription>,
}

impl Shell {
    pub fn new(config: Config, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let engine = Engine::start(config.program_scene(), config.video.clone(), config.vertical.clone(), config.output.clone(), config.audio.clone());
        let mic_volume = cx.new(|_| SliderState::new().min(0.).max(1.).step(0.01).default_value(config.audio.mic_volume));
        let system_volume = cx.new(|_| SliderState::new().min(0.).max(1.).step(0.01).default_value(config.audio.system_volume));
        let mut subscriptions = Vec::new();
        subscriptions.push(cx.subscribe_in(&mic_volume, window, |this: &mut Self, slider, _: &SliderEvent, _, cx| {
            this.config.audio.mic_volume = slider.read(cx).value().start().clamp(0., 1.);
            this.audio_changed(cx);
        }));
        subscriptions.push(cx.subscribe_in(&system_volume, window, |this: &mut Self, slider, _: &SliderEvent, _, cx| {
            this.config.audio.system_volume = slider.read(cx).value().start().clamp(0., 1.);
            this.audio_changed(cx);
        }));
        let chat = cx.new(|cx| Chat::new(config.ui.chat_times, config.chat.third_party_emotes, config.bot.clone(), window, cx));
        subscriptions.push(cx.subscribe_in(&chat, window, |this: &mut Self, _, notice: &ChatNotice, window, cx| {
            match notice {
                ChatNotice::Expired(Platform::Twitch) => this.accounts.twitch.expired = true,
                ChatNotice::Expired(Platform::YouTube) => this.accounts.youtube.expired = true,
                ChatNotice::Expired(_) => {}
                ChatNotice::Times(on) => {
                    this.config.ui.chat_times = *on;
                    this.save();
                }
                ChatNotice::OpenBot => this.open_bot(window, cx),
                ChatNotice::ThirdPartyEmotes(on) => {
                    this.config.chat.third_party_emotes = *on;
                    this.save();
                }
                // Lo que muestran las fuentes del directo: va al motor sin más.
                ChatNotice::Feed(messages) => this.engine.send(Command::ChatMessages(messages.clone())),
                ChatNotice::Highlight(highlight) => this.engine.send(Command::Highlight(highlight.clone())),
                ChatNotice::Alert(alert) => this.engine.send(Command::Alert(alert.clone())),
                ChatNotice::Viewers(viewers) => this.engine.send(Command::Viewers(*viewers)),
            }
            cx.notify();
        }));
        // Sondeo del motor: estadísticas y frame del preview (~15 veces por segundo).
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(66)).await;
                if this.update(cx, |this, cx| this.poll(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        let countdowns_shown = sources::countdowns_shown(&config);
        let mut this = Self {
            countdowns_shown,
            editing: Canvas::Main,
            drag: None,
            guides: Vec::new(),
            stage_bounds: Default::default(),
            preview_focus: cx.focus_handle(),
            config,
            engine,
            stats: Stats::default(),
            preview: None,
            vpreview: None,
            preview_seq: 0,
            columns: cx.new(|_| ResizableState::default()),
            mic_volume,
            system_volume,
            focus: cx.focus_handle(),
            selected_source: None,
            accounts: accounts::Accounts::default(),
            chat,
            bot_editor: None,
            _subscriptions: subscriptions,
        };
        let styles = this.alert_styles();
        this.chat.update(cx, |chat, _| chat.set_alert_styles(styles));
        this.resume_accounts(cx);
        this
    }

    fn poll(&mut self, cx: &mut Context<Self>) {
        let was_live = self.stats.streaming;
        self.stats = self.engine.stats();
        if self.stats.streaming != was_live {
            let live = self.stats.streaming;
            self.chat.update(cx, |chat, _| chat.set_live(live));
        }
        if let Some((seq, main, vertical)) = self.engine.preview_since(self.preview_seq) {
            self.preview_seq = seq;
            // `RenderImage` guarda BGRA: los bytes del lienzo van tal cual.
            let image = |frame: crate::engine::PreviewImage| {
                image::RgbaImage::from_raw(frame.width, frame.height, frame.bgra)
                    .map(|buffer| Arc::new(RenderImage::new(smallvec![image::Frame::new(buffer)])))
            };
            if let Some(image) = image(main)
                && let Some(old) = self.preview.replace(image)
            {
                cx.drop_image(old, None);
            }
            let vertical = vertical.and_then(image);
            if let Some(old) = std::mem::replace(&mut self.vpreview, vertical) {
                cx.drop_image(old, None);
            }
        }
        cx.notify();
    }

    fn has_accounts(&self) -> bool {
        self.config.twitch.is_some() || self.config.youtube.is_some()
    }

    fn chat_visible(&self) -> bool {
        self.config.ui.twitch_panel && self.has_accounts()
    }

    fn save(&self) {
        if let Err(e) = self.config.save() {
            log::warn!("No se pudo guardar la configuración: {e}");
        }
    }

    fn scene_changed(&mut self, cx: &mut Context<Self>) {
        self.countdowns_on_shown();
        // La capa global (creada en macOS) se ve encima de la escena.
        self.engine.send(Command::Scene(self.config.program_scene()));
        let styles = self.alert_styles();
        self.chat.update(cx, |chat, _| chat.set_alert_styles(styles));
        self.save();
        cx.notify();
    }

    fn audio_changed(&mut self, cx: &mut Context<Self>) {
        self.engine.send(Command::Audio(self.config.audio.clone(), self.config.output.clone()));
        self.save();
        cx.notify();
    }

    // ---------- Escenas ----------

    fn select_scene(&mut self, index: usize, cx: &mut Context<Self>) {
        let id = self.config.regular_scenes().nth(index).map(|s| s.id);
        if let Some(id) = id {
            self.config.active_scene = id;
            self.selected_source = None;
            self.scene_changed(cx);
        }
    }

    fn add_scene(&mut self, cx: &mut Context<Self>) {
        let count = self.config.regular_scenes().count();
        let n = count + 1;
        let scene = Scene::new(trf!("Escena {n}", "Scene {n}"));
        self.config.active_scene = scene.id;
        self.config.scenes.insert(count, scene);
        self.scene_changed(cx);
    }

    fn remove_scene(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.config.regular_scenes().count() <= 1 {
            return;
        }
        self.config.scenes.retain(|s| s.id != id || s.overlay);
        if self.config.active_scene == id {
            self.config.active_scene = self.config.active_scene().id;
        }
        self.scene_changed(cx);
    }

    // ---------- Fuentes ----------

    fn add_source(&mut self, name: String, kind: SourceKind, cx: &mut Context<Self>) {
        let source = self.config.new_source(name, kind);
        self.selected_source = Some(source.id);
        self.config.active_scene_mut().sources.push(source);
        self.scene_changed(cx);
    }

    fn add_display(&mut self, cx: &mut Context<Self>) {
        // La pantalla principal a tamaño completo; las demás se eligen en el menú.
        let displays = ::platform::display::displays();
        if let Some(d) = displays.iter().find(|d| d.primary).or(displays.first()) {
            let kind = SourceKind::Display { display_id: d.id as u32, show_cursor: true, uuid: Some(d.device.clone()) };
            let (cw, ch) = (self.config.video.width as f32, self.config.video.height as f32);
            let mut source = self.config.new_source(d.name.clone(), kind);
            source.x = 0.;
            source.y = 0.;
            source.w = cw;
            source.h = ch;
            self.selected_source = Some(source.id);
            self.config.active_scene_mut().sources.push(source);
            self.scene_changed(cx);
        }
    }

    fn pick_image(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(tr("Elegir imagen", "Choose image").into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = receiver.await
                && let Some(path) = paths.into_iter().next()
            {
                let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "Imagen".into());
                let path = path.to_string_lossy().to_string();
                this.update(cx, |this, cx| this.add_source(name, SourceKind::Image { path }, cx)).ok();
            }
        })
        .detach();
    }

    /// Un archivo de vídeo (o de sonido) que se repite en bucle; se cambia con el lápiz.
    fn pick_video(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(tr("Elegir vídeo", "Choose video").into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = receiver.await
                && let Some(path) = paths.into_iter().next()
            {
                let name = path.file_stem().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| tr("Vídeo", "Video").into());
                let kind = SourceKind::Video { path: path.to_string_lossy().to_string(), looping: true, muted: false };
                this.update(cx, |this, cx| this.add_source(name, kind, cx)).ok();
            }
        })
        .detach();
    }

    /// Añade (`id` vacío) o edita una fuente de navegador.
    fn edit_browser(&mut self, id: Option<u64>, window: &mut Window, cx: &mut Context<Self>) {
        let existing = id.and_then(|id| self.config.active_scene().sources.iter().find(|s| s.id == id)).and_then(|s| match &s.kind {
            SourceKind::Browser(b) => Some((s.name.clone(), b.clone())),
            _ => None,
        });
        if id.is_some() && existing.is_none() {
            return;
        }
        let (current_name, browser) = existing.unwrap_or_else(|| (String::new(), BrowserSource::default()));
        let mut field = |value: String, placeholder: &'static str, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).default_value(value).placeholder(placeholder))
        };
        let name = field(current_name, tr("Navegador", "Browser"), cx);
        let url = field(browser.url.clone(), "https://…", cx);
        let width = field(browser.width.to_string(), "1920", cx);
        let height = field(browser.height.to_string(), "1080", cx);
        let css = field(browser.css.clone(), "body { … }", cx);
        let fps = cx.new(|_| browser.fps);
        let shell = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, cx| {
            let (name2, url2, width2, height2, css2, fps2, shell, browser) =
                (name.clone(), url.clone(), width.clone(), height.clone(), css.clone(), fps.clone(), shell.clone(), browser.clone());
            let current_fps = *fps.read(cx);
            let fps_buttons = BROWSER_FPS.iter().map(|&value| {
                let fps = fps.clone();
                Button::new(("browser-fps", value as usize)).outline().small().label(value.to_string()).selected(value == current_fps).on_click(
                    move |_, _, cx| {
                        fps.update(cx, |fps, cx| {
                            *fps = value;
                            cx.notify();
                        })
                    },
                )
            });
            dialog
                .title(if id.is_some() { tr("Fuente de navegador", "Browser source") } else { tr("Añadir fuente de navegador", "Add browser source") })
                .w(px(520.))
                .child(
                    v_flex()
                        .gap_2()
                        .child(labelled(tr("Nombre", "Name"), Input::new(&name)))
                        .child(labelled(tr("URL o archivo HTML", "URL or HTML file"), Input::new(&url)))
                        .child(
                            h_flex()
                                .gap_2()
                                .child(div().flex_1().child(labelled(tr("Ancho", "Width"), Input::new(&width))))
                                .child(div().flex_1().child(labelled(tr("Alto", "Height"), Input::new(&height)))),
                        )
                        .child(
                            v_flex()
                                .gap_1()
                                .child(div().text_xs().text_color(gpui_kit::rgb(0x8291AD)).child(tr("Fotogramas por segundo", "Frames per second")))
                                .child(h_flex().gap_1().children(fps_buttons)),
                        )
                        .child(labelled(tr("CSS personalizado", "Custom CSS"), Input::new(&css)))
                        .child(div().text_xs().text_color(gpui_kit::rgb(0x8291AD)).child(tr(
                            "Pega la URL de tu overlay (StreamElements, Streamlabs, el marketplace…). La página se dibuja con fondo transparente. Necesita el runtime de WebView2, que ya trae Windows 10 y 11.",
                            "Paste your overlay URL (StreamElements, Streamlabs, the marketplace…). The page is drawn with a transparent background. Needs the WebView2 runtime, which Windows 10 and 11 already include.",
                        ))),
                )
                .footer(
                    DialogFooter::new()
                        .child(DialogClose::new().trigger(|b: Button| b.label(tr("Cancelar", "Cancel"))))
                        .child(DialogAction::new().child(Button::new("browser-ok").primary().label(if id.is_some() {
                            tr("Guardar", "Save")
                        } else {
                            tr("Añadir", "Add")
                        }))),
                )
                .on_ok(move |_, _, cx| {
                    let size = |input: &Entity<InputState>, fallback: u32, cx: &App| {
                        input.read(cx).value().trim().parse::<u32>().map_or(fallback, |v| v.clamp(16, 4096))
                    };
                    let edited = BrowserSource {
                        url: url2.read(cx).value().trim().to_string(),
                        width: size(&width2, browser.width, cx),
                        height: size(&height2, browser.height, cx),
                        fps: *fps2.read(cx),
                        css: css2.read(cx).value().to_string(),
                    };
                    let name = name2.read(cx).value().trim().to_string();
                    let name = if name.is_empty() { tr("Navegador", "Browser").to_string() } else { name };
                    shell
                        .update(cx, |this, cx| match id {
                            None => this.add_source(name, SourceKind::Browser(edited), cx),
                            Some(id) => {
                                if let Some(s) = this.config.active_scene_mut().sources.iter_mut().find(|s| s.id == id) {
                                    s.name = name;
                                    s.kind = SourceKind::Browser(edited);
                                }
                                this.scene_changed(cx);
                            }
                        })
                        .ok();
                    true
                })
        });
    }

    fn toggle_source_visible(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(s) = self.config.active_scene_mut().sources.iter_mut().find(|s| s.id == id) {
            s.visible = !s.visible;
        }
        self.scene_changed(cx);
    }

    /// Muestra u oculta la fuente sólo en el lienzo vertical.
    fn toggle_source_vertical(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(s) = self.config.active_scene_mut().sources.iter_mut().find(|s| s.id == id) {
            let mut layout = s.layout(Canvas::Vertical);
            layout.visible = !layout.visible;
            s.set_layout(Canvas::Vertical, layout);
        }
        self.scene_changed(cx);
    }

    /// Pasa un destino al otro lienzo (no mientras se emite).
    fn toggle_destination_canvas(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.stats.streaming {
            return;
        }
        if let Some(d) = self.config.destinations.iter_mut().find(|d| d.id == id) {
            d.canvas = if d.canvas == Canvas::Vertical { Canvas::Main } else { Canvas::Vertical };
        }
        self.save();
        cx.notify();
    }

    fn remove_source(&mut self, id: u64, cx: &mut Context<Self>) {
        self.config.active_scene_mut().sources.retain(|s| s.id != id);
        if self.selected_source == Some(id) {
            self.selected_source = None;
        }
        self.scene_changed(cx);
    }

    fn move_source(&mut self, id: u64, delta: isize, cx: &mut Context<Self>) {
        let sources = &mut self.config.active_scene_mut().sources;
        if let Some(ix) = sources.iter().position(|s| s.id == id) {
            let to = ix as isize + delta;
            if to >= 0 && (to as usize) < sources.len() {
                sources.swap(ix, to as usize);
                self.scene_changed(cx);
            }
        }
    }

    // ---------- Destinos ----------

    fn set_destination_enabled(&mut self, id: u64, on: bool, cx: &mut Context<Self>) {
        if let Some(d) = self.config.destinations.iter_mut().find(|d| d.id == id) {
            d.enabled = on;
        }
        self.save();
        cx.notify();
    }

    fn add_destination(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dest = Destination::new(Platform::Custom);
        let id = dest.id;
        self.config.destinations.push(dest);
        self.save();
        self.edit_destination(id, window, cx);
    }

    fn remove_destination(&mut self, id: u64, cx: &mut Context<Self>) {
        self.config.destinations.retain(|d| d.id != id);
        self.save();
        cx.notify();
    }

    fn edit_destination(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dest) = self.config.destinations.iter().find(|d| d.id == id).cloned() else { return };
        let mut field = |value: &str, placeholder: &'static str, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).default_value(value.to_string()).placeholder(placeholder))
        };
        let name = field(&dest.name, tr("Nombre", "Name"), cx);
        let server = field(&dest.server, "rtmp://…", cx);
        let key = field(&dest.key, tr("Clave de emisión", "Stream key"), cx);
        let shell = cx.entity().downgrade();
        let platform = dest.platform;
        let twitch = (platform == Platform::Twitch).then(|| {
            cx.new(|_| twitch::TwitchOptions { enhanced: dest.enhanced, dual: dest.enhanced_vertical, test: dest.bandwidth_test })
        });
        let on_vertical = self.config.vertical.enabled && dest.canvas == Canvas::Vertical;
        window.open_dialog(cx, move |dialog, _, cx| {
            let (name2, server2, key2, shell) = (name.clone(), server.clone(), key.clone(), shell.clone());
            let twitch2 = twitch.clone();
            // Cómo va Enhanced Broadcasting, si se está emitiendo.
            let (vertical_on, live) = shell
                .upgrade()
                .map(|s| {
                    let s = s.read(cx);
                    (s.config.vertical.enabled, s.stats.streaming.then(|| s.stats.enhanced.clone()).flatten())
                })
                .unwrap_or_default();
            dialog
                .title(trf!("Destino: {}", "Destination: {}", platform.label()))
                .w(px(460.))
                .child(
                    v_flex()
                        .gap_2()
                        .child(labelled(tr("Nombre", "Name"), Input::new(&name)))
                        .child(labelled(tr("Servidor RTMP", "RTMP server"), Input::new(&server)))
                        .child(labelled(tr("Clave de emisión", "Stream key"), Input::new(&key)))
                        .child(
                            div().text_xs().text_color(gpui_kit::rgb(0x8291AD)).child(tr(
                                "Twitch y YouTube: conecta tu cuenta en «Cuentas» y la clave se pone sola, o pégala aquí desde tu panel de creador.",
                                "Twitch and YouTube: connect your account in “Accounts” and the key is filled in for you, or paste it here from your creator dashboard.",
                            )),
                        )
                        .when_some(twitch.as_ref(), |el, draft| el.child(twitch::options(draft, vertical_on, on_vertical, live, cx))),
                )
                .footer(
                    DialogFooter::new()
                        .child(DialogClose::new().trigger(|b: Button| b.label(tr("Cancelar", "Cancel"))))
                        .child(DialogAction::new().child(Button::new("dest-ok").primary().label(tr("Guardar", "Save")))),
                )
                .on_ok(move |_, _, cx| {
                    let (name, server, key) =
                        (name2.read(cx).value().to_string(), server2.read(cx).value().to_string(), key2.read(cx).value().to_string());
                    let twitch = twitch2.as_ref().map(|t| *t.read(cx));
                    shell
                        .update(cx, |this, cx| {
                            if let Some(d) = this.config.destinations.iter_mut().find(|d| d.id == id) {
                                d.name = if name.trim().is_empty() { d.platform.label().to_string() } else { name.trim().to_string() };
                                d.server = server.trim().to_string();
                                d.key = key.trim().to_string();
                                d.enabled = d.enabled || !d.key.is_empty();
                                if let Some(t) = twitch {
                                    d.enhanced = t.enhanced;
                                    d.enhanced_vertical = t.dual;
                                    d.bandwidth_test = t.test;
                                }
                            }
                            this.save();
                            cx.notify();
                        })
                        .ok();
                    true
                })
        });
    }

    // ---------- Controles ----------

    fn toggle_stream(&mut self, cx: &mut Context<Self>) {
        if self.stats.streaming {
            self.engine.send(Command::StopStream);
        } else {
            // Cada destino, con el lienzo que le toca (todos el principal sin el vertical).
            let destinations = self
                .config
                .destinations
                .iter()
                .map(|d| {
                    // En modo prueba, la clave lleva `bandwidthtest=true`.
                    let mut d = d.for_stream();
                    d.canvas = self.config.dest_canvas(&d);
                    d
                })
                .collect();
            self.engine.send(Command::StartStream(destinations));
            self.chat.read(cx).stream_started();
        }
        cx.notify();
    }

    fn toggle_record(&mut self, cx: &mut Context<Self>) {
        if self.stats.recording {
            self.engine.send(Command::StopRecord);
        } else {
            self.engine.send(Command::StartRecord(self.config.output.record_dir.clone()));
        }
        cx.notify();
    }

    // ---------- Bot del chat ----------

    fn open_bot(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let editor = cx.new(|cx| BotEditor::new(self.config.bot.clone(), window, cx));
        self.bot_editor = Some(cx.subscribe(&editor, |this: &mut Self, editor, _: &BotEdited, cx| {
            this.config.bot = editor.read(cx).settings.clone();
            let settings = this.config.bot.clone();
            this.chat.update(cx, |chat, cx| {
                chat.set_bot_settings(&settings);
                cx.notify();
            });
            this.save();
        }));
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(tr("Bot del chat", "Chat bot"))
                .w(px(780.))
                .child(v_flex().max_h(px(560.)).pr_2().overflow_y_scrollbar().child(editor.clone()))
                .footer(DialogFooter::new().child(DialogClose::new().trigger(|b: Button| b.primary().label(tr("Hecho", "Done")))))
        });
    }

    // ---------- Ajustes ----------

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut field = |value: String, placeholder: &'static str, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).default_value(value).placeholder(placeholder))
        };
        let width = field(self.config.video.width.to_string(), "1920", cx);
        let height = field(self.config.video.height.to_string(), "1080", cx);
        let fps = field(self.config.video.fps.to_string(), "30", cx);
        let bitrate = field(self.config.output.video_bitrate_kbps.to_string(), "6000", cx);
        let audio_bitrate = field(self.config.output.audio_bitrate_kbps.to_string(), "160", cx);
        let record_dir = field(self.config.output.record_dir.clone(), tr("Carpeta de grabaciones", "Recordings folder"), cx);
        let vbitrate = field(self.config.vertical.bitrate_kbps.to_string(), "6000", cx);
        let vertical = cx.new(|_| (self.config.vertical.enabled, (self.config.vertical.width, self.config.vertical.height)));
        let shell = cx.entity().downgrade();
        let busy = self.stats.streaming || self.stats.recording;
        window.open_dialog(cx, move |dialog, _, cx| {
            let inputs = (width.clone(), height.clone(), fps.clone(), bitrate.clone(), audio_bitrate.clone(), record_dir.clone());
            let (vbitrate, vertical_state) = (vbitrate.clone(), vertical.clone());
            let (vertical_enabled, vsize) = *vertical.read(cx);
            let vertical_section = v_flex()
                .gap_2()
                .pt_2()
                .child(
                    h_flex()
                        .gap_2()
                        .child(Switch::new("vertical-on").checked(vertical_enabled).on_click({
                            let vertical = vertical.clone();
                            move |on: &bool, _, cx| {
                                let on = *on;
                                vertical.update(cx, |v, cx| {
                                    v.0 = on;
                                    cx.notify();
                                })
                            }
                        }))
                        .child(div().text_sm().child(tr("Lienzo vertical (TikTok, Instagram, Shorts)", "Vertical canvas (TikTok, Instagram, Shorts)"))),
                )
                .when(vertical_enabled, |el| {
                    el.child(h_flex().gap_1().flex_wrap().children(VERTICAL_RESOLUTIONS.iter().enumerate().map(|(ix, (w, h, label))| {
                        let (vertical, size) = (vertical.clone(), (*w, *h));
                        Button::new(("vertical-size", ix)).outline().small().label(*label).selected(vsize == size).on_click(move |_, _, cx| {
                            vertical.update(cx, |v, cx| {
                                v.1 = size;
                                cx.notify();
                            })
                        })
                    })))
                    .child(labelled(tr("Bitrate del vertical (kbps)", "Vertical bitrate (kbps)"), Input::new(&vbitrate)))
                    .child(div().text_xs().text_color(cx.theme().muted_foreground).child(tr(
                        "Se emite a la vez que el horizontal, con su propio codificador. Cada destino elige su lienzo con el botón de la pantalla o el móvil, y cada fuente se muestra u oculta en vertical con el del móvil. Las fuentes se colocan encajando su sitio del horizontal.",
                        "It's streamed alongside the landscape one, with its own encoder. Each destination picks its canvas with the screen or phone button, and each source is shown or hidden in vertical with the phone button. Sources are placed by fitting their landscape position.",
                    )))
                });
            let shell = shell.clone();
            dialog
                .title(tr("Ajustes", "Settings"))
                .w(px(520.))
                .child(
                    v_flex()
                        .gap_2()
                        .child(
                            h_flex()
                                .gap_2()
                                .child(div().flex_1().child(labelled(tr("Ancho", "Width"), Input::new(&width))))
                                .child(div().flex_1().child(labelled(tr("Alto", "Height"), Input::new(&height))))
                                .child(div().flex_1().child(labelled("FPS", Input::new(&fps)))),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .child(div().flex_1().child(labelled(tr("Bitrate de vídeo (kbps)", "Video bitrate (kbps)"), Input::new(&bitrate))))
                                .child(div().flex_1().child(labelled(tr("Bitrate de audio (kbps)", "Audio bitrate (kbps)"), Input::new(&audio_bitrate)))),
                        )
                        .child(labelled(tr("Carpeta de grabaciones", "Recordings folder"), Input::new(&record_dir)))
                        .child(vertical_section)
                        .when(busy, |el| {
                            el.child(div().text_xs().text_color(palette::warn()).child(tr(
                                "La resolución, los FPS y el lienzo vertical se aplican al terminar la emisión o la grabación en marcha.",
                                "Resolution, FPS and the vertical canvas apply once the current stream or recording ends.",
                            )))
                        }),
                )
                .footer(
                    DialogFooter::new()
                        .child(DialogClose::new().trigger(|b: Button| b.label(tr("Cancelar", "Cancel"))))
                        .child(DialogAction::new().child(Button::new("settings-ok").primary().label(tr("Guardar", "Save")))),
                )
                .on_ok(move |_, _, cx| {
                    let number = |state: &Entity<InputState>, min: u32, max: u32, cx: &App| {
                        state.read(cx).value().trim().parse::<u32>().ok().filter(|v| (min..=max).contains(v))
                    };
                    let (w, h, f, b, a, dir) = (
                        number(&inputs.0, 320, 7680, cx),
                        number(&inputs.1, 180, 4320, cx),
                        number(&inputs.2, 1, 120, cx),
                        number(&inputs.3, 200, 100_000, cx),
                        number(&inputs.4, 64, 320, cx),
                        inputs.5.read(cx).value().trim().to_string(),
                    );
                    let vb = number(&vbitrate, 200, 100_000, cx);
                    let (venabled, (vw, vh)) = *vertical_state.read(cx);
                    shell
                        .update(cx, |this, cx| {
                            if let Some(w) = w { this.config.video.width = w - w % 2 }
                            if let Some(h) = h { this.config.video.height = h - h % 2 }
                            if let Some(f) = f { this.config.video.fps = f }
                            if let Some(b) = b { this.config.output.video_bitrate_kbps = b }
                            if let Some(a) = a { this.config.output.audio_bitrate_kbps = a }
                            if !dir.is_empty() { this.config.output.record_dir = dir }
                            this.config.vertical.enabled = venabled;
                            (this.config.vertical.width, this.config.vertical.height) = (vw, vh);
                            if let Some(vb) = vb { this.config.vertical.bitrate_kbps = vb }
                            // Cada fuente recibe su sitio en vertical la primera vez.
                            this.config.ensure_vertical_layouts();
                            this.engine.send(Command::Video(this.config.video.clone(), this.config.output.clone(), this.config.vertical.clone()));
                            this.engine.send(Command::Audio(this.config.audio.clone(), this.config.output.clone()));
                            // Las fuentes se colocan respecto al lienzo: que la escena vuelva a cargarse.
                            this.scene_changed(cx);
                        })
                        .ok();
                    true
                })
        });
    }

    // ---------- Paneles ----------

    fn render_scenes(&self, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let active = self.config.active_scene;
        let can_remove = self.config.regular_scenes().count() > 1;
        let rows = self.config.regular_scenes().enumerate().map(|(ix, scene)| {
            let id = scene.id;
            let on = id == active;
            h_flex()
                .id(("scene", ix))
                .h(px(28.))
                .px_2()
                .gap_2()
                .rounded(px(6.))
                .cursor_pointer()
                .when(on, |el| el.bg(theme.secondary).text_color(palette::accent()))
                .hover(|el| el.bg(theme.secondary_hover))
                .on_click(cx.listener(move |this, _, _, cx| this.select_scene(ix, cx)))
                .child(div().flex_1().text_sm().truncate().child(scene.name.clone()))
                .child(div().text_xs().text_color(theme.muted_foreground).child(if ix < 9 { format!("Ctrl+{}", ix + 1) } else { String::new() }))
                .when(can_remove, |el| {
                    el.child(
                        Button::new(("scene-del", ix))
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .on_click(cx.listener(move |this, _, _, cx| this.remove_scene(id, cx))),
                    )
                })
        });
        let add = Button::new("scene-add")
            .ghost()
            .xsmall()
            .icon(IconName::Plus)
            .tooltip(tr("Nueva escena", "New scene"))
            .on_click(cx.listener(|this, _, _, cx| this.add_scene(cx)));
        panel("Escenas", "Scenes", add, v_flex().size_full().p_1().gap_0p5().overflow_y_scrollbar().children(rows), cx)
    }

    fn render_sources(&self, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let weak = cx.entity().downgrade();
        let add = Button::new("source-add").ghost().xsmall().icon(IconName::Plus).tooltip(tr("Añadir fuente", "Add source")).dropdown_menu(
            move |mut menu, _, _| {
                let item = |label: String, icon_name: &'static str, weak: WeakEntity<Shell>, f: fn(&mut Shell, &mut Context<Shell>)| {
                    PopupMenuItem::new(label).icon(icon(icon_name).mr_1()).on_click(move |_, _, cx| {
                        weak.update(cx, |this, cx| f(this, cx)).ok();
                    })
                };
                let market = {
                    let weak = weak.clone();
                    PopupMenuItem::new(tr("Marketplace de overlays…", "Overlay marketplace…")).icon(icon("sparkles").mr_1()).on_click(
                        move |_, _, cx| {
                            cx.open_url(MARKETPLACE_URL);
                            weak.update(cx, |_, cx| cx.notify()).ok();
                        },
                    )
                };
                menu = menu.item(market).separator();
                menu = menu.item(item(tr("Pantalla principal", "Main display").to_string(), "monitor", weak.clone(), |this, cx| this.add_display(cx)));
                for d in ::platform::display::displays().into_iter().filter(|d| !d.primary) {
                    let weak = weak.clone();
                    let kind = SourceKind::Display { display_id: d.id as u32, show_cursor: true, uuid: Some(d.device.clone()) };
                    let name = d.name.clone();
                    menu = menu.item(PopupMenuItem::new(trf!("Pantalla: {name}", "Display: {name}")).icon(icon("monitor").mr_1()).on_click(
                        move |_, _, cx| {
                            let (name, kind) = (name.clone(), kind.clone());
                            weak.update(cx, |this, cx| this.add_source(name, kind, cx)).ok();
                        },
                    ));
                }
                for w in ::platform::display::windows().into_iter().filter(|w| !w.minimized).take(12) {
                    let weak = weak.clone();
                    let kind = SourceKind::Window { window_id: w.id as u32, title: w.title.clone() };
                    let title = w.title.clone();
                    menu = menu.item(PopupMenuItem::new(trf!("Ventana: {title}", "Window: {title}")).icon(icon("window").mr_1()).on_click(
                        move |_, _, cx| {
                            let (title, kind) = (title.clone(), kind.clone());
                            weak.update(cx, |this, cx| this.add_source(title, kind, cx)).ok();
                        },
                    ));
                }
                for c in ::platform::camera::cameras() {
                    let weak = weak.clone();
                    let kind = SourceKind::Camera { device_id: c.id.clone(), mode: Default::default(), audio: Default::default() };
                    let name = c.name.clone();
                    menu = menu.item(PopupMenuItem::new(trf!("Dispositivo de captura de vídeo: {name}", "Video capture device: {name}")).icon(icon("camera").mr_1()).on_click(
                        move |_, _, cx| {
                            let (name, kind) = (name.clone(), kind.clone());
                            weak.update(cx, |this, cx| this.add_source(name, kind, cx)).ok();
                        },
                    ));
                }
                menu = menu.separator();
                for (label, icon_name, kind) in sources::menu() {
                    let weak = weak.clone();
                    menu = menu.item(PopupMenuItem::new(label).icon(icon(icon_name).mr_1()).on_click(move |_, window, cx| {
                        weak.update(cx, |this, cx| this.edit_card(None, kind(), window, cx)).ok();
                    }));
                }
                menu.separator()
                    .item(item(tr("Imagen…", "Image…").to_string(), "image", weak.clone(), |this, cx| this.pick_image(cx)))
                    .item(item(tr("Vídeo…", "Video…").to_string(), "film", weak.clone(), |this, cx| this.pick_video(cx)))
                    .item({
                        let weak = weak.clone();
                        PopupMenuItem::new(tr("Navegador…", "Browser…")).icon(Icon::new(IconName::Globe).mr_1()).on_click(move |_, window, cx| {
                            weak.update(cx, |this, cx| this.edit_browser(None, window, cx)).ok();
                        })
                    })
                    .item(item("Color".to_string(), "layers", weak.clone(), |this, cx| {
                        this.add_source("Color".into(), SourceKind::Color { rgb: 0x070B14 }, cx)
                    }))
            },
        );
        let selected = self.selected_source;
        let vertical_on = self.config.vertical.enabled;
        let unsupported = &self.stats.unsupported;
        let count = self.config.active_scene().sources.len();
        let rows: Vec<AnyElement> = self
            .config
            .active_scene()
            .sources
            .iter()
            .enumerate()
            .rev()
            .map(|(ix, source)| {
                let id = source.id;
                let on = selected == Some(id);
                let support = unsupported.iter().find(|(sid, _)| *sid == id).map(|(_, s)| *s);
                // Cuenta atrás: ¿en marcha? (para su botón de empezar y pausar).
                let timer = match &source.kind {
                    SourceKind::Countdown(c) if c.is_timer() => Some(c.is_running(crate::config::now_ms())),
                    _ => None,
                };
                let kind_label = kind_label(&source.kind);
                h_flex()
                    .id(("source", ix))
                    .h(px(30.))
                    .px_2()
                    .gap_2()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(on, |el| el.bg(theme.secondary))
                    .hover(|el| el.bg(theme.secondary_hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected_source = Some(id);
                        cx.notify();
                    }))
                    .child(
                        Button::new(("source-eye", ix))
                            .ghost()
                            .xsmall()
                            .icon(if source.visible { IconName::Eye } else { IconName::EyeOff })
                            .when(vertical_on, |b| b.tooltip(tr("Visible en horizontal", "Visible in landscape")))
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle_source_visible(id, cx))),
                    )
                    .when(vertical_on, |el| {
                        let shown = source.layout(Canvas::Vertical).visible;
                        el.child(
                            Button::new(("source-vertical", ix))
                                .ghost()
                                .xsmall()
                                .icon(icon("smartphone").when(!shown, |i| i.text_color(theme.muted_foreground.opacity(0.5))))
                                .tooltip(if shown { tr("Visible en vertical", "Visible in vertical") } else { tr("Oculta en vertical", "Hidden in vertical") })
                                .on_click(cx.listener(move |this, _, _, cx| this.toggle_source_vertical(id, cx))),
                        )
                    })
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_sm().truncate().when(!source.visible, |el| el.text_color(theme.muted_foreground)).child(source.name.clone()))
                            .child(div().text_xs().text_color(theme.muted_foreground).truncate().child(kind_label)),
                    )
                    .when_some(support, |el, support| {
                        let (text, color) = match support {
                            SourceSupport::NotYet => (tr("Pronto en Windows", "Coming to Windows"), theme.muted_foreground),
                            SourceSupport::Missing => (tr("No encontrada", "Not found"), palette::warn()),
                            SourceSupport::Failed => (tr("Error", "Error"), palette::live()),
                        };
                        el.child(div().text_xs().text_color(color).child(text))
                    })
                    .when_some(timer, |el, running| {
                        el.child(
                            Button::new(("source-timer", ix))
                                .ghost()
                                .xsmall()
                                .icon(icon(if running { "pause" } else { "play" }))
                                .tooltip(if running { tr("Pausar", "Pause") } else { tr("Empezar", "Start") })
                                .on_click(cx.listener(move |this, _, _, cx| this.toggle_countdown(id, cx))),
                        )
                        .child(
                            Button::new(("source-timer-reset", ix))
                                .ghost()
                                .xsmall()
                                .icon(icon("rotate-ccw"))
                                .tooltip(tr("Reiniciar", "Reset"))
                                .on_click(cx.listener(move |this, _, _, cx| this.reset_countdown(id, cx))),
                        )
                    })
                    .when(matches!(source.kind, SourceKind::Browser(_)) || sources::editable(&source.kind), |el| {
                        let browser = matches!(source.kind, SourceKind::Browser(_));
                        el.child(
                            Button::new(("source-edit", ix))
                                .ghost()
                                .xsmall()
                                .icon(icon("pencil"))
                                .tooltip(tr("Editar", "Edit"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if browser {
                                        this.edit_browser(Some(id), window, cx);
                                    } else {
                                        let kind = this.config.active_scene().sources.iter().find(|s| s.id == id).map(|s| s.kind.clone());
                                        if let Some(kind) = kind {
                                            this.edit_card(Some(id), kind, window, cx);
                                        }
                                    }
                                })),
                        )
                    })
                    .child(
                        Button::new(("source-up", ix))
                            .ghost()
                            .xsmall()
                            .icon(IconName::ArrowUp)
                            .disabled(ix + 1 >= count)
                            .on_click(cx.listener(move |this, _, _, cx| this.move_source(id, 1, cx))),
                    )
                    .child(
                        Button::new(("source-down", ix))
                            .ghost()
                            .xsmall()
                            .icon(IconName::ArrowDown)
                            .disabled(ix == 0)
                            .on_click(cx.listener(move |this, _, _, cx| this.move_source(id, -1, cx))),
                    )
                    .child(
                        Button::new(("source-del", ix))
                            .ghost()
                            .xsmall()
                            .icon(IconName::Delete)
                            .on_click(cx.listener(move |this, _, _, cx| this.remove_source(id, cx))),
                    )
                    .into_any_element()
            })
            .collect();
        let body = if rows.is_empty() {
            v_flex().size_full().items_center().justify_center().gap_1().text_color(theme.muted_foreground).text_sm()
                .child(tr("Sin fuentes", "No sources"))
                .child(div().text_xs().child(tr("Pulsa + para capturar la pantalla, una ventana o la cámara", "Press + to capture the screen, a window or the camera")))
                .into_any_element()
        } else {
            v_flex().size_full().p_1().gap_0p5().overflow_y_scrollbar().children(rows).into_any_element()
        };
        panel("Fuentes", "Sources", add, body, cx)
    }

    fn render_mixer(&self, cx: &mut Context<Self>) -> Div {
        let (muted_bg, secondary, muted_fg) = {
            let t = cx.theme();
            (t.muted, t.secondary, t.muted_foreground)
        };
        let audio = self.config.audio.clone();
        let levels = self.stats.levels;
        let row = |ix: usize, label: &'static str, enabled: bool, muted: bool, level_db: f32, slider: &Entity<SliderState>, cx: &mut Context<Self>| {
            let on_enable = cx.listener(move |this: &mut Self, on: &bool, _, cx| {
                if ix == 0 { this.config.audio.mic_enabled = *on } else { this.config.audio.system_enabled = *on }
                this.audio_changed(cx);
            });
            let on_mute = cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                if ix == 0 { this.config.audio.mic_muted = !this.config.audio.mic_muted } else { this.config.audio.system_muted = !this.config.audio.system_muted }
                this.audio_changed(cx);
            });
            let fraction = ((level_db + 60.) / 60.).clamp(0., 1.);
            let color = if level_db > -3. { palette::live() } else if level_db > -12. { palette::warn() } else { palette::ok() };
            v_flex()
                .gap_1()
                .p_2()
                .rounded(px(8.))
                .bg(muted_bg)
                .child(
                    h_flex()
                        .gap_2()
                        .child(Switch::new(("mixer-on", ix)).small().checked(enabled).on_change(on_enable))
                        .child(div().flex_1().text_sm().child(label))
                        .child(
                            Button::new(("mixer-mute", ix))
                                .ghost()
                                .xsmall()
                                .icon(icon(if muted { "volume-off" } else { "volume" }))
                                .tooltip(if muted { tr("Activar sonido", "Unmute") } else { tr("Silenciar", "Mute") })
                                .on_click(on_mute),
                        ),
                )
                .child(
                    div().h(px(6.)).w_full().rounded_full().bg(secondary).child(
                        div().h_full().rounded_full().w(relative(if enabled && !muted { fraction } else { 0. })).bg(color),
                    ),
                )
                .child(h_flex().gap_2().child(div().flex_1().child(Slider::new(slider))).child(
                    div().w(px(40.)).text_xs().text_color(muted_fg).child(format!("{:.0} %", slider.read(cx).value().start() * 100.)),
                ))
        };
        let mic = row(0, tr("Micrófono", "Microphone"), audio.mic_enabled, audio.mic_muted, levels[0], &self.mic_volume, cx);
        let system = row(1, tr("Sonido del sistema", "System audio"), audio.system_enabled, audio.system_muted, levels[1], &self.system_volume, cx);
        panel("Mezclador de audio", "Audio mixer", div(), v_flex().size_full().p_1().gap_1().overflow_y_scrollbar().child(mic).child(system), cx)
    }

    fn render_destinations(&self, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let live = &self.stats.destinations;
        let vertical_on = self.config.vertical.enabled;
        let streaming = self.stats.streaming;
        let rows = self.config.destinations.iter().enumerate().map(|(ix, dest)| {
            let id = dest.id;
            let vertical = vertical_on && dest.canvas == Canvas::Vertical;
            let info = live.iter().find(|d| d.id == id);
            // Twitch con Enhanced Broadcasting lleva sus propios codificadores.
            let enhanced = dest.uses_enhanced(&self.config);
            let enhanced_state = if enhanced && streaming { self.stats.enhanced.clone() } else { None };
            let on_air = if dest.test_mode() { tr("Prueba (no público)", "Test (not public)") } else { tr("En directo", "Live") };
            let (dot, status) = match info.map(|d| &d.state) {
                Some(DestState::Live) => {
                    let kbps = info.map_or(0, |d| d.kbps);
                    match &enhanced_state {
                        Some(EnhancedState::Active { summary, .. }) => (palette::ok(), format!("{on_air} · {summary} · {kbps} kbps")),
                        Some(EnhancedState::Fallback(_)) => {
                            (palette::warn(), trf!("{on_air} · {kbps} kbps · sin Enhanced", "{on_air} · {kbps} kbps · no Enhanced"))
                        }
                        _ => (palette::ok(), format!("{on_air} · {kbps} kbps")),
                    }
                }
                Some(DestState::Connecting) if enhanced_state == Some(EnhancedState::Preparing) => {
                    (palette::warn(), tr("Pidiendo calidades a Twitch…", "Asking Twitch for qualities…").to_string())
                }
                Some(DestState::Connecting) => (palette::warn(), tr("Conectando…", "Connecting…").to_string()),
                Some(DestState::Reconnecting { attempt, .. }) => (palette::warn(), trf!("Reconectando ({attempt})", "Reconnecting ({attempt})")),
                Some(DestState::Failed(e)) => (palette::live(), e.clone()),
                Some(DestState::Stopped) => (theme.muted_foreground, tr("Detenido", "Stopped").to_string()),
                None if dest.key.is_empty() => (theme.muted_foreground, tr("Sin clave de emisión", "No stream key").to_string()),
                None if dest.test_mode() => (palette::warn(), tr("Listo · modo prueba", "Ready · test mode").to_string()),
                None if enhanced => (theme.muted_foreground, tr("Listo · Enhanced Broadcasting", "Ready · Enhanced Broadcasting").to_string()),
                None => (theme.muted_foreground, dest.server.clone()),
            };
            h_flex()
                .id(("dest", ix))
                .h(px(40.))
                .px_2()
                .gap_2()
                .rounded(px(6.))
                .cursor_pointer()
                .hover(|el| el.bg(theme.secondary_hover))
                .on_click(cx.listener(move |this, _, window, cx| this.edit_destination(id, window, cx)))
                .child(
                    Switch::new(("dest-on", ix))
                        .small()
                        .checked(dest.enabled)
                        .on_change(cx.listener(move |this, on: &bool, _, cx| this.set_destination_enabled(id, *on, cx))),
                )
                .child(div().size(px(8.)).rounded_full().bg(dot).flex_none())
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_sm().truncate().child(dest.name.clone()))
                        .child(div().text_xs().text_color(theme.muted_foreground).truncate().child(status)),
                )
                .when(vertical_on, |el| {
                    el.child(
                        Button::new(("dest-canvas", ix))
                            .ghost()
                            .xsmall()
                            .icon(icon(if vertical { "smartphone" } else { "monitor" }))
                            .disabled(streaming)
                            .tooltip(if vertical {
                                tr("Recibe el lienzo vertical (pulsa para el horizontal)", "Gets the vertical canvas (click for landscape)")
                            } else {
                                tr("Recibe el lienzo horizontal (pulsa para el vertical)", "Gets the landscape canvas (click for vertical)")
                            })
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle_destination_canvas(id, cx))),
                    )
                })
                .child(
                    Button::new(("dest-edit", ix))
                        .ghost()
                        .xsmall()
                        .icon(icon("pencil"))
                        .on_click(cx.listener(move |this, _, window, cx| this.edit_destination(id, window, cx))),
                )
                .child(
                    Button::new(("dest-del", ix))
                        .ghost()
                        .xsmall()
                        .icon(IconName::Delete)
                        .on_click(cx.listener(move |this, _, _, cx| this.remove_destination(id, cx))),
                )
        });
        let add = Button::new("dest-add")
            .ghost()
            .xsmall()
            .icon(IconName::Plus)
            .tooltip(tr("Añadir destino RTMP", "Add RTMP destination"))
            .on_click(cx.listener(|this, _, window, cx| this.add_destination(window, cx)));
        let accounts = Button::new("dest-accounts")
            .ghost()
            .xsmall()
            .label(tr("Cuentas", "Accounts"))
            .tooltip(tr("Conectar Twitch y YouTube", "Connect Twitch & YouTube"))
            .on_click(cx.listener(|this, _, window, cx| this.open_accounts(window, cx)));
        panel("Destinos", "Destinations", h_flex().gap_1().child(accounts).child(add), v_flex().size_full().p_1().gap_0p5().overflow_y_scrollbar().children(rows), cx)
    }

    fn render_controls(&self, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let stats = &self.stats;
        let stream = if stats.streaming {
            Button::new("stream").danger().label(trf!("Detener emisión  {}", "Stop streaming  {}", format_clock(stats.stream_secs)))
        } else {
            Button::new("stream").primary().icon(icon("radio")).label(tr("Emitir", "Go live"))
        }
        .w_full()
        .disabled(!stats.streaming && !self.config.destinations.iter().any(|d| d.enabled))
        .on_click(cx.listener(|this, _, _, cx| this.toggle_stream(cx)));
        let record = if stats.recording {
            Button::new("record").danger().label(trf!("Detener grabación  {}", "Stop recording  {}", format_clock(stats.record_secs)))
        } else {
            Button::new("record").outline().icon(icon("record")).label(tr("Grabar", "Record"))
        }
        .w_full()
        .on_click(cx.listener(|this, _, _, cx| this.toggle_record(cx)));
        let line = |label: &'static str, value: String| {
            h_flex().justify_between().text_xs().child(div().text_color(theme.muted_foreground).child(label)).child(div().child(value))
        };
        let encoder = if stats.encoder.is_empty() {
            tr("En espera", "Idle").to_string()
        } else {
            format!("{} · {}", stats.encoder, if stats.hardware { "GPU" } else { "CPU" })
        };
        let body = v_flex()
            .size_full()
            .p_2()
            .gap_2()
            .child(stream)
            .child(record)
            .child(
                v_flex()
                    .gap_1()
                    .p_2()
                    .rounded(px(8.))
                    .bg(theme.muted)
                    .child(line(tr("Codificador", "Encoder"), encoder))
                    .child(line("Vídeo", format!("{}×{} · {} fps", self.config.video.width, self.config.video.height, self.config.video.fps)))
                    .child(line("Bitrate", format!("{} kbps", if stats.kbps > 0 { stats.kbps } else { self.config.output.video_bitrate_kbps })))
                    .when(stats.recording, |el| el.child(line(tr("Grabación", "Recording"), format_bytes(stats.record_bytes))))
                    .when_some(stats.record_path.clone(), |el, path| {
                        el.child(div().text_xs().text_color(theme.muted_foreground).truncate().child(path))
                    }),
            )
            .child(
                Button::new("open-folder")
                    .ghost()
                    .xsmall()
                    .icon(IconName::FolderOpen)
                    .label(tr("Carpeta de grabaciones", "Recordings folder"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.reveal_path(std::path::Path::new(&this.config.output.record_dir));
                    })),
            );
        let settings = Button::new("settings")
            .ghost()
            .xsmall()
            .icon(IconName::Settings)
            .tooltip(tr("Ajustes", "Settings"))
            .on_click(cx.listener(|this, _, window, cx| this.open_settings(window, cx)));
        panel("Controles", "Controls", settings, body, cx)
    }

    fn render_title_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let stats = &self.stats;
        TitleBar::new()
            .h(px(TOP_HEIGHT))
            .bg(theme.title_bar)
            .border_b_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .gap_2()
                    .child(div().font_bold().text_sm().child("Super Stream"))
                    .child(div().text_xs().px_1p5().rounded(px(4.)).bg(theme.secondary).text_color(palette::accent()).child("WINDOWS"))
                    .child(div().text_color(theme.muted_foreground).text_xs().child("/"))
                    .child(div().text_sm().text_color(theme.muted_foreground).child(self.config.active_scene().name.clone())),
            )
            .child(
                h_flex()
                    .gap_2()
                    .pr_3()
                    .when(self.has_accounts(), |el| {
                        el.child(
                            Button::new("title-chat")
                                .ghost()
                                .xsmall()
                                .label(tr("Chat", "Chat"))
                                .selected(self.config.ui.twitch_panel)
                                .tooltip(tr("Mostrar u ocultar el chat", "Show or hide the chat"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.config.ui.twitch_panel = !this.config.ui.twitch_panel;
                                    this.save();
                                    cx.notify();
                                })),
                        )
                    })
                    .child(
                        Button::new("title-accounts")
                            .ghost()
                            .xsmall()
                            .label(self.accounts_label())
                            .on_click(cx.listener(|this, _, window, cx| this.open_accounts(window, cx))),
                    )
                    .when(stats.streaming, |el| el.child(badge(trf!("EN VIVO  {}", "LIVE  {}", format_clock(stats.stream_secs)), palette::live())))
                    .when(stats.recording, |el| el.child(badge(format!("REC  {}", format_clock(stats.record_secs)), palette::live())))
                    .child(div().text_xs().text_color(theme.muted_foreground).child(format!("{}×{}", self.config.video.width, self.config.video.height))),
            )
            .into_any_element()
    }

    fn render_preview(&self, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let (cw, ch) = (self.config.video.width.max(1) as f32, self.config.video.height.max(1) as f32);
        div().flex_1().min_w_0().h_full().p_3().flex().items_center().justify_center().bg(theme.background).child(
            div()
                .max_h_full()
                .max_w_full()
                .flex_1()
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .child(match &self.preview {
                    Some(image) => self.render_stage(image.clone(), cx),
                    None => v_flex()
                        .w(px(480.))
                        .h(px(480. * ch / cw))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(theme.border)
                        .items_center()
                        .justify_center()
                        .gap_1()
                        .text_color(theme.muted_foreground)
                        .text_sm()
                        .child(if self.stats.error.is_some() { tr("El motor no pudo arrancar", "The engine could not start") } else { tr("Preparando el lienzo…", "Preparing the canvas…") })
                        .when_some(self.stats.error.clone(), |el, e| el.child(div().text_xs().text_color(palette::live()).child(e)))
                        .into_any_element(),
                }),
        )
    }

    fn render_status(&self, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let stats = &self.stats;
        let dropped: u64 = stats.destinations.iter().map(|d| d.dropped).sum::<u64>() + stats.record_dropped;
        h_flex()
            .h(px(STATUS_HEIGHT))
            .flex_none()
            .px_3()
            .gap_4()
            .text_xs()
            .text_color(theme.muted_foreground)
            .border_t_1()
            .border_color(theme.border)
            .child(if stats.adapter.is_empty() { tr("GPU: buscando…", "GPU: looking…").to_string() } else { format!("GPU: {}", stats.adapter) })
            .child(format!("{:.0} fps", stats.fps))
            .when(stats.kbps > 0, |el| el.child(format!("{} kbps", stats.kbps)))
            .when(dropped > 0, |el| el.child(div().text_color(palette::warn()).child(trf!("{dropped} frames perdidos", "{dropped} dropped frames"))))
            .when(!stats.capture_supported && !stats.adapter.is_empty(), |el| {
                el.child(div().text_color(palette::warn()).child(tr("Este Windows no permite capturar pantalla (hace falta Windows 10 1903 o posterior)", "This Windows cannot capture the screen (Windows 10 1903 or later is needed)")))
            })
            .child(div().flex_1())
            .when_some(stats.error.clone(), |el, e| el.child(div().text_color(palette::live()).truncate().child(e)))
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let available = f32::from(window.viewport_size().width) - COLUMN_GAP;
        let widths = initial_widths(&self.config.ui.dock_columns, available);
        let panels = [
            self.render_scenes(cx),
            self.render_sources(cx),
            self.render_mixer(cx),
            self.render_destinations(cx),
            self.render_controls(cx),
        ];
        let title_bar = self.render_title_bar(cx);
        let preview = self.render_preview(cx);
        let status = self.render_status(cx);
        let chat_visible = self.chat_visible();
        let theme = cx.theme();
        v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .key_context("SuperStream")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &ToggleStream, _, cx| this.toggle_stream(cx)))
            .on_action(cx.listener(|this, _: &ToggleRecord, _, cx| this.toggle_record(cx)))
            .on_action(cx.listener(|this, _: &Scene1, _, cx| this.select_scene(0, cx)))
            .on_action(cx.listener(|this, _: &Scene2, _, cx| this.select_scene(1, cx)))
            .on_action(cx.listener(|this, _: &Scene3, _, cx| this.select_scene(2, cx)))
            .on_action(cx.listener(|this, _: &Scene4, _, cx| this.select_scene(3, cx)))
            .on_action(cx.listener(|this, _: &Scene5, _, cx| this.select_scene(4, cx)))
            .on_action(cx.listener(|this, _: &Scene6, _, cx| this.select_scene(5, cx)))
            .on_action(cx.listener(|this, _: &Scene7, _, cx| this.select_scene(6, cx)))
            .on_action(cx.listener(|this, _: &Scene8, _, cx| this.select_scene(7, cx)))
            .on_action(cx.listener(|this, _: &Scene9, _, cx| this.select_scene(8, cx)))
            .child(title_bar)
            .child(
                h_flex().flex_1().min_h_0().w_full().child(preview).when(chat_visible, |el| {
                    el.child(div().flex_none().w(px(CHAT_WIDTH)).h_full().border_l_1().border_color(theme.border).child(self.chat.clone()))
                }),
            )
            .child(status)
            .child(
                div()
                    .h(px(DOCK_HEIGHT))
                    .flex_none()
                    .w_full()
                    .px(px(COLUMN_GAP / 2.))
                    .py_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(
                        h_resizable("dock-columns")
                            .with_state(&self.columns)
                            .children(panels.into_iter().enumerate().map(|(ix, body)| column(ix, widths[ix], v_flex().size_full().child(body)))),
                    ),
            )
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        self.engine.shutdown();
    }
}

fn initial_widths(saved: &[f32], available: f32) -> [Option<f32>; 5] {
    if saved.len() != COLUMNS.len() || saved.iter().any(|w| !w.is_finite() || *w <= 0.) {
        return COLUMNS.each_ref().map(|c| c.default);
    }
    let width = |ix: usize| saved[ix].clamp(COLUMNS[ix].min, COLUMNS[ix].max);
    let fixed: f32 = (0..COLUMNS.len()).filter(|&ix| COLUMNS[ix].fixed).map(width).sum();
    let flexible: f32 = (0..COLUMNS.len()).filter(|&ix| !COLUMNS[ix].fixed).map(width).sum();
    let scale = ((available - fixed) / flexible).max(0.);
    std::array::from_fn(|ix| {
        let c = &COLUMNS[ix];
        Some(if c.fixed { width(ix) } else { (width(ix) * scale).max(c.min) })
    })
}

fn column(ix: usize, width: Option<f32>, content: Div) -> ResizablePanel {
    let c = &COLUMNS[ix];
    resizable_panel()
        .px(px(COLUMN_GAP / 2.))
        .size_range(px(c.min)..px(c.max))
        .when_some(width, |panel, w| panel.size(px(w)))
        .when(c.fixed, |panel| panel.fixed())
        .child(content.flex_1())
}

/// Cabecera de panel idéntica a la de macOS: título en mayúsculas y acciones a la derecha.
fn panel(title: &'static str, title_en: &'static str, actions: impl IntoElement, body: impl IntoElement, cx: &App) -> Div {
    let theme = cx.theme();
    v_flex()
        .h_full()
        .min_w_0()
        .overflow_hidden()
        .child(
            h_flex()
                .flex_none()
                .h(px(28.))
                .pl_3()
                .pr_1()
                .justify_between()
                .child(div().text_xs().font_semibold().text_color(theme.muted_foreground).child(tr(title, title_en).to_uppercase()))
                .child(actions),
        )
        .child(div().flex_1().min_h_0().child(body))
}

fn badge(text: String, color: Hsla) -> Div {
    h_flex().h(px(22.)).px_2().rounded(px(5.)).bg(color).text_xs().font_bold().text_color(gpui_kit::white()).child(text)
}

fn labelled(label: &'static str, input: Input) -> Div {
    v_flex().gap_1().child(div().text_xs().text_color(gpui_kit::rgb(0x8291AD)).child(label)).child(input)
}

fn kind_label(kind: &SourceKind) -> &'static str {
    match kind {
        SourceKind::Display { .. } => tr("Pantalla", "Display"),
        SourceKind::Window { .. } => tr("Ventana", "Window"),
        SourceKind::Camera { .. } => tr("Dispositivo de captura de vídeo", "Video capture device"),
        SourceKind::Image { .. } => tr("Imagen", "Image"),
        SourceKind::Video { .. } => tr("Vídeo", "Video"),
        SourceKind::Color { .. } => "Color",
        SourceKind::Text { .. } => tr("Texto", "Text"),
        SourceKind::Countdown(_) => tr("Cuenta atrás", "Countdown"),
        SourceKind::Chat(_) => tr("Chat individual", "Chat message"),
        SourceKind::ChatFeed(_) => "Chat",
        SourceKind::Browser(_) => tr("Navegador", "Browser"),
        SourceKind::TwitchAlerts(_) => tr("Alertas de Twitch", "Twitch alerts"),
    }
}

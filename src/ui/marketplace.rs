//! Marketplace de overlays: un catálogo JSON publicado en la web de Super Stream
//! (ver `docs/MARKETPLACE.md`) con packs de escenas, alertas y chats. Cada pack
//! que tenga páginas se añade como fuente de navegador en un clic; los demás se
//! abren en el navegador para descargarlos o instalarlos en StreamElements.
//!
//! El catálogo es el mismo que ve la web y que podría leer cualquier otro motor
//! con fuente de navegador (OBS, una versión para Windows): no sabe nada de macOS.

use super::main_view::MainView;
use super::{AppIcon, palette};
use crate::config::{BrowserSource, SourceKind};
use crate::i18n::tr;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogClose, DialogFooter};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, IconName, Sizable as _, StyledExt as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::Arc;

/// Dónde vive el catálogo publicado. `SUPERSTREAM_MARKETPLACE_URL` lo cambia
/// (para probar uno local antes de publicarlo).
const CATALOG_URL: &str = "https://alejox.github.io/super-stream/marketplace/catalog.json";
/// Versión del formato que entiende esta app.
const FORMAT_VERSION: u32 = 1;

pub fn catalog_url() -> String {
    std::env::var("SUPERSTREAM_MARKETPLACE_URL").ok().filter(|u| !u.trim().is_empty()).unwrap_or_else(|| CATALOG_URL.into())
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Catalog {
    pub version: u32,
    pub updated: String,
    /// Las URL relativas del catálogo se resuelven contra ésta.
    pub base: String,
    pub packs: Vec<Pack>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(default)]
pub struct Pack {
    pub id: String,
    pub name: String,
    pub author: String,
    /// `scenes`, `alerts`, `chat`, `pack`… sólo para mostrar y filtrar.
    pub kind: String,
    pub description: String,
    pub preview: String,
    pub page: String,
    pub download: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// Páginas que se añaden como fuente de navegador. Vacío: sólo descarga.
    pub sources: Vec<PackSource>,
    pub works_with: Vec<String>,
    pub tags: Vec<String>,
}

impl Default for Pack {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            author: String::new(),
            kind: String::new(),
            description: String::new(),
            preview: String::new(),
            page: String::new(),
            download: String::new(),
            width: 1920,
            height: 1080,
            fps: 30,
            sources: Vec::new(),
            works_with: Vec::new(),
            tags: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct PackSource {
    pub name: String,
    pub url: String,
}

impl Catalog {
    /// Lee el JSON y comprueba que el formato sea uno que esta app entienda.
    pub fn parse(json: &[u8]) -> anyhow::Result<Self> {
        let catalog: Catalog = serde_json::from_slice(json)?;
        if catalog.version > FORMAT_VERSION {
            anyhow::bail!(
                "{}",
                trf!(
                    "El catálogo usa un formato más nuevo ({}): actualiza Super Stream.",
                    "The catalog uses a newer format ({}): update Super Stream.",
                    catalog.version
                )
            );
        }
        Ok(catalog)
    }

    /// Una URL del catálogo, absoluta: las relativas se resuelven contra `base`
    /// (o contra la carpeta del propio catálogo si no hay `base`).
    pub fn resolve(&self, url: &str, catalog_url: &str) -> String {
        if url.is_empty() || url.contains("://") {
            return url.to_string();
        }
        let base = if self.base.is_empty() {
            match catalog_url.rfind('/') {
                Some(ix) => &catalog_url[..=ix],
                None => "",
            }
        } else {
            &self.base
        };
        let base = base.trim_end_matches('/');
        format!("{base}/{}", url.trim_start_matches('/'))
    }

    pub fn kind_label(kind: &str) -> &'static str {
        match kind {
            "scenes" => tr("Escenas", "Scenes"),
            "alerts" => tr("Alertas", "Alerts"),
            "chat" => "Chat",
            "pack" => "Pack",
            _ => tr("Overlay", "Overlay"),
        }
    }
}

/// Estado de la descarga del catálogo.
enum Load {
    Loading,
    Ready(Catalog),
    Failed(String),
}

/// Preview de un pack, por URL.
enum Picture {
    Loading,
    Ready(Arc<Image>),
    Failed,
}

pub struct Marketplace {
    main: WeakEntity<MainView>,
    url: String,
    load: Load,
    pictures: HashMap<String, Picture>,
    /// Filtro por `kind`; vacío es «todo».
    filter: String,
}

impl Marketplace {
    fn new(main: WeakEntity<MainView>, cx: &mut Context<Self>) -> Self {
        let mut this = Self { main, url: catalog_url(), load: Load::Loading, pictures: HashMap::new(), filter: String::new() };
        this.fetch(cx);
        this
    }

    fn fetch(&mut self, cx: &mut Context<Self>) {
        self.load = Load::Loading;
        let url = self.url.clone();
        cx.spawn(async move |this, cx| {
            let result = super::twitch::download_image(url).await.and_then(|json| Catalog::parse(&json));
            this.update(cx, |this, cx| {
                this.load = match result {
                    Ok(catalog) => {
                        let previews: Vec<String> =
                            catalog.packs.iter().map(|p| catalog.resolve(&p.preview, &this.url)).collect();
                        for preview in previews {
                            this.load_picture(&preview, cx);
                        }
                        Load::Ready(catalog)
                    }
                    Err(e) => {
                        log::warn!("Marketplace: {e:#}");
                        Load::Failed(format!("{e:#}"))
                    }
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Descarga la preview de un pack la primera vez que hace falta.
    fn load_picture(&mut self, url: &str, cx: &mut Context<Self>) {
        if url.is_empty() || self.pictures.contains_key(url) {
            return;
        }
        self.pictures.insert(url.to_string(), Picture::Loading);
        let url = url.to_string();
        cx.spawn(async move |this, cx| {
            let file = super::twitch::download_image(url.clone()).await;
            this.update(cx, |this, cx| {
                let picture = match file.ok().and_then(|file| image_format(&file).map(|f| (f, file))) {
                    Some((format, file)) => Picture::Ready(Arc::new(Image::from_bytes(format, file))),
                    None => Picture::Failed,
                };
                this.pictures.insert(url, picture);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Añade una página del pack como fuente de navegador en la escena activa.
    fn add(main: &WeakEntity<MainView>, catalog_url: &str, pack: &Pack, source: &PackSource, catalog: &Catalog, window: &mut Window, cx: &mut App) {
        let url = catalog.resolve(&source.url, catalog_url);
        let name = if source.name.is_empty() { pack.name.clone() } else { format!("{} · {}", pack.name, source.name) };
        let browser = BrowserSource { url, width: pack.width.max(16), height: pack.height.max(16), fps: pack.fps.clamp(1, 60), ..BrowserSource::default() };
        let added = main
            .update(cx, |m, cx| {
                let id = m.add_source(name.clone(), SourceKind::Browser(browser), cx);
                m.fit_to_canvas(id, cx);
            })
            .is_ok();
        if added {
            window.push_notification(Notification::success(trf!("{} añadida a la escena", "{} added to the scene", name)), cx);
        }
    }

    fn kinds(catalog: &Catalog) -> Vec<String> {
        let mut kinds: Vec<String> = Vec::new();
        for pack in &catalog.packs {
            if !pack.kind.is_empty() && !kinds.contains(&pack.kind) {
                kinds.push(pack.kind.clone());
            }
        }
        kinds
    }

    fn pack_row(&self, ix: usize, pack: &Pack, catalog: &Catalog, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let preview_url = catalog.resolve(&pack.preview, &self.url);
        let vertical = pack.height > pack.width;
        let (pw, ph) = if vertical { (90., 160.) } else { (160., 90.) };
        let preview = div()
            .flex_none()
            .w(px(pw))
            .h(px(ph))
            .rounded(theme.radius)
            .overflow_hidden()
            .bg(palette::stage())
            .child(match self.pictures.get(&preview_url) {
                Some(Picture::Ready(image)) => {
                    img(image.clone()).size_full().object_fit(ObjectFit::Cover).into_any_element()
                }
                _ => div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(AppIcon::Image.icon().text_color(muted))
                    .into_any_element(),
            });

        let tag = |text: String| {
            div().px_1p5().py_0p5().rounded(px(4.)).text_xs().bg(palette::accent().opacity(0.14)).text_color(palette::accent()).child(text)
        };
        let meta = h_flex()
            .gap_1p5()
            .flex_wrap()
            .child(tag(Catalog::kind_label(&pack.kind).to_string()))
            .child(div().text_xs().text_color(muted).child(format!("{}×{} · {} fps", pack.width, pack.height, pack.fps)))
            .when(!pack.author.is_empty(), |el| el.child(div().text_xs().text_color(muted).child(trf!("por {}", "by {}", pack.author))));

        let (main, catalog_url) = (self.main.clone(), self.url.clone());
        let mut actions = h_flex().gap_1().flex_wrap();
        match pack.sources.as_slice() {
            [] => {}
            [only] => {
                let (pack2, only2, catalog2, main2, url2) = (pack.clone(), only.clone(), catalog.clone(), main.clone(), catalog_url.clone());
                actions = actions.child(
                    Button::new(("mk-add", ix)).primary().small().icon(IconName::Plus).label(tr("Añadir a la escena", "Add to scene")).on_click(
                        move |_, window, cx| {
                            Self::add(&main2, &url2, &pack2, &only2, &catalog2, window, cx);
                        },
                    ),
                );
            }
            sources => {
                let (pack2, catalog2, sources2, main2, url2) = (pack.clone(), catalog.clone(), sources.to_vec(), main.clone(), catalog_url.clone());
                actions = actions.child(
                    Button::new(("mk-add", ix)).primary().small().icon(IconName::Plus).label(tr("Añadir a la escena", "Add to scene")).dropdown_menu(
                        move |mut menu, _, _| {
                            for source in &sources2 {
                                let (pack3, source3, catalog3, main3, url3) = (pack2.clone(), source.clone(), catalog2.clone(), main2.clone(), url2.clone());
                                menu = menu.item(PopupMenuItem::new(source.name.clone()).on_click(move |_, window, cx| {
                                    Self::add(&main3, &url3, &pack3, &source3, &catalog3, window, cx);
                                }));
                            }
                            menu
                        },
                    ),
                );
            }
        }
        if !pack.download.is_empty() {
            let url = pack.download.clone();
            actions = actions.child(
                Button::new(("mk-download", ix)).small().icon(IconName::ExternalLink).label(tr("Descargar", "Download")).on_click(move |_, _, cx| cx.open_url(&url)),
            );
        }
        if !pack.page.is_empty() {
            let url = pack.page.clone();
            actions = actions.child(
                Button::new(("mk-page", ix)).ghost().small().label(tr("Ver página", "View page")).on_click(move |_, _, cx| cx.open_url(&url)),
            );
        }
        if pack.sources.is_empty() {
            let how = if pack.works_with.iter().any(|w| w == "streamelements" || w == "streamlabs") {
                tr("Se instala desde el zip (StreamElements / Streamlabs) y se añade por su URL como navegador.", "Installs from the zip (StreamElements / Streamlabs); then add its URL as a browser source.")
            } else {
                tr("Se instala desde el zip.", "Installs from the zip.")
            };
            actions = actions.child(div().text_xs().text_color(muted).child(how));
        }

        h_flex()
            .id(("mk-pack", ix))
            .gap_3()
            .items_start()
            .p_3()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(palette::panel())
            .child(preview)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1p5()
                    .child(div().font_semibold().child(pack.name.clone()))
                    .child(meta)
                    .child(div().text_sm().text_color(muted).child(pack.description.clone()))
                    .child(actions),
            )
            .into_any_element()
    }
}

impl Render for Marketplace {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let body: AnyElement = match &self.load {
            Load::Loading => div().p_6().text_sm().text_color(muted).child(tr("Cargando el catálogo…", "Loading the catalog…")).into_any_element(),
            Load::Failed(error) => v_flex()
                .gap_2()
                .p_4()
                .child(div().text_sm().child(tr("No se pudo cargar el catálogo.", "The catalog could not be loaded.")))
                .child(div().text_xs().text_color(muted).child(error.clone()))
                .child(
                    Button::new("mk-retry").small().label(tr("Reintentar", "Retry")).on_click(cx.listener(|this, _, _, cx| this.fetch(cx))),
                )
                .into_any_element(),
            Load::Ready(catalog) => {
                let kinds = Self::kinds(catalog);
                let filter = self.filter.clone();
                let chip = |id: &'static str, kind: String, label: String, on: bool| {
                    Button::new(SharedString::from(format!("{id}-{kind}")))
                        .xsmall()
                        .when(on, |b| b.primary())
                        .when(!on, |b| b.ghost())
                        .label(label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.filter = kind.clone();
                            cx.notify();
                        }))
                };
                let chips = h_flex()
                    .gap_1()
                    .flex_wrap()
                    .child(chip("mk-kind", String::new(), tr("Todo", "All").into(), filter.is_empty()))
                    .children(kinds.iter().map(|k| chip("mk-kind", k.clone(), Catalog::kind_label(k).into(), *k == filter)));
                let packs: Vec<AnyElement> = catalog
                    .packs
                    .iter()
                    .filter(|p| filter.is_empty() || p.kind == filter)
                    .enumerate()
                    .map(|(ix, p)| self.pack_row(ix, p, catalog, cx))
                    .collect();
                let empty = packs.is_empty();
                v_flex()
                    .gap_2()
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .child(chips)
                            .child(div().text_xs().text_color(muted).child(trf!("{} packs", "{} packs", catalog.packs.len()))),
                    )
                    .children(packs)
                    .when(empty, |el| el.child(div().p_4().text_sm().text_color(muted).child(tr("No hay packs de ese tipo.", "No packs of that kind."))))
                    .child(
                        div().pt_1().text_xs().text_color(muted).child(tr(
                            "Los packs se añaden como fuente de navegador. El audio de una fuente de navegador no entra en el directo.",
                            "Packs are added as browser sources. A browser source's audio does not go out on the stream.",
                        )),
                    )
                    .into_any_element()
            }
        };
        div().w_full().child(body)
    }
}

fn image_format(file: &[u8]) -> Option<ImageFormat> {
    Some(match file {
        [0x89, b'P', b'N', b'G', ..] => ImageFormat::Png,
        [0xFF, 0xD8, ..] => ImageFormat::Jpeg,
        [b'G', b'I', b'F', ..] => ImageFormat::Gif,
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => ImageFormat::Webp,
        _ => return None,
    })
}

/// Abre el marketplace como diálogo sobre la ventana principal.
pub fn open(window: &mut Window, cx: &mut Context<MainView>) {
    if window.has_active_dialog(cx) {
        return;
    }
    let main = cx.entity().downgrade();
    let entity = cx.new(|cx| Marketplace::new(main, cx));
    // Cacheado: la capa de diálogos se rehace con cada frame del preview.
    let body = cx.new(|_| super::measured::Measured::new(entity));
    window.open_dialog(cx, move |dialog, _, cx| {
        super::dialog_drag::movable(dialog, "marketplace", tr("Marketplace de overlays", "Overlay marketplace"))
            .w(px(720.))
            .child(div().max_h(px(560.)).overflow_y_scrollbar().child(super::measured::Measured::element(&body, cx)))
            .footer(DialogFooter::new().child(DialogClose::new().trigger(|b: Button| b.primary().label(tr("Hecho", "Done")))))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    // `gpui_kit::*` también exporta un `test`.
    use core::prelude::v1::test;

    #[test]
    fn parses_catalog_with_defaults() {
        let json = br#"{"version":1,"base":"https://example.com/m/","packs":[
            {"id":"a","name":"A","sources":[{"name":"Intro","url":"packs/a/?escena=intro"}]},
            {"id":"b","name":"B","kind":"alerts","width":1080,"height":1920,"preview":"https://cdn/x.jpg"}
        ]}"#;
        let catalog = Catalog::parse(json).unwrap();
        assert_eq!(catalog.packs.len(), 2);
        let a = &catalog.packs[0];
        assert_eq!((a.width, a.height, a.fps), (1920, 1080, 30));
        assert_eq!(catalog.resolve(&a.sources[0].url, "https://x/catalog.json"), "https://example.com/m/packs/a/?escena=intro");
        let b = &catalog.packs[1];
        assert_eq!(catalog.resolve(&b.preview, "https://x/catalog.json"), "https://cdn/x.jpg");
        assert!(b.sources.is_empty());
    }

    #[test]
    fn relative_urls_fall_back_to_the_catalog_folder() {
        let catalog = Catalog::parse(br#"{"version":1,"packs":[]}"#).unwrap();
        assert_eq!(catalog.resolve("previews/a.jpg", "https://h/m/catalog.json"), "https://h/m/previews/a.jpg");
        assert_eq!(catalog.resolve("", "https://h/m/catalog.json"), "");
    }

    #[test]
    fn newer_format_is_rejected() {
        assert!(Catalog::parse(br#"{"version":99,"packs":[]}"#).is_err());
        assert!(Catalog::parse(b"nope").is_err());
    }
}
